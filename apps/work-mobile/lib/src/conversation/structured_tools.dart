part of 'transcript.dart';

String _structuredToolName(ChatMessage message) => (message.toolName ?? '')
    .trim()
    .toLowerCase()
    .replaceFirst(RegExp(r'^functions\.'), '');

bool _toolWaiting(ChatMessage message) =>
    message.toolStatus == 'Running' || message.toolStatus == 'Pending';

bool isTodoUpdate(ChatMessage message) =>
    message.isTool &&
    _structuredToolName(message) == 'todo' &&
    !_structuredToolFailed(message) &&
    (_toolWaiting(message) || _todoProgress(message) != null);

String? structuredToolSummary(ChatMessage message) =>
    switch (_structuredToolName(message)) {
      'todo' => switch (_todoProgress(message)) {
        final progress? => '任务进度 · ${progress.done}/${progress.total} 项已完成',
        null => isTodoUpdate(message) ? '任务进度' : null,
      },
      'ask' || 'ask_user' => switch (_askQuestions(message)) {
        final questions? =>
          '询问用户 · ${questions.map((item) => item.prompt).join(' · ')}',
        null => null,
      },
      'delegate_task' => switch (_delegation(message)) {
        final task? => '委派任务 · ${_toolSummaryLine(task.task)}',
        null => null,
      },
      final name when _shellTools.contains(name) => switch (_shellCommand(
        message,
      )) {
        final command? => '命令 · ${_toolSummaryLine(command)}',
        null => null,
      },
      _ => null,
    };

Widget? structuredToolDetails(ChatMessage message, ThemeData theme) {
  final name = _structuredToolName(message);
  return switch (name) {
    'todo' => switch (_todoProgress(message)) {
      final progress? => _todoDetails(progress, theme),
      null when isTodoUpdate(message) => Text(
        '等待任务进度',
        style: theme.textTheme.bodySmall,
      ),
      null => null,
    },
    'ask' || 'ask_user' => switch (_askQuestions(message)) {
      final questions? => _askDetails(message, questions, theme),
      null => null,
    },
    'delegate_task' => switch (_delegation(message)) {
      final task? => _delegationDetails(message, task, theme),
      null => null,
    },
    _ when _shellTools.contains(name) => switch (_shellCommand(message)) {
      final command? => _shellDetails(message, command, theme),
      null => null,
    },
    _ => null,
  };
}

String _toolSummaryLine(String text) {
  final lines = text.trim().split(RegExp(r'[\r\n]'));
  final runes = lines.first.runes.take(121).toList();
  return '${String.fromCharCodes(runes.take(120))}'
      '${lines.length > 1 || runes.length > 120 ? '…' : ''}';
}

bool _structuredToolFailed(ChatMessage message) =>
    message.toolStatus == 'Failed' || message.toolError != null;

Object? _decodeToolJson(Object? value) {
  if (value is! String) return value;
  final source = value.trimLeft();
  if (!source.startsWith('{') && !source.startsWith('[')) return value;
  try {
    return jsonDecode(source);
  } on FormatException {
    return value;
  }
}

Map<Object?, Object?>? _toolRecord(Object? value) =>
    value is Map<Object?, Object?> ? value : null;

String? _toolText(Object? value) =>
    value is String && value.trim().isNotEmpty ? value : null;

String? _toolField(Map<Object?, Object?>? record, List<String> keys) {
  for (final key in keys) {
    if (_toolText(record?[key]) case final text?) return text.trim();
  }
  return null;
}

Map<Object?, Object?>? _structuredArgs(ChatMessage message) => _toolRecord(
  _decodeToolJson(message.rawToolArguments ?? message.toolArguments),
);

Object? _structuredResult(ChatMessage message) =>
    message.rawToolResult ?? _toolText(message.text);

// Only public text blocks are candidates for a nested tool response.
String? _toolBlockText(Object? value) {
  if (value is! List) return _toolText(value);
  return _toolText(
    [
      for (final block in value)
        if (block is String && block.trim().isNotEmpty)
          block
        else if (_toolRecord(block) case final item?)
          if (item['type'] == 'text' &&
              item['redacted'] != true &&
              !item.containsKey('reasoning') &&
              !item.containsKey('thinking'))
            ?_toolText(item['text']),
    ].join('\n'),
  );
}

