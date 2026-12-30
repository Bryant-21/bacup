use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};

use super::PLUGIN_ASSETS_REL;
use crate::catalogs::animation_bridge::dumps_indent1;
use crate::catalogs::source::Plugin;
use crate::tales_ui::common::{Newline, write_text};
use crate::tales_ui::image_ops::{self, Gray, Rgba};
use crate::tales_ui::{Result, TalesUiError};

pub const MARKER_LIBRARY_REL: &str = "interface/mapmarkerlibrary.swf";
const EXTRA_LIBRARIES_REL: [&str; 2] = ["interface/mapmarkers.swf", "interface/mapmarkerslibrary.swf"];
const CELL: usize = 256;
const COLUMNS: usize = 24;
const ICON_SIZE: usize = 224;
const RENDER_SCALE: f32 = 12.0;
// Luma bounds of the four tint bands (shadow, dim, mid, bright), as the map's own atlas tool splits them.
const BAND_LIMITS: [f64; 3] = [0.12, 0.68, 0.93];

// Markers FO76 records only with a generic type (door, quest, event...) whose own symbol exists.
const SYMBOL_OVERRIDES: &[(u32, &str)] = &[
    (0x0009A0CA, "CultistMarker"), (0x000616AC, "SpaceStationMarker"), (0x000616B5, "CultistMarker"),
    (0x0013E278, "BloodEagleMarker"), (0x002C7635, "HammerWingMarker"), (0x00356BEF, "BloodEagleMarker"),
    (0x00356BF6, "BloodEagleMarker"), (0x00356BFC, "BloodEagleMarker"), (0x00356C16, "BloodEagleMarker"),
    (0x00356C2A, "BloodEagleMarker"), (0x00356C2C, "BloodEagleMarker"), (0x0039199A, "BloodEagleMarker"),
    (0x003919B1, "BloodEagleMarker"), (0x003919CF, "CultistMarker"), (0x003919E6, "BloodEagleMarker"),
    (0x003919F1, "BloodEagleMarker"), (0x003942AC, "CultistMarker"), (0x003A58AC, "GleamingDepthsMarker"),
    (0x004F55B2, "BloodEagleMarker"), (0x00501FB3, "BloodEagleMarker"), (0x00553505, "BloodEagleMarker"),
    (0x00586D29, "BloodEagleMarker"), (0x00586D2B, "BloodEagleMarker"), (0x00586D2F, "CultistMarker"),
    (0x00586D32, "CultistMarker"), (0x00590275, "CultistMarker"), (0x0058D8BE, "Vault79Marker"),
    (0x005E9578, "Vault51Marker"), (0x0072630D, "CultistMarker"),
    (0x007E808C, "HighwayTownMarker"),
];

pub fn marker_symbols(source_plugin: &Plugin) -> Result<BTreeMap<u32, String>> {
    let schema = esp_authoring_core::schema_meta::get_schema("fo76").map_err(|e| TalesUiError::Invalid(e.to_string()))?;
    let labels = &schema.enums.get("REFR.TNAM.type").ok_or_else(|| TalesUiError::Invalid("REFR.TNAM.type enum missing".into()))?.labels;
    let label_of = |kind: u16| labels.iter().rev().find(|(value, _)| value.as_u64() == Some(u64::from(kind))).map(|(_, text)| text);
    let mut symbols = BTreeMap::new();
    for (object_id, kind) in conversion_native::map_markers::collect_handle(source_plugin.id()).map_err(|error| TalesUiError::Invalid(error.to_string()))? {
        if let Some(label) = label_of(kind).filter(|label| !label.is_empty()) {
            symbols.insert(object_id, label.clone());
        }
    }
    for (object_id, symbol) in SYMBOL_OVERRIDES.iter() {
        symbols.insert(*object_id, symbol.to_string());
    }
    Ok(symbols)
}

fn band(luma: u8) -> usize {
    let value = f64::from(luma) / 255.0;
    BAND_LIMITS.iter().filter(|limit| value >= **limit).count()
}

/// The shape cell (white silhouette) and four band masks for one rendered icon, each `CELL` square.
pub fn icon_cells(icon: &Rgba) -> Vec<Rgba> {
    let alpha = icon.channel(3);
    let luma = icon.to_l();
    // Classify at source resolution, then shrink coverage so tint boundaries stay antialiased.
    let white = |mask: &Gray| {
        let shrunk = mask.thumbnail(ICON_SIZE, ICON_SIZE);
        let mut coverage = Gray::new(CELL, CELL);
        coverage.paste(&shrunk, (((CELL - shrunk.width) / 2) as i64, ((CELL - shrunk.height) / 2) as i64));
        let mut cell = Rgba::new(CELL, CELL, [255, 255, 255, 0]);
        cell.putalpha(&coverage);
        cell
    };
    let mut cells = vec![white(&alpha)];
    for target in 0..4 {
        let mut lut = [0u8; 256];
        for (value, slot) in lut.iter_mut().enumerate() {
            *slot = if band(value as u8) == target { 255 } else { 0 };
        }
        cells.push(white(&luma.point(&lut).multiply(&alpha)));
    }
    cells
}

