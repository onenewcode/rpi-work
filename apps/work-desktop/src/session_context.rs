//! Read-only facts about the selected session.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use work_core::{ConnectionState, RunPhase};

use gpui::{
    Context, FocusHandle, FontWeight, ScrollHandle, Task, Window, div, point, prelude::*, px,
    relative,
};
use work_client::{RuntimeState, canonical_entry_id};
use work_viewmodel::observability::metrics::{
    Context as Usage, MessageUsage, Metrics, grouped, percent,
};

use super::Shell;
use crate::data::AbortRead;

#[derive(Default)]
pub(super) struct RunTiming {
    start: Option<Instant>,
    elapsed: Option<Duration>,
}

impl RunTiming {
    pub(super) fn observe(&mut self, event: &str, now: Instant) {
        match event {
            "operation_accepted" => self.elapsed = None,
            "agent_start" => {
                self.start.get_or_insert(now);
                self.elapsed = None;
            }
            "agent_settled" => self.elapsed = self.start.take().map(|start| now - start),
            "connection_reconnecting" | "resync_required" | "connection_online" => {
                *self = Self::default();
            }
            _ => {}
        }
    }

    pub(super) fn duration(&self) -> Option<Duration> {
        self.elapsed
    }

    pub(super) fn running_duration(&self) -> Option<Duration> {
        self.start.map(|start| start.elapsed())
    }

    pub(super) fn elapsed(&self) -> Option<String> {
        self.elapsed.map(format_run_duration)
    }
}

pub(super) fn format_run_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        0 => format!("{} ms", duration.as_millis().max(1)),
        1..60 => format!("{:.1} s", duration.as_secs_f64()),
        _ => format!("{} 分 {:02} 秒", seconds / 60, seconds % 60),
    }
}

fn session_age(created_at: u64, now: u64) -> Option<Duration> {
    (created_at > 0)
        .then(|| now.checked_sub(created_at).map(Duration::from_millis))
        .flatten()
}

pub(super) struct Panel {
    pub(super) open: bool,
    clock: Option<Task<()>>,
    close: FocusHandle,
    scroll: ScrollHandle,
    read: Option<(Task<()>, AbortRead)>,
    prefix_read: Option<(Task<()>, AbortRead)>,
    prefix: Option<(String, Option<MessageUsage>)>,
    window_read: Option<(Task<()>, AbortRead)>,
    model_window: Option<(String, String, Option<u64>)>,
    runtime: Option<RuntimeState>,
    compaction_active: Option<bool>,
}

pub(super) enum UsageSource {
    Runtime,
    SessionMessages,
    LoadedMessages,
}

