//! Starfield weapon animations: a weapon's own human `.af` clips become FO4 1P/3P Havok clips on FO4's character skeletons.
//! `.af` keys are deltas on the rig reference (rotation = ref * key, translation = ref + key); additive clips are deltas on their stance idle.
//! Weapon parts are FO4 skeleton bones keyed from the receiver nodes ([`nif_core_native::sf_weapon_nodes`]), at the receiver's rest in every clip.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use havok_native::animation::parsers::SkeletonRecord;
use havok_native::animation::pose::{PoseSkeleton, QsTransform, quat_conjugate, quat_mul, quat_normalize, quat_rotate};
use havok_native::starfield_anim::af::{AfClip, AfTarget, decode_af};
use havok_native::starfield_anim::afx::{AfxData, parse_afx_str};
use havok_native::starfield_anim::rig::{RigData, parse_rig_bytes};
use nif_core_native::model::{NifFile, NifValue};

use super::weapon_retarget::{
    align_hands, lift_forearm_roll, pair_forearm_twist, pin_hands, place_source_weapon, retarget_weapon_clip, sample_pose, straighten_fingers,
    target_reference_pose,
};
use super::{AnimationClip, AnimationEvent, AnimationKeyframe, BoneChannel, Interpolation};

pub(crate) const UNITS_PER_METRE: f32 = 69.99125;
const FPS: f64 = 30.0;

/// Starfield human bone -> FO4 character bone, left and centre; [`bone_map`] adds the right side. Twist bones are left out: Starfield drives them from the wrist at runtime.
const BONE_MAP: &[(&str, &str)] = &[
    ("Root", "Root"),
    ("COM", "COM"),
    ("C_Hips", "Pelvis"),
    ("C_Spine", "SPINE1"),
    ("C_Spine1", "SPINE2"),
    ("C_Chest", "Chest"),
    ("C_Neck", "Neck"),
    ("C_Head", "HEAD"),
    ("Weapon", "Weapon"),
    ("WeaponLeft", "WeaponLeft"),
    ("AnimObjectA", "AnimObjectA"),
    ("AnimObjectB", "AnimObjectB"),
    ("L_Thigh", "LLeg_Thigh"),
    ("L_Calf", "LLeg_Calf"),
    ("L_Foot", "LLeg_Foot"),
    ("L_Toe", "LLeg_Toe1"),
    ("L_Clavicle", "LArm_Collarbone"),
    ("L_Biceps", "LArm_UpperArm"),
    ("L_Forearm", "LArm_ForeArm1"),
    ("L_Wrist", "LArm_Hand"),
    ("L_AnimObject1", "AnimObjectL1"),
    ("L_AnimObject2", "AnimObjectL2"),
    ("L_AnimObject3", "AnimObjectL3"),
];
const FINGERS: &[(&str, u8)] = &[("Thumb", 1), ("Index", 2), ("Middle", 3), ("Ring", 4), ("Pinky", 5)];

/// `align_hands` knuckle frames: (Starfield hand, index, middle, pinky), (FO4 ...).
const HANDS: [[[&str; 4]; 2]; 2] = [
    [["R_Wrist", "R_Index", "R_Middle", "R_Pinky"], ["RArm_Hand", "RArm_Finger21", "RArm_Finger31", "RArm_Finger51"]],
    [["L_Wrist", "L_Index", "L_Middle", "L_Pinky"], ["LArm_Hand", "LArm_Finger21", "LArm_Finger31", "LArm_Finger51"]],
];

pub(crate) fn bone_map(first_person: bool) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut add = |sf: String, fo4: String| {
        map.insert(sf, fo4);
    };
    for (sf, fo4) in BONE_MAP {
        add(sf.to_string(), fo4.to_string());
        if let (Some(sf_rest), Some(fo4_rest)) = (sf.strip_prefix("L_"), fo4.strip_prefix('L')) {
            add(format!("R_{sf_rest}"), format!("R{fo4_rest}"));
        }
        if let Some(object) = fo4.strip_prefix("AnimObjectL") {
            add(format!("R_{}", &sf[2..]), format!("AnimObjectR{object}"));
        }
    }
    for side in ["L", "R"] {
        for (finger, index) in FINGERS {
            for joint in 0..3u8 {
                let sf = if joint == 0 { format!("{side}_{finger}") } else { format!("{side}_{finger}{joint}") };
                add(sf, format!("{side}Arm_Finger{index}{}", joint + 1));
            }
        }
    }
    // 1P recoil and bob ride the camera bone; in 3P the phase keys FO4's own camera bones over Starfield's head-high `Camera` (`key_camera`).
    if first_person {
        add("Camera".into(), "Camera".into());
    }
    map
}

pub(crate) struct Rigs {
    pub first_person: bool,
    pub rig: RigData,
    pub source: PoseSkeleton,
    pub target_record: SkeletonRecord,
    pub target: PoseSkeleton,
    pub reference: PoseSkeleton,
    pub map: HashMap<String, String>,
}

pub(crate) fn actor_root(first_person: bool) -> &'static str {
    if first_person { "Actors/Character/_1stPerson" } else { "Actors/Character" }
}

pub(crate) fn load_rigs(sf_meshes: &Path, fo4_meshes: &Path, first_person: bool) -> Result<Rigs, ConversionError> {
    let rig_path = sf_meshes.join(if first_person { "actors/human/_1stperson/characterassets/skeleton.rig" } else { "actors/human/characterassets/skeleton.rig" });
    let rig = parse_rig_bytes(&read(&rig_path)?).map_err(ConversionError::external)?;
    let source = PoseSkeleton {
        bone_names: rig.bone_names.clone(),
        parent_indices: rig.parent_indices.clone(),
        reference_local: rig
            .reference_pose
            .iter()
            .map(|bone| QsTransform { translation: bone.translation.map(|c| c * UNITS_PER_METRE), rotation: bone.rotation_xyzw, scale: bone.scale })
            .collect(),
    };
    let skeleton = fo4_meshes.join(format!("{}/characterassets/skeleton.hkx", actor_root(first_person).to_ascii_lowercase()));
    let xml = havok_native::api::havok_hkx_to_xml(&read(&skeleton)?).map_err(ConversionError::external)?;
    let target_record = havok_native::animation::parsers::parse_skeleton_xml(&xml).map_err(ConversionError::external)?;
    let target = target_reference_pose(&target_record)?;
    let map = bone_map(first_person);
    let reference = straighten_fingers(&align_hands(&target, &source, &HANDS), &source, &map);
    Ok(Rigs { first_person, rig, source, target_record, target, reference, map })
}

