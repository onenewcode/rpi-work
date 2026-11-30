import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:crypto/crypto.dart';

part 'history_reads.dart';
part 'node_models.dart';
part 'pairing_code.dart';
part 'project_reads.dart';
part 'queue_commands.dart';
part 'realtime.dart';
part 'runtime_commands.dart';
part 'session_branches.dart';

const _timeout = Duration(seconds: 20);
const _invalidResponse = 'The node returned an invalid response.';

class WorkNode {
  static const sharedUsername = 'work';

  WorkNode._(this.origin, this.nodeId, {PairingCode? pairing})
    : _cookieName = _nodeCookieName(nodeId, paired: pairing != null),
      _requiresSecureCookie = pairing != null,
      _http = (pairing == null ? HttpClient() : _pinnedHttpClient(pairing))
        ..connectionTimeout = _timeout
        ..findProxy = ((_) => 'DIRECT');

  final Uri origin;
  final String nodeId;
  final HttpClient _http;
  final String _cookieName;
  final bool _requiresSecureCookie;
  Cookie? _cookie;
  DateTime? _cookieExpiresAt;
  final _sockets = <WebSocket>{};
  bool _closed = false;

  static Future<WorkNode> connect(
    PairingCode code, {
    bool Function()? isCurrent,
  }) async {
    final node = WorkNode._(code.origin, code.nodeId, pairing: code);
    try {
      void checkCode() {
        if (isCurrent?.call() == false) {
          throw const NodeException('授权已取消，请重新扫码。');
        }
        if (!code.expiresAt.isAfter(DateTime.now())) {
          throw const NodeException(
            'Pairing code has expired. Scan a new code.',
          );
        }
      }

      checkCode();
      final health = await node._request(
        'GET',
        ['health'],
        authenticated: false,
        decode: _object,
      );
      if (health['sharingEnabled'] != true || health['nodeId'] != code.nodeId) {
        throw const NodeException(
          'The pairing code does not match a node with sharing enabled.',
        );
      }
      checkCode();
      await node._authorize(['auth', 'qr', 'redeem'], {'ticket': code._ticket});
      return node;
    } finally {
      if (node._cookie == null || !node._confirmed) node.close();
    }
  }

  static Future<WorkNode> login(
    String address,
    String username,
    String password, {
    bool Function()? isCurrent,
  }) async {
    if (username.trim() != sharedUsername) {
      throw const NodeException('共享登录的用户名为 work。');
    }
    if (password.isEmpty) throw const NodeException('请输入共享密码。');
    final Uri origin;
    try {
      origin = _normalizeNodeOrigin(address);
    } on FormatException {
      throw const NodeException('请输入完整的 HTTPS 节点地址。');
    }
    final probe = WorkNode._(origin, '');
    final Json health;
    try {
      health = await probe._request(
        'GET',
        ['health'],
        authenticated: false,
        decode: _object,
      );
    } finally {
      probe.close();
    }
    final nodeId = health['nodeId'];
    if (health['sharingEnabled'] != true ||
        nodeId is! String ||
        !_validRealtimeId(nodeId)) {
      throw const NodeException('请使用已开启「工作协同」的 RPI Work 节点地址。');
    }
    if (isCurrent?.call() == false) {
      throw const NodeException('登录已取消。');
    }
    final node = WorkNode._(origin, nodeId);
    try {
      await node._authorize(
        ['auth'],
        {'username': sharedUsername, 'password': password},
      );
      return node;
    } on NodeException catch (error) {
      if (error.status == 401) {
        throw const NodeException('登录未获授权，请检查电脑上的共享密码。', status: 401);
      }
      if (error.status == 429) {
        throw const NodeException('登录尝试过多，请稍后重试。', status: 429);
      }
      rethrow;
    } finally {
      if (!node._confirmed) node.close();
    }
  }

  Future<void> _authorize(List<String> path, Json body) async {
    await _request(
      'POST',
      path,
      authenticated: false,
      mutation: true,
      body: body,
      captureCookie: true,
      decode: (value) {
        if (_object(value)['authenticated'] != true) {
          throw const FormatException();
        }
      },
    );
    await _request(
      'GET',
      ['auth'],
      decode: (value) {
        if (_object(value)['authenticated'] != true) {
          throw const NodeException(
            'The node did not confirm authorization.',
            status: 401,
          );
        }
      },
    );
  }

  bool _confirmed = false;

