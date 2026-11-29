import 'dart:async';
import 'dart:math';

// Use the same Material theme as the conversation.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import '../node/work_node.dart';
import '../project_browser.dart' show projectFileLink;
import '../work_language.dart';
import 'transcript.dart';

const _questionPageSize = 10;
const _contextPageSize = 48;

/// Signals that [showQuestionHistory]'s fork callback was cancelled.
class QuestionHistoryForkCancelled implements Exception {
  const QuestionHistoryForkCancelled();
}

/// The fork callback completes normally after the new conversation is opened.
/// Throw [QuestionHistoryForkCancelled] on cancellation and propagate failures
/// to keep the selected question open.
Future<void> showQuestionHistory(
  BuildContext context, {
  required WorkNode node,
  required String sessionId,
  required bool nativeHistory,
  required List<ChatMessage> messages,
  ({String entryId, String leafId})? initialQuestion,
  VoidCallback? onReturnToLatest,
  VoidCallback? authorizationLost,
  bool Function(String? href)? openProjectLink,
  Future<void> Function(String entryId)? forkFromQuestion,
}) {
  final loadedMessages = List<ChatMessage>.unmodifiable(messages);
  return Navigator.of(context).push<void>(
    MaterialPageRoute<void>(
      fullscreenDialog: true,
      builder: (_) => _QuestionHistory(
        node: node,
        sessionId: sessionId,
        nativeHistory: nativeHistory,
        messages: loadedMessages,
        initialQuestion: initialQuestion,
        onReturnToLatest: onReturnToLatest,
        authorizationLost: authorizationLost,
        openProjectLink: openProjectLink,
        forkFromQuestion: forkFromQuestion,
      ),
    ),
  );
}

class _QuestionHistory extends StatefulWidget {
  const _QuestionHistory({
    required this.node,
    required this.sessionId,
    required this.nativeHistory,
    required this.messages,
    required this.initialQuestion,
    this.onReturnToLatest,
    this.authorizationLost,
    this.openProjectLink,
    this.forkFromQuestion,
  });

  final WorkNode node;
  final String sessionId;
  final bool nativeHistory;
  final List<ChatMessage> messages;
  final ({String entryId, String leafId})? initialQuestion;
  final VoidCallback? onReturnToLatest;
  final VoidCallback? authorizationLost;
  final bool Function(String? href)? openProjectLink;
  final Future<void> Function(String entryId)? forkFromQuestion;

  @override
  State<_QuestionHistory> createState() => _QuestionHistoryState();
}

class _QuestionHistoryState extends State<_QuestionHistory> {
  final _questionCursors = <String?>[null];
  QuestionSummaryPage? _questions;
  String? _leaf;
  List<int>? _loadedQuestions;
  int _loadedPage = 0;
  bool _reading = false;
  HistoricalMessagePage? _window;
  List<ChatMessage> _rows = const [];
  int? _anchorIndex;
  String? _forkEntryId;
  bool _forking = false;
  bool _forkFailed = false;
  int _loadedStart = 0;
  int _loadedEnd = 0;
  int _generation = 0;
  bool _busy = false;
  int? _error;
  VoidCallback? _retry;
  bool _offerLoaded = false;

  @override
  void initState() {
    super.initState();
    if (widget.initialQuestion case final question?) {
      _leaf = question.leafId;
      _loadWindow(anchor: question.entryId);
    } else if (widget.nativeHistory) {
      _loadQuestions(null);
    } else {
      _useLoadedQuestions();
    }
  }

  void _useLoadedQuestions() {
    _loadedQuestions = [
      for (final (index, message) in widget.messages.indexed)
        if (message.role == 'user') index,
    ].reversed.toList(growable: false);
    _reading = false;
    _window = null;
    _rows = const [];
    _error = null;
    _retry = null;
    _offerLoaded = false;
  }

  void _loadQuestions(String? before, {int step = 0}) {
    unawaited(
      _read(
        () => widget.node.questionSummaries(
          widget.sessionId,
          leafId: _leaf,
          beforeId: before,
        ),
        (page) {
          _leaf ??= page.leafId;
          _questions = page;
          if (step > 0) _questionCursors.add(before);
          if (step < 0) _questionCursors.removeLast();
        },
        retry: () => _loadQuestions(before, step: step),
      ),
    );
  }

