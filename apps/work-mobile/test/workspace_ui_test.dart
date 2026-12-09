import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

// Keep widget tests on the same Material theme as WorkMobileApp.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter/services.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';
import 'package:work_mobile/main.dart';
import 'package:work_mobile/src/conversation/conversation.dart';
import 'package:work_mobile/src/node/work_node.dart';
import 'package:work_mobile/src/work_controls.dart';
import 'package:work_mobile/src/work_theme.dart';
import 'package:work_mobile/src/workspace.dart';

import 'support/empty_recent_nodes.dart';

void main() {
  testWidgets('starts in the workspace and opens connections only on input', (
    tester,
  ) async {
    _setViewport(tester, const Size(390, 820));
    var scans = 0;
    await tester.pumpWidget(
      WorkMobileApp(
        home: WorkHome(
          recentNodes: EmptyRecentNodes(),
          discover: () async {
            scans++;
            return [];
          },
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(scans, 1);
    expect(find.text('今天想做点什么？'), findsOneWidget);
    expect(find.text('了解项目'), findsOneWidget);
    final frame = find.byType(WorkComposerFrame);
    final viewport = find.ancestor(
      of: frame,
      matching: find.byType(SingleChildScrollView),
    );
    final mark = find.byWidgetPredicate(
      (widget) =>
          widget is Image &&
          widget.image == const AssetImage('assets/rpi-gear.png'),
    );
    final contentMiddle =
        (tester.getTopLeft(mark).dy + tester.getBottomRight(frame).dy) / 2;
    expect(contentMiddle, closeTo(tester.getCenter(viewport).dy, 1));
    expect(tester.getCenter(frame).dx, tester.getCenter(viewport).dx);
    expect(find.text('最近会话'), findsNothing);
    await _openDrawer(tester);
    expect(_drawerText('最近会话'), findsOneWidget);
    expect(_drawerText('项目'), findsOneWidget);
    await tester.tap(find.byTooltip('关闭会话侧栏'));
    await tester.pumpAndSettle();
    expect(find.text('附近节点'), findsNothing);
    final composer = find.byKey(const ValueKey('welcome-composer'));
    expect(tester.widget<TextField>(composer).readOnly, isTrue);
    await tester.tap(composer);
    await tester.pumpAndSettle();
    expect(find.text('附近节点'), findsOneWidget);
    expect(find.text('连接节点后即可开始对话。'), findsOneWidget);
    await tester.tap(find.byType(BackButton));
    await tester.pumpAndSettle();
    await tester.tap(find.text('了解项目'));
    await tester.pumpAndSettle();
    expect(find.text('附近节点'), findsOneWidget);
    await tester.tap(find.byType(BackButton));
    await tester.pumpAndSettle();
    expect(
      tester.widget<TextField>(composer).controller!.text,
      '梳理项目结构，列出主要入口和模块边界。',
    );
  });

  testWidgets('recent connections wait for verification before switching', (
    tester,
  ) async {
    _setViewport(tester, const Size(390, 820));
    final old = _RecentTestNode('old.example');
    final next = _RecentTestNode('next.example');
    final recent = _RecentTestNodes([old, next]);
    await tester.pumpWidget(
      WorkMobileApp(
        home: WorkHome(recentNodes: recent, discover: () async => []),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('old.example'), findsOneWidget);

    Future<void> openConnections() async {
      await tester.tap(find.byTooltip('节点连接'));
      await tester.pumpAndSettle();
    }

    final nextRow = find.widgetWithText(WorkPanelAction, 'next.example');
    final oldRow = find.widgetWithText(WorkPanelAction, 'old.example');
    final progress = find.descendant(
      of: nextRow,
      matching: find.byType(CircularProgressIndicator),
    );
    await openConnections();
    expect(_nodeStatus(tester, oldRow), WorkNodeConnectionStatus.connected);
    expect(_nodeStatus(tester, nextRow), WorkNodeConnectionStatus.disconnected);
    await tester.tap(nextRow);
    await tester.pump();
    expect(_nodeStatus(tester, oldRow), WorkNodeConnectionStatus.connected);
    expect(_nodeStatus(tester, nextRow), WorkNodeConnectionStatus.connecting);
    expect(progress.hitTestable(), findsOneWidget);
    expect(tester.widget<CircularProgressIndicator>(progress).value, isNull);
    expect(tester.widget<WorkPanelAction>(oldRow).onPressed, isNull);
    expect(next.catalogCalls, 0);
    expect(old.closes, 0);
    expect(recent.remembered, isEmpty);

    next.connection.completeError(
      const NodeException('The connection to the node failed.'),
    );
    await tester.pumpAndSettle();
    expect(find.text('连接失败。无法连接到节点。'), findsOneWidget);
    expect(_nodeStatus(tester, nextRow), WorkNodeConnectionStatus.disconnected);
    expect(_nodeStatus(tester, oldRow), WorkNodeConnectionStatus.connected);
    expect(next.closes, 1);
    expect(old.closes, 0);

    next.connection = Completer<void>();
    await tester.tap(nextRow);
    await tester.pump();
    expect(progress.hitTestable(), findsOneWidget);
    await tester.tap(find.byType(BackButton));
    await tester.pumpAndSettle();
    next.connection.complete();
    await tester.pumpAndSettle();
    expect(next.closes, 2);
    expect(find.text('old.example'), findsOneWidget);
    expect(recent.remembered, isEmpty);

    next.connection = Completer<void>();
    await openConnections();
    await tester.tap(nextRow);
    await tester.pump();
    expect(progress.hitTestable(), findsOneWidget);
    next.connection.complete();
    await tester.pumpAndSettle();
    expect(find.text('next.example'), findsOneWidget);
    expect(old.closes, 1);
    expect(next.closes, 2);
    expect(recent.remembered, [next]);

    next.connection = Completer<void>();
    await openConnections();
    expect(_nodeStatus(tester, oldRow), WorkNodeConnectionStatus.disconnected);
    expect(_nodeStatus(tester, nextRow), WorkNodeConnectionStatus.connected);
    await tester.tap(nextRow);
    await tester.pump();
    expect(progress.hitTestable(), findsOneWidget);
    expect(recent.opens, 4);
    next.connection.complete();
    await tester.pumpAndSettle();
    expect(find.text('next.example'), findsOneWidget);
    expect(recent.remembered, [next, next]);
    expect(next.closes, 2);
  });

  testWidgets('shows the cached session when its node login has expired', (
    tester,
  ) async {
    _setViewport(tester, const Size(390, 820));
    FlutterSecureStorage.setMockInitialValues({});
    final folder = Directory.systemTemp.createTempSync('rpi-workspace-ui.');
    addTearDown(() => folder.delete(recursive: true));
    const origin = 'https://workstation.example:13031';
    const nodeId = 'workstation-fixture';
    final key = sha256.convert(utf8.encode('$origin\n$nodeId'));
    final sessionKey = sha256.convert(utf8.encode('a'));
    final cache = '${folder.path}/node-history-v1';
    Directory('$cache/$key').createSync(recursive: true);
    File('$cache/connections.json').writeAsStringSync(
      jsonEncode({
        'nodes': [
          {'origin': origin, 'nodeId': nodeId},
        ],
      }),
    );
    File('$cache/$key/catalog.json').writeAsStringSync(
      jsonEncode({
        'projects': [
          {'id': 'alpha', 'name': 'Alpha', 'path': '/work/alpha'},
        ],
        'sessions': [
          {
            'sessionId': 'a',
            'title': 'Cached work',
            'projectId': 'alpha',
            'status': 'idle',
            'updatedAt': 0,
            'lastSeq': 1,
          },
        ],
      }),
    );
    File('$cache/$key/$sessionKey.snapshot.json').writeAsStringSync(
      jsonEncode({
        'sessionId': 'a',
        'status': 'idle',
        'lastSeq': 1,
        'messages': [
          {'role': 'assistant', 'content': 'Cached reply'},
        ],
        'events': [],
      }),
    );
    await tester.runAsync(() async {
      await tester.pumpWidget(
        WorkMobileApp(
          home: WorkHome(
            recentNodes: RecentNodes(directory: () async => folder),
            discover: () async => [],
          ),
        ),
      );
      await _waitForWidget(tester, find.text('Alpha'));
      expect(find.byType(WorkOfflineNotice), findsNothing);
      await _openDrawer(tester);
      final expired = _drawerText('登录已失效');
      await _waitForWidget(tester, expired.hitTestable());
      expect(
        tester.getTopLeft(expired).dy,
        greaterThan(
          tester.getBottomLeft(_drawerText('workstation.example:13031')).dy,
        ),
      );
      expect(_drawerText('Cached work'), findsOneWidget);
      expect(find.text('附近节点'), findsNothing);
      await tester.tap(find.text('Cached work'));
      await _waitForWidget(tester, find.text('Cached reply'));
    });
    expect(find.text('Cached reply'), findsOneWidget);
    expect(find.byTooltip('离线'), findsOneWidget);
    expect(
      find
          .widgetWithText(WorkOfflineNotice, 'workstation.example:13031 的登录已失效')
          .hitTestable(),
      findsOneWidget,
    );
  });

  testWidgets(
    'expired login stays with the node before its catalog is loaded',
    (tester) async {
      _setViewport(tester, const Size(390, 820));
      FlutterSecureStorage.setMockInitialValues({});
      final folder = Directory.systemTemp.createTempSync('rpi-workspace-ui.');
      addTearDown(() => folder.delete(recursive: true));
      final cache = Directory('${folder.path}/node-history-v1')..createSync();
      const address = 'workstation.example:13031';
      File('${cache.path}/connections.json').writeAsStringSync(
        jsonEncode({
          'nodes': [
            {'origin': 'https://$address', 'nodeId': 'workstation-fixture'},
          ],
        }),
      );
      await tester.runAsync(() async {
        await tester.pumpWidget(
          WorkMobileApp(
            home: WorkHome(
              recentNodes: RecentNodes(directory: () async => folder),
              discover: () async => [],
            ),
          ),
        );
        await _waitForWidget(
          tester,
          find.byWidgetPredicate(
            (widget) =>
                widget is WorkspaceScreen &&
                widget.node?.origin.authority == address,
          ),
        );
        await _openDrawer(tester);
        await _waitForWidget(tester, _drawerText('登录已失效').hitTestable());
        expect(_drawerText(address).hitTestable(), findsOneWidget);
        expect(_drawerText('节点离线'), findsNothing);
        await tester.tap(_drawerText('重新登录'));
        await tester.pumpAndSettle();
        expect(find.text('重新登录节点'), findsOneWidget);
        expect(find.byType(WorkOfflineNotice), findsNothing);
      });
    },
  );

  testWidgets('a node shows disconnected, connecting, and online on retry', (
    tester,
  ) async {
    _setViewport(tester, const Size(390, 820));
    final node = _Node(
      _catalog(sessions: [_session('a', 'Working session', status: 'running')]),
    );
    final draft = TextEditingController(text: '保留草稿');
    addTearDown(draft.dispose);
    await tester.pumpWidget(
      WorkMobileApp(
        home: WorkspaceScreen(
          node: node,
          welcomeDraft: draft,
          disconnect: (_) => fail('Unexpected disconnect'),
          authorizationLost: () => fail('Unexpected authorization loss'),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final notice = find.widgetWithText(WorkOfflineNotice, '节点离线');
    final connections = find.byTooltip('节点连接');
    expect(
      _nodeStatus(tester, connections),
      WorkNodeConnectionStatus.connected,
    );
    node.nextCatalog = () async => throw const NodeException('节点暂时离线');
    await tester.pump(const Duration(seconds: 5));
    await tester.pumpAndSettle();
    expect(
      _nodeStatus(tester, connections),
      WorkNodeConnectionStatus.disconnected,
    );
    expect(notice, findsNothing);
    await _openDrawer(tester);
    expect(_nodeStatus(tester, _drawer), WorkNodeConnectionStatus.disconnected);
    expect(
      find.descendant(of: _drawer, matching: notice).hitTestable(),
      findsOneWidget,
    );
    expect(_drawerText('Working session'), findsOneWidget);
    expect(
      find.descendant(of: _drawer, matching: find.byType(WorkRunningDot)),
      findsNothing,
    );
    final pending = Completer<WorkspaceCatalog>();
    node.nextCatalog = () => pending.future;
    await tester.tap(find.widgetWithText(TextButton, '重连'));
    await tester.pump();
    expect(_nodeStatus(tester, _drawer), WorkNodeConnectionStatus.connecting);
    expect(
      find.descendant(
        of: _drawer,
        matching: find.byType(CircularProgressIndicator),
      ),
      findsOneWidget,
    );
    pending.complete(node.data);
    await tester.pumpAndSettle();
    expect(_nodeStatus(tester, _drawer), WorkNodeConnectionStatus.connected);
    expect(notice, findsNothing);
    expect(draft.text, '保留草稿');
    expect(node.prompts, isEmpty);
  });

  testWidgets('the welcome dropdown switches sessions and keeps the draft', (
    tester,
  ) async {
    _setViewport(tester, const Size(390, 820));
    final node = _Node(
      _catalog(
        sessions: [
          _session('alpha-work', 'Alpha work'),
          _session('beta-work', 'Beta work', project: 'beta'),
        ],
      ),
    )..commands = {'prompt'};
    final draft = TextEditingController(text: 'Review the project');
    addTearDown(draft.dispose);
    await tester.pumpWidget(
      WorkMobileApp(
        home: WorkspaceScreen(
          node: node,
          welcomeDraft: draft,
          disconnect: (_) => fail('Unexpected disconnect'),
          authorizationLost: () => fail('Unexpected authorization loss'),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('/work/alpha'), findsNothing);
    expect(find.text('/work/beta'), findsNothing);
    await tester.tap(find.byTooltip('切换会话'));
    await tester.pumpAndSettle();
    final search = find.descendant(
      of: find.byType(WorkPanel),
      matching: find.byType(TextField),
    );
    expect(search.hitTestable(), findsOneWidget);
    expect(find.text('选择会话所属项目'), findsNothing);
    await tester.enterText(search, 'Beta');
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('switch-alpha-work')), findsNothing);
    await tester.tap(find.byKey(const ValueKey('switch-beta-work')));
    await tester.pumpAndSettle();
    expect(node.openedSessions, ['beta-work']);
    expect(find.byType(ConversationScreen), findsOneWidget);
    expect(node.sessionProjects, isEmpty);
    expect(node.prompts, isEmpty);
    expect(draft.text, 'Review the project');

    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    expect(find.text('Beta'), findsOneWidget);
    expect(find.text('/work/beta'), findsNothing);
    await tester.tap(find.byTooltip('发送消息'));
    await tester.pumpAndSettle();
    expect(find.text('选择会话所属项目'), findsNothing);
    expect(node.sessionProjects, ['beta']);
    expect(node.prompts, [('new', 'Review the project')]);
  });

  for (final interrupted in [false, true]) {
    testWidgets(
      interrupted
          ? 'a failed first sync keeps the welcome draft without sending on reconnect'
          : 'a welcome prompt creates one session and sends through its composer',
      (tester) async {
        _setViewport(tester, const Size(390, 820));
        final node = _Node(
          const WorkspaceCatalog(
            projects: [
              WorkProject(id: 'alpha', name: 'Alpha', path: '/work/alpha'),
            ],
            sessions: [],
          ),
        )..commands = {'prompt'};
        if (interrupted) {
          node.nextSnapshotError = const NodeException('The node is offline.');
        }
        final draft = TextEditingController();
        addTearDown(draft.dispose);
        await tester.pumpWidget(
          WorkMobileApp(
            home: WorkspaceScreen(
              node: node,
              welcomeDraft: draft,
              disconnect: (_) => fail('Unexpected disconnect'),
              authorizationLost: () => fail('Unexpected authorization loss'),
            ),
          ),
        );
        await tester.pumpAndSettle();
        final composer = find.byKey(const ValueKey('welcome-composer'));
        await tester.enterText(composer, 'First message');
        await tester.tap(find.byTooltip('发送消息'));
        await tester.pumpAndSettle();
        expect(node.sessionProjects, ['alpha']);
        if (interrupted) {
          await tester.pump(const Duration(seconds: 2));
          await tester.pumpAndSettle();
          expect(node.openedSessions, ['new']);
          expect(node.prompts, isEmpty);
          final field = tester.widget<TextField>(find.byType(TextField));
          expect(field.controller!.text, 'First message');
        } else {
          expect(node.prompts, [('new', 'First message')]);
          expect(find.text('First message'), findsOneWidget);
        }
      },
    );
  }

  testWidgets(
    'recent sessions and the directory tree share their expansion state',
    (tester) async {
      _setViewport(tester, const Size(380, 920));
      final node = _Node(
        _catalog(
          sessions: [
            for (var i = 1; i <= 7; i++)
              _session('session-$i', 'Session $i', updated: i),
            _session('beta-work', 'Beta work', project: 'beta'),
          ],
        ),
      );
      await _show(tester, node);
      final recent = find.text('最近会话');
      final server = find.text(node.origin.authority);
      final alpha = find.byKey(const ValueKey('project-alpha'));
      final oldest = find.byKey(const ValueKey('directory-session-1'));
      expect(find.text('Session 7'), findsOneWidget);
      expect(find.text('Session 1'), findsNothing);
      await tester.tap(recent);
      await tester.pumpAndSettle();
      expect(find.text('Session 7'), findsNothing);
      expect(
        tester.getTopLeft(recent).dy,
        lessThan(tester.getTopLeft(server).dy),
      );
      await tester.tap(server);
      await tester.pumpAndSettle();
      expect(alpha, findsNothing);
      await tester.tap(server);
      await tester.pumpAndSettle();
      await tester.tap(alpha);
      await tester.pumpAndSettle();
      await tester.scrollUntilVisible(
        oldest,
        140,
        scrollable: find.widgetWithText(Scrollable, '最近会话'),
      );
      expect(oldest.hitTestable(), findsOneWidget);
      await tester.tap(oldest);
      await tester.pumpAndSettle();
      expect(node.openedSessions, ['session-1']);
      await _openDrawer(tester);
      expect(_drawerText('最近会话'), findsOneWidget);
      expect(find.byKey(const ValueKey('session-7')), findsNothing);
      expect(find.byKey(const ValueKey('directory-session-7')), findsOneWidget);
      expect(_drawerText('设置').hitTestable(), findsOneWidget);
    },
  );

  testWidgets('tool messages default to grouped and restore the flat setting', (
    tester,
  ) async {
    const channel = MethodChannel('rpi_work/conversation_presentation');
    final messenger = tester.binding.defaultBinaryMessenger;
    bool? saved;
    messenger.setMockMethodCallHandler(channel, (call) async {
      switch (call.method) {
        case 'getAggregateActivity':
          return saved;
        case 'setAggregateActivity':
          saved = call.arguments as bool;
          return null;
        default:
          fail('Unexpected preference call: ${call.method}');
      }
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    var updates = 0;
    final node = _Node(_catalog(sessions: [_session('a', 'Tool session')]))
      ..messages = const [
        {
          'role': 'toolResult',
          'toolCallId': 'a',
          'toolName': 'read',
          'content': 'File content',
        },
        {
          'role': 'toolResult',
          'toolCallId': 'b',
          'toolName': 'edit',
          'content': 'Edit result',
        },
      ];
    final session = find.text('Tool session');
    final group = find.text('工具过程 · 2 项');
    final flat = find.text('平铺');
    final grouped = find.text('合并展示');
    Set<bool> selection() => tester
        .widget<SegmentedButton<bool>>(find.byType(SegmentedButton<bool>))
        .selected;
    await _mount(tester, node, showUpdates: () => updates++);
    await tester.pumpAndSettle();
    await tester.tap(session);
    await tester.pumpAndSettle();
    expect(group.hitTestable(), findsOneWidget);
    expect(find.text('read'), findsNothing);
    expect(saved, isNull);

    await _openDrawer(tester);
    await tester.tap(_drawerText('设置'));
    await tester.pumpAndSettle();
    expect(find.text('节点连接'), findsOneWidget);
    expect(find.text('回复朗读'), findsOneWidget);
    expect(find.text('工具消息展示'), findsOneWidget);
    await tester.tap(find.text('应用更新'));
    expect(updates, 1);
    expect(selection(), {true});
    await tester.tap(flat);
    await tester.pumpAndSettle();
    expect(saved, isFalse);
    expect(selection(), {false});
    await tester.tap(find.byType(BackButton));
    await tester.pumpAndSettle();
    expect(group, findsNothing);
    expect(find.text('read').hitTestable(), findsOneWidget);
    expect(find.text('edit').hitTestable(), findsOneWidget);

    await tester.pumpWidget(const SizedBox.shrink());
    await _show(tester, node);
    await tester.tap(find.text('设置'));
    await tester.pumpAndSettle();
    expect(selection(), {false});
    await tester.tap(grouped);
    await tester.pumpAndSettle();
    expect(saved, isTrue);
    expect(selection(), {true});
  });

  testWidgets('language changes live and restores after app restart', (
    tester,
  ) async {
    _setViewport(tester, const Size(320, 640));
    final platform = tester.platformDispatcher;
    platform.textScaleFactorTestValue = 2;
    addTearDown(platform.clearTextScaleFactorTestValue);
    const channel = MethodChannel('rpi_work/language');
    final messenger = tester.binding.defaultBinaryMessenger;
    String? saved;
    messenger.setMockMethodCallHandler(channel, (call) async {
      switch (call.method) {
        case 'get':
          return saved;
        case 'set':
          saved = call.arguments as String;
          return null;
        default:
          fail('Unexpected language call: ${call.method}');
      }
    });
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final node = _Node(_catalog(sessions: [_session('a', '原始会话标题')]))
      ..commands = {'prompt'};
    await _show(tester, node);
    await tester.tap(find.text('原始会话标题'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), '原始草稿');
    expect(find.byTooltip('显示历史消息导航').hitTestable(), findsOneWidget);
    await tester.tap(find.byTooltip('会话操作'));
    await tester.pumpAndSettle();
    expect(find.text('会话节点 ${node.origin.authority}'), findsOneWidget);
    expect(find.text('搜索消息'), findsOneWidget);
    expect(find.text('重新同步'), findsOneWidget);
    await tester.tap(find.text('设置'));
    await tester.pumpAndSettle();
    expect(find.widgetWithText(AppBar, '设置'), findsOneWidget);
    expect(find.byType(WorkPanel), findsNothing);
    expect(find.byType(ConversationScreen), findsNothing);
    await tester.tap(find.text('语言'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('English'));
    await tester.pumpAndSettle();
    expect(saved, 'en');
    expect(find.text('Settings'), findsOneWidget);
    expect(find.text('Language'), findsOneWidget);
    expect(find.text('Tool message display'), findsOneWidget);
    final grouped = find.text('Grouped');
    final flat = find.text('Flat');
    await tester.ensureVisible(find.byType(SegmentedButton<bool>));
    await tester.pumpAndSettle();
    expect(grouped.hitTestable(), findsOneWidget);
    expect(flat.hitTestable(), findsOneWidget);
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byTooltip('Send message'), findsOneWidget);
    expect(find.text('原始草稿'), findsOneWidget);
    expect(node.openedSessions, ['a']);
    expect(tester.takeException(), isNull);

    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pumpWidget(const WorkMobileApp());
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('Open session sidebar'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Language'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('简体中文'));
    await tester.pumpAndSettle();
    expect(saved, 'zh');
    expect(find.text('语言'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('025 initial read shows progress until sessions arrive', (
    tester,
  ) async {
    final pending = Completer<WorkspaceCatalog>();
    final node = _Node(_catalog(sessions: [_session('a', 'First session')]))
      ..nextCatalog = () => pending.future;
    await _mount(tester, node);

    expect(
      _nodeStatus(tester, find.byType(WorkspaceScreen)),
      WorkNodeConnectionStatus.connecting,
    );
    final progress = find.byType(LinearProgressIndicator);
    expect(
      tester.widget<LinearProgressIndicator>(progress).semanticsLabel,
      '正在读取项目和会话',
    );
    expect(find.text('暂无会话。'), findsNothing);
    expect(find.text('First session'), findsNothing);
    pending.complete(node.data);
    await tester.pumpAndSettle();
    expect(progress, findsNothing);
    expect(find.text('First session'), findsOneWidget);
  });

  testWidgets(
    '026 initial failure offers retry and recovers from a pending read',
    (tester) async {
      final node = _Node(_catalog(sessions: [_session('a', 'Recovered')]))
        ..nextCatalog = () async => throw const NodeException('连接超时');
      await _show(tester, node);

      expect(find.textContaining('连接超时'), findsOneWidget);
      expect(find.text('暂无会话。'), findsNothing);
      expect(find.byType(LinearProgressIndicator), findsNothing);
      final pending = Completer<WorkspaceCatalog>();
      node.nextCatalog = () => pending.future;
      await tester.tap(find.widgetWithText(OutlinedButton, '重试'));
      await tester.pump();
      expect(find.byType(LinearProgressIndicator), findsOneWidget);
      expect(find.textContaining('连接超时'), findsNothing);
      pending.complete(node.data);
      await tester.pumpAndSettle();
      expect(find.text('Recovered'), findsOneWidget);
      expect(node.catalogCalls, 2);
    },
  );

  testWidgets('027 a node without projects can create a project', (
    tester,
  ) async {
    final node = _Node(const WorkspaceCatalog(projects: [], sessions: []));
    await _show(tester, node);

    expect(find.text('节点还没有项目。请先新建项目。'), findsOneWidget);
    expect(
      tester
          .widget<FilledButton>(find.widgetWithText(FilledButton, '新建会话'))
          .onPressed,
      isNull,
    );
    await _navigationAction(tester, '新建项目');
    expect(find.widgetWithText(TextField, '项目名称'), findsOneWidget);
  });

  testWidgets('028 an empty catalog with projects invites a first session', (
    tester,
  ) async {
    await _show(tester, _Node(_catalog()));

    expect(find.text('暂无会话。'), findsOneWidget);
    expect(find.text('没有符合条件的会话。'), findsNothing);
    expect(
      tester
          .widget<FilledButton>(find.widgetWithText(FilledButton, '新建会话'))
          .onPressed,
      isNotNull,
    );
  });

  testWidgets('029 project filter uses paths to distinguish namesakes', (
    tester,
  ) async {
    await _show(
      tester,
      _Node(
        WorkspaceCatalog(
          projects: const [
            WorkProject(id: 'alpha', name: 'Shared', path: '/work/alpha'),
            WorkProject(id: 'beta', name: 'Shared', path: '/work/beta'),
          ],
          sessions: [
            _session('a', 'Alpha only'),
            _session('b', 'Beta only', project: 'beta'),
          ],
        ),
      ),
    );

    await _selectProject(tester, '/work/beta');
    expect(find.text('Alpha only'), findsNothing);
    expect(find.text('Beta only'), findsOneWidget);
    await _selectProject(tester, '全部项目');
    expect(find.text('Alpha only'), findsOneWidget);
  });

  testWidgets(
    '030 search trims whitespace, ignores case, and clears in place',
    (tester) async {
      await _show(
        tester,
        _Node(
          _catalog(
            sessions: [
              _session('a', 'Refactor Flutter'),
              _session('b', 'Release notes'),
            ],
          ),
        ),
      );

      await _search(tester, '  fLuTtEr  ');
      expect(find.text('Refactor Flutter'), findsOneWidget);
      expect(find.text('Release notes'), findsNothing);
      await tester.tap(find.byTooltip('清除搜索'));
      await tester.pumpAndSettle();
      expect(find.text('Release notes'), findsOneWidget);
      await _search(tester, '   ');
      expect(find.byTooltip('清除搜索'), findsOneWidget);
      expect(find.text('Release notes'), findsOneWidget);
    },
  );

  testWidgets('031 search matches project names within the selected scope', (
    tester,
  ) async {
    await _show(
      tester,
      _Node(
        _catalog(
          sessions: [
            _session('a', 'Code review'),
            _session('b', 'Beta release', project: 'beta'),
          ],
        ),
      ),
    );

    await _selectProject(tester, 'Alpha');
    await _search(tester, 'alpha');
    expect(find.text('Code review'), findsOneWidget);
    await _search(tester, 'beta');
    expect(find.text('没有符合条件的会话。'), findsOneWidget);
    expect(find.text('Beta release'), findsNothing);
  });

  testWidgets('032 clearing a no-match state resets the active filters', (
    tester,
  ) async {
    await _show(
      tester,
      _Node(
        _catalog(
          sessions: [
            _session('a', 'Current work'),
            _session('b', 'Old work', project: 'beta', archived: true),
          ],
        ),
      ),
    );

    await _selectProject(tester, 'Beta');
    await _selectProject(tester, '包含归档');
    await _search(tester, 'unmatched');
    expect(find.text('没有符合条件的会话。'), findsOneWidget);
    await tester.tap(find.text('清除筛选'));
    await tester.pumpAndSettle();
    expect(find.text('Current work'), findsOneWidget);
    expect(find.text('Old work'), findsNothing);
    expect(
      tester.widget<TextField>(find.byType(TextField)).controller!.text,
      isEmpty,
    );
  });

  testWidgets(
    '033 archive visibility has a visible label and toggle semantics',
    (tester) async {
      final semantics = tester.ensureSemantics();
      try {
        await _show(
          tester,
          _Node(
            _catalog(
              sessions: [_session('a', 'Archived work', archived: true)],
            ),
          ),
        );

        await tester.tap(_projectFilter);
        await tester.pumpAndSettle();
        final control = find.bySemanticsLabel('包含归档');
        expect(find.text('包含归档').hitTestable(), findsOneWidget);
        expect(
          tester.getSemantics(control),
          isSemantics(hasSelectedState: true, isSelected: false),
        );
        expect(find.text('Archived work'), findsNothing);
        expect(find.text('暂无未归档会话。'), findsOneWidget);
        await tester.tap(find.text('包含归档'));
        await tester.pumpAndSettle();
        expect(find.text('Archived work'), findsOneWidget);
        expect(_statusIcon('已归档'), findsOneWidget);
        await tester.tap(_projectFilter);
        await tester.pumpAndSettle();
        expect(
          tester.getSemantics(control),
          isSemantics(hasSelectedState: true, isSelected: true),
        );
        await tester.tap(find.text('包含归档'));
        await tester.pumpAndSettle();
        expect(find.text('Archived work'), findsNothing);
      } finally {
        semantics.dispose();
      }
    },
  );

  testWidgets('active filter combines with projects and clears with search', (
    tester,
  ) async {
    final node = _Node(
      _catalog(
        sessions: [
          _session('a', 'Ready for input', status: 'waiting_for_input'),
          _session('b', 'Background job', project: 'beta', status: 'running'),
          _session('c', 'Finished work'),
        ],
      ),
    );
    await _show(tester, node);
    await _selectProject(tester, 'Alpha');
    await _selectProject(tester, '只看进行中');
    expect(find.text('Ready for input'), findsOneWidget);
    expect(_statusIcon('等待回答'), findsOneWidget);
    expect(find.text('Background job'), findsNothing);
    expect(find.text('Finished work'), findsNothing);
    await _search(tester, '无匹配');
    await tester.tap(find.text('清除筛选'));
    await tester.pumpAndSettle();
    expect(find.text('Background job'), findsOneWidget);
    expect(find.text('Finished work'), findsOneWidget);
  });

  testWidgets('draft indicator follows edits across list and switcher', (
    tester,
  ) async {
    final node = _Node(
      _catalog(
        sessions: [_session('a', 'First work'), _session('b', 'Second work')],
      ),
    )..commands = {'prompt'};
    await _show(tester, node);
    await tester.tap(find.text('First work'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), '稍后发送');
    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    expect(_statusIcon('有草稿'), findsOneWidget);
    await tester.tap(find.text('Second work'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('切换会话'));
    await tester.pumpAndSettle();
    expect(_statusIcon('有草稿'), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('switch-a')));
    await tester.pumpAndSettle();
    expect(find.text('稍后发送'), findsOneWidget);
    await tester.enterText(find.byType(TextField), '');
    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    expect(_statusIcon('有草稿'), findsNothing);
  });

  testWidgets('034 archive updates only the chosen session and hides its row', (
    tester,
  ) async {
    final node = _Node(
      _catalog(sessions: [_session('a', 'Review'), _session('b', 'Wrap up')]),
    );
    await _show(tester, node);

    await _sessionAction(tester, 'Alpha · Review：会话操作', '归档');
    expect(node.preferences, [(id: 'a', pinned: null, archived: true)]);
    expect(find.text('Review'), findsNothing);
    expect(find.text('Wrap up'), findsOneWidget);
  });

  testWidgets(
    '035 restoring an archived session returns it to the default list',
    (tester) async {
      final node = _Node(
        _catalog(sessions: [_session('a', 'Old work', archived: true)]),
      );
      await _show(tester, node);
      await _selectProject(tester, '包含归档');

      await _sessionAction(tester, 'Alpha · Old work：会话操作', '恢复会话');
      expect(node.preferences, [(id: 'a', pinned: null, archived: false)]);
      await _selectProject(tester, '包含归档');
      expect(find.text('Old work'), findsOneWidget);
      expect(_statusIcon('已归档'), findsNothing);
    },
  );

  testWidgets('036 pinned section precedes recents sorted newest first', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    try {
      await _show(
        tester,
        _Node(
          _catalog(
            sessions: [
              _session('a', 'Older', updated: 1),
              _session('b', 'Pinned work', pinned: true),
              _session('c', 'Newer', updated: 5),
            ],
          ),
        ),
      );

      final order = ['最近会话', '置顶', 'Pinned work', 'Newer', 'Older'];
      final positions = [
        for (final title in order) tester.getTopLeft(find.text(title)).dy,
      ];
      expect(positions, orderedEquals([...positions]..sort()));
      expect(find.bySemanticsLabel('已置顶'), findsOneWidget);
    } finally {
      semantics.dispose();
    }
  });

  testWidgets('recent sessions prioritize activity and show explicit issues', (
    tester,
  ) async {
    _setViewport(tester, const Size(800, 900));
    await _show(
      tester,
      _Node(
        _catalog(
          sessions: [
            _session(
              'pin-active',
              'Older pin',
              pinned: true,
              status: 'running',
            ),
            _session('pin-new', 'Newer pin', pinned: true, updated: 20),
            _session('resume', 'Resume', updated: 10, pendingResume: true),
            _session(
              'failed',
              'Interrupted',
              updated: 9,
              error: 'Connection lost',
            ),
            _session('offline', 'Offline', updated: 8, status: 'offline'),
            _session('running', 'Running', updated: 7, status: 'running'),
            _session(
              'waiting',
              'Waiting',
              activity: 'awaitingApproval',
              latestSettlement: const {
                'outcome': 'failed',
                'pendingResume': true,
              },
              error: 'Previous failure',
            ),
          ],
        ),
      ),
    );

    final positions = [
      for (final title in [
        'Newer pin',
        'Older pin',
        'Waiting',
        'Running',
        'Resume',
        'Interrupted',
        'Offline',
      ])
        tester.getTopLeft(find.text(title)).dy,
    ];
    expect(positions, orderedEquals([...positions]..sort()));
    expect(_statusIcon('等待回答'), findsOneWidget);
    expect(_statusIcon('待恢复'), findsOneWidget);
    expect(_statusIcon('已中断'), findsOneWidget);
    expect(_statusIcon('离线'), findsOneWidget);
  });

  testWidgets('foreground settlements notify once and open the other session', (
    tester,
  ) async {
    final current = _session('current', 'Current work');
    final active = _session(
      'active',
      'Background work',
      status: 'running',
      seq: 3,
    );
    final old = _session('old', 'Old work', seq: 10);
    final previous = _session(
      'previous',
      'Earlier work',
      seq: 12,
      latestSettlement: const {'outcome': 'failed', 'seq': 12},
    );
    final node = _Node(_catalog(sessions: [current, active, old, previous]));
    await _show(tester, node);
    expect(find.byType(SnackBar), findsNothing);
    await tester.tap(find.text('Current work'));
    await tester.pumpAndSettle();

    final delayed = _session(
      'old',
      'Old work',
      seq: 11,
      latestSettlement: const {'outcome': 'failed', 'seq': 9},
    );
    final completed = _session(
      'active',
      'Background work',
      seq: 4,
      latestSettlement: const {'outcome': 'completed', 'seq': 4},
    );
    node.data = _catalog(sessions: [current, completed, delayed, previous]);
    await tester.pump(const Duration(seconds: 5));
    await tester.pumpAndSettle();
    expect(find.text('会话已完成 · Background work'), findsOneWidget);
    expect(node.openedSessions, ['current']);
    await tester.tap(find.text('打开会话'));
    await tester.pumpAndSettle();
    expect(node.openedSessions, ['current', 'active']);
    expect(find.text('Background work'), findsOneWidget);

    final failed = _session(
      'current',
      'Current work',
      seq: 1,
      latestSettlement: const {'outcome': 'failed', 'runId': 'failed-run'},
    );
    node.data = _catalog(sessions: [failed, completed, delayed, previous]);
    await tester.pump(const Duration(seconds: 5));
    await tester.pumpAndSettle();
    expect(find.text('会话执行失败 · Current work'), findsOneWidget);
    final sameFailure = _session(
      'current',
      'Current work',
      seq: 2,
      latestSettlement: failed.latestSettlement,
    );
    node.data = _catalog(sessions: [sameFailure, completed, delayed, previous]);
    await tester.pump(const Duration(seconds: 13));
    await tester.pumpAndSettle();
    expect(find.byType(SnackBar), findsNothing);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    node.data = _catalog(
      sessions: [
        _session(
          'current',
          'Current work',
          seq: 3,
          latestSettlement: const {'outcome': 'completed', 'seq': 3},
        ),
        completed,
        delayed,
        previous,
      ],
    );
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
    expect(find.byType(SnackBar), findsNothing);
  });

  testWidgets('session rows show local time and the last opened preview', (
    tester,
  ) async {
    final now = DateTime.now();
    final today = DateTime(now.year, now.month, now.day, 11, 42);
    final yesterday = DateTime(now.year, now.month, now.day - 1, 10, 18);
    final node =
        _Node(
            _catalog(
              sessions: [
                _session('a', 'Release', updated: today.millisecondsSinceEpoch),
                _session(
                  'b',
                  'Review',
                  updated: yesterday.millisecondsSinceEpoch,
                ),
              ],
            ),
          )
          ..messages = const [
            {'role': 'user', 'content': '整理发布说明\n更多内容'},
          ];
    await _show(tester, node);
    expect(find.text('11:42'), findsOneWidget);
    expect(find.text('昨天'), findsOneWidget);
    await tester.tap(find.text('Release'));
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    expect(find.text('Alpha · 整理发布说明'), findsOneWidget);
    final row = find
        .ancestor(
          of: find.byKey(const ValueKey('a')),
          matching: find.byType(Semantics),
        )
        .first;
    expect(tester.widget<Semantics>(row).properties.selected, isTrue);
  });

  testWidgets('037 pin and unpin move a session between sections', (
    tester,
  ) async {
    final node = _Node(_catalog(sessions: [_session('a', 'Focus work')]));
    await _show(tester, node);

    await _sessionAction(tester, 'Alpha · Focus work：会话操作', '置顶');
    expect(find.text('置顶'), findsOneWidget);
    expect(find.text('最近会话'), findsOneWidget);
    await _sessionAction(tester, 'Alpha · Focus work：会话操作', '取消置顶');
    expect(find.text('最近会话'), findsOneWidget);
    expect(node.preferences, [
      (id: 'a', pinned: true, archived: null),
      (id: 'a', pinned: false, archived: null),
    ]);
  });

  testWidgets('038 menu names disambiguate duplicate titles for rename', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    try {
      final node = _Node(
        _catalog(
          sessions: [
            _session('a', 'Daily'),
            _session('b', 'Daily', project: 'beta'),
          ],
        ),
      );
      await _show(tester, node);
      const betaMenu = 'Beta · Daily：会话操作';
      expect(find.byTooltip('Alpha · Daily：会话操作'), findsOneWidget);
      expect(
        find.semantics.byPredicate((node) => node.tooltip == betaMenu),
        findsOne,
      );

      await _sessionAction(tester, betaMenu, '重命名');
      final input = find.widgetWithText(TextField, '会话名称');
      expect(tester.widget<TextField>(input).controller!.text, 'Daily');
      await tester.enterText(input, '  Beta daily  ');
      await tester.tap(find.text('保存'));
      await tester.pumpAndSettle();
      expect(node.renames, [('b', 'Beta daily')]);
      expect(find.text('Daily'), findsOneWidget);
      expect(find.text('Beta daily'), findsOneWidget);
    } finally {
      semantics.dispose();
    }
  });

  testWidgets('039 creating a project selects the returned project', (
    tester,
  ) async {
    final node = _Node(_catalog(sessions: [_session('a', 'Existing work')]));
    await _show(tester, node);

    await _beginProject(tester, '  Gamma  ');
    await tester.pumpAndSettle();
    expect(node.createdProjects, ['Gamma']);
    expect(find.byTooltip('筛选会话 · Gamma'), findsOneWidget);
    expect(find.text('Existing work'), findsNothing);
    expect(node.catalogCalls, 2);
  });

  testWidgets(
    '040 project picker paths disambiguate new-session destinations',
    (tester) async {
      final node = _Node(
        const WorkspaceCatalog(
          projects: [
            WorkProject(id: 'one', name: 'Shared', path: '/work/first'),
            WorkProject(id: 'two', name: 'Shared', path: '/work/second'),
          ],
          sessions: [],
        ),
      );
      await _show(tester, node);

      await tester.tap(find.text('新建会话'));
      await tester.pumpAndSettle();
      expect(find.text('选择会话所属项目'), findsOneWidget);
      expect(node.sessionProjects, isEmpty);
      await tester.tap(find.text('/work/second'));
      await tester.pumpAndSettle();
      expect(node.sessionProjects, ['two']);
      expect(node.openedSessions, ['new']);
      expect(find.byType(ConversationScreen), findsOneWidget);
      await tester.tap(find.byTooltip('返回'));
      await tester.pumpAndSettle();
      expect(find.text('New conversation'), findsOneWidget);
    },
  );

  testWidgets(
    'switching conversations keeps the list state and marks the current session',
    (tester) async {
      final semantics = tester.ensureSemantics();
      try {
        final node = _Node(
          _catalog(
            sessions: [
              _session('a', 'First work'),
              _session(
                'b',
                'Second work',
                project: 'beta',
                status: 'awaiting_input',
              ),
            ],
          ),
        );
        await _show(tester, node);
        await tester.tap(find.text('First work'));
        await tester.pumpAndSettle();
        expect(node.openedSessions, ['a']);
        node.emit('agent_start', 1);
        await tester.pumpAndSettle();

        await tester.tap(find.byTooltip('切换会话'));
        await tester.pumpAndSettle();
        expect(find.byType(WorkPanel), findsOneWidget);
        final first = find.byKey(const ValueKey('switch-a'));
        expect(
          find.descendant(of: first, matching: find.byType(WorkRunningDot)),
          findsOneWidget,
        );
        expect(
          find.descendant(
            of: first,
            matching: find.byIcon(LucideIcons300.check),
          ),
          findsOneWidget,
        );
        final second = find.byKey(const ValueKey('switch-b'));
        expect(second, findsOneWidget);
        expect(find.widgetWithText(TextButton, 'Second work'), findsOneWidget);
        expect(
          tester.getSemantics(
            find.descendant(
              of: find.byType(WorkPanel),
              matching: find.bySemanticsLabel(RegExp('First work')),
            ),
          ),
          isSemantics(hasSelectedState: true, isSelected: true),
        );

        final panelSearch = find.descendant(
          of: find.byType(WorkPanel),
          matching: find.byType(TextField),
        );
        addTearDown(tester.view.resetViewInsets);
        await tester.enterText(panelSearch, '无匹配');
        tester.view.viewInsets = const FakeViewPadding(bottom: 280);
        await tester.pumpAndSettle();
        expect(find.text('没有符合条件的会话。'), findsOneWidget);
        await tester.enterText(panelSearch, '  seConD ');
        await tester.pumpAndSettle();
        expect(second.hitTestable(), findsOneWidget);
        await tester.enterText(panelSearch, 'betA');
        await tester.pumpAndSettle();
        expect(find.byKey(const ValueKey('switch-a')), findsNothing);
        expect(_statusIcon('等待回答'), findsOneWidget);
        expect(
          tester.getBottomRight(second).dy,
          lessThanOrEqualTo(
            (tester.view.physicalSize.height - 280) /
                tester.view.devicePixelRatio,
          ),
        );

        await tester.tap(second);
        tester.view.resetViewInsets();
        await tester.pumpAndSettle();
        expect(find.byType(WorkPanel), findsNothing);
        expect(node.openedSessions, ['a', 'b']);
        expect(find.text('Second work'), findsOneWidget);
        expect(find.text('First work'), findsNothing);
      } finally {
        semantics.dispose();
      }
    },
  );

  testWidgets('workspace drawer groups and searches the session catalog', (
    tester,
  ) async {
    final node = _Node(
      _catalog(
        sessions: [
          _session('older', 'Older work', updated: 1),
          _session(
            'archived',
            'Archived work',
            project: 'beta',
            archived: true,
          ),
          _session('pinned', 'Pinned work', pinned: true),
          _session('newer', 'Newer work', updated: 2, status: 'starting'),
          _session(
            'review',
            'Needs review',
            status: 'running',
            activity: 'awaitingApproval',
          ),
        ],
      ),
    );
    await _show(tester, node);
    await _openDrawer(tester);

    final labels = ['最近会话', '置顶', 'Pinned work', 'Newer work', 'Older work'];
    final offsets = [
      for (final label in labels) tester.getTopLeft(_drawerText(label)).dy,
    ];
    expect(offsets, orderedEquals([...offsets]..sort()));
    expect(
      find.descendant(of: _drawer, matching: _statusIcon('启动中')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: _drawer, matching: _statusIcon('等待回答')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: _drawer, matching: _statusIcon('已归档')),
      findsNothing,
    );
    await _selectProject(tester, '包含归档');

    final search = find.descendant(
      of: _drawer,
      matching: find.byType(TextField),
    );
    await tester.enterText(search, '  BeTA ');
    await tester.pumpAndSettle();
    expect(_drawerText('Pinned work'), findsNothing);
    expect(_drawerText('Archived work').hitTestable(), findsOneWidget);
    expect(
      find.descendant(of: _drawer, matching: _statusIcon('已归档')),
      findsOneWidget,
    );
    await tester.tap(_drawerText('Archived work'));
    await tester.pumpAndSettle();
    expect(_drawer, findsNothing);
    expect(node.openedSessions, ['archived']);
    expect(find.byType(ConversationScreen), findsOneWidget);
  });

  testWidgets('conversation drawer preserves the workspace and system back', (
    tester,
  ) async {
    final node = _Node(
      _catalog(
        sessions: [
          _session('a', 'First work'),
          _session('b', 'Second work', project: 'beta'),
        ],
      ),
    )..commands = {'prompt'};
    await _show(tester, node);
    await _selectProject(tester, 'Alpha');
    await tester.tap(find.text('First work'));
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), '保留这条草稿');
    await tester.tap(find.byTooltip('全屏阅读'));
    await tester.pumpAndSettle();
    expect(find.byType(TextField), findsNothing);
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(find.byType(ConversationScreen), findsOneWidget);
    expect(find.text('保留这条草稿'), findsOneWidget);
    await _openDrawer(tester);

    expect(
      find.descendant(of: _drawer, matching: _statusIcon('有草稿')),
      findsOneWidget,
    );
    expect(
      tester.getSemantics(
        find.descendant(
          of: _drawer,
          matching: find.bySemanticsLabel(RegExp('First work')),
        ),
      ),
      isSemantics(hasSelectedState: true, isSelected: true),
    );
    expect(_drawerText('Second work'), findsNothing);
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(_drawer, findsNothing);
    expect(find.text('保留这条草稿'), findsOneWidget);
    expect(find.byType(ConversationScreen), findsOneWidget);

    await _openDrawer(tester);
    await tester.tap(_drawerText('设置'));
    await tester.pumpAndSettle();
    expect(_drawer, findsNothing);
    expect(find.widgetWithText(AppBar, '设置'), findsOneWidget);
    expect(find.text('节点连接'), findsOneWidget);
    expect(find.text('回复朗读'), findsOneWidget);
    expect(find.text('工具消息展示'), findsOneWidget);
    await tester.tap(find.byType(BackButton));
    await tester.pumpAndSettle();

    await tester.tap(find.byTooltip('返回'));
    await tester.pumpAndSettle();
    expect(find.byType(ConversationScreen), findsNothing);
    expect(find.byTooltip('筛选会话 · Alpha'), findsOneWidget);
    expect(_statusIcon('有草稿'), findsOneWidget);
    expect(find.text('Second work'), findsNothing);
  });

  testWidgets('drawer shows the live status of the open conversation', (
    tester,
  ) async {
    final node = _Node(
      _catalog(sessions: [_session('a', 'First work', status: 'starting')]),
    );
    await _show(tester, node);
    await tester.tap(find.text('First work'));
    await tester.pumpAndSettle();
    await _openDrawer(tester);
    expect(
      find.descendant(of: _drawer, matching: _statusIcon('启动中')),
      findsNothing,
    );

    final title = _drawerText('First work');
    final row = find.descendant(
      of: _drawer,
      matching: find.byKey(const ValueKey('a')),
    );
    final height = tester.getSize(row).height;
    node.emit('agent_start', 1);
    await tester.pumpAndSettle();
    final running = find.descendant(of: _drawer, matching: _statusIcon('运行中'));
    expect(running, findsOneWidget);
    expect(
      find.descendant(of: _drawer, matching: find.byTooltip('运行中')),
      findsOneWidget,
    );
    expect(
      tester.getTopLeft(running).dx,
      greaterThanOrEqualTo(tester.getTopRight(title).dx),
    );
    expect(tester.getCenter(running).dy, tester.getCenter(title).dy);
    expect(tester.getSize(row).height, height);

    node.emit('agent_settled', 2, {'outcome': 'failed'});
    await tester.pumpAndSettle();
    expect(running, findsNothing);
    final interrupted = find.descendant(
      of: _drawer,
      matching: _statusIcon('已中断'),
    );
    expect(interrupted, findsOneWidget);
    expect(
      tester.widget<Icon>(interrupted).color,
      Theme.of(tester.element(interrupted)).colorScheme.error,
    );

    node.emit('agent_start', 3);
    node.emit('agent_settled', 4, {'outcome': 'completed'});
    await tester.pumpAndSettle();
    expect(running, findsNothing);
    expect(interrupted, findsNothing);
    expect(
      find.descendant(of: _drawer, matching: _statusIcon('空闲')),
      findsNothing,
    );
  });

  testWidgets('the compact conversation menu shows live tool details', (
    tester,
  ) async {
    _setViewport(tester, const Size(360, 720));
    final node = _Node(_catalog(sessions: [_session('a', 'Tool session')]));
    await _show(tester, node);
    await tester.tap(find.text('Tool session'));
    await tester.pumpAndSettle();
    node.emit('tool_execution_start', 1, {
      'toolCallId': 'tool-1',
      'toolName': 'read',
      'args': {'path': 'README.md'},
    });
    await tester.pumpAndSettle();
    await tester.tap(find.byTooltip('会话操作'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('工具记录'));
    await tester.pumpAndSettle();
    final panel = find.byType(WorkPanel);
    Finder inside(String label) =>
        find.descendant(of: panel, matching: find.text(label));
    Finder status(String label) =>
        find.descendant(of: panel, matching: find.byTooltip(label));
    await tester.tap(inside('read'));
    await tester.pumpAndSettle();
    expect(inside('工具参数'), findsOneWidget);
    expect(status('运行中'), findsOneWidget);
    expect(inside('运行中'), findsNothing);
    node.emit('tool_execution_end', 2, {
      'toolCallId': 'tool-1',
      'isError': true,
      'error': 'File unavailable',
    });
    await tester.pumpAndSettle();
    expect(inside('工具错误'), findsOneWidget);
    expect(status('运行中'), findsNothing);
    expect(status('失败'), findsOneWidget);
    expect(inside('失败'), findsNothing);
    expect(inside('README.md'), findsOneWidget);
    expect(
      find.descendant(of: panel, matching: find.textContaining('本机观测')),
      findsOneWidget,
    );
  });

  testWidgets('drawer search remains usable above the keyboard', (
    tester,
  ) async {
    _setViewport(tester, const Size(320, 568));
    final platform = tester.platformDispatcher;
    platform.textScaleFactorTestValue = 2;
    addTearDown(platform.clearTextScaleFactorTestValue);
    addTearDown(tester.view.resetViewInsets);
    await _show(
      tester,
      _Node(_catalog(sessions: [_session('a', 'Focus work')])),
    );
    await _openDrawer(tester);
    await tester.enterText(
      find.descendant(of: _drawer, matching: find.byType(TextField)),
      'focus',
    );
    tester.view.viewInsets = const FakeViewPadding(bottom: 290);
    await tester.pumpAndSettle();
    expect(_drawerText('Focus work').hitTestable(), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    '041 new session uses the selected project without another picker',
    (tester) async {
      final node = _Node(_catalog());
      await _show(tester, node);
      await _selectProject(tester, 'Beta');

      await tester.tap(find.text('新建会话'));
      await tester.pumpAndSettle();
      expect(find.text('选择会话所属项目'), findsNothing);
      expect(node.sessionProjects, ['beta']);
      expect(find.byType(ConversationScreen), findsOneWidget);
    },
  );

  testWidgets(
    '042 stale and resumed catalog reads cannot overwrite a mutation',
    (tester) async {
      final old = _catalog(sessions: [_session('a', 'Existing work')]);
      final node = _Node(old);
      await _show(tester, node);
      final stale = Completer<WorkspaceCatalog>();
      final creating = Completer<void>();
      node.nextCatalog = () => stale.future;
      node.projectGate = creating.future;
      await tester.pump(const Duration(seconds: 5));
      expect(node.catalogCalls, 2);

      await _beginProject(tester, 'Gamma');
      await tester.pump();
      // Finish the dialog exit while the indeterminate progress bar animates.
      await tester.pump(const Duration(milliseconds: 200));
      expect(find.byType(WorkDialog), findsNothing);
      expect(node.createdProjects, ['Gamma']);
      expect(find.byType(LinearProgressIndicator), findsOneWidget);
      stale.complete(const WorkspaceCatalog(projects: [], sessions: []));
      await tester.pump();
      expect(find.text('Existing work'), findsOneWidget);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pump();
      expect(node.catalogCalls, 2);

      final selectedProject = find.byTooltip('筛选会话 · Gamma');
      final fresh = Completer<WorkspaceCatalog>();
      node.nextCatalog = () => fresh.future;
      creating.complete();
      await tester.pump();
      expect(selectedProject, findsOneWidget);
      expect(node.catalogCalls, 3);
      fresh.complete(node.data);
      await tester.pumpAndSettle();
      expect(selectedProject, findsOneWidget);
      expect(find.byType(LinearProgressIndicator), findsNothing);
    },
  );

  testWidgets('043 failed background refresh retains the list and recovers', (
    tester,
  ) async {
    final node = _Node(_catalog(sessions: [_session('a', 'Cached session')]));
    await _show(tester, node);
    node.nextCatalog = () async => throw const NodeException('节点暂时离线');
    await tester.pump(const Duration(seconds: 5));
    await tester.pump();

    expect(find.textContaining('节点暂时离线'), findsOneWidget);
    expect(find.textContaining('显示上次读取的结果'), findsOneWidget);
    expect(find.text('Cached session'), findsOneWidget);
    node.data = _catalog(sessions: [_session('b', 'Current session')]);
    await _navigationAction(tester, '刷新会话');
    expect(find.textContaining('节点暂时离线'), findsNothing);
    expect(find.text('Cached session'), findsNothing);
    expect(find.text('Current session'), findsOneWidget);
  });

  testWidgets(
    '044 narrow viewport at 2x keeps long labels and controls usable',
    (tester) async {
      _setViewport(tester, const Size(320, 568));
      final platform = tester.platformDispatcher;
      platform.textScaleFactorTestValue = 2;
      addTearDown(platform.clearTextScaleFactorTestValue);
      const name = '多语言协作与移动工作空间体验改进项目';
      const title = '持续检查移动视口下的会话列表与会话操作';
      await _show(
        tester,
        _Node(
          WorkspaceCatalog(
            projects: const [
              WorkProject(id: 'alpha', name: name, path: '/work/alpha'),
            ],
            sessions: [_session('a', title, status: 'running')],
          ),
        ),
      );

      await _selectProject(tester, name);
      expect(_statusIcon('运行中'), findsOneWidget);
      final menu = find.byTooltip('$name · $title：会话操作');
      final leading = find.descendant(
        of: menu,
        matching: find.byIcon(LucideIcons300.messageCircle),
      );
      expect(tester.widget<Icon>(leading).size, 14);
      final background = find.descendant(of: menu, matching: find.byType(Ink));
      expect(tester.getSize(background), const Size.square(26));
      for (final control in [
        find.widgetWithText(FilledButton, '新建会话'),
        find.byType(TextField),
        _projectFilter,
        find.widgetWithText(TextButton, '设置'),
        menu,
      ]) {
        expect(control, findsOneWidget);
        await tester.ensureVisible(control);
        await tester.pumpAndSettle();
        expect(control.hitTestable(), findsOneWidget);
        expect(tester.getSize(control).shortestSide, greaterThanOrEqualTo(44));
      }
      await tester.tap(menu);
      await tester.pumpAndSettle();
      expect(find.byType(WorkPanel), findsOneWidget);
      expect(find.text('重命名').hitTestable(), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('045 the running dot breathes and stays legible in both themes', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    try {
      final platform = tester.platformDispatcher;
      platform.platformBrightnessTestValue = Brightness.light;
      addTearDown(platform.clearPlatformBrightnessTestValue);
      await _show(
        tester,
        _Node(
          _catalog(sessions: [_session('a', 'Active task', status: 'running')]),
        ),
      );

      for (final brightness in Brightness.values) {
        platform.platformBrightnessTestValue = brightness;
        await tester.pumpAndSettle();
        final status = find.byType(WorkRunningDot);
        final dot = find.descendant(
          of: status,
          matching: find.byType(DecoratedBox),
        );
        Color color() =>
            (tester.widget<DecoratedBox>(dot).decoration as BoxDecoration)
                .color!;
        final theme = Theme.of(tester.element(status));
        final surface = theme.colorScheme.surface;
        final initial = color();
        expect(tester.getSize(dot), const Size.square(9));
        expect(find.bySemanticsLabel(RegExp('运行中')), findsOneWidget);
        expect(find.textContaining('运行中'), findsNothing);
        expect(find.byTooltip('运行中'), findsNothing);
        expect(theme.brightness, brightness);
        expect(theme.colorScheme, workTheme(brightness).colorScheme);
        await tester.pump(const Duration(milliseconds: 850));
        await tester.pump(const Duration(milliseconds: 325));
        final halfway = color();
        await tester.pump(const Duration(milliseconds: 325));
        expect(halfway, isNot(initial));
        expect(halfway, isNot(color()));
        for (final shade in [initial, halfway, color()]) {
          expect(shade.g, greaterThan(shade.r));
          expect(shade.g, greaterThan(shade.b));
          expect(_contrast(shade, surface), greaterThanOrEqualTo(3));
        }
      }
      platform.accessibilityFeaturesTestValue = const FakeAccessibilityFeatures(
        disableAnimations: true,
      );
      addTearDown(platform.clearAccessibilityFeaturesTestValue);
      await tester.pumpAndSettle();
      final dot = find.descendant(
        of: find.byType(WorkRunningDot),
        matching: find.byType(DecoratedBox),
      );
      final decoration = tester.widget<DecoratedBox>(dot).decoration;
      await tester.pump(const Duration(seconds: 2));
      expect(tester.widget<DecoratedBox>(dot).decoration, decoration);
    } finally {
      semantics.dispose();
    }
  });

  testWidgets(
    '046 expired authorization follows the node disconnect callback',
    (tester) async {
      final node = _Node(_catalog())
        ..nextCatalog = () async =>
            throw const NodeException('授权已过期', status: 401);
      var expired = 0;
      await _mount(tester, node, authorizationLost: () => expired++);
      await tester.pump();

      expect(expired, 1);
      expect(find.textContaining('无法刷新项目和会话'), findsNothing);
      expect(find.text('节点还没有项目。请先新建项目。'), findsNothing);
    },
  );
}

const _projects = [
  WorkProject(id: 'alpha', name: 'Alpha', path: '/work/alpha'),
  WorkProject(id: 'beta', name: 'Beta', path: '/work/beta'),
];

WorkspaceCatalog _catalog({List<SessionSummary> sessions = const []}) =>
    WorkspaceCatalog(projects: _projects, sessions: sessions);

SessionSummary _session(
  String id,
  String title, {
  String project = 'alpha',
  String status = 'idle',
  String? activity,
  int updated = 0,
  int seq = 0,
  bool pinned = false,
  bool archived = false,
  Json? latestSettlement,
  bool pendingResume = false,
  String? error,
}) => SessionSummary(
  id: id,
  title: title,
  projectId: project,
  status: status,
  activity: activity,
  updatedAt: updated,
  lastSeq: seq,
  pinned: pinned,
  archived: archived,
  latestSettlement: latestSettlement,
  pendingResume: pendingResume,
  error: error,
);

void _setViewport(WidgetTester tester, Size size) {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = size;
  addTearDown(tester.view.resetDevicePixelRatio);
  addTearDown(tester.view.resetPhysicalSize);
}

Future<void> _mount(
  WidgetTester tester,
  _Node node, {
  VoidCallback? authorizationLost,
  VoidCallback? showUpdates,
}) => tester.pumpWidget(
  WorkMobileApp(
    home: WorkspaceScreen(
      node: node,
      disconnect: (_) => fail('Unexpected disconnect'),
      showUpdates: showUpdates,
      authorizationLost:
          authorizationLost ?? () => fail('Unexpected authorization loss'),
    ),
  ),
);

Future<void> _show(WidgetTester tester, _Node node) async {
  await _mount(tester, node);
  await tester.pumpAndSettle();
}

final _projectFilter = find.byKey(const ValueKey('project-filter'));
final _drawer = find.byType(Drawer);

WorkNodeConnectionStatus _nodeStatus(WidgetTester tester, Finder container) =>
    tester
        .widget<WorkNodeConnectionIndicator>(
          find.descendant(
            of: container,
            matching: find.byType(WorkNodeConnectionIndicator),
          ),
        )
        .status;

Finder _statusIcon(String label) => label == '运行中'
    ? find.byType(WorkRunningDot)
    : find.byWidgetPredicate(
        (widget) => widget is Icon && widget.semanticLabel == label,
      );

Finder _drawerText(String text) =>
    find.descendant(of: _drawer, matching: find.text(text));

Future<void> _openDrawer(WidgetTester tester) async {
  await tester.tap(find.byTooltip('打开会话侧栏'));
  await tester.pumpAndSettle();
  expect(_drawer, findsOneWidget);
}

Future<void> _selectProject(WidgetTester tester, String name) async {
  await tester.tap(_projectFilter.hitTestable());
  await tester.pumpAndSettle();
  expect(find.byType(WorkPanel), findsOneWidget);
  await tester.tap(find.text(name).hitTestable().last);
  await tester.pumpAndSettle();
}

Future<void> _search(WidgetTester tester, String query) async {
  await tester.enterText(find.byType(TextField), query);
  await tester.pumpAndSettle();
}

Future<void> _sessionAction(
  WidgetTester tester,
  String menu,
  String action,
) async {
  await tester.tap(find.byTooltip(menu));
  await tester.pumpAndSettle();
  await tester.tap(find.text(action).hitTestable().last);
  await tester.pumpAndSettle();
}

Future<void> _navigationAction(WidgetTester tester, String action) async {
  final button = find.byTooltip(action);
  await tester.ensureVisible(button);
  await tester.tap(button);
  await tester.pumpAndSettle();
}

Future<void> _beginProject(WidgetTester tester, String name) async {
  await _navigationAction(tester, '新建项目');
  await tester.enterText(find.widgetWithText(TextField, '项目名称'), name);
  await tester.tap(find.text('保存'));
}

double _contrast(Color foreground, Color background) {
  final light = foreground.computeLuminance() + 0.05;
  final dark = background.computeLuminance() + 0.05;
  return light > dark ? light / dark : dark / light;
}

class _RecentTestEntry extends Fake implements RecentNode {
  _RecentTestEntry(String host) : origin = Uri.https(host);
  @override
  final Uri origin;
  @override
  String get nodeId => origin.host;
  @override
  String get key => nodeId;
}

class _RecentTestNode extends _Node {
  _RecentTestNode(String host)
    : recentNode = _RecentTestEntry(host),
      super(
        WorkspaceCatalog(
          projects: [WorkProject(id: host, name: host, path: '/work/$host')],
          sessions: const [],
        ),
      );
  @override
  final RecentNode recentNode;
  Completer<void> connection = Completer<void>();
  int closes = 0;
  @override
  Future<void> checkConnection() => connection.future;
  @override
  void close() => closes++;
}

class _RecentTestNodes extends Fake implements RecentNodes {
  _RecentTestNodes(this.nodes);
  final List<_RecentTestNode> nodes;
  int opens = 0;
  final remembered = <WorkNode>[];
  @override
  Future<List<RecentNode>> load() async => [
    for (final node in nodes) node.recentNode,
  ];
  @override
  WorkNode open(RecentNode entry) {
    opens++;
    return nodes.singleWhere((node) => node.recentNode == entry);
  }

  @override
  Future<void> remember(WorkNode node) async => remembered.add(node);
}

class _Node extends Fake implements WorkNode {
  @override
  bool get keepsHistory => false;

  @override
  final origin = Uri.parse('https://workstation.example:13031');

  @override
  final nodeId = 'workstation-fixture';

  _Node(this.data);

  WorkspaceCatalog data;
  Future<WorkspaceCatalog> Function()? nextCatalog;
  Future<void>? projectGate;
  NodeException? nextSnapshotError;
  int catalogCalls = 0;
  final createdProjects = <String>[];
  final sessionProjects = <String>[];
  final openedSessions = <String>[];
  final prompts = <(String, String)>[];

  final renames = <(String, String)>[];
  final preferences = <({String id, bool? pinned, bool? archived})>[];

  @override
  Future<WorkspaceCatalog> catalog() async {
    catalogCalls++;
    final next = nextCatalog;
    nextCatalog = null;
    return next == null ? data : next();
  }

  @override
  Future<WorkProject> createProject(String name) async {
    createdProjects.add(name);
    await projectGate;
    final project = WorkProject(id: 'gamma', name: name, path: '/work/gamma');
    data = WorkspaceCatalog(
      projects: [...data.projects, project],
      sessions: data.sessions,
    );
    return project;
  }

  @override
  Future<String> createSession(String projectId) async {
    sessionProjects.add(projectId);
    final session = _session('new', 'New conversation', project: projectId);
    data = WorkspaceCatalog(
      projects: data.projects,
      sessions: [...data.sessions, session],
    );
    return session.id;
  }

  @override
  Future<SessionSummary> getSession(String id) async =>
      data.sessions.singleWhere((session) => session.id == id);

  @override
  Future<SessionSummary> openSession(String id) {
    openedSessions.add(id);
    return getSession(id);
  }

  @override
  Future<void> renameSession(String id, String title) async {
    renames.add((id, title));
    _edit(id, title: title);
  }

  @override
  Future<void> setSessionPreferences(
    String id, {
    bool? pinned,
    bool? archived,
  }) async {
    preferences.add((id: id, pinned: pinned, archived: archived));
    _edit(id, pinned: pinned, archived: archived);
  }

  void _edit(String id, {String? title, bool? pinned, bool? archived}) {
    data = WorkspaceCatalog(
      projects: data.projects,
      sessions: [
        for (final session in data.sessions)
          if (session.id == id)
            SessionSummary(
              id: id,
              title: title ?? session.title,
              projectId: session.projectId,
              status: session.status,
              activity: session.activity,
              updatedAt: session.updatedAt,
              lastSeq: session.lastSeq,
              latestSettlement: session.latestSettlement,
              pendingResume: session.pendingResume,
              error: session.error,
              pinned: pinned ?? session.pinned,
              archived: archived ?? session.archived,
            )
          else
            session,
      ],
    );
  }

  Set<String> commands = {};

  @override
  Future<SessionAccess> access(String id) async => SessionAccess(
    commands: commands,
    snapshotLimit: false,
    dialogReply: false,
  );

  @override
  Future<SessionSnapshot> snapshot(String id, {int? limit}) async {
    if (nextSnapshotError case final error?) {
      nextSnapshotError = null;
      throw error;
    }
    return SessionSnapshot(
      sessionId: id,
      status: 'idle',
      lastSeq: 0,
      messages: messages,
      events: const [],
      pendingDialogs: const [],
      hasMore: false,
    );
  }

  @override
  Future<void> prompt(String id, String text) async => prompts.add((id, text));

  List<Json> messages = const [];
  final _stream = StreamController<WireEvent>.broadcast();

  void emit(String type, int seq, [Json data = const {}]) =>
      _stream.add(WireEvent(type: type, seq: seq, data: data));

  @override
  Stream<WireEvent> events(
    String id, {
    required int afterSeq,
    void Function()? onSubscribed,
  }) {
    if (onSubscribed != null) scheduleMicrotask(onSubscribed);
    return _stream.stream;
  }
}

Future<void> _waitForWidget(WidgetTester tester, Finder finder) async {
  for (var attempt = 0; attempt < 50; attempt++) {
    await tester.pump(const Duration(milliseconds: 20));
    if (finder.evaluate().isNotEmpty) return;
    await Future<void>.delayed(const Duration(milliseconds: 20));
  }
  expect(finder, findsOneWidget);
}
