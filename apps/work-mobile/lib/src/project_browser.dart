import 'dart:convert';
import 'dart:math' as math;
import 'dart:typed_data';
import 'dart:ui' as ui;

// Keep the project browser on the app's shared Material theme.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import 'node/work_node.dart';
import 'work_language.dart';
import 'work_controls.dart' show workNodeErrorLabel;

final _projectLineFragment = RegExp(
  r'^[Ll]?([1-9][0-9]*)(?:-[Ll]?[1-9][0-9]*)?$',
);
final _urlControl = RegExp(r'[\x00-\x1f\x7f-\x9f]');
final _badPercentEscape = RegExp(r'%(?![0-9a-fA-F]{2})');

/// Reads a Markdown destination as a project-relative file and optional line.
({String path, int? line})? projectFileLink(String? href) {
  if (href == null ||
      _urlControl.hasMatch(href) ||
      _badPercentEscape.hasMatch(href)) {
    return null;
  }
  final link = href.trim();
  final hash = link.indexOf('#');
  var rawPath = hash < 0 ? link : link.substring(0, hash);
  if (rawPath.startsWith('./')) rawPath = rawPath.substring(2);
  if (rawPath.contains('?')) return null;
  try {
    final segments = rawPath.split('/').map(Uri.decodeComponent).toList();
    if (segments.any((segment) => segment.contains('/'))) return null;
    final path = segments.join('/');
    if (!isProjectRelativePath(path)) return null;
    final line = hash < 0
        ? null
        : _projectLineFragment
              .firstMatch(Uri.decodeComponent(link.substring(hash + 1)))
              ?.group(1);
    return (path: path, line: line == null ? null : int.tryParse(line));
  } on FormatException {
    return null;
  } on ArgumentError {
    return null;
  }
}

Future<void> showProjectBrowser(
  BuildContext context,
  WorkNode node,
  String projectId, {
  String? initialPath,
  int? line,
  VoidCallback? authorizationLost,
}) => Navigator.of(context).push<void>(
  MaterialPageRoute(
    builder: (_) => _ProjectBrowser(
      node: node,
      projectId: projectId,
      initialPath: initialPath,
      line: line,
      authorizationLost: authorizationLost,
    ),
  ),
);

String _parentPath(String path) {
  final slash = path.lastIndexOf('/');
  return slash < 0 ? '' : path.substring(0, slash);
}

bool _isRaster(String path) =>
    const {
      'png',
      'jpg',
      'jpeg',
      'gif',
      'webp',
      'bmp',
    }.contains(path.split('.').last.toLowerCase()) &&
    path.contains('.');

class _ProjectBrowser extends StatefulWidget {
  const _ProjectBrowser({
    required this.node,
    required this.projectId,
    this.initialPath,
    this.line,
    this.authorizationLost,
  });

  final WorkNode node;
  final String projectId;
  final String? initialPath;
  final int? line;
  final VoidCallback? authorizationLost;

  @override
  State<_ProjectBrowser> createState() => _ProjectBrowserState();
}

class _ProjectBrowserState extends State<_ProjectBrowser> {
  late String? _file = widget.initialPath;
  late int? _line = widget.line;
  late String _directory = _parentPath(
    isProjectRelativePath(widget.initialPath ?? '') ? widget.initialPath! : '',
  );
  late bool _visitedDirectory = _file == null;
  bool _visitedChanges = false;
  bool _reportedAuthorizationLoss = false;
  int _tab = 0;
  ProjectChange? _change;
  bool _staged = false;

  Future<T> _read<T>(Future<T> Function() load) async {
    try {
      return await load();
    } on NodeException catch (error) {
      final notify = widget.authorizationLost;
      if (mounted &&
          error.authorizationLost &&
          notify != null &&
          !_reportedAuthorizationLoss) {
        _reportedAuthorizationLoss = true;
        final route = ModalRoute.of(context);
        if (route != null && route.isActive) {
          Navigator.of(context).removeRoute(route);
        }
        notify();
      }
      rethrow;
    }
  }

