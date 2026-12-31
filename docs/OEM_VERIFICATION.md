# How the colour ports were checked against Kodak's software

How the native ports of PSI 3 (`PakonIMAu.dll`, `kodakcms.dll`), PSI 2.4
(`oem/psi24/`) and Digital ICE (`DMLDICELib.dll`) were compared with the
originals, what that turned up, and what is still open. How the pipeline
works is in [IMAGING.md](IMAGING.md).

## Method

1. **Unit tests** in `pakon-image` and `pakon-roll`: edge cases and pinned
   results. They need no DLL.
2. **The DLLs' functions under emulation** (`pakon-oem`, tests only): each
   port runs next to the original x86 code, at Windows' 53-bit x87 precision.
3. **The whole DLL on Windows' own terms** (`psi3_real.rs`, `psi24_ref.rs`,
   `kcdfs_real.rs`, `psi3_exports_match_the_real_dll`): the unmodified DLL is
   driven through its public API under Wine or Windows (`PIAnselStartNewRoll`
   to `PIColorAdjustPlanar`), and every stage's output is compared with ours.
4. **A roll scanned by TLX**: its linear files through our colour path,
   against its own finished pictures.

Level 3 matters most. The emulated tests agree when the test host and the
port share a wrong assumption about how the DLL's parts are put together, and
that is where the bugs below were.

## Results

**Against the real PSI 3 DLL**, on 26 captured rolls, all 192 × 128 (18
Standard and 8 Premium — two real 36-frame rolls, variants of them, and made
blank frames; 3 rolls also have full-size 3062 × 2000 exports):

| Compared | Cases | Result |
|---|---|---|
| Standard, 12-bit RPD and every analysis | 324 pictures | no differences |
| Premium, 12-bit RPD and every analysis | 264 pictures | no differences |
| sRGB, 8 bits | 208 pictures | no differences |
| Whole exports at 3062 × 2000 | 6 pictures | no differences |
| Brightness, contrast and red sliders, 8 bits | 6 settings on one test grid | no differences |
| Saturation and the Warm tone | 5 settings on the same grid | close on average, not exact: 0.24–0.69 levels mean over real-picture colours (under 0.4% of values > 10 off; worst up to 36–41 on strong blues/cyans) |

**Against the real PSI 2.4 DLL**: KCDFS's SCP LUTs and shifts have no
differences on two captured rolls (25 and 4 frames).

**Against TLX.** One C-41 roll (39 pictures, Base 16, PSI 3 Standard, F-135+
17157) was saved by TLX as linear files and as finished TIFFs. That PC had the
community no-falloff mod, so compare with `PAKON_OEM_FALLOFF=0`; Kodak's own
setting has falloff on, and so has our default. TLX's linear files through our
colour path, given TLX's film base, against its TIFFs, 8-bit levels:

| Frames 1A–36A | Mean | Median frame | Worst frame |
|---|---|---|---|
| Before these fixes | 7.4 | 6.4 | 24.0 |
| Now, as the app runs | 1.8 | 1.0 | 12.1 |
| Now, with the balance picture started where TLX's was | 0.00 | 0.00 | 0.00 |

What is left in the second row is where the blocks of the small balance
picture start. TLX counts them from the strip's first line, which fell one row
before each picture on this roll; ours start at the picture's first row. With
that one row moved, 99.995% of TLX's 702 million samples (all 39 pictures) come
out exactly equal. The start is different on every scan, so two TLX scans of
one roll should differ by about as much [INF].

Some frames react strongly to it, because the skin correction only runs when
enough skin is found, and a frame near that limit flips. TLX's own data flips
the same way when the start is moved by a row.

## What was wrong

