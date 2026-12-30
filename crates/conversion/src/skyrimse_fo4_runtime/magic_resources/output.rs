use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use serde::Serialize;

use conv_legacy_model::ids::FormKey;
use crate::phase::{LogLevel, PhaseEvent};
use crate::run::{ConversionRun, SkyrimCreatureAncillaryRecordKind};
use crate::skyrimse_fo4_runtime::{npc_templates, race_origins};
use crate::skyrimse_fo4_runtime::raw::{self, RawRecord, Reader, f32_at, u32_at};
use conv_legacy_model::sym::StringInterner;
use crate::game::Game;

#[derive(Serialize)]
pub(crate) struct MagicRuntimeOutput {
    version: u32,
    resource: ResourceKeys,
    spells: BTreeSet<String>,
    disease_spells: BTreeSet<String>,
    invisibility_effects: BTreeSet<String>,
    bow_stagger_effects: BTreeSet<String>,
    actors: Vec<ActorFormula>,
    regen: RegenSettings,
    cost_settings: CostSettings,
    /// Skyrim effects lowered to FO4 Script effects: NorthernFables runs their Skyrim archetype.
    effects: Vec<RuntimeEffect>,
    /// The scripts the output's NPC_ name.
    #[serde(skip)]
    pub(crate) npc_scripts: BTreeSet<String>,
    #[serde(skip)]
    pub(crate) records_changed: u32,
    /// Source leveled list -> how many NPCs lose it as their death item, and the first of them.
    #[serde(skip)]
    pub(crate) lost_death_items: BTreeMap<String, (u32, String)>,
    /// Creatures left without their outfit: it holds a body piece their race cannot wear.
    #[serde(skip)]
    pub(crate) unworn_outfits: Vec<String>,
    /// Outfit pieces with no add-on for a creature given them.
    #[serde(skip)]
    pub(crate) unworn_pieces: BTreeSet<String>,
    #[serde(skip)]
    plugin: String,
}

/// One `effects[]` row. Actor values are Skyrim `ActorValue` indices (-1 = none); magnitude, area and duration stay on EFIT.
#[derive(Serialize)]
struct RuntimeEffect {
    mgef: String,
    source_mgef: String,
    archetype: &'static str,
    actor_value: i32,
    second_actor_value: i32,
    second_av_weight: f32,
    skill: i32,
    resist_av: i32,
    flags: u32,
    assoc_item: Option<String>,
    taper: Taper,
}

#[derive(Serialize)]
struct Taper {
    weight: f32,
    curve: f32,
    duration: f32,
}

#[derive(Serialize)]
struct ResourceKeys {
    magicka: String,
    rate: String,
    multiplier: String,
    regen_delay: String,
    actor_level: String,
    stamina_delay: String,
    disease_resist: String,
}

#[derive(Serialize)]
struct RegenSettings {
    combat_multiplier: f32,
    damage_delay: f32,
    stamina_combat_multiplier: f32,
    stamina_damage_delay: f32,
}

#[derive(Serialize)]
struct CostSettings {
    area_mult: f32,
    duration_mult: f32,
    cost_scale: f32,
    target_mult: f32,
    npc: SkillCostSettings,
    player: SkillCostSettings,
}

#[derive(Serialize)]
struct SkillCostSettings {
    base: f32,
    mult: f32,
    scale: f32,
}

#[derive(Serialize)]
struct ActorFormula {
    npc: String,
    race: String,
    formula: super::actor_stats::SourceAttributeFormula,
    skill_formula: super::actor_stats::SourceSkillFormula,
    baseline_magicka: f32,
    rates: [f32; 3],
}

impl MagicRuntimeOutput {
    pub(crate) fn write(&self, mod_path: &Path) -> Result<(), ConversionError> {
        let directory = mod_path.join(crate::game::NORTHERN_FABLES_RUNTIME_DIR).join("Magic");
        std::fs::create_dir_all(&directory).map_err(ConversionError::external)?;
        let path = directory.join(format!("{}.json", self.plugin));
        let bytes = serde_json::to_vec_pretty(self).map_err(ConversionError::external)?;
        std::fs::write(path, bytes).map_err(ConversionError::external)
    }
}

pub(crate) fn prepare_magic_runtime_output(
    run: &mut ConversionRun,
) -> Result<Option<MagicRuntimeOutput>, ConversionError> {
    if run.source != Game::SkyrimSe || run.target != Game::Fo4 {
        return Ok(None);
    }
    let mappings = &run
        .mapper_state
        .as_ref()
        .ok_or(ConversionError::InvalidData("Skyrim resource mapper is unavailable".into()))?
        .source_to_target;
    let Some(resources) = super::resource_targets(mappings, &run.interner) else {
        return Ok(None);
    };
    let run = &*run;
    let (output, changed_records) = raw::read(run, |reader| prepare(run, reader, resources))?;
    raw::write_target(run, changed_records)?;
    Ok(Some(output))
}

