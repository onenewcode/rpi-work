//! Manage installed resources on the execution node.

use gpui::{Context, Div, FontWeight, Stateful, Window, div, point, prelude::*, px};
use rpi_extcore::reply::ReplyKind;
use work_client::{ClientError, LocalError};
use work_core::api::{
    NativeCatalog, NativeCopySource, NativeKind, NativeManagement, NativeReceipt, NativeResource,
    NativeResourceReferences, NativeResourceUsage, NativeScope,
};

use super::{ManagementTarget, ResourceTab, Shell};
use crate::shell::InstallFeedback;

const MAX_RESOURCE_OPERATIONS: usize = 16;

#[derive(Default)]
pub(super) struct Activity {
    next_operation: u64,
    pending: Vec<PendingInstall>,
    notices: Vec<(u64, Target, Outcome)>,
    uncertain: Vec<Target>,
}

struct PendingInstall {
    id: u64,
    target: Target,
    checking: bool,
    _task: gpui::Task<()>,
}

impl Activity {
    fn reconcile(&mut self, project: &ManagementTarget, catalog: &NativeCatalog) {
        let visible = |target: &Target| target.visible_from(project) && target.changed_in(catalog);
        self.uncertain.retain(|target| !visible(target));
        for (_, target, outcome) in &mut self.notices {
            if *outcome == Outcome::Unconfirmed && visible(target) {
                *outcome = Outcome::Visible;
            }
        }
    }
}

#[derive(Clone)]
struct Target {
    project: ManagementTarget,
    scope: NativeScope,
    kind: NativeKind,
    name: String,
    action: Action,
    previous: Option<NativeResource>,
    destination: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Install,
    Copy,
    Update,
    Reinstall,
    Remove,
}

impl Action {
    fn label(self, kind: NativeKind) -> &'static str {
        match self {
            Self::Install => install_label(kind),
            Self::Copy => "复制到",
            Self::Update => "更新",
            Self::Reinstall => "重装",
            Self::Remove => "卸载",
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Install => "安装",
            Self::Copy => "复制",
            Self::Update => "更新",
            Self::Reinstall => "重装",
            Self::Remove => "卸载",
        }
    }

    fn confirm(self) -> &'static str {
        match self {
            Self::Install => "信任并安装",
            Self::Copy => "确认复制",
            Self::Update => "信任并更新",
            Self::Reinstall => "信任并重装",
            Self::Remove => "确认卸载",
        }
    }

    fn receipt_name(self) -> &'static str {
        match self {
            Self::Install | Self::Copy => "install",
            Self::Update => "update",
            Self::Reinstall => "reinstall",
            Self::Remove => "remove",
        }
    }

    fn edits_source(self) -> bool {
        matches!(self, Self::Install | Self::Update | Self::Reinstall)
    }
}

impl Target {
    fn visible_from(&self, project: &ManagementTarget) -> bool {
        self.project.node == project.node
            && (self.scope == NativeScope::Global || self.project.project == project.project)
    }

    fn same_slot(&self, other: &Self) -> bool {
        self.visible_from(&other.project)
            && self.scope == other.scope
            && self.kind == other.kind
            && (self.name.eq_ignore_ascii_case(&other.name)
                || self
                    .uninstall_package()
                    .is_some_and(|package| other.uninstall_package() == Some(package)))
    }

    fn uninstall_package(&self) -> Option<&str> {
        self.previous.as_ref().and_then(uninstall_package)
    }

