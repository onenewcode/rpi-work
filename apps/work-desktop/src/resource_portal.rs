use super::{ResourceTab, Shell, install::resource_install_rejected};
use crate::shell::InstallFeedback;
use crate::shell::feature_entries::matches_extension_name;
use gpui::prelude::*;
use gpui::{Context, Div, FocusHandle, FontWeight, Task, Window, div, point, px};
use work_core::api::{
    NativeCatalog, NativeKind, NativeResource, NativeScope, PortalCatalog, PortalInstall,
    PortalPackage, PortalQuery,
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
    pending: Option<(InstallTarget, Task<()>)>,
    checking: bool,
    result: Option<(InstallTarget, InstallFeedback, String)>,
}

#[derive(Clone)]
struct InstallTarget {
    node: String,
    project: String,
    scope: NativeScope,
    kind: NativeKind,
    release: String,
    destination: String,
}

impl InstallTarget {
    fn visible_from(&self, shell: &Shell) -> bool {
        self.node == shell.navigation_node_key()
            && shell
                .project
                .and_then(|index| shell.snapshot.projects.get(index))
                .is_some_and(|selected| {
                    self.scope == NativeScope::Global || selected.id == self.project
                })
    }
}

pub(super) struct Review {
    entry: PortalPackage,
    back: FocusHandle,
    kind: NativeKind,
    scope: NativeScope,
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

    fn portal_install_kind(self) -> Option<NativeKind> {
        self.kind().filter(|kind| *kind != NativeKind::Skill)
    }
}

impl Shell {
    pub(crate) fn portal_open(&self) -> bool {
        self.resource_settings.portal.online && self.resource_tab.is_some()
    }

    pub(super) fn portal_install_pending(&self) -> bool {
        self.resource_settings.portal_install.pending.is_some()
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
        self.resource_settings.installed_page = (String::new(), 0);
        self.clear_resource_detail();
        self.resource_settings
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.resource_search.clear();
        if online {
            self.search_portal(cx);
        } else {
            self.read_extension_descriptions(cx);
        }
        cx.notify();
    }

