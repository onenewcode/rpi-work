use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{Context, Task};
use work_core::{ConnectionState, MessageBlock, RunPhase, ToolStatus};

use super::Shell;
use crate::data::SessionFrame;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolTiming {
    Running(Option<Instant>),
    Finished(Duration),
}

impl ToolTiming {
    pub(super) fn duration(self, now: Instant) -> Option<Duration> {
        match self {
            Self::Running(start) => Some(now.saturating_duration_since(start?)),
            Self::Finished(elapsed) => Some(elapsed),
        }
    }
}

pub(super) fn format_elapsed(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds < 60 {
        format!("{:.1}s", elapsed.as_secs_f64())
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[derive(Default)]
pub(super) struct ToolTimings {
    running: HashMap<String, Option<Instant>>,
    finished: HashMap<String, Duration>,
    clock: Option<Task<()>>,
}

impl ToolTimings {
    pub(super) fn observe(&mut self, frame: &SessionFrame) {
        let run = &frame.projection;
        if run.connection != ConnectionState::Online
            || matches!(run.phase, RunPhase::Ready | RunPhase::Settled(_))
        {
            self.running.clear();
            return;
        }
        match (frame.event.as_str(), &frame.tool_call_id) {
            ("" | "connection_online", _) => {
                for block in &run.blocks {
                    if let MessageBlock::ToolCall {
                        id,
                        status: ToolStatus::Running,
                        ..
                    } = block
                        && !self.finished.contains_key(id)
                    {
                        self.running.entry(id.clone()).or_insert(None);
                    }
                }
            }
            ("tool_execution_start", Some(id)) if !self.finished.contains_key(id) => {
                self.running
                    .entry(id.clone())
                    .or_insert(Some(frame.observed_at));
            }
            ("tool_execution_end", Some(id)) => {
                if let Some(start) = self.running.remove(id).flatten() {
                    let elapsed = frame.observed_at.saturating_duration_since(start);
                    self.finished.insert(id.clone(), elapsed);
                }
            }
            _ => {}
        }
    }

    pub(super) fn get(&self, id: &str) -> Option<ToolTiming> {
        self.running
            .get(id)
            .copied()
            .map(ToolTiming::Running)
            .or_else(|| self.finished.get(id).copied().map(ToolTiming::Finished))
    }

    pub(super) fn any_running(&self) -> bool {
        !self.running.is_empty()
    }

    pub(super) fn running_detail<'a>(
        &self,
        tools: impl Iterator<Item = (&'a str, &'a str)>,
        now: Instant,
    ) -> String {
        tools
            .map(|(id, name)| {
                let elapsed = self.running.get(id).copied().flatten().map_or_else(
                    || "—".into(),
                    |start| format_elapsed(now.saturating_duration_since(start)),
                );
                format!("{elapsed} {name}")
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }

    pub(super) fn refresh_elapsed(&mut self, cx: &Context<Shell>) {
        if !self.running.values().any(Option::is_some) {
            self.clock = None;
        } else if self.clock.is_none() {
            let executor = cx.background_executor().clone();
            self.clock = Some(cx.spawn(async move |shell, cx| {
                loop {
                    executor.timer(Duration::from_millis(250)).await;
                    if shell.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use work_core::{RunProjection, SettlementOutcome};

    fn frame(now: Instant) -> SessionFrame {
        let mut projection = RunProjection::new("session");
        projection.phase = RunPhase::Tool;
        SessionFrame {
            session_id: "session".into(),
            history: Default::default(),
            message_page: Default::default(),
            projection,
            access: None,
            dialogs: vec![],
            pending_resume: false,
            event: String::new(),
            tool_call_id: None,
            compaction_active: None,
            observed_at: now,
        }
    }

    fn observe(
        timing: &mut ToolTimings,
        frame: &mut SessionFrame,
        event: &str,
        id: &str,
        at: Instant,
    ) {
        frame.event = event.into();
        frame.tool_call_id = Some(id.into());
        frame.observed_at = at;
        timing.observe(frame);
    }

    #[test]
    fn parallel_tools_keep_their_own_start_and_end() {
        let start = Instant::now();
        let mut frame = frame(start);
        let mut timings = ToolTimings::default();
        let before = start + Duration::from_secs(1);
        let end = start + Duration::from_millis(1500);
        observe(&mut timings, &mut frame, "tool_execution_start", "a", start);
        observe(
            &mut timings,
            &mut frame,
            "tool_execution_start",
            "a",
            before,
        );
        observe(
            &mut timings,
            &mut frame,
            "tool_execution_start",
            "b",
            before,
        );
        observe(
            &mut timings,
            &mut frame,
            "tool_execution_end",
            "orphan",
            end,
        );
        observe(&mut timings, &mut frame, "tool_execution_end", "b", end);
        assert_eq!(timings.get("a"), Some(ToolTiming::Running(Some(start))));
        assert_eq!(
            timings.running_detail([("a", "bash"), ("b", "read")].into_iter(), before),
            "1.0s bash · — read"
        );
        assert_eq!(timings.get("orphan"), None);
        assert_eq!(
            timings.get("b"),
            Some(ToolTiming::Finished(Duration::from_millis(500)))
        );
        observe(&mut timings, &mut frame, "tool_execution_end", "a", end);
        observe(
            &mut timings,
            &mut frame,
            "tool_execution_end",
            "a",
            end + Duration::from_secs(1),
        );
        assert_eq!(
            timings.get("a"),
            Some(ToolTiming::Finished(Duration::from_millis(1500)))
        );
        assert!(!timings.any_running());
    }

    #[test]
    fn reconnect_and_settlement_do_not_invent_missing_tool_endpoints() {
        let start = Instant::now();
        let mut frame = frame(start);
        let mut timings = ToolTimings::default();
        observe(
            &mut timings,
            &mut frame,
            "tool_execution_start",
            "running",
            start,
        );
        frame.projection.connection = ConnectionState::Reconnecting;
        timings.observe(&frame);
        assert!(!timings.any_running());
        assert_eq!(timings.get("running"), None);

        frame.projection.connection = ConnectionState::Online;
        frame.event = "connection_online".into();
        frame.projection.blocks.push(MessageBlock::ToolCall {
            id: "running".into(),
            name: "read".into(),
            arguments: String::new(),
            output: String::new(),
            status: ToolStatus::Running,
        });
        timings.observe(&frame);
        assert_eq!(timings.get("running"), Some(ToolTiming::Running(None)));
        observe(
            &mut timings,
            &mut frame,
            "tool_execution_start",
            "second",
            start,
        );
        frame.projection.phase = RunPhase::Settled(SettlementOutcome::Interrupted);
        timings.observe(&frame);
        assert_eq!(timings.get("second"), None);
        assert!(!timings.any_running());
    }
}
