//! Read-only change previews for observed tool calls.

use gpui::{Div, SharedString, div, prelude::*, px, relative};
use work_viewmodel::{conversation::tool_display, diff_view};

use super::{
    Shell, icon,
    rich_text::{CODE_FONT, CopyCode, ReadingScroll},
};

const MAX_PATCH_BYTES: usize = 128 * 1024;
const MAX_PATCH_ROWS: usize = 2_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChangeKind {
    Add,
    Remove,
    Context,
    Header,
}

struct ChangeLine {
    kind: ChangeKind,
    old: Option<u32>,
    new: Option<u32>,
    text: String,
}

pub(super) struct ToolDiff {
    rows: Vec<ChangeLine>,
    applied: bool,
    source: String,
    digits: usize,
    added: usize,
    removed: usize,
}

impl ToolDiff {
    pub(super) fn observed(patch: &str) -> Option<Self> {
        if patch.len() > MAX_PATCH_BYTES
            || patch.lines().take(MAX_PATCH_ROWS + 1).count() > MAX_PATCH_ROWS
        {
            return None;
        }
        // Tool previews are read-only and do not provide worktree feedback anchors.
        let diff = diff_view::present(patch, "");
        let counts = diff.line_counts()?;
        let rows = diff
            .rows
            .into_iter()
            .filter_map(|row| {
                let kind = match row.line.kind {
                    "add" => ChangeKind::Add,
                    "remove" => ChangeKind::Remove,
                    "context" => ChangeKind::Context,
                    "meta"
                        if row.line.tokens.first().is_some_and(|token| {
                            token.text.starts_with("--- ") || token.text.starts_with("+++ ")
                        }) =>
                    {
                        ChangeKind::Header
                    }
                    "hunk" | "note" => ChangeKind::Header,
                    _ => return None,
                };
                let mut text: String = row
                    .line
                    .tokens
                    .into_iter()
                    .map(|token| token.text)
                    .collect();
                if kind != ChangeKind::Header && !text.is_empty() {
                    text.remove(0);
                }
                Some(ChangeLine {
                    kind,
                    old: row.old_number,
                    new: row.new_number,
                    text,
                })
            })
            .collect();
        Some(Self {
            rows,
            applied: true,
            source: patch.to_owned(),
            digits: diff.gutter_digits,
            added: counts.added,
            removed: counts.removed,
        })
    }

