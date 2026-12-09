//! User-message navigation and bounded, read-only history for the current conversation.

use std::{
    collections::HashSet,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, FocusHandle, FontWeight, Pixels, Point,
    ScrollHandle, Task, Window, anchored, deferred, div, point, prelude::*, px,
};
use serde_json::Value;
use work_client::{
    ClientError, LocalError, MessageSummaryPage, MessageSummaryQuery, MessageWindowQuery,
};
use work_viewmodel::transcript::TranscriptOrder;

use super::{Row, Shell, present_rows, transcript::Reading};
use crate::data::{AbortRead, HistoryPage, HistoryQuery};

pub(super) struct History {
    pub(super) open: bool,
    toggle: FocusHandle,
    scope: FocusHandle,
    active_tick: Option<String>,
    list_scroll: ScrollHandle,
    row_focus: Vec<FocusHandle>,
    hovered: Option<usize>,
    motion: Option<RailMotion>,
    list: Option<ListPage>,
    list_error: Option<(HistoryQuery, String)>,
    list_read: Option<(Task<()>, AbortRead)>,
    pub(super) context: Option<Rc<ContextPage>>,
    context_error: Option<(HistoryQuery, String)>,
    context_read: Option<(Task<()>, AbortRead)>,
    pub(super) live_highlight: Option<String>,
}

impl History {
    pub(super) fn new(cx: &Context<Shell>) -> Self {
        Self {
            open: false,
            toggle: cx.focus_handle().tab_stop(true),
            scope: cx.focus_handle(),
            active_tick: None,
            list_scroll: ScrollHandle::new(),
            row_focus: Vec::new(),
            hovered: None,
            motion: None,
            list: None,
            list_error: None,
            list_read: None,
            context: None,
            context_error: None,
            context_read: None,
            live_highlight: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.reset_list();
        self.clear_context();
        self.live_highlight = None;
    }

    fn reset_list(&mut self) {
        self.list_read = None;
        self.list_error = None;
        self.list = None;
        self.list_scroll = ScrollHandle::new();
        self.active_tick = None;
        self.hovered = None;
        self.motion = None;
    }

    fn tick_at(&self, position: Point<Pixels>) -> Option<usize> {
        if !self.list_scroll.bounds().contains(&position) {
            return None;
        }
        let top = self.list_scroll.bounds_for_item(0)?.top() + self.list_scroll.offset().y;
        let index = (f32::from(position.y - top) / TICK_HEIGHT).floor();
        (index >= 0.0 && (index as usize) < self.row_focus.len()).then_some(index as usize)
    }

    fn animate_ticks(&mut self, target: Option<usize>, window: &Window) -> (f32, f32) {
        let now = Instant::now();
        if self.motion.as_ref().and_then(|motion| motion.target) != target {
            let from = self.motion.as_ref().map_or_else(
                || (target.unwrap_or_default() as f32, 0.0),
                |motion| motion.value(now),
            );
            self.motion = Some(RailMotion {
                from,
                target,
                start: now,
            });
        }
        self.motion.as_ref().map_or((0.0, 0.0), |motion| {
            if now.duration_since(motion.start) < RAIL_ANIMATION {
                window.request_animation_frame();
            }
            motion.value(now)
        })
    }

    pub(super) fn clear_context(&mut self) {
        self.context_read = None;
        self.context_error = None;
        self.context = None;
    }

    pub(super) fn browsing(&self) -> bool {
        self.context.is_some() || self.context_read.is_some() || self.context_error.is_some()
    }
}

enum ListPage {
    Native(MessageSummaryPage),
    Legacy(Vec<Rc<ContextPage>>),
}

const TICK_HEIGHT: f32 = 15.0;
const RAIL_ANIMATION: Duration = Duration::from_millis(140);
pub(super) const HISTORY_RAIL_WIDTH: f32 = 32.0;

struct RailMotion {
    from: (f32, f32),
    target: Option<usize>,
    start: Instant,
}

impl RailMotion {
    fn value(&self, now: Instant) -> (f32, f32) {
        let elapsed = now.duration_since(self.start).as_secs_f32();
        let progress = (elapsed / RAIL_ANIMATION.as_secs_f32()).min(1.0);
        let eased = 1.0 - (1.0 - progress).powi(3);
        let (center, strength) = self.from;
        let next = self.target.map_or(center, |index| index as f32);
        let next_strength = if self.target.is_some() { 1.0 } else { 0.0 };
        (
            center + (next - center) * eased,
            strength + (next_strength - strength) * eased,
        )
    }
}

struct Tick {
    id: String,
    preview: String,
    target: Target,
}

enum Target {
    Live(String),
    Native(String, Option<String>),
    Legacy(Rc<ContextPage>, String),
}

impl Tick {
    fn active(&self, context: Option<&ContextPage>, current: &str) -> bool {
        match &self.target {
            Target::Live(key) => key == current,
            Target::Native(id, _) => current.strip_prefix("user/") == Some(id),
            Target::Legacy(page, key) => {
                context.is_some_and(|context| Rc::ptr_eq(&page.rows, &context.rows))
                    && key == current
            }
        }
    }
}

pub(super) struct ContextPage {
    pub(super) messages: Arc<Vec<Value>>,
    pub(super) rows: Rc<Vec<Row>>,
    pub(super) reading: Reading,
    pub(super) scroll: ScrollHandle,
    pub(super) highlight: Option<String>,
    before: Option<HistoryQuery>,
    after: Option<HistoryQuery>,
    ends_at_latest_message: bool,
}

impl ContextPage {
    pub(super) fn ends_at_latest_message(&self) -> bool {
        self.ends_at_latest_message
    }

