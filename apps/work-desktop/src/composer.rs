//! Native text editing and IME geometry for the workbench.

use std::{cell::RefCell, ops::Range, rc::Rc};

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element,
    ElementId, ElementInputHandler, Entity, EntityInputHandler, GlobalElementId,
    InspectorElementId, IntoElement, KeyBinding, KeyDownEvent, LayoutId, MouseButton, Pixels,
    Point, SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
    WrappedLine, div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;
use work_update::native::gpui::NetworkField;
use work_viewmodel::conversation::code_tokens;

const JSON_GUTTER: f32 = 52.0;
const COMPOSER_CONTEXT: &str = "WorkbenchComposer";

use super::{Shell, provider_settings::DefinitionField};

gpui::actions!(workbench, [CompleteComposer]);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "tab",
        CompleteComposer,
        Some(COMPOSER_CONTEXT),
    )]);
}

#[derive(Default)]
pub(crate) struct Buffer {
    pub text: String,
    pub revision: u64,
    anchor: usize,
    head: usize,
    marked: Option<Range<usize>>,
}

impl Buffer {
    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn select(&mut self, head: usize, extend: bool) {
        self.head = head;
        if !extend {
            self.anchor = head;
        }
    }

    pub(super) fn select_all(&mut self) {
        self.anchor = 0;
        self.head = self.text.len();
    }

    fn adjacent(&self, forward: bool) -> usize {
        if forward {
            self.text
                .grapheme_indices(true)
                .find(|(offset, _)| *offset > self.head)
                .map_or(self.text.len(), |(offset, _)| offset)
        } else {
            self.text
                .grapheme_indices(true)
                .rev()
                .find(|(offset, _)| *offset < self.head)
                .map_or(0, |(offset, _)| offset)
        }
    }

    pub fn has_content(&self) -> bool {
        !self.text.trim().is_empty()
    }

    pub fn can_send(&self) -> bool {
        self.is_committed() && self.has_content()
    }

    pub fn is_committed(&self) -> bool {
        self.marked.is_none()
    }

    pub fn clear_after_send(&mut self) {
        *self = Self {
            revision: self.revision.wrapping_add(1),
            ..Default::default()
        };
    }

    pub fn finish_composition(&mut self) {
        self.marked = None;
    }

    pub fn replace(&mut self, utf16: Option<Range<usize>>, value: &str) {
        self.replace_range(utf16, value);
        self.finish_composition();
    }

    pub(super) fn completion_text(&self) -> Option<(&str, usize)> {
        (self.is_committed() && self.selection().is_empty()).then_some((&self.text, self.head))
    }

    pub(super) fn replace_completion(&mut self, range: Range<usize>, value: &str) {
        self.replace(Some(to_utf16(&self.text, range)), value);
    }

    pub fn append_paragraphs(&mut self, paragraphs: &str) {
        if paragraphs.is_empty() {
            return;
        }
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str(paragraphs);
        self.revision = self.revision.wrapping_add(1);
    }

    fn compose(
        &mut self,
        utf16: Option<Range<usize>>,
        value: &str,
        selected: Option<Range<usize>>,
    ) {
        let revision = self.revision;
        let inserted = self.replace_range(utf16, value);
        if let Some(selection) = selected {
            let selection = from_utf16(value, selection);
            self.anchor = inserted.start + selection.start;
            self.head = inserted.start + selection.end;
        }
        let marked = (!inserted.is_empty()).then_some(inserted);
        if self.revision == revision && self.marked != marked {
            self.revision = self.revision.wrapping_add(1);
        }
        self.marked = marked;
    }

    fn replace_range(&mut self, utf16: Option<Range<usize>>, value: &str) -> Range<usize> {
        let range = utf16
            .map(|range| from_utf16(&self.text, range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection());
        if self.text[range.clone()] != *value {
            self.text.replace_range(range.clone(), value);
            self.revision = self.revision.wrapping_add(1);
        }
        let end = range.start + value.len();
        self.select(end, false);
        range.start..end
    }
}

fn char_boundary(text: &str, offset: usize) -> usize {
    let offset = offset.min(text.len());
    (0..=offset)
        .rev()
        .find(|&byte| text.is_char_boundary(byte))
        .unwrap_or(0)
}

fn from_utf16(text: &str, range: Range<usize>) -> Range<usize> {
    let offset = |units| {
        let mut count = 0;
        for (byte, ch) in text.char_indices() {
            if count >= units {
                return byte;
            }
            count += ch.len_utf16();
        }
        text.len()
    };
    offset(range.start)..offset(range.end.max(range.start))
}

fn to_utf16(text: &str, range: Range<usize>) -> Range<usize> {
    let start = text[..range.start].encode_utf16().count();
    start..start + text[range].encode_utf16().count()
}

pub(super) struct SearchInput {
    pub(super) buffer: Buffer,
    pub(super) focus: gpui::FocusHandle,
    layout: Option<Layout>,
    enter: bool,
}

impl SearchInput {
    pub(super) fn new(cx: &Context<Shell>) -> Self {
        Self {
            buffer: Buffer::default(),
            focus: cx.focus_handle(),
            layout: None,
            enter: false,
        }
    }

    pub(super) fn set_value(&mut self, value: &str) {
        self.clear();
        self.buffer.replace(None, value);
        self.buffer.select(0, false);
    }

