import 'dart:async';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/read_aloud.dart';
import 'package:work_mobile/src/node/work_node.dart';

const _channel = MethodChannel('rpi_work/reply_read_aloud');

final _requests = <Map<String, String>>[];
NodeException? _synthesisError;

Future<Uint8List> _synthesize(String text, String voice) async {
  _requests.add({'text': text, 'voice': voice});
  if (_synthesisError case final error?) throw error;
  return Uint8List.fromList([0x49, 0x44, 0x33]);
}

void main() {
  final calls = <MethodCall>[];
  final utterances = <Completer<bool>>[];
  var savedAutoRead = false;

  setUp(() {
    calls.clear();
    _requests.clear();
    _synthesisError = null;
    utterances.clear();
    savedAutoRead = false;
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(_channel, (call) async {
          calls.add(call);
          if (call.method == 'getAutoReadEnabled') return savedAutoRead;
          if (call.method == 'setAutoReadEnabled') {
            savedAutoRead = call.arguments['enabled'] as bool;
            return null;
          }
          if (call.method != 'play') return null;
          final utterance = Completer<bool>();
          utterances.add(utterance);
          return utterance.future;
        });
  });

  tearDown(() {
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(_channel, null);
  });

  testWidgets('reads rendered prose in bounded Chinese and English chunks', (
    tester,
  ) async {
    final long = List.filled(121, '𠀀').join();
    await tester.pumpWidget(
      _host(
        ReplyReadAloud(
          synthesize: _synthesize,
          text: '''# 你好！

Read **this** [guide](https://example.com), then <strong>continue</strong> <!-- hidden --> `inline`.

```sh
fenced-command
```

https://example.com/path

$long''',
        ),
      ),
    );
    expect(calls, isEmpty);
    await tester.tap(find.byTooltip('朗读'));
    await tester.pump();
    expect(find.byTooltip('停止朗读'), findsOneWidget);

    for (var index = 0; index < 4; index++) {
      expect(utterances, hasLength(index + 1));
      utterances[index].complete(true);
      await tester.pump();
    }
    expect(_requests, [
      {'text': '你好！', 'voice': 'zh-CN-XiaoxiaoNeural'},
      {'text': 'Read this guide, then continue.', 'voice': 'en-US-AriaNeural'},
      {'text': long.substring(0, 240), 'voice': 'zh-CN-XiaoxiaoNeural'},
      {'text': '𠀀', 'voice': 'zh-CN-XiaoxiaoNeural'},
    ]);
    expect(find.byTooltip('朗读'), findsOneWidget);
  });

  testWidgets('replaces and restarts playback despite late native callbacks', (
    tester,
  ) async {
    const first = ValueKey('first');
    const second = ValueKey('second');
    await tester.pumpWidget(
      _host(
        const Row(
          children: [
            ReplyReadAloud(
              synthesize: _synthesize,
              key: first,
              text: 'First. Follow-up.',
            ),
            ReplyReadAloud(
              synthesize: _synthesize,
              key: second,
              text: 'Second. Follow-up.',
            ),
          ],
        ),
      ),
    );
    await tester.tap(find.byKey(first));
    await tester.pump();
    await tester.tap(find.byKey(second));
    await tester.pump();
    await tester.tap(find.byKey(second));
    await tester.pump();
    await tester.tap(find.byKey(second));
    await tester.pump();

    utterances[0].complete(true);
    utterances[1].complete(true);
    await tester.pump();
    expect(find.byTooltip('停止朗读'), findsOneWidget);
    expect(calls.map((call) => call.method), [
      'play',
      'stop',
      'play',
      'stop',
      'play',
    ]);

    utterances[2].complete(true);
    await tester.pump();
    expect(_requests.last, {'text': 'Follow-up.', 'voice': 'en-US-AriaNeural'});
    utterances[3].complete(true);
    await tester.pump();
    expect(find.byTooltip('停止朗读'), findsNothing);
  });

  testWidgets('cancels on background and on disposal', (tester) async {
    await tester.pumpWidget(
      _host(const ReplyReadAloud(synthesize: _synthesize, text: 'One. Two.')),
    );
    await tester.tap(find.byTooltip('朗读'));
    await tester.pump();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    utterances[0].complete(true);
    await tester.pump();
    expect(calls.map((call) => call.method), ['play', 'stop']);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.tap(find.byTooltip('朗读'));
    await tester.pump();
    await tester.pumpWidget(const SizedBox.shrink());
    utterances[1].complete(true);
    await tester.pump();
    expect(calls.map((call) => call.method), ['play', 'stop', 'play', 'stop']);
  });

  testWidgets('keeps a playing list row alive while it scrolls away', (
    tester,
  ) async {
    final scroll = ScrollController();
    await tester.pumpWidget(
      _host(
        ListView.builder(
          controller: scroll,
          itemExtent: 100,
          itemCount: 50,
          itemBuilder: (_, index) => index == 0
              ? const Align(
                  child: ReplyReadAloud(
                    synthesize: _synthesize,
                    text: 'One. Two.',
                  ),
                )
              : Text('Row $index'),
        ),
      ),
    );
    await tester.tap(find.byTooltip('朗读'));
    await tester.pump();
    scroll.jumpTo(3000);
    await tester.pump();
    utterances.first.complete(true);
    await tester.pump();
    expect(calls.map((call) => call.method), ['play', 'play']);
    scroll.jumpTo(0);
    await tester.pump();
    expect(find.byTooltip('停止朗读'), findsOneWidget);
    utterances[1].complete(true);
    await tester.pump();
    await tester.pumpWidget(const SizedBox.shrink());
    scroll.dispose();
  });

  testWidgets('explains when the node needs a TTS upgrade', (tester) async {
    _synthesisError = const NodeException('No TTS endpoint', status: 404);
    await tester.pumpWidget(
      _host(const ReplyReadAloud(synthesize: _synthesize, text: '你好。')),
    );
    await tester.tap(find.byTooltip('朗读'));
    await tester.pump();
    expect(utterances, isEmpty);
    expect(find.textContaining('请更新桌面端或节点'), findsOneWidget);
    expect(find.byTooltip('朗读'), findsOneWidget);
  });

  testWidgets(
    'saves opt-in and shares playback and stops with manual controls',
    (tester) async {
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pumpWidget(
        _host(
          Builder(
            builder: (context) => Column(
              children: [
                const ReplyReadAloud(
                  synthesize: _synthesize,
                  text: 'Manual. Follow-up.',
                  sessionId: 'chat',
                  replyId: 'first',
                ),
                TextButton(
                  onPressed: () => showReplyReadingSettings(context),
                  child: const Text('设置'),
                ),
              ],
            ),
          ),
        ),
      );

      await initializeReplyAutoRead();
      autoReadNewReply(
        'chat',
        'Previous reply.',
        replyId: 'old',
        synthesize: _synthesize,
      );
      expect(utterances, isEmpty);
      await tester.tap(find.text('设置'));
      await tester.pumpAndSettle();
      final toggle = find.byType(SwitchListTile);
      expect(tester.widget<SwitchListTile>(toggle).value, isFalse);
      await tester.tap(toggle);
      await tester.pumpAndSettle();
      expect(savedAutoRead, isTrue);
      expect(tester.widget<SwitchListTile>(toggle).value, isTrue);
      expect(utterances, isEmpty);
      await tester.tap(find.byTooltip('关闭'));
      await tester.pumpAndSettle();

      autoReadNewReply(
        'chat',
        'Live reply. Follow-up.',
        replyId: 'first',
        synthesize: _synthesize,
      );
      autoReadNewReply(
        'chat',
        'Duplicate.',
        replyId: 'first',
        synthesize: _synthesize,
      );
      await tester.pump();
      expect(utterances, hasLength(1));
      expect(find.byTooltip('停止朗读'), findsOneWidget);
      stopAutoRead(sessionId: 'other');
      await tester.pump();
      expect(calls.last.method, 'play');
      await tester.tap(find.byTooltip('停止朗读'));
      utterances[0].complete(true);
      await tester.pump();
      expect(calls.last.method, 'stop');
      expect(utterances, hasLength(1));

      await tester.tap(find.byTooltip('朗读'));
      await tester.pump();
      stopAutoRead(sessionId: 'chat');
      autoReadNewReply(
        'chat',
        'While reading manually.',
        replyId: 'second',
        synthesize: _synthesize,
      );
      await tester.pump();
      expect(utterances, hasLength(2));
      expect(_requests.last, {'text': 'Manual.', 'voice': 'en-US-AriaNeural'});
      await tester.tap(find.byTooltip('停止朗读'));
      utterances[1].complete(false);
      await tester.pump();
      autoReadNewReply(
        'chat',
        'Duplicate later.',
        replyId: 'second',
        synthesize: _synthesize,
      );
      expect(utterances, hasLength(2));

      autoReadNewReply(
        'chat',
        'Another live reply.',
        replyId: 'third',
        synthesize: _synthesize,
      );
      await tester.pump();
      await tester.tap(find.text('设置'));
      await tester.pumpAndSettle();
      await tester.tap(find.widgetWithText(FilledButton, '停止朗读'));
      utterances[2].complete(false);
      await tester.pumpAndSettle();
      expect(calls.last.method, 'stop');
      await tester.tap(find.byTooltip('关闭'));
      await tester.pumpAndSettle();

      autoReadNewReply(
        'chat',
        'One. Two.',
        replyId: 'fourth',
        synthesize: _synthesize,
      );
      await tester.pump();
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      utterances[3].complete(true);
      autoReadNewReply(
        'chat',
        'While inactive.',
        replyId: 'fifth',
        synthesize: _synthesize,
      );
      await tester.pump();
      expect(calls.last.method, 'stop');
      expect(utterances, hasLength(4));
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await tester.pump();
      expect(utterances, hasLength(4));

      autoReadNewReply(
        'chat',
        'Last live reply.',
        replyId: 'sixth',
        synthesize: _synthesize,
      );
      await tester.pump();
      await tester.tap(find.text('设置'));
      await tester.pumpAndSettle();
      await tester.tap(toggle);
      utterances[4].complete(false);
      await tester.pumpAndSettle();
      expect(savedAutoRead, isFalse);
      expect(calls[calls.length - 2].method, 'stop');
      expect(calls.last.method, 'setAutoReadEnabled');
      autoReadNewReply(
        'chat',
        'While disabled.',
        replyId: 'seventh',
        synthesize: _synthesize,
      );
      expect(utterances, hasLength(5));
    },
  );
}

Widget _host(Widget child) => MaterialApp(home: Scaffold(body: child));
