// Adjust's side panel, in two groups: what holds for the whole roll (colour engine, one colour, sharpening),
// then what the picked frames get (white balance, the colour sliders). Turn and mirror are on the picture.
import 'package:flutter/widgets.dart';
import 'package:shadcn_ui/shadcn_ui.dart';

import '../edit.dart' as e;
import '../roll.dart';
import 'common.dart';

class AdjustPanel extends StatelessWidget {
  const AdjustPanel({super.key, required this.roll});
  final Roll roll;

  @override
  Widget build(BuildContext context) {
    final n = roll.picked.length;
    final one = n == 1;
    final eng = roll.currentEngine;
    final ext = roll.isExternalEngine;
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      PanelGroup(
        title: 'Roll',
        children: [
          PanelRow(
            label: 'Colour',
            info: roll.engines.map((en) => '${en.name}: ${en.about}').join('\n\n'),
            child: SizedBox(
              width: 150,
              child: ShadSelect<String>(
                key: ValueKey('engine-${roll.engine}'),
                initialValue: roll.engine,
                minWidth: 150,
                options: [for (final en in roll.engines) ShadOption(value: en.id, child: Text(en.name))],
                selectedOptionBuilder: (context, v) => Text(roll.engines.where((en) => en.id == v).map((en) => en.name).firstOrNull ?? v),
                onChanged: (v) => v == null ? null : roll.setEngine(v),
              ),
            ),
          ),
          for (final c in eng?.checkControls ?? const <CheckControl>[])
            PanelRow(
              label: c.name,
              info: c.about.isEmpty ? null : c.about,
              child: ShadSwitch(
                value: roll.engineOption(c.slot) == c.on,
                onChanged: (v) => roll.setEngineOption(c.slot, v ? c.on : c.off),
              ),
            ),
          for (final c in eng?.choiceControls ?? const <ChoiceControl>[])
            PanelRow(
              label: c.name,
              info: c.about.isEmpty ? null : c.about,
              child: SizedBox(
                width: 150,
                child: ShadSelect<int>(
                  key: ValueKey('ext-${roll.engine}-${c.id}-${roll.engineOption(c.slot)}'),
                  initialValue: roll.engineOption(c.slot),
                  minWidth: 150,
                  options: [for (final (v, label) in c.options) ShadOption(value: v, child: Text(label))],
                  selectedOptionBuilder: (context, v) => Text(c.options.where((o) => o.$1 == v).map((o) => o.$2).firstOrNull ?? '$v'),
                  onChanged: (v) => v == null ? null : roll.setEngineOption(c.slot, v),
                ),
              ),
            ),
          PanelRow(
            label: 'One colour',
            info: ext
                ? 'Applies to PSI 3 and PSI 2.4. ${eng?.name ?? 'This engine'} balances the roll on its own.'
                : 'Every frame takes the roll\'s average colour balance and keeps its own brightness. '
                    'Off: each frame is balanced on its own, which can drift from frame to frame.',
            enabled: !ext,
            child: ShadSwitch(value: !ext && roll.colourLock, enabled: !ext, onChanged: roll.setColourLock),
          ),
          PanelRow(
            label: 'Sharpen',
            info: 'For the whole roll: on the large preview and the export.',
            enabled: roll.adjustable,
            child: SizedBox(
              width: 150,
              child: ShadSelect<String>(
                key: ValueKey('sharpen-${roll.sharpen}'),
                initialValue: roll.sharpen,
                enabled: roll.adjustable,
                minWidth: 150,
                options: [for (final l in sharpenLevels) ShadOption(value: l, child: Text(_cap(l)))],
                selectedOptionBuilder: (context, v) => Text(_cap(v)),
                onChanged: (v) => v == null ? null : roll.setSharpen(v),
              ),
            ),
          ),
        ],
      ),
      PanelGroup(
        title: one ? 'Frame ${roll.selected + 1}' : '$n frames',
        subtitle: one ? roll.scans[roll.selected].name : null,
        info: roll.adjustable ? null : const InfoTip('This colour engine has no colour path here: only the turn and mirrors apply.', warn: true),
        trailing: [
          ToolButton(icon: LucideIcons.copy, tip: 'Copy colour ($mod C)', size: 28, onPressed: roll.copyColour),
          ToolButton(icon: LucideIcons.clipboardPaste, tip: 'Paste colour ($mod V)', size: 28, enabled: roll.copied != null, onPressed: roll.pasteColour),
          ToolButton(icon: LucideIcons.undo2, tip: 'Reset colour, turn and mirrors (0)', size: 28, onPressed: roll.reset),
        ],
        children: [
          _WhiteBalance(roll: roll),
          const SizedBox(height: 6),
          for (final s in e.sliders)
            _SliderRow(
              slider: s,
              value: roll.pickedValue(s.key),
              current: roll.edit[s.key],
              enabled: roll.adjustable,
              onSet: (v) => roll.editPicked((x) => x.withClicks(s.key, v)),
              onStep: (d) => roll.editPicked((x) => x.withClicks(s.key, (x[s.key] + d).clamp(-s.max, s.max))),
            ),
          for (final c in eng?.sliderControls ?? const <SliderControl>[])
            _SliderRow(
              slider: e.Slider(c.id, c.name, c.id, c.unit, c.max, less: c.less, more: c.more),
              value: roll.pickedValue(c.id),
              current: roll.edit[c.id],
              enabled: roll.adjustable,
              onSet: (v) => roll.editPicked((x) => x.withClicks(c.id, v)),
              onStep: (d) => roll.editPicked((x) => x.withClicks(c.id, (x[c.id] + d).clamp(-c.max, c.max))),
            ),
        ],
      ),
    ]);
  }

  static String _cap(String s) => s[0].toUpperCase() + s.substring(1);
}

