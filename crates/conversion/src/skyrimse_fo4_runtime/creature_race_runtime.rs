//! Source facts behind a bridged Skyrim creature's FO4 RACE runtime fields: PRPS Health, gore material and cap
//! texture sets, movement types (WKMV/FLMV) and the dismemberable limb chains of its skeleton.

use conv_legacy_model::ids::FormKey;
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use nif_core_native::model::NifFile;

use crate::source_rig::movement_types::{self, MovementSpeeds, MovementTypeChoice};
use crate::source_rig::{CreatureMovementType, CreatureRaceGore, TargetFormKey};

pub(crate) const MOVEMENT_TYPE_EVENT: &str = "movement_type";
pub(crate) const FLY_MOVEMENT_TYPE_EVENT: &str = "fly_movement_type";
pub(crate) const GROUND_RACE_EVENT: &str = "ground_race";

/// Skyrim.esm MaterialSkin / MaterialSkinSmall / MaterialSkinLarge / MaterialDragon: the races whose FO4 counterparts
/// bleed and lose limbs. Other creatures keep their source BPTD and get no meat caps.
const SKYRIM_FLESH_MATERIALS: [u32; 4] = [0x01_2F3F, 0x05_A28F, SKYRIM_SKIN_LARGE_MATERIAL, SKYRIM_DRAGON_MATERIAL];
const SKYRIM_DRAGON_MATERIAL: u32 = 0x05_ADD4;
const SKYRIM_SKIN_LARGE_MATERIAL: u32 = 0x0C_1AD7;
/// Fallout4.esm MaterialActorSkinLarge / MaterialActorSkin, MeatCapHumanBaseRed00, MeatCollarHumanBaseRed.
const FO4_SKIN_LARGE: u32 = 0x0C_1AD7;
const FO4_SKIN: u32 = 0x02_2954;
const FO4_MEAT_CAP: u32 = 0x06_4110;
const FO4_MEAT_COLLAR: u32 = 0x0B_30B2;
/// Skyrim RACE.DATA `size` 2 = Large, 3 = Extra Large.
const LARGE_SIZE: u64 = 2;

fn data_value<'a>(race: &'a Record, name: &str, offset: usize, interner: &StringInterner) -> Option<DataValue<'a>> {
    let data = race.fields.iter().find(|field| field.sig.as_str() == "DATA")?;
    match &data.value {
        FieldValue::Bytes(bytes) => bytes.get(offset..offset + 4).map(DataValue::Raw),
        FieldValue::Struct(fields) => fields.iter().find(|(key, _)| interner.resolve(*key) == Some(name)).map(|(_, value)| DataValue::Field(value)),
        _ => None,
    }
}

enum DataValue<'a> {
    Raw(&'a [u8]),
    Field(&'a FieldValue),
}

impl DataValue<'_> {
    fn f32(&self) -> Option<f32> {
        match self {
            Self::Raw(bytes) => Some(f32::from_le_bytes((*bytes).try_into().ok()?)),
            Self::Field(FieldValue::Float(value)) => Some(*value),
            Self::Field(FieldValue::Bytes(bytes)) => Some(f32::from_le_bytes(bytes.get(..4)?.try_into().ok()?)),
            Self::Field(_) => None,
        }
    }

    fn u64(&self) -> Option<u64> {
        match self {
            Self::Raw(bytes) => Some(u64::from(u32::from_le_bytes((*bytes).try_into().ok()?))),
            Self::Field(FieldValue::Uint(value)) => Some(*value),
            Self::Field(FieldValue::Int(value)) => u64::try_from(*value).ok(),
            Self::Field(FieldValue::Bytes(bytes)) => Some(u64::from(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))),
            Self::Field(_) => None,
        }
    }
}

/// Skyrim RACE.DATA `starting_health` (byte 36).
pub(crate) fn starting_health(race: &Record, interner: &StringInterner) -> Option<f32> {
    data_value(race, "starting_health", 36, interner)?.f32().filter(|health| health.is_finite() && *health > 0.0)
}

