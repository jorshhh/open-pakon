// A scan with its frame box: drag inside to move it, an edge or corner to resize it, the knob above it to
// turn it (straighten a crooked scan), outside to draw a new one. Free form: any size and shape.
import 'dart:math' as math;

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:shadcn_ui/shadcn_ui.dart';

import '../roll.dart';

/// Scan [index] whole, quickly inverted, at [px] (a placeholder while it loads).
class ScanImage extends StatelessWidget {
  const ScanImage({super.key, required this.roll, required this.index, required this.px, this.fit = BoxFit.contain});
  final Roll roll;
  final int index, px;
  final BoxFit fit;

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    return FutureBuilder<Uint8List>(
      future: roll.scanImage(index, px),
      builder: (context, snap) {
        if (snap.hasError) return Center(child: Text('${snap.error}', style: theme.textTheme.small.copyWith(color: theme.colorScheme.destructive)));
        if (!snap.hasData) return Center(child: SizedBox(width: 48, child: ShadProgress(minHeight: 2, color: theme.colorScheme.muted)));
        return Image.memory(snap.data!, fit: fit, gaplessPlayback: true, filterQuality: FilterQuality.medium);
      },
    );
  }
}

/// A box in pixels on a picture: its centre, half sizes and turn (radians, clockwise).
class _Px {
  const _Px(this.c, this.hw, this.hh, this.a);
  final Offset c;
  final double hw, hh, a;

  factory _Px.of(Box b, Size s) => _Px(Offset(b.rect.center.dx * s.width, b.rect.center.dy * s.height), b.rect.width * s.width / 2, b.rect.height * s.height / 2, b.angle * math.pi / 180);

  Box toBox(Size s) {
    final r = Rect.fromCenter(center: Offset(c.dx / s.width, c.dy / s.height), width: 2 * hw / s.width, height: 2 * hh / s.height);
    return Box(r, double.parse((a * 180 / math.pi).toStringAsFixed(2)));
  }

  /// [v] (a vector on the picture) in the box's own axes, and back.
  Offset toLocal(Offset v) => Offset(v.dx * math.cos(a) + v.dy * math.sin(a), -v.dx * math.sin(a) + v.dy * math.cos(a));
  Offset toPicture(Offset v) => Offset(v.dx * math.cos(a) - v.dy * math.sin(a), v.dx * math.sin(a) + v.dy * math.cos(a));

  List<Offset> get corners => [for (final (x, y) in [(-1, -1), (1, -1), (1, 1), (-1, 1)]) c + toPicture(Offset(x * hw, y * hh))];

  /// Where the turning knob sits: above the top edge's middle.
  Offset get knob => c + toPicture(Offset(0, -hh - 26));
}

/// The box drawn over a scan, the outside dimmed; [handles] for the editor; dashed inside it, the part that
/// is measured when [inset] (a share of each side) is left out.
class BoxOverlay extends CustomPainter {
  BoxOverlay(this.box, this.colour, {this.dim = 0.55, this.handles = false, this.grid = false, this.inset = 0});
  final Box box;
  final Color colour;
  final double dim;
  final bool handles;
  final double inset;

  /// A fine grid inside, to line the picture up while turning.
  final bool grid;

  @override
  void paint(Canvas canvas, Size size) {
    final p = _Px.of(box, size);
    final corners = p.corners;
    final outline = Path()..addPolygon(corners, true);
    canvas.drawPath(
      Path()
        ..fillType = PathFillType.evenOdd
        ..addRect(Offset.zero & size)
        ..addPath(outline, Offset.zero),
      Paint()..color = Color.fromRGBO(0, 0, 0, dim),
    );
    canvas.drawPath(outline, Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = handles ? 1.5 : 1.2
      ..color = colour);
    if (inset > 0) _dashed(canvas, _Px(p.c, p.hw * (1 - 2 * inset), p.hh * (1 - 2 * inset), p.a).corners);
    if (!handles) return;
    // thirds, or a fine grid while turning
    final n = grid ? 8 : 3;
    final guide = Paint()
      ..color = colour.withValues(alpha: grid ? 0.3 : 0.22)
      ..strokeWidth = 1;
    for (var k = 1; k < n; k++) {
      final t = -1 + 2 * k / n;
      canvas.drawLine(p.c + p.toPicture(Offset(t * p.hw, -p.hh)), p.c + p.toPicture(Offset(t * p.hw, p.hh)), guide);
      canvas.drawLine(p.c + p.toPicture(Offset(-p.hw, t * p.hh)), p.c + p.toPicture(Offset(p.hw, t * p.hh)), guide);
    }
    final fill = Paint()..color = colour;
    for (final q in corners) {
      canvas.drawCircle(q, 5, fill);
    }
    for (final (x, y) in [(-1, 0), (1, 0), (0, -1), (0, 1)]) {
      canvas.drawCircle(p.c + p.toPicture(Offset(x * p.hw, y * p.hh)), 4, fill);
    }
    // the turning knob on its stem
    final top = p.c + p.toPicture(Offset(0, -p.hh));
    canvas.drawLine(top, p.knob, Paint()
      ..color = colour
      ..strokeWidth = 1.2);
    canvas.drawCircle(p.knob, 7, Paint()..color = const Color(0xFF09090B));
    canvas.drawCircle(p.knob, 7, Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.5
      ..color = colour);
  }

