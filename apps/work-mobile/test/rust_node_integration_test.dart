import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/transcript.dart';
import 'package:work_mobile/src/node/work_node.dart';

import 'support/node_tls.dart';

void main() {
  final fixturePath = Platform.environment['WORK_MOBILE_NODE_FIXTURE'];
  final rpcPath = Platform.environment['WORK_MOBILE_RPC_FIXTURE'];
  test(
    'pairs, reads saved history, and receives a settled reply from the Rust node',
    skip: fixturePath == null || rpcPath == null
        ? 'Set WORK_MOBILE_NODE_FIXTURE and WORK_MOBILE_RPC_FIXTURE.'
        : false,
    () async {
      final bindIp = await localPairingAddress();
      final server = await Process.start(
        fixturePath!,
        [rpcPath!, '--web-proxy', '--mobile-tls'],
        environment: {'WORK_FIXTURE_TLS_HOST': bindIp.address},
      );
      server.stderr.drain<void>();
      addTearDown(() async {
        server.stdin.writeln('{"op":"shutdown"}');
        await server.stdin.close();
        await server.exitCode.timeout(
          const Duration(seconds: 10),
          onTimeout: () {
            server.kill();
            return server.exitCode;
          },
        );
      });
      final ready = jsonDecode(
        await server.stdout
            .transform(utf8.decoder)
            .transform(const LineSplitter())
            .first
            .timeout(const Duration(seconds: 10)),
      ) as Json;
      expect(ready['tlsUrl'], isA<String>(), reason: 'Fixture HTTPS origin');
      final tlsUrl = Uri.parse(ready['tlsUrl'] as String);
      expect(tlsUrl.host, bindIp.address);
      expect(ready['certSha256'], matches(r'^[0-9a-f]{64}$'));
      final nodeId = ready['nodeId'] as String;
      final id = ready['sessionId'] as String;

      final node = await WorkNode.connect(
        PairingCode.parse(
          jsonEncode({
            'v': 2,
            'type': 'rpi-work-node-auth',
            'address': tlsUrl.toString(),
            'nodeId': nodeId,
            'ticket': ready['tlsTicket'],
            'expiresAt': ready['tlsExpiresAt'],
            'certSha256': ready['certSha256'],
          }),
        ),
      );
      try {
        expect(node.nodeId, nodeId);
        final catalog = await node.catalog();
        expect(catalog.projects.single.id, ready['projectId']);
        expect(catalog.sessions.single.id, id);
        await node.projectDirectory(catalog.projects.single.id, '');
        final project = await node.createProject('Flutter mobile test');
        expect(
          (await node.catalog()).projects.map((item) => item.id),
          contains(project.id),
        );
        await node.renameSession(id, 'Mobile integration');
        await node.setSessionPreferences(id, pinned: true);
        final opened = await node.openSession(id);
        expect(opened.title, 'Mobile integration');
        expect(opened.pinned, true);
        final access = await node.access(id);
        expect(
          access.commands,
          containsAll(['prompt', 'get_queue', 'get_state']),
        );
        final configuration = await node.runtimeConfiguration(id);
        expect(configuration.protocol, 'rpi');
        expect(configuration.commands, contains('get_available_models'));
        expect((await node.runtimeSummary(id)).busy, isFalse);
        expect(await node.runtimeModels(id), isEmpty);
        expect(await node.runtimeThinkingLevels(id), isEmpty);
        expect(await node.getQueue(id), isEmpty);
        expect(access.imagePrompts, isTrue);
        final snapshot = await node.snapshot(
          id,
          limit: access.snapshotLimit ? 80 : null,
        );
        expect(snapshot.sessionId, id);
        final transcript = Transcript.fromSnapshot(snapshot);
        final live = StreamIterator(
          node.events(id, afterSeq: snapshot.lastSeq),
        );
        try {
          expect(await live.moveNext(), true);
          expect(live.current.type, 'ready');
          await node.promptWithImages(id, 'Flutter integration test', [
            {
              'type': 'image',
              'mimeType': 'image/png',
              'data': 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jD1sAAAAASUVORK5CYII=',
            },
          ]);
          while (await live.moveNext().timeout(const Duration(seconds: 10))) {
            final event = live.current;
            transcript.apply(event);
            if (event.type == 'agent_settled') break;
          }
          expect(
            transcript.messages.map((message) => message.text),
            contains('fixture reply'),
          );
          expect(transcript.running, false);
          expect(transcript.settlementCount, 1);
        } finally {
          await live.cancel();
        }
        final reopened = Transcript.fromSnapshot(await node.snapshot(id));
        expect(reopened.cursor, transcript.cursor);
        final replay = Transcript.fromSnapshot(snapshot);
        await for (final event
            in node
                .events(id, afterSeq: snapshot.lastSeq)
                .timeout(const Duration(seconds: 10))) {
          replay.apply(event);
          if (event.type == 'agent_settled') break;
        }
        expect(
          replay.messages.map((message) => message.text),
          contains('fixture reply'),
        );
        expect(replay.cursor, transcript.cursor);
      } finally {
        await node.logout();
      }
    },
  );
}