    fn catalog_entry<'a>(&self, catalog: &'a NativeCatalog) -> Option<&'a serde_json::Value> {
        catalog.resources.iter().find_map(|entry| {
            (entry.kind == self.kind
                && entry.scope == self.scope
                && entry.name.eq_ignore_ascii_case(&self.name))
            .then_some(&entry.facts)
        })
    }

    fn changed_in(&self, catalog: &NativeCatalog) -> bool {
        let entry = self.catalog_entry(catalog);
        if self.action == Action::Remove {
            return entry.is_none()
                && self.uninstall_package().is_none_or(|package| {
                    !catalog
                        .resources
                        .iter()
                        .any(|resource| uninstall_package(resource) == Some(package))
                });
        }
        entry.is_some_and(|entry| {
            self.previous.as_ref().is_none_or(|previous| {
                ["recordedDigest", "source", "version", "installed"]
                    .iter()
                    .any(|&field| entry[field] != previous.facts[field])
            })
        })
    }

    fn confirmed(&self, receipt: &NativeReceipt, catalog: &NativeCatalog) -> bool {
        let observation = &receipt.observation;
        let data = &observation["data"];
        if !receipt.success
            || observation["operation"] != self.action.receipt_name()
            || observation["name"] != self.name
            || observation["kind"] != serde_json::json!(self.kind)
            || observation["scope"] != serde_json::json!(self.scope)
        {
            return false;
        }
        let outcome = data["outcome"].as_str();
        match self.action {
            Action::Remove => return outcome == Some("removed") && self.changed_in(catalog),
            Action::Install | Action::Copy if outcome != Some("installed") => return false,
            Action::Update | Action::Reinstall
                if !matches!(outcome, Some("replaced" | "unchanged")) =>
            {
                return false;
            }
            _ => {}
        }
        let facts = &data["resource"];
        facts["recordedDigest"].as_str().is_some_and(|digest| {
            self.catalog_entry(catalog).is_some_and(|entry| {
                facts["name"] == self.name
                    && entry["name"] == facts["name"]
                    && entry["kind"] == facts["kind"]
                    && entry["scope"] == facts["scope"]
                    && entry["ownership"] == "resource"
                    && entry["installed"] == true
                    && entry["recordedDigest"] == digest
                    && entry["observed"]["sha256"] == digest
                    && entry["source"] == facts["source"]
                    && entry["version"] == facts["version"]
            })
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Confirmed,
    Rejected,
    Referenced,
    InUse,
    Unconfirmed,
    Visible,
}

impl Outcome {
    fn message(self, target: &Target) -> String {
        let action = target.action.verb();
        let name = target.uninstall_package().unwrap_or(&target.name);
        match self {
            Self::Confirmed => format!("{action}成功 · {name}"),
            Self::Rejected => format!("{action}失败 · {name}。请核对资源来源和节点状态。"),
            Self::Referenced => format!("{action}失败 · {name} 仍被已保存的项目或会话引用。"),
            Self::InUse => format!(
                "{action}失败 · 节点正在使用扩展目录。请结束占用该目录的 rpi 会话或等待安装结束后重试。"
            ),
            Self::Unconfirmed => format!("{action}结果待确认 · {name}。请刷新节点目录。"),
            Self::Visible if target.action == Action::Remove => format!("节点目录已无 {name}。"),
            Self::Visible => format!("节点目录中的 {name} 已变更。可查看详情核对来源和版本。"),
        }
    }

    fn feedback(self) -> InstallFeedback {
        match self {
            Self::Confirmed => InstallFeedback::Success,
            Self::Rejected | Self::Referenced | Self::InUse => InstallFeedback::Failed,
            Self::Unconfirmed | Self::Visible => InstallFeedback::Unconfirmed,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Source,
    Version,
}

impl Field {
    fn label(self) -> &'static str {
        match self {
            Self::Name => "资源名称",
            Self::Source => "节点来源路径",
            Self::Version => "版本（可选）",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

enum ReferenceCheck {
    Pending { _task: gpui::Task<()> },
    Ready(NativeResourceReferences),
    Failed(String),
}

pub(super) struct Form {
    project: Option<ManagementTarget>,
    kind: NativeKind,
    scope: NativeScope,
    action: Action,
    previous: Option<NativeResource>,
    values: [String; 3],
    field: Field,
    query: String,
    error: Option<&'static str>,
    submitted: Option<(gpui::FocusHandle, u64)>,
    references: Option<ReferenceCheck>,
}

impl Form {
    fn has_uninstall_clearance(&self) -> bool {
        self.action != Action::Remove
            || matches!(&self.references, Some(ReferenceCheck::Ready(report)) if report.entries.is_empty() && !report.more)
    }
}

impl Shell {
    pub(super) fn accept_resource_catalog(&mut self, result: Result<NativeCatalog, ()>) {
        if let (Ok(catalog), Some(project)) = (&result, self.resource_management_target()) {
            self.resource_settings.install.reconcile(&project, catalog);
        }
        self.resource_settings.catalog = Some(result);
    }

    pub(super) fn reconcile_destination_catalog(&mut self) {
        if let Some(target) = self
            .resource_settings
            .destination
            .as_ref()
            .and_then(|form| form.selected())
        {
            let project = ManagementTarget {
                node: target.node.into(),
                project: Some(target.project.into()),
            };
            self.resource_settings
                .install
                .reconcile(&project, target.catalog);
        }
    }

    pub(super) fn clear_destination_error(&mut self) {
        if let Some(form) = &mut self.resource_settings.install_form {
            form.error = None;
        }
    }

    pub(in crate::shell) fn resource_install_field_label(&self) -> Option<&'static str> {
        self.resource_settings
            .install_form
            .as_ref()
            .filter(|form| form.submitted.is_none() && form.action.edits_source())
            .map(|form| form.field.label())
    }

    pub(in crate::shell) fn finish_resource_install_field(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.resource_settings.install_form.as_ref() else {
            return;
        };
        if !form.action.edits_source() || form.submitted.is_some() {
            return;
        }
        match form.field {
            Field::Name => self.edit_resource_install_field(Field::Source, window, cx),
            Field::Source => self.edit_resource_install_field(Field::Version, window, cx),
            Field::Version => {}
        }
    }

    fn edit_resource_install_field(
        &mut self,
        field: Field,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.resource_settings.install_form.as_mut() else {
            return;
        };
        if !self.resource_search.buffer.is_committed()
            || form.field == field
            || form.submitted.is_some()
        {
            return;
        }
        form.values[form.field.index()] = self.resource_search.buffer.text.clone();
        form.field = field;
        form.error = None;
        self.resource_search.clear();
        self.resource_search
            .buffer
            .replace(None, &form.values[field.index()]);
        self.resource_search.buffer.select_all();
        self.resource_search.focus.focus(window);
        cx.notify();
    }

    fn begin_resource_install(
        &mut self,
        kind: NativeKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fixed_project = self.resource_settings.configuration_form.is_some();
        let active_kind = if fixed_project {
            Some(NativeKind::Package)
        } else {
            self.resource_tab.and_then(ResourceTab::kind)
        };
        if active_kind != Some(kind)
            || self.resource_settings.install_form.is_some()
            || !self.can_install_resource()
            || !self.resource_search.buffer.is_committed()
        {
            return;
        }
        let project = if fixed_project {
            let Some(project) = self.resource_management_target() else {
                return;
            };
            Some(project)
        } else {
            self.begin_resource_destination(window, cx);
            None
        };
        self.resource_settings.install_form = Some(Form {
            project,
            kind,
            scope: NativeScope::Project,
            action: Action::Install,
            previous: None,
            values: Default::default(),
            field: Field::Name,
            query: self.resource_search.buffer.text.clone(),
            error: None,
            submitted: None,
            references: None,
        });
        self.resource_search.clear();
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.resource_search.focus.focus(window);
        cx.notify();
    }

    fn begin_resource_change(
        &mut self,
        resource: NativeResource,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_resource(&resource, action)
            || !self.resource_search.buffer.is_committed()
        {
            return;
        }
        let Some(project) = self.resource_management_target() else {
            return;
        };
        let (scope, name) = if action == Action::Copy {
            let Some(name) = resource.copy_name() else {
                return;
            };
            let scope = match resource.scope {
                NativeScope::Project => NativeScope::Global,
                NativeScope::Global => NativeScope::Project,
            };
            self.begin_resource_copy_destination(scope, window, cx);
            (scope, name.to_owned())
        } else {
            (resource.scope, resource.name.clone())
        };
        let fields = ["source", "version"].map(|field| {
            resource.facts[field]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        });
        self.resource_search.focus.focus(window);
        let query = self.resource_search.buffer.text.clone();
        self.resource_search.clear();
        if action.edits_source() {
            self.resource_search.buffer.replace(None, &fields[0]);
            self.resource_search.buffer.select_all();
        }
        self.resource_settings.install_form = Some(Form {
            project: Some(project),
            kind: resource.kind,
            scope,
            action,
            values: [name, fields[0].clone(), fields[1].clone()],
            previous: Some(resource),
            field: Field::Source,
            query,
            error: None,
            submitted: None,
            references: None,
        });
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.refresh_uninstall_references(cx);
        cx.notify();
    }

    fn refresh_uninstall_references(&mut self, cx: &mut Context<Self>) {
        let Some(node) = &self.node else { return };
        let active_target = self.resource_management_target();
        let Some(form) = self.resource_settings.install_form.as_mut().filter(|form| {
            form.action == Action::Remove
                && form.submitted.is_none()
                && !matches!(form.references, Some(ReferenceCheck::Pending { .. }))
        }) else {
            return;
        };
        let (Some(project), Some(resource)) = (&form.project, &form.previous) else {
            return;
        };
        if Some(project) != active_target.as_ref() {
            return;
        }
        let target = project.clone();
        let reference = resource.reference.clone();
        let read = node.read_native_resource_references(target.project.clone(), reference.clone());
        form.references = Some(ReferenceCheck::Pending {
            _task: cx.spawn(async move |this, cx| {
                let result = match read.await {
                    Ok(Ok(report)) => ReferenceCheck::Ready(report),
                    Ok(Err(error)) => ReferenceCheck::Failed(error.to_string()),
                    Err(error) => ReferenceCheck::Failed(error.to_string()),
                };
                let _ = this.update(cx, |shell, cx| {
                    if shell.resource_management_target().as_ref() == Some(&target)
                        && let Some(form) = shell.resource_settings.install_form.as_mut()
                        && form
                            .previous
                            .as_ref()
                            .is_some_and(|resource| resource.reference == reference)
                        && matches!(form.references, Some(ReferenceCheck::Pending { .. }))
                    {
                        form.references = Some(result);
                        cx.notify();
                    }
                });
            }),
        });
        cx.notify();
    }

    pub(super) fn resume_resource_uninstall(&mut self, cx: &mut Context<Self>) {
        if let Some(mut form) = self.resource_settings.uninstall_return.take()
            && form.project == self.resource_management_target()
        {
            form.references = None;
            self.resource_settings.install_form = Some(form);
            self.read_resource_catalog(cx);
            self.refresh_uninstall_references(cx);
        }
    }

    fn can_change_resource(&self, resource: &NativeResource, action: Action) -> bool {
        self.resource_tab
            .is_some_and(|tab| tab.includes_installed(resource))
            && self.resource_settings.install_form.is_none()
            && self.resource_install_capacity()
            && !self.resource_management_target().is_some_and(|project| {
                self.resource_settings.install.pending.iter().any(|job| {
                    job.target.visible_from(&project)
                        && job.target.scope == resource.scope
                        && job.target.kind == resource.kind
                        && job.target.name.eq_ignore_ascii_case(&resource.name)
                })
            })
            && (self.resource_project_target().is_some()
                || (action == Action::Remove
                    && resource.scope == NativeScope::Global
                    && matches!(&self.resource_settings.catalog, Some(Ok(catalog)) if catalog.manages_global_resources)))
            && resource.facts["installed"] == true
            && match action {
                Action::Copy => {
                    resource.facts["copySupported"] == true && resource.copy_name().is_some()
                }
                Action::Remove => {
                    resource.facts["ownership"] == "resource"
                        || uninstall_package(resource).is_some()
                }
                _ => resource.facts["ownership"] == "resource",
            }
            && matches!(&self.resource_settings.catalog, Some(Ok(catalog)) if catalog.protects_saved_references)
    }

    pub(super) fn resource_remove_button(
        &self,
        resource: &NativeResource,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        self.can_change_resource(resource, Action::Remove).then(|| {
            let resource = resource.clone();
            self.resource_action_button("remove-installed-resource", self.tr("卸载", "Uninstall"))
                .h(px(34.0))
                .flex_none()
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.begin_resource_change(resource.clone(), Action::Remove, window, cx);
                }))
        })
    }

    pub(super) fn resource_change_buttons(
        &self,
        resource: &NativeResource,
        show_remove: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let actions = [
            Action::Copy,
            Action::Update,
            Action::Reinstall,
            Action::Remove,
        ]
        .into_iter()
        .filter(|&action| show_remove || action != Action::Remove)
        .filter(|&action| self.can_change_resource(resource, action))
        .filter(|&action| {
            action != Action::Update || self.resource_update_offer(resource).is_none()
        });
        (actions.clone().next().is_some()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(actions.map(|action| {
                    let label = action.label(resource.kind);
                    let resource = resource.clone();
                    self.resource_action_button(label, label)
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            shell.begin_resource_change(resource.clone(), action, window, cx);
                        }))
                }))
        })
    }

    pub(super) fn cancel_resource_install(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(form) = self.resource_settings.install_form.take() else {
            return false;
        };
        self.resource_settings.destination = None;
        self.resource_search.clear();
        self.resource_search.buffer.replace(None, &form.query);
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        if let Some(form) = &self.resource_settings.configuration_form {
            form.focus_back(window);
        } else {
            self.resource_search.focus.focus(window);
        }
        cx.notify();
        true
    }

    pub(super) fn resource_install_in_progress(&self) -> bool {
        !self.resource_settings.install.pending.is_empty() || self.plugin_install_pending()
    }

    pub(super) fn resource_install_pending_on(&self, node: &str) -> bool {
        self.resource_settings
            .install
            .pending
            .iter()
            .any(|job| job.target.project.node == node)
            || self.portal_install_pending_on(node)
            || (node == "local" && self.plugin_install_pending())
    }

    fn resource_install_capacity(&self) -> bool {
        self.resource_settings.install.pending.len() < MAX_RESOURCE_OPERATIONS
    }

    fn can_install_resource(&self) -> bool {
        self.node.is_some()
            && (self.resource_settings.configuration_form.is_none()
                || matches!(self.resource_settings.catalog, Some(Ok(_))))
            && self.resource_install_capacity()
    }

    fn submit_resource_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.resource_install_capacity() || !self.resource_search.buffer.is_committed() {
            return;
        }
        let current = self.resource_management_target();
        let (Some(node), panel) = (&self.node, &mut self.resource_settings) else {
            return;
        };
        let Some(form) = &mut panel.install_form else {
            return;
        };
        if form.submitted.is_some() || !form.has_uninstall_clearance() {
            return;
        }
        let copying = form.action == Action::Copy;
        let (project, client, catalog, destination) = if copying {
            let (Some(origin), Some(target)) = (
                form.project.as_ref(),
                panel
                    .destination
                    .as_ref()
                    .and_then(|picker| picker.portal_target(form.scope)),
            ) else {
                return;
            };
            if target.node != origin.node {
                return;
            }
            (
                ManagementTarget {
                    node: origin.node.clone(),
                    project: target
                        .project
                        .map(str::to_owned)
                        .or_else(|| origin.project.clone()),
                },
                target.client.clone(),
                target.catalog,
                Some(target.label),
            )
        } else if let Some(picker) = &panel.destination {
            let Some(target) = picker.selected() else {
                return;
            };
            (
                ManagementTarget {
                    node: target.node.into(),
                    project: Some(target.project.into()),
                },
                target.client.clone(),
                target.catalog,
                Some(target.label(form.scope)),
            )
        } else {
            let (Some(project), Some(Ok(catalog))) = (current, &panel.catalog) else {
                return;
            };
            if form.project.as_ref() != Some(&project) {
                return;
            }
            (project, node.resource_client(), catalog, None)
        };
        if form.action.edits_source() {
            form.values[form.field.index()] = self.resource_search.buffer.text.clone();
        }
        let [name, source, version] = form.values.each_ref().map(|value| value.trim());
        let target = Target {
            project: project.clone(),
            scope: form.scope,
            kind: form.kind,
            name: name.to_owned(),
            action: form.action,
            previous: if copying { None } else { form.previous.clone() },
            destination,
        };
        form.error = if panel
            .install
            .pending
            .iter()
            .any(|job| job.target.same_slot(&target))
        {
            Some("这项资源已有正在进行的操作。")
        } else if matches!(form.action, Action::Install | Action::Copy)
            && target.catalog_entry(catalog).is_some()
        {
            Some(if copying {
                "目标位置已有同名资源，请选择其他位置。"
            } else {
                "该范围已有同名资源，请更换名称或范围。"
            })
        } else if panel
            .install
            .uncertain
            .iter()
            .any(|prior| prior.same_slot(&target))
        {
            Some("此资源的上次操作仍待节点确认，请返回目录刷新。")
        } else if target.previous.as_ref().is_some_and(|previous| {
            !catalog.protects_saved_references
                || !catalog.resources.iter().any(|entry| {
                    entry.reference == previous.reference
                        && entry.facts["source"] == previous.facts["source"]
                        && entry.facts["version"] == previous.facts["version"]
                        && entry.facts["observed"]["sha256"] == previous.facts["observed"]["sha256"]
                })
        }) {
            Some("节点目录已更新，请返回目录重新打开资源。")
        } else if form.action == Action::Install && !valid_install_name(name) {
            Some("名称须以 ASCII 字母或数字开头，可使用点、下划线和连字符，最多 96 字符。")
        } else if form.action.edits_source()
            && (source.is_empty()
                || source.chars().any(char::is_control)
                || version.chars().any(char::is_control))
        {
            Some("请填写节点上的来源路径。路径和版本须为单行文本。")
        } else {
            None
        };
        if form.error.is_some() {
            self.resource_settings
                .scroll
                .set_offset(point(px(0.0), px(0.0)));
            cx.notify();
            return;
        }
        let reference = target
            .previous
            .as_ref()
            .map(|entry| entry.reference.clone())
            .unwrap_or_default();
        let source = source.to_owned();
        let version = (!version.is_empty()).then(|| version.to_owned());
        let request = match form.action {
            Action::Install => NativeManagement::Install {
                scope: target.scope,
                kind: target.kind,
                name: target.name.clone(),
                source,
                version,
                trusted: true,
            },
            Action::Copy => {
                let (Some(previous), Some(origin)) = (&form.previous, &form.project) else {
                    return;
                };
                NativeManagement::Copy {
                    source: NativeCopySource {
                        project: origin.project.clone(),
                        reference: previous.reference.clone(),
                    },
                    scope: target.scope,
                    trusted: true,
                }
            }
            Action::Update => NativeManagement::Update {
                reference,
                source,
                version,
                trusted: true,
            },
            Action::Reinstall => NativeManagement::Reinstall {
                reference,
                source,
                version,
                trusted: true,
            },
            Action::Remove => NativeManagement::Remove { reference },
        };
        let operation = panel.install.next_operation;
        panel.install.next_operation += 1;
        let (checking, phase) = tokio::sync::oneshot::channel();
        let write = node.manage_native_resource(client, project.project, request, checking);
        if matches!(form.action, Action::Install | Action::Copy | Action::Remove) {
            let back = cx.focus_handle();
            back.focus(window);
            form.submitted = Some((back, operation));
            panel.destination = None;
            panel.scroll.set_offset(point(px(0.0), px(0.0)));
        } else {
            self.cancel_resource_install(window, cx);
        }
        self.resource_settings
            .install
            .notices
            .retain(|(_, prior, _)| !prior.same_slot(&target));
        let pending_target = target.clone();
        let task = cx.spawn(async move |this, cx| {
            if phase.await.is_ok() {
                let _ = this.update(cx, |shell, cx| {
                    if let Some(job) = shell
                        .resource_settings
                        .install
                        .pending
                        .iter_mut()
                        .find(|job| job.id == operation)
                    {
                        job.checking = true;
                        cx.notify();
                    }
                });
            }
            let result = write.await.ok();
            let _ = this.update(cx, |shell, cx| {
                shell.finish_resource_install(operation, target, result, cx)
            });
        });
        self.resource_settings.install.pending.push(PendingInstall {
            id: operation,
            target: pending_target,
            checking: false,
            _task: task,
        });
        cx.notify();
    }

    fn finish_resource_install(
        &mut self,
        operation: u64,
        target: Target,
        result: Option<crate::data::ResourceManagement>,
        cx: &mut Context<Self>,
    ) {
        let receipt = result.as_ref().map(|result| &result.receipt);
        let outcome = match receipt {
            Some(Ok(receipt)) if receipt.observation["data"]["outcome"] == "inUse" => {
                Outcome::InUse
            }
            Some(Ok(receipt)) if receipt.observation["data"]["outcome"] == "unconfirmed" => {
                Outcome::Unconfirmed
            }
            Some(Ok(receipt)) if !receipt.success => Outcome::Rejected,
            Some(Ok(receipt))
                if result
                    .as_ref()
                    .and_then(|result| result.observed.as_ref())
                    .is_some_and(|catalog| target.confirmed(receipt, catalog)) =>
            {
                Outcome::Confirmed
            }
            Some(Err(error))
                if error
                    .to_string()
                    .contains("resource is referenced by a saved ") =>
            {
                Outcome::Referenced
            }
            Some(Err(error)) if resource_install_rejected(error) => Outcome::Rejected,
            _ => Outcome::Unconfirmed,
        };
        let current = self.resource_management_target();
        let rebind = current
            .as_ref()
            .is_some_and(|project| project.node == target.project.node)
            && receipt
                .and_then(|receipt| receipt.as_ref().ok())
                .is_some_and(|receipt| self.resource_receipt_released_session(receipt));
        let visible = current
            .as_ref()
            .is_some_and(|project| target.visible_from(project));
        let activity = &mut self.resource_settings.install;
        activity.pending.retain(|job| job.id != operation);
        if outcome == Outcome::Unconfirmed {
            activity.uncertain.push(target.clone());
        }
        activity.notices.push((operation, target, outcome));
        if activity.notices.len() > MAX_RESOURCE_OPERATIONS {
            activity.notices.remove(0);
        }
        if visible
            && (self.resource_tab.is_some() || self.resource_settings.configuration_form.is_some())
        {
            // The receipt snapshot can predate another finished write. Refresh the visible scope.
            self.resource_settings.pending = None;
            self.read_resource_catalog(cx);
        }
        if rebind {
            self.rebind_session(cx);
        }
        if outcome == Outcome::Referenced
            && let Some(form) = self.resource_settings.install_form.as_mut()
            && form.action == Action::Remove
            && form
                .submitted
                .as_ref()
                .is_some_and(|(_, id)| *id == operation)
        {
            form.submitted = None;
            form.error = Some("资源引用已变化，请重新核对后再卸载。");
            self.refresh_uninstall_references(cx);
        }
        cx.notify();
    }

    pub(super) fn resource_receipt_released_session(&self, receipt: &NativeReceipt) -> bool {
        self.session.is_some_and(|index| {
            let session = &self.snapshot.sessions[index].id;
            receipt.observation["releasedSessions"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id == session))
        })
    }

    pub(super) fn resource_install_button(
        &self,
        kind: NativeKind,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        self.can_install_resource().then(|| {
            self.resource_action_button("install-resource", install_label(kind))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.begin_resource_install(kind, window, cx)
                }))
        })
    }

    pub(super) fn resource_install_notice(&self, kind: Option<NativeKind>) -> Option<Div> {
        let project = self.resource_management_target();
        self.resource_install_notices(|_, target| {
            (Some(target.kind) == kind
                || (kind == Some(NativeKind::Skill)
                    && target
                        .previous
                        .as_ref()
                        .is_some_and(super::portal::is_skill_bundle)))
                && (target.destination.is_some()
                    || project
                        .as_ref()
                        .is_some_and(|project| target.visible_from(project)))
        })
    }

    fn resource_install_notices(&self, matches: impl Fn(u64, &Target) -> bool) -> Option<Div> {
        let activity = &self.resource_settings.install;
        let pending = activity
            .pending
            .iter()
            .filter(|job| matches(job.id, &job.target));
        let notice = activity
            .notices
            .iter()
            .rev()
            .find(|(id, target, _)| matches(*id, target));
        if pending.clone().next().is_none() && notice.is_none() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .mb_3()
                .children(pending.map(|job| {
                    let stage = if job.checking {
                        "正在核对节点目录".to_owned()
                    } else {
                        format!("正在{}", job.target.action.verb())
                    };
                    self.resource_install_feedback(
                        job.id,
                        &job.target,
                        format!(
                            "{stage} · {}",
                            job.target.uninstall_package().unwrap_or(&job.target.name)
                        ),
                        InstallFeedback::Working,
                        job.checking,
                    )
                }))
                .children(notice.map(|(id, target, outcome)| {
                    self.resource_install_feedback(
                        *id,
                        target,
                        outcome.message(target),
                        outcome.feedback(),
                        false,
                    )
                })),
        )
    }

    fn resource_install_feedback(
        &self,
        id: u64,
        target: &Target,
        message: String,
        feedback: InstallFeedback,
        checking: bool,
    ) -> Stateful<Div> {
        let message = if let Some(destination) = &target.destination {
            format!("{message}\n{destination}")
        } else {
            message
        };
        let status = if target.action == Action::Install {
            self.resource_install_progress("native-install-status", message, feedback, checking)
        } else {
            self.install_feedback("native-install-status", message, feedback)
        };
        div().id(("native-resource-operation", id)).child(status)
    }

    pub(super) fn resource_install_form(&self, form: &Form, cx: &mut Context<Self>) -> (Div, Div) {
        let palette = self.palette;
        if let Some((back, operation)) = &form.submitted {
            let body = div()
                .flex()
                .flex_col()
                .gap_3()
                .max_w(px(620.0))
                .child(
                    self.text(form.action.label(form.kind), 22.0, palette.text)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .children(self.resource_install_notices(|id, _| id == *operation));
            let actions = self
                .resource_form_actions()
                .child(
                    self.dialog_button(
                        "back-after-resource-install",
                        self.tr("返回", "Back"),
                        true,
                        false,
                    )
                    .h(px(44.0))
                    .px_4()
                    .tab_index(0)
                    .track_focus(back)
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.cancel_resource_install(window, cx);
                    })),
                )
                .child(self.resource_confirm_button(
                    "confirm-resource-install",
                    form.action.confirm(),
                    false,
                ));
            return (body, actions);
        }
        let can_confirm = self.resource_install_capacity()
            && form.has_uninstall_clearance()
            && self.resource_search.buffer.is_committed()
            && self.resource_settings.destination.as_ref().map_or_else(
                || matches!(&self.resource_settings.catalog, Some(Ok(_))),
                |picker| {
                    if form.action == Action::Copy {
                        picker.portal_target(form.scope).is_some()
                    } else {
                        picker.selected().is_some()
                    }
                },
            );
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .max_w(px(620.0))
            .child(
                self.text(form.action.label(form.kind), 22.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .children(self.resource_destination(cx))
            .when(form.action.edits_source(), |body| {
                body.child(self.text(
                    match form.kind {
                        NativeKind::Skill => {
                            "填写包含 SKILL.md 的目录，可用项目相对路径或节点授权的绝对路径。"
                        }
                        NativeKind::Extension => {
                            "填写已构建的原生库，可用项目相对路径或节点授权的绝对路径。"
                        }
                        NativeKind::Package => {
                            "填写Package 目录，可用项目相对路径或节点授权的绝对路径。"
                        }
                    },
                    13.0,
                    palette.muted,
                ))
            })
            .when_some(form.previous.as_ref(), |body, resource| {
                let scope = match resource.scope {
                    NativeScope::Project => "当前项目",
                    NativeScope::Global => "节点全局",
                };
                let package = uninstall_package(resource);
                let name = if form.action == Action::Copy {
                    resource.copy_name().unwrap_or(&resource.name)
                } else {
                    package.unwrap_or(&resource.name)
                };
                body.child(self.text(format!("{name} · {scope}"), 14.0, palette.text))
                    .when(form.action == Action::Remove && package.is_some(), |body| {
                        body.child(self.text(
                            "将卸载此扩展包及其安装的库和附带文件。",
                            13.0,
                            palette.muted,
                        ))
                    })
                    .when(
                        form.action == Action::Remove && super::portal::is_skill_bundle(resource),
                        |body| {
                            body.child(self.text(
                                self.tr(
                                    "卸载将移除此技能包及其中的所有技能。",
                                    "Uninstalling removes this bundle and all its skills.",
                                ),
                                13.0,
                                palette.muted,
                            ))
                        },
                    )
                    .when(
                        form.action == Action::Remove && resource.kind == NativeKind::Extension,
                        |body| {
                            body.child(self.text(
                                "卸载可能会重新连接占用该目录的空闲会话。",
                                13.0,
                                palette.muted,
                            ))
                        },
                    )
            })
            .when(form.action == Action::Remove, |body| {
                body.children(
                    form.previous
                        .as_ref()
                        .and_then(|resource| self.plugin_uninstall_impact(resource)),
                )
                .child(self.uninstall_references(form, cx))
            })
            .when_some(form.error, |body, error| {
                body.child(self.text(error, 13.0, palette.danger))
            })
            .when(
                matches!(form.action, Action::Install | Action::Copy),
                |body| {
                    body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                self.text(
                                    if form.action == Action::Copy {
                                        "复制范围"
                                    } else {
                                        "安装范围"
                                    },
                                    13.0,
                                    palette.text,
                                )
                                .w(px(100.0))
                                .flex_none(),
                            )
                            .children(
                                [
                                    (
                                        NativeScope::Project,
                                        if form.project.is_some() && form.action != Action::Copy {
                                            "当前项目"
                                        } else {
                                            "所选项目"
                                        },
                                    ),
                                    (NativeScope::Global, "节点全局"),
                                ]
                                .map(|(scope, label)| {
                                    self.resource_action_button(label, label)
                                        .when(scope == form.scope, |button| {
                                            button
                                                .bg(palette.subtle)
                                                .border_color(palette.strong_line)
                                        })
                                        .on_click(cx.listener(move |shell, _, _, cx| {
                                            if let Some(form) =
                                                shell.resource_settings.install_form.as_mut()
                                            {
                                                form.scope = scope;
                                                form.error = None;
                                                if form.action == Action::Copy {
                                                    shell.set_destination_scope(scope, cx);
                                                }
                                                cx.notify();
                                            }
                                        }))
                                }),
                            ),
                    )
                },
            )
            .when(form.action == Action::Install, |body| {
                body.child(self.resource_install_field(form, Field::Name, cx))
            })
            .when(form.action.edits_source(), |body| {
                body.children(
                    [Field::Source, Field::Version]
                        .map(|field| self.resource_install_field(form, field, cx)),
                )
                .child(self.text(
                    "请确认信任填写的节点来源。",
                    13.0,
                    palette.muted,
                ))
            });
        let actions =
            self.resource_form_actions()
                .child(
                    self.resource_action_button("cancel-resource-install", "取消")
                        .when(!form.action.edits_source(), |button| {
                            button.track_focus(&self.resource_search.focus)
                        })
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.cancel_resource_install(window, cx);
                        })),
                )
                .child(
                    self.resource_confirm_button(
                        "confirm-resource-install",
                        form.action.confirm(),
                        can_confirm,
                    )
                    .when(can_confirm, |button| {
                        button.on_click(cx.listener(|shell, _, window, cx| {
                            shell.submit_resource_install(window, cx)
                        }))
                    }),
                );
        (body, actions)
    }

    fn plugin_uninstall_impact(&self, resource: &NativeResource) -> Option<Div> {
        if resource.scope != NativeScope::Global
            || !self.node.as_ref().is_some_and(crate::data::Node::is_local)
        {
            return None;
        }
        let related = |entry: &NativeResource| {
            entry.reference == resource.reference
                || uninstall_package(resource)
                    .is_some_and(|package| uninstall_package(entry) == Some(package))
        };
        let catalog = self.resource_settings.catalog.as_ref()?.as_ref().ok()?;
        let names: Vec<_> = self
            .desktop_plugins
            .archives
            .records()
            .iter()
            .filter(|record| {
                catalog.resources.iter().any(|entry| {
                    related(entry) && plugin_declares_resource(&record.manifest, entry)
                })
            })
            .map(|record| record.manifest.name.as_str())
            .collect();
        (!names.is_empty()).then(|| {
            div().flex().flex_col().gap_1()
                .child(self.text(self.tr(
                    "以下本机插件声明了此资源，卸载后可能影响这些插件。",
                    "These local plugins declare this resource. Uninstalling it may affect them.",
                ), 13.0, self.palette.muted))
                .children(names.into_iter().map(|name| self.text(name.to_owned(), 13.0, self.palette.text)))
        })
    }

    fn uninstall_references(&self, form: &Form, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let body = div().flex().flex_col().gap_2();
        let retry = |label| {
            self.resource_action_button("refresh-uninstall-references", label)
                .on_click(cx.listener(|shell, _, _, cx| shell.refresh_uninstall_references(cx)))
        };
        let report = match &form.references {
            Some(ReferenceCheck::Ready(report)) => report,
            Some(ReferenceCheck::Failed(error)) => {
                let message = self.tr("无法检查资源引用。", "Could not check resource references.");
                return body
                    .child(self.text(message, 13.0, palette.danger))
                    .child(self.text(error.clone(), 12.0, palette.muted))
                    .child(div().child(retry(self.tr("重试", "Retry"))));
            }
            _ => {
                return body.child(self.text(
                    self.tr(
                        "正在检查项目和会话引用…",
                        "Checking project and conversation references…",
                    ),
                    13.0,
                    palette.muted,
                ));
            }
        };
        if report.entries.is_empty() && !report.more {
            return body.child(self.text(
                self.tr(
                    "没有已保存的项目或会话引用。",
                    "No saved project or conversation references.",
                ),
                13.0,
                palette.muted,
            ));
        }
        body.child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .justify_between()
                .child(self.text(
                    self.tr("请先解除以下引用", "Remove these references first"),
                    14.0,
                    palette.text,
                ))
                .child(retry(self.tr("刷新引用", "Refresh References"))),
        )
        .children(
            report
                .entries
                .iter()
                .enumerate()
                .map(|(index, usage)| self.uninstall_reference_row(index, usage, cx)),
        )
        .when(report.more, |body| {
            body.child(self.text(
                self.tr(
                    "还有更多引用。解除已列出的引用后可重新检查。",
                    "More references remain. Refresh after removing the listed references.",
                ),
                12.0,
                palette.muted,
            ))
        })
    }

    fn uninstall_reference_row(
        &self,
        index: usize,
        usage: &NativeResourceUsage,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (project_id, session) = match usage {
            NativeResourceUsage::ProjectDefault { project_id } => (project_id, None),
            NativeResourceUsage::Session {
                project_id,
                session_id,
                ..
            } => (project_id, Some(session_id)),
        };
        let project = self
            .snapshot
            .projects
            .iter()
            .find(|item| item.id == *project_id && !item.removed);
        let project_label = project.map_or(project_id.as_str(), |item| item.name.as_str());
        let visible_session = session.and_then(|id| {
            self.snapshot
                .sessions
                .iter()
                .find(|item| item.id == *id && item.project_id == *project_id && item.visible())
        });
        let (title, description) = match usage {
            NativeResourceUsage::ProjectDefault { .. } => (
                project_label.to_owned(),
                self.tr("项目默认配置", "Project defaults").to_owned(),
            ),
            NativeResourceUsage::Session {
                title,
                archived,
                saved,
                pending,
                ..
            } => {
                let state = match (*saved, *pending) {
                    (true, true) => self.tr(
                        "已保存配置和待应用变更",
                        "Saved configuration and pending change",
                    ),
                    (_, true) => self.tr("待应用变更", "Pending change"),
                    _ => self.tr("已保存配置", "Saved configuration"),
                };
                let description = if *archived {
                    format!(
                        "{project_label} · {state} · {}",
                        self.tr("已归档，请先恢复", "Archived. Unarchive to edit.")
                    )
                } else {
                    format!("{project_label} · {state}")
                };
                let title = visible_session
                    .map(|item| item.title.as_str())
                    .filter(|title| !title.is_empty())
                    .or(title.as_deref().filter(|title| !title.is_empty()))
                    .unwrap_or_else(|| self.tr("未命名会话", "Untitled conversation"));
                (title.to_owned(), description)
            }
        };
        let can_edit = if session.is_some() {
            visible_session.is_some()
        } else {
            project.is_some()
        };
        let palette = self.palette;
        div()
            .id(("uninstall-reference", index))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .rounded(px(6.0))
            .bg(palette.subtle)
            .px_2()
            .py_1()
            .child(
                div()
                    .min_w_0()
                    .child(self.text(title, 13.0, palette.text))
                    .child(self.text(description, 12.0, palette.muted)),
            )
            .when(can_edit, |row| {
                let project = project_id.clone();
                let session = session.cloned();
                row.child(
                    self.resource_action_button(
                        "edit-uninstall-reference",
                        self.tr("打开配置", "Open Configuration"),
                    )
                    .h(px(34.0))
                    .flex_none()
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        if shell.resource_settings.uninstall_return.is_some()
                            || !shell
                                .resource_settings
                                .install_form
                                .as_ref()
                                .is_some_and(|form| {
                                    form.action == Action::Remove && form.submitted.is_none()
                                })
                        {
                            return;
                        }
                        match session.as_deref() {
                            Some(id) => shell.open_session_resource_configuration(id, window, cx),
                            None => shell.open_project_resource_form(&project, window, cx),
                        }
                        if shell.resource_settings.configuration_form.is_some()
                            || shell.resource_settings.project_defaults.is_some()
                        {
                            shell.resource_settings.uninstall_return =
                                shell.resource_settings.install_form.take();
                            cx.notify();
                        }
                    })),
                )
            })
    }

    fn resource_install_field(&self, form: &Form, field: Field, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let row = div().flex().items_center().gap_2().child(
            self.text(field.label(), 13.0, palette.text)
                .w(px(100.0))
                .flex_none(),
        );
        if form.field == field {
            row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .h(px(44.0))
                    .px_2()
                    .border_1()
                    .border_color(palette.strong_line)
                    .rounded(px(6.0))
                    .child(self.resource_search_input(cx)),
            )
        } else {
            let value = &form.values[field.index()];
            row.child(
                self.resource_action_button(field.label(), "")
                    .flex_1()
                    .min_w_0()
                    .justify_start()
                    .child(
                        self.text(
                            if value.is_empty() {
                                "未填写".into()
                            } else {
                                value.clone()
                            },
                            13.0,
                            palette.text,
                        )
                        .truncate(),
                    )
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.edit_resource_install_field(field, window, cx)
                    })),
            )
        }
    }

    pub(super) fn resource_action_button(
        &self,
        id: &'static str,
        label: &'static str,
    ) -> Stateful<Div> {
        self.button(id, label)
            .h(px(44.0))
            .px_3()
            .tab_index(0)
            .border_1()
            .border_color(self.palette.line)
            .focus(|button| button.border_color(self.palette.strong_line))
    }
}

