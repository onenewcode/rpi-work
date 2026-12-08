import 'dart:async';
import 'dart:convert';
import 'dart:io';

// Keep the framework Material theme shared with the Markdown renderer.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart'
    show RenderAbstractViewport, ScrollDirection;
import 'package:flutter/services.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import '../node/work_node.dart';
import '../session_status.dart';
import '../work_controls.dart';
import '../work_language.dart';
import '../work_settings.dart';
import '../work_theme.dart';
import 'draft_attachment.dart';
import 'execution_trace.dart';
import 'history_rail.dart';
import 'live_questions.dart';
import 'message_queue.dart';
import 'question_history.dart';
import 'read_aloud.dart';
import 'runtime_panel.dart';
import 'tool_icons.dart';
import 'transcript.dart';

typedef _ConversationText = (String, String);
typedef _StatusAction = ({String label, IconData icon, VoidCallback run});

class SessionSubmission extends ChangeNotifier {
  String draft = '';
  int draftRevision = 0;
  int? _firstPromptRevision;
  final _attachments = <DraftAttachment>[];
  final _reclaimedImages = <ReclaimedQueueImage>[];
  final _activityOverrides = <String, bool>{};
  bool _readingAttachments = false;
  final _localPrompts = <_PendingPrompt>[];
  _PendingPrompt? _activePrompt;
  _PendingPrompt? _queuedPrompt;
  Set<String>? _priorQueueIds;
  final _priorityQueue = <PriorityMessage>[];
  final _runtimeChoices = <RuntimePicker, RuntimeChoice>{};
  RuntimeChoice? _unverifiedRuntimeChoice;
  bool _writingRuntimeChoice = false;
  (String, String)? _runtimeNotice;

  bool get _runtimeBlocksSend =>
      _writingRuntimeChoice ||
      _unverifiedRuntimeChoice != null ||
      _runtimeChoices.isNotEmpty;

  void _prioritize(PriorityMessage message) {
    _priorityQueue.remove(message);
    final firstIsSending =
        _priorityQueue.firstOrNull?.stage == PriorityMessageStage.sending;
    _priorityQueue.insert(firstIsSending ? 1 : 0, message);
    message.stage = PriorityMessageStage.waiting;
    refresh();
  }

  void _removePriority(PriorityMessage message) {
    if (_priorityQueue.remove(message)) refresh();
  }

  void _keepQueueCopy(PriorityMessage message) {
    _priorityQueue.add(message);
    refresh();
  }

  void _restoreQueuedDraft(String text) {
    changeDraft(draft.isEmpty ? text : '$draft\n\n$text');
  }

  bool get hasDraft => draft.trim().isNotEmpty || _attachments.isNotEmpty;

  void changeDraft(String value) {
    if (draft == value) return;
    draft = value;
    draftRevision++;
    refresh();
  }

  void prepareFirstPrompt(String value) {
    changeDraft(value);
    _firstPromptRevision = draftRevision;
  }

  void refresh() => notifyListeners();

  bool sending = false;
  bool unknown = false;
  bool get queueOutcomeUnknown => _queuedPrompt != null;
  int? cursor;
}

class _PendingPrompt {
  _PendingPrompt(this.message, Transcript transcript)
    : cursor = transcript.cursor,
      anchor = transcript.displayRows.lastOrNull?.message {
    takeEcho(transcript, <ChatMessage>{});
  }

  final ChatMessage message;
  final ChatMessage? anchor;
  final int cursor;
  bool accepted = false;
  VoidCallback? consumeDraft;
  final receipt = Completer<bool>();

  void finishWithoutConfirmation() {
    consumeDraft = null;
    if (!receipt.isCompleted) receipt.complete(false);
  }

  void confirm() {
    if (accepted) return;
    accepted = true;
    consumeDraft?.call();
    consumeDraft = null;
    receipt.complete(true);
  }

  final _seenIds = <String>{};
  int _seenAnonymous = 0;

  bool isAnchor(ChatMessage entry) {
    final previous = anchor;
    return previous != null &&
        (identical(entry, previous) ||
            (previous.id != null &&
                entry.id == previous.id &&
                entry.role == previous.role));
  }

  bool takeEcho(Transcript transcript, Set<ChatMessage> claimed) {
    final messages = transcript.messages;
    final after = anchor == null ? -1 : messages.lastIndexWhere(isAnchor);
    var anonymous = 0;
    ChatMessage? echo;
    for (final (index, entry) in messages.indexed) {
      if (!entry.matchesUserPrompt(message)) continue;
      final id = entry.id;
      final unseen = id == null
          ? ++anonymous > _seenAnonymous
          : _seenIds.add(id);
      if (unseen && index > after && !claimed.contains(entry)) echo = entry;
    }
    if (anonymous > _seenAnonymous) _seenAnonymous = anonymous;
    return echo != null && claimed.add(echo);
  }
}

class ConversationScreen extends StatefulWidget {
  const ConversationScreen({
    super.key,
    required this.node,
    required this.session,
    required this.submission,
    required this.close,
    this.switchSession,
    this.showSettings,
    this.drawer,
    this.aggregateTools = true,
    this.sessionStatusChanged,
    this.previewChanged,
    this.openProject,
    this.openProjectLink,
    this.forkFromQuestion,
    required this.authorizationLost,
    this.authorizationRevision = 0,
    this.reauthorize,
  });

  final WorkNode node;
  final SessionSummary session;
  final SessionSubmission submission;
  final VoidCallback close;
  final VoidCallback? switchSession;
  final VoidCallback? showSettings;
  final Widget? drawer;
  final bool aggregateTools;
  final ValueChanged<String?>? sessionStatusChanged;
  final ValueChanged<String>? previewChanged;
  final VoidCallback? openProject;
  final bool Function(String? href)? openProjectLink;
  final Future<void> Function(String entryId)? forkFromQuestion;
  final VoidCallback authorizationLost;
  final int authorizationRevision;
  final VoidCallback? reauthorize;

  @override
  State<ConversationScreen> createState() => _ConversationScreenState();
}

