import 'dart:async';
import 'dart:convert';

import 'package:file_selector_platform_interface/file_selector_platform_interface.dart';

// Use the same framework Material widgets as the app.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/work_controls.dart';
import 'package:work_mobile/src/work_theme.dart';
import 'package:work_mobile/src/conversation/conversation.dart';
import 'package:work_mobile/src/conversation/transcript.dart';
import 'package:work_mobile/src/node/work_node.dart';

final _input = find.byWidgetPredicate(
  (widget) => widget is TextField && widget.decoration?.hintText != null,
);
Finder _icon(String tooltip) => find.byWidgetPredicate(
  (widget) => widget is IconButton && widget.tooltip == tooltip,
);
final _send = _icon('发送消息');
final _stop = _icon('停止生成');
final _notice = _icon('会话提示');
const _unknown = NodeException('回复超时', outcomeUnknown: true);
const _saved = {'role': 'user', 'content': '已保存的消息'};

List<Decoration> _waitingDots(WidgetTester tester) => [
  for (var index = 0; index < 3; index++)
    tester
        .widget<DecoratedBox>(find.byKey(ValueKey('waiting-dot-$index')))
        .decoration,
];

Future<void> _expectNotice(WidgetTester t, String message) async {
  expect(_notice.hitTestable(), findsOneWidget);
  await t.tap(_notice);
  await t.pumpAndSettle();
  expect(find.text('会话提示'), findsOneWidget);
  expect(find.widgetWithText(SelectableText, message), findsOneWidget);
  await t.tap(find.text('关闭'));
  await t.pumpAndSettle();
}