fn read(path: &Path) -> Result<Vec<u8>, ConversionError> {
    source_vfs::read(path).map_err(|error| ConversionError::InvalidData(format!("{}: {error}", path.display())))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SfAnimSet {
    pub folder_1p: String,
    pub folder_3p: String,
    /// The weapon subfolder name, when Starfield ships one.
    pub weapon: Option<String>,
    pub melee: bool,
}

/// Starfield `Anim*` keyword EditorIDs -> the set they select: `AnimGrip<Grip>` names the grip folder, `Anim<Weapon>` the weapon subfolder (3P has only pistol, rifle and heavy grips).
pub(crate) fn anim_set(sf_meshes: &Path, keywords: &[String]) -> Option<SfAnimSet> {
    let grips_1p = sf_meshes.join("actors/human/_1stperson/animations");
    let mut grip = None;
    let mut weapon = None;
    for keyword in keywords {
        let lower = keyword.to_ascii_lowercase();
        let Some(rest) = lower.strip_prefix("anim") else { continue };
        if let Some(name) = rest.strip_prefix("grip") {
            grip = Some(name.to_string());
        } else if rest == "onehanded" {
            // Melee weapons carry no `AnimGrip*`.
            grip = Some(rest.to_string());
        } else if !rest.is_empty() {
            weapon.get_or_insert(rest.to_string());
        }
    }
    let grip = grip?;
    let (folder_1p, folder_3p, melee) = match grip.as_str() {
        "pistol" => ("gun/grippistol".to_string(), "gun/grippistol", false),
        "heavy" => ("gun/gripheavy".into(), "gun/gripheavy", false),
        "compact" | "extended" | "extendedlow" | "extendedvertical" | "rifle" => (format!("gun/grip{grip}"), "gun/griprifle", false),
        "onehanded" | "onehandedmelee" | "melee" => ("melee/onehanded".into(), "melee/onehanded", true),
        _ => return None,
    };
    if !source_vfs::is_dir(&grips_1p.join(&folder_1p)) {
        return None;
    }
    let weapon = weapon.filter(|name| source_vfs::is_dir(&grips_1p.join(&folder_1p).join(name)));
    Some(SfAnimSet { folder_1p, folder_3p: folder_3p.to_string(), weapon, melee })
}

impl SfAnimSet {
    /// The clip folders of one perspective, lowest priority first: `common`, the grip folder's `player/` set (3P), the grip folder,
    /// then the weapon's own subfolder (3P rifle grips nest it under the 1P grip name) and its `player/` set.
    pub(crate) fn folders(&self, sf_meshes: &Path, first_person: bool) -> Vec<PathBuf> {
        let root = sf_meshes.join(if first_person { "actors/human/_1stperson/animations" } else { "actors/human/animations" });
        let category = self.folder_1p.split('/').next().unwrap_or("gun");
        let grip = root.join(if first_person { &self.folder_1p } else { &self.folder_3p });
        let mut folders = vec![if first_person { root.join(category).join("common") } else { root.join("common") }];
        if !first_person {
            folders.push(grip.join("player"));
        }
        folders.push(grip.clone());
        if let Some(weapon) = &self.weapon {
            let grip_1p = self.folder_1p.rsplit('/').next().unwrap_or_default();
            let own = [grip.join(weapon), grip.join(grip_1p).join(weapon)].into_iter().find(|dir| source_vfs::is_dir(&dir));
            if let Some(own) = own {
                if !first_person {
                    folders.push(own.join("player"));
                }
                folders.push(own);
            }
        }
        folders
    }

    /// `stem -> .af path`; later [`Self::folders`] override earlier ones.
    pub(crate) fn stems(&self, sf_meshes: &Path, first_person: bool) -> BTreeMap<String, PathBuf> {
        let mut stems = BTreeMap::new();
        for folder in self.folders(sf_meshes, first_person) {
            let Ok(entries) = source_vfs::read_dir(&folder) else { continue };
            for path in entries {
                if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("af")) {
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                        stems.insert(stem.to_ascii_lowercase(), path);
                    }
                }
            }
        }
        stems
    }
}

