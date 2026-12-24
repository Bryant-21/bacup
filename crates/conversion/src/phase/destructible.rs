//! B21_DestructibleWorld for the converted games: their fences, signs and poles are their own meshes and may never ship, so each regen cuts the loose pieces on the user's machine, as [`super::vehicles`] does.
//! [`Destructible::cut_all`] writes each model's pieces, a light `B21_DestructibleWorld_<output plugin stem>.esp` with one MSTT per model (it depends on what this run cut, so it is not a hand-made pair plugin) and the runtime JSON.
//! Oblivion Remastered builds one model per base record before the conversion; a row's `forms` match those, and its `source` is the classic NIF that bases without a model of their own keep.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use nif_core_native::destructible_cut::{self, Class, Row};
use rayon::prelude::*;
use regen_core::{DataPath, JobKey, JobKind, JobRef, Sink};
use serde::Deserialize;
use serde_json::{Value, json};

use super::vehicles::key;

const FO76: &str = include_str!("fo76_destructible.json");
const FNV: &str = include_str!("fnv_destructible.json");
const FO3: &str = include_str!("fo3_destructible.json");
const FOLON: &str = include_str!("folon_destructible.json");
const SKYRIM: &str = include_str!("skyrim_destructible.json");
const OBLIVION: &str = include_str!("oblivion_destructible.json");
const STARFIELD: &str = include_str!("starfield_destructible.json");
/// The mod's `catalog/classes.json` and the classes only conversions use; a test keeps the mod's in step.
const CLASSES: &str = include_str!("destructible_classes.json");

pub const CATALOG_DIR: &str = "F4SE/Plugins/B21_DestructibleWorld";
const PIECES_DIR: &str = "B21_DestructibleWorld";
/// Light plugin ids start here, as the mod's own.
const FIRST_ID: u32 = 0x800;
const LAST_ID: u32 = 0xFFF;

#[derive(Deserialize)]
struct Entry {
    source: String,
    /// Base FormKeys whose own converted model is this row's too.
    #[serde(default)]
    forms: Vec<String>,
    #[serde(flatten)]
    row: Row,
}

pub(crate) struct Destructible {
    /// "FO76", "FNV" ..., for the log lines and job keys.
    game: &'static str,
    folder: &'static str,
    /// By [`key`] of the source path, in key order.
    rows: BTreeMap<String, Row>,
    classes: HashMap<String, Class>,
    /// Rows left out for a class [`CLASSES`] lacks, for the log.
    unknown: Vec<String>,
    /// A listed form (lower case) -> its row's [`key`].
    forms: HashMap<String, String>,
    /// By the path the converted records name (under `meshes\`, lower case, backslashes): the model's converted bytes
    /// and its row's [`key`]. A source shared by several forms gives several models.
    captured: Mutex<BTreeMap<String, (Vec<u8>, String)>>,
}

/// A data-relative mesh path as the plugin keys models: under `meshes\`, lower case, backslashes.
fn model_key(path: &str) -> String {
    let path = key(path);
    let under = path.rfind("meshes/").map_or(path.as_str(), |at| &path[at + "meshes/".len()..]);
    under.replace('/', "\\")
}

impl Destructible {
    /// The source game's list; none for a game without one or with an empty one.
    pub(crate) fn load(source_game: &str) -> Option<Result<Self, String>> {
        let (game, folder, list) = match source_game.to_ascii_lowercase().as_str() {
            "fo76" => ("FO76", "fo76", FO76),
            "fnv" => ("FNV", "fnv", FNV),
            "fo3" => ("FO3", "fo3", FO3),
            "folon" => ("London", "london", FOLON),
            "skyrimse" | "skyrim" => ("Skyrim", "skyrim", SKYRIM),
            "oblivion" | "oblivionremastered" => ("Oblivion", "oblivion", OBLIVION),
            "starfield" => ("Starfield", "starfield", STARFIELD),
            _ => return None,
        };
        match Self::from_json(game, folder, list) {
            Ok(made) if made.rows.is_empty() => None,
            made => Some(made),
        }
    }

