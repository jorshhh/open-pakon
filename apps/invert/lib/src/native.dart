// The Rust library (native/src/lib.rs) through dart:ffi. Its calls block, so each runs in a short-lived
// isolate; progress comes back to this isolate through a listener callback.
@DefaultAsset('package:pakon_invert/pakon_invert.dart')
library;

import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';

typedef _ProgressC = Void Function(Pointer<Utf8>, Double);

@Native<Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>, Pointer<NativeFunction<_ProgressC>>)>(symbol: 'pf_open')
external Pointer<Utf8> _open(Pointer<Utf8> repo, Pointer<Utf8> work, Pointer<Utf8> folder, Pointer<NativeFunction<_ProgressC>> cb);

@Native<Pointer<Uint8> Function(Size, Size, Pointer<Size>)>(symbol: 'pf_scan_preview')
external Pointer<Uint8> _scanPreview(int i, int px, Pointer<Size> len);

@Native<Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>, Pointer<NativeFunction<_ProgressC>>)>(symbol: 'pf_frame')
external Pointer<Utf8> _frame(Pointer<Utf8> boxes, Pointer<Utf8> engine, Pointer<NativeFunction<_ProgressC>> cb);

@Native<Pointer<Utf8> Function(Pointer<Utf8>, Pointer<NativeFunction<_ProgressC>>)>(symbol: 'pf_set_engine')
external Pointer<Utf8> _setEngine(Pointer<Utf8> engine, Pointer<NativeFunction<_ProgressC>> cb);

@Native<Pointer<Uint8> Function(Size, Pointer<Utf8>, Size, Pointer<Size>)>(symbol: 'pf_preview')
external Pointer<Uint8> _preview(int i, Pointer<Utf8> edit, int px, Pointer<Size> len);

@Native<Pointer<Utf8> Function()>(symbol: 'pf_last_error')
external Pointer<Utf8> _lastError();

@Native<Pointer<Utf8> Function(Pointer<Utf8>, Pointer<NativeFunction<_ProgressC>>)>(symbol: 'pf_export')
external Pointer<Utf8> _export(Pointer<Utf8> request, Pointer<NativeFunction<_ProgressC>> cb);

@Native<Pointer<Utf8> Function(Size, Pointer<Utf8>, Double, Double)>(symbol: 'pf_pick_neutral')
external Pointer<Utf8> _pickNeutral(int i, Pointer<Utf8> edit, double x, double y);

@Native<Pointer<Utf8> Function(Bool)>(symbol: 'pf_set_colour_lock')
external Pointer<Utf8> _setColourLock(bool on);

@Native<Void Function()>(symbol: 'pf_close')
external void _close();

@Native<Void Function(Pointer<Utf8>)>(symbol: 'pf_free_string')
external void _freeString(Pointer<Utf8> s);

@Native<Void Function(Pointer<Uint8>, Size)>(symbol: 'pf_free_bytes')
external void _freeBytes(Pointer<Uint8> p, int len);

/// What a progress callback gets: a step's name and 0..1.
typedef Progress = void Function(String step, double pct);

class PakonError implements Exception {
  PakonError(this.message);
  final String message;
  @override
  String toString() => message;
}

String _take(Pointer<Utf8> p) {
  final s = p.toDartString();
  _freeString(p);
  return s;
}

Map<String, dynamic> _result(String json) {
  final v = jsonDecode(json) as Map<String, dynamic>;
  if (v['ok'] != true) throw PakonError(v['error'] as String? ?? 'failed');
  return v;
}

/// [call] in a new isolate. Its own function, so the closure sent captures nothing else of the caller's.
Future<String> _off(String Function(int cb) call, int cb) => Isolate.run(() => call(cb));

/// Runs [call] (given the callback's address) off this isolate, with [progress] fed meanwhile.
Future<Map<String, dynamic>> _withProgress(Progress? progress, String Function(int cb) call) async {
  final listener = NativeCallable<_ProgressC>.listener((Pointer<Utf8> step, double pct) {
    final s = _take(step);
    progress?.call(s, pct);
  });
  try {
    return _result(await _off(call, listener.nativeFunction.address));
  } finally {
    // the listener may still have messages queued: let them run first
    await Future<void>.delayed(Duration.zero);
    listener.close();
  }
}

/// The last part of [path], a folder or file, with / or \\ (Windows) between parts.
String baseName(String path) => path.split(RegExp(r'[/\\]+')).lastWhere((p) => p.isNotEmpty, orElse: () => path);

/// The user's home folder.
String? homeDir() => Platform.environment[Platform.isWindows ? 'USERPROFILE' : 'HOME'];

/// Where the colour engine's resources (oem/, profiles/) are: in the app's Flutter assets (the bundle's on
/// macOS, data\ beside the .exe on Windows).
String resourcesDir() {
  final exe = File(Platform.resolvedExecutable).parent;
  final bundled = Platform.isWindows
      ? '${exe.path}\\data\\flutter_assets\\assets\\pakon'
      : '${exe.parent.path}/Frameworks/App.framework/Resources/flutter_assets/assets/pakon';
  if (Directory('$bundled/oem').existsSync()) return bundled;
  throw PakonError('The colour engine resources are missing from the app ($bundled). Run tool/sync_resources.sh and build again.');
}

