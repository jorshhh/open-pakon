# pakon: technical guide

The developer side of pakon: how the Rust code is laid out, how to build,
test and run it, the command-line tools, the HTTP API, the switches, where
files go, packaging, and the implementation facts worth knowing before
changing anything. To scan, start with the [README](../README.md). What
works on which platform and model, and what is still open, is in
[ROADMAP.md](ROADMAP.md).

Everything is Rust, in the workspace under `rust/`. One native binary per
platform runs the scanner driver, the image pipeline and a web service, and
shows the page (`web/`, built into `web/static/`) in its own window. Any machine on
the local network can use the same service from a browser. The earlier
Python app and C tools are kept at the git tag `python-final`.

## Crates and layering

| Crate | What it does |
|---|---|
| `pakon-usb` | Transport only, on `nusb`: enumeration, FX2 firmware load (from Intel HEX or a captured `.pakfw`), bulk and control I/O. No packet knowledge. Refuses vendor request `0xA2`. |
| `pakon-proto` | Pure logic, no USB: frames, setup / configure / scan start / teardown streams, light-calibration steps, EEPROM decoder, DX decoder, calibration cache, capture scripts. |
| `pakon-scan` | The one crate that uses both: OEM reply rules and busy polls (`cmd`), the event service, opening and model detection (`session`), light calibration (`calib`), the code-built scan (`scan`), eject and advance (`transport`), EEPROM read (`eeprom_read`), replay of captured scripts (`replay`). Everything goes through the `Link` trait, so the rules are tested against a simulated scanner. |
| `pakon-image` | Raw stream to pictures: row layout, marker alignment and R/G/B registration (`decode`, `ribbon`), flat field (`flat`), OEM colour (`colour`), the PSI 2.4 render (`psi24`: Kodak CMM table, then `ebp`: Enhanced Black Printing), the no-EEPROM fallback (`fallback`), slide path (`slide`), film base and roll balance (`balance`), saturation / tone (`adjust`), TLX framing (`framing`), the OEM's Digital ICE ported (`dice`), our own IR dust removal (`ice`), the ports of Kodak's Ansel analyses (`ansel`), DX film metadata (`film`), TIFF / JPEG / thumbnails / contact sheet (`output`), numpy-exact percentile and median (`stats`). |
| `pakon-oem` | The OEM DLLs run under Unicorn, for the tests only: the reference the Rust ports in `pakon-image` are checked against. Digital ICE (`oem/DMLDICELib.dll`: `dice`) and Kodak's Ansel (`oem/PakonIMAu.dll`: `sba`, `flesh`, `cna`, `dra`, `contrast`; PSI 2.4's: `kcdfs`). No crate of the app depends on it. With its own PE32 loader (`pe`) and the machine and import stubs the `PakonIMAu.dll` hosts share (`emu`). |
| `pakon-roll` | A roll from raw to exported frames: prescan (ribbon cache, preview strip), auto-frame, export (crop, ICE, balance, render, write). The colour engines (`engine/`: PSI 3, PSI 3 Premium, PSI 2.4) behind one `Engine` trait. Reads the image switches (`Env::from_env`). |
| `pakon-web` | The web service (axum + tokio): the `/api/*` routes and event streams the page uses, the order folders, EEPROM auto-archive, telemetry, update check. Binary `pakon_web`. |
| `pakon-app` | The window (tao + wry + muda): WKWebView on macOS, WebView2 on Windows, WebKitGTK on Linux, around the service on a free localhost port. Binary `pakon_app` (`Pakon` in the Mac bundle). |
| `pakon-cli` | `pakon_probe` and `pakon_replay`, for hardware debugging. |
| `fdia-core` | FDIA's pixel stages (the negative engine of Fuji's Frontier software) in plain Rust, no dependencies; every Fuji table comes from the caller. |
| `pakon-fdia` | The Frontier colour engine: reads the `oem/fdia` bundle, maps each unit's colour, runs a roll through `fdia-core` and registers with `pakon-roll` ([its README](../rust/crates/pakon-fdia/README.md); the pipeline: [FDIA.md](FDIA.md)). |
| `pakon-sidecar` | The one JSON file beside each raw (`<raw>.json`) that holds everything recorded about it, versioned; folds an older build's separate files into it ([Raw sidecar](#raw-sidecar)). |

```
pakon-app ──► pakon-web ──► pakon-roll ──► pakon-image
                  │
                  ├──► pakon-fdia ──► fdia-core
                  └──► pakon-scan ──► pakon-proto
                            └───────► pakon-usb
pakon-cli ──► pakon-scan
```

`pakon-fdia` also uses `pakon-roll`'s engine API.
`pakon-oem` uses `pakon-image`, to test it; nothing uses `pakon-oem`.
`pakon-sidecar` sits under all of them: `pakon-scan` writes it,
`pakon-image`, `pakon-roll` and `pakon-web` read and update it.

Rules the layering enforces:

- `pakon-usb` knows nothing about packets; `pakon-proto` knows nothing about USB.
- The safety rules are checked before anything is sent: `Seq::check_safe`
  (`pakon-proto` `setup`) refuses type-0 frames and frames to the bootloader
  addresses, apart from the OEM presence probe that `pakon-scan` sends on its
  own path; every captured script is checked the same way before a replay;
  `pakon-usb` refuses vendor request `0xA2` whatever asks for it. The rules
  themselves are in [PROTOCOL.md](PROTOCOL.md).
