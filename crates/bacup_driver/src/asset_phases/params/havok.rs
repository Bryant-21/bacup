use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::asset_phases::animation_expand::expand_animation_dirs;
use crate::model::models::AssetRef;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HkxEntry {
    pub source_path: String,
    pub resolved_path: String,
    pub asset_type: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HavokNifEntry {
    pub source_path: String,
    pub resolved_path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HavokParams {
    pub source_game: String,
    pub target_game: String,
    pub additional_source_asset_roots: Vec<String>,
    pub target_version_id: String,
    pub hkx_assets: Vec<HkxEntry>,
    pub nif_assets: Vec<HavokNifEntry>,
    pub target_behaviors: Vec<String>,
    pub asset_prefix: String,
    pub overwrite_existing: bool,
}

pub struct HavokInputs<'a> {
    pub source_game: &'a str,
    pub target_game: &'a str,
    pub asset_prefix: &'a str,
    pub target_havok_version_id: Option<i64>,
    pub additional_source_asset_roots: &'a [String],
    pub overwrite_existing: bool,
    /// The graph's `all_assets`.
    pub assets: &'a [AssetRef],
    pub target_behaviors: &'a HashSet<String>,
}

/// Directory prefix of the first asset whose `resolved_path` ends in its `source_path`.
fn extracted_dir_of(assets: &[AssetRef]) -> Option<PathBuf> {
    assets.iter().find_map(|asset| {
        let resolved = asset.resolved_path.as_deref().filter(|p| !p.is_empty())?.replace('\\', "/");
        let source = asset.source_path.replace('\\', "/");
        let idx = resolved.to_lowercase().find(&source.to_lowercase()).filter(|&i| i > 0)?;
        Some(PathBuf::from(resolved[..idx].trim_end_matches('/')))
    })
}

fn resolved(asset: &AssetRef) -> String {
    asset.resolved_path.clone().unwrap_or_default()
}

pub fn havok_params(inputs: &HavokInputs) -> HavokParams {
    fn typed<'a>(assets: &'a [AssetRef], kind: &'a str) -> impl Iterator<Item = &'a AssetRef> {
        assets.iter().filter(move |a| a.asset_type == kind)
    }
    let of_type = |kind: &'static str| typed(inputs.assets, kind);
    let extracted = extracted_dir_of(inputs.assets);
    let expanded = expand_animation_dirs(inputs.assets, extracted.as_deref().map(Path::new));
    let hkx_assets = of_type("behavior")
        .chain(of_type("animation"))
        .chain(expanded.iter())
        .map(|a| HkxEntry { source_path: a.source_path.clone(), resolved_path: resolved(a), asset_type: a.asset_type.clone() })
        .collect();
    let mut target_behaviors: Vec<String> = inputs.target_behaviors.iter().cloned().collect();
    target_behaviors.sort();
    HavokParams {
        source_game: inputs.source_game.to_string(),
        target_game: inputs.target_game.to_string(),
        additional_source_asset_roots: inputs.additional_source_asset_roots.to_vec(),
        target_version_id: inputs.target_havok_version_id.map(|id| id.to_string()).unwrap_or_default(),
        hkx_assets,
        nif_assets: of_type("nif")
            .map(|a| HavokNifEntry { source_path: a.source_path.clone(), resolved_path: resolved(a) })
            .collect(),
        target_behaviors,
        asset_prefix: inputs.asset_prefix.to_string(),
        overwrite_existing: inputs.overwrite_existing,
    }
}