    fn new(
        messages: Vec<Value>,
        highlight: Option<String>,
        before: Option<HistoryQuery>,
        after: Option<HistoryQuery>,
        ends_at_latest_message: bool,
        start_at_top: bool,
    ) -> Self {
        let rows = present_rows(
            &mut TranscriptOrder::default(),
            "historical",
            &messages,
            &[],
            None,
            Default::default(),
            &[],
        );
        let highlight = highlight.map(|key| {
            // An older host can index an extension turn as a user entry.
            if let Some(id) = key.strip_prefix("user/")
                && let Some(row) = rows.iter().find(
                    |row| matches!(row, Row::Notice { entry_id: Some(entry), .. } if entry == id),
                )
            {
                return row.key().to_owned();
            }
            key
        });
        let scroll = ScrollHandle::new();
        let reading = if start_at_top {
            Reading::start_at_top()
        } else {
            Reading::default()
        };
        if let Some(key) = &highlight {
            reading.jump_to_row(&scroll, key.clone());
        }
        Self {
            messages: Arc::new(messages),
            rows: Rc::new(rows),
            reading,
            scroll,
            highlight,
            before,
            after,
            ends_at_latest_message,
        }
    }

    fn select_legacy(page: &Self, key: String) -> Self {
        let scroll = ScrollHandle::new();
        let reading = Reading::default();
        reading.jump_to_row(&scroll, key.clone());
        Self {
            messages: Arc::clone(&page.messages),
            rows: Rc::clone(&page.rows),
            reading,
            scroll,
            highlight: Some(key),
            before: page.before.clone(),
            after: None,
            ends_at_latest_message: false,
        }
    }
}

fn summary(text: &str, limit: usize) -> Option<String> {
    let mut words = text.split_whitespace();
    let mut chars = words
        .next()?
        .chars()
        .chain(words.flat_map(|word| [' '].into_iter().chain(word.chars())));
    let mut text: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        text.push('…');
    }
    Some(text)
}

fn preview(text: &str, attachment: bool) -> String {
    summary(text, 110).unwrap_or_else(|| {
        if attachment {
            "附件消息"
        } else {
            "用户消息"
        }
        .into()
    })
}

fn reply_summary(rows: &[Row], key: &str) -> Option<String> {
    let index = rows.iter().position(|row| row.key() == key)?;
    rows[index + 1..]
        .iter()
        .take_while(|row| !row.starts_turn())
        .find_map(|row| match row {
            Row::Assistant { view, .. } => summary(&view.copy_text, 180),
            _ => None,
        })
}

fn unsupported(error: &ClientError) -> bool {
    matches!(
        error,
        ClientError::Unsupported { .. } | ClientError::Local(LocalError::Unsupported(_))
    )
}

