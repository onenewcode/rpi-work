//! Desktop view for the host's independent /btw conversation.

use std::time::Duration;

use gpui::{ClipboardItem, Context, Div, FontWeight, Task, div, prelude::*, px};
use work_core::ConnectionState;
use work_viewmodel::conversation::markdown::{self, MarkdownView};

use super::{DraftKey, Shell};
use crate::{data::AbortRead, icons::icon};

#[derive(Default)]
pub(super) struct Panel {
    open: bool,
    error: Option<String>,
    answer: Option<Answer>,
    command: Option<(Task<()>, AbortRead)>,
    polling: Option<Task<()>>,
}

struct Answer {
    raw: String,
    view: MarkdownView,
}

fn status_is_active(text: &str) -> bool {
    let Some(header) = text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("BTW · "))
    else {
        return false;
    };
    let Some((status, queue)) = header.split_once(" · queued ") else {
        return false;
    };
    matches!(status, "queued" | "running" | "started")
        || queue
            .split_whitespace()
            .next()
            .and_then(|count| count.parse::<usize>().ok())
            .is_some_and(|count| count > 0)
}

impl Panel {
    fn show(&mut self, text: String) {
        if self.answer.as_ref().is_none_or(|answer| answer.raw != text) {
            self.answer = Some(Answer {
                view: markdown::present(&text),
                raw: text,
            });
        }
        self.error = None;
    }
}

impl Shell {
    pub(super) fn btw_command_pending(&self) -> bool {
        self.btw.command.is_some()
    }

    fn btw_available(&self) -> bool {
        !self.local_node_unavailable()
            && self.node.is_some()
            && self.frame.as_ref().is_some_and(|frame| {
                frame.projection.connection == ConnectionState::Online
                    && frame
                        .access
                        .as_ref()
                        .is_some_and(|access| access.supports_command("execute_command"))
            })
            && self.has_btw_command()
    }

    pub(super) fn submit_btw_draft(&mut self, args: String, cx: &mut Context<Self>) {
        let key = self.draft_key();
        let error = if self.session.is_none() {
            Some(self.tr(
                "请先打开一个会话，再使用 /btw。",
                "Open a conversation before using /btw.",
            ))
        } else if self.selecting_attachments.contains(&key)
            || self.drafts.get(&key).is_some_and(|draft| {
                !draft.attachments.is_empty()
                    || !draft.references.is_empty()
                    || !draft.feedback.is_empty()
            })
        {
            Some(self.tr(
                "/btw 只接受文字，请先移除草稿中的附件、引用或反馈。",
                "/btw accepts text. Remove attachments, references, and feedback first.",
            ))
        } else {
            None
        };
        if let Some(error) = error {
            self.drafts.entry(key).or_default().notice = Some(error.into());
            cx.notify();
            return;
        }
        self.run_btw(args, Some(key), cx);
    }

