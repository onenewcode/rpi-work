import 'dart:async';
import 'dart:convert';
import 'dart:io';

// Keep the framework Material theme shared with the Markdown renderer.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import '../node/work_node.dart';
import '../session_status.dart';
import '../work_controls.dart';
import '../work_theme.dart';
import 'draft_attachment.dart';
import 'execution_trace.dart';
import 'live_questions.dart';
import 'message_queue.dart';
import 'question_history.dart';
import 'read_aloud.dart';
import 'runtime_panel.dart';
import 'transcript.dart';

const _presentationChannel = MethodChannel(
  'rpi_work/conversation_presentation',
);
const _stoppingLabel = '正在停止…';

class SessionSubmission extends ChangeNotifier {
  String draft = '';
  int draftRevision = 0;
  final _attachments = <DraftAttachment>[];
  final _reclaimedImages = <ReclaimedQueueImage>[];
  final _activityOverrides = <String, bool>{};
  bool _readingAttachments = false;

  bool get hasDraft => draft.trim().isNotEmpty || _attachments.isNotEmpty;

  void changeDraft(String value) {
    if (draft == value) return;
    draft = value;
    draftRevision++;
    refresh();
  }

  void refresh() => notifyListeners();

  bool sending = false;
  bool unknown = false;
  bool queueOutcomeUnknown = false;
  int? cursor;
}

class ConversationScreen extends StatefulWidget {
  const ConversationScreen({
    super.key,
    required this.node,
    required this.session,
    required this.submission,
    required this.close,
    this.switchSession,
    this.drawer,
    this.sessionStatusChanged,
    this.previewChanged,
    this.openProject,
    this.openProjectLink,
    this.forkFromQuestion,
    required this.authorizationLost,
  });

  final WorkNode node;
  final SessionSummary session;
  final SessionSubmission submission;
  final VoidCallback close;
  final VoidCallback? switchSession;
  final Widget? drawer;
  final ValueChanged<String?>? sessionStatusChanged;
  final ValueChanged<String>? previewChanged;
  final VoidCallback? openProject;
  final bool Function(String? href)? openProjectLink;
  final Future<void> Function(String entryId)? forkFromQuestion;
  final VoidCallback authorizationLost;

  @override
  State<ConversationScreen> createState() => _ConversationScreenState();
}

