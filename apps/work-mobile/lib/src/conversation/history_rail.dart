import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/gestures.dart';
// Match the conversation's Material styling.
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:lucide_icons_flutter/lucide_icons_300.dart';

import '../work_language.dart';

typedef HistoryMark = ({Object id, String preview});

class ConversationHistoryRail extends StatefulWidget {
  const ConversationHistoryRail({
    super.key,
    required this.marks,
    required this.active,
    required this.followingLatest,
    required this.latestRevision,
    required this.onSelect,
    this.loadEarlier,
  });

  static const width = 42.0;

  final List<HistoryMark> marks;
  final Object? active;
  final bool followingLatest;
  final int latestRevision;
  final ValueChanged<HistoryMark> onSelect;
  final Future<void> Function()? loadEarlier;

  @override
  State<ConversationHistoryRail> createState() =>
      _ConversationHistoryRailState();
}

class _ConversationHistoryRailState extends State<ConversationHistoryRail> {
  static const _step = 24.0;
  static const _pageButtonHeight = 32.0;
  static const _holdDelay = Duration(milliseconds: 450);
  Object? _preview;
  int _offsetFromLatest = 0;
  int? _pointer;
  double _startY = 0;
  double _y = 0;
  bool _dragging = false;
  bool _held = false;
  bool _loading = false;
  bool _loadedAtEdge = false;
  bool _revealEarlier = false;
  Timer? _hold;
  Timer? _edge;

  @override
  void dispose() {
    _hold?.cancel();
    _edge?.cancel();
    super.dispose();
  }

