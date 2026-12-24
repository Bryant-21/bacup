use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::target_assets::TargetAssetStore;
use super::target_masters::{MasterSearch, resolve_official_target_master_paths};

/// Result of the native `conversion_target_asset_index`.
pub trait NativeAssetIndex {
    fn asset_count(&self) -> u64;
    fn files_scanned(&self) -> u64;
    fn warnings(&self) -> Vec<String>;
    fn keys(&self) -> BTreeSet<String>;
    fn owners(&self) -> BTreeMap<String, String>;
    fn has_asset_for_type(&self, source_path: &str, asset_type: &str) -> bool;
}

/// Native entry points (`conversion_target_asset_index`, `conversion_target_record_preflight`).
pub trait TargetPreflightNative {
    fn target_asset_index(&self, roots: &[PathBuf], workers: usize) -> Box<dyn NativeAssetIndex>;
    /// Returns `(rows, warnings)`; each row is a `(sig, key, eid)` triple.
    fn target_record_preflight(&self, target_game: &str, master_paths: &[PathBuf]) -> (Vec<(String, String, String)>, Vec<String>);
}

pub struct AssetRef<'a> {
    pub source_path: &'a str,
    pub asset_type: &'a str,
}

pub struct TargetAssetIndex<'a> {
    native: &'a dyn NativeAssetIndex,
    store: Option<&'a dyn TargetAssetStore>,
    pub workers: usize,
    pub asset_count: u64,
    pub files_scanned: u64,
    pub warnings: Vec<String>,
}

impl<'a> TargetAssetIndex<'a> {
    pub fn keys(&self) -> BTreeSet<String> {
        if self.store.is_some() { BTreeSet::new() } else { self.native.keys() }
    }

    pub fn owners(&self) -> BTreeMap<String, String> {
        if self.store.is_some() { BTreeMap::new() } else { self.native.owners() }
    }

    pub fn has_asset(&self, asset: &AssetRef) -> bool {
        self.native.has_asset_for_type(asset.source_path, asset.asset_type)
    }
}

/// Indexes the roots natively, or wraps `store` when one is supplied (then the store's native
/// side answers lookups and the file scan count is its asset count).
pub fn build_target_asset_index<'a>(
    native: &'a dyn TargetPreflightNative,
    owned: &'a mut Option<Box<dyn NativeAssetIndex>>,
    roots: &[&Path],
    workers: Option<usize>,
    store: Option<(&'a dyn TargetAssetStore, &'a dyn NativeAssetIndex)>,
) -> TargetAssetIndex<'a> {
    let workers = workers.map_or(1, |w| w.max(1));
    if let Some((store, store_native)) = store {
        return TargetAssetIndex {
            native: store_native,
            store: Some(store),
            workers,
            asset_count: store_native.asset_count(),
            files_scanned: store_native.asset_count(),
            warnings: store_native.warnings(),
        };
    }
    let roots: Vec<PathBuf> = roots.iter().filter(|r| !r.as_os_str().is_empty()).map(|r| r.to_path_buf()).collect();
    let boxed: &'a mut Box<dyn NativeAssetIndex> = owned.insert(native.target_asset_index(&roots, workers));
    let index: &'a dyn NativeAssetIndex = &**boxed;
    TargetAssetIndex {
        native: index,
        store: None,
        workers,
        asset_count: index.asset_count(),
        files_scanned: index.files_scanned(),
        warnings: index.warnings(),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetRecordPreflight {
    pub rows: Vec<(String, String, String)>,
    pub master_names: Vec<String>,
    pub missing_masters: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn build_target_record_preflight(
    native: &dyn TargetPreflightNative,
    target_game: &str,
    search: &MasterSearch,
) -> TargetRecordPreflight {
    let (paths, missing) = resolve_official_target_master_paths(target_game, search);
    let (rows, warnings) = native.target_record_preflight(target_game, &paths);
    TargetRecordPreflight {
        rows,
        master_names: paths.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect(),
        missing_masters: missing,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeIndex;
    impl NativeAssetIndex for FakeIndex {
        fn asset_count(&self) -> u64 {
            5
        }
        fn files_scanned(&self) -> u64 {
            7
        }
        fn warnings(&self) -> Vec<String> {
            vec!["w".into()]
        }
        fn keys(&self) -> BTreeSet<String> {
            ["meshes/a.nif".to_string()].into()
        }
        fn owners(&self) -> BTreeMap<String, String> {
            BTreeMap::new()
        }
        fn has_asset_for_type(&self, source_path: &str, _: &str) -> bool {
            source_path == "meshes/a.nif"
        }
    }

    struct FakeNative;
    impl TargetPreflightNative for FakeNative {
        fn target_asset_index(&self, roots: &[PathBuf], workers: usize) -> Box<dyn NativeAssetIndex> {
            assert_eq!((roots.len(), workers), (1, 1));
            Box::new(FakeIndex)
        }
        fn target_record_preflight(&self, game: &str, masters: &[PathBuf]) -> (Vec<(String, String, String)>, Vec<String>) {
            (vec![(game.into(), masters.len().to_string(), String::new())], vec![])
        }
    }

    #[test]
    fn asset_index_wraps_the_native_scan() {
        let mut owned = None;
        let root = Path::new("data");
        let index = build_target_asset_index(&FakeNative, &mut owned, &[root, Path::new("")], Some(0), None);
        assert_eq!((index.asset_count, index.files_scanned, index.workers), (5, 7, 1));
        assert!(index.has_asset(&AssetRef { source_path: "meshes/a.nif", asset_type: "mesh" }));
        assert_eq!(index.keys().len(), 1);
    }

    #[test]
    fn record_preflight_reports_masters_and_missing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Fallout4.esm"), b"").unwrap();
        let search = MasterSearch { target_data_dir: Some(dir.path()), ..Default::default() };
        let result = build_target_record_preflight(&FakeNative, "fo4", &search);
        assert_eq!(result.master_names, ["Fallout4.esm"]);
        assert!(result.missing_masters.contains(&"DLCRobot.esm".to_string()));
        assert_eq!(result.rows, vec![("fo4".into(), "1".into(), String::new())]);
    }
}
