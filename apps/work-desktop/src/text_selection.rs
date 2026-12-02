//! Mouse selection and clipboard handling for a group of rendered text fragments.

use std::{
    cell::{OnceCell, RefCell},
    ops::Range,
    rc::Rc,
};

use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, CursorStyle, DispatchPhase, Entity, FocusHandle,
    Hsla, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, RenderOnce,
    SharedString, StyledText, TextLayout, TextRun, Window, canvas, div, prelude::*, px,
};

#[derive(Clone)]
pub(super) struct SelectionFragments {
    color: Hsla,
    state: Rc<OnceCell<Entity<Selection>>>,
    fragments: Rc<RefCell<Vec<Fragment>>>,
}

struct Fragment {
    source: SharedString,
    layout: Option<TextLayout>,
}

#[derive(Clone, PartialEq, Eq)]
struct Endpoint {
    fragment: usize,
    offset: usize,
    source: SharedString,
}

impl Fragment {
    fn endpoint(&self, fragment: usize, offset: usize) -> Endpoint {
        Endpoint {
            fragment,
            offset,
            source: self.source.clone(),
        }
    }
}

struct Selection {
    focus: FocusHandle,
    endpoints: Option<(Endpoint, Endpoint)>,
    dragging: bool,
}

impl Selection {
    fn ordered_endpoints(&self) -> Option<(&Endpoint, &Endpoint)> {
        let (anchor, head) = self.endpoints.as_ref()?;
        if (anchor.fragment, anchor.offset) <= (head.fragment, head.offset) {
            Some((anchor, head))
        } else {
            Some((head, anchor))
        }
    }

    fn range(&self, index: usize, text: &str) -> Option<Range<usize>> {
        let (start, end) = self.ordered_endpoints()?;
        if index < start.fragment
            || index > end.fragment
            || [start, end]
                .into_iter()
                .any(|point| point.fragment == index && !text.starts_with(point.source.as_ref()))
        {
            return None;
        }
        let from = if index == start.fragment {
            start.offset
        } else {
            0
        };
        let to = if index == end.fragment {
            end.offset
        } else {
            text.len()
        };
        Some(from..to)
    }

    fn selected_text(&self, fragments: &[Fragment]) -> Option<String> {
        let (start, end) = self.ordered_endpoints()?;
        let text = (start.fragment..=end.fragment)
            .map(|index| {
                let source = &fragments.get(index)?.source;
                source.get(self.range(index, source)?)
            })
            .collect::<Option<Vec<_>>>()?
            .join("\n");
        (!text.is_empty()).then_some(text)
    }
}

#[derive(IntoElement)]
pub(super) struct SelectableRegion {
    contents: AnyElement,
    fragments: SelectionFragments,
}

impl SelectableRegion {
    pub(super) fn new(
        color: Hsla,
        contents: impl FnOnce(SelectionFragments) -> AnyElement,
    ) -> Self {
        let fragments = SelectionFragments {
            color,
            state: Rc::new(OnceCell::new()),
            fragments: Rc::new(RefCell::new(Vec::new())),
        };
        Self {
            contents: contents(fragments.clone()),
            fragments,
        }
    }
}

impl RenderOnce for SelectableRegion {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state("text-selection", cx, |_, cx| Selection {
            focus: cx.focus_handle(),
            endpoints: None,
            dragging: false,
        });
        let focus = state.read(cx).focus.clone();
        let _ = self.fragments.state.set(state.clone());
        let key_state = state.clone();
        let key_fragments = Rc::clone(&self.fragments.fragments);
        let fragments = self.fragments.fragments;
        div()
            .track_focus(&focus)
            .min_w_0()
            .on_key_down(move |event, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if !super::primary_modifier(modifiers) || modifiers.shift || modifiers.alt {
                    return;
                }
                let fragments = key_fragments.borrow();
                match event.keystroke.key.as_str() {
                    "c" => {
                        let Some(text) = key_state.read(cx).selected_text(&fragments) else {
                            return;
                        };
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                    "a" => {
                        let Some(first) = fragments.first() else {
                            return;
                        };
                        let last = fragments.len() - 1;
                        key_state.update(cx, |selection, cx| {
                            selection.endpoints = Some((
                                first.endpoint(0, 0),
                                fragments[last].endpoint(last, fragments[last].source.len()),
                            ));
                            selection.dragging = false;
                            cx.notify();
                        });
                    }
                    _ => return,
                }
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(self.contents)
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let drag_state = state.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase != DispatchPhase::Capture || !event.dragging() {
                                return;
                            }
                            let current = drag_state.read(cx);
                            if !current.dragging || !current.focus.is_focused(window) {
                                return;
                            }
                            if let Some(point) =
                                nearest_endpoint(&fragments.borrow(), event.position)
                                && current
                                    .endpoints
                                    .as_ref()
                                    .is_some_and(|(_, head)| *head != point)
                            {
                                drag_state.update(cx, |selection, cx| {
                                    if let Some((_, head)) = &mut selection.endpoints {
                                        *head = point;
                                        cx.notify();
                                    }
                                });
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture
                                && event.button == MouseButton::Left
                                && state.read(cx).dragging
                            {
                                state.update(cx, |selection, _| selection.dragging = false);
                            }
                        });
                    },
                )
                .absolute(),
            )
    }
}

