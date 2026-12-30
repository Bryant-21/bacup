use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use conv_core::plugin::Plugin;
use conv_rules_legacy::translate::oblivion::{MODEL_SIGNATURES, model_required};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::phase::unreal_materials::{MaterialImport, validate_materials, validate_prefix};
use crate::phase::unreal_meshes::{MeshGeometry, MeshImport, scene_parts, mesh_material_packages, used_material_slots};
use crate::phase::unreal_terrain::{TerrainImport, validate_worlds};
pub mod terrain;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImportManifest {
    pub schema: u32,
    pub source_game: String,
    pub materials: Vec<MaterialImport>,
    pub meshes: Vec<MeshImport>,
    #[serde(default)]
    pub terrain: Vec<TerrainImport>,
    #[serde(default)]
    pub target_plugin: Option<String>,
}

impl ImportManifest {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != 1 || (self.materials.is_empty() && self.meshes.is_empty() && self.terrain.is_empty()) {
            return Err("Expected a nonempty Bethesda Unreal import manifest, schema 1".into());
        }
        validate_materials(&self.materials)?;
        if let Some(plugin) = &self.target_plugin {
            if plugin.is_empty() || plugin.contains(['/', '\\', ':']) || plugin.trim() != plugin
                || !["esm", "esp", "esl"].iter().any(|ext| plugin.to_ascii_lowercase().ends_with(&format!(".{ext}"))) {
                return Err("Invalid Unreal import target plugin filename".into());
            }
        }
        if !self.terrain.is_empty() {
            if self.target_plugin.is_none() { return Err("Terrain import requires its target worldspace plugin filename".into()); }
            validate_worlds(&self.terrain)?;
        }
        let mut prefixes = BTreeSet::new();
        let mut forms = BTreeSet::new();
        for mesh in &self.meshes {
            mesh.validate_source_form()?;
            if let Some(form) = &mesh.source_form
                && !forms.insert(normalize_form_key(form)?) {
                return Err(format!("Duplicate mesh source FormKey: {form}"));
            }
            validate_prefix(&mesh.prefix)?;
            if mesh.parts().is_empty() && !matches!(mesh.geometry, MeshGeometry::Blueprint { .. }) {
                return Err("Composite mesh has no parts".into());
            }
            for part in mesh.parts() { mesh.transform(part)?; }
            if !prefixes.insert(mesh.prefix.to_ascii_lowercase()) { return Err(format!("Duplicate mesh prefix: {}", mesh.prefix)); }
            if mesh.scale.iter().any(|v| !v.is_finite() || v.abs() < 1e-6) || mesh.offset.iter().any(|v| !v.is_finite()) {
                return Err("Invalid mesh coordinate transform".into());
            }
        }
        for binding in self.terrain.iter().flat_map(|world| world.grass.iter().flatten()) {
            let mesh = self.meshes.iter().find(|mesh| format!("{}.nif",mesh.prefix).eq_ignore_ascii_case(&binding.model))
                .ok_or_else(|| format!("Grass binding has no converted mesh: {}",binding.model))?;
            let identity = [[1.0,0.0,0.0,0.0],[0.0,1.0,0.0,0.0],[0.0,0.0,1.0,0.0]];
            if mesh.scale != binding.mesh_scale || mesh.offset != [0.0;3]
                || !matches!(&mesh.geometry,MeshGeometry::Single(part) if part.component_transform == identity) {
                return Err(format!("Grass binding disagrees with the baked mesh transform: {}",binding.model));
            }
        }
        for package in self.materials.iter().map(|m| &m.package)
            .chain(self.meshes.iter().flat_map(|m| m.parts().iter().map(|p| &p.package)))
            .chain(self.meshes.iter().filter_map(|m| match &m.geometry { MeshGeometry::Blueprint { blueprint } => Some(blueprint), _ => None }))
            .chain(self.meshes.iter().flat_map(|m| m.parts().iter().flat_map(|p| p.material_overrides.iter().flatten()))) {
            if !(package.starts_with("/Game/") || package.starts_with("/Engine/")) || package.contains(['\\', ':', '.'])
                || package.split('/').skip(1).any(str::is_empty) {
                return Err(format!("Expected an Unreal package path without an object suffix: {package}"));
            }
        }
        Ok(())
    }
}

fn normalize_form_key(form: &str) -> Result<(u32, String), String> {
    let (id, owner) = form.split_once([':', '@']).ok_or_else(|| format!("Invalid source FormKey: {form}"))?;
    let id = u32::from_str_radix(id, 16).map_err(|_| format!("Invalid source FormKey: {form}"))?;
    Ok((id, owner.to_ascii_lowercase()))
}

fn source_form(plugin: &Plugin, id: u32) -> Result<String, String> {
    let owner_index = (id >> 24) as usize;
    let owner = plugin.masters.get(owner_index).unwrap_or(&plugin.name);
    Ok(format!("{:06X}:{owner}", id & 0xFFFFFF))
}

pub struct PlanningSources {
    pub plugin: Plugin,
    pub winners: BTreeMap<String, String>,
}

#[derive(Debug, Serialize)]
pub struct PlacedIdentity {
    pub source: String,
    pub winning_plugin: String,
    pub guid: Option<[u32; 4]>,
    pub cell_name: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SourcePluginIdentity {
    pub path: PathBuf,
    pub masters: Vec<String>,
    pub sha256: String,
}

fn placed_identities(source: &PlanningSources, cancel: &AtomicBool) -> Result<Vec<PlacedIdentity>, String> {
    let mut identities = Vec::new();
    for signature in [b"REFR", b"ACHR", b"ACRE"] {
        for &id in source.plugin.form_ids(signature) {
            if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
            let key = source_form(&source.plugin, id)?;
            let record = source.plugin.read(id).ok_or_else(|| format!("Cannot read placed identity {key}"))?;
            if record.flags & 0x20 != 0 { continue; }
            let guid = record.first(b"XAAG").map(|bytes| {
                let bytes: [u8; 16] = bytes.try_into().map_err(|_| format!("Malformed XAAG in {key}"))?;
                Ok::<_, String>(std::array::from_fn(|index| u32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap())))
            }).transpose()?;
            let cell_name = record.first(b"XACN").map(|bytes| {
                let value = bytes.split(|byte| *byte == 0).next().unwrap_or_default();
                let length = value.iter().rposition(|byte| *byte != 0xCC).map_or(0, |index| index + 1);
                std::str::from_utf8(&value[..length]).map(str::to_owned).map_err(|_| format!("Malformed XACN in {key}"))
            }).transpose()?;
            identities.push(PlacedIdentity { winning_plugin:source.winners.get(&key).ok_or_else(|| format!("Missing winning source for {key}"))?.clone(), source:key, guid, cell_name });
        }
    }
    Ok(identities)
}

fn source_plugin_identity(path: &Path, plugin: &Plugin, cancel: &AtomicBool) -> Result<SourcePluginIdentity, String> {
    let mut reader = source_vfs::open(path).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
        let count = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 { break; }
        hash.update(&buffer[..count]);
    }
    Ok(SourcePluginIdentity { path:path.into(), masters:plugin.masters.clone(), sha256:format!("{:X}", hash.finalize()) })
}

