// The tooltips open over plain widgets: the "i" on hover and on click, a Tip around text on hover.
import 'package:flutter/gestures.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:pakon_invert/src/ui/common.dart';
import 'package:shadcn_ui/shadcn_ui.dart';

Widget _app(Widget child) => ShadApp(
  theme: ShadThemeData(colorScheme: const ShadZincColorScheme.dark(), brightness: Brightness.dark),
  home: Center(child: child),
);

void main() {
  testWidgets('the i opens on hover', (tester) async {
    await tester.pumpWidget(_app(const InfoTip('why it is so')));
    expect(find.text('why it is so'), findsNothing);
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: Offset.zero);
    await mouse.moveTo(tester.getCenter(find.byType(InfoTip)));
    await tester.pump(const Duration(milliseconds: 200));
    await tester.pumpAndSettle();
    expect(find.text('why it is so'), findsOneWidget);
    await mouse.moveTo(Offset.zero);
    await tester.pumpAndSettle();
    expect(find.text('why it is so'), findsNothing);
  });

  testWidgets('the i opens on click', (tester) async {
    await tester.pumpWidget(_app(const InfoTip('why it is so')));
    await tester.tap(find.byType(InfoTip));
    await tester.pumpAndSettle();
    expect(find.text('why it is so'), findsOneWidget);
  });

  testWidgets('a Tip around text opens on hover', (tester) async {
    await tester.pumpWidget(_app(const Tip('Double-click for 0', child: Text('+3'))));
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: Offset.zero);
    await mouse.moveTo(tester.getCenter(find.text('+3')));
    await tester.pumpAndSettle();
    expect(find.text('Double-click for 0'), findsOneWidget);
  });
}