fn reference(record: &Record, sig: &str) -> Option<FormKey> {
    record.fields.iter().find(|field| field.sig.as_str() == sig).and_then(|field| match field.value {
        FieldValue::FormKey(key) => Some(key),
        _ => None,
    })
}

/// FO4 gore for a fleshy Skyrim race (its NAM4 impact material is skin or dragon), else none.
pub(crate) fn race_gore(race: &Record, interner: &StringInterner) -> Option<CreatureRaceGore> {
    let material = reference(race, "NAM4")?;
    let skyrim = interner.resolve(material.plugin).is_some_and(|plugin| plugin.eq_ignore_ascii_case("Skyrim.esm"));
    if !skyrim || !SKYRIM_FLESH_MATERIALS.contains(&material.local) {
        return None;
    }
    let large = matches!(material.local, SKYRIM_DRAGON_MATERIAL | SKYRIM_SKIN_LARGE_MATERIAL) || data_value(race, "size", 64, interner).and_then(|size| size.u64()).is_some_and(|size| size >= LARGE_SIZE);
    let fo4 = |local| TargetFormKey::new(local, "Fallout4.esm");
    Some(CreatureRaceGore {
        impact_material: fo4(if large { FO4_SKIN_LARGE } else { FO4_SKIN }),
        meat_cap_texture_set: Some(fo4(FO4_MEAT_CAP)),
        collar_texture_set: Some(fo4(FO4_MEAT_COLLAR)),
    })
}

/// Left/right/forward/back walk and run of the MOVT the race names in `sig` (`WKMV`, `FLMV`), the eight speeds FO4's synthesized SPED takes.
pub(crate) fn source_movement_speeds<'a>(race: &Record, sig: &str, lookup: impl Fn(FormKey) -> Option<&'a Record>, interner: &StringInterner) -> Option<MovementSpeeds> {
    let movt = lookup(reference(race, sig)?)?;
    let sped = movt.fields.iter().find(|field| field.sig.as_str() == "SPED")?;
    let mut speeds = [0.0f32; 8];
    match &sped.value {
        FieldValue::Bytes(bytes) => {
            for (index, speed) in speeds.iter_mut().enumerate() {
                *speed = f32::from_le_bytes(bytes.get(index * 4..index * 4 + 4)?.try_into().ok()?);
            }
        }
        FieldValue::Struct(fields) => {
            const NAMES: [&str; 8] = ["left_walk", "left_run", "right_walk", "right_run", "forward_walk", "forward_run", "back_walk", "back_run"];
            for (speed, name) in speeds.iter_mut().zip(NAMES) {
                let value = fields.iter().find(|(key, _)| interner.resolve(*key) == Some(name)).map(|(_, value)| value)?;
                *speed = DataValue::Field(value).f32()?;
            }
        }
        _ => return None,
    }
    (speeds[4] > 0.0 && speeds[5] > 0.0 && speeds.iter().all(|speed| speed.is_finite())).then_some(speeds)
}

/// Ground speeds from the family's own gait clips (root travel / duration, roles by clip name, median per role).
/// Airborne gaits are left out; one gait counts as both walk and run, and a missing backward or strafe gait falls back to the walk.
pub(crate) fn clip_movement_speeds(motion: &super::creature_motion::SkyrimCreatureMotionCatalog, family_id: &str) -> Option<MovementSpeeds> {
    use super::creature_motion::SkyrimRootMotion;
    gait_speeds(motion.clips.iter().filter(|clip| clip.family_ids.iter().any(|id| id == family_id)).filter_map(|clip| {
        let (SkyrimRootMotion::Sampled { translation_delta: [x, y, _], .. }, Some(duration)) = (&clip.root_motion, clip.source_duration) else { return None };
        (duration > 0.0).then(|| (havok_native::animation::bridge::graph::file_stem(&clip.clip_path), x.hypot(*y) / duration))
    }))
}

