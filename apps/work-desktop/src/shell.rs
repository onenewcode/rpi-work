//! Native workbench layout. The shared view model owns transcript ordering, tool
//! labels, code tokens and metrics.

#[path = "attachments.rs"]
pub(crate) mod attachments;
#[path = "browser.rs"]
mod browser;
#[path = "changelog.rs"]
mod changelog;
#[path = "chat_integrations.rs"]
mod chat_integrations;
#[path = "collaboration.rs"]
mod collaboration;
#[path = "composer_commands.rs"]
mod composer_commands;
#[path = "composer_config.rs"]
pub(crate) mod composer_config;
#[path = "plugins/mod.rs"]
mod desktop_plugins;
#[path = "draft_storage.rs"]
mod draft_storage;
#[path = "composer.rs"]
pub(crate) mod editor;
#[path = "feature_entries.rs"]
mod feature_entries;
#[path = "file_format.rs"]
mod file_format;
#[path = "file_reference.rs"]
mod file_reference;
#[path = "git_plugin.rs"]
pub(crate) mod git_plugin;
#[path = "help.rs"]
mod help;
#[path = "message_attachments.rs"]
mod message_attachments;
#[path = "message_queue.rs"]
mod message_queue;
#[path = "navigation.rs"]
mod navigation;
#[path = "node_connection.rs"]
mod node_connection;
#[path = "node_share.rs"]
mod node_share;
#[path = "project_files.rs"]
pub(crate) mod project_files;
#[path = "project_management.rs"]
pub(crate) mod project_management;
#[path = "provider_settings.rs"]
mod provider_settings;
#[path = "question.rs"]
mod question;
#[path = "resource_settings.rs"]
mod resource_settings;
#[path = "review.rs"]
mod review;
#[path = "rich_text.rs"]
mod rich_text;
#[path = "rpi_hosts.rs"]
mod rpi_hosts;
#[path = "session_action.rs"]
pub(crate) mod session_action;
#[path = "session_context.rs"]
mod session_context;
#[path = "session_filter.rs"]
mod session_filter;
#[path = "session_fork.rs"]
pub(crate) mod session_fork;
#[path = "session_management.rs"]
pub(crate) mod session_management;
#[path = "session_menu.rs"]
mod session_menu;
#[path = "session_storage.rs"]
mod session_storage;
#[path = "settings.rs"]
mod settings;
#[path = "startup.rs"]
pub(crate) mod startup;
#[path = "static_html.rs"]
mod static_html;
#[path = "text_selection.rs"]
mod text_selection;
#[path = "tool_timing.rs"]
mod tool_timing;
#[path = "transcript.rs"]
mod transcript;
#[path = "transcript_search.rs"]
mod transcript_search;
#[path = "user_history.rs"]
mod user_history;
#[path = "search.rs"]
mod workbench_search;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use desktop_plugins::Input as PluginInput;
use gpui::{
    Animation, AnimationExt, AnyElement, ClipboardItem, Context, CursorStyle, Div, FocusHandle,
    FontWeight, Hsla, MouseButton, MouseMoveEvent, ScrollHandle, SharedString, Task, Window,
    WindowControlArea, div, img, prelude::*, px, relative,
};
use rpi_extcore::reply::ReplyKind;
use serde_json::Value;
use work_client::{ClientError, LocalError};
use work_core::{ConnectionState, MessageBlock, RunPhase, RunProjection, SettlementOutcome};
use work_plugin_api::UiSlot;
use work_viewmodel::conversation::transcript_view::{
    self, ActivityItem, ContentRef, Part, ToolView,
};
use work_viewmodel::conversation::{markdown, tool_display};
use work_viewmodel::observability::metrics::{percent, tokens};
use work_viewmodel::session_controls::{
    PendingRequests, SessionControls, SessionObservation, UNSETTLED_REASON, controls,
};
use work_viewmodel::session_receipts::{command_admission, interpret_receipt};
use work_viewmodel::transcript::TranscriptOrder;

use crate::data::{Creation, Node, Prompt, SessionFrame, Snapshot};
use crate::icons::icon;
use crate::prompt::Draft;
use crate::theme::Palette;

#[derive(Clone, Copy, PartialEq, Eq)]
enum InstallFeedback {
    Working,
    UpdateAvailable,
    Success,
    Failed,
    Unconfirmed,
}

const PRIMARY_MODIFIER_LABEL: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl"
};

#[derive(Clone, Copy)]
enum WorkbenchShortcut {
    NewConversation,
    Navigation,
    Browser,
    Settings,
    Search,
    TranscriptFind,
}

impl WorkbenchShortcut {
    const BINDINGS: [(Self, &str, bool, (&str, &str)); 6] = [
        (
            Self::Search,
            "K",
            false,
            ("搜索与操作", "Search and actions"),
        ),
        (
            Self::TranscriptFind,
            "F",
            false,
            ("在当前会话中查找", "Find in conversation"),
        ),
        (
            Self::NewConversation,
            "N",
            false,
            ("新对话", "New conversation"),
        ),
        (Self::Navigation, "B", false, ("切换侧栏", "Toggle sidebar")),
        (
            Self::Browser,
            "B",
            true,
            ("切换浏览器面板", "Toggle browser panel"),
        ),
        (Self::Settings, ",", false, ("打开设置", "Open settings")),
    ];

    fn from_keystroke(stroke: &gpui::Keystroke) -> Option<Self> {
        if !primary_modifier(stroke.modifiers) || stroke.modifiers.alt || stroke.modifiers.function
        {
            return None;
        }
        Self::BINDINGS.iter().find_map(|&(action, key, shift, _)| {
            (stroke.key.eq_ignore_ascii_case(key) && stroke.modifiers.shift == shift)
                .then_some(action)
        })
    }
}

fn primary_modifier(modifiers: gpui::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        modifiers.platform && !modifiers.control
    } else {
        modifiers.control && !modifiers.platform
    }
}

const READING_WIDTH: f32 = 720.0;
const READING_INSET: f32 = 24.0;
const CONVERSATION_AVATAR_SIZE: f32 = 26.0;
const CONVERSATION_AVATAR_GAP: f32 = 8.0;
const PROGRESS_REPLY_GROUP: &str = "progress-reply";
const COMPACT_NAVIGATION_WIDTH: f32 = 700.0;
const EXPANDED_NAVIGATION_WIDTH: f32 = 1200.0;
const NAVIGATION_WIDTH: f32 = 275.0;
const WORKBENCH_RAIL_WIDTH: f32 = 42.0;
const MIN_DOCKED_CHAT_WIDTH: f32 = 600.0;
const MIN_INSPECTOR_WIDTH: f32 = 320.0;
const DONATION_URL: &str = "https://rpi.laofu.online/support.html";

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavigationLayout {
    Drawer,
    Collapsed,
    Expanded,
}

