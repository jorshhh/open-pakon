// Crash reports and usage statistics, sent to a Rybbit instance (https://rybbit.com, open-source analytics),
// as openpakon's pakon-web telemetry.rs does.
//
// Where they go is set by the build, not the code: PAKON_RYBBIT_URL (the instance), PAKON_RYBBIT_SITE_ID and
// PAKON_RYBBIT_DOMAIN (the Rybbit site and its domain), from `--dart-define-from-file=release.env`. A build
// without them never sends anything and does not ask.
//
// Opt-in: nothing is sent until the user says yes in the first-launch prompt, and each kind has its own switch
// (the top bar's reports menu). Only release builds send, unless PAKON_TELEMETRY=1; PAKON_TELEMETRY=0 turns it
// off everywhere. The choice is kept in ~/Library/Application Support/dev.pakon.pakonInvert/settings.json on macOS,
// %LOCALAPPDATA%\pakon-invert\settings.json on Windows (beside the work folder; the uninstaller removes both).
//
// Events go straight to Rybbit's /api/track, dropped on any failure. Never sent: images, file or folder names
// (the open roll's folder and raw names, and the home folder, are taken out of error messages). The user is a
// random install ID that turning both switches off forgets.

import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';

const _url = String.fromEnvironment('PAKON_RYBBIT_URL');
const _siteId = String.fromEnvironment('PAKON_RYBBIT_SITE_ID');
const _domain = String.fromEnvironment('PAKON_RYBBIT_DOMAIN');
// the app's version on Windows, where there is no Info.plist: tool/windows/build.sh sets it from pubspec.yaml
const _windowsVersion = String.fromEnvironment('PAKON_VERSION');
const pages = ['open', 'frames', 'adjust', 'export', 'settings'];

final telemetry = Telemetry();

class Telemetry extends ChangeNotifier {
  Telemetry() {
    _load();
  }

  final _http = HttpClient()..connectionTimeout = const Duration(seconds: 8);
  Map<String, dynamic> _stored = {};

  /// The page being shown, for errors.
  String page = 'open';

  /// Names to take out of messages: the open roll's folder and raw file names.
  List<String> private = [];

  static String get _home => Platform.environment[Platform.isWindows ? 'USERPROFILE' : 'HOME'] ?? '';
  static File get _file => Platform.isWindows
      ? File('${Platform.environment['LOCALAPPDATA'] ?? _home}\\pakon-invert\\settings.json')
      : File('$_home/Library/Application Support/dev.pakon.pakonInvert/settings.json');

  void _load() {
    try {
      final all = jsonDecode(_file.readAsStringSync()) as Map<String, dynamic>;
      _stored = Map.of(all['telemetry'] as Map<String, dynamic>? ?? {});
    } on Object {
      _stored = {};
    }
  }

  void _save() {
    try {
      Map<String, dynamic> all = {};
      try {
        all = jsonDecode(_file.readAsStringSync()) as Map<String, dynamic>;
      } on Object {
        // first save
      }
      all['telemetry'] = _stored;
      _file.parent.createSync(recursive: true);
      _file.writeAsStringSync(const JsonEncoder.withIndent('  ').convert(all));
    } on Object catch (e) {
      debugPrint('telemetry choice not saved: $e');
    }
  }

  /// The build says where reports go (all three PAKON_RYBBIT_* set).
  static bool get configured => _url.isNotEmpty && _siteId.isNotEmpty && _domain.isNotEmpty;

  bool get available {
    if (!configured) return false;
    final flag = Platform.environment['PAKON_TELEMETRY'];
    return flag == null ? kReleaseMode : flag == '1';
  }

  bool get asked => _stored.containsKey('usage');
  bool get usage => _stored['usage'] == true;
  bool get crashes => _stored['crashes'] == true;

  void setConsent({required bool usage, required bool crashes}) {
    _stored['usage'] = usage;
    _stored['crashes'] = crashes;
    if (!(usage || crashes)) {
      _stored.remove('install_id'); // forget this install
    } else if ((_stored['install_id'] as String? ?? '').isEmpty) {
      final r = Random.secure();
      _stored['install_id'] = List.generate(16, (_) => r.nextInt(256).toRadixString(16).padLeft(2, '0')).join();
    }
    _save();
    notifyListeners();
    event('consent', {'usage': usage, 'crashes': crashes});
    if (usage) pageview(page);
  }

  bool _allowed(String kind) => available && _stored[kind] == true;