pub fn planning_sources(plugins: &[Plugin], cancel: &AtomicBool) -> Result<PlanningSources, String> {
    if plugins.is_empty() { return Err("World asset planning requires source plugins".into()); }
    let mut owners: Vec<String> = Vec::new();
    let mut records = BTreeMap::new();
    let mut winners = BTreeMap::new();
    for plugin in plugins {
        if owners.iter().any(|name| name.eq_ignore_ascii_case(&plugin.name)) { return Err(format!("Duplicate source plugin: {}", plugin.name)); }
        for master in &plugin.masters {
            if !owners.iter().any(|name| name.eq_ignore_ascii_case(master)) { return Err(format!("Load {} before {}", master, plugin.name)); }
        }
        owners.push(plugin.name.clone());
        if owners.len() > 255 { return Err("Too many source plugins for a legacy load order".into()); }
        for id in plugin.all_form_ids() {
            if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
            let key = source_form(plugin, id)?;
            let (local, owner) = normalize_form_key(&key)?;
            let slot = owners.iter().position(|name| name.eq_ignore_ascii_case(&owner)).ok_or("Source owner is missing")? as u32;
            let mut record = plugin.read(id).ok_or_else(|| format!("Cannot decode source record {key}"))?;
            record.form_id = (slot << 24) | local;
            if matches!(&record.sig, b"REFR" | b"ACHR" | b"ACRE") {
                if let Some(name) = record.first_mut(b"NAME") {
                    if let Ok(bytes) = <[u8; 4]>::try_from(name.as_slice()) {
                        let base = u32::from_le_bytes(bytes);
                        if base != 0 {
                            let base_key = source_form(plugin, base)?;
                            let (local, owner) = normalize_form_key(&base_key)?;
                            let slot = owners.iter().position(|name| name.eq_ignore_ascii_case(&owner)).ok_or("Placed base owner is missing")? as u32;
                            *name = ((slot << 24) | local).to_le_bytes().to_vec();
                        }
                    }
                }
            }
            winners.insert(format!("{local:06X}:{}", owners[slot as usize]), plugin.name.clone());
            records.insert(record.form_id, record);
        }
    }
    let mut records: Vec<_> = records.into_values().collect();
    records.sort_by_key(|record| (record.sig, record.form_id));
    // Only NAME and record IDs are rebased; this view is for asset planning, never record translation.
    let plugin = Plugin::from_records("BACUPPlanningView.esp", &owners.iter().map(String::as_str).collect::<Vec<_>>(), &records).map_err(|e| e.to_string())?;
    Ok(PlanningSources { plugin, winners })
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectTransform {
    pub scale: [f64; 3],
    pub offset: [f64; 3],
    pub evidence: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CoverageIssue {
    pub source: String,
    pub kind: String,
    pub detail: String,
    pub placed_references: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct WorldCoverage {
    pub worldspaces: usize,
    pub cells: usize,
    pub placed_references: usize,
    pub required_bases: usize,
    pub nonvisual_bases: usize,
    pub planned_models: usize,
    pub planned_materials: usize,
    pub issues: Vec<CoverageIssue>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FormBinding {
    pub form_id: Option<u32>,
    #[serde(default)]
    pub editor_id: Value,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub scene: Value,
    #[serde(default)]
    pub error: String,
}

pub struct RequiredBases {
    pub references: BTreeMap<u32, usize>,
    pub coverage: WorldCoverage,
}

pub fn required_bases(plugin: &Plugin, cancel: &AtomicBool) -> Result<RequiredBases, String> {
    let mut result = RequiredBases { references: BTreeMap::new(), coverage: WorldCoverage {
        worldspaces: plugin.form_ids(b"WRLD").len(), cells: plugin.form_ids(b"CELL").len(), ..Default::default()
    } };
    for sig in [b"REFR", b"ACHR", b"ACRE"] {
        for &id in plugin.form_ids(sig) {
            if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
            let record = plugin.read(id).ok_or_else(|| format!("Cannot decode placed record {id:08X}"))?;
            if record.flags & 0x20 != 0 { continue; }
            result.coverage.placed_references += 1;
            let base = record.first(b"NAME").and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_le_bytes);
            match base.filter(|id| *id != 0) {
                Some(base) => *result.references.entry(base).or_default() += 1,
                None => result.coverage.issues.push(CoverageIssue { source: format!("{id:08X}:{}", plugin.name), kind: "invalid_placed_base".into(),
                    detail: "Placed record has no valid NAME base".into(), placed_references: 1 }),
            }
        }
    }
    result.coverage.required_bases = result.references.len();
    Ok(result)
}

pub struct FormIndex {
    pub headers: Value,
    pub forms: BTreeMap<u32, FormBinding>,
    pub owner_resolved: bool,
}

type FormIdentities = BTreeMap<(u32, String), Option<u32>>;

struct IndexSeed<'a> {
    required: &'a BTreeMap<u32, usize>,
    cancel: &'a AtomicBool,
    depth: u8,
    identities: Option<&'a FormIdentities>,
}

impl<'de> DeserializeSeed<'de> for IndexSeed<'_> {
    type Value = FormIndex;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<FormIndex, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for IndexSeed<'_> {
    type Value = FormIndex;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str("a Bethesda Unreal Form index") }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<FormIndex, M::Error> {
        let mut headers = serde_json::Map::new();
        let mut forms = None;
        while let Some(key) = map.next_key::<String>()? {
            match (self.depth, key.as_str()) {
                (0, "payload") => {
                    let payload = map.next_value_seed(IndexSeed { depth: 1, ..self })?;
                    if forms.replace(payload.forms).is_some() { return Err(serde::de::Error::custom("Duplicate Form index payload")); }
                    headers.insert("adapter".into(), payload.headers["adapter"].clone());
                }
                (1, "forms") => {
                    let parsed = map.next_value_seed(FormsSeed { required: self.required, cancel: self.cancel, identities:self.identities })?;
                    if forms.replace(parsed).is_some() { return Err(serde::de::Error::custom("Duplicate Form index rows")); }
                }
                (_, "schema" | "operation" | "source" | "engine" | "game" | "usmap_sha256" | "source_stamp" | "adapter") => {
                    if headers.insert(key, map.next_value::<Value>()?).is_some() { return Err(serde::de::Error::custom("Duplicate Form index header")); }
                }
                _ => { map.next_value::<IgnoredAny>()?; }
            }
        }
        Ok(FormIndex { headers: Value::Object(headers), forms: forms.ok_or_else(|| serde::de::Error::custom("Missing Form index rows"))?, owner_resolved:self.identities.is_some() })
    }
}

struct FormsSeed<'a> { required: &'a BTreeMap<u32, usize>, cancel: &'a AtomicBool, identities: Option<&'a FormIdentities> }
impl<'de> DeserializeSeed<'de> for FormsSeed<'_> {
    type Value = BTreeMap<u32, FormBinding>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> { d.deserialize_seq(self) }
}
impl<'de> Visitor<'de> for FormsSeed<'_> {
    type Value = BTreeMap<u32, FormBinding>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str("Form binding rows") }
    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
        let mut forms = BTreeMap::new();
        while let Some(row) = seq.next_element::<FormBinding>()? {
            if self.cancel.load(Ordering::Relaxed) { return Err(serde::de::Error::custom("cancelled")); }
            let id = row.form_id.and_then(|raw| match self.identities {
                Some(identities) => row.editor_id.as_str().and_then(|editor| identities.get(&(raw & 0xFFFFFF, editor.to_owned())).copied().flatten()),
                None => Some(raw),
            });
            if let Some(id) = id.filter(|id| self.required.contains_key(id))
                && forms.insert(id, row).is_some() {
                return Err(serde::de::Error::custom(format!("Duplicate required FormID {id:08X}")));
            }
        }
        Ok(forms)
    }
}

pub fn read_form_index(reader: impl Read, required: &BTreeMap<u32, usize>, cancel: &AtomicBool) -> Result<FormIndex, String> {
    read_index(reader, required, None, cancel)
}

pub fn read_model_form_index(reader: impl Read, plugin: &Plugin, required: &BTreeMap<u32, usize>, cancel: &AtomicBool) -> Result<FormIndex, String> {
    let mut identities = BTreeMap::new();
    for id in plugin.all_form_ids() {
        if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
        let record = plugin.read(id).ok_or_else(|| format!("Cannot read source identity {id:08X}"))?;
        if let Some(editor) = record.first(b"EDID").and_then(|bytes| std::str::from_utf8(bytes.split(|byte| *byte == 0).next().unwrap_or_default()).ok()).filter(|editor| !editor.is_empty()) {
            identities.entry((id & 0xFFFFFF, editor.to_owned())).and_modify(|value| *value = None).or_insert(Some(id));
        }
    }
    read_index(reader, required, Some(&identities), cancel)
}

