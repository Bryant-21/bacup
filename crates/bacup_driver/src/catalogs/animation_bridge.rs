//! AnimationBridge catalog (FusionFramework, contract v2): converted creature races without a Havok graph,
//! played from their source clips.
//!
//! Written to `<mod>/F4SE/Plugins/FusionFramework/AnimationBridge/<plugin>.json` with the clips loose beside it under
//! `<plugin>/creatures/<family>/` (the XSE tree is never packed into a BA2; the runtime reads loose files).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use conv_rules_legacy::translate::creatures::catalog::{LegacyCreatureGame, StableFormKey};
use conv_rules_legacy::translate::creatures::source_idles::source_idle_event;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::bridge_sounds;
use super::source::*;

pub const ROOT: &str = "F4SE/Plugins/FusionFramework/AnimationBridge";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    pub plugin: String,
    pub creatures: Vec<Creature>,
    /// `Sound: <EditorID>` text keys → SNDR form keys.
    #[serde(default)]
    pub sounds: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Creature {
    pub race: String,
    pub clip_root: String,
    /// `kf` or `b21clip`.
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reach: Option<f32>,
    /// Empty: the bridge never head-tracks this creature (no bone has an empty name).
    pub head_bone: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub look_at: Vec<LookBone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_limit: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_threshold: Option<f32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ragdoll_graph: bool,
    /// The flyer's ground-only twin RACE the bridge swaps to on landing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ground_race: Option<String>,
    pub clips: Vec<Clip>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rests: Vec<Rest>,
    /// FNV/FO3 `talking.kf` under `clip_root`: the mouth's closed→open pose, scrubbed by the voice's lip-open amount.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub talk: String,
    /// Sound slot (`Left`, `Attack`, ...) → SNDR form keys; the runtime picks one at random.
    #[serde(default)]
    pub sounds: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actors: Vec<Actor>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LookBone {
    pub bone: String,
    pub forward: [f32; 3],
    /// Degrees.
    pub limit: f32,
    pub on_gain: f32,
    pub off_gain: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clip {
    pub file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sequence: String,
    pub role: String,
    pub set: String,
    pub variant: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub attack_event: String,
    /// With an empty `file`: the runtime's synthetic hold-pose clip (keeps the pose, fires once).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold_pose: bool,
}

/// The pose an actor linked to this furniture keeps until it wakes. Not clip rows: an older framework would play them as fidgets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rest {
    pub furniture: String,
    pub idle: String,
    pub exit: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Actor {
    pub npc: String,
    #[serde(default)]
    pub clips: Vec<Clip>,
    #[serde(default)]
    pub sounds: BTreeMap<String, Vec<String>>,
}

/// `ObjectID:Plugin` (this catalog's own spelling, unlike the Tales `Plugin:ObjectID`).
pub fn form_key(plugin: &str, object_id: u32) -> String {
    format!("{object_id:06X}:{plugin}")
}

pub fn clip_root(plugin: &str, family: &str) -> String {
    format!("{ROOT}/{plugin}/creatures/{family}")
}

/// Folder of the retired B21_AnimationBridge.dll; a tree left there ships again with every deploy.
const RETIRED_ROOT: &str = "F4SE/Plugins/B21_AnimationBridge";

/// Removes the plugin's catalog and clip tree (and the retired pre-fold tree); call before writing clips for a new run.
pub fn reset(output_mod: &Path, plugin: &str) {
    let _ = std::fs::remove_dir_all(output_mod.join(ROOT).join(plugin));
    let _ = std::fs::remove_file(catalog_path(output_mod, plugin));
    let _ = std::fs::remove_dir_all(output_mod.join(RETIRED_ROOT));
}

fn catalog_path(output_mod: &Path, plugin: &str) -> PathBuf {
    output_mod.join(ROOT).join(format!("{plugin}.json"))
}

/// `None` when the catalog has no creatures.
pub fn write_catalog(output_mod: &Path, catalog: &Catalog) -> Result<Option<PathBuf>> {
    if catalog.creatures.is_empty() {
        return Ok(None);
    }
    let target = catalog_path(output_mod, &catalog.plugin);
    crate::util::named_fs::create_dir_all(target.parent().unwrap())?;
    let value = serde_json::to_value(catalog).map_err(|error| CatalogError::Invalid(error.to_string()))?;
    crate::util::named_fs::write(&target, dumps_indent1(&value) + "\n")?;
    Ok(Some(target))
}

pub(crate) fn dumps_indent1(value: &Value) -> String {
    let mut out = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
    value.serialize(&mut serializer).expect("a Value serializes");
    String::from_utf8(out).expect("JSON is UTF-8")
}


const SETS: [&str; 11] = ["swimmt", "h2h", "1hp", "1hm", "1gt", "2ha", "2hh", "2hl", "2hm", "2hr", "mt"];
const RANGED_SETS: [&str; 5] = ["1hp", "2ha", "2hh", "2hl", "2hr"];

fn locomotion_role(group: &str) -> Option<&'static str> {
    Some(match group {
        "idle" => "idle",
        "forward" | "foward" => "walk",
        "fastforward" => "run",
        "backward" | "fastbackward" => "backward",
        "left" | "fastleft" => "strafe_left",
        "right" | "fastright" => "strafe_right",
        "turnleft" => "turn_left",
        "turnright" => "turn_right",
        "equip" => "equip",
        "unequip" => "unequip",
        "aim" | "aimup" | "aimdown" => "aim",
        "recoil" => "recoil",
        "jumpstart" => "jump",
        "jumpland" => "land",
        _ => return None,
    })
}

/// (role, set, variant) of an FNV/FO3 anim-group KF path relative to the creature folder; None without a bridge role.
pub fn classify_kf(relative: &str) -> Option<(&'static str, &'static str, &'static str)> {
    let relative = relative.replace('\\', "/").to_ascii_lowercase();
    let (folders, file) = relative.rsplit_once('/').unwrap_or(("", &relative));
    let stem = file.strip_suffix(".kf").unwrap_or(file);
    let hurt = stem.ends_with("_hurt") || folders.split('/').any(|part| part == "hurt");
    let variant = if hurt { "hurt" } else { "normal" };
    let stem = stem.strip_suffix("_hurt").unwrap_or(stem);
    if let Some(rest) = stem.strip_prefix("specialidle_") {
        let role = if rest.starts_with("getup") {
            "getup"
        } else if rest.starts_with("hit") {
            "hit_react"
        } else {
            "special_idle"
        };
        return Some((role, "default", variant));
    }
    if stem.starts_with("death") || stem.starts_with("mtdeath") {
        return Some(("death", "default", variant));
    }
    let oblivion_set = [("handtohand", "h2h"), ("onehand", "1hm"), ("twohand", "2hm"), ("swim", "swimmt")]
        .into_iter().find_map(|(prefix, set)| stem.strip_prefix(prefix).map(|group| (set, group)));
    let (set, group) = SETS
        .iter()
        .find_map(|set| stem.strip_prefix(set).map(|group| (*set, group)))
        .or(oblivion_set)
        .unwrap_or(("default", stem));
    let role = if group.starts_with("attack") {
        if group.contains("power") {
            "power_attack"
        } else if RANGED_SETS.contains(&set) {
            "attack_ranged"
        } else {
            "attack"
        }
    } else if group.starts_with("block") {
        "block"
    } else if group.starts_with("stagger") {
        "stagger"
    } else if group.starts_with("reload") {
        "reload"
    } else {
        locomotion_role(group.trim_end_matches(['_', 'a', 'b']))?
    };
    Some((role, set, variant))
}

fn first_field<'a>(fields: &'a [Value], name: &str) -> Option<&'a Value> {
    fields.iter().find_map(|field| field.get(name))
}

