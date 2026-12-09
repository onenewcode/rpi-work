import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/node/work_node.dart';
import 'package:work_mobile/src/project_browser.dart';

import 'support/node_tls.dart';

const _nodeId = 'node-fixture';
const _sessionId = 'session-fixture';
const _protocol = 'rpi-work.realtime.v1';
const _capabilities = <String, Object>{
  'jsonText': true,
  'binary': false,
  'commandQueries': true,
  'maxMessageBytes': 2 * 1024 * 1024,
  'maxEventsPerFrame': 256,
};
final _ticket = 'ab' * 32;
final _token = 'cd' * 32;
final _nodeHash = sha256
    .convert(utf8.encode('mobile-tls:$_nodeId'))
    .toString()
    .substring(0, 16);
final _cookie = 'rpi_work_desktop_$_nodeHash=$_token';

void main() {
  test('offline cache follows a native host whose cursor has reset', () async {
    final folder = await Directory.systemTemp.createTemp('rpi-mobile-cache.');
    addTearDown(() => folder.delete(recursive: true));
    FlutterSecureStorage.setMockInitialValues({});
    var sequence = 40;
    var updatedAt = 100;
    var message = 'before restart';
    var status = 'ready';
    Completer<void>? heldSnapshot;
    final receivedHeldSnapshot = Completer<void>();
    final fixture = await _Fixture.start(
      reply: (uri, _) async {
        final payload = {
          'sessionId': uri.pathSegments[uri.pathSegments.length - 2],
          'lastSeq': sequence,
          'messages': [
            {'role': 'user', 'content': message},
          ],
        };
        if (uri.pathSegments.last == 'snapshot' && heldSnapshot != null) {
          final hold = heldSnapshot!;
          heldSnapshot = null;
          receivedHeldSnapshot.complete();
          await hold.future;
        }
        return switch (uri.pathSegments.last) {
          'projects' => {'projects': const []},
          'sessions' => {
            'sessions': [
              {
                'sessionId': _sessionId,
                'title': 'Recent work',
                'status': status,
                'updatedAt': updatedAt,
                'lastSeq': sequence,
              },
            ],
          },
          'snapshot' => payload,
          _ => null,
        };
      },
    );
    final node = await fixture.connect();
    await RecentNodes(directory: () async => folder).remember(node);

    Future<void> prefetchAndCheck() async {
      await node.cacheRecentSessions(await node.catalog());
      for (var tries = 0; tries < 100; tries++) {
        final cached = await node.cachedSnapshot(_sessionId);
        if (cached?.messages.single['content'] == message) {
          expect(cached!.lastSeq, sequence);
          return;
        }
        await Future<void>.delayed(const Duration(milliseconds: 10));
      }
      fail('Offline cache still has a previous host snapshot');
    }

    await prefetchAndCheck();
    sequence = 1;
    updatedAt++;
    message = 'after restart';
    await prefetchAndCheck();
    updatedAt++;
    message = 'another host with the same cursor';
    await prefetchAndCheck();

    final snapshots = fixture.requests
        .where((request) => request.path.endsWith('/snapshot'))
        .length;
    await node.cacheRecentSessions(await node.catalog());
    expect(
      fixture.requests.where((request) => request.path.endsWith('/snapshot')),
      hasLength(snapshots),
    );

    status = 'offline';
    sequence = 0;
    await node.cacheRecentSessions(await node.catalog());
    expect(
      fixture.requests.where((request) => request.path.endsWith('/snapshot')),
      hasLength(snapshots),
    );

    final release = Completer<void>();
    heldSnapshot = release;
    final delayed = node.snapshot(_sessionId);
    await receivedHeldSnapshot.future.timeout(const Duration(seconds: 5));
    message = 'latest direct snapshot';
    try {
      await node.snapshot(_sessionId);
    } finally {
      release.complete();
    }
    await delayed;

    // This write follows all prior cache writes in the same queue.
    const barrier = 'cache-write-barrier';
    await node.snapshot(barrier);
    for (var tries = 0; tries < 100; tries++) {
      if (await node.cachedSnapshot(barrier) != null) break;
      await Future<void>.delayed(const Duration(milliseconds: 10));
    }
    expect(await node.cachedSnapshot(barrier) != null, true);
    expect(
      (await node.cachedSnapshot(_sessionId))?.messages.single['content'],
      message,
    );
  });

  test(
    'cache warming keeps the newest catalog received during a download',
    () async {
      final folder = await Directory.systemTemp.createTemp(
        'rpi-mobile-prefetch.',
      );
      addTearDown(() => folder.delete(recursive: true));
      FlutterSecureStorage.setMockInitialValues({});
      var sequence = 1;
      final firstRequest = Completer<void>();
      final release = Completer<void>();
      final fixture = await _Fixture.start(
        reply: (uri, _) async {
          if (uri.pathSegments.last == 'snapshot') {
            final current = sequence;
            if (!firstRequest.isCompleted) {
              firstRequest.complete();
              await release.future;
            }
            return {
              'sessionId': _sessionId,
              'lastSeq': current,
              'messages': [
                {'role': 'user', 'content': 'message $current'},
              ],
            };
          }
          return switch (uri.pathSegments.last) {
            'projects' => {'projects': const []},
            'sessions' => {
              'sessions': [
                {
                  'sessionId': _sessionId,
                  'title': 'Recent work',
                  'status': 'idle',
                  'updatedAt': sequence,
                  'lastSeq': sequence,
                },
              ],
            },
            _ => null,
          };
        },
      );
      final node = await fixture.connect();
      await RecentNodes(directory: () async => folder).remember(node);
      final first = node.cacheRecentSessions(await node.catalog());
      try {
        await firstRequest.future.timeout(const Duration(seconds: 5));
        sequence = 2;
        await node.cacheRecentSessions(await node.catalog());
        sequence = 3;
        await node.cacheRecentSessions(await node.catalog());
      } finally {
        release.complete();
      }
      await first;
      final downloads = fixture.requests
          .where((request) => request.path.endsWith('/snapshot'))
          .length;
      expect(downloads, 2);
      final cached = await node.cachedSnapshot(_sessionId);
      expect(cached?.lastSeq, 3);
      expect(cached?.messages.single['content'], 'message 3');
    },
  );

  test('recent nodes keep history across outages and verify identity before resuming', () async {
    final folder = await Directory.systemTemp.createTemp(
      'rpi-mobile-node-test.',
    );
    addTearDown(() => folder.delete(recursive: true));
    FlutterSecureStorage.setMockInitialValues({});
    var sequence = 1;
    final fixture = await _Fixture.start(
      reply: (uri, _) => switch (uri.pathSegments.last) {
        'projects' => {'projects': const []},
        'sessions' => {
          'sessions': [
            {
              'sessionId': _sessionId,
              'title': 'Recent work',
              'status': 'idle',
              'updatedAt': sequence,
              'lastSeq': sequence,
            },
          ],
        },
        'snapshot' => {
          'sessionId': _sessionId,
          'lastSeq': sequence,
          'messages': [
            {'role': 'user', 'content': 'message $sequence'},
          ],
        },
        _ => null,
      },
    );
    final node = await fixture.connect();
    final store = RecentNodes(directory: () async => folder);
    await store.remember(node);
    final catalog = await node.catalog();
    await node.cacheRecentSessions(catalog);
    expect(
      fixture.requests.where((request) => request.path.endsWith('/snapshot')),
      hasLength(1),
    );
    for (
      var tries = 0;
      tries < 100 && await node.cachedSnapshot(_sessionId) == null;
      tries++
    ) {
      await Future<void>.delayed(const Duration(milliseconds: 10));
    }
    node.close();

    final restarted = RecentNodes(directory: () async => folder);
    final entries = await restarted.load();
    expect(entries.single.nodeId, _nodeId);
    final restored = restarted.open(entries.single);
    addTearDown(restored.close);
    expect(
      (await restored.cachedCatalog())?.sessions.single.title,
      'Recent work',
    );
    expect(
      (await restored.cachedSnapshot(_sessionId))?.messages.single['content'],
      'message 1',
    );

    fixture.available = false;
    final offlineStart = fixture.requests.length;
    await expectLater(
      restored.prompt(_sessionId, 'pending text'),
      throwsA(isA<NodeException>()),
    );
    expect(fixture.requests.skip(offlineStart).map((request) => request.path), [
      '/api/v1/health',
    ]);
    fixture.available = true;
    fixture.healthNodeId = 'replacement-node';
    final replacedStart = fixture.requests.length;
    await expectLater(restored.catalog(), throwsA(isA<NodeException>()));
    expect(
      fixture.requests.skip(replacedStart).map((request) => request.cookie),
      [null],
    );
    expect((await restored.cachedSnapshot(_sessionId))?.lastSeq, 1);

    fixture.healthNodeId = _nodeId;
    sequence = 2;
    final updatedCatalog = await restored.catalog();
    expect(updatedCatalog.sessions.single.lastSeq, 2);
    expect(
      (await restored.snapshot(_sessionId)).messages.single['content'],
      'message 2',
    );
    expect(
      fixture.requests.where((request) => request.path.endsWith('/commands')),
      isEmpty,
    );
    expect(fixture.requests.last.cookie, _cookie);

    await restored.cacheRecentSessions(updatedCatalog);
    expect((await restored.cachedSnapshot(_sessionId))?.lastSeq, 2);
  });

  test(
    'checking a recent connection verifies identity and authorization again',
    () async {
      final fixture = await _Fixture.start();
      final node = await fixture.connect();
      final start = fixture.requests.length;
      await node.checkConnection();
      expect(fixture.requests.skip(start).map((request) => request.path), [
        '/api/v1/health',
        '/api/v1/auth',
      ]);
      fixture.healthNodeId = 'replacement-node';
      final replaced = fixture.requests.length;
      await expectLater(node.checkConnection(), throwsA(isA<NodeException>()));
      expect(
        fixture.requests
            .skip(replaced)
            .map((request) => (request.path, request.cookie)),
        [('/api/v1/health', null)],
      );
    },
  );

  test('project links resolve paths and line anchors within the project', () {
    expect(projectFileLink('./docs/Setup%20Guide.md#L18'), (
      path: 'docs/Setup Guide.md',
      line: 18,
    ));
    for (final link in [
      'https://example.org/README.md',
      '/README.md',
      '../README.md',
      'docs/%2e%2e/README.md',
      'docs/a%2Fb',
      '.git/config',
      'docs/.env.local',
      'README.md?raw=true',
    ]) {
      expect(projectFileLink(link), isNull, reason: link);
    }
  });

  test(
    'uses authenticated paths for project previews and staged differences',
    () async {
      final fixture = await _Fixture.start(
        reply: (uri, _) {
          final path = uri.queryParameters['path'];
          return switch (uri.pathSegments.last) {
            'files' => {
              'path': path,
              'entries': [
                {
                  'name': 'Setup Guide.md',
                  'path': 'docs/Setup Guide.md',
                  'kind': 'file',
                  'size': 0,
                },
              ],
              'pagination': {'complete': true},
            },
            'file' => {'path': path, 'content': ''},
            'diff' => {'path': path, 'staged': true, 'patch': '+guide'},
            _ => null,
          };
        },
      );
      final node = await fixture.connect();
      final listing = await node.projectDirectory('project', 'docs');
      expect(listing.entries.single.path, 'docs/Setup Guide.md');
      final file = listing.entries.single.path;
      expect(await node.projectFile('project', file), isEmpty);
      expect(await node.projectDiff('project', file, staged: true), '+guide');
      expect(
        fixture.requests
            .skip(3)
            .every((r) => r.cookie == _cookie && r.marker == '1'),
        isTrue,
      );
      expect(Uri.splitQueryString(fixture.requests.last.query), {
        'path': file,
        'staged': 'true',
      });
    },
  );

  test('posts UTF-8 reply text and reads authenticated MP3 bytes', () async {
    const audio = [0xff, 0xf3, 0x64, 0xc4];
    const voice = 'en-US-AriaNeural';
    const text = '朗读回复。';
    final fixture = await _Fixture.start();
    fixture.speechAudio = audio;
    final node = await fixture.connect();
    expect(await node.synthesizeReply(text, voice), audio);
    final request = fixture.requests.last;
    expect(request.path, '/api/v1/tts');
    expect(request.method, 'POST');
    expect(request.contentType, 'application/json');
    expect(request.cookie, _cookie);
    expect(request.marker, '1');
    expect(jsonDecode(request.body), {'text': text, 'voice': voice});
  });

  test(
    'supports queue mutation and distinguishes resume skip and rejection',
    () async {
      var rejectResume = false;
      final fixture = await _Fixture.start(
        reply: (uri, body) {
          if (uri.pathSegments.last != 'commands') return null;
          final input = jsonDecode(body) as Json;
          final command = input['type'];
          return {
            'type': 'response',
            'command': command,
            'success': true,
            'data': switch (command) {
              'get_queue' => {
                'count': 1,
                'items': [
                  {'entryId': 'q1', 'queue': 'followUp', 'text': 'next'},
                ],
              },
              'queue_message' => {'accepted': true, 'entryId': 'q2'},
              'cancel_queued' => {
                'entryId': input['entryId'],
                'outcome': 'alreadyconsumed',
              },
              'resume_pending' =>
                rejectResume ? {'accepted': false} : {'resumed': false},
              _ => throw StateError('unexpected command'),
            },
          };
        },
      );
      final node = await fixture.connect();
      final item = (await node.getQueue(_sessionId)).single;
      expect(item.isPending, isTrue);
      expect(await node.enqueueMessage(_sessionId, 'next'), isTrue);
      expect(
        await node.cancelQueued(_sessionId, item.entryId),
        QueueCancellation.alreadyConsumed,
      );
      expect(await node.resumePending(_sessionId), isFalse);
      rejectResume = true;
      await expectLater(
        node.resumePending(_sessionId),
        throwsA(isA<NodeException>()),
      );
      expect(fixture.requests.skip(3).map((r) => jsonDecode(r.body)), [
        {'type': 'get_queue', 'includeCompleted': false},
        {'type': 'queue_message', 'message': 'next', 'deliverAs': 'followUp'},
        {'type': 'cancel_queued', 'entryId': 'q1'},
        {'type': 'resume_pending'},
        {'type': 'resume_pending'},
      ]);
    },
  );

  test(
    'checks health identity and sharing before posting the pairing ticket',
    () async {
      final fixture = await _Fixture.start();
      await fixture.connect();
      expect(
        fixture.requests.map((request) => '${request.method} ${request.path}'),
        [
          'GET /api/v1/health',
          'POST /api/v1/auth/qr/redeem',
          'GET /api/v1/auth',
        ],
      );
      final [health, redeem, auth] = fixture.requests;
      expect(health.cookie, isNull);
      expect(health.body, isEmpty);
      expect(redeem.cookie, isNull);
      expect(redeem.marker, '1');
      expect(redeem.contentType, 'application/json');
      expect(jsonDecode(redeem.body), {'ticket': _ticket});
      expect(auth.cookie, _cookie);
    },
  );

  test('a wrong pin fails the TLS handshake before any HTTP request', () async {
    final fixture = await _Fixture.start();
    final pin = fixture.tls.certSha256;
    final wrongPin = '${pin.startsWith('0') ? '1' : '0'}${pin.substring(1)}';
    await expectLater(
      fixture.connect(pin: wrongPin),
      throwsA(
        isA<NodeException>().having(
          (error) => error.message,
          'message',
          contains('certificate could not be verified'),
        ),
      ),
    );
    expect(fixture.requests, isEmpty);
    await fixture.connect();
    expect(fixture.requests.first.path, '/api/v1/health');
  });

  test(
    'manual sign-in rejects HTTP and the untrusted pairing certificate',
    () async {
      final fixture = await _Fixture.start();
      for (final scheme in ['http', 'https']) {
        await expectLater(
          WorkNode.login(
            fixture.tls.address.replace(scheme: scheme).toString(),
            'work',
            'fixture',
          ),
          throwsA(isA<NodeException>()),
        );
        expect(fixture.requests, isEmpty);
      }
    },
  );

  test(
    'rejects a mismatched health response before sending any credentials',
    () async {
      final fixture = await _Fixture.start(healthNodeId: 'different-node');
      await expectLater(fixture.connect(), throwsA(isA<NodeException>()));
      expect(fixture.requests.single.path, '/api/v1/health');
      expect(fixture.requests.single.cookie, isNull);
      expect(fixture.requests.single.body, isEmpty);
    },
  );

  test(
    'uses authenticated discovery and subscribes from the snapshot cursor',
    () async {
      final fixture = await _Fixture.start(
        onSubscribe: (socket, request) {
          _sendEvents(socket, request, [
            _event('ready'),
            _event('agent_start', seq: 7),
            _event('message_update', seq: 8),
            _event('message_end', seq: 9),
          ]);
        },
      );
      final node = await fixture.connect();
      final result = await node
          .events(_sessionId, afterSeq: 7)
          .take(3)
          .toList();
      expect(result.map((event) => (event.type, event.seq)), [
        ('ready', null),
        ('message_update', 8),
        ('message_end', 9),
      ]);
      expect(result.last.data, {'type': 'message_end'});
      final [discovery, upgrade] = fixture.requests.skip(3).toList();
      expect(discovery.path, '/api/v1/transports');
      expect(discovery.cookie, _cookie);
      expect(upgrade.path, '/api/v1/realtime');
      expect(upgrade.query, isEmpty);
      expect(upgrade.cookie, _cookie);
      expect(upgrade.protocol, _protocol);
      expect(fixture.subscription, {
        'type': 'subscribe',
        'version': 1,
        'requestId': isA<String>(),
        'sessionId': _sessionId,
        'subscriptionId': isA<String>(),
        'afterSeq': 7,
      });
      await fixture.socketClosed.future.timeout(const Duration(seconds: 3));
    },
  );

  test(
    'rejects discovery for another node before attempting the upgrade',
    () async {
      final fixture = await _Fixture.start(discoveryNodeId: 'different-node');
      final node = await fixture.connect();
      await expectLater(
        node.events(_sessionId, afterSeq: 7),
        emitsError(isA<NodeException>()),
      );
      expect(fixture.requests.last.path, '/api/v1/transports');
    },
  );

  test(
    'requires the owner epoch in hello to match authenticated discovery',
    () async {
      final fixture = await _Fixture.start(helloEpoch: 'changed-epoch');
      final node = await fixture.connect();
      await expectLater(
        node.events(_sessionId, afterSeq: 7),
        emitsInOrder([emitsError(isA<NodeException>()), emitsDone]),
      );
      expect(fixture.requests.last.path, '/api/v1/realtime');
      expect(fixture.subscription, isNull);
    },
  );

  for (final path in ['auth/qr/redeem', 'transports', 'realtime']) {
    test('refuses /$path redirects with credentials', () async {
      final fixture = await _Fixture.start(redirectPath: '/api/v1/$path');
      final Matcher redirect = isA<NodeException>().having(
        (error) => error.status,
        'status',
        307,
      );
      if (path == 'auth/qr/redeem') {
        await expectLater(fixture.connect(), throwsA(redirect));
      } else {
        final node = await fixture.connect();
        await expectLater(
          node.events(_sessionId, afterSeq: 7),
          emitsError(redirect),
        );
      }
      expect(fixture.requests.last.path, '/api/v1/$path');
      expect(
        fixture.requests.where((request) => request.path == '/redirect-target'),
        isEmpty,
      );
    });
  }

  for (final resync in [
    _event('resync_required'),
    _event('message_end', seq: 9),
  ]) {
    test(
      '${resync['event_type']} requests a fresh snapshot and ends the stream',
      () async {
        final fixture = await _Fixture.start(
          onSubscribe: (socket, request) {
            _sendEvents(socket, request, [resync]);
            _sendEvents(socket, request, [_event('message_update', seq: 8)]);
          },
        );
        final node = await fixture.connect();
        await expectLater(
          node.events(_sessionId, afterSeq: 7),
          emitsInOrder([
            emitsError(
              isA<NodeException>().having(
                (error) => error.message,
                'message',
                contains('fresh session snapshot'),
              ),
            ),
            emitsDone,
          ]),
        );
        await fixture.socketClosed.future.timeout(const Duration(seconds: 3));
      },
    );
  }

  test(
    'an unexpected socket close fails the stream without exposing its reason',
    () async {
      final fixture = await _Fixture.start(
        onSubscribe: (socket, _) {
          unawaited(socket.close(WebSocketStatus.goingAway, _token));
        },
      );
      final node = await fixture.connect();
      await expectLater(
        node.events(_sessionId, afterSeq: 7),
        emitsInOrder([
          emitsError(
            isA<NodeException>().having(
              (error) => error.toString(),
              'message',
              'The live connection to the node ended.',
            ),
          ),
          emitsDone,
        ]),
      );
    },
  );
}