/// Forward sprint speed (median of the family's `sprint` clips) for a synthesized MOVT's sprint slot; `None` keeps sprint = run.
pub(crate) fn clip_sprint_speed(motion: &super::creature_motion::SkyrimCreatureMotionCatalog, family_id: &str) -> Option<f32> {
    use super::creature_motion::SkyrimRootMotion;
    let mut speeds: Vec<f32> = motion.clips.iter().filter(|clip| clip.family_ids.iter().any(|id| id == family_id)).filter_map(|clip| {
        let (SkyrimRootMotion::Sampled { translation_delta: [x, y, _], .. }, Some(duration)) = (&clip.root_motion, clip.source_duration) else { return None };
        let speed = x.hypot(*y) / duration;
        let role = havok_native::animation::bridge::roles::clip_role(&havok_native::animation::bridge::graph::file_stem(&clip.clip_path), None, Some(speed))?;
        (duration > 0.0 && role.role == "sprint" && role.variant == "normal" && speed > 1.0).then_some(speed)
    }).collect();
    speeds.sort_by(f32::total_cmp);
    speeds.get(speeds.len() / 2).copied()
}

/// A gait with its own sprint clip needs its speed in the MOVT sprint slot, which a vanilla analog lacks: such a race gets a synthesized MOVT.
pub(crate) fn sprint_ground_choice(ground: Option<MovementTypeChoice>, clip_speeds: Option<MovementSpeeds>, sprint: Option<f32>) -> Option<MovementTypeChoice> {
    match (ground, clip_speeds, sprint) {
        (Some(_), Some(speeds), Some(_)) => Some(MovementTypeChoice::Synthesized(speeds)),
        (ground, ..) => ground,
    }
}

pub(crate) fn gait_speeds(clips: impl Iterator<Item = (String, f32)>) -> Option<MovementSpeeds> {
    let mut by_role = std::collections::BTreeMap::<&'static str, Vec<f32>>::new();
    for (stem, speed) in clips {
        if ["fly", "flight", "hover", "glide", "flap"].iter().any(|word| stem.contains(word)) {
            continue;
        }
        let Some(role) = havok_native::animation::bridge::roles::clip_role(&stem, None, Some(speed)) else { continue };
        if role.variant == "normal" && role.set == "default" && speed > 1.0 {
            // A trot is a walk-role gait between walk and run; it is the walk only without a real walk.
            let role = if role.role == "walk" && stem.contains("trot") { "trot" } else { role.role };
            by_role.entry(role).or_default().push(speed);
        }
    }
    let median = |role: &str| {
        let mut speeds = by_role.get(role)?.clone();
        speeds.sort_by(f32::total_cmp);
        Some(speeds[speeds.len() / 2])
    };
    let (walk, run) = match (median("walk").or_else(|| median("trot")), median("run").or_else(|| median("sprint"))) {
        (Some(walk), Some(run)) => (walk, run),
        (Some(one), None) | (None, Some(one)) => (one, one),
        (None, None) => return None,
    };
    let back = median("backward").unwrap_or(walk);
    let (left, right) = (median("strafe_left").unwrap_or(walk), median("strafe_right").unwrap_or(walk));
    Some([left, run.max(left), right, run.max(right), walk, run, back, back])
}

/// The race's ground MOVT (from `clip_speeds`, else its WKMV) and, for a flyer, its flight MOVT (FLMV: flight clips are
/// not told apart by name), each a vanilla FO4 analog within tolerance or the source speeds.
pub(crate) fn movement_choices<'a>(race: &Record, flies: bool, lookup: impl Fn(FormKey) -> Option<&'a Record> + Copy, clip_speeds: Option<MovementSpeeds>, interner: &StringInterner) -> (Option<MovementTypeChoice>, Option<MovementTypeChoice>) {
    let ground = clip_speeds.or_else(|| source_movement_speeds(race, "WKMV", lookup, interner)).map(|speeds| movement_types::nearest_vanilla(movement_types::FO4_GROUND_MOVEMENT_TYPES, speeds));
    let fly = flies
        .then(|| source_movement_speeds(race, "FLMV", lookup, interner))
        .flatten()
        .map(|speeds| movement_types::nearest_vanilla(movement_types::FO4_FLYING_MOVEMENT_TYPES, speeds));
    (ground, fly)
}

