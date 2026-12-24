//! Oblivion melee weapons, bows and staves on FO4 humans, on the Skyrim sets' path (`skyrim_weapons::phase`).
//! One-handed (type 1) and two-handed (type 5) WEAPs get a OneHand and a TwoHand set cloned from FNV's machete and sledgehammer donors.
//! The 1P KFs key the body root on `Bip` and the camera relative to `Bip01`; FO4's 1P `Camera` plays `Camera01` (`rig`, shared with the shield block).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use conv_core::error::ConversionError;
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use havok_native::animation::parsers::SkeletonRecord;
use havok_native::animation::pose::{Pose, PoseSkeleton, quat_conjugate, quat_mul, quat_rotate};
use nif_core_native::tes_shield::{OBLIVION_BOW_BASIS, OBLIVION_MELEE_BASIS, OBLIVION_STAFF_BASIS};
use serde_json::json;

use super::legacy_clip_ops::slice_clip;
use super::legacy_weapons::{
    StagedActorSet, VanillaTracks, legacy_weapon_scale, melee_aliases, neutralize_accum_root, vanilla_clip_path,
};
use super::skyrim_weapons::hand_states::{self, Kind, NEXT_CLIP, StagedClips};
use super::skyrim_weapons::melee::{self, MeleeProfile, Rig, SetClip, SourceClip};
use super::skyrim_weapons::phase::{
    MeleeSets, RangedSets, register_bow_actions, set_registration, stage_melee_profiles, stage_ranged_profiles,
};
use super::skyrim_weapons::ranged::{self, Job, RangedKind, RangedSet};
use super::skyrim_weapons::{StagedSkyrimActorClip, actor_clip_contract, bow_graph};
use super::weapon_actor_graph::VanillaClipDurations;
use super::weapon_events::{WeaponAnimationFields, WeaponClipAction, build_weapon_event_contract};
use super::weapon_retarget::{OBLIVION_BONES, sample_pose, weapon_retarget_reference};
use super::{AnimationClip, AnimationEvent, AnimationKeyframe, Interpolation, interp_keyframes, parse_fnv_creature_kf, parse_kf_bytes};
use crate::fixups::FixupConfig;
use crate::fixups::face::legacy_weapon_profiles::{
    LegacyWeaponProfile, LegacyWeaponProfileRegistration, discover_legacy_weapon_donor_profiles, legacy_weapon_donor,
    register_legacy_weapon_profiles,
};
use crate::game::Game;
use crate::phase::PhaseReport;

const FRAME: f64 = 1.0 / 30.0;
/// Seconds a held pose (the drawn bow, the charged staff) loops over.
const HOLD_SECONDS: f64 = 1.0;
const ATTACK_MACHINE: &str = "B21OblivionBowAttack";
const ATTACK: bow_graph::AttackNodes<'static> =
    bow_graph::AttackNodes { root: ATTACK_MACHINE, modifier: Some(AIM), required: &[ATTACK_MACHINE, AIM, AIM_DIRECT_AT] };

/// Oblivion's bow bone -> FO4's (as `convert_weapon_clip` takes them): the bow on `Torch`, the arrow on `Weapon`.
/// The bow and staff bases turn Oblivion's weapon bones onto FO4's so the donor states hold them as Oblivion's do.
const BOW: [([&str; 4], [f32; 4]); 2] = [
    (["Torch", "WeaponLeft", "Bip01 L Hand", "LArm_Hand"], OBLIVION_BOW_BASIS),
    (["Weapon", "Weapon", "Bip01 R Hand", "RArm_Hand"], [0.0, 0.0, 0.0, 1.0]),
];
const STAFF: [([&str; 4], [f32; 4]); 1] = [(["Weapon", "Weapon", "Bip01 R Hand", "RArm_Hand"], OBLIVION_STAFF_BASIS)];
/// The melee basis keeps FO4's own clips holding the weapon as FO4's; the sets' clips put the bone where the mesh lands in Oblivion's hand.
const MELEE: [([&str; 4], [f32; 4]); 1] = [(["Weapon", "Weapon", "Bip01 R Hand", "RArm_Hand"], OBLIVION_MELEE_BASIS)];

/// Oblivion names the thumb Finger0; FO4 numbers its fingers from the thumb (Finger1x).
pub(super) const THUMBS: [(&str, &str); 6] = [
    ("Bip01 L Finger0", "LArm_Finger11"),
    ("Bip01 L Finger01", "LArm_Finger12"),
    ("Bip01 L Finger02", "LArm_Finger13"),
    ("Bip01 R Finger0", "RArm_Finger11"),
    ("Bip01 R Finger01", "RArm_Finger12"),
    ("Bip01 R Finger02", "RArm_Finger13"),
];

/// Oblivion bow clip -> the `ranged` template whose FO4 rifle stems it plays as.
const BOW_THIRD_PERSON: &[(&str, &str)] = &[
    ("bowidle", "{w}_idleheld"),
    ("bowforward", "{w}_walkforward"),
    ("bowbackward", "{w}_walkbackward"),
    ("bowleft", "{w}_walkleft"),
    ("bowright", "{w}_walkright"),
    ("bowfastforward", "{w}_runforward"),
    ("bowfastbackward", "{w}_runbackward"),
    ("bowfastleft", "{w}_runleft"),
    ("bowfastright", "{w}_runright"),
];
const BOW_FIRST_PERSON: &[(&str, &str)] = &[
    ("bowidle", "{w}_idleheld"),
    ("bowforward", "{w}_1stp_walk"),
    ("bowfastforward", "{w}_1stp_run"),
    ("bowfastleft", "{w}_runleft"),
    ("bowfastright", "{w}_runright"),
];

/// FO4 staff stem (`melee::staff_stems`) -> Oblivion's clip and how its keys lower.
fn staff_clip(stem: &str) -> Option<(&'static str, WeaponClipAction)> {
    Some(match stem {
        "Equip" | "EquipFast" => ("staffequip", WeaponClipAction::Equip),
        "UnEquip" => ("staffunequip", WeaponClipAction::Unequip),
        "Idle" => ("staffidle", WeaponClipAction::Aim),
        "RunForward" => ("stafffastforward", WeaponClipAction::Run),
        _ => return None,
    })
}

/// Oblivion melee clip (after its set's `onehand`/`twohand`) -> how its keys lower; its swings and `_chop` cuts take FNV's A and B swing aliases (`melee_aliases`).
const MELEE_CLIPS: [(&str, WeaponClipAction); 14] = {
    use WeaponClipAction::*;
    [
        ("idle", Aim),
        ("equip", Equip),
        ("unequip", Unequip),
        ("attackright", MeleeAttackRightA),
        ("attackleft", MeleeAttackLeftA),
        ("attackright_chop", MeleeAttackRightB),
        ("attackleft_chop", MeleeAttackLeftB),
        ("attackpower", MeleePowerAttack),
        ("attackforwardpower", MeleePowerForward),
        ("attackleftpower", MeleePowerLeft),
        ("attackrightpower", MeleePowerRight),
        ("attackbackpower", MeleePowerBack),
        ("blockidle", MeleeBlock),
        ("recoil_01", MeleeRecoil),
    ]
};

/// The set of an output WEAP's FO4 animation type, but the bow's (7): the staff (8) takes Skyrim's Staff set, types 1 and 5 Oblivion's OneHand and TwoHand sets.
fn melee_set(animation_type: u8) -> Option<MeleeProfile> {
    let oblivion = |key, family, fo4: u8| Some(MeleeProfile { key, family, equip: family, ..melee::melee_profile(fo4)? });
    match animation_type {
        1 => oblivion("OneHand", "onehand", 1),
        5 => oblivion("TwoHand", "twohand", 5),
        8 => melee::melee_profile(8),
        _ => None,
    }
}

