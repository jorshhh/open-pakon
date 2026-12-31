<p align="center">
  <img src="brand/logo.png" width="142" alt="Pixel-art drawing of the Pakon F-135 scanner">
</p>

<h1 align="center">OpenPakon</h1>

<p align="center">
  <b>Kodak Pakon F-135 scanner software for Mac, Windows and Linux.</b><br>
  Your Pakon, back in service: scan film on your F-135 or F-135+ with the
  computer you already have.<br>
  Free forever. No old Windows PC needed.<br>
  <a href="https://openpakon.com"><b>openpakon.com</b></a>
</p>

<p align="center">
  <a href="https://github.com/jorshhh/open-pakon/releases/latest/download/Pakon.dmg"><b>⬇ Mac (Apple silicon)</b></a>
  &nbsp;·&nbsp;
  <a href="https://github.com/jorshhh/open-pakon/releases/latest/download/Pakon-Universal.dmg"><b>⬇ Mac (Intel)</b></a>
  &nbsp;·&nbsp;
  <a href="https://github.com/jorshhh/open-pakon/releases/latest/download/Pakon-Setup.exe"><b>⬇ Windows</b></a>
  &nbsp;·&nbsp;
  <a href="https://github.com/jorshhh/open-pakon/releases/latest/download/pakon_amd64.deb"><b>⬇ Linux (.deb)</b></a>
  <br>macOS 13 or later · Windows 10 or 11 (64-bit) · Ubuntu 22.04 or later, Linux Mint 21 or later
</p>

