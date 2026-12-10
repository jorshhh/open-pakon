// The four steps: Open, Frames, Adjust, Export. Each is a stage (the picture or the roll) with a side panel
// at the right; Frames and Adjust have the roll along the bottom. Labels are short: the longer explanation
// sits behind an "i", the keys in the bottom bar.
import 'dart:io';
import 'dart:math' as math;

import 'package:file_selector/file_selector.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:shadcn_ui/shadcn_ui.dart';

import '../edit.dart';
import '../native.dart' as native;
import '../roll.dart';
import 'adjust_panel.dart';
import 'box_editor.dart';
import 'common.dart';
import 'filmstrip.dart';
import 'preview.dart';

Future<void> pickFolder(Roll roll) async {
  final d = await getDirectoryPath(confirmButtonText: 'Open', initialDirectory: roll.folder);
  if (d != null) await roll.open(d);
}

/// The keys each step answers to, for the bottom bar.
List<Hint> stepHints(Roll roll) => switch (roll.isOpen ? roll.step : Step.open) {
      Step.open => const [],
      Step.frames => const [
          Hint(['←', '→'], 'frame'),
          Hint(['⌥', 'Arrows'], 'move'),
          Hint([mod, 'Arrows'], 'size'),
          Hint(['[', ']'], 'straighten'),
          Hint(['⇧'], '×10'),
          Hint(['A'], 'reset'),
          Hint([mod, 'C', 'V'], 'copy box'),
          Hint(['0'], 'level'),
          Hint(['Home', 'End'], 'first, last'),
        ],
      Step.adjust => const [
          Hint(['←', '→'], 'frame'),
          Hint(['R', 'G', 'B'], 'colour'),
          Hint(['D', 'C', 'S'], 'density, contrast, saturation'),
          Hint(['⇧'], 'less'),
          Hint(['⌥'], '×5'),
          Hint(['W'], 'pick grey'),
          Hint(['Space'], 'grid'),
          Hint(['\\'], 'original'),
          Hint(['0'], 'reset'),
          Hint(['[', ']'], 'turn'),
          Hint(['H', 'V'], 'mirror'),
          Hint(['⇧', '←', '→'], 'pick a run'),
          Hint(['⇧', 'Click'], 'a run'),
          Hint([mod, 'Click'], 'one more'),
          Hint([mod, 'A'], 'all'),
          Hint([mod, 'C', 'V'], 'copy colour'),
          Hint(['Home', 'End'], 'first, last'),
          Hint(['Esc'], 'cancel picking'),
        ],
      Step.export => const [
          Hint(['Click'], 'include or skip'),
          Hint([mod, 'A'], 'all'),
        ],
    };

/// The side panel at the right of a step.
class _Side extends StatelessWidget {
  const _Side({required this.children});
  final List<Widget> children;
  @override
  Widget build(BuildContext context) {
    final cs = ShadTheme.of(context).colorScheme;
    return Container(
      width: 320,
      height: double.infinity,
      alignment: Alignment.topCenter,
      decoration: BoxDecoration(color: cs.card, border: Border(left: BorderSide(color: cs.border))),
      // fits a normal window; scrolls only when the window is very short
      child: SingleChildScrollView(child: Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: children)),
    );
  }
}

class _Stage extends StatelessWidget {
  const _Stage({required this.child, this.padding = 20});
  final Widget child;
  final double padding;
  @override
  Widget build(BuildContext context) => Container(color: const Color(0xFF050506), padding: EdgeInsets.all(padding), child: child);
}

// ── 1 Open ──────────────────────────────────────────────────────────────────

