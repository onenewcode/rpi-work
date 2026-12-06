//! Reading position and tool expansion for the native transcript.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    rc::{Rc, Weak},
    sync::{Arc, Weak as WeakHistory},
    time::Duration,
};

use gpui::{
    App, BackgroundExecutor, Bounds, Context, IntoElement, Pixels, Render, ScrollHandle, Task,
    WeakEntity, Window, div, point, prelude::*, px,
};
use serde_json::{Value, json};
use work_viewmodel::conversation::markdown::MarkdownView;

use super::{Shell, session_storage};

pub(super) struct View {
    pub(super) shell: WeakEntity<Shell>,
    pub(super) geometry: (f32, f32),
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (inset, width) = self.geometry;
        let content = self
            .shell
            .update(cx, |shell, cx| {
                shell
                    .transcript(inset, width, window, cx)
                    .into_any_element()
            })
            .ok();
        div().size_full().flex().flex_col().children(content)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Position {
    Bottom,
    Offset(Pixels),
    Anchor {
        key: String,
        durable: bool,
        within_row: Pixels,
        offset: Pixels,
    },
}

impl Position {
    fn value(&self) -> Value {
        match self {
            Self::Bottom => json!({ "bottom": true }),
            Self::Offset(offset)
            | Self::Anchor {
                offset,
                durable: false,
                ..
            } => {
                json!({ "offset": f32::from(*offset) })
            }
            Self::Anchor {
                key,
                durable: true,
                within_row,
                offset,
            } => json!({
                "key": key,
                "withinRow": f32::from(*within_row),
                "offset": f32::from(*offset),
            }),
        }
    }

    fn from_value(value: &Value) -> Option<Self> {
        if value["bottom"].as_bool() == Some(true) {
            return Some(Self::Bottom);
        }
        let pixels = |name: &str| {
            let value = value[name].as_f64()? as f32;
            value.is_finite().then(|| px(value))
        };
        let offset = pixels("offset")?;
        match (value["key"].as_str(), pixels("withinRow")) {
            (Some(key), Some(within_row)) => Some(Self::Anchor {
                key: key.into(),
                durable: true,
                within_row,
                offset,
            }),
            _ => Some(Self::Offset(offset)),
        }
    }
}

#[derive(Default, PartialEq)]
struct Geometry {
    rows: Vec<(String, bool, Pixels)>,
    max: Pixels,
}

impl Geometry {
    fn has_later_content(&self, offset: Pixels) -> bool {
        self.max > px(0.0) && offset > -self.max
    }

    fn position(&self, offset: Pixels) -> Position {
        if !self.has_later_content(offset) {
            return Position::Bottom;
        }
        self.anchor(offset)
    }

    fn anchor(&self, offset: Pixels) -> Position {
        let offset = offset.min(px(0.0));
        let index = self.rows.partition_point(|(_, _, top)| *top <= -offset);
        self.rows.get(index.saturating_sub(1)).map_or(
            Position::Offset(offset),
            |(key, durable, top)| Position::Anchor {
                key: key.clone(),
                durable: *durable,
                within_row: *top + offset,
                offset,
            },
        )
    }

    fn user_at(&self, offset: Pixels, height: Pixels) -> Option<String> {
        let edge = -offset + (height * 0.15).min(px(96.0));
        let index = self.rows.partition_point(|(_, _, top)| *top <= edge);
        self.rows[..index]
            .iter()
            .rev()
            .chain(self.rows[index..].iter())
            .find(|(key, _, _)| key.starts_with("user/"))
            .map(|(key, _, _)| key.clone())
    }

