//! The `.lodl` whole-worldspace landscape file (magic `LODT`, `Data\FO4CSLOD\<ws>\<ws>.lodl`) that F4FS ImprovedLOD
//! and ImprovedWater read: terrain heights, LTEX alphas, colour, ground cover, AO and water bodies.
//!
//! Ported from NifSkope Wild Wasteland Edition (BSD licence, NifSkope contributors and bungo):
//! `src/features/far-lod/lodtfile.cpp` and `docs/LODGEN_BTD_FORMAT.md`, which stays the format contract.

pub mod format;
#[cfg(feature = "fo76")]
pub mod fo76;
pub mod water;
pub mod read;
pub mod source;
pub mod write;

#[cfg(test)]
mod tests;
