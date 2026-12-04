//! Native layout for the shared Markdown presentation tree.

use std::{ops::Range, time::Duration};

use gpui::{
    AnyElement, App, ClipboardItem, Context, Div, FontStyle, FontWeight, HighlightStyle,
    IntoElement, RenderOnce, ScrollHandle, SharedString, StrikethroughStyle, StyledText, Task,
    TextAlign, TextRun, TextStyle, UnderlineStyle, Window, combine_highlights, div, prelude::*, px,
    relative,
};
use work_viewmodel::conversation::markdown::{CodeToken, Element as Tag, MarkdownView, Node};

use super::{
    Shell,
    text_selection::{SelectableRegion, SelectionFragments, TextBlock, highlight_selection},
};
use crate::{icons::icon, theme::Palette};

#[cfg(target_os = "macos")]
pub(super) const CODE_FONT: &str = "Menlo";
#[cfg(target_os = "windows")]
pub(super) const CODE_FONT: &str = "Consolas";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) const CODE_FONT: &str = "DejaVu Sans Mono";

impl Shell {
    pub(super) fn rich_answer(
        &self,
        key: &str,
        view: &MarkdownView,
        progress: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let code_outlet = |language: &str, index, code| {
            let instance = format!("{key}/{index}/{language}");
            let input = super::desktop_plugins::Input {
                instance: Some(&instance),
                tool: Some(language),
                ..Default::default()
            };
            let mut elements = self.plugin_items_with_default(
                work_plugin_api::UiSlot::MarkdownCodeBlock,
                input,
                vec![code],
                cx,
            );
            elements.extend(self.plugin_items(
                work_plugin_api::UiSlot::MarkdownCodeAfter,
                input,
                cx,
            ));
            elements
        };
        self.render_markdown_with_code(
            key,
            view,
            progress,
            self.navigation_keyboard_enabled() && self.overlay.is_none(),
            Some(&code_outlet),
        )
    }

    pub(super) fn render_markdown(
        &self,
        key: &str,
        view: &MarkdownView,
        progress: bool,
        keyboard: bool,
    ) -> impl IntoElement {
        self.render_markdown_with_code(key, view, progress, keyboard, None)
    }

    fn render_markdown_with_code(
        &self,
        key: &str,
        view: &MarkdownView,
        progress: bool,
        keyboard: bool,
        code_outlet: Option<&CodeOutlet<'_>>,
    ) -> gpui::Stateful<Div> {
        let index = std::cell::Cell::new(0);
        let font_size = self.preferences.font_size();
        let selection = SelectableRegion::new(self.palette.info.opacity(0.24), |fragments| {
            let render = Markdown {
                palette: self.palette,
                font_size,
                code_size: self.preferences.code_size(),
                code_numbers: self.preferences.code_numbers,
                keyboard,
                keyboard_focus: self.reading_keyboard_focus,
                spacing: if self.preferences.compact { 10.0 } else { 15.0 },
                fragments,
                code_outlet,
                code_index: &index,
            };
            render
                .blocks(&view.nodes, render.spacing)
                .into_any_element()
        });
        div()
            .id(SharedString::from(key.to_owned()))
            .min_w_0()
            .text_color(if progress {
                self.palette.muted
            } else {
                self.palette.text
            })
            .text_size(px(font_size))
            .line_height(px(self.preferences.line_height()))
            .child(selection)
            .when(view.plain, |answer| {
                answer.child(self.text("内容较复杂，已按原文显示。", 12.0, self.palette.muted))
            })
    }

    pub(super) fn selectable_message(&self, text: &str) -> impl IntoElement {
        SelectableRegion::new(self.palette.info.opacity(0.24), |fragments| {
            SelectableCode {
                text: text.to_owned().into(),
                block: TextBlock::Plain,
                highlights: Vec::new(),
                fragments,
            }
            .into_any_element()
        })
    }