  Future<WorkspaceCatalog> catalog() async {
    final projects = await _request(
      'GET',
      ['projects'],
      decode: (value) => _array(
        _object(value)['projects'],
        (item) => WorkProject._fromJson(_object(item)),
      ),
    );
    final sessions = await _request(
      'GET',
      ['sessions'],
      decode: (value) => _array(
        _object(value)['sessions'],
        (item) => SessionSummary._fromJson(_object(item)),
      ),
    );
    return WorkspaceCatalog(projects: projects, sessions: sessions);
  }

  Future<WorkProject> createProject(String name) => _request(
    'POST',
    ['projects'],
    mutation: true,
    body: {'name': name},
    decode: (value) =>
        WorkProject._fromJson(_object(_object(value)['project'])),
  );

  Future<SessionSummary> getSession(String id) => _sessionSummary('GET', id);

  Future<SessionSummary> openSession(String id) =>
      _sessionSummary('POST', id, 'open');

  Future<SessionSummary> _sessionSummary(
    String method,
    String id, [
    String? action,
  ]) => _request(
    method,
    _session(id, action),
    mutation: action != null,
    decode: (value) {
      final session = SessionSummary._fromJson(_object(value));
      if (session.id != id) throw const FormatException();
      return session;
    },
  );

  Future<String> createSession(String projectId) => _request(
    'POST',
    ['sessions'],
    mutation: true,
    body: {'projectId': projectId},
    decode: (value) {
      final id = _string(_object(value)['sessionId']);
      if (!_validRealtimeId(id)) throw const FormatException();
      return id;
    },
  );

  Future<void> renameSession(String id, String title) => _request(
    'POST',
    _session(id, 'rename'),
    mutation: true,
    body: {'title': title},
    decode: (value) => _checkSessionMutation(value, id),
  );

  Future<void> setSessionPreferences(
    String id, {
    bool? pinned,
    bool? archived,
  }) => _request(
    'POST',
    _session(id, 'metadata'),
    mutation: true,
    body: {'archived': archived, 'pinned': pinned},
    decode: (value) => _checkSessionMutation(value, id),
  );

  Future<SessionAccess> access(String id) => _request(
    'GET',
    _session(id, 'access'),
    decode: (value) => SessionAccess._fromJson(_object(value)),
  );

  Future<SessionSnapshot> snapshot(String id, {int? limit}) => _request(
    'GET',
    _session(id, 'snapshot'),
    query: limit == null ? null : {'limit': '$limit'},
    decode: (value) {
      final snapshot = SessionSnapshot._fromJson(_object(value));
      if (snapshot.sessionId != id) throw const FormatException();
      return snapshot;
    },
  );

  Stream<WireEvent> events(
    String id, {
    required int afterSeq,
    void Function()? onSubscribed,
  }) => _events(this, id, afterSeq, onSubscribed);

  Future<void> prompt(String id, String text) =>
      _command(id, 'prompt', {'message': text});

  Future<void> promptWithImages(String id, String text, List<Json> images) =>
      _command(id, 'prompt', {
        'contentBlocks': [
          if (text.trim().isNotEmpty) {'type': 'text', 'text': text},
          ...images,
        ],
      });

  Future<List<QueuedMessage>> getQueue(String id) => _queueCommand(
    id,
    'get_queue',
    const {'includeCompleted': false},
    mutation: false,
    decode: (data) {
      final items = _array(data['items'], (value) {
        final item = _object(value);
        final entryId = _string(item['entryId']);
        if (entryId.trim().isEmpty) throw const FormatException();
        return QueuedMessage._(
          entryId,
          _string(item['queue']),
          _string(item['text']),
          _optionalString(item['status']),
          item['message'],
        );
      });
      if (_integer(data['count']) != items.length ||
          items.map((item) => item.entryId).toSet().length != items.length) {
        throw const FormatException();
      }
      return items;
    },
  );

  Future<bool> enqueueMessage(
    String id,
    String text, {
    String deliverAs = 'followUp',
  }) => _queueCommand(
    id,
    'queue_message',
    {'message': text, 'deliverAs': deliverAs},
    mutation: true,
    decode: (data) => _boolean(data['accepted']),
  );

  Future<void> abort(String id) => _command(id, 'abort', const {});

