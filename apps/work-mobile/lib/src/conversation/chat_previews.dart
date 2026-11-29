import 'dart:math' as math;
import 'dart:ui' as ui;

// Keep previews on the framework Material theme used by the transcript.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_markdown_plus/flutter_markdown_plus.dart';
import 'package:markdown/markdown.dart' as md;

import '../project_browser.dart';
import '../work_language.dart';

/// Local transcript previews for a Markdown widget scoped to the project.
///
/// [openProjectLink] receives a project-relative Markdown destination. Keep the
/// identity of [loadProjectImage] stable while the project stays selected. It
/// receives a decoded path to pass to the authenticated WorkNode image method.
Map<String, MarkdownElementBuilder> chatPreviewBuilders({
  bool Function(String?)? openProjectLink,
  Future<Uint8List> Function(String)? loadProjectImage,
}) => {
  'code': _ChatCodeBuilder(openProjectLink),
  'img': _ChatImageBuilder(loadProjectImage),
};

final _inlineFile = RegExp(
  r'^(\./)?((?:[A-Za-z0-9_.-]+/)*(?:[A-Za-z0-9_.-]*\.[A-Za-z][A-Za-z0-9]{0,15}|Makefile|Dockerfile|Gemfile|Rakefile|LICENSE))(?:(?::|#[Ll]?)([1-9][0-9]{0,8}))?$',
);

String? _inlineProjectHref(String source) {
  if (source.length > 512) return null;
  final match = _inlineFile.firstMatch(source);
  if (match == null || match.end != source.length) return null;
  final path = match[2]!;
  if (projectFileLink(path) == null) return null;
  return match[3] == null ? path : '$path#L${match[3]}';
}

class _ChatCodeBuilder extends MarkdownElementBuilder {
  _ChatCodeBuilder(this.open);

  final bool Function(String?)? open;

  @override
  Widget? visitElementAfterWithContext(
    BuildContext context,
    md.Element element,
    TextStyle? preferredStyle,
    TextStyle? parentStyle,
  ) {
    final source = element.textContent;
    final codeClass = element.attributes['class'];
    if (codeClass?.toLowerCase() == 'language-mermaid') {
      final diagram = _parseMermaid(source);
      return _MermaidPreview(
        key: ValueKey(source),
        source: source,
        diagram: diagram,
        codeStyle: preferredStyle,
      );
    }
    final openLink = open;
    if (openLink == null || codeClass != null) return null;
    final href = _inlineProjectHref(source);
    if (href == null) return null;
    final color = Theme.of(context).colorScheme.primary;
    return Semantics(
      link: true,
      child: InkWell(
        onTap: () => openLink(href),
        child: Text(
          source,
          style:
              (parentStyle?.merge(preferredStyle) ??
                      preferredStyle ??
                      const TextStyle(fontFamily: 'monospace'))
                  .copyWith(color: color, decoration: TextDecoration.underline),
        ),
      ),
    );
  }
}

final _rasterPath = RegExp(
  r'\.(png|jpe?g|gif|webp|bmp)$',
  caseSensitive: false,
);

String? _projectRaster(String? source) {
  if (source == null || source.length > 2048 || source.contains('#')) {
    return null;
  }
  final path = projectFileLink(source)?.path;
  return path != null && _rasterPath.hasMatch(path) ? path : null;
}

class _ChatImageBuilder extends MarkdownElementBuilder {
  _ChatImageBuilder(this.load);

  final Future<Uint8List> Function(String)? load;

  @override
  Widget visitElementAfterWithContext(
    BuildContext context,
    md.Element element,
    TextStyle? preferredStyle,
    TextStyle? parentStyle,
  ) {
    final alt = element.attributes['alt'] ?? '';
    final path = _projectRaster(element.attributes['src']);
    final loader = load;
    if (path != null && loader != null) {
      return _ProjectRasterPreview(
        key: ValueKey(path),
        path: path,
        alt: alt,
        load: loader,
      );
    }
    return Text.rich(
      TextSpan(
        text: context.tr('图片（未加载）：$alt', 'Image (not loaded): $alt'),
        style: (parentStyle ?? Theme.of(context).textTheme.bodyLarge)?.copyWith(
          color: Theme.of(context).colorScheme.onSurfaceVariant,
        ),
      ),
    );
  }
}