    pub(super) fn tool_output(
        &self,
        id: &'static str,
        source: &str,
        path: Option<&str>,
        wrap: bool,
    ) -> impl IntoElement {
        let palette = self.palette;
        let mut display = String::new();
        let mut highlights = Vec::new();
        if let Some(path) = path {
            for (index, line) in
                work_viewmodel::conversation::code_tokens::tokenize_file(source, path)
                    .into_iter()
                    .enumerate()
            {
                if index > 0 {
                    display.push('\n');
                }
                for token in line {
                    let start = display.len();
                    display.push_str(token.text);
                    highlights.push((
                        start..display.len(),
                        HighlightStyle {
                            color: Some(palette.code_token(token.class)),
                            ..Default::default()
                        },
                    ));
                }
            }
        } else {
            display.push_str(source.strip_suffix('\n').unwrap_or(source));
        }
        ReadingScroll {
            id,
            keyboard: self.navigation_keyboard_enabled() && self.overlay.is_none(),
            focus: if self.reading_keyboard_focus {
                palette.info
            } else {
                gpui::transparent_black()
            },
            viewport: div()
                .flex()
                .items_start()
                .min_w_0()
                .max_h(px(320.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(gpui::transparent_black())
                .font_family(CODE_FONT)
                .text_color(palette.text)
                .text_size(px(12.0))
                .line_height(px(18.0))
                .when(!wrap, |viewport| viewport.whitespace_nowrap())
                .child(
                    div()
                        .when(wrap, |text| text.flex_1().min_w_0())
                        .when(!wrap, |text| text.flex_none())
                        .child(SelectableRegion::new(
                            palette.info.opacity(0.24),
                            |fragments| {
                                SelectableCode {
                                    text: display.into(),
                                    block: TextBlock::Code,
                                    highlights,
                                    fragments,
                                }
                                .into_any_element()
                            },
                        )),
                ),
        }
    }
}

type CodeOutlet<'a> = dyn Fn(&str, usize, AnyElement) -> Vec<AnyElement> + 'a;

struct Markdown<'a> {
    palette: Palette,
    font_size: f32,
    code_size: f32,
    code_numbers: bool,
    keyboard: bool,
    keyboard_focus: bool,
    spacing: f32,
    fragments: SelectionFragments,
    code_outlet: Option<&'a CodeOutlet<'a>>,
    code_index: &'a std::cell::Cell<usize>,
}

impl Markdown<'_> {
    fn blocks(&self, nodes: &[Node], gap: f32) -> Div {
        let mut column = div().flex().flex_col().min_w_0();
        if let Some(card) =
            super::message_attachments::markdown_link(nodes, self.palette, self.keyboard)
        {
            return column.child(card);
        }
        let mut inline_start = 0;
        for (index, node) in nodes.iter().enumerate() {
            if let Some(block) = self.block(node) {
                if inline_start < index {
                    column = column.child(
                        div()
                            .mt(px(block_gap(nodes, inline_start, gap)))
                            .child(self.inline(&nodes[inline_start..index])),
                    );
                }
                column = column.child(
                    div()
                        .id(("block", index))
                        .min_w_0()
                        .mt(px(block_gap(nodes, index, gap)))
                        .child(block),
                );
                inline_start = index + 1;
            }
        }
        if inline_start < nodes.len() {
            column = column.child(
                div()
                    .mt(px(block_gap(nodes, inline_start, gap)))
                    .child(self.inline(&nodes[inline_start..])),
            );
        }
        column
    }