    pub(super) fn clear(&mut self) {
        self.buffer = Buffer::default();
        self.layout = None;
        self.enter = false;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputField {
    Composer,
    Search,
    ResourceSearch,
    NodeCredential,
    ProviderSearch,
    ProviderDefinition(DefinitionField),
    TranscriptFind,
    SettingsJson,
    UpdateNetwork(NetworkField),
    GitBranch,
    GitMessage,
}

impl InputField {
    fn single_line(self) -> bool {
        !matches!(self, Self::Composer | Self::SettingsJson | Self::GitMessage)
    }

    fn scrolls_horizontally(self) -> bool {
        matches!(self, Self::ProviderDefinition(_) | Self::UpdateNetwork(_))
    }

    fn focus(self, shell: &Shell) -> &gpui::FocusHandle {
        match self {
            Self::Composer => &shell.focus,
            Self::Search => &shell.search.focus,
            Self::ResourceSearch => &shell.resource_search.focus,
            Self::NodeCredential => &shell.node_connection.credential.focus,
            Self::ProviderSearch => {
                &shell
                    .provider_settings
                    .model_search
                    .as_ref()
                    .expect("provider search is open")
                    .focus
            }
            Self::ProviderDefinition(field) => {
                &shell.provider_settings.definition_input(field).focus
            }
            Self::TranscriptFind => &shell.transcript_search.input.focus,
            Self::SettingsJson => &shell.settings.json_focus,
            Self::UpdateNetwork(field) => {
                &shell
                    .settings
                    .update_network_form
                    .as_ref()
                    .expect("update network form is open")
                    .input(field)
                    .focus
            }
            Self::GitBranch | Self::GitMessage => &shell.git_plugin.input.focus,
        }
    }
}

impl Shell {
    pub(super) fn composer_is_marked(&self) -> bool {
        self.input_is_marked(self.main_input_field())
    }

    pub(super) fn focused_input_is_marked(&self, window: &Window) -> bool {
        self.input_is_marked(self.focused_input_field(window))
    }

    pub(super) fn focused_update_network_field(&self, window: &Window) -> Option<NetworkField> {
        let form = self.settings.update_network_form.as_ref()?;
        [
            NetworkField::Proxy,
            NetworkField::Cdn,
            NetworkField::GitHubPrefix,
        ]
        .into_iter()
        .find(|field| form.input(*field).focus.is_focused(window))
    }

    fn input_is_marked(&self, field: InputField) -> bool {
        self.buffer(field)
            .is_some_and(|buffer| !buffer.is_committed())
    }

    fn repaint_input(&mut self, field: InputField, cx: &mut Context<Self>) {
        if field == InputField::Composer
            && self.navigation_keyboard_enabled()
            && self.overlay.is_none()
        {
            self.persist_active_draft(cx.background_executor());
            App::notify(cx, self.composer_repaint.entity_id());
        } else {
            cx.notify();
        }
    }

    fn main_input_field(&self) -> InputField {
        if self.search_input_open() && !self.runtime_dialog_open() {
            InputField::Search
        } else {
            InputField::Composer
        }
    }

    fn focused_input_field(&self, window: &Window) -> InputField {
        let find = &self.transcript_search;
        if let Some(field) = self.focused_update_network_field(window) {
            InputField::UpdateNetwork(field)
        } else if let Some(field) = self.provider_settings.focused_definition_field(window) {
            InputField::ProviderDefinition(field)
        } else if self.settings.open
            && !self.provider_settings.editing()
            && self
                .provider_settings
                .model_search
                .as_ref()
                .is_some_and(|input| input.focus.is_focused(window))
        {
            InputField::ProviderSearch
        } else if self.files.tab == super::project_files::Tab::Git
            && self.git_plugin_available()
            && self.git_plugin.form.is_some()
            && self.git_plugin.input.focus.is_focused(window)
        {
            self.git_input_field()
        } else if self.settings.json_open && self.settings.json_focus.is_focused(window) {
            InputField::SettingsJson
        } else if self.node_connection.open
            && self.node_connection.credential.focus.is_focused(window)
        {
            InputField::NodeCredential
        } else if find.open && find.input.focus.is_focused(window) {
            InputField::TranscriptFind
        } else if self.resource_tab.is_some() && self.resource_search.focus.is_focused(window) {
            InputField::ResourceSearch
        } else {
            self.main_input_field()
        }
    }

    fn buffer(&self, field: InputField) -> Option<&Buffer> {
        match field {
            InputField::Composer => self.workbench_buffer(),
            InputField::Search => Some(&self.search.buffer),
            InputField::ResourceSearch => Some(&self.resource_search.buffer),
            InputField::NodeCredential => Some(&self.node_connection.credential.buffer),
            InputField::ProviderSearch => self
                .provider_settings
                .model_search
                .as_ref()
                .map(|input| &input.buffer),
            InputField::ProviderDefinition(field) => {
                Some(&self.provider_settings.definition_input(field).buffer)
            }
            InputField::TranscriptFind => Some(&self.transcript_search.input.buffer),
            InputField::SettingsJson => Some(&self.settings.json_input),
            InputField::UpdateNetwork(field) => Some(
                &self
                    .settings
                    .update_network_form
                    .as_ref()?
                    .input(field)
                    .buffer,
            ),
            InputField::GitBranch | InputField::GitMessage => Some(&self.git_plugin.input.buffer),
        }
    }

    fn workbench_buffer(&self) -> Option<&Buffer> {
        if let Some(input) = self.runtime_path() {
            return Some(input);
        }
        if self.session_management.open() {
            return self
                .session_management
                .editing()
                .then_some(&self.session_management.input);
        }
        if let Some(question) = &self.question {
            return Some(&question.input);
        }
        if self.project_form.open {
            return Some(self.project_form.buffer());
        }
        if let Some(comment) = &self.comment {
            return Some(&comment.input);
        }
        self.drafts.get(&self.draft_key()).map(|draft| &draft.input)
    }

    fn buffer_mut(&mut self, field: InputField) -> &mut Buffer {
        match field {
            InputField::Search => return &mut self.search.buffer,
            InputField::ResourceSearch => return &mut self.resource_search.buffer,
            InputField::NodeCredential => return &mut self.node_connection.credential.buffer,
            InputField::ProviderSearch => {
                return &mut self
                    .provider_settings
                    .model_search
                    .as_mut()
                    .expect("provider search is open")
                    .buffer;
            }
            InputField::ProviderDefinition(field) => {
                return &mut self.provider_settings.definition_input_mut(field).buffer;
            }
            InputField::TranscriptFind => return &mut self.transcript_search.input.buffer,
            InputField::SettingsJson => return &mut self.settings.json_input,
            InputField::UpdateNetwork(field) => {
                return &mut self
                    .settings
                    .update_network_form
                    .as_mut()
                    .expect("update network form is open")
                    .input_mut(field)
                    .buffer;
            }
            InputField::GitBranch | InputField::GitMessage => {
                return &mut self.git_plugin.input.buffer;
            }
            InputField::Composer => {}
        }
        if self.runtime_dialog_open() {
            return self.runtime_path_mut();
        }
        let key = self.draft_key();
        if self.session_management.open() {
            return &mut self.session_management.input;
        }
        if let Some(question) = &mut self.question {
            return &mut question.input;
        }
        if self.project_form.open {
            return self.project_form.buffer_mut();
        }
        if let Some(comment) = &mut self.comment {
            return &mut comment.input;
        }
        &mut self.drafts.entry(key).or_default().input
    }

    pub(super) fn input_element(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.text_input(InputField::Composer, cx)
    }

    pub(super) fn search_input_element(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.text_input(InputField::Search, cx)
    }

    pub(super) fn resource_search_input(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.text_input(InputField::ResourceSearch, cx)
    }

    pub(super) fn provider_definition_input(
        &self,
        field: DefinitionField,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.text_input(InputField::ProviderDefinition(field), cx)
    }

    pub(super) fn provider_model_search_input(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.text_input(InputField::ProviderSearch, cx)
    }

    pub(super) fn node_credential_input(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.text_input(InputField::NodeCredential, cx)
    }

    pub(super) fn transcript_find_input(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.text_input(InputField::TranscriptFind, cx)
    }

    pub(super) fn settings_json_input(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.text_input(InputField::SettingsJson, cx)
    }

    pub(super) fn update_network_input(
        &self,
        field: NetworkField,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        self.text_input(InputField::UpdateNetwork(field), cx)
    }

    fn git_input_field(&self) -> InputField {
        if self.git_plugin.form == Some(super::git_plugin::Form::Branch) {
            InputField::GitBranch
        } else {
            InputField::GitMessage
        }
    }

    pub(super) fn git_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.text_input(self.git_input_field(), cx)
    }

    fn text_input(&self, field: InputField, cx: &Context<Self>) -> impl IntoElement {
        let focus = match field {
            InputField::Search => field
                .focus(self)
                .clone()
                .tab_stop(self.settings.open || self.node_connection_dialog_open()),
            InputField::ResourceSearch
            | InputField::NodeCredential
            | InputField::ProviderSearch
            | InputField::ProviderDefinition(_)
            | InputField::TranscriptFind
            | InputField::SettingsJson
            | InputField::UpdateNetwork(_)
            | InputField::GitBranch
            | InputField::GitMessage => field.focus(self).clone().tab_stop(true),
            InputField::Composer if self.runtime_dialog_open() => self.focus.clone().tab_stop(true),
            InputField::Composer => self.focus.clone(),
        };
        let provider = matches!(field, InputField::ProviderDefinition(_));
        let palette = self.palette;
        div()
            .when(field.single_line(), |input| {
                input.flex_1().min_w_0().tab_index(0)
            })
            .when(!field.single_line(), |input| {
                input.flex_none().w_full().min_w_0()
            })
            .when(field == InputField::GitMessage, |input| input.tab_index(0))
            .when(field == InputField::SettingsJson, |input| {
                input
                    .h_full()
                    .tab_index(0)
                    .font_family(super::rich_text::CODE_FONT)
            })
            .px(px(4.0))
            .when(field == InputField::SettingsJson, |input| input.px_3())
            .text_size(px(
                if field.single_line()
                    || field == InputField::SettingsJson
                    || self.runtime_dialog_open()
                    || self.project_form.open
                {
                    13.0
                } else {
                    15.0
                },
            ))
            .line_height(px(22.0))
            .track_focus(&focus)
            .when(provider, |input| {
                input
                    .flex()
                    .items_center()
                    .h(px(44.0))
                    .px_3()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(palette.line)
                    .focus(move |input| input.border_color(palette.strong_line))
            })
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::input_key))
            .when(
                field == InputField::Composer && self.navigation_keyboard_enabled(),
                |input| {
                    input.key_context(COMPOSER_CONTEXT).on_action(cx.listener(
                        |shell, _: &CompleteComposer, window, cx| {
                            if shell.composer_is_marked()
                                || !shell.handle_composer_suggestion("tab", window, cx)
                            {
                                cx.propagate();
                            }
                        },
                    ))
                },
            )
            .when(
                matches!(
                    field,
                    InputField::Search | InputField::ResourceSearch | InputField::NodeCredential
                ),
                |input| {
                    input.on_key_up(cx.listener(
                        move |shell, event: &gpui::KeyUpEvent, window, cx| {
                            if event.keystroke.key == "enter"
                                && std::mem::take(shell.search_enter(field))
                            {
                                match field {
                                    InputField::ResourceSearch
                                        if shell.resource_install_field_label().is_some() =>
                                    {
                                        shell.finish_resource_install_field(window, cx)
                                    }
                                    InputField::ResourceSearch => shell.search_portal(cx),
                                    _ => shell.activate_search(true, window, cx),
                                }
                                cx.stop_propagation();
                            }
                        },
                    ))
                },
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, event: &gpui::MouseDownEvent, window, cx| {
                    if field == InputField::Composer {
                        shell.focus_composer(window);
                    } else {
                        field.focus(shell).focus(window);
                    }
                    shell.select_at(
                        field,
                        event.position,
                        event.modifiers.shift,
                        event.click_count,
                        cx,
                    );
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|shell, _, _, _| shell.input_dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|shell, _, _, _| shell.input_dragging = false),
            )
            .on_scroll_wheel(
                cx.listener(move |shell, event: &gpui::ScrollWheelEvent, _, cx| {
                    if let Some(layout) = shell.input_layout_mut(field).as_mut() {
                        let offset = (layout.scroll
                            - event.delta.pixel_delta(layout.line_height).y)
                            .clamp(px(0.0), layout.max_scroll());
                        if offset != layout.scroll {
                            layout.scroll = offset;
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }
                }),
            )
            .child(InputElement {
                shell: cx.entity(),
                field,
            })
    }