class _ProjectRasterPreview extends StatefulWidget {
  const _ProjectRasterPreview({
    super.key,
    required this.path,
    required this.alt,
    required this.load,
  });

  final String path;
  final String alt;
  final Future<Uint8List> Function(String) load;

  @override
  State<_ProjectRasterPreview> createState() => _ProjectRasterPreviewState();
}

class _ProjectRasterPreviewState extends State<_ProjectRasterPreview> {
  ui.Image? _image;
  bool _loading = false;
  bool _failed = false;
  int _request = 0;

  @override
  void didUpdateWidget(covariant _ProjectRasterPreview oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.path != oldWidget.path || widget.load != oldWidget.load) {
      _request++;
      _image?.dispose();
      _image = null;
      _loading = false;
      _failed = false;
    }
  }

  @override
  void dispose() {
    _image?.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    if (_loading) return;
    final request = ++_request;
    setState(() {
      _loading = true;
      _failed = false;
    });
    try {
      final bytes = await widget.load(widget.path);
      if (!mounted || request != _request) return;
      final image = await _decodePreview(bytes);
      if (!mounted || request != _request) {
        image.dispose();
        return;
      }
      setState(() {
        _image = image;
        _loading = false;
      });
    } on Exception {
      if (!mounted || request != _request) return;
      setState(() {
        _loading = false;
        _failed = true;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final label = widget.alt.isEmpty ? widget.path : widget.alt;
    final image = _image;
    if (image != null) {
      return Semantics(
        image: true,
        label: label,
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 480, maxHeight: 320),
          child: RawImage(image: image, fit: BoxFit.contain),
        ),
      );
    }
    final action = _loading
        ? context.tr('正在加载图片：$label', 'Loading image: $label')
        : _failed
        ? context.tr('图片加载失败，重试：$label', 'Retry loading image: $label')
        : context.tr('加载项目图片：$label', 'Load project image: $label');
    return TextButton.icon(
      onPressed: _loading ? null : _load,
      icon: const Icon(Icons.image_outlined, size: 18),
      label: Text(action),
    );
  }
}

Future<ui.Image> _decodePreview(Uint8List bytes) async {
  const maxBytes = 20 * 1024 * 1024;
  const maxPixels = 16 * 1024 * 1024;
  const previewSide = 768;
  if (bytes.isEmpty || bytes.length > maxBytes) {
    throw const FormatException('Image preview byte limit exceeded');
  }
  final buffer = await ui.ImmutableBuffer.fromUint8List(bytes);
  try {
    final descriptor = await ui.ImageDescriptor.encoded(buffer);
    try {
      final width = descriptor.width;
      final height = descriptor.height;
      if (width < 1 ||
          height < 1 ||
          width > 8192 ||
          height > 8192 ||
          width * height > maxPixels) {
        throw const FormatException(
          'Image preview dimensions exceed the limit',
        );
      }
      final scale = math.min(1.0, previewSide / math.max(width, height));
      final codec = await descriptor.instantiateCodec(
        targetWidth: math.max(1, (width * scale).round()),
        targetHeight: math.max(1, (height * scale).round()),
      );
      try {
        return (await codec.getNextFrame()).image;
      } finally {
        codec.dispose();
      }
    } finally {
      descriptor.dispose();
    }
  } finally {
    buffer.dispose();
  }
}

const _maxNodes = 24;
const _maxEdges = 32;
const _id = r'[a-zA-Z0-9_]+';
final _identifier = RegExp(_id);
final _flowHeader = RegExp(r'^(?:flowchart|graph)\s+(TB|TD|BT|LR|RL)$');
final _stateHeader = RegExp(r'^stateDiagram(?:-v2)?$');
final _flowNode = RegExp(
  '($_id)(?:\\[\\[([^\\[\\]]+)\\]\\]|\\[([^\\[\\]]+)\\]|'
  r'\(\(([^()]+)\)\)|\(([^()]+)\)|\{([^{}]+)\})?',
);
final _flowEdge = RegExp(r'\s*(-->|---|-\.->|==>)(?:\s*\|([^|]+)\|)?\s*');
final _stateDeclaration = RegExp('^state\\s+"([^"\n]+)"\\s+as\\s+($_id)\$');
final _stateDescription = RegExp('^($_id)\\s*:\\s*(.+)\$');
final _stateEdge = RegExp(
  r'^(\[\*\]|\w+)\s*-->\s*(\[\*\]|\w+)(?:\s*:\s*(.+))?$',
);
final _stateDirection = RegExp(r'^direction\s+(TB|TD|BT|LR|RL)$');
final _participant = RegExp(
  '^(participant|actor)\\s+($_id)(?:\\s+as\\s+(.+))?\$',
);
final _sequenceEdge = RegExp(
  '^($_id)\\s*(-->>|->>|-->|->|--x|-x|--\\)|-\\))\\s*($_id)\\s*:\\s*(.+)\$',
);

