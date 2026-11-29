import 'dart:async';

// Keep the framework Material theme shared with the Markdown renderer.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import 'conversation/conversation.dart';
import 'conversation/question_history.dart' show QuestionHistoryForkCancelled;
import 'conversation/read_aloud.dart';
import 'node/work_node.dart';
import 'project_browser.dart';
import 'session_status.dart';
import 'work_controls.dart';
import 'work_theme.dart';

class WorkspaceScreen extends StatefulWidget {
  const WorkspaceScreen({
    super.key,
    required this.node,
    required this.disconnect,
    required this.authorizationLost,
    this.showUpdates,
  });

  final WorkNode node;
  final VoidCallback disconnect;
  final VoidCallback authorizationLost;
  final VoidCallback? showUpdates;

  @override
  State<WorkspaceScreen> createState() => _WorkspaceScreenState();
}

class _WorkspaceScreenState extends State<WorkspaceScreen>
    with WidgetsBindingObserver {
  final _submissions = <String, SessionSubmission>{};
  final _uncertainBranches = <String>{};
  final _search = TextEditingController();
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
  String? _error;
  Timer? _refreshTimer;
  Future<void>? _loading;
  bool _includeArchived = false;
  bool _onlyActive = false;
  bool _busy = false;
  int _catalogRevision = 0;

  @override
  void initState() {
    super.initState();
    final lifecycle = WidgetsBinding.instance.lifecycleState;
    _foreground = lifecycle == null || lifecycle == AppLifecycleState.resumed;
    WidgetsBinding.instance.addObserver(this);
    unawaited(_refresh());
    if (_foreground) _startRefreshTimer();
  }

  void _startRefreshTimer() {
    _refreshTimer?.cancel();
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
    _refreshTimer?.cancel();
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  Future<void> _refresh({bool manual = false}) async {
    if (_busy) return;
    final active = _loading;
    if (active != null) {
      if (!manual) return active;
      await active;
      if (!mounted || _busy) return;
      final queued = _loading;
      if (queued != null) return queued;
    }
    if (_catalog == null && _error != null) {
      setState(() => _error = null);
    }
    final revision = _catalogRevision;
    final pending = _loadCatalog(revision);
    _loading = pending;
    try {
      await pending;
    } finally {
      if (identical(_loading, pending)) _loading = null;
    }
  }

  Future<void> _loadCatalog(int revision) async {
    final foregroundRevision = _foregroundRevision;
    try {
      final catalog = await widget.node.catalog();
      if (!mounted || revision != _catalogRevision) return;
      setState(() {
        _catalog = catalog;
        _error = null;
        if (!catalog.projects.any((project) => project.id == _projectId)) {
          _projectId = null;
        }
      });
      if (_foreground && foregroundRevision == _foregroundRevision) {
        _notifySettlements(catalog.sessions);
      }
    } on NodeException catch (error) {
      if (!mounted || revision != _catalogRevision) return;
      _notificationBaseline = null;
      if (error.authorizationLost) {
        widget.authorizationLost();
      } else {
        setState(() {
          final detail = _catalog == null ? '' : '显示上次读取的结果。';
          _error = '无法刷新项目和会话。$detail${error.message}';
        });
      }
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
            '${failed ? '会话执行失败' : '会话已完成'} · ${session.title}',
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
          ),
          duration: Duration(seconds: failed ? 12 : 6),
          persist: false,
          showCloseIcon: true,
          action: SnackBarAction(
            label: '打开会话',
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

  Future<void> _createProject() async {
    final name = await showDialog<String>(
      context: context,
      builder: (context) => const _NameDialog(heading: '新建项目', label: '项目名称'),
    );
    if (!mounted || name == null) return;
    await _mutate(() async {
      final project = await widget.node.createProject(name);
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
      });
    });
  }

  Future<void> _newSession() async {
    final projects = _catalog?.projects ?? const <WorkProject>[];
    if (_busy || projects.isEmpty) return;
    final projectId = _projectId ?? await _chooseProject(projects);
    if (!mounted || projectId == null || _busy) return;
    await _mutate(() async {
      final id = await widget.node.createSession(projectId);
      final summary = await widget.node.getSession(id);
      if (mounted) _openConversation(summary);
    });
  }

  Future<String?> _chooseProject(List<WorkProject> projects) =>
      showWorkPanel<String>(
        context,
        title: '选择会话所属项目',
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
                  label: '全部项目',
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
                  label: '只看进行中',
                  description: '运行中或等待回答的会话',
                  selected: _onlyActive,
                  onPressed: () => pick(_projectId, active: !_onlyActive),
                ),
                WorkPanelAction(
                  icon: LucideIcons300.archive,
                  label: '包含归档',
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

  String? _sessionLabel(SessionSummary session) {
    final liveStatus = session.id == _selected?.id ? _liveSessionStatus : null;
    return sessionIssue(session, liveStatus: liveStatus)?.label ??
        sessionStatusLabel(liveStatus ?? catalogSessionStatus(session));
  }

  void _sessionStatusChanged(String id, String? status) {
    if (!mounted || _selected?.id != id || _liveSessionStatus == status) return;
    setState(() => _liveSessionStatus = status);
  }

  Future<void> _workspaceActions() async {
    final action = await showWorkPanel<String>(
      context,
      title: '工作台设置',
      builder: (context) => Column(
        children: [
          WorkPanelAction(
            icon: LucideIcons300.folderPlus,
            label: '新建项目',
            onPressed: _catalog == null || _busy
                ? null
                : () => Navigator.pop(context, 'project'),
          ),
          WorkPanelAction(
            icon: LucideIcons300.refreshCw,
            label: '刷新会话',
            onPressed: _busy ? null : () => Navigator.pop(context, 'refresh'),
          ),
          WorkPanelAction(
            icon: LucideIcons300.monitor,
            label: '节点连接',
            onPressed: () => Navigator.pop(context, 'node'),
          ),
          WorkPanelAction(
            icon: LucideIcons300.volume2,
            label: '回复朗读',
            onPressed: () => Navigator.pop(context, 'speech'),
          ),
          if (widget.showUpdates != null)
            WorkPanelAction(
              icon: LucideIcons300.download,
              label: '应用更新',
              onPressed: () => Navigator.pop(context, 'updates'),
            ),
        ],
      ),
    );
    if (!mounted) return;
    switch (action) {
      case 'project':
        await _createProject();
      case 'refresh':
        await _refresh(manual: true);
      case 'node':
        await _nodeDetails();
      case 'speech':
        await showReplyReadingSettings(context);
      case 'updates':
        widget.showUpdates?.call();
    }
  }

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
      _snack(error.outcomeUnknown ? '操作结果未知。请核对最新的会话列表。' : error.message);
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
        heading: '重命名会话',
        label: '会话名称',
        initialValue: session.title,
      ),
    );
    if (!mounted || title == null || title == session.title) return;
    await _mutate(() => widget.node.renameSession(session.id, title));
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
      _snack('上次创建结果未知。请核对会话列表，本次连接内无法从此会话再次创建。');
      return false;
    }
    final selection = _selected?.id;
    final workspaceRoute = ModalRoute.of(context);
    final heading = entryId == null ? '克隆会话' : '从此提问创建分支';
    final title = await showDialog<String>(
      context: context,
      builder: (context) => _NameDialog(heading: heading, label: '新会话名称'),
    );
    if (!mounted || title == null || _busy || _selected?.id != selection) {
      return false;
    }

    String? destination;
    var opened = false;
    await _mutate(() async {
      try {
        final id = entryId == null
            ? await widget.node.cloneSession(source.id, title: title)
            : await widget.node.forkSession(
                source.id,
                entryId: entryId,
                title: title,
              );
        if (!mounted) return;
        if (_catalog?.sessions.any((session) => session.id == id) == true) {
          throw const NodeException('节点返回了已有会话的 ID。', outcomeUnknown: true);
        }
        destination = id;
        final summary = await widget.node.getSession(id);
        if (!mounted) return;
        if (source.projectId != null && summary.projectId != source.projectId) {
          throw const NodeException('新会话的项目与来源会话不一致。');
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
          _snack('已创建会话「${summary.title}」。');
        }
      } on NodeException catch (error) {
        if (!mounted) return;
        if (destination == null && error.outcomeUnknown) {
          _uncertainBranches.add(source.id);
          _snack('创建结果未知。请核对会话列表，避免重复创建。');
        } else if (destination != null) {
          _snack('节点已创建会话 $destination。无法读取会话，请在列表中查找。');
        } else if (!error.authorizationLost) {
          _snack(error.message);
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
      description: [
        ?projectName,
        ?_sessionLabel(session),
        if (_submissions[session.id]?.hasDraft == true) '有草稿',
        if (session.archived) '已归档',
      ].join(' · '),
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

  Widget _sessionDrawer() {
    final projectNames = _projectNames;
    return _SessionDrawer(
      sessions: _switcherSessions(),
      projectNames: projectNames,
      sessionAction: (session, closeDrawer) =>
          _switcherAction(session, projectNames[session.projectId], () {
            closeDrawer();
            _openConversation(session);
          }, keyPrefix: 'drawer-session'),
      emptyMessage: _error ?? (_catalog == null ? '正在读取项目和会话…' : '暂无会话。'),
      onAllSessions: _selected == null ? null : _closeConversation,
      onSettings: _workspaceActions,
      onNewSession: _busy || _catalog?.projects.isNotEmpty != true
          ? null
          : _newSession,
    );
  }

  Future<void> _showSessionSwitcher() async {
    final sessions = _switcherSessions();
    final projectNames = _projectNames;
    var query = '';
    final picked = await showWorkPanel<SessionSummary>(
      context,
      title: '切换会话',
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
                  decoration: const InputDecoration(
                    labelText: '搜索会话',
                    prefixIcon: Icon(LucideIcons300.search, size: 16),
                  ),
                ),
                const SizedBox(height: 8),
              ],
              if (matches.isEmpty)
                Padding(
                  padding: const EdgeInsets.all(12),
                  child: Semantics(
                    liveRegion: true,
                    child: Text(sessions.isEmpty ? '暂无可切换的会话。' : '没有符合条件的会话。'),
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
    builder: (context) => Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.all(10),
          child: SelectableText(
            '${widget.node.origin}',
            contextMenuBuilder: workEditableMenu,
          ),
        ),
        const Divider(),
        WorkPanelAction(
          icon: LucideIcons300.scanLine,
          label: '断开连接',
          onPressed: () {
            Navigator.pop(context);
            widget.disconnect();
          },
        ),
      ],
    ),
  );

  @override
  Widget build(BuildContext context) {
    final selected = _selected;
    if (selected != null) {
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
            node: widget.node,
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
            forkFromQuestion: (entryId) => _forkFromQuestion(current, entryId),
            drawer: _sessionDrawer(),
            sessionStatusChanged: (status) =>
                _sessionStatusChanged(selected.id, status),
            authorizationLost: widget.authorizationLost,
            openProject: current.projectId == null
                ? null
                : () => showProjectBrowser(
                    context,
                    widget.node,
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
                  widget.node,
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

    final catalog = _catalog;
    final projects = catalog?.projects ?? const <WorkProject>[];
    final projectNames = _projectNames;
    final query = _search.text.trim().toLowerCase();
    final filtered =
        query.isNotEmpty ||
        _projectId != null ||
        _includeArchived ||
        _onlyActive;
    final sessions = (catalog?.sessions ?? const <SessionSummary>[]).where((
      session,
    ) {
      return (_includeArchived || !session.archived) &&
          (!_onlyActive ||
              activeSessionStatusLabel(catalogSessionStatus(session)) !=
                  null) &&
          (_projectId == null || session.projectId == _projectId) &&
          _matchesSession(session, projectNames[session.projectId], query);
    }).toList()..sort(_compareSessions);
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final pinned = sessions.where((session) => session.pinned);
    final recent = sessions.where((session) => !session.pinned);
    final now = DateTime.now();
    final content = <Widget>[
      Row(
        mainAxisAlignment: MainAxisAlignment.spaceBetween,
        children: [
          Flexible(
            child: Semantics(
              header: true,
              child: Text(
                '会话',
                style: theme.textTheme.headlineSmall?.copyWith(
                  fontSize: 26,
                  fontWeight: FontWeight.w700,
                ),
              ),
            ),
          ),
          Flexible(
            flex: 2,
            child: FilledButton.icon(
              onPressed: _busy || projects.isEmpty ? null : _newSession,
              style: FilledButton.styleFrom(
                textStyle: theme.textTheme.labelLarge?.copyWith(
                  fontWeight: FontWeight.w700,
                ),
              ),
              icon: const Icon(LucideIcons300.plus, size: 16),
              label: const Text('新建会话'),
            ),
          ),
        ],
      ),
      const SizedBox(height: 14),
      Row(
        children: [
          Expanded(child: _searchField(colors)),
          const SizedBox(width: 8),
          IconButton.outlined(
            key: const ValueKey('project-filter'),
            tooltip: [
              '筛选会话',
              ?projectNames[_projectId],
              if (_onlyActive) '只看进行中',
              if (_includeArchived) '包含归档',
            ].join(' · '),
            onPressed: catalog == null ? null : () => _showFilters(projects),
            style: IconButton.styleFrom(
              minimumSize: const Size.square(44),
              side: BorderSide(color: colors.outlineVariant),
              shape: RoundedRectangleBorder(
                borderRadius: BorderRadius.circular(9),
              ),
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
      const SizedBox(height: 10),
      if (_busy || (catalog == null && _error == null))
        LinearProgressIndicator(semanticsLabel: _busy ? '正在保存更改' : '正在读取项目和会话'),
      if (_error case final error?) ...[
        Padding(
          padding: const EdgeInsets.symmetric(vertical: 8),
          child: Semantics(
            liveRegion: true,
            child: Text(error, style: TextStyle(color: colors.error)),
          ),
        ),
        if (catalog == null)
          Align(
            alignment: AlignmentDirectional.centerStart,
            child: OutlinedButton(
              onPressed: () => _refresh(manual: true),
              child: const Text('重试'),
            ),
          ),
      ],
      if (catalog != null && sessions.isEmpty)
        Padding(
          padding: const EdgeInsets.symmetric(vertical: 24),
          child: Column(
            children: [
              Semantics(
                liveRegion: true,
                child: Text(
                  catalog.sessions.isEmpty
                      ? (projects.isEmpty ? '节点还没有项目。请先新建项目。' : '暂无会话。')
                      : filtered
                      ? '没有符合条件的会话。'
                      : '暂无未归档会话。',
                  textAlign: TextAlign.center,
                  style: theme.textTheme.bodyLarge,
                ),
              ),
              if (filtered && catalog.sessions.isNotEmpty)
                TextButton(
                  onPressed: () => setState(() {
                    _search.clear();
                    _projectId = null;
                    _includeArchived = false;
                    _onlyActive = false;
                  }),
                  child: const Text('清除筛选'),
                ),
            ],
          ),
        ),
      if (pinned.isNotEmpty) ...[
        _sectionHeading('置顶', theme),
        for (final session in pinned)
          _sessionTile(session, projectNames[session.projectId], theme, now),
      ],
      if (recent.isNotEmpty) ...[
        _sectionHeading(query.isEmpty ? '最近' : '搜索结果', theme),
        for (final session in recent)
          _sessionTile(session, projectNames[session.projectId], theme, now),
      ],
    ];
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
                                tooltip: '打开会话侧栏',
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
                            IconButton(
                              tooltip: '工作台设置',
                              color: colors.onSurfaceVariant,
                              onPressed: _workspaceActions,
                              icon: const Icon(
                                LucideIcons300.slidersHorizontal,
                              ),
                            ),
                          ],
                        ),
                      ),
                      const Divider(),
                      Expanded(
                        child: RefreshIndicator(
                          onRefresh: () => _refresh(manual: true),
                          child: ListView(
                            physics: const AlwaysScrollableScrollPhysics(),
                            padding: const EdgeInsets.fromLTRB(18, 20, 18, 28),
                            children: content,
                          ),
                        ),
                      ),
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

  Widget _searchField(ColorScheme colors) {
    final border = OutlineInputBorder(
      borderRadius: BorderRadius.circular(9),
      borderSide: BorderSide(color: colors.outlineVariant),
    );
    return Semantics(
      label: '搜索会话',
      child: TextField(
        controller: _search,
        contextMenuBuilder: workEditableMenu,
        onChanged: (_) => setState(() {}),
        decoration: InputDecoration(
          hintText: '搜索会话',
          border: border,
          enabledBorder: border,
          focusedBorder: border.copyWith(
            borderSide: BorderSide(color: colors.onSurfaceVariant),
          ),
          prefixIcon: const Icon(LucideIcons300.search, size: 16),
          suffixIcon: _search.text.isEmpty
              ? null
              : IconButton(
                  tooltip: '清除搜索',
                  onPressed: () => setState(_search.clear),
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
    DateTime now,
  ) {
    final subject = projectName == null
        ? session.title
        : '$projectName · ${session.title}';
    final details = [
      ?_sessionLabel(session),
      if (_submissions[session.id]?.hasDraft == true) '有草稿',
      if (session.archived) '已归档',
      if (_projectId == null && projectName != null) projectName,
      ?_previews[session.id],
    ];
    final colors = theme.colorScheme;
    final supportingStyle = theme.textTheme.bodySmall?.copyWith(
      color: colors.onSurfaceVariant,
    );
    final selected = session.id == _lastSessionId;
    final time = _updatedLabel(session.updatedAt, now);
    final menu = _busy ? null : () => _sessionActions(session);
    return Column(
      children: [
        Material(
          color: selected ? colors.surfaceContainerHighest : colors.surface,
          child: Row(
            children: [
              IconButton(
                onPressed: menu,
                tooltip: '$subject：会话操作',
                style: IconButton.styleFrom(
                  minimumSize: const Size.square(44),
                  padding: EdgeInsets.zero,
                ),
                icon: Semantics(
                  container: session.pinned,
                  label: session.pinned ? '已置顶' : null,
                  child: Ink(
                    width: 34,
                    height: 34,
                    decoration: BoxDecoration(
                      color: session.pinned
                          ? colors.primaryContainer
                          : colors.surfaceContainer,
                      borderRadius: BorderRadius.circular(10),
                    ),
                    child: Icon(
                      session.pinned
                          ? LucideIcons300.pin
                          : LucideIcons300.messageCircle,
                      size: 17,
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
                    key: ValueKey(session.id),
                    onTap: () => _openConversation(session),
                    onLongPress: menu,
                    onSecondaryTap: menu,
                    child: Padding(
                      padding: const EdgeInsetsDirectional.fromSTEB(
                        2,
                        10,
                        4,
                        10,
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
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  Expanded(
                                    child: Text(
                                      session.title,
                                      maxLines: 2,
                                      overflow: TextOverflow.ellipsis,
                                      style: theme.textTheme.titleSmall
                                          ?.copyWith(
                                            fontSize: 15,
                                            fontWeight: FontWeight.w700,
                                          ),
                                    ),
                                  ),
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
                            if (details.isNotEmpty) ...[
                              const SizedBox(height: 2),
                              Text(
                                details.join(' · '),
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: supportingStyle,
                              ),
                            ],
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
        const Divider(),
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
      1 => '昨天',
      >= 2 && <= 6 => const [
        '周一',
        '周二',
        '周三',
        '周四',
        '周五',
        '周六',
        '周日',
      ][date.weekday - 1],
      _ when date.year == now.year => '${date.month}/${date.day}',
      _ => MaterialLocalizations.of(context).formatCompactDate(date),
    };
  }

  Future<void> _sessionActions(SessionSummary session) async {
    final action = await showWorkPanel<String>(
      context,
      title: '会话操作',
      builder: (context) => Column(
        children: [
          WorkPanelAction(
            icon: LucideIcons300.squarePen,
            label: '重命名',
            onPressed: () => Navigator.pop(context, 'rename'),
          ),
          WorkPanelAction(
            icon: LucideIcons300.copy,
            label: '克隆会话',
            description: _uncertainBranches.contains(session.id)
                ? '上次创建结果未知，请核对会话列表'
                : null,
            onPressed: _uncertainBranches.contains(session.id)
                ? null
                : () => Navigator.pop(context, 'clone'),
          ),
          WorkPanelAction(
            icon: session.pinned ? LucideIcons300.pinOff : LucideIcons300.pin,
            label: session.pinned ? '取消置顶' : '置顶',
            onPressed: () => Navigator.pop(context, 'pin'),
          ),
          WorkPanelAction(
            icon: session.archived
                ? LucideIcons300.archiveRestore
                : LucideIcons300.archive,
            label: session.archived ? '恢复会话' : '归档',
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
          () => widget.node.setSessionPreferences(
            session.id,
            pinned: !session.pinned,
          ),
        );
      case 'archive':
        await _mutate(
          () => widget.node.setSessionPreferences(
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

class _SessionDrawer extends StatefulWidget {
  const _SessionDrawer({
    required this.sessions,
    required this.projectNames,
    required this.sessionAction,
    required this.emptyMessage,
    required this.onAllSessions,
    required this.onSettings,
    required this.onNewSession,
  });

  final List<SessionSummary> sessions;
  final Map<String, String> projectNames;
  final Widget Function(SessionSummary, VoidCallback) sessionAction;
  final String emptyMessage;
  final VoidCallback? onAllSessions;
  final VoidCallback onSettings;
  final VoidCallback? onNewSession;

  @override
  State<_SessionDrawer> createState() => _SessionDrawerState();
}

class _SessionDrawerState extends State<_SessionDrawer> {
  String _query = '';

  void _close() {
    FocusScope.of(context).unfocus();
    Scaffold.of(context).closeDrawer();
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final keyboard = MediaQuery.viewInsetsOf(context).bottom;
    final matches = widget.sessions.where(
      (session) => _matchesSession(
        session,
        widget.projectNames[session.projectId],
        _query,
      ),
    );
    final pinned = matches.where((session) => session.pinned);
    final recent = matches.where((session) => !session.pinned);
    return Drawer(
      width: 304,
      semanticLabel: '会话侧栏',
      backgroundColor: colors.surface,
      child: SafeArea(
        child: Padding(
          padding: EdgeInsets.only(bottom: keyboard),
          child: Column(
            children: [
              Expanded(
                child: ListView(
                  keyboardDismissBehavior:
                      ScrollViewKeyboardDismissBehavior.onDrag,
                  padding: const EdgeInsets.fromLTRB(14, 8, 14, 12),
                  children: [
                    Row(
                      children: [
                        Expanded(
                          child: Semantics(
                            header: true,
                            child: Text(
                              '会话',
                              style: theme.textTheme.titleLarge,
                            ),
                          ),
                        ),
                        IconButton(
                          tooltip: '新建会话',
                          icon: const Icon(LucideIcons300.squarePen, size: 19),
                          onPressed: widget.onNewSession == null
                              ? null
                              : () {
                                  _close();
                                  widget.onNewSession?.call();
                                },
                        ),
                        IconButton(
                          tooltip: '关闭会话侧栏',
                          onPressed: _close,
                          icon: const Icon(LucideIcons300.x, size: 19),
                        ),
                      ],
                    ),
                    const SizedBox(height: 8),
                    TextField(
                      contextMenuBuilder: workEditableMenu,
                      onChanged: (value) =>
                          setState(() => _query = value.trim().toLowerCase()),
                      decoration: const InputDecoration(
                        labelText: '搜索会话',
                        prefixIcon: Icon(LucideIcons300.search, size: 16),
                      ),
                    ),
                    if (matches.isEmpty)
                      Padding(
                        padding: const EdgeInsets.all(12),
                        child: Semantics(
                          liveRegion: true,
                          child: Text(
                            widget.sessions.isEmpty
                                ? widget.emptyMessage
                                : '没有符合条件的会话。',
                          ),
                        ),
                      ),
                    if (pinned.isNotEmpty) ...[
                      _sectionHeading('置顶', theme),
                      for (final session in pinned)
                        widget.sessionAction(session, _close),
                    ],
                    if (recent.isNotEmpty) ...[
                      _sectionHeading(_query.isEmpty ? '最近' : '搜索结果', theme),
                      for (final session in recent)
                        widget.sessionAction(session, _close),
                    ],
                  ],
                ),
              ),
              if (keyboard == 0) ...[
                const Divider(),
                Padding(
                  padding: const EdgeInsets.fromLTRB(14, 4, 14, 8),
                  child: Column(
                    children: [
                      WorkPanelAction(
                        icon: LucideIcons300.list,
                        label: '全部会话',
                        onPressed: () {
                          _close();
                          widget.onAllSessions?.call();
                        },
                      ),
                      WorkPanelAction(
                        icon: LucideIcons300.slidersHorizontal,
                        label: '工作台设置',
                        onPressed: () {
                          _close();
                          widget.onSettings();
                        },
                      ),
                    ],
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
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
        child: const Text('取消'),
      ),
      FilledButton(onPressed: _submit, child: const Text('保存')),
    ],
  );
}