/// The converted skeleton path (`actors/fnvfo3creature_<hash>/<source skeleton>`) of a creature RACE
/// with no behaviour project, lowercased with `/`.
pub fn graphless_skeleton(fields: &[Value]) -> Option<(String, String)> {
    let skeleton = Regex::new(r"(?i)^actors[\\/]fnvfo3creature_([0-9a-f]{16})[\\/](.+[\\/]skeleton[^\\/]*\.nif)$").unwrap();
    let model = first_field(fields, "MaleSkeletalModel").and_then(Value::as_str).unwrap_or_default();
    let captures = skeleton.captures(model)?;
    let graph = first_field(fields, "BodyDatas")
        .and_then(Value::as_array)
        .and_then(|bodies| bodies.first())
        .and_then(|body| body.get("MODL"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !graph.trim().is_empty() {
        return None;
    }
    Some((captures[1].to_lowercase(), captures[2].replace('\\', "/").to_lowercase()))
}

/// `fnv` or `fo3`: the source game whose family id (`<game>|<skeleton>`, see
/// `conv_rules_legacy::canonical_fnv_fo3_family_id`) hashes to the converted namespace.
pub fn family_game(namespace_hash: &str, skeleton: &str) -> Option<&'static str> {
    ["fnv", "fo3", "oblivion"].into_iter().find(|game| {
        blake3::hash(format!("{game}|{skeleton}").as_bytes()).to_hex().starts_with(namespace_hash)
    })
}

/// `<root>/<game alias>/Meshes/<folder>` or `<root>/Meshes/<folder>` (a user mod's own creatures, e.g. The
/// Frontier's), with the merged-run parent fallback of `legacy_namespaced_source_data_root`.
pub fn find_source_folder(game: &str, folder: &str, roots: &[PathBuf]) -> Option<PathBuf> {
    let aliases: &[&str] = match game { "fnv" => &["fnv", "falloutnv"], "oblivion" => &["oblivion"], _ => &["fo3", "fallout3"] };
    if game == "oblivion" {
        if let Some(path) = roots.iter().map(|root| root.join("Meshes").join(folder)).find(|path| source_vfs::is_dir(&path)) {
            return Some(path);
        }
    }
    roots
        .iter()
        .flat_map(|root| [Some(root.as_path()), root.parent()])
        .flatten()
        .flat_map(|root| aliases.iter().map(move |alias| root.join(alias)).chain([root.to_path_buf()]))
        .map(|root| folder.split('/').fold(root.join("Meshes"), |path, part| path.join(part)))
        .find(|path| source_vfs::is_dir(&path))
}

fn stage_kf_clips(folder: &Path, output_mod: &Path, clip_root: &str, game: &str) -> Result<Vec<Clip>> {
    let mut found: Vec<PathBuf> = source_vfs::walk_files(folder)
        .into_iter()
        .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("kf")))
        .collect();
    found.sort();
    let mut clips = Vec::new();
    for path in found {
        let relative = path.strip_prefix(folder).unwrap().to_string_lossy().replace('\\', "/");
        let Some((role, set, variant)) = classify_kf(&relative) else { continue };
        stage_kf(&path, &output_mod.join(clip_root).join(&relative), game)?;
        clips.push(Clip { file: relative, role: role.into(), set: set.into(), variant: variant.into(), ..Clip::default() });
    }
    Ok(clips)
}

fn stage_kf(path: &Path, destination: &Path, game: &str) -> Result<()> {
    crate::util::named_fs::create_dir_all(destination.parent().unwrap())?;
    if game == "oblivion" {
        let bytes = conversion_native::phase::animations::bridge_kf::convert(&crate::util::named_fs::source::read(path)?, &path.to_string_lossy())
            .map_err(|error| CatalogError::Invalid(format!("{}: {error}", path.display())))?;
        crate::util::named_fs::write(destination, bytes)?;
    } else {
        crate::util::named_fs::source::copy(path, destination)?;
    }
    Ok(())
}

/// (game, source KF: Meshes-relative, lowercase, `/`) → the `ENAM` events of the converted IDLEs that play that KF.
pub type SourceIdles = BTreeMap<(String, String), Vec<String>>;

fn subrecord_text(subs: &bridge_sounds::Subrecords, sig: &str) -> Option<String> {
    bridge_sounds::first(subs, sig).map(bridge_sounds::zstring)
}

/// Lowercased: the engine matches anim events without case.
pub fn converted_idle_events(handle: &Plugin) -> Result<BTreeSet<String>> {
    let mut events = BTreeSet::new();
    for row in handle.search("*", "IDLE", false)? {
        events.extend(subrecord_text(&handle.subrecords(row.raw_id)?, "ENAM").map(|event| event.to_ascii_lowercase()));
    }
    Ok(events)
}

/// Every source IDLE's `MODL`, under the game whose `source_idle_event` the converted plugin holds as an `ENAM` (the converter
/// names a creature IDLE's event after its rig's game, so the converted event decides which game it was).
pub fn source_idles(handle: &Plugin, sources: &[Plugin]) -> Result<SourceIdles> {
    let converted = converted_idle_events(handle)?;
    // A later plugin's override wins.
    let mut models = BTreeMap::<(String, u32), (String, String)>::new();
    for source in sources {
        let masters = source.masters()?;
        for row in source.search("*", "IDLE", false)? {
            let Some(model) = subrecord_text(&source.subrecords(row.raw_id)?, "MODL") else { continue };
            let plugin = masters.get((row.raw_id >> 24) as usize).unwrap_or(&source.file_name).clone();
            models.insert((plugin.to_ascii_lowercase(), row.raw_id & 0xFF_FFFF), (plugin, model));
        }
    }
    let mut idles = SourceIdles::new();
    for ((_, local), (plugin, model)) in models {
        let model = model.replace('\\', "/").to_ascii_lowercase();
        let model = model.strip_prefix("meshes/").unwrap_or(&model);
        for (name, game) in [("fnv", LegacyCreatureGame::Fnv), ("fo3", LegacyCreatureGame::Fo3), ("oblivion", LegacyCreatureGame::Oblivion)] {
            let event = source_idle_event(game, &StableFormKey { local, plugin: plugin.clone() });
            if converted.contains(&event.to_ascii_lowercase()) {
                idles.entry((name.into(), model.into())).or_default().push(event);
            }
        }
    }
    Ok(idles)
}

/// One entry per event for each special-idle clip a converted IDLE plays (`Animator::Request` matches `attack_event`), so the
/// bridge plays the IDLE a script, scene or package names; other clips as they are. `folder`: the family's Meshes-relative folder.
fn tag_idle_events(clips: Vec<Clip>, game: &str, folder: &str, idles: &SourceIdles) -> Vec<Clip> {
    clips
        .into_iter()
        .flat_map(|clip| {
            let key = (game.to_string(), format!("{folder}/{}", clip.file.to_ascii_lowercase()));
            match idles.get(&key).filter(|_| clip.role == "special_idle") {
                Some(events) => events.iter().map(|event| Clip { attack_event: event.clone(), ..clip.clone() }).collect(),
                None => vec![clip],
            }
        })
        .collect()
}

/// Empty when the family has no `talking.kf`.
fn stage_talk_clip(folder: &Path, output_mod: &Path, clip_root: &str, game: &str) -> Result<String> {
    const TALK: &str = "talking.kf";
    let source = folder.join(TALK);
    if !source_vfs::is_file(&source) {
        return Ok(String::new());
    }
    stage_kf(&source, &output_mod.join(clip_root).join(TALK), game)?;
    Ok(TALK.into())
}

pub struct FnvRace {
    pub object_id: u32,
    pub fields: Vec<Value>,
    /// Unarmed WEAP `Data.Reach` (the source CREA attack reach / 100), when the race has one.
    pub unarmed_reach: Option<f32>,
}