/// FO4 clip name -> the Starfield stem it is converted from: the action the name asks for in its stance (`sighted_`/`sneak_`/`ready_`),
/// else the stance idle. Never `None` when the set has an idle.
pub(crate) fn route(fo4_clip: &str, first_person: bool, stems: &BTreeMap<String, PathBuf>) -> Option<String> {
    let n = fo4_clip.to_ascii_lowercase();
    let n = n.rsplit(['/', '\\']).next().unwrap_or(&n).trim_end_matches(".hkx").to_string();
    let has = |s: &str| n.contains(s);
    let sighted = has("sighted");
    let sneak = n.starts_with("sneak") || has("crouch") || has("kneel");
    let relaxed = has("relaxed") || has("pose") || has("talk") || has("dialogue");
    // FO4 spells a left turn `_l<degrees>`.
    let left_turn = n.match_indices("_l").any(|(i, _)| n[i + 2..].starts_with(|c: char| c.is_ascii_digit()));
    let side = if has("left") || left_turn { "left" } else { "right" };
    let dir = if has("back") { "backward" } else if has("left") { "left" } else if has("right") { "right" } else { "forward" };
    let mut bases: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| bases.extend(items.iter().map(|s| s.to_string()));
    if has("cover") && !has("recover") {
        let pose = if sneak { "covercrouching" } else { "coverstanding" };
        let action = if has("reload") {
            "reload"
        } else if has("grenade") {
            "throwgrenade"
        } else if has("enter") || has("into") {
            "into"
        } else if has("exit") {
            "exit"
        } else if has("peek") {
            "idle_peek"
        } else if has("fireauto") {
            "fireauto"
        } else if has("fire") {
            "firesingle"
        } else {
            "idle"
        };
        if sighted || matches!(action, "fireauto" | "firesingle") {
            push(&[&format!("{pose}_{action}_sighted")]);
        }
        push(&[&format!("{pose}_{action}")]);
        if action == "idle_peek" {
            push(&[&format!("{pose}_out_sighted")]);
        }
    } else if has("essentialdown") {
        push(if has("exit") { &["bleedout_stop", "getup_back"] } else { &["bleedout_idle", "bleedout_start"] });
    } else if has("getup") {
        push(if has("face_down") || has("facedown") { &["getup_front", "getup_back"] } else { &["getup_back", "getup_front"] });
    } else if has("reload") {
        push(&["reload"]);
    } else if has("boltcharge") {
        push(&["boltcharge"]);
    } else if has("chargeup") {
        push(&["chargeup"]);
    } else if has("chargedown") {
        push(&["chargedown"]);
    } else if has("charge") {
        push(&["chargehold"]);
    } else if has("unequip") {
        push(&["unequip", "ready_unequip", "relaxed_unequip"]);
    } else if has("equip") {
        if has("fast") {
            push(&["equipfast"]);
        }
        push(&["equip", "ready_equip", "relaxed_equip"]);
    } else if has("grenade") {
        push(&["throwgrenade"]);
    } else if has("mine") {
        push(&["throwmine"]);
    } else if has("jiggle") && has("fire") {
        // FO4 plays its after-fire jiggle once the trigger is released; Starfield's is the `JigglePitchDown` its fire clips raise.
        push(&["jigglepitchdown"]);
    } else if has("fireauto") {
        push(&["fireauto", "firesingle", "firesinglebinary"]);
    } else if has("fire") {
        push(&["firesingle", "firesinglebinary", "fireauto"]);
    } else if has("recoil") && !has("attack") {
        // A recoil is an attack stopped by a block: Starfield's block hit reaction, else a stagger.
        push(&["meleeblock_hitreaction", "staggerbackwardsmall", "staggerbackwardmedium"]);
    } else if has("bash") || has("wpnmelee") || has("bayonet") || (has("melee") && !has("attack")) {
        // One-handed melee has no bash: its quick swing is the nearest.
        push(&["meleeattackbash", "meleeattack_a", "meleeattack01"]);
    } else if has("attack") {
        if has("power") {
            push(&["meleeattackpower", "meleeattackpower_a", "meleeattackpower01"]);
        } else if has("sprint") {
            push(&["meleeattacksprint"]);
        } else if has("attackb") || has("left") {
            push(&["meleeattack_b", "meleeattack02"]);
        }
        push(&["meleeattack_a", "meleeattack01", "meleeattackbash"]);
    } else if has("block") {
        push(&["meleeblock_idle", "meleeblock"]);
    } else if has("jump") {
        if has("fall") {
            push(&["jumpinplacefall", "jumprunforwardfall"]);
        } else if has("land") || has("impact") {
            push(&["jumpinplaceland", "jumprunland", "ready_jumpinplaceland"]);
        }
        push(&["jumpinplace", "jumprunforward"]);
    } else if has("sprint") {
        push(&["sprint", "sprintforward", "ready_sprintforward"]);
    } else if has("pitchdown") || has("lookdown") {
        push(&["pitchdown"]);
    } else if has("pitchup") || has("lookup") {
        push(&["pitchup"]);
    } else if has("jiggle") {
        push(&[&format!("jiggleroll{side}"), "jigglerollright", "jigglerollleft", "jiggleyawright", "jiggleyawleft"]);
    } else if has("turn") {
        let turn = format!("turn{side}");
        let inplace = format!("turninplace_{side}90");
        push(&[&turn, &format!("ready_{inplace}"), &inplace]);
    } else if has("stagger") || has("hit") || has("pain") || has("flinch") || has("crit") {
        let part = if has("head") { "head" } else if has("leftarm") { "leftarm" } else if has("rightarm") { "rightarm" } else { "torso" };
        push(&["staggerbackwardmedium", "staggerbackwardsmall", &format!("ready_flinch_{part}"), &format!("flinch_{part}")]);
    } else if has("dodge") || has("step") {
        let shuffle = format!("shuffle{dir}01");
        push(&[&format!("ready_{shuffle}"), &shuffle]);
    } else if has("run") || has("walk") || has("stand_to") || has("_to_stand") || has("_to_idle") {
        let gait = if has("run") { "run" } else { "walk" };
        let moving = format!("{gait}{dir}");
        push(&[&moving, &format!("ready_{moving}"), &format!("jog{dir}"), &format!("ready_jog{dir}"), &format!("walk{dir}"), &format!("ready_walk{dir}")]);
    }
    let idle: &[&str] = if sighted {
        &["sighted_idle"]
    } else if sneak {
        &["sneak_idle"]
    } else if relaxed {
        &["relaxed_idle"]
    } else {
        &[]
    };
    bases.extend(idle.iter().map(|s| s.to_string()));
    bases.extend(["idle", "ready_idle", "alert_idle", "relaxed_idle"].map(String::from));
    let stance = if sighted { Some("sighted_") } else if sneak { Some("sneak_") } else if relaxed && !first_person { Some("relaxed_") } else { None };
    for base in &bases {
        let candidates = stance.map(|prefix| format!("{prefix}{base}")).into_iter().chain([base.clone()]);
        for candidate in candidates {
            if stems.contains_key(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

pub(crate) fn fo4_additive(fo4_clip: &str) -> bool {
    let n = fo4_clip.to_ascii_lowercase();
    let n = n.trim_end_matches(".hkx");
    n.ends_with("add") || n.ends_with("additive") || n.ends_with("offset")
}

/// Whether a FO4 weapon clip fires the weapon. Only fire masters carry `weaponFire`: slave and additive layers, transitions,
/// jiggles and recoils would each raise their own shot.
pub(crate) fn fires(fo4_clip: &str) -> bool {
    let n = fo4_clip.to_ascii_lowercase();
    n.contains("fire") && !fo4_additive(&n) && !["slave", "trans", "shuffle", "jiggle"].iter().any(|w| n.contains(w))
}

/// The annotation-contract rules vanilla's weapon sets keep that the converted clip `fo4_clip` (from Starfield `stem`) breaks:
/// `weaponFire` only on fire masters ([`fires`]); a fire loop raising a shot per cycle; a reload outside cover raising
/// `reloadComplete` before `initiateStart` opens its interrupt window; an after-fire jiggle not converted from a fire clip.
pub(crate) fn contract_issues(fo4_clip: &str, stem: &str, events: &[AnimationEvent]) -> Vec<&'static str> {
    let n = fo4_clip.to_ascii_lowercase();
    let first = |text: &str| events.iter().find(|e| e.text == text).map(|e| e.time);
    let shots = events.iter().filter(|e| e.text == "weaponFire").count();
    let mut issues = Vec::new();
    if shots > 0 && !fires(&n) {
        issues.push("weaponFire on a layer, transition, jiggle or recoil");
    }
    if fires(&n) && n.contains("fireauto") && shots < 2 {
        issues.push("fire loop without a weaponFire per shot");
    }
    if n.contains("reload") && !n.contains("cover") {
        match (first("reloadComplete"), first("initiateStart")) {
            (None, _) => issues.push("reload without reloadComplete"),
            (Some(complete), Some(open)) if open < complete => issues.push("reload opens its interrupt window before reloadComplete"),
            _ => {}
        }
    }
    if n.contains("jiggle") && stem.contains("fire") {
        issues.push("after-fire jiggle converted from a fire clip");
    }
    issues
}

fn is_additive(afx: Option<&AfxData>) -> bool {
    afx.is_some_and(|afx| afx.flags.iter().any(|flag| flag.eq_ignore_ascii_case("Additive")))
}

fn stance_idle(stem: &str, first_person: bool, stems: &BTreeMap<String, PathBuf>) -> Option<String> {
    let stance = if stem.starts_with("sighted") { "sighted_idle" } else if stem.starts_with("sneak") { "sneak_idle" } else { "" };
    let defaults: &[&str] = if first_person { &["idle", "relaxed_idle"] } else { &["ready_idle", "idle", "relaxed_idle", "alert_idle"] };
    std::iter::once(stance).chain(defaults.iter().copied()).filter(|s| !s.is_empty() && *s != stem).find(|s| stems.contains_key(*s)).map(String::from)
}

fn annotation(name: &str) -> Option<&'static str> {
    Some(match name {
        "WeaponFire" => "weaponFire",
        "ReloadComplete" => "reloadComplete",
        "HitFrame" => "HitFrame",
        "PreHitFrame" => "preHitFrame",
        "WeaponSwing" => "weaponSwing",
        "FootLeft" => "FootLeft",
        "FootRight" => "FootRight",
        "SyncLeftFoot" => "SyncLeft",
        "SyncRightFoot" => "SyncRight",
        "ThrowRelease" | "ThrowableRelease" => "throwRelease",
        _ => return None,
    })
}

pub(crate) use nif_core_native::sf_weapon_nodes::part_hashes;

/// A receiver node a clip may move: its FO4 bone, the hashes its name may be keyed under (the NIF spells `TRIGGER`, clips hash
/// `Trigger`), its rest local (FO4 units), and the part whose node its bone hangs under, else the weapon root.
#[derive(Debug, Clone)]
pub(crate) struct WeaponPart {
    pub bone: String,
    pub hashes: Vec<u32>,
    pub rest: QsTransform,
    pub parent: Option<usize>,
}

fn bone_plan(receiver: &Path, animation: Option<&str>) -> Result<(NifFile, nif_core_native::sf_weapon_nodes::WeaponBonePlan), ConversionError> {
    let nif = NifFile::from_bytes(&read(receiver)?, None).map_err(ConversionError::external)?;
    let root = nif.header.footer_roots.first().map_or(0, |id| *id as usize);
    let plan = nif_core_native::sf_weapon_nodes::sf_weapon_bone_plan(&nif, root, Some(receiver), animation);
    Ok((nif, plan))
}

pub(crate) fn bound_bones(nif: &Path, animation: Option<&str>) -> Result<usize, ConversionError> {
    Ok(bone_plan(nif, animation)?.1.bones.len())
}

/// The receiver's moving part groups no FO4 bone is left for (`WeaponBonePlan::unbound`).
pub(crate) fn overflow_parts(receiver: &Path, animation: Option<&str>) -> Result<Vec<String>, ConversionError> {
    Ok(bone_plan(receiver, animation)?.1.unbound)
}

/// The name hashes Starfield clip `stem` (and the `gun_` clip Starfield plays on the weapon with it) key.
pub(crate) fn clip_hashes(rigs: &Rigs, stems: &BTreeMap<String, PathBuf>, stem: &str) -> Result<Vec<u32>, ConversionError> {
    let mut hashes = Vec::new();
    for path in [stems.get(stem), stems.get(&format!("gun_{stem}"))].into_iter().flatten() {
        hashes.extend(decode(path, &rigs.rig)?.af.tracks.iter().filter_map(|t| match t.target {
            AfTarget::NameHash(h) => Some(h),
            _ => None,
        }));
    }
    Ok(hashes)
}

pub(crate) fn weapon_parts(receiver: &Path, animation: Option<&str>) -> Result<Vec<WeaponPart>, ConversionError> {
    let (nif, plan) = bone_plan(receiver, animation)?;
    let named = |name: &str| {
        nif.blocks.iter().find(|block| block.type_name == "NiNode" && matches!(block.get_field("Name"), Some(NifValue::String(n)) if n == name))
    };
    let mut parts = Vec::new();
    let mut nodes: Vec<&str> = Vec::new();
    for bone in &plan.bones {
        let Some(block) = named(&bone.node) else { continue };
        let local = nif_core_native::operations::nif_file_ext::Transform::from_block(block);
        let rotation = nif_core_native::bone_edit::quat_util::mat_to_quat(&local.rotation);
        parts.push(WeaponPart {
            bone: bone.bone.clone(),
            hashes: part_hashes(&bone.node),
            rest: QsTransform {
                translation: local.translation.map(|c| c as f32 * UNITS_PER_METRE),
                rotation: quat_normalize(&rotation.map(|c| c as f32)),
                scale: [local.scale as f32; 3],
            },
            parent: bone.parent.as_deref().and_then(|p| nodes.iter().position(|n| n.eq_ignore_ascii_case(p))),
        });
        nodes.push(&bone.node);
    }
    Ok(parts)
}

fn key(time: f64, value: impl IntoIterator<Item = f32>) -> AnimationKeyframe {
    AnimationKeyframe { time, value: value.into_iter().map(f64::from).collect(), interpolation: Interpolation::Linear }
}

struct Decoded {
    af: AfClip,
    afx: Option<AfxData>,
}

fn decode(path: &Path, rig: &RigData) -> Result<Decoded, ConversionError> {
    let af = decode_af(&read(path)?, rig).map_err(|error| ConversionError::InvalidData(format!("{}: {error}", path.display())))?;
    let afx = source_vfs::read_to_string(path.with_extension("afx")).ok().and_then(|text| parse_afx_str(&text).ok());
    Ok(Decoded { af, afx })
}

/// Rig-local pose of every bone at `frame`: keys composed on `base` (the reference, or the stance
/// idle's first frame for an additive clip), translations in FO4 units.
fn frame_locals(af: &AfClip, base: &[QsTransform], frame: u16) -> Vec<QsTransform> {
    let mut locals = base.to_vec();
    for track in &af.tracks {
        let AfTarget::Bone(bone) = track.target else { continue };
        let Some(local) = locals.get_mut(usize::from(bone)) else { continue };
        if let Some(rotation) = track.rotation_at(frame) {
            local.rotation = quat_normalize(&quat_mul(&local.rotation, &rotation));
        }
        if let Some(translation) = track.translation_at(frame) {
            for axis in 0..3 {
                local.translation[axis] += translation[axis] * UNITS_PER_METRE;
            }
        }
    }
    locals
}

fn source_clip(name: &str, decoded: &Decoded, base: &[QsTransform], rigs: &Rigs) -> AnimationClip {
    let frames = usize::from(decoded.af.frame_count.max(2));
    let duration = (frames - 1) as f64 / FPS;
    let mut channels: Vec<BoneChannel> = rigs
        .source
        .bone_names
        .iter()
        .map(|bone| BoneChannel { bone_name: bone.clone(), rotations: Vec::with_capacity(frames), translations: Vec::with_capacity(frames), scales: Vec::new() })
        .collect();
    for frame in 0..frames {
        let time = frame as f64 / FPS;
        let locals = frame_locals(&decoded.af, base, frame.min(usize::from(decoded.af.frame_count.max(1)) - 1) as u16);
        for (channel, local) in channels.iter_mut().zip(locals) {
            channel.rotations.push(key(time, local.rotation));
            channel.translations.push(key(time, local.translation));
        }
    }
    let last = frames as i32 - 1;
    let mut events: Vec<AnimationEvent> = Vec::new();
    if let Some(afx) = &decoded.afx {
        for event in &afx.events {
            if let Some(text) = annotation(&event.name) {
                let time = f64::from(event.frame.clamp(0, last)) / FPS;
                events.push(AnimationEvent { time, source_time: time, text: text.into() });
            }
        }
        for audio in &afx.audios {
            let Some(sndr) = crate::phase::starfield_sounds::foley_sndr(audio) else { continue };
            let time = f64::from(audio.frame.clamp(0, last)) / FPS;
            events.push(AnimationEvent { time, source_time: time, text: format!("SoundPlay.{sndr}") });
        }
    }
    AnimationClip {
        name: name.to_string(),
        source_start_time: 0.0,
        source_stop_time: duration,
        duration,
        cycle_type: "loop".into(),
        frequency: 1.0,
        accum_root: String::new(),
        channels,
        events,
        ..AnimationClip::default()
    }
}

/// Puts each hand (wrist) where Starfield has it relative to the anchor (1P camera, 3P right shoulder); the rotation retarget alone leaves the hands off the weapon.
fn match_hands(source_clip: &AnimationClip, clip: &mut AnimationClip, rigs: &Rigs) -> Result<(), ConversionError> {
    let index = |skeleton: &PoseSkeleton, name: &str| {
        skeleton.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case(name)).ok_or_else(|| ConversionError::InvalidData(format!("hand matching requires bone {name}")))
    };
    let (source_anchor, target_anchor) = if rigs.first_person {
        (index(&rigs.source, "Camera")?, index(&rigs.target, "Camera")?)
    } else {
        (index(&rigs.source, "R_Biceps")?, index(&rigs.target, "RArm_UpperArm")?)
    };
    let source_hands = [index(&rigs.source, "R_Wrist")?, index(&rigs.source, "L_Wrist")?];
    pin_hands(clip, &rigs.target, |_, time, side, world| {
        let source_pose = sample_pose(source_clip, &rigs.source, time).all_model();
        let anchor = world[target_anchor].translation;
        Some((std::array::from_fn(|axis| anchor[axis] + source_pose[source_hands[side]].translation[axis] - source_pose[source_anchor].translation[axis]), None))
    })
}

/// Weapon-part channels: name-hash tracks of `decoded` (else of `gun`, the clip Starfield plays on the weapon itself) on each part's
/// rest; untouched parts hold their rest. A part whose bone hangs under another part's bone is keyed relative to it.
fn part_channels(parts: &[WeaponPart], decoded: &Decoded, gun: Option<&Decoded>, frames: usize) -> Vec<BoneChannel> {
    let poses: Vec<Vec<QsTransform>> = parts
        .iter()
        .map(|part| {
            let find = |d: &Decoded| d.af.tracks.iter().find(|t| matches!(t.target, AfTarget::NameHash(h) if part.hashes.contains(&h))).cloned();
            let track = find(decoded).or_else(|| gun.and_then(find));
            (0..frames)
                .map(|frame| {
                    let f = frame as u16;
                    let rotation = track.as_ref().and_then(|t| t.rotation_at(f)).map_or(part.rest.rotation, |k| quat_normalize(&quat_mul(&part.rest.rotation, &k)));
                    let offset = track.as_ref().and_then(|t| t.translation_at(f)).unwrap_or([0.0; 3]);
                    QsTransform { translation: std::array::from_fn(|axis| part.rest.translation[axis] + offset[axis] * UNITS_PER_METRE), rotation, scale: [1.0; 3] }
                })
                .collect()
        })
        .collect();
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            let mut channel = BoneChannel { bone_name: part.bone.clone(), rotations: Vec::new(), translations: Vec::new(), scales: Vec::new() };
            for frame in 0..frames {
                let time = frame as f64 / FPS;
                let pose = poses[index][frame].clone();
                let local = match part.parent {
                    Some(parent) => {
                        let inverse = quat_conjugate(&poses[parent][frame].rotation);
                        let delta: [f32; 3] = std::array::from_fn(|axis| pose.translation[axis] - poses[parent][frame].translation[axis]);
                        QsTransform { translation: quat_rotate(&inverse, &delta), rotation: quat_normalize(&quat_mul(&inverse, &pose.rotation)), scale: [1.0; 3] }
                    }
                    None => pose,
                };
                channel.rotations.push(key(time, local.rotation));
                channel.translations.push(key(time, local.translation));
            }
            channel
        })
        .collect()
}

