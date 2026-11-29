import 'dart:async';
import 'dart:io';

// The Markdown renderer reads the framework Material theme.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:flutter/services.dart';

import 'src/android_updates.dart';
import 'src/connect.dart';
import 'src/node/work_node.dart';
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
      title: 'RPI Work',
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
  const WorkHome({super.key});

  @override
  State<WorkHome> createState() => _WorkHomeState();
}

class _WorkHomeState extends State<WorkHome> {
  WorkNode? _node;
  bool _authorizationExpired = false;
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
      _authorizationExpired = false;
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
      _authorizationExpired = expired;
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
        notice: _authorizationExpired
            ? context.tr(
                '节点授权已结束，请重新连接。',
                'Node authorization expired. Reconnect to continue.',
              )
            : null,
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