impl Shell {
    fn older_user_messages(&self) -> Option<HistoryQuery> {
        match &self.user_history.list {
            Some(ListPage::Native(page)) => page.next_before_id.clone().map(|before_id| {
                HistoryQuery::Summaries(MessageSummaryQuery {
                    before_id: Some(before_id),
                    leaf_id: page.leaf_id.clone(),
                    ..Default::default()
                })
            }),
            Some(ListPage::Legacy(pages)) => pages.first()?.before.clone(),
            None => {
                let frame = self.frame.as_ref()?;
                let access = frame.access.as_ref()?;
                if !frame.message_page.has_more {
                    return None;
                }
                if access.supports_command("get_message_summaries")
                    && access.supports_command("get_message_window")
                {
                    let before_id = frame
                        .history
                        .iter()
                        .filter(|message| message["role"] == "user")
                        .find_map(work_client::canonical_entry_id)
                        .map(str::to_owned);
                    Some(HistoryQuery::Summaries(MessageSummaryQuery {
                        before_id,
                        ..Default::default()
                    }))
                } else {
                    frame
                        .message_page
                        .first_id
                        .clone()
                        .map(HistoryQuery::Earlier)
                }
            }
        }
    }

    pub(super) fn user_history_button(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        self.navigation_tooltip(
            self.navigation_control(
                self.icon_button("header-user-history", "message-history", 28.0),
                true,
            )
            .track_focus(&self.user_history.toggle)
            .when(self.user_history.open, |button| {
                button.bg(self.palette.subtle)
            })
            .on_click(cx.listener(|shell, _, window, cx| {
                if shell.user_history.open {
                    shell.close_user_history(window, cx);
                } else {
                    shell.user_history.open = true;
                    shell.user_history.active_tick = None;
                    cx.notify();
                }
            })),
            if self.user_history.open {
                self.tr("隐藏历史用户消息", "Hide User Message Timeline")
            } else {
                self.tr("显示历史用户消息", "Show User Message Timeline")
            },
        )
    }

    pub(super) fn dismiss_focused_history(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.user_history.open
            && self.user_history.scope.contains_focused(window, cx)
            && self.close_user_history(window, cx)
    }

    fn close_user_history(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.user_history.open = false;
        self.user_history.list_read = None;
        self.user_history.hovered = None;
        self.user_history.motion = None;
        if self.user_history.scope.contains_focused(window, cx) {
            self.user_history.toggle.focus(window);
        }
        cx.notify();
        true
    }

    fn jump_to_live_user(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        self.plugin_ui.close_message_menu();
        self.user_history.clear_context();
        self.user_history.live_highlight = Some(key.clone());
        self.reading.jump_to_row(&self.transcript_scroll, key);
        self.transcript_focus.focus(window);
        cx.notify();
    }

    fn open_native_user(
        &mut self,
        entry_id: String,
        leaf_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let physical_id = self
            .transcript_history
            .iter()
            .find(|message| work_client::canonical_entry_id(message) == Some(entry_id.as_str()))
            .and_then(work_viewmodel::transcript::message_id)
            .unwrap_or(&entry_id);
        let key = format!("user/{physical_id}");
        if self.session == self.transcript_session && self.rows.iter().any(|row| row.key() == key) {
            self.jump_to_live_user(key, window, cx);
            return;
        }
        self.user_history.clear_context();
        self.read_user_history(
            HistoryQuery::Window(MessageWindowQuery {
                anchor_id: Some(entry_id),
                leaf_id,
                ..Default::default()
            }),
            true,
            cx,
        );
        self.transcript_focus.focus(window);
    }

    fn load_older_user_ticks(&mut self, cx: &mut Context<Self>) {
        if self.user_history.open
            && self.user_history.list_read.is_none()
            && self.user_history.list_error.is_none()
            && let Some(query) = self.older_user_messages()
        {
            self.read_user_history(query, false, cx);
        }
    }

    fn read_user_history(&mut self, query: HistoryQuery, context: bool, cx: &mut Context<Self>) {
        let Some((node, frame)) = self.node.as_ref().zip(self.frame.as_ref()) else {
            return;
        };
        if self.session != self.transcript_session {
            return;
        }
        let session = self.session;
        let revision = self.navigation_revision;
        let read = node.read_message_history(frame.session_id.clone(), query.clone());
        let abort = AbortRead(read.abort_handle());
        let task = cx.spawn(async move |this, cx| {
            let result = read
                .await
                .unwrap_or_else(|_| Err(ClientError::Protocol("历史消息读取中断".into())));
            let _ = this.update(cx, |shell, cx| {
                if shell.session == session && shell.navigation_revision == revision {
                    shell.finish_history_read(query, context, result, cx);
                }
            });
        });
        if context {
            self.plugin_ui.close_message_menu();
            self.user_history.context_error = None;
            self.user_history.context_read = Some((task, abort));
        } else {
            self.user_history.list_error = None;
            self.user_history.list_read = Some((task, abort));
        }
        cx.notify();
    }

