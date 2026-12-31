# Frontier colour engine (FDIA)

How **Frontier** turns a colour-negative Pakon roll into exported 16-bit TIFFs
and 8-bit JPEGs. For how to run, configure and test the crate, see
[rust/crates/pakon-fdia/README.md](../rust/crates/pakon-fdia/README.md); for
the rest of open-pakon's imaging pipeline, see [IMAGING.md](IMAGING.md); for
the file origins in `oem/fdia`, see [oem/README.md](../oem/README.md).

FDIA is the negative-film image engine from Fuji's Frontier scanner software
(SP-3000 / SP-500). The pixel and analysis stages live in
`rust/crates/fdia-core` (plain Rust, no dependencies, no `unsafe`), and
`rust/crates/pakon-fdia` adapts a Pakon roll to FDIA and registers it with
`pakon-roll` for colour negatives (slides and B&W keep their own paths).

In plain words: the scan is turned into the density values a Frontier scanner
would give. FDIA then looks at the whole roll once, deciding each frame's
colour balance, exposure and contrast, with help from a scene classifier and a
face detector. It then renders each frame through a chain of tone curves,
local contrast (Hyper Tone), sharpening and Fuji's colour tables. The Adjust
page's sliders act as a Frontier operator's density and colour keys.

## Overview

The pipeline has three parts: a **Pakon front end** (ours), **roll-wide
analysis** (FDIA), and **per-frame rendering** (FDIA).

```
16-bit flat-fielded Pakon ribbon (full roll, upright crops)
  │
  ├── 1. Front end (pakon-fdia + fdia-core::light / input_codes / post_input)
  │      linearise ─► film base & roll light ─► per-unit 3×3 M_U
  │                ─► 12-bit density codes (512 / D) ─► NegaInput 3×3 + gain
  │
  ├── 2. Roll analysis (once per roll, on ~375 px and ~800 px downscales)
  │      quincunx lattice ─► FILM_END (colour balance) ─► CONTRAST & DENSITY
  │      class stage + skin/cascade face detector ─► SetBaseDensity / UNDER_OVER
  │
  └── 3. Per-frame render (fdia: 16-bit smooth float; fdia8: 8-bit integer ref)
         1D setup chain (FILM_END · GRAY_BALANCE · UNDER_OVER · DENSITY · DCMY
                         · CONTRAST · CONTRAST_KEY · 12→10 bit)
         ─► HYPER_TONE (auto + manual) ─► Hyper-Sharpness (YMIX)
         ─► STDTONE ─► CHROMA (saturation) ─► COLOR3D (32³) ─► OUT (33³) ─► sRGB
```

| Stage | What it does | Code |
|---|---|---|
| Ribbon & film base | Dark-subtracted linear scale, open-gate guard, clear-leader or p99.9 film base | `pakon-fdia/src/roll.rs`, `fdia-core/src/light.rs` |
| Per-unit colour map | Maps any F-135 / F-135+ unit onto the reference unit via its EEPROM `NegMatrix` Jacobian | `pakon-fdia/src/unit.rs` |
| Density codes & `NegaInput` | `-log10(lin / white)` about base through `M_U` at 512 codes/D, then Fuji's 3×3 `NegaInput` + gains | `fdia-core/src/input_codes.rs`, `post_input.rs` |
| Roll balance & contrast | Quincunx analysis lattice, pooled-roll `FILM_END` neutral regression, `t-3..t+3` `CONTRAST` blend | `fdia-core/src/analysis.rs`, `units.rs` |
| Class stage & faces | Subject/scene classifier, skin mask, image pyramid, cascade + verifier face detector | `fdia-core/src/class_own/`, `face_path.rs`, `face_roll.rs`, `cascade.rs`, `verify.rs`, `search.rs` |
| Exposure & under/over | `SetBaseDensity` prior (`FILM_END` / `GRAY_BALANCE` trim), `UNDER_OVER` LUT, one-pass `DENSITY` | `fdia-core/src/uo_prior.rs`, `uo_comp.rs`, `underover.rs` |
| 1D setup chain | Composes all pointwise 12-bit units and operator DCMY / contrast keys into one table per channel | `fdia-core/src/tables.rs`, `float_tables.rs`, `chain.rs`, `chain_float.rs` |
| Hyper Tone | Zero-phase 1-pole IIR luminance blur + split signed tone table (auto + manual Highlights/Shadows) | `fdia-core/src/ht_block.rs`, `ht_flags.rs`, `hypertone.rs`, `hypertone_float.rs` |
| Hyper-Sharpness | Directional edge-classified YMIX sharpening (levels 0–3 from Adjust) | `fdia-core/src/sharp.rs`, `sharp_float.rs` |
| Finishing & 3D LUTs | `STDTONE`, 10-bit `CHROMA` saturation matrix, `COLOR3D` 32³ cube, `OUT` 33³ cube to sRGB | `fdia-core/src/cube.rs`, `cube_float.rs`, `finish_float.rs`, `render8.rs`, `render16.rs` |

