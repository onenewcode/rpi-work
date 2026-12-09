//! Resource selection for projects and existing conversations.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    Context, Div, FocusHandle, FontWeight, PathPromptOptions, Stateful, Task, Window, div, point,
    prelude::*, px,
};
use rpi_extcore::reply::ReplyKind;
use work_client::{ClientError, LocalError};
use work_core::api::{
    NativeApply, NativeCatalog, NativeKind, NativeOperationStatus, NativeProjectResources,
    NativeReadiness, NativeReference, NativeResource, NativeScope, NativeSelection,
    NativeSessionResources, NativeTools,
};
use work_viewmodel::resources::catalog::display_name;

use super::{ProjectTarget, Shell};
use crate::data::{AbortRead, ProjectResourceWrite, ResourceManagement, SessionResourceWrite};
use crate::icons::icon;

#[derive(Default)]
pub(super) struct Activity {
    pending: Option<Task<()>>,
    importing: Option<Task<()>>,
    uncertain: HashMap<(String, String), NativeApply>,
}

pub(super) struct ProjectDefaults {
    pub(super) target: ProjectTarget,
    pending: Option<Task<()>>,
    saved: Option<NativeProjectResources>,
    kind: NativeKind,
    draft: NativeSelection,
    notice: Option<(bool, String)>,
}

impl ProjectDefaults {
    fn new(target: ProjectTarget) -> Self {
        Self {
            target,
            pending: None,
            saved: None,
            kind: NativeKind::Package,
            draft: empty_selection(),
            notice: None,
        }
    }
}

pub(super) struct Form {
    pub(super) project: String,
    session: String,
    name: String,
    back: FocusHandle,
    kind: NativeKind,
    pending: Option<Task<()>>,
    baseline: Option<NativeSessionResources>,
    draft: NativeSelection,
    notice: Option<(bool, String)>,
    import_status: Option<(bool, String)>,
}

impl Form {
    pub(super) fn focus_back(&self, window: &mut Window) {
        self.back.focus(window);
    }

    fn accept(&mut self, state: NativeSessionResources, reset_draft: bool) {
        if reset_draft
            || self.baseline.as_ref().is_none_or(|previous| {
                revision(previous) != revision(&state) || !self.changed(previous)
            })
        {
            self.draft = saved_selection(&state).unwrap_or_else(empty_selection);
        }
        self.baseline = Some(state);
    }

    fn changed(&self, baseline: &NativeSessionResources) -> bool {
        saved_selection(baseline).is_some_and(|saved| saved != self.draft)
    }
}

fn revision(state: &NativeSessionResources) -> u64 {
    state
        .configuration
        .as_ref()
        .map_or(0, |saved| saved.revision)
}

fn saved_selection(state: &NativeSessionResources) -> Option<NativeSelection> {
    let Some(saved) = &state.configuration else {
        return Some(empty_selection());
    };
    let desired = &saved.desired;
    // Unresolved identities stay visible and prevent saving until explicitly replaced or removed.
    let reference = |entry: &NativeReference| {
        entry
            .reference
            .clone()
            .unwrap_or_else(|| format!("unresolved:{}", entry.identity))
    };
    Some(NativeSelection {
        main_package: desired
            .main_package
            .as_ref()
            .map_or_else(String::new, reference),
        package_instructions: desired.package_instructions.clone(),
        skills: desired.skills.iter().map(reference).collect(),
        extensions: desired.extensions.iter().map(reference).collect(),
        tools: desired.tools.clone(),
        supplementary_instructions: desired.supplementary_instructions.clone()?,
    })
}

fn settled_request(state: &NativeSessionResources, request: &NativeApply) -> bool {
    revision(state) > request.expected_revision
        || state.operations.iter().any(|op| {
            op.operation_id == request.operation_id && op.status != NativeOperationStatus::Pending
        })
}

fn applied_request(state: &NativeSessionResources, request: &NativeApply) -> bool {
    request.expected_revision.checked_add(1) == Some(revision(state))
        && saved_selection(state).as_ref() == Some(&request.target)
        && state.operations.iter().any(|op| {
            op.operation_id == request.operation_id
                && op.status == NativeOperationStatus::Applied
                && op.expected_revision == request.expected_revision
                && op.result_revision == Some(revision(state))
        })
}

fn empty_selection() -> NativeSelection {
    NativeSelection {
        main_package: String::new(),
        package_instructions: Vec::new(),
        skills: Vec::new(),
        extensions: Vec::new(),
        tools: NativeTools::Default {},
        supplementary_instructions: String::new(),
    }
}

const RESOURCE_KINDS: [NativeKind; 3] = [
    NativeKind::Package,
    NativeKind::Skill,
    NativeKind::Extension,
];

fn selected_references(selection: &NativeSelection, kind: NativeKind) -> &[String] {
    match kind {
        NativeKind::Package => std::slice::from_ref(&selection.main_package),
        NativeKind::Skill => &selection.skills,
        NativeKind::Extension => &selection.extensions,
    }
}

fn choose_resource(
    draft: &mut NativeSelection,
    saved: Option<&NativeSelection>,
    kind: NativeKind,
    reference: &str,
) {
    let references = match kind {
        NativeKind::Package => {
            draft.main_package = reference.to_owned();
            draft.package_instructions = saved
                .filter(|base| base.main_package == reference)
                .map_or_else(Vec::new, |base| base.package_instructions.clone());
            return;
        }
        NativeKind::Skill => &mut draft.skills,
        NativeKind::Extension => &mut draft.extensions,
    };
    if let Some(index) = references.iter().position(|value| value == reference) {
        references.remove(index);
    } else {
        references.push(reference.to_owned());
    }
}

fn selection_available(catalog: &NativeCatalog, selection: &NativeSelection) -> bool {
    RESOURCE_KINDS.into_iter().all(|kind| {
        selected_references(selection, kind)
            .iter()
            .all(|reference| available(catalog, kind, reference))
    })
}

fn resource_operation_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "gpui-{}-{now}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn confirmed_project_selection(state: &NativeProjectResources, request: &NativeApply) -> bool {
    request.expected_revision.checked_add(1) == Some(state.revision)
        && state.selection.as_ref() == Some(&request.target)
}

