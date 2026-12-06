//! Dismissible conversation errors above the composer.

use gpui::{ClipboardItem, Context, Div, FontWeight, div, prelude::*, px};
use work_core::{RunPhase, SettlementOutcome};

use super::{Row, Shell, icon};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ErrorKind {
    Load,
    Reply,
}

pub(super) struct DismissedError {
    kind: ErrorKind,
    detail: String,
}

impl Shell {
    fn conversation_error(&self) -> Option<(ErrorKind, &str)> {
        if self.session.is_none() || self.user_history.browsing() {
            return None;
        }
        if let Some(detail) = self.load_error.as_deref() {
            return Some((ErrorKind::Load, detail));
        }
        let frame = self.frame.as_ref()?;
        if self.transcript_session != self.session
            || frame.projection.phase != RunPhase::Settled(SettlementOutcome::Failed)
        {
            return None;
        }
        let detail = self
            .rows
            .iter()
            .rev()
            .take_while(|row| !matches!(row, Row::User { .. }))
            .find_map(|row| match row {
                Row::Failure { detail, .. } if !detail.trim().is_empty() => Some(detail.as_str()),
                _ => None,
            })
            .or(frame.projection.settlement_error.as_deref())
            .unwrap_or_default();
        Some((ErrorKind::Reply, detail))
    }

    fn error_is_dismissed(&self, kind: ErrorKind, detail: &str) -> bool {
        self.dismissed_conversation_error
            .as_ref()
            .is_some_and(|error| error.kind == kind && error.detail == detail)
    }

    pub(super) fn load_error_dismissed(&self, detail: &str) -> bool {
        self.error_is_dismissed(ErrorKind::Load, detail)
    }

    pub(super) fn composer_error_banner(&self, cx: &Context<Self>) -> Option<Div> {
        let (kind, detail) = self.conversation_error()?;
        if self.error_is_dismissed(kind, detail) {
            return None;
        }
        let title = match kind {
            ErrorKind::Load => self.tr("读取会话失败", "Could not load the conversation"),
            ErrorKind::Reply => self.tr("回复生成失败", "Reply failed"),
        };
        let color = self.palette.danger;
        let keyboard = self.navigation_keyboard_enabled() && self.overlay.is_none();
        let session = self.session;
        let revision = self.navigation_revision;
        let copy_text = if detail.trim().is_empty() {
            title
        } else {
            detail
        }
        .to_owned();
        let error_detail = detail.to_owned();
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .min_w_0()
                .gap_1()
                .mb_2()
                .px_3()
                .py_2()
                .rounded(px(10.0))
                .border_1()
                .border_color(color.opacity(0.3))
                .bg(color.opacity(0.08))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(icon("circle-alert", 15.0, color).flex_none())
                        .child(
                            self.text(title, 13.0, self.palette.text)
                                .flex_1()
                                .min_w_0()
                                .line_clamp(1)
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(
                            self.navigation_tooltip(
                                self.navigation_control(
                                    self.icon_button("copy-conversation-error", "copy", 24.0),
                                    keyboard,
                                )
                                .h(px(24.0))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_text.clone(),
                                    ))
                                }),
                                self.tr("复制错误详情", "Copy Error Details"),
                            ),
                        )
                        .child(
                            self.navigation_tooltip(
                                self.navigation_control(
                                    self.icon_button("dismiss-conversation-error", "x", 24.0),
                                    keyboard,
                                )
                                .h(px(24.0))
                                .on_click(cx.listener(
                                    move |shell, _, window, cx| {
                                        if shell.session == session
                                            && shell.navigation_revision == revision
                                            && shell.conversation_error().is_some_and(
                                                |(current, detail)| {
                                                    current == kind && detail == error_detail
                                                },
                                            )
                                        {
                                            shell.dismissed_conversation_error =
                                                Some(DismissedError {
                                                    kind,
                                                    detail: error_detail.clone(),
                                                });
                                            shell.focus_composer(window);
                                            cx.notify();
                                        }
                                    },
                                )),
                                self.tr("关闭错误提示", "Dismiss Error"),
                            ),
                        ),
                )
                .when(!detail.trim().is_empty(), |banner| {
                    banner.child(
                        div()
                            .id("conversation-error-detail")
                            .ml(px(23.0))
                            .min_w_0()
                            .max_h(px(90.0))
                            .overflow_y_scroll()
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(self.palette.muted)
                            .child(self.selectable_message(detail)),
                    )
                })
                .child(
                    div().flex().ml(px(23.0)).child(
                        self.button(
                            "reload-conversation-error",
                            self.tr("重新读取会话", "Reload Conversation"),
                        )
                        .h(px(24.0))
                        .tab_stop(keyboard)
                        .tab_index(0)
                        .focus(|button| button.bg(self.palette.hover))
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            if shell.session == session
                                && shell.navigation_revision == revision
                                && shell.conversation_error().is_some()
                            {
                                shell.rebind_session(cx);
                            }
                        })),
                    ),
                ),
        )
    }
}