fn prepare(
    run: &ConversionRun,
    reader: &Reader<'_>,
    resources: [FormKey; 7],
) -> Result<(MagicRuntimeOutput, Vec<RawRecord>), ConversionError> {
    for key in resources {
        if reader.target(key).is_none_or(|record| record.sig != *b"AVIF") {
            return Err(ConversionError::Missing(format!(
                "missing Skyrim resource {}",
                key.format(&run.interner)
            )));
        }
    }
    let mut sources = HashMap::new();
    for sig in [
        *b"RACE", *b"NPC_", *b"LVLN", *b"LVSP", *b"CLAS", *b"SPEL", *b"MGEF", *b"GMST",
    ] {
        for key in reader.source_keys(sig) {
            sources.insert(key, reader.source(key)?);
        }
    }
    let mappings = &run.mapper_state.as_ref().unwrap().source_to_target;
    let output_plugin = run.interner.intern(&run.config.output_plugin_name);
    let mut targets_to_source = HashMap::new();
    for (source, target) in mappings {
        if target.plugin == output_plugin && sources.contains_key(source) {
            targets_to_source.insert(*target, (*source, None));
        }
    }
    for reservation in run.skyrim_creature_ancillary_reservations() {
        let source = match reservation.kind {
            SkyrimCreatureAncillaryRecordKind::SyntheticNpc => Some(reservation.source_race),
            SkyrimCreatureAncillaryRecordKind::NpcVariant => {
                let plugin = reservation
                    .event
                    .strip_prefix("record_variant:")
                    .ok_or(ConversionError::InvalidData("NPC variant reservation has no source plugin".into()))?;
                sources
                    .keys()
                    .find(|key| {
                        key.local == reservation.ordinal
                            && run
                                .interner
                                .resolve(key.plugin)
                                .is_some_and(|name| name.eq_ignore_ascii_case(plugin))
                    })
                    .copied()
            }
            _ => continue,
        }
        .ok_or(ConversionError::InvalidData("NPC variant source record is unavailable".into()))?;
        targets_to_source.insert(reservation.target, (source, Some(reservation.source_race)));
    }
    let mut output = MagicRuntimeOutput {
        version: 1,
        resource: ResourceKeys {
            magicka: catalog_key(resources[0], &run.interner),
            rate: catalog_key(resources[1], &run.interner),
            multiplier: catalog_key(resources[2], &run.interner),
            regen_delay: catalog_key(resources[3], &run.interner),
            actor_level: catalog_key(resources[4], &run.interner),
            stamina_delay: catalog_key(resources[5], &run.interner),
            disease_resist: catalog_key(resources[6], &run.interner),
        },
        spells: BTreeSet::new(),
        disease_spells: BTreeSet::new(),
        invisibility_effects: BTreeSet::new(),
        bow_stagger_effects: BTreeSet::new(),
        actors: Vec::new(),
        regen: RegenSettings {
            combat_multiplier: source_setting(&sources, "fCombatMagickaRegenRateMult", 0.33)?,
            damage_delay: source_setting(&sources, "fDamagedMagickaRegenDelay", 0.5)?,
            stamina_combat_multiplier: source_setting(
                &sources,
                "fCombatStaminaRegenRateMult",
                0.35,
            )?,
            stamina_damage_delay: source_setting(&sources, "fDamagedStaminaRegenDelay", 0.5)?,
        },
        cost_settings: cost_settings(&sources)?,
        effects: Vec::new(),
        npc_scripts: BTreeSet::new(),
        records_changed: 0,
        lost_death_items: BTreeMap::new(),
        unworn_outfits: Vec::new(),
        unworn_pieces: BTreeSet::new(),
        plugin: run.config.output_plugin_name.clone(),
    };
    let mut changed_records = Vec::new();
    let mut catalog_actors = BTreeSet::new();
    let schema = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4").expect("the fo4 schema is built in");
    let emitted = |key: FormKey, list: &[u8; 4]| {
        let target = *mappings.get(&key)?;
        let found = reader.target_sig(target)?;
        let accepted = schema.allowed_targets("NPC_", std::str::from_utf8(list).ok()?)?;
        if list == b"PKID" && reader.target(target).is_some_and(|pack| fo4_rejects_npc_package(&pack)) {
            return None;
        }
        accepted.targets.iter().any(|sig| sig.as_bytes() == &found[..]).then_some(target)
    };
    let fallout4 = |local| FormKey {
        local,
        plugin: run.interner.intern("Fallout4.esm"),
    };
    for sig in [*b"RACE", *b"NPC_"] {
        for key in reader.target_keys(sig) {
            let Some((source, forced_race)) = targets_to_source.get(&key) else {
                continue;
            };
            let original = &sources[source];
            let mut target = reader.target(key).ok_or(ConversionError::InvalidData("mapped target disappeared".into()))?;
            let mut authored_stats = None;
            if target.sig == *b"RACE" {
                let stats =
                    super::actor_stats::project_actor_stats(original, *forced_race, &sources)?;
                restore_race_spells(&mut target, original, mappings, &sources)?;
                authored_stats = Some(stats);
            } else {
                let stats_owners = if original.sig == *b"RACE" {
                    vec![original]
                } else {
                    restore_npc_template(&mut target, original, mappings)?;
                    restore_npc_height(&mut target, original);
                    if let Some(list) = restore_death_item(&mut target, original, &emitted)? {
                        output.lost_death_items.entry(list.format(&run.interner)).or_insert_with(|| (0, original.key.format(&run.interner))).0 += 1;
                    }
                    for lost in restore_npc_scripts(&mut target, original, mappings, |key| reader.source(key).ok(), &run.interner) {
                        let _ = run.event_tx.try_send(PhaseEvent::Log {
                            phase: "prepare_skyrim_magic_runtime",
                            level: LogLevel::Warn,
                            message: format!("NPC_ {} ({}): {lost}", key.format(&run.interner), original.eid().unwrap_or_default()),
                        });
                    }
                    if let Some(vmad) = target.first(b"VMAD") {
                        output.npc_scripts.extend(crate::script_references::vmad_script_names(vmad, "NPC_"));
                    }
                    // A creature copy keeps the lists its plan wrote.
                    if forced_race.is_none() {
                        restore_npc_lists(&mut target, original, &emitted)?;
                        race_origins::place_race(&mut target, original, &sources, run.mapper_state.as_ref().unwrap(), &run.interner, |target, owner| {
                            NPC_FACTIONS.iter().try_for_each(|list| restore_npc_list(target, owner, list, &emitted))
                        })?;
                    }
                    // The creature batch writes no outfit; the rules keep a person's.
                    let race = target.form_of(b"RNAM").filter(|race| race.plugin == output_plugin);
                    if let Some(race) = race.filter(|_| target.first(b"DOFT").is_none()) {
                        restore_npc_list(&mut target, original, &NPC_OUTFIT, &emitted)?;
                        let unworn = target.form_of(b"DOFT").map(|outfit| unworn_armor(outfit, race, |key| reader.target(key))).unwrap_or_default();
                        output.unworn_pieces.extend(unworn.iter().filter_map(RawRecord::eid));
                        // Its body piece would take the skin's slot and draw nothing.
                        if unworn.iter().any(covers_body) {
                            target.subs.retain(|(sig, _)| sig != b"DOFT");
                            output.unworn_outfits.push(target.eid().unwrap_or_else(|| key.format(&run.interner)));
                        }
                    }
                    npc_templates::raw_owners(original, 0x2, &sources, &run.interner)?
                };
                let traits_inherited = original.sig == *b"NPC_"
                    && npc_templates::raw_template_flags(original)? & 1 != 0;
                let races = if original.sig == *b"RACE" {
                    vec![original.key]
                } else if !traits_inherited {
                    vec![forced_race
                        .or_else(|| original.form_of(b"RNAM").filter(|key| key.local != 0))
                        .ok_or("source NPC has no race")?]
                } else {
                    npc_templates::raw_owners(original, 1, &sources, &run.interner)?
                        .iter()
                        .map(|owner| {
                            owner
                                .form_of(b"RNAM")
                                .filter(|key| key.local != 0)
                                .ok_or(ConversionError::InvalidData("trait template has no race".into()))
                        })
                        .collect::<Result<Vec<_>, _>>()?
                };
                for owner in &stats_owners {
                    let owner_target = if owner.key == original.key {
                        key
                    } else {
                        *mappings
                            .get(&owner.key)
                            .ok_or(ConversionError::InvalidData("stat template has no target mapping".into()))?
                    };
                    if reader.target(owner_target).is_none() {
                        return Err(ConversionError::InvalidData(format!(
                            "stat template {} was not emitted",
                            owner_target.format(&run.interner)
                        )));
                    }
                    for race in &races {
                        let race_target = if original.sig == *b"RACE" {
                            *mappings
                                .get(race)
                                .ok_or(ConversionError::InvalidData("synthetic NPC race has no target mapping".into()))?
                        } else if stats_owners.len() == 1 && races.len() == 1 && !traits_inherited {
                            target
                                .form_of(b"RNAM")
                                .filter(|key| key.local != 0)
                                .or_else(|| mappings.get(race).copied())
                                .ok_or(ConversionError::InvalidData("target NPC race is unavailable".into()))?
                        } else {
                            *mappings
                                .get(race)
                                .ok_or(ConversionError::InvalidData("trait template race has no target mapping".into()))?
                        };
                        let stats =
                            super::actor_stats::project_actor_stats(owner, Some(*race), &sources)?;
                        let actor_key = (
                            catalog_key(owner_target, &run.interner),
                            catalog_key(race_target, &run.interner),
                        );
                        if catalog_actors.insert(actor_key.clone()) {
                            output.actors.push(ActorFormula {
                                npc: actor_key.0,
                                race: actor_key.1,
                                formula: stats.formula.clone(),
                                skill_formula: stats.skill_formula.clone(),
                                baseline_magicka: stats.magicka,
                                rates: [stats.health_rate, stats.magicka_rate, stats.stamina_rate],
                            });
                        }
                        if owner.key == original.key && races.len() == 1 {
                            authored_stats = Some(stats);
                        }
                    }
                }
            }
            if let Some(stats) = authored_stats {
                let mut properties = vec![
                    (fallout4(0x2D4), stats.health),
                    (fallout4(0x2D5), stats.stamina),
                    (resources[0], stats.magicka),
                ];
                if target.sig == *b"RACE" {
                    properties.extend([
                        (resources[1], stats.magicka_rate),
                        (fallout4(0x2D7), stats.health_rate),
                        (fallout4(0x2D8), stats.stamina_rate),
                    ]);
                }
                upsert_properties(&mut target, &properties, &run.interner)?;
                if target.sig == *b"NPC_" {
                    patch_actor_level(&mut target, stats.level)?;
                    patch_calculated_stats(&mut target, stats.health, stats.stamina)?;
                }
            }
            changed_records.push(target);
            output.records_changed += 1;
        }
    }
    for source in sources.values().filter(|record| record.sig == *b"SPEL") {
        let Some(target_key) = mappings
            .get(&source.key)
            .filter(|key| key.plugin == output_plugin)
        else {
            continue;
        };
        let Some(target) = reader.target(*target_key) else {
            continue;
        };
        if charged_spell_preserved(source, &target, &sources, mappings, reader) {
            output
                .spells
                .insert(catalog_key(*target_key, &run.interner));
        }
        if spell_type(source) == Some(1) && spell_type(&target) == Some(1) {
            output
                .disease_spells
                .insert(catalog_key(*target_key, &run.interner));
        }
    }
    for source in sources.values().filter(|record| record.sig == *b"MGEF") {
        let Some(data) = source.first(b"DATA") else {
            continue;
        };
        // Skyrim MGEF DATA: flags at 0, archetype at 64, actor value at 68.
        let invisibility = u32_at(data, 64) == Some(11)
            && u32_at(data, 0).is_some_and(|flags| flags & 0x400 != 0);
        let bow_stagger = source_bow_stagger_effect(data);
        if !invisibility && !bow_stagger {
            continue;
        }
        let Some(target) = mappings
            .get(&source.key)
            .filter(|key| key.plugin == output_plugin)
        else {
            continue;
        };
        if let Some(record) = reader
            .target(*target)
            .filter(|record| record.sig == *b"MGEF" && !record.deleted())
        {
            if invisibility {
                output
                    .invisibility_effects
                    .insert(catalog_key(*target, &run.interner));
            }
            if bow_stagger {
                if !target_bow_stagger_effect(&record, &run.interner) {
                    return Err(ConversionError::InvalidData(format!(
                        "Bow stagger effect {} lost its native BowStaggerBonus actor value",
                        target.format(&run.interner)
                    )));
                }
                output
                    .bow_stagger_effects
                    .insert(catalog_key(*target, &run.interner));
            }
        }
    }
    output
        .actors
        .sort_by(|left, right| (&left.npc, &left.race).cmp(&(&right.npc, &right.race)));
    output.effects = runtime_effects(run, reader, &sources, mappings);
    Ok((output, changed_records))
}

/// The source MGEFs FO4 lacks (archetype or actor value) whose live target the lowering made a Script effect, sorted by target.
fn runtime_effects(
    run: &ConversionRun,
    reader: &Reader<'_>,
    sources: &HashMap<FormKey, RawRecord>,
    mappings: &HashMap<FormKey, FormKey, impl std::hash::BuildHasher>,
) -> Vec<RuntimeEffect> {
    let output_plugin = run.interner.intern(&run.config.output_plugin_name);
    let rows = sources
        .values()
        .filter_map(|source| {
            runtime_effect(source, mappings, output_plugin, &run.interner, |key| reader.target(key))
        })
        .map(|row| (row.mgef.clone(), row))
        .collect::<BTreeMap<_, _>>();
    rows.into_values().collect()
}

