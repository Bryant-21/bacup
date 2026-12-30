//! FNV/FO3 creature RACE runtime fields: movement type and gore sets.
//!
//! Gamebryo moved a creature by its locomotion clips' root travel, so the source speeds are the
//! `mt[fast]{forward,backward,left,right}` clip speeds × ACBS speed multiplier. A race gets the vanilla FO4 MOVT of its
//! analog family when that is within `conv_rigs::movement_types::ANALOG_TOLERANCE` on forward walk and run, else a MOVT
//! synthesized from the clip speeds (source-faithful speeds).

use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use conv_rigs::movement_types::{within_tolerance, MovementSpeeds, MovementTypeChoice, FO4_FLYING_MOVEMENT_TYPES, FO4_GROUND_MOVEMENT_TYPES};
use conv_rigs::{CreatureRaceGore, TargetFormKey};

use super::motion::CreatureMotionFamilyEvidence;
use super::race_data::selected_cycle;

/// Source creature folder → its FO4 counterpart's MOVT. shortcut: only families with a clear FO4 counterpart; the rest
/// always synthesize.
const ANALOGS: &[(&str, u32)] = &[
    ("deathclaw", 0x01_E1EE),
    ("mirelurk", 0x02_4060),
    ("mirelurkking", 0x0C_9B0A),
    ("sentrybot", 0x0A_E0BD),
    ("yaoguai", 0x0A_E46F),
    ("protectron", 0x0D_840B),
    ("mistergutsy", 0x03_68E6),
    ("eyebot", 0x0A_59CC),
    ("smbehemoth", 0x0D_20A7),
    ("ghoul", 0x06_FAD3),
    ("glowingone", 0x06_FAD3),
    ("alien", 0x18_F690),
    ("dog", 0x04_E5E0),
    ("brahmin", 0x02_0481),
    ("packbrahmin", 0x02_0481),
    ("molerat", 0x02_E00D),
    ("radscorpion", 0x06_0A9D),
    ("blowfly", 0x02_946A),
    ("nvcazadores", 0x05_FBB4),
];

const ROBOT_MOVEMENT_TYPES: &[(u32, &str, f32, f32)] = &[
    (0x0A_E0BD, "SentryBot_Default_MT", 100.0, 300.0),
    (0x0D_840B, "Protectron_Default_MT", 40.72, 89.69),
    (0x03_68E6, "MrHandy_Default_MT", 110.0, 370.0),
    (0x0A_59CC, "EyeBot_Default_MT", 150.0, 375.0),
];

/// Speeds from `(source kf path, seconds, planar root travel)` rows. Hurt variants are skipped; a missing run takes
/// the walk of its direction, a missing direction the forward walk (a creature with no strafe clip still strafes).
/// None without a moving forward walk clip.
pub fn clip_speeds<'a>(clips: impl IntoIterator<Item = (&'a str, f32, f32)>, speed_multiplier: u16) -> Option<MovementSpeeds> {
    let mut found: [Option<f32>; 8] = [None; 8];
    for (path, seconds, distance) in clips {
        let path = path.replace('\\', "/").to_ascii_lowercase();
        let (folders, file) = path.rsplit_once('/').unwrap_or(("", &path));
        let Some(stem) = file.strip_suffix(".kf") else { continue };
        if stem.ends_with("_hurt") || folders.split('/').any(|part| part == "hurt") || seconds <= 0.0 || distance <= 0.0 {
            continue;
        }
        let Some(group) = stem.strip_prefix("mt") else { continue };
        let (run, group) = group.strip_prefix("fast").map_or((false, group), |rest| (true, rest));
        let direction = match group {
            "left" => 0,
            "right" => 1,
            "forward" | "foward" => 2,
            "backward" => 3,
            _ => continue,
        };
        found[direction * 2 + usize::from(run)].get_or_insert(distance / seconds);
    }
    let forward_walk = found[4]?;
    let scale = f32::from(speed_multiplier) / 100.0;
    let mut speeds = [0.0; 8];
    for direction in 0..4 {
        let walk = found[direction * 2].unwrap_or(forward_walk);
        speeds[direction * 2] = walk * scale;
        speeds[direction * 2 + 1] = found[direction * 2 + 1].unwrap_or(walk) * scale;
    }
    Some(speeds)
}

