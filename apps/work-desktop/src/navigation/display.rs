//! Display preferences and quick controls for the project sidebar.

use std::{cell::Cell, rc::Rc};

use gpui::{
    Anchored, Bounds, Context, Div, FocusHandle, FontWeight, Pixels, Window, anchored, div, point,
    prelude::*, px,
};
use serde_json::Value;

use super::Shell;
use crate::{data::SessionItem, icons::icon, shell::settings::Locale};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::shell) enum Layout {
    Projects,
    #[default]
    Nodes,
    Merged,
}

impl Layout {
    pub(in crate::shell) const ALL: [Self; 3] = [Self::Nodes, Self::Projects, Self::Merged];

    pub(in crate::shell) fn load(value: &Value) -> Self {
        Self::ALL
            .into_iter()
            .find(|mode| value.as_str() == Some(mode.key()))
            .unwrap_or_default()
    }

    pub(in crate::shell) const fn key(self) -> &'static str {
        match self {
            Self::Projects => "flat",
            Self::Nodes => "node",
            Self::Merged => "merged",
        }
    }

    pub(in crate::shell) const fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Projects => locale.text("分项目显示", "By Project"),
            Self::Nodes => locale.text("按节点分组", "By Node"),
            Self::Merged => locale.text("合并显示", "Combined List"),
        }
    }

    pub(in crate::shell) const fn settings_id(self) -> &'static str {
        match self {
            Self::Projects => "settings-projects-flat",
            Self::Nodes => "settings-projects-grouped",
            Self::Merged => "settings-projects-merged",
        }
    }

    const fn icon(self) -> &'static str {
        match self {
            Self::Projects => "folder",
            Self::Nodes => "workspace",
            Self::Merged => "list",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::shell) enum SessionOrder {
    #[default]
    Updated,
    Created,
}

impl SessionOrder {
    pub(in crate::shell) const ALL: [Self; 2] = [Self::Updated, Self::Created];

    pub(in crate::shell) fn load(value: &Value) -> Self {
        Self::ALL
            .into_iter()
            .find(|order| value.as_str() == Some(order.key()))
            .unwrap_or_default()
    }

    pub(in crate::shell) const fn key(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::Created => "created",
        }
    }

    pub(super) fn timestamp(self, session: &SessionItem) -> u64 {
        match self {
            Self::Updated => session.updated_at,
            Self::Created => session.created_at,
        }
    }

    fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Updated => locale.text("最近更新", "Recently Updated"),
            Self::Created => locale.text("最近创建", "Recently Created"),
        }
    }
}

#[derive(Clone, Copy)]
enum Choice {
    Layout(Layout),
    Order(SessionOrder),
    AddProject,
    AddNode,
}

pub(super) struct Menu {
    anchor: Bounds<Pixels>,
    items: Vec<(Choice, FocusHandle)>,
}

