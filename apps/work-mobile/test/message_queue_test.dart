import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
// Match the framework Material widgets used by the app.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/message_queue.dart';
import 'package:work_mobile/src/node/work_node.dart';

const _session = 'queue-fixture';
const _message = '  queued text\nwith formatting';

void main() {
  for (final scenario in [
    'steer',
    'idle after cancellation',
    'consumed',
    'steer rejected',
    'cancellation unconfirmed',
    'steer unconfirmed',
  ]) {
    testWidgets('Send now: $scenario', (tester) async {
      final mutations = <Json>[];
      final prompted = <String>[];
      var running = true;
      var queued = true;
      final node = (await tester.runAsync(
        () => _node((input) {
          final command = input['type'];
          switch (command) {
            case 'get_queue':
              return _reply(command, {
                'count': queued ? 1 : 0,
                'items': [
                  if (queued)
                    {'entryId': 'q1', 'queue': 'followUp', 'text': _message},
                ],
              });
            case 'cancel_queued':
              mutations.add(input);
              if (scenario == 'idle after cancellation') running = false;
              queued = false;
              return _reply(command, {
                'entryId': scenario == 'cancellation unconfirmed'
                    ? 'wrong'
                    : 'q1',
                'outcome': scenario == 'consumed'
                    ? 'alreadyconsumed'
                    : 'cancelled',
              });
            case 'queue_message':
              mutations.add(input);
              return _reply(
                command,
                scenario == 'steer unconfirmed'
                    ? const {}
                    : {'accepted': scenario != 'steer rejected'},
              );
            default:
              throw StateError('Unexpected command: $command');
          }
        }),
      ))!;
      await tester.pumpWidget(
        MaterialApp(
          home: Builder(
            builder: (context) => Scaffold(
              body: TextButton(
                onPressed: () => showMessageQueue(
                  context,
                  node: node,
                  sessionId: _session,
                  commands: const {
                    'get_queue',
                    'cancel_queued',
                    'queue_message',
                    'prompt',
                  },
                  canMutate: () => true,
                  isRunning: () => running,
                  sendWhenIdle: (text) async => prompted.add(text),
                  restoreDraft: (_) => true,
                ),
                child: const Text('Open'),
              ),
            ),
          ),
        ),
      );

      final send = find.widgetWithText(TextButton, '立即发送');
      await _tapAndWait(tester, find.text('Open'), send);
      final result = switch (scenario) {
        'steer' => '已加入当前运行的引导队列。',
        'idle after cancellation' => '节点已接受发送。',
        'consumed' => '节点已领取这条消息。',
        'steer rejected' => '节点拒绝了立即发送。',
        _ => '保留的消息副本',
      };
      await _tapAndWait(tester, send, find.text(result));
      expect(mutations, [
        {'type': 'cancel_queued', 'entryId': 'q1'},
        if (scenario.startsWith('steer'))
          {'type': 'queue_message', 'message': _message, 'deliverAs': 'steer'},
      ]);
      expect(prompted, [if (scenario == 'idle after cancellation') _message]);
      if (scenario == 'steer rejected' || scenario.endsWith('unconfirmed')) {
        expect(
          tester.widget<TextField>(find.byType(TextField)).controller!.text,
          _message,
        );
        final requeue = find.widgetWithText(FilledButton, '重新排队');
        expect(
          tester.widget<FilledButton>(requeue).onPressed != null,
          scenario == 'steer rejected',
        );
      } else {
        expect(find.byType(TextField), findsNothing);
      }
    });
  }

  test(
    'abort restores only reclaimed payload, preserving draft and images',
    () async {
      final requests = <Json>[];
      final node = await _node((input) {
        requests.add(input);
        return _reply('abort', switch (requests.length) {
          1 => {
            'aborted': true,
            'steer': [
              {'text': 'first'},
            ],
            'followUp': [
              {'text': 'second '},
              {
                'text': '',
                'images': [
                  {'mediaType': 'image/png', 'data': 'YQ=='},
                ],
              },
            ],
            'nextRun': [
              {'text': 'native retained'},
            ],
          },
          2 => {'accepted': true, 'pendingResume': true},
          3 => null,
          _ => {'aborted': false},
        });
      });
      final reclaimed = await node.abortWithQueueRecovery(_session);
      expect(
        reclaimed.prependTo('current draft'),
        'first\n\nsecond \n\ncurrent draft',
      );
      final image = reclaimed.messages.last.images.single;
      expect((image.mediaType, image.data), ('image/png', 'YQ=='));
      expect((await node.abortWithQueueRecovery(_session)).messages, isEmpty);
      expect(
        (await node.abortWithQueueRecovery(_session)).prependTo('existing'),
        'existing',
      );
      await expectLater(
        node.abortWithQueueRecovery(_session),
        throwsA(
          isA<NodeException>().having(
            (error) => error.outcomeUnknown,
            'outcomeUnknown',
            false,
          ),
        ),
      );
      expect(requests, List.filled(4, const {'type': 'abort'}));
    },
  );
}

Future<void> _tapAndWait(
  WidgetTester tester,
  Finder target,
  Finder ready,
) async {
  final progress = find.byType(LinearProgressIndicator);
  await tester.runAsync(() async {
    await tester.tap(target);
    for (var attempt = 0; attempt < 100; attempt++) {
      await tester.pump(const Duration(milliseconds: 50));
      if (ready.evaluate().isNotEmpty && progress.evaluate().isEmpty) return;
      await Future<void>.delayed(const Duration(milliseconds: 10));
    }
    expect(ready, findsOneWidget);
    expect(progress, findsNothing);
  });
  await tester.pumpAndSettle();
}

Json _reply(Object? command, Json? data) => {
  'type': 'response',
  'command': command,
  'success': true,
  'data': data,
};

Future<WorkNode> _node(Json Function(Json) command) async {
  const nodeId = 'queue-test-node';
  final nodeHash = sha256
      .convert(utf8.encode(nodeId))
      .toString()
      .substring(0, 16);
  final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
  addTearDown(() => server.close(force: true));
  server.listen((request) async {
    final response = request.response;
    final payload = switch (request.uri.path) {
      '/api/v1/health' => {'sharingEnabled': true, 'nodeId': nodeId},
      '/api/v1/auth' => {'authenticated': true},
      '/api/v1/sessions/$_session/commands' => command(
        jsonDecode(await utf8.decoder.bind(request).join()) as Json,
      ),
      _ => throw StateError('Unexpected endpoint: ${request.uri}'),
    };
    if (request.uri.path == '/api/v1/auth' && request.method == 'POST') {
      await request.drain<void>();
      response.cookies.add(
        Cookie('rpi_work_desktop_$nodeHash', 'a' * 64)..path = '/',
      );
    }
    response.headers.contentType = ContentType.json;
    response.write(jsonEncode(payload));
    await response.close();
  });
  final node = await HttpOverrides.runWithHttpOverrides(
    () => WorkNode.login('http://192.0.2.1:${server.port}', 'work', 'fixture'),
    _LocalNode(),
  );
  addTearDown(node.close);
  return node;
}

class _LocalNode extends HttpOverrides {
  @override
  HttpClient createHttpClient(SecurityContext? context) =>
      super.createHttpClient(context)
        ..connectionFactory = (uri, _, _) =>
            Socket.startConnect(InternetAddress.loopbackIPv4, uri.port);
}
