//! Photo Mode catalog: poses, overlays and light styles, with the pose clips converted for FO4 and every referenced file copied.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::emote_support::{
    ClipConverter, HUMAN_GRAPH, POWER_ARMOR_GRAPH, consuming_route, english, fields, power_armor_route, reference, sha,
    source_clip, unpack_graph_xml,
};
use super::source::{CatalogError, Plugin, Result, invalid, u32_at, f32_at};
use crate::model::translations::merge_ui_translations;

pub const CATALOG: &str = "F4SE/Plugins/B21_TalesFromAppalachia/photo-mode.json";
const POSE_DIR: &str = "meshes/actors/character/animations/common/photomode";
const PA_DIR: &str = "meshes/actors/powerarmor/animations/paired/photomode";
const DYNAMIC_ANIMS_DIR: &str = "meshes/actors/character/animations/dynamicanims";

fn excluded(editor_id: &str) -> bool {
    editor_id.starts_with("DEBUG_") || editor_id.starts_with("TEMPLATE_")
}

fn raw_fnam(data: &Map<String, Value>) -> Result<Vec<u8>> {
    let raw = data.get("FNAM").ok_or_else(|| CatalogError::Invalid("overlay has no FNAM".into()))?;
    Ok(super::source::raw_hex(raw))
}

/// `<8I` overlay geometry of a PMFT record.
pub fn overlay_geometry(data: &Map<String, Value>) -> Result<Map<String, Value>> {
    let raw = raw_fnam(data)?;
    if raw.len() < 32 {
        return invalid(format!("Unexpected PMFT geometry: {:?}", data.get("FNAM")));
    }
    let word = |index: usize| u32_at(&raw, index * 4);
    let (kind, x, y, width, height, stage_width, stage_height, flags) =
        (word(0), word(1), word(2), word(3), word(4), word(5), word(6), word(7));
    if kind > 1 || width == 0 || height == 0 || stage_width == 0 || stage_height == 0 {
        return invalid(format!("Unexpected PMFT geometry: {:?}", data.get("FNAM")));
    }
    let Value::Object(geometry) = json!({
        "kind": if kind != 0 { "frames" } else { "textures" }, "x": x, "y": y, "width": width, "height": height,
        "stage_width": stage_width, "stage_height": stage_height, "flags": flags,
    }) else {
        unreachable!("object literal")
    };
    Ok(geometry)
}

fn lower_data_path(raw: &str) -> String {
    let path = raw.replace('\\', "/").to_lowercase();
    path.strip_prefix("data/").map(str::to_owned).unwrap_or(path)
}

fn stem_of(path: &str) -> String {
    Path::new(path).file_stem().map(|stem| stem.to_string_lossy().to_lowercase()).unwrap_or_default()
}

struct Builder<'a> {
    plugin: &'a Plugin,
    source_root: &'a Path,
    output_data: &'a Path,
    catalog: Map<String, Value>,
    translations: Vec<(String, String)>,
    written: HashSet<String>,
}

impl Builder<'_> {
    fn list(&mut self, key: &str) -> &mut Vec<Value> {
        self.catalog.get_mut(key).and_then(Value::as_array_mut).expect("catalog list")
    }

    fn write(&mut self, path: &str, original: &[u8], converted: Option<&[u8]>) -> Result<()> {
        if !self.written.insert(path.to_owned()) {
            return Ok(());
        }
        let converted = converted.unwrap_or(original);
        let target = self.output_data.join(path);
        if let Some(parent) = target.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        crate::util::named_fs::write(&target, converted)?;
        self.list("files").push(json!({"path": path, "sha256": sha(converted), "source_sha256": sha(original)}));
        Ok(())
    }

    fn label(&mut self, record: &Value, value: &Value, suffix: &str) -> Result<String> {
        let key = format!("$B21_PM_{}{suffix}", record["form_id"].as_str().unwrap_or_default());
        let text = english(value)?;
        match self.translations.iter_mut().find(|(existing, _)| *existing == key) {
            Some(slot) => slot.1 = text,
            None => self.translations.push((key.clone(), text)),
        }
        Ok(key)
    }

    fn get(&self, local: &str) -> Result<Value> {
        let id = u32::from_str_radix(local, 16).map_err(|_| CatalogError::Invalid(format!("bad form id {local}")))?;
        self.plugin
            .authoring_record(id)?
            .ok_or_else(|| CatalogError::Invalid(format!("Missing source record {local}")))
    }

    fn category(&mut self, local: &str) -> Result<String> {
        let record = self.get(local)?;
        let name = fields(&record).get("Name").cloned().ok_or_else(|| CatalogError::Invalid("category has no Name".into()))?;
        self.label(&record, &name, "")
    }

    fn sound_files(&mut self, record: &Value, seen: &mut HashSet<String>) -> Result<()> {
        let form_id = record["form_id"].as_str().unwrap_or_default().to_owned();
        if !seen.insert(form_id) {
            return Ok(());
        }
        for entry in record["fields"].as_array().into_iter().flatten() {
            if let Some(sound) = entry.get("Sound").and_then(Value::as_str) {
                let mut path = lower_data_path(sound);
                let xwm = Path::new(&path).with_extension("xwm");
                if !source_vfs::is_file(&self.source_root.join(&path)) && source_vfs::is_file(&self.source_root.join(&xwm)) {
                    path = xwm.to_string_lossy().replace('\\', "/");
                }
                let bytes = crate::util::named_fs::source::read(self.source_root.join(&path))?;
                self.write(&path, &bytes, None)?;
            }
            if let Some(descriptor) = entry.get("Descriptor") {
                let next = self.get(&reference(descriptor)?)?;
                self.sound_files(&next, seen)?;
            }
        }
        Ok(())
    }
}