class OpenStep extends StatelessWidget {
  const OpenStep({super.key, required this.roll});
  final Roll roll;

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final tt = theme.textTheme;
    final cs = theme.colorScheme;
    return Center(
      child: Column(mainAxisSize: MainAxisSize.min, children: [
        Container(
          width: 56,
          height: 56,
          decoration: BoxDecoration(color: cs.secondary, borderRadius: BorderRadius.circular(14), border: Border.all(color: cs.border)),
          child: Icon(LucideIcons.film, size: 24, color: cs.foreground),
        ),
        const SizedBox(height: 20),
        Row(mainAxisSize: MainAxisSize.min, children: [
          Text(roll.isOpen ? native.baseName(roll.folder!) : 'Open a roll', style: tt.h4),
          if (!roll.isOpen) ...[
            const SizedBox(width: 8),
            const InfoTip('A folder of colour negatives: camera photos of film (NEF, ARW, CR2, CR3, RAF, ORF, RW2, DNG…), '
                'another scanner\'s raw DNGs or 16-bit TIFFs, or a Pakon\'s planar RAWs. Each frame is found, inverted with the Pakon colour engine and balanced against the roll.'),
          ],
        ]),
        const SizedBox(height: 6),
        Text(roll.isOpen ? '${roll.scans.length} frames' : 'A folder of camera raws or scans', style: tt.muted),
        const SizedBox(height: 24),
        if (roll.isOpen)
          ShadButton.outline(leading: const Icon(LucideIcons.folderOpen, size: 16), onPressed: () => pickFolder(roll), child: const Text('Open another'))
        else
          ShadButton(size: ShadButtonSize.lg, leading: const Icon(LucideIcons.folderOpen, size: 18), onPressed: () => pickFolder(roll), child: const Text('Open folder')),
      ]),
    );
  }
}

// ── 2 Frames ────────────────────────────────────────────────────────────────

