// Use Material controls shared by the workspace and connection screens.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import 'conversation/read_aloud.dart';
import 'work_controls.dart';
import 'work_language.dart';

Future<void> showWorkSettings(
  BuildContext context, {
  VoidCallback? nodeDetails,
  VoidCallback? showUpdates,
  ValueNotifier<bool>? aggregateTools,
  ValueChanged<bool>? setAggregateTools,
}) => showWorkPanel<void>(
  context,
  title: '设置',
  englishTitle: 'Settings',
  builder: (context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      if (WorkLanguageScope.maybeOf(context) case final language?)
        WorkPanelAction(
          icon: LucideIcons300.languages,
          label: context.tr('语言', 'Language'),
          description: language.language.label,
          onPressed: () => _showLanguages(context, language),
        ),
      if (nodeDetails != null)
        WorkPanelAction(
          icon: LucideIcons300.server,
          label: context.tr('节点连接', 'Node connection'),
          onPressed: () {
            Navigator.pop(context);
            nodeDetails();
          },
        ),
      if (aggregateTools != null)
        ValueListenableBuilder(
          valueListenable: aggregateTools,
          builder: (context, value, _) => SwitchListTile(
            secondary: const Icon(LucideIcons300.layers, size: 17),
            title: Text(context.tr('聚合工具消息', 'Group tool messages')),
            value: value,
            onChanged: setAggregateTools,
          ),
        ),
      WorkPanelAction(
        icon: LucideIcons300.volume2,
        label: context.tr('回复朗读', 'Read replies aloud'),
        onPressed: () => showReplyReadingSettings(context),
      ),
      if (showUpdates != null)
        WorkPanelAction(
          icon: LucideIcons300.download,
          label: context.tr('应用更新', 'App updates'),
          onPressed: showUpdates,
        ),
    ],
  ),
);

Future<void> _showLanguages(
  BuildContext context,
  WorkLanguageScope settings,
) async {
  final selected = await showWorkPanel<WorkLanguage>(
    context,
    title: context.tr('语言', 'Language'),
    builder: (context) => Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (final language in WorkLanguage.values)
          WorkPanelAction(
            icon: LucideIcons300.languages,
            label: language.label,
            selected: language == settings.language,
            onPressed: () => Navigator.pop(context, language),
          ),
      ],
    ),
  );
  if (selected == null || !context.mounted) return;
  final saved = await settings.select(selected);
  if (!saved && context.mounted) {
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          context.tr('无法保存语言设置。', 'Could not save the language preference.'),
        ),
      ),
    );
  }
}

class WorkSettingsFooter extends StatelessWidget {
  const WorkSettingsFooter({super.key, required this.onPressed});

  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    children: [
      const Divider(),
      Padding(
        padding: const EdgeInsets.fromLTRB(12, 2, 12, 4),
        child: WorkPanelAction(
          icon: LucideIcons300.settings,
          label: context.tr('设置', 'Settings'),
          onPressed: onPressed,
        ),
      ),
    ],
  );
}
