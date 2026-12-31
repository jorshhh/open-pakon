# Imaging pipeline

How the scanner's raw `0x86` image stream becomes exported files: decode,
flat field, framing, the OEM colour path, balance, adjustments, dust
removal and output. The wire protocol and calibration sequence are in
[PROTOCOL.md](PROTOCOL.md) and [REGISTERS.md](REGISTERS.md), the per-unit
EEPROM data (NegMatrix, PosMatrix, offsets) in [EEPROM.md](EEPROM.md), the
models in [SCANNER_FAMILY.md](SCANNER_FAMILY.md), the code layout in
[TECHNICAL.md](TECHNICAL.md), and open work in [ROADMAP.md](ROADMAP.md).

Markers: **[C]** confirmed (read from the OEM code or data, or measured on
hardware); **[INF]** inferred. OEM addresses refer to `TLB.dll` 3.1.0.28
(the F-135 / F-135+ engine), `PakonIMAu.dll` (the colour engine, built on
Kodak's Ansel library) and `DMLDICELib.dll` (Applied Science Fiction
Digital ICE). Hardware measurements are on F-135 serial 3054 unless noted;
F-135+ stream facts come from serial 16402 (captures) and serial 138
(code-built scans in all six modes).

## Overview

| Step | What happens | Code |
|---|---|---|
| Raw stream | 16-bit LE samples, one scan line per row, R,G,B triplets then an optional IR block | `pakon-image/src/decode.rs` (`detect_row_layout`, `marker_column`) |
| Ribbon | marker-align rows, deinterleave, register the trilinear lines on red | `decode.rs` (`measure_leads`, `validated_leads`, `register`), `ribbon.rs` (`build`) |
| Flat field | `black + (raw − dark) × gain` per column, from the calibration line | `flat.rs`; tables written by `pakon-scan/src/calib.rs` |
| IR plane | the IR block, flat-fielded against the open-gate IR | `ice.rs` (`ir_plane`) |
| Framing | the OEM picture grid (`FN_iFramePictures`) | `framing.rs` (`frame_grid`) |
| Dust removal | the OEM's Digital ICE, ported from `DMLDICELib.dll` (or our own, `PAKON_OEM_DICE=0`) | `dice.rs`, `ice.rs` |
| Colour | density LUT → per-unit NegMatrix → 12-bit RPD → Kodak CMM (`cmm.rs`) / `rpd.pf` → sRGB | `colour.rs` (`render_oem`), `cmm.rs`; slides `slide.rs` (`render_slide`) |
| Balance | Ansel SBA + FOS, ported from `PakonIMAu.dll`, else a roll balance | `pakon-image/src/ansel/` (`sba.rs`, `fos.rs`, `scp.rs`, `pcode.rs`), `balance.rs` (`roll_balance`) |
| Adjustments | the OEM `PIColorAdjustPlanar` arithmetic, saturation / B&W tone profiles | `colour.rs`, `adjust.rs` |
| PSI 2.4 (per roll) | KCDFS balance, ported from PSI 2.4's `PakonIMAu.dll`, Kodak CMM to sRGB, EBP finishing | `ansel/kcdfs.rs`, `psi24.rs`, `ebp.rs` |
| Fallback | no EEPROM archive: Dmin positive, `rpd.pf` look for the JPEG | `fallback.rs` |
| Output | 16-bit TIFFs, JPEG, thumbnails, preview strip, contact sheet, DX metadata | `output.rs`, `film.rs` |
| Colour engines | per engine (PSI 3, PSI 2.4; a program can register more, [TECHNICAL.md](TECHNICAL.md#colour-engines-from-outside-the-workspace); Frontier is one, [FDIA.md](FDIA.md)): RPD profile, scene balance, render, preview decisions; slide and fallback are shared | `pakon-roll/src/engine.rs`, `engine/` |
| Orchestration | prescan, autoframe, export of a roll | `pakon-roll/src/lib.rs` |

All `pakon-image` paths are under `rust/crates/`. The app runs the pipeline
in two stages, as a minilab does: a **prescan** (ribbon, film base, frames,
preview strip) and, after the operator confirms the frame boxes, an
**export** (crop, dust removal, balance, render, write).

## Raw image stream

### Row layout [C]

The `0x86` stream is unsigned 16-bit little-endian samples. Each scan line
is `width` per-pixel interleaved R, G, B triplets, followed by a block of
`width` IR samples when IR is on (one IR sample per pixel, not
interleaved):

```
[R0 G0 B0 R1 G1 B1 … R(w−1) G(w−1) B(w−1)] [IR0 IR1 … IR(w−1)]   (IR block only with IR on)
```

So `row_samples = 3 × width`, or `4 × width` with IR. The width is fixed per
resolution ("Base"): the OEM's per-base table gives 2000 / 1500 / 1000
output pixels at Base 16 / 8 / 4 across a 23.7 mm image height, and the
film advances one pixel pitch per line (square pixels, ~11.85 µm at
Base 16).

| Resolution | IR | Samples/row | Width (px) | Seen on |
|---|---|---|---|---|
| Base 16 | on | 8000 | 2000 | F-135 (the usual colour mode); F-135+ serial 138 |
| Base 16 | off | 6000 | 2000 | F-135+ captures and serial 138; F-135 with IR off |
| Base 8 | on | 6000 | 1500 | F-135+ serial 138; F-135 from the rule |
| Base 8 | off | 4500 | 1500 | F-135+ captures and serial 138; F-135 with IR off |
| Base 4 | on | 4000 | 1000 | F-135+ captures and serial 138 |
| Base 4 | off | 3000 | 1000 | F-135+ captures and serial 138; F-135 with IR off |

The stride alone is ambiguous: 6000 is both Base 16 without IR and Base 8
with IR. The scan therefore records `row_samples` and `ir_lane` in
the `flat` section of the raw's sidecar (`<raw>.json`), and the decoder takes the layout from there
(`flat::flat_row_layout`). Without it, `detect_row_layout` autocorrelates a
central window of the file (up to 2 M samples) at each known stride and
takes the smallest stride within 0.02 of the best score (multiples of the
true stride score as high), provided the best reaches 0.6. Its table assumes
6000 means no IR. `PAKON_LINEWIDTH` (with `PAKON_IR_LANE=0/1`) forces a
layout.

The IR block is the scanner's defect channel: infrared passes through the
dyes but is blocked by dust and scratches. Silver B&W blocks IR, so it is
scanned with IR off and has no IR block.

### Line marker and row origin [C]

The scanner sets bit 0 of the first RGB word of every line; no other sample
has it set. The OEM uses it as a sync check (`EC_DRV_LostSync` when a line's
first word has bit 0 clear). It is present in calibration reads too, lit or
dark, IR on or off.

A raw file starts wherever the capture started, so the triplet phase is
unknown. `marker_column` finds the word position whose bit 0 is set in at
least 60% of sampled rows (three blocks of 1000 rows: start, middle, end),
and every row is rotated so that word becomes column 0 (`sample[(3 px + c +
marker) mod row_samples]`). After this the order is R, G, B. Rows are rotated
within the file row rather than re-sliced, so the last `marker` samples of a
row come from the previous scan line; on code-built scans the marker sits at
column 1.

The marker-aligned R, G, B order replaces several older decoder models
(B,R,G order, per-zone channel order, an IR band mid-line), which were
artefacts of a floating row phase.

## Decode to the RGB ribbon

### Trilinear registration [C]

The CCD is trilinear: the green and blue lines sit 8 and 16 lines from red
at Base 16. A feature on raw row `y` in red appears on row `y + 8` in green
and `y + 16` in blue, so the output row `i` takes R from raw row `i`, G
from `i + 8` and B from `i + 16`. The spacing scales with the width:

| Resolution | G lead | B lead | Measured |
|---|---|---|---|
| Base 16 | −8 | −16 | F-135, IR on and off |
| Base 8 | −6 | −12 | F-135, IR off |
| Base 4 | −4 | −8 | F-135, IR off |

`measure_leads` measures the leads on the central 30% of the rows: the
vertical log gradients `ln(v + 50)` of every third column, correlated over
±40 lines. `validated_leads` accepts the measurement only if `−13s ≤ g ≤ −3s`
and `−22s ≤ b ≤ −9s` (`s = width / 2000`), else uses the fixed spacing above
(`trilinear_leads`, rounded half to even). On the F-135+ captures the
measured leads came back implausible and the fixed spacing rendered clean;
whether the Plus firmware already line-aligns is open.

`register` deinterleaves and co-registers in one pass and crops to the rows
every channel covers. Red is the reference, so ribbon row `y` is raw row
`y`; the IR plane uses the same rows (IR-to-visible offset measured 0 rows,
0 columns).

### The ribbon

`ribbon::build` produces the whole roll as one `(rows, width, 3)` 16-bit
image: layout, marker, leads, registration, flat field, and the IR plane
when the raw has an IR lane and the flat field has an IR table. The prescan
caches the ribbon and the IR plane as memory-mapped `.npy` files, so the
export crops frames without decoding again.

## Flat field

### The OEM correction [C]

`TLB.dll` calibrates on the open gate with the motor stopped (calibration
details in [PROTOCOL.md](PROTOCOL.md)). After the LED duties converge it
averages 128 dark lines and 128 bright (open-gate) lines per column
(`FUN_1001f550`, inputs are 128-line sums):

```
den[c]  = (B[c] − D[c]) − (Bmask − Dmask)
gain[c] = min(125 · 2³² / den[c], 0x3FFFF)          16.16 fixed point
        = 64000 · 65536 / (mean bright − mean dark − black drift)
```

`Bmask − Dmask` is the drift of the optically black pixels between the two
passes. The open gate thus normalises to 64000 per column (IR: numerator
`0x7530000000`, 60000). Per line (`FUN_100246d0`, MMX):
`out = (raw − dark[c] − smear) · gain[c] / 2¹⁸`, which puts the open gate at
16000 in the 14-bit domain. The smear coefficient is `65536 · (Bmask − Dmask) /
(Bactive − Dactive)` per channel, cut to a whole number and kept only when it
falls in 1..699. With an IR lane it becomes a ramp across the line,
`smear[c] = s − trunc(c · s / (width − 1))`: all of it at the first column, 0 at
the last, or 1 where the floating-point step rounds down (PSI 3
`0x1001fa6e`–`0x1001fb65`, applied at `0x10024bfb`–`0x10024c2b`;
PSI 2.4 the same, `0x1001f38e` and `0x100248eb`). Without one it is the same in
every column (`0x10025458` onwards). What comes off is `smear[c] · level / 65536`,
where `level` is the mean of the line before after its own correction, times 4
(64000 for open gate), and 0 before the first line. The `125 · 2³²` constant is also what
an independent clean-room F-135 driver uses. Anything brighter than 16383 is
cut to 16383 (saturating add and subtract of `0xC000`, `0x10073460`).

`TLB.dll` does not store the open gate before the film
([PROTOCOL.md](PROTOCOL.md#end-of-film)). We found no special treatment of
open gate that is left inside a picture. Only the film-base measurement has a
check, for 16383, which its input never reaches (see Scene `dmin` below).

### Ours [C]

`flat.rs` applies the same correction in the raw 16-bit domain, keeping the
~300 black the A/D offset loop targets (`RAW_BLACK = 300`):

```
gain[c] = min(64000 / ((bright[c] − dark[c]) − drift), 0x3FFFF / 65536) × slide_scale[c]
out     = clip(300 + (raw − (dark[c] − dark_shift) − (smear[c] × level >> 16)) × gain[c], 0, 65535), rounded
drift   = mean(bright[0:black_px]) − mean(dark[0:black_px])
```

The open gate lands at 64300; `(v − 300) / 4` then gives the OEM's 16000.
The smear is the DLL's, worked out from the tables, not read from the sidecar's
`smear`, which is 0 in files that recorded 20 black pixels. It is small: R/G/B 86/18/6 on F-135+ 17157, about
71/19/6 on F-135 2233. On a 17157 roll it takes off 4.9 / 1.0 / 0.2 of 16383 at
the first columns, 2.1 / 0.3 / 0.0 in the middle and nothing at the last. On a
slide it is divided by `slide_scale`, as the level it is a share of is that
much lower [INF]. The live preview during a scan leaves it out.

**The dark table's IR lag.** With an IR lane `TLB.dll` records the dark table
with the IR LED at its calibrated current and duty and then shifts each channel
so that its lowest column reads 300 (`FN_bCalibrateFixedPatternIrLag`, PSI 3
`0x1001fb80`, PSI 2.4 `0x1001f4a0`). `calib.rs`
captures it the same way and records the shift beside it as `dark_shift` (lowest
scan column − 300, R/G/B); `flat.rs` takes it off the table it subtracts. A dark
table taken at IR current 1 and half duty instead (IR ~4,700 against ~37,000 at
scan on 17157) leaves a ramp of `+23 / +25 / +21` of 16383 across the line
against TLX; at the calibrated values it is `+1.3 / +2.0 / −2.1`. The shift on
17157 is `31.6 / 53.4 / 27.0` raw,
about 8 / 15 / 8 of 16383. About 25 raw of it is IR light that lifts every
column; `G` has more because its A/D dark offset settles near 330 (within
`300 ± 32`). TLX's raws contain this lift: without it the darkest blocks read
5 / 11 / 2 below TLX, with it 3 / 4 / 6 above. Files without
`dark_shift` (older, or IR off) are read as before. A saved calibration under an
hour old keeps its old dark table, so force a full calibration after updating.

**Not the DLL's: one dark table instead of two.** `TLB.dll` works out the gain
and the smear (`0x1001f550`) from a dark table taken before the LEDs are set
(`bCalibrateFixedPatternDark`, `0x1001e4a0`); the IR-lag table is taken last and
only subtracted. We use the IR-lag table, unshifted, for all three. From a table of 17157 that should raise the gain by 0.06% at the first column
and up to 0.28% at the last, 0.14% on average: some 14 of 16383 on clear film at
the last column. This takes the table without IR light to be level with the
shielded pixels [INF]. One scan is too noisy to show the effect or rule it out.

- **Tables.** `pakon_replay --light-cal` writes `flatfield.json` (or
  `flatfield-base8.json` / `flatfield-base4.json`) into the EEPROM archive;
  `--scan-code` writes it to the `flat` section of the raw's sidecar
  (`pakon-scan/src/calib.rs`, `flat_json`). Fields: `line_px`, `px0`,
  `black_px` (6, or 3 dual-tap at Base 4, as in `CalibrateLEDs`), per-channel
  `dark` and
  `bright` tables (R, G, B, IR), `dark_shift` (with an IR lane), `film`,
  `duties`, `scan_duties`, `base`, `row_samples`, `ir_lane`, `model` ("F-135"
  or "F-135+"). The decoder prefers the raw's own file, else
  an archive file that covers the scan width (`find_flat_field`).
  `PAKON_FLAT=0` turns it off.
- **Black pixels.** Only the first 6 pixels (3 dual-tap) are dark; the light
  starts at pixel 8–9 on 17157 and 2233. Older files recorded 20/15/10, which
  took part of the lit ramp for drift (about 9000–10000 counts instead of
  6–79 on 17157) and made the gain about 20% too high. `load_flat_field` caps
  the recorded number at 6 (3 at Base 4), so old scans and archives come out
  right without a new calibration. The search for the block's edge in reads
  without a line marker is a different number and stays at 20 (`EDGE_PX`).
- **Column mapping.** Scan column `j` is calibration pixel `Offset − 6 + j`
  (`px0`): the calibration window starts at pixel 6 (`reg4 = 6`), the scan
  window at the EEPROM Offset. Confirmed on hardware: the empty gate shows
  the calibration profile column for column.
- **Without it** the illumination falls to ~25% at scan column 0 on serial
  3054 (0.23 at column 0, 0.53 at 10, 0.78 at 40), the same on every roll,
  which shows as a bright band along one long edge. With it, clear film
  reads 0.92–1.03 across the line.
- **Dark tables with IR on** are taken with the IR LED lit at its calibrated
  current and duty (so the dark table captures the full cross-CCD IR lag,
  102–111 raw counts from the first columns to the last on F-135+ `17157`, and
  calibration aligns its reads on the IR block). With IR off the dark tables are
  true dark.
- **Slides.** A slide scan runs its LEDs brighter than the calibration (see
  the slide path), so `load_flat_field` scales each channel's gain by
  calibration duty / scan duty (`duties` / `scan_duties`) when `film` is
  `slide`. Other films keep the OEM behaviour: the scan duty is the
  calibrated duty × 10^D of the film-base density, and the gain is not
  compensated, which neutralises the film base optically (below).

### Dust in the gate during calibration [C]

The gain is `64000 / (bright − dark)` per column, so anything that shades
the bright line but is not there during the scan becomes a permanent
column error. On serial 3054, dust in the gate during the open-gate
calibration cast a **14–18% shadow** in a few columns of the bright line
that the scan itself did not have. Those columns got a correspondingly
higher gain, which drew a **coloured line through every frame** of the roll,
at the same position across the film. It is not a decode error: the Rust
and the Python decoders give identical results from the same raw.

Interpolating the bright line over the dusty columns (from the clean
columns on either side) before computing the gain was verified to remove
the line. The pipeline does not yet detect or repair this on its own; a
calibration with a clean gate gives clean tables.

The OEM watches for exactly this: when its settings enable it,
`FN_bCalibrateAfter` → `FUN_1000f5b0` scans the open-gate per-column table,
skips 20 columns at each edge, slides a window (setting `+0x1618` columns
from offset `+0x161c`) and raises `CLEANING_REQUIRED` when a window and its
neighbour differ by more than `(1000 + setting +0x1620) / 1000` on any of
R, G, B. The defaults are registry values, not in the install.

## Framing

### The OEM picture grid [C]

`frame_grid` (`framing.rs`) ports `TLB.dll` `FN_iFramePictures`
(`0x100079c0`) and its helpers (PSI 3, 3.1.0.28). The constant
`framing::METHOD` chooses how film is told from the gaps: `Method::Tlb`, as
the DLL (the default, steps 1–3 below), or `Method::Steady`, ours (below).
Both place the pictures with step 4. Geometry is fixed per resolution
(`FUN_10011a60`):

| Resolution | Block (lines) | Picture (lines) | Pitch (lines) | Width (px) |
|---|---|---|---|---|
| Base 16 | 8 | 3000 | 3206 | 2000 |
| Base 8 | 6 | 2250 | 2405 | 1500 |
| Base 4 | 4 | 1500 | 1603 | 1000 |

Every picture is 375 blocks and the pitch ~400 blocks at every base. A width
with no OEM entry takes the nearest resolution's geometry.

1. **Profile** (`FUN_100246d0`, `0x10025877`..`0x10025a9d`, then
   `FUN_10006870`): one value per block. Each line's mean above black (the 300
   the flat field leaves in is taken off) is summed over every line of the
   block, and each channel is cut to 8 bits: `sum / (lines × 256)`, rounded
   down. Then (R+G+B)/3, rounded down, and inverted (`255 − v`) for every film
   type except positive (type 2). The gap (clear base on a negative, black
   film on a slide) is low, the picture high.
2. **Threshold** (`FUN_10005d20`, mode 0): a 256-bin histogram of the
   profile. Walk up from bin 0 to the first peak (stop once a bin falls
   below 3/5 of a peak holding more than n/150 samples). `lo` = walk down
   while bin ≥ peak/20; `hi` = walk up (≤ 50 bins) while bin ≥ peak/10. If
   `(peak − lo) × 4 < hi − peak`, the threshold is the first bin above the
   peak below peak/2; else `hi + (hi − peak)/2`. Ones = profile > threshold.
   If this finds fewer than two runs, mode −1 takes over: the level that 2% of
   the blocks lie at or below.
3. **Sweep** (`FN_iFramePicturesSub`, `0x100072c0`; counts in `0x10006140`):
   from that threshold, +2 steps while some runs are longer than a picture
   (up to 250), then from the start again −2 steps while some are shorter
   (down to 25). Each direction stops when the number of runs with 95% <
   length < 115% of a picture drops; the threshold with the most is kept.
4. **Placement** (`FN_iFramingFindPictures`, `0x10006e70`; slot = start × 2 /
   pitch, a later picture replaces the one in its slot):
   - `LookForNicePictures` (`0x10006930`): a run of 95–115% of a picture gives
     a start at `run start + (run length − picture) / 3`; a run of 95–115% of
     picture + pitch (a lost gap) gives two pictures, at `run start + (len −
     pitch − picture) / 3` and `run start + pitch`. No start is before block 1.
   - `LookInBetweenEnds` (`0x100063d0`): between two found pictures, `n − 1`
     ones `span / n` blocks apart (rounded down), `n = span / pitch` (minus 1
     if the remainder is under pitch/4).
   - `LookAtEnd` (`0x10006ae0`) / `LookAtBeginning` (`0x10006ca0`): step one
     pitch outward while there is film; `FN_iFramingEstimatePlacement` slides
     a picture-long window over a `(pitch − picture)`-wide range and keeps the
     offset with the most ones (ties: nearest the centre). Film
     (`0x10006630`) means that the nearest run that way begins within 20 gaps;
     how much of the picture it fills does not matter. When less than a pitch
     is left, one more picture goes next to the last one, if it fits.
   - Nothing found: `FramingBlindlyPlacePictures`, a pitch grid from
     `(pitch − picture) / 2`.
5. **Crop**: rows `start … start + picture − 1`, columns `0 … width − 1`. The
   crop is anchored at the detected picture start and spans the full sensor
   width; it is never centred between gaps.

Framing runs on the whole ribbon, or on each strip on its own in strip mode
(`strips::frame_strips`). `TLB.dll` stores a strip from the film's first line to
its last ([PROTOCOL.md](PROTOCOL.md#end-of-film)); our ribbons have some of the
open gate at both ends, so `film` leaves out the blocks there whose every channel
is bare light: over 95% of the open gate, or 74% on a slide. (A slide's gain
takes back its 1.32 times brighter light, so the clipped open gate reads about
50000 there, and the clearest film 45600.) On a slide a last sliver of light
under a millimetre is left out too. A picture at either end of the film may run
over the edge by up to a gap's width. Nothing else is trimmed. One of the DLL's two
callers leaves out about an inch of film at each end; TLX did not on the roll
we compared, where it placed the leader picture `XA` in that inch.

Run on the same 6,585 profiles (three real scans at 65 brightness levels and
in three formats, and 6,000 made up), our port and `TLB.dll`'s own code
(`0x100072c0`, emulated) place the same pictures on all 492 real ones where
the DLL finds any, and on 5,429 of 5,431 made-up ones. Ours differs on
purpose in two ways: a picture that the strip's end cuts off is left out (the
DLL places it), and the DLL counts one block too many in a run that starts on
the strip's first block, which can move that picture by a block.

### `Method::Steady`: ours, not the DLL's

The DLL's whole 8-bit steps and single threshold are fragile when the clear
film lies next to a step: the threshold can land on the clear film's own
level, or miss a picture's thin edge, and a change of a fraction of a step in
the scan's level decides which. `Steady` keeps the DLL's block means and
placement and replaces steps 1–3:

- the block value is not rounded;
- film is what lies more than 1.75 steps above the gap level near it, which is
  the level that 2% of the blocks within 1.5 pitches either way lie at or
  below (every 25 blocks, linear between them);
- on negatives, open light (value under 8) is never film and, with 8 blocks on
  each side, is left out of the gap level.

A change in the level of the whole scan cannot move a picture. The 1.75 was
chosen on the three scans below, where 1.25 to 2.5 do about as well; all three
are of one roll. Slides, half frames and other rolls are only covered by
made-up strips.

Against TLX's own picture starts on serial 17157's test roll (Base 16 colour
negative, `1A..36A`; mean / worst distance in rows of 3000; the three scans of
[OEM_VERIFICATION.md](OEM_VERIFICATION.md)):

| | Scan 1 | Scan 2 | Scan 3 | Leader pictures found | Blank frames |
|---|---|---|---|---|---|
| Before (one line per block, earlier flat field) | 4.6 / 12 | 4.7 / 14 | 6.6 / 17 | 0 of 3 | none |
| `Tlb` (default) | 8.4 / 73 (`6A`) | 5.6 / 22 | 5.5 / 20 | 3 of 3 | none |
| `Steady` | 6.7 / 18 | 5.9 / 14 | 5.7 / 20 | 3 of 3 | none |

The earlier framing code depended on the earlier flat field: on today's ribbons it
is up to 65 rows off on Scan 3 and adds a blank frame there.

With the scan's level moved by up to ±2 steps (65 levels), `Tlb` puts some
picture more than 23 rows off at 33, 16 and 8 of them, and adds a blank frame
at 0, 8 and 4.

### Formats

The Format scales picture length and pitch (`framing::Format`):

| Format | Picture / pitch at Base 16 | Basis |
|---|---|---|
| full | 3000 / 3206 | OEM table |
| half | 1500 / 1603 | half of full (TLX has no half-frame preset); lands on all 10 confirmed frames of a half-frame B&W roll |
| pano (XPan) | 5530 / 5736 | ours; scaled to other bases by the same fractions |

### Measured [C]

- On five real rolls (full frame, half frame, slide) the whole-ribbon
  framing found every frame the operator confirmed, within ~10–30 rows. That was before the port was
  corrected against `TLB.dll` and has not been repeated.
- A 5-frame Base 16 colour-negative strip: 5 "nice" pictures, starts
  3176–3296 rows apart, every crop between the gaps.
- Measured frame pitch on real film runs 1.07–1.29% shorter than the OEM
  pitch at Base 16, 8 and 4 (F-135, IR on and off).

### In the app

Framing runs when the operator presses Auto-frame (`/api/autoframe`, in the
selected format; `pakon-roll` `autoframe`); a raw opens with its saved
boxes, or none. The prescan still frames the roll in its last auto-framed
format, for the scene balance. Crops at export are centred on each box
centre: rows `[r1 − fw, r1)` with `r1 = min(rows, max(0, centre − fw/2) +
fw)`, each box with its own format's length.

### Not modelled

- DX-checked framing: with DX enabled, `FUN_10006310` accepts a picture only
  when one DX frame mark falls in its first quarter and the next in its last
  quarter.
- Strip mode: the OEM's numbering of the pictures through the roll has not been
  compared with ours. Each cut strip is framed on its own, as there.

## Colour: the OEM F-135 path

### Order of operations in `TLB.dll` [C]

`FN_bLoadImageFromBuffer` (`0x10026c90`) on the linear 16-bit planar picture:

1. Digital ICE on R, G, B, IR when the picture has IR (see below).
2. Per-plane **density LUT** (`FUN_1000dfc0`).
3. **3×10 matrix in density space** (`FN_bReadMatrix_3x10`, `0x1000d880`):
   NegMatrix for colour negative and both B&W types, PosMatrix for
   positive, then `PIColorCorrectColRevPlanar` for positive only.
4. Scale / rotate.
5. Per-picture adjustments (`FN_bApplyColorAdjustments` →
   `PIColorAdjustPlanar`).
6. The 12-bit RPD / sRGB profiles and the Ansel scene balance (roll balance
   over up to 40 pictures).

`PIColorCorrectColNegPlanarScan/…Save` are resolved with `GetProcAddress`
and never called.

### Density LUT [C]

```
LUT[i] = floor(3500 · log10(16383 / i)),   i = 1 … 16383;   LUT[0] = 0x3FFF
```

16384 entries, 3500 codes per density decade. It is the tonal flip of the
negative. The table is u16, so the fraction is cut off: on the 17157 roll
saved by TLX, the cut table gives 99.99% of 702 million RPD samples exactly,
the uncut one 85.5% (0.14 codes too high on average). The OEM ships the same
curve, with its decimals, as `_ClientColNegLut.txt`. `c41_lut` in `colour.rs`
builds it in f64, cuts it, and stores the whole numbers as f32. The engine
builds an identical
second copy for positives (`FUN_1000dfc0(2)`, LUT `+0x44` vs `+0x40`), so the
two differ only if client override files are present.

Input: `x = clamp((raw16 − 300) / 4, 1, 16383)`, truncated to the table
index.

### NegMatrix and PosMatrix [C]

Per unit, from the EEPROM (NegMatrix at section A `0x026`, PosMatrix at
`0x09e`; [EEPROM.md](EEPROM.md)). On densities R, G, B:

```
out = m0·R + m1·G + m2·B + m3·R² + m4·G² + m5·B² + m6·RG + m7·BR + m8·GB + m9
```

`+0.5`, clamped to 0…4095: **12-bit RPD**. The cross-term order is RG, BR,
GB.

- Serial 3054's NegMatrix is near-diagonal ≈ 0.28 (≈ 1000/3500, so ~1000 RPD
  codes per density decade) with offsets 167 / 452 / 671.
- The PosMatrix is 0.25·I on every unit seen (three units):
  875 codes per decade, no inversion. `pos_matrix_default` uses it when no
  EEPROM archive is available.
- Client files `ClientColNegLut.txt` + `ClientColNegMat_3x10.txt` override
  the LUT and NegMatrix only if both exist. The shipped
  `_ClientColNegLut.txt` / `_ClientColNegMat.txt` (leading underscore) are
  never loaded.

### Film base is neutralised optically

The NegMatrix constants are positive, so no film base is subtracted in the
matrix [C]. Instead the light calibration caps the calibration duty at
`1 / 10^D` and runs the scan at `open-gate duty × 10^D` of a nominal
film-base density (`FUN_10020230`) [C], which largely cancels the base
before the data reaches the LUT [INF].

| Film | R | G | B | IR | Source |
|---|---|---|---|---|---|
| Colour negative | 0.144 | 0.40 | 0.715 | 0 | `TLB.dll` |
| B&W C-41 | 0.10 | 0.25 | 0.25 | 0.08 | `TLB.dll` |
| Other (silver B&W; positive in the OEM) | 0 | 0.03 | 0 | 0.08 | `TLB.dll` |
| Slide (ours) | 0.12 | 0.12 | 0.12 | 0.08 | ours, see the slide path |

These live in `pakon-proto/src/lightcal.rs` (`DENSITY_*`).

### `rpd.pf` and the sRGB table [C]

`rpd.pf` ("RPD Rendering Profile", a Kodak KCMS ICC profile cascading
`RPD_dls_3` and `yellow5`) is an **input** profile, scanner class, RGB → Lab,
whose RGB is the 12-bit RPD the NegMatrix produces. It renders equal R, G, B
RPD as neutral. Feeding it an sRGB-encoded positive (as the old decoder did)
skews and oversaturates the colour.

`render_oem` (`colour.rs`) does, per pixel:

```
raw16 → x = clamp((raw16 − 300)/4, 1, 16383) → LUT → NegMatrix (all ten terms) → RPD 0…4095
      → [balance: RPD·gain + offset] → [contrast] → [colour offsets] → [unsharp mask]
      → [B&W: mean of R, G, B] → Kodak CMM (`cmm.rs`) → sRGB
```

each step clamped to 0…4095, except contrast is only clamped before colour and
brightness offsets when all offsets are zero (matching `PIColorAdjustPlanar`);
no auto-levels follow.

PSI 3 itself makes the sRGB in `PIColorAdjustPlanar` (`0x10013bc0`): `rpd.pf` → `unity.pf` (saturation,
or a `sat*.pf` profile) → `unity.pf` (B&W tone, or a tone profile) → `srgb.pf`, through `kodakcms.dll`
(the same CMM binary as PSI 2.4), to 8 bits. Internally `kodakcms.dll` collapses those four profiles into
one 31³ extended-range linear grid (one node every 100 RPD codes, 0…3000) followed by a 4096-entry sRGB
output curve, so out-of-gamut blues and cyans pass smoothly through the 0-clip edge before the curve is
applied. `pakon-image::cmm::psi3()` embeds that exact 31³ grid (`assets/psi3_cmm31.u16`, 178 KB) and
output curve (`assets/psi3_cmm31_curve.u16`, 8 KB):

- **8-bit output (`eval_u8`)** repeats `kodakcms.dll`'s 8-bit integer evaluator (`SpEvaluate` type 1)
  and `PIColorAdjustPlanar`'s truncating integer contrast/offset arithmetic (`rpd_user_i32`). On neutral
  renders and on brightness, contrast, and colour-offset sliders (sharpness 0), it matches the real DLL
  bit for bit (0 differences on all 208 captured sRGB pictures in `tests/psi3_real.rs` and on the slider captures), with one intentional exception: when contrast is non-zero and one or two
  channels have net offset 0 (brightness included), Kodak's clipping loop (`0x10014910..0x10014937`) stops
  at the first in-range entry and leaves values over 4095 unclipped on those channels; we always clip
  cleanly to `0..=4095` rather than copying that bug (no real-picture colour reaches it).
- **16-bit output (`eval_f32`)** evaluates the same 31³ grid and 4096-entry curve in floating point with
  float contrast/offset arithmetic so 16-bit TIFFs have no 8-bit banding. Like Kodak's 16-bit evaluator
  (`SpEvaluate` type 5), it sits ~0.26 u8 levels brighter than `eval_u8` in shadows (at most ~2.5 levels on a neutral render and ~4 with
  brightness or contrast moved).
  B&W, auto-black-point, and preview strips derive their 8-bit output via `v >> 8` from the 16-bit image,
  and `PAKON_PSI3_EBP=1` rounds via `(v + 128) / 257` (none of those are bit-exact to `eval_u8`).
- **Saturation and B&W tone** add our own float Lab correction (`adjusted_table - base_table`, see below)
  on top of the Kodak CMM output, so moving off 0 stays on Kodak's CMM without jumping to LittleCMS.
- The older 52³ LittleCMS table (`assets/rpd.srgb52.u8`, perceptual intent, built-in sRGB) is kept for
  `render_oem`, the no-EEPROM fallback (`rpd_jpeg`), live strip previews, and as the base for
  `adjusted_table`'s correction delta.

### Film types [C]

| App film | TLB.dll type | Scan | Decode |
|---|---|---|---|
| `c41` colour negative | 1 | IR on, colour-negative densities | LUT → NegMatrix → `rpd.pf` |
| `bw` silver B&W | 4 | IR off, "other" densities | as `c41`, then grey |
| `bwc41` chromogenic B&W | 8 | IR on, B&W C-41 densities | as `bw` |
| `slide` (E-6) | 2 | IR on (dust removal), slide densities | LUT → PosMatrix → `ColRevLut1.pf` → `romm.pf` |

`FUN_1000d880` treats types 1, 4 and 8 alike; type 2 is the positive path.

**B&W** (`bw`, `bwc41`): `render_oem(…, grey = true)` averages the three RPD
channels before the table, renders the neutral through `rpd.pf`, and keeps
the Rec. 709 luma (`0.2126 R + 0.7152 G + 0.0722 B`, `to_grey`) as a
one-channel image. A B&W tone (below) keeps the colour result. Where the OEM
converts to grey is not traced.

### Slide path [C]

`TLB.dll` film type 2: the same density LUT, then the PosMatrix (engine
object `+0xC8`), then `PakonIMAu!PIColorCorrectColRevPlanar(planes, w, h, 0,
0)`, which applies `ColRevLut1.pf` in place: a Kodak device link "Pakon CMY
to ROMM12" (ICC `mft2`/lut16, A2B0, 3→3, 511-entry input curves, 31³ grid,
identity output curves), giving 12-bit ROMM RGB. `romm.pf` (TLB.dll's
`CRInputProfile`) is then the input profile instead of `rpd.pf`. `PIBegin`
also loads `ColRevLutS6.lut` (4096 × 12-bit) into a global that nothing in
`PakonIMAu.dll` reads. Calibration itself refuses film type 2
(`FindCorrections`, error `0x1b`/`0xf`), so the OEM calibrates under another
type and applies the positive densities at scan.

`render_slide` (`slide.rs`) evaluates the lut16 straight from the tag
(input curves, trilinear grid, output curves; `slide::Link`), then
`romm.pf` → sRGB through an embedded 52³ table (`assets/romm.srgb52.u8`),
the same way as `rpd.pf`. A neutral density ramp stays neutral: D 0 →
white, D 1 → sRGB 102, D 3 → 9.

Four departures from the OEM, all for the shadows. Slides are the scanner's
weak point: the noise floor on serial 3054 is ~20–27 counts, so the usable
range is about D 3.3, while slides reach D 3.5–4.

- **Exact density.** `colour::rpd(…, exact = true)` computes `3500 ·
  log10(16383 / x)` in floating point (x clamped to 0.25…16383) instead of
  the 14-bit table; at D 3 one 14-bit step is ~0.026 D, which bands lifted
  shadows. Negatives keep the table.
- **More light at scan.** Slides get a film-base density of 0.12 on R, G, B
  (the OEM uses the "other" row), so the calibration duty is capped at
  1/1.32 of the period, the current search goes one step higher, and the
  scan runs ~1.32× the open-gate light (~1/3 stop more shadow range). Slide
  film never transmits more than about D 0.15, so nothing on the film clips.
  The decoder scales the flat gain by calibration duty / scan duty, so the
  film comes out at its true transmission. Measured on a rescan of the same
  strip: decoded median densities 1.28 / 1.45 / 1.68 vs 1.28 / 1.42 / 1.67
  before, the noise floor in the black gaps 13 / 22 / 23% lower (R / G / B,
  24.6 / 18.7 / 17.5 → 21.3 / 14.5 / 13.5 counts), raw clipping only on the
  first and last ~300 rows of leader and tail.
- **Stray light.** The black film between frames should read about D 3.5
  (~20 counts) but reads D 2.6–3 (R 172, G 86, B 71 counts above black on
  the first slide roll), lifted by scattered light, red-heavy. Per roll,
  `find_slide_gaps` finds the gap rows (rows whose 95th-percentile
  luminance, central ¾ of the width, stays under 3× the 1st percentile of
  all rows, in runs of 80+ rows); `measure_slide_flare` takes each channel's
  median there, caps it at D 2 (640 counts), and subtracts `SLIDE_FLARE`
  (0.5) × (that − the D 3.5 level, `64000 · 10^−3.5` ≈ 20 counts) from the
  raw before the density step. 0.5–0.75 looked right on that roll (deeper,
  neutral shadows, detail kept); 1.0 crushed the shade.
- **No scene balance.** The OEM runs the Ansel balance for positives too, in
  another mode (4, "CP-Balance"); it is not modelled.

Framing uses the uninverted profile for slides, so the black gaps are the
low level, as `TLB.dll` does for type 2.

### The shared ColNeg files

`_ClientColNegMat.txt` is a 3×3 + offset dye-crosstalk / orange-mask matrix
(diagonal 1.119 / 1.101 / 1.083, small off-diagonal terms, offsets −82.6 /
−586.9 / −707.8). It belongs to the F-235 engine (`TLA.dll`); `TLB.dll`
never calls that path. In our scale its offsets over-subtract G and B (a red
cast), so even the fallback leaves it off.

## Balance

### Ansel scene balance (SBA) [C]

The export runs a Rust port of the OEM's Ansel balance
(`pakon-image/src/ansel/`) and adds each frame's shift to its RPD before
`rpd.pf`. It was written from the decompiled plain-C core of
`oem/PakonIMAu.dll`, integer for integer, with the DLL's quirks: the OEM's
`.dpi`, pcode and hue tables are its parameters.

`pakon-oem` still runs the original core under Unicorn (32-bit x86), as the
reference: `pakon-oem/tests/native.rs` puts the same made-up pictures through
both and wants equal numbers, at Windows' x87 precision (53 bits) and at the
emulator's default (64). It covers every analysis below (SBA, FOS, SCP, flesh,
CNA, DRA, ContrastAdjust) and PSI 2.4's KCDFS. `PAKON_NATIVE_IMAGES=DIR` adds
your own analysis pictures (`.npy`, rows x columns x 3, 12-bit RPD). The app
itself does not load `PakonIMAu.dll`.

| Step | Function | Inputs |
|---|---|---|
| decode the SBA tables | `SbaDecodePcode` `0x102884b0` | `oem/ansel/sba/Pcode/pcode-dls_1.7` |
| hue weighting table | `Makesfs` `0x102ac820` | `Sfs/sfsTable35`; out = object `+0x2c` |
| per frame: fogged columns left out | `FUN_10218110`, `FUN_102136c0` | `fpo`, `fog`, `splicePct` |
| per frame: 24×36 sample grid | `createAlgData` `0x1028ceb0` | planar 16-bit RPD, `minDmin` aim |
| per frame: pass 1 | `Sba()` `0x1028b8d0`, mode 1 | DPI block (`FUN_10214e30`), command switches |
| roll: FOS | `SbaCalcFosResults` `0x1028f570` | first `maxFramesToFos` frames, the same DPI block (`fpo`, `orderFpo*`) |
| per frame: pass 2 | `Sba()` mode 2, then `Preference()` `0x1028c780` | frame Dmin lowered to the roll's `fosDmin` |

The result is the shift at object `+0x3a38` (`getShifts`): R, G, B in RPD
codes. The shift both balances colour and sets each frame's density.

**Fogged columns** (PSI 3 only). Before pass 1 the wrapper `FUN_10218110` drops
fogged columns from the analysis picture. A column of the analysis picture
counts as fogged when red is over `fpo + fog + 100` (1979 RPD in
every shipped `.dpi`) in at least `trunc(0.9 rows + 0.5)` of its rows. If any
are, at most `splicePct` (55 %) of the columns, and at least 36 others remain,
the balance drops *as many columns as there are fogged ones* from one end: the
right end when the first fogged column lies past the middle, else the left. It
does not check that they lie there. This holds for every pass 1 (before and
after the SCP LUTs) and for a frame balanced alone; flesh, CNA and the rest see
the whole picture. PSI 2.4's wrapper (`FUN_10001940`) has no such step.

The code is in the C++ wrapper, not in the plain-C core. On the 192 × 128
landscape test captures a fogged film end sits in columns: on one 36-frame roll,
a frame with 80 of its 192 columns fogged moves by +232, +215, +186 RPD codes,
one with 38 by -13, -7, -13, and the other frames by up to about 34, since the
SCP LUTs change with them. In the app's 250 × 375 portrait `lores_image`,
however, the film runs along the 375 rows, so a fogged film end crosses rows
rather than columns and finds 0 of 250 fogged columns (matching TLX's own
portrait buffer). `pakon-oem` runs Kodak's own instructions for it
(`0x10218335`-`0x10218790`), and `fogged_ends_match_the_dll` compares the two.

**FOS** (film-order analysis): the roll's film base is each channel's lowest
frame Dmin, and the near-neutral samples of all frames give the film's grey
axis (a closed-form 3×3 eigen solve in the opponent axes N = (R+G+B)/√3,
GM = (2G−R−B)/√6, ILL = (B−R)/√2). Those samples are the ones near the roll's
middle colour: the mean GM and ILL of the frames within 250 codes of the film
base's colour, blended with the film base's. When 3 frames or fewer lie that
near, `orderFpoUseExpandedSatLimit` (1 in every shipped `.dpi`) takes the mean
over all frames instead, each weighted by its distance: `orderFpoMaxWeight`
(100) up to `orderFpoLowSatLimit` (250), falling to `orderFpoMinWeight` (0) at
`orderFpoHighSatLimit` (900). With the option off, or a total weight of 300 or
less, the film base's colour stands alone. PSI 2.4 has the same code with the
option off (its block holds 0 there).

`SbaCalcFosResults` takes these from its third argument, the block `Sba()`
gets: its only caller (`FUN_1023ff80`, at `0x1024087c`) passes the FOS object's
`+0x40`, where the constructor put the first 0x26 bytes of what `FUN_10214e30`
fills in. The host used to pass `fpo` alone (releases up to 1.4.1), so the
option did nothing. It matters on short rolls, and on longer ones whose frames
nearly all have a strong cast.

With fewer than `mff` (4) frames each frame is balanced alone (`Sba()` mode 0,
then `Preference`), as the OEM does. The OEM's FOS (`FUN_1023ff80`) loads the scan history only when
`useHistory` is set; every shipped `.dpi` has it at 0. With `mff` frames or
more it runs `SbaCalcFosResults` and then updates the history
(`FUN_1023fd20`), which nothing reads back.
`dataPathItems/fos/fos-history-srcType-1.dpi` exists but is unused.

**What the OEM feeds Ansel** (`FN_bKcdfsCorrections`, `0x10034a60`, once per
strip): `PIAnselStartNewRoll(strip, mode)`, `PIAnselAddScene` per picture
(≤ 40), `PIAnselEndRoll`, `PIAnselAnalyzeRoll`. Each strip is its own Ansel
roll. The AddScene struct (`PakonIMAu` `FUN_10002290`) carries sourceType 1
(35 mm negative) and metric 1 (PD12) for modes 1–3, 3 (35 mm chrome) for
mode 4, 5 (camera) for mode 0; for negatives also `dmin` (the strip's film
base in RPD), `productCode` and `genCode` (the strip's DX code, 0 when none was read;
the DLL leaves a −1 out of the scene, and without them runs no FOS).
`PakonIMAu` `FUN_10001e70` maps the mode to a processing path: 0
"DC-Premium", 1/2 "CN-Enhanced", 3 "CN-Lockbeam", 4 "CP-Balance".

Ours, input by input:

- **Parameters from the DX code.** `sba.map` selects the `.dpi` on
  sourceType + productCode + genCode: 78/13 and 79/15 (chromogenic B&W),
  96/any and 43/any have their own (in `oem/ansel/sba/SbaDPI/`), everything
  else `sba-CN-default.dpi`. `sba::dpi_for` reads the map the same way (first
  matching row, `any` matches anything, no DX code matches only `any`),
  with the DX code from the `dx` section of the raw's sidecar. The command switches are the
  constructor's no-metadata defaults.
- **Scene `dmin`.** The OEM wrapper (`FUN_10218110`) sets the frame's film
  base to the lower of the scene `dmin` and the frame's own minimum per
  channel; a scene value at or below the `.dpi`'s `mindmin` counts as none.
  The OEM measures it with `FN_bFindTmax` (`0x10005ae0`, colour negative and
  B&W only), once per strip after framing (`0x1002abc4`), on the strip's
  lo-res picture (250 columns): from half an inch into the strip (it works
  out one inch, `25400 · columns / 23700`, and leaves out half of it at each
  end), over six frame pitches (3206 lines each at Base 16) or up to half an
  inch before the strip's end, pictures and gaps included, central ¾ of the
  width. Per channel a 16384-bin histogram;
  Tmax = the level the brightest 0.1% of samples exceed, 0 when that is the
  top of the scale (which never happens: the 8 × 8 weights add up to 65496 of
  65536, so a clipped area reads 16373, not 16383, and a clipped channel
  keeps that level); then through the LUT and NegMatrix. A strip shorter than
  a pitch, an inch and 16 lo-res rows is not measured. `strip_film_base` does
  the same. Ours, not the OEM's: the strip starts at the first row that is
  not bare light and rows within 1 mm of bare light are left out. TLX's strip
  buffer starts at the first line below its film threshold
  ([PROTOCOL.md](PROTOCOL.md#end-of-film)), so the start is about the same,
  though the thresholds differ and the 1 mm is ours alone. One value serves the
  whole roll, from the first strip long enough; unflat-fielded raws (e.g.
  replayed OEM scans, open gate ~48900) and slide scans processed as negative
  (open gate ~49700) skip it, because their gate sits below the 95% bare-light
  limit. For half frames and panoramas
  the pitch is that format's [INF]. The clear leader
  (`picture::film_base`) reads about 25–60 RPD lower, and a roll with a short
  leader—or with pictures framed on the leader, as on 17157's test roll—has
  none; engines that ask for the leader's base get it only when at least 2 mm
  of clear film remain before the first framed picture (otherwise FDIA falls
  back to the frames' own 99.9th percentile, [FDIA.md](FDIA.md)).
- **Analysis image** (`lores_image`): the OEM's lo-res picture, portrait,
  250 columns by 375 rows for a full frame. Each pixel is the weighted sum of a
  block of 8 × 8 pixels (6 × 6 at Base 8, 4 × 4 at Base 4) in raw space, cut to
  a whole number, then 12-bit RPD. The weights are `TLB.dll`'s (`0x10066160`,
  `0x10066260`, `0x10066120`; PSI 2.4's has the same ones), where a middle pixel
  of 8 × 8 counts 7 times a corner one. It is the strip turned half round,
  because `TLB.dll` always uses `AnselOrientation` 270 (default at `0x10010c38`,
  forced at `0x10010e34`); it is the same buffer KCDFS gets. `TLB.dll` makes it
  line by line during the scan (`0x100246d0`), so before ICE. Its blocks count
  on through the open gate before the film (`0x1002f8ab`, `0x100303bc`,
  `0x100258dc`), so all of a TLX strip shares one start that differs from scan to
  scan; ours starts at each frame. The balance depends on the
  direction, so a strip fed the other way round gets a somewhat different
  balance. In a picture under 144 rows (a cut-off frame, a wide camera photo)
  the DLL's lowest samples can lie past the picture's end; ours are made lower
  until they fit. Camera photos with other block sizes are averaged evenly. `analysis_image` (192 × 128 landscape) is what the retired Python
  pipeline used; only its reference tests still call it.
- **The roll.** The export balances the confirmed frames against the
  prescan's frames (the whole roll), as the OEM balances against the roll,
  not against the pictures picked. The preview strip gets the roll's mean
  shift.

**SCP stage** (on, as in the OEM; `PAKON_OEM_SCP=0` turns it off; not yet
checked against OEM output). The OEM's one SCP file,
`SCPLut-scanner-prod-gen-default-default-default.dpi` (`oem/ansel/SCPLut/`),
holds parameters, not a table: zero pivot, visual weighting, Dmin modified,
`proportionalCorrection` 0.7, `slopeDeltaThreshold` 0.30
(`AnsSCPLutDPI::readAscii`, `FUN_101d03b0`). After the roll's FOS,
`AnsSCPLutCapabilityImpl` (`FUN_100fd190` → `FUN_102127d0`) calls
`SbaBuildSCPLuts` (`0x10287eb0`) with the FOS output's shorts 9–12 then 6–8
and the block {offsetOption, visualWeighting, proportionalCorrection,
slopeDeltaThreshold}: three 4096-entry LUTs, per channel a gain about 0
correcting the roll's grey axis (its slope across channels), clipped to
0…4095. The film base the FOS found (not the scene `dmin` given) goes through them (`modifyDmin`), and the balance runs again on the
LUT-mapped images (the OEM's "afterSCPLutSba" / "afterSCPLutFos"); the render
applies the LUTs to the RPD before each frame's shift. It is the same Ansel C
as PSI 2.4's `SbaBuildSCPLuts` (`0x1022b250`): on the same inputs the two
build identical LUTs (`pakon-oem`'s `kcdfs::tests::psi3_scp_builder_matches_psi24`). When
FOS finds too few near-neutral samples it reports no grey axis (shorts 9 and
11 are 0) and the LUTs stay near the identity; a roll too short for FOS has
no SCP stage.

The frame's shift is then put together from both rounds (`FUN_10100260`) [C],
as `ntdChoice` and `ctdChoice` say: the density (N) is the first round's
shift taken through the LUTs (`ANS_LUT_FIRST_PASS`), the colour (GM, ILL) the
second round's (`ANS_SECOND_PASS`), in whole codes about 1550. So the second
round corrects only colour. A roll too short for FOS goes the same way with
LUTs that change nothing, which moves a shift by a code or so. It moves whole rolls: frames of one roll by −13 to −43 codes, of
another by −18 to +11. The test host runs Kodak's own
instructions for it (`0x10100492`-`0x101010ac`). On one 24-frame roll (serial 138), before
this step was added, the LUTs' gains were R 1.15, G 0.91, B 0.96, and frames came out a little darker
and less green (mean −2.5 / −10.8 / −8.4 levels in 8-bit).

Checked against the real `PakonIMAu.dll`, run through its own Ansel workflow under Wine on two rolls of 36
frames and variants of them (`pakon-image/tests/psi3_real.rs`; 26 rolls, 588 pictures, Standard and Premium): every
step is exact, from the SCP LUTs, shifts and flesh to CNA's own input picture, the AutoTone curves and
the finished 12-bit picture, pixel for pixel. The order it proves:

1. NRA, on the picture in whole numbers;
2. the SCP LUTs, then the frame's shift (SBA + flesh), clamped to 0..4095;
3. FUGC, a curve per channel;
4. the lens falloff, when the exposure level allows it;
5. Premium only: the AutoTone LUT, through PFD or AST.

Not modelled: each strip as its own Ansel roll, and the positive mode. By eye (serial 3054): a roll whose film base was
off-nominal (red ~0.15 D low), which the roll balance below left strongly
blue, comes out neutral with natural skin and whites; a warm roll keeps its
colour and gains per-frame exposure.

`PAKON_OEM_SBA=0` turns the SBA off, `PAKON_SBA_DMIN=0` leaves the scene
`dmin` out. If its data is missing, or the balance fails, the
roll balance is used.

### Roll balance (fallback) [C]

`balance::roll_balance`: a roll-level two-point balance in RPD, measured once
per roll on the prescan's downsampled ribbon and applied to every frame as
`RPD · gain + offset`:

```
base    = RPD of the film base (Dmin, below)
med[c]  = median RPD of picture pixels (darkest 20% by luminance and any channel ≥ 4000 left out; ≥ 100 pixels)
target  = med[c] + s · (mean(med) − med[c]),   s = OEM_BALANCE = 0.5
gain[c] = (target − base[c]) / max(med[c] − base[c], 100)
offset  = base[c] · (1 − gain[c])
```

The film base stays put and the roll's picture median moves half way to
neutral, a per-channel affine like Ansel's SCP stage. Without any balance
the output leans blue (the NegMatrix offsets put blue ~500 RPD above red). A
per-frame neutral balance turns a blue sky white, a plain per-channel offset
leaves blue shadows, and making the film base neutral as well pushed one
roll blue and another cream, so `rpd.pf` appears to expect an unbalanced
base [INF]. Chosen by eye on two rolls (serial 3054).

**Dmin** (`balance::dmin`, `measure_dmin`): per channel, the median over 12
row bands of 1500 rows of each band's 99.5th percentile of the samples below
63000 (a whole-roll percentile is dominated by blown highlights), at least 1.

### The OEM Ansel cascade (context)

`PakonIMAu.dll` is built on Kodak's Ansel library (classes
`CiColorCorrectionAnsel`, `AnsLut`, `AnsImaBuilder`). It is data-driven: ~48
stages of ASCII LUT and parameter files (333 files in the install, under
`anselinstalldir/dataPathItems/<stage>/` and `Config/ColorCorrection/`):

| # | Stage | Role |
|---|---|---|
| 1 | `filmLut/` | film density → scene; ships as identity |
| 2 | `SCPLut/` | Scan Color Processing: per-channel LUTs built from the roll's FOS grey axis (`SbaBuildSCPLuts`, `0x10287eb0`; above), a balance step, not the inversion |
| 3 | `dsba/`, `sba/` | Digital Scene Balance: per-scene colour and density balance |
| 4 | `flesh/` | flesh-tone correction |
| 5 | `toneHelper/`, `contrast/`, `lighting/` | tone rendering per path (`CN-Enhanced`, `CN-Premium`, `DC-Premium`, `CP-Balance`) |
| 6 | `fugc/`, `deRender/`, `reRender/` | gamut, RIMM/ROMM colour-space management |
| 7 | `Config/ColorCorrection/*.pf` | output colour space and effects |

The OEM save options (the TLX `SAV_*` flags in `Interop.TLXLib.dll`, the "Other Options" boxes of
`TLXClientDemo.exe`'s Save Settings) as `TLB.dll`'s save (`FUN_10026c90`) applies them [C]. PSI itself
shows fewer: Use Dust and Scratch Removal/Digital Ice and Use Premium Color Path in its scan settings (each
lockable per job: `JobScratchRemoval`, `JobPremiumColorPath`, `...Optional`), Apply Scene Balance, and the
Color Adjust sliders; which `SAV_*` flags it sends was not traced.

| Box | Flag | What it runs | Ours |
|---|---|---|---|
| Use Scratch Removal (if available) | `0x80` | Digital ICE | Digital ICE |
| Use Color Correction (12 bit RPD) | `0x10` | the picture's density LUT (`FUN_10022a60`), then the 3×10 NegMatrix to 12-bit RPD (`FUN_1000d880`; slide film also `PIColorCorrectColRevPlanar`) | `rpd_base` |
| Use Color Scene Balance Algorithm (8 bit sRGB) | `0x20` | `PIAnselColorSceneBalancePlanar` on the RPD picture, into a new picture: the Ansel cascade | NRA, SCP, SBA, flesh, FUGC, falloff, and in Premium CNA, DRA, ContrastAdjust, PFD / AST |
| Use Color Adjustments | `0x40` | `PIColorAdjustPlanar` (`FN_bApplyColorAdjustments`, below) | the Adjust sliders |
| Use low resolution buffer | `0x08` | saves from the preview-sized buffer | none (exports are full size) |

Without `0x20` the RPD picture only goes through `PIScaleAndRotatePlanar` (`FUN_10023560`). Standard
or Premium is not a save option: it is the scan flag `SCAN_UsePremiumColorPath` (`0x100000`). The RPD-to-sRGB
step (`rpd.pf`) is `PIColorAdjustPlanar`, whose output is 8-bit. Not traced: what a save without `0x40` does for it, and
why the scene-balance box is labelled 8-bit sRGB.

## Per-picture adjustments [C]

`TLB.dll` `FN_bApplyColorAdjustments` (`0x10024010`) builds the argument
block for `PakonIMAu` `PIColorAdjustPlanar` (`0x10013bc0`). Six controls are
each the sum of an automatic and a user value (picture `+0x08…+0x1c` plus
`+0x20…+0x34`): red, green, blue, brightness, contrast, sharpness; then the
B&W effect (`+0x4c`), saturation (`+0x50`), the film mode and a per-picture
option. On 12-bit RPD:

| Control | Arithmetic | One TLX click |
|---|---|---|
| Contrast | table `(i − 1550) · (1000 + contrast/2) / 1000 + 1550`, clipped | 25 = 1.25% of slope |
| Red / green / blue + brightness | `(channel + brightness) · 4096 / 4000` added to that channel | 25 = 25.6 RPD (~0.025 D) |
| Sharpness | `ImaUnsharpMaskOperation`: `x + amount · (x − blur)`, separable 3×3 `[¼, ½, ¼]` blur, `amount = sharpness × 0.01`, after the tables | ~67 (3 clicks = 200) |
| Saturation (−5…5) | picks `satminus15.pf` … `satplus15.pf` (step × 3) | |
| B&W effect (1 warm, 2 cold, 3 sepia) | `warm_bw_ld0_1_4-5.pf`, `cold_bw.pf`, `sepia_ld0_9_22.pf` | |

The saturation and effect profiles are abstract Lab → Lab profiles chained
between the input profile and the output. `Defaults.ini` (sections by DX
product number, `BnW`, `POSITIVE`, `IMPORTED`; read by `FUN_10026210`) gives
each film's starting values, but the shipped file lists every product with
no values, so OEM output carries no per-film offsets; its comment gives the
click units above.

Ours (`colour.rs` `Adjust`, `adjust.rs`): the same arithmetic in the order
scene-balance shift → contrast → offsets → unsharp mask (using integer
truncation `rpd_user_i32` for PSI 3's 8-bit CMM output, matching
`PIColorAdjustPlanar` bit for bit apart from the DLL's unclipped-overflow
bug on contrast + zero net offset on 1–2 channels, and floats for 16-bit
output). The
automatic halves are taken as 0 (where `TLB.dll` fills them is not traced).
Values are clamped to ±1000 (saturation ±5). Saturation and tone are
applied as a correction (`adjusted_table` minus the unadjusted table): our
own float evaluation of the input profile → Lab → the profile chain → sRGB
(D50, Bradford), minus the same without the chain, added onto Kodak's CMM
output on PSI 3 (and onto the LittleCMS table on `render_oem`). An
unadjusted render is therefore untouched; our evaluation and Kodak's differ
on single out-of-gamut colours, though mean error on picture colours is
under a level. Slides get the same
arithmetic on their 12-bit ROMM values, after the `ColRevLut1` link and
before `romm.pf` (`render_slide_adjusted`), where the OEM runs
`PIColorAdjustPlanar` for film type 2.

**On the Adjust page.** Each control moves in TLX clicks: 25 for the colour
pairs (C·R, M·G, Y·B are the red, green and blue offsets), density
(TLX brightness with the sign turned, + = darker as on a minilab) and
contrast, one step of saturation. Sharpening is one menu for the whole
roll above the frames (`pakon-roll` `SHARPEN_LEVELS`): off / low / medium /
high = 0 / 67 / 133 / 200, i.e. 1 / 2 / 3 TLX clicks (amount 0.67 / 1.33 /
2.0), added to every frame's adjustments at export. At Base 16 the 3×3
mask mostly lifts the grain; high is strong.
The previews (`pakon-roll` `Previewer`) render each frame from its crop
shrunk by block averaging, to 1000 px kept in memory, or to the size the
page asks for (shrunk from the ribbon, up to the full crop), with the same scene balance
and adjustments as the export but no dust removal. The 3×3 sharpening
mask reaches f times further across a picture shrunk f times, so a preview
divides the amount by f: close to the full frame, not the same.

### EBP on PSI 3 (experiment)

`PAKON_PSI3_EBP=1` runs PSI 2.4's EBP port (`ebp::apply_to_srgb16`: decisions from the 8-bit rounding, the
float chain on the 16-bit levels) on PSI 3's finished colour render; B&W is left out, as in PSI 2.4. It is
not what PSI 3 does [C]: PSI 3's `PakonIMAu.dll` has the same `ImaEBP*Op` templates (8- and 16-bit) and the
same Gamma estimator (`FUN_102ee850`: the `<< 7` blur, two outer bins dropped, the 63.75-bin span, thresholds
`ceil(x * 2.56)`, written for a 255 or 4095 top), but only the digital-camera path drives them:
`AnsDcEnhancedPath::initialize` (`FUN_1007e560`) declares `AnsGainOffset`, `AnsNeutralGammaAdjust`,
`AnsNoiseFiltering` and `AnsBlackPrinting` (12-bit settings in `gainOffset/`, `neutralGammaAdjust/`,
`noiseFiltering/`, `blackPrinting/`: white clip 0.02 %, black 0 %, Gamma mean limits 30.07 / 50 %, Black Print
luma 0.3 / chroma 0.1, max 400 / 160). `AnsCnEnhancedPath::initialize` (`FUN_10066b00`), the path PSI 3 uses
for colour negative (modes 1 and 2), declares none of them; it has `AnsCna`, `AnsCitras`, `AnsToneHelper`,
`AnsContrastAdjust`, `AnsDra`, `AnsDtt`, `AnsFugc`, `AnsFlesh` and others instead.

With the switch, the sliders act before EBP (contrast in RPD is partly absorbed by Gain & Offset), the preview
strip has no EBP, and the Adjust previews take decisions from the shrunk picture (Gamma capped at 2.0). On a
35-frame flash roll (serial 138), the 5-95 % luma spread went from 139 to 182 (PSI 2.4: 190) and the mean luma
from 131 to 98 (PSI 2.4: 99), with PSI 3's colour.

**CN-Enhanced tone (not modelled) [INF].** Pakon's `ColorSceneBalancePlanar` (`FUN_10002c40`) does not take
shifts alone: it asks Ansel for the scene's whole transform (`AnsScene::getTransform`, then
`AnsImaBuilder::getImaTransformGroup`, `FUN_100346a0`) and runs it on the RPD picture before `rpd.pf`. The builder
turns each operand of the parameter pack into an Ima stage, by operand type: 0x322 matrix, 0x324 kernel, 0x326 LUT
(`handleLutForTransformGroup`), 0x328 falloff, 0x32a AST, 0x32b Citras, 0x32c adaptive sharpening, 0x32d NRA,
0x32e PNR, 0x32f profile, 0x330 ASEA, 0x333 / 0x334 de- / re-render, 0x336 BBAS, 0x338-0x33c blemish, date, dust,
red-eye, scratch, 0x33d area, 0x33e-0x341 EBP. `AnsCnEnhancedPath::exportParameterPack` (`FUN_10065990`) exports
the SBA, FUGC, falloff, then `ColorNegativePath::exportAutoTone` (`FUN_10106f30`; ASEA instead in mode 7), which
reads the `cna`, `dra`, `contrast`, `ast`, `pfd` and `citras` capabilities. CNA is a per-picture adaptive tone
scale from the histogram (`cnaLut`; `ansel-cna-default-default.dpi`: slope 0.3-2 about 1550, dark / light
contrast gain up to 1.33 / 2, target sigma 190 / 270), and `contrast-CNEnhanced.dpi` limits its slopes about
1550. So real PSI 3 stretches each picture's tone in RPD.

**CNA stage** (off; `PAKON_OEM_CNA=1`, a Premium Color Path stage) [C for the curve, INF for its use]. `ansel::cna` ports the
analysis core (`FUN_1022ddc0`, thiscall on `AnsCnaCapabilityImpl`: parameters at +0x0C as `AnsCnaParams`
prints them, work buffers from +0x88, the curve at +0xDC) and runs on each frame's SBA analysis
image after the SCP LUTs, with the frame's SBA shift as `redShift` / `greenShift` / `blueShift`. It averages
R, G, B (plus the shifts) to a neutral, histograms the neutral and its Laplacian (edge pixels, the threshold
lowered until enough pass), smooths them and builds a curve with slopes between `minSlope` and `maxSlope`,
pinned at the pivot (1550, or the pivot percentile). The render applies the first 4096 entries to the mean of
R, G, B after the shift and adds the change to each channel (`cnaFwdMat` -> `cnaLut` -> `cnaInvMat` read as a
neutral / colour-difference split; the matrices' values are not read) with `PAKON_OEM_CITRAS=0`; by default
the LUT, after DRA and ContrastAdjust, goes through PFD or AST, as Premium renders it (below). The preview strip has no CNA.

*CNA's input [C, the real DLL's own pictures].* CNA gets the analysis picture after the SCP LUTs, the frame's
shift (already in it, so CNA's own three shifts are 0), FUGC and the lens falloff, but **without** NRA. Two oddities
of the DLL are part of it: FUGC takes red's curve for all three channels, and the falloff vector is read one
pixel further out than in the render (`ansel::fugc::analysis_picture`).

On a 35-frame flash roll (serial 138, measured without FUGC and falloff in CNA's input) the 5-95 % luma spread went
from 140 to 163 (PSI 2.4: 190), the mean luma from 137 to 140.

**AutoTone: the module map [C unless marked].** `ColorNegativePath::exportAutoTone` (`FUN_10106f30`) does not
stack the tone modules: it exports **one** tone result, chosen by the frame's aggressiveness (CN context
`+0x64d4`: 0 none, 1 low, 2 high) and by which capabilities are live (a flag at capability `+0x0D`, meaning not
traced) [INF for the order]:

- aggressiveness 0, or a manual tone setting (context `+0x44` = 1): no AutoTone at all;
- the spatial choice is PFD when its capability exports, else Citras (`[EBP-0x24]` PFD, `EDI` Citras,
  `[EBP-0x2c]` AST in the function);
- 2 (high): that choice, else AST, else DRA, else CNA, else ContrastAdjust (`FUN_1010ad20` with 100.0 / 100.0);
- 1 (low): AST, else that choice, then the same fallbacks;
- the chosen module's result goes to context `+0x64d0`; only when it is non-zero is its pack appended
  (`FUN_100d4240`, `apuAppendParamPack`).

Aggressiveness comes from `ColorNegativePath::resolveContrastAggressiveNess` (`FUN_101049d0`): it starts at 1;
ToneHelper's decision tree sets it; a user contrast position maps 1 -> 0, 2 -> 1, 3..6 -> 2 (0, the default,
keeps it); a change of ContrastAdjust's user slopes forces 2 (none in Pakon's software); CNA's ELMO test (more
than `elmoCriticalPercent` 5 % of pixels dark and saturated past the `elmo*Limit`s) caps it at CNA's
`elmoAggressiveness` (1, low). ToneHelper (`AnsToneHelperCapabilityImpl::analyze`, `FUN_101db890` maps
the tree's terminal class: below 3 -> (1, class), else (2, 3)) reads `toneHelper-default.dpi` for CN-Enhanced:
`decisionTree = AllOnTree1`, whose root splits luma standard deviation at 1.0, so every picture with any
detail lands on class 4, high. Under 1.0 (a blank frame) the tree asks how many levels the tone scale moves the frame's
pixels and its edge pixels, by tone range, and usually ends in class 2, low. A frame with no edge pixel at all divides 0
by 0 there, every "less than" fails, and it ends in class 3, high. In practice only ELMO frames and nearly blank ones are low. The other trees (`dTree1`, `deiTree1`) split at 285 and lead to classes 0, 2, 3.

| Module | What it is | OEM settings | Output | Modelled |
|---|---|---|---|---|
| CNA | Histogram tone scale on the neutral | `cna/ansel-cna-default-default.dpi` | `cnaFwdMat`, `cnaLut`, `cnaInvMat` | yes (`ansel::cna`) |
| Citras | The AutoTone LUT on a blurred, edge-aware neutral (`AnsCitrasOperand::setToneLut`), operand 0x32B | built-in (no data file) | Ima stage | yes (`pakon_image::citras`; Premium exports PFD instead, so only with `PAKON_OEM_PFD=0`) |
| AST | The LUT on each pixel's neutral, the colour scaled by its slope (`AnsAstOperand::getLuts`), operand 0x32A | built-in | Ima stage | yes (`pakon_image::ast`) |
| PFD | Pyramid frequency decomposition: the LUT on an edge-preserving pedestal, the texture kept; 8 levels, edge thresholds `7 82 82 74 65 57 49 49` (`AnsPfdOperand::setToneLut`) | `pfd/pfd-CN-35-default.dpi` | Ima aggregate | yes (`pakon_image::pfd`, bit-exact with the DLL) |
| DRA | Dynamic range to paper 1200-2000 about 1550, curves by scene | `dra/*.dpi`, `*.ttc` (identity but `lowBacklit`, a shadow lift) | `draFwdMat`, `draLut`, `draInvMat` | yes, after CNA (`ansel::dra`) |
| ContrastAdjust | Slope about 1550, limited per level (`aUpperMinSlope` ...); also takes the user's contrast (`COMBINE_WITH_SLOPE`) | `contrast/contrast-CNEnhanced.dpi` | LUT | the slope limits (`ansel::contrast`); the user contrast is identity (our Contrast slider is a plain slope) |
| ToneHelper | Picks the aggressiveness | `toneHelper/toneHelper-default.dpi`, `AllOnTree1` | none | yes (`ansel::contrast::aggressiveness`) |
| FUGC | A curve at the thin end of the scale (its under-exposure ranges are off: all multipliers 0) | `fugc/fugc-defaultParams.dpi`, `NoShift_fugc-generic0225.lut` | LUT | yes (`ansel::fugc`) |
| Falloff | Lens falloff, 0.7 stop | `falloff/falloff-srcType-SUC-NEGATIVE_35-NO.dpi` | operand 0x328 | yes (`colour::Falloff`) |
| FilmLut | Per-film 3-band LUT | `filmLut/filmLut-scanner-prod-gen-default-default-default.lut`: all 4096 rows identity | LUT | not needed |
| ASEA | Archive mode (7) instead of AutoTone: flare, contrast, falloff LUTs | | operand 0x330 | not used for 35 mm |
| DTT | Records which tools ran (metadata) | `dtt/*.dpi` | none | not needed |

So with every module live, a typical CN-Enhanced frame takes PFD, not CNA.

**Which modules run: Standard vs Premium Color Path [C].** The capability flags are `IsAnalysisEnabled` (+0x0C)
and `IsExportEnabled` (+0x0D), both set to 1 by every capability's constructor. Pakon sets them per mode in
`FUN_100043f0` (called through `FUN_10005e50`, after `FUN_10003fc0` has looked for an override list under
`HKLM\SOFTWARE\Pakon\PakonIma\{Digital, ColorNegStandard, ColorNegPremium, ColorNegLockBeam, ColorPos}`):

| Capability | 1 ColorNegStandard | 2 ColorNegPremium |
|---|---|---|
| sba, fos, scplut, afterSCPLutSba / Fos, flesh, filmlut, falloff, fugc, nra, noiseTable | on | on |
| ast, citras, cna, dra, pfd, toneHelper | **off** | on |
| area, orderOrientation, pan, sharpenAdjust | off | on |
| arf, dtt | off | off |

Both modes take the `CN-Enhanced` path (`FUN_10001e70`, `PIAnselStartNewRoll`). TLB.dll chooses the mode in
`FUN_10034a60`: colour negative gets `(flags & 0x100000 ? 2 : 1)` (3 when its LockBeam setting is 1), the flags
being the scan request's option word (`this + 0x300`, set at TLB `+0x32128`). That bit is the TLX scan dialog's
**Premium Color Path** checkbox; Pakon's own automation script (`XPanPreScan.au3`) leaves it off
(`$UsePremiumColorPath = False`). So a default PSI 3 scan has no AutoTone stage at all: its tone is SBA + SCP
and `rpd.pf`, and the flat look on dim negatives is PSI 3 Standard's own. Every Standard stage that changes
the picture is now modelled (filmLut changes nothing; NRA, flesh, FUGC and falloff are below) and matches the
real DLL pixel for pixel on whole rolls and on full-size frames, including the final 8-bit sRGB output
(`tests/psi3_real.rs`; through `pakon-roll`'s whole export in `psi3_exports_match_the_real_dll`). One roll
saved by TLX is compared in [OEM_VERIFICATION.md](OEM_VERIFICATION.md).

**NRA [C] (on; `PAKON_OEM_NRA=0` turns it off).** PSI 3's noise reduction, the first stage of the transform
group: `exportNoise` (`FUN_101124e0`) appends it before the colour LUTs (filmLut, SCP, flesh, SBA), FUGC,
falloff and AutoTone, so it filters the 12-bit RPD picture before the scene balance. The CN-Enhanced path
declares its noise stage with selector 2 (`declareNoise`, `FUN_10111e00`; called from the path's vtable entry
`FUN_10064ff0`): NRA on, PNR (the pyramid noise reduction) off. Ansel's separate CN-Premium path (`CN-Premium.cpp`), which
Pakon does not use (its Premium Color Path is CN-Enhanced too), passes 3: PNR only.

- Noise table: picked by the film's ISO (`noiseTable.map`): `negative35-0200.tbl` for ISO 160-200, `-0400` for 400,
  `-0800` for 800-3200, else `-0100`. The ISO comes from the DX product and generation codes through
  `common-ProdCodeTable.dpi`; a roll without them has none and gets `-0100`. The real DLL's
  pictures of DX 78/13 and of no DX show both cases. The table has σ per code
  value 0..4095 for R, G, B (`-0100`: 17-31 / 18-31 / 23-70).
- Analysis (`AnsNraCapabilityImpl::analyze`, around `0x1020cc80`): with `bUseFalloff` (default on in
  `FUN_1020c530`; no OEM DPI sets it) it copies the table and ramps each band down below a knee
  (`FUN_10255c20`): from code 700 / 1000 / 1300 (R / G / B), σ drops by 0.0387 / 0.0370 / 0.0419 per code
  value, down to 0. The DPI (`nra-srcType-speed-negative35-*.dpi`, all alike) gives window 11 and
  `NoiseScale` 1.0; its exposure limits (−1 / 999 high, 0 / −999 low) keep NRA on for every frame.
- Render (`ImaNraOp`, `FUN_10253310` / `FUN_10252ec0`, the MMX loop `FUN_102530e0`): σ per band = round(scale ×
  table) over the code value. Each pixel averages itself with those of its window's 40 others on the four
  lines through the centre (row, column, both diagonals, 11 long) that differ from it by less than σ(centre),
  strictly; σ = 0 leaves it alone. The mean is `sum × 4 × (2³⁰ / n + 1) >> 32`.

`pakon_image::nra` ports it. `colour::render_stages` rounds the RPD picture to integers, filters it, then runs
the rest. At the picture's edges the window is mirrored without repeating the edge pixel. The
preview strip has none. On roll 000028 (Base 16) the high-pass noise of the JPEGs fell by 8-20 % and the mean
change was 1.7 levels; edges stay sharp. A roll takes about 4 s longer.

**Flesh [C] (on; `PAKON_OEM_FLESH=0` turns it off).** A skin-based exposure correction, run right after the
scene balance in `analyzePostBalance` (`FUN_100fdc40`, gate at `0x100fe255` on the CN options' first byte,
which `analyzeSceneNoOrderWide` always sets). It finds skin in the analysis image, takes the weighted mean
neutral of the skin, and returns **one shift for R, G and B alike**, which Ansel adds to the SBA shifts before
anything else reads them (CNA included). It corrects brightness, not colour.

- Detection (V1: `oneDTable = 1`, `useAdvanced = 0`): after the balance LUTs (`clamp(v + shift, 0, 4095)`),
  each pixel goes to Kodak's LST, `L = R+G+B`, `S = R-B`, `T = 2G-R-B`, binned as `trunc((X - off) / scale)`
  into 32 bins (`loff 1626 / lscale 189`, `soff -85 / 17`, `toff -600 / 30`). The skin probability is the
  product of three 1D tables (`CondProbTables/condProbTbl-{l,s,t}.tbl`, peaks at L 18, S 19, T 14: about
  R 1825, G 1616, B 1587 in RPD). Region growing (`FUN_102a1500`, `regionThreshold 0.05`) and a Gaussian centre
  weighting (`FUN_10271bc0`, `axialProb`, `clipAmount`) then give each pixel a belief, 0..255; above 20 it counts.
- Shift: `-(mean - fleshNeutralAim) * frontLitBeta` (`backLitBeta` below the aim), with `fleshNeutralAim =
  2740` and both betas 0.69, rounded through the DLL's own steps. Zero when the skin covers less than
  `fleshCountThresh` (0.625 %) of the picture, or when the frame's exposure level (the lens falloff's, below) is under
  `exposureLimit`, -4.0; at -4.0 it still runs. The DLL finds the skin of a
  darker frame but gives it no shift.
- The 3D LUT (`ROMM_LST_SkinProb_041403_v5_pack`) and the Bayes net (`skinSBA.bn`) are for the advanced path
  and debug images only; they are not used.

`ansel::flesh` ports `AnsFleshCapabilityImpl::analyze` (`FUN_101c92c0`) and runs on each frame's analysis image
(the one the SBA saw, after the SCP LUTs) with its SBA shifts. The original is written on Kodak's IEM image classes,
whose type descriptors are made by the DLL's C++ static initializers (the `__xi`/`__xc` table, .data
`0x10690000..0x10690660`), so `pakon_oem::flesh`, which runs it for the parity test, runs those first, with a small
MSVCP71 `std::string`, an FS segment for SEH frames, and `type_info::name`; 4 of 392 initializers (wide strings, a
log file) are skipped.
On roll 000028 (flash portraits) it shifted 31 of 35 frames, mostly by -30 to -130 RPD (darker; the mean luma
of the JPEGs fell by up to 35 levels): faces against a bright curtain lose their glare. Warm wood can pass for
skin (one frame got +41), as V1 detection allows.

**Lens falloff [C] (on; `PAKON_OEM_FALLOFF=0` turns it off).** A cos⁴ vignetting correction added to every RPD
channel after the scene balance, by distance from the picture's centre. Analysis (`AnsFalloffCapabilityImpl::
applyFalloff`, `FUN_10203470`) and render (`ImaLensFalloffOp`, `FUN_102de380`) build the same vector; we follow the
render's:

- `f = trunc(diag / (2 tan(acos(0.5^(stops/4)))))`: the focal length, in pixels, that loses `stops` in the corner.
- offset at whole-pixel radius `i` = `trunc(scale * log10(1 + i²/f²))`, `i` up to the half-diagonal (the
  analysis copy indexes it one pixel further out).
- per channel: `v < max - offset ? v + offset : max`.

The file is `falloff-srcType-SUC-NEGATIVE_35-NO.dpi` (`scale = 1250`, `max = 4095`, `stops = 0.70`): `-YES` is
for a single-use camera, a camera ID in 800000000..998999999 (`FUN_10202b50`), which a scan never carries.
`scale` is 1000 RPD per density × film gamma 0.625 × 2 (cos⁴ = (1 + tan²)⁻²), so the corner of a 3:2 frame gets
131 RPD, the full 0.7 stop. It runs only for an exposure level from `exposure_min` to `exposure_max`, -0.5 to 7.0,
both included. The level is worked out from the frame's first-round density (`0x102aebd0`):
`0.5 * div_round((density N - the film's aim N) * 1190, 170000)`, so in half steps, and a frame well under the aim gets
no falloff.
On roll 000028 it lifts the corners of the JPEGs by 33 luma levels on average (centre unchanged), which makes
dark corners of flash pictures greyer.

**FUGC [C] (on; `PAKON_OEM_FUGC=0` turns it off).** Film under-exposure gamma correction, between the shift and the
falloff (`AnsFugcCapabilityImpl`, `FUN_101fc370`; LUT `FUN_101f82c0`). Its ranges are switched off
(`fugc-defaultParams.dpi`, all multipliers 0), but the curve itself is not a straight line: it pulls codes near the film base down, by up to 236 at the very bottom (205 at entry 300, 105 at the film base, 500), and leaves normal
exposure alone. Per channel it is laid so that its `aTableDmin` falls on the frame's film base (the last balance
round's, plus the frame's shift). If the film base of any channel is under a fifth or over twice `aFilmAimDmin`, the aim
(500 / 1000 / 1000) is used for all three. Deep shadows get darker. The curve is the same for every film: the settings say `mode = RGB`, and that mode's map,
`fugc-rgb-lutMap.map`, has one line, contrast 2.25 = `NoShift_fugc-generic0225.lut`. (The other two maps go by product and
speed and are not used; captures at ISO 200, 400 and 800 agree.) `ansel::fugc`; not in the preview strip, nor for
photos opened from a folder, which have no film base on this scale.

**Premium Color Path: what is ported [C for the code read].** In the PSI 3 Premium engine (the page's colour engine list, `psi3premium`), or in PSI 3 with `PAKON_OEM_CNA=1`, the PSI 3
engine builds each frame's AutoTone LUT as `analyzeAutoTone` does (CNA, DRA, ContrastAdjust), takes the
aggressiveness from CNA's ELMO test and ToneHelper's tree, and renders high frames through PFD and low ones
through AST. Checked bit for bit against the DLL's own code: PFD's pedestal, CNA, DRA and ContrastAdjust. The whole Premium picture is exact against the real DLL
(`tests/psi3_real.rs`): on two real rolls of 36, where every frame is high, and on rolls made to be rated low (strong saturated
patches for ELMO, blank frames), so through AST too, at 192x128 and at full size. No real frame rated low has been compared. On rolls 20, 22, 24-27, 29 and 28
no frame had low aggressiveness, and ContrastAdjust held every frame's upper slope to its minimum. The other
Premium-only capabilities:

- sharpenAdjust only tunes AdaptSharp, which `declareSharpening` (`FUN_100faa90`) and `exportSharpening`
  (`FUN_100ffb00`) take only when CN context byte `+0x28` is set; only the constructor (0), the copy
  constructor and the assignment write it. So no adaptive sharpening, Standard or Premium.
- orderOrientation (`analyzeAneOrder`) and pan (PanDetect, in `analyzePostBalance`) are analysis only: the
  export (`FUN_10065990`) calls no export of theirs.
- area is Kodak's AREA red-eye correction (face detection, a skin model and LVQ classifiers in
  `dataPathItems/area/`, `area-ColorNegative.dpi` with `areaParams-ColorNegative.parm`); `exportArea`
  (`FUN_100e2080`) puts its corrections in the pack (operand 0x33d). Not ported.

**DRA [C unless marked] (with CNA: on; `PAKON_OEM_DRA=0` turns it off).** Dynamic range adjustment, the
second step of the AutoTone LUT. `analyzeAutoTone` calls it with CNA's results when CNA has run
(`FUN_10131100` -> `AnsDraCapabilityImpl::analyze`, `FUN_1022b530`), else on the picture itself (`FUN_10131020`
-> `FUN_1022af20`, which histograms `(R + G + B + 1) / 3`). With CNA, DRA takes CNA's histograms of the neutral
and of its edge pixels (CNA's results block, impl +0x90 and +0xA4, copied by `FUN_101320b0`) and CNA's tone scale
(+0xDC). `generateLut` (`FUN_1022ab50`) pushes both histograms through that scale, bins them by `binFactor` (4),
finds each one's clip points from the cumulative counts (`FUN_10228bc0`: `startingMinCumPoint` /
`cumPctBelowMin`, `startingMaxCumPoint` / `cumPctAboveMax`), blends the two pairs (`FUN_10228cd0`,
`bDoAverage`, `lumWeighting` / `edgeWeighting` 0.5 / 0.5), and builds the curve in `keepMidPtLut`
(`FUN_102290b0`): identity between the fixed points (1550), and beyond them the part of the range outside
`paperMin` .. `paperMax` (1200 .. 2000) mapped into it through the lighting's tone transfer curves. DRA only
compresses: a picture whose clip points already fit the paper gets identity. `analyze` then returns
`lut[i] = dra[cna[i]]`, which becomes the AutoTone LUT (context `+0x64d0`).

- Lighting. `generateLut` picks the curves by the scene's `lighting` (0 normal, 1 backlit, 2 frontlit).
  Pakon's CN modes declare no `lighting` capability (`FUN_100043f0` lists none), so `AnsSceneContext::find`
  (`FUN_10022a40`) finds no value and returns none without an error: lighting 0, whose curves
  (`lowNormal.ttc`, `highNormal.ttc`) are identity.
- Settings. The built-in defaults (`FUN_1012fd20`: paper 860 .. 1900, slopes 0.5 .. 1.5,
  `startingMinCumPoint` 10) differ from the shipped `ansel-dra-default-default.dpi` (1200 .. 2000, 0.8 .. 1.5,
  1); we use the file, as for CNA [INF: that the OEM reads it]. A tone transfer curve is `{int count;
  float x[100], y[100], slope[100]}` (0x4B4 bytes; loader `FUN_10227c60`).

`ansel::dra` ports `generateLut` and runs after each frame's CNA (`pakon_oem::dra` runs the DLL's own under the
emulator, for the parity test). On roll 000028 most frames' clip points already lie about 1200 .. 2000
after CNA, so DRA changed little (mean luma 145 -> 144, spread 154 -> 153); synthetic histograms over 800 ..
2600 come out as 800 -> 1202, 2600 -> 1997.

**Citras [C unless marked] (with CNA: on; `PAKON_OEM_CITRAS=0` applies the CNA LUT to each pixel instead).**
Citras does not make a tone curve. It applies the one AutoTone analysis has built to a blurred neutral, so the
picture's tone changes and its local detail stays.

- The LUT. `analyzeAutoTone` (`FUN_100fb730`) runs CNA, DRA, ToneHelper and ContrastAdjust in turn; each
  live one refines the LUT at CN context `+0x64d0` (4096 entries). PFD (`FUN_1012a550` ->
  `AnsPfdCapabilityImpl::analyze`, `FUN_10220650`), AST and Citras (`FUN_1012c490` ->
  `AnsCitrasCapabilityImpl::analyze`, `FUN_10223a20`) then copy that final LUT. Citras's
  `export` (`FUN_10223e10`) wraps it in an `AnsCitrasOperand` (operand 0x32B, `FUN_100c9ac0`) whose settings
  are constants (0x1058f458): sigma 8.25, blockSize 8, minAvoidance 70 %, maxGradient 4095, low / high gradient
  thresholds -1 (derived), clip to 0..4095. No DPI file sets them (none in the install).
- The render. The builder (`FUN_100346a0`) makes an `AnsImaCitrasAggregate` (`FUN_100ad7f0`) around an
  `ImaI16CitrasOp` (vtable 0x10580824). Its `execute` (`FUN_10169350`, "The CITRAS op can only produce entire
  images") does:
  1. neutral `N = (R + G + B + 1) / 3` (`FUN_10168800`);
  2. pad right and bottom to whole blocks, then 8x8 block average, rounded half away from zero
     (`ImaBlockAverageOp`, `FUN_10154ea0`). Both pads in Citras are `ImaPadOp` mode 2, MIRROR (names at
     0x106a3924: CONSTANT, EXTEND, MIRROR, WRAP, JUNK, COPY, SHRINK), which reflects without repeating the edge;
  3. pad by `trunc(3 sigma)` = 24 blocks and blur with the normalized Gaussian of `1 + 2 trunc(3 sigma)` = 49
     taps (`FUN_10168d90`), so sigma is 66 pixels of the full picture. The separable convolution's rounding is
     not traced [INF: one rounding at the end];
  4. avoidance per block (`FUN_10168f30`): `g = (P - P_right)^2 + (P - P_below)^2`, capped at maxGradient,
     looked up in a table: 100 up to `low`, then `trunc(min + (100 - min)(cos(pi (i - low) / (high - low)) + 1)
     / 2 + 0.5)`, then `min` from `high` on; `high = trunc(8057.2168125 / sigma^2)` = 118, `low = max(0,
     trunc(0.1273 high - 18))` = 0. The last row and column get `min`;
  5. both back to full size (`FUN_10155290`, `FUN_101556a0`; even factor `FUN_10154300`): rows then columns,
     centred linear interpolation in integers (`/ 2f`, toward zero), the half blocks at the ends extrapolated.
     The 8-bit avoidance path is taken to do the same [INF];
  6. `idx = N - (avoid (N - P) + 50) / 100` (`FUN_10168360`): the pedestal where the picture is smooth, more
     of the pixel's own neutral near strong edges (no halos), and each channel gets `T[idx] - idx`, clipped to
     0..4095 (`FUN_10167bf0`).

`pakon_image::citras` ports it. `colour::render_stages` takes the RPD field before the user's contrast and
offsets, rounds the neutral and the LUT to integers, adds Citras's change to each channel, then applies the
sliders. Premium exports PFD rather than Citras when PFD is on (Pakon's mode 2), so the engine uses Citras
only with `PAKON_OEM_PFD=0`. The blur's size is in pixels, so a reduced preview is smoothed relatively more than the export. On roll 000028 (serial 138, Base
16, flash portraits) with `PAKON_OEM_CNA=1`: the 5-95 % luma spread went from 142 (Standard) to 161 with the
LUT per pixel and 154 through Citras, the mean from 137 to 145 for both, and the fine detail (mean distance to
a 15-pixel box blur) from 5.6 to 6.6 per pixel and 5.4 through Citras. No halos at 100 %. The render takes
about 3 s longer per roll.

**ContrastAdjust [C unless marked] (with CNA: on; `PAKON_OEM_CONTRAST=0` turns it off).** The last step of the
AutoTone LUT (`FUN_1010a510` -> `AnsContrastAdjustCapabilityImpl::analyze`, `FUN_101d8240`). With
`bConstrainSlope` it limits the LUT's slope (`FUN_101d2eb0`): either side of `csFixedIndex` (1550) it fits a
least-squares slope to `csNSamples` (5) points in each `csGranularity`-wide (20) window between
`csLowerIndex` (51) and `csUpperIndex` (3999), and rebuilds the curve outward from the fixed point with the
windows outside the level's minimum and maximum held to them. The limits are `aLower/UpperMin/MaxSlope[level]`
from `contrast-CNEnhanced.dpi`; `level` comes from the user contrast position (UCP: 1 -> 0, 2 -> 2, 3..6 as
is) and, at UCP 0, the aggressiveness (high -> 1, else 0). The window settings are the parameter
constructor's (`FUN_1005dab0`). The user contrast (`COMBINE_WITH_SLOPE`, slopes 1.0 / 1.0) is identity until
`changeContrast`, which no Pakon software calls. `ansel::contrast` ports `FUN_101d2eb0`.
On roll 000028 it held every frame's upper slope to its 0.45 minimum from about 1900 up (renders within 20
levels of the unconstrained LUT).

**AST [C] (Premium, low aggressiveness).** `AnsAstCapabilityImpl::analyze` (`FUN_10227160`, built-in settings from
`FUN_102264d0`: nominalSlope 1.0, slopeDelta 10, min / max slope -8 / 8, low / high slope response 0.5 / 0.5,
slopeFactor 500) takes the LUT's slope over +-10 entries and turns it into a chroma gain per neutral level:
below the nominal slope `(x - 1) * 0.5 + 1`, above it `x / ((1 - x) * 0.5 + x)`; `getLuts` (`FUN_1017de10`)
stores it in Q14. The op (`FUN_100b39f0`): `n = ((R + G + B) * 0x5555 + 0x8000) >> 16`, each channel
`lut[n] + ((gain[n] * (c - n) + 0x2000) >> 14)`, negative values to 0. So AST is the LUT per pixel with the
colour kept in proportion to the contrast. Exact against the real DLL. `pakon_image::ast`.

**PFD [C] (Premium, high aggressiveness; `PAKON_OEM_PFD=0` takes Citras instead).** Pyramid frequency
decomposition: the LUT on a smooth, edge-preserving pedestal of the neutral, with the texture (neutral minus
pedestal) added back unchanged, so the tone changes, local contrast and grain stay, and edges get no halos.
Settings `pfd-CN-35-default.dpi` (`pfd.map`, source type 1): 8 levels, pedestalSigma 0.9, gradient thresholds
82 82 74 65 57 49 49, residualThresholdFactor 0.8, controlSignalThreshold 60, controlSignalGain 1.4,
nBaseFilterPasses 1. `FUN_10127dd0` fits them to the picture's size (fewer levels for a small one), but the op
gives it a copy and drops the result: the filter always runs 8 levels.

1. The op (`ImaPfdOp<short>`, `FUN_100aa3c0`) splits each pixel (`FUN_100aac50`): neutral
   `((R + G + B) * 0x5555 + 0x8000) >> 16`, colour `(2G - R - B) / 4` and `(B - R) / 2`, rounded to the
   nearest except that a whole number under 0 goes down by 1 (so the sign of B - R matters).
2. Pyramid (`FUN_1024ea10`): each level 2x2 block means to `(n + 1) / 2 + 1` (`FUN_10297300`; blocks at
   2o - 1, 2o, the first and last two clamped to the edge), the detail is the level minus its expansion
   (`FUN_10296ff0`, 9-3-3-1 weights, `(s + 8) >> 4`); the last level is the base.
3. Reconstruction (`FUN_1024d8b0`), coarse to fine. A control signal per pixel (`FUN_10296bb0`): the 3x3 box
   gradient `gx^2 + gy^2` (edges mirrored) against `(6 t)^2`, `t` the level's threshold; up to it 128 (flat),
   from 4x it 0 (edge), between a table (`DAT_1069d290`). The threshold rises by `trunc((c - 77) * 1.4)` where
   the coarser level's signal `c` is above 77. The base levels (6 and 7 at 8 levels) blend the base toward its
   Gaussian by the signal (`FUN_102963e0`; sigma 0.9 as whole weights 617 3931 7288 3931 617 over 16384, edges
   reflected, vertical pass first, rounded after each); the finer levels scale their detail by `(128 - c) >> 7` (`FUN_10296760`) before adding the
   expanded picture, with thresholds times 0.8. Clamped to 0..4095, this is the pedestal.
4. Texture = neutral - pedestal; the new neutral `lut[pedestal] + texture`, back to R, G, B
   (`FUN_100aa980`, `G = n + 4/3 C1`, `R, B = n - 2/3 C1 -+ C2`), each clamped to 0..4095.

`pakon_image::pfd` ports it; a test runs the DLL's pedestal filter (`FUN_10161ed0`) under the emulator and
matches it bit for bit on ten pictures from 9x7 to 701x660, and the Premium pictures of the real DLL are exact. On roll 000028 the PFD render is within a few levels
of the Citras one on average (mean luma 144 for both), with fine detail kept.

## Colour: the PSI 2.4 engine [C]

An alternative to the PSI 3.x path above for colour negative, picked per roll in Adjust (**Colour**:
PSI 3 / PSI 2.4; `color_engine` in the API and in the sidecar's `crops`). PSI 3 stays the default. Slides keep
their own path; B&W on PSI 2.4 still renders through the grey table without EBP. It reproduces the older
PSI 2.4 software: its own build of `PakonIMAu.dll` (`oem/psi24/`) balances with **KCDFS** instead of Ansel,
converts to sRGB with Kodak's CMM,
and finishes every picture with **EBP** (Enhanced Black Printing: automatic levels, gamma, noise filter and
black point per frame). The look differs from PSI 3: deeper blacks, more contrast, and stronger correction
of under-exposed or colour-cast frames. Raw → RPD is the same in both (same `c41_lut`, same per-unit
NegMatrix). Without an EEPROM archive PSI 2.4 uses the generic `_ClientColNegMat.txt` matrix and warns once;
PSI 3 has no such fallback.

Contributed by Mats Fagerberg ([#119](https://github.com/jorshhh/open-pakon/pull/119),
[#122](https://github.com/jorshhh/open-pakon/pull/122)); the sections below are his reverse-engineering
record.

### Adjust previews [C]

The sliders act in the OEM order: red, green, blue and brightness are RPD offsets after the KCDFS shift and
before the CMM and EBP; contrast is an anchored S-curve after EBP; saturation and tone run as the OEM's Lab
chain on sRGB after EBP. So EBP's decisions depend on the first four sliders, and each new value of them
means measuring the frame again. To keep previews equal to the export, the decisions come from the
full-resolution frame (`pakon-roll`, `Previewer`):

- each frame's full-resolution RPD field (before the slider offsets) is kept, 2 to 4 frames by RAM
  (`fields_kept`), and released when an export starts;
- decisions are cached per (frame, offsets), the last 512 kept; slider settings with the same offsets share
  an entry, and two requests that miss the same entry at once compute it once;
- below 1:1 the decisions skip the Noise Filter (`psi24::hq_decisions`): gain, gamma and noise level are the
  export's, the Black Print mean within a level or two on dark frames;
- at 1:1 (`px` at or above the frame's long side) a preview renders exactly as the export does, uncached.

Measured on a 36-frame roll at 1000 px: a new slider value about 130 ms, a cached one about 47 ms (PSI 3:
about 8 ms; its balance does not depend on the sliders).

Conventions: "exact path" is the bit-exact 8-bit render (`psi24::render`); "HQ" is the float render
(`psi24::render_hq`, `render_hq_f32`). "MAE" is the mean absolute error in 8-bit sRGB levels against the real DLL's
output on the same input, averaged over R, G, B. DLL addresses are in PSI 2.4's `PakonIMAu.dll` (image base
`0x10000000`) unless stated; they come from the Ghidra decompile.

### Pipeline

```
raw 16-bit (3 planes)
  -> RPD 12-bit            c41_lut + 3x10 EEPROM negative matrix            (colour::rpd_adjusted)
  -> SCP LUT + KCDFS shift out = clamp(clamp(lut[rpd]) + shift, 0, 4095)    (per channel)
  -> Kodak CMM             rpd.pf combined with srgb.pf, 31^3 grid, tetrahedral, bit-exact (psi24::pre_ebp)
  -> 8-bit sRGB
  -> EBP (8-bit)           Gain & Offset -> Gamma -> Noise Filter -> Black Print          (ebp.rs)
  -> output
```

- **raw -> RPD** is bit-accurate: `colour::c41_lut()` plus the unit's 3x10 EEPROM `negative_matrix` reproduces the
  DLL's RPD dump to 0.14 codes (mean absolute, of 4095). PSI 2.4 uses the same `c41_lut` and per-unit matrix as PSI 3.
- **SCP LUT and shifts** come from KCDFS (section 5). The LUT is a 3 x 4096 `u16` table per roll; the shift is one
  signed value per channel and frame. Scaling the shift by a factor has a sharp minimum at 1.0, so the shift enters
  exactly as `clip(clip(LUT) + shift)`. In `colour::rpd_adjusted` the LUT is interpolated linearly between entries.
- **Kodak CMM** (`kodakcms.dll`, `SpCombineXforms(rpd.pf, srgb.pf)`): the whole RPD -> sRGB conversion is one
  transform (both profiles are `mft2` 16-bit LUTs). Its grid, output curve and arithmetic are the DLL's own (next section).
- **EBP** (EnhancedBlackPrinting, `ImaEBP*Op` classes) runs on 8-bit planar sRGB, using the `uchar` template
  instances. The chain order is Gain and Offset, Gamma, Noise Filter, Black Print, with every attribute at its
  constructor default (only `padValue` is set). The 12-bit instances (`0x10183e40`, `0x10180dc0`) are never called on
  the C-41 path. Without EBP a render has about 1.3x too much contrast and a shadow toe.
- EBP is not optional in PSI 2.4: in `PIColorSceneBalanceColNegPlanar` the only branches on the way to the
  `ImaEBPOperation` are the SCP LUT / shift / colour-adjust choices (they rejoin before it), failed allocations and
  cleanup flags. A C-41 picture that gets the scene balance gets EBP.
- Scene-balance dispatch: for C-41 (`film = 1`) `PIColorSceneBalanceColNegPlanar` (`0x10005860`) takes the EBP
  branch; the baked SCP LUT + shift step is `FUN_10001fe0`; contrast is `1 + p[9]/1000` (identity at default sliders);
  the roll-level calls (`PIKcdfsStartNewRoll` `0x1005ced4` ... `PIKcdfsGetShift_B` `0x1005ce70` string addresses in
  `TLB.dll`) are driven from the roll balance runner at `TLB.dll 0x10034550..0x1003497f`.
- `TLXClientDemo` passes all picture colour settings (Red, Green, Blue, Brightness, Contrast, Sharpness) as 0 and
  `Config/ColorCorrection/defaults.ini` has no per-film overrides, so factory defaults mean no adjustments.

### The Kodak CMM table

The Windows harness `psi24-cmm` loads the real `kodakcms.dll`, repeats the logged call sequence
(`SpProfileLoadProfileW` for `rpd.pf` and `srgb.pf`, `SpXformGet` intents 1 and 2, `SpCombineXforms`) and calls
`SpEvaluate` on its own grids. As a cross-check, all 3440 `cmm_in -> s0` pairs captured from real renders reproduce
exactly (0 mismatches).

`SpEvaluate` output types: 1 = u8 (what the render uses), 4 = u16 in 12-bit range, 5 = u16 full range; 0, 2, 3, 7, 8
are rejected, 6 is not interpretable. Type 5 is not `u8 * 257`: it sits +0.5..+0.9 u8 levels above type 1 in the
shadows, because the 8-bit evaluator truncates more.

**Structure.** `SpCombineXforms` builds one transform: input table -> 31^3 grid -> output curve. The port embeds the
last two as `kodakcms.dll` holds them in memory (187 KB together) and repeats the evaluator's integer arithmetic:

| file | contents |
|---|---|
| `assets/cmm31.u16` | the grid: 31^3 nodes, one every 100 RPD codes (0..3000), R-major, interleaved RGB, u16 LE |
| `assets/cmm31_curve.u16` | the output curve, the same for R, G and B: 4096 u16 LE |

- Input: `round(x * 65535 / 3000)`, saturating at code 3000 (codes 300 and 700 are exact halves that `rpd.pf` stores
  rounded down, the other halves up). Scaled to the grid, the high part is the cell and the low bits the fraction (`0x10013950`).
- Grid values are positions on the curve, not sRGB. They run smoothly through the point where sRGB clips to 0 (curve
  position 1360 of 4095); the clip and the gamma are in the curve.
- Type 1, 8 bit (evaluator `0x1001a930`): 16-bit fractions, grid values reduced to 12 bit with
  `(v - (v >> 12) + 8) >> 4`, tetrahedral interpolation (axes in order of falling fraction), sum `>> 14` (truncated),
  then the curve resampled to 16384 steps of 8 bit (`0x1000e270`). This is `psi24::cmm_u8`.
- Type 5, 16 bit (evaluator `0x100187b0`): 20-bit fractions, full 16-bit grid values, rounded to 16 bit, then the
  curve resampled to 65536 steps.
- `psi24::cmm_float`, for the HQ path, is the same grid and curve in float with nothing rounded. It is within 0.094
  levels of type 5 / 257, which is the worth of type 5's own rounding where the curve is steepest.

**Verification.** `cmm_u8` gives the DLL's value for all 339,234 colours of the harness grids (`C65`, `C33`, `C17off`,
`C1D`; `examples/psi24_tables.rs`), and the image entering EBP equals the DLL's `s0` dump byte for byte on all 19 real
frames with dumps (`tests/psi24_ref.rs`, `PAKON_PSI24_FILM`, plus three frames of roll 1). A model of the type 5
arithmetic matched all of those colours too (it is not in the code; the float path replaces it).

The app's RPD field has fractions (the SCP LUT is interpolated); the DLL's has not. The 8-bit path rounds the field to
whole codes before the lookup, the float path keeps the fractions.

Superseded: until this grid was read out of the DLL, the transform was sampled on a 65^3 grid of sRGB values, with a
linear-light blend around the clip edge. That grid's nodes fall between the DLL's, so 40 to 88 % of the samples entering
EBP were exact (mean error 0.2 to 1.6 levels, up to 26 at the clip edge). Before that, a LittleCMS
`rpd -> romm -> srgb` pair with fitted 1D corrections was worse still.

Properties of the transform: it clips hard (neutral reaches 255 near input 2600, saturated channels clip to 0; the
DLL's white is 255 / 255 / 254) and is not monotonic near black on the neutral axis.

### EBP stages (8-bit, `ebp.rs`)

Plain `uchar` attribute defaults: black 0.10 %, white 0.15 %, shadow/highlight 0.06 with thresholds 5 / 250, Gamma
mean limits 39.06 / 48.82 (%), citras 0.5; Black Print luma 0.5, chroma 0.25, luma max 50, chroma max 20, ratio 0.4.
Planes between stages hold `level << 4` in the port; each stage rounds back to 8 bits like the DLL.

The `0.5` that Gain and Offset, the Noise Filter and Black Print add before truncating is really `0.50000000001` in the DLL
(`HALF`). It decides exact halves: `106 * 255 / 212 = 127.5` goes to 128 although its f64 value is just below, and the
Noise Filter's `-1.5 + half` truncates to 0, not to -1.

#### Gain and Offset (`ImaEBPGainAndOffsetOp`, 8-bit instance; LUT builder `0x10181bd0`)

1. Histogram per channel of the image blurred with `[1 4 6 4 1]` horizontally then vertically, each pass `>> 4`
   (truncating); bit-exact against dumped histograms.
2. `nb = trunc(n * 0.0010 + 0.5)`, `nw = trunc(n * 0.0015 + 0.5)`. `lo` is the first bin where the cumulative count
   reaches `nb`, `hi` the last bin from the top reaching `nw`. A channel is empty only when `hi <= lo`.
3. White: `avg = sum(hi) / 3` (integer). If `hi_R <= avg`: `hi_c = (hi_c + avg) / 2`. Otherwise (the `bVar2` branch):
   `hi_c = ((hi_c + hi_R) / 2 + 255) / 2`. Black: if `(lo_R + lo_B) >> 1 < lo_G` then `lo_G = (lo_R + lo_B) >> 1`.
4. Ranges `r = hi - lo`; if the narrowest range is below 128, ranges are widened to `(r * 128 + min/2) / min` (cap 255),
   so the stretch is capped near 2x. Stage-1 gain `s = 255 / r`, offset `lo`. Stage-1 LUT `round((v - lo) * s)`.
5. Luma histogram of the stage-1 image (unblurred), bin `(3 + 2 * (R + G + B)) / 6`. `lo2` is found with a centred
   three-bin window `h[b-1] + h[b] + h[b+1]` reaching `trunc(n * 0.06 * 0.03 + 0.5)` from `b = 3` up; `hi2` the same
   from `0xfc` down (count halved in the `bVar2` case).
6. If `(lo2 <= 5 && hi2 >= 250) || hi2 < lo2 + 63.75`, only stage 1 applies. Otherwise the knee: target `tl = lo2 * 2/3`
   when `lo2 > 5` (else `lo2`), `th = (hi2 * 3 + 255) >> 2` in the `bVar2` case else `(hi2 + 255) / 2`; slope
   `k1 = (th - tl) / (hi2 - lo2)`, `k2 = (255 - th) / (255 - hi2)`; below `lo2` the curve scales by `tl / lo2`. The
   knee is evaluated on the 0..255 scale and rounded once.
7. `p = k1 * 3 * 255 / sum(r)` is the effective gain that Gamma reads (the Gamma builder's `+0x10` double).

The DLL rounds (`+0.50000000001`) at all three `ftol` sites (`0x101824e0`, `0x1018267e`, `0x10182807`).

#### Gamma (`ImaEBPGammaOp`; build `0x10181245..0x10181405`)

Per pixel (8-bit loop `0x101756d0`, arithmetic from `0x10175a56`): `L = (R + G + B + 1) / 3`, chroma `u(v) = (2 v + 3) / 6`
(C division) and `term(v) = (u(v) * gainL[L]) >> 12` (floored), then

- `R' = lutL[L] - term(G + B - 2R)`
- `G' = lutL[L] + term(2G - R - B)`
- `B' = lutL[L] - term(R + G - 2B)`

clamped to 0..255. R and B use the negated chroma, so the floor moves them the other way from G. Tables:
`lutL[i] = floor(255 * (i / 255)^g + 0.5)` and `gainL[i] = floor(((slope - 1) * 0.5 + 1) / p * 4096 + 0.5)`,
`slope = (i / (255 p))^(g-1) * p^g * g`.

The exponent is a histogram statistic, not spatial:
1. Luma `l8`, then `b5` = `[1 4 6 4 1]` blur of `l8 << 7` (Q7, `>> 4` per pass). Bins are `(b5 + 64) >> 7`.
2. Drop the two outermost non-empty bins at each end; `mean` and `median` come from the rest. If the remaining span is
   63.75 bins or less, `g = 1`.
3. `g2` (dark): `ln((3 med + t_hi) * mean / (3 med + mean) / 255) / ln(mean / 255)` with `t_hi = ceil(48.82 * 2.56) = 125`;
   used alone when `mean <= t_lo = ceil(39.06 * 2.56) = 100`, absent (`g = g1`) when `mean >= t_hi`.
4. `g1` (bright): `b35` = `[1 2 1]` blur of `b5` (`>> 2` per pass), `diff = b35 - b5`,
   `sigma = sqrt(sum(diff^2) / (n - 1))`, `thr = trunc(0.75 sigma + 0.5)`; edge pixels `|diff| > thr`; `e` = mean of
   `(b5 + 64) >> 7` over edge pixels / 255; `g1 = ln((0.4882 + e) / 2) / ln(e)`.
5. In between, `g = ((mean - t_lo) g1 + (t_hi - mean) g2) / (t_hi - t_lo)`. Clamp to `[0.7, 2.0]`.

Gamma struct after build: `+0x50` = g1, `+0x58` = g2, `+0x60` = exponent used, `+0x68` = trimmed mean. The preview
helper `psi24::GAMMA_CAP = 2.0` (the DLL's own clamp) caps the estimate for low-resolution previews (the edge statistic depends on
resolution); the verification tools use an uncapped estimate.

#### Noise Filter (`ImaEBPNoiseFilterOp<uchar>`, exec `0x1016c830`, vtable `0x10284a04`)

Attributes `+0xc4 = 20.0`, `+0xc8 = 2.0`, `+0xcc = 10.0`. Image-adaptive:
1. Noise estimate `nv` (float at struct `+0xe4`): `sum((d*d + 32) >> 6) / (n*64 - 64)` over all `n` pixels with the edges replicated, with
   `d = 8c - sum of the 8 neighbours` (3x3 Laplacian) of `R - B`.
2. `Y = (R + G + B) / 3`. If `nv > 0.25`, `Y` is blurred with `[1 1 1; 1 8 1; 1 1 1] >> 4` (truncating, edges replicated).
3. Detail `hp3 = Y - lp3(Y) + 128`, `hp5 = Y - lp5(Y) + 128` (byte). `lp5` is `[1 4 6 4 1] >> 4` per axis. `lp3` is
   `[1 3 1] / 5` horizontally, and vertically the DLL (`FUN_10170b90`) overwrites its row buffer before reloading it,
   so rows `(y-1, y, y+1)` weigh `[1, 2, 2] / 5` (a 0.2 px shift). The code does exactly this. Every pass truncates.
4. `Y' = Y + trunc(core(hp3) * A + 0.5) + trunc(core(hp5) * B + 0.5)`, soft coring `core(d) = d - X` for `d >= X`,
   `d + X` for `d < -X`, else 0, with `X = min(trunc(20 nv + 0.5), 10)`, `A = min(0.4 + 2 nv, 1.5)`, `B = min(0.2 + 2 nv, 1)`.
5. `C1 = (2G - R - B) / 4 + 128`, `C2 = (B - R) / 2 + 128` (C division) from the unblurred RGB, blurred with the 3x3
   kernel of step 2, then smoothed with `m = trunc(10 nv + 0.5)`: `m < 3` `[1 3 1] / 5`; `m = 3` binomial 3 `>> 2`;
   `m = 4..5` binomial 5 `>> 4`; `m >= 6` binomial 9 `>> 8` (horizontal then vertical, truncated, edges replicated).
6. `R = Y' - (4 c1 + 3)/6 - c2`, `G = Y' + (8 c1 + 3)/6`, `B = Y' - (4 c1 + 3)/6 + c2`, clamped (`c1, c2 = chroma - 128`,
   C division).

Real values seen: nv 0.27 to 0.60 on roll 1 (2250 x 1500) and 0.29 to 4.0 at 3000 x 2000. Two edge quirks are
reproduced: the first column of `lp5` weighs 12:3:1 instead of 11:4:1, and the last row of `lp3` is
`(3 v + v0 + a0) / 5` with `v0`, `a0` always from column 0 of that row and the row above (the pointer never advances,
`0x10170fed`). That shows as single pixels up to 70 levels off in the picture's last row, in the original too.

#### Black Print (`ImaEBPBlackPrintOp<uchar>`, exec near `0x101663ec` / `0x1016643a`)

`M` is the mean over all samples (the DLL sums it over all tiles on the x87 stack; it runs in strips but `M` is global,
confirmed at 3000 x 2000). `LT = clamp(round(0.5 M), 1, 50)`, `CT = clamp(round(0.25 M), 1, 20)`; truncating instead of
rounding gave only 82 % exact on one frame.
- `l` = luma of the image blurred with `[1 1 1; 1 8 1; 1 1 1] / 16` (rounded: `+8` before `>> 4`), `wgt = lut1[l]`,
  `lut1[v] = clamp(floor((LT - v) * 4096 / (LT * 0.4) + 0.5), 0, 4096)`; skip pixels with `wgt = 0`.
- `e = sum_c |l - raw_c|`, `q = lut2[e]` with the same form using `CT` (384 entries).
- `i13 = ((4096 - q) * wgt + 0x800) >> 12`, `s2 = (((q * l + 0x800) >> 12) * wgt + 0x800) >> 12`,
  `out_c = ((raw_c * (4096 - wgt) + 0x800) >> 12) + s2 + ((blur_c * i13 + 0x800) >> 12)`.

### How each stage was verified

A Windows host runs the real `PakonIMAu.dll` offline with hooks, writing whole-image dumps before and after each EBP
stage (`s0` = CMM output, `s1`..`s4` after each stage, `look` = final) plus the stage structs. `psi24_stage` runs our
stage on the real previous stage and compares with the real next stage, which isolates each stage from upstream error.

| stage | check | result |
|---|---|---|
| Gain & Offset | `psi24_stage go`, real s0 -> real s1 | 100.0 % exact on all 13 frames with data (roll 1 frames 1-4, roll A 11/12/15/17/21, roll B 17/21/23/26) |
| Gamma | our exponent against the DLL's `+0x60` | g2 and the blend exact on all frames; `g1` equals the DLL's to 3 digits on all 8 bright frames of both rolls (0.957, 0.910, 1.041, 1.224, 0.944, 1.291, 1.069, 0.971) |
| Noise Filter | `psi24_stage nf`, real s2 -> real s3 (roll 1, three frames; six low-noise renders, nv 0.019 to 0.249) | every sample exact; `noise_level` equals the DLL's nv to the last bit (six frames) |
| Black Print | `psi24_stage bp` | 100.00 % bit-exact on 8 Base 16 frames (and on roll 1 frames 1, 3, 4) |
| Gamma, per pixel | `psi24_stage gamma` with the real gain, real s1 -> real s2 (roll 1, three frames) | 100.0 % exact |
| whole render | `psi24_probe`, raw to finished picture: roll 1 (two rolls' LUTs, 7 pictures), rolls A and B (16), low-noise renders (6) | all 29 pictures identical, every sample |
| pre-EBP CMM | our image against the real s0, 19 frames on three rolls | byte for byte identical |

Known quirks that were settled and are in the code: the Gamma chroma term is rounded and floored with its own sign per channel, the G&O `lo2` window
is centred (a trailing window was a port bug), the 8-bit knee has one rounding with top 255 (the 12-bit knee rounds
twice and tops out at 4095), the Noise Filter vertical `lp3` is `[1 2 2] / 5`.

### KCDFS: SCP LUT and shifts

`PIKcdfsStartNewRoll(lut, dmin_r, dmin_g, dmin_b)` (dmin from `0x1000d7b0`), `PIKcdfsAddThumbNail` (250 x 375
portrait thumbnails, the OEM's lo-res rect; TLB.dll's weighted lo-res picture, up to 40 frames; other formats than the full frame are still averaged evenly to this size), `PIKcdfsChainLoop(do_scp = 1, pref_flag)` (the flag, TLB.dll's setting at
`+0x4ac` = 1, picks `Preference` mode 5 or 0, which 2.4 treats alike) and
`PIKcdfsGetShift_{R,G,B}` (`0x10001e50/80/b0`, `i16` at `[frame + 0x39c6/c8/ca]`). `ansel/kcdfs.rs` ports this C core;
`pakon-oem/src/kcdfs.rs` runs the original under Unicorn for the parity test (entry points `CiColorCorrectionKcdfs` stages `bStep1` `0x10001940`, `bStep2` `0x10001c20` ->
`SbaCalcFosResults` `0x1022bb20`, `Sba` `0x102286c0`, `SbaBuildSCPLuts` `0x1022b250` or `Preference` `0x1022ad90`).

Behaviour measured on the real DLL (n thumbnails in one roll):
- The LUT and every frame's shift depend on the whole roll composition, and so do the downstream `nv` and the Gamma
  pick (one frame: nv 0.79 in one roll, 3.17 in another). Always use the LUT and shifts of the roll the frame belongs to.
- Every frame in a roll gets its own shift (up to 40 frames per batch). An earlier "D(n)" limit (distinct shifts only for the
  first D(n) positions) was a harness bug: the Windows test script wrote decimal frame indices and the host parsed them as hex,
  so `CiList::get` returned the last frame for indices >= n-1. Not a DLL property.
- Thumbnails: `createAlgData` wants a PORTRAIT image (row stride = `G_GEOMETRY[0]` = short edge) and rotates it itself; `Kcdfs::step1`
  serialises our upright landscape thumbnail rotated 90 deg CCW. The OEM lo-res rect is 250 x 375 (`sba::KCDFS_H/W`). The old
  real-DLL golden `psi24_ref_a` was captured with the stride bug and has been removed; `tests/kcdfs.rs` pins the synthetic roll's shifts instead.
- It is an earlier build of PSI 3's SBA, so the port shares that core. The differences: `kcdfs.su`'s parameters
  (its `fpo` counts from 1550) and no limit on a frame's neutral; sample cells in the picture's proportions (PSI 3
  swaps their height and width); the caller's dmin for every frame; and film format 4 (35 mm negative) where PSI 3
  says unknown. The format picks the pcode's second statistics table (tag `0x0C`, not `0x0B`), other place weights
  (`0x102870d4`) and zones numbered from the opposite corner, and counts tungsten-lit samples in the middle zone.
- dmin matters once thumbnails are unscrambled (stale dmin: MAE 9.6 on the OEM roll; the roll's own base: 1.3).

### High-bit-depth path

`psi24::render_hq` returns `u16` (`v * 257`); `render_hq_f32` returns sRGB on a 0..255 float scale. The exact path is
unchanged and remains the validation reference.

- **Decisions are exact.** The 8-bit chain runs once on a rounded copy (`ebp::hq_params`, `cmm_u8`) and records
  Gain & Offset (`off`, `s`, knee `l2/h2/tl/th/k1/k2`, `p`), the Gamma exponent, the Noise Filter `nv` (measured after
  Gamma) and the Black Print mean (after the Noise Filter). `ebp::hq_apply` then applies the same stages continuously on
  float planes with nothing quantised between them. The float planes enter from `cmm_float`.
- **Analytic loss model** (`HqOptions::loss_model`, default on). A pure float chain sits about +0.5 (R) and +2.3 (G, B)
  levels above the exact chain because the DLL's integer chain floors and truncates. The model subtracts what the C
  code loses; it has no fitted constants:
  - Gamma chroma `u` (negated for R and B, as in the DLL): `(2 v + 3) / 6` adds 1 to a negative `u`, applied as
    `clamp(-u, 0, 1)`, and the `>> 12` takes 0.5 off the product, applied as `0.5 * min(|u|, 1)`;
  - Noise Filter chroma `c1`, `c2` pulled toward 0 by `0.375 * clamp(c1, -1, 1)` and `0.25 * clamp(c2, -1, 1)` before
    the blur (the `/4` and `/2` truncate);
  - after the blurs, with texture weight `wt = min(nv / 0.1, 1)` (flat patches lose nothing): luma loses
    `wt * (1/3 + 15/32 [nv > 0.25])`, chroma loses `wt * (15/32 + 2 k)` with `k = 0.4 / 3/8 / 15/32 / 255/512` for
    `m <= 2 / 3 / 4-5 / >= 6`;
  - the rebuild's `(4u+3)/6`, `(8u+3)/6` add +1 for `u < 0`, applied as `clamp(-u, 0, 1)`, not weighted by `wt`;
  - Gain & Offset and the end of the chain carry no loss term (the stage-1 floor and the knee rounding found no net bias).
  `loss_model: false` gives the pure float chain.
- Tried, worse: fitted per-stage constants (`HQ_LOSS`) tuned on 12 images: roll A 1.292, roll B 1.351, against 1.009 and
  1.069 for the analytic model; weighting the pre-blur truncation terms by `wt` (suite HQ 1.07 / 1.21 against 0.94 / 0.97).
- Unit test `psi24::tests::hq_stays_close_to_the_8bit_path_and_has_no_banding` checks HQ against the exact path and that
  a smooth row has many more distinct 16-bit codes. `golden_hashes_of_synthetic_fields` pins the exact and HQ output
  of three synthetic fields bit for bit; a deliberate change of the maths must update the hashes.

### Current accuracy (MAE against the real DLL, auto Gamma)

| | roll 1 (4 frames) | roll A (8 frames) | roll B (8 frames) |
|---|---|---|---|
| exact path | 0 | 0 | 0 |
| HQ | 0.64 (3 frames) | 0.550 | 0.549 |

The exact path gives the DLL's pictures sample for sample (`tests/psi24_ref.rs`, with `PAKON_PSI24_REF` and
`PAKON_PSI24_FILM`). Before the DLL's
own CMM grid (a 65^3 sampling) and its rounding in EBP it was 0.65 (roll A) and 0.68 (roll B), HQ 0.77 and 0.75. HQ cannot
reach 0: it is not rounded to 8 bit between the stages, which is its purpose. The probe suite was
last run before both (exact 0.60 / 0.71 for M3 / M4, HQ 0.99 / 0.99) and has not been repeated.

Rolls A and B are two held-out scans of the same pictures in different KCDFS rolls (Base 16, 3000 x 2000, one 37-frame
roll and a 25-frame roll with its own LUT and shifts). The probe suite is 21 synthetic probes (flat patches, ramps,
sweeps; M3 = shifts off, M4 = shifts and EBP on). Roll 1 (four frames, 2250 x 1500) was the development set.

### Known residuals

- **No Base 8 (2250 x 1500) capture of the Base 16 film.** Both sizes are exact on their own film (roll 1 is Base 8, rolls
  A and B Base 16), so nothing points to a dependence on size beyond the Gamma edge statistic; the same film at both
  sizes has not been compared.
- **Inputs of the scene balance.** All of the above uses the LUT and shifts of the real KCDFS calls. The thumbnails and dmin
  that PSI 2.4's `TLB.dll` feeds it during a scan have not been captured, so ours are not verified.
- Tried, worse: coordinate descent directly on end-to-end MAE (overfits: 0.65 / 0.61 in sample, 1.44 / 1.88 held out).

### Capture harnesses (Windows, offline, real DLLs; not in this repo)

- `psi24-cmm`: standalone 32-bit harness (`cmm_harness.exe`) calling `kodakcms.dll` `SpEvaluate` on grids `C65`, `C33`,
  off-node `C17off` and 1-D ramps; produced the CMM tables and the cross-check.
- `psi24-ebp-luts` (probes): synthetic probe images (`P1_ramp`, `P2_ramp_Gonly`, `P3a_*` ramps, `P3b_*`/`P3c_*` patches,
  `P3e_original`), each rendered with shifts off (M3) and on (M4) through the real DLL, with the stage dumps. Source of the
  21-probe suite.
- `psi24-film2` (roll A) and `psi24-film2b` (roll B): two rolls scanned at Base 16, every frame 3000 x 2000, with stage
  dumps (`s0`..`s3`, `look`), the roll's `scp_lut.u16`, the KCDFS shifts, and the EBP structs; plus the KCDFS limit
  experiments (section 5).
- A hook host (`oem_host_hooks.cpp`) around `PakonIMAu.dll` records stage buffers and structs; unhooked renders are
  byte-identical.

So the embedded tables cannot be rebuilt from this repo yet: the harness and `kodakcms.dll` (from the PSI 2.4 install,
`System32/kodakcms.dll`, 540 672 bytes, SHA-256 `4cac6899d5b365821733281e5e850bf331ad4bf45189daa17b29bb3347ff8fa8`)
are not committed. `cmm31.u16` and `cmm31_curve.u16` were read from the harness's memory after `SpCombineXforms`, where the
grid is three separate 31^3 u16 planes; found by searching for the grid that solves the captured colours. `cargo run
--release -p pakon-image --example psi24_tables -- <psi24-cmm dir>` checks them, and our arithmetic, against the
captured colours. The harness also runs under Wine and gives the same bytes there.

### Running the tools

All are cargo examples of `pakon-image`: `cargo build --release -p pakon-image --examples`, run from `rust/`.

`psi24_probe <lut.u16> <in.raw> <ref.rgb> <shifts r,g,b | 0> [gamma | auto]`: render a probe or frame from its planar
12-bit `u16` RPD input, with the roll's LUT and the shifts, and print MAE, bias and sample pixels against the real
output. `ref.rgb` is planar 8-bit.
- `PSI24_HQ=1` renders with the HQ path (output quantised to 8 bit for the comparison).
- `PSI24_W`, `PSI24_H` frame size (default 2250 x 1500; 3000 x 2000 for Base 16).
- `PROBE_OUT=<file>` writes our render as planar 8-bit RGB.

`psi24_stage <in.u8> <go | gamma | nf | bp | all> <ref.u8> [out.u8]`: run one EBP stage on a real stage dump and compare
with the next real stage (planar 8-bit; prints MAE, bias, percent exact and stage parameters). `PSI24_W`, `PSI24_H` as above.
- `GFIX=<g>` fixed Gamma exponent for `gamma` (default: the estimator), `P=<p>` the G&O gain `p` it reads (default 1).

`psi24_ref <1.look dir> [auto | uncapped | gamma]`: the four roll-1 frames (`psi0N.raw`, `scp_lut.u16`, `look0N.rgb`)
with their shifts.
- `SHIFTS="r,g,b;r,g,b;..."` replaces the real shifts (for example open-pakon's own KCDFS ones);
  `DSHIFT=r,g,b` adds a constant to every shift; `PSI24_HQ=1` as above.
- The gated integration test `tests/psi24_ref.rs` runs the same frames against `PAKON_PSI24_REF=<1.look dir>`.
- `tests/kcdfs_real.rs` runs the KCDFS port on the thumbnails given to the real DLL on Windows and wants its SCP LUTs and
  shifts exactly (`PAKON_PSI24_KCDFS=<capture dir>`; one real roll of 25 frames, the shifts of 19 of them asked for).
- `tests/psi3_real.rs` does the same for PSI 3 on whole rolls given to the real DLL under Wine: SCP LUTs, shifts,
  flesh results, exposure levels, film bases, CNA's input, Premium's tone curves and aggressiveness, and the finished
  12-bit pictures, all without tolerance (`PAKON_PSI3_REAL=<capture dir>`, one folder in it per roll).

`psi24_tables <psi24-cmm dir>`: checks the embedded Kodak CMM grid and its arithmetic against every colour the CMM
harness captured; exits 1 on any 8-bit difference, or if the float path is more than 0.1 levels from the 16-bit output.

`psi24_decisions_bench <OEM raw>...`: times the decision step stage by stage on real frames and prints the
decisions (`RAYON_NUM_THREADS`, `REPS`, `OFFSETS` = RPD shifts added as the brightness slider does,
`DECISIONS_ONLY=1`). The gated test `tests/psi24_real_decisions.rs` pins those decisions on the OEM roll's
per-frame raws (`PAKON_OEM_RAWS=<dir>`).

`psi24_contrast_probe <lut.u16> <in.raw> <shifts r,g,b>`: where the contrast slider moves a neutral patch,
pivoting before against after the balance.

`psi24_oem_compare <oem raw dir> <tif dir> <repo> <frames>` (a `pakon-roll` example): our KCDFS balance and
render on the OEM's per-frame RPD raws against the OEM's own finals, with the per-channel shift that would close
the gap.

Tests: `cargo test --release -p pakon-image`.

## Fallback path without a NegMatrix [C]

Used when the scanner's EEPROM archive is missing or does not decode, or
`rpd.pf` is missing (`fallback.rs`):

- **`invert_c41`** (the positive, written to the TIFF): `x = clip(raw / Dmin ×
  16383)` per channel (Dmin from `balance::dmin`, which removes the orange
  mask and white-balances) → the density LUT → sRGB encode of `LUT / 16383`
  → ×4 to 16-bit. No crosstalk matrix and no grey world: the
  `_ClientColNegMat` offsets over-subtract G/B in this scale (red cast), and
  grey world strips intentional scene warmth (blue lean). Dmin
  normalisation alone matched OEM reference scans of two rolls.
- **`render_jpeg`** (the JPEG look): the 8-bit positive through the `rpd.pf`
  table, quantised to 8 bits, then per-channel auto-levels between the 0.5
  and 99.7 percentiles, a midtone lift `x^(1/1.5)`, and a soft shoulder
  above 0.85, `x' = k + (1 − k)(1 − e^−(x − k)/(1 − k))`, instead of clipping.
  This feeds `rpd.pf` an sRGB positive, which is not what the profile
  expects; it is a look, not the OEM path.
- B&W: `invert_c41` then Rec. 709 luma.

## Digital ICE (dust and scratch removal)

The scanner captures the IR channel with its own LED, current and exposure
(`WaitForLamp_Ir`, `Current_Ir`, `CcdExposure_Ir`). The OEM applies Digital
ICE through `DMLDICELib.dll` (loaded by `CN_CiDLLDigitalIce`; PSI "Use
Scratch Removal"; settings `IrChannelSavedInPlanarFile`,
`IrCrossTalkFactor`). Dust removal runs on the registered, flat-fielded raw
crop, before rotation and colour.

### The IR plane [C]

`ice::ir_plane`: the IR block of each marker-aligned row, minus the 300
black, times a per-column gain so the calibration's open-gate IR reads 0.9
× 65535; when the scan ran another IR duty than the calibration (slides,
B&W: ~1.2×) the duty ratio is taken out. It is stored with the ribbon as
16-bit. Raws without an IR block (silver B&W) cannot be cleaned.

**Red in the infrared, base F-135** (`ice::take_out_red`, `red_in_ir` in
`pakon-roll`): colour negatives scanned on the base F-135 get the OEM's
`IR −= R / 10` before Digital ICE (`IrCrossTalkFactor`,
[SLIDE_ICE.md](SLIDE_ICE.md)); the F-135+ gets none, as in the OEM.
`PAKON_OEM_IR_CROSSTALK=0` turns it off, and our own dust removal never gets
it. The model is the calibration record's `model`; scans made with releases up
to 1.4.1 have none, and count as a base F-135 when an LED duty is above what
the F-135+'s line period allows (597 at Base 16 + IR, which records from before
2026-10-13 are: they do not name the base). A scan that shows neither is left
alone.

One strip of colour negative on both models (F-135+ serial 17157, 2026-11-25;
F-135 serial 2233, 2026-12-18; 4 frames):

| | F-135+ | F-135 | F-135 corrected |
|---|---|---|---|
| Infrared, brightest against darkest eighth of red | +0.8 to +1.5 % | +6.2 to +11.0 % | +0.6 to +3.8 % |
| Leak DICE measures | 0.5–0.8 % | 4.0–4.2 % | 0.5–1.5 % |
| Its threshold | 2 % | 14 % | 2 % |
| Rebuilt | 1.6–3.4 % | 0.05–0.13 % | 1.2–2.7 % |

DICE measures how much of red's picture is in the infrared (`FUN_10001550`). Over
3.5 % it takes only what blocks 14 % of the infrared for dust, otherwise 2 %.
Uncorrected, DICE took the picture for a strong leak and left hairs, scratches
and small specks in. The correction would harm the F-135+ (−5 to −6 %). The
base's infrared follows a power of red (`R^0.041`, rms 82 of 48000) far better
than a line (rms 489): the film's dyes still absorb some of its infrared, so
its LED is probably nearer visible red [INF]. The OEM's straight line is
therefore only close: some picture stays in, and scattered single pixels in
the negative's dark areas are rebuilt too. The factor fits our scale: red's open
gate reads 64000 as the OEM's does, the infrared's 0.9 of full scale (58982)
against the OEM's 60000 (`FUN_1001f550`).

### OEM Digital ICE [C]

`DMLDICELib.dll` is Applied Science Fiction's "Digital ICE Library (DML
version)" 1.0.0.0. It links the MSVC runtime statically and imports only
KERNEL32. Exports: `DICEVersion`, `DMLDICEBegin(ulong, DICEInfoStaticTag)`,
`DMLDICEProcess(void*, DICEInfoDynamicTag)`, `DMLDICEDefectCount`,
`DMLDICEEnd`. `TLB.dll` (`FUN_10012ca0`) calls `Begin(0x65, static {0x20, 2,
1, 0xe, 2, 0, 0, 0})`, and in `FN_bLoadImageFromBuffer`, when the picture
has IR, before the density LUT: `Process(handle, dynamic {0x30, planes,
width, height, 300, negative = (film type ≠ 2), 0, 0, 0, width − 1, height −
1, 0})`. Errors −1…−9 map to `EC_DICE_*`.

`pakon-image/src/dice.rs` is a port of it, bit for bit: the planes go in as
14-bit R, G, B, IR, `(raw − 300) / 4` (the IR plane `/ 4`); only the pixels
DICE changes are taken back into the 16-bit frame (`v × 4 + 300`).
`pakon-oem/tests/dice_native.rs` compares all four planes with the DLL under
emulation. How it works, on logarithms scaled so that 14 bits stay 14 bits:

1. **The dyes' leak** (`FUN_10001550`): from 8 × 8 blocks (every fourth pixel
   each way in pictures of a million pixels and more), the contrast of each
   4 × 4 quarter against its block in the infrared by that in red, −0.125 to
   0.425 taken, weighted by red's contrast and the brightness: the share `a`
   of red's picture in the infrared. Also the infrared of clean film `m`, the
   mean weighted by the square of the infrared.
2. **Dust** is a pixel whose infrared, freed of the leak
   (`(log IR − a log R) / (1 − a)`), is below `m` by more than a threshold.
   There are two: `a` over 3.5 % (colour negative's dyes) takes what blocks
   14 % (`log 1.1646`); otherwise 2 % (`log 1.02`).
3. **Rebuilding**: a neighbour weighs 1 near `m`, falling to 0 at 60 % of
   clean film, kept within 0.02 and 0.99 (1.0 in pictures up to 1999 wide,
   which take other code). Within two pixels of the edge: the weighted mean of
   the 3 × 3. Inside: the weighted mean of the 5 × 5 without its corners, plus
   the detail of the 3 × 3 against that and of the pixel against the 3 × 3,
   less what of it the infrared shows too (the dust's). Then what the dust
   took is added back: how far the mean infrared is below `m`, times 0.8, or
   with the 2 % threshold 1.3 (2.3 for the faintest). The infrared is rewritten
   to match, and later pixels build on the result, so the order (row by row)
   matters.

**Settings.** The DLL has none for strength: `DMLDICEBegin` refuses any static
values but these (bit depth may also be 12), and `DMLDICEProcess` takes only
the picture, an optional region, and the negative flag, which it ignores. The
two thresholds are the only levels, chosen by the picture. What the OEM
software can set outside the DLL is `IrCrossTalkFactor`
([SLIDE_ICE.md](SLIDE_ICE.md)), which changes the infrared DICE gets, and so
its threshold (above, "The IR plane").

`PAKON_OEM_DICE=0` takes our own dust removal (`ice.rs`) instead.

Measured against our own on the same frames: with dust added to a
real frame, DICE left 766 of 8586 defect pixels (ours 1084); on a clean
roll DICE changed 0.00–0.01% of pixels where ours changed
0.13–0.25%, softening foliage.

**Slides** get dust removal as colour negative does. On five
E-6 rolls (four on the base F-135, one on the F-135+) it rebuilds 0.1–1% of
each frame, the dust. One base F-135 roll rebuilds 9–22%: its blown
highlights, where the IR plane falls ~7%, lose their grain. The cause is
open; the measurements are in [SLIDE_ICE.md](SLIDE_ICE.md).

### Our own dust removal [C]

`pakon-image/src/ice.rs` ports nkscan's `dust.rs` (MIT/Apache-2.0; the
openICE description of Digital ICE as tuned for the Nikon Coolscan LS-5000)
and keeps its constants. The Pakon-specific parts:

- the IR plane above; resolution `dpi = width / (24 mm / 25.4)`: 2117 /
  1587 / 1058 at Base 16 / 8 / 4;
- gate metering `PAKON_METERING = 0.985` (a ~3.5% margin; Nikon's ~2% also
  flagged noise and edges), with the confidence spread over rows too;
- a per-column margin: the first ~40–60 columns of every line have
  amplified, heavy-tailed IR noise (the gate shades the line start: open
  gate 0.26× at column 0, noise 2.6–3.8×, dark tail 3–6×). The margin is
  widened per column by the larger of the calibration's light fall-off
  (`ir_noise_factor`: 0.9 / (open gate / its 90th percentile), ≥ 1) and the
  frame's own dark tail (`ir_tail_factor`: the 0.5th percentile of each
  column's deviation from a 5-row median, relative to the middle of the
  line, median over 15 columns, 1…4). This cut the edge share of rebuilt
  pixels from 15–36% to 7–22% with the middle unchanged;
- rebuilt pixels only rise (the result is the max of the rebuild and the
  original), in a log density domain `D(v) = 65535/16 · log2(v + 1)`.

Measured: the red → IR dye leak is 0.014 on slides and 0.040 on C-41; hairs
and scratches are removed with 0.1–0.5% of pixels rebuilt on colour
negative; on B&W C-41 (XP2, Base 16, 36 frames) 0.31–0.80% per frame, 1–4%
of it in the first 3% of columns, mostly 3–20 px specks that at 1:1 are
grain replaced by grain. The cause of the line-start dark tail is unknown.

## Output

### Per frame [C]

`pakon-roll` `export_frames`, frames in parallel:

1. Crop the cached ribbon at the box (full sensor width).
2. Dust removal on the raw crop (OEM DICE, else native; not for silver B&W).
3. Rotate by the requested multiple of 90° (the app sends 90°), then by
   the frame's own turn and flips from Adjust.
4. Render: slide path, OEM path (with SBA shifts or the roll balance, and
   the adjustments), or the fallback.
5. Write:

| File | Content |
|---|---|
| `frame_NN_raw.tif` | the registered, flat-fielded, dust-cleaned, rotated **negative**, 16-bit linear RGB (black ~300), for inverting in another tool |
| `frame_NN.tif` | the 16-bit positive: sRGB from Kodak's 31³ CMM (PSI 3, smooth float), Kodak's CMM + EBP (PSI 2.4), `romm.pf` (slides), or the `invert_c41` positive (fallback); one channel for B&W |
| `frame_NN.jpg` | 8-bit sRGB, quality 92: on PSI 3 colour renders without auto-black-point or EBP, Kodak's bit-exact 8-bit CMM (`eval_u8`, not `v >> 8` of the TIFF); on PSI 2.4 colour renders and `PAKON_PSI3_EBP=1`, rounded `(v + 128) / 257` of the TIFF; on B&W, auto-black-point, and slides, `v >> 8` of the TIFF; in the fallback, the `render_jpeg` look |
| `thumb_NN.jpg` | every `step`-th pixel so both sides are near 600 px, quality 85 |

The raw scan itself stays as written by the scanner, with its sidecar
`<raw>.json`.

### TIFF [C]

`output::write_tiff16`: uncompressed baseline TIFF, little-endian, 16 bits
per sample, one strip; RGB or grey. With a known DX film, the film name as
`ImageDescription` (270) and an XMP packet (700).

### JPEG [C]

`output::jpeg_bytes` uses the `jpeg-encoder` crate with libjpeg's colour
handling, so the result matches what Pillow/libjpeg produce:

- RGB → YCbCr with libjpeg's 16-bit fixed point (`jccolor.c`):
  `Y = (19595 R + 38470 G + 7471 B + 0x8000) >> 16`; Cb and Cr with
  `+ (128 << 16) + 0x7FFF` rounding.
- 4:2:0 chroma as libjpeg's `h2v2_downsample`: each 2×2 block's average
  with the alternating bias 1, 2, 1, 2 along the row, edges replicated.
  Keeping one sample per block instead (the crate's default) aliases film
  grain into colour noise; with the box filter the exported JPEGs match
  Pillow's error against the TIFF to 0.001 code and its file size within
  0.1% (the one-sample version: 4–8% more error, 8% larger).
- With a known DX film: an APP1 EXIF block (`ImageDescription`,
  `ISOSpeedRatings`) and an APP1 XMP packet (`dc:description`, `dc:subject`,
  `exif:ISOSpeedRatings`).

The bytes differ from libjpeg's; the decoded pixels round-trip.

### Preview, contact sheet, metadata

- **Preview strip** (prescan): the ribbon decimated by `round(width / 500)`,
  rendered with the roll balance (or the roll's mean SBA shift), rotated so
  the roll runs horizontally, JPEG quality 85.
- **Contact sheet** (`output::contact_sheet`): the frame JPEGs tiled 6
  across in cells 480 px on their long side, shaped like most of the roll's
  frames (the median aspect); each frame is Lanczos-3 resized to fit its
  cell with its own shape and centred (a turned frame stands up, a
  panorama stays wide), on a dark background with a "Frame NN" label under
  each; JPEG quality 90.
- **Film metadata** (`film.rs`): the DX product and generation read during
  the scan (the sidecar's `dx`) are looked up in
  `oem/ansel/common/common-ProdCodeTable.dpi` (DX product/generation → ISO,
  with a product-line label per product, revised to 2006). The label is
  title-cased with a few spelling fixes (Illford → Ilford, Fujicolohr →
  Fujicolor, Kodakcolgold → Kodacolor Gold). An unknown code writes
  nothing.

## Colour profiles and tables

Kodak/Pakon data from the OEM install's `Config/ColorCorrection/`, kept in
`profiles/` (see `profiles/README.md`); the OEM DLLs and Ansel data in
`oem/` (see `oem/README.md`). All are used as shipped. The repo keeps only
the files the code reads; the others below are in the OEM install
(`Config/ColorCorrection/`) and at git tag `python-final`.

| File | What it is | Used for |
|---|---|---|
| `rpd.pf` | input profile, 12-bit RPD → Lab (lut16; `RPD_dls_3` + `yellow5`) | PSI 3 negatives and B&W: combined with `unity.pf` × 2 and `srgb.pf` by Kodak's CMM into `assets/psi3_cmm31.u16` + `assets/psi3_cmm31_curve.u16`; also embedded via LittleCMS as `assets/rpd.srgb52.u8` (fallback, live preview, `render_oem`) and read at run time for saturation/tone corrections |
| `romm.pf` | ROMM RGB input profile, matrix/TRC (no lut16 tag) | slides (`CRInputProfile`); embedded as `assets/romm.srgb52.u8` |
| `rpd_24.pf` | PSI 2.4's RPD input profile | PSI 2.4; embedded as `assets/rpd_24.srgb52.u8`, and combined with `srgb.pf` by Kodak's CMM into `assets/cmm31*.u16` (see the PSI 2.4 engine) |
| `ColRevLut1.pf` | device link "Pakon CMY to ROMM12", lut16, 31³ | slides, PosMatrix output → 12-bit ROMM |
| `srgb.pf` (not kept) | sRGB IEC61966-2.1 | the OEM output profile; ours uses LittleCMS's built-in sRGB |
| `satminus03…15.pf`, `satplus03…15.pf` | abstract Lab → Lab | saturation −5…5 |
| `warm_bw_ld0_1_4-5.pf`, `cold_bw.pf`, `sepia_ld0_9_22.pf` | abstract Lab → Lab | B&W tone |
| `unity.pf` (not kept) | Kodak Lab output space | unused |
| `ColRevLutS6.lut` (not kept) | 4096 × 12-bit curve | unused; the OEM loads it but never reads it |
| `_ClientColNegLut.txt` (not kept) | the density curve | provenance of `c41_lut` |
| `_ClientColNegMat.txt` (not kept) | F-235 3×3 + offset matrix | unused |
| `Defaults.ini` (not kept) | per-film slider defaults (all empty) | provenance of the click units |

**The embedded tables.** `pakon-image` links no colour-management library.
The `rpd.pf` and `romm.pf` → sRGB tables are LittleCMS's 8-bit transform
(perceptual intent, built-in sRGB output) sampled on 52³ nodes at 0, 5, …,
255, stored as bytes and divided by 255 at load; they were generated with
Pillow's ImageCms by `rust/tools/tables.py` (at git tag `python-final`) and
must be regenerated if the profiles change. Trilinear lookup weights are in
f64.

**LittleCMS 8-bit vs our float evaluation.** Where the pipeline evaluates a
profile itself (saturation and tone corrections, the `ColRevLut1` link), it
works in float from the ICC tags. `romm.pf` has no lut16 tag, so for slide
saturation and tone it is evaluated through its matrix/TRC, within 0.003 of
the LittleCMS table. The fallback JPEG look runs through the 52³ table where
the Python pipeline ran LittleCMS's 8-bit transform per pixel, so it differs
by a mean 0.43 codes.

## Verification

The Rust pipeline replaced a Python/numpy one (kept at git tag
`python-final`). It repeats numpy's float arithmetic (f32 where numpy stays
f32, f64 where it promotes, numpy's percentile, median and pairwise-sum
rounding; `stats.rs`) and is checked against outputs of the Python pipeline
on a real roll (`pakon-image/tests/golden.rs`, `pakon-oem/tests/dice.rs`,
`pakon-oem/tests/sba.rs`, `pakon-roll/tests/roll.rs`; they need
`PAKON_GOLDEN=DIR` and skip otherwise, since raws are gigabytes).

| Part | Result |
|---|---|
| decode, registration, flat field | bit-exact with Python's 20 black pixels; the pipeline now uses the OEM's 6 |
| OEM colour (LUT before its fraction was cut, NegMatrix, adjustments, unsharp, `rpd.pf` table, grey) | bit-exact |
| Dmin, roll balance | bit-exact |
| slide (exact density, `ColRevLut1`, `romm.pf`, gaps, flare) | bit-exact |
| framing, all formats, both polarities | exact |
| saturation / tone tables, slide adjustments | bit-exact |
| IR plane, our own ICE | bit-exact |
| Digital ICE against the DLL | bit-exact (`pakon-oem/tests/dice_native.rs`) |
| Ansel analyses (SBA, FOS, SCP, flesh, CNA, DRA, ContrastAdjust) and KCDFS against the DLLs | bit-exact (`pakon-oem/tests/native.rs`) |
| fallback `invert_c41` | bit-exact |
| fallback `render_jpeg` | mean 0.43 codes (see above) |
| prescan and export of a whole 36-frame roll (DICE, SBA with FOS and scene film base, adjustments, B&W; no SCP stage) | every TIFF was bit-identical at the time of the port; the export has since moved to the OEM's flat field, LUT, analysis image and CMM, so `pakon-roll/tests/roll.rs` no longer describes it |

Measured speed (Apple M4 Pro): decode of a whole 1.9 GB roll 2.0 s; OEM
render 38 ms per Base 16 frame; our own ICE 0.7 s per frame; SBA roll stage
0.3 s; a 36-frame roll prescans in 8.7 s and exported in 32 s, with Digital ICE
still emulated at 1.9 s per frame. The port takes 0.13–0.25 s per frame (6-core
Intel Core i7-8700B). Memory and frames at once: TECHNICAL.md, "Memory and the
export worker rule".

## Environment switches

| Variable | Effect |
|---|---|
| `PAKON_LINEWIDTH`, `PAKON_IR_LANE` | force the row layout |
| `PAKON_FLAT=0` | no flat field |
| `PAKON_EEPROM_DIR`, `PAKON_DATA` | where the EEPROM archive (NegMatrix, PosMatrix, flat fields) is found |
| `PAKON_OEM_SBA=0` | roll balance instead of the OEM scene balance |
| `PAKON_SBA_DMIN=0` | no scene film base for the SBA |
| `PAKON_OEM_SCP=0` | no OEM SCP stage before the SBA (PSI 3) |
| `PAKON_OEM_CNA=1` | the OEM CNA tone scale after the SBA (PSI 3; a Premium Color Path stage, off in Standard; always on in PSI 3 Premium) |
| `PAKON_OEM_CITRAS=0` | with CNA on: the CNA LUT on each pixel instead of through Citras |
| `PAKON_OEM_DRA=0` | with CNA on: no DRA after it |
| `PAKON_OEM_CONTRAST=0` | with CNA on: no ContrastAdjust slope limits |
| `PAKON_OEM_PFD=0` | with CNA on: high-aggressiveness frames through Citras instead of PFD |
| `PAKON_OEM_FUGC=0` | no OEM FUGC curve near the film base (PSI 3) |
| `PAKON_OEM_FALLOFF=0` | no OEM lens falloff (PSI 3) |
| `PAKON_PSI3_EBP=1` | PSI 2.4's EBP stages on PSI 3's colour render (an experiment; PSI 3 has no EBP for negatives) |
| `PAKON_OEM_IR_CROSSTALK=0` | no red-to-infrared correction before Digital ICE (base F-135) |
| `PAKON_OEM_DICE=0` | our own dust removal instead of the OEM's Digital ICE |
| `PAKON_EXPORT_THREADS` | frames exported at once |

## Open questions

- **Dust in the calibration gate**: detect and repair it automatically (the
  bright-line interpolation, or the OEM's `CLEANING_REQUIRED` test), or
  refuse the calibration.
- **SBA against OEM output**: compared with one TLX roll
  ([OEM_VERIFICATION.md](OEM_VERIFICATION.md)). With TLX's film-base window
  and lo-res weights our base does as well as one fitted to its pictures; per-strip Ansel rolls and the positive mode are not modelled.
- **Ansel mode for B&W**: one `TLB.dll` path gives the balance mode word as
  1 for odd film types and 4 otherwise (so 4 for silver B&W and B&W C-41),
  another maps colour negative and both B&W types to 1/2/3 and positive to
  4. Which call governs B&W is not resolved; ours treats B&W like colour
  negative.
- **Where the OEM goes grey** for B&W, and where it fills the automatic
  halves of the adjustments.
- **F-135+ trilinear leads**: measured leads were implausible on the Plus
  captures; whether its firmware already line-aligns.
- **Line-start IR dark tail**: cause unknown (a dark scan would tell).
- **Film detection**: which light setting has which `DetectFilm_G` and
  `DetectWhite_G`.

## Provenance

The OEM facts come from reverse engineering the original Kodak/Pakon
Windows software for interoperability: Ghidra decompilation of `TLB.dll`
(the F-135 engine), `TLA.dll` / `TLC.dll` and `PakonIMAu.dll`, and
inspection of `Config/ColorCorrection/` and the Ansel data. The Rust ports
of the colour analyses and Digital ICE were written from the decompiled
DLLs to match their behaviour. The OEM binaries the tests check the ports against
(`DMLDICELib.dll`, `PakonIMAu.dll`, and PSI 2.4's under `oem/psi24/`) and
their data are committed unmodified under `oem/`; the
ICC profiles and ColNeg data under `profiles/`. The profiles, the Ansel data
and `PakonIMAu.dll` are © Eastman Kodak Company; `DMLDICELib.dll` is Applied
Science Fiction's.
