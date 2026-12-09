import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/node/work_node.dart';

const _ticket =
    'abababababababababababababababababababababababababababababababab';
// Version 2 envelope using the Rust QR algorithm and nonce bytes 00 through 0b.
const _sealed = <String, Object>{
  'v': 2,
  'type': 'rpi-work-qr',
  'n': 'AAECAwQFBgcICQoL',
  'd':
      'a1CAo2g23V_L5sQNB_gFzREIasWJXFBnWGO_f3ru9d70CvskhGVnaKVfj9TW1J77'
      '4BdZjYPZmCTsSWaTRFHDY_3QY1VXo1qaUQn5N_tKRF6slJgmvHAooeYVfneaOGDa'
      'RCxG0r4yTRpr5p-8ZF_hZcIBWUun87RCOXiQf-'
      'o5aU5rD9W8JoRzZhxi8zXrjsU6AutWWldvNy3PJiAsk79FeGL6QE0kY130Aj8WB2'
      '2gBt1Lox2Kmllz0Z_ZMaVMpXl8K6_5a7wY4sCj2uXuGKEZgEjBjmAhPnyLX_5t0W'
      '7qhIhNwTuHcApvATSMTE_C_6m7V5n7u5ouvMvv9ClTtn3P3Yz4C4Q5uQ',
  'm': 'wJPHDkK5zZGr_7rytHDp4w',
};

const _pin = '1212121212121212121212121212121212121212121212121212121212121212';

final _now = DateTime.fromMillisecondsSinceEpoch(1000000, isUtc: true);

String _plaintext({
  String address = 'https://10.1.2.3:13031/',
  int version = 2,
  Object? certSha256 = _pin,
  int expiresAt = 1120,
}) => jsonEncode({
  'v': version,
  'type': 'rpi-work-node-auth',
  'address': address,
  'ticket': _ticket,
  'expiresAt': expiresAt,
  'nodeId': 'node-a',
  'certSha256': ?certSha256,
});

void main() {
  test('wrapped and unwrapped v2 codes parse to the same pairing', () {
    for (final text in [jsonEncode(_sealed), _plaintext()]) {
      final code = PairingCode.parse(text, now: _now);
      expect(code.origin, Uri.parse('https://10.1.2.3:13031'));
      expect(code.nodeId, 'node-a');
      expect(code.expiresAt, _now.add(const Duration(seconds: 120)));
    }
  });

  test('legacy EasyTier QR still parses for a direct connection', () {
    final direct = jsonDecode(_plaintext()) as Map<String, dynamic>;
    final code = PairingCode.parse(
      jsonEncode({
        ...direct,
        'v': 3,
        'easyTier': {'network': 'work-${'a' * 32}', 'secret': 'b' * 64},
      }),
      now: _now,
    );
    expect(code.origin, Uri.parse('https://10.1.2.3:13031'));
    expect(code.nodeId, 'node-a');
  });

  test(
    'v4 advertises relay enrollment without placing a credential in the QR',
    () {
      final direct = jsonDecode(_plaintext()) as Map<String, dynamic>;
      final qr = {...direct, 'v': 4, 'allowRelay': true};
      final code = PairingCode.parse(jsonEncode(qr), now: _now);
      expect(code.nodeId, 'node-a');
      expect(
        () => PairingCode.parse(
          jsonEncode({...qr, 'allowRelay': false}),
          now: _now,
        ),
        throwsFormatException,
      );
      expect(
        () => PairingCode.parse(jsonEncode({...qr, 'easyTier': {}}), now: _now),
        throwsFormatException,
      );
    },
  );

  test('rejects tampered envelope and redacts malformed credential input', () {
    for (final text in [
      jsonEncode({
        ..._sealed,
        'm': 'A${(_sealed['m'] as String).substring(1)}',
      }),
      jsonEncode({..._sealed, 'd': 'invalid='}),
      '${_plaintext()}$_ticket',
    ]) {
      expect(
        () => PairingCode.parse(text, now: _now),
        throwsA(
          isA<FormatException>().having(
            (error) => error.toString(),
            'redacted error',
            'FormatException: Invalid RPI Work authorization code.',
          ),
        ),
      );
    }
  });

  test('rejects v1 and requires an exact lowercase SHA-256 fingerprint', () {
    for (final text in [
      _plaintext(version: 1, certSha256: null),
      _plaintext(version: 1),
      _plaintext(certSha256: null),
      _plaintext(certSha256: 'AB' * 32),
      _plaintext(certSha256: 'ab' * 31),
      _plaintext(certSha256: '${'ab' * 32} '),
      _plaintext(certSha256: 'gz' * 32),
      _plaintext(certSha256: 123),
    ]) {
      expect(() => PairingCode.parse(text, now: _now), throwsFormatException);
    }
  });

  test('rejects expired codes and unsafe node addresses', () {
    expect(
      () => PairingCode.parse(_plaintext(expiresAt: 1000), now: _now),
      throwsFormatException,
    );
    expect(
      () => PairingCode.parse(_plaintext(expiresAt: 1181), now: _now),
      throwsFormatException,
    );
    for (final address in [
      'http://10.1.2.3:13031',
      'https://localhost:13031',
      'https://127.0.0.1:13031',
      'https://[::ffff:127.0.0.1]:13031',
      'https://node.test@other.test',
      'https://node.test/path',
      'https://node.test/?ticket=$_ticket',
    ]) {
      expect(
        () => PairingCode.parse(_plaintext(address: address), now: _now),
        throwsFormatException,
      );
    }
  });
}