All Fuji data lives in `oem/fdia/` and is loaded and SHA-256-checked at run
time (`pakon-fdia/src/assets.rs`). Nothing is compiled into `fdia-core`, so
open-pakon builds without `oem/fdia`.

### Fuji's names

| Name | What it is |
|---|---|
| `NegaInput` | Fuji's input matrix (3×3 + gains) from scanner density to FDIA's working density |
| `FILM_END` | Each frame's colour-balance curves, from the neutral points FDIA finds in it |
| `GRAY_BALANCE` | A grey-balance trim from Fuji's auto white balance (`NegaAwb`) |
| `DENSITY`, `CONTRAST` | Each frame's automatic exposure and contrast corrections |
| `UNDER_OVER` | The correction for under- and over-exposed negatives (**Under / over** on Adjust) |
| `SetBaseDensity` | The film base FDIA measures density from |
| `DCMY`, `CONTRAST_KEY` | The operator's density, C/M/Y and contrast keys (Adjust's sliders) |
| `HYPER_TONE` | Local contrast: evens out highlights and shadows using a blurred luminance (**Highlights** / **Shadows** on Adjust) |
| Hyper-Sharpness, `YMIX` | FDIA's sharpening |
| `STDTONE`, `CHROMA` | The standard tone curve and saturation |
| `COLOR3D`, `OUT` | 3D colour tables: Fuji's colour, then the conversion to sRGB |
| Class stage | Fuji's scene and subject classifier; with the face detector it weights the exposure |
| Quincunx lattice | The checkerboard grid of samples FDIA analyses a frame on |
| `d3500`, RPD | Kodak's units: `d3500 = 3500·log10(16383 / x)` is the density the EEPROM `NegMatrix` takes, and RPD (12-bit printing density) is what it gives |

## 1. Front end: Pakon scan to FDIA density codes

FDIA expects 12-bit optical density codes from a Frontier scanner (512 codes
per 1.0 D, 0..4095) followed by Fuji's `NegaInput` matrix (`nega_k_old.i64`,
fixed-point `× 8192`) and per-channel gains (`1.108, 1.053, 0.893`).

