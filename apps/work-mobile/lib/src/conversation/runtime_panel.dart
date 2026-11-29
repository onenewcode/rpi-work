import 'dart:async';

// Use the same Material components as the conversation screen.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import '../node/work_node.dart';

enum RuntimePicker {
  model('选择模型', 'get_available_models', 'set_model'),
  thinking('选择思考等级', 'get_available_thinking_levels', 'set_thinking_level');

  const RuntimePicker(this.title, this.listCommand, this.setCommand);

  final String title;
  final String listCommand;
  final String setCommand;

  bool supportedBy(Set<String>? commands) =>
      commands != null &&
      commands.contains(listCommand) &&
      commands.contains(setCommand);
}

Future<void> showRuntimePanel(
  BuildContext context, {
  required WorkNode node,
  required String sessionId,
  required Set<String> commands,
  required bool Function() canWrite,
  VoidCallback? authorizationLost,
  VoidCallback? changed,
  String? lastCompactionSummary,
  RuntimePicker? picker,
}) async {
  final panel = _RuntimePanel(
    node: node,
    sessionId: sessionId,
    commands: Set.unmodifiable(commands),
    canWrite: canWrite,
    authorizationLost: authorizationLost,
    changed: changed,
    lastCompactionSummary: lastCompactionSummary,
    picker: picker,
  );
  if (picker == null) {
    await Navigator.of(context).push<void>(
      MaterialPageRoute<void>(fullscreenDialog: true, builder: (_) => panel),
    );
    return;
  }
  await showModalBottomSheet<void>(
    context: context,
    isScrollControlled: true,
    useSafeArea: true,
    constraints: const BoxConstraints(maxWidth: 560),
    builder: (context) => Padding(
      padding: EdgeInsets.only(bottom: MediaQuery.viewInsetsOf(context).bottom),
      child: SafeArea(
        top: false,
        child: FractionallySizedBox(
          heightFactor: picker == RuntimePicker.model ? 0.66 : 0.56,
          child: panel,
        ),
      ),
    ),
  );
}

class _RuntimePanel extends StatefulWidget {
  const _RuntimePanel({
    required this.node,
    required this.sessionId,
    required this.commands,
    required this.canWrite,
    this.authorizationLost,
    this.changed,
    this.lastCompactionSummary,
    this.picker,
  });

  final WorkNode node;
  final String sessionId;
  final Set<String> commands;
  final bool Function() canWrite;
  final VoidCallback? authorizationLost;
  final VoidCallback? changed;
  final String? lastCompactionSummary;
  final RuntimePicker? picker;

  @override
  State<_RuntimePanel> createState() => _RuntimePanelState();
}

class _RuntimePanelState extends State<_RuntimePanel> {
  final _instructions = TextEditingController();
  final _errors = <String, String>{};
  RuntimeConfiguration? _config;
  RuntimeSummary? _summary;
  List<RuntimeModel>? _models;
  List<String>? _levels;
  RuntimeToolCatalog? _tools;
  Set<String>? _toolDraft;
  String? _compactSummary;
  String? _notice;
  bool _reading = false;
  bool _writing = false;
  bool _expired = false;
  bool _pendingCompact = false;
  StreamSubscription<WireEvent>? _settlements;
  Timer? _settlementDeadline;

  WorkNode get _node => widget.node;
  String get _id => widget.sessionId;

  bool _supports(String command) =>
      widget.commands.contains(command) &&
      (_config?.commands.contains(command) ?? false);

  bool _mayWrite({String? command}) =>
      !_expired &&
      !_pendingCompact &&
      _summary?.busy != true &&
      !_errors.containsKey('当前运行状态') &&
      (command == null || _supports(command)) &&
      widget.canWrite();

  bool _canEdit({String? command}) =>
      !_reading && !_writing && _mayWrite(command: command);

  @override
  void initState() {
    super.initState();
    unawaited(_refresh());
  }

  @override
  void dispose() {
    _stopWatching();
    _instructions.dispose();
    super.dispose();
  }

  void _loseAuthorization() {
    if (_expired) return;
    _stopWatching();
    _expired = true;
    final notify = widget.authorizationLost;
    if (notify == null) return;
    final route = ModalRoute.of(context);
    if (route != null && route.isActive) route.navigator?.removeRoute(route);
    notify();
  }

