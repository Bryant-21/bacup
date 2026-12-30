//! `.regen_land_cache.esm`, its marker JSON and asset directory, saved from the live record run.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use mk_build::fsutil::copy2_fast;
use mk_core::py_json::dumps_indent2;
use serde_json::{Map, Value, json};
use walkdir::WalkDir;

use super::error::RegenError;
use super::fsx::{casefold_child_dirs, link_or_copy};
use super::sources::resolve_source_plugins;
use super::types::{LAND_CACHE_ASSET_DIR, LAND_CACHE_MARKER, LAND_CACHE_PLUGIN};

pub fn land_cache_paths(output_root: &Path) -> (PathBuf, PathBuf) {
    (output_root.join(LAND_CACHE_PLUGIN), output_root.join(LAND_CACHE_MARKER))
}

pub fn land_cache_asset_root(output_root: &Path) -> PathBuf {
    output_root.join(LAND_CACHE_ASSET_DIR)
}

fn with_tmp_suffix(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Files under `root` in Python's `sorted(rglob("*"))` order (Windows: case-folded components).
fn sorted_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<(Vec<String>, PathBuf)> = WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            let rel = e.path().strip_prefix(root).unwrap();
            let key = rel.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
            (key, e.into_path())
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.into_iter().map(|(_, p)| p).collect()
}

fn is_btd4(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("btd4"))
}

fn copy_into(src: &Path, dst: &Path, link: bool) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        crate::util::named_fs::create_dir_all(parent)?;
    }
    if link { link_or_copy(src, dst) } else { copy2_fast(src, dst) }
}

pub fn snapshot_land_cache_assets(output_root: &Path) -> io::Result<usize> {
    let cache_root = land_cache_asset_root(output_root);
    let tmp = with_tmp_suffix(&cache_root);
    if source_vfs::exists(&tmp) {
        crate::util::named_fs::remove_dir_all(&tmp)?;
    }

    let mut copied = 0;
    for data_root in casefold_child_dirs(output_root, "data")? {
        for family in ["textures", "materials"] {
            for family_root in casefold_child_dirs(&data_root, family)? {
                for terrain_root in casefold_child_dirs(&family_root, "terrain")? {
                    for path in sorted_files(&terrain_root) {
                        let rel = path.strip_prefix(&data_root).unwrap();
                        copy_into(&path, &tmp.join("data").join(rel), false)?;
                        copied += 1;
                    }
                }
            }
        }
    }
    for terrain_root in casefold_child_dirs(output_root, "terrain")? {
        let mut sidecars: Vec<PathBuf> =
            crate::util::named_fs::read_dir(&terrain_root)?.filter_map(Result::ok).map(|e| e.path()).filter(|p| source_vfs::is_file(&p) && is_btd4(p)).collect();
        sidecars.sort_by_key(|p| p.file_name().unwrap().to_string_lossy().to_lowercase());
        for path in sidecars {
            copy_into(&path, &tmp.join("Terrain").join(path.file_name().unwrap()), true)?;
            copied += 1;
        }
    }

    if source_vfs::exists(&cache_root) {
        crate::util::named_fs::remove_dir_all(&cache_root)?;
    }
    if copied > 0 {
        crate::util::named_fs::rename(&tmp, &cache_root)?;
    } else if source_vfs::exists(&tmp) {
        crate::util::named_fs::remove_dir_all(&tmp)?;
    }
    Ok(copied)
}

pub fn restore_land_cache_assets(output_root: &Path) -> io::Result<usize> {
    let cache_root = land_cache_asset_root(output_root);
    if !source_vfs::is_dir(&cache_root) {
        return Ok(0);
    }
    let mut copied = 0;
    for path in sorted_files(&cache_root) {
        let rel = path.strip_prefix(&cache_root).unwrap();
        let dst = output_root.join(rel);
        if is_btd4(&path) {
            let _ = fs::remove_file(&dst);
        }
        copy_into(&path, &dst, is_btd4(&path))?;
        copied += 1;
    }
    Ok(copied)
}