    fn run_btw(&mut self, args: String, draft_key: Option<DraftKey>, cx: &mut Context<Self>) {
        if self.btw.command.is_some() {
            return;
        }
        self.btw.open = true;
        if !self.btw_available() {
            self.btw.error = Some(self.tr(
                "当前会话未提供 /btw。请确认节点已加载 rpi-btw，且连接已恢复。",
                "This conversation has no /btw command. Check that the node has loaded rpi-btw and is connected.",
            ).into());
            cx.notify();
            return;
        }
        let Some((node, frame, session)) = self
            .node
            .as_ref()
            .zip(self.frame.as_ref())
            .zip(self.session)
            .map(|((node, frame), session)| (node, frame, session))
        else {
            return;
        };
        let submitted =
            draft_key.and_then(|key| self.drafts.get(&key).map(|draft| (key, draft.submitted())));
        let revision = self.navigation_revision;
        let request = node.btw(frame.session_id.clone(), args.clone());
        let abort = AbortRead(request.abort_handle());
        self.btw.polling = None;
        self.btw.error = None;
        let task = cx.spawn(async move |this, cx| {
            let result = request.await.unwrap_or_else(|error| Err(error.to_string()));
            let _ = this.update(cx, |shell, cx| {
                if shell.session != Some(session) || shell.navigation_revision != revision {
                    return;
                }
                shell.btw.command = None;
                match result {
                    Ok(text) => {
                        if let Some((key, submitted)) = submitted
                            && let Some(draft) = shell.drafts.get_mut(&key)
                        {
                            draft.clear_submitted(submitted);
                            draft.notice = None;
                        }
                        if matches!(args.as_str(), "hide" | "clear") {
                            shell.btw.open = false;
                            if args == "clear" {
                                shell.btw.answer = None;
                            }
                        } else if args == "help" || args == "status" || args == "cancel" {
                            let active = status_is_active(&text);
                            shell.btw.show(text);
                            if active {
                                shell.poll_btw(cx);
                            }
                        } else {
                            if matches!(args.as_str(), "" | "show") {
                                if shell.btw.answer.is_none() {
                                    shell.btw.show(shell.tr("在输入框键入 `/btw 问题` 开始旁问。", "Type `/btw your question` in the composer to start.").into());
                                }
                            } else {
                                shell.btw.show(shell.tr("旁问已提交，正在读取回答…", "Question submitted. Waiting for the answer…").into());
                            }
                            shell.poll_btw(cx);
                        }
                    }
                    Err(error) => shell.btw.error = Some(error),
                }
                cx.notify();
            });
        });
        self.btw.command = Some((task, abort));
        cx.notify();
    }