Map<String, Object?> _event(String type, {int? seq}) => {
  'id': seq?.toString(),
  'seq': seq,
  'event_type': type,
  'data': {'type': type},
};

void _sendEvents(WebSocket socket, Json request, List<Json> events) {
  socket.add(
    jsonEncode({
      'type': 'events',
      'version': 1,
      'sessionId': request['sessionId'],
      'subscriptionId': request['subscriptionId'],
      'events': events,
    }),
  );
}

class _Fixture {
  _Fixture(
    this.tls,
    this.healthNodeId,
    this.discoveryNodeId,
    this.helloEpoch,
    this.redirectPath,
    this.onSubscribe,
    this.reply,
  );

  static Future<_Fixture> start({
    String healthNodeId = _nodeId,
    String discoveryNodeId = _nodeId,
    String helloEpoch = 'node-epoch',
    String? redirectPath,
    void Function(WebSocket, Json)? onSubscribe,
    FutureOr<Json?> Function(Uri, String)? reply,
  }) async {
    final tls = await NodeTls.start();
    final server = tls.server;
    final fixture = _Fixture(
      tls,
      healthNodeId,
      discoveryNodeId,
      helloEpoch,
      redirectPath,
      onSubscribe,
      reply,
    );
    server.listen(fixture.handle);
    addTearDown(() async {
      for (final socket in fixture.sockets) {
        unawaited(socket.close());
      }
      await server.close(force: true);
    });
    return fixture;
  }

