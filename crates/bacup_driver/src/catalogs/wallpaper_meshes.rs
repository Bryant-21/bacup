//! Mesh half of the CAMP wallpapers emitter.
//!
//! Most `_wallpaper` meshes lack the base wall's connect points, and a few its navmesh cutters.
//! Swapped in as they are, a wall would stop taking snapped pieces and NPCs would stop pathing
//! through its doorway, so each takes the base mesh's.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use nif_core_native::model::{NifBlock, NifFile, NifValue};
use nif_core_native::operations::copy::copy_blocks;
use serde_json::{Map, Value, json};

use super::source::*;

fn children(block: &NifBlock) -> Vec<usize> {
    match block.get_field("Children") {
        Some(NifValue::Array(items)) => items.iter().map(NifValue::as_i64).filter(|&id| id >= 0).map(|id| id as usize).collect(),
        _ => Vec::new(),
    }
}

fn name_of(block: &NifBlock) -> Option<&str> {
    match block.get_field("Name") {
        Some(NifValue::String(name)) => Some(name),
        _ => None,
    }
}

fn append(block: &mut NifBlock, field: &str, count: &str, value: usize) {
    let mut values = match block.get_field(field) {
        Some(NifValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    values.push(NifValue::Ref(value as i32));
    block.set_field(count, NifValue::UInt(values.len() as u64));
    block.set_field(field, NifValue::Array(values));
}

fn cutters(nif: &NifFile) -> Vec<usize> {
    children(&nif.blocks[0])
        .into_iter()
        .filter(|&child| name_of(&nif.blocks[child]).is_some_and(|name| name.to_lowercase().contains("navmeshcut")))
        .collect()
}

fn connect_points(nif: &NifFile) -> Vec<usize> {
    match nif.blocks[0].get_field("Extra Data List") {
        Some(NifValue::Array(items)) => items
            .iter()
            .map(NifValue::as_i64)
            .filter(|&extra| extra >= 0 && nif.blocks[extra as usize].type_name == "BSConnectPoint::Parents")
            .map(|extra| extra as usize)
            .collect(),
        _ => Vec::new(),
    }
}

fn bsx(nif: &NifFile) -> Option<usize> {
    nif.blocks.iter().position(|block| block.type_name == "BSXFlags")
}

fn identity(block: &NifBlock) -> bool {
    const EPSILON: f32 = 1e-4;
    let translation_ok = match block.get_field("Translation") {
        Some(NifValue::Vec3(values)) => values.iter().all(|v| v.abs() < EPSILON),
        _ => true,
    };
    let scale = match block.get_field("Scale") {
        Some(NifValue::Float(scale)) if *scale != 0.0 => *scale as f32,
        _ => 1.0,
    };
    let rotation_ok = match block.get_field("Rotation") {
        Some(NifValue::Matrix33(matrix)) => (0..3).all(|row| (0..3).all(|col| (matrix[row][col] - f32::from(row == col)).abs() < EPSILON)),
        _ => true,
    };
    translation_ok && (scale - 1.0).abs() < EPSILON && rotation_ok
}

/// The one collision object sharing the cutters' physics system, if it sits where the wallpaper
/// mesh's root can carry it unchanged: on the root, or on a root child with no transform.
fn wall_collision(nif: &NifFile, cutters: &[usize]) -> Option<usize> {
    let systems: HashSet<i64> = cutters
        .iter()
        .filter_map(|&cutter| nif.blocks[cutter].get_field("Collision Object").map(NifValue::as_i64).filter(|&co| co >= 0))
        .filter_map(|co| nif.blocks[co as usize].get_field("Data").map(NifValue::as_i64))
        .collect();
    let cutter_ids: HashSet<i64> = cutters.iter().map(|&c| c as i64).collect();
    let found: Vec<usize> = nif
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| {
            block.type_name == "bhkNPCollisionObject"
                && block.get_field("Data").is_some_and(|data| systems.contains(&data.as_i64()))
                && !block.get_field("Target").is_some_and(|target| cutter_ids.contains(&target.as_i64()))
        })
        .map(|(index, _)| index)
        .collect();
    let [only] = found[..] else { return None };
    let target = nif.blocks[only].get_field("Target").map(NifValue::as_i64);
    match target {
        Some(0) => Some(only),
        Some(target)
            if target >= 0 && children(&nif.blocks[0]).contains(&(target as usize)) && identity(&nif.blocks[target as usize]) =>
        {
            Some(only)
        }
        _ => None,
    }
}

fn copy(base: &NifFile, wallpaper: &mut NifFile, block_ids: &[usize]) -> HashMap<usize, usize> {
    for &block_id in block_ids {
        if let Some(name) = name_of(&base.blocks[block_id]) {
            wallpaper.add_string(name);
        }
    }
    copy_blocks(base, block_ids, wallpaper, None)
}

/// Gives the wallpaper mesh the base wall's connect points and, when it has none, its navmesh
/// cutters. A cutter is a body in the wall's own physics system, so the wall collision comes with
/// it and replaces the wallpaper mesh's. Returns what changed and what could not be.
pub fn adopt_base_fixtures(base: &NifFile, wallpaper: &mut NifFile) -> (Vec<&'static str>, Vec<&'static str>) {
    let mut changed = Vec::new();
    if !connect_points(base).is_empty() && connect_points(wallpaper).is_empty() {
        let names: HashSet<Option<&str>> = wallpaper.blocks.iter().map(name_of).collect();
        let mut parents: HashSet<String> = HashSet::new();
        for extra in connect_points(base) {
            if let Some(NifValue::Array(points)) = base.blocks[extra].get_field("Connect Points") {
                for point in points {
                    if let NifValue::Struct(fields) = point
                        && let Some(NifValue::String(parent)) = fields.get("Parent")
                    {
                        parents.insert(parent.clone());
                    }
                }
            }
        }
        let nodes: Vec<usize> = children(&base.blocks[0])
            .into_iter()
            .filter(|&child| name_of(&base.blocks[child]).is_some_and(|name| parents.contains(name) && !names.contains(&Some(name))))
            .collect();
        let extras = connect_points(base);
        let ids: Vec<usize> = extras.iter().chain(&nodes).copied().collect();
        let copied = copy(base, wallpaper, &ids);
        for extra in &extras {
            append(&mut wallpaper.blocks[0], "Extra Data List", "Num Extra Data List", copied[extra]);
        }
        for node in &nodes {
            append(&mut wallpaper.blocks[0], "Children", "Num Children", copied[node]);
        }
        changed.push("connect points");
    }
    let base_cutters = cutters(base);
    if base_cutters.is_empty() || !cutters(wallpaper).is_empty() {
        return (changed, Vec::new());
    }
    let Some(collision) = wall_collision(base, &base_cutters) else { return (changed, vec!["navmesh cutters"]) };
    let own: Vec<usize> =
        wallpaper.blocks.iter().enumerate().filter(|(_, block)| block.type_name == "bhkNPCollisionObject").map(|(i, _)| i).collect();
    let mut remove: Vec<usize> = own.clone();
    for &index in &own {
        if let Some(system) = wallpaper.blocks[index].get_field("Data").map(NifValue::as_i64).filter(|&data| data >= 0) {
            remove.push(system as usize);
        }
    }
    remove.sort_unstable();
    remove.dedup();
    wallpaper.remove_blocks(&remove);
    let mut ids = vec![collision];
    ids.extend(&base_cutters);
    let copied = copy(base, wallpaper, &ids);
    wallpaper.blocks[0].set_field("Collision Object", NifValue::Ref(copied[&collision] as i32));
    wallpaper.blocks[copied[&collision]].set_field("Target", NifValue::Ref(0));
    for cutter in &base_cutters {
        append(&mut wallpaper.blocks[0], "Children", "Num Children", copied[cutter]);
    }
    if let (Some(base_bsx), Some(own_bsx)) = (bsx(base), bsx(wallpaper))
        && let Some(flags) = base.blocks[base_bsx].get_field("Integer Data").cloned()
    {
        wallpaper.blocks[own_bsx].set_field("Integer Data", flags);
    }
    changed.push("navmesh cutters");
    (changed, Vec::new())
}

fn load(path: &Path) -> Result<NifFile> {
    NifFile::load(path).map_err(|error| CatalogError::Invalid(error.to_string()))
}

fn save(nif: &mut NifFile, path: &Path) -> Result<()> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let pending = path.with_file_name(format!(".{name}.{}.tmp.nif", std::process::id()));
    let outcome = nif.save(Some(pending.clone())).map_err(|error| CatalogError::Invalid(error.to_string())).and_then(|()| Ok(crate::util::named_fs::rename(&pending, path)?));
    if outcome.is_err() {
        let _ = std::fs::remove_file(&pending);
    }
    outcome
}

