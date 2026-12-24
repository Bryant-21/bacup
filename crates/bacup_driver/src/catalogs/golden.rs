//! Test support: the FO76 inputs and recorded goldens (`$MK_PARITY_DIR/b2/<module>.json`).

use std::path::{Path, PathBuf};

pub struct Inputs {
    pub source: PathBuf,
    pub converted: PathBuf,
    pub fo4_data: PathBuf,
    pub source_root: PathBuf,
}

fn pick(env: &str, default: &str) -> PathBuf {
    std::env::var_os(env).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(default))
}

/// None (the test is skipped) unless `MK_PARITY_DIR` is set and the FO76 inputs exist.
pub fn inputs() -> Option<Inputs> {
    parity::parity_dir()?;
    let inputs = Inputs {
        source: pick("MK_CATALOG_FO76_ESM", "C:/Games/Fallout76/Data/SeventySix.esm"),
        converted: std::env::var_os("MK_CATALOG_CONVERTED_ESM").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("MK_REPO_ROOT").unwrap_or_default()).join("mods/SeventySix/SeventySix.esm")),
        fo4_data: pick("MK_CATALOG_FO4_DATA", "C:/Games/Fallout 4/Data"),
        source_root: std::env::var_os("MK_CATALOG_FO76_EXTRACTED").or_else(|| std::env::var_os("FO76_EXTRACTED_DIR")).map(PathBuf::from).unwrap_or_default(),
    };
    if !source_vfs::is_file(&inputs.source) || !source_vfs::is_file(&inputs.converted) {
        eprintln!("skipped {}: FO76 inputs are not available", module_path!());
        return None;
    }
    Some(inputs)
}

pub fn assert_matches(module: &str, out_root: &Path, feature: &str, plugin: &str) {
    let golden = parity::parity_dir().unwrap().join("b2").join(format!("{module}.json"));
    let actual = out_root.join(mk_core::plugin_catalog::catalog_path(feature, plugin));
    let diffs = parity::compare_json_files(&golden, &actual).unwrap();
    assert!(diffs.is_empty(), "{module}: {} differences, first: {:?}", diffs.len(), &diffs[..diffs.len().min(10)]);
}
