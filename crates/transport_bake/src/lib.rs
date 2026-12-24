#![recursion_limit = "256"]
//! F4FS's in-game TransportBake run offline: probe placement against the cells' collision, GPU capture of each
//! probe's six views, and the surfel/link fold into TBK v3 sector files the unmodified F4FS runtime loads.
//! `bake::run_all` is the library entry point for batch bakes (BACUP's "Bake lighting" step).

pub mod bake;
pub mod bvh;
pub mod core;
pub mod diff;
pub mod f4wb;
pub mod fog;
mod gpu;
mod place;
pub mod skyvis;
pub mod scene;
pub mod voxels;
mod world;
pub mod worldbake;