/// A race whose source folder is missing or has no idle clip is left out.
pub fn fnv_creatures(plugin: &str, races: &[FnvRace], source_roots: &[PathBuf], output_mod: &Path, idles: &SourceIdles) -> Result<Vec<Creature>> {
    let mut creatures = Vec::new();
    let mut staged = BTreeMap::<String, (Vec<Clip>, bool, String)>::new();
    for race in races {
        let Some((hash, skeleton)) = graphless_skeleton(&race.fields) else { continue };
        let Some(game) = family_game(&hash, &skeleton) else { continue };
        let (folder, skeleton_file) = skeleton.rsplit_once('/').unwrap_or(("", &skeleton));
        let folder = folder.to_string();
        let family = folder.rsplit('/').next().unwrap_or_default();
        let root = clip_root(plugin, &format!("{game}_{family}_{}", &hash[..8]));
        let (clips, head_tracks, talk) = match staged.get(&root) {
            Some(staged) => staged.clone(),
            None => {
                let Some(source) = find_source_folder(game, &folder, source_roots) else { continue };
                let clips = tag_idle_events(stage_kf_clips(&source, output_mod, &root, game)?, game, &folder, idles);
                let head_tracks = game == "oblivion" || skeleton_head_tracks(&source.join(skeleton_file));
                let talk = stage_talk_clip(&source, output_mod, &root, game)?;
                staged.insert(root.clone(), (clips.clone(), head_tracks, talk.clone()));
                (clips, head_tracks, talk)
            }
        };
        if !clips.iter().any(|clip| clip.role == "idle") {
            continue;
        }
        let mut clips = clips;
        if has_clipless_ranged(&race.fields) {
            clips.push(Clip { role: "attack_ranged".into(), set: "default".into(), variant: "normal".into(), hold_pose: true, ..Clip::default() });
        }
        creatures.push(Creature {
            race: form_key(plugin, race.object_id),
            clip_root: root,
            format: "kf".into(),
            reach: race.unarmed_reach.filter(|reach| *reach > 0.0).map(|reach| (reach * 100.0).round()),
            head_bone: match (head_tracks, game == "oblivion" && family == "horse") {
                (false, _) => "",
                (true, true) => "Bip02 Head",
                (true, false) => "Bip01 Head",
            }
            .into(),
            clips,
            talk,
            ..Creature::default()
        });
    }
    Ok(creatures)
}

/// Head tracking is opt-in per skeleton: a `HeadTrack` NiFloatExtraData (on `Bip01 Head`) that the KFs' HeadTrack
/// controller drives. Skeletons without it (protectrons, robobrains, dogs) get no head bone. An unreadable skeleton
/// keeps head tracking.
fn skeleton_head_tracks(path: &Path) -> bool {
    let Ok(nif) = nif_core_native::model::NifFile::load(path) else { return true };
    nif.blocks.iter().any(|block| {
        block.type_name == "NiFloatExtraData"
            && matches!(block.get_field("Name"), Some(nif_core_native::model::NifValue::String(name)) if name == "HeadTrack")
    })
}

/// The race carries a converter `projectile_fnvfo3_clipless_NN` attack (ATKE): a gun the source fires without a clip.
fn has_clipless_ranged(fields: &[Value]) -> bool {
    fn walk(value: &Value) -> bool {
        match value {
            Value::String(text) => text.to_ascii_lowercase().starts_with("projectile_fnvfo3_clipless_"),
            Value::Array(items) => items.iter().any(walk),
            Value::Object(map) => map.values().any(walk),
            _ => false,
        }
    }
    fields.iter().any(walk)
}

fn weapon_reach(handle: &Plugin, race_raw_id: u32, fields: &[Value]) -> Result<Option<f32>> {
    let Some(reference) = first_field(fields, "UnarmedWeapon").and_then(|value| value.get("reference")) else {
        return Ok(None);
    };
    let same_plugin = reference.get("plugin").and_then(Value::as_str).is_some_and(|name| name.eq_ignore_ascii_case(&handle.file_name));
    let object_id = reference.get("object_id").and_then(Value::as_str).and_then(|id| u32::from_str_radix(id, 16).ok());
    let Some(object_id) = object_id.filter(|_| same_plugin) else {
        return Ok(None);
    };
    let Some(weapon) = handle.inspect((race_raw_id & 0xFF00_0000) | object_id)? else { return Ok(None) };
    let fields = weapon["record"]["fields"].as_array().cloned().unwrap_or_default();
    Ok(first_field(&fields, "Data").and_then(|data| data.get("Reach")).and_then(Value::as_f64).map(|reach| reach as f32))
}

/// The source object id a creature-corpus NPC_ is named after: `<prefix>_Creature_<game>_<id>[_T<id>]_Npc` carries
/// no source EditorID.
fn corpus_source_object_id(editor_id: &str) -> Option<u32> {
    let (_, rest) = editor_id.split_once("_Creature_")?;
    let (_, rest) = rest.split_once('_')?;
    rest.get(..6).filter(|_| rest.len() == 6 || rest[6..].starts_with('_')).and_then(|hex| u32::from_str_radix(hex, 16).ok())
}

/// The source object id of a Skyrim creature NPC_ named `<prefix><EditorID>_<id>` (`_R<race id>` after it on a race clone,
/// `skyrimse_fo4_runtime::creature_live::projected_editor_id`).
fn projected_source_object_id(editor_id: &str) -> Option<u32> {
    projected_parts(editor_id).map(|(_, id)| id)
}

/// The source EditorID in a projected name. A DLC record's `<id>` is its merged-run id (Dragonborn's
/// DLC2DetectionTarget 019617 projects as `_44E617`), which no source plugin holds, so only its name finds it.
fn projected_source_editor_id(editor_id: &str) -> Option<&str> {
    projected_parts(editor_id).and_then(|(stem, _)| stem.split_once('_')).map(|(_, source)| source)
}

fn projected_parts(editor_id: &str) -> Option<(&str, u32)> {
    let hex = |id: &str| (id.len() == 6).then(|| u32::from_str_radix(id, 16).ok()).flatten();
    let name = editor_id.rsplit_once("_R").filter(|(_, race)| hex(race).is_some()).map_or(editor_id, |(name, _)| name);
    name.rsplit_once('_').and_then(|(stem, id)| Some((stem, hex(id)?)))
}

fn projects(editor_id: &str, source_editor_id: &str, object_id: u32) -> bool {
    let stem: String = source_editor_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    editor_id.contains(&format!("{}_{object_id:06X}", stem.trim_start_matches('_')))
}

/// Slot → SNDR form keys from the source CREA/NPC_ (found by EditorID in `sources`, or by the object id a corpus or a
/// projected Skyrim name carries), through the converted SNDRs (`sndrs`: EditorID → form key; the SOUN rule keeps the EditorID).
fn source_slots(sources: &[Plugin], editor_id: &str, skyrim: bool, sndrs: &BTreeMap<String, String>) -> Result<BTreeMap<String, Vec<String>>> {
    for source in sources {
        let get = bridge_sounds::load_order_records(source, sources)?;
        let own_index = source.masters()?.len() as u32;
        let named = |object_id: u32| get((own_index << 24) | object_id).and_then(|subs| bridge_sounds::editor_id(&subs));
        let source_editor_id = corpus_source_object_id(editor_id)
            .and_then(named)
            .or_else(|| projected_source_object_id(editor_id).and_then(|id| named(id).filter(|name| projects(editor_id, name, id))))
            .or_else(|| skyrim.then(|| projected_source_editor_id(editor_id)).flatten().map(str::to_owned))
            .unwrap_or_else(|| editor_id.to_owned());
        let Some(row) = source.search_any(&source_editor_id, &["CREA", "NPC_"], true)?.into_iter().find(|row| row.editor_id == source_editor_id) else {
            continue;
        };
        let slots = bridge_sounds::creature_slots(&get, row.raw_id, skyrim);
        return Ok(slots
            .into_iter()
            .map(|(slot, eids)| (slot, eids.iter().filter_map(|eid| sndrs.get(eid).cloned()).collect::<Vec<_>>()))
            .filter(|(_, keys)| !keys.is_empty())
            .collect());
    }
    Ok(BTreeMap::new())
}

