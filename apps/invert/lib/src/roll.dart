// The open roll through the app's steps: its scans and their boxes (Frames), the frames cut from them and
// their edits (Adjust), the export.
import 'dart:async';
import 'dart:collection' show Queue;
import 'dart:convert';
import 'dart:io';
import 'dart:ui' show Offset, Rect;

import 'package:flutter/foundation.dart';

import 'edit.dart';
import 'native.dart' as native;
import 'telemetry.dart';

enum Step { open, frames, adjust, export }

/// Adjust's stage: the current frame large, or the whole roll.
enum AdjustView { one, grid }

/// A frame box on a scan: [rect] in 0..1 across the scan, turned by [angle] degrees clockwise about its
/// centre (a crooked scan straightened).
@immutable
class Box {
  const Box(this.rect, [this.angle = 0]);
  final Rect rect;
  final double angle;

  Box withRect(Rect r) => Box(r, angle);
  Box withAngle(double a) => Box(rect, a);

  @override
  bool operator ==(Object other) => other is Box && other.rect == rect && other.angle == angle;
  @override
  int get hashCode => Object.hash(rect, angle);
  @override
  String toString() => '[${[rect.left, rect.top, rect.right, rect.bottom].map((v) => v.toStringAsFixed(3)).join(', ')}] ${angle.toStringAsFixed(2)}°';
}

class Scan {
  Scan(this.name, this.w, this.h, this.found);
  final String name;
  final int w, h;

  /// The picture found, turned with the film when the scan is crooked.
  final Box found;

  double get aspect => w / h;
}

/// One of a registered external engine's own controls (`Adjust::extra[slot]`).
sealed class EngineControl {
  const EngineControl(this.slot, this.id, this.name, this.about);
  final int slot;
  final String id, name, about;

  static EngineControl fromJson(int slot, Map<String, dynamic> m) {
    final id = m['id'] as String;
    final name = m['name'] as String;
    final about = m['about'] as String? ?? '';
    if (m['slider'] case final Map s) {
      return SliderControl(
        slot,
        id,
        name,
        about,
        max: (s['max'] as num).toInt(),
        unit: (s['unit'] as num).toInt(),
        less: s['less'] as String? ?? '',
        more: s['more'] as String? ?? '',
      );
    }
    if (m['check'] case final Map c) {
      return CheckControl(slot, id, name, about, on: (c['on'] as num).toInt(), off: (c['off'] as num).toInt());
    }
    if (m['choice'] case final Map c) {
      final opts = [for (final o in c['options'] as List) (((o as List)[0] as num).toInt(), o[1] as String)];
      return ChoiceControl(slot, id, name, about, options: opts);
    }
    return HiddenControl(slot, id, name, about);
  }
}

class SliderControl extends EngineControl {
  const SliderControl(super.slot, super.id, super.name, super.about, {required this.max, required this.unit, required this.less, required this.more});
  final int max, unit;
  final String less, more;
}

class CheckControl extends EngineControl {
  const CheckControl(super.slot, super.id, super.name, super.about, {required this.on, required this.off});
  final int on, off;
}

class ChoiceControl extends EngineControl {
  const ChoiceControl(super.slot, super.id, super.name, super.about, {required this.options});
  final List<(int, String)> options;
}

class HiddenControl extends EngineControl {
  const HiddenControl(super.slot, super.id, super.name, super.about);
}

class Engine {
  Engine(this.id, this.name, this.about, this.adjustable, {this.external = false, this.controls = const []});
  final String id, name, about;
  final bool adjustable, external;
  final List<EngineControl> controls;

  List<SliderControl> get sliderControls => [for (final c in controls) if (c is SliderControl) c];
  List<CheckControl> get checkControls => [for (final c in controls) if (c is CheckControl) c];
  List<ChoiceControl> get choiceControls => [for (final c in controls) if (c is ChoiceControl) c];
}

/// A long job's progress.
class Busy {
  Busy(this.title, [this.step = '', this.pct = 0]);
  final String title, step;
  final double pct;
}

const sharpenLevels = ['off', 'low', 'medium', 'high'];

class Roll extends ChangeNotifier {
  /// [sessionDir]: where the session file goes instead of the raws folder (tests).
  Roll({this.sessionDir}) {
    addListener(_saveSoon);
  }

  final String? sessionDir;
  Step step = Step.open;
  String? folder;
  List<Scan> scans = [];

