//! Skyrim melee weapons on per-set FO4 behaviour subgraphs, through the weapon pipeline FNV/FO3 use (`legacy_weapons`): the donor graph (FNV's machete or sledgehammer)
//! is cloned per set and every action clip it plays is replaced by the Skyrim clip on the FO4 rig; a staff's clone also carries the right-hand casting states (`hand_states`).
//! Skyrim's attack annotations are baked into the clip; ones FO4's handlers expect but Skyrim lacks come from the vanilla FO4 clip at the same relative time.

use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use havok_native::animation::parsers::{SkeletonRecord, parse_skeleton_xml};
use havok_native::animation::pose::{PoseSkeleton, quat_conjugate, quat_rotate};
use rayon::prelude::*;

use super::super::legacy_weapons::{
    StagedActorSet, VanillaTracks, convert_weapon_clip, encode_weapon_clip, finish_actor_set, legacy_weapon_scale,
};
use super::super::weapon_retarget::{
    Rigid, SKYRIM_BONES, SourceBones, match_source_hands, reparent_weapon_grip, rigid_inverse, sample_pose,
    target_reference_pose, weapon_retarget_reference,
};
use super::super::{AnimationClip, AnimationEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MeleeProfile {
    pub key: &'static str,
    /// Source clip family: Skyrim's `1hm`, `2hm`, `2hw`; Oblivion's `onehand`, `twohand` (`oblivion_weapons`).
    pub family: &'static str,
    /// Skyrim equip/unequip clip family (`1hm`, `dag`, `axe`, `mac`, `2hc`, `2hw`).
    pub equip: &'static str,
    /// FO4 animation folders the donor resolves through, most specific first.
    pub fo4_chain: &'static [&'static str],
}

impl MeleeProfile {
    /// The FNV animation type whose FO4 donor (`legacy_weapon_donor`) the set clones: the two-handed one gates on
    /// `Anims2hmWideWeapon`, which the converted two-handed WEAPs carry, so registering strips it.
    pub(crate) fn legacy_animation_type(&self) -> u32 {
        if matches!(self.family, "2hm" | "2hw" | "twohand") { 2 } else { 1 }
    }
}

/// Skyrim WEAP DNAM animation type -> melee set. A staff (8) is held one-handed in the right hand and casts its enchantment; bows (7) and
/// crossbows (9) have their own path; hand-to-hand (0) is the race's unarmed weapon.
pub(crate) fn melee_profile(animation_type: u8) -> Option<MeleeProfile> {
    const ONE: &[&str] = &["1HM"];
    const TWO: &[&str] = &["2HMWide", "2HM", "1HM"];
    Some(match animation_type {
        1 => MeleeProfile { key: "1HSword", family: "1hm", equip: "1hm", fo4_chain: ONE },
        2 => MeleeProfile { key: "Dagger", family: "1hm", equip: "dag", fo4_chain: ONE },
        3 => MeleeProfile { key: "1HAxe", family: "1hm", equip: "axe", fo4_chain: ONE },
        4 => MeleeProfile { key: "Mace", family: "1hm", equip: "mac", fo4_chain: ONE },
        5 => MeleeProfile { key: "2HSword", family: "2hm", equip: "2hc", fo4_chain: TWO },
        6 => MeleeProfile { key: "2HAxe", family: "2hw", equip: "2hw", fo4_chain: TWO },
        8 => MeleeProfile { key: "Staff", family: "staffright", equip: "staffright", fo4_chain: ONE },
        _ => return None,
    })
}