// Snapshots can contain text blocks around JSON that arrives as a map in live
// events. Keep each recognized envelope so sibling details remain available.
Iterable<Object> _toolResultLayers(Object? result) sync* {
  var value = result;
  for (var depth = 0; depth < 6 && value != null; depth++) {
    final decoded = _decodeToolJson(value);
    if (_toolRecord(decoded) case final record?) {
      if (record['redacted'] == true ||
          record.containsKey('reasoning') ||
          record.containsKey('thinking')) {
        return;
      }
      yield record;
      value = record['content'] ?? record['text'];
    } else if (decoded is List) {
      value = _toolBlockText(decoded);
    } else {
      if (_toolText(decoded) case final text?) {
        final start = text.trimLeft();
        // Plain checklist rows can also begin with a bracket.
        if ((!start.startsWith('{') && !start.startsWith('[')) ||
            _todoLine.hasMatch(start.split('\n').first)) {
          yield text;
        }
      }
      return;
    }
  }
}

Widget _toolSections(List<Widget> children, {double spacing = 8}) => Column(
  crossAxisAlignment: CrossAxisAlignment.start,
  spacing: spacing,
  children: children,
);

Widget _toolLabel(ThemeData theme, String label) => Text(
  label,
  style: theme.textTheme.labelMedium?.copyWith(
    color: theme.colorScheme.onSurfaceVariant,
  ),
);

Widget _structuredText(ThemeData theme, String text, {Color? color}) =>
    SelectableText(
      text,
      style: theme.textTheme.bodySmall?.copyWith(color: color),
      contextMenuBuilder: workEditableMenu,
    );

typedef _TodoEntry = ({String text, String status});
typedef _TodoProgress = ({List<_TodoEntry> items, int done, int total});
final _todoLine = RegExp(r'^\s*\[([✓✔xX• ])\]\s*(?:#\d+:\s*)?(.+)$');
final _todoCount = RegExp(r'^(\d+)/(\d+) completed$');
const _maxExactToolInteger = 9007199254740991;

_TodoProgress? _todoProgress(ChatMessage message) {
  if (_structuredToolFailed(message)) return null;
  List<_TodoEntry>? state;
  for (final layer in _toolResultLayers(_structuredResult(message))) {
    if (layer is String) {
      final lines = layer.trim().split('\n');
      final items = <_TodoEntry>[];
      for (final line in lines) {
        final entry = _todoLine.firstMatch(line.trimRight());
        final text = entry?.group(2)?.trim();
        if (text == null || text.isEmpty) continue;
        final status = switch (entry?.group(1)) {
          ' ' => 'pending',
          '•' => 'in_progress',
          _ => 'completed',
        };
        items.add((text: text, status: status));
      }
      final visibleDone = _todoDone(items);
      final header = lines.first.trim();
      if (header == 'No todos' && lines.length == 1) {
        return (items: const [], done: 0, total: 0);
      }
      final counts = _todoCount.firstMatch(header);
      if (counts != null) {
        final done = int.tryParse(counts.group(1)!);
        final total = int.tryParse(counts.group(2)!);
        if (done != null &&
            total != null &&
            total <= _maxExactToolInteger &&
            done <= total &&
            done >= visibleDone &&
            total - done >= items.length - visibleDone &&
            (items.isNotEmpty || lines.length == 1)) {
          return (items: items, done: done, total: total);
        }
      }
      if (state == null && items.isNotEmpty) {
        return (items: items, done: visibleDone, total: items.length);
      }
    } else if (_toolRecord(layer) case final record?) {
      final details = _toolRecord(record['details']);
      if (_toolField(details, const ['error']) != null) return null;
      final rows = details?['todos'] ?? record['todos'];
      if (rows is! List) continue;
      final items = <_TodoEntry>[];
      for (final row in rows) {
        final item = _toolRecord(row);
        final text = _toolField(item, const ['text']);
        final status = switch (item?['status']) {
          'completed' ||
          'in_progress' ||
          'pending' => item!['status'] as String,
          _ when item?['done'] == true => 'completed',
          _ when item?['done'] == false => 'pending',
          _ => null,
        };
        if (text != null && status != null) {
          items.add((text: text, status: status));
        }
      }
      if (items.length == rows.length) state = items;
    }
  }
  return state == null
      ? null
      : (items: state, done: _todoDone(state), total: state.length);
}

