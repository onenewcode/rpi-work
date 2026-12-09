//! Installation targets are independent of the workspace currently being viewed.
use gpui::{Context, Div, SharedString, Task, Window, div, prelude::*, px};
use work_client::{Project, WorkspaceClient};
use work_core::api::{NativeCatalog, NativeScope};

use super::Shell;

pub(super) struct Destination {
    nodes: Vec<NodeChoice>,
    node: usize,
    scope: NativeScope,
    projects: Option<Result<Vec<Project>, ()>>,
    project: Option<String>,
    catalog: Option<Result<NativeCatalog, ()>>,
    pending: Option<Task<()>>,
    choosing: Option<Field>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct CatalogTarget {
    node: String,
    project: Option<String>,
}

struct NodeChoice {
    key: String,
    label: String,
    client: WorkspaceClient,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Node,
    Project,
}

pub(super) struct Selected<'a> {
    pub(super) node: &'a str,
    pub(super) project: &'a str,
    pub(super) client: &'a WorkspaceClient,
    pub(super) catalog: &'a NativeCatalog,
    node_label: &'a str,
    project_label: &'a str,
}

impl Selected<'_> {
    pub(super) fn label(&self, scope: NativeScope) -> String {
        let scope = match scope {
            NativeScope::Project => self.project_label,
            NativeScope::Global => "节点全局",
        };
        format!("{} / {scope}", self.node_label)
    }
}

pub(super) struct PortalTarget<'a> {
    pub(super) node: &'a str,
    pub(super) project: Option<&'a str>,
    pub(super) client: &'a WorkspaceClient,
    pub(super) catalog: &'a NativeCatalog,
    pub(super) label: String,
}

impl Destination {
    fn catalog_target(&self) -> Option<CatalogTarget> {
        let project = match self.scope {
            NativeScope::Project => Some(self.selected_project()?.id.clone()),
            NativeScope::Global => None,
        };
        Some(CatalogTarget {
            node: self.nodes[self.node].key.clone(),
            project,
        })
    }

    pub(super) fn portal_target(&self, scope: NativeScope) -> Option<PortalTarget<'_>> {
        if self.scope != scope {
            return None;
        }
        let node = &self.nodes[self.node];
        let (project, label) = match scope {
            NativeScope::Global => (None, "节点全局"),
            NativeScope::Project => {
                let project = self.selected_project()?;
                (Some(project.id.as_str()), project.name.as_str())
            }
        };
        Some(PortalTarget {
            node: &node.key,
            project,
            client: &node.client,
            catalog: self.catalog.as_ref()?.as_ref().ok()?,
            label: format!("{} / {label}", node.label),
        })
    }

    fn selected_project(&self) -> Option<&Project> {
        let id = self.project.as_ref()?;
        self.projects
            .as_ref()?
            .as_ref()
            .ok()?
            .iter()
            .find(|project| &project.id == id)
    }

    pub(super) fn selected(&self) -> Option<Selected<'_>> {
        if self.scope != NativeScope::Project {
            return None;
        }
        let node = &self.nodes[self.node];
        let project = self.selected_project()?;
        Some(Selected {
            node: &node.key,
            project: &project.id,
            client: &node.client,
            catalog: self.catalog.as_ref()?.as_ref().ok()?,
            node_label: &node.label,
            project_label: &project.name,
        })
    }
}

fn node_choice(shell: &Shell) -> Option<NodeChoice> {
    Some(NodeChoice {
        key: shell.navigation_node_key(),
        label: shell.navigation_node_label(),
        client: shell.node.as_ref()?.resource_client(),
    })
}

impl Shell {
    pub(super) fn begin_resource_destination(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.begin_resource_destination_for(NativeScope::Project, window, cx);
    }

    pub(super) fn begin_resource_destination_for(
        &mut self,
        scope: NativeScope,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.open_resource_destination(scope, false, window, cx);
    }

    pub(super) fn begin_resource_copy_destination(
        &mut self,
        scope: NativeScope,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.open_resource_destination(scope, true, window, cx);
    }

    fn open_resource_destination(
        &mut self,
        scope: NativeScope,
        same_node: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = node_choice(self) else {
            return;
        };
        let mut nodes = vec![current];
        for handle in cx.windows().into_iter().filter(|_| !same_node) {
            if handle == window.window_handle() {
                continue;
            }
            let Some(choice) = handle
                .downcast::<gpui_component::Root>()
                .and_then(|handle| handle.read(cx).ok())
                .and_then(crate::workbench)
                .and_then(|view| node_choice(view.read(cx)))
            else {
                continue;
            };
            if !nodes.iter().any(|node| node.key == choice.key) {
                nodes.push(choice);
            }
        }
        if !same_node
            && !nodes.iter().any(|node| node.key == "local")
            && let Some(client) = work_host::client()
        {
            nodes.push(NodeChoice {
                key: "local".into(),
                label: self.tr("此电脑", "This Computer").into(),
                client,
            });
        }
        let preferred = self
            .project
            .and_then(|index| self.snapshot.projects.get(index))
            .map(|project| project.id.clone());
        self.resource_settings.destination = Some(Destination {
            nodes,
            node: 0,
            scope,
            projects: None,
            project: preferred,
            catalog: None,
            pending: None,
            choosing: None,
        });
        self.read_destination_scope(cx);
    }