pub fn build_atlas(icons: &BTreeMap<String, Rgba>) -> (Rgba, Value) {
    let rows = (icons.len() * 5).div_ceil(COLUMNS).max(1);
    let mut atlas = Rgba::new(COLUMNS * CELL, rows * CELL, [0; 4]);
    let (width, height) = (atlas.width, atlas.height);
    let rect = |slot: usize| {
        let (x, y) = (slot % COLUMNS, slot / COLUMNS);
        json!([
            (x * CELL) as f64 / width as f64,
            (y * CELL) as f64 / height as f64,
            ((x + 1) * CELL) as f64 / width as f64,
            ((y + 1) * CELL) as f64 / height as f64,
        ])
    };
    let mut entries = serde_json::Map::new();
    for (index, (name, icon)) in icons.iter().enumerate() {
        let slot = index * 5;
        for (offset, cell) in icon_cells(icon).iter().enumerate() {
            let at = slot + offset;
            atlas.paste(cell, ((at % COLUMNS * CELL) as i64, (at / COLUMNS * CELL) as i64));
        }
        let bands: Vec<Value> = (1..5).map(|band| rect(slot + band)).collect();
        entries.insert(name.clone(), json!({"tintable": true, "shape": rect(slot), "bands": bands}));
    }
    let manifest = json!({
        "version": 1, "texture": "markers.dds", "width": width, "height": height, "cell": CELL, "icons": entries,
    });
    (atlas, manifest)
}

/// Each symbol comes from the first library that exports it; the second value lists names that failed.
pub fn render_symbols(libraries: &[Vec<u8>], names: &BTreeSet<String>) -> Result<(BTreeMap<String, Rgba>, Vec<String>)> {
    let (mut rendered, mut failed) = (BTreeMap::new(), Vec::new());
    for name in names {
        match libraries.iter().find_map(|library| swf_native::render_symbol_png(library, name, 1, RENDER_SCALE).ok()) {
            Some(png) => {
                rendered.insert(name.clone(), image_ops::load_png(&png)?);
            }
            None => failed.push(name.clone()),
        }
    }
    Ok((rendered, failed))
}

/// Writes maps/appalachia/markers.json and icons/{atlas.json,markers.dds} into the converted mod.
pub fn export_marker_icons(source_data_dir: &Path, source_plugin: &Plugin, mod_root: &Path) -> Result<Value> {
    let symbols = marker_symbols(source_plugin)?;
    let library_path = source_data_dir.join(MARKER_LIBRARY_REL);
    let library = source_vfs::read(&library_path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => TalesUiError::NotFound(format!("{}: not found", library_path.display())),
        _ => TalesUiError::Io(error),
    })?;
    let mut libraries = vec![library];
    // Player-location and waypoint markers ship in these two other FO76 map SWFs, not the main library.
    libraries.extend(EXTRA_LIBRARIES_REL.iter().filter_map(|rel| source_vfs::read(source_data_dir.join(rel)).ok()));
    let names: BTreeSet<String> = symbols.values().cloned().collect();
    let (rendered, failed) = render_symbols(&libraries, &names)?;
    let (atlas, manifest) = build_atlas(&rendered);

    let pack = mod_root.join(PLUGIN_ASSETS_REL).join("maps/appalachia");
    let icons_dir = pack.join("icons");
    crate::util::named_fs::create_dir_all(&icons_dir)?;
    image_ops::write_ui_dds(&atlas, &icons_dir.join("markers.dds"), false)?;
    write_text(&icons_dir.join("atlas.json"), &(dumps_indent1(&manifest) + "\n"), Newline::Crlf)?;
    let markers: Vec<String> = symbols
        .iter()
        .filter(|(_, symbol)| rendered.contains_key(*symbol))
        .map(|(id, symbol)| format!("{{\"id\": \"{id:06X}\", \"sym\": {}}}", Value::from(symbol.as_str())))
        .collect();
    let text = format!("{{\"version\": 1, \"markers\": [{}]}}\n", markers.join(", "));
    write_text(&pack.join("markers.json"), &text, Newline::Crlf)?;
    Ok(json!({"markers": markers.len(), "icons": rendered.len(), "failed_symbols": failed}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_symbols_falls_back_to_later_libraries() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted/fo76/interface");
        let read = |name: &str| source_vfs::read(dir.join(name));
        let (Ok(main), Ok(player), Ok(waypoint)) = (read("mapmarkerlibrary.swf"), read("mapmarkers.swf"), read("mapmarkerslibrary.swf")) else {
            return;
        };
        let names: BTreeSet<String> = ["PlayerLocMarker", "WaypointMarker", "CabinMarker"].map(String::from).into();
        let (rendered, failed) = render_symbols(&[main.clone()], &names).unwrap();
        assert_eq!(failed, ["PlayerLocMarker", "WaypointMarker"]);
        assert!(rendered.contains_key("CabinMarker"));
        let (rendered, failed) = render_symbols(&[main, player, waypoint], &names).unwrap();
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(rendered.len(), 3);
    }
}