pub(crate) struct ConvertedClip {
    pub clip: AnimationClip,
    pub additive: bool,
}

/// Converts Starfield `stem` for the FO4 clip `fo4_name`; `base` is the converted stance idle (FO4 locals at its first frame) an
/// additive target is a delta on. The phase converts a stem once for all its clips; this form is the reference its tests compare against.
#[cfg(test)]
pub(crate) fn convert_clip(
    rigs: &Rigs,
    stems: &BTreeMap<String, PathBuf>,
    stem: &str,
    fo4_name: &str,
    parts: &[WeaponPart],
    base: Option<&HashMap<String, QsTransform>>,
) -> Result<ConvertedClip, ConversionError> {
    name_clip(convert_stem(rigs, stems, stem, parts)?, fo4_name, base)
}

/// Starfield `stem` on the FO4 skeleton, before anything a FO4 clip name decides; each clip of the set starts from a copy.
pub(crate) fn convert_stem(rigs: &Rigs, stems: &BTreeMap<String, PathBuf>, stem: &str, parts: &[WeaponPart]) -> Result<AnimationClip, ConversionError> {
    let path = stems.get(stem).ok_or_else(|| ConversionError::InvalidData(format!("no Starfield clip {stem}")))?;
    let decoded = decode(path, &rigs.rig)?;
    let reference = &rigs.source.reference_local;
    let base_locals = if is_additive(decoded.afx.as_ref()) {
        let idle = stance_idle(stem, rigs.first_person, stems).ok_or_else(|| ConversionError::InvalidData(format!("additive {stem} has no stance idle")))?;
        frame_locals(&decode(&stems[&idle], &rigs.rig)?.af, reference, 0)
    } else {
        reference.clone()
    };
    let mut source = source_clip(stem, &decoded, &base_locals, rigs);
    if !rigs.first_person {
        flatten_root(&mut source);
        source.accum_root = "Root".into();
    }
    let (mut clip, _) = retarget_weapon_clip(&source, &rigs.source, &rigs.reference, &rigs.map, FPS, 1.0)?;
    match_hands(&source, &mut clip, rigs)?;
    // After the IK: it turns the forearm under a hand that keeps its world rotation, which rolls the wrist.
    for side in ["L", "R"] {
        lift_forearm_roll(&mut clip, &rigs.target, side);
    }
    pair_forearm_twist(&mut clip, &rigs.target)?;
    place_source_weapon(&source, &mut clip, &rigs.source, &rigs.target, ["Weapon", "Weapon", "R_Wrist", "RArm_Hand"], [0.0, 0.0, 0.0, 1.0], 1.0, 1.0)?;
    let gun = stems.get(&format!("gun_{stem}")).map(|path| decode(path, &rigs.rig)).transpose().ok().flatten();
    let frames = clip.channels.first().map_or(1, |c| c.rotations.len());
    clip.channels.extend(part_channels(parts, &decoded, gun.as_ref(), frames));
    if stem == "reload" || stem.ends_with("_reload") {
        let complete = clip.events.iter().find(|event| event.text == "reloadComplete").map(|event| event.time);
        let (open, end) = reload_window(decoded.afx.as_ref(), complete, clip.duration);
        clip.events.push(AnimationEvent { time: open, source_time: open, text: "initiateStart".into() });
        clip.events.push(AnimationEvent { time: end, source_time: end, text: "reloadEnd".into() });
    }
    Ok(clip)
}

