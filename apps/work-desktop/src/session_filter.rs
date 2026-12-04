//! Sidebar activity and unread results from the connected node.

use std::{collections::HashMap, time::Duration};

use gpui::{Context, Div, FocusHandle, Hsla, Stateful, Task, Window, div, prelude::*, px};
use work_core::{SettlementOutcome, api::SessionActivity};

use super::Shell;
use crate::data::{AbortRead, CatalogRun, SessionItem, SettlementReplay};

const POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Filter {
    #[default]
    All,
    Running,
    AwaitingApproval,
}

impl Filter {
    pub(super) fn matches(self, activity: Option<SessionActivity>) -> bool {
        match self {
            Self::All => true,
            Self::Running => matches!(
                activity,
                Some(SessionActivity::Running | SessionActivity::AwaitingApproval)
            ),
            Self::AwaitingApproval => activity == Some(SessionActivity::AwaitingApproval),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "全部会话",
            Self::Running => "执行中",
            Self::AwaitingApproval => "待审批",
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Refresh {
    #[default]
    Ready,
    Loading,
    Failed,
}

pub(super) struct Panel {
    trigger: FocusHandle,
    filter: Filter,
    menu_open: bool,
    refresh: Refresh,
    poll: Option<Task<()>>,
    observed: HashMap<String, CatalogEntry>,
    alert: Option<Alert>,
}

#[derive(Default)]
struct CatalogEntry {
    run: CatalogRun,
    activity: Option<SessionActivity>,
    unread: Option<ResultLabel>,
    marked_unread: bool,
    visits: u64,
    retry: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResultLabel {
    Completed,
    Failed,
    Interrupted,
    Suspended,
    Declined,
    AwaitingApproval,
}

impl ResultLabel {
    fn from_run(run: &CatalogRun) -> Option<Self> {
        let data = run.settlement.as_ref()?;
        match work_core::api::events::settlement(data["outcome"].as_str(), data) {
            SettlementOutcome::Completed => Some(Self::Completed),
            SettlementOutcome::Failed => Some(Self::Failed),
            SettlementOutcome::Interrupted => Some(Self::Interrupted),
            SettlementOutcome::Suspended => Some(Self::Suspended),
            SettlementOutcome::Declined => Some(Self::Declined),
            SettlementOutcome::Compacted | SettlementOutcome::Unknown(_) => None,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Self::Completed => "已完成",
            Self::Failed => "执行失败",
            Self::Interrupted => "已停止",
            Self::Suspended => "已暂停",
            Self::Declined => "已拒绝",
            Self::AwaitingApproval => "待审批",
        }
    }
}

struct Alert {
    session_id: String,
    label: ResultLabel,
    _expiry: Task<()>,
}

struct ResultReplay {
    visit: u64,
    selected: bool,
    label: ResultLabel,
    through: u64,
}

impl Panel {
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        Self {
            trigger: cx.focus_handle(),
            filter: Filter::All,
            menu_open: false,
            refresh: Refresh::Ready,
            poll: None,
            observed: HashMap::new(),
            alert: None,
        }
    }

    pub(super) fn filter(&self) -> Filter {
        self.filter
    }
}

struct NodeScope {
    address: String,
    id: Option<String>,
}

impl NodeScope {
    fn matches(&self, shell: &Shell) -> bool {
        shell.node.is_some()
            && shell.snapshot.node == self.address
            && shell.snapshot.node_id == self.id
    }
}

impl Shell {
    pub(super) fn session_filter_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        let palette = self.palette;
        let active = self.session_filter.filter != Filter::All || self.session_filter.menu_open;
        self.navigation_tooltip(
            self.navigation_control(
                self.icon_button("filter-sessions", "list-checks", 25.0),
                true,
            )
            .h(px(28.0))
            .when(active, |button| button.bg(palette.hover))
            .track_focus(&self.session_filter.trigger)
            .on_click(cx.listener(|shell, _, _, cx| {
                shell.project_menu = None;
                shell.session_filter.menu_open = !shell.session_filter.menu_open;
                cx.notify();
            })),
            "筛选会话",
        )
    }

    pub(super) fn session_filter_controls(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let palette = self.palette;
        self.session_filter.menu_open.then(|| {
            div()
                .id("session-filter-menu")
                .absolute()
                .right_0()
                .top(px(38.0))
                .w(px(128.0))
                .occlude()
                .bg(palette.bg)
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.line)
                .shadow_md()
                .p_1()
                .flex()
                .flex_col()
                .children(
                    [Filter::All, Filter::Running, Filter::AwaitingApproval]
                        .into_iter()
                        .map(|filter| {
                            let selected = filter == self.session_filter.filter;
                            self.button(filter.label(), "")
                                .w_full()
                                .justify_between()
                                .tab_index(0)
                                .tab_stop(self.navigation_keyboard_enabled())
                                .focus(|button| button.bg(palette.hover))
                                .when(selected, |button| button.bg(palette.subtle))
                                .child(self.text(filter.label(), 12.0, palette.text))
                                .when(selected, |button| {
                                    button.child(self.text("✓", 12.0, palette.muted))
                                })
                                .on_click(cx.listener(move |shell, _, window, cx| {
                                    shell.session_filter.trigger.focus(window);
                                    shell.set_session_filter(filter, cx);
                                }))
                        }),
                )
        })
    }

    /// `has_matches` counts visible-status rows across both sidebar groups before collapse.
    pub(super) fn session_filter_notice(&self, has_matches: bool) -> Option<Div> {
        let filter = self.session_filter.filter;
        if filter == Filter::All {
            return None;
        }
        let palette = self.palette;
        let (message, color) = match self.session_filter.refresh {
            Refresh::Loading => ("正在读取会话状态…", palette.muted),
            Refresh::Failed => ("会话状态读取失败", palette.danger),
            Refresh::Ready => {
                let unknown = self.snapshot.sessions.iter().any(|session| {
                    session.visible()
                        && matches!(session.activity, None | Some(SessionActivity::Unknown))
                });
                let message = match (unknown, has_matches, filter) {
                    (true, _, _) => "有会话状态未知",
                    (false, false, Filter::Running) => "没有正在执行的会话",
                    (false, false, Filter::AwaitingApproval) => "没有等待审批的会话",
                    _ => return None,
                };
                (message, palette.muted)
            }
        };
        Some(self.text(message, 12.0, color).px_3().py_1())
    }

    pub(super) fn close_session_filter_menu(&mut self) -> bool {
        std::mem::take(&mut self.session_filter.menu_open)
    }

    pub(super) fn dismiss_session_filter_menu(&mut self, window: &mut Window) -> bool {
        if !self.close_session_filter_menu() {
            return false;
        }
        self.session_filter.trigger.focus(window);
        true
    }

    fn set_session_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.close_session_filter_menu();
        cx.notify();
        self.session_filter.filter = filter;
    }