    fn finish_history_read(
        &mut self,
        query: HistoryQuery,
        context: bool,
        result: Result<HistoryPage, ClientError>,
        cx: &mut Context<Self>,
    ) {
        if context {
            self.user_history.context_read = None;
        } else {
            self.user_history.list_read = None;
        }
        match result {
            Ok(HistoryPage::Summaries(mut page)) => {
                if let Some(ListPage::Native(previous)) = self.user_history.list.take() {
                    let seen: HashSet<_> = page
                        .messages
                        .iter()
                        .map(|message| &message.entry_id)
                        .collect();
                    let tail = previous
                        .messages
                        .into_iter()
                        .filter(|message| !seen.contains(&message.entry_id))
                        .collect::<Vec<_>>();
                    page.messages.extend(tail);
                }
                self.user_history.list = Some(ListPage::Native(page));
                self.user_history
                    .list_scroll
                    .set_offset(gpui::point(px(0.0), px(0.0)));
            }
            Ok(HistoryPage::Earlier(page)) => {
                let before = page
                    .first_id
                    .filter(|_| page.has_more)
                    .map(HistoryQuery::Earlier);
                let page = Rc::new(ContextPage::new(
                    page.messages,
                    None,
                    before,
                    None,
                    false,
                    false,
                ));
                if context {
                    self.user_history.context = Some(page);
                } else {
                    match &mut self.user_history.list {
                        Some(ListPage::Legacy(pages)) => pages.insert(0, page),
                        list => *list = Some(ListPage::Legacy(vec![page])),
                    }
                    self.user_history
                        .list_scroll
                        .set_offset(gpui::point(px(0.0), px(0.0)));
                }
            }
            Ok(HistoryPage::Window(page)) => {
                let HistoryQuery::Window(query) = query else {
                    return;
                };
                let before = page.next_before_id.map(|before_id| {
                    HistoryQuery::Window(MessageWindowQuery {
                        before_id: Some(before_id),
                        leaf_id: page.leaf_id.clone(),
                        ..Default::default()
                    })
                });
                let after = page.next_after_id.map(|after_id| {
                    HistoryQuery::Window(MessageWindowQuery {
                        after_id: Some(after_id),
                        leaf_id: page.leaf_id,
                        ..Default::default()
                    })
                });
                let highlight = query.anchor_id.map(|id| {
                    let physical_id = page
                        .messages
                        .iter()
                        .find(|message| {
                            work_client::canonical_entry_id(message) == Some(id.as_str())
                        })
                        .and_then(work_viewmodel::transcript::message_id)
                        .unwrap_or(&id);
                    format!("user/{physical_id}")
                });
                let ends_at_latest_message = after.is_none();
                self.user_history.context = Some(Rc::new(ContextPage::new(
                    page.messages,
                    highlight,
                    before,
                    after,
                    ends_at_latest_message,
                    query.after_id.is_some(),
                )));
            }
            Err(error) => {
                if !context
                    && matches!(query, HistoryQuery::Summaries(_))
                    && unsupported(&error)
                    && self.user_history.list.is_none()
                    && let Some(before_id) = self
                        .frame
                        .as_ref()
                        .and_then(|frame| frame.message_page.first_id.clone())
                {
                    self.read_user_history(HistoryQuery::Earlier(before_id), false, cx);
                    return;
                }
                let message = if unsupported(&error) {
                    "当前节点无法读取更早的消息。".to_owned()
                } else {
                    format!("读取历史消息失败：{error}")
                };
                let failure = Some((query, message));
                if context {
                    self.user_history.context_error = failure;
                } else {
                    self.user_history.list_error = failure;
                }
            }
        }
        cx.notify();
    }

