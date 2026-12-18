//! FDIA (Fuji Frontier's negative engine) as an open-pakon colour engine: `fdia-core`'s stages fed with the Fuji
//! data in `oem/fdia/`. See README.md.

#![forbid(unsafe_code)]

pub mod assets;
pub mod engine;
pub mod roll;
pub mod unit;

pub use assets::{FdiaAssets, Fit, Profile, UoAssets};
pub use roll::{Controls, FdiaRoll, HtMode, Scan};
