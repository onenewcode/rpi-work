import 'dart:async';

import 'package:flutter/foundation.dart';
// Match the framework Material widgets used by the app.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../node/work_node.dart';
import '../work_controls.dart' show workNodeErrorTranslation;
import '../work_language.dart';

typedef _QueueText = (String, String);

class QueuedSendUnavailable extends NodeException {
  const QueuedSendUnavailable() : super('会话当前无法开始新一轮。');
}

Future<void> showMessageQueue(
  BuildContext context, {
  required WorkNode node,
  required String sessionId,
  required Set<String> commands,
  required bool Function() canMutate,
  bool Function()? isRunning,
  Future<void> Function(String)? sendWhenIdle,
  Future<bool> Function(String, String)? enqueue,
  VoidCallback? authorizationLost,
  required bool Function(String) restoreDraft,
  ValueListenable<int>? updates,
}) => Navigator.of(context).push<void>(
  MaterialPageRoute<void>(
    fullscreenDialog: true,
    builder: (_) => _MessageQueue(
      node: node,
      sessionId: sessionId,
      commands: commands,
      canMutate: canMutate,
      isRunning: isRunning,
      sendWhenIdle: sendWhenIdle,
      enqueue: enqueue,
      authorizationLost: authorizationLost,
      restoreDraft: restoreDraft,
      updates: updates,
    ),
  ),
);

class _MessageQueue extends StatefulWidget {
  const _MessageQueue({
    required this.node,
    required this.sessionId,
    required this.commands,
    required this.canMutate,
    required this.isRunning,
    required this.sendWhenIdle,
    required this.enqueue,
    required this.authorizationLost,
    required this.restoreDraft,
    required this.updates,
  });

  final WorkNode node;
  final String sessionId;
  final Set<String> commands;
  final bool Function() canMutate;
  final bool Function()? isRunning;
  // The conversation checks idle admission and throws NodeException on failure.
  final Future<void> Function(String)? sendWhenIdle;
  final Future<bool> Function(String, String)? enqueue;
  final VoidCallback? authorizationLost;
  final bool Function(String) restoreDraft;
  final ValueListenable<int>? updates;

  @override
  State<_MessageQueue> createState() => _MessageQueueState();
}

class _MessageQueueState extends State<_MessageQueue> {
  static final _uncertainCancellations = Expando<Map<String, Set<String>>>();

  final _editor = TextEditingController();
  late final Set<String> _uncertainEntries =
      (_uncertainCancellations[widget.node] ??= {}).putIfAbsent(
        widget.sessionId,
        () => {},
      );
  List<QueuedMessage>? _items;
  QueuedMessage? _editing;
  _QueueText? _readError;
  _QueueText? _notice;
  bool _reading = false;
  bool _refreshRequested = false;
  bool _writing = false;
  bool _authorizationExpired = false;
  bool _replacementUnconfirmed = false;

  bool get _canRead =>
      !_authorizationExpired && widget.commands.contains('get_queue');

  bool _canWrite(String command) =>
      widget.canMutate() &&
      widget.commands.contains(command) &&
      !_authorizationExpired &&
      !_writing;

  bool _canCancel(QueuedMessage item) =>
      _canWrite('cancel_queued') &&
      !_reading &&
      _readError == null &&
      _editing == null &&
      item.isPending &&
      !_uncertainEntries.contains(item.entryId) &&
      (_items?.contains(item) ?? false);

  bool get _supportsSendNow =>
      widget.isRunning != null &&
      (widget.commands.contains('queue_message') ||
          (widget.commands.contains('prompt') && widget.sendWhenIdle != null));

  bool _canDeliverNow(bool running) => running
      ? widget.commands.contains('queue_message')
      : widget.commands.contains('prompt') && widget.sendWhenIdle != null;

  bool _canSendNow(QueuedMessage item) =>
      _supportsSendNow &&
      item.canEdit &&
      _canCancel(item) &&
      _canDeliverNow(widget.isRunning!());

  @override
  void initState() {
    super.initState();
    widget.updates?.addListener(_requestRefresh);
    _requestRefresh();
  }

  @override
  void dispose() {
    widget.updates?.removeListener(_requestRefresh);
    _editor.dispose();
    super.dispose();
  }

  void _requestRefresh() {
    if (!_canRead) return;
    _refreshRequested = true;
    if (!_reading && !_writing) unawaited(_refresh());
  }

