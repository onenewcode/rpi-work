//! Project directory, source editors and change views.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, ClipboardItem, Context, Div, ElementId, FontWeight,
    HighlightStyle, IntoElement, Pixels, ScrollHandle, SharedString, StyledText, Task, Window, div,
    prelude::*, px, relative,
};
use work_client::{ClientError, Diff, FileContent, FileListing, GitStatus, WorkspaceClient};
use work_core::api::ChangedFile;
use work_viewmodel::diff_view::LineCounts;
use work_viewmodel::{diff_view, file_view};

use super::rich_text::ReadingScroll;
use super::{Overlay, Shell, Sidebar};
use crate::icons::icon;

#[path = "file_preview.rs"]
mod file_preview;
#[path = "file_tree.rs"]
mod file_tree;
#[path = "source_editor.rs"]
mod source_editor;
use source_editor::DocumentId;

pub(super) const SPLIT_VIEW_WIDTH: f32 = 570.0;
const DEFAULT_FILE_TREE_WIDTH: f32 = 152.0;
const MIN_FILE_TREE_WIDTH: f32 = 120.0;
const MIN_SOURCE_PANE_WIDTH: f32 = 240.0;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    Files,
    Changes,
    Git,
    Browser(u64),
}

impl Tab {
    pub(super) fn browser_id(self) -> Option<u64> {
        if let Self::Browser(id) = self {
            return Some(id);
        }
        None
    }

    fn root(self) -> Option<Route> {
        match self {
            Self::Files | Self::Git | Self::Browser(_) => None,
            Self::Changes => Some(Route::Changes),
        }
    }
}

#[derive(Clone)]
pub(crate) enum Route {
    Directory {
        path: String,
        cursor: Option<String>,
    },
    Source(String),
    Changes,
    Diff {
        path: String,
        staged: bool,
    },
}

impl Route {
    pub(crate) async fn read(
        self,
        client: &WorkspaceClient,
        id: &str,
    ) -> Result<Contents, ClientError> {
        match self {
            Self::Directory { path, cursor } => client
                .files_page(id, &path, cursor.as_deref())
                .await
                .map(Contents::Directory),
            Self::Source(path) => {
                if file_preview::image_format(&path).is_some() {
                    let image = client.image(id, &path).await?;
                    let preview = tokio::task::spawn_blocking(move || {
                        file_preview::ImagePreview::decode(image.bytes)
                    })
                    .await
                    .map_err(|error| ClientError::Protocol(error.to_string()))?;
                    return Ok(Contents::Image(preview));
                }
                let source = client.file(id, &path).await?;
                if source.path != path {
                    return Err(ClientError::Protocol(
                        "file path does not match request".into(),
                    ));
                }
                Ok(Contents::Source(source))
            }
            Self::Changes => client.git_status(id).await.map(Contents::Changes),
            Self::Diff { path, staged } => {
                let diff = client.diff(id, &path, staged).await?;
                if diff.path != path || diff.staged.is_some_and(|returned| returned != staged) {
                    return Err(ClientError::Protocol("diff does not match request".into()));
                }
                Ok(Contents::Diff(diff))
            }
        }
    }
}

pub(crate) enum Contents {
    Directory(FileListing),
    Source(FileContent),
    Image(file_preview::ImagePreview),
    Changes(GitStatus),
    Diff(Diff),
}

pub(crate) async fn read_line_counts(
    client: &WorkspaceClient,
    project: &str,
    files: Vec<ChangedFile>,
    output: tokio::sync::mpsc::Sender<(String, LineCounts)>,
) {
    let mut remaining = files.into_iter();
    let mut pending = tokio::task::JoinSet::new();
    loop {
        // Keep the preview responsive without sending a request for every file at once.
        for file in remaining.by_ref().take(3 - pending.len()) {
            let client = client.clone();
            let project = project.to_owned();
            pending.spawn(async move {
                let mut counts = LineCounts::default();
                for staged in [true, false]
                    .into_iter()
                    .filter(|scope| if *scope { file.staged } else { file.unstaged })
                {
                    let route = Route::Diff {
                        path: file.path.clone(),
                        staged,
                    };
                    let Ok(Contents::Diff(diff)) = work_viewmodel::config_requests::bounded(
                        "读取 Git 增删统计",
                        route.read(&client, &project),
                    )
                    .await
                    else {
                        return None;
                    };
                    counts = counts + diff_view::present(&diff.patch, &diff.path).line_counts()?;
                }
                (file.staged || file.unstaged).then_some((file.path, counts))
            });
        }
        match pending.join_next().await {
            Some(Ok(Some(counts))) => {
                if output.send(counts).await.is_err() {
                    break;
                }
            }
            Some(_) => {}
            None => break,
        }
    }
}

struct Pending {
    _display: Task<()>,
    request: tokio::task::AbortHandle,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.request.abort();
    }
}

#[derive(Default)]
struct SourceTabs {
    paths: Vec<String>,
    active: Option<String>,
    scroll: ScrollHandle,
    revealed: Rc<Cell<Option<(usize, Pixels)>>>,
}

