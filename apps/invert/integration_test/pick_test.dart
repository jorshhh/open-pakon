// The white balance picker takes a real click on the large frame, also one whose pointer moves a few pixels
// between press and release (a trackpad click does); the zoom around the frame used to swallow those.
// flutter test integration_test/pick_test.dart -d macos --dart-define=RAWS=/raws --dart-define=WORK=/out/work
//   [--dart-define=PICK=x,y]   a grey spot on frame 1 (0..1, default 0.78,0.45)
import 'dart:io';

import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:pakon_invert/main.dart';
import 'package:pakon_invert/src/roll.dart';

const raws = String.fromEnvironment('RAWS');
const work = String.fromEnvironment('WORK');
const pick = String.fromEnvironment('PICK', defaultValue: '0.78,0.45');

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('a click with a wobble picks grey', (tester) async {
    if (raws.isEmpty) return markTestSkipped('needs --dart-define=RAWS=...');
    final old = File('$work/session/pakon-invert.json');
    if (old.existsSync()) old.deleteSync();
    final roll = Roll(sessionDir: '$work/session');
    await tester.runAsync(() => roll.open(raws));
    await tester.pumpWidget(PakonInvert(roll: roll));
    await tester.runAsync(() => roll.go(Step.adjust));
    roll.select(0);
    await tester.pump();

    // wait for the large frame's picture
    final picture = find.descendant(of: find.byType(InteractiveViewer), matching: find.byType(Image));
    for (var n = 0; n < 200 && picture.evaluate().isEmpty; n++) {
      await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 100)));
      await tester.pump();
    }

    final [px, py] = pick.split(',').map(double.parse).toList();
    for (final wobble in [Offset.zero, const Offset(3, 2), const Offset(6, -4)]) {
      roll.reset();
      await tester.sendKeyEvent(LogicalKeyboardKey.keyW);
      await tester.pump();
      expect(roll.picking, isTrue, reason: 'W arms the picker');
      expect(picture, findsOneWidget);

      final r = tester.getRect(picture);
      final at = Offset(r.left + r.width * px, r.top + r.height * py);
      final mouse = await tester.startGesture(at, kind: PointerDeviceKind.mouse, buttons: kPrimaryButton);
      await tester.pump();
      if (wobble != Offset.zero) {
        await mouse.moveBy(wobble);
        await tester.pump();
      }
      await mouse.up();
      await tester.pump();
      expect(roll.pickBusy, isTrue, reason: 'the click (moved $wobble) reached the picker');
      while (roll.pickBusy) {
        await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 50)));
      }
      await tester.pump();
      expect(roll.error, isNull);
      expect([roll.edit['cr'], roll.edit['mg'], roll.edit['yb']], isNot([0, 0, 0]), reason: 'the sliders moved');
    }
  });
}
