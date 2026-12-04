// The roll along the bottom of Frames and Adjust: one tile per frame, its number and name, the current one
// outlined and kept in view, the picked ones (Adjust) marked.
import 'package:flutter/widgets.dart';
import 'package:shadcn_ui/shadcn_ui.dart';

import '../roll.dart';
import 'common.dart';

class Filmstrip extends StatefulWidget {
  const Filmstrip({super.key, required this.roll, required this.picture, required this.onTap, this.marked, this.changed});
  final Roll roll;

  /// Tile [i]'s picture.
  final Widget Function(int i) picture;
  final ValueChanged<int> onTap;

  /// Tile [i] is picked along with the current one.
  final bool Function(int i)? marked;

  /// Tile [i] was changed by hand: its tooltip, or null.
  final String? Function(int i)? changed;

  @override
  State<Filmstrip> createState() => _FilmstripState();
}

class _FilmstripState extends State<Filmstrip> {
  static const _itemW = 148.0;
  final _scroll = ScrollController();
  int _shown = -1;

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  /// Keep the current frame in view (arrow keys move it past the edge).
  void _follow() {
    final roll = widget.roll;
    if (roll.selected == _shown || !_scroll.hasClients) return;
    _shown = roll.selected;
    final p = _scroll.position;
    final left = roll.selected * _itemW + 12, right = left + _itemW;
    if (left < p.pixels || right > p.pixels + p.viewportDimension) {
      _scroll.animateTo((left - (p.viewportDimension - _itemW) / 2).clamp(0, p.maxScrollExtent), duration: const Duration(milliseconds: 200), curve: Curves.easeOut);
    }
  }

  @override
  Widget build(BuildContext context) {
    final roll = widget.roll;
    final theme = ShadTheme.of(context);
    final cs = theme.colorScheme;
    WidgetsBinding.instance.addPostFrameCallback((_) => _follow());
    return Container(
      decoration: BoxDecoration(color: cs.card, border: Border(top: BorderSide(color: cs.border))),
      child: ListView.builder(
        controller: _scroll,
        scrollDirection: Axis.horizontal,
        padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
        itemExtent: _itemW,
        itemCount: roll.scans.length,
        itemBuilder: (context, i) {
          final cur = i == roll.selected;
          final marked = !cur && (widget.marked?.call(i) ?? false);
          final changed = widget.changed?.call(i);
          return Padding(
            padding: const EdgeInsets.symmetric(horizontal: 4),
            child: GestureDetector(
              onTap: () => widget.onTap(i),
              child: MouseRegion(
                cursor: SystemMouseCursors.click,
                child: AnimatedContainer(
                  duration: const Duration(milliseconds: 120),
                  padding: const EdgeInsets.all(4),
                  decoration: BoxDecoration(
                    borderRadius: BorderRadius.circular(8),
                    border: Border.all(color: cur ? cs.primary : (marked ? cs.mutedForeground : cs.border), width: cur || marked ? 1.5 : 1),
                    color: cur || marked ? cs.secondary : cs.background,
                  ),
                  child: Column(children: [
                    Expanded(
                      child: Stack(fit: StackFit.expand, children: [
                        ClipRRect(borderRadius: BorderRadius.circular(5), child: widget.picture(i)),
                        Positioned(left: 4, top: 4, child: FrameBadge(i + 1, on: cur || marked)),
                        if (changed != null) Positioned(right: 5, top: 5, child: ChangedDot(tip: changed)),
                      ]),
                    ),
                    const SizedBox(height: 4),
                    Text(roll.scans[i].name,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.textTheme.small.copyWith(fontSize: 10.5, fontWeight: FontWeight.w400, color: cur ? cs.foreground : cs.mutedForeground)),
                  ]),
                ),
              ),
            ),
          );
        },
      ),
    );
  }
}
