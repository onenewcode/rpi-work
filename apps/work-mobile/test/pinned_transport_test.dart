import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/node/pinned_transport.dart';

class _LiveHttp extends HttpOverrides {}

void main() {
  test(
    'keeps the HTTP authority when falling back to the local forward',
    () async {
      final context = SecurityContext()
        ..useCertificateChain('test/support/node_test_cert.pem')
        ..usePrivateKey('test/support/node_test_key.pem');
      final relay = await HttpServer.bindSecure(
        InternetAddress.loopbackIPv4,
        0,
        context,
      );
      addTearDown(() => relay.close(force: true));
      relay.listen((request) async {
        request.response.write(request.headers.value(HttpHeaders.hostHeader));
        await request.response.close();
      });
      final sample = await SecureSocket.connect(
        InternetAddress.loopbackIPv4,
        relay.port,
        onBadCertificate: (_) => true,
      );
      final pin = sha256.convert(sample.peerCertificate!.der).toString();
      sample.destroy();

      final reservation = await ServerSocket.bind(
        InternetAddress.loopbackIPv4,
        0,
      );
      final address = Uri.parse('https://127.0.0.1:${reservation.port}');
      await reservation.close();
      var relayCalls = 0;
      Future<int> useRelay() async {
        relayCalls++;
        return relay.port;
      }

      await HttpOverrides.runWithHttpOverrides(() async {
        Future<String> request(HttpClient client, Uri uri) async {
          try {
            final response = await (await client.getUrl(uri)).close();
            return await response.transform(utf8.decoder).join();
          } finally {
            client.close(force: true);
          }
        }

        expect(
          await request(
            pinnedNodeClient(address, pin, relayPort: useRelay),
            address,
          ),
          address.authority,
        );
        expect(relayCalls, 1);
        final direct = address.replace(port: relay.port);
        expect(
          await request(
            pinnedNodeClient(direct, pin, relayPort: useRelay),
            direct,
          ),
          direct.authority,
        );
        expect(relayCalls, 1);
        await expectLater(
          request(
            pinnedNodeClient(direct, '0' * 64, relayPort: useRelay),
            direct,
          ),
          throwsA(isA<HandshakeException>()),
        );
        expect(relayCalls, 1);
      }, _LiveHttp());
    },
  );
}