/// One perspective's clips of an Oblivion melee or staff set: (FO4 stem, Oblivion clip, how its keys lower).
fn set_clips(profile: &MeleeProfile, first: bool) -> Vec<(&'static str, String, WeaponClipAction)> {
    if profile.key == "Staff" {
        return melee::staff_stems(first)
            .filter_map(|stem| staff_clip(stem).map(|(clip, action)| (stem, clip.to_string(), action)))
            .collect();
    }
    let mut clips: Vec<_> = MELEE_CLIPS
        .iter()
        .flat_map(|&(clip, action)| melee_aliases(action, first).into_iter().map(move |stem| (stem, clip, action)))
        .map(|(stem, clip, action)| (stem, format!("{}{clip}", profile.family), action))
        .collect();
    if first {
        // FO4's 1P melee folders only run and sprint; Oblivion's run plays as the staff's does, and it has no sprint.
        clips.push(("RunForward", format!("{}fastforward", profile.family), WeaponClipAction::Run));
    }
    clips
}

/// Equip, unequip and footstep keys lower the same for every weapon; the other fields only time attacks.
const FIELDS: WeaponAnimationFields = WeaponAnimationFields {
    animation_type: 0,
    grip_animation: 255,
    attack_animation: 255,
    reload_animation: 255,
    ammo_use: 0,
    automatic: false,
    per_round_reload: false,
    clip_size: 0,
    animation_multiplier: 1.0,
    attack_multiplier: 1.0,
    fire_rate: 0.0,
    attack_shots_sec: 0.0,
    reload_time: 0.0,
    non_firing: false,
};

/// Converts the output's Oblivion melee weapons, bows and staves and gives NPC bows their draw and cancel actions. Returns the registrations with the report.
#[allow(clippy::too_many_arguments)]
pub(crate) fn convert(
    session: &mut crate::session::PluginSession<'_>,
    mapper: &mut FormKeyMapper,
    config: &FixupConfig,
    prefix: &str,
    source: &Path,
    target_root: &Path,
    mod_path: &Path,
    workers: Option<usize>,
    sink: Option<&crate::sinks::SinkSet>,
) -> Result<(PhaseReport, Vec<LegacyWeaponProfileRegistration>), ConversionError> {
    let schema = session.schema().map_err(ConversionError::external)?;
    let output = mapper.output_plugin_sym();
    let mut weapons = Vec::new();
    for key in session.form_keys_of_sig(SigCode(*b"WEAP"), mapper.interner).map_err(ConversionError::external)? {
        if key.plugin != output {
            continue;
        }
        let record = session.record_decoded(&key, &schema, mapper.interner).map_err(ConversionError::external)?;
        if let Some(kind) = animation_type(&record, mapper.interner).filter(|kind| *kind == 7 || melee_set(*kind).is_some()) {
            weapons.push((key, kind));
        }
    }
    if weapons.is_empty() {
        return Ok((PhaseReport::default(), Vec::new()));
    }
    let source_meshes = source.join("meshes");
    let meshes = mod_path.join("data/meshes");
    let (tracks, clip_lengths) = (VanillaTracks::default(), VanillaClipDurations::default());
    let (mut assets, mut receipts) = (BTreeMap::new(), Vec::new());
    let (mut ranged_sets, mut melee_sets) = (RangedSets::new(), MeleeSets::new());
    let mut sets: HashMap<u8, (FormKey, Vec<LegacyWeaponProfile>)> = HashMap::new();
    for kind in [1u8, 5, 7, 8] {
        if !weapons.iter().any(|(_, known)| *known == kind) {
            continue;
        }
        let profile = melee_set(kind);
        // FNV animation type numbers: 5 is the rifle the bow clones; the melee sets clone the machete (1) or sledgehammer (2).
        let fnv_type = profile.map_or(5, |profile| profile.legacy_animation_type());
        let donor = legacy_weapon_donor(fnv_type, 0, false, mapper.interner)
            .ok_or(ConversionError::Missing("FO4 weapon donor contract".into()))?;
        let donors = discover_legacy_weapon_donor_profiles(session, mapper, config, donor).map_err(ConversionError::external)?;
        let interner = mapper.interner;
        let profiles = crate::worker_pool::install(workers, || match &profile {
            None => stage_ranged_profiles(
                Game::Oblivion, RangedKind::Bow, &donors, prefix, &source_meshes, target_root, &meshes, interner,
                &mut ranged_sets, &mut assets, &mut receipts, &tracks, &clip_lengths,
            ),
            Some(profile) => stage_melee_profiles(
                Game::Oblivion, profile, &donors, prefix, &source_meshes, target_root, &meshes, interner,
                &mut melee_sets, &mut assets, &mut receipts, &tracks, &clip_lengths,
            ),
        })
        .map_err(|error| ConversionError::InvalidData(format!("rayon pool: {error}")))??;
        sets.insert(kind, (donor, profiles));
    }
    let registrations: Vec<_> = weapons
        .iter()
        .map(|(key, kind)| {
            let (donor, profiles) = &sets[kind];
            let set = melee_set(*kind).map_or(RangedKind::Bow.key(), |profile| profile.key);
            set_registration(prefix, "Oblivion", set, *kind, *key, *donor, profiles.clone(), mapper.interner)
        })
        .collect();
    super::tes_weapons::publish(mod_path, &assets, sink)?;
    // The sets' own clips were written by the shared tail; the graphs and graph clips are in `assets`.
    if let Some(sink) = sink {
        for clip in ranged_sets.values().flat_map(|(_, clips, _)| clips).chain(melee_sets.values().flat_map(|(_, clips, _, _, _)| clips)) {
            sink.add_existing_file(&format!("meshes/{clip}"), &meshes.join(clip))?;
        }
    }
    let registered = register_legacy_weapon_profiles(session, mapper, config, &meshes, &registrations).map_err(ConversionError::external)?;
    if !registered.warnings.is_empty() {
        let warnings: Vec<_> = registered.warnings.iter().filter_map(|warning| mapper.interner.resolve(*warning)).collect();
        return Err(ConversionError::InvalidData(warnings.join("; ")));
    }
    let (bow_added, bow_changed) =
        if sets.contains_key(&7) { register_bow_actions(session, mapper, prefix, "Oblivion")? } else { (0, 0) };
    let manifest = json!({
        "weapons": weapons.iter().map(|(key, kind)| json!({"weapon": key.format(mapper.interner), "animation_type": kind})).collect::<Vec<_>>(),
        "clips": receipts, "functionality_certified": false,
    });
    let path = mod_path.join("debug/oblivion_weapon_animations.json");
    std::fs::create_dir_all(path.parent().unwrap()).map_err(ConversionError::external)?;
    std::fs::write(&path, serde_json::to_vec_pretty(&manifest).map_err(ConversionError::external)?).map_err(ConversionError::external)?;
    let staged = ranged_sets.values().map(|(_, clips, _)| clips.len()).chain(melee_sets.values().map(|(_, clips, _, _, _)| clips.len()));
    let report = PhaseReport {
        assets_written: (assets.len() + staged.sum::<usize>()) as u32,
        records_added: registered.records_added + bow_added,
        records_changed: registered.records_changed + bow_changed,
        ..Default::default()
    };
    Ok((report, registrations))
}

fn animation_type(record: &Record, interner: &StringInterner) -> Option<u8> {
    match &record.fields.iter().find(|field| field.sig.0 == *b"DNAM")?.value {
        FieldValue::Bytes(bytes) => bytes.get(54).copied(),
        FieldValue::Struct(fields) => fields.iter().find_map(|(name, value)| {
            (interner.resolve(*name)?.replace([' ', '_'], "").eq_ignore_ascii_case("animationtype")).then_some(())?;
            match value {
                FieldValue::Uint(value) => u8::try_from(*value).ok(),
                FieldValue::Int(value) => u8::try_from(*value).ok(),
                FieldValue::String(value) => match interner.resolve(*value)?.to_ascii_lowercase().as_str() {
                    "onehandsword" => Some(1),
                    "twohandsword" => Some(5),
                    "bow" => Some(7),
                    "staff" => Some(8),
                    _ => None,
                },
                _ => None,
            }
        }),
        _ => None,
    }
}

