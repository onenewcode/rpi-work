import 'dart:async';

// Use the same framework Material theme as the transcript actions.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';
import 'package:markdown/markdown.dart' as md;

import '../node/work_node.dart';
import '../work_controls.dart';
import '../work_language.dart';

const _channel = MethodChannel('rpi_work/reply_read_aloud');
typedef SynthesizeReply = Future<Uint8List> Function(String text, String voice);
typedef _ReplyIdentity = ({String sessionId, String replyId});

final _playback = _ReplyPlayback();
final _autoRead = _ReplyAutoRead();

/// Loads the saved opt-in before the conversation begins handling live replies.
Future<void> initializeReplyAutoRead() => _autoRead.load();

/// Opens the shared preference and playback controls.
Future<void> showReplyReadingSettings(BuildContext context) {
  unawaited(initializeReplyAutoRead());
  return showWorkPanel<void>(
    context,
    title: '回复朗读',
    englishTitle: 'Read replies aloud',
    builder: (context) => ListenableBuilder(
      listenable: Listenable.merge([_autoRead, _playback.owner]),
      builder: (context, _) => Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SwitchListTile(
            title: Text(
              context.tr('自动朗读新回复', 'Automatically read new replies'),
            ),
            subtitle: Text(
              context.tr(
                '在当前会话中，新回复完成时自动朗读。',
                'Read new replies aloud when they finish in this session.',
              ),
            ),
            value: _autoRead.enabled == true,
            onChanged: _autoRead.enabled == null || _autoRead.saving
                ? null
                : (enabled) => unawaited(_autoRead.save(enabled)),
          ),
          if (_autoRead.loading || _autoRead.saving)
            const LinearProgressIndicator(),
          if (_autoRead.feedback case final feedback?)
            Padding(
              padding: const EdgeInsets.all(12),
              child: Semantics(
                liveRegion: true,
                child: Text(context.tr(feedback.$1, feedback.$2)),
              ),
            ),
          if (_playback.owner.value != null)
            FilledButton.icon(
              onPressed: _playback.stop,
              icon: const Icon(LucideIcons300.square),
              label: Text(context.tr('停止朗读', 'Stop reading')),
            ),
        ],
      ),
    ),
  );
}

/// Reads a live completion supplied by the selected, current conversation.
/// The caller verifies route visibility and excludes loaded or replayed events.
void autoReadNewReply(
  String sessionId,
  String text, {
  required String replyId,
  required SynthesizeReply synthesize,
}) {
  final identity = (sessionId: sessionId, replyId: replyId);
  _autoRead.read(identity, text, synthesize);
}

/// Cancels automatic playback when its conversation is no longer current.
void stopAutoRead({String? sessionId}) => _playback.stopAutoRead(sessionId);

/// A playback control for a completed assistant reply. Supply both identifiers
/// to share the stop control with auto-read for the same reply.
class ReplyReadAloud extends StatefulWidget {
  const ReplyReadAloud({
    super.key,
    required this.text,
    required this.synthesize,
    this.sessionId,
    this.replyId,
  }) : assert((sessionId == null) == (replyId == null));

  final String text;
  final SynthesizeReply synthesize;
  final String? sessionId;
  final String? replyId;

  _ReplyIdentity? get _identity {
    final sessionId = this.sessionId;
    final replyId = this.replyId;
    if (sessionId == null || replyId == null) return null;
    return (sessionId: sessionId, replyId: replyId);
  }

  @override
  State<ReplyReadAloud> createState() => _ReplyReadAloudState();
}

class _ReplyReadAloudState extends State<ReplyReadAloud>
    with AutomaticKeepAliveClientMixin<ReplyReadAloud> {
  Object _anonymousOwner = Object();
  Object get _owner => widget._identity ?? _anonymousOwner;

  @override
  bool get wantKeepAlive => _playback.owner.value == _owner;

  @override
  void initState() {
    super.initState();
    _playback.owner.addListener(_playbackChanged);
  }

  @override
  void didUpdateWidget(covariant ReplyReadAloud oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.text != oldWidget.text ||
        widget._identity != oldWidget._identity) {
      _playback.releaseManualReply(oldWidget._identity ?? _anonymousOwner);
      _anonymousOwner = Object();
      updateKeepAlive();
    }
  }

  @override
  void dispose() {
    _playback.owner.removeListener(_playbackChanged);
    _playback.releaseManualReply(_owner);
    super.dispose();
  }

  void _playbackChanged() {
    setState(() {});
    updateKeepAlive();
  }

  @override
  Widget build(BuildContext context) {
    super.build(context);
    final playing = wantKeepAlive;
    return IconButton(
      tooltip: playing
          ? context.tr('停止朗读', 'Stop reading')
          : context.tr('朗读', 'Read aloud'),
      onPressed: _toggle,
      icon: Icon(
        playing ? LucideIcons300.square : LucideIcons300.volume2,
        size: 16,
      ),
    );
  }

  Future<void> _toggle() async {
    final owner = _owner;
    if (_playback.owner.value == owner) {
      _playback.stopIfOwner(owner);
      return;
    }
    final text = widget.text;
    final feedback = await _playback.start(owner, text, widget.synthesize);
    if (feedback == null ||
        !mounted ||
        _owner != owner ||
        widget.text != text) {
      return;
    }
    final messenger = ScaffoldMessenger.maybeOf(context);
    messenger?.hideCurrentSnackBar();
    messenger?.showSnackBar(
      SnackBar(
        content: Builder(
          builder: (context) => Text(context.tr(feedback.$1, feedback.$2)),
        ),
      ),
    );
  }
}