    pub(super) fn requested(name: &str, arguments: &str) -> Option<Self> {
        let preview = tool_display::edit_preview(name, arguments)?;
        let mut rows = Vec::new();
        let mut source = String::new();
        let mut added = 0;
        let mut removed = 0;
        for (old, new) in preview.changes {
            let old: Vec<_> = old.split_inclusive('\n').collect();
            let new: Vec<_> = new.split_inclusive('\n').collect();
            let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
            let suffix = old[prefix..]
                .iter()
                .rev()
                .zip(new[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            let old = &old[prefix..old.len() - suffix];
            let new = &new[prefix..new.len() - suffix];
            if old.is_empty() && new.is_empty() {
                continue;
            }
            if !rows.is_empty() {
                rows.push(ChangeLine {
                    kind: ChangeKind::Header,
                    old: None,
                    new: None,
                    text: "⋯".into(),
                });
                source.push('\n');
            }
            removed += old.len();
            added += new.len();
            for (kind, marker, lines) in
                [(ChangeKind::Remove, '-', old), (ChangeKind::Add, '+', new)]
            {
                for line in lines {
                    let text = line.strip_suffix('\n').unwrap_or(line);
                    let text = text.strip_suffix('\r').unwrap_or(text);
                    rows.push(ChangeLine {
                        kind,
                        old: None,
                        new: None,
                        text: text.to_owned(),
                    });
                    source.push(marker);
                    source.push_str(text);
                    source.push('\n');
                }
            }
        }
        (!rows.is_empty()).then_some(Self {
            rows,
            applied: false,
            source,
            digits: 0,
            added,
            removed,
        })
    }

    pub(super) fn is_observed(&self) -> bool {
        self.applied
    }

    pub(super) fn counts(&self) -> (usize, usize) {
        (self.added, self.removed)
    }
}

impl Shell {
    pub(super) fn tool_diff_counts(&self, diff: &ToolDiff) -> Div {
        let (added, removed) = diff.counts();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .font_family(CODE_FONT)
            .child(self.text(format!("+{added}"), 11.0, self.palette.success))
            .child(self.text(format!("−{removed}"), 11.0, self.palette.danger))
    }

    pub(super) fn tool_diff_preview(&self, diff: &ToolDiff) -> Div {
        let palette = self.palette;
        let keyboard = self.navigation_keyboard_enabled() && self.overlay.is_none();
        let gutter = px((diff.digits as f32 * 7.0 + 8.0).max(24.0));
        let rows = diff.rows.iter().map(|row| {
            let (marker, background, accent) = match row.kind {
                ChangeKind::Add => ("+", palette.diff_add_bg, palette.success),
                ChangeKind::Remove => ("−", palette.diff_remove_bg, palette.danger),
                ChangeKind::Context => (" ", palette.bg, palette.muted),
                ChangeKind::Header => ("", palette.subtle, palette.muted),
            };
            div()
                .flex()
                .items_start()
                .min_h(px(20.0))
                .pr_2()
                .bg(background)
                .when(row.kind != ChangeKind::Header, |line| {
                    line.when(diff.applied, |line| {
                        line.children([row.old, row.new].map(|number| {
                            div()
                                .w(gutter)
                                .pr_1()
                                .flex_none()
                                .text_right()
                                .text_color(palette.muted)
                                .child(number.map_or_else(String::new, |n| n.to_string()))
                        }))
                    })
                    .child(
                        div()
                            .w(px(22.0))
                            .flex_none()
                            .text_center()
                            .text_color(accent)
                            .child(marker),
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .when(row.kind == ChangeKind::Header, |line| {
                            line.pl_2().text_color(accent)
                        })
                        .child(SharedString::from(row.text.clone())),
                )
        });
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .rounded(px(6.0))
            .border_1()
            .border_color(palette.line)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .bg(palette.subtle)
                    .border_b_1()
                    .border_color(palette.line)
                    .child(icon("file-diff", 13.0, palette.muted).flex_none())
                    .child(
                        self.text(
                            if diff.applied {
                                self.tr("文件差异", "File changes")
                            } else {
                                self.tr("请求中的改动", "Requested changes")
                            },
                            12.0,
                            palette.text,
                        )
                        .flex_1()
                        .min_w_0()
                        .line_clamp(1)
                        .truncate(),
                    )
                    .child(self.tool_diff_counts(diff))
                    .child(CopyCode {
                        code: diff.source.clone().into(),
                        label: self.tr("复制差异", "Copy Diff"),
                        keyboard,
                        palette,
                    }),
            )
            .child(ReadingScroll {
                id: "tool-diff-scroll",
                keyboard,
                focus: palette.info,
                viewport: div()
                    .flex()
                    .items_start()
                    .min_w_0()
                    .max_h(px(280.0))
                    .font_family(CODE_FONT)
                    .text_size(px(12.0))
                    .line_height(px(20.0))
                    .text_color(palette.text)
                    .whitespace_nowrap()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .min_w(relative(1.0))
                            .children(rows),
                    ),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observed_patch_uses_real_line_numbers_and_validates_hunks() {
        let patch = "--- a/test.rs\n+++ b/test.rs\n@@ -12,2 +12,3 @@\n keep\n-old\n+new\n+more\n";
        let preview = ToolDiff::observed(patch).unwrap();
        assert_eq!(preview.counts(), (2, 1));
        assert_eq!(preview.rows[4].old, Some(13));
        assert_eq!(preview.rows[5].new, Some(13));
        assert!(ToolDiff::observed(patch.trim_end_matches("+more\n")).is_none());
    }

    #[test]
    fn request_preview_omits_unchanged_edges_and_does_not_invent_line_numbers() {
        let args = r#"{"path":"test.rs","oldText":"keep\nold\nend\n","newText":"keep\nnew\nextra\nend\n"}"#;
        let preview = ToolDiff::requested("edit", args).unwrap();
        assert_eq!(preview.counts(), (2, 1));
        assert!(!preview.is_observed());
        assert!(
            preview
                .rows
                .iter()
                .all(|row| row.old.is_none() && row.new.is_none())
        );
        assert_eq!(preview.source, "-old\n+new\n+extra\n");
    }
}
