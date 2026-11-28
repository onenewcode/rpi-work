import 'dart:async';

// Keep the same Material controls and theme as the workspace.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'work_controls.dart';

enum _UpdatePhase {
  idle,
  checking,
  current,
  unpublished,
  available,
  downloading,
  ready,
  installing,
}

class AndroidUpdates extends ChangeNotifier with WidgetsBindingObserver {
  AndroidUpdates({this.onAutomaticallyPrepared});

  static const _channel = MethodChannel('rpi_work/android_updates');
  static const _interval = Duration(hours: 6);
  final VoidCallback? onAutomaticallyPrepared;
  Timer? _timer;
  DateTime? _lastCheck;
  bool _disposed = false;
  bool _initializing = false;
  bool _saving = false;
  bool? _supported;
  bool _automatic = false;
  String? _installed;
  String? _version;
  String? _feedback;
  _UpdatePhase _phase = _UpdatePhase.idle;

  bool get _busy =>
      _initializing ||
      _saving ||
      switch (_phase) {
        _UpdatePhase.checking ||
        _UpdatePhase.downloading ||
        _UpdatePhase.installing => true,
        _ => false,
      };

  void start() {
    WidgetsBinding.instance.addObserver(this);
    _timer = Timer.periodic(_interval, (_) => unawaited(_automaticCheck()));
    unawaited(_initialize());
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) unawaited(_automaticCheck());
  }

  @override
  void dispose() {
    _disposed = true;
    _timer?.cancel();
    WidgetsBinding.instance.removeObserver(this);
    super.dispose();
  }

  void _refresh() {
    if (!_disposed) notifyListeners();
  }

  Future<void> _initialize() async {
    if (_busy || _disposed || _supported != null) return;
    _initializing = true;
    _feedback = null;
    _refresh();
    try {
      final settings = await _channel.invokeMapMethod<String, Object?>(
        'settings',
      );
      _supported = settings?['supported'] == true;
      _installed = settings?['version'] as String?;
      _automatic = settings?['automatic'] == true;
    } on PlatformException catch (error) {
      _feedback = error.message ?? '无法读取更新设置，请重试。';
    } on MissingPluginException {
      _supported = false;
    } finally {
      _initializing = false;
      _refresh();
    }
    await _automaticCheck();
  }

  Future<void> _setAutomatic(bool enabled) async {
    if (_busy || _disposed) return;
    _saving = true;
    _feedback = null;
    _refresh();
    try {
      await _channel.invokeMethod<void>('setAutomatic', enabled);
      _automatic = enabled;
    } on PlatformException catch (error) {
      _feedback = error.message ?? '保存设置失败，请重试。';
    } finally {
      _saving = false;
      _refresh();
    }
    if (_automatic && enabled) {
      _lastCheck = null;
      await _automaticCheck();
    }
  }

  Future<void> _automaticCheck() async {
    final lifecycle = WidgetsBinding.instance.lifecycleState;
    if (_disposed ||
        _supported != true ||
        !_automatic ||
        _busy ||
        (lifecycle != null && lifecycle != AppLifecycleState.resumed)) {
      return;
    }
    final previous = _lastCheck;
    if (previous != null && DateTime.now().difference(previous) < _interval) {
      return;
    }
    await _check(automatic: true);
  }

  Future<void> _check({bool automatic = false}) async {
    if (_busy || _disposed || _supported != true) return;
    final previous = _phase;
    _phase = _UpdatePhase.checking;
    _feedback = null;
    _lastCheck = DateTime.now();
    _refresh();
    try {
      final update = await _channel.invokeMapMethod<String, Object?>('check');
      _version = update?['version'] as String?;
      _phase = switch (update?['status']) {
        'available' when update?['ready'] == true => _UpdatePhase.ready,
        'available' => _UpdatePhase.available,
        'unpublished' => _UpdatePhase.unpublished,
        'current' => _UpdatePhase.current,
        _ => throw PlatformException(code: 'update', message: '无法识别更新状态。'),
      };
    } on PlatformException catch (error) {
      _phase = previous;
      _feedback = error.message ?? '检查更新失败，请重试。';
    } finally {
      _refresh();
    }
    if (automatic && _feedback == null && _phase == _UpdatePhase.available) {
      await _download();
      if (!_disposed && _phase == _UpdatePhase.ready) {
        onAutomaticallyPrepared?.call();
      }
    }
  }

  Future<void> _download() async {
    if (_busy || _disposed || _phase != _UpdatePhase.available) return;
    _phase = _UpdatePhase.downloading;
    _feedback = null;
    _refresh();
    try {
      await _channel.invokeMethod<void>('download');
      _phase = _UpdatePhase.ready;
    } on PlatformException catch (error) {
      _phase = _UpdatePhase.available;
      _feedback = error.message ?? '下载更新失败，请重试。';
    } finally {
      _refresh();
    }
  }

  Future<void> _install() async {
    if (_busy || _disposed || _phase != _UpdatePhase.ready) return;
    _phase = _UpdatePhase.installing;
    _feedback = null;
    _refresh();
    try {
      final result = await _channel.invokeMethod<String>('install');
      _feedback = result == 'permission'
          ? '在系统设置中允许 RPI Work 安装应用，返回后再点「安装更新」。'
          : null;
    } on PlatformException catch (error) {
      _feedback = error.message ?? '无法打开 Android 安装程序，请重试。';
    } finally {
      _phase = _UpdatePhase.ready;
      _refresh();
    }
  }

  Future<void> showPanel(BuildContext context) {
    if (_supported == null) unawaited(_initialize());
    return showWorkPanel<void>(
      context,
      title: '应用更新',
      builder: (context) => ListenableBuilder(
        listenable: this,
        builder: (context, _) => _panel(),
      ),
    );
  }

  Widget _panel() => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      if (_installed case final version? when version.isNotEmpty)
        Padding(
          padding: const EdgeInsets.all(10),
          child: Text('当前版本 $version'),
        ),
      if (_supported == true)
        SwitchListTile(
          title: const Text('自动更新'),
          subtitle: const Text('自动检查并下载正式版本，安装时由你确认。'),
          value: _automatic,
          onChanged: _busy ? null : _setAutomatic,
        ),
      if (_busy) const LinearProgressIndicator(),
      Padding(
        padding: const EdgeInsets.all(10),
        child: Semantics(
          liveRegion: true,
          child: Text(switch (_supported) {
            null => '正在读取更新设置…',
            false => '此设备无法使用 Android ARM64 在线更新。',
            true => switch (_phase) {
              _UpdatePhase.idle => '尚未检查更新。',
              _UpdatePhase.checking => '正在检查 GitHub 正式版本…',
              _UpdatePhase.current => '当前已是最新版本。',
              _UpdatePhase.unpublished => '最新发布尚未提供正式 Android 更新包。',
              _UpdatePhase.available => '发现新版本 $_version。',
              _UpdatePhase.downloading => '正在下载并校验 $_version…',
              _UpdatePhase.ready => '$_version 已校验，可以安装。安装会重启应用。',
              _UpdatePhase.installing => '正在打开 Android 安装程序…',
            },
          }),
        ),
      ),
      if (_feedback case final feedback?)
        Padding(
          padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
          child: Semantics(liveRegion: true, child: Text(feedback)),
        ),
      if (_supported != false)
        OverflowBar(
          alignment: MainAxisAlignment.end,
          overflowAlignment: OverflowBarAlignment.end,
          spacing: 8,
          children: [
            OutlinedButton(
              onPressed: _busy
                  ? null
                  : (_supported == null ? _initialize : _check),
              child: Text(_supported == null ? '重试' : '检查更新'),
            ),
            if (_phase == _UpdatePhase.available)
              FilledButton(
                onPressed: _busy ? null : _download,
                child: const Text('下载更新'),
              ),
            if (_phase == _UpdatePhase.ready)
              FilledButton(
                onPressed: _busy ? null : _install,
                child: const Text('安装更新'),
              ),
          ],
        ),
    ],
  );
}
