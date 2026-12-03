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
    final colors = Theme.of(context).colorScheme;
    final suggestions = [
      (
        LucideIcons300.folder,
        context.tr('了解项目', 'Explore project'),
        context.tr(
          '梳理项目结构，列出主要入口和模块边界。',
          'Explore the project structure and list the main entry points and module boundaries.',
        ),
      ),
      (
        LucideIcons300.gitBranch,
        context.tr('审阅变更', 'Review changes'),
        context.tr(
          '审阅当前工作区变更，指出可能的回归。',
          'Review the current workspace changes and identify possible regressions.',
        ),
      ),
      (
        LucideIcons300.listChecks,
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
          spacing: 6,
          children: [
            for (final (icon, label, prompt) in suggestions)
              TextButton.icon(
                icon: Icon(icon, size: 15, color: colors.onSurfaceVariant),
                label: Text(label),
                style: TextButton.styleFrom(
                  backgroundColor: colors.surfaceContainer,
                  foregroundColor: colors.onSurface,
                  padding: const EdgeInsets.symmetric(
                    horizontal: 10,
                    vertical: 8,
                  ),
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(9),
                  ),
                ),
                onPressed: busy ? null : () => _addSuggestion(prompt),
              ),
          ],
        ),
      ),
    );
  }

  Widget _composer(BuildContext context, {required bool compact}) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    return Material(
      color: colors.surface,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(15),
        side: BorderSide(color: colors.outlineVariant),
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (!compact)
            Material(
              color: colors.surfaceContainerLow,
              child: InkWell(
                onTap: busy ? null : onChooseProject,
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 10,
                  ),
                  child: Row(
                    children: [
                      Icon(
                        LucideIcons300.folder,
                        size: 17,
                        color: colors.onSurfaceVariant,
                      ),
                      const SizedBox(width: 8),
                      Expanded(
                        child: Text(
                          project?.path ??
                              context.tr('未选择项目', 'No project selected'),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: theme.textTheme.bodySmall?.copyWith(
                            color: colors.onSurfaceVariant,
                          ),
                        ),
                      ),
                      if (onChooseProject != null)
                        Icon(
                          LucideIcons300.chevronDown,
                          size: 16,
                          color: colors.onSurfaceVariant,
                        ),
                    ],
                  ),
                ),
              ),
            ),
          if (!compact) const Divider(),
          TextField(
            key: const ValueKey('welcome-composer'),
            controller: draft,
            focusNode: focus,
            canRequestFocus: online,
            readOnly: !online,
            minLines: compact ? 1 : 3,
            maxLines: compact ? 2 : 5,
            textInputAction: TextInputAction.newline,
            contextMenuBuilder: workEditableMenu,
            onTap: online || busy ? null : onInput,
            decoration: InputDecoration(
              hintText: context.tr(
                '描述你想完成的任务…',
                'Describe what you want to do…',
              ),
              filled: false,
              border: InputBorder.none,
              enabledBorder: InputBorder.none,
              focusedBorder: InputBorder.none,
              contentPadding: const EdgeInsets.fromLTRB(13, 12, 13, 4),
            ),
          ),
          Padding(
            padding: const EdgeInsets.only(right: 8, bottom: 6),
            child: Align(
              alignment: AlignmentDirectional.centerEnd,
              child: IconButton.filledTonal(
                tooltip: context.tr('发送消息', 'Send message'),
                onPressed: busy ? null : onSend,
                icon: const Icon(LucideIcons300.arrowUp, size: 19),
              ),
            ),
          ),
        ],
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
        return SingleChildScrollView(
          keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
          padding: EdgeInsets.fromLTRB(12, compact ? 8 : 28, 12, 16),
          child: Center(
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 620),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (!compact) ...[
                    Image.asset(
                      'assets/rpi.png',
                      height: 34,
                      excludeFromSemantics: true,
                    ),
                    const SizedBox(height: 12),
                    Text(
                      context.tr(
                        '今天想做点什么？',
                        'What would you like to do today?',
                      ),
                      textAlign: TextAlign.center,
                      style: theme.textTheme.headlineSmall?.copyWith(
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                    const SizedBox(height: 16),
                    _shortcuts(context),
                    const SizedBox(height: 18),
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