  bool get _canGoUp =>
      _tab == 0 ? _file != null || _directory.isNotEmpty : _change != null;

  void _goUp() {
    setState(() {
      if (_tab == 1) {
        _change = null;
      } else if (_file != null) {
        _file = null;
        _line = null;
        _visitedDirectory = true;
      } else {
        _directory = _parentPath(_directory);
      }
    });
  }

  @override
  Widget build(BuildContext context) => DefaultTabController(
    length: 2,
    child: PopScope<void>(
      canPop: !_canGoUp,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop && _canGoUp) _goUp();
      },
      child: Scaffold(
        appBar: AppBar(
          title: Text(context.tr('项目浏览', 'Project browser')),
          bottom: TabBar(
            onTap: (index) => setState(() {
              _tab = index;
              if (index == 1) _visitedChanges = true;
            }),
            tabs: [
              Tab(text: context.tr('文件', 'Files')),
              Tab(text: context.tr('变更', 'Changes')),
            ],
          ),
        ),
        body: SafeArea(
          top: false,
          child: IndexedStack(
            index: _tab,
            children: [
              _filesTab(),
              if (_visitedChanges) _changesTab() else const SizedBox.expand(),
            ],
          ),
        ),
      ),
    ),
  );

  Widget _filesTab() {
    final file = _file;
    return IndexedStack(
      index: file == null ? 0 : 1,
      children: [
        if (_visitedDirectory)
          _DirectoryView(
            key: ValueKey(_directory),
            path: _directory,
            load: (path, cursor) => _read(
              () => widget.node.projectDirectory(
                widget.projectId,
                path,
                cursor: cursor,
              ),
            ),
            open: (entry) => setState(() {
              if (entry.isDirectory) {
                _directory = entry.path;
              } else {
                _file = entry.path;
                _line = null;
              }
            }),
            goUp: _directory.isEmpty ? null : _goUp,
          )
        else
          const SizedBox.expand(),
        if (file != null)
          Column(
            key: ValueKey('file:$file'),
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              _BrowserHeader(
                path: file,
                subtitle: context.tr('只读预览', 'Read-only preview'),
                goUp: _goUp,
              ),
              Expanded(child: _filePreview(file)),
            ],
          ),
      ],
    );
  }

  Widget _filePreview(String path) {
    if (_isRaster(path)) {
      return _ReadView<Uint8List>(
        load: () async {
          final bytes = await _read(
            () => widget.node.projectImage(widget.projectId, path),
          );
          await _checkImageDimensions(bytes);
          return bytes;
        },
        content: (bytes, retry) =>
            _ImagePreview(bytes: bytes, path: path, retry: retry),
      );
    }
    return _ReadView<_CodeContent>(
      load: () async => _CodeContent(
        await _read(() => widget.node.projectFile(widget.projectId, path)),
      ),
      content: (code, _) => code.lines.isEmpty
          ? _BrowserNotice(context.tr('空文件。', 'This file is empty.'))
          : _CodeView(code: code, targetLine: _line),
    );
  }

  Widget _changesTab() {
    final change = _change;
    return IndexedStack(
      index: change == null ? 0 : 1,
      children: [
        _ReadView<ProjectGitStatus>(
          load: () =>
              _read(() => widget.node.projectGitStatus(widget.projectId)),
          content: (status, retry) => _ChangesList(
            status: status,
            refresh: retry,
            open: (change) => setState(() {
              _change = change;
              _staged = change.staged && !change.unstaged;
            }),
          ),
        ),
        if (change != null)
          Column(
            key: ValueKey(change.path),
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              _BrowserHeader(
                path: change.path,
                subtitle: _staged
                    ? context.tr('已暂存 · 统一 Diff', 'Staged · Unified diff')
                    : context.tr(
                        '工作区 · 统一 Diff',
                        'Working tree · Unified diff',
                      ),
                goUp: _goUp,
              ),
              if (change.staged && change.unstaged)
                Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 16,
                    vertical: 8,
                  ),
                  child: SegmentedButton<bool>(
                    segments: [
                      ButtonSegment(
                        value: false,
                        label: Text(context.tr('工作区', 'Working tree')),
                      ),
                      ButtonSegment(
                        value: true,
                        label: Text(context.tr('已暂存', 'Staged')),
                      ),
                    ],
                    selected: {_staged},
                    onSelectionChanged: (selected) =>
                        setState(() => _staged = selected.single),
                  ),
                ),
              Expanded(
                child: _ReadView<_CodeContent>(
                  key: ValueKey(_staged),
                  load: () async => _CodeContent(
                    await _read(
                      () => widget.node.projectDiff(
                        widget.projectId,
                        change.path,
                        staged: _staged,
                      ),
                    ),
                    isDiff: true,
                  ),
                  content: (code, _) => code.lines.isEmpty
                      ? _BrowserNotice(
                          context.tr(
                            '当前范围没有 Diff。',
                            'No diff for this selection.',
                          ),
                        )
                      : _CodeView(code: code),
                ),
              ),
            ],
          ),
      ],
    );
  }
}

