//! A bridge belongs to a single visible inspector, archive revision and navigation.
use std::{collections::BTreeMap, sync::Arc, time::Duration};

mod state;
use state::{StateField, Subscription};

use gpui::{AnyElement, Bounds, Context, Pixels, Task, Window, canvas, div, prelude::*};
use serde::Deserialize;
use serde_json::{Value, json};
use work_core::api::usage::UsageQuery;
use work_host::plugins::InspectorAdmission;
use work_plugin_api::InspectorAction;
use work_viewmodel::conversation::markdown::MarkdownView;

use super::{Document, InspectorDocument, Overlay, Shell, Surface, UiSlot};
use crate::shell::desktop_plugins::{Store, panel_native::View};

pub(super) enum Loaded {
    Static(MarkdownView),
    Interactive {
        html: String,
        actions: BTreeMap<String, InspectorAction>,
        sha256: String,
    },
}

impl From<Loaded> for Document {
    fn from(loaded: Loaded) -> Self {
        match loaded {
            Loaded::Static(view) => Self::Static(view),
            Loaded::Interactive {
                html,
                actions,
                sha256,
            } => Self::Interactive(Box::new(Panel {
                html,
                actions,
                sha256,
                mount: None,
                error: None,
            })),
        }
    }
}

pub(super) struct Panel {
    html: String,
    actions: BTreeMap<String, InspectorAction>,
    sha256: String,
    mount: Option<Mount>,
    pub(super) error: Option<String>,
}

struct Mount {
    view: View,
    _requests: Task<()>,
    _watch: Task<()>,
    _state: Task<()>,
    subscriptions: BTreeMap<StateField, Subscription>,
    theme: PanelTheme,
}

#[derive(PartialEq, Eq)]
struct PanelTheme {
    id: String,
    dark: bool,
    colors: [u32; 6],
}

impl PanelTheme {
    fn current(shell: &Shell) -> Self {
        let palette = shell.palette;
        Self {
            id: shell.preferences.theme_definition().id.clone(),
            dark: shell.dark,
            colors: [
                palette.bg,
                palette.subtle,
                palette.text,
                palette.muted,
                palette.line,
                palette.keyword,
            ]
            .map(|color| u32::from(gpui::Rgba::from(color))),
        }
    }

