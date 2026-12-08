import 'dart:collection';
import 'dart:convert';

// Keep the framework Material theme shared with the Markdown renderer.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';
import 'package:markdown/markdown.dart' as md;
import 'package:url_launcher/url_launcher.dart';

import '../node/work_node.dart';
import '../work_controls.dart';
import '../work_code_view.dart';
import '../work_language.dart';
import '../work_theme.dart';
import 'chat_previews.dart';
import 'live_questions.dart';
import 'read_aloud.dart';
import 'tool_icons.dart';

part 'structured_tools.dart';
part 'tool_diff.dart';

class TranscriptResyncRequired implements Exception {
  const TranscriptResyncRequired(this.cursor, {this.receivedSeq});

  final int cursor;
  final int? receivedSeq;

  @override
  String toString() => 'The conversation needs a fresh snapshot.';
}

typedef TranscriptRow = ({
  ChatMessage message,
  List<ChatMessage> previousTodoUpdates,
});

/// Adjacent public tool cards in display order. Message boundaries are preserved.
Iterable<List<TranscriptRow>> transcriptActivityGroups(
  List<TranscriptRow> rows,
) sync* {
  var tools = <TranscriptRow>[];
  for (final row in rows) {
    if (row.message.isTool) {
      tools.add(row);
    } else {
      if (tools.isNotEmpty) {
        yield tools;
        tools = [];
      }
      yield [row];
    }
  }
  if (tools.isNotEmpty) yield tools;
}

class Transcript {
  Transcript.fromSnapshot(SessionSnapshot snapshot)
    : _sessionId = snapshot.sessionId,
      hasMore = snapshot.hasMore {
    _running = switch (snapshot.status) {
      'running' ||
      'awaiting_input' ||
      'waiting_for_input' ||
      'cancelling' ||
      'stopping' => true,
      _ => false,
    };
    var replayCursor = -1;
    for (final event in snapshot.events) {
      final seq = event.seq;
      if (seq != null && (seq <= replayCursor || seq > snapshot.lastSeq)) {
        continue;
      }
      _project(event, history: true);
      if (seq != null) replayCursor = seq;
    }
    _mergeHistory(snapshot.messages);
    final last = snapshot.latestSettlement;
    if (last?['outcome'] == 'compacted' &&
        !_messages.any((message) => message.role == 'compaction')) {
      _addCompaction(last!);
    }
    _cursor = snapshot.lastSeq;
    _dialogs.clear();
    for (final data in snapshot.pendingDialogs) {
      _addDialog(data);
    }
  }

  final String _sessionId;
  final bool hasMore;
  final _messages = <ChatMessage>[];
  final _messagePositions = <(String, String), int>{};
  final _toolPositions = <String, int>{};
  final _dialogs = <String, PendingDialog>{};
  late final List<ChatMessage> messages = UnmodifiableListView(_messages);
  Iterable<Json> get recentReplyUsage sync* {
    for (final message in _messages.reversed) {
      if (message.role == 'assistant' &&
          message._complete &&
          message._usage != null) {
        yield message._usage;
      }
    }
  }

  List<ChatMessage> get displayMessages => [
    for (final row in displayRows) row.message,
  ];

  List<TranscriptRow> get displayRows {
    final rows = <TranscriptRow>[];
    for (final message in _messages) {
      // Tool-only assistant messages already get their own tool cards.
      if (message.role == 'assistant' && message.text.trim().isEmpty) continue;
      final previous = rows.lastOrNull;
      if (previous != null &&
          isTodoUpdate(previous.message) &&
          isTodoUpdate(message) &&
          previous.message.toolStatus == 'Completed' &&
          message.toolStatus == 'Completed' &&
          structuredToolSummary(message) != null) {
        previous.previousTodoUpdates.add(previous.message);
        rows[rows.length - 1] = (
          message: message,
          previousTodoUpdates: previous.previousTodoUpdates,
        );
      } else {
        rows.add((message: message, previousTodoUpdates: []));
      }
    }
    return rows;
  }

  ChatMessage? _justCompletedReply;
  ChatMessage? get justCompletedReply => _justCompletedReply;

  String? get latestCompactionSummary {
    for (final message in _messages.reversed) {
      if (message.role == 'compaction' && message.text.isNotEmpty) {
        return message.text;
      }
    }
    return null;
  }

  List<PendingDialog> get dialogs => List.unmodifiable(_dialogs.values);

  String get latestPreview => latestPreviewFor();