class _BrowserHeader extends StatelessWidget {
  const _BrowserHeader({
    required this.path,
    this.subtitle,
    this.goUp,
    this.refresh,
  });

  final String path;
  final String? subtitle;
  final VoidCallback? goUp;
  final VoidCallback? refresh;

  @override
  Widget build(BuildContext context) => Column(
    children: [
      ListTile(
        minTileHeight: 52,
        leading: goUp == null
            ? null
            : IconButton(
                onPressed: goUp,
                tooltip: context.tr('返回上一级', 'Go up one level'),
                icon: const Icon(Icons.arrow_upward),
              ),
        title: Tooltip(
          message: path,
          child: Text(path, maxLines: 2, overflow: TextOverflow.ellipsis),
        ),
        subtitle: subtitle == null ? null : Text(subtitle!),
        trailing: refresh == null
            ? null
            : IconButton(
                onPressed: refresh,
                tooltip: context.tr('刷新', 'Refresh'),
                icon: const Icon(Icons.refresh),
              ),
      ),
      const Divider(),
    ],
  );
}

class _DirectoryView extends StatefulWidget {
  const _DirectoryView({
    super.key,
    required this.path,
    required this.load,
    required this.open,
    this.goUp,
  });

  final String path;
  final Future<ProjectDirectoryPage> Function(String path, String? cursor) load;
  final ValueChanged<ProjectEntry> open;
  final VoidCallback? goUp;

  @override
  State<_DirectoryView> createState() => _DirectoryViewState();
}

