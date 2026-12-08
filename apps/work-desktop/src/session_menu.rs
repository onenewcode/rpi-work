//! Context actions for a sidebar session, without changing the open conversation.

use gpui::{
    ClipboardItem, Context, FocusHandle, Pixels, Point, Window, anchored, div, point, prelude::*,
    px,
};

use super::Shell;
use crate::icons::icon;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Rename,
    Pin,
    Unread,
    Fork,
    CopyId,
    Status,
    Resources,
    Archive,
    Delete,
}

impl Action {
    const ITEMS: [Self; 9] = [
        Self::Rename,
        Self::Pin,
        Self::Unread,
        Self::Fork,
        Self::CopyId,
        Self::Status,
        Self::Resources,
        Self::Archive,
        Self::Delete,
    ];

    fn appearance(
        self,
        pinned: bool,
        unread: bool,
        locale: super::settings::Locale,
    ) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Rename => ("pencil", locale.text("重命名", "Rename"), "R"),
            Self::Pin => (
                "pin",
                if pinned {
                    locale.text("取消置顶", "Unpin")
                } else {
                    locale.text("置顶", "Pin")
                },
                "P",
            ),
            Self::Unread => (
                "eye",
                if unread {
                    locale.text("标记为已读", "Mark as Read")
                } else {
                    locale.text("标记为未读", "Mark as Unread")
                },
                "U",
            ),
            Self::Fork => (
                "git-branch",
                locale.text("创建会话分支", "Fork Conversation"),
                "",
            ),
            Self::CopyId => (
                "copy",
                locale.text("复制会话 ID", "Copy Conversation ID"),
                "",
            ),
            Self::Status => (
                "info",
                locale.text("查看会话状态", "View Conversation Status"),
                "",
            ),
            Self::Resources => (
                "settings",
                locale.text("会话资源配置", "Conversation Resources"),
                "",
            ),
            Self::Archive => ("archive-box", locale.text("归档", "Archive"), "A"),
            Self::Delete => ("trash", locale.text("永久删除", "Delete Permanently"), ""),
        }
    }
}

pub(super) struct Menu {
    pub(super) index: usize,
    pub(super) session_id: String,
    nested: bool,
    anchor: Point<Pixels>,
    trigger: FocusHandle,
    items: Vec<(Action, FocusHandle)>,
}

impl Menu {
    pub(super) fn matches_row(&self, index: usize, nested: bool) -> bool {
        self.index == index && self.nested == nested
    }
}

impl Shell {
    pub(super) fn open_session_menu(
        &mut self,
        index: usize,
        nested: bool,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.navigation_keyboard_enabled() {
            return;
        }
        self.dismiss_project_menu(window);
        self.close_session_filter_menu();
        self.navigation.clear_project_preview();
        self.dismiss_session_menu(window);
        self.read_session_management_capabilities(cx);
        let trigger = window
            .focused(cx)
            .unwrap_or_else(|| self.navigation.first.clone());
        let items: Vec<_> = Action::ITEMS
            .into_iter()
            .map(|action| (action, cx.focus_handle()))
            .collect();
        if let Some((_, focus)) = items
            .iter()
            .find(|(action, _)| self.session_menu_enabled(index, *action))
        {
            focus.focus(window);
        }
        self.session_menu = Some(Menu {
            index,
            session_id: self.snapshot.sessions[index].id.clone(),
            nested,
            anchor,
            trigger,
            items,
        });
        cx.notify();
    }

    pub(super) fn dismiss_session_menu(&mut self, window: &mut Window) -> bool {
        let Some(menu) = self.session_menu.take() else {
            return false;
        };
        menu.trigger.focus(window);
        true
    }

    fn session_menu_enabled(&self, index: usize, action: Action) -> bool {
        match action {
            Action::Rename => self.can_rename_from_menu(index),
            Action::Pin => self.quick_session_edit_available(index, false),
            Action::Archive => self.quick_session_edit_available(index, true),
            Action::Delete => self.can_delete_session(index),
            Action::Fork => self.session == Some(index) && self.can_fork(),
            Action::Resources => self.node.is_some(),
            Action::Unread | Action::CopyId | Action::Status => true,
        }
    }