fn read_index(reader: impl Read, required: &BTreeMap<u32, usize>, identities: Option<&FormIdentities>, cancel: &AtomicBool) -> Result<FormIndex, String> {
    if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
    let mut deserializer = serde_json::Deserializer::from_reader(reader);
    let index = IndexSeed { required, cancel, depth: 0, identities }.deserialize(&mut deserializer).map_err(|e| e.to_string())?;
    deserializer.end().map_err(|e| e.to_string())?;
    if index.headers["schema"] != "bethesda-unreal-export-v1" || index.headers["game"] != "oblivionremastered"
        || index.headers["operation"] != "oblivion-forms" || index.headers["source"] != ""
        || index.headers["adapter"] != "oblivion-remastered-forms-v2" {
        return Err("Expected the current complete Oblivion Remastered Form index; re-run extraction".into());
    }
    Ok(index)
}

/// FO4 has no sheathed state, so a weapon model never carries the scabbard its remastered blueprint shows.
fn without_scabbards(scene: &Value) -> Value {
    let mut scene = scene.clone();
    for component in scene["components"].as_array_mut().into_iter().flatten() {
        if component["name"].as_str().is_some_and(|name| name.to_ascii_lowercase().contains("scabbard")) {
            component["visible"] = Value::Bool(false);
        }
    }
    scene
}

pub fn plan_models(plugin: &Plugin, mut required: RequiredBases, index: &FormIndex, prefix: &str, transform: &ObjectTransform,
    cancel: &AtomicBool) -> Result<(ImportManifest, WorldCoverage), String> {
    validate_prefix(prefix)?;
    if transform.evidence.trim().is_empty() || transform.scale.iter().any(|v| !v.is_finite() || v.abs() < 1e-6 || v.abs()>f32::MAX as f64)
        || transform.offset.iter().any(|v| !v.is_finite() || v.abs()>f32::MAX as f64) { return Err("A finite, nonzero calibrated object transform with evidence is required".into()); }
    let mut meshes = Vec::new();
    for (&id, &references) in &required.references {
        if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
        let source_form = source_form(plugin, id)?;
        let issue = |kind: &str, detail: String| CoverageIssue { source: source_form.clone(), kind: kind.into(), detail, placed_references: references };
        let Some(record) = plugin.read(id) else {
            required.coverage.issues.push(issue("missing_base", "Placed base is absent from this source plugin; include its owner".into()));
            continue;
        };
        if !MODEL_SIGNATURES.contains(&record.sig) {
            if record.sig == *b"SOUN" && record.flags & 0x20 == 0 { required.coverage.nonvisual_bases += 1; continue; }
            required.coverage.issues.push(issue("unsupported_record", String::from_utf8_lossy(&record.sig).into_owned()));
            continue;
        }
        if record.flags & 0x20 != 0 {
            required.coverage.issues.push(issue("deleted_base", "Live placement references a deleted base".into()));
            continue;
        }
        if !model_required(&record) { required.coverage.nonvisual_bases += 1; continue; }
        if !index.owner_resolved && !source_form.split_once(':').is_some_and(|(_, owner)| owner.eq_ignore_ascii_case("Oblivion.esm")) {
            required.coverage.issues.push(issue("unproven_form_owner", "The Unreal Form index has no resolved owner identity; a DLC raw FormID cannot safely bind across load orders".into()));
            continue;
        }
        let Some(binding) = index.forms.get(&id) else {
            required.coverage.issues.push(issue("missing_form_binding", "No remastered Form binding for this placed base".into()));
            continue;
        };
        if binding.status != "resolved-components" {
            required.coverage.issues.push(issue("unresolved_form_binding", format!("{}: {}", binding.status, binding.error)));
            continue;
        }
        let weapon = record.sig == *b"WEAP";
        let weapon_scene;
        let scene = if weapon { weapon_scene = without_scabbards(&binding.scene); &weapon_scene } else { &binding.scene };
        let parts = match scene_parts(scene, weapon) {
            Ok(parts) => parts,
            Err(error) => { required.coverage.issues.push(issue("unsupported_scene", error)); continue; }
        };
        for note in binding.scene["notes"].as_array().into_iter().flatten() {
            required.coverage.issues.push(issue("omitted_particle_effect", note.as_str().unwrap_or_default().into()));
        }
        meshes.push(MeshImport { prefix: format!("{prefix}/models/{id:08X}"), source_form: Some(source_form),
            scale: transform.scale.map(|v|v as f32), offset: transform.offset.map(|v|v as f32), geometry: MeshGeometry::Composite { parts }, static_collision: true,
            tree: record.sig == *b"TREE" });
    }
    required.coverage.planned_models = meshes.len();
    Ok((ImportManifest { schema: 1, source_game: "oblivionremastered".into(), materials: Vec::new(), meshes,
        terrain: Vec::new(), target_plugin: None }, required.coverage))
}

#[derive(Debug, Serialize)]
pub struct WorldAssetPlan {
    pub manifest: ImportManifest,
    pub coverage: WorldCoverage,
    pub exports: BTreeMap<String, PathBuf>,
    pub source_index: Value,
    pub transform: ObjectTransform,
    pub winning_plugins: BTreeMap<String, String>,
    pub placed_identities: Vec<PlacedIdentity>,
    pub source_plugins: Vec<SourcePluginIdentity>,
    pub terrain_coverage: terrain::TerrainCoverage,
}