pub fn choose(family_folder: &str, speeds: MovementSpeeds) -> MovementTypeChoice {
    let analog = ANALOGS.iter().find(|(folder, _)| folder.eq_ignore_ascii_case(family_folder)).and_then(|(_, local)| {
        FO4_GROUND_MOVEMENT_TYPES.iter().chain(FO4_FLYING_MOVEMENT_TYPES).chain(ROBOT_MOVEMENT_TYPES).find(|entry| entry.0 == *local)
    });
    match analog {
        Some(&(local, editor_id, walk, run)) if within_tolerance(walk, run, &speeds) => MovementTypeChoice::Vanilla { local, editor_id },
        _ => MovementTypeChoice::Synthesized(speeds),
    }
}

pub fn family_folder(skeleton_path: &str) -> &str {
    skeleton_path.rsplit(['\\', '/']).nth(1).unwrap_or_default()
}

/// The family's movement type from its indexed motion evidence; None when it has no usable forward walk clip
/// (stationary creatures keep the race default).
pub fn family_movement_type(motion: &CreatureMotionFamilyEvidence, speed_multiplier: u16) -> Option<MovementTypeChoice> {
    let cycles = motion
        .kf_evidence
        .iter()
        .filter_map(|evidence| {
            let cycle = selected_cycle(motion, &evidence.source_kf).ok()?;
            Some((evidence.source_kf.as_str(), cycle.duration_seconds, cycle.planar_distance))
        })
        .collect::<Vec<_>>();
    Some(choose(family_folder(&motion.rig.skeleton_path), clip_speeds(cycles, speed_multiplier)?))
}

pub fn oblivion_controller_speeds(walk_min: f32, walk_max: f32, run_multiplier: f32, speed: u16) -> MovementSpeeds {
    let walk = walk_min + (walk_max - walk_min) * f32::from(speed) / 100.0;
    let run = walk * run_multiplier;
    [walk, run, walk, run, walk, run, walk, run]
}

const MATERIAL_ACTOR_SKIN: u32 = 0x02_2954;
const MATERIAL_ACTOR_SKIN_LARGE: u32 = 0x0C_1AD7;
const MATERIAL_ACTOR_INSECT: u32 = 0x02_2956;
const MATERIAL_ACTOR_METAL: u32 = 0x02_2955;
const MATERIAL_ACTOR_METAL_ARMORED: u32 = 0x05_6A9B;
const MATERIAL_ACTOR_METAL_ARMORED_CRAB: u32 = 0x02_295A;
const MEAT_CAP_HUMAN: u32 = 0x06_4110;
const MEAT_COLLAR_HUMAN: u32 = 0x0B_30B2;
const MEAT_CAP_INSECT: u32 = 0x07_D6B5;
const MEAT_COLLAR_INSECT: u32 = 0x0C_32D2;

