# Pakon Invert — status

Last updated 2026-12-06. macOS and Windows. A Flutter app that inverts a folder of colour-negative raws (camera
photos of film, or other scanners' raw DNGs) with the Pakon colour engine (`pakon-roll`). It lives in open-pakon
as `apps/invert` since 2026-12-06 (imported with its history from the openpakon-invert repository's main); its
releases go to jorshhh/open-pakon-invert.

## What works

| Step | What it does |
|---|---|
| 1 Open | Picks a folder. Every raw is decoded, and its picture and film base are found. |
| 2 Frames | Shows each scan's box. The box is found automatically and turned with the film when the scan is crooked (found within ±4°). You can move, resize, turn (knob, slider, `[` `]`) or redraw it, by mouse or keys (⌥ arrows move, ⌘ arrows size, ⇧ for ten steps, ⌘C / ⌘V copy a box). The film base is found automatically beside the picture. |
| 3 Adjust | Cuts the frames on the way in. The panel has two groups. Roll: colour engine (PSI 3, PSI 3 Premium, PSI 2.4), one colour for the roll, sharpening. The picked frames: white balance picker and colour / density / contrast / saturation sliders. Click, Shift-click and ⌘-click pick several frames to change together; ⌘C / ⌘V copy a frame's colour. Turn and mirror are on the picture's toolbar, with one frame large or the whole roll as a grid (Space). Hold Original to compare. Keys like a minilab keypad: R G B D C S raise a slider, ⇧ lowers it, ⌥ five clicks; ⇧← → pick a run; `[` `]` turn, H V mirror, 0 reset, `\` original. |
| 4 Export | The roll as a grid: click a frame to include or skip it. Writes 16-bit TIFF and/or JPEG at full resolution, named after the raws, into `TIFF/` and `JPEG/` in the export folder (default `positives/` beside the raws, or any folder you choose). |

**Beside the raws:** an `inversion/` folder holds the session, apart from the exports.
- `roll.json` keeps each frame's box, turn and edits, and the roll's settings. It is written a moment after each change and on quit, and only once something differs from what the app found on its own.
- Opening the folder again restores everything, matched to the raws by file name.
- The export folder is separate and stays wherever you chose it; a re-export replaces files of the same name.

UI: shadcn_ui, zinc dark, following openpakon's page rules:
- short labels, with the longer explanation behind a round "i" or a tooltip;
- the step's keys always shown in the bottom bar, with the step's main action at its right;
- each step is the picture or the roll, with one side panel that fits the window without scrolling (from 1100 × 720).

## How it is built

- `rust/crates/pakon-folder/`: the folder side, owned by this app: decoding raws (rawler), finding the box and its
  turn, cutting the boxes into a ribbon, and the roll's `Meta` (preview strip, roll balance) for pakon-roll.
- `rust/crates/pakon-invert/`: a Rust cdylib with a JSON C API (`pf_open`, `pf_scan_preview`, `pf_frame`, `pf_set_engine`,
  `pf_preview`, `pf_pick_neutral`, `pf_set_colour_lock`, `pf_export`, `pf_close`).
  It uses `pakon-folder` to open and cut, and `pakon-roll` for previews and export.
- Both crates are members of the repository's Rust workspace (`rust/Cargo.toml`), beside pakon-roll, pakon-image
  and pakon-oem.
- `hook/build.dart`: Flutter's native-assets hook runs cargo. Dart reaches the library through
  `@Native` bindings (`lib/src/native.dart`), and every call runs off the UI isolate.
- `lib/src/roll.dart`: the app state (boxes, edits, previews cache, export).
- `lib/src/ui/`: the steps, the box editor, the adjust panel and the filmstrip.
- `tool/sync_resources.sh`: copies the repository's `oem/` and `profiles/` into `assets/pakon/`.
- Releases: `.github/workflows/invert.yml` (macOS DMG, Windows installer and zip, a draft release in
  jorshhh/open-pakon-invert on an `invert-v*` tag); updates with Sparkle / WinSparkle (README).

## What it needs from pakon-roll

The folder code moved out of pakon-roll into `pakon-folder` on 2026-12-04. What the app needs from
pakon-roll is small and generic, merged to its main on 2026-12-04 (open-pakon #129, which closes #128):

- `Env.generic_matrix`: without an EEPROM archive, every engine takes the generic negative matrix
- `ExportRequest.black_point`, with `pakon_image::output::auto_black_point` doing the work
- the roll colour lock (`ExportRequest.colour_lock`, `Previewer::set_colour_lock` / `roll_colour`)

openpakon's scans are unchanged: `Env::from_env` turns the matrix flag off, and pakon-web sets the two new
`ExportRequest` fields to off. Only pakon-folder uses rawler. The openpakon UI for folder mode was discarded on 2026-12-04: this
app replaces it.

## Tests

- `cd rust && cargo run --release -p pakon_invert --example smoke|inspect -- <resources> <raws> <out>`: the C API
  end to end. `inspect` writes each scan, each frame, and the frames with one colour for the roll.
- `flutter test integration_test/roll_test.dart -d macos --dart-define=RAWS=… --dart-define=OUT=…
  --dart-define=WORK=…` (optional `PICK`): open → hand-drawn turned box → cut → picker →
  colour lock → engine switch → export.
  Passes on a Fuji RAF roll (12 frames, 14 s) and a Nikon NEF set of medium-format negatives (9 frames, 9 s).
- `flutter test integration_test/screens_test.dart -d macos --dart-define=RAWS=… --dart-define=OUT=…
  --dart-define=WORK=… [--dart-define=SIZE=1100x720]`: a PNG of every step, for looking at the UI.
- `flutter test integration_test/keys_test.dart -d macos --dart-define=RAWS=… --dart-define=WORK=…`: Frames' and
  Adjust's keys on a real roll.
- `cd rust && cargo test -p pakon-folder -p pakon_invert`: the turned crop, angle clamping, tilt detection, the turned frame finder.
- pakon-roll and pakon-image unit tests cover the colour lock and the automatic black point.

Findings on the RAF roll:
- The automatic film bases were already right: a hand mark on bare film agreed within 0.2 %. Marking the film base by hand was tried and removed on 2026-12-04, so the film base is automatic only.
- The uneven colour across frames came from each frame's own scene balance. "One colour for the roll" evens it out.

Findings on a Sony ARW roll (2026-12-04): sunlit whites came out flat, noisy and cyan. A camera's blue sees little
through the orange mask in the densest parts of the negative (51–193 counts of 65535 there), so the whites' blue
strays furthest from neutral, and the camera photos' contrast and colour boost (`GAIN`, `SPREAD`) pushed it past the
top of the Pakon's range. The boost now eases off from the roll's median density to its 99.5th percentile
(`pakon_folder::boost`): mid-tones as before, whites neutral with their shading (blue at 255: 2.4 % → 0.3 % of the frame).
Frames whose saved edits added red or yellow against the cyan may now need them taken back.

Noise reduction is off for this app's rolls (2026-12-04): PSI 3's NRA and PSI 2.4's EBP Noise Filter were made for
the Pakon's ~6 MP scans. On 24 MP camera scans NRA clumped the grain into blotches (waxy skin), and the Noise Filter,
which sets its strength from the noise it measures, took the grain for noise and smeared hair, water and faces (fine
detail 6.9 → 11.7 with it off). The grain stays as the film has it. `Env::nra` / `Env::ebp_noise` in `folder_env`.

## Reports

Renamed from Pakon Film to Pakon Invert on 2026-12-04 (bundle id `dev.pakon.pakonInvert`). Release builds carry
opt-in Rybbit reports like openpakon's (`lib/src/telemetry.dart`, settings from `release.env`); see README.

## Not done yet

1. Distribution: Developer ID signed and notarized (`tool/release.sh`), app sandbox off (the app reads any
   folder you pick); Intel builds untested. Auto-update (2026-12-06): a local test showed the Mac app loading
   Sparkle, reading a signed feed and downloading and verifying the update; installing it was not seen through
   (an ad hoc build, no window access). Check it with the first two real releases, on both systems.
2. Pakon planar raws, 16-bit TIFFs and black-and-white film: work in progress on the old repository's
   `pakon-planar-tiff` branch, not yet brought here.
3. The Pakon resources (`oem/`, `profiles/`) are bundled: check before a wide public release.
4. Digital ICE and dust removal: not offered (camera raws have no infrared channel).

## Known limits

- Tilt detection needs bare film in view around the frame. Without it the box comes out straight.
- Colour lock is all or nothing for the roll. There is no per-group lock.
- The work folder (default `~/Library/Caches/pakon-invert/work`) holds the ribbon while a roll is open: ~6 bytes a pixel of
  the frames (4.6 GB for 40 frames of 24 MP), plus a small copy and a preview of each scan (~3 MB). The scans are
  decoded twice (on opening, and again when cut on the way to Adjust) rather than kept decoded.