- Teardown (LEDs off → ResetFifos → `92` → 20 ms → `a2`) runs in drop guards,
  so errors, stops and panics still stop the motor.
- In the service, scanner work (firmware, scan, eject) runs one job at a time
  behind a device lock, and image jobs one at a time on the blocking pool. A
  client that disconnects does not stop a job: a scan always runs to its
  teardown.

### Colour engines from outside the workspace

Besides the built-in engines (PSI 3 and PSI 2.4, `pakon-roll/src/engine/`),
a program can offer its own. It implements
`pakon_roll::engine::EngineFactory` (an id, the name the page shows and a
line about it, whether its data is there, its own controls, and `open` for a roll) and `RollEngine`
(render one frame), and calls `pakon_roll::engine::register` before it starts
the service. `/api/status` then lists it in `engines` (`id`, `name`, `about`,
`controls`), and the page shows it under **Colour**, with its controls
beside the built-in sliders: control `k`'s value is `Adjust::extra[k]`, saved
with the roll's edits for that engine, 0 its default. `open` gets the whole
roll, so an engine can analyse the roll once and render every frame the same
way. `rust/crates/pakon-web/examples/engine_demo.rs` is a small working
example; `rust/crates/pakon-fdia` (Frontier) is a full one.

## The page

`web/` is the page: Vue 3 and TypeScript, styled with Tailwind 4, built by
Vite into `web/static/` (not in git), which the service serves and every
app carries. It talks to the service only through `/api/*`: `fetch` plus
server-sent events for long jobs.

| Path | What |
|---|---|
| `web/src/state.ts` | Shared state and the actions that cross spaces (a scan opens Process, processing opens Frames, export fills Export); the status poll |
| `web/src/api.ts` | JSON posts, the event-stream reader, browser storage, reports |
| `web/src/components/` | One component per space (`HomeSpace`, `ScanCard`, `FramesSpace`, …) and the shell (bar, banner, dialogs) |
| `web/src/ui/` | The house pieces: `Btn`, `Card`, `Modal`, `InfoTip`, `ProgressBar`, `LogBox` |
| `web/src/main.css` | Tailwind, the colour and font tokens (`@theme`), native controls, tooltips, the film strip |

