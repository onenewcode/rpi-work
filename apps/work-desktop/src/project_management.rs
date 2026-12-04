//! Register existing directories on the connected node.

use gpui::{
    App, Context, Div, FocusHandle, PathPromptOptions, Task, Window, WindowHandle, div, prelude::*,
    px,
};
use gpui_component::{
    IconName, Root, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use work_client::{ClientError, Project, ProjectFolders, WorkspaceClient};
use work_viewmodel::config_requests::bounded;

use super::{Overlay, Shell, collaboration::other_nodes, editor::Buffer, rejected};

pub(super) struct NodePicker {
    focus: FocusHandle,
    error: Option<&'static str>,
}

pub(super) struct Removal {
    project: usize,
    focus: FocusHandle,
    cancel: FocusHandle,
    pending: bool,
    error: Option<String>,
}

pub(super) fn open_project_in_window(handle: WindowHandle<Root>, cx: &mut App) -> bool {
    handle
        .update(cx, |root, window, cx| {
            let Some(view) = crate::workbench(root) else {
                return false;
            };
            view.update(cx, |shell, cx| {
                if shell.local_node_unavailable()
                    || !(shell.navigation_keyboard_enabled() || shell.project_form.open)
                {
                    return false;
                }
                window.activate_window();
                shell.open_project_form_on_current_node(window, cx);
                true
            })
        })
        .unwrap_or(false)
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Field {
    #[default]
    Name,
    Path,
}

impl Field {
    fn placeholder(self, shell: &Shell) -> &'static str {
        match self {
            Self::Name => "my-project",
            Self::Path => shell.tr(
                "目标节点上的已有目录路径",
                "Existing folder on the selected node",
            ),
        }
    }
}

#[derive(Default)]
pub(super) struct Form {
    pub(super) open: bool,
    pub(super) node_picker: Option<NodePicker>,
    pub(super) removal: Option<Removal>,
    field: Field,
    rename: Option<String>,
    name: Buffer,
    path: Buffer,
    folders: Option<ProjectFolders>,
    browsing: Option<Task<()>>,
    registering: bool,
    follow_registration: bool,
    unverified: Option<Lookup>,
    error: Option<String>,
}

impl Form {
    pub(super) fn registering(&self) -> bool {
        self.registering
    }

    fn field(&self, field: Field) -> &Buffer {
        match field {
            Field::Name => &self.name,
            Field::Path => &self.path,
        }
    }

    pub(super) fn buffer(&self) -> &Buffer {
        self.field(self.field)
    }

    pub(super) fn buffer_mut(&mut self) -> &mut Buffer {
        match self.field {
            Field::Name => &mut self.name,
            Field::Path => &mut self.path,
        }
    }

    pub(super) fn placeholder(&self, shell: &Shell) -> &'static str {
        self.field.placeholder(shell)
    }

    fn editable(&self) -> bool {
        !self.registering && self.unverified.is_none()
    }

    fn valid(&self) -> bool {
        [(&self.name, 50), (&self.path, 300)]
            .into_iter()
            .all(|(field, limit)| {
                field.can_send()
                    && field.text.trim().chars().count() <= limit
                    && !field.text.chars().any(char::is_control)
            })
    }
}

pub(crate) enum Registration {
    Register { name: String, path: String },
    Verify(Lookup),
}

#[derive(Clone)]
pub(crate) struct Lookup {
    id: Option<String>,
    path: String,
}

pub(crate) enum ResultState {
    Registered(Project),
    Rejected(String),
    InvalidDirectory,
    Unverified(Lookup, Option<String>),
}

impl Registration {
    pub(crate) async fn run(self, client: &WorkspaceClient) -> ResultState {
        let lookup = match self {
            Self::Register { name, path } => {
                match bounded("添加项目", client.create_project(&name, Some(&path), false)).await
                {
                    Ok(project) if !project.id.is_empty() && !project.path.is_empty() => Lookup {
                        id: Some(project.id),
                        path: project.path,
                    },
                    Err(ClientError::Local(work_client::LocalError::InvalidInput(_))) => {
                        return ResultState::InvalidDirectory;
                    }
                    Err(ClientError::Api { status, .. }) if status.as_u16() == 400 => {
                        return ResultState::InvalidDirectory;
                    }
                    Err(error) if rejected(&error) => {
                        return ResultState::Rejected(error.to_string());
                    }
                    _ => Lookup { id: None, path },
                }
            }
            Self::Verify(lookup) => lookup,
        };
        let canonical = if lookup.id.is_none() {
            bounded("核对目录", client.project_folders(&lookup.path))
                .await
                .ok()
                .map(|listing| listing.path)
        } else {
            None
        };
        match bounded("核对项目列表", client.projects()).await {
            Ok(projects) => projects
                .into_iter()
                .find(|project| match lookup.id.as_ref() {
                    Some(id) => project.id == *id && project.path == lookup.path,
                    None => {
                        project.path == lookup.path
                            || Some(project.path.as_str()) == canonical.as_deref()
                    }
                })
                .map_or_else(
                    || ResultState::Unverified(lookup, None),
                    ResultState::Registered,
                ),
            Err(error) => ResultState::Unverified(lookup, Some(error.to_string())),
        }
    }
}

