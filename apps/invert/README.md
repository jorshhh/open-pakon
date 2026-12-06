# Pakon Invert

A macOS and Windows app that opens a folder of colour negatives — camera raws (NEF, ARW, CR2, RAF, DNG…), another
scanner's raw DNGs or 16-bit TIFFs, or a Pakon's planar RAWs (saved without colour correction) — inverts them with the Pakon colour engine and exports 16-bit TIFFs / JPEGs, in four
steps (tabs at the bottom):

1. **Open** a folder: every scan is decoded and its picture found.
2. **Frames**: each scan's box, found automatically and turned with the film when the scan is crooked; move,
   resize, turn or redraw it.
3. **Adjust**: the roll's colour engine, one colour and sharpening; the picked frames' white balance and colour
   sliders (pick several with Shift or ⌘); turn and mirror; one frame or the whole roll. The frames are cut
   from the boxes on the way in.
4. **Export**: click frames in the grid to include or skip them; TIFF and/or JPEG into `TIFF/` and `JPEG/` in
   a folder named as the raws' folder inside the one you pick (`Picked/Metropolis/TIFF/`), or beside the raws
   when you pick none.

`pakon-invert.json` beside the raws keeps the session (boxes, edits, settings, the export folder), so opening the
folder again picks up where you left off. Sessions saved by earlier builds in `inversion/roll.json` still open.

UI: [shadcn_ui](https://pub.dev/packages/shadcn_ui) (zinc, dark). The folder handling (decoding raws, finding and turning
the boxes, the ribbon) is `rust/crates/pakon-folder`; the colour engine, previews and export are `pakon-roll`, in the same
Rust workspace. The app is a Flutter UI over a small Rust C API (`rust/crates/pakon-invert`).

## Build

Needs Flutter (stable), rustup, CMake (Unicorn is built from source) and Xcode. From this folder (`apps/invert`):

    ./tool/sync_resources.sh      # copies the repository's oem/ and profiles/ into assets/ (once, and when they change)
    flutter run -d macos          # the build hook (hook/build.dart) compiles rust/crates/pakon-invert with cargo

`flutter build macos` makes the app; the Rust library and the resources are inside it.

`./tool/release.sh` makes the Mac release: `flutter build macos --release` with the report settings from `release.env`,
then a signed, notarized `dist/Pakon-Invert.dmg` (`tool/notarize.sh`; `NOTARIZE=0` skips it, `SIGN_IDENTITY=-` signs
ad hoc). `tool/windows/build.sh` makes the Windows installer and zip in `dist/windows/` on a Mac or Linux, with
Flutter and Docker (no Windows machine). `INVERT_VERSION=0.2.0` sets either's version (else pubspec.yaml's).

### Releases

`.github/workflows/invert.yml` builds both on every pull request that touches the app or its crates (the Mac app
signed ad hoc), and on an `invert-vX.Y.Z` tag puts them in a draft release `vX.Y.Z` in the releases repository,
[jorshhh/open-pakon-invert](https://github.com/jorshhh/open-pakon-invert): Pakon Invert's releases stay apart from
Pakon's here. Write the notes and publish it there; its appcast workflow (`release-repo/`, copied into that
repository) then signs and attaches the update feeds.

Setup, once: create jorshhh/open-pakon-invert with `release-repo/`'s files (README, `.github/workflows/appcast.yml`)
and the secret `SPARKLE_ED_PRIVATE_KEY` (open-pakon's feed key); here, the secret `INVERT_RELEASE_TOKEN` (a token
that can write that repository's releases) and the report settings below.

### Updates

The apps update themselves, as Pakon does: Sparkle on the Mac (`macos/Runner/AppDelegate.swift`; `tool/notarize.sh`
adds Sparkle.framework, the feed and its key), WinSparkle on Windows (`windows/runner/updater.cpp`;
`tool/windows/build.sh` adds WinSparkle.dll and compiles in the feed). The feeds are the releases repository's latest
`appcast.xml` and `appcast-windows.xml`, signed with open-pakon's key (`packaging/macos/sparkle-public-key`). They
check once a day; the Mac app also has Check for Updates… in its app menu. The Windows installer's `/S /UPDATE`
waits for the app to quit and starts the new one. Development builds have no updater.

### Reports

Release builds can send opt-in crash reports and usage statistics to a [Rybbit](https://rybbit.com) instance, as
openpakon does. Where they go comes from `release.env` (git-ignored; copy `release.env.example`):
`PAKON_RYBBIT_URL`, `PAKON_RYBBIT_SITE_ID`, `PAKON_RYBBIT_DOMAIN`. A build without it never sends and never asks. The
release workflow writes it from the repository variables (or secrets) `INVERT_RYBBIT_URL` (else `PAKON_RYBBIT_URL`),
`INVERT_RYBBIT_SITE_ID` and `INVERT_RYBBIT_DOMAIN`.
The app asks once (both on by default, "No thanks" turns both off); the chart icon in the top bar changes it.
Sent: steps opened; `app_open` (macOS version), `open_done` (frames, raw type, seconds), `cut_done`,
`engine`, `colour_lock`, `export_done` (frames, formats, engine, settings, seconds), `consent`; errors
(`OpenFailed`, `CutFailed`, `ExportFailed`, `SessionNotSaved`, `Error`, `FlutterError`, `DartError`) with the
folder, raw names and home folder taken out. Never photos or file names; the user is a random install ID,
forgotten when both are off. The choice is kept in `~/Library/Application Support/dev.pakon.pakonInvert/settings.json`
(Windows: `%LOCALAPPDATA%\pakon-invert\settings.json`).
Debug builds send only with `PAKON_TELEMETRY=1` in the environment.

## Layout

- `../../rust/crates/pakon-folder/` — a folder of raws as a pakon-roll roll: decode (rawler), find and turn the
  boxes, cut them into the ribbon, the roll's `Meta`.
- `../../rust/crates/pakon-invert/src/lib.rs` — the C API: `pf_open`, `pf_scan_preview`, `pf_frame`, `pf_set_engine`, `pf_preview`,
  `pf_pick_neutral`, `pf_set_colour_lock`, `pf_export`.
- `lib/src/native.dart` — dart:ffi bindings (each call in its own isolate).
- `lib/src/roll.dart` — the open roll: frames, edits, previews cache, export.
- `lib/src/telemetry.dart` — the opt-in reports (Rybbit); `lib/src/ui/reports.dart` — the prompt and the menu.
- `lib/src/ui/` — the steps, box editor, adjust panel, filmstrip; `lib/main.dart` — the window and step tabs.
- `tool/` — the release scripts (macOS; `tool/windows/` for Windows); `release-repo/` — the releases repository's files.

## Tests

    flutter test integration_test/roll_test.dart -d macos --dart-define=RAWS=/raws --dart-define=OUT=/out --dart-define=WORK=/out/work
    cd ../../rust && cargo run --release -p pakon_invert --example smoke -- ../apps/invert/assets/pakon /raws /out
    cd ../../rust && cargo run --release -p pakon_invert --example bench -- ../apps/invert/assets/pakon /raws /out   # time, peak memory and disk per step
    cd ../../rust && cargo test -p pakon-folder -p pakon_invert

`--dart-define=OPEN=/raws` opens a folder at start (development); `--dart-define=WORK=/dir` moves the
work folder (default `~/Library/Caches/pakon-invert/work`: the ribbon, ~6 bytes a pixel of the frames, 4.6 GB for 40
frames of 24 MP, plus a few MB a scan).