  String latestPreviewFor({BuildContext? context}) {
    for (final message in _messages.reversed) {
      if (message.isTool ||
          message.role == 'compaction' ||
          !message._complete) {
        continue;
      }
      final text = message.textFor(context: context).trim();
      if (text.isEmpty) continue;
      final lineEnd = text.indexOf(RegExp(r'[\r\n]'));
      final line = lineEnd < 0 ? text : text.substring(0, lineEnd).trimRight();
      return String.fromCharCodes(line.runes.take(160));
    }
    return '';
  }

  int _cursor = 0;
  int get cursor => _cursor;
  bool _running = false;
  bool get running => _running;
  int _settlementCount = 0;
  int get settlementCount => _settlementCount;
  int? _activeAssistant;

  void _mergeHistory(List<Json> history) {
    if (history.isEmpty) return;
    final replay = _messages.toList();
    final active = _activeAssistant == null ? null : replay[_activeAssistant!];
    final replayTools = _toolPositions.map(
      (id, index) => MapEntry(id, replay[index]),
    );
    final historyCalls = <String, Json>{};
    for (final data in history) {
      if (_role(data) != 'assistant') continue;
      final content = data['content'] ?? data['blocks'];
      if (content is! List) continue;
      for (final part in content) {
        if (part is Json &&
            const {
              'toolCall',
              'tool_call',
              'tool_use',
            }.contains(part['type']) &&
            part['redacted'] != true &&
            !part.containsKey('thinking') &&
            !part.containsKey('reasoning')) {
          final id = _string(part['id']) ?? _string(part['toolCallId']);
          if (id != null) historyCalls[id] = part;
        }
      }
    }
    _messages.clear();
    _messagePositions.clear();
    _toolPositions.clear();
    _activeAssistant = null;

    final anonymous = <(String, String, Object?), int>{};
    for (final data in history) {
      final role = _role(data);
      if (role == 'tool' || role == 'toolResult' || role == 'tool_result') {
        final id = data['toolCallId'];
        _applyTool(
          data,
          'tool_execution_end',
          previous: replayTools[id],
          historyCall: historyCalls[id],
        );
      } else if (role == 'compaction') {
        _addCompaction(data);
      } else if (role == 'user' || role == 'assistant') {
        _applyMessage({'message': data}, 'message_end');
        final message = _messages.last;
        if (message.id == null && message._timestamp is num) {
          anonymous.update(
            message._historyKey,
            (count) => count + 1,
            ifAbsent: () => 1,
          );
        }
      }
    }
    for (final message in replay) {
      if (message.isTool && _toolPositions.containsKey(message.id)) continue;
      final id = message.id;
      final position = id == null
          ? null
          : _messagePositions[(message.role, id)];
      if (position != null) {
        if (identical(message, active)) _activeAssistant = position;
        continue;
      }
      final key = message._historyKey;
      if (id == null && message._complete && (anonymous[key] ?? 0) > 0) {
        anonymous.update(key, (count) => count - 1);
        continue;
      }
      // An older anonymous row can precede the active one in this replay.
      final index = _messages.length;
      _messages.add(message);
      if (id != null) {
        if (message.isTool) {
          _toolPositions[id] = index;
        } else {
          _messagePositions[(message.role, id)] = index;
        }
      }
      if (identical(message, active)) _activeAssistant = index;
    }
  }

  void apply(WireEvent event) {
    _justCompletedReply = null;
    final seq = event.seq;
    if (event.type == 'resync_required') {
      throw TranscriptResyncRequired(cursor, receivedSeq: seq);
    }
    if (seq != null) {
      if (seq <= cursor) return;
      if (seq != cursor + 1) {
        throw TranscriptResyncRequired(cursor, receivedSeq: seq);
      }
    }
    _project(event);
    if (seq != null) _cursor = seq;
  }

  void _project(WireEvent event, {bool history = false}) {
    final data = event.data;
    switch (event.type) {
      case 'operation_accepted':
      case 'agent_start':
        if (!_running) _activeAssistant = null;
        _running = true;
      case 'agent_end':
        _running = true;
      case 'agent_settled':
        _running = false;
        _activeAssistant = null;
        if (!history) {
          _settlementCount++;
          if (data['outcome'] == 'compacted') {
            _addCompaction(data, seq: event.seq);
          }
        }
      case 'message_start':
      case 'message_update':
      case 'message_end':
        if (event.type == 'message_update') _running = true;
        _applyMessage(data, event.type, seq: event.seq);
      case 'tool_execution_start':
      case 'tool_execution_update':
      case 'tool_execution_end':
        _running = true;
        _applyTool(data, event.type);
      case 'ui_dialog_request':
        _running = true;
        _addDialog(data);
      case 'ui_dialog_closed':
        _dialogs.remove(data['requestId']);
    }
  }

