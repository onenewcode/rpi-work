part of 'work_node.dart';

const _projectImageLimit = 20 * 1024 * 1024;
// Allow room for JSON escaping around the native 1 MiB file and 2 MiB Git caps.
const _projectJsonLimit = 16 * 1024 * 1024;
const _projectErrorLimit = 4096;
const _rasterTypes = {
  'image/png',
  'image/jpeg',
  'image/gif',
  'image/webp',
  'image/bmp',
};

/// Validates a decoded path against the project browser's private-path policy.
bool isProjectRelativePath(String path) {
  if (path.contains('\\') ||
      path.contains(':') ||
      _controlPattern.hasMatch(path)) {
    return false;
  }
  return path.split('/').every((part) {
    final name = part.toLowerCase();
    return name.isNotEmpty &&
        !const {
          '.',
          '..',
          '.git',
          '.rpi',
          'node_modules',
          'target',
          '.deploy',
        }.contains(name) &&
        !name.startsWith('.env');
  });
}

typedef ProjectEntry = ({String name, String path, bool isDirectory});
typedef ProjectDirectoryPage = ({
  List<ProjectEntry> entries,
  String? nextCursor,
});
typedef ProjectChange = ({
  String path,
  String? originalPath,
  String status,
  bool staged,
  bool unstaged,
});
typedef ProjectGitStatus = ({
  bool isRepository,
  String? branch,
  List<ProjectChange> files,
});

extension ProjectReads on WorkNode {
  Future<ProjectDirectoryPage> projectDirectory(
    String projectId,
    String path, {
    String? cursor,
  }) => _projectJson(
    projectId,
    ['files'],
    path: path,
    allowRoot: true,
    query: {'page': '1', 'cursor': ?cursor},
    decode: (data) {
      if (data['path'] != path) throw const FormatException();
      final entries = _array(data['entries'], (value) {
        final entry = _object(value);
        final name = _string(entry['name']);
        final child = _string(entry['path']);
        final kind = _string(entry['kind']);
        if (name.contains('/') ||
            child != (path.isEmpty ? name : '$path/$name') ||
            (kind != 'directory' && kind != 'file') ||
            _integer(entry['size']) < 0) {
          throw const FormatException();
        }
        return (name: name, path: child, isDirectory: kind == 'directory');
      });
      final pagination = data['pagination'];
      String? nextCursor;
      if (pagination == null) {
        if (cursor != null) throw const FormatException();
      } else {
        final page = _object(pagination);
        final complete = _boolean(page['complete']);
        nextCursor = _optionalString(page['nextCursor']);
        if (entries.length > 200 ||
            (complete && nextCursor != null) ||
            (!complete &&
                (entries.isEmpty ||
                    nextCursor == null ||
                    nextCursor.isEmpty ||
                    nextCursor.length > 128 ||
                    _controlPattern.hasMatch(nextCursor) ||
                    nextCursor == cursor))) {
          throw const FormatException();
        }
      }
      return (
        entries: entries
            .where((entry) => isProjectRelativePath(entry.path))
            .toList(growable: false),
        nextCursor: nextCursor,
      );
    },
  );

  Future<String> projectFile(String projectId, String path) => _projectJson(
    projectId,
    ['file'],
    path: path,
    decode: (data) {
      if (data['path'] != path) throw const FormatException();
      return _string(data['content']);
    },
  );

  Future<Uint8List> projectImage(String projectId, String path) => _projectGet(
    projectId,
    ['image'],
    path: path,
    accept: _rasterTypes.join(', '),
    limit: _projectImageLimit,
    mediaTypes: _rasterTypes,
    decode: (bytes, mime) {
      final matches = switch (mime) {
        'image/png' => _hasImagePrefix(bytes, const [
          137,
          80,
          78,
          71,
          13,
          10,
          26,
          10,
        ]),
        'image/jpeg' => _hasImagePrefix(bytes, const [255, 216, 255]),
        'image/gif' =>
          _hasImagePrefix(bytes, ascii.encode('GIF87a')) ||
              _hasImagePrefix(bytes, ascii.encode('GIF89a')),
        'image/webp' =>
          _hasImagePrefix(bytes, ascii.encode('RIFF')) &&
              _hasImagePrefix(bytes, ascii.encode('WEBP'), offset: 8),
        'image/bmp' => _hasImagePrefix(bytes, ascii.encode('BM')),
        _ => false,
      };
      if (!matches) throw const NodeException('图片格式与内容不符。', status: 415);
      return bytes;
    },
  );

  Future<ProjectGitStatus> projectGitStatus(String projectId) => _projectJson(
    projectId,
    ['git', 'status'],
    decode: (data) {
      final files = _array(data['files'], (value) {
        final file = _object(value);
        final original = _optionalString(file['originalPath']);
        return (
          path: _string(file['path']),
          originalPath: original != null && isProjectRelativePath(original)
              ? original
              : null,
          status: _string(file['status']),
          staged: _boolean(file['staged']),
          unstaged: _boolean(file['unstaged']),
        );
      });
      return (
        isRepository: _boolean(data['isRepository']),
        branch: _optionalString(data['branch']),
        files: files
            .where((file) => isProjectRelativePath(file.path))
            .toList(growable: false),
      );
    },
  );