impl WorldAssetPlan {
    pub fn require_model_coverage(&self) -> Result<(), String> {
        if !self.coverage.issues.is_empty() {
            return Err(format!("Remastered asset coverage has {} unresolved requirements; inspect coverage.issues", self.coverage.issues.len()));
        }
        self.manifest.validate()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanScope {
    /// The world audit: placed model bases, landscape and grass.
    World,
    /// Record conversion: every live model base, placed or not; no landscape.
    RecordModels,
}

/// Oblivion units per Unreal centimetre (800/1143) with Unreal's Y mirrored: the frame the landscape import
/// already uses. Component transforms carry blueprint pivots, so models need no extra offset.
pub fn remaster_object_transform() -> ObjectTransform {
    let scale = 800.0 / 1143.0;
    ObjectTransform { scale: [scale, -scale, scale], offset: [0.0; 3],
        evidence: "Landscape frame: Oblivion units = Unreal cm * 800/1143, Unreal Y mirrored; blueprint component pivots baked per part".into() }
}

/// Whether `path` is a complete Form index exported from this exact source, mapping and reader.
pub fn form_index_current(source: &mk_core::unreal_source::UnrealSource, path: &Path, cancel: &AtomicBool) -> bool {
    source_vfs::open(path).ok()
        .and_then(|file| read_form_index(std::io::BufReader::new(file), &BTreeMap::new(), cancel).ok())
        .is_some_and(|index| source.validate_cached_export(&index.headers, "oblivion-forms", "").is_ok())
}

#[allow(clippy::too_many_arguments)]
pub fn plan_world_assets(source: &mk_core::unreal_source::UnrealSource, plugin_paths: &[PathBuf], form_index: &Path,
    prefix: &str, transform: &ObjectTransform, cache: &Path, scope: PlanScope, workers: usize, cancel: &AtomicBool,
    progress: &(dyn Fn(&str) + Sync)) -> Result<WorldAssetPlan, String> {
    if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
    let plugins: Vec<_> = plugin_paths.iter().map(|path| Plugin::open(path).map_err(|e| format!("Cannot open source plugin {}: {e}", path.display()))).collect::<Result<_, _>>()?;
    let sources = planning_sources(&plugins, cancel)?;
    let placed_identities = placed_identities(&sources, cancel)?;
    let source_plugins = plugin_paths.iter().zip(&plugins).map(|(path, plugin)| source_plugin_identity(path, plugin, cancel)).collect::<Result<_, _>>()?;
    let plugin = sources.plugin;
    let mut required = required_bases(&plugin, cancel)?;
    if scope == PlanScope::RecordModels {
        for signature in MODEL_SIGNATURES {
            for &id in plugin.form_ids(signature) {
                if plugin.read(id).is_some_and(|record| record.flags & 0x20 == 0 && model_required(&record)) {
                    required.references.entry(id).or_insert(0);
                }
            }
        }
        required.coverage.required_bases = required.references.len();
    }
    let index_required = required.references.iter().filter(|(id, _)| {
        plugin.read(**id).is_some_and(|record| record.flags & 0x20 == 0 && model_required(&record))
    }).map(|(&id, &count)| (id, count)).collect();
    let index = read_model_form_index(std::io::BufReader::new(source_vfs::open(form_index).map_err(|e| e.to_string())?), &plugin, &index_required, cancel)?;
    source.validate_cached_export(&index.headers, "oblivion-forms", "").map_err(|error| format!("{} required bases across {} placed references, {} cells and {} worldspaces; {error}",
        required.coverage.required_bases, required.coverage.placed_references, required.coverage.cells, required.coverage.worldspaces))?;
    let (manifest, coverage) = plan_models(&plugin, required, &index, prefix, transform, cancel)?;
    let mut plan = WorldAssetPlan { manifest, coverage, exports: BTreeMap::new(), source_index: index.headers, transform: transform.clone(), winning_plugins:sources.winners, placed_identities, source_plugins, terrain_coverage:Default::default() };
    std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    if scope == PlanScope::World { plan_terrain(&mut plan, source, &plugins, prefix, transform, cache, cancel)?; }
    let pool = mk_core::unreal_source::ExportPool::new(source, cache)?;
    plan_with_pool(&mut plan, prefix, &pool, workers, cancel, progress)?;
    Ok(plan)
}

/// Most candidate meshes and materials belong to models the plan drops, so planning reads metadata only (mesh
/// slots and sections, texture descriptors) and geometry and pixels are exported for the assets that stay.
fn plan_with_pool(plan: &mut WorldAssetPlan, prefix: &str, pool: &mk_core::unreal_source::ExportPool, workers: usize, cancel: &AtomicBool,
    progress: &(dyn Fn(&str) + Sync)) -> Result<(), String> {
    use rayon::prelude::*;
    complete_asset_plan(plan, prefix, workers, cancel, progress, |operation, package| pool.export_metadata(operation, package, cancel))?;
    let mut payloads = BTreeMap::new();
    // A tree reads its own Nanite export and takes only its slots from this one, which the metadata has.
    for part in plan.manifest.meshes.iter().filter(|model| !model.tree).flat_map(|model| model.parts()) {
        payloads.entry(part.package.to_ascii_lowercase()).or_insert(("mesh", part.package.clone()));
    }
    for material in &plan.manifest.materials {
        payloads.entry(material.package.to_ascii_lowercase()).or_insert(("material", material.package.clone()));
    }
    let threads = rayon::ThreadPoolBuilder::new().num_threads(workers.max(1)).build().map_err(|e| e.to_string())?;
    let stage = StageProgress::new("remastered exports: kept geometry and textures", payloads.len(), progress);
    let exported: Vec<_> = threads.install(|| payloads.par_iter().map(|(_, (operation, package))| {
        // Keep only the directory: these manifests inline geometry and texture data; the import re-reads each when it converts that asset.
        let result = pool.export(operation, package, cancel).map(|(_, path)| path);
        stage.tick();
        result
    }).collect());
    if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
    for ((key, (operation, package)), result) in payloads.into_iter().zip(exported) {
        match result {
            Ok(path) => { plan.exports.insert(key, path); }
            // A metadata entry cannot convert; the import retries the export and reports the asset and its models.
            Err(error) => {
                plan.exports.remove(&key);
                plan.coverage.issues.push(CoverageIssue { source: package, kind: format!("{operation}_export"), detail: error, placed_references: 0 });
            }
        }
    }
    Ok(())
}

/// Logs `done/total` and the rate for one parallel stage at most every 10 s, and once when it completes.
struct StageProgress<'a> {
    label: &'a str,
    total: usize,
    done: std::sync::atomic::AtomicUsize,
    started: std::time::Instant,
    last: std::sync::Mutex<std::time::Instant>,
    log: &'a (dyn Fn(&str) + Sync),
}

impl<'a> StageProgress<'a> {
    fn new(label: &'a str, total: usize, log: &'a (dyn Fn(&str) + Sync)) -> Self {
        let now = std::time::Instant::now();
        Self { label, total, done: Default::default(), started: now, last: std::sync::Mutex::new(now), log }
    }