fn runtime_effect(
    source: &RawRecord,
    mappings: &HashMap<FormKey, FormKey, impl std::hash::BuildHasher>,
    output_plugin: conv_legacy_model::sym::Sym,
    interner: &StringInterner,
    target_record: impl Fn(FormKey) -> Option<RawRecord>,
) -> Option<RuntimeEffect> {
    use conv_translate::default::hand::{FO4_NATIVE_SKYRIM_ARCHETYPES, SKYRIM_ARCHETYPES, skyrim_actor_value_target};
    const SCRIPT: u32 = 1;
    // Skyrim MGEF DATA: flags 0, assoc item 8, skill 12, resist 16, taper weight 28, taper curve 52,
    // taper duration 56, second AV weight 60, archetype 64, actor value 68, second AV 88.
    let data = source.first(b"DATA").filter(|data| source.sig == *b"MGEF" && data.len() >= 92)?;
    let word = |offset| u32_at(data, offset).unwrap();
    let archetype = word(64);
    let actor_values = [68, 88, 12, 16].map(word);
    if FO4_NATIVE_SKYRIM_ARCHETYPES.contains(&archetype)
        && actor_values.iter().all(|&value| skyrim_actor_value_target(value).is_some())
    {
        return None;
    }
    let target = *mappings.get(&source.key).filter(|key| key.plugin == output_plugin)?;
    target_record(target).filter(|record| {
        record.sig == *b"MGEF"
            && !record.deleted()
            && record.first(b"DATA").and_then(|data| u32_at(data, 64)) == Some(SCRIPT)
    })?;
    Some(RuntimeEffect {
        mgef: catalog_key(target, interner),
        source_mgef: catalog_key(source.key, interner),
        archetype: SKYRIM_ARCHETYPES.get(archetype as usize).copied().unwrap_or("unknown"),
        actor_value: actor_values[0] as i32,
        second_actor_value: actor_values[1] as i32,
        second_av_weight: f32_at(data, 60).unwrap(),
        skill: actor_values[2] as i32,
        resist_av: actor_values[3] as i32,
        flags: word(0),
        assoc_item: source
            .form_at(data, 8)
            .and_then(|key| mappings.get(&key))
            .map(|key| catalog_key(*key, interner)),
        taper: Taper {
            weight: f32_at(data, 28).unwrap(),
            curve: f32_at(data, 52).unwrap(),
            duration: f32_at(data, 56).unwrap(),
        },
    })
}

fn catalog_key(key: FormKey, interner: &StringInterner) -> String {
    format!(
        "{:06X}:{}",
        key.local,
        interner.resolve(key.plugin).unwrap()
    )
}

/// Skyrim MGEF DATA: archetype 34 (Peak Value Modifier) on actor value 87 (BowStaggerBonus).
fn source_bow_stagger_effect(data: &[u8]) -> bool {
    u32_at(data, 64) == Some(34) && u32_at(data, 68) == Some(87)
}

/// FO4 MGEF DATA: archetype 34 (Peak Value Modifier) on `Fallout4.esm` BowStaggerBonus (0x314).
fn target_bow_stagger_effect(record: &RawRecord, interner: &StringInterner) -> bool {
    let Some(data) = record.first(b"DATA").filter(|data| data.len() >= 72) else {
        return false;
    };
    u32_at(data, 64) == Some(34)
        && record.form_at(data, 68).is_some_and(|key| {
            key.local == 0x314
                && interner
                    .resolve(key.plugin)
                    .is_some_and(|plugin| plugin.eq_ignore_ascii_case("Fallout4.esm"))
        })
}

fn raw_form(target: &RawRecord, key: FormKey, what: &str) -> Result<[u8; 4], ConversionError> {
    target
        .raw_of(key)
        .map(u32::to_le_bytes)
        .ok_or_else(|| ConversionError::InvalidData(format!("{what} plugin is not an output master")))
}

fn restore_race_spells(
    target: &mut RawRecord,
    source: &RawRecord,
    mappings: &HashMap<FormKey, FormKey, impl std::hash::BuildHasher>,
    sources: &HashMap<FormKey, RawRecord>,
) -> Result<(), ConversionError> {
    let mut spells = Vec::new();
    for data in source.all(b"SPLO") {
        let key = (data.len() == 4)
            .then(|| source.form_at(data, 0))
            .flatten()
            .filter(|key| key.local != 0)
            .ok_or(ConversionError::InvalidData("source race SPLO is not a FormKey".into()))?;
        if sources
            .get(&key)
            .is_some_and(|record| record.sig == *b"SPEL" || record.sig == *b"LVSP")
        {
            spells.push(
                *mappings
                    .get(&key)
                    .ok_or(ConversionError::InvalidData("race spell has no target mapping".into()))?,
            );
        }
    }
    target.subs.retain(|(sig, _)| sig != b"SPLO" && sig != b"SPCT");
    if !spells.is_empty() {
        let splo = spells
            .into_iter()
            .map(|key| Ok((*b"SPLO", raw_form(target, key, "race spell")?.to_vec().into())))
            .collect::<Result<Vec<_>, ConversionError>>()?;
        target.insert_in_fo4_order(vec![(*b"SPCT", (splo.len() as u32).to_le_bytes().to_vec().into())]);
        target.insert_in_fo4_order(splo);
    }
    Ok(())
}

/// The NPC lists restored from the source record: row signature, count signature, FO4 row length.
/// Skyrim's faction and perk rows end in 3 unused bytes FO4 does not have; KWDA holds all its rows
/// in one subrecord.
type NpcList = ([u8; 4], Option<[u8; 4]>, usize);

const NPC_FACTIONS: [NpcList; 2] = [(*b"SNAM", None, 5), (*b"CRIF", None, 4)];

const NPC_LISTS: [NpcList; 9] = [
    NPC_FACTIONS[0],
    NPC_FACTIONS[1],
    (*b"SPLO", Some(*b"SPCT"), 4),
    (*b"PRKR", Some(*b"PRKZ"), 5),
    (*b"CNTO", Some(*b"COCT"), 8),
    (*b"KWDA", Some(*b"KSIZ"), 4),
    // AI packages and the default package list: without them an NPC stands where it was placed.
    (*b"PKID", None, 4),
    (*b"DPLT", None, 4),
    // The combat package list: hold position, flee, follow.
    (*b"ECOR", None, 4),
];

const NPC_OUTFIT: NpcList = (*b"DOFT", None, 4);

/// Biped slot 33.
fn covers_body(armor: &RawRecord) -> bool {
    armor.first(b"BOD2").and_then(|slots| u32_at(slots, 0)).is_some_and(|slots| slots & 1 << 3 != 0)
}

/// The armors an outfit can put on that have no add-on for `race`.
fn unworn_armor(outfit: FormKey, race: FormKey, record: impl Fn(FormKey) -> Option<RawRecord>) -> Vec<RawRecord> {
    let mut unworn = Vec::new();
    let mut pending = vec![outfit];
    let mut seen = std::collections::HashSet::new();
    while let Some(key) = pending.pop() {
        if !seen.insert(key) {
            continue;
        }
        let Some(item) = record(key) else { continue };
        match &item.sig {
            b"OTFT" => pending.extend(item.all(b"INAM").flat_map(|rows| rows.chunks_exact(4)).filter_map(|row| item.form_at(row, 0))),
            b"LVLI" => pending.extend(item.all(b"LVLO").filter_map(|row| item.form_at(row, 4))),
            b"ARMO" => {
                let worn = item.all(b"MODL").filter_map(|row| record(item.form_at(row, 0)?)).any(|addon| {
                    addon.form_of(b"RNAM") == Some(race) || addon.all(b"MODL").any(|row| addon.form_at(row, 0) == Some(race))
                });
                if !worn {
                    unworn.push(item);
                }
            }
            _ => {}
        }
    }
    unworn
}

/// FO4's `PackageList::GetIsValidPackage` rejects a template package (PKDT type 19), a combat-override package (PKDT
/// interrupt override 4) and a quest-owned one (QNAM). Its removal loop compares the node's raw FormID with the
/// remapped one, so a rejected package after a valid one hangs the load whenever the file index differs from the load index.
fn fo4_rejects_npc_package(pack: &RawRecord) -> bool {
    pack.sig == *b"PACK"
        && (pack.first(b"PKDT").is_some_and(|d| d.len() >= 6 && (d[4] == 19 || d[5] == 4))
            || pack.first(b"QNAM").and_then(|d| u32_at(d, 0)).is_some_and(|quest| quest != 0))
}

/// The Skyrim rules drop these lists from every NPC (`normalize_skyrim_npc`) and the translator never remapped the
/// faction and inventory rows, so they go back on from the source record (replacing what the creature fixup put on a
/// templated human). `emitted` gives a source reference's target when FO4 takes that record in that list; others are left out.
// shortcut: an item's extra data (COED: owner, condition) is not carried; add it when an NPC needs it.
fn restore_npc_lists(
    target: &mut RawRecord,
    source: &RawRecord,
    emitted: impl Fn(FormKey, &[u8; 4]) -> Option<FormKey>,
) -> Result<(), ConversionError> {
    NPC_LISTS.iter().try_for_each(|list| restore_npc_list(target, source, list, &emitted))
}