    fn history_ticks(&self) -> Vec<Tick> {
        let mut ticks = Vec::new();
        let mut loaded = HashSet::new();
        let live = self.session == self.transcript_session;
        if live {
            loaded.extend(
                self.transcript_history
                    .iter()
                    .filter_map(work_client::canonical_entry_id),
            );
        }
        match &self.user_history.list {
            Some(ListPage::Native(page)) => {
                ticks.extend(
                    page.messages
                        .iter()
                        .filter(|message| !loaded.contains(message.entry_id.as_str()))
                        .map(|message| Tick {
                            id: format!("native/{}", message.entry_id),
                            preview: preview(&message.preview, message.has_images),
                            target: Target::Native(message.entry_id.clone(), page.leaf_id.clone()),
                        }),
                );
            }
            Some(ListPage::Legacy(pages)) => {
                for (index, page) in pages.iter().rev().enumerate().rev() {
                    ticks.extend(page.rows.iter().filter_map(|row| {
                        let Row::User {
                            key,
                            text,
                            attachments,
                            ..
                        } = row
                        else {
                            return None;
                        };
                        Some(Tick {
                            id: format!("legacy/{index}/{key}"),
                            preview: preview(text, !attachments.is_empty()),
                            target: Target::Legacy(Rc::clone(page), key.clone()),
                        })
                    }));
                }
            }
            None => {}
        }
        if live {
            ticks.extend(self.rows.iter().filter_map(|row| {
                let Row::User {
                    key,
                    text,
                    attachments,
                    ..
                } = row
                else {
                    return None;
                };
                Some(Tick {
                    id: key.clone(),
                    preview: preview(text, !attachments.is_empty()),
                    target: Target::Live(key.clone()),
                })
            }));
        }
        ticks
    }

