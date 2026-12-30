//! The regen pipeline. Orchestration only; conversion is `unified::run_unified`, INI and deploy
//! copies are `mk_build`, LOD is `lodgen_native`.
#![allow(dead_code, unused_variables)]

pub mod archives;
pub mod assets_only;
pub mod backend;
pub mod billboards;
pub mod chain;
pub mod config;
pub mod deploy;
pub mod error;
pub mod existing_post;
pub mod fsx;
pub mod full;
pub mod hydrate;
pub mod invariants;
pub mod land_cache;
pub mod legacy_pair;
pub mod lod;
pub mod lod_ab;
pub mod london;
pub mod london_catalogs;
pub mod london_map;
pub mod model_check;
pub mod load_order_lod;
pub mod options;
pub mod reports;
pub mod resources;
pub mod resume;
pub mod scripts_only;
pub mod source_archives;
pub mod sources;
pub mod types;
pub mod undeploy;
pub mod upgrade;
pub mod user_mod;

pub use assets_only::{clear_asset_outputs, run_assets_only, run_tales_features_only};
pub use backend::{NativeRegenBackend, RegenBackend};
pub use deploy::deploy_existing;
pub use error::RegenError;
pub use full::{FullRegenArgs, run_full_regen};
pub use options::BuildOptionOverrides;
pub use resources::RegenResources;
pub use resume::{ResumeArgs, run_resume_from_phase};
pub use scripts_only::run_scripts_only;
pub use types::{Ba2Mode, RegenOptions, RegenPaths, RegenResult, SharedTiming};
pub use undeploy::undeploy;
pub use upgrade::previous_output_esm;
