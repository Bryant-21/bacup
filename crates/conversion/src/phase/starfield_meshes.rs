//! starfield_meshes: FO4 NIF -> Starfield NIF + `.mesh` phase. Params are a pre-resolved `nifs` entry list (`nif_rel`,
//! `resolved_path`, optional `parts`/`magazine`/`door`/`material_swaps`) plus `source_extracted`; the source plugin is never read.
//! A source NIF whose Havok collision blob does not decode counts toward `collision_fallbacks` (only `Box` prims come back).
//! MaterialID CRCs hash the lowercase, backslash-separated path: `mat_out_rel` and the writer both normalize it (idempotently).
//! Skinning: character, armor, clothes, power armor and super mutant NIFs rebind onto the Starfield human rig; other
//! `actors/<creature>/` NIFs use the creature rig already written under `<mod>/data/meshes/actors/<creature>/characterassets/`.
//! A missing rig leaves that folder's skinned shapes as statics. Doors (`"door": true`) go through `starfield_doors::convert_fo4_door`.

use conv_core::error::ConversionError;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use rayon::prelude::*;
use regen_core::{AssetJob, DataPath, ItemFailure, JobCx, JobKey, JobKind, Jobs, Sink, SinkError};
use serde_json::Value as JsonValue;

use crate::phase::nifs::outputs;
use crate::phase::progress::ProgressReporter;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use nif_core_native::model::{NifBlock, NifFile, NifValue};
use nif_core_native::sf_bone_map::SfHumanRig;
use nif_core_native::starfield_write::{self, CollisionMode};

pub use conv_rules_starfield::fo4_starfield::power_armor::MATERIAL_BAKE as STARFIELD_MATERIAL_BAKE;
pub use conv_rules_starfield::fo4_starfield::weapon::{WEAPON_BUILD as STARFIELD_WEAPON_BUILD, WEAPON_PART as STARFIELD_WEAPON_PART};
use conv_rules_starfield::fo4_starfield::material_swap::swap_key;

/// A `Log` event every N converted entries; `ProgressReporter` only emits throttled `Progress` events.
const LOG_PROGRESS_STEP: usize = 100;

pub use crate::phase::starfield_materials::mat_out_rel;

fn resolve_path(source_extracted: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        source_extracted.join(p)
    }
}

/// The `Name` (source `.bgsm` path) of the shape's linked lighting or effect shader property, if non-empty.
pub(crate) fn shader_material_rel(nif: &NifFile, shape: &NifBlock) -> Option<String> {
    let id = match shape.get_field("Shader Property") {
        Some(NifValue::Ref(id)) if *id >= 0 => *id as usize,
        _ => return None,
    };
    let shader = nif.blocks.get(id)?;
    match shader.get_field("Name") {
        Some(NifValue::String(name)) => {
            let trimmed = name.trim().trim_matches('\0');
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        _ => None,
    }
}

#[derive(Debug)]
pub struct ConvertedNif {
    pub nif_bytes: Vec<u8>,
    /// `(path under Data including the `geometries/` prefix, bytes)`.
    pub mesh_files: Vec<(String, Vec<u8>)>,
    pub collision_fallback: bool,
    /// Other files under Data the NIF needs, `(path, bytes)`.
    pub files: Vec<(String, Vec<u8>)>,
}

/// Converts one FO4 NIF's bytes to a Starfield NIF + `.mesh` files. `rel_path` is only error-message context.
pub fn convert_one_nif(fo4_bytes: &[u8], rel_path: &str, skin_rig: Option<&SfHumanRig>) -> Result<ConvertedNif, ConversionError> {
    convert_with_parts(fo4_bytes, &[], rel_path, skin_rig, None, &[])
}

/// [`mat_out_rel`] of the swap's override when `swaps` replaces this material.
fn swapped(bgsm_rel: &str, swaps: &[(String, String)]) -> String {
    let out = mat_out_rel(bgsm_rel);
    let key = swap_key(bgsm_rel);
    match swaps.iter().find(|(k, _)| *k == key) {
        Some((_, over)) if out.ends_with(&key) => format!("{}{over}", &out[..out.len() - key.len()]),
        _ => out,
    }
}

fn parse(bytes: &[u8], rel_path: &str) -> Result<NifFile, ConversionError> {
    NifFile::from_bytes(bytes, None).map_err(|error| ConversionError::context(format!("{rel_path}: failed to parse FO4 NIF: {error}"), error))
}

/// [`convert_one_nif`] for weapon NIFs: `weapons/` NIFs and any NIF given a `magazine` node take the Starfield weapon layout.
/// A modular base converts alone (OMOD parts are their own NIFs); `parts` give it the default build's collision and projectile
/// origin. `swaps` (`[key, override]`, [`swap_key`] form) replace the shapes' materials.
pub fn convert_with_parts(fo4_bytes: &[u8], parts: &[(String, Vec<u8>)], rel_path: &str, skin_rig: Option<&SfHumanRig>, magazine: Option<&str>, swaps: &[(String, String)]) -> Result<ConvertedNif, ConversionError> {
    let nif_in = parse(fo4_bytes, rel_path)?;
    let parsed = parts.iter().map(|(path, bytes)| Ok((path.clone(), parse(bytes, path)?))).collect::<Result<Vec<_>, ConversionError>>()?;
    // A part no connect point accepts is left off the build.
    let build = (!parsed.is_empty()).then(|| nif_core_native::weapon_assembly::assemble_default_build(&nif_in, &parsed).0);

    let mat_path_for = |shape: &NifBlock| -> String {
        shader_material_rel(&nif_in, shape).map(|bgsm_rel| swapped(&bgsm_rel, swaps)).unwrap_or_default()
    };

    let weapon = magazine.is_some() || rel_path.replace('\\', "/").to_ascii_lowercase().trim_start_matches('/').starts_with("weapons/");
    let out = if weapon {
        starfield_write::convert_fo4_weapon_nif_to_starfield(&nif_in, build.as_ref().unwrap_or(&nif_in), &mat_path_for, magazine.unwrap_or(starfield_write::MAGAZINE_NODES[0]))
    } else {
        starfield_write::convert_fo4_nif_to_starfield_parsed(&nif_in, &mat_path_for, CollisionMode::FromFo4Prims, skin_rig)
    }
    .map_err(|error| ConversionError::context(format!("{rel_path}: {error}"), error))?;

    Ok(ConvertedNif {
        nif_bytes: out.nif_bytes,
        mesh_files: out.mesh_files,
        collision_fallback: out.collision_fallback,
        files: Vec::new(),
    })
}

/// [`convert_one_nif`] for a DOOR model: the animated layout plus its rig and clips.
pub fn convert_door_nif(fo4_bytes: &[u8], rel_path: &str) -> Result<ConvertedNif, ConversionError> {
    let nif_in = parse(fo4_bytes, rel_path)?;
    let mat_path_for = |shape: &NifBlock| shader_material_rel(&nif_in, shape).map(|bgsm_rel| mat_out_rel(&bgsm_rel)).unwrap_or_default();
    let door = crate::starfield_doors::convert_fo4_door(&nif_in, rel_path, &mat_path_for)?;
    Ok(ConvertedNif { nif_bytes: door.mesh.nif_bytes, mesh_files: door.mesh.mesh_files, collision_fallback: door.mesh.collision_fallback, files: door.files })
}

struct NifEntry {
    nif_rel: String,
    resolved_path: PathBuf,
    /// Weapon default-build part NIFs attached to `resolved_path` before conversion.
    parts: Vec<PathBuf>,
    magazine: Option<String>,
    door: bool,
    material_swaps: Vec<(String, String)>,
}

fn parse_nif_entries(
    params: &JsonValue,
    source_extracted: &Path,
) -> Result<Vec<NifEntry>, PhaseError> {
    let Some(arr) = params.get("nifs").and_then(JsonValue::as_array) else {
        return Ok(Vec::new());
    };
    arr.iter()
        .enumerate()
        .map(|(index, entry)| {
            let nif_rel = entry
                .get("nif_rel")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| PhaseError::BadParams(format!("nifs[{index}].nif_rel missing")))?
                .to_string();
            let resolved_raw = entry
                .get("resolved_path")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| {
                    PhaseError::BadParams(format!("nifs[{index}].resolved_path missing"))
                })?;
            let parts = entry.get("parts").and_then(JsonValue::as_array).into_iter().flatten().filter_map(JsonValue::as_str);
            Ok(NifEntry {
                resolved_path: resolve_path(source_extracted, resolved_raw),
                parts: parts.map(|part| resolve_path(source_extracted, part)).collect(),
                magazine: entry.get("magazine").and_then(JsonValue::as_str).map(str::to_string),
                door: entry.get("door").and_then(JsonValue::as_bool).unwrap_or(false),
                material_swaps: entry.get("material_swaps").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
                nif_rel,
            })
        })
        .collect()
}