    pub(super) fn user_history_rail(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<(Div, Option<AnyElement>)> {
        if !self.user_history.open
            || self.session.is_none()
            || self.session != self.transcript_session
        {
            return None;
        }
        let ticks = self.history_ticks();
        let has_earlier = self.older_user_messages().is_some();
        let interactive = self.navigation_keyboard_enabled() && self.overlay.is_none();
        let history = &mut self.user_history;
        let busy = history.list_read.is_some();
        let failure = history.list_error.clone();
        if ticks.is_empty() && !has_earlier && failure.is_none() && !busy {
            return None;
        }
        let context = history.context.as_deref();
        let current = context
            .map_or(&self.reading, |page| &page.reading)
            .active_user();
        let active = current
            .as_deref()
            .and_then(|key| ticks.iter().position(|tick| tick.active(context, key)));
        let active_tick = active.map(|index| ticks[index].id.clone());
        if active_tick != history.active_tick {
            history.active_tick = active_tick;
            if let Some(index) = active {
                history.list_scroll.scroll_to_item(index);
            }
        }
        history
            .row_focus
            .resize_with(ticks.len(), || cx.focus_handle());
        let target = active.or_else(|| (!ticks.is_empty()).then_some(0));
        let selected = if !interactive {
            history.hovered = None;
            None
        } else if history.hovered.is_some() {
            history.tick_at(window.mouse_position())
        } else if self.reading_keyboard_focus {
            let focused = history
                .row_focus
                .iter()
                .position(|focus| focus.is_focused(window));
            if let Some(index) = focused
                && history.motion.as_ref().and_then(|motion| motion.target) != focused
            {
                history.list_scroll.scroll_to_item(index);
            }
            focused
        } else {
            None
        };
        let (center, strength) = history.animate_ticks(selected, window);
        let preview =
            selected.and_then(|index| self.history_tick_preview(index, &ticks[index], window));
        let palette = self.palette;
        let actions = div()
            .flex()
            .flex_col()
            .min_h_0()
            .when(busy, |rail| {
                rail.child(self.text("…", 12.0, palette.muted).h(px(24.0)))
            })
            .when_some(failure.filter(|_| !busy), |rail, (query, error)| {
                let label = format!("{} · {error}", self.tr("重试", "Retry"));
                rail.child(
                    self.navigation_tooltip(
                        self.navigation_control(self.button("history-retry-list", "!"), true)
                            .w(px(24.0))
                            .h(px(24.0))
                            .px_0()
                            .border_color(palette.line)
                            .on_click(cx.listener(move |shell, _, _, cx| {
                                if shell.user_history.list_read.is_none() {
                                    shell.read_user_history(query.clone(), false, cx);
                                }
                            })),
                        label,
                    ),
                )
            });
        let rail = div()
            .id("user-history-ticks")
            .overflow_y_scroll()
            .track_scroll(&self.user_history.list_scroll)
            .max_h(px(TICK_HEIGHT * 10.0))
            .min_h(px(if has_earlier { TICK_HEIGHT } else { 0.0 }))
            .w(px(30.0))
            .when(interactive && has_earlier, |rail| {
                rail.on_scroll_wheel(cx.listener(
                    |shell, event: &gpui::ScrollWheelEvent, window, cx| {
                        let delta = event.delta.pixel_delta(window.line_height());
                        if delta.y > px(0.0)
                            && delta.y >= delta.x.abs()
                            && shell.user_history.list_scroll.offset().y + delta.y >= px(0.0)
                        {
                            shell.load_older_user_ticks(cx);
                        }
                    },
                ))
            })
            .on_hover(cx.listener(|shell, hovered, _, cx| {
                if !hovered && shell.user_history.hovered.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|shell, event: &gpui::MouseMoveEvent, _, cx| {
                let history = &mut shell.user_history;
                let hovered = if event.dragging() {
                    None
                } else {
                    history.tick_at(event.position)
                };
                if history.hovered != hovered {
                    history.hovered = hovered;
                    cx.notify();
                }
            }))
            .children(ticks.into_iter().enumerate().map(|(index, tick)| {
                let proximity = (1.0 - (index as f32 - center).abs() / 3.0).max(0.0);
                let emphasis = strength * proximity.powi(2);
                let active = active == Some(index);
                let base_width = if active { 13.0 } else { 6.0 };
                let color = if active {
                    palette.text
                } else {
                    palette.muted.blend(palette.text.opacity(emphasis))
                };
                let mark = div()
                    .rounded(px(1.0))
                    .w(px(base_width + (24.0 - base_width) * emphasis))
                    .h(px(2.0))
                    .bg(color);
                self.history_tick(index, tick, mark, target == Some(index), cx)
            }));
        Some((
            div()
                .flex()
                .flex_none()
                .w(px(HISTORY_RAIL_WIDTH))
                .min_h_0()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("user-history-rail")
                        .track_focus(&self.user_history.scope)
                        .flex()
                        .flex_col()
                        .max_h_full()
                        .min_h_0()
                        .py_2()
                        .child(actions)
                        .child(rail),
                ),
            preview,
        ))
    }

    fn history_tick_preview(
        &self,
        index: usize,
        tick: &Tick,
        window: &Window,
    ) -> Option<AnyElement> {
        let history = &self.user_history;
        let rail = history.list_scroll.bounds();
        let y =
            history.list_scroll.bounds_for_item(index)?.center().y + history.list_scroll.offset().y;
        if y < rail.top() || y > rail.bottom() {
            return None;
        }
        let reply = match &tick.target {
            Target::Live(key) => reply_summary(&self.rows, key),
            Target::Legacy(page, key) => reply_summary(&page.rows, key),
            Target::Native(id, _) => history.context.as_ref().and_then(|page| {
                let message = page
                    .messages
                    .iter()
                    .find(|message| work_client::canonical_entry_id(message) == Some(id))?;
                let key = work_viewmodel::transcript::message_id(message).unwrap_or(id);
                reply_summary(&page.rows, &format!("user/{key}"))
            }),
        };
        let palette = self.palette;
        let width =
            (window.viewport_size().width - rail.right() - px(16.0)).clamp(px(160.0), px(320.0));
        let card = div()
            .w(width)
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py(px(7.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(palette.strong_line)
            .bg(palette.subtle)
            .shadow_md()
            .child(
                self.text(tick.preview.clone(), 13.0, palette.text)
                    .line_clamp(2)
                    .font_weight(FontWeight::MEDIUM),
            )
            .when_some(reply, |card, reply| {
                card.child(self.text(reply, 12.0, palette.muted).line_clamp(3))
            })
            .with_animation(
                "history-preview",
                Animation::new(RAIL_ANIMATION),
                |card, progress| card.opacity(1.0 - (1.0 - progress).powi(3)),
            );
        Some(
            deferred(
                anchored()
                    .position(point(rail.right() + px(6.0), y - px(16.0)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(card),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn history_tick(
        &self,
        index: usize,
        tick: Tick,
        mark: Div,
        tab_stop: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        self.navigation_control(
            self.button_frame(gpui::SharedString::from(format!(
                "user-history-tick/{}",
                tick.id
            ))),
            true,
        )
        .track_focus(
            &self.user_history.row_focus[index]
                .clone()
                .tab_stop(tab_stop && self.navigation_keyboard_enabled()),
        )
        .w_full()
        .h(px(TICK_HEIGHT))
        .pl(px(2.0))
        .pr_0()
        .justify_start()
        .rounded(px(4.0))
        .child(mark)
        .on_key_down(
            cx.listener(move |shell, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let history = &shell.user_history;
                let last = history.row_focus.len().saturating_sub(1);
                let next = match event.keystroke.key.as_str() {
                    "up" => index.saturating_sub(1),
                    "down" => (index + 1).min(last),
                    "home" => 0,
                    "end" => last,
                    _ => return,
                };
                if let Some(focus) = history.row_focus.get(next) {
                    focus.focus(window);
                    history.list_scroll.scroll_to_item(next);
                    shell.user_history.hovered = None;
                    shell.reading_keyboard_focus = true;
                }
                if index == 0 && event.keystroke.key == "up" {
                    shell.load_older_user_ticks(cx);
                }
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_click(
            cx.listener(move |shell, event: &gpui::ClickEvent, window, cx| {
                shell.reading_keyboard_focus = event.mouse_position().is_none();
                shell.user_history.hovered = None;
                match &tick.target {
                    Target::Live(key) => shell.jump_to_live_user(key.clone(), window, cx),
                    Target::Native(id, leaf) => {
                        shell.open_native_user(id.clone(), leaf.clone(), window, cx)
                    }
                    Target::Legacy(page, key) => {
                        shell.plugin_ui.close_message_menu();
                        shell.user_history.clear_context();
                        shell.user_history.context =
                            Some(Rc::new(ContextPage::select_legacy(page, key.clone())));
                        shell.transcript_focus.focus(window);
                        cx.notify();
                    }
                }
            }),
        )
    }

    fn history_action(&self, id: &'static str, label: &str) -> gpui::Stateful<Div> {
        self.navigation_control(self.button(id, label), true)
    }

    pub(super) fn history_context_bar(&self, cx: &mut Context<Self>) -> Div {
        let history = &self.user_history;
        let busy = history.context_read.is_some();
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .flex_none()
            .border_b_1()
            .border_color(palette.line)
            .px_3()
            .py_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        self.text("历史消息", 13.0, palette.text)
                            .font_weight(FontWeight::MEDIUM)
                            .flex_1(),
                    )
                    .when(busy, |bar| {
                        bar.child(self.text("正在读取…", 12.0, palette.muted))
                    })
                    .when_some(history.context.as_deref().filter(|_| !busy), |bar, page| {
                        bar.children(
                            [
                                ("history-context-before", "上一页", &page.before),
                                ("history-context-after", "下一页", &page.after),
                            ]
                            .into_iter()
                            .filter_map(|(id, label, query)| {
                                let query = query.clone()?;
                                Some(self.history_action(id, label).on_click(cx.listener(
                                    move |shell, _, window, cx| {
                                        shell.transcript_focus.focus(window);
                                        shell.read_user_history(query.clone(), true, cx);
                                    },
                                )))
                            }),
                        )
                    })
                    .when_some(history.context_error.as_ref(), |bar, (query, _)| {
                        let query = query.clone();
                        bar.child(
                            self.history_action("history-context-retry", "重试")
                                .on_click(cx.listener(move |shell, _, window, cx| {
                                    shell.transcript_focus.focus(window);
                                    shell.read_user_history(query.clone(), true, cx);
                                })),
                        )
                    })
                    .child(
                        self.history_action("history-back-to-live", "回到最新消息")
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.plugin_ui.close_message_menu();
                                shell.user_history.clear_context();
                                shell.user_history.live_highlight = None;
                                let scroll = &shell.transcript_scroll;
                                shell.reading.scroll_to(scroll, -scroll.max_offset().height);
                                scroll.scroll_to_bottom();
                                shell.transcript_focus.focus(window);
                                cx.notify();
                            })),
                    ),
            )
            .when_some(history.context_error.as_ref(), |bar, (_, error)| {
                bar.child(self.text(error.clone(), 12.0, palette.danger).py_1())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::preview;

    #[test]
    fn previews_bound_multiline_and_attachment_messages() {
        assert_eq!(preview("多行\n 引用\t示例", false), "多行 引用 示例");
        assert_eq!(preview("\n", true), "附件消息");
        assert_eq!(preview(&"中".repeat(110), false).chars().count(), 110);
        assert!(preview(&"中".repeat(111), false).ends_with('…'));
    }
}