/// Terrain-only restore after LOD: anything under an `objects/` directory is skipped. Files under `data/` go through
/// `sink` (rooted at `<output_root>/data`): a declared rewrite of a file the stage wrote, else a copy. The `.btd4`
/// sidecars outside `data/` are copied directly.
pub fn restore_land_cache_terrain_assets_through(output_root: &Path, sink: &regen_core::Sink) -> Result<usize, RegenError> {
    let cache_root = land_cache_asset_root(output_root);
    if !source_vfs::is_dir(&cache_root) {
        return Ok(0);
    }
    let sink_error = |e: regen_core::SinkError| RegenError::Native(format!("land cache restore: {e}"));
    let mut copied = 0;
    for path in sorted_files(&cache_root) {
        let rel = path.strip_prefix(&cache_root).unwrap();
        if rel.components().any(|c| c.as_os_str().to_string_lossy().to_lowercase() == "objects") {
            continue;
        }
        let dst = output_root.join(rel);
        match dst.strip_prefix(sink.data_root()) {
            Ok(data_rel) => {
                let at = regen_core::DataPath::new(&data_rel.to_string_lossy()).map_err(sink_error)?;
                match sink.receipt(&at) {
                    Some(prev) => {
                        sink.rewrite(&at, &prev, &crate::util::named_fs::source::read(&path)?, prev.by).map_err(sink_error)?;
                    }
                    None => {
                        let key = regen_core::JobKey::new(regen_core::JobKind::Stage, format!("land_cache|{}", at.key()).as_bytes(), &[]);
                        let by = regen_core::JobRef { kind: regen_core::JobKind::Stage, key };
                        sink.put_file(&at, &path, by).map_err(sink_error)?;
                    }
                }
            }
            Err(_) => {
                if is_btd4(&path) {
                    let _ = fs::remove_file(&dst);
                }
                copy_into(&path, &dst, is_btd4(&path))?;
            }
        }
        copied += 1;
    }
    Ok(copied)
}

/// `{name: {size, mtime}}` of the source plugin(s), mtime in whole seconds; empty when one is missing.
pub fn source_plugin_signature(plugin_names: &[String], data_dir: Option<&Path>, extracted_dir: &Path) -> Value {
    let mut sig = Map::new();
    if let Ok(paths) = resolve_source_plugins(plugin_names, data_dir, extracted_dir) {
        for path in paths {
            let Ok(meta) = fs::metadata(&path) else { break };
            let mtime = meta.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            sig.insert(path.file_name().unwrap().to_string_lossy().into_owned(), json!({"size": meta.len(), "mtime": mtime}));
        }
    }
    Value::Object(sig)
}

fn write_marker(
    cache_marker: &Path,
    cache_plugin: &Path,
    plugin_names: &[String],
    data_dir: Option<&Path>,
    extracted_dir: &Path,
    asset_file_count: usize,
) -> io::Result<()> {
    let marker = json!({
        "version": 1,
        "written_at": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "source": source_plugin_signature(plugin_names, data_dir, extracted_dir),
        "cache_plugin": cache_plugin.file_name().unwrap().to_string_lossy(),
        "cache_assets": {"path": LAND_CACHE_ASSET_DIR, "files": asset_file_count},
    });
    let text = dumps_indent2(&marker);
    // Python's text-mode write_text turns "\n" into "\r\n" on Windows.
    let text = if cfg!(windows) { text.replace('\n', "\r\n") } else { text };
    let tmp = with_tmp_suffix(cache_marker);
    crate::util::named_fs::write(&tmp, text)?;
    fs::rename(&tmp, cache_marker)
}

fn finish_snapshot(output_root: &Path, plugin_names: &[String], data_dir: Option<&Path>, extracted_dir: &Path) -> Result<(), RegenError> {
    let (cache_plugin, cache_marker) = land_cache_paths(output_root);
    let assets = snapshot_land_cache_assets(output_root)?;
    write_marker(&cache_marker, &cache_plugin, plugin_names, data_dir, extracted_dir, assets)?;
    log::info!(
        target: "regen",
        "regen: refreshed --re-use-land cache ({LAND_CACHE_PLUGIN}, {:.1} GB, terrain assets={assets})",
        crate::util::named_fs::metadata(&cache_plugin)?.len() as f64 / 1024f64.powi(3)
    );
    Ok(())
}

/// False when there is no ESM.
pub fn snapshot_land_cache(
    output_root: &Path,
    plugin_names: &[String],
    data_dir: Option<&Path>,
    extracted_dir: &Path,
) -> Result<bool, RegenError> {
    let stem = Path::new(&plugin_names[0]).file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let esm_path = output_root.join(format!("{stem}.esm"));
    if !source_vfs::is_file(&esm_path) {
        return Ok(false);
    }
    let (cache_plugin, _) = land_cache_paths(output_root);
    let tmp = with_tmp_suffix(&cache_plugin);
    let _ = fs::remove_file(&tmp);
    crate::util::named_fs::source::copy(&esm_path, &tmp)?;
    crate::util::named_fs::rename(&tmp, &cache_plugin)?;
    finish_snapshot(output_root, plugin_names, data_dir, extracted_dir)?;
    Ok(true)
}