  Future<void> _command(String id, String command, Json data) => _request(
    'POST',
    _session(id, 'commands'),
    mutation: true,
    body: {'type': command, ...data},
    decode: (value) {
      final reply = _object(value);
      if (reply['type'] != 'response' || reply['command'] != command) {
        throw const FormatException();
      }
      final success = _boolean(reply['success']);
      final data = reply['data'];
      final accepted = data is Json ? data['accepted'] : null;
      if (!success || accepted == false) {
        throw const NodeException('节点拒绝了会话操作。');
      }
      // RPI acknowledges immediately. An ACP prompt replies at the end of the turn.
      final acpCompleted = data is Json && data['stopReason'] is String;
      if (command == 'prompt' && accepted != true && !acpCompleted) {
        throw const FormatException();
      }
    },
  );

  Future<void> respondToDialog(
    String id,
    String requestId, {
    Object? value,
    bool cancelled = false,
  }) => _request(
    'POST',
    _session(id, 'dialogs'),
    mutation: true,
    body: {
      'requestId': requestId,
      if (cancelled) 'cancelled': true else 'answer': value,
    },
    decode: (value) {
      final receipt = _object(value);
      if (!_boolean(receipt['accepted'] ?? receipt['ok'])) {
        throw const NodeException('The node rejected the dialog response.');
      }
    },
  );

  Future<void> logout() async {
    if (_closed) return;
    try {
      await _request(
        'DELETE',
        ['auth'],
        mutation: true,
        decode: (value) {
          if (_object(value)['authenticated'] != false) {
            throw const FormatException();
          }
        },
      );
    } finally {
      close();
    }
  }

  void close() {
    if (_closed) return;
    _closed = true;
    _cookie = null;
    _cookieExpiresAt = null;
    for (final socket in _sockets) {
      unawaited(_closeSocket(socket));
    }
    _sockets.clear();
    _http.close(force: true);
  }

  String _sessionCookie() {
    final cookie = _cookie;
    final expires = _cookieExpiresAt;
    if (_closed ||
        cookie == null ||
        (expires != null && !expires.isAfter(DateTime.now()))) {
      throw const NodeException('Node authorization has ended.', status: 401);
    }
    return '${cookie.name}=${cookie.value}';
  }

  Uri _url(List<String> path, [Map<String, String>? query]) => origin.replace(
    pathSegments: ['api', 'v1', ...path],
    queryParameters: query,
  );

  Future<Uint8List> synthesizeReply(String text, String voice) async {
    const limit = 2 * 1024 * 1024;
    final cookie = _sessionCookie();
    HttpClientRequest? pending;
    try {
      final request = await _http
          .openUrl('POST', _url(['tts'], null))
          .timeout(_timeout);
      pending = request;
      request
        ..followRedirects = false
        ..headers.set('x-rpi-web', '1')
        ..headers.set(HttpHeaders.acceptHeader, 'audio/mpeg')
        ..headers.contentType = ContentType.json;
      request.headers.set(HttpHeaders.cookieHeader, cookie);
      request.add(utf8.encode(jsonEncode({'text': text, 'voice': voice})));
      final response = await request.close().timeout(_timeout);
      final status = response.statusCode;
      if (status != HttpStatus.ok) {
        unawaited(response.drain<void>().catchError((Object _) {}));
        throw _httpError(status);
      }
      if (response.headers.contentType?.mimeType != 'audio/mpeg' ||
          response.contentLength > limit) {
        await response.listen(null).cancel();
        throw const NodeException('节点返回的朗读音频无效。');
      }
      final bytes = BytesBuilder(copy: false);
      await for (final chunk in response.timeout(_timeout)) {
        if (bytes.length + chunk.length > limit) {
          throw const NodeException('节点返回的朗读音频过大。');
        }
        bytes.add(chunk);
      }
      if (bytes.isEmpty) throw const NodeException('节点返回的朗读音频为空。');
      return bytes.takeBytes();
    } on TimeoutException {
      pending?.abort();
      throw const NodeException('请求节点朗读超时。');
    } on IOException {
      throw const NodeException('无法连接节点朗读服务。');
    }
  }