int _todoDone(List<_TodoEntry> items) =>
    items.where((item) => item.status == 'completed').length;

Widget _todoDetails(_TodoProgress progress, ThemeData theme) => _toolSections([
  _toolLabel(theme, '${progress.done}/${progress.total} 项任务已完成'),
  if (progress.total > 0)
    LinearProgressIndicator(
      value: progress.done / progress.total,
      semanticsLabel: '任务完成进度',
    ),
  if (progress.total == 0)
    Text('暂无任务', style: theme.textTheme.bodySmall)
  else if (progress.items.isEmpty)
    Text('仅有进度汇总，未返回任务明细。', style: theme.textTheme.bodySmall)
  else if (progress.items.length < progress.total)
    Text(
      '显示 ${progress.items.length} 项，共 ${progress.total} 项',
      style: theme.textTheme.bodySmall,
    ),
  for (final item in progress.items)
    Builder(
      builder: (context) {
        final (icon, label) = switch (item.status) {
          'completed' => (LucideIcons300.check, '已完成'),
          'in_progress' => (LucideIcons300.loader, '进行中'),
          _ => (LucideIcons300.circle, '待处理'),
        };
        return Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 8,
          children: [
            Icon(icon, size: 15, semanticLabel: label),
            Expanded(child: _structuredText(theme, item.text)),
          ],
        );
      },
    ),
]);

typedef _AskOption = ({String title, String? description});
typedef _AskQuestion = ({
  String id,
  String prompt,
  String? header,
  String? context,
  List<_AskOption> options,
  bool confirm,
});
typedef _AskAnswer = ({
  String? id,
  String? question,
  List<String> values,
  String? text,
  bool? confirmed,
});

List<_AskQuestion>? _askQuestions(ChatMessage message) {
  final input = _structuredArgs(message);
  if (input == null) return null;
  final confirm = input['type'] == 'confirm';
  final batch = input['questions'];
  final questions = !confirm && batch is List ? batch : [input];
  if (questions.isEmpty || questions.length > 3) return null;
  final projected = <_AskQuestion>[];
  for (final (index, entry) in questions.indexed) {
    final item = _toolRecord(entry);
    if (item == null) return null;
    final prompt = confirm
        ? _toolField(input, const ['summary', 'question'])
        : _toolField(item, const ['question', 'prompt']) ??
              _toolField(input, const ['question', 'prompt']);
    if (prompt == null) return null;
    final choices = <_AskOption>[];
    final options = item['options'];
    if (confirm) {
      choices.addAll(const [
        (title: 'Yes', description: null),
        (title: 'No', description: null),
      ]);
    } else if (options is List) {
      for (final option in options) {
        final map = _toolRecord(option);
        final title =
            _toolText(option)?.trim() ??
            _toolField(map, const ['title', 'label', 'text', 'value', 'name']);
        if (title != null) {
          choices.add((
            title: title,
            description: _toolField(map, const ['description']),
          ));
        }
      }
    }
    projected.add((
      // These defaults are generated by ask_user and echoed in its answer IDs.
      id: confirm
          ? 'confirm'
          : _toolField(item, const ['id', 'questionId']) ?? 'q${index + 1}',
      prompt: prompt,
      header:
          _toolField(item, const ['header']) ??
          _toolField(input, const ['header']),
      context:
          _toolField(item, const ['context']) ??
          _toolField(input, const ['context']),
      options: choices,
      confirm: confirm,
    ));
  }
  return projected;
}

Object? _directAskAnswer(Map<Object?, Object?> record) {
  final answer = record['answer'];
  if (answer != null) {
    return answer is Map ? answer : {...record, 'text': answer};
  }
  if (const [
    'values',
    'value',
    'selected',
    'confirmed',
    'id',
    'questionId',
    'question',
  ].any(record.containsKey)) {
    return record;
  }
  return null;
}