/// The bow set of one perspective (`ranged::stage_ranged_set` for Oblivion): idle and locomotion clips under FO4's rifle stems, plus the bow graft's clips.
#[allow(clippy::too_many_arguments)]
pub(in crate::phase::animations) fn stage_bow_set(
    first: bool,
    set_id: &str,
    source_meshes: &Path,
    target_root: &Path,
    meshes_root: &Path,
    donor_paths: &[String],
    graph_events: &HashSet<String>,
    tracks: &VanillaTracks,
) -> Result<RangedSet, ConversionError> {
    let mut read = super::tes_weapons::source_reader(source_root(source_meshes));
    let idle = vanilla_clip_path(target_root, first, donor_paths, &["WPNIdleReady"])
        .ok_or(ConversionError::Missing("FO4 rifle idle".into()))?;
    let mut rig = rig(&mut read, &target_root.join("meshes"), first, "bowidle", &idle)?;
    rig.map.insert(BOW[0].0[0].into(), BOW[0].0[1].into());
    #[cfg(test)]
    assert_basis_calibration(&rig, &BOW[0]);
    let actor = melee::actor_root(first);
    let folder = format!("{actor}/Animations/{set_id}");
    let mut jobs = Vec::new();
    for (stem, template) in if first { BOW_FIRST_PERSON } else { BOW_THIRD_PERSON } {
        let stems = ranged::rifle_stems(first, template)
            .ok_or_else(|| ConversionError::InvalidData(format!("no rifle stems for {template}")))?;
        let (clip, _) = load_clip(&mut read, first, stem, Some(WeaponClipAction::Aim))?;
        jobs.push(Job::Stems { source: kf_path(first, stem), stems, clip: SourceClip::Decoded(clip) });
    }
    let graph = |leaf: &str, clip: AnimationClip| -> Result<Job, ConversionError> {
        let mut contract = actor_clip_contract(&format!("{actor}/Animations/{leaf}"), &folder)
            .ok_or_else(|| ConversionError::InvalidData(format!("unrecognized bow graph clip {leaf}")))?;
        contract.source_skeleton_path = kf_path(first, "skeleton").replace(".kf", ".nif");
        Ok(Job::Graph { contract, decoded: Some(clip) })
    };
    for (leaf, stem, action) in [
        ("Bow_IdleHeld.hkx", "bowidle", WeaponClipAction::Aim),
        ("Bow_Equip.hkx", "bowequip", WeaponClipAction::Equip),
        ("Bow_Unequip.hkx", "bowunequip", WeaponClipAction::Unequip),
    ] {
        let (clip, _) = load_clip(&mut read, first, stem, Some(action))?;
        jobs.push(graph(leaf, clip)?);
    }
    let (attack, keys) = load_clip(&mut read, first, "bowattack", None)?;
    for (leaf, clip) in ATTACK_CLIPS.iter().zip(split_bow_attack(&attack, &keys)?) {
        jobs.push(graph(leaf, clip)?);
    }
    ranged::stage_ranged_jobs(
        RangedKind::Bow, first, set_id, &rig, &BOW, &HashMap::new(), jobs, source_meshes, target_root, meshes_root,
        donor_paths, graph_events, tracks,
    )
}

/// The draw, held pose and release `attack_source` plays, under the names of Skyrim's (`actor_clip_contract`).
const ATTACK_CLIPS: [&str; 3] = ["Bow_DrawLight.hkx", "Bow_IdleDrawn.hkx", "Bow_Release.hkx"];

/// The FO4 gun graph `donor_graph` with Oblivion's bow attack grafted in (`bow_graph::finish_profile`), playing `clips`; FO4's spine and above play the attack.
pub(crate) fn stage_bow_graph(
    donor_graph: &[u8],
    source_meshes: &Path,
    target_meshes: &Path,
    first: bool,
    clips: &[StagedSkyrimActorClip],
) -> Result<Vec<u8>, ConversionError> {
    let path = clips.first().ok_or(ConversionError::InvalidData("bow graph has no staged clips".into()))?;
    let skeleton = havok_native::animation::parsers::parse_skeleton_xml(&super::skyrim_weapons::unpack(&melee::read(
        &target_meshes.join(&path.contract.target_skeleton_path),
    )?)?)
    .map_err(ConversionError::external)?;
    let (_, keys) = load_clip(&mut super::tes_weapons::source_reader(source_root(source_meshes)), first, "bowattack", None)?;
    let sounds: Vec<_> = keys.iter().filter_map(|(_, text)| sound_play(text)).collect();
    let (source, bones) = attack_source(&skeleton, &sounds)?;
    bow_graph::finish_profile(donor_graph, &source, clips, &upper_weights(&skeleton)?, &bones, first, &ATTACK)
}

/// A `Sound: X` text key as the annotation FO4 plays it; the translate keeps each SOUN's EditorID on the SNDR it becomes.
fn sound_play(text: &str) -> Option<String> {
    let name = text.get(..6).filter(|prefix| prefix.eq_ignore_ascii_case("sound:")).map(|_| text[6..].trim())?;
    (!name.is_empty()).then(|| format!("SoundPlay.{name}"))
}

/// 1 for FO4's `Spine1` and every bone under it, 0 for the hips, legs, root and cameras.
fn upper_weights(skeleton: &SkeletonRecord) -> Result<Vec<f32>, ConversionError> {
    let spine = skeleton
        .bone_names
        .iter()
        .position(|bone| bone == "Spine1")
        .ok_or(ConversionError::Missing("FO4 Spine1".into()))?;
    Ok((0..skeleton.bone_names.len())
        .map(|bone| {
            let mut ancestor = bone as i32;
            while ancestor >= 0 && ancestor as usize != spine {
                ancestor = skeleton.parent_indices[ancestor as usize] as i32;
            }
            if ancestor >= 0 { 1.0 } else { 0.0 }
        })
        .collect())
}

/// Skyrim's bow aim as the graft imports it (`BSDirectAtModifier_Bow`): each bound member, its variable and initial value. The FO4 root graph drives all but the gains.
const AIM_BINDINGS: [(&str, &str, Option<f32>); 13] = [
    ("enable", "IsNPC", None),
    ("limitHeadingDegrees", "AimHeadingMax", Some(60.0)),
    ("limitPitchDegrees", "AimPitchMax", Some(90.0)),
    ("offsetHeadingDegrees", "BowAimOffsetHeading", Some(0.0)),
    ("offsetPitchDegrees", "BowAimOffsetPitch", Some(0.0)),
    ("onGain", "AimGainOn", Some(0.1)),
    ("offGain", "AimGainOff", Some(0.05)),
    ("directAtCameraX", "camerafromx", Some(0.0)),
    ("directAtCameraY", "camerafromy", Some(0.0)),
    ("directAtCameraZ", "camerafromz", Some(0.0)),
    ("active", "bAimActive", None),
    ("currentHeadingOffset", "AimHeadingCurrent", Some(0.0)),
    ("currentPitchOffset", "AimPitchCurrent", Some(0.0)),
];
const AIM: &str = "B21OblivionBowAim";
const AIM_DIRECT_AT: &str = "B21OblivionBowDirectAt";

