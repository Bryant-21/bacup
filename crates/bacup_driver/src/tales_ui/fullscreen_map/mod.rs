pub mod markers;
pub mod regions;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::assets::skyrim_papyrus::cp1252_char;
use crate::catalogs::source::Plugin;
use crate::tales_ui::common::{Newline, write_manifest};
use crate::tales_ui::image_ops::{self, Rgba};
use crate::tales_ui::Result;

pub const PLUGIN_ASSETS_REL: &str = "F4SE/Plugins/FusionMap";
const VIEW_MAPS_REL: &str = "F4SE/Plugins/FusionMap/maps";

fn safe_id(value: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in value.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('-');
            in_run = true;
        }
    }
    let clean = out.trim_matches('-');
    if clean.is_empty() { "worldspace".into() } else { clean.into() }
}

fn decode_path(data: &[u8]) -> String {
    let head = data.split(|b| *b == 0).next().unwrap_or(&[]);
    let text: String = head
        .iter()
        .map(|b| match b {
            // Python's cp1252 codec leaves these undefined, so errors="replace" yields U+FFFD.
            0x81 | 0x8d | 0x8f | 0x90 | 0x9d => '\u{fffd}',
            other => cp1252_char(*other),
        })
        .collect();
    text.trim().to_string()
}

fn texture_path(data_root: &Path, value: &str) -> PathBuf {
    let normalized = value.replace('\\', "/");
    let normalized = normalized.trim_start_matches('/');
    let normalized = match normalized.get(..9) {
        Some(head) if head.eq_ignore_ascii_case("textures/") => &normalized[9..],
        _ => normalized,
    };
    data_root.join("Textures").join(normalized)
}

fn write_pack(
    mod_root: &Path,
    worldspace: &str,
    title: &str,
    image: &Rgba,
    calibration: Value,
    discovery: &str,
    pack_id: Option<&str>,
) -> Result<PathBuf> {
    let pack_dir = mod_root.join(VIEW_MAPS_REL).join(pack_id.map_or_else(|| safe_id(worldspace), str::to_string));
    crate::util::named_fs::create_dir_all(&pack_dir)?;
    image_ops::write_ui_dds(image, &pack_dir.join("map.dds"), true)?;
    let manifest = json!({
        "worldspace": worldspace,
        "title": if title.is_empty() { worldspace.to_uppercase() } else { title.to_string() },
        "image": "map.dds",
        "discovery": discovery,
        "calibration": calibration,
    });
    write_manifest(&pack_dir.join("map.json"), &manifest, Newline::Crlf)?;
    Ok(pack_dir)
}

pub fn export_single_map(
    mod_root: &Path,
    source_image: &Path,
    worldspace: &str,
    title: &str,
    calibration: Option<Value>,
    discovery: &str,
    pack_id: Option<&str>,
) -> Result<PathBuf> {
    let image = image_ops::load_dds(source_image)?;
    let calibration = calibration.unwrap_or_else(|| json!({"mode": "mnam"}));
    write_pack(mod_root, worldspace, title, &image, calibration, discovery, pack_id)
}

/// `(EditorID, title, ICON path)` for source WRLD records.
fn worldspace_icon_rows(plugin_path: &Path, source_game: &str) -> Result<Vec<(String, String, String)>> {
    let plugin = Plugin::load(plugin_path, source_game)?;
    let mut rows = Vec::new();
    for (_key, editor_id, _sig, form_id, _raw) in plugin.index_rows("WRLD")? {
        if editor_id.is_empty() {
            continue;
        }
        let (mut icon, mut title) = (String::new(), String::new());
        for (sig, data) in plugin.subrecords(form_id)? {
            if sig == "ICON" && icon.is_empty() {
                icon = decode_path(&data);
            } else if sig == "FULL" && title.is_empty() {
                title = decode_path(&data);
            }
        }
        if !icon.is_empty() {
            rows.push((editor_id, title, icon));
        }
    }
    Ok(rows)
}

pub fn export_legacy_world_maps(mod_root: &Path, source_plugins: &[PathBuf], source_game: &str) -> Result<BTreeSet<String>> {
    let data_root = mod_root.join("data");
    let mut exported = BTreeSet::new();
    for plugin_path in source_plugins.iter().filter(|path| source_vfs::is_file(&path)) {
        for (editor_id, title, icon) in worldspace_icon_rows(plugin_path, source_game)? {
            let source_image = texture_path(&data_root, &icon);
            if !source_vfs::is_file(&source_image) {
                continue;
            }
            export_single_map(mod_root, &source_image, &editor_id, &title, None, "native", None)?;
            exported.insert(editor_id.to_lowercase());
        }
    }
    Ok(exported)
}

struct TerrainTile {
    path: PathBuf,
    level: i64,
    x: i64,
    y: i64,
}

