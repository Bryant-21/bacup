use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use mk_core::py_json::dumps_indent2_unicode;
use serde_json::{Map, Value, json};

use crate::catalogs::source::{Plugin, raw_hex, sha256_bytes, sha256_file};
use crate::tales_ui::common::{Newline, write_manifest, write_text};
use crate::tales_ui::fullscreen_map::PLUGIN_ASSETS_REL;
use crate::tales_ui::fullscreen_map::regions::{merged_fields, name as localized_text};
use crate::tales_ui::image_ops::{self, Rgba};
use crate::tales_ui::hud_source::invalid;
use crate::tales_ui::{Result, TalesUiError};

const OUTPUT: &str = "missions";
const LANGUAGE: &str = "English";
const DISTRICT_ICONS: [u64; 5] = [1, 3, 4, 10, 35];

pub const EXPEDITIONS: &[(&str, &str)] = &[
    ("6baa3d", "expeditions_atlanticcity02.dds"),
    ("6b231c", "expeditions_atlanticcity01.dds"),
    ("6274ec", "expeditions_thepitt01.dds"),
    ("648280", "expeditions_thepitt04.dds"),
];

type SpriteSpec = (&'static str, &'static str, u32);

pub const SPRITES: &[(&str, &[SpriteSpec])] = &[
    ("dailyopsiconlibrary.swf", &[("uplink", "DOMode_Uplink", 1), ("decryption", "DOMode_Uplink2", 1)]),
    (
        "expeditions.swf",
        &[("outline-pitt", "Expeditions_fla.DottedLines_", 1), ("outline-atlanticcity", "Expeditions_fla.DottedLines_", 2)],
    ),
    (
        "mapmarkerslibrary.swf",
        &[
            ("district-icon-1", "CityMarker", 1),
            ("district-icon-3", "FactoryMarker", 1),
            ("district-icon-4", "MonumentMarker", 1),
            ("district-icon-10", "TownRuinsMarker", 1),
            ("district-icon-35", "PierMarker", 1),
            ("camp", "DefaultCampMarker", 1),
        ],
    ),
    ("recentactivity.swf", &[("nuke-zone", "NukeDroppedIcon", 1), ("nuke-inbound", "NukeDropIcon", 1)]),
];

fn object_id(fields: &Map<String, Value>, key: &str) -> String {
    fields
        .get(key)
        .and_then(|value| value.pointer("/reference/object_id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase()
}

fn district_entry(identifier: &str, fields: &Map<String, Value>) -> Result<Map<String, Value>> {
    let text = |key: &str| localized_text(fields.get(key).unwrap_or(&Value::Null), LANGUAGE);
    let title = text("Name");
    if title.is_empty() {
        return invalid(format!("Unresolved Expedition district name {identifier}: {:?}", fields.get("Name")));
    }
    let mut entry = Map::new();
    entry.insert("id".into(), json!(identifier));
    entry.insert("name".into(), json!(title));
    entry.insert("description".into(), json!(text("Description")));
    entry.insert("texture".into(), json!(fields.get("Image").and_then(Value::as_str).unwrap_or("")));
    Ok(entry)
}

fn read_expedition_catalog(plugin: &Plugin) -> Result<Value> {
    let mut records: IndexMap<String, Map<String, Value>> = IndexMap::new();
    for row in plugin.index_rows("DIST")? {
        let record = plugin.authoring_record(row.4)?.unwrap_or_else(|| json!({}));
        records.insert(format!("{:06x}", row.3), merged_fields(&record));
    }
    let mut locations: IndexMap<String, Map<String, Value>> = IndexMap::new();
    let mut districts = Vec::new();
    for (key, fields) in &records {
        let parent = object_id(fields, "ParentDistrict");
        let Some(parent_fields) = records.get(&parent) else { continue };
        if !locations.contains_key(&parent) {
            let mut location = district_entry(&parent, parent_fields)?;
            let outline = match parent.as_str() {
                "75ec22" => "outline-pitt",
                "75ec23" => "outline-atlanticcity",
                _ => "",
            };
            location.insert("outline".into(), json!(outline));
            locations.insert(parent.clone(), location);
        }
        let mut district = district_entry(key, fields)?;
        let position = fields.get("Position");
        let coordinate = |axis: &str| position.and_then(|p| p.get(axis)).cloned().unwrap_or(json!(0.5));
        district.insert("location".into(), json!(parent));
        district.insert("x".into(), coordinate("Float320"));
        district.insert("y".into(), coordinate("Float321"));
        let icon = raw_hex(fields.get("DICO").unwrap_or(&Value::Null)).iter().rev().fold(0u64, |n, b| n << 8 | u64::from(*b));
        let icon_name = if DISTRICT_ICONS.contains(&icon) { format!("district-icon-{icon}") } else { String::new() };
        district.insert("icon".into(), json!(icon_name));
        let quest = object_id(fields, "Quest");
        district.insert("quest".into(), json!(quest));
        if !quest.is_empty() {
            let quest_id = u32::from_str_radix(&quest, 16).or_else(|e| invalid(format!("Invalid quest id {quest}: {e}")))?;
            let quest_record = plugin.authoring_record(quest_id)?.unwrap_or_else(|| json!({}));
            let description = localized_text(merged_fields(&quest_record).get("DESC").unwrap_or(&Value::Null), LANGUAGE);
            district.insert("missionDescription".into(), json!(description));
        }
        districts.push(Value::Object(district));
    }
    Ok(json!({
        "version": 1,
        "locations": locations.into_values().map(Value::Object).collect::<Vec<_>>(),
        "districts": districts,
    }))
}

/// Export names a spec's symbol selects (exact, or prefix for a trailing `_`).
fn matching_exports<'a>(symbols: &'a [(u16, String)], symbol: &str) -> Vec<&'a str> {
    symbols
        .iter()
        .map(|(_, export)| export.as_str())
        .filter(|export| *export == symbol || (symbol.ends_with('_') && export.starts_with(symbol)))
        .collect()
}

