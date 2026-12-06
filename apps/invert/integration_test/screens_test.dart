// Screenshots of every step on a real roll, for looking at the UI (not a check).
// flutter test integration_test/screens_test.dart -d macos --dart-define=RAWS=/raws --dart-define=OUT=/out \
//   --dart-define=WORK=/out/work [--dart-define=SIZE=1100x720]
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:pakon_invert/main.dart';
import 'package:pakon_invert/src/roll.dart';

const raws = String.fromEnvironment('RAWS');
const out = String.fromEnvironment('OUT');
// the window in logical pixels, e.g. 1100x720 (the smallest the app allows)
const size = String.fromEnvironment('SIZE', defaultValue: '1440x900');

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('screens', (tester) async {
    if (raws.isEmpty || out.isEmpty) return markTestSkipped('needs --dart-define=RAWS=... and OUT=...');
    final wh = [for (final v in size.split('x')) double.parse(v) * 2];
    tester.view.physicalSize = Size(wh[0], wh[1]);
    tester.view.devicePixelRatio = 2;
    final key = GlobalKey();
    final roll = Roll(sessionDir: '$out/session');
    await tester.pumpWidget(RepaintBoundary(key: key, child: PakonInvert(roll: roll)));

    Future<void> settle([int ms = 2500]) async {
      for (var t = 0; t < ms; t += 250) {
        await tester.runAsync(() => Future.delayed(const Duration(milliseconds: 250)));
        await tester.pump();
      }
    }

    Future<void> shot(String name, [int ms = 2500]) async {
      await settle(ms);
      final b = key.currentContext!.findRenderObject()! as RenderRepaintBoundary;
      final png = await tester.runAsync(() async {
        final img = await b.toImage(pixelRatio: 1);
        return (await img.toByteData(format: ui.ImageByteFormat.png))!.buffer.asUint8List();
      });
      File('$out/$name.png').writeAsBytesSync(png!);
    }

    await shot('0_open_empty');
    await tester.runAsync(() => roll.open(raws));
    await shot('1_frames');
    await tester.runAsync(() => roll.go(Step.adjust));
    await shot('2_adjust');
    roll.pick(3, range: true);
    roll.editPicked((e) => e.withClicks('cr', 3));
    await shot('2b_adjust_four_picked');
    roll.setView(AdjustView.grid);
    await shot('2c_adjust_grid', 6000);
    roll.setView(AdjustView.one);
    roll.select(0);
    await tester.runAsync(() => roll.go(Step.export));
    roll.toggleChecked(2);
    await shot('3_export', 4000);
    roll.go(Step.open);
    await shot('4_open_with_roll');
  });
}