pub(crate) fn name_clip(mut clip: AnimationClip, fo4_name: &str, base: Option<&HashMap<String, QsTransform>>) -> Result<ConvertedClip, ConversionError> {
    if !fires(fo4_name) {
        clip.events.retain(|event| event.text != "weaponFire");
    }
    clip.events.sort_by(|a, b| a.time.total_cmp(&b.time));
    let additive = fo4_additive(fo4_name);
    if additive {
        let base = base.ok_or_else(|| ConversionError::InvalidData(format!("additive {fo4_name} needs its converted idle")))?;
        to_additive(&mut clip, base);
    }
    clip.name = fo4_name.to_string();
    Ok(ConvertedClip { clip, additive })
}

/// `(initiateStart, reloadEnd)` seconds of a converted reload. FO4's reload state leaves early on fire or attack release only between
/// `initiateStart` and the `initiateEnd` it sends on entering; vanilla raises `initiateStart` after `reloadComplete`, shortly before `reloadEnd`.
/// Starfield's reload ends where its `bIsReloading` window closes (else at the clip's end), but never before the frame after `reloadComplete`.
fn reload_window(afx: Option<&AfxData>, complete: Option<f64>, duration: f64) -> (f64, f64) {
    let frame = 1.0 / FPS;
    let complete = complete.unwrap_or(0.0);
    let reloading = afx.and_then(|afx| afx.variables.iter().find(|v| v.name.eq_ignore_ascii_case("bIsReloading")));
    let end = reloading.map_or(duration, |v| f64::from(v.end) / FPS).max(complete + frame).min(duration);
    ((end - frame).max(complete).min(end), end)
}