/// Writes the converted NIF at `meshes/<nif_rel>` and every `.mesh` file through the sink; returns the `.mesh` count.
/// A `.mesh` path is its content hash, so shared meshes are equal bytes: the first entry in plan order owns the receipt
/// (`mesh_owners`: path key -> plan index), whichever worker writes first.
fn write_converted_nif(
    sink: &Sink,
    by: regen_core::JobRef,
    rank: usize,
    mesh_owners: &Mutex<HashMap<String, usize>>,
    nif_rel: &str,
    converted: &ConvertedNif,
) -> Result<u32, ConversionError> {
    let at = |rel: &str| DataPath::new(&rel.replace('\\', "/")).map_err(ConversionError::external);
    sink.put(&at(&format!("meshes/{nif_rel}"))?, &converted.nif_bytes, by).map_err(ConversionError::external)?;
    for (rel, bytes) in &converted.files {
        sink.put(&at(rel)?, bytes, by).map_err(ConversionError::external)?;
    }
    for (mesh_rel, bytes) in &converted.mesh_files {
        let at = at(mesh_rel)?;
        let mut owners = mesh_owners.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let written = match owners.get(&at.key()) {
            Some(&owner) if owner <= rank => continue,
            Some(_) => match sink.receipt(&at) {
                Some(previous) => sink.rewrite(&at, &previous, bytes, by).map(|_| ()),
                None => return Err(ConversionError::InvalidData(format!("{mesh_rel}: the earlier mesh has no receipt"))),
            },
            None => match sink.put(&at, bytes, by) {
                Err(SinkError::Duplicate { .. }) => continue,
                result => result.map(|_| ()),
            },
        };
        written.map_err(ConversionError::external)?;
        owners.insert(at.key(), rank);
    }
    Ok(converted.mesh_files.len() as u32)
}

/// `actors/<folder>/...` -> lowercase `<folder>` (`dlc0N/<folder>` for a DLC actor); `armor/` and `clothes/` -> `character`;
/// a `1stperson*` power armor NIF -> `powerarmor/_1stperson` (the human-sized first-person PA skeleton).
/// shortcut: every armor/clothes NIF takes the human rig, right while only human outfits are admitted
/// (fo4:starfield `npc::HUMAN_RACES`); map by ARMA race when non-human armor is admitted.
/// FO4 actor folders whose NIFs skin onto the Starfield human rig through their own FO4 skeleton.
const HUMAN_RIG_FOLDERS: &[&str] = &["character", "powerarmor", "supermutant"];

