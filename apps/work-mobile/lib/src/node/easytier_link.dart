import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:math';

import 'package:ffi/ffi.dart';

/// A device credential returned after redeeming an owner-issued ticket.
final class EasyTierProfile {
  EasyTierProfile._(
    this.relay,
    this.network,
    this.credential,
    this.id,
    this.port,
  );

  factory EasyTierProfile.parse(Object? value) {
    if (value is! Map<String, dynamic> || value.length != 5) {
      throw const FormatException('Invalid EasyTier profile.');
    }
    final address = value['relay'];
    final network = value['network'];
    final credential = value['credential'];
    final id = value['id'];
    final port = value['port'];
    final relay = address is String && address.length <= 512
        ? Uri.tryParse(address)
        : null;
    if (relay == null ||
        !['tcp', 'udp'].contains(relay.scheme) ||
        relay.host.isEmpty ||
        relay.userInfo.isNotEmpty ||
        relay.path.isNotEmpty ||
        relay.hasQuery ||
        relay.hasFragment ||
        !relay.hasPort ||
        relay.port < 1 ||
        relay.port > 65535 ||
        network is! String ||
        !RegExp(r'^work-[0-9a-f]{32}$').hasMatch(network) ||
        credential is! String ||
        !RegExp(r'^[A-Za-z0-9+/]{43}=$').hasMatch(credential) ||
        id is! String ||
        !RegExp(r'^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$').hasMatch(id) ||
        port is! int ||
        port < 1 ||
        port > 65535) {
      throw const FormatException('Invalid EasyTier profile.');
    }
    return EasyTierProfile._(relay, network, credential, id, port);
  }

  final Uri relay;
  final String network;
  final String credential;
  final String id;
  final int port;

  Map<String, Object> toJson() => {
    'relay': relay.toString(),
    'network': network,
    'credential': credential,
    'id': id,
    'port': port,
  };
}

/// Owns one userspace EasyTier forward. Only the App's loopback port is bound.
final class EasyTierLink {
  EasyTierLink(this.profile);

  final EasyTierProfile profile;
  Future<int>? _starting;
  String? _instance;
  bool _closed = false;

  static final _instances = <String>{};
  static _EasyTierLibrary? _library;

  Future<int?> localPort() async {
    if (_closed || !Platform.isAndroid) return null;
    final starting = _starting ??= _start();
    try {
      return await starting;
    } on Exception {
      if (identical(_starting, starting)) _starting = null;
      rethrow;
    }
  }

  Future<int> _start() async {
    final _EasyTierLibrary library;
    try {
      library = _library ??= _EasyTierLibrary();
    } on ArgumentError {
      throw const SocketException('EasyTier is unavailable in this build.');
    }
    final reservation = await ServerSocket.bind(
      InternetAddress.loopbackIPv4,
      0,
    );
    final local = reservation.port;
    await reservation.close();
    if (_closed) throw const SocketException('EasyTier connection closed.');
    final random = Random.secure();
    final name = 'work-app-${random.nextInt(1 << 32).toRadixString(16)}';
    final config =
        '''
instance_name = "$name"
dhcp = true
listeners = []

[network_identity]
network_name = "${profile.network}"

[secure_mode]
enabled = true
local_private_key = "${profile.credential}"

[flags]
no_tun = true
bind_device = false
enable_ipv6 = false
disable_kcp_input = true
disable_quic_input = true

[[peer]]
uri = ${jsonEncode(profile.relay.toString())}

[[port_forward]]
bind_addr = "127.0.0.1:$local"
dst_addr = "10.201.17.2:${profile.port}"
proto = "tcp"
''';
    final encoded = config.toNativeUtf8();
    try {
      if (library.run(encoded) != 0) {
        throw const SocketException('Could not start the EasyTier connection.');
      }
    } finally {
      malloc.free(encoded);
    }
    _instances.add(name);
    _instance = name;
    return local;
  }

  void close() {
    _closed = true;
    final name = _instance;
    if (name == null || !_instances.contains(name)) return;
    final remaining = _instances.where((instance) => instance != name).toList();
    final names = remaining.isEmpty
        ? nullptr.cast<Pointer<Utf8>>()
        : calloc<Pointer<Utf8>>(remaining.length);
    try {
      for (var index = 0; index < remaining.length; index++) {
        names[index] = remaining[index].toNativeUtf8();
      }
      if (_library!.retain(names, remaining.length) == 0) {
        _instances.remove(name);
        _instance = null;
      }
    } finally {
      for (var index = 0; index < remaining.length; index++) {
        malloc.free(names[index]);
      }
      if (remaining.isNotEmpty) calloc.free(names);
    }
  }
}

final class _EasyTierLibrary {
  _EasyTierLibrary() {
    final library = DynamicLibrary.open('libeasytier_ffi.so');
    run = library
        .lookupFunction<
          Int32 Function(Pointer<Utf8>),
          int Function(Pointer<Utf8>)
        >('run_network_instance');
    retain = library
        .lookupFunction<
          Int32 Function(Pointer<Pointer<Utf8>>, Size),
          int Function(Pointer<Pointer<Utf8>>, int)
        >('retain_network_instance');
  }

  late final int Function(Pointer<Utf8>) run;
  late final int Function(Pointer<Pointer<Utf8>>, int) retain;
}