  Future<String> projectDiff(
    String projectId,
    String path, {
    required bool staged,
  }) => _projectJson(
    projectId,
    ['git', 'diff'],
    path: path,
    query: {'staged': '$staged'},
    decode: (data) {
      if (data['path'] != path ||
          (data['staged'] != null && data['staged'] != staged)) {
        throw const FormatException();
      }
      return _string(data['patch']);
    },
  );

  Future<T> _projectJson<T>(
    String projectId,
    List<String> endpoint, {
    String? path,
    bool allowRoot = false,
    Map<String, String> query = const {},
    required T Function(Json) decode,
  }) => _projectGet(
    projectId,
    endpoint,
    path: path,
    allowRoot: allowRoot,
    query: query,
    accept: 'application/json',
    limit: _projectJsonLimit,
    decode: (bytes, _) => decode(_object(jsonDecode(utf8.decode(bytes)))),
  );

  // The shared JSON request helper collects its response before decoding. These
  // reads need a streaming limit and, for raster previews, raw bytes.
  Future<T> _projectGet<T>(
    String projectId,
    List<String> endpoint, {
    String? path,
    bool allowRoot = false,
    Map<String, String> query = const {},
    required String accept,
    required int limit,
    Set<String>? mediaTypes,
    required T Function(Uint8List, String?) decode,
  }) async {
    if (!_validRealtimeId(projectId) ||
        const {'.', '..'}.contains(projectId) ||
        projectId.contains('/') ||
        projectId.contains('\\')) {
      throw const NodeException('无效的项目 ID。');
    }
    if (path != null &&
        !(allowRoot && path.isEmpty) &&
        !isProjectRelativePath(path)) {
      throw const NodeException('无效的项目路径。');
    }
    final cookie = _sessionCookie();
    final url = _url(
      ['projects', projectId, ...endpoint],
      {'path': ?path, ...query},
    );
    HttpClientRequest? pending;
    try {
      final request = await _http.getUrl(url).timeout(_timeout);
      pending = request;
      request
        ..followRedirects = false
        ..headers.set('x-rpi-web', '1')
        ..headers.set(HttpHeaders.acceptHeader, accept)
        ..headers.set(HttpHeaders.cookieHeader, cookie);
      final response = await request.close().timeout(_timeout);
      final status = response.statusCode;
      if (status == 403) {
        // A project path can be denied while the node session is still valid.
        await _checkProjectForbidden(response);
      }
      final mime = response.headers.contentType?.mimeType.toLowerCase();
      if (status < 200 ||
          status >= 300 ||
          (mediaTypes != null && !mediaTypes.contains(mime))) {
        await response.listen(null).cancel();
        if (status < 200 || status >= 300) throw _httpError(status);
        throw const NodeException('此图片格式无法预览。', status: 415);
      }
      return decode(await _readProjectBody(response, limit), mime);
    } on FormatException {
      throw const NodeException(_invalidResponse);
    } on TimeoutException {
      pending?.abort();
      throw const NodeException('The node did not respond in time.');
    } on IOException {
      throw const NodeException('The connection to the node failed.');
    }
  }
}

class _ProjectPathDenied extends NodeException {
  const _ProjectPathDenied() : super('无法访问此项目路径。', status: 403);

  @override
  bool get authorizationLost => false;
}

Future<Never> _checkProjectForbidden(HttpClientResponse response) async {
  bool sharingDisabled = false;
  try {
    final bytes = await _readProjectBody(response, _projectErrorLimit);
    final data = _object(jsonDecode(utf8.decode(bytes)));
    sharingDisabled = data['code'] == 'sharing_disabled';
  } on FormatException {
    // Some intermediaries return a plain-text or empty denial.
  } on NodeException {
    // The error body can be discarded once it exceeds the read limit.
  }
  if (sharingDisabled) throw _httpError(403);
  throw const _ProjectPathDenied();
}

Future<Uint8List> _readProjectBody(
  HttpClientResponse response,
  int limit,
) async {
  const tooLarge = NodeException('内容过大，无法预览。', status: 413);
  if (response.contentLength > limit) {
    await response.listen(null).cancel();
    throw tooLarge;
  }
  final chunks = StreamIterator(response);
  final bytes = BytesBuilder(copy: false);
  Future<Uint8List> collect() async {
    while (await chunks.moveNext()) {
      final chunk = chunks.current;
      if (chunk.length > limit - bytes.length) throw tooLarge;
      bytes.add(chunk);
    }
    return bytes.takeBytes();
  }

  try {
    return await collect().timeout(_timeout);
  } finally {
    await chunks.cancel();
  }
}

bool _hasImagePrefix(Uint8List bytes, List<int> signature, {int offset = 0}) {
  if (bytes.length < offset + signature.length) return false;
  for (var i = 0; i < signature.length; i++) {
    if (bytes[offset + i] != signature[i]) return false;
  }
  return true;
}
