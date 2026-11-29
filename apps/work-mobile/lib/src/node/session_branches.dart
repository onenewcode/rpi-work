part of 'work_node.dart';

extension WorkNodeSessionBranches on WorkNode {
  Future<String> forkSession(
    String sessionId, {
    required String entryId,
    required String title,
  }) async {
    if (!_validHistoryId(entryId)) {
      throw const NodeException('Invalid historical entry ID.');
    }
    return _createBranch(sessionId, title, entryId: entryId);
  }

  Future<String> cloneSession(String sessionId, {required String title}) =>
      _createBranch(sessionId, title);

  Future<String> _createBranch(
    String sessionId,
    String title, {
    String? entryId,
  }) async {
    final action = entryId == null ? 'clone' : 'fork';
    if (!_validBranchSessionId(sessionId)) {
      throw const NodeException('Invalid session ID.');
    }
    final name = title.trim();
    if (name.isEmpty ||
        name.runes.length > 120 ||
        _controlPattern.hasMatch(name)) {
      throw const NodeException('请输入 1 至 120 个字符的会话名称，且不要包含控制字符。');
    }
    try {
      return await _request(
        'POST',
        _session(sessionId, action),
        mutation: true,
        body: {'title': name, 'entryId': ?entryId},
        decode: (value) {
          final receipt = _object(value);
          final id = _string(receipt['sessionId']);
          if (!_validBranchSessionId(id) ||
              id == sessionId ||
              receipt['sourceSessionId'] != sessionId ||
              receipt['entryId'] != entryId ||
              receipt['title'] != name) {
            throw const FormatException();
          }
          return id;
        },
      );
    } on NodeException catch (error) {
      // The node can revoke a lease after the mutation commits, withholding
      // the receipt. Redirects also provide no authoritative receipt.
      final status = error.status;
      if (error.authorizationLost ||
          (status != null && status >= 300 && status < 400)) {
        throw NodeException(
          error.message,
          status: status,
          outcomeUnknown: true,
        );
      }
      rethrow;
    }
  }
}

bool _validBranchSessionId(String id) =>
    _validRealtimeId(id) && id != '.' && id != '..' && !id.contains('/');