fn restore_npc_list(
    target: &mut RawRecord,
    source: &RawRecord,
    &(sig, count, len): &NpcList,
    emitted: impl Fn(FormKey, &[u8; 4]) -> Option<FormKey>,
) -> Result<(), ConversionError> {
    let packed = sig == *b"KWDA";
    let mut rows = Vec::new();
    for data in source.all(&sig) {
        for row in data.chunks_exact(if packed { len } else { data.len().max(len) }) {
            if let Some(key) = source.form_at(row, 0).and_then(|key| emitted(key, &sig)) {
                rows.push([&raw_form(target, key, "NPC list row")?[..], &row[4..len]].concat());
            }
        }
    }
    target.subs.retain(|(s, _)| *s != sig && Some(*s) != count);
    if rows.is_empty() {
        return Ok(());
    }
    if let Some(count) = count {
        target.insert_in_fo4_order(vec![(count, (rows.len() as u32).to_le_bytes().to_vec().into())]);
    }
    let rows = if packed { vec![rows.concat()] } else { rows };
    target.insert_in_fo4_order(rows.into_iter().map(|row| (sig, row.into())).collect());
    Ok(())
}

/// Every NPC, creature copies too. Returns the source list when no converted leveled list stands for it; the NPC then has no death item.
fn restore_death_item(
    target: &mut RawRecord,
    source: &RawRecord,
    emitted: impl Fn(FormKey, &[u8; 4]) -> Option<FormKey>,
) -> Result<Option<FormKey>, ConversionError> {
    restore_npc_list(target, source, &(*b"INAM", None, 4), emitted)?;
    Ok(source.form_of(b"INAM").filter(|_| target.first(b"INAM").is_none()))
}

/// FO4 ACBS (20 bytes): flags at 0, template flags at 14, bleedout override at 16.
fn restore_npc_template(
    target: &mut RawRecord,
    source: &RawRecord,
    mappings: &HashMap<FormKey, FormKey, impl std::hash::BuildHasher>,
) -> Result<(), ConversionError> {
    let flags = npc_templates::raw_template_flags(source)?;
    let actor_flags = npc_templates::raw_actor_flags(source)?;
    let template = source
        .form_of(b"TPLT")
        .filter(|key| key.local != 0)
        .map(|key| {
            mappings
                .get(&key)
                .copied()
                .ok_or(ConversionError::InvalidData("NPC template has no target mapping".into()))
        })
        .transpose()?;
    target.subs.retain(|(sig, _)| sig != b"TPLT");
    if let Some(key) = template {
        let raw = raw_form(target, key, "NPC template")?;
        target.insert_in_fo4_order(vec![(*b"TPLT", raw.to_vec().into())]);
    }
    let config = target
        .subs
        .iter_mut()
        .find(|(sig, _)| sig == b"ACBS")
        .ok_or(ConversionError::InvalidData("target NPC has no ACBS".into()))?;
    if config.1.len() != 20 {
        return Err(ConversionError::Unsupported("target NPC ACBS has unsupported template layout".into()));
    }
    let mut bytes = config.1.to_vec();
    let previous = u32_at(&bytes, 0).unwrap();
    let copied = npc_templates::RESTORED_ACTOR_FLAGS;
    bytes[..4].copy_from_slice(&((previous & !copied) | (actor_flags & copied)).to_le_bytes());
    bytes[14..16].copy_from_slice(&flags.to_le_bytes());
    if actor_flags & npc_templates::BLEEDOUT_OVERRIDE != 0 {
        bytes[16..18].copy_from_slice(&npc_templates::raw_bleedout_override(source)?.to_le_bytes());
    }
    config.1 = bytes.into();
    Ok(())
}

/// The creature batch writes no height. FO4 rolls one between `NAM6` and `NAM4`; Skyrim's `NAM6` is the exact height.
fn restore_npc_height(target: &mut RawRecord, source: &RawRecord) {
    if let Some(height) = source.first(b"NAM6").filter(|_| target.first(b"NAM6").is_none()) {
        target.insert_in_fo4_order([*b"NAM6", *b"NAM4"].map(|sig| (sig, height.to_vec().into())).to_vec());
    }
}

/// The creature batch writes its NPC_ without the source's scripts; people keep the VMAD their translation wrote. The
/// same rules apply here: a name FO4 already uses takes the port's prefix, a SOUN property its descriptor, a form its
/// output id. Returns what could not be carried.
fn restore_npc_scripts(
    target: &mut RawRecord,
    source: &RawRecord,
    mappings: &HashMap<FormKey, FormKey, impl std::hash::BuildHasher>,
    source_record: impl Fn(FormKey) -> Option<RawRecord>,
    interner: &StringInterner,
) -> Vec<String> {
    let Some(data) = source.first(b"VMAD").filter(|_| target.first(b"VMAD").is_none()) else { return Vec::new() };
    let mut vmad = data.to_vec();
    if conv_rules_skyrim::translate::vmad::map_top_level_script_names(&mut vmad, &mut conv_rules_skyrim::translate::quests::target_script_name).is_none() {
        return vec!["its scripts cannot be read and are left off".into()];
    }
    vmad[..2].copy_from_slice(&6u16.to_le_bytes());
    let mut lost = Vec::new();
    for at in conv_translate::driver::mapper::vmad_object_offsets(&vmad, b"NPC_") {
        let Some(key) = source.form_at(&vmad, at).filter(|key| key.local != 0) else { continue };
        let record = source_record(key);
        let descriptor = record.as_ref().filter(|record| record.sig == *b"SOUN").and_then(|sound| sound.form_of(b"SDSC"));
        // Placed refs keep their source id, so they have no mapping.
        let placed = record.is_some_and(|record| crate::target_write::null_slot_gate::PLACED.contains(&&record.sig));
        let own = target.key.plugin;
        let raw = mappings
            .get(&descriptor.unwrap_or(key))
            .copied()
            .or(placed.then_some(FormKey { local: key.local, plugin: own }))
            .and_then(|key| target.raw_of(key));
        if raw.is_none() {
            lost.push(format!("script property form {} was not converted and is left empty", key.format(interner)));
        }
        vmad[at..at + 4].copy_from_slice(&raw.unwrap_or(0).to_le_bytes());
    }
    target.insert_in_fo4_order(vec![(*b"VMAD", vmad.into())]);
    lost
}

fn cost_settings(records: &HashMap<FormKey, RawRecord>) -> Result<CostSettings, ConversionError> {
    let setting = |name, default| source_setting(records, name, default);
    Ok(CostSettings {
        area_mult: setting("fMagicAreaBaseCostMult", 0.15)?,
        duration_mult: setting("fMagicDurMagBaseCostMult", 0.1)?,
        cost_scale: setting("fMagicCostScale", 1.1)?,
        target_mult: setting("fMagicRangeTargetCostMult", 1.5)?,
        npc: SkillCostSettings {
            base: setting("fMagicCasterSkillCostBase", 0.005)?,
            mult: setting("fMagicCasterSkillCostMult", 1.0)?,
            scale: setting("fMagicSkillCostScale", 0.5)?,
        },
        player: SkillCostSettings {
            base: setting("fMagicCasterPCSkillCostBase", 0.005)?,
            mult: setting("fMagicCasterPCSkillCostMult", 1.0)?,
            scale: setting("fMagicPCSkillCostScale", 0.5)?,
        },
    })
}

fn source_setting(
    records: &HashMap<FormKey, RawRecord>,
    name: &str,
    default: f32,
) -> Result<f32, ConversionError> {
    let Some(record) = records.values().find(|record| {
        record.sig == *b"GMST" && record.eid().is_some_and(|eid| eid.eq_ignore_ascii_case(name))
    }) else {
        return Ok(default);
    };
    let value = record
        .first(b"DATA")
        .filter(|data| data.len() == 4)
        .and_then(|data| f32_at(data, 0))
        .ok_or_else(|| ConversionError::InvalidData(format!("source setting {name} is not a float")))?;
    if !value.is_finite() || value < 0.0 {
        return Err(ConversionError::InvalidData(format!("invalid source setting {name}: {value}")));
    }
    Ok(value)
}

/// FO4 PRPS: (actor value FormID, value) rows. The rows for `properties` are replaced or appended.
fn upsert_properties(
    record: &mut RawRecord,
    properties: &[(FormKey, f32)],
    interner: &StringInterner,
) -> Result<(), ConversionError> {
    let mut rows = Vec::<(u32, f32)>::new();
    for data in record.all(b"PRPS") {
        if data.len() % 8 != 0 {
            return Err(ConversionError::Unsupported("unsupported target PRPS layout".into()));
        }
        rows.extend(
            data.chunks_exact(8)
                .map(|row| (u32_at(row, 0).unwrap(), f32_at(row, 4).unwrap())),
        );
    }
    for (key, value) in properties {
        let raw = record.raw_of(*key).ok_or_else(|| {
            ConversionError::Missing(format!(
                "property master {} missing from output",
                interner.resolve(key.plugin).unwrap_or_default()
            ))
        })?;
        rows.retain(|(key, _)| *key != raw);
        rows.push((raw, *value));
    }
    let mut bytes = Vec::with_capacity(rows.len() * 8);
    for (key, value) in rows {
        bytes.extend(key.to_le_bytes());
        bytes.extend(value.to_le_bytes());
    }
    record.subs.retain(|(sig, _)| sig != b"PRPS");
    record.insert_in_fo4_order(vec![(*b"PRPS", bytes.into())]);
    Ok(())
}