class FramesStep extends StatelessWidget {
  const FramesStep({super.key, required this.roll});
  final Roll roll;

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final cs = theme.colorScheme;
    final i = roll.selected, scan = roll.scans[i], b = roll.boxes[i];
    final moved = b != scan.found;
    final (bw, bh) = ((b.rect.width * scan.w).round(), (b.rect.height * scan.h).round());
    final anyMoved = [for (var k = 0; k < roll.scans.length; k++) roll.boxes[k] != roll.scans[k].found].any((m) => m);
    void tilt(double by) => roll.setAngle(b.angle + by);
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.arrowRight): () => roll.select(roll.selected + 1),
        const SingleActivator(LogicalKeyboardKey.arrowLeft): () => roll.select(roll.selected - 1),
        const SingleActivator(LogicalKeyboardKey.home): () => roll.select(0),
        const SingleActivator(LogicalKeyboardKey.end): () => roll.select(roll.scans.length - 1),
        // ⌥ + arrows move the box, ⌘ + arrows size it (→ wider, ↑ taller); with ⇧ ten steps
        for (final big in [false, true]) ...{
          SingleActivator(LogicalKeyboardKey.arrowLeft, alt: true, shift: big): () => roll.nudgeBox(dx: big ? -10 : -1),
          SingleActivator(LogicalKeyboardKey.arrowRight, alt: true, shift: big): () => roll.nudgeBox(dx: big ? 10 : 1),
          SingleActivator(LogicalKeyboardKey.arrowUp, alt: true, shift: big): () => roll.nudgeBox(dy: big ? -10 : -1),
          SingleActivator(LogicalKeyboardKey.arrowDown, alt: true, shift: big): () => roll.nudgeBox(dy: big ? 10 : 1),
          SingleActivator(LogicalKeyboardKey.arrowLeft, meta: true, shift: big): () => roll.nudgeBox(dw: big ? -10 : -1),
          SingleActivator(LogicalKeyboardKey.arrowRight, meta: true, shift: big): () => roll.nudgeBox(dw: big ? 10 : 1),
          SingleActivator(LogicalKeyboardKey.arrowUp, meta: true, shift: big): () => roll.nudgeBox(dh: big ? 10 : 1),
          SingleActivator(LogicalKeyboardKey.arrowDown, meta: true, shift: big): () => roll.nudgeBox(dh: big ? -10 : -1),
          SingleActivator(LogicalKeyboardKey.bracketLeft, shift: big): () => tilt(big ? -1 : -0.1),
          SingleActivator(LogicalKeyboardKey.bracketRight, shift: big): () => tilt(big ? 1 : 0.1),
        },
        const SingleActivator(LogicalKeyboardKey.digit0): () => roll.setAngle(0),
        const SingleActivator(LogicalKeyboardKey.keyA): roll.autoBox,
        const SingleActivator(LogicalKeyboardKey.keyC, meta: true): roll.copyBox,
        const SingleActivator(LogicalKeyboardKey.keyV, meta: true): roll.pasteBox,
      },
      child: Focus(
        autofocus: true,
        child: Column(children: [
          Expanded(
            child: Row(children: [
              Expanded(child: _Stage(child: BoxEditor(key: ValueKey('box-$i'), roll: roll, index: i))),
              _Side(children: [
                PanelGroup(
                  title: 'Frame ${i + 1}',
                  subtitle: scan.name,
                  info: const InfoTip('The box is found on each scan and turned with the film when the scan is crooked. '
                      'Drag inside it to move it, an edge or corner to resize it, the knob above it to turn it, or outside it to draw a new one.'),
                  trailing: [ShadBadge.outline(child: Text(moved ? 'Moved' : 'Auto'))],
                  children: [
                    PanelRow(label: 'Box', child: Text('$bw × $bh', style: theme.textTheme.small.copyWith(fontWeight: FontWeight.w400, fontFeatures: const [FontFeature.tabularFigures()]))),
                    const SizedBox(height: 4),
                    _Straighten(angle: b.angle, onChanged: roll.setAngle),
                    const SizedBox(height: 10),
                    Row(children: [
                      Expanded(
                        child: Tip('Copy this box ($mod C)', child: ShadButton.ghost(size: ShadButtonSize.sm, leading: const Icon(LucideIcons.copy, size: 15), onPressed: roll.copyBox, child: const Text('Copy'))),
                      ),
                      Expanded(
                        child: Tip(
                          'Put the copied box on this frame ($mod V)',
                          child: ShadButton.ghost(size: ShadButtonSize.sm, leading: const Icon(LucideIcons.clipboardPaste, size: 15), enabled: roll.copiedBox != null, onPressed: roll.pasteBox, child: const Text('Paste')),
                        ),
                      ),
                    ]),
                    const SizedBox(height: 4),
                    Tip(
                      'Back to the box found (A)',
                      child: ShadButton.outline(size: ShadButtonSize.sm, width: double.infinity, leading: const Icon(LucideIcons.scanLine, size: 15), enabled: moved, onPressed: roll.autoBox, child: const Text('Reset box')),
                    ),
                  ],
                ),
                PanelGroup(
                  title: 'All frames',
                  children: [
                    _MeasureInset(inset: roll.measureInset, onChanged: roll.setMeasureInset),
                    Text('Colour will be framed from the smaller box, please use it to avoid sprocket holes', style: theme.textTheme.muted.copyWith(fontSize: 12)),
                    const SizedBox(height: 8),
                    Row(children: [
                      Expanded(
                        child: Tip(
                          'This box, as it is, on every frame (scans shot on a copy stand that did not move)',
                          child: ShadButton.ghost(size: ShadButtonSize.sm, leading: const Icon(LucideIcons.copy, size: 15), onPressed: roll.boxToAll, child: const Text('This box on all')),
                        ),
                      ),
                      Expanded(
                        child: Tip(
                          'Every frame back to the box found',
                          child: ShadButton.ghost(size: ShadButtonSize.sm, leading: const Icon(LucideIcons.undo2, size: 15), enabled: anyMoved, onPressed: roll.autoAll, child: const Text('Reset all')),
                        ),
                      ),
                    ]),
                  ],
                ),
              ]),
            ]),
          ),
          SizedBox(
            height: 140,
            child: Filmstrip(
              roll: roll,
              onTap: roll.select,
              picture: (k) => Center(
                child: AspectRatio(
                  aspectRatio: roll.scans[k].aspect,
                  child: Stack(fit: StackFit.expand, children: [
                    ScanImage(roll: roll, index: k, px: 320, fit: BoxFit.fill),
                    CustomPaint(painter: BoxOverlay(roll.boxes[k], cs.primary, dim: 0.5, inset: roll.measureInset)),
                  ]),
                ),
              ),
              changed: (k) => roll.boxes[k] != roll.scans[k].found ? 'Box moved by hand' : null,
            ),
          ),
        ]),
      ),
    );
  }
}

