use gpui::{
    App, Bounds, Context, FocusHandle, IntoElement, Pixels, WeakFocusHandle, Window, div,
    prelude::*, px,
};

use super::{Row, Shell, editor::SearchInput};
use crate::icons::icon;

pub(super) struct Find {
    pub(super) open: bool,
    pub(super) input: SearchInput,
    scope: FocusHandle,
    return_focus: Option<WeakFocusHandle>,
    query: String,
    matches: Vec<(usize, String)>,
    current: Option<usize>,
    jump: bool,
}

impl Find {
    pub(super) fn new(cx: &Context<Shell>) -> Self {
        Self {
            open: false,
            input: SearchInput::new(cx),
            scope: cx.focus_handle(),
            return_focus: None,
            query: String::new(),
            matches: Vec::new(),
            current: None,
            jump: false,
        }
    }

    pub(super) fn reset(&mut self) {
        self.open = false;
        self.input.clear();
        self.return_focus = None;
        self.query.clear();
        self.matches.clear();
        self.current = None;
        self.jump = false;
    }

    pub(super) fn refresh(&mut self, rows: &[Row], rows_changed: bool) {
        if !self.open {
            return;
        }
        let query = self.input.buffer.text.trim();
        let query_changed = if self.input.buffer.is_committed() {
            let query = query.to_lowercase();
            if query != self.query {
                self.query = query;
                true
            } else {
                false
            }
        } else {
            false
        };
        if !query_changed && !rows_changed {
            return;
        }
        let previous = self.current.map(|index| self.matches[index].1.as_str());
        let matches: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                if self.query.is_empty() {
                    return false;
                }
                let text = match row {
                    Row::User { text, .. } => text,
                    Row::Assistant { view, .. } => &view.copy_text,
                    Row::Notice { view, .. } => &view.copy_text,
                    Row::Failure { detail, .. } => detail,
                    Row::Activity { .. } | Row::Stopped { .. } => return false,
                };
                text.to_lowercase().contains(&self.query)
            })
            .map(|(index, row)| (index, row.key().to_owned()))
            .collect();
        let retained = previous
            .filter(|_| !query_changed)
            .and_then(|key| matches.iter().position(|(_, candidate)| candidate == key));
        self.current = retained.or_else(|| (!matches.is_empty()).then_some(0));
        self.jump = self.current.is_some() && (self.jump || retained.is_none());
        self.matches = matches;
    }

    pub(super) fn active_row(&self) -> Option<usize> {
        self.current.map(|index| self.matches[index].0)
    }
}

impl Shell {
    pub(super) fn transcript_search_visible(&self) -> bool {
        self.session.is_some() && self.overlay.is_none() && self.navigation_keyboard_enabled()
    }

    pub(super) fn open_transcript_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let find = &mut self.transcript_search;
        if !find.open {
            find.return_focus = window.focused(cx).map(|focus| focus.downgrade());
            find.open = true;
        }
        self.composer_config.close_menu();
        self.browser.restore_composer_focus();
        self.input_dragging = false;
        find.input.buffer.select_all();
        find.input.focus.focus(window);
        cx.notify();
    }

    pub(super) fn close_transcript_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let find = &mut self.transcript_search;
        if !find.open {
            return false;
        }
        let focused = find.scope.contains_focused(window, cx);
        let return_focus = find.return_focus.take().and_then(|focus| focus.upgrade());
        find.reset();
        self.input_dragging = false;
        if focused {
            if let Some(focus) = return_focus.filter(|focus| focus.contains(focus, window)) {
                focus.focus(window);
            } else {
                self.focus_composer(window);
            }
        }
        cx.notify();
        true
    }

    pub(super) fn sync_transcript_search(
        &mut self,
        visible: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !visible {
            self.close_transcript_search(window, cx);
        }
        if !self.transcript_search.open
            && self.transcript_search.scope.contains_focused(window, cx)
            && self.navigation_keyboard_enabled()
        {
            self.focus_composer(window);
        }
        self.refresh_transcript_search(false);
    }

    pub(super) fn refresh_transcript_search(&mut self, rows_changed: bool) {
        let rows = if self.session.is_some() && self.session == self.transcript_session {
            self.rows.as_slice()
        } else {
            &[]
        };
        self.transcript_search.refresh(rows, rows_changed);
    }

    pub(super) fn step_transcript_search(&mut self, previous: bool, cx: &mut Context<Self>) {
        self.refresh_transcript_search(false);
        let find = &mut self.transcript_search;
        if let Some(current) = find.current {
            let len = find.matches.len();
            find.current = Some(if previous {
                current.checked_sub(1).unwrap_or(len - 1)
            } else {
                (current + 1) % len
            });
            find.jump = true;
            cx.notify();
        }
    }

    pub(super) fn transcript_search_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let find = &self.transcript_search;
        let palette = self.palette;
        let status = match find.current {
            Some(current) => format!("{} / {}", current + 1, find.matches.len()),
            None if !find.query.is_empty() => "无匹配消息".to_owned(),
            None => String::new(),
        };
        div()
            .track_focus(&find.scope)
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(palette.line)
            .bg(palette.bg)
            .child(icon("search", 14.0, palette.muted))
            .child(self.transcript_find_input(cx))
            .when(!status.is_empty(), |bar| {
                bar.child(self.text(status, 12.0, palette.muted).flex_none())
            })
            .children(
                [
                    ("find-previous", "上一个", true),
                    ("find-next", "下一个", false),
                ]
                .map(|(id, label, previous)| {
                    self.button(id, label)
                        .when(find.current.is_none(), |button| {
                            button.opacity(0.5).cursor_default()
                        })
                        .when(find.current.is_some(), |button| {
                            button
                                .tab_index(0)
                                .tab_stop(true)
                                .focus(|style| style.bg(palette.hover))
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.step_transcript_search(previous, cx);
                                }))
                        })
                }),
            )
            .child(
                self.button("find-close", "关闭")
                    .tab_index(0)
                    .tab_stop(true)
                    .focus(|style| style.bg(palette.hover))
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.close_transcript_search(window, cx);
                    })),
            )
    }

    pub(super) fn transcript_search_layout(
        &self,
        reading_layout: impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static,
        cx: &Context<Self>,
    ) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
        let view = cx.weak_entity();
        let session = self.session;
        let find = &self.transcript_search;
        let active = find
            .current
            .filter(|_| find.jump)
            .map(|index| find.matches[index].clone());
        let scroll = self.transcript_scroll.clone();
        move |bounds, window, cx| {
            let jump = active.as_ref().and_then(|(index, key)| {
                let row = bounds.get(*index)?;
                let target = (scroll.offset().y + scroll.bounds().top() + px(8.0) - row.top())
                    .clamp(-scroll.max_offset().height, px(0.0));
                Some((key, target))
            });
            reading_layout(bounds, window, cx);
            let Some((key, target)) = jump else { return };
            let view = view.clone();
            let key = key.clone();
            window.defer(cx, move |_, cx| {
                let _ = view.update(cx, |shell, cx| {
                    let find = &mut shell.transcript_search;
                    if shell.session == session
                        && find.jump
                        && find
                            .current
                            .is_some_and(|current| find.matches[current].1 == key)
                    {
                        find.jump = false;
                        shell.reading.scroll_to(&shell.transcript_scroll, target);
                        cx.notify();
                    }
                });
            });
        }
    }
}