class _ConversationScreenState extends State<ConversationScreen>
    with WidgetsBindingObserver {
  late final _draft = TextEditingController(text: _submission.draft);
  final _scroll = ScrollController(keepScrollOffset: false);
  final _toolUpdates = ValueNotifier(0);
  final _queueUpdates = ValueNotifier(0);
  final _trace = ExecutionTrace();
  final _scaffold = GlobalKey<ScaffoldState>();
  late final Future<Uint8List> Function(String)? _loadProjectImage =
      widget.session.projectId == null ? null : _projectImage;
  RuntimeSummary? _runtimeSummary;
  Map<(String, String), String> _runtimeModelNames = const {};
  int _runtimeRevision = 0;
  static const _latestDistance = 120.0;
  bool _showLatest = false;
  bool _earlierScheduled = false;
  Object? _toolExpansion;
  bool _correctingToolExpansion = false;
  static const _readingChannel = MethodChannel('rpi_work/reading_mode');
  LocalHistoryEntry? _readingEntry;
  bool get _reading => _readingEntry != null;
  bool _showHistoryRail = false;
  bool _loadingHistoryMarks = false;
  Key? _historyAnchor;
  int _historyLatestRevision = 0;
  final _olderQuestions = <QuestionSummary>[];
  String? _historyLeaf;
  String? _historyBefore;
  bool _historyEnd = false;
  bool _historyUnavailable = false;
  StreamSubscription<WireEvent>? _live;
  Timer? _retry;
  Timer? _receiptTimer;
  bool _readingQueueReceipt = false;
  int? _readbackGeneration;
  Transcript? _transcript;
  SessionAccess? _access;
  String? _runtimeStatus;
  bool _pendingResume = false;
  bool _canContinueRun = false;
  bool _runInterrupted = false;
  String? _runError;
  _ConversationText? _connectionError;
  _ConversationText? _actionError;
  String? _dialogRequest;
  bool _loading = true;
  bool _online = false;
  bool _opened = false;
  bool _active = true;
  bool _stopping = false;
  bool _cancelRequested = false;
  bool _canReadState = false;
  bool _composerFocused = false;
  int? _firstPromptRevision;
  int _generation = 0;
  int _failures = 0;
  int _limit = 80;
  int _targetSeq = 0;

  String get _id => widget.session.id;
  SessionSubmission get _submission => widget.submission;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _firstPromptRevision = _submission._firstPromptRevision;
    _submission._firstPromptRevision = null;
    _draft.addListener(_draftUpdated);
    _submission.addListener(_submissionChanged);
    _scroll.addListener(_updateLatestShortcut);
    unawaited(initializeReplyAutoRead());
    if (widget.node.keepsHistory) unawaited(_restoreSnapshot());
    unawaited(_sync());
  }

  @override
  void didUpdateWidget(covariant ConversationScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_active &&
        oldWidget.authorizationRevision != widget.authorizationRevision) {
      unawaited(_sync());
    }
  }

  Future<void> _restoreSnapshot() async {
    final snapshot = await widget.node.cachedSnapshot(_id);
    if (!mounted || _transcript != null || snapshot == null) return;
    final projection = Transcript.fromSnapshot(snapshot);
    setState(() => _transcript = projection);
    _trace.replace(snapshot, messages: projection.messages);
    widget.previewChanged?.call(projection.latestPreview);
  }

  void _draftUpdated() => _submission.changeDraft(_draft.text);

  void _submissionChanged() {
    if (!mounted) return;
    if (_draft.text != _submission.draft) {
      _draft.value = TextEditingValue(
        text: _submission.draft,
        selection: TextSelection.collapsed(offset: _submission.draft.length),
      );
    }
    setState(() {});
    _scheduleReadback();
    _schedulePendingWork();
  }

  @override
  void dispose() {
    final readingEntry = _readingEntry;
    if (readingEntry != null) {
      _readingEntry = null;
      readingEntry.remove();
      unawaited(_setReadingSystemUi(false));
    }
    WidgetsBinding.instance.removeObserver(this);
    _retry?.cancel();
    _receiptTimer?.cancel();
    _cancelLive();
    _submission.removeListener(_submissionChanged);
    _draft.dispose();
    _scroll.dispose();
    _toolUpdates.dispose();
    _queueUpdates.dispose();
    _trace.dispose();
    stopAutoRead(sessionId: _id);
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed && !_active) {
      _active = true;
      unawaited(_sync());
    } else if (state == AppLifecycleState.hidden ||
        state == AppLifecycleState.paused) {
      if (!_active) return;
      _active = false;
      _firstPromptRevision = null;
      _trace.interrupt();
      stopAutoRead(sessionId: _id);
      _generation++;
      _retry?.cancel();
      _receiptTimer?.cancel();
      _cancelLive();
      setState(() => _online = false);
    }
  }

  bool _current(int generation) =>
      mounted && _active && generation == _generation;

  void _cancelLive() {
    final live = _live;
    _live = null;
    // Cancellation stops delivery immediately. Socket cleanup can finish
    // independently of the next snapshot and subscription.
    live?.cancel().ignore();
  }

  Future<void> _sync() async {
    final generation = ++_generation;
    _receiptTimer?.cancel();
    _readbackGeneration = _submission.sending ? null : generation;
    _retry?.cancel();
    _cancelLive();
    setState(() {
      _loading = true;
      _online = false;
      _access = null;
    });
    try {
      NodeException? openError;
      if (!_opened) {
        try {
          await widget.node.openSession(_id);
          if (!_current(generation)) return;
          _opened = true;
        } on NodeException catch (error) {
          if (error.authorizationLost) rethrow;
          openError = error;
        }
      }
      SessionAccess? access;
      if (openError == null) {
        try {
          access = await widget.node.access(_id);
        } on NodeException catch (error) {
          if (error.authorizationLost) rethrow;
          openError = error;
        }
      }
      if (!_current(generation)) return;
      if (openError != null &&
          widget.node.keepsHistory &&
          _transcript != null) {
        _liveFailed(generation, openError);
        return;
      }
      final snapshot = await widget.node.snapshot(
        _id,
        limit: access?.snapshotLimit == true ? _limit : null,
      );
      if (!_current(generation)) return;
      final projection = Transcript.fromSnapshot(snapshot);
      setState(() {
        _transcript = projection;
        _reconcilePrompts(projection);
        _runtimeStatus = snapshot.status;
        _pendingResume = snapshot.pendingResume;
        _setSettlement(
          snapshot.latestSettlement ??
              (snapshot.lastSeq >= widget.session.lastSeq
                  ? widget.session.latestSettlement
                  : null),
        );
        _access = access;
        _targetSeq = snapshot.lastSeq;
        _canReadState =
            _knownState(snapshot.status) || _pendingResume || _canContinueRun;
        _loading = false;
        if (openError != null) {
          _connectionError = workNodeErrorTranslation(openError);
        }
        _settledThrough(snapshot);
        if (!projection.running) _cancelRequested = false;
      });
      _reportSessionStatus();
      _trace.replace(snapshot, messages: projection.messages);
      _toolUpdates.value++;
      unawaited(_refreshRuntimeSummary());
      if (_hasRuntime && RuntimePicker.model.supportedBy(access?.commands)) {
        unawaited(_refreshRuntimeModels(generation));
      }
      widget.previewChanged?.call(projection.latestPreview);
      if (openError != null) {
        _firstPromptRevision = null;
        if (widget.node.keepsHistory) _liveFailed(generation, openError);
        return;
      }
      _live = widget.node
          .events(
            _id,
            afterSeq: projection.cursor,
            onSubscribed: () => unawaited(_subscriptionReady(generation)),
          )
          .listen(
            (event) => _onEvent(generation, projection, event),
            onError: (Object error) => _liveFailed(generation, error),
            onDone: () {
              if (!_current(generation) || _retry?.isActive == true) return;
              _liveFailed(generation, null);
            },
            cancelOnError: true,
          );
    } on NodeException catch (error) {
      _liveFailed(generation, error);
    }
  }

  void _settledThrough(SessionSnapshot snapshot) {
    final start = _submission.cursor;
    if (start != null &&
        (!_submission.unknown || _submission._activePrompt?.accepted == true) &&
        snapshot.events.any(
          (event) => event.type == 'agent_settled' && (event.seq ?? -1) > start,
        )) {
      _settled();
    }
  }

  void _settled() {
    _submission.cursor = null;
    _submission.unknown = false;
    _submission._activePrompt = null;
    _cancelRequested = false;
  }

  bool _knownState(String? status) => switch (status) {
    'ready' ||
    'idle' ||
    'failed' ||
    'interrupted' ||
    'running' ||
    'awaiting_input' ||
    'waiting_for_input' ||
    'cancelling' ||
    'stopping' => true,
    _ => false,
  };

  String? get _sessionStatus {
    final projection = _transcript;
    if (projection == null) return catalogSessionStatus(widget.session);
    if (_cancelRequested) return 'stopping';
    if (projection.dialogs.isNotEmpty) return 'awaiting_input';
    if (activeSessionStatusLabel(_runtimeStatus) != null) return _runtimeStatus;
    return projection.running ? 'running' : _runtimeStatus;
  }

  void _setSettlement(Json? settlement) {
    final outcome = settlement?['outcome'];
    const failures = {'failed', 'error', 'interrupted'};
    _runInterrupted = failures.contains(outcome ?? _runtimeStatus);
    _canContinueRun =
        _runInterrupted || outcome == 'aborted' || outcome == 'cancelled';
    final error = settlement?['error'];
    _runError = error is String && _canContinueRun ? error : null;
  }

  void _reportSessionStatus() {
    final status = _sessionStatus;
    widget.sessionStatusChanged?.call(switch (status) {
      _ when _connectionError != null => 'offline',
      'offline' || 'closed' => status,
      _ when activeSessionStatusLabel(status) != null => status,
      _ when _pendingResume => 'needs_resume',
      _ when _runInterrupted => 'interrupted',
      _ => status,
    });
  }

  void _onEvent(int generation, Transcript projection, WireEvent event) {
    if (!_current(generation)) return;
    if (event.seq case final seq? when seq <= projection.cursor) return;
    final nearEnd = !_awayFromLatest;
    final wasCaughtUp = _caughtUp;
    final live = wasCaughtUp && event.seq != null && event.seq! > _targetSeq;
    try {
      projection.apply(event);
    } on TranscriptResyncRequired catch (error) {
      _liveFailed(generation, error);
      return;
    }
    setState(() {
      if (event.data['message'] case final Json message
          when event.type.startsWith('message_') &&
              (message['role'] ?? message['kind']) == 'user') {
        _reconcilePrompts(projection);
      }
      if (event.type == 'ready') {
        final target = event.data['lastSeq'];
        if (target is int && target > _targetSeq) _targetSeq = target;
      }
      if (event.type == 'operation_accepted' || event.type == 'agent_start') {
        _canReadState = true;
        _runtimeStatus = 'running';
        _pendingResume = false;
        _setSettlement(null);
      }
      if (event.type == 'ui_dialog_closed' && projection.dialogs.isEmpty) {
        _runtimeStatus = projection.running ? 'running' : 'idle';
      }
      if (event.type == 'agent_settled') {
        _canReadState = true;
        _runtimeStatus = 'idle';
        _pendingResume = event.data['pendingResume'] == true;
        _setSettlement(event.data);
        if (_submission.cursor case final start?) {
          if ((event.seq ?? projection.cursor) > start &&
              (!_submission.unknown ||
                  _submission._activePrompt?.accepted == true)) {
            _settled();
          }
        }
        _cancelRequested = false;
      }
    });
    _trace.observe(event, live: live);
    _reportSessionStatus();
    if (event.type.startsWith('tool_execution_')) {
      _toolUpdates.value++;
    }
    if ({
          'agent_start',
          'agent_settled',
          'message_start',
          'operation_accepted',
        }.contains(event.type) ||
        event.type.contains('queue')) {
      _queueUpdates.value++;
    }
    if (event.type == 'message_end') {
      widget.previewChanged?.call(projection.latestPreview);
      final reply = projection.justCompletedReply;
      if (live &&
          reply?.replyId != null &&
          WidgetsBinding.instance.lifecycleState == AppLifecycleState.resumed &&
          ModalRoute.of(context)?.isCurrent == true &&
          _scaffold.currentState?.isDrawerOpen != true) {
        autoReadNewReply(
          _id,
          reply!.text,
          replyId: reply.replyId!,
          synthesize: widget.node.synthesizeReply,
        );
      }
    }
    if (event.type == 'agent_settled') {
      if (widget.node.keepsHistory) {
        widget.node
            .snapshot(
              _id,
              limit: _access?.snapshotLimit == true ? _limit : null,
            )
            .ignore();
      }
      unawaited(_refreshRuntimeSummary());
      _checkReadback();
    } else if (!wasCaughtUp && _caughtUp) {
      _sendFirstPrompt();
      _checkReadback();
    }
    _schedulePendingWork();
    if (nearEnd) _scrollToEnd();
  }

  Future<void> _subscriptionReady(int generation) async {
    try {
      final summary = await widget.node.getSession(_id);
      if (!_current(generation) || _live == null) return;
      final restored = _connectionError != null;
      setState(() {
        if (summary.lastSeq > _targetSeq) _targetSeq = summary.lastSeq;
        if (summary.lastSeq >= (_transcript?.cursor ?? 0)) {
          _pendingResume = summary.pendingResume;
          _runtimeStatus = summary.status;
          if (summary.latestSettlement != null &&
              _transcript?.running != true) {
            _setSettlement(summary.latestSettlement);
          }
        }
        _failures = 0;
        _online = true;
        _connectionError = null;
      });
      if (restored) _reportSessionStatus();
      _sendFirstPrompt();
      _checkReadback();
      _schedulePendingWork();
    } on NodeException catch (error) {
      _liveFailed(generation, error);
    }
  }

  void _liveFailed(int generation, Object? error) {
    if (!_current(generation)) return;
    _firstPromptRevision = null;
    if (error is NodeException && error.authorizationLost) {
      widget.authorizationLost();
      if (!widget.node.keepsHistory) return;
    }
    _cancelLive();
    _trace.interrupt();
    if (widget.node.keepsHistory) _opened = false;
    setState(() {
      _loading = false;
      _online = false;
      _connectionError = switch (error) {
        NodeException() => workNodeErrorTranslation(error),
        null => ('实时连接已结束。', 'The live connection ended.'),
        _ => ('会话需要重新同步。', 'The session needs to resync.'),
      };
    });
    _reportSessionStatus();
    _retry?.cancel();
    if (error is NodeException && error.status == 404) return;
    final seconds = 1 << _failures.clamp(0, 4);
    _failures++;
    _retry = Timer(Duration(seconds: seconds), () {
      if (_current(generation)) unawaited(_sync());
    });
  }

  bool get _caughtUp => _online && (_transcript?.cursor ?? -1) >= _targetSeq;
  bool get _canSend =>
      !_submission._runtimeBlocksSend &&
      _caughtUp &&
      _canReadState &&
      _transcript?.running == false &&
      _transcript!.dialogs.isEmpty &&
      _access?.commands.contains('prompt') == true &&
      !_submission.sending &&
      !_submission.queueOutcomeUnknown &&
      _submission.cursor == null;

  bool get _canAddAttachments =>
      _access?.commands.contains('prompt') == true &&
      !_submission.sending &&
      !_submission._readingAttachments;

  Future<void> _pickAttachments() async {
    if (_canAddAttachments) await _loadAttachments(DraftAttachment.pickFiles);
  }

  Future<void> _paste(VoidCallback pasteText) async {
    if (_submission._readingAttachments) return;
    if (_canAddAttachments &&
        await _loadAttachments(DraftAttachment.readClipboard)) {
      return;
    }
    if (mounted) pasteText();
  }

  Future<bool> _loadAttachments(
    Future<List<DraftAttachment>> Function() read,
  ) async {
    final submission = _submission;
    submission._readingAttachments = true;
    submission.refresh();
    try {
      final files = await read();
      if (files.isEmpty) return false;
      DraftAttachment.validateCount([...submission._attachments, ...files]);
      submission._attachments.addAll(files);
      if (mounted) _actionError = null;
    } on FormatException catch (error) {
      if (mounted) _actionError = _attachmentError(error);
    } on PlatformException catch (error) {
      if (mounted) {
        final message = error.message;
        _actionError = message == null
            ? ('无法读取附件。', 'Could not read the attachments.')
            : (message, message);
      }
    } on MissingPluginException {
      if (mounted) {
        _actionError = (
          '此设备无法打开文件选择器。',
          'This device could not open the file picker.',
        );
      }
    } on FileSystemException {
      if (mounted) {
        _actionError = (
          '无法读取附件，请重新选择文件。',
          'Could not read the attachments. Select the files again.',
        );
      }
    } finally {
      submission._readingAttachments = false;
      submission.refresh();
    }
    return true;
  }

  _ConversationText _attachmentError(FormatException error) => (
    error.message,
    error is DraftAttachmentException ? error.englishMessage : error.message,
  );

  Widget _pasteMenu(BuildContext context, EditableTextState editor) {
    final buttons = editor.contextMenuButtonItems;
    if (_access?.commands.contains('prompt') == true) {
      final paste = ContextMenuButtonItem(
        kind: ContextMenuButtonKind.paste,
        onPressed: () {
          editor.hideToolbar();
          unawaited(
            _paste(() {
              if (editor.mounted) {
                unawaited(editor.pasteText(SelectionChangedCause.toolbar));
              }
            }),
          );
        },
      );
      final index = buttons.indexWhere(
        (item) => item.kind == ContextMenuButtonKind.paste,
      );
      if (index == -1) {
        buttons.insert(0, paste);
      } else {
        buttons[index] = paste;
      }
    }
    return workSelectionMenu(context, editor.contextMenuAnchors, buttons);
  }

  bool get _canQueue =>
      !_submission._runtimeBlocksSend &&
      _caughtUp &&
      _transcript?.running == true &&
      !_cancelRequested &&
      !_stopping &&
      _access?.commands.contains('queue_message') == true &&
      !_submission.sending &&
      !_submission.queueOutcomeUnknown &&
      !_submission.unknown &&
      _submission._attachments.isEmpty &&
      !_submission._readingAttachments &&
      _draft.text.trim().isNotEmpty;

  bool get _canResumeQueue =>
      !_submission._runtimeBlocksSend &&
      _pendingResume &&
      _canMutateQueue &&
      _transcript?.running == false &&
      _transcript!.dialogs.isEmpty &&
      _submission.cursor == null &&
      _access?.commands.contains('resume_pending') == true;

  bool get _canContinue =>
      !_submission.hasDraft &&
      !_submission._readingAttachments &&
      (_pendingResume ? _canResumeQueue : _canContinueRun && _canSend);

  Future<void> _continue() async {
    if (!_canContinue) return;
    if (_pendingResume) {
      await _resumeQueue();
    } else {
      await _send(continueRun: true);
    }
  }

  Future<void> _resumeQueue() async {
    if (!_canResumeQueue) return;
    final submission = _submission;
    final start = _transcript!.cursor;
    _readbackGeneration = null;
    setState(() {
      _actionError = null;
      submission.sending = true;
      submission.cursor = start;
      submission.unknown = false;
    });
    try {
      if (!await widget.node.resumePending(_id)) {
        if (submission.cursor == start) _settled();
        if (mounted) await _sync();
      } else if (mounted && submission.cursor == start) {
        setState(() => _pendingResume = false);
      }
    } on NodeException catch (error) {
      if (submission.cursor == start) {
        if (error.outcomeUnknown) {
          submission.unknown = true;
        } else {
          _settled();
        }
      }
      _actionFailed(error);
    } finally {
      _submissionFinished(submission);
    }
  }

  Future<void> _enqueue() async {
    if (!_canQueue) return;
    final submission = _submission;
    final revision = submission.draftRevision;
    try {
      final accepted = await _submitQueued(
        _draft.text,
        consumeDraft: () {
          if (revision == submission.draftRevision) submission.changeDraft('');
        },
      );
      if (!mounted) return;
      if (accepted && _access?.commands.contains('get_queue') != true) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Builder(
              builder: (context) =>
                  Text(context.tr('已加入消息队列', 'Added to the message queue')),
            ),
          ),
        );
      }
    } on NodeException catch (error) {
      if (mounted) _actionFailed(error);
    }
  }

  Future<bool> _submitQueued(
    String text, {
    required VoidCallback consumeDraft,
  }) async {
    final submission = _submission;
    _readbackGeneration = null;
    setState(() {
      _actionError = null;
      submission.sending = true;
    });
    Set<String>? queueIds;
    _PendingPrompt? pending;
    try {
      if (_access?.commands.contains('get_queue') == true) {
        try {
          queueIds = (await widget.node.getQueue(_id))
              .map((item) => item.entryId)
              .toSet();
        } on NodeException catch (error) {
          if (error.authorizationLost) rethrow;
        }
      }
      if (!mounted ||
          !_caughtUp ||
          _submission._runtimeBlocksSend ||
          _stopping ||
          _cancelRequested ||
          _transcript?.running != true) {
        return false;
      }
      pending = _PendingPrompt(
        ChatMessage.pendingPrompt(text, hasImage: false),
        _transcript!,
      )..consumeDraft = consumeDraft;
      final accepted = await widget.node.enqueueMessage(_id, text);
      if (accepted) {
        pending.confirm();
        if (mounted) _queueUpdates.value++;
      } else if (mounted) {
        setState(
          () => _actionError = (
            '节点未接受这条排队消息，草稿已保留。',
            'The node declined to queue this message. Your draft was kept.',
          ),
        );
      }
      return accepted;
    } on NodeException catch (error) {
      if (!error.outcomeUnknown || pending == null) rethrow;
      submission
        .._queuedPrompt = pending
        .._priorQueueIds = queueIds;
      if (mounted) _reconcilePrompts(_transcript!);
    } finally {
      _submissionFinished(submission);
    }
    return pending.receipt.future;
  }

  Widget _offlineNotice() {
    final reauthorize =
        widget.reauthorize != null && widget.node.needsAuthorization
        ? widget.reauthorize
        : null;
    return WorkOfflineNotice(
      label: reauthorize != null
          ? context.tr(
              '${widget.node.origin.authority} 的登录已失效',
              'Sign-in expired for ${widget.node.origin.authority}',
            )
          : _loading
          ? context.tr('正在重连…', 'Reconnecting…')
          : context.tr('连接已断开', 'Connection lost'),
      actionLabel: reauthorize != null
          ? context.tr('重新登录', 'Sign in again')
          : context.tr('重连', 'Reconnect'),
      onPressed: _loading ? null : reauthorize ?? _sync,
    );
  }

  void _showOfflineSend() {
    final reauthorize = widget.node.needsAuthorization
        ? widget.reauthorize
        : null;
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(
        SnackBar(
          content: Text(
            reauthorize != null
                ? context.tr(
                    '请重新登录节点后再发送。',
                    'Sign in to the node again to send messages.',
                  )
                : context.tr(
                    '节点尚未连接，请连接后再发送。',
                    'Connect to the node before sending.',
                  ),
          ),
          action: reauthorize == null
              ? null
              : SnackBarAction(
                  label: context.tr('重新登录', 'Sign in again'),
                  onPressed: reauthorize,
                ),
        ),
      );
  }

  void _sendFirstPrompt() {
    final revision = _firstPromptRevision;
    if (revision == null || !_caughtUp) return;
    _firstPromptRevision = null;
    if (revision == _submission.draftRevision && _canSend) unawaited(_send());
  }

  Future<void> _send({bool continueRun = false}) async {
    final submission = _submission;
    if (!_canSend ||
        (!submission.hasDraft && !continueRun) ||
        submission._readingAttachments) {
      return;
    }
    final files = List.of(submission._attachments);
    final images = files.where((file) => file.mime != null);
    if (images.isNotEmpty && _access?.imagePrompts != true) {
      setState(
        () => _actionError = (
          '当前会话不支持发送图片。请移除图片或切换会话。',
          'This session does not support sending images. Remove the images or switch sessions.',
        ),
      );
      return;
    }
    final String text;
    try {
      text = continueRun
          ? '请继续。'
          : DraftAttachment.promptText(_draft.text, files);
    } on FormatException catch (error) {
      setState(() => _actionError = _attachmentError(error));
      return;
    }
    final revision = submission.draftRevision;
    final pending = _showSentPrompt(text, hasImage: images.isNotEmpty)
      ..consumeDraft = () {
        submission._attachments.removeWhere(files.contains);
        if (revision == submission.draftRevision) submission.changeDraft('');
      };
    try {
      if (images.isEmpty) {
        await widget.node.prompt(_id, text);
      } else {
        await widget.node.promptWithImages(
          _id,
          text,
          images.map((image) => image.imageBlock()).toList(),
        );
      }
      pending.confirm();
    } on NodeException catch (error) {
      _promptFailed(submission, pending, error);
      if (mounted && !pending.accepted && !error.outcomeUnknown) {
        _actionFailed(error);
      }
    } finally {
      _submissionFinished(submission);
    }
  }

  bool get _canSendPriority =>
      _canSend &&
      !_stopping &&
      !_cancelRequested &&
      _submission._priorityQueue.firstOrNull?.stage ==
          PriorityMessageStage.waiting;

  void _schedulePendingWork() {
    if (_canApplyRuntime && _submission._runtimeChoices.isNotEmpty) {
      scheduleMicrotask(_applyRuntimeChoice);
    } else if (_canSendPriority) {
      scheduleMicrotask(_sendPriority);
    }
  }

  Future<void> _sendPriority() async {
    if (!mounted || !_canSendPriority) return;
    final submission = _submission;
    final message = submission._priorityQueue.first;
    message.stage = PriorityMessageStage.sending;
    final pending = _showSentPrompt(message.text);
    try {
      await widget.node.prompt(_id, message.text);
      pending.confirm();
    } on NodeException catch (error) {
      _promptFailed(submission, pending, error);
      if (!pending.accepted && !error.outcomeUnknown) {
        pending.finishWithoutConfirmation();
        if (mounted) _actionFailed(error);
      }
    } finally {
      _submissionFinished(submission);
    }
    if (await pending.receipt.future) {
      submission._removePriority(message);
    } else {
      message.stage = PriorityMessageStage.paused;
      submission.refresh();
    }
  }

  void _promptFailed(
    SessionSubmission submission,
    _PendingPrompt pending,
    NodeException error,
  ) {
    if (pending.accepted) return;
    if (!error.outcomeUnknown) submission._localPrompts.remove(pending);
    if (identical(submission._activePrompt, pending)) {
      submission.unknown = error.outcomeUnknown;
      if (!error.outcomeUnknown) {
        submission.cursor = null;
        submission._activePrompt = null;
      }
    } else if (error.outcomeUnknown) {
      // A fast settlement may arrive before the failed HTTP response.
      submission
        ..cursor = pending.cursor
        ..unknown = true
        .._activePrompt = pending;
    }
  }

  void _submissionFinished(SessionSubmission submission) {
    submission.sending = false;
    submission.refresh();
    if (mounted) _scheduleReadback();
  }

  _PendingPrompt _showSentPrompt(String text, {bool hasImage = false}) {
    final transcript = _transcript!;
    _readbackGeneration = null;
    final pending = _PendingPrompt(
      ChatMessage.pendingPrompt(text, hasImage: hasImage),
      transcript,
    );
    setState(() {
      _actionError = null;
      _submission
        ..sending = true
        ..cursor = transcript.cursor
        ..unknown = false
        .._activePrompt = pending
        .._localPrompts.add(pending);
    });
    _scrollToEnd();
    return pending;
  }

  void _reconcilePrompts(Transcript transcript) {
    final submission = _submission;
    final claimed = <ChatMessage>{};
    final queued = submission._queuedPrompt;
    if (queued != null &&
        transcript.cursor > queued.cursor &&
        queued.takeEcho(transcript, claimed)) {
      _finishQueueReceipt(queued, confirmed: true);
    }
    final prompts = submission._localPrompts;
    // Prefer the latest submission when several prompts have the same text.
    for (var index = prompts.length - 1; index >= 0; index--) {
      final prompt = prompts[index];
      if (transcript.cursor > prompt.cursor &&
          prompt.takeEcho(transcript, claimed)) {
        prompts.removeAt(index);
        prompt.confirm();
        if (identical(submission._activePrompt, prompt)) {
          submission.unknown = false;
        }
      }
    }
  }

  bool get _waitingForReceipt =>
      !_submission.sending &&
      (_submission.cursor != null || _submission.queueOutcomeUnknown);

  bool get _canReadReceipt =>
      _waitingForReceipt &&
      (_transcript?.running != true || _submission.queueOutcomeUnknown);

  void _scheduleReadback() {
    if (!_active || !_canReadReceipt || _receiptTimer?.isActive == true) return;
    _receiptTimer = Timer(const Duration(seconds: 1), () {
      if (mounted && _active && _canReadReceipt && _caughtUp) {
        unawaited(_sync());
      }
    });
  }

  bool get _idleForReadback =>
      _canReadState &&
      _transcript?.running == false &&
      _transcript!.dialogs.isEmpty &&
      activeSessionStatusLabel(_runtimeStatus) == null;

  void _checkReadback() {
    if (!_caughtUp || !_waitingForReceipt) return;
    if (_readbackGeneration != _generation) {
      _scheduleReadback();
      return;
    }
    final transcript = _transcript!;
    final idle = _idleForReadback;
    final start = _submission.cursor;
    if (idle && start != null && transcript.cursor < start) {
      _scheduleReadback();
      return;
    }
    if (idle && start != null) {
      setState(() {
        final pending = _submission._activePrompt;
        if (_submission.unknown && pending != null && !pending.accepted) {
          _submission._localPrompts.remove(pending);
          pending.finishWithoutConfirmation();
          _actionError = (
            '会话记录中未找到这条消息，草稿已保留。',
            'The message was not found in the conversation. Your draft was kept.',
          );
        }
        _settled();
      });
    }
    final queued = _submission._queuedPrompt;
    if (queued == null || _readingQueueReceipt) return;
    if (_access?.commands.contains('get_queue') == true) {
      unawaited(_readQueueReceipt(queued, _generation));
    } else if (idle && transcript.cursor >= queued.cursor) {
      setState(() => _finishQueueReceipt(queued, confirmed: false));
    }
  }

  Future<void> _readQueueReceipt(_PendingPrompt queued, int generation) async {
    _readingQueueReceipt = true;
    try {
      final items = await widget.node.getQueue(_id);
      if (!_current(generation) ||
          !identical(_submission._queuedPrompt, queued)) {
        return;
      }
      final prior = _submission._priorQueueIds;
      final confirmed =
          prior != null &&
          items.any(
            (item) =>
                !prior.contains(item.entryId) &&
                item.text.trim() == queued.message.text.trim(),
          );
      // A running node can consume an item between the snapshot and this read.
      // Wait for its turn to settle so a user-message echo can still confirm it.
      if (confirmed ||
          (_caughtUp &&
              _idleForReadback &&
              _transcript!.cursor >= queued.cursor)) {
        setState(() => _finishQueueReceipt(queued, confirmed: confirmed));
      }
    } on NodeException catch (error) {
      if (!_current(generation)) return;
      if (error.authorizationLost) {
        widget.authorizationLost();
      } else {
        _scheduleReadback();
      }
    } finally {
      _readingQueueReceipt = false;
      if (mounted && generation != _generation) _checkReadback();
    }
  }

  void _finishQueueReceipt(_PendingPrompt queued, {required bool confirmed}) {
    _submission
      .._queuedPrompt = null
      .._priorQueueIds = null;
    if (confirmed) {
      queued.confirm();
    } else {
      final hasDraft = queued.consumeDraft != null;
      queued.finishWithoutConfirmation();
      if (hasDraft) {
        _actionError = (
          '未找到这条排队消息，草稿已保留。',
          'The queued message was not found. Your draft was kept.',
        );
      }
    }
    _queueUpdates.value++;
    _schedulePendingWork();
  }

  bool get _canAbort =>
      _caughtUp &&
      _transcript?.running == true &&
      _access?.commands.contains('abort') == true &&
      !_stopping &&
      !_cancelRequested;

  Future<void> _abort() async {
    if (!_canAbort) return;
    final settled = _transcript?.settlementCount;
    setState(() {
      _stopping = true;
      _actionError = null;
    });
    try {
      if (_access?.commands.contains('get_queue') == true) {
        final recovery = await widget.node.abortWithQueueRecovery(_id);
        final restored = recovery.prependTo(_submission.draft);
        _submission._reclaimedImages.addAll(
          recovery.messages.expand((message) => message.images),
        );
        _submission.changeDraft(restored);
        if (_submission._reclaimedImages.isNotEmpty) {
          await _restoreReclaimedImages();
        }
        if (mounted) _queueUpdates.value++;
      } else {
        await widget.node.abort(_id);
      }
      if (mounted &&
          _transcript?.running == true &&
          _transcript?.settlementCount == settled) {
        setState(() => _cancelRequested = true);
        _reportSessionStatus();
      }
    } on NodeException catch (error) {
      _actionFailed(error);
      if (mounted && error.outcomeUnknown) unawaited(_sync());
    } finally {
      if (mounted) {
        setState(() => _stopping = false);
        _schedulePendingWork();
      }
    }
  }

  Future<void> _restoreReclaimedImages() async {
    final submission = _submission;
    if (submission._readingAttachments || submission._reclaimedImages.isEmpty) {
      return;
    }
    final previousCount = submission._reclaimedImages.length;
    await _loadAttachments(() async {
      final attachments = <DraftAttachment>[];
      final recovered = submission._reclaimedImages
          .take(previousCount)
          .toList();
      for (final (index, image) in recovered.indexed) {
        final extension = switch (image.mediaType) {
          'image/png' => 'png',
          'image/jpeg' => 'jpg',
          _ => throw const DraftAttachmentException(
            '此设备无法将退回的图片加入附件。',
            'This device could not attach the returned image.',
          ),
        };
        if (image.data.length > 1398104) {
          throw const DraftAttachmentException(
            '退回的图片超过单张图片 1 MiB 上限。',
            'The returned image exceeds the 1 MiB per-image limit.',
          );
        }
        final attachment = await DraftAttachment.fromBytes(
          '退回的图片 ${index + 1}.$extension',
          base64Decode(image.data),
          englishName: 'Returned image ${index + 1}.$extension',
        );
        if (attachment.mime != image.mediaType) {
          throw const DraftAttachmentException(
            '退回的图片格式有误。',
            'The returned image has an invalid format.',
          );
        }
        attachments.add(attachment);
      }
      DraftAttachment.validateCount([
        ...submission._attachments,
        ...attachments,
      ]);
      submission._reclaimedImages.removeRange(0, previousCount);
      return attachments;
    });
  }

  Future<void> _respond(
    PendingDialog dialog, {
    Object? value,
    bool cancelled = false,
  }) async {
    if (_dialogRequest != null ||
        !_caughtUp ||
        _access?.dialogReply != true ||
        _transcript?.dialogs.any((item) => item.id == dialog.id) != true) {
      return;
    }
    setState(() {
      _dialogRequest = dialog.id;
      _actionError = null;
    });
    try {
      await widget.node.respondToDialog(
        _id,
        dialog.id,
        value: value,
        cancelled: cancelled,
      );
      if (mounted) await _sync();
    } on NodeException catch (error) {
      _actionFailed(error);
      if (mounted && error.outcomeUnknown) await _sync();
    } finally {
      if (mounted) setState(() => _dialogRequest = null);
    }
  }

  void _actionFailed(NodeException error) {
    if (!mounted) return;
    if (error.authorizationLost) {
      widget.authorizationLost();
    } else {
      setState(
        () => _actionError = error.outcomeUnknown
            ? (
                '操作结果未知。正在重新读取会话状态。',
                'The operation outcome is unknown. Refreshing the session state.',
              )
            : workNodeErrorTranslation(error),
      );
    }
  }

  bool get _awayFromLatest {
    if (_historyAnchor != null) return true;
    return _scroll.hasClients &&
        _scroll.position.extentBefore >= _latestDistance;
  }

  void _updateLatestShortcut() {
    if (!mounted) return;
    final showLatest = _awayFromLatest;
    if (showLatest != _showLatest) setState(() => _showLatest = showLatest);
  }

  void _scrollToEnd() {
    WidgetsBinding.instance.addPostFrameCallback((_) => _jumpToLatest());
  }

  void _jumpToLatest() {
    if (!mounted || !_scroll.hasClients) return;
    _toolExpansion = null;
    if (_historyAnchor != null) {
      setState(() {
        _historyAnchor = null;
        _showLatest = false;
      });
    } else {
      _scroll.jumpTo(_scroll.position.minScrollExtent);
    }
  }

  void _returnToLatest() {
    if (!mounted) return;
    setState(() => _historyLatestRevision++);
    _jumpToLatest();
  }

  void _enterReading() {
    final route = ModalRoute.of(context);
    if (_reading || route == null) return;
    FocusManager.instance.primaryFocus?.unfocus();
    final entry = LocalHistoryEntry(
      impliesAppBarDismissal: false,
      onRemove: () {
        if (!mounted || !_reading) return;
        setState(() => _readingEntry = null);
        unawaited(_setReadingSystemUi(false));
      },
    );
    route.addLocalHistoryEntry(entry);
    setState(() => _readingEntry = entry);
    unawaited(_setReadingSystemUi(true));
  }

  Future<void> _setReadingSystemUi(bool enabled) async {
    try {
      if (Platform.isAndroid) {
        await _readingChannel.invokeMethod<void>('set', enabled);
      } else if (Platform.isIOS) {
        await SystemChrome.setEnabledSystemUIMode(
          enabled ? SystemUiMode.immersiveSticky : SystemUiMode.edgeToEdge,
        );
      }
    } on MissingPluginException {
      // The in-app reading layout also works without a native channel.
    } on PlatformException {
      // Keep reading available when system overlays cannot be changed.
    }
  }

  Future<void> _searchMessages() async {
    final transcript = _transcript;
    if (transcript == null) return;
    final messages = transcript.messages.reversed
        .where((message) => !message.isTool)
        .toList();
    String query = '';
    ChatMessage? selected;
    await showWorkPanel<void>(
      context,
      title: '搜索消息',
      englishTitle: 'Search messages',
      avoidKeyboard: true,
      builder: (context) => StatefulBuilder(
        builder: (context, setPanelState) {
          final pattern = RegExp(
            RegExp.escape(query),
            caseSensitive: false,
            unicode: true,
          );
          final matches = <(ChatMessage, String)>[];
          if (query.isNotEmpty && selected == null) {
            for (final message in messages) {
              final text = message.text;
              final match = pattern.firstMatch(text);
              if (match == null) continue;
              matches.add((message, _messageExcerpt(text, match.start)));
              if (matches.length == 31) break;
            }
          }
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              TextField(
                autofocus: true,
                contextMenuBuilder: workEditableMenu,
                decoration: InputDecoration(
                  labelText: context.tr('关键词', 'Keyword'),
                ),
                onChanged: (value) => setPanelState(() {
                  query = value.trim();
                  selected = null;
                }),
              ),
              const SizedBox(height: 8),
              if (selected case final message?) ...[
                Align(
                  alignment: AlignmentDirectional.centerStart,
                  child: TextButton.icon(
                    onPressed: () => setPanelState(() => selected = null),
                    icon: const Icon(LucideIcons300.arrowLeftDir, size: 16),
                    label: Text(context.tr('返回搜索结果', 'Back to search results')),
                  ),
                ),
                ChatMessageTile(
                  message: message,
                  synthesizeReply: widget.node.synthesizeReply,
                  openProjectLink: widget.openProjectLink,
                ),
              ] else ...[
                Semantics(
                  liveRegion: true,
                  child: Text(
                    query.isNotEmpty && matches.isEmpty
                        ? context.tr(
                            '已加载的消息中没有匹配结果。',
                            'No matches in the loaded messages.',
                          )
                        : context.tr('搜索已加载的消息', 'Search loaded messages'),
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                ),
                for (final (message, excerpt) in matches.take(30))
                  WorkPanelAction(
                    icon: LucideIcons300.messageSquare,
                    label: excerpt,
                    description: message.role == 'user'
                        ? context.tr('你', 'You')
                        : context.tr('回复', 'Reply'),
                    onPressed: () {
                      FocusScope.of(context).unfocus();
                      setPanelState(() => selected = message);
                      Scrollable.maybeOf(context)?.position.jumpTo(0);
                    },
                  ),
                if (matches.length > 30)
                  Text(
                    context.tr(
                      '仅显示最近 30 条结果，请缩小搜索范围。',
                      'Only the 30 most recent results are shown. Narrow your search for more specific results.',
                    ),
                  ),
              ],
            ],
          );
        },
      ),
    );
  }

  String _messageExcerpt(String text, int matchStart) {
    var start = (matchStart - 32).clamp(0, text.length - 1);
    if (text.codeUnitAt(start) & 0xfc00 == 0xdc00) start++;
    final runes = text.substring(start).runes.take(151).toList();
    final excerpt = String.fromCharCodes(runes.take(150))
        .replaceAll(RegExp(r'\s+'), ' ')
        .trim();
    return '${start == 0 ? '' : '…'}$excerpt${runes.length > 150 ? '…' : ''}';
  }

  bool get _hasNativeHistory =>
      _access?.commands.containsAll(const {
        'get_message_summaries',
        'get_message_window',
      }) ==
      true;

  bool get _canOpenEarlierMessages =>
      !_loading &&
      _limit < 2000 &&
      _access?.snapshotLimit == true &&
      _transcript?.hasMore == true;

  bool _onTimelineScroll(ScrollNotification notification) {
    if (notification.depth != 0 || _correctingToolExpansion) return false;
    if (notification is UserScrollNotification &&
        notification.direction != ScrollDirection.idle) {
      _toolExpansion = null;
    }
    if (_earlierScheduled || !_canOpenEarlierMessages) {
      return false;
    }
    final delta = switch (notification) {
      ScrollUpdateNotification(:final scrollDelta) => scrollDelta ?? 0.0,
      OverscrollNotification(:final overscroll) => overscroll,
      _ => 0.0,
    };
    final metrics = notification.metrics;
    // The latest-first list is reversed. A timeline centered on a selected
    // question uses the opposite scroll direction for older messages.
    final approachingHistory = switch (metrics.axisDirection) {
      AxisDirection.up => delta > 0 && metrics.extentAfter <= 48,
      AxisDirection.down => delta < 0 && metrics.extentBefore <= 48,
      _ => false,
    };
    if (approachingHistory) {
      _earlierScheduled = true;
      final generation = _generation;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        _earlierScheduled = false;
        if (_current(generation)) unawaited(_openEarlierMessages());
      });
    }
    return false;
  }

  void _keepToolHeader(BuildContext tileContext, bool expanded) {
    if (!_scroll.hasClients) return;
    final tile = tileContext.findRenderObject();
    final viewport = RenderAbstractViewport.maybeOf(tile);
    if (tile is! RenderBox || viewport == null) return;
    final position = _scroll.position;
    final top = tile.localToGlobal(Offset.zero, ancestor: viewport).dy;
    // Give the newly opened detail some room if its header is near the bottom.
    final target = expanded
        ? top.clamp(
            0.0,
            (position.viewportDimension - tile.size.height - 88).clamp(
              0.0,
              position.viewportDimension,
            ),
          )
        : top;
    final expansion = _toolExpansion = Object();
    // The reversed timeline grows from the bottom. Restore the header once
    // the new row height is known so details appear below it.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || _toolExpansion != expansion) return;
      _toolExpansion = null;
      if (!tile.attached ||
          !viewport.attached ||
          !_scroll.hasClients ||
          _scroll.position != position) {
        return;
      }
      final current = tile.localToGlobal(Offset.zero, ancestor: viewport).dy;
      final delta = position.axisDirection == AxisDirection.up
          ? target - current
          : current - target;
      final next = (position.pixels + delta).clamp(
        position.minScrollExtent,
        position.maxScrollExtent,
      );
      if ((next - position.pixels).abs() <= 0.5) return;
      _correctingToolExpansion = true;
      try {
        position.jumpTo(next);
      } finally {
        _correctingToolExpansion = false;
      }
    });
  }

  Future<void> _openEarlierMessages() async {
    if (!_canOpenEarlierMessages) return;
    _limit = (_limit + 100).clamp(80, 2000);
    await _sync();
  }

  Future<void> _loadHistoryMarks(String? oldestLoaded) async {
    if (_loading || _loadingHistoryMarks) return;
    if (!_hasNativeHistory || _historyUnavailable) {
      await _openEarlierMessages();
      return;
    }
    _loadingHistoryMarks = true;
    try {
      var leaf = _historyLeaf;
      var before = _historyBefore;
      var latestQuestions = const <QuestionSummary>[];
      if (leaf == null) {
        final latest = await widget.node.questionSummaries(_id);
        if (!mounted) return;
        leaf = latest.leafId;
        if (leaf == null || latest.nextBeforeId == null) {
          setState(() {
            _olderQuestions.addAll(latest.questions);
            _historyLeaf = leaf;
            _historyEnd = true;
          });
          return;
        }
        final known = latest.questions.any(
          (question) => question.entryId == oldestLoaded,
        );
        if (oldestLoaded == null || known) {
          latestQuestions = latest.questions;
        }
        before = oldestLoaded ?? latest.nextBeforeId;
      }
      final page = await widget.node.questionSummaries(
        _id,
        leafId: leaf,
        beforeId: before,
      );
      if (!mounted) return;
      setState(() {
        _olderQuestions.addAll(latestQuestions);
        final seen = _olderQuestions
            .map((question) => question.entryId)
            .toSet();
        _olderQuestions.insertAll(
          0,
          page.questions.where((question) => seen.add(question.entryId)),
        );
        _historyLeaf = leaf;
        _historyBefore = page.nextBeforeId;
        _historyEnd = page.nextBeforeId == null;
      });
    } on NodeException catch (error) {
      if (!mounted) return;
      if (error.status == 404 || error.status == 501) {
        _historyUnavailable = true;
        await _openEarlierMessages();
        if (mounted) setState(() {});
      } else {
        if (error.status == 409) {
          setState(() {
            _olderQuestions.clear();
            _historyLeaf = _historyBefore = null;
            _historyEnd = false;
          });
        }
        _actionFailed(error);
      }
    } finally {
      _loadingHistoryMarks = false;
    }
  }

  Future<void> _showQuestionHistory({
    ({String entryId, String leafId})? initialQuestion,
  }) => showQuestionHistory(
    context,
    node: widget.node,
    sessionId: _id,
    nativeHistory: _hasNativeHistory,
    initialQuestion: initialQuestion,
    onReturnToLatest: initialQuestion == null ? null : _returnToLatest,
    messages: List.of(_transcript?.messages ?? const []),
    authorizationLost: widget.authorizationLost,
    openProjectLink: widget.openProjectLink,
    forkFromQuestion: widget.forkFromQuestion,
  );

  bool get _canMutateQueue =>
      mounted &&
      _caughtUp &&
      !_stopping &&
      !_cancelRequested &&
      !_submission.sending &&
      !_submission.queueOutcomeUnknown &&
      !_submission.unknown;

  Widget _queuePanel(double maxListHeight) {
    final submission = _submission;
    final commands = _access?.commands ?? const <String>{};
    return MessageQueuePanel(
      node: widget.node,
      sessionId: _id,
      commands: commands,
      canMutate: () => _canMutateQueue,
      prioritize: submission._prioritize,
      removePriority: submission._removePriority,
      keepCopy: submission._keepQueueCopy,
      priority: submission._priorityQueue,
      prioritySending: submission.sending,
      restoreDraft: submission._restoreQueuedDraft,
      authorizationLost: widget.authorizationLost,
      updates: _queueUpdates,
      maxListHeight: maxListHeight,
      pendingResume: _pendingResume && commands.contains('resume_pending'),
      resume: _canResumeQueue ? _resumeQueue : null,
    );
  }

  bool get _hasRuntime => _access?.commands.contains('get_state') == true;

  Future<void> _refreshRuntimeSummary() async {
    if (!_hasRuntime || _submission._writingRuntimeChoice) return;
    final generation = _generation;
    final revision = ++_runtimeRevision;
    try {
      final summary = await widget.node.runtimeSummary(_id);
      if (_current(generation) && revision == _runtimeRevision) {
        setState(() => _runtimeSummary = summary);
      }
    } on NodeException catch (error) {
      if (_current(generation) && error.authorizationLost) {
        widget.authorizationLost();
      }
    }
  }

  Future<void> _refreshRuntimeModels(int generation) async {
    try {
      final models = await widget.node.runtimeModels(_id);
      if (!_current(generation)) return;
      setState(() {
        _runtimeModelNames = {
          for (final model in models) (model.provider, model.id): model.name,
        };
      });
    } on NodeException catch (error) {
      if (_current(generation) && error.authorizationLost) {
        widget.authorizationLost();
      }
    }
  }

  bool get _canChooseRuntime =>
      mounted &&
      _caughtUp &&
      _hasRuntime &&
      !_submission._writingRuntimeChoice &&
      _submission._unverifiedRuntimeChoice == null;

  bool get _canChangeRuntime =>
      mounted &&
      _caughtUp &&
      !_stopping &&
      !_cancelRequested &&
      _idleForReadback &&
      !_submission.sending &&
      !_submission.queueOutcomeUnknown &&
      _submission.cursor == null;

  bool get _canApplyRuntime => _canChooseRuntime && _canChangeRuntime;

  void _chooseRuntime(RuntimeChoice choice) {
    if (!_canChooseRuntime || !choice.picker.supportedBy(_access?.commands)) {
      return;
    }
    final choices = _submission._runtimeChoices;
    final modelPending =
        choice is ThinkingChoice && choices.containsKey(RuntimePicker.model);
    if (!modelPending && choice.matches(_runtimeSummary)) {
      choices.remove(choice.picker);
    } else {
      choices[choice.picker] = choice;
    }
    _submission._runtimeNotice = null;
    _submission.refresh();
  }

  void _discardRuntimeChoices() {
    if (_submission._writingRuntimeChoice) return;
    _submission._runtimeChoices.clear();
    _submission._unverifiedRuntimeChoice = null;
    _submission._runtimeNotice = null;
    _submission.refresh();
  }

  Future<void> _applyRuntimeChoice() async {
    if (!_canApplyRuntime) return;
    final choices = _submission._runtimeChoices;
    final choice =
        choices[RuntimePicker.model] ?? choices[RuntimePicker.thinking];
    if (choice == null) return;
    if (!choice.picker.supportedBy(_access?.commands)) {
      _rejectRuntimeChoice((
        '节点已不支持所选设置。',
        'The node no longer supports the selected setting.',
      ));
      _submission.refresh();
      return;
    }
    if (choice.matches(_runtimeSummary)) {
      choices.remove(choice.picker);
      _submission.refresh();
      return;
    }
    await _updateRuntimeChoice(choice, write: true);
  }

  void _rejectRuntimeChoice((String, String) notice) {
    final submission = _submission;
    submission._runtimeChoices.clear();
    submission._runtimeNotice = notice;
    for (final message in submission._priorityQueue) {
      if (message.stage == PriorityMessageStage.waiting) {
        message.stage = PriorityMessageStage.paused;
      }
    }
  }

  Future<void> _updateRuntimeChoice(
    RuntimeChoice choice, {
    required bool write,
  }) async {
    final submission = _submission;
    if (submission._writingRuntimeChoice) return;
    final node = widget.node;
    final id = _id;
    submission._writingRuntimeChoice = true;
    submission._runtimeNotice = null;
    _runtimeRevision++;
    submission.refresh();
    try {
      if (write) {
        try {
          await choice.apply(node, id);
        } on NodeException catch (error) {
          if (!error.outcomeUnknown) {
            _rejectRuntimeChoice(workNodeErrorTranslation(error));
            if (mounted && error.authorizationLost) widget.authorizationLost();
            return;
          }
        }
        submission._runtimeChoices.remove(choice.picker);
        submission._unverifiedRuntimeChoice = choice;
      }
      final summary = await node.runtimeSummary(id);
      if (mounted) setState(() => _runtimeSummary = summary);
      if (choice.matches(summary)) submission._unverifiedRuntimeChoice = null;
    } on NodeException catch (error) {
      if (mounted && error.authorizationLost) widget.authorizationLost();
    } finally {
      submission._writingRuntimeChoice = false;
      submission.refresh();
    }
  }

  Future<void> _showRuntime([RuntimePicker? picker]) {
    stopAutoRead(sessionId: _id);
    return showRuntimePanel(
      context,
      node: widget.node,
      sessionId: _id,
      commands: _access?.commands ?? const {},
      canWrite: () => _canChangeRuntime && !_submission._runtimeBlocksSend,
      canChoose: () => _canChooseRuntime,
      choose: _chooseRuntime,
      pendingChoices: Map.unmodifiable(_submission._runtimeChoices),
      discardPending: _discardRuntimeChoices,
      authorizationLost: widget.authorizationLost,
      changed: () => unawaited(_refreshRuntimeSummary()),
      lastCompactionSummary: _transcript?.latestCompactionSummary,
      picker: picker,
    );
  }

  Future<Uint8List> _projectImage(String path) async {
    try {
      return await widget.node.projectImage(widget.session.projectId!, path);
    } on NodeException catch (error) {
      if (mounted && error.authorizationLost) widget.authorizationLost();
      rethrow;
    }
  }

  Future<void> _showTrace() => showExecutionTrace(context, _trace);

  Future<void> _showTools() async {
    await showWorkPanel<void>(
      context,
      title: '工具记录',
      englishTitle: 'Tool history',
      builder: (context) => ListenableBuilder(
        listenable: Listenable.merge([_toolUpdates, _trace]),
        builder: (context, _) {
          final tools = _transcript!.messages.reversed.where(
            (entry) => entry.isTool,
          );
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              for (final tool in tools.take(50))
                ChatMessageTile(
                  key: ValueKey(tool.id),
                  message: tool,
                  durationLabel: _trace.toolDurationLabel(
                    tool.id,
                    context: context,
                  ),
                  compactDurationLabel: _trace
                      .toolDuration(tool.id)
                      ?.elapsed
                      .compactToolTime,
                ),
              if (tools.isEmpty)
                Padding(
                  padding: const EdgeInsets.all(12),
                  child: Text(
                    context.tr(
                      '当前加载的会话记录暂无工具调用。',
                      'There are no tool calls in the loaded conversation history.',
                    ),
                  ),
                ),
              if (tools.length > 50)
                Padding(
                  padding: const EdgeInsets.all(12),
                  child: Text(
                    context.tr(
                      '这里显示最近 50 条工具记录，更早的记录可在会话中查看。',
                      'Showing the 50 most recent tool calls. See the conversation for earlier calls.',
                    ),
                  ),
                ),
            ],
          );
        },
      ),
    );
  }

  Future<void> _showSessionNode() => showDialog<void>(
    context: context,
    barrierColor: Colors.transparent,
    builder: (context) => Dialog(
      alignment: AlignmentDirectional.topEnd,
      insetPadding: const EdgeInsets.fromLTRB(12, 56, 12, 12),
      constraints: const BoxConstraints(maxWidth: 340),
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(16),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              context.tr('会话节点', 'Session node'),
              style: Theme.of(context).textTheme.titleMedium,
            ),
            const SizedBox(height: 12),
            Text(context.tr('节点地址', 'Node address')),
            SelectableText(
              widget.node.origin.toString(),
              contextMenuBuilder: workEditableMenu,
            ),
            const SizedBox(height: 12),
            Text(context.tr('节点 ID', 'Node ID')),
            SelectableText(
              widget.node.nodeId,
              contextMenuBuilder: workEditableMenu,
            ),
          ],
        ),
      ),
    ),
  );

  Widget _footer(List<_StatusAction> actions) {
    final usage = RuntimeUsage(
      _runtimeSummary,
      recentReplies: _transcript?.recentReplyUsage ?? const [],
    );
    final theme = Theme.of(context);
    final color = theme.colorScheme.onSurfaceVariant;
    final style = theme.textTheme.labelSmall?.copyWith(color: color);
    final input = usage.input ?? usage.nativeInput;
    final output = usage.output;
    final cacheName = usage.cacheName;
    final cachePercent = usage.cachePercent;
    final tokens = usage.tokens;
    final window = usage.window;
    final contextSize = tokens == null || window == null || window <= 0
        ? context.tr('上下文用量未报告', 'Context usage was not reported')
        : context.tr(
            '上下文 ${formatRuntimeNumber(tokens)} / ${formatRuntimeNumber(window)} Token',
            'Context: ${formatRuntimeNumber(tokens)} / ${formatRuntimeNumber(window)} tokens',
          );

    Widget metric(
      IconData icon,
      String detail, {
      String? value,
      VoidCallback? onTap,
    }) {
      final content = Padding(
        padding: const EdgeInsets.symmetric(vertical: 4),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          spacing: 4,
          children: [
            Icon(icon, size: 14),
            if (value != null) Text(value, style: style, maxLines: 1),
          ],
        ),
      );
      return Tooltip(
        message: detail,
        excludeFromSemantics: true,
        child: Semantics(
          label: detail,
          button: onTap != null,
          onTap: onTap,
          excludeSemantics: true,
          child: onTap == null
              ? content
              : InkWell(
                  onTap: onTap,
                  borderRadius: workControlRadius,
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(
                      minWidth: 44,
                      minHeight: 32,
                    ),
                    child: Center(child: content),
                  ),
                ),
        ),
      );
    }

    String percent(num? value) =>
        value == null ? '—' : '${value.toStringAsFixed(0)}%';

    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16),
      child: Row(
        children: [
          for (final action in actions) _statusButton(action),
          Expanded(
            child: SingleChildScrollView(
              primary: false,
              scrollDirection: Axis.horizontal,
              child: IconTheme.merge(
                data: IconThemeData(color: color),
                child: Row(
                  spacing: 12,
                  children: [
                    metric(
                      LucideIcons300.arrowDownLeft,
                      input == null
                          ? context.tr(
                              '输入 Token 未报告',
                              'Input tokens were not reported',
                            )
                          : context.tr(
                              '输入 ${formatRuntimeNumber(input)} Token',
                              'Input: ${formatRuntimeNumber(input)} tokens',
                            ),
                      value: input == null ? '—' : _compactTokens(input),
                    ),
                    metric(
                      LucideIcons300.arrowUpRight,
                      output == null
                          ? context.tr(
                              '输出 Token 未报告',
                              'Output tokens were not reported',
                            )
                          : context.tr(
                              '输出 ${formatRuntimeNumber(output)} Token',
                              'Output: ${formatRuntimeNumber(output)} tokens',
                            ),
                      value: output == null ? '—' : _compactTokens(output),
                    ),
                    metric(
                      LucideIcons300.database,
                      [
                        cacheName == null
                            ? context.tr(
                                '节点未报告缓存名称',
                                'The node did not report a cache name',
                              )
                            : context.tr('缓存 $cacheName', 'Cache: $cacheName'),
                        if (cachePercent != null)
                          context.tr(
                            '缓存命中率 ${formatRuntimeNumber(cachePercent)}%',
                            'Cache hit rate: ${formatRuntimeNumber(cachePercent)}%',
                          ),
                      ].join('\n'),
                      value: percent(cachePercent),
                    ),
                    metric(
                      LucideIcons300.chartPie,
                      usage.percent == null
                          ? contextSize
                          : '$contextSize (${percent(usage.percent)})',
                      value: percent(usage.percent),
                      onTap: _hasRuntime ? _showRuntime : null,
                    ),
                    if (_trace.latestRunDuration case final duration?)
                      metric(
                        LucideIcons300.timer,
                        '${context.tr('最近一轮耗时', 'Last run duration')} ${duration.labelFor(context: context)}',
                        value: duration.timeLabelFor(context: context),
                      ),
                  ],
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _statusButton(_StatusAction action) => Semantics(
    liveRegion: true,
    child: IconButton(
      tooltip: action.label,
      onPressed: action.run,
      icon: Icon(action.icon, size: 18),
    ),
  );

  Future<void> _showNotices(List<String> notices) => showDialog<void>(
    context: context,
    builder: (context) => WorkDialog(
      title: context.tr('会话提示', 'Conversation notices'),
      content: SelectableText(
        notices.join('\n\n'),
        contextMenuBuilder: workEditableMenu,
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: Text(context.tr('关闭', 'Close')),
        ),
      ],
    ),
  );

  @override
  Widget build(BuildContext context) {
    final transcript = _transcript;
    final dialogs = transcript?.dialogs ?? const <PendingDialog>[];
    final running = transcript?.running == true;
    final stopping =
        running &&
        (_stopping ||
            _cancelRequested ||
            _runtimeStatus == 'stopping' ||
            _runtimeStatus == 'cancelling');
    final pending = _submission.cursor != null;
    final theme = Theme.of(context);
    final scaler = MediaQuery.textScalerOf(context);
    final title = Text(
      widget.session.title,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
    );
    final viewport = MediaQuery.sizeOf(context);
    final width = viewport.width;
    final menuHeight =
        viewport.height -
        MediaQuery.viewPaddingOf(context).vertical -
        (theme.appBarTheme.toolbarHeight ?? kToolbarHeight) -
        16;
    final compactActions = width < 680 || scaler.scale(14) > 20;
    final nodeInMenu = width < 460 && widget.drawer != null;
    final sessionNodeLabel = context.tr(
      '会话节点 ${widget.node.origin.authority}',
      'Session node ${widget.node.origin.authority}',
    );
    final canSearch =
        transcript?.messages.any((message) => !message.isTool) == true;
    final hasTools =
        transcript?.messages.any((message) => message.isTool) == true;
    final hasQuestions =
        _hasNativeHistory ||
        transcript?.messages.any((message) => message.role == 'user') == true;
    final sessionStatus = _sessionStatus;
    final sessionLabel = sessionStatusLabel(sessionStatus, context: context);
    final stoppingLabel = context.tr('正在停止…', 'Stopping…');
    final runningLabel = context.tr('执行中', 'Running');
    final (status, statusIcon) = switch (sessionStatus) {
      _ when widget.node.keepsHistory && _connectionError != null => (
        context.tr('离线', 'Offline'),
        LucideIcons300.unplug,
      ),
      _ when _loading => (
        context.tr('正在同步…', 'Syncing…'),
        LucideIcons300.clock,
      ),
      _ when _connectionError != null => (
        context.tr('实时连接中断', 'Live connection interrupted'),
        LucideIcons300.unplug,
      ),
      _ when !_online && _active => (
        context.tr('正在连接…', 'Connecting…'),
        LucideIcons300.clock,
      ),
      _ when !_online => (
        context.tr('实时连接已暂停', 'Live connection paused'),
        LucideIcons300.unplug,
      ),
      _ when !_caughtUp => (
        context.tr('正在追赶会话记录…', 'Catching up on conversation history…'),
        LucideIcons300.clock,
      ),
      _ when stopping => (stoppingLabel, LucideIcons300.circleStop),
      'awaiting_input' ||
      'waiting_for_input' => (sessionLabel!, LucideIcons300.circlePause),
      'running' => (sessionLabel!, null),
      'starting' => (sessionLabel!, LucideIcons300.clock),
      'cancelling' || 'stopping' => (sessionLabel!, LucideIcons300.circleStop),
      'offline' => (sessionLabel!, LucideIcons300.unplug),
      'closed' => (sessionLabel!, LucideIcons300.circleX),
      _ when _pendingResume => (
        SessionIssue.needsResume.localizedLabel(context: context),
        LucideIcons300.circlePause,
      ),
      _ when _canContinueRun => (
        SessionIssue.interrupted.localizedLabel(context: context),
        LucideIcons300.circleAlert,
      ),
      _ when running => (runningLabel, null),
      _ when _submission.unknown || _submission.queueOutcomeUnknown => (
        context.tr('正在确认消息…', 'Checking message delivery…'),
        LucideIcons300.clock,
      ),
      _ when pending => (
        context.tr('等待节点确认', 'Waiting for node confirmation'),
        LucideIcons300.clock,
      ),
      _ => (context.tr('已连接', 'Connected'), LucideIcons300.circleCheck),
    };
    final runtimeNotice = switch (_submission) {
      _ when _submission._writingRuntimeChoice => context.tr(
        '正在提交并核对会话配置…',
        'Submitting and verifying session settings…',
      ),
      _ when _submission._unverifiedRuntimeChoice != null => context.tr(
        '配置结果待确认，请核对当前设置。',
        'The setting is unconfirmed. Check the current settings.',
      ),
      _ when _submission._runtimeChoices.isNotEmpty => context.tr(
        '配置待应用 · 会话空闲后生效',
        'Settings pending · Apply when the session is idle',
      ),
      SessionSubmission(_runtimeNotice: (final zh, final en)) => context.tr(
        zh,
        en,
      ),
      _ => null,
    };
    final notices = [
      ?runtimeNotice,
      if (!running && _runError != null) _runError!,
      if (_connectionError case final error? when !widget.node.keepsHistory)
        context.tr(error.$1, error.$2),
      if (_actionError case final error?) context.tr(error.$1, error.$2),
    ];
    final noticeLabel = context.tr('会话提示', 'Conversation notices');
    final statusActions = <_StatusAction>[
      if (_submission._unverifiedRuntimeChoice case final choice?
          when !_submission._writingRuntimeChoice) ...[
        if (_caughtUp && _hasRuntime)
          (
            label: context.tr('核对当前配置', 'Check current settings'),
            icon: LucideIcons300.refreshCw,
            run: () => _updateRuntimeChoice(choice, write: false),
          ),
        (
          label: context.tr('取消待应用设置', 'Discard pending settings'),
          icon: LucideIcons300.x,
          run: _discardRuntimeChoices,
        ),
      ],
      if (notices.isNotEmpty)
        (
          label: noticeLabel,
          icon: LucideIcons300.circleAlert,
          run: () => _showNotices(notices),
        ),
    ];
    final readingActions = [
      IconButton(
        tooltip: context.tr('退出全屏阅读', 'Exit fullscreen reading'),
        onPressed: _readingEntry?.remove,
        icon: const Icon(LucideIcons300.minimize2),
      ),
      const SizedBox(width: 4),
    ];
    return Scaffold(
      key: _scaffold,
      onDrawerChanged: (open) {
        if (open) stopAutoRead(sessionId: _id);
      },
      drawer: _reading ? null : widget.drawer,
      appBar: AppBar(
        leadingWidth: widget.drawer == null ? null : 96,
        automaticallyImplyLeading: false,
        leading: _reading
            ? null
            : Row(
                children: [
                  if (widget.drawer != null)
                    IconButton(
                      tooltip: context.tr('打开会话侧栏', 'Open session sidebar'),
                      onPressed: () => _scaffold.currentState?.openDrawer(),
                      icon: const Icon(LucideIcons300.panelLeft, size: 20),
                    ),
                  IconButton(
                    tooltip: MaterialLocalizations.of(context)
                        .backButtonTooltip,
                    onPressed: widget.close,
                    icon: const Icon(LucideIcons300.arrowLeftDir),
                  ),
                ],
              ),
        titleSpacing: _reading ? 16 : 0,
        title: _reading || widget.switchSession == null
            ? title
            : Tooltip(
                message: context.tr('切换会话', 'Switch sessions'),
                child: Semantics(
                  button: true,
                  child: InkWell(
                    onTap: widget.switchSession,
                    borderRadius: workControlRadius,
                    child: Padding(
                      padding: const EdgeInsetsDirectional.only(
                        end: 10,
                        top: 2,
                        bottom: 2,
                      ),
                      child: Row(
                        children: [
                          Flexible(child: title),
                          const SizedBox(width: 4),
                          Icon(
                            LucideIcons300.chevronsUpDown,
                            size: 15,
                            color: theme.colorScheme.onSurfaceVariant,
                          ),
                        ],
                      ),
                    ),
                  ),
                ),
              ),
        actions: _reading
            ? readingActions
            : <Widget>[
                if (!nodeInMenu)
                  IconButton(
                    tooltip: sessionNodeLabel,
                    onPressed: _showSessionNode,
                    icon: const Icon(workNodeIcon, size: 19),
                  ),
                SizedBox.square(
                  dimension: 42,
                  child: Tooltip(
                    message: status,
                    excludeFromSemantics: true,
                    child: Semantics(
                      liveRegion: true,
                      label: status,
                      child: statusIcon == null
                          ? const WorkRunningDot()
                          : Icon(statusIcon, size: 19),
                    ),
                  ),
                ),
                if (!compactActions) ...[
                  if (hasTools)
                    IconButton(
                      tooltip: context.tr('工具记录', 'Tool history'),
                      onPressed: _showTools,
                      icon: const Icon(LucideIcons300.terminal, size: 18),
                    ),
                  if (canSearch)
                    IconButton(
                      tooltip: context.tr('搜索消息', 'Search messages'),
                      onPressed: _searchMessages,
                      icon: const Icon(LucideIcons300.search, size: 18),
                    ),
                  IconButton(
                    tooltip: context.tr('重新同步', 'Resync'),
                    onPressed: _loading ? null : _sync,
                    icon: const Icon(LucideIcons300.refreshCw, size: 18),
                  ),
                ],
                IconButton(
                  tooltip: context.tr('全屏阅读', 'Fullscreen reading'),
                  onPressed: _enterReading,
                  icon: const Icon(LucideIcons300.maximize2),
                ),
                IconButton(
                  tooltip: _showHistoryRail
                      ? context.tr(
                          '隐藏历史消息导航',
                          'Hide message history navigation',
                        )
                      : context.tr(
                          '显示历史消息导航',
                          'Show message history navigation',
                        ),
                  isSelected: _showHistoryRail,
                  style: IconButton.styleFrom(
                    backgroundColor: _showHistoryRail
                        ? theme.colorScheme.surfaceContainerHighest
                        : null,
                  ),
                  onPressed: () =>
                      setState(() => _showHistoryRail = !_showHistoryRail),
                  icon: const Icon(LucideIcons300.listOrdered, size: 18),
                ),
                PopupMenuButton<VoidCallback>(
                  tooltip: context.tr('会话操作', 'Session actions'),
                  icon: const Icon(LucideIcons300.ellipsis, size: 19),
                  position: PopupMenuPosition.under,
                  offset: const Offset(0, 12),
                  constraints: BoxConstraints(
                    minWidth: 112,
                    maxWidth: 280,
                    maxHeight: menuHeight.clamp(0, double.infinity),
                  ),
                  onOpened: () => FocusScope.of(context).unfocus(),
                  onSelected: (open) => open(),
                  itemBuilder: (menuContext) {
                    PopupMenuItem<VoidCallback> shortcut(
                      IconData icon,
                      String label,
                      VoidCallback open, {
                      bool enabled = true,
                    }) => PopupMenuItem(
                      value: open,
                      enabled: enabled,
                      child: Row(
                        children: [
                          Icon(icon, size: 18),
                          const SizedBox(width: 12),
                          Flexible(child: Text(label)),
                        ],
                      ),
                    );

                    final shortcuts = [
                      if (nodeInMenu)
                        shortcut(
                          workNodeIcon,
                          sessionNodeLabel,
                          _showSessionNode,
                        ),
                      if (compactActions)
                        shortcut(
                          LucideIcons300.search,
                          menuContext.tr('搜索消息', 'Search messages'),
                          _searchMessages,
                          enabled: canSearch,
                        ),
                      if (widget.openProject case final openProject?)
                        shortcut(
                          LucideIcons300.folderOpen,
                          menuContext.tr(
                            '项目文件和变更',
                            'Project files and changes',
                          ),
                          openProject,
                        ),
                      if (hasQuestions)
                        shortcut(
                          LucideIcons300.history,
                          menuContext.tr('提问历史', 'Question history'),
                          _showQuestionHistory,
                        ),
                      if (transcript != null)
                        shortcut(
                          LucideIcons300.activity,
                          menuContext.tr('执行轨迹', 'Execution trace'),
                          _showTrace,
                        ),
                      if (compactActions)
                        shortcut(
                          LucideIcons300.terminal,
                          menuContext.tr('工具记录', 'Tool history'),
                          _showTools,
                          enabled: hasTools,
                        ),
                      if (compactActions)
                        shortcut(
                          LucideIcons300.refreshCw,
                          menuContext.tr('重新同步', 'Resync'),
                          _sync,
                          enabled: !_loading,
                        ),
                    ];
                    return [
                      ...shortcuts,
                      if (shortcuts.isNotEmpty) const PopupMenuDivider(),
                      shortcut(
                        LucideIcons300.settings,
                        menuContext.tr('设置', 'Settings'),
                        widget.showSettings ?? () => showWorkSettings(context),
                      ),
                    ];
                  },
                ),
                const SizedBox(width: 4),
              ],
      ),
      body: SafeArea(
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 760),
            child: LayoutBuilder(
              builder: (context, constraints) {
                final tight = constraints.maxHeight < 180;
                return Column(
                  children: [
                    if (_connectionError != null && !tight)
                      _offlineNotice()
                    else if (_loading && transcript != null)
                      const LinearProgressIndicator(),
                    Expanded(
                      child: Stack(
                        fit: StackFit.expand,
                        children: [
                          NotificationListener<ScrollMetricsNotification>(
                            onNotification: (notification) {
                              if (notification.depth == 0) {
                                _updateLatestShortcut();
                              }
                              return false;
                            },
                            child: _timeline(transcript, dialogs, tight: tight),
                          ),
                          if (_showLatest &&
                              (_submission._localPrompts.isNotEmpty ||
                                  transcript?.messages.isNotEmpty == true ||
                                  dialogs.isNotEmpty ||
                                  transcript?.hasMore == true))
                            PositionedDirectional(
                              end: 18,
                              bottom: 8,
                              child: IconButton.filledTonal(
                                tooltip: context.tr(
                                  '回到最新消息',
                                  'Jump to latest messages',
                                ),
                                onPressed: _returnToLatest,
                                icon: const Icon(
                                  LucideIcons300.arrowDown,
                                  size: 18,
                                ),
                              ),
                            ),
                        ],
                      ),
                    ),
                    if (!tight &&
                        !_reading &&
                        _connectionError == null &&
                        (stopping || running && dialogs.isEmpty))
                      Padding(
                        padding: const EdgeInsetsDirectional.only(
                          start: 18,
                          bottom: 4,
                        ),
                        child: Align(
                          alignment: AlignmentDirectional.centerStart,
                          child: _ExecutionWaiting(
                            label: stopping ? stoppingLabel : runningLabel,
                            stopping: stopping,
                          ),
                        ),
                      ),
                    if (!_reading &&
                        !tight &&
                        _submission._runtimeBlocksSend &&
                        runtimeNotice != null)
                      Padding(
                        padding: const EdgeInsetsDirectional.fromSTEB(
                          18,
                          0,
                          18,
                          4,
                        ),
                        child: Semantics(
                          liveRegion: true,
                          child: Text(
                            runtimeNotice,
                            style: theme.textTheme.labelSmall,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                      ),
                    if (!_reading && !tight)
                      _queuePanel(
                        (constraints.maxHeight * 0.22).clamp(48.0, 132.0),
                      ),
                    if (!_reading)
                      _composer(
                        running,
                        constraints.maxHeight,
                        statusActions: tight ? statusActions : const [],
                      ),
                    if (!tight && !_reading) _footer(statusActions),
                  ],
                );
              },
            ),
          ),
        ),
      ),
    );
  }

  Widget _timeline(
    Transcript? transcript,
    List<PendingDialog> dialogs, {
    required bool tight,
  }) {
    if (transcript == null) {
      return Center(
        child: _loading
            ? const CircularProgressIndicator()
            : Text(
                context.tr(
                  '会话记录暂时无法读取。',
                  'Conversation history is temporarily unavailable.',
                ),
              ),
      );
    }
    final rows = transcript.displayRows;
    var unanchored = 0;
    for (final pending in _submission._localPrompts.reversed) {
      final anchor = pending.anchor;
      final anchorIndex = anchor == null
          ? -1
          : rows.lastIndexWhere((row) => pending.isAnchor(row.message));
      rows.insert(
        anchor == null
            ? 0
            : anchorIndex < 0
            ? rows.length - unanchored++
            : anchorIndex + 1,
        (message: pending.message, previousTodoUpdates: []),
      );
    }
    final hasMore = transcript.hasMore;
    if (rows.isEmpty && dialogs.isEmpty && !hasMore) {
      return Center(
        child: Text(
          context.tr('此会话暂无消息', 'There are no messages in this session'),
        ),
      );
    }
    final items = <({Key key, WidgetBuilder builder})>[];
    final questions = <HistoryMark>[];
    final loadedIds = <String>{};
    void addRow(TranscriptRow row, {bool nested = false}) {
      final message = row.message;
      final key = ValueKey((
        message.role,
        message.role == 'compaction' ? message : message.id ?? message,
      ));
      if (message.role == 'user') {
        if (message.id case final id?) loadedIds.add(id);
        final text = message
            .textFor(context: context)
            .replaceAll(RegExp(r'\s+'), ' ')
            .trim();
        questions.add((
          id: key,
          preview: text.isEmpty
              ? context.tr('用户消息', 'User message')
              : _messageExcerpt(text, 0),
        ));
      }
      items.add((
        key: key,
        builder: (context) {
          final tile = ChatMessageTile(
            message: message,
            synthesizeReply: widget.node.synthesizeReply,
            openProjectLink: widget.openProjectLink,
            loadProjectImage: _loadProjectImage,
            durationLabel: _trace.toolDurationLabel(
              message.id,
              context: context,
            ),
            compactDurationLabel: _trace
                .toolDuration(message.id)
                ?.elapsed
                .compactToolTime,
            earlierTodoUpdates: row.previousTodoUpdates,
            onToolExpansionChanged: _keepToolHeader,
          );
          return nested
              ? Padding(
                  padding: const EdgeInsetsDirectional.only(start: 12),
                  child: tile,
                )
              : tile;
        },
      ));
    }

    if (hasMore) {
      items.add((
        key: const ValueKey('earlier-messages'),
        builder: (context) => Align(
          child: TextButton.icon(
            onPressed: _canOpenEarlierMessages ? _openEarlierMessages : null,
            icon: const Icon(LucideIcons300.history),
            label: Text(
              _limit >= 2000
                  ? context.tr(
                      '已达可加载的历史上限',
                      'Reached the conversation history limit',
                    )
                  : context.tr('加载更早的消息', 'Load earlier messages'),
            ),
          ),
        ),
      ));
    }
    if (widget.aggregateTools) {
      for (final group in transcriptActivityGroups(rows)) {
        if (group.length == 1) {
          addRow(group.single);
          continue;
        }
        final first = group.first;
        final id = (first.previousTodoUpdates.firstOrNull ?? first.message).id!;
        final calls = [
          for (final row in group)
            ...row.previousTodoUpdates.followedBy([row.message]),
        ];
        final open = _submission._activityOverrides[id] ?? false;
        items.add((
          key: ValueKey(('activity', id)),
          builder: (_) => Builder(
            builder: (context) => _activityHeader(
              tools: calls,
              open: open,
              onTap: () {
                _keepToolHeader(context, !open);
                setState(() => _submission._activityOverrides[id] = !open);
              },
            ),
          ),
        ));
        if (open) {
          for (final row in group) {
            addRow(row, nested: true);
          }
        }
      }
    } else {
      for (final row in rows) {
        addRow(row);
      }
    }
    for (final dialog in dialogs) {
      items.add((
        key: ValueKey(('dialog', dialog.id)),
        builder: (_) => _QuestionCard(
          dialog: dialog,
          enabled:
              _caughtUp &&
              _access?.dialogReply == true &&
              _dialogRequest == null,
          answer: (value) => _respond(dialog, value: value),
          cancel: () => _respond(dialog, cancelled: true),
        ),
      ));
    }
    final indices = {
      for (final (index, item) in items.indexed) item.key: index,
    };
    final anchor = indices[_historyAnchor];
    final marks = [
      for (final question in _olderQuestions)
        if (!loadedIds.contains(question.entryId))
          (
            id: question.entryId,
            preview: question.preview.isEmpty
                ? context.tr('图片附件', 'Image attachment')
                : question.preview,
          ),
      ...questions,
    ];
    final canLoadEarlier =
        hasMore &&
        (_hasNativeHistory && !_historyUnavailable
            ? !_historyEnd
            : _limit < 2000 && _access?.snapshotLimit == true);
    final showRail =
        !_reading && _showHistoryRail && (marks.isNotEmpty || canLoadEarlier);
    final padding = EdgeInsetsDirectional.fromSTEB(
      showRail ? ConversationHistoryRail.width : 18,
      tight ? 4 : 18,
      18,
      tight ? 4 : 12,
    );
    Widget row(BuildContext context, int index) {
      final item = items[index];
      return KeyedSubtree(key: item.key, child: item.builder(context));
    }

    const center = ValueKey('conversation-history-anchor');
    final historyPhysics = hasMore
        ? const AlwaysScrollableScrollPhysics()
        : null;
    final timeline = anchor == null
        ? ListView.builder(
            controller: _scroll,
            reverse: true,
            physics: historyPhysics,
            keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
            padding: padding,
            itemCount: items.length,
            findChildIndexCallback: (key) => switch (indices[key]) {
              final index? => items.length - 1 - index,
              null => null,
            },
            itemBuilder: (context, index) =>
                row(context, items.length - 1 - index),
          )
        : CustomScrollView(
            controller: _scroll,
            center: center,
            physics: historyPhysics,
            keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
            slivers: [
              SliverPadding(
                padding: padding.copyWith(bottom: 0),
                sliver: SliverList.builder(
                  itemCount: anchor,
                  findChildIndexCallback: (key) => switch (indices[key]) {
                    final index? when index < anchor => anchor - 1 - index,
                    _ => null,
                  },
                  itemBuilder: (context, index) =>
                      row(context, anchor - 1 - index),
                ),
              ),
              SliverPadding(
                key: center,
                padding: padding.copyWith(top: 0),
                sliver: SliverList.builder(
                  itemCount: items.length - anchor,
                  findChildIndexCallback: (key) => switch (indices[key]) {
                    final index? when index >= anchor => index - anchor,
                    _ => null,
                  },
                  itemBuilder: (context, index) => row(context, anchor + index),
                ),
              ),
            ],
          );
    return Stack(
      fit: StackFit.expand,
      children: [
        NotificationListener<ScrollNotification>(
          onNotification: _onTimelineScroll,
          child: timeline,
        ),
        if (showRail)
          ConversationHistoryRail(
            marks: marks,
            active: anchor == null ? questions.lastOrNull?.id : _historyAnchor,
            followingLatest: anchor == null,
            latestRevision: _historyLatestRevision,
            loadEarlier: canLoadEarlier
                ? () => _loadHistoryMarks(loadedIds.firstOrNull)
                : null,
            onSelect: (mark) {
              if (mark.id case final Key key) {
                if (_scroll.hasClients) _scroll.jumpTo(0);
                setState(() {
                  _historyAnchor = key;
                  _showLatest = true;
                });
              } else if (_historyLeaf case final leaf?) {
                unawaited(
                  _showQuestionHistory(
                    initialQuestion: (entryId: mark.id as String, leafId: leaf),
                  ),
                );
              }
            },
          ),
      ],
    );
  }

  Widget _activityHeader({
    required List<ChatMessage> tools,
    required bool open,
    required VoidCallback onTap,
  }) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final kinds = tools.map((tool) => tool.toolIcon).toSet();
    const listTools = {'ls', 'list', 'list_files', 'list_directory'};
    final categories = [
      if (kinds.contains(LucideIcons300.fileText) ||
          kinds.contains(LucideIcons300.bookOpen))
        context.tr('读取文件', 'Read files'),
      if (tools.any(
        (tool) => listTools.contains(normalizeToolName(tool.toolName)),
      ))
        context.tr('列出文件', 'List files'),
      if (tools.any(
        (tool) =>
            tool.toolIcon == LucideIcons300.search &&
            !listTools.contains(normalizeToolName(tool.toolName)),
      ))
        context.tr('搜索', 'Search'),
      if (kinds.contains(LucideIcons300.terminal))
        context.tr('运行命令', 'Run commands'),
      if (kinds.contains(LucideIcons300.pencil))
        context.tr('编辑文件', 'Edit files'),
    ];
    final attention = tools.any((tool) => tool.toolStatus == 'Failed');
    final running =
        _caughtUp &&
        _transcript?.running == true &&
        tools.any(
          (tool) =>
              tool.toolStatus == 'Running' || tool.toolStatus == 'Pending',
        );
    final durations = tools
        .map((tool) => _trace.toolDuration(tool.id))
        .nonNulls
        .toList();
    final total = durations.fold(
      Duration.zero,
      (sum, timing) => sum + timing.elapsed,
    );
    final complete = durations.length == tools.length;
    final time = durations.isEmpty ? '—' : total.compactToolTime;
    final timeLabel = durations.isEmpty
        ? context.tr('分组耗时未记录', 'Group duration unavailable')
        : complete
        ? context.tr('分组耗时 $time', 'Group duration: $time')
        : context.tr(
            '已知工具耗时 $time（部分）',
            'Known tool duration: $time (partial)',
          );
    return Material(
      color: colors.surfaceContainerLow,
      borderRadius: workControlRadius,
      child: Semantics(
        expanded: open,
        child: ListTile(
          contentPadding: const EdgeInsets.symmetric(horizontal: 8),
          minLeadingWidth: 18,
          horizontalTitleGap: 8,
          minTileHeight: 48,
          onTap: onTap,
          leading: Icon(
            kinds.length == 1 ? kinds.single : LucideIcons300.layers,
            size: 17,
            color: colors.onSurfaceVariant,
          ),
          title: Text(
            context.tr(
              '工具过程 · ${tools.length} 项',
              'Tool activity · ${tools.length}',
            ),
            style: theme.textTheme.bodySmall,
          ),
          subtitle: categories.isEmpty
              ? null
              : Text(
                  categories.join(' · '),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.textTheme.labelSmall,
                ),
          trailing: Row(
            mainAxisSize: MainAxisSize.min,
            spacing: 5,
            children: [
              if (attention)
                Tooltip(
                  message: context.tr('有未成功的工具', 'Some tools failed'),
                  child: Icon(
                    LucideIcons300.circleAlert,
                    size: 15,
                    color: colors.error,
                  ),
                )
              else if (running)
                Tooltip(
                  message: context.tr('工具运行中', 'Tools running'),
                  child: const SizedBox.square(
                    dimension: 14,
                    child: WorkRunningDot(),
                  ),
                ),
              Tooltip(
                message: timeLabel,
                child: Text(
                  durations.isNotEmpty && !complete ? '$time+' : time,
                  style: theme.textTheme.labelSmall?.copyWith(
                    color: colors.onSurfaceVariant,
                  ),
                ),
              ),
              Icon(
                open ? LucideIcons300.chevronDown : LucideIcons300.chevronRight,
                size: 17,
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _composerRuntimeButton(RuntimePicker picker) {
    final theme = Theme.of(context);
    final isModel = picker == RuntimePicker.model;
    final summary = _runtimeSummary;
    final pending =
        _submission._runtimeChoices[picker] ??
        (_submission._unverifiedRuntimeChoice?.picker == picker
            ? _submission._unverifiedRuntimeChoice
            : null);
    final label = switch (pending) {
      ModelChoice(:final model) => model.name,
      ThinkingChoice(:final level) => runtimeThinkingLabel(
        level,
        context: context,
      ),
      null =>
        isModel
            ? _runtimeModelNames[(summary?.provider, summary?.modelId)] ??
                  summary?.modelId ??
                  context.tr('模型', 'Model')
            : switch (summary?.thinkingLevel) {
                final String level => runtimeThinkingLabel(
                  level,
                  context: context,
                ),
                null => context.tr('思考', 'Thinking'),
              },
    };
    final title = picker.titleFor(context);
    return Tooltip(
      message: title,
      excludeFromSemantics: true,
      child: TextButton(
        onPressed: _canChooseRuntime ? () => _showRuntime(picker) : null,
        style: TextButton.styleFrom(
          foregroundColor: theme.colorScheme.onSurfaceVariant,
          textStyle: theme.textTheme.labelMedium,
          minimumSize: const Size(48, 48),
          padding: const EdgeInsets.symmetric(horizontal: 4),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          spacing: 4,
          children: [
            Icon(isModel ? LucideIcons300.cpu : LucideIcons300.brain, size: 15),
            Flexible(
              child: Text(
                label,
                semanticsLabel: context.tr('$title，$label', '$title, $label'),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            Icon(
              pending == null
                  ? LucideIcons300.chevronDown
                  : LucideIcons300.clock,
              size: 12,
            ),
          ],
        ),
      ),
    );
  }

  Widget _composer(
    bool running,
    double availableHeight, {
    required List<_StatusAction> statusActions,
  }) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final offline = widget.node.keepsHistory && !_caughtUp;
    final showQueue =
        !offline &&
        running &&
        !_cancelRequested &&
        !_stopping &&
        _access?.commands.contains('queue_message') == true &&
        _draft.text.trim().isNotEmpty &&
        _submission._attachments.isEmpty;
    final showAbort =
        !offline &&
        _connectionError == null &&
        running &&
        !showQueue &&
        _access?.commands.contains('abort') == true;
    final showContinue =
        !offline &&
        !running &&
        !_submission.hasDraft &&
        (_pendingResume || _canContinueRun);
    final VoidCallback? action =
        offline && _submission.hasDraft && !_submission.sending
        ? _showOfflineSend
        : showQueue
        ? (_canQueue ? _enqueue : null)
        : showAbort
        ? (_canAbort ? _abort : null)
        : showContinue
        ? (_canContinue ? _continue : null)
        : (_canSend && _submission.hasDraft && !_submission._readingAttachments
              ? _send
              : null);
    final primary = action != null && !showAbort;
    final compact = availableHeight < 300;
    final commands = _access?.commands;
    final showModel = RuntimePicker.model.supportedBy(commands);
    final showThinking = RuntimePicker.thinking.supportedBy(commands);
    final hasRuntimeControls = showModel || showThinking;
    final inline = compact && (!hasRuntimeControls || availableHeight < 205);
    final combineRuntime =
        inline &&
        hasRuntimeControls &&
        statusActions.isNotEmpty &&
        MediaQuery.sizeOf(context).width < 380;
    final menuActions = [
      ...statusActions,
      if (combineRuntime)
        for (final picker in RuntimePicker.values)
          if (picker.supportedBy(commands))
            (
              label: picker.titleFor(context),
              icon: picker == RuntimePicker.model
                  ? LucideIcons300.cpu
                  : LucideIcons300.brain,
              run: () => _showRuntime(picker),
            ),
    ];
    final files = _submission._attachments;
    const paperclip = Icon(LucideIcons300.paperclip, size: 19);
    final attach = IconButton(
      tooltip: context.tr('添加附件', 'Add attachment'),
      onPressed:
          _canAddAttachments ||
              files.isNotEmpty ||
              _submission._reclaimedImages.isNotEmpty
          ? _showAttachments
          : null,
      icon: compact && files.isNotEmpty
          ? Badge.count(
              count: files.length,
              backgroundColor: colors.onSurface,
              textColor: colors.surface,
              child: paperclip,
            )
          : paperclip,
    );
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 4, 12, 0),
      child: WorkComposerFrame(
        focused: _composerFocused,
        child: Padding(
          padding: EdgeInsets.fromLTRB(12, compact ? 3 : 6, 6, 3),
          child: Flex(
            direction: inline ? Axis.horizontal : Axis.vertical,
            crossAxisAlignment: inline
                ? CrossAxisAlignment.center
                : CrossAxisAlignment.stretch,
            mainAxisSize: MainAxisSize.min,
            children: [
              if (inline) attach,
              if (!inline && !compact && files.isNotEmpty)
                SizedBox(
                  height: 48,
                  child: ListView(
                    primary: false,
                    scrollDirection: Axis.horizontal,
                    children: [for (final file in files) _attachmentTile(file)],
                  ),
                ),
              Flexible(
                flex: inline ? 1 : 0,
                child: ConstrainedBox(
                  constraints: BoxConstraints(
                    maxHeight: compact
                        ? (availableHeight * 0.65 - 22).clamp(48.0, 112.0)
                        : double.infinity,
                  ),
                  child: Focus(
                    onFocusChange: (focused) =>
                        setState(() => _composerFocused = focused),
                    child: Actions(
                      actions: {
                        PasteTextIntent: _AttachmentPasteAction(_paste),
                      },
                      child: TextField(
                        controller: _draft,
                        contextMenuBuilder: _pasteMenu,
                        minLines: 1,
                        maxLines: availableHeight < 180 ? 1 : (compact ? 2 : 4),
                        textInputAction: TextInputAction.newline,
                        style: theme.textTheme.bodyLarge,
                        keyboardType: TextInputType.multiline,
                        decoration: InputDecoration(
                          isCollapsed: true,
                          constraints: const BoxConstraints(minHeight: 48),
                          contentPadding: const EdgeInsetsDirectional.only(
                            end: 6,
                          ),
                          border: InputBorder.none,
                          enabledBorder: InputBorder.none,
                          focusedBorder: InputBorder.none,
                          hintText:
                              _access != null &&
                                  !_access!.commands.contains('prompt')
                              ? context.tr(
                                  '当前会话仅供查看',
                                  'This session is read-only',
                                )
                              : context.tr('输入消息', 'Enter a message'),
                          hintStyle: theme.textTheme.bodyLarge?.copyWith(
                            color: colors.onSurfaceVariant,
                          ),
                          filled: false,
                        ),
                      ),
                    ),
                  ),
                ),
              ),
              Row(
                mainAxisAlignment: MainAxisAlignment.end,
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (inline && !combineRuntime)
                    for (final picker in RuntimePicker.values)
                      if (picker.supportedBy(commands))
                        IconButton(
                          tooltip: picker.titleFor(context),
                          onPressed: _canChooseRuntime
                              ? () => _showRuntime(picker)
                              : null,
                          icon: Icon(
                            _submission._runtimeChoices.containsKey(picker)
                                ? LucideIcons300.clock
                                : picker == RuntimePicker.model
                                ? LucideIcons300.cpu
                                : LucideIcons300.brain,
                            size: 17,
                          ),
                        ),
                  if (!inline) ...[
                    attach,
                    if (showModel)
                      Expanded(
                        child: Align(
                          alignment: AlignmentDirectional.centerStart,
                          child: _composerRuntimeButton(RuntimePicker.model),
                        ),
                      )
                    else
                      const Spacer(),
                    if (showThinking)
                      ConstrainedBox(
                        constraints: const BoxConstraints(maxWidth: 92),
                        child: _composerRuntimeButton(RuntimePicker.thinking),
                      ),
                  ],
                  if (menuActions.length == 1)
                    _statusButton(menuActions.single)
                  else if (menuActions.isNotEmpty)
                    PopupMenuButton<VoidCallback>(
                      tooltip: context.tr(
                        '会话提示和操作',
                        'Conversation notices and actions',
                      ),
                      icon: const Icon(LucideIcons300.circleAlert, size: 18),
                      onSelected: (run) => run(),
                      itemBuilder: (context) => [
                        for (final action in menuActions)
                          PopupMenuItem(
                            value: action.run,
                            enabled:
                                statusActions.contains(action) ||
                                _canChooseRuntime,
                            child: Text(action.label),
                          ),
                      ],
                    ),
                  if (showQueue && _access?.commands.contains('abort') == true)
                    IconButton(
                      tooltip: context.tr('停止生成', 'Stop generation'),
                      onPressed: _canAbort ? _abort : null,
                      icon: const Icon(LucideIcons300.square, size: 17),
                    ),
                  WorkComposerAction(
                    tooltip: showQueue
                        ? context.tr('加入消息队列', 'Add to message queue')
                        : showAbort
                        ? context.tr('停止生成', 'Stop generation')
                        : showContinue
                        ? context.tr('继续', 'Continue')
                        : context.tr('发送消息', 'Send message'),
                    onPressed: action,
                    primary: primary,
                    loading: !showAbort && _submission.sending,
                    icon: showAbort
                        ? LucideIcons300.square
                        : showContinue
                        ? LucideIcons300.play
                        : LucideIcons300.arrowUp,
                  ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _attachmentTile(DraftAttachment file) => Padding(
    padding: const EdgeInsetsDirectional.only(end: 8),
    child: DecoratedBox(
      decoration: BoxDecoration(
        color: Theme.of(context).colorScheme.surfaceContainerHighest,
        borderRadius: BorderRadius.circular(8),
      ),
      child: Padding(
        padding: const EdgeInsetsDirectional.only(start: 8),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (file.mime == null)
              const Icon(LucideIcons300.fileText, size: 18)
            else
              Image.memory(
                file.bytes,
                width: 32,
                height: 32,
                cacheWidth: 96,
                cacheHeight: 96,
                fit: BoxFit.cover,
                errorBuilder: (_, _, _) =>
                    const Icon(LucideIcons300.image, size: 18),
              ),
            const SizedBox(width: 6),
            Flexible(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 140),
                child: Text(
                  file.displayName(context: context),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
            ),
            IconButton(
              tooltip: context.tr(
                '移除 ${file.name}',
                'Remove ${file.displayName(context: context)}',
              ),
              onPressed: _submission.sending
                  ? null
                  : () {
                      _submission._attachments.remove(file);
                      _actionError = null;
                      _submission.refresh();
                    },
              icon: const Icon(LucideIcons300.x, size: 16),
            ),
          ],
        ),
      ),
    ),
  );

  Future<void> _showAttachments() => showWorkPanel<void>(
    context,
    title: '附件',
    englishTitle: 'Attachments',
    builder: (context) => ListenableBuilder(
      listenable: _submission,
      builder: (context, _) {
        final theme = Theme.of(context);
        final files = _submission._attachments;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            WorkPanelAction(
              icon: LucideIcons300.folderOpen,
              label: _submission._readingAttachments
                  ? context.tr('正在读取附件…', 'Reading attachments…')
                  : context.tr('选择文件', 'Choose files'),
              description: context.tr(
                'PNG、JPEG 或 UTF-8 文本文件',
                'PNG, JPEG, or UTF-8 text files',
              ),
              onPressed: _canAddAttachments ? _pickAttachments : null,
            ),
            if (_submission._reclaimedImages.isNotEmpty)
              WorkPanelAction(
                icon: LucideIcons300.image,
                label: context.tr(
                  '恢复 ${_submission._reclaimedImages.length} 张退回的图片',
                  'Restore returned images (${_submission._reclaimedImages.length})',
                ),
                description: context.tr(
                  '退回的图片保留在此会话，恢复后会加入草稿附件。',
                  'Restoring these images will add them to the draft attachments.',
                ),
                onPressed: _canAddAttachments ? _restoreReclaimedImages : null,
              ),
            if (_actionError case final error?)
              Padding(
                padding: const EdgeInsets.all(8),
                child: Semantics(
                  liveRegion: true,
                  child: Text(
                    context.tr(error.$1, error.$2),
                    style: TextStyle(color: theme.colorScheme.error),
                  ),
                ),
              ),
            if (files.isNotEmpty) ...[
              const Padding(
                padding: EdgeInsets.symmetric(vertical: 8),
                child: Divider(),
              ),
              for (final file in files)
                Padding(
                  padding: const EdgeInsets.only(bottom: 6),
                  child: _attachmentTile(file),
                ),
            ],
          ],
        );
      },
    ),
  );
}

String _compactTokens(num tokens) {
  if (tokens >= 1000000) return '${(tokens / 1000000).toStringAsFixed(1)}M';
  if (tokens >= 1000) {
    return '${(tokens / 1000).toStringAsFixed(tokens >= 10000 ? 0 : 1)}k';
  }
  return formatRuntimeNumber(tokens);
}

class _AttachmentPasteAction extends Action<PasteTextIntent> {
  _AttachmentPasteAction(this.paste);

  final Future<void> Function(VoidCallback) paste;

  @override
  Object? invoke(PasteTextIntent intent) {
    final defaultAction = callingAction;
    if (defaultAction != null) {
      unawaited(paste(() => defaultAction.invoke(intent)));
    }
    return null;
  }
}

class _QuestionCard extends StatefulWidget {
  const _QuestionCard({
    required this.dialog,
    required this.enabled,
    required this.answer,
    required this.cancel,
  });
  final PendingDialog dialog;
  final bool enabled;
  final ValueChanged<Object?> answer;
  final VoidCallback cancel;

  @override
  State<_QuestionCard> createState() => _QuestionCardState();
}

class _QuestionCardState extends State<_QuestionCard> {
  final _input = TextEditingController();

  @override
  void dispose() {
    _input.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final dialog = widget.dialog;
    final enabled = widget.enabled;
    final typed =
        dialog.structured == null &&
        (dialog.method == 'input' || dialog.method == 'editor');
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (dialog.structured?.header == null)
              Text(
                dialog.title ??
                    context.tr('节点请求回答', 'The node is requesting an answer'),
                style: Theme.of(context).textTheme.titleMedium,
              ),
            if (dialog.structured case final structured?)
              StructuredQuestionFields(
                dialog: structured,
                enabled: enabled,
                answer: widget.answer,
              )
            else if (dialog.message.isNotEmpty) ...[
              const SizedBox(height: 8),
              SelectableText(
                dialog.message,
                contextMenuBuilder: workEditableMenu,
              ),
            ],
            if (dialog.structured == null &&
                dialog.method == 'unsupported') ...[
              const SizedBox(height: 8),
              Text(
                context.tr(
                  '请在电脑上处理此请求。',
                  'Respond to this request on your computer.',
                ),
              ),
            ],
            if (typed) ...[
              const SizedBox(height: 10),
              TextField(
                controller: _input,
                contextMenuBuilder: workEditableMenu,
                enabled: enabled,
                onChanged: (_) => setState(() {}),
                maxLines: dialog.method == 'editor' ? 4 : 1,
                decoration: InputDecoration(
                  labelText: context.tr('回答', 'Answer'),
                ),
              ),
            ],
            const SizedBox(height: 8),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                if (typed && _input.text.trim().isNotEmpty)
                  FilledButton(
                    onPressed: !enabled
                        ? null
                        : () {
                            final text = _input.text;
                            widget.answer({
                              'kind': 'input',
                              'text': text,
                              'value': text,
                              'values': [text],
                            });
                          },
                    child: Text(context.tr('提交回答', 'Submit answer')),
                  ),
                if (dialog.structured == null)
                  for (final choice in dialog.choices)
                    OutlinedButton(
                      onPressed: !enabled
                          ? null
                          : () => widget.answer(choice.value),
                      child: Text(choice.label),
                    ),
                if (dialog.method == 'confirm') ...[
                  OutlinedButton(
                    onPressed: !enabled ? null : () => widget.answer(true),
                    child: Text(context.tr('确认', 'Confirm')),
                  ),
                  OutlinedButton(
                    onPressed: !enabled ? null : () => widget.answer(false),
                    child: Text(context.tr('拒绝', 'Decline')),
                  ),
                ],
                TextButton(
                  onPressed: enabled ? widget.cancel : null,
                  child: Text(context.tr('取消请求', 'Cancel request')),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _ExecutionWaiting extends StatefulWidget {
  const _ExecutionWaiting({required this.label, required this.stopping});

  final String label;
  final bool stopping;

  @override
  State<_ExecutionWaiting> createState() => _ExecutionWaitingState();
}

class _ExecutionWaitingState extends State<_ExecutionWaiting> {
  Timer? _pulse;
  int _activeDot = 0;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (MediaQuery.disableAnimationsOf(context) ||
        !TickerMode.valuesOf(context).enabled) {
      _pulse?.cancel();
      _pulse = null;
    } else {
      _pulse ??= Timer.periodic(const Duration(milliseconds: 240), (_) {
        setState(() => _activeDot = (_activeDot + 1) % 3);
      });
    }
  }

  @override
  void dispose() {
    _pulse?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final color = theme.colorScheme.onSurfaceVariant;
    return Tooltip(
      message: widget.label,
      excludeFromSemantics: true,
      child: Semantics(
        label: widget.label,
        liveRegion: true,
        child: Row(
          mainAxisSize: MainAxisSize.min,
          spacing: 3,
          children: [
            if (widget.stopping) const Icon(LucideIcons300.square, size: 14),
            for (var dot = 0; dot < 3; dot++)
              DecoratedBox(
                key: ValueKey('waiting-dot-$dot'),
                decoration: BoxDecoration(
                  color: _pulse == null || dot == _activeDot
                      ? color
                      : color.withValues(alpha: 0.25),
                  shape: BoxShape.circle,
                ),
                child: const SizedBox.square(dimension: 4),
              ),
          ],
        ),
      ),
    );
  }
}
