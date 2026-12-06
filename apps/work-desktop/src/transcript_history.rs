//! Earlier pages loaded into the main transcript.

use std::{
    collections::HashSet,
    sync::{Arc, Weak},
};

use gpui::{Context, Div, Pixels, Task, div, prelude::*, px};
use serde_json::Value;
use work_client::{ClientError, MessagePage, canonical_entry_id};
use work_core::ConnectionState;

use super::Shell;
use crate::data::{AbortRead, HistoryPage, HistoryQuery, SessionFrame};

type SharedHistory = Weak<Vec<Value>>;

#[derive(Default)]
pub(super) struct History {
    earlier: Vec<Value>,
    merged: Option<(SharedHistory, SharedHistory)>,
    boundary: Option<String>,
    has_more: bool,
    request: Option<(Task<()>, AbortRead)>,
    error: Option<String>,
}

impl History {
    pub(super) fn cancel_read(&mut self) {
        self.request = None;
        self.error = None;
    }

    pub(super) fn has_more(&self, frame: &SessionFrame) -> bool {
        self.boundary
            .as_ref()
            .map_or(frame.message_page.has_more, |_| self.has_more)
    }

    fn cursor<'a>(&'a self, frame: &'a SessionFrame) -> Option<&'a str> {
        if self.boundary.is_some() {
            return if self.has_more {
                self.earlier.first().and_then(canonical_entry_id)
            } else {
                None
            };
        }
        if !frame.message_page.has_more || frame.message_page.first_id.is_none() {
            return None;
        }
        frame.history.first().and_then(canonical_entry_id)
    }

    pub(super) fn merge(&mut self, frame: &SessionFrame, previous: &[Value]) -> Arc<Vec<Value>> {
        let Some(boundary) = self.boundary.as_deref() else {
            return Arc::clone(&frame.history);
        };
        let Some(first) = frame.history.first().and_then(canonical_entry_id) else {
            return Arc::clone(&frame.history);
        };
        if !frame.message_page.has_more {
            *self = Self::default();
        } else if first != boundary {
            // A bounded reconnect snapshot can advance the live suffix. Keep
            // the old prefix only when an entry proves the two windows overlap.
            if let Some(index) = previous
                .iter()
                .position(|entry| canonical_entry_id(entry) == Some(first))
            {
                self.earlier = previous[..index].to_vec();
                self.boundary = (!self.earlier.is_empty()).then(|| first.to_owned());
            } else {
                *self = Self::default();
            }
        }
        if self.earlier.is_empty() {
            return Arc::clone(&frame.history);
        }
        if let Some((source, merged)) = &self.merged
            && std::ptr::eq(source.as_ptr(), Arc::as_ptr(&frame.history))
            && let Some(merged) = merged.upgrade()
        {
            return merged;
        }
        let seen: HashSet<_> = frame
            .history
            .iter()
            .filter_map(canonical_entry_id)
            .collect();
        let merged = Arc::new(
            self.earlier
                .iter()
                .filter(|entry| canonical_entry_id(entry).is_none_or(|id| !seen.contains(id)))
                .chain(frame.history.iter())
                .cloned()
                .collect(),
        );
        self.merged = Some((Arc::downgrade(&frame.history), Arc::downgrade(&merged)));
        merged
    }

    fn prepend(&mut self, frame: &SessionFrame, loaded: &[Value], page: MessagePage) -> bool {
        let seen: HashSet<_> = loaded.iter().filter_map(canonical_entry_id).collect();
        let Some(boundary) = frame.history.first().and_then(canonical_entry_id) else {
            return false;
        };
        if page
            .messages
            .iter()
            .filter_map(canonical_entry_id)
            .any(|id| seen.contains(id))
        {
            return false;
        }
        self.has_more = page.has_more;
        self.boundary = Some(boundary.into());
        self.earlier.splice(..0, page.messages);
        self.merged = None;
        true
    }
}