    fn block(&self, node: &Node) -> Option<AnyElement> {
        let (tag, children, start) = match node {
            Node::CodeBlock {
                code,
                language,
                tokens,
            } => {
                let index = self.code_index.get();
                self.code_index.set(index + 1);
                let code = self.code(code, language, tokens).into_any_element();
                let content = match self.code_outlet {
                    Some(outlet) => outlet(language, index, code),
                    None => vec![code],
                };
                return Some(div().min_w_0().children(content).into_any_element());
            }
            Node::Element {
                tag,
                children,
                start,
            } => (*tag, children.as_slice(), *start),
            _ => return None,
        };
        let block = match tag {
            Tag::Div => self.blocks(children, self.spacing),
            Tag::P => {
                super::message_attachments::markdown_link(children, self.palette, self.keyboard)
                    .unwrap_or_else(|| div().child(self.inline(children)))
            }
            Tag::H1 | Tag::H2 | Tag::H3 | Tag::H4 | Tag::H5 | Tag::H6 => {
                let size = match tag {
                    Tag::H1 => self.font_size + 6.0,
                    Tag::H2 => self.font_size + 3.0,
                    Tag::H3 => self.font_size + 1.0,
                    _ => self.font_size,
                };
                div()
                    .text_size(px(size))
                    .line_height(px(size * 1.36))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.inline(children))
            }
            Tag::Blockquote => div()
                .flex()
                .gap(px(12.0))
                .text_color(self.palette.muted)
                .child(
                    div()
                        .w(px(2.0))
                        .flex_none()
                        .rounded_full()
                        .bg(self.palette.line),
                )
                .child(
                    self.blocks(children, self.spacing * 0.6)
                        .flex_1()
                        .py(px(2.0)),
                ),
            Tag::Ul | Tag::Ol => self.list(children, start),
            Tag::Table => return Some(self.table(children).into_any_element()),
            Tag::Hr => div().h(px(1.0)).bg(self.palette.line),
            _ => return None,
        };
        Some(block.into_any_element())
    }

    fn list(&self, items: &[Node], start: Option<u64>) -> Div {
        let digits = start.map_or(1, |first| {
            first
                .saturating_add(items.len().saturating_sub(1) as u64)
                .to_string()
                .len()
        });
        let marker_width = self.font_size * (0.55 * digits as f32 + 0.45);
        div()
            .flex()
            .flex_col()
            .gap(px(self.spacing / 3.0))
            .children(items.iter().enumerate().filter_map(|(index, item)| {
                let Node::Element {
                    tag: Tag::Li,
                    children,
                    ..
                } = item
                else {
                    return None;
                };
                let task = matches!(children.first(), Some(Node::Task { .. }))
                    || matches!(children.first(), Some(Node::Element { tag: Tag::P, children, .. })
                        if matches!(children.first(), Some(Node::Task { .. })));
                let marker = if task {
                    String::new()
                } else {
                    start.map_or_else(
                        || "•".into(),
                        |first| format!("{}.", first.saturating_add(index as u64)),
                    )
                };
                Some(
                    div()
                        .id(("item", index))
                        .flex()
                        .gap(px(8.0))
                        .when(!task, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .w(px(marker_width))
                                    .text_align(TextAlign::Right)
                                    .text_color(self.palette.muted)
                                    .child(marker),
                            )
                        })
                        .child(self.blocks(children, 4.0).flex_1()),
                )
            }))
    }

    fn table(&self, sections: &[Node]) -> impl IntoElement {
        let rows: Vec<_> = sections
            .iter()
            .flat_map(|section| match section {
                Node::Element { children, .. } => children.as_slice(),
                _ => &[],
            })
            .filter_map(|row| match row {
                Node::Element {
                    tag: Tag::Tr,
                    children,
                    ..
                } => Some(children.as_slice()),
                _ => None,
            })
            .collect();
        let columns = rows.iter().map(|row| row.len()).max().unwrap_or(0).max(1);
        let cell_width = relative(1.0 / columns as f32);
        let row_count = rows.len();
        let cell_font_size = self.font_size - 2.0;
        let border = self.palette.line;
        let focus = if self.keyboard_focus {
            self.palette.muted
        } else {
            border
        };
        let viewport = div()
            .w_full()
            .min_w_0()
            .rounded(px(9.0))
            .border_1()
            .border_color(border)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w(px(columns as f32 * 128.0))
                    .children(rows.into_iter().enumerate().map(|(row, cells)| {
                        div()
                            .id(("row", row))
                            .flex()
                            .flex_none()
                            .when(row + 1 < row_count, |row| {
                                row.border_b_1().border_color(self.palette.line)
                            })
                            .when(row == 0, |row| {
                                row.rounded_t(px(8.0)).bg(self.palette.subtle)
                            })
                            .children(cells.iter().filter_map(|cell| {
                                let Node::Element { tag, children, .. } = cell else {
                                    return None;
                                };
                                Some(
                                    div()
                                        .flex_none()
                                        .w(cell_width)
                                        .min_w_0()
                                        .px(px(12.0))
                                        .py(px(8.0))
                                        .text_size(px(cell_font_size))
                                        .line_height(px(cell_font_size * 1.55))
                                        .when(*tag == Tag::Th, |cell| {
                                            cell.font_weight(FontWeight::SEMIBOLD)
                                        })
                                        .child(self.inline(children)),
                                )
                            }))
                    })),
            );
        ReadingScroll {
            id: "table",
            viewport,
            keyboard: self.keyboard,
            focus,
        }
    }

    fn code(&self, code: &str, language: &str, tokens: &[CodeToken]) -> impl IntoElement {
        let copy = SharedString::from(code.to_owned());
        let display = code.strip_suffix('\n').unwrap_or(code);
        let lines = if code.is_empty() {
            0
        } else {
            display.split('\n').count()
        };
        let numbers = (self.code_numbers && lines > 0 && lines <= 10_000).then(|| {
            (1..=lines)
                .map(|line| line.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        });
        let mut offset = 0;
        let highlights: Vec<_> = tokens
            .iter()
            .filter_map(|token| {
                let start = offset;
                offset += token.text.len();
                let end = offset.min(display.len());
                (start < end).then_some((
                    start..end,
                    HighlightStyle {
                        color: Some(match token.class {
                            "code-token-keyword" => self.palette.markdown_keyword,
                            "code-token-number" | "code-token-literal" => self.palette.warning,
                            "code-token-function" | "code-token-type" => self.palette.info,
                            class => self.palette.code_token(class),
                        }),
                        ..Default::default()
                    },
                ))
            })
            .collect();
        let display = SharedString::from(display.to_owned());
        let code_font_size = self.code_size;
        let language = match language {
            "" | "text" => "纯文本",
            language => language,
        };
        div()
            .min_w(px(0.0))
            .overflow_hidden()
            .rounded(px(10.0))
            .border_1()
            .border_color(self.palette.line)
            .bg(self.palette.subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(34.0))
                    .pl(px(12.0))
                    .pr(px(6.0))
                    .bg(self.palette.bg)
                    .border_b_1()
                    .border_color(self.palette.line)
                    .text_size(px(12.0))
                    .text_color(self.palette.muted)
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .child(icon("code-xml", 13.0, self.palette.muted))
                            .child(div().min_w_0().truncate().child(language.to_owned())),
                    )
                    .child(CopyCode {
                        code: copy,
                        label: "复制代码",
                        keyboard: self.keyboard,
                        palette: self.palette,
                    }),
            )
            .child(ReadingScroll {
                id: "code-scroll",
                keyboard: self.keyboard,
                focus: if self.keyboard_focus {
                    self.palette.info
                } else {
                    gpui::transparent_black()
                },
                viewport: div()
                    .flex()
                    .items_start()
                    .max_h(px(560.0))
                    .rounded_b(px(9.0))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .px(px(12.0))
                    .py(px(10.0))
                    .font_family(CODE_FONT)
                    .text_size(px(code_font_size))
                    .line_height(px(code_font_size * 1.65))
                    .whitespace_nowrap()
                    .when_some(numbers, |row, numbers| {
                        row.child(
                            div()
                                .flex_none()
                                .min_w(px(20.0))
                                .mr(px(12.0))
                                .text_align(TextAlign::Right)
                                .text_color(self.palette.muted)
                                .child(StyledText::new(numbers)),
                        )
                    })
                    .child(div().flex_none().child(SelectableCode {
                        text: display,
                        block: TextBlock::Code,
                        highlights,
                        fragments: self.fragments.clone(),
                    })),
            })
    }

    fn inline(&self, nodes: &[Node]) -> impl IntoElement {
        let mut inline = Inline::default();
        for node in nodes {
            inline.push(node, InlineStyle::default(), self.palette);
        }
        SelectableInline {
            inline,
            fragments: self.fragments.clone(),
        }
    }
}

