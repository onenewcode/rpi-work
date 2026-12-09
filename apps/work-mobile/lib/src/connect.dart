import 'dart:async';

// Keep the framework Material theme shared with the Markdown renderer.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:image_picker/image_picker.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';
import 'package:mobile_scanner/mobile_scanner.dart';

import 'node/nearby_nodes.dart';
import 'node/work_node.dart';
import 'node_login.dart';
import 'work_controls.dart';
import 'work_language.dart';
import 'work_theme.dart';
import 'work_settings.dart';

const _expiredMessage = _ConnectError(
  '授权码已过期，请在电脑上生成新二维码。',
  'The authorization code has expired. Generate a new QR code on your computer.',
);

class _ConnectError {
  const _ConnectError(this.chinese, this.english, {this.detail});

  final String chinese;
  final String english;
  final NodeException? detail;

  String label(BuildContext context) {
    final message = context.tr(chinese, english);
    final error = detail;
    return error == null
        ? message
        : '$message${workNodeErrorLabel(context, error)}';
  }
}

class ConnectScreen extends StatefulWidget {
  const ConnectScreen({
    super.key,
    required this.connect,
    this.login,
    this.notice,
    this.showUpdates,
    this.pickImage,
    this.recent = const [],
    this.openRecent,
    this.activeNode,
    this.discover,
    this.expectedNodeId,
    this.pairingLabel,
    this.onConnected,
  });

  final Future<void> Function(PairingCode, bool Function()) connect;
  final NodeLogin? login;
  final String? notice;
  final VoidCallback? showUpdates;
  final Future<XFile?> Function()? pickImage;
  final List<RecentNode> recent;
  final Future<void> Function(RecentNode, bool Function())? openRecent;
  final ({String key, ValueListenable<WorkNodeConnectionStatus> status})?
  activeNode;
  final Future<List<NearbyNode>> Function()? discover;
  final String? expectedNodeId;
  final String? pairingLabel;
  final VoidCallback? onConnected;

  @override
  State<ConnectScreen> createState() => _ConnectScreenState();
}