impl Shell {
    pub(super) fn load_earlier_near_top(&mut self, offset: Pixels, cx: &mut Context<Self>) {
        if offset >= px(-96.0) && self.earlier_history.error.is_none() {
            self.load_earlier_messages(cx);
        }
    }

    fn load_earlier_messages(&mut self, cx: &mut Context<Self>) {
        if self.user_history.browsing()
            || self.earlier_history.request.is_some()
            || self.session != self.transcript_session
        {
            return;
        }
        let Some((node, frame)) = self.node.as_ref().zip(self.frame.as_ref()) else {
            return;
        };
        if frame.projection.connection != ConnectionState::Online {
            return;
        }
        let Some(cursor) = self.earlier_history.cursor(frame).map(str::to_owned) else {
            return;
        };
        let read = node.read_message_history(
            frame.session_id.clone(),
            HistoryQuery::Earlier(cursor.clone()),
        );
        let abort = AbortRead(read.abort_handle());
        let task = cx.spawn(async move |this, cx| {
            let result = read
                .await
                .unwrap_or_else(|_| Err(ClientError::Protocol("历史消息读取中断".into())));
            let _ = this.update(cx, |shell, cx| {
                shell.finish_earlier_messages(&cursor, result, cx)
            });
        });
        self.earlier_history.request = Some((task, abort));
        self.earlier_history.error = None;
        cx.notify();
    }

    fn finish_earlier_messages(
        &mut self,
        cursor: &str,
        result: Result<HistoryPage, ClientError>,
        cx: &mut Context<Self>,
    ) {
        self.earlier_history.request = None;
        let Some(frame) = self
            .frame
            .as_ref()
            .filter(|frame| self.earlier_history.cursor(frame) == Some(cursor))
        else {
            cx.notify();
            return;
        };
        let error = match result {
            Ok(HistoryPage::Earlier(page)) if page.before_id.as_deref() == Some(cursor) => {
                if self
                    .earlier_history
                    .prepend(frame, &self.transcript_history, page)
                {
                    self.reading
                        .preserve_top_on_prepend(&self.transcript_scroll);
                    self.transcript_history =
                        self.earlier_history.merge(frame, &self.transcript_history);
                    let pending = self.pending_session_requests();
                    self.rows = super::present_rows(
                        &mut self.order,
                        &frame.session_id,
                        &self.transcript_history,
                        &frame.projection.blocks,
                        Some(&frame.projection),
                        pending,
                        &self.rows,
                    );
                    self.refresh_transcript_search(true);
                    None
                } else {
                    Some(
                        self.tr(
                            "历史消息分页返回了重复记录。",
                            "The history page contained duplicate entries.",
                        )
                        .to_owned(),
                    )
                }
            }
            Ok(_) => Some(
                self.tr(
                    "节点返回了无效的历史消息页。",
                    "The node returned an invalid history page.",
                )
                .to_owned(),
            ),
            Err(error) => Some(error.to_string()),
        };
        self.earlier_history.error = error;
        cx.notify();
    }

