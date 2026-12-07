import 'dart:async';

import 'package:flutter/foundation.dart';
// Match the framework Material widgets used by the app.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import '../node/work_node.dart';
import '../work_controls.dart' show workNodeErrorTranslation;
import '../work_language.dart';

enum PriorityMessageStage { waiting, sending, paused, recallUnconfirmed }

class PriorityMessage {
  PriorityMessage(this.text, {this.stage = PriorityMessageStage.waiting});

  final String text;
  PriorityMessageStage stage;
}

class MessageQueuePanel extends StatefulWidget {
  const MessageQueuePanel({
    super.key,
    required this.node,
    required this.sessionId,
    required this.commands,
    required this.canMutate,
    required this.restoreDraft,
    required this.priority,
    required this.prioritize,
    required this.removePriority,
    required this.keepCopy,
    required this.authorizationLost,
    required this.updates,
    required this.maxListHeight,
    this.prioritySending = false,
    this.pendingResume = false,
    this.resume,
  });

  final WorkNode node;
  final String sessionId;
  final Set<String> commands;
  final bool Function() canMutate;
  final void Function(String) restoreDraft;
  final List<PriorityMessage> priority;
  final void Function(PriorityMessage) prioritize;
  final void Function(PriorityMessage) removePriority;
  final void Function(PriorityMessage) keepCopy;
  final VoidCallback authorizationLost;
  final ValueListenable<int> updates;
  final double maxListHeight;
  final bool prioritySending;
  final bool pendingResume;
  final VoidCallback? resume;

  @override
  State<MessageQueuePanel> createState() => _MessageQueuePanelState();
}

enum _QueueAction { send, edit, remove }

class _MessageQueuePanelState extends State<MessageQueuePanel> {
  static final _uncertainCancellations = Expando<Map<String, Set<String>>>();

  late final Set<String> _uncertainEntries =
      (_uncertainCancellations[widget.node] ??= {}).putIfAbsent(
        widget.sessionId,
        () => {},
      );
  List<QueuedMessage> _items = const [];
  (String, String)? _readError;
  (String, String)? _notice;
  bool _collapsed = false;
  bool _reading = false;
  bool _refreshRequested = false;
  bool _writing = false;
  String? _sendingEntryId;

  bool get _canRead => widget.commands.contains('get_queue');

  bool get _canCancel =>
      _canRead &&
      widget.commands.contains('cancel_queued') &&
      widget.canMutate() &&
      !_reading &&
      !_writing &&
      _readError == null;

  @override
  void initState() {
    super.initState();
    widget.updates.addListener(_requestRefresh);
    _requestRefresh();
  }