enum _NodeShape { box, rounded, diamond, circle, initial, terminal }

typedef _DiagramNode = ({String label, _NodeShape shape});

enum _ArrowHead { arrow, open, cross, none }

typedef _DiagramEdge = ({
  String from,
  String to,
  String label,
  bool dashed,
  bool thick,
  _ArrowHead head,
});

class _Diagram {
  _Diagram({this.sequence = false, this.direction = 'TD'});

  final bool sequence;
  String direction;
  final nodes = <String, _DiagramNode>{};
  final edges = <_DiagramEdge>[];

  void node(String id, {String? label, _NodeShape shape = _NodeShape.box}) {
    if (label != null || !nodes.containsKey(id)) {
      nodes[id] = (label: _checkLabel(label ?? id), shape: shape);
    }
    if (nodes.length > _maxNodes || (sequence && nodes.length > 12)) {
      throw const FormatException('Too many diagram nodes');
    }
  }

  void edge(
    String from,
    String to, {
    String label = '',
    bool dashed = false,
    bool thick = false,
    _ArrowHead head = _ArrowHead.arrow,
  }) {
    edges.add((
      from: from,
      to: to,
      label: _checkLabel(label),
      dashed: dashed,
      thick: thick,
      head: head,
    ));
    if (edges.length > _maxEdges) {
      throw const FormatException('Too many diagram edges');
    }
  }
}

String _checkLabel(String value) {
  var label = value.trim();
  if (label.length >= 2 && label.startsWith('"') && label.endsWith('"')) {
    label = label.substring(1, label.length - 1);
  }
  if (label.length > 120 || label.contains(RegExp(r'[\x00-\x1f\x7f]'))) {
    throw const FormatException('Unsupported diagram label');
  }
  return label;
}

_Diagram? _parseMermaid(String source) {
  if (source.length > 8192) return null;
  final rawLines = source.split('\n');
  if (rawLines.length > 65 || rawLines.any((line) => line.length > 512)) {
    return null;
  }
  final lines = rawLines
      .map((line) => line.trim())
      .where(
        (line) =>
            line.isNotEmpty &&
            (!line.startsWith('%%') || line.startsWith('%%{')),
      )
      .map(
        (line) => line.endsWith(';')
            ? line.substring(0, line.length - 1).trimRight()
            : line,
      )
      .toList();
  if (lines.isEmpty) return null;
  final header = lines.first;
  final flow = _flowHeader.firstMatch(header);
  final sequence = header == 'sequenceDiagram';
  final state = _stateHeader.hasMatch(header);
  if (flow == null && !sequence && !state) return null;
  final diagram = _Diagram(sequence: sequence, direction: flow?[1] ?? 'TD');
  try {
    for (final line in lines.skip(1)) {
      if (sequence) {
        _parseSequenceLine(diagram, line);
      } else if (state) {
        _parseStateLine(diagram, line);
      } else {
        _parseFlowLine(diagram, line);
      }
    }
  } on FormatException {
    return null;
  }
  return diagram.nodes.isEmpty ? null : diagram;
}