/// The box's turn: a crooked scan straightened. ±15° on the slider, 0.1° a step; double-click the angle for 0.
class _Straighten extends StatefulWidget {
  const _Straighten({required this.angle, required this.onChanged});
  final double angle;
  final ValueChanged<double> onChanged;
  @override
  State<_Straighten> createState() => _StraightenState();
}

class _StraightenState extends State<_Straighten> {
  late final _c = ShadSliderController(initialValue: widget.angle.clamp(-15.0, 15.0));

  @override
  void didUpdateWidget(_Straighten old) {
    super.didUpdateWidget(old);
    final a = widget.angle.clamp(-15.0, 15.0);
    if ((_c.value - a).abs() > 0.001) _c.value = a;
  }

  @override
  void dispose() {
    _c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final cs = theme.colorScheme;
    final a = widget.angle;
    final text = theme.textTheme.small.copyWith(fontWeight: FontWeight.w400, fontFeatures: const [FontFeature.tabularFigures()]);
    Widget step(IconData icon, String tip, double d) => Tip(
          tip,
          child: ShadIconButton.ghost(width: 24, height: 24, iconSize: 13, icon: Icon(icon), onPressed: () => widget.onChanged(a + d)),
        );
    return SizedBox(
      height: 30,
      child: Row(children: [
        SizedBox(width: 76, child: Text('Straighten', style: text)),
        step(LucideIcons.rotateCcw, 'Turn left 0.1° ( [ , with Shift 1° )', -0.1),
        Expanded(
          child: ShadSlider(
            controller: _c,
            min: -15,
            max: 15,
            divisions: 300,
            trackHeight: 3,
            thumbRadius: 6,
            activeTrackColor: cs.mutedForeground,
            inactiveTrackColor: cs.muted,
            onChanged: (v) {
              final r = (v * 10).round() / 10;
              if (r != a) widget.onChanged(r);
            },
          ),
        ),
        step(LucideIcons.rotateCw, 'Turn right 0.1° ( ] , with Shift 1° )', 0.1),
        GestureDetector(
          onDoubleTap: () => widget.onChanged(0),
          child: Tip(
            'Double-click for 0°',
            child: SizedBox(
              width: 40,
              child: Text(a == 0 ? '0°' : '${a > 0 ? '+' : ''}${a.toStringAsFixed(1)}°', textAlign: TextAlign.right, style: text.copyWith(color: a == 0 ? cs.mutedForeground : cs.foreground)),
            ),
          ),
        ),
      ]),
    );
  }
}

/// The roll's measure inset: the share of each side of every box left out of what the colour is measured from
/// (the dashed box), 0 to 25 % in whole steps.
class _MeasureInset extends StatefulWidget {
  const _MeasureInset({required this.inset, required this.onChanged});
  final double inset;
  final ValueChanged<double> onChanged;
  @override
  State<_MeasureInset> createState() => _MeasureInsetState();
}

class _MeasureInsetState extends State<_MeasureInset> {
  late final _c = ShadSliderController(initialValue: widget.inset * 100);

  @override
  void didUpdateWidget(_MeasureInset old) {
    super.didUpdateWidget(old);
    final v = widget.inset * 100;
    if ((_c.value - v).abs() > 0.001) _c.value = v;
  }

  @override
  void dispose() {
    _c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final cs = theme.colorScheme;
    final pct = (widget.inset * 100).round();
    final text = theme.textTheme.small.copyWith(fontWeight: FontWeight.w400, fontFeatures: const [FontFeature.tabularFigures()]);
    return Tip(
      'Measure colour only inside the dashed box, so the sprockets in a box are ignored. Each side moves in by this much.',
      child: SizedBox(
        height: 30,
        child: Row(children: [
          SizedBox(width: 76, child: Text('Measure', style: text)),
          Expanded(
            child: ShadSlider(
              controller: _c,
              min: 0,
              max: 25,
              divisions: 25,
              trackHeight: 3,
              thumbRadius: 6,
              activeTrackColor: cs.mutedForeground,
              inactiveTrackColor: cs.muted,
              onChanged: (v) {
                final r = v.round();
                if (r != pct) widget.onChanged(r / 100);
              },
            ),
          ),
          GestureDetector(
            onDoubleTap: () => widget.onChanged(0),
            child: SizedBox(
              width: 40,
              child: Text(pct == 0 ? 'All' : '$pct%', textAlign: TextAlign.right, style: text.copyWith(color: pct == 0 ? cs.mutedForeground : cs.foreground)),
            ),
          ),
        ]),
      ),
    );
  }
}