class _ConversationScreenState extends State<ConversationScreen>
    with WidgetsBindingObserver {
  late final _draft = TextEditingController(text: _submission.draft);
  final _scroll = ScrollController();
  final _toolUpdates = ValueNotifier(0);
  final _queueUpdates = ValueNotifier(0);
  final _trace = ExecutionTrace();
  final _scaffold = GlobalKey<ScaffoldState>();
  late final Future<Uint8List> Function(String)? _loadProjectImage =
      widget.session.projectId == null ? null : _projectImage;
  RuntimeSummary? _runtimeSummary;
  int _runtimeRevision = 0;
  static const _latestDistance = 120.0;
  bool _showLatest = false;
  bool _aggregateActivity = false;
  bool _presentationChanged = false;
  StreamSubscription<WireEvent>? _live;
  Timer? _retry;
  Transcript? _transcript;
  SessionAccess? _access;
  String? _runtimeStatus;
  bool _pendingResume = false;
  bool _canContinueRun = false;
  String? _runError;
  String? _connectionError;
  String? _actionError;
  String? _dialogRequest;
  bool _loading = true;
  bool _online = false;
  bool _opened = false;
  bool _active = true;
  bool _stopping = false;
  bool _cancelRequested = false;
  bool _canReadState = false;
  bool _composerFocused = false;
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
    _draft.addListener(_draftUpdated);
    _submission.addListener(_submissionChanged);
    _scroll.addListener(_updateLatestShortcut);
    unawaited(initializeReplyAutoRead());
    unawaited(_loadConversationPresentation());
    unawaited(_sync());
  }

  Future<void> _loadConversationPresentation() async {
    try {
      final saved = await _presentationChannel.invokeMethod<bool>(
        'getAggregateActivity',
      );
      if (mounted && !_presentationChanged && saved == true) {
        setState(() => _aggregateActivity = true);
      }
    } on MissingPluginException {
      // Platforms without the preference channel can still switch views.
    } on PlatformException {
      // Keep the default layout when preferences are unavailable.
    }
  }

  Future<void> _toggleConversationPresentation() async {
    final value = !_aggregateActivity;
    setState(() {
      _presentationChanged = true;
      _aggregateActivity = value;
    });
    try {
      await _presentationChannel.invokeMethod<void>(
        'setAggregateActivity',
        value,
      );
    } on MissingPluginException {
      // The selected view remains usable for this conversation.
    } on PlatformException {
      if (mounted && _aggregateActivity == value) {
        ScaffoldMessenger.of(context)
            .showSnackBar(const SnackBar(content: Text('当前视图已切换，未能保存显示偏好。')));
      }
    }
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
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _retry?.cancel();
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
      _trace.interrupt();
      stopAutoRead(sessionId: _id);
      _generation++;
      _retry?.cancel();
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
    _retry?.cancel();
    _cancelLive();
    setState(() {
      _loading = true;
      _online = false;
      _access = null;
      _connectionError = null;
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
      final snapshot = await widget.node.snapshot(
        _id,
        limit: access?.snapshotLimit == true ? _limit : null,
      );
      if (!_current(generation)) return;
      final projection = Transcript.fromSnapshot(snapshot);
      setState(() {
        _transcript = projection;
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
        _connectionError = openError?.message;
        _settledThrough(snapshot);
        if (!projection.running) _cancelRequested = false;
      });
      _reportSessionStatus();
      _trace.replace(snapshot, messages: projection.messages);
      _toolUpdates.value++;
      unawaited(_refreshRuntimeSummary());
      widget.previewChanged?.call(projection.latestPreview);
      if (openError != null) return;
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
              _liveFailed(generation, const NodeException('实时连接已结束。'));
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
        snapshot.events.any(
          (event) => event.type == 'agent_settled' && (event.seq ?? -1) > start,
        )) {
      _settled();
    }
  }

  void _settled() {
    _submission.cursor = null;
    _submission.unknown = false;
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
    _canContinueRun =
        const {
          'failed',
          'error',
          'interrupted',
          'aborted',
          'cancelled',
        }.contains(outcome) ||
        (outcome == null &&
            const {'failed', 'interrupted'}.contains(_runtimeStatus));
    final error = settlement?['error'];
    _runError = error is String && _canContinueRun ? error : null;
  }

  void _reportSessionStatus() =>
      widget.sessionStatusChanged?.call(_sessionStatus);

  void _onEvent(int generation, Transcript projection, WireEvent event) {
    if (!_current(generation)) return;
    if (event.seq case final seq? when seq <= projection.cursor) return;
    final nearEnd = !_awayFromLatest;
    final live = _caughtUp && event.seq != null && event.seq! > _targetSeq;
    try {
      projection.apply(event);
    } on TranscriptResyncRequired catch (error) {
      _liveFailed(generation, error);
      return;
    }
    setState(() {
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
          if ((event.seq ?? projection.cursor) > start) _settled();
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
    if (event.type == 'agent_settled') unawaited(_refreshRuntimeSummary());
    if (nearEnd) _scrollToEnd();
  }

  Future<void> _subscriptionReady(int generation) async {
    try {
      final summary = await widget.node.getSession(_id);
      if (!_current(generation) || _live == null) return;
      setState(() {
        if (summary.lastSeq > _targetSeq) _targetSeq = summary.lastSeq;
        if (summary.lastSeq >= (_transcript?.cursor ?? 0)) {
          _pendingResume = summary.pendingResume;
          if (summary.latestSettlement != null &&
              _transcript?.running != true) {
            _setSettlement(summary.latestSettlement);
          }
        }
        _failures = 0;
        _online = true;
        _connectionError = null;
      });
    } on NodeException catch (error) {
      _liveFailed(generation, error);
    }
  }

  void _liveFailed(int generation, Object error) {
    if (!_current(generation)) return;
    if (error is NodeException && error.authorizationLost) {
      widget.authorizationLost();
      return;
    }
    _cancelLive();
    _trace.interrupt();
    setState(() {
      _loading = false;
      _online = false;
      _connectionError = error is NodeException ? error.message : '会话需要重新同步。';
    });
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
      if (mounted) _actionError = error.message;
    } on PlatformException catch (error) {
      if (mounted) _actionError = error.message ?? '无法读取附件。';
    } on MissingPluginException {
      if (mounted) _actionError = '此设备无法打开文件选择器。';
    } on FileSystemException {
      if (mounted) _actionError = '无法读取附件，请重新选择文件。';
    } finally {
      submission._readingAttachments = false;
      submission.refresh();
    }
    return true;
  }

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
      _caughtUp &&
      _transcript?.running == true &&
      !_cancelRequested &&
      !_stopping &&
      _access?.commands.contains('queue_message') == true &&
      !_submission.sending &&
      !_submission.queueOutcomeUnknown &&
      _submission._attachments.isEmpty &&
      !_submission._readingAttachments &&
      _draft.text.trim().isNotEmpty;

  bool get _canContinue =>
      _caughtUp &&
      _transcript?.running == false &&
      _transcript!.dialogs.isEmpty &&
      !_submission.sending &&
      !_submission.queueOutcomeUnknown &&
      _submission.cursor == null &&
      !_submission.hasDraft &&
      !_submission._readingAttachments &&
      (_pendingResume
          ? _access?.commands.contains('resume_pending') == true
          : _canContinueRun && _canSend);

  Future<void> _continue() async {
    if (!_canContinue) return;
    if (!_pendingResume) {
      await _send(continueRun: true);
      return;
    }
    final submission = _submission;
    final start = _transcript!.cursor;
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
      if (mounted && error.outcomeUnknown) unawaited(_sync());
    } finally {
      submission.sending = false;
      submission.refresh();
    }
  }

  Future<void> _enqueue() async {
    if (!_canQueue) return;
    final submission = _submission;
    final revision = submission.draftRevision;
    final text = _draft.text;
    setState(() {
      _actionError = null;
      submission.sending = true;
    });
    try {
      if (!await widget.node.enqueueMessage(_id, text)) {
        throw const NodeException('节点未接受这条排队消息，草稿已保留。');
      }
      if (revision == submission.draftRevision) submission.changeDraft('');
      if (mounted) {
        _queueUpdates.value++;
        ScaffoldMessenger.of(context)
            .showSnackBar(const SnackBar(content: Text('已加入消息队列')));
      }
    } on NodeException catch (error) {
      if (error.outcomeUnknown) submission.queueOutcomeUnknown = true;
      if (!mounted) return;
      if (error.authorizationLost) {
        widget.authorizationLost();
      } else {
        setState(
          () => _actionError = error.outcomeUnknown
              ? '排队结果未知。请核对队列和会话记录，草稿已保留。'
              : error.message,
        );
      }
    } finally {
      submission.sending = false;
      submission.refresh();
    }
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
      setState(() => _actionError = '当前会话不支持发送图片。请移除图片或切换会话。');
      return;
    }
    final String text;
    try {
      text = continueRun
          ? '请继续。'
          : DraftAttachment.promptText(_draft.text, files);
    } on FormatException catch (error) {
      setState(() => _actionError = error.message);
      return;
    }
    final revision = submission.draftRevision;
    final start = _transcript!.cursor;
    setState(() {
      _actionError = null;
      submission.sending = true;
      submission.cursor = start;
      submission.unknown = false;
    });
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
      submission._attachments.removeWhere(files.contains);
      if (revision == submission.draftRevision) submission.changeDraft('');
    } on NodeException catch (error) {
      if (submission.cursor == start) {
        if (error.outcomeUnknown) {
          submission.unknown = true;
        } else {
          submission.cursor = null;
        }
      }
      if (!mounted) return;
      if (error.authorizationLost) {
        widget.authorizationLost();
      } else {
        setState(
          () => _actionError = error.outcomeUnknown
              ? '发送结果未知。请刷新并核对会话记录，草稿已保留。'
              : error.message,
        );
      }
    } finally {
      submission.sending = false;
      submission.refresh();
    }
  }

  Future<void> _sendQueuedWhenIdle(String text) async {
    if (!_canSend) throw const NodeException('会话当前无法开始新一轮。');
    final submission = _submission;
    final start = _transcript!.cursor;
    submission
      ..sending = true
      ..cursor = start
      ..unknown = false;
    submission.refresh();
    try {
      await widget.node.prompt(_id, text);
    } on NodeException catch (error) {
      if (submission.cursor == start) {
        submission.unknown = error.outcomeUnknown;
        if (!error.outcomeUnknown) submission.cursor = null;
      }
      rethrow;
    } finally {
      submission.sending = false;
      submission.refresh();
    }
  }

  bool get _canReviewQueue =>
      _submission.queueOutcomeUnknown && !_submission.sending && _caughtUp;

  Future<void> _unlockQueueAfterReview() async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (context) => WorkDialog(
        title: '恢复排队和发送',
        content: const Text('请核对消息队列和会话记录。若上一条已经加入队列或送达，再次发送会产生重复消息。'),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: const Text('返回'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            child: const Text('已核对'),
          ),
        ],
      ),
    );
    if (mounted && confirmed == true && _canReviewQueue) {
      setState(() {
        _submission.queueOutcomeUnknown = false;
        _actionError = null;
      });
    }
  }

  bool get _canReview =>
      _submission.cursor != null &&
      !_submission.sending &&
      _caughtUp &&
      _canReadState &&
      _transcript?.running == false &&
      _transcript!.dialogs.isEmpty;

  Future<void> _unlockAfterReview() async {
    if (!_canReview) return;
    final cursor = _submission.cursor;
    final proceed = await showDialog<bool>(
      context: context,
      builder: (context) => WorkDialog(
        title: '恢复发送',
        content: const Text('请先核对会话记录。若上一条消息已经送达，再次发送会产生重复消息。'),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: const Text('返回'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, true),
            child: const Text('已核对，恢复发送'),
          ),
        ],
      ),
    );
    if (mounted &&
        proceed == true &&
        _canReview &&
        _submission.cursor == cursor) {
      setState(() {
        _settled();
        _actionError = null;
      });
    }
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
      if (mounted) setState(() => _stopping = false);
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
          _ => throw const FormatException('此设备无法将退回的图片加入附件。'),
        };
        if (image.data.length > 1398104) {
          throw const FormatException('退回的图片超过单张图片 1 MiB 上限。');
        }
        final attachment = await DraftAttachment.fromBytes(
          '退回的图片 ${index + 1}.$extension',
          base64Decode(image.data),
        );
        if (attachment.mime != image.mediaType) {
          throw const FormatException('退回的图片格式有误。');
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
            ? '操作结果未知。正在重新读取会话状态。'
            : error.message,
      );
    }
  }

  bool get _awayFromLatest =>
      _scroll.hasClients && _scroll.position.extentBefore >= _latestDistance;

  void _updateLatestShortcut() {
    if (!mounted) return;
    final showLatest = _awayFromLatest;
    if (showLatest != _showLatest) setState(() => _showLatest = showLatest);
  }

  void _scrollToEnd() {
    WidgetsBinding.instance.addPostFrameCallback((_) => _jumpToLatest());
  }

  void _jumpToLatest() {
    if (mounted && _scroll.hasClients) {
      _scroll.jumpTo(_scroll.position.minScrollExtent);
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
                decoration: const InputDecoration(labelText: '关键词'),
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
                    label: const Text('返回搜索结果'),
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
                        ? '已加载的消息中没有匹配结果。'
                        : '搜索已加载的消息',
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                ),
                for (final (message, excerpt) in matches.take(30))
                  WorkPanelAction(
                    icon: LucideIcons300.messageSquare,
                    label: excerpt,
                    description: message.role == 'user' ? '你' : '回复',
                    onPressed: () {
                      FocusScope.of(context).unfocus();
                      setPanelState(() => selected = message);
                      Scrollable.maybeOf(context)?.position.jumpTo(0);
                    },
                  ),
                if (matches.length > 30) const Text('仅显示最近 30 条结果，请缩小搜索范围。'),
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

  Future<void> _showQuestionHistory() => showQuestionHistory(
    context,
    node: widget.node,
    sessionId: _id,
    nativeHistory: _hasNativeHistory,
    messages: List.of(_transcript?.messages ?? const []),
    authorizationLost: widget.authorizationLost,
    openProjectLink: widget.openProjectLink,
    forkFromQuestion: widget.forkFromQuestion,
  );

  Future<void> _showQueue() => showMessageQueue(
    context,
    node: widget.node,
    sessionId: _id,
    commands: _access?.commands ?? const {},
    canMutate: () =>
        mounted &&
        _caughtUp &&
        !_stopping &&
        !_cancelRequested &&
        !_submission.sending &&
        !_submission.queueOutcomeUnknown &&
        !_submission.unknown,
    isRunning: () => _transcript?.running == true,
    sendWhenIdle: _sendQueuedWhenIdle,
    authorizationLost: widget.authorizationLost,
    updates: _queueUpdates,
    restoreDraft: (text) {
      if (!mounted || _submission.hasDraft || _submission.sending) return false;
      _submission.changeDraft(text);
      return true;
    },
  );

  bool get _hasRuntime => _access?.commands.contains('get_state') == true;

  Future<void> _refreshRuntimeSummary() async {
    if (!_hasRuntime) return;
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

  bool get _canChangeRuntime =>
      mounted &&
      _caughtUp &&
      !_stopping &&
      !_cancelRequested &&
      _transcript?.running == false &&
      _transcript!.dialogs.isEmpty &&
      !_submission.sending &&
      !_submission.queueOutcomeUnknown &&
      _submission.cursor == null;

  Future<void> _showRuntime([RuntimePicker? picker]) {
    stopAutoRead(sessionId: _id);
    return showRuntimePanel(
      context,
      node: widget.node,
      sessionId: _id,
      commands: _access?.commands ?? const {},
      canWrite: () => mounted && _canChangeRuntime,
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
                  durationLabel: _trace.toolDurationLabel(tool.id),
                ),
              if (tools.isEmpty)
                const Padding(
                  padding: EdgeInsets.all(12),
                  child: Text('当前加载的会话记录暂无工具调用。'),
                ),
              if (tools.length > 50)
                const Padding(
                  padding: EdgeInsets.all(12),
                  child: Text('这里显示最近 50 条工具记录，更早的记录可在会话中查看。'),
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
            Text('会话节点', style: Theme.of(context).textTheme.titleMedium),
            const SizedBox(height: 12),
            const Text('节点地址'),
            SelectableText(
              widget.node.origin.toString(),
              contextMenuBuilder: workEditableMenu,
            ),
            const SizedBox(height: 12),
            const Text('节点 ID'),
            SelectableText(
              widget.node.nodeId,
              contextMenuBuilder: workEditableMenu,
            ),
          ],
        ),
      ),
    ),
  );

  Widget _footer({required RuntimeSummary? runtime, required bool compact}) {
    final usage = RuntimeUsage(
      runtime,
      recentReplies: _transcript?.recentReplyUsage ?? const [],
    );
    final style = Theme.of(context).textTheme.labelSmall
        ?.copyWith(color: Theme.of(context).colorScheme.onSurfaceVariant);
    final tokens = usage.tokens;
    final window = usage.window;
    final input = usage.input ?? usage.nativeInput;
    final output = usage.output;
    final cacheName = usage.cacheName;
    final cachePercent = usage.cachePercent;
    final percent = usage.percent;
    final contextSize = tokens == null || window == null || window <= 0
        ? '— / —'
        : '${formatRuntimeNumber(tokens)} / ${formatRuntimeNumber(window)}';

    Widget metric(String label, String value, {String? detail}) => Tooltip(
      message: detail ?? '$label $value',
      excludeFromSemantics: true,
      child: Text('$label $value', style: style, semanticsLabel: detail),
    );
    Widget strip(List<Widget> children) => SingleChildScrollView(
      primary: false,
      scrollDirection: Axis.horizontal,
      padding: const EdgeInsets.symmetric(horizontal: 4),
      child: Row(spacing: 12, children: children),
    );
    final volume = [
      metric(
        '输入',
        input == null ? '—' : _compactTokens(input),
        detail: input == null ? null : '输入 ${formatRuntimeNumber(input)} Token',
      ),
      metric(
        '输出',
        output == null ? '—' : _compactTokens(output),
        detail: output == null
            ? null
            : '输出 ${formatRuntimeNumber(output)} Token',
      ),
      metric(
        '缓存',
        cacheName ?? '—',
        detail: cacheName == null ? '节点未报告缓存名称' : '缓存 $cacheName',
      ),
      if (cachePercent != null)
        metric(
          '命中',
          '${cachePercent.toStringAsFixed(0)}%',
          detail: '缓存命中率 ${formatRuntimeNumber(cachePercent)}%',
        ),
    ];
    final contextLabel = percent == null
        ? '—'
        : '${percent.toStringAsFixed(0)}%';
    final contextMetric = Row(
      mainAxisSize: MainAxisSize.min,
      spacing: 6,
      children: [
        metric('上下文', contextLabel),
        Tooltip(
          message: tokens == null || window == null
              ? '上下文用量未报告'
              : '上下文 ${formatRuntimeNumber(tokens)} / ${formatRuntimeNumber(window)} Token',
          child: Text(contextSize, style: style),
        ),
        if (_hasRuntime) const Icon(LucideIcons300.chevronRight, size: 12),
      ],
    );
    final contextRow = [
      if (_hasRuntime)
        InkWell(
          onTap: _showRuntime,
          child: ConstrainedBox(
            constraints: const BoxConstraints(
              minHeight: kMinInteractiveDimension,
            ),
            child: contextMetric,
          ),
        )
      else
        contextMetric,
      if (_trace.latestRunDuration case final duration?)
        metric('耗时', duration.timeLabel, detail: '最近一轮耗时 ${duration.label}'),
    ];
    if (compact) return strip([...volume, ...contextRow]);
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 6, 12, 0),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [strip(volume), strip(contextRow)],
      ),
    );
  }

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
    final compactActions =
        MediaQuery.sizeOf(context).width < 680 || scaler.scale(14) > 20;
    final canSearch =
        transcript?.messages.any((message) => !message.isTool) == true;
    final hasTools =
        transcript?.messages.any((message) => message.isTool) == true;
    final hasQuestions =
        _hasNativeHistory ||
        transcript?.messages.any((message) => message.role == 'user') == true;
    final hasQueue = _access?.commands.contains('get_queue') == true;
    final status = _loading
        ? '正在同步…'
        : _connectionError != null
        ? '实时连接中断'
        : !_online
        ? (_active ? '正在连接…' : '实时连接已暂停')
        : !_caughtUp
        ? '正在追赶会话记录…'
        : stopping
        ? _stoppingLabel
        : sessionStatusLabel(_sessionStatus) ??
              (_pendingResume
                  ? '待恢复'
                  : _canContinueRun
                  ? '已中断'
                  : null) ??
              (running
                  ? '执行中'
                  : pending
                  ? (_submission.unknown ? '发送待核对' : '等待节点确认')
                  : '已连接');
    final statusIcon = switch (status) {
      '正在同步…' || '正在连接…' || '正在追赶会话记录…' || '等待节点确认' => LucideIcons300.clock,
      '实时连接中断' || '实时连接已暂停' => LucideIcons300.unplug,
      '已中断' || '失败' || '发送待核对' => LucideIcons300.circleAlert,
      '待恢复' || '等待回答' => LucideIcons300.circlePause,
      _ =>
        running || _cancelRequested
            ? LucideIcons300.activity
            : LucideIcons300.circleCheck,
    };
    return Scaffold(
      key: _scaffold,
      onDrawerChanged: (open) {
        if (open) stopAutoRead(sessionId: _id);
      },
      drawer: widget.drawer,
      appBar: AppBar(
        leadingWidth: widget.drawer == null ? null : 96,
        leading: Row(
          children: [
            if (widget.drawer != null)
              IconButton(
                tooltip: '打开会话侧栏',
                onPressed: () => _scaffold.currentState?.openDrawer(),
                icon: const Icon(LucideIcons300.panelLeft, size: 20),
              ),
            IconButton(
              tooltip: MaterialLocalizations.of(context).backButtonTooltip,
              onPressed: widget.close,
              icon: const Icon(LucideIcons300.arrowLeftDir),
            ),
          ],
        ),
        titleSpacing: 0,
        title: widget.switchSession == null
            ? title
            : Tooltip(
                message: '切换会话',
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
        actions: [
          IconButton(
            tooltip: '会话节点 ${widget.node.origin.authority}',
            onPressed: _showSessionNode,
            icon: const Icon(LucideIcons300.server, size: 19),
          ),
          SizedBox.square(
            dimension: 42,
            child: Tooltip(
              message: status,
              excludeFromSemantics: true,
              child: Semantics(
                liveRegion: true,
                label: status,
                child: Icon(statusIcon, size: 19),
              ),
            ),
          ),
          if (!compactActions) ...[
            if (hasTools)
              IconButton(
                tooltip: '工具记录',
                onPressed: _showTools,
                icon: const Icon(LucideIcons300.terminal, size: 18),
              ),
            if (canSearch)
              IconButton(
                tooltip: '搜索消息',
                onPressed: _searchMessages,
                icon: const Icon(LucideIcons300.search, size: 18),
              ),
            IconButton(
              tooltip: '重新同步',
              onPressed: _loading ? null : _sync,
              icon: const Icon(LucideIcons300.refreshCw, size: 18),
            ),
          ],
          if (compactActions ||
              widget.openProject != null ||
              hasQuestions ||
              hasQueue ||
              _access != null ||
              transcript != null)
            PopupMenuButton<VoidCallback>(
              tooltip: '会话操作',
              icon: const Icon(LucideIcons300.ellipsis, size: 19),
              onSelected: (open) => open(),
              itemBuilder: (_) => [
                CheckedPopupMenuItem(
                  value: _toggleConversationPresentation,
                  checked: _aggregateActivity,
                  child: const Text('聚合工具消息'),
                ),
                if (compactActions)
                  PopupMenuItem(
                    value: _searchMessages,
                    enabled: canSearch,
                    child: const Text('搜索消息'),
                  ),
                if (widget.openProject != null)
                  PopupMenuItem(
                    value: widget.openProject,
                    child: const Text('项目文件和变更'),
                  ),
                if (hasQuestions)
                  PopupMenuItem(
                    value: _showQuestionHistory,
                    child: const Text('提问历史'),
                  ),
                if (hasQueue)
                  PopupMenuItem(value: _showQueue, child: const Text('消息队列')),
                if (transcript != null)
                  PopupMenuItem(value: _showTrace, child: const Text('执行轨迹')),
                if (compactActions)
                  PopupMenuItem(
                    value: _showTools,
                    enabled: hasTools,
                    child: const Text('工具记录'),
                  ),
                if (compactActions)
                  PopupMenuItem(
                    value: _sync,
                    enabled: !_loading,
                    child: const Text('重新同步'),
                  ),
              ],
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
                return Column(
                  children: [
                    if (_loading && transcript != null)
                      const LinearProgressIndicator(),
                    Expanded(
                      child: LayoutBuilder(
                        builder: (context, history) => Column(
                          children: [
                            Expanded(
                              child: Stack(
                                fit: StackFit.expand,
                                children: [
                                  NotificationListener<
                                    ScrollMetricsNotification
                                  >(
                                    onNotification: (notification) {
                                      if (notification.depth == 0) {
                                        _updateLatestShortcut();
                                      }
                                      return false;
                                    },
                                    child: _timeline(transcript, dialogs),
                                  ),
                                  if (_showLatest &&
                                      (transcript?.messages.isNotEmpty ==
                                              true ||
                                          dialogs.isNotEmpty ||
                                          transcript?.hasMore == true))
                                    PositionedDirectional(
                                      end: 18,
                                      bottom: 8,
                                      child: IconButton.filledTonal(
                                        tooltip: '回到最新消息',
                                        onPressed: _jumpToLatest,
                                        icon: const Icon(
                                          LucideIcons300.arrowDown,
                                          size: 18,
                                        ),
                                      ),
                                    ),
                                ],
                              ),
                            ),
                            if (_connectionError != null ||
                                _actionError != null ||
                                _canReview ||
                                _canReviewQueue ||
                                (!running && _runError != null))
                              ConstrainedBox(
                                constraints: BoxConstraints(
                                  maxHeight:
                                      constraints.maxHeight * 0.35 <
                                          history.maxHeight
                                      ? constraints.maxHeight * 0.35
                                      : history.maxHeight,
                                ),
                                child: SingleChildScrollView(
                                  primary: false,
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 16,
                                  ),
                                  child: Column(
                                    children: [
                                      if (_canReview)
                                        TextButton(
                                          onPressed: _unlockAfterReview,
                                          child: const Text('已核对会话，恢复发送'),
                                        ),
                                      if (_canReviewQueue)
                                        TextButton(
                                          onPressed: _unlockQueueAfterReview,
                                          child: const Text('已核对队列和会话，恢复发送'),
                                        ),
                                      for (final message in [
                                        if (!running && _runError != null)
                                          _runError!,
                                        ?_connectionError,
                                        ?_actionError,
                                      ])
                                        Padding(
                                          padding: const EdgeInsets.symmetric(
                                            vertical: 4,
                                          ),
                                          child: Semantics(
                                            liveRegion: true,
                                            child: Text(
                                              message,
                                              style: TextStyle(
                                                color: theme.colorScheme.error,
                                              ),
                                            ),
                                          ),
                                        ),
                                    ],
                                  ),
                                ),
                              ),
                          ],
                        ),
                      ),
                    ),
                    if (stopping || (running && dialogs.isEmpty))
                      _ExecutionWaiting(
                        label: stopping ? _stoppingLabel : '执行中',
                      ),
                    _composer(running, constraints.maxHeight),
                    _footer(
                      runtime: _runtimeSummary,
                      compact: constraints.maxHeight < 300,
                    ),
                  ],
                );
              },
            ),
          ),
        ),
      ),
    );
  }

  Widget _timeline(Transcript? transcript, List<PendingDialog> dialogs) {
    if (transcript == null) {
      return Center(
        child: _loading
            ? const CircularProgressIndicator()
            : const Text('会话记录暂时无法读取。'),
      );
    }
    final rows = transcript.displayRows;
    final hasMore = transcript.hasMore;
    if (rows.isEmpty && dialogs.isEmpty && !hasMore) {
      return const Center(child: Text('此会话暂无消息'));
    }
    final mayCollapse =
        _caughtUp &&
        !transcript.running &&
        dialogs.isEmpty &&
        !_stopping &&
        !_pendingResume &&
        !_canContinueRun &&
        !_submission.sending &&
        _submission.cursor == null;
    final items = <({Key key, WidgetBuilder builder})>[];
    void addRow(TranscriptRow row, {bool nested = false}) {
      final message = row.message;
      final key = ValueKey((
        message.role,
        message.role == 'compaction' ? message : message.id ?? message,
      ));
      items.add((
        key: key,
        builder: (_) {
          final tile = ChatMessageTile(
            message: message,
            synthesizeReply: widget.node.synthesizeReply,
            openProjectLink: widget.openProjectLink,
            loadProjectImage: _loadProjectImage,
            durationLabel: _trace.toolDurationLabel(message.id),
            earlierTodoUpdates: row.previousTodoUpdates,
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
        builder: (_) => Align(
          child: TextButton.icon(
            onPressed:
                _loading || _limit >= 2000 || _access?.snapshotLimit != true
                ? null
                : () {
                    _limit = (_limit + 100).clamp(80, 2000);
                    unawaited(_sync());
                  },
            icon: const Icon(LucideIcons300.history),
            label: Text(_limit >= 2000 ? '已达可加载的历史上限' : '加载更早的消息'),
          ),
        ),
      ));
    }
    if (_aggregateActivity) {
      for (final group in transcriptActivityGroups(rows)) {
        if (group.length == 1) {
          addRow(group.single);
          continue;
        }
        final first = group.first;
        final id = (first.previousTodoUpdates.firstOrNull ?? first.message).id!;
        final count = group.fold(
          0,
          (total, row) => total + 1 + row.previousTodoUpdates.length,
        );
        final attention = group.any(
          (row) => row.message.toolStatus != 'Completed',
        );
        final open =
            _submission._activityOverrides[id] ?? (!mayCollapse || attention);
        items.add((
          key: ValueKey(('activity', id)),
          builder: (_) => _activityHeader(
            count: count,
            open: open,
            attention: attention,
            onTap: () =>
                setState(() => _submission._activityOverrides[id] = !open),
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
      for (final (index, item) in items.indexed)
        item.key: items.length - 1 - index,
    };
    return ListView.builder(
      controller: _scroll,
      // Anchor to the latest row without estimating the height of older rows.
      reverse: true,
      keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
      padding: const EdgeInsets.fromLTRB(18, 18, 18, 12),
      itemCount: items.length,
      findChildIndexCallback: (key) => indices[key],
      itemBuilder: (context, index) {
        final item = items[items.length - 1 - index];
        return KeyedSubtree(key: item.key, child: item.builder(context));
      },
    );
  }

  Widget _activityHeader({
    required int count,
    required bool open,
    required bool attention,
    required VoidCallback onTap,
  }) {
    final theme = Theme.of(context);
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 4),
      child: Semantics(
        expanded: open,
        child: ListTile(
          minTileHeight: 48,
          onTap: onTap,
          leading: const Icon(LucideIcons300.layers, size: 17),
          title: Text('工具过程 · $count 项', style: theme.textTheme.bodySmall),
          subtitle: attention ? const Text('有进行中或未成功的工具') : null,
          trailing: Icon(
            open ? LucideIcons300.chevronDown : LucideIcons300.chevronRight,
            size: 17,
          ),
        ),
      ),
    );
  }

  Widget _composerRuntimeButton(RuntimePicker picker) {
    final theme = Theme.of(context);
    final isModel = picker == RuntimePicker.model;
    final summary = _runtimeSummary;
    final label = isModel
        ? summary?.modelLabel ?? 'Provider／模型'
        : switch (summary?.thinkingLevel) {
            final String level => runtimeThinkingLabel(level),
            null => '思考',
          };
    return Tooltip(
      message: picker.title,
      excludeFromSemantics: true,
      child: TextButton(
        onPressed: _canChangeRuntime && summary?.busy != true
            ? () => _showRuntime(picker)
            : null,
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
                semanticsLabel: '${picker.title}，$label',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            const Icon(LucideIcons300.chevronDown, size: 12),
          ],
        ),
      ),
    );
  }

  Widget _composer(bool running, double availableHeight) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    final showQueue =
        running &&
        !_cancelRequested &&
        !_stopping &&
        _access?.commands.contains('queue_message') == true &&
        _draft.text.trim().isNotEmpty &&
        _submission._attachments.isEmpty;
    final showAbort =
        running && !showQueue && _access?.commands.contains('abort') == true;
    final showContinue =
        !running &&
        !_submission.hasDraft &&
        (_pendingResume || _canContinueRun);
    final VoidCallback? action = showQueue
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
    final files = _submission._attachments;
    const paperclip = Icon(LucideIcons300.paperclip, size: 19);
    final attach = IconButton(
      tooltip: '添加附件',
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
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: colors.surface,
          borderRadius: workComposerRadius,
          border: Border.all(
            color: _composerFocused ? colors.onSurfaceVariant : colors.outline,
          ),
        ),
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
                        maxLines: compact ? 2 : 4,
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
                              ? '当前会话仅供查看'
                              : '输入消息',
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
                  if (inline)
                    for (final picker in RuntimePicker.values)
                      if (picker.supportedBy(commands))
                        IconButton(
                          tooltip: picker.title,
                          onPressed:
                              _canChangeRuntime && _runtimeSummary?.busy != true
                              ? () => _showRuntime(picker)
                              : null,
                          icon: Icon(
                            picker == RuntimePicker.model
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
                  if (showQueue && _access?.commands.contains('abort') == true)
                    IconButton(
                      tooltip: '停止生成',
                      onPressed: _canAbort ? _abort : null,
                      icon: const Icon(LucideIcons300.square, size: 17),
                    ),
                  IconButton(
                    tooltip: showQueue
                        ? '加入消息队列'
                        : showAbort
                        ? '停止生成'
                        : showContinue
                        ? '继续'
                        : '发送消息',
                    onPressed: action,
                    style: IconButton.styleFrom(
                      padding: EdgeInsets.zero,
                      minimumSize: const Size.square(48),
                      shape: const CircleBorder(),
                    ),
                    icon: DecoratedBox(
                      decoration: BoxDecoration(
                        shape: BoxShape.circle,
                        color: primary
                            ? colors.onSurface
                            : colors.surfaceContainerHighest,
                      ),
                      child: SizedBox.square(
                        dimension: 32,
                        child: Center(
                          child: !showAbort && _submission.sending
                              ? SizedBox.square(
                                  dimension: 15,
                                  child: CircularProgressIndicator(
                                    strokeWidth: 2,
                                    color: colors.onSurfaceVariant,
                                  ),
                                )
                              : Icon(
                                  showAbort
                                      ? LucideIcons300.square
                                      : showContinue
                                      ? LucideIcons300.play
                                      : LucideIcons300.arrowUp,
                                  size: 17,
                                  color: primary
                                      ? colors.surface
                                      : colors.onSurfaceVariant,
                                ),
                        ),
                      ),
                    ),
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
                  file.name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
            ),
            IconButton(
              tooltip: '移除 ${file.name}',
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
              label: _submission._readingAttachments ? '正在读取附件…' : '选择文件',
              description: 'PNG、JPEG 或 UTF-8 文本文件',
              onPressed: _canAddAttachments ? _pickAttachments : null,
            ),
            if (_submission._reclaimedImages.isNotEmpty)
              WorkPanelAction(
                icon: LucideIcons300.image,
                label: '恢复 ${_submission._reclaimedImages.length} 张退回的图片',
                description: '退回的图片保留在此会话，恢复后会加入草稿附件。',
                onPressed: _canAddAttachments ? _restoreReclaimedImages : null,
              ),
            if (_actionError case final error?)
              Padding(
                padding: const EdgeInsets.all(8),
                child: Semantics(
                  liveRegion: true,
                  child: Text(
                    error,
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
                dialog.title ?? '节点请求回答',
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
              const Text('请在电脑上处理此请求。'),
            ],
            if (typed) ...[
              const SizedBox(height: 10),
              TextField(
                controller: _input,
                contextMenuBuilder: workEditableMenu,
                enabled: enabled,
                onChanged: (_) => setState(() {}),
                maxLines: dialog.method == 'editor' ? 4 : 1,
                decoration: const InputDecoration(labelText: '回答'),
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
                    child: const Text('提交回答'),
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
                    child: const Text('确认'),
                  ),
                  OutlinedButton(
                    onPressed: !enabled ? null : () => widget.answer(false),
                    child: const Text('拒绝'),
                  ),
                ],
                TextButton(
                  onPressed: enabled ? widget.cancel : null,
                  child: const Text('取消请求'),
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
  const _ExecutionWaiting({required this.label});

  final String label;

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
    return Align(
      alignment: AlignmentDirectional.centerStart,
      child: Padding(
        padding: const EdgeInsetsDirectional.fromSTEB(18, 4, 18, 4),
        child: Semantics(
          liveRegion: true,
          child: Row(
            mainAxisSize: MainAxisSize.min,
            spacing: 4,
            children: [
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
              const SizedBox(width: 3),
              Flexible(
                child: Text(
                  widget.label,
                  style: theme.textTheme.labelSmall?.copyWith(color: color),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
