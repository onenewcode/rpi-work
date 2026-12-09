//! Native editing for node questions with multiple choices or a text answer.

use std::collections::HashSet;

use gpui::{ClipboardItem, Context, Div, FocusHandle, FontWeight, Window, div, prelude::*, px};
use work_core::api::{PendingDialog, UiDialogPayload};
use work_viewmodel::conversation::markdown::{self, MarkdownView};

use super::{
    Shell,
    editor::Buffer,
    session_action::{Action, Answer},
};

pub(super) struct Question {
    dialog: PendingDialog,
    session: usize,
    selected: HashSet<String>,
    scope: FocusHandle,
    spec: Spec,
    prompt: MarkdownView,
    context: Option<MarkdownView>,
    pub(super) input: Buffer,
}

struct Choice {
    title: String,
    value: String,
    description: Option<String>,
}

struct Spec {
    title: String,
    context: Option<String>,
    options: Vec<Choice>,
    multiple: bool,
    text: bool,
}

impl Spec {
    fn from_dialog(dialog: &PendingDialog) -> Option<Self> {
        let ui = &dialog.ui;
        if !matches!(ui.purpose.as_deref(), None | Some("question")) {
            return None;
        }
        let nested = ui.raw.get("questions").map(|questions| {
            let items = questions.as_array()?;
            let [item] = items.as_slice() else {
                return None;
            };
            serde_json::from_value::<UiDialogPayload>(item.clone()).ok()
        });
        let inner = match nested.as_ref() {
            Some(value) => value.as_ref()?,
            None => ui,
        };
        if !matches!(inner.purpose.as_deref(), None | Some("question")) {
            return None;
        }
        let kind = inner
            .kind
            .as_deref()
            .or(ui.kind.as_deref())
            .unwrap_or("selector");
        if !matches!(kind, "selector" | "input") {
            return None;
        }
        let flag = |keys: &[&str], inner_value, outer_value| {
            if keys.iter().any(|key| inner.raw.get(key).is_some()) {
                inner_value
            } else {
                outer_value
            }
        };
        let multiple = kind == "selector"
            && flag(
                &["allowMultiple", "allow_multiple", "multiple"],
                inner.allow_multiple,
                ui.allow_multiple,
            );
        let text = kind == "input"
            || flag(
                &["allowFreeform", "allow_freeform", "allow_custom"],
                inner.allow_freeform,
                ui.allow_freeform,
            );
        if !multiple && !text && nested.is_none() && ui.purpose.as_deref() != Some("question") {
            return None;
        }
        let option_source = if inner.raw.get("options").is_some() {
            inner
        } else {
            ui
        };
        if option_source
            .raw
            .get("options")
            .is_some_and(|value| !value.is_array())
        {
            return None;
        }
        let mut seen = HashSet::new();
        let options: Vec<_> = option_source
            .options
            .iter()
            .filter_map(|option| {
                let value = option.value.as_ref()?.as_str()?.to_owned();
                (!value.trim().is_empty() && seen.insert(value.clone())).then(|| Choice {
                    title: option.title.clone().unwrap_or_else(|| value.clone()),
                    value,
                    description: option.description.clone(),
                })
            })
            .collect();
        let title = inner
            .question
            .as_ref()
            .or(inner.message.as_ref())
            .or(ui.question.as_ref())
            .or(ui.message.as_ref())?
            .clone();
        if (kind == "selector" && options.is_empty() && !text) || title.trim().is_empty() {
            return None;
        }
        let context = inner
            .context
            .as_ref()
            .or(ui.context.as_ref())
            .filter(|context| !context.trim().is_empty() && context.trim() != title.trim())
            .cloned();
        Some(Self {
            title,
            context,
            options: if kind == "input" { Vec::new() } else { options },
            multiple,
            text,
        })
    }

    fn text_only(&self) -> bool {
        self.text && self.options.is_empty()
    }

    fn permits(&self, answer: &Answer) -> bool {
        match answer {
            Answer::Selection(values) => {
                !values.is_empty()
                    && (self.multiple || values.len() == 1)
                    && values.iter().collect::<HashSet<_>>().len() == values.len()
                    && values
                        .iter()
                        .all(|value| self.options.iter().any(|option| value == &option.value))
            }
            Answer::Text(text) => self.text && !text.trim().is_empty(),
        }
    }

