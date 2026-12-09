// Match the framework Material widgets used by the app.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import '../node/work_node.dart';
import '../work_language.dart';
import 'tool_icons.dart';
import 'transcript.dart';

extension CompactToolTime on Duration {
  String get compactToolTime => inSeconds < 60
      ? '${(inMilliseconds / 1000).toStringAsFixed(1)}s'
      : '$inMinutes:${(inSeconds % 60).toString().padLeft(2, '0')}';
}

enum ExecutionDurationSource { recorded, localObservation }

class ExecutionDuration {
  const ExecutionDuration(this.elapsed, this.source);

  final Duration elapsed;
  final ExecutionDurationSource source;

  String get timeLabel => timeLabelFor();

  String timeLabelFor({BuildContext? context}) {
    final milliseconds = elapsed.inMilliseconds;
    final seconds = elapsed.inSeconds;
    final decimalSeconds = (milliseconds / 1000).toStringAsFixed(1);
    final (chinese, english) = switch (seconds) {
      0 => ('$milliseconds 毫秒', '$milliseconds ms'),
      < 60 => ('$decimalSeconds 秒', '$decimalSeconds s'),
      _ => (
        '${seconds ~/ 60} 分 ${seconds % 60} 秒',
        '${seconds ~/ 60} min ${seconds % 60} s',
      ),
    };
    return context?.tr(chinese, english) ?? chinese;
  }

  String get label => labelFor();

  String labelFor({BuildContext? context}) {
    final time = timeLabelFor(context: context);
    final (chinese, english) = switch (source) {
      ExecutionDurationSource.recorded => ('$time（已记录）', '$time (recorded)'),
      ExecutionDurationSource.localObservation => (
        '$time（本机观测）',
        '$time (observed locally)',
      ),
    };
    return context?.tr(chinese, english) ?? chinese;
  }
}

/// One conversation's bounded, read-only projection. The conversation owns the
/// snapshot, cursor and subscription. Keep this instance for the panel's lifetime.
class ExecutionTrace extends ChangeNotifier {
  ExecutionTrace({Duration Function()? monotonicNow})
    : _monotonicNow = monotonicNow ?? _stopwatch();

  static const maxRuns = 20;
  static const maxTools = 120;

  final Duration Function() _monotonicNow;
  final _runs = <_Run>[];
  final _tools = <String, _Tool>{};
  int _cursor = 0;
  bool _partial = false;
  bool _clipped = false;
  _Run? _activeRun;

  ExecutionDuration? get latestRunDuration => _runs.lastOrNull?.duration;

  ExecutionDuration? toolDuration(String? toolCallId) =>
      _tools[toolCallId]?.duration;
  String? toolDurationLabel(String? toolCallId, {BuildContext? context}) =>
      toolDuration(toolCallId)?.labelFor(context: context);

  /// Rebinds to the snapshot. Replay supplies status and recorded metadata only.
  /// Optionally supply displayed tool rows for legacy history with sparse events.
  void replace(SessionSnapshot snapshot, {Iterable<ChatMessage>? messages}) {
    _runs.clear();
    _tools.clear();
    _activeRun = null;
    _partial = snapshot.hasMore;
    _clipped = false;
    for (final message in snapshot.messages) {
      _toolResult(message);
    }
    if (messages != null) {
      for (final message in messages) {
        if (!message.isTool || _identity(message.id) == null) continue;
        final tool = _tools.putIfAbsent(
          message.id!,
          () => _Tool(_name(message.toolName)),
        );
        tool.icon = message.toolIcon;
        tool.status ??= message.toolStatus;
        _boundTools();
      }
    }
    var replayCursor = -1;
    for (final event in snapshot.events) {
      final seq = event.seq;
      if (seq != null) {
        if (seq <= replayCursor || seq > snapshot.lastSeq) continue;
        replayCursor = seq;
      }
      _project(event, null);
    }
    _cursor = snapshot.lastSeq;
    if (const {
      'running',
      'awaiting_input',
      'waiting_for_input',
      'cancelling',
      'stopping',
    }.contains(snapshot.status)) {
      if (_activeRun == null) _addRun(_Run(partial: true));
    } else {
      _interruptOpen();
      final settlement = snapshot.latestSettlement;
      if (_runs.isEmpty && settlement != null) {
        _addRun(_Run(outcome: _outcome(settlement), partial: true));
        _activeRun = null;
      }
    }
    notifyListeners();
  }

  /// Call for all accepted stream events, including non-trace events. Set [live]
  /// only for events received after the subscription has caught up with replay.
  void observe(WireEvent event, {bool live = false}) {
    if (const {
      'resync_required',
      'host_closed',
      'connection_reconnecting',
      'connection_online',
    }.contains(event.type)) {
      interrupt();
      return;
    }
    final seq = event.seq;
    var changed = false;
    if (seq != null) {
      if (seq <= _cursor) return;
      if (seq != _cursor + 1) {
        _interruptOpen();
        _partial = true;
        changed = true;
        live = false;
      }
      _cursor = seq;
    }
    if (_project(event, live && seq != null ? _monotonicNow() : null) ||
        changed) {
      notifyListeners();
    }
  }

