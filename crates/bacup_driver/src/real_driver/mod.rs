//! A second start returns `Busy`. Settings are loaded fresh from `app` for every call. Pack-, previs- and LOD-only stay
//! CLI-only (the app reaches them through Resume); scripts, assets, materials and ESP only are the Advanced "Partial run".

pub mod companions;
pub mod fo76_player_icons;
pub mod jobs;
pub mod nexus_companions;
pub mod preflight;
pub mod request_map;
pub mod runner;
pub mod space;
pub mod vortex;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mk_core::paths::AppPaths;
use mk_core::settings::{SettingsOptions, ToolkitSettings};

use crate::api::{Driver, DriverError, NexusCompanionStatus, PreflightResult, RunHandle, RunMode, RunRequest, SpaceCheck};
use jobs::{JobBackend, NativeJobs};

const SETTINGS_VARIANT: &str = "appalachia";

pub(crate) fn open_settings(app: &AppPaths) -> ToolkitSettings {
    ToolkitSettings::open(SettingsOptions {
        shared_path: Some(app.shared_settings_path()),
        variant_path: Some(app.variant_settings_path(SETTINGS_VARIANT)),
        variant_id: SETTINGS_VARIANT.into(),
        ..Default::default()
    })
}

pub struct RealDriver {
    app: AppPaths,
    active: Arc<AtomicBool>,
    backend: Arc<dyn JobBackend>,
}

impl RealDriver {
    pub fn new(app: AppPaths) -> Self {
        Self::with_backend(app, Arc::new(NativeJobs::default()))
    }

    pub fn with_backend(app: AppPaths, backend: Arc<dyn JobBackend>) -> Self {
        Self { app, active: Arc::new(AtomicBool::new(false)), backend }
    }
}

fn cli_only_mode(mode: RunMode) -> bool {
    matches!(mode, RunMode::PackOnly | RunMode::PrevisOnly | RunMode::LodOnly)
}

impl Driver for RealDriver {
    fn start_run(&self, request: RunRequest) -> Result<RunHandle, DriverError> {
        if cli_only_mode(request.mode) {
            return Err(DriverError::InvalidRequest(format!(
                "{:?} is a CLI-only run mode; run it through bacup-regen",
                request.mode
            )));
        }
        jobs::start_job(&self.app, &self.backend, request, Arc::clone(&self.active))
    }

    fn preflight(&self, request: &RunRequest) -> Result<PreflightResult, DriverError> {
        preflight::preflight(&self.app, request)
    }

    fn space_check(&self, request: &RunRequest) -> Result<SpaceCheck, DriverError> {
        space::space_check(&self.app, request)
    }

    fn nexus_companions(&self, request: &RunRequest) -> Result<Vec<NexusCompanionStatus>, DriverError> {
        nexus_companions::check(&self.app, &open_settings(&self.app), request)
    }

    fn missing_base_id_maps(&self, request: &RunRequest) -> Result<bool, DriverError> {
        let paths = request_map::regen_paths(&self.app, &open_settings(&self.app), request)?;
        let Some(user_mod) = paths.user_mod.as_ref().filter(|user_mod| user_mod.base_plugin.is_some()) else { return Ok(false) };
        let base = crate::model::source_pairs::get_pair(request.pair).output_mod_name;
        let folders: Vec<std::path::PathBuf> =
            user_mod.maps_dir.iter().cloned().chain(user_mod.base_plugin.iter().filter_map(|plugin| plugin.parent().map(Into::into))).collect();
        let base_output = [self.app.app_root().join("mods").join(base)];
        Ok(crate::regen::user_mod::find_id_maps(base, &folders, &base_output).is_none())
    }
}
