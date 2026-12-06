//! Actions on a prompt that has already been sent.

use gpui::{
    ClipboardItem, Context, Div, PromptButton, PromptLevel, SharedString, Window, div, prelude::*,
    px,
};

use super::{Row, Shell, attachments, message_attachments::draft_attachment};
use crate::icons::icon;

impl Shell {
    pub(super) fn can_edit_sent_message(&self) -> bool {
        self.session.is_some()
            && self.session == self.transcript_session
            && self.session_controls().send
            && self
                .frame
                .as_ref()
                .is_some_and(|frame| !frame.pending_resume)
            && !self.selecting_attachments.contains(&self.draft_key())
            && self.comment.is_none()
            && self.question.is_none()
            && !self.project_form.open
            && self.project_form.removal.is_none()
            && !self.session_management.open()
    }

    pub(super) fn user_message_actions(
        &self,
        key: &str,
        anchor: Option<&str>,
        text: &str,
        edit: bool,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let copy = !text.trim().is_empty();
        if !copy && anchor.is_none() && !edit {
            return None;
        }
        let session = self.session;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .when(copy, |actions| {
                    let text = text.to_owned();
                    actions.child(
                        self.navigation_tooltip(
                            self.message_action(
                                SharedString::from(format!("copy-user/{key}")),
                                false,
                            )
                            .child(icon("copy", 15.0, self.palette.muted))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                            }),
                            self.tr("复制消息", "Copy Message"),
                        ),
                    )
                })
                .when_some(anchor, |actions, entry| {
                    actions.child(self.fork_message_button(key, entry, false, cx))
                })
                .when(edit, |actions| {
                    let key = key.to_owned();
                    actions.child(
                        self.navigation_tooltip(
                            self.message_action(
                                SharedString::from(format!("edit-user/{key}")),
                                false,
                            )
                            .child(icon("pencil", 15.0, self.palette.muted))
                            .on_click(cx.listener(
                                move |shell, _, window, cx| {
                                    if shell.session == session {
                                        shell.prepare_sent_message_edit(&key, window, cx);
                                    }
                                },
                            )),
                            self.tr("在输入框修改", "Edit in Composer"),
                        ),
                    )
                }),
        )
    }

    fn prepare_sent_message_edit(
        &mut self,
        row_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit_sent_message() {
            return;
        }
        let (rows, history) = self.user_history.context.as_deref().map_or(
            (self.rows.as_slice(), self.transcript_history.as_slice()),
            |page| (page.rows.as_slice(), page.messages.as_slice()),
        );
        let Some(Row::User {
            text,
            attachments: refs,
            ..
        }) = rows.iter().find(|row| row.key() == row_key)
        else {
            return;
        };
        let text = text.clone();
        let files = refs
            .iter()
            .map(|reference| draft_attachment(reference.get(history)?))
            .collect::<Option<Vec<_>>>();
        let Some(files) = files.filter(|files| {
            files.is_empty()
                || (self.supports_attachments()
                    && files.len() < rpi_extcore::prompt::MAX_CONTENT_BLOCKS
                    && attachments::content_blocks(text.clone(), files).is_ok())
        }) else {
            self.drafts
                .entry(self.draft_key())
                .or_default()
                .attachment_notice = Some(
                self.tr(
                    "原消息的附件无法放回输入框。",
                    "The original message's attachments could not be restored to the composer.",
                )
                .into(),
            );
            cx.notify();
            return;
        };
        let key = self.draft_key();
        let apply = move |shell: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            shell
                .drafts
                .entry(key)
                .or_default()
                .load_sent_message(&text, files);
            shell.user_history.clear_context();
            shell.focus_composer(window);
            shell.persist_drafts(cx.background_executor());
            cx.notify();
        };
        let Some(existing) = self.drafts.get(&key).filter(|draft| {
            !draft.input.text.is_empty()
                || !draft.attachments.is_empty()
                || !draft.references.is_empty()
                || !draft.feedback.is_empty()
        }) else {
            apply(self, window, cx);
            return;
        };
        let original = existing.submitted();
        let answer = window.prompt(
            PromptLevel::Warning,
            self.tr("替换当前草稿？", "Replace the Current Draft?"),
            Some(self.tr(
                "原消息将放回输入框供你修改。",
                "The original message will be loaded into the composer for editing.",
            )),
            &[
                PromptButton::ok(self.tr("替换草稿", "Replace Draft")),
                PromptButton::cancel(self.tr("取消", "Cancel")),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = cx.update(|window, cx| {
                    let _ = this.update(cx, |shell, cx| {
                        if shell.draft_key() == key
                            && shell.can_edit_sent_message()
                            && shell
                                .drafts
                                .get(&key)
                                .is_some_and(|draft| draft.submitted() == original)
                        {
                            apply(shell, window, cx);
                        }
                    });
                });
            }
        })
        .detach();
    }
}