fn export_sprite(movie: &Path, data: &[u8], export: &str, frame: u32) -> Result<Rgba> {
    let png = swf_native::render_symbol_png(data, export, frame as u16, 2.0).or_else(|error| {
        invalid(format!(
            "Mission artwork {}, {export}, frame {frame}: {error}",
            movie.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
        ))
    })?;
    image_ops::load_png(&png)
}

fn relative(path: &Path, root: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

struct Emitter<'a> {
    source_root: &'a Path,
    output_data: &'a Path,
    files: Vec<Value>,
}

impl Emitter<'_> {
    fn emit(&mut self, source: &Path, name: &str, image: &Rgba, symbol: Option<&str>, frame: Option<u32>) -> Result<()> {
        let pixels = image_ops::align_to_blocks(image, false);
        if pixels.alpha_bbox().is_none() {
            return invalid(format!("Empty mission map artwork: {}", source.display()));
        }
        let destination = image_ops::write_ui_dds(
            &pixels,
            &self.output_data.join(PLUGIN_ASSETS_REL).join(OUTPUT).join(format!("{name}.dds")),
            false,
        )?;
        self.files.push(json!({
            "path": relative(&destination, self.output_data),
            "source": relative(source, self.source_root),
            "source_sha256": sha256_file(source)?,
            "symbol": symbol,
            "frame": frame,
            "width": pixels.width,
            "height": pixels.height,
            "sha256": sha256_file(&destination)?,
        }));
        Ok(())
    }
}

/// `source`: the FO76 source plugin (opened with its strings) and its sha256.
pub fn convert(source_root: &Path, output_mod: &Path, source: Option<(&Plugin, &str)>) -> Result<Value> {
    let textures = source_root.join("textures/interface/expeditions");
    let sources: Vec<PathBuf> = SPRITES
        .iter()
        .map(|(movie, _)| source_root.join("interface").join(movie))
        .chain(EXPEDITIONS.iter().map(|(_, file)| textures.join(file)))
        .collect();
    if let Some(missing) = sources.iter().find(|source| !source_vfs::is_file(&source)) {
        return Err(TalesUiError::NotFound(format!("Mission map artwork has not been extracted: {}", missing.display())));
    }
    let mut catalog = source.map(|(plugin, _)| read_expedition_catalog(plugin)).transpose()?;
    let mut emitter = Emitter { source_root, output_data: output_mod, files: Vec::new() };

    for (filename, specs) in SPRITES {
        let movie = source_root.join("interface").join(filename);
        let data = crate::util::named_fs::source::read(&movie)?;
        let symbols = swf_native::list_symbols(&data).map_err(TalesUiError::Swf)?;
        for (name, symbol, frame) in *specs {
            let matches = matching_exports(&symbols, symbol);
            let [export] = matches.as_slice() else {
                return invalid(format!("Expected one mission UI sprite named {symbol}"));
            };
            let image = export_sprite(&movie, &data, export, *frame)?;
            emitter.emit(&movie, name, &image, Some(export), Some(*frame))?;
        }
    }
    for (quest, file) in EXPEDITIONS {
        let image = image_ops::load_dds(&textures.join(file))?;
        emitter.emit(&textures.join(file), &format!("expedition-{quest}"), &image, None, None)?;
    }
    if let (Some(catalog), Some((plugin, source_sha256))) = (catalog.as_mut(), source) {
        for group in ["locations", "districts"] {
            for entry in catalog[group].as_array_mut().into_iter().flatten() {
                let entry = entry.as_object_mut().expect("catalog entries are objects");
                let filename = entry.shift_remove("texture").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                let plain_name = Path::new(&filename).file_name().is_some_and(|n| n.to_string_lossy() == filename);
                if !plain_name || !filename.to_lowercase().ends_with(".dds") {
                    return invalid(format!("Invalid Expedition artwork path: {filename}"));
                }
                let name = format!("district-{}", entry["id"].as_str().unwrap_or(""));
                let image = image_ops::load_dds(&textures.join(&filename))?;
                emitter.emit(&textures.join(&filename), &name, &image, None, None)?;
                entry.insert("image".into(), json!(format!("{OUTPUT}/{name}.dds")));
            }
        }
        let destination = output_mod.join(PLUGIN_ASSETS_REL).join(OUTPUT).join("catalog.json");
        write_text(&destination, &(dumps_indent2_unicode(catalog) + "\n"), Newline::Crlf)?;
        emitter.files.push(json!({
            "path": relative(&destination, output_mod),
            "source": plugin.file_name,
            "language": LANGUAGE,
            "source_sha256": source_sha256,
            "sha256": sha256_bytes(&crate::util::named_fs::source::read(&destination)?),
        }));
    }
    let manifest = json!({"version": 2, "files": emitter.files});
    write_manifest(&output_mod.join(PLUGIN_ASSETS_REL).join(OUTPUT).join("conversion.json"), &manifest, Newline::Crlf)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_symbols_match_every_numbered_export() {
        let symbols = vec![(1, "Expeditions_fla.DottedLines_30".to_string()), (2, "Other".to_string())];
        assert_eq!(matching_exports(&symbols, "Expeditions_fla.DottedLines_"), ["Expeditions_fla.DottedLines_30"]);
        assert_eq!(matching_exports(&symbols, "Other"), ["Other"]);
        assert!(matching_exports(&symbols, "Oth").is_empty());
    }
}
