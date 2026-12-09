import 'dart:typed_data';
import 'dart:ui' as ui;

// Keep the project browser on the app's shared Material theme.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import 'node/work_node.dart';
import 'work_code_view.dart';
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
    return _ReadView<WorkCodeContent>(
      load: () async => WorkCodeContent(
        await _read(() => widget.node.projectFile(widget.projectId, path)),
      ),
      content: (code, _) => code.lines.isEmpty
          ? _BrowserNotice(context.tr('空文件。', 'This file is empty.'))
          : WorkCodeView(code: code, targetLine: _line),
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
                child: _ReadView<WorkCodeContent>(
                  key: ValueKey(_staged),
                  load: () async => WorkCodeContent(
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
                      : WorkCodeView(code: code),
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