  void _addCompaction(Json data, {int? seq}) {
    final summary = _string(data['summary']);
    final count = data['tokensBefore'];
    _messages.add(
      ChatMessage._(
        id: _messageId(data) ?? (seq == null ? null : 'compaction:$seq'),
        role: 'compaction',
        blocks: {0: ?summary},
        tokensBefore: count is int && count >= 0 ? count : null,
        complete: true,
      ),
    );
  }

  void _applyMessage(Json data, String type, {int? seq}) {
    final raw = data['message'];
    final message = raw is Json ? raw : const <String, Object?>{};
    final role = _role(message) ?? 'assistant';
    if (role != 'user' && role != 'assistant') return;

    final update = data['assistantMessageEvent'];
    final delta = update is Json ? update : const <String, Object?>{};
    final kind = data['eventType'] ?? delta['type'];
    final content = message['content'] ?? message['blocks'] ?? message['text'];
    final isDelta = type == 'message_update' && kind == 'text_delta';
    if (content == null && !isDelta && message.isEmpty) return;
    if (type == 'message_update' && content == null && !isDelta) return;

    final id = _messageId(message) ?? _messageId(data);
    final active = role == 'assistant' ? _activeAssistant : null;
    var position = id == null ? null : _messagePositions[(role, id)];
    if (position == null && active != null && type != 'message_start') {
      final activeId = _messages[active].id;
      final sessionId = _string(data['sessionId']);
      // The ACP journal assigns the final assistant entry an ID at settlement.
      final canonicalEnd =
          type == 'message_end' &&
          sessionId != null &&
          seq != null &&
          id == '$sessionId:assistant:$seq';
      if (id == null || activeId == null || canonicalEnd) position = active;
    }
    final previous = position == null ? null : _messages[position];
    final blocks = SplayTreeMap<int, String>();
    var hasImage = role == 'user' && _hasImageContent(content);
    if (isDelta) {
      hasImage |= previous?._hasImage ?? false;
      blocks.addAll(previous?._blocks ?? const {});
      final index = data['contentIndex'] ?? delta['contentIndex'];
      final slot = index is int && index >= 0 ? index : 0;
      final text = _publicText(data['delta'] ?? delta['delta']);
      blocks[slot] = (blocks[slot] ?? '') + text;
    } else {
      blocks.addAll(_textBlocks(content));
      final placeholder = content == '' || (content is List && content.isEmpty);
      if (content == null || (placeholder && type != 'message_end')) {
        blocks.addAll(previous?._blocks ?? const {});
        hasImage = previous?._hasImage ?? false;
      }
    }

    final projected = ChatMessage._(
      id: id ?? previous?.id,
      role: role,
      sessionId: _sessionId,
      replyId: role == 'assistant' && type == 'message_end'
          ? id ?? previous?.id ?? (seq == null ? null : 'event:$seq')
          : null,
      blocks: blocks,
      hasImage: hasImage,
      complete: type == 'message_end',
      timestamp: message['timestamp'] ?? previous?._timestamp,
      usage: message['usage'] is Json
          ? message['usage'] as Json
          : previous?._usage,
    );
    if (position == null) {
      position = _messages.length;
      _messages.add(projected);
    } else {
      _messages[position] = projected;
    }
    final projectedId = projected.id;
    if (projectedId != null) _messagePositions[(role, projectedId)] = position;
    if (role == 'assistant') {
      if (type == 'message_end' && previous?._complete != true) {
        _justCompletedReply = projected;
      }
      if (type != 'message_end') {
        _activeAssistant = position;
      } else if (active == position) {
        _activeAssistant = null;
      }
    }
  }

  void _applyTool(
    Json data,
    String type, {
    ChatMessage? previous,
    Json? historyCall,
  }) {
    final id = _string(data['toolCallId']);
    if (id == null) return;
    final position = _toolPositions[id];
    if (position != null) previous = _messages[position];
    final result = data['result'] ?? data['partialResult'] ?? data['content'];
    final rawArguments =
        data['arguments'] ??
        data['args'] ??
        historyCall?['arguments'] ??
        historyCall?['input'] ??
        historyCall?['args'] ??
        previous?.rawToolArguments;
    final rawResult = historyCall != null || data.containsKey('role')
        ? data
        : result ?? previous?.rawToolResult;
    final isError = data['isError'];
    final error =
        _string(data['error']) ??
        (isError == false ? null : previous?.toolError);
    final failed =
        error != null ||
        isError == true ||
        (isError != false && previous?.toolStatus == 'Failed');
    final projected = ChatMessage._(
      id: id,
      role: 'tool',
      sessionId: _sessionId,
      blocks: result == null
          ? previous?._blocks ?? const {}
          : {0: _publicText(result)},
      toolName:
          _string(data['toolName']) ??
          _string(data['name']) ??
          _string(historyCall?['name']) ??
          _string(historyCall?['toolName']) ??
          previous?.toolName,
      toolArguments: _toolArguments(rawArguments),
      rawToolArguments: rawArguments,
      rawToolResult: rawResult,
      toolPatch: _resultPatch(data) ?? previous?._toolPatch,
      toolError: error,
      toolStatus: switch (type) {
        'tool_execution_end' when failed => 'Failed',
        'tool_execution_end' => 'Completed',
        _ => 'Running',
      },
    );
    if (position == null) {
      _toolPositions[id] = _messages.length;
      _messages.add(projected);
    } else {
      _messages[position] = projected;
    }
  }

