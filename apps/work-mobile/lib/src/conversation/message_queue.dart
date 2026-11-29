import 'dart:async';

import 'package:flutter/foundation.dart';
// Match the framework Material widgets used by the app.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../node/work_node.dart';

Future<void> showMessageQueue(
  BuildContext context, {
  required WorkNode node,
  required String sessionId,
  required Set<String> commands,
  required bool Function() canMutate,
  bool Function()? isRunning,
  Future<void> Function(String)? sendWhenIdle,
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
  String? _readError;
  String? _notice;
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
        });
      } on NodeException catch (error) {
        if (!mounted) return;
        setState(() => _readError = _errorMessage(error));
        _handleAuthorization(error);
      }
    } while (_refreshRequested && _canRead);
    if (mounted) setState(() => _reading = false);
  }

  String _errorMessage(NodeException error) =>
      error.authorizationLost ? '节点授权已结束。' : error.message;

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
    required String uncertainMessage,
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

  Future<bool> _confirm(String title, String message, String label) async =>
      await showDialog<bool>(
        context: context,
        builder: (context) => AlertDialog(
          title: Text(title),
          content: Text(message),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(context, false),
              child: const Text('返回'),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(context, true),
              child: Text(label),
            ),
          ],
        ),
      ) ==
      true;

  Future<void> _cancel(QueuedMessage item, {required bool edit}) async {
    final confirmed = await _confirm(
      edit ? '撤回并编辑消息？' : '移除排队消息？',
      edit ? '撤回成功后可编辑消息，再选择重新排队或带回输入框。' : '这条消息将从待处理队列中移除。',
      edit ? '撤回并编辑' : '移除',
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
      uncertainMessage: '撤回结果未知。请核对刷新后的队列与会话记录。',
      onUncertain: () => _uncertainEntries.add(item.entryId),
    );
  }

  String _cancellationNotice(QueueCancellation outcome) => switch (outcome) {
    QueueCancellation.cancelled => '已移除排队消息。',
    QueueCancellation.alreadyCleared => '这条消息已被清除。',
    QueueCancellation.alreadyConsumed => '节点已领取这条消息。',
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
          setState(() => _notice = '会话状态已变化，消息已撤回并保留在编辑区。');
          return;
        }

        if (running) {
          final accepted = await widget.node.enqueueMessage(
            widget.sessionId,
            item.text,
            deliverAs: 'steer',
          );
          if (!accepted) {
            throw const NodeException('节点拒绝了立即发送。');
          }
        } else {
          await widget.sendWhenIdle!(item.text);
        }
        if (!mounted) return;
        setState(() {
          _finishEditing();
          _notice = running ? '已加入当前运行的引导队列。' : '节点已接受发送。';
        });
      },
      uncertainMessage: '立即发送结果未知。消息副本已保留，请核对队列与会话记录。',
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

  Future<void> _requeue(QueuedMessage item) async {
    if (!_canRequeue(item)) return;
    final text = _editor.text;
    await _write(
      () async {
        final accepted = await widget.node.enqueueMessage(
          widget.sessionId,
          text,
          deliverAs: _delivery(item)!,
        );
        if (!mounted) return;
        setState(() {
          _notice = accepted ? '已重新排队。' : '节点拒绝重新排队，编辑内容已保留。';
          if (accepted) _finishEditing();
        });
      },
      uncertainMessage: '重新排队结果未知。编辑内容已保留，请核对队列与会话记录后再发送。',
      onUncertain: () => _replacementUnconfirmed = true,
    );
  }

  Future<void> _restore() async {
    if (_writing || _editor.text.trim().isEmpty) return;
    if (_replacementUnconfirmed &&
        !await _confirm('带回结果未知的消息？', '请先核对队列和会话记录，避免重复发送。', '已核对，带回')) {
      return;
    }
    if (!mounted || _writing || _editing == null) return;
    if (widget.restoreDraft(_editor.text)) {
      _finishEditing();
      if (!_closeAfterAuthorizationLoss()) Navigator.of(context).pop();
    } else {
      setState(() => _notice = '无法带回输入框。您可以在此编辑或复制消息，现有草稿已保留。');
    }
  }

  void _finishEditing() {
    _editing = null;
    _editor.clear();
    _replacementUnconfirmed = false;
  }

  Future<void> _discard() async {
    final confirmed = await _confirm('放弃这条消息？', '编辑内容将被丢弃。', '放弃');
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
        _replacementUnconfirmed ? '保留的消息副本' : '编辑已撤回的消息',
        style: Theme.of(context).textTheme.titleMedium,
      ),
      const SizedBox(height: 8),
      TextField(
        controller: _editor,
        readOnly: _writing,
        minLines: 3,
        maxLines: 8,
        onChanged: (_) => setState(() {}),
        decoration: const InputDecoration(labelText: '消息'),
      ),
      const SizedBox(height: 8),
      Wrap(
        spacing: 8,
        children: [
          if (widget.commands.contains('queue_message'))
            FilledButton(
              onPressed: _canRequeue(item) ? () => _requeue(item) : null,
              child: const Text('重新排队'),
            ),
          OutlinedButton(
            onPressed: _writing || _editor.text.trim().isEmpty
                ? null
                : _restore,
            child: const Text('带回输入框'),
          ),
          TextButton(
            onPressed: _writing || _editor.text.isEmpty
                ? null
                : () => Clipboard.setData(ClipboardData(text: _editor.text)),
            child: const Text('复制'),
          ),
          TextButton(
            onPressed: _writing ? null : _discard,
            child: const Text('放弃'),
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
          SelectableText(item.text.isEmpty ? '消息没有文本预览' : item.text),
          Text(switch (item.status?.toLowerCase()) {
            null || 'queued' || 'pending' => '待处理',
            'claimed' ||
            'reserved' ||
            'running' ||
            'in_progress' ||
            'in-progress' => '已领取',
            _ => item.status!,
          }),
          if (item.isPending && _uncertainEntries.contains(item.entryId))
            const Text('撤回结果未知，请核对队列与会话记录。'),
          if (item.isPending &&
              widget.canMutate() &&
              widget.commands.contains('cancel_queued'))
            Wrap(
              spacing: 8,
              children: [
                if (_supportsSendNow && item.canEdit)
                  TextButton(
                    onPressed: _canSendNow(item) ? () => _sendNow(item) : null,
                    child: const Text('立即发送'),
                  ),
                if (item.canEdit)
                  TextButton(
                    onPressed: _canCancel(item)
                        ? () => _cancel(item, edit: true)
                        : null,
                    child: const Text('编辑'),
                  ),
                TextButton(
                  onPressed: _canCancel(item)
                      ? () => _cancel(item, edit: false)
                      : null,
                  child: const Text('移除'),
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
          title: const Text('消息队列'),
          actions: [
            IconButton(
              tooltip: '刷新队列',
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
                Semantics(liveRegion: true, child: Text(notice)),
              if (editing != null) _buildEditor(editing),
              if (_readError case final error?)
                Semantics(liveRegion: true, child: Text(error)),
              if (!widget.commands.contains('get_queue'))
                const Text('当前会话不支持读取队列。'),
              if (items != null && items.isEmpty && _readError == null)
                const Text('队列没有待处理消息。'),
              if (items != null)
                for (final item in items) _buildItem(item),
            ],
          ),
        ),
      ),
    );
  }
}