/// The white balance picker: armed, the next click on the frame names something grey.
class _WhiteBalance extends StatelessWidget {
  const _WhiteBalance({required this.roll});
  final Roll roll;

  @override
  Widget build(BuildContext context) {
    final busy = roll.pickBusy;
    final child = Text(busy ? 'Balancing…' : (roll.picking ? 'Click something grey' : 'Pick grey'));
    const icon = Icon(LucideIcons.pipette, size: 15);
    final button = roll.picking
        ? ShadButton(size: ShadButtonSize.sm, width: double.infinity, leading: icon, onPressed: () => roll.setPicking(false), child: child)
        : ShadButton.secondary(size: ShadButtonSize.sm, width: double.infinity, leading: icon, enabled: roll.adjustable && !busy, onPressed: () => roll.setPicking(true), child: child);
    return Tip(roll.picking ? 'Esc cancels' : 'Click a grey or white surface in the frame: the colour sliders make it neutral (W)', child: button);
  }
}

/// One slider in clicks on one line: its name, − / + to step, the value (double-click for 0). A colour pair's
/// track runs from one colour through grey to the other. [value] null: the picked frames differ.
class _SliderRow extends StatefulWidget {
  const _SliderRow({required this.slider, required this.value, required this.current, required this.enabled, required this.onSet, required this.onStep});
  final e.Slider slider;
  final int? value;

  /// The current frame's value (where the thumb sits when the picked frames differ).
  final int current;
  final bool enabled;
  final ValueChanged<int> onSet, onStep;

  @override
  State<_SliderRow> createState() => _SliderRowState();
}

class _SliderRowState extends State<_SliderRow> {
  late final _c = ShadSliderController(initialValue: (widget.value ?? widget.current).toDouble());

  @override
  void didUpdateWidget(_SliderRow old) {
    super.didUpdateWidget(old);
    final v = widget.value ?? widget.current;
    if (_c.value.round() != v) _c.value = v.toDouble();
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
    final s = widget.slider, v = widget.value;
    final pair = s.lo != null && s.hi != null;
    final shown = v ?? widget.current;

    Widget step(IconData icon, String tip, int d, Color? colour) => Tip(
          tip,
          child: ShadIconButton.ghost(
            width: 24,
            height: 24,
            iconSize: 13,
            enabled: widget.enabled && (v == null || (v + d).abs() <= s.max),
            icon: Icon(icon, color: colour),
            onPressed: () => widget.onStep(d),
          ),
        );

    final slider = ShadSlider(
      controller: _c,
      min: -s.max.toDouble(),
      max: s.max.toDouble(),
      divisions: 2 * s.max,
      enabled: widget.enabled,
      trackHeight: pair ? 4 : 3,
      thumbRadius: 6,
      activeTrackColor: pair ? const Color(0x00000000) : cs.mutedForeground,
      inactiveTrackColor: pair ? const Color(0x00000000) : cs.muted,
      onChanged: (x) {
        final n = x.round();
        if (n != v) widget.onSet(n);
      },
    );
    final text = theme.textTheme.small.copyWith(fontWeight: FontWeight.w400, fontFeatures: const [FontFeature.tabularFigures()]);
    return Opacity(
      opacity: widget.enabled ? 1 : 0.45,
      child: SizedBox(
        height: 30,
        child: Row(children: [
          SizedBox(width: 66, child: Text(s.name, style: text)),
          step(LucideIcons.minus, sliderKeys[s.key] != null ? '${s.less} (⇧${sliderKeys[s.key]})' : s.less, -1, pair ? Color(s.lo!) : null),
          Expanded(
            child: pair
                ? Stack(alignment: Alignment.center, children: [
                    Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 6),
                      child: Container(
                        height: 4,
                        decoration: BoxDecoration(
                          borderRadius: BorderRadius.circular(2),
                          gradient: LinearGradient(colors: [Color(s.lo!).withValues(alpha: 0.85), cs.muted, Color(s.hi!).withValues(alpha: 0.85)]),
                        ),
                      ),
                    ),
                    slider,
                  ])
                : slider,
          ),
          step(LucideIcons.plus, sliderKeys[s.key] != null ? '${s.more} (${sliderKeys[s.key]})' : s.more, 1, pair ? Color(s.hi!) : null),
          GestureDetector(
            onDoubleTap: widget.enabled ? () => widget.onSet(0) : null,
            child: Tip(
              'Double-click for 0',
              child: SizedBox(
                width: 30,
                child: Text(
                  v == null ? '—' : (shown == 0 ? '0' : (shown > 0 ? '+$shown' : '$shown')),
                  textAlign: TextAlign.right,
                  style: text.copyWith(color: v == 0 ? cs.mutedForeground : cs.foreground),
                ),
              ),
            ),
          ),
        ]),
      ),
    );
  }
}
