import 'dart:async';
import 'dart:io';

// The Markdown renderer reads the framework Material theme.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';

import 'src/android_updates.dart';
import 'src/connect.dart';
import 'src/node/work_node.dart';
import 'src/work_theme.dart';
import 'src/workspace.dart';

void main() => runApp(const WorkMobileApp());

class WorkMobileApp extends StatelessWidget {
  const WorkMobileApp({super.key, this.home = const WorkHome()});

  final Widget home;

  @override
  Widget build(BuildContext context) => MaterialApp(
    title: 'RPI Work',
    debugShowCheckedModeBanner: false,
    locale: const Locale('zh', 'CN'),
    supportedLocales: const [Locale('zh', 'CN')],
    // Keep localized strings in the framework Material widget tree.
    // ignore: deprecated_member_use
    localizationsDelegates: GlobalMaterialLocalizations.delegates,
    theme: workTheme(Brightness.light),
    darkTheme: workTheme(Brightness.dark),
    home: home,
  );
}

class WorkHome extends StatefulWidget {
  const WorkHome({super.key});

  @override
  State<WorkHome> createState() => _WorkHomeState();
}

class _WorkHomeState extends State<WorkHome> {
  WorkNode? _node;
  String? _notice;
  AndroidUpdates? _updates;

  @override
  void initState() {
    super.initState();
    if (Platform.isAndroid) {
      _updates = AndroidUpdates(onAutomaticallyPrepared: _notifyUpdate)
        ..start();
    }
  }

  void _notifyUpdate() {
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: const Text('应用更新已下载并校验。'),
        action: SnackBarAction(label: '查看', onPressed: _showUpdates),
      ),
    );
  }

  void _showUpdates() => unawaited(_updates?.showPanel(context));

  Future<void> _connect(PairingCode code, bool Function() isCurrent) async {
    final node = await WorkNode.connect(code, isCurrent: isCurrent);
    _acceptNode(node, isCurrent);
  }

  Future<void> _login(
    String address,
    String username,
    String password,
    bool Function() isCurrent,
  ) async {
    final node = await WorkNode.login(
      address,
      username,
      password,
      isCurrent: isCurrent,
    );
    _acceptNode(node, isCurrent);
  }

  void _acceptNode(WorkNode node, bool Function() isCurrent) {
    if (!mounted || !isCurrent()) {
      unawaited(node.logout().catchError((Object _) {}));
      return;
    }
    setState(() {
      _node = node;
      _notice = null;
    });
  }

  void _disconnect(WorkNode node, {bool expired = false}) {
    if (!mounted || !identical(_node, node)) return;
    if (expired) {
      node.close();
    } else {
      unawaited(node.logout().catchError((Object _) {}));
    }
    setState(() {
      _node = null;
      _notice = expired ? '节点授权已结束，请重新连接。' : null;
    });
  }

  @override
  void dispose() {
    _updates?.dispose();
    _node?.close();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final node = _node;
    final showUpdates = _updates == null ? null : _showUpdates;
    if (node == null) {
      return ConnectScreen(
        connect: _connect,
        login: _login,
        notice: _notice,
        showUpdates: showUpdates,
      );
    }
    return WorkspaceScreen(
      key: ObjectKey(node),
      node: node,
      showUpdates: showUpdates,
      disconnect: () => _disconnect(node),
      authorizationLost: () => _disconnect(node, expired: true),
    );
  }
}