/// The work folder (the roll's ribbon, several GB for a roll of camera raws); test runs put it elsewhere with
/// `--dart-define=WORK=/path`.
String workDir() {
  const override = String.fromEnvironment('WORK');
  final dir = Directory(override.isNotEmpty
      ? override
      : Platform.isWindows
          ? '${Platform.environment['LOCALAPPDATA'] ?? Directory.systemTemp.path}\\pakon-invert\\work'
          : '${Platform.environment['HOME']}/Library/Caches/pakon-invert/work');
  dir.createSync(recursive: true);
  return dir.path;
}

/// Delete the files in the work folder: a roll's decoded scans and ribbon (several GB), left by a roll that
/// was open when the app last quit or crashed. Its folders, if any, stay. Call it with no roll open.
void clearWork() {
  try {
    for (final f in Directory(workDir()).listSync()) {
      if (f is File) f.deleteSync();
    }
  } on FileSystemException {
    // a file still in use or already gone: the next open clears it
  }
}

/// Open the folder of raws [folder]: each scan decoded and its picture found. `scans`: each `name`, `w`,
/// `h`, `box` ([x0, y0, x1, y1] in 0..1 before the turn, and the turn in degrees clockwise).
Future<Map<String, dynamic>> openFolder(String folder, Progress progress) {
  final repo = resourcesDir(), work = workDir();
  return _withProgress(progress, (cb) {
    return using((a) => _take(_open(repo.toNativeUtf8(allocator: a), work.toNativeUtf8(allocator: a), folder.toNativeUtf8(allocator: a), Pointer.fromAddress(cb))));
  });
}

/// Scan [i] whole, quickly inverted, its long side at [px] or under, as JPEG bytes.
Future<Uint8List> scanPreview(int i, int px) async {
  final r = await Isolate.run(() => using((a) {
        final len = a<Size>();
        return _bytes(_scanPreview(i, px, len), len.value);
      }));
  if (r is String) throw PakonError(r);
  return r as Uint8List;
}

/// Cut every scan to its box ([x0, y0, x1, y1] in 0..1 each) and prepare the previews with [engine]:
/// `frames` (each `rotate`), `engines`, `adjustable`, `engine`. Each frame's colour is measured only inside
/// its box with [measureInset] (0..0.45) of each side left out.
Future<Map<String, dynamic>> frame(List<List<double>> boxes, String engine, Progress progress, {double measureInset = 0}) {
  final json = jsonEncode({'boxes': boxes, 'measure_inset': measureInset});
  return _withProgress(progress, (cb) => using((a) => _take(_frame(json.toNativeUtf8(allocator: a), engine.toNativeUtf8(allocator: a), Pointer.fromAddress(cb)))));
}

/// Prepare the previews again with colour engine [engine].
Future<Map<String, dynamic>> setEngine(String engine, Progress progress) {
  return _withProgress(progress, (cb) => using((a) => _take(_setEngine(engine.toNativeUtf8(allocator: a), Pointer.fromAddress(cb)))));
}

/// Bytes the library handed out, copied and given back; or its error.
Object _bytes(Pointer<Uint8> p, int len) {
  if (p == nullptr) return _take(_lastError());
  final bytes = Uint8List.fromList(p.asTypedList(len));
  _freeBytes(p, len);
  return bytes;
}

/// Frame [i] rendered with [edit] (see Edit.toJson), its long side at [px] or under, as JPEG bytes.
Future<Uint8List> preview(int i, Map<String, dynamic> edit, int px) async {
  final json = jsonEncode(edit);
  final r = await Isolate.run(() => using((a) {
        final len = a<Size>();
        return _bytes(_preview(i, json.toNativeUtf8(allocator: a), px, len), len.value);
      }));
  if (r is String) throw PakonError(r);
  return r as Uint8List;
}

/// Export: `out`, `frames`, `edits`, `sharpen`, `formats` (`tiff`, `jpeg`); gives `folder`,
/// `count`, `files`.
Future<Map<String, dynamic>> export(Map<String, dynamic> request, Progress progress) {
  final json = jsonEncode(request);
  return _withProgress(progress, (cb) => using((a) => _take(_export(json.toNativeUtf8(allocator: a), Pointer.fromAddress(cb)))));
}

/// The white balance picker: the colour clicks (`red`, `green`, `blue`) that render the spot ([x], [y], 0..1
/// across the picture as [edit] turns it) of frame [i] grey, and `at_limit` when a slider ran out.
Future<Map<String, dynamic>> pickNeutral(int i, Map<String, dynamic> edit, double x, double y) async {
  final json = jsonEncode(edit);
  return _result(await Isolate.run(() => using((a) => _take(_pickNeutral(i, json.toNativeUtf8(allocator: a), x, y)))));
}

/// One colour balance for the whole roll ([on]) or each frame its own; `colour`, the roll's.
Future<Map<String, dynamic>> setColourLock(bool on) async => _result(await Isolate.run(() => _take(_setColourLock(on))));

void close() => _close();