void _parseFlowLine(_Diagram diagram, String line) {
  var offset = 0;
  String readNode() {
    final match = _flowNode.matchAsPrefix(line, offset);
    if (match == null) throw const FormatException('Expected a flowchart node');
    offset = match.end;
    final id = match[1]!;
    // Reserved statements need their full Mermaid semantics to be rendered.
    if (const {
      'end',
      'subgraph',
      'direction',
      'click',
      'style',
      'class',
      'classDef',
      'linkStyle',
    }.contains(id)) {
      throw const FormatException('Unsupported flowchart statement');
    }
    final label = match[2] ?? match[3] ?? match[4] ?? match[5] ?? match[6];
    final shape = switch (match) {
      _ when match[4] != null => _NodeShape.circle,
      _ when match[5] != null => _NodeShape.rounded,
      _ when match[6] != null => _NodeShape.diamond,
      _ => _NodeShape.box,
    };
    diagram.node(id, label: label, shape: shape);
    return id;
  }

  var from = readNode();
  while (offset < line.length) {
    final edge = _flowEdge.matchAsPrefix(line, offset);
    if (edge == null) throw const FormatException('Unsupported flowchart edge');
    offset = edge.end;
    final to = readNode();
    diagram.edge(
      from,
      to,
      label: edge[2] ?? '',
      dashed: edge[1] == '-.->',
      thick: edge[1] == '==>',
      head: edge[1] == '---' ? _ArrowHead.none : _ArrowHead.arrow,
    );
    from = to;
  }
}

void _parseStateLine(_Diagram diagram, String line) {
  final direction = _stateDirection.firstMatch(line);
  if (direction != null) {
    diagram.direction = direction[1]!;
    return;
  }
  final declaration = _stateDeclaration.firstMatch(line);
  if (declaration != null) {
    diagram.node(
      declaration[2]!,
      label: declaration[1],
      shape: _NodeShape.rounded,
    );
    return;
  }
  final edge = _stateEdge.firstMatch(line);
  if (edge != null) {
    String readState(String name, {required bool from}) {
      if (name != '[*]') {
        diagram.node(name, shape: _NodeShape.rounded);
        return name;
      }
      final id = from ? '[start]' : '[end]';
      diagram.node(
        id,
        label: '',
        shape: from ? _NodeShape.initial : _NodeShape.terminal,
      );
      return id;
    }

    diagram.edge(
      readState(edge[1]!, from: true),
      readState(edge[2]!, from: false),
      label: edge[3] ?? '',
    );
    return;
  }
  final description = _stateDescription.firstMatch(line);
  if (description != null) {
    final id = description[1]!;
    final label = diagram.nodes[id]?.label ?? id;
    diagram.node(
      id,
      label: '$label: ${description[2]}',
      shape: _NodeShape.rounded,
    );
    return;
  }
  if (_identifier.stringMatch(line) == line &&
      !const {'state', 'direction', 'note', 'end'}.contains(line)) {
    diagram.node(line, shape: _NodeShape.rounded);
    return;
  }
  throw const FormatException('Unsupported state diagram statement');
}

void _parseSequenceLine(_Diagram diagram, String line) {
  final participant = _participant.firstMatch(line);
  if (participant != null) {
    diagram.node(
      participant[2]!,
      label: participant[3] ?? participant[2],
      shape: participant[1] == 'actor' ? _NodeShape.rounded : _NodeShape.box,
    );
    return;
  }
  final edge = _sequenceEdge.firstMatch(line);
  if (edge == null) {
    throw const FormatException('Unsupported sequence statement');
  }
  final from = edge[1]!;
  final arrow = edge[2]!;
  final to = edge[3]!;
  diagram.node(from);
  diagram.node(to);
  diagram.edge(
    from,
    to,
    label: edge[4]!,
    dashed: arrow.startsWith('--'),
    head: switch (arrow[arrow.length - 1]) {
      'x' => _ArrowHead.cross,
      ')' => _ArrowHead.open,
      _ when arrow.endsWith('>>') => _ArrowHead.arrow,
      _ => _ArrowHead.none,
    },
  );
}

class _DiagramDrawing {
  _DiagramDrawing(this.diagram)
    : graph = diagram.sequence ? null : _GraphLayout(diagram);

  final _Diagram diagram;
  final _GraphLayout? graph;

  Size get size =>
      graph?.size ??
      Size(72 + diagram.nodes.length * 160, 112 + diagram.edges.length * 70);

  String description(BuildContext context) => [
    ...diagram.nodes.values.map(
      (node) => switch (node.shape) {
        _NodeShape.initial => context.tr('开始', 'Start'),
        _NodeShape.terminal => context.tr('结束', 'End'),
        _ => node.label,
      },
    ),
    ...diagram.edges.map(
      (edge) =>
          '${diagram.nodes[edge.from]!.label} → ${diagram.nodes[edge.to]!.label}'
          '${edge.label.isEmpty ? '' : ' ${edge.label}'}',
    ),
  ].join(context.tr('，', ', '));
}

