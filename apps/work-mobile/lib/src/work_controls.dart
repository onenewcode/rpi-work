import 'dart:async';

// Keep Material for focus, ink, and route behavior.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import 'node/work_node.dart';
import 'work_language.dart';
import 'work_theme.dart';

enum WorkNodeConnectionStatus { connected, disconnected, connecting }

class WorkNodeConnectionIndicator extends StatelessWidget {
  const WorkNodeConnectionIndicator(this.status, {super.key});

  final WorkNodeConnectionStatus status;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final (label, child) = switch (status) {
      WorkNodeConnectionStatus.connected => (
        context.tr('节点已连接', 'Node connected'),
        Icon(
          Icons.circle,
          size: 9,
          color: theme.brightness == Brightness.dark
              ? const Color(0xff6be59e)
              : const Color(0xff086939),
        ),
      ),
      WorkNodeConnectionStatus.disconnected => (
        context.tr('节点未连接', 'Node disconnected'),
        Icon(LucideIcons300.x, size: 16, color: theme.colorScheme.error),
      ),
      WorkNodeConnectionStatus.connecting => (
        context.tr('正在连接节点', 'Connecting to node'),
        SizedBox.square(
          dimension: 14,
          child: ExcludeSemantics(
            child: CircularProgressIndicator(
              strokeWidth: 2,
              value: MediaQuery.disableAnimationsOf(context) ? 0.75 : null,
            ),
          ),
        ),
      ),
    };
    return Tooltip(
      message: label,
      child: SizedBox.square(dimension: 20, child: Center(child: child)),
    );
  }
}

class WorkRunningDot extends StatefulWidget {
  const WorkRunningDot({super.key});

  @override
  State<WorkRunningDot> createState() => _WorkRunningDotState();
}

class _WorkRunningDotState extends State<WorkRunningDot> {
  Timer? _pulse;
  bool _bright = true;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (MediaQuery.disableAnimationsOf(context) ||
        !TickerMode.valuesOf(context).enabled) {
      _pulse?.cancel();
      _pulse = null;
      _bright = true;
    } else {
      _pulse ??= Timer.periodic(const Duration(milliseconds: 850), (_) {
        setState(() => _bright = !_bright);
      });
    }
  }

  @override
  void dispose() {
    _pulse?.cancel();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    final (bright, dim) = dark
        ? (const Color(0xff6be59e), const Color(0xff40a56b))
        : (const Color(0xff086939), const Color(0xff24834e));
    return Center(
      child: AnimatedContainer(
        duration: _pulse == null
            ? Duration.zero
            : const Duration(milliseconds: 650),
        curve: Curves.easeInOut,
        width: 9,
        height: 9,
        decoration: BoxDecoration(
          shape: BoxShape.circle,
          color: _bright ? bright : dim,
        ),
      ),
    );
  }
}

class WorkOfflineNotice extends StatelessWidget {
  const WorkOfflineNotice({
    super.key,
    required this.label,
    required this.actionLabel,
    required this.onPressed,
  });

  final String label;
  final String actionLabel;
  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    return ColoredBox(
      color: Color.alphaBlend(
        colors.error.withValues(alpha: 0.12),
        colors.surface,
      ),
      child: Padding(
        padding: const EdgeInsetsDirectional.only(start: 12, end: 6),
        child: Row(
          spacing: 8,
          children: [
            Icon(LucideIcons300.unplug, size: 18, color: colors.error),
            Expanded(
              child: Semantics(
                liveRegion: true,
                child: Text(label, style: theme.textTheme.bodySmall),
              ),
            ),
            TextButton(onPressed: onPressed, child: Text(actionLabel)),
          ],
        ),
      ),
    );
  }
}

class WorkComposerFrame extends StatelessWidget {
  const WorkComposerFrame({
    super.key,
    required this.focused,
    required this.child,
  });

  final bool focused;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: colors.surface,
        borderRadius: workComposerRadius,
        border: Border.all(
          color: focused ? colors.onSurfaceVariant : colors.outline,
        ),
      ),
      child: child,
    );
  }
}

class WorkComposerAction extends StatelessWidget {
  const WorkComposerAction({
    super.key,
    required this.tooltip,
    required this.onPressed,
    required this.icon,
    required this.primary,
    this.loading = false,
  });

  final String tooltip;
  final VoidCallback? onPressed;
  final IconData icon;
  final bool primary;
  final bool loading;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    return IconButton(
      tooltip: tooltip,
      onPressed: onPressed,
      style: IconButton.styleFrom(
        padding: EdgeInsets.zero,
        minimumSize: const Size.square(48),
        shape: const CircleBorder(),
      ),
      icon: DecoratedBox(
        decoration: BoxDecoration(
          shape: BoxShape.circle,
          color: primary ? colors.onSurface : colors.surfaceContainerHighest,
        ),
        child: SizedBox.square(
          dimension: 32,
          child: Center(
            child: loading
                ? SizedBox.square(
                    dimension: 15,
                    child: CircularProgressIndicator(
                      strokeWidth: 2,
                      color: colors.onSurfaceVariant,
                    ),
                  )
                : Icon(
                    icon,
                    size: 17,
                    color: primary ? colors.surface : colors.onSurfaceVariant,
                  ),
          ),
        ),
      ),
    );
  }
}