    fn from_json(game: &'static str, folder: &'static str, list: &str) -> Result<Self, String> {
        let classes: HashMap<String, Class> = serde_json::from_str(CLASSES).map_err(|e| format!("destructible_classes.json: {e}"))?;
        let entries: Vec<Entry> = serde_json::from_str(list).map_err(|e| format!("{folder}_destructible.json: {e}"))?;
        let (mut rows, mut unknown, mut forms) = (BTreeMap::new(), Vec::new(), HashMap::new());
        for entry in entries {
            if !classes.contains_key(&entry.row.class) {
                unknown.push(format!("{} (class {})", entry.source, entry.row.class));
                continue;
            }
            let source = key(&entry.source);
            for form in &entry.forms {
                if forms.insert(form.to_ascii_lowercase(), source.clone()).is_some() {
                    return Err(format!("{form} is listed twice"));
                }
            }
            if rows.insert(source, entry.row).is_some() {
                return Err(format!("{} is listed twice", entry.source));
            }
        }
        Ok(Self { game, folder, rows, classes, unknown, forms, captured: Mutex::default() })
    }

    pub(crate) fn wants(&self, key: &str) -> bool {
        self.rows.contains_key(key)
    }

    /// Keeps `bytes`, the mesh at `key`, published at `published` (London's meshes are Fallout 4's already, some moved).
    pub(crate) fn capture_bytes(&self, key: &str, bytes: Vec<u8>, published: &str) {
        if self.wants(key) {
            self.captured.lock().unwrap_or_else(PoisonError::into_inner).insert(model_key(published), (bytes, key.to_string()));
        }
    }

    pub(crate) fn capture(&self, key: &str, path: &Path) -> Result<(), String> {
        if !self.wants(key) {
            return Ok(());
        }
        let bytes = source_vfs::read(path).map_err(|error| format!("{} destructible mesh {}: {error}", self.game, path.display()))?;
        let model = model_key(&path.to_string_lossy());
        self.captured.lock().unwrap_or_else(PoisonError::into_inner).insert(model, (bytes, key.to_string()));
        Ok(())
    }

    /// Keeps the per-record models `mod_path/unreal_import.json` binds to a listed form; nothing without that file.
    pub(crate) fn capture_records(&self, mod_path: &Path) -> Result<(), String> {
        let path = mod_path.join("unreal_import.json");
        if self.forms.is_empty() || !source_vfs::is_file(&path) {
            return Ok(());
        }
        let import: Value = serde_json::from_slice(&source_vfs::read(&path).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", path.display()))?;
        for mesh in import["manifest"]["meshes"].as_array().into_iter().flatten() {
            let (Some(form), Some(prefix)) = (mesh["source_form"].as_str(), mesh["prefix"].as_str()) else { continue };
            let Some(source) = self.forms.get(&form.to_ascii_lowercase()) else { continue };
            let model = format!("{prefix}.nif");
            let bytes = source_vfs::read(mod_path.join("data/Meshes").join(&model)).map_err(|e| format!("{} destructible {form} ({model}): {e}", self.game))?;
            self.captured.lock().unwrap_or_else(PoisonError::into_inner).insert(model_key(&model), (bytes, source.clone()));
        }
        Ok(())
    }

    /// Cuts every listed model this stage converted: pieces go into the sink, the plugin and catalog loose beside `output_plugin`.
    /// A model that fails is left out with a warning. Returns `(is_warning, message)` lines.
    pub(crate) fn cut_all(&self, sink: &Sink, workers: Option<usize>, output_plugin: &str) -> Vec<(bool, String)> {
        let guard = self.captured.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.is_empty() {
            return vec![(false, format!("{} destructibles: none of their meshes were converted in this stage", self.game))];
        }
        let mut lines: Vec<(bool, String)> =
            self.unknown.iter().map(|row| (true, format!("{} destructible {row} left out: no such class in destructible_classes.json", self.game))).collect();
        let most = (LAST_ID - FIRST_ID + 1) as usize;
        if guard.len() > most {
            lines.push((true, format!("{} destructibles: {} models, more records than a light plugin holds; the first {most} are kept", self.game, guard.len())));
        }
        let jobs: Vec<(&String, &Row, &(Vec<u8>, String))> =
            guard.iter().take(most).filter_map(|(model, captured)| Some((model, self.rows.get(&captured.1)?, captured))).collect();
        let cut = |row: &Row, bytes: &[u8]| {
            let class = &self.classes[&row.class];
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| destructible_cut::cut(bytes, row, class))).map_err(|_| "it panicked".to_string())?
        };
        let made: Vec<_> = match crate::worker_pool::install(workers, || jobs.par_iter().map(|(_, row, (bytes, _))| cut(row, bytes)).collect()) {
            Ok(made) => made,
            Err(error) => return vec![(true, format!("{} destructibles skipped: worker pool: {error}", self.game))],
        };
        let mut kept = Vec::new();
        // Written in model order, so neither the archive nor the record ids depend on which cut finished first.
        for ((model, _, (_, source)), made) in jobs.iter().zip(made) {
            let piece = format!("{PIECES_DIR}\\{}\\{model}", self.folder);
            let written = made.and_then(|made| {
                let at = DataPath::new(&format!("meshes/{piece}")).map_err(|e| e.to_string())?;
                let by = JobRef { kind: JobKind::Nif, key: JobKey::new(JobKind::Nif, format!("{}_destructible {source}", self.folder).as_bytes(), &[]) };
                sink.put(&at, &made.bytes, by).map_err(|e| e.to_string())?;
                Ok(made)
            });
            match written {
                Ok(made) => {
                    let notes = if made.notes.is_empty() { String::new() } else { format!(" ({})", made.notes.join(", ")) };
                    lines.push((false, format!("{} destructible {model}: {} pieces{notes}", self.game, made.pieces.len())));
                    kept.push(((*model).clone(), piece, made));
                }
                Err(error) => lines.push((true, format!("{} destructible {source} skipped: {error}", self.game))),
            }
        }
        if kept.is_empty() {
            return lines;
        }
        match write_plugin_and_catalog(sink.data_root(), output_plugin, self.folder, &kept) {
            Ok(plugin) => lines.push((false, format!("{} destructibles: {} models in {plugin}", self.game, kept.len()))),
            Err(error) => lines.push((true, format!("{} destructibles: no plugin or catalog: {error}", self.game))),
        }
        lines
    }
}