/// FO4 clip stem -> Skyrim clip candidates (`{f}` = family, `{e}` = equip family).
const THIRD_PERSON: &[(&str, &[&str])] = &[
    ("Equip", &["{e}_equip"]),
    ("UnEquip", &["{e}_unequip"]),
    ("Idle", &["{f}_idle"]),
    ("Block", &["{f}_blockidle"]),
    ("AttackStandingA", &["{f}_attackright"]),
    ("AttackStandingB", &["{f}_attackleft"]),
    ("AttackForwardA", &["{f}_walkfwdattackright", "{f}_runfwdattackright"]),
    ("AttackForwardB", &["{f}_walkfwdattackleft", "{f}_runfwdattackleft"]),
    ("AttackBackwardA", &["{f}_walkbwdattackright", "{f}_runbwdattackright"]),
    ("AttackBackwardB", &["{f}_walkbwdattackleft", "{f}_runbwdattackleft"]),
    ("AttackLeftA", &["{f}_walkleftattackright", "{f}_runleftattackright"]),
    ("AttackLeftB", &["{f}_walkleftattackleft", "{f}_runleftattackleft"]),
    ("AttackRightA", &["{f}_walkrtattackright", "{f}_runrightattackrt"]),
    ("AttackRightB", &["{f}_walkrightattackleft", "{f}_runrightattackleft"]),
    ("AttackStandingPower", &["{f}_attackpower"]),
    ("AttackForwardPower", &["{f}_attackpowerfwd", "{f}_attackpowerforward"]),
    ("AttackBackwardPowerFromRunning", &["{f}_attackpowerbwd"]),
    ("AttackLeftPowerFromRunning", &["{f}_attackpowerleft"]),
    ("AttackRightPowerFromRunning", &["{f}_attackpowerright"]),
    ("AttackSprinting", &["{f}_attackpowerforwardsprint"]),
    ("RecoilRight", &["{f}_recoilright"]),
];

const FIRST_PERSON: &[(&str, &[&str])] = &[
    ("Equip", &["{e}_equip"]),
    ("EquipFast", &["{e}_equip"]),
    ("UnEquip", &["{e}_unequip"]),
    ("Idle", &["{f}_idle"]),
    ("Block", &["{f}_blockidle"]),
    ("AttackA", &["{f}_attackright"]),
    ("AttackB", &["{f}_attackleft"]),
    ("AttackPowerStanding", &["{f}_attackpower"]),
    ("AttackSprinting", &["{f}_attackpowerforwardsprint"]),
    ("AttackBlockBash", &["{f}_blockbash"]),
    ("RecoilRight", &["{f}_recoilright"]),
    // FO4's 1P melee folders only run and sprint. Skyrim's 1P graph moves the arms with `{f}_1stp_run` (a bone switch
    // over every bone but Root, Camera and Look); `{f}_runforward` only bobs its camera. 2HW plays 2HM's.
    ("RunForward", &["{f}_1stp_run", "2hm_1stp_run"]),
    ("SprintForward", &["{f}_sprintforwardsword", "mt_sprintforwardsword"]),
];

/// A right-hand staff has no swings; it casts (`hand_states::Kind::Staff`). Skyrim's 3P staff walk and run are
/// arm-only layers, so FO4's own locomotion holds it through the grip.
const STAFF_THIRD_PERSON: &[(&str, &[&str])] =
    &[("Equip", &["staffright_equip"]), ("UnEquip", &[STAFF_UNEQUIP]), ("Idle", &["staffright_idle"])];

const STAFF_FIRST_PERSON: &[(&str, &[&str])] = &[
    ("Equip", &["staffright_equip"]),
    ("EquipFast", &["staffright_equip"]),
    ("UnEquip", &[STAFF_UNEQUIP]),
    ("Idle", &["staffright_idle"]),
    ("RunForward", &["staffmagicright_1stp_run"]),
    ("SprintForward", &["staffrightleft_sprint"]),
];

/// Skyrim's right-hand staff unequip (MRh_Stf_Unequip) plays this equip at speed -1.
const STAFF_UNEQUIP: &str = "stf_equip";

/// Skyrim graph/clip event -> FO4 event. Anything else (Skyrim `SoundPlay.*` descriptors, MCO-style
/// combo windows FO4 has no handler for) is dropped; FO4's own sound events come from the vanilla clip.
fn fo4_event(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "weaponswing" => "weaponSwing",
        "weaponleftswing" => "weaponLeftSwing",
        "mlh_spellfire_event" => "MLh_SpellFire_Event",
        "mrh_spellfire_event" => "MRh_SpellFire_Event",
        "begincastleft" => "BeginCastLeft",
        "begincastright" => "BeginCastRight",
        "hitframe" => "HitFrame",
        "prehitframe" => "preHitFrame",
        "attackstop" => "attackStop",
        "attackwinstart" => "attackWinStart",
        "attackwinend" => "attackWinEnd",
        "weapondraw" => "weaponDraw",
        "weaponsheathe" => "weaponSheathe",
        "footleft" => "FootLeft",
        "footright" => "FootRight",
        "recoilstop" => "recoilStop",
        "blockstop" => "blockStop",
        _ => return None,
    })
}