    fn search_enter(&mut self, field: InputField) -> &mut bool {
        match field {
            InputField::ResourceSearch => &mut self.resource_search.enter,
            InputField::NodeCredential => &mut self.node_connection.credential.enter,
            _ => &mut self.search.enter,
        }
    }

    fn input_is_masked(&self, field: InputField) -> bool {
        matches!(
            field,
            InputField::NodeCredential | InputField::ProviderDefinition(DefinitionField::Key)
        ) || field == InputField::Search
            && (self.provider_settings.masking_credential()
                || self.chat_integrations.masking_credential()
                || self.editing_sharing_password())
    }

    fn address_revision(&self, field: InputField) -> Option<u64> {
        (field == InputField::Search && self.node_connection.open)
            .then_some(self.search.buffer.revision)
    }

    fn check_address_edit(&mut self, previous: Option<u64>, cx: &mut Context<Self>) {
        if previous.is_some_and(|revision| self.search.buffer.revision != revision) {
            self.node_address_edited(cx);
        }
    }

    fn input_layout(&self, field: InputField) -> Option<&Layout> {
        match field {
            InputField::Composer => self.input_layout.as_ref(),
            InputField::Search => self.search.layout.as_ref(),
            InputField::ResourceSearch => self.resource_search.layout.as_ref(),
            InputField::NodeCredential => self.node_connection.credential.layout.as_ref(),
            InputField::ProviderSearch => self
                .provider_settings
                .model_search
                .as_ref()
                .and_then(|input| input.layout.as_ref()),
            InputField::ProviderDefinition(field) => self
                .provider_settings
                .definition_input(field)
                .layout
                .as_ref(),
            InputField::TranscriptFind => self.transcript_search.input.layout.as_ref(),
            InputField::SettingsJson => self.settings.json_layout.as_ref(),
            InputField::UpdateNetwork(field) => self
                .settings
                .update_network_form
                .as_ref()?
                .input(field)
                .layout
                .as_ref(),
            InputField::GitBranch | InputField::GitMessage => self.git_plugin.input.layout.as_ref(),
        }
    }

