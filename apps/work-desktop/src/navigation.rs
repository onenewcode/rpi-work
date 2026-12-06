//! Project and session lists and their device-local display preferences.

use std::{
    cell::Cell,
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
    time::Duration,
};

use gpui::{
    AnyElement, App, Bounds, ClickEvent, ClipboardItem, Context, Div, ElementId, FocusHandle,
    FontWeight, IntoElement, MouseButton, Pixels, Point, Render, ScrollHandle, SharedString, Size,
    Stateful, Task, Window, anchored, div, point, prelude::*, px, size,
};
use serde_json::{Value, json};
use work_core::api::SessionActivity;
use work_viewmodel::connection::normalize_address;

use super::{Overlay, Shell};
use crate::{
    data::SessionItem,
    icons::{icon, remote_node_icon},
    theme::Palette,
};

#[path = "navigation/display.rs"]
mod display;
pub(super) use display::{Layout, SessionOrder};

const TREE_INSET: f32 = 7.0;
const TREE_STEP: f32 = 16.0;
const PROJECT_SESSION_PREVIEW: usize = 5;
const PROJECT_PREVIEW_GAP: Pixels = px(8.0);
const PROJECT_PREVIEW_ROW_HEIGHT: Pixels = px(30.0);

pub(super) fn tree_inset(depth: usize) -> Pixels {
    px(TREE_INSET + TREE_STEP * depth as f32)
}

pub(super) struct Panel {
    pub(super) toggle: FocusHandle,
    pub(super) scope: FocusHandle,
    pub(super) first: FocusHandle,
    pub(super) last: FocusHandle,
    display_trigger: FocusHandle,
    display_menu: Option<display::Menu>,
    scroll: ScrollHandle,
    last_focus: Option<FocusHandle>,
    revealed: Rc<Cell<Option<(ElementId, usize, Pixels)>>>,
    open_projects: BTreeSet<String>,
    full_project_sessions: BTreeSet<String>,
    pub(super) selected_in_project: bool,
    pub(super) hovered_session_row: Option<(usize, bool)>,
    project_preview: Option<ProjectPreview>,
    project_preview_target: Option<String>,
    project_preview_timer: Option<Task<()>>,
}

struct ProjectPreview {
    id: String,
    row: Bounds<Pixels>,
}

impl ProjectPreview {
    fn bounds(&self, viewport: Size<Pixels>, has_path: bool, can_rename: bool) -> Bounds<Pixels> {
        let margin = px(8.0);
        let beside = self.row.right() + PROJECT_PREVIEW_GAP;
        let available = viewport.width - beside - margin;
        let extra_rows = f32::from(u8::from(has_path) + u8::from(can_rename));
        let height = px(10.0)
            + PROJECT_PREVIEW_ROW_HEIGHT * 2.0
            + (PROJECT_PREVIEW_ROW_HEIGHT + px(1.0)) * extra_rows;
        let (position, width) = if available >= px(186.0) {
            (point(beside, self.row.top()), px(286.0).min(available))
        } else {
            let y = if self.row.bottom() + height + margin <= viewport.height {
                self.row.bottom()
            } else {
                self.row.top() - height
            };
            (
                point(self.row.left(), y),
                px(286.0).min(viewport.width - margin * 2.0),
            )
        };
        Bounds {
            origin: point(
                position.x.min(viewport.width - width - margin).max(margin),
                position
                    .y
                    .min(viewport.height - height - margin)
                    .max(margin),
            ),
            size: size(width, height),
        }
    }
}

impl Panel {
    pub(super) fn new(cx: &mut Context<Shell>, initial_project: Option<&str>) -> Self {
        Self {
            toggle: cx.focus_handle(),
            scope: cx.focus_handle(),
            first: cx.focus_handle(),
            last: cx.focus_handle(),
            display_trigger: cx.focus_handle(),
            display_menu: None,
            scroll: ScrollHandle::new(),
            last_focus: None,
            revealed: Rc::default(),
            open_projects: initial_project.into_iter().map(str::to_owned).collect(),
            full_project_sessions: BTreeSet::new(),
            selected_in_project: false,
            hovered_session_row: None,
            project_preview: None,
            project_preview_target: None,
            project_preview_timer: None,
        }
    }

    pub(super) fn reopen(&mut self) {
        self.revealed.set(None);
        self.last_focus = None;
        self.hovered_session_row = None;
        self.clear_project_preview();
    }

    pub(super) fn clear_project_preview(&mut self) -> bool {
        self.project_preview_timer = None;
        self.project_preview_target = None;
        self.project_preview.take().is_some()
    }

    pub(super) fn tab(&self, backwards: bool, window: &mut Window, cx: &App) {
        let edge = if backwards { &self.first } else { &self.last };
        if edge.is_focused(window) || !self.scope.contains_focused(window, cx) {
            (if backwards { &self.last } else { &self.first }).focus(window);
        } else if backwards {
            window.focus_prev();
        } else {
            window.focus_next();
        }
    }
}

#[derive(Default)]
pub(super) struct Preferences {
    pub(super) layout: Layout,
    pub(super) order: SessionOrder,
    collapsed_sections: BTreeSet<String>,
    collapsed_nodes: BTreeSet<String>,
    pinned_projects: BTreeMap<String, BTreeSet<String>>,
    archived_projects: BTreeMap<String, BTreeSet<String>>,
}

impl Preferences {
    pub(super) fn load(value: &Value) -> Self {
        Self {
            layout: Layout::load(&value["layout"]),
            order: SessionOrder::load(&value["sessionOrder"]),
            collapsed_sections: serde_json::from_value(value["collapsedSections"].clone())
                .unwrap_or_default(),
            collapsed_nodes: serde_json::from_value(value["collapsedNodes"].clone())
                .unwrap_or_default(),
            pinned_projects: serde_json::from_value(value["pinnedProjects"].clone())
                .unwrap_or_default(),
            archived_projects: serde_json::from_value(value["archivedProjects"].clone())
                .unwrap_or_default(),
        }
    }

