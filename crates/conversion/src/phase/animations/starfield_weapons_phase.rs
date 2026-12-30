//! Converts each Starfield WEAP's own clips into FO4 1P/3P clip folders, clones the donor weapon's behavior graphs to play them, and registers
//! keyword-gated RACE subgraph blocks (`register_legacy_weapon_profiles_shared_race`). The blocks keep only the donor's generic folders; every other
//! clip the graphs play is converted from the weapon's Starfield clips, else its stance idle (receipt `idle_routed`). The phase also converts the rover's driver clips.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use rayon::prelude::*;
use serde_json::json;

use super::legacy_weapons::{VanillaTracks, key_player_camera, player_donor_paths, vanilla_track};
use super::starfield_weapons::{
    Rigs, SfAnimSet, WeaponPart, actor_root, anim_set, clip_hashes, contract_issues, convert_stem, first_frame, load_rigs, name_clip, overflow_parts,
    pack, part_hashes, route, weapon_parts,
};
use super::AnimationEvent;
use super::weapon_actor_graph::{ActorGraphClones, DonorGraphXml};
use crate::fixups::face::build_additive_race_record::SubgraphBlock;
use crate::fixups::FixupConfig;
use crate::fixups::face::legacy_weapon_profiles::{
    LegacyWeaponProfile, LegacyWeaponProfileRegistration, discover_legacy_weapon_donor_profiles,
    register_legacy_weapon_profiles_shared_race, weapon_perspective,
};
use crate::game::Game;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;

pub const SHARED_RACE: &str = "B21_SF_WeaponHumanRaceAdditive";
/// B21_ToTheStars sidecar of the receiver parts no FO4 bone drives.
pub const WEAPON_PARTS_FILE: &str = "WeaponParts.json";

pub struct ConvertStarfieldWeaponAnimationsPhase;