fn actor_folder(nif_rel: &str) -> Option<String> {
    let lower = nif_rel.replace('\\', "/").to_ascii_lowercase();
    let mut parts = lower.trim_start_matches('/').split('/');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some("actors"), Some("powerarmor"), Some(_), _) if lower.rsplit('/').next().is_some_and(|f| f.starts_with("1stperson")) => Some("powerarmor/_1stperson".to_string()),
        (Some("actors"), Some("turret"), Some(_), _) => Some(crate::starfield_anims::turret_folder(lower.rsplit('/').next().unwrap_or_default()).to_string()),
        (Some("actors"), Some(dlc), Some(folder), Some(_)) if dlc.len() == 5 && dlc.starts_with("dlc0") && !HUMAN_RIG_FOLDERS.contains(&folder) => Some(format!("{dlc}/{folder}")),
        (Some("actors"), Some(dlc), Some(folder), Some(_)) if dlc.len() == 5 && dlc.starts_with("dlc0") => Some(folder.to_string()),
        (Some("actors"), Some(folder), Some(_), _) => Some(folder.to_string()),
        (Some("armor" | "clothes"), Some(_), _, _) => Some("character".to_string()),
        _ => None,
    }
}

/// Writes every failure to `debug/starfield_meshes_failures.tsv` and logs one line per error kind: one event per
/// failed NIF would overflow the bounded event channel.
fn log_failures(ctx: &PhaseCtx<'_>, failures: &[(String, String)]) {
    if failures.is_empty() {
        return;
    }
    let path = ctx.mod_path.join("debug/starfield_meshes_failures.tsv");
    let rows: String = failures.iter().map(|(nif, error)| format!("{nif}\t{error}\n")).collect();
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, rows));
    let mut kinds: HashMap<String, (usize, &str)> = HashMap::new();
    for (nif, error) in failures {
        let reason = error.split_once(": ").filter(|(head, _)| head.eq_ignore_ascii_case(nif)).map_or(error.as_str(), |(_, rest)| rest);
        let kind: String = reason.chars().map(|c| if c.is_ascii_digit() { 'N' } else { c }).take(160).collect();
        kinds.entry(kind).or_insert((0, nif)).0 += 1;
    }
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort_by(|a, b| b.1.0.cmp(&a.1.0));
    for (kind, (count, example)) in kinds {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "starfield_meshes",
            level: LogLevel::Error,
            message: format!("starfield_meshes: {count} NIF(s) failed: {kind} (e.g. {example})"),
        });
    }
    let target = match written {
        Ok(()) => path.display().to_string(),
        Err(error) => format!("not written: {error}"),
    };
    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
        phase: "starfield_meshes",
        level: LogLevel::Warn,
        message: format!("starfield_meshes: {} failure(s) listed in {target}", failures.len()),
    });
}

/// The class of a NIF with nothing to write (see [`starfield_write::no_geometry_class`]): particles, camera paths, bare markers.
/// Not conversion failures; each gets an empty NIF.
fn no_geometry_skip(error: &str) -> Option<&str> {
    let (_, rest) = error.split_once(starfield_write::NO_RENDER_GEOMETRY)?;
    rest.trim().strip_prefix('(')?.strip_suffix(')')
}

/// Records naming such a NIF find an empty Starfield NIF there, not a missing file.
fn write_empty_nif(sink: &Sink, job: &StarfieldMeshJob<'_>) -> Result<(), ConversionError> {
    let rel = job.entry.nif_rel.replace('\\', "/");
    let stem = rel.rsplit('/').next().unwrap_or(&rel).rsplit_once('.').map_or(rel.as_str(), |(stem, _)| stem);
    let bytes = starfield_write::empty_starfield_nif(stem).map_err(ConversionError::InvalidData)?;
    let by = regen_core::JobRef { kind: JobKind::Nif, key: job.key() };
    let at = DataPath::new(&format!("meshes/{rel}")).map_err(ConversionError::external)?;
    sink.put(&at, &bytes, by).map(|_| ()).map_err(ConversionError::external)
}

/// `debug/starfield_meshes_skipped.tsv` (written as empty NIFs) plus one count line per class.
fn log_skipped(ctx: &PhaseCtx<'_>, skipped: &[(String, String)]) {
    if skipped.is_empty() {
        return;
    }
    let path = ctx.mod_path.join("debug/starfield_meshes_skipped.tsv");
    let rows: String = skipped.iter().map(|(nif, class)| format!("{nif}\t{class}\n")).collect();
    let _ = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, rows));
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for (_, class) in skipped {
        *counts.entry(class).or_default() += 1;
    }
    let counts: Vec<String> = counts.iter().map(|(class, n)| format!("{class}={n}")).collect();
    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
        phase: "starfield_meshes",
        level: LogLevel::Info,
        message: format!("starfield_meshes: {} NIF(s) without render geometry written as empty NIFs ({}), listed in {}", skipped.len(), counts.join(" "), path.display()),
    });
}