fn block_gap(nodes: &[Node], index: usize, gap: f32) -> f32 {
    let is_heading = |node: &Node| {
        matches!(
            node,
            Node::Element {
                tag: Tag::H1 | Tag::H2 | Tag::H3 | Tag::H4 | Tag::H5 | Tag::H6,
                ..
            }
        )
    };
    if index == 0 {
        0.0
    } else if is_heading(&nodes[index]) {
        gap * 1.5
    } else if is_heading(&nodes[index - 1]) {
        gap * 0.55
    } else {
        gap
    }
}

#[derive(IntoElement)]
struct SelectableInline {
    inline: Inline,
    fragments: SelectionFragments,
}

impl RenderOnce for SelectableInline {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let runs = self.inline.text_runs(&window.text_style());
        let source = SharedString::from(self.inline.text);
        self.fragments.render_text(
            window,
            cx,
            source.clone(),
            TextBlock::Markdown,
            self.inline.links,
            |range, color| {
                let runs = if let Some(range) = range {
                    highlight_selection(runs, range, color)
                } else {
                    runs
                };
                StyledText::new(source).with_runs(runs)
            },
        )
    }
}

#[derive(IntoElement)]
struct SelectableCode {
    text: SharedString,
    block: TextBlock,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    fragments: SelectionFragments,
}