/// Converted race object id → the EditorID of its first NPC_ (by form id) that has its own traits, else its first NPC_.
/// A traits-template NPC's race and skin are placeholders (Dragonborn's bear-race predator template says FoxRace).
pub fn race_npcs(handle: &Plugin) -> Result<BTreeMap<u32, String>> {
    let mut npcs = BTreeMap::<u32, (bool, String)>::new();
    let mut rows = handle.search("*", "NPC_", false)?;
    rows.sort_by_key(|row| row.raw_id);
    for row in rows.into_iter().filter(|row| !row.editor_id.is_empty()) {
        let subs = handle.subrecords(row.raw_id)?;
        let field = |sig: &str| subs.iter().find(|(name, _)| name == sig).map(|(_, data)| data.as_slice());
        let race = field("RNAM").and_then(|d| d.get(..4)).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let uses_template_traits = field("TPLT").is_some()
            && field("ACBS").and_then(|acbs| acbs.get(ACBS_TEMPLATE_FLAGS..ACBS_TEMPLATE_FLAGS + 2)).is_some_and(|f| f[0] & USE_TRAITS != 0);
        if let Some(race) = race {
            let entry = npcs.entry(race & 0xFF_FFFF).or_insert((uses_template_traits, row.editor_id.clone()));
            if entry.0 && !uses_template_traits {
                *entry = (false, row.editor_id);
            }
        }
    }
    Ok(npcs.into_iter().map(|(race, (_, npc))| (race, npc)).collect())
}

/// FO4 `ACBS`: flags u32, XP offset, level, calc min/max, disposition (i16/u16 each), then the template flags.
const ACBS_TEMPLATE_FLAGS: usize = 14;
const USE_TRAITS: u8 = 0x01;

pub fn fill_creature_sounds(
    creatures: &mut [Creature],
    npcs: &BTreeMap<u32, String>,
    sources: &[Plugin],
    skyrim: bool,
    sndrs: &BTreeMap<String, String>,
) -> Result<()> {
    for creature in creatures {
        let race = creature.race.split_once(':').and_then(|(id, _)| u32::from_str_radix(id, 16).ok());
        if let Some(npc) = race.and_then(|race| npcs.get(&race)) {
            creature.sounds = source_slots(sources, npc, skyrim, sndrs)?;
        }
    }
    Ok(())
}

/// Converted race object id → each of its NPC_s as (raw id, EditorID), by form id.
fn race_npc_rows(handle: &Plugin) -> Result<BTreeMap<u32, Vec<(u32, String)>>> {
    let mut npcs = BTreeMap::<u32, Vec<(u32, String)>>::new();
    let mut rows = handle.search("*", "NPC_", false)?;
    rows.sort_by_key(|row| row.raw_id);
    for row in rows.into_iter().filter(|row| !row.editor_id.is_empty()) {
        if let Some(race) = own_form(handle, row.raw_id, "RNAM")? {
            npcs.entry(race & 0xFF_FFFF).or_default().push((row.raw_id, row.editor_id));
        }
    }
    Ok(npcs)
}

/// The first `signature` FormID of `raw_id`, as a raw id in the same file.
fn own_form(handle: &Plugin, raw_id: u32, signature: &str) -> Result<Option<u32>> {
    Ok(handle.subrecords(raw_id)?.into_iter().find(|(sig, _)| sig == signature)
        .and_then(|(_, data)| data.get(..4).map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap())))
        .map(|id| (raw_id & 0xFF00_0000) | (id & 0xFF_FFFF)))
}

/// `fnv`/`fo3` of an NPC_'s own converted body (WNAM skin → ARMA → MOD2 under `actors/fnvfo3creature_<hash>/`).
fn npc_body_game(handle: &Plugin, npc_raw_id: u32, skeleton: &str) -> Result<Option<&'static str>> {
    let Some(skin) = own_form(handle, npc_raw_id, "WNAM")? else { return Ok(None) };
    let Some(addon) = own_form(handle, skin, "MODL")? else { return Ok(None) };
    let model = handle.subrecords(addon)?.into_iter().find(|(sig, _)| sig == "MOD2")
        .map(|(_, data)| String::from_utf8_lossy(&data).trim_end_matches('\0').to_ascii_lowercase());
    let hash = model.as_deref().and_then(|path| path.replace('/', "\\").strip_prefix("actors\\fnvfo3creature_").and_then(|rest| rest.get(..16)).map(str::to_string));
    Ok(hash.and_then(|hash| family_game(&hash, skeleton)))
}

/// Moves `creature` to the shared `<plugin>/creatures` clip root so actor clips can name another family folder.
fn rebase_clip_root(creature: &mut Creature, parent: &str) {
    let Some(sub) = creature.clip_root.strip_prefix(parent).map(|sub| sub.trim_start_matches('/').to_string()) else { return };
    if sub.is_empty() {
        return;
    }
    for clip in creature.clips.iter_mut().chain(creature.actors.iter_mut().flat_map(|actor| actor.clips.iter_mut())).filter(|clip| !clip.file.is_empty()) {
        clip.file = format!("{sub}/{}", clip.file);
    }
    if !creature.talk.is_empty() {
        creature.talk = format!("{sub}/{}", creature.talk);
    }
    creature.clip_root = parent.to_string();
}

/// One RACE serves a whole FNV/FO3 creature family (FO4's DeathclawRace split), so each NPC_ whose source sounds differ
/// from the race's first NPC, or whose body comes from the other game than the race skeleton (an FO3 deathclaw on the
/// FNV-skeleton race), gets an `actors` override with its own sounds and that game's clips.
pub fn fill_fnv_actor_overrides(
    creatures: &mut [Creature],
    races: &[FnvRace],
    handle: &Plugin,
    sources: &[Plugin],
    sndrs: &BTreeMap<String, String>,
    source_roots: &[PathBuf],
    output_mod: &Path,
    idles: &SourceIdles,
) -> Result<()> {
    let plugin = handle.file_name.clone();
    let parent = format!("{ROOT}/{plugin}/creatures");
    let npcs = race_npc_rows(handle)?;
    let mut staged = BTreeMap::<String, Vec<Clip>>::new();
    for creature in creatures {
        let race_id = creature.race.split_once(':').and_then(|(id, _)| u32::from_str_radix(id, 16).ok());
        let Some(race) = race_id.and_then(|id| races.iter().find(|race| race.object_id == id)) else { continue };
        let Some((hash, skeleton)) = graphless_skeleton(&race.fields) else { continue };
        let race_game = family_game(&hash, &skeleton);
        let folder = skeleton.rsplit_once('/').map_or("", |(folder, _)| folder).to_string();
        let family = folder.rsplit('/').next().unwrap_or_default().to_string();
        for (raw_id, editor_id) in npcs.get(&race.object_id).into_iter().flatten() {
            let sounds = source_slots(sources, editor_id, false, sndrs)?;
            let sounds = if sounds == creature.sounds { BTreeMap::new() } else { sounds };
            let mut clips = Vec::new();
            if let Some(game) = npc_body_game(handle, *raw_id, &skeleton)?.filter(|game| Some(*game) != race_game) {
                let game_hash = blake3::hash(format!("{game}|{skeleton}").as_bytes()).to_hex().to_string();
                let sub = format!("{game}_{family}_{}", &game_hash[..8]);
                let own = match staged.get(&sub) {
                    Some(clips) => clips.clone(),
                    None => {
                        let clips = match find_source_folder(game, &folder, source_roots) {
                            Some(source) => tag_idle_events(stage_kf_clips(&source, output_mod, &format!("{parent}/{sub}"), game)?, game, &folder, idles),
                            None => Vec::new(),
                        };
                        staged.insert(sub.clone(), clips.clone());
                        clips
                    }
                };
                if own.iter().any(|clip| clip.role == "idle") {
                    rebase_clip_root(creature, &parent);
                    clips = own.into_iter().map(|clip| Clip { file: format!("{sub}/{}", clip.file), ..clip }).collect();
                }
            }
            if !sounds.is_empty() || !clips.is_empty() {
                creature.actors.push(Actor { npc: form_key(&plugin, raw_id & 0xFF_FFFF), clips, sounds });
            }
        }
    }
    Ok(())
}