  void _addDialog(Json data) {
    final dialog = PendingDialog._fromData(data);
    if (dialog != null) _dialogs[dialog.id] = dialog;
  }
}

class ChatMessage {
  ChatMessage._({
    required this.id,
    required this.role,
    required Map<int, String> blocks,
    this.toolName,
    this.toolStatus,
    this.toolArguments,
    this.rawToolArguments,
    this.rawToolResult,
    this._toolPatch,
    this.toolError,
    this._sessionId,
    this.replyId,
    this.tokensBefore,
    this._hasImage = false,
    this._complete = false,
    this._timestamp,
    this._usage,
  }) : _blocks = Map.unmodifiable(blocks);

  ChatMessage.pendingPrompt(String text, {required bool hasImage})
    : this._(id: null, role: 'user', blocks: {0: text}, hasImage: hasImage);

  bool matchesUserPrompt(ChatMessage prompt) =>
      role == 'user' &&
      _hasImage == prompt._hasImage &&
      _body.trim() == prompt._body.trim();

  final String? id;
  final String role;
  final Map<int, String> _blocks;
  final String? _sessionId;
  final String? replyId;
  final int? tokensBefore;
  final bool _hasImage;
  final bool _complete;
  final Object? _timestamp;
  final Json? _usage;
  (String, String, Object?) get _historyKey => (role, text, _timestamp);
  final String? toolName;
  final String? toolStatus;
  final String? toolArguments;
  final Object? rawToolArguments;
  final Object? rawToolResult;
  final String? _toolPatch;
  late final _ToolDiff? _diff = _ToolDiff.forMessage(this);
  final String? toolError;
  bool get isTool => role == 'tool';
  IconData get toolIcon => toolKindIcon(toolName, rawToolArguments);

  String get toolStatusLabel => toolStatusLabelFor();

  String toolStatusLabelFor({BuildContext? context}) {
    final status = toolStatus ?? '';
    final chinese = switch (status) {
      'Failed' => '失败',
      'Running' => '运行中',
      'Completed' => '已完成',
      _ => status,
    };
    return context?.tr(chinese, status) ?? chinese;
  }

  // Desktop text attachments and project references carry their own spacing.
  String get _body => _blocks.values
      .where((text) => text.isNotEmpty)
      .join(role == 'assistant' ? '\n\n' : '');

  String get text => textFor();

  String textFor({BuildContext? context}) {
    final body = _body;
    if (isTool && body.trim().isEmpty) return toolError ?? '';
    if (!_hasImage) return body;
    final caption = body.trimRight();
    final imageLabel = context?.tr('[图片附件]', '[Image attachment]') ?? '[图片附件]';
    return caption.isEmpty ? imageLabel : '$caption\n\n$imageLabel';
  }
}

class PendingDialog {
  const PendingDialog._({
    required this.id,
    required this.message,
    required this.title,
    required this.method,
    required this.choices,
    required this.structured,
  });

  static PendingDialog? _fromData(Json data) {
    final id = _string(data['requestId']);
    final raw = data['ui'] ?? data;
    if (id == null || raw is! Json) return null;
    final permission = raw['acpPermission'];
    final options = permission is Json ? permission['options'] : raw['options'];
    final kind = raw['method'] ?? raw['kind'];
    final unsupported =
        raw['supported'] == false ||
        raw['unsupported'] == true ||
        raw['unsupported'] is String ||
        raw['allowMultiple'] == true ||
        raw['allow_multiple'] == true ||
        raw['multiple'] == true ||
        (raw['questions'] is List && (raw['questions'] as List).isNotEmpty);
    final method = switch (kind) {
      _ when unsupported => 'unsupported',
      'select' || 'selector' => 'select',
      'confirm' || 'confirmation' => 'confirm',
      'input' => 'input',
      'editor' => 'editor',
      null when options is List || permission is Json => 'select',
      _ => 'unsupported',
    };
    final selectorAnswer = permission is Json || kind == 'selector';
    return PendingDialog._(
      id: id,
      message:
          _string(raw['question']) ??
          _string(raw['message']) ??
          _string(raw['prompt']) ??
          '',
      title: _string(raw['title']) ?? _string(raw['header']),
      method: method,
      structured: parseStructuredQuestionDialog(raw),
      choices: List.unmodifiable([
        if (method == 'select' && options is List)
          for (final option in options)
            if (_dialogChoice(option, selectorAnswer)
                case final DialogChoice choice)
              choice,
      ]),
    );
  }

