part of 'work_node.dart';

class RecentNode {
  const RecentNode._(this.origin, this.nodeId, this._pin);

  factory RecentNode._fromJson(Json json) {
    final id = _string(json['nodeId']);
    if (!_validRealtimeId(id)) throw const FormatException();
    final pin = _optionalString(json['pin']);
    if (pin != null && !_secretPattern.hasMatch(pin)) {
      throw const FormatException();
    }
    return RecentNode._(_normalizeNodeOrigin(_string(json['origin'])), id, pin);
  }

  final Uri origin;
  final String nodeId;
  final String? _pin;

  String get key => sha256.convert(utf8.encode('$origin\n$nodeId')).toString();

  Json toJson() => {'origin': '$origin', 'nodeId': nodeId, 'pin': ?_pin};
}

class RecentNodes {
  RecentNodes({
    Future<Directory> Function()? directory,
    FlutterSecureStorage? credentials,
  }) : _directory = directory ?? getApplicationSupportDirectory,
       _credentials = credentials ?? const FlutterSecureStorage();

  static const _maxRecent = 12;
  final Future<Directory> Function() _directory;
  final FlutterSecureStorage _credentials;
  Future<void> _updates = Future.value();
  Future<void> _cacheWrites = Future.value();

  void _save(Future<void> Function() write) {
    _cacheWrites = _cacheWrites.then((_) => write()).catchError((Object _) {});
  }

  Future<List<RecentNode>> load() async {
    await _updates;
    return _load();
  }

  Future<List<RecentNode>> _load() async {
    final data = await _read('connections.json');
    final entries = data?['nodes'];
    if (entries is! List) return const [];
    return [
      for (final entry in entries.take(_maxRecent))
        ?_decode(() => RecentNode._fromJson(_object(entry))),
    ];
  }

  Future<void> remember(WorkNode node) {
    node._recent = this;
    final selected = node.recentNode;
    final token = node._cookie?.value;
    final expiry = node._cookieExpiresAt?.millisecondsSinceEpoch;
    final easyTier = node._relay?.profile.toJson();
    final pending = _updates.then((_) async {
      final previous = await _load();
      final entries = [
        selected,
        ...previous.where((item) => item.key != selected.key),
      ];
      if (token != null) {
        await _credentials
            .write(
              key: 'work-node-${selected.key}',
              value: jsonEncode({
                'token': token,
                'expiresAt': expiry,
                'easyTier': ?easyTier,
              }),
            )
            .catchError((Object _) {});
      }
      await _write('connections.json', {
        'nodes': entries.take(_maxRecent).map((item) => item.toJson()).toList(),
      });
      for (final removed in entries.skip(_maxRecent)) {
        await _credentials
            .delete(key: 'work-node-${removed.key}')
            .catchError((Object _) {});
        _save(() async {
          final folder = Directory('${(await _folder()).path}/${removed.key}');
          if (await folder.exists()) await folder.delete(recursive: true);
        });
      }
    });
    _updates = pending.catchError((Object _) {});
    return _updates;
  }

  WorkNode open(RecentNode entry) {
    final node = WorkNode._(
      entry.origin,
      entry.nodeId,
      certificatePin: entry._pin,
    ).._recent = this;
    node._restoreCredential = _restore(node);
    return node;
  }

  Future<void> _restore(WorkNode node) async {
    try {
      final value = await _credentials.read(
        key: 'work-node-${node.recentNode.key}',
      );
      if (value == null || node._closed || node._cookie != null) return;
      final data = _object(jsonDecode(value));
      final token = _string(data['token']);
      if (!_secretPattern.hasMatch(token)) return;
      final expiresAt = data['expiresAt'];
      if (node.usesPairing && data['easyTier'] != null) {
        try {
          node._setRelay(EasyTierProfile.parse(data['easyTier']));
        } on FormatException {
          // Invalid tunnel metadata does not invalidate the node login.
        }
      }
      node._cookie = Cookie(node._cookieName, token);
      node._cookieExpiresAt = expiresAt is int
          ? DateTime.fromMillisecondsSinceEpoch(expiresAt)
          : null;
    } on Exception {
      // History remains readable when the operating system cannot restore a credential.
    }
  }

  Future<Directory> _folder() async =>
      Directory('${(await _directory()).path}/node-history-v1');

  Future<Json?> _read(String name) async {
    try {
      final file = File('${(await _folder()).path}/$name');
      if (await file.length() > _maxRecordBytes) return null;
      return _object(jsonDecode(await file.readAsString()));
    } on Exception {
      return null;
    }
  }

  static const _maxRecordBytes = 8 * 1024 * 1024;

  Future<void> _write(String name, Json data) async {
    File? staging;
    try {
      final bytes = utf8.encode(jsonEncode(data));
      if (bytes.length > _maxRecordBytes) return;
      final output = File('${(await _folder()).path}/$name');
      await output.parent.create(recursive: true);
      staging = File('${output.path}.tmp');
      await staging.writeAsBytes(bytes, flush: true);
      await staging.rename(output.path);
    } on Exception {
      if (staging != null) {
        try {
          await staging.delete();
        } on FileSystemException {
          // A future update can replace an abandoned staging file.
        }
      }
    }
  }