/// Seconds and calls of each named sub-step, summed over the workers that ran it.
#[derive(Default)]
pub(crate) struct StepSeconds(Mutex<BTreeMap<&'static str, (f64, u64)>>);

impl StepSeconds {
    fn add(&self, name: &'static str, started: Instant) {
        let mut steps = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let step = steps.entry(name).or_default();
        step.0 += started.elapsed().as_secs_f64();
        step.1 += 1;
    }
}

fn internal(error: impl std::fmt::Display) -> PhaseError {
    PhaseError::Internal(error.to_string())
}

/// FO4 `Fallout4.esm` WEAP whose subgraph blocks a Starfield set reuses as graph topology.
pub(crate) fn donor_weapon(set: &SfAnimSet) -> u32 {
    if set.melee {
        0x033FE0 // Machete
    } else if set.folder_1p.ends_with("grippistol") {
        0x004822 // 10mm
    } else if set.folder_1p.ends_with("gripheavy") {
        0x01F669 // Minigun
    } else {
        0x0DF42E // CombatRifle
    }
}

/// A donor SAPT folder that holds FO4 weapon-type clips (dropped from our blocks).
pub(crate) fn weapon_type_folder(path: &str) -> bool {
    let lower = path.replace('/', "\\").to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("actors\\character\\_1stperson\\animations\\") {
        return !matches!(rest.split('\\').next(), Some("paired" | "common"));
    }
    let Some(rest) = lower.strip_prefix("actors\\character\\animations\\") else { return false };
    let folder = rest.split('\\').next().unwrap_or("");
    rest.contains('\\')
        && matches!(folder, "weapon" | "1hm" | "1hmshort" | "2hm" | "2hmwide" | "h2h" | "boxingglove" | "deathclawgauntlet" | "powerfist" | "ripper")
}

pub(crate) fn set_id(set: &SfAnimSet) -> String {
    let name = set.weapon.clone().unwrap_or_else(|| set.folder_1p.rsplit('/').next().unwrap_or("Set").to_string());
    let mut chars = name.chars();
    let pascal = chars.next().map(|c| c.to_ascii_uppercase().to_string() + chars.as_str()).unwrap_or_default();
    format!("B21_SF_{}", pascal.replace(|c: char| !c.is_ascii_alphanumeric(), "_"))
}

pub(crate) fn graph_clip_names(graph: &str, meshes: &Path, seen: &mut BTreeSet<String>, names: &mut BTreeSet<String>) -> Result<(), ConversionError> {
    let graph = graph.replace('\\', "/");
    if !seen.insert(graph.to_ascii_lowercase()) {
        return Ok(());
    }
    let bytes = source_vfs::read(meshes.join(&graph)).map_err(|error| ConversionError::InvalidData(format!("{graph}: {error}")))?;
    let xml = havok_native::api::havok_hkx_to_xml(&bytes).map_err(ConversionError::external)?;
    let doc = roxmltree::Document::parse(&xml).map_err(ConversionError::external)?;
    for node in doc.descendants() {
        match (node.attribute("name"), node.text()) {
            (Some("animationName"), Some(name)) if !name.trim().is_empty() => {
                names.insert(name.replace('/', "\\"));
            }
            (Some("behaviorName"), Some(name)) if !name.trim().is_empty() => {
                let child = super::weapon_actor_graph::resolve_reference(&graph, name)?;
                graph_clip_names(&child, meshes, seen, names)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn character_context(given: &str) -> bool {
    let lower = given.replace('\\', "/").to_ascii_lowercase();
    ["furniture/", "paired/", "dialogue", "quest/", "dynamicanims/", "magic/", "pipboy", "/mt/"].iter().any(|c| lower.contains(c))
        || lower.rsplit('/').next().is_some_and(|f| f.starts_with("paired"))
}

fn weapon_motion(stem: &str) -> bool {
    let s = stem.to_ascii_lowercase();
    ["wpn", "sneakwpn", "rifle", "pistol"].iter().any(|p| s.starts_with(p))
        || [
            "reload", "fire", "sighted", "equip", "jiggle", "pitch", "lookup", "lookdown", "turn", "recoil", "stagger", "sneakoffset", "grenade",
            "minethrow", "attack", "block", "bash", "ready", "relaxed", "stand_to", "_to_stand", "_to_idle", "dodge", "step", "cover", "kneel",
        ]
        .iter()
        .any(|w| s.contains(w))
}

struct PlannedClip {
    fo4_name: String,
    stem: String,
    runtime: String,
    /// The Starfield stance idle an additive FO4 clip is a delta on.
    base_stem: Option<String>,
}

#[derive(Debug, Default, PartialEq)]
struct StagedSet {
    folder: String,
    clips: Vec<String>,
    events: BTreeSet<String>,
    routes: BTreeMap<String, String>,
    idle_routed: Vec<String>,
    /// FO4 clip -> the annotation-contract rules it breaks (`starfield_weapons::contract_issues`).
    contract: BTreeMap<String, Vec<&'static str>>,
}

/// Memo of [`convertible_clips`]: the list depends on FO4's files alone.
type ConvertibleClips = Mutex<HashMap<(bool, Vec<String>, Vec<String>, Vec<String>), Arc<OnceLock<Result<Vec<String>, ConversionError>>>>>;

struct Staging<'a> {
    sf_meshes: &'a Path,
    fo4_meshes: &'a Path,
    out_meshes: &'a Path,
    convertible: ConvertibleClips,
    graph_xml: DonorGraphXml,
    steps: StepSeconds,
    /// Receiver model (`meshes`-relative) by animation subfolder, from the weapons' records.
    receivers: BTreeMap<String, String>,
}

impl<'a> Staging<'a> {
    fn new(sf_meshes: &'a Path, fo4_meshes: &'a Path, out_meshes: &'a Path) -> Self {
        Self { sf_meshes, fo4_meshes, out_meshes, convertible: Mutex::default(), graph_xml: Mutex::default(), steps: StepSeconds::default(), receivers: BTreeMap::new() }
    }
}

/// FO4 clip stems (graph-name order) a set must convert: those `graphs` play that the donor's kept folders don't hold.
fn convertible_clips(
    first_person: bool,
    fo4_meshes: &Path,
    graphs: &[String],
    kept_folders: &[String],
    dropped_folders: &[String],
) -> Result<Vec<String>, ConversionError> {
    let mut names = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for graph in graphs {
        graph_clip_names(graph, fo4_meshes, &mut seen, &mut names)?;
    }
    let mut done = BTreeSet::new();
    let mut clips = Vec::new();
    for name in names {
        let given = name.replace('\\', "/");
        let fo4_name = Path::new(&given).file_stem().and_then(|s| s.to_str()).unwrap_or(&given).to_string();
        if !done.insert(fo4_name.to_ascii_lowercase()) {
            continue;
        }
        // FO4's camera-layer clips key only camera bones and stay FO4's own; converted from a Starfield idle they put the whole
        // body and a head-high camera into the camera layer.
        if fo4_name.to_ascii_lowercase().contains("camera") {
            continue;
        }
        // The engine looks a clip up along the block's SAPT folders, else at the path the graph names. Weapon motion is always
        // converted, even where FO4 keeps a copy in a generic folder. Character clips stay the character's own.
        let file = format!("{fo4_name}.hkx");
        let given_hkx = format!("{}/{}", actor_root(first_person), Path::new(&given).with_extension("hkx").to_string_lossy());
        let generic = kept_folders.iter().any(|kept| source_vfs::is_file(&fo4_meshes.join(kept.replace('\\', "/")).join(&file)))
            || (source_vfs::is_file(&fo4_meshes.join(&given_hkx)) && !weapon_type_folder(&given_hkx));
        let weapon = dropped_folders.iter().any(|folder| source_vfs::is_file(&fo4_meshes.join(folder.replace('\\', "/")).join(&file)))
            || weapon_type_folder(&given_hkx)
            || (!character_context(&given) && weapon_motion(&fo4_name));
        if generic && !weapon {
            continue;
        }
        clips.push(fo4_name);
    }
    Ok(clips)
}

/// Removes the clips from `failed` on (and the folder when the first fails), so a failure leaves what converting in graph order would.
fn remove_clips_from(out_meshes: &Path, folder: &str, planned: &[PlannedClip], failed: usize) {
    for clip in &planned[failed..] {
        let _ = std::fs::remove_file(out_meshes.join(&clip.runtime));
    }
    if failed == 0 {
        let _ = std::fs::remove_dir(out_meshes.join(folder));
    }
}

/// `camera` (3P only) is the extracted FO4 root, the donor's player SAPT chain (`player_donor_paths`)
/// and the track memo FO4's own player camera is read from.
#[allow(clippy::too_many_arguments)]
fn stage_set(
    staging: &Staging,
    rigs: &Rigs,
    set: &SfAnimSet,
    id: &str,
    graphs: &[String],
    kept_folders: &[String],
    dropped_folders: &[String],
    parts: &[WeaponPart],
    camera: Option<(&Path, &[String], &VanillaTracks)>,
) -> Result<StagedSet, ConversionError> {
    let Staging { sf_meshes, fo4_meshes, out_meshes, steps, .. } = staging;
    let started = Instant::now();
    let stems = set.stems(sf_meshes, rigs.first_person);
    let key = (rigs.first_person, graphs.to_vec(), kept_folders.to_vec(), dropped_folders.to_vec());
    // Separate statement so the map lock drops before the graphs are decoded; only this donor's cell waits.
    let cell = staging.convertible.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).entry(key).or_default().clone();
    let convertible = cell
        .get_or_init(|| convertible_clips(rigs.first_person, fo4_meshes, graphs, kept_folders, dropped_folders))
        .as_ref()
        .map_err(Clone::clone)?;
    steps.add("convertible_clips", started);
    let started = Instant::now();
    let folder = format!("{}/Animations/B21_SF/{id}", actor_root(rigs.first_person));
    // Stale clips from earlier runs (and AnimTextData's generator-named copies) would be packed and shadow FO4 clips this run skips.
    match std::fs::remove_dir_all(out_meshes.join(&folder)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(ConversionError::external(error)),
        _ => {}
    }
    let mut staged = StagedSet { folder: folder.clone(), ..StagedSet::default() };
    let idle = route("WPNIdleReady", rigs.first_person, &stems);
    let mut planned = Vec::new();
    let mut unroutable = None;
    for fo4_name in convertible {
        let Some(stem) = route(fo4_name, rigs.first_person, &stems) else {
            unroutable = Some(ConversionError::InvalidData(format!("{id}: no Starfield idle to convert {fo4_name} from")));
            break;
        };
        if Some(&stem) == idle.as_ref() && !fo4_name.to_ascii_lowercase().contains("idle") {
            staged.idle_routed.push(fo4_name.clone());
        }
        let base_stem = super::starfield_weapons::fo4_additive(fo4_name)
            .then(|| if stem.starts_with("sighted") { "sighted_idle".to_string() } else { idle.clone().unwrap_or_default() });
        planned.push(PlannedClip { runtime: format!("{folder}/{fo4_name}.hkx"), fo4_name: fo4_name.clone(), stem, base_stem });
    }
    steps.add("clip_plan", started);
    let started = Instant::now();
    let base_stems: BTreeSet<&String> = planned.iter().filter_map(|clip| clip.base_stem.as_ref()).collect();
    let bases: HashMap<&String, Result<_, ConversionError>> =
        base_stems.into_par_iter().map(|stem| (stem, convert_stem(rigs, &stems, stem, parts).map(|clip| first_frame(&clip)))).collect();
    steps.add("base_clips", started);
    if !planned.is_empty() {
        std::fs::create_dir_all(out_meshes.join(&folder)).map_err(ConversionError::external)?;
    }
    // One conversion per Starfield clip, on the caller's pool; each FO4 clip routed to it starts from a copy, so a worker holds only its own stem.
    let mut by_stem: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, clip) in planned.iter().enumerate() {
        by_stem.entry(clip.stem.as_str()).or_default().push(index);
    }
    let by_stem: Vec<(&str, Vec<usize>)> = by_stem.into_iter().collect();
    let converted: Vec<(usize, Result<Vec<AnimationEvent>, ConversionError>)> = by_stem
        .par_iter()
        .flat_map_iter(|(stem, indices)| {
            let started = Instant::now();
            let body = convert_stem(rigs, &stems, stem, parts);
            steps.add("convert_stem", started);
            let convert = |clip: &PlannedClip| -> Result<Vec<AnimationEvent>, ConversionError> {
                let base = clip.base_stem.as_ref().map(|stem| bases[stem].as_ref().map_err(Clone::clone)).transpose()?;
                let named = |error: ConversionError| ConversionError::InvalidData(format!("{id} {} <- {}: {error}", clip.fo4_name, clip.stem));
                let started = Instant::now();
                let body = body.as_ref().map_err(|error| named(error.clone()))?.clone();
                let mut converted = name_clip(body, &clip.fo4_name, base).map_err(named)?;
                if let Some((target_root, donor_paths, tracks)) = camera.filter(|_| !converted.additive) {
                    // A clip FO4's player set lacks keeps the camera of the stance it plays in.
                    let idle = if set.melee { "Idle" } else { "WPNIdleReady" };
                    let stance = if clip.fo4_name.starts_with("Sneak") { format!("Sneak{idle}") } else { idle.to_string() };
                    let names = [clip.fo4_name.as_str(), stance.as_str(), idle];
                    key_player_camera(&mut converted.clip, |bone| vanilla_track(target_root, &rigs.target_record, false, donor_paths, &names, bone, tracks))
                        .map_err(named)?;
                }
                steps.add("name_clip", started);
                let started = Instant::now();
                let bytes = pack(&converted, rigs, &clip.runtime.replace('/', "\\")).map_err(named)?;
                steps.add("pack_clip", started);
                let started = Instant::now();
                std::fs::write(out_meshes.join(&clip.runtime), bytes).map_err(ConversionError::external)?;
                steps.add("write_clip", started);
                Ok(converted.clip.events)
            };
            indices.iter().map(|&index| (index, convert(&planned[index]))).collect::<Vec<_>>()
        })
        .collect();
    let mut events: Vec<_> = planned.iter().map(|_| None).collect();
    for (index, result) in converted {
        events[index] = Some(result);
    }
    if let Some(failed) = events.iter().position(|result| matches!(result, Some(Err(_)))) {
        remove_clips_from(out_meshes, &folder, &planned, failed);
    }
    for (clip, events) in planned.into_iter().zip(events) {
        let events = events.expect("every planned clip is in one stem group")?;
        let issues = contract_issues(&clip.fo4_name, &clip.stem, &events);
        if !issues.is_empty() {
            staged.contract.insert(clip.fo4_name.clone(), issues);
        }
        staged.events.extend(events.iter().filter(|e| !e.text.starts_with("SoundPlay.")).map(|e| e.text.clone()));
        staged.routes.insert(clip.fo4_name, clip.stem);
        staged.clips.push(clip.runtime);
    }
    unroutable.map_or(Ok(staged), Err)
}

/// The weapon's receiver NIF under the Starfield `meshes` folder: the model its records name (`receivers`), else `weapons/<w>/<w>_receiver.nif`,
/// else `weapons/<w>/<w>.nif`, in the folder the animation subfolder plays on (`sf_weapon_nodes::weapons_dir_for`).
fn find_receiver(sf_meshes: &Path, receivers: &BTreeMap<String, String>, weapon: &str) -> Option<PathBuf> {
    if let Some(path) = receivers.get(weapon).map(|model| sf_meshes.join(model.replace('\\', "/"))).filter(|path| source_vfs::is_file(&path)) {
        return Some(path);
    }
    let dir = nif_core_native::sf_weapon_nodes::weapons_dir_for(&sf_meshes.join("weapons"), weapon)?;
    let name = dir.file_name()?.to_string_lossy().to_ascii_lowercase();
    [format!("{name}_receiver.nif"), format!("{weapon}_receiver.nif"), format!("{name}.nif"), format!("{weapon}.nif")]
        .into_iter()
        .map(|file| dir.join(file))
        .find(|path| source_vfs::is_file(&path))
        .or_else(|| most_boned_nif(&dir, weapon))
}

/// Every Starfield weapon's receiver model by animation subfolder (the first weapon in record order wins).
fn weapon_receivers(ctx: &PhaseCtx<'_>) -> Result<BTreeMap<String, String>, PhaseError> {
    let internal = |e: String| PhaseError::Internal(format!("starfield weapon receivers: {e}"));
    let handle = ctx.run.source_handle().ok_or_else(|| internal("requires a source plugin".into()))?;
    let path = regen_taps::write::handle_file_path(handle).map(PathBuf::from).ok_or_else(|| internal("source plugin has no file".into()))?;
    let source = conv_core::plugin::Plugin::open(&path).map_err(|e| internal(format!("{}: {e}", path.display())))?;
    Ok(receivers_of(&source))
}

fn receivers_of(source: &conv_core::plugin::Plugin) -> BTreeMap<String, String> {
    let mut receivers = BTreeMap::new();
    for &form_id in source.form_ids(b"WEAP") {
        let Some((animation, model)) = source.read(form_id).and_then(|weap| conv_rules_starfield::translate::weapons::weapon_receiver(source, &weap)) else { continue };
        receivers.entry(animation).or_insert(model);
    }
    receivers
}

/// The folder's NIF with the most weapon bones bound by the NIF conversion. Without it the clips key no part, and parts renamed to a
/// FO4 weapon bone sit at FO4's skeleton bind, off the gun.
fn most_boned_nif(dir: &Path, weapon: &str) -> Option<PathBuf> {
    let mut nifs: Vec<PathBuf> = source_vfs::read_dir(dir).ok()?.into_iter().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("nif"))).collect();
    nifs.sort();
    let bones = |path: &Path| super::starfield_weapons::bound_bones(path, Some(weapon)).unwrap_or(0);
    nifs.into_iter().map(|path| (bones(&path), path)).filter(|(n, _)| *n > 0).rev().max_by_key(|(n, _)| *n).map(|(_, path)| path)
}