    /// Start once when the shell acquires its node. Dropping the poll also aborts in-flight reads.
    pub(super) fn start_session_catalog(&mut self, cx: &mut Context<Self>) {
        self.session_filter.poll = None;
        self.session_filter.alert = None;
        self.session_filter.observed.clear();
        self.session_filter.refresh = Refresh::Ready;
        if self.node.is_none() {
            return;
        }
        // Seed already-known results without marking them unread or generating alerts.
        for session in &self.snapshot.sessions {
            self.session_filter.observed.insert(
                session.id.clone(),
                CatalogEntry {
                    run: session.catalog_run.clone(),
                    activity: session.activity,
                    ..CatalogEntry::default()
                },
            );
        }
        self.session_filter.refresh = Refresh::Loading;
        let scope = NodeScope {
            address: self.snapshot.node.clone(),
            id: self.snapshot.node_id.clone(),
        };
        let background = cx.background_executor().clone();
        self.session_filter.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some((revision, read, abort))) = this.update(cx, |shell, _| {
                    let node = shell.node.as_ref().filter(|_| scope.matches(shell))?;
                    let read = node.sessions();
                    let abort = AbortRead(read.abort_handle());
                    Some((shell.session_catalog_revision, read, abort))
                }) else {
                    break;
                };
                let listed = read.await;
                drop(abort);
                let Ok(Some(replay)) = this.update(cx, |shell, cx| {
                    if !scope.matches(shell) {
                        return None;
                    }
                    if shell.session_catalog_revision != revision {
                        return Some(None);
                    }
                    let Ok(Ok(listed)) = listed else {
                        shell.set_session_catalog_refresh(Refresh::Failed, cx);
                        return Some(None);
                    };
                    shell.set_session_catalog_refresh(Refresh::Ready, cx);
                    let (requests, pending) = shell.apply_session_catalog(listed, cx);
                    Some(
                        shell
                            .node
                            .as_ref()
                            .filter(|_| !requests.is_empty())
                            .map(|node| {
                                let read = node.replay_session_settlements(requests);
                                let abort = AbortRead(read.abort_handle());
                                (read, abort, pending)
                            }),
                    )
                }) else {
                    break;
                };
                if let Some((read, abort, mut pending)) = replay {
                    let results = read.await.unwrap_or_default();
                    drop(abort);
                    let results: HashMap<_, _> = results.into_iter().collect();
                    let _ = this.update(cx, |shell, cx| {
                        if !scope.matches(shell) {
                            return;
                        }
                        for (id, probe) in pending.drain() {
                            let Some(entry) = shell.session_filter.observed.get_mut(&id) else {
                                continue;
                            };
                            let confirmed = results.get(&id).copied().flatten();
                            if confirmed.is_none() && entry.retry.is_none() {
                                entry.retry = Some(probe.through);
                                continue;
                            }
                            entry.run.cursor = probe.through;
                            entry.retry = None;
                            if confirmed == Some(true) && entry.visits == probe.visit {
                                shell.record_session_result(&id, probe.label, probe.selected, cx);
                            }
                        }
                    });
                }
                background.timer(POLL_INTERVAL).await;
            }
        }));
    }

    fn set_session_catalog_refresh(&mut self, refresh: Refresh, cx: &mut Context<Self>) {
        if self.session_filter.refresh != refresh {
            self.session_filter.refresh = refresh;
            cx.notify();
        }
    }

    fn apply_session_catalog(
        &mut self,
        listed: Vec<SessionItem>,
        cx: &mut Context<Self>,
    ) -> (Vec<SettlementReplay>, HashMap<String, ResultReplay>) {
        // Creation and fork own the index assigned to their readback, including retries.
        let append = self.creating_session.is_none()
            && self.creation_readback.is_none()
            && !self.session_fork.in_flight();
        let removed_projects: std::collections::HashSet<_> = self
            .snapshot
            .projects
            .iter()
            .filter(|project| project.removed)
            .map(|project| project.id.as_str())
            .collect();
        let sessions = &mut self.snapshot.sessions;
        let count = sessions.len();
        let mut changed = false;
        let mut indices: HashMap<_, _> = sessions
            .iter()
            .enumerate()
            .map(|(index, session)| (session.id.clone(), index))
            .collect();
        let mut activities = vec![None; count];
        let mut settled = Vec::new();
        let mut approvals = Vec::new();
        let mut requests = Vec::new();
        let mut pending = HashMap::new();
        let mut selected_archived = false;
        for session in listed {
            if removed_projects.contains(session.project_id.as_str()) {
                continue;
            }
            let id = session.id.clone();
            let existing = indices.get(&id).copied();
            if existing.is_some_and(|index| sessions[index].deleted) {
                continue;
            }
            if existing.is_none() && !append {
                continue;
            }
            let index = existing.unwrap_or(sessions.len());
            let archived = session.archived;
            let activity = if archived {
                Some(SessionActivity::Inactive)
            } else {
                session.activity
            };
            let selected = self.session == Some(index);
            let incoming = &session.catalog_run;
            let entry = self.session_filter.observed.entry(id.clone()).or_default();
            if !selected
                && activity == Some(SessionActivity::AwaitingApproval)
                && entry.activity != Some(SessionActivity::AwaitingApproval)
            {
                approvals.push(id.clone());
            }
            if activity.is_some() {
                entry.activity = activity;
            }
            match entry.observe(incoming, archived) {
                Observation::Result(label) => settled.push((id, label, selected)),
                Observation::Replay(label, settlement) => {
                    pending.insert(
                        id.clone(),
                        ResultReplay {
                            visit: entry.visits,
                            selected,
                            label,
                            through: incoming.cursor,
                        },
                    );
                    requests.push(SettlementReplay {
                        session_id: id,
                        after: entry.run.cursor,
                        through: incoming.cursor,
                        settlement,
                    });
                }
                Observation::None => {}
            }
            if existing.is_some() {
                selected_archived |= selected && archived && !sessions[index].archived;
                changed |= merge_catalog_metadata(&mut sessions[index], session);
                activities[index] = activity;
            } else {
                indices.insert(session.id.clone(), index);
                activities.push(activity);
                sessions.push(session);
            }
        }
        if sessions.len() != count {
            changed = true;
            self.session_catalog_revision = self.session_catalog_revision.wrapping_add(1);
        }
        for (session, activity) in sessions.iter_mut().zip(activities) {
            // A missing row can have history references. Keep its index and show unknown activity.
            changed |= session.activity != activity;
            session.activity = activity;
        }
        if selected_archived {
            self.navigate_session(None, cx);
        }
        if changed {
            cx.notify();
        }
        for (id, label, selected) in settled {
            self.record_session_result(&id, label, selected, cx);
        }
        for id in approvals {
            self.show_session_alert(id, ResultLabel::AwaitingApproval, cx);
        }
        (requests, pending)
    }

    fn record_session_result(
        &mut self,
        id: &str,
        label: ResultLabel,
        was_selected: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .snapshot
            .sessions
            .iter()
            .position(|session| session.id == id && session.visible())
        else {
            return;
        };
        if was_selected || self.session == Some(index) {
            return;
        }
        if let Some(entry) = self.session_filter.observed.get_mut(id) {
            entry.unread = Some(label);
        }
        self.show_session_alert(id.to_owned(), label, cx);
        cx.notify();
    }

    fn show_session_alert(&mut self, id: String, label: ResultLabel, cx: &mut Context<Self>) {
        if !self.preferences.notify_finish {
            return;
        }
        let timer = cx.background_executor().timer(Duration::from_secs(6));
        let expiry = cx.spawn(async move |shell, cx| {
            timer.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.session_filter.alert = None;
                cx.notify();
            });
        });
        self.session_filter.alert = Some(Alert {
            session_id: id,
            label,
            _expiry: expiry,
        });
        cx.notify();
    }

    pub(super) fn clear_session_alert(&mut self) {
        self.session_filter.alert = None;
    }

    pub(super) fn forget_session_result(&mut self, id: &str) {
        self.session_filter.observed.remove(id);
        if self
            .session_filter
            .alert
            .as_ref()
            .is_some_and(|alert| alert.session_id == id)
        {
            self.clear_session_alert();
        }
    }

    pub(super) fn visit_session_result(&mut self, index: usize) {
        let Some(session) = self.snapshot.sessions.get(index) else {
            return;
        };
        if let Some(entry) = self.session_filter.observed.get_mut(&session.id) {
            entry.unread = None;
            entry.marked_unread = false;
            entry.visits = entry.visits.wrapping_add(1);
        }
        if self
            .session_filter
            .alert
            .as_ref()
            .is_some_and(|alert| alert.session_id == session.id)
        {
            self.session_filter.alert = None;
        }
    }

    pub(super) fn session_is_unread(&self, session: &SessionItem) -> bool {
        self.session_filter
            .observed
            .get(&session.id)
            .is_some_and(|entry| entry.marked_unread || entry.unread.is_some())
    }

    pub(super) fn toggle_session_unread(&mut self, index: usize) {
        if self.session_is_unread(&self.snapshot.sessions[index]) {
            self.visit_session_result(index);
        } else {
            let id = self.snapshot.sessions[index].id.clone();
            self.session_filter
                .observed
                .entry(id)
                .or_default()
                .marked_unread = true;
        }
    }

    pub(super) fn session_result_label(
        &self,
        session: &SessionItem,
    ) -> Option<(&'static str, Hsla)> {
        let entry = self.session_filter.observed.get(&session.id)?;
        if entry.marked_unread {
            return Some(("未读", self.palette.text));
        }
        let label = entry.unread?;
        let color = match label {
            ResultLabel::Failed | ResultLabel::Declined => self.palette.danger,
            _ => self.palette.text,
        };
        Some((label.text(), color))
    }

    pub(super) fn session_result_alert(&self, cx: &Context<Self>) -> Option<Div> {
        let alert = self
            .session_filter
            .alert
            .as_ref()
            .filter(|_| self.preferences.notify_finish)?;
        let session = self.snapshot.sessions.iter().find(|session| {
            session.id == alert.session_id
                && session.visible()
                && (alert.label != ResultLabel::AwaitingApproval
                    || session.activity == Some(SessionActivity::AwaitingApproval))
        })?;
        let id = session.id.clone();
        let caption = format!("{} · {}", self.session_title(session), alert.label.text());
        Some(
            div()
                .absolute()
                .bottom(px(25.0))
                .left(px(14.0))
                .right(px(14.0))
                .flex()
                .justify_center()
                .child(
                    self.button("session-result-alert", "")
                        .h(px(38.0))
                        .max_w_full()
                        .border_1()
                        .border_color(self.palette.strong_line)
                        .bg(self.palette.bg)
                        .shadow_md()
                        .tab_index(0)
                        .tab_stop(true)
                        .focus(|button| button.bg(self.palette.hover))
                        .child(self.text(caption, 13.0, self.palette.text).truncate())
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            if let Some(index) = shell
                                .snapshot
                                .sessions
                                .iter()
                                .position(|session| session.id == id && session.visible())
                            {
                                shell.select_session(index, cx);
                                shell.focus_composer(window);
                            }
                        })),
                ),
        )
    }
}

