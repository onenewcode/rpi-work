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

class ReclaimedQueueImage {
  const ReclaimedQueueImage._(this.mediaType, this.data);

  final String mediaType;
  final String data;

  factory ReclaimedQueueImage._fromJson(Json image) => ReclaimedQueueImage._(
    _string(image['mediaType']),
    _string(image['data']),
  );
}

class ReclaimedQueueMessage {
  const ReclaimedQueueMessage._(this.text, this.images);

  final String text;
  final List<ReclaimedQueueImage> images;

  factory ReclaimedQueueMessage._fromJson(Json message) =>
      ReclaimedQueueMessage._(
        _string(message['text']),
        _array(message['images'] ?? const [], (value) {
          return ReclaimedQueueImage._fromJson(_object(value));
        }),
      );
}

/// Messages explicitly handed back by the node in this stop acknowledgement.
/// A pending resume or a changed queue snapshot supplies no draft content.
class QueueStopRecovery {
  QueueStopRecovery._(Iterable<ReclaimedQueueMessage> messages)
    : messages = List.unmodifiable(messages);

  factory QueueStopRecovery._fromAbort(Json data) => QueueStopRecovery._([
    for (final queue in ['steer', 'followUp'])
      ..._array(data[queue] ?? const [], (value) {
        return ReclaimedQueueMessage._fromJson(_object(value));
      }),
  ]);

  final List<ReclaimedQueueMessage> messages;

  String prependTo(String draft) => [
    for (final message in messages)
      if (message.text.isNotEmpty) message.text,
    if (draft.isNotEmpty) draft,
  ].join('\n\n');
}

extension WorkNodeQueueCommands on WorkNode {
  /// Use in place of [WorkNode.abort] to receive the reclaimed messages once.
  /// This acknowledges the stop request. Run settlement still arrives separately.
  Future<QueueStopRecovery> abortWithQueueRecovery(String id) => _queueCommand(
    id,
    'abort',
    const {},
    mutation: true,
    allowMissingData: true,
    decode: (data) {
      if (data['accepted'] == false || data['aborted'] == false) {
        throw const NodeException('节点拒绝了停止操作。');
      }
      return QueueStopRecovery._fromAbort(data);
    },
  );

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
    bool allowMissingData = false,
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
      final data = reply['data'];
      return decode(
        data == null && allowMissingData ? const {} : _object(data),
      );
    },
  );
}
