// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import 'node/work_node.dart';
import 'work_controls.dart';
import 'work_language.dart';

class WorkspaceWelcome extends StatelessWidget {
  const WorkspaceWelcome({
    super.key,
    required this.draft,
    required this.focus,
    required this.online,
    required this.busy,
    required this.onInput,
    required this.onSend,
    this.project,
    this.onChooseProject,
  });

  final TextEditingController draft;
  final FocusNode focus;
  final bool online;
  final bool busy;
  final VoidCallback onInput;
  final VoidCallback onSend;
  final WorkProject? project;
  final VoidCallback? onChooseProject;

  void _addSuggestion(String prompt) {
    final current = draft.text;
    final text = current.trim().isEmpty ? prompt : '$current\n\n$prompt';
    draft.value = TextEditingValue(
      text: text,
      selection: TextSelection.collapsed(offset: text.length),
    );
    onInput();
  }

  Widget _shortcuts(BuildContext context) {
    final theme = Theme.of(context);
    final suggestions = [
      (
        context.tr('了解项目', 'Explore project'),
        context.tr(
          '梳理项目结构，列出主要入口和模块边界。',
          'Explore the project structure and list the main entry points and module boundaries.',
        ),
      ),
      (
        context.tr('审阅变更', 'Review changes'),
        context.tr(
          '审阅当前工作区变更，指出可能的回归。',
          'Review the current workspace changes and identify possible regressions.',
        ),
      ),
      (
        context.tr('检查测试', 'Check tests'),
        context.tr(
          '找出当前功能缺少的测试覆盖。',
          'Identify gaps in test coverage for the current functionality.',
        ),
      ),
    ];
    return Center(
      child: SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            for (final (label, prompt) in suggestions)
              TextButton(
                style: TextButton.styleFrom(
                  foregroundColor: theme.colorScheme.onSurfaceVariant,
                ),
                onPressed: busy ? null : () => _addSuggestion(prompt),
                child: Text(label),
              ),
          ],
        ),
      ),
    );
  }

  Widget _projectPath(BuildContext context, WorkProject project) {
    final theme = Theme.of(context);
    final muted = theme.colorScheme.onSurfaceVariant;
    return Align(
      alignment: AlignmentDirectional.centerStart,
      child: TextButton(
        onPressed: busy ? null : onChooseProject,
        style: TextButton.styleFrom(foregroundColor: muted),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          spacing: 8,
          children: [
            Icon(LucideIcons300.folder, size: 17, color: muted),
            Flexible(
              child: Text(
                project.path,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: theme.textTheme.bodySmall?.copyWith(color: muted),
              ),
            ),
            const Icon(LucideIcons300.chevronDown, size: 16),
          ],
        ),
      ),
    );
  }

  Widget _composer(BuildContext context, {required bool compact}) {
    final theme = Theme.of(context);
    return ListenableBuilder(
      listenable: Listenable.merge([draft, focus]),
      builder: (context, _) => WorkComposerFrame(
        focused: focus.hasFocus,
        child: Padding(
          padding: EdgeInsets.fromLTRB(12, compact ? 3 : 6, 6, 3),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              TextField(
                key: const ValueKey('welcome-composer'),
                controller: draft,
                focusNode: focus,
                canRequestFocus: online,
                readOnly: !online,
                minLines: 1,
                maxLines: compact ? 2 : 4,
                textInputAction: TextInputAction.newline,
                keyboardType: TextInputType.multiline,
                style: theme.textTheme.bodyLarge,
                contextMenuBuilder: workEditableMenu,
                onTap: online || busy ? null : onInput,
                decoration: InputDecoration(
                  isCollapsed: true,
                  constraints: const BoxConstraints(minHeight: 48),
                  contentPadding: const EdgeInsetsDirectional.only(end: 6),
                  border: InputBorder.none,
                  enabledBorder: InputBorder.none,
                  focusedBorder: InputBorder.none,
                  hintText: context.tr('输入消息', 'Enter a message'),
                  hintStyle: theme.textTheme.bodyLarge?.copyWith(
                    color: theme.colorScheme.onSurfaceVariant,
                  ),
                  filled: false,
                ),
              ),
              Align(
                alignment: AlignmentDirectional.centerEnd,
                child: WorkComposerAction(
                  tooltip: context.tr('发送消息', 'Send message'),
                  onPressed: busy ? null : onSend,
                  primary: online && !busy && draft.text.trim().isNotEmpty,
                  icon: LucideIcons300.arrowUp,
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return LayoutBuilder(
      builder: (context, constraints) {
        final compact =
            MediaQuery.viewInsetsOf(context).bottom > 0 ||
            constraints.maxHeight < 300;
        final padding = EdgeInsets.symmetric(
          horizontal: 20,
          vertical: compact ? 8 : 16,
        );
        return SingleChildScrollView(
          keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
          padding: padding,
          child: Center(
            child: ConstrainedBox(
              constraints: BoxConstraints(
                maxWidth: 500,
                minHeight: compact
                    ? 0
                    : (constraints.maxHeight - padding.vertical).clamp(
                        0.0,
                        double.infinity,
                      ),
              ),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                mainAxisAlignment: MainAxisAlignment.center,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (!compact) ...[
                    Image.asset(
                      'assets/rpi-gear.png',
                      height: 48,
                      color: theme.brightness == Brightness.dark
                          ? Colors.white
                          : theme.colorScheme.onSurface,
                      excludeFromSemantics: true,
                    ),
                    const SizedBox(height: 10),
                    Text(
                      context.tr(
                        '今天想做点什么？',
                        'What would you like to do today?',
                      ),
                      textAlign: TextAlign.center,
                      style: theme.textTheme.headlineSmall,
                    ),
                    const SizedBox(height: 6),
                    _shortcuts(context),
                    const SizedBox(height: 8),
                    if (project case final selected?)
                      _projectPath(context, selected),
                  ],
                  _composer(context, compact: compact),
                ],
              ),
            ),
          ),
        );
      },
    );
  }
}
