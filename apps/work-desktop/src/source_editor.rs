//! Sidebar code editing. The node owns persistence and compares the on-disk revision.

use std::collections::HashMap;

use gpui::{
    AnyElement, Context, Div, Entity, PromptButton, PromptLevel, SharedString, Subscription, Task,
    Window, div, prelude::*, px,
};
use gpui_component::{
    Theme,
    input::{Input, InputEvent, InputState, Position},
};
use sha2::{Digest, Sha256};
use work_core::api::{PROJECT_TEXT_MAX_BYTES, ProjectFileSave};

use super::{Contents, Route, Shell};

#[path = "source_symbols.rs"]
mod symbols;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct DocumentId {
    pub project: String,
    pub path: String,
}

pub(super) type Documents = HashMap<DocumentId, Document>;

pub(super) struct Document {
    input: Entity<InputState>,
    _subscription: Subscription,
    sequence: u64,
    language: &'static str,
    saved: SharedString,
    sha256: String,
    crlf: bool,
    value: SharedString,
    saving: Option<Task<()>>,
    error: Option<String>,
    outline: Option<Outline>,
}

struct Outline {
    entries: Option<Vec<symbols::Symbol>>,
    _load: Task<()>,
}

impl Document {
    fn dirty(&self) -> bool {
        self.value != self.saved
    }

    pub(super) fn retained(&self) -> bool {
        self.dirty() || self.saving.is_some()
    }

    fn content(&self) -> String {
        if self.crlf {
            self.value.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            self.value.to_string()
        }
    }
}

fn digest(content: &str) -> String {
    format!("{:x}", Sha256::digest(content.as_bytes()))
}

fn editor_value(source: &str) -> (SharedString, bool) {
    let crlf = source.contains("\r\n")
        && source
            .match_indices('\n')
            .all(|(index, _)| source[..index].ends_with('\r'));
    (
        if crlf {
            source.replace("\r\n", "\n").into()
        } else {
            source.to_owned().into()
        },
        crlf,
    )
}

impl Shell {
    pub(super) fn active_document_id(&self) -> Option<DocumentId> {
        let Some(Route::Source(path)) = &self.files.route else {
            return None;
        };
        let project = self.snapshot.projects.get(self.project?)?;
        Some(DocumentId {
            project: project.id.clone(),
            path: path.clone(),
        })
    }