  @override
  void didUpdateWidget(covariant MessageQueuePanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_canRead && !oldWidget.commands.contains('get_queue')) {
      _requestRefresh();
    }
  }

  @override
  void dispose() {
    widget.updates.removeListener(_requestRefresh);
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
          _items = items.where((item) => item.isPending).toList();
          _readError = null;
          if (_uncertainEntries.isNotEmpty) {
            final stillPending = _items.any(
              (item) => _uncertainEntries.contains(item.entryId),
            );
            _uncertainEntries.clear();
            _notice = stillPending
                ? (
                    '刷新后仍在队列中。',
                    'The message is still in the queue after refreshing.',
                  )
                : (
                    '消息已离开队列，请到会话中核对。',
                    'The message left the queue. Check the conversation.',
                  );
          }
        });
      } on NodeException catch (error) {
        if (!mounted) return;
        setState(() => _readError = workNodeErrorTranslation(error));
        if (error.authorizationLost) {
          _refreshRequested = false;
          widget.authorizationLost();
        }
      }
    } while (_refreshRequested && _canRead);
    if (mounted) setState(() => _reading = false);
  }

  Future<void> _actOnNodeItem(QueuedMessage item, _QueueAction action) async {
    if (!_canCancel || !_items.contains(item)) return;
    final restore = widget.restoreDraft;
    final prioritize = widget.prioritize;
    final keepCopy = widget.keepCopy;
    setState(() {
      _writing = true;
      if (action == _QueueAction.send) _sendingEntryId = item.entryId;
      _notice = null;
    });
    try {
      final outcome = await widget.node.cancelQueued(
        widget.sessionId,
        item.entryId,
      );
      if (outcome == QueueCancellation.cancelled) {
        // Complete the transfer even if the user opened another session while
        // the cancellation was in flight. The callbacks own the session draft.
        switch (action) {
          case _QueueAction.send:
            prioritize(PriorityMessage(item.text));
          case _QueueAction.edit:
            restore(item.text);
          case _QueueAction.remove:
            break;
        }
      }
      if (!mounted) return;
      setState(() {
        _items.remove(item);
        _notice = switch (outcome) {
          QueueCancellation.alreadyCleared => (
            '这条消息已被清除。',
            'This message was already cleared.',
          ),
          QueueCancellation.alreadyConsumed => (
            '节点已领取这条消息。',
            'The node has already claimed this message.',
          ),
          QueueCancellation.cancelled => null,
        };
      });
    } on NodeException catch (error) {
      if (error.outcomeUnknown) {
        _uncertainEntries.add(item.entryId);
        if (action != _QueueAction.remove) {
          keepCopy(
            PriorityMessage(
              item.text,
              stage: PriorityMessageStage.recallUnconfirmed,
            ),
          );
        }
      }
      if (!mounted) return;
      setState(() {
        _notice = error.outcomeUnknown
            ? ('正在核对撤回结果…', 'Checking the recall outcome…')
            : workNodeErrorTranslation(error);
      });
      if (error.authorizationLost) widget.authorizationLost();
    } finally {
      if (mounted) {
        setState(() {
          _writing = false;
          _sendingEntryId = null;
        });
        _requestRefresh();
      }
    }
  }

  Widget _button(
    String zh,
    String en,
    IconData icon,
    VoidCallback? press, {
    bool sending = false,
  }) => IconButton(
    visualDensity: VisualDensity.compact,
    tooltip: sending ? context.tr('正在发送', 'Sending') : context.tr(zh, en),
    icon: sending
        ? SizedBox.square(
            dimension: 17,
            child: CircularProgressIndicator(
              strokeWidth: 2,
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          )
        : Icon(icon, size: 17),
    onPressed: press,
  );

  String _preview(String text) {
    final line = text.trimLeft().split('\n').first.trimRight();
    return line.isEmpty ? context.tr('非文本消息', 'Non-text message') : line;
  }

  Widget _row(String text, List<Widget> actions, {String? status}) => Row(
    children: [
      Expanded(
        child: Text(
          status == null ? _preview(text) : '${_preview(text)} · $status',
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
        ),
      ),
      ...actions,
    ],
  );

  Widget _nodeRow(QueuedMessage item) {
    final available = _canCancel && !_uncertainEntries.contains(item.entryId);
    return _row(item.text, [
      if (item.canEdit && widget.commands.contains('prompt'))
        _button(
          '立即发送',
          'Send now',
          LucideIcons300.arrowUp,
          available ? () => _actOnNodeItem(item, _QueueAction.send) : null,
          sending: _sendingEntryId == item.entryId,
        ),
      if (item.canEdit)
        _button(
          '放回草稿',
          'Restore to composer',
          LucideIcons300.pencil,
          available ? () => _actOnNodeItem(item, _QueueAction.edit) : null,
        ),
      _button(
        '移除',
        'Remove',
        LucideIcons300.x,
        available ? () => _actOnNodeItem(item, _QueueAction.remove) : null,
      ),
    ]);
  }

  Widget _priorityRow(PriorityMessage item) {
    final available = item.stage != PriorityMessageStage.sending;
    // The priority stage also locks the row while delivery is being verified.
    final sending = !available && widget.prioritySending;
    return _row(
      item.text,
      [
        if (item.stage != PriorityMessageStage.recallUnconfirmed)
          _button(
            '立即发送',
            'Send now',
            LucideIcons300.arrowUp,
            available ? () => widget.prioritize(item) : null,
            sending: sending,
          ),
        _button(
          '放回草稿',
          'Restore to composer',
          LucideIcons300.pencil,
          available
              ? () {
                  widget.removePriority(item);
                  widget.restoreDraft(item.text);
                }
              : null,
        ),
        _button(
          '移除',
          'Remove',
          LucideIcons300.x,
          available ? () => widget.removePriority(item) : null,
        ),
      ],
      status: switch (item.stage) {
        PriorityMessageStage.waiting => context.tr('下一轮优先', 'Next turn'),
        PriorityMessageStage.sending =>
          sending
              ? context.tr('正在发送', 'Sending')
              : context.tr('等待节点确认', 'Waiting for node confirmation'),
        PriorityMessageStage.paused => context.tr('已暂停', 'Paused'),
        PriorityMessageStage.recallUnconfirmed => context.tr(
          '撤回未确认，已保留副本',
          'Recall unconfirmed, copy kept',
        ),
      },
    );
  }

  @override
  Widget build(BuildContext context) {
    final count = widget.priority.length + _items.length;
    final error = _readError;
    final notice = _notice;
    if (count == 0 &&
        !widget.pendingResume &&
        error == null &&
        notice == null) {
      return const SizedBox.shrink();
    }
    final theme = Theme.of(context);
    final heading = Row(
      children: [
        const Icon(LucideIcons300.listOrdered, size: 17),
        const SizedBox(width: 8),
        Flexible(
          child: Text(
            context.tr('后续消息', 'Follow-up messages'),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
          ),
        ),
        if (count > 0) ...[
          const SizedBox(width: 8),
          Text('$count', style: theme.textTheme.labelSmall),
          const SizedBox(width: 8),
          Expanded(
            child: _collapsed
                ? Text(
                    _preview(
                      widget.priority.firstOrNull?.text ?? _items.first.text,
                    ),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  )
                : const SizedBox.shrink(),
          ),
          Icon(
            _collapsed
                ? LucideIcons300.chevronRight
                : LucideIcons300.chevronDown,
            size: 17,
          ),
        ],
      ],
    );
    return Card(
      margin: const EdgeInsetsDirectional.fromSTEB(12, 0, 12, 4),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Expanded(
                  child: count == 0
                      ? heading
                      : TextButton(
                          style: TextButton.styleFrom(
                            padding: const EdgeInsets.symmetric(horizontal: 4),
                          ),
                          onPressed: () =>
                              setState(() => _collapsed = !_collapsed),
                          child: heading,
                        ),
                ),
                if (widget.pendingResume)
                  TextButton(
                    onPressed: _writing ? null : widget.resume,
                    child: Text(context.tr('继续队列', 'Resume queue')),
                  ),
                if (error != null)
                  _button(
                    '重新读取队列',
                    'Reload queue',
                    LucideIcons300.refreshCw,
                    _canRead && !_reading && !_writing ? _requestRefresh : null,
                  ),
              ],
            ),
            if (_reading || _writing) const LinearProgressIndicator(),
            if (error != null || notice != null)
              Semantics(
                liveRegion: true,
                child: Text(
                  error != null
                      ? context.tr(error.$1, error.$2)
                      : context.tr(notice!.$1, notice.$2),
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
            if (count > 0 && !_collapsed)
              ConstrainedBox(
                constraints: BoxConstraints(maxHeight: widget.maxListHeight),
                child: ListView.builder(
                  primary: false,
                  shrinkWrap: true,
                  padding: EdgeInsets.zero,
                  itemCount: count,
                  itemBuilder: (_, index) => index < widget.priority.length
                      ? _priorityRow(widget.priority[index])
                      : _nodeRow(_items[index - widget.priority.length]),
                ),
              ),
          ],
        ),
      ),
    );
  }
}
