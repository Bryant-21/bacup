use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use mk_core::unreal_source::UnrealSource;
use serde::{Deserialize, Serialize};
use terrain_native::unreal::{Affine, Landscape};

use super::{Phase, PhaseCtx, PhaseError, PhaseReport};

pub(crate) mod land;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainImport {
    pub worldspace: String,
    pub packages: Vec<String>,
    pub cells: Vec<[i32; 2]>,
    pub unreal_to_target: Affine,
    #[serde(default)]
    pub grass: Option<Vec<terrain_native::unreal::grass::MeshBinding>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnrealTerrainParams {
    pub source: UnrealSource,
    pub worlds: Vec<TerrainImport>,
    #[serde(default)]
    pub exports: BTreeMap<String, PathBuf>,
}

pub struct UnrealTerrainPhase;

impl Phase for UnrealTerrainPhase {
    fn name(&self) -> &'static str { "convert_unreal_terrain" }

    fn requires_source_plugin(&self) -> bool { false }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let params: UnrealTerrainParams = serde_json::from_value(ctx.params.clone()).map_err(|e| PhaseError::BadParams(e.to_string()))?;
        if ctx.run.target != crate::game::Game::Fo4 { return Err(PhaseError::BadParams("Unreal BTD4 terrain requires a Fallout 4 target".into())); }
        import_terrain(&params, ctx.mod_path, &ctx.run.config.output_plugin_name, ctx.cancel).map_err(|e| {
            if ctx.cancel.load(Ordering::Relaxed) { PhaseError::Cancelled } else { PhaseError::Internal(e) }
        })
    }
}

fn validate(params: &UnrealTerrainParams) -> Result<(), String> {
    validate_worlds(&params.worlds)
}

pub fn validate_worlds(entries: &[TerrainImport]) -> Result<(), String> {
    if entries.is_empty() { return Err("Unreal terrain requires a worldspace".into()); }
    let mut worlds = BTreeSet::new();
    for world in entries {
        terrain_native::unreal::grass::validate_bindings(world.grass.as_deref().unwrap_or_default())?;
        if world.worldspace.is_empty() || !world.worldspace.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            || !worlds.insert(world.worldspace.to_ascii_lowercase()) {
            return Err("Invalid or duplicate Unreal terrain worldspace EditorID".into());
        }
        if world.packages.is_empty() || world.cells.is_empty()
            || world.packages.iter().map(|p| p.to_ascii_lowercase()).collect::<BTreeSet<_>>().len() != world.packages.len()
            || world.cells.iter().collect::<BTreeSet<_>>().len() != world.cells.len() {
            return Err("Unreal terrain requires unique, nonempty source packages and target cells".into());
        }
        for package in &world.packages {
            if !package.starts_with("/Game/") || package.contains(['\\', ':', '.']) || package.split('/').skip(1).any(str::is_empty) {
                return Err(format!("Invalid Unreal terrain package: {package}"));
            }
        }
        if world.unreal_to_target.iter().flatten().any(|v| !v.is_finite()) {
            return Err("Unreal terrain requires a finite coordinate transform".into());
        }
    }
    Ok(())
}

pub fn import_terrain(params: &UnrealTerrainParams, mod_path: &Path, plugin: &str, cancel: &AtomicBool) -> Result<PhaseReport, String> {
    validate(params)?;
    let debug = mod_path.join("debug/unreal/terrain");
    std::fs::create_dir_all(&debug).map_err(|e| e.to_string())?;
    let mut report = PhaseReport::default();
    for world in &params.worlds {
        if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
        let mut stages = Vec::new();
        let mut manifests = Vec::new();
        for package in &world.packages {
            if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
            let raw = if let Some(cached) = params.exports.get(&package.to_ascii_lowercase()) {
                params.source.read_export("landscape", package, cached)?;
                cached.clone()
            } else {
                let stage = tempfile::tempdir_in(&debug).map_err(|e| e.to_string())?;
                let raw = stage.path().join("source");
                params.source.export("landscape", package, &raw, cancel)?;
                stages.push(stage);
                raw
            };
            manifests.push(raw.join("manifest.json"));
        }
        let landscape = Landscape::open(&manifests, world.unreal_to_target)?;
        let cells: Vec<_> = world.cells.iter().map(|p| (p[0], p[1])).collect();
        let output = tempfile::tempdir_in(&debug).map_err(|e| e.to_string())?;
        let terrain = output.path().join("Terrain");
        let texture_prefix = format!("{}/textures", world.worldspace);
        let recipes = materials_native::unreal_terrain_textures::export_landscape_materials(
            &manifests, &terrain.join(&texture_prefix), &texture_prefix)?;
        let geometry = terrain.join(format!("{}.btd4", world.worldspace));
        let mut verified = landscape.write_geometry(&cells, &geometry, &world.worldspace, &[plugin.into()])?;
        if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
        match &world.grass {
            Some(bindings) => landscape.write_companion_with_grass(&geometry, &recipes, bindings)?,
            None => landscape.write_companion(&geometry, &recipes)?,
        };
        if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
        let files = super::unreal_materials::converted_asset_paths(output.path(), &["Terrain"])?;
        for file in &files {
            let target = mod_path.join(file);
            std::fs::create_dir_all(target.parent().ok_or("Invalid terrain destination")?).map_err(|e| e.to_string())?;
            source_vfs::copy(output.path().join(file), target).map_err(|e| e.to_string())?;
        }
        verified.path = format!("Terrain/{}.btd4", world.worldspace);
        let companion = format!("Terrain/{}.uterrain", world.worldspace);
        std::fs::write(debug.join(format!("{}.json", world.worldspace)), serde_json::to_vec_pretty(&serde_json::json!({
            "schema":1,"source_packages":world.packages,"source_transform":world.unreal_to_target,
            "geometry":verified,"companion":companion,"material_recipes":recipes["recipes"].as_array().map(Vec::len),
            "material_baseline":recipes["baseline"],"runtime_material_validation_required":true,
            "grass_placement":if world.grass.is_none() { "source masks preserved; placement not requested" }
                else { "source grass transforms generated; GRAS form bindings installed during record conversion" }
        })).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        report.assets_written += files.len() as u32;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ambiguous_worlds_and_output_escape() {
        let mut params = UnrealTerrainParams {
            source: UnrealSource { game_id:"test".into(),paks:PathBuf::new(),usmap:PathBuf::new(),engine:"GAME_UE5_3".into(),exporter:PathBuf::new() },
            worlds: vec![TerrainImport { worldspace:"../escape".into(),packages:vec!["/Game/Tile".into()],cells:vec![[0,0]],grass:None,
                unreal_to_target:[[1.0,0.0,0.0,0.0],[0.0,1.0,0.0,0.0],[0.0,0.0,1.0,0.0]] }],
            exports:BTreeMap::new(),
        };
        assert!(validate(&params).is_err());
        params.worlds[0].worldspace="Tamriel".into();
        assert!(validate(&params).is_ok());
        params.worlds[0].cells.push([0,0]);
        assert!(validate(&params).is_err());
        params.worlds[0].cells.pop();
        params.worlds.push(params.worlds[0].clone());
        assert!(validate(&params).is_err());
    }
}