/// `<world>.<level>.<x>.<y>.dds` -> `(level, x, y)`.
fn parse_tile_name(name: &str) -> Option<(i64, i64, i64)> {
    let lower = name.to_lowercase();
    let stem = lower.strip_suffix(".dds")?;
    let mut parts = stem.rsplitn(4, '.');
    let (y, x, level, world) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let number = |text: &str, signed: bool| {
        let digits = if signed { text.strip_prefix('-').unwrap_or(text) } else { text };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse::<i64>().ok()
    };
    (!world.is_empty()).then_some(())?;
    Some((number(level, false)?, number(x, true)?, number(y, true)?))
}

fn terrain_tiles(world_dir: &Path) -> Result<Vec<TerrainTile>> {
    let mut names: Vec<String> = crate::util::named_fs::read_dir(world_dir)?
        .filter_map(|entry| entry.ok())
        .filter(|entry| source_vfs::is_file(&entry.path()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    let mut candidates = Vec::new();
    for name in names {
        let lower = name.to_lowercase();
        if !lower.ends_with(".dds") || lower.trim_end_matches(".dds").ends_with("_msn") {
            continue;
        }
        if let Some((level, x, y)) = parse_tile_name(&name) {
            candidates.push(TerrainTile { path: world_dir.join(&name), level, x, y });
        }
    }
    let Some(coarsest) = candidates.iter().map(|tile| tile.level).max() else { return Ok(Vec::new()) };
    candidates.retain(|tile| tile.level == coarsest);
    Ok(candidates)
}

pub fn export_terrain_world_maps(mod_root: &Path, skip_worldspaces: &BTreeSet<String>) -> Result<BTreeSet<String>> {
    let terrain_root = mod_root.join("data/Textures/terrain");
    let mut exported = BTreeSet::new();
    if !source_vfs::is_dir(&terrain_root) {
        return Ok(exported);
    }
    let mut world_dirs: Vec<PathBuf> =
        crate::util::named_fs::read_dir(&terrain_root)?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| source_vfs::is_dir(&p)).collect();
    world_dirs.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    for world_dir in world_dirs {
        let worldspace = world_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if skip_worldspaces.contains(&worldspace.to_lowercase()) {
            continue;
        }
        let tiles = terrain_tiles(&world_dir)?;
        let Some(first) = tiles.first() else { continue };
        let level = first.level;
        let first_image = image_ops::load_dds(&first.path)?;
        let (tile_w, tile_h) = (first_image.width, first_image.height);
        let (min_x, max_x) = (tiles.iter().map(|t| t.x).min().unwrap_or(0), tiles.iter().map(|t| t.x).max().unwrap_or(0));
        let (min_y, max_y) = (tiles.iter().map(|t| t.y).min().unwrap_or(0), tiles.iter().map(|t| t.y).max().unwrap_or(0));
        let columns = ((max_x - min_x) / level + 1) as usize;
        let rows = ((max_y - min_y) / level + 1) as usize;
        let mut mosaic = Rgba::new(columns * tile_w, rows * tile_h, [0, 0, 0, 255]);
        for tile in &tiles {
            let image = image_ops::load_dds(&tile.path)?;
            if (image.width, image.height) != (tile_w, tile_h) {
                continue;
            }
            let (column, row) = ((tile.x - min_x) / level, (max_y - tile.y) / level);
            mosaic.paste(&image, (column * tile_w as i64, row * tile_h as i64));
        }
        let mut calibration = Map::new();
        calibration.insert("mode".into(), json!("frame"));
        for (key, value) in [
            ("nwCellX", min_x),
            ("nwCellY", max_y + level - 1),
            ("seCellX", max_x + level - 1),
            ("seCellY", min_y),
            ("x0", 0),
            ("y0", 0),
            ("x1", mosaic.width as i64),
            ("y1", mosaic.height as i64),
        ] {
            calibration.insert(key.into(), json!(value));
        }
        write_pack(mod_root, &worldspace, &worldspace.to_uppercase(), &mosaic, Value::Object(calibration), "native", None)?;
        exported.insert(worldspace.to_lowercase());
    }
    Ok(exported)
}

pub fn finalize_converted_world_maps(
    source_game: &str,
    target_game: &str,
    convert_textures: bool,
    mod_root: &Path,
    source_plugins: &[PathBuf],
) -> Result<Vec<String>> {
    let (source_game, target_game) = (source_game.to_lowercase(), target_game.to_lowercase());
    if target_game != "fo4" || !["fo76", "fnv", "fo3", "skyrimse"].contains(&source_game.as_str()) || !convert_textures {
        return Ok(Vec::new());
    }
    let mut exported = BTreeSet::new();
    if source_game == "fnv" || source_game == "fo3" {
        exported.extend(export_legacy_world_maps(mod_root, source_plugins, &source_game)?);
    }
    if source_game != "fo76" {
        let terrain = export_terrain_world_maps(mod_root, &exported)?;
        exported.extend(terrain);
    }
    Ok(exported.into_iter().collect())
}