// ── 3 Adjust ────────────────────────────────────────────────────────────────

/// The keys of [sliderKeys].
const _sliderKeys = [
  ('cr', LogicalKeyboardKey.keyR),
  ('mg', LogicalKeyboardKey.keyG),
  ('yb', LogicalKeyboardKey.keyB),
  ('dn', LogicalKeyboardKey.keyD),
  ('ct', LogicalKeyboardKey.keyC),
  ('sat', LogicalKeyboardKey.keyS),
];

class AdjustStep extends StatelessWidget {
  const AdjustStep({super.key, required this.roll});
  final Roll roll;

  void _tap(int i) => roll.pick(i, range: shiftHeld, toggle: modHeld);

  @override
  Widget build(BuildContext context) {
    final grid = roll.view == AdjustView.grid;
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.arrowRight): () => roll.select(roll.selected + 1),
        const SingleActivator(LogicalKeyboardKey.arrowLeft): () => roll.select(roll.selected - 1),
        const SingleActivator(LogicalKeyboardKey.arrowRight, shift: true): () => roll.pick(roll.selected + 1, range: true),
        const SingleActivator(LogicalKeyboardKey.arrowLeft, shift: true): () => roll.pick(roll.selected - 1, range: true),
        const SingleActivator(LogicalKeyboardKey.home): () => roll.select(0),
        const SingleActivator(LogicalKeyboardKey.end): () => roll.select(roll.scans.length - 1),
        const SingleActivator(LogicalKeyboardKey.keyA, meta: true): roll.pickAll,
        const SingleActivator(LogicalKeyboardKey.keyC, meta: true): roll.copyColour,
        const SingleActivator(LogicalKeyboardKey.keyV, meta: true): roll.pasteColour,
        // R G B D C S raise a slider, with ⇧ lower it; with ⌥ five clicks
        for (final (k, key) in _sliderKeys)
          for (final (shift, alt) in [(false, false), (true, false), (false, true), (true, true)])
            SingleActivator(key, shift: shift, alt: alt): () => roll.stepSlider(k, (shift ? -1 : 1) * (alt ? 5 : 1)),
        const SingleActivator(LogicalKeyboardKey.space): () => roll.setView(grid ? AdjustView.one : AdjustView.grid),
        const SingleActivator(LogicalKeyboardKey.backslash): () => roll.setOriginal(!roll.original),
        const SingleActivator(LogicalKeyboardKey.digit0): roll.reset,
        const SingleActivator(LogicalKeyboardKey.bracketLeft): () => roll.editPicked((x) => x.turned(270)),
        const SingleActivator(LogicalKeyboardKey.bracketRight): () => roll.editPicked((x) => x.turned(90)),
        const SingleActivator(LogicalKeyboardKey.keyH): () => roll.editPicked((x) => x.flipped(h: true)),
        const SingleActivator(LogicalKeyboardKey.keyV): () => roll.editPicked((x) => x.flipped(v: true)),
        const SingleActivator(LogicalKeyboardKey.keyW): () => roll.adjustable ? roll.setPicking(!roll.picking) : null,
        const SingleActivator(LogicalKeyboardKey.escape): () => roll.setPicking(false),
      },
      child: Focus(
        autofocus: true,
        child: Column(children: [
          Expanded(
            child: Row(children: [
              Expanded(
                child: Stack(children: [
                  Positioned.fill(
                    child: grid
                        ? _Stage(
                            padding: 12,
                            child: _RollGrid(
                              roll: roll,
                              onTap: _tap,
                              onDoubleTap: (i) {
                                roll.select(i);
                                roll.setView(AdjustView.one);
                              },
                              outlined: (i) => roll.picked.contains(i),
                              changed: (i) => roll.edits[i].hasColour ? 'Colour adjusted' : null,
                            ),
                          )
                        : _Stage(child: _OneFrame(roll: roll)),
                  ),
                  Positioned(top: 12, right: 12, child: _StageTools(roll: roll)),
                  if (!grid)
                    Positioned(
                      bottom: 12,
                      right: 12,
                      child: Tip(
                        'Hold to see the frame without its colour changes (\\ turns it on and off)',
                        child: Listener(
                          onPointerDown: (_) => roll.setOriginal(true),
                          onPointerUp: (_) => roll.setOriginal(false),
                          onPointerCancel: (_) => roll.setOriginal(false),
                          child: roll.original
                              ? ShadButton(size: ShadButtonSize.sm, leading: const Icon(LucideIcons.eye, size: 15), onPressed: () {}, child: const Text('Original'))
                              : ShadButton.secondary(size: ShadButtonSize.sm, leading: const Icon(LucideIcons.eye, size: 15), onPressed: () {}, child: const Text('Original')),
                        ),
                      ),
                    ),
                ]),
              ),
              _Side(children: [AdjustPanel(roll: roll)]),
            ]),
          ),
          if (!grid)
            SizedBox(
              height: 140,
              child: Filmstrip(
                roll: roll,
                onTap: _tap,
                marked: (k) => roll.picked.contains(k),
                picture: (k) => FramePreview(roll: roll, frame: k, edit: roll.edits[k], px: 360),
                changed: (k) => roll.edits[k].hasColour ? 'Colour adjusted' : null,
              ),
            ),
        ]),
      ),
    );
  }
}