class _GraphLayout {
  _GraphLayout(_Diagram diagram) {
    final outgoing = {for (final id in diagram.nodes.keys) id: <String>[]};
    for (final edge in diagram.edges) {
      outgoing[edge.from]!.add(edge.to);
    }
    final active = <String>{};
    final visited = <String>{};
    final ordered = <String>[];
    final backEdges = <(String, String)>{};
    void visit(String id) {
      if (!visited.add(id)) return;
      active.add(id);
      for (final to in outgoing[id]!) {
        if (active.contains(to)) {
          backEdges.add((id, to));
        } else {
          visit(to);
        }
      }
      active.remove(id);
      ordered.add(id);
    }

    diagram.nodes.keys.forEach(visit);
    final ranks = {for (final id in diagram.nodes.keys) id: 0};
    for (final id in ordered.reversed) {
      for (final to in outgoing[id]!) {
        if (!backEdges.contains((id, to))) {
          ranks[to] = math.max(ranks[to]!, ranks[id]! + 1);
        }
      }
    }
    final layers = List.generate(
      ranks.values.reduce(math.max) + 1,
      (_) => <String>[],
    );
    for (final entry in ranks.entries) {
      layers[entry.value].add(entry.key);
    }
    final rows = layers.map((layer) => layer.length).reduce(math.max);
    final horizontal = diagram.direction == 'LR' || diagram.direction == 'RL';
    final reverse = diagram.direction == 'RL' || diagram.direction == 'BT';
    final columns = layers.length;
    size = horizontal
        ? Size(columns * 242 + 64, rows * 116 + 64)
        : Size(rows * 214 + 64, columns * 142 + 64);
    for (var i = 0; i < columns; i++) {
      final layer = layers[i];
      final rank = reverse ? columns - i - 1 : i;
      for (var j = 0; j < layer.length; j++) {
        final id = layer[j];
        final cross = j - (layer.length - 1) / 2;
        final center = horizontal
            ? Offset(153 + rank * 242, size.height / 2 + cross * 116)
            : Offset(size.width / 2 + cross * 214, 103 + rank * 142);
        final shape = diagram.nodes[id]!.shape;
        final marker =
            shape == _NodeShape.initial || shape == _NodeShape.terminal;
        final width = marker
            ? 24.0
            : (shape == _NodeShape.circle ? 76.0 : 152.0);
        centers[id] = Rect.fromCenter(
          center: center,
          width: width,
          height: marker ? 24 : (shape == _NodeShape.circle ? 76 : 62),
        );
      }
    }
    for (final edge in diagram.edges) {
      final from = centers[edge.from]!;
      final to = centers[edge.to]!;
      final fromCenter = from.center;
      final toCenter = to.center;
      late final List<Offset> points;
      if (from == to) {
        points = [
          from.centerRight,
          from.centerRight + const Offset(30, 0),
          from.topRight + const Offset(30, -20),
          from.topCenter + const Offset(0, -20),
          from.topCenter,
        ];
      } else if (backEdges.contains((edge.from, edge.to)) ||
          (ranks[edge.to]! - ranks[edge.from]!).abs() > 1) {
        // Give return edges and edges spanning several ranks room outside the nodes.
        final lane = 12.0 + (routes.length % 4) * 5;
        points = horizontal
            ? [
                from.topCenter,
                Offset(fromCenter.dx, lane),
                Offset(toCenter.dx, lane),
                to.topCenter,
              ]
            : [
                from.centerLeft,
                Offset(lane, fromCenter.dy),
                Offset(lane, toCenter.dy),
                to.centerLeft,
              ];
      } else {
        points = horizontal
            ? (fromCenter.dx < toCenter.dx
                  ? [from.centerRight, to.centerLeft]
                  : [from.centerLeft, to.centerRight])
            : (fromCenter.dy < toCenter.dy
                  ? [from.bottomCenter, to.topCenter]
                  : [from.topCenter, to.bottomCenter]);
      }
      routes.add(points);
    }
  }

  late final Size size;
  final centers = <String, Rect>{};
  final routes = <List<Offset>>[];
}

class _DiagramPainter extends CustomPainter {
  _DiagramPainter(this.drawing, this.colors, this.textDirection);

