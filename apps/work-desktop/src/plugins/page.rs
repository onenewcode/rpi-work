//! Review a portable plugin before registering its UI and global resources.
use std::{path::PathBuf, sync::Arc, time::Duration};

use gpui::{
    Context, Div, PathPromptOptions, Pixels, Point, PromptButton, PromptLevel, Stateful, Task,
    Window, div, point, prelude::*, px,
};
use work_core::api::newer_resource_version;
use work_host::plugins::{ExportError, Preferences, Record, catalog};
use work_plugin_api::{Archive, Contribution, Manifest, NativeKind, Source, UiSlot, kind_name};

use super::Shell;
use crate::{
    data::Node,
    shell::{
        InstallFeedback,
        desktop_plugins::{DevicePreferences, HOST_VERSION, Store},
    },
};

#[derive(Default)]
pub(super) struct Page {
    pub(super) official: bool,
    index: Option<Result<Arc<OfficialIndex>, String>>,
    index_read: Option<Task<()>>,
    development_status: Option<Result<(), String>>,
    pending: Option<Task<()>>,
    preview: Option<Arc<Preview>>,
    official_list_offset: Point<Pixels>,
    installation: Option<Installation>,
    notice: Option<Result<Vec<String>, String>>,
}

struct Installation {
    preview: Arc<Preview>,
    registering: bool,
    result: Option<Result<Vec<String>, String>>,
}

struct OfficialIndex {
    url: reqwest::Url,
    catalog: catalog::Catalog,
}

impl OfficialIndex {
    fn is_update(&self, record: &Record, entry: &catalog::Entry) -> bool {
        !record.development
            && record.source.as_deref() == Some(self.url.as_str())
            && record.manifest.id == entry.id
            && newer_resource_version(&entry.version, &record.manifest.version)
    }
}

struct Preview {
    archive: Archive,
    bytes: Vec<u8>,
    source: Option<String>,
}

impl Shell {
    pub(crate) fn refresh_plugin_registrations(&mut self, cx: &mut Context<Self>) {
        self.read_plugin_registrations(false, cx);
    }

    pub(super) fn refresh_plugin_page(&mut self, cx: &mut Context<Self>) {
        if self.resource_settings.plugins.pending.is_some() {
            return;
        }
        if self.resource_settings.plugins.official {
            self.read_official_plugins(cx);
        } else {
            self.read_plugin_registrations(true, cx);
            self.read_official_plugins(cx);
        }
    }

    pub(super) fn read_plugin_updates(&mut self, cx: &mut Context<Self>) {
        if self.resource_settings.plugins.index.is_none()
            && !self.desktop_plugins.archives.records().is_empty()
        {
            self.read_official_plugins(cx);
        }
    }