  final String id;
  final String message;
  final String? title;
  final String method;
  final List<DialogChoice> choices;
  final StructuredQuestionDialog? structured;
}

class DialogChoice {
  const DialogChoice({required this.label, required this.value});

  final String label;
  final Object? value;
}

DialogChoice? _dialogChoice(Object? option, bool selectorAnswer) {
  final fields = option is Json ? option : const <String, Object?>{};
  final label =
      _string(option) ??
      _string(fields['label']) ??
      _string(fields['title']) ??
      _string(fields['name']) ??
      _string(fields['value']);
  if (label == null) return null;
  return DialogChoice(
    label: label,
    value: selectorAnswer
        ? {
            'kind': 'selector',
            'values': [_string(fields['name']) ?? label],
          }
        : fields.containsKey('value')
        ? fields['value']
        : label,
  );
}

class ChatMessageTile extends StatelessWidget {
  const ChatMessageTile({
    super.key,
    required this.message,
    this.synthesizeReply,
    this.openProjectLink,
    this.loadProjectImage,
    this.durationLabel,
    this.compactDurationLabel,
    this.earlierTodoUpdates = const [],
    this.onToolExpansionChanged,
  });

  final ChatMessage message;
  final SynthesizeReply? synthesizeReply;
  final bool Function(String? href)? openProjectLink;
  final Future<Uint8List> Function(String)? loadProjectImage;
  final String? durationLabel;
  final String? compactDurationLabel;
  final List<ChatMessage> earlierTodoUpdates;
  final void Function(BuildContext, bool)? onToolExpansionChanged;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    if (message.role == 'compaction') {
      final details = message.text;
      final count = message.tokensBefore;
      final title = Text(context.tr('已压缩会话上下文', 'Session context compacted'));
      final subtitle = count == null
          ? null
          : Text(
              context.tr('压缩前 $count Token', '$count tokens before compaction'),
            );
      return Card(
        child: details.isEmpty
            ? ListTile(title: title, subtitle: subtitle)
            : ExpansionTile(
                title: title,
                subtitle: subtitle,
                expandedCrossAxisAlignment: CrossAxisAlignment.start,
                childrenPadding: const EdgeInsets.fromLTRB(16, 0, 16, 12),
                children: [
                  SelectableText(details, contextMenuBuilder: workEditableMenu),
                ],
              ),
      );
    }
    if (message.isTool) return _toolTile(context, theme);
    final text = message.textFor(context: context);
    if (text.trim().isEmpty) return const SizedBox.shrink();
    final reading = theme.textTheme.bodyLarge!;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 8),
      child: message.role == 'user'
          ? Align(
              alignment: AlignmentDirectional.centerEnd,
              child: FractionallySizedBox(
                widthFactor: 0.88,
                alignment: AlignmentDirectional.centerEnd,
                child: Align(
                  alignment: AlignmentDirectional.centerEnd,
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      color: colors.surfaceContainer,
                      borderRadius: workPromptRadius,
                    ),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 16,
                        vertical: 11,
                      ),
                      child: SelectableText(
                        text,
                        style: reading,
                        contextMenuBuilder: workEditableMenu,
                      ),
                    ),
                  ),
                ),
              ),
            )
          : Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                // Keep text selectable without competing with code and table swipes.
                SelectionArea(
                  contextMenuBuilder: workReadOnlyMenu,
                  child: MarkdownBody(
                    data: text,
                    builders: chatPreviewBuilders(
                      openProjectLink: openProjectLink,
                      loadProjectImage: loadProjectImage,
                    ),
                    onTapLink: (_, href, _) {
                      if (openProjectLink?.call(href) != true) {
                        _openMessageLink(context, href);
                      }
                    },
                    styleSheet: MarkdownStyleSheet.fromTheme(theme).copyWith(
                      p: reading,
                      a: reading.copyWith(decoration: TextDecoration.underline),
                      h1: theme.textTheme.headlineSmall,
                      h2: theme.textTheme.titleLarge,
                      h3: theme.textTheme.titleMedium,
                      h4: theme.textTheme.titleSmall,
                      h5: theme.textTheme.titleSmall,
                      h6: theme.textTheme.titleSmall,
                      listBullet: reading,
                      listIndent: 20,
                      blockSpacing: 10,
                      code: TextStyle(
                        fontFamily: 'monospace',
                        fontSize: 13,
                        backgroundColor: colors.surfaceContainer,
                      ),
                      codeblockDecoration: BoxDecoration(
                        color: colors.surfaceContainer,
                        borderRadius: workControlRadius,
                        border: Border.all(color: colors.outlineVariant),
                      ),
                      blockquote: reading.copyWith(
                        color: colors.onSurfaceVariant,
                      ),
                      blockquoteDecoration: BoxDecoration(
                        border: BorderDirectional(
                          start: BorderSide(color: colors.outline, width: 2),
                        ),
                      ),
                      tableColumnWidth: const FixedColumnWidth(144),
                      tableBorder: TableBorder.all(
                        color: colors.outlineVariant,
                      ),
                    ),
                  ),
                ),
                if (message._complete)
                  Wrap(
                    children: [
                      IconButton(
                        tooltip: context.tr(
                          '复制回复 Markdown',
                          'Copy reply as Markdown',
                        ),
                        onPressed: () => _copyReply(context, text),
                        icon: const Icon(LucideIcons300.copy, size: 16),
                      ),
                      if (synthesizeReply case final synthesize?)
                        ReplyReadAloud(
                          text: text,
                          synthesize: synthesize,
                          sessionId: message.replyId == null
                              ? null
                              : message._sessionId,
                          replyId: message.replyId,
                        ),
                    ],
                  ),
              ],
            ),
    );
  }

  Widget _toolTile(BuildContext context, ThemeData theme) {
    final colors = theme.colorScheme;
    final diff = message._diff;
    final output = diff?.patch?.trim() == message._body.trim()
        ? ''
        : message._body;
    final arguments = message.toolArguments;
    final error = message.toolError;
    final structured = diff == null
        ? structuredToolDetails(message, theme)
        : null;
    final target = _toolField(_structuredArgs(message), const [
      'path',
      'filePath',
      'file_path',
      'pattern',
      'query',
      'url',
    ]);
    final summary =
        structuredToolSummary(message, context: context) ??
        (target == null ? null : _toolSummaryLine(target));
    final status = message.toolStatusLabelFor(context: context);
    final statusIcon = switch (message.toolStatus) {
      'Completed' => LucideIcons300.circleCheck,
      'Failed' => LucideIcons300.circleAlert,
      'Running' || 'Pending' => LucideIcons300.loaderCircle,
      _ => LucideIcons300.circleHelp,
    };
    final failed = message.toolStatus == 'Failed';
    final duration = durationLabel;
    final elapsed = duration == null
        ? null
        : context.tr('耗时 $duration', 'Duration: $duration');

    return ListTileTheme.merge(
      minLeadingWidth: 16,
      horizontalTitleGap: 8,
      child: ExpansionTile(
        key: ValueKey((message._sessionId, message.id)),
        onExpansionChanged: onToolExpansionChanged == null
            ? null
            : (expanded) => onToolExpansionChanged!(context, expanded),
        expansionAnimationStyle: AnimationStyle.noAnimation,
        minTileHeight: 48,
        tilePadding: const EdgeInsets.symmetric(horizontal: 8),
        childrenPadding: const EdgeInsets.fromLTRB(8, 0, 8, 8),
        expandedCrossAxisAlignment: CrossAxisAlignment.stretch,
        shape: const RoundedRectangleBorder(borderRadius: workControlRadius),
        collapsedShape: const RoundedRectangleBorder(
          borderRadius: workControlRadius,
        ),
        iconColor: colors.onSurfaceVariant,
        collapsedIconColor: colors.onSurfaceVariant,
        leading: ToolStatusIcon(kind: message.toolIcon),
        title: Row(
          spacing: 8,
          children: [
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    message.toolName ?? context.tr('工具', 'Tool'),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.textTheme.bodySmall?.copyWith(
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  if (summary != null)
                    Text(
                      summary,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.textTheme.labelSmall?.copyWith(
                        color: colors.onSurfaceVariant,
                        fontFamily: structured == null ? 'monospace' : null,
                      ),
                    ),
                ],
              ),
            ),
            Tooltip(
              message: status,
              excludeFromSemantics: true,
              child: Icon(
                statusIcon,
                size: 16,
                color: failed ? colors.error : colors.onSurfaceVariant,
                semanticLabel: status,
              ),
            ),
            if (elapsed != null)
              Tooltip(
                message: elapsed,
                excludeFromSemantics: true,
                child: switch (compactDurationLabel) {
                  final compact? => Text(
                    compact,
                    style: theme.textTheme.labelSmall,
                    semanticsLabel: elapsed,
                  ),
                  null => Icon(
                    LucideIcons300.timer,
                    size: 16,
                    color: colors.onSurfaceVariant,
                    semanticLabel: elapsed,
                  ),
                },
              ),
          ],
        ),
        children: [
          _ToolDetailViewport(
            child: _toolSections([
              if (elapsed != null) _toolLabel(theme, elapsed),
              ?structured,
              if (diff != null) _toolDiffPreview(context, theme, diff),
              if (earlierTodoUpdates.isNotEmpty)
                ExpansionTile(
                  expansionAnimationStyle: AnimationStyle.noAnimation,
                  tilePadding: EdgeInsets.zero,
                  title: Text(
                    context.tr(
                      '先前 ${earlierTodoUpdates.length} 次更新',
                      'Earlier updates (${earlierTodoUpdates.length})',
                    ),
                  ),
                  expandedCrossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    for (final (index, update) in earlierTodoUpdates.indexed)
                      ExpansionTile(
                        expansionAnimationStyle: AnimationStyle.noAnimation,
                        key: ValueKey(update.id),
                        leading: ToolStatusIcon(
                          kind: update.toolIcon,
                          status: update.toolStatus,
                        ),
                        tilePadding: const EdgeInsetsDirectional.only(
                          start: 10,
                        ),
                        title: Text(
                          '${context.tr('第 ${index + 1} 次', 'Update ${index + 1}')} · '
                          '${structuredToolSummary(update, context: context) ?? update.toolStatusLabelFor(context: context)}',
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                        expandedCrossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          structuredToolDetails(update, theme) ??
                              _toolDetail(
                                theme,
                                context.tr('工具结果', 'Tool result'),
                                update.text,
                              ),
                        ],
                      ),
                  ],
                ),
              if (diff == null ||
                  arguments != null ||
                  output.trim().isNotEmpty ||
                  error != null)
                _ToolRawDetails(
                  structured: structured != null || diff != null,
                  child: _toolSections([
                    if (arguments != null)
                      _toolDetail(
                        theme,
                        context.tr('工具参数', 'Tool arguments'),
                        arguments,
                      ),
                    if (output.trim().isNotEmpty)
                      _toolDetail(
                        theme,
                        context.tr('工具结果', 'Tool result'),
                        output,
                      )
                    else if (error == null && diff == null)
                      _toolLabel(
                        theme,
                        message.toolStatus == 'Running'
                            ? context.tr('暂无输出', 'No output yet')
                            : context.tr('无输出', 'No output'),
                      ),
                    if (error != null)
                      _toolDetail(
                        theme,
                        context.tr('工具错误', 'Tool error'),
                        error,
                      ),
                  ]),
                ),
            ]),
          ),
        ],
      ),
    );
  }

  Widget _toolDetail(ThemeData theme, String label, String text) =>
      _toolSections([
        _toolLabel(theme, label),
        SelectableText(
          text,
          style: theme.textTheme.bodySmall?.copyWith(fontFamily: 'monospace'),
          contextMenuBuilder: workEditableMenu,
        ),
      ], spacing: 4);

  Future<void> _copyReply(BuildContext context, String text) async {
    var copied = true;
    try {
      await Clipboard.setData(ClipboardData(text: text));
    } on PlatformException {
      copied = false;
    }
    if (!context.mounted) return;
    final feedback = copied
        ? context.tr('已复制回复 Markdown', 'Reply copied as Markdown')
        : context.tr(
            '复制失败，请选择文本后重试。',
            'Could not copy. Select the text and try again.',
          );
    final messenger = ScaffoldMessenger.maybeOf(context);
    messenger?.hideCurrentSnackBar();
    messenger?.showSnackBar(SnackBar(content: Text(feedback)));
  }
}

