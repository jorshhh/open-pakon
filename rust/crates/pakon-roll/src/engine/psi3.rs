//! PSI 3.x: the Kodak Ansel scene balance and PSI 3's `rpd.pf`. Sliders act on the RPD image before the
//! table; the render is the table render. Needs the unit's EEPROM archive.

use ndarray::ArrayView3;
use pakon_image::colour::Adjust;
use pakon_image::ebp::HqParams;

use super::{render_table, Engine, Rendered, SceneBalance};
use crate::{sba_shifts, Env, ExportRequest, Oem, Renderer};

pub(crate) struct Psi3;

impl Engine for Psi3 {
    fn name(&self) -> &'static str {
        "PSI 3"
    }

    fn about(&self) -> &'static str {
        "Kodak Ansel colour and scene balance (default)."
    }

    fn rpd_profile(&self) -> &'static str {
        "rpd.pf"
    }

    fn rpd_table(&self) -> &'static [u8] {
        pakon_image::RPD_TABLE_U8
    }

    fn balance_on(&self, env: &Env) -> bool {
        env.sba_on()
    }

    fn balance(&self, env: &Env, req: &ExportRequest, crops: &[ArrayView3<u16>], oem: Option<&Oem>, roll: Option<&[ArrayView3<u16>]>) -> SceneBalance {
        SceneBalance { shifts: sba_shifts(env, crops, oem, roll, req.sba_dpi.as_deref(), req.scene_dmin), scp_luts: None }
    }

    fn render(&self, r: &Renderer, o: &Oem, i: usize, part: ArrayView3<u16>, adj: Option<&Adjust>, _decisions: Option<&HqParams>) -> Result<Rendered, String> {
        render_table(r, o, i, part, adj)
    }
}
