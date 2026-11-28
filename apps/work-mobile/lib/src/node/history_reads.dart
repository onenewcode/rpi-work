part of 'work_node.dart';

class QuestionSummary {
  const QuestionSummary._(this.entryId, this.preview, this.hasImages);

  final String entryId;
  final String preview;
  final bool hasImages;
}

class QuestionSummaryPage {
  const QuestionSummaryPage._(this.questions, this.leafId, this.nextBeforeId);

  // Native pages are in transcript order, oldest first.
  final List<QuestionSummary> questions;
  final String? leafId;
  final String? nextBeforeId;
}

class HistoricalMessagePage {
  const HistoricalMessagePage._(
    this.messages,
    this.nextBeforeId,
    this.nextAfterId,
  );

  final List<Json> messages;
  final String? nextBeforeId;
  final String? nextAfterId;
}

extension WorkNodeHistoryReads on WorkNode {
  Future<QuestionSummaryPage> questionSummaries(
    String sessionId, {
    String? beforeId,
    String? leafId,
  }) {
    const limit = 10;
    _checkHistoryCursors([beforeId, leafId]);
    if (beforeId != null && leafId == null) {
      throw const NodeException('Question paging requires a leaf ID.');
    }
    return _request(
      'GET',
      _session(sessionId, 'message-summaries'),
      query: {
        'limit': '$limit',
        'role': 'user',
        'beforeId': ?beforeId,
        'leafId': ?leafId,
      },
      decode: (value) {
        final data = _object(value);
        if (data['filtered'] != true || data['role'] != 'user') {
          throw const FormatException();
        }
        final questions = _array(data['messages'], (value) {
          final message = _object(value);
          final preview = _string(message['preview']);
          if (message['role'] != 'user' ||
              preview.runes.length > 140 ||
              message['timestamp'] is! int) {
            throw const FormatException();
          }
          return QuestionSummary._(
            _string(message['entryId']),
            preview,
            _boolean(message['hasImages']),
          );
        });
        final ids = questions.map((message) => message.entryId).toList();
        final leaf = _checkHistoryPage(data, ids, limit, leafId);
        if (ids.contains(beforeId)) throw const FormatException();
        return QuestionSummaryPage._(
          questions,
          leaf,
          _historyNext(data, 'hasMore', 'nextBeforeId', ids.firstOrNull),
        );
      },
    );
  }

  Future<HistoricalMessagePage> historicalMessages(
    String sessionId, {
    required String leafId,
    String? anchorId,
    String? beforeId,
    String? afterId,
  }) {
    const limit = 48;
    final positions = [anchorId, beforeId, afterId];
    _checkHistoryCursors([leafId, ...positions]);
    if (positions.nonNulls.length != 1) {
      throw const NodeException('Historical reads require one entry cursor.');
    }
    return _request(
      'GET',
      _session(sessionId, 'message-window'),
      query: {
        'limit': '$limit',
        'leafId': leafId,
        'anchorId': ?anchorId,
        'beforeId': ?beforeId,
        'afterId': ?afterId,
      },
      decode: (value) {
        final data = _object(value);
        final messages = _array(data['messages'], _object);
        final ids = messages
            .map((message) => _string(message['entryId']))
            .toList();
        _checkHistoryPage(data, ids, limit, leafId);
        if ((anchorId != null && !ids.contains(anchorId)) ||
            ids.contains(beforeId) ||
            ids.contains(afterId)) {
          throw const FormatException();
        }
        return HistoricalMessagePage._(
          messages,
          _historyNext(data, 'hasMoreBefore', 'nextBeforeId', ids.firstOrNull),
          _historyNext(data, 'hasMoreAfter', 'nextAfterId', ids.lastOrNull),
        );
      },
    );
  }
}

final _historyControl = RegExp(r'[\x00-\x1f\x7f-\x9f]');

bool _validHistoryId(String id) =>
    id.trim().isNotEmpty &&
    utf8.encode(id).length <= 512 &&
    !_historyControl.hasMatch(id);

void _checkHistoryCursors(List<String?> cursors) {
  if (cursors.nonNulls.any((id) => !_validHistoryId(id))) {
    throw const NodeException('Invalid historical entry cursor.');
  }
}

String? _checkHistoryPage(
  Json data,
  List<String> ids,
  int limit,
  String? pinnedLeaf,
) {
  final leaf = _optionalString(data['leafId']);
  if (ids.length > limit ||
      ids.toSet().length != ids.length ||
      ids.any((id) => !_validHistoryId(id)) ||
      data['firstId'] != ids.firstOrNull ||
      data['lastId'] != ids.lastOrNull ||
      (leaf != null && !_validHistoryId(leaf)) ||
      (ids.isNotEmpty && leaf == null) ||
      (pinnedLeaf != null && leaf != pinnedLeaf)) {
    throw const FormatException();
  }
  return leaf;
}

String? _historyNext(Json data, String flag, String field, String? edge) {
  final hasMore = _boolean(data[flag]);
  if ((hasMore && edge == null) || data[field] != (hasMore ? edge : null)) {
    throw const FormatException();
  }
  return hasMore ? edge : null;
}