    fn run_session_menu_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = &self.session_menu else {
            return;
        };
        let index = menu.index;
        let Some(session) = self
            .snapshot
            .sessions
            .get(index)
            .filter(|session| session.id == menu.session_id && session.visible())
        else {
            self.dismiss_session_menu(window);
            cx.notify();
            return;
        };
        if !self.session_menu_enabled(index, action) {
            return;
        }
        let session_id = session.id.clone();
        self.dismiss_session_menu(window);
        match action {
            Action::Rename => self.open_session_rename(index, window, cx),
            Action::Pin => self.quick_session_edit(index, false, cx),
            Action::Unread => self.toggle_session_unread(index),
            Action::Fork => self.start_fork(None, cx),
            Action::CopyId => cx.write_to_clipboard(ClipboardItem::new_string(session_id)),
            Action::Status => self.open_session_status(index, window, cx),
            Action::Resources => {
                self.open_project_resource_settings(window, cx);
                self.open_session_resource_configuration(&session_id, window, cx);
            }
            Action::Archive => self.quick_session_edit(index, true, cx),
            Action::Delete => self.confirm_session_deletion(index, window, cx),
        }
        cx.notify();
    }

    pub(super) fn session_menu_overlay(&self, cx: &Context<Self>) -> Option<gpui::Anchored> {
        let menu = self.session_menu.as_ref()?;
        let session = self
            .snapshot
            .sessions
            .get(menu.index)
            .filter(|session| session.id == menu.session_id && session.visible())?;
        let palette = self.palette;
        let unread = self.session_is_unread(session);
        let popup = div()
            .id("session-context-menu")
            .flex()
            .flex_col()
            .w(px(216.0))
            .p_1()
            .bg(palette.bg)
            .border_1()
            .border_color(palette.line)
            .rounded(px(10.0))
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|shell, _, window, cx| {
                if shell.dismiss_session_menu(window) {
                    cx.notify();
                }
            }))
            .on_key_down(
                cx.listener(|shell, event: &gpui::KeyDownEvent, window, cx| {
                    let key = event.keystroke.key.as_str();
                    let modifiers = event.keystroke.modifiers;
                    if modifiers.platform || modifiers.control || modifiers.alt {
                        return;
                    }
                    match key {
                        "escape" => {
                            shell.dismiss_session_menu(window);
                            cx.notify();
                        }
                        "up" | "down" | "tab" => {
                            if let Some(menu) = &shell.session_menu {
                                let enabled: Vec<_> = menu
                                    .items
                                    .iter()
                                    .filter(|(action, _)| {
                                        shell.session_menu_enabled(menu.index, *action)
                                    })
                                    .collect();
                                let backwards = key == "up" || key == "tab" && modifiers.shift;
                                let current = enabled
                                    .iter()
                                    .position(|(_, focus)| focus.is_focused(window));
                                let len = enabled.len();
                                let next = match (current, backwards) {
                                    (Some(i), true) => (i + len - 1) % len,
                                    (Some(i), false) => (i + 1) % len,
                                    (None, true) => len.saturating_sub(1),
                                    (None, false) => 0,
                                };
                                if let Some((_, focus)) = enabled.get(next) {
                                    focus.focus(window);
                                }
                            }
                        }
                        "r" => shell.run_session_menu_action(Action::Rename, window, cx),
                        "p" => shell.run_session_menu_action(Action::Pin, window, cx),
                        "u" => shell.run_session_menu_action(Action::Unread, window, cx),
                        "a" => shell.run_session_menu_action(Action::Archive, window, cx),
                        _ => return,
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                }),
            )
            .children(
                menu.items
                    .iter()
                    .enumerate()
                    .map(|(position, (action, focus))| {
                        let action = *action;
                        let enabled = self.session_menu_enabled(menu.index, action);
                        let (shape, label, key) =
                            action.appearance(session.pinned, unread, self.preferences.locale);
                        let (glyph_color, text_color) = if action == Action::Delete {
                            (palette.danger, palette.danger)
                        } else {
                            (palette.muted, palette.text)
                        };
                        div()
                            .flex()
                            .flex_col()
                            .when(
                                matches!(action, Action::Fork | Action::CopyId | Action::Archive),
                                |row| row.child(div().h(px(1.0)).mx_2().my_1().bg(palette.line)),
                            )
                            .child(
                                self.button(("session-menu-action", position), "")
                                    .w_full()
                                    .h(px(28.0))
                                    .justify_start()
                                    .gap_2()
                                    .child(icon(shape, 14.0, glyph_color))
                                    .child(self.text(label, 13.0, text_color).flex_1())
                                    .when(!key.is_empty(), |item| {
                                        item.child(self.text(key, 12.0, palette.muted))
                                    })
                                    .when(!enabled, |item| item.opacity(0.45).cursor_default())
                                    .when(enabled, |item| {
                                        item.track_focus(focus)
                                            .tab_index(0)
                                            .focus(|item| item.bg(palette.hover))
                                            .on_click(cx.listener(move |shell, _, window, cx| {
                                                shell.run_session_menu_action(action, window, cx);
                                            }))
                                    }),
                            )
                    }),
            )
            .children(self.plugin_items(
                work_plugin_api::UiSlot::SessionRowMenu,
                super::desktop_plugins::Input {
                    instance: Some(&session.id),
                    ..Default::default()
                },
                cx,
            ));
        Some(
            anchored()
                .position(menu.anchor)
                .offset(point(px(2.0), px(2.0)))
                .snap_to_window_with_margin(px(8.0))
                .child(popup),
        )
    }
}