  @override
  void didUpdateWidget(covariant ConversationHistoryRail oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_pointer == null &&
        ((!oldWidget.followingLatest && widget.followingLatest) ||
            oldWidget.latestRevision != widget.latestRevision)) {
      _offsetFromLatest = 0;
      _preview = null;
    }
    if (_revealEarlier && oldWidget.marks.isNotEmpty) {
      final first = oldWidget.marks.first.id;
      final prepended = widget.marks.indexWhere((mark) => mark.id == first);
      if (prepended > 0) {
        _offsetFromLatest += math.min(prepended, 10);
        _revealEarlier = false;
      }
    }
  }

  int _start(int slots) =>
      math.max(0, widget.marks.length - slots - _offsetFromLatest);
  int _count(int slots) => math.min(slots, widget.marks.length);

  void _point(double y, int slots) {
    final count = _count(slots);
    if (count == 0) return;
    final index = _start(slots) + (y / _step).floor().clamp(0, count - 1);
    final id = widget.marks[index].id;
    if (_preview != id) setState(() => _preview = id);
  }

  bool _shift(int amount, int slots) {
    final maximum = math.max(0, widget.marks.length - slots);
    final next = (_offsetFromLatest.clamp(0, maximum) + amount).clamp(
      0,
      maximum,
    );
    if (_offsetFromLatest == next) return false;
    setState(() => _offsetFromLatest = next);
    return true;
  }

  Future<void> _earlier() async {
    final load = widget.loadEarlier;
    if (_loading || load == null) return;
    setState(() {
      _loading = true;
      _revealEarlier = true;
    });
    try {
      await load();
    } finally {
      if (mounted) {
        setState(() => _loading = false);
        WidgetsBinding.instance.addPostFrameCallback(
          (_) => _revealEarlier = false,
        );
      }
    }
  }

  void _browseEarlier(int slots) {
    if (_shift(slots, slots)) {
      setState(() => _preview = null);
    } else {
      unawaited(_earlier());
    }
  }

  void _press(PointerDownEvent event, int slots) {
    if (_pointer != null || event.buttons != kPrimaryButton) return;
    _pointer = event.pointer;
    _startY = _y = event.localPosition.dy;
    _held = _dragging = _loadedAtEdge = false;
    _point(_y, slots);
    _hold = Timer(_holdDelay, () => _held = true);
  }

  void _move(PointerMoveEvent event, int slots) {
    if (_pointer != event.pointer) return;
    _y = event.localPosition.dy;
    if (!_dragging && (_y - _startY).abs() < 5) return;
    _dragging = true;
    _point(_y, slots);
    _edge ??= Timer.periodic(const Duration(milliseconds: 125), (_) {
      final height = _count(slots) * _step;
      if (height == 0) return;
      if (_y < _step / 2 && _y < _startY) {
        if (!_shift(1, slots) && !_loadedAtEdge && widget.loadEarlier != null) {
          _loadedAtEdge = true;
          unawaited(_earlier());
        }
      } else if (_y > height - _step / 2 && _y > _startY) {
        _shift(-1, slots);
      }
      _point(_y, slots);
    });
  }

  void _release(PointerEvent event, int slots, {required bool cancelled}) {
    if (_pointer != event.pointer) return;
    if (_dragging && !cancelled) _point(event.localPosition.dy, slots);
    final selected = !cancelled && (_dragging || !_held)
        ? widget.marks.where((mark) => mark.id == _preview).firstOrNull
        : null;
    _pointer = null;
    _hold?.cancel();
    _edge?.cancel();
    _edge = null;
    setState(() => _preview = null);
    if (selected != null) widget.onSelect(selected);
  }

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, bounds) {
      final hasEarlier = widget.loadEarlier != null;
      final available = bounds.maxHeight - 12;
      final pageHeight =
          hasEarlier ||
              widget.marks.length * _step > available ||
              widget.marks.length > 10
          ? _pageButtonHeight
          : 0.0;
      final slots = ((bounds.maxHeight - pageHeight - 12) / _step)
          .floor()
          .clamp(0, 10);
      final count = _count(slots);
      if (slots == 0 || (count == 0 && !hasEarlier)) {
        return const SizedBox.shrink();
      }
      final start = _start(slots);
      final end = start + count;
      final showEarlier = pageHeight > 0 || start > 0;
      final canGoEarlier = hasEarlier || start > 0;
      final buttonHeight = showEarlier ? _pageButtonHeight : 0.0;
      final top = (bounds.maxHeight - count * _step - buttonHeight) / 2;
      final marks = widget.marks.sublist(start, end);
      final previewIndex = marks.indexWhere((mark) => mark.id == _preview);
      final colors = Theme.of(context).colorScheme;
      return Stack(
        children: [
          PositionedDirectional(
            start: 0,
            top: top,
            width: ConversationHistoryRail.width,
            child: Column(
              children: [
                if (showEarlier)
                  SizedBox(
                    height: _pageButtonHeight,
                    child: IconButton(
                      padding: EdgeInsets.zero,
                      tooltip: context.tr('更早的提问', 'Earlier questions'),
                      onPressed: _loading || !canGoEarlier
                          ? null
                          : () => _browseEarlier(slots),
                      icon: Icon(
                        _loading
                            ? LucideIcons300.ellipsis
                            : LucideIcons300.chevronUp,
                        size: 16,
                      ),
                    ),
                  ),
                if (count > 0)
                  Listener(
                    key: const ValueKey('conversation-history-marks'),
                    behavior: HitTestBehavior.opaque,
                    onPointerDown: (event) => _press(event, slots),
                    onPointerMove: (event) => _move(event, slots),
                    onPointerUp: (event) =>
                        _release(event, slots, cancelled: false),
                    onPointerCancel: (event) =>
                        _release(event, slots, cancelled: true),
                    onPointerSignal: (event) {
                      if (event is! PointerScrollEvent ||
                          event.scrollDelta.dy == 0 ||
                          _pointer != null) {
                        return;
                      }
                      final earlier = event.scrollDelta.dy < 0;
                      if (!_shift(earlier ? 1 : -1, slots) && earlier) {
                        unawaited(_earlier());
                      }
                      _point(event.localPosition.dy, slots);
                    },
                    child: Column(
                      children: [
                        for (final mark in marks) _mark(context, mark),
                      ],
                    ),
                  ),
              ],
            ),
          ),
          if (previewIndex >= 0 && bounds.maxWidth > 100)
            PositionedDirectional(
              start: ConversationHistoryRail.width,
              top: (top + buttonHeight + previewIndex * _step - 22).clamp(
                4.0,
                math.max(4.0, bounds.maxHeight - 94),
              ),
              width: math.min(
                240,
                bounds.maxWidth - ConversationHistoryRail.width - 12,
              ),
              child: IgnorePointer(
                child: Material(
                  color: colors.surface,
                  elevation: 4,
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(8),
                    side: BorderSide(color: colors.outlineVariant),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 11,
                      vertical: 9,
                    ),
                    child: Text(
                      marks[previewIndex].preview,
                      key: const ValueKey('conversation-history-preview'),
                      maxLines: bounds.maxHeight < 140 ? 2 : 3,
                      overflow: TextOverflow.ellipsis,
                      style: Theme.of(context).textTheme.bodySmall,
                    ),
                  ),
                ),
              ),
            ),
        ],
      );
    },
  );

  Widget _mark(BuildContext context, HistoryMark mark) {
    final selected = mark.id == widget.active;
    final highlighted = selected || mark.id == _preview;
    final colors = Theme.of(context).colorScheme;
    return MouseRegion(
      cursor: SystemMouseCursors.resizeUpDown,
      onEnter: (_) {
        if (_pointer == null) setState(() => _preview = mark.id);
      },
      onExit: (_) {
        if (_pointer == null && _preview == mark.id) {
          setState(() => _preview = null);
        }
      },
      child: Semantics(
        button: true,
        selected: selected,
        label: mark.preview,
        onTap: () => widget.onSelect(mark),
        child: FocusableActionDetector(
          onFocusChange: (focused) {
            if (_pointer == null && (focused || _preview == mark.id)) {
              setState(() => _preview = focused ? mark.id : null);
            }
          },
          actions: {
            ActivateIntent: CallbackAction<ActivateIntent>(
              onInvoke: (_) => widget.onSelect(mark),
            ),
          },
          child: SizedBox(
            key: ValueKey(('history-mark', mark.id)),
            width: ConversationHistoryRail.width,
            height: _step,
            child: Center(
              child: Container(
                width: highlighted ? 19 : 12,
                height: highlighted ? 3 : 2,
                decoration: BoxDecoration(
                  color: highlighted ? colors.onSurface : colors.outline,
                  borderRadius: BorderRadius.circular(2),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
