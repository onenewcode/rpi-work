import 'dart:async';
import 'dart:convert';

// The transcript's Markdown renderer uses the framework Material theme.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:work_mobile/src/conversation/chat_previews.dart';

Future<void> _show(
  WidgetTester tester,
  String text, {
  bool Function(String?)? open,
  Future<Uint8List> Function(String)? load,
  Key? project,
}) => tester.pumpWidget(
  MaterialApp(
    home: Scaffold(
      body: Align(
        alignment: Alignment.topLeft,
        child: SizedBox(
          width: 300,
          child: SingleChildScrollView(
            child: SelectionArea(
              child: MarkdownBody(
                key: project,
                data: text,
                builders: chatPreviewBuilders(
                  openProjectLink: open,
                  loadProjectImage: load,
                ),
              ),
            ),
          ),
        ),
      ),
    ),
  ),
);

String _fence(String source) => '```mermaid\n$source```';

void main() {
  testWidgets('inline code opens only conservative project-file patterns', (
    tester,
  ) async {
    final opened = <String?>[];
    await _show(
      tester,
      r'''
`src/main.ts:42`

`./README.md#L7`

`/tmp/main.ts:42` `../main.ts:42` `src/../../main.ts` `src/%2e%2e/a.ts`

`$(cat src/main.ts)` `cat src/main.ts` `https://host/main.ts`

`src/.env.local` `.git/config.json` `C:\src\main.ts` `src/main.ts:0`

```
src/main.ts:99
```
''',
      open: (href) {
        opened.add(href);
        return true;
      },
    );
    final clicks = find.byType(InkWell);
    expect(clicks, findsNWidgets(2));
    await tester.tap(find.text('src/main.ts:42'));
    await tester.tap(find.text('./README.md#L7'));
    expect(opened, ['src/main.ts#L42', 'README.md#L7']);
    expect(find.text('src/main.ts:99', findRichText: true), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('only a tapped project raster reaches the image loader', (
    tester,
  ) async {
    final paths = <String>[];
    final bytes = base64Decode(
      'iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAD0lEQVR4nGNg'
      'KFgARXAWADwUBmGgX1RPAAAAAElFTkSuQmCC',
    );
    final result = Completer<Uint8List>();
    await _show(
      tester,
      '''
![Local](./assets/example%20photo.PNG)

![Remote](https://example.com/remote.png)

![Outside](assets/%2e%2e/outside.png)

![Absolute](/tmp/absolute.png)

![Private](.git/private.png)

![Vector](assets/vector.svg)
''',
      load: (path) {
        paths.add(path);
        return result.future;
      },
    );
    final load = find.text('加载项目图片：Local');
    expect(load, findsOneWidget);
    expect(paths, isEmpty);
    for (final alt in ['Remote', 'Outside', 'Absolute', 'Private', 'Vector']) {
      expect(
        find.textContaining('图片（未加载）：$alt', findRichText: true),
        findsOneWidget,
      );
    }
    await tester.runAsync(() async {
      await tester.tap(load);
      expect(paths, ['assets/example photo.PNG']);
      result.complete(bytes);
      for (var i = 0; i < 50 && find.byType(RawImage).evaluate().isEmpty; i++) {
        await Future<void>.delayed(const Duration(milliseconds: 10));
        await tester.pump();
      }
    });
    expect(find.byType(RawImage), findsOneWidget);
    expect(paths, hasLength(1));
    expect(tester.takeException(), isNull);
  });

  testWidgets('a late project image result cannot populate a new project', (
    tester,
  ) async {
    final oldImage = Completer<Uint8List>();
    const markdown = '![Local](assets/image.png)';
    await _show(
      tester,
      markdown,
      project: const ValueKey('old'),
      load: (_) => oldImage.future,
    );
    await tester.tap(find.text('加载项目图片：Local'));
    await tester.pump();
    await _show(
      tester,
      markdown,
      project: const ValueKey('new'),
      load: (_) async => Uint8List(0),
    );
    oldImage.complete(Uint8List(0));
    await tester.pumpAndSettle();
    expect(find.text('加载项目图片：Local'), findsOneWidget);
    await tester.tap(find.text('加载项目图片：Local'));
    await tester.pumpAndSettle();
    expect(find.text('图片加载失败，重试：Local'), findsOneWidget);
  });

  const diagrams = {
    'flowchart':
        'flowchart TD\n  A[开始] --> B{分支}\n  B -->|是| C[完成]\n'
        '  B -->|否| D[重试]\n  D --> A\n',
    'sequence':
        'sequenceDiagram\n  actor U as 用户\n  participant A as 助手\n'
        '  U->>A: 请求\n  A-->>U: 响应\n  A->>A: 自检\n',
    'state':
        'stateDiagram-v2\n  direction LR\n  [*] --> Idle\n'
        '  state "处理中" as Running\n  Idle --> Running : go\n'
        '  Running --> Idle : retry\n  Running --> [*]\n',
  };
  for (final entry in diagrams.entries) {
    testWidgets('${entry.key} renders with zoom and selectable source', (
      tester,
    ) async {
      await _show(tester, _fence(entry.value));
      final zoom = find.byTooltip('放大查看 Mermaid 图表');
      expect(zoom, findsOneWidget);
      await tester.tap(zoom);
      await tester.pumpAndSettle();
      final viewer = tester.widget<InteractiveViewer>(
        find.byType(InteractiveViewer),
      );
      expect(viewer.transformationController!.value.getMaxScaleOnAxis(), 1);
      await tester.tap(find.byTooltip('放大图表'));
      await tester.pump();
      expect(viewer.transformationController!.value.getMaxScaleOnAxis(), 1.25);
      await tester.tap(find.byTooltip('适应窗口'));
      await tester.pump();
      expect(viewer.transformationController!.value.getMaxScaleOnAxis(), 1);
      await tester.tap(find.byType(CloseButton));
      await tester.pumpAndSettle();
      await tester.tap(find.text('查看源码'));
      await tester.pumpAndSettle();
      expect(
        tester.widget<SelectableText>(find.byType(SelectableText)).data,
        entry.value,
      );
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets(
    'unsupported Mermaid shows source and copies whitespace verbatim',
    (tester) async {
      const source =
          'flowchart TD\n  subgraph nested\n    A --> B  \n  end\n\n';
      String? clipboard;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            clipboard = (call.arguments as Map)['text'] as String;
          }
          return null;
        },
      );
      addTearDown(
        () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
          SystemChannels.platform,
          null,
        ),
      );
      await _show(tester, _fence(source));
      expect(find.text('此 Mermaid 图表无法预览'), findsOneWidget);
      expect(find.byTooltip('放大查看 Mermaid 图表'), findsNothing);
      expect(
        tester.widget<SelectableText>(find.byType(SelectableText)).data,
        source,
      );
      await tester.tap(find.byTooltip('复制 Mermaid 源码'));
      await tester.pumpAndSettle();
      expect(clipboard, source);
      expect(tester.takeException(), isNull);
    },
  );
}
