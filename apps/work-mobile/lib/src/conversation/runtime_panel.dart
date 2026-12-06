import 'dart:async';

// Use the same Material components as the conversation screen.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import '../node/work_node.dart';
import '../work_controls.dart'
    show workNodeErrorLabel, workNodeErrorTranslation;
import '../work_language.dart';

enum RuntimePicker {
  model('选择模型', 'Select model', 'get_available_models', 'set_model'),
  thinking(
    '选择思考等级',
    'Select thinking level',
    'get_available_thinking_levels',
    'set_thinking_level',
  );

  const RuntimePicker(
    this.title,
    this._englishTitle,
    this.listCommand,
    this.setCommand,
  );

  final String title;
  final String _englishTitle;
  final String listCommand;
  final String setCommand;

  String titleFor(BuildContext context) => context.tr(title, _englishTitle);

  bool supportedBy(Set<String>? commands) =>
      commands != null &&
      commands.contains(listCommand) &&
      commands.contains(setCommand);
}

sealed class RuntimeChoice {
  const RuntimeChoice(this.picker);

  final RuntimePicker picker;

  bool matches(RuntimeSummary? summary);
  Future<void> apply(WorkNode node, String id);
}

class ModelChoice extends RuntimeChoice {
  const ModelChoice(this.model) : super(RuntimePicker.model);

  final RuntimeModel model;

  @override
  bool matches(RuntimeSummary? summary) =>
      summary?.provider == model.provider && summary?.modelId == model.id;

  @override
  Future<void> apply(WorkNode node, String id) =>
      node.setRuntimeModel(id, model);
}

class ThinkingChoice extends RuntimeChoice {
  const ThinkingChoice(this.level) : super(RuntimePicker.thinking);

  final String level;

  @override
  bool matches(RuntimeSummary? summary) => summary?.thinkingLevel == level;

  @override
  Future<void> apply(WorkNode node, String id) =>
      node.setRuntimeThinking(id, level);
}

Future<void> showRuntimePanel(
  BuildContext context, {
  required WorkNode node,
  required String sessionId,
  required Set<String> commands,
  required bool Function() canWrite,
  required bool Function() canChoose,
  required ValueChanged<RuntimeChoice> choose,
  required Map<RuntimePicker, RuntimeChoice> pendingChoices,
  VoidCallback? discardPending,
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
    canChoose: canChoose,
    choose: choose,
    pendingChoices: pendingChoices,
    discardPending: discardPending,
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
    required this.canChoose,
    required this.choose,
    required this.pendingChoices,
    this.discardPending,
    this.authorizationLost,
    this.changed,
    this.lastCompactionSummary,
    this.picker,
  });

  final WorkNode node;
  final String sessionId;
  final Set<String> commands;
  final bool Function() canWrite;
  final bool Function() canChoose;
  final ValueChanged<RuntimeChoice> choose;
  final Map<RuntimePicker, RuntimeChoice> pendingChoices;
  final VoidCallback? discardPending;
  final VoidCallback? authorizationLost;
  final VoidCallback? changed;
  final String? lastCompactionSummary;
  final RuntimePicker? picker;

  @override
  State<_RuntimePanel> createState() => _RuntimePanelState();
}

enum _RuntimeRead {
  configuration('会话配置', 'Session configuration'),
  summary('当前运行状态', 'Current runtime status'),
  models('模型', 'Models'),
  thinking('推理强度', 'Thinking level'),
  tools('工具', 'Tools');

  const _RuntimeRead(this.chinese, this.english);

  final String chinese;
  final String english;

  String labelFor(BuildContext context) => context.tr(chinese, english);
}

typedef _RuntimeMessage = (String, String);

const _compactionComplete = ('上下文压缩已完成。', 'Context compaction is complete.');
const _compactionUnconfirmed = (
  '压缩结果仍待确认，可返回会话查看进度。',
  'Compaction remains unconfirmed. Return to the session to check progress.',
);

class _RuntimePanelState extends State<_RuntimePanel> {
  final _instructions = TextEditingController();
  final _errors = <_RuntimeRead, NodeException>{};
  late RuntimePicker? _picker = widget.picker;
  RuntimeConfiguration? _config;
  RuntimeSummary? _summary;
  List<RuntimeModel>? _models;
  List<String>? _levels;
  RuntimeToolCatalog? _tools;
  Set<String>? _toolDraft;
  String? _compactSummary;
  _RuntimeMessage? _notice;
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
      !_errors.containsKey(_RuntimeRead.summary) &&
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