  /// The closed outline through [corners], dashed.
  void _dashed(Canvas canvas, List<Offset> corners) {
    final paint = Paint()
      ..color = colour.withValues(alpha: 0.9)
      ..strokeWidth = 1.2;
    const dash = 6.0, gap = 4.0;
    for (var k = 0; k < corners.length; k++) {
      final a = corners[k], b = corners[(k + 1) % corners.length];
      final len = (b - a).distance;
      if (len == 0) continue;
      final dir = (b - a) / len;
      for (var t = 0.0; t < len; t += dash + gap) {
        canvas.drawLine(a + dir * t, a + dir * math.min(t + dash, len), paint);
      }
    }
  }

  @override
  bool shouldRepaint(BoxOverlay old) =>
      old.box != box || old.colour != colour || old.dim != dim || old.handles != handles || old.grid != grid || old.inset != inset;
}

/// Which parts of the box a drag moves.
class _Grip {
  const _Grip({this.l = false, this.t = false, this.r = false, this.b = false, this.turn = false});
  final bool l, t, r, b, turn;
  static const move = _Grip(l: true, t: true, r: true, b: true);
  bool get isMove => l && t && r && b;

  /// The cursor for this grip on a box turned by [a] (radians): the resize arrows follow the turn.
  MouseCursor cursor(double a) {
    if (turn) return SystemMouseCursors.grab;
    if (isMove) return SystemMouseCursors.move;
    // the drag direction in the box's axes, turned onto the picture, picks the nearest arrow
    final dx = (r ? 1 : 0) - (l ? 1 : 0), dy = (b ? 1 : 0) - (t ? 1 : 0);
    if (dx == 0 && dy == 0) return SystemMouseCursors.precise;
    final dir = (math.atan2(dy.toDouble(), dx.toDouble()) + a) % math.pi; // 0..π, an axis
    final k = ((dir / (math.pi / 4)).round()) % 4;
    return const [SystemMouseCursors.resizeLeftRight, SystemMouseCursors.resizeUpLeftDownRight, SystemMouseCursors.resizeUpDown, SystemMouseCursors.resizeUpRightDownLeft][k];
  }
}

class BoxEditor extends StatefulWidget {
  const BoxEditor({super.key, required this.roll, required this.index});
  final Roll roll;
  final int index;

  @override
  State<BoxEditor> createState() => _BoxEditorState();
}

class _BoxEditorState extends State<BoxEditor> {
  /// The box while dragging (committed to the roll at the end).
  Box? _live;
  _Grip? _grip;
  MouseCursor _cursor = SystemMouseCursors.precise;

  // the drag's start: the pointer, the box (pixels), and its edges in its own axes about `_c0`
  Offset _from = Offset.zero;
  _Px _start = const _Px(Offset.zero, 0, 0, 0);
  Offset _c0 = Offset.zero;
  double _l = 0, _t = 0, _r = 0, _b = 0;

  static const _reach = 10.0, _minPx = 24.0;

  Box get _box => _live ?? widget.roll.boxes[widget.index];


  /// What a pointer at [p] (pixels) on a picture of [size] would grab.
  _Grip? _hit(Offset p, Size size) {
    final px = _Px.of(_box, size);
    if ((p - px.knob).distance <= 12) return const _Grip(turn: true);
    final q = px.toLocal(p - px.c);
    final inY = q.dy.abs() <= px.hh + _reach, inX = q.dx.abs() <= px.hw + _reach;
    final l = inY && (q.dx + px.hw).abs() <= _reach, r = inY && (q.dx - px.hw).abs() <= _reach;
    final t = inX && (q.dy + px.hh).abs() <= _reach, b = inX && (q.dy - px.hh).abs() <= _reach;
    if (l || r || t || b) return _Grip(l: l, t: t, r: r, b: b);
    if (q.dx.abs() < px.hw && q.dy.abs() < px.hh) return _Grip.move;
    return null; // outside: draws a new box
  }