class _ToolDetailViewport extends StatefulWidget {
  const _ToolDetailViewport({required this.child});

  final Widget child;

  @override
  State<_ToolDetailViewport> createState() => _ToolDetailViewportState();
}

class _ToolDetailViewportState extends State<_ToolDetailViewport> {
  final _scroll = ScrollController(keepScrollOffset: false);

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final media = MediaQuery.of(context);
    final visibleHeight =
        media.size.height - media.viewInsets.bottom - media.padding.vertical;
    final maxHeight = (visibleHeight * 0.4).clamp(88.0, 280.0);
    final colors = Theme.of(context).colorScheme;
    return ConstrainedBox(
      constraints: BoxConstraints(maxHeight: maxHeight),
      child: Material(
        color: colors.surfaceContainerLow,
        shape: RoundedRectangleBorder(
          borderRadius: workControlRadius,
          side: BorderSide(color: colors.outlineVariant),
        ),
        clipBehavior: Clip.antiAlias,
        child: ScrollConfiguration(
          behavior: ScrollConfiguration.of(context).copyWith(scrollbars: false),
          child: Scrollbar(
            controller: _scroll,
            thumbVisibility: true,
            child: SingleChildScrollView(
              controller: _scroll,
              padding: const EdgeInsetsDirectional.fromSTEB(10, 8, 14, 8),
              child: widget.child,
            ),
          ),
        ),
      ),
    );
  }
}