  Future<T?> _read<T>(String label, Future<T> Function() action) async {
    try {
      return await action();
    } on NodeException catch (error) {
      if (mounted) {
        _errors[label] = error.authorizationLost ? '节点授权已结束。' : error.message;
        if (error.authorizationLost) _loseAuthorization();
      }
      return null;
    }
  }

  Future<void> _refresh() async {
    if (_reading || _expired) return;
    setState(() {
      _reading = true;
      _errors.clear();
    });
    final config = await _read('会话配置', () => _node.runtimeConfiguration(_id));
    if (!mounted || _expired) {
      if (mounted) setState(() => _reading = false);
      return;
    }
    _config = config;
    final rpi = config?.protocol == 'rpi';
    await Future.wait<void>([
      () async {
        _summary = _supports('get_state')
            ? await _read('当前运行状态', () => _node.runtimeSummary(_id))
            : null;
      }(),
      () async {
        _models =
            rpi &&
                widget.picker != RuntimePicker.thinking &&
                _supports(RuntimePicker.model.listCommand)
            ? await _read('模型', () => _node.runtimeModels(_id))
            : null;
      }(),
      () async {
        _levels =
            rpi &&
                widget.picker != RuntimePicker.model &&
                _supports(RuntimePicker.thinking.listCommand)
            ? await _read('推理强度', () => _node.runtimeThinkingLevels(_id))
            : null;
      }(),
      () async {
        _tools = widget.picker == null && _supports('get_available_tools')
            ? await _read('工具', () => _node.runtimeTools(_id))
            : null;
        _toolDraft = _tools?.activeTools?.toSet();
      }(),
    ]);
    if (mounted) setState(() => _reading = false);
  }

  Future<void> _write(
    Future<void> Function() action, {
    String? command,
    bool Function()? confirmed,
  }) async {
    if (!_canEdit(command: command)) return;
    setState(() {
      _writing = true;
      _notice = null;
    });
    var acknowledged = false;
    try {
      await action();
      acknowledged = true;
      widget.changed?.call();
    } on NodeException catch (error) {
      if (!mounted) return;
      _notice = error.outcomeUnknown ? '节点操作结果未知，正在重新读取当前状态。' : error.message;
      if (error.authorizationLost) _loseAuthorization();
      if (error.outcomeUnknown) widget.changed?.call();
    } finally {
      if (mounted) {
        await _refresh();
        if (mounted) {
          setState(() {
            _writing = false;
            if (acknowledged && confirmed?.call() == false) {
              _notice = '节点已响应，当前配置值仍待确认。';
            }
          });
          if (widget.picker != null &&
              acknowledged &&
              _notice == null &&
              ModalRoute.of(context)?.isCurrent == true) {
            widget.changed?.call();
            Navigator.of(context).pop();
          }
        }
      }
    }
  }

  bool _isCurrentModel(RuntimeModel model) =>
      _summary?.modelId == model.id && _summary?.provider == model.provider;

  bool _isCurrentLevel(String level) => _summary?.thinkingLevel == level;

  Future<void> _setModel(RuntimeModel model) => _write(
    () => _node.setRuntimeModel(_id, model),
    command: RuntimePicker.model.setCommand,
    confirmed: () => _isCurrentModel(model),
  );

  Future<void> _setLevel(String level) => _write(
    () => _node.setRuntimeThinking(_id, level),
    command: RuntimePicker.thinking.setCommand,
    confirmed: () => _isCurrentLevel(level),
  );

  Future<void> _chooseModel() async {
    final models = _models;
    if (models == null) return;
    final selected = await _pick<RuntimeModel>(
      RuntimePicker.model.title,
      models,
      label: (item) => item.name,
      groupBy: (item) => item.provider,
      searchTerms: (item) => item.id,
      selected: _isCurrentModel,
    );
    if (mounted && selected != null) await _setModel(selected);
  }

  Future<void> _chooseLevel() async {
    final levels = _levels;
    if (levels == null) return;
    final selected = await _pick<String>(
      RuntimePicker.thinking.title,
      levels,
      label: runtimeThinkingLabel,
      selected: _isCurrentLevel,
    );
    if (mounted && selected != null) await _setLevel(selected);
  }