  Future<T?> _read<T>(_RuntimeRead label, Future<T> Function() action) async {
    try {
      return await action();
    } on NodeException catch (error) {
      if (mounted) {
        _errors[label] = error;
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
    final config = await _read(
      _RuntimeRead.configuration,
      () => _node.runtimeConfiguration(_id),
    );
    if (!mounted || _expired) {
      if (mounted) setState(() => _reading = false);
      return;
    }
    _config = config;
    final rpi = config?.protocol == 'rpi';
    await Future.wait<void>([
      () async {
        _summary = _supports('get_state')
            ? await _read(_RuntimeRead.summary, () => _node.runtimeSummary(_id))
            : null;
      }(),
      () async {
        _models =
            rpi &&
                _picker != RuntimePicker.thinking &&
                _supports(RuntimePicker.model.listCommand)
            ? await _read(_RuntimeRead.models, () => _node.runtimeModels(_id))
            : null;
      }(),
      () async {
        _levels =
            rpi &&
                _picker != RuntimePicker.model &&
                _supports(RuntimePicker.thinking.listCommand)
            ? await _read(
                _RuntimeRead.thinking,
                () => _node.runtimeThinkingLevels(_id),
              )
            : null;
      }(),
      () async {
        _tools = widget.picker == null && _supports('get_available_tools')
            ? await _read(_RuntimeRead.tools, () => _node.runtimeTools(_id))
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
      _notice = error.outcomeUnknown
          ? (
              '节点操作结果未知，正在重新读取当前状态。',
              'The node operation outcome is unknown. Refreshing the current status.',
            )
          : workNodeErrorTranslation(error);
      if (error.authorizationLost) _loseAuthorization();
      if (error.outcomeUnknown) widget.changed?.call();
    } finally {
      if (mounted) {
        await _refresh();
        if (mounted) {
          setState(() {
            _writing = false;
            if (acknowledged && confirmed?.call() == false) {
              _notice = (
                '节点已响应，当前配置值仍待确认。',
                'The node responded. The current setting still needs confirmation.',
              );
            }
          });
        }
      }
    }
  }

  bool _canChoose(RuntimePicker picker) =>
      !_reading &&
      !_writing &&
      !_expired &&
      _supports(picker.setCommand) &&
      widget.canChoose();

  bool _isCurrentModel(RuntimeModel model) {
    final pending = widget.pendingChoices[RuntimePicker.model];
    return pending is ModelChoice
        ? pending.model.provider == model.provider &&
              pending.model.id == model.id
        : ModelChoice(model).matches(_summary);
  }

  bool _isCurrentLevel(String level) {
    final pending = widget.pendingChoices[RuntimePicker.thinking];
    return pending is ThinkingChoice
        ? pending.level == level
        : ThinkingChoice(level).matches(_summary);
  }

  void _select(RuntimeChoice choice) {
    if (!_canChoose(choice.picker)) return;
    widget.choose(choice);
    if (ModalRoute.of(context)?.isCurrent == true) Navigator.of(context).pop();
  }

  Future<void> _chooseModel() async {
    final models = _models;
    if (models == null) return;
    final selected = await _pick<RuntimeModel>(
      RuntimePicker.model.titleFor,
      models,
      label: (_, item) => item.name,
      groupBy: (item) => item.provider,
      searchTerms: (item) => item.id,
      selected: _isCurrentModel,
    );
    if (mounted && selected != null) _select(ModelChoice(selected));
  }

  Future<void> _chooseLevel() async {
    final levels = _levels;
    if (levels == null) return;
    final selected = await _pick<String>(
      RuntimePicker.thinking.titleFor,
      levels,
      label: (context, level) => runtimeThinkingLabel(level, context: context),
      selected: _isCurrentLevel,
    );
    if (mounted && selected != null) _select(ThinkingChoice(selected));
  }

  Future<void> _chooseOption(RuntimeOption option) async {
    final selected = await _pick<RuntimeOptionChoice>(
      (_) => option.name,
      option.choices,
      label: (_, item) => item.label,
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
    String Function(BuildContext) title,
    List<T> options, {
    required String Function(BuildContext, T) label,
    required bool Function(T) selected,
    String? Function(T)? detail,
    String Function(T)? groupBy,
    String Function(T)? searchTerms,
  }) {
    return showDialog<T>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text(title(context)),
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
            child: Text(context.tr('关闭', 'Close')),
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
        'compacted' => _compactionComplete,
        'aborted' || 'cancelled' => ('压缩已中止。', 'Compaction was cancelled.'),
        'failed' ||
        'declined' => ('节点未能完成压缩。', 'The node could not complete compaction.'),
        _ when result.pending => (
          '节点已接受压缩请求，等待结算。',
          'The node accepted the compaction request. Waiting for it to finish.',
        ),
        _ when result.summary != null => (
          '节点已返回压缩摘要。',
          'The node returned a compaction summary.',
        ),
        _ => (
          '节点已响应，压缩结果仍待确认。',
          'The node responded. The compaction result still needs confirmation.',
        ),
      };
      if (result.pending && result.outcome == null) {
        if (afterSeq != null) {
          _watchCompaction(afterSeq);
        } else {
          _notice = (
            '节点已接受压缩请求，可返回会话查看进度。',
            'The node accepted compaction. Return to the session to check progress.',
          );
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
              _compactionComplete,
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
              _finishCompaction(_compactionUnconfirmed);
            }
          },
          onDone: () => _finishCompaction(_compactionUnconfirmed),
        );
    _settlementDeadline = Timer(const Duration(minutes: 2), () {
      _finishCompaction(_compactionUnconfirmed);
    });
  }

  void _stopWatching() {
    _settlementDeadline?.cancel();
    unawaited(_settlements?.cancel());
    _settlements = null;
  }

  void _finishCompaction(_RuntimeMessage notice, {String? summary}) {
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
    final enabled = _canChoose(picker);
    final alternate = picker == RuntimePicker.model
        ? RuntimePicker.thinking
        : RuntimePicker.model;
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
                  picker.titleFor(context),
                  style: Theme.of(context).textTheme.titleMedium,
                ),
              ),
              if (alternate.supportedBy(widget.commands))
                IconButton(
                  tooltip: alternate.titleFor(context),
                  icon: Icon(
                    alternate == RuntimePicker.model
                        ? Icons.memory
                        : Icons.psychology_outlined,
                  ),
                  onPressed: _reading || _writing || _expired
                      ? null
                      : () {
                          _picker = alternate;
                          unawaited(_refresh());
                        },
                ),
              IconButton(
                tooltip: context.tr('刷新', 'Refresh'),
                icon: const Icon(Icons.refresh),
                onPressed: _reading || _writing || _expired ? null : _refresh,
              ),
              IconButton(
                tooltip: context.tr('关闭', 'Close'),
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
            enabled &&
            _summary?.busy == true)
          ListTile(
            title: Text(
              context.tr(
                '所选配置将在会话空闲后应用。',
                'Your selection will apply when the session is idle.',
              ),
            ),
          ),
        if (widget.pendingChoices.isNotEmpty && widget.discardPending != null)
          TextButton(
            onPressed: () {
              widget.discardPending?.call();
              Navigator.of(context).pop();
            },
            child: Text(context.tr('取消待应用设置', 'Discard pending settings')),
          ),
        if (_notice case (final chinese, final english))
          ListTile(title: Text(context.tr(chinese, english))),
        Expanded(
          child: _errors.isNotEmpty
              ? ListView(
                  children: [
                    for (final entry in _errors.entries)
                      ListTile(
                        title: Text(entry.key.labelFor(context)),
                        subtitle: Text(_runtimeReadError(context, entry.value)),
                      ),
                  ],
                )
              : switch (picker) {
                  RuntimePicker.model when _models?.isNotEmpty == true =>
                    _RuntimeChoices<RuntimeModel>(
                      options: _models!,
                      label: (_, item) => item.name,
                      groupBy: (item) => item.provider,
                      searchTerms: (item) => item.id,
                      selected: _isCurrentModel,
                      choose: enabled
                          ? (model) => _select(ModelChoice(model))
                          : null,
                    ),
                  RuntimePicker.thinking when _levels?.isNotEmpty == true =>
                    _RuntimeChoices<String>(
                      options: _levels!,
                      label: (context, level) =>
                          runtimeThinkingLabel(level, context: context),
                      selected: _isCurrentLevel,
                      choose: enabled
                          ? (level) => _select(ThinkingChoice(level))
                          : null,
                    ),
                  _ =>
                    _reading
                        ? const SizedBox.shrink()
                        : Center(
                            child: Text(
                              context.tr(
                                '节点未提供可选项。',
                                'The node provided no options.',
                              ),
                            ),
                          ),
                },
        ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    if (_picker case final picker?) return _buildPicker(picker);
    final summary = _summary;
    final models = _models;
    final levels = _levels;
    final config = _config;
    final settings = <Widget>[
      if (summary?.modelLabel != null || models != null)
        ListTile(
          title: Text(context.tr('模型', 'Model')),
          subtitle: Text(
            summary?.modelLabel ??
                context.tr(
                  '节点未报告当前模型',
                  'The node did not report the current model',
                ),
          ),
          trailing:
              models?.isNotEmpty == true && _canChoose(RuntimePicker.model)
              ? const Icon(Icons.chevron_right)
              : null,
          onTap: models?.isNotEmpty == true && _canChoose(RuntimePicker.model)
              ? _chooseModel
              : null,
        ),
      if (summary?.thinkingLevel != null || levels != null)
        ListTile(
          title: Text(context.tr('推理强度', 'Thinking level')),
          subtitle: Text(
            summary?.thinkingLevel == null
                ? context.tr(
                    '节点未报告当前推理强度',
                    'The node did not report the current thinking level',
                  )
                : runtimeThinkingLabel(
                    summary!.thinkingLevel!,
                    context: context,
                  ),
          ),
          trailing:
              levels?.isNotEmpty == true && _canChoose(RuntimePicker.thinking)
              ? const Icon(Icons.chevron_right)
              : null,
          onTap:
              levels?.isNotEmpty == true && _canChoose(RuntimePicker.thinking)
              ? _chooseLevel
              : null,
        ),
      if (_tools case final tools?) _toolSettings(tools),
      if (config?.protocol == 'acp')
        for (final option in config!.options)
          ListTile(
            title: Text(option.name),
            subtitle: Text(_optionLabel(context, option)),
            trailing: _canEdit() ? const Icon(Icons.chevron_right) : null,
            onTap: _canEdit() ? () => _chooseOption(option) : null,
          ),
    ];
    return Scaffold(
      appBar: AppBar(
        title: Text(context.tr('会话运行配置', 'Session runtime settings')),
        actions: [
          IconButton(
            tooltip: context.tr('刷新', 'Refresh'),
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
                if (_expired)
                  ListTile(
                    title: Text(
                      context.tr('节点授权已结束。', 'Node authorization has ended.'),
                    ),
                  ),
                if (_notice case (final chinese, final english))
                  ListTile(title: Text(context.tr(chinese, english))),
                for (final entry in _errors.entries)
                  ListTile(
                    title: Text(entry.key.labelFor(context)),
                    subtitle: Text(_runtimeReadError(context, entry.value)),
                  ),
                ...settings,
                if (summary != null) _RuntimeUsage(summary: summary),
                if (_supports('compact')) ...[
                  const Divider(),
                  ListTile(title: Text(context.tr('压缩上下文', 'Compact context'))),
                  TextField(
                    controller: _instructions,
                    enabled: _canEdit(command: 'compact'),
                    minLines: 1,
                    maxLines: 3,
                    decoration: InputDecoration(
                      labelText: context.tr(
                        '压缩指示（可选）',
                        'Compaction instructions (optional)',
                      ),
                      border: const OutlineInputBorder(),
                    ),
                  ),
                  const SizedBox(height: 8),
                  Align(
                    alignment: AlignmentDirectional.centerEnd,
                    child: FilledButton(
                      onPressed: _canEdit(command: 'compact') ? _compact : null,
                      child: Text(context.tr('压缩上下文', 'Compact context')),
                    ),
                  ),
                ],
                if (_compactSummary case final value?)
                  _summaryCard(
                    context.tr('本次压缩摘要', 'Compaction summary'),
                    value,
                  ),
                if (_compactSummary == null)
                  if (widget.lastCompactionSummary case final stored?)
                    _summaryCard(
                      context.tr('最近压缩摘要', 'Last compaction summary'),
                      stored,
                    ),
                if (!_reading &&
                    !_expired &&
                    _errors.isEmpty &&
                    settings.isEmpty &&
                    summary == null &&
                    !_supports('compact') &&
                    !_supports('get_session_branch'))
                  ListTile(
                    title: Text(
                      context.tr(
                        '当前会话未提供运行配置。',
                        'This session has no runtime settings.',
                      ),
                    ),
                  ),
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
      title: Text(context.tr('工具', 'Tools')),
      subtitle: Text(
        active == null
            ? context.tr(
                '节点未报告启用的工具',
                'The node did not report which tools are enabled',
              )
            : context.tr('已启用 ${active.length} 项', '${active.length} enabled'),
      ),
      children: [
        if (tools.tools.isEmpty)
          ListTile(title: Text(context.tr('没有可选工具', 'No available tools'))),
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
                child: Text(context.tr('应用工具配置', 'Apply tool settings')),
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
  final String Function(BuildContext, T) label;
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
          '${widget.label(context, item)} ${group ?? ''} '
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
              decoration: InputDecoration(
                prefixIcon: const Icon(Icons.search),
                hintText: context.tr(
                  '搜索名称、提供商或模型 ID',
                  'Search name, provider, or model ID',
                ),
              ),
              onChanged: (value) =>
                  setState(() => _query = value.trim().toLowerCase()),
            ),
          ),
        Expanded(
          child: rows.isEmpty
              ? Center(
                  child: Text(context.tr('没有匹配的选项', 'No matching options')),
                )
              : ListView.builder(
                  itemCount: rows.length,
                  itemBuilder: (context, index) {
                    final (heading, item) = rows[index];
                    final subtitle = widget.detail?.call(item);
                    final current = widget.selected(item);
                    final tile = ListTile(
                      title: Text(widget.label(context, item)),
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

String _optionLabel(BuildContext context, RuntimeOption option) {
  for (final choice in option.choices) {
    if (choice.value == option.currentValue) return choice.label;
  }
  return option.currentValue ??
      context.tr('节点未报告当前选项', 'The node did not report the current option');
}

String runtimeThinkingLabel(String level, {BuildContext? context}) {
  final (chinese, english) = switch (level) {
    'off' => ('关闭', 'Off'),
    'minimal' => ('极低', 'Minimal'),
    'low' => ('低', 'Low'),
    'medium' => ('中', 'Medium'),
    'high' => ('高', 'High'),
    'xhigh' => ('极高', 'Extra high'),
    'max' => ('最高', 'Maximum'),
    _ => (level, level),
  };
  return context?.tr(chinese, english) ?? chinese;
}

String _runtimeReadError(BuildContext context, NodeException error) {
  if (error.authorizationLost) {
    return context.tr('节点授权已结束。', 'Node authorization has ended.');
  }
  return workNodeErrorLabel(context, error);
}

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
        context.tr('输入（含缓存）', 'Input (including cache)'): usage.input
      else
        context.tr('输入（节点计数）', 'Input (node count)'): usage.nativeInput,
      context.tr('输出', 'Output'): usage.output,
      context.tr('缓存读取', 'Cache read'): usage.read,
      context.tr('缓存写入', 'Cache write'): usage.written,
      context.tr('总计', 'Total'): usage.total,
    };
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              context.tr('会话上下文', 'Session context'),
              style: Theme.of(context).textTheme.titleMedium,
            ),
            if (tokens != null || window != null)
              Text(
                context.tr(
                  '${formatRuntimeNumber(tokens)} / ${formatRuntimeNumber(window)} Token',
                  '${formatRuntimeNumber(tokens)} / ${formatRuntimeNumber(window)} tokens',
                ),
              ),
            if (percent != null) ...[
              const SizedBox(height: 8),
              LinearProgressIndicator(
                value: percent / 100,
                semanticsLabel: context.tr('已使用上下文', 'Context used'),
              ),
              Text('${formatRuntimeNumber(percent)}%'),
            ],
            if (threshold != null)
              Text(
                context.tr(
                  '压缩阈值：${formatRuntimeNumber(threshold)} Token',
                  'Compaction threshold: ${formatRuntimeNumber(threshold)} tokens',
                ),
              ),
            if (fields.values.any((value) => value != null) ||
                cachePercent != null) ...[
              const SizedBox(height: 8),
              Text(
                context.tr('会话累计 Token', 'Session token totals'),
                style: Theme.of(context).textTheme.titleSmall,
              ),
              for (final entry in fields.entries)
                if (entry.value != null)
                  Text(
                    context.tr(
                      '${entry.key}：${formatRuntimeNumber(entry.value)}',
                      '${entry.key}: ${formatRuntimeNumber(entry.value)}',
                    ),
                  ),
              if (cachePercent != null)
                Text(
                  context.tr(
                    '缓存命中率：${formatRuntimeNumber(cachePercent)}%',
                    'Cache hit rate: ${formatRuntimeNumber(cachePercent)}%',
                  ),
                ),
            ],
            if (tokens == null &&
                window == null &&
                percent == null &&
                threshold == null &&
                fields.values.every((value) => value == null) &&
                cachePercent == null)
              Text(
                context.tr(
                  '节点未报告上下文或 Token 用量。',
                  'The node did not report context or token usage.',
                ),
              ),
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
