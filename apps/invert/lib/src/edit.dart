// A frame's edits, in slider clicks as the Pakon app's Adjust has them (web/src/state/edits.ts): colour
// pairs (+ = red / green / blue), density (+ = darker), contrast, saturation; then the turn and mirrors.

/// One slider: its key in [Edit], the library's name for it, TLX units per click, the range in clicks.
class Slider {
  const Slider(this.key, this.name, this.json, this.unit, this.max, {this.less = '', this.more = '', this.lo, this.hi});
  final String key, name, json, less, more;
  final int unit, max;

  /// The track's ends (colour pairs only), as 0xAARRGGBB.
  final int? lo, hi;
}

const sliders = [
  Slider('cr', 'C · R', 'red', 25, 20, less: 'More cyan', more: 'More red', lo: 0xFF00AEEF, hi: 0xFFE53935),
  Slider('mg', 'M · G', 'green', 25, 20, less: 'More magenta', more: 'More green', lo: 0xFFE6007E, hi: 0xFF2E9E44),
  Slider('yb', 'Y · B', 'blue', 25, 20, less: 'More yellow', more: 'More blue', lo: 0xFFFFD500, hi: 0xFF1E5BD8),
  Slider('dn', 'Density', 'brightness', -25, 20, less: 'Lighter', more: 'Darker'),
  Slider('ct', 'Contrast', 'contrast', 25, 20, less: 'Less contrast', more: 'More contrast'),
  Slider('sat', 'Saturation', 'saturation', 1, 5, less: 'Less saturation', more: 'More saturation'),
];

class Edit {
  const Edit({this.clicks = const {}, this.rotate = 0, this.flipH = false, this.flipV = false});

  /// Slider key -> clicks (absent: 0).
  final Map<String, int> clicks;

  /// Degrees clockwise.
  final int rotate;
  final bool flipH, flipV;

  int operator [](String key) => clicks[key] ?? 0;

  Edit withClicks(String key, int v) => Edit(clicks: {...clicks, key: v}..removeWhere((_, v) => v == 0), rotate: rotate, flipH: flipH, flipV: flipV);
  Edit turned(int by) => Edit(clicks: clicks, rotate: (rotate + by) % 360, flipH: flipH, flipV: flipV);
  Edit flipped({bool h = false, bool v = false}) => Edit(clicks: clicks, rotate: rotate, flipH: flipH != h, flipV: flipV != v);

  /// The colour of [other] with this one's turn and mirrors.
  Edit withColourOf(Edit other) => Edit(clicks: other.clicks, rotate: rotate, flipH: flipH, flipV: flipV);

  bool get hasColour => clicks.isNotEmpty;

  /// What the library takes (only what is set); [colour] false leaves out all but the turn and mirrors.
  /// [extra] carries a registered external engine's own controls (`Adjust::extra`), when any slot is non-zero.
  Map<String, dynamic> toJson({bool colour = true, List<int>? extra}) => {
        if (colour)
          for (final s in sliders)
            if (this[s.key] != 0) s.json: this[s.key] * s.unit,
        if (extra != null && extra.any((v) => v != 0)) 'extra': extra,
        if (rotate != 0) 'rotate': rotate,
        if (flipH) 'flip_h': true,
        if (flipV) 'flip_v': true,
      };

  /// For the session file (`pakon-invert.json`): the clicks, the turn and mirrors.
  Map<String, dynamic> toSession() => {
        if (clicks.isNotEmpty) 'clicks': clicks,
        'rotate': rotate,
        if (flipH) 'flip_h': true,
        if (flipV) 'flip_v': true,
      };

  factory Edit.fromSession(Map<String, dynamic> m) => Edit(
        clicks: {for (final e in ((m['clicks'] as Map?) ?? {}).entries) e.key as String: (e.value as num).toInt()},
        rotate: (m['rotate'] as num?)?.toInt() ?? 0,
        flipH: m['flip_h'] == true,
        flipV: m['flip_v'] == true,
      );

  /// A key naming the picture this edit renders (for the preview cache).
  String get key {
    final builtIn = {for (final s in sliders) s.key};
    final extraKeys = [for (final k in clicks.keys) if (!builtIn.contains(k) && this[k] != 0) k]..sort();
    final extraPart = extraKeys.isEmpty ? '' : '|${extraKeys.map((k) => '$k=${this[k]}').join(',')}';
    return '${sliders.map((s) => this[s.key]).join(',')}|$rotate|$flipH|$flipV$extraPart';
  }
}