    pub(super) fn read_extension_descriptions(&mut self, cx: &mut Context<Self>) {
        let panel = &mut self.resource_settings;
        if self.resource_tab != Some(ResourceTab::Extensions)
            || panel.extension_descriptions.is_some()
            || panel.description_read.is_some()
        {
            return;
        }
        let Some(node) = &self.node else { return };
        let read = node.read_extension_descriptions();
        let cancel = crate::data::AbortRead(read.abort_handle());
        panel.description_read = Some(cx.spawn(async move |this, cx| {
            let _cancel = cancel;
            let entries = read.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |shell, cx| {
                shell.resource_settings.description_read = None;
                shell.resource_settings.extension_descriptions = entries;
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
                .extension_descriptions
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
        body.when(
            self.project.is_some() && self.resource_tab != Some(ResourceTab::Skills),
            |body| match &self.resource_settings.catalog {
                None => body.child(self.text("正在核对已安装资源…", 13.0, palette.muted)),
                Some(Err(())) => {
                    body.child(self.text("无法确认已安装资源。", 13.0, palette.danger))
                }
                Some(Ok(_)) => body,
            },
        )
        .child({
            let columns = (width / 510.0).floor().clamp(1.0, 3.0);
            let gap = 8.0;
            let card_width = ((width - gap * (columns - 1.0)) / columns).floor();
            div()
                .flex()
                .flex_wrap()
                .gap(px(gap))
                .children(catalog.items.iter().map(|entry| {
                    self.portal_row(entry, cx)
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

    fn portal_install_ready(&self) -> bool {
        self.portal_open() && self.node.is_some() && !self.resource_install_in_progress()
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
        let install_kind = self.resource_tab.and_then(ResourceTab::portal_install_kind);
        let installed = install_kind.and_then(|kind| self.portal_installed(entry, kind));
        let header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .gap_y_1()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(
                        self.text(entry.name.clone(), 15.0, palette.text)
                            .font_weight(FontWeight::MEDIUM)
                            .truncate(),
                    )
                    .child(self.text(format!("v{}", entry.version), 12.0, palette.muted)),
            )
            .when_some(installed, |row, resource| {
                let label = match resource.facts["version"].as_str() {
                    Some(version) if !version.is_empty() && version != entry.version => {
                        format!("已安装 v{version}")
                    }
                    _ => "已安装".into(),
                };
                row.child(self.text(label, 13.0, palette.success).flex_none())
            })
            .when(
                install_kind.is_some() && entry.build_mode != "prebuilt" && installed.is_none(),
                |row| row.child(self.text("无在线安装包", 13.0, palette.muted)),
            )
            .when(
                install_kind.is_some()
                    && entry.build_mode == "prebuilt"
                    && self.portal_install_ready(),
                |row| {
                    let reviewed = entry.clone();
                    row.child(
                        self.button(
                            gpui::SharedString::from(format!("portal-install-{}", entry.name)),
                            if installed.is_some() {
                                "选择安装位置"
                            } else {
                                "安装"
                            },
                        )
                        .flex_none()
                        .tab_index(0)
                        .on_click(cx.listener(
                            move |shell, _, window, cx| {
                                shell.review_portal(reviewed.clone(), window, cx)
                            },
                        )),
                    )
                },
            );
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2()
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.line)
            .child(header)
            .when_some(description, |card, description| {
                card.child(self.text(description.to_owned(), 13.0, palette.muted))
            })
    }

    fn review_portal(&mut self, entry: PortalPackage, window: &mut Window, cx: &mut Context<Self>) {
        let Some(kind) = self.resource_tab.and_then(ResourceTab::portal_install_kind) else {
            return;
        };
        if !self.portal_install_ready() || entry.build_mode != "prebuilt" {
            return;
        }
        self.begin_resource_destination(window, cx);
        let scope = if kind == NativeKind::Package {
            NativeScope::Global
        } else {
            NativeScope::Project
        };
        let back = cx.focus_handle();
        back.focus(window);
        self.resource_settings.portal.form = Some(Review {
            entry,
            back,
            kind,
            scope,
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
        if self.resource_settings.portal.form.take().is_none() {
            return false;
        }
        self.resource_settings.destination = None;
        self.resource_search.focus.focus(window);
        cx.notify();
        true
    }

    pub(super) fn portal_install_form(&self, cx: &mut Context<Self>) -> (Div, Div) {
        let form = self.resource_settings.portal.form.as_ref().unwrap();
        let palette = self.palette;
        let target = self
            .resource_settings
            .destination
            .as_ref()
            .and_then(|picker| picker.selected());
        let installed = target.as_ref().is_some_and(|target| {
            installed_offer(target.catalog, &form.entry, form.kind, Some(form.scope)).is_some()
        });
        let can_install = self.portal_install_ready() && target.is_some() && !installed;
        let form_kind = form.kind;
        let body = div()
            .flex()
            .flex_col()
            .gap_4()
            .min_w_0()
            .child(
                self.button("portal-back", "返回官网目录")
                    .track_focus(&form.back)
                    .tab_index(0)
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.cancel_portal_install(window, cx);
                    })),
            )
            .child(
                self.text(format!("安装 {}", form.entry.name), 23.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.text(format!("版本 {}", form.entry.version), 14.0, palette.text))
            .child(self.text(form.entry.repository.clone(), 14.0, palette.muted))
            .children(self.resource_destination(cx))
            .child(
                div().flex().gap_2().children(
                    [
                        (NativeScope::Project, "所选项目"),
                        (NativeScope::Global, "节点全局"),
                    ]
                    .map(|(scope, label)| {
                        self.button(label, label)
                            .tab_index(0)
                            .when(form.scope == scope, |button| button.bg(palette.subtle))
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                if let Some(review) = &mut shell.resource_settings.portal.form {
                                    review.scope = scope;
                                    cx.notify();
                                }
                            }))
                    }),
                ),
            )
            .when(installed, |form| {
                form.child(self.text("此安装位置已有同名资源。", 13.0, palette.success))
            })
            .when(can_install, |form| {
                let guidance = if form_kind == NativeKind::Extension {
                    "确认信任此来源后，节点将下载并安装该版本。安装可能重新连接空闲会话，旧版运行时未保存的模型和思考等级可能恢复为默认值。"
                } else {
                    "确认信任此来源后，节点将下载并安装该版本。"
                };
                form.child(self.text(guidance, 13.0, palette.muted))
            });
        let actions = self.resource_form_actions().child(
            self.resource_confirm_button("portal-confirm", "信任并安装", can_install)
                .when(can_install, |button| {
                    button.on_click(
                        cx.listener(|shell, _, window, cx| shell.submit_portal_install(window, cx)),
                    )
                }),
        );
        (body, actions)
    }

    fn submit_portal_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.portal_install_ready() {
            return;
        }
        let panel = &mut self.resource_settings;
        let (Some(node), Some(review), Some(selected)) = (
            &self.node,
            panel.portal.form.as_ref(),
            panel
                .destination
                .as_ref()
                .and_then(|picker| picker.selected()),
        ) else {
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
        let project = selected.project.to_owned();
        let node_key = selected.node.to_owned();
        let client = selected.client.clone();
        let destination = selected.label(review.scope);
        let review = panel.portal.form.take().unwrap();
        panel.destination = None;
        let kind = review.kind;
        let scope = review.scope;
        let name = review.entry.name;
        let version = review.entry.version;
        let target = InstallTarget {
            node: node_key,
            project: project.clone(),
            scope,
            kind,
            release: format!("{name} v{version}"),
            destination,
        };
        let (checking, phase) = tokio::sync::oneshot::channel();
        let write = node.install_portal_resource(
            client,
            project,
            PortalInstall {
                name: name.clone(),
                version: version.clone(),
                repository: review.entry.repository,
                scope,
                kind: (kind == NativeKind::Package).then_some(kind),
                trusted: true,
            },
            checking,
        );
        let pending_target = target.clone();
        let task = cx.spawn(async move |this, cx| {
            if phase.await.is_ok() {
                let _ = this.update(cx, |shell, cx| {
                    shell.resource_settings.portal_install.checking = true;
                    cx.notify();
                });
            }
            let (receipt, observed) = match write.await {
                Ok((receipt, observed)) => (Some(receipt), observed),
                Err(_) => (None, None),
            };
            let release = &target.release;
            let (feedback, message) = match receipt.as_ref() {
                Some(Ok(receipt))
                    if receipt.native.observation["data"]["outcome"] == "inUse"
                        || receipt.native.observation["error"]
                            .as_str()
                            .is_some_and(|error| error.contains("resource scope is in use")) =>
                {
                    (
                        InstallFeedback::Failed,
                        format!(
                            "安装失败 · {release}。扩展目录正在使用中，请等待相关任务完成后重试。"
                        ),
                    )
                }
                Some(Ok(receipt))
                    if !receipt.native.success
                        && receipt.native.observation["data"]["outcome"] != "unconfirmed" =>
                {
                    let detail = receipt.native.observation["error"]
                        .as_str()
                        .filter(|detail| !detail.trim().is_empty())
                        .unwrap_or(receipt.native.diagnostics.trim());
                    let message = if detail.is_empty() {
                        format!("安装失败 · {release}。节点拒绝安装该资源。")
                    } else {
                        format!("安装失败 · {release}\n{detail}")
                    };
                    (InstallFeedback::Failed, message)
                }
                Some(Ok(receipt))
                    if receipt.native.success
                        && observed.as_ref().is_some_and(|catalog| {
                            catalog.resources.iter().any(|resource| {
                                resource.scope == scope
                                    && matches_release(resource, kind, &name, &version)
                            })
                        }) =>
                {
                    (InstallFeedback::Success, format!("安装成功 · {release}"))
                }
                Some(Err(error)) if resource_install_rejected(error) => (
                    InstallFeedback::Failed,
                    format!("安装失败 · {release}\n{error}"),
                ),
                _ => (
                    InstallFeedback::Unconfirmed,
                    format!("安装结果待确认 · {release}。请刷新已安装目录。"),
                ),
            };
            let _ = this.update(cx, |shell, cx| {
                let active = target.visible_from(shell);
                let same_project = shell
                    .project
                    .and_then(|index| shell.snapshot.projects.get(index))
                    .is_some_and(|selected| selected.id == target.project);
                let released = receipt.as_ref().and_then(|receipt| receipt.as_ref().ok());
                if target.node == shell.navigation_node_key()
                    && released.is_some_and(|receipt| {
                        shell.resource_receipt_released_session(&receipt.native)
                    })
                {
                    shell.rebind_session(cx);
                }
                shell.resource_settings.portal_install.pending = None;
                shell.resource_settings.portal_install.result = Some((target, feedback, message));
                if active && shell.resource_tab.is_some() {
                    shell.resource_settings.pending = None;
                    if let Some(catalog) = observed.filter(|_| same_project) {
                        shell.accept_resource_catalog(Ok(catalog));
                    } else {
                        shell.read_resource_catalog(cx);
                    }
                }
                cx.notify();
            });
        });
        self.resource_settings.portal_install = Install {
            pending: Some((pending_target, task)),
            ..Install::default()
        };
        self.resource_search.focus.focus(window);
        cx.notify();
    }

    pub(super) fn portal_install_notice(&self) -> Option<Div> {
        let install = &self.resource_settings.portal_install;
        let (target, message, feedback) = if let Some((target, _)) = &install.pending {
            let stage = if install.checking {
                "正在核对节点目录"
            } else {
                "节点正在下载并安装"
            };
            (
                target,
                format!("{stage} · {}", target.release),
                InstallFeedback::Working,
            )
        } else {
            let (target, feedback, message) = install.result.as_ref()?;
            if self.resource_tab.and_then(ResourceTab::kind) != Some(target.kind) {
                return None;
            }
            (target, message.clone(), *feedback)
        };
        let message = format!("{message}\n{}", target.destination);
        Some(
            self.install_feedback("portal-install-status", message, feedback)
                .mb_3(),
        )
    }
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

fn installed_offer<'a>(
    catalog: &'a NativeCatalog,
    entry: &PortalPackage,
    kind: NativeKind,
    scope: Option<NativeScope>,
) -> Option<&'a NativeResource> {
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
