#!/bin/bash
# Build Pakon Invert for 64-bit Windows 10 or 11 on a Mac (or Linux): no Windows machine needed.
#
#   tool/windows/build.sh
#
# Output, in dist/windows/:
#   Pakon-Invert-Setup.exe        a per-user installer (installer.nsi): no administrator rights
#   Pakon-Invert-windows-x64.zip  the same app as a folder, to run without installing
#
# `flutter build windows` runs only on Windows, so this does its steps itself, as open-pakon's
# packaging/windows/build.sh does for the Rust app:
#
#   here, with Flutter:  the assets (`flutter build bundle`; Linux's are Windows's: same shaders) and the
#                        Dart kernel (Flutter's frontend server, for Windows, with pakon_invert.dll as the
#                        library behind native.dart's @Native functions)
#   in Docker (Dockerfile here: MinGW, Wine, Rust's x86_64-pc-windows-gnu, NSIS):
#     pakon_invert.dll   rust/crates/pakon-invert and the workspace's crates, cross-compiled with MinGW, linked statically
#     data/app.so        the kernel compiled ahead of time by Flutter's own gen_snapshot.exe, under Wine
#     Pakon Invert.exe   windows/runner, Flutter's C++ wrapper and the file_selector_windows plugin, built
#                        with MinGW against Flutter's prebuilt flutter_windows.dll
#
# The Windows engine files (flutter_windows.dll, gen_snapshot.exe, icudtl.dat) are downloaded once for the
# installed Flutter's engine, into build/windows-cross/engine/. Needs: Flutter, Docker, the colour engine's
# resources in assets/pakon (tool/sync_resources.sh).
#
# INVERT_VERSION (e.g. 0.2.0) overrides pubspec.yaml's version: the release workflow sets it from the tag.
#
# In-place updates (WinSparkle, windows/runner/updater.cpp): WinSparkle.dll goes beside the .exe (the
# repository's packaging/windows/winsparkle.sh, pinned), and the feed (the releases repository's latest
# appcast-windows.xml) and its key (packaging/macos/sparkle-public-key) are compiled in. INVERT_SPARKLE_FEED
# and INVERT_SPARKLE_PUBLIC_KEY replace them (a test).
#
# The installer is not signed, so SmartScreen warns the first time ("More info", then "Run anyway").
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
# REPO: the app (apps/invert); ROOT: the repository, with the Rust workspace in rust/
REPO="$(cd "$HERE/../.." && pwd)"
ROOT="$(cd "$REPO/../.." && pwd)"
OUT="$REPO/build/windows-cross"
DIST="$REPO/dist/windows"
NAME="Pakon Invert"
IMAGE=pakon-invert-win-build
TRIPLE=x86_64-pc-windows-gnu

# pubspec's version: 0.1.0+1 is version 0.1.0, build 1
FULL="${INVERT_VERSION:-$(sed -n 's/^version: *//p' "$REPO/pubspec.yaml")}"
VERSION="${FULL%%+*}"
BUILD="${FULL#*+}"; [ "$BUILD" != "$FULL" ] || BUILD=0
IFS=. read -r MAJOR MINOR PATCH <<<"$VERSION"

step() { printf '\n==> %s\n' "$*"; }

