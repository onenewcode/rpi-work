import 'dart:async';
import 'dart:convert';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:image_picker/image_picker.dart';
import 'package:mobile_scanner/mobile_scanner.dart';
import 'package:work_mobile/main.dart';
import 'package:work_mobile/src/connect.dart';
import 'package:work_mobile/src/node/nearby_nodes.dart';
import 'package:work_mobile/src/node/work_node.dart';

const _origin = 'https://studio-node.example:13031';
const _expired = '授权码已过期，请在电脑上生成新二维码。';
const _scanner = MethodChannel('dev.steenbakker.mobile_scanner/scanner/method');

String _code(int seconds) => jsonEncode({
  'v': 2,
  'type': 'rpi-work-node-auth',
  'address': _origin,
  'ticket': 'ab' * 32,
  'expiresAt': DateTime.now().millisecondsSinceEpoch ~/ 1000 + seconds,
  'nodeId': 'studio-01',
  'certSha256': '12' * 32,
});

class _Pairing {
  _Pairing(this.tester);

  final WidgetTester tester;
  var connects = 0;
  Completer<void>? request;
  PairingCode? submitted;
  XFile? image;

  Future<void> open() async {
    await tester.pumpWidget(
      WorkMobileApp(
        home: ConnectScreen(
          pickImage: () async => image,
          connect: (code, isCurrent) async {
            expect(isCurrent(), isTrue);
            connects++;
            submitted = code;
            await request?.future;
          },
        ),
      ),
    );
    await tester.pumpAndSettle();
  }

  void mock(
    MethodChannel channel,
    Future<Object?> Function(MethodCall) handle,
  ) {
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(channel, handle);
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
  }

  Future<void> select(List<String>? barcodes) async {
    image = XFile.fromData(Uint8List.fromList([0]), name: 'photo.png');
    MethodCall? analyzed;
    mock(_scanner, (call) async {
      if (call.method != 'analyzeImage') return null;
      analyzed = call;
      return barcodes == null
          ? null
          : {
              'data': [
                for (final raw in barcodes) {'rawValue': raw},
              ],
            };
    });
    await tester.tap(find.text('从相册选取'));
    await tester.pumpAndSettle();
    expect(analyzed?.arguments['formats'], [256]);
  }

  Future<void> confirm() async {
    await tester.tap(find.text('授权并打开'));
    await tester.pump();
  }
}

