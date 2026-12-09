//! Device preferences and the workbench settings dialog.

#[path = "settings/avatars.rs"]
mod avatars;
#[path = "settings/file.rs"]
mod file;
#[path = "settings/host_path.rs"]
mod host_path;
#[path = "settings/theme_files.rs"]
mod theme_files;
#[path = "settings/version_controls.rs"]
mod version_controls;

use std::{io, path::PathBuf, time::Duration};

use gpui::{
    AnyElement, ClipboardItem, Context, Corner, Div, ElementId, FocusHandle, FontWeight,
    ScrollHandle, Task, Window, WindowAppearance, WindowControlArea, div, img, point, prelude::*,
    px,
};
use gpui_component::{
    IconName, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use serde_json::{Value, json};
use work_core::api::NativeKind;
use work_update::native::gpui::NetworkSettings;
use work_viewmodel::theme::theme_contract::Theme;

pub(super) use self::avatars::AvatarRole;
use self::{
    avatars::{AvatarPicker, Avatars},
    file::SettingsFile,
    theme_files::ThemeFiles,
};
use super::{
    InstallFeedback, Shell,
    editor::{Buffer, Layout},
    feature_entries::{self, Entry, Visibility},
};
use crate::{
    icons::icon,
    theme::{self, CustomThemes, Palette},
    updates::{HostStatus, Status as UpdateStatus, Updates, VERSION},
};

const ABOUT_LINKS: [(&str, &str, &str, &str); 5] = [
    (
        "work-repo",
        "WorkrPi 仓库",
        "WorkrPi Repository",
        "https://github.com/pi-rust/rpi-work",
    ),
    (
        "host-repo",
        "RPI 宿主",
        "RPI Host",
        "https://github.com/bigfish1913/pi-rust",
    ),
    (
        "extensions-repo",
        "RPI 扩展",
        "RPI Extensions",
        "https://github.com/pi-rust/rpi-extension",
    ),
    (
        "release-page",
        "发布页",
        "Releases",
        "https://github.com/pi-rust/rpi-work/releases",
    ),
    ("open-donation-page", "捐赠", "Donate", super::DONATION_URL),
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ColorMode {
    System,
    #[default]
    Light,
    Dark,
}

impl ColorMode {
    const fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn from_id(id: &str) -> Self {
        match id {
            "system" => Self::System,
            "dark" => Self::Dark,
            _ => Self::Light,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Locale {
    #[default]
    ZhCn,
    EnUs,
}

impl Locale {
    const OPTIONS: [Self; 2] = [Self::ZhCn, Self::EnUs];

    const fn id(self) -> &'static str {
        self.text("zh-CN", "en-US")
    }

    const fn name(self) -> &'static str {
        self.text("简体中文", "English")
    }

    pub(super) const fn text(self, chinese: &'static str, english: &'static str) -> &'static str {
        match self {
            Self::ZhCn => chinese,
            Self::EnUs => english,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum MessageWidth {
    Narrow,
    #[default]
    Standard,
    Wide,
    Full,
}

impl MessageWidth {
    const OPTIONS: [Self; 4] = [Self::Narrow, Self::Standard, Self::Wide, Self::Full];

    const fn id(self) -> &'static str {
        match self {
            Self::Narrow => "narrow",
            Self::Standard => "standard",
            Self::Wide => "wide",
            Self::Full => "full",
        }
    }

    fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Narrow => locale.text("窄", "Narrow"),
            Self::Standard => locale.text("标准", "Standard"),
            Self::Wide => locale.text("宽", "Wide"),
            Self::Full => locale.text("铺满", "Full Width"),
        }
    }

    fn fit(self, available: f32) -> f32 {
        let available = available.max(0.0);
        match self {
            Self::Narrow => available.min(560.0),
            Self::Standard => available.min(super::READING_WIDTH),
            Self::Wide => available.min(960.0),
            Self::Full => available,
        }
    }
}

pub(super) struct Preferences {
    pub(super) locale: Locale,
    color: ColorMode,
    theme: String,
    custom_themes: CustomThemes,
    avatars: Avatars,
    pub(super) classic: bool,
    message_width: MessageWidth,
    large_text: bool,
    pub(super) compact: bool,
    pub(super) expand_tool_activity: bool,
    pub(super) code_numbers: bool,
    pub(super) show_context: bool,
    automatic_updates: bool,
    show_update_notices: bool,
    update_network: NetworkSettings,
    pub(super) detached_review: bool,
    pub(super) notify_finish: bool,
    pub(super) navigation: super::navigation::Preferences,
    pub(super) entries: Visibility,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            locale: Locale::default(),
            color: ColorMode::default(),
            theme: "codex".into(),
            custom_themes: CustomThemes::default(),
            avatars: Avatars::default(),
            classic: false,
            message_width: MessageWidth::default(),
            large_text: false,
            compact: false,
            expand_tool_activity: false,
            code_numbers: true,
            show_context: true,
            automatic_updates: true,
            show_update_notices: true,
            update_network: NetworkSettings::default(),
            detached_review: false,
            notify_finish: false,
            navigation: super::navigation::Preferences::default(),
            entries: Visibility::default(),
        }
    }
}

impl Preferences {
    fn path() -> Option<PathBuf> {
        work_host::desktop_settings_path()
    }