/// FO4 NPC_ DNAM: calculated health and action points (uint16) first.
fn patch_calculated_stats(record: &mut RawRecord, health: f32, stamina: f32) -> Result<(), ConversionError> {
    let Some((_, data)) = record.subs.iter_mut().find(|(sig, _)| sig == b"DNAM") else {
        return Ok(());
    };
    if data.len() < 4 {
        return Err(ConversionError::Unsupported("target NPC DNAM has unsupported stat layout".into()));
    }
    let health = health.clamp(0.0, u16::MAX as f32) as u16;
    let stamina = stamina.clamp(0.0, u16::MAX as f32) as u16;
    let mut bytes = data.to_vec();
    bytes[..2].copy_from_slice(&health.to_le_bytes());
    bytes[2..4].copy_from_slice(&stamina.to_le_bytes());
    *data = bytes.into();
    Ok(())
}

/// FO4 ACBS (20 bytes): flags (0x80 = PC level mult) at 0, level 6, calc min 8, calc max 10.
fn patch_actor_level(
    record: &mut RawRecord,
    level: super::actor_stats::SourceActorLevel,
) -> Result<(), ConversionError> {
    use super::actor_stats::SourceActorLevel;
    let (scaled, encoded, minimum, maximum) = match level {
        SourceActorLevel::Fixed { level } => (false, level, level, level),
        SourceActorLevel::PlayerMultiplier {
            multiplier,
            minimum,
            maximum,
        } => (true, (multiplier * 1000.0).round() as u16, minimum, maximum),
    };
    let (_, data) = record
        .subs
        .iter_mut()
        .find(|(sig, _)| sig == b"ACBS")
        .ok_or(ConversionError::InvalidData("target NPC has no ACBS".into()))?;
    if data.len() != 20 {
        return Err(ConversionError::Unsupported("target NPC ACBS has unsupported level layout".into()));
    }
    let mut bytes = data.to_vec();
    let flags = u32_at(&bytes, 0).unwrap();
    bytes[..4].copy_from_slice(&((flags & !0x80) | if scaled { 0x80 } else { 0 }).to_le_bytes());
    bytes[6..8].copy_from_slice(&encoded.to_le_bytes());
    bytes[8..10].copy_from_slice(&minimum.to_le_bytes());
    bytes[10..12].copy_from_slice(&maximum.to_le_bytes());
    *data = bytes.into();
    Ok(())
}

/// A charged (fire-and-forget or concentration) spell whose SPIT and effects survived the conversion unchanged.
fn charged_spell_preserved(
    source: &RawRecord,
    target: &RawRecord,
    sources: &HashMap<FormKey, RawRecord>,
    mappings: &HashMap<FormKey, FormKey, impl std::hash::BuildHasher>,
    reader: &Reader<'_>,
) -> bool {
    let (Some(source_data), Some(target_data)) = (spell_words(source), spell_words(target)) else {
        return false;
    };
    if source_data[2] != 0
        || !matches!(source_data[4], 1 | 2)
        || source_data[5] == 1
        || source_data != target_data
    {
        return false;
    }
    let effects = |record: &RawRecord| {
        record
            .subs
            .iter()
            .filter(|(sig, _)| matches!(sig, b"EFID" | b"EFIT"))
            .map(|(sig, data)| (*sig, data.clone()))
            .collect::<Vec<_>>()
    };
    let (source_effects, target_effects) = (effects(source), effects(target));
    if source_effects.is_empty() || source_effects.len() != target_effects.len() {
        return false;
    }
    for ((sig, source_data), (target_sig, target_data)) in source_effects.iter().zip(&target_effects) {
        if sig != target_sig {
            return false;
        }
        if sig == b"EFIT" {
            let words = effect_words(source_data);
            if words.is_none() || words != effect_words(target_data) {
                return false;
            }
            continue;
        }
        let (Some(source_effect), Some(target_effect)) = (
            (source_data.len() == 4).then(|| source.form_at(source_data, 0)).flatten(),
            (target_data.len() == 4).then(|| target.form_at(target_data, 0)).flatten(),
        ) else {
            return false;
        };
        if mappings.get(&source_effect) != Some(&target_effect) {
            return false;
        }
        let (Some(source_record), Some(target_record)) =
            (sources.get(&source_effect), reader.target(target_effect))
        else {
            return false;
        };
        // MGEF DATA base cost (float at 4).
        let (Some(source_cost), Some(target_cost)) = (
            source_record.first(b"DATA").and_then(|data| u32_at(data, 4)),
            target_record.first(b"DATA").and_then(|data| u32_at(data, 4)),
        ) else {
            return false;
        };
        if source_cost != target_cost {
            return false;
        }
    }
    true
}

/// SPIT: base cost, flags, type, charge time, cast type, delivery, cast duration, range.
fn spell_words(record: &RawRecord) -> Option<[u32; 8]> {
    let data = record.first(b"SPIT")?;
    let mut words = [0; 8];
    for (index, word) in words.iter_mut().enumerate() {
        *word = u32_at(data, index * 4)?;
    }
    Some(words)
}

/// EFIT: magnitude, area, duration.
fn effect_words(data: &[u8]) -> Option<[u32; 3]> {
    Some([u32_at(data, 0)?, u32_at(data, 4)?, u32_at(data, 8)?])
}

fn spell_type(record: &RawRecord) -> Option<u32> {
    u32_at(record.first(b"SPIT")?, 8)
}

#[cfg(test)]
mod bow_stagger_tests {
    use super::*;

    #[test]
    fn runtime_effect_rows_carry_the_skyrim_effect_for_lowered_targets_only() {
        let interner = StringInterner::new();
        let skyrim = [interner.intern("Skyrim.esm")];
        let output = [interner.intern("Fallout4.esm"), interner.intern("Out.esm")];
        let source_data = |archetype: u32, actor_value: i32| {
            let mut data = vec![0u8; 152];
            let mut put = |offset: usize, value: u32| data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            put(0, 0x405);
            put(8, 0x900);
            put(12, 20);
            put(16, u32::MAX);
            put(28, 0.5f32.to_bits());
            put(60, 0.25f32.to_bits());
            put(64, archetype);
            put(68, actor_value as u32);
            put(88, u32::MAX);
            data
        };
        let source = |archetype, actor_value| {
            RawRecord::new(b"MGEF", FormKey { local: 0x800, plugin: skyrim[0] }, vec![(b"DATA", source_data(archetype, actor_value))], &skyrim)
        };
        let target_key = FormKey { local: 0xA00, plugin: output[1] };
        let mut mappings = HashMap::new();
        mappings.insert(FormKey { local: 0x800, plugin: skyrim[0] }, target_key);
        mappings.insert(FormKey { local: 0x900, plugin: skyrim[0] }, FormKey { local: 0xB00, plugin: output[1] });
        let target = |archetype: u32| {
            let mut data = vec![0u8; 152];
            data[64..68].copy_from_slice(&archetype.to_le_bytes());
            RawRecord::new(b"MGEF", target_key, vec![(b"DATA", data)], &output)
        };
        let row = |source: &RawRecord, target_archetype: u32| {
            runtime_effect(source, &mappings, output[1], &interner, |key| (key == target_key).then(|| target(target_archetype)))
        };
        let soul_trap = row(&source(23, -1), 1).unwrap();
        let json = serde_json::to_value(&soul_trap).unwrap();
        assert_eq!(json, serde_json::json!({
            "mgef": "000A00:Out.esm", "source_mgef": "000800:Skyrim.esm", "archetype": "soul_trap",
            "actor_value": -1, "second_actor_value": -1, "second_av_weight": 0.25, "skill": 20, "resist_av": -1,
            "flags": 0x405, "assoc_item": "000B00:Out.esm", "taper": {"weight": 0.5, "curve": 0.0, "duration": 0.0},
        }));
        // An actor value FO4 lacks under a native archetype gets a row.
        assert_eq!(row(&source(0, 4), 1).unwrap().archetype, "value_modifier");
        // No row: a native archetype and actor value, or a target the lowering did not make Script.
        assert!(row(&source(0, 24), 1).is_none());
        assert!(row(&source(0, 6), 1).is_none());
        assert!(row(&source(23, -1), 23).is_none());
    }

    #[test]
    fn restored_npc_template_lands_in_fo4_npc_order() {
        let interner = StringInterner::new();
        let skyrim = [interner.intern("Skyrim.esm")];
        let output = [interner.intern("Fallout4.esm"), interner.intern("Out.esm")];
        let template = FormKey { local: 0x900, plugin: skyrim[0] };
        let source = RawRecord::new(b"NPC_", FormKey { local: 0x800, plugin: skyrim[0] }, vec![(b"ACBS", vec![0; 24]), (b"TPLT", 0x900u32.to_le_bytes().to_vec())], &skyrim);
        let mappings = HashMap::from([(template, FormKey { local: 0xB00, plugin: output[1] })]);
        let subs = [b"EDID", b"OBND", b"ACBS", b"RNAM", b"AIDT", b"QNAM"].map(|sig| (sig, vec![0u8; if sig == b"ACBS" { 20 } else { 4 }])).to_vec();
        let mut target = RawRecord::new(b"NPC_", FormKey { local: 0xA00, plugin: output[1] }, subs, &output);
        restore_npc_template(&mut target, &source, &mappings).unwrap();
        let order: Vec<_> = target.subs.iter().map(|(sig, _)| String::from_utf8_lossy(sig).into_owned()).collect();
        assert_eq!(order, ["EDID", "OBND", "ACBS", "TPLT", "RNAM", "AIDT", "QNAM"]);
    }