/// Oblivion's bow attack as a source graph for the graft: Draw (0), Hold (1) and Release (2) under Skyrim's bow aim (`AIM_BINDINGS`), which turns
/// `skeleton`'s spine (`Spine1` to `Chest`) toward an NPC's target. Events index `eventNames`. Returns the graph and its bone indices (`skeleton`'s own).
fn attack_source(skeleton: &SkeletonRecord, sounds: &[String]) -> Result<(String, BTreeMap<usize, usize>), ConversionError> {
    use bow_graph::{escape, field, state, state_machine, transition, transition_array};
    const EVENTS: [&str; 6] = ["bowAttackStart", "attackRelease", "attackStop", "BowDrawn", "arrowAttach", "arrowRelease"];
    let event = |name: &str| EVENTS.iter().position(|known| *known == name).expect("attack event");
    let bone = |name: &str| {
        skeleton.bone_names.iter().position(|bone| bone == name).ok_or_else(|| ConversionError::Missing(format!("FO4 {name}")))
    };
    let (spine, chest) = (bone("Spine1")?, bone("Chest")?);
    let clip = |id: &str, name: &str, leaf: &str, mode: &str| {
        format!(
            "<hkobject name=\"{id}\" class=\"hkbClipGenerator\" signature=\"0x0d4cc9f6\">{}</hkobject>",
            [
                field("variableBindingSet", "null"),
                field("userData", "0"),
                field("name", name),
                field("animationBundleName", "null"),
                field("animationName", &format!("Animations\\{leaf}")),
                field("triggers", "null"),
                field("userPartitionMask", "0"),
                field("cropStartAmountLocalTime", "0"),
                field("cropEndAmountLocalTime", "0"),
                field("startTime", "0"),
                field("playbackSpeed", "1"),
                field("enforcedDuration", "0"),
                field("userControlledTimeFraction", "0"),
                field("animationBindingIndex", "-1"),
                field("mode", mode),
                field("flags", "0"),
            ]
            .concat()
        )
    };
    let objects = [
        state_machine("#0010", ATTACK_MACHINE, &["#0011", "#0012", "#0013"]),
        state("#0011", "B21OblivionBowDraw", 0, "#0021", "#0014"),
        state("#0012", "B21OblivionBowHold", 1, "#0022", "#0015"),
        state("#0013", "B21OblivionBowRelease", 2, "#0023", "null"),
        transition_array("#0014", &[transition(event("BowDrawn"), 1), transition(event("attackRelease"), 2)]),
        transition_array("#0015", &[transition(event("attackRelease"), 2)]),
        clip("#0021", "B21OblivionBowDrawClip", ATTACK_CLIPS[0], "MODE_SINGLE_PLAY"),
        clip("#0022", "B21OblivionBowHoldClip", ATTACK_CLIPS[1], "MODE_LOOPING"),
        clip("#0023", "B21OblivionBowReleaseClip", ATTACK_CLIPS[2], "MODE_SINGLE_PLAY"),
        format!(
            "<hkobject name=\"#0030\" class=\"hkbModifierList\">{}<hkparam name=\"modifiers\" numelements=\"1\">#0031</hkparam></hkobject>",
            [field("variableBindingSet", "null"), field("userData", "0"), field("name", AIM), field("enable", "1")].concat()
        ),
        format!(
            "<hkobject name=\"#0031\" class=\"BSDirectAtModifier\">{}</hkobject>",
            [
                field("variableBindingSet", "#0032"),
                field("userData", "0"),
                field("name", AIM_DIRECT_AT),
                field("enable", "1"),
                field("directAtTarget", "1"),
                field("sourceBoneIndex", &chest.to_string()),
                field("startBoneIndex", &spine.to_string()),
                field("endBoneIndex", &chest.to_string()),
                field("limitHeadingDegrees", "90"),
                field("limitPitchDegrees", "90"),
                field("offsetHeadingDegrees", "0"),
                field("offsetPitchDegrees", "0"),
                field("onGain", "0.05"),
                field("offGain", "0.05"),
                field("directAtCamera", "0"),
                field("directAtCameraX", "0"),
                field("directAtCameraY", "0"),
                field("directAtCameraZ", "0"),
                field("active", "0"),
                field("currentHeadingOffset", "0"),
                field("currentPitchOffset", "0"),
            ]
            .concat()
        ),
        format!(
            "<hkobject name=\"#0032\" class=\"hkbVariableBindingSet\"><hkparam name=\"bindings\" numelements=\"{}\">{}</hkparam>{}</hkobject>",
            AIM_BINDINGS.len(),
            AIM_BINDINGS
                .iter()
                .enumerate()
                .map(|(index, (member, _, _))| {
                    let row = [
                        field("memberPath", member),
                        field("variableIndex", &index.to_string()),
                        field("bitIndex", "-1"),
                        field("bindingType", "BINDING_TYPE_VARIABLE"),
                    ];
                    format!("<hkobject>{}</hkobject>", row.concat())
                })
                .collect::<String>(),
            field("indexOfBindingToEnable", "0"),
        ),
    ];
    let events: Vec<&str> = EVENTS.iter().copied().chain(sounds.iter().map(String::as_str)).collect();
    let names: String = events.iter().map(|name| format!("<hkcstring>{}</hkcstring>", escape(name))).collect();
    let flags = "<hkobject><hkparam name=\"flags\">0</hkparam></hkobject>".repeat(events.len());
    let variables: String = AIM_BINDINGS.iter().map(|(_, name, _)| format!("<hkcstring>{name}</hkcstring>")).collect();
    let (infos, values): (String, String) = AIM_BINDINGS
        .iter()
        .map(|(_, _, initial)| {
            let kind = if initial.is_some() { "VARIABLE_TYPE_REAL" } else { "VARIABLE_TYPE_BOOL" };
            (
                format!("<hkobject><hkparam name=\"role\"><hkobject><hkparam name=\"role\">ROLE_DEFAULT</hkparam><hkparam name=\"flags\">FLAG_NONE</hkparam></hkobject></hkparam><hkparam name=\"type\">{kind}</hkparam></hkobject>"),
                format!("<hkobject><hkparam name=\"value\">{}</hkparam></hkobject>", initial.map_or(0, |value| value.to_bits() as i32)),
            )
        })
        .unzip();
    let xml = format!(
        "<hkpackfile><hksection name=\"__data__\">\
         <hkobject name=\"#0001\" class=\"hkbBehaviorGraphStringData\"><hkparam name=\"eventNames\" numelements=\"{n}\">{names}</hkparam><hkparam name=\"variableNames\" numelements=\"{v}\">{variables}</hkparam></hkobject>\
         <hkobject name=\"#0002\" class=\"hkbBehaviorGraphData\"><hkparam name=\"variableInfos\" numelements=\"{v}\">{infos}</hkparam><hkparam name=\"eventInfos\" numelements=\"{n}\">{flags}</hkparam><hkparam name=\"wordVariableValues\" numelements=\"{v}\">{values}</hkparam></hkobject>\
         {}</hksection></hkpackfile>",
        objects.concat(),
        n = events.len(),
        v = AIM_BINDINGS.len(),
    );
    Ok((xml, [(spine, spine), (chest, chest)].into_iter().collect()))
}

/// Oblivion's bow attack as the graft plays it: the draw (start to `Hold`), the `Hold` pose held, and the release (`Release` to the end), with `arrowAttach`, `BowDrawn`,
/// `arrowRelease` and `attackStop` at fixed offsets. `Sound:` keys play before `Hold` in the draw, else in the release.
fn split_bow_attack(clip: &AnimationClip, keys: &[(f64, String)]) -> Result<[AnimationClip; 3], ConversionError> {
    let [attach, hold, release] = ["Attach", "Hold", "Release"].map(|name| key_time(keys, name));
    let (attach, hold, release) = (attach?, hold?, release?);
    if !(attach < hold - FRAME && hold <= release && release < clip.duration - 2.0 * FRAME) {
        return Err(ConversionError::InvalidData(format!(
            "Oblivion bow attack keys out of order: Attach {attach}, Hold {hold}, Release {release}, end {}",
            clip.duration
        )));
    }
    let end = clip.duration - release;
    let sounds: Vec<_> = keys.iter().filter_map(|(time, text)| Some((*time, sound_play(text)?))).collect();
    let mut draw = vec![(attach, "arrowAttach"), (hold - FRAME, "BowDrawn")];
    let mut shot = vec![(FRAME, "arrowRelease"), (end - FRAME, "attackStop")];
    for (time, sound) in &sounds {
        if *time < hold {
            draw.push((*time, sound));
        } else {
            shot.push(((time - release).max(0.0), sound));
        }
    }
    Ok([segment(clip, 0.0, hold, &draw)?, held(clip, hold), segment(clip, release, clip.duration, &shot)?])
}

