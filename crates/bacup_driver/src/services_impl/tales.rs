use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;

use super::open_context;
use crate::api::{DriverError, RunRequest};
use crate::catalogs::companions::runtime_companion_mods;
use crate::model::split_mods::{
    FRAMEWORK, PAPYRUS, SPLIT_MODS, STARTS, config_relative_path, framework_template, papyrus_template_path, read_text,
    template_path,
};
use crate::model::tales_config::{CONFIG_RELATIVE_PATH, read_deployed, read_fusion_hud_deployed};
use crate::real_driver::companions::companion_source;
use crate::real_driver::request_map::regen_paths;
use crate::services::TalesIni;

/// The installed `B21_TalesFromAppalachia.toml`: looked up in the deploy folder, else the target Data folder.
pub fn tales_ini(request: &RunRequest) -> Result<TalesIni, DriverError> {
    let (app, settings) = open_context();
    tales_ini_in(&app, &settings, request)
}

pub fn tales_ini_in(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> Result<TalesIni, DriverError> {
    let Ok(paths) = regen_paths(app, settings, request) else { return Ok(TalesIni::default()) };
    let data_dir = paths.deploy_data_dir.unwrap_or(paths.target_data_dir);
    let path = data_dir.join(CONFIG_RELATIVE_PATH);
    let installing = companion_source(request.pair).map(|source| runtime_companion_mods(source, "fo4")).unwrap_or_default();
    let mut start_mods: Vec<String> = STARTS
        .iter()
        .map(|(_, _, module)| *module)
        .filter(|module| installing.contains(module) || source_vfs::is_file(&data_dir.join(format!("F4SE/Plugins/{module}.dll"))))
        .map(str::to_owned)
        .collect();
    start_mods.dedup();
    Ok(TalesIni {
        text: read_deployed(Some(&data_dir)),
        path: source_vfs::is_file(&path).then_some(path),
        fusion_hud_text: read_fusion_hud_deployed(Some(&data_dir)),
        split_mods: SPLIT_MODS
            .iter()
            .filter_map(|module| {
                let template = read_text(&template_path(app.app_root(), module.name))?;
                Some((module.name.to_owned(), template, read_text(&data_dir.join(config_relative_path(module.name)))))
            })
            .collect(),
        framework: framework_template(app.app_root())
            .map(|template| (template, read_text(&data_dir.join(config_relative_path(FRAMEWORK))))),
        papyrus: read_text(&papyrus_template_path(app.app_root()))
            .map(|template| (template, read_text(&data_dir.join(config_relative_path(PAPYRUS))))),
        start_mods,
    })
}