    fn offset(&self, position: Position) -> Pixels {
        let offset = match position {
            Position::Bottom => -self.max,
            Position::Offset(offset) => offset,
            Position::Anchor {
                key,
                durable,
                within_row,
                offset,
            } => self
                .rows
                .iter()
                .find(|(candidate, stable, _)| candidate == &key && (!durable || *stable))
                .map_or(offset, |(_, _, top)| within_row - *top),
        };
        offset.clamp(-self.max, px(0.0))
    }
}

#[derive(Default)]
struct Viewport {
    geometry: Option<Geometry>,
    measured_rows: Option<MeasuredRows>,
    restore: Option<Position>,
    last_layout_offset: Option<Pixels>,
    later_content: bool,
    active_user: Option<String>,
    jumped_user: Option<String>,
    revision: u64,
}

#[derive(PartialEq)]
pub(super) struct RowStyle {
    pub width: f32,
    pub font_size: f32,
    pub code_size: f32,
    pub activity_size: f32,
    pub line_height: f32,
    pub classic: bool,
    pub compact: bool,
    pub code_numbers: bool,
    pub avatars: [bool; 2],
    pub fork_messages: bool,
    pub edit_messages: bool,
}

pub(super) enum StableRow {
    User,
    CollapsedActivity(usize),
    Assistant {
        view: Weak<MarkdownView>,
        progress: bool,
        actions: bool,
    },
}

impl StableRow {
    fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::User, Self::User) => true,
            (Self::CollapsedActivity(sections), Self::CollapsedActivity(next_sections)) => {
                sections == next_sections
            }
            (
                Self::Assistant {
                    view,
                    progress,
                    actions,
                },
                Self::Assistant {
                    view: next_view,
                    progress: next_progress,
                    actions: next_actions,
                },
            ) => {
                Weak::ptr_eq(view, next_view)
                    && progress == next_progress
                    && actions == next_actions
            }
            _ => false,
        }
    }
}

pub(super) struct RowMeasurement {
    history: WeakHistory<Vec<Value>>,
    style: RowStyle,
    stable: Vec<Option<StableRow>>,
}

impl RowMeasurement {
    pub(super) fn new(
        history: &Arc<Vec<Value>>,
        style: RowStyle,
        stable: Vec<Option<StableRow>>,
    ) -> Self {
        Self {
            history: Arc::downgrade(history),
            style,
            stable,
        }
    }
}

struct MeasuredRows {
    input: Rc<RowMeasurement>,
    heights: Vec<Pixels>,
}

impl MeasuredRows {
    fn reusable_heights(
        &self,
        geometry: &Geometry,
        input: &RowMeasurement,
        keys: &[(String, bool)],
        cutoff: Pixels,
    ) -> Vec<Option<Pixels>> {
        if !WeakHistory::ptr_eq(&self.input.history, &input.history)
            || self.input.style != input.style
        {
            return Vec::new();
        }
        keys.iter()
            .zip(&input.stable)
            .enumerate()
            .map(|(index, ((key, _), row))| {
                let (previous_key, _, top) = geometry.rows.get(index)?;
                let height = *self.heights.get(index)?;
                let previous_row = self.input.stable.get(index)?.as_ref()?;
                (previous_key == key
                    && *top + height <= cutoff
                    && row.as_ref()?.matches(previous_row))
                .then_some(height)
            })
            .collect()
    }
}

#[derive(Default)]
pub(super) struct Reading {
    viewport: Rc<RefCell<Viewport>>,
    positions: HashMap<usize, Position>,
    open: HashMap<usize, HashMap<String, bool>>,
    checkpoints: HashMap<usize, Checkpoint>,
    save_task: Option<Task<()>>,
}

type ReadingWriter = session_storage::CheckpointWriter<Value>;

struct Checkpoint {
    writer: ReadingWriter,
    requested: Value,
}

impl Reading {
    pub(super) fn start_at_top() -> Self {
        Self {
            viewport: Rc::new(RefCell::new(Viewport {
                restore: Some(Position::Offset(px(0.0))),
                ..Viewport::default()
            })),
            ..Self::default()
        }
    }