void main() {
  testWidgets(
    'automatically discovers a nearby node and requires its authorization QR',
    (tester) async {
      final node = NearbyNode(
        Uri.parse('http://192.0.2.20:13031'),
        'studio-01',
        deviceName: 'Studio Mac',
      );
      final pairing = _Pairing(tester);
      var scans = 0;
      await tester.pumpWidget(
        WorkMobileApp(
          home: ConnectScreen(
            pickImage: () async => pairing.image,
            connect: (code, isCurrent) async {
              expect(isCurrent(), isTrue);
              pairing.submitted = code;
            },
            discover: () async {
              scans++;
              return [node];
            },
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(scans, 1);
      expect(find.text(node.origin.authority), findsOneWidget);
      expect(find.byTooltip('节点未连接'), findsOneWidget);
      await tester.tap(find.text('Studio Mac'));
      await tester.pumpAndSettle();
      final wrong = _code(60).replaceFirst('studio-01', 'other-node');
      await pairing.select([wrong]);
      expect(find.text('此二维码属于其他节点，请扫描所选节点的授权码。'), findsOneWidget);
      expect(pairing.submitted, isNull);
      await pairing.select([_code(60)]);
      await pairing.confirm();
      expect(pairing.submitted?.nodeId, node.nodeId);
      expect(pairing.submitted?.origin.scheme, 'https');
    },
  );

  testWidgets(
    'manual login validates credentials and stays usable above the keyboard',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(320, 568);
      tester.platformDispatcher.textScaleFactorTestValue = 2;
      addTearDown(tester.view.resetDevicePixelRatio);
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetViewInsets);
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      var logins = 0;
      await tester.pumpWidget(
        WorkMobileApp(
          home: ConnectScreen(
            connect: (_, _) async => fail('Unexpected QR login.'),
            login:
                (address, username, secret, verificationCode, isCurrent) async {
                  expect(
                    (address, username, secret),
                    (_origin, 'work', ' example '),
                  );
                  expect(isCurrent(), isTrue);
                  if (++logins == 1) {
                    expect(verificationCode, isNull);
                    throw const NodeException('请检查共享密码。', status: 401);
                  }
                  if (logins == 2) {
                    expect(verificationCode, isNull);
                    throw const NodeException(
                      'Enter a fresh code from your authenticator.',
                      status: 428,
                    );
                  }
                  expect(verificationCode, '043218');
                },
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('打开相机'), findsOneWidget);
      final open = find.text('用户名和密码登录');
      await tester.ensureVisible(open);
      await tester.tap(open);
      await tester.pumpAndSettle();
      final address = find.widgetWithText(TextFormField, '节点地址');
      final username = find.widgetWithText(TextFormField, '用户名');
      final secret = find.widgetWithText(TextFormField, '共享密码');
      final submit = find.text('登录并打开');
      await tester.ensureVisible(submit);
      await tester.tap(submit);
      await tester.pumpAndSettle();
      expect(find.text('请输入共享密码。'), findsOneWidget);
      expect(logins, 0);
      await tester.enterText(address, _origin);
      await tester.enterText(username, 'work');
      await tester.enterText(secret, ' example ');
      expect(
        tester
            .widget<EditableText>(
              find.descendant(of: secret, matching: find.byType(EditableText)),
            )
            .obscureText,
        isTrue,
      );
      tester.view.viewInsets = const FakeViewPadding(bottom: 282);
      await tester.pumpAndSettle();
      await tester.testTextInput.receiveAction(TextInputAction.done);
      await tester.pumpAndSettle();
      expect(find.text('请检查共享密码。'), findsOneWidget);
      expect(tester.takeException(), isNull);
      tester.view.resetViewInsets();
      await tester.pumpAndSettle();
      await tester.ensureVisible(submit);
      await tester.tap(submit);
      await tester.pumpAndSettle();
      expect(logins, 2);
      final code = find.widgetWithText(TextFormField, '动态验证码');
      await tester.ensureVisible(code);
      await tester.enterText(code, '043218');
      await tester.ensureVisible(submit);
      await tester.tap(submit);
      await tester.pumpAndSettle();
      expect(logins, 3);
      expect(address, findsNothing);
    },
  );

  testWidgets('dismissing a pending login invalidates the connection attempt', (
    tester,
  ) async {
    final request = Completer<void>();
    bool Function()? current;
    await tester.pumpWidget(
      WorkMobileApp(
        home: ConnectScreen(
          connect: (_, _) async => fail('Unexpected QR login.'),
          login: (_, _, _, _, isCurrent) async {
            current = isCurrent;
            await request.future;
          },
        ),
      ),
    );
    await tester.tap(find.text('用户名和密码登录'));
    await tester.pumpAndSettle();
    await tester.enterText(find.widgetWithText(TextFormField, '节点地址'), _origin);
    await tester.enterText(
      find.widgetWithText(TextFormField, '共享密码'),
      'example',
    );
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pump();
    expect(current?.call(), isTrue);
    final progress = find.byType(LinearProgressIndicator);
    expect(progress, findsOneWidget);
    final address = find.widgetWithText(TextFormField, '节点地址');
    expect(
      tester.getRect(progress).bottom,
      lessThan(tester.getRect(address).top),
    );
    await tester.tap(find.byTooltip('关闭'));
    expect(current?.call(), isFalse);
    request.complete();
    await tester.pumpAndSettle();
    expect(find.text('打开相机'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('the camera fills the screen and returns QR for confirmation', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(320, 568);
    tester.view.padding = const FakeViewPadding(top: 27, bottom: 16);
    addTearDown(tester.view.resetDevicePixelRatio);
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetPadding);
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    final flow = _Pairing(tester);
    final calls = <String>[];
    flow.mock(_scanner, (call) async {
      calls.add(call.method);
      if (call.method == 'start') expect(call.arguments['formats'], [256]);
      return switch (call.method) {
        'state' => 1,
        'start' => {
          'textureId': 1,
          'cameraDirection': 1,
          'size': {'width': 1280.0, 'height': 720.0},
          'handlesCropAndRotation': true,
          'naturalDeviceOrientation': 'PORTRAIT_UP',
          'sensorOrientation': 90,
        },
        _ => null,
      };
    });
    for (final channel in ['event', 'deviceOrientation']) {
      flow.mock(
        MethodChannel('dev.steenbakker.mobile_scanner/scanner/$channel'),
        (_) async => null,
      );
    }
    await flow.open();
    final scanner = find.byType(MobileScanner);
    final close = find.byTooltip('关闭相机');
    await tester.tap(find.text('打开相机'));
    await tester.pumpAndSettle();
    expect(tester.getRect(scanner), const Rect.fromLTWH(0, 0, 320, 568));
    expect(tester.getTopLeft(close).dy, greaterThanOrEqualTo(27));
    expect(
      tester.widget<MobileScanner>(scanner).controller!.value.isRunning,
      isTrue,
    );
    final stopsBeforeBackground = calls.where((call) => call == 'stop').length;
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await tester.pumpAndSettle();
    expect(
      calls.where((call) => call == 'stop').length,
      stopsBeforeBackground + 1,
    );
    tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await tester.pumpAndSettle();
    expect(calls.where((call) => call == 'start'), hasLength(2));
    await tester.binding.handlePopRoute();
    await tester.pumpAndSettle();
    expect(scanner, findsNothing);
    expect(find.text('打开相机').hitTestable(), findsOneWidget);

    await tester.tap(find.text('打开相机'));
    await tester.pumpAndSettle();
    final detect = tester.widget<MobileScanner>(scanner).onDetect!;
    detect(BarcodeCapture(barcodes: [Barcode(rawValue: _code(90))]));
    detect(BarcodeCapture(barcodes: [Barcode(rawValue: _code(90))]));
    await tester.pumpAndSettle();
    expect(scanner, findsNothing);
    expect(find.text('确认一次性授权'), findsOneWidget);
    expect(find.text(_origin), findsOneWidget);
    expect(flow.connects, 0);
    await flow.confirm();
    expect(flow.connects, 1);
  });

  final scenarios = <String, Future<void> Function(_Pairing)>{
    '013 gallery cancel restores the two entry actions': (flow) async {
      await flow.tester.tap(find.text('从相册选取'));
      await flow.tester.pumpAndSettle();
      expect(find.text('打开相机').hitTestable(), findsOneWidget);
      expect(find.text('从相册选取').hitTestable(), findsOneWidget);
      expect(find.text('正在读取…'), findsNothing);
    },
    '014 an unrecognized image offers a retry': (flow) async {
      await flow.select(null);
      expect(find.text('图片中没有可识别的二维码。'), findsOneWidget);
      expect(find.text('从相册选取').hitTestable(), findsOneWidget);
    },
    '015 a malformed authorization gives localized feedback': (flow) async {
      await flow.select(['a generic QR value']);
      expect(find.text('请使用电脑生成的有效 RPI Work 授权二维码。'), findsOneWidget);
      expect(find.text('授权并打开'), findsNothing);
    },
    '016 multiple codes require an unambiguous retry': (flow) async {
      await flow.select([_code(80), _code(90)]);
      expect(find.text('请选择只包含一个授权二维码的图片，或重新扫码。'), findsOneWidget);
      expect(find.text(_origin), findsNothing);
    },
    '017 expired authorization asks for a new code when scanned': (flow) async {
      await flow.select([_code(-1)]);
      expect(find.text(_expired), findsOneWidget);
      expect(find.text('授权并打开'), findsNothing);
    },
    '018 a code that expires on the confirmation screen is cleared':
        (flow) async {
          await flow.select([_code(15)]);
          expect(find.text(_origin), findsOneWidget);
          await flow.tester.pump(const Duration(seconds: 16));
          expect(find.text(_expired), findsOneWidget);
          expect(find.text(_origin), findsNothing);
        },
    '019 the confirmation displays an accessible address before sending':
        (flow) async {
          final semantics = flow.tester.ensureSemantics();
          try {
            await flow.select([_code(90)]);
            expect(find.text('确认一次性授权'), findsOneWidget);
            expect(find.bySemanticsLabel('节点地址 $_origin'), findsOneWidget);
            expect(flow.connects, 0);
          } finally {
            semantics.dispose();
          }
        },
    '020 explicit cancel restores scan and gallery without connecting':
        (flow) async {
          await flow.select([_code(90)]);
          await flow.tester.tap(find.text('取消'));
          await flow.tester.pumpAndSettle();
          expect(find.text(_origin), findsNothing);
          expect(find.text('打开相机').hitTestable(), findsOneWidget);
          expect(find.text('从相册选取').hitTestable(), findsOneWidget);
          expect(flow.connects, 0);
        },
    '021 pending authorization retains the address and prevents duplicate actions':
        (flow) async {
          await flow.select([_code(90)]);
          flow.request = Completer<void>();
          await flow.confirm();
          expect(flow.submitted?.origin.toString(), _origin);
          expect(find.text('正在授权…'), findsOneWidget);
          final progress = find.descendant(
            of: find.widgetWithText(FilledButton, '正在授权…'),
            matching: find.byType(CircularProgressIndicator),
          );
          expect(
            flow.tester.widget<CircularProgressIndicator>(progress).value,
            isNull,
          );
          expect(find.text(_origin), findsOneWidget);
          await flow.tester.tap(find.text('正在授权…'));
          await flow.tester.tap(find.text('取消'));
          expect(flow.connects, 1);
          flow.request!.complete();
          await flow.tester.pumpAndSettle();
        },
    '022 a rejected connection returns to pairing with the node error':
        (flow) async {
          await flow.select([_code(90)]);
          flow.request = Completer<void>();
          await flow.confirm();
          flow.request!.completeError(const NodeException('节点地址不可达。'));
          await flow.tester.pumpAndSettle();
          expect(find.text('连接失败。节点地址不可达。'), findsOneWidget);
          expect(find.text('打开相机').hitTestable(), findsOneWidget);
        },
    '023 an uncertain authorization requests a fresh code instead of retrying':
        (flow) async {
          await flow.select([_code(90)]);
          flow.request = Completer<void>();
          await flow.confirm();
          flow.request!.completeError(
            const NodeException('timeout', outcomeUnknown: true),
          );
          await flow.tester.pumpAndSettle();
          expect(find.text('授权结果未知，请在电脑上生成新二维码后重试。'), findsOneWidget);
          expect(find.text('授权并打开'), findsNothing);
        },
    '024 denied camera permission leaves the gallery available': (flow) async {
      flow.mock(
        _scanner,
        (call) async => switch (call.method) {
          'state' => 0,
          'request' => false,
          _ => null,
        },
      );
      await flow.tester.tap(find.text('打开相机'));
      await flow.tester.pumpAndSettle();
      expect(find.textContaining('无法使用相机。请检查系统权限'), findsOneWidget);
      expect(find.text('从相册选取'), findsNothing);
      expect(find.text('连接到电脑'), findsNothing);
      await flow.tester.tap(find.byTooltip('关闭相机'));
      await flow.tester.pumpAndSettle();
      expect(find.text('打开相机').hitTestable(), findsOneWidget);
      expect(find.text('从相册选取').hitTestable(), findsOneWidget);
    },
  };
  for (final MapEntry(key: label, value: check) in scenarios.entries) {
    testWidgets(label, (tester) async {
      final flow = _Pairing(tester);
      await flow.open();
      await check(flow);
      await tester.pumpWidget(const WorkMobileApp());
      expect(tester.takeException(), isNull);
    });
  }
}
