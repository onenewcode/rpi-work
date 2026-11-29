import 'package:flutter/widgets.dart';

import 'node/work_node.dart';
import 'work_language.dart';

String catalogSessionStatus(SessionSummary session) =>
    switch (session.activity) {
      'awaitingApproval' => 'awaiting_input',
      'running' when activeSessionStatusLabel(session.status) == null =>
        'running',
      _ => session.status,
    };

enum SessionIssue {
  interrupted('已中断', 'Interrupted'),
  needsResume('待恢复', 'Needs resume');

  const SessionIssue(this.label, this._englishLabel);

  final String label;
  final String _englishLabel;

  String localizedLabel({BuildContext? context}) =>
      context?.tr(label, _englishLabel) ?? label;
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

String? sessionIssueLabel(
  SessionSummary session, {
  String? liveStatus,
  BuildContext? context,
}) => sessionIssue(
  session,
  liveStatus: liveStatus,
)?.localizedLabel(context: context);

String? sessionStatusLabel(String? status, {BuildContext? context}) =>
    activeSessionStatusLabel(status, context: context) ??
    switch (status) {
      'offline' => context?.tr('离线', 'Offline') ?? '离线',
      'closed' => context?.tr('已关闭', 'Closed') ?? '已关闭',
      _ => null,
    };

String? activeSessionStatusLabel(String? status, {BuildContext? context}) {
  final labels = switch (status) {
    'running' => ('运行中', 'Running'),
    'starting' => ('启动中', 'Starting'),
    'awaiting_input' || 'waiting_for_input' => ('等待回答', 'Awaiting input'),
    'cancelling' || 'stopping' => ('正在停止', 'Stopping'),
    _ => null,
  };
  if (labels == null) return null;
  final (chinese, english) = labels;
  return context?.tr(chinese, english) ?? chinese;
}