/// Receiver part nodes no FO4 bone drives, each with the FO4 clips (3P, 1P) whose Starfield clip moves it.
type OverflowParts = Vec<(String, [Vec<String>; 2])>;

fn overflow_rows(set: &SfAnimSet, sf_meshes: &Path, receivers: &BTreeMap<String, String>, rigs: [Option<&Rigs>; 2], stages: [&StagedSet; 2]) -> Result<OverflowParts, ConversionError> {
    let Some(receiver) = set.weapon.as_deref().and_then(|w| find_receiver(sf_meshes, receivers, w)) else { return Ok(Vec::new()) };
    let nodes = overflow_parts(&receiver, set.weapon.as_deref())?;
    if nodes.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows: OverflowParts = nodes.into_iter().map(|node| (node, [Vec::new(), Vec::new()])).collect();
    for first in [false, true] {
        let Some(rig) = rigs[first as usize] else { continue };
        let stems = set.stems(sf_meshes, first);
        // A set routes several FO4 clips to one Starfield clip: each is decoded once.
        let mut keyed_by_stem: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
        for (fo4, stem) in &stages[first as usize].routes {
            if !keyed_by_stem.contains_key(stem.as_str()) {
                keyed_by_stem.insert(stem, clip_hashes(rig, &stems, stem)?);
            }
            let keyed = &keyed_by_stem[stem.as_str()];
            for (node, clips) in &mut rows {
                if part_hashes(node).iter().any(|h| keyed.contains(h)) {
                    clips[first as usize].push(fo4.clone());
                }
            }
        }
    }
    Ok(rows)
}

/// `WeaponParts.json` rows: animated Starfield weapon parts left without a FO4 weapon bone once the spare bones are taken
/// (`sf_weapon_nodes::WeaponBonePlan::unbound`); the converted NIF keeps such a node under its Starfield name and no clip moves it.
/// `weapons`: "Plugin|ObjectID" -> { editor_id, set, parts: [{ node, af_hashes (.af name-hash track ids), clips_3p, clips_1p (FO4 clips whose Starfield clip keys the node) }] }.
fn render_weapon_parts(weapons: &BTreeMap<(String, u32), (String, String, OverflowParts)>) -> serde_json::Value {
    let weapons: serde_json::Map<String, serde_json::Value> = weapons
        .iter()
        .map(|((plugin, local), (eid, set, parts))| {
            let parts: Vec<_> = parts
                .iter()
                .map(|(node, [third, first])| json!({ "node": node, "af_hashes": part_hashes(node), "clips_3p": third, "clips_1p": first }))
                .collect();
            (format!("{plugin}|{local:06X}"), json!({ "editor_id": eid, "set": set, "parts": parts }))
        })
        .collect();
    json!({ "version": 1, "weapons": weapons })
}

fn editor_id(record: &Record, interner: &StringInterner) -> Option<String> {
    record.fields.iter().find_map(|field| match (&field.sig.0, &field.value) {
        (b"EDID", FieldValue::String(symbol)) => interner.resolve(*symbol).map(str::to_string),
        _ => None,
    })
}

fn keyword_keys(record: &Record) -> Vec<FormKey> {
    record
        .fields
        .iter()
        .filter(|field| field.sig.0 == *b"KWDA")
        .flat_map(|field| match &field.value {
            FieldValue::List(values) => values.iter().filter_map(|v| if let FieldValue::FormKey(k) = v { Some(*k) } else { None }).collect(),
            FieldValue::FormKey(key) => vec![*key],
            _ => Vec::new(),
        })
        .collect()
}