/// The current frame large, zoomable; the picker's clicks land on it.
class _OneFrame extends StatelessWidget {
  const _OneFrame({required this.roll});
  final Roll roll;

  @override
  Widget build(BuildContext context) {
    final e = roll.edit;
    final shown = roll.original ? Edit(rotate: e.rotate, flipH: e.flipH, flipV: e.flipV) : e;
    return LayoutBuilder(builder: (context, c) {
      final dpr = MediaQuery.devicePixelRatioOf(context);
      // the long side wanted, in steps so a window resize does not render every size
      final px = ((math.max(c.maxWidth, c.maxHeight) * dpr / 500).ceil() * 500).clamp(500, 3000);
      return InteractiveViewer(
        maxScale: 4,
        panEnabled: !roll.picking,
        child: Center(
          child: FramePreview(
            roll: roll,
            frame: roll.selected,
            edit: shown,
            px: px,
            sharpened: true,
            urgent: true,
            onPick: roll.picking ? (p) => roll.pickNeutral(p.dx, p.dy) : null,
          ),
        ),
      );
    });
  }
}

/// The picture's tools: turn and mirror the picked frames; one frame large, or the whole roll.
class _StageTools extends StatelessWidget {
  const _StageTools({required this.roll});
  final Roll roll;

  @override
  Widget build(BuildContext context) {
    final cs = ShadTheme.of(context).colorScheme;
    return Container(
      padding: const EdgeInsets.all(2),
      decoration: BoxDecoration(color: cs.card.withValues(alpha: 0.9), borderRadius: BorderRadius.circular(8), border: Border.all(color: cs.border)),
      child: Row(mainAxisSize: MainAxisSize.min, children: [
        ToolButton(icon: LucideIcons.rotateCcw, tip: 'Turn left ( [ )', size: 28, onPressed: () => roll.editPicked((x) => x.turned(270))),
        ToolButton(icon: LucideIcons.rotateCw, tip: 'Turn right ( ] )', size: 28, onPressed: () => roll.editPicked((x) => x.turned(90))),
        ToolButton(icon: LucideIcons.flipHorizontal2, tip: 'Mirror left to right (H)', size: 28, on: roll.edit.flipH, onPressed: () => roll.editPicked((x) => x.flipped(h: true))),
        ToolButton(icon: LucideIcons.flipVertical2, tip: 'Mirror top to bottom (V)', size: 28, on: roll.edit.flipV, onPressed: () => roll.editPicked((x) => x.flipped(v: true))),
        Container(width: 1, height: 18, margin: const EdgeInsets.symmetric(horizontal: 4), color: cs.border),
        ToolButton(icon: LucideIcons.square, tip: 'One frame (Space)', size: 28, on: roll.view == AdjustView.one, onPressed: () => roll.setView(AdjustView.one)),
        ToolButton(icon: LucideIcons.layoutGrid, tip: 'The whole roll (Space)', size: 28, on: roll.view == AdjustView.grid, onPressed: () => roll.setView(AdjustView.grid)),
      ]),
    );
  }
}