fn mesh_file(meshes: &Path, relative: &str) -> PathBuf {
    meshes.join(relative.replace('\\', "/"))
}

/// Repairs every `_wallpaper` mesh named by `model_swaps` (swap list -> [original, replacement] pairs).
pub fn prepare_wallpaper_meshes(meshes: &Path, model_swaps: &Map<String, Value>) -> Result<Value> {
    let (mut repaired, mut missing, mut unrepaired) = (Vec::new(), Vec::new(), Vec::new());
    let mut unchanged = 0;
    let mut seen: HashSet<&str> = HashSet::new();
    for pairs in model_swaps.values() {
        for pair in pairs.as_array().into_iter().flatten() {
            let (Some(original), Some(replacement)) = (pair[0].as_str(), pair[1].as_str()) else { continue };
            if !seen.insert(replacement) {
                continue;
            }
            let (base_path, wallpaper_path) = (mesh_file(meshes, original), mesh_file(meshes, replacement));
            if !source_vfs::is_file(&base_path) || !source_vfs::is_file(&wallpaper_path) {
                missing.push(json!(replacement));
                continue;
            }
            let mut wallpaper = load(&wallpaper_path)?;
            let (changed, unfixed) = adopt_base_fixtures(&load(&base_path)?, &mut wallpaper);
            if !unfixed.is_empty() {
                unrepaired.push(json!({"mesh": replacement, "missing": unfixed}));
            }
            if changed.is_empty() {
                unchanged += 1;
            } else {
                save(&mut wallpaper, &wallpaper_path)?;
                repaired.push(json!({"mesh": replacement, "changed": changed}));
            }
        }
    }
    Ok(json!({"repaired": repaired, "unchanged": unchanged, "missing": missing, "unrepaired": unrepaired}))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn matches_baseline_on_cutterless_wallpaper_meshes() {
        let Some(parity) = parity::parity_dir() else { return };
        let fixtures = parity.join("b2/camp_wallpaper_meshes");
        let Ok(swaps) = source_vfs::read_to_string(fixtures.join("swaps.json")) else {
            eprintln!("skipped {}: wallpaper fixtures are not available", module_path!());
            return;
        };
        let swaps: Map<String, Value> = serde_json::from_str(&swaps).unwrap();
        let work = tempfile::tempdir().unwrap();
        for entry in walkdir::WalkDir::new(fixtures.join("in")).into_iter().flatten().filter(|e| e.file_type().is_file()) {
            let relative = entry.path().strip_prefix(fixtures.join("in")).unwrap();
            let destination = work.path().join(relative);
            std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
            source_vfs::copy(entry.path(), destination).unwrap();
        }
        let report = prepare_wallpaper_meshes(work.path(), &swaps).unwrap();

        let golden: Value = serde_json::from_str(&source_vfs::read_to_string(parity.join("b2/camp_wallpaper_meshes.json")).unwrap()).unwrap();
        assert_eq!(report, golden["report"]);
        let mut hashes: BTreeMap<String, String> = BTreeMap::new();
        for pair in swaps["fixture"].as_array().unwrap() {
            let replacement = pair[1].as_str().unwrap();
            hashes.insert(replacement.to_string(), sha256_bytes(&source_vfs::read(mesh_file(work.path(), replacement)).unwrap()));
        }
        assert_eq!(json!(hashes), golden["sha256"]);
    }
}