/// EditorID → form key of every converted SNDR, and of every converted SOUN's own `SDSC` SNDR: Skyrim keeps its SOUNs, and
/// its clips' `SoundPlay.<EditorID>` keys name a SOUN as often as a SNDR (`NPCDragonAttackBite` plays `NPCDragonAttackBiteSD`).
pub fn sndr_keys(handle: &Plugin) -> Result<BTreeMap<String, String>> {
    let mut keys: BTreeMap<String, String> = handle
        .search("*", "SNDR", false)?
        .into_iter()
        .filter(|row| !row.editor_id.is_empty())
        .map(|row| (row.editor_id, form_key(&handle.file_name, row.raw_id & 0xFF_FFFF)))
        .collect();
    let own = handle.masters()?.len() as u32;
    for row in handle.search("*", "SOUN", false)?.into_iter().filter(|row| !row.editor_id.is_empty()) {
        let sndr = handle.subrecords(row.raw_id)?.into_iter().find(|(sig, _)| sig == "SDSC")
            .and_then(|(_, data)| data.get(..4).map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap())));
        // Own SNDRs only: the bridge's sound staging copies the audio of this plugin's SNDRs.
        if let Some(sndr) = sndr.filter(|sndr| sndr >> 24 == own) {
            keys.entry(row.editor_id).or_insert_with(|| form_key(&handle.file_name, sndr & 0xFF_FFFF));
        }
    }
    Ok(keys)
}