/// Starfield's root may tilt and rise; FO4 extracts only planar travel and yaw from it.
fn flatten_root(clip: &mut AnimationClip) {
    let Some(root) = clip.channels.first_mut() else { return };
    let start_z = root.translations.first().map_or(0.0, |k| k.value[2]);
    for (rotation, translation) in root.rotations.iter_mut().zip(root.translations.iter_mut()) {
        let [x, y, z, w] = [rotation.value[0], rotation.value[1], rotation.value[2], rotation.value[3]];
        let yaw = (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (y * y + z * z)) / 2.0;
        rotation.value = vec![0.0, 0.0, yaw.sin(), yaw.cos()];
        translation.value[2] = start_z;
    }
}

pub(crate) fn first_frame(clip: &AnimationClip) -> HashMap<String, QsTransform> {
    clip.channels
        .iter()
        .filter_map(|c| {
            let (r, t) = (c.rotations.first()?, c.translations.first()?);
            Some((
                c.bone_name.clone(),
                QsTransform { translation: std::array::from_fn(|i| t.value[i] as f32), rotation: std::array::from_fn(|i| r.value[i] as f32), scale: [1.0; 3] },
            ))
        })
        .collect()
}

/// Bone-local delta on `base` (FO4 ADDITIVE): rotation = conj(base) * pose, translation = pose - base.
fn to_additive(clip: &mut AnimationClip, base: &HashMap<String, QsTransform>) {
    for channel in &mut clip.channels {
        let Some(base) = base.get(&channel.bone_name) else { continue };
        let inverse = quat_conjugate(&base.rotation);
        for key in &mut channel.rotations {
            let q = [key.value[0] as f32, key.value[1] as f32, key.value[2] as f32, key.value[3] as f32];
            key.value = quat_normalize(&quat_mul(&inverse, &q)).iter().map(|v| f64::from(*v)).collect();
        }
        for key in &mut channel.translations {
            for axis in 0..3 {
                key.value[axis] -= f64::from(base.translation[axis]);
            }
        }
    }
}

/// FO4's 3P player camera sits at the `Camera` bone's offset, looks at `CamTarget` and takes its FOV from `Camera Control` (sprint widens it); the camera layer reads
/// them from the same clips. Starfield's camera sits in the head. `track`: FO4's track for `bone` (`legacy_weapons::vanilla_track`), stretched over the clip.
pub(crate) fn key_camera(clip: &mut AnimationClip, bone: &str, track: &[([f32; 4], [f32; 3])]) {
    let times: Vec<f64> = clip.channels.first().map(|c| c.rotations.iter().map(|k| k.time).collect()).unwrap_or_default();
    let at = |time: f64| track[((time / clip.duration.max(f64::EPSILON)).clamp(0.0, 1.0) * (track.len() - 1) as f64).round() as usize];
    let channel = BoneChannel {
        bone_name: bone.into(),
        rotations: times.iter().map(|&time| key(time, at(time).0)).collect(),
        translations: times.iter().map(|&time| key(time, at(time).1)).collect(),
        scales: Vec::new(),
    };
    clip.channels.retain(|c| c.bone_name != bone);
    clip.channels.push(channel);
}

