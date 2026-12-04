# Pakon Invert

A macOS app that opens a folder of colour negatives — camera raws (NEF, ARW, CR2, RAF, DNG…) or another
scanner's raw DNGs — inverts them with the Pakon colour engine and exports 16-bit TIFFs / JPEGs, in four
steps (tabs at the bottom):

1. **Open** a folder: every scan is decoded and its picture found.
2. **Frames**: each scan's box, found automatically and turned with the film when the scan is crooked; move,
   resize, turn or redraw it.
3. **Adjust**: the roll's colour engine, one colour and sharpening; the picked frames' white balance and colour
   sliders (pick several with Shift or ⌘); turn and mirror; one frame or the whole roll. The frames are cut
   from the boxes on the way in.
4. **Export**: click frames in the grid to include or skip them; TIFF and/or JPEG into `TIFF/` and `JPEG/` in
   the export folder (default `positives/` beside the raws, or any folder you choose).

An `inversion/` folder beside the raws keeps the session (`roll.json`: boxes, edits, settings, the export folder),
so opening the folder again picks up where you left off. Exports never go into it.

UI: [shadcn_ui](https://pub.dev/packages/shadcn_ui) (zinc, dark). The folder handling (decoding raws, finding and turning
the boxes, the ribbon) is this repo's `crates/pakon-folder`; the colour engine, previews and export are `pakon-roll`
from `../pakon-macos`. The app is a Flutter UI over a small Rust C API (`native/`).

## Build

Needs Flutter (stable), rustup, CMake (Unicorn is built from source) and Xcode, plus `../pakon-macos`.

    ./tool/sync_resources.sh      # copies oem/ and profiles/ from ../pakon-macos into assets/ (once, and when they change)
    flutter run -d macos          # the build hook (hook/build.dart) compiles native/ with cargo

`flutter build macos` makes the app; the Rust library and the resources are inside it.

`./tool/release.sh` makes the release: `flutter build macos --release` with the report settings from `release.env`,
then a signed, notarized DMG in `dist/` (`tool/notarize.sh`; `NOTARIZE=0` skips it).

### Reports

Release builds can send opt-in crash reports and usage statistics to a [Rybbit](https://rybbit.com) instance, as
openpakon does. Where they go comes from `release.env` (git-ignored; copy `release.env.example`):
`PAKON_RYBBIT_URL`, `PAKON_RYBBIT_SITE_ID`, `PAKON_RYBBIT_DOMAIN`. A build without it never sends and never asks.
The app asks once (both on by default, "No thanks" turns both off); the chart icon in the top bar changes it.
Sent: steps opened; `app_open` (macOS version), `open_done` (frames, raw type, seconds), `cut_done`,
`engine`, `colour_lock`, `export_done` (frames, formats, engine, settings, seconds), `consent`; errors
(`OpenFailed`, `CutFailed`, `ExportFailed`, `SessionNotSaved`, `Error`, `FlutterError`, `DartError`) with the
folder, raw names and home folder taken out. Never photos or file names; the user is a random install ID,
forgotten when both are off. The choice is kept in `~/Library/Application Support/dev.pakon.pakonInvert/settings.json`.
Debug builds send only with `PAKON_TELEMETRY=1` in the environment.

## Layout

- `crates/pakon-folder/` — a folder of raws as a pakon-roll roll: decode (rawler), find and turn the boxes, cut
  them into the ribbon, the roll's `Meta`.
- `native/src/lib.rs` — the C API: `pf_open`, `pf_scan_preview`, `pf_frame`, `pf_set_engine`, `pf_preview`,
  `pf_pick_neutral`, `pf_set_colour_lock`, `pf_export`.
- `lib/src/native.dart` — dart:ffi bindings (each call in its own isolate).
- `lib/src/roll.dart` — the open roll: frames, edits, previews cache, export.
- `lib/src/telemetry.dart` — the opt-in reports (Rybbit); `lib/src/ui/reports.dart` — the prompt and the menu.
- `lib/src/ui/` — the steps, box editor, adjust panel, filmstrip; `lib/main.dart` — the window and step tabs.

## Tests

    flutter test integration_test/roll_test.dart -d macos --dart-define=RAWS=/raws --dart-define=OUT=/out --dart-define=WORK=/out/work
    cd native && cargo run --release --example smoke -- ../../pakon-macos /raws /out
    cd native && cargo run --release --example bench -- ../../pakon-macos /raws /out   # time, peak memory and disk per step
    cargo test -p pakon-folder

`--dart-define=OPEN=/raws` opens a folder at start (development); `--dart-define=WORK=/dir` moves the
work folder (default `~/Library/Caches/pakon-invert/work`: the ribbon, ~6 bytes a pixel of the frames, 4.6 GB for 40
frames of 24 MP, plus a few MB a scan).
