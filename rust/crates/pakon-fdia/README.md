# pakon-fdia

FDIA, the negative engine of Fuji's Frontier scanners (the FDIA software that drives the SP-3000 / SP-500 line), as a
colour engine for open-pakon. It shows on the Adjust page as **Frontier**, beside PSI 3 and PSI 2.4, for colour
negatives.

For how the pipeline works and the choices behind it, see [docs/FDIA.md](../../../docs/FDIA.md).

## What is in it, and where it comes from
- **`rust/crates/fdia-core`**: FDIA's pixel stages in plain Rust (no dependencies, no `unsafe`): the per-frame
  analysis and auto balance, the class stage and face detector, under/over compensation, Hyper Tone, Hyper-Sharpness,
  the colour cubes, and the 8- and 16-bit renders. It is a copy of the Rust core of fdia-port, a separate port made
  **from the disassembly of FDIA's Windows DLLs** (FdiaSetup.dll and friends). There a Python implementation is the
  reference, and every stage was checked bit for bit against it and against FDIA's own output. The face cascade was
  converted from FDIA's machine code. Comments name the Python stage and the DLL function (`FUN_…`) each part comes
  from.
- **`oem/fdia`**: the Fuji data the stages read (see [`oem/README.md`](../../../oem/README.md)): FDIA's own parameter
  files and tables as the DLLs hold them, the face cascade, and a few files made by the port (the colour cubes in the
  form the renders read, the Pakon input matrices and the fitted settings). Each file is checked against
  `manifest.json` / `manifest_uo.json` (size, sha256) when it is loaded. Nothing is compiled in: fdia-core takes all
  Fuji data from its caller, so open-pakon builds without `oem/fdia`.
- **This crate**: the glue. It reads the bundle (`assets`), maps a Pakon unit's colour to the one FDIA's matrix was
  fitted on (`unit`), runs a roll through fdia-core (`roll`) and offers it to pakon-roll as an engine (`engine`).

FDIA is meant for Fuji's own scanners, so a Pakon scan needs an input matrix FDIA never had. It was fitted on one
unit's scans (the reference unit) against reference renders; other units get it through their own EEPROM NegMatrix
(`M_U = M · J_ref(d_mid)⁻¹ · J_U(d_mid)`, `unit.rs`), so the same roll comes out alike on different units. Only the
reference's 3×3 Jacobian ships (`oem/fdia/unit_ref_jacobian.f64`), not its NegMatrix.

## How it runs
`pakon_web::App::new` calls `pakon_fdia::engine::register(root)`, so the window app and `pakon_web` both offer it; the
engine registry in `pakon_roll::engine` is engine-neutral (`examples/engine_demo.rs` in pakon-web shows the API). The
bundle is read from `PAKON_FDIA_DIR`, else `<root>/oem/fdia` (the packaged apps copy `oem/` beside the page), else the
checkout's `oem/fdia`. Without a bundle the page does not offer it and nothing else changes.

Two engines are registered: `fdia` ("Frontier", render16, smooth float) and `fdia8` (render8, FDIA's bit-exact 8-bit
integer path; not on the page, see "For checks").

Colour negatives only; slides and B&W keep their paths. The roll analysis runs over the whole roll the prescan found
(each exported or adjusted box in place of the roll frame it sits on), so a frame renders the same whether one frame or
all are exported. The input matrix follows the EEPROM archive pakon-roll gives the roll; with none, FDIA uses its matrix as fitted,
with no per-unit correction.

### Adjust page
The shared sliders map to FDIA's keys, matched in density to open-pakon's clicks: brightness `d = -b/25 · 0.0256/0.0682`,
colour `c|m|y = -r|g|b/25 · 0.0256/0.0364`, contrast `ck = contrast/20`, saturation one step each, sharpening
0/67/133/200 → Hyper-Sharpness 0..3; no tone. FDIA's own controls (`Adjust::extra` slots in `engine.rs`, 0 the default):
- **Highlights / Shadows** (slots 0, 1): FDIA's manual Hyper Tone.
- Hyper Tone mode (slot 2): hidden; the page always sends Auto. As fitted and Off are for examples and checks.
- **Face detector** (slot 3): a tick box, on by default.
- **Under / over** (slot 4): Off / Weak / Normal / Strong, Normal the default.