  /// Each scan's box: found, or moved, resized and straightened by hand.
  List<Box> boxes = [];

  /// The boxes the frames were cut with (null: not cut yet).
  List<Box>? _cutWith;

  /// After cutting: each frame's turn that puts it upright as shot.
  List<int> autoRotate = [];
  List<Edit> edits = [];
  Set<int> checked = {};

  /// The current frame (Frames: the scan whose box is edited; Adjust: the one shown large).
  int selected = 0;

  /// Adjust: the frames the controls change, [selected] among them (click, Shift a run, ⌘ one more).
  Set<int> picked = {0};

  /// Adjust: the colour copied with ⌘C, pasted with ⌘V.
  Edit? copied;

  AdjustView view = AdjustView.one;

  /// Adjust: the current frame shown without its colour edits while held.
  bool original = false;
  List<Engine> engines = [];
  String engine = 'psi3';
  bool adjustable = true;
  /// Per-roll settings of registered external engines (engine id -> slot values for `Adjust::extra`).
  Map<String, List<int>> engineRoll = {};
  String sharpen = 'off';
  Busy? busy;
  String? error, note;

  /// The white balance picker is armed: the next click on the frame names something grey.
  bool picking = false;
  bool pickBusy = false;

  /// Export: the folder picked (null: none), and as what (`tiff`, `jpeg`).
  String? exportDir;
  Set<String> formats = {'tiff'};

  /// The last export: its folder and count.
  (String, int)? exported;

  /// Where exports go (their TIFF/ and JPEG/ folders): a folder named as the raws' folder in the one picked, so
  /// nothing already there is overwritten; with none picked, the raws' folder itself.
  String get exportTo => exportDir == null ? folder! : '$exportDir/${native.baseName(folder!)}';

  /// Bumped whenever the renders change for the same edit (another cut or engine): names the preview set.
  int generation = 0;

  bool get isOpen => scans.isNotEmpty;
  bool get isCut => _cutWith != null;
  bool get boxesChanged => !listEquals(_cutWith, boxes) || _cutInset != measureInset;

  /// What each frame's colour is measured from: its box with this share of each side left out (0..0.25), so a
  /// box may take in the sprocket holes and rebate. The frame is still cut to the whole box.
  double measureInset = 0;
  double _cutInset = 0;

  /// One colour balance for the whole roll (each frame keeps its own brightness).
  bool colourLock = false;

  Engine? get currentEngine => engines.where((e) => e.id == engine).firstOrNull;
  bool get isExternalEngine => currentEngine?.external == true;

  /// Current roll-level value of an external engine's control slot [slot] (0: default).
  int engineOption(int slot) {
    final l = engineRoll[engine];
    return l != null && slot < l.length ? l[slot] : 0;
  }

  /// Set roll-level control slot [slot] of the active external engine and refresh previews.
  void setEngineOption(int slot, int value) {
    final prev = engineRoll[engine] ?? const <int>[];
    final next = List<int>.from(prev);
    while (next.length <= slot) {
      next.add(0);
    }
    if (next[slot] == value) return;
    next[slot] = value;
    engineRoll = {...engineRoll, engine: next};
    _newRenders();
    notifyListeners();
  }

  Edit get edit => edits[selected];

  void _busy(String title, String step, double pct) {
    busy = Busy(title, step, pct);
    notifyListeners();
  }

  void _progress(String s, double p) => _busy(busy?.title ?? '', s, p);

  // ── open ──────────────────────────────────────────────────────────────────

  Future<void> open(String path) async {
    error = note = null;
    _busy('Opening ${native.baseName(path)}', 'Reading the raws', 0);
    final clock = Stopwatch()..start();
    try {
      final r = await native.openFolder(path, _progress);
      folder = path;
      scans = [
        for (final s in r['scans'] as List) Scan(s['name'] as String, s['w'] as int, s['h'] as int, _box(s['box'] as List)),
      ];
      colourLock = false;
      engineRoll = {};
      boxes = [for (final s in scans) s.found];
      _cutWith = null;
      measureInset = 0;
      autoRotate = [];
      edits = [];
      checked = {for (var i = 0; i < scans.length; i++) i};
      selected = 0;
      picked = {0};
      copied = null;
      copiedBox = null;
      view = AdjustView.one;
      exported = null;
      exportDir = null;
      _scanCache.clear();
      _newRenders();
      step = Step.frames;
      _saved = null;
      await _restore();
      telemetry.private = [path, for (final s in scans) s.name];
      telemetry.event('open_done', {
        'frames': scans.length,
        'raw': ({for (final s in scans) s.name.split('.').last.toUpperCase()}.toList()..sort()).join(','),
        'seconds': clock.elapsed.inSeconds,
      });
    } on native.PakonError catch (e) {
      error = e.message;
      telemetry.error('OpenFailed', e.message);
    } finally {
      busy = null;
      notifyListeners();
    }
  }