    pub(super) fn earlier_history_status(&self, cx: &mut Context<Self>) -> Option<Div> {
        let loading = self.earlier_history.request.is_some();
        let error = self.earlier_history.error.as_ref();
        if self.user_history.browsing() || (!loading && error.is_none()) {
            return None;
        }
        Some(
            div()
                .absolute()
                .top_1()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded_md()
                        .bg(self.palette.bg)
                        .px_2()
                        .py_1()
                        .when(loading, |row| {
                            row.child(self.text(
                                self.tr("正在加载更早的消息…", "Loading earlier messages…"),
                                12.0,
                                self.palette.muted,
                            ))
                        })
                        .when_some(error, |row, error| {
                            row.child(
                                self.navigation_tooltip(
                                    self.button(
                                        "retry-earlier-transcript",
                                        self.tr(
                                            "重试加载历史消息",
                                            "Retry Loading Earlier Messages",
                                        ),
                                    )
                                    .on_click(cx.listener(
                                        |shell, _, _, cx| shell.load_earlier_messages(cx),
                                    )),
                                    error.clone(),
                                ),
                            )
                        }),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use work_core::RunProjection;

    fn message(id: &str) -> Value {
        json!({"entryId":id,"role":"user","content":id})
    }

    fn frame(ids: &[&str]) -> SessionFrame {
        SessionFrame {
            session_id: "session".into(),
            history: Arc::new(ids.iter().copied().map(message).collect()),
            message_page: work_client::MessagePageInfo {
                first_id: ids.first().map(|id| (*id).to_owned()),
                has_more: true,
                ..Default::default()
            },
            projection: RunProjection::new("session"),
            access: None,
            dialogs: Vec::new(),
            pending_resume: false,
            event: String::new(),
            tool_call_id: None,
            compaction_active: None,
            observed_at: std::time::Instant::now(),
        }
    }

    fn page(id: &str, before: &str, has_more: bool) -> MessagePage {
        MessagePage {
            messages: vec![message(id)],
            total: 6,
            first_id: Some(id.into()),
            last_id: Some(id.into()),
            before_id: Some(before.into()),
            has_more,
        }
    }

    fn ids(messages: &[Value]) -> Vec<&str> {
        messages.iter().filter_map(canonical_entry_id).collect()
    }

    #[test]
    fn pages_prepend_and_survive_live_updates_and_overlapping_reconnect() {
        let mut history = History::default();
        let mut live = frame(&["c", "d"]);
        assert_eq!(history.cursor(&live), Some("c"));
        assert!(history.prepend(&live, &live.history, page("b", "c", true)));
        let loaded = history.merge(&live, &live.history);
        assert_eq!(ids(&loaded), ["b", "c", "d"]);
        assert_eq!(history.cursor(&live), Some("b"));

        assert!(history.prepend(&live, &loaded, page("a", "b", false)));
        live = frame(&["c", "d", "e"]);
        let loaded = history.merge(&live, &loaded);
        assert_eq!(ids(&loaded), ["a", "b", "c", "d", "e"]);
        assert_eq!(history.cursor(&live), None);

        live = frame(&["e", "f"]);
        let loaded = history.merge(&live, &loaded);
        assert_eq!(ids(&loaded), ["a", "b", "c", "d", "e", "f"]);
        assert_eq!(history.cursor(&live), None);

        live = frame(&["unrelated"]);
        assert_eq!(ids(&history.merge(&live, &loaded)), ["unrelated"]);
        assert_eq!(history.cursor(&live), Some("unrelated"));
    }

    #[test]
    fn duplicate_page_keeps_the_existing_cursor_and_entries() {
        let mut history = History::default();
        let live = frame(&["c", "d"]);
        assert!(!history.prepend(&live, &live.history, page("d", "c", true)));
        assert_eq!(history.cursor(&live), Some("c"));
        assert_eq!(ids(&history.merge(&live, &live.history)), ["c", "d"]);
    }

    #[test]
    fn merged_history_is_shared_until_either_window_changes() {
        let mut history = History::default();
        let mut live = frame(&["c", "d"]);
        assert!(history.prepend(&live, &live.history, page("b", "c", true)));
        let first = history.merge(&live, &live.history);
        assert!(Arc::ptr_eq(&first, &history.merge(&live, &first)));

        assert!(history.prepend(&live, &first, page("a", "b", false)));
        let second = history.merge(&live, &first);
        assert_eq!(ids(&second), ["a", "b", "c", "d"]);
        assert!(!Arc::ptr_eq(&first, &second));

        live.history = Arc::new(vec![message("c"), message("d"), message("e")]);
        let third = history.merge(&live, &second);
        assert_eq!(ids(&third), ["a", "b", "c", "d", "e"]);
        assert!(Arc::ptr_eq(&third, &history.merge(&live, &third)));
    }
}
