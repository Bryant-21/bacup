use std::{collections::BTreeMap, path::Path};

use conv_core::error::ConversionError;
use conv_legacy_model::{
    formkey_mapper::FormKeyMapper,
    ids::{FormKey, SigCode, SubrecordSig},
    record::{FieldEntry, FieldValue, Record},
};
use serde_json::json;

use super::{
    AnimationEvent,
    skyrim_weapons::{
        self,
        hand_states::{self, Surgery},
        melee,
    },
    weapon_retarget,
};
use crate::{
    fixups::{
        FixupConfig,
        face::{
            build_additive_race_record::{build_additive_race_record, parse_canonical_subgraphs},
            legacy_weapon_profiles::{LegacyWeaponProfileRegistration, weapon_perspective},
        },
    },
    game::Game,
    phase::{Phase, PhaseCtx, PhaseError, PhaseReport},
};

pub(crate) const EQUIPMENT: &str = "B21_TES_ShieldEquipment";
pub(crate) const ACTIVE: &str = "B21_TES_WeaponShieldActive";
/// FusionFramework sets it instead of ACTIVE while the right hand holds no weapon: a spell or nothing.
const BARE: &str = "B21_TES_BareShieldActive";
/// The one-handed sets (`set_registration` EditorIDs after the prefix) a shield joins: registering strips the donor's
/// Anims1hmWeapon gate that FO4's own shield blocks need.
pub(super) const SHIELD_SETS: [&str; 5] =
    ["SkyrimWeapon_1HSword", "SkyrimWeapon_Dagger", "SkyrimWeapon_1HAxe", "SkyrimWeapon_Mace", "OblivionWeapon_OneHand"];

pub(crate) struct ConvertOblivionWeaponAnimationsPhase;

impl Phase for ConvertOblivionWeaponAnimationsPhase {
    fn name(&self) -> &'static str {
        "convert_oblivion_weapon_animations"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        if ctx.run.source != Game::Oblivion || ctx.run.target != Game::Fo4 {
            return Ok(PhaseReport::default());
        }
        ctx.check_cancel()?;
        let target = ctx
            .target_extracted_dir
            .ok_or_else(|| PhaseError::BadParams("Shields require extracted FO4 Havok contracts".into()))?;
        let config = FixupConfig {
            target_master_handle_ids: ctx.run.master_handle_ids.clone(),
            target_schema: Some(ctx.run.schema_target.clone()),
            source_schema: Some(ctx.run.schema_source.clone()),
            target_extracted_dir: Some(target.into()),
            mod_path: Some(ctx.mod_path.into()),
            ..Default::default()
        };
        let mut session = crate::session::open_session(ctx.run.target_handle_id, Some(ctx.run.source_handle_id))
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        let state = ctx
            .run
            .mapper_state
            .as_mut()
            .ok_or_else(|| PhaseError::Internal("Shields require retained mapper state".into()))?;
        let mut mapper = FormKeyMapper::from_state(state, &ctx.run.interner);
        let prefix = ctx
            .params
            .get("mod_prefix")
            .and_then(|value| value.as_str())
            .unwrap_or("B21_ImperialCity");
        let (weapons, registrations) = super::oblivion_weapons::convert(
            &mut session,
            &mut mapper,
            &config,
            prefix,
            ctx.source_extracted_dir,
            target,
            ctx.mod_path,
            ctx.run.config.conversion_workers,
            ctx.run.output_sink.as_deref(),
        )
        .map_err(|e| PhaseError::Internal(format!("Oblivion weapons: {e}")))?;
        let (report, assets) = stage(
            &mut session,
            &mut mapper,
            &config,
            Game::Oblivion,
            prefix,
            ctx.source_extracted_dir,
            target,
            &registrations,
            &[None, None],
            &[None, None],
        )
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
        publish(ctx.mod_path, &assets, ctx.run.output_sink.as_deref())
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        Ok(PhaseReport {
            assets_written: report.assets_written + weapons.assets_written,
            records_added: report.records_added + weapons.records_added,
            records_changed: report.records_changed + weapons.records_changed,
            ..report
        })
    }
}

fn field(record: &mut Record, sig: &[u8; 4], value: FieldValue) {
    if let Some(entry) = record.fields.iter_mut().find(|field| field.sig.0 == *sig) {
        entry.value = value;
    } else {
        record.fields.push(FieldEntry {
            sig: SubrecordSig(*sig),
            value,
        });
    }
}

fn mask(value: &FieldValue) -> Option<u32> {
    match value {
        FieldValue::Uint(value) => u32::try_from(*value).ok(),
        FieldValue::Bytes(bytes) if bytes.len() >= 4 => Some(u32::from_le_bytes(bytes[..4].try_into().unwrap())),
        FieldValue::Struct(fields) => fields.first().and_then(|(_, value)| mask(value)),
        _ => None,
    }
}

fn shield(record: &Record) -> bool {
    record
        .fields
        .iter()
        .find(|field| field.sig.0 == *b"BOD2")
        .and_then(|field| mask(&field.value))
        .is_some_and(|mask| mask & (1 << 29) != 0)
}