#[derive(Default)]
struct DonorPerspective {
    graphs: Vec<String>,
    kept: Vec<String>,
    dropped: Vec<String>,
    /// 3P: the donor's player SAPT chain (`player_donor_paths`).
    player_chain: Vec<String>,
}

struct WeaponPlan {
    source_key: FormKey,
    target_key: FormKey,
    eid: String,
    set: SfAnimSet,
    id: String,
    /// Index of its set id's weapons and [`SetState`].
    group: usize,
    donors: Result<Vec<SubgraphBlock>, ConversionError>,
    perspectives: [DonorPerspective; 2],
}

/// Everything one set id's staging leaves; no other set id reads or writes it.
#[derive(Default)]
struct SetState {
    staged: [Option<StagedSet>; 2],
    /// (first person, lowercased donor graph) -> its clone for this set.
    wrappers: HashMap<(bool, String), String>,
    clones: [ActorGraphClones; 2],
    overflow: Option<OverflowParts>,
    /// Receiver parts by weapon folder: the weapons of a set share its receiver NIF.
    parts: HashMap<Option<String>, Result<Vec<WeaponPart>, ConversionError>>,
    /// Graph clone files under `meshes`, archived with the clips.
    graph_files: Vec<String>,
    assets_written: u32,
    /// Per weapon, in key order: its plan index, the staging outcome, and a warning to log.
    weapons: Vec<(usize, Result<(), ConversionError>, Option<String>)>,
}

fn stage_weapon(
    plan: &WeaponPlan,
    state: &mut SetState,
    staging: &Staging,
    rigs: &[OnceLock<Result<Rigs, ConversionError>>; 2],
    target_root: &Path,
    tracks: &VanillaTracks,
) -> Result<(), ConversionError> {
    plan.donors.as_ref().map_err(Clone::clone)?;
    let Staging { sf_meshes, fo4_meshes, out_meshes, steps, receivers, .. } = staging;
    let started = Instant::now();
    let parts = state
        .parts
        .entry(plan.set.weapon.clone())
        .or_insert_with(|| {
            let receiver = plan.set.weapon.as_deref().and_then(|w| find_receiver(sf_meshes, receivers, w));
            Ok(receiver.as_deref().map(|r| weapon_parts(r, plan.set.weapon.as_deref())).transpose()?.unwrap_or_default())
        })
        .clone()?;
    steps.add("weapon_parts", started);
    for first in [false, true] {
        let donor = &plan.perspectives[first as usize];
        if donor.graphs.is_empty() {
            return Err(ConversionError::InvalidData(format!("donor lacks {} blocks", if first { "1P" } else { "3P" })));
        }
        let rig = rigs[first as usize].get_or_init(|| load_rigs(sf_meshes, fo4_meshes, first)).as_ref().map_err(Clone::clone)?;
        if state.staged[first as usize].is_none() {
            let graphs: Vec<String> = donor.graphs.iter().cloned().collect::<BTreeSet<_>>().into_iter().collect();
            let camera = (!first).then_some((target_root, donor.player_chain.as_slice(), tracks));
            let set_stage = stage_set(staging, rig, &plan.set, &plan.id, &graphs, &donor.kept, &donor.dropped, &parts, camera)?;
            state.assets_written += set_stage.clips.len() as u32;
            state.staged[first as usize] = Some(set_stage);
        }
        let stage = state.staged[first as usize].as_ref().expect("staged above");
        let events: Vec<&str> = stage.events.iter().map(String::as_str).collect();
        let key = format!("{}_{}", plan.id, if first { "1P" } else { "3P" });
        for graph in &donor.graphs {
            if state.wrappers.contains_key(&(first, graph.to_ascii_lowercase())) {
                continue;
            }
            let started = Instant::now();
            let bytes = source_vfs::read(fo4_meshes.join(graph.replace('\\', "/"))).map_err(ConversionError::external)?;
            let cloned = super::weapon_actor_graph::stage_actor_attachment_graphs(
                graph,
                &bytes,
                fo4_meshes,
                &key,
                &events,
                &stage.clips,
                None,
                &staging.graph_xml,
                &mut state.clones[first as usize],
            )?;
            steps.add("graph_wrapper_clone", started);
            let started = Instant::now();
            for (path, bytes) in cloned.assets {
                let out = out_meshes.join(&path);
                std::fs::create_dir_all(out.parent().unwrap()).map_err(ConversionError::external)?;
                std::fs::write(out, bytes).map_err(ConversionError::external)?;
                state.graph_files.push(path);
                state.assets_written += 1;
            }
            state.wrappers.insert((first, graph.to_ascii_lowercase()), cloned.wrapper_path);
            steps.add("graph_wrapper_write", started);
        }
    }
    Ok(())
}

/// Stages the weapons of one set id (`weapons` are plan indices in key order). The first weapon to
/// name a perspective or donor graph stages it and the rest reuse it.
fn stage_set_weapons(
    weapons: &[usize],
    plans: &[WeaponPlan],
    staging: &Staging,
    rigs: &[OnceLock<Result<Rigs, ConversionError>>; 2],
    target_root: &Path,
    tracks: &VanillaTracks,
    cancel: &AtomicBool,
) -> SetState {
    let mut state = SetState::default();
    for &index in weapons {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let plan = &plans[index];
        let result = stage_weapon(plan, &mut state, staging, rigs, target_root, tracks);
        let mut warning = None;
        if result.is_ok() && state.overflow.is_none() {
            let started = Instant::now();
            let stages = [0, 1].map(|perspective| state.staged[perspective].as_ref().expect("a staged weapon has both perspectives"));
            let rigs = [0, 1].map(|perspective| rigs[perspective].get().and_then(|rig| rig.as_ref().ok()));
            state.overflow = Some(overflow_rows(&plan.set, staging.sf_meshes, &staging.receivers, rigs, stages).unwrap_or_else(|error| {
                warning = Some(format!("starfield weapon parts [{}]: {error}", plan.id));
                Vec::new()
            }));
            staging.steps.add("overflow_parts", started);
        }
        state.weapons.push((index, result, warning));
    }
    state.clones = Default::default();
    state
}