    fn poll_btw(&mut self, cx: &mut Context<Self>) {
        let executor = cx.background_executor().clone();
        let revision = self.navigation_revision;
        let Some(session) = self.session else { return };
        self.btw.polling = Some(cx.spawn(async move |this, cx| {
            let mut unavailable = 0;
            loop {
                executor.timer(Duration::from_millis(900)).await;
                let request = this.update(cx, |shell, _| {
                    if shell.session != Some(session) || shell.navigation_revision != revision {
                        return Err(());
                    }
                    Ok(shell.btw_available().then(|| {
                        let node = shell.node.as_ref().expect("BTW node checked");
                        let frame = shell.frame.as_ref().expect("BTW session checked");
                        node.btw(frame.session_id.clone(), "status".into())
                    }))
                });
                let request = match request {
                    Ok(Ok(Some(request))) => request,
                    Ok(Ok(None)) if unavailable < 16 => {
                        unavailable += 1;
                        continue;
                    }
                    _ => break,
                };
                unavailable = 0;
                let _abort = AbortRead(request.abort_handle());
                let result = request.await.unwrap_or_else(|error| Err(error.to_string()));
                let active = this
                    .update(cx, |shell, cx| {
                        if shell.session != Some(session) || shell.navigation_revision != revision {
                            return false;
                        }
                        let active = match result {
                            Ok(text) => {
                                let active = status_is_active(&text);
                                shell.btw.show(text);
                                active
                            }
                            Err(error) => {
                                shell.btw.error = Some(error);
                                false
                            }
                        };
                        cx.notify();
                        active
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
            }
            let _ = this.update(cx, |shell, cx| {
                if shell.session == Some(session) && shell.navigation_revision == revision {
                    shell.btw.polling = None;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn btw_panel(&self, cx: &Context<Self>) -> Option<Div> {
        let panel = &self.btw;
        if !panel.open {
            return None;
        }
        let palette = self.palette;
        let keyboard = self.navigation_keyboard_enabled() && self.overlay.is_none();
        let ready = panel.command.is_none() && self.btw_available();
        let can_follow_up = ready
            && self
                .drafts
                .get(&self.draft_key())
                .is_none_or(|draft| !draft.has_content() && draft.input.is_committed());
        Some(
            div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .mb_2()
                .gap_1()
                .rounded(px(10.0))
                .border_1()
                .border_color(palette.line)
                .bg(palette.subtle)
                .p_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .min_w_0()
                        .child(icon("circle-help", 15.0, palette.info).flex_none())
                        .child(
                            self.text(self.tr("旁问", "Side Question"), 13.0, palette.text)
                                .font_weight(FontWeight::SEMIBOLD)
                                .flex_1()
                                .min_w_0(),
                        )
                        .when(can_follow_up, |row| {
                            row.child(
                                self.navigation_tooltip(
                                    self.navigation_control(
                                        self.icon_button("btw-ask", "plus", 26.0),
                                        keyboard,
                                    )
                                    .on_click(cx.listener(
                                        |shell, _, window, cx| {
                                            let draft =
                                                shell.drafts.entry(shell.draft_key()).or_default();
                                            if !draft.has_content() && draft.input.is_committed() {
                                                draft.input.replace(None, "/btw ");
                                                shell.focus_composer(window);
                                                cx.notify();
                                            }
                                        },
                                    )),
                                    self.tr("输入旁问", "Ask a Side Question"),
                                ),
                            )
                        })
                        .when_some(panel.answer.as_ref(), |row, answer| {
                            let text = answer.raw.clone();
                            row.child(
                                self.navigation_tooltip(
                                    self.navigation_control(
                                        self.icon_button("btw-copy", "copy", 26.0),
                                        keyboard,
                                    )
                                    .on_click(
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                text.clone(),
                                            ))
                                        },
                                    ),
                                    self.tr("复制旁问内容", "Copy Side Question"),
                                ),
                            )
                        })
                        .when(ready, |row| {
                            row.child(
                                self.navigation_tooltip(
                                    self.navigation_control(
                                        self.icon_button("btw-refresh", "refresh-cw", 26.0),
                                        keyboard,
                                    )
                                    .on_click(cx.listener(
                                        |shell, _, _, cx| shell.run_btw("status".into(), None, cx),
                                    )),
                                    self.tr("刷新旁问状态", "Refresh Side Question"),
                                ),
                            )
                        })
                        .when(ready && panel.polling.is_some(), |row| {
                            row.child(
                                self.navigation_tooltip(
                                    self.navigation_control(
                                        self.icon_button("btw-stop", "square", 26.0),
                                        keyboard,
                                    )
                                    .on_click(cx.listener(
                                        |shell, _, _, cx| shell.run_btw("cancel".into(), None, cx),
                                    )),
                                    self.tr("停止旁问", "Stop Side Question"),
                                ),
                            )
                        })
                        .child(
                            self.navigation_tooltip(
                                self.navigation_control(
                                    self.icon_button("btw-close", "x", 26.0),
                                    keyboard,
                                )
                                .on_click(cx.listener(
                                    |shell, _, _, cx| {
                                        shell.btw.open = false;
                                        cx.notify();
                                    },
                                )),
                                self.tr("隐藏旁问", "Hide Side Question"),
                            ),
                        ),
                )
                .when(panel.command.is_some(), |body| {
                    body.child(self.text(
                        self.tr("正在提交旁问命令…", "Submitting side question command…"),
                        12.0,
                        palette.muted,
                    ))
                })
                .when_some(panel.error.as_ref(), |body, error| {
                    body.child(self.text(error.clone(), 12.0, palette.danger).line_clamp(3))
                })
                .when_some(panel.answer.as_ref(), |body, answer| {
                    body.child(
                        div()
                            .id("btw-answer")
                            .min_w_0()
                            .max_h(px(180.0))
                            .overflow_y_scroll()
                            .child(self.render_markdown(
                                "btw-markdown",
                                &answer.view,
                                false,
                                keyboard,
                            )),
                    )
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polling_requires_a_host_status_header() {
        assert!(status_is_active("BTW · running · queued 0\n\nQuestion"));
        assert!(status_is_active(
            "BTW · done · queued 2 · recent history only"
        ));
        assert!(!status_is_active(
            "BTW · done · queued 0\n\nMention running"
        ));
        assert!(!status_is_active("Unable to run /btw: running"));
    }
}