impl Panel {
    pub(super) fn new(cx: &Context<Shell>) -> Self {
        Self {
            open: false,
            clock: None,
            close: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            read: None,
            prefix_read: None,
            prefix: None,
            window_read: None,
            model_window: None,
            runtime: None,
            compaction_active: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.open = false;
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        self.clear_observation();
    }

    pub(super) fn clear_observation(&mut self) {
        self.read = None;
        self.prefix_read = None;
        self.prefix = None;
        self.window_read = None;
        self.model_window = None;
        self.runtime = None;
        self.compaction_active = None;
    }

    pub(super) fn observe_compaction(
        &mut self,
        active: Option<bool>,
        phase: &RunPhase,
        event: &str,
    ) {
        if let Some(active) = active {
            self.compaction_active = Some(active);
        } else if event == "agent_settled" || *phase == RunPhase::Cancelling {
            self.compaction_active = Some(false);
        }
    }
}

impl Shell {
    pub(super) fn start_session_clock(&mut self, cx: &mut Context<Self>) {
        self.session_context.clock = self.session.map(|_| {
            let executor = cx.background_executor().clone();
            cx.spawn(async move |shell, cx| {
                loop {
                    executor.timer(Duration::from_secs(30)).await;
                    if shell.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
        });
    }

    pub(super) fn session_total_time(&self) -> Option<String> {
        let created_at = self.snapshot.sessions.get(self.session?)?.created_at;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis();
        let minutes = session_age(created_at, u64::try_from(now).ok()?)?.as_secs() / 60;
        let days = minutes / (24 * 60);
        let hours = minutes / 60 % 24;
        let minute = minutes % 60;
        let h = self.tr(" 小时", " h");
        let m = self.tr(" 分", " min");
        Some(match (days, hours, minute) {
            (0, 0, 0) => self.tr("不足 1 分", "<1 min").into(),
            (0, 0, minute) => format!("{minute}{m}"),
            (0, hours, minute) => format!("{hours}{h} {minute}{m}"),
            (days, hours, _) => format!("{days}{} {hours}{h}", self.tr(" 天", " d")),
        })
    }

    pub(super) fn last_measured_context(&self) -> Option<f64> {
        self.session
            .filter(|_| self.session == self.transcript_session)
            .and_then(|_| Usage::last_measured(&self.transcript_history))
    }

    pub(super) fn current_context_label(&self, usage: &Usage) -> &'static str {
        if usage.estimated {
            self.tr(
                "当前上下文占用（估算）",
                "Current context usage (estimated)",
            )
        } else {
            self.tr("当前上下文占用", "Current context usage")
        }
    }

    fn latest_runtime_state(&self) -> Option<&RuntimeState> {
        self.session_context.runtime.as_ref().or_else(|| {
            self.composer_config
                .observed
                .as_ref()
                .map(|observed| &observed.runtime)
        })
    }

    pub(super) fn session_is_compacting(&self) -> bool {
        let Some(frame) = self.frame.as_ref() else {
            return false;
        };
        if frame.projection.connection != ConnectionState::Online
            || frame.projection.phase == RunPhase::Cancelling
        {
            return false;
        }
        let manual = self.drafts.get(&self.draft_key()).is_some_and(|draft| {
            let pending = draft.pending();
            draft.request_kind() == Some("compact")
                && (pending.submitting || pending.awaiting_reply)
        });
        manual
            || self.session_context.compaction_active.unwrap_or_else(|| {
                self.latest_runtime_state()
                    .and_then(|runtime| runtime.active_operation.as_ref())
                    .and_then(|operation| operation["kind"].as_str())
                    == Some("compaction")
            })
    }

    pub(super) fn composer_usage(&self) -> (Usage, Metrics, UsageSource) {
        if self.node.is_none() && self.session.is_some() && self.session == self.transcript_session
        {
            return (
                self.snapshot.context.clone(),
                self.snapshot.metrics.clone(),
                UsageSource::Runtime,
            );
        }
        let runtime = self.latest_runtime_state();
        let mut context = Usage::reported(runtime.and_then(|state| state.context.as_ref()));
        if context.window.is_none()
            && let Some((provider, model, Some(window))) = &self.session_context.model_window
            && runtime.is_some_and(|state| {
                state.provider.as_ref() == Some(provider) && state.model_id.as_ref() == Some(model)
            })
        {
            context.window = Some(*window as f64);
            context.percent = context.percent_for(context.tokens);
        }
        let reported = Metrics::session(runtime.and_then(|state| state.stats.as_ref()));
        if let Some(frame) = self.frame.as_ref() {
            let prefix = self
                .session_context
                .prefix
                .as_ref()
                .filter(|(before, _)| {
                    frame.message_page.has_more
                        && frame.history.first().and_then(canonical_entry_id)
                            == Some(before.as_str())
                })
                .and_then(|(_, usage)| usage.as_ref());
            let mut messages = prefix.cloned().unwrap_or_default();
            let source = if prefix.is_some() {
                messages.extend(&frame.history);
                UsageSource::SessionMessages
            } else {
                messages.extend(&self.transcript_history);
                if self.earlier_history.has_more(frame) {
                    UsageSource::LoadedMessages
                } else {
                    UsageSource::SessionMessages
                }
            };
            let messages = messages.into_metrics();
            if reported.undercounts(&messages) {
                return (context, messages, source);
            }
        }
        (context, reported, UsageSource::Runtime)
    }

    fn refresh_usage_history(&mut self, cx: &mut Context<Self>) {
        let Some((node, frame)) = self.node.as_ref().zip(self.frame.as_ref()) else {
            return;
        };
        let Some(before) = frame.message_page.first_id.as_ref().filter(|before| {
            frame.history.first().and_then(canonical_entry_id) == Some(before.as_str())
        }) else {
            return;
        };
        if frame.projection.connection != ConnectionState::Online
            || !self.earlier_history.has_more(frame)
            || !frame
                .access
                .as_ref()
                .is_some_and(|access| access.supports_command("get_messages"))
            || self
                .session_context
                .prefix
                .as_ref()
                .is_some_and(|(key, _)| key == before)
        {
            return;
        }
        let reported = Metrics::session(
            self.latest_runtime_state()
                .and_then(|state| state.stats.as_ref()),
        );
        let mut loaded = MessageUsage::default();
        loaded.extend(&self.transcript_history);
        if reported.has_token_usage() && !reported.undercounts(&loaded.into_metrics()) {
            return;
        }
        let before = before.clone();
        let read = node.read_usage_prefix(frame.session_id.clone(), before.clone());
        let abort = AbortRead(read.abort_handle());
        self.session_context.prefix = Some((before.clone(), None));
        let display = cx.spawn(async move |this, cx| {
            let usage = read.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |shell, cx| {
                shell.session_context.prefix_read = None;
                shell.session_context.prefix = usage.map(|usage| (before, usage));
                cx.notify();
            });
        });
        self.session_context.prefix_read = Some((display, abort));
    }

    fn refresh_model_context_window(&mut self, cx: &mut Context<Self>) {
        let (Some(node), Some(frame), Some(state)) = (
            self.node.as_ref(),
            self.frame.as_ref(),
            self.latest_runtime_state(),
        ) else {
            return;
        };
        if Usage::reported(state.context.as_ref()).window.is_some()
            || !frame
                .access
                .as_ref()
                .is_some_and(|access| access.supports_command("get_available_models"))
        {
            return;
        }
        let Some((provider, model)) = state.provider.clone().zip(state.model_id.clone()) else {
            return;
        };
        if self
            .session_context
            .model_window
            .as_ref()
            .is_some_and(|(p, m, _)| p == &provider && m == &model)
        {
            return;
        }
        let read = node.read_model_context_window(
            frame.session_id.clone(),
            provider.clone(),
            model.clone(),
        );
        let abort = AbortRead(read.abort_handle());
        self.session_context.model_window = Some((provider.clone(), model.clone(), None));
        let display = cx.spawn(async move |this, cx| {
            let window = read.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |shell, cx| {
                shell.session_context.window_read = None;
                shell.session_context.model_window = window.map(|window| (provider, model, window));
                cx.notify();
            });
        });
        self.session_context.window_read = Some((display, abort));
    }

