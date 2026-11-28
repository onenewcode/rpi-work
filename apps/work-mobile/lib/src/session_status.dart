import 'node/work_node.dart';

String catalogSessionStatus(SessionSummary session) =>
    switch (session.activity) {
      'awaitingApproval' => 'awaiting_input',
      'running' when activeSessionStatusLabel(session.status) == null =>
        'running',
      _ => session.status,
    };

String? sessionStatusLabel(String? status) =>
    activeSessionStatusLabel(status) ??
    switch (status) {
      'offline' => '离线',
      'closed' => '已关闭',
      _ => null,
    };

String? activeSessionStatusLabel(String? status) => switch (status) {
  'running' => '运行中',
  'starting' => '启动中',
  'awaiting_input' || 'waiting_for_input' => '等待回答',
  'cancelling' || 'stopping' => '正在停止',
  _ => null,
};