#[derive(Debug, Clone)]
pub(crate) struct SourceTriggers {
    pub events: Vec<(f64, bool, String)>,
}

/// Clip-generator triggers of a Skyrim behaviour, keyed by lowercase animation leaf. The first
/// generator that plays a clip wins (Skyrim reuses the same trigger set for its copies).
pub(crate) fn source_triggers(xml: &str) -> Result<HashMap<String, SourceTriggers>, ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(ConversionError::external)?;
    let objects: HashMap<&str, roxmltree::Node> = doc
        .descendants()
        .filter(|node| node.has_tag_name("hkobject"))
        .filter_map(|node| Some((node.attribute("name")?, node)))
        .collect();
    let names: Vec<&str> = doc
        .descendants()
        .find(|node| node.attribute("name") == Some("eventNames"))
        .into_iter()
        .flat_map(|node| node.children().filter(roxmltree::Node::is_element))
        .map(|node| node.text().unwrap_or(""))
        .collect();
    fn param<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
        node.children()
            .find(|child| child.attribute("name") == Some(name))
            .and_then(|child| child.text())
            .map(str::trim)
    }
    let mut result = HashMap::new();
    // Document order: HashMap order would make "the first generator wins" random.
    for node in doc.descendants().filter(|node| node.has_tag_name("hkobject")) {
        let node = &node;
        if node.attribute("class") != Some("hkbClipGenerator") {
            continue;
        }
        let Some(animation) = param(*node, "animationName") else {
            continue;
        };
        let leaf = animation
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(animation)
            .to_ascii_lowercase();
        if result.contains_key(&leaf) {
            continue;
        }
        let mut events = Vec::new();
        if let Some(array) = param(*node, "triggers").and_then(|id| objects.get(id)) {
            let triggers = array
                .children()
                .find(|child| child.attribute("name") == Some("triggers"));
            for trigger in triggers
                .into_iter()
                .flat_map(|node| node.children().filter(roxmltree::Node::is_element))
            {
                let time: f64 = param(trigger, "localTime")
                    .and_then(|text| text.parse().ok())
                    .ok_or(ConversionError::InvalidData("Skyrim clip trigger has no localTime".into()))?;
                // The packfile XML writes bools as 1/0, so matching only "true" leaves every end-relative attackStop at 0.
                let relative = matches!(param(trigger, "relativeToEndOfClip"), Some("true" | "1"));
                let id: i64 = trigger
                    .descendants()
                    .find(|node| node.attribute("name") == Some("id"))
                    .and_then(|node| node.text())
                    .and_then(|text| text.trim().parse().ok())
                    .ok_or(ConversionError::InvalidData("Skyrim clip trigger has no event id".into()))?;
                if let Some(name) = usize::try_from(id).ok().and_then(|id| names.get(id)) {
                    events.push((time, relative, (*name).to_string()));
                }
            }
        }
        result.insert(leaf, SourceTriggers { events });
    }
    Ok(result)
}

/// Lenient clip decode for reference clips (vanilla FO4 clips may carry extracted motion).
pub(crate) fn decode_reference_clip(
    bytes: &[u8],
    skeleton: &SkeletonRecord,
) -> Result<AnimationClip, ConversionError> {
    let xml = havok_native::api::havok_hkx_to_xml(bytes).map_err(ConversionError::external)?;
    let decoded = havok_native::animation::clip::extract_clip(&xml, None).map_err(ConversionError::external)?;
    let indices: Vec<usize> = if decoded.track_to_bone_indices.is_empty() {
        (0..decoded.channels.len()).collect()
    } else {
        decoded.track_to_bone_indices.iter().map(|index| *index as usize).collect()
    };
    let channels = decoded
        .channels
        .into_iter()
        .zip(indices)
        .filter_map(|(channel, index)| {
            Some(super::super::BoneChannel {
                bone_name: skeleton.bone_names.get(index)?.clone(),
                translations: super::keys(channel.translations),
                rotations: super::keys(channel.rotations),
                scales: super::keys(channel.scales),
            })
        })
        .collect();
    Ok(AnimationClip {
        duration: decoded.duration.into(),
        source_stop_time: decoded.duration.into(),
        channels,
        events: decoded
            .events
            .into_iter()
            .map(|event| AnimationEvent { time: event.time.into(), source_time: event.time.into(), text: event.text })
            .collect(),
        ..Default::default()
    })
}