/// `plugin`: the FO76 source plugin, opened with its strings.
pub fn convert_catalog(source_root: &Path, output_data: &Path, plugin: &Plugin, target_root: &Path) -> Result<Value> {
    let human_xml = unpack_graph_xml(&target_root.join(HUMAN_GRAPH))?;
    let mut route = consuming_route(&human_xml, "dyn_ActivationLoop")?;
    let pa_xml = unpack_graph_xml(&target_root.join(POWER_ARMOR_GRAPH))?;
    route["power_armor"] = power_armor_route(&pa_xml, &route)?;
    let mut clips = ClipConverter::new(source_root, target_root)?;

    let Value::Object(catalog) = json!({
        "schema_version": 1, "source_plugin": "SeventySix.esm", "playback_route": route,
        "poses": [], "frames": [], "textures": [], "lights": [], "files": [], "skipped": [],
    }) else {
        unreachable!("object literal")
    };
    let mut builder = Builder {
        plugin,
        source_root,
        output_data,
        catalog,
        translations: Vec::new(),
        written: HashSet::new(),
    };
    // Duplicate editor ids: the later row wins, as in a dict.
    let mut sounds: Vec<(String, u32)> = Vec::new();
    for (_, editor_id, _, _, raw) in plugin.index_rows("SNDR")? {
        match sounds.iter_mut().find(|(existing, _)| *existing == editor_id) {
            Some(slot) => slot.1 = raw,
            None => sounds.push((editor_id, raw)),
        }
    }

    for (_, editor_id, _, _, raw) in plugin.index_rows("IDLE")? {
        if !editor_id.to_lowercase().contains("photomode") || excluded(&editor_id) {
            continue;
        }
        let record = plugin.authoring_record(raw)?.ok_or_else(|| CatalogError::Invalid(format!("Missing IDLE {raw:08X}")))?;
        let data = fields(&record);
        let (Some(name), Some(animation_file)) = (data.get("Name"), data.get("AnimationFile").and_then(Value::as_str)) else {
            continue;
        };
        let stem = stem_of(&animation_file.replace('\\', "/"));
        let name_key = builder.label(&record, name, "")?;
        let category_local = match data.get("PhotomodeCategoryKeyword") {
            Some(keyword) => reference(keyword)?,
            None => "5215E7".to_owned(),
        };
        let mut row = Map::new();
        row.insert("id".into(), record["form_id"].clone());
        row.insert("name".into(), json!(name_key));
        row.insert("category".into(), json!(builder.category(&category_local)?));
        for key in ["animation", "animation_female", "animation_power_armor"] {
            row.insert(key.into(), json!(""));
        }
        let mut human_dirs: Vec<&str> = vec![POSE_DIR, DYNAMIC_ANIMS_DIR];
        if stem == "wpnidleready" {
            human_dirs = vec!["meshes/actors/character/animations/player"];
        }
        if animation_file.replace('\\', "/").to_lowercase().ends_with("h2h/idle.hkx") {
            human_dirs = vec!["meshes/actors/character/animations/h2h"];
        }
        let female_dir = format!("{POSE_DIR}/female");
        let variants: [(&str, Vec<&str>, bool); 3] = [
            ("animation", human_dirs, false),
            ("animation_female", vec![female_dir.as_str()], false),
            ("animation_power_armor", vec![PA_DIR], true),
        ];
        for (key, directories, armor) in variants {
            let Some(source) = source_clip(source_root, &directories, &stem) else { continue };
            let (original, converted, metadata) = clips.convert(&source, armor)?;
            let relative = format!(
                "Actors/{}/Animations/B21/PhotoMode/{}{stem}.hkx",
                if armor { "PowerArmor" } else { "Character" },
                if key == "animation_female" { "Female/" } else { "" }
            );
            builder.write(&format!("Meshes/{relative}"), &original, Some(&converted))?;
            row.insert(key.into(), json!(relative.replace('/', "\\")));
            row.insert(format!("{key}_duration"), metadata["duration"].clone());
            let mut cues = Vec::new();
            for cue in metadata["sound_cues"].as_array().into_iter().flatten() {
                let (time, sound_name) = (cue[0].clone(), cue[1].as_str().unwrap_or_default());
                let Some((_, sound_raw)) = sounds.iter().find(|(existing, _)| existing == sound_name) else {
                    builder.list("skipped").push(json!({"id": row["id"], "reason": "animation sound descriptor missing", "sound": sound_name}));
                    continue;
                };
                let sound = plugin
                    .authoring_record(*sound_raw)?
                    .ok_or_else(|| CatalogError::Invalid(format!("Missing SNDR {sound_raw:08X}")))?;
                builder.sound_files(&sound, &mut HashSet::new())?;
                cues.push(json!({"time": time, "id": sound["form_id"]}));
            }
            row.insert(format!("{key}_sounds"), Value::Array(cues));
        }
        let converted_any = ["animation", "animation_female", "animation_power_armor"]
            .iter()
            .any(|key| row[*key].as_str().is_some_and(|value| !value.is_empty()));
        if converted_any {
            let animation = row["animation"].as_str().unwrap_or_default().to_owned();
            let category = row["category"].clone();
            let duplicate = builder.list("poses").iter().position(|pose| {
                pose["category"] == category
                    && (pose["animation"].as_str() == Some(animation.as_str())
                        || (stem == "idle"
                            && pose["animation"].as_str().is_some_and(|value| value.to_lowercase().ends_with("wpnidleready.hkx"))))
            });
            match duplicate {
                None => builder.list("poses").push(Value::Object(row)),
                Some(position) if stem == "idle" => {
                    for suffix in ["", "_duration", "_sounds"] {
                        let value = row
                            .get(&format!("animation{suffix}"))
                            .cloned()
                            .ok_or_else(|| CatalogError::Invalid(format!("idle pose has no animation{suffix}")))?;
                        builder.list("poses")[position][format!("animation_unarmed{suffix}")] = value;
                    }
                }
                Some(_) => {}
            }
        } else {
            builder.list("skipped").push(json!({"id": row["id"], "reason": "source pose clip missing", "clip": stem}));
        }
    }

    for (_, _, _, _, raw) in plugin.index_rows("PMFT")? {
        let record = plugin.authoring_record(raw)?.ok_or_else(|| CatalogError::Invalid(format!("Missing PMFT {raw:08X}")))?;
        if excluded(record["eid"].as_str().unwrap_or_default()) {
            continue;
        }
        let data = fields(&record);
        let (Some(name), Some(icon)) = (data.get("Name"), data.get("IconFileName").and_then(Value::as_str)) else {
            builder.list("skipped").push(json!({"id": record["form_id"], "editor_id": record["eid"],
                "reason": "unused source overlay lacks image, name or category"}));
            continue;
        };
        let fnam = raw_fnam(&data)?;
        if fnam.len() < 4 {
            return invalid("overlay FNAM is shorter than 4 bytes");
        }
        if u32_at(&fnam, 0) == 2 {
            builder.list("skipped").push(json!({"id": record["form_id"], "reason": "name and level card is not an image overlay"}));
            continue;
        }
        let geometry = overlay_geometry(&data)?;
        let path = lower_data_path(icon);
        let source = source_root.join(&path);
        if !source_vfs::is_file(&source) {
            builder.list("skipped").push(json!({"id": record["form_id"], "reason": "source overlay missing", "path": path}));
            continue;
        }
        let category_local = match data.get("Keyword") {
            Some(keyword) => reference(keyword)?,
            None => "3E198F".to_owned(),
        };
        let name_key = builder.label(&record, name, "")?;
        let mut row = Map::new();
        row.insert("id".into(), record["form_id"].clone());
        row.insert("name".into(), json!(name_key));
        row.insert("category".into(), json!(builder.category(&category_local)?));
        row.insert("path".into(), json!(path));
        for (key, value) in &geometry {
            row.insert(key.clone(), value.clone());
        }
        let image = crate::util::named_fs::source::read(&source)?;
        if !image.starts_with(b"DDS ") {
            return invalid(format!("Invalid photo-mode overlay: {path}"));
        }
        builder.write(&path, &image, None)?;
        let kind = geometry["kind"].as_str().unwrap_or("textures").to_owned();
        builder.list(&kind).push(Value::Object(row));
    }

    let recipes = builder.get("87D1B5")?;
    for entry in recipes["fields"].as_array().into_iter().flatten() {
        let Some(form) = entry.get("FormID") else { continue };
        let recipe = builder.get(&reference(form)?)?;
        let data = fields(&recipe);
        let created = data.get("CreatedObject").ok_or_else(|| CatalogError::Invalid("recipe has no CreatedObject".into()))?;
        let template = builder.get(&reference(created)?)?;
        let group = data.get("BuildGroupName").ok_or_else(|| CatalogError::Invalid("recipe has no BuildGroupName".into()))?;
        let name = builder.label(&recipe, group, "")?;
        let mut lights = Vec::new();
        for item in template["fields"].as_array().into_iter().flatten() {
            let Some(node_field) = item.get("Node") else { continue };
            let raw = super::source::raw_hex(node_field);
            if raw.len() != 36 {
                return invalid("Light node record is not 36 bytes");
            }
            let node = builder.get(&format!("{:06X}", u32_at(&raw, 4)))?;
            let light = fields(&node)
                .get("IlluminationLight")
                .ok_or_else(|| CatalogError::Invalid("light node has no IlluminationLight".into()))
                .and_then(reference)?;
            let float = |index: usize| f64::from(f32_at(&raw, 8 + index * 4));
            lights.push(json!({"id": light, "position": [float(0), float(1), float(2)],
                               "rotation": [float(3), float(4), float(5)]}));
        }
        builder.list("lights").push(json!({"name": name, "lights": lights}));
    }

    builder.list("poses").sort_by(|a, b| {
        let key = |row: &Value| (row["category"] != "$B21_PM_5215E7", row["id"].as_str().unwrap_or_default().to_owned());
        key(a).cmp(&key(b))
    });
    let destination: PathBuf = output_data.parent().unwrap_or(Path::new("")).join(CATALOG);
    if let Some(parent) = destination.parent() {
        crate::util::named_fs::create_dir_all(parent)?;
    }
    let catalog = Value::Object(std::mem::take(&mut builder.catalog));
    crate::util::named_fs::write(&destination, mk_core::py_json::dumps_indent2(&catalog) + "\n")?;
    let lines: Vec<String> = builder.translations.iter().map(|(key, value)| format!("{key}\t{value}")).collect();
    merge_ui_translations(output_data, &lines)?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_geometry_decodes_kind_and_rejects_empty_boxes() {
        let words: [u32; 8] = [1, 2, 3, 400, 300, 1920, 1080, 0];
        let hex: String = words.iter().flat_map(|word| word.to_le_bytes()).map(|byte| format!("{byte:02x}")).collect();
        let data = Map::from_iter([("FNAM".to_owned(), json!({"raw_hex": hex}))]);
        let geometry = overlay_geometry(&data).unwrap();
        assert_eq!(geometry["kind"], "frames");
        assert_eq!(geometry["stage_height"], 1080);
        let empty: String = [0u32; 8].iter().flat_map(|word| word.to_le_bytes()).map(|byte| format!("{byte:02x}")).collect();
        let bad = Map::from_iter([("FNAM".to_owned(), json!({"raw_hex": empty}))]);
        assert!(overlay_geometry(&bad).is_err());
    }

    #[test]
    fn matches_baseline_on_fo76_source() {
        let dir = parity::skip_unless_parity!();
        let extracted = PathBuf::from(std::env::var_os("FO76_EXTRACTED_DIR").unwrap_or_default());
        let target = PathBuf::from(std::env::var_os("FO4_EXTRACTED_DIR").unwrap_or_default());
        let source = PathBuf::from(std::env::var_os("MK_CATALOG_FO76_ESM").unwrap_or_else(|| r"C:\Games\Fallout76\Data\SeventySix.esm".into()));
        let golden_path = dir.join("b2").join("photo_mode.json");
        if ![&source, &golden_path].iter().all(|path| source_vfs::is_file(&path)) || !source_vfs::is_dir(&extracted) || !source_vfs::is_dir(&target) {
            eprintln!("skipped: FO76/FO4 data or golden not available");
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let output_data = work.path().join("Data");
        std::fs::create_dir_all(&output_data).unwrap();
        let source = Plugin::load_with_strings(&source, "fo76", &[extracted.join("strings")]).unwrap();
        let catalog = convert_catalog(&extracted, &output_data, &source, &target).unwrap();
        let golden: Value = serde_json::from_str(&source_vfs::read_to_string(golden_path).unwrap()).unwrap();
        let diff = parity::json_diff(&golden["catalog"], &catalog);
        assert_eq!(diff.into_iter().take(20).collect::<Vec<_>>(), Vec::<String>::new());
        let written: Value =
            serde_json::from_str(&source_vfs::read_to_string(work.path().join(CATALOG)).unwrap()).unwrap();
        assert_eq!(written, catalog);
    }
}