    pub(super) fn value(&self) -> Value {
        json!({
            "layout": self.layout.key(),
            "sessionOrder": self.order.key(),
            "collapsedSections": self.collapsed_sections,
            "collapsedNodes": self.collapsed_nodes,
            "pinnedProjects": self.pinned_projects,
            "archivedProjects": self.archived_projects,
        })
    }

    fn pinned(&self, node: &str, project: &str) -> bool {
        self.pinned_projects
            .get(node)
            .is_some_and(|ids| ids.contains(project))
    }

    pub(super) fn archived(&self, node: &str, project: &str) -> bool {
        self.archived_projects
            .get(node)
            .is_some_and(|ids| ids.contains(project))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectAction {
    NewConversation,
    ResourceConfiguration,
    Rename,
    Pin,
    OpenFolder,
    CopyPath,
    NodeInfo,
    Archive,
    Remove,
}

impl ProjectAction {
    fn appearance(
        self,
        pinned: bool,
        locale: super::settings::Locale,
    ) -> (&'static str, &'static str) {
        match self {
            Self::NewConversation => ("compose", locale.text("新建对话", "New Conversation")),
            Self::ResourceConfiguration => {
                ("blocks", locale.text("资源配置", "Resource Configuration"))
            }
            Self::Rename => ("pencil", locale.text("重命名项目", "Rename Project")),
            Self::Pin if pinned => ("pin", locale.text("取消置顶项目", "Unpin Project")),
            Self::Pin => ("pin", locale.text("置顶项目", "Pin Project")),
            Self::OpenFolder => (
                "folder",
                locale.text("打开项目文件夹", "Open Project Folder"),
            ),
            Self::CopyPath => ("copy", locale.text("复制项目路径", "Copy Project Path")),
            Self::NodeInfo => ("info", locale.text("节点信息", "Node Info")),
            Self::Archive => ("archive-box", locale.text("归档项目", "Archive Project")),
            Self::Remove => ("trash", locale.text("移除项目", "Remove Project")),
        }
    }
}

pub(super) struct ProjectMenu {
    index: usize,
    anchor: Point<Pixels>,
    trigger: FocusHandle,
    items: Vec<(ProjectAction, FocusHandle)>,
}

#[derive(Clone, Copy)]
enum Section {
    Projects,
    Pinned,
    Recent,
}

impl Section {
    fn key(self) -> &'static str {
        match self {
            Self::Projects => "projects",
            Self::Pinned => "pinned",
            Self::Recent => "recent",
        }
    }

    fn label(self, locale: super::settings::Locale) -> &'static str {
        match self {
            Self::Projects => locale.text("项目", "Projects"),
            Self::Pinned => locale.text("置顶", "Pinned"),
            Self::Recent => locale.text("最近", "Recent"),
        }
    }
}

fn toggle(values: &mut BTreeSet<String>, value: &str) {
    if !values.remove(value) {
        values.insert(value.to_owned());
    }
}

struct Tooltip {
    label: SharedString,
    palette: Palette,
}

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .bg(self.palette.bg)
            .border_1()
            .border_color(self.palette.line)
            .rounded(px(6.0))
            .shadow_md()
            .max_w(px(360.0))
            .px_2()
            .py_1()
            .text_size(px(12.0))
            .text_color(self.palette.text)
            .child(self.label.clone())
    }
}

impl Shell {
    pub(super) fn navigation_node_key(&self) -> String {
        if self.node.is_none() {
            return "fixture".into();
        }
        if self.snapshot.node == "rpi-work://local" {
            return "local".into();
        }
        if let Some(id) = &self.snapshot.node_id {
            return format!("node:{id}");
        }
        if let Ok(address) = normalize_address(&self.snapshot.node, false) {
            return format!("address:{address}");
        }
        // Older nodes may omit identity and be served under a URL prefix.
        // Keep those pins separate without persisting the raw endpoint.
        let mut hash = DefaultHasher::new();
        self.snapshot.node.hash(&mut hash);
        format!("endpoint:{:016x}", hash.finish())
    }

    pub(super) fn navigation_node_label(&self) -> String {
        if self.node.is_none() {
            self.snapshot.mode.clone()
        } else if self.snapshot.node == "rpi-work://local" {
            self.tr("此电脑", "This Computer").into()
        } else {
            normalize_address(&self.snapshot.node, false)
                .unwrap_or_else(|_| self.tr("已连接节点", "Connected Node").into())
        }
    }

    pub(super) fn navigation_node_icon(&self, size: f32) -> Div {
        let frame = div().size(px(size)).flex_none();
        match &self.node {
            None => frame.child(icon("workspace", size, self.palette.muted)),
            Some(node) if node.is_local() => frame.child(icon("laptop", size, self.palette.muted)),
            Some(_) => remote_node_icon(size, self.palette.muted, self.collaboration.remote_online),
        }
    }

    pub(super) fn navigation_node_status_tooltip(&self, label: &str) -> String {
        if self.node.as_ref().is_some_and(|node| !node.is_local()) {
            let status = self.remote_health_label(self.collaboration.remote_online);
            format!("{label} · {status}")
        } else {
            label.to_owned()
        }
    }

    pub(super) fn navigation_tooltip(
        &self,
        element: Stateful<Div>,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let label = label.into();
        let palette = self.palette;
        element.tooltip(move |_, cx: &mut App| {
            cx.new(|_| Tooltip {
                label: label.clone(),
                palette,
            })
            .into()
        })
    }

    pub(super) fn navigation_keyboard_enabled(&self) -> bool {
        self.changelog.is_none()
            && !self.runtime_dialog_open()
            && !self.settings.open
            && !self.workbench_search.open
            && !self.session_context.open
            && !self.project_form.open
            && self.project_form.removal.is_none()
            && !self.node_connection_dialog_open()
            && !self.session_management.open()
            && self.question.is_none()
            && self.comment.is_none()
    }