### Profile and switches
- Profile `pakon-pc-oni`: `matrix_pakon_pc.f64` (FDIA's Pakon matrix with its rows scaled 1.24 / 1.37 / 1.32), FDIA's
  older NegaInput (`nega_k_old.i64`) and fit `pconi_base`. A bundle that lacks one of them fails the roll with the
  missing file's name rather than switching look.
- Exposure: `pconi_base` applies FDIA's DENSITY correction in full where it darkens a frame and at 0.60 where it
  brightens one (in full it blows out bright frames); the 0.60 is the port's choice, not Fuji's. Fuji's own exposure
  is kept in the code as a reference, not on the page: `Fit::fuji_exposure()`.
- `PAKON_FDIA_OPEN_GATE=1` (off by default): take the film base from the scan's LED duty ratio (`scan_duties /
  cal_duties` in the raw's flat field) instead of the generic C-41 base `0.25 / 0.65 / 0.95 D`. Falls back to the
  C-41 base when the duties are missing (PakonScan, TLX, slides) or outside FDIA's base windows.

  It is how a Frontier gets the film base, against an open gate, but it is off. Our Pakon input matrix was fitted to
  match the Frontier's contrast above the base, not its absolute density, so open gate lands the base well above where
  Fuji expects it (about `[257, 431, 533]` codes against Fuji's `[130, 350, 423]`), while the default keeps it close
  (about `[167, 371, 422]`). Most of FDIA works on density above the base and doesn't see the difference. But the face
  detector subtracts Fuji's fixed white level (`img8::WHITE`), and the auto white balance and exposure checks use
  absolute levels, so with open gate they get shifted data. Using it properly would mean giving those parts the
  measured base, or refitting the matrix for absolute density, and then checking the fit. On a test roll it scored
  about the same as the default (a\*b\* 8.18 against 7.98).

### For checks
These are for comparing against the reference and testing, not for everyday use:
- `fdia8`: the 8-bit integer engine, by id only (`PAKON_ENGINE=fdia8`, scripts and `examples/export.rs`); requires a bundle with the optional `c3d_i.*` / `out_i.*` integer cubes (`PAKON_FDIA_DIR`), which are omitted from the shipped `oem/fdia/`.
- `PAKON_FDIA_BASE_MODE=0|1`: FDIA's "SetBaseDensity" mode, on by default: the base-gated paths (FILM_END prior, base
  words, CONTRAST on q1, the AWB trim) run even with under/over off.
- `PAKON_FDIA_LEADER=0`: don't take the film base from the clear leader the prescan measured. Light-struck, open-gate
  or dark leaders are rejected anyway (logged), and the frames' own base is used.
- `PAKON_FDIA_RECIPE=old`, `PAKON_FDIA_CLASS=0`: FDIA's older analysis recipe, and the class stage off.

## Examples and tests
    cargo test -p fdia-core -p pakon-fdia
    cargo run --release -p pakon-fdia --example export -- RAW OUT [fdia|fdia8] [N]   # prescan, export N frames, Adjust previews
    cargo run --release -p pakon-fdia --example measure -- RAW WORK                  # open-gate pixels and the leader base on a scan

`tests/parity.rs` compares a roll frame by frame against fdia-port's renders of the same TLX raws (16-bit and 8-bit
output and the intermediates: roll light, class stage, faces, under/over, Hyper Tone). Those reference renders are not
in the repo; with `PAKON_FDIA_PARITY=<case dir>` unset the test is skipped. On the 24 cases it was built with (two
12-frame rolls), no value differs.