impl SourceTabs {
    fn labels(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        let mut counts = HashMap::new();
        for path in &self.paths {
            let (_, name) = split_source_path(path);
            *counts.entry(name).or_insert(0) += 1;
        }
        self.paths.iter().map(move |path| {
            let (parent, name) = split_source_path(path);
            (name, (counts[name] > 1).then_some(parent))
        })
    }
}

fn split_source_path(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or((".", path))
}

#[derive(Default)]
pub(super) struct Panel {
    pub(super) tab: Tab,
    route: Option<Route>,
    tree: file_tree::Tree,
    source_tabs: HashMap<String, SourceTabs>,
    documents: source_editor::Documents,
    show_source: HashSet<DocumentId>,
    preview: Option<file_preview::Preview>,
    open_error: Option<String>,
    sequence: u64,
    pub(super) source_line: Option<u32>,
    pending: Option<Pending>,
    result: Option<Result<Contents, String>>,
    changes: Option<GitStatus>,
    line_counts: HashMap<String, LineCounts>,
    counts_pending: Option<Pending>,
    review_check: Option<Pending>,
    review_error: Option<String>,
    diff_scroll: ScrollHandle,
}

impl Panel {
    pub(super) fn changes_empty(&self) -> Option<bool> {
        self.changes.as_ref().map(|status| status.files.is_empty())
    }

    pub(super) fn line_totals(&self) -> Option<LineCounts> {
        let files = &self.changes.as_ref()?.files;
        if files.is_empty() || files.len() != self.line_counts.len() {
            return None;
        }
        Some(
            self.line_counts
                .values()
                .copied()
                .fold(LineCounts::default(), |sum, counts| sum + counts),
        )
    }

    pub(super) fn cancel_review_check(&mut self) {
        self.review_check = None;
        self.review_error = None;
    }

    pub(super) fn set_review_notice(&mut self, message: impl Into<String>) {
        self.review_error = Some(message.into());
    }

    pub(super) fn clear_review_notice(&mut self) {
        self.review_error = None;
    }

    pub(super) fn checking_review(&self) -> bool {
        self.review_check.is_some()
    }
}

impl Shell {
    pub(super) fn project_keyboard_enabled(&self) -> bool {
        self.navigation_keyboard_enabled() && self.overlay != Some(Overlay::Navigation)
    }

    pub(super) fn reset_project_files(&mut self, cx: &mut Context<Self>) {
        self.update_git_plugin(cx);
        self.files.cancel_review_check();
        self.files.changes = None;
        self.files.line_counts.clear();
        self.files.counts_pending = None;
        let route = if self.files.tab == Tab::Files {
            self.prepare_file_tree(cx);
            self.project
                .and_then(|index| self.snapshot.projects.get(index))
                .and_then(|project| self.files.source_tabs.get(&project.id))
                .and_then(|tabs| {
                    tabs.revealed.set(None);
                    tabs.active.clone()
                })
                .map(Route::Source)
        } else {
            self.files.tab.root()
        };
        self.read_project(route, cx);
    }