    #[test]
    fn a_creature_takes_its_source_scripts_with_output_form_ids() {
        use conv_codecs::vmad::{Object, Property, Script, Tail, Value, Vmad};
        use conv_codecs::{Codec, Game as CodecGame};

        let interner = StringInterner::new();
        let skyrim = [interner.intern("Skyrim.esm")];
        // Named like the source, as the shipped plugin is: an own id must still move to the output's file index.
        let output = [interner.intern("Fallout4.esm"), skyrim[0]];
        let own = |local| FormKey { local, plugin: skyrim[0] };
        let vmad = |version, name: &str, forms: [u32; 5]| {
            let object = |form_id| Object { form_id, alias: -1, unused: 0 };
            let property = |name: &str, value| Property { name: name.into(), flags: 1, value };
            let [quest, creature, others @ ..] = forms;
            Vmad {
                game: CodecGame::SkyrimSe,
                version,
                object_format: 2,
                scripts: vec![
                    Script {
                        name: "dragonActorScript".into(),
                        flags: 0,
                        properties: vec![
                            property("Quest", Value::Object(object(quest))),
                            property("Range", Value::Float(1024.0)),
                            property("Spawns", Value::ObjectArray(vec![object(creature), object(0)])),
                        ],
                    },
                    Script { name: name.into(), flags: 0, properties: vec![property("Others", Value::ObjectArray(others.map(object).to_vec()))] },
                ],
                tail: Tail::None,
            }
            .encode()
        };
        let source = RawRecord::new(b"NPC_", own(0x800), vec![(b"VMAD", vmad(5, "defaultCounterIncrementOnDeath", [0x900, 0x901, 0x902, 0x903, 0x904]))], &skyrim);
        let mappings = HashMap::from([
            (own(0x900), own(0x900)),
            (own(0x901), own(0xFFFEAF)),
            (own(0x905), FormKey { local: 0x123, plugin: output[0] }),
        ]);
        // 902 a sound (descriptor 905), 903 a placed ref, 904 a record that was not converted.
        let source_record = |key: FormKey| {
            Some(match key.local {
                0x902 => RawRecord::new(b"SOUN", key, vec![(b"SDSC", 0x905u32.to_le_bytes().to_vec())], &skyrim),
                0x903 => RawRecord::new(b"REFR", key, vec![], &skyrim),
                _ => RawRecord::new(b"MISC", key, vec![], &skyrim),
            })
        };
        let mut target = RawRecord::new(b"NPC_", own(0xFFFEB0), [b"EDID", b"OBND", b"ACBS"].map(|sig| (sig, vec![0; 4])).to_vec(), &output);
        let lost = restore_npc_scripts(&mut target, &source, &mappings, source_record, &interner);
        let order: Vec<_> = target.subs.iter().map(|(sig, _)| String::from_utf8_lossy(sig).into_owned()).collect();
        assert_eq!(order, ["EDID", "VMAD", "OBND", "ACBS"]);
        let expected = vmad(6, "B21_SkyrimSE_defaultCounterIncrementOnDeath", [0x0100_0900, 0x01FF_FEAF, 0x123, 0x0100_0903, 0]);
        assert_eq!(target.first(b"VMAD"), Some(&expected[..]));
        assert_eq!(lost.len(), 1, "{lost:?}");
        assert!(lost[0].contains("000904"), "{lost:?}");

        // A person's translated scripts stay as they are.
        assert!(restore_npc_scripts(&mut target, &source, &HashMap::<FormKey, FormKey>::new(), |_| None, &interner).is_empty());
        assert_eq!(target.first(b"VMAD"), Some(&expected[..]));

        let broken = RawRecord::new(b"NPC_", own(0x801), vec![(b"VMAD", vec![5, 0, 2, 0, 1, 0, 9])], &skyrim);
        let mut bare = RawRecord::new(b"NPC_", own(0xFFFEB1), vec![(b"EDID", vec![0])], &output);
        assert_eq!(restore_npc_scripts(&mut bare, &broken, &mappings, |_| None, &interner).len(), 1);
        assert!(bare.first(b"VMAD").is_none());
    }

    #[test]
    fn restored_npc_template_keeps_the_actor_flags_fo4_shares() {
        let interner = StringInterner::new();
        let skyrim = [interner.intern("Skyrim.esm")];
        let output = [interner.intern("Fallout4.esm"), interner.intern("Out.esm")];
        let restored = |local, acbs: [u8; 24]| {
            let source = RawRecord::new(b"NPC_", FormKey { local, plugin: skyrim[0] }, vec![(b"ACBS", acbs.to_vec())], &skyrim);
            let mut target = RawRecord::new(b"NPC_", FormKey { local: 0xA00, plugin: output[1] }, vec![(b"ACBS", vec![0; 20])], &output);
            restore_npc_template(&mut target, &source, &HashMap::<FormKey, FormKey>::new()).unwrap();
            let acbs = target.first(b"ACBS").unwrap();
            (u32_at(acbs, 0).unwrap(), u16::from_le_bytes([acbs[16], acbs[17]]))
        };
        let ghost = [0x18, 0, 0x05, 0xA0, 0x64, 0, 0, 0, 0x32, 0, 0, 0, 0x64, 0, 0x64, 0, 0x23, 0, 0xD3, 0x0F, 0, 0, 0, 0];
        let paarthurnax = [0x32, 0, 0x04, 0, 0, 0, 0, 0, 0x0A, 0, 0, 0, 0x64, 0, 0x64, 0, 0x23, 0, 0x4A, 0x0E, 0x2C, 0x01, 0, 0];
        let spriggan_matron = [0x18, 0, 0x04, 0, 0x64, 0, 0, 0, 0x12, 0, 0, 0, 0, 0, 0x64, 0, 0x23, 0, 0, 0, 0x96, 0, 0x32, 0];
        let draugr_female = [0x01, 0, 0, 0, 0, 0, 0, 0, 0x01, 0, 0, 0, 0, 0, 0x64, 0, 0x23, 0, 0xCE, 0x0D, 0, 0, 0, 0];
        assert_eq!(restored(0x03ED80, ghost), (0xA005_0018, 0), "dunValthumeHevnoraakGhost stays an invulnerable ghost");
        assert_eq!(restored(0x03C57C, paarthurnax).0, 0x0004_0032, "Paarthurnax stays essential and unique");
        assert_eq!(restored(0x0F3905, spriggan_matron), (0x0004_0018, 50), "EncSprigganMatron keeps its bleedout override");
        assert_eq!(restored(0x1019BD, draugr_female).0, 0, "LvlDraugrAmbushBossFemale: creature races are ungendered");
    }

    #[test]
    fn a_death_item_follows_its_list_and_a_lost_one_is_reported() {
        let interner = StringInterner::new();
        let skyrim = [interner.intern("Skyrim.esm")];
        let output = [interner.intern("Fallout4.esm"), interner.intern("Out.esm")];
        let source_list = |local| FormKey { local, plugin: skyrim[0] };
        let emitted = |key: FormKey, _: &[u8; 4]| (key == source_list(0x900)).then_some(FormKey { local: 0xB00, plugin: output[1] });
        let restored = |source_inam: Option<u32>, target_inam: Option<u32>| {
            let inam = |raw: Option<u32>| raw.map(|raw| (b"INAM", raw.to_le_bytes().to_vec()));
            let source = RawRecord::new(b"NPC_", source_list(0x800), inam(source_inam).into_iter().collect(), &skyrim);
            let mut subs = vec![(b"ACBS", vec![0; 20])];
            subs.extend(inam(target_inam));
            subs.push((b"RNAM", vec![0; 4]));
            let mut target = RawRecord::new(b"NPC_", FormKey { local: 0xA00, plugin: output[1] }, subs, &output);
            let lost = restore_death_item(&mut target, &source, emitted).unwrap();
            let order = target.subs.iter().map(|(sig, _)| *sig).collect::<Vec<_>>();
            (lost, order, target.form_of(b"INAM").map(|key| key.local))
        };
        let (with, without) = (vec![*b"ACBS", *b"INAM", *b"RNAM"], vec![*b"ACBS", *b"RNAM"]);
        assert_eq!(restored(Some(0x900), None), (None, with.clone(), Some(0xB00)));
        assert_eq!(restored(Some(0x900), Some(0x0100_0B00)), (None, with, Some(0xB00)));
        assert_eq!(restored(Some(0x901), Some(0)), (Some(source_list(0x901)), without.clone(), None), "a nulled list goes and is reported");
        assert_eq!(restored(None, None), (None, without.clone(), None));
        assert_eq!(restored(Some(0), None), (None, without, None));

        // `emitted` asks the FO4 schema which record types a list takes.
        let schema = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4").unwrap();
        for (list, sig) in [("INAM", b"LVLI"), ("ECOR", b"FLST")] {
            assert!(schema.allowed_targets("NPC_", list).unwrap().targets.iter().any(|target| target.as_bytes() == sig), "{list}");
        }
    }

