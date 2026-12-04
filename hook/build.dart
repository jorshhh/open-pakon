// Builds the Rust library (native/, over crates/pakon-folder and ../pakon-macos's pakon-roll) with cargo and bundles it as the
// app's code asset `package:pakon_invert/pakon_invert.dart`.
import 'dart:io';

import 'package:code_assets/code_assets.dart';
import 'package:hooks/hooks.dart';

const _crates = ['pakon-roll', 'pakon-image', 'pakon-oem', 'pakon-proto'];

void main(List<String> args) async {
  await build(args, (input, output) async {
    if (!input.config.buildCodeAssets) return;
    final code = input.config.code;
    if (code.targetOS != OS.macOS) {
      throw UnsupportedError('pakon_invert builds for macOS only (asked for ${code.targetOS})');
    }
    final target = switch (code.targetArchitecture) {
      Architecture.arm64 => 'aarch64-apple-darwin',
      Architecture.x64 => 'x86_64-apple-darwin',
      final a => throw UnsupportedError('no Rust target for $a'),
    };
    final native = input.packageRoot.resolve('native/');
    final targetDir = input.outputDirectoryShared.resolve('cargo/');
    final home = Platform.environment['HOME'] ?? '';
    // Xcode starts builds with a short PATH: cargo and cmake (Unicorn is built from source) live here
    final path = ['$home/.cargo/bin', '/opt/homebrew/bin', '/usr/local/bin', Platform.environment['PATH'] ?? ''].join(':');
    // the hook's environment is stripped: bindgen (Unicorn's bindings) needs the SDK to find the C headers
    final sdk = await Process.run('xcrun', ['--sdk', 'macosx', '--show-sdk-path']);
    final result = await Process.run(
      'cargo',
      ['build', '--release', '--lib', '--target', target, '--target-dir', targetDir.toFilePath()],
      workingDirectory: native.toFilePath(),
      environment: {
        'PATH': path,
        'MACOSX_DEPLOYMENT_TARGET': code.macOS.deploymentVersion.major.toString(),
        if (sdk.exitCode == 0) 'SDKROOT': (sdk.stdout as String).trim(),
      },
      runInShell: true,
    );
    if (result.exitCode != 0) {
      throw Exception('cargo build failed (${result.exitCode}):\n${result.stdout}\n${result.stderr}');
    }
    final lib = targetDir.resolve('$target/release/libpakon_invert.dylib');
    output.assets.code.add(CodeAsset(
      package: input.packageName,
      name: 'pakon_invert.dart',
      linkMode: DynamicLoadingBundled(),
      file: lib,
    ));

    // run again when any Rust source it builds from changes (cargo itself is incremental)
    final lib_ = Directory.fromUri(input.packageRoot.resolve('../pakon-macos/rust/crates/'));
    final folder = input.packageRoot.resolve('crates/pakon-folder/');
    final roots = [
      Directory.fromUri(native.resolve('src/')),
      Directory.fromUri(folder.resolve('src/')),
      for (final c in _crates) Directory('${lib_.path}$c/src'),
    ];
    output.dependencies.addAll([
      input.packageRoot.resolve('Cargo.toml'),
      native.resolve('Cargo.toml'),
      folder.resolve('Cargo.toml'),
      for (final c in _crates) Uri.file('${lib_.path}$c/Cargo.toml'),
      for (final d in roots)
        if (d.existsSync())
          for (final f in d.listSync(recursive: true))
            if (f is File && f.path.endsWith('.rs')) f.uri,
    ]);
  });
}
