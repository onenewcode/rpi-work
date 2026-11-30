//! Packaged release notes and per-version launch state.

use std::{fs, io, path::Path, sync::LazyLock};

use gpui::{Context, Div, FocusHandle, FontWeight, Window, div, prelude::*, px};
use work_viewmodel::{connection, conversation::markdown};

use super::{Shell, rich_text::ReadingScroll};
use crate::updates::VERSION;

static NOTES: LazyLock<markdown::MarkdownView> =
    LazyLock::new(|| markdown::present(include_str!("../RELEASE.md")));

pub(super) struct Dialog {
    focus: FocusHandle,
    back: Option<FocusHandle>,
    automatic: bool,
}

impl Shell {
    pub(crate) fn show_startup_changelog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first_display = connection::native_path()
            .as_deref()
            .and_then(Path::parent)
            .map_or(Ok(true), |config| claim_version(config, VERSION));
        if first_display.unwrap_or_else(|error| {
            eprintln!("could not record the changelog display for {VERSION}: {error}");
            true
        }) {
            self.open_changelog(true, window, cx);
        }
    }

    pub(super) fn open_changelog(
        &mut self,
        automatic: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = Dialog {
            focus: cx.focus_handle(),
            back: window.focused(cx),
            automatic,
        };
        dialog.focus.focus(window);
        self.changelog = Some(dialog);
        cx.notify();
    }

    fn close_changelog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.changelog.take() else {
            return;
        };
        if let Some(back) = dialog.back {
            back.focus(window);
        } else {
            self.focus_composer(window);
        }
        if dialog.automatic {
            self.begin_automatic_runtime();
        }
        cx.notify();
    }

    pub(super) fn changelog_dialog(&self, height: f32, cx: &mut Context<Self>) -> Option<Div> {
        let dialog = self.changelog.as_ref()?;
        let palette = self.palette;
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::rgba(if self.dark { 0x00000088 } else { 0x00000040 }))
                .child(
                    div()
                        .id("changelog-dialog")
                        .track_focus(&dialog.focus)
                        .tab_group()
                        .w_full()
                        .max_w(px(680.0))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .rounded(px(14.0))
                        .border_1()
                        .border_color(palette.line)
                        .shadow_lg()
                        .bg(palette.bg)
                        .capture_key_down(cx.listener(
                            |shell, event: &gpui::KeyDownEvent, window, cx| {
                                let keys = &event.keystroke;
                                match keys.key.as_str() {
                                    "escape" if !keys.modifiers.modified() => {
                                        shell.close_changelog(window, cx);
                                    }
                                    "tab"
                                        if !keys.modifiers.platform
                                            && !keys.modifiers.control
                                            && !keys.modifiers.alt =>
                                    {
                                        let Some(dialog) = &shell.changelog else {
                                            return;
                                        };
                                        let initial = window.focused(cx);
                                        loop {
                                            if keys.modifiers.shift {
                                                window.focus_prev();
                                            } else {
                                                window.focus_next();
                                            }
                                            if dialog.focus.contains_focused(window, cx)
                                                || window.focused(cx) == initial
                                            {
                                                break;
                                            }
                                        }
                                    }
                                    _ => return,
                                }
                                window.prevent_default();
                                cx.stop_propagation();
                            },
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .h(px(48.0))
                                .flex_none()
                                .pl_5()
                                .pr_2()
                                .border_b_1()
                                .border_color(palette.line)
                                .child(
                                    self.text(self.tr("更新日志", "Changelog"), 17.0, palette.text)
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(
                                    self.navigation_tooltip(
                                        self.icon_button("changelog-close", "x", 32.0)
                                            .h(px(32.0))
                                            .tab_index(0)
                                            .border_1()
                                            .border_color(gpui::transparent_black())
                                            .focus(|button| {
                                                button.border_color(palette.strong_line)
                                            })
                                            .on_click(cx.listener(|shell, _, window, cx| {
                                                shell.close_changelog(window, cx);
                                            })),
                                        self.tr("关闭", "Close"),
                                    ),
                                ),
                        )
                        .child(ReadingScroll {
                            id: "changelog-body",
                            keyboard: true,
                            focus: palette.strong_line,
                            viewport: div()
                                .max_h(px((height - 82.0).clamp(0.0, 620.0)))
                                .border_1()
                                .border_color(gpui::transparent_black())
                                .px_5()
                                .py_3()
                                .child(self.render_markdown(
                                    "changelog-notes",
                                    &NOTES,
                                    false,
                                    true,
                                )),
                        }),
                ),
        )
    }
}

fn claim_version(config: &Path, version: &str) -> io::Result<bool> {
    let directory = config.join("changelog-seen");
    fs::create_dir_all(&directory)?;
    match fs::File::create_new(directory.join(version)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_each_version_once_even_after_opening_an_older_version() {
        let config = tempfile::tempdir().unwrap();
        assert!(claim_version(config.path(), "0.1.30").unwrap());
        assert!(!claim_version(config.path(), "0.1.30").unwrap());
        assert!(claim_version(config.path(), "0.1.31").unwrap());
        assert!(!claim_version(config.path(), "0.1.30").unwrap());
        assert!(!claim_version(config.path(), "0.1.31").unwrap());
    }
}