List<String> _answerValues(Object? value) => [
  for (final entry in value is List ? value : [value])
    if (_toolText(entry) case final text?) text.trim(),
];

_AskAnswer? _askAnswer(Object? value, {String? key}) {
  final answer = _toolRecord(value);
  final values = _answerValues(
    answer == null
        ? value
        : answer['values'] ?? answer['value'] ?? answer['selected'],
  );
  final text = _toolField(answer, const ['text', 'answer', 'comment']);
  final confirmed = answer?['confirmed'];
  if (values.isEmpty && text == null && confirmed is! bool) return null;
  return (
    id: _toolField(answer, const ['id', 'questionId']) ?? key,
    question: _toolField(answer, const ['question']),
    values: values,
    text: text,
    confirmed: confirmed is bool ? confirmed : null,
  );
}

_AskAnswer? _answerFor(
  _AskQuestion question,
  List<_AskQuestion> questions,
  List<_AskAnswer> answers,
) {
  final byId = answers.where((answer) => answer.id == question.id);
  if (byId.isNotEmpty) {
    return byId.length == 1 &&
            questions.where((item) => item.id == question.id).length == 1
        ? byId.single
        : null;
  }
  final byText = answers.where(
    (answer) => answer.id == null && answer.question == question.prompt,
  );
  return byText.length == 1 &&
          questions.where((item) => item.prompt == question.prompt).length == 1
      ? byText.single
      : null;
}

Widget _askDetails(
  ChatMessage message,
  List<_AskQuestion> questions,
  ThemeData theme,
) {
  var answers = <_AskAnswer>[];
  String? plain;
  String? error = _toolText(message.toolError);
  var cancelled = false;
  for (final layer in _toolResultLayers(_structuredResult(message))) {
    if (layer is String) {
      plain = layer;
      continue;
    }
    final record = _toolRecord(layer)!;
    final details = _toolRecord(record['details']);
    cancelled =
        cancelled ||
        record['cancelled'] == true ||
        record['status'] == 'cancelled' ||
        details?['cancelled'] == true;
    error ??=
        _toolField(record, const ['error']) ??
        _toolField(details, const ['error']);
    if (_structuredToolFailed(message)) {
      error ??= _toolField(record, const ['message']);
    }
    final raw = details?['answers'] ?? record['answers'];
    if (answers.isEmpty) {
      answers = switch (raw) {
        List() => [for (final item in raw) ?_askAnswer(item)],
        Map<Object?, Object?>() => [
          for (final entry in raw.entries)
            ?_askAnswer(entry.value, key: _toolText(entry.key)?.trim()),
        ],
        _ => [?_askAnswer(_directAskAnswer(record))],
      };
    }
  }
  final associated = [
    for (final question in questions) _answerFor(question, questions, answers),
  ];
  final hasAnswer = associated.any((answer) => answer != null);
  return _toolSections([
    for (final (index, question) in questions.indexed)
      _askQuestionDetails(question, associated[index], theme),
    if (cancelled) _toolLabel(theme, '询问已取消'),
    if (error != null)
      _structuredText(theme, error, color: theme.colorScheme.error)
    else if (_structuredToolFailed(message) && !cancelled)
      _structuredText(theme, plain ?? '询问失败', color: theme.colorScheme.error)
    else if (!cancelled && !hasAnswer)
      _toolLabel(theme, _toolWaiting(message) ? '等待用户回答' : '未记录可匹配的回答'),
    if (answers.isEmpty &&
        plain != null &&
        !_structuredToolFailed(message) &&
        !_toolWaiting(message) &&
        !cancelled)
      _structuredText(theme, plain),
  ]);
}