  static Box _box(List b) {
    double at(int k) => k < b.length ? (b[k] as num).toDouble() : 0;
    return Box(Rect.fromLTRB(at(0), at(1), at(2), at(3)), double.parse(at(4).toStringAsFixed(2)));
  }

  // ── steps ─────────────────────────────────────────────────────────────────

  /// Go to [to]; Adjust and Export cut the frames first when the boxes are new.
  Future<void> go(Step to) async {
    if (to != Step.open && !isOpen) return;
    picking = false;
    if ((to == Step.adjust || to == Step.export) && boxesChanged) {
      if (!await _cut()) return;
    }
    step = to;
    notifyListeners();
  }

  /// Cut every scan to its box and prepare the previews. Colour edits stay; a frame whose box turned from
  /// landscape to portrait (or back) keeps its own turn on top of the new upright one.
  Future<bool> _cut() async {
    error = note = null;
    _busy('Cutting ${scans.length} frames', 'Framing', 0);
    final clock = Stopwatch()..start();
    try {
      final inset = measureInset;
      final r = await native.frame([for (final b in boxes) [b.rect.left, b.rect.top, b.rect.right, b.rect.bottom, b.angle]], engine, _progress, measureInset: inset);
      final auto = [for (final f in r['frames'] as List) f['rotate'] as int];
      edits = [
        for (var i = 0; i < auto.length; i++) i < edits.length ? edits[i].turned((auto[i] - autoRotate[i] + 360) % 360) : Edit(rotate: auto[i]),
      ];
      autoRotate = auto;
      _cutWith = List.of(boxes);
      _cutInset = inset;
      _engines(r);
      _newRenders();
      telemetry.event('cut_done', {'frames': scans.length, 'turned': boxes.where((b) => b.angle != 0).length, 'seconds': clock.elapsed.inSeconds});
      return true;
    } on native.PakonError catch (e) {
      error = e.message;
      telemetry.error('CutFailed', e.message);
      return false;
    } finally {
      busy = null;
      notifyListeners();
    }
  }

  void _engines(Map<String, dynamic> r) {
    engines = [
      for (final e in r['engines'] as List)
        Engine(
          e['id'] as String,
          e['name'] as String,
          e['about'] as String,
          e['adjustable'] as bool,
          external: e['external'] == true,
          controls: [
            if (e['controls'] case final List cs)
              for (var k = 0; k < cs.length; k++) EngineControl.fromJson(k, cs[k] as Map<String, dynamic>),
          ],
        ),
    ];
    engine = r['engine'] as String;
    adjustable = r['adjustable'] as bool;
  }

  /// Make [i] the current frame, and the only one picked.
  void select(int i) {
    if (i < 0 || i >= scans.length) return;
    if (i == selected && picked.length == 1) return;
    selected = i;
    picked = {i};
    _anchor = i;
    notifyListeners();
  }

  /// Adjust's click on frame [i]: [range] picks the run from the current one, [toggle] adds or removes it.
  void pick(int i, {bool range = false, bool toggle = false}) {
    if (i < 0 || i >= scans.length) return;
    if (range) {
      // the run from where the last plain pick was, so ⇧→ ⇧→ keeps growing it
      final (lo, hi) = (i < _anchor ? i : _anchor, i < _anchor ? _anchor : i);
      picked = {for (var k = lo; k <= hi; k++) k};
    } else if (toggle) {
      _anchor = i;
      picked.contains(i) ? picked.remove(i) : picked.add(i);
      if (picked.isEmpty) picked = {i};
      if (!picked.contains(i)) {
        selected = picked.first;
        notifyListeners();
        return;
      }
    } else {
      picked = {i};
      _anchor = i;
    }
    selected = i;
    notifyListeners();
  }

