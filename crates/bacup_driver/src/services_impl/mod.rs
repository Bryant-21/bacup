//! Bodies behind the frozen `crate::services` signatures. `services.rs` delegates here one line per
//! function.
#![allow(dead_code, unused_variables)]

pub mod cleanup;
pub mod extract;
pub mod install;
pub mod notes;
pub mod setup;
pub mod tales;
pub mod upgrade;

use mk_core::paths::AppPaths;
use mk_core::settings::{SettingsOptions, ToolkitSettings};
use serde_json::{Map, Value};

use crate::api::{DriverError, PairId};

const SETTINGS_VARIANT: &str = "appalachia";
const PROJECT_SETTINGS_KEY: &str = "conversion_projects";

/// The paths and settings every install-side service reads, fresh per call.
pub fn open_context() -> (AppPaths, ToolkitSettings) {
    let app = AppPaths::discover();
    let settings = ToolkitSettings::open(SettingsOptions {
        shared_path: Some(app.shared_settings_path()),
        variant_path: Some(app.variant_settings_path(SETTINGS_VARIANT)),
        variant_id: SETTINGS_VARIANT.into(),
        ..Default::default()
    });
    (app, settings)
}

pub(crate) fn project_id(pair: PairId) -> Result<&'static str, DriverError> {
    match pair {
        PairId::Fo76Fo4 => Ok("appalachia"),
        // Legends of the Wasteland converts both, fnv:fo4 then fo3:fo4, under one project.
        PairId::FnvFo4 | PairId::Fo3Fo4 => Ok("wasteland"),
        PairId::SkyrimSeFo4 => Ok("north"),
        PairId::StarfieldFo4 => Ok("stars"),
        PairId::OblivionRemasteredFo4 => Ok("imperialcity"),
        PairId::Fo4Starfield => Ok("commonwealth"),
        PairId::FolonFo4 => Ok("london"),
    }
}

/// The project settings: Tales keeps its panel keys at the top level of the
/// `appalachia` workspace, every other project under `conversion_projects[<id>]`.
pub(crate) fn project_settings(settings: &ToolkitSettings, pair: PairId) -> Result<Map<String, Value>, DriverError> {
    let project = project_id(pair)?;
    let workspace = settings.get_workspace_settings(SETTINGS_VARIANT);
    if project == "appalachia" {
        return Ok(workspace);
    }
    Ok(workspace
        .get(PROJECT_SETTINGS_KEY)
        .and_then(|projects| projects.get(project))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default())
}