/// Per perspective, `spell_hands` is the graph and clip folder of a spell in the right hand.
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage(
    session: &mut crate::session::PluginSession<'_>,
    mapper: &mut FormKeyMapper,
    config: &FixupConfig,
    game: Game,
    prefix: &str,
    source: &Path,
    target: &Path,
    registrations: &[LegacyWeaponProfileRegistration],
    grips: &[Option<weapon_retarget::Rigid>; 2],
    spell_hands: &[Option<(String, String)>; 2],
) -> Result<(PhaseReport, BTreeMap<String, Vec<u8>>), ConversionError> {
    let schema = session.schema().map_err(ConversionError::external)?;
    let mut armors = Vec::new();
    for key in session
        .form_keys_of_sig(SigCode(*b"ARMO"), mapper.interner)
        .map_err(ConversionError::external)?
    {
        if key.plugin != mapper.output_plugin_sym() {
            continue;
        }
        let record = session
            .record_decoded(&key, &schema, mapper.interner)
            .map_err(ConversionError::external)?;
        if shield(&record) {
            armors.push(record);
        }
    }
    if armors.is_empty() {
        return Ok((PhaseReport::default(), BTreeMap::new()));
    }
    let parent = FormKey {
        plugin: mapper.interner.intern("Fallout4.esm"),
        local: 0x166729,
    };
    let template = crate::fixups::master_record_numbering::load_target_race_template_from_masters(
        session, &schema, mapper, config, parent,
    )
    .ok_or_else(|| ConversionError::Missing("FO4 human subgraph template for shields".into()))?;
    let keyed = |mapper: &mut FormKeyMapper, sig: [u8; 4], eid: &str| {
        crate::fixups::allocate_singleton(mapper, SigCode(sig), eid).map_err(|error| ConversionError::InvalidData(error.to_string()))
    };
    let mut donors = Vec::new();
    for mut block in parse_canonical_subgraphs(&template) {
        let Some(perspective) = weapon_perspective(&block) else { continue };
        let mut gates: Vec<_> =
            block.target_keywords.iter().map(|key| if key.plugin == parent.plugin { key.local } else { u32::MAX }).collect();
        gates.sort_unstable();
        if gates == [0x023465] || gates == [0x023465, 0x0d20a6] {
            donors.push((block, false, ACTIVE));
        } else if block.subgraph_keywords.is_empty() && gates == if perspective == 1 { vec![] } else { vec![0x02405E, 0x05240E] } {
            block.target_keywords.clear();
            if let Some((graph, folder)) = &spell_hands[perspective as usize] {
                let mut spell = block.clone();
                spell.behaviour_graph = mapper.interner.intern(graph);
                spell.paths.insert(0, mapper.interner.intern(folder));
                spell.subgraph_keywords.push(keyed(mapper, *b"KYWD", skyrim_weapons::phase::HAND_STATE_KEYWORDS[2])?);
                donors.push((spell, true, BARE));
            }
            donors.push((block, false, BARE));
        }
    }
    for registration in registrations
        .iter()
        .filter(|row| SHIELD_SETS.iter().any(|set| row.editor_id == format!("{prefix}_{set}")))
    {
        let keyword = skyrim_weapons::phase::registered_set_keyword(session, &schema, mapper, registration)?;
        for profile in &registration.profiles {
            let mut block = profile.donor.clone();
            block.target_keywords = vec![keyword];
            block.behaviour_graph = mapper.interner.intern(&profile.custom_graph_path);
            block
                .paths
                .splice(0..0, profile.custom_animation_folders.iter().map(|folder| mapper.interner.intern(folder)));
            if !donors.iter().any(|(known, custom, _)| *custom && *known == block) {
                donors.push((block, true, ACTIVE));
            }
        }
    }
    let mut records = Vec::new();
    let mut keys = Vec::new();
    for name in [EQUIPMENT, ACTIVE, BARE] {
        let eid = mapper.interner.intern(name);
        let key = keyed(mapper, *b"KYWD", name)?;
        let mut record = Record::new(SigCode(*b"KYWD"), key);
        record.eid = Some(eid);
        field(&mut record, b"EDID", FieldValue::String(eid));
        records.push(record);
        keys.push(key);
    }
    let mut assets = BTreeMap::new();
    let mut blocks = Vec::new();
    let mut receipts = Vec::new();
    for first in [false, true] {
        let folder = format!("{}/Animations/{prefix}_WeaponShield", melee::actor_root(first));
        let clips = stage_clips(game, source, target, first, &folder, grips[first as usize].as_ref())?;
        let stems: Vec<_> = clips.keys().cloned().collect();
        assets.extend(clips);
        let surgery = Surgery {
            renames: vec![("Block", "Shield_Block".into())],
            // FO4's melee block is over after 0.67 s; a shield stays up until the button is released.
            held: vec!["blockEnd", "blockStop", "attackWinEnd"],
            events: vec![],
            states: if game == Game::SkyrimSe {
                vec![hand_states::NewState {
                    name: "B21_ShieldBash".into(),
                    clip: "Shield_Bash".into(),
                    looping: false,
                    exits: vec![("attackStop".into(), hand_states::Target::Existing(0))],
                }]
            } else {
                vec![]
            },
            // HumanRace's own bash attack row. FO4's graphs know the event and never act on it: its melee weapons have no bash.
            wildcards: if game == Game::SkyrimSe { vec![("meleeAttackBashStart".into(), hand_states::Target::New(0))] } else { vec![] },
        };
        for converted in [false, true] {
            let root = if converted {
                config
                    .mod_path
                    .as_ref()
                    .ok_or_else(|| ConversionError::Missing("Shield output directory".into()))?
                    .join("data/meshes")
            } else {
                target.join("meshes")
            };
            let selected: Vec<_> = donors
                .iter()
                .filter(|(block, custom, _)| *custom == converted && weapon_perspective(block) == Some(first as u16))
                .collect();
            if selected.is_empty() && converted {
                continue;
            }
            let mut graphs: BTreeMap<String, Vec<u8>> = BTreeMap::new();
            for (block, _, _) in &selected {
                let path = mapper
                    .interner
                    .resolve(block.behaviour_graph)
                    .ok_or_else(|| ConversionError::Missing("Shield donor graph path".into()))?
                    .replace('\\', "/");
                if !graphs.contains_key(&path) {
                    graphs.insert(path.clone(), melee::read(&root.join(path))?);
                }
            }
            if graphs.is_empty() {
                return Err(ConversionError::Missing(format!(
                    "Shield donor graphs: first_person={first}"
                )));
            }
            let graphs: Vec<_> = graphs.into_iter().collect();
            let wrappers = hand_states::stage_graphs(
                &graphs,
                &root,
                &format!("{prefix}_Shield_{}", if first { "1P" } else { "3P" }),
                &[],
                &stems,
                first,
                &surgery,
                &mut assets,
                None,
            )?;
            for (donor, _, hand) in selected {
                let path = mapper
                    .interner
                    .resolve(donor.behaviour_graph)
                    .unwrap_or_default()
                    .replace('\\', "/");
                let mut block = donor.clone();
                block.behaviour_graph = mapper.interner.intern(&wrappers[&path].replace('/', "\\"));
                block
                    .paths
                    .insert(0, mapper.interner.intern(&folder.replace('/', "\\")));
                block.subgraph_keywords.push(if *hand == BARE { keys[2] } else { keys[1] });
                blocks.push(block);
            }
            receipts.push(json!({"first_person":first,"converted_weapon":converted,"clips":stems,"graphs":wrappers}));
        }
    }
    for mut armor in armors {
        let mut keywords = Vec::new();
        for entry in armor.fields.iter().filter(|field| field.sig.0 == *b"KWDA") {
            match &entry.value {
                FieldValue::List(values) => keywords.extend(values.iter().cloned()),
                FieldValue::FormKey(key) => keywords.push(FieldValue::FormKey(*key)),
                _ => return Err(ConversionError::InvalidData("Shield has undecoded KWDA".into())),
            }
        }
        if !keywords
            .iter()
            .any(|value| matches!(value, FieldValue::FormKey(key) if *key == keys[0]))
        {
            keywords.push(FieldValue::FormKey(keys[0]));
        }
        field(&mut armor, b"KSIZ", FieldValue::Uint(keywords.len() as u64));
        field(&mut armor, b"KWDA", FieldValue::List(keywords));
        records.push(armor);
    }
    let race_eid = format!("{prefix}_WeaponShieldHumanRaceAdditive");
    let eid = mapper.interner.intern(&race_eid);
    let key = keyed(mapper, *b"RACE", &race_eid)?;
    let mut race = build_additive_race_record(template, parent, &blocks);
    race.form_key = key;
    race.eid = Some(eid);
    field(&mut race, b"EDID", FieldValue::String(eid));
    records.push(race);
    let mut report = PhaseReport {
        assets_written: assets.len() as u32,
        ..Default::default()
    };
    for record in records {
        if session
            .record_decoded(&record.form_key, &schema, mapper.interner)
            .is_ok()
        {
            session
                .replace_record_contents(record, &schema, mapper.interner)
                .map_err(ConversionError::external)?;
            report.records_changed += 1;
        } else {
            session
                .add_record(record, &schema, mapper.interner)
                .map_err(ConversionError::external)?;
            report.records_added += 1;
        }
    }
    // Letting go of the button reaches these two IDLEs of FO4's, which send nothing: its block clip ends itself, the shield's does not.
    for (view, melee_block_stop, first) in [("1P", 0x01B717, true), ("3P", 0x01DB02, false)] {
        let graph = hand_states::unarmed_graph(first).replace('/', "\\");
        // WornHasKeyword (682).
        let worn = (682, FieldValue::FormKey(keys[0]), 1.0);
        let name = format!("{prefix}_ShieldBlockStop{view}");
        if skyrim_weapons::phase::register_action_idle(session, mapper, &name, melee_block_stop, &graph, "blockStop", worn)? {
            report.records_added += 1;
        } else {
            report.records_changed += 1;
        }
    }
    let path = config
        .mod_path
        .as_ref()
        .ok_or_else(|| ConversionError::Missing("Shield output directory".into()))?
        .join("debug/tes_weapon_animations.json");
    std::fs::create_dir_all(path.parent().unwrap()).map_err(ConversionError::external)?;
    std::fs::write(
        path,
        serde_json::to_vec_pretty(&json!({"profiles":receipts,"subgraph_blocks":blocks.len(),
        "equipment_keyword":EQUIPMENT,"actor_keyword":ACTIVE,"functionality_certified":false,
        "npc_in_game":"unverified","player_in_game":"untested"}))
        .map_err(ConversionError::external)?,
    )
    .map_err(ConversionError::external)?;
    Ok((report, assets))
}