  final _DiagramDrawing drawing;
  final ColorScheme colors;
  final TextDirection textDirection;

  @override
  void paint(Canvas canvas, Size size) {
    final diagram = drawing.diagram;
    if (diagram.sequence) {
      _paintSequence(canvas, size, diagram);
      return;
    }
    final graph = drawing.graph!;
    for (var i = 0; i < diagram.edges.length; i++) {
      final edge = diagram.edges[i];
      _arrow(canvas, graph.routes[i], edge);
    }
    for (var i = 0; i < diagram.edges.length; i++) {
      final label = diagram.edges[i].label;
      if (label.isEmpty) continue;
      final points = graph.routes[i];
      final middle = points.length ~/ 2;
      final center = Offset.lerp(points[middle - 1], points[middle], 0.5)!;
      _label(
        canvas,
        label,
        Offset(
          center.dx.clamp(61.0, size.width - 61),
          center.dy.clamp(18.0, size.height - 18),
        ),
        width: 112,
        background: true,
      );
    }
    for (final entry in graph.centers.entries) {
      _node(canvas, entry.value, diagram.nodes[entry.key]!);
    }
  }

  void _paintSequence(Canvas canvas, Size size, _Diagram diagram) {
    final positions = <String, double>{};
    for (final entry in diagram.nodes.entries) {
      final x = 102.0 + positions.length * 160;
      positions[entry.key] = x;
      _line(
        canvas,
        Offset(x, 65),
        Offset(x, size.height - 22),
        Paint()..color = colors.outline,
        dashed: true,
      );
      _node(
        canvas,
        Rect.fromCenter(center: Offset(x, 43), width: 120, height: 46),
        entry.value,
      );
    }
    for (var i = 0; i < diagram.edges.length; i++) {
      final edge = diagram.edges[i];
      final from = positions[edge.from]!;
      final to = positions[edge.to]!;
      final y = 105.0 + 70 * i;
      if (from == to) {
        _arrow(canvas, [
          Offset(from, y),
          Offset(from + 50, y),
          Offset(from + 50, y + 24),
          Offset(from, y + 24),
        ], edge);
        _label(canvas, edge.label, Offset(from + 27, y - 16), width: 136);
      } else {
        _arrow(canvas, [Offset(from, y), Offset(to, y)], edge);
        _label(
          canvas,
          edge.label,
          Offset((from + to) / 2, y - 17),
          width: math.min(260.0, (from - to).abs() - 12),
        );
      }
    }
  }

  void _node(Canvas canvas, Rect rect, _DiagramNode node) {
    final shape = node.shape;
    if (shape == _NodeShape.initial || shape == _NodeShape.terminal) {
      final dot = Paint()..color = colors.primary;
      if (shape == _NodeShape.terminal) {
        canvas.drawCircle(
          rect.center,
          11,
          Paint()
            ..color = colors.primary
            ..strokeWidth = 1.8
            ..style = PaintingStyle.stroke,
        );
      }
      canvas.drawCircle(rect.center, shape == _NodeShape.initial ? 10 : 7, dot);
      return;
    }
    final path = switch (shape) {
      _NodeShape.circle => Path()..addOval(rect),
      _NodeShape.diamond =>
        Path()..addPolygon([
          rect.topCenter,
          rect.centerRight,
          rect.bottomCenter,
          rect.centerLeft,
        ], true),
      _ =>
        Path()..addRRect(
          RRect.fromRectAndRadius(
            rect,
            Radius.circular(shape == _NodeShape.rounded ? 20 : 5),
          ),
        ),
    };
    canvas.drawPath(path, Paint()..color = colors.primaryContainer);
    canvas.drawPath(
      path,
      Paint()
        ..color = colors.primary
        ..strokeWidth = 1.4
        ..style = PaintingStyle.stroke,
    );
    _label(
      canvas,
      node.label,
      rect.center,
      width: rect.width * (shape == _NodeShape.diamond ? 0.64 : 0.86),
      color: colors.onPrimaryContainer,
    );
  }