  /// No home folder, no folder or raw names; the tail when it is too long.
  String scrub(String text, int limit) {
    for (final p in [...private.where((p) => p.length > 2)]..sort((a, b) => b.length - a.length)) {
      text = text.replaceAll(p, p.contains('/') || p.contains('\\') ? '<folder>' : '<raw>');
    }
    // Windows's paths ignore case: C:\Users\Name and c:\users\name are the same folder
    if (_home.isNotEmpty) text = text.replaceAll(Platform.isWindows ? RegExp(RegExp.escape(_home), caseSensitive: false) : _home, '~');
    return text.length <= limit ? text : '…${text.substring(text.length - (limit - 1))}';
  }

  void _send(String kind, Map<String, dynamic> payload) {
    if (!_allowed(kind)) return;
    final body = {
      'site_id': _siteId,
      'hostname': _domain,
      'pathname': '/',
      'user_id': _stored['install_id'],
      'user_agent': _userAgent,
      'language': 'en',
      ...payload,
    };
    unawaited(() async {
      try {
        final req = await _http.postUrl(Uri.parse('${_url.replaceAll(RegExp(r'/+$'), '')}/api/track'));
        req.headers.contentType = ContentType.json;
        req.headers.set(HttpHeaders.userAgentHeader, _userAgent);
        req.write(jsonEncode(body));
        final res = await req.close().timeout(const Duration(seconds: 8));
        await res.drain<void>();
      } on Object catch (e) {
        debugPrint('telemetry: not sent ($e)'); // offline etc.: drop it
      }
    }());
  }

  /// A step of the app was shown.
  void pageview(String name) {
    page = name;
    if (!pages.contains(name)) return;
    _send('usage', {'type': 'pageview', 'pathname': '/$name', 'page_title': '${name[0].toUpperCase()}${name.substring(1)}'});
  }

  /// A usage event; [props] must be small and anonymous (no paths, no names).
  void event(String name, [Map<String, Object?> props = const {}]) {
    _send('usage', {
      'type': 'custom_event',
      'event_name': name,
      'pathname': '/$page',
      'properties': _cut(jsonEncode({...props, 'version': version}), 2048),
    });
  }

  /// A crash or failure report: Rybbit keeps 500 chars of message and 2000 of stack.
  void error(String kind, String message, [String stack = '']) {
    _send('crashes', {
      'type': 'error',
      'event_name': _cut(kind, 256),
      'pathname': '/$page',
      'properties': _cut(jsonEncode({'message': scrub(message, 500), 'stack': scrub(stack, 2000), 'version': version}), 4096),
    });
  }

  /// Report uncaught errors and send app_open. Call once at startup.
  void start() {
    if (!available) return;
    final flutter = FlutterError.onError;
    FlutterError.onError = (d) {
      error('FlutterError', d.exceptionAsString(), d.stack.toString());
      flutter?.call(d);
    };
    final platform = PlatformDispatcher.instance.onError;
    PlatformDispatcher.instance.onError = (e, s) {
      error('DartError', e.toString(), s.toString());
      return platform?.call(e, s) ?? false;
    };
    event('app_open', Platform.isWindows ? {'windows': _windows} : {'macos': _macos});
  }

  /// Windows's version, as 10.0.22631 (Windows 11 is 10.0 with a build of 22000 or more).
  static final String _windows = () {
    final m = RegExp(r'(\d+\.\d+)\D*\(Build (\d+)\)').firstMatch(Platform.operatingSystemVersion);
    return m == null ? '' : '${m[1]}.${m[2]}';
  }();

  static String _cut(String s, int limit) => s.length <= limit ? s : s.substring(0, limit);

  static final String _macos = () {
    if (!Platform.isMacOS) return '';
    try {
      return (Process.runSync('sw_vers', ['-productVersion']).stdout as String).trim();
    } on Object {
      return '';
    }
  }();

  /// The app's version from its Info.plist ("dev" when run from a checkout).
  static final String version = () {
    if (Platform.isWindows) {
      if (_windowsVersion.isEmpty) return 'dev';
      return kReleaseMode ? _windowsVersion : '$_windowsVersion-dev';
    }
    try {
      final plist = File('${File(Platform.resolvedExecutable).parent.parent.path}/Info.plist').readAsStringSync();
      final m = RegExp(r'<key>CFBundleShortVersionString</key>\s*<string>([^<]+)</string>').firstMatch(plist);
      if (m != null) return kReleaseMode ? m[1]! : '${m[1]}-dev';
    } on Object {
      // not in a bundle
    }
    return 'dev';
  }();

  /// Rybbit reads the OS from the user agent.
  static final String _userAgent = () {
    if (Platform.isWindows) {
      return 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) PakonInvert/$version';
    }
    final mac = (_macos.isEmpty ? '10.15.7' : _macos).replaceAll('.', '_');
    return 'Mozilla/5.0 (Macintosh; Intel Mac OS X $mac) AppleWebKit/605.1.15 (KHTML, like Gecko) PakonInvert/$version';
  }();
}