  Future<void> _refresh() async {
    setState(() => _reading = true);
    do {
      _refreshRequested = false;
      try {
        final items = await widget.node.getQueue(widget.sessionId);
        if (!mounted) return;
        setState(() {
          _items = items;
          _readError = null;
          if (_uncertainEntries.isNotEmpty) {
            final stillPending = items.any(
              (item) =>
                  item.isPending && _uncertainEntries.contains(item.entryId),
            );
            _uncertainEntries.clear();
            _notice = stillPending
                ? (
                    '刷新后仍在队列中。',
                    'The message is still in the queue after refreshing.',
                  )
                : (
                    '刷新后已离开待处理队列。',
                    'The message is no longer in the pending queue after refreshing.',
                  );
          }
        });
      } on NodeException catch (error) {
        if (!mounted) return;
        setState(() => _readError = _errorMessage(error));
        _handleAuthorization(error);
      }
    } while (_refreshRequested && _canRead);
    if (mounted) setState(() => _reading = false);
  }

  _QueueText _errorMessage(NodeException error) => switch (error) {
    _ when error.authorizationLost => (
      '节点授权已结束。',
      'Node authorization expired.',
    ),
    QueuedSendUnavailable() => (
      error.message,
      'This session cannot start a new turn right now.',
    ),
    _ => workNodeErrorTranslation(error),
  };

  void _handleAuthorization(NodeException error) {
    if (!error.authorizationLost || _authorizationExpired) return;
    setState(() => _authorizationExpired = true);
    if (_editing == null) _closeAfterAuthorizationLoss();
  }

  bool _closeAfterAuthorizationLoss() {
    final notify = widget.authorizationLost;
    if (!_authorizationExpired || notify == null) return false;
    final route = ModalRoute.of(context);
    if (route != null && route.isActive) {
      route.navigator?.removeRoute(route);
    }
    notify();
    return true;
  }

  Future<void> _write(
    Future<void> Function() action, {
    required _QueueText uncertainMessage,
    VoidCallback? onUncertain,
  }) async {
    setState(() {
      _writing = true;
      _notice = null;
    });
    try {
      await action();
    } on NodeException catch (error) {
      if (!mounted) return;
      setState(() {
        if (error.outcomeUnknown) onUncertain?.call();
        _notice = error.outcomeUnknown
            ? uncertainMessage
            : _errorMessage(error);
      });
      _handleAuthorization(error);
    } finally {
      if (mounted) {
        setState(() => _writing = false);
        _requestRefresh();
      }
    }
  }

