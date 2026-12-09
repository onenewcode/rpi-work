import 'dart:async';

// Keep the framework Material theme shared with the Markdown renderer.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import 'conversation/conversation.dart';
import 'conversation/question_history.dart' show QuestionHistoryForkCancelled;
import 'node/work_node.dart';
import 'project_browser.dart';
import 'session_status.dart';
import 'work_controls.dart';
import 'work_language.dart';
import 'work_theme.dart';
import 'work_settings.dart';
import 'workspace_welcome.dart';

typedef NodeConnectionsAction = void Function(
  ValueListenable<WorkNodeConnectionStatus> status,
);

const _presentationChannel = MethodChannel(
  'rpi_work/conversation_presentation',
);

class WorkspaceScreen extends StatefulWidget {
  const WorkspaceScreen({
    super.key,
    required this.node,
    required this.disconnect,
    required this.authorizationLost,
    this.showUpdates,
    this.authorizationRevision = 0,
    this.reauthorize,
    this.welcomeDraft,
    this.connectForInput,
  });

  final WorkNode? node;
  final NodeConnectionsAction disconnect;
  final VoidCallback authorizationLost;
  final VoidCallback? showUpdates;
  final int authorizationRevision;
  final VoidCallback? reauthorize;
  final TextEditingController? welcomeDraft;
  final NodeConnectionsAction? connectForInput;

  @override
  State<WorkspaceScreen> createState() => _WorkspaceScreenState();
}