pub(crate) fn movement_type(choice: MovementTypeChoice, sprint: Option<f32>, synthesized: impl FnOnce() -> Result<(TargetFormKey, String), conv_core::error::ConversionError>) -> Result<CreatureMovementType, conv_core::error::ConversionError> {
    Ok(match choice {
        MovementTypeChoice::Vanilla { local, .. } => CreatureMovementType::Vanilla { form_key: TargetFormKey::new(local, "Fallout4.esm") },
        MovementTypeChoice::Synthesized(speeds) => {
            let (form_key, editor_id) = synthesized()?;
            CreatureMovementType::Synthesized { form_key, editor_id, speeds, sprint }
        }
    })
}

pub(crate) fn skeleton_bones(skeleton: &NifFile) -> Vec<(String, Option<String>)> {
    fn walk(node: &nif_core_native::operations::nif_file_ext::HierarchyNode, parent: Option<&str>, out: &mut Vec<(String, Option<String>)>) {
        let is_node = node.type_name.contains("Node");
        if is_node && !node.name.is_empty() {
            out.push((node.name.clone(), parent.map(str::to_string)));
        }
        let next = if is_node && !node.name.is_empty() { Some(node.name.as_str()) } else { parent };
        for child in &node.children {
            walk(child, next, out);
        }
    }
    let mut bones = Vec::new();
    for root in skeleton.hierarchy_tree() {
        walk(&root, None, &mut bones);
    }
    bones
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::{SigCode, SubrecordSig};
    use conv_legacy_model::record::FieldEntry;

    fn record(interner: &StringInterner, sig: &str, local: u32, fields: Vec<(&str, FieldValue)>) -> Record {
        let mut record = Record::new(SigCode(sig.as_bytes().try_into().unwrap()), FormKey { local, plugin: interner.intern("Skyrim.esm") });
        for (sig, value) in fields {
            record.fields.push(FieldEntry { sig: SubrecordSig(sig.as_bytes().try_into().unwrap()), value });
        }
        record
    }

    #[test]
    fn troll_gets_health_large_skin_gore_and_behemoth_walk() {
        let interner = StringInterner::new();
        let mut data = vec![0u8; 128];
        data[36..40].copy_from_slice(&500.0f32.to_le_bytes());
        data[64..68].copy_from_slice(&2u32.to_le_bytes());
        let skin = FormKey { local: 0x01_2F3F, plugin: interner.intern("Skyrim.esm") };
        let movt_key = FormKey { local: 0x0A_0000, plugin: interner.intern("Skyrim.esm") };
        let race = record(&interner, "RACE", 0x01_2E82, vec![
            ("DATA", FieldValue::Bytes(data.into())),
            ("NAM4", FieldValue::FormKey(skin)),
            ("WKMV", FieldValue::FormKey(movt_key)),
        ]);
        let sped = [80.0f32, 260.0, 80.0, 260.0, 102.7, 269.5, 83.1, 83.1, 1.0, 1.0, 1.0];
        let movt = record(&interner, "MOVT", movt_key.local, vec![("SPED", FieldValue::Bytes(sped.iter().flat_map(|v| v.to_le_bytes()).collect()))]);
        assert_eq!(starting_health(&race, &interner), Some(500.0));
        let gore = race_gore(&race, &interner).unwrap();
        assert_eq!(gore.impact_material, TargetFormKey::new(FO4_SKIN_LARGE, "Fallout4.esm"));
        let lookup = |key: FormKey| (key == movt_key).then_some(&movt);
        let (ground, fly) = movement_choices(&race, false, lookup, None, &interner);
        assert_eq!(ground, Some(MovementTypeChoice::Vanilla { local: 0x0D_20A7, editor_id: "Behemoth_Default_MT" }));
        assert_eq!(fly, None);
        let bone = FormKey { local: 0x0F_0EA8, plugin: interner.intern("Skyrim.esm") };
        let draugr = record(&interner, "RACE", 1, vec![("NAM4", FieldValue::FormKey(bone))]);
        assert!(race_gore(&draugr, &interner).is_none());
    }
}