    fn tick(&self) {
        let done = self.done.fetch_add(1, Ordering::Relaxed) + 1;
        let now = std::time::Instant::now();
        let mut last = self.last.lock().unwrap();
        if done == self.total || now.duration_since(*last).as_secs() >= 10 {
            *last = now;
            let seconds = now.duration_since(self.started).as_secs_f64().max(0.001);
            (self.log)(&format!("{} {done}/{} ({:.0}/s, {:.0} s)", self.label, self.total, done as f64 / seconds, seconds));
        }
    }
}

fn plan_terrain(plan: &mut WorldAssetPlan, source: &mk_core::unreal_source::UnrealSource, plugins: &[Plugin], prefix: &str,
    transform: &ObjectTransform, cache: &Path, cancel: &AtomicBool) -> Result<(), String> {
    let catalog=source.export("landscape-catalog","/Game/Maps",&cache.join("terrain-catalog"),cancel)?;
    let frame=std::array::from_fn(|r|std::array::from_fn(|c|if c==3 {transform.offset[r]}else if r==c {transform.scale[r]}else{0.0}));
    let terrain=terrain::plan(plugins,&catalog,frame,cancel)?;
    plan.manifest.terrain=terrain.imports;
    plan.manifest.target_plugin=Some(format!("{prefix}.esm"));
    plan.coverage.issues.extend(terrain.issues);
    plan.terrain_coverage=terrain.coverage;
    let grass = terrain::grass_meshes(&catalog,prefix,transform.scale)?;
    for world in &mut plan.manifest.terrain {
        let coverage = plan.terrain_coverage.worlds.iter().find(|w| w.editor_id == world.worldspace).ok_or("Missing terrain coverage")?;
        world.grass = Some(grass.bindings.iter().filter(|binding| coverage.grass_types.contains(&binding.grass_type)).cloned().collect());
    }
    plan.terrain_coverage.grass_meshes = grass.bindings;
    plan.manifest.meshes.extend(grass.meshes);
    Ok(())
}

type MeshSlots = (Vec<Option<String>>, BTreeSet<usize>, PathBuf);

/// Exports every mesh and material the plan needs (in parallel) and drops record models that cannot convert, so the rest imports as a whole.
fn complete_asset_plan(plan: &mut WorldAssetPlan, prefix: &str, workers: usize, cancel: &AtomicBool, progress: &(dyn Fn(&str) + Sync),
    export: impl Fn(&str, &str) -> Result<(Value, PathBuf), String> + Sync) -> Result<(), String> {
    use rayon::prelude::*;
    // Each export thread keeps its own reader process with the whole archive set mounted; the caller bounds it.
    let pool = rayon::ThreadPoolBuilder::new().num_threads(workers.max(1)).build().map_err(|e| e.to_string())?;
    let mut packages: Vec<(String, String)> = Vec::new();
    let mut seen = BTreeSet::new();
    for part in plan.manifest.meshes.iter().flat_map(|model| model.parts()) {
        if seen.insert(part.package.to_ascii_lowercase()) { packages.push((part.package.to_ascii_lowercase(), part.package.clone())); }
    }
    let stage = StageProgress::new("remastered exports: meshes", packages.len(), progress);
    let exported: Vec<Result<MeshSlots, String>> = pool.install(|| packages.par_iter().map(|(_, package)| {
        if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
        let result = export("mesh", package).and_then(|(value, path)| Ok((mesh_material_packages(&value)?, used_material_slots(&value)?, path)));
        stage.tick();
        result
    }).collect());
    if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
    // A reader that cannot run at all fails every mesh; stop with that error instead of quietly giving every model its classic NIF.
    if !exported.is_empty() && exported.iter().all(Result::is_err) {
        let first = exported[0].as_ref().err().map(|error| error.chars().take(600).collect::<String>()).unwrap_or_default();
        return Err(format!("all {} remastered mesh exports failed; first: {first}", exported.len()));
    }
    let mut meshes = BTreeMap::new();
    for ((key, package), result) in packages.into_iter().zip(exported) {
        match result {
            Ok(slots) => { plan.exports.insert(key.clone(), slots.2.clone()); meshes.insert(key, slots); }
            Err(error) => plan.coverage.issues.push(CoverageIssue { source: package, kind: "mesh_export".into(), detail: error, placed_references: 0 }),
        }
    }
    let mut materials = BTreeMap::new();
    // Per model, per part: the materials its used sections need (None when the part cannot convert).
    let mut model_materials: Vec<Vec<Option<Vec<String>>>> = Vec::new();
    for model in &plan.manifest.meshes {
        let source = model.source_form.clone().unwrap_or_else(|| model.prefix.clone());
        let mut part_materials = Vec::new();
        for part in model.parts() {
            let Some((slots, used, _)) = meshes.get(&part.package.to_ascii_lowercase()) else { part_materials.push(None); continue };
            let mut used_materials = Some(Vec::new());
            // Overrides past the mesh's slot count are ignored, as in Unreal (GetMaterial only reads existing slots).
            for &index in used {
                match part.material_overrides.get(index).and_then(|p| p.as_ref()).or(slots[index].as_ref()) {
                    Some(package) => {
                        materials.entry(package.to_ascii_lowercase()).or_insert_with(|| package.clone());
                        if let Some(keys) = &mut used_materials { keys.push(package.to_ascii_lowercase()); }
                    }
                    None => {
                        plan.coverage.issues.push(CoverageIssue { source: source.clone(),
                            kind: "missing_material".into(), detail: format!("{} has no material for used section slot {index}", part.package), placed_references: 0 });
                        used_materials = None;
                    }
                }
            }
            part_materials.push(used_materials);
        }
        model_materials.push(part_materials);
    }
    let materials: Vec<(String, String)> = materials.into_iter().collect();
    let recipe = "oblivion-auto-v1";
    let stage = StageProgress::new("remastered exports: materials", materials.len(), progress);
    let exported: Vec<Result<Option<PathBuf>, String>> = pool.install(|| materials.par_iter().map(|(_, package)| {
        if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
        let result = export("material", package).and_then(|(value, path)| {
            if materials_native::unreal::effect_overlay(&value) { return Ok(None); }
            materials_native::unreal::normalize_export(&value, recipe).map_err(|e| e.to_string())?;
            Ok(Some(path))
        });
        stage.tick();
        result
    }).collect());
    if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
    let mut converted = BTreeSet::new();
    let mut overlays = BTreeSet::new();
    for (index, ((key, package), result)) in materials.into_iter().zip(exported).enumerate() {
        match result {
            Ok(Some(path)) => {
                plan.exports.insert(key.clone(), path);
                converted.insert(key);
                plan.manifest.materials.push(MaterialImport { package, prefix: format!("{prefix}/materials/{index:06}"), recipe: recipe.into() });
            }
            Ok(None) => { overlays.insert(key); }
            Err(error) => plan.coverage.issues.push(CoverageIssue { source: package, kind: "unsupported_material".into(), detail: error, placed_references: 0 }),
        }
    }
    // A part drawn only with effect overlays (a bound weapon's energy shell) is light, not a surface: the model keeps its
    // other parts and reports the omission. Grass meshes (no source form) stay: terrain bindings report their own failures.
    let effect = |keys: &Option<Vec<String>>| keys.as_ref().is_some_and(|keys| !keys.is_empty() && keys.iter().all(|key| overlays.contains(key)));
    let mut keep = Vec::new();
    for (parts, model) in model_materials.into_iter().zip(&mut plan.manifest.meshes) {
        let omitted: Vec<bool> = parts.iter().map(effect).collect();
        let surfaces = parts.iter().zip(&omitted).all(|(keys, &omit)| omit || keys.as_ref().is_some_and(|keys| keys.iter().all(|key| converted.contains(key))));
        let kept = model.source_form.is_none() || surfaces && omitted.contains(&false);
        keep.push(kept);
        if let (true, Some(source), MeshGeometry::Composite { parts }) = (kept, &model.source_form, &mut model.geometry) {
            let mut omit = omitted.iter();
            parts.retain(|part| {
                let omit = *omit.next().unwrap_or(&false);
                if omit {
                    plan.coverage.issues.push(CoverageIssue { source: source.clone(), kind: "omitted_effect_part".into(),
                        detail: format!("{} only draws additive unlit effect materials", part.package), placed_references: 0 });
                }
                !omit
            });
        }
    }
    let mut keep = keep.into_iter();
    plan.manifest.meshes.retain(|_| keep.next().unwrap_or(false));
    plan.coverage.planned_models = plan.manifest.meshes.len();
    plan.coverage.planned_materials = plan.manifest.materials.len();
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct ImportedModels {
    pub manifest: ImportManifest,
    pub failures: Vec<CoverageIssue>,
    pub assets_written: u32,
}

/// Converts the plan's materials, then its record models, past individual failures; the result lists only models whose NIF was written.
pub fn import_planned_models(source: &mk_core::unreal_source::UnrealSource, plan: &WorldAssetPlan, mod_path: &Path,
    workers: usize, cancel: &AtomicBool, progress: &(dyn Fn(&str) + Sync)) -> Result<ImportedModels, String> {
    use crate::phase::unreal_materials::{UnrealMaterialParams, import_material};
    use crate::phase::unreal_meshes::{UnrealMeshParams, import_mesh};
    use rayon::prelude::*;
    validate_materials(&plan.manifest.materials)?;
    let pool = rayon::ThreadPoolBuilder::new().num_threads(workers.max(1)).build().map_err(|e| e.to_string())?;
    let params = UnrealMaterialParams { source: source.clone(), materials: Vec::new(), exports: plan.exports.clone() };
    let stage = StageProgress::new("remastered import: materials", plan.manifest.materials.len(), progress);
    let results: Vec<_> = pool.install(|| plan.manifest.materials.par_iter().map(|material| {
        let result = import_material(&params, material, mod_path, cancel);
        stage.tick();
        result
    }).collect());
    if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
    let mut imported = ImportedModels { manifest: ImportManifest { schema: 1, source_game: plan.manifest.source_game.clone(), materials: Vec::new(),
        meshes: Vec::new(), terrain: Vec::new(), target_plugin: None }, failures: Vec::new(), assets_written: 0 };
    for (material, result) in plan.manifest.materials.iter().zip(results) {
        match result {
            Ok(written) => { imported.assets_written += written; imported.manifest.materials.push(material.clone()); }
            Err(error) => imported.failures.push(CoverageIssue { source: material.package.clone(), kind: "material_import".into(), detail: error, placed_references: 0 }),
        }
    }
    let models: Vec<&MeshImport> = plan.manifest.meshes.iter().filter(|model| model.source_form.is_some()).collect();
    let params = UnrealMeshParams { source: source.clone(), meshes: Vec::new(), materials: imported.manifest.materials.clone(), exports: plan.exports.clone() };
    let stage = StageProgress::new("remastered import: models", models.len(), progress);
    let results: Vec<_> = pool.install(|| models.par_iter().map(|model| {
        let result = import_mesh(&params, model, mod_path, cancel);
        stage.tick();
        result
    }).collect());
    if cancel.load(Ordering::Relaxed) { return Err("cancelled".into()); }
    for (model, result) in models.into_iter().zip(results) {
        match result {
            Ok(()) => { imported.assets_written += 1; imported.manifest.meshes.push(model.clone()); }
            Err(error) => imported.failures.push(CoverageIssue { source: model.source_form.clone().unwrap_or_default(), kind: "mesh_import".into(), detail: error, placed_references: 0 }),
        }
    }
    Ok(imported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Rec, Sub};
    use serde_json::json;

    #[test]
    fn grass_bindings_must_match_the_converted_mesh_frame() {
        let value = json!({"schema":1,"source_game":"oblivionremastered","target_plugin":"B21_ImperialCity.esm","materials":[],
            "meshes":[{"prefix":"B21_ImperialCity/grass","package":"/Game/Grass","scale":[0.7,-0.7,0.7],"offset":[0,0,0]}],
            "terrain":[{"worldspace":"Tamriel","packages":["/Game/Tile"],"cells":[[0,0]],
                "unreal_to_target":[[0.7,0,0,0],[0,-0.7,0,0],[0,0,0.7,0]],
                "grass":[{"grass_type":"/Game/Grass.Grass","variety_index":0,"model":"B21_ImperialCity/grass.nif","mesh_scale":[0.7,-0.7,0.7]}]}]});
        let manifest:ImportManifest = serde_json::from_value(value.clone()).unwrap();
        manifest.validate().unwrap();
        for change in [json!({"scale":[1,1,1]}),json!({"offset":[1,0,0]}),json!({"prefix":"B21_ImperialCity/other"}),
            json!({"component_transform":[[1,0,0,5],[0,1,0,0],[0,0,1,0]]})] {
            let mut invalid = value.clone();
            for (key,item) in change.as_object().unwrap() { invalid["meshes"][0][key] = item.clone(); }
            assert!(serde_json::from_value::<ImportManifest>(invalid).unwrap().validate().unwrap_err().contains("Grass binding"));
        }
    }

    fn fixture() -> Plugin {
        let rec = |sig, id, fields: Vec<([u8; 4], Vec<u8>)>| Rec { sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect() };
        Plugin::from_records("Oblivion.esm", &[], &[
            rec(*b"STAT", 0x800, vec![(*b"MODL", b"old.nif\0".to_vec())]),
            rec(*b"NPC_", 0x801, vec![]), rec(*b"LIGH", 0x802, vec![]),
            rec(*b"REFR", 0x900, vec![(*b"NAME", 0x800u32.to_le_bytes().to_vec())]),
            rec(*b"REFR", 0x901, vec![(*b"NAME", 0x800u32.to_le_bytes().to_vec())]),
            rec(*b"ACHR", 0x902, vec![(*b"NAME", 0x801u32.to_le_bytes().to_vec())]),
            rec(*b"REFR", 0x903, vec![(*b"NAME", 0x802u32.to_le_bytes().to_vec())]),
        ]).unwrap()
    }

    fn index(rows: Value) -> Value {
        json!({"schema":"bethesda-unreal-export-v1", "game":"oblivionremastered", "operation":"oblivion-forms", "source":"",
            "payload":{"adapter":"oblivion-remastered-forms-v2", "forms":rows}})
    }

    #[test]
    fn plans_each_used_base_once_and_reports_unhandled_actors() {
        let cancel = AtomicBool::new(false);
        let plugin = fixture();
        let required = required_bases(&plugin, &cancel).unwrap();
        let row = json!({"form_id":0x800, "status":"resolved-components", "scene":{"issues":[],"components":[{
            "name":"mesh", "visible":true, "mesh":"/Game/Mesh.Mesh", "parent":null, "material_overrides":[],
            "component_transform":[[1,0,0,0],[0,1,0,0],[0,0,1,0]]}]}});
        let bytes = serde_json::to_vec(&index(json!([row, {"form_id":0x999,"status":"error"}]))).unwrap();
        let index = read_form_index(bytes.as_slice(), &required.references, &cancel).unwrap();
        assert_eq!(index.forms.len(), 1);
        let (manifest, coverage) = plan_models(&plugin, required, &index, "B21_ImperialCity", &ObjectTransform {
            scale:[1.0;3], offset:[0.0;3], evidence:"fixture identity".into() }, &cancel).unwrap();
        assert_eq!(manifest.meshes.len(), 1);
        assert_eq!(manifest.meshes[0].source_form.as_deref(), Some("000800:Oblivion.esm"));
        assert_eq!(coverage.placed_references, 4);
        assert_eq!(coverage.nonvisual_bases, 1);
        assert_eq!(coverage.issues.len(), 1);
        assert_eq!(coverage.issues[0].kind, "unsupported_record");
        manifest.validate().unwrap();
    }

    #[test]
    fn skeletal_scenes_plan_only_for_weapons_and_report_left_out_effects() {
        let cancel = AtomicBool::new(false);
        let rec = |sig, id, fields: Vec<([u8; 4], Vec<u8>)>| Rec { sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect() };
        let plugin = Plugin::from_records("Oblivion.esm", &[], &[
            rec(*b"WEAP", 0x800, vec![(*b"MODL", b"bow.nif\0".to_vec())]),
            rec(*b"STAT", 0x801, vec![(*b"MODL", b"banner.nif\0".to_vec())]),
            rec(*b"REFR", 0x900, vec![(*b"NAME", 0x800u32.to_le_bytes().to_vec())]),
            rec(*b"REFR", 0x901, vec![(*b"NAME", 0x801u32.to_le_bytes().to_vec())]),
        ]).unwrap();
        let required = required_bases(&plugin, &cancel).unwrap();
        let scene = json!({"issues":[], "notes":["Particle effect left out of the geometry: BoundEffect (NiagaraComponent)"], "components":[{
            "name":"bow", "visible":true, "mesh":"/Game/SK_Bow.SK_Bow", "skeletal":true, "parent":null, "material_overrides":[],
            "component_transform":[[1,0,0,0],[0,1,0,0],[0,0,1,0]]}]});
        let rows = json!([{"form_id":0x800, "status":"resolved-components", "scene":scene}, {"form_id":0x801, "status":"resolved-components", "scene":scene}]);
        let index = read_form_index(serde_json::to_vec(&index(rows)).unwrap().as_slice(), &required.references, &cancel).unwrap();
        let (manifest, coverage) = plan_models(&plugin, required, &index, "B21_ImperialCity", &ObjectTransform {
            scale:[1.0;3], offset:[0.0;3], evidence:"fixture identity".into() }, &cancel).unwrap();
        assert_eq!(manifest.meshes.iter().map(|m| m.source_form.as_deref()).collect::<Vec<_>>(), [Some("000800:Oblivion.esm")]);
        let issues: Vec<_> = coverage.issues.iter().map(|i| (i.source.as_str(), i.kind.as_str())).collect();
        assert_eq!(issues, [("000800:Oblivion.esm", "omitted_particle_effect"), ("000801:Oblivion.esm", "unsupported_scene")]);
    }

    #[test]
    fn index_rejects_duplicates_stale_adapters_partial_indexes_and_cancellation() {
        let required = BTreeMap::from([(0x800, 1)]);
        let cancel = AtomicBool::new(false);
        let row = json!({"form_id":0x800,"status":"no-blueprint"});
        assert!(read_form_index(serde_json::to_vec(&index(json!([row,row]))).unwrap().as_slice(), &required, &cancel).is_err());
        let mut data = index(json!([]));
        data["source"] = json!("some-filter");
        assert!(read_form_index(serde_json::to_vec(&data).unwrap().as_slice(), &required, &cancel).is_err());
        data = index(json!([])); data["payload"]["adapter"] = json!("oblivion-remastered-forms-v1");
        assert!(read_form_index(serde_json::to_vec(&data).unwrap().as_slice(), &required, &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(read_form_index(serde_json::to_vec(&index(json!([row]))).unwrap().as_slice(), &required, &cancel).is_err());
    }

    #[test]
    fn winning_overrides_resolve_master_order_and_keep_exact_identity() {
        let base = fixture();
        let patch = |name: &str, masters: &[&str], id: u32, base: u32| Plugin::from_records(name, masters, &[Rec {
            sig:*b"REFR", form_id:id, flags:0, version_control:0, form_version:0, version2:0,
            subs:vec![Sub { sig:*b"NAME", data:base.to_le_bytes().to_vec() },
                Sub { sig:*b"XAAG", data:[1u32,2,3,4].into_iter().flat_map(u32::to_le_bytes).collect() },
                Sub { sig:*b"XACN", data:b"L_AnvilWorld\0\xCC\xCC".to_vec() }] }]).unwrap();
        let dlc = Plugin::from_records("DLC.esp", &["Oblivion.esm"], &[]).unwrap();
        let altar = patch("AltarESPMain.esp", &["DLC.esp", "Oblivion.esm"], 0x01000900, 0x01000800);
        let source = planning_sources(&[base, dlc, altar], &AtomicBool::new(false)).unwrap();
        assert_eq!(source.winners["000900:Oblivion.esm"], "AltarESPMain.esp");
        assert_eq!(source.plugin.read(0x900).unwrap().first(b"NAME").unwrap(), 0x800u32.to_le_bytes());
        let identities = placed_identities(&source, &AtomicBool::new(false)).unwrap();
        let identity = identities.iter().find(|row| row.source == "000900:Oblivion.esm").unwrap();
        assert_eq!(identity.guid, Some([1,2,3,4]));
        assert_eq!(identity.cell_name.as_deref(), Some("L_AnvilWorld"));
        assert!(planning_sources(&[patch("Bad.esp", &["Absent.esm"], 0x900, 0x800)], &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn form_owner_resolution_requires_unique_exact_editor_and_local_id() {
        let record = |id, editor: &str| Rec { sig:*b"STAT", form_id:id, flags:0, version_control:0, form_version:0, version2:0,
            subs:vec![Sub { sig:*b"EDID", data:format!("{editor}\0").into_bytes() }] };
        let plugin = Plugin::from_records("DLC.esp", &["Oblivion.esm"], &[record(0x800,"Base"), record(0x01000800,"DLCModel")]).unwrap();
        let required = BTreeMap::from([(0x01000800,1)]);
        let data = serde_json::to_vec(&index(json!([{"form_id":0x05000800,"editor_id":"DLCModel","status":"resolved-components"},
            {"form_id":0x01000801,"editor_id":"DLCModel"}, {"form_id":0x01000800,"editor_id":"dlcmodel"}]))).unwrap();
        let resolved = read_model_form_index(data.as_slice(), &plugin, &required, &AtomicBool::new(false)).unwrap();
        assert!(resolved.owner_resolved);
        assert_eq!(resolved.forms.len(),1);
        assert_eq!(resolved.forms[&0x01000800].form_id,Some(0x05000800));
        let ambiguous = Plugin::from_records("DLC.esp", &["Oblivion.esm"], &[record(0x800,"DLCModel"),record(0x01000800,"DLCModel")]).unwrap();
        assert!(read_model_form_index(data.as_slice(), &ambiguous, &required, &AtomicBool::new(false)).unwrap().forms.is_empty());
    }

    fn asset_plan(parts: Value) -> WorldAssetPlan {
        let mesh: MeshImport = serde_json::from_value(json!({"prefix":"B21_ImperialCity/models/test", "scale":[1,1,1], "offset":[0,0,0], "parts":parts})).unwrap();
        WorldAssetPlan { manifest: ImportManifest { schema:1, source_game:"oblivionremastered".into(), materials:vec![], meshes:vec![mesh],terrain:vec![],target_plugin:None },
            coverage:WorldCoverage::default(), exports:BTreeMap::new(), source_index:Value::Null,
            transform:ObjectTransform { scale:[1.0;3], offset:[0.0;3], evidence:"fixture".into() }, winning_plugins:BTreeMap::new(), placed_identities:vec![], source_plugins:vec![], terrain_coverage:Default::default() }
    }

    #[test]
    fn exports_unique_meshes_and_only_used_override_materials_with_deduplicated_failures() {
        let mut plan = asset_plan(json!([
            {"package":"/Game/Mesh", "material_overrides":["/Game/Override",null]},
            {"package":"/Game/MESH", "material_overrides":["/Game/OVERRIDE",null]},
            {"package":"/Game/Broken"}, {"package":"/Game/BROKEN"}
        ]));
        let mut record = plan.manifest.meshes[0].clone();
        record.prefix = "B21_ImperialCity/models/record".into();
        record.source_form = Some("000800:Oblivion.esm".into());
        plan.manifest.meshes.push(record);
        let requests = std::sync::Mutex::new(Vec::new());
        complete_asset_plan(&mut plan, "B21_ImperialCity", 2, &AtomicBool::new(false), &|_| {}, |operation, package| {
            requests.lock().unwrap().push((operation.to_owned(), package.to_owned()));
            if operation == "mesh" && package == "/Game/Mesh" {
                Ok((json!({"schema":"bethesda-unreal-export-v1", "operation":"mesh", "payload":{
                    "materials":["/Game/Default.Default", "/Game/Unused.Unused"],
                    "sections":[{"MaterialIndex":0,"FirstIndex":0,"NumTriangles":1}]}}), PathBuf::from("mesh-cache")))
            } else { Err("fixture unsupported export".into()) }
        }).unwrap();
        let mut requests = requests.into_inner().unwrap();
        requests.sort();
        assert_eq!(requests, vec![("material".into(), "/Game/Override".into()), ("mesh".into(), "/Game/Broken".into()), ("mesh".into(), "/Game/Mesh".into())]);
        assert_eq!(plan.coverage.issues.len(), 2);
        assert_eq!(plan.manifest.meshes.len(), 1, "the record model with a failed part is dropped; source-less grass stays");
        assert!(plan.manifest.meshes[0].source_form.is_none());
        assert_eq!(plan.coverage.planned_models, 1);
        assert_eq!(plan.exports.len(), 1);
        assert!(plan.require_model_coverage().is_err());
    }

    #[test]
    fn effect_overlay_parts_are_left_out_and_the_surface_parts_stay() {
        let mut plan = asset_plan(json!([{"package":"/Game/Blade"}, {"package":"/Game/Shell"}]));
        plan.manifest.meshes[0].source_form = Some("000800:Oblivion.esm".into());
        let texture = |name: &str, srgb: bool| json!({"ParameterInfo":{"Association":"GlobalParameter","Index":-1,"Name":name},
            "texture":{"status":"exported","width":4,"height":4,"mips":1,"format":"PF_DXT1","file":format!("{name}.bin"),"bytes":8,"srgb":srgb}});
        let gem = json!({"schema":"bethesda-unreal-export-v1","operation":"material","source":"/Game/Gem","payload":{"blend_mode":"BLEND_Opaque",
            "material":{"Properties":{}},"parents":[{"Name":"M_Prop_Crystal","Properties":{}}],"switches":{},
            "compiled_parameters":[{"shader_map_id":{"QualityLevel":"Num"},"resource_hash":"h","numeric_parameters":[],
                "texture_parameters":[texture("BaseColor Map", true), texture("NNR Map", false)]}]}});
        let glow = json!({"schema":"bethesda-unreal-export-v1","operation":"material","source":"/Game/Glow","payload":{"blend_mode":"BLEND_Additive",
            "material":{"Properties":{"BasePropertyOverrides":{"ShadingModel":"EMaterialShadingModel::MSM_Unlit"}}},"parents":[{"Name":"M_Colorful_Noise","Properties":{}}]}});
        let mesh = |material: &str| json!({"schema":"bethesda-unreal-export-v1","operation":"mesh","payload":{"materials":[material],
            "sections":[{"MaterialIndex":0,"FirstIndex":0,"NumTriangles":1}]}});
        complete_asset_plan(&mut plan, "B21_ImperialCity", 1, &AtomicBool::new(false), &|_| {}, |operation, package| Ok((match (operation, package) {
            ("mesh", "/Game/Blade") => mesh("/Game/Gem.Gem"),
            ("mesh", _) => mesh("/Game/Glow.Glow"),
            (_, "/Game/Gem") => gem.clone(),
            _ => glow.clone(),
        }, PathBuf::from("cache")))).unwrap();
        assert_eq!(plan.manifest.meshes[0].parts().iter().map(|part| part.package.as_str()).collect::<Vec<_>>(), ["/Game/Blade"]);
        assert_eq!(plan.coverage.issues.iter().map(|issue| issue.kind.as_str()).collect::<Vec<_>>(), ["omitted_effect_part"]);
        assert_eq!(plan.manifest.materials.len(), 1);
        let mut shell_only = asset_plan(json!([{"package":"/Game/Shell"}]));
        shell_only.manifest.meshes[0].source_form = Some("000801:Oblivion.esm".into());
        complete_asset_plan(&mut shell_only, "B21_ImperialCity", 1, &AtomicBool::new(false), &|_| {}, |operation, _| Ok((
            if operation == "mesh" { mesh("/Game/Glow.Glow") } else { glow.clone() }, PathBuf::from("cache")))).unwrap();
        assert!(shell_only.manifest.meshes.is_empty(), "a model that is only light has no surface to import");
    }

    #[test]
    fn planned_import_records_each_failure_and_lists_only_built_models() {
        let temp = tempfile::tempdir().unwrap();
        let source = mk_core::unreal_source::UnrealSource { game_id:"oblivionremastered".into(), paks:temp.path().join("paks"),
            usmap:temp.path().join("missing.usmap"), engine:"GAME_UE5_3".into(), exporter:temp.path().join("missing.exe") };
        let mut plan = asset_plan(json!([{"package":"/Game/Mesh"}]));
        plan.manifest.meshes[0].source_form = Some("000800:Oblivion.esm".into());
        plan.manifest.materials.push(MaterialImport { package:"/Game/Material".into(), prefix:"B21_ImperialCity/materials/000000".into(), recipe:"oblivion-auto-v1".into() });
        let imported = import_planned_models(&source, &plan, temp.path(), 2, &AtomicBool::new(false), &|_| {}).unwrap();
        let kinds: Vec<_> = imported.failures.iter().map(|issue| issue.kind.as_str()).collect();
        assert_eq!(kinds, ["material_import", "mesh_import"]);
        assert!(imported.manifest.meshes.is_empty() && imported.manifest.materials.is_empty());
        assert!(import_planned_models(&source, &plan, temp.path(), 1, &AtomicBool::new(true), &|_| {}).is_err());
    }

    #[test]
    fn a_reader_that_fails_every_mesh_stops_the_plan() {
        let mut plan = asset_plan(json!([{"package":"/Game/Mesh"}, {"package":"/Game/Other"}]));
        let result = complete_asset_plan(&mut plan, "B21_ImperialCity", 1, &AtomicBool::new(false), &|_| {},
            |_, package| Err(format!("Unreal exporter exited during {package}")));
        assert!(result.unwrap_err().starts_with("all 2 remastered mesh exports failed; first: Unreal exporter exited"));
    }

    /// MK_WORKSPACE points a secondary checkout's test at the checkout that holds the reader build and extracted exports.
    fn installed_remaster() -> (PathBuf, &'static Path, mk_core::unreal_source::UnrealSource) {
        let workspace = std::env::var("MK_WORKSPACE").map_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."), PathBuf::from);
        let content = Path::new("C:/Games/Oblivion Remastered/OblivionRemastered/Content");
        let source = mk_core::unreal_source::UnrealSource { game_id:"oblivionremastered".into(), paks:content.join("Paks"), engine:"GAME_UE5_3".into(),
            usmap:std::env::var("OBLIVION_REMASTERED_USMAP").expect("set OBLIVION_REMASTERED_USMAP to the game's .usmap").into(),
            exporter:mk_core::paths::AppPaths::new(&workspace).unreal_exporter() };
        (workspace, content, source)
    }

    #[cfg(windows)]
    fn peak_working_set_gb() -> f64 {
        #[repr(C)]
        #[derive(Default)]
        struct Counters { cb: u32, page_faults: u32, peak_working_set: usize, rest: [usize; 7] }
        unsafe extern "system" {
            fn GetCurrentProcess() -> isize;
            fn K32GetProcessMemoryInfo(process: isize, counters: *mut Counters, cb: u32) -> i32;
        }
        let mut counters = Counters { cb: size_of::<Counters>() as u32, ..Default::default() };
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
        counters.peak_working_set as f64 / (1u64 << 30) as f64
    }

    /// The regen's remastered-model step over every model record. MK_OBLIVION_IDENTITY names a digest of the plan, the
    /// import result and every written byte: the first run writes it, later runs must match it.
    #[cfg(windows)]
    #[test]
    #[ignore = "requires installed Oblivion Remastered, its usmap, the current Unreal reader and extracted/oblivionremastered/.bacup"]
    fn installed_record_models_peak_memory_and_identical_output() {
        let (workspace, content, source) = installed_remaster();
        let data = content.join("Dev/ObvData/Data");
        let plugins: Vec<_> = ["Oblivion.esm", "DLCBattlehornCastle.esp", "DLCFrostcrag.esp", "DLCHorseArmor.esp", "DLCMehrunesRazor.esp",
            "DLCOrrery.esp", "DLCShiveringIsles.esp", "DLCSpellTomes.esp", "DLCThievesDen.esp", "DLCVileLair.esp", "Knights.esp", "AltarESPMain.esp"]
            .iter().map(|name| data.join(name)).collect();
        let extracted = workspace.join("extracted/oblivionremastered/.bacup");
        let cancel = AtomicBool::new(false);
        let log = |line: &str| println!("{line}");
        std::fs::create_dir_all(workspace.join("tmp")).unwrap();
        let forms = tempfile::tempdir_in(workspace.join("tmp")).unwrap();
        let mut form_index = extracted.join("unreal_bindings.json");
        if !form_index_current(&source, &form_index, &cancel) {
            source.export("oblivion-forms", "", &forms.path().join("forms"), &cancel).unwrap();
            form_index = forms.path().join("forms/manifest.json");
        }
        let started = std::time::Instant::now();
        let plan = plan_world_assets(&source, &plugins, &form_index, "OblivionRemastered", &remaster_object_transform(),
            &extracted.join("exports"), PlanScope::RecordModels, 8, &cancel, &log).unwrap();
        println!("PLAN {:.0} s: {} models, {} materials; peak working set {:.2} GB", started.elapsed().as_secs_f64(),
            plan.manifest.meshes.len(), plan.manifest.materials.len(), peak_working_set_gb());
        let output = tempfile::tempdir_in(workspace.join("tmp")).unwrap();
        let imported = import_planned_models(&source, &plan, output.path(), 16, &cancel, &log).unwrap();
        println!("IMPORT {:.0} s: {} models, {} materials, {} assets; peak working set {:.2} GB", started.elapsed().as_secs_f64(),
            imported.manifest.meshes.len(), imported.manifest.materials.len(), imported.assets_written, peak_working_set_gb());
        let hash = |bytes: &[u8]| blake3::hash(bytes).to_hex().to_string();
        let mut digest = format!("plan {}\nimported {}\n", hash(&serde_json::to_vec(&plan).unwrap()), hash(&serde_json::to_vec(&imported).unwrap()));
        let mut files: Vec<_> = walkdir::WalkDir::new(output.path()).into_iter().map(Result::unwrap).filter(|entry| entry.file_type().is_file())
            .map(|entry| entry.into_path()).collect();
        files.sort();
        for path in files {
            digest += &format!("{} {}\n", path.strip_prefix(output.path()).unwrap().display(), hash(&std::fs::read(&path).unwrap()));
        }
        let identity = PathBuf::from(std::env::var("MK_OBLIVION_IDENTITY").unwrap());
        match std::fs::read_to_string(&identity) {
            Ok(baseline) => assert!(baseline == digest, "output changed; first difference {:?}", baseline.lines().zip(digest.lines()).find(|(a, b)| a != b)),
            Err(_) => std::fs::write(&identity, &digest).unwrap(),
        }
    }
}
