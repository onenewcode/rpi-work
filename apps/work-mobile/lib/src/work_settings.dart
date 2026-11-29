// Use Material controls shared by the workspace and connection screens.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import 'conversation/read_aloud.dart';
import 'work_controls.dart';

Future<void> showWorkSettings(
  BuildContext context, {
  VoidCallback? nodeDetails,
  VoidCallback? showUpdates,
  ValueNotifier<bool>? aggregateTools,
  ValueChanged<bool>? setAggregateTools,
}) => showWorkPanel<void>(
  context,
  title: '设置',
  builder: (context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      if (nodeDetails != null)
        WorkPanelAction(
          icon: LucideIcons300.server,
          label: '节点连接',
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
            title: const Text('聚合工具消息'),
            value: value,
            onChanged: setAggregateTools,
          ),
        ),
      WorkPanelAction(
        icon: LucideIcons300.volume2,
        label: '回复朗读',
        onPressed: () => showReplyReadingSettings(context),
      ),
      if (showUpdates != null)
        WorkPanelAction(
          icon: LucideIcons300.download,
          label: '应用更新',
          onPressed: showUpdates,
        ),
    ],
  ),
);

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
          label: '设置',
          onPressed: onPressed,
        ),
      ),
    ],
  );
}
