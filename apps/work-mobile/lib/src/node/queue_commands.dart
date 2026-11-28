part of 'work_node.dart';

class QueuedMessage {
  const QueuedMessage._(
    this.entryId,
    this.queue,
    this.text,
    this.status,
    this._message,
  );

  final String entryId;
  final String queue;
  final String text;
  final String? status;
  final Object? _message;

  bool get isPending => switch (status?.toLowerCase()) {
    null || 'queued' || 'pending' => true,
    _ => false,
  };

  bool get canEdit =>
      text.trim().isNotEmpty && (_message == null || _textOnly(_message));

  static bool _textOnly(Object? value) => switch (value) {
    String() => true,
    List<Object?>() => value.every(_textOnly),
    Json() when value.containsKey('content') => _textOnly(value['content']),
    Json() => value['type'] == 'text',
    _ => false,
  };
}

enum QueueCancellation { cancelled, alreadyCleared, alreadyConsumed }

extension WorkNodeQueueCommands on WorkNode {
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

  Future<bool> resumePending(String id) => _queueCommand(
    id,
    'resume_pending',
    const {},
    mutation: true,
    decode: (data) => switch ((data['accepted'], data['resumed'])) {
      (true, null) => true,
      (null || false, false) => false,
      (false, null) => throw const NodeException('节点拒绝恢复会话。'),
      _ => throw const FormatException(),
    },
  );

  Future<QueueCancellation> cancelQueued(String id, String entryId) =>
      _queueCommand(
        id,
        'cancel_queued',
        {'entryId': entryId},
        mutation: true,
        decode: (data) {
          if (data['entryId'] != entryId) throw const FormatException();
          return switch (data['outcome']) {
            'cancelled' || 'canceled' => QueueCancellation.cancelled,
            'alreadycleared' => QueueCancellation.alreadyCleared,
            'alreadyconsumed' => QueueCancellation.alreadyConsumed,
            _ => throw const FormatException(),
          };
        },
      );

  Future<T> _queueCommand<T>(
    String id,
    String command,
    Json fields, {
    required bool mutation,
    required T Function(Json) decode,
  }) => _request(
    'POST',
    _session(id, 'commands'),
    mutation: mutation,
    body: {'type': command, ...fields},
    decode: (value) {
      final reply = _object(value);
      if (reply['type'] != 'response' || reply['command'] != command) {
        throw const FormatException();
      }
      if (!_boolean(reply['success'])) {
        throw const NodeException('节点拒绝了队列操作。');
      }
      return decode(_object(reply['data']));
    },
  );
}