  void _loadWindow({String? anchor, String? before, String? after}) {
    _reading = true;
    _forkEntryId = null;
    _forkFailed = false;
    unawaited(
      _read(
        () => widget.node.historicalMessages(
          widget.sessionId,
          leafId: _leaf!,
          anchorId: anchor,
          beforeId: before,
          afterId: after,
        ),
        (page) {
          _window = page;
          _rows = Transcript.fromSnapshot(
            SessionSnapshot(
              sessionId: widget.sessionId,
              lastSeq: 0,
              messages: page.messages,
              events: const [],
              pendingDialogs: const [],
              hasMore: page.nextBeforeId != null,
            ),
          ).messages;
          final index = _rows.indexWhere(
            (row) => anchor != null && row.role == 'user' && row.id == anchor,
          );
          _anchorIndex = index < 0 ? null : index;
          if (index >= 0 &&
              page.messages.any(
                (message) =>
                    message['entryId'] == anchor && message['role'] == 'user',
              )) {
            _forkEntryId = anchor;
          }
        },
        retry: () => _loadWindow(anchor: anchor, before: before, after: after),
      ),
    );
  }

  Future<void> _read<T>(
    Future<T> Function() request,
    void Function(T) apply, {
    required VoidCallback retry,
  }) async {
    final generation = ++_generation;
    setState(() {
      _busy = true;
      _error = null;
      _retry = null;
      _offerLoaded = false;
    });
    try {
      final result = await request();
      if (!mounted || generation != _generation) return;
      setState(() {
        apply(result);
        _busy = false;
      });
    } on NodeException catch (error) {
      if (!mounted || generation != _generation) return;
      if (error.authorizationLost && widget.authorizationLost != null) {
        final route = ModalRoute.of(context);
        final navigator = route?.navigator;
        if (route?.isActive != true || navigator == null) return;
        navigator.removeRoute(route!);
        widget.authorizationLost!();
        return;
      }
      final unavailable = error.status == 404 || error.status == 501;
      setState(() {
        _busy = false;
        if (unavailable && !_reading && _questions == null) {
          _useLoadedQuestions();
          return;
        }
        _offerLoaded = unavailable && _reading;
        _error = error.status ?? 0;
        _retry = retry;
      });
    }
  }

  void _loadLocalWindow(int start, int end, {int? anchor}) {
    setState(() {
      _reading = true;
      _loadedStart = start;
      _loadedEnd = end;
      _anchorIndex = anchor == null ? null : anchor - start;
      _rows = widget.messages.sublist(start, end);
    });
  }

  void _openLoadedQuestion(int index) {
    final start = max(
      0,
      min(
        index - _contextPageSize ~/ 2,
        widget.messages.length - _contextPageSize,
      ),
    );
    _loadLocalWindow(
      start,
      min(start + _contextPageSize, widget.messages.length),
      anchor: index,
    );
  }

  Future<void> _forkQuestion(String entryId) async {
    final fork = widget.forkFromQuestion;
    if (fork == null || _forking || _forkEntryId != entryId) return;
    final route = ModalRoute.of(context);
    final navigator = route?.navigator;
    if (route == null || navigator == null) return;

    setState(() {
      _forking = true;
      _forkFailed = false;
    });
    try {
      await fork(entryId);
    } on QuestionHistoryForkCancelled {
      return;
    } catch (_) {
      if (mounted && route.isActive) setState(() => _forkFailed = true);
      return;
    } finally {
      if (mounted) setState(() => _forking = false);
    }
    if (mounted && route.isActive) navigator.removeRoute(route);
  }

  void _returnToQuestions() {
    if (_forking) return;
    ++_generation;
    setState(() {
      _reading = false;
      _window = null;
      _rows = const [];
      _anchorIndex = null;
      _forkEntryId = null;
      _forkFailed = false;
      _busy = false;
      _error = null;
      _retry = null;
      _offerLoaded = false;
    });
  }

  void _returnToLatest() {
    ++_generation;
    Navigator.of(context).pop();
    widget.onReturnToLatest?.call();
  }