    pub(super) fn reveal_project_navigation(&mut self, project: usize) {
        self.navigation
            .open_projects
            .insert(self.snapshot.projects[project].id.clone());
        let node = self.navigation_node_key();
        let navigation = &mut self.preferences.navigation;
        let section = navigation
            .collapsed_sections
            .remove(Section::Projects.key());
        let group = navigation.collapsed_nodes.remove(&node);
        if section || group {
            self.save_device_preferences();
        }
    }

    fn navigation_heading(&self, section: Section, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let key = section.key();
        let open = !self.preferences.navigation.collapsed_sections.contains(key);
        let projects = matches!(section, Section::Projects);
        let merged = projects && self.preferences.navigation.layout == Layout::Merged;
        div()
            .flex()
            .items_center()
            .when(merged, |heading| {
                heading.child(
                    self.text(section.label(self.preferences.locale), 12.0, palette.muted)
                        .flex_1()
                        .pl(tree_inset(0)),
                )
            })
            .when(!merged, |heading| {
                heading.child(
                    self.navigation_control(self.button(key, ""), true)
                        .flex_1()
                        .justify_start()
                        .pl(tree_inset(0))
                        .gap_1()
                        .child(icon(
                            if open {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            12.0,
                            palette.muted,
                        ))
                        .child(self.text(
                            section.label(self.preferences.locale),
                            12.0,
                            palette.muted,
                        ))
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            toggle(&mut shell.preferences.navigation.collapsed_sections, key);
                            shell.project_menu = None;
                            shell.close_session_filter_menu();
                            shell.save_device_preferences();
                            cx.notify();
                        })),
                )
            })
            .when(projects, |heading| {
                heading.child(self.sidebar_display_button(cx))
            })
    }

    pub(super) fn navigation_lists(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let current_focus = window.focused(cx);
        let focus_changed = self.navigation.last_focus != current_focus;
        self.navigation.last_focus = current_focus.clone();
        let scroll = self.navigation.scroll.clone();
        let revealed = self.navigation.revealed.clone();
        let rows = self.navigation_rows(cx);
        let selected_project =
            self.project
                .filter(|_| self.session.is_none())
                .and_then(|project| {
                    let id = ElementId::from(("project-row", project));
                    rows.iter()
                        .position(|(row_id, _)| *row_id == id)
                        .map(|index| (id, index))
                });
        let mut focus_index = None;
        let children: Vec<_> = window.with_id("navigation-row-focus", |window| {
            rows.into_iter()
                .enumerate()
                .map(|(index, (id, row))| {
                    let focus = window.use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle());
                    let focus = focus.read(cx);
                    if focus_changed
                        && current_focus
                            .as_ref()
                            .is_some_and(|current| focus.contains(current, window))
                    {
                        focus_index = Some(index);
                    }
                    div()
                        .id(id)
                        .track_focus(focus)
                        .tab_index(0)
                        .tab_stop(false)
                        .flex_none()
                        .child(row)
                })
                .collect()
        });
        if let Some(index) = focus_index {
            scroll.scroll_to_item(index);
        }
        div()
            .on_children_prepainted({
                let scroll = scroll.clone();
                move |_, window, cx| {
                    let target = selected_project
                        .as_ref()
                        .map(|(id, index)| (id.clone(), *index, scroll.bounds().size.height));
                    let active_changed = revealed.take() != target;
                    revealed.set(target);
                    if let Some((_, index)) = selected_project
                        .as_ref()
                        .filter(|_| active_changed && focus_index.is_none())
                    {
                        let viewport = scroll.bounds();
                        let offset = scroll.offset().y;
                        if scroll.bounds_for_item(*index).is_some_and(|row| {
                            row.top() + offset < viewport.top()
                                || row.bottom() + offset > viewport.bottom()
                        }) {
                            scroll.scroll_to_item(*index);
                            window.defer(cx, |window, _| window.refresh());
                        }
                    }
                }
            })
            .id("navigation-scroll")
            .on_scroll_wheel(cx.listener(|shell, _, window, cx| {
                let display = shell.dismiss_sidebar_display(window);
                let project_menu = shell.dismiss_project_menu(window);
                let session_menu = shell.dismiss_session_menu(window);
                let hovered = shell.navigation.hovered_session_row.take().is_some();
                if shell.navigation.clear_project_preview()
                    || display
                    || project_menu
                    || session_menu
                    || hovered
                {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|shell, _, _, cx| {
                    let filter = shell.close_session_filter_menu();
                    if shell.navigation.clear_project_preview() || filter {
                        cx.notify();
                    }
                }),
            )
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .pt(px(12.0))
            .pb_1()
            .children(children)
    }

    fn navigation_rows(&self, cx: &Context<Self>) -> Vec<(ElementId, AnyElement)> {
        let node = self.navigation_node_key();
        let navigation = &self.preferences.navigation;
        let collapsed = |section: Section| navigation.collapsed_sections.contains(section.key());
        let node_open = !navigation.collapsed_nodes.contains(&node);
        let show_projects = navigation.layout != Layout::Merged && !collapsed(Section::Projects);
        let tree_open = show_projects && (navigation.layout == Layout::Projects || node_open);
        let mut projects = Vec::new();
        if show_projects {
            projects.extend(
                self.snapshot
                    .registered_projects()
                    .filter(|(_, project)| !navigation.archived(&node, &project.id)),
            );
            if tree_open {
                projects.sort_by_key(|(_, project)| !navigation.pinned(&node, &project.id));
            }
        }
        let filter = self.session_filter.filter();
        let mut sessions: Vec<_> = self
            .snapshot
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, session)| {
                session.visible()
                    && !navigation.archived(&node, &session.project_id)
                    && filter.matches(session.activity)
            })
            .collect();
        sessions.sort_by_key(|(_, session)| Reverse(navigation.order.timestamp(session)));
        let mut by_project = BTreeMap::<&str, Vec<_>>::new();
        if tree_open {
            by_project.extend(
                projects
                    .iter()
                    .filter(|(_, project)| self.navigation.open_projects.contains(&project.id))
                    .map(|(_, project)| (project.id.as_str(), Vec::new())),
            );
        }
        if !by_project.is_empty() {
            for &(index, session) in &sessions {
                if let Some(group) = by_project.get_mut(session.project_id.as_str()) {
                    group.push((index, session));
                }
            }
        }
        let current = self.session;
        let project_selection = current.and_then(|index| {
            let session = self.snapshot.sessions.get(index)?;
            let section = if session.pinned {
                Section::Pinned
            } else {
                Section::Recent
            };
            ((self.navigation.selected_in_project || collapsed(section))
                && by_project.contains_key(session.project_id.as_str()))
            .then_some(index)
        });
        let shortcut_selection = current.filter(|_| project_selection.is_none());
        let (pinned, recent): (Vec<_>, Vec<_>) = sessions
            .into_iter()
            .partition(|(_, session)| session.pinned);
        let palette = self.palette;
        let mut rows = vec![(
            "projects-heading".into(),
            self.navigation_heading(Section::Projects, cx)
                .into_any_element(),
        )];
        if show_projects {
            if navigation.layout == Layout::Nodes && (self.node.is_some() || !projects.is_empty()) {
                let label = self.navigation_node_label();
                let button = self
                    .navigation_tooltip(
                        self.navigation_control(self.button("project-node", ""), true)
                            .flex_1()
                            .min_w_0()
                            .justify_start()
                            .gap_1()
                            .pl(tree_inset(1))
                            .child(
                                icon(
                                    if node_open {
                                        "chevron-down"
                                    } else {
                                        "chevron-right"
                                    },
                                    12.0,
                                    palette.muted,
                                )
                                .flex_none(),
                            )
                            .child(self.navigation_node_icon(13.0))
                            .child(
                                self.text(label.clone(), 12.0, palette.text)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                            .child(
                                self.text(projects.len().to_string(), 11.0, palette.muted)
                                    .flex_none(),
                            ),
                        self.navigation_node_status_tooltip(&label),
                    )
                    .on_click(cx.listener(|shell, _, _, cx| {
                        let node = shell.navigation_node_key();
                        toggle(&mut shell.preferences.navigation.collapsed_nodes, &node);
                        shell.project_menu = None;
                        shell.close_session_filter_menu();
                        shell.save_device_preferences();
                        cx.notify();
                    }));
                let row =
                    div()
                        .flex()
                        .items_center()
                        .child(button)
                        .when(self.node.is_some(), |row| {
                            let available = !self.local_node_unavailable();
                            row.child(
                                self.navigation_tooltip(
                                    self.navigation_control(
                                        self.icon_button("node-add-project", "plus", 28.0),
                                        available,
                                    )
                                    .flex_none(),
                                    self.tr("在此节点添加项目", "Add Project to This Node"),
                                )
                                .when(available, |button| {
                                    button.on_click(cx.listener(|shell, _, window, cx| {
                                        shell.open_project_form_on_current_node(window, cx);
                                    }))
                                })
                                .when(!available, |button| button.opacity(0.5).cursor_default()),
                            )
                        });
                rows.push(("node-heading".into(), row.into_any_element()));
            }
            if tree_open {
                let depth = if navigation.layout == Layout::Projects {
                    1
                } else {
                    2
                };
                for (index, project) in projects {
                    let sessions = by_project.get(project.id.as_str());
                    rows.push((
                        ("project-row", index).into(),
                        self.project_navigation_row(index, &node, depth, sessions.is_some(), cx)
                            .into_any_element(),
                    ));
                    if let Some(sessions) = sessions {
                        self.project_session_rows(
                            &mut rows,
                            index,
                            sessions,
                            depth + 1,
                            project_selection,
                            cx,
                        );
                    }
                }
            }
        }
        for (section, sessions) in [(Section::Pinned, &pinned), (Section::Recent, &recent)] {
            if matches!(section, Section::Pinned) && sessions.is_empty() {
                continue;
            }
            rows.push((
                section.key().into(),
                self.navigation_heading(section, cx)
                    .mt_2()
                    .into_any_element(),
            ));
            if matches!(section, Section::Recent) {
                if let Some(notice) =
                    self.session_filter_notice(!pinned.is_empty() || !recent.is_empty())
                {
                    rows.push(("filter-notice".into(), notice.into_any_element()));
                }
                if !collapsed(section)
                    && recent.is_empty()
                    && filter == super::session_filter::Filter::All
                {
                    rows.push((
                        "empty-recent".into(),
                        self.text(
                            self.tr("暂无最近会话", "No recent conversations"),
                            12.0,
                            palette.muted,
                        )
                        .pl(tree_inset(1))
                        .py_1()
                        .into_any_element(),
                    ));
                }
            }
            if !collapsed(section) {
                rows.extend(sessions.iter().map(|&(index, session)| {
                    (
                        ("session-row", index).into(),
                        self.session_row(
                            index,
                            session,
                            1,
                            false,
                            shortcut_selection == Some(index),
                            cx,
                        )
                        .into_any_element(),
                    )
                }));
            }
        }
        rows
    }

    fn project_session_rows(
        &self,
        rows: &mut Vec<(ElementId, AnyElement)>,
        project: usize,
        sessions: &[(usize, &SessionItem)],
        depth: usize,
        selected: Option<usize>,
        cx: &Context<Self>,
    ) {
        if sessions.is_empty() {
            let label = if self.session_filter.filter() == super::session_filter::Filter::All {
                self.tr("暂无会话", "No conversations yet")
            } else {
                self.tr(
                    "没有符合筛选条件的会话",
                    "No conversations match the filter",
                )
            };
            rows.push((
                ("empty-project-sessions", project).into(),
                self.text(label, 12.0, self.palette.muted)
                    .pl(tree_inset(depth + 1))
                    .py_1()
                    .into_any_element(),
            ));
            return;
        }

        let id = &self.snapshot.projects[project].id;
        let show_all = self.navigation.full_project_sessions.contains(id);
        let mut hidden = 0;
        for (position, &(index, session)) in sessions.iter().enumerate() {
            let visible = position < PROJECT_SESSION_PREVIEW || selected == Some(index);
            hidden += usize::from(!visible);
            if visible || show_all {
                rows.push((
                    ("project-session-row", index).into(),
                    self.session_row(index, session, depth, true, selected == Some(index), cx)
                        .into_any_element(),
                ));
            }
        }
        if hidden > 0 {
            let label = if show_all {
                self.tr("收起会话", "Show Fewer Conversations").into()
            } else {
                format!("显示更多（{hidden}）")
            };
            rows.push((
                ("project-sessions-more", project).into(),
                self.navigation_control(self.button(("show-more-sessions", project), ""), true)
                    .w_full()
                    .justify_start()
                    .pl(tree_inset(depth))
                    .gap_1()
                    .child(icon(
                        if show_all {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        12.0,
                        self.palette.muted,
                    ))
                    .child(self.text(label, 12.0, self.palette.muted))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        let id = &shell.snapshot.projects[project].id;
                        toggle(&mut shell.navigation.full_project_sessions, id);
                        cx.notify();
                    }))
                    .into_any_element(),
            ));
        }
    }

    pub(super) fn navigation_control(&self, button: Stateful<Div>, enabled: bool) -> Stateful<Div> {
        let palette = self.palette;
        button
            .tab_index(0)
            .tab_stop(enabled && self.navigation_keyboard_enabled())
            .focus(|button| button.bg(palette.hover).border_color(palette.muted))
            .border_1()
            .border_color(gpui::transparent_black())
    }

    fn project_navigation_row(
        &self,
        index: usize,
        node: &str,
        depth: usize,
        opened: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette;
        let project = &self.snapshot.projects[index];
        let navigation = &self.preferences.navigation;
        let pinned = navigation.pinned(node, &project.id);
        let menu_open = self
            .project_menu
            .as_ref()
            .is_some_and(|menu| menu.index == index);
        let row_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let project_id = project.id.clone();
        let row = self
            .navigation_control(self.button(("project", index), ""), true)
            .flex_1()
            .min_w_0()
            .pl(tree_inset(depth))
            .justify_start()
            .gap_1()
            .h(px(30.0))
            .when(
                self.session.is_none() && self.project == Some(index),
                |row| row.bg(palette.subtle).border_color(palette.line),
            )
            .child(icon(
                if opened {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                12.0,
                palette.muted,
            ))
            .child(icon("folder", 14.0, palette.muted))
            .child(
                self.text(project.name.clone(), 13.0, palette.text)
                    .font_weight(FontWeight::MEDIUM)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .when(pinned, |row| row.child(icon("pin", 12.0, palette.muted)))
            .when(navigation.layout == Layout::Projects, |row| {
                row.child(self.navigation_node_icon(12.0))
            });
        div()
            .on_children_prepainted({
                let row_bounds = row_bounds.clone();
                move |children, _, _| {
                    if let Some((first, last)) = children.first().zip(children.last()) {
                        row_bounds.set(Some(first.union(last)));
                    }
                }
            })
            .id(("project-controls", index))
            .flex()
            .items_center()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |shell, event: &gpui::MouseDownEvent, window, cx| {
                    shell.open_project_menu(index, event.position, window, cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                row.on_hover(cx.listener(move |shell, hovered: &bool, _, cx| {
                    if *hovered {
                        if let Some(row) = row_bounds.get() {
                            shell.schedule_project_preview(project_id.clone(), row, cx);
                        }
                    } else if shell.navigation.project_preview_target.as_ref() == Some(&project_id)
                    {
                        shell.navigation.project_preview_timer = None;
                        shell.navigation.project_preview_target = None;
                    }
                }))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    let id = &shell.snapshot.projects[index].id;
                    toggle(&mut shell.navigation.open_projects, id);
                    shell.project_menu = None;
                    cx.notify();
                })),
            )
            .child(
                self.navigation_tooltip(
                    self.navigation_control(self.button(("project-compose", index), ""), true)
                        .w(px(24.0))
                        .h(px(30.0))
                        .px_0()
                        .child(icon("plus", 13.0, palette.muted)),
                    format!("在 {} 中新建对话", project.name),
                )
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.create_project_session(index, super::SessionCreation::New, window, cx)
                })),
            )
            .child(
                self.navigation_tooltip(
                    self.navigation_control(self.button(("project-menu", index), ""), true)
                        .w(px(24.0))
                        .h(px(30.0))
                        .px_0()
                        .when(menu_open, |button| button.bg(palette.hover))
                        .child(icon("ellipsis", 14.0, palette.muted)),
                    format!("{} 项目操作", project.name),
                )
                .on_click(cx.listener(
                    move |shell, event: &ClickEvent, window, cx| {
                        if menu_open {
                            shell.dismiss_project_menu(window);
                            cx.notify();
                        } else {
                            shell.open_project_menu(index, event.position(), window, cx);
                        }
                    },
                )),
            )
    }

    fn schedule_project_preview(
        &mut self,
        id: String,
        row: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.project_menu.is_some() || !self.navigation_keyboard_enabled() {
            return;
        }
        self.navigation.project_preview_timer = None;
        self.navigation.project_preview_target = Some(id.clone());
        if self
            .navigation
            .project_preview
            .as_ref()
            .is_some_and(|preview| preview.id == id)
        {
            return;
        }
        if self.navigation.project_preview.take().is_some() {
            cx.notify();
        }
        let timer = cx.background_executor().timer(Duration::from_millis(350));
        self.navigation.project_preview_timer = Some(cx.spawn(async move |shell, cx| {
            timer.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.navigation.project_preview = Some(ProjectPreview { id, row });
                cx.notify();
            });
        }));
    }

    pub(super) fn project_preview_overlay(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        if !self.navigation_keyboard_enabled() {
            return None;
        }
        let preview = self.navigation.project_preview.as_ref()?;
        let (index, project) = self
            .snapshot
            .registered_projects()
            .find(|(_, project)| project.id == preview.id)?;
        let palette = self.palette;
        let pinned = self
            .preferences
            .navigation
            .pinned(&self.navigation_node_key(), &project.id);
        let (pin_icon, pin_label) = ProjectAction::Pin.appearance(pinned, self.preferences.locale);
        let mut total = 0;
        let mut active = 0;
        for (index, session) in self.snapshot.sessions.iter().enumerate() {
            if session.project_id == project.id && session.visible() {
                total += 1;
                let activity = self.live_session_activity(index).or(session.activity);
                active += usize::from(matches!(
                    activity,
                    Some(SessionActivity::Running | SessionActivity::AwaitingApproval)
                ));
            }
        }
        let bounds = preview.bounds(
            window.viewport_size(),
            !project.path.is_empty(),
            self.node.is_some(),
        );
        let line = |shape, label: String| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(PROJECT_PREVIEW_ROW_HEIGHT)
                .px_2()
                .child(icon(shape, 14.0, palette.muted).flex_none())
                .child(
                    self.text(label, 13.0, palette.text)
                        .min_w_0()
                        .line_clamp(1)
                        .truncate(),
                )
        };
        let panel = div()
            .id("project-hover-preview")
            .absolute()
            .left(bounds.left())
            .top(bounds.top())
            .flex()
            .flex_col()
            .w(bounds.size.width)
            .h(bounds.size.height)
            .p(px(4.0))
            .bg(palette.bg)
            .border_1()
            .border_color(palette.line)
            .rounded(px(10.0))
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|shell, _, _, cx| {
                if shell.navigation.clear_project_preview() {
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        line("folder", project.name.clone())
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .child(
                        self.navigation_tooltip(
                            self.icon_button("preview-pin", pin_icon, 28.0)
                                .when(pinned, |button| button.bg(palette.subtle))
                                .on_click(cx.listener(move |shell, _, window, cx| {
                                    shell.navigation.clear_project_preview();
                                    shell.run_project_action(index, ProjectAction::Pin, window, cx);
                                })),
                            pin_label,
                        ),
                    ),
            )
            .child(line(
                "message-circle",
                format!("{total} 个会话 · {active} 个活跃"),
            ))
            .when(!project.path.is_empty(), |panel| {
                panel.child(
                    div()
                        .border_t_1()
                        .border_color(palette.line)
                        .child(line("folder", project.path.clone())),
                )
            })
            .when(self.node.is_some(), |panel| {
                panel.child(
                    self.button("preview-rename", "")
                        .h(PROJECT_PREVIEW_ROW_HEIGHT + px(1.0))
                        .border_t_1()
                        .border_color(palette.line)
                        .justify_start()
                        .px_0()
                        .child(line(
                            "pencil",
                            self.tr("重命名项目", "Rename Project").into(),
                        ))
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            shell.navigation.clear_project_preview();
                            shell.run_project_action(index, ProjectAction::Rename, window, cx);
                        })),
                )
            });
        let mut row = preview.row;
        row.size.width += PROJECT_PREVIEW_GAP;
        Some(
            div()
                .id("project-preview-pointer-area")
                .absolute()
                .inset_0()
                .on_mouse_move(cx.listener(move |shell, _, window, cx| {
                    let position = window.mouse_position();
                    if !row.contains(&position)
                        && !bounds.contains(&position)
                        && shell.navigation.clear_project_preview()
                    {
                        cx.notify();
                    }
                }))
                .child(panel),
        )
    }

    fn open_project_menu(
        &mut self,
        index: usize,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_session_menu(window);
        self.navigation.clear_project_preview();
        let project = &self.snapshot.projects[index];
        let local = self.node.as_ref().is_some_and(|node| node.is_local());
        let path = std::path::Path::new(&project.path);
        let items: Vec<_> = [
            (ProjectAction::NewConversation, true),
            (ProjectAction::ResourceConfiguration, self.node.is_some()),
            (ProjectAction::Rename, self.node.is_some()),
            (ProjectAction::Pin, true),
            (ProjectAction::OpenFolder, local && path.is_absolute()),
            (ProjectAction::CopyPath, !project.path.is_empty()),
            (ProjectAction::NodeInfo, self.node.is_some()),
            (ProjectAction::Archive, self.node.is_some()),
            (
                ProjectAction::Remove,
                self.node.is_some() && !self.local_node_unavailable(),
            ),
        ]
        .into_iter()
        .filter(|&(_, enabled)| enabled)
        .map(|(action, _)| (action, cx.focus_handle()))
        .collect();
        self.close_session_filter_menu();
        let trigger = window
            .focused(cx)
            .filter(|focus| self.navigation.scope.contains(focus, window))
            .unwrap_or_else(|| self.navigation.first.clone());
        items[0].1.focus(window);
        self.project_menu = Some(ProjectMenu {
            index,
            anchor,
            trigger,
            items,
        });
        cx.notify();
    }

    pub(super) fn project_menu_overlay(&self, cx: &Context<Self>) -> Option<gpui::Anchored> {
        let menu = self.project_menu.as_ref()?;
        let project = self.snapshot.projects.get(menu.index)?;
        let palette = self.palette;
        let pinned = self
            .preferences
            .navigation
            .pinned(&self.navigation_node_key(), &project.id);
        let index = menu.index;
        let popup = div()
            .id("project-context-menu")
            .flex()
            .flex_col()
            .w(px(236.0))
            .p_1()
            .bg(palette.bg)
            .border_1()
            .border_color(palette.line)
            .rounded(px(9.0))
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|shell, _, window, cx| {
                if shell.dismiss_project_menu(window) {
                    cx.notify();
                }
            }))
            .on_key_down(
                cx.listener(|shell, event: &gpui::KeyDownEvent, window, cx| {
                    let backwards = match event.keystroke.key.as_str() {
                        "up" => true,
                        "down" => false,
                        "tab" => event.keystroke.modifiers.shift,
                        "escape" => {
                            shell.dismiss_project_menu(window);
                            cx.notify();
                            cx.stop_propagation();
                            return;
                        }
                        _ => return,
                    };
                    if let Some(menu) = &shell.project_menu {
                        let current = menu
                            .items
                            .iter()
                            .position(|(_, focus)| focus.is_focused(window));
                        let len = menu.items.len();
                        let next = current.map_or(0, |i| {
                            if backwards {
                                (i + len - 1) % len
                            } else {
                                (i + 1) % len
                            }
                        });
                        menu.items[next].1.focus(window);
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                }),
            )
            .children(
                menu.items
                    .iter()
                    .enumerate()
                    .map(|(position, &(action, ref focus))| {
                        let (shape, label) = action.appearance(pinned, self.preferences.locale);
                        let color = if action == ProjectAction::Remove {
                            palette.danger
                        } else {
                            palette.text
                        };
                        div()
                            .flex()
                            .flex_col()
                            .when(action == ProjectAction::Archive, |row| {
                                row.child(div().h(px(1.0)).mx_1().my_1().bg(palette.line))
                            })
                            .child(
                                self.navigation_control(
                                    self.button(("project-action", position), ""),
                                    true,
                                )
                                .w_full()
                                .h(px(30.0))
                                .justify_start()
                                .gap_2()
                                .track_focus(focus)
                                .child(icon(
                                    shape,
                                    14.0,
                                    if action == ProjectAction::Remove {
                                        color
                                    } else {
                                        palette.muted
                                    },
                                ))
                                .child(self.text(label, 13.0, color))
                                .on_click(cx.listener(
                                    move |shell, _, window, cx| {
                                        shell.run_project_action(index, action, window, cx);
                                    },
                                )),
                            )
                    }),
            );
        Some(
            anchored()
                .position(menu.anchor)
                .offset(point(px(2.0), px(2.0)))
                .snap_to_window_with_margin(px(8.0))
                .child(popup),
        )
    }

    fn run_project_action(
        &mut self,
        index: usize,
        action: ProjectAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_project_menu(window);
        match action {
            ProjectAction::NewConversation => {
                self.create_project_session(index, super::SessionCreation::New, window, cx);
            }
            ProjectAction::ResourceConfiguration => {
                self.open_project_resource_configuration(index, window, cx);
            }
            ProjectAction::Rename => self.open_project_rename(index, window, cx),
            ProjectAction::Pin => {
                let node = self.navigation_node_key();
                let id = &self.snapshot.projects[index].id;
                toggle(
                    self.preferences
                        .navigation
                        .pinned_projects
                        .entry(node)
                        .or_default(),
                    id,
                );
                self.save_device_preferences();
            }
            ProjectAction::OpenFolder => {
                if self.node.as_ref().is_some_and(|node| node.is_local()) {
                    let path = std::path::Path::new(&self.snapshot.projects[index].path);
                    if path.is_absolute() {
                        cx.open_with_system(path);
                    }
                }
            }
            ProjectAction::CopyPath => cx.write_to_clipboard(ClipboardItem::new_string(
                self.snapshot.projects[index].path.clone(),
            )),
            ProjectAction::NodeInfo => {
                if self.overlay == Some(Overlay::Navigation) {
                    self.dismiss_drawer(window);
                }
                self.open_collaboration_settings(window, cx);
            }
            ProjectAction::Archive => {
                self.set_project_archived(index, true, cx);
                self.navigation.first.focus(window);
            }
            ProjectAction::Remove => self.confirm_project_removal(index, window, cx),
        }
        cx.notify();
    }

    fn set_project_archived(&mut self, index: usize, archived: bool, cx: &mut Context<Self>) {
        let node = self.navigation_node_key();
        let id = &self.snapshot.projects[index].id;
        let projects = self
            .preferences
            .navigation
            .archived_projects
            .entry(node)
            .or_default();
        if archived {
            projects.insert(id.clone());
        } else {
            projects.remove(id);
        }
        self.save_device_preferences();
        cx.notify();
    }

    pub(super) fn archived_project_rows(&self, cx: &Context<Self>) -> Option<Div> {
        let node = self.navigation_node_key();
        let palette = self.palette;
        let mut projects = self
            .snapshot
            .registered_projects()
            .filter(|(_, project)| self.preferences.navigation.archived(&node, &project.id))
            .peekable();
        projects.peek()?;
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(self.text(
                    self.tr("已归档项目（本设备）", "Archived Projects (This Device)"),
                    13.0,
                    palette.muted,
                ))
                .children(projects.map(|(index, project)| {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .py_1()
                        .border_t_1()
                        .border_color(palette.line)
                        .child(icon("folder", 14.0, palette.muted))
                        .child(
                            self.text(project.name.clone(), 14.0, palette.text)
                                .flex_1()
                                .min_w_0()
                                .truncate(),
                        )
                        .child(
                            self.button(
                                ("restore-project", index),
                                self.tr("恢复项目", "Restore Project"),
                            )
                            .tab_index(0)
                            .focus(|button| button.bg(palette.hover))
                            .on_click(cx.listener(
                                move |shell, _, window, cx| {
                                    shell.focus_composer(window);
                                    shell.set_project_archived(index, false, cx);
                                },
                            )),
                        )
                })),
        )
    }

    pub(super) fn conversation_welcome(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let keyboard = self.navigation_keyboard_enabled() && self.overlay.is_none();
        let draft_key = self.draft_key();
        let project = self
            .project
            .and_then(|index| self.snapshot.projects.get(index));
        let choose_project = self.session.is_none() && project.is_some();
        let suggestions = [
            (
                "folder",
                self.tr("梳理项目结构", "Explore Project Structure"),
                self.tr("梳理项目结构，列出主要入口和模块边界。", "Explore the project structure and list the main entry points and module boundaries."),
            ),
            (
                "git-branch",
                self.tr("审阅当前变更", "Review Current Changes"),
                self.tr("审阅当前工作区变更，指出可能的回归。", "Review the current workspace changes and identify possible regressions."),
            ),
            (
                "list-checks",
                self.tr("检查测试覆盖", "Check Test Coverage"),
                self.tr("找出当前功能缺少的测试覆盖。", "Identify gaps in test coverage for the current functionality."),
            ),
        ];
        div()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .gap_3()
            .px_4()
            .pb_3()
            .child(
                self.text(
                    self.tr("开始一段新对话", "Start a conversation"),
                    22.0,
                    palette.text,
                )
                .text_center()
                .font_weight(FontWeight::SEMIBOLD),
            )
            .when_some(project, |welcome, project| {
                let name = self
                    .text(project.name.clone(), 13.0, palette.muted)
                    .min_w_0()
                    .line_clamp(1)
                    .truncate();
                if choose_project {
                    welcome.child(
                        self.button("welcome-project-picker", "")
                            .max_w(px(262.0))
                            .gap_2()
                            .tab_index(0)
                            .tab_stop(keyboard)
                            .focus(|button| button.bg(palette.hover))
                            .child(icon("folder", 14.0, palette.muted).flex_none())
                            .child(name)
                            .child(icon("chevron-down", 13.0, palette.muted).flex_none())
                            .on_click(cx.listener(|shell, _, _, cx| {
                                shell.welcome_project_picker = !shell.welcome_project_picker;
                                cx.notify();
                            })),
                    )
                } else {
                    welcome.child(
                        div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .max_w_full()
                            .gap_2()
                            .child(icon("folder", 14.0, palette.muted).flex_none())
                            .child(name),
                    )
                }
            })
            .when(choose_project && self.welcome_project_picker, |welcome| {
                welcome.child(
                    div()
                        .id("welcome-projects")
                        .w(px(260.0))
                        .max_h(px(140.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .p_1()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(palette.line)
                        .children(self.snapshot.registered_projects().map(
                            |(candidate, project)| {
                                self.button(("welcome-project", candidate), "")
                                    .justify_start()
                                    .gap_2()
                                    .tab_index(0)
                                    .tab_stop(keyboard)
                                    .when(Some(candidate) == self.project, |row| {
                                        row.bg(palette.hover)
                                    })
                                    .focus(|row| row.bg(palette.hover))
                                    .child(icon("folder", 13.0, palette.muted))
                                    .child(
                                        self.text(project.name.clone(), 13.0, palette.text)
                                            .min_w(px(0.0))
                                            .truncate(),
                                    )
                                    .on_click(cx.listener(move |shell, _, window, cx| {
                                        shell.open_project_welcome(candidate, window, cx)
                                    }))
                            },
                        )),
                )
            })
            .when(project.is_some(), |welcome| {
                welcome.child(div().flex().flex_wrap().justify_center().gap_2().children(
                    suggestions.into_iter().map(|(shape, label, text)| {
                        self.button(label, "")
                            .h(px(32.0))
                            .gap_2()
                            .border_1()
                            .border_color(palette.line)
                            .tab_index(0)
                            .tab_stop(keyboard)
                            .focus(|button| button.bg(palette.hover))
                            .child(icon(shape, 14.0, palette.muted))
                            .child(self.text(label, 13.0, palette.text))
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                if shell.draft_key() != draft_key
                                    || !shell.conversation_is_empty()
                                    || shell.composer_is_marked()
                                {
                                    return;
                                }
                                let input = &mut shell.drafts.entry(draft_key).or_default().input;
                                let end = input.text.len();
                                if end == 0 {
                                    input.replace_completion(end..end, text);
                                } else {
                                    input.replace_completion(end..end, &format!("\n\n{text}"));
                                }
                                shell.welcome_project_picker = false;
                                shell.focus_composer(window);
                                cx.notify();
                            }))
                    }),
                ))
            })
    }

    pub(super) fn dismiss_project_menu(&mut self, window: &mut Window) -> bool {
        let Some(menu) = self.project_menu.take() else {
            return false;
        };
        menu.trigger.focus(window);
        true
    }

    pub(super) fn create_project_session(
        &mut self,
        index: usize,
        source: super::SessionCreation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.creating_session.is_some() {
            if self.project == Some(index) && self.session.is_none() {
                self.focus_composer(window);
            }
            return;
        }
        if self
            .creation_readback
            .as_ref()
            .is_some_and(|(project, _)| *project != index)
        {
            return;
        }
        self.close_resource_catalog();
        self.dismiss_drawer(window);
        self.open_project_welcome(index, window, cx);
        self.create_session(source, cx);
    }

    pub(super) fn open_project_welcome(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        self.close_session_filter_menu();
        let id = self.snapshot.projects[index].id.clone();
        self.navigation.open_projects.insert(id);
        self.select_project(index, cx);
        if self.overlay == Some(Overlay::Navigation) {
            self.overlay = None;
        }
        self.focus_composer(window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_preferences_round_trip_with_node_scoped_projects() {
        let previous = Preferences::load(&Value::Null);
        assert_eq!(previous.layout, Layout::Nodes);
        assert_eq!(previous.order, SessionOrder::Updated);
        assert!(previous.collapsed_sections.is_empty());
        assert!(!previous.archived("node:desktop", "work"));
        let stored = json!({
            "layout": "flat",
            "collapsedSections": ["recent"],
            "collapsedNodes": ["node:desktop"],
            "pinnedProjects": {"node:desktop": ["work"]},
            "archivedProjects": {"node:remote": ["work"]},
        });
        let navigation = Preferences::load(&stored);
        assert_eq!(navigation.layout, Layout::Projects);
        assert!(navigation.pinned("node:desktop", "work"));
        assert!(!navigation.pinned("node:remote", "work"));
        assert!(!navigation.archived("node:desktop", "work"));
        assert!(navigation.archived("node:remote", "work"));
        assert_eq!(navigation.value()["sessionOrder"], "updated");
        let mut legacy = navigation.value();
        legacy.as_object_mut().unwrap().remove("sessionOrder");
        assert_eq!(legacy, stored);

        let merged = Preferences::load(&json!({"layout": "merged", "sessionOrder": "created"}));
        assert_eq!(merged.layout, Layout::Merged);
        assert_eq!(merged.order, SessionOrder::Created);
        assert_eq!(merged.value()["layout"], "merged");
        assert_eq!(merged.value()["sessionOrder"], "created");
    }
}