pub(crate) struct Skeletons {
    pub source_record: SkeletonRecord,
    pub target_record: SkeletonRecord,
    pub source: PoseSkeleton,
    pub target: PoseSkeleton,
    pub target_path: String,
}

pub(crate) fn load_skeletons(
    source_meshes: &Path,
    target_meshes: &Path,
    first_person: bool,
) -> Result<Skeletons, ConversionError> {
    let (source_path, target_path) = if first_person {
        (
            "Actors/Character/_1stPerson/CharacterAssets/SkeletonFirst.hkx",
            "Actors/Character/_1stPerson/CharacterAssets/Skeleton.hkx",
        )
    } else {
        ("Actors/Character/Character Assets/Skeleton.hkx", "Actors/Character/CharacterAssets/Skeleton.hkx")
    };
    let parse = |path: &Path| -> Result<SkeletonRecord, ConversionError> {
        let bytes = source_vfs::read(path).map_err(|error| ConversionError::context(format!("{}: {error}", path.display()), error))?;
        parse_skeleton_xml(&super::unpack(&bytes)?).map_err(ConversionError::external)
    };
    let source_record = parse(&source_meshes.join(source_path))?;
    let target_record = parse(&target_meshes.join(target_path))?;
    Ok(Skeletons {
        source: target_reference_pose(&source_record)?,
        target: target_reference_pose(&target_record)?,
        source_record,
        target_record,
        target_path: target_path.into(),
    })
}

/// One perspective's Skyrim and FO4 rigs set up for the shared weapon pipeline (`legacy_weapons`): the bone
/// map (Skyrim's 1P camera rides FO4's `Camera`), the retarget reference and the weapon scale.
pub(crate) struct Rig {
    pub first: bool,
    pub skeletons: Skeletons,
    pub map: HashMap<String, String>,
    pub reference: PoseSkeleton,
    pub scale: f32,
    pub bones: &'static SourceBones,
}

/// `skyrim_idle` (a Skyrim clip leaf) and `fo4_idle` (an FO4 clip) rest the 3P collarbones, as the FNV sets rest them on the donor's idle.
pub(crate) fn load_rig(
    source_meshes: &Path,
    target_meshes: &Path,
    first: bool,
    skyrim_idle: &str,
    fo4_idle: &Path,
) -> Result<Rig, ConversionError> {
    let skeletons = load_skeletons(source_meshes, target_meshes, first)?;
    let mut map = super::actor_bone_map(&skeletons.source, &skeletons.target, false)?;
    if first {
        map.insert(SKYRIM_BONES.camera.into(), "Camera".into());
    }
    let scale = legacy_weapon_scale(&skeletons.source, &skeletons.target, first, &SKYRIM_BONES)?;
    let rest = if first {
        None
    } else {
        let idle = source_meshes.join(actor_root(first)).join("Animations").join(format!("{skyrim_idle}.hkx"));
        let source = super::decode_actor_clip(&super::unpack(&read(&idle)?)?, &skeletons.source_record)?;
        let target = decode_reference_clip(&read(fo4_idle)?, &skeletons.target_record)?;
        Some((
            sample_pose(&source, &skeletons.source, 0.0).all_model(),
            sample_pose(&target, &skeletons.target, 0.0).all_model(),
        ))
    };
    let reference = weapon_retarget_reference(
        &skeletons.target,
        &skeletons.source,
        &map,
        &SKYRIM_BONES,
        rest.as_ref().map(|(source, target)| (source.as_slice(), target.as_slice())),
    );
    Ok(Rig { first, skeletons, map, reference, scale, bones: &SKYRIM_BONES })
}

pub(crate) fn actor_root(first_person: bool) -> &'static str {
    if first_person { "Actors/Character/_1stPerson" } else { "Actors/Character" }
}