  /// Where a run picked with Shift starts.
  int _anchor = 0;

  /// Slider [key] on the picked frames moved by [by] clicks (within its range).
  void stepSlider(String key, int by) {
    if (!adjustable) return;
    final m = sliders.firstWhere((s) => s.key == key).max;
    editPicked((e) => e.withClicks(key, (e[key] + by).clamp(-m, m)));
  }

  void pickAll() {
    picked = {for (var i = 0; i < scans.length; i++) i};
    notifyListeners();
  }

  void setView(AdjustView v) {
    view = v;
    notifyListeners();
  }

  void setOriginal(bool on) {
    if (on == original) return;
    original = on;
    notifyListeners();
  }

  // ── frames ────────────────────────────────────────────────────────────────

  void setBox(int i, Box b) {
    boxes[i] = b;
    notifyListeners();
  }

  /// The share of each side of every box left out of what is measured ([measureInset]), 0..0.25.
  void setMeasureInset(double v) {
    final r = double.parse(v.clamp(0.0, 0.25).toStringAsFixed(2));
    if (r == measureInset) return;
    measureInset = r;
    notifyListeners();
  }

  /// The selected scan's box turned to [degrees] (clockwise, ±15 on the slider).
  void setAngle(double degrees) {
    boxes[selected] = boxes[selected].withAngle(double.parse(degrees.clamp(-45.0, 45.0).toStringAsFixed(2)));
    notifyListeners();
  }

  /// The selected scan's box moved by [dx], [dy] and grown by [dw], [dh] about its centre, all in steps of
  /// 0.2 % of the scan's long side (so a step is as long across as down).
  void nudgeBox({int dx = 0, int dy = 0, int dw = 0, int dh = 0}) {
    final s = scans[selected], b = boxes[selected];
    final long = s.w > s.h ? s.w : s.h;
    final (ux, uy) = (0.002 * long / s.w, 0.002 * long / s.h);
    final r = b.rect;
    final w = (r.width + dw * ux).clamp(0.02, 1.0), h = (r.height + dh * uy).clamp(0.02, 1.0);
    final c = Offset((r.center.dx + dx * ux).clamp(0.0, 1.0), (r.center.dy + dy * uy).clamp(0.0, 1.0));
    boxes[selected] = b.withRect(Rect.fromCenter(center: c, width: w, height: h));
    notifyListeners();
  }

  /// Frames: the box copied with ⌘C, pasted with ⌘V.
  Box? copiedBox;

  void copyBox() {
    copiedBox = boxes[selected];
    note = 'Box of frame ${selected + 1} copied';
    notifyListeners();
  }

  void pasteBox() {
    final b = copiedBox;
    if (b == null) return;
    boxes[selected] = b;
    notifyListeners();
  }

  void autoBox({int? frame}) {
    final i = frame ?? selected;
    boxes[i] = scans[i].found;
    notifyListeners();
  }

  void autoAll() {
    boxes = [for (final s in scans) s.found];
    notifyListeners();
  }

  /// The selected scan's box on every scan.
  void boxToAll() {
    final b = boxes[selected];
    boxes = [for (final _ in scans) b];
    notifyListeners();
  }

  // ── adjust ────────────────────────────────────────────────────────────────

  Future<void> setEngine(String id) async {
    if (id == engine || !isCut) return;
    error = null;
    final name = engines.where((e) => e.id == id).map((e) => e.name).firstOrNull ?? id;
    _busy('Switching to $name', 'Scene balance', 0);
    try {
      final r = await native.setEngine(id, _progress);
      engine = r['engine'] as String;
      adjustable = r['adjustable'] as bool;
      _newRenders();
      telemetry.event('engine', {'engine': engine});
    } on native.PakonError catch (e) {
      error = e.message;
      telemetry.error('Error', 'engine $id: ${e.message}');
    } finally {
      busy = null;
      notifyListeners();
    }
  }

  /// One colour balance for the roll ([on]) or each frame its own.
  Future<void> setColourLock(bool on) async {
    if (on == colourLock) return;
    error = null;
    try {
      await native.setColourLock(on);
      colourLock = on;
      _newRenders();
      telemetry.event('colour_lock', {'on': on});
    } on native.PakonError catch (e) {
      error = e.message;
      telemetry.error('Error', 'colour lock: ${e.message}');
    } finally {
      notifyListeners();
    }
  }