pub fn plugin_name(output_plugin: &str) -> String {
    let stem = Path::new(output_plugin).file_stem().map_or_else(|| output_plugin.to_string(), |s| s.to_string_lossy().into_owned());
    format!("B21_DestructibleWorld_{stem}.esp")
}

fn record(id: u32, eid: &str, bounds: [i64; 6], piece: &str) -> String {
    let keys = ["ObjectBoundsX1", "ObjectBoundsY1", "ObjectBoundsZ1", "ObjectBoundsX2", "ObjectBoundsY2", "ObjectBoundsZ2"];
    let mut lines = vec![format!("form_id: '{id:06X}'"), "form_version: 131".into(), format!("eid: {eid}"), "fields:".into(), "- ObjectBounds:".into()];
    lines.extend(keys.iter().zip(bounds).map(|(k, v)| format!("    {k}: {v}")));
    lines.extend([format!("- MODL: {piece}"), "- OnLocalMap: false".into(), String::new()]);
    lines.join("\n")
}

fn plugin_yaml(plugin: &str, next_id: u32) -> String {
    format!(
        "format_version: 1\nplugin: {plugin}\ngame: fo4\nheader_size: 24\nheader:\n  version: 1.0\n  num_records: 0\n  next_object_id: \"{next_id:06X}\"\n  author: B21\n  description: \"Loose pieces of the converted world's fences, signs and poles (B21_DestructibleWorld.dll)\"\n  masters:\n  - Fallout4.esm\n  master_sizes:\n  - 0\n  overridden_forms: []\n  version_control: 0\n  flags:\n  - LightPlugin\n  extra_subrecords: []\n  form_version: 131\n"
    )
}

/// The EditorID of a model's MSTT, as the mod's own (`B21_DW_<root node or file name>`), with the game between.
fn editor_id(folder: &str, model: &str, name: &str) -> String {
    let stem = Path::new(&model.replace('\\', "/")).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let base = if name.eq_ignore_ascii_case(&stem) { name } else { &stem };
    let base: String = base.chars().filter(|c| c.is_alphanumeric() || *c == '_').collect();
    format!("B21_DW_{}_{base}", folder.to_ascii_uppercase())
}