    fn position(&self, scroll: &ScrollHandle) -> Option<Position> {
        let viewport = self.viewport.borrow();
        viewport.restore.clone().or_else(|| {
            viewport
                .geometry
                .as_ref()
                .map(|geometry| geometry.position(scroll.offset().y))
        })
    }

    pub(super) fn load(&mut self, session: usize, path: PathBuf) {
        if self.checkpoints.contains_key(&session) {
            return;
        }
        let saved = match session_storage::read(&path) {
            Ok(value) => value.unwrap_or_default(),
            Err(error) => {
                eprintln!("Could not restore conversation reading state: {error}");
                Value::Null
            }
        };
        if let Some(position) = Position::from_value(&saved["position"]) {
            self.positions.insert(session, position);
        }
        if let Some(open) = saved.get("open").and_then(Value::as_object) {
            self.open.insert(
                session,
                open.iter()
                    .filter_map(|(key, value)| Some((key.clone(), value.as_bool()?)))
                    .collect(),
            );
        }
        self.checkpoints.insert(
            session,
            Checkpoint {
                writer: ReadingWriter::new(
                    path,
                    session_storage::write,
                    "conversation reading state",
                ),
                requested: saved,
            },
        );
    }

    pub(super) fn writers(&self) -> impl Iterator<Item = ReadingWriter> + '_ {
        self.checkpoints
            .values()
            .map(|checkpoint| checkpoint.writer.clone())
    }

    fn checkpoint(
        &mut self,
        session: Option<usize>,
        scroll: &ScrollHandle,
    ) -> Option<(&ReadingWriter, Value)> {
        let (session, position) = session.zip(self.position(scroll))?;
        let checkpoint = self.checkpoints.get_mut(&session)?;
        let open = self.open.get(&session);
        if checkpoint.requested.is_null()
            && position == Position::Bottom
            && open.is_none_or(HashMap::is_empty)
        {
            return None;
        }
        let record = json!({
            "position": position.value(),
            "open": open.map_or_else(|| json!({}), |open| json!(open)),
        });
        if checkpoint.requested == record && !checkpoint.writer.failed() {
            return None;
        }
        checkpoint.requested = record.clone();
        Some((&checkpoint.writer, record))
    }

    pub(super) fn switch(
        &mut self,
        previous: Option<usize>,
        next: Option<usize>,
        scroll: &ScrollHandle,
        start_at_bottom: bool,
    ) {
        self.save_task.take();
        if let Some((previous, position)) = previous.zip(self.position(scroll)) {
            self.positions.insert(previous, position);
        }
        self.viewport = Rc::new(RefCell::new(Viewport {
            restore: next.map(|session| {
                self.positions
                    .get(&session)
                    .cloned()
                    .unwrap_or(if start_at_bottom {
                        Position::Bottom
                    } else {
                        Position::Offset(px(0.0))
                    })
            }),
            ..Viewport::default()
        }));
    }

    pub(super) fn is_open(&self, session: Option<usize>, key: &str, default: bool) -> bool {
        session
            .and_then(|session| self.open.get(&session))
            .and_then(|open| open.get(key))
            .copied()
            .unwrap_or(default)
    }

    pub(super) fn set_open(&mut self, session: Option<usize>, key: String, open: bool) {
        if let Some(session) = session {
            self.open.entry(session).or_default().insert(key, open);
        }
    }

    pub(super) fn any_open_activity(&self, session: Option<usize>) -> bool {
        session
            .and_then(|session| self.open.get(&session))
            .is_some_and(|choices| {
                choices
                    .iter()
                    .any(|(key, open)| *open && key.starts_with("activity/"))
            })
    }

    pub(super) fn later_content(&self) -> bool {
        self.viewport.borrow().later_content
    }

    pub(super) fn scroll_to(&self, scroll: &ScrollHandle, offset: Pixels) {
        let mut state = self.viewport.borrow_mut();
        state.restore = None;
        state.jumped_user = None;
        state.revision = state.revision.wrapping_add(1);
        scroll.set_offset(point(scroll.offset().x, offset));
    }

    pub(super) fn show_start(&self, scroll: &ScrollHandle) {
        let top = px(0.0);
        self.scroll_to(scroll, top);
        let mut state = self.viewport.borrow_mut();
        state.last_layout_offset = Some(top);
        state.restore = Some(Position::Offset(top));
    }

    pub(super) fn preserve_top_on_prepend(&self, scroll: &ScrollHandle) {
        // When every row fits, top and bottom share the same scroll offset.
        // Loading earlier messages should keep this view anchored to its rows.
        if scroll.max_offset().height == px(0.0) && scroll.offset().y == px(0.0) {
            let mut state = self.viewport.borrow_mut();
            if state.restore.is_none()
                && let Some(geometry) = &state.geometry
            {
                state.restore = Some(geometry.anchor(px(0.0)));
            }
        }
    }

    pub(super) fn jump_to_row(&self, scroll: &ScrollHandle, key: String) {
        let mut state = self.viewport.borrow_mut();
        let offset = scroll.offset().y;
        state.last_layout_offset = Some(offset);
        state.jumped_user = key.starts_with("user/").then(|| key.clone());
        state.restore = Some(Position::Anchor {
            key,
            durable: false,
            within_row: px(8.0),
            offset,
        });
        state.revision = state.revision.wrapping_add(1);
    }

    pub(super) fn active_user(&self) -> Option<String> {
        self.viewport.borrow().active_user.clone()
    }

    pub(super) fn reusable_row_heights(
        &self,
        scroll: &ScrollHandle,
        input: &RowMeasurement,
        keys: &[(String, bool)],
    ) -> Vec<Option<Pixels>> {
        let state = self.viewport.borrow();
        let offset = scroll.offset().y;
        let height = scroll.bounds().size.height;
        if let (Some(geometry), Some(measured)) = (&state.geometry, &state.measured_rows)
            && state.restore.is_none()
            && !geometry.has_later_content(offset)
            && height > px(0.0)
        {
            // Keep one viewport of fully interactive rows above the visible area.
            return measured.reusable_heights(geometry, input, keys, -offset - height);
        }
        Vec::new()
    }

    pub(super) fn layout(
        &self,
        scroll: ScrollHandle,
        keys: Vec<(String, bool)>,
        measurement: Option<Rc<RowMeasurement>>,
        last_placeholder: Option<usize>,
        track_user: bool,
        view: WeakEntity<Shell>,
    ) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
        let viewport = Rc::clone(&self.viewport);
        let offset_before_layout = scroll.offset().y;
        if !keys.is_empty() {
            let state = viewport.borrow();
            let restore = state.restore.as_ref().filter(|_| {
                state
                    .last_layout_offset
                    .is_none_or(|last| last == offset_before_layout)
            });
            let following = restore.map_or_else(
                || {
                    state
                        .geometry
                        .as_ref()
                        .is_none_or(|geometry| !geometry.has_later_content(offset_before_layout))
                },
                |position| *position == Position::Bottom,
            );
            if following {
                scroll.scroll_to_bottom();
            }
        }
        move |bounds, window, cx| {
            if keys.is_empty() {
                viewport.borrow_mut().measured_rows = None;
                return;
            }
            let mut state = viewport.borrow_mut();
            let current = scroll.offset().y;
            let placeholder_visible = last_placeholder
                .and_then(|index| bounds.get(index))
                .is_some_and(|row| row.bottom() > scroll.bounds().top());
            // GPUI reports child bounds with the scroll offset applied.
            let content_top = scroll.bounds().top() + current;
            let geometry = Geometry {
                rows: keys
                    .iter()
                    .zip(&bounds)
                    .map(|((key, durable), bounds)| {
                        (key.clone(), *durable, bounds.top() - content_top)
                    })
                    .collect(),
                max: scroll.max_offset().height,
            };
            if state
                .last_layout_offset
                .is_some_and(|last| last != offset_before_layout)
            {
                state.restore = None;
                state.jumped_user = None;
            }
            let position = state.restore.take().or_else(|| {
                state
                    .geometry
                    .as_ref()
                    .filter(|previous| **previous != geometry)
                    .map(|previous| previous.position(offset_before_layout))
            });
            let adjustment = position.and_then(|position| {
                let target = geometry.offset(position.clone());
                ((target - current).abs() > px(0.5)).then_some((position, target))
            });
            let target = adjustment.as_ref().map_or(current, |(_, target)| *target);
            let later_content = geometry.has_later_content(target);
            let visibility_changed = state.later_content != later_content;
            let position_changed = state.last_layout_offset != Some(target);
            let user = if track_user {
                state
                    .jumped_user
                    .clone()
                    .filter(|key| keys.iter().any(|(candidate, _)| candidate == key))
                    .or_else(|| geometry.user_at(target, scroll.bounds().size.height))
            } else {
                None
            };
            let user_changed = state.active_user != user;
            state.active_user = user;
            state.later_content = later_content;
            state.geometry = Some(geometry);
            state.measured_rows =
                measurement
                    .as_ref()
                    .filter(|_| !placeholder_visible)
                    .map(|input| MeasuredRows {
                        input: Rc::clone(input),
                        heights: bounds
                            .iter()
                            .take(keys.len())
                            .map(|bounds| bounds.size.height)
                            .collect(),
                    });
            state.last_layout_offset = Some(current);
            state.revision = state.revision.wrapping_add(1);
            if visibility_changed || position_changed || user_changed || placeholder_visible {
                let view = view.clone();
                let viewport = Rc::clone(&viewport);
                window.defer(cx, move |_, cx| {
                    let _ =
                        view.update(cx, |shell, cx| {
                            if Rc::ptr_eq(&shell.reading.viewport, &viewport) {
                                if position_changed {
                                    shell.schedule_reading_save(cx);
                                }
                                if visibility_changed || user_changed || placeholder_visible {
                                    cx.notify();
                                }
                            } else if user_changed
                                && shell.user_history.context.as_ref().is_some_and(|page| {
                                    Rc::ptr_eq(&page.reading.viewport, &viewport)
                                })
                            {
                                cx.notify();
                            }
                        });
                });
            }
            if let Some((position, target)) = adjustment {
                // Another layout can run before the scheduled frame. Keep the anchor
                // until the newest layout applies it or a scroll supersedes it.
                state.restore = Some(position);
                let revision = state.revision;
                let scroll = scroll.clone();
                let viewport = Rc::clone(&viewport);
                window.defer(cx, move |window, _| {
                    let mut state = viewport.borrow_mut();
                    if state.revision == revision {
                        state.restore = None;
                        if scroll.offset().y == current {
                            scroll.set_offset(point(scroll.offset().x, target));
                            state.last_layout_offset = Some(target);
                            window.refresh();
                        }
                    }
                });
            }
        }
    }
}

