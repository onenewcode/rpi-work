import 'dart:async';
import 'dart:io';

// The Markdown renderer reads the framework Material theme.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter/services.dart';

import 'src/android_updates.dart';
import 'src/connect.dart';
import 'src/node/nearby_nodes.dart';
import 'src/node/work_node.dart';
import 'src/node_login.dart';
import 'src/work_controls.dart';
import 'src/work_language.dart';
import 'src/work_theme.dart';
import 'src/workspace.dart';

void main() => runApp(const WorkMobileApp());

class WorkMobileApp extends StatefulWidget {
  const WorkMobileApp({super.key, this.home = const WorkHome()});

  final Widget home;

  @override
  State<WorkMobileApp> createState() => _WorkMobileAppState();
}

class _WorkMobileAppState extends State<WorkMobileApp> {
  WorkLanguage _language = WorkLanguage.chinese;
  bool _saving = false;
  bool _selectedLanguage = false;

  @override
  void initState() {
    super.initState();
    unawaited(_loadLanguage());
  }

  Future<void> _loadLanguage() async {
    final saved = await WorkLanguage.load();
    if (mounted && !_selectedLanguage && saved != null && saved != _language) {
      setState(() => _language = saved);
    }
  }

  Future<bool> _selectLanguage(WorkLanguage language) async {
    if (_saving) return false;
    _selectedLanguage = true;
    if (language == _language) return true;
    _saving = true;
    try {
      await language.save();
    } on MissingPluginException {
      // Allow switching in standalone Flutter hosts without native storage.
    } on PlatformException {
      return false;
    } finally {
      _saving = false;
    }
    if (!mounted) return false;
    setState(() => _language = language);
    return true;
  }

  @override
  Widget build(BuildContext context) => WorkLanguageScope(
    language: _language,
    select: _selectLanguage,
    child: MaterialApp(
      title: 'WorkrPi',
      debugShowCheckedModeBanner: false,
      locale: _language.locale,
      supportedLocales: WorkLanguage.values.map((language) => language.locale),
      // Match the Material widgets used by the application.
      // ignore: deprecated_member_use
      localizationsDelegates: GlobalMaterialLocalizations.delegates,
      theme: workTheme(Brightness.light),
      darkTheme: workTheme(Brightness.dark),
      home: widget.home,
    ),
  );
}

class WorkHome extends StatefulWidget {
  const WorkHome({
    super.key,
    this.recentNodes,
    this.discover = discoverNearbyNodes,
  });

  final RecentNodes? recentNodes;
  final Future<List<NearbyNode>> Function() discover;

  @override
  State<WorkHome> createState() => _WorkHomeState();
}

class _WorkHomeState extends State<WorkHome> {
  WorkNode? _node;
  late final _recent = widget.recentNodes ?? RecentNodes();
  final _welcomeDraft = TextEditingController();
  List<RecentNode> _connections = const [];
  Future<List<NearbyNode>>? _startupDiscovery;
  late final DateTime _startupScanTime;
  bool _showingConnections = false;
  int _authorizationRevision = 0;
  AndroidUpdates? _updates;

  @override
  void initState() {
    super.initState();
    unawaited(_loadRecent(openLatest: true));
    _startupScanTime = DateTime.now();
    final scan = _startupDiscovery = Future.sync(widget.discover);
    scan.ignore();
    if (Platform.isAndroid) {
      _updates = AndroidUpdates(onAutomaticallyPrepared: _notifyUpdate)
        ..start();
    }
  }

  Future<void> _loadRecent({bool openLatest = false}) async {
    final connections = await _recent.load();
    if (!mounted) return;
    setState(() {
      _connections = connections;
      if (openLatest && _node == null && connections.isNotEmpty) {
        _node = _recent.open(connections.first);
      }
    });
  }

  Future<List<NearbyNode>> _discover() {
    final startup = _startupDiscovery;
    _startupDiscovery = null;
    if (startup != null &&
        DateTime.now().difference(_startupScanTime) <
            const Duration(seconds: 15)) {
      return startup;
    }
    return widget.discover();
  }

  void _remember(WorkNode node) {
    unawaited(_recent.remember(node).then((_) => _loadRecent()));
  }

  Future<void> _openRecent(RecentNode entry, bool Function() isCurrent) async {
    final previous = _node;
    final existing = previous?.recentNode.key == entry.key ? previous : null;
    final node = existing ?? _recent.open(entry);
    try {
      await node.checkConnection();
      if (!mounted || !isCurrent()) return;
      _remember(node);
      if (existing != null) {
        setState(() => _authorizationRevision++);
      } else {
        _switchNode(node);
      }
    } finally {
      if (existing == null && !identical(_node, node)) node.close();
    }
  }