pub(super) fn resource_install_rejected(error: &ClientError) -> bool {
    crate::shell::rejected(error)
        || matches!(
            error,
            ClientError::Local(
                LocalError::InvalidInput(_)
                    | LocalError::NotFound(_)
                    | LocalError::Unsupported(_)
                    | LocalError::PortalUnavailable(_)
                    | LocalError::Service {
                        kind: ReplyKind::InvalidInput
                            | ReplyKind::AccessDenied
                            | ReplyKind::Conflict,
                        ..
                    }
            )
        )
}

fn uninstall_package(resource: &NativeResource) -> Option<&str> {
    (resource.kind == NativeKind::Extension
        && resource.scope == NativeScope::Global
        && resource.facts["ownership"] == "legacy-native")
        .then(|| resource.facts["uninstallPackage"].as_str())
        .flatten()
}

fn valid_install_name(name: &str) -> bool {
    name.len() <= 96
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && !name.ends_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn install_label(kind: NativeKind) -> &'static str {
    match kind {
        NativeKind::Skill => "安装技能",
        NativeKind::Extension => "安装插件",
        NativeKind::Package => "安装 Package",
    }
}

fn plugin_declares_resource(
    manifest: &work_plugin_api::Manifest,
    resource: &NativeResource,
) -> bool {
    resource.scope == NativeScope::Global
        && (manifest
            .external_dependencies()
            .any(|dependency| dependency.kind == resource.kind && dependency.name == resource.name)
            || manifest.resources.iter().any(|declared| {
                declared.kind == resource.kind
                    && declared.name == resource.name
                    && resource.facts["version"] == declared.version
            }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use work_core::api::NativeResource;

    #[test]
    fn plugin_impact_matches_declared_global_resources() {
        let manifest = serde_json::from_value(json!({
            "schemaVersion": 2, "id": "example", "name": "Example", "version": "1.0.0",
            "engines": {"work": "*"},
            "dependencies": [{"kind": "extension", "name": "review", "version": "^1"}],
            "resources": [{"kind": "skill", "name": "review", "version": "1.0.0",
                "source": {"type": "bundled", "path": "skills/review"}}]
        }))
        .unwrap();
        let mut resource = NativeResource {
            reference: "example".into(),
            scope: NativeScope::Global,
            kind: NativeKind::Extension,
            name: "review".into(),
            facts: json!({"version": "1.0.0"}),
        };
        assert!(plugin_declares_resource(&manifest, &resource));
        resource.kind = NativeKind::Skill;
        assert!(plugin_declares_resource(&manifest, &resource));
        resource.facts["version"] = json!("2.0.0");
        assert!(!plugin_declares_resource(&manifest, &resource));
        resource.kind = NativeKind::Extension;
        resource.scope = NativeScope::Project;
        assert!(!plugin_declares_resource(&manifest, &resource));
    }

    #[test]
    fn an_unconfirmed_global_install_tracks_the_same_slot_from_another_project() {
        let mut first = Target {
            project: ManagementTarget {
                node: "node".into(),
                project: Some("alpha".into()),
            },
            scope: NativeScope::Global,
            kind: NativeKind::Skill,
            name: "Example".into(),
            action: Action::Install,
            previous: None,
            destination: None,
        };
        let mut second = first.clone();
        second.project.project = Some("beta".into());
        second.name = "example".into();
        assert!(first.same_slot(&second));
        second.project.node = "other".into();
        assert!(!first.same_slot(&second));
        second.project.node = first.project.node.clone();
        first.scope = NativeScope::Project;
        second.scope = NativeScope::Project;
        assert!(!first.same_slot(&second));
    }

    #[test]
    fn a_lost_receipt_requires_a_change_in_the_same_catalog_slot() {
        let resource = NativeResource {
            reference: "original".into(),
            scope: NativeScope::Global,
            kind: NativeKind::Extension,
            name: "example".into(),
            facts: json!({"recordedDigest":"original","version":"1.0.0","installed":true}),
        };
        let mut target = Target {
            project: ManagementTarget {
                node: "node".into(),
                project: Some("alpha".into()),
            },
            scope: resource.scope,
            kind: resource.kind,
            name: resource.name.clone(),
            action: Action::Reinstall,
            previous: Some(resource.clone()),
            destination: None,
        };
        let mut catalog = NativeCatalog {
            protects_saved_references: true,
            manages_global_resources: false,
            profile: serde_json::Value::Null,
            resources: vec![resource],
            diagnostics: Vec::new(),
        };
        assert!(!target.changed_in(&catalog));
        catalog.resources[0].facts["version"] = json!("2.0.0");
        assert!(target.changed_in(&catalog));
        target.action = Action::Remove;
        assert!(!target.changed_in(&catalog));
        catalog.resources[0].scope = NativeScope::Project;
        assert!(target.changed_in(&catalog));
        let mut receipt = NativeReceipt {
            success: true,
            diagnostics: String::new(),
            observation: json!({"operation":"remove","scope":"global","kind":"extension","name":"example","data":{"outcome":"absent"}}),
        };
        assert!(!target.confirmed(&receipt, &catalog));
        receipt.observation["data"]["outcome"] = json!("removed");
        assert!(target.confirmed(&receipt, &catalog));
    }

    #[test]
    fn an_uninstall_waits_until_all_artifacts_of_the_package_are_absent() {
        let artifact = |name: &str, package: &str| NativeResource {
            reference: name.into(),
            scope: NativeScope::Global,
            kind: NativeKind::Extension,
            name: name.into(),
            facts: json!({"ownership": "legacy-native", "uninstallPackage": package, "installed": true}),
        };
        let first = artifact("libmain", "example");
        let second = artifact("libcompanion", "example");
        let other = artifact("libother", "other");
        let target = |resource: NativeResource| Target {
            project: ManagementTarget {
                node: "node".into(),
                project: Some("alpha".into()),
            },
            scope: resource.scope,
            kind: resource.kind,
            name: resource.name.clone(),
            action: Action::Remove,
            previous: Some(resource),
            destination: None,
        };
        let first = target(first);
        assert!(first.same_slot(&target(second.clone())));
        assert!(!first.same_slot(&target(other.clone())));
        let mut catalog = NativeCatalog {
            protects_saved_references: true,
            manages_global_resources: false,
            profile: serde_json::Value::Null,
            resources: vec![other, second],
            diagnostics: Vec::new(),
        };
        assert!(!first.changed_in(&catalog));
        catalog.resources.pop();
        assert!(first.changed_in(&catalog));
    }

    #[test]
    fn a_success_receipt_requires_matching_observed_content_and_source() {
        let target = Target {
            project: ManagementTarget {
                node: "node".into(),
                project: Some("alpha".into()),
            },
            scope: NativeScope::Project,
            kind: NativeKind::Skill,
            name: "example".into(),
            action: Action::Install,
            previous: None,
            destination: None,
        };
        let facts = json!({
            "name": "example", "kind": "skill", "scope": "project", "source": "/project/source",
            "version": "1.2.3", "ownership": "resource", "installed": true,
            "recordedDigest": "installed", "observed": { "sha256": "installed" }
        });
        let receipt = NativeReceipt {
            success: true,
            diagnostics: String::new(),
            observation: json!({ "operation": "install", "name": "example", "scope": "project", "kind": "skill", "data": { "outcome": "installed", "resource": facts } }),
        };
        let mut catalog = NativeCatalog {
            protects_saved_references: false,
            manages_global_resources: false,
            profile: serde_json::Value::Null,
            resources: vec![NativeResource {
                reference: "installed".into(),
                scope: target.scope,
                kind: target.kind,
                name: target.name.clone(),
                facts,
            }],
            diagnostics: Vec::new(),
        };
        assert!(target.confirmed(&receipt, &catalog));
        catalog.resources[0].facts["observed"]["sha256"] = json!("changed");
        assert!(!target.confirmed(&receipt, &catalog));
        catalog.resources[0].facts["observed"]["sha256"] = json!("installed");
        catalog.resources[0].facts["source"] = json!("/project/other");
        assert!(!target.confirmed(&receipt, &catalog));
    }
}