pub(crate) async fn rename(
    client: &WorkspaceClient,
    id: &str,
    name: &str,
) -> Result<Project, String> {
    match bounded("重命名项目", client.rename_project(id, name)).await {
        Ok(project) if project.id == id && project.name == name => return Ok(project),
        Err(error) if rejected(&error) => return Err(error.to_string()),
        _ => {}
    }
    bounded("核对项目名称", client.projects())
        .await
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|project| project.id == id && project.name == name)
        .ok_or_else(|| "节点尚未确认项目的新名称。".into())
}

impl Shell {
    pub(super) fn dismiss_project_form(&mut self) -> bool {
        if !self.project_form.open {
            return false;
        }
        self.project_form.open = false;
        self.project_form.follow_registration = false;
        self.project_form.browsing = None;
        self.input_layout = None;
        self.input_dragging = false;
        true
    }

    pub(super) fn next_project_field(&mut self, cx: &mut Context<Self>) {
        if self.project_form.editable() && self.project_form.rename.is_none() {
            let field = if self.project_form.field == Field::Name {
                Field::Path
            } else {
                Field::Name
            };
            self.select_project_field(field, cx);
        }
    }

    fn select_project_field(&mut self, field: Field, cx: &mut Context<Self>) {
        self.project_form.buffer_mut().finish_composition();
        self.project_form.field = field;
        self.input_layout = None;
        self.input_dragging = false;
        cx.notify();
    }

