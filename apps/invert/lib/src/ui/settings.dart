// Settings, the last tab (as openpakon's): the reports, help, about.
import 'dart:io';

import 'package:flutter/widgets.dart';
import 'package:shadcn_ui/shadcn_ui.dart';

import '../telemetry.dart';
import 'reports.dart';

const _source = 'https://github.com/jorshhh/open-pakon/tree/main/apps/invert';

/// Opens a web or mailto: link with the system's app.
void openLink(String url) => Platform.isWindows
    ? Process.run('rundll32', ['url.dll,FileProtocolHandler', url])
    : Process.run('open', [url]);

class SettingsPage extends StatelessWidget {
  const SettingsPage({super.key});

  @override
  Widget build(BuildContext context) {
    final theme = ShadTheme.of(context);
    final muted = theme.textTheme.muted.copyWith(fontSize: 13);
    return SingleChildScrollView(
      padding: const EdgeInsets.symmetric(vertical: 32, horizontal: 24),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 560),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              ListenableBuilder(
                listenable: telemetry,
                builder: (context, _) {
                  final on = telemetry.available;
                  return ShadCard(
                    title: const Text('Privacy'),
                    description: const Text('Anonymous reports show what breaks on other computers.'),
                    child: Padding(
                      padding: const EdgeInsets.only(top: 16),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          ShadCheckbox(
                            enabled: on,
                            value: on && telemetry.crashes,
                            onChanged: (v) => telemetry.setConsent(usage: telemetry.usage, crashes: v),
                            label: const Text('Crash reports'),
                            sublabel: const Text(crashesTip),
                          ),
                          const SizedBox(height: 12),
                          ShadCheckbox(
                            enabled: on,
                            value: on && telemetry.usage,
                            onChanged: (v) => telemetry.setConsent(usage: v, crashes: telemetry.crashes),
                            label: const Text('Usage statistics'),
                            sublabel: const Text(usageTip),
                          ),
                          const SizedBox(height: 16),
                          Text(on ? '$neverSent Sent to a self-hosted Rybbit, not a third party.' : 'This build sends no reports.', style: muted),
                        ],
                      ),
                    ),
                  );
                },
              ),
              const SizedBox(height: 16),
              ShadCard(
                title: const Text('Help'),
                description: const Text('Something wrong? Write with what you did and what you saw.'),
                child: Padding(
                  padding: const EdgeInsets.only(top: 16),
                  child: Row(
                    children: [
                      ShadButton.outline(
                        leading: const Icon(LucideIcons.mail, size: 16),
                        onPressed: () => openLink('mailto:jorsh@jor.sh?subject=${Uri.encodeComponent('Pakon Invert ${Telemetry.version}')}'),
                        child: const Text('Report a problem'),
                      ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: 16),
              ShadCard(
                title: const Text('About'),
                child: Padding(
                  padding: const EdgeInsets.only(top: 8),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text('Pakon Invert ${Telemetry.version}. Not affiliated with Kodak or Pakon.', style: muted),
                      const SizedBox(height: 4),
                      ShadButton.link(
                        padding: EdgeInsets.zero,
                        size: ShadButtonSize.sm,
                        onPressed: () => openLink(_source),
                        child: const Text('Source code (AGPL)'),
                      ),
                    ],
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