  Future<T> _request<T>(
    String method,
    List<String> path, {
    Json? body,
    Map<String, String>? query,
    bool authenticated = true,
    bool mutation = false,
    bool captureCookie = false,
    required T Function(Object?) decode,
  }) async {
    final cookie = authenticated ? _sessionCookie() : null;
    final String? encoded;
    try {
      encoded = body == null ? null : jsonEncode(body);
    } on JsonUnsupportedObjectError {
      throw const NodeException('The request contains an unsupported value.');
    }
    var sent = false;
    HttpClientRequest? pending;
    try {
      final request = await _http
          .openUrl(method, _url(path, query))
          .timeout(_timeout);
      pending = request;
      request
        ..followRedirects = false
        ..headers.set('x-rpi-web', '1')
        ..headers.set(HttpHeaders.acceptHeader, 'application/json');
      if (cookie != null) request.headers.set(HttpHeaders.cookieHeader, cookie);
      if (encoded != null) {
        request.headers.contentType = ContentType.json;
        request.write(encoded);
      }
      sent = true;
      final response = await request.close().timeout(_timeout);
      final status = response.statusCode;
      if (status < 200 || status >= 300) {
        unawaited(response.drain<void>().catchError((Object _) {}));
        throw _httpError(status, mutation: mutation);
      }
      final result = decode(
        jsonDecode(await utf8.decoder.bind(response).join().timeout(_timeout)),
      );
      if (captureCookie) _captureCookie(response);
      if (method == 'GET' && path.length == 1 && path.single == 'auth') {
        _confirmed = true;
      }
      return result;
    } on FormatException {
      throw NodeException(_invalidResponse, outcomeUnknown: mutation && sent);
    } on TimeoutException {
      pending?.abort();
      throw NodeException(
        'The node did not respond in time.',
        outcomeUnknown: mutation && sent,
      );
    } on HandshakeException {
      throw NodeException(
        _requiresSecureCookie
            ? 'The node certificate could not be verified. Scan a new code on the computer.'
            : 'The node certificate could not be verified.',
        outcomeUnknown: mutation && sent,
      );
    } on IOException {
      throw NodeException(
        'The connection to the node failed.',
        outcomeUnknown: mutation && sent,
      );
    }
  }

  void _captureCookie(HttpClientResponse response) {
    for (final cookie in response.cookies) {
      if (cookie.name == _cookieName &&
          (cookie.domain == null || cookie.domain == origin.host) &&
          cookie.path == '/' &&
          (!_requiresSecureCookie || cookie.secure) &&
          (cookie.maxAge == null || cookie.maxAge! > 0) &&
          _secretPattern.hasMatch(cookie.value)) {
        final age = cookie.maxAge;
        _cookieExpiresAt = age == null
            ? cookie.expires
            : DateTime.now().add(Duration(seconds: age));
        _cookie = cookie;
        return;
      }
    }
    throw const FormatException();
  }
}

String _nodeCookieName(String nodeId, {required bool paired}) {
  // A Cookie's scope does not include its port. Mirror the server's App namespace.
  final scope = paired ? 'mobile-tls:$nodeId' : nodeId;
  final hash = sha256.convert(utf8.encode(scope)).toString().substring(0, 16);
  return 'rpi_work_desktop_$hash';
}

HttpClient _pinnedHttpClient(PairingCode code) {
  final context = SecurityContext(withTrustedRoots: false);
  return HttpClient(context: context)
    ..connectionFactory = (uri, proxyHost, proxyPort) async {
      if (uri.origin != code.origin.origin ||
          proxyHost != null ||
          proxyPort != null) {
        throw const HandshakeException('Unexpected pairing endpoint.');
      }

      bool badCertificateCallback(X509Certificate certificate) =>
          sha256.convert(certificate.der).toString() == code._certSha256;

      final task = await SecureSocket.startConnect(
        uri.host,
        uri.port,
        context: context,
        onBadCertificate: badCertificateCallback,
      );
      return ConnectionTask.fromSocket(
        task.socket.then((socket) {
          // The callback only runs on trust failure. Check the leaf even if the
          // platform accepted it, before handing the socket to HTTP.
          final leaf = socket.peerCertificate;
          if (leaf == null || !badCertificateCallback(leaf)) {
            socket.destroy();
            throw const HandshakeException('Unexpected pairing certificate.');
          }
          return socket;
        }),
        task.cancel,
      );
    };
}

List<String> _session(String id, [String? action]) {
  if (!_validRealtimeId(id) || id == '.' || id == '..') {
    throw const NodeException('Invalid session ID.');
  }
  return ['sessions', id, ?action];
}

void _checkSessionMutation(Object? value, String id) {
  if (_object(value)['sessionId'] != id) throw const FormatException();
}

NodeException _httpError(int status, {bool mutation = false}) {
  final message = switch (status) {
    401 || 403 => 'Node authorization was denied or has ended.',
    >= 300 && < 400 => 'The node returned a redirect.',
    429 => 'The node received too many requests.',
    _ => 'The node request failed (HTTP $status).',
  };
  return NodeException(
    message,
    status: status,
    outcomeUnknown:
        mutation && (status == 408 || (status >= 500 && status != 501)),
  );
}
