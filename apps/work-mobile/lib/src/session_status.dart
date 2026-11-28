import 'node/work_node.dart';

String catalogSessionStatus(SessionSummary session) =>
    switch (session.activity) {
      'awaitingApproval' => 'awaiting_input',
      'running' when activeSessionStatusLabel(session.status) == null =>
        'running',
      _ => session.status,
    };

enum SessionIssue {
  interrupted('已中断'),
  needsResume('待恢复');

  const SessionIssue(this.label);

  final String label;
}

SessionIssue? sessionIssue(SessionSummary session, {String? liveStatus}) {
  if (activeSessionStatusLabel(liveStatus ?? catalogSessionStatus(session)) !=
      null) {
    return null;
  }
  final settlement = session.latestSettlement;
  if (session.pendingResume || settlement?['pendingResume'] == true) {
    return SessionIssue.needsResume;
  }
  if (const {'failed', 'error', 'interrupted'}.contains(session.status)) {
    return SessionIssue.interrupted;
  }
  return switch (settlement?['outcome']) {
    'aborted' || 'declined' || 'cancelled' => null,
    'failed' || 'error' || 'interrupted' => SessionIssue.interrupted,
    _ when session.error?.trim().isNotEmpty == true => SessionIssue.interrupted,
    _ => null,
  };
}

int catalogSessionPriority(SessionSummary session) =>
    switch (catalogSessionStatus(session)) {
      'awaiting_input' || 'waiting_for_input' => 0,
      final status when activeSessionStatusLabel(status) != null => 1,
      _ => 2,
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