/// Also fills the converted folder SNDRs' audio (`bridge_sounds::stage_legacy_sound_folders`); returns the folders with no source.
pub fn emit_from_plugin(handle: &Plugin, output_mod: &Path, source_roots: &[PathBuf], sources: &[Plugin], copy_sounds: bool) -> Result<(Option<Catalog>, Vec<String>)> {
    let plugin = handle.file_name.clone();
    reset(output_mod, &plugin);
    let missing_folders = if copy_sounds { bridge_sounds::stage_legacy_sound_folders(handle, output_mod, source_roots)?.1 } else { Vec::new() };
    let mut races = Vec::new();
    for row in handle.search("*", "RACE", false)? {
        let Some(inspected) = handle.inspect(row.raw_id)? else { continue };
        let fields = inspected["record"]["fields"].as_array().cloned().unwrap_or_default();
        if graphless_skeleton(&fields).is_none() {
            continue;
        }
        let unarmed_reach = weapon_reach(handle, row.raw_id, &fields)?;
        races.push(FnvRace { object_id: row.raw_id & 0xFF_FFFF, fields, unarmed_reach });
    }
    let idles = source_idles(handle, sources)?;
    let mut creatures = fnv_creatures(&plugin, &races, source_roots, output_mod, &idles)?;
    if creatures.is_empty() {
        return Ok((None, missing_folders));
    }
    let sounds = sndr_keys(handle)?;
    fill_creature_sounds(&mut creatures, &race_npcs(handle)?, sources, false, &sounds)?;
    fill_fnv_actor_overrides(&mut creatures, &races, handle, sources, &sounds, source_roots, output_mod, &idles)?;
    let catalog = Catalog { plugin, creatures, sounds };
    write_catalog(output_mod, &catalog)?;
    Ok((Some(catalog), missing_folders))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ROLES: &[&str] = &[
        "idle", "walk", "run", "backward", "strafe_left", "strafe_right", "turn_left", "turn_right", "attack",
        "power_attack", "attack_ranged", "block", "recoil", "stagger", "hit_react", "death", "knockdown", "getup",
        "special_idle", "equip", "unequip", "jump", "land", "takeoff", "hover", "cast", "shout", "aim", "reload", "dodge", "sprint", "mount", "dismount",
    ];
    const CONTRACT_SETS: &[&str] = &["mt", "h2h", "1hp", "1hm", "1gt", "2ha", "2hh", "2hl", "2hm", "2hr", "swimmt", "default"];
    const VARIANTS: &[&str] = &["normal", "hurt", "swim", "fly"];

    fn skeleton(game: &str, source: &str) -> String {
        let hash = blake3::hash(format!("{game}|{source}").as_bytes()).to_hex();
        format!("Actors\\FnvFo3Creature_{}\\{}", &hash[..16], source.replace('/', "\\"))
    }

    fn race(skeleton: &str, graph: &str) -> Vec<Value> {
        vec![json!({"MaleSkeletalModel": skeleton}), json!({"BodyDatas": [{"MODL": graph}, {"MODL": graph}]})]
    }

    fn form_key_ok(value: &str) -> bool {
        value.split_once(':').is_some_and(|(id, plugin)| {
            !plugin.is_empty() && u32::from_str_radix(id, 16).is_ok_and(|id| id <= 0xFF_FFFF)
        })
    }

    fn relative_ok(path: &str) -> bool {
        !path.is_empty() && !path.starts_with('/') && !path.contains(':') && !path.split(['/', '\\']).any(|part| part == "..")
    }

    /// The checks `Catalog.cpp` `Parse` applies; panics on the first violation.
    fn assert_parses_under_contract(text: &str) {
        let json: Value = serde_json::from_str(text).unwrap();
        assert!(json["plugin"].is_string());
        for creature in json["creatures"].as_array().unwrap() {
            assert!(form_key_ok(creature["race"].as_str().unwrap()));
            assert!(relative_ok(creature["clip_root"].as_str().unwrap()));
            assert!(["kf", "b21clip"].contains(&creature["format"].as_str().unwrap_or("kf")));
            if let Some(reach) = creature.get("reach") {
                assert!(reach.as_f64().unwrap() > 0.0);
            }
            for bone in creature.get("look_at").and_then(Value::as_array).into_iter().flatten() {
                assert!(bone["bone"].is_string() && bone["limit"].as_f64().unwrap() > 0.0);
                assert_eq!(bone["forward"].as_array().unwrap().len(), 3);
            }
            for clip in creature["clips"].as_array().unwrap() {
                let file = clip["file"].as_str().unwrap();
                assert!(relative_ok(file) || (file.is_empty() && clip["hold_pose"] == true));
                assert!(ROLES.contains(&clip["role"].as_str().unwrap()));
                assert!(CONTRACT_SETS.contains(&clip["set"].as_str().unwrap_or("default")));
                assert!(VARIANTS.contains(&clip["variant"].as_str().unwrap_or("normal")));
            }
            for key in creature["sounds"].as_object().into_iter().flat_map(|sounds| sounds.values()) {
                assert!(form_key_ok(key.as_str().unwrap()));
            }
        }
        for key in json["sounds"].as_object().into_iter().flat_map(|sounds| sounds.values()) {
            assert!(form_key_ok(key.as_str().unwrap()));
        }
    }

    #[test]
    fn special_idles_carry_the_events_of_the_idles_that_play_them() {
        // FO3.esm's converted CutCake (09E687) has this ENAM; Mister Gutsy's SpecialIdle_CutCake.kf is its MODL.
        let cut_cake = source_idle_event(LegacyCreatureGame::Fo3, &StableFormKey { local: 0x09E687, plugin: "Fallout3.esm".into() });
        assert_eq!(cut_cake, "B21_SourceIdle_6423cce3fcd87fc4f2077124");
        let idles = SourceIdles::from([(("fo3".into(), "creatures/mistergutsy/idleanims/specialidle_cutcake.kf".into()), vec![cut_cake, "B21_SourceIdle_b".into()])]);
        let clip = |file: &str, role: &str| Clip { file: file.into(), role: role.into(), set: "default".into(), variant: "normal".into(), ..Clip::default() };
        let clips = vec![clip("IdleAnims/SpecialIdle_CutCake.kf", "special_idle"), clip("idleanims/specialidle_wave.kf", "special_idle"), clip("mtidle.kf", "idle")];

        let tagged = tag_idle_events(clips.clone(), "fo3", "creatures/mistergutsy", &idles);

        let events: Vec<_> = tagged.iter().map(|clip| (clip.file.as_str(), clip.attack_event.as_str())).collect();
        assert_eq!(events, [
            ("IdleAnims/SpecialIdle_CutCake.kf", "B21_SourceIdle_6423cce3fcd87fc4f2077124"),
            ("IdleAnims/SpecialIdle_CutCake.kf", "B21_SourceIdle_b"),
            ("idleanims/specialidle_wave.kf", ""),
            ("mtidle.kf", ""),
        ]);
        assert_eq!(tag_idle_events(clips.clone(), "fnv", "creatures/mistergutsy", &idles), clips);
    }

    #[test]
    fn classify_matches_the_staging_tool() {
        assert_eq!(classify_kf("locomotion/hurt/mtforward_hurt.kf"), Some(("walk", "mt", "hurt")));
        assert_eq!(classify_kf("locomotion/mtfoward.kf"), Some(("walk", "mt", "normal")));
        assert_eq!(classify_kf("h2hattackleft_a.kf"), Some(("attack", "h2h", "normal")));
        assert_eq!(classify_kf("h2hattackforwardpower.kf"), Some(("power_attack", "h2h", "normal")));
        assert_eq!(classify_kf("2hrattackleft.kf"), Some(("attack_ranged", "2hr", "normal")));
        assert_eq!(classify_kf("idleanims/specialidle_getupfacedown.kf"), Some(("getup", "default", "normal")));
        assert_eq!(classify_kf("idleanims/specialidle_hithead.kf"), Some(("hit_react", "default", "normal")));
        assert_eq!(classify_kf("mtidle.kf"), Some(("idle", "mt", "normal")));
        assert_eq!(classify_kf("2hraimup.kf"), Some(("aim", "2hr", "normal")));
        assert_eq!(classify_kf("2haaimdown.kf"), Some(("aim", "2ha", "normal")));
        assert_eq!(classify_kf("h2hholster.kf"), None);
        assert_eq!(classify_kf("swimmtforward.kf"), Some(("walk", "swimmt", "normal")));
        assert_eq!(classify_kf("swimforward.kf"), Some(("walk", "swimmt", "normal")));
        assert_eq!(classify_kf("handtohandattackforwardpower.kf"), Some(("power_attack", "h2h", "normal")));
        assert_eq!(classify_kf("onehandattackleft.kf"), Some(("attack", "1hm", "normal")));
        assert_eq!(classify_kf("twohandidle.kf"), Some(("idle", "2hm", "normal")));
    }

    #[test]
    fn only_graphless_converted_creatures_are_cataloged() {
        let deathclaw = skeleton("fnv", "creatures/deathclaw/skeleton.nif");
        let (hash, path) = graphless_skeleton(&race(&deathclaw, "")).unwrap();
        assert_eq!(path, "creatures/deathclaw/skeleton.nif");
        assert_eq!(family_game(&hash, &path), Some("fnv"));
        let mirelurk = skeleton("fo3", "creatures/mirelurk/skeleton.nif");
        let (hash, path) = graphless_skeleton(&race(&mirelurk, "")).unwrap();
        assert_eq!(family_game(&hash, &path), Some("fo3"));
        for variant in ["skeleton_roboscopion.nif", "skeleton2.nif", "skeletonevolved.nif", "skeleton_sonicbark.nif", "skeleton_low.nif"] {
            let source = format!("creatures/x/{variant}");
            let (hash, path) = graphless_skeleton(&race(&skeleton("fnv", &source), "")).unwrap();
            assert_eq!(family_game(&hash, &path), Some("fnv"), "{variant}");
        }
        assert_eq!(graphless_skeleton(&race(&deathclaw, "Actors\\FnvFo3Creature_380a\\x.hkx")), None);
        assert_eq!(graphless_skeleton(&race("Actors\\Deathclaw\\CharacterAssets\\skeleton.nif", "")), None);
    }

    #[test]
    fn user_mod_creatures_take_clips_from_the_mod_root_meshes() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_root = tmp.path().join("Master Build");
        let source = mod_root.join("meshes/thefrontier/creatures/chillingone");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("mtidle.kf"), b"idle").unwrap();
        let vanilla = tmp.path().join("extracted/fnv/Meshes/creatures/dog");
        std::fs::create_dir_all(&vanilla).unwrap();
        std::fs::write(vanilla.join("mtidle.kf"), b"vanilla").unwrap();
        std::fs::create_dir_all(mod_root.join("meshes/creatures/dog")).unwrap();
        let races = vec![
            FnvRace { object_id: 0x97A3EE, fields: race(&skeleton("fnv", "thefrontier/creatures/chillingone/skeleton.nif"), ""), unarmed_reach: None },
            FnvRace { object_id: 0x97A3EF, fields: race(&skeleton("fnv", "creatures/dog/skeleton.nif"), ""), unarmed_reach: None },
        ];
        let module = tmp.path().join("out");

        let creatures = fnv_creatures("The Frontier.esm", &races, &[tmp.path().join("extracted"), mod_root], &module, &SourceIdles::new()).unwrap();

        let races: Vec<_> = creatures.iter().map(|creature| creature.race.as_str()).collect();
        assert_eq!(races, ["97A3EE:The Frontier.esm", "97A3EF:The Frontier.esm"]);
        assert_eq!(source_vfs::read(module.join(&creatures[0].clip_root).join("mtidle.kf")).unwrap(), b"idle");
        assert_eq!(source_vfs::read(module.join(&creatures[1].clip_root).join("mtidle.kf")).unwrap(), b"vanilla");
    }

    #[test]
    fn catalog_copies_role_clips_and_parses_under_the_contract() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("extracted/fnv/Meshes/creatures/deathclaw");
        std::fs::create_dir_all(source.join("locomotion")).unwrap();
        std::fs::write(source.join("mtidle.kf"), b"idle").unwrap();
        std::fs::write(source.join("locomotion/mtfoward.kf"), b"walk").unwrap();
        std::fs::write(source.join("h2hholster.kf"), b"none").unwrap();
        std::fs::write(source.join("deathclaw.nif"), b"mesh").unwrap();
        let module = tmp.path().join("FNV_FO3");
        let deathclaw = skeleton("fnv", "creatures/deathclaw/skeleton.nif");
        let races = vec![
            FnvRace { object_id: 0x51D5ED, fields: race(&deathclaw, ""), unarmed_reach: Some(1.92) },
            FnvRace { object_id: 0x51D5EE, fields: race(&deathclaw, "x.hkx"), unarmed_reach: None },
            FnvRace { object_id: 0x51D5EF, fields: race(&skeleton("fnv", "creatures/gecko/skeleton.nif"), ""), unarmed_reach: None },
        ];
        let roots = [tmp.path().join("extracted/fnv/Meshes"), tmp.path().join("extracted")];

        let creatures = fnv_creatures("FalloutNV.esm", &races, &roots, &module, &SourceIdles::new()).unwrap();
        assert_eq!(creatures.len(), 1);
        let creature = &creatures[0];
        assert_eq!(creature.race, "51D5ED:FalloutNV.esm");
        assert_eq!(creature.reach, Some(192.0));
        assert!(creature.clip_root.starts_with("F4SE/Plugins/FusionFramework/AnimationBridge/FalloutNV.esm/creatures/fnv_deathclaw_"));
        let files: Vec<_> = creature.clips.iter().map(|clip| (clip.file.as_str(), clip.role.as_str())).collect();
        assert_eq!(files, [("locomotion/mtfoward.kf", "walk"), ("mtidle.kf", "idle")]);
        assert_eq!(source_vfs::read(module.join(&creature.clip_root).join("locomotion/mtfoward.kf")).unwrap(), b"walk");
        assert!(!module.join(&creature.clip_root).join("h2hholster.kf").exists());

        let mut skyrim = Creature {
            race: "0008BC:Skyrim.esm".into(),
            clip_root: clip_root("Skyrim.esm", "troll"),
            format: "b21clip".into(),
            reach: Some(128.0),
            head_bone: "NPC Head [Head]".into(),
            look_at: vec![LookBone { bone: "NPC Head [Head]".into(), forward: [0.0, 1.0, 0.0], limit: 180.0, on_gain: 0.05, off_gain: 0.05 }],
            look_limit: Some(60.0),
            look_threshold: Some(45.0),
            clips: vec![Clip { file: "walk.b21clip".into(), role: "walk".into(), set: "default".into(), variant: "normal".into(), ..Clip::default() }],
            ..Creature::default()
        };
        let sounds = BTreeMap::from([("CDeathclawAttack".to_string(), "0A1B2C:FalloutNV.esm".to_string())]);
        let path = write_catalog(&module, &Catalog { plugin: "FalloutNV.esm".into(), creatures: creatures.clone(), sounds }).unwrap().unwrap();
        let written = source_vfs::read_to_string(&path).unwrap();
        assert!(written.starts_with("{\n \"plugin\""));
        assert_parses_under_contract(&written);
        assert_eq!(serde_json::from_str::<Catalog>(&written).unwrap().creatures, creatures);

        skyrim.actors.push(Actor { npc: "000ACE:Skyrim.esm".into(), ..Actor::default() });
        let path = write_catalog(&module, &Catalog { plugin: "Skyrim.esm".into(), creatures: vec![skyrim], ..Catalog::default() }).unwrap().unwrap();
        let written = source_vfs::read_to_string(path).unwrap();
        assert_parses_under_contract(&written);
        assert!(written.contains("\"look_threshold\": 45.0") && !written.contains("ragdoll_graph"));
    }

    #[test]
    fn a_talking_kf_ships_as_the_talk_clip_outside_the_role_list() {
        let tmp = tempfile::tempdir().unwrap();
        let mut races = Vec::new();
        for (index, (family, talks)) in [("smspinebreaker", true), ("deathclaw", false)].into_iter().enumerate() {
            let source = tmp.path().join("extracted/fnv/Meshes/creatures").join(family);
            std::fs::create_dir_all(&source).unwrap();
            std::fs::write(source.join("mtidle.kf"), b"idle").unwrap();
            if talks {
                std::fs::write(source.join("talking.kf"), b"jaw").unwrap();
            }
            races.push(FnvRace { object_id: 0x900 + index as u32, fields: race(&skeleton("fnv", &format!("creatures/{family}/skeleton.nif")), ""), unarmed_reach: None });
        }
        let module = tmp.path().join("FNV_FO3");

        let creatures = fnv_creatures("FNV.esm", &races, &[tmp.path().join("extracted")], &module, &SourceIdles::new()).unwrap();
        assert_eq!(creatures.iter().map(|creature| creature.talk.as_str()).collect::<Vec<_>>(), ["talking.kf", ""]);
        assert_eq!(source_vfs::read(module.join(&creatures[0].clip_root).join("talking.kf")).unwrap(), b"jaw");
        assert!(creatures[0].clips.iter().all(|clip| clip.file != "talking.kf"));

        let path = write_catalog(&module, &Catalog { plugin: "FNV.esm".into(), creatures: creatures.clone(), ..Catalog::default() }).unwrap().unwrap();
        let written = source_vfs::read_to_string(path).unwrap();
        assert_parses_under_contract(&written);
        assert_eq!(written.matches("\"talk\"").count(), 1);

        let mut rebased = creatures[0].clone();
        rebase_clip_root(&mut rebased, "F4SE/Plugins/FusionFramework/AnimationBridge/FNV.esm/creatures");
        assert_eq!(rebased.talk, format!("{}/talking.kf", creatures[0].clip_root.rsplit('/').next().unwrap()));
    }

    #[test]
    fn only_skeletons_with_head_track_data_get_a_head_bone() {
        use nif_core_native::model::{NifFile, NifValue};
        let tmp = tempfile::tempdir().unwrap();
        let module = tmp.path().join("FNV_FO3");
        let mut races = Vec::new();
        for (index, (family, extra)) in [("deathclaw", "HeadTrack"), ("protectron", "UPB")].into_iter().enumerate() {
            let source = tmp.path().join("extracted/fnv/Meshes/creatures").join(family);
            std::fs::create_dir_all(&source).unwrap();
            std::fs::write(source.join("mtidle.kf"), b"idle").unwrap();
            let mut nif = NifFile::new("fnv");
            let block = nif.add_block("NiFloatExtraData", None);
            nif.blocks[block].set_field("Name", NifValue::String(extra.into()));
            nif.blocks[block].set_field("Float Data", NifValue::Float(0.0));
            nif.header.footer_roots = vec![block as i32];
            nif.save(Some(source.join("skeleton.nif"))).unwrap();
            let fields = race(&skeleton("fnv", &format!("creatures/{family}/skeleton.nif")), "");
            races.push(FnvRace { object_id: 0x800 + index as u32, fields, unarmed_reach: None });
        }

        let creatures = fnv_creatures("FalloutNV.esm", &races, &[tmp.path().join("extracted")], &module, &SourceIdles::new()).unwrap();
        let heads: Vec<_> = creatures.iter().map(|creature| creature.head_bone.as_str()).collect();
        assert_eq!(heads, ["Bip01 Head", ""]);
    }

    #[test]
    fn a_clipless_ranged_attack_adds_a_hold_pose_clip() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("extracted/fnv/Meshes/creatures/turret");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("mtidle.kf"), b"idle").unwrap();
        let module = tmp.path().join("FNV_FO3");
        let turret = skeleton("fnv", "creatures/turret/skeleton.nif");
        let mut armed = race(&turret, "");
        armed.push(json!({"Attacks": [{"ATKD": {"damage_mult": 1.0}, "ATKE": "projectile_fnvfo3_clipless_01"}]}));
        let races = vec![
            FnvRace { object_id: 0x800, fields: armed, unarmed_reach: None },
            FnvRace { object_id: 0x801, fields: race(&turret, ""), unarmed_reach: None },
        ];
        let roots = [tmp.path().join("extracted")];

        let creatures = fnv_creatures("FalloutNV.esm", &races, &roots, &module, &SourceIdles::new()).unwrap();
        let held = |creature: &Creature| creature.clips.iter().filter(|clip| clip.hold_pose).cloned().collect::<Vec<_>>();
        assert_eq!(held(&creatures[0]), [Clip { role: "attack_ranged".into(), set: "default".into(), variant: "normal".into(), hold_pose: true, ..Clip::default() }]);
        assert!(held(&creatures[1]).is_empty());
        let path = write_catalog(&module, &Catalog { plugin: "FalloutNV.esm".into(), creatures, ..Catalog::default() }).unwrap().unwrap();
        let written = source_vfs::read_to_string(path).unwrap();
        assert_parses_under_contract(&written);
        assert_eq!(written.matches("\"hold_pose\": true").count(), 1);
    }

    #[test]
    fn a_family_race_rebases_its_clips_so_actors_can_use_the_other_games_folder() {
        let parent = "F4SE/Plugins/FusionFramework/AnimationBridge/FalloutNV.esm/creatures";
        let clip = |file: &str| Clip { file: file.into(), role: "idle".into(), set: "mt".into(), variant: "normal".into(), ..Clip::default() };
        let mut creature = Creature {
            race: "000800:FalloutNV.esm".into(),
            clip_root: format!("{parent}/fnv_deathclaw_0123abcd"),
            clips: vec![clip("mtidle.kf"), Clip { hold_pose: true, ..clip("") }],
            ..Creature::default()
        };
        rebase_clip_root(&mut creature, parent);
        rebase_clip_root(&mut creature, parent);
        assert_eq!(creature.clip_root, parent);
        assert_eq!(creature.clips.iter().map(|clip| clip.file.as_str()).collect::<Vec<_>>(), ["fnv_deathclaw_0123abcd/mtidle.kf", ""]);
    }

    #[test]
    fn reset_removes_a_stale_catalog_and_an_empty_one_is_not_written() {
        let tmp = tempfile::tempdir().unwrap();
        let module = tmp.path().join("FNV_FO3");
        let bridge = module.join(ROOT);
        std::fs::create_dir_all(bridge.join("FalloutNV.esm/creatures")).unwrap();
        std::fs::write(bridge.join("FalloutNV.esm.json"), "{}").unwrap();
        std::fs::create_dir_all(module.join(RETIRED_ROOT).join("FalloutNV.esm/creatures")).unwrap();

        reset(&module, "FalloutNV.esm");
        assert!(write_catalog(&module, &Catalog { plugin: "FalloutNV.esm".into(), ..Catalog::default() }).unwrap().is_none());
        assert!(!bridge.join("FalloutNV.esm.json").exists() && !bridge.join("FalloutNV.esm").exists());
        assert!(!module.join(RETIRED_ROOT).exists(), "the pre-fold catalog tree would ship again");
    }

    type TestRecord = (&'static [u8; 4], u32, Vec<(&'static [u8; 4], Vec<u8>)>);

    fn test_plugin(dir: &Path, name: &str, masters: &[&str], game: &str, records: Vec<TestRecord>) -> Plugin {
        use conv_core::plugin::{Rec, Sub};
        let records: Vec<Rec> = records
            .into_iter()
            .map(|(sig, form_id, subs)| Rec {
                sig: *sig,
                form_id,
                flags: 0,
                version_control: 0,
                form_version: 0,
                version2: 0,
                subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
            })
            .collect();
        let path = dir.join(name);
        std::fs::write(&path, conv_core::plugin::Plugin::from_records(name, masters, &records).unwrap().bytes()).unwrap();
        Plugin::load(&path, game).unwrap()
    }

    fn edid(eid: &str) -> (&'static [u8; 4], Vec<u8>) {
        (b"EDID", format!("{eid}\0").into_bytes())
    }

    fn id(raw: u32) -> Vec<u8> {
        raw.to_le_bytes().to_vec()
    }

    #[test]
    fn npcs_resolve_to_their_source_object_id_and_skyrim_npcs_through_their_projected_name() {
        assert_eq!(corpus_source_object_id("B21_Creature_fnv_10588D_Npc"), Some(0x10588D));
        assert_eq!(corpus_source_object_id("B21_Creature_fo3_0A1B2C_T923ABC_Npc"), Some(0x0A1B2C));
        assert_eq!(corpus_source_object_id("B21_Creature_dog_Race"), None);
        assert_eq!(corpus_source_object_id("B21_Creature_fnv_skeleton_Npc"), None);
        assert_eq!(corpus_source_object_id("B21_Creature_fnv_ABCDEF12_Npc"), None);
        assert_eq!(corpus_source_object_id("VFSCheyenne"), None);
        assert_eq!(projected_source_object_id("B21_DLC1EncDragon06Fire_008431"), Some(0x008431));
        assert_eq!(projected_source_object_id("B21_EncWolf_023ABC_R0131EF"), Some(0x023ABC));
        assert_eq!(projected_source_object_id("dunTransmogrifyDremora"), None);
        assert_eq!(projected_source_object_id("B21_Creature_fnv_10588D_Npc"), None);
        assert!(projects("B21_DLC1EncDragon06Fire_008431", "DLC1EncDragon06Fire", 0x008431));
        assert!(!projects("B21_DLC1EncDragon06Fire_008431", "SomeOtherNpc", 0x008431));
        assert_eq!(projected_source_editor_id("B21_DLC2DetectionTarget_44E617"), Some("DLC2DetectionTarget"));
        assert_eq!(projected_source_editor_id("B21_BYOHRelationshipAdoptionCritter_Hare_436817"), Some("BYOHRelationshipAdoptionCritter_Hare"));
        assert_eq!(projected_source_editor_id("B21_LvlAnimalMarshPredator_0422B7_R013205"), Some("LvlAnimalMarshPredator"));
        assert_eq!(projected_source_editor_id("dunTransmogrifyDremora"), None);
    }

    #[test]
    fn skyrim_soun_keys_play_their_own_sndr() {
        let tmp = tempfile::tempdir().unwrap();
        let plugin = test_plugin(tmp.path(), "Skyrim.esm", &["Fallout4.esm"], "fo4", vec![
            (b"SNDR", 0x0100_0800, vec![edid("NPCDragonAttackBiteSD")]),
            (b"SNDR", 0x0100_0805, vec![edid("OtherSD")]),
            (b"SOUN", 0x0100_0801, vec![edid("NPCDragonAttackBite"), (b"SDSC", id(0x0100_0800))]),
            (b"SOUN", 0x0100_0802, vec![edid("VanillaMarker"), (b"SDSC", id(0x0001_2345))]),
            (b"SOUN", 0x0100_0803, vec![edid("NPCDragonAttackBiteSD"), (b"SDSC", id(0x0100_0805))]),
        ]);
        let keys = sndr_keys(&plugin).unwrap();
        assert_eq!(keys.get("NPCDragonAttackBite").map(String::as_str), Some("000800:Skyrim.esm"));
        assert_eq!(keys.get("NPCDragonAttackBiteSD").map(String::as_str), Some("000800:Skyrim.esm"), "a SNDR keeps its own name");
        assert!(!keys.contains_key("VanillaMarker"), "a master's SNDR has no staged audio here");
        assert_eq!(keys.len(), 3);
    }

    #[test]
    fn skyrim_slots_follow_the_projected_npc_into_its_masters() {
        let tmp = tempfile::tempdir().unwrap();
        let skyrim = test_plugin(tmp.path(), "Skyrim.esm", &[], "skyrimse", vec![
            (b"SNDR", 0x0000_0101, vec![edid("NPCDragonRoarSD")]),
            (b"SOUN", 0x0000_0100, vec![edid("NPCDragonRoar"), (b"SDSC", id(0x0000_0101))]),
            (b"NPC_", 0x0000_0200, vec![edid("EncDragonTemplate"), (b"CSDT", id(5)), (b"CSDI", id(0x0000_0100))]),
            (b"NPC_", 0x0000_0300, vec![edid("UnrelatedNpc"), (b"CSDT", id(4)), (b"CSDI", id(0x0000_0100))]),
        ]);
        let dawnguard = test_plugin(tmp.path(), "Dawnguard.esm", &["Skyrim.esm"], "skyrimse", vec![
            (b"NPC_", 0x0100_0300, vec![edid("DLC1EncDragon06Fire"), (b"CSCR", id(0x0000_0200))]),
        ]);
        let sndrs = BTreeMap::from([("NPCDragonRoarSD".to_string(), "000900:Skyrim.esm".to_string())]);
        let slots = source_slots(&[skyrim, dawnguard], "B21_DLC1EncDragon06Fire_000300", true, &sndrs).unwrap();
        assert_eq!(slots, BTreeMap::from([("Aware".to_string(), vec!["000900:Skyrim.esm".to_string()])]));
    }

    #[test]
    fn race_npcs_skip_traits_template_npcs() {
        let tmp = tempfile::tempdir().unwrap();
        let acbs = |template_flags: u16| { let mut d = vec![0u8; 20]; d[14..16].copy_from_slice(&template_flags.to_le_bytes()); (b"ACBS", d) };
        let plugin = test_plugin(tmp.path(), "Out.esm", &[], "fo4", vec![
            (b"NPC_", 0x100, vec![edid("TraitsTemplate"), acbs(0x0DFF), (b"TPLT", id(0x900)), (b"RNAM", id(0x50))]),
            (b"NPC_", 0x200, vec![edid("OwnTraits"), acbs(0), (b"RNAM", id(0x50))]),
            (b"NPC_", 0x300, vec![edid("OnlyTemplate"), acbs(0x0001), (b"TPLT", id(0x900)), (b"RNAM", id(0x60))]),
        ]);
        let npcs = race_npcs(&plugin).unwrap();
        assert_eq!(npcs[&0x50], "OwnTraits");
        assert_eq!(npcs[&0x60], "OnlyTemplate", "a race with only template NPCs keeps its first");
    }
}
