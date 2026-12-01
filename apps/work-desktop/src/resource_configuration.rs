//! Project defaults and resource selection for existing conversations.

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
    target: ProjectTarget,
    pending: Option<Task<()>>,
    saved: Option<NativeProjectResources>,
    choosing: bool,
    package: Option<String>,
    notice: Option<(bool, String)>,
}

impl ProjectDefaults {
    fn new(target: ProjectTarget) -> Self {
        Self {
            target,
            pending: None,
            saved: None,
            choosing: false,
            package: None,
            notice: None,
        }
    }
}

pub(super) struct Form {
    project: String,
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

    fn choose(&mut self, kind: NativeKind, reference: &str) {
        if kind == NativeKind::Package {
            self.draft.main_package = reference.to_owned();
            self.draft.package_instructions = self
                .baseline
                .as_ref()
                .and_then(saved_selection)
                .filter(|base| base.main_package == reference)
                .map_or_else(Vec::new, |base| base.package_instructions.clone());
        } else {
            let references = if kind == NativeKind::Skill {
                &mut self.draft.skills
            } else {
                &mut self.draft.extensions
            };
            if references.iter().any(|value| value == reference) {
                references.retain(|value| value != reference);
            } else {
                references.push(reference.to_owned());
            }
        }
    }

    fn selected(&self, kind: NativeKind) -> &[String] {
        match kind {
            NativeKind::Package => std::slice::from_ref(&self.draft.main_package),
            NativeKind::Skill => &self.draft.skills,
            NativeKind::Extension => &self.draft.extensions,
        }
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

fn selection_with_package(saved: Option<&NativeSelection>, package: &str) -> NativeSelection {
    let mut selection = saved.cloned().unwrap_or_else(empty_selection);
    if selection.main_package != package {
        selection.main_package = package.to_owned();
        selection.package_instructions.clear();
    }
    selection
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
                self.tr("会话资源配置", "Conversation Resources"),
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
        if self.project != Some(index) {
            self.open_project_welcome(index, window, cx);
        }
        self.open_project_resource_settings(window, cx);
    }

    pub(super) fn read_project_resource_defaults(&mut self, cx: &mut Context<Self>) {
        let (Some(node), Some(target)) = (&self.node, self.resource_project_target()) else {
            return;
        };
        let panel = &mut self.resource_settings;
        if panel
            .project_defaults
            .as_ref()
            .is_none_or(|form| form.target != target)
        {
            panel.project_defaults = Some(ProjectDefaults::new(target.clone()));
        }
        let Some(form) = &mut panel.project_defaults else {
            return;
        };
        if form.pending.is_some() || panel.project_default_writes.contains_key(&target) {
            return;
        }
        let read = node.read_project_resources(target.project.clone());
        let cancel = AbortRead(read.abort_handle());
        form.choosing = false;
        form.package = None;
        form.notice = None;
        form.pending = Some(cx.spawn(async move |this, cx| {
            let _cancel = cancel;
            let result = read.await;
            let _ = this.update(cx, |shell, cx| {
                if shell.resource_project_target().as_ref() != Some(&target) {
                    return;
                }
                let (saved, notice) = match result {
                    Ok(Ok(saved)) => (Some(saved), None),
                    Ok(Err(error)) if project_defaults_unsupported(&error) => (
                        None,
                        Some(
                            shell
                                .tr(
                                    "当前节点不支持项目默认 Package 设置。",
                                    "This node does not support project default packages.",
                                )
                                .to_owned(),
                        ),
                    ),
                    Ok(Err(error)) => (None, Some(error.to_string())),
                    Err(error) => (None, Some(error.to_string())),
                };
                if let Some(form) = shell
                    .resource_settings
                    .project_defaults
                    .as_mut()
                    .filter(|form| form.target == target)
                {
                    form.pending = None;
                    form.saved = saved;
                    form.notice = notice.map(|notice| (false, notice));
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn project_package_choice<'a>(
        &self,
        form: &'a ProjectDefaults,
    ) -> Option<(&'a NativeProjectResources, &'a str)> {
        let saved = form.saved.as_ref()?;
        let package = form.package.as_deref()?;
        let catalog = self.configuration_catalog()?;
        if !form.choosing
            || form.pending.is_some()
            || self.resource_project_target().as_ref() != Some(&form.target)
            || self
                .resource_settings
                .project_default_writes
                .contains_key(&form.target)
            || self.resource_install_in_progress()
            || saved
                .selection
                .as_ref()
                .is_some_and(|selection| selection.main_package == package)
            || !available(catalog, NativeKind::Package, package)
        {
            return None;
        }
        Some((saved, package))
    }

    pub(super) fn cancel_project_package_choice(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(form) = self
            .resource_settings
            .project_defaults
            .as_mut()
            .filter(|form| form.choosing)
        else {
            return false;
        };
        form.choosing = false;
        form.package = None;
        self.focus_settings_title(window);
        cx.notify();
        true
    }

    fn save_project_package(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(form), Some(node)) = (&self.resource_settings.project_defaults, &self.node)
        else {
            return;
        };
        let Some((saved, package)) = self.project_package_choice(form) else {
            return;
        };
        let request = NativeApply {
            expected_revision: saved.revision,
            operation_id: resource_operation_id(),
            target: selection_with_package(saved.selection.as_ref(), package),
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
                    shell.finish_project_package_save(&target, &request, result, cx);
                });
            }),
        );
        cx.notify();
    }

    fn finish_project_package_save(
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
                "项目默认 Package 已保存。",
                "Project default package saved.",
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
            form.choosing = false;
            form.package = None;
            form.notice = Some((confirmed, message));
            cx.notify();
        }
    }

    fn project_package_settings(&self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let panel = &self.resource_settings;
        let target = self.resource_project_target();
        let form = panel
            .project_defaults
            .as_ref()
            .filter(|form| Some(&form.target) == target.as_ref());
        let saving = target
            .as_ref()
            .is_some_and(|target| panel.project_default_writes.contains_key(target));
        let reading = form.is_some_and(|form| form.pending.is_some());
        let busy = saving || reading;
        let saved = form.and_then(|form| form.saved.as_ref());
        let catalog = self.configuration_catalog();
        let packages = catalog
            .into_iter()
            .flat_map(|catalog| catalog.resources.iter())
            .filter(|resource| resource.kind == NativeKind::Package && selectable(resource));
        let has_choices = packages.clone().next().is_some();
        let current = saved.and_then(|saved| saved.selection.as_ref());
        let current_name = current.map(|selection| {
            catalog
                .and_then(|catalog| {
                    catalog.resources.iter().find(|resource| {
                        resource.kind == NativeKind::Package
                            && resource.reference == selection.main_package
                    })
                })
                .map_or_else(
                    || selection.main_package.clone(),
                    |resource| display_name(&resource.name),
                )
        });
        let choosing = form.is_some_and(|form| form.choosing) && !busy;
        let mut card = div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded(px(9.0))
            .border_1()
            .border_color(palette.line)
            .child(div().flex().flex_wrap().items_center().justify_between().gap_2()
                .child(self.text(self.tr("项目默认 Package", "Project Default Package"), 15.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD))
                .when(!busy, |heading| heading.child(self.configuration_button(
                    "reload-project-defaults", self.tr("刷新", "Reload"),
                ).on_click(cx.listener(|shell, _, window, cx| {
                    shell.focus_settings_title(window);
                    shell.read_project_resource_defaults(cx);
                    shell.read_resource_catalog(cx);
                })))))
            .child(self.text(self.tr(
                "项目中新建的会话使用此 Package。已有会话继续使用各自保存的配置。",
                "New conversations in this project use this package. Existing conversations keep their saved settings.",
            ), 13.0, palette.muted));
        if let Some(saved) = saved {
            card = card.child(
                self.text(
                    current_name.unwrap_or_else(|| {
                        self.tr("使用节点默认 Package", "Use the node default package")
                            .to_owned()
                    }),
                    14.0,
                    palette.text,
                )
                .font_weight(FontWeight::MEDIUM)
                .truncate(),
            );
            if let Some(error) = &saved.diagnostic {
                card = card.child(self.text(error.clone(), 13.0, palette.danger));
            }
        }
        if busy {
            return card.child(self.text(
                if saving {
                    self.tr(
                        "正在保存并回读项目默认配置…",
                        "Saving and checking project defaults…",
                    )
                } else {
                    self.tr("正在读取项目默认配置…", "Loading project defaults…")
                },
                13.0,
                palette.muted,
            ));
        }
        let Some(form) = form else {
            return card;
        };
        card = card.when_some(form.notice.as_ref(), |body, (success, message)| {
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
        if saved.is_none() {
            return card;
        }
        let unavailable = if panel.pending.is_some() {
            Some(self.tr(
                "正在读取节点资源目录…",
                "Loading the node resource catalog…",
            ))
        } else if catalog.is_none() {
            Some(self.tr(
                "无法读取节点资源目录。请刷新重试。",
                "The node resource catalog could not be loaded. Reload to try again.",
            ))
        } else if !has_choices {
            Some(self.tr(
                "当前项目没有可选的已安装 Package。",
                "This project has no selectable installed packages.",
            ))
        } else {
            None
        };
        if let Some(message) = unavailable {
            return card.child(self.text(message, 13.0, palette.muted));
        }
        if !choosing {
            return card.child(
                div().flex().child(
                    self.configuration_button(
                        "choose-project-package",
                        self.tr("选择 Package", "Choose Package"),
                    )
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.focus_settings_title(window);
                        if let Some(form) = &mut shell.resource_settings.project_defaults {
                            form.choosing = true;
                            form.package = form
                                .saved
                                .as_ref()
                                .and_then(|saved| saved.selection.as_ref())
                                .map(|selection| selection.main_package.clone());
                            cx.notify();
                        }
                    })),
                ),
            );
        }
        let rows = packages.map(|resource| {
            let reference = resource.reference.clone();
            let selected = form.package.as_ref() == Some(&reference);
            let current = current.is_some_and(|selection| selection.main_package == reference);
            let name = display_name(&resource.name);
            let caption = self.configuration_resource_caption(resource);
            let status = if selected {
                self.tr("已选", "Selected")
            } else if current {
                self.tr("当前默认", "Current Default")
            } else {
                self.tr("选择", "Select")
            };
            self.configuration_choice_row(reference.clone(), name, caption, status, selected)
                .on_click(cx.listener(move |shell, _, _, cx| {
                    if let Some(form) = &mut shell.resource_settings.project_defaults
                        && form.choosing
                    {
                        form.package = Some(reference.clone());
                        cx.notify();
                    }
                }))
        });
        let can_save = self.project_package_choice(form).is_some();
        card.child(div().flex().flex_col().gap_1().children(rows))
            .when(
                can_save
                    && current.is_some_and(|selection| !selection.package_instructions.is_empty()),
                |card| {
                    card.child(self.text(
                        self.tr(
                            "更换 Package 会清除原 Package 的专属指引。",
                            "Changing the package clears the previous package’s instructions.",
                        ),
                        13.0,
                        palette.muted,
                    ))
                },
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .justify_end()
                    .child(
                        self.configuration_button(
                            "cancel-project-package",
                            self.tr("取消", "Cancel"),
                        )
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.cancel_project_package_choice(window, cx);
                        })),
                    )
                    .child(
                        self.resource_confirm_button(
                            "save-project-package",
                            self.tr("保存默认 Package", "Save Default Package"),
                            can_save,
                        )
                        .when(can_save, |button| {
                            button.on_click(cx.listener(|shell, _, window, cx| {
                                shell.save_project_package(window, cx);
                            }))
                        }),
                    ),
            )
    }

    pub(super) fn resource_session_list(&self, cx: &mut Context<Self>) -> Div {
        let Some(project) = self
            .project
            .and_then(|index| self.snapshot.projects.get(index))
            .filter(|_| self.node.is_some())
        else {
            return div().child(self.text(
                self.tr(
                    "打开一个项目后，可配置其中的会话。",
                    "Open a project to configure its conversations.",
                ),
                13.0,
                self.palette.muted,
            ));
        };
        let mut sessions: Vec<_> = self
            .snapshot
            .sessions
            .iter()
            .filter(|session| session.project_id == project.id && session.visible())
            .collect();
        sessions.sort_by_key(|session| std::cmp::Reverse(session.updated_at));
        let palette = self.palette;
        let sessions = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                self.text(self.tr("会话", "Conversations"), 15.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .when(sessions.is_empty(), |list| {
                list.child(self.text(
                    self.tr("暂无会话", "No conversations yet"),
                    13.0,
                    palette.muted,
                ))
            })
            .children(sessions.into_iter().map(|session| {
                let id = session.id.clone();
                let title = if session.title.is_empty() {
                    self.tr("未命名会话", "Untitled conversation")
                } else {
                    &session.title
                };
                self.configuration_button(gpui::SharedString::from(id.clone()), "")
                    .w_full()
                    .justify_between()
                    .min_h(px(40.0))
                    .child(
                        self.text(title.to_owned(), 13.0, self.palette.text)
                            .min_w_0()
                            .truncate(),
                    )
                    .child(icon("chevron-right", 14.0, self.palette.muted).flex_none())
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.open_session_resource_configuration(&id, window, cx);
                    }))
            }));
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                self.text(project.name.clone(), 14.0, palette.muted)
                    .truncate(),
            )
            .child(self.project_package_settings(cx))
            .child(sessions)
    }

    fn open_session_resource_configuration(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self
            .project
            .and_then(|index| self.snapshot.projects.get(index))
        else {
            return;
        };
        let Some(session) = self.snapshot.sessions.iter().find(|session| {
            session.id == id && session.project_id == project.id && session.visible()
        }) else {
            return;
        };
        self.resource_settings.configuration_form = Some(Form {
            project: project.id.clone(),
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
        self.focus_settings_title(window);
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.read_resource_catalog(cx);
        self.read_resource_configuration(cx);
    }

    pub(in crate::shell) fn return_to_resource_sessions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.resource_settings.configuration_form.take().is_none() {
            return false;
        }
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.focus_settings_title(window);
        self.read_project_resource_defaults(cx);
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
            && [
                NativeKind::Package,
                NativeKind::Skill,
                NativeKind::Extension,
            ]
            .into_iter()
            .all(|kind| {
                form.selected(kind)
                    .iter()
                    .all(|reference| available(catalog, kind, reference))
            })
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
                    .project
                    .and_then(|index| self.snapshot.projects.get(index))
                    .is_some_and(|entry| entry.id == project);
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
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .child(
                        self.configuration_button(
                            "return-to-resource-sessions",
                            self.tr("返回会话列表", "Back to Conversations"),
                        )
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.return_to_resource_sessions(window, cx);
                        })),
                    )
                    .when(!busy, |bar| {
                        bar.child(
                            self.configuration_button(
                                "reload-session-resources",
                                self.tr("刷新", "Reload"),
                            )
                            .on_click(cx.listener(
                                |shell, _, window, cx| {
                                    shell.focus_settings_title(window);
                                    shell.read_resource_configuration(cx);
                                    shell.read_resource_catalog(cx);
                                },
                            )),
                        )
                    }),
            )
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
                    || self.tr("无已保存的 Package", "No saved package").to_owned(),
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
                            "保存后将清除原主包的专属指引。",
                            "Saving clears the previous package’s instructions.",
                        ),
                        13.0,
                        palette.muted,
                    ))
                },
            )
            .child(
                div().flex().flex_wrap().gap_2().children(
                    [
                        (NativeKind::Package, self.tr("主包", "Package")),
                        (NativeKind::Extension, self.tr("扩展", "Extensions")),
                        (NativeKind::Skill, self.tr("技能", "Skills")),
                    ]
                    .map(|(kind, label)| {
                        self.configuration_button(label, label)
                            .when(form.kind == kind, |button| {
                                button.bg(palette.subtle).border_color(palette.strong_line)
                            })
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                if let Some(form) =
                                    shell.resource_settings.configuration_form.as_mut()
                                {
                                    form.kind = kind;
                                    cx.notify();
                                }
                            }))
                    }),
                ),
            );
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
                            "选择一个主包后即可保存。",
                            "Select a package to save this configuration.",
                        ),
                        13.0,
                        palette.muted,
                    ))
                },
            );
        let selected = form.selected(form.kind);
        let entries = catalog
            .resources
            .iter()
            .filter(|entry| entry.kind == form.kind && selectable(entry));
        let missing = selected
            .iter()
            .filter(|reference| !reference.is_empty() && !available(catalog, form.kind, reference));
        let group = div()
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
                    form.kind,
                    entry.reference.clone(),
                    display_name(&entry.name),
                    self.configuration_resource_caption(entry),
                    selected.contains(&entry.reference),
                    cx,
                )
            }))
            .children(missing.map(|reference| {
                if form.kind == NativeKind::Package {
                    self.text(
                        self.tr(
                            "原主包不可用。请选择一个已安装主包。",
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
                        form.kind,
                        reference.clone(),
                        self.tr("已保存的资源不可用", "Saved resource unavailable")
                            .into(),
                        short,
                        true,
                        cx,
                    )
                    .into_any_element()
                }
            }));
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
                if let Some(form) = shell.resource_settings.configuration_form.as_mut() {
                    form.choose(kind, &reference);
                    cx.notify();
                }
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
        assert_eq!(selection_with_package(Some(&saved), "old"), saved);
        let request = NativeApply {
            expected_revision: 2,
            operation_id: "change".into(),
            target: selection_with_package(Some(&saved), "new"),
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
