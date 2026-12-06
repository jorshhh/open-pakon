// Frames' and Adjust's keys on a real roll: frame switching, moving, sizing, straightening, copy and paste of a box;
// the sliders' letters, picking a run, turn, mirror, reset, grid, original.
// flutter test integration_test/keys_test.dart -d macos --dart-define=RAWS=/raws --dart-define=WORK=/out/work
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:pakon_invert/main.dart';
import 'package:pakon_invert/src/roll.dart';

const raws = String.fromEnvironment('RAWS');
const work = String.fromEnvironment('WORK');

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('framing keys', (tester) async {
    if (raws.isEmpty) return markTestSkipped('needs --dart-define=RAWS=...');
    // start fresh: a session left by an earlier run would be restored
    final old = File('$work/session/pakon-invert.json');
    if (old.existsSync()) old.deleteSync();
    final roll = Roll(sessionDir: '$work/session');
    await tester.runAsync(() => roll.open(raws));
    await tester.pumpWidget(PakonInvert(roll: roll));
    await tester.pump();

    Future<void> key(LogicalKeyboardKey k, {List<LogicalKeyboardKey> held = const []}) async {
      for (final h in held) {
        await tester.sendKeyDownEvent(h);
      }
      await tester.sendKeyEvent(k);
      for (final h in held.reversed) {
        await tester.sendKeyUpEvent(h);
      }
      await tester.pump();
    }

    expect(roll.step, Step.frames);
    await key(LogicalKeyboardKey.arrowRight);
    expect(roll.selected, 1);
    await key(LogicalKeyboardKey.end);
    expect(roll.selected, roll.scans.length - 1);
    await key(LogicalKeyboardKey.home);
    expect(roll.selected, 0);

    final b0 = roll.boxes[0];
    await key(LogicalKeyboardKey.arrowRight, held: [LogicalKeyboardKey.altLeft]);
    expect(roll.boxes[0].rect.center.dx, greaterThan(b0.rect.center.dx), reason: '⌥→ moves right');
    expect(roll.boxes[0].rect.width, closeTo(b0.rect.width, 1e-9));
    await key(LogicalKeyboardKey.arrowUp, held: [LogicalKeyboardKey.metaLeft, LogicalKeyboardKey.shiftLeft]);
    expect(roll.boxes[0].rect.height, greaterThan(b0.rect.height + 0.01), reason: '⌘⇧↑ ten steps taller');
    await key(LogicalKeyboardKey.bracketRight, held: [LogicalKeyboardKey.shiftLeft]);
    expect(roll.boxes[0].angle, closeTo(b0.angle + 1, 1e-6), reason: '⇧] one degree');
    await key(LogicalKeyboardKey.digit0);
    expect(roll.boxes[0].angle, 0);

    await key(LogicalKeyboardKey.keyC, held: [LogicalKeyboardKey.metaLeft]);
    final copied = roll.boxes[0];
    await key(LogicalKeyboardKey.arrowRight);
    await key(LogicalKeyboardKey.keyV, held: [LogicalKeyboardKey.metaLeft]);
    expect(roll.boxes[1], copied, reason: '⌘V pastes the copied box');
    await key(LogicalKeyboardKey.keyA);
    expect(roll.boxes[1], roll.scans[1].found, reason: 'A resets');
    await key(LogicalKeyboardKey.arrowLeft);
    await key(LogicalKeyboardKey.keyA);
    expect(roll.boxes[0], b0);

    // Adjust
    await tester.runAsync(() => roll.go(Step.adjust));
    await tester.pump();
    expect(roll.step, Step.adjust);
    roll.select(0);
    await tester.pump();
    final rot0 = roll.edit.rotate;
    await key(LogicalKeyboardKey.keyR);
    await key(LogicalKeyboardKey.keyR);
    expect(roll.edit['cr'], 2, reason: 'R twice: two clicks of red');
    await key(LogicalKeyboardKey.keyB, held: [LogicalKeyboardKey.shiftLeft]);
    expect(roll.edit['yb'], -1, reason: '⇧B: more yellow');
    await key(LogicalKeyboardKey.keyD, held: [LogicalKeyboardKey.altLeft]);
    expect(roll.edit['dn'], 5, reason: '⌥D: five clicks darker');
    await key(LogicalKeyboardKey.arrowRight, held: [LogicalKeyboardKey.shiftLeft]);
    await key(LogicalKeyboardKey.arrowRight, held: [LogicalKeyboardKey.shiftLeft]);
    expect(roll.picked, {0, 1, 2}, reason: '⇧→ twice picks a run of three');
    await key(LogicalKeyboardKey.keyS);
    expect([for (final i in [0, 1, 2]) roll.edits[i]['sat']], [1, 1, 1], reason: 'S on every picked frame');
    await key(LogicalKeyboardKey.bracketRight);
    expect(roll.edits[0].rotate, (rot0 + 90) % 360, reason: '] turns right');
    await key(LogicalKeyboardKey.keyH);
    expect(roll.edits[1].flipH, isTrue, reason: 'H mirrors');
    await key(LogicalKeyboardKey.space);
    expect(roll.view, AdjustView.grid);
    await key(LogicalKeyboardKey.space);
    expect(roll.view, AdjustView.one);
    await key(LogicalKeyboardKey.backslash);
    expect(roll.original, isTrue);
    await key(LogicalKeyboardKey.backslash);
    await key(LogicalKeyboardKey.digit0);
    expect([for (final i in [0, 1, 2]) roll.edits[i].hasColour], [false, false, false], reason: '0 resets the picked frames');
  });
}