fn merge_catalog_metadata(current: &mut SessionItem, incoming: SessionItem) -> bool {
    let updated_at = current.updated_at.max(incoming.updated_at);
    let changed = current.title != incoming.title
        || current.updated_at != updated_at
        || current.pinned != incoming.pinned
        || current.archived != incoming.archived;
    current.title = incoming.title;
    current.updated_at = updated_at;
    current.pinned = incoming.pinned;
    current.archived = incoming.archived;
    changed
}

enum Observation {
    None,
    Result(ResultLabel),
    Replay(ResultLabel, serde_json::Value),
}

impl CatalogEntry {
    fn observe(&mut self, incoming: &CatalogRun, archived: bool) -> Observation {
        if incoming.cursor < self.run.cursor {
            // A cold host has no live cursor. Rebase while retaining the last known settlement.
            if incoming.cursor == 0 && incoming.settlement.is_none() {
                self.run.cursor = 0;
                self.retry = None;
            }
            return Observation::None;
        }
        let label = ResultLabel::from_run(incoming).filter(|_| !archived);
        if let Some(label) = label
            && let Some(settlement) = &incoming.settlement
        {
            if self.run.settlement.as_ref() != Some(settlement) {
                self.run = incoming.clone();
                self.retry = None;
                return Observation::Result(label);
            }
            if incoming.cursor > self.run.cursor
                && settlement["executionId"].is_null()
                && settlement["requestId"].is_null()
                && settlement["timestamp"].is_null()
            {
                // Some hosts reuse byte-identical settlement payloads across runs.
                return Observation::Replay(label, settlement.clone());
            }
        }
        self.run.cursor = incoming.cursor;
        if incoming.settlement.is_some() {
            self.run.settlement.clone_from(&incoming.settlement);
        }
        self.retry = None;
        if archived {
            self.unread = None;
        }
        Observation::None
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        CatalogEntry, CatalogRun, Filter, Observation, ResultLabel, SessionActivity,
        merge_catalog_metadata,
    };
    use crate::data::Snapshot;