  void _down(Offset p, Size size) {
    _from = p;
    _start = _Px.of(_box, size);
    _grip = _hit(p, size);
    if (_grip == null) {
      // a new box from here, at the current turn
      _c0 = p;
      _l = _r = _t = _b = 0;
      _grip = const _Grip(r: true, b: true);
    } else {
      _c0 = _start.c;
      _l = -_start.hw;
      _t = -_start.hh;
      _r = _start.hw;
      _b = _start.hh;
    }
  }

  void _drag(Offset p, Size size) {
    final g = _grip;
    if (g == null) return;
    final s = _start;
    _Px next;
    if (g.turn) {
      final a0 = math.atan2(_from.dy - s.c.dy, _from.dx - s.c.dx), a1 = math.atan2(p.dy - s.c.dy, p.dx - s.c.dx);
      // whole and half degrees catch, so straight is easy to find again
      final deg = (s.a + (a1 - a0)) * 180 / math.pi;
      final near = (deg * 2).roundToDouble() / 2;
      final a = ((deg - near).abs() < 0.15 ? near : deg).clamp(-45.0, 45.0) * math.pi / 180;
      next = _Px(s.c, s.hw, s.hh, a);
    } else if (g.isMove) {
      final c = s.c + (p - _from);
      next = _Px(Offset(c.dx.clamp(0, size.width), c.dy.clamp(0, size.height)), s.hw, s.hh, s.a);
    } else {
      final d = s.toLocal(p - _from);
      var (l, t, r, b) = (_l, _t, _r, _b);
      if (g.l) l += d.dx;
      if (g.r) r += d.dx;
      if (g.t) t += d.dy;
      if (g.b) b += d.dy;
      // dragged past the opposite edge: the box flips over
      final (x0, x1, y0, y1) = (math.min(l, r), math.max(l, r), math.min(t, b), math.max(t, b));
      final c = _c0 + s.toPicture(Offset((x0 + x1) / 2, (y0 + y1) / 2));
      next = _Px(c, math.max((x1 - x0) / 2, _minPx / 2), math.max((y1 - y0) / 2, _minPx / 2), s.a);
    }
    setState(() => _live = next.toBox(size));
  }

  void _up() {
    final b = _live;
    _live = null;
    _grip = null;
    if (b != null) widget.roll.setBox(widget.index, b);
    setState(() {});
  }

  /// Room around the picture that still takes the pointer (the knob of a box at the top edge sits there).
  static const _margin = 36.0;

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final scan = widget.roll.scans[widget.index];
    return LayoutBuilder(builder: (context, c) {
      final dpr = MediaQuery.devicePixelRatioOf(context);
      final px = ((c.maxWidth > c.maxHeight ? c.maxWidth : c.maxHeight) * dpr / 600).ceil() * 600;
      // the picture fitted inside the margin
      final room = Size(math.max(c.maxWidth - 2 * _margin, 50), math.max(c.maxHeight - 2 * _margin, 50));
      final size = room.width / room.height > scan.aspect ? Size(room.height * scan.aspect, room.height) : Size(room.width, room.width / scan.aspect);
      const m = Offset(_margin, _margin);
      final a = _box.angle * math.pi / 180;
      return Center(
        child: MouseRegion(
          cursor: _grip?.cursor(a) ?? _cursor,
          onHover: (e) {
            final cur = _hit(e.localPosition - m, size)?.cursor(a) ?? SystemMouseCursors.precise;
            if (cur != _cursor) setState(() => _cursor = cur);
          },
          child: GestureDetector(
            behavior: HitTestBehavior.opaque,
            onPanStart: (d) => _down(d.localPosition - m, size),
            onPanUpdate: (d) => _drag(d.localPosition - m, size),
            onPanEnd: (_) => _up(),
            onPanCancel: _up,
            child: Padding(
              padding: const EdgeInsets.all(_margin),
              child: SizedBox.fromSize(
                size: size,
                child: Stack(fit: StackFit.expand, clipBehavior: Clip.none, children: [
                  ScanImage(roll: widget.roll, index: widget.index, px: px.clamp(600, 3000), fit: BoxFit.fill),
                  CustomPaint(painter: BoxOverlay(_box, theme.colorScheme.primary, handles: true, grid: _grip?.turn ?? false, inset: widget.roll.measureInset)),
                ]),
              ),
            ),
          ),
        ),
      );
    });
  }
}