    fn message(&self) -> Value {
        let values = ["--bg", "--card", "--fg", "--muted", "--line", "--accent"]
            .into_iter()
            .zip(self.colors.map(|color| format!("#{color:08x}")))
            .map(|(key, color)| (key.into(), Value::String(color)))
            .collect::<serde_json::Map<String, Value>>();
        json!({"id": self.id, "mode": if self.dark { "dark" } else { "light" }, "values": values})
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    action: String,
    arguments: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UsageRequest {
    node_id: String,
    start_ms: u64,
    end_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArguments {}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl InspectorDocument {
    fn interactive(&mut self) -> Option<&mut Panel> {
        match self.result.as_mut()? {
            Ok(Some(Document::Interactive(panel))) => Some(panel),
            _ => None,
        }
    }

    pub(super) fn sync_mount(&mut self, active: bool) {
        if let Some(panel) = self.interactive()
            && (!active || panel.error.is_some())
        {
            panel.mount = None;
        }
    }
}

impl Shell {
    pub(super) fn interactive_plugin_panel(
        &self,
        document: &InspectorDocument,
        cx: &Context<Self>,
    ) -> AnyElement {
        let request = document.request.clone();
        let shell = cx.weak_entity();
        div()
            .id("plugin-interactive-inspector")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .p_2()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        window.defer(cx, move |window, cx| {
                            let _ = shell.update(cx, |shell, cx| {
                                shell.mount_plugin_panel(&request, bounds, window, cx);
                            });
                        });
                    },
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
            .into_any_element()
    }

    pub(in crate::shell) fn plugin_panel_visible(&self, window: &Window) -> bool {
        let drawer = self.inspector_uses_drawer(f32::from(window.viewport_size().width));
        let visible = if drawer {
            self.overlay == Some(Overlay::Inspector)
        } else {
            self.desktop_inspector_open()
        };
        visible
            && !self.immersive
            && !self.plugin_ui.inspector_menu
            && !self.plugin_ui.view_menu
            && self.browser_surface_available()
            && self.plugin_panel_window_active(window)
    }

    pub(crate) fn plugin_panel_window_active(&self, window: &Window) -> bool {
        #[cfg(target_os = "linux")]
        {
            window.is_window_active()
                || self
                    .active_linux_panel()
                    .is_some_and(View::has_native_focus)
        }
        #[cfg(not(target_os = "linux"))]
        {
            window.is_window_active()
        }
    }

    #[cfg(target_os = "linux")]
    fn active_linux_panel(&self) -> Option<&View> {
        let Ok(Some(Document::Interactive(panel))) = self
            .plugin_ui
            .inspector_document
            .as_ref()?
            .result
            .as_ref()?
        else {
            return None;
        };
        (panel.error.is_none()).then_some(&panel.mount.as_ref()?.view)
    }

    #[cfg(target_os = "linux")]
    pub(in crate::shell) fn focus_workbench_from_plugin_panel(&self) {
        if let Some(view) = self.active_linux_panel() {
            view.focus_workbench();
        }
    }

    fn live_inspector(&self, request: &Arc<()>, window: &Window) -> bool {
        self.plugin_panel_visible(window)
            && self
                .plugin_ui
                .inspector_document
                .as_ref()
                .is_some_and(|document| {
                    Arc::ptr_eq(&document.request, request)
                        && (document.surface.binding.follows_session()
                            || document.navigation == self.navigation_revision)
                        && document.revision == self.desktop_plugins.archives.revision
                        && self.plugin_ui.inspector.as_ref() == Some(&document.surface)
                        && self
                            .plugin_surface(&document.surface, UiSlot::InspectorTabs)
                            .is_some()
                })
    }

    fn mount_plugin_panel(
        &mut self,
        token: &Arc<()>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.live_inspector(token, window) {
            return;
        }
        if bounds.size.width <= gpui::px(0.) || bounds.size.height <= gpui::px(0.) {
            self.suspend_plugin_inspector();
            return;
        }
        #[cfg(target_os = "linux")]
        self.ensure_gtk_events(cx);
        let theme = PanelTheme::current(self);
        let Some(document) = self.plugin_ui.inspector_document.as_mut() else {
            return;
        };
        let surface = document.surface.clone();
        let revision = document.revision;
        let Some(panel) = document.interactive() else {
            return;
        };
        if panel.error.is_some() {
            return;
        }
        if let Some(mount) = &mut panel.mount {
            mount.view.mount(window, bounds);
            if mount.theme != theme {
                mount.view.set_theme(&theme.message());
                mount.theme = theme;
            }
            return;
        }
        let (tx, mut incoming) = tokio::sync::mpsc::channel::<String>(9);
        let view = match View::new(window, &panel.html, move |message| {
            let _ = tx.try_send(message);
        }) {
            Ok(view) => view,
            Err(error) => {
                panel.error = Some(error);
                cx.notify();
                return;
            }
        };
        view.set_theme(&theme.message());
        view.mount(window, bounds);

        let background = cx.background_executor().clone();
        let sha256 = panel.sha256.clone();
        let token_for_calls = token.clone();
        let watched_revision = revision;
        let token_for_watch = token.clone();
        let watch_background = background.clone();
        let watch = cx.spawn(async move |this, cx| {
            loop {
                watch_background.timer(Duration::from_secs(1)).await;
                let observed = watch_background
                    .spawn(async { work_host::plugins::Store::load() })
                    .await;
                let Ok(keep_watching) = this.update(cx, |shell, cx| match observed {
                    Ok(store) if store.revision == watched_revision => true,
                    Ok(store) if store.revision > shell.desktop_plugins.archives.revision => {
                        cx.set_global(Store(store));
                        false
                    }
                    _ => {
                        if let Some(panel) = shell
                            .plugin_ui
                            .inspector_document
                            .as_mut()
                            .filter(|document| Arc::ptr_eq(&token_for_watch, &document.request))
                            .and_then(InspectorDocument::interactive)
                        {
                            panel.error = Some("The plugin registration is unavailable".into());
                            cx.notify();
                        }
                        false
                    }
                }) else {
                    break;
                };
                if !keep_watching {
                    break;
                }
            }
        });
        let state = state::watch(
            cx,
            window,
            token.clone(),
            revision,
            surface.key.plugin.clone(),
            sha256.clone(),
        );
        let requests = cx.spawn_in(window, async move |this, cx| {
            while let Some(message) = incoming.recv().await {
                if message.is_empty() {
                    let _ = this.update(cx, |shell, cx| {
                        shell.fail_plugin_panel(&token_for_calls, cx)
                    });
                    break;
                }
                let Ok(request) = serde_json::from_str::<Request>(&message) else {
                    continue;
                };
                let admitted_action = cx
                    .update(|window, cx| {
                        this.update(cx, |shell, _| {
                            shell.panel_action(&token_for_calls, &request, window)
                        })
                    })
                    .ok()
                    .and_then(Result::ok)
                    .flatten();
                let navigation = admitted_action.as_ref().and_then(|(_, navigation)| *navigation);
                let action = admitted_action.map(|(action, _)| action);
                let result = if let Some(action) = action.as_ref() {
                    let id = surface.key.plugin.clone();
                    let digest = sha256.clone();
                    let capability = action.capability.clone();
                    let authorized = background
                        .spawn(async move {
                            work_host::plugins::Store::admit_inspector_call(
                                revision,
                                &id,
                                &digest,
                                &capability,
                            )
                        })
                        .await;
                    match authorized {
                        Ok(admission) => {
                            invoke(
                                &this,
                                cx,
                                &token_for_calls,
                                action.clone(),
                                request.arguments,
                                navigation,
                                admission,
                            )
                            .await
                        }
                        Err(error) => Err(error),
                    }
                } else {
                    Err("Inspector action is unavailable or undeclared".into())
                };
                let delivery = if let (Ok(_), Some(action)) = (&result, action) {
                    let owner = surface.key.plugin.clone();
                    let digest = sha256.clone();
                    Some(
                        background
                            .spawn(async move {
                                work_host::plugins::Store::admit_inspector_call(
                                    revision,
                                    &owner,
                                    &digest,
                                    &action.capability,
                                )
                            })
                            .await,
                    )
                } else {
                    None
                };
                let result = match &delivery {
                    Some(Err(error)) => Err(error.clone()),
                    _ => result,
                };
                let response = match result {
                    Ok(value) => json!({"id": request.id, "value": value}),
                    Err(error) => json!({"id": request.id, "error": error}),
                };
                let _ = cx.update(|window, cx| {
                    let _ = this.update(cx, |shell, _| {
                        if shell.live_inspector(&token_for_calls, window)
                            && let Some(mount) = shell
                                .plugin_ui
                                .inspector_document
                                .as_mut()
                                .and_then(InspectorDocument::interactive)
                                .and_then(|panel| panel.mount.as_ref())
                        {
                            if navigation.is_some_and(|revision| revision != shell.navigation_revision) {
                                mount.view.reply(&json!({"id": request.id, "error": "The current workspace context changed"}));
                            } else {
                                mount.view.reply(&response);
                            }
                        }
                    });
                });
                drop(delivery);
            }
        });
        panel.mount = Some(Mount {
            view,
            _requests: requests,
            _watch: watch,
            _state: state,
            subscriptions: BTreeMap::new(),
            theme,
        });
    }

    fn fail_plugin_panel(&mut self, token: &Arc<()>, cx: &mut Context<Self>) {
        let error = self.tr(
            "无法加载交互面板。",
            "Could not load the interactive panel.",
        );
        if let Some(document) = &mut self.plugin_ui.inspector_document
            && Arc::ptr_eq(&document.request, token)
            && let Some(panel) = document.interactive()
        {
            panel.error = Some(error.into());
            cx.notify();
        }
    }

    fn plugin_nodes(
        &self,
        window: &Window,
        cx: &gpui::App,
    ) -> Vec<(String, String, work_client::WorkspaceClient)> {
        let Some(active) = &self.node else {
            return Vec::new();
        };
        let mut nodes = Vec::new();
        if let Some(client) = active
            .is_local()
            .then(|| active.resource_client())
            .or_else(work_host::client)
        {
            nodes.push((
                "rpi-work://local".into(),
                self.tr("此电脑", "This computer").into(),
                client,
            ));
        }
        let remote_node = |shell: &Shell| {
            let node = shell.node.as_ref().filter(|node| !node.is_local())?;
            let address = shell.snapshot.node.clone();
            let id = shell
                .snapshot
                .node_id
                .clone()
                .unwrap_or_else(|| address.clone());
            Some((id, address, node.resource_client()))
        };
        nodes.extend(remote_node(self));
        for open in crate::shell::collaboration::other_nodes(window, cx) {
            let Some(shell) = open.window.read(cx).ok().and_then(crate::workbench) else {
                continue;
            };
            if let Some(remote) = remote_node(shell.read(cx))
                && !nodes
                    .iter()
                    .any(|(id, address, _)| id == &remote.0 || address == &remote.1)
            {
                nodes.push(remote);
            }
        }
        nodes
    }

    fn panel_action(
        &mut self,
        token: &Arc<()>,
        call: &Request,
        window: &Window,
    ) -> Option<(InspectorAction, Option<u64>)> {
        if !self.live_inspector(token, window) {
            return None;
        }
        let panel = self.plugin_ui.inspector_document.as_mut()?.interactive()?;
        if panel.error.is_some() || panel.mount.is_none() {
            return None;
        }
        let action = panel.actions.get(&call.action)?.clone();
        let navigation = (StateField::from_capability(&action.capability).is_none()
            && !matches!(
                action.capability.as_str(),
                "desktop.usageNodes" | "desktop.queryUsage"
            ))
        .then_some(self.navigation_revision);
        Some((action, navigation))
    }
}

async fn invoke(
    shell: &gpui::WeakEntity<Shell>,
    cx: &mut gpui::AsyncWindowContext,
    token: &Arc<()>,
    action: InspectorAction,
    arguments: Value,
    navigation: Option<u64>,
    admission: InspectorAdmission,
) -> Result<Value, String> {
    enum Dispatch {
        Immediate(Value),
        Query(tokio::task::JoinHandle<Result<Value, String>>),
    }
    let request = cx
        .update(|window, cx| {
            shell.update(cx, |shell, cx| -> Result<Dispatch, String> {
                if !shell.live_inspector(token, window)
                    || shell
                        .plugin_ui
                        .inspector_document
                        .as_mut()
                        .and_then(InspectorDocument::interactive)
                        .is_none_or(|panel| panel.error.is_some() || panel.mount.is_none())
                {
                    return Err("Inspector panel closed".into());
                }
                if navigation.is_some_and(|revision| revision != shell.navigation_revision) {
                    return Err("The current workspace context changed".into());
                }
                let surface: &Surface = shell.plugin_ui.inspector.as_ref().expect("live inspector");
                if action.local_only
                    && !shell.node.as_ref().is_some_and(crate::data::Node::is_local)
                {
                    return Err("Inspector action requires the local node".into());
                }
                if let Some(field) = StateField::from_capability(&action.capability) {
                    let subscribe = serde_json::from_value::<state::Observe>(arguments)
                        .map_err(|_| "Expected a subscribe boolean")?
                        .subscribe;
                    let value = field.value(shell);
                    let mount = shell
                        .plugin_ui
                        .inspector_document
                        .as_mut()
                        .and_then(InspectorDocument::interactive)
                        .and_then(|panel| panel.mount.as_mut())
                        .ok_or("Inspector panel closed")?;
                    if subscribe {
                        mount.subscriptions.insert(
                            field,
                            Subscription {
                                last: value.clone(),
                                local_only: action.local_only,
                            },
                        );
                    } else {
                        mount.subscriptions.remove(&field);
                    }
                    return Ok(Dispatch::Immediate(
                        json!({"field": field.name(), "value": value, "subscribed": subscribe}),
                    ));
                }
                match action.capability.as_str() {
                    "desktop.insertDraft" => {
                        let draft = parse_draft(arguments)?;
                        if surface.binding.project.is_none()
                            || !shell.append_plugin_draft(&draft.text, cx)
                        {
                            return Err("No editable project draft is available".into());
                        }
                        cx.notify();
                        Ok(Dispatch::Immediate(json!({ "inserted": true })))
                    }
                    "desktop.usageNodes" => {
                        serde_json::from_value::<EmptyArguments>(arguments)
                            .map_err(|_| "Usage node listing expects an empty object")?;
                        let nodes = shell
                            .plugin_nodes(window, cx)
                            .into_iter()
                            .map(|(id, name, _)| json!({"id": id, "name": name}))
                            .collect::<Vec<_>>();
                        Ok(Dispatch::Immediate(json!(nodes)))
                    }
                    "desktop.queryUsage" => {
                        let request: UsageRequest = serde_json::from_value(arguments)
                            .map_err(|_| "Expected nodeId, startMs and endMs")?;
                        if request.start_ms >= request.end_ms {
                            return Err("The end of the date range must follow its start".into());
                        }
                        let node = shell.node.as_ref().ok_or("No node is connected")?;
                        let (_, _, client) = shell
                            .plugin_nodes(window, cx)
                            .into_iter()
                            .find(|(id, _, _)| *id == request.node_id)
                            .ok_or("The requested usage node is unavailable")?;
                        Ok(Dispatch::Query(node.plugin_usage_query(
                            client,
                            UsageQuery {
                                start_ms: request.start_ms,
                                end_ms: request.end_ms,
                            },
                        )))
                    }
                    _ => {
                        if surface.binding.project.is_none() {
                            return Err(
                                "Node capabilities require a project or session panel".into()
                            );
                        }
                        let node = shell.node.as_ref().ok_or("No node is connected")?;
                        Ok(Dispatch::Query(
                            node.plugin_capability(action.capability, arguments),
                        ))
                    }
                }
            })
        })
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())??;
    drop(admission);
    match request {
        Dispatch::Immediate(value) => Ok(value),
        Dispatch::Query(request) => {
            let _cancel = AbortOnDrop(request.abort_handle());
            let value = request.await.map_err(|error| error.to_string())??;
            if serde_json::to_vec(&value)
                .map_err(|error| error.to_string())?
                .len()
                > 64 * 1024
            {
                return Err("Node capability response exceeds 64 KiB".into());
            }
            Ok(value)
        }
    }
}

fn parse_draft(arguments: Value) -> Result<Draft, String> {
    let draft: Draft = serde_json::from_value(arguments).map_err(|error| error.to_string())?;
    if draft.text.trim().is_empty()
        || draft.text.len() > 4096
        || draft
            .text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err("Draft text must be nonempty and at most 4096 bytes".into());
    }
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_arguments_accept_text_only_with_composer_limits() {
        assert!(parse_draft(json!({"text": "hello\nreview"})).is_ok());
        assert!(parse_draft(json!({"text": "hello", "session": "other"})).is_err());
        assert!(parse_draft(json!({"text": "  "})).is_err());
        assert!(parse_draft(json!({"text": "hello\u{0}"})).is_err());
        assert!(parse_draft(json!({"text": "草".repeat(1366)})).is_err());
    }
}
