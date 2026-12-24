use conv_core::converter_ids::form;
use conv_core::error::ConversionError;
use std::path::{Component, Path, PathBuf};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::fixups::face::build_additive_race_record::{
    SubgraphBlock, build_additive_race_record, parse_canonical_subgraphs,
};
use crate::fixups::master_record_numbering::load_target_race_template_from_masters;
use crate::fixups::{FixupConfig, FixupError, FixupReport, SourceIdentities, allocate_keyed_or_vanilla};
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::schema::AuthoringSchema;
use crate::session::PluginSession;
use conv_legacy_model::sym::{StringInterner, Sym};

#[derive(Debug, Clone)]
pub struct LegacyWeaponProfile {
    pub donor: SubgraphBlock,
    pub custom_graph_path: String,
    /// The SAPT folders the clips come from, searched self first.
    pub custom_animation_folders: Vec<String>,
    pub emitted_clip_paths: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LegacyWeaponProfileRegistration {
    pub source_weapon: FormKey,
    pub target_weapon: FormKey,
    /// The FO4 WEAP whose graphs the profiles clone; also lends its preview transform.
    pub donor_weapon: FormKey,
    pub editor_id: String,
    pub profiles: Vec<LegacyWeaponProfile>,
    /// Shared-race mode: weapons naming the same set share one keyword and one copy of its blocks.
    pub animation_set: Option<String>,
}

pub fn legacy_weapon_donor(
    animation_type: u32,
    attack_animation: u8,
    per_round_reload: bool,
    interner: &StringInterner,
) -> Option<FormKey> {
    let local = match animation_type {
        1 => 0x033FE0, // Machete (Anims1hmWeapon)
        2 => 0x0E7AB9, // Sledgehammer (Anims2hmWideWeapon)
        3 | 4 if attack_animation == 50 || per_round_reload => 0x0CE97D,
        3 | 4 => 0x004822,
        5 | 7 if matches!(attack_animation, 38 | 144) => 0x04F46A,
        5..=7 => 0x0DF42E,
        8 => 0x01F669,
        9 => 0x03F6F8,
        _ => return None,
    };
    Some(FormKey {
        local,
        plugin: interner.intern("Fallout4.esm"),
    })
}

pub fn discover_legacy_weapon_donor_profiles(
    session: &mut PluginSession,
    mapper: &mut FormKeyMapper,
    config: &FixupConfig,
    donor_weapon: FormKey,
) -> Result<Vec<SubgraphBlock>, FixupError> {
    let schema = session.schema().map_err(handle_error)?;
    let weapon =
        load_target_race_template_from_masters(session, &schema, mapper, config, donor_weapon)
            .ok_or_else(|| FixupError::Other("legacy weapon donor WEAP is not loaded".into()))?;
    if weapon.sig.as_str() != "WEAP" {
        return Err(FixupError::Other(
            "legacy weapon donor is not a WEAP".into(),
        ));
    }
    let parent = human_subgraph_parent(mapper.interner);
    let template = load_target_race_template_from_masters(session, &schema, mapper, config, parent)
        .ok_or_else(|| FixupError::Other("FO4 human subgraph template is not loaded".into()))?;
    let keywords: FxHashSet<_> = weapon_keywords(&weapon)?.into_iter().collect();
    Ok(select_donor_profiles(
        parse_canonical_subgraphs(&template),
        &keywords,
    ))
}

fn select_donor_profiles(
    blocks: Vec<SubgraphBlock>,
    keywords: &FxHashSet<FormKey>,
) -> Vec<SubgraphBlock> {
    let mut selected: Vec<SubgraphBlock> = Vec::new();
    let mut contexts = FxHashMap::default();
    for block in blocks {
        let Some(perspective) = weapon_perspective(&block) else {
            continue;
        };
        if block.target_keywords.is_empty()
            || !block
                .target_keywords
                .iter()
                .all(|keyword| keywords.contains(keyword))
        {
            continue;
        }
        let key = (perspective, block.subgraph_keywords.clone());
        if let Some(&index) = contexts.get(&key) {
            let existing: &mut SubgraphBlock = &mut selected[index];
            if block.target_keywords.len() > existing.target_keywords.len() {
                *existing = block;
            }
        } else {
            contexts.insert(key, selected.len());
            selected.push(block);
        }
    }
    selected
}

/// One additive RACE per registration (Skyrim: one registration per weapon set).
pub fn register_legacy_weapon_profiles(
    session: &mut PluginSession,
    mapper: &mut FormKeyMapper,
    config: &FixupConfig,
    meshes_root: &Path,
    registrations: &[LegacyWeaponProfileRegistration],
) -> Result<FixupReport, FixupError> {
    register_profiles(session, mapper, config, meshes_root, registrations, None)
}

/// Per-weapon keywords, every block in one additive RACE named `race_editor_id`. The engine's `RaceSubGraphData::AddData` only drops a
/// block whose actor and target keyword sets both equal an earlier block's, so blocks gated on distinct weapon keywords coexist.
pub fn register_legacy_weapon_profiles_shared_race(
    session: &mut PluginSession,
    mapper: &mut FormKeyMapper,
    config: &FixupConfig,
    meshes_root: &Path,
    registrations: &[LegacyWeaponProfileRegistration],
    race_editor_id: &str,
) -> Result<FixupReport, FixupError> {
    register_profiles(session, mapper, config, meshes_root, registrations, Some(race_editor_id))
}

fn register_profiles(
    session: &mut PluginSession,
    mapper: &mut FormKeyMapper,
    config: &FixupConfig,
    meshes_root: &Path,
    registrations: &[LegacyWeaponProfileRegistration],
    shared_race: Option<&str>,
) -> Result<FixupReport, FixupError> {
    let mut report = FixupReport::empty();
    if registrations.is_empty() {
        return Ok(report);
    }
    let schema = session.schema().map_err(handle_error)?;
    let parent = human_subgraph_parent(mapper.interner);
    let template = load_target_race_template_from_masters(session, &schema, mapper, config, parent)
        .ok_or_else(|| FixupError::Other("FO4 human subgraph template is not loaded".into()))?;
    // A frame wearer animates on PowerArmorRace, which has no block for a weapon without FO4's own gate keywords.
    let power_armor = power_armor_race(mapper.interner);
    let power_armor_template = load_target_race_template_from_masters(session, &schema, mapper, config, power_armor)
        .ok_or_else(|| FixupError::Other("FO4 PowerArmorRace is not loaded".into()))?;
    let power_armor_donors = parse_canonical_subgraphs(&power_armor_template);
    let mut shared_blocks = Vec::new();
    let mut shared_power_armor_blocks = Vec::new();
    let mut shared_keywords = FxHashSet::default();
    let mut new_records = Vec::new();
    let mut staged = FxHashSet::default();

    for registration in registrations {
        let validation = validate_staged_profiles(meshes_root, &registration.profiles, &mut staged);
        if let Err(reason) = validation {
            report.warnings.push(mapper.interner.intern(&format!(
                "legacy_weapon_profiles:{}:{reason}",
                registration.editor_id,
            )));
            continue;
        }
        if registration.target_weapon.plugin != mapper.output_plugin_sym() {
            return Err(FixupError::Other(
                "legacy weapon profile must own its WEAP".into(),
            ));
        }
        let mut weapon = session
            .record_decoded(&registration.target_weapon, &schema, mapper.interner)
            .map_err(handle_error)?;
        if weapon.sig.as_str() != "WEAP" {
            return Err(FixupError::Other(
                "legacy weapon profile target is not a WEAP".into(),
            ));
        }
        let mut keywords = weapon_keywords(&weapon)?;
        let shared_set = registration.animation_set.as_deref().filter(|_| shared_race.is_some());
        let keyword_eid = mapper.interner.intern(&format!(
            "{}WeaponAnimationKeyword",
            shared_set.unwrap_or(&registration.editor_id),
        ));
        let source_weapon = form(
            mapper.interner.resolve(registration.source_weapon.plugin).unwrap_or(""),
            registration.source_weapon.local,
        )
        .to_string();
        let keyword_fk = match shared_set {
            Some(set) => allocate_keyed_or_vanilla(mapper, "KYWD.weapon_anim_set", set, keyword_eid, SigCode(*b"KYWD"))?,
            None => allocate_keyed_or_vanilla(mapper, "KYWD.weapon_anim", &source_weapon, keyword_eid, SigCode(*b"KYWD"))?,
        };
        // Gate every block on the weapon's own keyword alone and keep the donor's gates off the weapon: vanilla blocks gated on a grip
        // alone otherwise win the 3P slot.
        let donor_gates: FxHashSet<FormKey> = registration
            .profiles
            .iter()
            .flat_map(|profile| profile.donor.target_keywords.iter().copied())
            .chain(vanilla_grip_keywords(mapper.interner))
            .collect();
        let blocks = registration
            .profiles
            .iter()
            .map(|profile| {
                let mut block = profile.donor.clone();
                block.behaviour_graph = mapper.interner.intern(&profile.custom_graph_path);
                let ours: Vec<_> = profile.custom_animation_folders.iter().map(|folder| mapper.interner.intern(folder)).collect();
                block.paths.retain(|path| !ours.contains(path));
                block.paths.splice(0..0, ours);
                block.target_keywords = vec![keyword_fk];
                block
            })
            .collect::<Vec<_>>();
        keywords.retain(|keyword| !donor_gates.contains(keyword));
        if !keywords.contains(&keyword_fk) {
            keywords.push(keyword_fk);
        }
        set_weapon_keywords(&mut weapon, keywords);
        let donor = load_target_race_template_from_masters(session, &schema, mapper, config, registration.donor_weapon)
            .ok_or_else(|| FixupError::Other("legacy weapon donor WEAP is not loaded".into()))?;
        set_preview_transform(&mut weapon, &donor);
        let mut power_armor_blocks = select_donor_profiles(power_armor_donors.clone(), &weapon_keywords(&donor)?.into_iter().collect());
        for block in &mut power_armor_blocks {
            block.target_keywords = vec![keyword_fk];
        }
        if shared_race.is_none() || shared_keywords.insert(keyword_fk) {
            let mut keyword = Record::new(SigCode(*b"KYWD"), keyword_fk);
            set_editor_id(&mut keyword, keyword_eid);
            new_records.push(keyword);
            if shared_race.is_some() {
                shared_blocks.extend(blocks.iter().cloned());
                shared_power_armor_blocks.extend(power_armor_blocks.iter().cloned());
            }
        }
        if shared_race.is_none() {
            let eid = &registration.editor_id;
            new_records.push(additive_race(mapper, "RACE.weapon_profile", &source_weapon, &format!("{eid}HumanRaceAdditive"), &template, parent, &blocks)?);
            if !power_armor_blocks.is_empty() {
                let eid = format!("{eid}PowerArmorRaceAdditive");
                new_records.push(additive_race(mapper, "RACE.weapon_profile_power_armor", &source_weapon, &eid, &power_armor_template, power_armor, &power_armor_blocks)?);
            }
        }
        session
            .replace_record_contents(weapon, &schema, mapper.interner)
            .map_err(handle_error)?;
        report.records_changed += 1;
    }
    if let Some(eid) = shared_race.filter(|_| !shared_blocks.is_empty()) {
        new_records.push(additive_race(mapper, "RACE.weapon_profile_shared", eid, eid, &template, parent, &shared_blocks)?);
        if !shared_power_armor_blocks.is_empty() {
            let eid = eid.replace("HumanRace", "PowerArmorRace");
            new_records.push(additive_race(mapper, "RACE.weapon_profile_shared", &eid, &eid, &power_armor_template, power_armor, &shared_power_armor_blocks)?);
        }
    }
    upsert_all(session, &schema, mapper.interner, new_records, &mut report)?;
    Ok(report)
}

fn additive_race(
    mapper: &mut FormKeyMapper,
    kind: &'static str,
    identity: &str,
    editor_id: &str,
    template: &Record,
    parent: FormKey,
    blocks: &[SubgraphBlock],
) -> Result<Record, FixupError> {
    let eid = mapper.interner.intern(editor_id);
    let form_key = allocate_keyed_or_vanilla(mapper, kind, identity, eid, SigCode(*b"RACE"))?;
    let mut race = build_additive_race_record(template.clone(), parent, blocks);
    race.form_key = form_key;
    set_editor_id(&mut race, eid);
    Ok(race)
}

/// A furniture's own animation set: FO4's furniture blocks gated on `donor_keyword` alone, for any actor, are gated on a new KYWD
/// `keyword_editor_id` instead, in one additive RACE `race_editor_id`. The 3P block plays `graph_3p` with `folder_3p` searched first.
/// Each of `furniture` swaps `donor_keyword` for the new keyword.
#[allow(clippy::too_many_arguments)]
pub fn register_furniture_profile(
    session: &mut PluginSession,
    mapper: &mut FormKeyMapper,
    config: &FixupConfig,
    furniture: &[FormKey],
    donor_keyword: FormKey,
    keyword_editor_id: &str,
    race_editor_id: &str,
    graph_3p: &str,
    folder_3p: &str,
) -> Result<FixupReport, FixupError> {
    let mut report = FixupReport::empty();
    if furniture.is_empty() {
        return Ok(report);
    }
    let schema = session.schema().map_err(handle_error)?;
    let parent = human_subgraph_parent(mapper.interner);
    let template = load_target_race_template_from_masters(session, &schema, mapper, config, parent)
        .ok_or_else(|| FixupError::Other("FO4 human subgraph template is not loaded".into()))?;
    let keyword_eid = mapper.interner.intern(keyword_editor_id);
    let keyword_fk = allocate_keyed_or_vanilla(mapper, "KYWD.furniture_profile", keyword_editor_id, keyword_eid, SigCode(*b"KYWD"))?;
    let (graph_3p, folder_3p) = (mapper.interner.intern(graph_3p), mapper.interner.intern(folder_3p));
    let blocks = furniture_blocks(parse_canonical_subgraphs(&template), donor_keyword, keyword_fk, graph_3p, folder_3p);
    if !blocks.iter().any(|block| furniture_perspective(block) == Some(0)) {
        return Err(FixupError::Other("FO4 has no 3P furniture block gated on the donor keyword alone".into()));
    }
    for key in furniture {
        if key.plugin != mapper.output_plugin_sym() {
            return Err(FixupError::Other("furniture profile must own its FURN".into()));
        }
        let mut record = session.record_decoded(key, &schema, mapper.interner).map_err(handle_error)?;
        let mut keywords = weapon_keywords(&record)?;
        match keywords.iter().position(|keyword| *keyword == donor_keyword) {
            Some(index) => keywords[index] = keyword_fk,
            None if !keywords.contains(&keyword_fk) => keywords.push(keyword_fk),
            None => {}
        }
        set_weapon_keywords(&mut record, keywords);
        session.replace_record_contents(record, &schema, mapper.interner).map_err(handle_error)?;
        report.records_changed += 1;
    }
    let mut keyword = Record::new(SigCode(*b"KYWD"), keyword_fk);
    set_editor_id(&mut keyword, keyword_eid);
    let race_eid = mapper.interner.intern(race_editor_id);
    let race_fk = allocate_keyed_or_vanilla(mapper, "RACE.furniture_profile", keyword_editor_id, race_eid, SigCode(*b"RACE"))?;
    let mut race = build_additive_race_record(template, parent, &blocks);
    race.form_key = race_fk;
    set_editor_id(&mut race, race_eid);
    upsert_all(session, &schema, mapper.interner, vec![keyword, race], &mut report)?;
    Ok(report)
}

fn furniture_blocks(blocks: Vec<SubgraphBlock>, donor: FormKey, keyword: FormKey, graph_3p: Sym, folder_3p: Sym) -> Vec<SubgraphBlock> {
    blocks
        .into_iter()
        .filter(|block| block.target_keywords == [donor] && block.subgraph_keywords.is_empty() && furniture_perspective(block).is_some())
        .map(|mut block| {
            block.target_keywords = vec![keyword];
            if furniture_perspective(&block) == Some(0) {
                block.behaviour_graph = graph_3p;
                block.paths.insert(0, folder_3p);
            }
            block
        })
        .collect()
}

/// `SRAF` role 2 (furniture): its perspective (0 = 3P, 1 = 1P).
fn furniture_perspective(block: &SubgraphBlock) -> Option<u16> {
    let flags = block.flags_bytes.as_deref()?;
    let role = u16::from_le_bytes(flags.get(..2)?.try_into().ok()?);
    let perspective = u16::from_le_bytes(flags.get(2..4)?.try_into().ok()?);
    (role == 2).then_some(perspective)
}

/// FO4 plays a gun's fire sound only through the KSSM selected by the weapon's `Sound` keywords (`EquippedWeaponData::SetupFireSounds`,
/// s_10_Player added for the player); DNAM's attack slots are silent on guns, so each distinct source fire sound gets its keyword and KSSMs here.
pub fn register_gun_fire_sounds(
    session: &mut PluginSession,
    mapper: &mut FormKeyMapper,
    prefix: &str,
    weapons: impl IntoIterator<Item = FormKey>,
) -> Result<FixupReport, FixupError> {
    const GUN_ANIMATION_TYPE: u8 = 9;
    const KEYWORD_TYPE_SOUND: u64 = 6;
    const DNAM_ANIMATION_TYPE: usize = 54;
    const DNAM_SOUND_ATTACK: usize = 73;
    const DNAM_SOUND_ATTACK_2D: usize = 77;
    const DNAM_SOUND_ATTACK_LOOP: usize = 81;
    const DNAM_SOUND_FAIL: usize = 85;
    let mut report = FixupReport::empty();
    let schema = session.schema().map_err(handle_error)?;
    let player_keyword = FormKey { local: 0x051747, plugin: mapper.interner.intern("Fallout4.esm") };
    let masters: Vec<Sym> = session.target_masters().iter().map(|name| mapper.interner.intern(name)).collect();
    let output = mapper.output_plugin_sym();
    let interner = mapper.interner;
    let sound_identities = SourceIdentities::new(mapper);
    let mut registered: FxHashSet<FormKey> = FxHashSet::default();
    let mut new_records = Vec::new();
    for weapon_key in weapons {
        let mut weapon = session.record_decoded(&weapon_key, &schema, mapper.interner).map_err(handle_error)?;
        let Some(dnam) = weapon.fields.iter_mut().find(|field| field.sig.0 == *b"DNAM") else { continue };
        let FieldValue::Bytes(dnam) = &mut dnam.value else { continue };
        if dnam.len() < DNAM_SOUND_FAIL || dnam[DNAM_ANIMATION_TYPE] != GUN_ANIMATION_TYPE {
            continue;
        }
        let sound = |at: usize| {
            let raw = u32::from_le_bytes(dnam[at..at + 4].try_into().unwrap());
            let local = raw & 0x00FF_FFFF;
            (local != 0).then(|| {
                FormKey { local, plugin: masters.get((raw >> 24) as usize).copied().unwrap_or(output) }
            })
        };
        let Some(fire) = sound(DNAM_SOUND_ATTACK).or_else(|| sound(DNAM_SOUND_ATTACK_LOOP)) else { continue };
        let player_fire = sound(DNAM_SOUND_ATTACK_2D).unwrap_or(fire);
        // Vanilla guns leave these empty; the KSSMs below own the sounds.
        dnam[DNAM_SOUND_ATTACK..DNAM_SOUND_FAIL].fill(0);
        let sounds = format!("{}|{}", sound_identities.of(fire), sound_identities.of(player_fire));
        let keyword_eid = format!("s_40_{prefix}_Fire_{}", sounds.replace(|c: char| !c.is_ascii_alphanumeric(), "_"));
        let eid_sym = interner.intern(&keyword_eid);
        let keyword_fk = allocate_keyed_or_vanilla(mapper, "KYWD.gun_fire", &sounds, eid_sym, SigCode(*b"KYWD"))?;
        if registered.insert(keyword_fk) {
            let mut keyword = Record::new(SigCode(*b"KYWD"), keyword_fk);
            set_editor_id(&mut keyword, eid_sym);
            keyword.fields.push(FieldEntry { sig: SubrecordSig(*b"TNAM"), value: FieldValue::Uint(KEYWORD_TYPE_SOUND) });
            new_records.push(keyword);
            for (suffix, primary, keywords) in [("NPC", fire, vec![keyword_fk]), ("Player", player_fire, vec![player_keyword, keyword_fk])] {
                let eid = format!("{keyword_eid}{suffix}");
                let kssm_fk = allocate_keyed_or_vanilla(mapper, "KSSM.gun_fire", format_args!("{sounds}|{suffix}"), interner.intern(&eid), SigCode(*b"KSSM"))?;
                let kssm = crate::phase::starfield_sounds::build_kssm(kssm_fk, &eid, primary, &keywords, &[], mapper.interner);
                new_records.push(kssm);
            }
        }
        let mut keywords = weapon_keywords(&weapon)?;
        if !keywords.contains(&keyword_fk) {
            keywords.push(keyword_fk);
        }
        set_weapon_keywords(&mut weapon, keywords);
        session.replace_record_contents(weapon, &schema, mapper.interner).map_err(handle_error)?;
        report.records_changed += 1;
    }
    upsert_all(session, &schema, mapper.interner, new_records, &mut report)?;
    Ok(report)
}

/// Adds each record, or overwrites the one already under its key, in order. Callers call this once their reads are done: an add drops
/// the plugin's record indexes, so a `record_decoded` after each add would rebuild them from the whole plugin.
fn upsert_all(
    session: &mut PluginSession,
    schema: &AuthoringSchema,
    interner: &StringInterner,
    records: Vec<Record>,
    report: &mut FixupReport,
) -> Result<(), FixupError> {
    let mut present: FxHashSet<FormKey> = records
        .iter()
        .map(|record| record.form_key)
        .filter(|key| session.record_decoded(key, schema, interner).is_ok())
        .collect();
    for record in records {
        // A key repeated in `records` overwrites the record its first one added.
        if present.insert(record.form_key) {
            session.add_record(record, schema, interner).map_err(handle_error)?;
            report.records_added += 1;
        } else {
            session.replace_record_contents(record, schema, interner).map_err(handle_error)?;
            report.records_changed += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
fn upsert_one_by_one(
    session: &mut PluginSession,
    schema: &AuthoringSchema,
    interner: &StringInterner,
    records: Vec<Record>,
    report: &mut FixupReport,
) -> Result<(), FixupError> {
    for record in records {
        if session.record_decoded(&record.form_key, schema, interner).is_ok() {
            session.replace_record_contents(record, schema, interner).map_err(handle_error)?;
            report.records_changed += 1;
        } else {
            session.add_record(record, schema, interner).map_err(handle_error)?;
            report.records_added += 1;
        }
    }
    Ok(())
}

pub fn weapon_perspective(block: &SubgraphBlock) -> Option<u16> {
    let flags = block.flags_bytes.as_deref()?;
    let role = u16::from_le_bytes(flags.get(..2)?.try_into().ok()?);
    let perspective = u16::from_le_bytes(flags.get(2..4)?.try_into().ok()?);
    (role == 1 && perspective <= 1).then_some(perspective)
}

fn vanilla_grip_keywords(interner: &StringInterner) -> impl Iterator<Item = FormKey> + '_ {
    // AnimsFP10mm comes from the generic pistol keyword rule: a vanilla 1P block is gated on it alone, so a weapon on another donor
    // would lose the 1P slot to the 10mm set.
    [0x01F947, 0x01F948, 0x0464EF, 0x0AA937, 0x04C7EA].into_iter().map(|local| FormKey {
        local,
        plugin: interner.intern("Fallout4.esm"),
    })
}

fn human_subgraph_parent(interner: &StringInterner) -> FormKey {
    FormKey {
        local: 0x166729,
        plugin: interner.intern("Fallout4.esm"),
    }
}

fn power_armor_race(interner: &StringInterner) -> FormKey {
    FormKey { local: 0x01D31E, plugin: interner.intern("Fallout4.esm") }
}

fn handle_error(error: impl std::fmt::Display) -> FixupError {
    FixupError::HandleError(error.to_string())
}

fn relative_mesh_path(value: &str) -> Result<PathBuf, ConversionError> {
    let normalized = value.replace('\\', "/");
    let path = PathBuf::from(&normalized);
    if normalized.is_empty()
        || normalized.contains(':')
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(ConversionError::InvalidData(format!("invalid relative mesh path: {value}")));
    }
    Ok(path)
}

/// `staged` holds the files already found on disk: the weapons of one animation set, and the
/// profiles of one perspective, name the same graph and clips.
fn validate_staged_profiles(
    root: &Path,
    profiles: &[LegacyWeaponProfile],
    staged: &mut FxHashSet<PathBuf>,
) -> Result<(), ConversionError> {
    if profiles.is_empty() {
        return Err(ConversionError::InvalidData("no profiles".into()));
    }
    let mut is_staged = |relative: &Path| {
        staged.contains(relative) || (source_vfs::is_file(&root.join(relative)) && staged.insert(relative.to_path_buf()))
    };
    for profile in profiles {
        if weapon_perspective(&profile.donor).is_none() || profile.donor.target_keywords.is_empty()
        {
            return Err(ConversionError::InvalidData("donor is not a gated human weapon profile".into()));
        }
        let graph = relative_mesh_path(&profile.custom_graph_path)?;
        let folders = profile.custom_animation_folders.iter().map(|folder| relative_mesh_path(folder)).collect::<Result<Vec<_>, _>>()?;
        if !is_staged(&graph) {
            return Err(ConversionError::InvalidData(format!(
                "graph is not staged: {}",
                profile.custom_graph_path
            )));
        }
        if profile.emitted_clip_paths.is_empty() {
            return Err(ConversionError::InvalidData("no staged source clips".into()));
        }
        for clip in &profile.emitted_clip_paths {
            let clip_path = relative_mesh_path(clip)?;
            if !folders.iter().any(|folder| clip_path.starts_with(folder)) || !is_staged(&clip_path) {
                return Err(ConversionError::InvalidData(format!(
                    "source clip is not staged in its profile folder: {clip}"
                )));
            }
        }
    }
    Ok(())
}

fn weapon_keywords(record: &Record) -> Result<Vec<FormKey>, FixupError> {
    let mut keywords = Vec::new();
    for entry in record.fields.iter().filter(|entry| entry.sig.0 == *b"KWDA") {
        match &entry.value {
            FieldValue::List(values) => {
                for value in values {
                    let FieldValue::FormKey(keyword) = value else {
                        return Err(FixupError::Other(
                            "WEAP KWDA has an undecoded keyword".into(),
                        ));
                    };
                    keywords.push(*keyword);
                }
            }
            FieldValue::FormKey(keyword) => keywords.push(*keyword),
            _ => return Err(FixupError::Other("WEAP KWDA is not decoded".into())),
        }
    }
    Ok(keywords)
}

fn set_weapon_keywords(record: &mut Record, keywords: Vec<FormKey>) {
    let insertion = record
        .fields
        .iter()
        .position(|field| matches!(field.sig.as_str(), "KSIZ" | "KWDA"))
        .unwrap_or(record.fields.len());
    record
        .fields
        .retain(|field| !matches!(field.sig.as_str(), "KSIZ" | "KWDA"));
    record.fields.insert(
        insertion,
        FieldEntry {
            sig: SubrecordSig(*b"KSIZ"),
            value: FieldValue::Uint(keywords.len() as u64),
        },
    );
    record.fields.insert(
        insertion + 1,
        FieldEntry {
            sig: SubrecordSig(*b"KWDA"),
            value: FieldValue::List(keywords.into_iter().map(FieldValue::FormKey).collect()),
        },
    );
}

/// Source games have no PTRN; without one FO4's Pip-Boy and inspect cameras sit on top of the model.
/// The weapon's donor framing wins over the size-based one the legacy translate rules assign.
fn set_preview_transform(weapon: &mut Record, donor: &Record) {
    let Some(ptrn) = donor.fields.iter().find(|field| field.sig.0 == *b"PTRN") else {
        return;
    };
    weapon.fields.retain(|field| field.sig.0 != *b"PTRN");
    let insertion = weapon
        .fields
        .iter()
        .rposition(|field| matches!(field.sig.as_str(), "EDID" | "VMAD" | "OBND"))
        .map_or(0, |index| index + 1);
    weapon.fields.insert(insertion, ptrn.clone());
}

fn set_editor_id(record: &mut Record, eid: Sym) {
    record.eid = Some(eid);
    if let Some(field) = record
        .fields
        .iter_mut()
        .find(|field| field.sig.0 == *b"EDID")
    {
        field.value = FieldValue::String(eid);
    } else {
        record.fields.insert(
            0,
            FieldEntry {
                sig: SubrecordSig(*b"EDID"),
                value: FieldValue::String(eid),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::formkey_mapper::MapperOptions;
    use crate::session::open_session;
    use esp_authoring_core::plugin_runtime::{
        plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_new_native,
        plugin_handle_to_bytes_native,
    };
    use smallvec::smallvec;

    fn donor(interner: &StringInterner, perspective: u16) -> SubgraphBlock {
        SubgraphBlock {
            behaviour_graph: interner.intern(r"Actors\Character\Behaviors\Weapon.hkx"),
            paths: vec![interner.intern(r"Actors\Character\Animations\Weapon\Pistol")],
            subgraph_keywords: vec![],
            target_keywords: vec![FormKey {
                local: 0x1f948,
                plugin: interner.intern("Fallout4.esm"),
            }],
            flags_bytes: Some(smallvec![1, 0, perspective as u8, 0]),
        }
    }

    fn profile(interner: &StringInterner) -> LegacyWeaponProfile {
        LegacyWeaponProfile {
            donor: donor(interner, 0),
            custom_graph_path: "Actors/B21_FNV/Weapon/Weapon.hkx".into(),
            custom_animation_folders: vec!["Actors/B21_FNV/Weapon/Animations".into()],
            emitted_clip_paths: vec!["Actors/B21_FNV/Weapon/Animations/Fire.hkx".into()],
        }
    }

    fn donor_weapon_key(interner: &StringInterner) -> FormKey {
        FormKey { local: 0x004822, plugin: interner.intern("Fallout4.esm") }
    }

    fn donor_preview_transform(interner: &StringInterner) -> FormKey {
        FormKey { local: 0x248AB9, plugin: interner.intern("Fallout4.esm") }
    }

    fn power_armor_donor(interner: &StringInterner) -> SubgraphBlock {
        SubgraphBlock {
            behaviour_graph: interner.intern(r"Actors\PowerArmor\Behaviors\Weapon.hkx"),
            paths: vec![interner.intern(r"Actors\PowerArmor\Animations\Weapon\Pistol")],
            ..donor(interner, 0)
        }
    }

    /// The additive RACE of `parent` among `races`.
    fn race_on(session: &mut PluginSession, races: &[FormKey], parent: FormKey, interner: &StringInterner) -> Record {
        let schema = session.schema().unwrap();
        races
            .iter()
            .map(|key| session.record_decoded(key, &schema, interner).unwrap())
            .find(|race| race.fields.iter().any(|field| field.sig.0 == *b"SADD" && field.value == FieldValue::FormKey(parent)))
            .unwrap()
    }

    fn add_donor_weapon_and_power_armor(session: &mut PluginSession, interner: &StringInterner) {
        let schema = session.schema().unwrap();
        let mut unrelated = power_armor_donor(interner);
        unrelated.target_keywords[0].local = 0x23456;
        let mut race = Record::new(SigCode(*b"RACE"), power_armor_race(interner));
        for block in [&unrelated, &power_armor_donor(interner)] {
            race.fields.extend(crate::fixups::face::build_additive_race_record::block_to_entries(block));
        }
        session.add_record(race, &schema, interner).unwrap();
        let mut weapon = Record::new(SigCode(*b"WEAP"), donor_weapon_key(interner));
        set_weapon_keywords(&mut weapon, donor(interner, 0).target_keywords);
        weapon.fields.push(FieldEntry {
            sig: SubrecordSig(*b"PTRN"),
            value: FieldValue::FormKey(donor_preview_transform(interner)),
        });
        session.add_record(weapon, &schema, interner).unwrap();
    }

    fn stage(root: &Path, profile: &LegacyWeaponProfile) {
        for file in std::iter::once(&profile.custom_graph_path).chain(&profile.emitted_clip_paths) {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"staged").unwrap();
        }
    }

    #[test]
    fn staged_clip_must_belong_to_its_profile_folder() {
        let interner = StringInterner::new();
        let temp = tempfile::tempdir().unwrap();
        let mut profile = profile(&interner);
        profile.emitted_clip_paths[0] = "Actors/Other/Animations/Fire.hkx".into();
        stage(temp.path(), &profile);
        assert!(validate_staged_profiles(temp.path(), &[profile], &mut FxHashSet::default()).is_err());
        assert!(relative_mesh_path("../Fallout4.esm").is_err());
    }

    #[test]
    fn more_specific_donor_wins_without_losing_stance_variants() {
        let interner = StringInterner::new();
        let generic = donor(&interner, 0);
        let extra = FormKey {
            local: 0x23456,
            plugin: interner.intern("Fallout4.esm"),
        };
        let mut specific = generic.clone();
        specific.target_keywords.push(extra);
        specific.paths.insert(
            0,
            interner.intern(r"Actors\Character\Animations\Weapon\Specific"),
        );
        let mut injured = generic.clone();
        injured.subgraph_keywords.push(extra);
        let keywords = [generic.target_keywords[0], extra].into_iter().collect();
        let blocks =
            select_donor_profiles(vec![generic, specific.clone(), injured.clone()], &keywords);
        assert_eq!(blocks, vec![specific, injured]);
    }

    #[test]
    fn batched_upserts_write_what_one_by_one_upserts_wrote() {
        let run = |batched: bool| {
            let interner = StringInterner::new();
            let output = interner.intern("B21_FNV.esp");
            let target = plugin_handle_new_native("B21_FNV.esp", Some("fo4")).unwrap();
            plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
            let record = |sig: &[u8; 4], local: u32, eid: &str, kind: Option<u64>| {
                let mut record = Record::new(SigCode(*sig), FormKey { local, plugin: output });
                set_editor_id(&mut record, interner.intern(eid));
                record.fields.extend(kind.map(|kind| FieldEntry { sig: SubrecordSig(*b"TNAM"), value: FieldValue::Uint(kind) }));
                record
            };
            let mut report = FixupReport::empty();
            {
                let mut session = open_session(target, None).unwrap();
                let schema = session.schema().unwrap();
                session.add_record(record(b"KYWD", 0x800, "Existing", Some(1)), &schema, &interner).unwrap();
                let records = vec![
                    record(b"KYWD", 0x801, "New", Some(1)),
                    record(b"KYWD", 0x800, "Existing", Some(6)),
                    record(b"GLOB", 0x802, "OtherGroup", None),
                    record(b"KYWD", 0x801, "New", Some(6)),
                    record(b"KYWD", 0x803, "Last", Some(2)),
                ];
                let upsert = if batched { upsert_all } else { upsert_one_by_one };
                upsert(&mut session, &schema, &interner, records, &mut report).unwrap();
            }
            let bytes = plugin_handle_to_bytes_native(target).unwrap();
            plugin_handle_close_native(target);
            (bytes, report.records_added, report.records_changed)
        };
        let (bytes, added, changed) = run(true);
        assert_eq!((added, changed), (3, 2));
        assert!(run(false) == (bytes, added, changed), "batched upserts changed the plugin");
    }

    #[test]
    fn gun_fire_sounds_become_sound_keyword_mappings_like_vanilla() {
        let mut interner = StringInterner::new();
        let output = interner.intern("B21_FNV.esp");
        let target = plugin_handle_new_native("B21_FNV.esp", Some("fo4")).unwrap();
        plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
        let snd = |local| FormKey { local, plugin: output };
        let weapon = |local: u32, animation_type: u8, fire: u32, player: u32| {
            let mut bytes = vec![0_u8; 132];
            bytes[54] = animation_type;
            bytes[73..77].copy_from_slice(&(0x0100_0000 | fire).to_le_bytes());
            bytes[77..81].copy_from_slice(&(0x0100_0000 | player).to_le_bytes());
            let mut record = Record::new(SigCode(*b"WEAP"), FormKey { local, plugin: output });
            record.fields.push(FieldEntry { sig: SubrecordSig(*b"DNAM"), value: FieldValue::Bytes(bytes.into()) });
            record
        };
        let mut mapper = FormKeyMapper::new(
            [],
            MapperOptions {
                output_plugin_name: "B21_FNV.esp".into(),
                target_master_names: vec!["Fallout4.esm".into()],
                ..MapperOptions::default()
            },
            &mut interner,
        );
        let mut session = open_session(target, None).unwrap();
        let schema = session.schema().unwrap();
        for record in [
            weapon(0x800, 9, 0x900, 0x901),
            weapon(0x801, 9, 0x900, 0x901),
            weapon(0x802, 1, 0x900, 0x901),
        ] {
            mapper.add_mapping(record.form_key, record.form_key);
            session.add_record(record, &schema, mapper.interner).unwrap();
        }
        mapper.add_mapping(FormKey { local: 0x1900, plugin: mapper.interner.intern("FalloutNV.esm") }, snd(0x900));
        let weapons = [0x800, 0x801, 0x802].map(|local| FormKey { local, plugin: output });
        let report = register_gun_fire_sounds(&mut session, &mut mapper, "B21_FNV", weapons).unwrap();
        assert_eq!((report.records_added, report.records_changed), (3, 2));

        let keywords = session.form_keys_of_sig(SigCode(*b"KYWD"), mapper.interner).unwrap();
        assert_eq!(keywords.len(), 1);
        let keyword = session.record_decoded(&keywords[0], &schema, mapper.interner).unwrap();
        assert_eq!(mapper.interner.resolve(keyword.eid.unwrap()), Some("s_40_B21_FNV_Fire_falloutnv_esm_001900_b21_fnv_esp_000901"), "priority parsed from the first digits");
        let run_ids = mapper.state().converter_ids.run_text();
        for key in ["KYWD.gun_fire|falloutnv.esm:001900|b21_fnv.esp:000901", "KSSM.gun_fire|falloutnv.esm:001900|b21_fnv.esp:000901|Player"] {
            assert!(run_ids.contains(&format!("\t{key}\n")), "{key} in {run_ids}");
        }
        assert_eq!(keyword.fields.iter().find(|field| field.sig.0 == *b"TNAM").map(|field| &field.value), Some(&FieldValue::Uint(6)));

        let kssms = session.form_keys_of_sig(SigCode(*b"KSSM"), mapper.interner).unwrap();
        assert_eq!(kssms.len(), 2);
        let mut primaries_with_keywords = Vec::new();
        for key in &kssms {
            let kssm = session.record_decoded(key, &schema, mapper.interner).unwrap();
            let field = |sig: &[u8; 4]| kssm.fields.iter().filter(|field| field.sig.0 == *sig).map(|field| field.value.clone()).collect::<Vec<_>>();
            primaries_with_keywords.push((field(b"DNAM"), field(b"KNAM")));
        }
        let player = FormKey { local: 0x051747, plugin: mapper.interner.intern("Fallout4.esm") };
        assert!(primaries_with_keywords.contains(&(vec![FieldValue::FormKey(snd(0x900))], vec![FieldValue::FormKey(keywords[0])])));
        assert!(primaries_with_keywords.contains(&(vec![FieldValue::FormKey(snd(0x901))], vec![FieldValue::FormKey(player), FieldValue::FormKey(keywords[0])])));

        let attack_slot = |record: &Record| match &record.fields.iter().find(|field| field.sig.0 == *b"DNAM").unwrap().value {
            FieldValue::Bytes(bytes) => u32::from_le_bytes(bytes[73..77].try_into().unwrap()),
            _ => panic!("DNAM stays raw"),
        };
        let gun = session.record_decoded(&weapons[0], &schema, mapper.interner).unwrap();
        assert_eq!(weapon_keywords(&gun).unwrap(), vec![keywords[0]]);
        assert_eq!(attack_slot(&gun), 0, "the gun's attack slot is cleared");
        let melee = session.record_decoded(&weapons[2], &schema, mapper.interner).unwrap();
        assert!(weapon_keywords(&melee).unwrap().is_empty());
        assert_eq!(attack_slot(&melee), 0x0100_0900, "melee swings keep DNAM");
        drop(session);
        plugin_handle_close_native(target);
    }

    #[test]
    fn shared_race_carries_one_block_set_and_keyword_per_animation_set() {
        let mut interner = StringInterner::new();
        let temp = tempfile::tempdir().unwrap();
        let output = interner.intern("B21_FNV.esp");
        let target = plugin_handle_new_native("B21_FNV.esp", Some("fo4")).unwrap();
        let master = plugin_handle_new_native("Fallout4.esm", Some("fo4")).unwrap();
        plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
        {
            let mut session = open_session(master, None).unwrap();
            let schema = session.schema().unwrap();
            let mut race = Record::new(SigCode(*b"RACE"), human_subgraph_parent(&interner));
            race.fields.extend(
                crate::fixups::face::build_additive_race_record::block_to_entries(&donor(&interner, 0)),
            );
            session.add_record(race, &schema, &interner).unwrap();
            add_donor_weapon_and_power_armor(&mut session, &interner);
        }
        let registrations = (0..3u32)
            .map(|index| {
                let set = index % 2;
                let mut profile = profile(&interner);
                profile.custom_graph_path = format!("Actors/B21_FNV/W{set}/Weapon.hkx");
                profile.custom_animation_folders = vec![format!("Actors/B21_FNV/W{set}/Animations")];
                profile.emitted_clip_paths = vec![format!("Actors/B21_FNV/W{set}/Animations/Fire.hkx")];
                stage(temp.path(), &profile);
                LegacyWeaponProfileRegistration {
                    source_weapon: FormKey { local: 0x1234 + index, plugin: interner.intern("FalloutNV.esm") },
                    target_weapon: FormKey { local: 0x800 + index, plugin: output },
                    donor_weapon: donor_weapon_key(&interner),
                    editor_id: format!("B21_W{index}"),
                    profiles: vec![profile],
                    animation_set: Some(format!("B21_Set{set}")),
                }
            })
            .collect::<Vec<_>>();
        {
            let mut mapper = FormKeyMapper::new(
                [],
                MapperOptions {
                    output_plugin_name: "B21_FNV.esp".into(),
                    target_master_names: vec!["Fallout4.esm".into()],
                    ..MapperOptions::default()
                },
                &mut interner,
            );
            let mut session = open_session(target, None).unwrap();
            let schema = session.schema().unwrap();
            for registration in &registrations {
                mapper.add_mapping(registration.target_weapon, registration.target_weapon);
                let mut weapon = Record::new(SigCode(*b"WEAP"), registration.target_weapon);
                let anims_fp_10mm = FormKey { local: 0x04C7EA, plugin: mapper.interner.intern("Fallout4.esm") };
                set_weapon_keywords(&mut weapon, vec![anims_fp_10mm]);
                session.add_record(weapon, &schema, mapper.interner).unwrap();
            }
            let config = FixupConfig { target_master_handle_ids: vec![master], ..FixupConfig::default() };
            let report = register_legacy_weapon_profiles_shared_race(
                &mut session,
                &mut mapper,
                &config,
                temp.path(),
                &registrations,
                "B21_WeaponHumanRaceAdditive",
            )
            .unwrap();
            assert_eq!(report.records_added, 4);
            let races = session.form_keys_of_sig(SigCode(*b"RACE"), mapper.interner).unwrap();
            assert_eq!(races.len(), 2);
            assert_eq!(session.form_keys_of_sig(SigCode(*b"KYWD"), mapper.interner).unwrap().len(), 2);
            let race = race_on(&mut session, &races, human_subgraph_parent(mapper.interner), mapper.interner);
            let blocks = parse_canonical_subgraphs(&race);
            assert_eq!(blocks.len(), 2);
            let race = race_on(&mut session, &races, power_armor_race(mapper.interner), mapper.interner);
            assert_eq!(race.eid.and_then(|eid| mapper.interner.resolve(eid)), Some("B21_WeaponPowerArmorRaceAdditive"));
            let power_armor_blocks: Vec<_> = blocks
                .iter()
                .map(|block| SubgraphBlock { target_keywords: block.target_keywords.clone(), ..power_armor_donor(mapper.interner) })
                .collect();
            assert_eq!(parse_canonical_subgraphs(&race), power_armor_blocks);
            for (block, registration) in blocks.iter().zip(&registrations) {
                let weapon = session.record_decoded(&registration.target_weapon, &schema, mapper.interner).unwrap();
                assert_eq!(block.target_keywords, weapon_keywords(&weapon).unwrap());
                let ptrn = weapon.fields.iter().find(|field| field.sig.0 == *b"PTRN").map(|field| &field.value);
                assert_eq!(ptrn, Some(&FieldValue::FormKey(donor_preview_transform(mapper.interner))));
            }
            assert_ne!(blocks[0].target_keywords, blocks[1].target_keywords);
            let shared = session.record_decoded(&registrations[2].target_weapon, &schema, mapper.interner).unwrap();
            assert_eq!(blocks[0].target_keywords, weapon_keywords(&shared).unwrap());
            let run_ids = mapper.state().converter_ids.run_text();
            for key in [
                "KYWD.weapon_anim_set|B21_Set0",
                "KYWD.weapon_anim_set|B21_Set1",
                "RACE.weapon_profile_shared|B21_WeaponHumanRaceAdditive",
                "RACE.weapon_profile_shared|B21_WeaponPowerArmorRaceAdditive",
            ] {
                assert!(run_ids.contains(&format!("\t{key}\n")), "{key} in {run_ids}");
            }
        }
        plugin_handle_close_native(target);
        plugin_handle_close_native(master);
    }

    #[test]
    fn registration_keeps_perspective_variants_and_sapt_fallbacks() {
        let mut interner = StringInterner::new();
        let temp = tempfile::tempdir().unwrap();
        let output = interner.intern("B21_FNV.esp");
        let weapon_fk = FormKey {
            local: 0x800,
            plugin: output,
        };
        let target = plugin_handle_new_native("B21_FNV.esp", Some("fo4")).unwrap();
        let master = plugin_handle_new_native("Fallout4.esm", Some("fo4")).unwrap();
        plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
        {
            let mut session = open_session(master, None).unwrap();
            let schema = session.schema().unwrap();
            let mut race = Record::new(SigCode(*b"RACE"), human_subgraph_parent(&interner));
            race.fields.extend(
                crate::fixups::face::build_additive_race_record::block_to_entries(&donor(
                    &interner, 0,
                )),
            );
            session.add_record(race, &schema, &interner).unwrap();
            add_donor_weapon_and_power_armor(&mut session, &interner);
        }
        let mut first = profile(&interner);
        first.donor = donor(&interner, 1);
        let first_gate = FormKey {
            local: 0x4c7ea,
            plugin: interner.intern("Fallout4.esm"),
        };
        first.donor.target_keywords = vec![first_gate];
        first.custom_graph_path = "Actors/B21_FNV/Weapon/FirstPerson.hkx".into();
        let mut third = profile(&interner);
        third.donor.subgraph_keywords.push(FormKey {
            local: 0x12345,
            plugin: interner.intern("Fallout4.esm"),
        });
        stage(temp.path(), &first);
        stage(temp.path(), &third);
        let registration = LegacyWeaponProfileRegistration {
            source_weapon: FormKey {
                local: 0x1234,
                plugin: interner.intern("FalloutNV.esm"),
            },
            target_weapon: weapon_fk,
            donor_weapon: donor_weapon_key(&interner),
            editor_id: "B21_9mm".into(),
            profiles: vec![first, third],
            animation_set: None,
        };
        {
            let mut mapper = FormKeyMapper::new(
                [],
                MapperOptions {
                    output_plugin_name: "B21_FNV.esp".into(),
                    target_master_names: vec!["Fallout4.esm".into()],
                    ..MapperOptions::default()
                },
                &mut interner,
            );
            mapper.add_mapping(weapon_fk, weapon_fk);
            let mut session = open_session(target, None).unwrap();
            let schema = session.schema().unwrap();
            let unrelated = FormKey {
                local: 0x45678,
                plugin: mapper.interner.intern("Fallout4.esm"),
            };
            let mut weapon = Record::new(SigCode(*b"WEAP"), weapon_fk);
            set_weapon_keywords(
                &mut weapon,
                vec![registration.profiles[0].donor.target_keywords[0], unrelated],
            );
            session
                .add_record(weapon, &schema, mapper.interner)
                .unwrap();
            let config = FixupConfig {
                target_master_handle_ids: vec![master],
                ..FixupConfig::default()
            };
            let missing_clip = temp
                .path()
                .join(&registration.profiles[0].emitted_clip_paths[0]);
            std::fs::remove_file(&missing_clip).unwrap();
            let rejected = register_legacy_weapon_profiles(
                &mut session,
                &mut mapper,
                &config,
                temp.path(),
                std::slice::from_ref(&registration),
            )
            .unwrap();
            assert_eq!(rejected.records_added, 0);
            assert_eq!(rejected.records_changed, 0);
            assert_eq!(rejected.warnings.len(), 1);
            assert!(
                session
                    .form_keys_of_sig(SigCode(*b"RACE"), mapper.interner)
                    .unwrap()
                    .is_empty()
            );
            assert!(
                session
                    .form_keys_of_sig(SigCode(*b"KYWD"), mapper.interner)
                    .unwrap()
                    .is_empty()
            );
            std::fs::write(missing_clip, b"staged").unwrap();
            let report = register_legacy_weapon_profiles(
                &mut session,
                &mut mapper,
                &config,
                temp.path(),
                std::slice::from_ref(&registration),
            )
            .unwrap();
            assert_eq!(report.records_added, 3);
            assert_eq!(report.records_changed, 1);
            let races = session.form_keys_of_sig(SigCode(*b"RACE"), mapper.interner).unwrap();
            let race_fk = race_on(&mut session, &races, human_subgraph_parent(mapper.interner), mapper.interner).form_key;
            assert_eq!(race_fk.plugin, output);
            let run_ids = mapper.state().converter_ids.run_text();
            assert_eq!(run_ids.lines().filter(|line| line.ends_with("|falloutnv.esm:001234")).count(), 3, "keyed by the source WEAP: {run_ids}");
            assert!(run_ids.contains("\tKYWD.weapon_anim|falloutnv.esm:001234\n") && run_ids.contains(&format!("{:06X}\tB21_FNV.esp\tRACE.weapon_profile|falloutnv.esm:001234\n", race_fk.local)));
            let race = session
                .record_decoded(&race_fk, &schema, mapper.interner)
                .unwrap();
            let blocks = parse_canonical_subgraphs(&race);
            assert_eq!(blocks.len(), 2);
            assert_eq!(weapon_perspective(&blocks[0]), Some(1));
            assert_eq!(weapon_perspective(&blocks[1]), Some(0));
            assert_eq!(blocks[1].subgraph_keywords.len(), 1);
            assert_eq!(
                mapper.interner.resolve(blocks[0].paths[0]),
                Some("Actors/B21_FNV/Weapon/Animations")
            );
            assert_eq!(
                mapper.interner.resolve(blocks[0].paths[1]),
                Some(r"Actors\Character\Animations\Weapon\Pistol")
            );
            let unique_keyword = blocks[0].target_keywords[0];
            assert_ne!(unique_keyword, first_gate);
            assert_eq!(blocks[0].target_keywords, vec![unique_keyword]);
            assert_eq!(blocks[1].target_keywords, vec![unique_keyword]);
            let power_armor = race_on(&mut session, &races, power_armor_race(mapper.interner), mapper.interner);
            assert_eq!(
                parse_canonical_subgraphs(&power_armor),
                [SubgraphBlock { target_keywords: vec![unique_keyword], ..power_armor_donor(mapper.interner) }]
            );
            assert!(race.fields.iter().any(|field| field.sig.0 == *b"SADD"
                && field.value == FieldValue::FormKey(human_subgraph_parent(mapper.interner))));
            let weapon = session
                .record_decoded(&weapon_fk, &schema, mapper.interner)
                .unwrap();
            assert_eq!(
                weapon_keywords(&weapon).unwrap(),
                vec![unrelated, unique_keyword]
            );
        }
        plugin_handle_close_native(target);
        plugin_handle_close_native(master);
    }

    #[test]
    fn furniture_profile_swaps_the_chair_keyword_for_its_own_blocks() {
        let mut interner = StringInterner::new();
        let fo4 = |local| FormKey { local, plugin: interner.intern("Fallout4.esm") };
        let chair = fo4(0x030BB2);
        let block = |graph: &str, path: &str, actor: Vec<FormKey>, perspective: u8| SubgraphBlock {
            behaviour_graph: interner.intern(graph),
            paths: vec![interner.intern(path)],
            subgraph_keywords: actor,
            target_keywords: vec![chair],
            flags_bytes: Some(smallvec![2, 0, perspective, 0]),
        };
        let neutral = r"Actors\Character\Animations\Furniture\Chair\Neutral";
        let first_person = r"Actors\Character\_1stPerson\Animations\Furniture\Chair";
        let donors = [
            block(r"Actors\Character\Behaviors\FurnitureBehavior.hkx", r"Actors\Character\Animations\Furniture\Chair\Female", vec![fo4(0x084486)], 0),
            block(r"Actors\Character\Behaviors\FurnitureBehavior.hkx", neutral, vec![], 0),
            block(r"Actors\Character\_1stPerson\Behaviors\1stPFurnitureIdleBehavior.hkx", first_person, vec![], 1),
            donor(&interner, 0),
        ];
        let output = interner.intern("B21_SF.esm");
        let furniture = FormKey { local: 0x800, plugin: output };
        let vehicle_keyword = FormKey { local: 0x900, plugin: output };
        let target = plugin_handle_new_native("B21_SF.esm", Some("fo4")).unwrap();
        let master = plugin_handle_new_native("Fallout4.esm", Some("fo4")).unwrap();
        plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
        {
            let mut session = open_session(master, None).unwrap();
            let schema = session.schema().unwrap();
            let mut race = Record::new(SigCode(*b"RACE"), human_subgraph_parent(&interner));
            for donor in &donors {
                race.fields.extend(crate::fixups::face::build_additive_race_record::block_to_entries(donor));
            }
            session.add_record(race, &schema, &interner).unwrap();
        }
        {
            let mut mapper = FormKeyMapper::new(
                [],
                MapperOptions { output_plugin_name: "B21_SF.esm".into(), target_master_names: vec!["Fallout4.esm".into()], ..MapperOptions::default() },
                &mut interner,
            );
            mapper.add_mapping(furniture, furniture);
            mapper.add_mapping(vehicle_keyword, vehicle_keyword);
            let mut session = open_session(target, None).unwrap();
            let schema = session.schema().unwrap();
            let mut record = Record::new(SigCode(*b"FURN"), furniture);
            set_weapon_keywords(&mut record, vec![chair, vehicle_keyword]);
            session.add_record(record, &schema, mapper.interner).unwrap();
            let config = FixupConfig { target_master_handle_ids: vec![master], ..FixupConfig::default() };
            let graph = r"Actors\Character\Behaviors\FurnitureNoMirrorBehavior.hkx";
            let folder = r"Actors\Character\Animations\B21_SF\Rover";
            let report =
                register_furniture_profile(&mut session, &mut mapper, &config, &[furniture], chair, "B21_SF_AnimFurnRoverDriver", "B21_SF_RoverRace", graph, folder)
                    .unwrap();
            assert_eq!((report.records_added, report.records_changed), (2, 1));
            let keywords = session.form_keys_of_sig(SigCode(*b"KYWD"), mapper.interner).unwrap();
            assert_eq!(keywords.len(), 1);
            let keyword = session.record_decoded(&keywords[0], &schema, mapper.interner).unwrap();
            assert_eq!(keyword.eid.and_then(|eid| mapper.interner.resolve(eid)), Some("B21_SF_AnimFurnRoverDriver"));
            let run_ids = mapper.state().converter_ids.run_text();
            assert!(run_ids.contains(&format!("{:06X}\tB21_SF.esm\tKYWD.furniture_profile|B21_SF_AnimFurnRoverDriver\n", keywords[0].local)), "{run_ids}");
            let record = session.record_decoded(&furniture, &schema, mapper.interner).unwrap();
            assert_eq!(weapon_keywords(&record).unwrap(), vec![keywords[0], vehicle_keyword]);
            let races = session.form_keys_of_sig(SigCode(*b"RACE"), mapper.interner).unwrap();
            let race = session.record_decoded(&races[0], &schema, mapper.interner).unwrap();
            assert!(race.fields.iter().any(|field| field.sig.0 == *b"SADD" && field.value == FieldValue::FormKey(human_subgraph_parent(mapper.interner))));
            let blocks = parse_canonical_subgraphs(&race);
            let resolve = |sym| mapper.interner.resolve(sym).unwrap();
            let shown: Vec<(Option<u16>, &str, Vec<&str>)> =
                blocks.iter().map(|block| (furniture_perspective(block), resolve(block.behaviour_graph), block.paths.iter().map(|p| resolve(*p)).collect())).collect();
            assert_eq!(
                shown,
                [
                    (Some(0), graph, vec![folder, neutral]),
                    (Some(1), r"Actors\Character\_1stPerson\Behaviors\1stPFurnitureIdleBehavior.hkx", vec![first_person]),
                ]
            );
            assert!(blocks.iter().all(|block| block.target_keywords == [keywords[0]] && block.subgraph_keywords.is_empty()));
        }
        plugin_handle_close_native(target);
        plugin_handle_close_native(master);
    }
}