/// Every frame at once, fitted to the stage (3:2 cells, a picture letterboxed in its cell).
class _RollGrid extends StatelessWidget {
  const _RollGrid({required this.roll, required this.onTap, this.onDoubleTap, required this.outlined, this.changed, this.dimmed, this.corner, this.showCurrent = true});
  final Roll roll;

  /// The current frame outlined (Adjust; not Export, where a click includes or skips).
  final bool showCurrent;
  final ValueChanged<int> onTap;
  final ValueChanged<int>? onDoubleTap;
  final bool Function(int i) outlined;
  final String? Function(int i)? changed;
  final bool Function(int i)? dimmed;

  /// A mark in the top right corner of cell [i].
  final Widget? Function(int i)? corner;

  static const _gap = 8.0;

  @override
  Widget build(BuildContext context) {
    final cs = ShadTheme.of(context).colorScheme;
    final n = roll.scans.length;
    return LayoutBuilder(builder: (context, c) {
      // the column count that makes the cells largest
      var best = (cols: 1, w: 0.0);
      for (var cols = 1; cols <= n; cols++) {
        final rows = (n / cols).ceil();
        final w = math.min((c.maxWidth - _gap * (cols - 1)) / cols, (c.maxHeight - _gap * (rows - 1)) / rows * 1.5);
        if (w > best.w) best = (cols: cols, w: w);
      }
      final cw = best.w.floorToDouble(), ch = (best.w / 1.5).floorToDouble();
      final dpr = MediaQuery.devicePixelRatioOf(context);
      final px = ((cw * dpr / 250).ceil() * 250).clamp(250, 1500);
      return Center(
        child: Wrap(
          spacing: _gap,
          runSpacing: _gap,
          children: [
            for (var i = 0; i < n; i++)
              GestureDetector(
                onTap: () => onTap(i),
                onDoubleTap: onDoubleTap == null ? null : () => onDoubleTap!(i),
                child: MouseRegion(
                  cursor: SystemMouseCursors.click,
                  child: Container(
                    width: cw,
                    height: ch,
                    decoration: BoxDecoration(
                      color: const Color(0xFF000000),
                      borderRadius: BorderRadius.circular(6),
                      border: Border.all(
                        color: showCurrent && i == roll.selected ? cs.primary : (outlined(i) ? cs.mutedForeground : cs.border),
                        width: outlined(i) || (showCurrent && i == roll.selected) ? 2 : 1,
                      ),
                    ),
                    child: Stack(fit: StackFit.expand, children: [
                      Opacity(
                        opacity: (dimmed?.call(i) ?? false) ? 0.25 : 1,
                        child: Padding(padding: const EdgeInsets.all(3), child: FramePreview(roll: roll, frame: i, edit: roll.edits[i], px: px)),
                      ),
                      Positioned(left: 6, top: 6, child: FrameBadge(i + 1, on: outlined(i))),
                      if (corner?.call(i) case final w?) Positioned(right: 6, top: 6, child: w),
                      if (changed?.call(i) case final t?) Positioned(right: 8, bottom: 8, child: ChangedDot(tip: t)),
                    ]),
                  ),
                ),
              ),
          ],
        ),
      );
    });
  }
}

// ── 4 Export ────────────────────────────────────────────────────────────────

