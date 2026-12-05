//! Browse online resources and inspect the selected project's installed resources.

use std::collections::{HashMap, HashSet};

use gpui::{Context, Div, FontWeight, ScrollHandle, Task, Window, div, point, prelude::*, px};
use work_core::api::{NativeCatalog, NativeKind, NativeResource, PortalPackage};
use work_viewmodel::resources::catalog::{display_name, installation_origin, installed_resources};

use super::{
    Shell,
    feature_entries::{self, Installation},
};
use crate::icons::icon;

#[path = "resource_configuration.rs"]
mod configuration;
#[path = "resource_destination.rs"]
mod destination;
#[path = "resource_install.rs"]
mod install;
#[path = "plugins/page.rs"]
mod plugins;
#[path = "resource_portal.rs"]
mod portal;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ResourceTab {
    Packages,
    Extensions,
    Skills,
    Plugins,
}

impl ResourceTab {
    fn kind(self) -> Option<NativeKind> {
        match self {
            Self::Packages => Some(NativeKind::Package),
            Self::Extensions => Some(NativeKind::Extension),
            Self::Skills => Some(NativeKind::Skill),
            Self::Plugins => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Panel {
    pending: Option<Task<()>>,
    catalog: Option<Result<NativeCatalog, ()>>,
    detail: Option<Detail>,
    scroll: ScrollHandle,
    more_actions: bool,
    installed_page: (String, usize),
    install_form: Option<install::Form>,
    destination: Option<destination::Destination>,
    install: install::Activity,
    configuration: configuration::Activity,
    expanded_configuration_projects: HashSet<ProjectTarget>,
    configuration_form: Option<configuration::Form>,
    project_defaults: Option<configuration::ProjectDefaults>,
    project_default_writes: HashMap<ProjectTarget, Task<()>>,
    portal: portal::Panel,
    portal_install: portal::Install,
    extension_descriptions: Option<Vec<PortalPackage>>,
    description_read: Option<Task<()>>,
    plugins: plugins::Page,
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct ProjectTarget {
    node: String,
    project: String,
}

struct Detail {
    reference: String,
    inspection: Inspection,
}

enum Inspection {
    Ready,
    Pending { _task: Task<()> },
    Finished(bool),
}

impl Shell {
    pub(super) fn open_resource_catalog(
        &mut self,
        scroll: Option<ScrollHandle>,
        online: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(scroll) = scroll {
            self.resource_settings.scroll = scroll;
        }
        if self.resource_tab.is_none() {
            self.resource_tab = Some(ResourceTab::Packages);
            self.read_resource_catalog(cx);
            self.set_portal_mode(online, cx);
        } else if self.resource_settings.catalog.is_none() {
            self.read_resource_catalog(cx);
        }
    }

    pub(super) fn prepare_resource_configuration(&mut self, scroll: ScrollHandle) {
        self.resource_settings.scroll = scroll;
        self.resource_tab.get_or_insert(ResourceTab::Packages);
    }

    fn resource_project_target(&self) -> Option<ProjectTarget> {
        self.node.as_ref()?;
        let panel = &self.resource_settings;
        let project = if let Some(form) = &panel.configuration_form {
            &form.project
        } else if let Some(form) = &panel.project_defaults {
            &form.target.project
        } else {
            &self.snapshot.projects.get(self.project?)?.id
        };
        Some(ProjectTarget {
            node: self.navigation_node_key(),
            project: project.clone(),
        })
    }

    pub(super) fn extension_status(&self, name: &str) -> &'static str {
        if self.node.is_none() {
            return self.tr("连接节点后检查。", "Connect to a node to check.");
        }
        if self.project.is_none() {
            return self.tr("选择项目后检查。", "Select a project to check.");
        }
        if self.resource_settings.pending.is_some() {
            return self.tr("正在检查节点目录…", "Checking the node catalog…");
        }
        match &self.resource_settings.catalog {
            Some(Ok(catalog)) => match feature_entries::installation(catalog, name) {
                Installation::Installed => {
                    self.tr("节点目录已确认安装。", "Installed on the current node.")
                }
                Installation::Unverified => self.tr(
                    "节点发现了对应的库文件，安装状态待确认。",
                    "The node found the library. Its installation status is unverified.",
                ),
                Installation::Missing => self.tr(
                    "当前项目和节点全局目录中未找到。",
                    "Not found in the project or node’s global catalog.",
                ),
            },
            Some(Err(())) => self.tr(
                "无法读取节点目录，安装状态未知。",
                "Could not read the node catalog. Installation status is unknown.",
            ),
            None => self.tr(
                "尚未检查节点目录。",
                "The node catalog has not been checked yet.",
            ),
        }
    }

    pub(super) fn confirmed_extension(&self, name: &str) -> bool {
        self.resource_settings
            .catalog
            .as_ref()
            .is_some_and(|result| {
                result.as_ref().is_ok_and(|catalog| {
                    feature_entries::installation(catalog, name) == Installation::Installed
                })
            })
    }

    pub(super) fn close_resource_catalog(&mut self) -> bool {
        if self.resource_tab.take().is_none() {
            return false;
        }
        self.reset_resource_catalog();
        self.input_dragging = false;
        true
    }

    pub(super) fn dismiss_resource_form(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.cancel_portal_install(window, cx) || self.cancel_resource_install(window, cx)
    }

    pub(super) fn reveal_resource_focus(&self, window: &Window) {
        if self.resource_tab.is_none() {
            return;
        }
        let scroll = &self.resource_settings.scroll;
        if self.resource_inspect_focus.is_focused(window) {
            scroll.scroll_to_bottom();
        } else if self.resource_search.focus.is_focused(window)
            && self.resource_settings.install_form.is_none()
        {
            scroll.set_offset(point(px(0.0), px(0.0)));
        }
    }

    pub(super) fn read_resource_catalog(&mut self, cx: &mut Context<Self>) {
        if self.resource_settings.pending.is_some() {
            return;
        }
        let (Some(node), Some(target)) = (&self.node, self.resource_project_target()) else {
            return;
        };
        let read = node.read_native_catalog(target.project.clone());
        let cancel = crate::data::AbortRead(read.abort_handle());
        self.resource_settings.catalog = None;
        self.resource_settings.detail = None;
        self.resource_settings.pending = Some(cx.spawn(async move |this, cx| {
            let _cancel = cancel;
            let result = read.await.ok().and_then(Result::ok).ok_or(());
            let _ = this.update(cx, |shell, cx| {
                shell.resource_settings.pending = None;
                if shell.resource_project_target().as_ref() == Some(&target) {
                    shell.accept_resource_catalog(result);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn reset_resource_catalog(&mut self) {
        self.resource_search.clear();
        self.resource_settings = Panel {
            install: std::mem::take(&mut self.resource_settings.install),
            portal_install: std::mem::take(&mut self.resource_settings.portal_install),
            plugins: std::mem::take(&mut self.resource_settings.plugins),
            configuration: std::mem::take(&mut self.resource_settings.configuration),
            expanded_configuration_projects: std::mem::take(
                &mut self.resource_settings.expanded_configuration_projects,
            ),
            project_default_writes: std::mem::take(
                &mut self.resource_settings.project_default_writes,
            ),
            ..Panel::default()
        };
    }

    pub(super) fn clear_resource_detail(&mut self) {
        self.resource_settings.detail = None;
    }

    fn select_resource(&mut self, reference: String) {
        let selection = &mut self.resource_settings.detail;
        if selection
            .as_ref()
            .is_none_or(|detail| detail.reference != reference)
        {
            *selection = Some(Detail {
                reference,
                inspection: Inspection::Ready,
            });
        }
    }

    fn inspect_resource(&mut self, reference: String, cx: &mut Context<Self>) {
        self.select_resource(reference);
        let (Some(node), Some(project), Some(detail)) =
            (&self.node, self.project, &mut self.resource_settings.detail)
        else {
            return;
        };
        if matches!(detail.inspection, Inspection::Pending { .. }) {
            return;
        }
        let read = node.inspect_native_resource(
            self.snapshot.projects[project].id.clone(),
            detail.reference.clone(),
        );
        detail.inspection = Inspection::Pending {
            _task: cx.spawn(async move |this, cx| {
                let checked = matches!(read.await, Ok(Ok(receipt)) if receipt.success);
                let _ = this.update(cx, |shell, cx| {
                    if let Some(detail) = &mut shell.resource_settings.detail {
                        detail.inspection = Inspection::Finished(checked);
                        cx.notify();
                    }
                });
            }),
        };
        cx.notify();
    }

    pub(super) fn resource_catalog_settings(
        &self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(tab) = self.resource_tab else {
            return div();
        };
        let (body, actions) = self.resource_content(tab, width, window, cx);
        div()
            .child(body)
            .children(actions.map(|actions| actions.mt_4()))
    }

    pub(super) fn resource_catalog_form_open(&self) -> bool {
        self.resource_settings.install_form.is_some()
            || self.resource_settings.configuration_form.is_some()
            || self.resource_settings.portal.form.is_some()
    }

    pub(super) fn project_resources_settings(
        &self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if let Some(form) = &self.resource_settings.project_defaults {
            self.project_resource_form(form, cx)
        } else if self.resource_settings.configuration_form.is_some() {
            self.resource_catalog_settings(width, window, cx)
        } else {
            self.resource_session_list(cx)
        }
    }

    fn resource_content(
        &self,
        tab: ResourceTab,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Div, Option<Div>) {
        if let Some(form) = &self.resource_settings.install_form {
            let (body, actions) = self.resource_install_form(form, cx);
            return (body, Some(actions));
        }
        if let Some(form) = &self.resource_settings.configuration_form {
            return (self.resource_configuration_form(form, cx), None);
        }
        if self.resource_settings.portal.form.is_some() {
            let (body, actions) = self.portal_install_form(cx);
            return (body, Some(actions));
        }
        (self.resource_page_body(tab, width, window, cx), None)
    }

    fn resource_form_actions(&self) -> Div {
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap_2()
    }

    fn resource_confirm_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        enabled: bool,
    ) -> gpui::Stateful<Div> {
        self.dialog_button(id, label, enabled, true)
            .h(px(44.0))
            .px_4()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .when(enabled, |button| button.tab_index(0))
            .when(!enabled, |button| {
                button
                    .opacity(1.0)
                    .bg(self.palette.subtle)
                    .border_color(self.palette.line)
                    .text_color(self.palette.muted)
            })
    }

    fn resource_page_body(
        &self,
        tab: ResourceTab,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let project = self
            .project
            .and_then(|index| self.snapshot.projects.get(index));
        let body = div()
            .when_some(project, |body, project| {
                body.child(
                    div().flex().items_center().mb_2().h(px(28.0)).child(
                        self.text(project.name.clone(), 13.0, palette.muted)
                            .min_w_0()
                            .truncate(),
                    ),
                )
            })
            .child(self.resource_toolbar(tab, width < 580.0, window, cx));
        let Some(kind) = tab.kind() else {
            return body.child(self.plugin_page(cx));
        };
        body.children(self.resource_install_notice(Some(kind)))
            .children(self.portal_install_notice())
            .child(if self.portal_open() {
                self.portal_catalog(width, cx)
            } else {
                self.resource_page_content(kind, width < 640.0, cx)
            })
            .when(self.node.is_some() && !self.portal_open(), |body| {
                body.child(self.resource_more_actions(kind, cx))
            })
    }

    fn resource_more_actions(&self, kind: NativeKind, cx: &mut Context<Self>) -> Div {
        let expanded = self.resource_settings.more_actions;
        let chevron = if expanded {
            "chevron-down"
        } else {
            "chevron-right"
        };
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .mt_2()
            .child(
                self.button("resource-more-actions", "更多操作")
                    .gap_1()
                    .tab_index(0)
                    .focus(|button| button.bg(self.palette.hover))
                    .child(icon(chevron, 12.0, self.palette.muted))
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.resource_settings.more_actions =
                            !shell.resource_settings.more_actions;
                        cx.notify();
                    })),
            )
            .when(expanded, |section| {
                section.child(
                    div().flex().flex_wrap().gap_2().children(
                        [
                            self.resource_configuration_button(cx),
                            self.resource_install_button(kind, cx),
                        ]
                        .into_iter()
                        .flatten(),
                    ),
                )
            })
    }

    fn resource_segments(&self, buttons: impl IntoIterator<Item = gpui::Stateful<Div>>) -> Div {
        div()
            .flex()
            .flex_none()
            .gap(px(3.0))
            .p(px(3.0))
            .rounded(px(8.0))
            .bg(self.palette.subtle)
            .children(buttons)
    }

    fn resource_segment(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        selected: bool,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        self.button_frame(id)
            .px_3()
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .when(selected, |button| button.bg(palette.bg).shadow_sm())
            .when(!selected, |button| {
                button.hover(|style| style.bg(palette.hover))
            })
            .focus(|button| button.border_color(palette.strong_line))
            .child(self.text(
                label.to_owned(),
                13.0,
                if selected {
                    palette.text
                } else {
                    palette.muted
                },
            ))
    }

    fn resource_toolbar(
        &self,
        tab: ResourceTab,
        stacked: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let online = self.portal_open();
        let kinds = self.resource_segments(
            [
                (ResourceTab::Packages, "Packages"),
                (ResourceTab::Extensions, self.tr("扩展", "Extensions")),
                (ResourceTab::Skills, self.tr("技能", "Skills")),
                (ResourceTab::Plugins, self.tr("插件", "Plugins")),
            ]
            .map(|(entry, label)| {
                self.resource_segment(("resource-tab", entry as usize), label, tab == entry)
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        if shell.resource_tab != Some(entry) {
                            shell.resource_tab = Some(entry);
                            shell.switch_portal_tab(shell.portal_open(), window, cx);
                        }
                    }))
            }),
        );
        if tab == ResourceTab::Plugins {
            let page = &self.resource_settings.plugins;
            let sources = self.resource_segments(
                [
                    ("plugin-installed", self.tr("已安装", "Installed"), false),
                    ("plugin-official", self.tr("官方", "Official"), true),
                ]
                .map(|(id, label, official)| {
                    self.resource_segment(id, label, page.official == official)
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.select_plugin_source(official, cx);
                        }))
                }),
            );
            let label = self.tr("刷新", "Refresh");
            let refresh = self
                .button_frame("refresh-plugins")
                .size(px(34.0))
                .justify_center()
                .tab_index(0)
                .child(icon("refresh-cw", 16.0, palette.muted))
                .on_click(cx.listener(|shell, _, _, cx| shell.refresh_plugin_page(cx)));
            return div()
                .flex()
                .items_start()
                .gap_2()
                .mb_2()
                .when(stacked, |toolbar| toolbar.flex_col())
                .when(!stacked, |toolbar| toolbar.justify_between())
                .child(kinds)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(sources)
                        .child(self.navigation_tooltip(refresh, label)),
                );
        }
        let sources = self.resource_segments(
            [
                ("online", self.tr("官网目录", "Online Catalog"), true),
                ("installed", self.tr("已安装", "Installed"), false),
            ]
            .map(|(id, label, show_online)| {
                self.resource_segment(id, label, online == show_online)
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        if shell.portal_open() != show_online {
                            shell.switch_portal_tab(show_online, window, cx);
                        }
                    }))
            }),
        );
        let search = div()
            .flex()
            .items_center()
            .gap_1()
            .w_full()
            .h(px(34.0))
            .px_2()
            .border_1()
            .border_color(if self.resource_search.focus.is_focused(window) {
                palette.strong_line
            } else {
                palette.line
            })
            .rounded(px(7.0))
            .child(icon("search", 14.0, palette.muted))
            .child(self.resource_search_input(cx))
            .child(
                self.button("search-resources", self.tr("搜索", "Search"))
                    .h(px(26.0))
                    .tab_index(0)
                    .focus(|button| button.bg(palette.hover))
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.resource_search.focus.focus(window);
                        shell.search_portal(cx);
                    })),
            );
        let filters =
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(sources)
                .when(self.node.is_some(), |row| {
                    row.child(
                        self.navigation_tooltip(
                            self.resource_refresh("", cx)
                                .size(px(34.0))
                                .px_0()
                                .child(icon("refresh-cw", 16.0, palette.muted)),
                            self.tr("刷新资源目录", "Refresh Resource Catalog"),
                        ),
                    )
                });
        div()
            .flex()
            .items_start()
            .gap_2()
            .mb_2()
            .when(stacked, |toolbar| toolbar.flex_col())
            .when(!stacked, |toolbar| toolbar.justify_between())
            .child(kinds)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(stacked, |controls| controls.w_full())
                    .when(!stacked, |controls| controls.w(px(216.0)))
                    .child(search)
                    .child(filters),
            )
    }

    fn resource_page_content(
        &self,
        kind: NativeKind,
        stacked: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let message = match &self.resource_settings.catalog {
            _ if self.project.is_none() => "请先在工作台选择项目。",
            _ if self.node.is_none() => "连接节点后可查看资源。",
            None => "正在读取节点资源目录…",
            Some(Err(())) => {
                return div().child(self.text(
                    "当前节点无法提供资源目录。可刷新重试。",
                    14.0,
                    self.palette.danger,
                ));
            }
            Some(Ok(catalog)) => {
                return self.resource_page_catalog(kind, catalog, stacked, cx);
            }
        };
        div().child(self.text(message, 14.0, self.palette.muted))
    }

    fn resource_page_catalog(
        &self,
        kind: NativeKind,
        catalog: &NativeCatalog,
        stacked: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let query = self.resource_search.buffer.text.trim().to_lowercase();
        let resources = installed_resources(catalog, false);
        const PAGE_SIZE: usize = 10;
        let matching = resources.iter().filter(|resource| {
            resource.kind == kind
                && (query.is_empty()
                    || resource.name.to_lowercase().contains(&query)
                    || self
                        .resource_description(resource)
                        .is_some_and(|description| description.to_lowercase().contains(&query)))
        });
        let pages = matching.clone().count().div_ceil(PAGE_SIZE);
        let (page_query, requested) = &self.resource_settings.installed_page;
        let page = if page_query == &query {
            (*requested).min(pages.saturating_sub(1))
        } else {
            0
        };
        let visible = matching.skip(page * PAGE_SIZE).take(PAGE_SIZE);
        let detail = self.resource_settings.detail.as_ref();
        let selected = detail
            .and_then(|detail| {
                visible
                    .clone()
                    .find(|resource| resource.reference == detail.reference)
            })
            .or_else(|| visible.clone().next());
        let Some(selected) = selected else {
            let message = if query.is_empty() {
                "节点未报告此类型的已安装资源。"
            } else {
                "没有匹配的资源。"
            };
            return div().child(self.text(message, 14.0, palette.muted));
        };
        let inspection = detail
            .filter(|detail| detail.reference == selected.reference)
            .map_or(&Inspection::Ready, |detail| &detail.inspection);
        let layout = div()
            .flex()
            .items_start()
            .gap_3()
            .when(stacked, |layout| layout.flex_col())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .min_w_0()
                    .when(stacked, |list| list.w_full())
                    .when(!stacked, |list| list.flex_1())
                    .children(visible.map(|resource| {
                        self.resource_page_row(
                            resource,
                            catalog,
                            resource.reference == selected.reference,
                            cx,
                        )
                    })),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_none()
                    .border_color(palette.line)
                    .when(stacked, |detail| detail.border_t_1().w_full().pt_3())
                    .when(!stacked, |detail| detail.border_l_1().w(px(300.0)).pl_3())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(self.resource_mark(34.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .child(
                                        self.text(display_name(&selected.name), 16.0, palette.text)
                                            .font_weight(FontWeight::SEMIBOLD),
                                    )
                                    .child(self.text(
                                        resource_caption(selected, catalog),
                                        12.0,
                                        palette.muted,
                                    )),
                            ),
                    )
                    .child(self.resource_detail(selected, inspection, cx)),
            );
        let pager = div()
            .flex()
            .items_center()
            .gap_2()
            .when(page > 0, |bar| {
                bar.child(self.installed_page_button(
                    "installed-prev",
                    "上一页",
                    page - 1,
                    query.clone(),
                    cx,
                ))
            })
            .child(self.text(format!("第 {} / {pages} 页", page + 1), 13.0, palette.muted))
            .when(page + 1 < pages, |bar| {
                bar.child(self.installed_page_button(
                    "installed-next",
                    "下一页",
                    page + 1,
                    query,
                    cx,
                ))
            });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(pages > 1, |body| body.child(pager))
            .child(layout)
    }

    fn installed_page_button(
        &self,
        id: &'static str,
        label: &str,
        page: usize,
        query: String,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        self.button(id, label)
            .tab_index(0)
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.resource_settings.installed_page = (query.clone(), page);
                shell.clear_resource_detail();
                cx.notify();
            }))
    }

    fn resource_page_row(
        &self,
        resource: &NativeResource,
        catalog: &NativeCatalog,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let reference = resource.reference.clone();
        self.button(gpui::SharedString::from(reference.clone()), "")
            .h_auto()
            .w_full()
            .min_h(px(42.0))
            .py_1()
            .px_2()
            .rounded(px(7.0))
            .gap_2()
            .justify_start()
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .when(selected, |row| {
                row.bg(palette.subtle).border_color(palette.line)
            })
            .focus(|row| row.border_color(palette.strong_line))
            .child(self.resource_mark(28.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .justify_between()
                            .gap_2()
                            .child(
                                self.text(display_name(&resource.name), 14.0, palette.text)
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate(),
                            )
                            .child(
                                self.text(resource_caption(resource, catalog), 12.0, palette.muted)
                                    .truncate(),
                            ),
                    )
                    .when_some(self.resource_description(resource), |row, description| {
                        row.child(
                            self.text(description.to_owned(), 13.0, palette.muted)
                                .truncate(),
                        )
                    }),
            )
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.select_resource(reference.clone());
                cx.notify();
            }))
    }

    fn resource_mark(&self, size: f32) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .flex_none()
            .size(px(size))
            .items_center()
            .justify_center()
            .rounded(px(9.0))
            .border_1()
            .border_color(palette.strong_line)
            .bg(palette.bg)
            .child(icon("blocks", size * 0.46, palette.muted))
    }

    fn resource_refresh(&self, label: &str, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let palette = self.palette;
        self.button("refresh-native-catalog", label)
            .border_1()
            .border_color(palette.line)
            .tab_index(0)
            .focus(|button| button.bg(palette.hover))
            .when(
                self.resource_settings.pending.is_some() || self.portal_read_pending(),
                |button| button.opacity(0.6),
            )
            .on_click(cx.listener(|shell, _, _, cx| {
                shell.read_resource_catalog(cx);
                if shell.portal_open() {
                    shell.refresh_portal_catalog(cx);
                } else {
                    shell.read_extension_descriptions(cx);
                }
            }))
    }

    pub(super) fn resource_settings(&self, kinds: &[NativeKind], cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let Some(project) = self
            .project
            .and_then(|index| self.snapshot.projects.get(index))
        else {
            return div().child(self.text("请先在工作台选择项目。", 13.0, palette.muted));
        };
        if self.node.is_none() {
            return div().child(self.text("连接节点后可查看资源。", 13.0, palette.muted));
        }
        let pending = self.resource_settings.pending.is_some();
        let body = div().flex().flex_col().gap_3().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    self.text(project.name.clone(), 14.0, palette.text)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(self.resource_refresh("刷新", cx)),
        );
        match &self.resource_settings.catalog {
            None if pending => body.child(self.text("正在读取节点资源目录…", 13.0, palette.muted)),
            None => body,
            Some(Err(())) => body.child(self.text(
                "当前节点无法提供资源目录。可刷新重试。",
                13.0,
                palette.danger,
            )),
            Some(Ok(catalog)) => {
                let resources = installed_resources(catalog, false);
                body.children(kinds.iter().map(|&kind| {
                    let mut rows = resources
                        .iter()
                        .filter(|resource| resource.kind == kind)
                        .peekable();
                    let (label, empty) = match kind {
                        NativeKind::Extension => ("插件", "节点未报告已安装的插件。"),
                        NativeKind::Skill => ("技能", "节点未报告已安装的技能。"),
                        NativeKind::Package => ("Packages", "节点未报告已安装的 Package。"),
                    };
                    div()
                        .when(kinds.len() > 1, |group| {
                            group.child(
                                self.text(label, 15.0, palette.text)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .mb_2(),
                            )
                        })
                        .when(rows.peek().is_none(), |group| {
                            group.child(self.text(empty, 13.0, palette.muted))
                        })
                        .children(rows.map(|resource| self.resource_row(resource, catalog, cx)))
                }))
            }
        }
    }

    fn resource_row(
        &self,
        resource: &NativeResource,
        catalog: &NativeCatalog,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let caption = resource_caption(resource, catalog);
        let reference = resource.reference.clone();
        let expanded = self
            .resource_settings
            .detail
            .as_ref()
            .filter(|detail| detail.reference == reference);
        div()
            .id(gpui::SharedString::from(reference.clone()))
            .border_t_1()
            .border_color(palette.line)
            .py_2()
            .child(
                self.button("resource-detail", "")
                    .w_full()
                    .h_auto()
                    .min_h(px(44.0))
                    .px_0()
                    .justify_between()
                    .tab_index(0)
                    .focus(|button| button.bg(palette.subtle))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.text(display_name(&resource.name), 14.0, palette.text))
                            .child(self.text(caption, 12.0, palette.muted)),
                    )
                    .child(crate::icons::icon(
                        if expanded.is_some() {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        14.0,
                        palette.muted,
                    ))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        let selection = &mut shell.resource_settings.detail;
                        *selection = (!selection
                            .as_ref()
                            .is_some_and(|item| item.reference == reference))
                        .then(|| Detail {
                            reference: reference.clone(),
                            inspection: Inspection::Ready,
                        });
                        cx.notify();
                    })),
            )
            .when_some(expanded, |row, detail| {
                row.child(self.resource_detail(resource, &detail.inspection, cx))
            })
    }

    fn resource_detail(
        &self,
        resource: &NativeResource,
        inspection: &Inspection,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let pending = matches!(inspection, Inspection::Pending { .. });
        let reference = resource.reference.clone();
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .p_3()
            .mt_2()
            .rounded(px(8.0))
            .bg(palette.subtle)
            .when_some(
                resource.facts["source"]
                    .as_str()
                    .filter(|source| !source.trim().is_empty()),
                |body, source| {
                    body.child(self.text(format!("节点来源 · {source}"), 12.0, palette.muted))
                },
            )
            .when_some(self.resource_description(resource), |body, description| {
                body.child(self.text(description.to_owned(), 13.0, palette.text))
            })
            .child(
                self.button("inspect-native-resource", "从节点检查")
                    .h(px(44.0))
                    .when(self.resource_tab.is_some(), |button| {
                        button.track_focus(&self.resource_inspect_focus)
                    })
                    .bg(palette.bg)
                    .border_1()
                    .border_color(palette.line)
                    .tab_index(0)
                    .focus(|button| button.border_color(palette.text))
                    .when(pending, |button| button.opacity(0.6))
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.inspect_resource(reference.clone(), cx);
                    })),
            )
            .children(self.resource_change_buttons(resource, cx))
            .children(match inspection {
                Inspection::Ready => None,
                Inspection::Pending { .. } => {
                    Some(self.text("正在检查已安装资源…", 13.0, palette.muted))
                }
                Inspection::Finished(true) => {
                    Some(self.text("节点已完成检查。", 13.0, palette.text))
                }
                Inspection::Finished(false) => {
                    Some(self.text("节点未确认检查结果。可重新检查。", 13.0, palette.danger))
                }
            })
    }
}

fn resource_caption(resource: &NativeResource, catalog: &NativeCatalog) -> String {
    let origin = installation_origin(resource, catalog);
    resource.facts["version"]
        .as_str()
        .filter(|version| !version.is_empty())
        .map_or_else(
            || origin.to_owned(),
            |version| format!("{origin} · {version}"),
        )
}