  final NodeTls tls;
  String healthNodeId;
  bool available = true;
  final String discoveryNodeId;
  final String helloEpoch;
  final String? redirectPath;
  final void Function(WebSocket, Json)? onSubscribe;
  final FutureOr<Json?> Function(Uri, String)? reply;
  final requests =
      <
        ({
          String method,
          String path,
          String query,
          String? cookie,
          String? marker,
          String? contentType,
          String? protocol,
          String body,
        })
      >[];
  final sockets = <WebSocket>[];
  final socketClosed = Completer<void>();
  Json? subscription;
  List<int>? speechAudio;

  Future<WorkNode> connect({String? pin}) async {
    final node = await WorkNode.connect(
      tls.code(_nodeId, ticket: _ticket, pin: pin),
    );
    addTearDown(node.close);
    return node;
  }

  Future<void> handle(HttpRequest request) async {
    final path = request.uri.path;
    requests.add((
      method: request.method,
      path: path,
      query: request.uri.query,
      cookie: request.headers.value(HttpHeaders.cookieHeader),
      marker: request.headers.value('x-rpi-web'),
      contentType: request.headers.contentType?.mimeType,
      protocol: request.headers.value('sec-websocket-protocol'),
      body: await utf8.decoder.bind(request).join(),
    ));
    final response = request.response;
    if (!available) {
      response.statusCode = HttpStatus.serviceUnavailable;
      await response.close();
      return;
    }
    if (path == redirectPath) {
      response.statusCode = HttpStatus.temporaryRedirect;
      response.headers.set(HttpHeaders.locationHeader, '/redirect-target');
      await response.close();
      return;
    }
    if (path == '/api/v1/tts' && speechAudio != null) {
      response.headers.contentType = ContentType('audio', 'mpeg');
      response.add(speechAudio!);
      await response.close();
      return;
    }
    if (path == '/api/v1/realtime') {
      final socket = await WebSocketTransformer.upgrade(
        request,
        protocolSelector: (protocols) =>
            protocols.contains(_protocol) ? _protocol : null,
      );
      sockets.add(socket);
      socket.add(
        jsonEncode({
          'type': 'hello',
          'version': 1,
          'hello': {
            'version': 1,
            'nodeId': _nodeId,
            'ownerEpoch': helloEpoch,
            'connectionId': 'node-connection',
            'capabilities': _capabilities,
          },
        }),
      );
      socket.listen((message) {
        final frame = jsonDecode(message as String) as Json;
        subscription = frame;
        socket.add(
          jsonEncode({
            'type': 'subscribed',
            'version': 1,
            'requestId': frame['requestId'],
            'sessionId': frame['sessionId'],
            'subscriptionId': frame['subscriptionId'],
          }),
        );
        onSubscribe?.call(socket, frame);
      }, onDone: () => socketClosed.complete());
      return;
    }
    if (path == '/api/v1/auth/qr/redeem') {
      response.headers.add(
        HttpHeaders.setCookieHeader,
        '$_cookie; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=600',
      );
    }
    final payload = switch (path) {
      '/api/v1/health' => {'sharingEnabled': true, 'nodeId': healthNodeId},
      '/api/v1/transports' => {
        'version': 1,
        'nodeId': discoveryNodeId,
        'ownerEpoch': 'node-epoch',
        'path': '/api/v1/realtime',
        'subprotocol': _protocol,
        'capabilities': _capabilities,
      },
      '/api/v1/auth' || '/api/v1/auth/qr/redeem' => {'authenticated': true},
      _ => await reply?.call(request.uri, requests.last.body),
    };
    if (payload == null) response.statusCode = HttpStatus.notFound;
    response.headers.contentType = ContentType.json;
    response.write(jsonEncode(payload));
    await response.close();
  }
}