    fn input_layout_mut(&mut self, field: InputField) -> &mut Option<Layout> {
        match field {
            InputField::Composer => &mut self.input_layout,
            InputField::Search => &mut self.search.layout,
            InputField::ResourceSearch => &mut self.resource_search.layout,
            InputField::NodeCredential => &mut self.node_connection.credential.layout,
            InputField::ProviderSearch => {
                &mut self
                    .provider_settings
                    .model_search
                    .as_mut()
                    .expect("provider search is open")
                    .layout
            }
            InputField::ProviderDefinition(field) => {
                &mut self.provider_settings.definition_input_mut(field).layout
            }
            InputField::TranscriptFind => &mut self.transcript_search.input.layout,
            InputField::SettingsJson => &mut self.settings.json_layout,
            InputField::UpdateNetwork(field) => {
                &mut self
                    .settings
                    .update_network_form
                    .as_mut()
                    .expect("update network form is open")
                    .input_mut(field)
                    .layout
            }
            InputField::GitBranch | InputField::GitMessage => &mut self.git_plugin.input.layout,
        }
    }

    fn select_at(
        &mut self,
        field: InputField,
        position: Point<Pixels>,
        extend: bool,
        click_count: usize,
        cx: &mut Context<Self>,
    ) {
        let select_entire_draft = !extend
            && click_count >= 2
            && field == InputField::Composer
            && self.navigation_keyboard_enabled();
        self.input_dragging = !select_entire_draft;
        let Some(layout) = self.input_layout(field) else {
            return;
        };
        let provider = matches!(field, InputField::ProviderDefinition(_));
        let position = if provider {
            point(position.x, layout.bounds.center().y)
        } else {
            position
        };
        let offset = layout.index_at(position);
        let buffer = self.buffer_mut(field);
        let offset = char_boundary(&buffer.text, offset);
        let previous = (buffer.anchor, buffer.head, buffer.marked.take());
        if !extend && click_count >= 2 {
            if select_entire_draft
                || provider
                    && (click_count >= 3
                        || field == InputField::ProviderDefinition(DefinitionField::Key))
            {
                buffer.select_all();
            } else if let Some((start, word)) = buffer
                .text
                .split_word_bound_indices()
                .find(|(start, word)| (*start..*start + word.len()).contains(&offset))
            {
                buffer.anchor = start;
                buffer.head = start + word.len();
            }
        } else {
            buffer.select(offset, extend);
        }
        if (buffer.anchor, buffer.head, &buffer.marked) != (previous.0, previous.1, &previous.2) {
            cx.notify();
        }
    }

    fn handle_composer_suggestion(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.file_reference_key(key, cx) || self.composer_command_key(key, window, cx) {
            window.prevent_default();
            return true;
        }
        false
    }