impl Phase for ConvertStarfieldWeaponAnimationsPhase {
    fn name(&self) -> &'static str {
        "convert_starfield_weapon_animations"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        if ctx.run.source != Game::Starfield || ctx.run.target != Game::Fo4 {
            return Ok(PhaseReport::default());
        }
        ctx.check_cancel()?;
        let plan_started = Instant::now();
        let target_root = ctx
            .target_extracted_dir
            .ok_or_else(|| PhaseError::BadParams("starfield weapon animations require extracted Fallout 4 contracts".into()))?
            .to_path_buf();
        let fo4_meshes = target_root.join("meshes");
        let sf_meshes = ctx.source_extracted_dir.join("meshes");
        let receivers = weapon_receivers(ctx)?;
        let out_meshes = ctx.mod_path.join("data/meshes");
        let config = FixupConfig {
            target_master_handle_ids: ctx.run.master_handle_ids.clone(),
            target_schema: Some(ctx.run.schema_target.clone()),
            source_schema: Some(ctx.run.schema_source.clone()),
            target_extracted_dir: Some(target_root.clone()),
            mod_path: Some(ctx.mod_path.to_path_buf()),
            ..Default::default()
        };
        let mut session = crate::session::open_session(ctx.run.target_handle_id, Some(ctx.run.source_handle_id)).map_err(internal)?;
        let state = ctx.run.mapper_state.as_mut().ok_or_else(|| internal("starfield weapon animations require retained mapper state"))?;
        let mut mapper = FormKeyMapper::from_state(state, &ctx.run.interner);
        let output_plugin = mapper.output_plugin_sym();
        let source_schema = ctx.run.schema_source.clone();
        let workers = ctx.run.config.conversion_workers;
        let keys = session.source_form_keys_of_sig(SigCode(*b"WEAP"), mapper.interner).map_err(internal)?;
        let mut report = PhaseReport::default();
        let mut keyword_names: HashMap<FormKey, Option<String>> = HashMap::new();
        let mut donor_profiles: HashMap<FormKey, Result<Vec<SubgraphBlock>, ConversionError>> = HashMap::new();
        // Pass 1 (serial, key order): all plugin reads. `order` holds a weapon's plan index or its receipt.
        let mut order: Vec<Result<usize, serde_json::Value>> = Vec::new();
        let mut plans: Vec<WeaponPlan> = Vec::new();
        let mut groups: Vec<Vec<usize>> = Vec::new();
        let mut group_of: HashMap<String, usize> = HashMap::new();
        for source_key in keys {
            if ctx.cancel.load(Ordering::Relaxed) {
                return Err(PhaseError::Cancelled);
            }
            let Some(target_key) = mapper.lookup(source_key).filter(|key| key.plugin == output_plugin) else { continue };
            let source = session.source_record_decoded(&source_key, &source_schema, mapper.interner).map_err(internal)?;
            let eid = editor_id(&source, mapper.interner).unwrap_or_else(|| format!("Weapon{:06X}", source_key.local));
            let keywords: Vec<String> = keyword_keys(&source)
                .into_iter()
                .filter_map(|key| {
                    keyword_names
                        .entry(key)
                        .or_insert_with(|| session.source_record_decoded(&key, &source_schema, mapper.interner).ok().and_then(|r| editor_id(&r, mapper.interner)))
                        .clone()
                })
                .collect();
            let Some(set) = anim_set(&sf_meshes, &keywords) else {
                order.push(Err(json!({"weapon": eid, "status": "no_anim_set", "keywords": keywords})));
                continue;
            };
            let id = set_id(&set);
            let donor_key = FormKey { local: donor_weapon(&set), plugin: mapper.interner.intern("Fallout4.esm") };
            let donors = donor_profiles
                .entry(donor_key)
                .or_insert_with(|| discover_legacy_weapon_donor_profiles(&mut session, &mut mapper, &config, donor_key).map_err(ConversionError::external))
                .clone();
            let perspectives = [false, true].map(|first| {
                let Ok(donors) = &donors else { return DonorPerspective::default() };
                let resolve = |sym| mapper.interner.resolve(sym).map(str::to_string).unwrap_or_default();
                let blocks: Vec<_> = donors.iter().filter(|d| weapon_perspective(d) == Some(first as u16)).collect();
                let (dropped, kept): (Vec<String>, Vec<String>) =
                    blocks.iter().flat_map(|d| d.paths.iter().map(|p| resolve(*p))).collect::<BTreeSet<_>>().into_iter().partition(|p| weapon_type_folder(p));
                let player_chain = if first { Vec::new() } else { player_donor_paths(donors, first, mapper.interner) };
                DonorPerspective { graphs: blocks.iter().map(|d| resolve(d.behaviour_graph)).collect(), kept, dropped, player_chain }
            });
            let group = *group_of.entry(id.clone()).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[group].push(plans.len());
            order.push(Ok(plans.len()));
            plans.push(WeaponPlan { source_key, target_key, eid, set, id, group, donors, perspectives });
        }
        let parent = |name: &str| vec![("parent".to_string(), json!(name))];
        let row = |name: &str| format!("{}:{name}", self.name());
        let plan_seconds = plan_started.elapsed().as_secs_f64();
        ctx.run.event_tx.timing(row("plan"), plan_seconds, parent(self.name()));
        // Pass 2 (the run's pool): sets write nothing another set reads, so they stage side by side.
        let stage_started = Instant::now();
        let mut staging = Staging::new(&sf_meshes, &fo4_meshes, &out_meshes);
        staging.receivers = receivers;
        let rigs: [OnceLock<Result<Rigs, ConversionError>>; 2] = Default::default();
        let tracks = VanillaTracks::default();
        let cancel = ctx.cancel;
        let mut states: Vec<SetState> = crate::worker_pool::install(workers, || {
            groups.par_iter().map(|weapons| stage_set_weapons(weapons, &plans, &staging, &rigs, &target_root, &tracks, cancel)).collect()
        })
        .map_err(internal)?;
        if ctx.cancel.load(Ordering::Relaxed) {
            return Err(PhaseError::Cancelled);
        }
        drop((rigs, tracks));
        let mut outcomes: Vec<_> = plans.iter().map(|_| None).collect();
        for state in &mut states {
            for (index, result, warning) in state.weapons.drain(..) {
                outcomes[index] = Some((result, warning));
            }
        }
        let mut staged: Vec<(&str, bool, &StagedSet)> = Vec::new();
        for (state, weapons) in states.iter().zip(&groups) {
            for first in [false, true] {
                if let Some(stage) = &state.staged[first as usize] {
                    staged.push((plans[weapons[0]].id.as_str(), first, stage));
                }
            }
        }
        let graph_wrappers: usize = states.iter().map(|state| state.wrappers.len()).sum();
        let stage_seconds = stage_started.elapsed().as_secs_f64();
        let mut fields = parent(self.name());
        fields.extend([("sets".to_string(), json!(groups.len())), ("set_perspectives".to_string(), json!(staged.len())), ("graph_wrappers".to_string(), json!(graph_wrappers))]);
        ctx.run.event_tx.timing(row("stage_sets"), stage_seconds, fields);
        for (name, (seconds, calls)) in staging.steps.0.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner()) {
            let mut fields = parent(&row("stage_sets"));
            fields.extend([("calls".to_string(), json!(calls)), ("summed_over_workers".to_string(), json!(true))]);
            ctx.run.event_tx.timing(row(&format!("stage_sets:{name}")), seconds, fields);
        }
        // Pass 3 (serial, key order): receipts, registrations and warnings, as a serial pass over the records gives them.
        let apply_started = Instant::now();
        report.assets_written += states.iter().map(|state| state.assets_written).sum::<u32>();
        let warn = |message: String| {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: self.name(), level: LogLevel::Warn, message });
        };
        let mut receipts = Vec::new();
        let mut registrations = Vec::new();
        let mut weapon_parts_rows = BTreeMap::new();
        for entry in order {
            let index = match entry {
                Ok(index) => index,
                Err(receipt) => {
                    receipts.push(receipt);
                    continue;
                }
            };
            let plan = &plans[index];
            let WeaponPlan { source_key, target_key, eid, set, id, .. } = plan;
            let state = &states[plan.group];
            let (result, warning) = outcomes[index].take().expect("every planned weapon is staged");
            if let Some(message) = warning {
                warn(message);
            }
            match result {
                Ok(()) => {
                    let [third, first] = [0, 1].map(|perspective| state.staged[perspective].as_ref().expect("a staged weapon has both perspectives"));
                    let overflow = state.overflow.as_ref().expect("a staged weapon's set has its overflow rows");
                    if !overflow.is_empty() {
                        let plugin = mapper.interner.resolve(target_key.plugin).unwrap_or("").to_string();
                        weapon_parts_rows.insert((plugin, target_key.local), (eid.clone(), id.clone(), overflow.clone()));
                    }
                    receipts.push(json!({"weapon": eid, "status": "staged", "set": id, "starfield": {"1p": set.folder_1p, "3p": set.folder_3p, "weapon": set.weapon},
                        "clips_1p": first.clips.len(), "clips_3p": third.clips.len(), "idle_routed_1p": first.idle_routed, "idle_routed_3p": third.idle_routed,
                        "routes_1p": first.routes, "routes_3p": third.routes, "unbound_parts": overflow.iter().map(|(node, _)| node).collect::<Vec<_>>(),
                        "contract_1p": first.contract, "contract_3p": third.contract}));
                    let donors = plan.donors.as_ref().expect("a staged weapon has donor blocks");
                    let resolve = |sym| mapper.interner.resolve(sym).map(str::to_string).unwrap_or_default();
                    let mut profiles = Vec::new();
                    for (perspective, stage) in [(false, third), (true, first)] {
                        for donor in donors.iter().filter(|d| weapon_perspective(d) == Some(perspective as u16)) {
                            let graph = resolve(donor.behaviour_graph);
                            let mut donor = donor.clone();
                            donor.paths.retain(|p| !weapon_type_folder(&resolve(*p)));
                            profiles.push(LegacyWeaponProfile {
                                donor,
                                custom_graph_path: state.wrappers[&(perspective, graph.to_ascii_lowercase())].replace('/', "\\"),
                                custom_animation_folders: vec![stage.folder.replace('/', "\\")],
                                emitted_clip_paths: stage.clips.clone(),
                            });
                        }
                    }
                    registrations.push(LegacyWeaponProfileRegistration {
                        source_weapon: *source_key,
                        target_weapon: *target_key,
                        donor_weapon: FormKey { local: donor_weapon(set), plugin: mapper.interner.intern("Fallout4.esm") },
                        editor_id: format!("{id}_{:06X}", source_key.local),
                        profiles,
                        animation_set: Some(id.clone()),
                    });
                }
                Err(error) => {
                    warn(format!("starfield weapon animations [{eid}]: {error}"));
                    receipts.push(json!({"weapon": eid, "status": "failed", "set": id, "reason": error.to_string()}));
                    report.items_failed += 1;
                    report.warnings += 1;
                }
            }
        }
        let broken: Vec<String> = staged
            .iter()
            .flat_map(|(id, first, stage)| stage.contract.iter().map(move |(clip, issues)| format!("{id} {}P {clip}: {}", if *first { 1 } else { 3 }, issues.join(", "))))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if !broken.is_empty() {
            report.warnings += broken.len() as u32;
            warn(format!("starfield weapon clips breaking the FO4 annotation contract: {} (first: {})", broken.len(), broken[..broken.len().min(5)].join("; ")));
        }
        ctx.run.event_tx.timing(row("apply"), apply_started.elapsed().as_secs_f64(), parent(self.name()));
        let records_started = Instant::now();
        let registered = register_legacy_weapon_profiles_shared_race(&mut session, &mut mapper, &config, &out_meshes, &registrations, SHARED_RACE).map_err(internal)?;
        let records_seconds = records_started.elapsed().as_secs_f64();
        ctx.run.event_tx.timing(row("records"), records_seconds, parent(self.name()));
        let message = format!(
            "starfield weapon animations: {} set perspective(s), {graph_wrappers} graph wrapper(s); seconds: plan {plan_seconds:.1}, sets {stage_seconds:.1}, records {records_seconds:.1}",
            staged.len(),
        );
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: self.name(), level: LogLevel::Info, message });
        report.records_added += registered.records_added;
        report.records_changed += registered.records_changed;
        report.warnings += registered.warnings.len() as u32;
        let rover_started = Instant::now();
        let mut rover = Vec::new();
        let sets = super::starfield_rover::convert(&mut session, &mut mapper, &config, ctx.run.source_handle_id, &sf_meshes, &fo4_meshes, &out_meshes, workers);
        for set in sets.map_or_else(|error| vec![Err(error)], |sets| sets) {
            match set {
                Ok(set) => rover.push(set),
                Err(error) => {
                    warn(format!("starfield vehicle driver animations (the vehicle keeps FO4's chair sit): {error}"));
                    report.warnings += 1;
                }
            }
        }
        for (stage, registered) in &rover {
            report.assets_written += stage.clips.len() as u32;
            report.records_added += registered.records_added;
            report.records_changed += registered.records_changed;
        }
        ctx.run.event_tx.timing(row("rover"), rover_started.elapsed().as_secs_f64(), parent(self.name()));
        drop(session);
        drop(mapper);
        let manifest_started = Instant::now();
        let manifest = ctx.mod_path.join("debug/starfield_weapon_animations.json");
        std::fs::create_dir_all(manifest.parent().unwrap()).map_err(internal)?;
        let rover_routes: BTreeMap<&str, _> = rover.iter().map(|(stage, _)| (stage.folder, &stage.routes)).collect();
        std::fs::write(&manifest, serde_json::to_vec_pretty(&json!({"weapons": receipts, "rover": rover_routes})).map_err(internal)?).map_err(internal)?;
        // The file name is fixed, so a mod's own copy would hide the converted game's rows.
        if !ctx.run.config.user_mod {
            let sidecar = ctx.mod_path.join(crate::phase::starfield_runtime_data::SIDECAR_DIR);
            std::fs::create_dir_all(&sidecar).map_err(internal)?;
            std::fs::write(sidecar.join(WEAPON_PARTS_FILE), serde_json::to_vec_pretty(&render_weapon_parts(&weapon_parts_rows)).map_err(internal)?).map_err(internal)?;
        }
        ctx.run.event_tx.timing(row("manifest"), manifest_started.elapsed().as_secs_f64(), parent(self.name()));
        if let Some(sink) = &ctx.run.output_sink {
            let archive_started = Instant::now();
            let mut files: BTreeSet<String> = staged.iter().flat_map(|(_, _, stage)| stage.clips.iter().cloned()).collect();
            files.extend(states.iter().flat_map(|state| state.wrappers.values().cloned()));
            files.extend(states.iter().flat_map(|state| state.graph_files.iter().cloned()));
            files.extend(rover.iter().flat_map(|(stage, _)| stage.clips.iter().cloned()));
            let files: Vec<(String, PathBuf)> = files
                .into_iter()
                .map(|file| {
                    let relative = format!("meshes/{}", file.replace('\\', "/"));
                    let path = ctx.mod_path.join("data").join(&relative);
                    (relative, path)
                })
                .collect();
            let batch: Vec<(&str, &Path)> = files.iter().map(|(relative, path)| (relative.as_str(), path.as_path())).collect();
            crate::worker_pool::install(workers, || sink.add_existing_files(&batch)).map_err(internal)?.map_err(internal)?;
            // Not `:sink`: the timing report reads that suffix as a wait summed over workers.
            ctx.run.event_tx.timing(row("archive"), archive_started.elapsed().as_secs_f64(), [parent(self.name()), vec![("files".to_string(), json!(files.len()))]].concat());
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weapon_parts_json_lists_unbound_nodes_with_their_clips() {
        let rows = BTreeMap::from([(
            ("Starfield.esm".to_string(), 0x01_2345),
            ("AR99".to_string(), "B21_SF_Ar99".to_string(), vec![("MiscB".to_string(), [vec!["WPNFire".to_string()], vec!["WPNReload".to_string(), "WPNFire".to_string()]])]),
        )]);
        let doc: serde_json::Value = serde_json::from_slice(&serde_json::to_vec_pretty(&render_weapon_parts(&rows)).unwrap()).unwrap();
        let part = &doc["weapons"]["Starfield.esm|012345"]["parts"][0];
        assert_eq!(part["node"].as_str(), Some("MiscB"));
        assert_eq!(part["af_hashes"].as_array().unwrap().iter().map(|h| h.as_u64().unwrap() as u32).collect::<Vec<_>>(), part_hashes("MiscB"));
        assert_eq!(part["clips_1p"].as_array().unwrap().len(), 2);
        assert_eq!(doc["weapons"]["Starfield.esm|012345"]["set"].as_str(), Some("B21_SF_Ar99"));
    }

    #[test]
    fn a_failed_clip_leaves_only_the_clips_before_it() {
        let out = tempfile::tempdir().unwrap();
        let folder = "Actors/Character/Animations/B21_SF/B21_SF_Test";
        let planned: Vec<PlannedClip> = ["WPNEquip", "WPNFire", "WPNReload"]
            .iter()
            .map(|name| PlannedClip { fo4_name: name.to_string(), stem: "idle".into(), runtime: format!("{folder}/{name}.hkx"), base_stem: None })
            .collect();
        let written = |planned: &[PlannedClip]| planned.iter().map(|clip| source_vfs::is_file(&out.path().join(&clip.runtime))).collect::<Vec<_>>();
        std::fs::create_dir_all(out.path().join(folder)).unwrap();
        for clip in [&planned[0], &planned[2]] {
            std::fs::write(out.path().join(&clip.runtime), b"clip").unwrap();
        }
        remove_clips_from(out.path(), folder, &planned, 1);
        assert_eq!(written(&planned), [true, false, false]);
        remove_clips_from(out.path(), folder, &planned, 0);
        assert!(!out.path().join(folder).exists());
    }
}