Widget _askQuestionDetails(
  _AskQuestion question,
  _AskAnswer? answer,
  ThemeData theme,
) => _toolSections([
  if (question.header case final header?) _toolLabel(theme, header),
  Text(question.prompt, style: theme.textTheme.titleSmall),
  if (question.context case final context?) _structuredText(theme, context),
  for (final option in question.options)
    Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 8,
      children: [
        if (answer?.values.contains(option.title) ?? false)
          Icon(
            LucideIcons300.check,
            size: 15,
            semanticLabel: '已选择',
            color: theme.colorScheme.primary,
          )
        else
          const Icon(LucideIcons300.circle, size: 15),
        Expanded(
          child: _toolSections([
            Text(option.title, style: theme.textTheme.bodySmall),
            if (option.description case final description?)
              _toolLabel(theme, description),
          ], spacing: 2),
        ),
      ],
    ),
  if (answer != null) ...[
    _toolLabel(theme, '回答'),
    if (question.confirm && answer.confirmed != null)
      _structuredText(theme, answer.confirmed! ? '已确认' : '已拒绝'),
    if (answer.values.isNotEmpty)
      _structuredText(theme, answer.values.join('、')),
    if (answer.text case final text? when !answer.values.contains(text))
      _structuredText(theme, text),
  ],
], spacing: 5);

typedef _Delegation = ({
  String task,
  String? role,
  String? status,
  String? report,
  String? error,
  int? turns,
  bool turnLimited,
  bool unknown,
});

_Delegation? _delegation(ChatMessage message) {
  final args = _structuredArgs(message);
  Map<Object?, Object?>? native;
  String? plain;
  String? error = _toolText(message.toolError);
  final result = _structuredResult(message);
  for (final layer in _toolResultLayers(result)) {
    if (layer is String) {
      plain = layer;
      continue;
    }
    final record = _toolRecord(layer)!;
    final details = _toolRecord(record['details']);
    if (record['kind'] == 'rpi-delegation') {
      native = record;
    } else if (details?['kind'] == 'rpi-delegation') {
      native = details;
    }
    error ??= _toolField(record, const ['error', 'message']);
    if (native != null) break;
  }
  final task =
      _toolField(native, const ['task']) ?? _toolField(args, const ['task']);
  if (task == null) return null;
  final report =
      _toolText(native?['report']) ?? (native == null ? plain : null);
  final turns = native?['turns'];
  return (
    task: task,
    role:
        _toolField(native, const ['role']) ?? _toolField(args, const ['role']),
    status: _toolField(native, const ['status']),
    report: report,
    error: error ?? _toolField(native, const ['error', 'message']),
    turns: turns is int && turns >= 0 && turns <= _maxExactToolInteger
        ? turns
        : null,
    turnLimited: native?['turnLimited'] == true,
    unknown:
        native == null && result != null && report == null && error == null,
  );
}

Widget _delegationDetails(
  ChatMessage message,
  _Delegation task,
  ThemeData theme,
) {
  final failed =
      _structuredToolFailed(message) ||
      const {'error', 'failed', 'cancelled'}.contains(task.status);
  final waiting = _toolWaiting(message);
  final childStatus = switch (task.status) {
    'completed' => '已完成',
    'failed' || 'error' => '失败',
    'cancelled' => '已取消',
    'running' => '运行中',
    'pending' => '等待中',
    _ => task.status,
  };
  return _toolSections([
    _toolLabel(theme, '委派任务'),
    _structuredText(theme, task.task),
    if (task.role case final role?) _toolLabel(theme, '角色 · $role'),
    if (childStatus != null) _toolLabel(theme, '子代理状态 · $childStatus'),
    if (task.turns case final turns?) _toolLabel(theme, '轮次 · $turns'),
    if (task.turnLimited) _toolLabel(theme, '已达到轮次上限'),
    if (task.report case final report?) ...[
      _toolLabel(
        theme,
        failed
            ? '委派失败'
            : waiting
            ? '执行进度'
            : '执行报告',
      ),
      if (failed)
        _structuredText(theme, report, color: theme.colorScheme.error)
      else
        Builder(
          builder: (context) => SelectionArea(
            contextMenuBuilder: workReadOnlyMenu,
            child: MarkdownBody(
              data: report,
              builders: {'img': _MarkdownImagePlaceholder()},
              onTapLink: (_, href, _) => _openMessageLink(context, href),
            ),
          ),
        ),
    ],
    if (task.error case final error? when error != task.report) ...[
      if (task.report == null && failed) _toolLabel(theme, '委派失败'),
      _structuredText(theme, error, color: theme.colorScheme.error),
    ] else if (task.report == null)
      _toolLabel(
        theme,
        failed
            ? '委派失败'
            : waiting
            ? '等待子代理报告'
            : task.unknown
            ? '无法识别委派结果'
            : '未返回子代理报告',
      ),
  ]);
}