    fn input_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        if self.node_connection_busy() || self.node_share_busy() {
            cx.stop_propagation();
            return;
        }
        let field = self.focused_input_field(window);
        let find = field == InputField::TranscriptFind;
        let secret = self.input_is_masked(field);
        if self.input_is_marked(field) {
            return;
        }
        if matches!(
            field,
            InputField::ProviderDefinition(_) | InputField::UpdateNetwork(_)
        ) && key == "enter"
        {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if field == InputField::ProviderSearch && key == "enter" {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if field == InputField::GitBranch && key == "enter" {
            if !event.is_held && !modifiers.modified() {
                self.submit_git_form(cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if find && key == "enter" {
            if !event.is_held
                && !modifiers.control
                && !modifiers.alt
                && !modifiers.platform
                && !modifiers.function
            {
                self.step_transcript_search(modifiers.shift, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if field == InputField::Composer && self.runtime_dialog_open() && key == "enter" {
            if !event.is_held && !modifiers.modified() {
                self.verify_runtime(window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if field == InputField::Composer
            && !modifiers.modified()
            && self.handle_composer_suggestion(key, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if field == InputField::ResourceSearch && key == "enter" {
            if !event.is_held && !modifiers.modified() {
                *self.search_enter(field) = true;
            }
            cx.stop_propagation();
            return;
        }
        if matches!(field, InputField::Search | InputField::NodeCredential)
            && matches!(key, "enter" | "down")
        {
            if !event.is_held && !modifiers.modified() {
                if key == "enter" {
                    *self.search_enter(field) = true;
                } else {
                    self.activate_search(false, window, cx);
                }
            }
            cx.stop_propagation();
            return;
        }
        if field == InputField::Composer && self.session_management.open() && key == "enter" {
            if !event.is_held {
                self.rename_from_dialog(cx);
            }
            cx.stop_propagation();
            return;
        }
        if field == InputField::Composer && self.project_form.open && key == "enter" {
            if !event.is_held {
                self.submit_project_form(cx);
            }
            cx.stop_propagation();
            return;
        }
        let address_revision = self.address_revision(field);
        if super::primary_modifier(modifiers) && !modifiers.alt && !modifiers.shift {
            if key == "v"
                && field == InputField::Composer
                && self.navigation_keyboard_enabled()
                && self.overlay.is_none()
                && self.paste_attachments(cx)
            {
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            let buffer = self.buffer_mut(field);
            let selected = buffer.selection();
            match key {
                "a" => {
                    buffer.select_all();
                }
                "c" | "x" if secret => {}
                "c" | "x" => {
                    if !selected.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            buffer.text[selected].into(),
                        ));
                        if key == "x" {
                            buffer.replace(None, "");
                        }
                    }
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        let text = if secret && field != InputField::NodeCredential {
                            text
                        } else {
                            let text = text.replace("\r\n", "\n").replace('\r', "\n");
                            if field.single_line() {
                                text.replace('\n', " ")
                            } else {
                                text
                            }
                        };
                        self.buffer_mut(field).replace(None, &text);
                    }
                }
                _ => return,
            }
        } else if !modifiers.platform && !modifiers.alt && !modifiers.control {
            if field == InputField::Composer
                && key == "enter"
                && !modifiers.shift
                && self.comment.is_none()
                && self.question.is_none()
            {
                if !event.is_held {
                    self.send(window, cx);
                }
                cx.stop_propagation();
                cx.notify();
                return;
            } else {
                let vertical = self
                    .buffer(field)
                    .and_then(|buffer| self.input_layout(field)?.vertical(buffer.head, key));
                let buffer = self.buffer_mut(field);
                let selected = buffer.selection();
                match key {
                    "enter" => buffer.replace(None, "\n"),
                    "left" | "right" => {
                        let forward = key == "right";
                        let offset = if modifiers.shift || selected.is_empty() {
                            buffer.adjacent(forward)
                        } else if forward {
                            selected.end
                        } else {
                            selected.start
                        };
                        buffer.select(offset, modifiers.shift);
                    }
                    "home" | "end" => {
                        let offset = if key == "home" {
                            buffer.text[..buffer.head]
                                .rfind('\n')
                                .map_or(0, |index| index + 1)
                        } else {
                            buffer.text[buffer.head..]
                                .find('\n')
                                .map_or(buffer.text.len(), |index| buffer.head + index)
                        };
                        buffer.select(offset, modifiers.shift);
                    }
                    "up" | "down" => {
                        if let Some(offset) = vertical {
                            let offset = char_boundary(&buffer.text, offset);
                            buffer.select(offset, modifiers.shift);
                        }
                    }
                    "backspace" | "delete" => {
                        if selected.is_empty() {
                            buffer.select(buffer.adjacent(key == "delete"), true);
                        }
                        buffer.replace(None, "");
                    }
                    _ => return,
                }
            }
        } else {
            return;
        }
        self.check_address_edit(address_revision, cx);
        if matches!(field, InputField::ProviderDefinition(_)) {
            window.prevent_default();
        }
        cx.stop_propagation();
        self.repaint_input(field, cx);
    }
}

impl EntityInputHandler for Shell {
    fn text_for_range(
        &mut self,
        utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let field = self.focused_input_field(window);
        let text = self.buffer(field).map_or("", |buffer| buffer.text.as_str());
        let range = from_utf16(text, utf16);
        *actual_range = Some(to_utf16(text, range.clone()));
        Some(if self.input_is_masked(field) {
            "*".repeat(text[range].encode_utf16().count())
        } else {
            text[range].into()
        })
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(self.buffer(self.focused_input_field(window)).map_or_else(
            || UTF16Selection {
                range: 0..0,
                reversed: false,
            },
            |buffer| UTF16Selection {
                range: to_utf16(&buffer.text, buffer.selection()),
                reversed: buffer.head < buffer.anchor,
            },
        ))
    }

    fn marked_text_range(
        &self,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let buffer = self.buffer(self.focused_input_field(window))?;
        Some(to_utf16(&buffer.text, buffer.marked.clone()?))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.focused_input_field(window);
        let composed_address =
            self.address_revision(field).is_some() && self.input_is_marked(field);
        self.buffer_mut(field).finish_composition();
        if composed_address {
            self.prefill_node_credential(cx);
        }
        self.repaint_input(field, cx);
    }

    fn replace_text_in_range(
        &mut self,
        utf16: Option<Range<usize>>,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.node_connection_busy() || self.node_share_busy() {
            return;
        }
        let field = self.focused_input_field(window);
        let address_revision = self.address_revision(field);
        if matches!(
            field,
            InputField::TranscriptFind
                | InputField::ResourceSearch
                | InputField::NodeCredential
                | InputField::ProviderSearch
        ) || matches!(field, InputField::ProviderDefinition(_)) && !self.input_is_masked(field)
            || field == InputField::Search && !self.input_is_masked(field)
        {
            self.buffer_mut(field)
                .replace(utf16, &value.replace(['\r', '\n'], " "));
        } else {
            self.buffer_mut(field).replace(utf16, value);
        }
        self.check_address_edit(address_revision, cx);
        self.repaint_input(field, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        utf16: Option<Range<usize>>,
        value: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.node_connection_busy() && !self.node_share_busy() {
            let field = self.focused_input_field(window);
            let address_revision = self.address_revision(field);
            self.buffer_mut(field).compose(utf16, value, selected);
            self.check_address_edit(address_revision, cx);
            self.repaint_input(field, cx);
        }
    }

    fn bounds_for_range(
        &mut self,
        utf16: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.input_layout(self.focused_input_field(window))?;
        let text = self
            .buffer(self.focused_input_field(window))
            .map_or("", |buffer| buffer.text.as_str());
        let range = from_utf16(text, utf16);
        let start = layout.position(range.start.min(layout.len))?;
        let end = layout.position(range.end.min(layout.len))?;
        let width = if start.y == end.y {
            (end.x - start.x).abs().max(px(1.0))
        } else {
            px(1.0)
        };
        Some(Bounds::new(start, size(width, layout.line_height)))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.input_layout(self.focused_input_field(window))?;
        if !layout.bounds.contains(&position) {
            return None;
        }
        let text = self
            .buffer(self.focused_input_field(window))
            .map_or("", |buffer| buffer.text.as_str());
        let index = layout.index_at(position);
        Some(text.get(..index)?.encode_utf16().count())
    }
}

pub(super) struct Layout {
    lines: Vec<WrappedLine>,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    height: Pixels,
    len: usize,
    scroll: Pixels,
    horizontal_scroll: Pixels,
    revision: u64,
    head: usize,
}

impl Layout {
    fn max_scroll(&self) -> Pixels {
        (self.height - self.bounds.size.height).max(px(0.0))
    }

    fn origin(&self) -> Point<Pixels> {
        self.bounds.origin - point(self.horizontal_scroll, self.scroll)
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let mut position = position - self.origin();
        if position.y < px(0.0) {
            return 0;
        }
        let mut start = 0;
        for line in &self.lines {
            let height = line.size(self.line_height).height;
            if position.y < height {
                let index = line
                    .closest_index_for_position(position, self.line_height)
                    .unwrap_or_else(|index| index);
                return (start + index).min(self.len);
            }
            start += line.len() + 1;
            position.y -= height;
        }
        self.len
    }

    fn position(&self, index: usize) -> Option<Point<Pixels>> {
        let mut start = 0;
        let mut origin = self.origin();
        for line in &self.lines {
            if index <= start + line.len() {
                return Some(origin + line.position_for_index(index - start, self.line_height)?);
            }
            start += line.len() + 1;
            origin.y += line.size(self.line_height).height;
        }
        None
    }

    fn vertical(&self, offset: usize, key: &str) -> Option<usize> {
        let delta = match key {
            "up" => -self.line_height,
            "down" => self.line_height,
            _ => return None,
        };
        let mut position = self.position(offset)?;
        position.y += delta + self.line_height / 2.0;
        Some(self.index_at(position))
    }
}

struct InputElement {
    shell: Entity<Shell>,
    field: InputField,
}

impl IntoElement for InputElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

#[derive(Default)]
struct MeasuredInput {
    layout: RefCell<Option<(Option<Pixels>, Vec<WrappedLine>)>>,
}

impl MeasuredInput {
    fn height(
        &self,
        width: Option<Pixels>,
        line_height: Pixels,
        measure: impl FnOnce() -> Vec<WrappedLine>,
    ) -> Pixels {
        let mut layout = self.layout.borrow_mut();
        if let Some((cached_width, lines)) = layout.as_ref()
            && *cached_width == width
        {
            return text_height(lines, line_height);
        }
        let lines = measure();
        let height = text_height(&lines, line_height);
        *layout = Some((width, lines));
        height
    }

    fn take(&self, width: Option<Pixels>) -> Option<Vec<WrappedLine>> {
        self.layout
            .borrow_mut()
            .take()
            .filter(|(cached_width, _)| *cached_width == width)
            .map(|(_, lines)| lines)
    }
}

impl Element for InputElement {
    type RequestLayoutState = (
        SharedString,
        Vec<TextRun>,
        Pixels,
        Pixels,
        Rc<MeasuredInput>,
    );
    type PrepaintState = Option<Layout>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let shell = self.shell.read(cx);
        let empty = Buffer::default();
        let buffer = shell.buffer(self.field).unwrap_or(&empty);
        let mut run = window.text_style().to_run(0);
        if buffer.text.is_empty() {
            run.color = shell.palette.muted;
        } else {
            run.color = shell.palette.text;
        }
        let text: SharedString = if buffer.text.is_empty() {
            if self.field == InputField::SettingsJson {
                shell.tr("输入 JSON", "Enter JSON").into()
            } else if self.field == InputField::TranscriptFind {
                shell.tr("在当前会话中查找", "Find in conversation").into()
            } else if let InputField::UpdateNetwork(field) = self.field {
                match field {
                    NetworkField::Proxy => "http://127.0.0.1:7890",
                    NetworkField::Cdn => "https://cdn.example.com/rpi-work/releases",
                    NetworkField::GitHubPrefix => "https://mirror.example.com/",
                }
                .into()
            } else if self.field == InputField::ProviderSearch {
                shell
                    .tr(
                        "搜索模型 ID 或显示名称",
                        "Search model IDs or display names",
                    )
                    .into()
            } else if let InputField::ProviderDefinition(field) = self.field {
                if field == DefinitionField::Key {
                    shell.tr(
                        "选填，已保存的密钥不会显示",
                        "Optional. Saved keys are hidden.",
                    )
                } else {
                    field.label(shell.preferences.locale)
                }
                .into()
            } else if self.field == InputField::NodeCredential {
                shell.node_credential_placeholder().into()
            } else if self.field == InputField::GitBranch {
                shell.tr("输入分支名称", "Enter a branch name").into()
            } else if self.field == InputField::GitMessage {
                shell.tr("输入提交说明", "Enter a commit message").into()
            } else if self.field == InputField::ResourceSearch {
                shell
                    .resource_install_field_label()
                    .unwrap_or_else(|| {
                        if shell.portal_open() {
                            shell.tr("搜索官网目录", "Search the portal catalog")
                        } else {
                            shell.tr("搜索资源", "Search resources")
                        }
                    })
                    .into()
            } else if self.field == InputField::Search {
                if shell.provider_settings.entering_subscription_callback() {
                    shell.tr(
                        "粘贴回调地址或授权码",
                        "Paste the callback URL or authorization code",
                    )
                } else if shell.provider_settings.masking_credential() {
                    shell.tr("输入 API 密钥", "Enter API key")
                } else if let Some(label) = shell.chat_integrations.field_label() {
                    label
                } else if shell.node_connection.open {
                    shell.tr("https://电脑地址:13030", "https://computer-address:13030")
                } else if shell.editing_sharing_password() {
                    shell.tr("留空保留原密码", "Leave blank to keep the current password")
                } else if shell.editing_web_port() {
                    shell.tr("留空使用默认端口", "Leave empty for the default port")
                } else if shell.rpi_host_modal_focus().is_some() {
                    shell.tr("输入 Host 域名称", "Enter a Host area name")
                } else if shell.settings.open {
                    shell.tr("搜索设置", "Search settings")
                } else {
                    shell.tr(
                        "搜索会话、项目或操作",
                        "Search conversations, projects, or actions",
                    )
                }
                .into()
            } else if shell.runtime_dialog_open() {
                shell
                    .tr(
                        "输入 rpi 程序或安装目录的路径",
                        "Enter the path to the rpi executable or install folder",
                    )
                    .into()
            } else if shell.session_management.editing() {
                shell.tr("输入会话名称", "Enter a conversation name").into()
            } else if shell.project_form.open {
                shell.project_form.placeholder(shell).into()
            } else if shell.question.is_some() {
                shell.tr("输入回答", "Enter an answer").into()
            } else if let Some(comment) = &shell.comment {
                comment.placeholder().into()
            } else {
                shell.tr("输入消息", "Type a message").into()
            }
        } else if shell.input_is_masked(self.field)
            && !(self.field == InputField::NodeCredential
                && shell.node_connection.reveal_credential)
        {
            // Keep the original byte offsets for selection and IME geometry.
            "*".repeat(buffer.text.len()).into()
        } else {
            buffer.text.clone().into()
        };
        let selected = buffer.selection();
        let marked = buffer.marked.clone().unwrap_or(0..0);
        let json_editor = self.field == InputField::SettingsJson;
        let mut runs = Vec::new();
        let mut add_runs = |range: Range<usize>, color| {
            let mut edges = [
                range.start,
                selected.start,
                selected.end,
                marked.start,
                marked.end,
                range.end,
            ];
            edges
                .iter_mut()
                .for_each(|edge| *edge = (*edge).clamp(range.start, range.end));
            edges.sort_unstable();
            runs.extend(
                edges
                    .windows(2)
                    .filter(|edge| edge[0] < edge[1])
                    .map(|edge| {
                        let start = edge[0];
                        TextRun {
                            len: edge[1] - start,
                            color,
                            background_color: selected.contains(&start).then_some(
                                if matches!(self.field, InputField::ProviderDefinition(_)) {
                                    shell.palette.strong_line
                                } else {
                                    shell.palette.info.opacity(0.24)
                                },
                            ),
                            underline: marked.contains(&start).then_some(UnderlineStyle {
                                color: Some(color),
                                thickness: px(1.0),
                                wavy: false,
                            }),
                            ..run.clone()
                        }
                    }),
            );
        };
        if json_editor && !buffer.text.is_empty() {
            let mut start = 0;
            for token in code_tokens::tokenize(&text, "json") {
                let end = start + token.text.len();
                add_runs(start..end, shell.palette.code_token(token.class));
                start = end;
            }
        } else {
            add_runs(0..text.len(), run.color);
        }
        let font_size = window.text_style().font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.min_size.width = px(0.0).into();
        let single_line = self.field.single_line();
        if json_editor {
            style.size.height = relative(1.0).into();
        }
        let path_form = shell.project_form.open || shell.runtime_dialog_open();
        let session_name = shell.session_management.editing();
        let measured = Rc::new(MeasuredInput::default());
        let id = window.request_measured_layout(style, {
            let text = text.clone();
            let runs = runs.clone();
            let measured = measured.clone();
            move |known, available, window, _| {
                let width = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let height = if json_editor {
                    known.height.unwrap_or(px(240.0))
                } else if single_line {
                    line_height
                } else if path_form {
                    px(24.0)
                } else {
                    let height = measured.height(width, line_height, || {
                        shape(window, text.clone(), font_size, &runs, width)
                    });
                    if session_name {
                        height.clamp(px(24.0), px(66.0))
                    } else {
                        height.clamp(px(47.0), px(126.0))
                    }
                };
                size(width.unwrap_or(px(0.0)), height)
            }
        });
        (id, (text, runs, font_size, line_height, measured))
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (text, runs, font_size, line_height, measured): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let shell = self.shell.read(cx);
        let empty = Buffer::default();
        let buffer = shell.buffer(self.field).unwrap_or(&empty);
        let line_height = *line_height;
        let mut bounds = bounds;
        if self.field == InputField::SettingsJson {
            let inset = px(JSON_GUTTER).min(bounds.size.width);
            bounds.origin.x += inset;
            bounds.size.width -= inset;
        }
        let horizontal_scroll = self.field.scrolls_horizontally();
        let wrap_width = (!horizontal_scroll).then_some(bounds.size.width);
        let lines = measured
            .take(wrap_width)
            .unwrap_or_else(|| shape(window, text.clone(), *font_size, runs, wrap_width));
        let height = text_height(&lines, line_height);
        let mut layout = Layout {
            lines,
            bounds,
            line_height,
            height,
            len: buffer.text.len(),
            scroll: px(0.0),
            horizontal_scroll: px(0.0),
            revision: buffer.revision,
            head: buffer.head,
        };
        let previous = shell.input_layout(self.field);
        let max_horizontal_scroll = if horizontal_scroll {
            (layout.lines.first().map_or(px(0.0), |line| line.width()) + px(1.0)
                - bounds.size.width)
                .max(px(0.0))
        } else {
            px(0.0)
        };
        if let Some(previous) = previous {
            layout.scroll = previous.scroll.min(layout.max_scroll());
            layout.horizontal_scroll = previous.horizontal_scroll.min(max_horizontal_scroll);
        }
        let follow = previous.is_none_or(|previous| {
            previous.revision != layout.revision
                || previous.head != layout.head
                || previous.bounds.size != bounds.size
        });
        if follow && let Some(caret) = layout.position(layout.head) {
            let above = (caret.y - bounds.top()).min(px(0.0));
            let below = (caret.y + line_height - bounds.bottom()).max(px(0.0));
            layout.scroll = (layout.scroll + above + below).clamp(px(0.0), layout.max_scroll());
            if horizontal_scroll {
                let left = (caret.x - bounds.left()).min(px(0.0));
                let right = (caret.x + px(1.0) - bounds.right()).max(px(0.0));
                layout.horizontal_scroll =
                    (layout.horizontal_scroll + left + right).clamp(px(0.0), max_horizontal_scroll);
            }
        }
        Some(layout)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (_, _, font_size, _, _): &mut Self::RequestLayoutState,
        layout: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(layout) = layout.take() else { return };
        let shell = self.shell.read(cx);
        let focus = self.field.focus(shell).clone();
        let color = shell.palette.text;
        let caret = focus.is_focused(window)
            && shell
                .buffer(self.field)
                .is_none_or(|buffer| buffer.selection().is_empty());
        let entity = self.shell.clone();
        let field = self.field;
        let drag_focus = focus.clone();
        // Follow a selection drag past the input's hitbox, including into its padding.
        window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, cx| {
            if phase == gpui::DispatchPhase::Capture
                && event.dragging()
                && drag_focus.is_focused(window)
                && entity.read(cx).input_dragging
            {
                entity.update(cx, |shell, cx| {
                    shell.select_at(field, event.position, true, 1, cx);
                });
            }
        });
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.shell.clone()),
            cx,
        );
        if self.field == InputField::SettingsJson {
            let palette = shell.palette;
            let active_row = caret
                .then(|| layout.position(layout.head))
                .flatten()
                .map(|point| point.y);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                if let Some(y) = active_row {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.left(), y),
                            size(bounds.size.width, layout.line_height),
                        ),
                        palette.subtle,
                    ));
                }
                let right = layout.bounds.left() - px(12.0);
                window.paint_quad(fill(
                    Bounds::new(
                        point(right + px(3.0), bounds.top()),
                        size(px(1.0), bounds.size.height),
                    ),
                    palette.line,
                ));
                let mut top = layout.origin().y;
                for (index, line) in layout.lines.iter().enumerate() {
                    if top >= bounds.bottom() {
                        break;
                    }
                    if top + layout.line_height > bounds.top() {
                        let number: SharedString = (index + 1).to_string().into();
                        let mut run = window.text_style().to_run(number.len());
                        run.color = if active_row.is_some_and(|y| {
                            (top..top + line.size(layout.line_height).height).contains(&y)
                        }) {
                            palette.text
                        } else {
                            palette.muted
                        };
                        let number =
                            window
                                .text_system()
                                .shape_line(number, *font_size, &[run], None);
                        let _ = number.paint(
                            point(right - px(8.0) - number.width, top),
                            layout.line_height,
                            window,
                            cx,
                        );
                    }
                    top += line.size(layout.line_height).height;
                }
            });
        }
        let bounds = layout.bounds;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let mut origin = layout.origin();
            for line in &layout.lines {
                let height = line.size(layout.line_height).height;
                if origin.y + height > bounds.top() && origin.y < bounds.bottom() {
                    let _ = line.paint_background(
                        origin,
                        layout.line_height,
                        TextAlign::Left,
                        Some(bounds),
                        window,
                        cx,
                    );
                    let _ = line.paint(
                        origin,
                        layout.line_height,
                        TextAlign::Left,
                        Some(bounds),
                        window,
                        cx,
                    );
                }
                origin.y += height;
            }
            if caret && let Some(position) = layout.position(layout.head) {
                window.paint_quad(fill(
                    Bounds::new(position, size(px(1.0), layout.line_height)),
                    color,
                ));
            }
        });
        self.shell.update(cx, |shell, _| {
            *shell.input_layout_mut(self.field) = Some(layout);
        });
    }
}