  void _label(
    Canvas canvas,
    String text,
    Offset center, {
    required double width,
    bool background = false,
    Color? color,
  }) {
    final painter = TextPainter(
      text: TextSpan(
        text: text,
        style: TextStyle(
          color: color ?? colors.onSurface,
          fontSize: 13,
          height: 1.15,
        ),
      ),
      textDirection: textDirection,
      textAlign: TextAlign.center,
      maxLines: 2,
      ellipsis: '…',
    )..layout(maxWidth: width);
    final origin = center - Offset(painter.width / 2, painter.height / 2);
    if (background) {
      final box = (origin & painter.size).inflate(3);
      canvas.drawRRect(
        RRect.fromRectAndRadius(box, const Radius.circular(3)),
        Paint()..color = colors.surface,
      );
    }
    painter.paint(canvas, origin);
    painter.dispose();
  }

  void _arrow(Canvas canvas, List<Offset> points, _DiagramEdge edge) {
    final paint = Paint()
      ..color = colors.onSurfaceVariant
      ..strokeWidth = edge.thick ? 2.8 : 1.5;
    for (var i = 1; i < points.length; i++) {
      _line(canvas, points[i - 1], points[i], paint, dashed: edge.dashed);
    }
    if (edge.head == _ArrowHead.none) return;
    final tip = points.last;
    final segment = tip - points[points.length - 2];
    if (segment.distance == 0) return;
    final direction = segment / segment.distance;
    final side = Offset(-direction.dy, direction.dx) * 4;
    final base = tip - direction * 9;
    if (edge.head == _ArrowHead.cross) {
      final center = tip - direction * 4;
      final diagonal = direction * 4;
      canvas.drawLine(
        center - diagonal - side,
        center + diagonal + side,
        paint,
      );
      canvas.drawLine(
        center + diagonal - side,
        center - diagonal + side,
        paint,
      );
    } else if (edge.head == _ArrowHead.open) {
      canvas.drawLine(base + side, tip, paint);
      canvas.drawLine(base - side, tip, paint);
    } else {
      canvas.drawPath(
        Path()..addPolygon([base + side, tip, base - side], true),
        paint,
      );
    }
  }

  void _line(
    Canvas canvas,
    Offset from,
    Offset to,
    Paint paint, {
    required bool dashed,
  }) {
    if (!dashed) {
      canvas.drawLine(from, to, paint);
      return;
    }
    final segment = to - from;
    final length = segment.distance;
    for (var start = 0.0; start < length; start += 9) {
      canvas.drawLine(
        from + segment * (start / length),
        from + segment * (math.min(length, start + 5) / length),
        paint,
      );
    }
  }

  @override
  bool shouldRepaint(covariant _DiagramPainter oldDelegate) =>
      oldDelegate.drawing != drawing ||
      oldDelegate.colors != colors ||
      oldDelegate.textDirection != textDirection;
}

class _MermaidPreview extends StatefulWidget {
  const _MermaidPreview({
    super.key,
    required this.source,
    required this.diagram,
    required this.codeStyle,
  });

  final String source;
  final _Diagram? diagram;
  final TextStyle? codeStyle;

  @override
  State<_MermaidPreview> createState() => _MermaidPreviewState();
}

class _MermaidPreviewState extends State<_MermaidPreview> {
  late bool _showSource = widget.diagram == null;
  bool? _copySucceeded;
  late final _DiagramDrawing? _drawing = widget.diagram == null
      ? null
      : _DiagramDrawing(widget.diagram!);

  Future<void> _copySource() async {
    var copied = true;
    try {
      await Clipboard.setData(ClipboardData(text: widget.source));
    } on PlatformException {
      copied = false;
    }
    if (mounted) setState(() => _copySucceeded = copied);
  }