if [ "${1:-}" != --inside ]; then
    command -v flutter >/dev/null || { echo "needs Flutter" >&2; exit 1; }
    command -v docker >/dev/null || { echo "needs Docker" >&2; exit 1; }
    [ -d "$REPO/assets/pakon/oem" ] || { echo "no assets/pakon: run tool/sync_resources.sh" >&2; exit 1; }
    FLUTTER_ROOT="$(cd "$(dirname "$(readlink -f "$(command -v flutter)")")/.." && pwd)"
    ENGINE="$(cat "$FLUTTER_ROOT/bin/internal/engine.version")"
    SDK="$FLUTTER_ROOT/bin/cache/dart-sdk"
    mkdir -p "$OUT"
    cd "$REPO"

    step "assets"
    flutter pub get >/dev/null
    rm -rf "$OUT/flutter_assets"
    # the build hook skips Linux: the DLL is built below
    flutter build bundle --release --target-platform linux-x64 --asset-dir "$OUT/flutter_assets" >/dev/null
    rm -rf "$OUT/flutter_assets/native_assets"
    # where the engine finds the code asset native.dart names: beside the .exe
    NATIVE='{"format-version":[1,0,0],"native-assets":{"windows_x64":{"package:pakon_invert/pakon_invert.dart":["absolute","pakon_invert.dll"]}}}'
    printf '%s' "$NATIVE" > "$OUT/flutter_assets/NativeAssetsManifest.json"
    printf '%s' "$NATIVE" > "$OUT/native_assets.json"

    step "Dart kernel (Windows, release)"
    # reports as tool/release.sh sets them for macOS: from release.env, or none (the app never sends or asks)
    DEFINES=(-DPAKON_VERSION="$VERSION")
    if [ -f "$REPO/release.env" ]; then
        set -a; . "$REPO/release.env"; set +a
        if [ -n "${PAKON_RYBBIT_URL:-}" ] && [ -n "${PAKON_RYBBIT_SITE_ID:-}" ] && [ -n "${PAKON_RYBBIT_DOMAIN:-}" ]; then
            echo "reports: on (opt-in) to $PAKON_RYBBIT_URL, site $PAKON_RYBBIT_DOMAIN"
            DEFINES+=(-DPAKON_RYBBIT_URL="$PAKON_RYBBIT_URL" -DPAKON_RYBBIT_SITE_ID="$PAKON_RYBBIT_SITE_ID"
                      -DPAKON_RYBBIT_DOMAIN="$PAKON_RYBBIT_DOMAIN")
        fi
    fi
    [ ${#DEFINES[@]} -gt 1 ] || echo "reports: off (no release.env with PAKON_RYBBIT_URL / _SITE_ID / _DOMAIN)"
    REGISTRANT="$REPO/.dart_tool/flutter_build/dart_plugin_registrant.dart"
    [ -f "$REGISTRANT" ] || { echo "no $REGISTRANT (flutter build bundle makes it)" >&2; exit 1; }
    "$SDK/bin/dartaotruntime" "$SDK/bin/snapshots/frontend_server_aot.dart.snapshot" \
        --sdk-root "$FLUTTER_ROOT/bin/cache/artifacts/engine/common/flutter_patched_sdk_product/" \
        --target=flutter --no-print-incremental-dependencies \
        -Ddart.vm.profile=false -Ddart.vm.product=true \
        --delete-tostring-package-uri=dart:ui --delete-tostring-package-uri=package:flutter \
        --aot --tfa --target-os windows \
        --packages "$REPO/.dart_tool/package_config.json" --output-dill "$OUT/app.dill" \
        --source "file://$REGISTRANT" --source package:flutter/src/dart_plugin_registrant.dart \
        "-Dflutter.dart_plugin_registrant=file://$REGISTRANT" \
        --native-assets "$OUT/native_assets.json" --verbosity=error "${DEFINES[@]}" \
        package:pakon_invert/main.dart >/dev/null
    [ -s "$OUT/app.dill" ] || { echo "the kernel was not written" >&2; exit 1; }

    step "Flutter's Windows engine ($ENGINE)"
    ENG="$OUT/engine/$ENGINE"
    if [ ! -f "$ENG/flutter_windows.dll" ]; then
        rm -rf "$ENG" && mkdir -p "$ENG"
        BASE="https://storage.googleapis.com/flutter_infra_release/flutter/$ENGINE"
        for z in windows-x64-release/windows-x64-flutter.zip windows-x64/flutter-cpp-client-wrapper.zip \
                 windows-x64/artifacts.zip; do
            curl -sSfL -o "$ENG/dl.zip" "$BASE/$z"
            unzip -oq "$ENG/dl.zip" -d "$ENG"
            # the release gen_snapshot.exe, not artifacts.zip's debug one
            [ "$z" != windows-x64-release/windows-x64-flutter.zip ] || mv "$ENG/gen_snapshot.exe" "$ENG/gen_snapshot_release.exe"
        done
        # what the build uses: the DLL and its headers, the C++ wrapper, the release gen_snapshot, icudtl.dat
        (cd "$ENG" && rm -rf dl.zip gen_snapshot.exe *.pdb flutter_tester.exe impellerc.exe shader_lib \
            frontend_server_aot.dart.snapshot isolate_snapshot.bin vm_isolate_snapshot.bin path_ops.dll libtessellator.dll)
    fi

    step "plugins"
    # the C++ of each Windows plugin windows/flutter/generated_plugin_registrant.cc registers
    rm -rf "$OUT/plugins" && mkdir -p "$OUT/plugins"
    for p in $(sed -n 's/^#include <\([a-z_]*\)\/.*/\1/p' "$REPO/windows/flutter/generated_plugin_registrant.cc"); do
        PLUGIN="$(python3 -c 'import json,sys; c=json.load(open(sys.argv[1])); print(next(x["rootUri"] for x in c["packages"] if x["name"]==sys.argv[2]))' \
            "$REPO/.dart_tool/package_config.json" "$p")"
        cp -R "${PLUGIN#file://}/windows" "$OUT/plugins/$p"
    done

    step "the rest in Docker"
    docker build -q --platform linux/amd64 -t "$IMAGE" "$HERE" >/dev/null
    mkdir -p "$OUT/cargo-registry" "$DIST"
    exec docker run --rm --platform linux/amd64 -u "$(id -u):$(id -g)" -e HOME=/tmp -e ENGINE="$ENGINE" \
        -v "$OUT/cargo-registry:/usr/local/cargo/registry" \
        -e INVERT_VERSION="${INVERT_VERSION:-}" -e INVERT_SPARKLE_FEED="${INVERT_SPARKLE_FEED:-}" \
        -e INVERT_SPARKLE_PUBLIC_KEY="${INVERT_SPARKLE_PUBLIC_KEY:-}" -v "$ROOT:$ROOT" -w "$REPO" "$IMAGE" "$HERE/build.sh" --inside
fi

# ---- in Docker ----
ENG="$OUT/engine/$ENGINE"
CC=x86_64-w64-mingw32-gcc-posix
CXX=x86_64-w64-mingw32-g++-posix
STAGE="$DIST/stage/$NAME"
rm -rf "$DIST/stage" && mkdir -p "$STAGE/data"

step "pakon_invert.dll ($TRIPLE)"
# Unicorn's build script links pthread as a DLL: a folder searched first whose "import library" is the
# static libwinpthread.a, so the DLL needs no libwinpthread-1.dll (as open-pakon's build.sh)
STATIC="$OUT/static-libs"
mkdir -p "$STATIC"
cp "$("$CC" -print-file-name=libwinpthread.a)" "$STATIC/libpthread.dll.a"
cp "$STATIC/libpthread.dll.a" "$STATIC/libpthread.a"
CARGO_TARGET_DIR="$OUT/target" CC_x86_64_pc_windows_gnu="$CC" CXX_x86_64_pc_windows_gnu="$CXX" \
    BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_gnu="-I$("$CC" -print-file-name=include) --sysroot=/usr/x86_64-w64-mingw32" \
    cargo rustc --manifest-path "$ROOT/rust/Cargo.toml" --release --locked -p pakon_invert --lib --crate-type cdylib --target "$TRIPLE" \
    -- -L "native=$STATIC" -C target-feature=+crt-static
x86_64-w64-mingw32-strip -o "$STAGE/pakon_invert.dll" "$OUT/target/$TRIPLE/release/pakon_invert.dll"

step "data/app.so (gen_snapshot.exe under Wine)"
# Wine's own 32-bit noise ("rosetta error", syswow64) is harmless; it wants a prefix it owns
export WINEPREFIX="$(mktemp -d)"
wine "$ENG/gen_snapshot_release.exe" --deterministic --strip --snapshot_kind=app-aot-elf \
    "--elf=$STAGE/data/app.so" "$OUT/app.dill" 2>&1 | grep -v -E 'rosetta error|syswow64|configuration|DWARF' || true
[ -s "$STAGE/data/app.so" ] || { echo "gen_snapshot.exe wrote no app.so" >&2; exit 1; }

step "$NAME.exe"
W="$ENG/cpp_client_wrapper"
OBJ="$OUT/obj"; rm -rf "$OBJ"; mkdir -p "$OBJ"
# MinGW's _COM_SMARTPTR_TYPEDEF defines a function: file_selector_windows declares IFileDialog's in its
# header and again in a .cpp, which MSVC allows
sed -i '/^_COM_SMARTPTR_TYPEDEF(IFileDialog, IID_IFileDialog);$/d' "$OUT/plugins/file_selector_windows/file_selector_plugin.cpp"
FLAGS=(-std=c++17 -O2 -DUNICODE -D_UNICODE -DNOMINMAX -DFLUTTER_PLUGIN_IMPL -D_HAS_EXCEPTIONS=1
       -I"$ENG" -I"$W/include" -I"$W/include/flutter" -I"$REPO/windows")
FEED="${INVERT_SPARKLE_FEED:-https://github.com/jorshhh/open-pakon-invert/releases/latest/download/appcast-windows.xml}"
KEY="$(echo "${INVERT_SPARKLE_PUBLIC_KEY:-$(cat "$ROOT/packaging/macos/sparkle-public-key")}" | tr -d '[:space:]')"
echo "updates: WinSparkle, $FEED"
FLAGS+=(-DINVERT_FEED="\"$FEED\"" -DINVERT_SPARKLE_KEY="\"$KEY\"" -DINVERT_VERSION="\"$VERSION\"")
VER=(-DFLUTTER_VERSION_MAJOR="$MAJOR" -DFLUTTER_VERSION_MINOR="$MINOR" -DFLUTTER_VERSION_PATCH="$PATCH"
     -DFLUTTER_VERSION_BUILD="$BUILD")
SRC=("$REPO"/windows/runner/*.cpp "$REPO/windows/flutter/generated_plugin_registrant.cc"
     "$W/core_implementations.cc" "$W/standard_codec.cc" "$W/plugin_registrar.cc"
     "$W/flutter_engine.cc" "$W/flutter_view_controller.cc")
for p in "$OUT"/plugins/*; do
    FLAGS+=(-I"$p/include")
    SRC+=($(ls "$p"/*.cpp))
done
# the plugins are linked into the .exe (FLUTTER_PLUGIN_IMPL), not built as DLLs of their own
pids=()
for s in "${SRC[@]}"; do
    "$CXX" "${FLAGS[@]}" "${VER[@]}" -DFLUTTER_VERSION="\"$FULL\"" -w -c "$s" -o "$OBJ/$(basename "$s").o" & pids+=($!)
done
for p in "${pids[@]}"; do wait "$p"; done
# windres: / in paths; and the manifest (DPI awareness, Windows 10), which CMake adds for MSVC
{ sed 's|\\\\|/|g' "$REPO/windows/runner/Runner.rc"; echo '1 24 "runner.exe.manifest"'; } > "$OBJ/Runner.rc"
(cd "$REPO/windows/runner" && x86_64-w64-mingw32-windres "${VER[@]}" "-DFLUTTER_VERSION=\\\"$FULL\\\"" \
    -I. "$OBJ/Runner.rc" -O coff -o "$OBJ/runner_res.o")
"$CXX" -municode -mwindows -static -o "$STAGE/$NAME.exe" "$OBJ"/*.o "$ENG/flutter_windows.dll" \
    -ldwmapi -lole32 -loleaut32 -lshell32 -lshlwapi -luuid -lcomdlg32
x86_64-w64-mingw32-strip "$STAGE/$NAME.exe"

step "the app folder"
cp "$ENG/flutter_windows.dll" "$STAGE/"
# in-place updates: loaded at run time by windows/runner/updater.cpp
cp "$("$ROOT/packaging/windows/winsparkle.sh" "$OUT/winsparkle")" "$STAGE/WinSparkle.dll"
cp "$ENG/icudtl.dat" "$STAGE/data/"
cp -R "$OUT/flutter_assets" "$STAGE/data/"
cp "$REPO/windows/runner/resources/app_icon.ico" "$DIST/stage/app_icon.ico"
# only Windows' own DLLs, and the two beside them
for f in "$STAGE/$NAME.exe" "$STAGE/pakon_invert.dll"; do
    BAD="$(x86_64-w64-mingw32-objdump -p "$f" | sed -n 's/^\s*DLL Name: //p' \
        | grep -v -i -E '^(kernel32|user32|gdi32|advapi32|shell32|shlwapi|ole32|oleaut32|comdlg32|dwmapi|ws2_32|bcrypt|bcryptprimitives|ntdll|userenv|msvcrt|api-ms-win-[a-z0-9-]*|flutter_windows)\.dll$' || true)"
    [ -z "$BAD" ] || { echo "$(basename "$f") needs DLLs Windows does not have:" $BAD >&2; exit 1; }
done

step "zip and installer"
rm -f "$DIST/Pakon-Invert-windows-x64.zip" "$DIST/Pakon-Invert-Setup.exe"
(cd "$DIST/stage" && python3 -m zipfile -c "$DIST/Pakon-Invert-windows-x64.zip" "$NAME")
makensis -V2 -DVERSION="$VERSION" -DSTAGE="$DIST/stage" -DOUTFILE="$DIST/Pakon-Invert-Setup.exe" "$HERE/installer.nsi"
rm -rf "$DIST/stage"
du -sh "$DIST"/Pakon-Invert-*
