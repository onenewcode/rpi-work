//! Mouse selection and clipboard handling for a group of rendered text fragments.

use std::{
    cell::{OnceCell, RefCell},
    ops::Range,
    rc::Rc,
};

#[cfg(not(target_os = "macos"))]
use std::time::Duration;

use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, CursorStyle, DispatchPhase, Entity, FocusHandle,
    HitboxBehavior, Hsla, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    RenderOnce, SharedString, StyledText, Task, TextLayout, TextRun, Window, canvas, div,
    prelude::*, px,
};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone)]
pub(super) struct SelectionFragments {
    color: Hsla,
    state: Rc<OnceCell<Entity<Selection>>>,
    fragments: Rc<RefCell<Vec<Fragment>>>,
    link_target: LinkTarget,
}

#[derive(Clone, Copy)]
pub(super) enum LinkTarget {
    External,
    Inspector,
}

impl LinkTarget {
    fn open(self, url: &str, window: &mut Window, cx: &mut App) {
        match self {
            Self::External => cx.open_url(url),
            Self::Inspector => super::Shell::open_message_link(url, window, cx),
        }
    }
}

struct Fragment {
    source: SharedString,
    block: TextBlock,
    layout: Option<TextLayout>,
}

#[derive(Clone, Copy)]
pub(super) enum TextBlock {
    Markdown,
    Plain,
    Code,
}

#[derive(Clone, Copy)]
enum Unit {
    Character,
    Word,
    Block,
}

impl Unit {
    fn range(self, source: &str, offset: usize, block: TextBlock) -> Range<usize> {
        match self {
            Self::Character => offset..offset,
            Self::Word => source
                .split_word_bound_indices()
                .map(|(start, word)| start..start + word.len())
                .find(|range| range.contains(&offset))
                .unwrap_or(offset..offset),
            Self::Block => match block {
                TextBlock::Markdown => 0..source.len(),
                TextBlock::Plain => paragraph_at(source, offset),
                TextBlock::Code => {
                    let line = line_at(source, offset);
                    line.start..trim_carriage_return(source, line.end)
                }
            },
        }
    }
}

fn line_at(source: &str, offset: usize) -> Range<usize> {
    let start = source[..offset].rfind('\n').map_or(0, |index| index + 1);
    let end = source[offset..]
        .find('\n')
        .map_or(source.len(), |index| offset + index);
    start..end
}

fn paragraph_at(source: &str, offset: usize) -> Range<usize> {
    let line = line_at(source, offset);
    let (mut start, mut end) = (line.start, line.end);
    if !source[line].trim().is_empty() {
        if let Some(before) = source[..start].strip_suffix('\n') {
            for line in before
                .rsplit('\n')
                .take_while(|line| !line.trim().is_empty())
            {
                start -= line.len() + 1;
            }
        }
        if let Some(after) = source[end..].strip_prefix('\n') {
            for line in after.split('\n').take_while(|line| !line.trim().is_empty()) {
                end += line.len() + 1;
            }
        }
    }
    start..trim_carriage_return(source, end)
}