class _ReplyAutoRead extends ChangeNotifier {
  final _readReplies = <_ReplyIdentity>{};
  Future<void>? _loading;
  bool? enabled;
  bool saving = false;
  (String, String)? feedback;

  bool get loading => _loading != null;

  Future<void> load() {
    if (enabled != null) return Future<void>.value();
    return _loading ??= _load().whenComplete(() {
      _loading = null;
      notifyListeners();
    });
  }

  Future<void> _load() async {
    feedback = null;
    try {
      enabled =
          await _channel.invokeMethod<bool>('getAutoReadEnabled') ?? false;
    } on PlatformException {
      feedback = ('无法读取自动朗读设置。', 'Could not load the auto-read setting.');
    } on MissingPluginException {
      feedback = ('此设备暂不支持自动朗读。', 'Auto-read is unavailable on this device.');
    }
  }

  Future<void> save(bool value) async {
    if (saving || enabled == null || enabled == value) return;
    saving = true;
    feedback = null;
    if (!value) stopAutoRead();
    notifyListeners();
    try {
      await _channel.invokeMethod<void>('setAutoReadEnabled', {
        'enabled': value,
      });
      enabled = value;
    } on PlatformException {
      feedback = (
        '无法保存自动朗读设置，请重试。',
        'Could not save the auto-read setting. Try again.',
      );
    } on MissingPluginException {
      feedback = ('此设备暂不支持自动朗读。', 'Auto-read is unavailable on this device.');
    } finally {
      saving = false;
      notifyListeners();
    }
  }

  void read(_ReplyIdentity identity, String text, SynthesizeReply synthesize) {
    if (enabled != true ||
        saving ||
        WidgetsBinding.instance.lifecycleState != AppLifecycleState.resumed ||
        !_readReplies.add(identity) ||
        _playback.manualPlaying) {
      return;
    }
    if (_readReplies.length > 512) _readReplies.remove(_readReplies.first);
    unawaited(_playback.start(identity, text, synthesize, automatic: true));
  }
}

class _ReplyPlayback extends WidgetsBindingObserver {
  final owner = ValueNotifier<Object?>(null);
  Object? _session;
  bool _automatic = false;

  bool get manualPlaying => _session != null && !_automatic;

  Future<(String, String)?> start(
    Object request,
    String markdown,
    SynthesizeReply synthesize, {
    bool automatic = false,
  }) async {
    final chunks = _speechChunks(markdown).iterator;
    if (!chunks.moveNext()) {
      return ('这条回复没有可朗读的正文。', 'This reply has no text to read aloud.');
    }
    if (owner.value case final previous?) stopIfOwner(previous);

    final session = Object();
    _session = session;
    _automatic = automatic;
    WidgetsBinding.instance.addObserver(this);
    owner.value = request;
    try {
      do {
        final text = chunks.current;
        final voice = _han.hasMatch(text)
            ? 'zh-CN-XiaoxiaoNeural'
            : 'en-US-AriaNeural';
        final audio = await synthesize(text, voice);
        if (_session != session) return null;
        final finished = await _channel.invokeMethod<bool>('play', audio);
        if (finished != true) break;
      } while (_session == session && chunks.moveNext());
    } on NodeException catch (error) {
      if (_session != session) return null;
      return switch (error.status) {
        404 || 405 || 501 => (
          '当前节点未提供朗读服务，请更新桌面端或节点后重试。',
          'This node does not offer read-aloud. Update the desktop app or node, then try again.',
        ),
        401 || 403 => (
          '节点授权已结束，请重新连接后朗读。',
          'Node authorization expired. Reconnect to read aloud.',
        ),
        _ => (
          '节点朗读失败，请重试。',
          'The node could not read this reply aloud. Try again.',
        ),
      };
    } on PlatformException {
      if (_session == session) {
        return ('音频播放失败，请重试。', 'Audio playback failed. Try again.');
      }
    } on MissingPluginException {
      if (_session == session) {
        return ('此设备暂不支持朗读。', 'Read-aloud is unavailable on this device.');
      }
    } finally {
      if (_session == session) _clearOwner();
    }
    return null;
  }

  void releaseManualReply(Object request) {
    final session = _session;
    if (!manualPlaying || owner.value != request) return;
    // Wait until Flutter finishes updating the tree before notifying controls.
    scheduleMicrotask(() {
      if (_session == session) stop();
    });
  }