class ExportStep extends StatelessWidget {
  const ExportStep({super.key, required this.roll});
  final Roll roll;

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final tt = theme.textTheme;
    final cs = theme.colorScheme;
    final n = roll.checked.length, all = n == roll.scans.length;
    final done = roll.exported;
    final sharpen = roll.adjustable && roll.sharpen != 'off' ? ', ${roll.sharpen} sharpening' : '';
    return CallbackShortcuts(
      bindings: {const SingleActivator(LogicalKeyboardKey.keyA, meta: true): () => roll.checkAll(true)},
      child: Focus(
        autofocus: true,
        child: Row(children: [
          Expanded(
            child: _Stage(
              padding: 12,
              child: _RollGrid(
                roll: roll,
                onTap: roll.toggleChecked,
                showCurrent: false,
                outlined: (i) => false,
                dimmed: (i) => !roll.checked.contains(i),
                corner: (i) => roll.checked.contains(i)
                    ? Container(
                        decoration: BoxDecoration(color: cs.primary, shape: BoxShape.circle),
                        padding: const EdgeInsets.all(2),
                        child: Icon(LucideIcons.check, size: 12, color: cs.primaryForeground),
                      )
                    : null,
              ),
            ),
          ),
          _Side(children: [
            PanelGroup(
              title: 'Export',
              info: InfoTip('Full resolution, with each frame\'s adjustments$sharpen. Files are named after the raws; a file of the same name is replaced.'),
              children: [
                PanelRow(
                  label: 'Frames',
                  child: Row(children: [
                    Text('$n of ${roll.scans.length}', style: tt.small.copyWith(fontWeight: FontWeight.w400)),
                    const SizedBox(width: 4),
                    ShadButton.ghost(size: ShadButtonSize.sm, onPressed: () => roll.checkAll(!all), child: Text(all ? 'None' : 'All')),
                  ]),
                ),
                const SizedBox(height: 6),
                Text('Folder', style: tt.small.copyWith(fontWeight: FontWeight.w400)),
                const SizedBox(height: 6),
                Tip(
                  roll.exportTo,
                  child: Container(
                    padding: const EdgeInsets.fromLTRB(10, 2, 2, 2),
                    decoration: BoxDecoration(border: Border.all(color: cs.border), borderRadius: theme.radius),
                    child: Row(children: [
                      Icon(LucideIcons.folder, size: 14, color: cs.mutedForeground),
                      const SizedBox(width: 8),
                      Expanded(child: Text(_short(roll.exportTo), style: tt.muted.copyWith(fontSize: 12), maxLines: 1, overflow: TextOverflow.ellipsis)),
                      ShadButton.ghost(
                        size: ShadButtonSize.sm,
                        onPressed: () async {
                          final d = await getDirectoryPath(confirmButtonText: 'Choose', initialDirectory: roll.folder);
                          if (d != null) roll.setExportDir(d);
                        },
                        child: const Text('Change'),
                      ),
                    ]),
                  ),
                ),
                const SizedBox(height: 14),
                Row(children: [
                  ShadCheckbox(value: roll.formats.contains('tiff'), label: const Text('TIFF'), sublabel: const Text('16-bit'), onChanged: (_) => roll.toggleFormat('tiff')),
                  const SizedBox(width: 24),
                  ShadCheckbox(value: roll.formats.contains('jpeg'), label: const Text('JPEG'), sublabel: const Text('8-bit'), onChanged: (_) => roll.toggleFormat('jpeg')),
                ]),
                if (roll.formats.isEmpty) ...[
                  const SizedBox(height: 8),
                  Text('Pick a format', style: tt.small.copyWith(color: cs.destructive)),
                ],
              ],
            ),
            if (done != null)
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 12, 8, 12),
                child: Row(children: [
                  Icon(LucideIcons.circleCheck, size: 16, color: cs.primary),
                  const SizedBox(width: 8),
                  Expanded(child: Text('Exported ${done.$2}', style: tt.small)),
                  ShadButton.link(size: ShadButtonSize.sm, onPressed: () => showFolder(done.$1), child: Text('Show in $fileManager')),
                ]),
              ),
          ]),
        ]),
      ),
    );
  }

  /// [path] with the home folder as ~.
  static String _short(String path) {
    final home = Platform.environment['HOME'];
    return home != null && path.startsWith(home) ? '~${path.substring(home.length)}' : path;
  }
}