/// Impact material + meat cap/collar sets from the source CREA `NAM4` impact material type (Metal 4, Organic 6, Hollow
/// Metal 9, Organic Bug 10, Organic Glow 11), as the vanilla FO4 races of the same kind carry them. None for the other
/// (non-actor) types.
pub fn source_gore(creature: &Record, family_folder: &str, interner: &StringInterner) -> Option<CreatureRaceGore> {
    let impact = creature.fields.iter().find(|field| field.sig.as_str() == "NAM4").and_then(|field| match &field.value {
        FieldValue::Uint(value) => Some(*value),
        FieldValue::Int(value) => u64::try_from(*value).ok(),
        FieldValue::Bytes(bytes) if bytes.len() == 4 => Some(u64::from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))),
        FieldValue::String(value) => match interner.resolve(*value)? {
            "Metal" => Some(4),
            "Organic" => Some(6),
            "HollowMetal" => Some(9),
            "OrganicBug" => Some(10),
            "OrganicGlow" => Some(11),
            _ => None,
        },
        _ => None,
    })?;
    let (material, caps) = match impact {
        4 | 9 => (MATERIAL_ACTOR_METAL, None),
        6 | 11 => (MATERIAL_ACTOR_SKIN, Some((MEAT_CAP_HUMAN, MEAT_COLLAR_HUMAN))),
        10 => (MATERIAL_ACTOR_INSECT, Some((MEAT_CAP_INSECT, MEAT_COLLAR_INSECT))),
        _ => return None,
    };
    let material = match family_folder.to_ascii_lowercase().as_str() {
        "deathclaw" | "smbehemoth" => MATERIAL_ACTOR_SKIN_LARGE,
        "mirelurk" | "mirelurkking" => MATERIAL_ACTOR_METAL_ARMORED_CRAB,
        "sentrybot" => MATERIAL_ACTOR_METAL_ARMORED,
        _ => material,
    };
    let fo4 = |local| TargetFormKey::new(local, "Fallout4.esm");
    Some(CreatureRaceGore {
        impact_material: fo4(material),
        meat_cap_texture_set: caps.map(|(cap, _)| fo4(cap)),
        collar_texture_set: caps.map(|(_, collar)| fo4(collar)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oblivion_speed_attribute_interpolates_controller_walk_speed() {
        assert_eq!(oblivion_controller_speeds(60.0, 150.0, 2.0, 0), [60.0, 120.0, 60.0, 120.0, 60.0, 120.0, 60.0, 120.0]);
        assert_eq!(oblivion_controller_speeds(60.0, 150.0, 2.0, 50)[4..6], [105.0, 210.0]);
        assert_eq!(oblivion_controller_speeds(60.0, 150.0, 2.0, 100)[4..6], [150.0, 300.0]);
        {
            let speeds = clip_speeds(
                [
                    ("meshes\\creatures\\x\\locomotion\\mtfoward.kf", 1.0, 120.0),
                    ("meshes\\creatures\\x\\locomotion\\mtfastforward.kf", 0.5, 300.0),
                    ("meshes\\creatures\\x\\locomotion\\mtbackward.kf", 2.0, 100.0),
                    ("meshes\\creatures\\x\\locomotion\\hurt\\mtforward_hurt.kf", 1.0, 10.0),
                    ("meshes\\creatures\\x\\h2hattackleft.kf", 1.0, 500.0),
                ],
                100,
            )
            .unwrap();
            assert_eq!(speeds, [120.0, 120.0, 120.0, 120.0, 120.0, 600.0, 50.0, 50.0]);
            assert!(clip_speeds([("mtbackward.kf", 1.0, 10.0)], 100).is_none());
            assert_eq!(clip_speeds([("mtforward.kf", 1.0, 100.0)], 50).unwrap()[4], 50.0);
        }
    }

    #[test]
    fn analog_only_within_tolerance() {
        // FNV deathclaw clips 120 / 600: Deathclaw_Default_MT 133 / 519 is 10% / 13% off.
        assert_eq!(choose("deathclaw", [0.0, 0.0, 0.0, 0.0, 120.0, 600.0, 0.0, 0.0]),
            MovementTypeChoice::Vanilla { local: 0x01_E1EE, editor_id: "Deathclaw_Default_MT" });
        // FO3 mirelurk clips 77 / 256 vs Mirelurk_Default_MT 61 / 425.
        let mirelurk = [0.0, 0.0, 0.0, 0.0, 77.0, 256.0, 0.0, 0.0];
        assert_eq!(choose("mirelurk", mirelurk), MovementTypeChoice::Synthesized(mirelurk));
        assert_eq!(choose("nvgecko", mirelurk), MovementTypeChoice::Synthesized(mirelurk));
        assert_eq!(family_folder("creatures\\deathclaw\\skeleton.nif"), "deathclaw");
    }

    #[test]
    fn gore_follows_the_source_impact_material() {
        let interner = StringInterner::new();
        let creature = |value: u64| {
            let mut record = Record::new(conv_legacy_model::ids::SigCode(*b"CREA"), conv_legacy_model::ids::FormKey { local: 1, plugin: interner.intern("FalloutNV.esm") });
            record.fields.push(conv_legacy_model::record::FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(*b"NAM4"), value: FieldValue::Uint(value) });
            record
        };
        let gore = source_gore(&creature(6), "deathclaw", &interner).unwrap();
        assert_eq!((gore.impact_material.local, gore.meat_cap_texture_set.unwrap().local), (MATERIAL_ACTOR_SKIN_LARGE, MEAT_CAP_HUMAN));
        let gore = source_gore(&creature(10), "mirelurk", &interner).unwrap();
        assert_eq!((gore.impact_material.local, gore.collar_texture_set.unwrap().local), (MATERIAL_ACTOR_METAL_ARMORED_CRAB, MEAT_COLLAR_INSECT));
        let gore = source_gore(&creature(4), "sentrybot", &interner).unwrap();
        assert_eq!((gore.impact_material.local, gore.meat_cap_texture_set), (MATERIAL_ACTOR_METAL_ARMORED, None));
        assert_eq!(source_gore(&creature(9), "protectron", &interner).unwrap().impact_material.local, MATERIAL_ACTOR_METAL);
        assert!(source_gore(&creature(0), "x", &interner).is_none());
    }

    #[test]
    fn mirelurk_runtime_reaches_the_emitted_race() {
        let interner = StringInterner::new();
        let mut recipe = conv_rigs::test_support::executable_recipe_fixture("fo3", "Fallout3.esm", "fo3");
        let plugin = recipe.projection.base.target_plugin.clone();
        let mut creature = Record::new(conv_legacy_model::ids::SigCode(*b"CREA"), conv_legacy_model::ids::FormKey { local: 1, plugin: interner.intern("Fallout3.esm") });
        creature.fields.push(conv_legacy_model::record::FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(*b"NAM4"), value: FieldValue::Uint(10) });
        let speeds = [77.0, 77.0, 77.0, 77.0, 77.0, 256.0, 77.0, 77.0];
        let MovementTypeChoice::Synthesized(speeds) = choose("mirelurk", speeds) else { panic!("mirelurk synthesizes") };
        recipe.projection.race_runtime = conv_rigs::CreatureRaceRuntime {
            health: Some(f32::from(recipe.projection.variants[0].health)),
            gore: source_gore(&creature, "mirelurk", &interner),
            movement: Some(conv_rigs::CreatureMovementTypes {
                default: conv_rigs::CreatureMovementType::Synthesized { form_key: TargetFormKey::new(0xDFF, &plugin), editor_id: "B21_Mirelurk_MT".into(), speeds, sprint: None },
                fly: None,
            }),
            ground_race: None,
            npc_skins: Vec::new(),
        };
        recipe.batch_intent.required_target_records = recipe.projection.race_runtime.dependencies();
        recipe.field_receipts = conv_rigs::SourceRigExecutableRecipe::required_field_receipts_from_source_for_intent(
            &recipe.rig, &recipe.graph, &recipe.projection, &recipe.key_plan, &recipe.batch_intent, None, "fo3");
        let batch = recipe.rebuild_record_family_batch(&interner).unwrap();
        let records = &batch.closures[0].closure.records;
        let rendered = records.iter().filter(|record| matches!(record.sig.as_str(), "RACE" | "MOVT"))
            .map(|record| super::super::legacy::render_record(record, &interner)).collect::<String>();
        println!("{rendered}");
        let race = records.iter().find(|record| record.sig.as_str() == "RACE").unwrap();
        for sig in ["PRPS", "MTNM", "WKMV", "NAM4", "CNAM", "NAM2"] {
            assert!(race.fields.iter().any(|field| field.sig.as_str() == sig), "RACE lacks {sig}");
        }
        assert!(records.iter().any(|record| record.sig.as_str() == "MOVT" && record.form_key.local == 0xDFF));
    }
}