  Future<void> _chooseOption(RuntimeOption option) async {
    final selected = await _pick<RuntimeOptionChoice>(
      option.name,
      option.choices,
      label: (item) => item.label,
      detail: (item) => item.description,
      selected: (item) => item.value == option.currentValue,
    );
    if (!mounted || selected == null) return;
    await _write(
      () => _node.setRuntimeOption(_id, option.id, selected.value),
      confirmed: () =>
          _config?.options.any(
            (item) =>
                item.id == option.id && item.currentValue == selected.value,
          ) ==
          true,
    );
  }

  Future<T?> _pick<T>(
    String title,
    List<T> options, {
    required String Function(T) label,
    required bool Function(T) selected,
    String? Function(T)? detail,
    String Function(T)? groupBy,
    String Function(T)? searchTerms,
  }) {
    return showDialog<T>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text(title),
        content: SizedBox(
          width: 420,
          height: 420,
          child: _RuntimeChoices<T>(
            options: options,
            label: label,
            detail: detail,
            groupBy: groupBy,
            searchTerms: searchTerms,
            selected: selected,
            choose: (item) => Navigator.of(context).pop(item),
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: const Text('关闭'),
          ),
        ],
      ),
    );
  }

  Future<void> _compact() async {
    final instructions = _instructions.text.trim().isEmpty
        ? null
        : _instructions.text;
    await _write(() async {
      // Capture a session cursor before submission so replay can cover a fast settlement.
      int? afterSeq;
      try {
        afterSeq = (await _node.getSession(_id)).lastSeq;
      } on NodeException catch (error) {
        if (error.authorizationLost) rethrow;
      }
      if (!mounted || !_mayWrite(command: 'compact')) return;
      final result = await _node.compactRuntime(
        _id,
        instructions: instructions,
      );
      if (!mounted) return;
      _compactSummary = result.summary;
      _notice = switch (result.outcome) {
        'compacted' => '上下文压缩已完成。',
        'aborted' || 'cancelled' => '压缩已中止。',
        'failed' || 'declined' => '节点未能完成压缩。',
        _ when result.pending => '节点已接受压缩请求，等待结算。',
        _ when result.summary != null => '节点已返回压缩摘要。',
        _ => '节点已响应，压缩结果仍待确认。',
      };
      if (result.pending && result.outcome == null) {
        if (afterSeq != null) {
          _watchCompaction(afterSeq);
        } else {
          _notice = '节点已接受压缩请求，可返回会话查看进度。';
        }
      }
    }, command: 'compact');
  }

  void _watchCompaction(int afterSeq) {
    _pendingCompact = true;
    _settlements = _node
        .events(_id, afterSeq: afterSeq)
        .listen(
          (event) {
            if (!mounted || event.type != 'agent_settled') return;
            if (event.data['outcome'] != 'compacted') return;
            final summary = event.data['summary'];
            _finishCompaction(
              '上下文压缩已完成。',
              summary: summary is String && summary.trim().isNotEmpty
                  ? summary
                  : null,
            );
            widget.changed?.call();
          },
          onError: (Object error) {
            if (!mounted) return;
            if (error is NodeException && error.authorizationLost) {
              setState(_loseAuthorization);
            } else {
              _finishCompaction('压缩结果仍待确认，可返回会话查看进度。');
            }
          },
          onDone: () => _finishCompaction('压缩结果仍待确认，可返回会话查看进度。'),
        );
    _settlementDeadline = Timer(const Duration(minutes: 2), () {
      _finishCompaction('压缩结果仍待确认，可返回会话查看进度。');
    });
  }

  void _stopWatching() {
    _settlementDeadline?.cancel();
    unawaited(_settlements?.cancel());
    _settlements = null;
  }

  void _finishCompaction(String notice, {String? summary}) {
    if (!mounted || !_pendingCompact) return;
    _stopWatching();
    setState(() {
      _pendingCompact = false;
      _notice = notice;
      if (summary != null) _compactSummary = summary;
    });
    // A refresh already in flight could have started before settlement.
    if (!_reading) unawaited(_refresh());
  }

  Widget _buildPicker(RuntimePicker picker) {
    final enabled = _canEdit(command: picker.setCommand);
    final count = picker == RuntimePicker.model
        ? _models?.length
        : _levels?.length;
    return Column(
      children: [
        Padding(
          padding: const EdgeInsetsDirectional.only(start: 16, end: 4),
          child: Row(
            children: [
              Expanded(
                child: Text(
                  picker.title,
                  style: Theme.of(context).textTheme.titleMedium,
                ),
              ),
              IconButton(
                tooltip: '刷新',
                icon: const Icon(Icons.refresh),
                onPressed: _reading || _writing || _expired ? null : _refresh,
              ),
              IconButton(
                tooltip: '关闭',
                icon: const Icon(Icons.close),
                onPressed: () => Navigator.pop(context),
              ),
            ],
          ),
        ),
        if (_reading || _writing) const LinearProgressIndicator(),
        if (!_reading &&
            _errors.isEmpty &&
            count != null &&
            count > 0 &&
            !enabled &&
            !_writing)
          const ListTile(title: Text('会话当前无法切换，请在空闲时重试。')),
        if (_notice case final notice?) ListTile(title: Text(notice)),
        Expanded(
          child: _errors.isNotEmpty
              ? ListView(
                  children: [
                    for (final entry in _errors.entries)
                      ListTile(
                        title: Text(entry.key),
                        subtitle: Text(entry.value),
                      ),
                  ],
                )
              : switch (picker) {
                  RuntimePicker.model when _models?.isNotEmpty == true =>
                    _RuntimeChoices<RuntimeModel>(
                      options: _models!,
                      label: (item) => item.name,
                      groupBy: (item) => item.provider,
                      searchTerms: (item) => item.id,
                      selected: _isCurrentModel,
                      choose: enabled ? _setModel : null,
                    ),
                  RuntimePicker.thinking when _levels?.isNotEmpty == true =>
                    _RuntimeChoices<String>(
                      options: _levels!,
                      label: runtimeThinkingLabel,
                      selected: _isCurrentLevel,
                      choose: enabled ? _setLevel : null,
                    ),
                  _ =>
                    _reading
                        ? const SizedBox.shrink()
                        : const Center(child: Text('节点未提供可选项。')),
                },
        ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    if (widget.picker case final picker?) return _buildPicker(picker);
    final summary = _summary;
    final models = _models;
    final levels = _levels;
    final config = _config;
    final settings = <Widget>[
      if (summary?.modelLabel != null || models != null)
        ListTile(
          title: const Text('模型'),
          subtitle: Text(summary?.modelLabel ?? '节点未报告当前模型'),
          trailing: models?.isNotEmpty == true && _canEdit(command: 'set_model')
              ? const Icon(Icons.chevron_right)
              : null,
          onTap: models?.isNotEmpty == true && _canEdit(command: 'set_model')
              ? _chooseModel
              : null,
        ),
      if (summary?.thinkingLevel != null || levels != null)
        ListTile(
          title: const Text('推理强度'),
          subtitle: Text(
            summary?.thinkingLevel == null
                ? '节点未报告当前推理强度'
                : runtimeThinkingLabel(summary!.thinkingLevel!),
          ),
          trailing:
              levels?.isNotEmpty == true &&
                  _canEdit(command: 'set_thinking_level')
              ? const Icon(Icons.chevron_right)
              : null,
          onTap:
              levels?.isNotEmpty == true &&
                  _canEdit(command: 'set_thinking_level')
              ? _chooseLevel
              : null,
        ),
      if (_tools case final tools?) _toolSettings(tools),
      if (config?.protocol == 'acp')
        for (final option in config!.options)
          ListTile(
            title: Text(option.name),
            subtitle: Text(_optionLabel(option)),
            trailing: _canEdit() ? const Icon(Icons.chevron_right) : null,
            onTap: _canEdit() ? () => _chooseOption(option) : null,
          ),
    ];
    return Scaffold(
      appBar: AppBar(
        title: const Text('会话运行配置'),
        actions: [
          IconButton(
            tooltip: '刷新',
            icon: const Icon(Icons.refresh),
            onPressed: _reading || _writing || _expired ? null : _refresh,
          ),
        ],
      ),
      body: SafeArea(
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 640),
            child: ListView(
              padding: const EdgeInsets.fromLTRB(16, 8, 16, 24),
              children: [
                if (_reading || _writing) const LinearProgressIndicator(),
                if (_expired) const ListTile(title: Text('节点授权已结束。')),
                if (_notice case final notice?) ListTile(title: Text(notice)),
                for (final entry in _errors.entries)
                  ListTile(title: Text(entry.key), subtitle: Text(entry.value)),
                ...settings,
                if (summary != null) _RuntimeUsage(summary: summary),
                if (_supports('compact')) ...[
                  const Divider(),
                  const ListTile(title: Text('压缩上下文')),
                  TextField(
                    controller: _instructions,
                    enabled: _canEdit(command: 'compact'),
                    minLines: 1,
                    maxLines: 3,
                    decoration: const InputDecoration(
                      labelText: '压缩指示（可选）',
                      border: OutlineInputBorder(),
                    ),
                  ),
                  const SizedBox(height: 8),
                  Align(
                    alignment: AlignmentDirectional.centerEnd,
                    child: FilledButton(
                      onPressed: _canEdit(command: 'compact') ? _compact : null,
                      child: const Text('压缩上下文'),
                    ),
                  ),
                ],
                if (_compactSummary case final value?)
                  _summaryCard('本次压缩摘要', value),
                if (_compactSummary == null)
                  if (widget.lastCompactionSummary case final stored?)
                    _summaryCard('最近压缩摘要', stored),
                if (!_reading &&
                    !_expired &&
                    _errors.isEmpty &&
                    settings.isEmpty &&
                    summary == null &&
                    !_supports('compact') &&
                    !_supports('get_session_branch'))
                  const ListTile(title: Text('当前会话未提供运行配置。')),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _toolSettings(RuntimeToolCatalog tools) {
    final draft = _toolDraft;
    final active = tools.activeTools;
    final editable = draft != null && _canEdit(command: 'set_active_tools');
    return ExpansionTile(
      title: const Text('工具'),
      subtitle: Text(active == null ? '节点未报告启用的工具' : '已启用 ${active.length} 项'),
      children: [
        if (tools.tools.isEmpty) const ListTile(title: Text('没有可选工具')),
        for (final tool in tools.tools)
          CheckboxListTile(
            title: Text(tool),
            value: draft?.contains(tool),
            tristate: draft == null,
            onChanged: editable
                ? (checked) => setState(() {
                    if (checked == true) {
                      draft.add(tool);
                    } else {
                      draft.remove(tool);
                    }
                  })
                : null,
          ),
        if (active != null)
          for (final tool in active.difference(tools.tools.toSet()))
            CheckboxListTile(title: Text(tool), value: true, onChanged: null),
        if (active != null && draft != null && _supports('set_active_tools'))
          Padding(
            padding: const EdgeInsetsDirectional.only(end: 16, bottom: 8),
            child: Align(
              alignment: AlignmentDirectional.centerEnd,
              child: FilledButton(
                onPressed: editable && !_sameTools(active, draft)
                    ? () {
                        final target = draft.toSet();
                        _write(
                          () => _node.setRuntimeTools(_id, target),
                          command: 'set_active_tools',
                          confirmed: () =>
                              _sameTools(_tools?.activeTools, target),
                        );
                      }
                    : null,
                child: const Text('应用工具配置'),
              ),
            ),
          ),
      ],
    );
  }

  Widget _summaryCard(String title, String summary) => Card(
    child: Padding(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(title, style: Theme.of(context).textTheme.titleSmall),
          const SizedBox(height: 8),
          SelectableText(summary),
        ],
      ),
    ),
  );
}

class _RuntimeChoices<T> extends StatefulWidget {
  const _RuntimeChoices({
    required this.options,
    required this.label,
    required this.selected,
    this.detail,
    this.groupBy,
    this.searchTerms,
    this.choose,
  });

  final List<T> options;
  final String Function(T) label;
  final bool Function(T) selected;
  final String? Function(T)? detail;
  final String Function(T)? groupBy;
  final String Function(T)? searchTerms;
  final ValueChanged<T>? choose;

  @override
  State<_RuntimeChoices<T>> createState() => _RuntimeChoicesState<T>();
}

class _RuntimeChoicesState<T> extends State<_RuntimeChoices<T>> {
  String _query = '';

  @override
  Widget build(BuildContext context) {
    final groups = <String?, List<T>>{};
    for (final item in widget.options) {
      final group = widget.groupBy?.call(item);
      final matches = groups.putIfAbsent(group, () => []);
      final text =
          '${widget.label(item)} ${group ?? ''} '
          '${widget.searchTerms?.call(item) ?? ''}';
      if (text.toLowerCase().contains(_query)) matches.add(item);
    }
    final rows = [
      for (final MapEntry(:key, :value) in groups.entries)
        for (final (index, item) in value.indexed)
          (index == 0 ? key : null, item),
    ];
    return Column(
      children: [
        if (widget.searchTerms != null)
          Padding(
            padding: const EdgeInsets.all(12),
            child: TextField(
              decoration: const InputDecoration(
                prefixIcon: Icon(Icons.search),
                hintText: '搜索名称、提供商或模型 ID',
              ),
              onChanged: (value) =>
                  setState(() => _query = value.trim().toLowerCase()),
            ),
          ),
        Expanded(
          child: rows.isEmpty
              ? const Center(child: Text('没有匹配的选项'))
              : ListView.builder(
                  itemCount: rows.length,
                  itemBuilder: (context, index) {
                    final (heading, item) = rows[index];
                    final subtitle = widget.detail?.call(item);
                    final current = widget.selected(item);
                    final tile = ListTile(
                      title: Text(widget.label(item)),
                      subtitle: subtitle == null ? null : Text(subtitle),
                      trailing: current ? const Icon(Icons.check) : null,
                      selected: current,
                      enabled: current || widget.choose != null,
                      onTap: current || widget.choose == null
                          ? null
                          : () => widget.choose!(item),
                    );
                    if (heading == null) return tile;
                    final theme = Theme.of(context);
                    return Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Padding(
                          padding: const EdgeInsets.fromLTRB(16, 12, 16, 4),
                          child: Semantics(
                            header: true,
                            child: Text(
                              heading,
                              style: theme.textTheme.labelMedium?.copyWith(
                                color: theme.colorScheme.onSurfaceVariant,
                              ),
                            ),
                          ),
                        ),
                        tile,
                      ],
                    );
                  },
                ),
        ),
      ],
    );
  }
}

bool _sameTools(Set<String>? a, Set<String> b) =>
    a != null && a.length == b.length && a.containsAll(b);

String _optionLabel(RuntimeOption option) {
  for (final choice in option.choices) {
    if (choice.value == option.currentValue) return choice.label;
  }
  return option.currentValue ?? '节点未报告当前选项';
}

String runtimeThinkingLabel(String level) => switch (level) {
  'off' => '关闭',
  'minimal' => '极低',
  'low' => '低',
  'medium' => '中',
  'high' => '高',
  'xhigh' => '极高',
  'max' => '最高',
  _ => level,
};

class RuntimeUsage {
  RuntimeUsage(
    RuntimeSummary? summary, {
    Iterable<Json> recentReplies = const [],
  }) : tokens = _number(summary?.context ?? const {}, ['tokens']),
       window = _number(summary?.context ?? const {}, ['window']),
       threshold = _number(summary?.context ?? const {}, ['threshold']) {
    final reportedPercent = _number(summary?.context ?? const {}, ['percent']);
    percent =
        reportedPercent ??
        (tokens != null && window != null && window! > 0
            ? tokens! / window! * 100
            : null);

    var stats = summary?.stats ?? const <String, Object?>{};
    const inputKeys = ['inputTokens', 'input_tokens', 'input', 'promptTokens'];
    const outputKeys = [
      'outputTokens',
      'output_tokens',
      'output',
      'completionTokens',
    ];
    const readKeys = [
      'cachedTokens',
      'cacheReadTokens',
      'cache_read_tokens',
      'cacheRead',
      'cache_read',
    ];
    const writeKeys = [
      'cacheWriteTokens',
      'cache_write_tokens',
      'cacheWrite',
      'cache_write',
    ];
    const totalKeys = ['totalTokens', 'total_tokens'];
    const uncachedKeys = ['uncachedTokens', 'uncached_tokens'];
    final usageKeys = [
      inputKeys,
      outputKeys,
      readKeys,
      writeKeys,
      totalKeys,
      uncachedKeys,
    ];
    bool hasUsage(Json data) =>
        usageKeys.any((keys) => (_number(data, keys) ?? 0) > 0);
    final reportedCacheName = stats['cacheName'] ?? stats['cache_name'];
    if (!hasUsage(stats)) {
      // Some nodes report usage only on assistant messages.
      for (final reply in recentReplies) {
        if (!hasUsage(reply)) continue;
        stats = {
          ...reply,
          'cacheReadTokens': _number(reply, readKeys) ?? 0,
          'cacheWriteTokens': _number(reply, writeKeys) ?? 0,
        };
        break;
      }
    }
    final nativeInput = _number(stats, inputKeys);
    final read = _number(stats, readKeys);
    final written = _number(stats, writeKeys);
    final uncached =
        _number(stats, uncachedKeys) ??
        (nativeInput != null && (read != null || written != null)
            ? nativeInput + (written ?? 0)
            : null);
    final input = uncached == null ? nativeInput : uncached + (read ?? 0);
    final total = _number(stats, totalKeys);
    final output =
        _number(stats, outputKeys) ??
        (total != null && input != null && total >= input
            ? total - input
            : null);
    final ratio = _number(stats, ['cacheHitRatio', 'cache_hit_ratio']);
    cachePercent = ratio != null && ratio <= 1
        ? ratio * 100
        : input != null && read != null && input > 0 && read <= input
        ? read / input * 100
        : null;
    final name = stats['cacheName'] ?? stats['cache_name'] ?? reportedCacheName;
    cacheName = name is String && name.trim().isNotEmpty ? name.trim() : null;
    this.nativeInput = nativeInput;
    this.read = read;
    this.written = written;
    this.input = input;
    this.output = output;
    this.total = total;
  }

  final num? tokens;
  final num? window;
  final num? threshold;
  late final num? percent;
  late final num? nativeInput;
  late final num? input;
  late final num? output;
  late final num? read;
  late final num? written;
  late final num? total;
  late final num? cachePercent;
  late final String? cacheName;
}

class _RuntimeUsage extends StatelessWidget {
  const _RuntimeUsage({required this.summary});

  final RuntimeSummary summary;

  @override
  Widget build(BuildContext context) {
    final usage = RuntimeUsage(summary);
    final RuntimeUsage(:tokens, :window, :threshold, :percent, :cachePercent) =
        usage;
    final fields = {
      if (usage.read != null || usage.written != null)
        '输入（含缓存）': usage.input
      else
        '输入（节点计数）': usage.nativeInput,
      '输出': usage.output,
      '缓存读取': usage.read,
      '缓存写入': usage.written,
      '总计': usage.total,
    };
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text('会话上下文', style: Theme.of(context).textTheme.titleMedium),
            if (tokens != null || window != null)
              Text(
                '${formatRuntimeNumber(tokens)} / ${formatRuntimeNumber(window)} Token',
              ),
            if (percent != null) ...[
              const SizedBox(height: 8),
              LinearProgressIndicator(
                value: percent / 100,
                semanticsLabel: '已使用上下文',
              ),
              Text('${formatRuntimeNumber(percent)}%'),
            ],
            if (threshold != null)
              Text('压缩阈值：${formatRuntimeNumber(threshold)} Token'),
            if (fields.values.any((value) => value != null) ||
                cachePercent != null) ...[
              const SizedBox(height: 8),
              Text('会话累计 Token', style: Theme.of(context).textTheme.titleSmall),
              for (final entry in fields.entries)
                if (entry.value != null)
                  Text('${entry.key}：${formatRuntimeNumber(entry.value)}'),
              if (cachePercent != null)
                Text('缓存命中率：${formatRuntimeNumber(cachePercent)}%'),
            ],
            if (tokens == null &&
                window == null &&
                percent == null &&
                threshold == null &&
                fields.values.every((value) => value == null) &&
                cachePercent == null)
              const Text('节点未报告上下文或 Token 用量。'),
          ],
        ),
      ),
    );
  }
}

num? _number(Json source, List<String> keys) {
  final usage = source['usage'];
  for (final key in keys) {
    final value = source[key] ?? (usage is Json ? usage[key] : null);
    if (value is num && value.isFinite && value >= 0) return value;
  }
  return null;
}

String formatRuntimeNumber(num? value) {
  if (value == null) return '—';
  final text = value is int ? '$value' : value.toStringAsFixed(1);
  final parts = text.split('.');
  final grouped = parts.first.replaceAllMapped(
    RegExp(r'\B(?=(\d{3})+(?!\d))'),
    (_) => ',',
  );
  return parts.length == 1 || parts.last == '0'
      ? grouped
      : '$grouped.${parts.last}';
}
