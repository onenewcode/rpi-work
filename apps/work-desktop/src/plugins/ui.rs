//! GPUI outlets and host actions for registered desktop plugins.
mod interactive;
use std::{cell::OnceCell, sync::Arc};

use gpui::{
    AnyElement, ClipboardItem, Context, Div, FocusHandle, SharedString, Task, Window, div,
    prelude::*, px,
};
use serde_json::Value;
use work_host::plugins::Preferences;
use work_plugin_api::{Contribution, UiAction, UiField, UiMetric, UiScope, UiSlot};
use work_viewmodel::{
    conversation::markdown::MarkdownView,
    observability::metrics::{Context as Usage, Metrics},
};

use super::super::{Overlay, Shell, project_files::Tab, static_html};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::shell) struct Key {
    pub plugin: String,
    pub contribution: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Binding {
    node: String,
    project: Option<String>,
    session: Option<String>,
}

#[derive(Clone, Eq, PartialEq)]
pub(in crate::shell) struct Surface {
    key: Key,
    binding: Binding,
}

#[derive(Default)]
pub(in crate::shell) struct State {
    pub inspector: Option<Surface>,
    inspector_document: Option<InspectorDocument>,
    pub settings: Option<Surface>,
    menu: Option<(Binding, String)>,
    usage: OnceCell<(Usage, Metrics)>,
    error: Option<String>,
    saving: bool,
}

struct InspectorDocument {
    surface: Surface,
    revision: u64,
    navigation: u64,
    request: Arc<()>,
    result: Option<Result<Option<Document>, String>>,
    _load: Task<()>,
}

enum Document {
    Static(MarkdownView),
    Interactive(Box<interactive::Panel>),
}

impl State {
    pub(in crate::shell) fn close_inspector(&mut self) {
        self.inspector = None;
        self.inspector_document = None;
    }

    pub(in crate::shell) fn suspend_inspector(&mut self) {
        if let Some(document) = &mut self.inspector_document {
            document.sync_mount(false);
        }
    }

    pub(in crate::shell) fn close_message_menu(&mut self) -> bool {
        self.menu.take().is_some()
    }
}

#[derive(Clone, Copy, Default)]
pub(in crate::shell) struct Input<'a> {
    pub instance: Option<&'a str>,
    pub message: Option<&'a str>,
    pub tool: Option<&'a str>,
}

struct MessageInput {
    row: String,
    text: Option<String>,
}

#[derive(Clone, Default)]
pub(in crate::shell) struct DevicePreferences(pub Preferences);

impl gpui::Global for DevicePreferences {}

pub(super) struct Entry<'a> {
    pub plugin: &'a str,
    pub view: &'a Contribution,
}

impl Entry<'_> {
    fn key(&self) -> Key {
        let Contribution::Ui { id, .. } = self.view else {
            unreachable!("only UI contributions are indexed")
        };
        Key {
            plugin: self.plugin.to_owned(),
            contribution: id.clone(),
        }
    }
}

impl Shell {
    fn plugin_binding(&self, scope: UiScope) -> Option<Binding> {
        if scope == UiScope::Device {
            return Some(Binding {
                node: String::new(),
                project: None,
                session: None,
            });
        }
        let project = self.snapshot.projects.get(self.project?)?.id.clone();
        let session = if scope == UiScope::Session {
            let session = self.snapshot.sessions.get(self.session?)?;
            if session.deleted || session.project_id != project {
                return None;
            }
            Some(session.id.clone())
        } else {
            None
        };
        let node = self
            .snapshot
            .node_id
            .as_ref()
            .unwrap_or(&self.snapshot.node)
            .clone();
        Some(Binding {
            node,
            project: Some(project),
            session,
        })
    }