fn stage_clips(
    game: Game,
    source: &Path,
    target: &Path,
    first: bool,
    folder: &str,
    grip: Option<&weapon_retarget::Rigid>,
) -> Result<BTreeMap<String, Vec<u8>>, ConversionError> {
    let mut source_bytes = source_reader(source);
    let profile = melee::melee_profile(1).unwrap();
    let target_meshes = target.join("meshes");
    let output = format!("{folder}/Shield_Block.hkx");
    if game == Game::SkyrimSe {
        let idle = melee::vanilla_clip(&target_meshes, &profile, first, "Idle")
            .ok_or_else(|| ConversionError::Missing("FO4 melee idle".into()))?;
        let rig = melee::load_rig(&source.join("meshes"), &target_meshes, first, "1hm_idle", &idle)?;
        #[cfg(test)]
        assert_shield_calibration(game, first, &rig.skeletons);
        let path = format!("meshes/{}/Animations/shd_blockidle.hkx", melee::actor_root(first));
        let clip = skyrim_weapons::decode_actor_clip(&skyrim_weapons::unpack(&source_bytes(&path)?)?, &rig.skeletons.source_record)?;
        let reference = melee::vanilla_clip(&target_meshes, &profile, first, "Block")
            .ok_or_else(|| ConversionError::Missing("FO4 block clip".into()))?;
        let reference = melee::decode_reference_clip(&melee::read(&reference)?, &rig.skeletons.target_record)?;
        let (bytes, _) =
            melee::encode_clip(&rig, &clip, vec![], &[(melee::RIGHT_WEAPON, melee::SKYRIM_WEAPON_BASIS)], None, grip, (!first).then_some(&reference), 0.0, &output)?;
        let leaf = "shd_blockbash.hkx";
        let path = format!("meshes/{}/Animations/{leaf}", melee::actor_root(first));
        let bash = skyrim_weapons::decode_actor_clip(&skyrim_weapons::unpack(&source_bytes(&path)?)?, &rig.skeletons.source_record)?;
        let triggers = melee::source_trigger_index(&source.join("meshes"), first, &["bashbehavior.hkx"])?;
        let hits = ["preHitFrame", "HitFrame"].map(String::from).into();
        let (mut events, _) = melee::merge_events(&bash, triggers.get(leaf), None, &hits);
        let end = bash.duration - 1.0 / 30.0;
        events.push(AnimationEvent { time: end, source_time: end, text: "attackStop".into() });
        let bash_output = format!("{folder}/Shield_Bash.hkx");
        let (bash_bytes, _) =
            melee::encode_clip(&rig, &bash, events, &[(melee::RIGHT_WEAPON, melee::SKYRIM_WEAPON_BASIS)], None, grip, (!first).then_some(&reference), 0.0, &bash_output)?;
        return Ok([(output, bytes), (bash_output, bash_bytes)].into_iter().collect());
    }
    // The weapon pipeline the Oblivion sets take: the block rests Oblivion's camera on its own first frame, so the 1P
    // view starts where FO4's idle leaves it, and both hands stay where Oblivion holds them.
    let idle = melee::vanilla_clip(&target_meshes, &profile, first, "Idle").ok_or_else(|| ConversionError::Missing("FO4 melee idle".into()))?;
    let rig = super::oblivion_weapons::rig(&mut source_bytes, &target_meshes, first, "blockidle", &idle)?;
    #[cfg(test)]
    assert_shield_calibration(game, first, &rig.skeletons);
    let (clip, _) = super::oblivion_weapons::load_clip(&mut source_bytes, first, "blockidle", None)?;
    let skeletons = &rig.skeletons;
    let reference = melee::vanilla_clip(&target_meshes, &profile, first, "Block")
        .ok_or_else(|| ConversionError::Missing("FO4 block clip".into()))?;
    let reference = melee::decode_reference_clip(&melee::read(&reference)?, &skeletons.target_record)?;
    let (mut converted, _) = super::legacy_weapons::convert_weapon_clip(
        &clip, &skeletons.source, &rig.reference, &skeletons.target, &rig.map, rig.bones, first, &[], None, rig.scale, 1.0,
    )?;
    if !first {
        melee::copy_camera(&mut converted, &reference);
    }
    // Oblivion's converted melee records use FO4 weapon geometry conventions: the weapon keeps FO4's block grip.
    let (rotation, translation) = weapon_retarget::channel_locals(&reference, "Weapon")
        .and_then(|locals| locals.first().copied())
        .ok_or_else(|| ConversionError::Missing("FO4 block clip Weapon track".into()))?;
    let weapon = converted
        .channels
        .iter_mut()
        .find(|channel| channel.bone_name == "Weapon")
        .ok_or_else(|| ConversionError::InvalidData("shield block has no Weapon track".into()))?;
    weapon.rotations.iter_mut().for_each(|key| key.value = rotation.map(f64::from).to_vec());
    weapon.translations.iter_mut().for_each(|key| key.value = translation.map(f64::from).to_vec());
    weapon.scales.iter_mut().for_each(|key| key.value = vec![1.0; 3]);
    let bytes = super::legacy_weapons::encode_weapon_clip(
        &converted,
        &skeletons.target_record,
        &skeletons.target,
        &skeletons.target_path,
        &output,
    )?;
    Ok([(output, bytes)].into_iter().collect())
}