  void _notifyUpdate() {
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          context.tr('应用更新已下载并校验。', 'The update is ready to install.'),
        ),
        action: SnackBarAction(
          label: context.tr('查看', 'View'),
          onPressed: _showUpdates,
        ),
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
    String? verificationCode,
    bool Function() isCurrent,
  ) async {
    final node = await WorkNode.login(
      address,
      username,
      password,
      verificationCode: verificationCode,
      isCurrent: isCurrent,
    );
    _acceptNode(node, isCurrent);
  }

  void _acceptNode(WorkNode node, bool Function() isCurrent) {
    if (!mounted || !isCurrent()) {
      unawaited(node.logout().catchError((Object _) {}));
      return;
    }
    final previous = _node;
    if (previous != null &&
        previous.recentNode.key == node.recentNode.key &&
        previous.usesPairing == node.usesPairing) {
      _acceptRenewal(previous, node, isCurrent);
      return;
    }
    _remember(node);
    _switchNode(node);
  }

  void _switchNode(WorkNode node) {
    _node?.close();
    setState(() => _node = node);
  }

  Future<void> _showConnections(
    ValueListenable<WorkNodeConnectionStatus> status, {
    bool forInput = false,
  }) async {
    if (_showingConnections) return;
    _showingConnections = true;
    final activeKey = _node?.recentNode.key;
    try {
      await _loadRecent();
      if (!mounted) return;
      await Navigator.of(context).push<void>(
        MaterialPageRoute(
          builder: (connectionContext) => ConnectScreen(
            connect: _connect,
            login: _login,
            recent: _connections,
            openRecent: _openRecent,
            activeNode: activeKey == null
                ? null
                : (key: activeKey, status: status),
            discover: _discover,
            showUpdates: _updates == null ? null : _showUpdates,
            notice: forInput
                ? connectionContext.tr(
                    '连接节点后即可开始对话。',
                    'Connect to a node to start a conversation.',
                  )
                : null,
            onConnected: () => Navigator.of(connectionContext).pop(),
          ),
        ),
      );
    } finally {
      _showingConnections = false;
    }
  }

  void _acceptRenewal(
    WorkNode node,
    WorkNode authorized,
    bool Function() isCurrent,
  ) {
    if (!mounted || !identical(_node, node) || !isCurrent()) {
      unawaited(authorized.logout().catchError((Object _) {}));
      return;
    }
    node.renewFrom(authorized);
    authorized.close();
    _remember(node);
    setState(() => _authorizationRevision++);
  }

  Future<void> _reauthorize(WorkNode node) {
    if (node.usesPairing) {
      return Navigator.of(context).push<void>(
        MaterialPageRoute(
          builder: (screenContext) => ConnectScreen(
            expectedNodeId: node.nodeId,
            pairingLabel: node.origin.authority,
            connect: (code, isCurrent) async {
              if (code.origin != node.origin) {
                throw const NodeException('此二维码使用不同的节点地址。请返回连接列表后重新配对。');
              }
              final authorized = await WorkNode.connect(
                code,
                isCurrent: isCurrent,
              );
              _acceptRenewal(node, authorized, isCurrent);
              if (screenContext.mounted && isCurrent()) {
                Navigator.of(screenContext).pop();
              }
            },
          ),
        ),
      );
    }
    return showWorkPanel<void>(
      context,
      title: '重新登录节点',
      englishTitle: 'Sign in to the node again',
      avoidKeyboard: true,
      builder: (_) => NodeLoginForm(
        address: node.origin,
        login: (address, username, secret, verificationCode, isCurrent) async {
          bool current() => mounted && identical(_node, node) && isCurrent();
          final authorized = await WorkNode.login(
            address,
            username,
            secret,
            verificationCode: verificationCode,
            isCurrent: current,
            expectedNodeId: node.nodeId,
          );
          _acceptRenewal(node, authorized, current);
        },
      ),
    );
  }

  @override
  void dispose() {
    _welcomeDraft.dispose();
    _updates?.dispose();
    _node?.close();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final node = _node;
    return WorkspaceScreen(
      key: ObjectKey(node),
      node: node,
      welcomeDraft: _welcomeDraft,
      showUpdates: _updates == null ? null : _showUpdates,
      disconnect: (status) => unawaited(_showConnections(status)),
      connectForInput: (status) =>
          unawaited(_showConnections(status, forInput: true)),
      authorizationLost: () => node?.markAuthorizationLost(),
      authorizationRevision: _authorizationRevision,
      reauthorize: node == null ? null : () => unawaited(_reauthorize(node)),
    );
  }
}