  @override
  Widget build(BuildContext context) => PopScope<void>(
    canPop: !_reading || widget.initialQuestion != null,
    onPopInvokedWithResult: (didPop, _) {
      if (didPop) {
        ++_generation;
      } else if (_reading) {
        _returnToQuestions();
      }
    },
    child: Scaffold(
      appBar: AppBar(
        leading: _reading && widget.initialQuestion == null
            ? BackButton(onPressed: _returnToQuestions)
            : null,
        title: Text(
          _reading
              ? context.tr('历史消息', 'Message history')
              : context.tr('提问历史', 'Question history'),
        ),
        actions: [
          ConstrainedBox(
            constraints: BoxConstraints(
              maxWidth: MediaQuery.sizeOf(context).width * 0.45,
            ),
            child: TextButton(
              onPressed: _forking ? null : _returnToLatest,
              child: Text(
                context.tr('返回最新消息', 'Back to latest'),
                textAlign: TextAlign.center,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
            ),
          ),
        ],
      ),
      body: SafeArea(
        top: false,
        child: Column(
          children: [
            if (_loadedQuestions != null)
              Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 16,
                  vertical: 8,
                ),
                child: Text(
                  context.tr(
                    '仅显示已加载的会话记录。',
                    'Only loaded session history is shown.',
                  ),
                ),
              ),
            if (_busy) const LinearProgressIndicator(),
            if (_error case final error?)
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 8, 16, 0),
                child: Column(
                  children: [
                    Semantics(
                      liveRegion: true,
                      child: Text(switch (error) {
                        401 || 403 => context.tr(
                          '节点授权已结束。',
                          'Node authorization has ended.',
                        ),
                        409 => context.tr(
                          '会话分支已变更。请返回最新消息后重新打开提问历史。',
                          'The session branch changed. Return to the latest messages and reopen question history.',
                        ),
                        _ =>
                          _reading
                              ? context.tr(
                                  '无法读取历史消息。',
                                  'Could not load older messages.',
                                )
                              : context.tr(
                                  '无法读取提问历史。',
                                  'Could not load question history.',
                                ),
                      }),
                    ),
                    Wrap(
                      alignment: WrapAlignment.center,
                      children: [
                        TextButton(
                          onPressed: _retry,
                          child: Text(context.tr('重试', 'Retry')),
                        ),
                        if (_offerLoaded)
                          TextButton(
                            onPressed: () => setState(_useLoadedQuestions),
                            child: Text(
                              context.tr('查看已加载的提问', 'View loaded questions'),
                            ),
                          ),
                      ],
                    ),
                  ],
                ),
              ),
            if (_forkFailed)
              Semantics(
                liveRegion: true,
                child: Text(
                  context.tr(
                    '无法从此提问创建分支。',
                    'Could not branch from this question.',
                  ),
                ),
              ),
            if (_reading && widget.forkFromQuestion != null)
              if (_forkEntryId case final entryId?)
                TextButton.icon(
                  onPressed: _forking ? null : () => _forkQuestion(entryId),
                  icon: const Icon(LucideIcons300.gitFork),
                  label: Text(
                    context.tr('从此提问创建分支', 'Branch from this question'),
                  ),
                ),
            Expanded(child: _reading ? _buildWindow() : _buildQuestions()),
            if (_reading) _windowControls() else _questionControls(),
          ],
        ),
      ),
    ),
  );

  Widget _buildQuestions() {
    final loaded = _loadedQuestions;
    final native = _questions?.questions.reversed.toList(growable: false);
    final indices = loaded
        ?.skip(_loadedPage * _questionPageSize)
        .take(_questionPageSize)
        .toList(growable: false);
    final count = indices?.length ?? native?.length ?? 0;
    if (count == 0) {
      return Center(
        child: Text(
          _busy || _error != null
              ? ''
              : context.tr('暂无提问。', 'No questions yet.'),
        ),
      );
    }
    return ListView.separated(
      key: ValueKey((
        native == null ? _loadedPage : _questionCursors.last,
        loaded != null,
      )),
      padding: const EdgeInsets.symmetric(vertical: 8),
      itemCount: count,
      separatorBuilder: (_, _) => const Divider(height: 1),
      itemBuilder: (context, index) {
        final loadedIndex = indices?[index];
        final question = native?[index];
        final preview = loadedIndex != null
            ? String.fromCharCodes(
                widget.messages[loadedIndex]
                    .textFor(context: context)
                    .runes
                    .take(140),
              )
            : question!.preview;
        final hasImages = question?.hasImages ?? false;
        final text = preview.trim().isEmpty
            ? (hasImages
                  ? context.tr('图片附件', 'Image attachment')
                  : context.tr('提问', 'Question'))
            : preview.trim();
        return ListTile(
          title: Text(text, maxLines: 3, overflow: TextOverflow.ellipsis),
          subtitle: hasImages && preview.trim().isNotEmpty
              ? Text(context.tr('含图片附件', 'Has image attachments'))
              : null,
          trailing: const Icon(LucideIcons300.chevronRight),
          onTap: _busy
              ? null
              : () {
                  if (loadedIndex != null) {
                    _openLoadedQuestion(loadedIndex);
                  } else {
                    _loadWindow(anchor: question!.entryId);
                  }
                },
        );
      },
    );
  }

  Widget _questionControls() {
    final loaded = _loadedQuestions;
    final before = _questions?.nextBeforeId;
    return _pageControls(
      earlierLabel: context.tr('更早的提问', 'Earlier questions'),
      laterLabel: context.tr('更新的提问', 'Newer questions'),
      earlier: loaded != null
          ? ((_loadedPage + 1) * _questionPageSize < loaded.length
                ? () => setState(() => _loadedPage++)
                : null)
          : (before == null ? null : () => _loadQuestions(before, step: 1)),
      later: loaded != null
          ? (_loadedPage > 0 ? () => setState(() => _loadedPage--) : null)
          : (_questionCursors.length < 2
                ? null
                : () => _loadQuestions(
                    _questionCursors[_questionCursors.length - 2],
                    step: -1,
                  )),
    );
  }

  bool _openProjectLink(String? href) {
    final open = widget.openProjectLink;
    if (open == null || projectFileLink(href) == null) return false;
    return open(href);
  }

  Widget _buildWindow() {
    if (_rows.isEmpty) {
      return Center(
        child: Text(
          _busy || _error != null
              ? ''
              : context.tr('暂无可显示的历史消息。', 'No older messages to display.'),
        ),
      );
    }
    final anchor = _anchorIndex ?? 0;
    const center = ValueKey('history-anchor');
    Widget row(int index) => Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16),
      child: ChatMessageTile(
        message: _rows[index],
        synthesizeReply: widget.node.synthesizeReply,
        openProjectLink: widget.openProjectLink == null
            ? null
            : _openProjectLink,
      ),
    );
    return CustomScrollView(
      key: ObjectKey(_rows),
      center: center,
      slivers: [
        if (anchor > 0)
          SliverList.builder(
            itemCount: anchor,
            itemBuilder: (_, index) => row(anchor - index - 1),
          ),
        SliverList.builder(
          key: center,
          itemCount: _rows.length - anchor,
          itemBuilder: (_, index) => row(anchor + index),
        ),
      ],
    );
  }

  Widget _windowControls() {
    final loaded = _loadedQuestions != null;
    final before = _window?.nextBeforeId;
    final after = _window?.nextAfterId;
    return _pageControls(
      earlierLabel: context.tr('更早的消息', 'Earlier messages'),
      laterLabel: context.tr('更新的消息', 'Newer messages'),
      earlier: loaded
          ? (_loadedStart > 0
                ? () => _loadLocalWindow(
                    max(0, _loadedStart - _contextPageSize),
                    _loadedStart,
                  )
                : null)
          : (before == null ? null : () => _loadWindow(before: before)),
      later: loaded
          ? (_loadedEnd < widget.messages.length
                ? () => _loadLocalWindow(
                    _loadedEnd,
                    min(_loadedEnd + _contextPageSize, widget.messages.length),
                  )
                : null)
          : (after == null ? null : () => _loadWindow(after: after)),
    );
  }

  Widget _pageControls({
    required String earlierLabel,
    required String laterLabel,
    required VoidCallback? earlier,
    required VoidCallback? later,
  }) {
    if (earlier == null && later == null) return const SizedBox.shrink();
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        const Divider(height: 1),
        SizedBox(
          width: double.infinity,
          child: Wrap(
            alignment: WrapAlignment.spaceEvenly,
            children: [
              TextButton(
                onPressed: _busy || _forking ? null : earlier,
                child: Text(earlierLabel),
              ),
              TextButton(
                onPressed: _busy || _forking ? null : later,
                child: Text(laterLabel),
              ),
            ],
          ),
        ),
      ],
    );
  }
}