1. **Linearisation (`roll.rs`):** 16-bit flat-fielded ribbon samples have
   `RAW_BLACK = 300` subtracted and map onto the 14-bit linear scale
   (`(v - 300) / 65535`, matching TLX `.raw` files up to a per-channel gain
   that the roll's white level cancels).
2. **Roll film base (`light.rs`, `roll.rs`):** By default, the roll's brightest
   clear film comes from the clear leader measured during prescan
   (`EngineCtx::leader`), validated against open gate (`>= 0.9 × GATE_LIN`)
   and against the frames' own 99.9th percentiles so fogged or light-struck
   leaders are rejected. When no valid leader is present—including rolls with a
   short leader or where framing places pictures on the leader, leaving under
   2 mm of clear film before the first picture—the frames' open-gate-guarded
   99.9th percentile is used instead. `roll_light` chooses a
   per-roll `white` so that clear film lands at the generic C-41 base
   `[0.25, 0.65, 0.95]` D.
3. **Per-unit input matrix (`unit.rs`):** For each pixel:
   ```
   d  = -log10(lin / white)
   d' = base_d + M_U · (d - base_d)
   code = 512 · d'
   ```
   The base matrix `M` (`matrix_pakon_pc.f64`) was fitted on one reference
   F-135+ unit. Because Pakon units differ in their LED spectra and sensor
   gains (captured by each unit's 3×10 quadratic EEPROM `NegMatrix`), another
   unit `U` gets:
   ```
   M_U = M · J_ref(D_MID)⁻¹ · J_U(D_MID)
   ```
   where `J(D_MID)` is the 3×3 Jacobian of `NegMatrix` at a typical C-41
   midtone (`D_MID = [3570, 3369, 3217]` in `d3500` units). Only the
   reference unit's 3×3 Jacobian ships (`oem/fdia/unit_ref_jacobian.f64`), not
   its `NegMatrix`. On the reference unit `M_U == M` exactly; on other units
   linearising at fixed `D_MID` agrees with an exact midtone solve to
   `<= 0.006` in matrix entries, and constant offsets cancel through
   `roll_light`. When no EEPROM archive is available, `M` is used unchanged.

## 2. Roll analysis

`pakon-roll` hands `pakon-fdia` every frame the prescan found (with any edited
export crop replacing its roll frame), turned upright. Analysis runs once per
roll, so exporting one frame gives the exact same colour and exposure as
exporting the whole roll.

Each frame is area-downscaled three ways: ~1500 px for the film base, ~800 px
for the Hyper Tone statistics, and ~375 px for the analysis, class stage and
face detector. The images are converted through `density_codes` and
`NegaInput`, and the analysis image is thinned to FDIA's quincunx lattice
(`units::lattice`, ~84×56 samples).

1. **`FILM_END` (colour balance):** Per-frame neutral-point regression pooled
   across the roll, with flat-frame rejection and roll-size gain clamping,
   producing a 3×4096 colour-balance table per frame.
2. **Class stage & face detector (`class_own/`, `face_roll.rs`):** Runs Fuji's
   scene/subject classifier and skin-tone + cascade + patch-verifier face
   detector on the ~375 px image. Face boxes feed both the class weights and
   the exposure estimator (toggleable via **Face detector** on Adjust).
3. **`SetBaseDensity` & `UNDER_OVER` (`uo_prior.rs`, `uo_comp.rs`):**
   Computes each frame's density above the roll's film base (`exposure_words`),
   applies Fuji's `SetBaseDensity` prior (pre-mask shift and `NegaAwb`
   `GRAY_BALANCE` trim), builds the per-frame `UNDER_OVER` tone curve for the
   selected strength (**Off / Weak / Normal / Strong**, Normal by default), and
   re-evaluates `CONTRAST` and `DENSITY` on the compensated frame.
4. **Roll smoothing:** `CONTRAST` and `DENSITY` are blended across
   neighbouring frames (`t-3..t+3`) weighted by histogram similarity, so
   adjacent frames of the same scene stay consistent.

## 3. Rendering: 16-bit smooth float (`fdia`) vs 8-bit integer (`fdia8`)

Two engines are registered:

- **`fdia` ("Frontier", shown on Adjust):** Uses `fdia_core::render16`, a
  floating-point port of the exact same stages. It skips the 12-bit input
  quantisation (`density_codes_exact` / `post_input_f32`), dequantises and
  smooths the 1D LUTs (`FILM_END`, `STDTONE`, and the Hyper Tone table, width
  9), evaluates the 1D chain in `f32`, and performs floating-point trilinear
  interpolation in `COLOR3D` and `OUT`. The output is converted to 16-bit TIFF
  via `round(clamp(x, 0, 255) * 257)` (`render16::to_uint16`) and rounded to
  8-bit for JPEGs and previews. This avoids 8-bit posterisation in skies and
  gradients while keeping the same colour and tone as FDIA.
- **`fdia8` (hidden, `PAKON_ENGINE=fdia8`):** Uses `fdia_core::render8`, the
  bit-exact integer port of FDIA's 8-bit path (`c3d_i`, `out_i`, integer
  12-bit/10-bit tables, integer IIR and YMIX). It is kept as a regression and
  parity reference and becomes available when a bundle carrying the optional
  `c3d_i.*` / `out_i.*` integer cubes is supplied (not shipped in `oem/fdia/`).

In both paths, **Hyper Tone** runs a zero-phase 1-pole IIR blur (pole `0.75`)
on 10-bit luminance to build a local-contrast offset from the auto table
(plus any **Highlights** / **Shadows** manual table, followed by Fuji's
monotone pass), and **Hyper-Sharpness** runs FDIA's directional YMIX
sharpening on row bands with a 16-row halo so multi-threaded preview renders
are bit-identical to single-threaded ones.

On Adjust, `FdiaRoll` caches the post-`NegaInput` preview buffer (LRU of 3,
keyed by frame and crop pixel hash) and the roll-wide analysis, so dragging
colour, density, contrast, saturation, Highlights/Shadows or sharpening
re-runs only the fast tail stages.

## 4. Port choices vs stock FDIA

A few deliberate choices bridge Fuji's SP-3000 engine to Pakon scans:

- **Linear scan density, not Kodak RPD:** the first plan was to feed FDIA
  the 12-bit Kodak RPD that PSI 3 and PSI 2.4 use, made through each unit's
  EEPROM `NegMatrix`. It scored worse: with the input matrix refitted fairly,
  3.46 against 3.33 mean a\*b\* on 7 rolls against a reference render.

  The reason is `NegMatrix`'s squared and cross terms. Their coefficients look
  negligible (~10⁻⁵, against ~0.3 for the linear ones, and easy to read as
  ≈ 0), but they multiply densities in the thousands (`d3500`
  ~1500–4500), so their slope, `2 · coeff · d3500`, is ~0.1–0.2. On F-135+
  units, Blue's `G²`, `B²` and `GB` terms add roughly
  `+2.6×10⁻⁵ · (B − G)²`: up to ~24 RPD codes on dense negatives. Blue's
  crosstalk from Green (`dB/dG`) goes from about −0.11 on thin film
  (Superia 200) to −0.19 on Portra 400 and −0.23 on dense film.

  For PSI that curve is wanted: it is Kodak's calibration into printing
  density, which `rpd.pf` and Kodak's tables expect. FDIA expects linear
  scanner density (`NegaInput` is a plain 3×3 + gains), and no fixed 3×3 can
  undo a curve that changes with the film stock. RPD also clips at 0..4095,
  and, being curved, changes when pixels are averaged for the smaller
  analysis images. So the front end stays linear. `M_U` (section 1) carries
  each unit's calibration as the ratio of `NegMatrix`'s slopes at one
  midtone, needs only the reference unit's 3×3 slope matrix in the bundle,
  and comes within ~0.02–0.05 a\*b\* of an exact nonlinear bridge (in a
  simulation that assumes the EEPROM describes how the units differ).
- **Input matrix & fit (`pakon-pc-oni` / `pconi_base`):** FDIA has no Pakon
  profile. `matrix_pakon_pc.f64` scales a Pakon density matrix to match
  SP-3000 contrast above film base; `fit_pconi_base.json` keeps the front-end
  matrix and input-contrast pivot at identity and adds a per-channel residual
  tone (`x[10]`–`x[13]`) and colour matrix (`x[14]`–`x[19]`) after the chain, a
  `CONTRAST` gain (`x[21]`, `x[22]`, capped at `1.15`) and the exposure strength
  (`x[9]`, below).
- **One-pass asymmetric exposure (`s_dark = 1.0`, `s_bright = 0.60`):** Stock
  FDIA's full brightening correction tends to clip highlights on Pakon scans.
  `pconi_base` applies FDIA's `DENSITY` correction at `1.0` when darkening a
  frame and `0.60` when brightening one. Fuji's unmodified full correction is
  preserved in code as `Fit::fuji_exposure()`.
- **Open-gate film base (`PAKON_FDIA_OPEN_GATE`, off by default):** Because
  `matrix_pakon_pc.f64` matches contrast above base rather than absolute
  open-gate density, measuring absolute base from LED duty ratios places the
  base ~80–130 codes above Fuji's fixed `img8::WHITE = [130, 350, 423]`
  (shifting the face detector, `NegaAwb` and exposure floors), whereas the
  default generic C-41 base + clear leader keeps true above-base density while
  anchoring clear film near `[167, 371, 422]`. See `pakon-fdia/README.md` for
  details.
- **Adjust slider scaling (`engine.rs`):** Open-pakon's colour and brightness
  clicks (`0.0256 D` per click of 25) are mapped directly into FDIA's density
  key (`0.0682 D/press`) and C/M/Y keys (`0.0364 D/press`) so one click feels
  consistent across engines; contrast maps `1.25%` per click to `CONTRAST_KEY`
  (`1%/unit`); saturation maps step for step (`-5..+5`); sharpening maps
  `0 / 67 / 133 / 200` to Hyper-Sharpness `0..3`.

## 5. Limits

- The fit was made on one F-135+ unit and 7 rolls. Other units depend on the
  EEPROM mapping (`M_U`), which has been checked on one other unit (an F-135)
  so far.
- Frontier is for colour negatives only; slides and B&W keep their own paths.
- Frontier takes a unit's colour matrices from the EEPROM archive on the
  computer, not from the scan's `<raw>.json`, so a roll opened on
  a computer without its unit's archive doesn't get its own unit's colour.
- The open-gate film base is off (section 4).
- Exposure follows the port's fit (0.60 where it brightens), not Fuji's own
  full correction (section 4).

## 6. Verification

- **Stage parity:** Every stage in `fdia-core` was ported from FDIA's DLLs
  and checked bit for bit against the port's Python reference implementation,
  which is kept outside this repository (65 unit tests in `fdia-core`).
- **End-to-end roll parity (`pakon-fdia/tests/parity.rs`):** Checked on 24
  cases across two 12-frame rolls (16-bit and 8-bit output plus roll light,
  class stage, face counts, under/over intermediates and Hyper Tone): 0
  values differ on any frame.
- **Determinism & caching (`pakon-fdia/src/engine.rs`):** Unit tests verify
  that 4-worker banded previews are bit-identical to 1-worker renders, cached
  previews match uncached renders across every slider, fused `u16` LUT renders
  match float-linear renders, and subset exports match full-roll exports
  byte-for-byte.
