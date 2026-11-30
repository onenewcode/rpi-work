import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:work_mobile/src/node/work_node.dart';

class NodeTls {
  NodeTls._(this.server, this.address, this.certSha256);

  static Future<NodeTls> start() async {
    final ip = await localPairingAddress();
    final chain = File('test/support/node_test_cert.pem').readAsBytesSync();
    final key = File('test/support/node_test_key.pem').readAsBytesSync();
    final der = base64Decode(
      LineSplitter.split(ascii.decode(chain))
          .where((line) => !line.startsWith('-----'))
          .join(),
    );
    final context = SecurityContext()
      ..useCertificateChainBytes(chain)
      ..usePrivateKeyBytes(key);
    final server = await HttpServer.bindSecure(ip, 0, context);
    return NodeTls._(
      server,
      Uri(scheme: 'https', host: ip.address, port: server.port),
      sha256.convert(der).toString(),
    );
  }

  final HttpServer server;
  final Uri address;
  final String certSha256;

  Future<WorkNode> connect(String nodeId) => HttpOverrides.runWithHttpOverrides(
    () => WorkNode.connect(code(nodeId)),
    _FixtureHttpOverrides(),
  );

  PairingCode code(String nodeId, {String? ticket, String? pin}) =>
      PairingCode.parse(
        jsonEncode({
          'v': 2,
          'type': 'rpi-work-node-auth',
          'address': address.toString(),
          'nodeId': nodeId,
          'expiresAt': DateTime.now().millisecondsSinceEpoch ~/ 1000 + 120,
          'ticket': ticket ?? 'ab' * 32,
          'certSha256': pin ?? certSha256,
        }),
      );
}

// Widget tests provide a canned HTTP 400 client. Use real TLS sockets here.
class _FixtureHttpOverrides extends HttpOverrides {}

// Bind to a local interface the production origin validator can reach.
Future<InternetAddress> localPairingAddress() async {
  final interfaces = await NetworkInterface.list(
    type: InternetAddressType.IPv4,
  );
  final addresses = interfaces.expand((interface) => interface.addresses);
  if (addresses.isEmpty) {
    throw StateError('TLS fixtures require a LAN IPv4 interface.');
  }
  return addresses.first;
}
