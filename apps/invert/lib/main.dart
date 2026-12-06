import 'package:flutter/services.dart';

import 'dart:ui' show AppExitResponse;

import 'package:flutter/widgets.dart';
import 'package:shadcn_ui/shadcn_ui.dart';

import 'src/native.dart' as native;
import 'src/roll.dart';
import 'src/telemetry.dart';
import 'src/ui/common.dart';
import 'src/ui/reports.dart';
import 'src/ui/settings.dart';
import 'src/ui/steps.dart';

void main() {
  // what the last run left in the work folder (a crash, a forced quit): no roll is open yet
  native.clearWork();
  telemetry.start();
  runApp(const PakonInvert());
}

/// Zinc, dark: near-black surfaces, hairline borders, white for what is primary.
final _theme = ShadThemeData(
  brightness: Brightness.dark,
  colorScheme: const ShadZincColorScheme.dark(background: Color(0xFF09090B), card: Color(0xFF0F0F12), popover: Color(0xFF111114)),
  radius: BorderRadius.circular(8),
  // messages at the top left, under the top bar (48): at the bottom right they covered the side panel's controls
  primaryToastTheme: const ShadToastTheme(alignment: Alignment.topLeft, offset: Offset(16, 60)),
  destructiveToastTheme: const ShadToastTheme(alignment: Alignment.topLeft, offset: Offset(16, 60)),
);

class PakonInvert extends StatelessWidget {
  const PakonInvert({super.key, this.roll});

  /// The roll to show (tests); else a new one.
  final Roll? roll;

  @override
  Widget build(BuildContext context) {
    return ShadApp(
      title: 'Pakon Invert',
      theme: _theme,
      darkTheme: _theme,
      home: Shell(roll: roll),
    );
  }
}

class Shell extends StatefulWidget {
  const Shell({super.key, this.roll});
  final Roll? roll;
  @override
  State<Shell> createState() => _ShellState();
}

class _ShellState extends State<Shell> {
  late final Roll roll = widget.roll ?? Roll();
  String? _shownError, _shownNote;
  Step? _shownStep;

  /// Settings is showing instead of the roll's step.
  bool _settings = false;

  void _showSettings(bool on) {
    if (on == _settings) return;
    setState(() => _settings = on);
    telemetry.pageview(on ? 'settings' : (roll.isOpen ? roll.step : Step.open).name);
  }

  /// A step's tab: out of Settings, then to the step.
  void _goStep(Step s) {
    _showSettings(false);
    roll.go(s);
  }

  /// Quitting writes the session file first (it is otherwise written a moment after each change), then closes
  /// the roll, which deletes its files in the work folder.
  late final _life = AppLifecycleListener(
    onExitRequested: () async {
      roll.saveSession();
      native.close();
      return AppExitResponse.exit;
    },
  );

  @override
  void initState() {
    super.initState();
    roll.addListener(_onRoll);
    _life;
    _shownStep = Step.open;
    telemetry.pageview('open');
    // development: `flutter run --dart-define=OPEN=/path/to/raws` opens that folder at start
    const open = String.fromEnvironment('OPEN');
    if (open.isNotEmpty) roll.open(open);
  }

  @override
  void dispose() {
    _life.dispose();
    roll.dispose();
    super.dispose();
  }

  void _onRoll() {
    if (roll.error != null && roll.error != _shownError) {
      _shownError = roll.error;
      ShadToaster.of(context)
          .show(ShadToast.destructive(title: const Text('Something went wrong'), description: Text(roll.error!), duration: const Duration(seconds: 8)));
    }
    final at = roll.isOpen ? roll.step : Step.open;
    if (at != _shownStep) {
      _shownStep = at;
      if (!_settings) telemetry.pageview(at.name);
    }
    if (roll.note != null && roll.note != _shownNote) {
      _shownNote = roll.note;
      ShadToaster.of(context).show(ShadToast(description: Text(roll.note!)));
    }
    setState(() {});
  }

