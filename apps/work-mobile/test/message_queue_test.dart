import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
// Match the framework Material widgets used by the app.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/message_queue.dart';
import 'package:work_mobile/src/node/work_node.dart';

import 'support/node_tls.dart';

const _session = 'queue-fixture';
const _message = '  queued text\nwith formatting';

void main() {
  for (final scenario in [
    'send next',
    'restore draft',
    'remove',
    'consumed',
    'cancellation unconfirmed',
  ]) {
    testWidgets('Follow-up action: $scenario', (tester) async {
      final mutations = <Json>[];
      final prioritized = <PriorityMessage>[];
      final copies = <PriorityMessage>[];
      final restored = <String>[];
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
              queued = false;
              return _reply(command, {
                'entryId': scenario == 'cancellation unconfirmed'
                    ? 'wrong'
                    : 'q1',
                'outcome': scenario == 'consumed'
                    ? 'alreadyconsumed'
                    : 'cancelled',
              });
            default:
              throw StateError('Unexpected command: $command');
          }
        }),
      ))!;
      final updates = ValueNotifier(0);
      addTearDown(updates.dispose);
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: Builder(
              builder: (context) => TextButton(
                onPressed: () => Navigator.of(context).push<void>(
                  MaterialPageRoute(
                    builder: (_) => Scaffold(
                      body: MessageQueuePanel(
                        node: node,
                        sessionId: _session,
                        commands: const {
                          'get_queue',
                          'cancel_queued',
                          'prompt',
                        },
                        canMutate: () => true,
                        priority: const [],
                        prioritize: prioritized.add,
                        removePriority: (_) {},
                        keepCopy: copies.add,
                        restoreDraft: restored.add,
                        authorizationLost: () =>
                            fail('Unexpected authorization loss'),
                        updates: updates,
                        maxListHeight: 132,
                      ),
                    ),
                  ),
                ),
                child: const Text('Open'),
              ),
            ),
          ),
        ),
      );

      final action = find.byTooltip(switch (scenario) {
        'restore draft' => '放回草稿',
        'remove' => '移除',
        _ => '立即发送',
      });
      await _tapAndWait(
        tester,
        find.text('Open'),
        () => action.evaluate().isNotEmpty,
      );
      await _tapAndWait(tester, action, () => action.evaluate().isEmpty);
      expect(mutations, [
        {'type': 'cancel_queued', 'entryId': 'q1'},
      ]);
      expect(prioritized.map((item) => item.text), [
        if (scenario == 'send next') _message,
      ]);
      expect(restored, [if (scenario == 'restore draft') _message]);
      if (scenario == 'consumed') {
        expect(find.text('节点已领取这条消息。'), findsOneWidget);
      }
      if (scenario == 'cancellation unconfirmed') {
        expect(find.text('消息已离开队列，请到会话中核对。'), findsOneWidget);
        expect(copies.single.text, _message);
        expect(copies.single.stage, PriorityMessageStage.recallUnconfirmed);
      } else {
        expect(copies, isEmpty);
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
  bool Function() ready,
) async {
  final progress = find.byType(LinearProgressIndicator);
  await tester.runAsync(() async {
    await tester.tap(target);
    for (var attempt = 0; attempt < 100; attempt++) {
      await tester.pump(const Duration(milliseconds: 50));
      if (ready() && progress.evaluate().isEmpty) return;
      await Future<void>.delayed(const Duration(milliseconds: 10));
    }
    expect(ready(), isTrue);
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
      .convert(utf8.encode('mobile-tls:$nodeId'))
      .toString()
      .substring(0, 16);
  final tls = await NodeTls.start();
  final server = tls.server;
  addTearDown(() => server.close(force: true));
  server.listen((request) async {
    final response = request.response;
    final payload = switch (request.uri.path) {
      '/api/v1/health' => {'sharingEnabled': true, 'nodeId': nodeId},
      '/api/v1/auth' || '/api/v1/auth/qr/redeem' => {'authenticated': true},
      '/api/v1/sessions/$_session/commands' => command(
        jsonDecode(await utf8.decoder.bind(request).join()) as Json,
      ),
      _ => throw StateError('Unexpected endpoint: ${request.uri}'),
    };
    if (request.uri.path == '/api/v1/auth/qr/redeem') {
      await request.drain<void>();
      response.cookies.add(
        Cookie('rpi_work_desktop_$nodeHash', 'a' * 64)
          ..path = '/'
          ..secure = true,
      );
    }
    response.headers.contentType = ContentType.json;
    response.write(jsonEncode(payload));
    await response.close();
  });
  final node = await tls.connect(nodeId);
  addTearDown(node.close);
  return node;
}