class _DirectoryViewState extends State<_DirectoryView> {
  final _entries = <ProjectEntry>[];
  final _seenCursors = <String>{};
  final _seenPaths = <String>{};
  String? _cursor;
  Object? _error;
  bool _loading = true;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final page = await widget.load(widget.path, _cursor);
      if (!mounted) return;
      final next = page.nextCursor;
      if (next != null && !_seenCursors.add(next)) {
        throw const NodeException('节点返回了重复的目录游标。');
      }
      setState(() {
        _entries.addAll(
          page.entries.where((entry) => _seenPaths.add(entry.path)),
        );
        _cursor = next;
        _loading = false;
      });
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _error = error;
        _loading = false;
      });
    }
  }

  void _start({bool refresh = false}) {
    if (_loading) return;
    setState(() {
      if (refresh) {
        _entries.clear();
        _seenCursors.clear();
        _seenPaths.clear();
        _cursor = null;
      }
      _error = null;
      _loading = true;
    });
    _load();
  }

  bool get _directoryChanged => switch (_error) {
    NodeException(status: 409) => true,
    _ => false,
  };

  Widget _footer() {
    final error = _error;
    if (_loading) return const _BrowserLoading();
    if (error != null) {
      return _BrowserNotice(
        _directoryChanged
            ? context.tr(
                '目录内容已变化，请刷新。',
                'This folder has changed. Refresh it to continue.',
              )
            : _readError(context, error),
        retry: () => _start(refresh: _directoryChanged),
        retryLabel: _directoryChanged
            ? context.tr('刷新目录', 'Refresh folder')
            : null,
      );
    }
    if (_cursor != null) {
      return Center(
        child: TextButton(
          onPressed: _start,
          child: Text(context.tr('加载更多', 'Load more')),
        ),
      );
    }
    return _entries.isEmpty
        ? _BrowserNotice(context.tr('此目录为空。', 'This folder is empty.'))
        : const SizedBox.shrink();
  }

  @override
  Widget build(BuildContext context) => Column(
    children: [
      _BrowserHeader(
        path: widget.path.isEmpty
            ? context.tr('项目根目录', 'Project root')
            : widget.path,
        goUp: widget.goUp,
        refresh: _loading ? null : () => _start(refresh: true),
      ),
      Expanded(
        child: ListView.builder(
          primary: false,
          itemCount: _entries.length + 1,
          itemBuilder: (_, index) {
            if (index == _entries.length) return _footer();
            final entry = _entries[index];
            return ListTile(
              leading: Icon(
                entry.isDirectory
                    ? Icons.folder_outlined
                    : Icons.description_outlined,
              ),
              title: Text(
                entry.name,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
              ),
              trailing: const Icon(Icons.chevron_right),
              onTap: () => widget.open(entry),
            );
          },
        ),
      ),
    ],
  );
}

class _ChangesList extends StatelessWidget {
  const _ChangesList({
    required this.status,
    required this.refresh,
    required this.open,
  });

  final ProjectGitStatus status;
  final VoidCallback refresh;
  final ValueChanged<ProjectChange> open;

  @override
  Widget build(BuildContext context) => Column(
    children: [
      _BrowserHeader(
        path: status.branch?.isNotEmpty == true
            ? status.branch!
            : context.tr('Git 变更', 'Git changes'),
        refresh: refresh,
      ),
      Expanded(
        child: !status.isRepository
            ? _BrowserNotice(
                context.tr(
                  '此项目没有 Git 仓库。',
                  'This project has no Git repository.',
                ),
              )
            : status.files.isEmpty
            ? _BrowserNotice(context.tr('没有 Git 变更。', 'No Git changes.'))
            : ListView.builder(
                primary: false,
                itemCount: status.files.length,
                itemBuilder: (context, index) {
                  final change = status.files[index];
                  final scope = switch ((change.staged, change.unstaged)) {
                    (true, true) => context.tr(
                      '已暂存、工作区',
                      'Staged and working tree',
                    ),
                    (true, false) => context.tr('已暂存', 'Staged'),
                    (false, true) when change.status == '??' => context.tr(
                      '未跟踪',
                      'Untracked',
                    ),
                    _ => context.tr('工作区', 'Working tree'),
                  };
                  return ListTile(
                    leading: const Icon(Icons.difference_outlined),
                    title: Text(
                      change.path,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                    ),
                    subtitle: Text(
                      [
                        scope,
                        if (change.originalPath != null) change.originalPath!,
                      ].join(' · '),
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                    ),
                    trailing: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Text(
                          change.status.trim(),
                          style: const TextStyle(fontFamily: 'monospace'),
                        ),
                        const Icon(Icons.chevron_right),
                      ],
                    ),
                    onTap: () => open(change),
                  );
                },
              ),
      ),
    ],
  );
}

class _ReadView<T> extends StatefulWidget {
  const _ReadView({super.key, required this.load, required this.content});