  /// The step's main action (the button at the bottom right), for ⌘↩.
  VoidCallback? get _main => switch (roll.isOpen ? roll.step : Step.open) {
    Step.open => roll.isOpen ? () => roll.go(Step.frames) : null,
    Step.frames => () => roll.go(Step.adjust),
    Step.adjust => () => roll.go(Step.export),
    Step.export => roll.checked.isNotEmpty && roll.formats.isNotEmpty ? roll.export : null,
  };

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final Widget step = switch (roll.isOpen ? roll.step : Step.open) {
      Step.open => OpenStep(roll: roll),
      Step.frames => FramesStep(roll: roll),
      Step.adjust => AdjustStep(roll: roll),
      Step.export => ExportStep(roll: roll),
    };
    return ColoredBox(
      color: theme.colorScheme.background,
      child: Stack(
        children: [
          Column(
            children: [
              _TopBar(roll: roll),
              Expanded(
                child: CallbackShortcuts(
                  bindings: {
                    const SingleActivator(LogicalKeyboardKey.enter, meta: true): () => roll.busy == null && !_settings ? _main?.call() : null,
                    const SingleActivator(LogicalKeyboardKey.keyO, meta: true): () => roll.busy == null ? pickFolder(roll) : null,
                    const SingleActivator(LogicalKeyboardKey.comma, meta: true): () => _showSettings(!_settings),
                  },
                  child: _settings ? const SettingsPage() : step,
                ),
              ),
              _StepTabs(roll: roll, settings: _settings, onStep: _goStep, onSettings: () => _showSettings(true)),
            ],
          ),
          const ConsentPrompt(),
          if (roll.busy case final b?) ...[
            const ModalBarrier(dismissible: false, color: Color(0xA0000000)),
            Center(
              child: ShadCard(
                width: 380,
                title: Text(b.title),
                description: Text(b.step.isEmpty ? 'Working…' : b.step),
                child: Padding(
                  padding: const EdgeInsets.only(top: 16),
                  child: ShadProgress(value: b.pct > 0 ? b.pct : null),
                ),
              ),
            ),
          ],
        ],
      ),
    );
  }
}

class _TopBar extends StatelessWidget {
  const _TopBar({required this.roll});
  final Roll roll;

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final cs = theme.colorScheme;
    return Container(
      height: 48,
      padding: const EdgeInsets.symmetric(horizontal: 16),
      decoration: BoxDecoration(
        color: cs.background,
        border: Border(bottom: BorderSide(color: cs.border)),
      ),
      child: Row(
        children: [
          Icon(LucideIcons.aperture, size: 18, color: cs.foreground),
          const SizedBox(width: 8),
          Text('Pakon Invert', style: theme.textTheme.small.copyWith(fontWeight: FontWeight.w600)),
          Expanded(
            child: roll.folder == null
                ? const SizedBox()
                : Row(
                    children: [
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 10),
                        child: Text('/', style: theme.textTheme.muted),
                      ),
                      Flexible(
                        child: Tip(
                          roll.folder,
                          child: Text(
                            '${native.baseName(roll.folder!)}  ·  ${roll.scans.length} frames',
                            overflow: TextOverflow.ellipsis,
                            style: theme.textTheme.muted.copyWith(fontSize: 13),
                          ),
                        ),
                      ),
                    ],
                  ),
          ),
          // the Open step has its own button
          if (roll.isOpen && roll.step != Step.open)
            ShadButton.ghost(
              size: ShadButtonSize.sm,
              leading: const Icon(LucideIcons.folderOpen, size: 16),
              onPressed: () => pickFolder(roll),
              child: const Text('Open folder'),
            ),
        ],
      ),
    );
  }
}

/// The steps along the bottom, in order, and the way on to the next.
class _StepTabs extends StatelessWidget {
  const _StepTabs({required this.roll, required this.settings, required this.onStep, required this.onSettings});
  final Roll roll;

  /// Settings is showing: its tab is on, and the step's hints and action are hidden.
  final bool settings;
  final void Function(Step) onStep;
  final VoidCallback onSettings;

