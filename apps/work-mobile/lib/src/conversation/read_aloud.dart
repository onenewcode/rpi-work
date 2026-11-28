import 'dart:async';

// Use the same framework Material theme as the transcript actions.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';
import 'package:markdown/markdown.dart' as md;

/// A manual playback control for a completed assistant reply.
class ReplyReadAloud extends StatefulWidget {
  const ReplyReadAloud({super.key, required this.text});

  final String text;

  @override
  State<ReplyReadAloud> createState() => _ReplyReadAloudState();
}

final _playback = _ReplyPlayback();

class _ReplyReadAloudState extends State<ReplyReadAloud>
    with AutomaticKeepAliveClientMixin<ReplyReadAloud> {
  Object _owner = Object();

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
    if (widget.text != oldWidget.text) {
      _releaseReply();
      _owner = Object();
      updateKeepAlive();
    }
  }

  @override
  void dispose() {
    _playback.owner.removeListener(_playbackChanged);
    _releaseReply();
    super.dispose();
  }

  void _releaseReply() {
    final owner = _owner;
    // Notify the other controls after Flutter finishes updating this tree.
    if (_playback.owner.value == owner) {
      scheduleMicrotask(() => _playback.stopIfOwner(owner));
    }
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
      tooltip: playing ? '停止朗读' : '朗读',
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
    final feedback = await _playback.start(owner, widget.text);
    if (feedback == null || !mounted || _owner != owner) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    messenger?.hideCurrentSnackBar();
    messenger?.showSnackBar(SnackBar(content: Text(feedback)));
  }
}

class _ReplyPlayback extends WidgetsBindingObserver {
  static const _channel = MethodChannel('rpi_work/reply_read_aloud');
  final owner = ValueNotifier<Object?>(null);
  Object? _session;

  Future<String?> start(Object request, String markdown) async {
    final chunks = _speechChunks(markdown).iterator;
    if (!chunks.moveNext()) return '这条回复没有可朗读的正文。';
    if (owner.value case final previous?) stopIfOwner(previous);

    final session = Object();
    _session = session;
    WidgetsBinding.instance.addObserver(this);
    owner.value = request;
    var language = 'en-US';
    try {
      do {
        final text = chunks.current;
        language = _han.hasMatch(text) ? 'zh-CN' : 'en-US';
        final finished = await _channel.invokeMethod<bool>('speak', {
          'text': text,
          'language': language,
        });
        if (finished != true) break;
      } while (_session == session && chunks.moveNext());
    } on PlatformException catch (error) {
      if (_session != session) return null;
      if (error.code == 'voice_unavailable') {
        final name = language == 'zh-CN' ? '中文' : '英文';
        return '没有可用的$name朗读语音。请在系统设置中下载或启用$name语音后重试。';
      }
      if (error.code == 'engine_unavailable') {
        return '朗读引擎不可用。请在系统设置中启用文字转语音后重试。';
      }
      return '朗读失败，请重试。';
    } on MissingPluginException {
      if (_session == session) return '此设备暂不支持朗读。';
    } finally {
      if (_session == session) _clearOwner();
    }
    return null;
  }

  void stopIfOwner(Object request) {
    if (owner.value != request) return;
    _clearOwner();
    unawaited(_stopNative());
  }

  void _clearOwner() {
    _session = null;
    WidgetsBinding.instance.removeObserver(this);
    owner.value = null;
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
    if (state == AppLifecycleState.hidden ||
        state == AppLifecycleState.paused ||
        state == AppLifecycleState.detached) {
      if (owner.value case final request?) stopIfOwner(request);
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
