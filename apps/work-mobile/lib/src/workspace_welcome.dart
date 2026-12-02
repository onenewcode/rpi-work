// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import 'work_controls.dart';
import 'work_language.dart';
import 'work_theme.dart';

class WorkspaceWelcome extends StatelessWidget {
  const WorkspaceWelcome({
    super.key,
    required this.draft,
    required this.focus,
    required this.online,
    required this.busy,
    required this.onInput,
    required this.onSend,
    this.projectName,
  });

  final TextEditingController draft;
  final FocusNode focus;
  final bool online;
  final bool busy;
  final VoidCallback onInput;
  final VoidCallback onSend;
  final String? projectName;

  Widget shortcuts(BuildContext context) {
    final theme = Theme.of(context);
    final suggestions = [
      (
        LucideIcons300.folder,
        context.tr('梳理项目结构', 'Explore project structure'),
        context.tr(
          '梳理项目结构，列出主要入口和模块边界。',
          'Explore the project structure and list the main entry points and module boundaries.',
        ),
      ),
      (
        LucideIcons300.gitBranch,
        context.tr('审阅当前变更', 'Review current changes'),
        context.tr(
          '审阅当前工作区变更，指出可能的回归。',
          'Review the current workspace changes and identify possible regressions.',
        ),
      ),
      (
        LucideIcons300.listChecks,
        context.tr('检查测试覆盖', 'Check test coverage'),
        context.tr(
          '找出当前功能缺少的测试覆盖。',
          'Identify gaps in test coverage for the current functionality.',
        ),
      ),
    ];
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 10),
      child: Column(
        children: [
          DefaultTextStyle(
            style: theme.textTheme.headlineSmall!,
            child: const WorkWordmark(logoSize: 38),
          ),
          if (projectName case final name?)
            Text(name, textAlign: TextAlign.center, maxLines: 2),
          const SizedBox(height: 8),
          Wrap(
            alignment: WrapAlignment.center,
            spacing: 6,
            children: [
              for (final (icon, label, prompt) in suggestions)
                OutlinedButton.icon(
                  icon: Icon(icon, size: 15),
                  label: Text(label),
                  onPressed: busy
                      ? null
                      : () {
                          final current = draft.text;
                          final text = current.trim().isEmpty
                              ? prompt
                              : '$current\n\n$prompt';
                          draft.value = TextEditingValue(
                            text: text,
                            selection: TextSelection.collapsed(
                              offset: text.length,
                            ),
                          );
                          onInput();
                        },
                ),
            ],
          ),
        ],
      ),
    );
  }

  Widget composer(BuildContext context) => Padding(
    padding: const EdgeInsets.fromLTRB(12, 6, 12, 8),
    child: TextField(
      key: const ValueKey('welcome-composer'),
      controller: draft,
      focusNode: focus,
      canRequestFocus: online,
      readOnly: !online,
      minLines: 1,
      maxLines: 3,
      textInputAction: TextInputAction.newline,
      contextMenuBuilder: workEditableMenu,
      onTap: online || busy ? null : onInput,
      decoration: InputDecoration(
        hintText: context.tr('输入消息', 'Enter a message'),
        border: OutlineInputBorder(borderRadius: BorderRadius.circular(12)),
        suffixIcon: IconButton(
          tooltip: context.tr('发送消息', 'Send message'),
          onPressed: busy ? null : onSend,
          icon: const Icon(LucideIcons300.arrowUp),
        ),
      ),
    ),
  );

  @override
  Widget build(BuildContext context) => Column(
    children: [
      Expanded(
        child: Center(
          child: SingleChildScrollView(
            padding: const EdgeInsets.symmetric(horizontal: 12),
            child: shortcuts(context),
          ),
        ),
      ),
      composer(context),
    ],
  );
}