class _ConnectScreenState extends State<ConnectScreen>
    with WidgetsBindingObserver {
  final _imageScanner = MobileScannerController();
  final _picker = ImagePicker();
  PairingCode? _code;
  Timer? _expiry;
  _ConnectError? _error;
  bool _picking = false;
  bool _connecting = false;
  String? _connectingRecent;
  ({String key, _ConnectError error})? _recentFailure;
  int _attempt = 0;
  List<NearbyNode> _nearby = const [];
  bool _discovering = false;
  bool _discoveryFailed = false;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    unawaited(_discover());
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _expiry?.cancel();
    unawaited(_imageScanner.dispose());
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) {
      unawaited(_discover());
      return;
    }
    if (state == AppLifecycleState.inactive) return;
    _reset();
  }

  Future<void> _discover() async {
    final discover = widget.discover;
    if (discover == null || _discovering) return;
    setState(() {
      _discovering = true;
      _discoveryFailed = false;
    });
    try {
      final nodes = await discover();
      if (mounted) setState(() => _nearby = nodes);
    } on Exception {
      if (mounted) setState(() => _discoveryFailed = true);
    } finally {
      if (mounted) setState(() => _discovering = false);
    }
  }

  void _reset() {
    _expiry?.cancel();
    _attempt++;
    setState(() {
      _code = null;
      _error = null;
      _recentFailure = null;
    });
  }

  Future<void> _openScanner() async {
    _reset();
    final capture = await Navigator.of(context).push(
      MaterialPageRoute<BarcodeCapture>(
        fullscreenDialog: true,
        builder: (_) => const _PairingScanner(),
      ),
    );
    if (mounted &&
        capture != null &&
        WidgetsBinding.instance.lifecycleState == AppLifecycleState.resumed) {
      _accept(capture);
    }
  }

  void _accept(BarcodeCapture capture) {
    final hits = capture.barcodes
        .map((entry) => entry.rawValue)
        .nonNulls
        .toSet();
    _reset();
    if (hits.length != 1) {
      setState(
        () => _error = const _ConnectError(
          '请选择只包含一个授权二维码的图片，或重新扫码。',
          'Choose an image with exactly one authorization QR code, or scan again.',
        ),
      );
      return;
    }
    try {
      final code = PairingCode.parse(hits.single);
      if (widget.expectedNodeId case final expected?
          when code.nodeId != expected) {
        setState(
          () => _error = const _ConnectError(
            '此二维码属于其他节点，请扫描所选节点的授权码。',
            'This QR code belongs to another node. Scan the selected node’s authorization code.',
          ),
        );
        return;
      }
      setState(() => _code = code);
      _expiry = Timer(code.expiresAt.difference(DateTime.now()), () {
        if (!mounted || _code != code || _connecting) return;
        setState(() {
          _code = null;
          _error = _expiredMessage;
        });
      });
    } on ExpiredPairingCode {
      setState(() => _error = _expiredMessage);
    } on FormatException {
      setState(
        () => _error = const _ConnectError(
          '请使用电脑生成的有效 RPI Work 授权二维码。',
          'Use a valid RPI Work authorization QR code generated on your computer.',
        ),
      );
    }
  }

  Future<void> _pick() async {
    _reset();
    setState(() => _picking = true);
    try {
      final pickImage = widget.pickImage;
      final file = pickImage == null
          ? await _picker.pickImage(source: ImageSource.gallery)
          : await pickImage();
      if (file == null || !mounted) return;
      final attempt = _attempt;
      if (await file.length() > 20 * 1024 * 1024) {
        if (mounted && attempt == _attempt) {
          setState(
            () => _error = const _ConnectError(
              '图片不能超过 20 MB。',
              'The image must be 20 MB or smaller.',
            ),
          );
        }
        return;
      }
      if (!mounted || attempt != _attempt) return;
      final capture = await _imageScanner.analyzeImage(
        file.path,
        formats: [BarcodeFormat.qrCode],
      );
      if (!mounted || attempt != _attempt) return;
      if (capture == null) {
        setState(
          () => _error = const _ConnectError(
            '图片中没有可识别的二维码。',
            'No readable QR code was found in the image.',
          ),
        );
      } else {
        _accept(capture);
      }
    } catch (_) {
      if (mounted) {
        setState(
          () => _error = const _ConnectError(
            '无法读取相册中的二维码。',
            'Could not read a QR code from the photo library.',
          ),
        );
      }
    } finally {
      if (mounted) setState(() => _picking = false);
    }
  }

  Future<void> _manualLogin(NodeLogin login) async {
    _reset();
    final attempt = _attempt;
    var connected = false;
    await showWorkPanel<void>(
      context,
      title: '用户名和密码登录',
      englishTitle: 'Sign in with username and password',
      avoidKeyboard: true,
      builder: (_) => NodeLoginForm(
        login: (address, username, secret, verificationCode, isCurrent) async {
          bool current() => mounted && attempt == _attempt && isCurrent();
          await login(address, username, secret, verificationCode, current);
          connected = current();
        },
      ),
    );
    if (connected && mounted && attempt == _attempt) widget.onConnected?.call();
  }

  Future<void> _authorize() async {
    final code = _code;
    if (code == null) return;
    _expiry?.cancel();
    setState(() {
      _connecting = true;
      _error = null;
    });
    final attempt = _attempt;
    final route = ModalRoute.of(context);
    bool isCurrent() =>
        mounted && attempt == _attempt && route?.isCurrent == true;
    try {
      await widget.connect(code, isCurrent);
      if (isCurrent()) widget.onConnected?.call();
    } on NodeException catch (error) {
      if (isCurrent()) {
        setState(
          () => _error = error.outcomeUnknown
              ? const _ConnectError(
                  '授权结果未知，请在电脑上生成新二维码后重试。',
                  'Authorization could not be confirmed. Generate a new QR code on your computer and try again.',
                )
              : _ConnectError('连接失败。', 'Connection failed. ', detail: error),
        );
      }
    } finally {
      if (mounted) {
        setState(() {
          _connecting = false;
          _code = null;
        });
      }
    }
  }

  Future<void> _openNearby(NearbyNode node) async {
    _reset();
    final connected = await Navigator.of(context).push<bool>(
      MaterialPageRoute(
        builder: (nearbyContext) => ConnectScreen(
          expectedNodeId: node.nodeId,
          pairingLabel: node.origin.authority,
          pickImage: widget.pickImage,
          connect: widget.connect,
          onConnected: () => Navigator.of(nearbyContext).pop(true),
        ),
      ),
    );
    if (mounted && connected == true) widget.onConnected?.call();
  }

  Future<void> _connectRecent(RecentNode node) async {
    final open = widget.openRecent;
    if (open == null || _picking || _connecting || _connectingRecent != null) {
      return;
    }
    _reset();
    final key = node.key;
    final attempt = _attempt;
    final route = ModalRoute.of(context);
    bool isCurrent() =>
        mounted && attempt == _attempt && route?.isCurrent == true;
    setState(() => _connectingRecent = key);
    try {
      await open(node, isCurrent);
      if (isCurrent()) widget.onConnected?.call();
    } on NodeException catch (error) {
      if (isCurrent()) {
        setState(
          () => _recentFailure = (
            key: key,
            error: _ConnectError('连接失败。', 'Connection failed. ', detail: error),
          ),
        );
      }
    } finally {
      if (mounted) setState(() => _connectingRecent = null);
    }
  }

  Widget _connectionLists(bool busy) {
    final openRecent = widget.openRecent;
    final known = widget.recent
        .map((node) => (node.origin.host, node.nodeId))
        .toSet();
    final nearby = _nearby.where(
      (node) => !known.contains((node.origin.host, node.nodeId)),
    );
    Widget indicator(RecentNode node) {
      if (_connectingRecent == node.key) {
        return const WorkNodeConnectionIndicator(
          WorkNodeConnectionStatus.connecting,
        );
      }
      final active = widget.activeNode;
      if (active != null &&
          active.key == node.key &&
          _recentFailure?.key != node.key) {
        return ValueListenableBuilder(
          valueListenable: active.status,
          builder: (_, status, _) => WorkNodeConnectionIndicator(status),
        );
      }
      return const WorkNodeConnectionIndicator(
        WorkNodeConnectionStatus.disconnected,
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (openRecent != null) ...[
          _sectionTitle(context.tr('最近连接', 'Recent connections')),
          if (widget.recent.isEmpty)
            _sectionNote(context.tr('暂无最近连接', 'No recent connections')),
          for (final node in widget.recent) ...[
            WorkPanelAction(
              icon: workNodeIcon,
              label: node.origin.authority,
              indicators: [indicator(node)],
              onPressed: busy ? null : () => _connectRecent(node),
            ),
            if (_recentFailure case final failure? when failure.key == node.key)
              Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 4,
                ),
                child: Semantics(
                  liveRegion: true,
                  child: Text(
                    failure.error.label(context),
                    style: TextStyle(
                      color: Theme.of(context).colorScheme.error,
                    ),
                  ),
                ),
              ),
          ],
          const SizedBox(height: 12),
        ],
        if (widget.discover != null) ...[
          Row(
            children: [
              Expanded(
                child: _sectionTitle(context.tr('附近节点', 'Nearby nodes')),
              ),
              IconButton(
                tooltip: context.tr('重新发现附近节点', 'Refresh nearby nodes'),
                icon: const Icon(LucideIcons300.radar, size: 19),
                onPressed: _discovering || busy ? null : _discover,
              ),
            ],
          ),
          if (_discovering)
            _sectionNote(context.tr('正在发现附近节点…', 'Discovering nearby nodes…'))
          else if (nearby.isEmpty)
            _sectionNote(
              _discoveryFailed
                  ? context.tr('暂时无法发现附近节点', 'Nearby discovery is unavailable')
                  : context.tr('未发现可连接的附近节点', 'No nearby nodes found'),
            ),
          for (final node in nearby)
            WorkPanelAction(
              icon: LucideIcons300.monitor,
              label: node.deviceName ?? node.origin.authority,
              description: node.deviceName == null
                  ? null
                  : node.origin.authority,
              indicators: const [
                WorkNodeConnectionIndicator(
                  WorkNodeConnectionStatus.disconnected,
                ),
              ],
              onPressed: busy ? null : () => _openNearby(node),
            ),
          const SizedBox(height: 16),
        ],
      ],
    );
  }

  Widget _sectionTitle(String label) => Semantics(
    header: true,
    child: Text(label, style: Theme.of(context).textTheme.titleSmall),
  );

  Widget _sectionNote(String label) => Padding(
    padding: const EdgeInsets.symmetric(vertical: 8),
    child: Text(label, style: Theme.of(context).textTheme.bodySmall),
  );

  Widget _connectionPanel({
    required PairingCode? code,
    required String? error,
    required bool busy,
  }) {
    final theme = Theme.of(context);
    final colors = theme.colorScheme;
    return DecoratedBox(
      decoration: BoxDecoration(
        border: Border.all(color: colors.outlineVariant),
        borderRadius: workPanelRadius,
      ),
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                Icon(LucideIcons300.monitor, color: colors.onSurfaceVariant),
                const SizedBox(width: 10),
                Expanded(
                  child: Semantics(
                    header: true,
                    child: Text(
                      widget.pairingLabel ??
                          context.tr('连接到电脑', 'Connect to your computer'),
                      style: theme.textTheme.titleMedium,
                    ),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 10),
            Text(
              widget.pairingLabel != null
                  ? context.tr(
                      '在目标电脑上打开「工作协同 → 扫码授权」，生成并扫描授权二维码。',
                      'On the computer you want to connect to, open Work Collaboration → QR Authorization and scan the generated code.',
                    )
                  : context.tr(
                      '在电脑的 RPI Work 中打开「工作协同」，查看连接地址、授权二维码或共享密码。',
                      'Open Work Collaboration in RPI Work on your computer to find the connection address, authorization QR code, or shared password.',
                    ),
              style: theme.textTheme.bodyMedium?.copyWith(
                color: colors.onSurfaceVariant,
              ),
            ),
            if (code != null) ...[
              const SizedBox(height: 14),
              Semantics(
                header: true,
                child: Text(
                  context.tr('确认一次性授权', 'Confirm one-time authorization'),
                  style: theme.textTheme.titleSmall,
                ),
              ),
              const SizedBox(height: 6),
              DecoratedBox(
                decoration: BoxDecoration(
                  border: Border.all(color: colors.outline),
                  borderRadius: workControlRadius,
                ),
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 10,
                  ),
                  child: SelectableText(
                    '${code.origin}',
                    semanticsLabel: context.tr(
                      '节点地址 ${code.origin}',
                      'Node address ${code.origin}',
                    ),
                    contextMenuBuilder: workEditableMenu,
                  ),
                ),
              ),
              const SizedBox(height: 6),
              Text(
                context.tr(
                  '仅在你确认这台电脑后授权。',
                  'Authorize only after you verify this computer.',
                ),
                style: theme.textTheme.bodySmall?.copyWith(
                  color: colors.onSurfaceVariant,
                ),
              ),
            ],
            if (error != null) ...[
              const SizedBox(height: 10),
              Semantics(
                liveRegion: true,
                child: Text(error, style: TextStyle(color: colors.error)),
              ),
            ],
            const SizedBox(height: 16),
            Wrap(
              alignment: WrapAlignment.end,
              spacing: 8,
              runSpacing: 8,
              children: [
                if (code != null)
                  OutlinedButton(
                    onPressed: busy ? null : _reset,
                    child: Text(context.tr('取消', 'Cancel')),
                  )
                else
                  OutlinedButton.icon(
                    onPressed: busy ? null : _pick,
                    icon: const Icon(LucideIcons300.image),
                    label: Text(
                      _picking
                          ? context.tr('正在读取…', 'Reading…')
                          : context.tr('从相册选取', 'Choose photo'),
                    ),
                  ),
                FilledButton.icon(
                  onPressed: busy
                      ? null
                      : code != null
                      ? _authorize
                      : _openScanner,
                  icon: _connecting
                      ? const WorkNodeConnectionIndicator(
                          WorkNodeConnectionStatus.connecting,
                        )
                      : Icon(
                          code != null
                              ? LucideIcons300.link
                              : LucideIcons300.scanLine,
                        ),
                  label: Text(
                    _connecting
                        ? context.tr('正在授权…', 'Authorizing…')
                        : code != null
                        ? context.tr('授权并打开', 'Authorize and open')
                        : context.tr('打开相机', 'Open camera'),
                  ),
                ),
              ],
            ),
            if (widget.login case final login? when code == null) ...[
              const SizedBox(height: 12),
              const Divider(),
              TextButton.icon(
                onPressed: busy ? null : () => _manualLogin(login),
                icon: const Icon(LucideIcons300.logIn),
                label: Text(
                  context.tr('用户名和密码登录', 'Sign in with username and password'),
                ),
              ),
            ],
          ],
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final code = _code;
    final error = _error?.label(context);
    final busy = _picking || _connecting || _connectingRecent != null;
    return Scaffold(
      appBar: AppBar(title: const WorkWordmark()),
      bottomNavigationBar: widget.pairingLabel == null
          ? SafeArea(
              top: false,
              child: WorkSettingsFooter(
                onPressed: () =>
                    showWorkSettings(context, showUpdates: widget.showUpdates),
              ),
            )
          : null,
      body: SafeArea(
        top: false,
        child: Align(
          alignment: Alignment.topCenter,
          child: SingleChildScrollView(
            padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 20),
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 420),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  if (widget.notice case final notice? when code == null) ...[
                    Text(notice, style: Theme.of(context).textTheme.bodyMedium),
                    const SizedBox(height: 16),
                  ],
                  if (code == null) _connectionLists(busy),
                  _connectionPanel(code: code, error: error, busy: busy),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _PairingScanner extends StatefulWidget {
  const _PairingScanner();

  @override
  State<_PairingScanner> createState() => _PairingScannerState();
}

class _PairingScannerState extends State<_PairingScanner>
    with WidgetsBindingObserver {
  final _camera = MobileScannerController(formats: [BarcodeFormat.qrCode]);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    unawaited(_camera.dispose());
    super.dispose();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    // The permission dialog can change lifecycle state while startup is pending.
    final camera = _camera.value;
    if (!camera.hasCameraPermission || camera.isStarting) return;
    if (state == AppLifecycleState.resumed) {
      if (ModalRoute.of(context)?.isCurrent == true) unawaited(_camera.start());
    } else {
      unawaited(_camera.stop());
    }
  }

  void _detected(BarcodeCapture capture) {
    if (ModalRoute.of(context)?.isCurrent != true ||
        WidgetsBinding.instance.lifecycleState != AppLifecycleState.resumed ||
        capture.barcodes.isEmpty) {
      return;
    }
    Navigator.pop(context, capture);
  }

  @override
  Widget build(BuildContext context) => AnnotatedRegion<SystemUiOverlayStyle>(
    value: SystemUiOverlayStyle.light,
    child: Scaffold(
      backgroundColor: Colors.black,
      body: Stack(
        fit: StackFit.expand,
        children: [
          MobileScanner(
            controller: _camera,
            onDetect: _detected,
            fit: BoxFit.cover,
            overlayBuilder: (_, constraints) => Center(
              child: Container(
                width: constraints.biggest.shortestSide * 0.64,
                height: constraints.biggest.shortestSide * 0.64,
                decoration: BoxDecoration(
                  border: Border.all(color: Colors.white, width: 2),
                  borderRadius: workPanelRadius,
                ),
              ),
            ),
            errorBuilder: (context, _) => Center(
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 24),
                child: Text(
                  context.tr(
                    '无法使用相机。请检查系统权限，或返回连接页从相册选取二维码。',
                    'Camera unavailable. Check system permissions or go back and choose a QR code from your photo library.',
                  ),
                  textAlign: TextAlign.center,
                  style: const TextStyle(color: Colors.white),
                ),
              ),
            ),
          ),
          SafeArea(
            minimum: const EdgeInsets.all(12),
            child: Align(
              alignment: AlignmentDirectional.topStart,
              child: IconButton.filled(
                tooltip: context.tr('关闭相机', 'Close camera'),
                onPressed: () => Navigator.pop(context),
                style: IconButton.styleFrom(
                  backgroundColor: const Color(0xB3000000),
                  foregroundColor: Colors.white,
                  minimumSize: const Size.square(48),
                ),
                icon: const Icon(LucideIcons300.x),
              ),
            ),
          ),
        ],
      ),
    ),
  );
}