    fn observe_line_counts(&mut self, cx: &mut Context<Self>) {
        self.files.line_counts.clear();
        self.files.counts_pending = None;
        let (Some(node), Some(project), Some(changes)) = (
            self.node.as_ref(),
            self.project,
            self.files.changes.as_ref(),
        ) else {
            return;
        };
        if !changes.is_repository || changes.files.is_empty() {
            return;
        }
        let (mut updates, request) = node.project_line_counts(
            self.snapshot.projects[project].id.clone(),
            changes.files.clone(),
        );
        let display = cx.spawn(async move |this, cx| {
            while let Some((path, counts)) = updates.recv().await {
                if this
                    .update(cx, |shell, cx| {
                        shell.files.line_counts.insert(path, counts);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        self.files.counts_pending = Some(Pending {
            _display: display,
            request,
        });
    }

    pub(super) fn git_line_counts(&self, counts: LineCounts) -> Div {
        div()
            .flex()
            .flex_none()
            .gap(px(6.0))
            .font_family("Menlo")
            .child(self.text(format!("+{}", counts.added), 11.0, self.palette.success))
            .child(self.text(format!("−{}", counts.removed), 11.0, self.palette.danger))
    }

    pub(super) fn open_tool_source(
        &mut self,
        project: &str,
        path: &str,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .project
            .and_then(|index| self.snapshot.projects.get(index))
            .is_some_and(|selected| !selected.removed && selected.id == project)
        {
            return;
        }
        self.reveal_inspector(window);
        self.show_project_tab(Tab::Files, cx);
        self.open_source(path, cx);
        self.files.source_line = line;
        if line.is_some()
            && let Some(document) = self.active_document_id()
        {
            self.files.show_source.insert(document);
        }
    }

    fn open_source(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(project) = self
            .project
            .and_then(|index| self.snapshot.projects.get(index))
        else {
            return;
        };
        let tabs = self
            .files
            .source_tabs
            .entry(project.id.clone())
            .or_default();
        tabs.revealed.set(None);
        if matches!(&self.files.route, Some(Route::Source(open)) if open == path) {
            cx.notify();
            return;
        }
        if !tabs.paths.iter().any(|open| open == path) {
            tabs.paths.push(path.to_owned());
        }
        tabs.active = Some(path.to_owned());
        self.read_project(Some(Route::Source(path.to_owned())), cx);
    }

    fn close_source_tab(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(project) = self
            .project
            .and_then(|index| self.snapshot.projects.get(index))
        else {
            return;
        };
        let Some(tabs) = self.files.source_tabs.get_mut(&project.id) else {
            return;
        };
        let Some(index) = tabs.paths.iter().position(|tab| tab == path) else {
            return;
        };
        tabs.paths.remove(index);
        self.files.show_source.remove(&DocumentId {
            project: project.id.clone(),
            path: path.to_owned(),
        });
        tabs.revealed.set(None);
        if tabs.active.as_deref() == Some(path) {
            tabs.active = tabs.paths.get(index).or_else(|| tabs.paths.last()).cloned();
            let next = tabs.active.clone().map(Route::Source);
            self.read_project(next, cx);
        } else {
            cx.notify();
        }
    }

    fn read_project(&mut self, route: Option<Route>, cx: &mut Context<Self>) {
        self.cancel_comment();
        self.files.pending = None;
        self.files.result = None;
        self.files.preview = None;
        self.files.open_error = None;
        self.files.source_line = None;
        self.files.diff_scroll = ScrollHandle::new();
        self.files.route = route.clone();
        self.prune_source_documents();
        self.files.sequence += 1;
        cx.notify();
        let Some(route) = route else { return };
        if let Some(draft) = self.retained_source() {
            self.files.result = Some(Ok(draft));
            return;
        }
        let Some(project) = self
            .project
            .and_then(|index| self.snapshot.projects.get(index))
        else {
            self.files.result = Some(Err("请先选择项目。".into()));
            return;
        };
        let Some(node) = self.node.as_ref() else {
            self.files.result = Some(Err("连接节点后可读取项目文件。".into()));
            return;
        };
        let work = node.read_project(project.id.clone(), route);
        let request = work.abort_handle();
        let sequence = self.files.sequence;
        let display = cx.spawn(async move |this, cx| {
            let result = match work.await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let _ = this.update(cx, |shell, cx| {
                if shell.files.sequence == sequence {
                    if let Ok(Contents::Changes(status)) = result {
                        let first = status.files.iter().find_map(|file| {
                            if file.status == "??" {
                                Some(Route::Source(file.path.clone()))
                            } else if file.unstaged || file.staged {
                                Some(Route::Diff {
                                    path: file.path.clone(),
                                    staged: !file.unstaged,
                                })
                            } else {
                                None
                            }
                        });
                        shell.files.changes = Some(status);
                        if first.is_some() {
                            shell.read_project(first, cx);
                        } else {
                            cx.notify();
                        }
                        shell.observe_line_counts(cx);
                    } else {
                        shell.files.result = Some(result);
                        cx.notify();
                    }
                }
            });
        });
        self.files.pending = Some(Pending {
            _display: display,
            request,
        });
    }

    pub(super) fn show_project_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.plugin_ui.close_inspector();
        if self.files.tab != tab {
            self.files.tab = tab;
            self.reset_project_files(cx);
        }
    }

    pub(super) fn project_tabs(&self, cx: &mut Context<Self>) -> Div {
        div().flex().items_center().gap_1().children(
            [
                (Tab::Files, "project-files", "code-xml", "文件"),
                (Tab::Changes, "project-changes", "file-diff", "变更"),
            ]
            .into_iter()
            .map(|(tab, id, shape, label)| {
                let palette = self.palette;
                let selected = self.plugin_ui.inspector.is_none()
                    && (self.files.tab == tab
                        || (self.files.tab == Tab::Git && tab == Tab::Changes));
                let color = if selected {
                    palette.text
                } else {
                    palette.muted
                };
                self.navigation_control(self.button_frame(id), self.project_keyboard_enabled())
                    .gap(px(6.0))
                    .child(crate::icons::icon(shape, 15.0, color))
                    .child(self.text(label, 12.0, color))
                    .when(selected, |button| {
                        button.bg(palette.hover).font_weight(FontWeight::MEDIUM)
                    })
                    .when(!selected, |button| {
                        button.hover(|style| style.bg(palette.subtle))
                    })
                    .focus(|style| style.border_color(palette.muted))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.auto_hide_empty_changes = false;
                        this.show_project_tab(tab, cx);
                        cx.notify();
                    }))
            }),
        )
    }

    pub(super) fn project_contents(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if matches!(self.files.tab, Tab::Changes | Tab::Git) {
            let git = self.files.tab == Tab::Git && self.git_plugin_available();
            if git {
                return self.git_panel(cx).into_any_element();
            }
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .when(self.git_plugin_available(), |panel| {
                    panel.child(self.git_entry(cx))
                })
                .child(self.review_panel(cx))
                .into_any_element();
        }
        let split = (width >= SPLIT_VIEW_WIDTH).then(|| {
            let limits = MIN_FILE_TREE_WIDTH..=width - MIN_SOURCE_PANE_WIDTH;
            let tree_width = self
                .file_tree_width
                .unwrap_or(DEFAULT_FILE_TREE_WIDTH)
                .clamp(*limits.start(), *limits.end());
            (tree_width, limits)
        });
        let content = match &self.files.route {
            Some(Route::Source(path)) => self.project_file_panel(path, cx),
            _ => self.project_note(
                self.tr("选择文件以打开。", "Select a file to open it."),
                false,
            ),
        };
        div()
            .relative()
            .flex()
            .when(split.is_none(), |panel| panel.flex_col())
            .flex_1()
            .min_h_0()
            .child(self.file_tree(split.as_ref().map(|(width, _)| *width), height, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .children(self.source_tab_strip(cx))
                    .child(
                        div()
                            .id(("project-source", self.files.sequence))
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .child(content),
                    ),
            )
            .when_some(split, |panel, (width, limits)| {
                panel.child(self.sidebar_divider(Sidebar::FileTree, width, width, limits, cx))
            })
            .into_any_element()
    }

    fn source_tab_strip(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let project = self
            .project
            .and_then(|index| self.snapshot.projects.get(index))?;
        let tabs = self
            .files
            .source_tabs
            .get(&project.id)
            .filter(|tabs| !tabs.paths.is_empty())?;
        let palette = self.palette;
        let keyboard = self.project_keyboard_enabled();
        let active = tabs
            .paths
            .iter()
            .position(|path| Some(path) == tabs.active.as_ref());
        let scroll = tabs.scroll.clone();
        let revealed = tabs.revealed.clone();
        Some(
            div()
                .on_children_prepainted(move |_, window, cx| {
                    if let Some(index) = active {
                        // The next prepaint uses the viewport measured on this frame.
                        let target = Some((index, scroll.bounds().size.width));
                        if revealed.replace(target) != target {
                            scroll.scroll_to_item(index);
                            window.defer(cx, |window, _| window.refresh());
                        }
                    }
                })
                .id("source-tabs")
                .flex()
                .flex_none()
                .min_w_0()
                .overflow_x_scroll()
                .track_scroll(&tabs.scroll)
                .bg(palette.bg)
                .border_b_1()
                .border_color(palette.line)
                .children(tabs.paths.iter().zip(tabs.labels()).enumerate().map(
                    |(index, (path, (name, parent)))| {
                        let selected = active == Some(index);
                        let open = path.clone();
                        let close = DocumentId {
                            project: project.id.clone(),
                            path: path.clone(),
                        };
                        let dirty = self.source_tab_dirty(&close);
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(33.0))
                            .pr_1()
                            .border_b_2()
                            .border_color(if selected {
                                palette.text
                            } else {
                                gpui::transparent_black()
                            })
                            .when(selected, |tab| tab.bg(palette.subtle))
                            .child(
                                self.navigation_tooltip(
                                    self.button(
                                        SharedString::from(format!("open-source:{path}")),
                                        "",
                                    )
                                    .h(px(28.0))
                                    .px_2()
                                    .gap(px(5.0))
                                    .justify_start()
                                    .max_w(px(176.0))
                                    .child(
                                        self.text(
                                            if dirty {
                                                format!("● {name}")
                                            } else {
                                                name.to_owned()
                                            },
                                            12.0,
                                            if selected {
                                                palette.text
                                            } else {
                                                palette.muted
                                            },
                                        )
                                        .min_w_0()
                                        .truncate(),
                                    )
                                    .when_some(parent, |button, parent| {
                                        button.child(
                                            self.text(parent.to_owned(), 11.0, palette.muted)
                                                .min_w_0()
                                                .max_w(px(90.0))
                                                .truncate(),
                                        )
                                    })
                                    .tab_index(0)
                                    .tab_stop(keyboard)
                                    .focus(|button| button.bg(palette.hover))
                                    .on_click(cx.listener(
                                        move |shell, _, _, cx| {
                                            shell.open_source(&open, cx);
                                        },
                                    )),
                                    path.clone(),
                                ),
                            )
                            .child(
                                self.navigation_tooltip(
                                    self.button(
                                        SharedString::from(format!("close-source:{path}")),
                                        "",
                                    )
                                    .w(px(24.0))
                                    .h(px(24.0))
                                    .px_0()
                                    .child(icon("x", 11.0, palette.muted))
                                    .tab_index(0)
                                    .tab_stop(keyboard)
                                    .focus(|button| button.bg(palette.hover))
                                    .on_click(cx.listener(
                                        move |shell, _, window, cx| {
                                            shell.inspector_focus.focus(window);
                                            let target = close.clone();
                                            shell.discard_source_edits(
                                                &close,
                                                window,
                                                cx,
                                                move |shell, cx| {
                                                    if shell
                                                        .snapshot
                                                        .projects
                                                        .get(shell.project.unwrap_or(usize::MAX))
                                                        .is_some_and(|project| {
                                                            project.id == target.project
                                                        })
                                                    {
                                                        shell.files.documents.remove(&target);
                                                        shell.close_source_tab(&target.path, cx);
                                                    }
                                                },
                                            );
                                        },
                                    )),
                                    format!("关闭 {path}"),
                                ),
                            )
                    },
                ))
                .into_any_element(),
        )
    }

    fn file_loading_icon(&self, id: impl Into<ElementId>, size: f32) -> impl IntoElement {
        icon("spinner", size, self.palette.muted).with_animation(
            id,
            Animation::new(Duration::from_millis(900)).repeat(),
            |ring, progress| {
                ring.with_transformation(gpui::Transformation::rotate(gpui::radians(
                    progress * std::f32::consts::TAU,
                )))
            },
        )
    }

    fn file_loading_panel(&self) -> AnyElement {
        div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .child(self.file_loading_icon("project-file-loading", 18.0))
            .into_any_element()
    }

    fn project_note(&self, message: &str, error: bool) -> AnyElement {
        let color = if error {
            self.palette.danger
        } else {
            self.palette.muted
        };
        self.text(message.to_owned(), 13.0, color)
            .p_4()
            .into_any_element()
    }

    pub(super) fn can_run_review(&self) -> bool {
        self.session_controls().send
            && self.review_after_bind.is_none()
            && (!self.preferences.detached_review
                || (self.can_create_session() && self.creation_readback.is_none()))
    }

    pub(super) fn run_review(&mut self, cx: &mut Context<Self>) {
        let Some((node, project)) = self.node.as_ref().zip(self.project) else {
            return;
        };
        if !self.can_run_review() {
            return;
        }
        let detached = self.preferences.detached_review;
        self.files.review_error = None;
        let work = node.read_project(self.snapshot.projects[project].id.clone(), Route::Changes);
        let request = work.abort_handle();
        let display = cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |shell, cx| {
                shell.files.review_check = None;
                match result {
                    Ok(Ok(Contents::Changes(status)))
                        if status.is_repository && !status.files.is_empty() =>
                    {
                        if shell.session_controls().send {
                            if detached {
                                if shell.can_create_session() && shell.creation_readback.is_none() {
                                    shell.files.set_review_notice("正在创建独立审阅会话…");
                                    shell.create_session(super::SessionCreation::Review, cx);
                                } else {
                                    shell
                                        .files
                                        .set_review_notice("请先核对现有的会话创建请求。");
                                }
                            } else {
                                shell.send_prompt(true, cx);
                            }
                        } else {
                            shell.files.review_error = Some("会话状态已变化，审阅未提交。".into());
                        }
                    }
                    Ok(Ok(Contents::Changes(status))) => {
                        shell.read_project(None, cx);
                        shell.files.changes = Some(status);
                        shell.observe_line_counts(cx);
                    }
                    _ => shell.files.review_error = Some("无法读取工作树，请重试。".into()),
                }
                cx.notify();
            });
        });
        self.files.review_check = Some(Pending {
            _display: display,
            request,
        });
        cx.notify();
    }

    fn review_panel(&self, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        let Some(status) = self.files.changes.as_ref() else {
            let message = match self.files.result.as_ref() {
                Some(Err(error)) => self.project_note(error, true),
                _ => self.project_note("正在读取工作树…", false),
            };
            return div()
                .child(message)
                .when(
                    self.files.result.is_some() && self.node.is_some(),
                    |panel| {
                        panel.child(
                            self.button("review-retry", "重新读取")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.reset_project_files(cx);
                                })),
                        )
                    },
                )
                .into_any_element();
        };
        if !status.is_repository {
            return self.project_note("该项目没有 Git 工作树。", false);
        }
        let summary = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .h(px(39.0))
            .border_b_1()
            .border_color(palette.line)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .min_w(px(0.0))
                    .child(icon("git-branch", 13.0, palette.muted))
                    .child(
                        self.text(
                            status
                                .branch
                                .clone()
                                .unwrap_or_else(|| "分离的 HEAD".into()),
                            11.0,
                            palette.muted,
                        )
                        .font_family("Menlo")
                        .truncate(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .flex_none()
                    .child(self.text(
                        format!("{} 个文件已修改", status.files.len()),
                        11.0,
                        palette.muted,
                    ))
                    .when_some(self.files.line_totals(), |summary, counts| {
                        summary.child(self.git_line_counts(counts))
                    }),
            );
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .mt(px(8.0))
            .mb(px(4.0))
            .child(self.text("变更文件", 12.0, palette.text))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(self.button("refresh-changes", "刷新").h(px(24.0)).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.reset_project_files(cx);
                        }),
                    ))
                    .when(!status.files.is_empty(), |header| {
                        let enabled = self.can_run_review();
                        header
                            .child(
                                self.button(
                                    "review-delivery",
                                    if self.preferences.detached_review {
                                        "独立会话"
                                    } else {
                                        "当前会话"
                                    },
                                )
                                .h(px(24.0))
                                .when(
                                    !self.files.checking_review()
                                        && self.creating_session.is_none()
                                        && self.review_after_bind.is_none(),
                                    |button| {
                                        button.on_click(cx.listener(|this, _, window, cx| {
                                            this.preferences.detached_review =
                                                !this.preferences.detached_review;
                                            this.save_preferences(window, cx);
                                        }))
                                    },
                                ),
                            )
                            .child(
                                self.button(
                                    "run-review",
                                    if self.files.checking_review() {
                                        "正在核对工作树…"
                                    } else {
                                        "运行审阅"
                                    },
                                )
                                .h(px(24.0))
                                .when(enabled, |button| {
                                    button.on_click(cx.listener(|this, _, _, cx| {
                                        this.run_review(cx);
                                    }))
                                })
                                .when(!enabled, |button| button.opacity(0.6)),
                            )
                    }),
            );
        let files = status.files.iter().enumerate().filter_map(|(index, file)| {
            let unstaged = file.unstaged;
            let staged = file.staged;
            let path = file.path.clone();
            let target = if file.status == "??" {
                Route::Source(path.clone())
            } else if staged || unstaged {
                Route::Diff { path: path.clone(), staged: !unstaged }
            } else { return None };
            let selected = matches!(self.files.route.as_ref(), Some(Route::Diff { path: active, .. } | Route::Source(active)) if active == &path);
            Some(div().id(("change", index)).flex().items_center().gap(px(7.0)).h(px(34.0)).px(px(7.0))
                .rounded(px(7.0)).cursor_pointer().hover(|style| style.bg(palette.hover))
                .when(selected, |row| row.bg(palette.subtle))
                .child(icon("file-diff", 14.0, palette.muted))
                .child(self.text(path, 12.0, palette.text).font_family("Menlo").flex_1().min_w(px(0.0)).truncate())
                .when_some(self.files.line_counts.get(&file.path), |row, counts| row.child(self.git_line_counts(*counts)))
                .when(!self.files.line_counts.contains_key(&file.path) || staged, |row| {
                    row.child(self.text(if staged { "已暂存".to_owned() } else { file.status.clone() }, 11.0, palette.muted).flex_none())
                })
                .on_click(cx.listener(move |this, _, _, cx| this.read_project(Some(target.clone()), cx))))
        });
        let preview = match (&self.files.route, &self.files.result) {
            (Some(Route::Diff { path, staged }), result) => {
                let file = status.files.iter().find(|file| &file.path == path);
                let patch = match result {
                    Some(Ok(Contents::Diff(diff))) => Some(diff.patch.as_str()),
                    _ => None,
                };
                let caption = div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .h(px(38.0))
                    .px(px(9.0))
                    .bg(palette.subtle)
                    .child(
                        self.text(path.clone(), 12.0, palette.text)
                            .font_family("Menlo")
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate(),
                    )
                    .children(
                        [
                            ("staged-preview", true, "已暂存"),
                            ("unstaged-preview", false, "未暂存"),
                        ]
                        .into_iter()
                        .filter(|&(_, scope, _)| {
                            file.is_some_and(|file| if scope { file.staged } else { file.unstaged })
                        })
                        .map(|(id, scope, label)| {
                            let path = path.clone();
                            self.button(id, label)
                                .h(px(23.0))
                                .px(px(5.0))
                                .when(*staged == scope, |button| {
                                    button.bg(palette.bg).border_1().border_color(palette.line)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.read_project(
                                        Some(Route::Diff {
                                            path: path.clone(),
                                            staged: scope,
                                        }),
                                        cx,
                                    );
                                }))
                        }),
                    )
                    .when_some(patch, |bar, patch| {
                        let copy = SharedString::from(patch.to_owned());
                        bar.child(
                            self.icon_button("copy-patch", "copy", 23.0)
                                .h(px(23.0))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy.to_string(),
                                    ))
                                }),
                        )
                    });
                div()
                    .mt(px(15.0))
                    .rounded(px(7.0))
                    .border_1()
                    .border_color(palette.line)
                    .overflow_hidden()
                    .child(caption)
                    .child(match result {
                        Some(Err(error)) => self.project_note(error, true),
                        Some(Ok(Contents::Diff(diff))) => self.diff_preview(diff, *staged, cx),
                        _ => self.project_note("正在读取差异…", false),
                    })
                    .into_any_element()
            }
            (Some(Route::Source(path)), _) => div()
                .id(("review-source", self.files.sequence))
                .flex()
                .flex_col()
                .h(px(420.0))
                .mt(px(15.0))
                .border_1()
                .border_color(palette.line)
                .rounded(px(7.0))
                .overflow_hidden()
                .child(self.project_file_panel(path, cx))
                .into_any_element(),
            (_, Some(Err(error))) => self.project_note(error, true),
            _ => div().into_any_element(),
        };
        div()
            .id("project-review")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .child(
                div()
                    .px(px(15.0))
                    .pt(px(8.0))
                    .pb(px(24.0))
                    .child(summary)
                    .child(header)
                    .when_some(self.files.review_error.as_deref(), |body, error| {
                        body.child(self.project_note(error, true))
                    })
                    .when(status.files.is_empty(), |body| {
                        body.child(self.project_note("工作树没有改动。", false))
                    })
                    .children(files)
                    .child(preview),
            )
            .into_any_element()
    }

    fn diff_preview(&self, diff: &Diff, staged: bool, cx: &Context<Self>) -> AnyElement {
        if diff.patch.is_empty() {
            return self.project_note("此范围没有文本差异。", false);
        }
        let palette = self.palette;
        let view = diff_view::present(&diff.patch, &diff.path);
        let observed = (self.frame.is_some() && view.feedback_revision.is_some())
            .then(|| Rc::new(diff.clone()));
        let feedback = self
            .drafts
            .get(&self.draft_key())
            .into_iter()
            .flat_map(|draft| &draft.feedback)
            .filter(|item| {
                item.diff.as_ref().is_some_and(|anchor| {
                    Some(&anchor.revision) == view.feedback_revision.as_ref()
                        && anchor.path == diff.path
                        && anchor.staged == staged
                })
            })
            .collect::<Vec<_>>();
        let gutter = px((view.gutter_digits as f32 * 7.0 + 8.0).max(23.0));
        let feedback_width = px(22.0);
        let scroll = self.files.diff_scroll.clone();
        let viewport_width = scroll.bounds().size.width;
        let pinned_x = -scroll.offset().x;
        let rows = view.rows.iter().enumerate().filter_map(|(index, row)| {
            let first = row.line.tokens.first().map_or("", |token| token.text);
            if view.structured && row.line.kind == "meta" && !first.starts_with("@@") {
                return None;
            }
            let body = row
                .line
                .tokens
                .iter()
                .map(|token| token.text)
                .collect::<String>();
            if view.structured && first.starts_with("@@") {
                return Some(
                    div()
                        .line_height(px(24.0))
                        .text_color(palette.muted)
                        .bg(palette.subtle)
                        .child(div().relative().left(pinned_x).px(px(7.0)).child(body)),
                );
            }
            let (background, color) = match row.line.kind {
                "add" => (palette.diff_add_bg, palette.success),
                "remove" => (palette.diff_remove_bg, palette.danger),
                _ => (palette.bg, palette.text),
            };
            let anchor = row
                .new_number
                .map(|number| ("新", number))
                .or_else(|| row.old_number.map(|number| ("旧", number)));
            let line = div()
                .relative()
                .flex()
                .min_h(px(22.5))
                .line_height(px(22.5))
                .bg(background)
                .text_color(color)
                .child(
                    div()
                        .flex_none()
                        .pl(px(2.0))
                        .pr(px(7.0))
                        .when(view.structured, |text| {
                            text.pl(gutter * 2.0 + px(2.0)).pr(feedback_width + px(7.0))
                        })
                        .child(body),
                )
                .when(view.structured, |line| {
                    line.child(
                        div()
                            .absolute()
                            .left(pinned_x)
                            .top_0()
                            .bottom_0()
                            .flex()
                            .bg(background)
                            .text_size(px(10.0))
                            .text_color(palette.muted)
                            .children([row.old_number, row.new_number].map(|number| {
                                div().flex().justify_end().w(gutter).pr(px(5.0)).child(
                                    number.map(|number| number.to_string()).unwrap_or_default(),
                                )
                            })),
                    )
                })
                .when_some(
                    anchor
                        .zip(observed.as_ref())
                        .filter(|_| viewport_width > feedback_width),
                    |line, ((side, number), observed)| {
                        let observed = Rc::clone(observed);
                        let scope = if staged { "已暂存" } else { "工作区" };
                        let location = format!("{} · {side}行 {number} · {scope}", diff.path);
                        line.child(
                            div()
                                .absolute()
                                .left(pinned_x + viewport_width - feedback_width)
                                .top_0()
                                .bottom_0()
                                .bg(background)
                                .child(
                                    self.navigation_tooltip(
                                        self.button(("line-feedback", index), "")
                                            .w(feedback_width)
                                            .h(px(22.0))
                                            .px_0()
                                            .child(icon("plus", 13.0, palette.muted))
                                            .tab_index(0)
                                            .tab_stop(
                                                self.navigation_keyboard_enabled()
                                                    && self.overlay.is_none(),
                                            )
                                            .focus(|button| button.bg(palette.hover))
                                            .on_click(cx.listener(move |shell, _, window, cx| {
                                                shell.open_comment(
                                                    Rc::clone(&observed),
                                                    staged,
                                                    index,
                                                    location.clone(),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                        "添加行反馈",
                                    ),
                                ),
                        )
                    },
                );
            Some(
                div().flex().flex_col().child(line).children(
                    feedback
                        .iter()
                        .filter(|item| {
                            item.diff
                                .as_ref()
                                .is_some_and(|anchor| anchor.index == index)
                        })
                        .map(|item| {
                            self.text(item.comment.clone(), 11.0, palette.text)
                                .relative()
                                .left(pinned_x)
                                .w(viewport_width)
                                .whitespace_normal()
                                .bg(palette.subtle)
                                .px_2()
                                .py_1()
                        }),
                ),
            )
        });
        div()
            .id("diff-scroll")
            .flex()
            .flex_col()
            .items_start()
            .overflow_scroll()
            .track_scroll(&scroll)
            .max_h(px(460.0))
            .border_t_1()
            .border_color(palette.line)
            .child(
                div()
                    .on_children_prepainted(move |_, window, cx| {
                        if scroll.bounds().size.width != viewport_width
                            || -scroll.offset().x != pinned_x
                        {
                            window.defer(cx, |window, _| window.refresh());
                        }
                    })
                    .flex()
                    .flex_col()
                    .flex_none()
                    .min_w(relative(1.0))
                    .font_family("Menlo")
                    .text_size(px(11.0))
                    .whitespace_nowrap()
                    .children(rows),
            )
            .into_any_element()
    }

    fn project_file_panel(&self, path: &str, cx: &Context<Self>) -> AnyElement {
        let text = matches!(&self.files.result, Some(Ok(Contents::Source(_))));
        let rendered = text && self.text_preview_mode(path).is_some();
        let body = match &self.files.result {
            Some(Ok(Contents::Source(_))) if rendered => self.text_preview(),
            Some(Ok(Contents::Source(file))) => self.source_editor_body(cx).unwrap_or_else(|| {
                self.source_viewport(
                    self.source_body(path, &file.content),
                    !file.content.is_empty(),
                )
            }),
            Some(Ok(Contents::Image(image))) => self.image_preview(image),
            Some(Err(error)) => self.project_note(error, true),
            _ => self.file_loading_panel(),
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(self.source_header(path, text, rendered, cx))
            .when_some(self.files.open_error.as_deref(), |panel, error| {
                panel.child(self.project_note(error, true))
            })
            .child(body)
            .into_any_element()
    }

    fn source_header(&self, path: &str, text: bool, rendered: bool, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let (parent, name) = split_source_path(path);
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(36.0))
            .gap_2()
            .px_2()
            .bg(palette.subtle)
            .border_b_1()
            .border_color(palette.line)
            .child(
                self.navigation_tooltip(
                    div()
                        .id("project-source-path")
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_none()
                                .child(icon("code-xml", 14.0, palette.muted)),
                        )
                        .child(
                            self.text(name.to_owned(), 12.0, palette.text)
                                .min_w_0()
                                .truncate(),
                        )
                        .when(parent != ".", |row| {
                            row.child(
                                self.text(parent.to_owned(), 11.0, palette.muted)
                                    .min_w_0()
                                    .truncate(),
                            )
                        }),
                    path.to_owned(),
                ),
            )
            .when(text, |header| {
                header.children(self.preview_switch(path, cx))
            })
            .when(text && !rendered, |header| {
                header.children(self.source_editor_toolbar(cx))
            })
            .child(self.file_open_menu(path, cx))
    }

    fn source_viewport(&self, content: AnyElement, has_code: bool) -> AnyElement {
        let viewport = div()
            .flex()
            .items_start()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(content);
        if has_code {
            ReadingScroll {
                id: "project-source-scroll",
                viewport: viewport.border_1().border_color(gpui::transparent_black()),
                keyboard: self.project_keyboard_enabled(),
                focus: self.palette.muted,
            }
            .into_any_element()
        } else {
            viewport
                .id("project-source-notice")
                .overflow_y_scroll()
                .into_any_element()
        }
    }

    fn source_body(&self, path: &str, source: &str) -> AnyElement {
        if source.is_empty() {
            return self.project_note("内容为空。", false);
        }
        let lines = file_view::present(source, path, false);
        let width = lines.len().to_string().len();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .py_1()
            .font_family("Menlo")
            .text_size(px(12.0))
            .line_height(px(22.8))
            .whitespace_nowrap()
            .text_color(self.palette.text)
            .children(lines.iter().map(|line| {
                self.file_line(line, line.number.map(|number| format!("{number:>width$}")))
            }))
            .into_any_element()
    }

    fn file_line(&self, line: &file_view::FileLine<'_>, gutter: Option<String>) -> Div {
        let mut text = String::new();
        let mut highlights = Vec::new();
        for token in &line.tokens {
            let start = text.len();
            text.push_str(token.text);
            let color = self.palette.code_token(token.class);
            if text.len() > start {
                highlights.push((
                    start..text.len(),
                    HighlightStyle {
                        color: Some(color),
                        ..Default::default()
                    },
                ));
            }
        }
        div()
            .flex()
            .px_3()
            .gap_3()
            .min_h(px(20.0))
            .when_some(gutter, |row, gutter| {
                row.child(
                    div()
                        .flex_none()
                        .text_color(self.palette.muted)
                        .child(gutter),
                )
            })
            .child(
                div()
                    .flex_none()
                    .child(StyledText::new(text).with_highlights(highlights)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_tabs_show_parent_only_for_shared_file_names() {
        let mut tabs = SourceTabs {
            paths: ["mod.rs", "src/mod.rs", "tests/mod.rs", "src/main.rs"]
                .map(str::to_owned)
                .to_vec(),
            ..Default::default()
        };
        assert_eq!(
            tabs.labels().collect::<Vec<_>>(),
            [
                ("mod.rs", Some(".")),
                ("mod.rs", Some("src")),
                ("mod.rs", Some("tests")),
                ("main.rs", None),
            ],
        );
        tabs.paths.drain(..2);
        assert_eq!(
            tabs.labels().collect::<Vec<_>>(),
            [("mod.rs", None), ("main.rs", None)],
        );
    }
}
