use std::ops::Range;

use gpui::{AnyElement, Context, IntoElement, ScrollHandle, Task, Window, div, prelude::*, px};
use serde_json::{Value, json};
use work_core::api::{SessionSlashCommands, SlashCommandKind, is_slash_name};

use super::{DraftKey, Prompt, Shell};
use crate::data::AbortRead;
use crate::icons::icon;

#[derive(Clone, PartialEq, Eq)]
enum Command {
    New,
    Status,
    Review,
    Compact,
    Template(String),
    Native(usize),
}

type CommandOption = (Command, String, String, &'static str);

impl Command {
    const OPTIONS: [(Self, &str, &str, &str); 4] = [
        (Self::New, "/new", "新对话", "compose"),
        (Self::Status, "/status", "查看会话上下文", "message-circle"),
        (Self::Review, "/review", "审查当前改动", "file-diff"),
        (
            Self::Compact,
            "/compact",
            "压缩会话上下文",
            "message-circle",
        ),
    ];
}

#[derive(Default)]
pub(super) struct Menu {
    selected: usize,
    scroll: ScrollHandle,
    draft: Option<(DraftKey, u64)>,
    dismissed: bool,
    pub(super) add: Option<(DraftKey, u64)>,
}

#[derive(Default)]
pub(super) struct SessionCatalog {
    read: Option<(Task<()>, AbortRead)>,
    result: Option<SessionSlashCommands>,
}

#[derive(Clone, Copy)]
enum Add {
    Attachment,
    FileReference,
}

impl Add {
    const OPTIONS: [(Self, &str, &str); 2] = [
        (Self::Attachment, "添加附件", "paperclip"),
        (Self::FileReference, "引用项目文件", "folder"),
    ];
}

fn command_query(text: &str, head: usize) -> Option<(Range<usize>, &str)> {
    let prefix = text.get(..head)?;
    let token = prefix.trim_start();
    let name = token.strip_prefix('/')?;
    let partial = name.strip_suffix(':').unwrap_or(name);
    if (!name.is_empty() && !is_slash_name(partial)) || !text[head..].trim().is_empty() {
        return None;
    }
    Some((head - token.len()..head, name))
}

pub(super) fn btw_args(text: &str) -> Option<&str> {
    let (name, args) = split_command(text)?;
    (name == "btw").then_some(args)
}

fn split_command(text: &str) -> Option<(&str, &str)> {
    let text = text.trim().strip_prefix('/')?;
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let (name, args) = text.split_at(end);
    is_slash_name(name).then_some((name, args.trim()))
}

impl Shell {
    pub(super) fn observe_slash_commands(&mut self, cx: &mut Context<Self>) {
        let Some((node, frame)) = self.node.as_ref().zip(self.frame.as_ref()) else {
            return;
        };
        if self.slash_catalog.read.is_some() || self.slash_catalog.result.is_some() {
            return;
        }
        let id = frame.session_id.clone();
        let request = node.read_slash_commands(id.clone());
        let abort = AbortRead(request.abort_handle());
        let task = cx.spawn(async move |this, cx| {
            let result = request
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(SessionSlashCommands {
                    incomplete: true,
                    ..Default::default()
                });
            let _ = this.update(cx, |shell, cx| {
                if shell
                    .frame
                    .as_ref()
                    .is_some_and(|frame| frame.session_id == id)
                {
                    shell.slash_catalog.read = None;
                    shell.slash_catalog.result = Some(result);
                    cx.notify();
                }
            });
        });
        self.slash_catalog.read = Some((task, abort));
    }

    fn supports_slash_rpc(&self, kind: &str) -> bool {
        self.frame
            .as_ref()
            .and_then(|frame| frame.access.as_ref())
            .is_some_and(|access| access.supports_command(kind))
    }

    pub(super) fn has_btw_command(&self) -> bool {
        self.slash_catalog.result.as_ref().is_some_and(|catalog| {
            catalog
                .commands
                .iter()
                .any(|command| command.name == "btw" && command.kind == SlashCommandKind::Extension)
        })
    }

    pub(super) fn send_slash_command(&mut self, cx: &mut Context<Self>) -> bool {
        let key = self.draft_key();
        let Some(draft) = self
            .drafts
            .get(&key)
            .filter(|draft| draft.input.is_committed())
        else {
            return false;
        };
        if let Some(args) = btw_args(&draft.input.text) {
            self.submit_btw_draft(args.to_owned(), cx);
            return true;
        }
        let Some(index) = self.session else {
            return false;
        };
        let Some((name, args)) = split_command(&draft.input.text) else {
            return false;
        };
        let command = self
            .slash_catalog
            .result
            .as_ref()
            .and_then(|catalog| catalog.commands.iter().find(|entry| entry.name == name));
        let native_kind = if name == "compact" && self.supports_slash_rpc("compact") {
            "compact"
        } else {
            match command.map(|entry| entry.kind) {
                Some(SlashCommandKind::Package) => "invoke_package_command",
                Some(SlashCommandKind::Extension) => "execute_command",
                Some(SlashCommandKind::Skill) | None => return false,
            }
        };
        let error = if !draft.attachments.is_empty()
            || !draft.references.is_empty()
            || !draft.feedback.is_empty()
        {
            Some("请先移除草稿中的附件、文件引用或反馈，再运行此命令。")
        } else if !draft.can_send()
            || !self.session_controls().send
            || self.queue.has_deferred(index)
            || self.selecting_attachments.contains(&key)
            || !self.supports_slash_rpc(native_kind)
        {
            Some("当前会话暂时无法运行此命令，已保留草稿。")
        } else {
            None
        };
        if let Some(error) = error {
            self.drafts.entry(key).or_default().notice = Some(error.into());
            cx.notify();
            return true;
        }
        let payload = match native_kind {
            "compact" => json!({"customInstructions": (!args.is_empty()).then_some(args)}),
            "execute_command" => json!({"command": name, "args": args}),
            _ => {
                let parsed = if args.is_empty() {
                    Ok(Default::default())
                } else {
                    serde_json::from_str::<serde_json::Map<String, Value>>(args)
                };
                let Some(args) = parsed
                    .ok()
                    .filter(|args| args.values().all(Value::is_string))
                else {
                    self.drafts.entry(key).or_default().notice =
                        Some("命令参数须为 JSON 对象，且参数值须为字符串。".into());
                    cx.notify();
                    return true;
                };
                json!({"command": name, "args": args})
            }
        };
        self.submit_prompt(
            index,
            Prompt::Command {
                kind: native_kind,
                payload,
            },
            true,
            cx,
        );
        true
    }

    fn command_draft(&self) -> Option<(DraftKey, u64, Range<usize>, &str)> {
        if !self.navigation_keyboard_enabled() || self.overlay.is_some() {
            return None;
        }
        let key = self.draft_key();
        let input = &self.drafts.get(&key)?.input;
        let (text, head) = input.completion_text()?;
        let (range, name) = command_query(text, head)?;
        Some((key, input.revision, range, name))
    }

    pub(super) fn sync_composer_commands(&mut self, window: &Window) {
        let draft = self
            .focus
            .is_focused(window)
            .then(|| self.command_draft())
            .flatten()
            .map(|(key, rev, _, _)| (key, rev));
        if draft != self.composer_commands.draft {
            self.composer_commands.draft = draft;
            self.composer_commands.selected = 0;
            self.composer_commands.scroll = ScrollHandle::new();
            self.composer_commands.dismissed = false;
        }
        if !self.focus.is_focused(window)
            || self.composer_commands.add != Some(self.composer_revision())
        {
            self.composer_commands.add = None;
        }
    }

    fn composer_revision(&self) -> (DraftKey, u64) {
        let key = self.draft_key();
        (
            key,
            self.drafts
                .get(&key)
                .map_or(0, |draft| draft.input.revision),
        )
    }

    fn add_options(&self) -> Vec<(Add, &'static str, &'static str)> {
        if !self.navigation_keyboard_enabled() || self.composer_is_marked() {
            return Vec::new();
        }
        Add::OPTIONS
            .into_iter()
            .filter(|(action, _, _)| match action {
                Add::Attachment => {
                    self.supports_attachments()
                        && !self.selecting_attachments.contains(&self.draft_key())
                }
                Add::FileReference => self.node.is_some() && self.project.is_some(),
            })
            .collect()
    }

    pub(super) fn composer_add_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let available = !self.add_options().is_empty();
        self.navigation_tooltip(
            self.navigation_control(
                self.icon_button("composer-add", "plus", 28.0),
                available && self.overlay.is_none(),
            )
            .when(!available, |button| button.opacity(0.4).cursor_default())
            .when(available, |button| {
                button.on_click(cx.listener(|shell, _, window, cx| {
                    shell.composer_config.close_menu();
                    shell.focus_composer(window);
                    shell.composer_commands.add = shell
                        .composer_commands
                        .add
                        .is_none()
                        .then(|| shell.composer_revision());
                    shell.composer_commands.selected = 0;
                    cx.notify();
                }))
            }),
            "添加到对话",
        )
    }

    fn run_add_action(&mut self, action: Add, window: &mut Window, cx: &mut Context<Self>) {
        self.composer_commands.add = None;
        match action {
            Add::Attachment => self.pick_attachments(cx),
            Add::FileReference => {
                let key = self.draft_key();
                let input = &mut self.drafts.entry(key).or_default().input;
                let end = input.text.len();
                let token = if end == 0 || input.text.ends_with(char::is_whitespace) {
                    "@"
                } else {
                    " @"
                };
                input.replace_completion(end..end, token);
                self.focus_composer(window);
            }
        }
        cx.notify();
    }

    fn command_options(&self) -> Option<(Range<usize>, Vec<CommandOption>)> {
        let (key, rev, range, name) = self.command_draft()?;
        if self.composer_commands.add.is_some()
            || self.composer_commands.draft != Some((key, rev))
            || self.composer_commands.dismissed
        {
            return None;
        }
        let name = name.to_ascii_lowercase();
        let mut options = Vec::new();
        for (command, token, label, icon) in Command::OPTIONS {
            let enabled = match command {
                Command::New => self.project.is_some(),
                Command::Status => self.session.is_some(),
                Command::Review => self.can_run_review(),
                Command::Compact => self.supports_slash_rpc("compact"),
                _ => unreachable!(),
            };
            if enabled && token[1..].starts_with(&name) {
                options.push((command, token.into(), label.into(), icon));
            }
        }
        let natives = self
            .slash_catalog
            .result
            .as_ref()
            .into_iter()
            .flat_map(|catalog| &catalog.commands);
        for (index, entry) in natives.enumerate() {
            let token = format!("/{}", entry.name);
            let command_name = entry.name.to_ascii_lowercase();
            let skill_matches = entry.kind == SlashCommandKind::Skill
                && command_name
                    .strip_prefix("skill:")
                    .is_some_and(|skill| skill.starts_with(&name));
            if !options.iter().any(|option| option.1 == token)
                && (command_name.starts_with(&name) || skill_matches)
            {
                let is_btw = entry.name == "btw" && entry.kind == SlashCommandKind::Extension;
                let label = if is_btw {
                    self.tr(
                        "旁问，不打断当前回复",
                        "Ask a side question while the reply continues",
                    )
                    .to_owned()
                } else if entry.description.is_empty() {
                    match entry.kind {
                        SlashCommandKind::Skill => self.tr("调用会话技能", "Invoke session skill"),
                        SlashCommandKind::Extension => self.tr("扩展命令", "Extension command"),
                        SlashCommandKind::Package => self.tr("Package 命令", "Package command"),
                    }
                    .to_owned()
                } else {
                    entry.description.clone()
                };
                options.push((
                    Command::Native(index),
                    token,
                    label,
                    if is_btw { "circle-help" } else { "blocks" },
                ));
            }
        }
        for prompt in self.desktop_plugins.prompts() {
            if prompt.token[1..].starts_with(&name)
                && !options.iter().any(|option| option.1 == prompt.token)
            {
                options.push((
                    Command::Template(prompt.token.clone()),
                    prompt.token.clone(),
                    prompt.label.clone(),
                    "blocks",
                ));
            }
        }
        // Prefer the exact command, then an exact skill name typed without its namespace.
        options.sort_by_key(|(_, token, _, _)| {
            let token = &token[1..];
            if token.eq_ignore_ascii_case(&name) {
                0
            } else if token
                .strip_prefix("skill:")
                .is_some_and(|skill| skill.eq_ignore_ascii_case(&name))
            {
                1
            } else {
                2
            }
        });
        Some((range, options))
    }

    fn run_composer_command(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((mut range, options)) = self.command_options() else {
            return;
        };
        if !options.iter().any(|option| option.0 == command) {
            return;
        }
        let replacement = match &command {
            Command::Template(token) => {
                let Some(prompt) = self
                    .desktop_plugins
                    .prompts()
                    .find(|prompt| &prompt.token == token)
                else {
                    return;
                };
                prompt.text.clone()
            }
            Command::Compact => "/compact ".to_owned(),
            Command::Native(index) => {
                let Some(entry) = self
                    .slash_catalog
                    .result
                    .as_ref()
                    .and_then(|catalog| catalog.commands.get(*index))
                else {
                    return;
                };
                if entry.kind == SlashCommandKind::Skill {
                    // The host only expands a skill command at the start of the message.
                    range.start = 0;
                }
                if entry.required_args.is_empty() {
                    format!("/{} ", entry.name)
                } else {
                    let args = entry
                        .required_args
                        .iter()
                        .map(|name| (name.clone(), Value::String(String::new())))
                        .collect::<serde_json::Map<_, _>>();
                    format!("/{} {}", entry.name, Value::Object(args))
                }
            }
            _ => String::new(),
        };
        self.replace_command(range, &replacement);
        match command {
            Command::New => self.open_new_conversation(window, cx),
            Command::Status => self.open_session_context(window, cx),
            Command::Review => self.run_review(cx),
            Command::Template(_) | Command::Native(_) | Command::Compact => {
                self.focus_composer(window);
            }
        }
        cx.notify();
    }

    fn replace_command(&mut self, range: Range<usize>, replacement: &str) {
        let key = self.draft_key();
        let input = &mut self.drafts.entry(key).or_default().input;
        input.replace_completion(range, replacement);
        self.composer_commands = Menu {
            draft: Some((key, input.revision)),
            dismissed: true,
            ..Menu::default()
        };
    }

    pub(super) fn composer_command_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.composer_commands.add.is_some() {
            let options = self.add_options();
            let len = options.len();
            let index = self.composer_commands.selected.min(len.saturating_sub(1));
            match key {
                "up" if len > 0 => self.composer_commands.selected = (index + len - 1) % len,
                "down" if len > 0 => self.composer_commands.selected = (index + 1) % len,
                "tab" | "enter" if len > 0 => self.run_add_action(options[index].0, window, cx),
                "escape" => self.composer_commands.add = None,
                _ => return false,
            }
            cx.notify();
            return true;
        }
        let Some((_, options)) = self.command_options() else {
            return false;
        };
        let len = options.len();
        if len == 0 {
            match key {
                "escape" => self.composer_commands.dismissed = true,
                "tab" => {
                    let Some((_, _, range, name)) = self.command_draft() else {
                        return false;
                    };
                    if !name.strip_prefix("skill:").is_some_and(is_slash_name) {
                        return false;
                    }
                    // Hosts without a skill catalog can still handle an explicit invocation.
                    let replacement = format!("/{name} ");
                    self.replace_command(0..range.end, &replacement);
                    self.focus_composer(window);
                }
                _ => return false,
            }
            cx.notify();
            return true;
        }
        let index = self.composer_commands.selected.min(len - 1);
        match key {
            "up" | "down" => {
                let step = if key == "up" { len - 1 } else { 1 };
                let selected = (index + step) % len;
                self.composer_commands.selected = selected;
                self.composer_commands.scroll.scroll_to_item(selected);
            }
            "tab" | "enter" => self.run_composer_command(options[index].0.clone(), window, cx),
            "escape" => self.composer_commands.dismissed = true,
            _ => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn composer_command_menu(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let palette = self.palette;
        if self.composer_commands.add.is_some() {
            let options = self.add_options();
            if options.is_empty() {
                return None;
            }
            let selected = self.composer_commands.selected.min(options.len() - 1);
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .my_1()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(palette.line)
                    .p_1()
                    .children(options.into_iter().enumerate().map(
                        |(index, (action, label, shape))| {
                            self.button(("composer-add-option", index), "")
                                .justify_start()
                                .gap_2()
                                .when(index == selected, |button| button.bg(palette.subtle))
                                .child(icon(shape, 14.0, palette.muted))
                                .child(self.text(label, 12.0, palette.text))
                                .on_click(cx.listener(move |shell, _, window, cx| {
                                    shell.run_add_action(action, window, cx)
                                }))
                        },
                    ))
                    .into_any_element(),
            );
        }
        let (_, options) = self.command_options()?;
        let notice = if self.slash_catalog.read.is_some() {
            Some(self.tr("正在读取会话命令…", "Loading session commands…"))
        } else if self
            .slash_catalog
            .result
            .as_ref()
            .is_some_and(|catalog| catalog.incomplete)
        {
            Some(self.tr(
                "部分会话命令未能读取",
                "Some session commands could not be loaded",
            ))
        } else {
            None
        };
        if options.is_empty() && notice.is_none() {
            return None;
        }
        let selected = self
            .composer_commands
            .selected
            .min(options.len().saturating_sub(1));
        Some(
            div()
                .id("composer-command-options")
                .flex()
                .flex_col()
                .flex_none()
                .max_h(px(152.0))
                .overflow_y_scroll()
                .track_scroll(&self.composer_commands.scroll)
                .my_1()
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.line)
                .p_1()
                .children(options.into_iter().enumerate().map(
                    |(index, (command, token, label, shape))| {
                        self.button(("composer-command", index), "")
                            .justify_start()
                            .gap_2()
                            .when(index == selected, |button| button.bg(palette.subtle))
                            .flex_none()
                            .child(icon(shape, 14.0, palette.muted).flex_none())
                            .child(self.text(token, 12.0, palette.text).flex_none())
                            .child(self.text(label, 12.0, palette.muted).min_w_0().truncate())
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                shell.run_composer_command(command.clone(), window, cx)
                            }))
                    },
                ))
                .when_some(notice, |menu, notice| {
                    menu.child(self.text(notice, 12.0, palette.muted).px_2().py_1())
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{btw_args, command_query, split_command};

    #[test]
    fn btw_only_matches_the_standalone_slash_command() {
        assert_eq!(btw_args(" /btw 问题\n下一行 "), Some("问题\n下一行"));
        assert_eq!(btw_args("/btw"), Some(""));
        assert_eq!(btw_args("/btw-other question"), None);
        assert_eq!(btw_args("请解释 /btw"), None);
    }

    #[test]
    fn commands_only_suggest_for_a_standalone_token() {
        assert_eq!(command_query("  /stat", 7), Some((2..7, "stat")));
        assert_eq!(command_query("/test-2", 7), Some((0..7, "test-2")));
        assert_eq!(command_query("/skill:", 7), Some((0..7, "skill:")));
        assert_eq!(
            command_query("/skill:code_review", 18),
            Some((0..18, "skill:code_review"))
        );
        assert_eq!(command_query("/skill::", 8), None);
        assert_eq!(command_query("hello /stat", 11), None);
        assert_eq!(command_query("/status please", 7), None);
        assert_eq!(command_query("/tmp/main.rs", 12), None);
    }

    #[test]
    fn command_arguments_are_kept_separate_from_the_token() {
        assert_eq!(
            split_command(" /durable status  "),
            Some(("durable", "status"))
        );
        assert_eq!(
            split_command("/skill:my_skill 中文"),
            Some(("skill:my_skill", "中文"))
        );
        assert_eq!(split_command("/tmp/main.rs"), None);
    }
}
