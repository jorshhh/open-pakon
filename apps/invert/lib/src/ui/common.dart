// The house pieces every step uses: the round "i" with the longer explanation, the key hints, a side panel's
// group, a frame's number badge.
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:shadcn_ui/shadcn_ui.dart';

/// Opens [folder] in Finder, or File Explorer on Windows (it needs backslashes).
void showFolder(String folder) => Platform.isWindows
    ? Process.run('explorer.exe', [folder.replaceAll('/', r'\')])
    : Process.run('open', [folder]);

/// The file manager's name, for "Show in …".
final fileManager = Platform.isWindows ? 'Explorer' : 'Finder';

/// A tooltip that opens for any child. [ShadTooltip] alone opens only over shadcn's own buttons (they report the
/// hover through [ShadGestureDetector]); plain text, icons and the "i" need the detector around them. A click
/// opens it too when [onTap] is set.
class HoverTip extends StatelessWidget {
  const HoverTip({super.key, required this.builder, required this.child, this.controller, this.onTap, this.cursor = MouseCursor.defer, this.waitDuration});
  final WidgetBuilder builder;
  final Widget child;
  final ShadTooltipController? controller;
  final VoidCallback? onTap;
  final MouseCursor cursor;
  final Duration? waitDuration;

  @override
  Widget build(BuildContext context) => ShadTooltip(
    controller: controller,
    waitDuration: waitDuration,
    builder: builder,
    child: ShadGestureDetector(cursor: cursor, onTap: onTap, child: child),
  );
}

/// The round "i": the longer explanation on hover or click. Labels stay short; the why lives here.
class InfoTip extends StatefulWidget {
  const InfoTip(this.text, {super.key, this.warn = false});
  final String text;

  /// Something is off (shown in the destructive colour).
  final bool warn;

  @override
  State<InfoTip> createState() => _InfoTipState();
}

class _InfoTipState extends State<InfoTip> {
  final _c = ShadTooltipController();

  @override
  void dispose() {
    _c.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final cs = theme.colorScheme;
    final fg = widget.warn ? cs.destructive : cs.mutedForeground;
    return HoverTip(
      controller: _c,
      waitDuration: const Duration(milliseconds: 150),
      cursor: SystemMouseCursors.help,
      onTap: _c.toggle,
      builder: (_) => ConstrainedBox(constraints: const BoxConstraints(maxWidth: 260), child: Text(widget.text)),
      child: Container(
        width: 16,
        height: 16,
        alignment: Alignment.center,
        decoration: BoxDecoration(
          shape: BoxShape.circle,
          border: Border.all(color: fg, width: 1.2),
        ),
        child: Text(
          widget.warn ? '!' : 'i',
          style: theme.textTheme.small.copyWith(fontSize: 10, height: 1, fontWeight: FontWeight.w700, color: fg),
        ),
      ),
    );
  }
}

/// A tooltip on hover, or nothing when [text] is null.
class Tip extends StatelessWidget {
  const Tip(this.text, {super.key, required this.child});
  final String? text;
  final Widget child;

  @override
  Widget build(BuildContext context) => text == null ? child : HoverTip(builder: (_) => Text(text!), child: child);
}

/// One key hint: the keys as small caps, then what they do.
class Hint {
  const Hint(this.keys, this.what);
  final List<String> keys;
  final String what;
}

/// The keys a step answers to, always on show along the bottom bar; the keyboard icon lists them all (the
/// bar drops what does not fit), with the keys every step has.
class KeyHints extends StatelessWidget {
  const KeyHints(this.hints, {super.key});
  final List<Hint> hints;

  static const _everywhere = [
    Hint([mod, '↩'], 'the button at the bottom right'),
    Hint([mod, 'O'], 'open a folder'),
  ];

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final cs = theme.colorScheme;
    final small = theme.textTheme.small.copyWith(fontSize: 11, height: 1, color: cs.mutedForeground, fontWeight: FontWeight.w400);
    Widget cap(String k) => Container(
      margin: const EdgeInsets.only(right: 3),
      padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 3),
      constraints: const BoxConstraints(minWidth: 18),
      decoration: BoxDecoration(
        color: cs.muted,
        borderRadius: BorderRadius.circular(4),
        border: Border.all(color: cs.border),
      ),
      child: Text(
        k,
        textAlign: TextAlign.center,
        style: small.copyWith(color: cs.foreground, fontWeight: FontWeight.w500),
      ),
    );
    final all = [...hints, ..._everywhere].map((h) => '${h.keys.join(' ')}   ${h.what}').join('\n');
    return Row(
      children: [
        HoverTip(
          waitDuration: const Duration(milliseconds: 150),
          cursor: SystemMouseCursors.help,
          builder: (_) => Text(all, style: const TextStyle(height: 1.6)),
          child: Icon(LucideIcons.keyboard, size: 16, color: cs.mutedForeground),
        ),
        const SizedBox(width: 12),
        Expanded(
          // one line high: a hint that does not fit wraps below it, out of sight
          child: SizedBox(
            height: 22,
            child: ClipRect(
              child: OverflowBox(
                alignment: Alignment.topLeft,
                maxHeight: double.infinity,
                child: Wrap(
                  spacing: 16,
                  runSpacing: 40,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    for (final h in hints)
                      Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          for (final k in h.keys) cap(k),
                          const SizedBox(width: 3),
                          Text(h.what, style: small),
                        ],
                      ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ],
    );
  }
}

/// Adjust's key for each slider: the letter raises it, with ⇧ lowers it.
const sliderKeys = {'cr': 'R', 'mg': 'G', 'yb': 'B', 'dn': 'D', 'ct': 'C', 'sat': 'S'};

/// The modifier key for shortcuts: ⌘ on a Mac.
const mod = '⌘';

/// Shift or ⌘ held right now (a click extends the selection).
bool get shiftHeld => HardwareKeyboard.instance.isShiftPressed;
bool get modHeld => HardwareKeyboard.instance.isMetaPressed || HardwareKeyboard.instance.isControlPressed;

/// A group in a side panel: a heading (with an optional "i" and tools at the right), then its controls.
class PanelGroup extends StatelessWidget {
  const PanelGroup({super.key, required this.title, this.info, this.trailing = const [], required this.children, this.subtitle});
  final String title;
  final String? subtitle;
  final Widget? info;
  final List<Widget> trailing;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final cs = theme.colorScheme;
    return Container(
      padding: const EdgeInsets.fromLTRB(16, 12, 16, 14),
      decoration: BoxDecoration(
        border: Border(bottom: BorderSide(color: cs.border)),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SizedBox(
            height: 28,
            child: Row(
              children: [
                Text(title, style: theme.textTheme.small.copyWith(fontWeight: FontWeight.w600)),
                if (subtitle != null) ...[
                  const SizedBox(width: 8),
                  Flexible(
                    child: Text(subtitle!, overflow: TextOverflow.ellipsis, style: theme.textTheme.muted.copyWith(fontSize: 12)),
                  ),
                ],
                if (info != null) ...[const SizedBox(width: 6), info!],
                const Spacer(),
                ...trailing,
              ],
            ),
          ),
          const SizedBox(height: 8),
          ...children,
        ],
      ),
    );
  }
}

/// A labelled row in a panel: the label (and its "i") at the left, the control at the right.
class PanelRow extends StatelessWidget {
  const PanelRow({super.key, required this.label, this.info, required this.child, this.enabled = true});
  final String label;
  final String? info;
  final Widget child;
  final bool enabled;

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Opacity(
        opacity: enabled ? 1 : 0.45,
        child: Row(
          children: [
            Text(label, style: theme.textTheme.small.copyWith(fontWeight: FontWeight.w400)),
            if (info != null) ...[const SizedBox(width: 6), InfoTip(info!)],
            const Spacer(),
            child,
          ],
        ),
      ),
    );
  }
}

/// A small icon button with its tooltip.
class ToolButton extends StatelessWidget {
  const ToolButton({super.key, required this.icon, required this.tip, required this.onPressed, this.on = false, this.enabled = true, this.size = 32});
  final IconData icon;
  final String tip;
  final VoidCallback onPressed;
  final bool on, enabled;
  final double size;

  @override
  Widget build(BuildContext context) {
    final i = Icon(icon, size: 16);
    return ShadTooltip(
      builder: (_) => Text(tip),
      child: on
          ? ShadIconButton.secondary(width: size, height: size, icon: i, enabled: enabled, onPressed: onPressed)
          : ShadIconButton.ghost(width: size, height: size, icon: i, enabled: enabled, onPressed: onPressed),
    );
  }
}

/// A frame's number in the corner of its picture; [on] when it is selected.
class FrameBadge extends StatelessWidget {
  const FrameBadge(this.n, {super.key, this.on = false});
  final int n;
  final bool on;

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final cs = theme.colorScheme;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 5, vertical: 2),
      decoration: BoxDecoration(color: on ? cs.primary : const Color(0xB0000000), borderRadius: BorderRadius.circular(4)),
      child: Text(
        '$n',
        style: theme.textTheme.small.copyWith(
          fontSize: 10,
          height: 1.1,
          fontWeight: FontWeight.w600,
          color: on ? cs.primaryForeground : const Color(0xFFFFFFFF),
        ),
      ),
    );
  }
}

/// A small dot: this frame was changed by hand.
class ChangedDot extends StatelessWidget {
  const ChangedDot({super.key, this.tip = 'Changed'});
  final String tip;
  @override
  Widget build(BuildContext context) => Tip(
    tip,
    child: Container(
      width: 7,
      height: 7,
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        color: ShadTheme.of(context).colorScheme.primary,
        border: Border.all(color: const Color(0xFF000000)),
      ),
    ),
  );
}