    #[test]
    fn restored_package_lists_leave_out_packages_fo4_rejects() {
        let interner = StringInterner::new();
        let skyrim = [interner.intern("Skyrim.esm")];
        let output = [interner.intern("Fallout4.esm"), interner.intern("Out.esm")];
        let key = |local| FormKey { local, plugin: output[1] };
        let pkdt = |kind: u8, interrupt: u8| vec![0x00, 0x01, 0x00, 0x00, kind, interrupt, 3, 136, 0x00, 0xFC, 0, 0];
        let pack = |local, subs| RawRecord::new(b"PACK", key(local), subs, &output);
        // Two packages, then a combat override (also a member of the NPC's ECOR/SPOR list) that hung the load.
        let packs: HashMap<u32, RawRecord> = [
            (0x093622, pack(0x093622, vec![(b"PKDT", pkdt(18, 0))])),
            (0x07E7B1, pack(0x07E7B1, vec![(b"PKDT", pkdt(18, 1))])),
            (0x0CA34D, pack(0x0CA34D, vec![(b"PKDT", pkdt(18, 4))])),
            (0x0CA34E, pack(0x0CA34E, vec![(b"PKDT", pkdt(19, 0))])),
            (0x0CA34F, pack(0x0CA34F, vec![(b"PKDT", pkdt(18, 0)), (b"QNAM", 0x0D0001u32.to_le_bytes().to_vec())])),
        ]
        .into();
        let row = |id: u32| id.to_le_bytes().to_vec();
        let source = RawRecord::new(
            b"NPC_",
            FormKey { local: 0x085557, plugin: skyrim[0] },
            vec![
                (b"SPOR", row(0x08A365)),
                (b"ECOR", row(0x08A365)),
                (b"PKID", row(0x093622)),
                (b"PKID", row(0x07E7B1)),
                (b"PKID", row(0x0CA34D)),
                (b"PKID", row(0x0CA34E)),
                (b"PKID", row(0x0CA34F)),
            ],
            &skyrim,
        );
        let mut target = RawRecord::new(b"NPC_", key(0x085557), vec![(b"EDID", vec![0; 4])], &output);
        let emitted = |source: FormKey, list: &[u8; 4]| {
            (list != b"PKID" || !fo4_rejects_npc_package(&packs[&source.local])).then_some(key(source.local))
        };
        restore_npc_lists(&mut target, &source, emitted).unwrap();
        let packages: Vec<u32> = target.all(b"PKID").map(|d| u32_at(d, 0).unwrap() & 0x00FF_FFFF).collect();
        assert_eq!(packages, [0x093622, 0x07E7B1]);
        assert_eq!(target.form_of(b"ECOR").map(|list| list.local), Some(0x08A365), "the combat override still runs from its list");
    }

    #[test]
    fn npc_lists_that_reached_the_output_land_in_fo4_layout_and_order() {
        let interner = StringInterner::new();
        let skyrim = [interner.intern("Skyrim.esm")];
        let output = [interner.intern("Fallout4.esm"), interner.intern("Out.esm")];
        let to = |local| FormKey { local, plugin: output[1] };
        let row = |id: u32, rest: &[u8]| [&id.to_le_bytes()[..], rest].concat();
        let count = |n: u32| n.to_le_bytes().to_vec();
        // Source 0x9xx reached the output as 0xBxx; 0x8xx (a shout, a dropped record) did not.
        let emitted = |key: FormKey, _: &[u8; 4]| (key.local & 0xF00 == 0x900).then(|| to(key.local + 0x200));
        let source = RawRecord::new(
            b"NPC_",
            FormKey { local: 0x700, plugin: skyrim[0] },
            vec![
                (b"SNAM", row(0x901, &[2, 0, 0, 0])),
                (b"SNAM", row(0x801, &[0, 0, 0, 0])),
                (b"SPCT", count(2)),
                (b"SPLO", row(0x902, &[])),
                (b"SPLO", row(0x802, &[])),
                (b"PRKZ", count(1)),
                (b"PRKR", row(0x903, &[1, 0, 0, 0])),
                (b"COCT", count(2)),
                (b"CNTO", row(0x904, &7i32.to_le_bytes())),
                (b"CNTO", row(0x804, &1i32.to_le_bytes())),
                (b"KSIZ", count(3)),
                (b"KWDA", [row(0x905, &[]), row(0x805, &[]), row(0x906, &[])].concat()),
                (b"CRIF", row(0x907, &[])),
                (b"PKID", row(0x908, &[])),
                (b"PKID", row(0x808, &[])),
                (b"PKID", row(0x909, &[])),
                (b"DPLT", row(0x90A, &[])),
            ],
            &skyrim,
        );
        let mut target = RawRecord::new(
            b"NPC_",
            to(0xA00),
            vec![
                (b"EDID", vec![0; 4]),
                (b"ACBS", vec![0; 20]),
                (b"SNAM", row(0x022B31, &[0])),
                (b"RNAM", vec![0; 4]),
                (b"PRKZ", count(1)),
                (b"PRKR", row(0x0A2775, &[1])),
                (b"AIDT", vec![0; 24]),
                (b"KSIZ", count(1)),
                (b"KWDA", row(0x013795, &[])),
                (b"CNAM", vec![0; 4]),
            ],
            &output,
        );
        restore_npc_lists(&mut target, &source, emitted).unwrap();
        let order = |record: &RawRecord| record.subs.iter().map(|(sig, _)| String::from_utf8_lossy(sig).into_owned()).collect::<Vec<_>>();
        assert_eq!(
            order(&target),
            ["EDID", "ACBS", "SNAM", "RNAM", "SPCT", "SPLO", "PRKZ", "PRKR", "COCT", "CNTO", "AIDT", "PKID", "PKID", "KSIZ", "KWDA", "CNAM", "DPLT", "CRIF"]
        );
        let packages: Vec<_> = target.all(b"PKID").map(<[u8]>::to_vec).collect();
        let out = |local: u32, rest: &[u8]| row(0x0100_0000 | local, rest);
        let data = |sig: &[u8; 4]| target.first(sig).unwrap().to_vec();
        assert_eq!(data(b"SNAM"), out(0xB01, &[2]));
        assert_eq!((data(b"SPCT"), data(b"SPLO")), (count(1), out(0xB02, &[])));
        assert_eq!((data(b"PRKZ"), data(b"PRKR")), (count(1), out(0xB03, &[1])));
        assert_eq!((data(b"COCT"), data(b"CNTO")), (count(1), out(0xB04, &7i32.to_le_bytes())));
        assert_eq!((data(b"KSIZ"), data(b"KWDA")), (count(2), [out(0xB05, &[]), out(0xB06, &[])].concat()));
        assert_eq!(data(b"CRIF"), out(0xB07, &[]));
        assert_eq!((packages, data(b"DPLT")), (vec![out(0xB08, &[]), out(0xB09, &[])], out(0xB0A, &[])));

        // Nothing reached the output: the lists go, with no empty count row.
        restore_npc_lists(&mut target, &source, |_, _| None).unwrap();
        assert_eq!(order(&target), ["EDID", "ACBS", "RNAM", "AIDT", "CNAM"]);

        // `emitted` asks the FO4 schema which record types a list takes: a list it does not know is dropped whole.
        let schema = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4").unwrap();
        for (sig, ..) in NPC_LISTS.into_iter().chain([NPC_OUTFIT]) {
            let sig = std::str::from_utf8(&sig).unwrap();
            assert!(schema.allowed_targets("NPC_", sig).is_some(), "the FO4 schema names no record type for NPC_ {sig}");
        }
    }

    #[test]
    fn a_creature_keeps_its_height_and_a_person_the_translated_one() {
        let interner = StringInterner::new();
        let masters = [interner.intern("Out.esm")];
        let key = FormKey { local: 0x800, plugin: masters[0] };
        let npc = |subs| RawRecord::new(b"NPC_", key, subs, &masters);
        let float = |value: f32| value.to_le_bytes().to_vec();
        let fox = npc(vec![(b"EDID", b"Fox\0".to_vec()), (b"NAM6", float(0.6)), (b"NAM7", float(50.0))]);
        let mut creature = npc(vec![(b"EDID", b"Fox\0".to_vec()), (b"DNAM", vec![0; 8]), (b"DPLT", vec![0; 4])]);
        restore_npc_height(&mut creature, &fox);
        assert_eq!(creature.subs.iter().map(|(sig, _)| sig).collect::<Vec<_>>(), [b"EDID", b"DNAM", b"NAM6", b"NAM4", b"DPLT"]);
        assert_eq!((creature.first(b"NAM6"), creature.first(b"NAM4")), (Some(&float(0.6)[..]), Some(&float(0.6)[..])));

        let mut person = npc(vec![(b"NAM6", float(1.0))]);
        restore_npc_height(&mut person, &fox);
        assert_eq!(person.first(b"NAM6"), Some(&float(1.0)[..]));
    }