class _ToolRawDetails extends StatelessWidget {
  const _ToolRawDetails({required this.structured, required this.child});

  final bool structured;
  final Widget child;

  @override
  Widget build(BuildContext context) => structured
      ? ExpansionTile(
          expansionAnimationStyle: AnimationStyle.noAnimation,
          title: Text(context.tr('原始参数和结果', 'Raw arguments and results')),
          tilePadding: EdgeInsets.zero,
          expandedCrossAxisAlignment: CrossAxisAlignment.start,
          children: [child],
        )
      : child;
}

class _MarkdownImagePlaceholder extends MarkdownElementBuilder {
  @override
  Widget visitElementAfterWithContext(
    BuildContext context,
    md.Element element,
    TextStyle? preferredStyle,
    TextStyle? parentStyle,
  ) {
    final theme = Theme.of(context);
    final alt = element.attributes['alt'] ?? '';
    return Text.rich(
      TextSpan(
        text: context.tr('图片（未加载）：$alt', 'Image (not loaded): $alt'),
        style: (parentStyle ?? theme.textTheme.bodyLarge!).copyWith(
          color: theme.colorScheme.onSurfaceVariant,
        ),
      ),
    );
  }
}

final _webAuthority = RegExp(r'^https?://([^/?#]+)', caseSensitive: false);
final _invalidLinkCharacters = RegExp(r'[\\\s\x00-\x1f\x7f-\x9f]');