  void setEdit(Edit e, {int? frame}) {
    edits[frame ?? selected] = e;
    notifyListeners();
  }

  /// [f] on every picked frame.
  void editPicked(Edit Function(Edit) f) {
    for (final i in picked) {
      edits[i] = f(edits[i]);
    }
    notifyListeners();
  }

  /// The picked frames' value of slider [key], or null when they differ.
  int? pickedValue(String key) {
    final vs = {for (final i in picked) edits[i][key]};
    return vs.length == 1 ? vs.first : null;
  }

  bool get pickedHaveColour => picked.any((i) => edits[i].hasColour);

  /// Back to as cut: no colour edits, upright as shot (the picked frames, or [frame]).
  void reset({int? frame}) {
    for (final i in frame != null ? {frame} : picked) {
      edits[i] = Edit(rotate: autoRotate[i]);
    }
    notifyListeners();
  }

  /// Copy the current frame's colour; [pasteColour] puts it on the picked frames (each keeps its turn).
  void copyColour() {
    copied = edit;
    note = 'Colour of frame ${selected + 1} copied';
    notifyListeners();
  }

  void pasteColour() {
    final from = copied;
    if (from == null) return;
    editPicked((e) => e.withColourOf(from));
  }

  void toggleChecked(int i) {
    checked.contains(i) ? checked.remove(i) : checked.add(i);
    notifyListeners();
  }

  void checkAll(bool on) {
    checked = on ? {for (var i = 0; i < scans.length; i++) i} : {};
    notifyListeners();
  }

  void setSharpen(String s) {
    sharpen = s;
    notifyListeners();
  }

  void setPicking(bool on) {
    picking = on;
    notifyListeners();
  }

  /// Make the spot at [x], [y] (0..1 across the shown picture) of the selected frame grey with the colour sliders.
  Future<void> pickNeutral(double x, double y) async {
    if (!adjustable || pickBusy) return;
    final i = selected, e = edits[i];
    final others = {...picked}..remove(i);
    pickBusy = true;
    picking = false;
    error = note = null;
    notifyListeners();
    try {
      final r = await native.pickNeutral(i, _json(e), x, y);
      final got = e.withClicks('cr', r['red'] as int).withClicks('mg', r['green'] as int).withClicks('yb', r['blue'] as int);
      edits[i] = got;
      // the other picked frames move by as much
      for (final k in others) {
        var o = edits[k];
        for (final s in ['cr', 'mg', 'yb']) {
          final m = sliders.firstWhere((x) => x.key == s).max;
          o = o.withClicks(s, (o[s] + got[s] - e[s]).clamp(-m, m));
        }
        edits[k] = o;
      }
      if (r['at_limit'] == true) note = 'A colour slider reached its end: the spot is as grey as the sliders go.';
    } on native.PakonError catch (err) {
      error = err.message;
      telemetry.error('Error', 'white balance pick: ${err.message}');
    } finally {
      pickBusy = false;
      notifyListeners();
    }
  }

  // ── previews ──────────────────────────────────────────────────────────────

  final _cache = <String, Uint8List>{}; // insertion-ordered: least recently used first
  final _scanCache = <String, Future<Uint8List>>{};
  final _inFlight = <String, Future<Uint8List>>{};
  static const _cacheMax = 300;

  /// Renders running in the library at once; waiting ones start in order, the main view's first.
  static const _parallel = 4;
  int _running = 0;
  final _waiting = Queue<Completer<void>>();

  void _newRenders() {
    generation++;
    _cache.clear();
    _inFlight.clear();
  }

  /// Scan [i] whole, quickly inverted (cached).
  Future<Uint8List> scanImage(int i, int px) => _scanCache.putIfAbsent('$i|$px', () => _limited(px > 600, () => native.scanPreview(i, px)));

  /// External engine `Adjust::extra` slots for [e]: per-frame sliders from [e], roll-level checks/choices from [engineRoll].
  List<int>? _extraFor(Edit e) {
    final eng = currentEngine;
    if (eng == null || !eng.external || eng.controls.isEmpty) return null;
    final vals = [
      for (final c in eng.controls)
        switch (c) {
          SliderControl() => e[c.id] * c.unit,
          CheckControl() || ChoiceControl() => engineOption(c.slot),
          HiddenControl() => 0,
        },
    ];
    return vals.any((v) => v != 0) ? vals : null;
  }