  void stopAutoRead(String? sessionId) {
    final identity = owner.value;
    if (_automatic &&
        identity is _ReplyIdentity &&
        (sessionId == null || identity.sessionId == sessionId)) {
      // Route and session changes can occur during widget updates or disposal.
      stop(deferNotification: true);
    }
  }

  void stopIfOwner(Object request) {
    if (owner.value == request) stop();
  }

  void stop({bool deferNotification = false}) {
    if (_session == null) return;
    _clearOwner(deferNotification: deferNotification);
    unawaited(_stopNative());
  }

  void _clearOwner({bool deferNotification = false}) {
    _session = null;
    _automatic = false;
    WidgetsBinding.instance.removeObserver(this);
    if (deferNotification) {
      scheduleMicrotask(() {
        if (_session == null) owner.value = null;
      });
    } else {
      owner.value = null;
    }
  }

  Future<void> _stopNative() async {
    try {
      await _channel.invokeMethod<void>('stop');
    } on PlatformException {
      // The Flutter queue is already cancelled.
    } on MissingPluginException {
      // Nothing is playing on this platform.
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if ((_automatic && state != AppLifecycleState.resumed) ||
        state == AppLifecycleState.hidden ||
        state == AppLifecycleState.paused ||
        state == AppLifecycleState.detached) {
      stop();
    }
  }
}

final _han = RegExp(r'\p{Script=Han}', unicode: true);
final _url = RegExp(
  r'''(?:[a-z][a-z0-9+.-]*://|www\.|mailto:)[^\s<>"'，。！？；、]+''',
  caseSensitive: false,
);
final _urlEnding = RegExp(r'[.!?,;:)\]]+$');
final _html = RegExp(r'<!--[\s\S]*?-->|</?[a-zA-Z][\w:-]*(?:\s[^<>]*?)?\s*/?>');
final _spaceBeforePunctuation = RegExp(r'[ \t]+(?=[,.!?;:，。！？；：、])');
final _whitespace = RegExp(r'\s+');
final _sentenceEnd = RegExp(
  r'''[。！？…]+[”’」』）)]*|[.!?]+["'”’」』）)]*(?=\s|$)|\n+''',
);
final _chunkBreak = RegExp(r'[\s,;:，；：、]');
final _speakable = RegExp(r'[\p{L}\p{N}]', unicode: true);
const _maxChunk = 240;

Iterable<String> _speechChunks(String markdown) sync* {
  final nodes = md.Document(
    extensionSet: md.ExtensionSet.gitHubFlavored,
    encodeHtml: false,
  ).parse(markdown);
  final prose = StringBuffer();
  for (final node in nodes) {
    _writeProse(node, prose);
  }
  final text = prose
      .toString()
      .replaceAll(_html, ' ')
      .replaceAllMapped(_url, (match) {
        return ' ${_urlEnding.stringMatch(match[0]!) ?? ''}';
      })
      .replaceAll(_spaceBeforePunctuation, '');
  var start = 0;
  for (final end in _sentenceEnd.allMatches(text)) {
    yield* _boundedChunks(text.substring(start, end.end));
    start = end.end;
  }
  yield* _boundedChunks(text.substring(start));
}

void _writeProse(md.Node node, StringBuffer prose) {
  if (node is md.Text) {
    prose.write(node.text);
    return;
  }
  if (node is! md.Element) return;
  final tag = node.tag;
  if (const {'pre', 'code', 'img', 'input', 'hr'}.contains(tag)) {
    prose.write(tag == 'pre' || tag == 'hr' ? '\n' : ' ');
    return;
  }
  if (tag == 'a' && node.attributes['href'] == 'mailto:${node.textContent}') {
    prose.write(' ');
    return;
  }
  final block = const {
    'p',
    'li',
    'blockquote',
    'h1',
    'h2',
    'h3',
    'h4',
    'h5',
    'h6',
    'tr',
  }.contains(tag);
  if (block) prose.write('\n');
  for (final child in node.children ?? const <md.Node>[]) {
    _writeProse(child, prose);
  }
  if (block || tag == 'br') prose.write('\n');
  if (tag == 'th' || tag == 'td') prose.write(' ');
}

Iterable<String> _boundedChunks(String sentence) sync* {
  final text = sentence.replaceAll(_whitespace, ' ').trim();
  var start = 0;
  while (start < text.length) {
    var end = start + _maxChunk;
    if (end >= text.length) {
      end = text.length;
    } else {
      final nearEnd = text.substring(end - 60, end);
      final breaks = _chunkBreak.allMatches(nearEnd);
      if (breaks.isNotEmpty) {
        end = end - 60 + breaks.last.end;
      } else if ((text.codeUnitAt(end) & 0xFC00) == 0xDC00) {
        end--;
      }
    }
    final chunk = text.substring(start, end).trim();
    if (_speakable.hasMatch(chunk)) yield chunk;
    start = end;
  }
}
