import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
// Match the framework Material widgets used by the app.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/question_history.dart';
import 'package:work_mobile/src/conversation/transcript.dart';
import 'package:work_mobile/src/node/work_node.dart';

void main() {
  test('native history sends opaque cursors and rejects a changed leaf', () async {
    const session = 'history-fixture';
    const nodeId = 'node-fixture';
    const leaf = 'leaf /?&';
    const anchor = 'question /?&';
    final cookieName =
        'rpi_work_desktop_${sha256.convert(utf8.encode(nodeId)).toString().substring(0, 16)}';
    final token = 'a' * 64;
    final requests = <Map<String, String>>[];
    final authenticated = <bool>[];
    final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    addTearDown(() => server.close(force: true));
    server.listen((request) async {
      final response = request.response;
      final endpoint = request.uri.pathSegments.last;
      final query = request.uri.queryParameters;
      if (endpoint == 'auth' && request.method == 'POST') {
        await request.drain<void>();
        response.cookies.add(Cookie(cookieName, token)..path = '/');
      }
      if (endpoint.startsWith('message-')) {
        requests.add(query);
        authenticated.add(
          request.method == 'GET' &&
              request.uri.pathSegments[3] == session &&
              request.headers.value('x-rpi-web') == '1' &&
              request.headers.value(HttpHeaders.cookieHeader) ==
                  '$cookieName=$token',
        );
      }
      const older = 'older';
      final payload = switch (endpoint) {
        'health' => {'sharingEnabled': true, 'nodeId': nodeId},
        'auth' => {'authenticated': true},
        'message-summaries' => {
          'filtered': true,
          'role': 'user',
          'leafId': leaf,
          'firstId': query.containsKey('beforeId') ? older : anchor,
          'lastId': query.containsKey('beforeId') ? older : anchor,
          'hasMore': !query.containsKey('beforeId'),
          'nextBeforeId': query.containsKey('beforeId') ? null : anchor,
          'messages': [
            {
              'entryId': query.containsKey('beforeId') ? older : anchor,
              'role': 'user',
              'preview': 'fixture question',
              'timestamp': 0,
              'hasImages': true,
            },
          ],
        },
        'message-window' => {
          'leafId': query.containsKey('afterId') ? 'changed' : leaf,
          'firstId': anchor,
          'lastId': 'reply',
          'nextBeforeId': anchor,
          'nextAfterId': 'reply',
          'hasMoreBefore': true,
          'hasMoreAfter': true,
          'messages': [
            {'entryId': anchor, 'role': 'user', 'content': 'fixture question'},
            {
              'entryId': 'reply',
              'role': 'assistant',
              'content': 'fixture reply',
            },
          ],
        },
        _ => throw StateError('Unexpected endpoint: $endpoint'),
      };
      response.headers.contentType = ContentType.json;
      response.write(jsonEncode(payload));
      await response.close();
    });

    final node = await HttpOverrides.runWithHttpOverrides(
      () =>
          WorkNode.login('http://192.0.2.1:${server.port}', 'work', 'fixture'),
      _LocalNode(),
    );
    addTearDown(node.close);
    final first = await node.questionSummaries(session);
    expect(first.questions.single.entryId, anchor);
    expect(first.questions.single.hasImages, isTrue);
    final second = await node.questionSummaries(
      session,
      beforeId: first.nextBeforeId,
      leafId: first.leafId,
    );
    expect(second.questions.single.entryId, 'older');
    final window = await node.historicalMessages(
      session,
      anchorId: anchor,
      leafId: first.leafId!,
    );
    expect(window.nextBeforeId, anchor);
    expect(window.nextAfterId, 'reply');
    await expectLater(
      node.historicalMessages(session, afterId: 'after', leafId: leaf),
      throwsA(isA<NodeException>()),
    );
    expect(authenticated, everyElement(isTrue));
    expect(requests, [
      {'limit': '10', 'role': 'user'},
      {'limit': '10', 'role': 'user', 'beforeId': anchor, 'leafId': leaf},
      {'limit': '48', 'anchorId': anchor, 'leafId': leaf},
      {'limit': '48', 'afterId': 'after', 'leafId': leaf},
    ]);
  });

  testWidgets('legacy questions page locally and return to the live route', (
    tester,
  ) async {
    final transcript = Transcript.fromSnapshot(
      SessionSnapshot(
        sessionId: 'session',
        lastSeq: 0,
        messages: [
          for (var turn = 1; turn <= 11; turn++) ...[
            {'role': 'user', 'content': 'question $turn'},
            {'role': 'assistant', 'content': 'reply $turn'},
          ],
        ],
        events: const [],
        pendingDialogs: const [],
        hasMore: true,
      ),
    );
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (context) => Scaffold(
            body: TextButton(
              onPressed: () => showQuestionHistory(
                context,
                node: _UnusedNode(),
                sessionId: 'session',
                nativeHistory: false,
                messages: transcript.messages,
              ),
              child: const Text('打开提问历史'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('打开提问历史'));
    await tester.pumpAndSettle();
    expect(find.text('question 11'), findsOneWidget);
    expect(find.text('question 1'), findsNothing);
    await tester.tap(find.text('更早的提问'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('question 1'));
    await tester.pumpAndSettle();
    expect(find.text('reply 1'), findsOneWidget);
    await tester.tap(find.text('返回最新消息'));
    await tester.pumpAndSettle();
    expect(find.text('打开提问历史'), findsOneWidget);
    expect(find.byType(ChatMessageTile), findsNothing);
  });
}

class _UnusedNode extends Fake implements WorkNode {}

class _LocalNode extends HttpOverrides {
  @override
  HttpClient createHttpClient(SecurityContext? context) =>
      super.createHttpClient(context)
        ..connectionFactory = (uri, _, _) =>
            Socket.startConnect(InternetAddress.loopbackIPv4, uri.port);
}