    pub(super) fn set_destination_scope(&mut self, scope: NativeScope, cx: &mut Context<Self>) {
        if let Some(destination) = &mut self.resource_settings.destination
            && destination.scope != scope
        {
            destination.scope = scope;
            destination.choosing = None;
            self.read_destination_scope(cx);
        }
    }

    fn read_destination_scope(&mut self, cx: &mut Context<Self>) {
        if let Some(destination) = &mut self.resource_settings.destination {
            destination.pending = None;
            destination.catalog = None;
            if destination.scope == NativeScope::Project {
                self.read_destination_projects(cx);
            } else {
                self.read_destination_catalog(cx);
            }
        }
    }

    fn read_destination_projects(&mut self, cx: &mut Context<Self>) {
        let (Some(runtime), Some(destination)) =
            (&self.node, &mut self.resource_settings.destination)
        else {
            return;
        };
        destination.projects = None;
        destination.catalog = None;
        let read =
            runtime.read_install_projects(destination.nodes[destination.node].client.clone());
        destination.pending = Some(cx.spawn(async move |this, cx| {
            let result = read.await.ok().and_then(Result::ok).ok_or(());
            let _ = this.update(cx, |shell, cx| {
                let Some(destination) = &mut shell.resource_settings.destination else {
                    return;
                };
                destination.pending = None;
                destination.projects = Some(result);
                if destination.selected_project().is_some() {
                    shell.read_destination_catalog(cx);
                } else {
                    destination.project = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn read_destination_catalog(&mut self, cx: &mut Context<Self>) {
        let (Some(runtime), Some(destination)) = (&self.node, &self.resource_settings.destination)
        else {
            return;
        };
        let Some(target) = destination.catalog_target() else {
            return;
        };
        let client = destination.nodes[destination.node].client.clone();
        let cached = self
            .resource_install_pending_on(&target.node)
            .then(|| {
                self.resource_settings
                    .destination_catalogs
                    .get(&target)
                    .or_else(|| {
                        let current = self.resource_project_target()?;
                        if current.node != target.node
                            || target
                                .project
                                .as_ref()
                                .is_some_and(|project| project != &current.project)
                        {
                            return None;
                        }
                        self.resource_settings.catalog.as_ref()?.as_ref().ok()
                    })
                    .cloned()
            })
            .flatten();
        let read = if let Some(project) = &target.project {
            runtime.read_install_catalog(client, project.clone())
        } else {
            runtime.read_global_install_catalog(client)
        };
        let destination = self.resource_settings.destination.as_mut().unwrap();
        // A node may hold the catalog read behind an active install. The last read
        // of this exact destination is enough to show the form while it waits.
        destination.catalog = cached.map(Ok);
        let cancel = crate::data::AbortRead(read.abort_handle());
        destination.pending = Some(cx.spawn(async move |this, cx| {
            let _cancel = cancel;
            let result = read.await.ok().and_then(Result::ok).ok_or(());
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.resource_settings;
                let Some(destination) = &mut panel.destination else {
                    return;
                };
                if destination.catalog_target().as_ref() != Some(&target) {
                    return;
                }
                destination.pending = None;
                if let Ok(catalog) = &result {
                    if panel.destination_catalogs.len() >= 16
                        && !panel.destination_catalogs.contains_key(&target)
                    {
                        panel.destination_catalogs.clear();
                    }
                    panel.destination_catalogs.insert(target, catalog.clone());
                    destination.catalog = Some(result);
                    shell.reconcile_destination_catalog();
                } else if destination.catalog.is_none() {
                    destination.catalog = Some(result);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn resource_destination(&self, cx: &Context<Self>) -> Option<Div> {
        self.resource_destination_with_scope(None, cx)
    }

    pub(super) fn resource_destination_with_scope(
        &self,
        scope_control: Option<Div>,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let destination = self.resource_settings.destination.as_ref()?;
        let palette = self.palette;
        let node = &destination.nodes[destination.node];
        let project = destination.selected_project();
        let open = destination.choosing;
        let projects = destination
            .projects
            .as_ref()
            .and_then(|result| result.as_ref().ok());
        let project_scope = destination.scope == NativeScope::Project;
        let status = if !project_scope {
            match &destination.catalog {
                None => Some(("正在检查节点全局资源目录…", None)),
                Some(Err(())) => Some(("无法读取节点全局资源目录。", Some(Field::Project))),
                Some(Ok(_)) => None,
            }
        } else {
            match (&destination.projects, &destination.catalog) {
                (None, _) => Some(("正在读取节点项目…", None)),
                (Some(Err(())), _) => Some(("无法读取节点项目。", Some(Field::Node))),
                (Some(Ok(projects)), _) if projects.is_empty() => {
                    Some(("此节点还没有项目。", None))
                }
                (_, Some(Err(()))) => Some(("无法读取所选项目的资源目录。", Some(Field::Project))),
                (_, None) if project.is_some() => Some(("正在检查目标资源目录…", None)),
                _ => None,
            }
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .max_w(px(620.0))
                .child(self.destination_field(
                    "节点",
                    "install-target-node",
                    &node.label,
                    Field::Node,
                    cx,
                ))
                .when(open == Some(Field::Node), |body| {
                    body.child(div().flex().flex_wrap().gap_2().children(
                        destination.nodes.iter().enumerate().map(|(index, node)| {
                            self.destination_choice(
                                SharedString::from(format!("install-node-{index}")),
                                &node.label,
                                index == destination.node,
                            )
                            .on_click(cx.listener(
                                move |shell, _, _, cx| {
                                    let Some(destination) =
                                        &mut shell.resource_settings.destination
                                    else {
                                        return;
                                    };
                                    destination.choosing = None;
                                    if destination.node != index {
                                        destination.node = index;
                                        destination.project = None;
                                        shell.clear_destination_error();
                                        shell.read_destination_scope(cx);
                                    }
                                    cx.notify();
                                },
                            ))
                        }),
                    ))
                })
                .children(scope_control)
                .when(project_scope, |body| {
                    body.child(self.destination_field(
                        "项目",
                        "install-target-project",
                        project.map_or("选择项目", |project| &project.name),
                        Field::Project,
                        cx,
                    ))
                })
                .when(project_scope && open == Some(Field::Project), |body| {
                    body.children(projects.map(|projects| {
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(projects.iter().map(|project| {
                                let id = project.id.clone();
                                self.destination_choice(
                                    SharedString::from(format!("install-project-{id}")),
                                    &project.name,
                                    destination.project.as_ref() == Some(&id),
                                )
                                .on_click(cx.listener(
                                    move |shell, _, _, cx| {
                                        let Some(destination) =
                                            &mut shell.resource_settings.destination
                                        else {
                                            return;
                                        };
                                        destination.choosing = None;
                                        if destination.project.as_ref() != Some(&id) {
                                            destination.project = Some(id.clone());
                                            shell.clear_destination_error();
                                            shell.read_destination_catalog(cx);
                                        }
                                        cx.notify();
                                    },
                                ))
                            }))
                    }))
                })
                .when_some(status, |body, (message, retry)| {
                    body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(self.text(message, 13.0, palette.muted))
                            .when_some(retry, |row, field| {
                                row.child(
                                    self.destination_choice(
                                        "install-destination-retry".into(),
                                        "重试",
                                        false,
                                    )
                                    .on_click(cx.listener(
                                        move |shell, _, _, cx| match field {
                                            Field::Node => shell.read_destination_projects(cx),
                                            Field::Project => shell.read_destination_catalog(cx),
                                        },
                                    )),
                                )
                            }),
                    )
                }),
        )
    }

    fn destination_choice(
        &self,
        id: SharedString,
        label: &str,
        selected: bool,
    ) -> gpui::Stateful<Div> {
        self.button(id, label)
            .h(px(34.0))
            .tab_index(0)
            .border_1()
            .border_color(self.palette.line)
            .focus(|button| button.border_color(self.palette.strong_line))
            .when(selected, |button| {
                button
                    .bg(self.palette.subtle)
                    .border_color(self.palette.strong_line)
            })
    }

    fn destination_field(
        &self,
        label: &str,
        id: &'static str,
        value: &str,
        field: Field,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                self.text(label.to_owned(), 13.0, self.palette.text)
                    .w(px(100.0))
                    .flex_none(),
            )
            .child(
                self.destination_choice(id.into(), value, false)
                    .gap_2()
                    .child(crate::icons::icon("chevron-down", 12.0, self.palette.muted))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        if let Some(destination) = &mut shell.resource_settings.destination {
                            destination.choosing =
                                (destination.choosing != Some(field)).then_some(field);
                            cx.notify();
                        }
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_global_target_remains_ready_without_projects() {
        let destination = Destination {
            nodes: vec![NodeChoice {
                key: "node".into(),
                label: "Node".into(),
                client: WorkspaceClient::Remote(
                    work_client::WorkClient::new("http://127.0.0.1:1/").unwrap(),
                ),
            }],
            node: 0,
            scope: NativeScope::Global,
            projects: None,
            project: None,
            catalog: Some(Ok(NativeCatalog {
                protects_saved_references: true,
                manages_global_resources: false,
                profile: serde_json::Value::Null,
                resources: vec![],
                diagnostics: vec![],
            })),
            pending: None,
            choosing: None,
        };
        assert_eq!(
            destination
                .portal_target(NativeScope::Global)
                .unwrap()
                .project,
            None
        );
        assert!(destination.portal_target(NativeScope::Project).is_none());
        assert!(destination.selected().is_none());
    }
}