pub(crate) fn read(path: &Path) -> Result<Vec<u8>, ConversionError> {
    source_vfs::read(path).map_err(|error| ConversionError::context(format!("{}: {error}", path.display()), error))
}

pub(crate) fn vanilla_clip(target_meshes: &Path, profile: &MeleeProfile, first_person: bool, stem: &str) -> Option<std::path::PathBuf> {
    profile.fo4_chain.iter().map(|folder| {
        target_meshes.join(actor_root(first_person)).join("Animations").join(folder).join(format!("{stem}.hkx"))
    }).find(|path| source_vfs::is_file(&path))
}

/// Skyrim source clip for a template, case-insensitive (the extracted tree is lowercase).
pub(crate) fn source_clip(source_meshes: &Path, profile: &MeleeProfile, first_person: bool, candidates: &[&str]) -> Option<(String, std::path::PathBuf)> {
    candidates.iter().find_map(|template| {
        let leaf = format!("{}.hkx", template.replace("{f}", profile.family).replace("{e}", profile.equip));
        let path = source_meshes.join(actor_root(first_person)).join("Animations").join(&leaf);
        source_vfs::is_file(&path).then_some((leaf, path))
    })
}

pub(crate) fn source_trigger_index(
    source_meshes: &Path,
    first_person: bool,
    behaviors: &[&str],
) -> Result<HashMap<String, SourceTriggers>, ConversionError> {
    let mut index = HashMap::new();
    for behavior in behaviors {
        let path = source_meshes.join(actor_root(first_person)).join("Behaviors").join(behavior);
        for (leaf, triggers) in source_triggers(&super::unpack(&read(&path)?)?)? {
            index.entry(leaf).or_insert(triggers);
        }
    }
    Ok(index)
}

/// Builds the annotation set of one converted clip: Skyrim's own (clip + graph triggers, renamed),
/// then every FO4 vanilla annotation Skyrim did not provide, at the same fraction of the clip.
pub(crate) fn merge_events(
    source: &AnimationClip,
    triggers: Option<&SourceTriggers>,
    vanilla: Option<&AnimationClip>,
    allowed: &HashSet<String>,
) -> (Vec<AnimationEvent>, Vec<String>) {
    let mut events = Vec::new();
    let mut dropped = Vec::new();
    let raw = source
        .events
        .iter()
        .map(|event| (event.time, event.text.clone()))
        .chain(triggers.into_iter().flat_map(|triggers| {
            triggers.events.iter().map(|(time, relative, name)| {
                (if *relative { source.duration + time } else { *time }, name.clone())
            })
        }));
    for (time, name) in raw {
        match fo4_event(&name) {
            Some(mapped) if allowed.contains(mapped) => events.push(AnimationEvent {
                time: time.clamp(0.0, source.duration),
                source_time: time,
                text: mapped.into(),
            }),
            _ => dropped.push(name),
        }
    }
    let provided: HashSet<String> = events.iter().map(|event| event.text.to_ascii_lowercase()).collect();
    if let Some(vanilla) = vanilla.filter(|clip| clip.duration > 0.0) {
        for event in &vanilla.events {
            if provided.contains(&event.text.to_ascii_lowercase()) {
                continue;
            }
            let time = (event.time / vanilla.duration * source.duration).clamp(0.0, source.duration);
            events.push(AnimationEvent { time, source_time: time, text: event.text.clone() });
        }
    }
    events.sort_by(|left, right| left.time.total_cmp(&right.time));
    events.dedup_by(|left, right| left.text == right.text && (left.time - right.time).abs() < 1.0e-4);
    (events, dropped)
}