fn shape(
    window: &Window,
    text: SharedString,
    font_size: Pixels,
    runs: &[TextRun],
    width: Option<Pixels>,
) -> Vec<WrappedLine> {
    window
        .text_system()
        .shape_text(text, font_size, runs, width, None)
        .map(|lines| lines.into_vec())
        .unwrap_or_default()
}

fn text_height(lines: &[WrappedLine], line_height: Pixels) -> Pixels {
    line_height
        * lines
            .iter()
            .map(|line| line.wrap_boundaries().len() + 1)
            .sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_offsets_are_relative_to_marked_text() {
        let mut input = Buffer::default();
        input.replace(None, "🌊前后");
        input.compose(Some(3..3), "拼🌊", Some(1..3));
        assert_eq!(input.text, "🌊前拼🌊后");
        assert_eq!(to_utf16(&input.text, input.selection()), 4..6);
        assert!(!input.can_send());
        input.compose(None, "拼音", None);
        input.replace(None, "输入法");
        assert_eq!(input.text, "🌊前输入法后");
        assert!(input.can_send());
    }

    #[test]
    fn marking_existing_text_protects_it_from_a_late_acknowledgement() {
        let mut draft = crate::prompt::Draft::default();
        draft.input.replace(None, "中文");
        draft.begin(true, "prompt");
        draft.input.compose(Some(0..2), "中文", None);
        draft.accept();
        assert_eq!(draft.input.text, "中文");
        assert!(draft.has_content());
        assert!(!draft.can_send());
    }

    #[test]
    fn deletion_keeps_extended_graphemes_intact() {
        let mut input = Buffer::default();
        input.replace(None, "中👩🏽‍💻e\u{301}");
        input.select(input.adjacent(false), true);
        input.replace(None, "");
        assert_eq!(input.text, "中👩🏽‍💻");
        input.select(input.adjacent(false), true);
        input.replace(None, "");
        assert_eq!(input.text, "中");
    }
}