/// Reads `meshes/...` from the Oblivion (or Skyrim) data under `source`: loose files first, then its archives.
pub(crate) fn source_reader(source: &Path) -> impl FnMut(&str) -> Result<Vec<u8>, ConversionError> + '_ {
    let mut archives = bsarchive_native::manager::BA2Manager::new();
    archives.scan_directories(&[source.into()]);
    move |path: &str| {
        let file = source.join(path);
        if source_vfs::is_file(&file) {
            return melee::read(&file);
        }
        archives
            .find(path)
            .map_err(ConversionError::InvalidData)?
            .ok_or_else(|| ConversionError::Missing(path.into()))
    }
}

pub(crate) fn oblivion_pose(
    source_bytes: &mut impl FnMut(&str) -> Result<Vec<u8>, ConversionError>,
    first: bool,
) -> Result<havok_native::animation::pose::PoseSkeleton, ConversionError> {
    let directory = if first { "_1stperson" } else { "_male" };
    let nif = nif_core_native::model::NifFile::from_bytes(
        &source_bytes(&format!("meshes/characters/{directory}/skeleton.nif"))?,
        None,
    )
    .map_err(ConversionError::external)?;
    if first && !nif.blocks.iter().any(|block| block.type_name == "NiNode" && matches!(block.get_field("Name"), Some(nif_core_native::model::NifValue::String(name)) if !name.is_empty())) {
        // TES4's first-person skeleton is an empty placeholder; its KF tracks use the full human rig.
        let full = nif_core_native::model::NifFile::from_bytes(&source_bytes("meshes/characters/_male/skeleton.nif")?, None).map_err(ConversionError::external)?;
        crate::phase::skeleton::nif_reference_pose(&full)
    } else {
        crate::phase::skeleton::nif_reference_pose(&nif)
    }
}

