// Use the Material controls and theme shared by the conversation screen.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import '../node/work_node.dart' show Json;
import '../work_controls.dart';
import '../work_language.dart';

class StructuredQuestionDialog {
  const StructuredQuestionDialog._({
    required this.question,
    required this.header,
    required this.context,
    required this.suggest,
    required this.options,
    required this.isInput,
    required this.allowMultiple,
    required this.allowFreeform,
    required this.allowComment,
  });

  final String question;
  final String? header;
  final String? context;
  final String? suggest;
  final List<StructuredQuestionOption> options;
  final bool isInput;
  final bool allowMultiple;
  final bool allowFreeform;
  final bool allowComment;
}

class StructuredQuestionOption {
  const StructuredQuestionOption._(this.title, this.description);

  final String title;
  final String? description;
}

/// Decodes the UI object of a native ask_user request. The tool opens one
/// request per question, including when its arguments contain a batch.
StructuredQuestionDialog? parseStructuredQuestionDialog(Json raw) {
  if (raw['purpose'] == 'permission' ||
      raw['acpPermission'] != null ||
      raw['method'] != null ||
      raw['supported'] == false ||
      raw['unsupported'] == true ||
      raw['unsupported'] is String ||
      raw['questions'] != null) {
    return null;
  }
  final kind = raw['kind'];
  if (kind != 'input' && kind != 'selector') return null;

  // Native ask_user supplies a question ID and canonical flags. A bare legacy
  // selector or input uses the existing conversation reply format.
  if (_nonBlank(raw['id']) == null &&
      raw['purpose'] != 'question' &&
      raw['allowMultiple'] is! bool &&
      raw['allowFreeform'] is! bool &&
      raw['allowComment'] is! bool) {
    return null;
  }
  final question = _nonBlank(raw['question']) ?? _nonBlank(raw['message']);
  if (question == null) return null;
  final rawOptions = raw['options'];
  if (rawOptions != null && rawOptions is! List) return null;
  final options = <StructuredQuestionOption>[];
  final titles = <String>{};
  for (final option in rawOptions as List? ?? const []) {
    final title = _nonBlank(option is Json ? option['title'] : option);
    if (title == null || !titles.add(title)) return null;
    options.add(
      StructuredQuestionOption._(
        title,
        option is Json ? _nonBlank(option['description']) : null,
      ),
    );
  }
  final isInput = kind == 'input';
  if (isInput != options.isEmpty) return null;
  return StructuredQuestionDialog._(
    question: question,
    header: _nonBlank(raw['header']) ?? _nonBlank(raw['title']),
    context: _nonBlank(raw['context']),
    suggest: _nonBlank(raw['suggest']),
    options: List.unmodifiable(options),
    isInput: isInput,
    allowMultiple: !isInput && raw['allowMultiple'] == true,
    allowFreeform: isInput || raw['allowFreeform'] == true,
    allowComment: !isInput && raw['allowComment'] == true,
  );
}

String? _nonBlank(Object? value) =>
    value is String && value.trim().isNotEmpty ? value : null;

/// The host keys these fields by request ID and provides the enabled state
/// while its answer operation is in flight.
class StructuredQuestionFields extends StatefulWidget {
  const StructuredQuestionFields({
    super.key,
    required this.dialog,
    required this.enabled,
    required this.answer,
  });

  final StructuredQuestionDialog dialog;
  final bool enabled;
  final ValueChanged<Object?> answer;

  @override
  State<StructuredQuestionFields> createState() =>
      _StructuredQuestionFieldsState();
}

class _StructuredQuestionFieldsState extends State<StructuredQuestionFields> {
  final _input = TextEditingController();
  final _comment = TextEditingController();
  final _selected = <String>{};
  bool _submitting = false;

  bool get _enabled => widget.enabled && !_submitting;

  @override
  void didUpdateWidget(covariant StructuredQuestionFields oldWidget) {
    super.didUpdateWidget(oldWidget);
    // The parent owns the in-flight request and can re-enable a failed reply.
    if (widget.enabled) _submitting = false;
  }

  @override
  void dispose() {
    _input.dispose();
    _comment.dispose();
    super.dispose();
  }

  List<String> get _values {
    if (_selected.isNotEmpty) return _selected.toList();
    final typed = _nonBlank(_input.text);
    return typed == null ? const [] : [typed];
  }

  void _submit(List<String> values) {
    if (!_enabled || values.isEmpty) return;
    final dialog = widget.dialog;
    final text = dialog.isInput ? values.single : _nonBlank(_comment.text);
    setState(() => _submitting = true);
    widget.answer({'values': values, 'text': ?text});
  }

  void _changeSelection(String title, bool selected) {
    if (!_enabled) return;
    setState(() {
      if (!widget.dialog.allowMultiple) _selected.clear();
      if (selected) {
        _input.clear();
        _selected.add(title);
      } else {
        _selected.remove(title);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final dialog = widget.dialog;
    final staged =
        dialog.allowMultiple || dialog.allowFreeform || dialog.allowComment;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (dialog.header case final header?) ...[
          Text(header, style: Theme.of(context).textTheme.titleMedium),
          const SizedBox(height: 8),
        ],
        SelectableText(dialog.question, contextMenuBuilder: workEditableMenu),
        if (dialog.context case final detail?) ...[
          const SizedBox(height: 8),
          SelectableText(detail, contextMenuBuilder: workEditableMenu),
        ],
        if (dialog.options.isNotEmpty) ...[
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              for (final option in dialog.options) _option(option, staged),
            ],
          ),
        ],
        if (dialog.allowFreeform) ...[
          const SizedBox(height: 10),
          TextField(
            controller: _input,
            contextMenuBuilder: workEditableMenu,
            enabled: _enabled,
            textInputAction: TextInputAction.done,
            onChanged: (_) => setState(_selected.clear),
            onSubmitted: (_) => _submit(_values),
            decoration: InputDecoration(
              labelText: dialog.isInput
                  ? context.tr('回答', 'Answer')
                  : context.tr('自定义回答', 'Custom answer'),
              hintText: dialog.suggest,
            ),
          ),
        ],
        if (dialog.allowComment) ...[
          const SizedBox(height: 10),
          TextField(
            controller: _comment,
            contextMenuBuilder: workEditableMenu,
            enabled: _enabled,
            textInputAction: TextInputAction.done,
            onSubmitted: (_) => _submit(_values),
            decoration: InputDecoration(
              labelText: context.tr('备注（可选）', 'Comment (optional)'),
            ),
          ),
        ],
        if (staged) ...[
          const SizedBox(height: 8),
          FilledButton(
            onPressed: _enabled && _values.isNotEmpty
                ? () => _submit(_values)
                : null,
            child: Text(context.tr('提交回答', 'Submit answer')),
          ),
        ],
      ],
    );
  }

  Widget _option(StructuredQuestionOption option, bool staged) {
    final label = Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(option.title),
        if (option.description case final description?)
          Text(description, style: Theme.of(context).textTheme.bodySmall),
      ],
    );
    if (!staged) {
      return OutlinedButton(
        onPressed: _enabled ? () => _submit([option.title]) : null,
        child: label,
      );
    }
    final selected = _selected.contains(option.title);
    final onSelected = _enabled
        ? (bool value) => _changeSelection(option.title, value)
        : null;
    if (widget.dialog.allowMultiple) {
      return FilterChip(
        label: label,
        selected: selected,
        onSelected: onSelected,
      );
    }
    return ChoiceChip(label: label, selected: selected, onSelected: onSelected);
  }
}
