//! Git inspector controls, editor, and commit history.

use gpui::{Context, Div, FontWeight, IntoElement, Stateful, div, prelude::*, px};
use work_core::api::{GitCommit, ProjectGit, ProjectGitAction};

use super::{Form, Request, Shell, Tab};
use crate::icons::icon;

impl Shell {
    pub(in crate::shell) fn git_entry(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .justify_end()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(self.palette.line)
            .child(
                self.navigation_control(
                    self.button("git-open", self.tr("Git 快捷操作", "Git Actions")),
                    self.project_keyboard_enabled(),
                )
                .child(icon("git-branch", 14.0, self.palette.muted))
                .on_click(cx.listener(|shell, _, _, cx| {
                    shell.show_project_tab(Tab::Git, cx);
                    cx.notify();
                })),
            )
    }

    pub(in crate::shell) fn git_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let plugin = &self.git_plugin;
        let palette = self.palette;
        div()
            .id("project-git-panel")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_3()
            .child(self.git_panel_header(cx))
            .when_some(plugin.state.as_ref(), |panel, state| {
                panel
                    .child(self.git_current_branch(state))
                    .child(self.git_action_buttons(state, cx))
                    .child(self.text(
                        format!(
                            "{} · {}",
                            self.tr("已暂存文件", "Staged Files"),
                            state.staged
                        ),
                        12.0,
                        palette.muted,
                    ))
            })
            .when_some(plugin.form, |panel, form| {
                panel.child(self.git_action_form(form, cx))
            })
            .when(plugin.busy, |panel| {
                panel.child(self.text(self.tr("处理中…", "Working…"), 12.0, palette.muted))
            })
            .when_some(plugin.notice, |panel, notice| {
                panel.child(self.text(notice, 12.0, palette.success))
            })
            .when_some(plugin.error.as_ref(), |panel, error| {
                panel.child(self.text(error.clone(), 12.0, palette.danger))
            })
            .when_some(plugin.state.as_ref(), |panel, state| {
                panel.child(self.git_history(&state.commits))
            })
    }

    fn git_button(&self, id: &'static str, label: &str, enabled: bool) -> Stateful<Div> {
        self.navigation_control(
            self.button(id, label),
            enabled && self.project_keyboard_enabled(),
        )
        .bg(self.palette.subtle)
        .when(!enabled, |button| button.opacity(0.55).cursor_default())
    }

    fn git_panel_header(&self, cx: &mut Context<Self>) -> Div {
        let can_refresh = !self.git_plugin.busy;
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                self.text(
                    self.tr("Git 快捷操作", "Git Actions"),
                    15.0,
                    self.palette.text,
                )
                .font_weight(FontWeight::MEDIUM),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        self.git_button("git-back", self.tr("返回变更", "Back to Changes"), true)
                            .on_click(cx.listener(|shell, _, window, cx| {
                                shell.show_project_tab(Tab::Changes, cx);
                                shell.inspector_focus.focus(window);
                                cx.notify();
                            })),
                    )
                    .child(
                        self.git_button("git-refresh", self.tr("刷新", "Refresh"), can_refresh)
                            .when(can_refresh, |button| {
                                button.on_click(cx.listener(|shell, _, _, cx| {
                                    shell.request_git(Request::Refresh, cx);
                                }))
                            }),
                    ),
            )
    }

    fn git_current_branch(&self, state: &ProjectGit) -> Div {
        let palette = self.palette;
        let branch = state
            .branch
            .as_deref()
            .unwrap_or(self.tr("分离的 HEAD", "Detached HEAD"));
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(icon("git-branch", 14.0, palette.muted))
            .child(self.text(branch.to_owned(), 13.0, palette.text).truncate())
            .when_some(state.upstream.as_ref(), |row, upstream| {
                row.child(self.text(upstream.clone(), 11.0, palette.muted).truncate())
            })
    }

    fn git_action_buttons(&self, state: &ProjectGit, cx: &mut Context<Self>) -> Div {
        let available = !self.git_plugin.busy && self.git_plugin.form.is_none();
        let can_pull = available && state.upstream.is_some();
        let can_commit = available && self.git_plugin.can_commit();
        let pull_hint = if state.upstream.is_some() {
            self.tr("仅快进拉取当前分支", "Fast-forward the current branch")
        } else {
            self.tr("当前分支未配置上游", "This branch has no upstream")
        };
        let pull = self
            .git_button("git-pull", self.tr("拉取", "Pull"), can_pull)
            .when(can_pull, |button| {
                button.on_click(cx.listener(|shell, _, _, cx| {
                    shell.request_git(Request::Mutate(ProjectGitAction::Pull), cx);
                }))
            });
        let branch = self
            .git_button("git-branch", self.tr("新建分支", "New Branch"), available)
            .when(available, |button| {
                button.on_click(cx.listener(|shell, _, window, cx| {
                    shell.edit_git_form(Form::Branch, window, cx);
                }))
            });
        let commit = self
            .git_button("git-commit", self.tr("提交", "Commit"), can_commit)
            .when(can_commit, |button| {
                button.on_click(cx.listener(|shell, _, window, cx| {
                    shell.edit_git_form(Form::Commit, window, cx);
                }))
            });
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(self.navigation_tooltip(pull, pull_hint))
            .child(branch)
            .child(commit)
    }

    fn git_action_form(&self, form: Form, cx: &mut Context<Self>) -> Div {
        let plugin = &self.git_plugin;
        let palette = self.palette;
        let editing_commit = form == Form::Commit;
        let can_draft = !plugin.busy && plugin.can_commit();
        let can_submit = !plugin.busy
            && plugin.input.buffer.can_send()
            && (!editing_commit || plugin.can_commit());
        let (label, confirm) = match form {
            Form::Commit => (
                self.tr("提交说明", "Commit Message"),
                self.tr("提交暂存改动", "Commit Staged Changes"),
            ),
            Form::Branch => (
                self.tr("分支名称", "Branch Name"),
                self.tr("创建并切换", "Create and Switch"),
            ),
        };
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .when(editing_commit, |row| {
                row.child(
                    self.git_button("git-draft", self.tr("AI 拟写", "Draft with AI"), can_draft)
                        .when(can_draft, |button| {
                            button
                                .on_click(cx.listener(|shell, _, _, cx| shell.draft_git_commit(cx)))
                        }),
                )
            })
            .child(
                self.git_button("git-confirm", confirm, can_submit)
                    .when(can_submit, |button| {
                        button.on_click(cx.listener(|shell, _, _, cx| shell.submit_git_form(cx)))
                    }),
            )
            .child(
                self.git_button("git-cancel", self.tr("取消", "Cancel"), !plugin.busy)
                    .when(!plugin.busy, |button| {
                        button.on_click(cx.listener(|shell, _, window, cx| {
                            shell.cancel_git_form(window, cx);
                        }))
                    }),
            );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(8.0))
            .border_1()
            .border_color(palette.line)
            .p_2()
            .child(self.text(label, 12.0, palette.text))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .w_full()
                    .border_1()
                    .border_color(palette.line)
                    .rounded(px(6.0))
                    .px_1()
                    .child(self.git_editor(cx)),
            )
            .when(editing_commit, |form| {
                form.child(self.text(
                    self.tr(
                        "AI 拟写会将暂存差异发送给当前或默认模型。",
                        "AI drafting sends the staged diff to the current or default model.",
                    ),
                    11.0,
                    palette.muted,
                ))
            })
            .child(buttons)
    }

    fn git_history(&self, commits: &[GitCommit]) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(palette.line)
            .pt_3()
            .child(
                self.text(self.tr("提交历史", "Commit History"), 13.0, palette.text)
                    .font_weight(FontWeight::MEDIUM),
            )
            .when(commits.is_empty(), |history| {
                history.child(
                    self.text(
                        self.tr("当前分支暂无提交", "No commits on this branch"),
                        12.0,
                        palette.muted,
                    )
                    .mt_2(),
                )
            })
            .children(commits.iter().map(|entry| {
                let short = entry.id.get(..8).unwrap_or(&entry.id);
                let date = entry.date.get(..10).unwrap_or(&entry.date);
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .py_2()
                    .border_b_1()
                    .border_color(palette.line)
                    .child(self.text(entry.subject.clone(), 13.0, palette.text))
                    .child(
                        self.text(
                            format!("{short} · {} · {date}", entry.author),
                            11.0,
                            palette.muted,
                        )
                        .truncate(),
                    )
            }))
    }
}
