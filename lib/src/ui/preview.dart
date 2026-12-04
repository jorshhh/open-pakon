// A frame's render that follows its edit: the last picture stays up while the next renders, and only the
// newest edit asked for meanwhile is rendered next (a slider drag does not queue every step).
import 'dart:ui' as ui;

import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:shadcn_ui/shadcn_ui.dart';

import '../edit.dart';
import '../roll.dart';

class FramePreview extends StatefulWidget {
  const FramePreview({super.key, required this.roll, required this.frame, required this.edit, required this.px, this.sharpened = false, this.urgent = false, this.fit = BoxFit.contain, this.onPick});
  final Roll roll;
  final int frame, px;
  final Edit edit;
  final bool sharpened, urgent;
  final BoxFit fit;

  /// When set, a click on the picture gives where (0..1 across it, as shown).
  final ValueChanged<Offset>? onPick;

  @override
  State<FramePreview> createState() => _FramePreviewState();
}

class _FramePreviewState extends State<FramePreview> {
  Uint8List? _shown;

  /// The shown picture's width / height.
  double? _aspect;
  String? _error;
  bool _loading = false;
  bool _pending = false;
  String _asked = '';

  /// Where the primary button went down on the picture (the picker), or null.
  Offset? _down;

  String get _key => '${widget.roll.generation}|${widget.frame}|${widget.edit.key}|${widget.sharpened ? widget.roll.sharpen : ''}|${widget.px}';

  @override
  void initState() {
    super.initState();
    _want();
  }

  @override
  void didUpdateWidget(FramePreview old) {
    super.didUpdateWidget(old);
    if (old.frame != widget.frame) _shown = null;
    _want();
  }

  void _want() {
    if (_key == _asked) return;
    if (_loading) {
      _pending = true;
      return;
    }
    _go();
  }

  Future<void> _go() async {
    _asked = _key;
    _loading = true;
    try {
      final w = widget;
      final b = await w.roll.render(w.frame, w.edit, w.px, sharpened: w.sharpened, urgent: w.urgent);
      final aspect = await _aspectOf(b);
      if (mounted) {
        setState(() {
          _shown = b;
          _aspect = aspect;
          _error = null;
        });
      }
    } catch (e) {
      if (mounted) setState(() => _error = e.toString());
    } finally {
      _loading = false;
      if (_pending && mounted) {
        _pending = false;
        if (_key != _asked) _go();
      }
    }
  }

  static Future<double> _aspectOf(Uint8List jpeg) async {
    final buf = await ui.ImmutableBuffer.fromUint8List(jpeg);
    final d = await ui.ImageDescriptor.encoded(buf);
    final a = d.width / d.height;
    d.dispose();
    buf.dispose();
    return a;
  }

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    if (_error != null && _shown == null) {
      return Center(child: Padding(padding: const EdgeInsets.all(8), child: Text(_error!, style: theme.textTheme.small.copyWith(color: theme.colorScheme.destructive))));
    }
    if (_shown == null) {
      // a quiet placeholder while it renders
      return Center(child: SizedBox(width: 48, child: ShadProgress(minHeight: 2, color: theme.colorScheme.muted)));
    }
    final img = Image.memory(_shown!, fit: widget.fit, gaplessPlayback: true, filterQuality: FilterQuality.medium);
    final pick = widget.onPick;
    if (pick == null || _aspect == null) return img;
    // the picture's own box, so a click maps onto it
    return Center(
      child: AspectRatio(
        aspectRatio: _aspect!,
        child: LayoutBuilder(
          // raw pointer events, not a tap: the zoom around the picture joins the gesture arena and takes a
          // click whose pointer moves a pixel between press and release, so a tap was lost now and then
          builder: (context, c) => MouseRegion(
            cursor: SystemMouseCursors.precise,
            child: Listener(
              onPointerDown: (d) => _down = (d.buttons & kPrimaryButton) != 0 ? d.localPosition : null,
              onPointerCancel: (_) => _down = null,
              onPointerUp: (d) {
                final from = _down;
                _down = null;
                if (from == null || (d.localPosition - from).distance > 8) return;
                pick(Offset((d.localPosition.dx / c.maxWidth).clamp(0, 1), (d.localPosition.dy / c.maxHeight).clamp(0, 1)));
              },
              child: Image.memory(_shown!, fit: BoxFit.fill, gaplessPlayback: true, filterQuality: FilterQuality.medium),
            ),
          ),
        ),
      ),
    );
  }
}