Future<void> _openMessageLink(BuildContext context, String? href) async {
  if (href == null || _invalidLinkCharacters.hasMatch(href)) return;
  final authority = _webAuthority.firstMatch(href)?.group(1);
  if (authority == null || authority.contains('@')) return;
  final uri = Uri.tryParse(href);
  if (uri == null || uri.host.isEmpty || uri.userInfo.isNotEmpty) return;
  try {
    if (await launchUrl(uri, mode: LaunchMode.externalApplication)) return;
  } on Exception {
    // Report the same failure when no browser can open the link.
  }
  if (context.mounted) {
    ScaffoldMessenger.maybeOf(context)?.showSnackBar(
      SnackBar(
        content: Text(context.tr('无法打开链接。', 'Could not open the link.')),
      ),
    );
  }
}

String? _toolArguments(Object? value) {
  if (value == null ||
      (value is Map && value.isEmpty) ||
      (value is List && value.isEmpty)) {
    return null;
  }
  if (value is String) return value.trim().isEmpty ? null : value;
  try {
    return const JsonEncoder.withIndent('  ').convert(value);
  } on JsonUnsupportedObjectError {
    return null;
  }
}

String? _string(Object? value) =>
    value is String && value.isNotEmpty ? value : null;

String? _role(Json data) => _string(data['role']) ?? _string(data['kind']);

String? _messageId(Json data) =>
    _string(data['entryId']) ??
    _string(data['messageId']) ??
    _string(data['id']);

Map<int, String> _textBlocks(Object? content) {
  if (content is! List) return {0: _publicText(content)};
  return {
    for (final (index, part) in content.indexed)
      if (_publicText(part) case final text when text.isNotEmpty) index: text,
  };
}

bool _hasImageContent(Object? value) {
  final content = value is Json && !value.containsKey('type')
      ? value['content'] ?? value
      : value;
  bool isImage(Object? block) => block is Json && block['type'] == 'image';
  return content is List ? content.any(isImage) : isImage(content);
}

String _publicText(Object? part) {
  if (part is String) return part;
  if (part is List) return part.map(_publicText).join();
  if (part is Json &&
      !part.containsKey('thinking') &&
      !part.containsKey('reasoning') &&
      part['redacted'] != true) {
    switch (part['type']) {
      case null when !part.containsKey('type'):
      case 'text':
      case 'input_text':
      case 'output_text':
        return _publicText(
          part.containsKey('content') ? part['content'] : part['text'],
        );
    }
  }
  return '';
}