impl RenderOnce for SelectableCode {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.fragments.render_text(
            window,
            cx,
            self.text.clone(),
            self.block,
            Vec::new(),
            |range, color| {
                let text = StyledText::new(self.text);
                if let Some(range) = range {
                    let highlight = HighlightStyle {
                        background_color: Some(color),
                        ..Default::default()
                    };
                    text.with_highlights(combine_highlights(self.highlights, [(range, highlight)]))
                } else {
                    text.with_highlights(self.highlights)
                }
            },
        )
    }
}

#[derive(IntoElement)]
pub(super) struct ReadingScroll {
    pub(super) id: &'static str,
    pub(super) viewport: Div,
    pub(super) keyboard: bool,
    pub(super) focus: gpui::Hsla,
}

impl RenderOnce for ReadingScroll {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id, cx, |_, _| ScrollHandle::new());
        let scroll = state.read(cx).clone();
        self.viewport
            .id(self.id)
            .overflow_scroll()
            .track_scroll(&scroll)
            .tab_index(0)
            .tab_stop(self.keyboard)
            .focus(|style| style.border_color(self.focus))
            .when(self.keyboard, |viewport| {
                viewport.on_key_down(move |event, window, cx| {
                    let key = &event.keystroke;
                    if key.modifiers.modified() {
                        return;
                    }
                    let max = scroll.max_offset();
                    let current = scroll.offset();
                    let mut next = current;
                    let line = px(24.0);
                    let page = (scroll.bounds().size.height - line).max(line);
                    match key.key.as_str() {
                        "left" => next.x += line,
                        "right" => next.x -= line,
                        "up" => next.y += line,
                        "down" => next.y -= line,
                        "pageup" => next.y += page,
                        "pagedown" => next.y -= page,
                        _ => return,
                    }
                    next.x = next.x.clamp(-max.width, px(0.0));
                    next.y = next.y.clamp(-max.height, px(0.0));
                    if next != current {
                        scroll.set_offset(next);
                        window.refresh();
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                })
            })
    }
}

#[derive(IntoElement)]
pub(super) struct CopyCode {
    pub(super) code: SharedString,
    pub(super) label: &'static str,
    pub(super) keyboard: bool,
    pub(super) palette: Palette,
}

impl RenderOnce for CopyCode {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let reset = window.use_state(cx, |_, _| None::<Task<()>>);
        let copied = reset.read(cx).is_some();
        let palette = self.palette;
        let color = if copied {
            palette.success
        } else {
            palette.muted
        };
        div()
            .id("copy-code")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(84.0))
            .h(px(26.0))
            .gap(px(5.0))
            .tab_index(0)
            .tab_stop(self.keyboard)
            .cursor_pointer()
            .rounded(px(4.0))
            .hover(|style| style.bg(palette.hover))
            .focus(|style| style.bg(palette.hover))
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(self.code.to_string()));
                reset.update(cx, |reset, cx| {
                    let timer = cx.background_executor().timer(Duration::from_secs(2));
                    *reset = Some(cx.spawn(async move |state, cx| {
                        timer.await;
                        let _ = state.update(cx, |reset, cx| {
                            *reset = None;
                            cx.notify();
                        });
                    }));
                    cx.notify();
                });
            })
            .text_size(px(11.0))
            .text_color(color)
            .child(icon(if copied { "check" } else { "copy" }, 12.0, color))
            .child(if copied { "已复制" } else { self.label })
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct InlineStyle {
    highlight: HighlightStyle,
    code: bool,
}