fn load_skin_rigs(ctx: &PhaseCtx<'_>, entries: &[NifEntry]) -> HashMap<String, (PathBuf, SfHumanRig)> {
    let mut rigs = HashMap::new();
    for folder in entries.iter().filter_map(|entry| actor_folder(&entry.nif_rel)) {
        if rigs.contains_key(&folder) {
            continue;
        }
        // Both FO4 skeletons carry the human bone names, so these skin onto the human rig.
        let loaded = if HUMAN_RIG_FOLDERS.contains(&folder.as_str()) || folder.starts_with("powerarmor") {
            let Some(rig) = ctx.vanilla_target_file("meshes/actors/human/characterassets/skeleton.rig") else { continue };
            let skeleton = ctx.source_extracted_dir.join(format!("meshes/actors/{folder}/characterassets/skeleton.nif"));
            if !source_vfs::is_file(&skeleton) {
                continue;
            }
            SfHumanRig::load(&rig, &skeleton).map(|loaded| (rig, loaded))
        } else {
            let rig = ctx.mod_path.join(format!("data/meshes/actors/{folder}/characterassets/skeleton.rig"));
            if !source_vfs::is_file(&rig) {
                continue;
            }
            SfHumanRig::load_creature(&rig).map(|loaded| (rig, loaded))
        };
        match loaded {
            Ok(loaded) => {
                rigs.insert(folder, loaded);
            }
            Err(error) => {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                    phase: "starfield_meshes",
                    level: LogLevel::Warn,
                    message: format!("starfield_meshes: actors/{folder} skin rig unusable, its skinned meshes stay static: {error}"),
                });
            }
        }
    }
    rigs
}

struct StarfieldMeshJob<'s> {
    mesh_owners: &'s Mutex<HashMap<String, usize>>,
    skin_rig: Option<&'s (PathBuf, SfHumanRig)>,
    entry: NifEntry,
    input_bytes: u64,
    plan_index: usize,
}

impl AssetJob for StarfieldMeshJob<'_> {
    const KIND: JobKind = JobKind::Nif;
    /// (`.mesh` files, collision fell back to boxes).
    type Out = Result<(u32, bool), ConversionError>;

    fn key(&self) -> JobKey {
        let params = format!("starfield_meshes|{}|{}|{}|{:?}", self.entry.nif_rel, self.entry.magazine.as_deref().unwrap_or_default(), self.entry.door, self.entry.material_swaps);
        let mut inputs = vec![regen_core::jobs::input_fingerprint(&self.entry.resolved_path)];
        inputs.extend(self.entry.parts.iter().map(|part| regen_core::jobs::input_fingerprint(part)));
        inputs.extend(self.skin_rig.map(|(rig, _)| regen_core::jobs::input_fingerprint(rig)));
        JobKey::new(Self::KIND, params.as_bytes(), &inputs)
    }

    fn estimate(&self) -> u64 {
        Self::KIND.estimate(self.input_bytes)
    }

    fn run(&self, cx: &JobCx<'_>) -> Result<Self::Out, ItemFailure> {
        let entry = &self.entry;
        Ok(source_vfs::read(&entry.resolved_path)
            .map_err(|e| ConversionError::context(format!("{}: {e}", entry.resolved_path.display()), e))
            .and_then(|bytes| {
                let parts = entry
                    .parts
                    .iter()
                    .map(|part| source_vfs::read(part).map(|b| (part.display().to_string(), b)).map_err(|e| ConversionError::context(format!("{}: {e}", part.display()), e)))
                    .collect::<Result<Vec<_>, _>>()?;
                if entry.door {
                    return convert_door_nif(&bytes, &entry.nif_rel);
                }
                convert_with_parts(&bytes, &parts, &entry.nif_rel, self.skin_rig.map(|(_, rig)| rig), entry.magazine.as_deref(), &entry.material_swaps)
            })
            .and_then(|converted| {
                let mesh_count = write_converted_nif(cx.sink(), cx.by(), self.plan_index, self.mesh_owners, &entry.nif_rel, &converted)?;
                Ok((mesh_count, converted.collision_fallback))
            }))
    }
}

pub struct StarfieldMeshesPhase;

impl Phase for StarfieldMeshesPhase {
    fn name(&self) -> &'static str {
        "starfield_meshes"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let entries = parse_nif_entries(ctx.params, ctx.source_extracted_dir)?;
        let total = entries.len();
        // Two entries for one output: the later one was written last, so it is the one kept.
        let mut last_by_output: HashMap<String, usize> = HashMap::new();
        for (index, entry) in entries.iter().enumerate() {
            last_by_output.insert(entry.nif_rel.replace('\\', "/").to_ascii_lowercase(), index);
        }
        let duplicate_entries = total - last_by_output.len();

        let mut nifs_converted = 0u32;
        let mut mesh_files_written = 0u32;
        let mut collision_fallbacks = 0u32;
        let mut nifs_failed = 0u32;
        let mut failures: Vec<(String, String)> = Vec::new();
        let mut skipped: Vec<(String, String)> = Vec::new();

        let reporter =
            ProgressReporter::new("starfield_meshes", total as u32, ctx.run.event_tx.clone());

