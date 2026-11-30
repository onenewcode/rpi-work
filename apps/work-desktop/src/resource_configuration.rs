//! Resource selection for an existing conversation.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    Context, Div, FocusHandle, PathPromptOptions, Stateful, Task, Window, div, point, prelude::*,
    px,
};
use rpi_extcore::reply::ReplyKind;
use work_client::{ClientError, LocalError};
use work_core::api::{
    NativeApply, NativeCatalog, NativeKind, NativeOperationStatus, NativeReadiness,
    NativeReference, NativeResource, NativeScope, NativeSelection, NativeSessionResources,
    NativeTools,
};
use work_viewmodel::resources::catalog::display_name;

use super::Shell;
use crate::data::{ResourceManagement, SessionResourceWrite};
use crate::icons::icon;

#[derive(Default)]
pub(super) struct Activity {
    pending: Option<Task<()>>,
    importing: Option<Task<()>>,
    uncertain: HashMap<(String, String), NativeApply>,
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
        self.configuration_catalog()?;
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
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.text(project.name.clone(), 14.0, self.palette.muted))
            .when(sessions.is_empty(), |list| {
                list.child(self.text(
                    self.tr("暂无会话", "No conversations yet"),
                    13.0,
                    self.palette.muted,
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
            }))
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
        form.pending = Some(cx.spawn(async move |this, cx| {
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
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let request = NativeApply {
            expected_revision: revision(base),
            operation_id: format!(
                "gpui-{}-{now}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ),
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
        let setup = div()
            .track_focus(&form.back)
            .tab_index(0)
            .tab_stop(false)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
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
                    .child(
                        self.text(form.name.clone(), 15.0, palette.text)
                            .min_w_0()
                            .truncate(),
                    ),
            );
        let setup = setup.when(
            form.pending.is_none() && activity.pending.is_none() && activity.importing.is_none(),
            |body| {
                body.child(
                    div().flex().child(
                        self.configuration_button(
                            "refresh-project-resources",
                            self.tr("读取节点配置", "Reload Node Configuration"),
                        )
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.focus_settings_title(window);
                            shell.read_resource_configuration(cx);
                            shell.read_resource_catalog(cx);
                        })),
                    ),
                )
            },
        );
        if form.pending.is_some() || activity.pending.is_some() || activity.importing.is_some() {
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
        let state = if base.readiness == NativeReadiness::Applying {
            self.tr(
                "节点正在应用会话资源…",
                "The node is applying conversation resources…",
            )
            .into()
        } else if base.configuration.is_none() {
            self.tr(
                "此会话尚未保存资源配置。",
                "This conversation has no saved resource configuration.",
            )
            .into()
        } else {
            match self.preferences.locale {
                super::super::settings::Locale::EnUs => {
                    format!("Saved revision {}", revision(base))
                }
                _ => format!("保存版本 {}", revision(base)),
            }
        };
        let setup = setup
            .child(self.text(state, 13.0, palette.muted))
            .when(
                saved.main_package != form.draft.main_package
                    && !saved.package_instructions.is_empty(),
                |body| body.child(self.text("保存后将清除原主包的专属指引。", 13.0, palette.muted)),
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
                list.child(self.text("此类别没有可选的已安装资源。", 13.0, palette.muted))
            })
            .children(entries.map(|entry| {
                let scope = match entry.scope {
                    NativeScope::Project => "项目",
                    NativeScope::Global => "全局",
                };
                let caption = entry.facts["version"].as_str().map_or_else(
                    || scope.to_owned(),
                    |version| format!("{scope} · {version}"),
                );
                self.configuration_row(
                    form.kind,
                    entry.reference.clone(),
                    display_name(&entry.name),
                    caption,
                    selected.contains(&entry.reference),
                    cx,
                )
            }))
            .children(missing.map(|reference| {
                if form.kind == NativeKind::Package {
                    self.text("原主包不可用。请选择一个已安装主包。", 13.0, palette.danger)
                        .into_any_element()
                } else {
                    let label = reference.strip_prefix("unresolved:").unwrap_or(reference);
                    let short: String = label.chars().take(160).collect();
                    self.configuration_row(
                        form.kind,
                        reference.clone(),
                        "已保存的资源不可用".into(),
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
        setup.child(actions).child(group)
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
        let palette = self.palette;
        self.configuration_button(gpui::SharedString::from(reference.clone()), "")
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
                self.text(
                    if selected {
                        if kind == NativeKind::Package {
                            "已选主包"
                        } else {
                            "移出配置"
                        }
                    } else {
                        "选择"
                    },
                    13.0,
                    palette.muted,
                )
                .flex_none(),
            )
            .on_click(cx.listener(move |shell, _, _, cx| {
                if let Some(form) = shell.resource_settings.configuration_form.as_mut() {
                    form.choose(kind, &reference);
                    cx.notify();
                }
            }))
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