The app window is WebKit on macOS (wry's WKWebView), WebView2 on Windows and
WebKitGTK on Linux; WKWebView has no `alert`/`confirm`/`prompt`, so the page
uses its own dialog (`ask.ts`).

```sh
cd web
npm ci                # once, and after package-lock.json changes
npm run build         # type check, then build into web/static
npm run dev           # hot reload; /api goes to pakon_web on :8000 (PAKON_API to change)
```

Node.js 20.19+ or 22.12+ is needed to build it; the packaging scripts run
`packaging/build-web.sh`. A checkout that is not built yet still runs: the
service answers every page with how to build it.

## Building and testing

### Prerequisites

Stable Rust from [rustup](https://rustup.rs). No libusb. `cargo test` for the
whole workspace also needs CMake and libclang: the tests of `pakon-oem` run the
OEM DLLs in Unicorn, which its crate builds from source. The app does not.
Node.js 20.19+ or 22.12+ for the page (see [The page](#the-page)).

| OS | Install |
|---|---|
| macOS | Xcode command-line tools (libclang); for the tests `brew install cmake` |
| Debian / Ubuntu | `sudo apt install build-essential pkg-config libgtk-3-dev libwebkit2gtk-4.1-dev`; for the tests `cmake libclang-dev` |
| Windows | The package is cross-built from macOS or Linux with MinGW (`x86_64-pc-windows-gnu`), see `packaging/windows/README.md`. Building on Windows itself is not documented. |

### Build and test

```sh
cd rust
cargo test                        # every hardware-free test
cargo build --release             # all binaries into rust/target/release
```

The test profile builds at `opt-level = 2`, since the capture and image tests
crunch real data. What `cargo test` covers:

| Tests | What they check |
|---|---|
| `pakon-proto/tests/` (`setup`, `lightcal`, `eeprom`, `dx`, `calcache`) | Generated command streams against the captures (fixtures in `tests/fixtures`), the EEPROM decoder, DX decoding, the calibration cache format |
| `pakon-usb` unit tests | Intel HEX parsing; the firmware load built from HEX equals all 1104 transfers of `resources/f135.pakfw`; `0xA2` refused |
| `pakon-scan/tests/sim.rs` | Reply rules, busy polls, event service, scan loop, end of roll, teardown guards and "an unsafe sequence sends nothing", on a simulated scanner |
| `pakon-oem/tests/pe.rs` | The PE loader on the OEM DLLs |
| `pakon-oem/tests/native.rs` | The Rust ports of the Ansel analyses and KCDFS (`pakon-image/src/ansel`) equal the DLLs' own code under emulation, on the same pictures, at both x87 precisions |
| `pakon-oem/tests/dice_native.rs` | The Rust port of Digital ICE (`pakon-image/src/dice.rs`) equals the DLL under emulation, all four planes, at both x87 precisions |
| `pakon-oem/tests/flesh.rs` | PSI 3's flesh analysis under emulation: no shift on grey, one equal shift on a skin patch |
| `pakon-web/tests/api.rs` | The HTTP routes |
| unit tests in each crate | EEPROM fixtures in `test/fixtures/eeprom`, DX in `test/fixtures/dx`, and the rest |

### Parity tests against the Python pipeline

`pakon-image/tests/golden.rs`, `pakon-oem/tests/{dice,sba}.rs` and
`pakon-roll/tests/roll.rs` compare against outputs the Python pipeline wrote
from a real roll. Raws are gigabytes, so the data is not in the repo and the
tests skip themselves unless pointed at it:

| Variable | Data |
|---|---|
| `PAKON_GOLDEN=DIR` | Outputs of the golden scripts for a slice of a roll |
| `PAKON_GOLDEN_RAW=FILE` | The raw itself |
| `PAKON_GOLDEN_FULL=DIR` | Outputs for the whole roll |
| `PAKON_GOLDEN_ROLL=DIR` | Whole-roll prescan / export outputs |

The scripts that write this data (`rust/tools/golden*.py`, and `tables.py`
for the embedded colour tables) are at tag `python-final`. Order: `golden.py
RAW DIR --rows 20000:32000`, then `golden_colour.py`, `golden_ice.py`,
`golden_dice.py`, `golden_adjust.py`, `golden_fallback.py`, `golden_roll.py
DIR` on DIR; `golden_sba.py FULL DIR` and `golden_roll.py ROLLDIR RAW` for the
whole roll.

## Running from a checkout

```sh
cd rust
cargo run --release -p pakon-app   # the app in its own window
cargo run --release -p pakon-web   # the service alone, port 8000 on all interfaces
cargo run --release -p pakon-web -- --host 127.0.0.1 --port 8000   # this machine only
```

Both find the page, `oem/`, `profiles/`, `firmware/` and `resources/` by
walking up from the executable or the working directory to the first folder
holding the page, built (`web/static/index.html`) or as sources
(`web/package.json`) (in a Mac bundle, `Contents/Resources`);
`PAKON_ROOT` names it instead. Open `http://<host>:8000` for the service
alone. Ctrl-C ends a running scan as at the end of the roll and waits for
the teardown before exiting. A build from a checkout never sends crash
reports or usage statistics and never checks for updates (no
`PAKON_VERSION`).

USB access: macOS needs nothing. On Linux, install
`packaging/linux/60-pakon.rules` into `/etc/udev/rules.d/` (the `.deb` does)
or run as root. On Windows the scanner needs WinUSB on both USB IDs
(`0F05:F235` and `0F05:F135`), which the installer's `pakon_driver.exe` sets
up (`packaging/windows/README.md`).

## Command-line tools

```sh
cd rust && cargo build --release -p pakon-cli
# rust/target/release/pakon_probe and rust/target/release/pakon_replay
```

They do one step at a time what the app does from its Scan page. Both take
`--timeout MS` (USB per-transfer timeout, default 1000) and honour
`PAKON_DEBUG=0..4`.

### `pakon_probe`

| Command | What it does |
|---|---|
| `--list` | Lists Pakon devices: `0f05:f235` is cold (needs firmware), `0f05:f135` is warm |
| `--load-firmware-hex STAGE1 MAIN` | Loads the FX2 firmware from the OEM Intel HEX files (`firmware/PknLdr.hex firmware/Pakon7.hex`, see `firmware/README.md`); refuses unless the scanner reports the F-135 / F-135+ personality |
| `--load-firmware PAKFW` | Replays a captured firmware load (`resources/f135.pakfw`; same FX2 image for both models) |

### `pakon_replay`

Code-built modes (F-135 and F-135+; each needs `--eeprom-dir DIR`, the
unit's EEPROM archive):

| Mode | What it does |
|---|---|
| `--scan-code [--base 4\|8\|16] [--ir on\|off] [--film c41\|bw\|bwc41\|slide] [--image OUT] [--recalibrate] [--max-mb N] [--strips] [--ignore-lamp]` | Setup, lamp wait, light calibration (open gate: keep the film out), scan start, then prints `motor start (a0) sent -- feed the film now`. Stops on its own at end of roll; teardown stops the motor. Defaults: Base 16, IR on (off for `bw`), `c41`, `pakon_scan.raw`. `--recalibrate` forces a full calibration instead of the cached one. `--max-mb` (default 4096) is only a runaway guard: a 36-exposure roll at Base 16 with IR is up to about 2 GB. `--strips` is strip mode: cut strips fed one after another into one raw, each strip's length measured; the scan keeps running between strips (`feed strip N` is printed) and ends on Ctrl-C, after 15 strips, or 5 minutes with no new strip. `--ignore-lamp` goes on when the lamp reports a fault while cold (below 42 °C), once its temperature is steady (see PROTOCOL.md, Lamp gate). |
| `--light-cal [--base N] [--ir on\|off] [--flat-out FILE]` | Calibration only, open gate; writes the per-column tables to `DIR/flatfield.json` or `FILE` |
| `--setup [--base N] [--teardown]` | Setup only, optionally followed by the teardown |
| `--eject [--eject-seconds N]` | Runs the transport until the DX film sensors say the strip is out, or stalled at the exit (pull it out by hand); default limit 60 s |
| `--advance-code SECONDS` | Runs the transport for a fixed time |

Replay and other modes:

| Mode | What it does |
|---|---|
| `--open` | Open handshake; prints the detected model |
| `--scan FILE [--image OUT] [--autostop] [--drain] [--advance]` | Replays a captured `.pakscan` (insert the film first). `--autostop` arms at motor start and stops at end-of-roll white, then replays the capture's teardown tail; `--drain` keeps reading image data after the script ends until the scanner is done; `--advance` pushes the strip out afterwards (F-135+). |
| `--advance [--advance-seconds N]` | F-135+ only: timed transport run at that unit's captured motor speed (above the base F-135's limit; on an F-135 use `--advance-code`). Default 15 s; a strip already at the exit needs 1–2 s. |

Ctrl-C during a scan stops it and runs the teardown before exiting; a second
Ctrl-C exits at once. With `PAKON_STOP_STDIN` set, a line starting with
`stop` on stdin does the same as the first Ctrl-C.

A code-built scan writes its sidecar beside the raw, `OUT.json`
([Raw sidecar](#raw-sidecar)): the `flat` section (the calibration's
per-column tables and row layout) and, when the scanner read the film's DX
code, `dx`. In strip mode also `strips`: each strip's
raw rows (`start`, `film`, `end`; the open gate between strips is left out
of the raw, except 200 rows in front of each strip) and the DX frame
numbers read on it. Open the raw in the app to frame and export it; there is
no command-line decoder.

F-135+ replay (the scripts of serial 16402; the code-built modes above are
the normal path, this is the fallback without an EEPROM archive):

```sh
R=rust/target/release
$R/pakon_probe --load-firmware resources/f135.pakfw
$R/pakon_replay --open                                    # "model detected: F-135+"
$R/pakon_replay --scan resources/f135plus/base16.pakscan --image scan.raw --advance
```

`resources/f135plus/` also has Base 8, Base 4 and `base4_ir.pakscan`. The
F-135 `.pakscan` files NAK on a Plus: its controllers answer at different
bus addresses ([SCANNER_FAMILY.md](SCANNER_FAMILY.md)).

### Not ported from the C tools

`--read-params`, `--params-out`, `--calib-probe`, `--film-sense`,
`--trace-status`, and the advance scripts (`advance.pakscan
--steps N`, `--limit`). The Rust `pakon_replay` names them and exits; the C
tools at tag `python-final` still have them. The EEPROM backup is no longer a
separate tool: the app and `pakon_web` read and archive it themselves
([EEPROM.md](EEPROM.md)).

## HTTP API

`pakon-web` serves the page and these routes (`rust/crates/pakon-web/src/lib.rs`).
Requests and responses are JSON; "stream" routes answer with server-sent
events (`data: <json>` chunks with a `type`: `progress`, `log`, `order`, `feed`, `done`, `error`). A
missing required field answers 422.

| Route | Method | What it does |
|---|---|---|
| `/api/status` | GET | Scanner state, the current raw and its size, frame count, processing state, work folder and next order, the EEPROM archive in use, where the current raw's colour matrices come from (`roll_eeprom`: `path`, `archive`, `why`, `from_scan`, and `missing` when the unit that scanned it has no archive here or is not known; null without a raw), whether the HEX firmware is present, a newer release |
| `/api/firmware` | POST, stream | Loads the firmware (HEX files, else `f135.pakfw`) |
| `/api/scan` | POST, stream | Scans into a new order folder; `film` (`c41`, `bw`, `bwc41`, `slide`), `base` (4, 8, 16), `strips` (true = cut strips into one roll; sends `strip` events: `strip` number, `state` scanning, done, feed, or long = longer than 6 frames, likely two strips with no gap), `ignore_lamp` (true = go on with a cold lamp that reports a fault; a lamp failure ends with an `error` event carrying `lamp: true`), optional `order` (the folder name, e.g. a lab's order number; `-2`, `-3`, ... when taken; blank or the next ID itself = the counter). The raw is `<order>/<order>.raw` |
| `/api/scan/live-preview` | GET | While a scan runs, a JPEG of the newest film scanned (built in memory from the bytes written to the raw; 404 when idle). `progress` events carry `preview`, a number that changes when it does |
| `/api/scan/stop` | POST | Ends a running scan as at the end of the roll (teardown still runs) |
| `/api/eject` | POST, stream | Ejects the strip (F-135, code-built) |
| `/api/workdir` | POST | Sets the work folder |
| `/api/browse` | GET | Lists a folder on the host (the page's file browser) |
| `/api/mkdir` | POST | Makes a folder on the host |
| `/api/open` | POST | Makes a `.raw` on the host the current roll (in place, no copy) |
| `/api/process` | POST, stream | Prescan: builds and caches the ribbon, renders the preview strip |
| `/api/autoframe` | POST, stream | Places a crop on every picture with the OEM framing (`full`, `half`, `pano`) |
| `/api/preview` | GET | The preview strip (JPEG) |
| `/api/engines` | GET | The colour engines for `film` (default `c41`; none for `slide`), the default first: `id` (what `color_engine` takes), `name`, `about`, `adjustable` (the edits render with it here). The prescan's `done` event carries the same list as `engines` |
| `/api/adjust/open` | POST, stream | Adjust: renders the boxes small and works out the roll's scene balance, for the previews; `color_engine` (an engine's `id`: `psi3` (default), `psi3premium`, `psi24`), or `engine`: a registered engine's `id`, which renders instead |
| `/api/adjust/{n}` | GET | Frame `n`'s preview (JPEG), its long side at `px` or under, with the edits in the query: `red`, `green`, `blue`, `brightness`, `contrast`, `saturation` (TLX units), `rotate` (degrees clockwise), `flip_h`, `flip_v`, `extra` (a registered engine's control values, comma-separated), and the roll's `sharpen` (`off`, `low`, `medium`, `high`; made on the preview, so a rough guide to the export's) |
| `/api/export_frames` | POST, stream | Exports the confirmed crops at full resolution, each with its edits (`edits`, one object per box, the preview's keys), the roll's `sharpen` and `ice`, and `color_engine` or `engine`. Two more are only saved with the crops: `engine_roll` (each registered engine's choices for the roll) and `edits_by_engine` (the colour edits made with the other engines) |
| `/api/frames` | GET | The exported frames, and `details` (the sidecar's, dates by frame number) |
| `/api/details` | POST | Keeps Export's `film`, `notes`, `date`, `per_frame` and `dates` (by frame number) in the sidecar |
| `/api/frames/{n}/thumb` | GET | One frame's thumbnail |
| `/api/save` | POST, stream | Saves a format (raw negative TIFF, TIFF, JPEG, Pakon RAW, contact sheet) into the order folder; optional `info` (`camera`, `lens`, `film`, `notes`, `dates` by frame number) is written into the JPEGs' EXIF and the TIFFs' tags (`pakon_image::meta`) |
| `/api/reveal` | POST | Shows a file in the system file manager |
| `/api/app/focus` | POST | Brings the window to the front (a second launch calls it) |
| `/api/update/open` | POST | Installs the newer release in place (Sparkle on macOS, WinSparkle on Windows, when the release has the platform's feed), else opens its page |
| `/api/telemetry/consent`, `/page`, `/error` | POST | The opt-in switches, page views, page errors |

Scans, eject and the firmware load call `pakon-scan` / `pakon-usb` in
process and stream the same progress lines `pakon_replay` prints. Any other
path is a file from `web/static/`, the built page.

## Environment variables

Read at run time by the app and `pakon_web` unless noted. An empty value
counts as unset.

| Variable | Effect |
|---|---|
| `PAKON_DEBUG=0..4` | Log verbosity (all binaries). 2 adds `dx:` lines; 4 hexdumps every packet and reply. |
| `PAKON_ROOT=DIR` | The folder holding `web/static`, `oem/`, `profiles/` |
| `PAKON_RESOURCES=DIR` / `PAKON_FIRMWARE=DIR` | Captured scripts / HEX firmware (default `<root>/resources`, `<root>/firmware`) |
| `PAKON_DATA=DIR` | Settings (`settings.json`) and EEPROM archives (`eeprom/`); also where the window app keeps its single-instance lock |
| `PAKON_LOGS=DIR` | The log folder (set by the app and the Linux launcher) |
| `PAKON_EEPROM_DIR=DIR` | Use this EEPROM archive for every roll, whichever unit scanned it, and skip the automatic read |
| `PAKON_FDIA_DIR=DIR`, `PAKON_FDIA_*` | The Frontier engine's data (default `oem/fdia`) and switches: see `rust/crates/pakon-fdia/README.md` |
| `PAKON_PAKSCAN=FILE` | Scan with this capture script instead of detecting the model |
| `PAKON_ENGINE=ID` | Render with this registered colour engine, for scripts. Leave it unset for the app: when the page picks a built-in engine it sends no id, so the server would fall back to this one for every choice |
| `PAKON_FLAT=0` | No flat field |
| `PAKON_LINEWIDTH=N` (+ `PAKON_IR_LANE=0/1`) | Force the row layout (samples per row, IR lane) instead of detecting it per raw |
| `PAKON_OEM_SBA=0` | Skip the OEM scene balance |
| `PAKON_OEM_NRA=0` | PSI 3: no NRA noise reduction on the RPD picture |
| `PAKON_OEM_SCP=0` | PSI 3: no SCP LUTs before the scene balance |
| `PAKON_OEM_FLESH=0` | PSI 3: no flesh (skin) exposure shift |
| `PAKON_OEM_FUGC=0` | PSI 3: no FUGC curve near the film base |
| `PAKON_OEM_FALLOFF=0` | PSI 3: no lens falloff correction |
| `PAKON_OEM_CNA=1` | PSI 3: Premium Color Path's AutoTone (CNA, DRA, ContrastAdjust), rendered through PFD or AST; the PSI 3 Premium engine always runs it |
| `PAKON_OEM_CITRAS=0` | with CNA on: apply its LUT to each pixel instead of through PFD / AST |
| `PAKON_OEM_PFD=0` | with CNA on: Citras instead of PFD for high-aggressiveness frames |
| `PAKON_OEM_DRA=0` | with CNA on: skip DRA after it |
| `PAKON_OEM_CONTRAST=0` | with CNA on: skip ContrastAdjust's slope limits |
| `PAKON_PSI3_EBP=1` | PSI 3: run PSI 2.4's EBP on the finished render (experiment) |
| `PAKON_SBA_DMIN=0` | Don't give the scene balance the strip's measured film base |
| `PAKON_OEM_IR_CROSSTALK=0` | No red-to-infrared correction for colour negatives scanned on the base F-135 |
| `PAKON_OEM_DICE=0` | Use our own dust removal instead of the OEM's Digital ICE |
| `PAKON_DICE_DLL=FILE` | Tests: another `DMLDICELib.dll` |
| `PAKON_EXPORT_THREADS=N` | Frames exported at once (default: by cores and memory, see below) |
| `PAKON_TELEMETRY=0/1` | 0 turns crash reports and usage statistics off everywhere; 1 lets a checkout send them (still opt-in) |
| `PAKON_UPDATE_CHECK=0` | No check for a newer release |
| `PAKON_VERSION` | The app's version; set from `Info.plist` (Mac) or `release.env` (Windows, Linux) at startup. Enables the update check and telemetry. |
| `PAKON_RYBBIT_URL` / `_SITE_ID` / `_DOMAIN` | Where reports go; set the same way, only in release builds |
| `PAKON_STOP_STDIN` | `pakon_replay`: stop on a `stop` line on stdin |
| `PAKON_GOLDEN*` | Parity test data (above) |

Build-time variables (`PAKON_ARCH`, `PAKON_SIGN_IDENTITY`,
`PAKON_NOTARY_PROFILE`, `PAKON_DEB_ARCH`) are in the packaging READMEs.

## Where files go

| | macOS app | Windows | Linux (`.deb`) | From a checkout |
|---|---|---|---|---|
| Settings, EEPROM archives | `~/Library/Application Support/Pakon` | `%LOCALAPPDATA%\Pakon` | `~/.local/share/pakon` | `backups/` in the repo (git-ignored); the window app on Windows always uses `%LOCALAPPDATA%\Pakon` |
| Log (`pakon.log`) | `~/Library/Logs/Pakon` | `%LOCALAPPDATA%\Pakon\Logs` | `~/.local/state/pakon` | the terminal (Windows window app: as installed) |
| Scans (work folder, one folder per order) | `~/pakon` | `%USERPROFILE%\pakon` | `~/pakon` | same; set in the app |
| Temp (ribbon caches, exports, about 1 GB a roll; cleared at launch) | `/tmp/pakon_web` | `%TEMP%\pakon_web` | `/tmp/pakon_web` | same |

`PAKON_DATA` and `PAKON_LOGS` override the first two rows. The Linux launcher
(`packaging/linux/pakon`) honours `XDG_DATA_HOME` and `XDG_STATE_HOME`.

Inside the data folder:

- `eeprom/<model>-<serial>-<date>/`: the unit's EEPROM archive, all four
  copies with CRC results and SHA-256 hashes (`report.json`). The service
  reads it once per USB connection (at launch, after a firmware load, or
  before a scan or eject) with the OEM's read-only requests, archives a unit
  the first time it sees it, and afterwards picks the archive matching the
  connected serial. This data exists nowhere else; keep a copy off the
  machine ([EEPROM.md](EEPROM.md)).
- In each archive, `calibration-<film>[-base4|-base8][-noir].bin`: the saved
  light calibration. A scan reuses it within an hour, refreshes it after
  that, and runs a full calibration after 20 hours (`calcache::needed`);
  `flatfield.json` from `--light-cal` is used for raws without their own.

Beside each raw: its sidecar, `<raw>.json` ([Raw sidecar](#raw-sidecar)).

### Raw sidecar

Everything recorded about a raw goes in one JSON file beside it, `<raw>.json`
(`scan.raw` → `scan.raw.json`; a folder of planar raws → `<folder>.json`),
one section per kind (`pakon-sidecar`):

| Section | Holds | Written |
|---|---|---|
| `version` | The layout of the file (now 1) | every write |
| `film` | Film type: `c41`, `bw`, `bwc41`, `slide` | at the scan, when Process picks another |
| `format` | Framing format: `full`, `half`, `pano` | at auto-frame |
| `flat` | Calibration tables, row layout, scan duties, scanner model; the scanner's serial and its colour matrices (`neg_matrix`, `pos_matrix`, [EEPROM.md](EEPROM.md)) | at the scan |
| `dx` | Film product code read during the scan | at the scan |
| `strips` | Strip mode: each strip's rows and DX codes | at the scan |
| `crops` | Confirmed crops, their Adjust edits, the colour engine; with registered engines also `engine`, `engine_roll` (their choices for the roll); and `edits_by_engine`, the colour edits made with the other engines | at export |
| `details` | Export's photo details: `film`, `notes`, the roll's `date`, `per_frame`, and `dates` as `[{"at": <box centre row>, "date": "YYYY-MM-DD"}]` (kept by where the picture sits, so adding or removing boxes leaves them on their pictures) | as they are edited in Export |

Rules:

- **All per-raw metadata goes in the sidecar.** Something new to record about
  a raw is a new section here, never a new file beside the raw. Read and
  write it through `pakon_sidecar::get` / `set`; `set` rewrites the file
  atomically, one writer at a time.
- **The file is versioned.** `version` is the file's layout. A change that an
  older build cannot read (a section renamed, moved or given another shape)
  raises `pakon_sidecar::VERSION`; a new section or a new field inside one
  does not. A build reads a newer file as far as it goes and never writes
  it. Sections that had their own `version` (`flat`, `dx`, `strips`) keep
  it for their contents.
- **Older rolls are consolidated.** Builds before the sidecar wrote one file
  per kind: `<raw>.flat.json`, `.dx.json`, `.strips.json`, `.crops.json`,
  `.film`, `.format`. Opening such a raw in the app folds them into
  `<raw>.json` and removes them (`pakon_sidecar::consolidate`); a section
  the sidecar already has wins, and a file that cannot be read stays. Until
  then the readers fall back to the old files.

A strip-mode raw is framed strip by strip, so the open gate between strips
is never boxed. When the DX codes say the strips were fed out of film order
(sorted by the median frame number read on each; a strip without codes stays
behind the one fed before it), the cached ribbon is written in film order
and the frames are numbered in that order.

## Packaging

Each package is the one `pakon-app` binary plus the files it reads. No
Python, no libusb.

| Platform | Command | Output | Details |
|---|---|---|---|
| macOS | `packaging/macos/build.sh VERSION` | `dist/macos/`: `Pakon.app` + dmg (Apple silicon) and a universal app + dmg | `packaging/macos/README.md` |
| Windows | `packaging/windows/build.sh VERSION` | `dist/windows/Pakon-Setup.exe`, cross-built on macOS or Linux (in Docker when the tools are missing) | `packaging/windows/README.md` |
| Linux | `packaging/linux/build-deb.sh VERSION` | `dist/linux/pakon_<arch>.deb`, natively on Debian/Ubuntu or in Docker; `PAKON_DEB_ARCH=amd64\|arm64` | header of `packaging/linux/build-deb.sh` |

Release builds read `packaging/release.env` (from
`packaging/release.env.example`) for the version and the report server.

## Implementation notes

### Parity with the Python pipeline

The image pipeline repeats numpy's float arithmetic (f32 where numpy stays
f32, f64 where it promotes, numpy's percentile, median and pairwise-sum
rounding), so its output is bit-identical to the Python pipeline it
replaced.

| Part | Parity |
|---|---|
| Decode and ribbon: row layout, marker, leads, registration, flat field | bit-exact |
| OEM colour: density LUT, NegMatrix, adjustments, unsharp mask, rpd.pf table, grey | bit-exact |
| Film base (Dmin), roll balance | bit-exact |
| Slide: density, ColRevLut1 link, romm.pf, gaps, flare | bit-exact |
| TLX framing, all formats, both polarities (since corrected against `TLB.dll`, see [IMAGING.md](IMAGING.md), Framing) | exact at the time |
| Saturation / tone tables, slide adjustments | bit-exact |
| IR plane and our ICE | bit-exact |
| OEM Digital ICE (then under Unicorn; the Rust port equals that) | bit-exact |
| Scene balances and AutoTone analyses (Rust ports) against the OEM DLLs | bit-exact |
| Prescan / auto-frame / export of a whole 36-frame roll (ICE, SBA with FOS and the film base, adjustments, B&W) | every exported TIFF bit-identical |
| HTTP API: Python and Rust servers on the same requests and a whole roll | 51 of 51 checks equal, TIFFs bit-identical |
| A real scan decoded by both | identical |

Known differences:

- **No-EEPROM fallback JPEG** (`fallback`): `invert_c41` is bit-exact, but
  the rendered JPEG is within a mean of 0.43 codes, because Python ran rpd.pf
  through LittleCMS's 8-bit transform and Rust uses a 52³ table.
- **Colour tables**: the rpd.pf and romm.pf sRGB tables were generated once
  with LittleCMS and are embedded (`pakon-image/assets/*.srgb52.u8`); there
  is no LittleCMS at run time.
- **Slide saturation / tone** works in Rust (romm.pf evaluated through its
  matrix and TRC, within 0.003 of the LittleCMS table); the Python version
  raised on romm.pf (no lut16 tag). The page sends no saturation, so it did
  not show.
- **JPEG bytes** differ from libjpeg's (see below); pixels round-trip.

Protocol side: init, configure and teardown match all seven captures byte for
byte; event follow-ups reproduce 91 of the 95 captured acks (the rest depend
on reply data); scan start, LEDs, AFE, panel and advance match the captured
frames; the EEPROM fixtures of two units decode to the same values; the
calibration cache reads and writes the same bytes as the C driver's.

### Performance

Pipeline parts, against the Python pipeline on the same data:

| Step | Rust | Python |
|---|---|---|
| Decode + ribbon, whole 1.9 GB roll | 2.0 s | 13.9 s |
| OEM colour, one Base 16 frame | 38 ms | |
| Our ICE, one frame | 0.7 s | |
| OEM Digital ICE, one frame (parity run) | 1.9 s | 2.35 s |
| OEM roll balance stage | 0.3 s | 1.1 s |
| Whole 36-frame roll: prescan + export | 8.7 s + 32 s | ~61 s |

The app against the Python app, same requests, Apple M4 Pro: process 3.3–6.2×
faster, export without ICE 1.9×, a whole 33-frame roll (process, export with
sharpening, save) 2.6×. The contact sheet decodes and shrinks its frames in
parallel: 0.29 s for 33.

These figures are from when Digital ICE ran under emulation. The Rust port
takes 0.13 to 0.25 s per Base 16 frame where the emulated DLL took 3 to 10 s
(6-core Intel Core i7-8700B, several at once).

### Memory and the export worker rule

Before export the app holds 2.3 GB for a 36-frame roll (the Python app held
8.7 GB). Exporting 16 Base 16 frames, on a 6-core Intel Core i7-8700B with
32 GB (peak resident memory, the cached ribbon being paged in included):

| At once | Digital ICE | Time | Memory |
|---|---|---|---|
| 1 | yes | 10.6 s | 0.87 GB |
| 2 | yes | 7.9 s | 1.07 GB |
| 4 | yes | 6.7 s | 1.53 GB |
| 8 | yes | 6.5 s | 2.20 GB |
| 1 | no | 8.2 s | 0.80 GB |
| 4 | no | 6.3 s | 1.38 GB |

The image steps already use every core, so `pakon-roll` exports at most 4
frames at once: as many as there are cores, while 0.5 GB per frame fits in
half the physical memory, and at least 2 (`workers_for`). Low-memory mode
exports 2. `PAKON_EXPORT_THREADS` overrides both, up to one per core.

### Output files

- **TIFF**: our own 16-bit writer (raw negative and positive), with the
  film's name and ISO when the scan read the DX code. tifffile and Pillow
  read the tags back.
- **JPEG**: `jpeg-encoder`, 4:2:0 like Pillow, EXIF and XMP segments with
  the film name (description, caption, keyword) and ISO. The encoder's own
  downsampling keeps the top-left chroma sample of each 2×2 block, which
  aliases film grain into colour noise. `output::Rgb420` instead hands it
  the chroma averaged over each block as libjpeg's `h2v2_downsample` does (a
  box filter with alternating bias 1, 2, edges replicated, libjpeg's
  fixed-point YCbCr). The exported JPEGs then match Pillow's error against
  the TIFF to 0.001 code, with sizes within 0.1 %. The bytes differ from
  libjpeg's.
- Contact sheet and thumbnails use the `image` crate.

`cargo run -p pakon-image --example write_samples DIR` writes sample files
for checking with other readers.

### The OEM DLLs and the hardened runtime

Everything the app does is Rust; it runs none of the OEM's DLLs. The tests
do, to check the ports: `pakon-oem` maps each 32-bit x86 DLL at its preferred
base with its own PE loader, binds the imports to stubs and calls functions
under Unicorn. Unicorn compiles x86 code at run time, for which the macOS app
once needed two hardened-runtime entitlements; it needs none now. The app
links only system libraries, and `build.sh` fails if it links anything else
or needs a macOS newer than 13. The DLLs stay as shipped (`oem/README.md`).

### The window app

One app per user: an OS lock on `app.lock` (in `PAKON_DATA`, else a
per-user temp folder), so a crash leaves none behind; a second launch reads
`app.port` and asks the running one to come to the front. Closing the window,
Cmd-Q or a system quit ends a running scan as at the end of the roll and
waits for the teardown. Links open in the browser. The installed app writes
stdout and stderr, the scanner's lines included, to `pakon.log`.

### Firmware

On power-on the scanner is a bare FX2 bootloader (`0F05:F235`); after the
firmware load it re-enumerates as `0F05:F135`. The firmware is built from the
OEM Intel HEX files in `firmware/` (`PknLdr.hex`, the stage-1 loader taken
from the OEM `F235Ldr.sys`, and `Pakon7.hex`); the captured `f135.pakfw`
replay is the fallback. Provenance and the legal note: `firmware/README.md`.

## More documentation

| File | What's in it |
|---|---|
| [ROADMAP.md](ROADMAP.md) | What works, open work, open questions, known issues |
| [PROTOCOL.md](PROTOCOL.md) | Frames, replies, handshake, event service, DX, scan sequence, safety rules |
| [REGISTERS.md](REGISTERS.md) | Every register and command written, with encodings |
| [EEPROM.md](EEPROM.md) | The per-unit EEPROM: reading, archiving, layout |
| [IMAGING.md](IMAGING.md) | Image layout, decoder, colour pipeline, ICE, framing |
| [OEM_VERIFICATION.md](OEM_VERIFICATION.md) | How the colour ports were checked against Kodak's DLLs and TLX, and what is open |
| [SCANNER_FAMILY.md](SCANNER_FAMILY.md) | F-135 / F-135+ / F-235 / F-335 differences |
| `packaging/macos/README.md`, `packaging/windows/README.md` | Building and signing the Mac app; the Windows installer and its USB driver |

Credits, licence and privacy are in the [README](../README.md).
