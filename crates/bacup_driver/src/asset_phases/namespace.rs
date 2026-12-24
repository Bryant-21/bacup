//! `AssetEnv` is the orchestrator view the params builders read instead of an attribute bag.

use std::path::{Path, PathBuf};

use crate::assets::normalize_asset_source_path;
use crate::model::models::{AssetRef, ConversionContext, DependencyGraph, RecordNode};
use crate::system::target_assets::TargetAssetStore;

#[derive(Clone, Copy, Debug)]
pub struct ProfileView<'a> {
    pub id: &'a str,
    pub asset_prefix: &'a str,
}

pub type ForcedOutputFn<'a> = dyn Fn(&AssetRef) -> Option<String> + 'a;

pub struct AssetEnv<'a> {
    pub ctx: &'a ConversionContext,
    pub graph: Option<&'a DependencyGraph>,
    pub source_profile: Option<ProfileView<'a>>,
    pub target_store: Option<&'a dyn TargetAssetStore>,
    pub forced_output: Option<&'a ForcedOutputFn<'a>>,
    pub forced_base: Option<&'a dyn Fn(&AssetRef) -> bool>,
}

impl AssetEnv<'_> {
    /// The asset's own output subpath, else the forced one.
    pub fn explicit_output_subpath(&self, asset: &AssetRef) -> Option<String> {
        asset
            .output_subpath
            .clone()
            .filter(|path| !path.is_empty())
            .or_else(|| self.forced_output.and_then(|forced| forced(asset)).filter(|path| !path.is_empty()))
    }

    /// The materials/textures chain: explicit, forced, then SCOL-namespaced ("" when none).
    pub fn output_subpath_or_scol(&self, asset: &AssetRef) -> String {
        self.explicit_output_subpath(asset).unwrap_or_else(|| scol_namespaced_asset_output_subpath(self, asset))
    }
}

pub fn fo76_to_fo4_asset_namespace(env: &AssetEnv) -> String {
    let pair = (env.ctx.source_game.to_lowercase(), env.ctx.target_game.to_lowercase());
    if pair != ("fo76".to_string(), "fo4".to_string()) {
        return String::new();
    }
    env.ctx.base_asset_namespace.trim().to_string()
}

pub fn nif_material_namespace(env: &AssetEnv, asset: &AssetRef) -> String {
    let namespace = fo76_to_fo4_asset_namespace(env);
    if namespace.is_empty() {
        return String::new();
    }
    if env.forced_base.is_some_and(|forced| forced(asset)) {
        return namespace;
    }
    let owner_fk = asset.provenance.as_ref().map(|p| p.added_by_record_fk.as_str()).unwrap_or("");
    if owner_fk.is_empty() {
        return String::new();
    }
    let Some(graph) = env.graph else { return String::new() };
    let Some(record) = graph.all_records.iter().find(|record| record.form_key == owner_fk) else {
        return String::new();
    };
    // The asset here is a nif, so the type filter already excludes it from its own candidates.
    let claimed = record.assets.iter().any(|candidate| {
        matches!(candidate.asset_type.as_str(), "material" | "texture") && asset_has_namespaced_output(env, candidate, &namespace)
    });
    if claimed { namespace } else { String::new() }
}

pub fn scol_namespaced_asset_output_subpath(env: &AssetEnv, asset: &AssetRef) -> String {
    let namespace = fo76_to_fo4_asset_namespace(env);
    if namespace.is_empty() || !asset_is_claimed_by_scol_record(env, asset) {
        return String::new();
    }
    let root = match asset.asset_type.to_lowercase().as_str() {
        "material" => "Materials",
        "texture" => "Textures",
        _ => return String::new(),
    };
    let subpath = data_relative_asset_subpath(asset, root);
    if subpath.is_empty() || !scol_record_uses_asset_namespace(env, asset) {
        return String::new();
    }
    insert_namespace_after_data_root(&subpath, &namespace)
}

pub fn asset_is_claimed_by_scol_record(env: &AssetEnv, asset: &AssetRef) -> bool {
    !scol_records_claiming_asset(env, asset).is_empty()
}