    #[test]
    fn catalog_moves_a_recently_updated_existing_session_ahead_of_its_peers() {
        let mut sidebar = Snapshot::fixture();
        let mut listed = Snapshot::fixture();
        let peer_updated_at = sidebar.sessions[0].updated_at;
        assert!(sidebar.sessions[1].updated_at < peer_updated_at);
        listed.sessions[1].updated_at = peer_updated_at + 1;

        let changed = merge_catalog_metadata(&mut sidebar.sessions[1], listed.sessions.remove(1));

        assert!(sidebar.sessions[1].updated_at > peer_updated_at);
        assert!(changed);

        let older_listing = Snapshot::fixture().sessions.remove(1);
        assert!(!merge_catalog_metadata(
            &mut sidebar.sessions[1],
            older_listing
        ));
        assert!(sidebar.sessions[1].updated_at > peer_updated_at);
    }

    #[test]
    fn catalog_updates_pinned_and_archived_for_an_existing_session() {
        let mut current = Snapshot::fixture().sessions.remove(0);
        let mut incoming = Snapshot::fixture().sessions.remove(0);
        incoming.pinned = true;
        incoming.archived = true;

        assert!(merge_catalog_metadata(&mut current, incoming));
        assert!(current.pinned);
        assert!(!current.visible());

        let restored = Snapshot::fixture().sessions.remove(0);
        assert!(merge_catalog_metadata(&mut current, restored));
        assert!(!current.pinned);
        assert!(current.visible());
    }