#[cfg(test)]
mod real_data {
    use super::super::starfield_weapons::load_rigs;
    use super::*;

    #[test]
    #[ignore = "requires extracted Starfield and FO4 assets"]
    fn a_set_stages_the_same_on_one_thread_as_on_eight() {
        let main = std::env::var("MODKIT_MAIN_CHECKOUT").map(PathBuf::from).unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
        let sf = main.join("extracted/starfield/meshes");
        let fo4 = main.join("extracted/fo4/meshes");
        let rigs = load_rigs(&sf, &fo4, true).unwrap();
        let set = anim_set(&sf, &["AnimGripPistol".to_string(), "AnimUrbanEagle".to_string()]).unwrap();
        let parts = weapon_parts(&sf.join("weapons/urbaneagle/urbaneagle.nif"), None).unwrap();
        let graphs = ["Actors/Character/_1stPerson/Behaviors/Pistol_GunWrappingBehavior.hkx".to_string()];
        let kept = ["Actors/Character/_1stPerson/Animations/Paired".to_string(), "Actors/Character/_1stPerson/Animations/Common".to_string()];
        let stage = |threads: usize| {
            let out = tempfile::tempdir().unwrap();
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            let staged = pool.install(|| stage_set(&Staging::new(&sf, &fo4, out.path()), &rigs, &set, &set_id(&set), &graphs, &kept, &[], &parts, None)).unwrap();
            let files: Vec<Vec<u8>> = staged.clips.iter().map(|clip| source_vfs::read(out.path().join(clip)).unwrap()).collect();
            (staged, files)
        };
        let (one, eight) = (stage(1), stage(8));
        assert!(!one.0.clips.is_empty());
        assert!(one == eight);
    }