  /// The JSON a preview or the export renders [e] with.
  Map<String, dynamic> _json(Edit e, {bool sharpened = false}) => {
        ...e.toJson(colour: adjustable, extra: adjustable ? _extraFor(e) : null),
        if (sharpened && adjustable) 'sharpen': sharpen,
      };

  /// Frame [i] with [e], its long side at [px] or under (cached). [urgent]: ahead of the queued ones.
  Future<Uint8List> render(int i, Edit e, int px, {bool sharpened = false, bool urgent = false}) {
    final extra = adjustable ? _extraFor(e) : null;
    final extraKey = extra == null ? '' : '|x=${extra.join(',')}';
    final key = '$generation|$i|${e.key}$extraKey|${sharpened ? sharpen : ''}|$px';
    final hit = _cache.remove(key);
    if (hit != null) {
      _cache[key] = hit; // most recent last
      return SynchronousFuture(hit);
    }
    return _inFlight[key] ??= () async {
      final gen = generation;
      try {
        final bytes = await _limited(urgent, () => native.preview(i, _json(e, sharpened: sharpened), px));
        if (gen == generation) {
          _cache[key] = bytes;
          while (_cache.length > _cacheMax) {
            _cache.remove(_cache.keys.first);
          }
        }
        return bytes;
      } finally {
        _inFlight.remove(key);
      }
    }();
  }

  Future<T> _limited<T>(bool urgent, Future<T> Function() f) async {
    if (_running < _parallel) {
      _running++;
    } else {
      final c = Completer<void>();
      urgent ? _waiting.addFirst(c) : _waiting.addLast(c);
      await c.future; // the slot is handed over by the one finishing
    }
    try {
      return await f();
    } finally {
      if (_waiting.isNotEmpty) {
        _waiting.removeFirst().complete();
      } else {
        _running--;
      }
    }
  }

  // ── export ────────────────────────────────────────────────────────────────

  void setExportDir(String d) {
    exportDir = d;
    notifyListeners();
  }

  void toggleFormat(String f) {
    formats.contains(f) ? formats.remove(f) : formats.add(f);
    notifyListeners();
  }

  /// Export the checked frames into [exportTo] as [formats].
  Future<void> export() async {
    final out = exportTo;
    error = null;
    exported = null;
    final list = checked.toList()..sort();
    _busy('Exporting ${list.length} frame${list.length == 1 ? '' : 's'}', 'Scene balance', 0);
    final clock = Stopwatch()..start();
    try {
      final r = await native.export({
        'out': out,
        'frames': list,
        'edits': [for (final e in edits) _json(e)],
        'sharpen': adjustable ? sharpen : 'off',
        'formats': formats.toList(),
      }, _progress);
      exported = (r['folder'] as String, r['count'] as int);
      telemetry.event('export_done', {
        'frames': list.length,
        'of': scans.length,
        'formats': (formats.toList()..sort()).join(','),
        'engine': engine,
        'colour_lock': colourLock,
        'sharpen': adjustable ? sharpen : 'off',
        'adjusted': edits.where((e) => e.hasColour).length,
        'seconds': clock.elapsed.inSeconds,
      });
    } on native.PakonError catch (e) {
      error = e.message;
      telemetry.error('ExportFailed', e.message);
    } finally {
      busy = null;
      notifyListeners();
    }
  }

  // ── session: pakon-invert.json beside the raws ────────────────────────────

  String get _sessionFile => '${sessionDir ?? folder}/pakon-invert.json';

  /// Where earlier builds kept it: read when there is no pakon-invert.json yet.
  String? get _oldSessionFile => sessionDir == null ? '$folder/inversion/roll.json' : null;
  Timer? _saveTimer;

  /// What was last written (or read): nothing is written when it has not changed.
  String? _saved;

  /// The roll as the session file keeps it: per raw (by name) its box and edit; the roll's settings.
  Map<String, dynamic> _session() => {
        'version': 1,
        'engine': engine,
        if (engineRoll.values.any((l) => l.any((v) => v != 0))) 'engine_roll': engineRoll,
        'colour_lock': colourLock,
        'sharpen': sharpen,
        if (measureInset > 0) 'measure_inset': measureInset,
        'formats': formats.toList()..sort(),
        if (exportDir != null) 'export_dir': exportDir,
        'frames': [
          for (var i = 0; i < scans.length; i++)
            {
              'raw': scans[i].name,
              'box': [boxes[i].rect.left, boxes[i].rect.top, boxes[i].rect.right, boxes[i].rect.bottom, boxes[i].angle],
              if (i < edits.length) 'edit': edits[i].toSession(),
              if (i < autoRotate.length) 'upright': autoRotate[i],
              if (!checked.contains(i)) 'skip': true,
            },
        ],
      };