  /// Ends open local measurements when the conversation loses its subscription.
  void interrupt() {
    if (_interruptOpen()) notifyListeners();
  }

  bool _interruptOpen() {
    final active = _activeRun;
    if (active != null) active.partial = true;
    _activeRun = null;
    return _finishOpenTools() || active != null;
  }

  bool _finishOpenTools() {
    var changed = false;
    for (final tool in _tools.values) {
      tool.startedAt = null;
      if (tool.status == 'Running') {
        tool.status = 'Partial';
        changed = true;
      }
    }
    return changed;
  }

  bool _project(WireEvent event, Duration? now) {
    final data = event.data;
    switch (event.type) {
      case 'operation_accepted':
        // Acceptance can also bound a run which has no agent_start in replay.
        _interruptOpen();
        _addRun(_Run());
        return true;
      case 'agent_start':
        final active = _activeRun;
        if (active != null && active.started && !active.matches(data)) {
          _interruptOpen();
        }
        final run = _activeRun ?? _addRun(_Run());
        if (!run.started) {
          run.started = true;
          run.startedAt = now;
          run.executionId = _identity(data['executionId']);
          run.requestId = _identity(data['requestId']);
          run.runId = _identity(data['runId']);
          run.lane = _identity(data['lane']);
        }
        return true;
      case 'agent_settled':
        final active = _activeRun;
        if (active != null && !active.matches(data)) _interruptOpen();
        final run = _activeRun ?? _addRun(_Run(partial: true));
        run.outcome = _outcome(data);
        run.duration = _observed(run.startedAt, now);
        run.partial |= !run.started;
        run.startedAt = null;
        _activeRun = null;
        _finishOpenTools();
        return true;
      case 'tool_execution_start':
      case 'tool_execution_update':
      case 'tool_execution_end':
        return _toolEvent(event.type, data, now);
      case 'message_end':
        final message = data['message'];
        return message is Json && _toolResult(message);
      default:
        return false;
    }
  }

  _Run _addRun(_Run run) {
    _runs.add(run);
    if (_runs.length > maxRuns) {
      _runs.removeAt(0);
      _clipped = true;
    }
    return _activeRun = run;
  }

  bool _toolEvent(String type, Json data, Duration? now) {
    final id = _identity(data['toolCallId']);
    if (id == null) return false;
    final tool = _getTool(id, data);
    if (type == 'tool_execution_end') {
      tool.duration =
          _recordedToolDuration(data) ??
          tool.duration ??
          _observed(tool.startedAt, now);
      tool.startedAt = null;
      tool.status =
          _failed(data) || (data['isError'] != false && tool.status == 'Failed')
          ? 'Failed'
          : 'Completed';
    } else if (tool.status != 'Completed' && tool.status != 'Failed') {
      if (type == 'tool_execution_start' && !tool.started) {
        tool.started = true;
        tool.startedAt = now;
      }
      tool.status = 'Running';
    }
    return true;
  }

  bool _toolResult(Json message) {
    if (!const {
      'toolResult',
      'tool_result',
      'tool',
    }.contains(message['role'])) {
      return false;
    }
    final id = _identity(message['toolCallId']);
    if (id == null) return false;
    final tool = _getTool(id, message);
    tool.duration = _recordedToolDuration(message) ?? tool.duration;
    // Only the explicit lifecycle end can complete a local measurement.
    tool.status = _failed(message) || tool.status == 'Failed'
        ? 'Failed'
        : 'Completed';
    return true;
  }

  _Tool _getTool(String id, Json data) {
    final name = _name(data['toolName']) ?? _name(data['name']);
    final tool = _tools.remove(id) ?? _Tool(null);
    final arguments = data['arguments'] ?? data['args'];
    if ((name != null && name != tool.name) || arguments != null) {
      tool.name = name ?? tool.name;
      tool.icon = toolKindIcon(tool.name, arguments);
    }
    _tools[id] = tool;
    _boundTools();
    return tool;
  }

  void _boundTools() {
    if (_tools.length <= maxTools) return;
    _tools.remove(_tools.keys.first);
    _clipped = true;
  }
}

class _Run {
  _Run({this.outcome, this.partial = false});

  _RunOutcome? outcome;
  bool partial;
  bool started = false;
  String? executionId;
  String? requestId;
  String? runId;
  String? lane;
  Duration? startedAt;
  ExecutionDuration? duration;

  bool matches(Json end) =>
      _compatible(executionId, end['executionId']) &&
      _compatible(requestId, end['requestId']) &&
      _compatible(runId, end['runId']) &&
      _compatible(lane, end['lane']);
}

class _Tool {
  _Tool(this.name) : icon = toolKindIcon(name, null);

  String? name;
  IconData icon;
  String? status;
  bool started = false;
  Duration? startedAt;
  ExecutionDuration? duration;
}

Duration Function() _stopwatch() {
  final stopwatch = Stopwatch()..start();
  return () => stopwatch.elapsed;
}

String? _identity(Object? value) =>
    value is String && value.isNotEmpty && value.length <= 512 ? value : null;