/// `None` entries mean no graph, or a SCOL-owned asset.
pub fn scol_records_claiming_asset<'a>(env: &AssetEnv<'a>, asset: &AssetRef) -> Vec<Option<&'a RecordNode>> {
    let (owner_fk, owner_sig) = asset
        .provenance
        .as_ref()
        .map(|p| (p.added_by_record_fk.as_str(), p.added_by_record_sig.to_uppercase()))
        .unwrap_or(("", String::new()));
    let Some(graph) = env.graph else {
        return if owner_sig == "SCOL" { vec![None] } else { Vec::new() };
    };
    let mut claims = Vec::new();
    for record in &graph.all_records {
        if record.record_type.to_uppercase() != "SCOL" {
            continue;
        }
        if record.assets.contains(asset) || (owner_sig == "SCOL" && record.form_key == owner_fk) {
            claims.push(Some(record));
        }
    }
    claims
}

pub fn scol_record_uses_asset_namespace(env: &AssetEnv, asset: &AssetRef) -> bool {
    let records = scol_records_claiming_asset(env, asset);
    for record in records.iter().flatten() {
        for candidate in &record.assets {
            let root = match candidate.asset_type.as_str() {
                "material" => "Materials",
                "texture" => "Textures",
                _ => continue,
            };
            let subpath = data_relative_asset_subpath(candidate, root);
            if !subpath.is_empty() && target_has_data_relative_asset(env, &subpath) {
                return true;
            }
        }
    }
    if !records.is_empty() {
        return false;
    }
    let root = if asset.asset_type == "material" { "Materials" } else { "Textures" };
    let subpath = data_relative_asset_subpath(asset, root);
    !subpath.is_empty() && target_has_data_relative_asset(env, &subpath)
}

pub fn data_relative_asset_subpath(asset: &AssetRef, root: &str) -> String {
    let normalized = normalize_asset_source_path(&asset.source_path).replace('\\', "/");
    let subpath = normalized.trim_matches('/');
    if !subpath.to_lowercase().starts_with(&format!("{}/", root.to_lowercase())) {
        return format!("{root}/{subpath}");
    }
    let rest = subpath.split_once('/').map_or("", |(_, rest)| rest);
    format!("{root}/{rest}")
}

pub fn target_has_data_relative_asset(env: &AssetEnv, subpath: &str) -> bool {
    if env.target_store.is_some_and(|store| store.has_asset(subpath)) {
        return true;
    }
    let relative: PathBuf = subpath.replace('\\', "/").split('/').filter(|part| !part.is_empty()).collect();
    [env.ctx.target_extracted_dir.as_deref().filter(|_| env.target_store.is_none()), env.ctx.target_data_dir.as_deref()]
        .into_iter()
        .flatten()
        .filter(|root| !root.as_os_str().is_empty())
        .any(|root: &Path| source_vfs::is_file(&root.join(&relative)) || source_vfs::is_file(&root.join("Data").join(&relative)))
}

pub fn insert_namespace_after_data_root(subpath: &str, namespace: &str) -> String {
    let mut parts: Vec<String> =
        subpath.replace('\\', "/").split('/').filter(|part| !part.is_empty()).map(String::from).collect();
    if parts.is_empty() {
        return String::new();
    }
    if parts.len() >= 2 && parts[1].to_lowercase() == namespace.to_lowercase() {
        parts[1] = namespace.to_string();
    } else {
        parts.insert(1, namespace.to_string());
    }
    parts.join("/")
}

pub fn asset_has_namespaced_output(env: &AssetEnv, asset: &AssetRef, namespace: &str) -> bool {
    let output_subpath = env.output_subpath_or_scol(asset);
    if output_subpath.is_empty() {
        return false;
    }
    let parts: Vec<String> =
        output_subpath.replace('\\', "/").split('/').filter(|part| !part.is_empty()).map(str::to_lowercase).collect();
    parts.len() >= 2 && parts[1] == namespace.to_lowercase()
}