    #[test]
    fn catalog_requires_a_new_settlement_before_notifying() {
        let mut entry = CatalogEntry::default();
        let baseline = CatalogRun {
            cursor: 4,
            settlement: Some(json!({"outcome": "completed", "requestId": "previous"})),
        };
        entry.run = baseline.clone();
        let activity_only = CatalogRun {
            cursor: 5,
            ..baseline
        };
        assert!(matches!(
            entry.observe(&activity_only, false),
            Observation::None
        ));
        let failed = CatalogRun {
            cursor: 6,
            settlement: Some(json!({"outcome": "failed", "requestId": "new"})),
        };
        assert!(matches!(
            entry.observe(&failed, false),
            Observation::Result(ResultLabel::Failed)
        ));
        assert!(matches!(entry.observe(&failed, false), Observation::None));
    }

    #[test]
    fn identical_settlements_without_identity_require_replay() {
        let settled = CatalogRun {
            cursor: 2,
            settlement: Some(json!({"outcome": "completed"})),
        };
        let mut entry = CatalogEntry {
            run: settled.clone(),
            ..CatalogEntry::default()
        };
        let later = CatalogRun {
            cursor: 3,
            ..settled
        };
        assert!(matches!(
            entry.observe(&later, false),
            Observation::Replay(ResultLabel::Completed, _)
        ));
        assert_eq!(entry.run.cursor, 2);
    }

    #[test]
    fn session_filter_matches_activity() {
        use SessionActivity::{AwaitingApproval, Inactive, Running, Unknown};

        for (activity, running, approval) in [
            (None, false, false),
            (Some(Unknown), false, false),
            (Some(Inactive), false, false),
            (Some(Running), true, false),
            (Some(AwaitingApproval), true, true),
        ] {
            assert!(Filter::All.matches(activity));
            assert_eq!(Filter::Running.matches(activity), running, "{activity:?}");
            assert_eq!(
                Filter::AwaitingApproval.matches(activity),
                approval,
                "{activity:?}"
            );
        }
    }
}