String? _name(Object? value) => value is String && value.isNotEmpty
    ? String.fromCharCodes(value.runes.take(120))
    : null;

bool _compatible(String? first, Object? value) =>
    first == null || value == null || first == value;

bool _failed(Json data) =>
    data['isError'] == true ||
    (data['error'] is String && (data['error'] as String).isNotEmpty);

enum _RunOutcome {
  completed('已完成', 'Completed'),
  failed('失败', 'Failed'),
  cancelled('已取消', 'Cancelled'),
  declined('已拒绝', 'Declined'),
  interrupted('已中断', 'Interrupted'),
  ended('已结束', 'Ended');

  const _RunOutcome(this.chinese, this.english);

  final String chinese;
  final String english;

  String labelFor(BuildContext context) => context.tr(chinese, english);
}

_RunOutcome _outcome(Json data) => switch (data['outcome']) {
  'completed' => _RunOutcome.completed,
  'failed' || 'error' => _RunOutcome.failed,
  'aborted' || 'cancelled' => _RunOutcome.cancelled,
  'declined' => _RunOutcome.declined,
  'interrupted' => _RunOutcome.interrupted,
  _ => _RunOutcome.ended,
};

ExecutionDuration? _recordedToolDuration(Json record) {
  // The web host's explicit timing envelope may survive message/event transport.
  final timing = record['webTiming'];
  if (timing is! Json || timing['running'] != false) return null;
  final milliseconds = timing['elapsedMs'];
  if (milliseconds is! int ||
      milliseconds < 0 ||
      milliseconds > 9007199254740) {
    return null;
  }
  return ExecutionDuration(
    Duration(milliseconds: milliseconds),
    ExecutionDurationSource.recorded,
  );
}

ExecutionDuration? _observed(Duration? start, Duration? end) =>
    start == null || end == null || end < start
    ? null
    : ExecutionDuration(end - start, ExecutionDurationSource.localObservation);

Future<void> showExecutionTrace(BuildContext context, ExecutionTrace trace) =>
    Navigator.of(context).push<void>(
      MaterialPageRoute<void>(
        fullscreenDialog: true,
        builder: (context) => Scaffold(
          appBar: AppBar(title: Text(context.tr('执行轨迹', 'Execution trace'))),
          body: SafeArea(
            child: ListenableBuilder(
              listenable: trace,
              builder: (context, _) => ListView(
                padding: const EdgeInsets.fromLTRB(16, 8, 16, 24),
                children: [
                  if (trace._clipped || trace._partial)
                    Text(
                      context.tr(
                        '仅显示可用的近期记录，部分历史可能缺失。',
                        'Only recent available records are shown. Some history may be missing.',
                      ),
                    ),
                  if (trace._runs.isEmpty && trace._tools.isEmpty)
                    Padding(
                      padding: const EdgeInsets.symmetric(vertical: 24),
                      child: Text(
                        context.tr('暂无运行或工具记录。', 'No runs or tool calls yet.'),
                      ),
                    ),
                  if (trace._runs.isNotEmpty) ...[
                    _SectionTitle(context.tr('运行', 'Runs')),
                    for (final run in trace._runs.reversed)
                      _TraceRow(
                        title:
                            run.outcome?.labelFor(context) ??
                            (run.partial
                                ? context.tr('状态不完整', 'Status incomplete')
                                : context.tr('运行中', 'Running')),
                        status: run.outcome != null && run.partial
                            ? context.tr('记录不完整', 'Incomplete record')
                            : null,
                        duration: run.duration,
                      ),
                  ],
                  if (trace._tools.isNotEmpty) ...[
                    _SectionTitle(context.tr('工具调用', 'Tool calls')),
                    for (final tool in trace._tools.values.toList().reversed)
                      _TraceRow(
                        title: tool.name ?? context.tr('工具', 'Tool'),
                        leading: ToolStatusIcon(
                          kind: tool.icon,
                          status: tool.status,
                        ),
                        status: switch (tool.status) {
                          'Completed' => context.tr('已完成', 'Completed'),
                          'Failed' => context.tr('失败', 'Failed'),
                          'Running' => context.tr('运行中', 'Running'),
                          _ => context.tr('状态不完整', 'Status incomplete'),
                        },
                        duration: tool.duration,
                      ),
                  ],
                ],
              ),
            ),
          ),
        ),
      ),
    );

class _SectionTitle extends StatelessWidget {
  const _SectionTitle(this.title);

  final String title;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.only(top: 16, bottom: 4),
    child: Text(title, style: Theme.of(context).textTheme.titleSmall),
  );
}

class _TraceRow extends StatelessWidget {
  const _TraceRow({
    required this.title,
    this.status,
    required this.duration,
    this.leading,
  });

  final String title;
  final Widget? leading;
  final String? status;
  final ExecutionDuration? duration;

  @override
  Widget build(BuildContext context) => ListTile(
    contentPadding: EdgeInsets.zero,
    dense: true,
    leading: leading,
    title: Text(title),
    subtitle: Text(
      [
        ?status,
        duration?.labelFor(context: context) ??
            context.tr('耗时不可用', 'Duration unavailable'),
      ].join(' · '),
    ),
  );
}