Future<T?> showWorkPanel<T>(
  BuildContext context, {
  required String title,
  String? englishTitle,
  required WidgetBuilder builder,
  bool avoidKeyboard = false,
}) {
  return showModalBottomSheet<T>(
    context: context,
    isScrollControlled: true,
    useSafeArea: true,
    showDragHandle: false,
    backgroundColor: Colors.transparent,
    elevation: 0,
    constraints: const BoxConstraints(maxWidth: 560),
    builder: (context) {
      final panel = ConstrainedBox(
        constraints: BoxConstraints(
          maxHeight: MediaQuery.sizeOf(context).height * 0.78,
        ),
        child: WorkPanel(
          title: englishTitle == null ? title : context.tr(title, englishTitle),
          child: builder(context),
        ),
      );
      if (!avoidKeyboard) return panel;
      return Padding(
        padding: EdgeInsets.only(
          bottom: MediaQuery.viewInsetsOf(context).bottom,
        ),
        child: panel,
      );
    },
  );
}

class WorkPanel extends StatelessWidget {
  const WorkPanel({super.key, required this.title, required this.child});

  final String title;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    return Material(
      color: colors.surface,
      shape: RoundedRectangleBorder(
        borderRadius: const BorderRadius.vertical(top: Radius.circular(12)),
        side: BorderSide(color: colors.outlineVariant),
      ),
      clipBehavior: Clip.antiAlias,
      child: SafeArea(
        top: false,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            ColoredBox(
              color: colors.surfaceContainerLow,
              child: Padding(
                padding: const EdgeInsetsDirectional.only(start: 16, end: 6),
                child: Row(
                  children: [
                    Expanded(
                      child: Semantics(
                        header: true,
                        child: Text(title, style: theme.textTheme.titleMedium),
                      ),
                    ),
                    IconButton(
                      tooltip: context.tr('关闭', 'Close'),
                      onPressed: () => Navigator.pop(context),
                      icon: const Icon(LucideIcons300.x),
                    ),
                  ],
                ),
              ),
            ),
            const Divider(),
            Flexible(
              child: SingleChildScrollView(
                padding: const EdgeInsets.all(12),
                child: child,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class WorkPanelAction extends StatelessWidget {
  const WorkPanelAction({
    super.key,
    required this.icon,
    required this.label,
    this.description,
    this.indicators = const [],
    this.selected = false,
    required this.onPressed,
  });

  final IconData icon;
  final String label;
  final String? description;
  final List<Widget> indicators;
  final bool selected;
  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    return SizedBox(
      width: double.infinity,
      child: MergeSemantics(
        child: TextButton(
          onPressed: onPressed,
          style: TextButton.styleFrom(
            minimumSize: const Size(44, 48),
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
            backgroundColor: selected ? colors.surfaceContainerHighest : null,
            disabledForegroundColor: colors.onSurfaceVariant,
          ),
          child: Semantics(
            selected: selected,
            child: Row(
              children: [
                Icon(icon, size: 17, color: colors.onSurfaceVariant),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(label, maxLines: 2, overflow: TextOverflow.ellipsis),
                      if (description case final detail? when detail.isNotEmpty)
                        Text(
                          detail,
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                          style: theme.textTheme.labelMedium?.copyWith(
                            color: colors.onSurfaceVariant,
                          ),
                        ),
                    ],
                  ),
                ),
                ...indicators,
                if (selected) const Icon(LucideIcons300.check, size: 16),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class WorkDialog extends StatelessWidget {
  const WorkDialog({
    super.key,
    required this.title,
    required this.content,
    required this.actions,
  });

  final String title;
  final Widget content;
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    return Dialog(
      backgroundColor: colors.surface,
      elevation: 0,
      insetPadding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
      constraints: const BoxConstraints(maxWidth: 420),
      clipBehavior: Clip.antiAlias,
      shape: RoundedRectangleBorder(
        borderRadius: workPanelRadius,
        side: BorderSide(color: colors.outlineVariant),
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          ColoredBox(
            color: colors.surfaceContainerLow,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
              child: Semantics(
                header: true,
                child: Text(title, style: theme.textTheme.titleMedium),
              ),
            ),
          ),
          const Divider(),
          Flexible(
            child: SingleChildScrollView(
              padding: const EdgeInsets.all(16),
              child: DefaultTextStyle.merge(
                style: theme.textTheme.bodyMedium,
                child: content,
              ),
            ),
          ),
          const Divider(),
          Padding(
            padding: const EdgeInsets.all(8),
            child: OverflowBar(
              alignment: MainAxisAlignment.end,
              overflowAlignment: OverflowBarAlignment.end,
              spacing: 8,
              overflowSpacing: 4,
              children: actions,
            ),
          ),
        ],
      ),
    );
  }
}

Widget workEditableMenu(BuildContext context, EditableTextState editor) =>
    workSelectionMenu(
      context,
      editor.contextMenuAnchors,
      editor.contextMenuButtonItems,
    );

Widget workReadOnlyMenu(BuildContext context, SelectableRegionState region) =>
    workSelectionMenu(
      context,
      region.contextMenuAnchors,
      region.contextMenuButtonItems,
    );

Widget workSelectionMenu(
  BuildContext context,
  TextSelectionToolbarAnchors anchors,
  List<ContextMenuButtonItem> buttons,
) {
  if (buttons.isEmpty) return const SizedBox.shrink();
  return TextSelectionToolbar(
    anchorAbove: anchors.primaryAnchor,
    anchorBelow: anchors.secondaryAnchor ?? anchors.primaryAnchor,
    toolbarBuilder: (context, child) {
      final colors = Theme.of(context).colorScheme;
      return Material(
        color: colors.surface,
        elevation: 3,
        shadowColor: colors.scrim.withValues(alpha: 0.24),
        shape: RoundedRectangleBorder(
          borderRadius: workControlRadius,
          side: BorderSide(color: colors.outline),
        ),
        clipBehavior: Clip.antiAlias,
        child: child,
      );
    },
    children: [
      for (final button in buttons)
        TextButton(
          onPressed: button.onPressed,
          child: Text(
            AdaptiveTextSelectionToolbar.getButtonLabel(context, button),
          ),
        ),
    ],
  );
}

/// Localizes messages generated by the node client and preserves other details.
String workNodeErrorLabel(BuildContext context, NodeException error) {
  final (chinese, english) = workNodeErrorTranslation(error);
  return context.tr(chinese, english);
}

(String, String) workNodeErrorTranslation(NodeException error) {
  final message = error.message;
  final status = error.status;
  return switch (message) {
    '授权已取消，请重新扫码。' => (
      message,
      'Authorization was canceled. Scan the code again.',
    ),
    '共享登录的用户名为 work。' => (message, 'The shared username is work.'),
    '请输入共享密码。' => (message, 'Enter the shared password.'),
    '请输入完整的 HTTPS 节点地址。' => (message, 'Enter the full HTTPS node address.'),
    'The node certificate could not be verified. Scan a new code on the computer.' =>
      ('无法核验节点证书。请在电脑上重新签发二维码并扫码。', message),
    'The node certificate could not be verified.' => ('无法核验节点证书。', message),
    '请使用已开启「工作协同」的 RPI Work 节点地址。' => (
      message,
      'Enter the address of an RPI Work node with Work Collaboration enabled.',
    ),
    '登录已取消。' => (message, 'Sign-in was canceled.'),
    '登录未获授权，请检查电脑上的共享密码。' => (
      message,
      'Sign-in was denied. Check the shared password on your computer.',
    ),
    '登录尝试过多，请稍后重试。' => (message, 'Too many sign-in attempts. Try again later.'),
    '节点拒绝了会话操作。' => (message, 'The node rejected the session action.'),
    '节点拒绝了会话配置。' => (message, 'The node rejected the session configuration.'),
    '节点拒绝了停止操作。' => (message, 'The node rejected the stop request.'),
    '节点拒绝恢复会话。' => (message, 'The node rejected the request to resume.'),
    '节点拒绝了队列操作。' => (message, 'The node rejected the queue action.'),
    '请输入 1 至 120 个字符的会话名称，且不要包含控制字符。' => (
      message,
      'Enter a session name of 1 to 120 characters without control characters.',
    ),
    '无效的项目 ID。' => (message, 'Invalid project ID.'),
    '无效的项目路径。' => (message, 'Invalid project path.'),
    '节点返回了重复的目录游标。' => (
      message,
      'The node returned a duplicate directory cursor.',
    ),
    'The request contains an unsupported value.' => ('请求包含不支持的值。', message),
    'Invalid session ID.' => ('无效的会话 ID。', message),
    'Invalid historical entry ID.' => ('无效的历史条目 ID。', message),
    'The node returned an invalid response.' => ('节点返回了无效的响应。', message),
    'The node did not respond in time.' => ('节点响应超时。', message),
    'The connection to the node failed.' => ('无法连接到节点。', message),
    'Enter a fresh code from your authenticator.' => (
      '请输入验证器上的有效验证码。',
      message,
    ),
    'Pairing code has expired. Scan a new code.' => ('授权码已过期，请重新扫码。', message),
    'The pairing code does not match a node with sharing enabled.' => (
      '授权码与已开启「工作协同」的节点不匹配。',
      message,
    ),
    'The address belongs to a different node.' => ('此地址对应的节点已变更。', message),
    'The node did not confirm authorization.' => ('节点未确认授权。', message),
    'Node authorization has ended.' => ('节点授权已结束。', message),
    'Node authorization was denied or has ended.' => ('节点授权被拒绝或已结束。', message),
    'The node returned a redirect.' => ('节点返回了重定向。', message),
    'The node received too many requests.' => ('节点收到过多请求。', message),
    _
        when status != null &&
            message == 'The node request failed (HTTP $status).' =>
      ('节点请求失败（HTTP $status）。', message),
    _ => (message, message),
  };
}