pub(crate) fn graph_event_names(xml: &str) -> HashSet<String> {
    roxmltree::Document::parse(xml)
        .ok()
        .map(|doc| {
            doc.descendants()
                .filter(|node| node.attribute("name") == Some("eventNames"))
                .flat_map(|node| node.children().filter(roxmltree::Node::is_element))
                .filter_map(|node| node.text().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Skyrim's weapon bone (child of the right hand) -> FO4's, for `convert_weapon_clip`.
pub(crate) const RIGHT_WEAPON: [&str; 4] = ["Weapon", "Weapon", "NPC R Hand [RHnd]", "RArm_Hand"];
/// Skyrim hangs the left-hand weapon on Shield; FO4 hangs the LeftHand-slot weapon on WeaponLeft.
pub(crate) const LEFT_WEAPON: [&str; 4] = ["Shield", "WeaponLeft", "NPC L Hand [LHnd]", "LArm_Hand"];
/// The converted Skyrim weapon NIFs keep Skyrim's axes under the root (no basis rotation).
pub(crate) const SKYRIM_WEAPON_BASIS: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// A source clip of a set: a Skyrim file (`leaf` under the actor's `Animations/`) to decode, or a clip another
/// source format already decoded and annotated.
pub(crate) enum SourceClip {
    Skyrim { leaf: String, path: std::path::PathBuf },
    Decoded(AnimationClip),
}

pub(crate) struct SetClip {
    pub stem: &'static str,
    pub source: String,
    pub clip: SourceClip,
}

/// Stages one melee set for one perspective: every mapped Skyrim clip on the FO4 rig under its FO4 stem, plus the weapon grip the set's NIFs carry.
#[allow(clippy::too_many_arguments)]
pub(super) fn stage_melee_set(
    profile: &MeleeProfile,
    first_person: bool,
    set_id: &str,
    source_meshes: &Path,
    target_root: &Path,
    meshes_root: &Path,
    donor_paths: &[String],
    graph_events: &HashSet<String>,
    tracks: &VanillaTracks,
) -> Result<StagedActorSet, ConversionError> {
    let target_meshes = target_root.join("meshes");
    let idle = vanilla_clip(&target_meshes, profile, first_person, "Idle").ok_or(ConversionError::Missing("FO4 melee idle".into()))?;
    let mut rig = load_rig(source_meshes, &target_meshes, first_person, &format!("{}_idle", profile.family), &idle)?;
    if !first_person {
        // The shared tail keys FO4's own 3P camera on this channel.
        rig.map.insert("Camera3rd [Cam3]".into(), "Camera".into());
    }
    let triggers = source_trigger_index(source_meshes, first_person, &["1hm_behavior.hkx", "weapequip.hkx"])?;
    let stems = match (profile.key, first_person) {
        ("Staff", false) => STAFF_THIRD_PERSON,
        ("Staff", true) => STAFF_FIRST_PERSON,
        (_, false) => THIRD_PERSON,
        (_, true) => FIRST_PERSON,
    };
    let jobs = stems
        .iter()
        .filter_map(|(stem, candidates)| {
            source_clip(source_meshes, profile, first_person, candidates).map(|(leaf, path)| SetClip {
                stem: *stem,
                source: format!("{}/Animations/{leaf}", actor_root(first_person)),
                clip: SourceClip::Skyrim { leaf, path },
            })
        })
        .collect();
    stage_melee_jobs(profile, first_person, set_id, &rig, &[(RIGHT_WEAPON, SKYRIM_WEAPON_BASIS)], &triggers, jobs, target_root, meshes_root, donor_paths, graph_events, tracks)
}

pub(crate) fn staff_stems(first_person: bool) -> impl Iterator<Item = &'static str> {
    (if first_person { STAFF_FIRST_PERSON } else { STAFF_THIRD_PERSON }).iter().map(|(stem, _)| *stem)
}

/// The shared part of `stage_melee_set`: converts `jobs` on `rig`, merges their events with the vanilla FO4 clip of the same stem, and finishes the set.
#[allow(clippy::too_many_arguments)]
pub(in crate::phase::animations) fn stage_melee_jobs(
    profile: &MeleeProfile,
    first_person: bool,
    set_id: &str,
    rig: &Rig,
    weapons: &[([&str; 4], [f32; 4])],
    triggers: &HashMap<String, SourceTriggers>,
    jobs: Vec<SetClip>,
    target_root: &Path,
    meshes_root: &Path,
    donor_paths: &[String],
    graph_events: &HashSet<String>,
    tracks: &VanillaTracks,
) -> Result<StagedActorSet, ConversionError> {
    let target_meshes = target_root.join("meshes");
    let folder = format!("{}/Animations/{set_id}", actor_root(first_person));
    let converted = jobs
        .par_iter()
        .map(|job| -> Result<_, ConversionError> {
            let (mut source, triggers) = match &job.clip {
                SourceClip::Skyrim { leaf, path } => {
                    let source = super::decode_actor_clip(&super::unpack(&read(path)?)?, &rig.skeletons.source_record)?;
                    // The equip generator's triggers are timed for forward playback.
                    if leaf.eq_ignore_ascii_case(&format!("{STAFF_UNEQUIP}.hkx")) {
                        (reversed(&source), None)
                    } else {
                        (source, triggers.get(leaf))
                    }
                }
                SourceClip::Decoded(clip) => (clip.clone(), None),
            };
            let vanilla = vanilla_clip(&target_meshes, profile, first_person, job.stem)
                .map(|path| read(&path).and_then(|bytes| decode_reference_clip(&bytes, &rig.skeletons.target_record)))
                .transpose()?;
            let (events, dropped) = merge_events(&source, triggers, vanilla.as_ref(), graph_events);
            source.events = events;
            let (clip, omitted) = convert_weapon_clip(
                &source,
                &rig.skeletons.source,
                &rig.reference,
                &rig.skeletons.target,
                &rig.map,
                rig.bones,
                first_person,
                weapons,
                // Both hands on one hilt; a one-handed set's free hand keeps its own place in view.
                (profile.legacy_animation_type() == 2).then_some(0),
                rig.scale,
                1.0,
            )?;
            Ok((clip, dropped, omitted))
        })
        .collect::<Vec<_>>();
    let (mut pending, mut receipts, mut attachment_events) = (Vec::new(), Vec::new(), Vec::new());
    for (job, converted) in jobs.iter().zip(converted) {
        let (clip, dropped, omitted) = converted?;
        let stem = job.stem;
        for event in &clip.events {
            if matches!(event.text.as_str(), "weaponDraw" | "weaponSheathe") && !attachment_events.contains(&event.text) {
                attachment_events.push(event.text.clone());
            }
        }
        receipts.push(serde_json::json!({
            "stem": stem, "source": job.source, "duration": clip.duration,
            "events": clip.events.iter().map(|event| format!("{:.3}:{}", event.time, event.text)).collect::<Vec<_>>(),
            "dropped_source_events": dropped, "omitted_actor_channels": omitted,
        }));
        let camera = (!first_person).then(|| {
            let fallback = if stem.starts_with("Sneak") { "SneakIdle" } else { "Idle" };
            [stem.to_string(), fallback.to_string(), "Idle".to_string()]
        });
        pending.push((format!("{folder}/{stem}.hkx"), clip, camera));
    }
    if pending.is_empty() {
        return Err(ConversionError::InvalidData(format!("{} emitted no clips", profile.key)));
    }
    let finished = finish_actor_set(
        pending,
        &mut receipts,
        first_person,
        true,
        profile.legacy_animation_type() == 2,
        (&rig.skeletons.target_record, &rig.skeletons.target),
        target_root,
        meshes_root,
        donor_paths,
        tracks,
        RIGHT_WEAPON[1],
    )?;
    Ok(StagedActorSet {
        folder,
        clips: finished.clips,
        attachment_events,
        attack_timing: None,
        automatic_timing: None,
        clip_durations: finished.clip_durations,
        grip: None,
        reload_capacity: None,
        sighted_hold: None,
        receipt: serde_json::json!({"id": format!("{set_id}_{}", if first_person { "1P" } else { "3P" }), "melee_set": profile.key, "first_person": first_person, "clips": receipts,
            "still_locomotion": finished.still_locomotion, "weapon_grip": null,
            "weapon_scale": rig.scale}),
    })
}

/// Converts `source` with `events` through the shared weapon pipeline (`convert_weapon_clip`, `lead` hand): each `weapons` bone placed where Skyrim's was and keyed
/// relative to the `grip` the converted weapon NIFs carry, the 3P camera from `camera_from`, the 1P shoulders `shoulder_drop` game units lower (`lower_shoulders`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn encode_clip(
    rig: &Rig,
    source: &AnimationClip,
    events: Vec<AnimationEvent>,
    weapons: &[([&str; 4], [f32; 4])],
    lead: Option<usize>,
    grip: Option<&Rigid>,
    camera_from: Option<&AnimationClip>,
    shoulder_drop: f32,
    output: &str,
) -> Result<(Vec<u8>, AnimationClip), ConversionError> {
    let mut annotated = source.clone();
    annotated.events = events;
    let (mut clip, _) = convert_weapon_clip(
        &annotated,
        &rig.skeletons.source,
        &rig.reference,
        &rig.skeletons.target,
        &rig.map,
        rig.bones,
        rig.first,
        weapons,
        lead,
        rig.scale,
        1.0,
    )?;
    if shoulder_drop > 0.0 {
        lower_shoulders(&mut clip, &annotated, rig, lead, shoulder_drop)?;
    }
    if let Some(camera) = camera_from {
        copy_camera(&mut clip, camera);
    }
    if let Some(grip) = grip {
        for ([_, bone, _, _], _) in weapons {
            reparent_weapon_grip(&mut clip, bone, &rigid_inverse(grip))?;
        }
    }
    let bytes = encode_weapon_clip(&clip, &rig.skeletons.target_record, &rig.skeletons.target, &rig.skeletons.target_path, output)?;
    Ok((bytes, clip))
}

/// Skyrim models its first-person arms up to the chest; FO4's end below the shoulder, so a clip that holds an arm out at shoulder height shows that open end:
/// both collarbones go down by `drop` game units and the hands go back where Skyrim's camera saw them.
fn lower_shoulders(clip: &mut AnimationClip, source: &AnimationClip, rig: &Rig, lead: Option<usize>, drop: f32) -> Result<(), ConversionError> {
    let target = &rig.skeletons.target;
    for name in ["LArm_Collarbone", "RArm_Collarbone"] {
        let (Some(bone), Some(channel)) = (
            target.bone_names.iter().position(|bone| bone == name),
            clip.channels.iter().position(|channel| channel.bone_name == name),
        ) else {
            return Err(ConversionError::Missing(format!("{name} in a first-person clip")));
        };
        let parent = target.parent_indices[bone] as usize;
        for frame in 0..clip.channels[channel].translations.len() {
            let time = clip.channels[channel].translations[frame].time;
            let world = sample_pose(clip, target, time).all_model();
            // The 1P rig's model space is the view's: Z up.
            let local = quat_rotate(&quat_conjugate(&world[parent].rotation), &[0.0, 0.0, -drop]);
            for (value, delta) in clip.channels[channel].translations[frame].value.iter_mut().zip(local) {
                *value += f64::from(delta);
            }
        }
    }
    match_source_hands(source, clip, &rig.skeletons.source, target, rig.bones, true, lead, rig.scale, 1.0)
}

/// `clip` played backwards, as Skyrim plays an equip at speed -1 for its unequip: the draw becomes the sheathe.
fn reversed(clip: &AnimationClip) -> AnimationClip {
    let mut clip = clip.clone();
    let duration = clip.duration;
    for channel in &mut clip.channels {
        for keys in [&mut channel.rotations, &mut channel.translations, &mut channel.scales] {
            keys.reverse();
            for key in keys.iter_mut() {
                key.time = duration - key.time;
            }
        }
    }
    for event in &mut clip.events {
        event.time = duration - event.time;
        event.source_time = event.time;
        if event.text.eq_ignore_ascii_case("weaponDraw") {
            event.text = "weaponSheathe".into();
        }
    }
    clip.events.reverse();
    clip
}

/// FO4's 3P player camera rides the Camera bone, which vanilla clips key per state and Skyrim clips lack:
/// `vanilla`'s Camera track, stretched to the clip.
pub(crate) fn copy_camera(clip: &mut AnimationClip, vanilla: &AnimationClip) {
    let Some(channel) = vanilla.channels.iter().find(|channel| channel.bone_name == "Camera") else { return };
    let stretch = clip.duration / vanilla.duration.max(1.0e-6);
    let mut channel = channel.clone();
    for key in channel.rotations.iter_mut().chain(&mut channel.translations).chain(&mut channel.scales) {
        key.time *= stretch;
    }
    clip.channels.retain(|existing| existing.bone_name != "Camera");
    clip.channels.push(channel);
}

#[cfg(test)]
pub(super) mod tests;
