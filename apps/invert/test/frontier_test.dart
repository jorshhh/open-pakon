// External colour engines (Frontier): control parsing, Edit.toJson extra slots, and AdjustPanel controls.
import 'dart:io';

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:pakon_invert/src/edit.dart';
import 'package:pakon_invert/src/roll.dart';
import 'package:pakon_invert/src/ui/adjust_panel.dart';
import 'package:shadcn_ui/shadcn_ui.dart';

Widget _app(Widget child) => ShadApp(
      theme: ShadThemeData(colorScheme: const ShadZincColorScheme.dark(), brightness: Brightness.dark),
      home: SingleChildScrollView(child: SizedBox(width: 320, child: child)),
    );

Engine _frontier() => Engine(
      'fdia',
      'Frontier',
      "The look of Fuji's Frontier minilab software, for colour negatives.",
      true,
      external: true,
      controls: [
        EngineControl.fromJson(0, {
          'id': 'ht_highlight',
          'name': 'Highlights',
          'about': 'Adjust highlight contrast with Frontier Hyper-Tone.',
          'slider': {'max': 25, 'unit': 2, 'less': 'Softer highlights', 'more': 'Harder highlights'},
        }),
        EngineControl.fromJson(1, {
          'id': 'ht_shadow',
          'name': 'Shadows',
          'about': 'Adjust shadow contrast with Frontier Hyper-Tone.',
          'slider': {'max': 25, 'unit': 2, 'less': 'Softer shadows', 'more': 'Harder shadows'},
        }),
        EngineControl.fromJson(2, {'id': 'ht_mode', 'name': 'Hyper Tone', 'about': '', 'hidden': {}}),
        EngineControl.fromJson(3, {
          'id': 'faces',
          'name': 'Face detector',
          'about': '',
          'check': {'on': 0, 'off': 1},
        }),
        EngineControl.fromJson(4, {
          'id': 'uo',
          'name': 'Under / over',
          'about': 'Automatic correction for under- and over-exposed negatives.',
          'choice': {
            'options': [
              [4, 'Off'],
              [1, 'Weak'],
              [0, 'Normal'],
              [3, 'Strong'],
            ],
          },
        }),
      ],
    );

void main() {
  test('Edit.toJson includes extra only when non-zero and Edit.key tracks extra sliders', () {
    const plain = Edit();
    expect(plain.toJson(extra: [0, 0, 0, 0, 0]).containsKey('extra'), isFalse);
    expect(plain.toJson(extra: [4, 0, 0, 1, 3])['extra'], [4, 0, 0, 1, 3]);

    final hi = plain.withClicks('ht_highlight', 3);
    expect(hi.key, isNot(equals(plain.key)));
    expect(Edit.fromSession(hi.toSession()).key, hi.key);
  });

  testWidgets('AdjustPanel shows Frontier roll and frame controls', (tester) async {
    final tmp = Directory.systemTemp.createTempSync('pakon-invert-frontier-');
    addTearDown(() => tmp.deleteSync(recursive: true));
    final roll = Roll(sessionDir: tmp.path);
    roll.scans = [Scan('DSC00001.ARW', 6000, 4000, const Box(Rect.fromLTRB(0, 0, 1, 1)))];
    roll.boxes = [roll.scans.first.found];
    roll.edits = [const Edit()];
    roll.autoRotate = [0];
    roll.engines = [Engine('psi3', 'PSI 3', 'Kodak PSI 3', true), _frontier()];
    roll.engine = 'fdia';
    roll.adjustable = true;

    await tester.pumpWidget(_app(AdjustPanel(roll: roll)));
    expect(find.text('Frontier'), findsOneWidget);
    expect(find.text('Face detector'), findsOneWidget);
    expect(find.text('Under / over'), findsOneWidget);
    expect(find.text('Normal'), findsOneWidget);
    expect(find.text('Highlights'), findsOneWidget);
    expect(find.text('Shadows'), findsOneWidget);

    // Toggling Face detector sets slot 3 to off (1) and back to on (0).
    roll.setEngineOption(3, 1);
    expect(roll.engineOption(3), 1);
    roll.setEngineOption(3, 0);
    expect(roll.engineOption(3), 0);
    await tester.pump(const Duration(seconds: 1));
  });
}
