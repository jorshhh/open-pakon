import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:pakon_invert/src/telemetry.dart';

void main() {
  test('a build without release.env never sends or asks', () {
    expect(Telemetry.configured, isFalse);
    expect(telemetry.available, isFalse);
  });

  test('scrub takes out the folder, the raw names and the home folder', () {
    final home = Platform.environment['HOME']!;
    telemetry.private = ['$home/Desktop/My Roll', 'DSC01189.ARW'];
    expect(telemetry.scrub('decode $home/Desktop/My Roll/DSC01189.ARW: bad header', 500), 'decode <folder>/<raw>: bad header');
    expect(telemetry.scrub('$home/Library/x', 500), '~/Library/x');
    expect(telemetry.scrub('abcdefghij', 5), '…ghij');
  });
}