  final Future<T> Function() load;
  final Widget Function(T value, VoidCallback retry) content;

  @override
  State<_ReadView<T>> createState() => _ReadViewState<T>();
}

class _ReadViewState<T> extends State<_ReadView<T>> {
  late Future<T> _result = widget.load();

  void _retry() => setState(() => _result = widget.load());

  @override
  Widget build(BuildContext context) => FutureBuilder<T>(
    future: _result,
    builder: (context, snapshot) {
      if (snapshot.connectionState != ConnectionState.done) {
        return const _BrowserLoading();
      }
      if (snapshot.hasError) {
        return _BrowserNotice(
          _readError(context, snapshot.error!),
          retry: _retry,
        );
      }
      return widget.content(snapshot.requireData, _retry);
    },
  );
}

String _readError(BuildContext context, Object error) => switch (error) {
  NodeException(status: 404) => context.tr(
    '找不到此内容。',
    'This content could not be found.',
  ),
  NodeException(status: 413) => context.tr(
    '内容过大，无法预览。',
    'This content is too large to preview.',
  ),
  NodeException(status: 415) => context.tr(
    '无法预览此格式。',
    'This format cannot be previewed.',
  ),
  final NodeException error => workNodeErrorLabel(context, error),
  _ => context.tr('读取失败，请重试。', 'Could not load content. Try again.'),
};

class _BrowserLoading extends StatelessWidget {
  const _BrowserLoading();

  @override
  Widget build(BuildContext context) => Center(
    child: Padding(
      padding: const EdgeInsets.all(20),
      child: CircularProgressIndicator(
        semanticsLabel: context.tr('正在读取项目内容', 'Loading project content'),
      ),
    ),
  );
}

class _BrowserNotice extends StatelessWidget {
  const _BrowserNotice(this.message, {this.retry, this.retryLabel});

  final String message;
  final VoidCallback? retry;
  final String? retryLabel;

  @override
  Widget build(BuildContext context) => Center(
    child: Padding(
      padding: const EdgeInsets.all(20),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(message, textAlign: TextAlign.center),
          if (retry != null)
            TextButton(
              onPressed: retry,
              child: Text(retryLabel ?? context.tr('重试', 'Retry')),
            ),
        ],
      ),
    ),
  );
}

Future<void> _checkImageDimensions(Uint8List bytes) async {
  final buffer = await ui.ImmutableBuffer.fromUint8List(bytes);
  try {
    final descriptor = await ui.ImageDescriptor.encoded(buffer);
    try {
      // A small compressed image can still expand into a large decoded raster.
      if (descriptor.width > 10000 ||
          descriptor.height > 10000 ||
          descriptor.width * descriptor.height > 24000000) {
        throw const NodeException('图片尺寸过大，无法预览。', status: 413);
      }
    } finally {
      descriptor.dispose();
    }
  } finally {
    buffer.dispose();
  }
}

class _ImagePreview extends StatelessWidget {
  const _ImagePreview({
    required this.bytes,
    required this.path,
    required this.retry,
  });

  final Uint8List bytes;
  final String path;
  final VoidCallback retry;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.all(12),
    child: InteractiveViewer(
      maxScale: 4,
      child: Image(
        image: ResizeImage(
          MemoryImage(bytes),
          width: 1600,
          height: 1600,
          policy: ResizeImagePolicy.fit,
        ),
        fit: BoxFit.contain,
        semanticLabel: path,
        errorBuilder: (context, _, _) => _BrowserNotice(
          context.tr('无法显示此图片。', 'Could not display this image.'),
          retry: retry,
        ),
      ),
    ),
  );
}

final _hunk = RegExp(r'^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(?:\s|$)');

enum _LineKind { plain, hunk, added, removed }

typedef _DiffLine = ({int? oldLine, int? newLine, _LineKind kind});