![Pakon's Frames page: a colour roll laid out as a strip, with a box around each picture](docs/images/frames.jpg)

## What is this?

The Kodak Pakon F-135 is a film scanner that photo labs used to scan 35 mm
rolls quickly. Lots of them are now in the hands of film photographers, but
the original software only runs on old versions of Windows.

**OpenPakon** is a free app that replaces it (on your computer the app is simply called Pakon). Plug the scanner into your computer, feed
a strip of film, and get finished pictures: JPEGs ready to share, 16-bit TIFFs
for editing, or the raw negatives. It uses Kodak's own colour processing, so
your scans look the way a Pakon scan should.

It's built in [Rust](https://www.rust-lang.org): one fast native app with
nothing else to install, the same on Mac, Windows and Linux.

It's an independent project, not made or supported by Kodak.

## Features

- **Runs on a modern computer.** macOS, Windows 10 and 11, and Linux. No
  old PC, no virtual machine; on Windows the installer sets up the scanner's
  USB driver for you.
- **Kodak's colour.** The same colour inversion, scene balance and rendering
  as the original software, reproduced in the app.
- **Colour negative, black & white and slide film.** Slides are scanned as
  unmounted strips.
- **Check every frame before you save.** Pakon finds the pictures on the
  strip; you nudge, add or remove the boxes, including half and panoramic
  frames.
- **Saves the way a lab does.** Each roll gets its own numbered folder with
  JPEGs, TIFFs, raw negatives and a contact sheet. Open a roll again later
  and your boxes come back.
- **Knows your film.** The scanner reads the code printed on the film's edge;
  when Pakon recognises it, the film name and ISO go into every picture's
  details (for example "Kodak Gold 400").
- **Even edges.** Pakon calibrates the scanner's light before every scan, so
  the edges of each picture aren't darker than the middle.

![Pakon's Export page: save the roll as JPEGs, TIFFs, raw negatives or a contact sheet, above a grid of finished frames](docs/images/export.jpg)

## Which scanners work?

| Scanner | Works? |
|---|---|
| **Kodak Pakon F-135** | Yes, fully. This is the scanner Pakon is tested on. |
| **Kodak Pakon F-135+** | Yes. It scans with settings recorded from another F-135+, so there are fewer options for now. |
| F-235, F-335 | No. They're different machines inside. |

## Getting started

1. **Install.**
   - **Mac:** download `Pakon.dmg` for an Apple silicon Mac, or
     `Pakon-Universal.dmg` for an Intel Mac (it runs on both). Open it and
     drag Pakon to Applications. It's signed and notarized, so it opens like
     any other app.
   - **Windows:** run `Pakon-Setup.exe`. It isn't signed yet, so Windows may
     warn you: click **More info**, then **Run anyway**. When Windows asks for
     administrator permission, say yes: that's the installer setting up the
     scanner's USB driver (once; it replaces Kodak's driver if you had it).
   - **Linux:** install `pakon_amd64.deb` with
     `sudo apt install ./pakon_amd64.deb`. It's built for Ubuntu 22.04 or
     later and Linux Mint 21 or later, and lets you use the scanner without
     `sudo`.
2. **Connect the scanner.** Plug it into your computer with USB and switch it
   on.
3. **Open Pakon** and go to **Scan**. The first time after the scanner is
   switched on, press **Load firmware** (the scanner forgets it when it's
   powered off). The first time Pakon sees your scanner, it saves a copy of
   the scanner's factory settings ([where](#where-pakon-keeps-things)). Keep
   a backup of that folder somewhere safe: it exists nowhere else.
4. **Scan.** Pick the film type and press **Scan**. Pakon calibrates for
   about a minute: **keep the film out** until it says *"Motor running — feed
   the film now"*, then feed the strip. The scan stops by itself after the
   film comes through.
5. **Check the frames.** The roll opens in **Frames**. Pick the **Format**
   (full frame, half frame or panoramic) and press **Auto-frame** to put a box
   on every frame, or click to place a box yourself and press **Enter** to add
   the next one. Use the arrow keys to nudge.
6. **Adjust.** Press **Adjust** to see every frame. Click one (Shift-click
   a run, **Select all** for the roll) and use the controls on the right for
   colour, density, contrast and saturation, or turn and flip it. The
   previews change as you click. Beside the frames, for the whole roll:
   **Colour** picks the look: PSI 3 (the default; tick **Premium colour**
   for contrast and range fitted to each frame); PSI 2.4, the older Pakon
   software's, with deeper blacks and stronger correction of under-exposed or
   tinted frames; or, for colour negatives, **Frontier**, the look of Fuji's
   Frontier minilab software, with its own **Highlights**, **Shadows**,
   **Face detector** and **Under / over** controls. **Digital ICE** removes
   dust and scratches. **Sharpen** (Low, Medium, High; the stronger settings
   also sharpen the film grain) applies to the export, and the previews show
   it roughly.
7. **Save.** Press **Export**, then choose what to save: JPEGs, TIFFs, raw
   negatives or a contact sheet. Everything lands in your work folder
   (a `pakon` folder in your home folder unless you pick another), one
   folder per roll.

If a strip stays inside the scanner, press **Advance film** on the Scan page.

## Good to know

- When a new version is out, Pakon shows a banner. On a Mac and on Windows,
  **Install** updates it in place and restarts it. On Linux, install the new
  `.deb` over the old one. Your scans and settings stay where they are.
- For B&W film developed in colour chemistry (Ilford XP2, Kodak BW400CN),
  pick **B&W C41** as the film type. Dust removal works on it, as it does
  on colour negative.
- Dust removal works on slides (E-6) too. On a slide with large blown-out
  highlights it can smooth the grain in them; turn it off in Adjust for
  that roll.
- If the scanner stops responding, switch it off and on, then load the
  firmware again.
- If something goes wrong, please
  [open an issue](https://github.com/jorshhh/open-pakon/issues) with the
  log ([where](#where-pakon-keeps-things)).
- **Another Linux, or a scanner shared on your network:** run Pakon from
  source. See the [technical guide](docs/TECHNICAL.md).

## Where Pakon keeps things

| | Mac | Windows | Linux |
|---|---|---|---|
| Scans (the work folder) | `~/pakon` | `%USERPROFILE%\pakon` | `~/pakon` |
| Settings and the scanner's factory settings | `~/Library/Application Support/Pakon` | `%LOCALAPPDATA%\Pakon` | `~/.local/share/pakon` |
| Log | `~/Library/Logs/Pakon/pakon.log` | `%LOCALAPPDATA%\Pakon\Logs\pakon.log` | `~/.local/state/pakon/pakon.log` |

The work folder can be changed in the app. Temporary files (about 1 GB per
roll) go to the system's temp folder and are cleared when Pakon starts.

Each scan keeps its scanner's colour settings beside it, so a roll looks the
same on any computer. Older scans, and scans from other software, take them
from the factory settings saved here. If the scanner that made a roll isn't
among them, **Process** says so in red, and another scanner's colour settings,
if there are any, stand in until you connect that scanner once.

## Coming next

More resolutions and everything the F-135+ still lacks. Follow along in the
[issues](https://github.com/jorshhh/open-pakon/issues).

## For developers

Pakon is written in Rust (`rust/`): one binary holds the scanner driver, the
image pipeline, the web service and the window. Building from source, the
command-line tools, the web service, the driver's design and the scanner's
protocol are all in the **[technical guide](docs/TECHNICAL.md)**, with deeper
notes in [`docs/`](docs/) and what's next in the
[roadmap](docs/ROADMAP.md).

## Privacy

The first time it opens, the app asks whether it may send anonymous
**crash reports** and **usage statistics**. Nothing is sent unless you say
yes, each has its own switch, and you can change your mind any time on the
**Settings** page. They go to the developer's own server running
[Rybbit](https://rybbit.com) (open-source analytics), not to a third party.

- **Crash reports:** the error and where it happened in the code, and for a
  failed scan the last lines of the scanner log.
- **Usage statistics:** which pages you open, how long scans, processing and
  exports take, the film type, the number of frames, the export format, the
  scanner model, and the light calibration before each scan (LED currents
  and duties, A/D gains and offsets, the light levels it measured).
- **Never sent:** your pictures, file or folder names, roll names, or your
  scanner's serial number or factory settings.

Pakon also asks GitHub whether there's a newer version. Copies you build
yourself never send anything; see the
[technical guide](docs/TECHNICAL.md) and
`rust/crates/pakon-web/src/telemetry.rs` for details.

## Credits

pakon stands on other people's work:

- **Ali Bosworth**:
  [pakon-reference](https://github.com/alibosworth/pakon-reference) (CC BY
  4.0), the public, implementation-agnostic reference for the F-X35 family.
  The DX barcode support is built on its account of the sensor block, the
  barcode layout and the OEM product-code table; its EEPROM layout and safety
  rules are used throughout. Ali also brought up and verified the F-135+ on
  serial 16402: its captures are the source of `resources/f135plus/` and of
  the F-135+ facts in `docs/SCANNER_FAMILY.md`. Several of the reference's hardware facts
  were measured with this project.
- **Mats Fagerberg** ([thetalkingdrum](https://github.com/thetalkingdrum)):
  the base F-135 EEPROM dump (serial 2233) used as a test fixture, via
  pakon-reference, pointing us to nkscan for Digital ICE, the contrast fix
  ([#118](https://github.com/jorshhh/open-pakon/pull/118)) and the PSI 2.4
  colour engine: its KCDFS balance (first run under emulation) and the EBP port
  ([#119](https://github.com/jorshhh/open-pakon/pull/119),
  [#122](https://github.com/jorshhh/open-pakon/pull/122)), and the Frontier
  engine: the port of Fuji's FDIA (`fdia-core`) and its fit to Pakon scans.
- **Digital ICE** ([#37](https://github.com/jorshhh/open-pakon/pull/37)): a
  port of the dust removal in
  [nkscan](https://github.com/activexray/nkscan) (`src/dust.rs`, MIT OR
  Apache-2.0, © the nkscan authors), which implements the pipeline documented
  by [openICE](https://github.com/a6o/openICE) (a6o, GPL-3.0).
- **Kai Kaufman** ([ktkaufman03/FX35](https://github.com/ktkaufman03/FX35)):
  the open-source FX35 Windows driver. Its package carries the OEM firmware
  as Intel HEX (`firmware/README.md`), and with logging added it recorded the
  F-135+ captures (`tools/fx35_datalogger.py`, at git tag `python-final`).
- **Stefan Dierauf**: libpakon, an independent C++ driver, used as a
  read-only reference.
- **Kodak / Pakon**: the original F-X35 software. Its F-135 engine `TLB.dll`
  was reverse-engineered for interoperability (`docs/PROTOCOL.md`,
  `docs/IMAGING.md`); the
  colour engine `PakonIMAu.dll` (PSI 3.x, and PSI 2.4's build for the
  PSI 2.4 engine) was ported to Rust in part, with the original kept as the
  reference for the tests; its scene-balance and KCDFS data and the DX
  product-code table are used as-is (`oem/`), as are the colour profiles in
  `profiles/` (© Eastman Kodak Company).
- **Applied Science Fiction**: Digital ICE. Its library `DMLDICELib.dll` was
  ported to Rust too, with the original kept as the reference for the tests.
- **Fujifilm**: FDIA, the image engine of the Frontier scanner software. Its
  pixel stages were reimplemented from the disassembly of its Windows DLLs
  (`rust/crates/fdia-core`); its parameter files and tables are in `oem/fdia`,
  some as shipped, some rearranged or converted (listed in `oem/README.md`).
- **Software**: [Rust](https://www.rust-lang.org) and its crates, among
  them [nusb](https://github.com/kevinmehall/nusb) (USB),
  [axum](https://github.com/tokio-rs/axum) and
  [tokio](https://tokio.rs) (the web service),
  [tao](https://github.com/tauri-apps/tao) and
  [wry](https://github.com/tauri-apps/wry) (the app's window),
  [ndarray](https://github.com/rust-ndarray/ndarray) and
  [rayon](https://github.com/rayon-rs/rayon) (the image pipeline),
  [image](https://github.com/image-rs/image) and
  [jpeg-encoder](https://github.com/vstroebel/jpeg-encoder);
  [Unicorn](https://www.unicorn-engine.org) (to test the ports of the OEM
  code against the original), [LittleCMS](https://www.littlecms.com) (the `rpd.pf`
  and `romm.pf` tables were computed with it),
  [NSIS](https://nsis.sourceforge.io) and [MinGW-w64](https://www.mingw-w64.org)
  (the Windows installer and tools), [libwdi](https://github.com/pbatard/libwdi)
  (a reference for setting up the Windows USB driver),
  [Ghidra](https://ghidra-sre.org) (reverse engineering) and
  [Rybbit](https://rybbit.com) (opt-in analytics). Earlier versions were
  built on libusb, FastAPI, uvicorn, NumPy, Pillow, tifffile, PyUSB, pefile
  and pywebview.

## License

Free and open source under the GNU Affero General Public License, version 3
or later (`AGPL-3.0-or-later`). Full text in `LICENSE`; see `NOTICE` for
copyright and third-party terms.

AGPL was chosen because the web app is the product: §13 requires that anyone
who runs a modified pakon as a network service offer its source to the users
of that service, which plain GPL would not.

The scanner firmware under `firmware/`, the Kodak and Fuji files under `oem/`
and the Kodak files under `profiles/` are third-party files with their own
terms and are **not** covered by this license; see `firmware/README.md`,
`oem/README.md` and `profiles/README.md`.

## Disclaimer

Reverse-engineered and unofficial. Not affiliated with or endorsed by Kodak,
Pakon or Fujifilm.
