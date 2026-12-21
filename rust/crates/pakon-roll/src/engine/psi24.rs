//! PSI 2.4: the KCDFS scene balance and its SCP LUTs, PSI 2.4's `rpd_24.pf` through Kodak's CMM, then the
//! EBP stages (Gain & Offset, Gamma, Noise Filter, Black Print) on float planes. The sliders' offsets go in
//! before EBP, so its decisions move with them; contrast acts after EBP, saturation and tone on the finished
//! sRGB. B&W skips EBP: the table render with the KCDFS LUTs. Renders without the unit's archive through the
//! generic `_ClientColNegMat.txt` matrix (`docs/IMAGING.md`).

use ndarray::{Array3, ArrayView3};
use pakon_image::colour::{self, Adjust, Matrix, Tone};
use pakon_image::ebp::{Gamma, HqParams};
use pakon_image::{adjust, psi24};
use pakon_oem::{kcdfs, sba};

use super::{render_table, Engine, Rendered, SceneBalance};
use crate::{Env, ExportRequest, Oem, Picture16Owned, Renderer};

pub(crate) struct Psi24;

/// The automatic gamma, as the OEM 2.4 software sets it.
const GAMMA: Gamma = Gamma::Auto { cap: psi24::GAMMA_CAP };

impl Engine for Psi24 {
    fn name(&self) -> &'static str {
        "PSI 2.4"
    }

    fn about(&self) -> &'static str {
        "Better for non traditional rolls like Phoenix or expired film."
    }

    fn rpd_profile(&self) -> &'static str {
        "rpd_24.pf"
    }

    fn rpd_table(&self) -> &'static [u8] {
        pakon_image::RPD24_TABLE_U8
    }

    fn generic_neg_matrix(&self) -> Option<Matrix> {
        Some(colour::psi24_neg_matrix_default())
    }

    fn balance_on(&self, env: &Env) -> bool {
        env.kcdfs_on()
    }

    /// KCDFS only, as the OEM 2.4 software does: no Ansel SBA in its place.
    fn balance(&self, env: &Env, req: &ExportRequest, crops: &[ArrayView3<u16>], oem: Option<&Oem>, roll: Option<&[ArrayView3<u16>]>) -> SceneBalance {
        if let Some(res) = kcdfs_balance(env, crops, oem, roll, req.scene_dmin) {
            return SceneBalance { shifts: Some(res.shifts), scp_luts: res.scp_luts, tones: None, aggr: None };
        }
        if oem.is_some() && !crops.is_empty() {
            static WARN: std::sync::Once = std::sync::Once::new();
            let instead = if req.rpd_balance.is_some() { "the prescan roll balance only" } else { "no scene balance" };
            WARN.call_once(|| eprintln!("WARNING: PSI 2.4 KCDFS did not run (oem/psi24/ missing, OEM SBA off, or it failed); using {instead}"));
        }
        SceneBalance::default()
    }

    fn render(&self, r: &Renderer, o: &Oem, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>, decisions: Option<&HqParams>) -> Result<Rendered, String> {
        if r.grey {
            return render_table(r, o, i, part, adj);
        }
        // The Kodak CMM (a sampled 65^3 RPD -> sRGB table) then the EBP stages on float planes
        // (`render_hq`), so the 16-bit output has no banding.
        let field = self.field(r, o, i, part, adj).unwrap_or_default();
        let opts = pakon_image::ebp::HqOptions { noise_filter: r.ebp_noise, ..Default::default() };
        let mut img = match decisions {
            Some(d) => psi24::render_hq_given_with(&field, d, opts),
            None => psi24::render_hq_with(&field, GAMMA, opts).0,
        };
        drop(field);
        psi24::apply_contrast(&mut img, adj.map_or(0, |a| a.contrast));
        if let Some(a) = adj.filter(|a| a.saturation != 0 || a.tone != Tone::None) {
            let t = r.srgb_table_for(a)?;
            adjust::apply_srgb_table(&mut img, t.as_ref());
        }
        // the float render is `round(f * 257)`: round back with `(v + 128) / 257` (`>> 8` would shift up to
        // half a level)
        let u8s: Array3<u8> = match img.as_slice() {
            Some(sl) => {
                use rayon::prelude::*;
                let data: Vec<u8> = sl.par_iter().map(|&v| ((v as u32 + 128) / 257) as u8).collect();
                Array3::from_shape_vec(img.dim(), data).expect("shape matches")
            }
            None => img.mapv(|v| ((v as u32 + 128) / 257) as u8),
        };
        Ok((Picture16Owned::Rgb(img), u8s))
    }

    fn has_decisions(&self, grey: bool) -> bool {
        !grey
    }

    /// The RPD field EBP runs on: density, NegMatrix, the smoothed SCP LUTs, the KCDFS shift and the sliders'
    /// offsets. Contrast is left out: it acts after EBP (Gain & Offset would absorb it here).
    fn field(&self, r: &Renderer, o: &Oem, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>) -> Option<Vec<Vec<f32>>> {
        let adj = adj.map(|a| Adjust { contrast: 0, ..*a });
        Some(colour::rpd_field(part, &o.negmat, &o.lut, r.scp_smooth.as_deref(), r.balance_of(i).as_ref(), adj.as_ref()))
    }

    /// The offsets are the last step of the field, added while the CMM reads it, so this gives the same
    /// decisions bit for bit as a field made with them, without a shifted copy.
    fn decisions_from(&self, base: &[Vec<f32>], adj: Option<&Adjust>) -> Option<HqParams> {
        Some(psi24::hq_decisions_shifted(base, adj.map(|a| a.offsets()), GAMMA))
    }
}

/// KCDFS per-frame RPD shifts and roll SCP LUTs; None when `oem/psi24/` is absent or it fails (PSI 2.4 then
/// has no scene balance: the OEM 2.4 software has no other).
fn kcdfs_balance(env: &Env, crops: &[ArrayView3<u16>], oem: Option<&Oem>, roll: Option<&[ArrayView3<u16>]>, dmin: Option<[i64; 3]>) -> Option<kcdfs::KcdfsRollResult> {
    let oem = oem?;
    if crops.is_empty() || !env.kcdfs_on() {
        return None;
    }
    let run = || -> Result<kcdfs::KcdfsRollResult, String> {
        let (imgs, roll) = crate::analysis_images_dedup(crops, roll, |c| sba::analysis_image_sized(c, &oem.negmat, &oem.lut, sba::KCDFS_H, sba::KCDFS_W));
        kcdfs::roll_balance_against(&kcdfs::default_dll(&env.repo), &kcdfs::kcdfs_dir(&env.repo), &imgs, roll.as_deref(), dmin, true)
    };
    match run() {
        Ok(res) => Some(res),
        Err(e) => {
            eprintln!("OEM KCDFS failed: {e}");
            None
        }
    }
}