fn nearest_endpoint(fragments: &[Fragment], position: Point<Pixels>) -> Option<Endpoint> {
    let distance =
        |value: Pixels, low: Pixels, high: Pixels| (low - value).max(value - high).max(px(0.0));
    let (index, fragment, layout) = fragments
        .iter()
        .enumerate()
        .filter_map(|(index, fragment)| Some((index, fragment, fragment.layout.as_ref()?)))
        .min_by_key(|(_, _, layout)| {
            let bounds = layout.bounds();
            (
                distance(position.y, bounds.top(), bounds.bottom()),
                distance(position.x, bounds.left(), bounds.right()),
            )
        })?;
    Some(fragment.endpoint(index, byte_offset(layout, &fragment.source, position)))
}

fn byte_offset(layout: &TextLayout, source: &str, position: Point<Pixels>) -> usize {
    let offset = match layout.index_for_position(position) {
        Ok(index) | Err(index) => index.min(source.len()),
    };
    (0..=offset)
        .rev()
        .find(|&index| source.is_char_boundary(index))
        .unwrap_or(0)
}

impl SelectionFragments {
    pub(super) fn render_text(
        &self,
        window: &mut Window,
        cx: &mut App,
        source: SharedString,
        links: Vec<(Range<usize>, String)>,
        build: impl FnOnce(Option<Range<usize>>, Hsla) -> StyledText,
    ) -> AnyElement {
        if source.is_empty() {
            return build(None, self.color).into_any_element();
        }
        let state = self
            .state
            .get()
            .expect("text belongs to a selection region")
            .clone();
        let mut fragments = self.fragments.borrow_mut();
        let index = fragments.len();
        fragments.push(Fragment {
            source: source.clone(),
            layout: None,
        });
        let selection = state.read(cx);
        let focus = selection.focus.clone();
        let range = focus
            .is_focused(window)
            .then(|| selection.range(index, &source))
            .flatten()
            .filter(|range| !range.is_empty());
        drop(fragments);
        let text = build(range, self.color);
        let layout = text.layout().clone();
        let click_layout = layout.clone();
        let link_layout = layout.clone();
        let fragments = Rc::clone(&self.fragments);
        let click_state = state.clone();
        div()
            .id(("selectable-text", index))
            .min_w_0()
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                let point = Endpoint {
                    fragment: index,
                    offset: byte_offset(&click_layout, &source, event.position),
                    source: source.clone(),
                };
                focus.focus(window);
                click_state.update(cx, |selection, cx| {
                    let anchor = selection
                        .endpoints
                        .take()
                        .filter(|_| event.modifiers.shift)
                        .map_or_else(|| point.clone(), |(anchor, _)| anchor);
                    selection.endpoints = Some((anchor, point));
                    selection.dragging = true;
                    cx.notify();
                });
                window.prevent_default();
            })
            .when(!links.is_empty(), |text| {
                text.on_click(move |event, _, cx| {
                    let ClickEvent::Mouse(click) = event else {
                        return;
                    };
                    if click.down.button != MouseButton::Left
                        || click.up.button != MouseButton::Left
                        || state
                            .read(cx)
                            .endpoints
                            .as_ref()
                            .is_some_and(|(anchor, head)| anchor != head)
                    {
                        return;
                    }
                    let (Ok(down), Ok(up)) = (
                        link_layout.index_for_position(click.down.position),
                        link_layout.index_for_position(click.up.position),
                    ) else {
                        return;
                    };
                    if let Some((_, url)) = links
                        .iter()
                        .find(|(range, _)| range.contains(&down) && range.contains(&up))
                    {
                        cx.open_url(url);
                    }
                })
            })
            .child(text)
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, _, _| {
                        fragments.borrow_mut()[index].layout = Some(layout);
                    },
                )
                .absolute(),
            )
            .into_any_element()
    }
}

pub(super) fn highlight_selection(
    runs: Vec<TextRun>,
    range: Range<usize>,
    color: Hsla,
) -> Vec<TextRun> {
    let mut highlighted = Vec::with_capacity(runs.len() + 2);
    let mut start = 0;
    for mut run in runs {
        let end = start + run.len;
        let from = range.start.clamp(start, end);
        let to = range.end.clamp(start, end);
        if from < to {
            if start < from {
                highlighted.push(TextRun {
                    len: from - start,
                    ..run.clone()
                });
            }
            highlighted.push(TextRun {
                len: to - from,
                background_color: Some(color),
                ..run.clone()
            });
            run.len = end - to;
        }
        if run.len > 0 {
            highlighted.push(run);
        }
        start = end;
    }
    highlighted
}
