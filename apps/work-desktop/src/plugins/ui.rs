//! GPUI outlets and host actions for registered desktop plugins.
mod interactive;
use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
    sync::Arc,
};

use gpui::{
    AnyElement, ClipboardItem, Context, Div, FocusHandle, SharedString, Task, Window, div,
    prelude::*, px,
};
use serde_json::Value;
use work_host::plugins::Preferences;
use work_plugin_api::{
    Contribution, UiAction, UiField, UiIcon, UiMetric, UiScope, UiSlot,
    slots::{HOST_SLOT_OWNER, SlotComponentId, SlotManifest, SlotMountId, SlotResolver},
};
use work_viewmodel::{
    conversation::markdown::MarkdownView,
    observability::metrics::{Context as Usage, Metrics},
};

use super::super::{Overlay, Shell, project_files::Tab, static_html};

pub(super) const HOST_OUTLETS: &[(UiSlot, &str)] = &[
    (UiSlot::HomeCards, "home-cards"),
    (UiSlot::SidebarFooterActions, "sidebar-footer"),
    (UiSlot::ComposerControls, "composer-controls"),
    (UiSlot::SessionRowMenu, "session-row-menu"),
    (UiSlot::SessionTitleView, "session-view"),
    (UiSlot::InspectorMenu, "inspector-menu"),
    (UiSlot::MarkdownCodeBlock, "markdown-code-block"),
    (UiSlot::MarkdownCodeAfter, "markdown-code-after"),
];

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(in crate::shell) struct Key {
    pub plugin: String,
    pub contribution: String,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Binding {
    scope: UiScope,
    node: String,
    project: Option<String>,
    session: Option<String>,
}

impl Binding {
    fn follows_session(&self) -> bool {
        matches!(self.scope, UiScope::Device | UiScope::SessionMaybe)
    }

    fn same_optional_workspace(&self, next: &Self) -> bool {
        self.scope == UiScope::SessionMaybe
            && next.scope == self.scope
            && self.node == next.node
            && (self.project == next.project || self.project.is_none())
    }

    fn extends_optional_binding(&self, next: &Self) -> bool {
        self.same_optional_workspace(next)
            && ((self.session.is_none() && next.session.is_some())
                || (self.session == next.session
                    && self.project.is_none()
                    && next.project.is_some()))
    }
}

#[derive(Clone, Eq, PartialEq)]
pub(in crate::shell) struct Surface {
    key: Key,
    binding: Binding,
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct Root {
    component: Key,
    binding: Binding,
    key: Option<String>,
}

#[derive(Default)]
pub(super) struct NestedState(RefCell<NestedFrame>);

#[derive(Default)]
struct NestedFrame {
    resolver: SlotResolver,
    registrations: HashMap<String, (String, SlotManifest)>,
    roots: HashMap<Root, SlotMountId>,
    visible: HashSet<Root>,
    children: HashMap<SlotMountId, Binding>,
    visible_children: HashSet<SlotMountId>,
}

impl NestedState {
    pub(super) fn register(&mut self, registrations: HashMap<String, (String, SlotManifest)>) {
        let frame = self.0.get_mut();
        for plugin in frame.registrations.keys() {
            if !registrations.contains_key(plugin) {
                frame.resolver.remove_plugin(plugin);
            }
        }
        for (plugin, registration) in &registrations {
            if frame.registrations.get(plugin) != Some(registration) {
                let _ = frame.resolver.set_plugin(plugin, registration.1.clone());
            }
        }
        frame.registrations = registrations;
        frame
            .roots
            .retain(|_, mount| frame.resolver.is_mounted(*mount));
        frame
            .children
            .retain(|mount, _| frame.resolver.is_mounted(*mount));
    }

    pub(super) fn begin_frame(&mut self) {
        let frame = self.0.get_mut();
        frame.visible.clear();
        frame.visible_children.clear();
    }

    pub(super) fn end_frame(&mut self) {
        let frame = self.0.get_mut();
        frame.roots.retain(|root, mount| {
            let visible = frame.visible.contains(root);
            if !visible {
                frame.resolver.unmount(*mount);
            }
            visible
        });
        frame.children.retain(|id, _| {
            let visible = frame.visible_children.contains(id);
            if !visible && frame.resolver.is_mounted(*id) {
                frame.resolver.unmount(*id);
            }
            visible && frame.resolver.is_mounted(*id)
        });
    }

    fn root(frame: &mut NestedFrame, root: Root) -> Option<SlotMountId> {
        let mount = if let Some(mount) = frame.roots.get(&root) {
            *mount
        } else {
            let previous = if root.binding.scope == UiScope::SessionMaybe {
                let mut no_session = root.clone();
                no_session.binding.session = None;
                let mut no_project = root.clone();
                no_project.binding.project = None;
                let mut unbound = no_project.clone();
                unbound.binding.session = None;
                [no_session, no_project, unbound]
                    .into_iter()
                    .find_map(|old| {
                        old.binding
                            .extends_optional_binding(&root.binding)
                            .then(|| frame.roots.remove(&old))
                            .flatten()
                    })
            } else {
                None
            };
            let mount = match previous {
                Some(mount) => mount,
                None => frame
                    .resolver
                    .mount_root(SlotComponentId {
                        plugin: root.component.plugin.clone(),
                        component: root.component.contribution.clone(),
                    })
                    .ok()?,
            };
            frame.roots.insert(root.clone(), mount);
            mount
        };
        frame.visible.insert(root);
        Some(mount)
    }

    fn is_mounted(&self, mount: SlotMountId) -> bool {
        self.0.borrow().resolver.is_mounted(mount)
    }
}

#[derive(Default)]
pub(in crate::shell) struct State {
    pub inspector: Option<Surface>,
    inspector_document: Option<InspectorDocument>,
    pub settings: Option<Surface>,
    menu: Option<(Binding, String)>,
    pub(in crate::shell) view_menu: bool,
    pub(in crate::shell) inspector_menu: bool,
    pub(in crate::shell) pinned: bool,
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
        self.inspector_menu = false;
        self.pinned = false;
    }

    pub(in crate::shell) fn suspend_inspector(&mut self) {
        if let Some(document) = &mut self.inspector_document {
            document.sync_mount(false);
        }
    }

    pub(in crate::shell) fn suspend_scoped_inspector(&mut self, project_changed: bool) {
        self.view_menu = false;
        self.inspector_menu = false;
        if self.inspector.as_ref().is_some_and(|surface| {
            surface.binding.project.is_some()
                && (project_changed || !surface.binding.follows_session())
        }) {
            self.suspend_inspector();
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

#[derive(Clone, Copy, Default)]
struct NestedInput<'a> {
    key: Option<&'a str>,
    session_row: Option<&'a str>,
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
        self.plugin_binding_for(scope, self.project, self.session)
    }

    fn plugin_binding_for(
        &self,
        scope: UiScope,
        project: Option<usize>,
        session: Option<usize>,
    ) -> Option<Binding> {
        if scope == UiScope::Device {
            return Some(Binding {
                scope,
                node: String::new(),
                project: None,
                session: None,
            });
        }
        let project = project
            .and_then(|index| self.snapshot.projects.get(index))
            .filter(|project| !project.removed)
            .map(|project| project.id.clone());
        if project.is_none() && scope != UiScope::SessionMaybe {
            return None;
        }
        let session = if matches!(scope, UiScope::Session | UiScope::SessionMaybe) {
            session
                .and_then(|index| self.snapshot.sessions.get(index))
                .filter(|session| {
                    !session.deleted
                        && (project.as_ref() == Some(&session.project_id)
                            || (scope == UiScope::SessionMaybe && project.is_none()))
                })
                .map(|session| session.id.clone())
        } else {
            None
        };
        if scope == UiScope::Session && session.is_none() {
            return None;
        }
        let node = self
            .snapshot
            .node_id
            .as_ref()
            .unwrap_or(&self.snapshot.node)
            .clone();
        Some(Binding {
            scope,
            node,
            project,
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
        self.plugin_items_with_default(slot, input, Vec::new(), cx)
    }

    pub(in crate::shell) fn plugin_items_with_default(
        &self,
        slot: UiSlot,
        input: Input<'_>,
        mut elements: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        elements.extend(self.desktop_plugins.entries(slot).filter_map(|entry| {
            let Contribution::Ui {
                title,
                scope,
                text,
                metric,
                tool,
                icon,
                action,
                ..
            } = entry.view
            else {
                return None;
            };
            let binding = if slot == UiSlot::SessionRowMenu {
                self.session_row_plugin_binding(*scope, input.instance?)?
            } else {
                self.plugin_binding(*scope)?
            };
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
                    | UiSlot::SidebarRailActions
                    | UiSlot::SidebarFooterActions
                    | UiSlot::ComposerActions
                    | UiSlot::ComposerFooterItems
                    | UiSlot::ConversationMessageActions
                    | UiSlot::InspectorTabs
                    | UiSlot::SettingsMenuItems
                    | UiSlot::SessionRowMenu
                    | UiSlot::SessionTitleView
                    | UiSlot::InspectorMenu
                    | UiSlot::ComposerControls
                    | UiSlot::MarkdownCodeBlock
                    | UiSlot::MarkdownCodeAfter
            );
            let caption = text
                .as_ref()
                .map(|text| self.text(text.clone(), 12.0, palette.muted));
            let selected = slot == UiSlot::InspectorTabs
                && self
                    .plugin_ui
                    .inspector
                    .as_ref()
                    .is_some_and(|surface| surface.key == key && surface.binding == binding);
            let revision = (
                self.desktop_plugins.archives.revision,
                self.navigation_revision,
            );
            let row = input.instance.filter(|_| {
                matches!(
                    slot,
                    UiSlot::ConversationMessageActions | UiSlot::SessionRowMenu
                )
            });
            let message = row.map(|row| {
                let text = matches!(action, Some(UiAction::CopyMessage {}))
                    .then(|| input.message.unwrap_or_default().to_owned());
                MessageInput {
                    row: row.to_owned(),
                    text,
                }
            });
            let nested = if slot == UiSlot::InspectorTabs {
                Vec::new()
            } else {
                self.plugin_nested(
                    &key,
                    &binding,
                    input.instance,
                    NestedInput {
                        key: input.tool.or(input.instance),
                        session_row: (slot == UiSlot::SessionRowMenu)
                            .then_some(input.instance)
                            .flatten(),
                    },
                    cx,
                )
            };
            let element = if clickable {
                let button = if let Some(UiIcon::Clock) = icon {
                    let target = match action {
                        Some(UiAction::OpenPanel { target }) => {
                            self.plugin_ui.inspector.as_ref().zip(Some(target))
                        }
                        Some(UiAction::OpenSettings { target }) => {
                            self.plugin_ui.settings.as_ref().zip(Some(target))
                        }
                        _ => None,
                    };
                    let active = target.is_some_and(|(surface, target)| {
                        surface.key.plugin == key.plugin
                            && surface.key.contribution == *target
                            && surface.binding == binding
                    });
                    let button = self
                        .button_frame(id)
                        .size(px(34.0))
                        .hover(move |button| button.bg(palette.hover))
                        .when(active, |button| button.bg(palette.hover))
                        .child(super::super::icon("clock", 16.0, palette.muted));
                    self.navigation_tooltip(
                        self.navigation_control(button, self.plugin_keyboard_enabled(slot)),
                        label,
                    )
                } else {
                    self.button_frame(id)
                        .justify_start()
                        .min_w_0()
                        .tab_index(0)
                        .tab_stop(self.plugin_keyboard_enabled(slot))
                        .focus(move |button| button.border_color(palette_line))
                        .when(selected, |button| button.bg(palette.hover))
                        .child(self.text(label, if compact { 12.0 } else { 14.0 }, palette.text))
                };
                button
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        let surface = Surface {
                            key: key.clone(),
                            binding: binding.clone(),
                        };
                        shell.invoke_plugin(surface, slot, revision, message.as_ref(), window, cx);
                    }))
                    .into_any_element()
            } else {
                self.text(label, if compact { 12.0 } else { 14.0 }, palette.text)
                    .into_any_element()
            };
            Some(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap_1()
                    .when(slot == UiSlot::InspectorTabs, |tab| tab.flex_none())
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
                    .children(nested)
                    .into_any_element(),
            )
        }));
        self.render_host_slot(slot, input, elements, cx)
    }

    fn render_host_slot(
        &self,
        outlet: UiSlot,
        input: Input<'_>,
        elements: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let Some((_, slot)) = HOST_OUTLETS.iter().find(|(slot, _)| *slot == outlet) else {
            return elements;
        };
        let catalog = &self.desktop_plugins;
        if !catalog.has_host_slots {
            return elements;
        }
        let binding = if outlet == UiSlot::SessionRowMenu {
            input
                .instance
                .and_then(|id| self.session_row_plugin_binding(UiScope::Session, id))
        } else {
            self.plugin_binding(UiScope::SessionMaybe)
                .or_else(|| self.plugin_binding(UiScope::Device))
        };
        let Some(binding) = binding else {
            return elements;
        };
        let root = Root {
            component: Key {
                plugin: HOST_SLOT_OWNER.into(),
                contribution: (*slot).into(),
            },
            binding,
            key: input.instance.map(str::to_owned),
        };
        let mut frame = catalog.nested.0.borrow_mut();
        let Some(mount) = NestedState::root(&mut frame, root) else {
            return elements;
        };
        let context = NestedInput {
            key: input.tool.or(input.instance),
            session_row: (outlet == UiSlot::SessionRowMenu)
                .then_some(input.instance)
                .flatten(),
        };
        self.render_nested_slot(mount, slot, context, &mut frame, elements, cx)
    }

    fn plugin_nested(
        &self,
        root: &Key,
        binding: &Binding,
        instance: Option<&str>,
        input: NestedInput<'_>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let catalog = &self.desktop_plugins;
        let component = SlotComponentId {
            plugin: root.plugin.clone(),
            component: root.contribution.clone(),
        };
        if catalog.nested_slots(&component).next().is_none() {
            return Vec::new();
        }
        let root = Root {
            component: root.clone(),
            binding: binding.clone(),
            key: instance.map(str::to_owned),
        };
        let mut frame = catalog.nested.0.borrow_mut();
        let Some(mount) = NestedState::root(&mut frame, root) else {
            return Vec::new();
        };
        self.render_nested_slots(&component, mount, input, &mut frame, cx)
    }

    fn render_nested_slots(
        &self,
        component: &SlotComponentId,
        mount: SlotMountId,
        input: NestedInput<'_>,
        frame: &mut NestedFrame,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        self.desktop_plugins
            .nested_slots(component)
            .flat_map(|slot| self.render_nested_slot(mount, slot, input, frame, Vec::new(), cx))
            .collect()
    }

    fn render_nested_slot(
        &self,
        mount: SlotMountId,
        slot: &str,
        input: NestedInput<'_>,
        frame: &mut NestedFrame,
        mut normal: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        use work_plugin_api::slots::SlotContent;
        let bind = |scope| match input.session_row {
            Some(row) => self.session_row_plugin_binding(scope, row),
            None => self.plugin_binding(scope),
        };
        let eligible = |plugin: &str, component: &str| {
            let key = Key {
                plugin: plugin.to_owned(),
                contribution: component.to_owned(),
            };
            self.desktop_plugins.entry(&key, UiSlot::NestedComponents).is_some_and(|entry| {
                matches!(entry.view, Contribution::Ui { scope, .. } if bind(*scope).is_some())
            })
        };
        let Ok(resolved) = frame
            .resolver
            .resolve_filtered(mount, slot, input.key, eligible)
        else {
            return normal;
        };
        let mut render = |placement: &work_plugin_api::slots::SlotPlacement| {
            let target = &placement.component;
            let component = Key {
                plugin: target.plugin.clone(),
                contribution: target.component.clone(),
            };
            let entry = self
                .desktop_plugins
                .entry(&component, UiSlot::NestedComponents)?;
            let Contribution::Ui {
                title,
                text,
                scope,
                metric,
                action,
                ..
            } = entry.view
            else {
                return None;
            };
            let binding = bind(*scope)?;
            let mut child = frame
                .resolver
                .mount_child_filtered(mount, slot, input.key, &placement.contribution, eligible)
                .ok()?;
            if frame.children.get(&child).is_some_and(|previous| {
                *previous != binding && !previous.extends_optional_binding(&binding)
            }) {
                frame.resolver.unmount(child);
                child = frame
                    .resolver
                    .mount_child_filtered(mount, slot, input.key, &placement.contribution, eligible)
                    .ok()?;
            }
            frame.children.insert(child, binding.clone());
            frame.visible_children.insert(child);
            let title = metric
                .and_then(|metric| self.plugin_metric(metric))
                .map_or_else(|| title.clone(), |value| format!("{title} · {value}"));
            let heading = if action.is_some() {
                let source = Surface {
                    key: component,
                    binding,
                };
                let revision = (
                    self.desktop_plugins.archives.revision,
                    self.navigation_revision,
                );
                let row = input.session_row.map(|row| MessageInput {
                    row: row.to_owned(),
                    text: None,
                });
                self.button(
                    SharedString::from(format!("nested-plugin/{child:?}")),
                    &title,
                )
                .tab_index(0)
                .tab_stop(self.plugin_keyboard_enabled(UiSlot::NestedComponents))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    if shell.desktop_plugins.nested.is_mounted(child) {
                        shell.invoke_plugin(
                            source.clone(),
                            UiSlot::NestedComponents,
                            revision,
                            row.as_ref(),
                            window,
                            cx,
                        );
                    }
                }))
                .into_any_element()
            } else {
                self.text(title, 12.0, self.palette.text).into_any_element()
            };
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(heading)
                    .children(
                        text.as_ref()
                            .map(|text| self.text(text.clone(), 12.0, self.palette.muted)),
                    )
                    .children(self.render_nested_slots(target, child, input, frame, cx)),
            )
        };
        match resolved.content {
            SlotContent::Add(items) => normal.extend(
                items
                    .iter()
                    .filter_map(&mut render)
                    .map(IntoElement::into_any_element),
            ),
            SlotContent::Replace(item) => {
                if let Some(replacement) = render(&item) {
                    normal = vec![replacement.into_any_element()];
                }
            }
        }
        for wrapper in resolved.wrappers.iter().rev() {
            if let Some(wrapper) = render(wrapper) {
                normal = vec![
                    wrapper
                        .p_2()
                        .border_1()
                        .border_color(self.palette.line)
                        .children(normal)
                        .into_any_element(),
                ];
            }
        }
        normal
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
            UiSlot::SidebarRailActions => group
                .flex_col()
                .items_center()
                .gap(px(5.0))
                .max_h(px(112.0))
                .overflow_y_scroll(),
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
            UiSlot::SessionRowMenu => self.session_menu.is_some(),
            UiSlot::InspectorTabs => self.project_keyboard_enabled(),
            UiSlot::SidebarEntries | UiSlot::SidebarRailActions | UiSlot::SidebarFooterActions => {
                self.navigation_keyboard_enabled() && self.overlay != Some(Overlay::Inspector)
            }
            _ => self.navigation_keyboard_enabled() && self.overlay.is_none(),
        }
    }

    pub(in crate::shell) fn plugin_view_menu(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let slot = UiSlot::SessionTitleView;
        let has_direct = self.desktop_plugins.entries(slot).any(|entry| {
            matches!(entry.view, Contribution::Ui { scope, .. } if self.plugin_binding(*scope).is_some())
        });
        let has_nested = self.desktop_plugins.nested.0.borrow().registrations.iter().any(|(plugin, (_, manifest))| {
            manifest.contributions.iter().any(|placement| {
                work_plugin_api::canonical_plugin_id(&placement.target.owner) == HOST_SLOT_OWNER
                    && placement.target.slot == "session-view" && placement.key.is_none()
                    && self.desktop_plugins.entry(&Key { plugin: plugin.clone(), contribution: placement.component.clone() }, UiSlot::NestedComponents)
                        .is_some_and(|entry| matches!(entry.view, Contribution::Ui { scope, .. } if self.plugin_binding(*scope).is_some()))
            })
        });
        if !has_direct && !has_nested {
            return None;
        }
        Some(
            div()
                .relative()
                .occlude()
                .child(
                    self.button("plugin-title-view", self.tr("视图", "View"))
                        .tab_index(0)
                        .tab_stop(self.project_keyboard_enabled())
                        .on_click(cx.listener(|shell, _, _, cx| {
                            shell.plugin_ui.view_menu = !shell.plugin_ui.view_menu;
                            cx.notify();
                        })),
                )
                .when(self.plugin_ui.view_menu, |menu| {
                    let actions = self.plugin_items(slot, Input::default(), cx);
                    menu.child(
                        gpui::deferred(
                            div()
                                .id("plugin-title-view-menu")
                                .absolute()
                                .top_full()
                                .right_0()
                                .w(px(180.0))
                                .p_2()
                                .rounded_md()
                                .bg(self.palette.bg)
                                .shadow_lg()
                                .border_1()
                                .border_color(self.palette.line)
                                .occlude()
                                .children(actions)
                                .on_mouse_down_out(cx.listener(|shell, _, _, cx| {
                                    shell.plugin_ui.view_menu = false;
                                    cx.notify();
                                })),
                        )
                        .with_priority(3),
                    )
                })
                .into_any_element(),
        )
    }

    pub(in crate::shell) fn plugin_inspector_menu(&self, cx: &Context<Self>) -> Option<AnyElement> {
        self.plugin_ui.inspector.as_ref()?;
        let pinned = self.plugin_ui.pinned;
        Some(
            div()
                .relative()
                .occlude()
                .child(
                    self.button("plugin-panel-menu", "⋯")
                        .tab_index(0)
                        .tab_stop(self.project_keyboard_enabled())
                        .on_click(cx.listener(|shell, _, _, cx| {
                            shell.plugin_ui.inspector_menu = !shell.plugin_ui.inspector_menu;
                            // An embedded child window cannot paint behind a GPUI popup.
                            shell.suspend_plugin_inspector();
                            cx.notify();
                        })),
                )
                .when(self.plugin_ui.inspector_menu, |menu| {
                    let actions = self.plugin_items(UiSlot::InspectorMenu, Input::default(), cx);
                    menu.child(
                        gpui::deferred(
                            div()
                                .id("plugin-panel-menu-content")
                                .absolute()
                                .top_full()
                                .right_0()
                                .w(px(180.0))
                                .p_2()
                                .rounded_md()
                                .bg(self.palette.bg)
                                .shadow_lg()
                                .border_1()
                                .border_color(self.palette.line)
                                .occlude()
                                .child(
                                    self.button(
                                        "plugin-panel-pin",
                                        if pinned {
                                            self.tr("取消固定", "Unpin")
                                        } else {
                                            self.tr("固定到侧边", "Pin to side")
                                        },
                                    )
                                    .tab_index(0)
                                    .on_click(cx.listener(
                                        move |shell, _, _, cx| {
                                            shell.plugin_ui.pinned = !pinned;
                                            if !pinned {
                                                shell.inspector_full = false;
                                            }
                                            shell.plugin_ui.inspector_menu = false;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .children(actions)
                                .on_mouse_down_out(cx.listener(|shell, _, _, cx| {
                                    shell.plugin_ui.inspector_menu = false;
                                    cx.notify();
                                })),
                        )
                        .with_priority(3),
                    )
                })
                .into_any_element(),
        )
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

    fn session_row_plugin_binding(&self, scope: UiScope, id: &str) -> Option<Binding> {
        let session = self
            .snapshot
            .sessions
            .iter()
            .position(|session| session.id == id && session.visible())?;
        let project = self.snapshot.projects.iter().position(|project| {
            !project.removed && project.id == self.snapshot.sessions[session].project_id
        });
        self.plugin_binding_for(scope, project, Some(session))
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
        {
            return;
        }
        let from_session_row = slot == UiSlot::SessionRowMenu
            || (slot == UiSlot::NestedComponents && message.is_some());
        let entry = if from_session_row {
            let Some(input) = message.filter(|input| {
                self.session_menu
                    .as_ref()
                    .is_some_and(|menu| menu.session_id == input.row)
            }) else {
                return;
            };
            self.desktop_plugins.entry(&source.key, slot).filter(|entry| {
                matches!(entry.view, Contribution::Ui { scope, .. }
                    if self.session_row_plugin_binding(*scope, &input.row).as_ref() == Some(&source.binding))
            })
        } else {
            if slot == UiSlot::ConversationMessageActions
                && message.is_none_or(|message| {
                    !self.plugin_ui.menu.as_ref().is_some_and(|(binding, row)| {
                        *binding == source.binding && *row == message.row
                    })
                })
            {
                return;
            }
            self.plugin_surface(&source, slot)
        };
        let Some(entry) = entry else { return };
        let Contribution::Ui { action, .. } = entry.view else {
            return;
        };
        let action = action.clone();
        self.plugin_ui.menu = None;
        self.plugin_ui.view_menu = false;
        self.plugin_ui.inspector_menu = false;
        if from_session_row {
            let Some(menu) = self.session_menu.as_ref() else {
                return;
            };
            let index = menu.index;
            if self
                .snapshot
                .sessions
                .get(index)
                .is_none_or(|session| session.id != menu.session_id || !session.visible())
            {
                self.dismiss_session_menu(window);
                return;
            }
            self.dismiss_session_menu(window);
            if matches!(
                &action,
                Some(
                    UiAction::OpenPanel { .. }
                        | UiAction::OpenSettings { .. }
                        | UiAction::InsertDraft { .. }
                )
            ) {
                self.select_session(index, cx);
            }
        }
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

    pub(in crate::shell) fn resolve_plugin_target(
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
        let pinned = self.plugin_ui.pinned && self.plugin_ui.inspector.as_ref() == Some(&surface);
        self.show_project_tab(Tab::Overview, cx);
        self.plugin_ui.inspector = Some(surface);
        self.plugin_ui.pinned = pinned;
        self.reveal_inspector(window);
        cx.notify();
    }

    pub(in crate::shell) fn reconcile_plugin_surfaces(&mut self) {
        self.plugin_ui.usage.take();
        if let Some(surface) = self.plugin_ui.inspector.as_ref() {
            let target = self.resolve_plugin_target(
                surface.key.plugin.clone(),
                surface.key.contribution.clone(),
                UiSlot::InspectorTabs,
            );
            match target {
                Some(target) if &target == surface => (),
                Some(target) if surface.binding.same_optional_workspace(&target.binding) => {
                    if surface.binding.extends_optional_binding(&target.binding) {
                        if let Some(document) = &mut self.plugin_ui.inspector_document {
                            document.surface = target.clone();
                        }
                    } else {
                        self.plugin_ui.inspector_document = None;
                    }
                    self.plugin_ui.inspector = Some(target);
                }
                _ => self.plugin_ui.close_inspector(),
            }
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
                    && (surface.binding.follows_session() || document.navigation == navigation)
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
            if !bundle.is_interactive(&contribution) {
                Ok(static_html::present_inspector(html).map(interactive::Loaded::Static))
            } else if cfg!(any(
                target_os = "macos",
                target_os = "linux",
                target_os = "windows"
            )) {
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
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(self.interactive_plugin_panel(document, cx))
                    .children(self.plugin_nested(
                        &surface.key,
                        &surface.binding,
                        None,
                        NestedInput::default(),
                        cx,
                    ))
                    .into_any_element(),
            );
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
        Some(page.children(self.plugin_nested(
            &surface.key,
            &surface.binding,
            None,
            NestedInput::default(),
            cx,
        )))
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
