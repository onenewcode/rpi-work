import 'dart:convert';

import 'package:nsd/nsd.dart' as nsd;

import 'work_node.dart';

class NearbyNode {
  const NearbyNode(this.origin, this.nodeId, {this.deviceName});

  final Uri origin;
  final String nodeId;
  final String? deviceName;
}

Future<List<NearbyNode>> discoverNearbyNodes() async {
  final discovery = await nsd.startDiscovery('_rpi-node._tcp');
  final List<nsd.Service> services;
  try {
    await Future<void>.delayed(const Duration(seconds: 3));
    services = discovery.services.take(24).toList();
  } finally {
    await nsd.stopDiscovery(discovery);
  }
  final results = await Future.wait(services.map(_probeService));
  final seen = <String>{};
  return [
    for (final node in results.nonNulls)
      if (seen.add(node.nodeId)) node,
  ];
}

Future<NearbyNode?> _probeService(nsd.Service service) async {
  final port = service.port;
  final advertised = service.txt?['node_id'];
  if (port == null || port < 1 || port > 65535 || advertised == null) {
    return null;
  }
  final expected = utf8.decode(advertised, allowMalformed: true);
  final hosts = {
    ...?service.addresses?.map((address) => address.address),
    if (service.host case final host? when host.isNotEmpty) host,
  };
  for (final host in hosts) {
    try {
      final origin = Uri(scheme: 'http', host: host, port: port);
      final probe = await WorkNode.probeNearby(origin);
      if (probe.nodeId == expected) {
        return NearbyNode(origin, probe.nodeId, deviceName: probe.deviceName);
      }
    } on FormatException {
      // Another advertised address may still be reachable.
    } on NodeException {
      // Discovery is an address hint. Only a matching node is shown.
    }
  }
  return null;
}