    fn read_plugin_registrations(&mut self, manual: bool, cx: &mut Context<Self>) {
        let background = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let (archives, preferences, legacy) = background
                .spawn(async move {
                    (
                        work_host::plugins::Store::load(),
                        Preferences::load(),
                        manual.then(work_host::plugins::legacy_catalog),
                    )
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let error = archives
                    .as_ref()
                    .err()
                    .or_else(|| preferences.as_ref().err());
                if manual {
                    let page = &mut shell.resource_settings.plugins;
                    page.pending = None;
                    page.notice = error.map(|error| Err(error.clone()));
                }
                if let Ok(store) = archives
                    && (store.revision > shell.desktop_plugins.archives.revision
                        || (manual && store.revision == shell.desktop_plugins.archives.revision))
                    && cx
                        .try_global::<Store>()
                        .is_none_or(|current| current.revision <= store.revision)
                {
                    let store = Store(store);
                    shell.desktop_plugins.set_archives(store.clone());
                    cx.set_global(store);
                }
                if let Ok(preferences) = preferences
                    && preferences.revision() > shell.desktop_plugins.preferences.revision()
                    && cx
                        .try_global::<DevicePreferences>()
                        .is_none_or(|current| current.0.revision() < preferences.revision())
                {
                    cx.set_global(DevicePreferences(preferences));
                }
                if let Some(legacy) = legacy {
                    shell.desktop_plugins.set_legacy(legacy);
                }
                cx.notify();
            });
        });
        if manual {
            self.resource_settings.plugins.pending = Some(task);
            cx.notify();
        } else {
            task.detach();
        }
    }

    pub(super) fn select_plugin_source(&mut self, official: bool, cx: &mut Context<Self>) {
        let page = &mut self.resource_settings.plugins;
        if page.pending.is_some() || page.official == official {
            return;
        }
        page.official = official;
        page.preview = None;
        page.notice = None;
        if official && page.index.is_none() {
            self.read_official_plugins(cx);
        }
        cx.notify();
    }

    fn read_official_plugins(&mut self, cx: &mut Context<Self>) {
        let network = self.download_network().clone();
        let page = &mut self.resource_settings.plugins;
        if page.index_read.is_some() {
            return;
        }
        let background = cx.background_executor().clone();
        page.index_read = Some(cx.spawn(async move |this, cx| {
            let index = background
                .spawn(async move {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| error.to_string())?;
                    runtime.block_on(async {
                        let client = catalog::http_with_network(&network)?;
                        let (url, catalog) = catalog::desktop_index(&client).await?;
                        Ok(Arc::new(OfficialIndex { url, catalog }))
                    })
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let page = &mut shell.resource_settings.plugins;
                page.index_read = None;
                page.index = Some(index);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn watch_plugin_development_archive(&self, cx: &mut Context<Self>) {
        let Some(path) = std::env::var_os("RPI_WORK_PLUGIN_DEV_ARCHIVE").map(PathBuf::from) else {
            return;
        };
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let mut previous = None;
            loop {
                let path = path.clone();
                let last = previous;
                let update = background
                    .spawn(async move {
                        let stamp = std::fs::metadata(&path)
                            .and_then(|meta| Ok((meta.modified()?, meta.len())))
                            .ok();
                        if last == Some(stamp) {
                            return None;
                        }
                        Some((
                            stamp,
                            work_host::plugins::Store::reload_development_archive(
                                &path,
                                HOST_VERSION,
                            ),
                        ))
                    })
                    .await;
                if let Some((stamp, result)) = update {
                    previous = Some(stamp);
                    let observed = this.update(cx, |shell, cx| {
                        shell.resource_settings.plugins.development_status =
                            Some(result.map(|store| {
                                if cx
                                    .try_global::<Store>()
                                    .is_none_or(|current| current.revision < store.revision)
                                {
                                    cx.set_global(Store(store));
                                }
                            }));
                        cx.notify();
                    });
                    if observed.is_err() {
                        break;
                    }
                } else if this.upgrade().is_none() {
                    break;
                }
                background.timer(Duration::from_secs(1)).await;
            }
        })
        .detach();
    }

    pub(super) fn plugin_page(&self, cx: &mut Context<Self>) -> Div {
        let page = &self.resource_settings.plugins;
        let busy = page.pending.is_some();
        let palette = self.palette;
        div().flex().flex_col().gap_3()
            .when(!page.official, |body| body.child(self.text(self.tr("插件界面在此设备的工作台可用。内带资源安装到本机 rpi 的全局目录。", "Plugin UI is available on this device. Bundled resources are installed globally in the local rpi node."), 13.0, palette.muted)))
            .child(div().flex().items_center().gap_3()
                .when(!page.official, |row| row.child(self.plugin_button("import-plugin-tar", self.tr("导入插件 TAR", "Import Plugin TAR"), !busy)
                    .on_click(cx.listener(|shell, _, _, cx| shell.pick_plugin(cx)))))
                .when(busy, |row| row.child(self.text(self.tr("正在处理…", "Working…"), 13.0, palette.muted))))
            .when_some(page.preview.as_deref(), |body, preview| body.child(self.plugin_preview(&preview.archive, cx)))
            .when(!page.official && page.preview.is_none(), |body| {
                body.children(self.plugin_install_status(|installation| installation.preview.source.is_none(), false))
            })
            .when_some(page.notice.as_ref(), |body, notice| match notice {
                Ok(lines) => body.children(lines.iter().map(|line| self.text(line.clone(), 13.0, palette.muted))),
                Err(error) => body.child(self.text(error.clone(), 13.0, palette.danger)),
            })
            .when(page.official && page.preview.is_none(), |body| {
                body.child(self.official_plugin_list(cx))
            })
            .when(!page.official, |body| body.child(self.installed_plugin_list(cx)))
    }

    fn installed_plugin_list(&self, cx: &mut Context<Self>) -> Div {
        let page = &self.resource_settings.plugins;
        let catalog = &self.desktop_plugins;
        let busy = page.pending.is_some();
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(page.development_status.as_ref().map(|status| match status {
                Ok(()) => self.text(
                    self.tr(
                        "开发归档热重载已开启。",
                        "Development archive reload is active.",
                    ),
                    13.0,
                    palette.muted,
                ),
                Err(error) => self.text(error.clone(), 13.0, palette.danger),
            }))
            .children(
                catalog
                    .problems()
                    .map(|error| self.text(error.clone(), 13.0, palette.danger)),
            )
            .children(
                self.plugin_preference_error()
                    .map(|error| self.text(error.to_owned(), 13.0, palette.danger)),
            )
            .when(
                catalog.archives.records().is_empty() && catalog.legacy().is_empty(),
                |body| {
                    body.child(self.text(
                        self.tr("尚未安装插件。", "No plugins installed."),
                        13.0,
                        palette.muted,
                    ))
                },
            )
            .children(catalog.archives.records().iter().map(|record| {
                let manifest = &record.manifest;
                let compatible = manifest.validate(HOST_VERSION).is_ok();
                let id = manifest.id.clone();
                let enabled = record.enabled;
                let label = if !compatible {
                    self.tr(
                        "与此工作台版本不兼容",
                        "Incompatible with this Work version",
                    )
                } else if enabled {
                    self.tr("已启用", "Enabled")
                } else {
                    self.tr("已停用", "Disabled")
                };
                let update = page
                    .index
                    .as_ref()
                    .and_then(|index| index.as_ref().ok())
                    .and_then(|index| {
                        index
                            .catalog
                            .plugins
                            .iter()
                            .enumerate()
                            .find(|(_, entry)| index.is_update(record, entry))
                    });
                let uninstall = {
                    let record = record.clone();
                    self.plugin_button(
                        gpui::SharedString::from(format!("plugin-remove-{}", id)),
                        self.tr("卸载", "Uninstall"),
                        !busy,
                    )
                    .flex_none()
                    .when(!busy, |button| {
                        button.on_click(cx.listener(move |shell, _, window, cx| {
                            shell.confirm_plugin_uninstall(record.clone(), window, cx);
                        }))
                    })
                };
                self.plugin_card(manifest, Some(uninstall))
                    .child(self.text(label, 13.0, palette.muted))
                    .when_some(update, |card, (position, entry)| {
                        card.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(self.text(
                                    format!(
                                        "{} v{}",
                                        self.tr("可更新至", "Update available"),
                                        entry.version
                                    ),
                                    13.0,
                                    palette.info,
                                ))
                                .child(
                                    self.catalog_action_button(
                                        ("update-installed-plugin", position),
                                        self.tr("更新", "Update"),
                                        "arrow-up",
                                        !busy,
                                    )
                                    .when(!busy, |button| {
                                        button.on_click(cx.listener(move |shell, _, _, cx| {
                                            shell.preview_official_plugin(position, cx)
                                        }))
                                    }),
                                ),
                        )
                    })
                    .when(record.development, |card| {
                        card.child(self.text(
                            self.tr("开发归档", "Development archive"),
                            12.0,
                            palette.muted,
                        ))
                    })
                    .when(enabled && compatible, |card| {
                        let onboarding = manifest.onboarding.as_ref().filter(|_| {
                            !catalog.preferences.is_hidden(&manifest.id, "@onboarding")
                        });
                        card.when_some(onboarding, |card, onboarding| {
                            let id = manifest.id.clone();
                            let target = onboarding.settings.clone();
                            let dismiss_id = id.clone();
                            card.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .p_3()
                                    .bg(palette.subtle)
                                    .child(self.text(onboarding.text.clone(), 13.0, palette.text))
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .child(
                                                self.plugin_button(
                                                    gpui::SharedString::from(format!(
                                                        "setup-plugin-{id}"
                                                    )),
                                                    self.tr("配置插件", "Configure Plugin"),
                                                    !busy,
                                                )
                                                .on_click(cx.listener(
                                                    move |shell, _, window, cx| {
                                                        if let Some(surface) = shell
                                                            .resolve_plugin_target(
                                                                id.clone(),
                                                                target.clone(),
                                                                UiSlot::SettingsSections,
                                                            )
                                                        {
                                                            shell.open_plugin_settings(
                                                                surface, window, cx,
                                                            );
                                                        }
                                                    },
                                                )),
                                            )
                                            .child(
                                                self.plugin_button(
                                                    gpui::SharedString::from(format!(
                                                        "dismiss-plugin-{dismiss_id}"
                                                    )),
                                                    self.tr("关闭引导", "Dismiss Setup"),
                                                    !busy,
                                                )
                                                .on_click(cx.listener(move |shell, _, _, cx| {
                                                    let id = dismiss_id.clone();
                                                    shell.save_plugin_preference(
                                                        move || {
                                                            Preferences::set_hidden(
                                                                &id,
                                                                "@onboarding",
                                                                true,
                                                            )
                                                        },
                                                        cx,
                                                    );
                                                })),
                                            ),
                                    ),
                            )
                        })
                    })
                    .children(record.inspector_grants.iter().map(|grant| {
                        let label = self.tr("面板授权", "Panel grant");
                        self.text(format!("{label} · {grant}"), 12.0, palette.muted)
                    }))
                    .when(enabled && compatible, |card| {
                        card.children(manifest.contributions.iter().filter_map(|item| {
                            let Contribution::SettingsPanel { title, fields, .. } = item else {
                                return None;
                            };
                            Some(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .p_3()
                                    .bg(palette.subtle)
                                    .rounded(px(6.0))
                                    .child(self.text(title.clone(), 14.0, palette.text))
                                    .children(fields.iter().map(|field| {
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(self.text(
                                                field.label.clone(),
                                                12.0,
                                                palette.muted,
                                            ))
                                            .child(self.text(
                                                field.text.clone(),
                                                13.0,
                                                palette.text,
                                            ))
                                    })),
                            )
                        }))
                    })
                    .when(enabled && compatible, |card| {
                        card.children(manifest.contributions.iter().filter_map(|item| {
                            let Contribution::Ui {
                                id, title, order, ..
                            } = item
                            else {
                                return None;
                            };
                            Some(self.plugin_contribution_controls(
                                &manifest.id,
                                id,
                                title,
                                *order,
                                cx,
                            ))
                        }))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child({
                                let record = record.clone();
                                self.plugin_button(
                                    gpui::SharedString::from(format!(
                                        "plugin-export-{}",
                                        manifest.id
                                    )),
                                    self.tr("导出 TAR", "Export TAR"),
                                    !busy,
                                )
                                .on_click(cx.listener(
                                    move |shell, _, _, cx| shell.export_plugin(record.clone(), cx),
                                ))
                            })
                            .when(!record.inspector_grants.is_empty(), |row| {
                                let record = record.clone();
                                row.child(
                                    self.plugin_button(
                                        gpui::SharedString::from(format!(
                                            "plugin-revoke-{}",
                                            manifest.id
                                        )),
                                        self.tr("撤销面板授权", "Revoke Panel Grants"),
                                        !busy,
                                    )
                                    .on_click(cx.listener(
                                        move |shell, _, _, cx| {
                                            shell.revoke_plugin_panel_grants(record.clone(), cx)
                                        },
                                    )),
                                )
                            })
                            .child(
                                self.plugin_button(
                                    gpui::SharedString::from(format!(
                                        "plugin-toggle-{}",
                                        manifest.id
                                    )),
                                    if enabled {
                                        self.tr("停用", "Disable")
                                    } else {
                                        self.tr("启用", "Enable")
                                    },
                                    !busy && (enabled || compatible),
                                )
                                .on_click(cx.listener(
                                    move |shell, _, _, cx| {
                                        shell.set_plugin_enabled(id.clone(), !enabled, cx)
                                    },
                                )),
                            ),
                    )
            }))
            .children(catalog.legacy().iter().map(|plugin| {
                div()
                    .p_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(palette.line)
                    .child(self.text(plugin.name.clone(), 14.0, palette.text))
                    .child(self.text(
                        format!(
                            "{} · {}",
                            plugin.id,
                            self.tr("本机旧版清单", "Local legacy manifest")
                        ),
                        12.0,
                        palette.muted,
                    ))
            }))
    }

    fn official_plugin_list(&self, cx: &mut Context<Self>) -> Div {
        let page = &self.resource_settings.plugins;
        let palette = self.palette;
        let body = div().flex().flex_col().gap_3();
        let Some(result) = &page.index else {
            return body;
        };
        let index = match result {
            Ok(index) => index,
            Err(error) => return body.child(self.text(error.clone(), 13.0, palette.danger)),
        };
        body.when(index.catalog.plugins.is_empty(), |body| {
            body.child(self.text(
                self.tr("暂无官方插件。", "No official plugins available."),
                13.0,
                palette.muted,
            ))
        })
        .children(
            index
                .catalog
                .plugins
                .iter()
                .enumerate()
                .map(|(position, entry)| {
                    let installed = self
                        .desktop_plugins
                        .archives
                        .records()
                        .iter()
                        .find(|record| record.manifest.id == entry.id);
                    let exact = installed.is_some_and(|record| record.sha256 == entry.sha256);
                    let update = installed.is_some_and(|record| index.is_update(record, entry));
                    let operation = page
                        .installation
                        .as_ref()
                        .filter(|operation| operation.preview.archive.sha256() == entry.sha256);
                    let progress = operation.map(|operation| {
                        let feedback = match &operation.result {
                            None => InstallFeedback::Working,
                            Some(Ok(_)) => InstallFeedback::Success,
                            Some(Err(_)) => InstallFeedback::Failed,
                        };
                        self.catalog_progress_button(
                            ("official-plugin-progress", position),
                            feedback,
                            operation.registering,
                        )
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.preview_official_plugin(position, cx)
                        }))
                    });
                    let action = (!exact && operation.is_none()).then(|| {
                        let can_open = page.pending.is_none();
                        self.catalog_action_button(
                            ("preview-official-plugin", position),
                            if update {
                                self.tr("更新", "Update")
                            } else {
                                self.tr("安装", "Install")
                            },
                            if update { "arrow-up" } else { "plus" },
                            can_open,
                        )
                        .when(can_open, |button| {
                            button.on_click(cx.listener(move |shell, _, _, cx| {
                                shell.preview_official_plugin(position, cx);
                            }))
                        })
                    });
                    self.catalog_card(
                        &entry.id,
                        &entry.version,
                        installed.map(|record| record.manifest.version.as_str()),
                        progress.or(action).map(IntoElement::into_any_element),
                    )
                }),
        )
    }

    fn preview_official_plugin(&mut self, position: usize, cx: &mut Context<Self>) {
        let network = self.download_network().clone();
        let page = &mut self.resource_settings.plugins;
        let Some(Ok(index)) = &page.index else { return };
        let Some(entry) = index.catalog.plugins.get(position) else {
            return;
        };
        let offset = self.resource_settings.scroll.offset();
        if let Some(operation) = &page.installation
            && operation.preview.archive.sha256() == entry.sha256
        {
            page.preview = Some(operation.preview.clone());
            page.official_list_offset = offset;
            self.resource_settings
                .scroll
                .set_offset(point(px(0.0), px(0.0)));
            cx.notify();
            return;
        }
        if page.pending.is_some() {
            return;
        }
        let index = index.clone();
        page.preview = None;
        page.notice = None;
        let background = cx.background_executor().clone();
        page.pending = Some(cx.spawn(async move |this, cx| {
            let result = background
                .spawn(async move {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| error.to_string())?;
                    runtime.block_on(async {
                        let entry = index
                            .catalog
                            .plugins
                            .get(position)
                            .ok_or("Plugin entry is unavailable")?;
                        let (archive, bytes) = index
                            .catalog
                            .desktop_archive(
                                &catalog::http_with_network(&network)?,
                                &index.url,
                                entry,
                                HOST_VERSION,
                                &network,
                            )
                            .await?;
                        Ok(Arc::new(Preview {
                            archive,
                            bytes,
                            source: Some(index.url.to_string()),
                        }))
                    })
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let page = &mut shell.resource_settings.plugins;
                page.pending = None;
                match result {
                    Ok(preview) => {
                        page.preview = Some(preview);
                        page.official_list_offset = offset;
                        shell
                            .resource_settings
                            .scroll
                            .set_offset(point(px(0.0), px(0.0)));
                    }
                    Err(error) => page.notice = Some(Err(error)),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn plugin_contribution_controls(
        &self,
        plugin: &str,
        contribution: &str,
        title: &str,
        default_order: i32,
        cx: &Context<Self>,
    ) -> Div {
        let prefs = &self.desktop_plugins.preferences;
        let hidden = prefs.is_hidden(plugin, contribution);
        let order = prefs.order(plugin, contribution).unwrap_or(default_order);
        let visibility_id =
            gpui::SharedString::from(format!("plugin-visibility/{plugin}/{contribution}"));
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(self.text(title.to_owned(), 13.0, self.palette.text))
            .child(
                self.plugin_button(
                    visibility_id,
                    if hidden {
                        self.tr("显示", "Show")
                    } else {
                        self.tr("隐藏", "Hide")
                    },
                    true,
                )
                .on_click(cx.listener({
                    let (plugin, contribution) = (plugin.to_owned(), contribution.to_owned());
                    move |shell, _, _, cx| {
                        let (plugin, contribution) = (plugin.clone(), contribution.clone());
                        shell.save_plugin_preference(
                            move || Preferences::set_hidden(&plugin, &contribution, !hidden),
                            cx,
                        );
                    }
                })),
            )
            .child(self.text(
                format!("{} {order}", self.tr("排序", "Order")),
                12.0,
                self.palette.muted,
            ))
            .children(
                [(-1_i32, "−"), (1_i32, "+")]
                    .into_iter()
                    .map(|(delta, label)| {
                        let (plugin, contribution) = (plugin.to_owned(), contribution.to_owned());
                        let id = gpui::SharedString::from(format!(
                            "plugin-order/{plugin}/{contribution}/{delta}"
                        ));
                        let title = if delta < 0 {
                            self.tr("减少排序值", "Decrease order")
                        } else {
                            self.tr("增加排序值", "Increase order")
                        };
                        self.navigation_tooltip(self.plugin_button(id, label, true), title)
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                let (plugin, contribution) = (plugin.clone(), contribution.clone());
                                shell.save_plugin_preference(
                                    move || {
                                        Preferences::set_order(
                                            &plugin,
                                            &contribution,
                                            Some(order.saturating_add(delta)),
                                        )
                                    },
                                    cx,
                                );
                            }))
                    }),
            )
    }

    fn plugin_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &str,
        enabled: bool,
    ) -> Stateful<Div> {
        self.button(id, label)
            .when(enabled, |button| button.tab_index(0))
            .when(!enabled, |button| button.opacity(0.55))
    }

    fn plugin_card(&self, manifest: &Manifest, uninstall: Option<Stateful<Div>>) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.line)
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .child(self.text(manifest.name.clone(), 15.0, palette.text))
                            .child(self.text(
                                format!("{} · {}", manifest.id, manifest.version),
                                12.0,
                                palette.muted,
                            )),
                    )
                    .children(uninstall),
            )
            .children(manifest.resources.iter().map(|resource| {
                let origin = match &resource.source {
                    Source::Global { .. } => self.tr("复用全局", "Reuse global"),
                    _ => self.tr("安装到本机全局", "Install globally on this device"),
                };
                self.text(
                    format!(
                        "{} {} {} · {origin}",
                        kind_name(resource.kind),
                        resource.name,
                        resource.version
                    ),
                    13.0,
                    palette.muted,
                )
            }))
            .children(manifest.dependencies.iter().map(|dependency| {
                let required = self.tr("依赖", "Requires");
                let kind = kind_name(dependency.kind);
                let label = format!(
                    "{required} {kind} {} · {}",
                    dependency.name, dependency.version
                );
                let label = match &dependency.sha256 {
                    Some(digest) => format!("{label} · SHA-256 {digest}"),
                    None => label,
                };
                self.text(label, 13.0, palette.muted)
            }))
            .children(manifest.contributions.iter().map(|item| {
                let title = match item {
                    Contribution::PromptTemplate { command, label, .. } => {
                        format!("/{command} · {label}")
                    }
                    Contribution::SettingsPanel { title, .. } | Contribution::Ui { title, .. } => {
                        title.clone()
                    }
                };
                self.text(title, 13.0, palette.muted)
            }))
    }

    pub(super) fn plugin_install_pending(&self) -> bool {
        self.resource_settings
            .plugins
            .installation
            .as_ref()
            .is_some_and(|operation| operation.result.is_none())
    }

    pub(super) fn dismiss_plugin_preview(&mut self, cx: &mut Context<Self>) -> bool {
        let page = &mut self.resource_settings.plugins;
        if self.resource_tab != Some(super::ResourceTab::Plugins) || page.preview.take().is_none() {
            return false;
        }
        if page.official {
            self.resource_settings
                .scroll
                .set_offset(page.official_list_offset);
        }
        cx.notify();
        true
    }

    fn plugin_install_status(
        &self,
        matches: impl FnOnce(&Installation) -> bool,
        detail: bool,
    ) -> Option<Div> {
        let operation = self.resource_settings.plugins.installation.as_ref()?;
        if !matches(operation) {
            return None;
        }
        let (message, feedback) = match &operation.result {
            None if operation.registering => (
                self.tr("正在保存插件注册", "Registering the plugin")
                    .to_owned(),
                InstallFeedback::Working,
            ),
            None => (
                self.tr("正在安装插件资源", "Installing plugin resources")
                    .to_owned(),
                InstallFeedback::Working,
            ),
            Some(Ok(_)) => (
                self.tr("插件已安装", "Plugin installed").to_owned(),
                InstallFeedback::Success,
            ),
            Some(Err(error)) => (
                format!("{} · {error}", self.tr("安装失败", "Installation failed")),
                InstallFeedback::Failed,
            ),
        };
        Some(
            self.resource_install_progress(
                "plugin-install-status",
                message,
                feedback,
                operation.registering,
            )
            .when(detail, |body| {
                body.children(
                    operation
                        .result
                        .as_ref()
                        .and_then(|result| result.as_ref().ok())
                        .into_iter()
                        .flatten()
                        .map(|line| self.text(line.clone(), 13.0, self.palette.muted)),
                )
            }),
        )
    }

    fn plugin_preview(&self, archive: &Archive, cx: &mut Context<Self>) -> Div {
        let manifest = archive.manifest();
        let page = &self.resource_settings.plugins;
        let installed = page.installation.as_ref().is_some_and(|operation| {
            operation.preview.archive.sha256() == archive.sha256()
                && operation.result.as_ref().is_some_and(Result::is_ok)
        });
        let can_install =
            page.pending.is_none() && !installed && !self.resource_install_in_progress();
        let available = !manifest.needs_local_resources() || work_host::client().is_some();
        let native_code = manifest
            .resources
            .iter()
            .any(|resource| resource.kind == NativeKind::Extension)
            || manifest
                .dependencies
                .iter()
                .any(|dependency| dependency.kind == NativeKind::Extension);
        let update = self
            .desktop_plugins
            .archives
            .records()
            .iter()
            .any(|record| {
                record.manifest.id == manifest.id
                    && newer_resource_version(&manifest.version, &record.manifest.version)
            });
        let grants = archive
            .inspector_bundle()
            .is_some_and(|panel| !panel.actions().is_empty());
        let confirm = match (update, grants) {
            (true, true) => self.tr("信任、授权并更新", "Trust, Grant and Update"),
            (true, false) => self.tr("信任并更新", "Trust and Update"),
            (false, true) => self.tr("信任、授权并安装", "Trust, Grant and Install"),
            (false, false) => self.tr("信任并安装", "Trust and Install"),
        };
        let back = if self.resource_settings.plugins.official {
            self.tr("返回官方", "Back to Official")
        } else {
            self.tr("取消", "Cancel")
        };
        self.plugin_card(manifest, None)
            .child(self.text(format!("SHA-256 {}", archive.sha256()), 12.0, self.palette.muted))
            .when_some(archive.inspector_bundle(), |card, panel| {
                if panel.actions().is_empty() {
                    return card.child(self.text(self.tr("含只读富面板，使用桌面原生排版。", "Includes a read-only rich panel rendered by the desktop."), 13.0, self.palette.muted));
                }
                card.child(self.text(self.tr(
                    "安装即授权此归档在打开面板时调用以下能力。节点能力使用当前面板所属节点的连接权限。",
                    "Installing grants this archive access to the capabilities below while its panel is open. Node capabilities use the panel's current node connection.",
                ), 13.0, self.palette.danger))
                    .children(panel.actions().iter().map(|(id, action)| {
                        let local = if action.local_only { self.tr(" · 仅本机节点", " · Local node only") } else { "" };
                        self.text(format!("{id} → {}{local}", action.capability), 13.0, self.palette.text)
                    }))
            })
            .when(native_code, |card| card.child(self.text(self.tr("此插件包含或依赖原生扩展。扩展在 rpi 加载时可使用 rpi 进程的权限。请确认来源可信。", "This plugin contains or depends on native extensions. When loaded, they run with the rpi process's privileges. Verify the source before trusting it."), 13.0, self.palette.danger)))
            .when(!available, |card| card.child(self.text(self.tr("需要已启动的本机 rpi 节点才能安装或核验全局资源。", "Start the local rpi node to install or verify global resources."), 13.0, self.palette.danger)))
            .children(self.plugin_install_status(|operation| operation.preview.archive.sha256() == archive.sha256(), true))
            .child(self.resource_form_actions()
                .child(self.dialog_button("cancel-plugin-preview", back, true, false)
                    .h(px(44.0))
                    .px_4()
                    .text_sm()
                    .tab_index(0)
                    .on_click(cx.listener(|shell, _, _, cx| { shell.dismiss_plugin_preview(cx); })))
                .child(self.resource_confirm_button("confirm-plugin-tar", confirm, can_install && available)
                    .when(can_install && available, |button| button.on_click(cx.listener(|shell, _, _, cx| shell.install_plugin(cx))))))
    }

    fn pick_plugin(&mut self, cx: &mut Context<Self>) {
        let page = &mut self.resource_settings.plugins;
        if page.pending.is_some() {
            return;
        }
        page.notice = None;
        page.preview = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.tr("选择插件 TAR", "Choose Plugin TAR").into()),
        });
        let background = cx.background_executor().clone();
        self.resource_settings.plugins.pending = Some(cx.spawn(async move |this, cx| {
            let result = async {
                let selection = picker
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?;
                let Some(path) = selection.and_then(|mut paths| paths.pop()) else {
                    return Ok(None);
                };
                background
                    .spawn(async move {
                        Archive::read(&path, HOST_VERSION).map(|(archive, bytes)| {
                            Some(Arc::new(Preview {
                                archive,
                                bytes,
                                source: None,
                            }))
                        })
                    })
                    .await
            }
            .await;
            let _ = this.update(cx, |shell, cx| {
                let page = &mut shell.resource_settings.plugins;
                page.pending = None;
                match result {
                    Ok(archive) => page.preview = archive,
                    Err(error) => page.notice = Some(Err(error)),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn export_plugin(&mut self, record: Record, cx: &mut Context<Self>) {
        let page = &mut self.resource_settings.plugins;
        if page.pending.is_some() {
            return;
        }
        page.notice = None;
        let filename = format!("{}-{}.tar", record.manifest.id, record.manifest.version);
        let directory = std::env::current_dir().unwrap_or_default();
        let picker = cx.prompt_for_new_path(&directory, Some(&filename));
        let pick_error = self.tr(
            "无法选择插件保存位置。",
            "Could not choose a location for the plugin.",
        );
        let missing = self.tr(
            "找不到原始归档。请重新导入原始 TAR 后再导出。",
            "The original archive is unavailable. Import the original TAR again to enable export.",
        );
        let exists = self.tr(
            "文件已存在，请选择新的文件名。",
            "The file already exists. Choose a new filename.",
        );
        let success = self.tr("插件 TAR 已导出。", "Plugin TAR exported.");
        let background = cx.background_executor().clone();
        self.resource_settings.plugins.pending = Some(cx.spawn(async move |this, cx| {
            let notice =
                match picker.await {
                    Ok(Ok(Some(path))) => Some(
                        match background
                            .spawn(async move {
                                work_host::plugins::Store::export_archive(&record, &path)
                            })
                            .await
                        {
                            Ok(()) => Ok(vec![success.to_owned()]),
                            Err(ExportError::MissingArchive) => Err(missing.to_owned()),
                            Err(ExportError::DestinationExists) => Err(exists.to_owned()),
                            Err(ExportError::Failed(error)) => Err(error),
                        },
                    ),
                    Ok(Ok(None)) => None,
                    _ => Some(Err(pick_error.to_owned())),
                };
            let _ = this.update(cx, |shell, cx| {
                let page = &mut shell.resource_settings.plugins;
                page.pending = None;
                page.notice = notice;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn install_plugin(&mut self, cx: &mut Context<Self>) {
        let page = &self.resource_settings.plugins;
        let Some(preview) = page.preview.clone().filter(|_| page.pending.is_none()) else {
            return;
        };
        let client = if preview.archive.manifest().needs_local_resources() {
            let Some(client) = work_host::client() else {
                return;
            };
            Some(client)
        } else {
            None
        };
        if self.resource_install_in_progress() {
            return;
        }
        let installed_resource = self.tr("已安装", "Installed");
        let reused_resource = self.tr("已复用", "Reused");
        let (registering, phase) = tokio::sync::oneshot::channel();
        self.run_plugin_write(Some((preview.clone(), phase)), cx, move || {
            let grants = preview.archive.inspector_bundle().into_iter()
                .flat_map(|bundle| bundle.actions().values())
                .map(|action| action.capability.clone())
                .collect();
            let pending = work_host::plugins::Store::install_with_inspector_grants(
                &preview.archive, preview.source.clone(), None, grants,
            )?;
            let mut notice = Vec::new();
            if let Some(client) = client {
                notice.extend(Node::install_plugin_resources(client, preview.bytes.clone(), HOST_VERSION)?.into_iter().map(|resource| {
                    let kind = kind_name(resource.kind);
                    let action = if resource.reused { reused_resource } else { installed_resource };
                    format!("{kind} {} · {action} · SHA-256 {}", resource.name, resource.sha256)
                }));
            }
            let _ = registering.send(());
            let store = pending.commit_with_archive(&preview.bytes).map_err(|error| format!("Could not save the workbench registration: {error}. Import the same archive to retry."))?;
            Ok((Store(store), notice))
        });
    }

    fn revoke_plugin_panel_grants(
        &mut self,
        record: work_host::plugins::Record,
        cx: &mut Context<Self>,
    ) {
        if self.resource_settings.plugins.pending.is_some() {
            return;
        }
        let notice = self.tr(
            "已撤销面板授权。重新导入归档可再次授权。",
            "Panel grants revoked. Import the archive to grant access again.",
        );
        self.run_plugin_write(None, cx, move || {
            work_host::plugins::Store::revoke_inspector_grants(&record)
                .map(|store| (Store(store), vec![notice.to_owned()]))
        });
    }

    fn set_plugin_enabled(&mut self, id: String, enabled: bool, cx: &mut Context<Self>) {
        if self.resource_settings.plugins.pending.is_some() {
            return;
        }
        let message = if enabled {
            self.tr("已启用工作台插件。", "Workbench plugin enabled.")
        } else {
            self.tr("已停用工作台插件。", "Workbench plugin disabled.")
        };
        self.run_plugin_write(None, cx, move || {
            work_host::plugins::Store::change(&id, Some(enabled), HOST_VERSION)
                .map(|store| (Store(store), vec![message.to_owned()]))
        });
    }

    fn confirm_plugin_uninstall(
        &mut self,
        record: Record,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.resource_settings.plugins.pending.is_some() {
            return;
        }
        let title = format!(
            "{} {}?",
            self.tr("卸载工作台插件", "Uninstall workbench plugin"),
            record.manifest.name,
        );
        let detail = self.tr(
            "此操作会卸载本机工作台插件。随插件安装的全局扩展、技能和 Package 可在资源目录中单独卸载。",
            "This uninstalls the local workbench plugin. You can uninstall its global extensions, skills, and packages individually in the resource catalog.",
        );
        let answer = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(detail),
            &[
                PromptButton::ok(self.tr("卸载", "Uninstall")),
                PromptButton::cancel(self.tr("取消", "Cancel")),
            ],
            cx,
        );
        let message = self.tr("已卸载工作台插件。", "Workbench plugin uninstalled.");
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update(cx, |shell, cx| {
                if shell.resource_settings.plugins.pending.is_none() {
                    shell.run_plugin_write(None, cx, move || {
                        work_host::plugins::Store::uninstall(&record)
                            .map(|store| (Store(store), vec![message.to_owned()]))
                    });
                }
            });
        })
        .detach();
    }

    fn run_plugin_write(
        &mut self,
        installation: Option<(Arc<Preview>, tokio::sync::oneshot::Receiver<()>)>,
        cx: &mut Context<Self>,
        action: impl FnOnce() -> Result<(Store, Vec<String>), String> + Send + 'static,
    ) {
        let background = cx.background_executor().clone();
        let page = &mut self.resource_settings.plugins;
        page.notice = None;
        let phase = installation.map(|(preview, phase)| {
            page.installation = Some(Installation {
                preview,
                registering: false,
                result: None,
            });
            phase
        });
        let install = phase.is_some();
        page.pending = Some(cx.spawn(async move |this, cx| {
            let write = background.spawn(async move { action() });
            if let Some(phase) = phase
                && phase.await.is_ok()
            {
                let _ = this.update(cx, |shell, cx| {
                    if let Some(operation) = &mut shell.resource_settings.plugins.installation {
                        operation.registering = true;
                        cx.notify();
                    }
                });
            }
            let result = write.await;
            let _ = this.update(cx, |shell, cx| {
                let page = &mut shell.resource_settings.plugins;
                page.pending = None;
                if install && let Some(operation) = &mut page.installation {
                    operation.result = Some(
                        result
                            .as_ref()
                            .map(|(_, notice)| notice.clone())
                            .map_err(Clone::clone),
                    );
                }
                match result {
                    Ok((store, notice)) => {
                        if !install {
                            page.notice = Some(Ok(notice));
                        }
                        if store.revision >= shell.desktop_plugins.archives.revision
                            && cx
                                .try_global::<Store>()
                                .is_none_or(|current| current.revision <= store.revision)
                        {
                            shell.desktop_plugins.set_archives(store.clone());
                            cx.set_global(store);
                        }
                    }
                    Err(error) if !install => page.notice = Some(Err(error)),
                    Err(_) => {}
                }
                if install && shell.node.as_ref().is_some_and(Node::is_local) {
                    shell.resource_settings.pending = None;
                    shell.resource_settings.catalog = None;
                    shell.read_resource_catalog(cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}