fn write_plugin_and_catalog(data: &Path, output_plugin: &str, folder: &str, kept: &[(String, String, destructible_cut::Cut)]) -> Result<String, String> {
    let plugin = plugin_name(output_plugin);
    let authoring = tempfile::tempdir().map_err(|e| e.to_string())?;
    let records = authoring.path().join("records/MSTT");
    std::fs::create_dir_all(&records).map_err(|e| e.to_string())?;
    let mut models = serde_json::Map::new();
    let all: serde_json::Map<String, Value> = serde_json::from_str(CLASSES).map_err(|e| e.to_string())?;
    let mut classes = serde_json::Map::new();
    let mut taken = std::collections::HashSet::new();
    for ((model, piece, made), id) in kept.iter().zip(FIRST_ID..) {
        let base = editor_id(folder, model, &made.name);
        let (mut eid, mut n) = (base.clone(), 2);
        while !taken.insert(eid.to_ascii_lowercase()) {
            eid = format!("{base}_{n}");
            n += 1;
        }
        std::fs::write(records.join(format!("{eid} - {id:06X}_{plugin}.yaml")), record(id, &eid, made.bounds, piece)).map_err(|e| e.to_string())?;
        let class = made.runtime["class"].as_str().unwrap_or_default();
        classes.insert(class.to_string(), all.get(class).cloned().unwrap_or(Value::Null));
        let mut entry = made.runtime.clone();
        entry["mstt"] = json!(format!("{id:06X}"));
        models.insert(model.clone(), entry);
    }
    std::fs::write(authoring.path().join("plugin.yaml"), plugin_yaml(&plugin, FIRST_ID + kept.len() as u32)).map_err(|e| e.to_string())?;
    esp_authoring_core::mod_authoring::build_plugin(authoring.path(), &data.join(&plugin), "fo4", None, None).map_err(|e| format!("{plugin}: {e}"))?;
    let catalog = json!({"plugin": plugin, "models": Value::Object(models), "classes": Value::Object(classes)});
    let directory = data.join(CATALOG_DIR);
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let text = serde_json::to_string(&catalog).map_err(|e| e.to_string())? + "\n";
    std::fs::write(directory.join(format!("{output_plugin}.json")), text).map_err(|e| e.to_string())?;
    Ok(plugin)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESHES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/fo4/meshes");

    #[test]
    fn every_shipped_list_reads_and_names_known_classes() {
        for game in ["fo76", "fnv", "fo3", "folon", "skyrimse", "oblivion", "starfield"] {
            if let Some(list) = Destructible::load(game) {
                let list = list.unwrap_or_else(|error| panic!("{game}: {error}"));
                assert!(list.unknown.is_empty(), "{game}: add these classes to destructible_classes.json: {:?}", list.unknown);
                let by_form: std::collections::HashSet<&String> = list.forms.values().collect();
                let odd = list.rows.keys().find(|k| !k.starts_with("meshes/") || !(k.ends_with(".nif") || by_form.contains(k)));
                assert!(odd.is_none(), "{game}: {odd:?}");
            }
        }
        assert!(Destructible::load("fo4").is_none());
        let unknown = Destructible::from_json("FO76", "fo76", r#"[{"source": "Meshes\\A.nif", "class": "nope", "placed": 1}]"#).unwrap();
        assert!(unknown.rows.is_empty() && unknown.unknown.len() == 1);
        assert!(Destructible::from_json("FO76", "fo76", r#"[{"source": "a.nif", "class": "sign"}, {"source": "A.NIF", "class": "sign"}]"#).is_err());
        let list = Destructible::from_json("FO76", "fo76", r#"[{"source": "Meshes\\Signs\\A.NIF", "class": "sign", "placed": 3, "note": "x", "max_pieces": 2}]"#).unwrap();
        assert!(list.wants("meshes/signs/a.nif"));
        assert_eq!(list.rows["meshes/signs/a.nif"].max_pieces, Some(2));
    }

    #[test]
    fn per_record_models_are_cut_by_their_forms() {
        let source = Path::new(MESHES).join("setdressing/signage/roadsigns/signroad_stop02.nif");
        if !source_vfs::is_file(&source) {
            println!("skipped: {} is absent", source.display());
            return;
        }
        let list = Destructible::from_json("Oblivion", "oblivion", r#"[{"source": "meshes/trees/treeoak.spt", "class": "sign", "forms": ["000B7D:Oblivion.esm", "000B7E:Oblivion.esm"]}]"#).unwrap();
        assert!(!list.wants("meshes/trees/treeoak.spt.nif"));
        let tmp = tempfile::tempdir().unwrap();
        let models = tmp.path().join("data/Meshes/B21_ImperialCity/models");
        std::fs::create_dir_all(&models).unwrap();
        for id in ["00000B7D", "00000B7E", "00000B7F"] {
            std::fs::copy(&source, models.join(format!("{id}.nif"))).unwrap();
        }
        let meshes: Vec<Value> = ["000B7D", "000B7E", "000B7F"].iter().map(|id| json!({"prefix": format!("B21_ImperialCity/models/00{id}"), "source_form": format!("{id}:Oblivion.esm")})).collect();
        std::fs::write(tmp.path().join("unreal_import.json"), json!({"manifest": {"schema": 1, "meshes": meshes}}).to_string()).unwrap();
        list.capture_records(tmp.path()).unwrap();
        let lines = list.cut_all(&Sink::loose(tmp.path().join("data")), Some(2), "ImperialCity.esm");
        assert!(lines.iter().all(|(warning, _)| !warning), "{lines:?}");
        let catalog: Value = serde_json::from_slice(&std::fs::read(tmp.path().join("data").join(CATALOG_DIR).join("ImperialCity.esm.json")).unwrap()).unwrap();
        let keys: Vec<&String> = catalog["models"].as_object().unwrap().keys().collect();
        assert_eq!(keys, [r"b21_imperialcity\models\00000b7d.nif", r"b21_imperialcity\models\00000b7e.nif"]);
        assert!(tmp.path().join("data/meshes/B21_DestructibleWorld/oblivion/b21_imperialcity/models/00000b7e.nif").is_file());
    }

    #[test]
    fn a_captured_mesh_is_cut_with_its_plugin_and_catalog() {
        let source = Path::new(MESHES).join("setdressing/signage/roadsigns/signroad_stop02.nif");
        if !source_vfs::is_file(&source) {
            println!("skipped: {} is absent", source.display());
            return;
        }
        let list = Destructible::from_json("FO76", "fo76", r#"[{"source": "meshes/setdressing/signage/roadsigns/signroad_stop02.nif", "class": "sign", "placed": 1},
            {"source": "meshes/never/converted.nif", "class": "sign", "placed": 1}]"#)
        .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let sink = Sink::loose(tmp.path().to_path_buf());
        list.capture(&key("Meshes/SetDressing/Signage/RoadSigns/SignRoad_Stop02.nif"), &source).unwrap();
        let lines = list.cut_all(&sink, Some(2), "SeventySix.esm");
        assert!(lines.iter().all(|(warning, _)| !warning), "{lines:?}");
        assert!(tmp.path().join("meshes/B21_DestructibleWorld/fo76/setdressing/signage/roadsigns/signroad_stop02.nif").is_file());
        let catalog: Value = serde_json::from_slice(&std::fs::read(tmp.path().join(CATALOG_DIR).join("SeventySix.esm.json")).unwrap()).unwrap();
        assert_eq!(catalog["plugin"], "B21_DestructibleWorld_SeventySix.esp");
        let model = &catalog["models"][r"setdressing\signage\roadsigns\signroad_stop02.nif"];
        assert_eq!((&model["mstt"], &model["class"]), (&json!("000800"), &json!("sign")), "{catalog}");
        assert_eq!(catalog["classes"].as_object().unwrap().keys().collect::<Vec<_>>(), ["sign"]);
        let plugin = tmp.path().join("B21_DestructibleWorld_SeventySix.esp");
        let bytes = std::fs::read(&plugin).unwrap();
        assert!(bytes.starts_with(b"TES4") && bytes.windows(4).any(|w| w == b"MSTT"));
        assert!(bytes.windows(b"B21_DestructibleWorld\\fo76\\setdressing".len()).any(|w| w.eq_ignore_ascii_case(b"B21_DestructibleWorld\\fo76\\setdressing")));
    }
}