| Stage | OEM source | What the DLL does, and what we did |
|---|---|---|
| Density LUT | `TLB.dll` | Keeps whole numbers. We kept the fractions: 85.5% of TLX's 702 million RPD samples were exact, now 99.99%. |
| Balance picture | `TLB.dll` `0x10010e34`, `0x100246d0` | A 250 × 375 portrait picture, the strip turned half round, each pixel a weighted sum of an 8 × 8 block. We gave the balance an evenly averaged 192 × 128 landscape one. |
| Fogged columns | `FUN_10218110` | Fogged columns of the analysis picture are left out of the first round. We kept them; on the 192 × 128 landscape captures fogged frames were off by over 200 codes (on the app's 250 × 375 portrait picture a film end runs across rows, so it has no effect on film ends). |
| Shift from two rounds | `FUN_10100260` | Density comes from the round before the SCP LUTs, colour from the round after. We took both from the second. Also runs with SCP off. |
| Film base, second round | `SbaCalcFosResults` | Starts from the first round's film base, not the caller's. |
| FUGC | `FUN_101fc370` | Darkens the thin end of the negative, by up to 236 codes (205 at entry 300, 105 at the film base, 500), on every film. We left it out. |
| Lens falloff | `0x102aebd0` | Only between exposure levels −0.5 and 7. We always ran it. |
| Noise reduction | `noiseTable.map` | The noise table follows the film's ISO. We always used one. |
| Skin correction | `exposureLimit` | None on frames below exposure level −4. |
| Premium's tone analysis | `PakonIMAu.dll` | Measures the picture with FUGC and falloff in. We measured it without, 40–44 codes off. |
| Blank frames, `ToneHelper` | `FUN_101db890` | Blank frames are rated high, and the measures round in 32-bit floats. The rating was wrong for blank frames, the measures inexact on 89 of 144 frames. |
| PFD | `FUN_100aa3c0` | Always 8 levels, blurred in whole numbers. |
| RPD to sRGB | `kodakcms.dll` | One 31³ table and a curve, the same DLL as PSI 2.4's. Our 52³ table was 1–3 levels off on average, up to 42 on strong colours. |
| Sliders | `0x10013bc0` | Brightness, contrast and RGB cut to whole numbers. |

## Where we differ on purpose

- **Contrast clipping** (`0x10014910`): with contrast on and a channel's net
  offset at 0, the DLL leaves some codes above 4095 unclipped. We always clip.
  It starts at RPD 3248 at the earliest; our real pictures reach 2809.
- **Saturation and B&W tone** add our own 52³ table's change to Kodak's colour,
  so moving those sliders does not switch to another colour engine. On average
  over real-picture colours this is closer to Kodak (0.24–0.69 levels; under
  0.4% of values > 10 off), but on strong blues and cyans where Kodak's red is
  already clipped to 0 the worst-case error is larger (sat −5: 38 vs 21 before,
  Warm: 36 vs 21, sat +5: 41 vs 40).
- **Short pictures.** In a balance picture under 144 rows some of the DLL's samples
  lie past its end. Ours are made lower until they fit, so a cut-off frame or a
  wide camera photo is still balanced.
- **Unsupported settings are errors.** The port covers the parameter files
  that ship for the F-135 and F-135+. Where the DLL has branches those files
  never reach, ours returns an error, not a wrong picture.

## Running the checks

From `rust/`. The captures are not in the repository; without its variable
each of those tests passes without checking anything.

| Check | Command |
|---|---|
| Everything without a DLL | `cargo test --workspace --exclude pakon-oem --exclude pakon-app` |
| Emulated DLLs | `cargo test -p pakon-oem` |
| PSI 3 captures | `PAKON_PSI3_REAL=<dir> cargo test -p pakon-image --test psi3_real`, and `-p pakon-roll --lib psi3_exports` |
| PSI 2.4 captures | `PAKON_PSI24_REF=<dir> cargo test -p pakon-image --test psi24_ref` |
| KCDFS captures | `PAKON_PSI24_KCDFS=<dir> cargo test -p pakon-image --test kcdfs_real` |

## Still open

- **From our own scan to TLX's picture.** Three scans of the same roll,
  cropped where TLX cropped them, are 3.8 levels off on average (8.3 before
  these fixes; 8 × 8 pixel averages). Most of the rest is how the scan is
  handled (flat field, film base), which is not covered here.
- **One roll, one scanner, one setting** for the TLX comparison: C-41, Base 16,
  Standard, falloff off.
- **A film base that reads too high** (a fogged leader, or none on a roll of bright
  frames) makes FUGC lift the shadows instead of darkening them. The DLL does the
  same from the same film base, so the base has to be right.
- **Premium's analysis at 250 × 375.** All 26 rolls captured from the DLL are
  192 × 128, so Premium's analysis (CNA, DRA, ContrastAdjust, ToneHelper) has
  never been compared with Kodak at the 250 × 375 size the app uses.
- **Not compared with the DLL:** black and white (balanced like colour negative here,
  FUGC included), the Cold and Sepia tones, slides, sharpening, and Premium's AST stage on a real
  low-contrast frame (the ones tested were made).
- **PSI 2.4 half frames and panoramas** still get an evenly averaged balance
  picture.