fn project_defaults_unsupported(error: &ClientError) -> bool {
    matches!(
        error,
        ClientError::Unsupported { .. }
            | ClientError::Local(
                LocalError::Unsupported(_)
                    | LocalError::Service {
                        kind: ReplyKind::Unsupported,
                        ..
                    }
            )
    ) || matches!(error, ClientError::Api { status, .. } if matches!(status.as_u16(), 404 | 405 | 501))
}

fn project_defaults_conflict(error: &ClientError) -> bool {
    matches!(
        error,
        ClientError::Local(LocalError::Service {
            kind: ReplyKind::Conflict,
            ..
        })
    ) || matches!(error, ClientError::Api { status, .. } if status.as_u16() == 409)
}

fn selectable(resource: &NativeResource) -> bool {
    let facts = &resource.facts;
    facts["installed"] == true
        && facts["ownership"] == "resource"
        && facts["recordedDigest"]
            .as_str()
            .is_some_and(|digest| facts["observed"]["sha256"] == digest)
        && match resource.kind {
            NativeKind::Package => facts["selectable"]["main_package"].is_object(),
            NativeKind::Skill => facts["selectable"]["skills"][0].is_string(),
            NativeKind::Extension => facts["selectable"]["extensions"][0].is_string(),
        }
}

fn available(catalog: &NativeCatalog, kind: NativeKind, reference: &str) -> bool {
    catalog
        .resources
        .iter()
        .any(|entry| entry.kind == kind && entry.reference == reference && selectable(entry))
}

fn rejected(error: &ClientError) -> bool {
    match error {
        ClientError::Unsupported { .. }
        | ClientError::Local(
            LocalError::InvalidInput(_) | LocalError::NotFound(_) | LocalError::Unsupported(_),
        ) => true,
        ClientError::Api { status, .. } => {
            matches!(status.as_u16(), 400 | 401 | 403 | 404 | 409 | 413 | 422)
        }
        ClientError::Local(LocalError::Service { kind, .. }) => matches!(
            kind,
            ReplyKind::InvalidInput
                | ReplyKind::AccessDenied
                | ReplyKind::Conflict
                | ReplyKind::NotFound
                | ReplyKind::Unsupported
                | ReplyKind::LimitExceeded
        ),
        _ => false,
    }
}

impl Shell {
    fn configuration_catalog(&self) -> Option<&NativeCatalog> {
        self.resource_settings.catalog.as_ref()?.as_ref().ok()
    }

    pub(super) fn resource_configuration_button(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        self.resource_project_target()?;
        Some(
            self.resource_action_button(
                "project-resource-configuration",
                self.tr("资源配置", "Resource Configuration"),
            )
            .on_click(cx.listener(|shell, _, window, cx| {
                if shell.resource_search.buffer.is_committed() {
                    shell.open_project_resource_settings(window, cx);
                }
            })),
        )
    }

    pub(in crate::shell) fn open_project_resource_configuration(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.node.is_none()
            || !self.navigation_keyboard_enabled()
            || self.composer_is_marked()
            || self.snapshot.projects.get(index).is_none()
        {
            return;
        }
        let project = self.snapshot.projects[index].id.clone();
        self.open_project_resource_settings(window, cx);
        self.open_project_resource_form(&project, window, cx);
    }

    pub(super) fn open_project_resource_form(
        &mut self,
        project: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.node.is_none()
            || !self
                .snapshot
                .projects
                .iter()
                .any(|entry| entry.id == project)
        {
            return;
        }
        let target = ProjectTarget {
            node: self.navigation_node_key(),
            project: project.to_owned(),
        };
        self.resource_settings.configuration_form = None;
        self.resource_settings.project_defaults = Some(ProjectDefaults::new(target));
        self.begin_resource_edit(window, cx);
        self.read_project_resource_defaults(cx);
    }