  Future<void> _trimSnapshots(RecentNode node) async {
    try {
      final folder = Directory('${(await _folder()).path}/${node.key}');
      final records = <(File, FileStat)>[];
      await for (final file in folder.list()) {
        if (file is File && file.path.endsWith('.snapshot.json')) {
          records.add((file, await file.stat()));
        }
      }
      records.sort((a, b) => b.$2.modified.compareTo(a.$2.modified));
      var size = 0;
      for (final (file, stat) in records) {
        size += stat.size;
        if (size > 48 * 1024 * 1024) await file.delete();
      }
    } on FileSystemException {
      // Reading existing records works even if eviction fails.
    }
  }
}

T? _decode<T>(T Function() parse) {
  try {
    return parse();
  } on FormatException {
    return null;
  }
}

extension WorkNodeHistoryCache on WorkNode {
  String _snapshotPath(String id) =>
      '${recentNode.key}/${sha256.convert(utf8.encode(id))}.snapshot.json';

  Future<WorkspaceCatalog?> cachedCatalog() async {
    final data = await _recent?._read('${recentNode.key}/catalog.json');
    if (data == null) return null;
    return _decode(
      () => WorkspaceCatalog(
        projects: _array(
          data['projects'],
          (item) => WorkProject._fromJson(_object(item)),
        ),
        sessions: _array(
          data['sessions'],
          (item) => SessionSummary._fromJson(_object(item)),
        ),
      ),
    );
  }

  Future<SessionSnapshot?> cachedSnapshot(String id) async =>
      _decodeCachedSnapshot(id, await _recent?._read(_snapshotPath(id)));

  SessionSnapshot? _decodeCachedSnapshot(String id, Json? data) {
    if (data == null) return null;
    final snapshot = _decode(
      () => SessionSnapshot._fromJson({
        ...data,
        'pendingDialogs': const [],
        'pendingDialog': null,
      }),
    );
    return snapshot?.sessionId == id ? snapshot : null;
  }

  Future<void> cacheRecentSessions(WorkspaceCatalog catalog) async {
    if (_recent == null || _closed) return;
    // A slow snapshot can overlap several catalog refreshes. Keep the latest.
    _pendingPrefetch = catalog;
    if (_prefetching) return;
    _prefetching = true;
    try {
      while (!_closed) {
        final latest = _pendingPrefetch;
        if (latest == null) {
          await _recent?._cacheWrites;
          if (_pendingPrefetch == null) return;
          continue;
        }
        _pendingPrefetch = null;
        await _cacheRecentSessions(latest);
      }
    } finally {
      _prefetching = false;
      _pendingPrefetch = null;
    }
  }

  Future<void> _cacheRecentSessions(WorkspaceCatalog catalog) async {
    final sessions =
        catalog.sessions.where((session) => !session.archived).toList()
          ..sort((a, b) => b.updatedAt.compareTo(a.updatedAt));
    for (final session in sessions.take(12)) {
      if (_closed || _pendingPrefetch != null) return;
      if (session.status == 'offline' && session.lastSeq == 0) continue;
      final record = await _recent?._read(_snapshotPath(session.id));
      if (_closed || _pendingPrefetch != null) return;
      final cached = _decodeCachedSnapshot(session.id, record);
      // Native event cursors restart with the host. Check the catalog time too.
      if (cached?.lastSeq == session.lastSeq &&
          record?['catalogUpdatedAt'] == session.updatedAt) {
        continue;
      }
      try {
        await _snapshot(
          session.id,
          limit: max(80, cached?.messages.length ?? 0).clamp(80, 2000),
          catalogUpdatedAt: session.updatedAt,
        );
      } on NodeException catch (error) {
        if (error.status != 404 && error.status != 501) return;
      }
    }
  }

  void _saveSnapshot(
    SessionSnapshot snapshot,
    Json data,
    int? catalogUpdatedAt,
  ) {
    final store = _recent;
    if (store == null) return;
    store._save(() async {
      final path = _snapshotPath(snapshot.sessionId);
      final previous = await store._read(path);
      final oldMessages = previous?['messages'];
      final count = snapshot.messages.length;
      final sameTail =
          oldMessages is List &&
          count > 0 &&
          oldMessages.length >= count &&
          jsonEncode(oldMessages.sublist(oldMessages.length - count)) ==
              jsonEncode(snapshot.messages);
      final record = {...data};
      if (sameTail && oldMessages.length > count) {
        record['messages'] = oldMessages;
        record['hasMore'] =
            previous?['hasMore'] ?? previous?['has_more'] ?? false;
      }
      final previousUpdate =
          (sameTail && previous?['lastSeq'] == snapshot.lastSeq)
          ? (previous?['catalogUpdatedAt'])
          : null;
      if (catalogUpdatedAt != null || previousUpdate is int) {
        record['catalogUpdatedAt'] = catalogUpdatedAt ?? previousUpdate;
      }
      if (previous != null && jsonEncode(previous) == jsonEncode(record)) {
        return;
      }
      await store._write(path, record);
      await store._trimSnapshots(recentNode);
    });
  }
}