void main() {
  testWidgets(
    'the left history marks preview, scrub and jump to the exact question',
    (t) async {
      _display(t, const Size(360, 760), scale: 1);
      final node = _Node()
        ..frame = _snapshot(
          messages: [
            for (var index = 0; index < 26; index++) ...[
              {'role': 'user', 'entryId': 'q$index', 'content': '提问 $index'},
              {
                'role': 'assistant',
                'content': List.filled(index % 4 + 1, '回复 $index').join('\n\n'),
              },
            ],
          ],
        );
      final submission = await _open(t, node, draft: '未发送的草稿');
      await t.pumpAndSettle();
      final rail = find.byKey(const ValueKey('conversation-history-marks'));
      final hideHistory = _icon('隐藏历史消息导航');
      final showHistory = _icon('显示历史消息导航');
      expect(rail, findsNothing);
      expect(showHistory.hitTestable(), findsOneWidget);
      await t.tap(showHistory);
      await t.pumpAndSettle();
      final preview = find.byKey(
        const ValueKey('conversation-history-preview'),
      );
      Finder mark(int index) => find.byKey(
        ValueKey<(String, Object)>((
          'history-mark',
          ValueKey<(String, Object)>(('user', 'q$index')),
        )),
      );
      expect(t.getRect(rail).left, 0);
      expect(mark(16), findsOneWidget);
      expect(mark(15), findsNothing);
      final hover = await t.createGesture(kind: PointerDeviceKind.mouse);
      await hover.addPointer(location: t.getCenter(mark(23)));
      await t.pump();
      expect(t.widget<Text>(preview).data, '提问 23');
      await hover.moveTo(t.getCenter(_input));
      await hover.removePointer();
      await t.pump();
      expect(preview, findsNothing);

      final hold = await t.startGesture(t.getCenter(mark(19)));
      await t.pump(const Duration(milliseconds: 500));
      expect(t.widget<Text>(preview).data, '提问 19');
      await hold.up();
      await t.pumpAndSettle();
      expect(_icon('回到最新消息'), findsNothing);

      final up = await t.startGesture(t.getCenter(mark(19)));
      await up.moveTo(t.getRect(rail).topCenter + const Offset(0, 2));
      await t.pump(const Duration(milliseconds: 500));
      final older = t.widget<Text>(preview).data!;
      expect(int.parse(older.split(' ').last), lessThan(16));
      await up.up();
      await t.pumpAndSettle();
      final target = find.widgetWithText(SelectableText, older);
      expect(target.hitTestable(), findsOneWidget);
      expect(t.getTopLeft(target).dy, lessThan(125));
      expect(_icon('回到最新消息').hitTestable(), findsOneWidget);

      final down = await t.startGesture(t.getCenter(rail));
      await down.moveTo(t.getRect(rail).bottomCenter - const Offset(0, 2));
      await t.pump(const Duration(milliseconds: 500));
      final newer = t.widget<Text>(preview).data!;
      expect(
        int.parse(newer.split(' ').last),
        greaterThan(int.parse(older.split(' ').last)),
      );
      await down.up();
      await t.pumpAndSettle();
      expect(
        find.widgetWithText(SelectableText, newer).hitTestable(),
        findsOneWidget,
      );
      final selected = find.widgetWithText(SelectableText, newer);
      final anchoredTop = t.getTopLeft(selected).dy;
      await t.tap(hideHistory);
      await t.pumpAndSettle();
      expect(rail, findsNothing);
      expect(showHistory.hitTestable(), findsOneWidget);
      expect(selected.hitTestable(), findsOneWidget);
      expect(t.getTopLeft(selected).dy, anchoredTop);
      expect(_icon('回到最新消息').hitTestable(), findsOneWidget);
      expect(submission.draft, '未发送的草稿');
      await t.tap(showHistory);
      await t.pumpAndSettle();
      expect(rail, findsOneWidget);
      expect(hideHistory.hitTestable(), findsOneWidget);
      expect(t.getTopLeft(selected).dy, anchoredTop);

      await t.tap(_icon('全屏阅读'));
      await t.pumpAndSettle();
      expect(_icon('退出全屏阅读').hitTestable(), findsOneWidget);
      expect(_input, findsNothing);
      expect(rail, findsNothing);
      expect(t.getTopLeft(selected).dy, anchoredTop);
      expect(_icon('回到最新消息').hitTestable(), findsOneWidget);
      await t.tap(_icon('退出全屏阅读'));
      await t.pumpAndSettle();
      expect(rail, findsOneWidget);
      expect(t.getTopLeft(selected).dy, anchoredTop);
      expect(_editor(t).controller.text, '未发送的草稿');

      await t.tap(_icon('回到最新消息'));
      await t.pumpAndSettle();
      expect(mark(25), findsOneWidget);
      expect(_icon('回到最新消息'), findsNothing);
      expect(submission.draft, '未发送的草稿');
    },
  );

  testWidgets('history marks can load earlier messages on a legacy node', (
    t,
  ) async {
    _display(t, const Size(320, 568), scale: 2);
    const recent = {'role': 'user', 'entryId': 'recent', 'content': '最近的提问'};
    const older = {'role': 'user', 'entryId': 'older', 'content': '很早的提问'};
    final node = _Node()..frame = _snapshot(hasMore: true, messages: [recent]);
    await _open(t, node);
    await t.pumpAndSettle();
    node.frame = _snapshot(messages: [older, recent]);
    await t.tap(_icon('显示历史消息导航'));
    await t.pumpAndSettle();
    await t.tap(find.byTooltip('更早的提问'));
    await t.pumpAndSettle();
    expect(node.snapshotLimits, [80, 180]);
    final mark = find.byKey(
      const ValueKey<(String, Object)>((
        'history-mark',
        ValueKey<(String, Object)>(('user', 'older')),
      )),
    );
    await t.tap(mark);
    await t.pumpAndSettle();
    expect(
      find.widgetWithText(SelectableText, '很早的提问').hitTestable(),
      findsOneWidget,
    );
    expect(t.takeException(), isNull);
  });

  testWidgets('the header opens a floating conversation node panel', (t) async {
    final node = _Node();
    await _open(t, node);
    await t.pumpAndSettle();
    final address = _icon('会话节点 ${node.origin.authority}');
    expect(address.hitTestable(), findsOneWidget);
    expect(t.getRect(address).top, lessThan(t.getRect(_send).top));
    expect(
      t.getRect(find.byTooltip('已连接')).top,
      lessThan(t.getRect(_send).top),
    );
    await t.tap(address);
    await t.pumpAndSettle();
    expect(find.text('会话节点'), findsOneWidget);
    expect(find.text(node.origin.toString()), findsOneWidget);
    expect(find.text(node.nodeId), findsOneWidget);
  });

  testWidgets(
    'the footer shows the latest assistant usage without runtime stats',
    (t) async {
      final node = _Node()
        ..frame = _snapshot(
          messages: [
            {
              'role': 'assistant',
              'content': 'Earlier answer',
              'usage': {'input': 99},
            },
            {
              'role': 'assistant',
              'content': 'Latest answer',
              'usage': {
                'input': 100,
                'output': 25,
                'cacheRead': 400,
                'cacheWrite': 10,
                'cacheName': 'Prompt cache',
              },
            },
          ],
        );
      await _open(t, node);
      await t.pumpAndSettle();
      final input = find.byTooltip('输入 510 Token');
      final output = find.byTooltip('输出 25 Token');
      final cache = find.byTooltip('缓存 Prompt cache\n缓存命中率 78.4%');
      final contextUsage = find.byTooltip('上下文用量未报告');
      expect(find.text('510'), findsOneWidget);
      expect(find.text('25'), findsOneWidget);
      expect(find.text('78%'), findsOneWidget);
      for (final metric in [input, output, cache, contextUsage]) {
        expect(metric.hitTestable(), findsOneWidget);
        expect(t.getCenter(metric).dy, t.getCenter(input).dy);
      }
      expect(find.text('缓存 Prompt cache'), findsNothing);
    },
  );

  testWidgets('the footer labels an observed duration as the latest run', (
    t,
  ) async {
    final node = _Node();
    await _open(t, node);
    await t.pumpAndSettle();
    final timing = find.byWidgetPredicate(
      (widget) =>
          widget is Tooltip && widget.message?.startsWith('最近一轮耗时') == true,
    );
    expect(timing, findsNothing);
    node.emit('agent_start', 8);
    await t.pump();
    node.emit('agent_settled', 9, {'outcome': 'completed'});
    await t.pumpAndSettle();
    expect(timing, findsOneWidget);
    expect(t.widget<Tooltip>(timing).message, contains('本机观测'));
    expect(t.getRect(timing).top, greaterThan(t.getRect(_send).bottom));
  });

  testWidgets(
    'runtime controls stay inside the composer with a narrow keyboard',
    (t) async {
      _display(t, const Size(320, 568), scale: 2);
      final node = _Node()
        ..commands = {
          'prompt',
          'abort',
          'get_state',
          'get_available_models',
          'set_model',
          'get_available_thinking_levels',
          'set_thinking_level',
        };
      await _open(t, node, draft: '待发送的消息');
      await t.showKeyboard(_input);
      t.state<EditableTextState>(find.byType(EditableText)).hideToolbar();
      t.view.viewInsets = const FakeViewPadding(bottom: 248);
      await t.pumpAndSettle();
      final model = find.byTooltip('选择模型');
      final thinking = find.byTooltip('选择思考等级');
      expect(t.getRect(_icon('添加附件')).left, lessThan(40));
      expect(model.hitTestable(), findsOneWidget);
      expect(thinking.hitTestable(), findsOneWidget);
      expect(t.getCenter(model).dy, t.getCenter(_send).dy);
      expect(t.getCenter(thinking).dy, t.getCenter(_send).dy);
      expect(t.getRect(model).bottom, lessThanOrEqualTo(320));
      expect(_send.hitTestable(), findsOneWidget);
      expect(t.takeException(), isNull);

      node.emit('agent_start', 8);
      await t.pumpAndSettle();
      final initial = _waitingDots(t);
      await t.pump(const Duration(milliseconds: 240));
      expect(_waitingDots(t), isNot(initial));
      for (final control in [model, thinking]) {
        final button = find.descendant(
          of: control,
          matching: find.byType(TextButton),
        );
        expect(t.widget<TextButton>(button).onPressed, isNotNull);
      }
      expect(_stop.hitTestable(), findsOneWidget);
    },
  );

  for (final applied in [true, false]) {
    testWidgets('running settings apply in order with readback ($applied)', (
      t,
    ) async {
      final node = _Node()
        ..frame = _snapshot(status: 'running')
        ..commands = {
          'prompt',
          'abort',
          'get_state',
          'get_available_models',
          'set_model',
          'get_available_thinking_levels',
          'set_thinking_level',
        }
        ..acceptModel = applied;
      final submission = await _open(t, node, draft: '保留的草稿');
      await t.pumpAndSettle();
      await t.tap(find.byTooltip('选择模型'));
      await t.pumpAndSettle();
      await t.tap(find.text('第二个模型'));
      await t.pumpAndSettle();
      await t.tap(find.byTooltip('选择思考等级'));
      await t.pumpAndSettle();
      await t.tap(find.text('高'));
      await t.pumpAndSettle();
      expect(node.configWrites, isEmpty);
      expect(submission.draft, '保留的草稿');

      node.emit('agent_settled', 8);
      await t.pumpAndSettle();
      expect(node.configWrites, ['provider-b/shared', if (applied) 'high']);
      expect(node.prompts, isEmpty);
      expect(_enabled(t, _send), applied);
      if (!applied) {
        node.selectedModel = node.availableModels.last;
        await t.tap(find.byTooltip('核对当前配置'));
        await t.pumpAndSettle();
        expect(node.configWrites, ['provider-b/shared', 'high']);
        expect(_enabled(t, _send), isTrue);
      }
      expect(submission.draft, '保留的草稿');
    });
  }

  testWidgets(
    'discarding a pending model leaves the active run and draft alone',
    (t) async {
      final node = _Node()
        ..frame = _snapshot(status: 'running')
        ..commands = {
          'prompt',
          'abort',
          'get_state',
          'get_available_models',
          'set_model',
        };
      final submission = await _open(t, node, draft: '原有草稿');
      await t.pumpAndSettle();
      await t.tap(find.byTooltip('选择模型'));
      await t.pumpAndSettle();
      await t.tap(find.text('第二个模型'));
      await t.pumpAndSettle();
      expect(find.text('配置待应用 · 会话空闲后生效'), findsOneWidget);
      await t.tap(find.byTooltip('选择模型'));
      await t.pumpAndSettle();
      await t.tap(find.text('取消待应用设置'));
      await t.pumpAndSettle();
      node.emit('agent_settled', 8);
      await t.pumpAndSettle();
      expect(node.configWrites, isEmpty);
      expect(submission.draft, '原有草稿');
      expect(_enabled(t, _send), isTrue);
    },
  );

  testWidgets('tool details open immediately below a stationary title', (
    t,
  ) async {
    _display(t, const Size(390, 780), scale: 1);
    final node = _Node()
      ..frame = _snapshot(
        messages: [
          for (var i = 0; i < 18; i++) {'role': 'user', 'content': '较早消息 $i'},
          _toolResult('a', 'read'),
          for (var i = 0; i < 4; i++) {'role': 'user', 'content': '较新消息 $i'},
        ],
      );
    await _open(t, node);
    await t.pumpAndSettle();
    final title = find.text('read');
    final detail = find.text('工具输出 a');
    expect(title.hitTestable(), findsOneWidget);
    final top = t.getTopLeft(title).dy;
    await t.tap(title);
    await t.pump();
    await t.pump();
    expect(t.getTopLeft(title).dy, closeTo(top, 1));
    expect(detail.hitTestable(), findsOneWidget);
    expect(t.getTopLeft(detail).dy, greaterThan(t.getBottomLeft(title).dy));
    await t.tap(title);
    await t.pump();
    await t.pump();
    expect(detail, findsNothing);
    expect(t.getTopLeft(title).dy, closeTo(top, 1));
  });

  testWidgets('the latest tool makes room above the composer for details', (
    t,
  ) async {
    _display(t, const Size(390, 780), scale: 1);
    final node = _Node()
      ..frame = _snapshot(
        messages: [
          for (var i = 0; i < 18; i++) {'role': 'user', 'content': '较早消息 $i'},
          _toolResult('a', 'read'),
        ],
      );
    await _open(t, node);
    await t.pumpAndSettle();
    final title = find.text('read');
    await t.tap(title);
    await t.pumpAndSettle();
    final result = find.text('工具输出 a');
    expect(title.hitTestable(), findsOneWidget);
    expect(result.hitTestable(), findsOneWidget);
    expect(t.getTopLeft(result).dy, greaterThan(t.getBottomLeft(title).dy));
    expect(
      t.getBottomLeft(result).dy,
      lessThan(t.getTopLeft(find.byType(WorkComposerFrame)).dy),
    );
  });

  testWidgets('collapsed tool groups reveal their rows below the title', (
    t,
  ) async {
    _display(t, const Size(390, 780), scale: 1);
    final aggregate = ValueNotifier(true);
    addTearDown(aggregate.dispose);
    final node = _Node()
      ..frame = _snapshot(
        messages: [
          for (var i = 0; i < 18; i++) {'role': 'user', 'content': '较早消息 $i'},
          _toolResult('a', 'read'),
          _toolResult('b', 'edit'),
          for (var i = 0; i < 4; i++) {'role': 'user', 'content': '较新消息 $i'},
        ],
      );
    await _open(t, node, aggregateTools: aggregate);
    await t.pumpAndSettle();
    final title = find.text('工具过程 · 2 项');
    expect(title.hitTestable(), findsOneWidget);
    final top = t.getTopLeft(title).dy;
    await t.tap(title);
    await t.pumpAndSettle();
    expect(t.getTopLeft(title).dy, closeTo(top, 1));
    final read = find.text('read');
    final edit = find.text('edit');
    expect(read.hitTestable(), findsOneWidget);
    expect(edit.hitTestable(), findsOneWidget);
    expect(t.getTopLeft(read).dy, greaterThan(t.getBottomLeft(title).dy));
    expect(t.getTopLeft(edit).dy, greaterThan(t.getBottomLeft(read).dy));
  });

  testWidgets('a live tool group stays closed and labels partial duration', (
    t,
  ) async {
    _display(t, const Size(320, 568), scale: 2);
    final node = _Node()
      ..frame = _snapshot(
        messages: [
          {
            ..._toolResult('a', 'read'),
            'webTiming': {'running': false, 'elapsedMs': 500},
          },
        ],
      );
    await _open(t, node);
    node.emit('agent_start', 8);
    node.emit('tool_execution_start', 9, {
      'toolCallId': 'b',
      'toolName': 'bash',
    });
    await t.pumpAndSettle();
    expect(find.text('工具过程 · 2 项').hitTestable(), findsOneWidget);
    expect(find.text('read'), findsNothing);
    expect(find.text('bash'), findsNothing);
    expect(find.text('0.5s+').hitTestable(), findsOneWidget);
    expect(find.byTooltip('工具运行中'), findsOneWidget);
    node.emit('tool_execution_end', 10, {
      'toolCallId': 'b',
      'webTiming': {'running': false, 'elapsedMs': 1000},
    });
    await t.pumpAndSettle();
    expect(find.text('1.5s').hitTestable(), findsOneWidget);
    expect(find.byTooltip('工具运行中'), findsNothing);
    expect(find.text('bash'), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('grouped tools preserve message boundaries and toggle live', (
    t,
  ) async {
    final aggregate = ValueNotifier(false);
    addTearDown(aggregate.dispose);
    _display(t, const Size(380, 1100), scale: 1.4);
    final node = _Node()
      ..frame = _snapshot(
        messages: [
          _saved,
          _toolResult('a', 'read'),
          _toolResult('b', 'edit'),
          const {'role': 'assistant', 'content': '中间回复'},
          _toolResult('c', 'write'),
          _toolResult('d', 'bash', failed: true),
          const {'role': 'assistant', 'content': '最新回复'},
        ],
      );
    await _open(t, node, aggregateTools: aggregate);
    await t.pumpAndSettle();
    final group = find.text('工具过程 · 2 项');
    expect(group, findsNothing);
    expect(find.text('read'), findsOneWidget);
    expect(find.text('edit'), findsOneWidget);

    aggregate.value = true;
    await t.pumpAndSettle();
    expect(group, findsNWidgets(2));
    expect(find.text('中间回复'), findsOneWidget);
    expect(find.text('最新回复'), findsOneWidget);
    expect(find.byTooltip('有未成功的工具'), findsOneWidget);
    expect(find.text('read'), findsNothing);
    expect(find.text('edit'), findsNothing);
    expect(find.text('write'), findsNothing);
    expect(find.text('bash'), findsNothing);
    await t.tap(group.first);
    await t.pumpAndSettle();
    expect(find.text('bash'), findsOneWidget);
    await t.tap(group.last);
    await t.pumpAndSettle();
    expect(find.text('read'), findsOneWidget);
    expect(find.text('edit'), findsOneWidget);

    await t.pumpWidget(const SizedBox.shrink());
    await _open(t, _Node()..frame = node.frame, aggregateTools: aggregate);
    await t.pumpAndSettle();
    expect(group, findsNWidgets(2));
    expect(find.text('read'), findsNothing);
    expect(find.text('bash'), findsNothing);
    aggregate.value = false;
    await t.pumpAndSettle();
    expect(group, findsNothing);
    expect(find.text('read'), findsOneWidget);
    expect(find.text('bash'), findsOneWidget);
  });

  testWidgets(
    'explicit continue creates a user turn after failure without a recovery queue',
    (t) async {
      final node = _Node();
      final submission = await _open(t, node);
      await t.pumpAndSettle();
      node.emit('agent_start', 8);
      node.emit('agent_settled', 9, {'outcome': 'failed', 'error': '执行失败，请重试'});
      await t.pumpAndSettle();
      await _expectNotice(t, '执行失败，请重试');
      expect(_enabled(t, _icon('继续')), isTrue);
      await t.tap(_icon('继续'));
      await t.pumpAndSettle();
      expect(node.prompts, ['请继续。']);
      expect(submission.draft, isEmpty);
      node.emit('agent_start', 10);
      node.emit('agent_settled', 11, {'outcome': 'completed'});
      await t.pumpAndSettle();
      expect(_icon('继续'), findsNothing);
    },
  );

  testWidgets('the paperclip opens the app panel before selecting a file', (
    t,
  ) async {
    final node = _Node();
    final submission = await _open(t, node);
    final picker = _picker('checks.txt', 'lint passed');
    _clipboard(
      t,
      () => throw StateError('A file picker must not read the clipboard.'),
    );
    await t.tap(_icon('添加附件'));
    await t.pumpAndSettle();
    expect(find.byType(WorkPanel), findsOneWidget);
    expect(picker.openCount, 0);
    await t.tap(find.text('选择文件'));
    expect(picker.openCount, 1);
    await t.pumpAndSettle();
    expect(
      find.descendant(
        of: find.byType(WorkPanel),
        matching: find.text('checks.txt'),
      ),
      findsOneWidget,
    );
    await t.tap(_icon('关闭'));
    await t.pumpAndSettle();
    expect(find.text('checks.txt'), findsOneWidget);
    expect(node.prompts, isEmpty);
    expect(_enabled(t, _send), isTrue);
    await t.tap(_send);
    await t.pumpAndSettle();
    expect(node.prompts, ['[附件：checks.txt]\nlint passed']);
    expect(submission.draft, isEmpty);
    expect(find.text('checks.txt'), findsNothing);
  });

  testWidgets('failed send retains the attachment through the compact editor', (
    t,
  ) async {
    _display(t, const Size(320, 510), scale: 2);
    final node = _Node()..promptFailure = const NodeException('节点拒绝发送');
    await _open(t, node, draft: '检查');
    _picker('notes.md', '# 备注');
    t.view.viewInsets = const FakeViewPadding(bottom: 270);
    await t.pumpAndSettle();
    await t.tap(_icon('添加附件'));
    await t.pumpAndSettle();
    await t.tap(find.text('选择文件'));
    await t.pumpAndSettle();
    await t.tap(_icon('关闭'));
    await t.pumpAndSettle();
    expect(_send.hitTestable(), findsOneWidget);
    await t.tap(_send);
    await t.pumpAndSettle();
    expect(node.prompts, ['检查\n[附件：notes.md]\n# 备注']);
    await t.tap(_icon('添加附件'));
    await t.pumpAndSettle();
    expect(find.text('notes.md'), findsOneWidget);
    await t.tap(_icon('移除 notes.md'));
    await t.pumpAndSettle();
    expect(find.text('notes.md'), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('canceling the file picker keeps the saved draft', (t) async {
    final submission = await _open(t, _Node(), draft: '已有草稿');
    final picker = _picker();
    await t.tap(_icon('添加附件'));
    await t.pumpAndSettle();
    await t.tap(find.text('选择文件'));
    await t.pumpAndSettle();
    expect(picker.openCount, 1);
    expect(find.byType(WorkPanel), findsOneWidget);
    await t.tap(_icon('关闭'));
    await t.pumpAndSettle();
    expect(submission.draft, '已有草稿');
    expect(_enabled(t, _send), isTrue);
  });

  testWidgets(
    'ordinary Paste replaces selected text without creating an attachment',
    (t) async {
      final submission = await _open(t, _Node(), draft: 'one two');
      _clipboard(t, () => []);
      final messenger = t.binding.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        return switch (call.method) {
          'Clipboard.getData' => {'text': 'three'},
          'Clipboard.hasStrings' => {'value': true},
          _ => null,
        };
      });
      addTearDown(
        () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
      );
      await t.showKeyboard(_input);
      _editor(t).controller.selection = const TextSelection(
        baseOffset: 4,
        extentOffset: 7,
      );
      await _pasteShortcut(t);
      await t.pumpAndSettle();
      expect(submission.draft, 'one three');
      expect(find.byTooltip('移除 three'), findsNothing);
    },
  );

  testWidgets('PNG paste is retained when the session lacks image support', (
    t,
  ) async {
    final node = _Node();
    await _open(t, node);
    _clipboard(
      t,
      () => [
        {'name': 'clip.png', 'bytes': base64Decode(_pixel)},
      ],
    );
    await _pasteImage(t);
    expect(find.text('clip.png'), findsOneWidget);
    await t.tap(_send);
    await t.pumpAndSettle();
    expect(node.prompts, isEmpty);
    await _expectNotice(t, '当前会话不支持发送图片。请移除图片或切换会话。');
    expect(find.text('clip.png'), findsOneWidget);
  });

  testWidgets('clipboard images are sent as ordered content blocks', (t) async {
    final node = _Node()..imagePrompts = true;
    await _open(t, node, draft: '截图');
    _clipboard(
      t,
      () => [
        {'name': 'clip.png', 'bytes': base64Decode(_pixel)},
        {'name': 'build.txt', 'bytes': Uint8List.fromList(utf8.encode('OK'))},
      ],
    );
    await _pasteImage(t, shortcut: true);
    expect(find.text('clip.png'), findsOneWidget);
    await t.tap(_send);
    await t.pumpAndSettle();
    expect(node.prompts, isEmpty);
    final (text, images) = node.imageRequests.single;
    expect(text, '截图\n[附件：build.txt]\nOK');
    expect(images, [
      {'type': 'image', 'mimeType': 'image/png', 'data': _pixel},
    ]);
    expect(find.text('clip.png'), findsNothing);
  });

  testWidgets('047 initial history loading gates refresh and send', (t) async {
    final node = _Node()..snapshotRequest = Completer<SessionSnapshot>();
    await _open(t, node, draft: '保留草稿');
    expect(find.byTooltip('正在同步…'), findsOneWidget);
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    expect(find.text('此会话暂无消息'), findsNothing);
    expect(_enabled(t, _icon('重新同步')), isFalse);
    expect(_enabled(t, _send), isFalse);
    node.snapshotRequest!.complete(node.frame);
    await t.pumpAndSettle();
  });

  testWidgets('048 completed empty history has its own connected state', (
    t,
  ) async {
    await _open(t, _Node());
    expect(find.text('此会话暂无消息'), findsOneWidget);
    expect(find.byTooltip('已连接'), findsOneWidget);
    expect(find.byType(CircularProgressIndicator), findsNothing);
  });

  testWidgets('049 an empty limited page still loads older history', (t) async {
    final cleanup = Completer<void>();
    final node = _Node()
      ..frame = _snapshot(hasMore: true)
      ..nextStreamCleanup = cleanup;
    await _open(t, node);
    final previous = node.stream!;
    final earlier = find.text('加载更早的消息');
    expect(earlier.hitTestable(), findsOneWidget);
    node.frame = _snapshot(messages: [_saved]);
    try {
      await t.tap(earlier);
      await t.pumpAndSettle();
      expect(previous.hasListener, isFalse);
      expect(node.stream, isNot(same(previous)));
      expect(node.snapshotLimits, [80, 180]);
      expect(node.afterSequences, [7, 7]);
      expect(find.text(_saved['content']!), findsOneWidget);
    } finally {
      cleanup.complete();
    }
    await t.pump();
  });

  testWidgets('pulling down at the old edge automatically loads one page', (
    t,
  ) async {
    final messages = [
      for (var i = 0; i < 45; i++)
        {'role': 'user', 'entryId': 'q$i', 'content': '历史 $i'},
    ];
    final node = _Node()
      ..frame = _snapshot(hasMore: true, messages: messages.sublist(15));
    final submission = await _open(t, node, draft: '保留草稿');
    await t.pumpAndSettle();
    final timeline = find.byType(ListView);
    final position = t
        .state<ScrollableState>(
          find
              .descendant(of: timeline, matching: find.byType(Scrollable))
              .first,
        )
        .position;
    expect(node.snapshotLimits, [80]);
    await t.drag(timeline, const Offset(0, -200));
    await t.pumpAndSettle();
    expect(node.snapshotLimits, [80]);

    final pending = Completer<SessionSnapshot>();
    node.snapshotRequest = pending;
    for (var i = 0; i < 12 && node.snapshotLimits.length == 1; i++) {
      await t.drag(timeline, const Offset(0, 400));
      await t.pump();
    }
    expect(node.snapshotLimits, [80, 180]);
    await t.drag(timeline, const Offset(0, 200));
    await t.pump();
    await t.pump(const Duration(seconds: 1));
    expect(position.outOfRange, isFalse);
    expect(node.snapshotLimits, [80, 180]);
    final previousOffset = position.pixels;
    pending.complete(_snapshot(messages: messages));
    await t.pumpAndSettle();
    expect(position.pixels, closeTo(previousOffset, 1));
    for (
      var i = 0;
      i < 12 && find.text('历史 0').hitTestable().evaluate().isEmpty;
      i++
    ) {
      await t.drag(timeline, const Offset(0, 400));
      await t.pumpAndSettle();
    }
    expect(find.text('历史 0').hitTestable(), findsOneWidget);
    expect(node.snapshotLimits, [80, 180]);
    expect(submission.draft, '保留草稿');
  });

  testWidgets('a short history can load older messages by pulling down', (
    t,
  ) async {
    final node = _Node()..frame = _snapshot(hasMore: true);
    await _open(t, node);
    await t.pumpAndSettle();
    node.frame = _snapshot(messages: [_saved]);
    await t.drag(find.byType(ListView), const Offset(0, 160));
    await t.pumpAndSettle();
    expect(node.snapshotLimits, [80, 180]);
    expect(find.text(_saved['content']!), findsOneWidget);
  });

  testWidgets('050 dragging saved history dismisses the draft keyboard', (
    t,
  ) async {
    final node = _Node()
      ..frame = _snapshot(
        messages: [
          for (var i = 0; i < 35; i++) {'role': 'user', 'content': '历史消息 $i'},
        ],
      );
    final submission = await _open(t, node, draft: '未发送');
    final latest = _icon('回到最新消息');
    expect(find.text('历史消息 34').hitTestable(), findsOneWidget);
    expect(latest, findsNothing);
    await t.showKeyboard(_input);
    await t.drag(find.byType(ListView), const Offset(0, 220));
    await t.pumpAndSettle();
    expect(_editor(t).focusNode.hasFocus, isFalse);
    expect(latest.hitTestable(), findsOneWidget);

    node.emit('message_end', 8, {
      'message': {'role': 'user', 'content': '最新收到的消息'},
    });
    await t.pumpAndSettle();
    expect(latest.hitTestable(), findsOneWidget);
    expect(find.text('最新收到的消息').hitTestable(), findsNothing);
    await t.tap(latest);
    await t.pumpAndSettle();
    expect(find.text('最新收到的消息').hitTestable(), findsOneWidget);
    expect(latest, findsNothing);
    expect(submission.draft, '未发送');
  });

  testWidgets('copy reply preserves the original Markdown and the draft', (
    t,
  ) async {
    const reply = '**检查完成**\n\n```sh\nflutter analyze\n```';
    String? copied;
    final messenger = t.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        copied = (call.arguments as Map)['text'] as String;
      }
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );
    final node = _Node()
      ..frame = _snapshot(
        messages: [
          {'role': 'assistant', 'content': reply},
        ],
      );
    final submission = await _open(t, node, draft: '后续问题');
    await t.tap(_icon('复制回复 Markdown'));
    await t.pumpAndSettle();
    expect(copied, reply);
    expect(find.text('已复制回复 Markdown'), findsOneWidget);
    expect(submission.draft, '后续问题');
    expect(node.prompts, isEmpty);
  });

  testWidgets('the overflow menu fits below the toolbar on a short screen', (
    t,
  ) async {
    _display(t, const Size(390, 340), scale: 2);
    t.view.padding = const FakeViewPadding(top: 24, bottom: 16);
    t.view.viewPadding = t.view.padding;
    addTearDown(t.view.resetPadding);
    addTearDown(t.view.resetViewPadding);
    final node = _Node()
      ..commands = {'prompt', 'abort', 'get_queue'}
      ..frame = _snapshot(messages: [_saved, _toolResult('a', 'read')]);
    final submission = await _open(t, node, draft: '保留草稿');
    await t.showKeyboard(_input);
    await t.pump();
    expect(_editor(t).focusNode.hasFocus, isTrue);

    final more = find.byTooltip('会话操作');
    final search = find.widgetWithText(PopupMenuItem<VoidCallback>, '搜索消息');
    await t.tap(more);
    await t.pumpAndSettle();
    expect(_editor(t).focusNode.hasFocus, isFalse);
    final menu = find.ancestor(of: search, matching: find.byType(Scrollable));
    final rect = t.getRect(menu);
    expect(
      rect.top,
      greaterThanOrEqualTo(t.getRect(find.byType(AppBar)).bottom),
    );
    expect(rect.bottom, lessThanOrEqualTo(324));
    final settings = find.widgetWithText(PopupMenuItem<VoidCallback>, '设置');
    await t.scrollUntilVisible(settings, 100, scrollable: menu);
    expect(settings.hitTestable(), findsOneWidget);

    await t.binding.handlePopRoute();
    await t.pumpAndSettle();
    await t.tap(more);
    await t.pumpAndSettle();
    await t.tap(search);
    await t.pumpAndSettle();
    expect(find.widgetWithText(WorkPanel, '搜索消息'), findsOneWidget);
    expect(find.byType(PopupMenuItem<VoidCallback>), findsNothing);
    expect(submission.draft, '保留草稿');
    expect(t.takeException(), isNull);
  });

  testWidgets(
    'message search opens a read-only result without moving the timeline',
    (t) async {
      final node = _Node()
        ..frame = _snapshot(
          messages: [
            {'role': 'assistant', 'content': '**检查完成**。编号 [Release-1]，请核对。'},
            for (var i = 0; i < 20; i++) {'role': 'user', 'content': '历史消息 $i'},
          ],
        );
      final submission = await _open(t, node, draft: '已有草稿');
      final latest = find.text('历史消息 19');
      expect(latest.hitTestable(), findsOneWidget);
      await t.tap(_icon('搜索消息'));
      await t.pumpAndSettle();
      final panel = find.byType(WorkPanel);
      final searchField = find.descendant(
        of: panel,
        matching: find.byType(TextField),
      );
      await t.enterText(searchField, '未知关键字');
      await t.pumpAndSettle();
      expect(find.text('已加载的消息中没有匹配结果。'), findsOneWidget);
      await t.enterText(searchField, ' [release-1] ');
      await t.pumpAndSettle();
      await t.tap(
        find.widgetWithText(WorkPanelAction, '**检查完成**。编号 [Release-1]，请核对。'),
      );
      await t.pumpAndSettle();
      expect(find.text('返回搜索结果'), findsOneWidget);
      expect(
        find.descendant(of: panel, matching: _icon('复制回复 Markdown')),
        findsOneWidget,
      );
      await t.tap(find.text('返回搜索结果'));
      await t.pumpAndSettle();
      expect(find.textContaining('Release-1'), findsOneWidget);
      await t.tap(_icon('关闭'));
      await t.pumpAndSettle();
      expect(latest.hitTestable(), findsOneWidget);
      expect(submission.draft, '已有草稿');
      expect(node.prompts, isEmpty);
    },
  );

  testWidgets('051 subscription handshake displays connecting and gates send', (
    t,
  ) async {
    final node = _Node()..autoSubscribe = false;
    await _open(t, node, draft: '待发送');
    expect(find.byTooltip('正在连接…'), findsOneWidget);
    expect(find.byTooltip('实时连接中断'), findsNothing);
    expect(_enabled(t, _send), isFalse);
    node.subscribe!();
    await t.pump();
    expect(_enabled(t, _send), isTrue);
  });

  testWidgets('052 live replay must reach the readback cursor before send', (
    t,
  ) async {
    final node = _Node()..summarySeq = 9;
    await _open(t, node, draft: '待发送');
    expect(find.byTooltip('正在追赶会话记录…'), findsOneWidget);
    node.emit('message_end', 8, {'message': _saved});
    await t.pump();
    expect(_enabled(t, _send), isFalse);
    node.emit('agent_settled', 9);
    await t.pump();
    expect(find.byTooltip('已连接'), findsOneWidget);
    expect(_enabled(t, _send), isTrue);
  });

  testWidgets('053 realtime loss retains the history and draft across retry', (
    t,
  ) async {
    _display(t, const Size(320, 568), scale: 2);
    final node = _Node()
      ..frame = _snapshot(status: 'running', messages: [_saved]);
    final submission = await _open(t, node, draft: '未发送');
    expect(find.byType(WorkRunningDot), findsOneWidget);
    node.stream!.addError(const NodeException('连接已断开'));
    await t.pump();
    expect(find.byTooltip('实时连接中断'), findsOneWidget);
    final offline = find.byType(WorkOfflineNotice);
    final reconnect = find.widgetWithText(TextButton, '重连');
    expect(
      find.widgetWithText(WorkOfflineNotice, '连接已断开').hitTestable(),
      findsOneWidget,
    );
    expect(reconnect.hitTestable(), findsOneWidget);
    expect(find.byType(WorkRunningDot), findsNothing);
    expect(find.text(_saved['content']!), findsOneWidget);
    expect(_enabled(t, _send), isFalse);
    final snapshot = Completer<SessionSnapshot>();
    node.snapshotRequest = snapshot;
    await t.tap(reconnect);
    await t.pump();
    expect(
      find.widgetWithText(WorkOfflineNotice, '正在重连…').hitTestable(),
      findsOneWidget,
    );
    expect(t.widget<TextButton>(reconnect).onPressed, isNull);
    node.frame = _snapshot(seq: 9, messages: [_saved]);
    node.autoSubscribe = false;
    snapshot.complete(node.frame);
    await t.pumpAndSettle();
    expect(offline.hitTestable(), findsOneWidget);
    expect(_enabled(t, _send), isFalse);
    node.subscribe!();
    await t.pumpAndSettle();
    expect(offline, findsNothing);
    expect(node.afterSequences, [7, 9]);
    expect(node.prompts, isEmpty);
    expect(find.text(_saved['content']!), findsOneWidget);
    expect(submission.draft, '未发送');
    expect(_enabled(t, _send), isTrue);
  });

  testWidgets('054 read-only access cannot submit an editable saved draft', (
    t,
  ) async {
    final node = _Node()..commands = {};
    final submission = await _open(t, node);
    expect(find.text('当前会话仅供查看'), findsOneWidget);
    await t.enterText(_input, '带走的草稿');
    await t.tap(_send, warnIfMissed: false);
    expect(node.prompts, isEmpty);
    expect(submission.draft, '带走的草稿');
  });

  testWidgets('055 input opens the keyboard on touch and has a 48dp target', (
    t,
  ) async {
    await _open(t, _Node());
    expect(_editor(t).focusNode.hasFocus, isFalse);
    expect(t.testTextInput.isVisible, isFalse);
    expect(t.getSize(_input).height, greaterThanOrEqualTo(48));
    await t.tap(_input);
    await t.pump();
    expect(_editor(t).focusNode.hasFocus, isTrue);
    expect(t.testTextInput.isVisible, isTrue);
  });

  testWidgets('056 IME newline keeps a long draft multiline and never sends', (
    t,
  ) async {
    final node = _Node();
    final submission = await _open(t, node);
    const text = '第一行\n第二行\n第三行\n第四行\n第五行\n第六行';
    await t.showKeyboard(_input);
    expect(
      t.testTextInput.setClientArgs!['inputAction'],
      'TextInputAction.newline',
    );
    t.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: text,
        selection: TextSelection.collapsed(offset: text.length),
      ),
    );
    await t.testTextInput.receiveAction(TextInputAction.newline);
    await t.pump();
    expect(submission.draft, text);
    expect(_editor(t).maxLines, 4);
    expect(_editor(t).focusNode.hasFocus, isTrue);
    expect(node.prompts, isEmpty);
  });

  testWidgets('057 send touch target dispatches once and keeps input focus', (
    t,
  ) async {
    final node = _Node()..promptRequest = Completer<void>();
    final submission = await _open(t, node, draft: '第一行\n第二行');
    await t.showKeyboard(_input);
    expect(t.getSize(_send).shortestSide, greaterThanOrEqualTo(48));
    await t.tapAt(t.getRect(_send).centerRight - const Offset(2, 0));
    await t.pump();
    expect(_enabled(t, _send), isFalse);
    await t.tap(_send, warnIfMissed: false);
    expect(node.prompts, ['第一行\n第二行']);
    expect(_editor(t).focusNode.hasFocus, isTrue);
    node.promptRequest!.complete();
    await t.pumpAndSettle();
    expect(submission.draft, isEmpty);
    expect(find.byTooltip('等待节点确认'), findsOneWidget);
  });

  testWidgets('sending returns to the latest message before and after echo', (
    t,
  ) async {
    const text = '同一条消息';
    final node = _Node()
      ..promptRequest = Completer<void>()
      ..frame = _snapshot(
        messages: [
          const {'role': 'user', 'entryId': 'earlier', 'content': text},
          for (var i = 0; i < 35; i++) {'role': 'user', 'content': '历史消息 $i'},
        ],
      );
    await _open(t, node, draft: text);
    await t.drag(find.byType(ListView), const Offset(0, 310));
    await t.pumpAndSettle();
    expect(_icon('回到最新消息'), findsOneWidget);
    await t.tap(_send);
    await t.pump();
    await t.pump();
    final bubble = find.widgetWithText(SelectableText, text);
    expect(bubble.hitTestable(), findsOneWidget);
    expect(_icon('回到最新消息'), findsNothing);
    node.promptRequest!.complete();
    await t.pumpAndSettle();
    expect(bubble.hitTestable(), findsOneWidget);
    node.emit('agent_start', 8);
    node.emit('message_end', 9, {
      'message': {'role': 'user', 'entryId': 'new', 'content': text},
    });
    await t.pump();
    await t.pump();
    expect(bubble, findsOneWidget);
    expect(bubble.hitTestable(), findsOneWidget);
    final tile = find.ancestor(
      of: bubble,
      matching: find.byType(ChatMessageTile),
    );
    expect(t.widget<ChatMessageTile>(tile).message.id, 'new');
  });

  testWidgets('the sent message stays visible above a landscape keyboard', (
    t,
  ) async {
    _display(t, const Size(568, 320), scale: 2);
    t.view.viewInsets = const FakeViewPadding(bottom: 132);
    final node = _Node()..promptRequest = Completer<void>();
    await _open(t, node, draft: '短消息');
    await t.showKeyboard(_input);
    await t.tap(_send);
    await t.pump();
    await t.pump();
    final bubble = find.widgetWithText(SelectableText, '短消息');
    expect(bubble.hitTestable(), findsOneWidget);
    expect(t.getRect(bubble).bottom, lessThan(t.getTopLeft(_input).dy));
    expect(_editor(t).focusNode.hasFocus, isTrue);
    node.promptRequest!.complete();
    await t.pumpAndSettle();
    expect(bubble.hitTestable(), findsOneWidget);
    node.emit('agent_start', 8);
    node.emit('message_end', 9, {
      'message': {'role': 'user', 'entryId': 'sent', 'content': '短消息'},
    });
    await t.pumpAndSettle();
    expect(bubble.hitTestable(), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('sent messages survive settlement when a node omits the echo', (
    t,
  ) async {
    const text = '发送记录';
    const reply = {'role': 'assistant', 'entryId': 'reply', 'content': '已收到'};
    const echo = {'role': 'user', 'entryId': 'new', 'content': text};
    final node = _Node();
    await _open(t, node, draft: text);
    await t.tap(_send);
    await t.pumpAndSettle();
    node.emit('agent_start', 8);
    node.frame = _snapshot(seq: 10, messages: [reply]);
    node.emit('message_end', 9, {'message': reply});
    node.emit('agent_settled', 10);
    await t.pumpAndSettle();
    final bubble = find.widgetWithText(SelectableText, text);
    expect(bubble.hitTestable(), findsOneWidget);
    expect(
      t.getTopLeft(bubble).dy,
      lessThan(t.getTopLeft(find.text('已收到')).dy),
    );

    await t.enterText(_input, text);
    await t.pump();
    expect(_enabled(t, _send), isTrue);
    await t.tap(_send);
    await t.pump();
    await t.pump();
    expect(node.prompts, [text, text]);
    expect(bubble, findsNWidgets(2));
    node.emit('agent_start', 11);
    node.frame = _snapshot(seq: 13, messages: [reply, echo]);
    node.emit('message_end', 12, {'message': echo});
    node.emit('agent_settled', 13);
    await t.pumpAndSettle();
    expect(bubble, findsNWidgets(2));
    final tiles = t.widgetList<ChatMessageTile>(
      find.ancestor(of: bubble, matching: find.byType(ChatMessageTile)),
    );
    expect(
      tiles.map((tile) => tile.message.id),
      unorderedEquals(['new', null]),
    );
  });

  testWidgets('resync only merges a matching message after the send anchor', (
    t,
  ) async {
    const text = '已提交的消息';
    const old = {'role': 'user', 'entryId': 'old', 'content': text};
    const anchor = {
      'role': 'assistant',
      'entryId': 'anchor',
      'content': '上一条回复',
    };
    const echo = {'role': 'user', 'entryId': 'echo', 'content': text};
    final node = _Node()..frame = _snapshot(messages: [anchor]);
    await _open(t, node, draft: text);
    await t.tap(_send);
    await t.pumpAndSettle();

    final tiles = find.byWidgetPredicate(
      (widget) => widget is ChatMessageTile && widget.message.text == text,
    );
    node.frame = _snapshot(seq: 8, messages: [old, anchor]);
    await t.tap(_icon('重新同步'));
    await t.pumpAndSettle();
    expect(
      t.widgetList<ChatMessageTile>(tiles).map((tile) => tile.message.id),
      unorderedEquals(['old', null]),
    );

    node.frame = _snapshot(seq: 9, messages: [old, anchor, echo]);
    await t.tap(_icon('重新同步'));
    await t.pumpAndSettle();
    expect(
      t.widgetList<ChatMessageTile>(tiles).map((tile) => tile.message.id),
      unorderedEquals(['old', 'echo']),
    );
  });

  testWidgets('058 Tab reaches Send and hardware activation submits', (
    t,
  ) async {
    final node = _Node();
    await _open(t, node, draft: '硬件键盘发送');
    await t.showKeyboard(_input);
    for (final label in ['添加附件', '发送消息']) {
      await t.sendKeyEvent(LogicalKeyboardKey.tab);
      await t.pump();
      final focusContext = FocusManager.instance.primaryFocus!.context!;
      expect(
        focusContext.findAncestorWidgetOfExactType<Tooltip>()?.message,
        label,
      );
    }
    await t.sendKeyEvent(LogicalKeyboardKey.space);
    await t.pumpAndSettle();
    expect(node.prompts, ['硬件键盘发送']);
  });

  testWidgets(
    '059 320dp at 200% keeps the composer focused above the keyboard',
    (t) async {
      _display(t, const Size(320, 568), scale: 2);
      final node = _Node();
      final submission = await _open(t, node);
      await t.enterText(_input, '第一行\n第二行\n第三行');
      t.view.viewInsets = const FakeViewPadding(bottom: 248);
      await t.pumpAndSettle();
      expect(
        t.getRect(find.byTooltip('输入 Token 未报告')).top,
        greaterThanOrEqualTo(t.getRect(_send).bottom),
      );
      expect(_editor(t).focusNode.hasFocus, isTrue);
      expect(submission.draft, '第一行\n第二行\n第三行');
      expect(_editor(t).maxLines, 2);
      expect(_send.hitTestable(), findsOneWidget);
      expect(t.getRect(_send).bottom, lessThanOrEqualTo(320));
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    '060 landscape notices open an icon and keep long details scrollable',
    (t) async {
      _display(t, const Size(568, 320), scale: 2);
      t.view.viewInsets = const FakeViewPadding(bottom: 132);
      final node = _Node()
        ..promptFailure = NodeException(
          List.filled(16, '操作被拒绝，请检查节点配置。').join(),
        );
      final submission = await _open(t, node, draft: '第一行\n第二行\n第三行');
      await t.showKeyboard(_input);
      await t.tap(_send);
      await t.pumpAndSettle();
      expect(_notice.hitTestable(), findsOneWidget);
      expect(_send.hitTestable(), findsOneWidget);
      expect(_input.hitTestable(), findsOneWidget);
      expect(t.getCenter(_notice).dy, t.getCenter(_send).dy);
      expect(t.getRect(_send).bottom, lessThanOrEqualTo(188));
      expect(submission.draft, '第一行\n第二行\n第三行');
      await t.tap(_notice);
      await t.pumpAndSettle();
      final scrollable = find
          .descendant(
            of: find.byType(SingleChildScrollView),
            matching: find.byType(Scrollable),
          )
          .first;
      expect(
        t.state<ScrollableState>(scrollable).position.maxScrollExtent,
        greaterThan(0),
      );
      expect(find.text('关闭').hitTestable(), findsOneWidget);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    '061 stop is touchable, single-flight, and gated until settlement',
    (t) async {
      final node = _Node()
        ..frame = _snapshot(status: 'running')
        ..abortRequest = Completer<void>();
      await _open(t, node, draft: '下一条');
      final stopping = find.descendant(
        of: find.byTooltip('正在停止…'),
        matching: find.byKey(const ValueKey('waiting-dot-0')),
      );
      expect(find.byTooltip('运行中'), findsOneWidget);
      expect(find.byType(WorkRunningDot), findsOneWidget);
      final running = find.byTooltip('执行中');
      expect(running, findsOneWidget);
      expect(
        find.descendant(of: running, matching: find.byType(Icon)),
        findsNothing,
      );
      final composer = find.byType(WorkComposerFrame);
      expect(t.getRect(running).bottom, lessThan(t.getRect(composer).top));
      expect(t.getSize(_stop).shortestSide, greaterThanOrEqualTo(48));
      await t.tap(_stop);
      await t.pump();
      expect(stopping, findsOneWidget);
      expect(find.byType(WorkRunningDot), findsNothing);
      expect(find.byTooltip('执行中'), findsNothing);
      expect(_enabled(t, _stop), isFalse);
      final beforeResponse = _waitingDots(t);
      await t.pump(const Duration(milliseconds: 240));
      expect(_waitingDots(t), isNot(beforeResponse));
      await t.tap(_stop, warnIfMissed: false);
      expect(node.aborts, 1);
      node.abortRequest!.complete();
      await t.pumpAndSettle();
      expect(find.byTooltip('正在停止…'), findsNWidgets(2));
      expect(stopping, findsOneWidget);
      expect(_enabled(t, _stop), isFalse);
      final afterResponse = _waitingDots(t);
      await t.pump(const Duration(milliseconds: 240));
      expect(_waitingDots(t), isNot(afterResponse));
      node.emit('agent_settled', 8);
      await t.pumpAndSettle();
      expect(find.byTooltip('已连接'), findsOneWidget);
      expect(stopping, findsNothing);
      expect(find.byKey(const ValueKey('waiting-dot-0')), findsNothing);
      expect(_stop, findsNothing);
      expect(_enabled(t, _send), isTrue);
    },
  );

  testWidgets('a rejected stop returns to the running indicator', (t) async {
    final node = _Node()
      ..frame = _snapshot(status: 'running')
      ..abortRequest = Completer<void>();
    await _open(t, node);
    await t.tap(_stop);
    await t.pump();
    expect(find.byTooltip('正在停止…'), findsNWidgets(2));
    node.abortRequest!.completeError(const NodeException('节点拒绝停止。'));
    await t.pumpAndSettle();
    await _expectNotice(t, '节点拒绝停止。');
    expect(find.byTooltip('正在停止…'), findsNothing);
    expect(find.byTooltip('执行中'), findsOneWidget);
    expect(_enabled(t, _stop), isTrue);
  });

  testWidgets(
    '062 successful send leaves edits made during the request intact',
    (t) async {
      final node = _Node()..promptRequest = Completer<void>();
      final submission = await _open(t, node, draft: '原消息');
      await t.tap(_send);
      await t.enterText(_input, '新草稿');
      node.promptRequest!.complete();
      await t.pumpAndSettle();
      expect(node.prompts, ['原消息']);
      expect(submission.draft, '新草稿');
      expect(_editor(t).controller.text, '新草稿');
    },
  );

  testWidgets('063 definitive rejection retains the draft and allows a retry', (
    t,
  ) async {
    final node = _Node()..promptFailure = const NodeException('节点拒绝了会话操作。');
    final submission = await _open(t, node, draft: '原消息');
    await t.tap(_send);
    await t.pumpAndSettle();
    await _expectNotice(t, '节点拒绝了会话操作。');
    expect(submission.draft, '原消息');
    expect(find.widgetWithText(SelectableText, '原消息'), findsNothing);
    expect(_enabled(t, _send), isTrue);
  });

  testWidgets('064 sends once and confirms a lost receipt from the snapshot', (
    t,
  ) async {
    const text = '刚发送的消息';
    final old = {'role': 'user', 'entryId': 'old', 'content': text};
    final sent = {'role': 'user', 'entryId': 'new', 'content': text};
    final node = _Node()
      ..promptFailure = _unknown
      ..frame = _snapshot(messages: [old]);
    final submission = await _open(t, node, draft: text);
    await t.tap(_send);
    await t.pumpAndSettle();
    expect(find.byTooltip('正在确认消息…'), findsOneWidget);
    expect(_enabled(t, _send), isFalse);
    node.frame = _snapshot(seq: 8, messages: [old, sent]);
    await t.pump(const Duration(seconds: 1));
    await t.pumpAndSettle();
    expect(find.byTooltip('已连接'), findsOneWidget);
    expect(find.widgetWithText(SelectableText, text), findsNWidgets(2));
    expect(submission.draft, isEmpty);
    expect(node.prompts, [text]);
    expect(find.byType(Dialog), findsNothing);
  });

  testWidgets(
    '065 a missing echo preserves the draft and unlocks automatically',
    (t) async {
      _display(t, const Size(320, 568), scale: 2);
      t.view.viewInsets = const FakeViewPadding(bottom: 368);
      const text = '结果未知的草稿';
      final node = _Node()..promptFailure = _unknown;
      final submission = await _open(t, node, draft: text);
      await t.showKeyboard(_input);
      await t.tap(_send);
      await t.pumpAndSettle();
      expect(_enabled(t, _send), isFalse);
      await t.pump(const Duration(seconds: 1));
      await t.pumpAndSettle();
      expect(_enabled(t, _send), isTrue);
      expect(_input.hitTestable(), findsOneWidget);
      expect(find.widgetWithText(SelectableText, text), findsNothing);
      expect(submission.draft, text);
      expect(node.prompts, [text]);
      expect(find.byType(Dialog), findsNothing);
      expect(t.takeException(), isNull);
    },
  );

  testWidgets(
    'a live echo confirms a lost receipt while preserving later edits',
    (t) async {
      const text = '刚发送的消息';
      final node = _Node()..promptRequest = Completer<void>();
      final submission = await _open(t, node, draft: text);
      await t.tap(_send);
      await t.pump();
      await t.enterText(_input, '下一条草稿');
      node.emit('agent_start', 8);
      node.emit('message_end', 9, {
        'message': {'role': 'user', 'entryId': 'sent', 'content': text},
      });
      node.emit('agent_settled', 10);
      await t.pump();
      node.promptRequest!.completeError(_unknown);
      await t.pumpAndSettle();
      expect(_enabled(t, _send), isTrue);
      expect(submission.draft, '下一条草稿');
      expect(find.widgetWithText(SelectableText, text), findsOneWidget);
      expect(node.prompts, [text]);
      expect(node.snapshotLimits, [80]);
    },
  );

  testWidgets('follow-ups can return to the composer or run next', (t) async {
    final node = _Node()
      ..commands = {
        'prompt',
        'abort',
        'queue_message',
        'get_queue',
        'cancel_queued',
      }
      ..frame = _snapshot(status: 'running')
      ..queueItems = [_QueueItem('q1', '放回这一条'), _QueueItem('q2', '优先这一条')];
    final submission = await _open(t, node, draft: '原有草稿');
    await t.pumpAndSettle();
    expect(find.text('后续消息'), findsOneWidget);
    expect(
      t.getBottomLeft(find.text('后续消息')).dy,
      lessThan(t.getTopLeft(_input).dy),
    );

    await t.tap(_icon('放回草稿').first);
    await t.pumpAndSettle();
    expect(submission.draft, '原有草稿\n\n放回这一条');
    expect(_editor(t).controller.text, submission.draft);

    await t.tap(_icon('立即发送'));
    await t.pumpAndSettle();
    expect(node.cancelledEntries, ['q1', 'q2']);
    expect(node.queuedTexts, isEmpty);
    expect(node.prompts, isEmpty);
    expect(find.text('优先这一条 · 下一轮优先'), findsOneWidget);

    node.emit('agent_settled', 8);
    await t.pumpAndSettle();
    expect(node.prompts, ['优先这一条']);
    expect(submission.draft, '原有草稿\n\n放回这一条');
    expect(find.text('后续消息'), findsNothing);
  });

  testWidgets('Send now spins on the selected row during dispatch', (t) async {
    const text = '优先这一条';
    final node = _Node()
      ..commands = {'prompt', 'get_queue', 'cancel_queued'}
      ..frame = _snapshot(status: 'running')
      ..queueItems = [_QueueItem('q1', text), _QueueItem('q2', '稍后发送')]
      ..cancelRequest = Completer<void>()
      ..promptRequest = Completer<void>();
    await _open(t, node);
    await t.pumpAndSettle();

    final sendNow = _icon('立即发送');
    final sending = _icon('正在发送');
    final spinner = find.descendant(
      of: sending,
      matching: find.byType(CircularProgressIndicator),
    );
    final buttonSize = t.getSize(sendNow.first);
    await t.tap(sendNow.first);
    await t.pump();
    expect(node.cancelledEntries, ['q1']);
    expect(spinner, findsOneWidget);
    expect(t.getSize(sending), buttonSize);
    expect(sendNow, findsOneWidget);
    expect(_enabled(t, sending), isFalse);

    node.cancelRequest!.complete();
    await t.pumpAndSettle();
    expect(sending, findsNothing);
    expect(find.text('$text · 下一轮优先'), findsOneWidget);
    expect(node.prompts, isEmpty);

    node.emit('agent_settled', 8);
    await t.pump();
    expect(node.prompts, [text]);
    await t.pump();
    expect(spinner, findsOneWidget);
    expect(t.getSize(sending), buttonSize);
    expect(sendNow, findsOneWidget);

    node.promptRequest!.completeError(_unknown);
    await t.pumpAndSettle();
    expect(sending, findsNothing);
    expect(find.text('$text · 等待节点确认'), findsOneWidget);
    expect(_enabled(t, sendNow.first), isFalse);
  });

  testWidgets('a rejected priority follow-up remains available for retry', (
    t,
  ) async {
    final node = _Node()
      ..commands = {'prompt', 'get_queue', 'cancel_queued'}
      ..queueItems = [_QueueItem('q1', '重试这一条')]
      ..promptFailure = const NodeException('节点拒绝了会话操作。');
    await _open(t, node);
    await t.pumpAndSettle();
    await t.tap(_icon('立即发送'));
    await t.pumpAndSettle();
    expect(node.prompts, ['重试这一条']);
    expect(find.text('重试这一条 · 已暂停'), findsOneWidget);

    node.promptFailure = null;
    await t.tap(_icon('立即发送'));
    await t.pumpAndSettle();
    expect(node.cancelledEntries, ['q1']);
    expect(node.prompts, ['重试这一条', '重试这一条']);
    expect(find.text('后续消息'), findsNothing);
  });

  for (final accepted in [false, true]) {
    testWidgets(
      'uncertain queue submission checks new IDs (accepted: $accepted)',
      (t) async {
        const text = '排队的消息';
        final node = _Node()
          ..commands = {'prompt', 'abort', 'queue_message', 'get_queue'}
          ..frame = _snapshot(status: 'running')
          ..queueFailure = _unknown
          ..queueItems = [_QueueItem('old', text)];
        final submission = await _open(t, node, draft: text);
        await t.tap(_icon('加入消息队列'));
        await t.pumpAndSettle();
        if (accepted) node.queueItems.add(_QueueItem('new', text));
        await t.pump(const Duration(seconds: 1));
        await t.pumpAndSettle();
        expect(node.queuedTexts, [text]);
        expect(submission.draft, accepted ? '' : text);
        expect(submission.queueOutcomeUnknown, !accepted);
        if (!accepted) {
          node.emit('agent_settled', 8);
          await t.pumpAndSettle();
          expect(submission.queueOutcomeUnknown, isFalse);
          expect(_enabled(t, _send), isTrue);
          expect(submission.draft, text);
        }
        expect(find.byType(Dialog), findsNothing);
      },
    );
  }

  testWidgets(
    '066 selector sends its wire value and holds the reply lock after close',
    (t) async {
      final second = _dialog('second', 'confirm');
      final node = _Node()
        ..frame = _snapshot(
          status: 'awaiting_input',
          dialogs: [
            _dialog(
              'first',
              'selector',
              options: [
                {'title': '选第一项', 'name': 'wire-key'},
              ],
            ),
            second,
          ],
        )
        ..replyRequest = Completer<void>();
      await _open(t, node);
      final option = find.text('选第一项');
      await t.ensureVisible(option);
      await t.tap(option);
      await t.pump();
      final (id, value, cancelled) = node.replies.single;
      expect(id, 'first');
      expect(value, {
        'kind': 'selector',
        'values': ['wire-key'],
      });
      expect(cancelled, isFalse);
      node.emit('ui_dialog_closed', 8, {'requestId': 'first'});
      await t.pumpAndSettle();
      final confirm = find.widgetWithText(OutlinedButton, '确认');
      expect(t.widget<OutlinedButton>(confirm).onPressed, isNull);
      await t.tap(confirm, warnIfMissed: false);
      expect(node.replies, hasLength(1));
      node.frame = _snapshot(
        seq: 8,
        status: 'awaiting_input',
        dialogs: [second],
      );
      node.replyRequest!.complete();
      await t.pumpAndSettle();
      expect(t.widget<OutlinedButton>(confirm).onPressed, isNotNull);
    },
  );

  testWidgets(
    '067 negative confirmation and explicit cancellation stay distinct',
    (t) async {
      final node = _Node()
        ..frame = _snapshot(
          status: 'awaiting_input',
          dialogs: [_dialog('approval', 'confirm')],
        );
      await _open(t, node, draft: '暂缓发送');
      expect(find.byTooltip('等待回答'), findsOneWidget);
      expect(_send, findsNothing);
      node.frame = _snapshot(
        seq: 8,
        status: 'awaiting_input',
        dialogs: [_dialog('desktop', 'unsupported')],
      );
      await t.tap(find.text('拒绝'));
      await t.pumpAndSettle();
      expect(find.text('请在电脑上处理此请求。'), findsOneWidget);
      expect(find.text('确认'), findsNothing);
      node.frame = _snapshot(seq: 9);
      await t.tap(find.text('取消请求'));
      await t.pumpAndSettle();
      expect(node.replies, [
        ('approval', false, false),
        ('desktop', null, true),
      ]);
    },
  );

  testWidgets(
    '068 editor preserves a multiline reply and checks reply capability',
    (t) async {
      final node = _Node()
        ..canReply = false
        ..frame = _snapshot(
          status: 'awaiting_input',
          dialogs: [_dialog('editor', 'editor')],
        );
      await _open(t, node);
      final answer = find.widgetWithText(TextField, '回答');
      expect(t.widget<TextField>(answer).enabled, isFalse);
      node.canReply = true;
      await t.tap(_icon('重新同步'));
      await t.pumpAndSettle();
      expect(t.widget<TextField>(answer).enabled, isTrue);
      expect(find.text('提交回答'), findsNothing);
      const reply = '保留第一行\n也保留第二行';
      await t.enterText(answer, reply);
      await t.pump();
      final submit = find.text('提交回答');
      await t.ensureVisible(submit);
      node.frame = _snapshot(seq: 8);
      await t.tap(submit);
      await t.pumpAndSettle();
      final (id, value, cancelled) = node.replies.single;
      expect(id, 'editor');
      expect(value, {
        'kind': 'input',
        'text': reply,
        'value': reply,
        'values': [reply],
      });
      expect(cancelled, isFalse);
      expect(answer, findsNothing);
    },
  );
}

const _pixel =
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jD1sAAAAASUVORK5CYII=';

Future<void> _pasteImage(WidgetTester t, {bool shortcut = false}) async {
  if (shortcut) {
    await t.showKeyboard(_input);
  } else {
    await t.longPress(_input);
    await t.pumpAndSettle();
  }
  await t.runAsync(() async {
    if (shortcut) {
      await _pasteShortcut(t);
    } else {
      final paste = find.text('粘贴');
      expect(paste, findsOneWidget);
      expect(
        find.ancestor(of: paste, matching: find.byType(TextSelectionToolbar)),
        findsOneWidget,
      );
      expect(find.byType(AdaptiveTextSelectionToolbar), findsNothing);
      await t.tap(paste);
    }
    await t.pumpAndSettle();
    // The image descriptor completes outside widget-test fake time.
    for (
      var attempt = 0;
      attempt < 40 && find.text('clip.png').evaluate().isEmpty;
      attempt++
    ) {
      await Future<void>.delayed(const Duration(milliseconds: 10));
      await t.pump();
    }
  });
}

Future<void> _pasteShortcut(WidgetTester t) async {
  await t.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await t.sendKeyEvent(LogicalKeyboardKey.keyV);
  await t.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
}

_FilePicker _picker([String? name, String? content]) {
  final previous = FileSelectorPlatform.instance;
  final picker = _FilePicker([
    if (name != null)
      XFile.fromData(Uint8List.fromList(utf8.encode(content!)), path: name),
  ]);
  FileSelectorPlatform.instance = picker;
  addTearDown(() => FileSelectorPlatform.instance = previous);
  return picker;
}

class _FilePicker extends FileSelectorPlatform {
  _FilePicker(this.files);

  final List<XFile> files;
  int openCount = 0;

  @override
  Future<List<XFile>> openFiles({
    List<XTypeGroup>? acceptedTypeGroups,
    String? initialDirectory,
    String? confirmButtonText,
  }) async {
    openCount += 1;
    return files;
  }
}

void _clipboard(WidgetTester t, List<Json> Function() read) {
  const channel = MethodChannel('rpi_work/clipboard_attachments');
  final messenger = t.binding.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(channel, (call) async {
    expect(call.method, 'read');
    return read();
  });
  addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
}

EditableText _editor(WidgetTester t) => t.widget<EditableText>(
  find.descendant(of: _input, matching: find.byType(EditableText)),
);

bool _enabled(WidgetTester t, Finder button) =>
    t.widget<IconButton>(button).onPressed != null;

void _display(WidgetTester t, Size size, {required double scale}) {
  t.view.devicePixelRatio = 1;
  t.view.physicalSize = size;
  t.platformDispatcher.textScaleFactorTestValue = scale;
  addTearDown(t.view.resetDevicePixelRatio);
  addTearDown(t.view.resetPhysicalSize);
  addTearDown(t.view.resetViewInsets);
  addTearDown(t.platformDispatcher.clearTextScaleFactorTestValue);
}

Future<SessionSubmission> _open(
  WidgetTester t,
  _Node node, {
  String draft = '',
  ValueNotifier<bool>? aggregateTools,
}) async {
  final submission = SessionSubmission()..changeDraft(draft);
  addTearDown(() async {
    await t.pumpWidget(const SizedBox.shrink());
    await node.stream?.close();
    submission.dispose();
  });
  await t.pumpWidget(
    MaterialApp(
      locale: const Locale('zh', 'CN'),
      supportedLocales: const [Locale('zh', 'CN')],
      // Match the app's framework Material widgets and localizations.
      // ignore: deprecated_member_use
      localizationsDelegates: GlobalMaterialLocalizations.delegates,
      theme: workTheme(Brightness.light),
      home: ValueListenableBuilder(
        valueListenable: aggregateTools ?? const AlwaysStoppedAnimation(true),
        builder: (context, aggregate, _) => ConversationScreen(
          node: node,
          session: node.summary,
          submission: submission,
          close: () {},
          aggregateTools: aggregate,
          authorizationLost: () => fail('Unexpected authorization loss'),
        ),
      ),
    ),
  );
  await t.pump();
  return submission;
}

SessionSnapshot _snapshot({
  int seq = 7,
  String status = 'idle',
  List<Json> messages = const [],
  List<Json> dialogs = const [],
  bool hasMore = false,
}) => SessionSnapshot(
  sessionId: 'conversation',
  status: status,
  lastSeq: seq,
  messages: messages,
  events: const [],
  pendingDialogs: dialogs,
  hasMore: hasMore,
);

Json _toolResult(String id, String tool, {bool failed = false}) => {
  'role': 'toolResult',
  'toolCallId': id,
  'toolName': tool,
  'content': '工具输出 $id',
  'isError': failed,
};

Json _dialog(String id, String method, {List<Json>? options}) => {
  'requestId': id,
  'ui': {'method': method, 'title': '请求 $id', 'options': ?options},
};

class _QueueItem extends Fake implements QueuedMessage {
  _QueueItem(this.entryId, this.text);

  @override
  final String entryId;
  @override
  final String text;
  @override
  bool get isPending => true;
  @override
  bool get canEdit => true;
}

class _RuntimeModel extends Fake implements RuntimeModel {
  _RuntimeModel(this.provider, this.name);

  @override
  final String provider;
  @override
  final String name;
  @override
  String get id => 'shared';
}

class _RuntimeSummary extends Fake implements RuntimeSummary {
  _RuntimeSummary(this.model, this.thinkingLevel, this.busy);

  final RuntimeModel model;
  @override
  final String thinkingLevel;
  @override
  final bool busy;
  @override
  String get modelId => model.id;
  @override
  String get provider => model.provider;
  @override
  Json get stats => const {};
  @override
  Json get context => const {};
}

class _RuntimeConfiguration extends Fake implements RuntimeConfiguration {
  _RuntimeConfiguration(this.commands);

  @override
  final Set<String> commands;
  @override
  String get protocol => 'rpi';
}

class _Node extends Fake implements WorkNode {
  @override
  bool get keepsHistory => false;

  @override
  final origin = Uri.parse('https://workstation.example:13031');

  @override
  final nodeId = 'workstation-fixture';

  StreamController<WireEvent>? stream;
  Completer<void>? nextStreamCleanup;
  final afterSequences = <int>[];
  final snapshotLimits = <int?>[];
  final prompts = <String>[];
  final imageRequests = <(String, List<Json>)>[];
  final replies = <(String, Object?, bool)>[];
  int aborts = 0;
  int? summarySeq;
  Set<String> commands = {'prompt', 'abort'};
  bool canReply = true;
  bool imagePrompts = false;
  bool autoSubscribe = true;
  void Function()? subscribe;
  SessionSnapshot frame = _snapshot();
  Completer<SessionSnapshot>? snapshotRequest;
  Completer<void>? promptRequest;
  Completer<void>? cancelRequest;
  Completer<void>? abortRequest;
  Completer<void>? replyRequest;
  NodeException? promptFailure;
  NodeException? queueFailure;
  List<QueuedMessage> queueItems = [];
  final queuedTexts = <String>[];
  final cancelledEntries = <String>[];
  final availableModels = [
    _RuntimeModel('provider-a', '第一个模型'),
    _RuntimeModel('provider-b', '第二个模型'),
  ];
  late RuntimeModel selectedModel = availableModels.first;
  String selectedLevel = 'low';
  bool acceptModel = true;
  final configWrites = <String>[];

  @override
  Future<RuntimeConfiguration> runtimeConfiguration(String id) async =>
      _RuntimeConfiguration(commands);

  @override
  Future<RuntimeSummary> runtimeSummary(String id) async => _RuntimeSummary(
    selectedModel,
    selectedLevel,
    frame.status == 'running' && configWrites.isEmpty,
  );

  @override
  Future<List<RuntimeModel>> runtimeModels(String id) async => availableModels;

  @override
  Future<List<String>> runtimeThinkingLevels(String id) async => [
    'low',
    'high',
  ];

  @override
  Future<void> setRuntimeModel(String id, RuntimeModel model) async {
    configWrites.add('${model.provider}/${model.id}');
    if (acceptModel) selectedModel = model;
  }

  @override
  Future<void> setRuntimeThinking(String id, String level) async {
    configWrites.add(level);
    selectedLevel = level;
  }

  @override
  Future<List<QueuedMessage>> getQueue(String id) async => List.of(queueItems);

  @override
  Future<QueueCancellation> cancelQueued(String id, String entryId) async {
    cancelledEntries.add(entryId);
    if (cancelRequest case final request?) await request.future;
    queueItems.removeWhere((item) => item.entryId == entryId);
    return QueueCancellation.cancelled;
  }

  @override
  Future<bool> enqueueMessage(
    String id,
    String text, {
    String deliverAs = 'followUp',
  }) async {
    queuedTexts.add(text);
    if (queueFailure case final error?) throw error;
    return true;
  }

  SessionSummary get summary => SessionSummary(
    id: frame.sessionId,
    title: '会话标题',
    status: frame.status!,
    updatedAt: 0,
    lastSeq: summarySeq ?? frame.lastSeq,
    pinned: false,
    archived: false,
  );

  @override
  Future<SessionSummary> openSession(String id) async => summary;

  @override
  Future<SessionSummary> getSession(String id) async => summary;

  @override
  Future<SessionAccess> access(String id) async => SessionAccess(
    commands: commands,
    snapshotLimit: true,
    dialogReply: canReply,
    imagePrompts: imagePrompts,
  );

  @override
  Future<SessionSnapshot> snapshot(String id, {int? limit}) async {
    snapshotLimits.add(limit);
    return snapshotRequest?.future ?? frame;
  }

  @override
  Stream<WireEvent> events(
    String id, {
    required int afterSeq,
    void Function()? onSubscribed,
  }) {
    afterSequences.add(afterSeq);
    subscribe = onSubscribed;
    final cleanup = nextStreamCleanup;
    nextStreamCleanup = null;
    final controller = StreamController<WireEvent>(
      onListen: () {
        if (autoSubscribe && onSubscribed != null) {
          scheduleMicrotask(onSubscribed);
        }
      },
      onCancel: () => cleanup?.future ?? Future<void>.value(),
    );
    stream = controller;
    return controller.stream;
  }

  void emit(String type, int seq, [Json data = const {}]) =>
      stream!.add(WireEvent(type: type, seq: seq, data: data));

  @override
  Future<void> prompt(String id, String text) async {
    prompts.add(text);
    await promptRequest?.future;
    if (promptFailure case final error?) throw error;
  }

  @override
  Future<void> promptWithImages(
    String id,
    String text,
    List<Json> images,
  ) async {
    imageRequests.add((text, images));
  }

  @override
  Future<void> abort(String id) async {
    aborts++;
    await abortRequest?.future;
  }

  @override
  Future<void> respondToDialog(
    String id,
    String requestId, {
    Object? value,
    bool cancelled = false,
  }) async {
    replies.add((requestId, value, cancelled));
    await replyRequest?.future;
  }
}