  @override
  Widget build(BuildContext context) {
    final drawing = _drawing;
    return Padding(
      padding: const EdgeInsets.all(8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          if (drawing != null)
            SizedBox(
              width: math.min(drawing.size.width, 560),
              height: math.min(drawing.size.height, 240),
              child: FittedBox(
                fit: BoxFit.scaleDown,
                child: _DiagramCanvas(drawing),
              ),
            )
          else
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 6),
              child: Text(
                context.tr(
                  '此 Mermaid 图表无法预览',
                  'This Mermaid diagram cannot be previewed',
                ),
              ),
            ),
          Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              if (drawing != null) ...[
                IconButton(
                  tooltip: context.tr(
                    '放大查看 Mermaid 图表',
                    'Open Mermaid diagram',
                  ),
                  onPressed: () => showDialog<void>(
                    context: context,
                    builder: (context) => _DiagramViewer(drawing),
                  ),
                  icon: const Icon(Icons.zoom_out_map),
                ),
                TextButton(
                  onPressed: () => setState(() => _showSource = !_showSource),
                  child: Text(
                    _showSource
                        ? context.tr('隐藏源码', 'Hide source')
                        : context.tr('查看源码', 'View source'),
                  ),
                ),
              ],
              IconButton(
                tooltip: context.tr('复制 Mermaid 源码', 'Copy Mermaid source'),
                onPressed: _copySource,
                icon: const Icon(Icons.copy),
              ),
              if (_copySucceeded case final copied?)
                Semantics(
                  liveRegion: true,
                  child: Text(
                    copied
                        ? context.tr('已复制 Mermaid 源码', 'Mermaid source copied')
                        : context.tr(
                            '无法复制 Mermaid 源码',
                            'Could not copy Mermaid source',
                          ),
                  ),
                ),
            ],
          ),
          if (_showSource)
            ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 300),
              child: SingleChildScrollView(
                child: SingleChildScrollView(
                  scrollDirection: Axis.horizontal,
                  padding: const EdgeInsets.all(8),
                  child: SelectableText(widget.source, style: widget.codeStyle),
                ),
              ),
            ),
        ],
      ),
    );
  }
}

class _DiagramCanvas extends StatelessWidget {
  const _DiagramCanvas(this.drawing);

  final _DiagramDrawing drawing;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final description = drawing.description(context);
    return Semantics(
      image: true,
      label: context.tr(
        'Mermaid 图表。$description',
        'Mermaid diagram. $description',
      ),
      child: ColoredBox(
        color: colors.surface,
        child: CustomPaint(
          size: drawing.size,
          painter: _DiagramPainter(drawing, colors, Directionality.of(context)),
        ),
      ),
    );
  }
}

class _DiagramViewer extends StatefulWidget {
  const _DiagramViewer(this.drawing);

  final _DiagramDrawing drawing;

  @override
  State<_DiagramViewer> createState() => _DiagramViewerState();
}

class _DiagramViewerState extends State<_DiagramViewer> {
  static const _maxScale = 8.0;
  final _transform = TransformationController();
  final _viewport = GlobalKey();

  @override
  void dispose() {
    _transform.dispose();
    super.dispose();
  }

  void _zoom(double multiplier) {
    final viewport = _viewport.currentContext?.findRenderObject();
    if (viewport is! RenderBox) return;
    final current = _transform.value.getMaxScaleOnAxis();
    final next = (current * multiplier).clamp(1.0, _maxScale);
    if (next == 1) {
      _transform.value = Matrix4.identity();
      return;
    }
    final center = viewport.size.center(Offset.zero);
    final sceneCenter = _transform.toScene(center);
    final translation = center - sceneCenter * next;
    _transform.value = Matrix4.diagonal3Values(next, next, next)
      ..setTranslationRaw(translation.dx, translation.dy, 0);
  }

  @override
  Widget build(BuildContext context) => Dialog.fullscreen(
    child: Scaffold(
      appBar: AppBar(
        title: Text(context.tr('Mermaid 图表', 'Mermaid diagram')),
        leading: const CloseButton(),
        actions: [
          IconButton(
            tooltip: context.tr('缩小图表', 'Zoom out'),
            onPressed: () => _zoom(0.8),
            icon: const Icon(Icons.remove),
          ),
          IconButton(
            tooltip: context.tr('放大图表', 'Zoom in'),
            onPressed: () => _zoom(1.25),
            icon: const Icon(Icons.add),
          ),
          IconButton(
            tooltip: context.tr('适应窗口', 'Fit to window'),
            onPressed: () => _transform.value = Matrix4.identity(),
            icon: const Icon(Icons.fit_screen),
          ),
        ],
      ),
      body: LayoutBuilder(
        builder: (context, constraints) => InteractiveViewer(
          key: _viewport,
          transformationController: _transform,
          minScale: 1,
          maxScale: _maxScale,
          child: SizedBox(
            width: constraints.maxWidth,
            height: constraints.maxHeight,
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: FittedBox(child: _DiagramCanvas(widget.drawing)),
            ),
          ),
        ),
      ),
    ),
  );
}