class _WorkspaceScreenState extends State<WorkspaceScreen>
    with WidgetsBindingObserver {
  final _submissions = <String, SessionSubmission>{};
  final _uncertainBranches = <String>{};
  final _search = TextEditingController();
  final _welcomeFocus = FocusNode();
  final _drawerSearch = TextEditingController();
  final _aggregateTools = ValueNotifier(true);
  final _openProjects = <String>{};
  bool _recentOpen = true;
  bool _nodeOpen = true;
  bool _unassignedOpen = false;
  bool _presentationChanged = false;
  final _previews = <String, String>{};
  final _seenSettlements = <(String, Object)>{};
  Map<String, SessionSummary>? _notificationBaseline;
  late bool _foreground;
  int _foregroundRevision = 0;
  String? _lastSessionId;
  WorkspaceCatalog? _catalog;
  SessionSummary? _selected;
  String? _liveSessionStatus;
  String? _projectId;
  String? _welcomeProjectId;
  NodeException? _error;
  Timer? _refreshTimer;
  Future<void>? _loading;
  bool _includeArchived = false;
  bool _onlyActive = false;
  bool _busy = false;
  final _connectionStatus = ValueNotifier(WorkNodeConnectionStatus.connecting);
  bool get _online =>
      _connectionStatus.value == WorkNodeConnectionStatus.connected;
  bool _checkingInput = false;
  int _catalogRevision = 0;

  @override
  void initState() {
    super.initState();
    final lifecycle = WidgetsBinding.instance.lifecycleState;
    _foreground = lifecycle == null || lifecycle == AppLifecycleState.resumed;
    WidgetsBinding.instance.addObserver(this);
    if (widget.node?.keepsHistory == true) unawaited(_restoreCatalog());
    unawaited(_refresh());
    unawaited(_loadPresentation());
    if (_foreground) _startRefreshTimer();
  }

  @override
  void didUpdateWidget(covariant WorkspaceScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.authorizationRevision != widget.authorizationRevision) {
      // The connections route can still be listening while it closes.
      scheduleMicrotask(() {
        if (mounted) unawaited(_refresh(manual: true));
      });
    }
  }

  Future<void> _restoreCatalog() async {
    final catalog = await widget.node?.cachedCatalog();
    if (mounted && _catalog == null && catalog != null) {
      setState(() => _catalog = catalog);
    }
  }

  void _startRefreshTimer() {
    _refreshTimer?.cancel();
    if (widget.node == null) return;
    _refreshTimer = Timer.periodic(const Duration(seconds: 5), (_) {
      unawaited(_refresh());
    });
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    _foreground = state == AppLifecycleState.resumed;
    if (_foreground) {
      _startRefreshTimer();
      unawaited(_refresh());
    } else {
      _foregroundRevision++;
      _notificationBaseline = null;
      _refreshTimer?.cancel();
    }
  }

  @override
  void dispose() {
    _search.dispose();
    _welcomeFocus.dispose();
    _drawerSearch.dispose();
    _aggregateTools.dispose();
    _connectionStatus.dispose();
    _refreshTimer?.cancel();
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  Future<void> _refresh({bool manual = false}) async {
    if (_busy || widget.node == null) return;
    final active = _loading;
    if (active != null) {
      if (!manual) return active;
      await active;
      if (!mounted || _busy) return;
      final queued = _loading;
      if (queued != null) return queued;
    }
    final clearReadError =
        _catalog == null && _error?.authorizationLost == false;
    if (clearReadError || (manual && !_online)) {
      setState(() {
        if (clearReadError) _error = null;
        _connectionStatus.value = WorkNodeConnectionStatus.connecting;
      });
    }
    final revision = _catalogRevision;
    final pending = _loadCatalog(widget.node!, revision);
    _loading = pending;
    try {
      await pending;
    } finally {
      if (identical(_loading, pending)) {
        _loading = null;
        if (mounted &&
            _connectionStatus.value == WorkNodeConnectionStatus.connecting) {
          setState(
            () =>
                _connectionStatus.value = WorkNodeConnectionStatus.disconnected,
          );
        }
      }
    }
  }

  Future<void> _loadCatalog(WorkNode node, int revision) async {
    final foregroundRevision = _foregroundRevision;
    try {
      final catalog = await node.catalog();
      if (!mounted || revision != _catalogRevision) return;
      setState(() {
        _catalog = catalog;
        _connectionStatus.value = WorkNodeConnectionStatus.connected;
        _error = null;
        if (!catalog.projects.any((project) => project.id == _projectId)) {
          _projectId = null;
        }
      });
      if (node.keepsHistory) {
        unawaited(node.cacheRecentSessions(catalog));
      }
      if (_foreground && foregroundRevision == _foregroundRevision) {
        _notifySettlements(catalog.sessions);
      }
    } on NodeException catch (error) {
      if (!mounted || revision != _catalogRevision) return;
      _notificationBaseline = null;
      if (error.authorizationLost) {
        widget.authorizationLost();
        if (!node.keepsHistory) {
          setState(
            () =>
                _connectionStatus.value = WorkNodeConnectionStatus.disconnected,
          );
          return;
        }
      }
      _welcomeFocus.unfocus();
      setState(() {
        _connectionStatus.value = WorkNodeConnectionStatus.disconnected;
        _error = error;
      });
    }
  }

  void _notifySettlements(List<SessionSummary> sessions) {
    final previous = _notificationBaseline;
    _notificationBaseline = {
      for (final session in sessions) session.id: session,
    };
    for (final session in sessions) {
      final settlement = session.latestSettlement;
      final outcome = settlement?['outcome'];
      final failed = switch (outcome) {
        'failed' || 'error' || 'interrupted' => true,
        'completed' => false,
        _ => null,
      };
      if (failed == null) continue;

      final seq = settlement?['seq'];
      final identity = settlement?['runId'] ?? settlement?['requestId'] ?? seq;
      final firstSeen =
          identity == null || _seenSettlements.add((session.id, identity));
      final before = previous?[session.id];
      if (!firstSeen ||
          before == null ||
          session.archived ||
          session.id == _selected?.id ||
          session.lastSeq <= before.lastSeq ||
          activeSessionStatusLabel(catalogSessionStatus(session)) != null) {
        continue;
      }
      // An explicit event cursor can identify delayed history. Older payloads
      // without a settlement identity need an observed active-to-idle change.
      if ((seq is int && seq <= before.lastSeq) ||
          (identity == null &&
              activeSessionStatusLabel(catalogSessionStatus(before)) == null)) {
        continue;
      }
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text(
            '${failed ? context.tr('会话执行失败', 'Session failed') : context.tr('会话已完成', 'Session completed')} · ${session.title}',
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
          ),
          duration: Duration(seconds: failed ? 12 : 6),
          persist: false,
          showCloseIcon: true,
          action: SnackBarAction(
            label: context.tr('打开会话', 'Open session'),
            onPressed: () {
              if (!mounted) return;
              final current = _catalog?.sessions
                  .where((entry) => entry.id == session.id)
                  .firstOrNull;
              if (current != null) _openConversation(current);
            },
          ),
        ),
      );
    }
  }

  Future<bool> _ensureWelcomeConnection({bool refresh = false}) async {
    if (_checkingInput || _busy) return false;
    if (widget.node != null && (!_online || refresh)) {
      setState(() => _checkingInput = true);
      try {
        final pending = _loading;
        if (pending != null) {
          await pending;
        } else {
          await _refresh(manual: true);
        }
      } finally {
        if (mounted) setState(() => _checkingInput = false);
      }
      if (!mounted) return false;
    }
    if (_online) return true;
    _welcomeFocus.unfocus();
    if (_error?.authorizationLost == true && widget.reauthorize != null) {
      widget.reauthorize!();
    } else {
      (widget.connectForInput ?? widget.disconnect)(_connectionStatus);
    }
    return false;
  }

  Future<void> _focusWelcome() async {
    if (!await _ensureWelcomeConnection() || !mounted) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted && _online && _selected == null) _welcomeFocus.requestFocus();
    });
    WidgetsBinding.instance.ensureVisualUpdate();
  }

  WorkProject? get _welcomeProject {
    final projects = _catalog?.projects ?? const <WorkProject>[];
    final id =
        _welcomeProjectId ??
        _catalog?.sessions
            .where((session) => session.id == _lastSessionId)
            .firstOrNull
            ?.projectId;
    return projects.where((project) => project.id == id).firstOrNull ??
        projects.firstOrNull;
  }

  Future<void> _sendWelcome() async {
    final draft = widget.welcomeDraft!;
    if (draft.text.trim().isEmpty) {
      await _focusWelcome();
      return;
    }
    final visibleProjectId = _welcomeProject?.id;
    if (!await _ensureWelcomeConnection(refresh: true) || !mounted) return;
    final node = widget.node!;
    _welcomeFocus.unfocus();
    final projects = _catalog!.projects;
    if (projects.isEmpty) {
      await _createProject();
      return;
    }
    if (visibleProjectId != null &&
        !projects.any((project) => project.id == visibleProjectId)) {
      _snack(
        context.tr(
          '原项目已不可用，草稿已保留。',
          'The previous project is unavailable. Your draft was kept.',
        ),
      );
      return;
    }
    final projectId = visibleProjectId ?? _welcomeProject!.id;
    if (_busy || draft.text.trim().isEmpty) return;
    final text = draft.text;
    await _mutate(() async {
      final id = await node.createSession(projectId);
      if (!mounted) return;
      final submission = _submissions.putIfAbsent(id, SessionSubmission.new);
      if (draft.text == text) draft.clear();
      if (_selected != null) {
        submission.changeDraft(text);
        return;
      }
      submission.prepareFirstPrompt(text);
      _openConversation(
        SessionSummary(
          id: id,
          title: context.tr('新会话', 'New session'),
          projectId: projectId,
          status: 'idle',
          updatedAt: DateTime.now().millisecondsSinceEpoch,
          lastSeq: 0,
          pinned: false,
          archived: false,
        ),
      );
    });
  }

  Future<void> _createProject() async {
    if (widget.welcomeDraft != null && !await _ensureWelcomeConnection()) {
      return;
    }
    if (!mounted) return;
    final name = await showDialog<String>(
      context: context,
      builder: (context) => _NameDialog(
        heading: context.tr('新建项目', 'New project'),
        label: context.tr('项目名称', 'Project name'),
      ),
    );
    if (!mounted || name == null) return;
    await _mutate(() async {
      final project = await widget.node!.createProject(name);
      if (!mounted) return;
      setState(() {
        _catalog = WorkspaceCatalog(
          projects: [
            ...?_catalog?.projects.where((item) => item.id != project.id),
            project,
          ],
          sessions: _catalog?.sessions ?? const [],
        );
        _projectId = project.id;
        _welcomeProjectId = project.id;
        _nodeOpen = true;
        _openProjects.add(project.id);
      });
    });
  }

  Future<void> _newSession({String? inProject}) async {
    if (widget.welcomeDraft != null) {
      setState(() {
        _welcomeProjectId = inProject ?? _welcomeProjectId;
        _selected = null;
        _liveSessionStatus = null;
      });
      return;
    }
    if (!mounted) return;
    final projects = _catalog?.projects ?? const <WorkProject>[];
    if (_busy || projects.isEmpty) return;
    final projectId = inProject ?? _projectId ?? await _chooseProject(projects);
    if (!mounted || projectId == null || _busy) return;
    await _mutate(() async {
      final id = await widget.node!.createSession(projectId);
      final summary = await widget.node!.getSession(id);
      if (mounted) _openConversation(summary);
    });
  }

  Future<String?> _chooseProject(List<WorkProject> projects) =>
      showWorkPanel<String>(
        context,
        title: '选择会话所属项目',
        englishTitle: 'Choose a project for the session',
        builder: (context) => Column(
          children: [
            for (final project in projects)
              WorkPanelAction(
                icon: LucideIcons300.folder,
                label: project.name,
                description: project.path,
                onPressed: () => Navigator.pop(context, project.id),
              ),
          ],
        ),
      );

  Future<void> _showFilters(List<WorkProject> projects) async {
    final filter =
        await showWorkPanel<({String? project, bool archived, bool active})>(
          context,
          title: '筛选项目',
          englishTitle: 'Filter projects',
          builder: (context) {
            void pick(String? project, {bool? archived, bool? active}) =>
                Navigator.pop(context, (
                  project: project,
                  archived: archived ?? _includeArchived,
                  active: active ?? _onlyActive,
                ));
            return Column(
              children: [
                WorkPanelAction(
                  icon: LucideIcons300.folders,
                  label: context.tr('全部项目', 'All projects'),
                  selected: _projectId == null,
                  onPressed: () => pick(null),
                ),
                for (final project in projects)
                  WorkPanelAction(
                    icon: LucideIcons300.folder,
                    label: project.name,
                    description: project.path,
                    selected: project.id == _projectId,
                    onPressed: () => pick(project.id),
                  ),
                const Divider(),
                WorkPanelAction(
                  icon: LucideIcons300.activity,
                  label: context.tr('只看进行中', 'Active only'),
                  description: context.tr(
                    '运行中或等待回答的会话',
                    'Sessions running or awaiting input',
                  ),
                  selected: _onlyActive,
                  onPressed: () => pick(_projectId, active: !_onlyActive),
                ),
                WorkPanelAction(
                  icon: LucideIcons300.archive,
                  label: context.tr('包含归档', 'Include archived'),
                  selected: _includeArchived,
                  onPressed: () =>
                      pick(_projectId, archived: !_includeArchived),
                ),
              ],
            );
          },
        );
    if (!mounted || filter == null) return;
    setState(() {
      _projectId = _catalog?.projects.any((p) => p.id == filter.project) == true
          ? filter.project
          : null;
      _includeArchived = filter.archived;
      _onlyActive = filter.active;
    });
  }

  String? _liveStatusFor(SessionSummary session) =>
      session.id == _selected?.id ? _liveSessionStatus : null;

  String _navigationSessionStatus(SessionSummary session) {
    final live = _liveStatusFor(session);
    final status = catalogSessionStatus(session);
    if (live != null) return live;
    return !_online && activeSessionStatusLabel(status) != null
        ? 'offline'
        : status;
  }

  ({IconData? icon, String label})? _sessionStatusIndicator(
    SessionSummary session,
  ) {
    final status = _navigationSessionStatus(session);
    if (status == 'offline') {
      return (icon: LucideIcons300.unplug, label: context.tr('离线', 'Offline'));
    }
    final issue = switch (_liveStatusFor(session)) {
      'needs_resume' => SessionIssue.needsResume,
      'interrupted' => SessionIssue.interrupted,
      null => sessionIssue(session),
      _ => null,
    };
    if (issue != null) {
      return (
        icon: switch (issue) {
          SessionIssue.interrupted => LucideIcons300.circleAlert,
          SessionIssue.needsResume => LucideIcons300.circlePause,
        },
        label: issue.localizedLabel(context: context),
      );
    }
    if (status == 'idle') {
      return (icon: LucideIcons300.circle, label: context.tr('空闲', 'Idle'));
    }
    final icon = switch (status) {
      'starting' => LucideIcons300.clock,
      'awaiting_input' || 'waiting_for_input' => LucideIcons300.circleHelp,
      'cancelling' || 'stopping' => LucideIcons300.circleStop,
      'closed' => LucideIcons300.circleX,
      _ => null,
    };
    final label = sessionStatusLabel(status, context: context);
    return label == null ? null : (icon: icon, label: label);
  }

  List<Widget> _sessionIndicators(
    SessionSummary session, {
    bool compact = false,
  }) {
    final colors = Theme.of(context).colorScheme;
    final status = _sessionStatusIndicator(session);
    return [
      for (final indicator in [
        if (status != null &&
            (!compact || status.icon != LucideIcons300.circle))
          status,
        if (_submissions[session.id]?.hasDraft == true)
          (icon: LucideIcons300.squarePen, label: context.tr('有草稿', 'Draft')),
        if (session.archived)
          (icon: LucideIcons300.archive, label: context.tr('已归档', 'Archived')),
      ])
        SizedBox.square(
          dimension: compact ? 18 : 22,
          child: _sessionIndicator(indicator, colors, tooltip: compact),
        ),
    ];
  }

  Widget _sessionIndicator(
    ({IconData? icon, String label}) indicator,
    ColorScheme colors, {
    required bool tooltip,
  }) {
    final mark = switch (indicator.icon) {
      final icon? => Icon(
        icon,
        size: 15,
        color: icon == LucideIcons300.circleAlert
            ? colors.error
            : colors.onSurfaceVariant,
        semanticLabel: indicator.label,
      ),
      null => Semantics(label: indicator.label, child: const WorkRunningDot()),
    };
    return tooltip
        ? Tooltip(
            message: indicator.label,
            excludeFromSemantics: true,
            child: mark,
          )
        : mark;
  }

  void _sessionStatusChanged(String id, String? status) {
    if (!mounted || _selected?.id != id || _liveSessionStatus == status) return;
    setState(() => _liveSessionStatus = status);
  }

  Future<void> _loadPresentation() async {
    try {
      final saved = await _presentationChannel.invokeMethod<bool>(
        'getAggregateActivity',
      );
      if (mounted && !_presentationChanged && saved != null) {
        setState(() => _aggregateTools.value = saved);
      }
    } on MissingPluginException {
      // The default remains available without the native preference store.
    } on PlatformException {
      // Keep the default when reading the saved preference fails.
    }
  }

  Future<void> _setAggregateTools(bool value) async {
    setState(() {
      _presentationChanged = true;
      _aggregateTools.value = value;
    });
    try {
      await _presentationChannel.invokeMethod<void>(
        'setAggregateActivity',
        value,
      );
    } on MissingPluginException {
      // The preference is still available for this workspace.
    } on PlatformException {
      if (mounted && _aggregateTools.value == value) {
        _snack(
          context.tr(
            '当前视图已切换，未能保存显示偏好。',
            'The view changed, but the display preference could not be saved.',
          ),
        );
      }
    }
  }

  void _showConnections() => widget.disconnect(_connectionStatus);

  Future<void> _showSettings() => showWorkSettings(
    context,
    nodeDetails: widget.node == null ? _showConnections : _nodeDetails,
    showUpdates: widget.showUpdates,
    aggregateTools: _aggregateTools,
    setAggregateTools: _setAggregateTools,
  );

  Future<void> _mutate(Future<void> Function() operation) async {
    if (_busy) return;
    _catalogRevision++;
    setState(() => _busy = true);
    try {
      await operation();
    } on NodeException catch (error) {
      if (!mounted) return;
      if (error.authorizationLost) {
        widget.authorizationLost();
        return;
      }
      _snack(
        error.outcomeUnknown
            ? context.tr(
                '操作结果未知。请核对最新的会话列表。',
                'The outcome is unknown. Check the latest session list.',
              )
            : workNodeErrorLabel(context, error),
      );
    } finally {
      if (mounted) setState(() => _busy = false);
    }
    if (mounted) await _refresh(manual: true);
  }

  void _snack(String message) =>
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(message)));

  Future<void> _rename(SessionSummary session) async {
    final title = await showDialog<String>(
      context: context,
      builder: (context) => _NameDialog(
        heading: context.tr('重命名会话', 'Rename session'),
        label: context.tr('会话名称', 'Session name'),
        initialValue: session.title,
      ),
    );
    if (!mounted || title == null || title == session.title) return;
    await _mutate(() => widget.node!.renameSession(session.id, title));
  }

  Future<void> _forkFromQuestion(SessionSummary session, String entryId) async {
    if (_selected?.id != session.id ||
        !await _branchSession(session, entryId: entryId)) {
      throw const QuestionHistoryForkCancelled();
    }
  }

  Future<bool> _branchSession(SessionSummary source, {String? entryId}) async {
    if (_busy) return false;
    if (_uncertainBranches.contains(source.id)) {
      _snack(
        context.tr(
          '上次创建结果未知。请核对会话列表，本次连接内无法从此会话再次创建。',
          'The last creation attempt could not be confirmed. Check the session list. You can try again after reconnecting.',
        ),
      );
      return false;
    }
    final selection = _selected?.id;
    final workspaceRoute = ModalRoute.of(context);
    final title = await showDialog<String>(
      context: context,
      builder: (context) => _NameDialog(
        heading: entryId == null
            ? context.tr('克隆会话', 'Clone session')
            : context.tr('从此提问创建分支', 'Branch from this question'),
        label: context.tr('新会话名称', 'New session name'),
      ),
    );
    if (!mounted || title == null || _busy || _selected?.id != selection) {
      return false;
    }

    String? destination;
    var opened = false;
    await _mutate(() async {
      try {
        final id = entryId == null
            ? await widget.node!.cloneSession(source.id, title: title)
            : await widget.node!.forkSession(
                source.id,
                entryId: entryId,
                title: title,
              );
        if (!mounted) return;
        if (_catalog?.sessions.any((session) => session.id == id) == true) {
          throw const NodeException('节点返回了已有会话的 ID。', outcomeUnknown: true);
        }
        destination = id;
        final summary = await widget.node!.getSession(id);
        if (!mounted) return;
        if (source.projectId != null && summary.projectId != source.projectId) {
          throw NodeException(
            context.tr(
              '新会话的项目与来源会话不一致。',
              'The new session belongs to a different project than the source session.',
            ),
          );
        }
        if (_catalog case final catalog?) {
          setState(() {
            _catalog = WorkspaceCatalog(
              projects: catalog.projects,
              sessions: [...catalog.sessions, summary],
            );
          });
        }
        if (_selected?.id == selection) {
          _openConversation(summary);
          opened = true;
        } else {
          _snack(
            context.tr(
              '已创建会话「${summary.title}」。',
              'Created session “${summary.title}”.',
            ),
          );
        }
      } on NodeException catch (error) {
        if (!mounted) return;
        if (destination == null && error.outcomeUnknown) {
          _uncertainBranches.add(source.id);
          _snack(
            context.tr(
              '创建结果未知。请核对会话列表，避免重复创建。',
              'Creation could not be confirmed. Check the session list to avoid creating a duplicate.',
            ),
          );
        } else if (destination != null) {
          _snack(
            context.tr(
              '节点已创建会话 $destination。无法读取会话，请在列表中查找。',
              'The node created session $destination. It could not be loaded. Look for it in the session list.',
            ),
          );
        } else if (!error.authorizationLost) {
          _snack(workNodeErrorLabel(context, error));
        }
        if (error.authorizationLost) {
          if (entryId != null && workspaceRoute?.isActive == true) {
            workspaceRoute!.navigator?.popUntil(
              (route) => route == workspaceRoute,
            );
          }
          rethrow;
        }
      }
    });
    return opened;
  }

  void _openConversation(SessionSummary session) {
    if (session.id == _selected?.id) return;
    setState(() {
      _selected = session;
      _liveSessionStatus = null;
      _lastSessionId = session.id;
    });
  }

  void _closeConversation() {
    setState(() {
      _selected = null;
      _liveSessionStatus = null;
    });
    unawaited(_refresh(manual: true));
  }

  List<SessionSummary> _switcherSessions() {
    final sessions = [...?_catalog?.sessions];
    if (_selected case final current?
        when !sessions.any((session) => session.id == current.id)) {
      sessions.add(current);
    }
    return sessions..sort(_compareSessions);
  }

  Map<String, String> get _projectNames => {
    for (final project in _catalog?.projects ?? const <WorkProject>[])
      project.id: project.name,
  };

  Widget _switcherAction(
    SessionSummary session,
    String? projectName,
    VoidCallback onPressed, {
    required String keyPrefix,
  }) {
    Widget action() => WorkPanelAction(
      key: ValueKey('$keyPrefix-${session.id}'),
      icon: session.pinned ? LucideIcons300.pin : LucideIcons300.messageSquare,
      label: session.title,
      description: projectName,
      indicators: _sessionIndicators(session),
      selected: session.id == _selected?.id,
      onPressed: onPressed,
    );
    final submission = _submissions[session.id];
    return submission == null
        ? action()
        : ListenableBuilder(
            listenable: submission,
            builder: (_, _) => action(),
          );
  }

  Widget _sessionDrawer() => Drawer(
    width: 304,
    semanticLabel: context.tr('会话侧栏', 'Session sidebar'),
    backgroundColor: Theme.of(context).colorScheme.surface,
    child: SafeArea(
      child: Builder(
        builder: (context) {
          final keyboard = MediaQuery.viewInsetsOf(context).bottom;
          void closeDrawer() {
            FocusScope.of(context).unfocus();
            Scaffold.of(context).closeDrawer();
          }

          return Padding(
            padding: EdgeInsets.only(bottom: keyboard),
            child: Column(
              children: [
                Expanded(child: _navigationList(closeDrawer: closeDrawer)),
                if (keyboard == 0)
                  WorkSettingsFooter(
                    onPressed: () {
                      closeDrawer();
                      _showSettings();
                    },
                  ),
              ],
            ),
          );
        },
      ),
    ),
  );

  Future<void> _showSessionSwitcher() async {
    FocusScope.of(context).unfocus();
    final sessions = _switcherSessions();
    final projectNames = _projectNames;
    var query = '';
    final picked = await showWorkPanel<SessionSummary>(
      context,
      title: '切换会话',
      englishTitle: 'Switch session',
      avoidKeyboard: true,
      builder: (context) => StatefulBuilder(
        builder: (context, setPanelState) {
          final matches = sessions.where(
            (session) => _matchesSession(
              session,
              projectNames[session.projectId],
              query,
            ),
          );
          return Column(
            children: [
              if (sessions.isNotEmpty) ...[
                TextField(
                  contextMenuBuilder: workEditableMenu,
                  onChanged: (value) =>
                      setPanelState(() => query = value.trim().toLowerCase()),
                  decoration: InputDecoration(
                    labelText: context.tr('搜索会话', 'Search sessions'),
                    prefixIcon: const Icon(LucideIcons300.search, size: 16),
                  ),
                ),
                const SizedBox(height: 8),
              ],
              if (matches.isEmpty)
                Padding(
                  padding: const EdgeInsets.all(12),
                  child: Semantics(
                    liveRegion: true,
                    child: Text(
                      sessions.isEmpty
                          ? context.tr('暂无可切换的会话。', 'No sessions to switch to.')
                          : context.tr('没有符合条件的会话。', 'No matching sessions.'),
                    ),
                  ),
                ),
              for (final session in matches)
                _switcherAction(
                  session,
                  projectNames[session.projectId],
                  () => Navigator.pop(context, session),
                  keyPrefix: 'switch',
                ),
            ],
          );
        },
      ),
    );
    if (mounted && picked != null) _openConversation(picked);
  }

  Future<void> _nodeDetails() => showWorkPanel<void>(
    context,
    title: '当前节点',
    englishTitle: 'Current node',
    builder: (context) => Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.all(10),
          child: SelectableText(
            '${widget.node!.origin}',
            contextMenuBuilder: workEditableMenu,
          ),
        ),
        const Divider(),
        if (widget.reauthorize case final reauthorize?)
          WorkPanelAction(
            icon: LucideIcons300.logIn,
            label: context.tr('重新登录', 'Sign in again'),
            onPressed: () {
              Navigator.pop(context);
              reauthorize();
            },
          ),
        WorkPanelAction(
          icon: LucideIcons300.logOut,
          label: widget.node!.keepsHistory
              ? context.tr('返回连接列表', 'Back to connections')
              : context.tr('断开连接', 'Disconnect'),
          onPressed: () {
            Navigator.pop(context);
            _showConnections();
          },
        ),
      ],
    ),
  );

  Widget _welcomeWorkspace(TextEditingController draft) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final project = _welcomeProject;
    final busy = _busy || _checkingInput;
    return AnnotatedRegion<SystemUiOverlayStyle>(
      value: theme.appBarTheme.systemOverlayStyle!,
      child: Scaffold(
        backgroundColor: colors.surface,
        drawer: _sessionDrawer(),
        body: SafeArea(
          child: Column(
            children: [
              Material(
                color: theme.appBarTheme.backgroundColor,
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 8,
                    vertical: 3,
                  ),
                  child: Row(
                    children: [
                      Builder(
                        builder: (context) => IconButton(
                          tooltip: context.tr('打开会话侧栏', 'Open session sidebar'),
                          onPressed: Scaffold.of(context).openDrawer,
                          icon: const Icon(LucideIcons300.panelLeft, size: 21),
                        ),
                      ),
                      Expanded(
                        child: Tooltip(
                          message: context.tr('切换会话', 'Switch sessions'),
                          child: InkWell(
                            onTap: busy ? null : _showSessionSwitcher,
                            child: Padding(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 8,
                                vertical: 5,
                              ),
                              child: Row(
                                children: [
                                  Expanded(
                                    child: Column(
                                      crossAxisAlignment:
                                          CrossAxisAlignment.start,
                                      children: [
                                        Text(
                                          project?.name ?? 'WorkrPi',
                                          maxLines: 1,
                                          overflow: TextOverflow.ellipsis,
                                          style: theme.textTheme.labelMedium
                                              ?.copyWith(
                                                color: colors.onSurfaceVariant,
                                              ),
                                        ),
                                        Text(
                                          context.tr('新建会话', 'New session'),
                                          style: theme.textTheme.titleMedium
                                              ?.copyWith(
                                                fontWeight: FontWeight.w700,
                                              ),
                                        ),
                                      ],
                                    ),
                                  ),
                                  const Icon(
                                    LucideIcons300.chevronDown,
                                    size: 18,
                                  ),
                                ],
                              ),
                            ),
                          ),
                        ),
                      ),
                      IconButton(
                        tooltip: context.tr('节点连接', 'Node connections'),
                        onPressed: _showConnections,
                        icon: widget.node == null
                            ? const Icon(workNodeIcon, size: 20)
                            : WorkNodeConnectionIndicator(
                                _connectionStatus.value,
                              ),
                      ),
                    ],
                  ),
                ),
              ),
              const Divider(),
              Expanded(
                child: LayoutBuilder(
                  builder: (context, constraints) {
                    final welcome = WorkspaceWelcome(
                      draft: draft,
                      focus: _welcomeFocus,
                      online: _online,
                      busy: busy,
                      onInput: _focusWelcome,
                      onSend: _sendWelcome,
                    );
                    if (constraints.maxWidth < 760) return welcome;
                    return Row(
                      children: [
                        SizedBox(
                          width: 304,
                          child: ColoredBox(
                            color: colors.surface,
                            child: Column(
                              children: [
                                Expanded(child: _navigationList()),
                                WorkSettingsFooter(onPressed: _showSettings),
                              ],
                            ),
                          ),
                        ),
                        const VerticalDivider(),
                        Expanded(child: welcome),
                      ],
                    );
                  },
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final selected = _selected;
    final node = widget.node;
    if (selected != null && node != null) {
      final current =
          _catalog?.sessions
              .where((session) => session.id == selected.id)
              .firstOrNull ??
          selected;
      return PopScope(
        canPop: false,
        onPopInvokedWithResult: (didPop, _) {
          if (didPop || !mounted) return;
          if (ModalRoute.of(context)?.willHandlePopInternally == true) {
            Navigator.of(context).pop();
          } else {
            _closeConversation();
          }
        },
        child: _ConversationReveal(
          key: ValueKey('reveal-${selected.id}'),
          child: ConversationScreen(
            key: ValueKey(selected.id),
            node: node,
            session: current,
            submission: _submissions.putIfAbsent(
              selected.id,
              SessionSubmission.new,
            ),
            close: _closeConversation,
            previewChanged: (preview) {
              if (preview.isEmpty) {
                _previews.remove(selected.id);
              } else {
                _previews[selected.id] = preview;
              }
            },
            switchSession: _showSessionSwitcher,
            showSettings: _showSettings,
            forkFromQuestion: (entryId) => _forkFromQuestion(current, entryId),
            drawer: _sessionDrawer(),
            aggregateTools: _aggregateTools.value,
            sessionStatusChanged: (status) =>
                _sessionStatusChanged(selected.id, status),
            authorizationLost: widget.authorizationLost,
            authorizationRevision: widget.authorizationRevision,
            reauthorize: widget.reauthorize,
            openProject: current.projectId == null
                ? null
                : () => showProjectBrowser(
                    context,
                    node,
                    current.projectId!,
                    authorizationLost: widget.authorizationLost,
                  ),
            openProjectLink: (href) {
              final projectId = current.projectId;
              final link = projectFileLink(href);
              if (projectId == null || link == null) return false;
              unawaited(
                showProjectBrowser(
                  context,
                  node,
                  projectId,
                  authorizationLost: widget.authorizationLost,
                  initialPath: link.path,
                  line: link.line,
                ),
              );
              return true;
            },
          ),
        ),
      );
    }

    if (widget.welcomeDraft case final draft?) return _welcomeWorkspace(draft);

    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    return AnnotatedRegion<SystemUiOverlayStyle>(
      value: theme.appBarTheme.systemOverlayStyle!,
      child: Scaffold(
        drawer: _sessionDrawer(),
        backgroundColor: colors.surfaceContainerLow,
        body: SafeArea(
          child: Center(
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 720),
              child: Padding(
                padding: const EdgeInsets.fromLTRB(10, 8, 10, 12),
                child: Material(
                  color: colors.surface,
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(24),
                    side: BorderSide(color: colors.outlineVariant),
                  ),
                  clipBehavior: Clip.antiAlias,
                  child: Column(
                    children: [
                      Container(
                        color: theme.appBarTheme.backgroundColor,
                        padding: const EdgeInsets.symmetric(
                          horizontal: 16,
                          vertical: 10,
                        ),
                        child: Row(
                          children: [
                            Builder(
                              builder: (context) => IconButton(
                                tooltip: context.tr(
                                  '打开会话侧栏',
                                  'Open session sidebar',
                                ),
                                color: colors.onSurfaceVariant,
                                onPressed: Scaffold.of(context).openDrawer,
                                icon: const Icon(LucideIcons300.panelLeft),
                              ),
                            ),
                            Expanded(
                              child: DefaultTextStyle(
                                style: theme.textTheme.titleMedium!.copyWith(
                                  fontWeight: FontWeight.w700,
                                ),
                                child: const WorkWordmark(logoSize: 34),
                              ),
                            ),
                            if (node?.keepsHistory == true)
                              IconButton(
                                tooltip: context.tr('节点连接', 'Node connections'),
                                onPressed: _showConnections,
                                icon: WorkNodeConnectionIndicator(
                                  _connectionStatus.value,
                                ),
                              ),
                          ],
                        ),
                      ),
                      const Divider(),
                      Expanded(child: _navigationList()),
                      if (MediaQuery.viewInsetsOf(context).bottom == 0)
                        WorkSettingsFooter(onPressed: _showSettings),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  void _setNavigationQuery(String value) {
    setState(() {
      for (final controller in [_search, _drawerSearch]) {
        if (controller.text != value) controller.text = value;
      }
    });
  }

  Widget _navigationList({VoidCallback? closeDrawer}) {
    final compact = closeDrawer != null;
    final catalog = _catalog;
    final authorizationExpired = _error?.authorizationLost == true;
    final projects = catalog?.projects ?? const <WorkProject>[];
    final projectNames = _projectNames;
    final search = compact ? _drawerSearch : _search;
    final query = search.text.trim().toLowerCase();
    final filtered =
        query.isNotEmpty ||
        _projectId != null ||
        _includeArchived ||
        _onlyActive;
    final sessions = _switcherSessions().where((session) {
      return (_includeArchived || !session.archived) &&
          (!_onlyActive ||
              activeSessionStatusLabel(_navigationSessionStatus(session)) !=
                  null) &&
          (_projectId == null || session.projectId == _projectId) &&
          _matchesSession(session, projectNames[session.projectId], query);
    }).toList();
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final now = DateTime.now();
    final pinned = sessions.where((session) => session.pinned);
    final recent = sessions.where((session) => !session.pinned).take(5);
    final byProject = <String?, List<SessionSummary>>{};
    for (final session in sessions) {
      final project = session.projectId;
      final id = projectNames.containsKey(project) ? project : null;
      (byProject[id] ??= []).add(session);
    }
    Widget sessionRow(SessionSummary session, {bool inDirectory = false}) {
      Widget tile() => _sessionTile(
        session,
        projectNames[session.projectId],
        theme,
        now,
        keyPrefix: inDirectory ? 'directory' : 'recent',
        compact: compact || inDirectory,
        inDirectory: inDirectory,
        closeDrawer: closeDrawer,
      );
      final submission = _submissions[session.id];
      return submission == null
          ? tile()
          : ListenableBuilder(
              listenable: submission,
              builder: (_, _) => tile(),
            );
    }

    void openFilters() {
      FocusScope.of(context).unfocus();
      _showFilters(projects);
    }

    Future<void> refresh() => _refresh(manual: true);
    return RefreshIndicator(
      onRefresh: refresh,
      child: ListView(
        physics: const AlwaysScrollableScrollPhysics(),
        keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
        padding: compact
            ? const EdgeInsets.fromLTRB(10, 6, 10, 12)
            : const EdgeInsets.fromLTRB(16, 12, 16, 16),
        children: [
          Row(
            children: [
              Expanded(
                child: Semantics(
                  header: true,
                  child: Text(
                    context.tr('会话', 'Sessions'),
                    style: theme.textTheme.titleLarge,
                  ),
                ),
              ),
              if (compact) ...[
                IconButton(
                  tooltip: context.tr('新建会话', 'New session'),
                  onPressed:
                      _busy || (projects.isEmpty && widget.welcomeDraft == null)
                      ? null
                      : () {
                          closeDrawer();
                          _newSession();
                        },
                  icon: const Icon(LucideIcons300.squarePen, size: 19),
                ),
                IconButton(
                  tooltip: context.tr('关闭会话侧栏', 'Close session sidebar'),
                  onPressed: closeDrawer,
                  icon: const Icon(LucideIcons300.x, size: 19),
                ),
              ] else
                Flexible(
                  flex: 2,
                  child: FilledButton.icon(
                    onPressed:
                        _busy || (projects.isEmpty && widget.node != null)
                        ? null
                        : _newSession,
                    icon: const Icon(LucideIcons300.plus, size: 16),
                    label: Text(context.tr('新建会话', 'New session')),
                  ),
                ),
            ],
          ),
          const SizedBox(height: 8),
          Row(
            children: [
              Expanded(child: _searchField(colors, search)),
              const SizedBox(width: 8),
              IconButton.outlined(
                key: const ValueKey('project-filter'),
                tooltip: [
                  context.tr('筛选会话', 'Filter sessions'),
                  ?projectNames[_projectId],
                  if (_onlyActive) context.tr('只看进行中', 'Active only'),
                  if (_includeArchived) context.tr('包含归档', 'Include archived'),
                ].join(' · '),
                onPressed: catalog == null ? null : openFilters,
                style: IconButton.styleFrom(
                  minimumSize: const Size.square(44),
                  side: BorderSide(color: colors.outlineVariant),
                  backgroundColor:
                      _projectId != null || _includeArchived || _onlyActive
                      ? colors.primaryContainer
                      : colors.surface,
                  foregroundColor: colors.onSurfaceVariant,
                ),
                icon: const Icon(LucideIcons300.funnel, size: 18),
              ),
            ],
          ),
          const SizedBox(height: 8),
          if (_busy ||
              (widget.node != null && catalog == null && _error == null))
            LinearProgressIndicator(
              semanticsLabel: _busy
                  ? context.tr('正在保存更改', 'Saving changes')
                  : context.tr('正在读取项目和会话', 'Loading projects and sessions'),
            ),
          if (_error case final error?
              when !authorizationExpired &&
                  widget.welcomeDraft == null &&
                  (catalog == null || !widget.node!.keepsHistory)) ...[
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: Semantics(
                liveRegion: true,
                child: Text(
                  context.tr(
                        '无法刷新项目和会话。',
                        'Could not refresh projects and sessions. ',
                      ) +
                      (catalog == null
                          ? ''
                          : context.tr(
                              '显示上次读取的结果。',
                              'Showing the last results. ',
                            )) +
                      workNodeErrorLabel(context, error),
                  style: TextStyle(color: colors.error),
                ),
              ),
            ),
            if (catalog == null)
              Align(
                alignment: AlignmentDirectional.centerStart,
                child: OutlinedButton(
                  onPressed: refresh,
                  child: Text(context.tr('重试', 'Retry')),
                ),
              ),
          ],
          if (catalog == null &&
              widget.welcomeDraft != null &&
              query.isEmpty) ...[
            _sectionHeading(context.tr('最近会话', 'Recent sessions'), theme),
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: Text(context.tr('暂无本地会话。', 'No local sessions yet.')),
            ),
            if (widget.node == null)
              _sectionHeading(context.tr('项目', 'Projects'), theme),
          ],
          if (catalog != null) ...[
            if (query.isNotEmpty) ...[
              _sectionHeading(context.tr('搜索结果', 'Search results'), theme),
              for (final session in sessions) sessionRow(session),
            ] else ...[
              _NavigationBranch(
                title: context.tr('最近会话', 'Recent sessions'),
                icon: LucideIcons300.history,
                expanded: _recentOpen,
                onPressed: () => setState(() => _recentOpen = !_recentOpen),
              ),
              if (_recentOpen && pinned.isNotEmpty) ...[
                _sectionHeading(context.tr('置顶', 'Pinned'), theme),
                for (final session in pinned) sessionRow(session),
              ],
              if (_recentOpen)
                for (final session in recent) sessionRow(session),
            ],
            if (sessions.isEmpty)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 12),
                child: Column(
                  children: [
                    Semantics(
                      liveRegion: true,
                      child: Text(
                        catalog.sessions.isEmpty
                            ? (projects.isEmpty
                                  ? context.tr(
                                      '节点还没有项目。请先新建项目。',
                                      'No projects on this node. Create a project to get started.',
                                    )
                                  : context.tr('暂无会话。', 'No sessions yet.'))
                            : filtered
                            ? context.tr('没有符合条件的会话。', 'No matching sessions.')
                            : context.tr('暂无未归档会话。', 'No unarchived sessions.'),
                        textAlign: TextAlign.center,
                      ),
                    ),
                    if (filtered && catalog.sessions.isNotEmpty)
                      TextButton(
                        onPressed: () {
                          _setNavigationQuery('');
                          setState(() {
                            _projectId = null;
                            _includeArchived = false;
                            _onlyActive = false;
                          });
                        },
                        child: Text(context.tr('清除筛选', 'Clear filters')),
                      ),
                  ],
                ),
              ),
          ],
          if (query.isEmpty && widget.node != null) ...[
            if (catalog != null) const Divider(),
            if (widget.welcomeDraft != null)
              _sectionHeading(context.tr('项目', 'Projects'), theme),
            Row(
              children: [
                Expanded(
                  child: _NavigationBranch(
                    title: widget.node!.origin.authority,
                    icon: workNodeIcon,
                    indicator: WorkNodeConnectionIndicator(
                      _connectionStatus.value,
                    ),
                    expanded: _nodeOpen,
                    onPressed: () => setState(() => _nodeOpen = !_nodeOpen),
                  ),
                ),
                IconButton(
                  tooltip: context.tr('刷新会话', 'Refresh sessions'),
                  onPressed: _busy ? null : refresh,
                  icon: const Icon(LucideIcons300.refreshCw, size: 16),
                ),
                IconButton(
                  tooltip: context.tr('新建项目', 'New project'),
                  onPressed: _busy || catalog == null
                      ? null
                      : () {
                          closeDrawer?.call();
                          _createProject();
                        },
                  icon: const Icon(LucideIcons300.folderPlus, size: 18),
                ),
              ],
            ),
            if (_connectionStatus.value ==
                    WorkNodeConnectionStatus.disconnected &&
                (authorizationExpired ||
                    (_error != null &&
                        (widget.welcomeDraft != null ||
                            widget.node!.keepsHistory))))
              WorkOfflineNotice(
                label: authorizationExpired
                    ? context.tr('登录已失效', 'Sign-in expired')
                    : context.tr('节点离线', 'Node offline'),
                actionLabel: authorizationExpired
                    ? context.tr('重新登录', 'Sign in again')
                    : context.tr('重连', 'Reconnect'),
                onPressed: authorizationExpired
                    ? () {
                        closeDrawer?.call();
                        (widget.reauthorize ?? _showConnections)();
                      }
                    : refresh,
              ),
            if (_nodeOpen && catalog != null) ...[
              for (final project in projects.where(
                (item) => _projectId == null || item.id == _projectId,
              )) ...[
                Padding(
                  padding: const EdgeInsetsDirectional.only(start: 12),
                  child: Row(
                    children: [
                      Expanded(
                        child: _NavigationBranch(
                          key: ValueKey('project-${project.id}'),
                          title: project.name,
                          tooltip: project.path,
                          icon: _openProjects.contains(project.id)
                              ? LucideIcons300.folderOpen
                              : LucideIcons300.folder,
                          expanded: _openProjects.contains(project.id),
                          onPressed: () => setState(() {
                            if (!_openProjects.remove(project.id)) {
                              _openProjects.add(project.id);
                            }
                          }),
                        ),
                      ),
                      IconButton(
                        tooltip: context.tr(
                          '在 ${project.name} 中新建会话',
                          'New session in ${project.name}',
                        ),
                        onPressed: _busy
                            ? null
                            : () {
                                closeDrawer?.call();
                                _newSession(inProject: project.id);
                              },
                        icon: const Icon(LucideIcons300.plus, size: 17),
                      ),
                    ],
                  ),
                ),
                if (_openProjects.contains(project.id))
                  ..._directoryRows(
                    byProject[project.id] ?? const [],
                    sessionRow,
                  ),
              ],
              if (byProject[null] case final unassigned?) ...[
                Padding(
                  padding: const EdgeInsetsDirectional.only(start: 12),
                  child: _NavigationBranch(
                    title: context.tr('未归属目录', 'Unassigned'),
                    icon: LucideIcons300.folder,
                    expanded: _unassignedOpen,
                    onPressed: () =>
                        setState(() => _unassignedOpen = !_unassignedOpen),
                  ),
                ),
                if (_unassignedOpen) ..._directoryRows(unassigned, sessionRow),
              ],
            ],
          ],
        ],
      ),
    );
  }

  Iterable<Widget> _directoryRows(
    List<SessionSummary> sessions,
    Widget Function(SessionSummary, {bool inDirectory}) sessionRow,
  ) sync* {
    if (sessions.isEmpty) {
      yield Padding(
        padding: const EdgeInsetsDirectional.fromSTEB(36, 4, 8, 8),
        child: Text(context.tr('此目录暂无会话。', 'No sessions in this folder.')),
      );
    }
    for (final session in sessions) {
      yield Padding(
        padding: const EdgeInsetsDirectional.only(start: 16),
        child: sessionRow(session, inDirectory: true),
      );
    }
  }

  Widget _searchField(ColorScheme colors, TextEditingController controller) {
    final border = OutlineInputBorder(
      borderRadius: BorderRadius.circular(9),
      borderSide: BorderSide(color: colors.outlineVariant),
    );
    return Semantics(
      label: context.tr('搜索会话', 'Search sessions'),
      child: TextField(
        controller: controller,
        contextMenuBuilder: workEditableMenu,
        onChanged: _setNavigationQuery,
        decoration: InputDecoration(
          hintText: context.tr('搜索会话', 'Search sessions'),
          border: border,
          enabledBorder: border,
          focusedBorder: border.copyWith(
            borderSide: BorderSide(color: colors.onSurfaceVariant),
          ),
          prefixIcon: const Icon(LucideIcons300.search, size: 16),
          suffixIcon: controller.text.isEmpty
              ? null
              : IconButton(
                  tooltip: context.tr('清除搜索', 'Clear search'),
                  onPressed: () => _setNavigationQuery(''),
                  icon: const Icon(LucideIcons300.x),
                ),
        ),
      ),
    );
  }

  Widget _sessionTile(
    SessionSummary session,
    String? projectName,
    ThemeData theme,
    DateTime now, {
    required String keyPrefix,
    bool compact = false,
    bool inDirectory = false,
    VoidCallback? closeDrawer,
  }) {
    final subject = projectName == null
        ? session.title
        : '$projectName · ${session.title}';
    final indicators = _sessionIndicators(session, compact: compact);
    final details = [
      if (compact && !inDirectory) ?projectName,
      if (!compact && !inDirectory && _projectId == null) ?projectName,
      if (!compact) ?_previews[session.id],
    ];
    final colors = theme.colorScheme;
    final supportingStyle = theme.textTheme.bodySmall?.copyWith(
      color: colors.onSurfaceVariant,
    );
    final selected = session.id == _lastSessionId;
    final time = compact ? null : _updatedLabel(session.updatedAt, now);
    final menu = _busy
        ? null
        : () {
            closeDrawer?.call();
            _sessionActions(session);
          };
    return Column(
      children: [
        Material(
          color: selected ? colors.surfaceContainerHighest : colors.surface,
          borderRadius: compact ? workControlRadius : null,
          child: Row(
            children: [
              IconButton(
                onPressed: menu,
                tooltip: context.tr(
                  '$subject：会话操作',
                  'Session actions for $subject',
                ),
                style: IconButton.styleFrom(
                  minimumSize: const Size.square(44),
                  padding: EdgeInsets.zero,
                ),
                icon: Semantics(
                  container: session.pinned,
                  label: session.pinned ? context.tr('已置顶', 'Pinned') : null,
                  child: Ink(
                    width: 26,
                    height: 26,
                    decoration: BoxDecoration(
                      color: session.pinned
                          ? colors.primaryContainer
                          : compact
                          ? Colors.transparent
                          : colors.surfaceContainer,
                      borderRadius: BorderRadius.circular(8),
                    ),
                    child: Icon(
                      session.pinned
                          ? LucideIcons300.pin
                          : LucideIcons300.messageCircle,
                      size: 14,
                      color: session.pinned
                          ? colors.primary
                          : colors.onSurfaceVariant,
                    ),
                  ),
                ),
              ),
              Expanded(
                child: Semantics(
                  selected: selected,
                  button: true,
                  child: InkWell(
                    key: ValueKey(
                      keyPrefix == 'recent'
                          ? session.id
                          : '$keyPrefix-${session.id}',
                    ),
                    onTap: () {
                      closeDrawer?.call();
                      _openConversation(session);
                    },
                    onLongPress: menu,
                    onSecondaryTap: menu,
                    child: Padding(
                      padding: EdgeInsetsDirectional.fromSTEB(
                        2,
                        compact ? 4 : 10,
                        4,
                        compact ? 4 : 10,
                      ),
                      child: ConstrainedBox(
                        constraints: const BoxConstraints(minHeight: 40),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          mainAxisAlignment: MainAxisAlignment.center,
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            LayoutBuilder(
                              builder: (context, constraints) => Row(
                                crossAxisAlignment: compact
                                    ? CrossAxisAlignment.center
                                    : CrossAxisAlignment.start,
                                children: [
                                  Expanded(
                                    child: Text(
                                      session.title,
                                      maxLines: 2,
                                      overflow: TextOverflow.ellipsis,
                                      style: theme.textTheme.titleSmall
                                          ?.copyWith(
                                            fontSize: 15,
                                            fontWeight: compact && !selected
                                                ? FontWeight.w500
                                                : FontWeight.w700,
                                          ),
                                    ),
                                  ),
                                  if (compact && indicators.isNotEmpty) ...[
                                    const SizedBox(width: 6),
                                    ...indicators,
                                  ],
                                  if (time != null) ...[
                                    const SizedBox(width: 6),
                                    ConstrainedBox(
                                      constraints: BoxConstraints(
                                        maxWidth: constraints.maxWidth * 0.38,
                                      ),
                                      child: Text(
                                        time,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: supportingStyle,
                                        textAlign: TextAlign.end,
                                      ),
                                    ),
                                  ],
                                ],
                              ),
                            ),
                            if ((!compact && indicators.isNotEmpty) ||
                                details.isNotEmpty)
                              Row(
                                children: [
                                  if (!compact) ...indicators,
                                  if (!compact &&
                                      indicators.isNotEmpty &&
                                      details.isNotEmpty)
                                    const SizedBox(width: 4),
                                  if (details.isNotEmpty)
                                    Expanded(
                                      child: Text(
                                        details.join(' · '),
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: supportingStyle,
                                      ),
                                    ),
                                ],
                              ),
                          ],
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
        if (!compact) const Divider(),
      ],
    );
  }

  String? _updatedLabel(int timestamp, DateTime now) {
    if (timestamp <= 0 || timestamp > 8640000000000000) return null;
    final date = DateTime.fromMillisecondsSinceEpoch(timestamp);
    final day = DateTime.utc(date.year, date.month, date.day);
    final today = DateTime.utc(now.year, now.month, now.day);
    return switch (today.difference(day).inDays) {
      0 => MaterialLocalizations.of(context).formatTimeOfDay(
        TimeOfDay.fromDateTime(date),
        alwaysUse24HourFormat: true,
      ),
      1 => context.tr('昨天', 'Yesterday'),
      >= 2 && <= 6 => context.tr(
        const ['周一', '周二', '周三', '周四', '周五', '周六', '周日'][date.weekday - 1],
        const ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'][date.weekday -
            1],
      ),
      _ when date.year == now.year => '${date.month}/${date.day}',
      _ => MaterialLocalizations.of(context).formatCompactDate(date),
    };
  }

  Future<void> _sessionActions(SessionSummary session) async {
    final action = await showWorkPanel<String>(
      context,
      title: '会话操作',
      englishTitle: 'Session actions',
      builder: (context) => Column(
        children: [
          WorkPanelAction(
            icon: LucideIcons300.squarePen,
            label: context.tr('重命名', 'Rename'),
            onPressed: () => Navigator.pop(context, 'rename'),
          ),
          WorkPanelAction(
            icon: LucideIcons300.copy,
            label: context.tr('克隆会话', 'Clone session'),
            description: _uncertainBranches.contains(session.id)
                ? context.tr(
                    '上次创建结果未知，请核对会话列表',
                    'The last creation attempt could not be confirmed. Check the session list.',
                  )
                : null,
            onPressed: _uncertainBranches.contains(session.id)
                ? null
                : () => Navigator.pop(context, 'clone'),
          ),
          WorkPanelAction(
            icon: session.pinned ? LucideIcons300.pinOff : LucideIcons300.pin,
            label: session.pinned
                ? context.tr('取消置顶', 'Unpin')
                : context.tr('置顶', 'Pin'),
            onPressed: () => Navigator.pop(context, 'pin'),
          ),
          WorkPanelAction(
            icon: session.archived
                ? LucideIcons300.archiveRestore
                : LucideIcons300.archive,
            label: session.archived
                ? context.tr('恢复会话', 'Unarchive session')
                : context.tr('归档', 'Archive'),
            onPressed: () => Navigator.pop(context, 'archive'),
          ),
        ],
      ),
    );
    if (!mounted || action == null || _busy) return;
    switch (action) {
      case 'rename':
        await _rename(session);
      case 'clone':
        await _branchSession(session);
      case 'pin':
        await _mutate(
          () => widget.node!.setSessionPreferences(
            session.id,
            pinned: !session.pinned,
          ),
        );
      case 'archive':
        await _mutate(
          () => widget.node!.setSessionPreferences(
            session.id,
            archived: !session.archived,
          ),
        );
    }
  }
}

int _compareSessions(SessionSummary a, SessionSummary b) {
  if (a.pinned != b.pinned) return a.pinned ? -1 : 1;
  if (!a.pinned) {
    final priority = catalogSessionPriority(a)
        .compareTo(catalogSessionPriority(b));
    if (priority != 0) return priority;
  }
  return b.updatedAt.compareTo(a.updatedAt);
}

bool _matchesSession(
  SessionSummary session,
  String? projectName,
  String query,
) =>
    query.isEmpty ||
    session.title.toLowerCase().contains(query) ||
    projectName?.toLowerCase().contains(query) == true;

Widget _sectionHeading(String title, ThemeData theme) => Padding(
  padding: const EdgeInsetsDirectional.fromSTEB(2, 16, 0, 6),
  child: Semantics(
    header: true,
    child: Text(
      title,
      style: theme.textTheme.labelLarge?.copyWith(
        color: theme.colorScheme.onSurfaceVariant,
        fontWeight: FontWeight.w700,
      ),
    ),
  ),
);

class _NavigationBranch extends StatelessWidget {
  const _NavigationBranch({
    super.key,
    required this.title,
    required this.icon,
    required this.expanded,
    required this.onPressed,
    this.tooltip,
    this.indicator,
  });

  final String title;
  final IconData icon;
  final Widget? indicator;
  final bool expanded;
  final VoidCallback onPressed;
  final String? tooltip;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final row = Semantics(
      expanded: expanded,
      child: TextButton(
        onPressed: onPressed,
        style: TextButton.styleFrom(
          minimumSize: const Size(44, 48),
          padding: const EdgeInsets.symmetric(horizontal: 6),
          foregroundColor: colors.onSurface,
        ),
        child: Row(
          spacing: 8,
          children: [
            Icon(
              expanded
                  ? LucideIcons300.chevronDown
                  : LucideIcons300.chevronRight,
              size: 14,
              color: colors.onSurfaceVariant,
            ),
            Icon(icon, size: 16, color: colors.onSurfaceVariant),
            Expanded(
              child: Text(title, maxLines: 1, overflow: TextOverflow.ellipsis),
            ),
            ?indicator,
          ],
        ),
      ),
    );
    return tooltip == null ? row : Tooltip(message: tooltip!, child: row);
  }
}

class _ConversationReveal extends StatefulWidget {
  const _ConversationReveal({super.key, required this.child});

  final Widget child;

  @override
  State<_ConversationReveal> createState() => _ConversationRevealState();
}

class _ConversationRevealState extends State<_ConversationReveal>
    with SingleTickerProviderStateMixin {
  late final _controller = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 190),
  );
  late final _curve = CurvedAnimation(
    parent: _controller,
    curve: Curves.easeOutCubic,
  );
  late final _slide = Tween(
    begin: const Offset(0.035, 0),
    end: Offset.zero,
  ).animate(_curve);
  bool _started = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_started) return;
    _started = true;
    if (MediaQuery.of(context).disableAnimations) {
      _controller.value = 1;
    } else {
      _controller.forward();
    }
  }

  @override
  void dispose() {
    _curve.dispose();
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => FadeTransition(
    opacity: _curve,
    child: SlideTransition(position: _slide, child: widget.child),
  );
}

class _NameDialog extends StatefulWidget {
  const _NameDialog({
    required this.heading,
    required this.label,
    this.initialValue = '',
  });
  final String heading;
  final String label;
  final String initialValue;

  @override
  State<_NameDialog> createState() => _NameDialogState();
}

class _NameDialogState extends State<_NameDialog> {
  late final _controller = TextEditingController(text: widget.initialValue);

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  void _submit() {
    final title = _controller.text.trim();
    if (title.isNotEmpty) Navigator.pop(context, title);
  }

  @override
  Widget build(BuildContext context) => WorkDialog(
    title: widget.heading,
    content: TextField(
      controller: _controller,
      contextMenuBuilder: workEditableMenu,
      autofocus: true,
      maxLength: 120,
      onSubmitted: (_) => _submit(),
      decoration: InputDecoration(labelText: widget.label),
    ),
    actions: [
      TextButton(
        onPressed: () => Navigator.pop(context),
        child: Text(context.tr('取消', 'Cancel')),
      ),
      FilledButton(onPressed: _submit, child: Text(context.tr('保存', 'Save'))),
    ],
  );
}
