use super::{ProjectTarget, ResourceTab, Shell, install::resource_install_rejected};
use crate::shell::InstallFeedback;
use crate::shell::feature_entries::matches_extension_name;
use gpui::prelude::*;
use gpui::{Context, Div, FocusHandle, FontWeight, Pixels, Point, Task, Window, div, point, px};
use work_core::api::{
    NativeCatalog, NativeCopySource, NativeKind, NativeResource, NativeScope, PortalCatalog,
    PortalDownloadCancel, PortalInstall, PortalOrigin, PortalPackage, PortalQuery, PortalUpdate,
    newer_resource_version,
};

#[derive(Default)]
pub(super) struct Panel {
    online: bool,
    query: PortalQuery,
    catalog: Option<Result<PortalCatalog, String>>,
    read: Option<Task<()>>,
    pub(super) form: Option<Review>,
}

#[derive(Default)]
pub(super) struct Install {
    pending: Vec<Download>,
    results: Vec<(InstallTarget, InstallFeedback, String)>,
}

struct Download {
    id: String,
    target: InstallTarget,
    client: work_client::WorkspaceClient,
    checking: bool,
    installing: bool,
    cancelling: bool,
    cancel_message: Option<String>,
    _task: Task<()>,
}

impl Install {
    fn active(&self, entry: &PortalPackage) -> Option<&Download> {
        self.pending
            .iter()
            .rev()
            .find(|job| job.target.matches(entry))
    }

    fn result(&self, entry: &PortalPackage) -> Option<&(InstallTarget, InstallFeedback, String)> {
        self.results
            .iter()
            .rev()
            .find(|(target, _, _)| target.matches(entry))
    }
}

#[derive(Clone)]
struct InstallTarget {
    node: String,
    project: Option<String>,
    scope: NativeScope,
    kind: NativeKind,
    entry: PortalPackage,
    destination: String,
    update: Option<PortalUpdate>,
    copying: bool,
}

impl InstallTarget {
    fn matches(&self, entry: &PortalPackage) -> bool {
        self.entry.kind == entry.kind
            && self.entry.name == entry.name
            && self.entry.version == entry.version
            && self.entry.repository == entry.repository
    }

    fn release(&self) -> String {
        format!("{} v{}", self.entry.name, self.entry.version)
    }

    fn visible_from(&self, shell: &Shell) -> bool {
        self.node == shell.navigation_node_key()
            && self.project.as_deref().is_none_or(|project| {
                shell
                    .project
                    .and_then(|index| shell.snapshot.projects.get(index))
                    .is_some_and(|selected| selected.id == project)
            })
    }
}

pub(super) struct Review {
    entry: PortalPackage,
    back: FocusHandle,
    kind: NativeKind,
    scope: NativeScope,
    state: ReviewState,
    update: Option<(ProjectTarget, PortalUpdate)>,
    list_offset: Point<Pixels>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReviewState {
    Ready,
    Submitted,
    Retry,
}

impl ResourceTab {
    fn portal_kind(self) -> Option<&'static str> {
        match self {
            Self::Packages => Some("package"),
            Self::Extensions => Some("extension"),
            Self::Skills => Some("skill"),
            Self::Plugins => None,
        }
    }
}

impl Shell {
    pub(crate) fn portal_open(&self) -> bool {
        self.resource_settings.portal.online && self.resource_tab.is_some()
    }

    pub(super) fn switch_portal_tab(
        &mut self,
        online: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_portal_mode(online, cx);
        if self.resource_tab != Some(ResourceTab::Plugins) {
            self.resource_search.focus.focus(window);
        }
    }

    pub(super) fn set_portal_mode(&mut self, online: bool, cx: &mut Context<Self>) {
        self.resource_settings.portal = Panel {
            online,
            ..Panel::default()
        };
        self.resource_settings.resource_offers = None;
        self.resource_settings.offer_read = None;
        self.resource_settings.installed_page = (String::new(), 0);
        self.clear_resource_detail();
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.resource_search.clear();
        if online {
            self.search_portal(cx);
        } else {
            self.read_resource_offers(cx);
        }
        cx.notify();
    }