fn trim_carriage_return(source: &str, end: usize) -> usize {
    end - usize::from(source[..end].ends_with('\r'))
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

impl Endpoint {
    fn position(&self) -> (usize, usize) {
        (self.fragment, self.offset)
    }

    fn at(&self, offset: usize) -> Self {
        Self {
            offset,
            ..self.clone()
        }
    }
}

struct Drag {
    start: Endpoint,
    end: Endpoint,
    unit: Unit,
}

impl Drag {
    fn extend(&self, point: &Endpoint, block: TextBlock) -> (Endpoint, Endpoint) {
        let range = self.unit.range(&point.source, point.offset, block);
        if point.position() < self.start.position() {
            (self.end.clone(), point.at(range.start))
        } else if point.position() >= self.end.position() {
            (self.start.clone(), point.at(range.end))
        } else {
            (self.start.clone(), self.end.clone())
        }
    }
}

struct Selection {
    focus: FocusHandle,
    endpoints: Option<(Endpoint, Endpoint)>,
    drag: Option<Drag>,
    pending_link: Option<Task<()>>,
}

impl Selection {
    fn ordered_endpoints(&self) -> Option<(&Endpoint, &Endpoint)> {
        let (anchor, head) = self.endpoints.as_ref()?;
        if anchor.position() <= head.position() {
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

    fn has_selection(&self) -> bool {
        self.endpoints
            .as_ref()
            .is_some_and(|(anchor, head)| anchor.position() != head.position())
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
            link_target: LinkTarget::External,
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
            drag: None,
            pending_link: None,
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
                let primary =
                    super::primary_modifier(modifiers) && !modifiers.shift && !modifiers.alt;
                let fragments = key_fragments.borrow();
                match event.keystroke.key.as_str() {
                    "escape" if !modifiers.modified() => {
                        if !key_state.read(cx).has_selection() {
                            return;
                        }
                        key_state.update(cx, |selection, cx| {
                            selection.endpoints = None;
                            selection.drag = None;
                            cx.notify();
                        });
                    }
                    key if primary
                        && (key == "c" || (cfg!(not(target_os = "macos")) && key == "insert")) =>
                    {
                        let Some(text) = key_state.read(cx).selected_text(&fragments) else {
                            return;
                        };
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                    "a" if primary => {
                        let Some(first) = fragments.first() else {
                            return;
                        };
                        let last = fragments.len() - 1;
                        key_state.update(cx, |selection, cx| {
                            selection.endpoints = Some((
                                first.endpoint(0, 0),
                                fragments[last].endpoint(last, fragments[last].source.len()),
                            ));
                            selection.drag = None;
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
                            let Some(drag) = current
                                .drag
                                .as_ref()
                                .filter(|_| current.focus.is_focused(window))
                            else {
                                return;
                            };
                            let Some((point, block)) =
                                nearest_endpoint(&fragments.borrow(), event.position)
                            else {
                                return;
                            };
                            let endpoints = drag.extend(&point, block);
                            if current.endpoints.as_ref() != Some(&endpoints) {
                                drag_state.update(cx, |selection, cx| {
                                    selection.endpoints = Some(endpoints);
                                    cx.notify();
                                });
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture
                                && event.button == MouseButton::Left
                                && state.read(cx).drag.is_some()
                            {
                                state.update(cx, |selection, cx| {
                                    selection.drag = None;
                                    cx.notify();
                                });
                            }
                        });
                    },
                )
                .absolute(),
            )
    }
}

fn nearest_endpoint(
    fragments: &[Fragment],
    position: Point<Pixels>,
) -> Option<(Endpoint, TextBlock)> {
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
    let offset = byte_offset(layout, &fragment.source, position);
    Some((fragment.endpoint(index, offset), fragment.block))
}

#[cfg(target_os = "windows")]
fn double_click_interval() -> Duration {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetDoubleClickTime() -> u32;
    }
    // SAFETY: GetDoubleClickTime takes no arguments and returns milliseconds.
    Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }))
}