pub fn snapshot_land_cache_from_run(
    output_root: &Path,
    plugin_names: &[String],
    save_target: &dyn Fn(&Path) -> Result<(), RegenError>,
    data_dir: Option<&Path>,
    extracted_dir: &Path,
) -> Result<bool, RegenError> {
    let (cache_plugin, _) = land_cache_paths(output_root);
    crate::util::named_fs::create_dir_all(output_root)?;
    let tmp = with_tmp_suffix(&cache_plugin);
    let _ = fs::remove_file(&tmp);
    let saved = save_target(&tmp).and_then(|()| fs::rename(&tmp, &cache_plugin).map_err(Into::into));
    if let Err(err) = saved {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    finish_snapshot(output_root, plugin_names, data_dir, extracted_dir)?;
    Ok(true)
}

fn python_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

fn python_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Validates the cache before a `--re-use-land` run. Returns non-fatal staleness warnings;
/// `NotFound` when the cache ESM is missing. A marker that parses to a non-object fails;
/// unreadable or invalid JSON is ignored.
pub fn check_land_cache(
    output_root: &Path,
    plugin_names: &[String],
    data_dir: Option<&Path>,
    extracted_dir: &Path,
) -> Result<Vec<String>, RegenError> {
    let (cache_plugin, cache_marker) = land_cache_paths(output_root);
    if !source_vfs::is_file(&cache_plugin) {
        return Err(RegenError::NotFound(format!(
            "--re-use-land: no terrain/navmesh cache at {}. Run a full regen first to populate it \
             (e.g. `bacup-regen --deploy`).",
            cache_plugin.display()
        )));
    }
    let mut warnings = Vec::new();
    if source_vfs::is_file(&cache_marker) {
        let marker = source_vfs::read_to_string(&cache_marker)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .unwrap_or_else(|| Value::Object(Map::new()));
        let Some(marker) = marker.as_object() else {
            return Err(RegenError::Invalid(format!(
                "AttributeError: '{}' object has no attribute 'get'",
                python_type_name(&marker)
            )));
        };
        if let Some(recorded) = marker.get("source").filter(|r| python_truthy(r))
            && *recorded != source_plugin_signature(plugin_names, data_dir, extracted_dir)
        {
            warnings.push("source plugin changed since the cache was written; reused terrain/navmesh may not match the new input".to_owned());
        }
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use regen_core::{DataPath, JobKey, JobKind, JobRef, Sink};

    #[test]
    fn terrain_restore_rewrites_stage_files_copies_the_rest_and_skips_objects() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cache = land_cache_asset_root(root);
        let write = |path: PathBuf, bytes: &[u8]| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        };
        write(cache.join("data/Textures/Terrain/W/W.4.0.0.dds"), b"cached lod");
        write(cache.join("data/Textures/Terrain/W/new.dds"), b"cached new");
        write(cache.join("data/Textures/Terrain/W/Objects/x.dds"), b"objects");
        write(cache.join("Terrain/W.btd4"), b"btd4");

        let sink = Sink::loose(root.join("data"));
        let by = JobRef { kind: JobKind::LodTile, key: JobKey::new(JobKind::LodTile, b"tile", &[]) };
        let lod = DataPath::new("Textures/Terrain/W/W.4.0.0.dds").unwrap();
        sink.put(&lod, b"fresh lod", by).unwrap();

        assert_eq!(restore_land_cache_terrain_assets_through(root, &sink).unwrap(), 3);
        assert_eq!(source_vfs::read(root.join("data/Textures/Terrain/W/W.4.0.0.dds")).unwrap(), b"cached lod");
        assert_eq!(source_vfs::read(root.join("data/Textures/Terrain/W/new.dds")).unwrap(), b"cached new");
        assert!(!root.join("data/Textures/Terrain/W/Objects/x.dds").exists());
        assert_eq!(source_vfs::read(root.join("Terrain/W.btd4")).unwrap(), b"btd4");
        let receipts = sink.receipts();
        assert_eq!(receipts.len(), 2);
        let rewritten = receipts.iter().find(|r| r.path == lod).unwrap();
        assert_eq!((rewritten.by, rewritten.blake3), (by, *blake3::hash(b"cached lod").as_bytes()));
    }
}