impl Shell {
    pub(super) fn load_reading_state(&mut self, index: usize) {
        let Some(node) = session_storage::node_scope(&self.snapshot) else {
            return;
        };
        let Some(directory) = session_storage::directory("gpui-reading") else {
            return;
        };
        let session = &self.snapshot.sessions[index];
        let path = session_storage::file(&directory, &node, &session.project_id, Some(&session.id));
        self.reading.load(index, path);
    }

    pub(super) fn save_reading_state(&mut self, executor: &BackgroundExecutor) {
        if let Some((writer, value)) = self
            .reading
            .checkpoint(self.session, &self.transcript_scroll)
        {
            writer.enqueue(value, executor);
        }
    }

    pub(super) fn schedule_reading_save(&mut self, cx: &mut Context<Self>) {
        if self.reading.save_task.is_some()
            || !self
                .session
                .is_some_and(|session| self.reading.checkpoints.contains_key(&session))
        {
            return;
        }
        let timer = cx.background_executor().timer(Duration::from_millis(300));
        self.reading.save_task = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |shell, cx| {
                shell.reading.save_task.take();
                shell.save_reading_state(cx.background_executor());
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offscreen_rows_reuse_only_the_same_measurement_input() {
        let history = Arc::new(vec![Value::Null]);
        let view = Rc::new(work_viewmodel::conversation::markdown::present("stable"));
        let style = |width| RowStyle {
            width,
            font_size: 14.0,
            code_size: 13.0,
            activity_size: 12.0,
            line_height: 21.0,
            classic: false,
            compact: false,
            code_numbers: true,
            avatars: [false, false],
            fork_messages: true,
            edit_messages: false,
        };
        let input = |history, width, view| {
            RowMeasurement::new(
                history,
                style(width),
                vec![
                    Some(StableRow::User),
                    Some(StableRow::Assistant {
                        view,
                        progress: false,
                        actions: true,
                    }),
                    Some(StableRow::User),
                ],
            )
        };
        let measured = MeasuredRows {
            input: Rc::new(input(&history, 400.0, Rc::downgrade(&view))),
            heights: vec![px(75.0), px(100.0), px(100.0)],
        };
        let geometry = Geometry {
            rows: vec![
                ("user/old".into(), true, px(10.0)),
                ("text/old".into(), true, px(150.0)),
                ("user/visible".into(), true, px(270.0)),
            ],
            max: px(500.0),
        };
        let keys: Vec<_> = geometry
            .rows
            .iter()
            .map(|(key, durable, _)| (key.clone(), *durable))
            .collect();
        let fresh = input(&history, 400.0, Rc::downgrade(&view));
        assert_eq!(
            measured.reusable_heights(&geometry, &fresh, &keys, px(250.0)),
            [Some(px(75.0)), Some(px(100.0)), None]
        );

        let changed_keys = vec![keys[1].clone(), keys[0].clone(), keys[2].clone()];
        assert_eq!(
            measured.reusable_heights(&geometry, &fresh, &changed_keys, px(250.0)),
            [None, None, None]
        );

        let changed_view = Rc::new(work_viewmodel::conversation::markdown::present("changed"));
        let fresh = input(&history, 400.0, Rc::downgrade(&changed_view));
        assert_eq!(
            measured.reusable_heights(&geometry, &fresh, &keys, px(250.0)),
            [Some(px(75.0)), None, None]
        );

        let resized = input(&history, 500.0, Rc::downgrade(&view));
        assert!(
            measured
                .reusable_heights(&geometry, &resized, &keys, px(250.0))
                .is_empty()
        );
        let replaced = Arc::new(history.as_ref().clone());
        let fresh = input(&replaced, 400.0, Rc::downgrade(&view));
        assert!(
            measured
                .reusable_heights(&geometry, &fresh, &keys, px(250.0))
                .is_empty()
        );
        assert!(!StableRow::CollapsedActivity(1).matches(&StableRow::CollapsedActivity(2)));
    }

    #[test]
    fn timeline_follows_user_turns_through_assistant_and_tool_rows() {
        let geometry = Geometry {
            rows: vec![
                ("user/first".into(), true, px(20.0)),
                ("assistant/answer".into(), true, px(130.0)),
                ("tool/example".into(), true, px(290.0)),
                ("user/second".into(), true, px(600.0)),
            ],
            max: px(800.0),
        };
        assert_eq!(
            geometry.user_at(px(0.0), px(80.0)).as_deref(),
            Some("user/first")
        );
        assert_eq!(
            geometry.user_at(px(-320.0), px(400.0)).as_deref(),
            Some("user/first")
        );
        assert_eq!(
            geometry.user_at(px(-550.0), px(400.0)).as_deref(),
            Some("user/second")
        );
    }

    #[test]
    fn anchors_survive_new_rows_and_fall_back_to_clamped_pixels() {
        let initial = Geometry {
            rows: vec![
                ("first".into(), true, px(28.0)),
                ("anchor".into(), true, px(100.0)),
            ],
            max: px(400.0),
        };
        let anchor = initial.position(px(-120.0));
        let updated = Geometry {
            rows: vec![("anchor".into(), true, px(170.0))],
            max: px(500.0),
        };
        assert_eq!(updated.offset(anchor.clone()), px(-190.0));
        assert_eq!(
            Geometry {
                rows: vec![],
                max: px(80.0)
            }
            .offset(anchor),
            px(-80.0)
        );
        assert_eq!(updated.offset(initial.position(px(-400.0))), px(-500.0));
        assert_eq!(initial.position(px(40.0)), initial.position(px(0.0)));
    }

    #[test]
    fn scrolling_even_a_little_above_bottom_keeps_the_reading_anchor() {
        let before = Geometry {
            rows: vec![("reply".into(), true, px(28.0))],
            max: px(400.0),
        };
        let after = Geometry {
            rows: vec![("reply".into(), true, px(28.0))],
            max: px(450.0),
        };
        assert!(before.has_later_content(px(-390.0)));
        assert_eq!(after.offset(before.position(px(-390.0))), px(-390.0));
        assert!(before.has_later_content(px(-399.5)));
        assert_eq!(after.offset(before.position(px(-399.5))), px(-399.5));
        assert!(!before.has_later_content(px(-400.0)));
        assert_eq!(after.offset(before.position(px(-400.0))), px(-450.0));
        assert!(!Geometry::default().has_later_content(px(0.0)));
    }

    #[test]
    fn local_row_keys_are_saved_as_pixel_offsets() {
        let geometry = Geometry {
            rows: vec![("row/1".into(), false, px(28.0))],
            max: px(400.0),
        };
        let position = geometry.position(px(-40.0));
        assert_eq!(
            Position::from_value(&position.value()),
            Some(Position::Offset(px(-40.0)))
        );
    }

    #[test]
    fn restores_an_anchor_and_explicit_tool_choices_under_a_new_window_index() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("reading.json");
        let scroll = ScrollHandle::new();
        let mut original = Reading::default();
        original.load(0, path.clone());
        original.switch(None, Some(0), &scroll, true);
        let anchor = Position::Anchor {
            key: "text/reply-1".into(),
            durable: true,
            within_row: px(-12.0),
            offset: px(-240.0),
        };
        original.viewport.borrow_mut().restore = Some(anchor.clone());
        original.set_open(Some(0), "tool/read".into(), true);
        original.set_open(Some(0), "activity/tasks".into(), false);
        let (writer, record) = original.checkpoint(Some(0), &scroll).unwrap();
        assert!(writer.write_now(record));

        let mut reopened = Reading::default();
        reopened.load(1, path);
        reopened.switch(None, Some(1), &scroll, true);
        assert_eq!(reopened.position(&scroll), Some(anchor));
        assert!(reopened.is_open(Some(1), "tool/read", false));
        assert!(!reopened.is_open(Some(1), "activity/tasks", true));
        assert!(!reopened.is_open(Some(0), "tool/read", false));
    }

    #[test]
    fn expansion_is_scoped_and_explicit_choices_override_defaults() {
        let mut reading = Reading::default();
        reading.set_open(Some(0), "tool/read".into(), true);
        reading.set_open(Some(1), "activity/read".into(), false);
        assert!(!reading.any_open_activity(Some(0)));
        assert!(!reading.any_open_activity(Some(1)));
        reading.set_open(Some(1), "activity/read".into(), true);
        assert!(reading.any_open_activity(Some(1)));
        reading.set_open(Some(1), "activity/read".into(), false);
        assert!(reading.is_open(Some(0), "tool/read", false));
        assert!(!reading.is_open(Some(1), "tool/read", false));
        assert!(!reading.is_open(Some(1), "activity/read", true));
        assert!(reading.is_open(Some(0), "activity/read", true));
    }
}
