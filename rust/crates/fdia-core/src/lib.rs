//! fdia-core: FDIA pixel stages in plain Rust, with no Python and no dependencies.
//!
//! A copy of the Rust core of fdia-port, a separate port of FDIA (Fuji Frontier's image engine) made
//! from its disassembly. There a Python implementation (`fdia/chain`, not included) is the
//! reference: each function here copies one Python stage exactly, and the two were checked bit for
//! bit. Mentions of Python files and `FUN_…` addresses below name that reference and the FDIA code a
//! stage comes from. Functions take and return raw little-endian bytes. The Fuji data the stages
//! read is in `oem/fdia` (see `rust/crates/pakon-fdia/README.md`).

#![forbid(unsafe_code)]
// The stages follow FDIA's functions and loops as disassembled, so these lints stay off:
// - needless_range_loop: indexed loops walk several arrays the way the DLL does;
// - too_many_arguments, type_complexity: signatures carry a DLL function's parameters and results;
// - neg_cmp_op_on_partial_ord: `!(a < b)` and `a >= b` differ on NaN, and the code keeps FDIA's choice.
#![allow(clippy::needless_range_loop, clippy::too_many_arguments, clippy::type_complexity, clippy::neg_cmp_op_on_partial_ord)]

pub mod analysis;
pub mod cascade;
pub mod chain;
pub mod class_own;
pub mod class_stage;
pub mod chain_float;
pub mod ci_float;
pub mod colour_intensity;
pub mod cube;
pub mod cube_float;
pub mod detector_input;
pub mod face_path;
pub mod face_roll;
pub mod finish_float;
pub mod fit;
pub mod float_tables;
pub mod float_misc;
pub mod ht_block;
pub mod ht_flags;
pub mod hypertone;
pub mod input_codes;
pub mod light;
pub mod hypertone_float;
pub mod img8;
pub mod pyramid;
pub mod search;
pub mod skin;
pub mod pivot;
pub mod render8;
pub mod render16;
pub mod post_input;
pub mod regamma;
pub mod sharp;
pub mod sharp_float;
pub mod smooth;
pub mod tail;
pub mod tables;
pub mod tone;
pub mod tone_float;
pub mod underover;
pub mod uo_comp;
pub mod uo_prior;
pub mod units;
pub mod verify;

/// The stages this crate has, with the fdia-port commit of the Python each one follows.
/// Update the commit next to a stage when the stage changes to follow Python.
pub const STAGES: &[(&str, &str)] = &[("sharp", "289aae5"), ("cube", "e405dec"), ("hypertone", "c4f3a2f"), ("cube_float", "3736a25"), ("lut_float", "3736a25"), ("iir_float", "3736a25"), ("post_float", "b6d85a6"), ("chain_float", "b6d85a6"), ("chain", "98adc4b"), ("tables", "28c4db7"), ("tail", "c2b5781"), ("tone", "2e7d4b3"), ("pivot", "13ad16a"), ("pivot_float", "44f9bf4"), ("post_input", "6c00b0f"), ("regamma", "77c52f7"), ("units", "dad6920"), ("colour_intensity", "9041a38"), ("tone_float", "3e30125"), ("finish_float", "ef74930"), ("ci_float", "a9348ca"), ("hypertone_float", "912b197"), ("smooth", "31005ce"), ("sharp_float", "d1c3c5f"), ("render8", "6208a7c"), ("ht_block", "2136541"), ("ht_mode1", "2136541"), ("ht_post", "2136541"), ("ht_manual", "2136541"), ("ht_ta", "fc08bc6"), ("fe_params", "fc08bc6"), ("post_matrix", "fc08bc6"), ("pipeline_params", "fc08bc6"), ("fe_apply", "5f0e38b"), ("stats_px", "5f0e38b"), ("roll_film_end", "5f0e38b"), ("roll_contrast", "5f0e38b"), ("roll_dens", "5f0e38b"), ("analysis", "5f0e38b"), ("frame_final", "5f0e38b"), ("prescan", "70ff130"), ("input_codes", "70ff130"), ("input_codes_float", "70ff130"), ("film_base_level", "5a3b744"), ("roll_light", "5a3b744"), ("calibration_matrix", "5a3b744"), ("ht_flags", "2a4a736"), ("float_tables", "402fa7d"), ("render16", "1a5576d"), ("uo_table", "19904a5"), ("under_over", "19904a5"), ("uo_prior", "d761cb7"), ("map_shift", "417ed92"), ("contrast_from", "5909f79"), ("uo_comp_glue", "dc79bb8"), ("dmask", "fc08bc6"), ("de_estimator", "417ed92"), ("class_stage_2ec88", "7de9d4d"), ("upstream", "f3fbf08"), ("uo_dens", "f3fbf08"), ("uo_roll_dens", "f3fbf08"), ("uo_comp", "f3fbf08"), ("face_path", "457c89e"), ("pipeline_cls", "457c89e"), ("img8", "43bf800"), ("skin", "43bf800"), ("detector_input", "43bf800"), ("pyramid", "43bf800"), ("cascade", "2ed02bb"), ("verify", "bc3d636"), ("search", "4453965"), ("detect", "4453965"), ("detect_roll", "f22d0a0")];