    pub(super) fn refresh_session_usage(&mut self, cx: &mut Context<Self>) {
        let Some((node, frame)) = self.node.as_ref().zip(self.frame.as_ref()) else {
            return;
        };
        if frame.projection.connection != ConnectionState::Online {
            return;
        }
        if !frame
            .access
            .as_ref()
            .is_some_and(|access| access.supports_command("get_state"))
        {
            self.refresh_usage_history(cx);
            return;
        }
        let read = node.read_runtime_state(frame.session_id.clone());
        let abort = AbortRead(read.abort_handle());
        let display = cx.spawn(async move |this, cx| {
            let runtime = read.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |shell, cx| {
                shell.session_context.read = None;
                if let Some(runtime) = runtime {
                    shell.session_context.runtime = Some(runtime);
                    cx.notify();
                }
                shell.refresh_model_context_window(cx);
                shell.refresh_usage_history(cx);
            });
        });
        self.session_context.read = Some((display, abort));
    }

    pub(super) fn open_session_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_none()
            || !self.navigation_keyboard_enabled()
            || self.composer_is_marked()
        {
            return;
        }
        self.close_resource_catalog();
        self.project_menu = None;
        self.close_session_filter_menu();
        self.composer_config.close_menu();
        self.browser.restore_composer_focus();
        self.input_dragging = false;
        self.session_context.open = true;
        self.session_context.close.focus(window);
        self.refresh_session_usage(cx);
        cx.notify();
    }

    fn close_session_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session_context.open = false;
        self.session_context
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.focus_composer(window);
        cx.notify();
    }

    pub(super) fn session_context_dialog(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette;
        let missing = "—";
        let runtime = self.latest_runtime_state();
        let (usage, metrics, source) = self.composer_usage();
        let history = if self.node.is_none() && self.session == self.transcript_session {
            Some(self.snapshot.history.as_slice())
        } else {
            self.frame.as_ref().map(|frame| frame.history.as_slice())
        };
        let turns = history.map(|history| {
            history
                .iter()
                .filter(|message| message["role"] == "user")
                .count()
        });
        let model = runtime.and_then(|state| state.model_id.as_deref());
        let model = match (model, runtime.and_then(|state| state.provider.as_deref())) {
            (Some(model), Some(provider)) => format!("{provider} · {model}"),
            (Some(model), None) => model.to_owned(),
            _ => missing.into(),
        };
        let location = self.navigation_node_label();
        let measured = self.last_measured_context();
        let context = (usage.tokens.is_some()
            || usage.window.is_some()
            || usage.percent.is_some()
            || measured.is_some())
        .then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .rounded(px(8.0))
                .bg(palette.subtle)
                .px(px(10.0))
                .py(px(8.0))
                .child(self.context_fact(
                    self.tr("模型上下文窗口", "Model context window"),
                    grouped(usage.window),
                ))
                .child(self.context_fact(self.current_context_label(&usage), grouped(usage.tokens)))
                .child(self.context_fact(
                    self.tr(
                        "实际用量（最近一次模型请求）",
                        "Measured usage (latest model request)",
                    ),
                    grouped(measured),
                ))
                .when_some(usage.percent, |card, used| {
                    card.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(4.0))
                                    .rounded_full()
                                    .overflow_hidden()
                                    .bg(palette.strong_line)
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(used.min(100.0) as f32 / 100.0))
                                            .bg(palette.muted),
                                    ),
                            )
                            .child(self.text(format!("{used:.1}%"), 12.0, palette.text)),
                    )
                })
        });
        let counters = [
            ("输入（含缓存）", metrics.input),
            ("输出", metrics.output),
            ("缓存读取", metrics.cached),
            ("缓存写入", metrics.writes),
            ("总计", metrics.total),
        ];
        let token_usage =
            counters.iter().any(|(_, value)| value.is_some()) || metrics.cache_percent.is_some();
        let timing = self.run_timing.elapsed();
        let session_total = self.session_total_time();
        let fields = [
            (
                "项目",
                self.project
                    .map_or(missing, |index| self.snapshot.projects[index].name.as_str())
                    .to_owned(),
            ),
            ("执行位置", location),
            ("模型", model),
            (
                "推理强度",
                runtime
                    .and_then(|state| state.thinking_level.as_deref())
                    .map_or(missing, |level| self.thinking_label(level))
                    .to_owned(),
            ),
            (
                "消息轮次",
                turns.map_or_else(|| missing.into(), |count| count.to_string()),
            ),
            (
                "后续消息",
                self.queue
                    .pending_count()
                    .map_or_else(|| missing.into(), |count| count.to_string()),
            ),
            ("权限", "节点未报告".into()),
        ];
        div()
            .id("session-context-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::rgba(0x00000030))
            .flex()
            .items_center()
            .justify_center()
            .p_3()
            .capture_key_down(
                cx.listener(|shell, event: &gpui::KeyDownEvent, window, cx| {
                    let modifiers = event.keystroke.modifiers;
                    match event.keystroke.key.as_str() {
                        "escape" if !modifiers.modified() => {
                            shell.close_session_context(window, cx)
                        }
                        "tab" if !modifiers.alt && !modifiers.control && !modifiers.platform => {
                            shell.session_context.close.focus(window)
                        }
                        key @ ("up" | "down" | "pageup" | "pagedown" | "home" | "end")
                            if !modifiers.modified() =>
                        {
                            let scroll = &shell.session_context.scroll;
                            let offset = scroll.offset();
                            let bottom = -scroll.max_offset().height;
                            let line = px(24.0);
                            let page = (scroll.bounds().size.height - line).max(line);
                            let y = match key {
                                "up" => offset.y + line,
                                "down" => offset.y - line,
                                "pageup" => offset.y + page,
                                "pagedown" => offset.y - page,
                                "home" => px(0.0),
                                _ => bottom,
                            };
                            scroll.set_offset(point(offset.x, y.clamp(bottom, px(0.0))));
                            window.refresh();
                            window.prevent_default();
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .id("session-context-dialog")
                    .tab_group()
                    .w_full()
                    .max_w(px(450.0))
                    .max_h((window.viewport_size().height - px(24.0)).min(px(490.0)))
                    .flex()
                    .flex_col()
                    .p(px(15.0))
                    .rounded(px(14.0))
                    .bg(palette.bg)
                    .border_1()
                    .border_color(palette.line)
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_none()
                            .mb_2()
                            .child(
                                self.text("会话上下文", 16.0, palette.text)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                self.navigation_tooltip(
                                    self.icon_button("close-session-context", "x", 32.0),
                                    "关闭上下文",
                                )
                                .track_focus(&self.session_context.close)
                                .tab_index(0)
                                .focus(|button| button.bg(palette.hover))
                                .on_click(cx.listener(
                                    |shell, _, window, cx| shell.close_session_context(window, cx),
                                )),
                            ),
                    )
                    .child(
                        div()
                            .id("session-context-fields")
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.session_context.scroll)
                            .children(context)
                            .when(token_usage, |body| {
                                body.child(
                                    div()
                                        .mt(px(10.0))
                                        .pb(px(4.0))
                                        .flex()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            self.text("Token 用量", 12.0, palette.text)
                                                .font_weight(FontWeight::SEMIBOLD),
                                        )
                                        .child(self.text(
                                            match source {
                                                UsageSource::Runtime => "会话累计",
                                                UsageSource::SessionMessages => "按会话消息统计",
                                                UsageSource::LoadedMessages => {
                                                    "已加载消息的部分统计"
                                                }
                                            },
                                            11.0,
                                            palette.muted,
                                        )),
                                )
                                .children(
                                    counters
                                        .chunks(2)
                                        .filter(|pair| {
                                            pair.iter().any(|(_, value)| value.is_some())
                                        })
                                        .map(|pair| {
                                            div().flex().gap_3().children(pair.iter().map(
                                                |(label, value)| {
                                                    div().flex_1().min_w_0().when_some(
                                                        *value,
                                                        |item, value| {
                                                            item.child(self.context_fact(
                                                                label,
                                                                grouped(Some(value)),
                                                            ))
                                                        },
                                                    )
                                                },
                                            ))
                                        }),
                                )
                                .when_some(
                                    metrics.cache_percent,
                                    |body, ratio| {
                                        body.child(
                                            self.context_fact("缓存命中率", percent(Some(ratio))),
                                        )
                                    },
                                )
                            })
                            .child(self.context_fact(
                                self.tr(
                                    "会话总时间（创建至今）",
                                    "Total session time (since creation)",
                                ),
                                session_total.unwrap_or_else(|| missing.into()),
                            ))
                            .when_some(timing, |body, elapsed| {
                                body.child(self.context_fact("最近一轮耗时（桌面观测）", elapsed))
                            })
                            .child(
                                self.text("会话信息", 12.0, palette.text)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .mt(px(10.0))
                                    .pb(px(4.0)),
                            )
                            .children(
                                fields
                                    .into_iter()
                                    .map(|(label, value)| self.context_fact(label, value)),
                            ),
                    ),
            )
    }

    fn context_fact(&self, label: &str, value: String) -> impl IntoElement {
        let palette = self.palette;
        div()
            .flex()
            .justify_between()
            .gap_2()
            .py(px(5.0))
            .border_t_1()
            .border_color(palette.line)
            .child(self.text(label.to_owned(), 12.0, palette.muted).flex_none())
            .child(self.text(value, 12.0, palette.text).min_w_0().text_right())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_total_time_uses_creation_and_rejects_invalid_timestamps() {
        assert_eq!(session_age(5_000, 65_000), Some(Duration::from_secs(60)));
        assert_eq!(session_age(5_000, 5_000), Some(Duration::ZERO));
        assert_eq!(session_age(0, 65_000), None);
        assert_eq!(session_age(65_000, 5_000), None);
    }

    #[test]
    fn loaded_usage_omits_a_ratio_for_incomplete_input_data() {
        let mut usage = MessageUsage::default();
        usage.extend(&[
            serde_json::json!({"role":"assistant", "usage":{"input":8,"output":1,"cacheRead":4,"cacheWrite":0}}),
            serde_json::json!({"role":"assistant", "usage":{"output":8,"cacheRead":6}}),
        ]);
        let metrics = usage.into_metrics();
        assert_eq!(metrics.cached, Some(10.0));
        assert_eq!(metrics.output, Some(9.0));
        assert_eq!(metrics.cache_percent, None);
    }

    #[test]
    fn loaded_usage_sums_only_assistant_messages() {
        let mut usage = MessageUsage::default();
        usage.extend(&[
            serde_json::json!({"role":"assistant", "usage":{"input":10,"output":2,"cacheRead":20,"cacheWrite":4}}),
        ]);
        usage.extend(&[
            serde_json::json!({"message":{"role":"assistant", "usage":{"input":6,"output":3,"cacheRead":40,"cacheWrite":0}}}),
            serde_json::json!({"role":"user", "usage":{"output":500}}),
        ]);
        let metrics = usage.into_metrics();
        assert_eq!(metrics.input, Some(80.0));
        assert_eq!(metrics.output, Some(5.0));
        assert_eq!(metrics.cached, Some(60.0));
        assert_eq!(metrics.writes, Some(4.0));
        assert_eq!(metrics.total, Some(85.0));
        assert_eq!(metrics.cache_percent, Some(75.0));
    }

    #[test]
    fn elapsed_requires_start_and_settlement_on_the_same_connection() {
        let start = Instant::now();
        let end = start + Duration::from_millis(2400);
        let mut timing = RunTiming::default();
        timing.observe("agent_settled", end);
        assert_eq!(timing.elapsed(), None);

        timing.observe("agent_start", start);
        timing.observe("agent_start", start + Duration::from_secs(1));
        timing.observe("agent_end", end);
        assert_eq!(timing.elapsed(), None);
        timing.observe("agent_settled", end);
        assert_eq!(timing.elapsed().as_deref(), Some("2.4 s"));
        timing.observe("operation_accepted", end);
        assert_eq!(timing.elapsed(), None);

        timing.observe("agent_start", start);
        timing.observe("connection_reconnecting", end);
        timing.observe("connection_online", end);
        timing.observe("agent_settled", end);
        assert_eq!(timing.elapsed(), None);
    }
}
