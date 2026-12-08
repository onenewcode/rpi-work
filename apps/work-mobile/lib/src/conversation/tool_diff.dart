part of 'transcript.dart';

String? _resultPatch(Object? value) {
  final record = _toolRecord(value);
  final details = _toolRecord(record?['details']);
  if (record?['redacted'] == true || details?['redacted'] == true) return null;
  return _toolText(details?['patch']);
}

class _ToolDiff {
  const _ToolDiff(this.code, {this.patch});

  static const _maxBytes = 128 * 1024;
  static const _maxLines = 2000;
  final WorkCodeContent code;
  final String? patch;

  static _ToolDiff? forMessage(ChatMessage message) {
    final output = message._body.trimLeft();
    for (final candidate in [
      message._toolPatch,
      for (final layer in _toolResultLayers(_structuredResult(message)))
        _resultPatch(layer),
      if (output.startsWith('diff --git ') || output.startsWith('--- ')) output,
    ]) {
      if (candidate == null || !_fits(candidate)) continue;
      final code = WorkCodeContent(candidate, isDiff: true);
      if (code.hasCompleteDiff) return _ToolDiff(code, patch: candidate);
    }
    return _requested(message);
  }

  static bool _fits(String text) =>
      text.length <= _maxBytes &&
      utf8.encode(text).length <= _maxBytes &&
      const LineSplitter().convert(text).length <= _maxLines;

  static _ToolDiff? _requested(ChatMessage message) {
    if (!const {
      'edit',
      'edit_file',
      'multiedit',
    }.contains(normalizeToolName(message.toolName))) {
      return null;
    }
    final args = _structuredArgs(message);
    final path = _toolField(args, const [
      'path',
      'filePath',
      'file_path',
      'file',
    ]);
    if (args == null ||
        path == null ||
        !_fits(path) ||
        path.contains(RegExp(r'[\r\n]'))) {
      return null;
    }
    final edits = args['edits'] ?? [args];
    if (edits is! List || edits.isEmpty || edits.length > _maxLines) {
      return null;
    }

    String? field(Map<Object?, Object?>? edit, List<String> keys) {
      for (final key in keys) {
        if (edit?[key] case final String text) return text;
      }
      return null;
    }

    final rows = [' $path'];
    var bytes = utf8.encode(path).length;
    var lineCount = 0;
    for (final edit in edits) {
      final record = _toolRecord(edit);
      final old = field(record, const [
        'oldText',
        'old_text',
        'old_string',
        'oldString',
        'old_content',
        'oldContent',
      ]);
      final next = field(record, const [
        'newText',
        'new_text',
        'new_string',
        'newString',
        'new_content',
        'newContent',
      ]);
      if (old == null ||
          next == null ||
          bytes + old.length + next.length > _maxBytes) {
        return null;
      }
      bytes += utf8.encode(old).length + utf8.encode(next).length;
      if (bytes > _maxBytes) return null;
      final before = const LineSplitter().convert(old);
      final after = const LineSplitter().convert(next);
      lineCount += before.length + after.length;
      if (lineCount > _maxLines) return null;
      var start = 0;
      while (start < before.length &&
          start < after.length &&
          before[start] == after[start]) {
        start++;
      }
      var oldEnd = before.length;
      var newEnd = after.length;
      while (oldEnd > start &&
          newEnd > start &&
          before[oldEnd - 1] == after[newEnd - 1]) {
        oldEnd--;
        newEnd--;
      }
      if (oldEnd == start && newEnd == start) continue;
      if (rows.length > 1) rows.add(' ⋯');
      rows.addAll(before.getRange(start, oldEnd).map((line) => '-$line'));
      rows.addAll(after.getRange(start, newEnd).map((line) => '+$line'));
    }
    return rows.length == 1
        ? null
        : _ToolDiff(WorkCodeContent.replacement(rows));
  }
}

Widget _toolDiffPreview(BuildContext context, ThemeData theme, _ToolDiff diff) {
  final dark = theme.brightness == Brightness.dark;
  final code = diff.code;
  final fontSize = theme.textTheme.bodySmall!.fontSize!;
  final rowHeight = MediaQuery.textScalerOf(context).scale(fontSize) * 1.6 + 2;
  return _toolSections([
    Wrap(
      spacing: 8,
      children: [
        _toolLabel(
          theme,
          diff.patch == null
              ? context.tr('编辑预览', 'Requested edit')
              : context.tr('变更差异', 'Diff'),
        ),
        Text(
          '+${code.added}',
          style: TextStyle(color: Color(dark ? 0xffaff5b4 : 0xff116329)),
        ),
        Text(
          '−${code.removed}',
          style: TextStyle(color: Color(dark ? 0xffffdcd7 : 0xff82071e)),
        ),
      ],
    ),
    SizedBox(
      height: (rowHeight * code.lines.length).clamp(0.0, 180.0),
      child: WorkCodeView(code: code),
    ),
  ], spacing: 4);
}