    #[test]
    fn an_outfit_names_the_armor_its_race_has_no_addon_for() {
        let interner = StringInterner::new();
        let output = [interner.intern("Fallout4.esm"), interner.intern("Out.esm")];
        let key = |local| FormKey { local, plugin: output[1] };
        let id = |local: u32| (0x0100_0000 | local).to_le_bytes().to_vec();
        let record = |sig, local, subs| (key(local), RawRecord::new(sig, key(local), subs, &output));
        let (falmer, frozen, spider) = (0x901, 0x902, 0x903);
        let slots = |slot: u32| (1u32 << (slot - 30)).to_le_bytes().to_vec();
        let records = HashMap::from([
            record(b"OTFT", 0x800, vec![(b"INAM", [id(0x801), id(0x810)].concat())]),
            // A list that names itself.
            record(b"LVLI", 0x801, vec![(b"LVLO", [vec![1, 0, 0, 0], id(0x801), vec![1, 0, 0, 0]].concat()), (b"LVLO", [vec![1, 0, 0, 0], id(0x811), vec![1, 0, 0, 0]].concat())]),
            record(b"ARMO", 0x810, vec![(b"BOD2", slots(30)), (b"MODL", id(0x820))]),
            record(b"ARMO", 0x811, vec![(b"BOD2", slots(33)), (b"MODL", id(0x820)), (b"MODL", id(0x821))]),
            record(b"ARMA", 0x820, vec![(b"RNAM", 0x013746u32.to_le_bytes().to_vec())]),
            record(b"ARMA", 0x821, vec![(b"RNAM", id(falmer)), (b"MODL", id(frozen))]),
        ]);
        let unworn = |race| {
            let mut unworn: Vec<_> = unworn_armor(key(0x800), key(race), |key| records.get(&key).cloned()).iter().map(|armor| (armor.key.local, covers_body(armor))).collect();
            unworn.sort();
            unworn
        };
        let helmet = (0x810, false);
        assert_eq!((unworn(falmer), unworn(frozen)), (vec![helmet], vec![helmet]));
        assert_eq!(unworn(spider), [helmet, (0x811, true)], "the levelled cuirass too");
    }

    #[test]
    fn a_creature_gets_its_outfit_back_unless_the_outfit_would_hide_its_body() {
        use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
        use conv_legacy_model::ids::{SigCode, SubrecordSig};
        use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::target_write::add_record_native;
        use esp_authoring_core::plugin_runtime::{plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_new_no_py};

        let source_handle = plugin_handle_new_no_py("Skyrim.esm", Some("skyrimse"));
        let target_handle = plugin_handle_new_no_py("Out.esm", Some("fo4"));
        plugin_handle_add_master_native(target_handle, "Fallout4.esm", None).unwrap();
        let owned = create_run(RunParams {
            source: Game::SkyrimSe,
            target: Game::Fo4,
            source_handle_id: source_handle,
            target_handle_id: target_handle,
            master_handle_ids: vec![],
            config: RunConfig { output_plugin_name: "Out.esm".into(), ..Default::default() },
        })
        .unwrap();
        owned.with(|run| -> Result<(), RunError> {
            let interner = &run.interner;
            let source = |local| FormKey { local, plugin: interner.intern("Skyrim.esm") };
            let target = |local| FormKey { local, plugin: interner.intern("Out.esm") };
            let mut mapper = MapperState::new([], MapperOptions {
                output_plugin_name: "Out.esm".into(), source_plugin_name: "Skyrim.esm".into(),
                target_master_names: vec!["Fallout4.esm".into()], ..Default::default()
            });
            let record = |sig: &[u8; 4], key, eid: &str, subs: Vec<(&[u8; 4], Vec<u8>)>| {
                let mut record = Record::new(SigCode(*sig), key);
                record.eid = Some(interner.intern(eid));
                record.fields.push(FieldEntry { sig: SubrecordSig(*b"EDID"), value: FieldValue::String(record.eid.unwrap()) });
                record.fields.extend(subs.into_iter().map(|(sig, data)| FieldEntry { sig: SubrecordSig(*sig), value: FieldValue::Bytes(data.into()) }));
                record
            };
            let read = |record| add_record_native(source_handle, record, &run.schema_source, interner).unwrap();
            let write = |record| add_record_native(target_handle, record, &run.schema_target, interner).unwrap();
            let id = |local: u32| local.to_le_bytes().to_vec();
            let own = |local: u32| id(0x0100_0000 | local);

            for index in 0..7 {
                write(record(b"AVIF", target(0xF00 + index), "Resource", vec![]));
                mapper.source_to_target.insert(FormKey { local: index + 1, plugin: interner.intern("B21_SkyrimMagicRuntime.esm") }, target(0xF00 + index));
            }
            // A Falmer and a dog, both given the Falmer's cuirass.
            for (race, npc, eid) in [(0x801, 0x811, "Falmer"), (0x802, 0x812, "Dog")] {
                read(record(b"RACE", source(race), "Race", vec![(b"DATA", vec![0; 164])]));
                read(record(b"NPC_", source(npc), eid, vec![(b"ACBS", vec![0; 24]), (b"RNAM", id(race)), (b"DNAM", vec![0; 52]), (b"DOFT", id(0x821))]));
                write(record(b"RACE", target(race + 0x100), "Race", vec![]));
                write(record(b"NPC_", target(npc + 0x100), eid, vec![(b"ACBS", vec![0; 20]), (b"RNAM", own(race + 0x100))]));
                for local in [race, npc] {
                    mapper.source_to_target.insert(source(local), target(local + 0x100));
                }
            }
            mapper.source_to_target.insert(source(0x821), target(0x921));
            write(record(b"OTFT", target(0x921), "Outfit", vec![(b"INAM", own(0x931))]));
            write(record(b"ARMO", target(0x931), "Cuirass", vec![(b"BOD2", id(1 << 3)), (b"INDX", vec![0; 2]), (b"MODL", own(0x941))]));
            write(record(b"ARMA", target(0x941), "CuirassAA", vec![(b"RNAM", own(0x901))]));
            let (falmer, dog, cuirass) = (target(0x911), target(0x912), target(0x921));
            run.mapper_state = Some(mapper);

            for _ in 0..2 {
                let output = prepare_magic_runtime_output(run).unwrap().unwrap();
                assert_eq!(output.unworn_outfits, ["Dog"]);
                assert_eq!(output.unworn_pieces, BTreeSet::from(["Cuirass".to_string()]));
                let outfit = |npc| raw::read(run, |reader| Ok(reader.target(npc).unwrap().form_of(b"DOFT"))).unwrap();
                assert_eq!((outfit(falmer), outfit(dog)), (Some(cuirass), None));
            }
            Ok(())
        })
        .unwrap();
        drop(owned);
        assert!(plugin_handle_close_native(source_handle));
        assert!(plugin_handle_close_native(target_handle));
    }

    #[test]
    fn race_spells_and_properties_land_in_fo4_race_order() {
        let interner = StringInterner::new();
        let skyrim = [interner.intern("Skyrim.esm")];
        let output = [interner.intern("Fallout4.esm"), interner.intern("Out.esm")];
        let spell = FormKey { local: 0x900, plugin: skyrim[0] };
        let source = RawRecord::new(b"RACE", FormKey { local: 0x800, plugin: skyrim[0] }, vec![(b"SPLO", 0x900u32.to_le_bytes().to_vec())], &skyrim);
        let sources = HashMap::from([(spell, RawRecord::new(b"SPEL", spell, Vec::new(), &skyrim))]);
        let mappings = HashMap::from([(spell, FormKey { local: 0xB00, plugin: output[1] })]);
        let subs = [b"EDID", b"FULL", b"DESC", b"WNAM", b"KSIZ", b"KWDA", b"DATA", b"MNAM"].map(|sig| (sig, vec![0u8; 4])).to_vec();
        let mut target = RawRecord::new(b"RACE", FormKey { local: 0xA00, plugin: output[1] }, subs, &output);
        restore_race_spells(&mut target, &source, &mappings, &sources).unwrap();
        upsert_properties(&mut target, &[(FormKey { local: 0x2D4, plugin: output[0] }, 100.0)], &interner).unwrap();
        let order: Vec<_> = target.subs.iter().map(|(sig, _)| String::from_utf8_lossy(sig).into_owned()).collect();
        assert_eq!(order, ["EDID", "FULL", "DESC", "SPCT", "SPLO", "WNAM", "KSIZ", "KWDA", "PRPS", "DATA", "MNAM"]);
    }

    #[test]
    fn bow_stagger_allowlist_requires_source_archetype_and_native_target_actor_value() {
        let mut source = vec![0; 152];
        source[64..68].copy_from_slice(&34u32.to_le_bytes());
        source[68..72].copy_from_slice(&87u32.to_le_bytes());
        assert!(source_bow_stagger_effect(&source));
        source[64..68].copy_from_slice(&0u32.to_le_bytes());
        assert!(!source_bow_stagger_effect(&source));
        let interner = StringInterner::new();
        let files = ["Fallout4.esm", "Other.esm", "Converted.esm"].map(|name| interner.intern(name));
        let mut data = vec![0; 152];
        data[64..68].copy_from_slice(&34u32.to_le_bytes());
        data[68..72].copy_from_slice(&0x314u32.to_le_bytes());
        let key = FormKey { local: 0x800, plugin: files[2] };
        let target = RawRecord::new(b"MGEF", key, vec![(b"DATA", data.clone())], &files);
        assert!(target_bow_stagger_effect(&target, &interner));
        data[68..72].copy_from_slice(&0x0100_0314u32.to_le_bytes());
        let target = RawRecord::new(b"MGEF", key, vec![(b"DATA", data)], &files);
        assert!(!target_bow_stagger_effect(&target, &interner));
    }
}