    fn begin_resource_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.resource_settings.pending = None;
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.focus_settings_title(window);
        self.read_resource_catalog(cx);
    }

    fn read_project_resource_defaults(&mut self, cx: &mut Context<Self>) {
        let panel = &mut self.resource_settings;
        let (Some(node), Some(form)) = (&self.node, &mut panel.project_defaults) else {
            return;
        };
        if form.pending.is_some() || panel.project_default_writes.contains_key(&form.target) {
            return;
        }
        let target = form.target.clone();
        let read = node.read_project_resources(target.project.clone());
        let cancel = AbortRead(read.abort_handle());
        form.notice = None;
        form.pending = Some(cx.spawn(async move |this, cx| {
            let _cancel = cancel;
            let result = read.await;
            let _ =
                this.update(cx, |shell, cx| {
                    if shell.resource_project_target().as_ref() != Some(&target) {
                        return;
                    }
                    let (saved, notice) = match result {
                    Ok(Ok(saved)) => (Some(saved), None),
                    Ok(Err(error)) if project_defaults_unsupported(&error) => (
                        None,
                        Some(shell.tr(
                            "当前节点不支持项目资源配置。",
                            "This node does not support project resource configuration.",
                        ).to_owned()),
                    ),
                    Ok(Err(error)) => (None, Some(error.to_string())),
                    Err(error) => (None, Some(error.to_string())),
                };
                    if let Some(form) = shell.resource_settings.project_defaults.as_mut() {
                        form.pending = None;
                        form.draft = saved
                            .as_ref()
                            .and_then(|state| state.selection.clone())
                            .unwrap_or_else(empty_selection);
                        form.saved = saved;
                        form.notice = notice.map(|notice| (false, notice));
                        cx.notify();
                    }
                });
        }));
        cx.notify();
    }

    fn project_resource_choice<'a>(
        &self,
        form: &'a ProjectDefaults,
    ) -> Option<&'a NativeProjectResources> {
        let saved = form.saved.as_ref()?;
        let catalog = self.configuration_catalog()?;
        if form.pending.is_some()
            || self.resource_project_target().as_ref() != Some(&form.target)
            || self
                .resource_settings
                .project_default_writes
                .contains_key(&form.target)
            || self.resource_install_in_progress()
            || saved.selection.as_ref() == Some(&form.draft)
            || !selection_available(catalog, &form.draft)
        {
            return None;
        }
        Some(saved)
    }

    fn save_project_resources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(form), Some(node)) = (&self.resource_settings.project_defaults, &self.node)
        else {
            return;
        };
        let Some(saved) = self.project_resource_choice(form) else {
            return;
        };
        let request = NativeApply {
            expected_revision: saved.revision,
            operation_id: resource_operation_id(),
            target: form.draft.clone(),
            supersedes_operation_id: None,
        };
        let target = form.target.clone();
        let write = node.write_project_resources(target.project.clone(), request.clone());
        self.focus_settings_title(window);
        self.resource_settings.project_default_writes.insert(
            target.clone(),
            cx.spawn(async move |this, cx| {
                let result = write.await.ok();
                let _ = this.update(cx, |shell, cx| {
                    shell.finish_project_resource_save(&target, &request, result, cx);
                });
            }),
        );
        cx.notify();
    }

    fn finish_project_resource_save(
        &mut self,
        target: &ProjectTarget,
        request: &NativeApply,
        result: Option<ProjectResourceWrite>,
        cx: &mut Context<Self>,
    ) {
        self.resource_settings.project_default_writes.remove(target);
        if self.resource_project_target().as_ref() != Some(target) {
            return;
        }
        let observed = result.as_ref().and_then(|write| write.observed.as_ref());
        let error = result
            .as_ref()
            .and_then(|write| write.receipt.as_ref().err());
        let confirmed = observed.is_some_and(|state| confirmed_project_selection(state, request));
        let conflict = error.is_some_and(project_defaults_conflict)
            || observed.is_some_and(|state| state.revision != request.expected_revision);
        let message = if confirmed {
            self.tr(
                "项目资源配置已保存。",
                "Project resource configuration saved.",
            )
            .to_owned()
        } else if conflict && observed.is_some() {
            self.tr(
                "保存发生冲突。已读取节点上的最新配置，请重新选择。",
                "The save conflicted with another change. The latest node settings are shown. Choose again.",
            ).to_owned()
        } else if let Some(error) = error.filter(|error| observed.is_some() && rejected(error)) {
            error.to_string()
        } else {
            self.tr(
                "无法确认保存结果。请刷新后查看节点上的配置。",
                "The save could not be confirmed. Reload to check the node's settings.",
            )
            .to_owned()
        };
        if let Some(form) = self
            .resource_settings
            .project_defaults
            .as_mut()
            .filter(|form| &form.target == target)
        {
            form.saved = result.and_then(|write| write.observed);
            if confirmed || conflict {
                form.draft = form
                    .saved
                    .as_ref()
                    .and_then(|state| state.selection.clone())
                    .unwrap_or_else(empty_selection);
            }
            form.notice = Some((confirmed, message));
            cx.notify();
        }
    }

    pub(super) fn project_resource_form(
        &self,
        form: &ProjectDefaults,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let name = self
            .snapshot
            .projects
            .iter()
            .find(|project| project.id == form.target.project)
            .map_or(form.target.project.as_str(), |project| {
                project.name.as_str()
            });
        let saving = self
            .resource_settings
            .project_default_writes
            .contains_key(&form.target);
        let busy = saving || form.pending.is_some() || self.resource_settings.pending.is_some();
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .min_w_0()
            .child(self.resource_editor_toolbar(
                !busy,
                |shell, _, window, cx| {
                    shell.focus_settings_title(window);
                    shell.read_project_resource_defaults(cx);
                    shell.read_resource_catalog(cx);
                },
                cx,
            ))
            .child(
                self.text(name.to_owned(), 18.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate(),
            )
            .child(self.text(
                self.tr(
                    "此配置用于在该项目中新建的会话。",
                    "This configuration is used for new conversations in this project.",
                ),
                13.0,
                palette.muted,
            ));
        if busy {
            return body.child(self.text(
                if saving {
                    self.tr(
                        "正在保存并核对项目资源…",
                        "Saving and checking project resources…",
                    )
                } else {
                    self.tr("正在读取项目资源…", "Loading project resources…")
                },
                13.0,
                palette.muted,
            ));
        }
        let body = body.when_some(form.notice.as_ref(), |body, (success, message)| {
            body.child(self.text(
                message.clone(),
                13.0,
                if *success {
                    palette.success
                } else {
                    palette.danger
                },
            ))
        });
        let (Some(saved), Some(catalog)) = (&form.saved, self.configuration_catalog()) else {
            return body.child(self.text(
                self.tr(
                    "无法读取项目配置或节点目录。",
                    "Could not load project resources or the node catalog.",
                ),
                13.0,
                palette.danger,
            ));
        };
        let can_save = self.project_resource_choice(form).is_some();
        body.when_some(saved.diagnostic.as_ref(), |body, error| {
            body.child(self.text(error.clone(), 13.0, palette.danger))
        })
        .child(self.configuration_kind_tabs(form.kind, cx))
        .child(self.configuration_choices(catalog, form.kind, &form.draft, cx))
        .child(
            div().flex().justify_end().child(
                self.resource_confirm_button(
                    "save-project-resources",
                    self.tr("保存项目配置", "Save Project Resources"),
                    can_save,
                )
                .when(can_save, |button| {
                    button.on_click(cx.listener(|shell, _, window, cx| {
                        shell.save_project_resources(window, cx);
                    }))
                }),
            ),
        )
    }

    pub(super) fn resource_session_list(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        if self.node.is_none() || self.snapshot.registered_projects().next().is_none() {
            let label = if self.node.is_none() {
                self.tr(
                    "连接节点后可查看项目和会话。",
                    "Connect to a node to see its projects and conversations.",
                )
            } else {
                self.tr("当前节点暂无项目。", "This node has no projects yet.")
            };
            return div().child(self.text(label, 13.0, palette.muted));
        }
        let mut sessions: HashMap<&str, Vec<_>> = HashMap::new();
        for session in self
            .snapshot
            .sessions
            .iter()
            .filter(|session| session.visible())
        {
            sessions
                .entry(&session.project_id)
                .or_default()
                .push(session);
        }
        let node = self.navigation_node_key();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(self.snapshot.registered_projects().map(|(_, project)| {
                let id = project.id.clone();
                let mut conversations = sessions.remove(id.as_str()).unwrap_or_default();
                let target = ProjectTarget {
                    node: node.clone(),
                    project: id.clone(),
                };
                let expanded = self
                    .resource_settings
                    .expanded_configuration_projects
                    .contains(&target);
                let heading = self.resource_project_heading(
                    &project.name,
                    conversations.len(),
                    expanded,
                    target,
                    cx,
                );
                if expanded {
                    conversations.sort_by_key(|session| std::cmp::Reverse(session.updated_at));
                } else {
                    conversations.clear();
                }
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(palette.line)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .child(heading)
                            .child(
                                self.resource_target_button(gpui::SharedString::from(format!(
                                    "project-config-{id}"
                                )))
                                .on_click(cx.listener(
                                    move |shell, _, window, cx| {
                                        shell.open_project_resource_form(&id, window, cx)
                                    },
                                )),
                            ),
                    )
                    .children(conversations.into_iter().map(|session| {
                        let id = session.id.clone();
                        let title = if session.title.is_empty() {
                            self.tr("未命名会话", "Untitled conversation").to_owned()
                        } else {
                            session.title.clone()
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .pl_8()
                            .pr_3()
                            .py_1()
                            .border_t_1()
                            .border_color(palette.line)
                            .child(
                                self.text(title, 13.0, palette.text)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                            .child(
                                self.resource_target_button(gpui::SharedString::from(format!(
                                    "session-config-{id}"
                                )))
                                .on_click(cx.listener(
                                    move |shell, _, window, cx| {
                                        shell.open_session_resource_configuration(&id, window, cx)
                                    },
                                )),
                            )
                    }))
            }))
    }

    fn resource_project_heading(
        &self,
        name: &str,
        count: usize,
        expanded: bool,
        target: ProjectTarget,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let palette = self.palette;
        let caption = match count {
            0 => self.tr("暂无会话", "No conversations yet").to_owned(),
            1 => self.tr("1 条会话", "1 conversation").to_owned(),
            count => format!("{count}{}", self.tr(" 条会话", " conversations")),
        };
        let heading = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .when(count > 0, |heading| {
                heading.child(
                    icon(
                        if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        12.0,
                        palette.muted,
                    )
                    .flex_none(),
                )
            })
            .child(icon("folder", 16.0, palette.muted).flex_none())
            .child(
                self.text(name.to_owned(), 15.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .child(self.text(caption, 12.0, palette.muted).flex_none());
        if count == 0 {
            return heading.pl(px(28.0)).pr_2().into_any_element();
        }
        self.button(
            gpui::SharedString::from(format!("resource-project-{}", target.project)),
            "",
        )
        .flex_1()
        .min_w_0()
        .h(px(36.0))
        .tab_index(0)
        .focus(|button| button.bg(palette.hover))
        .child(heading)
        .on_click(cx.listener(move |shell, _, _, cx| {
            let projects = &mut shell.resource_settings.expanded_configuration_projects;
            if !projects.remove(&target) {
                projects.insert(target.clone());
            }
            cx.notify();
        }))
        .into_any_element()
    }

    fn resource_target_button(&self, id: impl Into<gpui::ElementId>) -> Stateful<Div> {
        self.configuration_button(id, "")
            .flex_none()
            .gap_1()
            .child(icon("settings", 14.0, self.palette.muted))
            .child(self.text(self.tr("配置", "Configure"), 13.0, self.palette.text))
    }

    pub(in crate::shell) fn open_session_resource_configuration(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self
            .snapshot
            .sessions
            .iter()
            .find(|session| session.id == id && session.visible())
        else {
            return;
        };
        self.resource_settings.configuration_form = Some(Form {
            project: session.project_id.clone(),
            session: session.id.clone(),
            name: if session.title.is_empty() {
                self.tr("未命名会话", "Untitled conversation").to_owned()
            } else {
                session.title.clone()
            },
            back: cx.focus_handle().tab_stop(false),
            kind: NativeKind::Package,
            pending: None,
            baseline: None,
            draft: empty_selection(),
            notice: None,
            import_status: None,
        });
        self.begin_resource_edit(window, cx);
        self.read_resource_configuration(cx);
    }

    pub(in crate::shell) fn return_to_resource_sessions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let session = self.resource_settings.configuration_form.take();
        let project = self.resource_settings.project_defaults.take();
        if session.is_none() && project.is_none() {
            return false;
        }
        self.resource_settings.pending = None;
        self.resource_settings.catalog = None;
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.focus_settings_title(window);
        self.resume_resource_uninstall(cx);
        cx.notify();
        true
    }

    fn read_resource_configuration(&mut self, cx: &mut Context<Self>) {
        let node_key = self.navigation_node_key();
        let panel = &mut self.resource_settings;
        let (Some(form), Some(node)) = (&mut panel.configuration_form, &self.node) else {
            return;
        };
        if form.pending.is_some()
            || panel.configuration.pending.is_some()
            || panel.configuration.importing.is_some()
        {
            cx.notify();
            return;
        }
        let key = (node_key, form.session.clone());
        let focus = form.back.clone();
        let read = node.read_session_resources(key.1.clone());
        let cancel = AbortRead(read.abort_handle());
        form.pending = Some(cx.spawn(async move |this, cx| {
            let _cancel = cancel;
            let result = read
                .await
                .map_err(|error| error.to_string())
                .and_then(|state| state.map_err(|error| error.to_string()));
            let _ = this.update(cx, |shell, cx| {
                if shell.navigation_node_key() != key.0 {
                    return;
                }
                let panel = &mut shell.resource_settings;
                let Some(form) = panel
                    .configuration_form
                    .as_mut()
                    .filter(|form| form.back == focus)
                else {
                    return;
                };
                form.pending = None;
                let mut rebind = false;
                match result {
                    Ok(state) => {
                        rebind = form.baseline.as_ref().is_some_and(|previous| {
                            previous.generation != state.generation && state.generation.is_some()
                        });
                        if let Some(request) = panel.configuration.uncertain.get(&key)
                            && settled_request(&state, request)
                        {
                            rebind |= applied_request(&state, request);
                            panel.configuration.uncertain.remove(&key);
                        }
                        form.accept(state, false);
                        form.notice = None;
                    }
                    Err(error) => {
                        form.baseline = None;
                        form.notice = Some((false, error));
                    }
                }
                if rebind {
                    shell.rebind_resource_session(&key.1, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn open_legacy_resource_session(&mut self, cx: &mut Context<Self>) {
        let (Some(form), Some(node)) = (&mut self.resource_settings.configuration_form, &self.node)
        else {
            return;
        };
        if form.pending.is_some() {
            return;
        }
        let focus = form.back.clone();
        let open = node.open_resource_session(form.session.clone());
        form.pending = Some(cx.spawn(async move |this, cx| {
            let result = open
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let _ = this.update(cx, |shell, cx| {
                let Some(form) = shell
                    .resource_settings
                    .configuration_form
                    .as_mut()
                    .filter(|form| form.back == focus)
                else {
                    return;
                };
                form.pending = None;
                match result {
                    Ok(_) => shell.read_resource_configuration(cx),
                    Err(error) => form.notice = Some((false, error)),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn rebind_resource_session(&mut self, id: &str, cx: &mut Context<Self>) {
        if self
            .session
            .and_then(|index| self.snapshot.sessions.get(index))
            .is_some_and(|session| session.id == id)
        {
            self.rebind_session(cx);
        }
    }

    fn can_save_resource_configuration(&self, form: &Form, catalog: &NativeCatalog) -> bool {
        let activity = &self.resource_settings.configuration;
        activity.pending.is_none()
            && activity.importing.is_none()
            && !self.resource_install_in_progress()
            && !activity
                .uncertain
                .contains_key(&(self.navigation_node_key(), form.session.clone()))
            && form.pending.is_none()
            && form.baseline.as_ref().is_some_and(|base| {
                base.readiness != NativeReadiness::Applying && form.changed(base)
            })
            && selection_available(catalog, &form.draft)
    }

    fn save_resource_configuration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(form), Some(catalog)) = (
            &self.resource_settings.configuration_form,
            self.configuration_catalog(),
        ) else {
            return;
        };
        if !self.can_save_resource_configuration(form, catalog) {
            return;
        }
        let Some(base) = &form.baseline else {
            return;
        };
        let request = NativeApply {
            expected_revision: revision(base),
            operation_id: resource_operation_id(),
            target: form.draft.clone(),
            supersedes_operation_id: base
                .operations
                .last()
                .filter(|operation| operation.status == NativeOperationStatus::Blocked)
                .map(|operation| operation.operation_id.clone()),
        };
        self.apply_resource_configuration(request, window, cx);
    }

    fn apply_resource_configuration(
        &mut self,
        request: NativeApply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &self.resource_settings;
        let (Some(form), Some(node)) = (&panel.configuration_form, &self.node) else {
            return;
        };
        if form.pending.is_some()
            || panel.configuration.pending.is_some()
            || panel.configuration.importing.is_some()
            || self.resource_install_in_progress()
        {
            return;
        }
        let key = (self.navigation_node_key(), form.session.clone());
        let focus = form.back.clone();
        form.focus_back(window);
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        let write = node.write_session_resources(key.1.clone(), request.clone());
        self.resource_settings.configuration.pending = Some(cx.spawn(async move |this, cx| {
            let result = write.await.ok();
            let _ = this.update(cx, |shell, cx| {
                shell.finish_session_resource_apply(key, focus, request, result, cx)
            });
        }));
        cx.notify();
    }

    fn finish_session_resource_apply(
        &mut self,
        key: (String, String),
        focus: FocusHandle,
        request: NativeApply,
        result: Option<SessionResourceWrite>,
        cx: &mut Context<Self>,
    ) {
        let same_node = self.navigation_node_key() == key.0;
        let applied = result
            .as_ref()
            .and_then(|result| result.receipt.as_ref().ok())
            .is_some_and(|receipt| {
                receipt.operation_id == request.operation_id
                    && receipt.status == NativeOperationStatus::Applied
            });
        let confirmed = result
            .as_ref()
            .and_then(|result| result.observed.as_ref())
            .is_some_and(|state| applied_request(state, &request));
        let settled = result
            .as_ref()
            .and_then(|result| result.observed.as_ref())
            .is_some_and(|state| settled_request(state, &request));
        let error = result
            .as_ref()
            .and_then(|result| result.receipt.as_ref().err());
        let uncertain = !settled && !error.is_some_and(rejected);
        let message = if confirmed {
            self.tr("会话资源配置已保存。", "Conversation resources saved.")
                .to_owned()
        } else if let Some(error) = error {
            error.to_string()
        } else if let Some(error) = result
            .as_ref()
            .and_then(|result| result.receipt.as_ref().ok())
            .and_then(|receipt| receipt.error.as_ref())
        {
            error.clone()
        } else {
            self.tr(
                "节点尚未确认本次保存。",
                "The node has not confirmed this save.",
            )
            .to_owned()
        };
        let panel = &mut self.resource_settings;
        panel.configuration.pending = None;
        panel.configuration.uncertain.remove(&key);
        if uncertain {
            panel.configuration.uncertain.insert(key.clone(), request);
        }
        if same_node
            && let Some(form) = panel
                .configuration_form
                .as_mut()
                .filter(|form| form.back == focus)
        {
            if let Some(observed) = result.and_then(|result| result.observed) {
                form.accept(observed, confirmed);
            } else {
                form.baseline = None;
            }
            form.notice = Some((confirmed, message));
        }
        if same_node && (applied || confirmed) {
            self.rebind_resource_session(&key.1, cx);
        }
        if self
            .resource_settings
            .configuration_form
            .as_ref()
            .is_some_and(|form| {
                form.back != focus && form.baseline.is_none() && form.pending.is_none()
            })
        {
            self.read_resource_configuration(cx);
        }
        cx.notify();
    }

    fn pick_project_skill(&mut self, directory: bool, cx: &mut Context<Self>) {
        let panel = &self.resource_settings;
        let (Some(form), Some(_)) = (&panel.configuration_form, &self.node) else {
            return;
        };
        if panel.configuration.importing.is_some()
            || panel.configuration.pending.is_some()
            || form.pending.is_some()
            || self.resource_install_in_progress()
        {
            return;
        }
        let project = form.project.clone();
        let form_focus = form.back.clone();
        let node_key = self.navigation_node_key();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: false,
            prompt: Some(self.tr("导入到当前项目", "Import into Project").into()),
        });
        self.resource_settings.configuration.importing = Some(cx.spawn(async move |this, cx| {
            let result = async {
                let selection = picker
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?;
                let Some(path) = selection.and_then(|paths| paths.into_iter().next()) else {
                    return Ok(None);
                };
                let work = this
                    .update(cx, |shell, _| {
                        let same_form = shell
                            .resource_settings
                            .configuration_form
                            .as_ref()
                            .is_some_and(|form| form.back == form_focus);
                        if same_form && shell.navigation_node_key() == node_key {
                            shell
                                .node
                                .as_ref()
                                .map(|node| node.import_native_skill(project.clone(), path))
                        } else {
                            None
                        }
                    })
                    .ok()
                    .flatten();
                match work {
                    Some(work) => Ok(Some(work.await.map_err(|error| error.to_string())??)),
                    None => Ok(None),
                }
            }
            .await;
            let _ = this.update(cx, |shell, cx| {
                shell.resource_settings.configuration.importing = None;
                if shell.navigation_node_key() == node_key {
                    shell.finish_project_skill_import(&project, &form_focus, result, cx);
                }
                if shell
                    .resource_settings
                    .configuration_form
                    .as_ref()
                    .is_some_and(|form| form.baseline.is_none() && form.pending.is_none())
                {
                    shell.read_resource_configuration(cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn finish_project_skill_import(
        &mut self,
        project: &str,
        form_focus: &FocusHandle,
        result: Result<Option<ResourceManagement>, String>,
        cx: &mut Context<Self>,
    ) {
        let mut imported = None;
        let error = match result {
            Ok(Some(result)) => {
                let same_project = self
                    .resource_project_target()
                    .is_some_and(|target| target.project == project);
                let (reference, error) = match result.receipt {
                    Ok(receipt) => {
                        if self.resource_receipt_released_session(&receipt) {
                            self.rebind_session(cx);
                        }
                        let resource = &receipt.observation["data"]["resource"];
                        let entry = result.observed.as_ref().and_then(|catalog| {
                            catalog.resources.iter().find(|entry| {
                                receipt.success
                                    && entry.scope == NativeScope::Project
                                    && entry.kind == NativeKind::Skill
                                    && selectable(entry)
                                    && resource["name"] == entry.name
                                    && resource["recordedDigest"] == entry.facts["recordedDigest"]
                            })
                        });
                        let message = if entry.is_some() {
                            None
                        } else if receipt.success {
                            Some(self.tr("节点已接收技能，但目录回读未确认。请重新读取节点配置。", "The node accepted the skill, but catalog readback failed. Reload the node configuration.").into())
                        } else {
                            Some(
                                receipt.observation["error"]
                                    .as_str()
                                    .filter(|error| !error.is_empty())
                                    .or_else(|| {
                                        (!receipt.diagnostics.trim().is_empty())
                                            .then(|| receipt.diagnostics.trim())
                                    })
                                    .unwrap_or(self.tr(
                                        "节点拒绝导入技能。",
                                        "The node rejected the skill import.",
                                    ))
                                    .to_owned(),
                            )
                        };
                        (entry.map(|entry| entry.reference.clone()), message)
                    }
                    Err(error) => (None, Some(error.to_string())),
                };
                if same_project
                    && self.resource_tab.is_some()
                    && let Some(catalog) = result.observed
                {
                    self.resource_settings.pending = None;
                    self.resource_settings.detail = None;
                    self.accept_resource_catalog(Ok(catalog));
                }
                imported = reference;
                error
            }
            Ok(None) => return,
            Err(error) => Some(error),
        };
        let success = self.tr("技能已导入并选中。", "Skill imported and selected.");
        if let Some(form) = self.resource_settings.configuration_form.as_mut()
            && &form.back == form_focus
        {
            if let Some(reference) = imported {
                form.kind = NativeKind::Skill;
                if !form.draft.skills.contains(&reference) {
                    form.draft.skills.push(reference);
                }
                form.import_status = Some((true, success.into()));
            } else if let Some(error) = error {
                form.import_status = Some((false, error));
            }
        }
    }

    pub(super) fn resource_configuration_form(&self, form: &Form, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let activity = &self.resource_settings.configuration;
        let busy =
            form.pending.is_some() || activity.pending.is_some() || activity.importing.is_some();
        let setup = div()
            .track_focus(&form.back)
            .tab_index(0)
            .tab_stop(false)
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.resource_editor_toolbar(
                !busy,
                |shell, _, window, cx| {
                    shell.focus_settings_title(window);
                    shell.read_resource_configuration(cx);
                    shell.read_resource_catalog(cx);
                },
                cx,
            ))
            .child(
                self.text(form.name.clone(), 18.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate(),
            )
            .when_some(form.baseline.as_ref(), |body, base| {
                let package = base
                    .configuration
                    .as_ref()
                    .and_then(|configuration| configuration.desired.main_package.as_ref());
                let name = package.map_or_else(
                    || {
                        self.tr("暂无已保存的 Package", "No saved package")
                            .to_owned()
                    },
                    |package| display_name(&package.identity),
                );
                body.child(
                    div()
                        .min_w_0()
                        .p_3()
                        .rounded(px(8.0))
                        .bg(palette.subtle)
                        .child(self.text(
                            self.tr("已保存的 Package", "Saved Package"),
                            12.0,
                            palette.muted,
                        ))
                        .child(
                            self.text(name, 14.0, palette.text)
                                .font_weight(FontWeight::MEDIUM)
                                .truncate(),
                        ),
                )
            });
        if busy {
            let message = if activity.importing.is_some() {
                self.tr(
                    "正在导入并核对项目技能…",
                    "Importing and checking the project skill…",
                )
            } else if activity.pending.is_some() {
                self.tr(
                    "正在保存并回读会话资源配置…",
                    "Saving and checking conversation resources…",
                )
            } else {
                self.tr("正在读取会话资源配置…", "Loading conversation resources…")
            };
            return setup.child(self.text(message, 13.0, palette.muted));
        }
        let setup = setup.when_some(form.notice.as_ref(), |body, (success, message)| {
            body.child(self.text(
                message.clone(),
                13.0,
                if *success {
                    palette.muted
                } else {
                    palette.danger
                },
            ))
        });
        if self.resource_settings.pending.is_some() {
            return setup.child(self.text(
                self.tr(
                    "正在读取节点资源目录…",
                    "Loading the node resource catalog…",
                ),
                13.0,
                palette.muted,
            ));
        }
        let (Some(base), Some(catalog)) = (form.baseline.as_ref(), self.configuration_catalog())
        else {
            return setup.child(self.text(
                self.tr(
                    "无法读取会话资源配置或节点目录。",
                    "Could not load conversation resources or the node catalog.",
                ),
                13.0,
                palette.danger,
            ));
        };
        let blocked = base
            .operations
            .last()
            .filter(|op| op.status == NativeOperationStatus::Blocked);
        let retry = activity
            .uncertain
            .get(&(self.navigation_node_key(), form.session.clone()))
            .or_else(|| blocked.and_then(|op| op.retry.as_ref()));
        let setup = setup
            .when_some(blocked.and_then(|op| op.error.as_ref()), |body, error| {
                body.child(self.text(error.clone(), 13.0, palette.danger))
            })
            .when_some(retry, |body, request| {
                let request = request.clone();
                body.child(
                    div().flex().child(
                        self.configuration_button(
                            "retry-session-resources",
                            self.tr("重试保存", "Retry Save"),
                        )
                        .on_click(cx.listener(
                            move |shell, _, window, cx| {
                                shell.apply_resource_configuration(request.clone(), window, cx)
                            },
                        )),
                    ),
                )
            });
        let setup = setup.when(base.readiness == NativeReadiness::Legacy && base.actual.is_none(), |body| {
            body.child(div().flex().flex_wrap().items_center().gap_2()
                .child(self.configuration_button("open-legacy-resource-session", self.tr("打开原会话", "Open Original Conversation"))
                    .on_click(cx.listener(|shell, _, _, cx| shell.open_legacy_resource_session(cx))))
                .child(self.text(self.tr("旧会话可能需要先打开一次才能保存资源。", "Older conversations may need to be opened before saving resources."), 13.0, palette.muted)))
        });
        let Some(saved) = saved_selection(base) else {
            return setup.child(self.text(
                self.tr("节点未能回读会话的附加指引，暂时无法编辑资源。", "The node could not read the conversation's supplementary instructions. Resources cannot be edited yet."),
                13.0, palette.danger,
            ));
        };
        let setup = setup
            .when(base.readiness == NativeReadiness::Applying, |body| {
                body.child(self.text(
                    self.tr(
                        "节点正在应用会话资源…",
                        "The node is applying conversation resources…",
                    ),
                    13.0,
                    palette.muted,
                ))
            })
            .when(
                saved.main_package != form.draft.main_package
                    && !saved.package_instructions.is_empty(),
                |body| {
                    body.child(self.text(
                        self.tr(
                            "保存后将清除原 Package 的专属指引。",
                            "Saving clears the previous package’s instructions.",
                        ),
                        13.0,
                        palette.muted,
                    ))
                },
            )
            .child(self.configuration_kind_tabs(form.kind, cx));
        let setup = setup
            .when(form.kind == NativeKind::Package, |body| {
                body.children(self.resource_install_notice(Some(NativeKind::Package)))
            })
            .when(form.kind == NativeKind::Skill, |body| {
                body.child(
                    div().flex().flex_wrap().gap_2().children(
                        [
                            (false, self.tr("导入 SKILL.md", "Import SKILL.md")),
                            (true, self.tr("导入技能目录", "Import Skill Folder")),
                        ]
                        .map(|(directory, label)| {
                            self.configuration_button(label, label)
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.pick_project_skill(directory, cx)
                                }))
                        }),
                    ),
                )
                .when_some(
                    form.import_status.as_ref(),
                    |body, (success, message)| {
                        body.child(self.text(
                            message.clone(),
                            13.0,
                            if *success {
                                palette.muted
                            } else {
                                palette.danger
                            },
                        ))
                    },
                )
            })
            .when(
                form.changed(base) && form.draft.main_package.is_empty(),
                |body| {
                    body.child(self.text(
                        self.tr(
                            "选择一个 Package 后即可保存。",
                            "Select a package to save this configuration.",
                        ),
                        13.0,
                        palette.muted,
                    ))
                },
            );
        let group = self.configuration_choices(catalog, form.kind, &form.draft, cx);
        let actions = div().flex().flex_wrap().justify_end().gap_2().children(
            (form.kind == NativeKind::Package)
                .then(|| self.resource_install_button(NativeKind::Package, cx))
                .flatten(),
        );
        let actions = actions.when(
            self.can_save_resource_configuration(form, catalog),
            |body| {
                body.child(
                    self.configuration_button(
                        "save-session-resources",
                        self.tr("保存会话配置", "Save Conversation Resources"),
                    )
                    .bg(palette.subtle)
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.save_resource_configuration(window, cx);
                    })),
                )
            },
        );
        setup.child(group).child(actions)
    }

    fn resource_editor_toolbar(
        &self,
        can_reload: bool,
        reload: impl Fn(&mut Shell, &gpui::ClickEvent, &mut Window, &mut Context<Shell>) + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_wrap()
            .justify_between()
            .gap_2()
            .child(
                self.configuration_button(
                    "return-to-resource-sessions",
                    if self.resource_settings.uninstall_return.is_some() {
                        self.tr("返回卸载确认", "Back to Uninstall")
                    } else {
                        self.tr("返回项目列表", "Back to Projects")
                    },
                )
                .on_click(cx.listener(|shell, _, window, cx| {
                    shell.return_to_resource_sessions(window, cx);
                })),
            )
            .when(can_reload, |bar| {
                bar.child(
                    self.configuration_button("reload-resource-editor", self.tr("刷新", "Reload"))
                        .on_click(cx.listener(reload)),
                )
            })
    }

    fn configuration_kind_tabs(&self, active: NativeKind, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let labels = [
            "Package",
            self.tr("技能", "Skills"),
            self.tr("扩展", "Extensions"),
        ];
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(RESOURCE_KINDS.into_iter().zip(labels).map(|(kind, label)| {
                self.configuration_button(label, label)
                    .when(active == kind, |button| {
                        button.bg(palette.subtle).border_color(palette.strong_line)
                    })
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(form) = &mut shell.resource_settings.project_defaults {
                            form.kind = kind;
                        } else if let Some(form) = &mut shell.resource_settings.configuration_form {
                            form.kind = kind;
                        }
                        cx.notify();
                    }))
            }))
    }

    fn configuration_choices(
        &self,
        catalog: &NativeCatalog,
        kind: NativeKind,
        draft: &NativeSelection,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let selected = selected_references(draft, kind);
        let entries = catalog
            .resources
            .iter()
            .filter(|entry| entry.kind == kind && selectable(entry));
        let missing = selected
            .iter()
            .filter(|reference| !reference.is_empty() && !available(catalog, kind, reference));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .when(entries.clone().next().is_none(), |list| {
                list.child(self.text(
                    self.tr(
                        "此类别没有可选的已安装资源。",
                        "No selectable installed resources in this category.",
                    ),
                    13.0,
                    palette.muted,
                ))
            })
            .children(entries.map(|entry| {
                self.configuration_row(
                    kind,
                    entry.reference.clone(),
                    display_name(&entry.name),
                    self.configuration_resource_caption(entry),
                    selected.contains(&entry.reference),
                    cx,
                )
            }))
            .children(missing.map(|reference| {
                if kind == NativeKind::Package {
                    self.text(
                        self.tr(
                            "原 Package 不可用。请选择一个已安装的 Package。",
                            "The saved package is unavailable. Choose an installed package.",
                        ),
                        13.0,
                        palette.danger,
                    )
                    .into_any_element()
                } else {
                    let label = reference.strip_prefix("unresolved:").unwrap_or(reference);
                    let short: String = label.chars().take(160).collect();
                    self.configuration_row(
                        kind,
                        reference.clone(),
                        self.tr("已保存的资源不可用", "Saved resource unavailable")
                            .into(),
                        short,
                        true,
                        cx,
                    )
                    .into_any_element()
                }
            }))
    }

    fn configuration_resource_caption(&self, resource: &NativeResource) -> String {
        let scope = match resource.scope {
            NativeScope::Project => self.tr("项目", "Project"),
            NativeScope::Global => self.tr("全局", "Global"),
        };
        resource.facts["version"]
            .as_str()
            .filter(|version| !version.is_empty())
            .map_or_else(
                || scope.to_owned(),
                |version| format!("{scope} · {version}"),
            )
    }

    fn configuration_row(
        &self,
        kind: NativeKind,
        reference: String,
        name: String,
        caption: String,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let status = match (selected, kind) {
            (true, NativeKind::Package) => self.tr("已选", "Selected"),
            (true, _) => self.tr("移出配置", "Remove"),
            (false, _) => self.tr("选择", "Select"),
        };
        self.configuration_choice_row(reference.clone(), name, caption, status, selected)
            .on_click(cx.listener(move |shell, _, _, cx| {
                if let Some(form) = &mut shell.resource_settings.project_defaults {
                    let saved = form
                        .saved
                        .as_ref()
                        .and_then(|state| state.selection.as_ref());
                    choose_resource(&mut form.draft, saved, kind, &reference);
                } else if let Some(form) = &mut shell.resource_settings.configuration_form {
                    let saved = form.baseline.as_ref().and_then(saved_selection);
                    choose_resource(&mut form.draft, saved.as_ref(), kind, &reference);
                }
                cx.notify();
            }))
    }

    fn configuration_choice_row(
        &self,
        reference: String,
        name: String,
        caption: String,
        status: &str,
        selected: bool,
    ) -> Stateful<Div> {
        let palette = self.palette;
        self.configuration_button(gpui::SharedString::from(reference), "")
            .min_w_0()
            .w_full()
            .justify_between()
            .gap_2()
            .h_auto()
            .min_h(px(44.0))
            .py_2()
            .when(selected, |row| row.bg(palette.subtle))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.text(name, 13.0, palette.text).truncate())
                    .child(self.text(caption, 12.0, palette.muted).truncate()),
            )
            .child(
                self.text(status.to_owned(), 13.0, palette.muted)
                    .flex_none(),
            )
    }

    fn configuration_button(&self, id: impl Into<gpui::ElementId>, label: &str) -> Stateful<Div> {
        let palette = self.palette;
        self.button(id, label)
            .h(px(36.0))
            .tab_index(0)
            .border_1()
            .border_color(palette.line)
            .focus(|button| button.border_color(palette.strong_line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn project_package_change_preserves_shared_defaults_and_requires_exact_readback() {
        let saved = NativeSelection {
            main_package: "old".into(),
            package_instructions: vec!["old guide".into()],
            skills: vec!["skill".into()],
            extensions: vec!["extension".into()],
            tools: NativeTools::Only {
                names: vec!["read".into()],
            },
            supplementary_instructions: "keep".into(),
        };
        let mut draft = saved.clone();
        choose_resource(&mut draft, Some(&saved), NativeKind::Package, "old");
        assert_eq!(draft, saved);
        choose_resource(&mut draft, Some(&saved), NativeKind::Package, "new");
        let request = NativeApply {
            expected_revision: 2,
            operation_id: "change".into(),
            target: draft,
            supersedes_operation_id: None,
        };
        assert_eq!(
            request.target,
            NativeSelection {
                main_package: "new".into(),
                package_instructions: Vec::new(),
                ..saved.clone()
            }
        );
        let mut readback = NativeProjectResources {
            revision: 3,
            selection: Some(saved),
            diagnostic: None,
        };
        assert!(!confirmed_project_selection(&readback, &request));
        readback.selection = Some(request.target.clone());
        assert!(confirmed_project_selection(&readback, &request));
        readback.revision += 1;
        assert!(!confirmed_project_selection(&readback, &request));
    }

    #[test]
    fn saved_session_selection_preserves_resources_and_unrelated_settings() {
        let state: NativeSessionResources = serde_json::from_value(json!({
            "configuration": {"revision": 3, "desired": {
                "mainPackage": {"reference": "pkg", "identity": "main"},
                "packageInstructions": ["guide"],
                "skills": [{"reference": "skill", "identity": "known"}],
                "extensions": [{"identity": "missing-extension"}],
                "tools": {"mode": "only", "names": ["read"]},
                "supplementaryInstructions": "preserve this"
            }},
            "operations": [], "readiness": "closed"
        }))
        .unwrap();
        let saved = saved_selection(&state).unwrap();
        assert_eq!(revision(&state), 3);
        assert_eq!(saved.main_package, "pkg");
        assert_eq!(saved.package_instructions, ["guide"]);
        assert_eq!(saved.skills, ["skill"]);
        assert_eq!(saved.extensions, ["unresolved:missing-extension"]);
        assert_eq!(
            saved.tools,
            NativeTools::Only {
                names: vec!["read".into()]
            }
        );
        assert_eq!(saved.supplementary_instructions, "preserve this");
    }
}