/// Oblivion's staff cast as the right-hand casting clips (`hand_states` stems, in `CASTING` order): the charge up to `Hit`, the `Hit` pose held, and the release from `Hit`;
/// the pre-clips and the release end on `B21MAG_NextClip` a frame before their end.
fn split_staff_cast(clip: &AnimationClip, keys: &[(f64, String)]) -> Result<Vec<(&'static str, AnimationClip)>, ConversionError> {
    let hit = key_time(keys, "Hit")?;
    if !(2.0 * FRAME < hit && hit < clip.duration - 2.0 * FRAME) {
        return Err(ConversionError::InvalidData(format!("Oblivion staff cast Hit {hit} outside its {} s", clip.duration)));
    }
    let charge = segment(clip, 0.0, hit, &[(0.0, "BeginCastRight"), (hit - FRAME, NEXT_CLIP)])?;
    let release = segment(clip, hit, clip.duration, &[(FRAME, "MRh_SpellFire_Event"), (clip.duration - hit - FRAME, NEXT_CLIP)])?;
    let hold = held(clip, hit);
    Ok(vec![
        ("MAG_PreChargeRight", charge.clone()),
        ("MAG_ChargeLoopRight", hold.clone()),
        ("MAG_ReadyLoopRight", hold.clone()),
        ("MAG_ReleaseRight", release),
        ("MAG_PreConcentrationRight", charge),
        ("MAG_ConcentrationRight", hold),
    ])
}

#[allow(clippy::too_many_arguments)]
pub(in crate::phase::animations) fn stage_melee_set(
    profile: &MeleeProfile,
    first: bool,
    set_id: &str,
    source_meshes: &Path,
    target_root: &Path,
    meshes_root: &Path,
    donor_paths: &[String],
    graph_events: &HashSet<String>,
    tracks: &VanillaTracks,
) -> Result<StagedActorSet, ConversionError> {
    let target_meshes = target_root.join("meshes");
    let mut read = super::tes_weapons::source_reader(source_root(source_meshes));
    let clips = set_clips(profile, first);
    let idle = melee::vanilla_clip(&target_meshes, profile, first, "Idle").ok_or(ConversionError::Missing("FO4 melee idle".into()))?;
    let stance = clips.iter().find(|(stem, _, _)| *stem == "Idle").ok_or(ConversionError::Missing("Oblivion set idle".into()))?;
    let rig = rig(&mut read, &target_meshes, first, &stance.1, &idle)?;
    let weapon = if profile.key == "Staff" { &STAFF } else { &MELEE };
    #[cfg(test)]
    if profile.key == "Staff" {
        assert_basis_calibration(&rig, &STAFF[0]);
    }
    let mut jobs = Vec::new();
    for (stem, kf, action) in clips {
        let (clip, _) = load_clip(&mut read, first, &kf, Some(action))?;
        jobs.push(SetClip { stem, source: kf_path(first, &kf), clip: SourceClip::Decoded(clip) });
    }
    melee::stage_melee_jobs(
        profile, first, set_id, &rig, weapon, &HashMap::new(), jobs, target_root, meshes_root, donor_paths, graph_events,
        tracks,
    )
}

pub(crate) fn stage_staff_casts(
    first: bool,
    prefix: &str,
    source_meshes: &Path,
    target_meshes: &Path,
) -> Result<(StagedClips, Vec<(String, Vec<u8>)>), ConversionError> {
    let profile = melee::melee_profile(8).ok_or(ConversionError::Missing("Staff profile".into()))?;
    let mut read = super::tes_weapons::source_reader(source_root(source_meshes));
    let idle = melee::vanilla_clip(target_meshes, &profile, first, "Idle").ok_or(ConversionError::Missing("FO4 staff idle".into()))?;
    let rig = rig(&mut read, target_meshes, first, "staffidle", &idle)?;
    // FO4's 3P camera rides the Camera bone (melee::copy_camera): without its track the camera sits in the head.
    let camera = (!first)
        .then(|| melee::read(&idle).and_then(|bytes| melee::decode_reference_clip(&bytes, &rig.skeletons.target_record)))
        .transpose()?;
    let (attack, keys) = load_clip(&mut read, first, "staffattackright", None)?;
    let folder = hand_states::clip_folder(Kind::Staff, first, prefix);
    let mut staged = StagedClips { folder, clips: Vec::new(), receipts: Vec::new(), attachment_events: Vec::new() };
    let mut assets = Vec::new();
    for (stem, clip) in split_staff_cast(&attack, &keys)? {
        let output = format!("{}/{stem}.hkx", staged.folder);
        let (bytes, encoded) = melee::encode_clip(&rig, &clip, clip.events.clone(), &STAFF, None, None, camera.as_ref(), 0.0, &output)?;
        staged.receipts.push(json!({
            "stem": stem, "source": kf_path(first, "staffattackright"), "output": output, "duration": encoded.duration,
            "events": encoded.events.iter().map(|event| format!("{:.3}:{}", event.time, event.text)).collect::<Vec<_>>(),
        }));
        staged.clips.push(output.clone());
        assets.push((output, bytes));
    }
    Ok((staged, assets))
}

fn source_root(source_meshes: &Path) -> &Path {
    source_meshes.parent().unwrap_or(source_meshes)
}

fn kf_path(first: bool, stem: &str) -> String {
    format!("meshes/characters/{}/{stem}.kf", if first { "_1stperson" } else { "_male" })
}

/// One Oblivion KF on its rig and its text keys (seconds); `action` lowers the keys into the clip's events. The accumulation root sits at the origin.
/// The first-person KFs key the body on the rig's own `Bip` bone (under `Bip01 NonAccum`), whose motion the retarget hands to the next mapped bone.
pub(crate) fn load_clip(
    read: &mut impl FnMut(&str) -> Result<Vec<u8>, ConversionError>,
    first: bool,
    stem: &str,
    action: Option<WeaponClipAction>,
) -> Result<(AnimationClip, Vec<(f64, String)>), ConversionError> {
    let path = kf_path(first, stem);
    let bytes = read(&path)?;
    let mut clip = parse_kf_bytes(&bytes, &path).map_err(ConversionError::external)?;
    let sequence = parse_fnv_creature_kf(&bytes, &path, None, None).map_err(ConversionError::external)?;
    neutralize_accum_root(&mut clip);
    clip.events = match action {
        Some(action) => build_weapon_event_contract(&FIELDS, action, &sequence, &HashMap::new())?
            .annotations
            .into_iter()
            .map(|annotation| AnimationEvent { time: annotation.time, source_time: annotation.time, text: annotation.text })
            .collect(),
        None => Vec::new(),
    };
    let keys = sequence
        .text_keys
        .iter()
        .flat_map(|key| {
            let time = (key.time - sequence.start_time) / sequence.frequency;
            key.text.lines().map(str::trim).filter(|text| !text.is_empty()).map(move |text| (time, text.to_string()))
        })
        .collect();
    Ok((clip, keys))
}

fn key_time(keys: &[(f64, String)], name: &str) -> Result<f64, ConversionError> {
    keys.iter()
        .find(|(_, text)| text.eq_ignore_ascii_case(name))
        .map(|(time, _)| *time)
        .ok_or_else(|| ConversionError::Missing(format!("Oblivion text key {name}")))
}

/// `clip` from `start` to `end` seconds, carrying `events` (seconds from `start`).
fn segment(clip: &AnimationClip, start: f64, end: f64, events: &[(f64, &str)]) -> Result<AnimationClip, ConversionError> {
    let mut part = slice_clip(clip, start, end, false)?;
    for channel in &mut part.channels {
        // slice_clip gives an unkeyed track two empty keys.
        for keys in [&mut channel.rotations, &mut channel.translations, &mut channel.scales] {
            keys.retain(|key| !key.value.is_empty());
        }
    }
    part.source_start_time = 0.0;
    part.source_stop_time = part.duration;
    part.events = events.iter().map(|(time, text)| AnimationEvent { time: *time, source_time: *time, text: (*text).into() }).collect();
    part.events.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(part)
}

