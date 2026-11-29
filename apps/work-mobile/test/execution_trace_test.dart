// Match the framework Material widgets used by the app.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/execution_trace.dart';
import 'package:work_mobile/src/node/work_node.dart';

WireEvent event(int seq, String type, [Json data = const {}]) =>
    WireEvent(seq: seq, type: type, data: data);

SessionSnapshot snapshot({
  List<WireEvent> events = const [],
  List<Json> messages = const [],
  String status = 'idle',
}) => SessionSnapshot(
  sessionId: 'session',
  status: status,
  lastSeq: events.lastOrNull?.seq ?? 0,
  events: events,
  messages: messages,
  pendingDialogs: const [],
  hasMore: false,
);

void main() {
  test('replay uses explicit finished timing and ignores unrelated fields', () {
    final trace = ExecutionTrace()
      ..replace(
        snapshot(
          messages: [
            {
              'role': 'toolResult',
              'toolCallId': 'recorded-message',
              'webTiming': {'running': false, 'elapsedMs': 12},
            },
          ],
          events: [
            event(1, 'agent_start', {'timestamp': 100}),
            event(2, 'tool_execution_start', {
              'toolCallId': 'nested',
              'timestamp': 100,
            }),
            event(3, 'tool_execution_end', {
              'toolCallId': 'nested',
              'timestamp': 300,
              'durationMs': 200,
              'result': {
                'webTiming': {'running': false, 'elapsedMs': 200},
              },
            }),
            event(4, 'tool_execution_end', {
              'toolCallId': 'recorded-event',
              'webTiming': {'running': false, 'elapsedMs': 0},
            }),
            event(5, 'tool_execution_end', {
              'toolCallId': 'unfinished-timing',
              'webTiming': {'running': true, 'elapsedMs': 9},
            }),
            event(6, 'agent_settled', {
              'timestamp': 500,
              'outcome': 'completed',
            }),
          ],
        ),
      );
    addTearDown(trace.dispose);

    expect(trace.latestRunDuration, isNull);
    expect(trace.toolDuration('nested'), isNull);
    expect(trace.toolDuration('unfinished-timing'), isNull);
    expect(trace.toolDuration('recorded-message')?.elapsed.inMilliseconds, 12);
    expect(
      trace.toolDuration('recorded-event')?.source,
      ExecutionDurationSource.recorded,
    );
    expect(trace.toolDuration('recorded-event')?.elapsed, Duration.zero);
  });

  test(
    'pairs live run and tool boundaries and prefers recorded tool timing',
    () {
      var now = Duration.zero;
      final trace = ExecutionTrace(monotonicNow: () => now)
        ..replace(snapshot());
      addTearDown(trace.dispose);

      trace.observe(event(1, 'agent_start'), live: true);
      now += const Duration(milliseconds: 30);
      trace.observe(
        event(2, 'tool_execution_start', {'toolCallId': 'a'}),
        live: true,
      );
      trace.observe(
        event(3, 'tool_execution_start', {'toolCallId': 'b'}),
        live: true,
      );
      now += const Duration(milliseconds: 20);
      trace.observe(
        event(4, 'tool_execution_end', {'toolCallId': 'a'}),
        live: true,
      );
      trace.observe(
        event(5, 'tool_execution_end', {
          'toolCallId': 'b',
          'webTiming': {'running': false, 'elapsedMs': 4},
        }),
        live: true,
      );
      trace.observe(event(6, 'agent_end'), live: true);
      expect(trace.latestRunDuration, isNull);

      now += const Duration(milliseconds: 10);
      trace.observe(
        event(7, 'agent_settled', {'outcome': 'completed'}),
        live: true,
      );
      expect(trace.latestRunDuration?.elapsed.inMilliseconds, 60);
      expect(
        trace.latestRunDuration?.source,
        ExecutionDurationSource.localObservation,
      );
      expect(trace.toolDuration('a')?.elapsed.inMilliseconds, 20);
      expect(
        trace.toolDuration('a')?.source,
        ExecutionDurationSource.localObservation,
      );
      expect(trace.toolDuration('b')?.elapsed.inMilliseconds, 4);
      expect(trace.toolDuration('b')?.source, ExecutionDurationSource.recorded);
    },
  );

  test(
    'gaps, interrupts, replay and conflicting identities prevent pairing',
    () {
      final trace = ExecutionTrace()..replace(snapshot());
      addTearDown(trace.dispose);

      trace.observe(event(1, 'agent_start'));
      trace.observe(event(2, 'agent_settled'), live: true);
      expect(trace.latestRunDuration, isNull);

      trace.observe(event(3, 'agent_start', {'executionId': 'a'}), live: true);
      trace.observe(
        event(4, 'agent_settled', {'executionId': 'b'}),
        live: true,
      );
      expect(trace.latestRunDuration, isNull);

      trace.observe(event(5, 'agent_start'), live: true);
      trace.observe(event(7, 'agent_settled'), live: true);
      expect(trace.latestRunDuration, isNull);

      trace.observe(
        event(8, 'tool_execution_start', {'toolCallId': 'a'}),
        live: true,
      );
      trace.interrupt();
      trace.observe(
        event(9, 'tool_execution_end', {'toolCallId': 'a'}),
        live: true,
      );
      expect(trace.toolDuration('a'), isNull);
    },
  );

  test(
    'caps retained tool lookups and clears them on snapshot replacement',
    () {
      final trace = ExecutionTrace()..replace(snapshot());
      addTearDown(trace.dispose);

      for (var i = 1; i <= ExecutionTrace.maxTools + 1; i++) {
        trace.observe(
          event(i, 'tool_execution_end', {
            'toolCallId': '$i',
            'webTiming': {'running': false, 'elapsedMs': i},
          }),
        );
      }
      expect(trace.toolDuration('1'), isNull);
      final newest = '${ExecutionTrace.maxTools + 1}';
      expect(trace.toolDuration(newest), isNotNull);
      trace.replace(snapshot());
      expect(trace.toolDuration(newest), isNull);
    },
  );

  testWidgets('open trace panel refreshes from observed events', (
    tester,
  ) async {
    var now = Duration.zero;
    final trace = ExecutionTrace(monotonicNow: () => now)..replace(snapshot());
    addTearDown(trace.dispose);
    await tester.pumpWidget(
      MaterialApp(
        home: Builder(
          builder: (context) => Scaffold(
            body: TextButton(
              onPressed: () => showExecutionTrace(context, trace),
              child: const Text('Open'),
            ),
          ),
        ),
      ),
    );
    await tester.tap(find.text('Open'));
    await tester.pumpAndSettle();
    expect(find.text('暂无运行或工具记录。'), findsOneWidget);

    trace.observe(event(1, 'agent_start'), live: true);
    await tester.pump();
    expect(find.text('运行中'), findsOneWidget);
    expect(find.text('耗时不可用'), findsOneWidget);

    now = const Duration(milliseconds: 40);
    trace.observe(
      event(2, 'agent_settled', {'outcome': 'completed'}),
      live: true,
    );
    await tester.pump();
    expect(find.text('已完成'), findsOneWidget);
    expect(find.text('40 毫秒（本机观测）'), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
  });
}