impl NavigationLayout {
    fn for_width(width: f32) -> Self {
        if width <= COMPACT_NAVIGATION_WIDTH {
            Self::Drawer
        } else if width < EXPANDED_NAVIGATION_WIDTH {
            Self::Collapsed
        } else {
            Self::Expanded
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Overlay {
    Navigation,
    Inspector,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum DraftKey {
    Session(usize),
    NewConversation(Option<usize>),
}

struct WelcomeSend {
    revision: u64,
    message: String,
    last_attachment: Option<u64>,
    attachment_count: usize,
}

impl WelcomeSend {
    fn matches(&self, draft: &Draft) -> bool {
        draft.can_send()
            && draft.input.revision == self.revision
            && draft.message() == self.message
            && draft.last_attachment() == self.last_attachment
            && draft.attachments.len() == self.attachment_count
    }
}

enum SessionCreation {
    New,
    Configure(work_viewmodel::config_requests::ConfigField),
    Send(WelcomeSend),
    Review,
}

enum CreationError {
    HostUnavailable,
    Failed(String),
    Unknown,
}

impl CreationError {
    fn message(&self) -> &str {
        match self {
            Self::HostUnavailable => "rpi 未能启动新会话。请检查默认模型及供应商凭据，然后重试。",
            Self::Failed(message) => message,
            Self::Unknown => "新建结果未知。重新连接后可查看节点会话列表。",
        }
    }
}

enum Row {
    User {
        key: String,
        durable_key: bool,
        text: String,
        attachments: Vec<ContentRef>,
    },
    Assistant {
        key: String,
        durable_key: bool,
        source: String,
        view: Rc<markdown::MarkdownView>,
        attachments: Vec<ContentRef>,
        reply: Option<ReplyActions>,
    },
    Failure {
        key: String,
        detail: String,
    },
    Activity {
        key: String,
        items: Vec<ActivityItem>,
    },
}

struct ReplyActions {
    entry_id: Option<String>,
    parts: Vec<Rc<markdown::MarkdownView>>,
}

impl Row {
    fn key(&self) -> &str {
        match self {
            Self::User { key, .. }
            | Self::Assistant { key, .. }
            | Self::Failure { key, .. }
            | Self::Activity { key, .. } => key,
        }
    }

    fn has_durable_key(&self) -> bool {
        match self {
            Self::User { durable_key, .. } | Self::Assistant { durable_key, .. } => *durable_key,
            Self::Failure { .. } => false,
            Self::Activity { items, .. } => items.iter().any(
                |item| matches!(item, ActivityItem::Tool { block, .. } if !block.id.is_empty()),
            ),
        }
    }

    fn spacing_before(&self, previous: Option<&Self>, compact: bool) -> f32 {
        let (comfortable, compact_spacing) = match (previous, self) {
            (None, _) => (0.0, 0.0),
            (Some(_), Self::Failure { .. }) => (6.0, 4.0),
            (Some(Self::User { .. }), Self::User { .. }) => (14.0, 10.0),
            (Some(_), Self::User { .. }) => (28.0, 18.0),
            (Some(Self::User { .. }), _) => (18.0, 12.0),
            (Some(Self::Activity { .. }), Self::Activity { .. }) => (8.0, 6.0),
            (Some(Self::Activity { .. }), Self::Assistant { .. }) => (12.0, 8.0),
            _ => (24.0, 14.0),
        };
        if compact {
            compact_spacing
        } else {
            comfortable
        }
    }
}

pub struct Shell {
    snapshot: Snapshot,
    node: Option<Node>,
    startup: Option<startup::Setup>,
    local_recovery: Option<startup::LocalRecovery>,
    watcher: Option<(Task<()>, tokio::task::AbortHandle)>,
    frame: Option<SessionFrame>,
    actions: HashMap<usize, session_action::Request>,
    next_action: u64,
    checking_receipts: HashSet<usize>,
    load_error: Option<String>,
    run_timing: session_context::RunTiming,
    tool_timings: tool_timing::ToolTimings,
    palette: Palette,
    preferences: settings::Preferences,
    settings: settings::Panel,
    changelog: Option<changelog::Dialog>,
    collaboration: collaboration::Panel,
    node_connection: node_connection::Form,
    node_share: node_share::Share,
    resource_tab: Option<resource_settings::ResourceTab>,
    resource_inspect_focus: FocusHandle,
    resource_settings: resource_settings::Panel,
    provider_settings: provider_settings::Panel,
    chat_integrations: chat_integrations::Panel,
    rpi_hosts: rpi_hosts::Panel,
    search: editor::SearchInput,
    resource_search: editor::SearchInput,
    workbench_search: workbench_search::Panel,
    session_context: session_context::Panel,
    finish_notice: Option<(SharedString, Task<()>)>,
    queue: message_queue::Panel,
    dark: bool,
    navigation_layout: NavigationLayout,
    navigation_open: Option<bool>,
    navigation: navigation::Panel,
    overview_open: bool,
    auto_hide_empty_changes: bool,
    inspector_full: bool,
    immersive: bool,
    immersive_overlay: Option<Overlay>,
    immersive_toggle: FocusHandle,
    inspector_focus: FocusHandle,
    inspector_width: Option<f32>,
    resizing_inspector: bool,
    overlay: Option<Overlay>,
    session_history: Vec<(Option<usize>, Option<usize>)>,
    history_position: usize,
    files: project_files::Panel,
    git_plugin: git_plugin::Plugin,
    comment: Option<review::Comment>,
    project_form: project_management::Form,
    project_menu: Option<navigation::ProjectMenu>,
    session_menu: Option<session_menu::Menu>,
    welcome_project_picker: bool,
    question: Option<question::Question>,
    session_management: session_management::Panel,
    session_filter: session_filter::Panel,
    session_fork: session_fork::Panel,
    session_catalog_revision: u64,
    browser: browser::Tabs,
    composer_config: composer_config::Panel,
    composer_commands: composer_commands::Menu,
    slash_catalog: composer_commands::SessionCatalog,
    desktop_plugins: desktop_plugins::Catalog,
    plugin_ui: desktop_plugins::State,
    file_references: file_reference::Panel,
    creating_session: Option<Task<()>>,
    review_after_bind: Option<usize>,
    send_after_bind: Option<(usize, WelcomeSend)>,
    creation_error: Option<CreationError>,
    creation_readback: Option<(usize, String)>,
    navigation_revision: u64,
    rows: Vec<Row>,
    transcript_history: Arc<Vec<Value>>,
    project: Option<usize>,
    session: Option<usize>,
    transcript_session: Option<usize>,
    transcript_scroll: ScrollHandle,
    transcript_focus: FocusHandle,
    transcript_search: transcript_search::Find,
    user_history: user_history::History,
    reading_keyboard_focus: bool,
    reading: transcript::Reading,
    drafts: HashMap<DraftKey, Draft>,
    draft_storage: Option<draft_storage::Storage>,
    _draft_observer: gpui::Subscription,
    _save_on_release: gpui::Subscription,
    _save_on_quit: gpui::Subscription,
    selecting_attachments: HashSet<DraftKey>,
    focus: FocusHandle,
    input_layout: Option<editor::Layout>,
    input_dragging: bool,
    order: TranscriptOrder,
    /// One-shot diagnostic so a headless launch can prove the first frame ran.
    traced: bool,
}

impl Shell {
    pub fn new(
        snapshot: Snapshot,
        node: Option<Node>,
        appearance: gpui::WindowAppearance,
        cx: &mut Context<Self>,
    ) -> Self {
        let fixture = node.is_none();
        let load_plugins = !fixture || snapshot.node.is_empty();
        let session = if fixture {
            snapshot
                .sessions
                .iter()
                .position(|session| session.id == "dark")
        } else {
            snapshot
                .sessions
                .iter()
                .enumerate()
                .filter(|(_, session)| !session.archived)
                .max_by_key(|(_, session)| session.updated_at)
                .map(|(index, _)| index)
        };
        let project = match session {
            Some(index) => snapshot
                .projects
                .iter()
                .position(|project| project.id == snapshot.sessions[index].project_id),
            None => (!snapshot.projects.is_empty()).then_some(0),
        };
        let mut order = TranscriptOrder::default();
        let rows = present_rows(
            &mut order,
            "fixture",
            &snapshot.history,
            &snapshot.blocks,
            None,
            PendingRequests::default(),
            &[],
        );
        let (settings, preferences) = settings::Panel::new(cx);
        let navigation = navigation::Panel::new(
            cx,
            project.map(|index| snapshot.projects[index].id.as_str()),
        );
        let mut shell = Self {
            session: session.filter(|_| fixture),
            transcript_session: session.filter(|_| fixture),
            transcript_scroll: ScrollHandle::new(),
            transcript_focus: cx.focus_handle(),
            transcript_search: transcript_search::Find::new(cx),
            user_history: user_history::History::new(cx),
            reading_keyboard_focus: false,
            project,
            transcript_history: snapshot.history.clone(),
            snapshot,
            node,
            startup: None,
            local_recovery: None,
            watcher: None,
            frame: None,
            actions: HashMap::new(),
            next_action: 0,
            checking_receipts: HashSet::new(),
            load_error: None,
            run_timing: session_context::RunTiming::default(),
            tool_timings: tool_timing::ToolTimings::default(),
            palette: Palette::from_theme(
                preferences.theme_definition(),
                false,
                preferences.compact,
            ),
            preferences,
            settings,
            changelog: None,
            collaboration: collaboration::Panel::default(),
            node_connection: node_connection::Form::new(cx),
            node_share: node_share::Share::new(cx),
            resource_tab: None,
            resource_inspect_focus: cx.focus_handle().tab_stop(true),
            resource_settings: resource_settings::Panel::default(),
            provider_settings: provider_settings::Panel::default(),
            chat_integrations: chat_integrations::Panel::default(),
            rpi_hosts: rpi_hosts::Panel::default(),
            search: editor::SearchInput::new(cx),
            resource_search: editor::SearchInput::new(cx),
            workbench_search: workbench_search::Panel::new(cx),
            session_context: session_context::Panel::new(cx),
            finish_notice: None,
            queue: message_queue::Panel::default(),
            dark: false,
            navigation_layout: NavigationLayout::Expanded,
            navigation_open: None,
            navigation,
            overview_open: false,
            auto_hide_empty_changes: true,
            inspector_full: false,
            immersive: false,
            immersive_overlay: None,
            immersive_toggle: cx.focus_handle().tab_stop(true),
            inspector_focus: cx.focus_handle(),
            inspector_width: None,
            resizing_inspector: false,
            overlay: None,
            session_history: vec![(project, session)],
            history_position: 0,
            files: project_files::Panel::default(),
            git_plugin: git_plugin::Plugin::new(cx),
            comment: None,
            project_form: project_management::Form::default(),
            project_menu: None,
            session_menu: None,
            welcome_project_picker: false,
            question: None,
            session_management: session_management::Panel::default(),
            session_filter: session_filter::Panel::new(cx),
            session_fork: session_fork::Panel::default(),
            session_catalog_revision: 0,
            browser: browser::Tabs::default(),
            composer_config: composer_config::Panel::default(),
            composer_commands: composer_commands::Menu::default(),
            slash_catalog: composer_commands::SessionCatalog::default(),
            plugin_ui: desktop_plugins::State::default(),
            desktop_plugins: if load_plugins {
                desktop_plugins::Catalog::load_local()
            } else {
                desktop_plugins::Catalog::default()
            },
            file_references: file_reference::Panel::default(),
            creating_session: None,
            review_after_bind: None,
            send_after_bind: None,
            creation_error: None,
            creation_readback: None,
            navigation_revision: 0,
            rows,
            reading: transcript::Reading::default(),
            drafts: HashMap::new(),
            draft_storage: (!fixture).then(draft_storage::Storage::new).flatten(),
            _draft_observer: cx.observe_self(|shell, cx| {
                shell.persist_drafts(cx.background_executor());
            }),
            _save_on_release: cx.on_release(|shell, cx| {
                shell.persist_drafts(cx.background_executor());
                shell.save_reading_state(cx.background_executor());
            }),
            _save_on_quit: cx.on_app_quit(|shell, cx| {
                let executor = cx.background_executor();
                shell.persist_drafts(executor);
                shell.save_reading_state(executor);
                let drafts: Vec<_> = shell
                    .draft_storage
                    .iter()
                    .flat_map(|storage| storage.writers())
                    .collect();
                let reading: Vec<_> = shell.reading.writers().collect();
                executor.spawn(async move {
                    for writer in drafts {
                        writer.flush();
                    }
                    for writer in reading {
                        writer.flush();
                    }
                })
            }),
            selecting_attachments: HashSet::new(),
            focus: cx.focus_handle(),
            input_layout: None,
            input_dragging: false,
            order,
            traced: false,
        };
        shell.apply_appearance(appearance, true);
        if load_plugins {
            cx.observe_global::<desktop_plugins::Store>(|shell, cx| {
                shell
                    .desktop_plugins
                    .set_archives(cx.global::<desktop_plugins::Store>().clone());
                cx.notify();
            })
            .detach();
            cx.observe_global::<desktop_plugins::DevicePreferences>(|shell, cx| {
                shell
                    .desktop_plugins
                    .set_preferences(cx.global::<desktop_plugins::DevicePreferences>().0.clone());
                cx.notify();
            })
            .detach();
        }
        if !fixture {
            shell.start_session_catalog(cx);
            shell.start_remote_health(cx);
            shell.change_session(session, cx);
            shell.show_project_tab(project_files::Tab::Changes, cx);
        }
        shell
    }

    pub fn focus_composer(&self, window: &mut Window) {
        self.browser.restore_composer_focus();
        self.focus.focus(window);
    }

    fn draft_key(&self) -> DraftKey {
        self.session
            .map_or(DraftKey::NewConversation(self.project), DraftKey::Session)
    }

    fn select_project(&mut self, index: usize, cx: &mut Context<Self>) {
        self.welcome_project_picker = false;
        self.set_project(Some(index), cx);
        self.navigate_session(None, cx);
    }

    fn set_project(&mut self, project: Option<usize>, cx: &mut Context<Self>) {
        if self.project != project {
            self.cancel_comment();
            if self.session.is_none() {
                if let Some(draft) = self.drafts.get_mut(&self.draft_key()) {
                    draft.input.finish_composition();
                }
                self.input_layout = None;
                self.input_dragging = false;
            }
            self.close_session_filter_menu();
            self.project = project;
            self.auto_hide_empty_changes = true;
            self.reset_resource_catalog();
            self.plugin_ui.suspend_scoped_inspector(true);
            self.navigation_revision += 1;
            self.reset_project_files(cx);
        }
    }

    fn select_session(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.snapshot.sessions[index].visible() {
            return;
        }
        self.navigation.selected_in_project = false;
        self.session_menu = None;
        self.project_menu = None;
        self.close_session_filter_menu();
        self.welcome_project_picker = false;
        let project = self
            .snapshot
            .projects
            .iter()
            .position(|project| project.id == self.snapshot.sessions[index].project_id);
        self.set_project(project, cx);
        self.navigate_session(Some(index), cx);
        if self.overlay == Some(Overlay::Navigation) {
            self.overlay = None;
        }
    }

    fn navigate_session(&mut self, session: Option<usize>, cx: &mut Context<Self>) {
        self.close_resource_catalog();
        let target = (self.project, session);
        if self.session_history[self.history_position] != target {
            self.session_history.truncate(self.history_position + 1);
            self.session_history.push(target);
            self.history_position += 1;
        }
        self.change_session(session, cx);
    }

    fn history_target(&self, forward: bool) -> Option<usize> {
        let available = |&index: &usize| {
            let (project, session) = self.session_history[index];
            project.is_none_or(|project| !self.snapshot.projects[project].removed)
                && session.is_none_or(|session| self.snapshot.sessions[session].visible())
        };
        if forward {
            (self.history_position + 1..self.session_history.len()).find(available)
        } else {
            (0..self.history_position).rev().find(available)
        }
    }

    fn step_history(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(position) = self.history_target(forward) else {
            return;
        };
        self.history_position = position;
        let (project, session) = self.session_history[self.history_position];
        self.set_project(project, cx);
        self.change_session(session, cx);
    }

    fn can_create_session(&self) -> bool {
        self.node.is_some()
            && !self.local_node_unavailable()
            && self.project.is_some()
            && !self.project_form.registering()
            && self.creating_session.is_none()
            && self
                .creation_readback
                .as_ref()
                .is_none_or(|(project, _)| self.project == Some(*project))
            && !self.selecting_attachments.contains(&self.draft_key())
            && !self.session_fork.in_flight()
            && !matches!(self.creation_error, Some(CreationError::Unknown))
    }

    fn create_session(&mut self, source: SessionCreation, cx: &mut Context<Self>) {
        let detached_review = matches!(source, SessionCreation::Review);
        if !self.can_create_session() {
            return;
        }
        let (Some(node), Some(project)) = (self.node.as_ref(), self.project) else {
            return;
        };
        if detached_review && self.creation_readback.is_some() {
            return;
        }
        let retry = self.creation_readback.take();
        let (project, id) = retry.map_or((project, None), |(project, id)| (project, Some(id)));
        let work = node.create_session(
            self.snapshot.projects[project].id.clone(),
            id,
            detached_review,
        );
        let revision = self.navigation_revision;
        let welcome = self.session.is_none();
        self.creation_error = None;
        self.creating_session = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |shell, cx| {
                shell.creating_session = None;
                match result {
                    Ok(Creation::Created(session)) => {
                        let existing = shell
                            .snapshot
                            .sessions
                            .iter()
                            .position(|item| item.id == session.id);
                        if detached_review && (existing.is_some() || session.archived) {
                            shell
                                .files
                                .set_review_notice("节点未确认一个新的可用审阅会话。");
                            cx.notify();
                            return;
                        }
                        shell.session_catalog_revision += 1;
                        let index = match existing {
                            Some(index) => {
                                shell.snapshot.sessions[index] = session;
                                index
                            }
                            None => {
                                shell.snapshot.sessions.push(session);
                                shell.snapshot.sessions.len() - 1
                            }
                        };
                        if shell.project == Some(project) && shell.navigation_revision == revision {
                            let welcome_key = DraftKey::NewConversation(Some(project));
                            if welcome
                                && !detached_review
                                && existing.is_none()
                                && !shell.snapshot.sessions[index].archived
                            {
                                shell.move_draft(welcome_key, DraftKey::Session(index));
                            }
                            shell.select_session(index, cx);
                            if !shell.snapshot.sessions[index].archived {
                                match source {
                                    SessionCreation::Configure(field) => {
                                        shell.composer_config.open_after_bind = Some(field);
                                    }
                                    SessionCreation::Send(send) if existing.is_none() => {
                                        shell.send_after_bind = Some((index, send));
                                    }
                                    _ => (),
                                }
                            }
                            if detached_review {
                                shell.review_after_bind = Some(index);
                                shell.files.set_review_notice("正在绑定独立审阅会话…");
                            }
                        }
                    }
                    Ok(Creation::ReadFailed { id, error }) => {
                        shell.creation_readback = Some((project, id));
                        shell.creation_error = Some(CreationError::Failed(format!(
                            "节点已创建会话，读取详情失败：{error}"
                        )));
                        if detached_review && shell.navigation_revision == revision {
                            shell
                                .files
                                .set_review_notice("独立审阅未提交。可从左栏核对已创建的会话。");
                        }
                    }
                    Ok(Creation::WriteFailed(ClientError::Local(LocalError::Service {
                        kind: ReplyKind::HostUnavailable,
                        ..
                    }))) => {
                        shell.creation_error = Some(CreationError::HostUnavailable);
                        if detached_review && shell.navigation_revision == revision {
                            shell
                                .files
                                .set_review_notice(CreationError::HostUnavailable.message());
                        }
                    }
                    Ok(Creation::WriteFailed(error)) if rejected(&error) => {
                        shell.creation_error =
                            Some(CreationError::Failed(format!("新建对话失败：{error}")));
                        if detached_review && shell.navigation_revision == revision {
                            shell
                                .files
                                .set_review_notice(format!("创建独立审阅会话失败：{error}"));
                        }
                    }
                    _ => {
                        shell.creation_error = Some(CreationError::Unknown);
                        if detached_review && shell.navigation_revision == revision {
                            shell
                                .files
                                .set_review_notice("独立审阅未提交。请核对节点会话列表。");
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn change_session(&mut self, session: Option<usize>, cx: &mut Context<Self>) {
        if let Some(index) = session {
            self.visit_session_result(index);
        }
        let changed = self.session != session;
        if !changed && self.load_error.is_none() {
            self.restore_draft(self.draft_key());
            cx.notify();
            return;
        }
        if changed {
            self.navigation.selected_in_project = false;
            self.transcript_search.reset();
            self.plugin_ui.close_message_menu();
            self.user_history.reset();
            self.immersive = false;
            self.immersive_overlay = None;
            self.session_context.reset();
            self.session_fork.invalidate_follow();
            self.close_question();
            self.cancel_comment();
            self.close_session_management();
            self.review_after_bind = None;
            self.send_after_bind = None;
            self.composer_config.close_menu();
            self.welcome_project_picker = false;
            self.files.cancel_review_check();
            self.plugin_ui.suspend_scoped_inspector(false);
            self.navigation_revision += 1;
            if let Some(draft) = self.drafts.get_mut(&self.draft_key()) {
                draft.input.finish_composition();
            }
            self.input_layout = None;
            self.input_dragging = false;
            if let Some(index) = session {
                self.load_reading_state(index);
            }
            self.save_reading_state(cx.background_executor());
            self.reading.switch(
                self.session,
                session,
                &self.transcript_scroll,
                self.node.is_some(),
            );
            self.transcript_scroll = ScrollHandle::new();
            if self.node.is_some() {
                self.transcript_session = None;
                self.rows.clear();
                self.transcript_history = Arc::default();
            }
        }
        self.session = session;
        self.restore_draft(self.draft_key());
        if changed && session.is_none() {
            self.auto_hide_empty_changes = true;
            if self.files.tab == project_files::Tab::Changes && self.files.changes_empty().is_some()
            {
                self.reset_project_files(cx);
            }
        }
        if self.session.is_some() {
            self.read_session_management_capabilities(cx);
        }
        self.rebind_session(cx);
    }

    fn rebind_session(&mut self, cx: &mut Context<Self>) {
        self.slash_catalog = composer_commands::SessionCatalog::default();
        self.queue.select();
        self.composer_config.reset_observation();
        self.frame = None;
        self.run_timing = session_context::RunTiming::default();
        self.tool_timings = tool_timing::ToolTimings::default();
        self.load_error = None;
        if let Some((_, request)) = self.watcher.take() {
            request.abort();
        }
        if let Some((node, index)) = self.node.as_ref().zip(self.session) {
            let session_id = self.snapshot.sessions[index].id.clone();
            let (mut updates, cancel) = node.watch(session_id);
            let executor = cx.background_executor().clone();
            let display = cx.spawn(async move |this, cx| {
                let mut pending = None;
                loop {
                    let result = match pending.take() {
                        Some(result) => result,
                        None => match updates.recv().await {
                            Some(result) => result,
                            None => break,
                        },
                    };
                    let result = match result {
                        Ok(frame) if frame.event == "message_update" => {
                            let deadline = executor.timer(Duration::from_millis(16));
                            let (frame, boundary) =
                                frame.coalesce_updates(&mut updates, deadline).await;
                            pending = boundary;
                            Ok(frame)
                        }
                        result => result,
                    };
                    let stop = this
                        .update(cx, |shell, cx| {
                            if shell.session != Some(index) {
                                return true;
                            }
                            match result {
                                Ok(frame) => shell.apply_frame(index, frame, cx),
                                Err(error) => {
                                    shell.frame = None;
                                    shell.slash_catalog =
                                        composer_commands::SessionCatalog::default();
                                    shell.run_timing = session_context::RunTiming::default();
                                    shell.tool_timings = tool_timing::ToolTimings::default();
                                    shell.composer_config.close_menu();
                                    shell.composer_config.reset_observation();
                                    shell.load_error = Some(error.to_string());
                                    shell.session_fork.invalidate_follow();
                                    shell.send_after_bind = None;
                                    if shell.review_after_bind.take().is_some() {
                                        shell.files.set_review_notice(
                                            "独立审阅会话绑定失败，审阅尚未提交。",
                                        );
                                    }
                                }
                            }
                            cx.notify();
                            shell.load_error.is_some()
                        })
                        .unwrap_or(true);
                    if stop {
                        break;
                    }
                }
            });
            self.watcher = Some((display, cancel));
        }
        cx.notify();
    }

    fn show_finish_notice(&mut self, outcome: &SettlementOutcome, cx: &mut Context<Self>) {
        let message = match outcome {
            SettlementOutcome::Completed => "任务已完成",
            SettlementOutcome::Failed => "任务执行失败",
            SettlementOutcome::Interrupted => "任务已停止",
            SettlementOutcome::Suspended => "任务已暂停",
            SettlementOutcome::Declined => "任务已拒绝",
            SettlementOutcome::Compacted | SettlementOutcome::Unknown(_) => return,
        };
        self.show_workbench_notice(message, Duration::from_secs(3), cx);
    }

    fn show_workbench_notice(
        &mut self,
        message: impl Into<SharedString>,
        duration: Duration,
        cx: &mut Context<Self>,
    ) {
        let timer = cx.background_executor().timer(duration);
        let expiry = cx.spawn(async move |shell, cx| {
            timer.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_notice = None;
                cx.notify();
            });
        });
        self.finish_notice = Some((message.into(), expiry));
        cx.notify();
    }

    fn apply_frame(&mut self, index: usize, frame: SessionFrame, cx: &mut Context<Self>) {
        self.run_timing.observe(&frame.event, frame.observed_at);
        self.tool_timings.observe(&frame);
        if self.preferences.notify_finish
            && frame.event == "agent_settled"
            && !self
                .frame
                .as_ref()
                .is_some_and(|previous| matches!(previous.projection.phase, RunPhase::Settled(_)))
            && let RunPhase::Settled(outcome) = &frame.projection.phase
        {
            self.show_finish_notice(outcome, cx);
        }
        if frame.projection.connection != work_core::ConnectionState::Online {
            self.session_fork.invalidate_follow();
        }
        if frame.projection.connection == work_core::ConnectionState::Online
            && self
                .question
                .as_ref()
                .is_some_and(|question| !question.current(index, &frame.dialogs))
        {
            self.close_question();
        }
        if self
            .actions
            .get_mut(&index)
            .is_some_and(|request| request.observe(&frame))
        {
            self.actions.remove(&index);
        }
        self.queue.observe(index, &frame);
        let draft = self.drafts.entry(DraftKey::Session(index)).or_default();
        draft.observe(
            &frame.event,
            &frame.projection.phase,
            &frame.projection.connection,
        );
        let pending = self.pending_session_requests();
        let rows = present_rows(
            &mut self.order,
            &frame.session_id,
            &frame.history,
            &frame.projection.blocks,
            Some(&frame.projection),
            pending,
            &self.rows,
        );
        self.rows = rows;
        self.transcript_history = frame.history.clone();
        self.transcript_session = Some(index);
        self.refresh_transcript_search(true);
        if std::env::var_os("RPI_GPUI_TRACE").is_some() {
            if frame.event.is_empty() {
                eprintln!("session loaded: {} transcript rows", self.rows.len());
            } else if matches!(
                frame.event.as_str(),
                "message_update"
                    | "agent_settled"
                    | "agent_start"
                    | "ui_dialog_request"
                    | "ui_dialog_closed"
                    | "connection_reconnecting"
                    | "connection_online"
            ) {
                eprintln!("session event: {}", frame.event);
            }
        }
        let final_access = matches!(frame.event.as_str(), "" | "access" | "connection_online");
        let refresh_queue = final_access
            || matches!(frame.event.as_str(), "agent_start" | "turn_end")
            || (self.queue.has_deferred(index) && frame.event == "agent_settled");
        let refresh_config = final_access;
        let clear_config = frame.access.is_none();
        if matches!(
            frame.event.as_str(),
            "connection_offline" | "connection_reconnecting" | "resync_required"
        ) {
            self.slash_catalog = composer_commands::SessionCatalog::default();
        }
        self.frame = Some(frame);
        if final_access && !clear_config {
            self.observe_slash_commands(cx);
        }
        if refresh_queue {
            self.refresh_queue(cx);
        }
        if self.review_after_bind == Some(index) {
            if self.session_controls().send {
                self.review_after_bind = None;
                self.files.clear_review_notice();
                self.send_prompt(true, cx);
            } else if final_access {
                self.review_after_bind = None;
                self.files
                    .set_review_notice("独立会话未确认可发送，审阅尚未提交。");
            }
        }
        if self
            .send_after_bind
            .as_ref()
            .is_some_and(|(pending, _)| *pending == index)
            && (final_access || self.session_controls().send)
        {
            let send = self.send_after_bind.take();
            if self.session_controls().send
                && send.is_some_and(|(_, send)| {
                    self.drafts
                        .get(&DraftKey::Session(index))
                        .is_some_and(|draft| send.matches(draft))
                })
            {
                self.send_prompt(false, cx);
            }
        }
        if refresh_config {
            self.observe_config(cx);
        } else if clear_config {
            self.composer_config.reset_observation();
        } else {
            self.composer_config
                .close_if_locked(&self.session_controls());
        }
        self.send_deferred_prompt(cx);
    }

    fn pending_session_requests(&self) -> PendingRequests {
        let draft = self.drafts.get(&self.draft_key());
        let mut pending = draft.map(Draft::pending).unwrap_or_default();
        pending.configuring |= self.provider_settings.reloading();
        pending.submitting |= self.files.checking_review()
            || self.session_management.blocks_session(self.session)
            || self.session_fork.blocks_session(self.session);
        if let Some(request) = self.session.and_then(|index| self.actions.get(&index)) {
            request.apply_pending(&mut pending);
        }
        if let Some(index) = self.session {
            self.composer_config.pending(index, &mut pending);
            self.queue.pending(index, &mut pending);
        }
        pending
    }

    fn session_controls(&self) -> SessionControls {
        if self.local_node_unavailable() {
            return SessionControls::default();
        }
        let config = self.composer_config.observed.as_ref();
        controls(&SessionObservation {
            projection: self.frame.as_ref().map(|frame| &frame.projection),
            access: self.frame.as_ref().and_then(|frame| frame.access.as_ref()),
            configuration: config.map(|config| &config.schema),
            runtime: config.map(|config| &config.runtime),
            has_dialogs: self
                .frame
                .as_ref()
                .is_some_and(|frame| !frame.dialogs.is_empty()),
            pending_resume: self
                .frame
                .as_ref()
                .is_some_and(|frame| frame.pending_resume),
            pending: self.pending_session_requests(),
        })
    }

    fn can_start_welcome_session(&self) -> bool {
        self.session.is_none() && self.can_create_session()
    }

    fn welcome_can_send(&self) -> bool {
        self.can_start_welcome_session()
            && self
                .drafts
                .get(&self.draft_key())
                .is_some_and(Draft::can_send)
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if self.send_slash_command(cx) {
            return;
        }
        if self.welcome_can_send() {
            let draft = &self.drafts[&self.draft_key()];
            self.create_session(
                SessionCreation::Send(WelcomeSend {
                    revision: draft.input.revision,
                    message: draft.message(),
                    last_attachment: draft.last_attachment(),
                    attachment_count: draft.attachments.len(),
                }),
                cx,
            );
        } else if self.can_enqueue(&self.session_controls()) {
            self.enqueue(cx);
        } else {
            self.send_prompt(false, cx);
        }
    }

    fn attachment_prompt(
        &self,
        index: usize,
        message: String,
        items: &[attachments::Attachment],
    ) -> Result<Prompt, String> {
        if items.is_empty() {
            return Ok(Prompt::Text(message));
        }
        if !self.supports_attachments() {
            return Err("当前会话尚未确认支持附件。".into());
        }
        let content = attachments::content_blocks(message, items)?;
        let project_files = if items.iter().any(|file| file.project_bytes() > 0) {
            let project = self
                .snapshot
                .sessions
                .get(index)
                .filter(|_| self.node.as_ref().is_some_and(Node::is_local))
                .and_then(|session| {
                    self.snapshot
                        .projects
                        .iter()
                        .find(|project| project.id == session.project_id)
                })
                .ok_or("二进制附件需要发送到它所属的本机项目。")?;
            Some((project.path.clone().into(), items.to_vec()))
        } else {
            None
        };
        Ok(Prompt::Attachments {
            content,
            project_files,
        })
    }

    fn send_prompt(&mut self, review: bool, cx: &mut Context<Self>) {
        let Some(index) = self.session.filter(|_| self.session_controls().send) else {
            return;
        };
        let key = DraftKey::Session(index);
        let input = if review {
            Prompt::Text(work_viewmodel::diff_view::WORKTREE_REVIEW_PROMPT.into())
        } else {
            if self.queue.has_deferred(index) || self.selecting_attachments.contains(&key) {
                return;
            }
            let Some(draft) = self.drafts.get(&key).filter(|draft| draft.can_send()) else {
                return;
            };
            match self.attachment_prompt(index, draft.message(), &draft.attachments) {
                Ok(input) => input,
                Err(error) => {
                    self.drafts.entry(key).or_default().attachment_notice = Some(error);
                    cx.notify();
                    return;
                }
            }
        };
        self.submit_prompt(index, input, !review, cx);
    }

    fn submit_prompt(
        &mut self,
        index: usize,
        input: Prompt,
        include_draft: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some(node), Some(frame)) = (&self.node, &self.frame) else {
            return;
        };
        let key = DraftKey::Session(index);
        let draft = self.drafts.entry(key).or_default();
        let id = frame.session_id.clone();
        if self
            .actions
            .get(&index)
            .is_some_and(|request| !request.locked())
        {
            self.actions.remove(&index);
        }
        self.queue.clear_notice(index);
        let kind = input.kind();
        if kind == "prompt" && self.rows.is_empty() {
            self.reading.show_start(&self.transcript_scroll);
        }
        draft.begin(include_draft, kind);
        if include_draft && let Some(storage) = &mut self.draft_storage {
            storage.persist(key, &self.drafts, &self.queue);
        }
        let request = node.prompt(id, input);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |shell, cx| {
                let draft = shell.drafts.entry(DraftKey::Session(index)).or_default();
                match result {
                    Ok(Ok(Ok(reply))) => {
                        let output =
                            (kind == "execute_command").then(|| slash_output(reply.data.as_ref()));
                        match command_admission(
                            reply,
                            Some(kind),
                            matches!(kind, "compact" | "invoke_package_command"),
                        ) {
                            Some(Ok(())) => {
                                shell.finish_prompt(index, Ok(()));
                                shell
                                    .drafts
                                    .entry(DraftKey::Session(index))
                                    .or_default()
                                    .notice = output;
                            }
                            Some(Err(reason)) => shell.finish_prompt(index, Err(reason)),
                            None => draft.unknown(None),
                        }
                    }
                    Ok(Ok(Err(ClientError::OperationOutcomeUnknown { operation }))) => {
                        draft.unknown(Some(operation))
                    }
                    Ok(Ok(Err(error))) if rejected(&error) => {
                        shell.finish_prompt(index, Err(error.to_string()))
                    }
                    Ok(Err(error)) => shell.finish_prompt(index, Err(error)),
                    _ => draft.unknown(None),
                }
                let draft = &shell.drafts[&DraftKey::Session(index)];
                if std::env::var_os("RPI_GPUI_TRACE").is_some() {
                    eprintln!(
                        "prompt acknowledgement: {}",
                        if draft.pending().uncertain {
                            "unknown"
                        } else if kind != "execute_command" && draft.notice.is_some() {
                            "rejected"
                        } else {
                            "accepted"
                        }
                    );
                }
                shell.send_deferred_prompt(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn finish_prompt(&mut self, index: usize, outcome: Result<(), String>) {
        self.queue.finish_deferred(index, outcome.is_ok());
        let draft = self.drafts.entry(DraftKey::Session(index)).or_default();
        match outcome {
            Ok(()) => draft.accept(),
            Err(reason) => draft.reject(reason),
        }
    }

    fn check_receipt(&mut self, cx: &mut Context<Self>) {
        let Some((node, index)) = self.node.as_ref().zip(self.session) else {
            return;
        };
        if !self.session_controls().online || self.checking_receipts.contains(&index) {
            return;
        }
        let Some((operation, kind)) = self
            .drafts
            .get(&DraftKey::Session(index))
            .and_then(|draft| Some((draft.receipt()?.clone(), draft.request_kind()?)))
        else {
            return;
        };
        self.checking_receipts.insert(index);
        let task = node.receipt(operation);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |shell, cx| {
                shell.checking_receipts.remove(&index);
                let draft = shell.drafts.entry(DraftKey::Session(index)).or_default();
                match result.ok().and_then(Result::ok).and_then(|status| {
                    interpret_receipt(
                        status,
                        Some(kind),
                        matches!(kind, "compact" | "invoke_package_command"),
                    )
                }) {
                    Some(Ok(())) => shell.finish_prompt(index, Ok(())),
                    Some(Err(reason)) => shell.finish_prompt(index, Err(reason)),
                    None => draft.notice = Some("暂无可验证的发送回执，草稿已保留".into()),
                }
                shell.send_deferred_prompt(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    // ---- render helpers -------------------------------------------------

    fn text(&self, value: impl Into<SharedString>, size: f32, color: Hsla) -> Div {
        div()
            .text_size(px(size))
            .text_color(color)
            .child(value.into())
    }

    fn install_feedback(
        &self,
        id: &'static str,
        message: impl Into<SharedString>,
        feedback: InstallFeedback,
    ) -> Div {
        let palette = self.palette;
        let (shape, color) = match feedback {
            InstallFeedback::Working => ("spinner", palette.info),
            InstallFeedback::UpdateAvailable => ("arrow-up", palette.success),
            InstallFeedback::Success => ("check", palette.success),
            InstallFeedback::Failed => ("x", palette.danger),
            InstallFeedback::Unconfirmed => ("info", palette.warning),
        };
        let mark = icon(shape, 15.0, color);
        let leading = div().absolute().left_0().top(px(2.0));
        let leading = if feedback == InstallFeedback::Working {
            leading.child(mark.with_animation(
                id,
                Animation::new(Duration::from_millis(900)).repeat(),
                |ring, progress| {
                    ring.with_transformation(gpui::Transformation::rotate(gpui::radians(
                        progress * std::f32::consts::TAU,
                    )))
                },
            ))
        } else {
            leading.child(mark)
        };
        div()
            .relative()
            .pl(px(23.0))
            .min_h(px(17.0))
            .child(leading)
            .child(self.text(message, 13.0, color))
    }

    fn bounded_install_error(&self, id: &'static str, message: Div) -> Div {
        div().min_w_0().w_full().child(
            div()
                .id(id)
                .w_full()
                .max_h(px(96.0))
                .overflow_x_hidden()
                .overflow_y_scroll()
                .occlude()
                .child(message.min_w_0().w_full()),
        )
    }

    fn install_progress_bar(&self, percent: u64) -> Div {
        div()
            .h(px(5.0))
            .rounded_full()
            .bg(self.palette.subtle)
            .child(
                div()
                    .h_full()
                    .w(relative(percent.min(100) as f32 / 100.0))
                    .rounded_full()
                    .bg(self.palette.info),
            )
    }

    fn title(&self) -> &str {
        self.session
            .and_then(|index| self.snapshot.sessions.get(index))
            .map(|session| session.title.as_str())
            .filter(|title| !title.is_empty())
            .or_else(|| {
                self.project
                    .map(|index| self.snapshot.projects[index].name.as_str())
            })
            .unwrap_or(self.tr("工作台", "Workbench"))
    }

    fn button_frame(&self, id: impl Into<gpui::ElementId>) -> gpui::Stateful<Div> {
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(28.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .cursor_pointer()
    }

    fn button(&self, id: impl Into<gpui::ElementId>, label: &str) -> gpui::Stateful<Div> {
        let palette = self.palette;
        self.button_frame(id)
            .hover(move |style| style.bg(palette.hover))
            .when(!label.is_empty(), |button| {
                button.child(self.text(label.to_owned(), 12.0, palette.muted))
            })
    }

    fn icon_button(
        &self,
        id: &'static str,
        shape: &'static str,
        width: f32,
    ) -> gpui::Stateful<Div> {
        self.button(id, "")
            .w(px(width))
            .px_0()
            .child(icon(shape, 16.0, self.palette.muted))
    }

    fn dialog_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        enabled: bool,
        primary: bool,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        self.button_frame(id)
            .gap(px(6.0))
            .border_1()
            .border_color(if primary { palette.text } else { palette.line })
            .bg(if primary { palette.text } else { palette.bg })
            .hover(move |button| {
                if !enabled {
                    button
                } else if primary {
                    button.opacity(0.85)
                } else {
                    button.bg(palette.subtle).border_color(palette.strong_line)
                }
            })
            .focus(|button| button.border_color(palette.muted))
            .when(!enabled, |button| button.opacity(0.5).cursor_default())
            .text_size(px(12.0))
            .text_color(if primary { palette.bg } else { palette.text })
            .child(label.to_owned())
    }

    fn sidebar_conversation_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let checking = self.creation_readback.is_some();
        let enabled = self.creating_session.is_none() && (!checking || self.can_create_session());
        let label = if self.creating_session.is_some() {
            self.tr("正在读取…", "Loading…")
        } else if checking {
            self.tr("核对新会话", "Verify New Conversation")
        } else {
            self.tr("新对话", "New Conversation")
        };
        div()
            .flex()
            .justify_end()
            .gap(px(4.0))
            .flex_none()
            .when(self.node.is_some() && self.project.is_some(), |row| {
                row.child(
                    self.navigation_control(self.button("new-session", ""), enabled)
                        .flex_1()
                        .min_w(px(0.0))
                        .justify_start()
                        .gap(px(8.0))
                        .h(px(30.0))
                        .child(icon("compose", 15.0, palette.text))
                        .child(
                            self.text(label, 12.0, palette.text)
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .when(enabled, |button| {
                            button.on_click(cx.listener(move |shell, _, window, cx| {
                                if checking {
                                    shell.close_resource_catalog();
                                    shell.dismiss_drawer(window);
                                    shell.focus_composer(window);
                                } else {
                                    shell.open_new_conversation(window, cx);
                                }
                                shell.create_session(SessionCreation::New, cx);
                            }))
                        })
                        .when(!enabled, |button| button.opacity(0.6).cursor_default()),
                )
            })
            .child(self.sidebar_help_button(cx))
    }

    fn sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let lists = self.navigation_lists(window, cx);
        div()
            .flex()
            .flex_col()
            .flex_none()
            .id("navigation-sidebar")
            .track_focus(&self.navigation.scope)
            .tab_group()
            .on_mouse_down_out(cx.listener(|shell, _, _, cx| {
                if shell.close_session_filter_menu() {
                    cx.notify();
                }
            }))
            .w(px(NAVIGATION_WIDTH))
            .h_full()
            .min_h(px(0.0))
            .px(px(9.0))
            .bg(palette.side)
            .border_r_1()
            .border_color(palette.line)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(46.0))
                    .pl(px(7.0))
                    .flex_none()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(img("branding/rpi-256.png").size(px(24.0)).flex_none())
                            .child(
                                div()
                                    .relative()
                                    .flex_none()
                                    .child(
                                        self.text(crate::PRODUCT_NAME, 16.0, palette.text)
                                            .font_weight(FontWeight::SEMIBOLD),
                                    )
                                    .children(self.sidebar_update_button(cx).map(|button| {
                                        button.absolute().left(relative(1.0)).bottom(px(-5.0))
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .child(
                                self.navigation_tooltip(
                                    self.navigation_control(
                                        self.icon_button("workbench-search-button", "search", 25.0),
                                        true,
                                    )
                                    .track_focus(&self.navigation.first)
                                    .h(px(28.0))
                                    .on_click(cx.listener(
                                        |shell, _, window, cx| {
                                            shell.open_workbench_search(window, cx)
                                        },
                                    )),
                                    self.tr("搜索项目和会话", "Search projects and sessions"),
                                ),
                            )
                            .when(self.node.is_some(), |tools| {
                                tools.child(self.session_filter_button(cx))
                            })
                            .child(
                                self.navigation_tooltip(
                                    self.navigation_control(
                                        self.icon_button("fold-navigation", "panel-left", 25.0),
                                        true,
                                    )
                                    .h(px(28.0))
                                    .on_click(cx.listener(
                                        |shell, _, window, cx| shell.close_navigation(window, cx),
                                    )),
                                    self.tr("收起侧栏", "Hide Sidebar"),
                                ),
                            )
                            .children(
                                self.session_filter_controls(cx)
                                    .map(|menu| gpui::deferred(menu).with_priority(1)),
                            ),
                    ),
            )
            .children(self.plugin_group("plugin-sidebar-entries", UiSlot::SidebarEntries, cx))
            .child(self.sidebar_conversation_actions(cx))
            .when(
                self.node.is_some() && self.project.is_some() && self.session.is_some(),
                |sidebar| {
                    sidebar.when_some(self.creation_error.as_ref(), |sidebar, error| {
                        sidebar.child(
                            self.text(error.message().to_owned(), 12.0, palette.danger)
                                .p_2(),
                        )
                    })
                },
            )
            .child(lists)
            .children(self.quick_session_feedback(cx))
            .when(self.startup.is_some(), |sidebar| {
                sidebar.child(self.runtime_card(cx))
            })
            .when(self.node.is_some(), |sidebar| {
                sidebar.child(self.archives_button(cx))
            })
            .children(self.plugin_group("plugin-sidebar-footer", UiSlot::SidebarFooterActions, cx))
            .when(self.overlay == Some(Overlay::Navigation), |sidebar| {
                sidebar
                    .child(
                        self.navigation_control(self.button("mobile-resources", ""), true)
                            .h(px(36.0))
                            .gap_2()
                            .justify_start()
                            .child(icon("blocks", 16.0, palette.muted))
                            .child(self.text(
                                self.tr("资源目录", "Resource Catalog"),
                                13.0,
                                palette.text,
                            ))
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.open_resource_catalog_settings(window, cx);
                            })),
                    )
                    .when(
                        self.preferences.entries.shows(feature_entries::Entry::Goal),
                        |sidebar| {
                            sidebar.child(
                                self.navigation_control(self.button("mobile-goal", ""), true)
                                    .h(px(36.0))
                                    .gap_2()
                                    .justify_start()
                                    .child(icon("goal", 16.0, palette.muted))
                                    .child(self.text(
                                        self.tr("目标模式", "Goal Mode"),
                                        13.0,
                                        palette.text,
                                    ))
                                    .on_click(cx.listener(|shell, _, window, cx| {
                                        shell.open_feature_settings(window, cx);
                                    })),
                            )
                        },
                    )
                    .when(
                        self.preferences
                            .entries
                            .shows(feature_entries::Entry::Collaboration),
                        |sidebar| {
                            sidebar.child(
                                self.navigation_control(
                                    self.button("mobile-collaboration", ""),
                                    true,
                                )
                                .h(px(36.0))
                                .gap_2()
                                .justify_start()
                                .child(icon("laptop-phone", 16.0, palette.muted))
                                .child(self.text(
                                    self.tr("工作协同", "Collaboration"),
                                    13.0,
                                    palette.text,
                                ))
                                .on_click(cx.listener(
                                    |shell, _, window, cx| {
                                        shell.dismiss_drawer(window);
                                        shell.open_collaboration_settings(window, cx);
                                    },
                                )),
                            )
                        },
                    )
                    .child(
                        self.navigation_control(self.button("mobile-settings", ""), true)
                            .track_focus(&self.navigation.last)
                            .h(px(36.0))
                            .gap_2()
                            .justify_start()
                            .child(icon("settings", 16.0, palette.muted))
                            .child(self.text(self.tr("设置", "Settings"), 13.0, palette.text))
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.overlay = None;
                                shell.open_settings(window, cx);
                            })),
                    )
            })
            .when(self.node.is_none() && self.startup.is_none(), |sidebar| {
                sidebar.child(
                    self.text(self.snapshot.mode.clone(), 11.0, palette.muted)
                        .px(px(10.0))
                        .py(px(12.0)),
                )
            })
    }

    fn session_title<'a>(&self, session: &'a crate::data::SessionItem) -> &'a str {
        if session.title.is_empty() {
            self.tr("未命名会话", "Untitled conversation")
        } else {
            &session.title
        }
    }

    fn session_row(
        &self,
        index: usize,
        session: &crate::data::SessionItem,
        depth: usize,
        nested: bool,
        selected: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let title = self.session_title(session);
        let activity = self.live_session_activity(index).or(session.activity);
        let running = activity == Some(work_core::api::SessionActivity::Running);
        let status = match activity {
            Some(work_core::api::SessionActivity::AwaitingApproval) => {
                Some((self.tr("待审批", "Approval Required"), palette.danger))
            }
            _ => self.session_result_label(session),
        };
        let row_key = (index, nested);
        let hovered = self.navigation.hovered_session_row == Some(row_key);
        let menu_open = self
            .session_menu
            .as_ref()
            .is_some_and(|menu| menu.matches_row(index, nested));
        let show_actions = hovered
            && self.session_menu.is_none()
            && self.node.is_some()
            && self.navigation_keyboard_enabled();
        let project_name = self
            .snapshot
            .projects
            .iter()
            .find(|project| project.id == session.project_id)
            .map(|project| project.name.as_str());
        let mut tooltip = project_name.map_or_else(
            || title.to_owned(),
            |project| format!("{project} · {title}"),
        );
        if running {
            tooltip.push_str(self.tr(" · 执行中", " · Running"));
        }
        let button = self
            .navigation_control(
                self.button_frame((if nested { "project-session" } else { "session" }, index)),
                true,
            )
            .focus(|button| button.border_color(palette.muted))
            .flex_1()
            .min_w_0()
            .h_full()
            .pl(navigation::tree_inset(depth + usize::from(nested)))
            .pr(px(4.0))
            .gap_1()
            .justify_start()
            .child(icon("message-circle", 13.0, palette.muted))
            .child(
                // Use a single line so GPUI 0.2.2 cannot reuse already-truncated
                // text runs while measuring a different wrap width.
                self.text(title.to_owned(), 13.0, palette.text)
                    .min_w_0()
                    .line_clamp(1)
                    .truncate(),
            )
            .when_some(
                project_name
                    .filter(|_| self.preferences.navigation.layout == navigation::Layout::Merged),
                |row, project| {
                    row.child(
                        self.text(project.to_owned(), 11.0, palette.muted)
                            .flex_none()
                            .max_w(px(74.0))
                            .truncate(),
                    )
                },
            )
            .on_click(
                cx.listener(move |shell, event: &gpui::ClickEvent, window, cx| {
                    let drawer = shell.overlay == Some(Overlay::Navigation);
                    shell.select_session(index, cx);
                    shell.navigation.selected_in_project = nested;
                    if drawer || event.mouse_position().is_some() {
                        shell.focus_composer(window);
                    }
                }),
            );
        div()
            .id((
                if nested {
                    "project-session-controls"
                } else {
                    "session-controls"
                },
                index,
            ))
            .flex()
            .items_center()
            .min_w_0()
            .w_full()
            .h(px(30.0))
            .mb(px(4.0))
            .pr(px(4.0))
            .relative()
            .rounded(px(6.0))
            .border_1()
            .border_color(gpui::transparent_black())
            .when(hovered || menu_open, |row| row.bg(palette.subtle))
            .when(selected, |row| {
                row.bg(palette.hover).font_weight(FontWeight::MEDIUM).child(
                    div()
                        .absolute()
                        .left(px(2.0))
                        .top(px(6.0))
                        .bottom(px(6.0))
                        .w(px(2.0))
                        .rounded_full()
                        .bg(palette.text),
                )
            })
            .on_hover(cx.listener(move |shell, hovered: &bool, _, cx| {
                let current = &mut shell.navigation.hovered_session_row;
                if *hovered && *current != Some(row_key) {
                    *current = Some(row_key);
                    cx.notify();
                } else if !*hovered && *current == Some(row_key) {
                    *current = None;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |shell, event: &gpui::MouseDownEvent, window, cx| {
                    shell.open_session_menu(index, nested, event.position, window, cx);
                    cx.stop_propagation();
                }),
            )
            .child(if self.session_menu.is_none() {
                self.navigation_tooltip(button, tooltip)
            } else {
                button
            })
            .when(show_actions, |row| {
                row.child(self.session_row_action(index, false, session.pinned, cx))
                    .child(self.session_row_action(index, true, session.pinned, cx))
            })
            .when(!show_actions, |row| {
                row.when_some(status, |row, (label, color)| {
                    row.child(self.text(label, 11.0, color).flex_none())
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(24.0))
                        .flex_none()
                        .when(running, |slot| {
                            slot.child(icon("spinner", 13.0, palette.muted).with_animation(
                                "session-spinner",
                                Animation::new(Duration::from_millis(900)).repeat(),
                                |ring, progress| {
                                    ring.with_transformation(gpui::Transformation::rotate(
                                        gpui::radians(progress * std::f32::consts::TAU),
                                    ))
                                },
                            ))
                        })
                        .when(!running && session.pinned, |slot| {
                            slot.child(icon("pin", 12.0, palette.muted))
                        }),
                )
            })
    }

    fn session_row_action(
        &self,
        index: usize,
        archive: bool,
        pinned: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let enabled = self.quick_session_edit_available(index, archive);
        let (id, shape, label) = match (archive, pinned) {
            (true, _) => (
                "row-archive",
                "archive-box",
                self.tr("归档会话", "Archive Conversation"),
            ),
            (false, true) => ("row-pin", "pin", self.tr("取消置顶", "Unpin")),
            (false, false) => ("row-pin", "pin", self.tr("置顶会话", "Pin Conversation")),
        };
        self.navigation_tooltip(
            self.navigation_control(self.button(id, ""), enabled)
                .w(px(24.0))
                .h(px(26.0))
                .px_0()
                .child(icon(
                    shape,
                    13.0,
                    if pinned && !archive {
                        palette.text
                    } else {
                        palette.muted
                    },
                ))
                .when(!enabled, |button| button.opacity(0.4).cursor_default())
                .when(enabled, |button| {
                    button.on_click(cx.listener(move |shell, _, _, cx| {
                        shell.quick_session_edit(index, archive, cx);
                    }))
                }),
            label,
        )
    }

    fn desktop_navigation_open(&self) -> bool {
        self.navigation_open
            .unwrap_or(self.navigation_layout == NavigationLayout::Expanded)
    }

    fn navigation_widths(&self, width: f32) -> (f32, f32) {
        let layout = NavigationLayout::for_width(width);
        if layout == NavigationLayout::Drawer || self.immersive {
            return (0.0, 0.0);
        }
        let navigation = if self
            .navigation_open
            .unwrap_or(layout == NavigationLayout::Expanded)
        {
            NAVIGATION_WIDTH
        } else {
            0.0
        };
        (WORKBENCH_RAIL_WIDTH, navigation)
    }

    fn inspector_uses_drawer(&self, width: f32) -> bool {
        let (rail, navigation) = self.navigation_widths(width);
        width - rail - navigation < MIN_DOCKED_CHAT_WIDTH + MIN_INSPECTOR_WIDTH
    }

    fn sync_inspector_layout(&mut self, drawer: bool) {
        if self.immersive {
            return;
        }
        if drawer && self.overlay.is_none() && self.desktop_inspector_open() {
            self.overview_open = false;
            self.overlay = Some(Overlay::Inspector);
            self.resizing_inspector = false;
        } else if !drawer && self.overlay == Some(Overlay::Inspector) {
            self.overview_open = true;
            self.auto_hide_empty_changes = false;
            self.overlay = None;
        }
    }

    fn close_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_sidebar_display();
        self.dismiss_session_menu(window);
        self.navigation.clear_project_preview();
        self.project_menu = None;
        self.close_session_filter_menu();
        if self.overlay == Some(Overlay::Navigation) {
            self.overlay = None;
        } else {
            self.navigation_open = Some(false);
        }
        self.navigation.toggle.focus(window);
        cx.notify();
    }

    fn toggle_navigation(&mut self, narrow: bool, window: &mut Window, cx: &mut Context<Self>) {
        if narrow && self.overlay == Some(Overlay::Navigation)
            || !narrow && self.desktop_navigation_open()
        {
            self.close_navigation(window, cx);
            return;
        }
        self.project_menu = None;
        self.close_session_filter_menu();
        self.navigation.reopen();
        if narrow {
            self.overlay = Some(Overlay::Navigation);
            self.navigation.first.focus(window);
        } else {
            self.navigation_open = Some(true);
        }
        cx.notify();
    }

    fn browser_panel_tab(&self) -> project_files::Tab {
        if self.files.tab.browser_id().is_some() {
            self.files.tab
        } else {
            project_files::Tab::Overview
        }
    }

    fn handle_workbench_shortcut(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(shortcut) = WorkbenchShortcut::from_keystroke(&event.keystroke) else {
            return false;
        };
        if !self.navigation_keyboard_enabled() || self.focused_input_is_marked(window) {
            return false;
        }
        let width = window.viewport_size().width;
        let full = !self.inspector_uses_drawer(f32::from(width))
            && !self.immersive
            && self.desktop_inspector_open()
            && self.inspector_full;
        if matches!(shortcut, WorkbenchShortcut::TranscriptFind)
            && (!self.transcript_search_visible(full) || self.user_history.browsing())
        {
            return false;
        }
        if event.is_held {
            return true;
        }
        match shortcut {
            WorkbenchShortcut::NewConversation => self.open_new_conversation(window, cx),
            WorkbenchShortcut::Search => self.open_workbench_search(window, cx),
            WorkbenchShortcut::TranscriptFind => self.open_transcript_search(window, cx),
            WorkbenchShortcut::Navigation => {
                self.exit_immersive(window);
                self.toggle_navigation(width <= px(COMPACT_NAVIGATION_WIDTH), window, cx);
            }
            WorkbenchShortcut::Browser => {
                self.toggle_inspector(self.browser_panel_tab(), window, cx);
            }
            WorkbenchShortcut::Settings => self.open_settings(window, cx),
        }
        true
    }

    fn open_new_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_drawer(window);
        self.inspector_full = false;
        if let Some(project) = self.project {
            self.open_project_welcome(project, window, cx);
        } else {
            self.focus_composer(window);
            cx.notify();
        }
    }

    fn dismiss_drawer(&mut self, window: &mut Window) -> bool {
        let width = window.viewport_size().width;
        let visible = match self.overlay {
            Some(Overlay::Navigation) => width <= px(COMPACT_NAVIGATION_WIDTH),
            Some(Overlay::Inspector) => true,
            None => false,
        };
        if visible {
            let navigation = self.overlay == Some(Overlay::Navigation);
            self.overlay = None;
            self.project_menu = None;
            self.close_session_filter_menu();
            if navigation {
                self.close_sidebar_display();
                self.navigation.clear_project_preview();
                self.navigation.toggle.focus(window);
                return true;
            }
            self.overview_open = false;
            self.plugin_ui.suspend_inspector();
            self.focus_composer(window);
        }
        visible
    }

    fn toggle_immersive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.exit_immersive(window) {
            self.immersive_overlay = self.overlay;
            self.dismiss_drawer(window);
            self.dismiss_session_menu(window);
            self.dismiss_project_menu(window);
            self.dismiss_session_filter_menu(window);
            self.close_sidebar_display();
            self.composer_config.close_menu();
            self.browser.restore_composer_focus();
            self.immersive = true;
            self.immersive_toggle.focus(window);
        }
        cx.notify();
    }

    fn exit_immersive(&mut self, window: &mut Window) -> bool {
        if !std::mem::take(&mut self.immersive) {
            return false;
        }
        let width = window.viewport_size().width;
        self.overlay = self
            .immersive_overlay
            .take()
            .filter(|overlay| match overlay {
                Overlay::Navigation => width <= px(COMPACT_NAVIGATION_WIDTH),
                Overlay::Inspector => true,
            });
        let drawer = self.inspector_uses_drawer(f32::from(width));
        self.sync_inspector_layout(drawer);
        match self.overlay {
            Some(Overlay::Navigation) => self.navigation.first.focus(window),
            Some(Overlay::Inspector) => self.inspector_focus.focus(window),
            None if self.inspector_full && self.desktop_inspector_open() => {
                self.inspector_focus.focus(window);
            }
            None if self.immersive_toggle.is_focused(window) => self.focus_composer(window),
            None => {}
        }
        true
    }

    fn desktop_inspector_open(&self) -> bool {
        self.overview_open
            && (self.plugin_ui.inspector.is_some()
                || !(self.auto_hide_empty_changes
                    && self.session.is_none()
                    && self.files.tab == project_files::Tab::Changes
                    && (self.project.is_none() || self.files.changes_empty() == Some(true))))
    }

    fn reveal_inspector(&mut self, window: &mut Window) {
        self.exit_immersive(window);
        let drawer = self.inspector_uses_drawer(f32::from(window.viewport_size().width));
        self.overview_open = !drawer;
        self.overlay = drawer.then_some(Overlay::Inspector);
        self.auto_hide_empty_changes = false;
        self.inspector_focus.focus(window);
    }

    fn toggle_inspector(
        &mut self,
        tab: project_files::Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.exit_immersive(window);
        let drawer = self.inspector_uses_drawer(f32::from(window.viewport_size().width));
        self.sync_inspector_layout(drawer);
        if self.plugin_ui.inspector.is_some() || self.files.tab != tab {
            self.reveal_inspector(window);
        } else if self.overlay == Some(Overlay::Inspector) {
            self.dismiss_drawer(window);
        } else if self.desktop_inspector_open() {
            self.overview_open = false;
            self.focus_composer(window);
        } else {
            self.reveal_inspector(window);
        }
        self.show_project_tab(tab, cx);
        cx.notify();
    }

    fn rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let rail_button = |id, shape, label, active| {
            self.navigation_tooltip(
                self.navigation_control(self.icon_button(id, shape, 34.0), true)
                    .h(px(34.0))
                    .when(active, |button| button.bg(palette.hover)),
                label,
            )
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .flex_none()
            .w(px(WORKBENCH_RAIL_WIDTH))
            .py(px(8.0))
            .gap(px(5.0))
            .bg(palette.titlebar)
            .child(
                rail_button(
                    "rail-conversation",
                    "terminal",
                    self.tr("对话", "Chat"),
                    false,
                )
                .on_click(cx.listener(|shell, _, window, _| {
                    shell.focus_composer(window);
                })),
            )
            .child(
                rail_button(
                    "rail-resources",
                    "blocks",
                    self.tr("资源目录", "Resource Catalog"),
                    false,
                )
                .on_click(cx.listener(|shell, _, window, cx| {
                    shell.open_resource_catalog_settings(window, cx);
                })),
            )
            .when(
                self.preferences.entries.shows(feature_entries::Entry::Goal),
                |rail| {
                    rail.child(
                        rail_button("rail-goal", "goal", self.tr("目标模式", "Goal Mode"), false)
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.open_feature_settings(window, cx)
                            })),
                    )
                },
            )
            .when(
                self.preferences
                    .entries
                    .shows(feature_entries::Entry::Collaboration),
                |rail| {
                    rail.child(
                        rail_button(
                            "rail-collaboration",
                            "laptop-phone",
                            self.tr("工作协同", "Collaboration"),
                            false,
                        )
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.open_collaboration_settings(window, cx)
                        })),
                    )
                },
            )
            .children(self.plugin_group("plugin-rail-actions", UiSlot::SidebarRailActions, cx))
            .child(div().flex_1())
            .child(
                rail_button("settings", "settings", self.tr("设置", "Settings"), false)
                    .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
            )
    }

    fn header(
        &self,
        width: f32,
        inspector_visible: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette;
        let compact = width <= COMPACT_NAVIGATION_WIDTH;
        let left_inset = if cfg!(target_os = "macos") {
            75.0
        } else {
            12.0
        };
        let title_left = if self.immersive {
            112.0
        } else {
            left_inset + if compact { 44.0 } else { 94.0 }
        };
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(38.0))
            .bg(palette.titlebar)
            .pr(px(if compact { 5.0 } else { 12.0 }))
            .pl(px(left_inset))
            .child(
                div()
                    .id("header-drag-area")
                    .absolute()
                    .left(px(left_inset))
                    .right_0()
                    .top_0()
                    .bottom_0()
                    .window_control_area(WindowControlArea::Drag)
                    // Windows handles caption double-clicks in the non-client area.
                    .when(!cfg!(target_os = "windows"), |area| {
                        area.on_click(|event, window, _| {
                            if event.click_count() == 2 && !window.is_fullscreen() {
                                window.zoom_window();
                            }
                        })
                    }),
            )
            .child(
                div()
                    .occlude()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .children(
                        [
                            (
                                false,
                                "session-back",
                                "history-back",
                                self.history_target(false).is_some(),
                            ),
                            (
                                true,
                                "session-forward",
                                "history-forward",
                                self.history_target(true).is_some(),
                            ),
                        ]
                        .into_iter()
                        .filter(|_| !compact && !self.immersive)
                        .map(|(forward, id, shape, enabled)| {
                            self.navigation_tooltip(
                                self.navigation_control(self.icon_button(id, shape, 26.0), enabled)
                                    .h(px(26.0))
                                    .when(!enabled, |button| button.opacity(0.35).cursor_default())
                                    .when(enabled, |button| {
                                        button.on_click(cx.listener(move |this, _, _, cx| {
                                            this.step_history(forward, cx)
                                        }))
                                    }),
                                if forward {
                                    self.tr("前进", "Forward")
                                } else {
                                    self.tr("后退", "Back")
                                },
                            )
                        }),
                    )
                    .when(!self.immersive, |left| {
                        left.child(
                            self.navigation_tooltip(
                                self.navigation_control(
                                    self.icon_button("navigation", "panel-left", 28.0),
                                    true,
                                )
                                .track_focus(&self.navigation.toggle)
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.toggle_navigation(compact, window, cx)
                                    },
                                )),
                                self.tr("切换侧栏", "Toggle Sidebar"),
                            ),
                        )
                    }),
            )
            .child(
                div()
                    .absolute()
                    .left(px((width * 0.22).max(title_left)))
                    .right(px((width * 0.22).max(200.0)))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_w(px(0.0))
                    .gap_1()
                    .child(
                        self.text(self.title().to_owned(), 14.0, palette.text)
                            .font_weight(FontWeight::MEDIUM)
                            .truncate(),
                    )
                    .when(self.node.is_some() && self.session.is_some(), |header| {
                        header.child(div().occlude().child(self.session_actions_button(cx)))
                    })
                    .children(self.plugin_view_menu(cx)),
            )
            .child({
                let immersive = self.immersive;
                let show_history = self.transcript_search_visible(
                    inspector_visible && !self.inspector_uses_drawer(width) && self.inspector_full,
                );
                div()
                    .occlude()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .when(self.node.is_some(), |actions| {
                        actions.child(
                            self.navigation_tooltip(
                                self.navigation_control(
                                    self.button("header-node", "")
                                        .w(px(28.0))
                                        .px_0()
                                        .child(self.navigation_node_icon(16.0)),
                                    true,
                                )
                                .on_click(cx.listener(
                                    |shell, _, window, cx| {
                                        shell.open_collaboration_settings(window, cx);
                                    },
                                )),
                                self.navigation_node_status_tooltip(&self.navigation_node_label()),
                            ),
                        )
                    })
                    .when(self.session.is_some(), |actions| {
                        actions.child(
                            self.navigation_tooltip(
                                self.navigation_control(
                                    self.icon_button(
                                        "header-immersive",
                                        if immersive { "minimize" } else { "maximize" },
                                        28.0,
                                    ),
                                    true,
                                )
                                .track_focus(
                                    &self
                                        .immersive_toggle
                                        .clone()
                                        .tab_stop(self.navigation_keyboard_enabled()),
                                )
                                .when(immersive, |button| button.bg(palette.subtle))
                                .on_click(cx.listener(
                                    |shell, _, window, cx| shell.toggle_immersive(window, cx),
                                )),
                                if immersive {
                                    self.tr("退出全屏查看", "Exit Full Screen")
                                } else {
                                    self.tr("全屏查看", "Full Screen")
                                },
                            ),
                        )
                    })
                    .when(show_history, |actions| {
                        actions.child(self.user_history_button(cx))
                    })
                    .when(!immersive, |actions| {
                        actions.child(
                            self.navigation_tooltip(
                                self.navigation_control(
                                    self.icon_button("header-inspector", "panel-right", 28.0),
                                    true,
                                )
                                .when(inspector_visible, |button| button.bg(palette.subtle))
                                .on_click(cx.listener(
                                    |shell, _, window, cx| {
                                        shell.toggle_inspector(shell.files.tab, window, cx);
                                    },
                                )),
                                if inspector_visible {
                                    self.tr("关闭右侧边栏", "Close Right Sidebar")
                                } else {
                                    self.tr("打开右侧边栏", "Open Right Sidebar")
                                },
                            ),
                        )
                    })
                    .child(
                        self.text(crate::PRODUCT_NAME, 12.0, palette.muted)
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_none()
                            .ml_1(),
                    )
            })
    }

    fn inspector_divider(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("inspector-divider")
            .absolute()
            .left(px(-4.0))
            .top_0()
            .bottom_0()
            .w(px(8.0))
            .cursor(CursorStyle::ResizeLeftRight)
            .flex()
            .justify_center()
            .hover(|style| style.bg(self.palette.line.opacity(0.5)))
            .when(self.resizing_inspector, |divider| {
                // The pointer can pass the divider when the panel reaches its width limit.
                divider.child(gpui::canvas(
                    |_, _, _| (),
                    |_, (), window, _| window.set_window_cursor_style(CursorStyle::ResizeLeftRight),
                ))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    if event.click_count == 2 {
                        this.inspector_width = None;
                    }
                    this.resizing_inspector = event.click_count != 2;
                    cx.notify();
                }),
            )
    }

    fn finish_inspector_resize(
        &mut self,
        _: &gpui::MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::mem::take(&mut self.resizing_inspector) {
            cx.notify();
        }
    }

    fn overview(
        &self,
        width: f32,
        height: f32,
        overlay: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette;
        let project = self
            .project
            .and_then(|index| self.snapshot.projects.get(index));
        let name = project.map_or(
            self.tr("未选择项目", "No project selected"),
            |project| project.name.as_str(),
        );
        let session_count = self
            .snapshot
            .sessions
            .iter()
            .filter(|session| {
                !session.deleted && project.is_some_and(|project| project.id == session.project_id)
            })
            .count();
        div()
            .id("project-inspector")
            .tab_index(0)
            .tab_stop(false)
            .track_focus(&self.inspector_focus)
            .flex()
            .flex_col()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(palette.bg)
            .border_l_1()
            .border_color(palette.line)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(46.0))
                    .px(px(8.0))
                    .border_b_1()
                    .border_color(palette.line)
                    .child(
                        div()
                            .id("inspector-tab-scroll")
                            .flex()
                            .items_center()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_x_scroll()
                            .child(self.project_tabs(cx))
                            .child(self.browser_tabs(cx))
                            .children(self.plugin_items(
                                UiSlot::InspectorTabs,
                                PluginInput::default(),
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .when(!overlay, |row| {
                                row.child(
                                    self.navigation_tooltip(
                                        self.navigation_control(
                                            self.icon_button("inspector-full", "panel-right", 26.0),
                                            self.project_keyboard_enabled(),
                                        )
                                        .when(self.inspector_full, |button| {
                                            button.bg(palette.subtle)
                                        }),
                                        if self.inspector_full {
                                            self.tr(
                                                "还原项目面板宽度",
                                                "Restore Project Panel Width",
                                            )
                                        } else {
                                            self.tr("展开项目面板", "Expand Project Panel")
                                        },
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.inspector_full = !this.inspector_full;
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .children(self.plugin_inspector_menu(cx))
                            .child(
                                self.navigation_tooltip(
                                    self.icon_button("close-overview", "x", 26.0),
                                    self.tr("关闭项目面板", "Close Project Panel"),
                                )
                                .tab_index(0)
                                .tab_stop(self.project_keyboard_enabled())
                                .focus(|button| button.bg(palette.hover))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        if overlay {
                                            this.dismiss_drawer(window);
                                        } else {
                                            this.overview_open = false;
                                            this.plugin_ui.suspend_inspector();
                                            this.auto_hide_empty_changes = false;
                                            this.focus_composer(window);
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
            .when(!overlay && self.inspector_full, |panel| {
                panel.children(
                    self.local_node_recovery_status(self.navigation_keyboard_enabled(), cx)
                        .map(|row| row.px_3()),
                )
            })
            .child(if let Some(plugin) = self.plugin_inspector(window, cx) {
                plugin
            } else if let Some(id) = self.files.tab.browser_id() {
                self.browser_contents(id, cx)
            } else if self.files.is_overview() {
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p(px(28.0))
                    .child(
                        self.text(self.snapshot.mode.clone(), 11.0, palette.muted)
                            .truncate(),
                    )
                    .child(
                        self.text(name.to_owned(), 26.0, palette.text)
                            .font_weight(FontWeight::BOLD)
                            .truncate(),
                    )
                    .when(project.is_some(), |panel| {
                        panel.child(self.text(
                            format!("{session_count} 个会话"),
                            13.0,
                            palette.muted,
                        ))
                    })
                    .when_some(self.session, |panel, _| {
                        panel
                            .child(div().mt(px(13.0)).border_t_1().border_color(palette.line))
                            .child(self.text(
                                self.tr("当前会话", "Current Session"),
                                12.0,
                                palette.muted,
                            ))
                            .child(
                                self.text(self.title().to_owned(), 14.0, palette.text)
                                    .truncate(),
                            )
                    })
                    .into_any_element()
            } else {
                self.project_contents(width, height, cx)
            })
    }

    fn waiting_for_reply(&self) -> bool {
        self.frame.as_ref().is_some_and(|frame| {
            if frame.projection.connection != ConnectionState::Online
                || !frame.dialogs.is_empty()
                || matches!(
                    frame.projection.phase,
                    RunPhase::AwaitingInput | RunPhase::Cancelling
                )
            {
                return false;
            }
            !matches!(
                frame.projection.phase,
                RunPhase::Ready | RunPhase::Settled(_)
            ) || self.drafts.get(&self.draft_key()).is_some_and(|draft| {
                let pending = draft.pending();
                pending.submitting || pending.awaiting_reply
            })
        })
    }

    fn reply_wait_indicator(&self) -> Div {
        let color = self.palette.muted;
        div()
            .flex()
            .items_center()
            .gap_2()
            .mt_3()
            .child(self.text(self.tr("等待回复", "Waiting for reply"), 13.0, color))
            .child(div().flex().gap_1().children((0..3_u32).map(|index| {
                div().size(px(4.0)).rounded_full().bg(color).with_animation(
                    ("reply-wait-dot", index),
                    Animation::new(Duration::from_millis(1150)).repeat(),
                    move |dot, progress| {
                        let angle = (progress - index as f32 / 3.0) * std::f32::consts::TAU;
                        dot.opacity(0.55 + 0.45 * angle.cos())
                    },
                )
            })))
    }

    fn empty_workbench(&self) -> bool {
        self.node.is_some()
            && self.session.is_none()
            && self.snapshot.registered_projects().next().is_none()
    }

    fn empty_workbench_view(&self, cx: &Context<Self>) -> Div {
        let available = !self.local_node_unavailable();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap_2()
            .px_4()
            .child(
                self.text(
                    self.tr("添加你的第一个项目", "Add your first project"),
                    22.0,
                    self.palette.text,
                )
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.text(
                self.tr(
                    "选择一个已有文件夹，开始对话。",
                    "Choose an existing folder to start a conversation.",
                ),
                13.0,
                self.palette.muted,
            ))
            .child(
                self.dialog_button(
                    "empty-add-project",
                    self.tr("添加项目", "Add Project"),
                    available,
                    true,
                )
                .mt_2()
                .h(px(34.0))
                .tab_index(0)
                .tab_stop(available && self.navigation_keyboard_enabled())
                .when(available, |button| {
                    button.on_click(
                        cx.listener(|shell, _, window, cx| shell.open_add_project(window, cx)),
                    )
                }),
            )
            .children(self.local_node_recovery_status(
                self.navigation_keyboard_enabled() && self.overlay.is_none(),
                cx,
            ))
    }

    fn transcript(
        &mut self,
        inset: f32,
        reading_width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette;
        if self.empty_workbench() {
            return self
                .empty_workbench_view(cx)
                .children(self.plugin_group("plugin-home-cards", UiSlot::HomeCards, cx))
                .into_any_element();
        }
        if self.session.is_none()
            && let Some(project) = self.project
        {
            return self
                .project_welcome(project, cx)
                .children(self.plugin_group("plugin-home-cards", UiSlot::HomeCards, cx))
                .into_any_element();
        }
        let (history_rail, history_preview) = self
            .user_history_rail(window, cx)
            .map_or((None, None), |(rail, preview)| (Some(rail), preview));
        let left_inset = if history_rail.is_some() { 3.0 } else { inset };
        let rail_width = history_rail
            .as_ref()
            .map_or(0.0, |_| user_history::HISTORY_RAIL_WIDTH);
        let reading_width = (reading_width - (rail_width + left_inset - inset)).max(0.0);
        let browsing = self.user_history.browsing();
        let context = self.user_history.context.as_deref();
        let font_size = self.preferences.font_size();
        let classic = self.preferences.classic;
        let compact = self.preferences.compact;
        let prompt_width = (reading_width * 0.88).min((reading_width * 0.68).max(320.0));
        let show_live = self.session.is_some() && self.session == self.transcript_session;
        let rows = if let Some(page) = context {
            page.rows.as_slice()
        } else if show_live && !browsing {
            self.rows.as_slice()
        } else {
            &[]
        };
        let (reading, scroll, history, highlight) = context.map_or(
            (
                &self.reading,
                &self.transcript_scroll,
                &self.transcript_history,
                &self.user_history.live_highlight,
            ),
            |page| (&page.reading, &page.scroll, &page.messages, &page.highlight),
        );
        let fork_replies = show_live && !browsing && self.can_fork() && self.supports_reply_fork();
        let empty_text = if browsing {
            self.tr("本页暂无可显示的消息", "No messages to show on this page")
        } else {
            match (self.watcher.is_some() && self.frame.is_none(), self.session) {
                (true, _) => self.tr("正在读取会话…", "Loading conversation…"),
                (false, Some(_)) => {
                    self.tr("此会话暂无消息", "This conversation has no messages yet")
                }
                (false, None) => {
                    self.tr("从侧栏选择会话", "Select a conversation from the sidebar")
                }
            }
        };
        let row_keys = rows
            .iter()
            .map(|row| (row.key().to_owned(), row.has_durable_key()))
            .collect();
        let reading_layout = reading.layout(
            scroll.clone(),
            row_keys,
            history_rail.is_some(),
            cx.weak_entity(),
        );
        let reading_layout = self.transcript_search_layout(reading_layout, cx);
        let active_find_row = self.transcript_search.active_row();
        let has_messages = !rows.is_empty();
        let waiting = !browsing && self.waiting_for_reply();
        // While tools are grouped, keep the progress in the same summary across
        // tool completion and the next model step, without shifting the transcript.
        let waiting_in_group = waiting
            && !self.preferences.expand_tool_activity
            && matches!(rows.last(), Some(Row::Activity { .. }));
        let waiting = waiting && !waiting_in_group && !self.tool_timings.any_running();
        let keyboard = self.navigation_keyboard_enabled() && self.overlay.is_none();
        let tail_finished = context.map_or_else(
            || {
                self.frame.as_ref().is_none_or(|frame| {
                    matches!(
                        frame.projection.phase,
                        RunPhase::Ready | RunPhase::Settled(_)
                    )
                }) && self.drafts.get(&self.draft_key()).is_none_or(|draft| {
                    let pending = draft.pending();
                    !pending.submitting && !pending.awaiting_reply
                })
            },
            user_history::ContextPage::ends_at_latest_message,
        );
        let rendered_rows = rows.iter().enumerate().map(|(index, row)| {
            let previous = index.checked_sub(1).and_then(|index| rows.get(index));
            let avatar = match row {
                Row::User { .. } => self.conversation_avatar(settings::AvatarRole::User),
                Row::Assistant { .. } => self.conversation_avatar(settings::AvatarRole::Assistant),
                Row::Failure { .. } | Row::Activity { .. } => None,
            };
            let message_width = if avatar.is_some() {
                (reading_width - CONVERSATION_AVATAR_SIZE - CONVERSATION_AVATAR_GAP).max(0.0)
            } else {
                reading_width
            };
            let prompt_width = prompt_width.min(message_width);
            let content = match row {
                Row::User {
                    text, attachments, ..
                } => div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .when(!classic, |row| row.items_end())
                    .when(!text.trim().is_empty(), |row| {
                        row.child(
                            div()
                                .text_size(px(font_size))
                                .text_color(palette.text)
                                .child(self.selectable_message(text))
                                .line_height(px(self.preferences.line_height()))
                                .when(!classic, |text| {
                                    text.max_w(px(prompt_width))
                                        .px(px(16.0))
                                        .py(px(if compact { 8.0 } else { 11.0 }))
                                        .rounded(px(16.0))
                                        .bg(palette.subtle)
                                })
                                .when(classic, |text| text.font_weight(FontWeight::MEDIUM)),
                        )
                    })
                    .when(!attachments.is_empty(), |row| {
                        row.child(self.attachment_cards(history, attachments, prompt_width))
                    })
                    .into_any_element(),
                Row::Assistant {
                    key,
                    view,
                    attachments,
                    reply,
                    ..
                } => {
                    let following = &rows[index + 1..];
                    let progress = !classic
                        && matches!(
                            view.nodes.as_slice(),
                            [markdown::Node::Element {
                                tag: markdown::Element::P,
                                ..
                            }]
                        )
                        && matches!(following.first(), Some(Row::Activity { .. }))
                        && matches!(
                            following
                                .iter()
                                .find(|row| !matches!(row, Row::Activity { .. })),
                            Some(Row::Assistant { .. })
                        );
                    div()
                        .when(progress, |row| row.group(PROGRESS_REPLY_GROUP))
                        .when(!view.nodes.is_empty(), |row| {
                            row.child(self.rich_answer(key, view, progress, cx))
                        })
                        .when(!attachments.is_empty(), |row| {
                            row.child(self.attachment_cards(history, attachments, message_width))
                        })
                        .when_some(reply.as_ref().filter(|_| !browsing), |row, reply| {
                            row.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .mt(px(if compact || progress { 6.0 } else { 10.0 }))
                                    .when(
                                        reply
                                            .parts
                                            .iter()
                                            .any(|part| !part.copy_text.trim().is_empty()),
                                        |actions| {
                                            actions.child(self.copy_reply_button(
                                                key,
                                                reply.parts.clone(),
                                                progress,
                                            ))
                                        },
                                    )
                                    .children(
                                        reply.entry_id.as_ref().filter(|_| fork_replies).map(
                                            |entry| {
                                                self.fork_reply_button(key, entry, progress, cx)
                                            },
                                        ),
                                    ),
                            )
                        })
                        .into_any_element()
                }
                Row::Failure { key, detail } => {
                    self.reply_failure(key, detail, cx).into_any_element()
                }
                Row::Activity { key, items } => {
                    self.activity_group(key, items, waiting_in_group && index + 1 == rows.len(), cx)
                }
            };
            // Give wrapped text its final width during height measurement as well as paint.
            let message = div().flex_none().w(px(message_width)).child(content);
            let content = match avatar {
                Some(avatar) => div()
                    .flex()
                    .items_start()
                    .gap(px(CONVERSATION_AVATAR_GAP))
                    .when(matches!(row, Row::User { .. }) && !classic, |row| {
                        row.flex_row_reverse()
                    })
                    .child(avatar.mt_1())
                    .child(message),
                None => message,
            };
            div()
                .id(SharedString::from(row.key().to_owned()))
                .flex_none()
                .min_w_0()
                .mt(px(row.spacing_before(previous, compact)))
                .when(
                    active_find_row == Some(index) || highlight.as_deref() == Some(row.key()),
                    |row| {
                        row.relative()
                            .rounded(px(6.0))
                            .bg(palette.info.opacity(0.12))
                            .child(
                                div()
                                    .absolute()
                                    .left(px(-6.0))
                                    .top_0()
                                    .bottom_0()
                                    .w(px(3.0))
                                    .rounded_full()
                                    .bg(palette.info),
                            )
                    },
                )
                .child(content)
                .when_some(
                    match row {
                        Row::User { text, .. } => self.plugin_message_menu(row.key(), text, cx),
                        Row::Assistant { source, .. } => {
                            self.plugin_message_menu(row.key(), source, cx)
                        }
                        _ => None,
                    },
                    |row, actions| row.child(actions),
                )
                .when(
                    matches!(row, Row::Assistant { reply: Some(_), .. })
                        && match rows.get(index + 1) {
                            Some(Row::User { .. }) => true,
                            None => tail_finished,
                            _ => false,
                        },
                    |outer| {
                        outer.children(self.plugin_items(
                            UiSlot::ConversationTurnAfter,
                            PluginInput {
                                instance: Some(row.key()),
                                ..PluginInput::default()
                            },
                            cx,
                        ))
                    },
                )
        });
        let mut transcript =
            div()
                .id("transcript")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .w_full()
                .border_1()
                .border_color(gpui::transparent_black())
                .when((has_messages || browsing) && keyboard, |region| {
                    region
                        .track_focus(&self.transcript_focus)
                        .tab_index(0)
                        .when(self.reading_keyboard_focus, |region| {
                            region.focus(|style| style.border_color(palette.info))
                        })
                        .on_key_down(cx.listener(
                            |shell, event: &gpui::KeyDownEvent, window, cx| {
                                if !shell.transcript_focus.is_focused(window) {
                                    return;
                                }
                                let key = &event.keystroke;
                                let modifiers = key.modifiers;
                                if modifiers.control
                                    || modifiers.alt
                                    || modifiers.shift
                                    || modifiers.platform
                                {
                                    return;
                                }
                                let (reading, scroll) =
                                    shell.user_history.context.as_deref().map_or(
                                        (&shell.reading, &shell.transcript_scroll),
                                        |page| (&page.reading, &page.scroll),
                                    );
                                let current = scroll.offset().y;
                                let bottom = -scroll.max_offset().height;
                                let line = px(24.0);
                                let page = (scroll.bounds().size.height - line).max(line);
                                let next = match key.key.as_str() {
                                    "up" => current + line,
                                    "down" => current - line,
                                    "pageup" => current + page,
                                    "pagedown" => current - page,
                                    "home" => px(0.0),
                                    "end" => bottom,
                                    _ => return,
                                };
                                reading.scroll_to(scroll, next.clamp(bottom, px(0.0)));
                                shell.reading_keyboard_focus = true;
                                window.prevent_default();
                                cx.stop_propagation();
                                cx.notify();
                            },
                        ))
                })
                .overflow_y_scroll()
                .track_scroll(scroll)
                .pl(px(left_inset))
                .pr(px(inset))
                .pt(px(if compact { 24.0 } else { 36.0 }))
                .pb(px(if compact { 12.0 } else { 20.0 }))
                .child(
                    div()
                        .on_children_prepainted(reading_layout)
                        .flex()
                        .flex_col()
                        .flex_none()
                        .w(px(reading_width))
                        .mx_auto()
                        .children(rendered_rows)
                        .when_some(
                            self.load_error.as_ref().filter(|_| !browsing),
                            |column, error| {
                                column
                                    .child(self.text(
                                        format!("读取会话失败：{error}"),
                                        14.0,
                                        palette.danger,
                                    ))
                                    .child(
                                        self.button("retry", self.tr("重新读取", "Reload"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.change_session(this.session, cx);
                                            })),
                                    )
                            },
                        )
                        .when(waiting, |column| column.child(self.reply_wait_indicator()))
                        .when(
                            (context.is_some() || !browsing && self.load_error.is_none())
                                && !has_messages
                                && !waiting,
                            |column| column.child(self.text(empty_text, 14.0, palette.muted)),
                        ),
                );
        // Horizontal gestures over Markdown code and tables belong to their own scrollers.
        transcript.style().restrict_scroll_to_axis = Some(true);
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when(browsing, |region| {
                region.child(self.history_context_bar(cx))
            })
            .when(self.transcript_search.open, |region| {
                region.child(self.transcript_search_bar(cx))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .children(history_rail)
                    .child(transcript),
            )
            .children(history_preview)
            .when(
                !browsing && has_messages && self.reading.later_content(),
                |region| {
                    region.child(
                        div()
                            .absolute()
                            .bottom(px(8.0))
                            .left_0()
                            .right_0()
                            .flex()
                            .justify_center()
                            .child(
                                self.button("transcript-latest", "")
                                    .h(px(32.0))
                                    .px_3()
                                    .gap(px(5.0))
                                    .rounded_full()
                                    .bg(palette.bg)
                                    .border_1()
                                    .border_color(palette.strong_line)
                                    .shadow_md()
                                    .tab_index(0)
                                    .tab_stop(keyboard)
                                    .focus(|button| {
                                        button.bg(palette.hover).border_color(palette.muted)
                                    })
                                    .child(icon("chevron-down", 14.0, palette.muted))
                                    .child(self.text(
                                        self.tr("回到最新消息", "Jump to Latest Message"),
                                        12.0,
                                        palette.text,
                                    ))
                                    .on_click(cx.listener(
                                        |shell, event: &gpui::ClickEvent, window, cx| {
                                            shell.user_history.live_highlight = None;
                                            let scroll = &shell.transcript_scroll;
                                            shell
                                                .reading
                                                .scroll_to(scroll, -scroll.max_offset().height);
                                            shell.reading_keyboard_focus =
                                                event.mouse_position().is_none();
                                            shell.transcript_focus.focus(window);
                                            cx.notify();
                                        },
                                    )),
                            ),
                    )
                },
            )
            .into_any_element()
    }

    fn reply_action(
        &self,
        id: impl Into<gpui::ElementId>,
        reveal_on_interaction: bool,
    ) -> gpui::Stateful<Div> {
        self.button(id, "")
            .w(px(24.0))
            .h(px(25.0))
            .px_0()
            .tab_index(0)
            .tab_stop(self.navigation_keyboard_enabled() && self.overlay.is_none())
            .when(reveal_on_interaction, |button| {
                button
                    .opacity(0.0)
                    .group_hover(PROGRESS_REPLY_GROUP, |style| style.opacity(1.0))
            })
            .focus(|button| button.bg(self.palette.hover).opacity(1.0))
    }

    fn copy_reply_button(
        &self,
        key: &str,
        parts: Vec<Rc<markdown::MarkdownView>>,
        progress: bool,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        self.navigation_tooltip(
            self.reply_action(SharedString::from(format!("copy-reply/{key}")), progress)
                .child(icon("copy", 15.0, palette.muted))
                .on_click(move |_, _, cx| {
                    let text = parts
                        .iter()
                        .map(|part| part.copy_text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }),
            self.tr("复制回复", "Copy Reply"),
        )
    }

    fn tool_activity_marker(&self) -> impl IntoElement {
        div()
            .size(px(6.0))
            .rounded_full()
            .bg(self.palette.info)
            .flex_none()
            .with_animation(
                "tool-activity-marker",
                Animation::new(Duration::from_millis(1200)).repeat(),
                |dot, progress| dot.opacity(0.6 + 0.4 * (progress * std::f32::consts::TAU).cos()),
            )
    }

    fn activity_disclosure(
        &self,
        id: &'static str,
        key: &str,
        open: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let key = key.to_owned();
        self.button(id, "")
            .max_w_full()
            .min_w_0()
            .h(px(28.0))
            .px(px(4.0))
            .justify_start()
            .gap(px(7.0))
            .tab_index(0)
            .tab_stop(self.navigation_keyboard_enabled() && self.overlay.is_none())
            .focus(|button| button.bg(palette.hover))
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.reading.set_open(shell.session, key.clone(), !open);
                shell.schedule_reading_save(cx);
                cx.notify();
            }))
    }

    fn reply_failure(&self, key: &str, detail: &str, cx: &Context<Self>) -> Div {
        let muted = self.palette.muted;
        let label = self.text(self.tr("回复生成失败", "Reply failed"), 11.0, muted);
        if detail.trim().is_empty() {
            return label;
        }
        let open = self.reading.is_open(self.session, key, false);
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .items_start()
            .child(
                self.activity_disclosure("reply-failure", key, open, cx)
                    .h(px(22.0))
                    .px_0()
                    .gap_1()
                    .child(label)
                    .child(icon(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        10.0,
                        muted,
                    )),
            )
            .when(open, |row| {
                row.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .text_color(muted)
                        .child(self.selectable_message(detail)),
                )
            })
    }

    fn activity_group(
        &self,
        key: &str,
        items: &[ActivityItem],
        waiting: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let timing = (!self.user_history.browsing()).then_some(&self.tool_timings);
        if self.preferences.expand_tool_activity {
            return div()
                .id(SharedString::from(key.to_owned()))
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .children(items.iter().map(|item| match item {
                    ActivityItem::Tool { key, block } => {
                        self.tool_card(None, &format!("expanded/tool/{key}"), block, cx)
                    }
                    ActivityItem::Note { key, label, text } => {
                        let key = format!("expanded/thinking/{key}");
                        let open = self.reading.is_open(self.session, &key, true);
                        div()
                            .id(SharedString::from(key.clone()))
                            .w_full()
                            .child(
                                self.activity_disclosure("thinking-summary", &key, open, cx)
                                    .child(
                                        icon("list-checks", 14.0, self.palette.muted).flex_none(),
                                    )
                                    .child(self.text(*label, 13.0, self.palette.muted))
                                    .child(
                                        icon(
                                            if open {
                                                "chevron-down"
                                            } else {
                                                "chevron-right"
                                            },
                                            11.0,
                                            self.palette.muted,
                                        )
                                        .flex_none(),
                                    ),
                            )
                            .when(open, |note| note.child(self.activity_note(text)))
                            .into_any_element()
                    }
                }))
                .into_any_element();
        }
        let palette = self.palette;
        let open = self.reading.is_open(self.session, key, false);
        let thinking_key = format!("{key}/thinking");
        let mut tools = 0;
        let mut failed = 0;
        let mut running = 0;
        let mut running_timing = None;
        let mut reads = false;
        let mut lists = false;
        let mut searches = false;
        let mut commands = false;
        for item in items {
            if let ActivityItem::Tool { block, .. } = item {
                tools += 1;
                reads |= tool_display::is_read(&block.name);
                lists |= tool_display::is_list(&block.name);
                searches |= tool_display::is_search(&block.name);
                commands |= tool_display::is_shell(&block.name);
                failed += usize::from(block.status == "failed");
                if let Some(timing @ tool_timing::ToolTiming::Running(_)) =
                    timing.and_then(|timing| timing.get(&block.id))
                {
                    running += 1;
                    running_timing = Some(timing);
                }
            }
        }
        let notes = items.len() - tools;
        let show_notes = tools == 0 || self.reading.is_open(self.session, &thinking_key, false);
        let actions: Vec<_> = [
            (reads, self.tr("读取文件", "Read files")),
            (lists, self.tr("列出文件", "List files")),
            (searches, self.tr("搜索", "Search")),
            (commands, self.tr("运行命令", "Run command")),
        ]
        .into_iter()
        .filter_map(|(present, action)| present.then_some(action))
        .collect();
        let label = match (tools, actions.is_empty()) {
            (0, _) => self.tr("思考过程", "Reasoning").to_owned(),
            (_, true) => format!("{tools} 次工具调用"),
            _ => actions.join(" · "),
        };
        let summary_icon = if reads || lists {
            "folder"
        } else if searches {
            "search"
        } else if commands {
            "terminal-square"
        } else {
            "list-checks"
        };
        let elapsed = running_timing
            .filter(|_| running == 1)
            .and_then(|timing| timing.elapsed(Instant::now()));
        div()
            .id(SharedString::from(key.to_owned()))
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                self.activity_disclosure("activity-summary", key, open, cx)
                    .child(icon(summary_icon, 14.0, palette.muted).flex_none())
                    .child(self.text(label, 13.0, palette.muted).min_w_0().truncate())
                    .child(
                        icon(
                            if open {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            11.0,
                            palette.muted,
                        )
                        .flex_none(),
                    )
                    .when(waiting || running > 0, |button| {
                        button
                            .child(self.tool_activity_marker())
                            .child(self.text(
                                if running > 0 {
                                    format!("{running} {}", self.tr("项运行中", "running"))
                                } else {
                                    self.tr("等待回复", "Waiting for reply").to_owned()
                                },
                                11.0,
                                palette.muted,
                            ))
                            .when_some(elapsed, |button, elapsed| {
                                button.child(self.text(elapsed, 11.0, palette.muted))
                            })
                    })
                    .when(failed > 0 && !open, |button| {
                        button.child(self.text(format!("{failed} 项失败"), 11.0, palette.danger))
                    }),
            )
            .when(open, |group| {
                group.child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(2.0))
                        .ml(px(10.0))
                        .pl(px(12.0))
                        .border_l_1()
                        .border_color(palette.line)
                        .when(tools > 0 && notes > 0, |details| {
                            details.child(
                                self.activity_disclosure(
                                    "thinking-summary",
                                    &thinking_key,
                                    show_notes,
                                    cx,
                                )
                                .child(icon("list-checks", 14.0, palette.muted).flex_none())
                                .child(self.text(
                                    self.tr("思考过程", "Reasoning"),
                                    13.0,
                                    palette.muted,
                                ))
                                .child(
                                    icon(
                                        if show_notes {
                                            "chevron-down"
                                        } else {
                                            "chevron-right"
                                        },
                                        11.0,
                                        palette.muted,
                                    )
                                    .flex_none(),
                                ),
                            )
                        })
                        .children(items.iter().filter_map(|item| match item {
                            ActivityItem::Tool {
                                key: tool_key,
                                block,
                            } => Some(self.tool_card(Some(key), tool_key, block, cx)),
                            ActivityItem::Note { text, .. } if show_notes => {
                                Some(self.activity_note(text).into_any_element())
                            }
                            _ => None,
                        })),
                )
            })
            .into_any_element()
    }

    fn activity_note(&self, text: &str) -> Div {
        self.text(text.to_owned(), 12.0, self.palette.muted)
            .w_full()
            .px(px(9.0))
            .py(px(5.0))
            .line_height(px(18.0))
    }

    fn tool_card(
        &self,
        group: Option<&str>,
        key: &str,
        block: &ToolView,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = &self.palette;
        let ToolView {
            name,
            arguments,
            output,
            status,
            attachments,
            ..
        } = block;
        let open = self.reading.is_open(self.session, key, group.is_none());
        let target = tool_display::target(name, arguments);
        let shell_tool = tool_display::is_shell(name);
        let read_tool = tool_display::is_read(name);
        let completed = *status == "completed";
        let (row_icon, preview) = if shell_tool {
            (
                "terminal-square",
                if target.is_empty() {
                    self.tr("运行命令", "Run command")
                } else {
                    &target
                }
                .to_owned(),
            )
        } else if read_tool {
            let action = if completed {
                self.tr("已读取", "Read")
            } else {
                self.tr("读取", "Read")
            };
            let file = target.rsplit(['/', '\\']).next().unwrap_or(&target);
            ("file-text", format!("{action} {file}"))
        } else if tool_display::is_list(name) {
            let action = if completed {
                self.tr("已列出文件", "Listed files")
            } else {
                self.tr("列出文件", "List files")
            };
            ("folder", format!("{action} {target}"))
        } else if tool_display::is_search(name) {
            let action = if completed {
                self.tr("已搜索", "Searched")
            } else {
                self.tr("搜索", "Search")
            };
            ("search", format!("{action} {target}"))
        } else {
            ("settings", format!("{name} {target}"))
        };
        let context = self.user_history.context.as_deref();
        let history = context.map_or(&self.transcript_history, |page| &page.messages);
        let timing = context
            .is_none()
            .then(|| self.tool_timings.get(&block.id))
            .flatten();
        let running = matches!(timing, Some(tool_timing::ToolTiming::Running(_)));
        let has_output = !output.trim().is_empty() || !attachments.is_empty();
        let leading = div().id("tool-leading-icon").size(px(14.0)).flex_none();
        let leading = match (running, *status) {
            (true, _) => self.navigation_tooltip(
                leading.child(icon("spinner", 14.0, palette.muted).with_animation(
                    "tool-running-spinner",
                    Animation::new(Duration::from_millis(800)).repeat(),
                    |ring, progress| {
                        ring.with_transformation(gpui::Transformation::rotate(gpui::radians(
                            progress * std::f32::consts::TAU,
                        )))
                    },
                )),
                self.tr("运行中", "Running"),
            ),
            (false, "failed") => self.navigation_tooltip(
                leading.child(icon("circle-alert", 14.0, palette.danger)),
                if shell_tool {
                    self.tr("命令执行失败", "Command failed")
                } else {
                    self.tr("失败", "Failed")
                },
            ),
            (false, "cancelled") => self.navigation_tooltip(
                leading.child(icon("x", 14.0, palette.warning)),
                self.tr("已取消", "Cancelled"),
            ),
            _ => leading.child(icon(row_icon, 14.0, palette.muted)),
        };
        let result_mark = match (running, *status) {
            (true, _) | (false, "failed" | "cancelled") => None,
            (false, "completed") => {
                Some(("check", palette.success, self.tr("已完成", "Completed")))
            }
            (false, _) => Some((
                "info",
                palette.muted,
                if has_output {
                    self.tr("状态未确认", "Status unconfirmed")
                } else {
                    self.tr("结果未观察", "Result unavailable")
                },
            )),
        };
        let elapsed = timing.and_then(|timing| timing.elapsed(Instant::now()));
        let empty_result = !running && matches!(*status, "completed" | "failed") && !has_output;
        let expandable = has_output || empty_result || !matches!(arguments.trim(), "" | "{}");
        let detail = (open && expandable).then(|| {
            let (primary, other) = tool_detail_arguments(arguments, shell_tool, read_tool);
            let has_arguments = primary.is_some() || other.is_some();
            let file_path = read_tool.then(|| primary.as_deref().unwrap_or(&target));
            div()
                .flex()
                .min_w_0()
                .flex_col()
                .gap(px(6.0))
                .ml(px(22.0))
                .mt(px(3.0))
                .mb(px(6.0))
                .px(px(9.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(palette.line)
                .bg(palette.subtle)
                .when_some(primary.as_deref(), |detail, value| {
                    detail.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(self.text(
                                        if shell_tool {
                                            self.tr("命令", "Command")
                                        } else {
                                            self.tr("路径", "Path")
                                        },
                                        11.0,
                                        palette.muted,
                                    ))
                                    .when(shell_tool, |heading| {
                                        heading.child(rich_text::CopyCode {
                                            code: SharedString::from(value.to_owned()),
                                            label: self.tr("复制命令", "Copy Command"),
                                            keyboard: self.navigation_keyboard_enabled()
                                                && self.overlay.is_none(),
                                            palette: *palette,
                                        })
                                    }),
                            )
                            .child(self.tool_output("tool-primary", value, None, true)),
                    )
                })
                .when_some(other.as_deref(), |detail, value| {
                    detail.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(self.text(
                                if primary.is_some() {
                                    self.tr("其他参数", "Other Arguments")
                                } else {
                                    self.tr("调用参数", "Arguments")
                                },
                                11.0,
                                palette.muted,
                            ))
                            .child(self.tool_output("tool-arguments", value, None, true)),
                    )
                })
                .when(has_output || empty_result, |detail| {
                    detail.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .when(has_arguments, |result| {
                                result.pt(px(6.0)).border_t_1().border_color(palette.line)
                            })
                            .child(self.text(
                                match (completed, has_output) {
                                    (true, true) => self.tr("输出 · 已完成", "Output · Completed"),
                                    (true, false) => {
                                        self.tr("已完成 · 无输出", "Completed · No output")
                                    }
                                    (false, true) => self.tr("输出", "Output"),
                                    (false, false) => self.tr("无输出", "No output"),
                                },
                                11.0,
                                palette.muted,
                            ))
                            .when(!output.trim().is_empty(), |result| {
                                result.child(self.tool_output(
                                    "tool-result",
                                    output,
                                    file_path,
                                    false,
                                ))
                            })
                            .when(!attachments.is_empty(), |result| {
                                result.child(self.attachment_cards(
                                    history,
                                    attachments,
                                    READING_WIDTH,
                                ))
                            }),
                    )
                })
        });
        div()
            .id(SharedString::from(key.to_owned()))
            .w_full()
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                self.button("tool-summary", "")
                    .w_full()
                    .min_w_0()
                    .justify_start()
                    .h(px(28.0))
                    .px(px(4.0))
                    .gap(px(7.0))
                    .tab_index(0)
                    .tab_stop(
                        expandable && self.navigation_keyboard_enabled() && self.overlay.is_none(),
                    )
                    .when(!expandable, |button| button.cursor_default())
                    .focus({
                        let hover = palette.hover;
                        move |button| button.bg(hover)
                    })
                    .child(leading)
                    .child(
                        self.text(preview, 13.0, palette.muted)
                            .flex_1()
                            .min_w_0()
                            .line_clamp(1)
                            .truncate(),
                    )
                    .when_some(elapsed, |row, elapsed| {
                        row.child(self.text(elapsed, 11.0, palette.muted).flex_none())
                    })
                    .when_some(result_mark, |row, (shape, color, label)| {
                        row.child(
                            self.navigation_tooltip(
                                div()
                                    .id("tool-result-icon")
                                    .size(px(12.0))
                                    .flex_none()
                                    .child(icon(shape, 12.0, color)),
                                label,
                            ),
                        )
                    })
                    .when(expandable, |row| {
                        row.child(
                            icon(
                                if open {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                11.0,
                                palette.muted,
                            )
                            .flex_none(),
                        )
                    })
                    .when(expandable, |row| {
                        row.on_click(cx.listener({
                            let group = group.map(str::to_owned);
                            let key = key.to_owned();
                            move |shell, _, _, cx| {
                                shell.reading.set_open(shell.session, key.clone(), !open);
                                if !open && let Some(group) = &group {
                                    shell.reading.set_open(shell.session, group.clone(), true);
                                }
                                shell.schedule_reading_save(cx);
                                cx.notify();
                            }
                        }))
                    }),
            )
            .children(detail)
            .when(
                !running && matches!(*status, "completed" | "failed"),
                |card| {
                    card.children(self.plugin_items(
                        UiSlot::ConversationToolResult,
                        PluginInput {
                            instance: Some(key),
                            tool: Some(name),
                            message: None,
                        },
                        cx,
                    ))
                },
            )
            .into_any_element()
    }

    fn composer_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let runtime = self
            .composer_config
            .observed
            .as_ref()
            .map(|state| &state.runtime);
        let (context, metrics, loaded) = self.composer_usage(runtime);
        let source = if loaded {
            self.tr("已加载消息的 Token", "Tokens in loaded messages")
        } else {
            self.tr("会话累计 Token", "Total session tokens")
        };
        let usage = [
            ("arrow-down", self.tr("输入", "Input"), metrics.input),
            ("arrow-up", self.tr("输出", "Output"), metrics.output),
            (
                "cache-read",
                self.tr("缓存读", "Cache reads"),
                metrics.cached,
            ),
            (
                "cache-write",
                self.tr("缓存写", "Cache writes"),
                metrics.writes,
            ),
        ];
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap_2()
            .px(px(4.0))
            .children(self.plugin_group("plugin-composer-footer", UiSlot::ComposerFooterItems, cx))
            .when(self.session.is_some(), |row| {
                row.children(usage.into_iter().filter_map(|(shape, label, value)| {
                    Some(self.composer_metric(
                        shape,
                        tokens(Some(value?)),
                        format!("{label} · {source}"),
                    ))
                }))
                .when_some(self.run_timing.elapsed(), |row, elapsed| {
                    row.child(self.composer_metric(
                        "clock",
                        elapsed,
                        self.tr("最近一轮耗时", "Duration of the latest turn"),
                    ))
                })
                .when(self.preferences.show_context, |row| {
                    row.child(
                        self.navigation_tooltip(
                            self.button("open-session-context", "")
                                .h(px(24.0))
                                .px(px(5.0))
                                .gap_1()
                                .tab_index(0)
                                .focus(|button| button.bg(palette.hover))
                                .child(icon("gauge", 14.0, palette.muted))
                                .when_some(context.percent, |button, used| {
                                    button.child(self.text(
                                        percent(Some(used)),
                                        11.0,
                                        palette.muted,
                                    ))
                                })
                                .on_click(cx.listener(|shell, _, window, cx| {
                                    shell.open_session_context(window, cx);
                                })),
                            self.tr("查看会话上下文", "View Session Context"),
                        ),
                    )
                })
            })
    }

    fn composer_metric(
        &self,
        shape: &'static str,
        value: String,
        label: impl Into<SharedString>,
    ) -> gpui::Stateful<Div> {
        let color = self.palette.muted;
        self.navigation_tooltip(
            div()
                .id(shape)
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .h(px(24.0))
                .child(icon(shape, 13.0, color))
                .child(self.text(value, 11.0, color)),
            label,
        )
    }

    fn restored_draft_notice(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px(px(4.0))
            .child(self.text(
                self.tr("上次发送结果未确认。请先检查会话和后续消息。", "The previous send is unconfirmed. Check the conversation for new messages first."),
                12.0,
                self.palette.muted,
            ))
            .child(
                self.navigation_control(
                    self.button("confirm-restored-draft", self.tr("允许再次发送", "Allow Resending")),
                    self.navigation_keyboard_enabled() && self.overlay.is_none(),
                )
                .on_click(cx.listener(|shell, _, window, cx| {
                    let key = shell.draft_key();
                    if let Some(draft) = shell.drafts.get_mut(&key) {
                        draft.confirm_restored_delivery = false;
                        shell.focus_composer(window);
                        cx.notify();
                    }
                })),
            )
    }

    fn localize_session_reason<'a>(&self, reason: &'a str) -> &'a str {
        let (chinese, english) = match reason {
            "会话尚未同步，请重新核对" => (
                "会话尚未同步，请重新核对",
                "The conversation has not synced yet. Check again.",
            ),
            "会话连接恢复中，当前操作已锁定" => (
                "会话连接恢复中，当前操作已锁定",
                "Reconnecting to the conversation…",
            ),
            "未取得当前会话能力，请重新核对" => (
                "未取得当前会话能力，请重新核对",
                "Could not read the conversation’s capabilities. Check again.",
            ),
            "上次请求结果未知，不能自动重试" => (
                "上次请求结果未知，不能自动重试",
                "The previous request could not be confirmed. Automatic retry is unavailable.",
            ),
            "正在提交并核对会话配置" => (
                "正在提交并核对会话配置",
                "Submitting and verifying conversation settings…",
            ),
            "正在等待节点受理" => (
                "正在等待节点受理",
                "Waiting for the node to accept the request…",
            ),
            "请先回答当前会话的待处理请求" => (
                "请先回答当前会话的待处理请求",
                "Answer the pending requests in this conversation first.",
            ),
            "当前会话未声明发送能力" => (
                "当前会话未声明发送能力",
                "Sending messages is unavailable for this conversation.",
            ),
            _ => return reason,
        };
        self.tr(chinese, english)
    }

    fn composer(&self, inset: f32, reading_width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let key = self.draft_key();
        let draft = self.drafts.get(&key);
        let controls = self.session_controls();
        let welcome = self.node.is_some() && self.project.is_some() && self.session.is_none();
        let loading_attachments = self.selecting_attachments.contains(&key);
        let draft_save_failed = self
            .draft_storage
            .as_ref()
            .is_some_and(|storage| storage.save_failed(key));
        let can_enqueue = self.can_enqueue(&controls);
        let can_send = self.welcome_can_send()
            || can_enqueue
            || controls.send
                && self
                    .session
                    .is_none_or(|index| !self.queue.has_deferred(index))
                && !loading_attachments
                && draft.is_some_and(|draft| {
                    draft.can_send()
                        && (draft.attachments.is_empty() || self.supports_attachments())
                });
        let checking = self
            .session
            .is_some_and(|index| self.checking_receipts.contains(&index));
        let can_check = controls.online && !checking && draft.and_then(Draft::receipt).is_some();
        let action = self.session.and_then(|index| self.actions.get(&index));
        let notice = action
            .map(session_action::Request::status)
            .or_else(|| draft.and_then(|draft| draft.notice.as_deref()))
            .or_else(|| {
                draft.filter(|draft| draft.message_over_limit()).map(|_| {
                    self.tr(
                        "消息、项目文件引用和反馈合计超过长度上限",
                        "The message, file references, and feedback exceed the length limit",
                    )
                })
            })
            .or_else(|| {
                loading_attachments.then_some(self.tr("正在读取附件…", "Loading attachments…"))
            })
            .or_else(|| draft.and_then(|draft| draft.attachment_notice.as_deref()))
            .or_else(|| match welcome {
                true if self.creating_session.is_some() => Some(self.tr(
                    "正在创建并核对新会话…",
                    "Creating and verifying the new conversation…",
                )),
                true => self.creation_error.as_ref().map(CreationError::message),
                false => self.config_notice(),
            });
        let status = if checking {
            Some(self.tr("正在核对发送回执…", "Verifying delivery…"))
        } else {
            notice.or_else(|| {
                if self.startup.is_some() {
                    None
                } else if self.node.is_none() {
                    Some(self.tr(
                        "示例 · 草稿保存在当前窗口",
                        "Demo · Drafts stay in this window",
                    ))
                } else if self.session.is_none() || self.local_node_unavailable() {
                    None
                } else if controls.online
                    && self
                        .frame
                        .as_ref()
                        .is_some_and(|frame| !frame.dialogs.is_empty())
                {
                    Some(self.tr("等待审批回复", "Waiting for approval"))
                } else {
                    let queue_status_visible = controls.online
                        && self
                            .session
                            .is_some_and(|index| self.queue.operation_pending(index));
                    (!queue_status_visible
                        && !controls.reason.is_empty()
                        && controls.reason != UNSETTLED_REASON)
                        .then(|| self.localize_session_reason(&controls.reason))
                }
            })
        };
        div()
            .flex_none()
            .bg(palette.bg)
            .px(px(inset))
            .pt(px(4.0))
            .pb(px(14.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    // Give percentage-width children the clamped width during layout.
                    .w(px(reading_width.clamp(0.0, READING_WIDTH)))
                    .mx_auto()
                    .children(self.fork_status(cx))
                    .child(self.approvals(&controls, cx))
                    .child(self.queue_panel(&controls, cx))
                    .children(self.file_reference_menu(cx))
                    .children(self.composer_command_menu(cx))
                    .child(
                        div()
                            .id("composer")
                            .flex()
                            .flex_col()
                            .w_full()
                            .min_w_0()
                            .bg(palette.bg)
                            .rounded(px(22.0))
                            .border_1()
                            .border_color(palette.strong_line)
                            .when(self.supports_attachments(), |composer| {
                                composer.drag_over::<gpui::ExternalPaths>(move |style, _, _, _| {
                                    style.border_color(palette.info)
                                })
                            })
                            .on_drop(cx.listener(Self::drop_attachments))
                            .px(px(10.0))
                            .pt(px(12.0))
                            .pb(px(9.0))
                            .when_some(draft, |composer, draft| {
                                composer
                                    .child(self.attachment_chips(&draft.attachments, cx))
                                    .children(self.file_reference_chips(&draft.references, cx))
                                    .child(self.feedback_chips(&draft.feedback, cx))
                            })
                            .when(
                                self.comment.is_none()
                                    && !self.project_form.open
                                    && self.project_form.removal.is_none()
                                    && self.question.is_none()
                                    && !self.session_management.open()
                                    && self.startup.is_none(),
                                |composer| composer.child(self.input_element(cx)),
                            )
                            .when(
                                self.comment.is_some()
                                    || self.project_form.open
                                    || self.project_form.removal.is_some()
                                    || self.question.is_some()
                                    || self.session_management.open()
                                    || self.startup.is_some(),
                                |composer| composer.child(div().h(px(47.0))),
                            )
                            .when_some(status, |composer, status| {
                                composer.child(
                                    self.text(status.to_owned(), 12.0, palette.muted)
                                        .px(px(4.0))
                                        .py_1(),
                                )
                            })
                            .when(draft_save_failed, |composer| {
                                composer.child(
                                    self.text(
                                        self.tr(
                                            "无法保存本机草稿。",
                                            "Could not save the local draft.",
                                        ),
                                        12.0,
                                        palette.muted,
                                    )
                                    .px(px(4.0))
                                    .py_1(),
                                )
                            })
                            .when(
                                draft.is_some_and(|draft| draft.confirm_restored_delivery),
                                |composer| composer.child(self.restored_draft_notice(cx)),
                            )
                            .when(
                                welcome
                                    && matches!(
                                        self.creation_error,
                                        Some(CreationError::HostUnavailable)
                                    ),
                                |composer| {
                                    composer.child(
                                        div().flex().child(
                                            self.button(
                                                "open-provider-after-create-failure",
                                                self.tr(
                                                    "打开供应商配置",
                                                    "Open Provider Configuration",
                                                ),
                                            )
                                            .on_click(
                                                cx.listener(|shell, _, window, cx| {
                                                    shell.open_provider_settings(window, cx);
                                                }),
                                            ),
                                        ),
                                    )
                                },
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .flex_wrap()
                                    .min_h(px(28.0))
                                    .pl(px(4.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(2.0))
                                            .child(self.composer_add_button(cx))
                                            .child(self.config_toolbar(&controls, cx))
                                            .children(self.plugin_group(
                                                "plugin-composer-controls",
                                                UiSlot::ComposerControls,
                                                cx,
                                            ))
                                            .children(self.plugin_group(
                                                "plugin-composer-actions",
                                                UiSlot::ComposerActions,
                                                cx,
                                            )),
                                    )
                                    .when(
                                        welcome
                                            && self.creation_readback.is_some()
                                            && self.can_create_session(),
                                        |toolbar| {
                                            toolbar.child(
                                                self.button(
                                                    "welcome-check-session",
                                                    self.tr(
                                                        "核对新会话",
                                                        "Verify New Conversation",
                                                    ),
                                                )
                                                .on_click(cx.listener(|shell, _, _, cx| {
                                                    shell.create_session(SessionCreation::New, cx)
                                                })),
                                            )
                                        },
                                    )
                                    .when(can_check, |toolbar| {
                                        toolbar.child(
                                            self.button(
                                                "check-receipt",
                                                self.tr("核对回执", "Verify Delivery"),
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.check_receipt(cx)
                                                }),
                                            ),
                                        )
                                    })
                                    .when(
                                        action.is_some_and(session_action::Request::can_check)
                                            && controls.online,
                                        |bar| {
                                            bar.child(
                                                self.button(
                                                    "check-control",
                                                    self.tr("核对操作回执", "Verify Action"),
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.check_control(cx)
                                                })),
                                            )
                                        },
                                    )
                                    .child(
                                        div()
                                            .ml_auto()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .when(can_enqueue && self.can_abort(&controls), |row| {
                                                row.child(
                                                    self.navigation_tooltip(
                                                        self.navigation_control(
                                                            self.icon_button(
                                                                "stop-with-draft",
                                                                "square",
                                                                28.0,
                                                            ),
                                                            true,
                                                        )
                                                        .on_click(cx.listener(|shell, _, _, cx| {
                                                            shell.start_control(
                                                                shell.session,
                                                                session_action::Action::Abort,
                                                                cx,
                                                            );
                                                        })),
                                                        self.tr("停止运行", "Stop run"),
                                                    ),
                                                )
                                            })
                                            .child(self.run_button(can_send, &controls, cx)),
                                    ),
                            )
                            .children(
                                self.local_node_recovery_status(
                                    self.navigation_keyboard_enabled() && self.overlay.is_none(),
                                    cx,
                                )
                                .map(|row| row.px(px(4.0))),
                            ),
                    )
                    .child(self.composer_footer(cx)),
            )
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.traced {
            self.traced = true;
            if std::env::var_os("RPI_GPUI_TRACE").is_some() {
                let groups = self
                    .rows
                    .iter()
                    .filter(|row| matches!(row, Row::Activity { .. }))
                    .count();
                eprintln!(
                    "first frame: {} rows ({} transcript + {} activity groups), {} projects, {} sessions, metrics input={:?} context={:?}",
                    self.rows.len(),
                    self.rows.len() - groups,
                    groups,
                    self.snapshot.projects.len(),
                    self.snapshot.sessions.len(),
                    self.snapshot.metrics.input,
                    self.snapshot.context.percent,
                );
                for row in self.rows.iter().filter(|_| self.node.is_none()) {
                    eprintln!(
                        "  row {}",
                        match row {
                            Row::User { text, .. } => format!("user {:?}", short(text)),
                            Row::Assistant { source, .. } =>
                                format!("assistant {:?}", short(source)),
                            Row::Activity { items, .. } =>
                                format!("activity {} items", items.len()),
                            Row::Failure { .. } => "reply failed".to_owned(),
                        }
                    );
                }
            }
        }
        self.reconcile_plugin_surfaces();
        self.desktop_plugins.begin_frame();
        self.apply_appearance(window.appearance(), false);
        self.sync_source_editor(window, cx);
        self.sync_file_preview(cx);
        let width = f32::from(window.viewport_size().width);
        let height = f32::from(window.viewport_size().height);
        let navigation_layout = NavigationLayout::for_width(width);
        if self.navigation_layout != navigation_layout {
            self.navigation_layout = navigation_layout;
            let sidebar_display = self.dismiss_sidebar_display(window);
            self.navigation.reopen();
            if (sidebar_display || self.navigation.scope.contains_focused(window, cx))
                && (navigation_layout == NavigationLayout::Drawer
                    || !self.desktop_navigation_open())
            {
                self.navigation.toggle.focus(window);
            }
            if self.overlay == Some(Overlay::Navigation) {
                self.overlay = None;
            }
            self.project_menu = None;
            self.dismiss_session_menu(window);
            self.close_session_filter_menu();
        }
        let compact = navigation_layout == NavigationLayout::Drawer;
        let (rail, navigation) = self.navigation_widths(width);
        let remaining = width - rail - navigation;
        let drawer = self.inspector_uses_drawer(width);
        self.sync_inspector_layout(drawer);
        self.sync_composer_commands(window);
        self.sync_file_references(window, cx);
        let default_inspector_width = (width * 0.38)
            .round()
            .max(project_files::SPLIT_VIEW_WIDTH + 30.0);
        let dock_width = self
            .inspector_width
            .unwrap_or(default_inspector_width)
            .clamp(
                MIN_INSPECTOR_WIDTH,
                (remaining - MIN_DOCKED_CHAT_WIDTH).max(MIN_INSPECTOR_WIDTH),
            );
        let docked = self.desktop_inspector_open() && !drawer && !self.immersive;
        let full = docked && self.inspector_full && !self.plugin_ui.pinned;
        let transcript_visible = self.transcript_search_visible(full);
        self.sync_transcript_search(
            transcript_visible && !self.user_history.browsing(),
            window,
            cx,
        );
        if full
            || self.changelog.is_some()
            || self.search_input_open()
            || self.session_context.open
            || self.comment.is_some()
            || self.project_form.open
            || self.project_form.removal.is_some()
            || self.question.is_some()
            || self.session_management.open()
            || self.overlay.is_some()
        {
            self.composer_config.close_menu();
        }
        let inspector_drawer = drawer && self.overlay == Some(Overlay::Inspector);
        let inspector_visible = docked || inspector_drawer;
        self.sync_plugin_inspector(inspector_visible, self.plugin_panel_visible(window), cx);
        self.browser.hide_inactive(
            self.files
                .tab
                .browser_id()
                .filter(|_| inspector_visible && self.browser_surface_available()),
            window,
            cx,
        );
        let inset = if compact { 14.0 } else { READING_INSET };
        let reading_width = remaining - if docked { dock_width } else { 0.0 } - inset * 2.0;
        let reading_width = if self.immersive {
            reading_width
        } else {
            reading_width.min(READING_WIDTH)
        };
        let palette = self.palette;
        let workbench = div()
            .id("workbench")
            .when(
                (full || self.empty_workbench()) && self.navigation_keyboard_enabled(),
                |body| body.track_focus(&self.focus),
            )
            .relative()
            .capture_any_mouse_down(cx.listener(|shell, _, _, cx| {
                #[cfg(target_os = "linux")]
                shell.focus_workbench_from_plugin_panel();
                if std::mem::take(&mut shell.reading_keyboard_focus) {
                    cx.notify();
                }
            }))
            .on_key_down(
                cx.listener(|shell, event: &gpui::KeyDownEvent, window, cx| {
                    let key = &event.keystroke.key;
                    let modifiers = event.keystroke.modifiers;
                    if shell.handle_workbench_shortcut(event, window, cx) {
                        window.prevent_default();
                        cx.stop_propagation();
                        return;
                    }
                    if key == "tab"
                        && shell.navigation_keyboard_enabled()
                        && !modifiers.platform
                        && !modifiers.alt
                        && !modifiers.control
                    {
                        if shell.overlay == Some(Overlay::Navigation) {
                            shell.navigation.tab(modifiers.shift, window, cx);
                        } else if modifiers.shift {
                            window.focus_prev();
                        } else {
                            window.focus_next();
                        }
                        shell.reveal_resource_focus(window);
                        if !shell.reading_keyboard_focus {
                            shell.reading_keyboard_focus = true;
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    if key == "escape"
                        && !modifiers.modified()
                        && !shell.focused_input_is_marked(window)
                        && (shell.dismiss_node_connection_dialog(window, cx)
                            || shell.dismiss_project_removal(window)
                            || shell.close_project_node_list(window)
                            || shell.dismiss_focused_history(window, cx)
                            || shell.close_transcript_search(window, cx)
                            || (shell.plugin_ui.close_message_menu() && {
                                shell.transcript_focus.focus(window);
                                true
                            })
                            || (shell.inspector_focus.contains_focused(window, cx)
                                && shell.cancel_git_form(window, cx))
                            || shell.dismiss_project_form()
                            || shell.close_session_management()
                            || shell.close_question()
                            || shell.cancel_comment()
                            || shell.composer_config.close_menu()
                            || shell.dismiss_session_filter_menu(window)
                            || shell.dismiss_sidebar_display(window)
                            || shell.dismiss_project_menu(window)
                            || shell.dismiss_session_menu(window)
                            || shell.navigation.clear_project_preview()
                            || std::mem::take(&mut shell.welcome_project_picker)
                            || shell.dismiss_drawer(window)
                            || shell.exit_immersive(window))
                    {
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .flex()
            .flex_col()
            .size(relative(1.0))
            .bg(palette.bg)
            .child(self.header(width, inspector_visible, cx))
            .child(
                div()
                    .id("workbench-body")
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h(px(0.0))
                    .when(rail > 0.0, |body| body.child(self.rail(cx)))
                    .when(navigation > 0.0, |body| {
                        body.child(self.sidebar(window, cx))
                    })
                    .when(!full, |body| {
                        body.child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(self.transcript(inset, reading_width, window, cx))
                                .when(
                                    navigation == 0.0
                                        && self.overlay != Some(Overlay::Navigation)
                                        && self.startup.is_some(),
                                    |area| {
                                        area.child(
                                            div()
                                                .w_full()
                                                .max_w(px(READING_WIDTH))
                                                .mx_auto()
                                                .px_3()
                                                .child(self.runtime_card(cx)),
                                        )
                                    },
                                )
                                .when(!self.empty_workbench(), |area| {
                                    area.child(self.composer(inset, reading_width, cx))
                                }),
                        )
                    })
                    .when(docked, |body| {
                        body.child(
                            div()
                                .relative()
                                .flex_none()
                                .h_full()
                                .child(self.overview(
                                    if full { remaining } else { dock_width },
                                    height,
                                    false,
                                    window,
                                    cx,
                                ))
                                .when(!full, |dock| dock.child(self.inspector_divider(cx))),
                        )
                    })
                    .when(
                        (compact && self.overlay == Some(Overlay::Navigation)) || inspector_drawer,
                        |body| {
                            body.child(
                                div()
                                    .id("workbench-scrim")
                                    .absolute()
                                    .inset_0()
                                    .bg(gpui::rgba(0x00000028))
                                    .occlude()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_session_filter_menu();
                                        this.dismiss_drawer(window);
                                        cx.notify();
                                    })),
                            )
                            .when(self.overlay == Some(Overlay::Navigation), |body| {
                                body.child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .top_0()
                                        .bottom_0()
                                        .occlude()
                                        .child(self.sidebar(window, cx)),
                                )
                            })
                            .when(inspector_drawer, |body| {
                                body.child(
                                    div()
                                        .absolute()
                                        .right_0()
                                        .top_0()
                                        .bottom_0()
                                        .occlude()
                                        .child(self.overview(
                                            (width - 20.0).min(default_inspector_width),
                                            height,
                                            true,
                                            window,
                                            cx,
                                        )),
                                )
                            })
                        },
                    )
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        if this.resizing_inspector && event.dragging() {
                            this.inspector_width =
                                Some((width - f32::from(event.position.x)).round());
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(Self::finish_inspector_resize),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(Self::finish_inspector_resize),
                    ),
            )
            .when(
                navigation > 0.0 || self.overlay == Some(Overlay::Navigation),
                |body| {
                    body.when_some(self.project_preview_overlay(window, cx), |body, panel| {
                        body.child(gpui::deferred(panel).with_priority(4))
                    })
                    .when_some(self.sidebar_display_overlay(cx), |body, menu| {
                        body.child(gpui::deferred(menu).with_priority(5))
                    })
                },
            )
            .when_some(self.project_menu_overlay(cx), |body, menu| {
                body.child(gpui::deferred(menu).with_priority(5))
            })
            .when_some(self.session_menu_overlay(cx), |body, menu| {
                body.child(gpui::deferred(menu).with_priority(5))
            })
            .when(self.runtime_dialog_open(), |body| {
                body.child(gpui::deferred(self.runtime_dialog(cx)).with_priority(130))
            })
            .when_some(self.changelog_dialog(height, cx), |body, dialog| {
                body.child(gpui::deferred(dialog).with_priority(140))
            })
            .when_some(self.session_management_dialog(cx), |body, dialog| {
                body.child(
                    gpui::deferred(dialog).with_priority(self.session_management.dialog_priority()),
                )
            })
            .when_some(self.comment.as_ref(), |body, comment| {
                body.child(gpui::deferred(self.comment_dialog(comment, cx)).with_priority(100))
            })
            .when(
                self.project_form.open && !self.node_connection_dialog_open(),
                |body| {
                    body.child(
                        gpui::deferred(self.render_project_form(window, cx)).with_priority(100),
                    )
                },
            )
            .when_some(self.project_removal_dialog(cx), |body, dialog| {
                body.child(gpui::deferred(dialog).with_priority(100))
            })
            .when_some(self.node_connection_dialog(cx), |body, dialog| {
                body.child(gpui::deferred(dialog).with_priority(110))
            })
            .when_some(
                self.question
                    .as_ref()
                    .and_then(|question| self.question_dialog(question, cx)),
                |body, dialog| body.child(gpui::deferred(dialog).with_priority(100)),
            )
            .when(self.settings.open, |body| {
                body.child(
                    gpui::deferred(self.settings_dialog(width, height, window, cx))
                        .with_priority(110),
                )
            })
            .when(self.workbench_search.open, |body| {
                body.child(
                    gpui::deferred(self.workbench_search_dialog(window, cx)).with_priority(110),
                )
            })
            .when(self.session_context.open, |body| {
                body.child(
                    gpui::deferred(self.session_context_dialog(window, cx)).with_priority(110),
                )
            })
            .when_some(self.session_result_alert(cx), |body, alert| {
                body.child(gpui::deferred(alert).with_priority(120))
            })
            .when_some(self.finish_notice.as_ref(), |body, (message, _)| {
                body.child(
                    gpui::deferred(
                        div()
                            .absolute()
                            .bottom(px(25.0))
                            .left(px(14.0))
                            .right(px(14.0))
                            .flex()
                            .justify_center()
                            .child(
                                self.text(message.clone(), 13.0, self.palette.text)
                                    .border_1()
                                    .border_color(self.palette.strong_line)
                                    .bg(self.palette.bg)
                                    .rounded(px(8.0))
                                    .shadow_md()
                                    .px(px(14.0))
                                    .py(px(9.0)),
                            ),
                    )
                    .with_priority(120),
                )
            });
        self.desktop_plugins.end_frame();
        workbench
    }
}

