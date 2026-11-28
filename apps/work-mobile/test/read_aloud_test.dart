import 'dart:async';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/read_aloud.dart';

const _channel = MethodChannel('rpi_work/reply_read_aloud');

void main() {
  final calls = <MethodCall>[];
  final utterances = <Completer<bool>>[];

  setUp(() {
    calls.clear();
    utterances.clear();
    TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
        .setMockMethodCallHandler(_channel, (call) async {
          calls.add(call);
          if (call.method != 'speak') return null;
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
    expect(calls.map((call) => call.arguments), [
      {'text': '你好！', 'language': 'zh-CN'},
      {'text': 'Read this guide, then continue.', 'language': 'en-US'},
      {'text': long.substring(0, 240), 'language': 'zh-CN'},
      {'text': '𠀀', 'language': 'zh-CN'},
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
            ReplyReadAloud(key: first, text: 'First. Follow-up.'),
            ReplyReadAloud(key: second, text: 'Second. Follow-up.'),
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
      'speak',
      'stop',
      'speak',
      'stop',
      'speak',
    ]);

    utterances[2].complete(true);
    await tester.pump();
    expect(calls.last.arguments, {'text': 'Follow-up.', 'language': 'en-US'});
    utterances[3].complete(true);
    await tester.pump();
    expect(find.byTooltip('停止朗读'), findsNothing);
  });

  testWidgets('cancels on background and on disposal', (tester) async {
    await tester.pumpWidget(_host(const ReplyReadAloud(text: 'One. Two.')));
    await tester.tap(find.byTooltip('朗读'));
    await tester.pump();
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    utterances[0].complete(true);
    await tester.pump();
    expect(calls.map((call) => call.method), ['speak', 'stop']);

    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.tap(find.byTooltip('朗读'));
    await tester.pump();
    await tester.pumpWidget(const SizedBox.shrink());
    utterances[1].complete(true);
    await tester.pump();
    expect(calls.map((call) => call.method), [
      'speak',
      'stop',
      'speak',
      'stop',
    ]);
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
              ? const Align(child: ReplyReadAloud(text: 'One. Two.'))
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
    expect(calls.map((call) => call.method), ['speak', 'speak']);
    scroll.jumpTo(0);
    await tester.pump();
    expect(find.byTooltip('停止朗读'), findsOneWidget);
    utterances[1].complete(true);
    await tester.pump();
    await tester.pumpWidget(const SizedBox.shrink());
    scroll.dispose();
  });

  testWidgets('explains how to recover a missing voice', (tester) async {
    await tester.pumpWidget(_host(const ReplyReadAloud(text: '你好。')));
    await tester.tap(find.byTooltip('朗读'));
    await tester.pump();
    utterances.single.completeError(
      PlatformException(code: 'voice_unavailable'),
    );
    await tester.pump();
    expect(find.textContaining('下载或启用中文语音'), findsOneWidget);
    expect(find.byTooltip('朗读'), findsOneWidget);
  });
}

Widget _host(Widget child) => MaterialApp(home: Scaffold(body: child));
