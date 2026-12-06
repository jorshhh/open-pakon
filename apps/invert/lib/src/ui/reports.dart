// Crash reports and usage statistics (../telemetry.dart): asked once; the top bar's menu changes it.

import 'package:flutter/widgets.dart';
import 'package:shadcn_ui/shadcn_ui.dart';

import '../telemetry.dart';

const _crashesTip = 'When something fails: the error message.';
const _usageTip = 'Steps opened; how many frames are opened, cut and exported, and how long that takes; the raw type; '
    'the colour engine, formats and settings used.';
const _never = 'Never: photos, file or folder names. Reports carry a random ID; turning both off forgets it.';

/// The first-launch question, at the bottom right, until it is answered.
class ConsentPrompt extends StatefulWidget {
  const ConsentPrompt({super.key});
  @override
  State<ConsentPrompt> createState() => _ConsentPromptState();
}

class _ConsentPromptState extends State<ConsentPrompt> {
  bool crashes = true, usage = true, details = false;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: telemetry,
      builder: (context, _) {
        if (!telemetry.available || telemetry.asked) return const SizedBox();
        final theme = ShadTheme.of(context);
        return Positioned(
          right: 20,
          bottom: 72,
          child: ShadCard(
            width: 340,
            title: const Text('Help improve Pakon Invert'),
            description: const Text('Send anonymous reports? No photos, nothing personal.'),
            footer: Row(
              children: [
                ShadButton(onPressed: () => telemetry.setConsent(usage: usage, crashes: crashes), child: const Text('Save')),
                const SizedBox(width: 8),
                ShadButton.ghost(onPressed: () => telemetry.setConsent(usage: false, crashes: false), child: const Text('No thanks')),
              ],
            ),
            child: Padding(
              padding: const EdgeInsets.symmetric(vertical: 12),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  ShadCheckbox(value: crashes, onChanged: (v) => setState(() => crashes = v), label: const Text('Crash reports')),
                  const SizedBox(height: 8),
                  ShadCheckbox(value: usage, onChanged: (v) => setState(() => usage = v), label: const Text('Usage statistics')),
                  const SizedBox(height: 10),
                  GestureDetector(
                    onTap: () => setState(() => details = !details),
                    child: MouseRegion(
                      cursor: SystemMouseCursors.click,
                      child: Text(details ? "What's sent? ▾" : "What's sent? ▸", style: theme.textTheme.small),
                    ),
                  ),
                  if (details)
                    Padding(
                      padding: const EdgeInsets.only(top: 6),
                      child: Text('Crash reports: $_crashesTip\n\nUsage: $_usageTip\n\n$_never', style: theme.textTheme.muted.copyWith(fontSize: 12)),
                    ),
                ],
              ),
            ),
          ),
        );
      },
    );
  }
}

/// The top bar's reports menu: one switch for each kind.
class ReportsMenu extends StatefulWidget {
  const ReportsMenu({super.key});
  @override
  State<ReportsMenu> createState() => _ReportsMenuState();
}

class _ReportsMenuState extends State<ReportsMenu> {
  final _popover = ShadPopoverController();

  @override
  void dispose() {
    _popover.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    if (!telemetry.available) return const SizedBox();
    return ShadPopover(
      controller: _popover,
      popover: (context) => ListenableBuilder(
        listenable: telemetry,
        builder: (context, _) {
          final theme = ShadTheme.of(context);
          return SizedBox(
            width: 300,
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('Anonymous reports', style: theme.textTheme.small.copyWith(fontWeight: FontWeight.w600)),
                const SizedBox(height: 12),
                ShadCheckbox(
                  value: telemetry.crashes,
                  onChanged: (v) => telemetry.setConsent(usage: telemetry.usage, crashes: v),
                  label: const Text('Crash reports'),
                  sublabel: const Text(_crashesTip),
                ),
                const SizedBox(height: 10),
                ShadCheckbox(
                  value: telemetry.usage,
                  onChanged: (v) => telemetry.setConsent(usage: v, crashes: telemetry.crashes),
                  label: const Text('Usage statistics'),
                  sublabel: const Text(_usageTip),
                ),
                const SizedBox(height: 12),
                Text(_never, style: theme.textTheme.muted.copyWith(fontSize: 12)),
              ],
            ),
          );
        },
      ),
      child: ShadIconButton.ghost(
        icon: const Icon(LucideIcons.chartNoAxesColumn, size: 16),
        onPressed: _popover.toggle,
      ),
    );
  }
}