  Future<bool> _confirm(
    _QueueText title,
    _QueueText message,
    _QueueText label,
  ) async =>
      await showDialog<bool>(
        context: context,
        builder: (context) => AlertDialog(
          title: Text(context.tr(title.$1, title.$2)),
          content: Text(context.tr(message.$1, message.$2)),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(context, false),
              child: Text(context.tr('返回', 'Back')),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(context, true),
              child: Text(context.tr(label.$1, label.$2)),
            ),
          ],
        ),
      ) ==
      true;

  Future<void> _cancel(QueuedMessage item, {required bool edit}) async {
    final confirmed = await _confirm(
      edit
          ? ('撤回并编辑消息？', 'Recall and edit this message?')
          : ('移除排队消息？', 'Remove this queued message?'),
      edit
          ? (
              '撤回成功后可编辑消息，再选择重新排队或带回输入框。',
              'After recalling the message, you can edit it and requeue it or return it to the composer.',
            )
          : (
              '这条消息将从待处理队列中移除。',
              'This message will be removed from the pending queue.',
            ),
      edit ? ('撤回并编辑', 'Recall and edit') : ('移除', 'Remove'),
    );
    if (!confirmed || !mounted || !_canCancel(item)) return;
    await _write(
      () async {
        final outcome = await widget.node.cancelQueued(
          widget.sessionId,
          item.entryId,
        );
        if (!mounted) return;
        setState(() {
          if (outcome == QueueCancellation.cancelled && edit) {
            _beginEditing(item);
          } else {
            _notice = _cancellationNotice(outcome);
          }
        });
      },
      uncertainMessage: ('正在确认撤回结果…', 'Checking the recall outcome…'),
      onUncertain: () => _uncertainEntries.add(item.entryId),
    );
  }

  _QueueText _cancellationNotice(QueueCancellation outcome) =>
      switch (outcome) {
        QueueCancellation.cancelled => ('已移除排队消息。', 'Queued message removed.'),
        QueueCancellation.alreadyCleared => (
          '这条消息已被清除。',
          'This message was already cleared.',
        ),
        QueueCancellation.alreadyConsumed => (
          '节点已领取这条消息。',
          'The node has already claimed this message.',
        ),
      };

  void _beginEditing(QueuedMessage item) {
    _editor.text = item.text;
    _editing = item;
    _replacementUnconfirmed = false;
  }

  Future<void> _sendNow(QueuedMessage item) async {
    if (!_canSendNow(item)) return;
    var cancelled = false;
    await _write(
      () async {
        final outcome = await widget.node.cancelQueued(
          widget.sessionId,
          item.entryId,
        );
        if (!mounted) return;
        if (outcome != QueueCancellation.cancelled) {
          setState(() => _notice = _cancellationNotice(outcome));
          return;
        }

        cancelled = true;
        setState(() => _beginEditing(item));
        final running = widget.isRunning!();
        if (!widget.canMutate() || !_canDeliverNow(running)) {
          setState(
            () => _notice = (
              '会话状态已变化，消息已撤回并保留在编辑区。',
              'The session state changed. The recalled message is still in the editor.',
            ),
          );
          return;
        }

        if (running) {
          final accepted = await _enqueue(item.text, 'steer');
          if (!accepted) {
            if (mounted) {
              setState(
                () => _notice = (
                  '节点拒绝了立即发送。',
                  'The node declined to send the message now.',
                ),
              );
            }
            return;
          }
        } else {
          await widget.sendWhenIdle!(item.text);
        }
        if (!mounted) return;
        setState(() {
          _finishEditing();
          _notice = running
              ? (
                  '已加入当前运行的引导队列。',
                  'Added to the steering queue for the current run.',
                )
              : ('节点已接受发送。', 'The node accepted the message.');
        });
      },
      uncertainMessage: (
        '立即发送结果未确认，消息副本已保留。',
        'The send outcome could not be confirmed. A copy was kept.',
      ),
      onUncertain: () {
        if (!cancelled) {
          _uncertainEntries.add(item.entryId);
          _beginEditing(item);
        }
        _replacementUnconfirmed = true;
      },
    );
  }

  bool _canRequeue(QueuedMessage item) =>
      _canWrite('queue_message') &&
      !_replacementUnconfirmed &&
      _delivery(item) != null &&
      _editor.text.trim().isNotEmpty;

  String? _delivery(QueuedMessage item) => switch (item.queue) {
    'followUp' || 'steer' || 'nextTurn' => item.queue,
    'nextRun' => 'nextTurn',
    _ => null,
  };

  Future<bool> _enqueue(String text, String delivery) =>
      widget.enqueue?.call(text, delivery) ??
      widget.node.enqueueMessage(widget.sessionId, text, deliverAs: delivery);

  Future<void> _requeue(QueuedMessage item) async {
    if (!_canRequeue(item)) return;
    final text = _editor.text;
    await _write(
      () async {
        final accepted = await _enqueue(text, _delivery(item)!);
        if (!mounted) return;
        setState(() {
          _notice = accepted
              ? ('已重新排队。', 'Message requeued.')
              : (
                  '节点拒绝重新排队，编辑内容已保留。',
                  'The node declined to requeue the message. Your edits were kept.',
                );
          if (accepted) _finishEditing();
        });
      },
      uncertainMessage: (
        '重新排队结果未确认，编辑内容已保留。',
        'The requeue outcome could not be confirmed. Your edits were kept.',
      ),
      onUncertain: () => _replacementUnconfirmed = true,
    );
  }

  Future<void> _restore() async {
    if (_writing || _editor.text.trim().isEmpty) return;
    if (!mounted || _writing || _editing == null) return;
    if (widget.restoreDraft(_editor.text)) {
      _finishEditing();
      if (!_closeAfterAuthorizationLoss()) Navigator.of(context).pop();
    } else {
      setState(
        () => _notice = (
          '无法带回输入框。您可以在此编辑或复制消息，现有草稿已保留。',
          'Could not restore the message to the composer. You can edit or copy it here. Your existing draft was kept.',
        ),
      );
    }
  }

  void _finishEditing() {
    _editing = null;
    _editor.clear();
    _replacementUnconfirmed = false;
  }

  Future<void> _discard() async {
    final confirmed = await _confirm(
      ('放弃这条消息？', 'Discard this message?'),
      ('编辑内容将被丢弃。', 'Your edits will be discarded.'),
      ('放弃', 'Discard'),
    );
    if (confirmed && mounted && !_writing) {
      setState(() {
        _finishEditing();
        _notice = null;
      });
      _closeAfterAuthorizationLoss();
    }
  }

  Widget _buildEditor(QueuedMessage item) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(
        _replacementUnconfirmed
            ? context.tr('保留的消息副本', 'Saved copy of the message')
            : context.tr('编辑已撤回的消息', 'Edit recalled message'),
        style: Theme.of(context).textTheme.titleMedium,
      ),
      const SizedBox(height: 8),
      TextField(
        controller: _editor,
        readOnly: _writing,
        minLines: 3,
        maxLines: 8,
        onChanged: (_) => setState(() {}),
        decoration: InputDecoration(labelText: context.tr('消息', 'Message')),
      ),
      const SizedBox(height: 8),
      Wrap(
        spacing: 8,
        children: [
          if (widget.commands.contains('queue_message'))
            FilledButton(
              onPressed: _canRequeue(item) ? () => _requeue(item) : null,
              child: Text(context.tr('重新排队', 'Requeue')),
            ),
          OutlinedButton(
            onPressed: _writing || _editor.text.trim().isEmpty
                ? null
                : _restore,
            child: Text(context.tr('带回输入框', 'Restore to composer')),
          ),
          TextButton(
            onPressed: _writing || _editor.text.isEmpty
                ? null
                : () => Clipboard.setData(ClipboardData(text: _editor.text)),
            child: Text(context.tr('复制', 'Copy')),
          ),
          TextButton(
            onPressed: _writing ? null : _discard,
            child: Text(context.tr('放弃', 'Discard')),
          ),
        ],
      ),
    ],
  );

  Widget _buildItem(QueuedMessage item) => Card(
    key: ValueKey(item.entryId),
    child: Padding(
      padding: const EdgeInsets.all(12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SelectableText(
            item.text.isEmpty
                ? context.tr('消息没有文本预览', 'No text preview for this message')
                : item.text,
          ),
          Text(switch (item.status?.toLowerCase()) {
            null || 'queued' || 'pending' => context.tr('待处理', 'Pending'),
            'claimed' ||
            'reserved' ||
            'running' ||
            'in_progress' ||
            'in-progress' => context.tr('已领取', 'Claimed'),
            _ => item.status!,
          }),
          if (item.isPending && _uncertainEntries.contains(item.entryId))
            Text(context.tr('正在确认撤回结果…', 'Checking the recall outcome…')),
          if (item.isPending &&
              widget.canMutate() &&
              widget.commands.contains('cancel_queued'))
            Wrap(
              spacing: 8,
              children: [
                if (_supportsSendNow && item.canEdit)
                  TextButton(
                    onPressed: _canSendNow(item) ? () => _sendNow(item) : null,
                    child: Text(context.tr('立即发送', 'Send now')),
                  ),
                if (item.canEdit)
                  TextButton(
                    onPressed: _canCancel(item)
                        ? () => _cancel(item, edit: true)
                        : null,
                    child: Text(context.tr('编辑', 'Edit')),
                  ),
                TextButton(
                  onPressed: _canCancel(item)
                      ? () => _cancel(item, edit: false)
                      : null,
                  child: Text(context.tr('移除', 'Remove')),
                ),
              ],
            ),
        ],
      ),
    ),
  );

  @override
  Widget build(BuildContext context) {
    final editing = _editing;
    final items = _items;
    return PopScope(
      canPop: !_writing && editing == null,
      child: Scaffold(
        appBar: AppBar(
          title: Text(context.tr('消息队列', 'Message queue')),
          actions: [
            IconButton(
              tooltip: context.tr('刷新队列', 'Refresh queue'),
              onPressed: _canRead && !_reading && !_writing
                  ? _requestRefresh
                  : null,
              icon: const Icon(Icons.refresh),
            ),
          ],
        ),
        body: SafeArea(
          child: ListView(
            padding: const EdgeInsets.all(16),
            children: [
              if (_reading || _writing) const LinearProgressIndicator(),
              if (_notice case final notice?)
                Semantics(
                  liveRegion: true,
                  child: Text(context.tr(notice.$1, notice.$2)),
                ),
              if (editing != null) _buildEditor(editing),
              if (_readError case final error?)
                Semantics(
                  liveRegion: true,
                  child: Text(context.tr(error.$1, error.$2)),
                ),
              if (!widget.commands.contains('get_queue'))
                Text(
                  context.tr(
                    '当前会话不支持读取队列。',
                    'The queue is unavailable for this session.',
                  ),
                ),
              if (items != null && items.isEmpty && _readError == null)
                Text(
                  context.tr(
                    '队列没有待处理消息。',
                    'There are no pending messages in the queue.',
                  ),
                ),
              if (items != null)
                for (final item in items) _buildItem(item),
            ],
          ),
        ),
      ),
    );
  }
}
