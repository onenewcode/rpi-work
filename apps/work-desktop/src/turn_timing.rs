//! Whole-run durations shown on collapsed transcript activity.

use std::{collections::HashMap, time::Duration};

use gpui::{Context, Task};
use work_client::ClientError;
use work_core::api::RunTimingsQuery;

use super::{Row, Shell};
use crate::data::AbortRead;

#[derive(Default)]
pub(super) struct TurnTimings {
    finished: HashMap<String, Duration>,
    observed: HashMap<String, Duration>,
    previous_activity: Option<String>,
    requested: Vec<String>,
    read: Option<(Task<()>, AbortRead)>,
    unavailable: bool,
}

impl TurnTimings {
    pub(super) fn start(&mut self, rows: &[Row]) {
        self.previous_activity = latest_activity(rows).map(str::to_owned);
    }

    pub(super) fn settled(&mut self, rows: &[Row], duration: Option<Duration>) {
        self.requested.clear();
        let previous = self.previous_activity.take();
        if let Some((key, duration)) = latest_activity(rows).zip(duration)
            && previous.as_deref() != Some(key)
        {
            self.observed.insert(key.to_owned(), duration);
        }
    }

    pub(super) fn for_rows<'a>(&self, rows: &'a [Row]) -> HashMap<&'a str, Duration> {
        let mut result = HashMap::new();
        let mut activity = None;
        for row in rows {
            match row {
                row if row.starts_turn() => activity = None,
                Row::Activity { key, .. } => {
                    activity = Some(key.as_str());
                    if let Some(duration) = self.observed.get(key) {
                        result.insert(key.as_str(), *duration);
                    }
                }
                _ => {
                    if let Some(duration) = reply_entry(row).and_then(|id| self.finished.get(id))
                        && let Some(key) = activity.take()
                    {
                        result.insert(key, *duration);
                    }
                }
            }
        }
        result
    }
}

fn latest_activity(rows: &[Row]) -> Option<&str> {
    rows.iter()
        .rev()
        .take_while(|row| !row.starts_turn())
        .find_map(|row| match row {
            Row::Activity { key, .. } => Some(key.as_str()),
            _ => None,
        })
}

fn reply_entry(row: &Row) -> Option<&str> {
    match row {
        Row::Assistant {
            reply: Some(reply), ..
        } => reply.entry_id.as_deref(),
        _ => None,
    }
}

impl Shell {
    pub(super) fn refresh_turn_timings(&mut self, cx: &mut Context<Self>) {
        let Some((index, node)) = self.session.zip(self.node.as_ref()) else {
            return;
        };
        if self.preferences.expand_tool_activity
            || self.turn_timings.read.is_some()
            || self.turn_timings.unavailable
        {
            return;
        }
        let rows = if let Some(page) = self.user_history.context.as_deref() {
            &page.rows
        } else if self.transcript_session == Some(index) && self.reply_progress().is_none() {
            &self.rows
        } else {
            return;
        };
        let mut entries = Vec::new();
        let mut activity = false;
        for row in rows {
            match row {
                row if row.starts_turn() => activity = false,
                Row::Activity { .. } => activity = true,
                _ if activity => {
                    if let Some(entry) = reply_entry(row)
                        && !entry.is_empty()
                        && entry.len() <= 256
                        && !self.turn_timings.finished.contains_key(entry)
                        && !entries.iter().any(|id| id == entry)
                    {
                        entries.push(entry.to_owned());
                    }
                }
                _ => (),
            }
        }
        if entries.len() > 400 {
            entries.drain(..entries.len() - 400);
        }
        if entries.is_empty() || entries == self.turn_timings.requested {
            return;
        }
        debug_assert!(RunTimingsQuery::validate_entry_ids(&entries).is_ok());
        self.turn_timings.requested.clone_from(&entries);
        let work = node.read_turn_timings(self.snapshot.sessions[index].id.clone(), entries);
        let cancel = AbortRead(work.abort_handle());
        let read = cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |shell, cx| {
                let state = &mut shell.turn_timings;
                state.read = None;
                match result {
                    Ok(Ok(timings)) => state.finished.extend(timings.into_iter().map(|timing| {
                        (
                            timing.final_entry_id,
                            Duration::from_millis(timing.elapsed_ms),
                        )
                    })),
                    Ok(Err(ClientError::Unsupported { .. })) => state.unavailable = true,
                    _ => (),
                }
                cx.notify();
            });
        });
        self.turn_timings.read = Some((read, cancel));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::ReplyActions;

    fn activity(key: &str) -> Row {
        Row::Activity {
            key: key.into(),
            items: vec![],
        }
    }

    fn reply(id: &str) -> Row {
        Row::Assistant {
            key: id.into(),
            durable_key: true,
            source: String::new(),
            streaming: false,
            view: std::rc::Rc::new(work_viewmodel::conversation::markdown::present("")),
            attachments: vec![],
            reply: Some(ReplyActions {
                entry_id: Some(id.into()),
                parts: vec![],
            }),
        }
    }

    #[test]
    fn persisted_duration_applies_to_the_last_activity_before_the_matching_reply() {
        let duration = Duration::from_secs(12);
        let timing = TurnTimings {
            finished: [("final".into(), duration)].into(),
            ..Default::default()
        };
        let rows = [
            activity("early"),
            reply("progress"),
            activity("last"),
            reply("final"),
        ];
        assert_eq!(timing.for_rows(&rows), [("last", duration)].into());
    }

    #[test]
    fn a_settlement_without_new_activity_does_not_relabel_an_older_group() {
        let rows = [activity("older"), reply("final")];
        let mut timing = TurnTimings::default();
        timing.start(&rows[..1]);
        timing.settled(&rows, Some(Duration::from_secs(12)));
        assert!(timing.for_rows(&rows).is_empty());
    }
}