    fn plugin_surface(&self, surface: &Surface, slot: UiSlot) -> Option<Entry<'_>> {
        let entry = self.desktop_plugins.entry(&surface.key, slot)?;
        let Contribution::Ui { scope, .. } = entry.view else {
            return None;
        };
        (self.plugin_binding(*scope)? == surface.binding).then_some(entry)
    }

    fn plugin_metric(&self, metric: UiMetric) -> Option<String> {
        let (context, metrics) = self.plugin_ui.usage.get_or_init(|| {
            let runtime = self
                .composer_config
                .observed
                .as_ref()
                .map(|state| &state.runtime);
            let (context, metrics, _) = self.composer_usage(runtime);
            (context, metrics)
        });
        match metric {
            UiMetric::InputTokens => metrics.input.map(|value| super::super::tokens(Some(value))),
            UiMetric::OutputTokens => metrics
                .output
                .map(|value| super::super::tokens(Some(value))),
            UiMetric::ContextPercent => context
                .percent
                .map(|value| super::super::percent(Some(value))),
        }
    }

    pub(in crate::shell) fn plugin_items(
        &self,
        slot: UiSlot,
        input: Input<'_>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        self.desktop_plugins
            .entries(slot)
            .filter_map(|entry| {
                let Contribution::Ui {
                    title,
                    scope,
                    text,
                    metric,
                    tool,
                    action,
                    ..
                } = entry.view
                else {
                    return None;
                };
                let binding = self.plugin_binding(*scope)?;
                if tool.as_deref().is_some_and(|name| Some(name) != input.tool)
                    || (matches!(action, Some(UiAction::CopyMessage {}))
                        && input.message.is_none_or(|text| text.trim().is_empty()))
                {
                    return None;
                }
                let key = entry.key();
                let id = SharedString::from(format!(
                    "plugin/{}/{}/{}",
                    key.plugin,
                    key.contribution,
                    input.instance.unwrap_or_default()
                ));
                let value = metric.and_then(|metric| self.plugin_metric(metric));
                if metric.is_some() && value.is_none() && text.is_none() && action.is_none() {
                    return None;
                }
                let clickable = action.is_some() || slot == UiSlot::InspectorTabs;
                let palette = self.palette;
                let title = title.clone();
                let label = match value {
                    Some(value) => format!("{title} · {value}"),
                    None => title,
                };
                let palette_line = palette.line;
                let compact = matches!(
                    slot,
                    UiSlot::SidebarEntries
                        | UiSlot::SidebarFooterActions
                        | UiSlot::ComposerActions
                        | UiSlot::ComposerFooterItems
                        | UiSlot::ConversationMessageActions
                        | UiSlot::InspectorTabs
                        | UiSlot::SettingsMenuItems
                );
                let caption = text
                    .as_ref()
                    .map(|text| self.text(text.clone(), 12.0, palette.muted));
                let content = self.text(label, if compact { 12.0 } else { 14.0 }, palette.text);
                let selected =
                    slot == UiSlot::InspectorTabs
                        && self.plugin_ui.inspector.as_ref().is_some_and(|surface| {
                            surface.key == key && surface.binding == binding
                        });
                let revision = (
                    self.desktop_plugins.archives.revision,
                    self.navigation_revision,
                );
                let row = input
                    .instance
                    .filter(|_| slot == UiSlot::ConversationMessageActions);
                let message = row.map(|row| {
                    let text = matches!(action, Some(UiAction::CopyMessage {}))
                        .then(|| input.message.unwrap_or_default().to_owned());
                    MessageInput {
                        row: row.to_owned(),
                        text,
                    }
                });
                let element = if clickable {
                    self.button_frame(id)
                        .justify_start()
                        .min_w_0()
                        .tab_index(0)
                        .tab_stop(self.plugin_keyboard_enabled(slot))
                        .focus(move |button| button.border_color(palette_line))
                        .when(selected, |button| button.bg(palette.hover))
                        .child(content)
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            let surface = Surface {
                                key: key.clone(),
                                binding: binding.clone(),
                            };
                            shell.invoke_plugin(
                                surface,
                                slot,
                                revision,
                                message.as_ref(),
                                window,
                                cx,
                            );
                        }))
                        .into_any_element()
                } else {
                    content.into_any_element()
                };
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .gap_1()
                        .when(!compact, |card| {
                            card.w_full()
                                .px_3()
                                .py_2()
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(palette.line)
                        })
                        .child(element)
                        .when(!compact, |card| card.children(caption))
                        .into_any_element(),
                )
            })
            .collect()
    }

    pub(in crate::shell) fn plugin_group(
        &self,
        id: &'static str,
        slot: UiSlot,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let items = self.plugin_items(slot, Input::default(), cx);
        if items.is_empty() {
            return None;
        }
        let group = div().id(id).flex().min_w_0().gap_1();
        let group = match slot {
            UiSlot::ComposerActions | UiSlot::ComposerFooterItems => {
                group.items_center().max_w(px(240.0)).overflow_x_scroll()
            }
            UiSlot::HomeCards => group
                .flex_col()
                .w_full()
                .max_w(px(540.0))
                .max_h(px(180.0))
                .overflow_y_scroll(),
            _ => group.flex_col().max_h(px(90.0)).overflow_y_scroll(),
        };
        Some(group.children(items).into_any_element())
    }

    fn plugin_keyboard_enabled(&self, slot: UiSlot) -> bool {
        match slot {
            UiSlot::SettingsMenuItems => self.settings_plugin_open(),
            UiSlot::InspectorTabs => self.project_keyboard_enabled(),
            UiSlot::SidebarEntries | UiSlot::SidebarFooterActions => {
                self.navigation_keyboard_enabled() && self.overlay != Some(Overlay::Inspector)
            }
            _ => self.navigation_keyboard_enabled() && self.overlay.is_none(),
        }
    }

    pub(in crate::shell) fn plugin_message_menu(
        &self,
        id: &str,
        text: &str,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let slot = UiSlot::ConversationMessageActions;
        if !self.desktop_plugins.entries(slot).any(|entry| {
            !matches!(
                entry.view,
                Contribution::Ui {
                    action: Some(UiAction::CopyMessage {}),
                    ..
                }
            ) || !text.trim().is_empty()
        }) {
            return None;
        }
        let binding = self.plugin_binding(UiScope::Session)?;
        let key = (binding, id.to_owned());
        let open = self.plugin_ui.menu.as_ref() == Some(&key);
        let controls = if open {
            self.plugin_items(
                slot,
                Input {
                    instance: Some(id),
                    message: Some(text),
                    tool: None,
                },
                cx,
            )
        } else {
            Vec::new()
        };
        if open && controls.is_empty() {
            return None;
        }
        let button = self
            .button(
                SharedString::from(format!("plugin-message-actions/{id}")),
                self.tr("插件操作", "Plugin Actions"),
            )
            .tab_index(0)
            .tab_stop(self.navigation_keyboard_enabled() && self.overlay.is_none())
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.plugin_ui.menu =
                    (shell.plugin_ui.menu.as_ref() != Some(&key)).then(|| key.clone());
                cx.notify();
            }));
        Some(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap_1()
                .mt_1()
                .child(button)
                .when(open, |menu| {
                    menu.child(div().flex().flex_wrap().gap_1().children(controls))
                })
                .into_any_element(),
        )
    }

    fn invoke_plugin(
        &mut self,
        source: Surface,
        slot: UiSlot,
        revision: (u64, u64),
        message: Option<&MessageInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if (
            self.desktop_plugins.archives.revision,
            self.navigation_revision,
        ) != revision
            || message.is_some_and(|message| {
                !self
                    .plugin_ui
                    .menu
                    .as_ref()
                    .is_some_and(|(binding, active)| {
                        *binding == source.binding && *active == message.row
                    })
            })
        {
            return;
        }
        let Some(entry) = self.plugin_surface(&source, slot) else {
            return;
        };
        let Contribution::Ui { action, .. } = entry.view else {
            return;
        };
        let action = action.clone();
        self.plugin_ui.menu = None;
        if slot == UiSlot::InspectorTabs {
            self.show_plugin_panel(source, window, cx);
            return;
        }
        match action {
            Some(UiAction::OpenPanel { target }) => {
                if let Some(surface) =
                    self.resolve_plugin_target(source.key.plugin, target, UiSlot::InspectorTabs)
                {
                    if self.settings_plugin_open() {
                        self.close_settings(window, cx);
                    }
                    self.show_plugin_panel(surface, window, cx);
                }
            }
            Some(UiAction::OpenSettings { target }) => {
                if let Some(surface) =
                    self.resolve_plugin_target(source.key.plugin, target, UiSlot::SettingsSections)
                {
                    self.open_plugin_settings(surface, window, cx);
                }
            }
            Some(UiAction::InsertDraft { text }) => {
                if !self.append_plugin_draft(&text, cx) {
                    return;
                }
                self.dismiss_drawer(window);
                self.focus_composer(window);
            }
            Some(UiAction::CopyText { text }) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text))
            }
            Some(UiAction::CopyMessage {}) => {
                if let Some(text) = message.and_then(|message| message.text.as_ref()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                }
            }
            None => {}
        }
        cx.notify();
    }

    fn append_plugin_draft(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if self.project.is_none() || self.composer_is_marked() {
            return false;
        }
        let key = self.draft_key();
        let input = &mut self.drafts.entry(key).or_default().input;
        let end = input.text.len();
        let prefix = if end == 0 || input.text.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        input.replace_completion(end..end, &format!("{prefix}{text}"));
        self.persist_drafts(cx.background_executor());
        true
    }

    fn resolve_plugin_target(
        &self,
        plugin: String,
        contribution: String,
        slot: UiSlot,
    ) -> Option<Surface> {
        let key = Key {
            plugin,
            contribution,
        };
        let entry = self.desktop_plugins.entry(&key, slot)?;
        let Contribution::Ui { scope, .. } = entry.view else {
            return None;
        };
        let binding = self.plugin_binding(*scope)?;
        Some(Surface { key, binding })
    }

    fn show_plugin_panel(&mut self, surface: Surface, window: &mut Window, cx: &mut Context<Self>) {
        self.show_project_tab(Tab::Overview, cx);
        self.plugin_ui.inspector = Some(surface);
        self.reveal_inspector(window);
        cx.notify();
    }

    pub(in crate::shell) fn reconcile_plugin_surfaces(&mut self) {
        self.plugin_ui.usage.take();
        if self.plugin_ui.inspector.as_ref().is_some_and(|surface| {
            self.plugin_surface(surface, UiSlot::InspectorTabs)
                .is_none()
        }) {
            self.plugin_ui.close_inspector();
        }
        if self.plugin_ui.settings.as_ref().is_some_and(|surface| {
            self.plugin_surface(surface, UiSlot::SettingsSections)
                .is_none()
        }) {
            self.plugin_ui.settings = None;
        }
        if self.plugin_ui.menu.as_ref().is_some_and(|(binding, _)| {
            self.plugin_binding(UiScope::Session).as_ref() != Some(binding)
                || self
                    .desktop_plugins
                    .entries(UiSlot::ConversationMessageActions)
                    .next()
                    .is_none()
        }) {
            self.plugin_ui.menu = None;
        }
    }

    pub(crate) fn suspend_plugin_inspector(&mut self) {
        self.plugin_ui.suspend_inspector();
    }

    pub(in crate::shell) fn sync_plugin_inspector(
        &mut self,
        visible: bool,
        active: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(document) = &mut self.plugin_ui.inspector_document {
            document.sync_mount(active);
        }
        let target = self
            .plugin_ui
            .inspector
            .as_ref()
            .filter(|_| visible)
            .and_then(|surface| {
                self.plugin_surface(surface, UiSlot::InspectorTabs)?;
                let record = self
                    .desktop_plugins
                    .archives
                    .records()
                    .iter()
                    .find(|record| record.manifest.id == surface.key.plugin)?;
                Some((surface, record))
            });
        let Some((surface, record)) = target else {
            self.plugin_ui.inspector_document = None;
            return;
        };
        let revision = self.desktop_plugins.archives.revision;
        let navigation = self.navigation_revision;
        if self
            .plugin_ui
            .inspector_document
            .as_ref()
            .is_some_and(|document| {
                document.surface == *surface
                    && document.revision == revision
                    && document.navigation == navigation
            })
        {
            return;
        }
        let surface = surface.clone();
        let record = record.clone();
        let contribution = surface.key.contribution.clone();
        let request = Arc::new(());
        let response = Arc::clone(&request);
        let work = cx.background_executor().spawn(async move {
            let Some(bundle) = record.inspector_bundle()? else {
                return Ok(None);
            };
            let Some(html) = bundle.html(&contribution) else {
                return Ok(None);
            };
            if bundle.actions().is_empty() {
                Ok(static_html::present_inspector(html).map(interactive::Loaded::Static))
            } else if cfg!(target_os = "macos") {
                Ok(Some(interactive::Loaded::Interactive {
                    html: html.to_owned(),
                    actions: bundle.actions().clone(),
                    sha256: record.sha256,
                }))
            } else {
                Ok(None)
            }
        });
        let load = cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |shell, cx| {
                if let Some(document) = &mut shell.plugin_ui.inspector_document
                    && Arc::ptr_eq(&document.request, &response)
                {
                    document.result = Some(result.map(|loaded| loaded.map(Document::from)));
                    cx.notify();
                }
            });
        });
        self.plugin_ui.inspector_document = Some(InspectorDocument {
            surface,
            revision,
            navigation,
            request,
            result: None,
            _load: load,
        });
    }

    pub(in crate::shell) fn plugin_inspector(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let surface = self.plugin_ui.inspector.as_ref()?;
        if self.plugin_panel_visible(window)
            && let Some(document) = &self.plugin_ui.inspector_document
            && let Some(Ok(Some(Document::Interactive(panel)))) = &document.result
            && panel.error.is_none()
        {
            return Some(self.interactive_plugin_panel(document, cx));
        }
        self.plugin_page_body(surface, UiSlot::InspectorTabs, cx)
            .map(|view| {
                div()
                    .id("plugin-inspector-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .child(view)
                    .into_any_element()
            })
    }

    fn plugin_inspector_document(
        &self,
        surface: &Surface,
    ) -> Option<&Result<Option<Document>, String>> {
        let document = self.plugin_ui.inspector_document.as_ref()?;
        (document.surface == *surface)
            .then_some(document.result.as_ref())
            .flatten()
    }

    pub(in crate::shell) fn plugin_settings_title(&self) -> Option<String> {
        let entry =
            self.plugin_surface(self.plugin_ui.settings.as_ref()?, UiSlot::SettingsSections)?;
        let Contribution::Ui { title, .. } = entry.view else {
            return None;
        };
        Some(title.clone())
    }

    pub(in crate::shell) fn plugin_settings_matches(
        &self,
        query: &str,
    ) -> impl Iterator<Item = (&str, Surface)> {
        let query = query.to_lowercase();
        self.desktop_plugins
            .entries(UiSlot::SettingsSections)
            .filter_map(move |entry| {
                let Contribution::Ui {
                    title,
                    text,
                    fields,
                    scope,
                    ..
                } = entry.view
                else {
                    return None;
                };
                if !query.is_empty()
                    && !title.to_lowercase().contains(&query)
                    && !text
                        .as_ref()
                        .is_some_and(|text| text.to_lowercase().contains(&query))
                    && !fields.iter().any(|field| match field {
                        UiField::Toggle { label, .. } | UiField::Choice { label, .. } => {
                            label.to_lowercase().contains(&query)
                        }
                    })
                {
                    return None;
                }
                Some((
                    title.as_str(),
                    Surface {
                        key: entry.key(),
                        binding: self.plugin_binding(*scope)?,
                    },
                ))
            })
    }

    pub(in crate::shell) fn plugin_settings_links(
        &self,
        query: &str,
        focus: &[FocusHandle],
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows = if query.is_empty() {
            self.plugin_items(UiSlot::SettingsMenuItems, Input::default(), cx)
        } else {
            Vec::new()
        };
        rows.extend(self.plugin_settings_matches(query).enumerate().map(
            |(index, (title, surface))| {
                let selected = self.plugin_ui.settings.as_ref().is_some_and(|active| {
                    active.key == surface.key && active.binding == surface.binding
                });
                let palette = self.palette;
                let id = SharedString::from(format!(
                    "plugin-settings/{}/{}",
                    surface.key.plugin, surface.key.contribution
                ));
                self.button_frame(id)
                    .justify_start()
                    .tab_index(0)
                    .when_some(focus.get(index), |button, focus| button.track_focus(focus))
                    .hover(move |button| button.bg(palette.hover))
                    .focus(move |button| button.bg(palette.hover))
                    .when(selected, |button| button.bg(palette.hover))
                    .child(self.text(title.to_owned(), 13.0, palette.text))
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        if shell
                            .plugin_surface(&surface, UiSlot::SettingsSections)
                            .is_some()
                        {
                            shell.open_plugin_settings(surface.clone(), window, cx);
                        }
                    }))
                    .into_any_element()
            },
        ));
        rows
    }

    pub(in crate::shell) fn plugin_settings_body(&self, cx: &Context<Self>) -> Option<Div> {
        self.plugin_page_body(
            self.plugin_ui.settings.as_ref()?,
            UiSlot::SettingsSections,
            cx,
        )
    }

    fn plugin_page_body(&self, surface: &Surface, slot: UiSlot, cx: &Context<Self>) -> Option<Div> {
        let entry = self.plugin_surface(surface, slot)?;
        let Contribution::Ui {
            title,
            text,
            metric,
            fields,
            ..
        } = entry.view
        else {
            return None;
        };
        let palette = self.palette;
        let document = if slot == UiSlot::InspectorTabs {
            self.plugin_inspector_document(surface)
        } else {
            None
        };
        let rich = match document {
            Some(Ok(Some(Document::Static(view)))) => Some(view),
            _ => None,
        };
        let mut page = div()
            .flex()
            .flex_col()
            .gap_3()
            .when(slot == UiSlot::InspectorTabs, |page| {
                page.child(self.text(title.clone(), 17.0, palette.text))
            })
            .when_some(rich, |page, view| {
                page.child(self.render_markdown(
                    "plugin-inspector-document",
                    view,
                    false,
                    self.project_keyboard_enabled(),
                ))
            })
            .when(rich.is_none(), |page| {
                page.children(
                    text.iter()
                        .map(|text| self.text(text.clone(), 13.0, palette.muted)),
                )
            })
            .when_some(
                document.and_then(|result| match result {
                    Ok(Some(Document::Interactive(panel))) => panel.error.as_deref(),
                    _ => None,
                }),
                |page, error| page.child(self.text(error.to_owned(), 12.0, palette.danger)),
            )
            .when(matches!(document, Some(Err(_))), |page| {
                page.child(self.text(
                    self.tr(
                        "无法读取富面板。请重新安装插件。",
                        "Could not read the rich panel. Reinstall the plugin.",
                    ),
                    12.0,
                    palette.danger,
                ))
            })
            .children(
                metric
                    .and_then(|metric| self.plugin_metric(metric))
                    .map(|value| self.text(value, 14.0, palette.text)),
            )
            .children(
                self.plugin_ui
                    .error
                    .as_ref()
                    .map(|error| self.text(error.clone(), 12.0, palette.danger)),
            );
        for field in fields {
            let key = surface.key.clone();
            let (id, label, choices, selected) = match field {
                UiField::Toggle { id, label, default } => {
                    let selected = self
                        .desktop_plugins
                        .preferences
                        .value(&key.plugin, &key.contribution, id)
                        .and_then(Value::as_bool)
                        .unwrap_or(*default);
                    (
                        id,
                        label,
                        vec![
                            (self.tr("开", "On").to_owned(), Value::Bool(true)),
                            (self.tr("关", "Off").to_owned(), Value::Bool(false)),
                        ],
                        Value::Bool(selected),
                    )
                }
                UiField::Choice {
                    id,
                    label,
                    options,
                    default,
                } => {
                    let selected = self
                        .desktop_plugins
                        .preferences
                        .value(&key.plugin, &key.contribution, id)
                        .and_then(Value::as_str)
                        .filter(|chosen| options.iter().any(|option| option == chosen))
                        .unwrap_or(default);
                    (
                        id,
                        label,
                        options
                            .iter()
                            .cloned()
                            .map(|choice| (choice.clone(), Value::String(choice)))
                            .collect(),
                        Value::String(selected.to_owned()),
                    )
                }
            };
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.text(label.clone(), 13.0, palette.text))
                    .child(
                        div().flex().flex_wrap().gap_2().children(
                            choices
                                .into_iter()
                                .enumerate()
                                .map(|(index, (label, value))| {
                                    let surface = surface.clone();
                                    let id = id.clone();
                                    let control = SharedString::from(format!(
                                        "plugin-field/{}/{}/{id}/{index}",
                                        key.plugin, key.contribution
                                    ));
                                    self.button(control, &label)
                                        .tab_index(0)
                                        .tab_stop(!self.plugin_ui.saving)
                                        .when(value == selected, |button| button.bg(palette.hover))
                                        .on_click(cx.listener(move |shell, _, _, cx| {
                                            if shell
                                                .plugin_surface(&surface, UiSlot::SettingsSections)
                                                .is_some()
                                            {
                                                let (key, id, value) = (
                                                    surface.key.clone(),
                                                    id.clone(),
                                                    value.clone(),
                                                );
                                                shell.save_plugin_preference(
                                                    move || {
                                                        Preferences::set_value(
                                                            &key.plugin,
                                                            &key.contribution,
                                                            &id,
                                                            value,
                                                        )
                                                    },
                                                    cx,
                                                );
                                            }
                                        }))
                                }),
                        ),
                    ),
            );
        }
        Some(page)
    }

    pub(in crate::shell) fn save_plugin_preference(
        &mut self,
        save: impl FnOnce() -> Result<Preferences, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.plugin_ui.saving {
            return;
        }
        self.plugin_ui.saving = true;
        self.plugin_ui.error = None;
        let worker = cx.background_executor().spawn(async move { save() });
        cx.spawn(async move |shell, cx| {
            let result = worker.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.plugin_ui.saving = false;
                match result {
                    Ok(prefs) => {
                        if cx
                            .try_global::<DevicePreferences>()
                            .is_none_or(|current| current.0.revision() <= prefs.revision())
                        {
                            shell.desktop_plugins.set_preferences(prefs.clone());
                            cx.set_global(DevicePreferences(prefs));
                        }
                    }
                    Err(error) => shell.plugin_ui.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::shell) fn plugin_preference_error(&self) -> Option<&str> {
        self.plugin_ui.error.as_deref()
    }
}
