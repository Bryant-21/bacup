use std::path::{Path, PathBuf};

use crate::animation::lookup::is_fallback_path;
use crate::model::models::AssetRef;

/// Python `glob.glob(dir/**/*.hkx, recursive=True)` order: entries sorted, each directory's
/// contents emitted right after the directory itself; dot-names are skipped.
fn glob_hkx(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(mut entries) = source_vfs::read_dir(dir) else { return };
    entries.sort_by_key(|p| p.file_name().unwrap_or_default().to_string_lossy().to_lowercase());
    for path in entries {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if source_vfs::is_dir(&path) {
            glob_hkx(&path, out);
        } else if name.to_lowercase().ends_with(".hkx") {
            out.push(path);
        }
    }
}

/// Expands `animation_dir` assets (creature/race dirs, not the shared human trees) into
/// per-file `animation` assets found under `extracted_dir`.
pub fn expand_animation_dirs(all_assets: &[AssetRef], extracted_dir: Option<&Path>) -> Vec<AssetRef> {
    let mut expanded = Vec::new();
    let Some(extracted) = extracted_dir.filter(|d| !d.as_os_str().is_empty()) else {
        return expanded;
    };
    for asset in all_assets.iter().filter(|a| a.asset_type == "animation_dir") {
        if !is_fallback_path(&asset.source_path, None) {
            continue;
        }
        let mut dir = extracted.join(&asset.source_path);
        if !source_vfs::is_dir(&dir) {
            dir = extracted.join("Meshes").join(&asset.source_path);
        }
        if !source_vfs::is_dir(&dir) {
            continue;
        }
        let mut found = Vec::new();
        glob_hkx(&dir, &mut found);
        for hkx in found {
            let rel = hkx.strip_prefix(extracted).unwrap_or(&hkx).to_string_lossy().replace('\\', "/");
            expanded.push(AssetRef {
                asset_type: "animation".into(),
                source_path: rel,
                resolved_path: Some(hkx.to_string_lossy().into_owned()),
                ..Default::default()
            });
        }
    }
    expanded
}
