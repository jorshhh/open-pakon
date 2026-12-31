// Builds the Rust library (rust/crates/pakon-invert, over pakon-folder and pakon-roll in the same workspace) with cargo and
// bundles it as the app's code asset `package:pakon_invert/pakon_invert.dart`.
import 'dart:io';

import 'package:code_assets/code_assets.dart';
import 'package:hooks/hooks.dart';

const _crates = ['pakon-fdia', 'fdia-core', 'pakon-folder', 'pakon-roll', 'pakon-image', 'pakon-oem', 'pakon-proto'];

void main(List<String> args) async {
  await build(args, (input, output) async {
    if (!input.config.buildCodeAssets) return;
    final code = input.config.code;
    // the repository's Rust workspace: apps/invert is two folders down
    final rust = input.packageRoot.resolve('../../rust/');
    final native = rust.resolve('crates/pakon-invert/');
    final targetDir = input.outputDirectoryShared.resolve('cargo/');
    final Uri lib;
    if (code.targetOS == OS.linux) {
      // no Linux app: only tool/windows/build.sh asks, for the assets bundle (Linux's are Windows's), and it builds
      // the DLL itself
      return;
    } else if (code.targetOS == OS.macOS) {
      lib = await _cargoMac(code, native, targetDir);
    } else if (code.targetOS == OS.windows) {
      lib = await _cargoWindows(code, native, targetDir);
    } else {
      throw UnsupportedError('pakon_invert builds for macOS and Windows only (asked for ${code.targetOS})');
    }
    output.assets.code.add(CodeAsset(
      package: input.packageName,
      name: 'pakon_invert.dart',
      linkMode: DynamicLoadingBundled(),
      file: lib,
    ));

    // run again when any Rust source it builds from changes (cargo itself is incremental)
    final lib_ = Directory.fromUri(rust.resolve('crates/'));
    final roots = [
      Directory.fromUri(native.resolve('src/')),
      for (final c in _crates) Directory('${lib_.path}$c/src'),
    ];
    output.dependencies.addAll([
      rust.resolve('Cargo.toml'),
      rust.resolve('Cargo.lock'),
      native.resolve('Cargo.toml'),
      for (final c in _crates) Uri.file('${lib_.path}$c/Cargo.toml'),
      for (final d in roots)
        if (d.existsSync())
          for (final f in d.listSync(recursive: true))
            if (f is File && f.path.endsWith('.rs')) f.uri,
    ]);
  });
}

Future<void> _run(Uri native, List<String> args, Map<String, String> env) async {
  final result = await Process.run('cargo', args, workingDirectory: native.toFilePath(), environment: env, runInShell: true);
  if (result.exitCode != 0) {
    throw Exception('cargo build failed (${result.exitCode}):\n${result.stdout}\n${result.stderr}');
  }
}

Future<Uri> _cargoMac(CodeConfig code, Uri native, Uri targetDir) async {
  final target = switch (code.targetArchitecture) {
    Architecture.arm64 => 'aarch64-apple-darwin',
    Architecture.x64 => 'x86_64-apple-darwin',
    final a => throw UnsupportedError('no Rust target for $a'),
  };
  final home = Platform.environment['HOME'] ?? '';
  // Xcode starts builds with a short PATH: cargo and cmake (Unicorn is built from source) live here
  final path = ['$home/.cargo/bin', '/opt/homebrew/bin', '/usr/local/bin', Platform.environment['PATH'] ?? ''].join(':');
  // the hook's environment is stripped: bindgen (Unicorn's bindings) needs the SDK to find the C headers
  final sdk = await Process.run('xcrun', ['--sdk', 'macosx', '--show-sdk-path']);
  await _run(native, ['build', '--release', '--lib', '--target', target, '--target-dir', targetDir.toFilePath()], {
    'PATH': path,
    'MACOSX_DEPLOYMENT_TARGET': code.macOS.deploymentVersion.major.toString(),
    if (sdk.exitCode == 0) 'SDKROOT': (sdk.stdout as String).trim(),
  });
  return targetDir.resolve('$target/release/libpakon_invert.dylib');
}

/// On Windows, with Visual Studio's C++ tools, CMake and LLVM (bindgen) installed: the MSVC target.
Future<Uri> _cargoWindows(CodeConfig code, Uri native, Uri targetDir) async {
  final target = switch (code.targetArchitecture) {
    Architecture.x64 => 'x86_64-pc-windows-msvc',
    Architecture.arm64 => 'aarch64-pc-windows-msvc',
    final a => throw UnsupportedError('no Rust target for $a'),
  };
  final profile = Platform.environment['USERPROFILE'] ?? '';
  final path = ['$profile\\.cargo\\bin', Platform.environment['PATH'] ?? ''].join(';');
  await _run(native, ['build', '--release', '--lib', '--target', target, '--target-dir', targetDir.toFilePath()], {
    'PATH': path,
    // the C runtime linked in: pakon_invert.dll needs no VC++ redistributable of its own
    'RUSTFLAGS': '-C target-feature=+crt-static',
  });
  return targetDir.resolve('$target/release/pakon_invert.dll');
}