const _shellTools = {
  'bash',
  'shell',
  'sh',
  'zsh',
  'run_command',
  'exec',
  'powershell',
  'pwsh',
};

String? _shellCommand(ChatMessage message) {
  final input = _decodeToolJson(
    message.rawToolArguments ?? message.toolArguments,
  );
  if (input is String) return _toolText(input);
  final record = _toolRecord(input);
  for (final key in const ['command', 'cmd', 'script']) {
    if (_toolText(record?[key]) case final command?) return command;
  }
  return null;
}

Widget _shellDetails(ChatMessage message, String command, ThemeData theme) {
  String? output;
  int? exitCode;
  for (final layer in _toolResultLayers(_structuredResult(message))) {
    if (layer is String) {
      output ??= layer;
      continue;
    }
    final record = _toolRecord(layer)!;
    final code = record['exitCode'] ?? record['code'];
    if (exitCode == null && code is int) exitCode = code;
    output ??=
        _toolText(
          [
            ?_toolText(record['stdout']),
            ?_toolText(record['stderr']),
          ].join('\n'),
        ) ??
        _toolText(record['output']) ??
        _toolText(record['result']);
  }
  final error = _toolText(message.toolError);
  return _toolSections([
    _ShellCommandPreview(key: ValueKey(command), command: command),
    if (exitCode != null) _toolLabel(theme, '退出码 · $exitCode'),
    if (output != null) ...[
      _toolLabel(theme, '输出'),
      _structuredText(theme, output.replaceAll(_shellAnsi, '')),
    ],
    if (error != null && error != output)
      _structuredText(theme, error, color: theme.colorScheme.error),
  ]);
}

final _shellAnsi = RegExp(r'\x1b\[[0-?]*[ -/]*[@-~]');

class _ShellCommandPreview extends StatefulWidget {
  const _ShellCommandPreview({super.key, required this.command});

  final String command;

  @override
  State<_ShellCommandPreview> createState() => _ShellCommandPreviewState();
}

class _ShellCommandPreviewState extends State<_ShellCommandPreview> {
  bool _expanded = false;

  Future<void> _copyCommand() async {
    var feedback = '已复制命令';
    try {
      await Clipboard.setData(ClipboardData(text: widget.command));
    } on PlatformException {
      feedback = '复制失败，请选择文本后重试。';
    }
    if (!mounted) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    messenger?.hideCurrentSnackBar();
    messenger?.showSnackBar(SnackBar(content: Text(feedback)));
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final style = theme.textTheme.bodySmall!.copyWith(fontFamily: 'monospace');
    return LayoutBuilder(
      builder: (context, constraints) {
        final command = widget.command;
        final painter = TextPainter(
          text: TextSpan(text: command, style: style),
          textDirection: Directionality.of(context),
          textScaler: MediaQuery.textScalerOf(context),
          maxLines: 4,
        )..layout(maxWidth: constraints.maxWidth);
        final long = painter.didExceedMaxLines;
        painter.dispose();
        return _toolSections([
          _toolLabel(theme, '命令'),
          if (long && !_expanded)
            Text(
              command,
              maxLines: 4,
              overflow: TextOverflow.ellipsis,
              style: style,
            )
          else
            SelectableText(
              command,
              style: style,
              contextMenuBuilder: workEditableMenu,
            ),
          Wrap(
            spacing: 4,
            children: [
              if (long)
                TextButton(
                  onPressed: () => setState(() => _expanded = !_expanded),
                  child: Text(_expanded ? '收起命令' : '显示完整命令'),
                ),
              IconButton(
                tooltip: '复制命令',
                onPressed: _copyCommand,
                icon: const Icon(LucideIcons300.copy, size: 16),
              ),
            ],
          ),
        ], spacing: 4);
      },
    );
  }
}