/// The FO4 human bone map with Oblivion's forearm twist names.
pub(crate) fn oblivion_bone_map() -> Result<std::collections::HashMap<String, String>, ConversionError> {
    let mut map = weapon_retarget::humanoid_bone_map()?;
    map.insert("Bip01 L ForearmTwist".into(), "LArm_ForeArm2".into());
    map.insert("Bip01 R ForearmTwist".into(), "RArm_ForeArm2".into());
    Ok(map)
}

pub(crate) fn oblivion_skeletons(
    source_pose: havok_native::animation::pose::PoseSkeleton,
    target_meshes: &Path,
    first: bool,
) -> Result<melee::Skeletons, ConversionError> {
    let source_record = havok_native::animation::parsers::SkeletonRecord {
        name: "Bip01".into(),
        bone_count: source_pose.bone_count(),
        bone_names: source_pose.bone_names.clone(),
        parent_indices: source_pose.parent_indices.clone(),
        reference_pose: source_pose
            .reference_local
            .iter()
            .map(|pose| havok_native::animation::parsers::BonePose {
                t: pose.translation,
                q: pose.rotation,
                s: pose.scale,
            })
            .collect(),
        lock_translation: vec![false; source_pose.bone_count()],
        float_count: 0,
        float_slots: vec![],
        reference_floats: vec![],
        partition_names: vec![],
    };
    let target_path = format!("{}/CharacterAssets/Skeleton.hkx", melee::actor_root(first));
    let target_record = havok_native::animation::parsers::parse_skeleton_xml(&skyrim_weapons::unpack(
        &melee::read(&target_meshes.join(&target_path))?,
    )?)
    .map_err(ConversionError::external)?;
    let target_pose = weapon_retarget::target_reference_pose(&target_record)?;
    Ok(melee::Skeletons {
        source_record,
        target_record,
        source: source_pose,
        target: target_pose,
        target_path,
    })
}

/// The shield meshes are rotated for the bind of the attachment bone the shield hangs on.
#[cfg(test)]
fn assert_shield_calibration(game: Game, first: bool, skeletons: &melee::Skeletons) {
    use havok_native::animation::pose::{Pose, quat_conjugate, quat_mul};
    let (from, to) = if game == Game::SkyrimSe {
        ("Shield", "WeaponLeft")
    } else {
        ("Bip01 L ForearmTwist", "LArm_ForeArm2")
    };
    let source_bone = skeletons
        .source
        .bone_names
        .iter()
        .position(|name| name == from)
        .expect("source shield attachment");
    let target_bone = skeletons
        .target
        .bone_names
        .iter()
        .position(|name| name == to)
        .expect("target shield attachment");
    let source_bind = Pose::from_reference(skeletons.source.clone()).all_model();
    let target_bind = Pose::from_reference(skeletons.target.clone()).all_model();
    let rotation = quat_mul(
        &quat_conjugate(&target_bind[target_bone].rotation),
        &source_bind[source_bone].rotation,
    );
    let shipped = if game == Game::SkyrimSe {
        nif_core_native::tes_shield::SKYRIM_ROTATIONS[first as usize]
    } else {
        nif_core_native::tes_shield::OBLIVION_ROTATION
    };
    let alignment: f32 = shipped.iter().zip(rotation).map(|(a, b)| a * b).sum();
    assert!(
        (alignment.abs() - 1.0).abs() < 1e-5,
        "shield mesh/clip calibration changed: {game:?} first={first}"
    );
}