/// Packs a converted clip for `skeleton_path`; returns the `.hkx` bytes (re-read checked).
pub(crate) fn pack(converted: &ConvertedClip, rigs: &Rigs, runtime_path: &str) -> Result<Vec<u8>, ConversionError> {
    let skeleton_path = format!("{}/CharacterAssets/Skeleton.hkx", actor_root(rigs.first_person));
    let declaration = super::bind_fnv_kf_clip(&rigs.target.bone_names, &converted.clip, &skeleton_path, runtime_path, &rigs.target_record.name, &[])
        .map_err(ConversionError::external)?;
    let policy = if rigs.first_person || converted.additive {
        super::FnvExtractedMotionPolicy::RejectNonzero
    } else {
        super::FnvExtractedMotionPolicy::ExtractPlanarReferenceFrame
    };
    let mut clip = converted.clip.clone();
    if converted.additive {
        clip.accum_root.clear();
    }
    // The samples skip the XML: as text they were most of the cost of packing a clip.
    let (mut xml, samples, _) = super::clip_to_havok_xml_and_samples(&clip, &declaration, &[], &rigs.target_record.name, FPS, policy).map_err(ConversionError::external)?;
    if converted.additive {
        xml = xml.replacen("<hkparam name=\"blendHint\">NORMAL</hkparam>", "<hkparam name=\"blendHint\">ADDITIVE</hkparam>", 1);
    }
    let packed = super::pack_clip_xml(&xml, samples).map_err(ConversionError::external)?;
    super::validate_staged_fo4_animation(&packed).map_err(ConversionError::external)?;
    Ok(packed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stems(names: &[&str]) -> BTreeMap<String, PathBuf> {
        names.iter().map(|n| (n.to_string(), PathBuf::from(format!("{n}.af")))).collect()
    }

    #[test]
    fn bone_map_is_one_to_one_and_mirrors_the_right_side() {
        let map = bone_map(true);
        assert_eq!(map["R_Wrist"], "RArm_Hand");
        assert_eq!(map["R_Index2"], "RArm_Finger23");
        assert_eq!(map["L_Thumb"], "LArm_Finger11");
        assert_eq!(map["R_AnimObject2"], "AnimObjectR2");
        assert_eq!(map["Camera"], "Camera");
        assert!(!bone_map(false).contains_key("Camera"));
        let mut targets: Vec<_> = map.values().map(|v| v.to_ascii_lowercase()).collect();
        targets.sort();
        let count = targets.len();
        targets.dedup();
        assert_eq!(count, targets.len());
    }

    #[test]
    fn routes_fo4_weapon_clips_to_their_starfield_action_in_stance() {
        let first = stems(&["idle", "sighted_idle", "firesingle", "sighted_firesingle", "fireauto", "reload", "equip", "equipfast", "unequip", "pitchdown", "turnleft", "jigglerollleft", "runforward", "sprint", "throwgrenade", "meleeattackbash"]);
        let cases = [
            ("WPNIdleReady", "idle"),
            ("WPNIdleSighted", "sighted_idle"),
            ("WPNFireSingleSighted", "sighted_firesingle"),
            ("WPNFireAutoReadyBack", "fireauto"),
            ("WPNReload", "reload"),
            ("WPNEquipFast", "equipfast"),
            ("WPNUnequip", "unequip"),
            ("WPNPitchDownReadyAdd", "pitchdown"),
            ("WPNTurnLeftReadyAdd", "turnleft"),
            ("WPNAfterJiggleAdd", "jigglerollleft"),
            ("WPNRunForwardReady", "runforward"),
            ("WPNSprint", "sprint"),
            ("WPNGrenadeThrow", "throwgrenade"),
            ("WPNMelee", "meleeattackbash"),
            ("WPNIdleGunDown", "idle"),
        ];
        for (fo4, sf) in cases {
            assert_eq!(route(fo4, true, &first).as_deref(), Some(sf), "{fo4}");
        }
        let third = stems(&["ready_idle", "sneak_idle", "relaxed_idle", "reload", "sneak_reload", "ready_walkforward", "ready_runbackward", "ready_flinch_head", "covercrouching_idle"]);
        assert_eq!(route("SneakWPNReload", false, &third).as_deref(), Some("sneak_reload"));
        assert_eq!(route("WPNWalkForwardReady", false, &third).as_deref(), Some("ready_walkforward"));
        assert_eq!(route("WPNRunBackpedalReady", false, &third).as_deref(), Some("ready_runbackward"));
        assert_eq!(route("HitHeadFront", false, &third).as_deref(), Some("ready_flinch_head"));
        assert_eq!(route("PoseA_Talk_L1", false, &third).as_deref(), Some("relaxed_idle"));
        assert_eq!(route("RifleCoverStandingIdle", false, &third).as_deref(), Some("ready_idle"));
        let cover = stems(&[
            "ready_idle", "coverstanding_idle", "coverstanding_into", "coverstanding_exit", "coverstanding_reload", "coverstanding_throwgrenade",
            "coverstanding_throwgrenade_sighted", "coverstanding_out_sighted", "bleedout_idle", "bleedout_stop", "getup_front", "getup_back",
            "boltcharge", "chargehold", "meleeblock_hitreaction", "meleeattack_a",
        ]);
        let cases = [
            ("RifleCoverStandingIdle", "coverstanding_idle"),
            ("RifleCoverStandingRightEnterTrans", "coverstanding_into"),
            ("RifleCoverStandingRightExitTrans", "coverstanding_exit"),
            ("RifleReloadCoverStandingLeft", "coverstanding_reload"),
            ("RifleCoverStandingSightedGrenadeThrow", "coverstanding_throwgrenade_sighted"),
            ("CoverStandingPeekRight", "coverstanding_out_sighted"),
            ("EssentialDown", "bleedout_idle"),
            ("EssentialDownExit", "bleedout_stop"),
            ("GetUp_Face_Down", "getup_front"),
            ("GetUp_Face_Up", "getup_back"),
            ("WPNBoltChargeReady", "boltcharge"),
            ("WPNChargeHoldReadyAdd", "chargehold"),
            ("RecoilRight", "meleeblock_hitreaction"),
            ("AttackBlockBash", "meleeattack_a"),
            ("StaggerRecover", "ready_idle"),
        ];
        for (fo4, sf) in cases {
            assert_eq!(route(fo4, false, &cover).as_deref(), Some(sf), "{fo4}");
        }
        assert!(fo4_additive("WPNPitchDownReadyAdd.hkx") && fo4_additive("WPNFireSingleAdditive") && !fo4_additive("WPNIdleReady"));
    }

    #[test]
    fn contract_flags_off_master_shots_dry_fire_loops_early_reload_windows_and_fire_jiggles() {
        let at = |time: f64, text: &str| AnimationEvent { time, source_time: time, text: text.into() };
        let shots: Vec<_> = (0..4).map(|i| at(f64::from(i) * 0.133, "weaponFire")).collect();
        assert!(contract_issues("WPNFireAutoReady", "fireauto", &shots).is_empty());
        assert_eq!(contract_issues("WPNFireAutoReadySlave", "fireauto", &shots), ["weaponFire on a layer, transition, jiggle or recoil"]);
        assert_eq!(contract_issues("WPNFireAutoSighted", "sighted_fireauto", &shots[..1]), ["fire loop without a weaponFire per shot"]);
        assert_eq!(contract_issues("WPNAfterJiggleFireAutoAdd", "fireauto", &[]), ["after-fire jiggle converted from a fire clip"]);
        assert!(contract_issues("WPNReload", "reload", &[at(2.0, "reloadComplete"), at(2.9, "initiateStart"), at(3.0, "reloadEnd")]).is_empty());
        assert_eq!(
            contract_issues("WPNReload", "reload", &[at(0.0, "initiateStart"), at(2.0, "reloadComplete")]),
            ["reload opens its interrupt window before reloadComplete"]
        );
        assert_eq!(contract_issues("WPNReload", "idle", &[]), ["reload without reloadComplete"]);
        assert!(contract_issues("RifleReloadCoverStanding", "coverstanding_reload", &[]).is_empty());
    }

    #[test]
    fn reload_window_opens_after_reload_complete_and_closes_with_bisreloading() {
        let reloading = |end: i32| AfxData { variables: vec![havok_native::starfield_anim::afx::AfxVariable { name: "bIsReloading".into(), start: 0, end }], ..AfxData::default() };
        let near = |(open, end): (f64, f64), want: (f64, f64)| (open - want.0).abs() < 1e-9 && (end - want.1).abs() < 1e-9;
        assert!(near(reload_window(Some(&reloading(90)), Some(70.0 / FPS), 3.2), (89.0 / FPS, 3.0)));
        assert!(near(reload_window(None, Some(1.0), 3.2), (3.2 - 1.0 / FPS, 3.2)));
        assert!(near(reload_window(Some(&reloading(112)), Some(112.0 / FPS), 4.0), (112.0 / FPS, 113.0 / FPS)));
        assert!(near(reload_window(Some(&reloading(10)), Some(2.0), 2.0), (2.0, 2.0)));
    }

    #[test]
    fn third_person_camera_is_fo4s_track_stretched_over_the_clip_not_the_head() {
        let frames = |value: &[f32]| (0..3).map(|i| key(f64::from(i) * 0.5, value.iter().copied())).collect::<Vec<_>>();
        let channel = |bone: &str, translation: &[f32]| BoneChannel {
            bone_name: bone.into(),
            rotations: frames(&[0.0, 0.0, 0.0, 1.0]),
            translations: frames(translation),
            scales: Vec::new(),
        };
        let mut clip = AnimationClip {
            duration: 1.0,
            channels: vec![channel("Root", &[0.0; 3]), channel("Camera", &[-0.012, 0.027, 120.48])],
            ..AnimationClip::default()
        };
        let shoulder = |y: f32| ([0.0, 0.0, 0.0, 1.0], [40.0, y, 112.0]);
        key_camera(&mut clip, "Camera", &[shoulder(-74.0), shoulder(-70.0), shoulder(-66.0)]);
        let cameras: Vec<_> = clip.channels.iter().filter(|c| c.bone_name == "Camera").collect();
        assert_eq!(cameras.len(), 1);
        let ys: Vec<f64> = cameras[0].translations.iter().map(|k| k.value[1]).collect();
        assert_eq!(ys, [-74.0, -70.0, -66.0]);
        assert!(cameras[0].translations.iter().all(|k| k.value[0] == 40.0 && k.value[2] == 112.0));
        assert_eq!(cameras[0].rotations.iter().map(|k| k.time).collect::<Vec<_>>(), [0.0, 0.5, 1.0]);
    }

    #[test]
    fn additive_delta_recomposes_onto_its_base() {
        let mut clip = AnimationClip {
            channels: vec![BoneChannel {
                bone_name: "Spine1".into(),
                rotations: vec![key(0.0, quat_normalize(&[0.2, 0.1, 0.0, 1.0]))],
                translations: vec![key(0.0, [1.0, 2.0, 3.0])],
                scales: Vec::new(),
            }],
            ..AnimationClip::default()
        };
        let base_rotation = quat_normalize(&[0.0, 0.3, 0.1, 1.0]);
        let base = HashMap::from([("Spine1".to_string(), QsTransform { translation: [0.5, 0.5, 0.5], rotation: base_rotation, scale: [1.0; 3] })]);
        let pose = clip.channels[0].rotations[0].value.clone();
        to_additive(&mut clip, &base);
        let delta: [f32; 4] = std::array::from_fn(|i| clip.channels[0].rotations[0].value[i] as f32);
        let recomposed = quat_mul(&base_rotation, &delta);
        for i in 0..4 {
            assert!((recomposed[i] as f64 - pose[i]).abs() < 1e-5);
        }
        assert_eq!(clip.channels[0].translations[0].value, vec![0.5, 1.5, 2.5]);
    }
}

#[cfg(test)]
mod real_data {
    use super::*;
    use havok_native::animation::pose::Pose;

    fn roots() -> (PathBuf, PathBuf) {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let main = std::env::var("MODKIT_MAIN_CHECKOUT").map(PathBuf::from).unwrap_or(repo);
        (main.join("extracted/starfield/meshes"), main.join("extracted/fo4/meshes"))
    }

    /// A Starfield pistol's idle and reload share the forearm roll a third each between `ForeArm2`, `ForeArm3` and the hand on every frame.
    #[test]
    #[ignore = "requires extracted Starfield and FO4 assets"]
    fn forearm_roll_splits_in_thirds_from_the_binds() {
        let (sf, fo4) = roots();
        let set = anim_set(&sf, &["AnimGripPistol".to_string(), "AnimUrbanEagle".to_string()]).unwrap();
        for first in [true, false] {
            let rigs = load_rigs(&sf, &fo4, first).unwrap();
            let stems = set.stems(&sf, first);
            let bind = Pose::from_reference(rigs.target.clone()).all_model();
            let index = |name: &str| rigs.target.bone_names.iter().position(|b| b == name).unwrap();
            for fo4_name in ["WPNIdleReady", "WPNReload"] {
                let stem = route(fo4_name, first, &stems).unwrap();
                let clip = convert_clip(&rigs, &stems, &stem, fo4_name, &[], None).unwrap().clip;
                for side in ["R", "L"] {
                    let [f1, f2, f3, hand] = ["ForeArm1", "ForeArm2", "ForeArm3", "Hand"].map(|bone| index(&format!("{side}Arm_{bone}")));
                    let keys = &clip.channels.iter().find(|c| c.bone_name == rigs.target.bone_names[hand]).unwrap().rotations;
                    let mut widest: f32 = 0.0;
                    for key in keys {
                        let world = sample_pose(&clip, &rigs.target, key.time).all_model();
                        let roll = |child: usize, parent: usize| {
                            let turn = quat_mul(&quat_conjugate(&world[parent].rotation), &world[child].rotation);
                            let held = quat_mul(&quat_conjugate(&bind[parent].rotation), &bind[child].rotation);
                            let from_bind = quat_mul(&turn, &quat_conjugate(&held));
                            let sign = from_bind[3].signum();
                            2.0 * (sign * from_bind[0]).atan2(sign * from_bind[3]).to_degrees()
                        };
                        let (total, f2_roll, f3_roll, wrist) = (roll(hand, f1), roll(f2, f1), roll(f3, f2), roll(hand, f3));
                        widest = widest.max(total.abs());
                        for (part, value) in [("ForeArm2", f2_roll), ("ForeArm3", f3_roll), ("wrist", wrist)] {
                            assert!(
                                (value - total / 3.0).abs() < 2.0,
                                "{} {fo4_name} {side} t={:.3}: {part} rolls {value:.1} deg of {total:.1}",
                                if first { "1P" } else { "3P" },
                                key.time
                            );
                        }
                    }
                    eprintln!("{} {fo4_name} {side}: widest forearm roll {widest:.1} deg", if first { "1P" } else { "3P" });
                }
            }
        }
    }
}