#[derive(Default)]
struct Inline {
    text: String,
    highlights: Vec<(Range<usize>, InlineStyle)>,
    links: Vec<(Range<usize>, String)>,
}

impl Inline {
    fn push(&mut self, node: &Node, mut style: InlineStyle, palette: Palette) {
        match node {
            Node::Text { text } => self.write(text, style),
            Node::Task { checked } => self.write(if *checked { "☑ " } else { "☐ " }, style),
            Node::Image { alt } => {
                style.highlight.color = Some(palette.muted);
                self.write(&format!("图片（未加载）：{alt}"), style);
            }
            Node::Link { href, children } => {
                if href.is_some() {
                    style.highlight.color = Some(palette.info);
                    style.highlight.underline = Some(UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(palette.info.opacity(0.65)),
                        ..Default::default()
                    });
                }
                let start = self.text.len();
                for child in children {
                    self.push(child, style, palette);
                }
                if let Some(url) = href
                    && self.text.len() > start
                {
                    self.links.push((start..self.text.len(), url.clone()));
                }
            }
            Node::Element { tag, children, .. } => {
                match tag {
                    Tag::Br => self.write("\n", style),
                    Tag::Em => style.highlight.font_style = Some(FontStyle::Italic),
                    Tag::Strong => style.highlight.font_weight = Some(FontWeight::SEMIBOLD),
                    Tag::Del => {
                        style.highlight.strikethrough = Some(StrikethroughStyle {
                            thickness: px(1.0),
                            color: None,
                        })
                    }
                    Tag::Code => {
                        style.code = true;
                        style.highlight.background_color =
                            Some(palette.subtle.blend(palette.warning_bg.opacity(0.25)));
                    }
                    _ => {}
                }
                for child in children {
                    self.push(child, style, palette);
                }
            }
            Node::CodeBlock { code, .. } => self.write(code, style),
        }
    }

    fn write(&mut self, value: &str, style: InlineStyle) {
        let start = self.text.len();
        self.text.push_str(value);
        if !value.is_empty() && style != InlineStyle::default() {
            self.highlights.push((start..self.text.len(), style));
        }
    }

    fn text_runs(&self, base: &TextStyle) -> Vec<TextRun> {
        let mut runs = Vec::new();
        let mut end = 0;
        for (range, style) in &self.highlights {
            if end < range.start {
                runs.push(base.to_run(range.start - end));
            }
            let mut run = base.clone().highlight(style.highlight).to_run(range.len());
            if style.code {
                run.font.family = CODE_FONT.into();
                run.font.features = Default::default();
            }
            runs.push(run);
            end = range.end;
        }
        if end < self.text.len() {
            runs.push(base.to_run(self.text.len() - end));
        }
        runs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use work_viewmodel::conversation::markdown;

    #[test]
    fn inline_ranges_follow_utf8_and_only_validated_links_are_clickable() {
        let view = markdown::present(
            "中文 **加粗** [安全 `路径` ](https://example.com/) [原文](file:///tmp/x) ![示例](https://example.com/image.png)",
        );
        let Node::Element { children, .. } = &view.nodes[0] else {
            panic!("expected paragraph");
        };
        let palette = Palette::from_theme(crate::theme::preset("codex").unwrap(), false, false);
        let mut inline = Inline::default();
        for node in children {
            inline.push(node, InlineStyle::default(), palette);
        }
        assert_eq!(inline.links.len(), 1);
        assert_eq!(&inline.text[inline.links[0].0.clone()], "安全 路径 ");
        assert_eq!(inline.links[0].1, "https://example.com/");
        assert!(inline.text.contains("原文 图片（未加载）：示例"));
        assert!(inline.highlights.iter().any(|(range, style)| {
            &inline.text[range.clone()] == "加粗"
                && style.highlight.font_weight == Some(FontWeight::SEMIBOLD)
        }));
        let base = TextStyle::default();
        let runs = inline.text_runs(&base);
        assert_eq!(
            runs.iter().map(|run| run.len).sum::<usize>(),
            inline.text.len()
        );
        assert!(runs.iter().any(|run| {
            run.font.family == CODE_FONT
                && run.len == "路径".len()
                && run.underline.is_some()
                && run.background_color.is_some()
        }));
    }
}