    fn choose_local_project_folder(&mut self, cx: &mut Context<Self>) {
        let form = &self.project_form;
        if !form.open
            || !form.editable()
            || form.browsing.is_some()
            || !self.node.as_ref().is_some_and(|node| node.is_local())
        {
            return;
        }
        let path_revision = form.path.revision;
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.tr("选择项目文件夹", "Choose a Project Folder").into()),
        });
        self.project_form.browsing = Some(cx.spawn(async move |this, cx| {
            let result = selection.await;
            let _ = this.update(cx, |shell, cx| {
                let invalid_path = shell.tr(
                    "所选目录的路径无法作为文本使用。",
                    "The selected folder’s path cannot be used as text.",
                );
                let picker_failed = shell.tr(
                    "无法打开项目文件夹选择器。",
                    "Could not open the project folder picker.",
                );
                let form = &mut shell.project_form;
                form.browsing = None;
                if !form.open || form.path.revision != path_revision {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            if let Some(text) = path.to_str() {
                                form.path = Buffer::default();
                                form.path.replace(None, text);
                                if form.name.text.trim().is_empty()
                                    && let Some(name) =
                                        path.file_name().and_then(|name| name.to_str())
                                {
                                    form.name = Buffer::default();
                                    form.name.replace(None, name);
                                }
                                form.error = None;
                                shell.select_project_field(Field::Path, cx);
                            } else {
                                form.error = Some(invalid_path.into());
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => form.error = Some(picker_failed.into()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn browse_project_folders(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(node) = self.node.as_ref() else {
            return;
        };
        self.project_form.error = None;
        let request = node.project_folders(path);
        self.project_form.browsing = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |shell, cx| {
                let form = &mut shell.project_form;
                form.browsing = None;
                match result {
                    Ok(Ok(listing)) => form.folders = Some(listing),
                    Ok(Err(error)) => form.error = Some(error.to_string()),
                    Err(error) => form.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn submit_project_form(&mut self, cx: &mut Context<Self>) {
        let invalid_fields = self.tr("请填写名称（最多 50 字）和已有目录路径（最多 300 字）。", "Enter a name (up to 50 characters) and an existing folder path (up to 300 characters).");
        let creation_blocker = if self.creating_session.is_some() || self.session_fork.in_flight() {
            Some(self.tr(
                "正在创建会话，请完成后再添加或核对项目。",
                "A conversation is being created. Wait before adding or verifying a project.",
            ))
        } else if self.creation_readback.is_some() {
            Some(self.tr(
                "请先核对已创建的会话，再添加或核对项目。",
                "Verify the created conversation before adding or verifying a project.",
            ))
        } else if matches!(self.creation_error, Some(super::CreationError::Unknown)) {
            Some(self.tr(
                "会话创建结果未知，请重新连接并核对会话列表后再添加项目。",
                "The conversation creation result is unknown. Reconnect and check the conversation list before adding a project.",
            ))
        } else {
            None
        };
        let Some(node) = self.node.as_ref() else {
            return;
        };
        let form = &mut self.project_form;
        if !form.open || form.registering || form.browsing.is_some() {
            return;
        }
        if let Some(id) = form.rename.clone() {
            self.submit_project_rename(id, cx);
            return;
        }
        if let Some(message) = creation_blocker {
            form.error = Some(message.into());
            cx.notify();
            return;
        }
        let request = if let Some(lookup) = form.unverified.clone() {
            Registration::Verify(lookup)
        } else if form.valid() {
            Registration::Register {
                name: form.name.text.trim().into(),
                path: form.path.text.trim().into(),
            }
        } else {
            form.error = Some(invalid_fields.into());
            cx.notify();
            return;
        };
        form.registering = true;
        form.follow_registration = true;
        form.error = None;
        form.folders = None;
        let navigation = self.navigation_revision;
        let work = node.register_project(request);
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |shell, cx| {
                shell.project_form.registering = false;
                match result {
                    Ok(ResultState::Registered(project)) => {
                        let index = shell
                            .snapshot
                            .projects
                            .iter()
                            .position(|item| item.id == project.id)
                            .unwrap_or(shell.snapshot.projects.len());
                        let follow = shell.project_form.follow_registration;
                        shell.dismiss_project_form();
                        shell.project_form = Form::default();
                        if let Some(item) = shell.snapshot.projects.get_mut(index) {
                            if item.removed {
                                for session in &mut shell.snapshot.sessions {
                                    if session.project_id == project.id {
                                        session.project_removed = false;
                                    }
                                }
                            }
                            *item = project.into();
                        } else {
                            shell.snapshot.projects.push(project.into());
                        }
                        if follow && shell.navigation_revision == navigation {
                            shell.reveal_project_navigation(index);
                            shell.select_project(index, cx);
                            shell.create_session(super::SessionCreation::New, cx);
                            if shell.overlay == Some(Overlay::Navigation) {
                                shell.overlay = None;
                            }
                        }
                    }
                    Ok(ResultState::Rejected(message)) => shell.project_form.error = Some(message),
                    Ok(ResultState::InvalidDirectory) => {
                        shell.project_form.error = Some(
                            shell
                                .tr(
                                    "请选择节点可以访问的已有文件夹。",
                                    "Choose an existing folder the node can access.",
                                )
                                .into(),
                        );
                        shell.select_project_field(Field::Path, cx);
                        shell.project_form.path.select_all();
                    }
                    Ok(ResultState::Unverified(lookup, message)) => {
                        shell.project_form.unverified = Some(lookup);
                        let missing = shell.tr(
                            "项目尚未出现在节点列表中。",
                            "The project is still missing from the node’s project list.",
                        );
                        shell.project_form.error = Some(message.unwrap_or_else(|| missing.into()));
                    }
                    Err(error) => {
                        let form = &mut shell.project_form;
                        form.unverified.get_or_insert_with(|| Lookup {
                            id: None,
                            path: form.path.text.trim().into(),
                        });
                        form.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn confirm_project_removal(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .snapshot
            .projects
            .get(index)
            .is_none_or(|project| project.removed)
        {
            return;
        }
        self.prepare_add_dialog(window);
        let cancel = cx.focus_handle();
        cancel.focus(window);
        self.project_form.removal = Some(Removal {
            project: index,
            focus: cx.focus_handle(),
            cancel,
            pending: false,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn dismiss_project_removal(&mut self, window: &mut Window) -> bool {
        let Some(removal) = &self.project_form.removal else {
            return false;
        };
        if !removal.pending {
            self.project_form.removal = None;
            self.focus_composer(window);
        }
        true
    }

    fn submit_project_removal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use work_core::api::SessionActivity::{AwaitingApproval, Running};
        let (Some(removal), Some(node)) = (&self.project_form.removal, &self.node) else {
            return;
        };
        if removal.pending {
            return;
        }
        let project = removal.project;
        let id = self.snapshot.projects[project].id.clone();
        let busy = self.creating_session.is_some()
            || self.session_fork.in_flight()
            || self
                .snapshot
                .sessions
                .iter()
                .enumerate()
                .any(|(index, session)| {
                    session.project_id == id
                        && matches!(
                            self.live_session_activity(index).or(session.activity),
                            Some(Running | AwaitingApproval)
                        )
                });
        if busy {
            let message = self.tr(
                "请等项目中的会话结束后再移除。",
                "Wait for the project’s conversations to finish before removing it.",
            );
            if let Some(removal) = &mut self.project_form.removal {
                removal.error = Some(message.into());
            }
            cx.notify();
            return;
        }
        let work = node.remove_project(id.clone());
        let removal = self
            .project_form
            .removal
            .as_mut()
            .expect("confirmed project removal");
        removal.pending = true;
        removal.error = None;
        removal.focus.focus(window);
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |shell, cx| {
                    if matches!(result, Ok(Ok(()))) {
                        shell.project_form.removal = None;
                        shell.apply_project_removal(project, &id, cx);
                        shell.focus_composer(window);
                    } else {
                        let message = match result {
                            Ok(Err(ClientError::Api { status, .. })) if matches!(status.as_u16(), 404 | 405 | 501) => shell.tr("此节点暂不支持移除项目，请升级节点。", "This node doesn’t support removing projects. Update the node.").to_owned(),
                            Ok(Err(error)) => error.to_string(),
                            Err(error) => error.to_string(),
                            Ok(Ok(())) => unreachable!(),
                        };
                        if let Some(removal) = &mut shell.project_form.removal {
                            removal.pending = false;
                            removal.error = Some(message);
                            removal.cancel.focus(window);
                        }
                    }
                    cx.notify();
                });
            });
        }).detach();
        cx.notify();
    }

    fn apply_project_removal(&mut self, index: usize, id: &str, cx: &mut Context<Self>) {
        if self
            .snapshot
            .projects
            .get(index)
            .is_none_or(|project| project.id != id)
        {
            return;
        }
        self.snapshot.projects[index].removed = true;
        for session in &mut self.snapshot.sessions {
            if session.project_id == id {
                session.project_removed = true;
                session.activity = None;
            }
        }
        self.session_catalog_revision = self.session_catalog_revision.wrapping_add(1);
        if self
            .creation_readback
            .as_ref()
            .is_some_and(|(project, _)| *project == index)
        {
            self.creation_readback = None;
            self.creation_error = None;
        }
        self.project_menu = None;
        self.session_menu = None;
        self.navigation.clear_project_preview();
        if self.project == Some(index)
            || self
                .session
                .is_some_and(|session| self.snapshot.sessions[session].project_removed)
        {
            let node = self.navigation_node_key();
            let next = self
                .snapshot
                .registered_projects()
                .find(|(_, project)| !self.preferences.navigation.archived(&node, &project.id))
                .map(|(index, _)| index);
            self.welcome_project_picker = false;
            self.set_project(next, cx);
            self.navigate_session(None, cx);
        }
    }

    pub(super) fn project_removal_dialog(&self, cx: &Context<Self>) -> Option<Div> {
        let removal = self.project_form.removal.as_ref()?;
        let project = self.snapshot.projects.get(removal.project)?;
        let palette = self.palette;
        let enabled = !removal.pending;
        let cancel = self
            .dialog_button(
                "cancel-remove-project",
                self.tr("取消", "Cancel"),
                enabled,
                false,
            )
            .track_focus(&removal.cancel)
            .tab_index(0)
            .tab_stop(enabled)
            .when(enabled, |button| {
                button.on_click(cx.listener(|shell, _, window, cx| {
                    shell.dismiss_project_removal(window);
                    cx.notify();
                }))
            });
        let label = if enabled {
            self.tr("移除项目", "Remove Project")
        } else {
            self.tr("正在移除…", "Removing…")
        };
        let submit = self
            .dialog_button("submit-remove-project", label, enabled, false)
            .text_color(palette.danger)
            .tab_index(0)
            .tab_stop(enabled)
            .when(enabled, |button| {
                button.on_click(cx.listener(|shell, _, window, cx| {
                    shell.submit_project_removal(window, cx);
                }))
            });
        let content = div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                self.text(project.name.clone(), 14.0, palette.text)
                    .truncate(),
            )
            .child(
                div().flex().flex_col().gap_1().children(
                    [
                        self.tr(
                            "项目将从此节点注销。",
                            "This will unregister the project from this node.",
                        ),
                        self.tr(
                            "项目目录和会话历史会保留。",
                            "The project folder and conversation history will be kept.",
                        ),
                        self.tr(
                            "重新添加同一目录可恢复访问。",
                            "Add the same folder to restore access.",
                        ),
                    ]
                    .map(|line| self.text(line, 13.0, palette.muted).w_full().flex_none()),
                ),
            )
            .when_some(removal.error.as_ref(), |body, error| {
                body.child(
                    self.text(error.clone(), 12.0, palette.danger)
                        .w_full()
                        .flex_none(),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_end()
                    .gap_2()
                    .child(cancel)
                    .child(submit),
            );
        Some(self.add_dialog(
            "remove-project-dialog",
            self.tr("移除项目？", "Remove Project?"),
            &removal.focus,
            content,
        ))
    }

    pub(super) fn open_project_rename(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_form.registering || self.project_form.unverified.is_some() {
            self.open_project_form(window, cx);
            return;
        }
        let project = &self.snapshot.projects[index];
        let mut name = Buffer::default();
        name.replace(None, &project.name);
        name.select_all();
        self.project_form = Form {
            rename: Some(project.id.clone()),
            name,
            ..Form::default()
        };
        self.open_project_form(window, cx);
    }

    fn submit_project_rename(&mut self, id: String, cx: &mut Context<Self>) {
        let invalid_name = self.tr(
            "请输入有效的项目名称（最多 50 字）。",
            "Enter a valid project name (up to 50 characters).",
        );
        let Some(node) = &self.node else { return };
        let form = &mut self.project_form;
        if !form.name.can_send()
            || form.name.text.trim().chars().count() > 50
            || form.name.text.chars().any(char::is_control)
        {
            form.error = Some(invalid_name.into());
            cx.notify();
            return;
        }
        let name = form.name.text.trim().to_owned();
        if self
            .snapshot
            .projects
            .iter()
            .any(|project| project.id == id && project.name == name)
        {
            self.dismiss_project_form();
            self.project_form = Form::default();
            cx.notify();
            return;
        }
        let work = node.rename_project(id, name);
        form.registering = true;
        form.error = None;
        cx.spawn(async move |this, cx| {
            let result = work.await.unwrap_or_else(|error| Err(error.to_string()));
            let _ = this.update(cx, |shell, cx| {
                shell.project_form.registering = false;
                match result {
                    Ok(project) => {
                        if let Some(item) = shell
                            .snapshot
                            .projects
                            .iter_mut()
                            .find(|item| item.id == project.id)
                        {
                            item.name = project.name;
                        }
                        shell.dismiss_project_form();
                        shell.project_form = Form::default();
                    }
                    Err(error) => shell.project_form.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_add_dialog(window);
        self.read_connection_history();
        let focus = cx.focus_handle();
        focus.focus(window);
        self.project_form.node_picker = Some(NodePicker { focus, error: None });
        cx.notify();
    }

    pub(super) fn close_project_node_picker(&mut self, window: &mut Window) -> bool {
        if self.project_form.node_picker.take().is_none() {
            return false;
        }
        self.focus_composer(window);
        true
    }

    pub(super) fn open_project_form_on_current_node(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.local_node_unavailable() {
            return;
        }
        if self.project_form.rename.is_some() && !self.project_form.registering {
            self.project_form = Form::default();
        }
        self.close_project_node_picker(window);
        self.open_project_form(window, cx);
    }

    pub(super) fn prepare_add_dialog(&mut self, window: &mut Window) {
        self.close_resource_catalog();
        if self.overlay == Some(Overlay::Navigation) {
            self.dismiss_drawer(window);
        }
        self.close_sidebar_display();
        self.dismiss_session_menu(window);
        self.project_menu = None;
        self.close_session_filter_menu();
        self.cancel_comment();
        if let Some(draft) = self.drafts.get_mut(&self.draft_key()) {
            draft.input.finish_composition();
        }
        self.input_dragging = false;
    }

    fn open_project_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_add_dialog(window);
        self.project_form.open = true;
        self.focus_composer(window);
        self.input_layout = None;
        cx.notify();
    }

    pub(super) fn sidebar_add_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let node_label = self.tr("添加节点", "Add Node");
        let project_label = self.tr("添加项目", "Add Project");
        let can_add_project = self.node.is_some();
        let shell = cx.entity().downgrade();
        Button::new("sidebar-add")
            .icon(IconName::Plus)
            .tooltip(self.tr("添加节点或项目", "Add Node or Project"))
            .tab_stop(self.navigation_keyboard_enabled())
            .small()
            .ghost()
            .dropdown_menu_with_anchor(gpui::Corner::TopRight, move |menu, _, _| {
                let add_node = shell.clone();
                let add_project = shell.clone();
                menu.item(
                    PopupMenuItem::new(node_label).on_click(move |_, window, cx| {
                        let add_node = add_node.clone();
                        window.defer(cx, move |window, cx| {
                            let _ =
                                add_node.update(cx, |shell, cx| shell.open_add_node(window, cx));
                        });
                    }),
                )
                .item(
                    PopupMenuItem::new(project_label)
                        .disabled(!can_add_project)
                        .on_click(move |_, window, cx| {
                            let add_project = add_project.clone();
                            window.defer(cx, move |window, cx| {
                                let _ = add_project
                                    .update(cx, |shell, cx| shell.open_add_project(window, cx));
                            });
                        }),
                )
            })
    }

    pub(super) fn project_node_picker(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let picker = self.project_form.node_picker.as_ref()?;
        let palette = self.palette;
        let windows = other_nodes(window, cx);
        let this_computer = self.tr("此电脑", "This Computer");
        let label = if self.node.as_ref().is_some_and(|node| node.is_local()) {
            this_computer
        } else {
            &self.snapshot.node
        };
        let row = |id, label: &str| {
            self.button(id, "")
                .w_full()
                .min_h(px(34.0))
                .justify_start()
                .gap_2()
                .tab_index(0)
                .focus(|row| row.bg(palette.hover))
                .child(
                    self.text(label.to_owned(), 13.0, palette.text)
                        .truncate()
                        .min_w_0(),
                )
        };
        let available = self.node.is_some() && !self.local_node_unavailable();
        let current = row(gpui::ElementId::from("project-node-current"), label)
            .child(
                self.text(self.tr("当前窗口", "Current Window"), 12.0, palette.muted)
                    .flex_none(),
            )
            .tab_stop(available)
            .when(!available, |row| row.opacity(0.5).cursor_default())
            .when(available, |row| {
                row.on_click(cx.listener(|shell, _, window, cx| {
                    shell.open_project_form_on_current_node(window, cx);
                }))
            });
        let connected = windows.iter().enumerate().filter_map(|(index, node)| {
            let label = if node.local {
                this_computer
            } else {
                node.address.as_deref()?
            };
            let handle = node.window;
            Some(
                row(("project-node-open", index).into(), label).on_click(cx.listener(
                    move |shell, _, window, cx| {
                        if open_project_in_window(handle, cx) {
                            shell.close_project_node_picker(window);
                        } else {
                            let error = shell.tr(
                                "无法在该节点打开项目表单，请检查目标窗口。",
                                "Can't open the project form on this node. Check its window.",
                            );
                            if let Some(picker) = &mut shell.project_form.node_picker {
                                picker.error = Some(error);
                            }
                        }
                        cx.notify();
                    },
                )),
            )
        });
        let recent = self
            .node_connection
            .history
            .recent
            .iter()
            .enumerate()
            .filter_map(|(index, address)| {
                if self.is_current_node(address, None)
                    || windows
                        .iter()
                        .any(|node| node.address.as_ref() == Some(address))
                {
                    return None;
                }
                let target = address.clone();
                Some(
                    row(("project-node-recent", index).into(), address)
                        .child(
                            self.text(self.tr("最近连接", "Recent"), 12.0, palette.muted)
                                .flex_none(),
                        )
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            shell.close_project_node_picker(window);
                            shell.connect_project_node(target.clone(), window, cx);
                        })),
                )
            });
        let content = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.text(
                self.tr("选择项目所在的节点", "Choose the node for this project"),
                13.0,
                palette.muted,
            ))
            .child(
                div()
                    .id("project-node-list")
                    .max_h(px(240.0))
                    .overflow_y_scroll()
                    .child(current)
                    .children(connected)
                    .children(recent),
            )
            .when_some(picker.error, |body, error| {
                body.child(self.text(error, 12.0, palette.danger))
            })
            .child(
                div().flex().justify_end().child(
                    self.dialog_button(
                        "cancel-project-node-picker",
                        self.tr("取消", "Cancel"),
                        true,
                        false,
                    )
                    .tab_index(0)
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.close_project_node_picker(window);
                        cx.notify();
                    })),
                ),
            );
        Some(self.add_dialog(
            "project-node-picker",
            self.tr("添加项目", "Add Project"),
            &picker.focus,
            content,
        ))
    }

    pub(super) fn add_dialog(
        &self,
        id: &'static str,
        title: &'static str,
        focus: &FocusHandle,
        content: Div,
    ) -> Div {
        let palette = self.palette;
        let scope = focus.clone();
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::rgba(0x00000039))
            .flex()
            .items_center()
            .justify_center()
            .px_4()
            .child(
                div()
                    .id(id)
                    .track_focus(focus)
                    .tab_group()
                    .w_full()
                    .max_w(px(450.0))
                    .max_h_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .bg(palette.bg)
                    .border_1()
                    .border_color(palette.line)
                    .rounded(px(12.0))
                    .shadow_lg()
                    .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                        let key = &event.keystroke;
                        if key.key == "tab"
                            && !key.modifiers.platform
                            && !key.modifiers.control
                            && !key.modifiers.alt
                        {
                            let initial = window.focused(cx);
                            loop {
                                if key.modifiers.shift {
                                    window.focus_prev();
                                } else {
                                    window.focus_next();
                                }
                                if scope.contains_focused(window, cx)
                                    || window.focused(cx) == initial
                                {
                                    break;
                                }
                            }
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                    })
                    .child(
                        self.text(title, 15.0, palette.text)
                            .font_weight(gpui::FontWeight::SEMIBOLD),
                    )
                    .child(content),
            )
    }

    pub(super) fn render_project_form(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let form = &self.project_form;
        let local = self.node.as_ref().is_some_and(|node| node.is_local());
        let renaming = form.rename.is_some();
        let heading = if renaming {
            self.tr("重命名项目", "Rename Project")
        } else {
            self.tr("添加项目", "Add Project")
        };
        let mut fields = Vec::new();
        for (field, label) in [
            (Field::Name, self.tr("名称", "Name")),
            (Field::Path, self.tr("项目路径", "Project Path")),
        ] {
            if renaming && field == Field::Path {
                continue;
            }
            let buffer = form.field(field);
            let active = form.editable() && form.field == field;
            let value = if buffer.text.is_empty() {
                field.placeholder(self)
            } else {
                &buffer.text
            };
            let field_box = div()
                .id(label)
                .flex()
                .flex_col()
                .flex_1()
                .justify_center()
                .min_w_0()
                .min_h(px(36.0))
                .border_1()
                .rounded(px(6.0))
                .border_color(palette.strong_line)
                .px(px(5.0))
                .py(px(5.0))
                .when(active, |field_box| field_box.child(self.input_element(cx)))
                .when(!active, |field_box| {
                    field_box
                        .cursor(gpui::CursorStyle::IBeam)
                        .child(
                            self.text(
                                value.to_owned(),
                                13.0,
                                if buffer.text.is_empty() {
                                    palette.muted
                                } else {
                                    palette.text
                                },
                            )
                            .line_height(px(24.0))
                            .px_1()
                            .truncate(),
                        )
                        .when(form.editable(), |field_box| {
                            field_box.on_click(cx.listener(move |shell, _, window, cx| {
                                shell.select_project_field(field, cx);
                                shell.focus_composer(window);
                            }))
                        })
                });
            fields.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.text(label, 13.0, palette.text))
                    .child(div().flex().items_center().gap_2().child(field_box).when(
                        field == Field::Path,
                        |row| {
                            let enabled = form.editable() && form.browsing.is_none();
                            let path = buffer.text.trim().to_owned();
                            row.child(
                                self.dialog_button(
                                    "browse-project-folders",
                                    if local {
                                        self.tr("选择文件夹", "Choose Folder")
                                    } else {
                                        self.tr("浏览节点目录", "Browse Node Folders")
                                    },
                                    enabled,
                                    false,
                                )
                                .child(crate::icons::icon("folder", 14.0, palette.muted))
                                .flex_row_reverse()
                                .when(enabled, |button| {
                                    button.on_click(cx.listener(move |shell, _, _, cx| {
                                        if local {
                                            shell.choose_local_project_folder(cx);
                                        } else {
                                            shell.browse_project_folders(path.clone(), cx);
                                        }
                                    }))
                                }),
                            )
                        },
                    )),
            );
        }
        let close = cx.listener(|shell, _, _, cx| {
            shell.dismiss_project_form();
            cx.notify();
        });
        let label = if form.registering {
            self.tr("正在核对…", "Verifying…")
        } else if form.unverified.is_some() {
            self.tr("核对项目列表", "Verify Project List")
        } else if renaming {
            self.tr("保存名称", "Save Name")
        } else {
            self.tr("添加项目", "Add Project")
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::rgba(0x00000039))
            .flex()
            .items_center()
            .justify_center()
            .px_4()
            .child(
                div()
                    .id("project-form")
                    .flex()
                    .flex_col()
                    .gap_3()
                    .w_full()
                    .max_w(px(450.0))
                    .max_h_full()
                    .overflow_y_scroll()
                    .p_4()
                    .bg(palette.bg)
                    .border_1()
                    .border_color(palette.line)
                    .rounded(px(12.0))
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                self.text(heading, 15.0, palette.text)
                                    .font_weight(gpui::FontWeight::SEMIBOLD),
                            )
                            .child(
                                self.icon_button("close-add-project", "x", 30.0)
                                    .h(px(30.0))
                                    .on_click(close),
                            ),
                    )
                    .when(!renaming, |dialog| {
                        dialog.child(self.text(
                            self.tr("将已有项目加入工作台，添加后即可开始对话。", "Add an existing project to start a conversation."),
                            12.0,
                            palette.muted,
                        ))
                    })
                    .children(fields.drain(..1))
                    .when(!renaming, |dialog| {
                        dialog.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(self.text(self.tr("所属节点", "Node"), 13.0, palette.text))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .h(px(34.0))
                                        .px(px(9.0))
                                        .border_1()
                                        .border_color(palette.line)
                                        .rounded(px(6.0))
                                        .bg(palette.subtle)
                                        .child(
                                            self.text(
                                                if local {
                                                    self.tr("此电脑", "This Computer").into()
                                                } else {
                                                    self.snapshot.node.clone()
                                                },
                                                13.0,
                                                palette.muted,
                                            )
                                            .truncate(),
                                        ),
                                ),
                        )
                    })
                    .children(fields)
                    .when(form.browsing.is_some(), |dialog| {
                        dialog.child(self.text(
                            if local {
                                self.tr("正在选择文件夹…", "Choosing a folder…")
                            } else {
                                self.tr("正在读取节点目录…", "Reading node folders…")
                            },
                            12.0,
                            palette.muted,
                        ))
                    })
                    .when_some(form.folders.as_ref(), |dialog, folders| {
                        let path = folders.path.clone();
                        dialog
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        self.text(path.clone(), 12.0, palette.muted)
                                            .truncate()
                                            .flex_1(),
                                    )
                                    .child(
                                        self.button("use-project-folder", self.tr("使用此目录", "Use This Folder")).on_click(
                                            cx.listener(move |shell, _, _, cx| {
                                                shell.project_form.path = Buffer::default();
                                                shell.project_form.path.replace(None, &path);
                                                shell.project_form.folders = None;
                                                shell.select_project_field(Field::Path, cx);
                                            }),
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("project-folders")
                                    .flex()
                                    .flex_col()
                                    .max_h(px(135.0))
                                    .overflow_y_scroll()
                                    .children(folders.folders.iter().enumerate().map(
                                        |(index, folder)| {
                                            let path = folder.path.clone();
                                            self.button(
                                                ("open-project-folder", index),
                                                &folder.name,
                                            )
                                            .justify_start()
                                            .on_click(
                                                cx.listener(move |shell, _, _, cx| {
                                                    shell.browse_project_folders(path.clone(), cx)
                                                }),
                                            )
                                        },
                                    )),
                            )
                    })
                    .when(form.unverified.is_some(), |dialog| {
                        dialog.child(self.text(
                            self.tr("添加结果待确认。可重新核对节点列表。", "The result is pending confirmation. You can check the node’s project list."),
                            12.0,
                            palette.muted,
                        ))
                    })
                    .when_some(form.error.as_ref(), |dialog, error| {
                        dialog.child(self.text(error.clone(), 12.0, palette.danger))
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                self.dialog_button("cancel-add-project", self.tr("取消", "Cancel"), true, false)
                                    .on_click(cx.listener(|shell, _, _, cx| {
                                        shell.dismiss_project_form();
                                        cx.notify();
                                    })),
                            )
                            .when(form.unverified.is_some() && !form.registering, |actions| {
                                actions.child(self.dialog_button(
                                    "edit-unverified-project", self.tr("修改信息", "Edit Details"), true, false,
                                ).on_click(cx.listener(|shell, _, window, cx| {
                                    shell.project_form.unverified = None;
                                    shell.project_form.error = None;
                                    shell.select_project_field(Field::Path, cx);
                                    shell.focus_composer(window);
                                })))
                            })
                            .child({
                                let enabled = !form.registering && form.browsing.is_none();
                                self.dialog_button("submit-add-project", label, enabled, true)
                                    .when(enabled, |button| {
                                        button.on_click(cx.listener(|shell, _, _, cx| {
                                            shell.submit_project_form(cx)
                                        }))
                                    })
                            }),
                    ),
            )
    }
}
