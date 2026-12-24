//! The contract the conversion reads FO4/Starfield assets through: the target's official archives,
//! mounted at its extracted-tree path for the run (`conversion_native::target_assets`).

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Lower-cased, `/`-separated path relative to the game's `Data` folder.
pub fn normalize_target_asset_path(path: &str) -> String {
    let value = path.replace('\\', "/");
    let mut value = value.trim().trim_matches('/').to_string();
    let lowered = value.to_lowercase();
    if let Some(index) = lowered.rfind("/data/") {
        value = value[index + "/data/".len()..].to_string();
    } else if lowered.starts_with("data/") {
        value = value[5..].to_string();
    }
    value.trim_matches('/').to_lowercase()
}

pub trait TargetAssetStore {
    fn has_asset(&self, path: &str) -> bool;
    fn has_asset_for_type(&self, path: &str, asset_type: &str) -> bool;
    fn list_assets(&self, prefix: &str, suffix: &str) -> Vec<String>;
    fn dependency_closure(&self, paths: &[String]) -> Vec<String>;
    /// Where an official asset reads through `source_vfs`, or `None` when the target lacks it.
    fn resolve(&self, path: &str) -> Option<PathBuf>;
    fn data_root(&self) -> PathBuf;
    fn archive_paths(&self) -> Vec<PathBuf>;
    fn asset_count(&self) -> u64;
    fn warnings(&self) -> Vec<String>;
    fn stats(&self) -> BTreeMap<String, u64>;
    fn open_timings(&self) -> BTreeMap<String, f64>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_to_data_relative_lowercase() {
        assert_eq!(normalize_target_asset_path(r"C:\Games\Fallout 4\Data\Meshes\A\B.nif"), "meshes/a/b.nif");
        assert_eq!(normalize_target_asset_path("Data/Textures/X.dds"), "textures/x.dds");
        assert_eq!(normalize_target_asset_path("/Meshes/x.nif/"), "meshes/x.nif");
        assert_eq!(normalize_target_asset_path(r"a\data\b\data\c.nif"), "c.nif");
    }
}