    fn answer(&self, question: &Question) -> Option<Answer> {
        let draft = &question.input;
        if !draft.is_committed() {
            return None;
        }
        let answer = if self.text && draft.can_send() {
            Answer::Text(draft.text.trim().to_owned())
        } else {
            Answer::Selection(
                self.options
                    .iter()
                    .filter(|option| question.selected.contains(&option.value))
                    .map(|option| option.value.clone())
                    .collect(),
            )
        };
        self.permits(&answer).then_some(answer)
    }
}

impl Question {
    pub(super) fn preview(dialog: &PendingDialog) -> Option<String> {
        let spec = Spec::from_dialog(dialog)?;
        Some(
            spec.title
                .lines()
                .find(|line| !line.trim().is_empty())?
                .trim()
                .to_owned(),
        )
    }

    pub(super) fn permits(dialog: &PendingDialog, answer: &Answer) -> bool {
        Spec::from_dialog(dialog).is_some_and(|spec| spec.permits(answer))
    }

    fn text_only(dialog: &PendingDialog) -> bool {
        Spec::from_dialog(dialog).is_some_and(|spec| spec.text_only())
    }

    pub(super) fn current(&self, session: usize, dialogs: &[PendingDialog]) -> bool {
        self.session == session && dialogs.contains(&self.dialog)
    }
}

impl Shell {
    pub(super) fn pending_text_question(&self) -> Option<&PendingDialog> {
        self.frame
            .as_ref()?
            .dialogs
            .iter()
            .find(|dialog| Question::text_only(dialog))
    }

    pub(super) fn show_pending_text_question(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.navigation_keyboard_enabled()
            || self.overlay.is_some()
            || self.question_draft.is_some()
            || self.composer_is_marked()
            || self
                .frame
                .as_ref()
                .is_none_or(|frame| frame.dialogs.len() != 1)
        {
            return;
        }
        if let Some(dialog) = self.pending_text_question().cloned() {
            self.open_question(dialog, window, cx);
        }
    }

    pub(super) fn open_question(
        &mut self,
        dialog: PendingDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session else { return };
        let Some(spec) = Spec::from_dialog(&dialog) else {
            return;
        };
        if !(self.session_controls().reply
            && self.action_available()
            && self
                .frame
                .as_ref()
                .is_some_and(|frame| frame.dialogs.contains(&dialog)))
        {
            return;
        }
        if let Some(draft) = self.drafts.get_mut(&self.draft_key()) {
            draft.input.finish_composition();
        }
        let question = self
            .question_draft
            .take()
            .filter(|question| question.current(session, std::slice::from_ref(&dialog)))
            .unwrap_or_else(|| Question {
                dialog,
                session,
                selected: HashSet::new(),
                input: Buffer::default(),
                scope: cx.focus_handle(),
                prompt: markdown::present(&spec.title),
                context: spec.context.as_deref().map(markdown::present),
                spec,
            });
        if question.spec.text {
            self.focus_composer(window);
        } else {
            question.scope.focus(window);
        }
        self.question = Some(question);
        self.input_layout = None;
        self.input_dragging = false;
        cx.notify();
    }

    pub(super) fn close_question(&mut self) -> bool {
        self.question_draft = None;
        if self.question.take().is_none() {
            return false;
        }
        self.input_layout = None;
        self.input_dragging = false;
        true
    }

    pub(super) fn dismiss_question(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(mut question) = self.question.take() else {
            return false;
        };
        question.input.finish_composition();
        self.input_layout = None;
        self.input_dragging = false;
        self.question_draft = Some(question);
        self.focus_composer(window);
        cx.notify();
        true
    }

    fn submit_question(&mut self, cx: &mut Context<Self>) {
        let Some(question) = self.question.as_ref() else {
            return;
        };
        if !self
            .frame
            .as_ref()
            .zip(self.session)
            .is_some_and(|(frame, session)| question.current(session, &frame.dialogs))
        {
            return;
        }
        let Some(answer) = question.spec.answer(question) else {
            return;
        };
        let session = Some(question.session);
        let action = Action::Reply {
            request_id: question.dialog.request_id.clone(),
            answer,
        };
        self.start_control(session, action, cx);
    }