fn held(clip: &AnimationClip, time: f64) -> AnimationClip {
    let mut held = clip.clone();
    for channel in &mut held.channels {
        for keys in [&mut channel.rotations, &mut channel.translations, &mut channel.scales] {
            if !keys.is_empty() {
                let value = interp_keyframes(keys, time);
                *keys = [0.0, HOLD_SECONDS]
                    .map(|time| AnimationKeyframe { time, value: value.clone(), interpolation: Interpolation::Linear })
                    .into();
            }
        }
    }
    held.float_channels.clear();
    held.events.clear();
    held.duration = HOLD_SECONDS;
    held.source_start_time = 0.0;
    held.source_stop_time = HOLD_SECONDS;
    held
}

/// Oblivion's rig and FO4's of one perspective for the shared weapon pipeline (the sets and the shield block), as `melee::load_rig` sets up Skyrim's.
/// `idle` and `fo4_idle` rest the 3P collarbones; the 1P hands are matched to the camera, and `Camera01` rests where `idle` keys it and plays onto FO4's `Camera`.
pub(crate) fn rig(
    read: &mut impl FnMut(&str) -> Result<Vec<u8>, ConversionError>,
    target_meshes: &Path,
    first: bool,
    idle: &str,
    fo4_idle: &Path,
) -> Result<Rig, ConversionError> {
    let (idle, _) = load_clip(read, first, idle, None)?;
    let mut pose = super::tes_weapons::oblivion_pose(read, first)?;
    let mut map = super::tes_weapons::oblivion_bone_map()?;
    // `load_clip` puts the accumulation root at the actor origin, not at its bind: mapped onto FO4's Root it would turn and lower
    // Root and every camera under it.
    map.remove("Bip01");
    map.extend(THUMBS.iter().map(|(from, to)| (from.to_string(), to.to_string())));
    if first {
        camera_on_root(&mut pose, &idle)?;
        map.insert(OBLIVION_BONES.camera.into(), "Camera".into());
    }
    let skeletons = super::tes_weapons::oblivion_skeletons(pose, target_meshes, first)?;
    let scale = legacy_weapon_scale(&skeletons.source, &skeletons.target, first, &OBLIVION_BONES)?;
    let rest = if first {
        None
    } else {
        let target = melee::decode_reference_clip(&melee::read(fo4_idle)?, &skeletons.target_record)?;
        Some((sample_pose(&idle, &skeletons.source, 0.0).all_model(), sample_pose(&target, &skeletons.target, 0.0).all_model()))
    };
    let reference = weapon_retarget_reference(
        &skeletons.target,
        &skeletons.source,
        &map,
        &OBLIVION_BONES,
        rest.as_ref().map(|(source, target)| (source.as_slice(), target.as_slice())),
    );
    Ok(Rig { first, skeletons, map, reference, scale, bones: &OBLIVION_BONES })
}

/// The shipped `basis` of `mapping` against `rig`: the source weapon bone's bind turn from the FO4 bone's on the knuckle-aligned retarget reference.
#[cfg(test)]
fn assert_basis_calibration(rig: &Rig, (bones, basis): &([&str; 4], [f32; 4])) {
    let model = |skeleton: &PoseSkeleton, name: &str| {
        let bone = skeleton.bone_names.iter().position(|bone| bone == name).expect("weapon bone");
        Pose::from_reference(skeleton.clone()).all_model()[bone].rotation
    };
    let measured = quat_mul(&quat_conjugate(&model(&rig.reference, bones[1])), &model(&rig.skeletons.source, bones[0]));
    let alignment: f32 = basis.iter().zip(measured).map(|(a, b)| a * b).sum();
    let degrees = 2.0 * alignment.abs().min(1.0).acos().to_degrees();
    assert!(degrees < 2.0, "{} -> {} basis off by {degrees:.2} deg (first={}): measured {measured:?}", bones[0], bones[1], rig.first);
}