class _CodeContent {
  _CodeContent(String text, {this.isDiff = false})
    : lines = const LineSplitter().convert(text) {
    if (isDiff) _numberDiff();
    columns = lines.fold(0, (longest, line) {
      var width = 0;
      for (final rune in line.runes) {
        width += rune == 9 ? 4 : (rune >= 0x2e80 ? 2 : 1);
      }
      return math.max(longest, width);
    });
  }

  final List<String> lines;
  final bool isDiff;
  final _diff = <int, _DiffLine>{};
  late final int columns;
  int _lastLine = 0;

  int get numberWidth => (isDiff ? _lastLine : lines.length).toString().length;

  void _numberDiff() {
    var oldLine = 0;
    var newLine = 0;
    var oldRemaining = 0;
    var newRemaining = 0;
    for (var index = 0; index < lines.length; index++) {
      final line = lines[index];
      if (line.startsWith('@@ ')) {
        final match = _hunk.firstMatch(line);
        oldLine = int.tryParse(match?.group(1) ?? '') ?? 0;
        oldRemaining = int.tryParse(match?.group(2) ?? '1') ?? 0;
        newLine = int.tryParse(match?.group(3) ?? '') ?? 0;
        newRemaining = int.tryParse(match?.group(4) ?? '1') ?? 0;
        if (match != null) {
          _diff[index] = (oldLine: null, newLine: null, kind: _LineKind.hunk);
        } else {
          oldRemaining = newRemaining = 0;
        }
        continue;
      }
      if (oldRemaining == 0 && newRemaining == 0) continue;
      final first = line.isEmpty ? '' : line[0];
      final row = switch (first) {
        '+' when newRemaining > 0 => (
          oldLine: null,
          newLine: newLine++,
          kind: _LineKind.added,
        ),
        '-' when oldRemaining > 0 => (
          oldLine: oldLine++,
          newLine: null,
          kind: _LineKind.removed,
        ),
        ' ' when oldRemaining > 0 && newRemaining > 0 => (
          oldLine: oldLine++,
          newLine: newLine++,
          kind: _LineKind.plain,
        ),
        _ => null,
      };
      if (row != null) {
        if (row.oldLine != null) oldRemaining--;
        if (row.newLine != null) newRemaining--;
        _lastLine = math.max(
          _lastLine,
          math.max(row.oldLine ?? 0, row.newLine ?? 0),
        );
        _diff[index] = row;
      } else if (first != '\\') {
        oldRemaining = newRemaining = 0;
      }
    }
  }
}

class _CodeView extends StatelessWidget {
  const _CodeView({required this.code, this.targetLine});

  final _CodeContent code;
  final int? targetLine;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final style = theme.textTheme.bodySmall!.copyWith(
      fontFamily: 'monospace',
      height: 1.5,
    );
    final scaler = MediaQuery.textScalerOf(context);
    final rowHeight = scaler.scale(style.fontSize!) * 1.6 + 2;
    final measure = TextPainter(
      text: TextSpan(text: '0', style: style),
      textDirection: TextDirection.ltr,
      textScaler: scaler,
    )..layout();
    final charWidth = measure.width;
    measure.dispose();
    final gutter = (code.numberWidth + 1) * charWidth + 8;
    final contentWidth =
        24 + gutter * (code.isDiff ? 2 : 1) + charWidth * code.columns;
    final target = targetLine;
    final highlight =
        target != null && target > 0 && target <= code.lines.length
        ? target
        : null;
    return LayoutBuilder(
      builder: (context, constraints) {
        final initialOffset = math.min(
          ((highlight ?? 1) - 1) * rowHeight,
          math.max(0.0, code.lines.length * rowHeight - constraints.maxHeight),
        );
        return SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: SizedBox(
            height: constraints.maxHeight,
            width: math.max(constraints.maxWidth, contentWidth),
            child: _CodeRows(
              initialOffset: initialOffset,
              rowHeight: rowHeight,
              code: code,
              style: style,
              gutter: gutter,
              highlight: highlight,
            ),
          ),
        );
      },
    );
  }
}