  /// Nothing changed from what opening the folder gives: no reason to leave a file beside the raws.
  bool get _untouched =>
      !colourLock &&
      engineRoll.values.every((l) => l.every((v) => v == 0)) &&
      sharpen == 'off' &&
      measureInset == 0 &&
      exportDir == null &&
      checked.length == scans.length &&
      [for (var i = 0; i < scans.length; i++) boxes[i] == scans[i].found].every((same) => same) &&
      [for (var i = 0; i < edits.length; i++) i < autoRotate.length && edits[i].key == Edit(rotate: autoRotate[i]).key].every((same) => same);

  void _saveSoon() {
    if (!isOpen || busy != null) return;
    _saveTimer?.cancel();
    _saveTimer = Timer(const Duration(milliseconds: 800), saveSession);
  }

  /// Write the session file now (when the roll differs from what it was saved or opened as).
  void saveSession() {
    _saveTimer?.cancel();
    if (!isOpen) return;
    final text = const JsonEncoder.withIndent('  ').convert(_session());
    if (text == _saved) return;
    final f = File(_sessionFile);
    if (!f.existsSync() && _untouched) return;
    try {
      f.parent.createSync(recursive: true);
      final tmp = File('$_sessionFile.tmp')..writeAsStringSync(text);
      tmp.renameSync(_sessionFile);
      _saved = text;
    } on FileSystemException catch (e) {
      error = 'Could not save the session: ${e.message} (${e.path})';
      telemetry.error('SessionNotSaved', '${e.message} (${e.path}) ${e.osError ?? ''}');
    }
  }

  /// The boxes, edits and settings from the session file, for the raws that are still there.
  Future<void> _restore() async {
    var f = File(_sessionFile);
    if (!f.existsSync() && _oldSessionFile != null) f = File(_oldSessionFile!);
    if (!f.existsSync()) return;
    try {
      final m = jsonDecode(f.readAsStringSync()) as Map<String, dynamic>;
      final byName = {for (final fr in (m['frames'] as List).cast<Map<String, dynamic>>()) fr['raw'] as String: fr};
      var found = 0;
      final ups = <int>[], eds = <Edit>[];
      for (var i = 0; i < scans.length; i++) {
        final fr = byName[scans[i].name];
        if (fr == null) {
          ups.add(0);
          eds.add(const Edit());
          continue;
        }
        found++;
        boxes[i] = _box(fr['box'] as List);
        if (fr['skip'] == true) checked.remove(i);
        ups.add((fr['upright'] as num?)?.toInt() ?? 0);
        eds.add(fr['edit'] == null ? Edit(rotate: ups[i]) : Edit.fromSession(fr['edit'] as Map<String, dynamic>));
      }
      if (found == 0) return;
      // edits on frames never cut are only kept with their upright turn, which the next cut corrects
      if (byName.values.any((fr) => fr['upright'] != null)) {
        autoRotate = ups;
        edits = eds;
      }
      engine = m['engine'] as String? ?? engine;
      if (m['engine_roll'] case final Map er) {
        engineRoll = {for (final e in er.entries) e.key as String: [for (final v in e.value as List) (v as num).toInt()]};
      }
      sharpen = m['sharpen'] as String? ?? sharpen;
      measureInset = ((m['measure_inset'] as num?)?.toDouble() ?? 0).clamp(0.0, 0.25);
      formats = {...((m['formats'] as List?) ?? ['tiff']).cast<String>()};
      exportDir = m['export_dir'] as String?;
      if (m['colour_lock'] == true) {
        await native.setColourLock(true);
        colourLock = true;
      }
      _saved = const JsonEncoder.withIndent('  ').convert(_session());
      note = 'Restored the boxes and edits of $found frame${found == 1 ? '' : 's'}';
    } on Object catch (e) {
      note = 'The saved session could not be read ($e): starting fresh';
    }
  }

  @override
  void dispose() {
    saveSession();
    native.close();
    super.dispose();
  }
}
