import 'dart:convert';

// Use the Material theme shared by transcript cards and the trace panel.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

String normalizeToolName(String? name) {
  final tool = (name ?? '').trim().toLowerCase();
  return tool.startsWith('functions.')
      ? tool.substring('functions.'.length)
      : tool;
}

bool isShellTool(String name) => const {
  'bash',
  'shell',
  'sh',
  'zsh',
  'run_command',
  'exec',
  'powershell',
  'pwsh',
}.contains(name);

IconData toolKindIcon(String? name, Object? arguments) =>
    switch (normalizeToolName(name)) {
      final tool when isShellTool(tool) => LucideIcons300.terminal,
      'delegate_task' => LucideIcons300.network,
      'read' || 'read_file' || 'readfile' || 'cat' =>
        _isSkillRead(arguments)
            ? LucideIcons300.bookOpen
            : LucideIcons300.fileText,
      'edit' ||
      'edit_file' ||
      'multiedit' ||
      'apply_patch' ||
      'write' ||
      'write_file' ||
      'writefile' => LucideIcons300.pencil,
      'plan' || 'todo' => LucideIcons300.listChecks,
      'ask_user' || 'ask' => LucideIcons300.messageCircleQuestionMark,
      'fetch' ||
      'webfetch' ||
      'web_fetch' ||
      'http_get' ||
      'open_url' => LucideIcons300.globe,
      'grep' ||
      'glob' ||
      'find' ||
      'search' ||
      'search_files' ||
      'file_search' ||
      'rg' ||
      'websearch' ||
      'web_search' ||
      'ls' ||
      'list' ||
      'list_files' ||
      'list_directory' => LucideIcons300.search,
      _ => LucideIcons300.wrench,
    };

bool _isSkillRead(Object? arguments) {
  var record = arguments;
  if (record is String && record.trimLeft().startsWith('{')) {
    try {
      record = jsonDecode(record);
    } on FormatException {
      return false;
    }
  }
  if (record is! Map) return false;
  for (final key in const ['path', 'filePath', 'file_path']) {
    if (!record.containsKey(key)) continue;
    final path = record[key];
    if (path is! String) return false;
    final parts = path.split(RegExp(r'[/\\]'));
    if (parts.length < 2 || parts.last != 'SKILL.md') return false;
    final name = parts[parts.length - 2];
    return name.trim().isNotEmpty &&
        !RegExp(r'^(?:\.{1,2}|[a-z]:)$', caseSensitive: false).hasMatch(name) &&
        !RegExp(r'[\r\n\x00]').hasMatch(name);
  }
  return false;
}

class ToolStatusIcon extends StatelessWidget {
  const ToolStatusIcon({super.key, required this.kind, this.status});

  final IconData kind;
  final String? status;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    return Icon(
      switch (status) {
        'Pending' || 'Running' => LucideIcons300.loaderCircle,
        'Failed' => LucideIcons300.circleAlert,
        _ => kind,
      },
      size: 16,
      color: status == 'Failed' ? colors.error : colors.onSurfaceVariant,
    );
  }
}