    pub(super) fn pending_question_card(
        &self,
        dialog: &PendingDialog,
        preview: String,
        reply: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let palette = self.palette;
        let dialog = dialog.clone();
        let continuing =
            self.question_draft
                .as_ref()
                .zip(self.session)
                .is_some_and(|(question, session)| {
                    question.current(session, std::slice::from_ref(&dialog))
                });
        let label = if continuing {
            self.tr("继续回答", "Continue Answering")
        } else {
            self.tr("回答", "Answer")
        };
        div()
            .id(gpui::SharedString::from(format!(
                "approval-{}",
                dialog.request_id
            )))
            .flex()
            .items_center()
            .gap_2()
            .min_w_0()
            .mb_2()
            .px_3()
            .py_1()
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.line)
            .bg(palette.subtle)
            .child(super::icon("circle-help", 16.0, palette.info).flex_none())
            .child(
                self.text(preview, 13.0, palette.text)
                    .flex_1()
                    .min_w_0()
                    .line_clamp(1)
                    .truncate(),
            )
            .child(
                self.dialog_button("answer-question", label, reply, false)
                    .when(reply, |button| {
                        button
                            .tab_index(0)
                            .tab_stop(self.navigation_keyboard_enabled() && self.overlay.is_none())
                            .focus(|button| button.border_color(palette.info))
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                shell.open_question(dialog.clone(), window, cx)
                            }))
                    }),
            )
    }

    pub(super) fn question_dialog(
        &self,
        question: &Question,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let spec = &question.spec;
        let palette = self.palette;
        let editable = self.session_controls().reply && self.action_available();
        let request = self.actions.get(&question.session);
        let can_submit = editable && spec.answer(question).is_some();
        let copy = match &spec.context {
            Some(context) => format!("{}\n\n{context}", spec.title),
            None => spec.title.clone(),
        };
        let shortcut = if spec.text_only() {
            "Enter"
        } else if cfg!(target_os = "macos") {
            "⌘↵"
        } else {
            "Ctrl+Enter"
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::rgba(0x00000039))
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .child(
                div()
                    .id("question-dialog")
                    .track_focus(&question.scope)
                    .tab_group()
                    .capture_key_down(cx.listener(Self::question_key))
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_h_0()
                    .max_w(px(620.0))
                    .max_h(px((height - 32.0).max(0.0)))
                    .overflow_hidden()
                    .bg(palette.bg)
                    .border_1()
                    .border_color(palette.line)
                    .rounded(px(16.0))
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .px_4()
                            .py_3()
                            .border_b_1()
                            .border_color(palette.line)
                            .child(super::icon("circle-help", 17.0, palette.info).flex_none())
                            .child(
                                self.text(
                                    self.tr("需要你的回答", "Your answer is needed"),
                                    15.0,
                                    palette.text,
                                )
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(
                                self.navigation_tooltip(
                                    self.navigation_control(
                                        self.icon_button("copy-question", "copy", 28.0),
                                        false,
                                    )
                                    .tab_stop(true)
                                    .on_click(
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy.clone(),
                                            ))
                                        },
                                    ),
                                    self.tr("复制问题及说明", "Copy question and details"),
                                ),
                            )
                            .child(
                                self.navigation_tooltip(
                                    self.navigation_control(
                                        self.icon_button("close-question", "x", 28.0),
                                        false,
                                    )
                                    .tab_stop(true)
                                    .on_click(cx.listener(
                                        |shell, _, window, cx| {
                                            shell.dismiss_question(window, cx);
                                        },
                                    )),
                                    self.tr("稍后回答", "Answer later"),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("question-content")
                            .min_h_0()
                            .min_w_0()
                            .overflow_y_scroll()
                            .tab_index(0)
                            .tab_stop(true)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .gap_3()
                                    .p_4()
                                    .child(self.render_markdown(
                                        "question-prompt",
                                        &question.prompt,
                                        false,
                                        true,
                                    ))
                                    .when_some(question.context.as_ref(), |body, context| {
                                        body.child(
                                            div()
                                                .border_t_1()
                                                .border_color(palette.line)
                                                .pt_3()
                                                .child(self.render_markdown(
                                                    "question-context",
                                                    context,
                                                    true,
                                                    true,
                                                )),
                                        )
                                    })
                                    .children(spec.options.iter().enumerate().map(
                                        |(index, option)| {
                                            let selected =
                                                question.selected.contains(&option.value);
                                            let value = option.value.clone();
                                            let multiple = spec.multiple;
                                            div()
                                                .id(("question-choice", index))
                                                .flex()
                                                .items_start()
                                                .min_w_0()
                                                .gap_2()
                                                .px_3()
                                                .py_2()
                                                .rounded(px(8.0))
                                                .border_1()
                                                .border_color(if selected {
                                                    palette.info
                                                } else {
                                                    palette.line
                                                })
                                                .when(selected, |row| row.bg(palette.subtle))
                                                .child(
                                                    self.text(
                                                        if selected { "✓" } else { "○" },
                                                        13.0,
                                                        palette.info,
                                                    )
                                                    .flex_none(),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .child(self.text(
                                                            option.title.clone(),
                                                            13.0,
                                                            palette.text,
                                                        ))
                                                        .when_some(
                                                            option.description.as_ref(),
                                                            |row, text| {
                                                                row.child(self.text(
                                                                    text.clone(),
                                                                    12.0,
                                                                    palette.muted,
                                                                ))
                                                            },
                                                        ),
                                                )
                                                .when(editable, |row| {
                                                    row.cursor_pointer()
                                                        .tab_index(0)
                                                        .tab_stop(true)
                                                        .hover(|row| row.bg(palette.hover))
                                                        .focus(|row| row.border_color(palette.info))
                                                        .on_click(cx.listener(
                                                            move |shell, _, _, cx| {
                                                                if let Some(question) =
                                                                    shell.question.as_mut()
                                                                {
                                                                    if !question
                                                                        .selected
                                                                        .remove(&value)
                                                                    {
                                                                        if !multiple {
                                                                            question
                                                                                .selected
                                                                                .clear();
                                                                        }
                                                                        question
                                                                            .selected
                                                                            .insert(value.clone());
                                                                    }
                                                                    cx.notify();
                                                                }
                                                            },
                                                        ))
                                                })
                                        },
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .gap_2()
                            .px_4()
                            .py_3()
                            .border_t_1()
                            .border_color(palette.line)
                            .when(spec.text, |footer| {
                                footer.child(
                                    div()
                                        .border_1()
                                        .border_color(palette.strong_line)
                                        .rounded(px(8.0))
                                        .px_2()
                                        .py_1()
                                        .when(editable, |input| input.child(self.input_element(cx)))
                                        .when(!editable, |input| input.track_focus(&self.focus))
                                        .when(
                                            !editable && !question.input.text.is_empty(),
                                            |input| {
                                                input.child(
                                                    self.text(
                                                        question.input.text.clone(),
                                                        13.0,
                                                        palette.muted,
                                                    )
                                                    .line_clamp(2),
                                                )
                                            },
                                        ),
                                )
                            })
                            .when_some(request, |footer, request| {
                                footer.child(
                                    self.text(request.status().to_owned(), 12.0, palette.muted)
                                        .line_clamp(2),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_end()
                                    .gap_2()
                                    .when(
                                        request.is_some_and(|request| request.can_check()),
                                        |bar| {
                                            bar.child(
                                                self.button(
                                                    "check-question",
                                                    self.tr("核对回执", "Verify Receipt"),
                                                )
                                                .tab_index(0)
                                                .tab_stop(true)
                                                .focus(|button| button.bg(palette.hover))
                                                .on_click(cx.listener(|shell, _, _, cx| {
                                                    shell.check_control(cx)
                                                })),
                                            )
                                        },
                                    )
                                    .child(
                                        self.navigation_tooltip(
                                            self.dialog_button(
                                                "submit-question",
                                                self.tr("提交回答", "Submit Answer"),
                                                can_submit,
                                                true,
                                            )
                                            .when(
                                                can_submit,
                                                |button| {
                                                    button
                                                        .tab_index(0)
                                                        .tab_stop(true)
                                                        .focus(|button| {
                                                            button.border_color(palette.info)
                                                        })
                                                        .on_click(cx.listener(|shell, _, _, cx| {
                                                            shell.submit_question(cx)
                                                        }))
                                                },
                                            ),
                                            format!(
                                                "{} · {shortcut}",
                                                self.tr("提交回答", "Submit Answer")
                                            ),
                                        ),
                                    ),
                            ),
                    ),
            )
    }

    fn question_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        let direct_reply = !modifiers.modified()
            && self.focus.is_focused(window)
            && self
                .question
                .as_ref()
                .is_some_and(|question| question.spec.text_only());
        match event.keystroke.key.as_str() {
            "escape" if !modifiers.modified() && !self.composer_is_marked() => {
                self.dismiss_question(window, cx);
            }
            "enter"
                if (direct_reply
                    || super::primary_modifier(modifiers)
                        && !modifiers.shift
                        && !modifiers.alt)
                    && !self.composer_is_marked() =>
            {
                if !event.is_held {
                    self.submit_question(cx);
                }
            }
            "tab"
                if !modifiers.platform
                    && !modifiers.control
                    && !modifiers.alt
                    && !self.composer_is_marked() =>
            {
                let Some(question) = &self.question else {
                    return;
                };
                let focus = window.focused(cx);
                loop {
                    if modifiers.shift {
                        window.focus_prev();
                    } else {
                        window.focus_next();
                    }
                    if question.scope.contains_focused(window, cx) || window.focused(cx) == focus {
                        break;
                    }
                }
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ask_preview_preserves_nested_context_and_option_details() {
        let dialog: PendingDialog = serde_json::from_value(json!({
            "requestId":"q", "ui":{"kind":"selector", "purpose":"question", "context":"Outer context", "questions":[{
                "question":"First line\nSecond line", "context":"Inner context",
                "options":[{"title":"Option", "value":"exact", "description":"Explanation"}]
            }]}
        })).unwrap();
        assert_eq!(Question::preview(&dialog).as_deref(), Some("First line"));
        let spec = Spec::from_dialog(&dialog).unwrap();
        assert_eq!(spec.context.as_deref(), Some("Inner context"));
        assert_eq!(spec.options[0].description.as_deref(), Some("Explanation"));
    }

    #[test]
    fn open_ended_questions_use_the_text_reply_path() {
        let make_dialog = |ui| {
            serde_json::from_value::<PendingDialog>(json!({"requestId":"q", "ui":ui})).unwrap()
        };
        assert!(Question::text_only(&make_dialog(json!({
            "kind":"input", "question":"What should we do?", "options":[]
        }))));
        assert!(Question::text_only(&make_dialog(json!({
            "kind":"selector", "question":"What should we do?", "allowFreeform":true
        }))));
        assert!(!Question::text_only(&make_dialog(json!({
            "kind":"selector", "question":"Choose", "allowFreeform":true,
            "options":[{"title":"A", "value":"a"}]
        }))));
    }

    #[test]
    fn question_answers_validate_exact_values_and_text_permissions() {
        let mut dialog: PendingDialog = serde_json::from_value(json!({
            "requestId":"q", "ui":{"kind":"selector", "purpose":"question", "questions":[{
                "question":"Choose", "allowMultiple":true,
                "options":[{"title":"Label A","value":"a "},{"title":"Label B","value":"b"}]
            }]}
        }))
        .unwrap();
        let allowed = Answer::Selection(vec!["a ".into(), "b".into()]);
        assert!(Question::permits(&dialog, &allowed));
        assert_eq!(
            allowed.payload(),
            json!({"kind":"selector","values":["a ","b"]})
        );
        assert!(!Question::permits(
            &dialog,
            &Answer::Selection(vec!["Label A".into()])
        ));
        assert!(!Question::permits(
            &dialog,
            &Answer::Selection(vec!["b".into(), "b".into()])
        ));
        assert!(!Question::permits(&dialog, &Answer::Text("else".into())));
        dialog.ui.purpose = Some("permission".into());
        assert!(Question::preview(&dialog).is_none());
        let dialog: PendingDialog = serde_json::from_value(json!({
            "requestId":"q", "ui":{"kind":"input", "question":"Write"}
        }))
        .unwrap();
        let text = Answer::Text("回答 🌊".into());
        assert!(Question::permits(&dialog, &text));
        assert_eq!(
            text.payload(),
            json!({"kind":"input","values":["回答 🌊"],"value":"回答 🌊","text":"回答 🌊"})
        );
    }
}