    pub(in crate::shell) fn sync_source_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(id), Some(Ok(Contents::Source(file)))) =
            (self.active_document_id(), &self.files.result)
        else {
            return;
        };
        if file.path != id.path {
            return;
        }
        let sequence = self.files.sequence;
        if let Some(document) = self.files.documents.get_mut(&id) {
            if document.sequence == sequence {
                return;
            }
            if document.retained() || digest(&file.content) == document.sha256 {
                document.sequence = sequence;
                return;
            }
        }
        if file
            .content
            .bytes()
            .filter(|byte| *byte == b'\n')
            .take(50_000)
            .count()
            == 50_000
        {
            self.files.documents.remove(&id);
            return;
        }
        let language = symbols::language(&id.path);
        let (value, crlf) = editor_value(&file.content);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .code_editor(language)
                .soft_wrap(false)
                .default_value(value.clone())
        });
        let document_id = id.clone();
        let subscription = cx.subscribe(&input, move |shell, input, event, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let Some(document) = shell.files.documents.get_mut(&document_id) else {
                return;
            };
            if document.input == input {
                document.value = input.read(cx).value();
                document.outline = None;
                cx.notify();
            }
        });
        self.files.documents.insert(
            id,
            Document {
                input,
                _subscription: subscription,
                sequence,
                language,
                sha256: digest(&file.content),
                saved: value.clone(),
                crlf,
                value,
                saving: None,
                error: None,
                outline: None,
            },
        );
    }

    pub(in crate::shell) fn reveal_source_line(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.files.result.is_none() {
            return;
        }
        let Some(line) = self.files.source_line.take() else {
            return;
        };
        let sequence = self.files.sequence;
        // The editor needs one layout pass before it can scroll to the cursor.
        cx.on_next_frame(window, move |shell, window, cx| {
            if shell.files.sequence != sequence
                || !(shell.desktop_inspector_open()
                    || shell.overlay == Some(super::Overlay::Inspector))
            {
                return;
            }
            let Some((document, _)) = shell.active_document() else {
                return;
            };
            let last_line = document.value.bytes().filter(|byte| *byte == b'\n').count() as u32;
            let position = Position::new(line.saturating_sub(1).min(last_line), 0);
            document.input.update(cx, |input, cx| {
                input.set_cursor_position(position, window, cx);
            });
        });
    }

    pub(super) fn retained_source(&mut self) -> Option<Contents> {
        let id = self.active_document_id()?;
        let document = self
            .files
            .documents
            .get_mut(&id)
            .filter(|doc| doc.retained())?;
        document.sequence = self.files.sequence;
        Some(Contents::Source(work_client::FileContent {
            path: id.path,
            content: document.saved.to_string(),
        }))
    }

    pub(super) fn active_document(&self) -> Option<(&Document, DocumentId)> {
        let id = self.active_document_id()?;
        let document = self.files.documents.get(&id)?;
        (document.sequence == self.files.sequence).then_some((document, id))
    }

    pub(super) fn prune_source_documents(&mut self) {
        let active = self.active_document_id();
        self.files.documents.retain(|id, document| {
            if active.as_ref() != Some(id) {
                document.outline = None;
            }
            active.as_ref() == Some(id) || document.retained()
        });
    }

    fn save_active_source(&mut self, id: &DocumentId, cx: &mut Context<Self>) {
        let Some(node) = self.node.as_ref().filter(|node| node.is_local()) else {
            return;
        };
        let Some(document) = self.files.documents.get_mut(id) else {
            return;
        };
        if !document.dirty() || document.saving.is_some() {
            return;
        }
        let content = document.content();
        if content.len() > PROJECT_TEXT_MAX_BYTES || content.contains('\0') {
            document.error = Some(
                self.preferences
                    .locale
                    .text(
                        "仅能保存 1 MiB 以内的 UTF-8 文本文件。",
                        "Only UTF-8 text files up to 1 MiB can be saved.",
                    )
                    .into(),
            );
            cx.notify();
            return;
        }
        let value = document.value.clone();
        let sha256 = digest(&content);
        let work = node.save_project_file(
            id.project.clone(),
            ProjectFileSave {
                path: id.path.clone(),
                expected_sha256: document.sha256.clone(),
                content,
            },
        );
        document.error = None;
        let id = id.clone();
        document.saving = Some(cx.spawn(async move |this, cx| {
            let result = work
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let _ = this.update(cx, |shell, cx| {
                let Some(document) = shell.files.documents.get_mut(&id) else {
                    return;
                };
                document.saving = None;
                match result {
                    Ok(()) => {
                        document.saved = value;
                        document.sha256 = sha256;
                    }
                    Err(error) => document.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn toggle_source_outline(&mut self, id: &DocumentId, cx: &mut Context<Self>) {
        let Some(document) = self.files.documents.get_mut(id) else {
            return;
        };
        if document.outline.take().is_none() {
            let id = id.clone();
            let language = document.language;
            let text = document.value.clone();
            let work = cx
                .background_executor()
                .spawn(async move { symbols::definitions(language, &text) });
            document.outline = Some(Outline {
                entries: None,
                _load: cx.spawn(async move |this, cx| {
                    let entries = work.await;
                    let _ = this.update(cx, |shell, cx| {
                        if let Some(outline) = shell
                            .files
                            .documents
                            .get_mut(&id)
                            .and_then(|document| document.outline.as_mut())
                        {
                            outline.entries = Some(entries);
                            cx.notify();
                        }
                    });
                }),
            });
        }
        cx.notify();
    }

    pub(super) fn discard_source_edits(
        &mut self,
        id: &DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
        discard: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let Some(document) = self.files.documents.get(id) else {
            discard(self, cx);
            return;
        };
        if document.saving.is_some() {
            return;
        }
        if !document.dirty() {
            discard(self, cx);
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            self.tr("放弃未保存的修改？", "Discard unsaved changes?"),
            Some(&id.path),
            &[
                PromptButton::ok(self.tr("放弃修改", "Discard Changes")),
                PromptButton::cancel(self.tr("取消", "Cancel")),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, discard);
            }
        })
        .detach();
    }

    pub(super) fn source_editor_toolbar(&self, cx: &Context<Self>) -> Option<Div> {
        let (document, id) = self.active_document()?;
        let local = self.node.as_ref().is_some_and(crate::data::Node::is_local);
        let keyboard = self.project_keyboard_enabled();
        let palette = self.palette;
        let saving = document.saving.is_some();
        let outline_id = id.clone();
        let save_id = id.clone();
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(3.0))
                .when(symbols::navigable(document.language), |row| {
                    row.child(
                        self.navigation_tooltip(
                            self.icon_button("file-symbols", "list", 24.0)
                                .tab_index(0)
                                .tab_stop(keyboard)
                                .when(document.outline.is_some(), |button| {
                                    button.bg(palette.hover)
                                })
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.toggle_source_outline(&outline_id, cx)
                                })),
                            self.tr("跳转到函数", "Jump to Function"),
                        ),
                    )
                })
                .child(
                    self.navigation_tooltip(
                        self.icon_button("reload-source", "refresh-cw", 24.0)
                            .tab_index(0)
                            .tab_stop(keyboard && !saving)
                            .when(saving, |button| button.opacity(0.5))
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                let target = id.clone();
                                shell.discard_source_edits(&id, window, cx, move |shell, cx| {
                                    if shell.active_document_id() == Some(target.clone()) {
                                        shell.files.documents.remove(&target);
                                        shell.read_project(Some(Route::Source(target.path)), cx);
                                    }
                                });
                            })),
                        self.tr("重新从磁盘读取", "Reload from Disk"),
                    ),
                )
                .when(local, |row| {
                    let can_save = document.dirty() && !saving;
                    row.child(
                        self.button(
                            "save-source",
                            if saving {
                                self.tr("保存中…", "Saving…")
                            } else {
                                self.tr("保存", "Save")
                            },
                        )
                        .h(px(24.0))
                        .px(px(5.0))
                        .tab_index(0)
                        .tab_stop(keyboard && can_save)
                        .when(!can_save, |button| button.opacity(0.5))
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.save_active_source(&save_id, cx)
                        })),
                    )
                })
                .when(!local, |row| {
                    row.child(self.text(self.tr("只读", "Read Only"), 11.0, palette.muted))
                }),
        )
    }

    pub(super) fn source_editor_body(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (document, id) = self.active_document()?;
        let local = self.node.as_ref().is_some_and(crate::data::Node::is_local);
        let error = document.error.as_deref().map(|error| {
            self.tr(
                "未保存。修改已保留。",
                "Save failed. Your edits are still open.",
            )
            .to_owned()
                + " "
                + error
        });
        let palette = self.palette;
        let font = Theme::global(cx).mono_font_family.clone();
        let input = Input::new(&document.input)
            .h_full()
            .appearance(false)
            .disabled(!local);
        Some(
            div()
                .id("sidebar-code-editor")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .when_some(error, |body, error| {
                    body.child(self.project_note(&error, true))
                })
                .children(
                    document
                        .outline
                        .as_ref()
                        .map(|outline| self.source_outline(document, &id, outline, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .overflow_hidden()
                        .font_family(font)
                        .text_color(palette.text)
                        .bg(palette.bg)
                        .on_key_down(cx.listener(
                            move |shell, event: &gpui::KeyDownEvent, window, cx| {
                                let modifiers = event.keystroke.modifiers;
                                if event.keystroke.key == "s"
                                    && super::super::primary_modifier(modifiers)
                                    && !modifiers.alt
                                    && !modifiers.shift
                                {
                                    shell.save_active_source(&id, cx);
                                    window.prevent_default();
                                    cx.stop_propagation();
                                }
                            },
                        ))
                        .child(input),
                )
                .into_any_element(),
        )
    }

    fn source_outline(
        &self,
        document: &Document,
        id: &DocumentId,
        outline: &Outline,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(entries) = &outline.entries else {
            return self.project_note(self.tr("正在查找函数…", "Finding functions…"), false);
        };
        if entries.is_empty() {
            return self.project_note(
                self.tr(
                    "当前文件没有函数定义。",
                    "No function definitions in this file.",
                ),
                false,
            );
        }
        let palette = self.palette;
        div()
            .id("sidebar-code-outline")
            .flex_none()
            .max_h(px(158.0))
            .overflow_y_scroll()
            .border_b_1()
            .border_color(palette.line)
            .bg(palette.subtle)
            .children(entries.iter().enumerate().map(|(index, symbol)| {
                let input = document.input.clone();
                let id = id.clone();
                let position = symbol.position;
                self.button(("source-symbol", index), "")
                    .w_full()
                    .h(px(25.0))
                    .px_2()
                    .gap_2()
                    .justify_start()
                    .child(
                        self.text(symbol.name.clone(), 12.0, palette.text)
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        self.text((position.line + 1).to_string(), 11.0, palette.muted)
                            .flex_none(),
                    )
                    .tab_index(0)
                    .tab_stop(self.project_keyboard_enabled())
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        if let Some(document) = shell.files.documents.get_mut(&id) {
                            document.outline = None;
                        }
                        input.update(cx, |input, cx| {
                            input.set_cursor_position(position, window, cx)
                        });
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }

    pub(super) fn source_editor_text(&self) -> Option<SharedString> {
        let (document, _) = self.active_document()?;
        Some(if document.crlf {
            document.content().into()
        } else {
            document.value.clone()
        })
    }

    pub(super) fn source_tab_dirty(&self, id: &DocumentId) -> bool {
        self.files.documents.get(id).is_some_and(Document::dirty)
    }
}