class _CodeRows extends StatefulWidget {
  const _CodeRows({
    required this.initialOffset,
    required this.rowHeight,
    required this.code,
    required this.style,
    required this.gutter,
    this.highlight,
  });

  final double initialOffset;
  final double rowHeight;
  final _CodeContent code;
  final TextStyle style;
  final double gutter;
  final int? highlight;

  @override
  State<_CodeRows> createState() => _CodeRowsState();
}

class _CodeRowsState extends State<_CodeRows> {
  late final _scroll = ScrollController(
    initialScrollOffset: widget.initialOffset,
  );

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final dark = colors.brightness == Brightness.dark;
    final gutterStyle = widget.style.copyWith(color: colors.onSurfaceVariant);
    final code = widget.code;
    Widget number(int? number, TextStyle style) => SizedBox(
      width: widget.gutter,
      child: Padding(
        padding: const EdgeInsets.only(right: 8),
        child: Text(
          number?.toString() ?? '',
          textAlign: TextAlign.right,
          style: style,
        ),
      ),
    );

    return ListView.builder(
      controller: _scroll,
      itemExtent: widget.rowHeight,
      itemCount: code.lines.length,
      itemBuilder: (_, index) {
        final row = code._diff[index];
        final line = code.lines[index];
        final selected = widget.highlight == index + 1;
        final (background, gutter, ink) = switch ((row?.kind, dark)) {
          (_LineKind.added, false) => (
            const Color(0xffdafbe1),
            const Color(0xffaceebb),
            const Color(0xff116329),
          ),
          (_LineKind.added, true) => (
            const Color(0xff122a20),
            const Color(0xff1a4130),
            const Color(0xffaff5b4),
          ),
          (_LineKind.removed, false) => (
            const Color(0xffffebe9),
            const Color(0xffffcecb),
            const Color(0xff82071e),
          ),
          (_LineKind.removed, true) => (
            const Color(0xff341e22),
            const Color(0xff54272d),
            const Color(0xffffdcd7),
          ),
          (_LineKind.hunk, false) => (
            const Color(0xffddf4ff),
            const Color(0xffb6e3ff),
            const Color(0xff0550ae),
          ),
          (_LineKind.hunk, true) => (
            const Color(0xff192b42),
            const Color(0xff243d5b),
            const Color(0xffa5d6ff),
          ),
          _ => (
            selected ? colors.secondaryContainer : colors.surface,
            null,
            null,
          ),
        };
        final fileHeader =
            code.isDiff && row == null && line.startsWith('diff --git ');
        final lineStyle = widget.style.copyWith(
          color:
              ink ??
              (code.isDiff && row == null && !fileHeader
                  ? colors.onSurfaceVariant
                  : colors.onSurface),
          fontWeight: fileHeader ? FontWeight.w600 : null,
        );
        final numberStyle = ink == null
            ? gutterStyle
            : gutterStyle.copyWith(color: ink);
        return Semantics(
          selected: selected ? true : null,
          child: ColoredBox(
            color: background,
            child: Row(
              textDirection: TextDirection.ltr,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                ColoredBox(
                  color: gutter ?? background,
                  child: Row(
                    textDirection: TextDirection.ltr,
                    children: [
                      if (code.isDiff) number(row?.oldLine, numberStyle),
                      number(
                        code.isDiff ? row?.newLine : index + 1,
                        numberStyle,
                      ),
                    ],
                  ),
                ),
                Expanded(
                  child: Align(
                    alignment: Alignment.centerLeft,
                    child: Text(
                      line.replaceAll('\t', '    '),
                      style: lineStyle,
                      textDirection: TextDirection.ltr,
                      softWrap: false,
                      maxLines: 1,
                      overflow: TextOverflow.visible,
                    ),
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}