    /// Reference pack: the clip's whole XML with every sample as text, read back and packed.
    fn pack_through_whole_xml(converted: &super::super::starfield_weapons::ConvertedClip, rigs: &Rigs, runtime_path: &str) -> Vec<u8> {
        use super::super::FnvExtractedMotionPolicy::{ExtractPlanarReferenceFrame, RejectNonzero};
        let skeleton_path = format!("{}/CharacterAssets/Skeleton.hkx", actor_root(rigs.first_person));
        let declaration = super::super::bind_fnv_kf_clip(&rigs.target.bone_names, &converted.clip, &skeleton_path, runtime_path, &rigs.target_record.name, &[]).unwrap();
        let policy = if rigs.first_person || converted.additive { RejectNonzero } else { ExtractPlanarReferenceFrame };
        let mut clip = converted.clip.clone();
        if converted.additive {
            clip.accum_root.clear();
        }
        let (mut xml, _) = super::super::clip_to_havok_xml_with_float_tracks(&clip, &declaration, &[], &rigs.target_record.name, 30.0, policy).unwrap();
        if converted.additive {
            xml = xml.replacen("<hkparam name=\"blendHint\">NORMAL</hkparam>", "<hkparam name=\"blendHint\">ADDITIVE</hkparam>", 1);
        }
        havok_native::api::havok_xml_to_hkx(&xml).unwrap()
    }

    #[test]
    #[ignore = "requires extracted Starfield and FO4 assets"]
    fn clips_sharing_a_stem_match_each_clip_converted_alone() {
        use super::super::starfield_weapons::{convert_clip, fo4_additive};
        let main = std::env::var("MODKIT_MAIN_CHECKOUT").map(PathBuf::from).unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
        let sf = main.join("extracted/starfield/meshes");
        let fo4_root = main.join("extracted/fo4");
        let fo4 = fo4_root.join("meshes");
        let tracks = VanillaTracks::default();
        let set = anim_set(&sf, &["AnimGripExtendedVertical".to_string(), "AnimAR99".to_string()]).unwrap();
        let id = set_id(&set);
        let parts = weapon_parts(&find_receiver(&sf, &BTreeMap::new(), "ar99").unwrap(), None).unwrap();
        let mut shared = 0;
        for (first, graph, kept) in [
            (false, "Actors/Character/Behaviors/WeaponBehavior.hkx", ["Actors/Character/Animations/Paired", "Actors/Character/Animations"]),
            (true, "Actors/Character/_1stPerson/Behaviors/GunBehavior.hkx", ["Actors/Character/_1stPerson/Animations/Paired", "Actors/Character/_1stPerson/Animations/Common"]),
        ] {
            let rigs = load_rigs(&sf, &fo4, first).unwrap();
            let out = tempfile::tempdir().unwrap();
            let camera = (!first).then_some((fo4_root.as_path(), [].as_slice(), &tracks));
            let staged = stage_set(&Staging::new(&sf, &fo4, out.path()), &rigs, &set, &id, &[graph.to_string()], &kept.map(String::from), &[], &parts, camera).unwrap();
            let stems = set.stems(&sf, first);
            let idle = route("WPNIdleReady", first, &stems).unwrap();
            let mut bases = HashMap::new();
            for (fo4_name, stem) in &staged.routes {
                let base = if fo4_additive(fo4_name) {
                    let base = if stem.starts_with("sighted") { "sighted_idle" } else { idle.as_str() };
                    Some(&*bases.entry(base).or_insert_with(|| first_frame(&convert_clip(&rigs, &stems, base, "base", &parts, None).unwrap().clip)))
                } else {
                    None
                };
                let mut alone = convert_clip(&rigs, &stems, stem, fo4_name, &parts, base).unwrap();
                if let Some((root, paths, tracks)) = camera.filter(|_| !alone.additive) {
                    let stance = if fo4_name.starts_with("Sneak") { "SneakWPNIdleReady" } else { "WPNIdleReady" };
                    let names = [fo4_name.as_str(), stance, "WPNIdleReady"];
                    key_player_camera(&mut alone.clip, |bone| vanilla_track(root, &rigs.target_record, false, paths, &names, bone, tracks)).unwrap();
                }
                let runtime = format!("{}/{fo4_name}.hkx", staged.folder);
                let whole_xml = pack_through_whole_xml(&alone, &rigs, &runtime.replace('/', "\\"));
                let alone = pack(&alone, &rigs, &runtime.replace('/', "\\")).unwrap();
                assert!(alone == whole_xml, "{runtime}: keeping the samples out of the XML changed the clip");
                assert!(source_vfs::read(out.path().join(&runtime)).unwrap() == alone, "{runtime}: sharing its stem's conversion changed the clip");
            }
            shared += staged.routes.len() - staged.routes.values().collect::<BTreeSet<_>>().len();
        }
        assert!(shared > 100, "the set must route several clips to one stem for this to test anything: {shared}");
    }