#[cfg(target_os = "macos")]
use crate::macos::double_click_interval;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn double_click_interval() -> Duration {
    // GPUI uses 400 ms for consecutive clicks on X11 and Wayland.
    Duration::from_millis(400)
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

fn link_at(
    layout: &TextLayout,
    links: &[(Range<usize>, String)],
    position: Point<Pixels>,
) -> Option<usize> {
    let offset = layout.index_for_position(position).ok()?;
    links.iter().position(|(range, _)| range.contains(&offset))
}

impl SelectionFragments {
    pub(super) fn opens_links_in_inspector(&self) -> bool {
        matches!(self.link_target, LinkTarget::Inspector)
    }

    pub(super) fn with_link_target(mut self, link_target: LinkTarget) -> Self {
        self.link_target = link_target;
        self
    }

    pub(super) fn render_text(
        &self,
        window: &mut Window,
        cx: &mut App,
        source: SharedString,
        block: TextBlock,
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
            block,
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
        let cursor_layout = layout.clone();
        let fragments = Rc::clone(&self.fragments);
        let click_state = state.clone();
        let hover_state = state.clone();
        let link_target = self.link_target;
        let links = (!links.is_empty()).then(|| Rc::new(links));
        let click_links = links.clone();
        let has_links = links.is_some();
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
                let extend = event.modifiers.shift && focus.is_focused(window);
                focus.focus(window);
                click_state.update(cx, |selection, cx| {
                    selection.pending_link = None;
                    let drag = if let Some((anchor, _)) =
                        selection.endpoints.as_ref().filter(|_| extend)
                    {
                        Drag {
                            start: anchor.clone(),
                            end: anchor.clone(),
                            unit: Unit::Character,
                        }
                    } else {
                        let unit = match event.click_count {
                            0 | 1 => Unit::Character,
                            2 => Unit::Word,
                            _ => Unit::Block,
                        };
                        let range = unit.range(&source, point.offset, block);
                        Drag {
                            start: point.at(range.start),
                            end: point.at(range.end),
                            unit,
                        }
                    };
                    selection.endpoints = Some(drag.extend(&point, block));
                    selection.drag = Some(drag);
                    cx.notify();
                });
                window.prevent_default();
            })
            .when_some(click_links, |text, links| {
                text.on_click(move |event, window, cx| {
                    let ClickEvent::Mouse(click) = event else {
                        return;
                    };
                    if click.down.button != MouseButton::Left
                        || click.up.button != MouseButton::Left
                        || click.down.click_count != 1
                        || click.down.modifiers.shift
                        || state.read(cx).has_selection()
                    {
                        return;
                    }
                    let Some(link) = link_at(&link_layout, &links, click.down.position) else {
                        return;
                    };
                    if link_at(&link_layout, &links, click.up.position) != Some(link) {
                        return;
                    }
                    let (_, url) = &links[link];
                    if super::primary_modifier(click.down.modifiers) {
                        cx.open_url(url);
                        return;
                    }
                    // Give a second press time to select the link text instead.
                    let url = url.clone();
                    state.update(cx, |selection, cx| {
                        let delay = cx.background_executor().timer(double_click_interval());
                        selection.pending_link =
                            Some(cx.spawn_in(window, async move |state, cx| {
                                delay.await;
                                let _ = cx.update(|window, cx| {
                                    if state
                                        .update(cx, |selection, _| selection.pending_link = None)
                                        .is_ok()
                                    {
                                        link_target.open(&url, window, cx);
                                    }
                                });
                            }));
                    });
                })
            })
            .child(text)
            .child(
                canvas(
                    move |_, window, _| {
                        has_links.then(|| {
                            window.insert_hitbox(cursor_layout.bounds(), HitboxBehavior::Normal)
                        })
                    },
                    move |_, hitbox, window, cx| {
                        fragments.borrow_mut()[index].layout = Some(layout.clone());
                        let (Some(hitbox), Some(links)) = (hitbox, links) else {
                            return;
                        };
                        let cursor_hitbox = hitbox.clone();
                        let over_link = move |position, window: &Window, cx: &App| {
                            cursor_hitbox.is_hovered(window)
                                && hover_state.read(cx).drag.is_none()
                                && link_at(&layout, &links, position).is_some()
                        };
                        let hovered = over_link(window.mouse_position(), window, cx);
                        if hovered {
                            window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                        }
                        let view = window.current_view();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble
                                && over_link(event.position, window, cx) != hovered
                            {
                                cx.notify(view);
                            }
                        });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_selection_respects_unicode_boundaries() {
        let text = "你好 cafe\u{301}! 👩‍💻";
        for (offset, expected) in [
            (0, "你"),
            (text.find('\u{301}').unwrap(), "cafe\u{301}"),
            (text.find('👩').unwrap(), "👩‍💻"),
        ] {
            assert_eq!(
                &text[Unit::Word.range(text, offset, TextBlock::Plain)],
                expected
            );
        }
    }

    #[test]
    fn triple_click_uses_the_rendered_block_or_logical_line() {
        let text = "第一行\r\n续行\r\n \t\r\n下一段";
        let offset = text.find('续').unwrap();
        assert_eq!(
            &text[Unit::Block.range(text, offset, TextBlock::Plain)],
            "第一行\r\n续行"
        );
        assert_eq!(
            &text[Unit::Block.range(text, offset, TextBlock::Markdown)],
            text
        );
        assert_eq!(
            &text[Unit::Block.range(text, offset, TextBlock::Code)],
            "续行"
        );
        assert_eq!(&text[paragraph_at(text, text.len())], "下一段");
    }

    #[test]
    fn word_drag_keeps_the_origin_selected_in_both_directions() {
        let origin = Endpoint {
            fragment: 1,
            offset: 0,
            source: "second".into(),
        };
        let drag = Drag {
            start: origin.clone(),
            end: origin.at(6),
            unit: Unit::Word,
        };
        let left = Endpoint {
            fragment: 0,
            offset: 2,
            source: "first".into(),
        };
        let (anchor, head) = drag.extend(&left, TextBlock::Markdown);
        assert_eq!((anchor.position(), head.position()), ((1, 6), (0, 0)));
        let right = Endpoint {
            fragment: 2,
            offset: 2,
            source: "third".into(),
        };
        let (anchor, head) = drag.extend(&right, TextBlock::Markdown);
        assert_eq!((anchor.position(), head.position()), ((1, 0), (2, 5)));
        let (anchor, head) = drag.extend(&origin.at(3), TextBlock::Markdown);
        assert_eq!((anchor.position(), head.position()), ((1, 0), (1, 6)));
    }
}
