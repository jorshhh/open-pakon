//! The OEM image code under Unicorn (ports `tools/oem_dice.py` and `tools/oem_sba.py`): Applied Science
//! Fiction's Digital ICE (`oem/DMLDICELib.dll`) and the analyses of Kodak's Ansel (`oem/PakonIMAu.dll`, and
//! PSI 2.4's: scene balance, flesh, CNA, DRA, ContrastAdjust). Only the tests run it, to check the Rust ports
//! (`pakon_image::dice`, `pakon_image::ansel`) against; nothing the app is built from depends on this crate.
//! 32-bit x86, run in an emulator with stubbed imports.
//! Running them is for interoperability; the DLLs stay as shipped.

pub mod cna;
pub mod contrast;
pub mod dice;
pub mod dra;
mod emu;
pub mod flesh;
pub mod kcdfs;
pub mod pe;
mod pfd;
pub mod sba;