    fn files_under(root: &Path, folder: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if source_vfs::is_dir(&path) {
                files_under(root, &path, files);
            } else {
                files.insert(path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), source_vfs::read(&path).unwrap());
            }
        }
    }

    #[test]
    #[ignore = "requires extracted Starfield and FO4 assets"]
    fn sets_staged_side_by_side_match_sets_staged_in_turn() {
        let main = std::env::var("MODKIT_MAIN_CHECKOUT").map(PathBuf::from).unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
        let sf = main.join("extracted/starfield/meshes");
        let fo4_root = main.join("extracted/fo4");
        let fo4 = fo4_root.join("meshes");
        let interner = StringInterner::new();
        let plan = |keywords: [&str; 2], group: usize, graphs: [&[&str]; 2]| {
            let set = anim_set(&sf, &keywords.map(String::from)).unwrap();
            let perspectives = [false, true].map(|first| {
                let root = actor_root(first);
                let kept = if first { vec![format!("{root}/Animations/Paired"), format!("{root}/Animations/Common")] } else { vec![format!("{root}/Animations/Paired"), format!("{root}/Animations")] };
                DonorPerspective { graphs: graphs[first as usize].iter().map(|graph| format!("{root}/Behaviors/{graph}.hkx")).collect(), kept, dropped: Vec::new(), player_chain: Vec::new() }
            });
            let key = FormKey { local: 0, plugin: interner.intern("Starfield.esm") };
            WeaponPlan { source_key: key, target_key: key, eid: keywords[1].into(), id: set_id(&set), set, group, donors: Ok(Vec::new()), perspectives }
        };
        let rifle: [&[&str]; 2] = [&["WeaponBehavior", "RightArmInjuredWeaponWrappingBehavior", "LeftArmInjuredWeaponWrappingBehavior"], &["GunBehavior"]];
        let pistol: [&[&str]; 2] = [&["WeaponBehavior", "LeftArmInjuredWeaponWrappingBehavior"], &["Pistol_GunWrappingBehavior", "BigGuns_GunWrappingBehavior"]];
        let plans = [
            plan(["AnimGripExtendedVertical", "AnimAR99"], 0, [rifle[0], rifle[1]]),
            plan(["AnimGripPistol", "AnimUrbanEagle"], 1, pistol),
            plan(["AnimGripExtendedVertical", "AnimAR99"], 0, [rifle[0], &["GunBehavior", "BigGuns_GunWrappingBehavior"]]),
        ];
        let groups = [vec![0, 2], vec![1]];
        let stage = |threads: usize| {
            let out = tempfile::tempdir().unwrap();
            let staging = Staging::new(&sf, &fo4, out.path());
            let rigs: [OnceLock<Result<Rigs, ConversionError>>; 2] = Default::default();
            let tracks = VanillaTracks::default();
            let cancel = AtomicBool::new(false);
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            let states: Vec<SetState> =
                pool.install(|| groups.par_iter().map(|weapons| stage_set_weapons(weapons, &plans, &staging, &rigs, &fo4_root, &tracks, &cancel)).collect());
            let mut files = BTreeMap::new();
            files_under(out.path(), out.path(), &mut files);
            let listed: BTreeSet<String> = states
                .iter()
                .flat_map(|state| state.staged.iter().flatten().flat_map(|stage| &stage.clips).chain(&state.graph_files))
                .map(|file| file.replace('\\', "/").to_ascii_lowercase())
                .collect();
            let unlisted: Vec<&String> = files.keys().filter(|file| !listed.contains(&file.to_ascii_lowercase())).take(5).collect();
            assert!(unlisted.is_empty(), "staged files the archive is never told about, so the pack step reads them back: {unlisted:?}");
            let states: Vec<_> = states
                .into_iter()
                .map(|state| {
                    let weapons: Vec<_> = state.weapons.into_iter().map(|(index, result, warning)| (index, result.map_err(|error| error.to_string()), warning)).collect();
                    let wrappers: BTreeMap<_, _> = state.wrappers.into_iter().collect();
                    (state.staged, wrappers, state.overflow, state.assets_written, weapons)
                })
                .collect();
            (states, files)
        };
        let (in_turn, side_by_side) = (stage(1), stage(8));
        for (staged, wrappers, _, _, weapons) in &in_turn.0 {
            assert!(weapons.iter().all(|(_, result, _)| result.is_ok()), "{weapons:?}");
            assert!(staged.iter().all(|stage| stage.as_ref().is_some_and(|stage| !stage.clips.is_empty())));
            assert!(wrappers.len() >= 4, "{wrappers:?}");
        }
        assert_eq!(in_turn.0[0].1.len(), 5, "the second rifle adds one 1P graph clone to its set");
        assert!(in_turn.1.len() > 500);
        assert!(in_turn == side_by_side, "staging sets side by side changed what is staged");
    }

    /// Rifle and melee idle, walk and sprint carry FO4's own `Camera`, `CamTarget` and `Camera Control` keys, not the Starfield rig's.
    #[test]
    #[ignore = "requires extracted Starfield and FO4 assets"]
    fn third_person_clips_carry_fo4s_player_camera() {
        let main = std::env::var("MODKIT_MAIN_CHECKOUT").map(PathBuf::from).unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
        let sf = main.join("extracted/starfield/meshes");
        let fo4_root = main.join("extracted/fo4");
        let fo4 = fo4_root.join("meshes");
        let rigs = load_rigs(&sf, &fo4, false).unwrap();
        let tracks = VanillaTracks::default();
        let kept = ["Actors/Character/Animations/Paired".to_string(), "Actors/Character/Animations".to_string()];
        for (keywords, graphs, clips, camera_clip) in [
            (["AnimGripExtendedVertical", "AnimAR99"], &["WeaponBehavior"][..], ["WPNIdleReady", "WPNWalkForwardReady", "WPNSprint"], "Camera_WPNIdleRelaxedCamera"),
            (["AnimOneHanded", "AnimKnife"], &["MeleeBehavior", "LeftArmInjuredMeleeWrappingBehavior"][..], ["Idle", "WalkForward", "SprintForward"], "InjuredCameraBlend"),
        ] {
            let set = anim_set(&sf, &keywords.map(String::from)).unwrap();
            let id = set_id(&set);
            let out = tempfile::tempdir().unwrap();
            let meshes = out.path().join("meshes");
            let folder = format!("Actors/Character/Animations/B21_SF/{id}");
            let stale = meshes.join(&folder).join(format!("{camera_clip}.hkx"));
            std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
            std::fs::write(&stale, b"earlier run").unwrap();
            let graphs: Vec<String> = graphs.iter().map(|graph| format!("Actors/Character/Behaviors/{graph}.hkx")).collect();
            let staged = stage_set(&Staging::new(&sf, &fo4, &meshes), &rigs, &set, &id, &graphs, &kept, &[], &[], Some((&fo4_root, &[], &tracks))).unwrap();
            assert!(!stale.exists(), "{id}: earlier run's {camera_clip} left in the set folder");
            assert!(!staged.routes.contains_key(camera_clip), "{id}: camera-layer clip {camera_clip} converted");
            for clip in clips {
                assert!(staged.routes.contains_key(clip), "{id}: {clip} not converted");
                for bone in ["Camera", "Camera Control", "CamTarget"] {
                    let track = |root: &Path, folders: &[String]| {
                        vanilla_track(root, &rigs.target_record, false, folders, &[clip], bone, &VanillaTracks::default()).unwrap()
                    };
                    let vanilla = track(&fo4_root, &[]).unwrap();
                    let ours = track(out.path(), &[folder.clone()]).unwrap_or_else(|| panic!("{id} {clip}: {bone} unkeyed"));
                    for (fo4_key, our_key) in [(vanilla[0], ours[0]), (vanilla[vanilla.len() - 1], ours[ours.len() - 1])] {
                        for axis in 0..3 {
                            assert!((fo4_key.1[axis] - our_key.1[axis]).abs() < 0.01, "{id} {clip}: {bone} {:?}, FO4 {:?}", our_key.1, fo4_key.1);
                        }
                    }
                }
            }
        }
    }
}
