// The real library from Dart through the app's steps: open a folder of raws, move a box, cut, adjust (white
// balance picker, one colour for the roll, engine), export.
// flutter test integration_test -d macos --dart-define=RAWS=/path/to/raws --dart-define=OUT=/path/to/out \
//   --dart-define=WORK=/path/to/out/work [--dart-define=PICK=x,y]
// PICK: a grey spot on frame 1 (0..1, default 0.78,0.45).
import 'dart:io';
import 'dart:ui' show Rect;

import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:pakon_invert/src/native.dart' as native;
import 'package:pakon_invert/src/roll.dart';

const raws = String.fromEnvironment('RAWS');
const out = String.fromEnvironment('OUT');
const pick = String.fromEnvironment('PICK', defaultValue: '0.78,0.45');

List<double> _nums(String s) => [for (final v in s.split(',')) double.parse(v)];

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('open, frames, adjust, export', (tester) async {
    if (raws.isEmpty || out.isEmpty) return markTestSkipped('needs --dart-define=RAWS=... and OUT=...');
    // start fresh: a session left by an earlier run would be restored
    final old = File('$out/session/pakon-invert.json');
    if (old.existsSync()) old.deleteSync();
    final roll = Roll(sessionDir: '$out/session');
    final steps = <String>[];
    roll.addListener(() {
      if (roll.busy case final b?) steps.add(b.step);
    });
    final log = StringBuffer();

    // Open: every scan decoded, its picture found
    await tester.runAsync(() => roll.open(raws));
    expect(roll.error, isNull);
    expect(roll.scans, isNotEmpty);
    expect(roll.step, Step.frames);
    expect(steps, isNotEmpty, reason: 'progress reached Dart');
    for (final s in roll.scans) {
      log.writeln('${s.name} ${s.w}x${s.h} found ${s.found}');
    }
    File('$out/scan_0.jpg').writeAsBytesSync((await tester.runAsync(() => roll.scanImage(0, 1200)))!);

    // Frames: frame 2's box drawn by hand as a portrait half of what was found
    final f = roll.scans[1].found.rect;
    roll.select(1);
    roll.setBox(1, Box(Rect.fromLTRB(f.left, f.top, f.left + f.width * 0.45, f.bottom), 2.5));
    expect(roll.boxesChanged, isTrue);

    // Adjust: cutting happens on the way
    await tester.runAsync(() => roll.go(Step.adjust));
    expect(roll.error, isNull);
    expect(roll.step, Step.adjust);
    expect(roll.autoRotate[1], 270, reason: 'a portrait box is stored turned and turned back');
    roll.select(0);
    final e0 = roll.edit;
    final plain = (await tester.runAsync(() => roll.render(0, roll.edit, 800)))!;
    expect(plain.sublist(0, 2), [0xFF, 0xD8], reason: 'a JPEG');
    File('$out/frame_0.jpg').writeAsBytesSync(plain);
    File('$out/frame_1_portrait_box.jpg').writeAsBytesSync((await tester.runAsync(() => roll.render(1, roll.edits[1], 800)))!);

    // white balance picker: a red cast on the backdrop (light grey, right of the subject) comes back out
    final cast = roll.edit.withClicks('cr', 8).withClicks('mg', -3);
    roll.setEdit(cast);
    final (px, py) = (_nums(pick)[0], _nums(pick)[1]);
    final r = (await tester.runAsync(() => native.pickNeutral(0, cast.toJson(), px, py)))!;
    final residual = (r['residual'] as List).map((v) => (v as num).toDouble().abs()).reduce((a, b) => a > b ? a : b);
    log.writeln('picker: cast cr+8 mg-3 -> red ${r['red']} green ${r['green']} blue ${r['blue']}, residual ${r['residual']}');
    expect(residual, lessThan(0.02), reason: 'the patch renders grey');
    await tester.runAsync(() => roll.pickNeutral(px, py));
    expect(roll.error, isNull);
    expect(roll.edit['cr'], lessThan(8), reason: 'the red cast came out');
    File('$out/frame_0_cast.jpg').writeAsBytesSync((await tester.runAsync(() => roll.render(0, cast, 800)))!);
    File('$out/frame_0_picked.jpg').writeAsBytesSync((await tester.runAsync(() => roll.render(0, roll.edit, 800)))!);

    // one colour for the roll: the same frame renders differently, and the switch survives a new cut
    roll.setEdit(roll.edit.withColourOf(e0));
    await tester.runAsync(() => roll.setColourLock(true));
    expect(roll.error, isNull);
    expect(roll.colourLock, isTrue);
    final locked = (await tester.runAsync(() => roll.render(0, roll.edit, 800)))!;
    expect(locked, isNot(equals(plain)), reason: 'frame 1 takes the roll\'s colour');
    File('$out/frame_0_locked.jpg').writeAsBytesSync(locked);

    await tester.runAsync(() => roll.setEngine('psi24'));
    expect(roll.error, isNull);
    expect(roll.engine, 'psi24');

    // Export: frames 1 and 2, TIFF and JPEG
    await tester.runAsync(() => roll.go(Step.export));
    roll.checked = {0, 1};
    roll.formats = {'tiff', 'jpeg'};
    expect(roll.exportTo, raws, reason: 'with no folder picked, exports go beside the raws');
    roll.setExportDir('$out/export');
    expect(roll.exportTo, '$out/export/${native.baseName(raws)}', reason: 'a folder named as the raws\' in the one picked');
    await tester.runAsync(roll.export);
    expect(roll.error, isNull);
    expect(roll.exported!.$2, 2);
    for (final i in [0, 1]) {
      final name = roll.scans[i].name.split('.').first;
      expect(File('${roll.exportTo}/TIFF/$name.tif').existsSync(), isTrue);
      expect(File('${roll.exportTo}/JPEG/$name.jpg').existsSync(), isTrue);
    }

    // Session: written beside the raws (here $out/session), read back when the folder is opened again
    roll.saveSession();
    expect(File('$out/session/pakon-invert.json').existsSync(), isTrue);
    final again = Roll(sessionDir: '$out/session');
    await tester.runAsync(() => again.open(raws));
    expect(again.error, isNull);
    expect(again.boxes[1], roll.boxes[1], reason: 'the hand-drawn box comes back');
    expect(again.edits[0].key, roll.edits[0].key, reason: 'the edits come back');
    expect(again.colourLock, roll.colourLock);
    expect(again.engine, roll.engine);
    expect(again.checked, roll.checked);
    expect(again.note, startsWith('Restored'));
    await tester.runAsync(() => again.go(Step.adjust));
    expect(again.error, isNull);
    expect(again.edits[1].key, roll.edits[1].key, reason: 'cutting again keeps the edits and their turn');
    File('$out/log.txt').writeAsStringSync(log.toString());
  });
}
