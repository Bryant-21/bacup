use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};

use crate::asset_phases::material_overrides::resolve_material_source_override;
use crate::asset_phases::namespace::AssetEnv;
use crate::model::models::AssetRef;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MaterialEntry {
    pub source_path: String,
    pub resolved_path: String,
    pub is_cdb_ref: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_subpath: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub texture_namespace: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MaterialNifEntry {
    pub source_path: String,
    pub resolved_path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MaterialsParams {
    pub materials: Vec<MaterialEntry>,
    pub source_game: String,
    pub target_game: String,
    pub asset_prefix: String,
    pub source_materialsdb: String,
    pub overwrite_existing: bool,
    pub pbr_carry: bool,
    pub bgsm_default_overrides: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nif_paths: Option<Vec<MaterialNifEntry>>,
}

/// The first MaterialsDB.cdb next to a resolved asset's source root.
fn find_source_materialsdb(mat_assets: &[AssetRef]) -> String {
    for asset in mat_assets {
        let Some(resolved) = asset.resolved_path.as_deref().filter(|p| !p.is_empty()) else { continue };
        let resolved = resolved.replace('\\', "/");
        let source = asset.source_path.replace('\\', "/");
        // ASCII lowering keeps byte offsets aligned with `resolved`.
        let Some(index) = resolved.to_ascii_lowercase().find(&source.to_ascii_lowercase()).filter(|index| *index > 0) else {
            continue;
        };
        let root = Path::new(resolved[..index].trim_end_matches('/'));
        let candidates = [
            root.join("Data").join("SeventySix - Materials.ba2").join("MaterialsDB.cdb"),
            root.join("SeventySix - Materials.ba2").join("MaterialsDB.cdb"),
            root.join("Data").join("MaterialsDB.cdb"),
            root.join("MaterialsDB.cdb"),
        ];
        if let Some(found) = candidates.iter().find(|candidate| source_vfs::is_file(&candidate)) {
            return found.to_string_lossy().into_owned();
        }
    }
    String::new()
}

/// `source_overrides` maps a lower-case, forward-slash source path to its override path.
pub fn build_material_params(
    env: &AssetEnv,
    mat_assets: &[AssetRef],
    source_overrides: &BTreeMap<String, String>,
) -> MaterialsParams {
    let ctx = env.ctx;
    let bgsm_default_overrides = match ctx.material_overrides.get("bgsm_default") {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    let entries = mat_assets
        .iter()
        .map(|asset| {
            let mut resolved = asset.resolved_path.clone().unwrap_or_default();
            if !source_overrides.is_empty() {
                let key = asset.source_path.to_lowercase().replace('\\', "/");
                let override_value = source_overrides.get(&key).map_or("", String::as_str);
                let override_path = resolve_material_source_override(&asset.source_path, &resolved, override_value);
                if !override_path.is_empty() {
                    resolved = override_path;
                }
            }
            let output_subpath = env.output_subpath_or_scol(asset);
            let routed = !output_subpath.is_empty();
            MaterialEntry {
                source_path: asset.source_path.clone(),
                resolved_path: resolved,
                is_cdb_ref: asset.is_cdb_ref,
                output_subpath: routed.then(|| output_subpath.replace('\\', "/")),
                texture_namespace: routed.then(|| ctx.base_asset_namespace.clone()),
            }
        })
        .collect();
    let nif_paths = (ctx.source_game == "starfield").then(|| {
        env.graph
            .map(|graph| graph.all_assets.as_slice())
            .unwrap_or(&[])
            .iter()
            .filter(|asset| asset.asset_type == "nif")
            .map(|asset| MaterialNifEntry {
                source_path: asset.source_path.clone(),
                resolved_path: asset.resolved_path.clone().unwrap_or_default(),
            })
            .collect()
    });
    MaterialsParams {
        materials: entries,
        source_game: ctx.source_game.clone(),
        target_game: ctx.target_game.clone(),
        asset_prefix: env.source_profile.map(|p| p.asset_prefix.to_string()).unwrap_or_default(),
        source_materialsdb: find_source_materialsdb(mat_assets),
        overwrite_existing: ctx.overwrite_existing,
        pbr_carry: ctx.pbr_carry,
        bgsm_default_overrides,
        nif_paths,
    }
}

pub fn build_materials_params_from_graph(env: &AssetEnv, source_overrides: &BTreeMap<String, String>) -> MaterialsParams {
    let mat_assets: Vec<AssetRef> = env
        .graph
        .map(|graph| graph.all_assets.iter().filter(|asset| asset.asset_type == "material").cloned().collect())
        .unwrap_or_default();
    build_material_params(env, &mat_assets, source_overrides)
}