pub(crate) fn publish(
    mod_path: &Path,
    assets: &BTreeMap<String, Vec<u8>>,
    sink: Option<&crate::sinks::SinkSet>,
) -> Result<(), ConversionError> {
    for (path, bytes) in assets {
        let destination = mod_path.join("data/meshes").join(path);
        std::fs::create_dir_all(destination.parent().unwrap()).map_err(ConversionError::external)?;
        std::fs::write(&destination, bytes).map_err(ConversionError::external)?;
        if let Some(sink) = sink {
            sink.add_existing_file(&format!("meshes/{path}"), &destination)
                .map_err(ConversionError::external)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires installed FO4 master and extracted TES/FO4 assets"]
    fn installed_weapon_shield_profiles_round_trip_for_both_games_and_views() {
        use conv_legacy_model::{formkey_mapper::MapperOptions, sym::StringInterner};
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_load_index_native,
            plugin_handle_new_native,
        };
        let root = std::env::var_os("B21_REPO").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."), std::path::PathBuf::from).join("extracted");
        let master = plugin_handle_load_index_native(
            &format!("{}/Data/Fallout4.esm", std::env::var("FO4_DIR").unwrap_or("C:/Games/Fallout 4".into())),
            Some("fo4"),
            None,
            None,
        )
        .unwrap();
        for (game, directory) in [(Game::SkyrimSe, "skyrimse"), (Game::Oblivion, "oblivion")] {
            let temp = tempfile::tempdir().unwrap();
            let target = plugin_handle_new_native("B21_ShieldTest.esp", Some("fo4")).unwrap();
            plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
            {
                let mut interner = StringInterner::new();
                let mut mapper = FormKeyMapper::new(
                    [],
                    MapperOptions {
                        output_plugin_name: "B21_ShieldTest.esp".into(),
                        target_master_names: vec!["Fallout4.esm".into()],
                        ..Default::default()
                    },
                    &mut interner,
                );
                let mut session = crate::session::open_session(target, None).unwrap();
                let schema = session.schema().unwrap();
                let source = mapper.interner.intern("__shield_fixture__");
                let key = mapper.allocate_or_resolve(
                    FormKey {
                        plugin: source,
                        local: 1,
                    },
                    None,
                    SigCode(*b"ARMO"),
                );
                let mut armor = Record::new(SigCode(*b"ARMO"), key);
                field(&mut armor, b"BOD2", FieldValue::Uint(1 << 29));
                session.add_record(armor, &schema, mapper.interner).unwrap();
                let config = FixupConfig {
                    target_master_handle_ids: vec![master],
                    mod_path: Some(temp.path().into()),
                    ..Default::default()
                };
                let mut registrations = Vec::new();
                let mut weapon_keywords = Vec::new();
                if game == Game::SkyrimSe {
                    use crate::fixups::face::legacy_weapon_profiles::{
                        LegacyWeaponProfile, discover_legacy_weapon_donor_profiles,
                    };
                    let donor_weapon = FormKey {
                        plugin: mapper.interner.intern("Fallout4.esm"),
                        local: 0x033fe0,
                    };
                    let donors =
                        discover_legacy_weapon_donor_profiles(&mut session, &mut mapper, &config, donor_weapon)
                            .unwrap();
                    let mut profiles = Vec::new();
                    for donor in donors {
                        let first = weapon_perspective(&donor) == Some(1);
                        let path = mapper
                            .interner
                            .resolve(donor.behaviour_graph)
                            .unwrap()
                            .replace('\\', "/");
                        let folder = format!("{}/Animations/ConvertedFixture", melee::actor_root(first));
                        let clips = vec![format!("{folder}/Idle.hkx")];
                        let cloned = super::super::weapon_actor_graph::stage_source_attachment_graphs(
                            &path,
                            &melee::read(&root.join("fo4/meshes").join(&path)).unwrap(),
                            &root.join("fo4/meshes"),
                            "ConvertedFixture",
                            &["weaponDraw", "weaponSheathe"],
                            &clips,
                            None,
                        )
                        .unwrap();
                        publish(temp.path(), &cloned.assets.into_iter().collect(), None).unwrap();
                        profiles.push(LegacyWeaponProfile {
                            donor,
                            custom_graph_path: cloned.wrapper_path,
                            custom_animation_folders: vec![folder],
                            emitted_clip_paths: clips,
                        });
                    }
                    for category in 1..=6 {
                        let profile = melee::melee_profile(category).unwrap();
                        let eid = format!("B21_Test_SkyrimWeapon_{}", profile.key);
                        let keyword_eid = mapper.interner.intern(&format!("{eid}WeaponAnimationKeyword"));
                        let keyword = mapper.allocate_or_resolve(
                            FormKey {
                                plugin: source,
                                local: 100 + u32::from(category),
                            },
                            Some(keyword_eid),
                            SigCode(*b"KYWD"),
                        );
                        let mut record = Record::new(SigCode(*b"KYWD"), keyword);
                        field(&mut record, b"EDID", FieldValue::String(keyword_eid));
                        session.add_record(record, &schema, mapper.interner).unwrap();
                        let weapon = mapper.allocate_or_resolve(
                            FormKey {
                                plugin: source,
                                local: 200 + u32::from(category),
                            },
                            None,
                            SigCode(*b"WEAP"),
                        );
                        let mut record = Record::new(SigCode(*b"WEAP"), weapon);
                        field(&mut record, b"KSIZ", FieldValue::Uint(1));
                        field(
                            &mut record,
                            b"KWDA",
                            FieldValue::List(vec![FieldValue::FormKey(keyword)]),
                        );
                        session.add_record(record, &schema, mapper.interner).unwrap();
                        registrations.push(LegacyWeaponProfileRegistration {
                            source_weapon: weapon,
                            target_weapon: weapon,
                            donor_weapon,
                            editor_id: eid,
                            profiles: profiles.clone(),
                            animation_set: None,
                        });
                        weapon_keywords.push((keyword, category <= 4));
                    }
                    registrations.push(registrations[0].clone());
                }
                let (report, assets) = stage(
                    &mut session,
                    &mut mapper,
                    &config,
                    game,
                    "B21_Test",
                    &root.join(directory),
                    &root.join("fo4"),
                    &registrations,
                    &[None, None],
                    &[None, None],
                )
                .unwrap();
                assert_eq!(report.records_added, 6);
                assert_eq!(report.records_changed, 1);
                let armor = session.record_decoded(&key, &schema, mapper.interner).unwrap();
                let keywords: Vec<_> = session.form_keys_of_sig(SigCode(*b"KYWD"), mapper.interner).unwrap();
                let mut named = |name| {
                    keywords
                        .iter()
                        .copied()
                        .find(|key| {
                            session
                                .record_decoded(key, &schema, mapper.interner)
                                .unwrap()
                                .eid
                                .and_then(|eid| mapper.interner.resolve(eid))
                                == Some(name)
                        })
                        .unwrap()
                };
                let equipment = named(EQUIPMENT);
                let active = named(ACTIVE);
                let bare = named(BARE);
                assert!(armor.fields.iter().any(|entry| entry.sig.0 == *b"KWDA" && matches!(&entry.value, FieldValue::List(values) if values.contains(&FieldValue::FormKey(equipment)))));
                let race_key = session.form_keys_of_sig(SigCode(*b"RACE"), mapper.interner).unwrap()[0];
                let race = session.record_decoded(&race_key, &schema, mapper.interner).unwrap();
                let blocks = parse_canonical_subgraphs(&race);
                for first in [0, 1] {
                    let hand = |keyword| blocks.iter().any(|block| weapon_perspective(block) == Some(first) && block.subgraph_keywords.contains(keyword));
                    assert!(hand(&active) && hand(&bare));
                }
                for (keyword, eligible) in weapon_keywords {
                    for first in [0, 1] {
                        assert_eq!(
                            blocks.iter().any(|block| weapon_perspective(block) == Some(first)
                                && block.target_keywords.contains(&keyword)),
                            eligible
                        );
                    }
                }
                for (index, block) in blocks.iter().enumerate() {
                    assert!(!blocks[..index].contains(block), "duplicate weapon profile");
                    assert_ne!(block.subgraph_keywords.contains(&active), block.subgraph_keywords.contains(&bare));
                    assert_eq!(block.target_keywords.is_empty(), block.subgraph_keywords.contains(&bare));
                    assert!(
                        assets.contains_key(
                            &mapper
                                .interner
                                .resolve(block.behaviour_graph)
                                .unwrap()
                                .replace('\\', "/")
                        )
                    );
                }
                for (path, bytes) in &assets {
                    havok_native::hkx::HkxFile::read(bytes).unwrap();
                    if path.to_ascii_lowercase().ends_with("_meleebehavior.hkx") {
                        let xml = skyrim_weapons::unpack(bytes).unwrap();
                        let doc = roxmltree::Document::parse(&xml).unwrap();
                        let param = |node: roxmltree::Node<'_, '_>, name: &str| {
                            node.children().find(|child| child.attribute("name") == Some(name)).and_then(|child| child.text()).unwrap_or("").trim().to_string()
                        };
                        let events: Vec<_> = doc.descendants().find(|node| node.attribute("name") == Some("eventNames")).unwrap().children().filter_map(|node| node.is_element().then(|| node.text().unwrap_or(""))).collect();
                        let blocks: Vec<_> = doc.descendants().filter(|node| param(*node, "animationName").ends_with("Shield_Block.hkx")).collect();
                        assert!(!blocks.is_empty(), "{path}");
                        assert_eq!(xml.contains("Shield_Bash.hkx"), game == Game::SkyrimSe, "{path}");
                        for clip in blocks {
                            assert_eq!(param(clip, "mode"), "MODE_LOOPING", "{path}: a held block loops");
                            let triggers = param(clip, "triggers");
                            let sent = doc.descendants().filter(|node| node.attribute("name") == Some(triggers.as_str())).flat_map(|node| node.descendants()).filter(|node| node.attribute("name") == Some("id"));
                            for id in sent {
                                let event = events[id.text().unwrap().trim().parse::<usize>().unwrap()];
                                assert!(!event.starts_with("block"), "{path}: the block clip sends {event}");
                            }
                        }
                        if path.contains("ConvertedFixture") {
                            assert!(skyrim_weapons::unpack(bytes).unwrap().contains("Idle.hkx"));
                        }
                    }
                }
            }
            assert!(plugin_handle_close_native(target));
        }
        assert!(plugin_handle_close_native(master));
    }

    #[test]
    #[ignore = "requires installed Skyrim/Oblivion and FO4 extracted rigs and clips"]
    fn installed_shield_clips_pack_for_first_and_third_person() {
        let root = std::env::var_os("B21_REPO").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."), std::path::PathBuf::from).join("extracted");
        for (game, directory) in [(Game::SkyrimSe, "skyrimse"), (Game::Oblivion, "oblivion")] {
            for first in [false, true] {
                let assets = stage_clips(
                    game,
                    &root.join(directory),
                    &root.join("fo4"),
                    first,
                    "Actors/Test/Animations/Shields",
                    None,
                )
                .unwrap();
                assert_eq!(assets.len(), if game == Game::SkyrimSe { 2 } else { 1 });
                if let Some(bash) = assets.get("Actors/Test/Animations/Shields/Shield_Bash.hkx") {
                    let clip = havok_native::animation::clip::extract_clip(&skyrim_weapons::unpack(bash).unwrap(), None).unwrap();
                    let at = |name: &str| clip.events.iter().find(|event| event.text == name).map(|event| event.time);
                    let (hit, stop) = (at("HitFrame").unwrap(), at("attackStop").unwrap());
                    assert!(0.05 < hit && hit < stop && stop < clip.duration, "first={first}: hit {hit} stop {stop} of {}", clip.duration);
                }
                for bytes in assets.values() {
                    conv_anims::validate_staged_fo4_animation(bytes).unwrap();
                    if game == Game::Oblivion {
                        // The block's body stands where FO4's own does (accumulation root at the actor origin, not turned or lifted); the 1P view starts at FO4's.
                        let target_meshes = root.join("fo4/meshes");
                        let source = root.join(directory);
                        let mut read = source_reader(&source);
                        let profile = melee::melee_profile(1).unwrap();
                        let idle = melee::vanilla_clip(&target_meshes, &profile, first, "Idle").unwrap();
                        let skeletons = super::super::oblivion_weapons::rig(&mut read, &target_meshes, first, "blockidle", &idle).unwrap().skeletons;
                        let block = melee::vanilla_clip(&target_meshes, &profile, first, "Block").unwrap();
                        let pose = |bytes: &[u8]| {
                            let clip = melee::decode_reference_clip(bytes, &skeletons.target_record).unwrap();
                            weapon_retarget::sample_pose(&clip, &skeletons.target, 0.0).all_model()
                        };
                        let (ours, fo4) = (pose(bytes), pose(&melee::read(&block).unwrap()));
                        let index = |bone: &str| skeletons.target.bone_names.iter().position(|name| name == bone).unwrap();
                        let gap = |a: [f32; 3], b: [f32; 3]| (0..3).map(|axis| (a[axis] - b[axis]).powi(2)).sum::<f32>().sqrt();
                        let turn = |a: [f32; 4], b: [f32; 4]| {
                            2.0 * a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>().abs().min(1.0).acos().to_degrees()
                        };
                        // The shield arm as the 1P view sees it: the forearm from the camera, in the camera's frame.
                        let in_view = |world: &[havok_native::animation::pose::QsTransform]| {
                            let (eye, arm) = (&world[index("Camera")], &world[index("LArm_ForeArm2")]);
                            let offset: [f32; 3] = std::array::from_fn(|axis| arm.translation[axis] - eye.translation[axis]);
                            havok_native::animation::pose::quat_rotate(&havok_native::animation::pose::quat_conjugate(&eye.rotation), &offset)
                        };
                        let (com, camera) = (index("COM"), index("Camera"));
                        let report = [
                            ("COM", gap(ours[com].translation, fo4[com].translation), turn(ours[com].rotation, fo4[com].rotation)),
                            ("Camera", gap(ours[camera].translation, fo4[camera].translation), turn(ours[camera].rotation, fo4[camera].rotation)),
                            ("forearm in view", gap(in_view(&ours), in_view(&fo4)), 0.0),
                        ];
                        eprintln!("Oblivion shield first={first} vs FO4's block: {report:?}");
                        assert!(report[1].1 < 1.0 && report[1].2 < 1.0, "first={first}: the camera left FO4's place: {report:?}");
                        if first {
                            assert!(report[0].1 < 1.0 && report[2].1 < 12.0, "the 1P shield arm left the view: {report:?}");
                        } else {
                            assert!(report[0].1 < 20.0 && report[0].2 < 30.0, "the body left FO4's block stance: {report:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires installed Skyrim/Oblivion shield meshes"]
    fn installed_shield_meshes_keep_materials_and_emit_calibrated_first_person_models() {
        let root = std::env::var_os("B21_REPO").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."), std::path::PathBuf::from).join("extracted");
        let temp = tempfile::tempdir().unwrap();
        for (game, model, parent) in [
            ("skyrimse", "shield.nif", "LArm_Hand"),
            ("oblivion", "shield.nif", "LArm_ForeArm2"),
        ] {
            let output = temp.path().join(game).join("shield.nif");
            let report = nif_core_native::convert_file::convert_nif_file(
                &root.join(game).join("meshes/armor/iron").join(model),
                &output,
                game,
                "fo4",
                None,
                &nif_core_native::convert_file::ConvertFileOptions {
                    emit_first_person: true,
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(report.supported && report.errors.is_empty(), "{game}: {report:?}");
            assert!(report.rigid_shield, "{game}: {report:?}");
            let first = Path::new(report.emitted_first_person.as_ref().unwrap());
            for path in [output.as_path(), first] {
                let nif = nif_core_native::model::NifFile::load(path).unwrap();
                assert!(nif.blocks.iter().any(|block| block.type_name == "BSTriShape"));
                assert!(nif.blocks.iter().any(|block| block.get_field("String Data")
                    == Some(&nif_core_native::model::NifValue::String(parent.into()))));
                assert!(
                    nif.blocks
                        .iter()
                        .any(|block| block.type_name == "BSLightingShaderProperty")
                );
                assert!(nif.blocks.iter().any(|block| {
                    block.type_name == "BSShaderTextureSet"
                        && format!("{:?}", block.get_field("Textures"))
                            .to_ascii_lowercase()
                            .contains("shield")
                }));
            }
        }
    }
}