fn slash_output(data: Option<&Value>) -> String {
    let Some(data) = data.filter(|value| !value.is_null()) else {
        return "命令已完成。".into();
    };
    let text = data
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| data.to_string());
    let mut chars = text.chars();
    let mut preview = chars.by_ref().take(400).collect::<String>();
    if chars.next().is_some() {
        preview.push('…');
    }
    preview
}

fn rejected(error: &ClientError) -> bool {
    matches!(error, ClientError::Unsupported { .. })
        || matches!(error, ClientError::Api { status, .. }
            if matches!(status.as_u16(), 400 | 401 | 403 | 404 | 405 | 409 | 422 | 429))
}

fn present_rows(
    order: &mut TranscriptOrder,
    scope: &str,
    history: &[Value],
    blocks: &[MessageBlock],
    projection: Option<&RunProjection>,
    pending: PendingRequests,
    previous: &[Row],
) -> Vec<Row> {
    let ordered = order.update(scope, history, blocks);
    let conversation = transcript_view::present_with_attachments(
        &ordered,
        history,
        blocks,
        projection.map(|run| &run.phase),
        projection.map(|run| &run.connection),
        pending,
        Some(message_attachments::claims),
    );
    let previous: HashMap<_, _> = previous
        .iter()
        .filter_map(|row| match row {
            Row::Assistant {
                key, source, view, ..
            } => Some((key.as_str(), (source, view))),
            _ => None,
        })
        .collect();
    let mut rows = Vec::new();
    let mut reply_parts = HashMap::<String, Vec<_>>::new();
    for part in conversation.parts {
        match part {
            Part::Message {
                role: "user",
                key,
                reading_key,
                text,
                attachments,
                ..
            } => rows.push(Row::User {
                durable_key: reading_key.is_some(),
                key: reading_key.unwrap_or(key),
                text,
                attachments,
            }),
            Part::Message {
                key,
                reading_key,
                fork_entry_id,
                rating_entry_id: final_reply_entry_id,
                text,
                attachments,
                ..
            } => {
                let durable_key = reading_key.is_some();
                let key = reading_key.unwrap_or(key);
                let view = previous
                    .get(key.as_str())
                    .filter(|(source, _)| *source == &text)
                    .map_or_else(
                        || Rc::new(markdown::present(&text)),
                        |(_, view)| Rc::clone(view),
                    );
                let reply = match fork_entry_id {
                    Some(entry) => {
                        reply_parts.entry(entry).or_default().push(Rc::clone(&view));
                        final_reply_entry_id.and_then(|entry| {
                            let parts = reply_parts.remove(&entry)?;
                            Some(ReplyActions {
                                entry_id: Some(entry),
                                parts,
                            })
                        })
                    }
                    None => Some(ReplyActions {
                        entry_id: None,
                        parts: vec![Rc::clone(&view)],
                    }),
                };
                rows.push(Row::Assistant {
                    key,
                    durable_key,
                    source: text,
                    view,
                    attachments,
                    reply,
                });
            }
            Part::Failure { key, detail } => rows.push(Row::Failure { key, detail }),
            Part::Activity { key, items, .. } => rows.push(Row::Activity { key, items }),
        }
    }
    if let Some(run) =
        projection.filter(|run| run.phase == RunPhase::Settled(SettlementOutcome::Failed))
        && !pending.submitting
        && !pending.awaiting_reply
        && !rows
            .iter()
            .rev()
            .take_while(|row| !matches!(row, Row::User { .. }))
            .any(|row| matches!(row, Row::Failure { .. }))
    {
        rows.push(Row::Failure {
            key: "failure/settlement".into(),
            detail: run.settlement_error.clone().unwrap_or_default(),
        });
    }
    rows
}

fn tool_detail_arguments(
    arguments: &str,
    shell: bool,
    read: bool,
) -> (Option<String>, Option<String>) {
    let arguments = arguments.trim();
    if matches!(arguments, "" | "{}") {
        return (None, None);
    }
    let Ok(mut value) = serde_json::from_str::<Value>(arguments) else {
        return (None, Some(arguments.to_owned()));
    };
    let keys: &[&str] = if shell {
        &["command", "cmd", "script"]
    } else if read {
        &[
            "path",
            "filePath",
            "file_path",
            "file",
            "directory",
            "paths",
        ]
    } else {
        &[]
    };
    let primary = value.as_object_mut().and_then(|object| {
        let key = keys.iter().find(|&&key| {
            object
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
        })?;
        match object.remove(*key) {
            Some(Value::String(value)) => Some(value),
            _ => None,
        }
    });
    let other = (primary.is_none() || !value.as_object().is_some_and(|object| object.is_empty()))
        .then(|| serde_json::to_string_pretty(&value).unwrap_or_else(|_| arguments.to_owned()));
    (primary, other)
}

fn short(text: &str) -> String {
    let mut value: String = text.chars().take(24).collect();
    if text.chars().count() > 24 {
        value.push('…');
    }
    value
}
