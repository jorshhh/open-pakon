//! PSI 3.x: the Kodak Ansel NRA noise reduction and scene balance (with its SCP and flesh stages; `PAKON_OEM_CNA=1` adds each frame's CNA tone scale, a Premium Color Path stage) and PSI 3's `rpd.pf`
//! (followed by PSI 2.4's EBP stages when `PAKON_PSI3_EBP=1`: an experiment, PSI 3 itself runs no EBP on
//! colour negative). Sliders act on the RPD image before the
//! table; the render is the table render. Falls back to the per-model default NegMatrix when no archive is present.

use ndarray::ArrayView3;
use pakon_image::colour::{Adjust, Matrix};
use pakon_image::ebp::{self, Gamma, HqParams};
use pakon_image::psi24;

use super::{render_table, Engine, Rendered, SceneBalance};
use crate::{sba_shifts, Env, ExportRequest, Oem, Picture16Owned, Renderer};

/// `premium`: the Premium Color Path's tone stages too (CNA, DRA, ContrastAdjust, then PFD or AST), as
/// `PAKON_OEM_CNA=1` turns on for plain PSI 3.
pub(crate) struct Psi3 {
    pub premium: bool,
}

impl Engine for Psi3 {
    fn name(&self) -> &'static str {
        if self.premium { "PSI 3 Premium" } else { "PSI 3" }
    }

    fn about(&self) -> &'static str {
        if self.premium {
            "Contrast and range fitted to each frame."
        } else {
            "Scene balance per frame. Same as TLX with Color Correction and Scene Balance on."
        }
    }

    fn rpd_profile(&self) -> &'static str {
        "rpd.pf"
    }

    fn rpd_table(&self) -> &'static [u8] {
        pakon_image::RPD_TABLE_U8
    }

    fn rpd_cmm(&self) -> Option<&'static pakon_image::cmm::Cmm31> {
        Some(pakon_image::cmm::psi3())
    }

    fn generic_neg_matrix(&self, env: &Env) -> Option<Matrix> {
        Some(env.default_neg_matrix())
    }

    fn falloff(&self, env: &Env) -> Option<pakon_image::colour::Falloff> {
        crate::lens_falloff(env)
    }

    fn fugc(&self, env: &Env) -> Option<pakon_image::ansel::fugc::Fugc> {
        crate::film_curve(env)
    }

    fn nra(&self, env: &Env, iso: u32) -> Option<pakon_image::nra::Nra> {
        crate::noise_reduction(env, iso)
    }

    fn balance_on(&self, env: &Env) -> bool {
        env.sba_on()
    }

    fn balance(&self, env: &Env, req: &ExportRequest, crops: &[ArrayView3<u16>], oem: Option<&Oem>, roll: Option<&[ArrayView3<u16>]>) -> SceneBalance {
        let premium;
        let env = if self.premium && !env.cna {
            premium = Env { cna: true, ..env.clone() };
            &premium
        } else {
            env
        };
        match sba_shifts(env, crops, oem, roll, req.sba_dpi.as_deref(), req.scene_dmin) {
            Some(b) => SceneBalance { shifts: Some(b.shifts), frames: Some(b.frames), scp_luts: b.scp, tones: b.tones, aggr: b.aggr },
            None => SceneBalance::default(),
        }
    }

    /// The table render; with `PAKON_PSI3_EBP=1`, PSI 2.4's EBP stages on its colour output (decisions from
    /// the picture rendered, so a shrunk preview's gamma is capped as PSI 2.4's previews are).
    fn render(&self, r: &Renderer, o: &Oem, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>, _decisions: Option<&HqParams>) -> Result<Rendered, String> {
        let (pos, u8s) = render_table(r, o, i, part, adj)?;
        match pos {
            Picture16Owned::Rgb(mut img) if r.psi3_ebp => {
                let (h, w, _) = img.dim();
                let gamma = Gamma::Auto { cap: psi24::GAMMA_CAP };
                ebp::apply_to_srgb16(img.as_slice_mut().ok_or("render not contiguous")?, w, h, gamma);
                let u8s = img.mapv(|v| ((v as u32 + 128) / 257) as u8);
                Ok((Picture16Owned::Rgb(img), u8s))
            }
            pos => Ok((pos, u8s)),
        }
    }
}