        let jobs_core = outputs::job_core(ctx);
        let workers = ctx.run.config.conversion_workers;
        let mesh_owners = Mutex::default();
        let skin_rigs = load_skin_rigs(ctx, &entries);
        let jobs: Vec<StarfieldMeshJob<'_>> = crate::worker_pool::install(workers, || {
            entries
                .into_par_iter()
                .enumerate()
                .filter(|(index, entry)| last_by_output[&entry.nif_rel.replace('\\', "/").to_ascii_lowercase()] == *index)
                .map(|(plan_index, entry)| {
                    let input_bytes = source_vfs::len(&entry.resolved_path).unwrap_or(0);
                    let skin_rig = actor_folder(&entry.nif_rel).and_then(|folder| skin_rigs.get(&folder));
                    StarfieldMeshJob { mesh_owners: &mesh_owners, skin_rig, entry, input_bytes, plan_index }
                })
                .collect()
        })
        .map_err(|err| PhaseError::Internal(format!("rayon pool error: {err}")))?;
        let processed = AtomicUsize::new(duplicate_entries);
        let runner = Jobs { workers, budget: &jobs_core.budget, sink: &jobs_core.sink, gpu: None, cancel: ctx.cancel };
        let results = runner.run_with(&jobs, || {
            reporter.inc(1);
            let processed = processed.fetch_add(1, Ordering::Relaxed) + 1;
            if processed % LOG_PROGRESS_STEP == 0 {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                    phase: "starfield_meshes",
                    level: LogLevel::Info,
                    message: format!("starfield_meshes: progress {processed}/{total}"),
                });
            }
        });
        for (job, result) in jobs.iter().zip(results) {
            match result.map(|result| result.map_err(|error| error.to_string())) {
                Ok(Ok((mesh_count, fallback))) => {
                    nifs_converted += 1;
                    mesh_files_written += mesh_count;
                    if fallback {
                        collision_fallbacks += 1;
                    }
                }
                Ok(Err(error)) | Err(ItemFailure::Failed(error)) => match no_geometry_skip(&error) {
                    Some(class) => match write_empty_nif(&jobs_core.sink, job) {
                        Ok(()) => skipped.push((job.entry.nif_rel.clone(), class.to_string())),
                        Err(error) => {
                            nifs_failed += 1;
                            failures.push((job.entry.nif_rel.clone(), error.to_string()));
                        }
                    },
                    None => {
                        nifs_failed += 1;
                        failures.push((job.entry.nif_rel.clone(), error));
                    }
                },
                Err(ItemFailure::Cancelled) => return Err(PhaseError::Cancelled),
            }
        }
        if let Err(error) = regen_core::sink::store_receipts(ctx.mod_path, &jobs_core.sink.receipts()) {
            nifs_failed += 1;
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "starfield_meshes",
                level: LogLevel::Error,
                message: format!("starfield_meshes: receipt store: {error}"),
            });
        }
        reporter.finish();
        log_failures(ctx, &failures);
        log_skipped(ctx, &skipped);

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "starfield_meshes",
            level: LogLevel::Info,
            message: format!(
                "starfield_meshes: nifs_converted={nifs_converted} mesh_files_written={mesh_files_written} collision_fallbacks={collision_fallbacks} nifs_failed={nifs_failed} duplicate_entries={duplicate_entries}"
            ),
        });

        Ok(PhaseReport {
            assets_written: nifs_converted + mesh_files_written,
            warnings: nifs_failed,
            items_failed: nifs_failed,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexmap::IndexMap;
    use regex::Regex;

    /// A minimal FO4 NIF with one `BSTriShape` whose `BSLightingShaderProperty` `Name` is `bgsm_path`.
    fn build_fo4_fixture_with_material(bgsm_path: &str) -> Vec<u8> {
        let mut nif = NifFile::new("fo4");

        let vertex = |x: f32, y: f32| -> NifValue {
            let mut fields = IndexMap::new();
            fields.insert("Vertex".to_string(), NifValue::Vec3([x, y, 0.0]));
            fields.insert("Bitangent X".to_string(), NifValue::Float(0.0));
            fields.insert("UV".to_string(), {
                let mut uv = IndexMap::new();
                uv.insert("u".to_string(), NifValue::Float(0.0));
                uv.insert("v".to_string(), NifValue::Float(0.0));
                NifValue::Struct(uv)
            });
            fields.insert("Normal".to_string(), NifValue::Vec3([0.0, 0.0, 1.0]));
            fields.insert("Bitangent Y".to_string(), NifValue::Float(1.0));
            fields.insert("Tangent".to_string(), NifValue::Vec3([1.0, 0.0, 0.0]));
            fields.insert("Bitangent Z".to_string(), NifValue::Float(0.0));
            NifValue::Struct(fields)
        };

        let vertex_data =
            NifValue::Array(vec![vertex(0.0, 0.0), vertex(1.0, 0.0), vertex(0.0, 1.0)]);
        let triangle = |a: i64, b: i64, c: i64| -> NifValue {
            let mut t = IndexMap::new();
            t.insert("v1".to_string(), NifValue::Int(a));
            t.insert("v2".to_string(), NifValue::Int(b));
            t.insert("v3".to_string(), NifValue::Int(c));
            NifValue::Struct(t)
        };

        let mut shader_fields = IndexMap::new();
        shader_fields.insert("Name".to_string(), NifValue::String(bgsm_path.to_string()));
        let shader_id = nif.add_block("BSLightingShaderProperty", Some(shader_fields));

        let mut fields = IndexMap::new();
        fields.insert(
            "Name".to_string(),
            NifValue::String("TestShape".to_string()),
        );
        fields.insert("Flags".to_string(), NifValue::UInt(14));
        fields.insert("Translation".to_string(), NifValue::Vec3([0.0, 0.0, 0.0]));
        fields.insert(
            "Rotation".to_string(),
            NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
        );
        fields.insert("Scale".to_string(), NifValue::Float(1.0));
        fields.insert("Collision Object".to_string(), NifValue::Ref(-1));
        fields.insert("Skin".to_string(), NifValue::Ref(-1));
        fields.insert(
            "Shader Property".to_string(),
            NifValue::Ref(shader_id as i32),
        );
        fields.insert("Alpha Property".to_string(), NifValue::Ref(-1));
        // Full-precision vertex descriptor so the vertex data round-trips exactly.
        const FULLPREC_VERTEX_DESC_FLAGS: i64 = 0x0001 | 0x0002 | 0x0008 | 0x0010 | 0x0400;
        fields.insert(
            "Vertex Desc".to_string(),
            NifValue::Int(FULLPREC_VERTEX_DESC_FLAGS << 44),
        );
        fields.insert("Num Triangles".to_string(), NifValue::UInt(1));
        fields.insert("Num Vertices".to_string(), NifValue::UInt(3));
        fields.insert("Data Size".to_string(), NifValue::UInt(1));
        fields.insert("Vertex Data".to_string(), vertex_data);
        fields.insert(
            "Triangles".to_string(),
            NifValue::Array(vec![triangle(0, 1, 2)]),
        );

        let shape_id = nif.add_block("BSTriShape", Some(fields));
        nif.blocks[0].set_field("Name", NifValue::String("TestRoot".to_string()));
        nif.blocks[0].set_field(
            "Children",
            NifValue::Array(vec![NifValue::Ref(shape_id as i32)]),
        );
        nif.blocks[0].set_field("Num Children", NifValue::UInt(1));

        nif.rebuild_header();
        nif.header.footer_roots = vec![0];
        nif.to_bytes().expect("fixture NIF serializes")
    }

    #[test]
    fn actor_folder_picks_the_folder_under_actors() {
        assert_eq!(actor_folder("Actors\\Radroach\\CharacterAssets\\Radroach.nif").as_deref(), Some("radroach"));
        assert_eq!(actor_folder("actors/character/characterassets/malebody.nif").as_deref(), Some("character"));
        assert_eq!(actor_folder("actors/loose.nif"), None);
        assert_eq!(actor_folder("Actors\\DLC04\\Gatorclaw\\GatorClaw.nif").as_deref(), Some("dlc04/gatorclaw"), "the DLC creature output folder");
        assert_eq!(actor_folder("actors/dlc03/gulper/characterassets/gulper.nif").as_deref(), Some("dlc03/gulper"));
        assert_eq!(actor_folder("Actors/DLC01/PowerArmor/CharacterAssets/Mods/PA_Robot_Body.nif").as_deref(), Some("powerarmor"), "DLC PA keeps the PA skeleton");
        assert_eq!(actor_folder("clothes/vault111suit/vault111suit.nif").as_deref(), Some("character"));
        assert_eq!(actor_folder("Armor\\Raider02\\Raider02BaseArmor.nif").as_deref(), Some("character"));
        assert_eq!(actor_folder("architecture/wall.nif"), None);
        assert_eq!(actor_folder("Actors\\PowerArmor\\CharacterAssets\\1stPersonPowerArmor.nif").as_deref(), Some("powerarmor/_1stperson"));
        assert_eq!(actor_folder("Actors\\PowerArmor\\CharacterAssets\\Mods\\PA_T45_Body.nif").as_deref(), Some("powerarmor"));
        assert_eq!(actor_folder("Actors\\Turret\\CharacterAssets\\TurretStanding.nif").as_deref(), Some("turret/standing"));
        assert_eq!(actor_folder("Actors\\Turret\\CharacterAssets\\TurretStandingMounted.nif").as_deref(), Some("turret/standing"), "the mounted tripod");
        assert_eq!(actor_folder("Actors\\Turret\\CharacterAssets\\TurretMounted.nif").as_deref(), Some("turret/mounted"));
        assert_eq!(actor_folder("Actors\\Turret\\CharacterAssets\\BubbleTurretMod_Laser6Shot.nif").as_deref(), Some("turret/mounted"));
        assert_eq!(actor_folder("Actors\\Turret\\CharacterAssets\\TurretWorkshop.nif").as_deref(), Some("turret/workshop"));
    }

    #[test]
    #[ignore = "needs extracted/{fo4,starfield} (set B21_EXTRACTED to override)"]
    fn fo4_power_armor_first_person_arms_skin_onto_the_human_rig() {
        let extracted = PathBuf::from(std::env::var("B21_EXTRACTED").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted").into()));
        let rel = "Actors/PowerArmor/CharacterAssets/1stPersonPowerArmor.nif";
        let folder = actor_folder(rel).unwrap();
        let rig = SfHumanRig::load(
            &extracted.join("starfield/meshes/actors/human/characterassets/skeleton.rig"),
            &extracted.join(format!("fo4/meshes/actors/{folder}/characterassets/skeleton.nif")),
        )
        .unwrap();
        let bytes = source_vfs::read(extracted.join("fo4/meshes").join(rel)).unwrap();
        let converted = convert_one_nif(&bytes, rel, Some(&rig)).unwrap();
        let nif = NifFile::from_bytes(&converted.nif_bytes, None).unwrap();
        let skinned = nif.blocks.iter().filter(|b| b.type_name == "BSGeometry" && matches!(b.get_field("Skin"), Some(NifValue::Ref(id)) if *id >= 0)).count();
        assert_eq!(skinned, 4, "hands, suit sleeves, frame arm, frame hand");
    }

    #[test]
    fn convert_one_nif_produces_valid_output_or_fails_named_by_path() {
        let bytes = build_fo4_fixture_with_material("Materials\\Test\\Testmat.bgsm");
        let converted = convert_one_nif(&bytes, "Test/TestShape.nif", None).expect("conversion succeeds");

        let nif_out = NifFile::from_bytes(&converted.nif_bytes, None).expect("output NIF parses");
        assert!(
            (170..=179).contains(&nif_out.header.bs_version),
            "bs_version {} out of range",
            nif_out.header.bs_version
        );

        let geometry_count = nif_out
            .blocks
            .iter()
            .filter(|b| b.type_name == "BSGeometry")
            .count();
        assert_eq!(
            geometry_count, 1,
            "exactly one BSGeometry for one input shape"
        );
        assert_eq!(
            converted.mesh_files.len(),
            1,
            "one .mesh file per unique geometry"
        );

        let re = Regex::new(r"^geometries/[0-9a-f]{20}/[0-9a-f]{20}\.mesh$").unwrap();
        let (mesh_rel, _bytes) = &converted.mesh_files[0];
        assert!(
            re.is_match(mesh_rel),
            "unexpected mesh file path: {mesh_rel}"
        );

        let error =
            convert_one_nif(b"not a nif", "broken.nif", None).expect_err("garbage input must fail");
        assert!(
            error.to_string().contains("broken.nif"),
            "error must name the path: {error}"
        );
    }

    #[test]
    fn baked_swaps_replace_matching_materials_and_keep_the_root() {
        let swaps = [(swap_key("Actors\\PowerArmor\\T51ArmG01.BGSM"), swap_key("Actors\\DLC04\\PowerArmor\\T51ArmNuka.BGSM"))];
        assert_eq!(swapped("Materials\\Actors\\PowerArmor\\T51ArmG01.BGSM", &swaps), "materials\\actors\\dlc04\\powerarmor\\t51armnuka.mat");
        assert_eq!(swapped("actors/powerarmor/t51armg01.bgsm", &swaps), "actors\\dlc04\\powerarmor\\t51armnuka.mat");
        assert_eq!(swapped("Actors\\PowerArmor\\T51Helmet01.BGSM", &swaps), "actors\\powerarmor\\t51helmet01.mat", "no swap for it");
    }

    #[test]
    fn phase_run_converts_one_writes_outputs_and_counts_failures_by_path() {
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let mod_path = tmp.path().join("mod");
        std::fs::create_dir_all(&source).unwrap();

        let good_bytes = build_fo4_fixture_with_material("Materials\\Test\\Testmat.bgsm");
        std::fs::write(source.join("good.nif"), &good_bytes).unwrap();
        std::fs::write(source.join("bad.nif"), b"not a nif").unwrap();
        std::fs::write(source.join("marker.nif"), NifFile::new("fo4").to_bytes().unwrap()).unwrap();

        let owned = create_run(RunParams {
            source: Game::Fo4,
            target: Game::Starfield,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Fallout4_SF.esm".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let params = serde_json::json!({
            "nifs": [
                { "nif_rel": "Good.nif", "resolved_path": "good.nif" },
                { "nif_rel": "Bad.nif", "resolved_path": "bad.nif" },
                { "nif_rel": "Missing.nif", "resolved_path": "missing.nif" },
                { "nif_rel": "Marker.nif", "resolved_path": "marker.nif" }
            ],
            "source_extracted": source.to_string_lossy(),
        });

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = AtomicBool::new(false);
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_path,
                source_extracted_dir: &source,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            StarfieldMeshesPhase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.warnings, 2, "nifs_failed: a geometry-less marker is skipped, not failed");
        assert_eq!(report.items_failed, 2, "nifs_failed");
        assert_eq!(source_vfs::read_to_string(mod_path.join("debug/starfield_meshes_skipped.tsv")).unwrap(), "Marker.nif\tmarker/empty\n");
        let placeholder = NifFile::from_bytes(&source_vfs::read(mod_path.join("data/meshes/Marker.nif")).unwrap(), None).unwrap();
        assert_eq!(placeholder.header.bs_version, 175, "the marker's records find an empty Starfield NIF");
        assert_eq!(placeholder.blocks.iter().map(|b| b.type_name.as_str()).collect::<Vec<_>>(), ["NiNode", "BSXFlags"]);
        assert!(mod_path.join("data/meshes/Good.nif").is_file());

        let events = owned.with(|run| -> Result<Vec<PhaseEvent>, RunError> {
            Ok(run.event_rx.try_iter().collect())
        })
        .unwrap();
        assert!(
            events.iter().any(|event| matches!(
                event,
                PhaseEvent::Log { level: LogLevel::Error, message, .. }
                    if message.contains("Bad.nif")
            )),
            "unparseable NIF must be reported by path in a Log event, not silently dropped"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                PhaseEvent::Log { level: LogLevel::Error, message, .. }
                    if message.contains("Missing.nif")
            )),
            "missing NIF must be reported by path in a Log event, not silently dropped"
        );

        drop(owned);
    }

    /// Every default part attaches to the FO4 base; the base and each part reparse with the vanilla weapon layout (connect points,
    /// Starfield node names) and every `.mesh` decodes. `B21_WEAPON_NIF_OUT` also writes the NIFs.
    #[test]
    #[ignore = "set FO4_ESM; FO4_EXTRACTED / STARFIELD_EXTRACTED default to the repo's extracted trees"]
    fn fo4_weapon_default_builds_convert_to_starfield_weapon_layout() {
        use conv_rules_starfield::fo4_starfield::weapon;
        let env = |var: &str, default: &str| PathBuf::from(std::env::var(var).unwrap_or_else(|_| default.to_string()));
        let fo4 = conv_core::plugin::Plugin::open(&env("FO4_ESM", "")).expect("FO4_ESM");
        let fo4_meshes = env("FO4_EXTRACTED", concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/fo4")).join("meshes");
        let sf_meshes = env("STARFIELD_EXTRACTED", concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/starfield")).join("meshes");
        let node_names = |nif: &NifFile| -> Vec<String> {
            nif.blocks.iter().filter(|b| b.type_name == "NiNode").filter_map(|b| match b.get_field("Name") {
                Some(NifValue::String(s)) => Some(s.clone()),
                _ => None,
            }).collect()
        };
        let template_nodes: Vec<String> = ["weapons/beowulf/beowulf.nif", "weapons/stingerpistol/stinger.nif", "weapons/combatknife/combatknife.nif"]
            .iter()
            .flat_map(|p| node_names(&NifFile::load(sf_meshes.join(p)).unwrap()))
            .chain(["Trigger".to_string()])
            .collect();

        let sample = ["PipeGun", "10mm", "HuntingRifle", "CombatShotgun", "Minigun", "MissileLauncher", "LaserGun", "GatlingLaser", "Knife", "Sledgehammer"];
        let builds: Vec<_> = weapon::admitted_builds(&fo4).into_iter().filter(|b| sample.contains(&b.edid.as_str())).collect();
        assert_eq!(builds.len(), sample.len());
        for build in builds {
            let read = |rel: &str| source_vfs::read(fo4_meshes.join(rel.replace('\\', "/"))).unwrap_or_else(|e| panic!("{rel}: {e}"));
            let base = read(&build.base);
            let parts: Vec<(String, Vec<u8>)> = build.parts.iter().map(|p| (p.clone(), read(p))).collect();
            let parsed: Vec<(String, NifFile)> = parts.iter().map(|(p, b)| (p.clone(), NifFile::from_bytes(b, None).unwrap())).collect();
            let (_, unattached) = nif_core_native::weapon_assembly::assemble_default_build(&NifFile::from_bytes(&base, None).unwrap(), &parsed);
            assert!(unattached.is_empty(), "{}: parts left off {unattached:?}", build.edid);

            let gun = !["Knife", "Sledgehammer"].contains(&build.edid.as_str());
            let base_out = convert_with_parts(&base, &parts, &build.model(), None, None, &[]).unwrap_or_else(|e| panic!("{}: {e}", build.edid));
            let part_outs = parts.iter().map(|(p, b)| (p.clone(), convert_with_parts(b, &[], p, None, Some(weapon::magazine_node(weapon::Class::Rifle)), &[]).unwrap_or_else(|e| panic!("{p}: {e}"))));
            for (index, (rel, converted)) in std::iter::once((build.model(), base_out)).chain(part_outs).enumerate() {
                let out = NifFile::from_bytes(&converted.nif_bytes, None).unwrap_or_else(|e| panic!("{rel}: {e}"));
                let root = &out.blocks[out.header.footer_roots[0] as usize];
                assert_eq!(root.get_field("Name"), Some(&NifValue::String("WEAPON".into())));
                let extra: Vec<&NifBlock> = match root.get_field("Extra Data List") {
                    Some(NifValue::Array(refs)) => refs.iter().filter_map(|r| match r { NifValue::Ref(i) => Some(&out.blocks[*i as usize]), _ => None }).collect(),
                    _ => Vec::new(),
                };
                let kinds: Vec<&str> = extra.iter().map(|b| b.type_name.as_str()).collect();
                assert_eq!(kinds[..2], ["NiStringExtraData", "BSXFlags"], "{rel}");
                let nodes = node_names(&out);
                if index == 0 {
                    assert_eq!(nodes.iter().any(|n| n == "ProjectileNode"), gun, "{rel} nodes {nodes:?}");
                } else {
                    assert!(kinds.contains(&"BSConnectPoint::Children"), "{rel}: a part keeps its child points {kinds:?}");
                }
                let foreign: Vec<&String> = nodes.iter().filter(|n| *n != "Body" && !template_nodes.contains(n)).collect();
                assert!(foreign.is_empty(), "{rel}: nodes not in the Starfield templates {foreign:?}");
                for cpa in extra.iter().filter(|b| b.type_name == "BSConnectPoint::Parents") {
                    let Some(NifValue::Array(points)) = cpa.get_field("Connect Points") else { panic!("{rel}: CPA rows") };
                    for p in points {
                        let NifValue::Struct(f) = p else { panic!("{rel}: CPA row") };
                        let Some(NifValue::String(parent)) = f.get("Parent") else { panic!("{rel}: CPA parent") };
                        assert!(nodes.contains(parent), "{rel}: connect point parent {parent} is a node");
                    }
                    let offsets = points.iter().filter_map(|p| match p {
                        NifValue::Struct(f) => f.get("Translation").and_then(nif_core_native::operations::access::vec3),
                        _ => None,
                    });
                    assert!(offsets.clone().all(|t| t.iter().all(|c| c.abs() < 2.0)), "{rel}: connect points in metres");
                    if index == 0 && points.len() > 1 {
                        assert!(offsets.clone().any(|t| t != [0.0; 3]), "{rel}: the FO4 point offsets carry over");
                    }
                }
                assert!(!converted.mesh_files.is_empty() || kinds.contains(&"BSConnectPoint::Parents"), "{rel}: geometry or connect points");
                for (mesh_rel, bytes) in &converted.mesh_files {
                    let mesh = nif_core_native::sf_mesh::parse_sf_render_mesh(bytes).unwrap_or_else(|e| panic!("{mesh_rel}: {e}"));
                    assert!(!mesh.triangles.is_empty() && !mesh.positions.is_empty(), "{mesh_rel}");
                }
                eprintln!("{}: {rel} -> nodes {nodes:?}, extra {kinds:?}, {} meshes, collision fallback {}", build.edid, converted.mesh_files.len(), converted.collision_fallback);
                if let Ok(dir) = std::env::var("B21_WEAPON_NIF_OUT") {
                    let data = PathBuf::from(dir);
                    let files = std::iter::once((format!("meshes/{}", rel.replace('\\', "/")), &converted.nif_bytes)).chain(converted.mesh_files.iter().map(|(rel, b)| (rel.clone(), b)));
                    for (rel, bytes) in files {
                        let path = data.join(rel);
                        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                        std::fs::write(path, bytes).unwrap();
                    }
                }
            }
        }
    }
}