impl Shell {
    pub(super) fn sidebar_display_button(&self, cx: &Context<Self>) -> Div {
        let bounds = Rc::new(Cell::new(None));
        div()
            .flex_none()
            .on_children_prepainted({
                let bounds = bounds.clone();
                move |children, _, _| bounds.set(children.first().copied())
            })
            .child(
                self.navigation_tooltip(
                    self.navigation_control(
                        self.icon_button("sidebar-display", "settings", 28.0),
                        true,
                    )
                    .track_focus(&self.navigation.display_trigger)
                    .when(self.navigation.display_menu.is_some(), |button| {
                        button.bg(self.palette.hover)
                    })
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        if !shell.dismiss_sidebar_display(window)
                            && let Some(anchor) = bounds.get()
                        {
                            shell.open_sidebar_display(anchor, window, cx);
                        }
                        cx.notify();
                    })),
                    self.tr("项目列表设置", "Project List Settings"),
                ),
            )
    }

    fn open_sidebar_display(
        &mut self,
        anchor: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_session_menu(window);
        self.dismiss_project_menu(window);
        self.close_session_filter_menu();
        self.navigation.clear_project_preview();
        let items: Vec<_> = [Layout::Projects, Layout::Nodes, Layout::Merged]
            .into_iter()
            .map(Choice::Layout)
            .chain(SessionOrder::ALL.into_iter().map(Choice::Order))
            .chain(self.node.is_some().then_some(Choice::AddProject))
            .chain([Choice::AddNode])
            .map(|choice| (choice, cx.focus_handle()))
            .collect();
        if let Some((_, focus)) = items.iter().find(|(choice, _)| {
            matches!(*choice, Choice::Layout(layout) if layout == self.preferences.navigation.layout)
        }) {
            focus.focus(window);
        }
        self.navigation.display_menu = Some(Menu { anchor, items });
    }

    pub(in crate::shell) fn close_sidebar_display(&mut self) -> bool {
        self.navigation.display_menu.take().is_some()
    }

    pub(in crate::shell) fn dismiss_sidebar_display(&mut self, window: &mut Window) -> bool {
        if !self.close_sidebar_display() {
            return false;
        }
        self.navigation.display_trigger.focus(window);
        true
    }

    pub(in crate::shell) fn set_sidebar_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        self.preferences.navigation.layout = layout;
        self.project_menu = None;
        self.navigation.clear_project_preview();
        self.save_device_preferences();
        cx.notify();
    }

    pub(in crate::shell) fn sidebar_display_overlay(&self, cx: &Context<Self>) -> Option<Anchored> {
        let menu = self.navigation.display_menu.as_ref()?;
        let anchor = menu.anchor;
        let palette = self.palette;
        let heading = |label| {
            self.text(label, 11.0, palette.muted)
                .font_weight(FontWeight::MEDIUM)
                .px_2()
                .py_1()
        };
        let popup = div()
            .id("navigation-display-menu")
            .occlude()
            .flex()
            .flex_col()
            .w(px(206.0))
            .p_1()
            .rounded(px(9.0))
            .bg(palette.bg)
            .border_1()
            .border_color(palette.line)
            .shadow_lg()
            .on_mouse_down_out(
                cx.listener(move |shell, event: &gpui::MouseDownEvent, _, cx| {
                    if !anchor.contains(&event.position) && shell.close_sidebar_display() {
                        cx.notify();
                    }
                }),
            )
            .on_key_down(
                cx.listener(|shell, event: &gpui::KeyDownEvent, window, cx| {
                    let backwards = match event.keystroke.key.as_str() {
                        "up" => true,
                        "down" => false,
                        "tab" => event.keystroke.modifiers.shift,
                        "escape" => {
                            shell.dismiss_sidebar_display(window);
                            cx.notify();
                            cx.stop_propagation();
                            return;
                        }
                        _ => return,
                    };
                    if let Some(menu) = &shell.navigation.display_menu {
                        let len = menu.items.len();
                        let index = menu
                            .items
                            .iter()
                            .position(|(_, focus)| focus.is_focused(window))
                            .unwrap_or(0);
                        let next = if backwards {
                            (index + len - 1) % len
                        } else {
                            (index + 1) % len
                        };
                        menu.items[next].1.focus(window);
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                }),
            )
            .child(heading(self.tr("项目显示", "Project Layout")))
            .children(
                menu.items
                    .iter()
                    .enumerate()
                    .map(|(index, &(choice, ref focus))| {
                        let locale = self.preferences.locale;
                        let preferences = &self.preferences.navigation;
                        let (glyph, label, selected) = match choice {
                            Choice::Layout(layout) => (
                                layout.icon(),
                                layout.label(locale),
                                layout == preferences.layout,
                            ),
                            Choice::Order(order) => (
                                "arrow-up-down",
                                order.label(locale),
                                order == preferences.order,
                            ),
                            Choice::AddProject => {
                                ("folder", self.tr("添加项目", "Add Project"), false)
                            }
                            Choice::AddNode => ("plus", self.tr("添加节点", "Add Node"), false),
                        };
                        div()
                            .flex()
                            .flex_col()
                            .when(index == Layout::ALL.len(), |row| {
                                row.child(div().h(px(1.0)).my_1().mx_1().bg(palette.line))
                                    .child(heading(self.tr("会话排序", "Conversation Order")))
                            })
                            .when(
                                index == Layout::ALL.len() + SessionOrder::ALL.len(),
                                |row| row.child(div().h(px(1.0)).my_1().mx_1().bg(palette.line)),
                            )
                            .child(
                                self.navigation_control(
                                    self.button(("navigation-display-option", index), ""),
                                    true,
                                )
                                .w_full()
                                .h(px(30.0))
                                .justify_start()
                                .gap_2()
                                .track_focus(focus)
                                .focus(|button| button.bg(palette.hover))
                                .child(icon(glyph, 14.0, palette.muted))
                                .child(self.text(label, 13.0, palette.text).flex_1())
                                .when(selected, |button| {
                                    button.child(icon("check", 14.0, palette.muted))
                                })
                                .on_click(cx.listener(
                                    move |shell, _, window, cx| {
                                        shell.dismiss_sidebar_display(window);
                                        match choice {
                                            Choice::Layout(layout) => {
                                                shell.set_sidebar_layout(layout, cx)
                                            }
                                            Choice::Order(order) => {
                                                shell.preferences.navigation.order = order;
                                                shell.save_device_preferences();
                                                cx.notify();
                                            }
                                            Choice::AddProject => {
                                                shell.open_add_project(window, cx)
                                            }
                                            Choice::AddNode => shell.open_add_node(window, cx),
                                        }
                                    },
                                )),
                            )
                    }),
            );
        Some(
            anchored()
                .position(anchor.bottom_left())
                .offset(point(px(0.0), px(4.0)))
                .snap_to_window_with_margin(px(8.0))
                .child(popup),
        )
    }
}