  static const _steps = [
    (Step.open, 'Open', LucideIcons.folderOpen),
    (Step.frames, 'Frames', LucideIcons.crop),
    (Step.adjust, 'Adjust', LucideIcons.slidersHorizontal),
    (Step.export, 'Export', LucideIcons.download),
  ];

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final cs = theme.colorScheme;
    final at = roll.isOpen ? roll.step : Step.open;
    final n = roll.scans.length, checked = roll.checked.length;
    // the step's main action, always at the right
    final Widget? action = settings ? null : switch (at) {
      Step.open when roll.isOpen => ShadButton(
        trailing: const Icon(LucideIcons.arrowRight, size: 16),
        onPressed: () => roll.go(Step.frames),
        child: const Text('Frames'),
      ),
      Step.open => null,
      Step.frames => Tip(
        '$mod ↩',
        child: ShadButton(trailing: const Icon(LucideIcons.arrowRight, size: 16), onPressed: () => roll.go(Step.adjust), child: Text('Adjust $n frames')),
      ),
      Step.adjust => Tip(
        '$mod ↩',
        child: ShadButton(trailing: const Icon(LucideIcons.arrowRight, size: 16), onPressed: () => roll.go(Step.export), child: const Text('Export')),
      ),
      Step.export => Tip(
        checked == 0 ? 'Click frames to include them' : (roll.formats.isEmpty ? 'Pick a format' : '$mod ↩'),
        child: ShadButton(
          enabled: checked > 0 && roll.formats.isNotEmpty,
          leading: const Icon(LucideIcons.download, size: 16),
          onPressed: roll.export,
          child: Text('Export $checked frame${checked == 1 ? '' : 's'}'),
        ),
      ),
    };
    return Container(
      height: 56,
      padding: const EdgeInsets.symmetric(horizontal: 12),
      decoration: BoxDecoration(
        color: cs.background,
        border: Border(top: BorderSide(color: cs.border)),
      ),
      child: Row(
        children: [
          Container(
            padding: const EdgeInsets.all(3),
            decoration: BoxDecoration(color: cs.muted.withValues(alpha: 0.5), borderRadius: BorderRadius.circular(10)),
            child: Row(
              children: [
                for (final (s, name, icon) in _steps)
                  _Tab(name: name, icon: icon, on: !settings && s == at, enabled: s == Step.open || roll.isOpen, onTap: () => onStep(s)),
                Container(width: 1, height: 18, margin: const EdgeInsets.symmetric(horizontal: 4), color: cs.border),
                _Tab(name: 'Settings', icon: LucideIcons.settings, on: settings, enabled: true, onTap: onSettings),
              ],
            ),
          ),
          const SizedBox(width: 24),
          Expanded(child: settings ? const SizedBox() : KeyHints(stepHints(roll))),
          const SizedBox(width: 16),
          ?action,
        ],
      ),
    );
  }
}

class _Tab extends StatelessWidget {
  const _Tab({required this.name, required this.icon, required this.on, required this.enabled, required this.onTap});
  final String name;
  final IconData icon;
  final bool on, enabled;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final cs = theme.colorScheme;
    final fg = !enabled ? cs.mutedForeground.withValues(alpha: 0.4) : (on ? cs.foreground : cs.mutedForeground);
    return GestureDetector(
      onTap: enabled ? onTap : null,
      child: MouseRegion(
        cursor: enabled ? SystemMouseCursors.click : SystemMouseCursors.basic,
        child: AnimatedContainer(
          duration: const Duration(milliseconds: 150),
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 7),
          decoration: BoxDecoration(
            color: on ? cs.background : null,
            borderRadius: BorderRadius.circular(7),
            border: Border.all(color: on ? cs.border : const Color(0x00000000)),
          ),
          child: Row(
            children: [
              Icon(icon, size: 15, color: fg),
              const SizedBox(width: 6),
              Text(
                name,
                style: theme.textTheme.small.copyWith(color: fg, fontWeight: on ? FontWeight.w600 : FontWeight.w500),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