/// The first-person KFs key `Camera01` relative to `Bip01`, not to the head: it moves under `Bip01`, resting where the bind put it or `idle` keys it.
fn camera_on_root(pose: &mut PoseSkeleton, idle: &AnimationClip) -> Result<(), ConversionError> {
    let bone = |name: &str| {
        pose.bone_names
            .iter()
            .position(|bone| bone == name)
            .ok_or_else(|| ConversionError::Missing(format!("Oblivion bone {name}")))
    };
    let (camera, root) = (bone(OBLIVION_BONES.camera)?, bone("Bip01")?);
    if root > camera {
        return Err(ConversionError::InvalidData("Oblivion Bip01 follows its camera".into()));
    }
    let world = Pose::from_reference(pose.clone()).all_model();
    let inverse = quat_conjugate(&world[root].rotation);
    let offset = std::array::from_fn(|axis| world[camera].translation[axis] - world[root].translation[axis]);
    let local = &mut pose.reference_local[camera];
    local.rotation = quat_mul(&inverse, &world[camera].rotation);
    local.translation = quat_rotate(&inverse, &offset);
    if let Some(channel) = idle.channels.iter().find(|channel| channel.bone_name == OBLIVION_BONES.camera) {
        let first = |keys: &[AnimationKeyframe]| keys.first().map(|key| key.value.iter().map(|value| *value as f32).collect::<Vec<_>>());
        if let Some(value) = first(&channel.rotations).filter(|value| value.len() == 4) {
            local.rotation = [value[0], value[1], value[2], value[3]];
        }
        if let Some(value) = first(&channel.translations).filter(|value| value.len() == 3) {
            local.translation = [value[0], value[1], value[2]];
        }
    }
    pose.parent_indices[camera] = root as i32;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::BoneChannel;

    fn keyed(times: &[f64]) -> AnimationClip {
        let key = |time: f64| AnimationKeyframe { time, value: vec![time, 0.0, 0.0], interpolation: Interpolation::Linear };
        AnimationClip {
            duration: *times.last().unwrap(),
            channels: vec![BoneChannel {
                bone_name: "Bip01 Spine".into(),
                translations: times.iter().map(|&time| key(time)).collect(),
                rotations: Vec::new(),
                scales: Vec::new(),
            }],
            ..Default::default()
        }
    }

    fn keys(pairs: &[(f64, &str)]) -> Vec<(f64, String)> {
        pairs.iter().map(|(time, text)| (*time, text.to_string())).collect()
    }

    fn events(clip: &AnimationClip) -> Vec<(f64, &str)> {
        clip.events.iter().map(|event| ((event.time * 1000.0).round() / 1000.0, event.text.as_str())).collect()
    }

    #[test]
    fn bow_attack_splits_into_draw_hold_and_release() {
        let clip = keyed(&[0.0, 0.5, 1.0, 1.4, 2.0]);
        let source = keys(&[
            (0.033, "Sound: WPNBowDraw"),
            (0.267, "Attach"),
            (1.367, "Hold"),
            (1.433, "Release"),
            (1.43301, "Sound: bowShoot"),
        ]);
        let [draw, hold, release] = split_bow_attack(&clip, &source).unwrap();
        assert!((draw.duration - 1.367).abs() < 1e-9);
        assert_eq!(events(&draw), [(0.033, "SoundPlay.WPNBowDraw"), (0.267, "arrowAttach"), (1.334, "BowDrawn")]);
        assert_eq!(draw.channels[0].translations.last().unwrap().value[0], 1.367, "the draw ends on the Hold pose");
        assert!(draw.channels[0].rotations.is_empty(), "an unkeyed track stays unkeyed");
        assert_eq!(hold.duration, HOLD_SECONDS);
        assert!(hold.events.is_empty());
        assert!(hold.channels[0].translations.iter().all(|key| key.value[0] == 1.367), "the hold keeps the Hold pose");
        assert!((release.duration - (2.0 - 1.433)).abs() < 1e-9);
        assert_eq!(events(&release), [(0.0, "SoundPlay.bowShoot"), (0.033, "arrowRelease"), (0.534, "attackStop")]);
        assert_eq!(release.channels[0].translations[0].value[0], 1.433, "the release starts on the Release pose");
        assert!(split_bow_attack(&clip, &keys(&[(1.0, "Attach"), (0.5, "Hold"), (1.4, "Release")])).is_err());
        assert!(split_bow_attack(&clip, &keys(&[(0.2, "Attach"), (1.0, "Hold")])).is_err());
    }

    #[test]
    fn staff_cast_fills_every_casting_state_from_one_clip() {
        let clip = keyed(&[0.0, 0.5, 1.067]);
        let clips = split_staff_cast(&clip, &keys(&[(0.433, "Hit"), (1.033, "a:R")])).unwrap();
        let stems: Vec<_> = clips.iter().map(|(stem, _)| *stem).collect();
        let wanted: Vec<_> = hand_states::casting_surgery(&["Right"]).states.into_iter().map(|state| state.clip).collect();
        assert_eq!(stems, wanted, "one clip per Right casting state");
        let clip = |stem: &str| &clips.iter().find(|(known, _)| *known == stem).unwrap().1;
        for stem in ["MAG_PreChargeRight", "MAG_PreConcentrationRight"] {
            assert!((clip(stem).duration - 0.433).abs() < 1e-9);
            assert_eq!(events(clip(stem)), [(0.0, "BeginCastRight"), (0.4, NEXT_CLIP)]);
        }
        for stem in ["MAG_ChargeLoopRight", "MAG_ReadyLoopRight", "MAG_ConcentrationRight"] {
            assert!(clip(stem).events.is_empty() && clip(stem).duration == HOLD_SECONDS);
            assert!((clip(stem).channels[0].translations[0].value[0] - 0.433).abs() < 1e-9, "{stem} holds the Hit pose");
        }
        assert_eq!(events(clip("MAG_ReleaseRight")), [(0.033, "MRh_SpellFire_Event"), (0.601, NEXT_CLIP)]);
    }

    fn fo4_skeleton() -> SkeletonRecord {
        let names = ["Root", "COM", "Pelvis", "LLeg_Thigh", "Spine1", "Spine2", "Chest", "RArm_Hand", "Weapon", "Camera"];
        let parents = [-1, 0, 1, 2, 1, 4, 5, 6, 7, 0];
        SkeletonRecord {
            name: "Root".into(),
            bone_count: names.len(),
            bone_names: names.map(String::from).into(),
            parent_indices: parents.into(),
            reference_pose: Vec::new(),
            lock_translation: Vec::new(),
            float_count: 0,
            float_slots: Vec::new(),
            reference_floats: Vec::new(),
            partition_names: Vec::new(),
        }
    }

    /// The whole Oblivion path on real data: staged sets pack, re-read and pass FO4's signature check, and every WEAP gets its set's keyword.
    #[test]
    #[ignore = "requires extracted Oblivion Remastered and FO4 meshes (B21_REPO) and the installed Fallout4.esm"]
    fn installed_weapons_stage_register_and_validate() {
        use conv_legacy_model::formkey_mapper::MapperOptions;
        use conv_legacy_model::ids::SubrecordSig;
        use conv_legacy_model::record::FieldEntry;
        use esp_authoring_core::plugin_runtime::{plugin_handle_add_master_native, plugin_handle_load_index_native, plugin_handle_new_native};
        let repo = std::env::var_os("B21_REPO").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."), std::path::PathBuf::from);
        let (source, target_root) = (repo.join("extracted/oblivionremastered"), repo.join("extracted/fo4"));
        let master = plugin_handle_load_index_native("C:/Games/Fallout 4/Data/Fallout4.esm", Some("fo4"), None, None).unwrap();
        let handle = plugin_handle_new_native("B21_OblivionBowTest.esp", Some("fo4")).unwrap();
        plugin_handle_add_master_native(handle, "Fallout4.esm", None).unwrap();
        let out = tempfile::tempdir().unwrap();
        let mut interner = StringInterner::new();
        let options = MapperOptions {
            output_plugin_name: "B21_OblivionBowTest.esp".into(),
            target_master_names: vec!["Fallout4.esm".into()],
            ..Default::default()
        };
        let mut mapper = FormKeyMapper::new([], options, &mut interner);
        let mut session = crate::session::open_session(handle, None).unwrap();
        let schema = session.schema().unwrap();
        let fixture = mapper.interner.intern("__oblivion_weapon_fixture__");
        for kind in [1u8, 5, 7, 8] {
            let mut dnam = vec![0u8; 132];
            dnam[54] = kind;
            let key = mapper.allocate_or_resolve(FormKey { local: kind.into(), plugin: fixture }, None, SigCode(*b"WEAP"));
            let mut weapon = Record::new(SigCode(*b"WEAP"), key);
            weapon.fields.push(FieldEntry { sig: SubrecordSig(*b"DNAM"), value: FieldValue::Bytes(dnam.into()) });
            session.add_record(weapon, &schema, mapper.interner).unwrap();
        }
        let config = FixupConfig { target_master_handle_ids: vec![master], mod_path: Some(out.path().into()), ..Default::default() };
        let (report, registrations) =
            convert(&mut session, &mut mapper, &config, "B21_ImperialCity", &source, &target_root, out.path(), Some(4), None).unwrap();
        eprintln!("report: {} assets, {} records added, {} changed", report.assets_written, report.records_added, report.records_changed);
        let meshes = out.path().join("data/meshes");
        let mut files = Vec::new();
        let mut pending = vec![meshes.clone()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                if source_vfs::is_dir(&entry.path()) { pending.push(entry.path()) } else { files.push(entry.path()) }
            }
        }
        let (mut graphs, mut grafted, mut clips) = (0, 0, BTreeMap::<String, usize>::new());
        for path in &files {
            let relative = path.strip_prefix(&meshes).unwrap().to_string_lossy().replace('\\', "/");
            if relative.contains("/Behaviors/") {
                let xml = havok_native::api::havok_hkx_to_xml(&source_vfs::read(path).unwrap()).unwrap_or_else(|error| panic!("{relative}: {error}"));
                crate::source_rig::validate_fo4_havok_xml_signatures(&xml).unwrap_or_else(|error| panic!("{relative}: {error}"));
                let repacked = havok_native::api::havok_xml_to_hkx(&xml).unwrap_or_else(|error| panic!("{relative}: {error}"));
                assert_eq!(havok_native::api::havok_hkx_to_xml(&repacked).unwrap(), xml, "{relative} round-trips");
                if xml.contains(ATTACK_MACHINE) {
                    bow_graph::validate(&xml, &[ATTACK_MACHINE]).unwrap_or_else(|error| panic!("{relative}: {error}"));
                    grafted += 1;
                }
                graphs += 1;
            } else {
                *clips.entry(relative.rsplit_once('/').unwrap().0.to_string()).or_default() += 1;
            }
        }
        eprintln!("{graphs} graphs ({grafted} with the bow attack); clips per folder: {clips:#?}");
        assert_eq!(grafted, 2, "the 3P and 1P gun graph clones carry the attack");
        for set in ["Bow", "Staff", "OneHand", "TwoHand"] {
            for first in [false, true] {
                let folder = format!("{}/Animations/B21_ImperialCity_Weapons/{set}", melee::actor_root(first));
                assert!(clips.get(&folder).is_some_and(|count| *count > 0), "{folder}: no clips");
            }
        }
        for first in [false, true] {
            for (set, profile) in [("OneHand", melee_set(1).unwrap()), ("TwoHand", melee_set(5).unwrap())] {
                let folder = format!("{}/Animations/B21_ImperialCity_Weapons/{set}", melee::actor_root(first));
                for (stem, _, _) in set_clips(&profile, first) {
                    assert!(meshes.join(format!("{folder}/{stem}.hkx")).is_file(), "{folder}/{stem}");
                }
            }
            let staff = format!("{}/Animations/B21_ImperialCity_Weapons/Staff", melee::actor_root(first));
            for stem in ["MAG_PreChargeRight", "MAG_ReleaseRight", "Equip", "UnEquip", "Idle"] {
                assert!(meshes.join(format!("{staff}/{stem}.hkx")).is_file(), "{staff}/{stem}");
            }
            let bow = format!("{}/Animations/B21_ImperialCity_Weapons/Bow", melee::actor_root(first));
            for leaf in ["bow_drawlight", "bow_idledrawn", "bow_release", "bow_equip", "bow_unequip", "bow_idleheld", "WPNIdleReady"] {
                assert!(meshes.join(format!("{bow}/{leaf}.hkx")).is_file(), "{bow}/{leaf}");
            }
            let fo4_idle = melee::vanilla_clip(&target_root.join("meshes"), &melee::melee_profile(8).unwrap(), first, "Idle").unwrap();
            let skeletons = rig(&mut super::super::tes_weapons::source_reader(&source), &target_root.join("meshes"), first, "bowidle", &fo4_idle)
                .unwrap()
                .skeletons;
            let one_hand = format!("{}/Animations/B21_ImperialCity_Weapons/OneHand", melee::actor_root(first));
            for clip in [format!("{bow}/bow_drawlight.hkx"), format!("{bow}/WPNIdleReady.hkx"), format!("{staff}/Idle.hkx"), format!("{one_hand}/Idle.hkx")] {
                let decoded = melee::decode_reference_clip(&source_vfs::read(meshes.join(&clip)).unwrap(), &skeletons.target_record).unwrap();
                for step in 0..=4 {
                    let root = sample_pose(&decoded, &skeletons.target, decoded.duration * f64::from(step) / 4.0).all_model()[0].clone();
                    let turn = 2.0 * root.rotation[3].abs().min(1.0).acos().to_degrees();
                    let shift = root.translation.iter().map(|value| value * value).sum::<f32>().sqrt();
                    assert!(turn < 0.1 && shift < 0.1, "{clip}: Root turned {turn} deg, moved {shift}");
                }
            }
        }
        let manifest: serde_json::Value =
            serde_json::from_slice(&source_vfs::read(out.path().join("debug/oblivion_weapon_animations.json")).unwrap()).unwrap();
        let mut swings = 0;
        for set in manifest["clips"].as_array().unwrap() {
            for clip in set["clips"].as_array().into_iter().flatten() {
                let omitted = &clip["omitted_actor_channels"];
                let dropped = &clip["dropped_source_events"];
                eprintln!("{} {}: {} s, events {}, omitted {omitted}, dropped {dropped}", set["id"], clip["source"], clip["duration"], clip["events"]);
                if set["melee_set"].as_str().is_some_and(|set| set.ends_with("Hand")) && clip["stem"].as_str().is_some_and(|stem| stem.starts_with("Attack")) {
                    let events: Vec<_> = clip["events"].as_array().unwrap().iter().filter_map(|event| event.as_str()?.split_once(':').map(|(_, text)| text)).collect();
                    for wanted in ["weaponSwing", "HitFrame", "attackStop"] {
                        assert!(events.contains(&wanted), "{} {}: {wanted} in {events:?}", set["id"], clip["stem"]);
                    }
                    swings += 1;
                }
            }
        }
        assert!(swings > 0, "the melee sets' swings are in the manifest");
        for registration in &registrations {
            super::super::skyrim_weapons::phase::registered_set_keyword(&mut session, &schema, &mut mapper, registration)
                .unwrap_or_else(|error| panic!("{}: {error}", registration.editor_id));
        }
        assert_eq!(registrations.len(), 4, "one WEAP per set");
        let keys: Vec<_> = ["KYWD", "RACE", "IDLE"]
            .iter()
            .flat_map(|sig| session.form_keys_of_sig(SigCode(sig.as_bytes().try_into().unwrap()), mapper.interner).unwrap())
            .collect();
        let editor_ids: Vec<String> = keys
            .iter()
            .filter_map(|key| session.record_decoded(key, &schema, mapper.interner).unwrap().eid)
            .filter_map(|eid| mapper.interner.resolve(eid).map(str::to_string))
            .collect();
        eprintln!("records: {editor_ids:?}");
        for wanted in ["B21_ImperialCity_OblivionWeapon_BowWeaponAnimationKeyword", "B21_ImperialCity_OblivionWeapon_StaffWeaponAnimationKeyword",
            "B21_ImperialCity_OblivionWeapon_OneHandWeaponAnimationKeyword", "B21_ImperialCity_OblivionWeapon_TwoHandWeaponAnimationKeyword",
            "B21_ImperialCity_OblivionBowAttack", "B21_ImperialCity_OblivionBowCancel"] {
            assert!(editor_ids.iter().any(|eid| eid == wanted), "{wanted} in {editor_ids:?}");
        }
    }

    #[test]
    fn bow_attack_source_draws_holds_and_releases() {
        let (xml, bones) = attack_source(&fo4_skeleton(), &["SoundPlay.bowShoot".into()]).unwrap();
        assert_eq!(bones, [(4, 4), (6, 6)].into_iter().collect(), "the aim names FO4 Spine1 and Chest by FO4 index");
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let param = |node: roxmltree::Node, name: &str| {
            node.children().find(|child| child.attribute("name") == Some(name)).and_then(|child| child.text()).unwrap_or("").to_string()
        };
        let object = |id: &str| doc.descendants().find(|node| node.attribute("name") == Some(id)).unwrap();
        let events: Vec<_> = object("#0001").descendants().filter(|node| node.has_tag_name("hkcstring")).map(|node| node.text().unwrap()).collect();
        let machine = object("#0010");
        assert_eq!(param(machine, "name"), ATTACK_MACHINE);
        assert_eq!(param(machine, "startStateId"), "0");
        let mut graph = Vec::new();
        for state in param(machine, "states").split_whitespace().map(object) {
            let clip = object(&param(state, "generator"));
            let transitions = param(state, "transitions");
            let exits: Vec<_> = if transitions == "null" {
                Vec::new()
            } else {
                object(&transitions)
                    .descendants()
                    .filter(|node| node.children().any(|child| child.attribute("name") == Some("toStateId")))
                    .map(|row| (events[param(row, "eventId").parse::<usize>().unwrap()], param(row, "toStateId")))
                    .collect()
            };
            graph.push((param(state, "stateId"), param(clip, "animationName"), param(clip, "mode"), exits));
        }
        let exit = |event: &'static str, to: &str| (event, to.to_string());
        assert_eq!(graph, [
            ("0".into(), "Animations\\Bow_DrawLight.hkx".into(), "MODE_SINGLE_PLAY".into(), vec![exit("BowDrawn", "1"), exit("attackRelease", "2")]),
            ("1".into(), "Animations\\Bow_IdleDrawn.hkx".into(), "MODE_LOOPING".into(), vec![exit("attackRelease", "2")]),
            ("2".into(), "Animations\\Bow_Release.hkx".into(), "MODE_SINGLE_PLAY".into(), vec![]),
        ]);
        for event in ["arrowAttach", "arrowRelease", "attackStop", "bowAttackStart", "SoundPlay.bowShoot"] {
            assert!(events.contains(&event), "{event}: the clips' cues and the graft's entry");
        }
        let aim = object("#0030");
        assert_eq!((param(aim, "name").as_str(), param(aim, "modifiers").as_str()), (AIM, "#0031"));
        let direct_at = object("#0031");
        let bone_params: Vec<_> = ["sourceBoneIndex", "startBoneIndex", "endBoneIndex"].map(|name| param(direct_at, name)).into();
        assert_eq!(bone_params, ["6", "4", "6"], "Chest aims, from Spine1 up");
        let variables: Vec<_> = object("#0001")
            .children()
            .find(|node| node.attribute("name") == Some("variableNames"))
            .unwrap()
            .children()
            .filter_map(|node| node.text())
            .collect();
        let bound: Vec<_> = object(&param(direct_at, "variableBindingSet"))
            .descendants()
            .filter(|node| node.children().any(|child| child.attribute("name") == Some("memberPath")))
            .map(|row| (param(row, "memberPath"), variables[param(row, "variableIndex").parse::<usize>().unwrap()]))
            .collect();
        assert_eq!(bound[0], ("enable".to_string(), "IsNPC"), "an NPC aims at its target, as Skyrim's bows do");
        assert!(bound.contains(&("directAtCameraZ".to_string(), "camerafromz")));
        assert_eq!(bound.len(), AIM_BINDINGS.len());
    }
}
