import 'dart:convert';
import 'dart:math' as math;

// ignore: deprecated_member_use
import 'package:flutter/material.dart';

final _hunk = RegExp(r'^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(?:\s|$)');

enum _LineKind { plain, hunk, added, removed }

typedef _DiffLine = ({int? oldLine, int? newLine, _LineKind kind});

class WorkCodeContent {
  WorkCodeContent(String text, {this.isDiff = false})
    : lines = const LineSplitter().convert(text),
      _replacement = false {
    if (isDiff) _numberDiff();
    _measureColumns();
  }

  void _measureColumns() {
    columns = lines.fold(0, (longest, line) {
      var width = 0;
      for (final rune in line.runes) {
        width += rune == 9 ? 4 : (rune >= 0x2e80 ? 2 : 1);
      }
      return math.max(longest, width);
    });
  }

  WorkCodeContent.replacement(this.lines) : isDiff = true, _replacement = true {
    for (final (index, line) in lines.indexed) {
      final kind = switch (line[0]) {
        '+' => _LineKind.added,
        '-' => _LineKind.removed,
        _ => _LineKind.plain,
      };
      _diff[index] = (oldLine: null, newLine: null, kind: kind);
    }
    _measureColumns();
  }

  final List<String> lines;
  final bool isDiff;
  final bool _replacement;
  bool hasCompleteDiff = false;

  int get added =>
      _diff.values.where((row) => row.kind == _LineKind.added).length;
  int get removed =>
      _diff.values.where((row) => row.kind == _LineKind.removed).length;
  final _diff = <int, _DiffLine>{};
  late final int columns;
  int _lastLine = 0;

  int get numberWidth => (isDiff ? _lastLine : lines.length).toString().length;

  void _numberDiff() {
    var oldLine = 0;
    var newLine = 0;
    var oldRemaining = 0;
    var newRemaining = 0;
    var valid = true;
    var hasHunk = false;
    for (var index = 0; index < lines.length; index++) {
      final line = lines[index];
      if (line.startsWith('@@ ')) {
        final match = _hunk.firstMatch(line);
        valid &= oldRemaining == 0 && newRemaining == 0 && match != null;
        oldLine = int.tryParse(match?.group(1) ?? '') ?? 0;
        oldRemaining = int.tryParse(match?.group(2) ?? '1') ?? 0;
        newLine = int.tryParse(match?.group(3) ?? '') ?? 0;
        newRemaining = int.tryParse(match?.group(4) ?? '1') ?? 0;
        if (match != null) {
          hasHunk = true;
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
        valid = false;
        oldRemaining = newRemaining = 0;
      }
    }
    hasCompleteDiff =
        valid && hasHunk && oldRemaining == 0 && newRemaining == 0;
  }
}

class WorkCodeView extends StatelessWidget {
  const WorkCodeView({super.key, required this.code, this.targetLine});

  final WorkCodeContent code;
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
        24 +
        gutter *
            (code._replacement
                ? 0
                : code.isDiff
                ? 2
                : 1) +
        charWidth * code.columns;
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
  final WorkCodeContent code;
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
                if (!code._replacement)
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