    fn from_value(value: &Value) -> Self {
        let default = Self::default();
        Self {
            locale: Locale::OPTIONS
                .into_iter()
                .find(|locale| value["locale"].as_str() == Some(locale.id()))
                .unwrap_or_default(),
            color: value["color"]
                .as_str()
                .map(ColorMode::from_id)
                .unwrap_or_default(),
            theme: value["theme"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or(default.theme),
            custom_themes: CustomThemes::parse(value.get("customThemes")).unwrap_or_default(),
            avatars: Avatars::parse(value.get("avatars")).unwrap_or_default(),
            classic: value["classic"].as_bool().unwrap_or(default.classic),
            message_width: MessageWidth::OPTIONS
                .into_iter()
                .find(|width| value["messageWidth"].as_str() == Some(width.id()))
                .unwrap_or_default(),
            large_text: value["largeText"].as_bool().unwrap_or(default.large_text),
            compact: value["compact"].as_bool().unwrap_or(default.compact),
            expand_tool_activity: value["expandToolActivity"].as_bool().unwrap_or_default(),
            code_numbers: value["codeNumbers"]
                .as_bool()
                .unwrap_or(default.code_numbers),
            show_context: value["showContext"]
                .as_bool()
                .unwrap_or(default.show_context),
            automatic_updates: value["automaticUpdates"]
                .as_bool()
                .unwrap_or(default.automatic_updates),
            show_update_notices: value["showUpdateNotices"]
                .as_bool()
                .unwrap_or(default.show_update_notices),
            update_network: file::read_update_network(value.get("updateNetwork"))
                .unwrap_or_default(),
            detached_review: value["detachedReview"]
                .as_bool()
                .unwrap_or(default.detached_review),
            notify_finish: value["notifyFinish"].as_bool().unwrap_or_default(),
            navigation: super::navigation::Preferences::load(&value["navigation"]),
            entries: Visibility::load(&value["featureEntries"]),
        }
    }

    fn value(&self) -> Value {
        json!({
            "locale": self.locale.id(),
            "color": self.color.id(),
            "theme": self.theme,
            "customThemes": self.custom_themes.value(),
            "avatars": self.avatars.value(),
            "classic": self.classic,
            "messageWidth": self.message_width.id(),
            "largeText": self.large_text,
            "compact": self.compact,
            "expandToolActivity": self.expand_tool_activity,
            "codeNumbers": self.code_numbers,
            "showContext": self.show_context,
            "automaticUpdates": self.automatic_updates,
            "showUpdateNotices": self.show_update_notices,
            "updateNetwork": {
                "proxy": self.update_network.proxy().unwrap_or_default(),
                "cdn": self.update_network.cdn().unwrap_or_default(),
                "githubPrefix": self.update_network.github_prefix().unwrap_or_default(),
            },
            "detachedReview": self.detached_review,
            "notifyFinish": self.notify_finish,
            "navigation": self.navigation.value(),
            "featureEntries": self.entries.value(),
        })
    }

    pub(super) fn theme_definition(&self) -> &Theme {
        theme::preset(&self.theme)
            .or_else(|| self.custom_themes.get(&self.theme))
            .unwrap_or_else(|| theme::preset("codex").expect("default theme"))
    }

    pub(super) fn message_width(&self, available: f32) -> f32 {
        self.message_width.fit(available)
    }

    pub(super) fn font_size(&self) -> f32 {
        let base = self
            .theme_definition()
            .design
            .as_ref()
            .map_or(16.0, |design| {
                let size = design.typography.message_size - u16::from(self.compact);
                f32::from(size) * design.typography.scale as f32
            });
        base + if self.large_text { 2.0 } else { 0.0 }
    }

    pub(super) fn activity_size(&self) -> f32 {
        self.font_size() - 1.0
    }

    pub(super) fn line_height(&self) -> f32 {
        let ratio = self
            .theme_definition()
            .design
            .as_ref()
            .map_or(if self.compact { 1.55 } else { 1.65 }, |design| {
                design.typography.message_line_height as f32
            });
        self.font_size() * ratio
    }

    pub(super) fn code_size(&self) -> f32 {
        self.theme_definition().design.as_ref().map_or_else(
            || self.font_size() - 3.0,
            |design| f32::from(design.typography.code_size) * design.typography.scale as f32,
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    General,
    Appearance,
    Notifications,
    Configuration,
    Shortcuts,
    Archives,
    Skills,
    ResourceCatalog,
    ResourceConfiguration,
    FeatureEntries,
    ChatIntegrations,
    Collaboration,
    DownloadNetwork,
    About,
}

struct SectionLink {
    section: Section,
    id: &'static str,
    glyph: &'static str,
    labels: (&'static str, &'static str),
    terms: &'static str,
}
type SectionGroup = ((&'static str, &'static str), &'static [SectionLink]);

impl Section {
    const NAVIGATION: [SectionGroup; 3] = [
        (
            ("应用", "App"),
            &[
                SectionLink {
                    section: Self::General,
                    id: "settings-general",
                    glyph: "settings",
                    labels: ("常规", "General"),
                    terms: "general",
                },
                SectionLink {
                    section: Self::Appearance,
                    id: "settings-appearance",
                    glyph: "appearance",
                    labels: ("外观", "Appearance"),
                    terms: "appearance",
                },
                SectionLink {
                    section: Self::Notifications,
                    id: "settings-notifications",
                    glyph: "bell",
                    labels: ("通知", "Notifications"),
                    terms: "notification",
                },
                SectionLink {
                    section: Self::Configuration,
                    id: "settings-configuration",
                    glyph: "code-xml",
                    labels: ("模型", "Models"),
                    terms: "配置 configuration 供应商管理 服务商管理 模型 API 密钥 Base URL provider management key",
                },
                SectionLink {
                    section: Self::Shortcuts,
                    id: "settings-shortcuts",
                    glyph: "keyboard",
                    labels: ("键盘快捷键", "Keyboard Shortcuts"),
                    terms: "快捷键 shortcut keyboard",
                },
                SectionLink {
                    section: Self::Collaboration,
                    id: "settings-collaboration",
                    glyph: "laptop-phone",
                    labels: ("工作协同", "Collaboration"),
                    terms: "节点 地址 局域网 连接 分享 二维码 下载 App Android APK node connection download",
                },
                SectionLink {
                    section: Self::DownloadNetwork,
                    id: "settings-download-network",
                    glyph: "globe",
                    labels: ("下载网络", "Download Network"),
                    terms: "代理 CDN 加速源 镜像 下载网络 gh-proxy GitHub proxy CDN mirror accelerator",
                },
            ],
        ),
        (
            ("数据与隐私", "Data & Privacy"),
            &[SectionLink {
                section: Self::Archives,
                id: "settings-archives",
                glyph: "archive-box",
                labels: ("已归档的聊天", "Archived Chats"),
                terms: "归档 恢复 archive",
            }],
        ),
        (
            ("集成", "Integrations"),
            &[
                SectionLink {
                    section: Self::Skills,
                    id: "settings-skills",
                    glyph: "list-checks",
                    labels: ("技能", "Skills"),
                    terms: "skill",
                },
                SectionLink {
                    section: Self::ResourceCatalog,
                    id: "settings-resource-catalog",
                    glyph: "blocks",
                    labels: ("资源目录", "Resource Catalog"),
                    terms: "技能 扩展 插件 软件包 skill extension package packages plugin",
                },
                SectionLink {
                    section: Self::ResourceConfiguration,
                    id: "settings-conversation-resources",
                    glyph: "folder",
                    labels: ("资源配置", "Resource Configuration"),
                    terms: "项目资源配置 会话资源配置 扩展 导入技能 主包 project resource configuration conversation resources package packages extension import skill",
                },
                SectionLink {
                    section: Self::FeatureEntries,
                    id: "settings-feature-entries",
                    glyph: "settings",
                    labels: ("扩展功能入口", "Extension Feature Visibility"),
                    terms: "目标模式 goal 功能开关 菜单 Host 模式 域名称 最大会话数 闲置超时 area native-host",
                },
                SectionLink {
                    section: Self::ChatIntegrations,
                    id: "settings-chat-integrations",
                    glyph: "message-circle",
                    labels: ("接入聊天软件", "Chat Integrations"),
                    terms: "飞书 企业微信 机器人 feishu lark wecom im-message",
                },
                SectionLink {
                    section: Self::About,
                    id: "settings-about",
                    glyph: "info",
                    labels: ("关于", "About"),
                    terms: "WorkrPi 仓库 捐赠 赞助 支持项目 repositories donate donation sponsor rpi 宿主 路径 可执行文件 host runtime executable path",
                },
            ],
        ),
    ];

    fn label(self, locale: Locale) -> &'static str {
        let entry = Self::NAVIGATION
            .iter()
            .flat_map(|(_, links)| *links)
            .find(|entry| entry.section == self)
            .expect("every settings section has a navigation entry");
        locale.text(entry.labels.0, entry.labels.1)
    }

    fn visible(self, entries: &feature_entries::Visibility) -> bool {
        match self {
            Self::Skills => false,
            Self::ChatIntegrations => entries.shows(Entry::Chat),
            _ => true,
        }
    }

    fn resource_kinds(self) -> &'static [NativeKind] {
        match self {
            Self::Skills => &[NativeKind::Skill],
            _ => &[],
        }
    }
}

struct FieldDetails {
    section: Section,
    labels: (&'static str, &'static str),
    description: (&'static str, &'static str),
    terms: &'static str,
}

macro_rules! settings_fields {
    ($(
        $(#[$attr:meta])*
        $field:ident {
            section: $section:ident,
            labels: $labels:expr,
            description: $description:expr,
            terms: $terms:expr,
            control: $control:expr $(,)?
        }
    ),+ $(,)?) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Field {
            $($(#[$attr])* $field),+
        }

        impl Field {
            const ALL: &'static [Self] = &[$($(#[$attr])* Self::$field),+];

            fn details(self) -> &'static FieldDetails {
                match self {
                    $(
                        $(#[$attr])*
                        Self::$field => const {
                            &FieldDetails {
                                section: Section::$section,
                                labels: $labels,
                                description: $description,
                                terms: $terms,
                            }
                        },
                    )+
                }
            }

            fn first_control(self) -> ElementId {
                match self {
                    $($(#[$attr])* Self::$field => ($control).into()),+
                }
            }
        }
    };
}

settings_fields! {
    Language {
        section: General,
        labels: ("界面语言", "Display language"),
        description: (
            "选择桌面工作台的显示语言。",
            "Choose the display language for the desktop workbench.",
        ),
        terms: "语言 多语言 language locale 简体中文 English zh-CN en-US",
        control: ("settings-locale", 0usize),
    },
    Context {
        section: General,
        labels: ("显示上下文窗口使用情况", "Show context window usage"),
        description: (
            "在输入框下方显示当前会话的上下文用量。",
            "Show context usage for the current session below the message composer.",
        ),
        terms: "上下文 context",
        control: "settings-context",
    },
    ProjectGrouping {
        section: General,
        labels: ("项目列表显示", "Project list layout"),
        description: (
            "调整侧栏项目列表的排列方式。",
            "Choose how projects are arranged in the sidebar.",
        ),
        terms: "项目 分组 平铺 project",
        control: "settings-projects-grouped",
    },
    #[cfg(target_os = "macos")]
    BackgroundMode {
        section: General,
        labels: ("后台模式", "Background Mode"),
        description: (
            "用手机或浏览器连接本机。隐藏桌面窗口后，当前任务继续运行。",
            "Connect from your phone or browser. Current tasks continue after the desktop is hidden.",
        ),
        terms: "后台模式 无头 菜单栏 扫码 background headless menu bar",
        control: "settings-background-mode",
    },
    Color {
        section: Appearance,
        labels: ("颜色模式", "Color mode"),
        description: (
            "跟随系统时，工作台会随系统外观自动切换。",
            "Follow the system appearance or select a fixed color mode.",
        ),
        terms: "跟随系统 浅色 深色 暗色 黑暗 夜间 dark light system",
        control: "settings-system",
    },
    Theme {
        section: Appearance,
        labels: ("主题方案", "Theme"),
        description: (
            "主题会立即应用。可将当前主题导出为 JSON，也可导入自己的主题。",
            "Themes apply immediately. Import a theme or export the current one as JSON.",
        ),
        terms: "配色 色板 导入主题 导出主题 theme color import export",
        control: ("settings-preset", 0usize),
    },
    UserAvatar {
        section: Appearance,
        labels: ("用户头像", "User avatar"),
        description: (
            "在你发送的消息旁显示。",
            "Show next to messages you send.",
        ),
        terms: "头像 我的 自定义 avatar user profile picture",
        control: AvatarRole::User.switch_id(),
    },
    AssistantAvatar {
        section: Appearance,
        labels: ("RPI 回复头像", "RPI reply avatar"),
        description: (
            "在 RPI 的回复旁显示。",
            "Show next to replies from RPI.",
        ),
        terms: "头像 助手 回复 AI 自定义 avatar assistant profile picture",
        control: AvatarRole::Assistant.switch_id(),
    },
    CollaborationShortcut {
        section: Appearance,
        labels: (Entry::Collaboration.label(Locale::ZhCn), Entry::Collaboration.label(Locale::EnUs)),
        description: (
            "在桌面侧栏和窄窗导航中显示工作协同快捷入口。",
            "Show the Collaboration shortcut in the sidebar and compact navigation.",
        ),
        terms: "侧栏 工作协作 shortcut sidebar",
        control: Entry::Collaboration.key(),
    },
    DeviceName {
        section: Collaboration,
        labels: ("设备名称", "Device Name"),
        description: (
            "附近设备查找本机时显示的名称。留空时显示节点地址。",
            "The name shown when nearby devices find this computer. Leave it blank to show the node address.",
        ),
        terms: "设备别名 节点名称 附近节点 device alias hostname nearby",
        control: "edit-device-name",
    },
    NearbyDiscovery {
        section: Collaboration,
        labels: ("允许在局域网被发现", "Allow Discovery on Local Network"),
        description: (
            "开启「允许 WorkrPi 连接」后，同一局域网中的设备才能发现本机。",
            "Devices on the local network can discover this computer when WorkrPi connections are allowed.",
        ),
        terms: "发现附近节点 附近节点 局域网发现 nearby discovery",
        control: "node.discovery.write",
    },
    WebEntry {
        section: Collaboration,
        labels: ("Web 访问", "Web Access"),
        description: (
            "通过浏览器访问工作台。",
            "Access the workbench from a browser.",
        ),
        terms: "外部访问入口 浏览器访问 external access browser",
        control: "web-access-settings",
    },
    Layout {
        section: Appearance,
        labels: ("消息布局", "Message layout"),
        description: (
            "在适合长文阅读的布局与经典聊天布局间切换。",
            "Switch between a reading layout and a classic chat layout.",
        ),
        terms: "经典 阅读 layout",
        control: ("settings-layout", 0usize),
    },
    MessageWidth {
        section: Appearance,
        labels: ("消息区域宽度", "Message width"),
        description: (
            "调整对话中消息和输入框的宽度。",
            "Adjust the width of messages and the composer.",
        ),
        terms: "消息宽度 聊天宽度 对话宽度 chat conversation width",
        control: ("settings-message-width", 0usize),
    },
    FontSize {
        section: Appearance,
        labels: ("消息字号", "Message font size"),
        description: (
            "调整聊天正文、思考过程和工具输出的字号。",
            "Adjust the font size of messages, reasoning, and tool output.",
        ),
        terms: "字体 文字 大小 font size",
        control: ("settings-font-size", 0usize),
    },
    Density {
        section: Appearance,
        labels: ("阅读密度", "Reading density"),
        description: (
            "调整消息的行距。",
            "Adjust the line spacing of messages.",
        ),
        terms: "行距 舒适 紧凑 density",
        control: ("settings-density", 0usize),
    },
    ToolActivity {
        section: Appearance,
        labels: ("工具活动展示", "Tool activity"),
        description: (
            "「分组摘要」默认收起思考过程和工具活动。点击各自的标题可单独展开或收起。",
            "Grouped mode collapses reasoning and tool activity by default. Click either heading to expand or collapse it independently.",
        ),
        terms: "思考 工具调用 分组摘要 全部展开 tool activity",
        control: ("settings-tool-activity", 0usize),
    },
    CodeNumbers {
        section: Appearance,
        labels: ("代码行号", "Code line numbers"),
        description: (
            "在聊天的代码块中显示行号。",
            "Show line numbers in chat code blocks.",
        ),
        terms: "代码块 line numbers",
        control: "settings-code-numbers",
    },
    NotifyFinish {
        section: Notifications,
        labels: ("任务结果与审批提醒", "Task and approval alerts"),
        description: (
            "在工作台内显示任务完成、失败或停止的提示。",
            "Show workbench alerts when a task completes, fails, or stops.",
        ),
        terms: "通知 提醒 完成 失败 停止 notification",
        control: "settings-notify-finish",
    },
    UpdateNotices {
        section: Notifications,
        labels: ("显示更新提示", "Show update notices"),
        description: (
            "有应用或 rpi 宿主更新时，在侧栏的 WorkrPi 名称旁显示提示。",
            "Show an arrow beside WorkrPi in the sidebar when the app or rpi host has an update.",
        ),
        terms: "更新提醒 桌面更新通知 update alert notification",
        control: "settings-show-update-notices",
    },
    SettingsFile {
        section: General,
        labels: ("高级编辑", "Advanced Edit"),
        description: (
            "在工作台内编辑本机设置，保存后立即生效。",
            "Edit local settings in the workbench. Changes apply when saved.",
        ),
        terms: "高级设置 设置文件 自定义编辑配置文件 编辑设置 JSON settings file settings.json",
        control: "settings-advanced-edit",
    },
    AppUpdate {
        section: About,
        labels: ("应用更新", "App updates"),
        description: (
            "后台检查并下载稳定版更新，重启前由你确认。",
            "Check for and download stable updates. Confirm before restarting.",
        ),
        terms: "自动更新 更新日志 检查 下载 安装 重启 版本 update version changelog",
        control: "settings-changelog",
    },
    HostUpdate {
        section: About,
        labels: ("宿主更新", "Host updates"),
        description: (
            "检查本机 rpi 宿主更新。新会话自动使用已安装的版本。",
            "Check for local rpi host updates. New conversations use the installed version.",
        ),
        terms: "rpi 宿主 路径 rpi host runtime path",
        control: "settings-install-host-update",
    },
}

impl Field {
    fn label(self, locale: Locale) -> &'static str {
        let (chinese, english) = self.details().labels;
        locale.text(chinese, english)
    }

    fn description(self, locale: Locale) -> &'static str {
        let (chinese, english) = self.details().description;
        locale.text(chinese, english)
    }
}

#[derive(Clone, Copy)]
struct Destination {
    section: Section,
    field: Option<Field>,
}

fn search_destinations(query: &str) -> Vec<Destination> {
    let query = query.to_lowercase();
    let matches = |labels: [&str; 2], terms: &str| {
        let [chinese, english] = labels.map(str::to_lowercase);
        let terms = terms.to_lowercase();
        query
            .split_whitespace()
            .all(|word| chinese.contains(word) || english.contains(word) || terms.contains(word))
    };
    let mut results = Vec::new();
    for entry in Section::NAVIGATION.iter().flat_map(|(_, links)| *links) {
        let section = entry.section;
        if matches([entry.labels.0, entry.labels.1], entry.terms) {
            results.push(Destination {
                section,
                field: None,
            });
        }
        results.extend(Field::ALL.iter().copied().filter_map(|field| {
            let details = field.details();
            (details.section == section
                && (matches([details.labels.0, details.labels.1], details.terms)
                    || (field == Field::Theme
                        && theme::presets()
                            .iter()
                            .any(|theme| matches([&theme.name, ""], &theme.id)))))
            .then_some(Destination {
                section,
                field: Some(field),
            })
        }));
    }
    let exact = |labels: [&str; 2]| labels.iter().any(|label| label.to_lowercase() == query);
    results.sort_by_key(|destination| match destination.field {
        Some(field) if exact(Locale::OPTIONS.map(|locale| field.label(locale))) => 0,
        None if exact(Locale::OPTIONS.map(|locale| destination.section.label(locale))) => 0,
        Some(_) => 1,
        None => 2,
    });
    results
}

struct SettingsRow(Option<Field>, AnyElement);

#[derive(Default)]
enum SaveStatus {
    #[default]
    Idle,
    Saved,
    Reloaded,
    Failed,
}

struct JsonDraft {
    original: String,
    status: Option<io::Result<()>>,
}

pub(super) struct Panel {
    pub(super) open: bool,
    pub(super) json_open: bool,
    pub(super) json_focus: FocusHandle,
    pub(super) json_input: Buffer,
    pub(super) json_layout: Option<Layout>,
    json_draft: Option<JsonDraft>,
    section: Section,
    dialog_focus: FocusHandle,
    end_focus: FocusHandle,
    close_focus: FocusHandle,
    compact: bool,
    form_open: bool,
    browse: bool,
    browse_focus: FocusHandle,
    navigation_focus: Vec<(Section, usize, FocusHandle)>,
    navigation_container: FocusHandle,
    navigation_scroll: ScrollHandle,
    search_focus: Vec<FocusHandle>,
    search_results: Vec<Destination>,
    search_scroll: ScrollHandle,
    last_query: String,
    last_entry_visibility: (bool, bool),
    title_focus: FocusHandle,
    content_focus: FocusHandle,
    row_focus: Vec<(Field, FocusHandle)>,
    focus_rows: Vec<(usize, FocusHandle)>,
    target: Option<Field>,
    target_focus: FocusHandle,
    reveal: bool,
    pub(super) content_scroll: ScrollHandle,
    save_status: SaveStatus,
    pub(super) update_network_form: Option<version_controls::NetworkForm>,
    file: SettingsFile,
    _file_watcher: Option<Task<()>>,
    file_open_error: Option<String>,
    appearance_dirty: bool,
    theme_files: ThemeFiles,
    avatar_picker: AvatarPicker,
}

impl Panel {
    pub(super) fn new(cx: &Context<Shell>) -> (Self, Preferences) {
        let (file, preferences) = SettingsFile::load(Preferences::path());
        let watcher = file.path.clone().map(|path| {
            let executor = cx.background_executor().clone();
            cx.spawn(async move |shell, cx| {
                loop {
                    executor.timer(Duration::from_secs(1)).await;
                    let Ok(revision) = shell.update(cx, |shell, _| shell.settings.file.revision)
                    else {
                        break;
                    };
                    let path = path.clone();
                    let read = executor
                        .spawn(async move { SettingsFile::read(&path) })
                        .await;
                    if shell
                        .update(cx, |shell, cx| {
                            if shell.settings.file.revision == revision {
                                shell.reload_settings_file(read, cx);
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
        });
        let panel = Self {
            open: false,
            json_open: false,
            json_focus: cx.focus_handle(),
            json_input: Buffer::default(),
            json_layout: None,
            json_draft: None,
            section: Section::General,
            dialog_focus: cx.focus_handle(),
            end_focus: cx.focus_handle(),
            close_focus: cx.focus_handle().tab_stop(true),
            compact: false,
            form_open: false,
            browse: false,
            browse_focus: cx.focus_handle().tab_stop(true),
            navigation_focus: Section::NAVIGATION
                .into_iter()
                .flat_map(|(_, links)| std::iter::once(None).chain(links.iter().map(Some)))
                .enumerate()
                .filter_map(|(index, link)| {
                    link.map(|entry| (entry.section, index, cx.focus_handle().tab_stop(true)))
                })
                .collect(),
            navigation_container: cx.focus_handle(),
            navigation_scroll: ScrollHandle::new(),
            search_focus: Vec::new(),
            search_results: Vec::new(),
            search_scroll: ScrollHandle::new(),
            last_query: String::new(),
            last_entry_visibility: (
                preferences.entries.shows(Entry::Chat),
                preferences.entries.shows(Entry::RpiHost),
            ),
            title_focus: cx.focus_handle(),
            content_focus: cx.focus_handle(),
            row_focus: Field::ALL
                .iter()
                .map(|&field| (field, cx.focus_handle()))
                .collect(),
            focus_rows: Vec::new(),
            target: None,
            target_focus: cx.focus_handle().tab_stop(true),
            reveal: false,
            content_scroll: ScrollHandle::new(),
            save_status: SaveStatus::Idle,
            update_network_form: None,
            file,
            _file_watcher: watcher,
            file_open_error: None,
            appearance_dirty: false,
            theme_files: ThemeFiles::default(),
            avatar_picker: AvatarPicker::default(),
        };
        (panel, preferences)
    }

    fn update_search(
        &mut self,
        query: &str,
        entries: &feature_entries::Visibility,
        plugin_matches: usize,
        cx: &Context<Shell>,
    ) {
        let visibility = (entries.shows(Entry::Chat), entries.shows(Entry::RpiHost));
        if self.last_query != query || self.last_entry_visibility != visibility {
            self.last_query = query.to_owned();
            self.last_entry_visibility = visibility;
            self.search_results = if query.is_empty() {
                Vec::new()
            } else {
                search_destinations(query)
                    .into_iter()
                    .filter(|result| result.section.visible(entries))
                    .collect()
            };
            self.search_scroll.set_offset(point(px(0.0), px(0.0)));
        }
        self.search_focus
            .resize_with(self.search_results.len() + plugin_matches, || {
                cx.focus_handle().tab_stop(true)
            });
    }

    fn reveal_section(&self) {
        if let Some((_, index, _)) = self
            .navigation_focus
            .iter()
            .find(|(section, _, _)| *section == self.section)
        {
            self.navigation_scroll.scroll_to_item(*index);
        }
    }

    fn tab(&self, backwards: bool, window: &mut Window, cx: &Context<Shell>) {
        if backwards {
            window.focus_prev();
        } else {
            window.focus_next();
        }
        if !self.dialog_focus.contains_focused(window, cx) {
            if backwards {
                // Start just after the dialog's last visible control.
                self.end_focus.focus(window);
                window.focus_prev();
            } else if self.dialog_focus.contains(&self.browse_focus, window) {
                self.browse_focus.focus(window);
            } else {
                self.close_focus.focus(window);
            }
        }
        self.reveal_focus(window, cx);
    }

    fn reveal_focus(&self, window: &Window, cx: &Context<Shell>) {
        if let Some(index) = self
            .search_focus
            .iter()
            .position(|focus| focus.is_focused(window))
        {
            self.search_scroll.scroll_to_item(index);
        } else if let Some((_, index, _)) = self
            .navigation_focus
            .iter()
            .find(|(_, _, focus)| focus.is_focused(window))
        {
            self.navigation_scroll.scroll_to_item(*index);
        } else if let Some((index, _)) = self
            .focus_rows
            .iter()
            .find(|(_, focus)| focus.contains_focused(window, cx))
        {
            self.content_scroll.scroll_to_item(*index);
        }
    }
}

impl Shell {
    pub(crate) fn automatic_updates(&self) -> bool {
        self.preferences.automatic_updates
    }

    pub(super) fn download_network(&self) -> &NetworkSettings {
        &self.preferences.update_network
    }

    pub(crate) fn sync_update_network(&self, cx: &mut Context<Self>) {
        Updates::set_network(self.preferences.update_network.clone(), cx);
    }

    pub(super) fn apply_appearance(&mut self, appearance: WindowAppearance, force: bool) {
        let dark = match self.preferences.color {
            ColorMode::System => matches!(
                appearance,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
            ColorMode::Light => false,
            ColorMode::Dark => true,
        };
        let dirty = std::mem::take(&mut self.settings.appearance_dirty);
        if force || dirty || self.dark != dark {
            self.dark = dark;
            self.palette = Palette::from_theme(
                self.preferences.theme_definition(),
                dark,
                self.preferences.compact,
            );
        }
    }

    pub(super) fn save_preferences(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.save_device_preferences();
        self.apply_appearance(window.appearance(), true);
        cx.notify();
    }

    pub(super) fn save_device_preferences(&mut self) {
        self.settings.save_status = match self.settings.file.save(&mut self.preferences) {
            Ok(()) => {
                self.device_preferences_changed();
                if self.settings.open {
                    SaveStatus::Saved
                } else {
                    SaveStatus::Idle
                }
            }
            Err(_) => SaveStatus::Failed,
        };
    }

    fn reload_settings_file(
        &mut self,
        read: std::io::Result<Option<Vec<u8>>>,
        cx: &mut Context<Self>,
    ) {
        let git_enabled = self.preferences.entries.shows(Entry::Git);
        let network = self.preferences.update_network.clone();
        if !self.settings.file.reload(read, &mut self.preferences) {
            return;
        }
        if self.settings.file.problem.is_none() {
            if self.preferences.update_network != network {
                self.settings.update_network_form = None;
            }
            self.device_preferences_changed();
            if git_enabled != self.preferences.entries.shows(Entry::Git) {
                self.reset_project_files(cx);
            }
            self.sync_update_network(cx);
            Updates::set_automatic(self.preferences.automatic_updates, cx);
            if !self.settings.file.has_pending_changes(&self.preferences) {
                self.settings.save_status = if self.settings.open {
                    SaveStatus::Reloaded
                } else {
                    SaveStatus::Idle
                };
            }
        }
        cx.notify();
    }

    fn device_preferences_changed(&mut self) {
        self.settings.appearance_dirty = true;
        if !self.preferences.notify_finish {
            self.finish_notice = None;
            self.clear_session_alert();
        }
        self.apply_feature_visibility();
    }

    pub(super) fn edit_settings_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings.open {
            self.settings.section = Section::General;
            self.open_settings(window, cx);
        }
        if self.settings.open {
            self.select_settings_destination(
                Destination {
                    section: Section::General,
                    field: Some(Field::SettingsFile),
                },
                window,
                cx,
            );
        }
    }

    fn open_settings_json_editor(&mut self) {
        let has_draft = self
            .settings
            .json_draft
            .as_ref()
            .is_some_and(|draft| draft.original != self.settings.json_input.text);
        if !has_draft && let Err(error) = self.load_json_draft() {
            self.settings.file_open_error = Some(error.to_string());
            return;
        }
        self.settings.file_open_error = None;
        self.settings.json_open = true;
        self.show_settings_form();
    }

    fn load_json_draft(&mut self) -> io::Result<()> {
        let path = self.settings.file.open(&self.preferences)?;
        let bytes = SettingsFile::read(&path)?.ok_or(io::ErrorKind::NotFound)?;
        let original = String::from_utf8(bytes).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "设置文件必须使用 UTF-8 编码。")
        })?;
        let mut input = Buffer::default();
        input.text.clone_from(&original);
        self.settings.json_input = input;
        self.settings.json_layout = None;
        self.settings.json_draft = Some(JsonDraft {
            original,
            status: None,
        });
        Ok(())
    }

    fn save_settings_json(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.settings.json_open || !self.settings.json_input.is_committed() {
            return;
        }
        let Some(draft) = &mut self.settings.json_draft else {
            return;
        };
        let text = &self.settings.json_input.text;
        if draft.original == *text {
            return;
        }
        let result = self
            .settings
            .file
            .save_text(draft.original.as_bytes(), text.as_bytes());
        let written = result.is_ok().then(|| text.as_bytes().to_vec());
        draft.status = Some(result);
        if let Some(bytes) = written {
            draft.original.clone_from(text);
            self.reload_settings_file(Ok(Some(bytes)), cx);
            self.apply_appearance(window.appearance(), true);
        }
        cx.notify();
    }

    fn close_settings_json(&mut self) {
        self.settings.json_open = false;
        self.settings.json_input.finish_composition();
        self.settings.json_layout = None;
        self.input_dragging = false;
    }

    pub(super) fn open_feature_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.navigation_keyboard_enabled() {
            return;
        }
        self.dismiss_drawer(window);
        self.settings.section = Section::FeatureEntries;
        self.open_settings(window, cx);
        self.settings.browse = false;
        self.focus_settings_title(window);
        cx.notify();
    }

    fn read_feature_status(&mut self, cx: &mut Context<Self>) {
        self.read_rpi_host_preferences(cx);
        if self.preferences.entries.shows(Entry::Goal) {
            self.read_resource_catalog(cx);
        }
    }

    pub(super) fn read_collaboration_status(&mut self, cx: &mut Context<Self>) {
        self.check_node_client(cx);
        self.refresh_local_sharing(None, cx);
        self.read_resource_catalog(cx);
    }

    pub(super) fn collaboration_settings_open(&self) -> bool {
        self.settings.open && self.settings.section == Section::Collaboration
    }

    pub(super) fn open_collaboration_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.section = Section::Collaboration;
        self.open_settings(window, cx);
        self.settings.browse = false;
        self.focus_settings_title(window);
        cx.notify();
    }

    pub(crate) fn open_connection_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_collaboration_settings(window, cx);
        self.show_node_connection(None, window, cx);
    }

    pub(super) fn open_provider_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.section = Section::Configuration;
        self.settings
            .content_scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.open_settings(window, cx);
    }

    pub(super) fn open_resource_catalog_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.navigation_keyboard_enabled() || self.composer_is_marked() {
            return;
        }
        self.dismiss_drawer(window);
        self.settings.section = Section::ResourceCatalog;
        self.open_settings(window, cx);
        self.settings.browse = false;
        self.focus_settings_title(window);
        cx.notify();
    }

    pub(super) fn open_project_resource_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.open {
            self.select_settings_destination(
                Destination {
                    section: Section::ResourceConfiguration,
                    field: None,
                },
                window,
                cx,
            );
        } else {
            if !self.navigation_keyboard_enabled() {
                return;
            }
            self.dismiss_drawer(window);
            self.settings.section = Section::ResourceConfiguration;
            self.open_settings(window, cx);
            self.settings.browse = false;
            self.focus_settings_title(window);
            cx.notify();
        }
    }

    fn prepare_settings_resources(&mut self, cx: &mut Context<Self>) {
        let scroll = self.settings.content_scroll.clone();
        match self.settings.section {
            Section::ResourceCatalog => self.open_resource_catalog(Some(scroll), true, cx),
            Section::ResourceConfiguration => self.prepare_resource_configuration(scroll),
            section if !section.resource_kinds().is_empty() => self.read_resource_catalog(cx),
            _ => (),
        }
    }

    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.open || !self.navigation_keyboard_enabled() {
            return;
        }
        self.close_sidebar_display();
        self.close_resource_catalog();
        self.project_menu = None;
        self.close_session_filter_menu();
        self.welcome_project_picker = false;
        if let Some(draft) = self.drafts.get_mut(&self.draft_key()) {
            draft.input.finish_composition();
        }
        self.composer_config.close_menu();
        self.input_dragging = false;
        self.browser.restore_composer_focus();
        self.settings.open = true;
        self.settings
            .content_scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.settings.reveal_section();
        if self.settings.section == Section::Archives {
            self.read_session_management_capabilities(cx);
        }
        if self.settings.section == Section::Collaboration {
            self.read_connection_history();
            self.read_collaboration_status(cx);
        }
        self.prepare_settings_resources(cx);
        if self.settings.section == Section::Configuration {
            self.read_provider_catalog(cx);
        }
        if self.settings.section == Section::FeatureEntries {
            self.read_feature_status(cx);
        }
        if self.settings.section == Section::ChatIntegrations {
            self.read_chat_integrations(cx);
        }
        self.settings.compact = window.viewport_size().width <= px(super::COMPACT_NAVIGATION_WIDTH);
        if self.settings.compact {
            self.settings.browse_focus.focus(window);
        } else {
            self.search.focus.focus(window);
        }
        cx.notify();
    }

    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.provider_settings.editing() {
            self.cancel_provider_edit(window, cx);
            return;
        }
        self.reset_node_connection();
        self.reset_node_share();
        self.reset_collaboration_modal();
        self.stop_nearby_discovery();
        self.reset_rpi_host_modal();
        if !self.close_resource_catalog() {
            self.reset_resource_catalog();
        }
        self.provider_settings.leave();
        self.chat_integrations = Default::default();
        self.plugin_ui.settings = None;
        self.settings.open = false;
        self.settings.browse = false;
        self.settings.target = None;
        self.settings.reveal = false;
        self.settings.update_network_form = None;
        self.close_settings_json();
        self.settings.file_open_error = None;
        if matches!(
            self.settings.save_status,
            SaveStatus::Saved | SaveStatus::Reloaded
        ) {
            self.settings.save_status = SaveStatus::Idle;
        }
        self.search.clear();
        self.input_dragging = false;
        self.focus_composer(window);
        cx.notify();
    }

    fn select_settings_destination(
        &mut self,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.provider_settings.editing() {
            self.cancel_provider_edit(window, cx);
            return;
        }
        self.plugin_ui.settings = None;
        if self.settings.section != destination.section && !self.close_resource_catalog() {
            self.clear_resource_detail();
        }
        let panel = &mut self.settings;
        if destination.section != Section::DownloadNetwork {
            panel.update_network_form = None;
        }
        panel.section = destination.section;
        panel.target = destination.field;
        panel.reveal = true;
        panel.browse = false;
        panel.reveal_section();
        panel.content_scroll.set_offset(point(px(0.0), px(0.0)));
        self.search.clear();
        if destination.section == Section::Archives {
            self.read_session_management_capabilities(cx);
        }
        if destination.section == Section::Collaboration {
            self.read_connection_history();
            self.read_collaboration_status(cx);
        }
        self.prepare_settings_resources(cx);
        if destination.section == Section::FeatureEntries {
            self.read_feature_status(cx);
        } else if destination.section == Section::ChatIntegrations {
            self.read_chat_integrations(cx);
        } else if !matches!(
            destination.section,
            Section::Collaboration | Section::ResourceCatalog | Section::ResourceConfiguration
        ) && destination.section.resource_kinds().is_empty()
        {
            self.reset_resource_catalog();
        }
        if destination.section != Section::ChatIntegrations {
            self.chat_integrations = Default::default();
        }
        if destination.section == Section::Configuration {
            self.read_provider_catalog(cx);
        } else {
            self.provider_settings.leave();
        }
        let edit_json = destination.field == Some(Field::SettingsFile);
        if edit_json {
            self.open_settings_json_editor();
        }
        // Finish dispatching the result's key release before focusing a writable control.
        window.prevent_default();
        cx.on_next_frame(window, move |shell, window, _| {
            let panel = &shell.settings;
            if !panel.open || panel.section != destination.section {
                return;
            }
            if edit_json && panel.json_open {
                panel.json_focus.focus(window);
            } else if panel.target == destination.field {
                if destination.field.is_some() {
                    panel.target_focus.focus(window);
                } else {
                    panel.title_focus.focus(window);
                }
            }
        });
        cx.notify();
    }

    pub(super) fn settings_plugin_open(&self) -> bool {
        self.settings.open
    }

    pub(super) fn open_plugin_settings(
        &mut self,
        surface: super::desktop_plugins::Surface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.settings.open {
            self.dismiss_drawer(window);
            self.open_settings(window, cx);
        }
        if !self.settings.open {
            return;
        }
        self.select_settings_destination(
            Destination {
                section: Section::General,
                field: None,
            },
            window,
            cx,
        );
        self.plugin_ui.settings = Some(surface);
        cx.notify();
    }

    pub(super) fn show_settings_form(&mut self) {
        self.settings.browse = false;
        self.settings.target = None;
        self.settings.reveal = false;
        self.settings
            .content_scroll
            .set_offset(point(px(0.0), px(0.0)));
    }

    pub(super) fn focus_settings_title(&self, window: &mut Window) {
        self.settings.title_focus.focus(window);
    }

    pub(super) fn activate_settings_search(
        &mut self,
        select: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.search.buffer.text.trim();
        if query.is_empty() || !self.search.buffer.is_committed() {
            return;
        }
        let plugin_matches = self.plugin_settings_matches(query).count();
        self.settings
            .update_search(query, &self.preferences.entries, plugin_matches, cx);
        if select {
            if let Some(&first) = self.settings.search_results.first() {
                self.select_settings_destination(first, window, cx);
            } else {
                let surface = self
                    .plugin_settings_matches(query)
                    .next()
                    .map(|(_, surface)| surface);
                if let Some(surface) = surface {
                    self.open_plugin_settings(surface, window, cx);
                }
            }
        } else if let Some(first) = self.settings.search_focus.first() {
            first.focus(window);
            self.settings.search_scroll.scroll_to_item(0);
            cx.notify();
        }
    }

    fn toggle_settings_browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.browse = !self.settings.browse;
        if self.settings.browse {
            self.settings.reveal_section();
            self.search.focus.focus(window);
        } else {
            self.search.clear();
            self.settings.browse_focus.focus(window);
        }
        cx.notify();
    }

    pub(super) fn tr(&self, chinese: &'static str, english: &'static str) -> &'static str {
        self.preferences.locale.text(chinese, english)
    }

    fn settings_navigation(
        &self,
        compact: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette;
        let section = self.settings.section;
        let modal_open = self.active_settings_modal_focus().is_some();
        let query = if modal_open {
            ""
        } else {
            self.search.buffer.text.trim()
        };
        let mut list = div()
            .id("settings-navigation-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        let plugin_links = self.plugin_settings_links(
            query,
            &self.settings.search_focus[self.settings.search_results.len()..],
            cx,
        );
        if query.is_empty() {
            list = list.track_scroll(&self.settings.navigation_scroll);
            let mut focus = self.settings.navigation_focus.iter();
            for (index, ((chinese, english), links)) in Section::NAVIGATION.into_iter().enumerate()
            {
                list = list.child(
                    self.text(self.tr(chinese, english), 12.0, palette.muted)
                        .px_2()
                        .pb_1()
                        .when(index > 0, |heading| heading.pt_3()),
                );
                list = list.children(links.iter().zip(focus.by_ref()).map(
                    |(entry, (_, _, focus))| {
                        let tab = entry.section;
                        if !tab.visible(&self.preferences.entries) {
                            return div().into_any_element();
                        }
                        self.setting_navigation_button(entry.id)
                            .track_focus(focus)
                            .when(
                                self.plugin_ui.settings.is_none() && section == tab,
                                |button| button.bg(palette.hover),
                            )
                            .child(icon(
                                entry.glyph,
                                16.0,
                                if section == tab {
                                    palette.text
                                } else {
                                    palette.muted
                                },
                            ))
                            .child(
                                self.text(tab.label(self.preferences.locale), 13.0, palette.text)
                                    .when(section == tab, |label| {
                                        label.font_weight(FontWeight::SEMIBOLD)
                                    }),
                            )
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                shell.select_settings_destination(
                                    Destination {
                                        section: tab,
                                        field: None,
                                    },
                                    window,
                                    cx,
                                );
                            }))
                            .into_any_element()
                    },
                ));
            }
        } else {
            list = list.track_scroll(&self.settings.search_scroll);
            if self.settings.search_results.is_empty() && plugin_links.is_empty() {
                list = list.child(
                    self.text(
                        self.tr(
                            "未找到设置。试试搜索‘字体’或‘节点’。",
                            "No settings found. Try searching for ‘font’ or ‘node’.",
                        ),
                        13.0,
                        palette.muted,
                    )
                    .px_2()
                    .py_3(),
                );
            }
            list = list.children(
                self.settings
                    .search_results
                    .iter()
                    .copied()
                    .zip(&self.settings.search_focus)
                    .enumerate()
                    .map(|(index, (destination, focus))| {
                        let locale = self.preferences.locale;
                        let title = destination
                            .field
                            .map_or(destination.section.label(locale), |field| {
                                field.label(locale)
                            });
                        let path = destination.field.map(|_| destination.section.label(locale));
                        self.setting_navigation_button(("settings-match", index))
                            .min_h(px(if path.is_some() { 48.0 } else { 36.0 }))
                            .track_focus(focus)
                            .child(
                                div()
                                    .min_w_0()
                                    .child(self.text(title, 13.0, palette.text))
                                    .when_some(path, |label, path| {
                                        label.child(self.text(path, 11.0, palette.muted))
                                    }),
                            )
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                shell.select_settings_destination(destination, window, cx);
                            }))
                    }),
            );
        }
        div()
            .id("settings-navigation")
            .track_focus(&self.settings.navigation_container)
            .flex()
            .flex_1()
            .flex_col()
            .min_h_0()
            .gap_2()
            .child(
                div()
                    .id("settings-search")
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .h(px(if compact { 36.0 } else { 32.0 }))
                    .flex_none()
                    .rounded_full()
                    .border_1()
                    .border_color(palette.line)
                    .when(self.search.focus.is_focused(window), |field| {
                        field.border_color(palette.strong_line)
                    })
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|shell, _, window, _| shell.search.focus.focus(window)),
                    )
                    .child(icon("search", 15.0, palette.muted))
                    .when(modal_open, |field| {
                        field.child(self.text(
                            self.tr("搜索设置", "Search settings"),
                            13.0,
                            palette.muted,
                        ))
                    })
                    .when(!modal_open, |field| {
                        field.child(self.search_input_element(cx))
                    })
                    .when(
                        !modal_open && !self.search.buffer.text.is_empty(),
                        |field| {
                            field.child(
                                self.navigation_tooltip(
                                    self.icon_button("settings-search-clear", "x", 28.0)
                                        .tab_index(0)
                                        .focus(|button| button.bg(palette.hover))
                                        .on_click(cx.listener(|shell, _, window, cx| {
                                            shell.search.clear();
                                            shell.search.focus.focus(window);
                                            cx.notify();
                                        })),
                                    self.tr("清除搜索", "Clear search"),
                                ),
                            )
                        },
                    ),
            )
            .child(list.children(plugin_links))
    }

    fn setting_navigation_button(&self, id: impl Into<ElementId>) -> gpui::Stateful<Div> {
        let palette = self.palette;
        self.button_frame(id)
            .hover(move |style| style.bg(palette.subtle))
            .w_full()
            .h(px(if self.settings.compact { 44.0 } else { 32.0 }))
            .gap_2()
            .justify_start()
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus(|button| button.border_color(palette.strong_line))
    }

    fn about_settings(&self) -> impl IntoElement {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(palette.line)
            .py_3()
            .child(
                self.text(self.tr("项目链接", "Project links"), 14.0, palette.text)
                    .font_weight(FontWeight::MEDIUM),
            )
            .child(div().flex().flex_wrap().gap_2().children(ABOUT_LINKS.map(
                |(id, chinese, english, url)| {
                    self.setting_choice(id, self.tr(chinese, english), false)
                        .child(icon("arrow-up-right", 13.0, palette.muted))
                        .on_click(move |_, _, cx| cx.open_url(url))
                },
            )))
    }

    fn active_settings_modal_focus(&self) -> Option<&FocusHandle> {
        if self.node_share.open {
            Some(&self.node_share.scope)
        } else {
            self.provider_settings
                .modal_focus
                .as_ref()
                .or_else(|| self.settings_node_connection_focus())
                .or_else(|| self.collaboration_modal_focus())
                .or_else(|| self.rpi_host_modal_focus())
        }
    }

    fn settings_form_open(&self) -> bool {
        self.settings.json_open || self.chat_integrations.editing()
    }

    fn dismiss_settings_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.json_open {
            self.close_settings_json();
            self.focus_settings_title(window);
            cx.notify();
        } else if self.chat_integrations.editing() {
            self.cancel_chat_edit(window, cx);
        }
    }

    fn settings_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        match key.key.as_str() {
            "s" if self.settings.json_open
                && super::primary_modifier(key.modifiers)
                && !key.modifiers.alt
                && !key.modifiers.shift =>
            {
                if !event.is_held {
                    self.save_settings_json(window, cx);
                }
            }
            "escape" => {
                if (self.settings.json_focus.is_focused(window)
                    || self.search.focus.is_focused(window)
                    || self.resource_search.focus.is_focused(window)
                    || self.focused_update_network_field(window).is_some()
                    || self
                        .provider_settings
                        .model_search
                        .as_ref()
                        .is_some_and(|input| input.focus.is_focused(window))
                    || self
                        .provider_settings
                        .focused_definition_field(window)
                        .is_some()
                    || (self.node_connection.open
                        && self.node_connection.credential.focus.is_focused(window)))
                    && self.focused_input_is_marked(window)
                {
                    return;
                }
                if self.node_share.open {
                    self.close_node_share(window, cx);
                } else if self.provider_settings.editing() {
                    self.cancel_provider_edit(window, cx);
                } else if self.clear_provider_model_search(window, cx) {
                    // Keep model search independent of the settings navigation search.
                } else if self.close_settings_node_connection(window, cx)
                    || self.close_collaboration_modal(window, cx)
                    || self.close_rpi_host_modal(window, cx)
                {
                    // Focus is restored by the modal close handler.
                } else if self.settings_form_open() {
                    self.dismiss_settings_form(window, cx);
                } else if matches!(
                    self.settings.section,
                    Section::ResourceCatalog | Section::ResourceConfiguration
                ) && self.dismiss_resource_form(window, cx)
                {
                    // The catalog form restores focus to its parent view.
                } else if !self.search.buffer.text.is_empty() {
                    self.search.clear();
                    self.search.focus.focus(window);
                    cx.notify();
                } else if self.settings.compact && self.settings.browse {
                    self.toggle_settings_browse(window, cx);
                } else if self.settings.section != Section::ResourceConfiguration
                    || !self.return_to_resource_sessions(window, cx)
                {
                    self.close_settings(window, cx);
                }
            }
            "tab" if !key.modifiers.platform && !key.modifiers.control && !key.modifiers.alt => {
                if let Some(scope) = self.active_settings_modal_focus() {
                    let initial = window.focused(cx);
                    loop {
                        if key.modifiers.shift {
                            window.focus_prev();
                        } else {
                            window.focus_next();
                        }
                        if scope.contains_focused(window, cx) || window.focused(cx) == initial {
                            break;
                        }
                    }
                } else {
                    self.settings.tab(key.modifiers.shift, window, cx);
                    self.reveal_resource_focus(window);
                }
                self.provider_settings.reveal_focus.set(true);
                cx.notify();
            }
            "up" | "down" if !key.modifiers.modified() => {
                let Some(index) = self
                    .settings
                    .search_focus
                    .iter()
                    .position(|focus| focus.is_focused(window))
                else {
                    return;
                };
                let next = if key.key == "up" {
                    index.checked_sub(1)
                } else {
                    Some(index + 1)
                };
                if let Some(focus) = next.and_then(|index| self.settings.search_focus.get(index)) {
                    focus.focus(window);
                    self.settings.reveal_focus(window, cx);
                } else if next.is_none() {
                    self.search.focus.focus(window);
                }
                cx.notify();
            }
            "pageup" | "pagedown"
                if !key.modifiers.modified()
                    && !self.search.focus.is_focused(window)
                    && self.settings.content_focus.contains_focused(window, cx) =>
            {
                let scroll = &self.settings.content_scroll;
                let direction = if key.key == "pageup" { 1.0 } else { -1.0 };
                scroll.set_offset(point(
                    px(0.0),
                    scroll.offset().y + scroll.bounds().size.height * direction * 0.9,
                ));
                cx.notify();
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    pub(super) fn settings_dialog(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette;
        let compact = width <= super::COMPACT_NAVIGATION_WIDTH;
        let section = self.settings.section;
        let form_open = self.settings_form_open();
        if self.settings.form_open != form_open {
            self.settings.form_open = form_open;
            self.settings
                .content_scroll
                .set_offset(point(px(0.0), px(0.0)));
        }
        let stacked = compact || form_open;
        let title = self
            .plugin_settings_title()
            .unwrap_or_else(|| section.label(self.preferences.locale).to_owned());
        if self.settings.compact != compact {
            self.settings.compact = compact;
            if compact {
                self.settings.browse = !form_open
                    && self
                        .settings
                        .navigation_container
                        .contains_focused(window, cx);
            } else if self.settings.browse_focus.is_focused(window) {
                cx.on_next_frame(window, |shell, window, _| {
                    if shell.settings.open
                        && !shell.settings.compact
                        && shell.active_settings_modal_focus().is_none()
                    {
                        shell.search.focus.focus(window);
                    }
                });
            }
        }
        let browse = compact && self.settings.browse && !form_open;
        let title_in_header = stacked && !browse;
        let query = if form_open || self.active_settings_modal_focus().is_some() {
            ""
        } else {
            self.search.buffer.text.trim()
        };
        let plugin_matches = if query.is_empty() {
            0
        } else {
            self.plugin_settings_matches(query).count()
        };
        self.settings
            .update_search(query, &self.preferences.entries, plugin_matches, cx);
        let titlebar_height = if cfg!(target_os = "macos") { 38.0 } else { 0.0 };
        let content_width = if section == Section::Collaboration {
            802.0
        } else if section == Section::Configuration {
            1080.0
        } else {
            720.0
        };
        let nav_width = (width * 0.205).clamp(218.0, 320.0);
        let content_inset = if compact { 18.0 } else { 28.0 };
        let available_content = width - if stacked { 0.0 } else { nav_width } - content_inset * 2.0;
        let catalog_browse =
            section == Section::ResourceCatalog && !form_open && !self.resource_catalog_form_open();
        let catalog_width = if catalog_browse {
            available_content.max(0.0)
        } else {
            available_content.clamp(0.0, content_width)
        };
        let surface = if self.dark && self.preferences.theme == "codex" {
            palette.titlebar
        } else {
            palette.bg
        };
        let json_open = self.settings.json_open;
        let plugin_review = section == Section::ResourceCatalog
            && !json_open
            && !browse
            && !form_open
            && self.plugin_review_open();
        let (plugin_body, plugin_actions) = if plugin_review {
            let (body, actions) = self.plugin_review(cx);
            (Some(body), Some(actions))
        } else {
            (None, None)
        };
        let rows = if json_open || browse {
            Vec::new()
        } else if !form_open && let Some(view) = self.plugin_settings_body(cx) {
            vec![SettingsRow(None, view.into_any_element())]
        } else {
            match section {
                Section::General => self.general_settings(cx),
                Section::Appearance => self.appearance_settings(cx),
                Section::Notifications => self.notification_settings(cx),
                Section::Shortcuts => self.shortcut_settings(),
                Section::Configuration => vec![SettingsRow(
                    None,
                    self.provider_settings(catalog_width, cx).into_any_element(),
                )],
                Section::DownloadNetwork => {
                    self.ensure_download_network_form(cx);
                    vec![SettingsRow(
                        None,
                        self.download_network_settings(window, cx)
                            .into_any_element(),
                    )]
                }

                Section::Skills => vec![SettingsRow(
                    None,
                    self.resource_settings(section.resource_kinds(), cx)
                        .into_any_element(),
                )],
                Section::ResourceCatalog => vec![SettingsRow(
                    None,
                    plugin_body
                        .unwrap_or_else(|| {
                            self.resource_catalog_settings(catalog_width, window, cx)
                        })
                        .into_any_element(),
                )],
                Section::ResourceConfiguration => vec![SettingsRow(
                    None,
                    self.project_resources_settings(catalog_width, window, cx)
                        .into_any_element(),
                )],
                Section::FeatureEntries => vec![SettingsRow(
                    None,
                    self.feature_entry_settings(cx).into_any_element(),
                )],
                Section::ChatIntegrations => vec![SettingsRow(
                    None,
                    self.chat_integration_settings(cx).into_any_element(),
                )],
                Section::Collaboration => {
                    self.collaboration_settings_rows(available_content <= 620.0, window, cx)
                }
                Section::Archives => vec![SettingsRow(
                    None,
                    self.archive_settings(&self.settings.title_focus, cx)
                        .into_any_element(),
                )],
                Section::About => vec![
                    self.update_setting(available_content < 720.0, cx),
                    SettingsRow(
                        Some(Field::HostUpdate),
                        self.host_update_settings(cx).into_any_element(),
                    ),
                    SettingsRow(None, self.about_settings().into_any_element()),
                ],
            }
        };
        self.settings.focus_rows.clear();
        let target = if std::mem::take(&mut self.settings.reveal) {
            self.settings.target
        } else {
            None
        };
        let rows = rows
            .into_iter()
            .enumerate()
            .map(|(index, SettingsRow(field, row))| {
                let mut wrapper = div()
                    .id(("settings-field", index))
                    .w_full()
                    .max_w(px(content_width))
                    .when(
                        matches!(
                            section,
                            Section::ResourceCatalog | Section::ResourceConfiguration
                        ),
                        |row| row.w(px(catalog_width)).max_w(px(catalog_width)),
                    )
                    .flex_none();
                if let Some((_, focus)) = self
                    .settings
                    .row_focus
                    .iter()
                    .find(|(candidate, _)| Some(*candidate) == field)
                {
                    if target == field {
                        self.settings.content_scroll.scroll_to_item(index + 1);
                    }
                    self.settings.focus_rows.push((index + 1, focus.clone()));
                    wrapper = wrapper.track_focus(focus).tab_stop(false);
                }
                wrapper.child(row)
            })
            .collect::<Vec<_>>();
        let close_size = if compact { 44.0 } else { 30.0 };
        let nav = div()
            .flex()
            .flex_col()
            .flex_none()
            .min_h_0()
            .gap_2()
            .p_3()
            .pt(px(titlebar_height + 12.0))
            .bg(palette.side)
            .when(browse, |nav| nav.flex_1())
            .when(!stacked, |nav| {
                nav.w(px(nav_width)).border_r_1().border_color(palette.line)
            })
            .when(stacked && !browse, |nav| {
                nav.border_b_1().border_color(palette.line)
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(px(close_size))
                    .when(stacked, |bar| bar.pr(px(close_size + 8.0)))
                    .child(
                        self.text(
                            if title_in_header {
                                title.clone()
                            } else {
                                self.tr("设置", "Settings").to_owned()
                            },
                            if title_in_header { 18.0 } else { 16.0 },
                            palette.text,
                        )
                        .font_weight(FontWeight::SEMIBOLD)
                        .pl_2(),
                    )
                    .when(form_open, |bar| {
                        bar.child(
                            self.button(
                                "settings-form-back",
                                self.tr("返回设置", "Back to Settings"),
                            )
                            .ml_auto()
                            .h(px(close_size))
                            .tab_index(0)
                            .focus(|button| button.bg(palette.hover))
                            .on_click(cx.listener(
                                |shell, _, window, cx| {
                                    shell.dismiss_settings_form(window, cx);
                                },
                            )),
                        )
                    })
                    .when(compact && !form_open, |bar| {
                        bar.child(
                            self.button(
                                "settings-browse",
                                if browse {
                                    self.tr("返回当前页", "Back to Current Page")
                                } else {
                                    self.tr("浏览分类", "Browse Categories")
                                },
                            )
                            .ml_auto()
                            .h(px(44.0))
                            .gap_2()
                            .track_focus(&self.settings.browse_focus)
                            .tab_index(0)
                            .focus(|button| button.bg(palette.hover))
                            .child(icon(
                                if browse {
                                    "chevron-right"
                                } else {
                                    "chevron-down"
                                },
                                14.0,
                                palette.muted,
                            ))
                            .on_click(cx.listener(
                                |shell, _, window, cx| shell.toggle_settings_browse(window, cx),
                            )),
                        )
                    }),
            )
            .when(!form_open && (!compact || browse), |nav| {
                nav.child(self.settings_navigation(compact, window, cx))
            });
        let content_title = div()
            .id("settings-title")
            .track_focus(&self.settings.title_focus)
            .tab_index(0)
            .tab_stop(false)
            .w_full()
            .max_w(px(content_width))
            .flex_none()
            .when(!title_in_header && !plugin_review && section != Section::About, |heading| {
                heading.mb(px(if catalog_browse { 12.0 } else { 24.0 })).child(
                    self.text(title, 28.0, palette.text)
                        .font_weight(FontWeight::SEMIBOLD),
                )
            })
            .when(section == Section::General && !form_open && self.plugin_ui.settings.is_none(), |heading| {
                heading.flex().items_center().gap_2()
                    .when(title_in_header, |heading| heading.mb_3())
                    .child(
                        self.setting_choice(
                            "settings-advanced-edit",
                            Field::SettingsFile.label(self.preferences.locale),
                            false,
                        )
                        .ml_auto()
                        .flex_none()
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.edit_settings_file(window, cx);
                        })),
                    )
            })
            .when(section == Section::Collaboration && !form_open && self.node.as_ref().is_some_and(crate::data::Node::is_local), |heading| {
                heading.flex().items_center().justify_between().flex_wrap().gap_2()
                    .when(title_in_header, |heading| heading.justify_end().mb_3())
                    .child(div().flex().items_center().gap_2()
                        .child(icon("laptop", 15.0, palette.muted))
                        .child(self.text(self.tr("当前节点 · 这台电脑", "Current node · This computer"), 12.0, palette.muted)))
            })
            .when(section == Section::About, |title| {
                title
                    .flex()
                    .items_center()
                    .gap_3()
                    .mb_4()
                    .child(img("branding/rpi-256.png").size(px(60.0)).flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_baseline()
                                    .gap_x_2()
                                    .child(self.text(crate::PRODUCT_NAME, 22.0, palette.text)
                                        .font_weight(FontWeight::SEMIBOLD))
                                    .child(self.text(format!("v{VERSION}"), 13.0, palette.muted)),
                            )
                            .child(self.text(
                                self.tr(
                                    "基于 rpi 的开源 AI 编程工作台，支持本机和远程节点。",
                                    "An open-source AI coding workspace built on rpi for local and remote nodes.",
                                ),
                                13.0,
                                palette.muted,
                            ).mt_1()),
                    )
            })
            .when(section == Section::Configuration && !form_open, |title| {
                title.when_some(self.node.as_ref(), |title, node| {
                    let description = if node.is_local() {
                        self.tr("管理这台电脑上的节点使用的模型供应商。", "Manage model providers used by this computer’s node.")
                    } else {
                        self.tr("管理当前远程节点使用的模型供应商。", "Manage model providers used by the current remote node.")
                    };
                    title.mb_3().child(
                        self.text(description, 13.0, palette.muted)
                            .when(!title_in_header, |text| text.mt_1()),
                    )
                })
            });
        div()
            .id("settings-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .capture_key_down(cx.listener(Self::settings_key))
            .child(
                div()
                    .id("settings-dialog")
                    .relative()
                    .track_focus(&self.settings.dialog_focus)
                    .tab_group()
                    .flex()
                    .when(stacked, |dialog| dialog.flex_col())
                    .w(px(width))
                    .h(px(height))
                    .overflow_hidden()
                    .bg(surface)
                    .when(json_open, |dialog| {
                        dialog.child(self.settings_json_editor(titlebar_height, compact, cx))
                    })
                    .when(!json_open, |dialog| dialog.child(nav))
                    .when(!json_open && !browse, |dialog| {
                        dialog.child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h_0()
                                .min_w_0()
                                .child(
                                    div()
                                        .id(("settings-content", section as usize))
                                        .track_focus(&self.settings.content_focus)
                                        .flex_1()
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .track_scroll(&self.settings.content_scroll)
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .when(
                                            section == Section::About || catalog_browse,
                                            |content| content.items_start(),
                                        )
                                        .px(px(content_inset))
                                        .pb(px(28.0))
                                        .pt(px(if stacked {
                                            20.0
                                        } else if catalog_browse {
                                            titlebar_height + 16.0
                                        } else {
                                            titlebar_height + 28.0
                                        }))
                                        .child(content_title)
                                        .children(rows),
                                )
                                .when_some(plugin_actions, |body, actions| {
                                    body.child(
                                        div()
                                            .flex()
                                            .justify_center()
                                            .flex_none()
                                            .border_t_1()
                                            .border_color(palette.line)
                                            .px(px(content_inset))
                                            .py_2()
                                            .child(actions.w_full().max_w(px(catalog_width))),
                                    )
                                })
                                .when(!form_open && !plugin_review, |body| {
                                    body.children(self.settings_save_status(cx))
                                }),
                        )
                    })
                    .when(titlebar_height > 0.0, |dialog| {
                        dialog.child(
                            div()
                                .absolute()
                                .top_0()
                                .left(px(76.0))
                                .right_0()
                                .h(px(titlebar_height))
                                .window_control_area(WindowControlArea::Drag),
                        )
                    })
                    .when(!json_open, |dialog| {
                        dialog.child(
                            self.navigation_tooltip(
                                self.icon_button("settings-close", "x", close_size)
                                    .absolute()
                                    .top(px(if stacked {
                                        titlebar_height + 12.0
                                    } else {
                                        12.0
                                    }))
                                    .right(px(if stacked {
                                        12.0
                                    } else {
                                        width - nav_width + 12.0
                                    }))
                                    .h(px(close_size))
                                    .occlude()
                                    .track_focus(&self.settings.close_focus)
                                    .tab_index(0)
                                    .border_1()
                                    .border_color(gpui::transparent_black())
                                    .focus(|button| button.border_color(palette.strong_line))
                                    .on_click(cx.listener(|shell, _, window, cx| {
                                        shell.close_settings(window, cx)
                                    })),
                                self.tr("关闭设置", "Close Settings"),
                            ),
                        )
                    })
                    .child(
                        div()
                            .id("settings-tab-end")
                            .track_focus(&self.settings.end_focus)
                            .size(px(0.0)),
                    ),
            )
            .when(
                self.node_share.open && !self.node_share.is_background(),
                |scrim| scrim.child(self.node_share_dialog(width, height, cx)),
            )
            .children(self.provider_modal(height, cx))
            .children(self.settings_node_connection_modal((width, height), cx))
            .children(self.collaboration_modal((width, height), window, cx))
            .children(self.rpi_host_modal((width, height), cx))
    }

    pub(super) fn settings_modal(
        &self,
        heading: (&'static str, &str),
        scope: &FocusHandle,
        viewport: (f32, f32),
        content: Div,
        close: fn(&mut Self, &mut Window, &mut Context<Self>) -> bool,
        cx: &Context<Self>,
    ) -> Div {
        let (id, title) = heading;
        let (width, height) = viewport;
        let palette = self.palette;
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::rgba(if self.dark { 0x00000070 } else { 0x00000030 }))
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .child(
                div()
                    .id(id)
                    .track_focus(scope)
                    .tab_group()
                    // Measure wrapping at the final width before sizing the modal.
                    .w(px((width - 32.0).clamp(0.0, 560.0)))
                    .max_h(px((height - 32.0).max(0.0)))
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .overflow_hidden()
                    .rounded(px(16.0))
                    .border_1()
                    .border_color(palette.line)
                    .bg(palette.bg)
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .p_4()
                            .flex_none()
                            .child(
                                self.text(title.to_owned(), 17.0, palette.text)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .flex_1(),
                            )
                            .child(
                                self.dialog_button(
                                    "close-settings-modal",
                                    self.tr("关闭", "Close"),
                                    true,
                                    false,
                                )
                                .tab_index(0)
                                .on_click(cx.listener(
                                    move |shell, _, window, cx| {
                                        close(shell, window, cx);
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-modal-content")
                            .flex()
                            .flex_col()
                            .flex_auto()
                            .min_h_0()
                            .min_w_0()
                            .overflow_y_scroll()
                            .px_4()
                            .pb_4()
                            .child(content.flex_none()),
                    ),
            )
    }

    fn settings_save_status(&self, cx: &mut Context<Self>) -> Option<Div> {
        let palette = self.palette;
        let retry = matches!(self.settings.save_status, SaveStatus::Failed);
        let (message, color, success) = if let Some(problem) = &self.settings.file.problem {
            (
                format!("设置文件读取失败。{problem}"),
                palette.danger,
                false,
            )
        } else if let Some(error) = &self.settings.file_open_error {
            (format!("无法打开设置文件。{error}"), palette.danger, false)
        } else {
            match self.settings.save_status {
                SaveStatus::Idle => return None,
                SaveStatus::Saved => (
                    self.tr("已保存到本机", "Saved on this device").into(),
                    palette.success,
                    true,
                ),
                SaveStatus::Reloaded => (
                    self.tr(
                        "已应用设置文件的更改",
                        "Applied changes from the settings file",
                    )
                    .into(),
                    palette.success,
                    true,
                ),
                SaveStatus::Failed => (
                    self.tr(
                        "设置已应用，本机保存失败。",
                        "Settings applied. Saving to this device failed.",
                    )
                    .into(),
                    palette.danger,
                    false,
                ),
            }
        };
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .gap_2()
                .px_4()
                .min_h(px(44.0))
                .border_t_1()
                .border_color(palette.line)
                .bg(palette.side)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .when(success, |status| status.child(icon("check", 14.0, color)))
                        .child(self.text(message, 12.0, color)),
                )
                .when(retry, |status| {
                    status.child(
                        self.setting_choice(
                            "settings-save-retry",
                            self.tr("重试保存", "Retry Save"),
                            false,
                        )
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.save_preferences(window, cx);
                            if matches!(shell.settings.save_status, SaveStatus::Saved) {
                                shell.settings.title_focus.focus(window);
                            }
                        })),
                    )
                }),
        )
    }

    fn language_setting(&self, cx: &mut Context<Self>) -> SettingsRow {
        self.settings_row(
            Field::Language,
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(
                    Locale::OPTIONS
                        .into_iter()
                        .enumerate()
                        .map(|(index, locale)| {
                            let selected = self.preferences.locale == locale;
                            self.setting_choice(("settings-locale", index), locale.name(), selected)
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    if shell.preferences.locale != locale {
                                        shell.preferences.locale = locale;
                                        shell.save_device_preferences();
                                        cx.notify();
                                    }
                                }))
                        }),
                ),
        )
    }

    fn general_settings(&self, cx: &mut Context<Self>) -> Vec<SettingsRow> {
        vec![
            self.language_setting(cx),
            self.settings_heading(self.tr("聊天", "Chat"), true),
            self.settings_row(
                Field::Context,
                self.setting_switch("settings-context", self.preferences.show_context)
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.preferences.show_context = !shell.preferences.show_context;
                        shell.save_device_preferences();
                        cx.notify();
                    })),
            ),
            self.settings_heading(self.tr("工作区", "Workspace"), true),
            self.settings_row(
                Field::ProjectGrouping,
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(super::navigation::Layout::ALL.map(|layout| {
                        self.setting_option(
                            layout.settings_id(),
                            layout.label(self.preferences.locale),
                            self.preferences.navigation.layout == layout,
                            82.0,
                        )
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.set_sidebar_layout(layout, cx);
                        }))
                    })),
            ),
            #[cfg(target_os = "macos")]
            self.settings_row(
                Field::BackgroundMode,
                self.setting_choice(
                    "settings-background-mode",
                    self.tr("进入后台模式…", "Enter Background Mode…"),
                    false,
                )
                .on_click(
                    cx.listener(|shell, _, window, cx| shell.show_background_mode(window, cx)),
                ),
            ),
        ]
    }

    fn update_setting(&self, stacked: bool, cx: &mut Context<Self>) -> SettingsRow {
        let palette = self.palette;
        let update = cx.global::<Updates>();
        let translocated = update.install_support
            == work_update::native::gpui::InstallSupport::MacAppTranslocation;
        let (message, feedback) = match &update.status {
            _ if translocated => (
                self.tr(
                    "请退出 WorkrPi，将 WorkrPi.app 移到「应用程序」，再从那里打开并更新。",
                    "Quit WorkrPi, move WorkrPi.app to Applications, then reopen it there to update.",
                ).into(),
                None,
            ),
            UpdateStatus::Idle if !update.enabled => (
                self.tr(
                    "请通过发布页更新此构建。",
                    "Update this build from the releases page.",
                )
                .into(),
                None,
            ),
            UpdateStatus::Idle => (
                self.tr("尚未检查更新。", "No update check yet.").into(),
                None,
            ),
            UpdateStatus::Checking => (
                self.tr("正在检查更新…", "Checking for updates…").into(),
                Some(InstallFeedback::Working),
            ),
            UpdateStatus::Current => (
                self.tr("已是最新版本。", "You’re on the latest version.")
                    .into(),
                None,
            ),
            UpdateStatus::Available(release) => (
                format!(
                    "{} v{}",
                    self.tr("可更新至", "Update available"),
                    release.manifest.version,
                ),
                Some(InstallFeedback::UpdateAvailable),
            ),
            UpdateStatus::Downloading { version, percent } => (
                UpdateStatus::download_message(version, *percent),
                Some(InstallFeedback::Working),
            ),
            UpdateStatus::Ready { version, .. } => match &update.install_problem {
                Some(problem) => (
                    format!("安装失败：{problem}"),
                    Some(InstallFeedback::Failed),
                ),
                None => (
                    format!(
                        "v{version} {}",
                        self.tr(
                            "已下载并通过校验，可重启安装。",
                            "is verified and ready to install."
                        ),
                    ),
                    Some(InstallFeedback::UpdateAvailable),
                ),
            },
            UpdateStatus::Installing => (
                self.tr("正在准备安装并重启…", "Preparing to install and restart…")
                    .into(),
                Some(InstallFeedback::Working),
            ),
            UpdateStatus::Installed => (
                self.tr("更新安装成功。", "Update installed.").into(),
                Some(InstallFeedback::Success),
            ),
            UpdateStatus::Failed(problem) => (problem.clone(), Some(InstallFeedback::Failed)),
        };
        let status = match feedback {
            Some(feedback) => self.install_feedback("settings-update-status", message, feedback),
            None => self.text(message, 13.0, self.palette.muted),
        };
        let progress = match &update.status {
            UpdateStatus::Downloading { percent, .. } => Some(*percent),
            _ => None,
        };
        let actions =
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .when(translocated, |actions| {
                    actions.child(
                        self.setting_choice(
                            "settings-open-releases",
                            self.tr("打开下载页", "Open Downloads"),
                            false,
                        )
                        .on_click(|_, _, cx| {
                            cx.open_url("https://github.com/pi-rust/rpi-work/releases/latest");
                        }),
                    )
                })
                .when(update.enabled, |actions| {
                    actions.child(
                        self.setting_choice(
                            "settings-check-update",
                            self.tr("检查更新", "Check for Updates"),
                            false,
                        )
                        .when(
                            !update.busy() && !matches!(update.status, UpdateStatus::Ready { .. }),
                            |button| {
                                button
                                    .on_click(cx.listener(|_, _, _, cx| Updates::check(false, cx)))
                            },
                        )
                        .when(
                            update.busy() || matches!(update.status, UpdateStatus::Ready { .. }),
                            |button| button.opacity(0.5).tab_stop(false),
                        ),
                    )
                })
                .when(
                    matches!(update.status, UpdateStatus::Available(_)),
                    |actions| {
                        actions.child(
                            self.setting_choice(
                                "settings-download-update",
                                self.tr("下载更新", "Download Update"),
                                true,
                            )
                            .on_click(cx.listener(
                                |shell, _, window, cx| shell.confirm_app_update(window, cx),
                            )),
                        )
                    },
                )
                .when(
                    matches!(update.status, UpdateStatus::Ready { .. }),
                    |actions| {
                        actions.child(
                            self.setting_choice(
                                "settings-install-update",
                                self.tr("重启并安装", "Restart and Install"),
                                true,
                            )
                            .on_click(cx.listener(
                                |shell, _, window, cx| shell.confirm_app_update(window, cx),
                            )),
                        )
                    },
                )
                .child(
                    self.setting_choice(
                        "settings-changelog",
                        self.tr("更新日志", "Changelog"),
                        false,
                    )
                    .on_click(
                        cx.listener(|shell, _, window, cx| shell.open_changelog(false, window, cx)),
                    ),
                );
        SettingsRow(
            Some(Field::AppUpdate),
            div()
                .flex()
                .flex_col()
                .gap_2()
                .border_t_1()
                .border_color(palette.line)
                .py_3()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .when(stacked, |row| row.flex_col())
                        .when(!stacked, |row| row.items_center().justify_between())
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .min_w_0()
                                .when(!stacked, |summary| summary.flex_1())
                                .child(
                                    self.text(
                                        Field::AppUpdate.label(self.preferences.locale),
                                        14.0,
                                        palette.text,
                                    )
                                    .font_weight(FontWeight::MEDIUM),
                                )
                                .child(status),
                        )
                        .child(actions.flex_none()),
                )
                .when_some(progress, |control, percent| {
                    control.child(self.install_progress_bar(percent))
                })
                .when(update.enabled, |control| {
                    control.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(self.text(
                                self.tr(
                                    "自动检查和下载更新",
                                    "Check for and download updates automatically",
                                ),
                                13.0,
                                self.palette.text,
                            ))
                            .child(
                                self.setting_switch(
                                    "settings-automatic-updates",
                                    self.preferences.automatic_updates,
                                )
                                .on_click(cx.listener(
                                    |shell, _, _, cx| {
                                        shell.preferences.automatic_updates =
                                            !shell.preferences.automatic_updates;
                                        shell.save_device_preferences();
                                        Updates::set_automatic(
                                            shell.preferences.automatic_updates,
                                            cx,
                                        );
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                })
                .into_any_element(),
        )
    }

    pub(super) fn sidebar_update_button(&self, cx: &Context<Self>) -> Option<gpui::Stateful<Div>> {
        if !self.preferences.show_update_notices || !self.navigation_keyboard_enabled() {
            return None;
        }
        let update = cx.global::<Updates>();
        let app = matches!(
            update.status,
            UpdateStatus::Available(_)
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Installing
                | UpdateStatus::Ready { .. }
                | UpdateStatus::Installed
        ) || (matches!(update.status, UpdateStatus::Failed(_))
            && std::env::var_os(work_update::native::gpui::RESULT_ENV).is_some());
        let host = matches!(
            update.host_status,
            HostStatus::Available(_)
                | HostStatus::Installing { .. }
                | HostStatus::Installed(_)
                | HostStatus::Staged(_)
                | HostStatus::Failed { retry: Some(_), .. }
        );
        let (field, label) = match (app, host) {
            (true, true) => (
                Field::AppUpdate,
                self.tr("查看应用和宿主更新", "View app and host updates"),
            ),
            (true, false) => (
                Field::AppUpdate,
                self.tr("查看应用更新", "View app updates"),
            ),
            (false, true) => (
                Field::HostUpdate,
                self.tr("查看宿主更新", "View host updates"),
            ),
            (false, false) => return None,
        };
        Some(
            self.navigation_tooltip(
                self.navigation_control(self.button("workbench-update", ""), true)
                    .size(px(18.0))
                    .px_0()
                    .child(crate::icons::icon("arrow-up", 12.0, self.palette.success))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.open_settings(window, cx);
                        shell.select_settings_destination(
                            Destination {
                                section: Section::About,
                                field: Some(field),
                            },
                            window,
                            cx,
                        );
                    })),
                label,
            ),
        )
    }

    pub(super) fn apply_feature_visibility(&mut self) {
        if !self.settings.section.visible(&self.preferences.entries) {
            self.chat_integrations = Default::default();
            self.search.clear();
            self.settings.section = Section::FeatureEntries;
        }
    }

    fn feature_entry_settings(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.text(
                self.tr("入口开关保存在本机。节点共享和 Web 访问权限在「工作协同」中管理。", "Visibility preferences are saved on this device. Manage node sharing and web access in Collaboration."),
                13.0,
                palette.muted,
            ))
            .children(Entry::ALL.into_iter().filter_map(|entry| {
                let detail = match entry {
                    Entry::Goal => self.tr("在侧栏显示目标模式的检查和安装入口。", "Show Goal Mode setup in the sidebar."),
                    Entry::Collaboration | Entry::Discovery | Entry::Web | Entry::RpiHost => return None,
                    Entry::Chat => self.tr("在设置中显示飞书和企业微信机器人配置。", "Show Feishu and WeCom bot configuration in Settings."),
                    Entry::Git => self.tr("在本机项目的变更面板中显示 Git 快捷操作。", "Show Git actions in the Changes panel of local projects."),
                };
                let visible = self.preferences.entries.shows(entry);
                let row = div()
                    .border_t_1()
                    .border_color(palette.line)
                    .pt_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .justify_between()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        self.text(entry.label(self.preferences.locale), 14.0, palette.text)
                                            .font_weight(FontWeight::MEDIUM),
                                    )
                                    .child(self.text(detail, 12.0, palette.muted).mt_1()),
                            )
                            .child(
                                self.setting_switch(entry.key(), visible)
                                    .flex_none()
                                    .on_click(cx.listener(move |shell, _, _, cx| {
                                        shell.preferences.entries.toggle(entry);
                                        shell.apply_feature_visibility();
                                        if entry == Entry::Git {
                                            shell.reset_project_files(cx);
                                        }
                                        shell.save_device_preferences();
                                        if entry == Entry::Goal && shell.preferences.entries.shows(entry)
                                        {
                                            shell.read_feature_status(cx);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(visible && entry == Entry::Goal, |row| {
                        row.child(self.goal_entry_status(cx))
                    });
                Some(row)
            }))
            .child(self.rpi_host_settings(cx))
            .child(
                div().child(
                    self.setting_choice("feature-status-refresh", self.tr("重新检查依赖", "Recheck Dependencies"), false)
                        .on_click(cx.listener(|shell, _, _, cx| shell.read_feature_status(cx))),
                ),
            )
    }

    fn collaboration_settings_rows(
        &self,
        narrow: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<SettingsRow> {
        let mut rows = Vec::new();
        if let Some(details) = self.collaboration_node_details(window, cx) {
            rows.push(SettingsRow(None, details.mb_4().into_any_element()));
        }
        if self.node_client_ready() {
            rows.push(SettingsRow(
                None,
                self.outgoing_connections(narrow, cx)
                    .mb_5()
                    .into_any_element(),
            ));
        } else {
            // A settings search for LAN discovery should reveal its installation prerequisite.
            rows.push(SettingsRow(
                (!self.show_node_host_controls()).then_some(Field::NearbyDiscovery),
                self.collaboration_install_card(narrow, cx)
                    .mb_5()
                    .into_any_element(),
            ));
        }
        if self.show_node_host_controls() {
            rows.push(SettingsRow(
                None,
                self.local_sharing_settings(cx).into_any_element(),
            ));
            rows.push(self.settings_row(Field::DeviceName, self.device_name_settings_control(cx)));
            rows.push(
                self.settings_row(Field::NearbyDiscovery, self.discovery_settings_control(cx)),
            );
        }
        rows.push(self.settings_row(Field::WebEntry, self.web_settings_control(cx)));
        rows.push(SettingsRow(
            None,
            self.app_download(cx).mt_5().into_any_element(),
        ));
        rows
    }

    fn goal_entry_status(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let installed = self.confirmed_extension(feature_entries::GOAL_PACKAGE);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .mt_2()
            .child(self.text(
                format!(
                    "{} · {}",
                    feature_entries::GOAL_PACKAGE,
                    self.extension_status(feature_entries::GOAL_PACKAGE)
                ),
                13.0,
                palette.text,
            ))
            .child(self.text(
                if installed {
                    self.tr("在执行节点重新启动 rpi，确认会话已加载扩展，再输入 /goal status。", "Restart rpi on the execution node, confirm the session loaded the extension, then run /goal status.")
                } else {
                    self.tr("在当前节点安装 rpi-goal，完成后重新检查依赖。", "Install rpi-goal on the current node, then recheck dependencies.")
                },
                12.0,
                palette.muted,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(!installed, |row| {
                        row.child(
                            self.setting_choice("goal-copy-install", self.tr("复制安装命令", "Copy Install Command"), false)
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        feature_entries::GOAL_INSTALL.into(),
                                    ));
                                })),
                        )
                    })
                    .child(
                        self.setting_choice(
                            "goal-guide",
                            if installed {
                                self.tr("目标模式用法", "Goal Mode Guide")
                            } else {
                                self.tr("安装说明", "Installation Guide")
                            },
                            false,
                        )
                        .on_click(|_, _, cx| cx.open_url(feature_entries::GOAL_GUIDE)),
                    ),
            )
    }

    fn settings_json_editor(
        &self,
        titlebar_height: f32,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette;
        let draft = self.settings.json_draft.as_ref();
        let dirty = draft.is_some_and(|draft| draft.original != self.settings.json_input.text);
        let can_save = dirty && self.settings.json_input.is_committed();
        let status = draft.and_then(|draft| draft.status.as_ref());
        let error = status.and_then(|status| status.as_ref().err());
        let conflict = error.is_some_and(|error| error.kind() == io::ErrorKind::AlreadyExists);
        let saved = !dirty && status.is_some_and(Result::is_ok);
        let settings_path = self
            .settings
            .file
            .path
            .as_ref()
            .map(|path| path.display().to_string());
        let shortcut = if cfg!(target_os = "macos") {
            "⌘S"
        } else {
            "Ctrl+S"
        };
        let back = self
            .button("settings-json-back", "")
            .gap_1()
            .px_2()
            .tab_index(0)
            .focus(|button| button.bg(palette.hover))
            .child(icon("chevron-left", 14.0, palette.muted))
            .child(self.text(
                Section::General.label(self.preferences.locale),
                12.0,
                palette.muted,
            ))
            .on_click(cx.listener(|shell, _, window, cx| shell.dismiss_settings_form(window, cx)));
        let close = self.navigation_tooltip(
            self.icon_button("settings-json-close", "x", 32.0)
                .track_focus(&self.settings.close_focus)
                .tab_index(0)
                .focus(|button| button.bg(palette.hover))
                .on_click(cx.listener(|shell, _, window, cx| shell.close_settings(window, cx))),
            self.tr("关闭设置", "Close Settings"),
        );
        let save = self.navigation_tooltip(
            self.dialog_button(
                "settings-json-save",
                self.tr("保存", "Save"),
                can_save,
                can_save,
            )
            .h(px(34.0))
            .px_3()
            .when(!can_save, |button| button.border_color(palette.line))
            .when(can_save, |button| {
                button
                    .tab_index(0)
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.save_settings_json(window, cx);
                    }))
            }),
            format!("保存设置 {shortcut}"),
        );
        let gutter = if compact { 16.0 } else { 40.0 };
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .justify_center()
            .px(px(gutter))
            .pt(px(titlebar_height + 10.0))
            .pb(px(if compact { 16.0 } else { 28.0 }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(1000.0))
                    .min_w_0()
                    .min_h_0()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_none()
                            .child(back)
                            .child(icon("chevron-right", 12.0, palette.muted))
                            .child(
                                self.text(
                                    Field::SettingsFile.label(self.preferences.locale),
                                    15.0,
                                    palette.text,
                                )
                                .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(div().flex_1())
                            .child(close),
                    )
                    .child(
                        div()
                            .id("settings-json-editor")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .rounded(px(12.0))
                            .border_1()
                            .border_color(palette.line)
                            .bg(palette.bg)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_none()
                                    .gap_2()
                                    .min_h(px(if compact { 50.0 } else { 40.0 }))
                                    .px_3()
                                    .bg(palette.side)
                                    .border_b_1()
                                    .border_color(palette.line)
                                    .child(icon("file-text", 15.0, palette.muted))
                                    .child(
                                        self.text(
                                            self.tr("设置文件", "Settings File"),
                                            12.0,
                                            palette.text,
                                        )
                                        .min_w_0()
                                        .truncate(),
                                    )
                                    .when_some(settings_path, |bar, path| {
                                        bar.child(
                                            self.setting_choice(
                                                "settings-copy-json-path",
                                                self.tr("复制路径", "Copy Path"),
                                                false,
                                            )
                                            .ml_auto()
                                            .flex_none()
                                            .on_click(
                                                move |_, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(path.clone()),
                                                    );
                                                },
                                            ),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_hidden()
                                    .py_2()
                                    .child(self.settings_json_input(cx)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_none()
                                    .bg(palette.side)
                                    .border_t_1()
                                    .border_color(palette.line)
                                    .when_some(error, |footer, error| {
                                        footer.child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .gap_2()
                                                .px_3()
                                                .py_2()
                                                .border_b_1()
                                                .border_color(palette.line)
                                                .child(self.text(
                                                    error.to_string(),
                                                    12.0,
                                                    palette.danger,
                                                ))
                                                .when(conflict, |notice| {
                                                    notice.child(
                                                        self.setting_choice(
                                                            "settings-json-reload",
                                                            self.tr(
                                                                "放弃草稿并重新载入",
                                                                "Discard Draft and Reload",
                                                            ),
                                                            false,
                                                        )
                                                        .on_click(cx.listener(
                                                            |shell, _, window, cx| {
                                                                if let Err(error) =
                                                                    shell.load_json_draft()
                                                                    && let Some(draft) = &mut shell
                                                                        .settings
                                                                        .json_draft
                                                                {
                                                                    draft.status = Some(Err(error));
                                                                }
                                                                shell
                                                                    .settings
                                                                    .json_focus
                                                                    .focus(window);
                                                                cx.notify();
                                                            },
                                                        )),
                                                    )
                                                }),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .min_h(px(50.0))
                                            .px_3()
                                            .py_1()
                                            .when(saved, |bar| {
                                                bar.child(icon("check", 14.0, palette.success))
                                            })
                                            .when(saved, |bar| {
                                                bar.child(self.text(
                                                    self.tr("已保存并应用", "Saved and Applied"),
                                                    12.0,
                                                    palette.success,
                                                ))
                                            })
                                            .when(dirty, |bar| {
                                                bar.child(self.text(
                                                    self.tr("未保存的更改", "Unsaved Changes"),
                                                    12.0,
                                                    palette.muted,
                                                ))
                                            })
                                            .child(div().flex_1())
                                            .child(
                                                self.text(shortcut, 11.0, palette.muted)
                                                    .px_1()
                                                    .rounded(px(4.0))
                                                    .border_1()
                                                    .border_color(palette.line),
                                            )
                                            .child(save),
                                    ),
                            ),
                    ),
            )
    }

    fn set_message_width(&mut self, width: MessageWidth, cx: &mut Context<Self>) {
        if self.preferences.message_width != width {
            self.preferences.message_width = width;
            self.save_device_preferences();
            cx.notify();
        }
    }

    pub(super) fn message_width_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let locale = self.preferences.locale;
        let shell = cx.weak_entity();
        let label = Field::MessageWidth.label(locale);
        Button::new("header-message-width")
            .icon(IconName::Frame)
            .tooltip(label)
            .tab_stop(self.navigation_keyboard_enabled() && self.overlay.is_none())
            .ghost()
            .small()
            .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, cx| {
                let selected = shell
                    .upgrade()
                    .map(|shell| shell.read(cx).preferences.message_width);
                MessageWidth::OPTIONS.into_iter().fold(menu, |menu, width| {
                    let shell = shell.clone();
                    menu.item(
                        PopupMenuItem::new(width.label(locale))
                            .checked(selected == Some(width))
                            .on_click(move |_, _, cx| {
                                let _ = shell
                                    .update(cx, |shell, cx| shell.set_message_width(width, cx));
                            }),
                    )
                })
            })
    }

    fn appearance_settings(&self, cx: &mut Context<Self>) -> Vec<SettingsRow> {
        let (default_font, larger_font, font_button_width) =
            if self.preferences.theme_definition().design.is_some() {
                (
                    self.tr("主题默认", "Theme Default"),
                    self.tr("加大", "Larger"),
                    110.0,
                )
            } else {
                ("16 px", "18 px", 56.0)
            };
        let mut rows = vec![
            self.settings_heading(self.tr("主题", "Theme"), false),
            self.settings_row(
                Field::Color,
                div().flex().flex_wrap().gap_1().children(
                    [
                        (
                            "settings-system",
                            self.tr("跟随系统", "System"),
                            ColorMode::System,
                        ),
                        ("settings-light", self.tr("浅色", "Light"), ColorMode::Light),
                        ("settings-dark", self.tr("深色", "Dark"), ColorMode::Dark),
                    ]
                    .map(|(id, label, color)| {
                        self.setting_option(id, label, self.preferences.color == color, 68.0)
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                shell.preferences.color = color;
                                shell.save_preferences(window, cx);
                            }))
                    }),
                ),
            ),
            self.settings_row(
                Field::Theme,
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.theme_choices(cx))
                    .child(self.theme_file_controls(cx)),
            ),
            self.settings_heading(self.tr("对话头像", "Conversation Avatars"), true),
            self.settings_row(
                Field::UserAvatar,
                self.avatar_controls(AvatarRole::User, cx),
            ),
            self.settings_row(
                Field::AssistantAvatar,
                self.avatar_controls(AvatarRole::Assistant, cx),
            ),
        ];
        if let Some(error) = self.avatar_error() {
            rows.push(SettingsRow(
                None,
                self.text(error.to_owned(), 12.0, self.palette.danger)
                    .into_any_element(),
            ));
        }
        rows.extend([
            self.settings_heading(self.tr("菜单与侧栏", "Menu and Sidebar"), true),
            self.settings_row(
                Field::CollaborationShortcut,
                self.setting_switch(
                    Entry::Collaboration.key(),
                    self.preferences.entries.shows(Entry::Collaboration),
                )
                .on_click(cx.listener(|shell, _, _, cx| {
                    shell.preferences.entries.toggle(Entry::Collaboration);
                    shell.save_device_preferences();
                    cx.notify();
                })),
            ),
            self.settings_heading(self.tr("字体与阅读", "Typography and Reading"), true),
        ]);
        rows.extend(
            [
                (
                    "settings-layout",
                    Field::Layout,
                    self.tr("阅读", "Reading"),
                    self.tr("经典", "Classic"),
                    56.0,
                    self.preferences.classic,
                    (|p: &mut Preferences, v| p.classic = v) as fn(&mut Preferences, bool),
                ),
                (
                    "settings-font-size",
                    Field::FontSize,
                    default_font,
                    larger_font,
                    font_button_width,
                    self.preferences.large_text,
                    |p, v| p.large_text = v,
                ),
                (
                    "settings-density",
                    Field::Density,
                    self.tr("舒适", "Comfortable"),
                    self.tr("紧凑", "Compact"),
                    56.0,
                    self.preferences.compact,
                    |p, v| p.compact = v,
                ),
                (
                    "settings-tool-activity",
                    Field::ToolActivity,
                    self.tr("分组摘要", "Grouped"),
                    self.tr("全部展开", "Expanded"),
                    84.0,
                    self.preferences.expand_tool_activity,
                    |p, v| p.expand_tool_activity = v,
                ),
            ]
            .map(|(id, title, first, second, width, active, apply)| {
                self.settings_row(
                    title,
                    div().flex().flex_wrap().gap_1().children(
                        [(first, false), (second, true)].map(|(label, value)| {
                            self.setting_option(
                                (id, usize::from(value)),
                                label,
                                value == active,
                                width,
                            )
                            .on_click(cx.listener(
                                move |shell, _, window, cx| {
                                    apply(&mut shell.preferences, value);
                                    shell.save_preferences(window, cx);
                                },
                            ))
                        }),
                    ),
                )
            }),
        );
        rows.push(
            self.settings_row(
                Field::MessageWidth,
                div().flex().flex_wrap().gap_1().children(
                    MessageWidth::OPTIONS
                        .into_iter()
                        .enumerate()
                        .map(|(index, width)| {
                            self.setting_choice(
                                ("settings-message-width", index),
                                width.label(self.preferences.locale),
                                self.preferences.message_width == width,
                            )
                            .on_click(cx.listener(
                                move |shell, _, _, cx| {
                                    shell.set_message_width(width, cx);
                                },
                            ))
                        }),
                ),
            ),
        );
        rows.push(
            self.settings_row(
                Field::CodeNumbers,
                self.setting_switch("settings-code-numbers", self.preferences.code_numbers)
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.preferences.code_numbers = !shell.preferences.code_numbers;
                        shell.save_device_preferences();
                        cx.notify();
                    })),
            ),
        );
        rows
    }

    fn theme_choices(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        div().flex().flex_wrap().gap_2().children(
            theme::presets()
                .iter()
                .chain(self.preferences.custom_themes.iter())
                .enumerate()
                .map(|(index, definition)| {
                    let preview =
                        Palette::from_theme(definition, self.dark, self.preferences.compact);
                    let selected = self.preferences.theme == definition.id;
                    let id = definition.id.clone();
                    self.setting_choice(("settings-preset", index), "", selected)
                        .w(px(if self.settings.compact { 140.0 } else { 104.0 }))
                        .h(px(62.0))
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .w_full()
                                .h(px(24.0))
                                .px_2()
                                .rounded(px(4.0))
                                .bg(preview.bg)
                                .border_1()
                                .border_color(preview.line)
                                .child(
                                    div().flex().gap_1().children(
                                        [preview.side, preview.keyword, preview.text].map(
                                            |color| div().size(px(9.0)).rounded_full().bg(color),
                                        ),
                                    ),
                                )
                                .when(selected, |swatch| {
                                    swatch.child(icon("check", 13.0, preview.text))
                                }),
                        )
                        .child(
                            self.text(definition.name.clone(), 12.0, palette.text)
                                .w_full()
                                .truncate()
                                .text_center(),
                        )
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            shell.preferences.theme.clone_from(&id);
                            shell.save_preferences(window, cx);
                        }))
                }),
        )
    }

    fn shortcut_settings(&self) -> Vec<SettingsRow> {
        let palette = self.palette;
        let shortcuts: [(&str, &[&str]); 7] = [
            (
                self.tr("关闭对话框或抽屉", "Close the dialog or drawer"),
                &["Esc"],
            ),
            (
                self.tr("移至下一个控件", "Move to the next control"),
                &["Tab"],
            ),
            (
                self.tr("移至上一个控件", "Move to the previous control"),
                &["Shift", "Tab"],
            ),
            (self.tr("发送消息", "Send message"), &["Enter"]),
            (
                self.tr("消息换行", "Insert a line break"),
                &["Shift", "Enter"],
            ),
            (
                self.tr(
                    "定位首个设置搜索结果",
                    "Focus the first settings search result",
                ),
                &["Enter"],
            ),
            (
                self.tr("浏览设置搜索结果", "Browse settings search results"),
                &["↑", "↓"],
            ),
        ];
        super::workbench_search::COMMANDS
            .iter()
            .filter_map(|command| command.shortcut.map(|binding| (command.label, binding)))
            .map(|((chinese, english), (key, shift))| {
                let keys = [
                    super::PRIMARY_MODIFIER_LABEL,
                    if shift { "Shift" } else { "" },
                    key,
                ];
                (
                    self.tr(chinese, english),
                    keys.into_iter()
                        .filter(|key| !key.is_empty())
                        .collect::<Vec<_>>(),
                )
            })
            .chain(
                shortcuts
                    .into_iter()
                    .map(|(label, keys)| (label, keys.to_vec())),
            )
            .map(|(label, keys)| {
                SettingsRow(
                    None,
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .min_h(px(46.0))
                        .border_t_1()
                        .border_color(palette.line)
                        .child(self.text(label, 13.0, palette.text))
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .gap_1()
                                .children(keys.iter().map(|key| {
                                    self.text(*key, 12.0, palette.text)
                                        .min_w(px(23.0))
                                        .px_1()
                                        .text_center()
                                        .rounded(px(4.0))
                                        .bg(palette.subtle)
                                        .border_1()
                                        .border_color(palette.line)
                                })),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn notification_settings(&self, cx: &mut Context<Self>) -> Vec<SettingsRow> {
        vec![
            self.settings_heading(self.tr("工作台提示", "Workbench Alerts"), false),
            self.settings_row(
                Field::NotifyFinish,
                self.setting_switch("settings-notify-finish", self.preferences.notify_finish)
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.preferences.notify_finish = !shell.preferences.notify_finish;
                        if !shell.preferences.notify_finish {
                            shell.finish_notice = None;
                            shell.clear_session_alert();
                        }
                        shell.save_preferences(window, cx);
                    })),
            ),
            self.settings_row(
                Field::UpdateNotices,
                self.setting_switch(
                    "settings-show-update-notices",
                    self.preferences.show_update_notices,
                )
                .on_click(cx.listener(|shell, _, _, cx| {
                    shell.preferences.show_update_notices = !shell.preferences.show_update_notices;
                    shell.save_device_preferences();
                    cx.notify();
                })),
            ),
        ]
    }

    fn settings_heading(&self, label: &'static str, after_group: bool) -> SettingsRow {
        SettingsRow(
            None,
            self.text(label, 15.0, self.palette.text)
                .font_weight(FontWeight::SEMIBOLD)
                .mb_3()
                .when(after_group, |heading| heading.mt_7())
                .into_any_element(),
        )
    }

    fn settings_row(&self, field: Field, control: impl IntoElement) -> SettingsRow {
        let stacked = field == Field::Theme
            || (self.settings.compact
                && field != Field::Context
                && field != Field::CodeNumbers
                && field != Field::CollaborationShortcut
                && field != Field::WebEntry
                && field != Field::NearbyDiscovery
                && field != Field::NotifyFinish);
        SettingsRow(
            Some(field),
            div()
                .flex()
                .gap_3()
                .min_h(px(64.0))
                .py_3()
                .border_t_1()
                .border_color(self.palette.line)
                .when(stacked, |row| row.flex_col().items_start())
                .when(!stacked, |row| row.items_center().justify_between())
                .child(
                    div()
                        .when(!stacked, |label| label.flex_1())
                        .min_w_0()
                        .child(
                            self.text(
                                field.label(self.preferences.locale),
                                14.0,
                                self.palette.text,
                            )
                            .font_weight(FontWeight::MEDIUM),
                        )
                        .child(
                            self.text(
                                field.description(self.preferences.locale),
                                12.0,
                                self.palette.muted,
                            )
                            .mt_1(),
                        ),
                )
                .child(
                    div()
                        .when(stacked, |control| control.w_full())
                        .when(!stacked, |control| control.flex_none())
                        .child(control),
                )
                .into_any_element(),
        )
    }

    pub(super) fn setting_switch(&self, id: &'static str, enabled: bool) -> gpui::Stateful<Div> {
        let palette = self.palette;
        self.setting_choice(id, "", false)
            .border_color(gpui::transparent_black())
            .gap_2()
            .child(self.text(
                if enabled {
                    self.tr("开启", "On")
                } else {
                    self.tr("关闭", "Off")
                },
                12.0,
                palette.muted,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .w(px(34.0))
                    .h(px(20.0))
                    .px(px(2.0))
                    .rounded_full()
                    .border_1()
                    .border_color(if enabled {
                        palette.text
                    } else {
                        palette.strong_line
                    })
                    .bg(if enabled { palette.text } else { palette.hover })
                    .when(enabled, |track| track.justify_end())
                    .child(div().size(px(14.0)).rounded_full().bg(palette.bg)),
            )
    }

    fn setting_option(
        &self,
        id: impl Into<ElementId>,
        label: &str,
        selected: bool,
        width: f32,
    ) -> gpui::Stateful<Div> {
        self.setting_choice(id, label, selected)
            .when(!self.settings.compact, |button| button.w(px(width)))
    }

    pub(super) fn setting_choice(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        selected: bool,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let id = id.into();
        let target = self
            .settings
            .target
            .is_some_and(|field| field.first_control() == id);
        self.button(id, "")
            .when(!label.is_empty(), |button| {
                button.child(self.text(label.to_owned(), 13.0, palette.text))
            })
            .when(target, |button| {
                button.track_focus(&self.settings.target_focus)
            })
            .h(px(if self.settings.compact { 44.0 } else { 34.0 }))
            .gap_1()
            .tab_index(0)
            .border_1()
            .border_color(palette.line)
            .when(selected, |button| {
                button
                    .bg(palette.hover)
                    .font_weight(FontWeight::SEMIBOLD)
                    .border_color(palette.muted)
            })
            .focus(|button| button.border_color(palette.text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_settings_field_is_searchable_by_both_localized_labels() {
        for &field in Field::ALL {
            for locale in Locale::OPTIONS {
                let label = field.label(locale);
                let results = search_destinations(label);
                assert!(
                    results.first().is_some_and(|result| {
                        result.field == Some(field) && result.section == field.details().section
                    }),
                    "expected the field for {label:?} first"
                );
                assert_eq!(
                    results
                        .iter()
                        .filter(|result| result.field == Some(field))
                        .count(),
                    1,
                    "expected one search result for {label:?}"
                );
            }
        }
    }

    #[test]
    fn settings_search_matches_aliases_and_prioritizes_exact_names() {
        let cases = [
            ("语言", Section::General, Some(Field::Language)),
            ("LANGUAGE", Section::General, Some(Field::Language)),
            ("locale", Section::General, Some(Field::Language)),
            #[cfg(target_os = "macos")]
            ("后台模式", Section::General, Some(Field::BackgroundMode)),
            #[cfg(target_os = "macos")]
            ("headless", Section::General, Some(Field::BackgroundMode)),
            ("简体中文", Section::General, Some(Field::Language)),
            ("English", Section::General, Some(Field::Language)),
            ("通知", Section::Notifications, None),
            ("FONT SIZE", Section::Appearance, Some(Field::FontSize)),
            (
                "消息区域宽度",
                Section::Appearance,
                Some(Field::MessageWidth),
            ),
            ("chat width", Section::Appearance, Some(Field::MessageWidth)),
            ("海湾蓝", Section::Appearance, Some(Field::Theme)),
            ("REDDIT", Section::Appearance, Some(Field::Theme)),
            ("API KEY", Section::Configuration, None),
            ("模型", Section::Configuration, None),
            ("Models", Section::Configuration, None),
            ("服务商", Section::Configuration, None),
            ("供应商管理", Section::Configuration, None),
            ("Provider Management", Section::Configuration, None),
            ("资源目录", Section::ResourceCatalog, None),
            ("Resource Catalog", Section::ResourceCatalog, None),
            ("资源配置", Section::ResourceConfiguration, None),
            (
                "Resource Configuration",
                Section::ResourceConfiguration,
                None,
            ),
            ("会话资源配置", Section::ResourceConfiguration, None),
            (
                "Conversation Resources",
                Section::ResourceConfiguration,
                None,
            ),
            ("项目资源配置", Section::ResourceConfiguration, None),
            (
                "Project Resource Configuration",
                Section::ResourceConfiguration,
                None,
            ),
            ("扩展功能入口", Section::FeatureEntries, None),
            ("功能入口", Section::FeatureEntries, None),
            (
                "Extension Feature Visibility",
                Section::FeatureEntries,
                None,
            ),
            (
                "工作协同快捷入口",
                Section::Appearance,
                Some(Field::CollaborationShortcut),
            ),
            (
                "Collaboration Shortcut",
                Section::Appearance,
                Some(Field::CollaborationShortcut),
            ),
            (
                "发现附近节点",
                Section::Collaboration,
                Some(Field::NearbyDiscovery),
            ),
            (
                "外部访问入口",
                Section::Collaboration,
                Some(Field::WebEntry),
            ),
            ("代码行号", Section::Appearance, Some(Field::CodeNumbers)),
            ("全部展开", Section::Appearance, Some(Field::ToolActivity)),
            ("高级编辑", Section::General, Some(Field::SettingsFile)),
            ("高级设置", Section::General, Some(Field::SettingsFile)),
            ("SETTINGS JSON", Section::General, Some(Field::SettingsFile)),
            ("settings.json", Section::General, Some(Field::SettingsFile)),
            ("自动更新", Section::About, Some(Field::AppUpdate)),
            ("下载网络", Section::DownloadNetwork, None),
            ("gh-proxy", Section::DownloadNetwork, None),
            ("App updates", Section::About, Some(Field::AppUpdate)),
            ("飞书", Section::ChatIntegrations, None),
            ("wecom", Section::ChatIntegrations, None),
            ("native-host", Section::FeatureEntries, None),
            ("关于", Section::About, None),
            ("ABOUT", Section::About, None),
            ("捐赠", Section::About, None),
        ];
        for (query, section, field) in cases {
            let results = search_destinations(query);
            assert!(
                results
                    .first()
                    .is_some_and(|result| { result.section == section && result.field == field }),
                "unexpected first result for {query}"
            );
        }
        for query in ["font missingword", "代码审查", "审查结果呈现方式", "review"] {
            assert!(
                search_destinations(query).is_empty(),
                "unexpected result for {query}"
            );
        }
    }
}
