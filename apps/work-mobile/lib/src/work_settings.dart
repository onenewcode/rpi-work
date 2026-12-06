// Use Material controls shared by the workspace and connection screens.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import 'conversation/read_aloud.dart';
import 'work_controls.dart';
import 'work_language.dart';
import 'work_theme.dart';

Future<void> showWorkSettings(
  BuildContext context, {
  VoidCallback? nodeDetails,
  VoidCallback? showUpdates,
  ValueNotifier<bool>? aggregateTools,
  ValueChanged<bool>? setAggregateTools,
}) => Navigator.of(context).push<void>(
  MaterialPageRoute<void>(
    builder: (context) => Scaffold(
      appBar: AppBar(title: Text(context.tr('设置', 'Settings'))),
      body: SafeArea(
        top: false,
        child: Align(
          alignment: Alignment.topCenter,
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 600),
            child: ListView(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              children: [
                if (WorkLanguageScope.maybeOf(context) case final language?)
                  _SettingsLink(
                    icon: LucideIcons300.languages,
                    title: context.tr('语言', 'Language'),
                    subtitle: language.language.label,
                    onTap: () => _showLanguages(context, language),
                  ),
                if (nodeDetails != null)
                  _SettingsLink(
                    icon: workNodeIcon,
                    title: context.tr('节点连接', 'Node connection'),
                    onTap: () {
                      Navigator.pop(context);
                      nodeDetails();
                    },
                  ),
                if (aggregateTools != null)
                  ListTile(
                    leading: const Icon(LucideIcons300.layers, size: 20),
                    title: Text(context.tr('工具消息展示', 'Tool message display')),
                    subtitle: Padding(
                      padding: const EdgeInsets.only(top: 8),
                      child: ValueListenableBuilder(
                        valueListenable: aggregateTools,
                        builder: (context, value, _) => SegmentedButton<bool>(
                          segments: [
                            ButtonSegment(
                              value: true,
                              label: Text(context.tr('合并展示', 'Grouped')),
                            ),
                            ButtonSegment(
                              value: false,
                              label: Text(context.tr('平铺', 'Flat')),
                            ),
                          ],
                          selected: {value},
                          onSelectionChanged: setAggregateTools == null
                              ? null
                              : (selected) =>
                                    setAggregateTools(selected.single),
                        ),
                      ),
                    ),
                  ),
                _SettingsLink(
                  icon: LucideIcons300.volume2,
                  title: context.tr('回复朗读', 'Read replies aloud'),
                  onTap: () => showReplyReadingSettings(context),
                ),
                if (showUpdates != null)
                  _SettingsLink(
                    icon: LucideIcons300.download,
                    title: context.tr('应用更新', 'App updates'),
                    onTap: showUpdates,
                  ),
              ],
            ),
          ),
        ),
      ),
    ),
  ),
);

class _SettingsLink extends StatelessWidget {
  const _SettingsLink({
    required this.icon,
    required this.title,
    this.subtitle,
    required this.onTap,
  });

  final IconData icon;
  final String title;
  final String? subtitle;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) => ListTile(
    leading: Icon(icon, size: 20),
    title: Text(title),
    subtitle: subtitle == null ? null : Text(subtitle!),
    trailing: const Icon(LucideIcons300.chevronRight, size: 18),
    onTap: onTap,
  );
}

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