    pub(super) fn read_resource_offers(&mut self, cx: &mut Context<Self>) {
        if self.portal_open() {
            return;
        }
        let panel = &mut self.resource_settings;
        if panel.resource_offers.is_some() || panel.offer_read.is_some() {
            return;
        }
        let Some(node) = &self.node else { return };
        let kinds = match (self.resource_tab, panel.catalog.as_ref()) {
            (Some(ResourceTab::Extensions), _) => vec!["extension"],
            (Some(ResourceTab::Skills), Some(Ok(catalog)))
                if catalog.resources.iter().any(is_skill_bundle) =>
            {
                vec!["skill"]
            }
            (Some(ResourceTab::Packages), Some(Ok(catalog))) => {
                let mut kinds = Vec::new();
                for resource in &catalog.resources {
                    if let Some(origin) = portal_origin(resource)
                        .filter(|origin| origin.installed_kind() == NativeKind::Package)
                        && !kinds.contains(&origin.catalog_kind())
                    {
                        kinds.push(origin.catalog_kind());
                    }
                }
                kinds
            }
            _ => return,
        };
        if kinds.is_empty() {
            return;
        }
        let read = node.read_resource_offers(kinds);
        let cancel = crate::data::AbortRead(read.abort_handle());
        panel.offer_read = Some(cx.spawn(async move |this, cx| {
            let _cancel = cancel;
            let entries = read.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |shell, cx| {
                shell.resource_settings.offer_read = None;
                shell.resource_settings.resource_offers = entries;
                cx.notify();
            });
        }));
    }

    pub(super) fn resource_description<'a>(
        &'a self,
        resource: &'a NativeResource,
    ) -> Option<&'a str> {
        resource_description(
            resource,
            self.resource_settings
                .resource_offers
                .as_deref()
                .unwrap_or_default(),
            self.tr("zh", "en") == "zh",
        )
    }

    pub(crate) fn search_portal(&mut self, cx: &mut Context<Self>) {
        if !self.portal_open()
            || self.resource_settings.portal.form.is_some()
            || !self.resource_search.buffer.is_committed()
        {
            return;
        }
        self.read_portal(1, self.resource_search.buffer.text.trim().to_owned(), cx);
    }

    pub(super) fn portal_read_pending(&self) -> bool {
        self.resource_settings.portal.read.is_some()
    }

    pub(super) fn refresh_portal_catalog(&mut self, cx: &mut Context<Self>) {
        if !self.portal_read_pending() {
            let query = &self.resource_settings.portal.query;
            self.read_portal(query.page, query.q.clone(), cx);
        }
    }

    fn read_portal(&mut self, page: u32, text: String, cx: &mut Context<Self>) {
        let Some(kind) = self.resource_tab.and_then(ResourceTab::portal_kind) else {
            return;
        };
        let lang = self.tr("zh", "en");
        let Some(node) = &self.node else { return };
        let panel = &mut self.resource_settings.portal;
        panel.query = PortalQuery {
            kind: kind.into(),
            q: text,
            page,
            lang: lang.into(),
            ..PortalQuery::default()
        };
        panel.catalog = None;
        let read = node.read_portal_catalog(panel.query.clone());
        let cancel = crate::data::AbortRead(read.abort_handle());
        panel.read = Some(cx.spawn(async move |this, cx| {
            let _cancel = cancel;
            let catalog = match read.await {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(_) => Err("读取官网目录失败".into()),
            };
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.resource_settings.portal;
                panel.read = None;
                panel.catalog = Some(catalog);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn portal_catalog(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let panel = &self.resource_settings.portal;
        let palette = self.palette;
        let mut body = div().flex().flex_col().gap_2().min_w_0();
        if self.node.is_none() {
            return body.child(self.text("连接节点后可查询官网目录。", 14.0, palette.muted));
        }
        let Some(catalog) = &panel.catalog else {
            return body.child(self.text("正在读取官网目录…", 14.0, palette.muted));
        };
        let catalog = match catalog {
            Ok(catalog) => catalog,
            Err(error) => return body.child(self.text(error.clone(), 14.0, palette.danger)),
        };
        let page = catalog.meta.page;
        let pages = catalog
            .meta
            .total
            .div_ceil(u64::from(catalog.meta.per_page.max(1)));
        if catalog.items.is_empty() {
            body = body.child(self.text("官网目录没有匹配的资源。", 14.0, palette.muted));
        }
        body.when(self.project.is_some(), |body| {
            match &self.resource_settings.catalog {
                None => body.child(self.text("正在核对已安装资源…", 13.0, palette.muted)),
                Some(Err(())) => {
                    body.child(self.text("无法确认已安装资源。", 13.0, palette.danger))
                }
                Some(Ok(_)) => body,
            }
        })
        .child({
            let columns = (width / 510.0).floor().clamp(1.0, 3.0);
            let gap = 8.0;
            let card_width = ((width - gap * (columns - 1.0)) / columns).floor();
            div()
                .flex()
                .flex_wrap()
                .gap(px(gap))
                .children(catalog.items.iter().map(|entry| {
                    div()
                        .id(gpui::SharedString::from(entry.name.clone()))
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(self.portal_row(entry, cx).flex_grow())
                        .when(columns == 1.0, |card| card.w_full())
                        .when(columns > 1.0, |card| card.w(px(card_width)))
                }))
        })
        .when(pages > 1 || page > 1, |body| {
            body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(page > 1, |bar| {
                        bar.child(self.portal_page_button("portal-prev", "上一页", page - 1, cx))
                    })
                    .child(self.text(format!("第 {page} / {pages} 页"), 13.0, palette.muted))
                    .when(u64::from(page) < pages && page < 10_000, |bar| {
                        bar.child(self.portal_page_button("portal-next", "下一页", page + 1, cx))
                    }),
            )
        })
    }

    fn portal_page_button(
        &self,
        id: &'static str,
        label: &'static str,
        page: u32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        self.button(id, label)
            .tab_index(0)
            .on_click(cx.listener(move |shell, _, _, cx| {
                let text = shell.resource_settings.portal.query.q.clone();
                shell
                    .resource_settings
                    .scroll
                    .set_offset(point(px(0.0), px(0.0)));
                shell.read_portal(page, text, cx);
            }))
    }

    pub(super) fn portal_install_pending_on(&self, node: &str) -> bool {
        self.resource_settings
            .portal_install
            .pending
            .iter()
            .any(|job| job.target.node == node)
    }

    fn portal_install_ready(&self) -> bool {
        self.resource_tab.is_some()
            && self.node.is_some()
            && self.resource_settings.portal_install.pending.len() < 16
    }

    pub(super) fn resource_update_offer(
        &self,
        resource: &NativeResource,
    ) -> Option<&PortalPackage> {
        self.resource_settings
            .resource_offers
            .as_deref()?
            .iter()
            .find(|entry| can_update(resource, entry))
    }

    pub(super) fn resource_update_button(
        &self,
        resource: &NativeResource,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let entry = self.resource_update_offer(resource)?.clone();
        let enabled = self.portal_install_ready()
            && self.resource_project_target().is_some()
            && self
                .resource_settings
                .portal_install
                .active(&entry)
                .is_none();
        let resource = resource.clone();
        Some(
            self.catalog_action_button(
                "update-installed-resource",
                self.tr("更新", "Update"),
                "arrow-up",
                enabled,
            )
            .when(enabled, |button| {
                button.on_click(cx.listener(move |shell, _, window, cx| {
                    shell.review_portal_update(entry.clone(), &resource, window, cx);
                }))
            }),
        )
    }

    fn review_portal_update(
        &mut self,
        entry: PortalPackage,
        resource: &NativeResource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.resource_project_target() else {
            return;
        };
        let Some(origin) = portal_origin(resource).filter(|_| can_update(resource, &entry)) else {
            return;
        };
        if !self.portal_install_ready() {
            return;
        }
        let back = cx.focus_handle();
        back.focus(window);
        self.resource_settings.portal.form = Some(Review {
            entry,
            back,
            kind: origin.kind,
            scope: resource.scope,
            state: ReviewState::Ready,
            update: Some((
                project,
                PortalUpdate {
                    reference: resource.reference.clone(),
                    version: resource.facts["version"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                },
            )),
            list_offset: self.resource_settings.scroll.offset(),
        });
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    fn portal_installed(&self, entry: &PortalPackage, kind: NativeKind) -> Option<&NativeResource> {
        let Some(Ok(catalog)) = &self.resource_settings.catalog else {
            return None;
        };
        installed_offer(catalog, entry, kind, None)
    }

    fn portal_row(&self, entry: &PortalPackage, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let description = portal_description(entry, self.tr("zh", "en") == "zh");
        let install_kind = self.resource_tab.and_then(ResourceTab::kind);
        let installed = install_kind.and_then(|kind| self.portal_installed(entry, kind));
        let available = entry.build_mode == "prebuilt"
            && self.resource_tab.and_then(ResourceTab::portal_kind) == Some(entry.kind.as_str());
        let can_install = self.portal_install_ready();
        let update = self.resource_project_target().and_then(|_| {
            self.resource_settings
                .catalog
                .as_ref()
                .and_then(|catalog| catalog.as_ref().ok())
                .and_then(|catalog| {
                    catalog
                        .resources
                        .iter()
                        .filter(|resource| can_update(resource, entry))
                        .max_by_key(|resource| resource.scope == NativeScope::Project)
                })
        });
        let install = &self.resource_settings.portal_install;
        let active = install.active(entry);
        let feedback = if active.is_some() {
            Some(InstallFeedback::Working)
        } else {
            install.result(entry).map(|(_, feedback, _)| *feedback)
        };
        let action = (available && feedback != Some(InstallFeedback::Working)).then(|| {
            let (label, shape) = if update.is_some() {
                (self.tr("更新", "Update"), "arrow-up")
            } else if installed.is_some() {
                (self.tr("安装位置", "Locations"), "chevron-right")
            } else {
                (self.tr("安装", "Install"), "plus")
            };
            let reviewed = entry.clone();
            let update = update.cloned();
            self.catalog_action_button(
                gpui::SharedString::from(format!("portal-install-{}", entry.name)),
                label,
                shape,
                can_install,
            )
            .when(can_install, |button| {
                button.on_click(cx.listener(move |shell, _, window, cx| {
                    if let Some(update) = &update {
                        shell.review_portal_update(reviewed.clone(), update, window, cx);
                    } else {
                        shell.review_portal(reviewed.clone(), false, window, cx);
                    }
                }))
            })
        });
        let progress = feedback.map(|feedback| {
            let entry = entry.clone();
            self.catalog_progress_button(
                "portal-progress",
                feedback,
                active.is_some_and(|job| job.checking),
            )
            .on_click(cx.listener(move |shell, _, window, cx| {
                shell.review_portal(entry.clone(), true, window, cx);
            }))
        });
        let cancel = active.and_then(|job| self.portal_cancel_button(job, cx));
        let actions = (action.is_some() || progress.is_some() || cancel.is_some()).then(|| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .children(progress)
                .children(cancel)
                .children(action)
                .into_any_element()
        });
        self.catalog_card(
            &entry.name,
            &entry.version,
            installed.map(|resource| resource.facts["version"].as_str().unwrap_or_default()),
            actions,
        )
        .when_some(description, |card, description| {
            card.child(
                self.navigation_tooltip(
                    div().id("catalog-description").child(
                        self.text(description.to_owned(), 13.0, palette.muted)
                            .line_height(px(19.0))
                            .line_clamp(2),
                    ),
                    description.to_owned(),
                ),
            )
        })
        .when(!available && installed.is_none(), |card| {
            card.child(self.text(
                self.tr("无在线安装包", "No online release"),
                12.0,
                palette.muted,
            ))
        })
    }

    fn review_portal(
        &mut self,
        entry: PortalPackage,
        details: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.resource_tab else {
            return;
        };
        let Some(kind) = tab.kind() else {
            return;
        };
        let install = &self.resource_settings.portal_install;
        let target = install
            .active(&entry)
            .map(|job| &job.target)
            .or_else(|| install.result(&entry).map(|(target, _, _)| target));
        if tab.portal_kind() != Some(entry.kind.as_str()) {
            return;
        }
        let update = if details {
            target.and_then(|target| {
                Some((
                    ProjectTarget {
                        node: target.node.clone(),
                        project: target.project.clone()?,
                    },
                    target.update.clone()?,
                ))
            })
        } else {
            None
        };
        let scope = if details {
            let Some(target) = target else { return };
            target.scope
        } else {
            if entry.build_mode != "prebuilt" || !self.portal_install_ready() {
                return;
            }
            let scope = match kind {
                NativeKind::Extension if self.project.is_some() => NativeScope::Project,
                _ => NativeScope::Global,
            };
            self.begin_resource_destination_for(scope, window, cx);
            scope
        };
        let back = cx.focus_handle();
        back.focus(window);
        self.resource_settings.portal.form = Some(Review {
            entry,
            back,
            kind,
            scope,
            state: if details {
                ReviewState::Submitted
            } else {
                ReviewState::Ready
            },
            update,
            list_offset: self.resource_settings.scroll.offset(),
        });
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    pub(super) fn cancel_portal_install(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(form) = self.resource_settings.portal.form.take() else {
            return false;
        };
        self.resource_settings.destination = None;
        self.resource_settings.scroll.set_offset(form.list_offset);
        self.resource_search.focus.focus(window);
        cx.notify();
        true
    }

    fn portal_copy_source(
        &self,
        review: &Review,
        target: &super::destination::PortalTarget<'_>,
    ) -> Option<NativeCopySource> {
        if review.update.is_some() {
            return None;
        }
        if let Some(reference) = copy_offer(target.catalog, &review.entry, review.kind) {
            return Some(NativeCopySource {
                project: target.project.map(str::to_owned),
                reference,
            });
        }
        let current = self
            .resource_project_target()
            .filter(|current| current.node == target.node)?;
        let catalog = self.resource_settings.catalog.as_ref()?.as_ref().ok()?;
        let reference = copy_offer(catalog, &review.entry, review.kind)?;
        Some(NativeCopySource {
            project: Some(current.project),
            reference,
        })
    }

    pub(super) fn portal_install_form(&self, cx: &mut Context<Self>) -> (Div, Div) {
        let form = self.resource_settings.portal.form.as_ref().unwrap();
        let palette = self.palette;
        let target = self
            .resource_settings
            .destination
            .as_ref()
            .and_then(|picker| picker.portal_target(form.scope));
        let installed = target.as_ref().is_some_and(|target| {
            installed_offer(target.catalog, &form.entry, form.kind, Some(form.scope)).is_some()
        });
        let updating = form.update.is_some();
        let copying = target
            .as_ref()
            .and_then(|target| self.portal_copy_source(form, target))
            .is_some();
        let destination_ready = if let Some((project, _)) = &form.update {
            self.resource_project_target().as_ref() == Some(project)
        } else {
            target.is_some() && !installed
        };
        let editing = form.state != ReviewState::Submitted;
        let can_install = editing
            && self.portal_install_ready()
            && destination_ready
            && self
                .resource_settings
                .portal_install
                .active(&form.entry)
                .is_none();
        let form_kind = form.kind;
        let title = if updating {
            self.tr("更新", "Update")
        } else if copying && !installed {
            self.tr("复制", "Copy")
        } else {
            self.tr("安装", "Install")
        };
        let version = form.update.as_ref().map_or_else(
            || format!("v{}", form.entry.version),
            |(_, update)| format!("v{} → v{}", update.version, form.entry.version),
        );
        let body = div()
            .flex()
            .flex_col()
            .gap_4()
            .min_w_0()
            .child(
                self.text(format!("{title} {}", form.entry.name), 23.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.text(version, 14.0, palette.text))
            .child(self.text(form.entry.repository.clone(), 14.0, palette.muted))
            .when(updating && editing, |body| {
                body.child(self.text(self.portal_update_location(form.scope), 13.0, palette.muted))
            })
            .when(editing && !updating, |body| {
                let scope_control = div().flex().items_center().gap_2()
                    .child(self.text(self.tr("安装范围", "Install Scope"), 13.0, palette.text).w(px(100.0)).flex_none())
                    .children([
                        (NativeScope::Project, self.tr("所选项目", "Selected Project")),
                        (NativeScope::Global, self.tr("节点全局", "Node Global")),
                    ].map(|(scope, label)| {
                        self.button(label, label)
                            .tab_index(0)
                            .when(form.scope == scope, |button| button.bg(palette.subtle))
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                if let Some(review) = &mut shell.resource_settings.portal.form {
                                    review.scope = scope;
                                    shell.set_destination_scope(scope, cx);
                                    cx.notify();
                                }
                            }))
                    }));
                body.children(self.resource_destination_with_scope(Some(scope_control), cx))
            })
            .when(form.state != ReviewState::Ready, |body| {
                body.children(self.portal_install_status(|target| target.matches(&form.entry), cx))
            })
            .when(installed, |form| {
                form.child(self.text("此安装位置已有同名资源。", 13.0, palette.success))
            })
            .when(can_install, |form| {
                let guidance = if updating {
                    self.tr("节点将下载新版，并更新此安装位置。", "The node will download the new release and update this installation.")
                } else if copying {
                    self.tr("节点将从已有的同版本安装复制文件。", "The node will copy the files from its installed version.")
                } else { match form_kind {
                    NativeKind::Extension => "确认信任此来源后，节点将下载并安装该版本。安装可能重新连接空闲会话，旧版运行时未保存的模型和思考等级可能恢复为默认值。",
                    NativeKind::Skill => self.tr(
                        "节点将下载并安装此技能包。安装后可在「技能 → 已安装」管理。",
                        "The node will download and install this skill bundle. Manage it under Skills → Installed.",
                    ),
                    NativeKind::Package => "确认信任此来源后，节点将下载并安装该版本。",
                }};
                form.child(self.text(guidance, 13.0, palette.muted))
            });
        let actions = self
            .resource_form_actions()
            .child(
                self.dialog_button(
                    "portal-back",
                    if self.portal_open() {
                        self.tr("返回官网目录", "Back to Online Catalog")
                    } else {
                        self.tr("返回已安装", "Back to Installed")
                    },
                    true,
                    false,
                )
                .h(px(32.0))
                .px_3()
                .track_focus(&form.back)
                .tab_index(0)
                .on_click(cx.listener(|shell, _, window, cx| {
                    shell.cancel_portal_install(window, cx);
                })),
            )
            .child(
                self.resource_confirm_button(
                    "portal-confirm",
                    if form.state == ReviewState::Retry {
                        self.tr("重试", "Retry")
                    } else if updating {
                        self.tr("信任并更新", "Trust and Update")
                    } else if copying && !installed {
                        self.tr("确认复制", "Confirm Copy")
                    } else {
                        self.tr("信任并安装", "Trust and Install")
                    },
                    can_install,
                )
                .h(px(32.0))
                .px_3()
                .text_xs()
                .when(can_install, |button| {
                    button.on_click(cx.listener(move |shell, _, window, cx| {
                        shell.submit_portal_install(copying, window, cx);
                    }))
                }),
            );
        (body, actions)
    }

    fn portal_update_location(&self, scope: NativeScope) -> String {
        let target = self.navigation_node_label();
        if scope == NativeScope::Global {
            format!("{target} · {}", self.tr("节点全局", "Node Global"))
        } else {
            self.project
                .and_then(|index| self.snapshot.projects.get(index))
                .map_or(target.clone(), |project| {
                    format!("{target} · {}", project.name)
                })
        }
    }

    fn submit_portal_install(
        &mut self,
        reviewed_copy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.portal_install_ready() {
            return;
        }
        let panel = &self.resource_settings;
        let (Some(node), Some(review)) = (&self.node, panel.portal.form.as_ref()) else {
            return;
        };
        if review.state == ReviewState::Submitted
            || panel.portal_install.active(&review.entry).is_some()
        {
            return;
        }
        let Ok(id) = work_host::http::random_secret() else {
            return;
        };
        let (project, node_key, client, destination, update, copy) =
            if let Some((target, update)) = &review.update {
                if self.resource_project_target().as_ref() != Some(target)
                    || !panel
                        .catalog
                        .as_ref()
                        .and_then(|catalog| catalog.as_ref().ok())
                        .is_some_and(|catalog| {
                            catalog.resources.iter().any(|resource| {
                                resource.reference == update.reference
                                    && resource.scope == review.scope
                                    && resource.facts["version"] == update.version
                                    && can_update(resource, &review.entry)
                            })
                        })
                {
                    return;
                }
                (
                    Some(target.project.clone()),
                    target.node.clone(),
                    node.resource_client(),
                    self.portal_update_location(review.scope),
                    Some(update.clone()),
                    None,
                )
            } else {
                let Some(selected) = panel
                    .destination
                    .as_ref()
                    .and_then(|picker| picker.portal_target(review.scope))
                else {
                    return;
                };
                if installed_offer(
                    selected.catalog,
                    &review.entry,
                    review.kind,
                    Some(review.scope),
                )
                .is_some()
                {
                    return;
                }
                (
                    selected.project.map(str::to_owned),
                    selected.node.to_owned(),
                    selected.client.clone(),
                    selected.label.clone(),
                    None,
                    self.portal_copy_source(review, &selected),
                )
            };
        if reviewed_copy && copy.is_none() {
            cx.notify();
            return;
        }
        let kind = review.kind;
        let scope = review.scope;
        let copying = copy.is_some();
        let entry = review.entry.clone();
        let name = entry.name.clone();
        let version = entry.version.clone();
        let repository = entry.repository.clone();
        let panel = &mut self.resource_settings;
        let review = panel.portal.form.as_mut().unwrap();
        review.state = ReviewState::Submitted;
        let review_focus = review.back.clone();
        review_focus.focus(window);
        let target = InstallTarget {
            node: node_key,
            project: project.clone(),
            scope,
            kind,
            entry,
            destination,
            update: update.clone(),
            copying,
        };
        let (checking, phase) = tokio::sync::oneshot::channel();
        let write = node.install_portal_resource(
            client.clone(),
            project,
            PortalInstall {
                name: name.clone(),
                version: version.clone(),
                repository,
                scope,
                kind: (kind != NativeKind::Extension).then_some(kind),
                trusted: true,
                update,
                copy,
            },
            id.clone(),
            checking,
        );
        let pending_target = target.clone();
        let finish_id = id.clone();
        let chinese = self.tr("zh", "en") == "zh";
        let task = cx.spawn(async move |this, cx| {
            if phase.await.is_ok() {
                let _ = this.update(cx, |shell, cx| {
                    if let Some(job) = shell
                        .resource_settings
                        .portal_install
                        .pending
                        .iter_mut()
                        .find(|job| job.id == finish_id)
                    {
                        job.checking = true;
                        cx.notify();
                    }
                });
            }
            let (receipt, observed) = match write.await {
                Ok((receipt, observed)) => (Some(receipt), observed),
                Err(_) => (None, None),
            };
            let release = target.release();
            let verb = if target.copying {
                "复制"
            } else if target.update.is_some() {
                "更新"
            } else {
                "安装"
            };
            let in_use = matches!(receipt.as_ref(), Some(Ok(Some(receipt))) if portal_install_in_use(&receipt.native));
            let (feedback, message) = match receipt.as_ref() {
                Some(Ok(None)) => (
                    InstallFeedback::Unconfirmed,
                    format!(
                        "{} · {release}",
                        if chinese {
                            "已取消下载"
                        } else {
                            "Download cancelled"
                        }
                    ),
                ),
                _ if in_use => (
                    InstallFeedback::Failed,
                    if chinese {
                        format!("{verb}失败 · {release}。资源目录正在使用中，请等相关任务完成后重试。")
                    } else {
                        format!("{release} could not be installed. The resource directory is in use. Retry after the related tasks finish.")
                    },
                ),
                Some(Ok(Some(receipt)))
                    if !receipt.native.success
                        && receipt.native.observation["data"]["outcome"] != "unconfirmed" =>
                {
                    let detail = receipt.native.observation["error"]
                        .as_str()
                        .filter(|detail| !detail.trim().is_empty())
                        .unwrap_or(receipt.native.diagnostics.trim());
                    let message = if detail.is_empty() {
                        format!("{verb}失败 · {release}。节点拒绝了此操作。")
                    } else {
                        format!("{verb}失败 · {release}\n{detail}")
                    };
                    (InstallFeedback::Failed, message)
                }
                Some(Ok(Some(receipt)))
                    if receipt.native.success
                        && observed.as_ref().is_some_and(|catalog| {
                            catalog.resources.iter().any(|resource| {
                                resource.scope == scope
                                    && matches_release(
                                        resource,
                                        installed_kind(kind),
                                        &name,
                                        &version,
                                    )
                                    && ((target.update.is_none() && !target.copying)
                                        || portal_origin(resource).is_some_and(|origin| {
                                            origin.catalog_kind() == target.entry.kind
                                                && origin.repository == target.entry.repository
                                        }))
                            })
                        }) =>
                {
                    (InstallFeedback::Success, format!("{verb}成功 · {release}"))
                }
                Some(Err(error)) if resource_install_rejected(error) => (
                    InstallFeedback::Failed,
                    format!("{verb}失败 · {release}\n{error}"),
                ),
                _ => (
                    InstallFeedback::Unconfirmed,
                    format!("{verb}结果待确认 · {release}。请刷新已安装目录。"),
                ),
            };
            let _ = this.update(cx, |shell, cx| {
                let active = target.visible_from(shell);
                let released = receipt
                    .as_ref()
                    .and_then(|receipt| receipt.as_ref().ok())
                    .and_then(Option::as_ref);
                if target.node == shell.navigation_node_key()
                    && released.is_some_and(|receipt| {
                        shell.resource_receipt_released_session(&receipt.native)
                    })
                {
                    shell.rebind_session(cx);
                }
                let cancelled = matches!(receipt, Some(Ok(None)));
                let install = &mut shell.resource_settings.portal_install;
                install.pending.retain(|job| job.id != finish_id);
                install.results.push((target, feedback, message));
                if install.results.len() > 16 {
                    install.results.remove(0);
                }
                if let Some(review) = shell.resource_settings.portal.form.as_mut()
                    && review.back == review_focus
                {
                    if in_use {
                        review.state = ReviewState::Retry;
                        if review.update.is_none() {
                            shell.read_destination_catalog(cx);
                        }
                    } else {
                        shell.resource_settings.destination = None;
                    }
                }
                if active && !cancelled && shell.resource_tab.is_some() {
                    // Refresh the current scope again so overlapping installs cannot publish old snapshots.
                    shell.resource_settings.pending = None;
                    shell.read_resource_catalog(cx);
                }
                cx.notify();
            });
        });
        self.resource_settings
            .portal_install
            .pending
            .push(Download {
                id,
                target: pending_target,
                client,
                checking: false,
                installing: copying,
                cancelling: false,
                cancel_message: None,
                _task: task,
            });
        cx.notify();
    }

    pub(super) fn portal_install_notice(&self, cx: &Context<Self>) -> Option<Div> {
        self.portal_install_status(
            |target| {
                self.resource_tab
                    .and_then(ResourceTab::kind)
                    .is_some_and(|kind| {
                        kind == target.kind
                            || target.update.is_some() && kind == installed_kind(target.kind)
                    })
                    && (!self.portal_open()
                        || !self
                            .resource_settings
                            .portal
                            .catalog
                            .as_ref()
                            .and_then(|catalog| catalog.as_ref().ok())
                            .is_some_and(|catalog| {
                                catalog.items.iter().any(|entry| target.matches(entry))
                            }))
            },
            cx,
        )
        .map(|notice| notice.mb_3())
    }

    fn portal_cancel_button(
        &self,
        job: &Download,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        if job.checking || job.installing {
            return None;
        }
        let id = job.id.clone();
        Some(
            self.dialog_button(
                gpui::SharedString::from(format!("cancel-download-{id}")),
                if job.cancelling {
                    self.tr("正在取消…", "Cancelling…")
                } else {
                    self.tr("取消下载", "Cancel Download")
                },
                !job.cancelling,
                false,
            )
            .when(!job.cancelling, |button| {
                button.tab_index(0).on_click(
                    cx.listener(move |shell, _, _, cx| shell.stop_portal_download(&id, cx)),
                )
            }),
        )
    }

    fn stop_portal_download(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(node) = &self.node else { return };
        let Some(job) = self
            .resource_settings
            .portal_install
            .pending
            .iter_mut()
            .find(|job| job.id == id && !job.checking && !job.installing && !job.cancelling)
        else {
            return;
        };
        job.cancelling = true;
        job.cancel_message = None;
        let id = id.to_owned();
        let task = node.cancel_portal_download(job.client.clone(), id.clone());
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |shell, cx| {
                let Some(job) = shell
                    .resource_settings
                    .portal_install
                    .pending
                    .iter_mut()
                    .find(|job| job.id == id)
                else {
                    return;
                };
                match result {
                    Ok(Ok(PortalDownloadCancel::Cancelled)) => {}
                    Ok(Ok(PortalDownloadCancel::Installing)) => {
                        job.installing = true;
                        job.cancelling = false;
                    }
                    _ => {
                        job.cancelling = false;
                        job.cancel_message = Some("节点未确认取消，请稍后重试。".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn portal_install_status(
        &self,
        matches: impl Fn(&InstallTarget) -> bool,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let install = &self.resource_settings.portal_install;
        if let Some(job) = install
            .pending
            .iter()
            .rev()
            .find(|job| matches(&job.target))
        {
            let stage = if job.checking {
                self.tr("正在核对节点目录", "Checking node catalog")
            } else if job.target.copying {
                self.tr("节点正在复制", "Copying on node")
            } else if job.installing {
                self.tr("节点正在安装", "Installing on node")
            } else if job.cancelling {
                self.tr("正在取消下载", "Cancelling download")
            } else {
                self.tr("节点正在下载", "Downloading on node")
            };
            let body = self.resource_install_progress(
                "portal-install-status",
                format!(
                    "{stage} · {}\n{}",
                    job.target.release(),
                    job.target.destination
                ),
                InstallFeedback::Working,
                job.checking,
            );
            return Some(
                body.children(self.portal_cancel_button(job, cx)).when_some(
                    job.cancel_message.as_ref(),
                    |body, message| {
                        body.child(self.text(message.clone(), 12.0, self.palette.muted))
                    },
                ),
            );
        }
        let (target, feedback, message) = install
            .results
            .iter()
            .rev()
            .find(|(target, _, _)| matches(target))?;
        Some(self.resource_install_progress(
            "portal-install-status",
            format!("{message}\n{}", target.destination),
            *feedback,
            false,
        ))
    }
}

fn portal_install_in_use(receipt: &work_core::api::NativeReceipt) -> bool {
    !receipt.success
        && (receipt.observation["data"]["outcome"] == "inUse"
            || receipt.observation["error"]
                .as_str()
                .is_some_and(|error| error.contains("resource scope is in use")))
}

fn portal_origin(resource: &NativeResource) -> Option<PortalOrigin> {
    serde_json::from_value(resource.facts.get("portal")?.clone()).ok()
}

pub(super) fn is_skill_bundle(resource: &NativeResource) -> bool {
    resource.kind == NativeKind::Package
        && portal_origin(resource).is_some_and(|origin| origin.kind == NativeKind::Skill)
}

fn can_update(resource: &NativeResource, entry: &PortalPackage) -> bool {
    resource.facts["installed"] == true
        && entry.build_mode == "prebuilt"
        && resource.name == entry.name
        && portal_origin(resource).is_some_and(|origin| {
            origin.catalog_kind() == entry.kind && origin.repository == entry.repository
        })
        && resource.facts["version"]
            .as_str()
            .is_some_and(|version| newer_resource_version(&entry.version, version))
}

fn resource_description<'a>(
    resource: &'a NativeResource,
    entries: &'a [PortalPackage],
    chinese: bool,
) -> Option<&'a str> {
    resource.facts["description"]
        .as_str()
        .map(str::trim)
        .filter(|description| !description.is_empty())
        .or_else(|| {
            let origin = portal_origin(resource)?;
            entries
                .iter()
                .find(|entry| {
                    entry.name == resource.name
                        && entry.kind == origin.catalog_kind()
                        && entry.repository == origin.repository
                })
                .and_then(|entry| portal_description(entry, chinese))
        })
        .or_else(|| {
            if resource.kind != NativeKind::Extension {
                return None;
            }
            let mut extensions = entries.iter().filter(|entry| entry.kind == "extension");
            extensions
                .clone()
                .find(|entry| resource.name.eq_ignore_ascii_case(&entry.name))
                .or_else(|| {
                    extensions.find(|entry| {
                        matches_extension_name(
                            resource,
                            &entry.name.replace('_', "-").to_ascii_lowercase(),
                        )
                    })
                })
                .and_then(|entry| portal_description(entry, chinese))
        })
}

fn portal_description(entry: &PortalPackage, chinese: bool) -> Option<&str> {
    let (preferred, alternate) = if chinese {
        (&entry.description_zh, &entry.description_en)
    } else {
        (&entry.description_en, &entry.description_zh)
    };
    [preferred, &entry.description, alternate]
        .into_iter()
        .map(|description| description.trim())
        .find(|description| !description.is_empty())
}

fn installed_kind(kind: NativeKind) -> NativeKind {
    match kind {
        NativeKind::Skill | NativeKind::Package => NativeKind::Package,
        NativeKind::Extension => NativeKind::Extension,
    }
}

fn installed_offer<'a>(
    catalog: &'a NativeCatalog,
    entry: &PortalPackage,
    kind: NativeKind,
    scope: Option<NativeScope>,
) -> Option<&'a NativeResource> {
    let kind = installed_kind(kind);
    let normalized_name = entry.name.replace('_', "-").to_ascii_lowercase();
    catalog.resources.iter().find(|resource| {
        resource.kind == kind
            && scope.is_none_or(|scope| resource.scope == scope)
            && resource.facts["installed"] == true
            && (resource.name.eq_ignore_ascii_case(&entry.name)
                || resource.facts["ownership"] == "legacy-native"
                    && matches_extension_name(resource, &normalized_name))
    })
}

fn copy_offer(catalog: &NativeCatalog, entry: &PortalPackage, kind: NativeKind) -> Option<String> {
    catalog
        .resources
        .iter()
        .find(|resource| {
            resource.facts["copySupported"] == true
                && matches_release(resource, installed_kind(kind), &entry.name, &entry.version)
                && resource.copy_name() == Some(entry.name.as_str())
                && portal_origin(resource).is_some_and(|origin| {
                    origin.catalog_kind() == entry.kind && origin.repository == entry.repository
                })
        })
        .map(|resource| resource.reference.clone())
}

fn matches_release(
    resource: &work_core::api::NativeResource,
    kind: NativeKind,
    name: &str,
    version: &str,
) -> bool {
    resource.kind == kind
        && resource.name.eq_ignore_ascii_case(name)
        && resource.facts["installed"] == true
        && resource.facts["version"] == version
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_confirmed_scope_conflicts_offer_retry() {
        let mut receipt = work_core::api::NativeReceipt {
            success: false,
            observation: json!({"data": {"outcome": "inUse"}}),
            diagnostics: String::new(),
        };
        assert!(portal_install_in_use(&receipt));
        receipt.observation = json!({"error": "resource scope is in use (host or mutation lease)"});
        assert!(portal_install_in_use(&receipt));
        receipt.observation = json!({"data": {"outcome": "unconfirmed"}});
        assert!(!portal_install_in_use(&receipt));
        receipt.success = true;
        receipt.observation = json!({"data": {"outcome": "inUse"}});
        assert!(!portal_install_in_use(&receipt));
    }

    #[test]
    fn only_a_newer_prebuilt_release_from_the_same_catalog_origin_is_an_update() {
        let mut entry: PortalPackage = serde_json::from_value(json!({
            "name": "review-skills", "version": "1.10.0", "type": "skill",
            "repository": "https://github.com/example/skills", "buildMode": "prebuilt"
        }))
        .unwrap();
        let mut resource = NativeResource {
            reference: "owned-skill-bundle".into(),
            scope: NativeScope::Global,
            kind: NativeKind::Package,
            name: entry.name.clone(),
            facts: json!({"version": "1.9.0", "installed": true}),
        };
        assert!(!can_update(&resource, &entry));
        resource.facts["portal"] = json!({"kind": "skill", "repository": entry.repository});
        assert!(can_update(&resource, &entry));
        entry.version = "1.9.0+build".into();
        assert!(!can_update(&resource, &entry));
        entry.version = "1.10.0".into();
        entry.repository = "https://github.com/example/other".into();
        assert!(!can_update(&resource, &entry));
    }

    #[test]
    fn installed_skill_tab_includes_portal_bundles_and_standalone_skills() {
        let mut resource = NativeResource {
            reference: "global-bundle".into(),
            scope: NativeScope::Global,
            kind: NativeKind::Package,
            name: "rpi-skills-rust".into(),
            facts: json!({"installed": true, "ownership": "resource"}),
        };
        assert!(!ResourceTab::Skills.includes_installed(&resource));
        resource.facts["portal"] = json!({
            "kind": "skill", "repository": "https://github.com/pi-rust/rpi-skills"
        });
        assert!(ResourceTab::Skills.includes_installed(&resource));
        assert!(ResourceTab::Packages.includes_installed(&resource));
        assert!(!ResourceTab::Extensions.includes_installed(&resource));

        resource.kind = NativeKind::Skill;
        resource.facts.as_object_mut().unwrap().remove("portal");
        assert!(ResourceTab::Skills.includes_installed(&resource));
        assert!(!ResourceTab::Packages.includes_installed(&resource));
    }

    #[test]
    fn skill_offer_matches_an_installed_bundle_in_the_selected_scope() {
        let entry: PortalPackage = serde_json::from_value(json!({
            "name": "rpi-skills-rust",
            "version": "0.1.4",
            "type": "skill",
            "repository": "https://github.com/pi-rust/rpi-skills"
        }))
        .unwrap();
        let mut catalog = NativeCatalog {
            protects_saved_references: true,
            manages_global_resources: false,
            profile: json!({}),
            diagnostics: vec![],
            resources: vec![NativeResource {
                reference: "bundle".into(),
                scope: NativeScope::Global,
                kind: NativeKind::Package,
                name: entry.name.clone(),
                facts: json!({"installed": true, "version": entry.version}),
            }],
        };
        assert!(
            installed_offer(
                &catalog,
                &entry,
                NativeKind::Skill,
                Some(NativeScope::Global)
            )
            .is_some()
        );
        assert!(
            installed_offer(
                &catalog,
                &entry,
                NativeKind::Skill,
                Some(NativeScope::Project)
            )
            .is_none()
        );
        catalog.resources[0].kind = NativeKind::Skill;
        assert!(installed_offer(&catalog, &entry, NativeKind::Skill, None).is_none());
    }

    #[test]
    fn installed_extension_description_prefers_node_copy_and_matches_legacy_names() {
        let entry = serde_json::from_value(json!({
            "name": "rpi-web",
            "version": "0.1.100",
            "type": "extension",
            "repository": "https://github.com/pi-rust/rpi-extension",
            "descriptionZh": "网页工作台",
            "descriptionEn": "Browser workbench"
        }))
        .unwrap();
        let entries = [entry];
        let mut resource = NativeResource {
            reference: "fixture".into(),
            scope: NativeScope::Global,
            kind: NativeKind::Extension,
            name: "librpi_web_extension-v0.1.99".into(),
            facts: json!({ "description": "  " }),
        };
        assert_eq!(
            resource_description(&resource, &entries, true),
            Some("网页工作台")
        );
        assert_eq!(
            resource_description(&resource, &entries, false),
            Some("Browser workbench")
        );
        resource.facts["description"] = json!(" Node description ");
        assert_eq!(
            resource_description(&resource, &entries, true),
            Some("Node description")
        );
        resource.facts = json!({});
        resource.name = "local-only-extension".into();
        assert_eq!(resource_description(&resource, &entries, true), None);
    }
}
