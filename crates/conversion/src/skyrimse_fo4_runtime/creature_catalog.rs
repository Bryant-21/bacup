use conv_legacy_model::form_key_util::{all_form_keys, form_key_sort_key};
use std::collections::{BTreeMap, HashMap, HashSet};

use conv_legacy_model::ids::FormKey;
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;

const ACTOR_TYPE_NPC_LOCAL: u32 = 0x013794;
const NPC_ACBS_TEMPLATE_FLAGS_OFFSET: usize = 18;
const TEMPLATE_FLAG_USE_TRAITS: u16 = 0x0001;
const LVLN_REFERENCE_OFFSET: usize = 4;
const LVLN_ROW_SIZE: usize = 12;
/// Skyrim TXST textures and the `BSShaderTextureSet` slots a NIF keeps them in.
const TEXTURE_SET_NIF_SLOTS: [(&str, usize); 8] =
    [("TX00", 0), ("TX01", 1), ("TX02", 5), ("TX03", 2), ("TX04", 3), ("TX05", 4), ("TX06", 6), ("TX07", 7)];
const RACE_ATTACK_DATA_LEN: usize = 44;
const RACE_ATTACK_SPELL_OFFSET: usize = 8;
const RACE_ATTACK_TYPE_OFFSET: usize = 28;

const CURATED_NON_CREATURE_RACES: [&str; 3] =
    ["defaultrace", "dlc2miraakrace", "dunmiddenemptyrace"];

// Development races in Skyrim.esm that are not shippable creatures; testDraugrRace would cost its family a second rig for content no NPC uses.
const CURATED_TEST_RACES: [&str; 1] = ["testdraugrrace"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreatureReadiness {
    RecordReady,
    Rejected,
    Excluded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreatureCatalogIssue {
    CuratedNonCreatureRace,
    MissingProject,
    MissingSkeleton,
    MissingRaceSkin,
    MissingBodyPartData,
    MissingDependency {
        reference: FormKey,
        expected_signature: &'static str,
    },
    MissingArmorAddonLinks {
        skin: FormKey,
    },
    MissingRaceConditionedArmorAddon {
        skin: FormKey,
    },
    MissingBodyModel {
        armor_addon: FormKey,
    },
    MissingDirectRace,
    MissingTemplateTarget,
    EmptyLeveledTemplate {
        leveled_list: FormKey,
    },
    UnresolvedTemplateTarget {
        source: FormKey,
        target: FormKey,
    },
    UnsupportedTemplateTarget {
        target: FormKey,
        signature: String,
    },
    TemplateCycle {
        nodes: Vec<FormKey>,
    },
    AmbiguousEmbeddedFormId {
        owner: FormKey,
        field: &'static str,
        raw: u32,
        candidates: Vec<FormKey>,
    },
    UnresolvedEmbeddedFormId {
        owner: FormKey,
        field: &'static str,
        raw: u32,
    },
    MalformedRaceAttackData {
        ordinal: usize,
        detail: String,
    },
    MixedCreatureAndNonCreatureRaces {
        races: Vec<FormKey>,
    },
    MultipleCreatureFamilies {
        family_ids: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureBodyModelPlan {
    pub armor_addon: FormKey,
    pub body_nif: String,
}

/// A body the NPCs named here wear in place of their RACE's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureNpcSkinPlan {
    pub source_race: FormKey,
    pub skin: FormKey,
    pub female: bool,
    pub parts: Vec<CreatureNpcSkinPart>,
    pub npcs: Vec<FormKey>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureNpcSkinPart {
    pub armor_addon: FormKey,
    pub body_nif: String,
    pub alternate_textures: Vec<CreatureAlternateTexture>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureAlternateTexture {
    /// The shape's index among the NIF's geometry.
    pub shape_index: u32,
    /// `BSShaderTextureSet` slot and texture path.
    pub textures: Vec<(usize, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureRaceAttackDataPlan {
    pub ordinal: usize,
    pub event: String,
    pub damage_multiplier_bits: u32,
    pub attack_chance_bits: u32,
    pub attack_spell: Option<FormKey>,
    pub attack_spell_signature: Option<String>,
    pub attack_spell_delivery: Option<u32>,
    pub attack_flags: u32,
    pub attack_angle_bits: u32,
    pub strike_angle_bits: u32,
    pub stagger_bits: u32,
    pub attack_type: Option<FormKey>,
    pub attack_type_signature: Option<String>,
    pub knockdown_bits: u32,
    pub recovery_time_bits: u32,
    pub stamina_multiplier_bits: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureRacePlan {
    pub source_race: FormKey,
    pub source_plugin: String,
    pub editor_id: Option<String>,
    pub skin: Option<FormKey>,
    pub armor_addons: Vec<FormKey>,
    pub body_models: Vec<String>,
    pub body_model_parts: Vec<CreatureBodyModelPlan>,
    pub body_part_data: Option<FormKey>,
    pub project_paths: Vec<String>,
    pub skeleton_paths: Vec<String>,
    pub attack_events: Vec<String>,
    pub attack_contract: Vec<String>,
    pub attack_data: Vec<CreatureRaceAttackDataPlan>,
    pub attack_spells: Vec<FormKey>,
    pub issues: Vec<CreatureCatalogIssue>,
}

impl CreatureRacePlan {
    pub fn readiness(&self) -> CreatureReadiness {
        if self.issues.is_empty() {
            CreatureReadiness::RecordReady
        } else {
            CreatureReadiness::Rejected
        }
    }
}

impl CreatureCorpusPlan {
    pub fn race(&self, source_race: FormKey) -> Option<&CreatureRacePlan> {
        self.races
            .iter()
            .find(|race| race.source_race == source_race)
    }

    pub fn npcs_for_race(&self, source_race: FormKey) -> impl Iterator<Item = &CreatureNpcPlan> {
        self.npcs
            .iter()
            .filter(move |npc| npc.effective_races.contains(&source_race))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CreatureFamilyKey {
    pub project_paths: Vec<String>,
    pub skeleton_paths: Vec<String>,
    pub body_models: Vec<String>,
    pub attack_contract: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureFamilyPlan {
    pub family_id: String,
    pub key: CreatureFamilyKey,
    pub races: Vec<FormKey>,
    pub issues: Vec<CreatureCatalogIssue>,
}

impl CreatureFamilyPlan {
    pub fn readiness(&self) -> CreatureReadiness {
        if self.issues.is_empty() {
            CreatureReadiness::RecordReady
        } else {
            CreatureReadiness::Rejected
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureNpcPlan {
    pub source_npc: FormKey,
    pub effective_races: Vec<FormKey>,
    pub template_records: Vec<FormKey>,
    pub family_ids: Vec<String>,
    pub issues: Vec<CreatureCatalogIssue>,
}

impl CreatureNpcPlan {
    pub fn readiness(&self) -> CreatureReadiness {
        if self.issues.is_empty() {
            CreatureReadiness::RecordReady
        } else {
            CreatureReadiness::Rejected
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreaturePlanSubject {
    Race(FormKey),
    Npc(FormKey),
    Family(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatureReadinessRegistryEntry {
    pub subject: CreaturePlanSubject,
    pub readiness: CreatureReadiness,
    pub issues: Vec<CreatureCatalogIssue>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreatureCorpusSummary {
    pub total_race_records: usize,
    pub actor_type_npc_races: usize,
    pub curated_exclusions: usize,
    pub candidate_races: usize,
    pub record_ready_races: usize,
    pub rejected_races: usize,
    pub family_count: usize,
    pub candidate_npcs: usize,
    pub record_ready_npcs: usize,
    pub rejected_npcs: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreatureCorpusPlan {
    pub races: Vec<CreatureRacePlan>,
    pub npcs: Vec<CreatureNpcPlan>,
    pub npc_skins: Vec<CreatureNpcSkinPlan>,
    pub families: Vec<CreatureFamilyPlan>,
    pub excluded_races: Vec<FormKey>,
    pub readiness_registry: Vec<CreatureReadinessRegistryEntry>,
    pub summary: CreatureCorpusSummary,
}

pub fn build_creature_corpus_plan(
    records: &[Record],
    interner: &StringInterner,
) -> CreatureCorpusPlan {
    let index = RecordIndex::new(records, interner);
    let mut plan = CreatureCorpusPlan::default();
    let mut candidate_race_keys = HashSet::new();

    for race in index.records_of_signature("RACE") {
        plan.summary.total_race_records += 1;
        if index.is_actor_type_npc(race, interner) {
            plan.summary.actor_type_npc_races += 1;
            continue;
        }
        if is_curated_exclusion(race, interner) {
            plan.summary.curated_exclusions += 1;
            plan.excluded_races.push(race.form_key);
            plan.readiness_registry.push(CreatureReadinessRegistryEntry {
                subject: CreaturePlanSubject::Race(race.form_key),
                readiness: CreatureReadiness::Excluded,
                issues: vec![CreatureCatalogIssue::CuratedNonCreatureRace],
            });
            continue;
        }
        candidate_race_keys.insert(race.form_key);
        plan.races.push(build_race_plan(race, &index, interner));
    }

    plan.races
        .sort_by_key(|race| form_key_sort_key(race.source_race, interner));
    plan.excluded_races
        .sort_by_key(|form_key| form_key_sort_key(*form_key, interner));

    let mut grouped = BTreeMap::<CreatureFamilyKey, Vec<usize>>::new();
    for (index, race) in plan.races.iter().enumerate() {
        grouped.entry(family_key(race)).or_default().push(index);
    }

    let mut family_by_race = HashMap::<FormKey, String>::new();
    for (offset, (key, race_indices)) in grouped.into_iter().enumerate() {
        let family_id = format!("skyrim-creature-family-{:04}", offset + 1);
        let mut family_issues = Vec::new();
        let mut races = Vec::with_capacity(race_indices.len());
        for race_index in race_indices {
            let race = &plan.races[race_index];
            races.push(race.source_race);
            family_by_race.insert(race.source_race, family_id.clone());
            extend_unique(&mut family_issues, race.issues.iter().cloned());
        }
        races.sort_by_key(|race| form_key_sort_key(*race, interner));
        plan.families.push(CreatureFamilyPlan {
            family_id,
            key,
            races,
            issues: family_issues,
        });
    }

    let mut resolver = TemplateResolver::new(&index, interner);
    let mut npc_bodies = Vec::new();
    for npc in index.records_of_signature("NPC_") {
        let resolution = resolver.resolve(npc.form_key);
        let effective_races = sorted_form_keys(resolution.races.iter().copied(), interner);
        let creature_races = effective_races
            .iter()
            .copied()
            .filter(|race| candidate_race_keys.contains(race))
            .collect::<Vec<_>>();

        if creature_races.is_empty() {
            if !resolution.issues.is_empty() {
                plan.readiness_registry.push(CreatureReadinessRegistryEntry {
                    subject: CreaturePlanSubject::Npc(npc.form_key),
                    readiness: CreatureReadiness::Rejected,
                    issues: resolution.issues,
                });
            }
            continue;
        }

        let mut issues = resolution.issues;
        let non_creature_races = effective_races
            .iter()
            .copied()
            .filter(|race| !candidate_race_keys.contains(race))
            .collect::<Vec<_>>();
        if !non_creature_races.is_empty() {
            issues.push(CreatureCatalogIssue::MixedCreatureAndNonCreatureRaces {
                races: effective_races.clone(),
            });
        }

        let mut family_ids = creature_races
            .iter()
            .filter_map(|race| family_by_race.get(race).cloned())
            .collect::<Vec<_>>();
        family_ids.sort();
        family_ids.dedup();
        if family_ids.len() > 1 {
            issues.push(CreatureCatalogIssue::MultipleCreatureFamilies {
                family_ids: family_ids.clone(),
            });
        }
        dedup_issues(&mut issues);

        npc_bodies.push((npc.form_key, resolution.bodies));
        plan.npcs.push(CreatureNpcPlan {
            source_npc: npc.form_key,
            effective_races,
            template_records: sorted_form_keys(resolution.template_records, interner),
            family_ids,
            issues,
        });
    }
    plan.npcs
        .sort_by_key(|npc| form_key_sort_key(npc.source_npc, interner));
    npc_bodies.sort_by_key(|(npc, _)| form_key_sort_key(*npc, interner));
    plan.npc_skins = npc_skin_plans(&plan.races, &npc_bodies, &index, interner);

    for race in &plan.races {
        plan.readiness_registry.push(CreatureReadinessRegistryEntry {
            subject: CreaturePlanSubject::Race(race.source_race),
            readiness: race.readiness(),
            issues: race.issues.clone(),
        });
    }
    for npc in &plan.npcs {
        plan.readiness_registry.push(CreatureReadinessRegistryEntry {
            subject: CreaturePlanSubject::Npc(npc.source_npc),
            readiness: npc.readiness(),
            issues: npc.issues.clone(),
        });
    }
    for family in &plan.families {
        plan.readiness_registry.push(CreatureReadinessRegistryEntry {
            subject: CreaturePlanSubject::Family(family.family_id.clone()),
            readiness: family.readiness(),
            issues: family.issues.clone(),
        });
    }

    plan.summary.candidate_races = plan.races.len();
    plan.summary.record_ready_races = plan
        .races
        .iter()
        .filter(|race| race.readiness() == CreatureReadiness::RecordReady)
        .count();
    plan.summary.rejected_races = plan.summary.candidate_races - plan.summary.record_ready_races;
    plan.summary.family_count = plan.families.len();
    plan.summary.candidate_npcs = plan.npcs.len();
    plan.summary.record_ready_npcs = plan
        .npcs
        .iter()
        .filter(|npc| npc.readiness() == CreatureReadiness::RecordReady)
        .count();
    plan.summary.rejected_npcs = plan.summary.candidate_npcs - plan.summary.record_ready_npcs;
    plan
}

fn build_race_plan(
    race: &Record,
    index: &RecordIndex<'_>,
    interner: &StringInterner,
) -> CreatureRacePlan {
    let project_paths = asset_paths_in_record_order(race, &["MODL"], ".hkx", interner);
    let skeleton_paths = asset_paths_in_record_order(race, &["ANAM"], ".nif", interner);
    let attack_events = string_fields_any(race, &["ATKE", "AttackEvent"], interner);
    let attack_contract = attack_contract(race, interner);
    let skin = first_direct_form_key(race, "WNAM")
        .or_else(|| inferred_skin_for_race(race.form_key, index, interner));
    let body_part_data = first_direct_form_key(race, "GNAM");
    let mut issues = Vec::new();

    if project_paths.is_empty() {
        issues.push(CreatureCatalogIssue::MissingProject);
    }
    if skeleton_paths.is_empty() {
        issues.push(CreatureCatalogIssue::MissingSkeleton);
    }
    if body_part_data.is_none() {
        issues.push(CreatureCatalogIssue::MissingBodyPartData);
    } else if let Some(reference) = body_part_data
        && !index.has_signature(reference, "BPTD")
    {
        issues.push(CreatureCatalogIssue::MissingDependency {
            reference,
            expected_signature: "BPTD",
        });
    }

    let mut armor_addons = Vec::new();
    let mut body_models = Vec::new();
    let mut body_model_parts = Vec::new();
    match skin {
        None => issues.push(CreatureCatalogIssue::MissingRaceSkin),
        Some(skin_key) => match index.get(skin_key) {
            None => issues.push(CreatureCatalogIssue::MissingDependency {
                reference: skin_key,
                expected_signature: "ARMO",
            }),
            Some(skin_record) if skin_record.sig.as_str() != "ARMO" => {
                issues.push(CreatureCatalogIssue::MissingDependency {
                    reference: skin_key,
                    expected_signature: "ARMO",
                });
            }
            Some(skin_record) => {
                let linked_addons = direct_form_keys(skin_record, "MODL");
                if linked_addons.is_empty() {
                    issues.push(CreatureCatalogIssue::MissingArmorAddonLinks { skin: skin_key });
                }
                let mut resolved_addons = Vec::new();
                for armor_addon in &linked_addons {
                    match index.get(*armor_addon) {
                        Some(record) if record.sig.as_str() == "ARMA" => {
                            resolved_addons.push((*armor_addon, record));
                        }
                        _ => issues.push(CreatureCatalogIssue::MissingDependency {
                            reference: *armor_addon,
                            expected_signature: "ARMA",
                        }),
                    }
                }
                let selected = armor_addons_for_race(&resolved_addons, race.form_key);
                if selected.is_empty() && !linked_addons.is_empty() {
                    issues.push(CreatureCatalogIssue::MissingRaceConditionedArmorAddon {
                        skin: skin_key,
                    });
                }
                for (armor_addon, armor_addon_record) in selected {
                    armor_addons.push(armor_addon);
                    let models =
                        asset_paths(armor_addon_record, &["MOD2", "MOD3"], ".nif", interner);
                    if models.is_empty() {
                        issues.push(CreatureCatalogIssue::MissingBodyModel { armor_addon });
                    }
                    body_model_parts.extend(models.iter().cloned().map(|body_nif| {
                        CreatureBodyModelPlan {
                            armor_addon,
                            body_nif,
                        }
                    }));
                    body_models.extend(models);
                }
            }
        },
    }

    sort_form_keys(&mut armor_addons, interner);
    armor_addons.dedup();
    body_models.sort();
    body_models.dedup();
    body_model_parts.sort_by(|left, right| {
        form_key_sort_key(left.armor_addon, interner)
            .cmp(&form_key_sort_key(right.armor_addon, interner))
            .then_with(|| left.body_nif.cmp(&right.body_nif))
    });
    body_model_parts.dedup();

    let attack_data = race_attack_data(race, index, interner, &mut issues);
    let mut attack_spells = Vec::new();
    for attack_data in race
        .fields
        .iter()
        .filter(|field| matches!(field.sig.as_str(), "ATKD" | "AttackData"))
    {
        attack_spells.extend(all_form_keys(&attack_data.value).into_iter().filter(
            |form_key| form_key.local != 0 && index.has_any_signature(*form_key, &["SPEL", "SHOU"]),
        ));
        for raw in embedded_form_ids(&attack_data.value, RACE_ATTACK_SPELL_OFFSET, 0) {
            if raw == 0 {
                continue;
            }
            match index.resolve_embedded_form_id(race.form_key, raw, interner) {
                EmbeddedFormResolution::Resolved(form_key)
                    if index.has_any_signature(form_key, &["SPEL", "SHOU"]) =>
                {
                    attack_spells.push(form_key)
                }
                EmbeddedFormResolution::Resolved(_)
                | EmbeddedFormResolution::Ambiguous(_)
                | EmbeddedFormResolution::Missing => {}
            }
        }
    }
    for spell in race
        .fields
        .iter()
        .filter(|field| field.sig.as_str() == "SPLO")
    {
        attack_spells.extend(
            all_form_keys(&spell.value)
                .into_iter()
                .filter(|form_key| {
                    form_key.local != 0 && index.has_any_signature(*form_key, &["SPEL", "SHOU"])
                }),
        );
        for raw in embedded_form_ids(&spell.value, 0, 0) {
            if raw == 0 {
                continue;
            }
            if let EmbeddedFormResolution::Resolved(form_key) =
                index.resolve_embedded_form_id(race.form_key, raw, interner)
                && index.has_any_signature(form_key, &["SPEL", "SHOU"])
            {
                attack_spells.push(form_key);
            }
        }
    }
    sort_form_keys(&mut attack_spells, interner);
    attack_spells.dedup();
    for attack_type in attack_data.iter().filter_map(|attack| attack.attack_type) {
        if !index.has_any_signature(attack_type, &["KYWD"]) {
            issues.push(CreatureCatalogIssue::MissingDependency {
                reference: attack_type,
                expected_signature: "KYWD",
            });
        }
    }
    dedup_issues(&mut issues);

    CreatureRacePlan {
        source_race: race.form_key,
        source_plugin: interner
            .resolve(race.form_key.plugin)
            .unwrap_or_default()
            .to_string(),
        editor_id: record_editor_id(race, interner),
        skin,
        armor_addons,
        body_models,
        body_model_parts,
        body_part_data,
        project_paths,
        skeleton_paths,
        attack_events,
        attack_contract,
        attack_data,
        attack_spells,
        issues,
    }
}

fn inferred_skin_for_race(
    race: FormKey,
    index: &RecordIndex<'_>,
    interner: &StringInterner,
) -> Option<FormKey> {
    let conditioned_addons = index
        .records_of_signature("ARMA")
        .into_iter()
        .filter(|record| {
            first_direct_form_key(record, "RNAM") == Some(race)
                || direct_form_keys(record, "MODL").contains(&race)
        })
        .map(|record| record.form_key)
        .collect::<HashSet<_>>();
    let mut skins = index
        .records_of_signature("ARMO")
        .into_iter()
        .filter(|record| {
            direct_form_keys(record, "MODL")
                .iter()
                .any(|addon| conditioned_addons.contains(addon))
        })
        .map(|record| record.form_key)
        .collect::<Vec<_>>();
    skins.sort_by_key(|skin| form_key_sort_key(*skin, interner));
    skins.dedup();
    (skins.len() == 1).then_some(skins[0])
}

fn armor_addons_for_race<'a>(addons: &[(FormKey, &'a Record)], race: FormKey) -> Vec<(FormKey, &'a Record)> {
    let mut selected = addons
        .iter()
        .filter(|(_, record)| armor_addon_applies_to_race(record, race))
        .copied()
        .collect::<Vec<_>>();
    if selected.is_empty() {
        // Many Skyrim creature races reach a skin whose addons name only the base race and still render in game, so race
        // conditioning cannot be a requirement. Competing addons declare the same biped slot, so the last declared one is the skin's.
        selected.extend(addons.last().copied());
    }
    selected
}

/// The skins NPCs need beside their RACE's: another `WNAM`, the female model, or alternate textures. An NPC whose template
/// can give it several bodies keeps the RACE's; the engine takes the chosen template's skin with its traits.
fn npc_skin_plans(
    races: &[CreatureRacePlan],
    npc_bodies: &[(FormKey, HashSet<TemplateBody>)],
    index: &RecordIndex<'_>,
    interner: &StringInterner,
) -> Vec<CreatureNpcSkinPlan> {
    let mut plans = BTreeMap::new();
    for race in races {
        for (npc, bodies) in npc_bodies {
            let mut bodies = bodies
                .iter()
                .filter(|body| body.race == race.source_race)
                .filter_map(|body| Some((body.skin.or(race.skin)?, body.female)))
                .collect::<Vec<_>>();
            bodies.sort_by_key(|(skin, female)| (form_key_sort_key(*skin, interner), *female));
            bodies.dedup();
            let [(skin, female)] = bodies.as_slice() else { continue };
            plans
                .entry((form_key_sort_key(race.source_race, interner), form_key_sort_key(*skin, interner), *female))
                .or_insert_with(|| CreatureNpcSkinPlan {
                    source_race: race.source_race,
                    skin: *skin,
                    female: *female,
                    parts: npc_skin_parts(*skin, *female, race.source_race, index, interner),
                    npcs: Vec::new(),
                })
                .npcs
                .push(*npc);
        }
    }
    plans
        .into_values()
        .filter(|plan| {
            let race = races.iter().find(|race| race.source_race == plan.source_race);
            !plan.parts.is_empty()
                && (plan.parts.iter().any(|part| !part.alternate_textures.is_empty())
                    || race.is_none_or(|race| {
                        !plan.parts.iter().map(|part| (part.armor_addon, &part.body_nif)).eq(race.body_model_parts.iter().map(|part| (part.armor_addon, &part.body_nif)))
                    }))
        })
        .collect()
}

fn npc_skin_parts(
    skin: FormKey,
    female: bool,
    race: FormKey,
    index: &RecordIndex<'_>,
    interner: &StringInterner,
) -> Vec<CreatureNpcSkinPart> {
    let Some(skin) = index.get(skin).filter(|record| record.sig.as_str() == "ARMO") else { return Vec::new() };
    let addons = direct_form_keys(skin, "MODL")
        .into_iter()
        .filter_map(|key| Some((key, index.get(key).filter(|record| record.sig.as_str() == "ARMA")?)))
        .collect::<Vec<_>>();
    let mut worn_slots = 0;
    let mut parts = armor_addons_for_race(&addons, race)
        .into_iter()
        .filter_map(|(armor_addon, record)| {
            let (body_nif, slot) = worn_body_model(record, female, interner)?;
            let slots = biped_slots(record);
            if worn_slots & slots != 0 {
                return None;
            }
            worn_slots |= slots;
            Some(CreatureNpcSkinPart { armor_addon, body_nif, alternate_textures: alternate_textures(record, slot, index, interner) })
        })
        .collect::<Vec<_>>();
    parts.sort_by_key(|part| form_key_sort_key(part.armor_addon, interner));
    parts
}

/// Two addons on one slot are not worn together: the first one stays.
fn biped_slots(addon: &Record) -> u32 {
    addon
        .fields
        .iter()
        .find(|field| matches!(field.sig.as_str(), "BODT" | "BOD2"))
        .and_then(|field| match &field.value {
            FieldValue::Bytes(bytes) => bytes.first_chunk().map(|slots| u32::from_le_bytes(*slots)),
            _ => None,
        })
        .unwrap_or(0)
}

/// The model an actor of that sex wears, and the subrecord of its alternate textures.
fn worn_body_model(addon: &Record, female: bool, interner: &StringInterner) -> Option<(String, &'static str)> {
    let mut slots = [("MOD2", "MO2S"), ("MOD3", "MO3S")];
    if female {
        slots.reverse();
    }
    slots.into_iter().find_map(|(model, textures)| Some((asset_paths(addon, &[model], ".nif", interner).into_iter().next()?, textures)))
}

fn alternate_textures(
    addon: &Record,
    slot: &str,
    index: &RecordIndex<'_>,
    interner: &StringInterner,
) -> Vec<CreatureAlternateTexture> {
    let Some(FieldValue::Bytes(rows)) = addon.fields.iter().find(|field| field.sig.as_str() == slot).map(|field| &field.value) else {
        return Vec::new();
    };
    conv_rules_fo76::misc::alternate_textures(rows)
        .into_iter()
        .filter_map(|(_, texture_set, shape_index)| {
            let EmbeddedFormResolution::Resolved(texture_set) = index.resolve_embedded_form_id(addon.form_key, texture_set, interner) else { return None };
            let texture_set = index.get(texture_set).filter(|record| record.sig.as_str() == "TXST")?;
            let textures = TEXTURE_SET_NIF_SLOTS
                .iter()
                .filter_map(|(signature, slot)| Some((*slot, asset_paths(texture_set, &[signature], ".dds", interner).into_iter().next()?)))
                .collect::<Vec<_>>();
            (!textures.is_empty()).then_some(CreatureAlternateTexture { shape_index, textures })
        })
        .collect()
}

fn family_key(race: &CreatureRacePlan) -> CreatureFamilyKey {
    CreatureFamilyKey {
        project_paths: family_strings(&race.project_paths),
        skeleton_paths: family_strings(&race.skeleton_paths),
        body_models: family_strings(&race.body_models),
        attack_contract: race.attack_contract.clone(),
    }
}

fn attack_contract(record: &Record, interner: &StringInterner) -> Vec<String> {
    record
        .fields
        .iter()
        .filter_map(|field| match field.sig.as_str() {
            "ATKD" | "AttackData" => Some(format!(
                "atkd:{}",
                field_value_fingerprint(&field.value, interner)
            )),
            "ATKE" | "AttackEvent" => Some(format!(
                "atke:{}",
                field_value_fingerprint(&field.value, interner)
            )),
            _ => None,
        })
        .collect()
}

fn race_attack_data(
    record: &Record,
    index: &RecordIndex<'_>,
    interner: &StringInterner,
    issues: &mut Vec<CreatureCatalogIssue>,
) -> Vec<CreatureRaceAttackDataPlan> {
    let mut receipts = Vec::new();
    let mut ordinal = 0;
    for (field_index, field) in record.fields.iter().enumerate() {
        if !matches!(field.sig.as_str(), "ATKD" | "AttackData") {
            continue;
        }
        ordinal += 1;
        let event = record
            .fields
            .get(field_index + 1)
            .filter(|event| matches!(event.sig.as_str(), "ATKE" | "AttackEvent"))
            .and_then(|event| match event.value {
                FieldValue::String(value) => interner.resolve(value).map(str::to_string),
                _ => None,
            });
        let Some(event) = event.filter(|event| !event.trim().is_empty()) else {
            issues.push(CreatureCatalogIssue::MalformedRaceAttackData {
                ordinal,
                detail: "ATKD is not followed by a non-empty ATKE string".to_string(),
            });
            continue;
        };
        match parse_race_attack_data(
            record.form_key,
            ordinal,
            event,
            &field.value,
            index,
            interner,
        ) {
            Ok(receipt) => receipts.push(receipt),
            Err(issue) => issues.push(issue),
        }
    }
    receipts
}

fn parse_race_attack_data(
    owner: FormKey,
    ordinal: usize,
    event: String,
    value: &FieldValue,
    index: &RecordIndex<'_>,
    interner: &StringInterner,
) -> Result<CreatureRaceAttackDataPlan, CreatureCatalogIssue> {
    let malformed =
        |detail: String| CreatureCatalogIssue::MalformedRaceAttackData { ordinal, detail };
    let mut receipt = match value {
        FieldValue::Bytes(bytes) if bytes.len() == RACE_ATTACK_DATA_LEN => {
            let word =
                |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
            Ok(CreatureRaceAttackDataPlan {
                ordinal,
                event,
                damage_multiplier_bits: word(0),
                attack_chance_bits: word(4),
                attack_spell: resolve_attack_form_optional(
                    owner,
                    word(RACE_ATTACK_SPELL_OFFSET),
                    index,
                    interner,
                ),
                attack_spell_signature: None,
                attack_spell_delivery: None,
                attack_flags: word(12),
                attack_angle_bits: word(16),
                strike_angle_bits: word(20),
                stagger_bits: word(24),
                attack_type: resolve_attack_form(
                    owner,
                    word(RACE_ATTACK_TYPE_OFFSET),
                    "ATKD.attack_type",
                    index,
                    interner,
                )?,
                attack_type_signature: None,
                knockdown_bits: word(32),
                recovery_time_bits: word(36),
                stamina_multiplier_bits: word(40),
            })
        }
        FieldValue::Bytes(bytes) => Err(malformed(format!(
            "ATKD has {} bytes; expected {RACE_ATTACK_DATA_LEN}",
            bytes.len()
        ))),
        FieldValue::Struct(fields) => Ok(CreatureRaceAttackDataPlan {
            ordinal,
            event,
            damage_multiplier_bits: struct_float_bits(fields, "damage_mult", interner)
                .ok_or_else(|| malformed("ATKD.damage_mult is not a decoded f32".to_string()))?,
            attack_chance_bits: struct_float_bits(fields, "attack_chance", interner)
                .ok_or_else(|| malformed("ATKD.attack_chance is not a decoded f32".to_string()))?,
            attack_spell: struct_form_key(fields, "attack_spell", interner).ok_or_else(|| {
                malformed("ATKD.attack_spell is not a decoded FormKey".to_string())
            })?,
            attack_spell_signature: None,
            attack_spell_delivery: None,
            attack_flags: struct_u32(fields, "attack_flags", interner)
                .ok_or_else(|| malformed("ATKD.attack_flags is not a decoded u32".to_string()))?,
            attack_angle_bits: struct_float_bits(fields, "attack_angle", interner)
                .ok_or_else(|| malformed("ATKD.attack_angle is not a decoded f32".to_string()))?,
            strike_angle_bits: struct_float_bits(fields, "strike_angle", interner)
                .ok_or_else(|| malformed("ATKD.strike_angle is not a decoded f32".to_string()))?,
            stagger_bits: struct_float_bits(fields, "stagger", interner)
                .ok_or_else(|| malformed("ATKD.stagger is not a decoded f32".to_string()))?,
            attack_type: struct_form_key(fields, "attack_type", interner).ok_or_else(|| {
                malformed("ATKD.attack_type is not a decoded FormKey".to_string())
            })?,
            attack_type_signature: None,
            knockdown_bits: struct_float_bits(fields, "knockdown", interner)
                .ok_or_else(|| malformed("ATKD.knockdown is not a decoded f32".to_string()))?,
            recovery_time_bits: struct_float_bits(fields, "recovery_time", interner)
                .ok_or_else(|| malformed("ATKD.recovery_time is not a decoded f32".to_string()))?,
            stamina_multiplier_bits: struct_float_bits(fields, "stamina_mult", interner)
                .ok_or_else(|| malformed("ATKD.stamina_mult is not a decoded f32".to_string()))?,
        }),
        _ => Err(malformed(
            "ATKD is neither bytes nor a decoded struct".to_string(),
        )),
    }?;
    receipt.attack_spell_signature = receipt
        .attack_spell
        .and_then(|form_key| index.get(form_key))
        .map(|record| record.sig.as_str().to_string());
    receipt.attack_spell_delivery = receipt
        .attack_spell
        .and_then(|form_key| index.get(form_key))
        .filter(|record| record.sig.as_str() == "SPEL")
        .and_then(|record| {
            record
                .fields
                .iter()
                .find(|field| field.sig.as_str() == "SPIT")
        })
        .and_then(|field| spell_delivery(&field.value, interner));
    if !matches!(
        receipt.attack_spell_signature.as_deref(),
        Some("SPEL" | "SHOU")
    ) {
        receipt.attack_spell = None;
        receipt.attack_spell_signature = None;
    }
    receipt.attack_type_signature = receipt
        .attack_type
        .and_then(|form_key| index.get(form_key))
        .map(|record| record.sig.as_str().to_string());
    Ok(receipt)
}

fn resolve_attack_form_optional(
    owner: FormKey,
    raw: u32,
    index: &RecordIndex<'_>,
    interner: &StringInterner,
) -> Option<FormKey> {
    if raw == 0 {
        return None;
    }
    match index.resolve_embedded_form_id(owner, raw, interner) {
        EmbeddedFormResolution::Resolved(form_key) => Some(form_key),
        EmbeddedFormResolution::Ambiguous(_) | EmbeddedFormResolution::Missing => None,
    }
}

fn spell_delivery(value: &FieldValue, interner: &StringInterner) -> Option<u32> {
    match value {
        FieldValue::Bytes(bytes) => bytes
            .get(20..24)
            .map(|raw| u32::from_le_bytes(raw.try_into().unwrap())),
        FieldValue::Struct(fields) => fields.iter().find_map(|(name, value)| {
            let name = interner.resolve(*name)?;
            if !["targettype", "target_type", "delivery"]
                .contains(&name.to_ascii_lowercase().as_str())
            {
                return None;
            }
            match value {
                FieldValue::Uint(value) => u32::try_from(*value).ok(),
                FieldValue::Int(value) => u32::try_from(*value).ok(),
                FieldValue::String(value) => match interner.resolve(*value)? {
                    "Self" => Some(0),
                    "Touch" | "Contact" => Some(1),
                    "Aimed" => Some(2),
                    "TargetActor" => Some(3),
                    "TargetLocation" => Some(4),
                    _ => None,
                },
                _ => None,
            }
        }),
        _ => None,
    }
}

fn resolve_attack_form(
    owner: FormKey,
    raw: u32,
    field: &'static str,
    index: &RecordIndex<'_>,
    interner: &StringInterner,
) -> Result<Option<FormKey>, CreatureCatalogIssue> {
    if raw == 0 {
        return Ok(None);
    }
    match index.resolve_embedded_form_id(owner, raw, interner) {
        EmbeddedFormResolution::Resolved(form_key) => Ok(Some(form_key)),
        EmbeddedFormResolution::Ambiguous(candidates) => {
            Err(CreatureCatalogIssue::AmbiguousEmbeddedFormId {
                owner,
                field,
                raw,
                candidates,
            })
        }
        EmbeddedFormResolution::Missing => {
            Err(CreatureCatalogIssue::UnresolvedEmbeddedFormId { owner, field, raw })
        }
    }
}

fn struct_value<'a>(
    fields: &'a [(conv_legacy_model::sym::Sym, FieldValue)],
    name: &str,
    interner: &StringInterner,
) -> Option<&'a FieldValue> {
    fields
        .iter()
        .find(|(field, _)| interner.resolve(*field) == Some(name))
        .map(|(_, value)| value)
}

fn struct_float_bits(
    fields: &[(conv_legacy_model::sym::Sym, FieldValue)],
    name: &str,
    interner: &StringInterner,
) -> Option<u32> {
    match struct_value(fields, name, interner)? {
        FieldValue::Float(value) => Some(value.to_bits()),
        _ => None,
    }
}

fn struct_u32(
    fields: &[(conv_legacy_model::sym::Sym, FieldValue)],
    name: &str,
    interner: &StringInterner,
) -> Option<u32> {
    match struct_value(fields, name, interner)? {
        FieldValue::Uint(value) => u32::try_from(*value).ok(),
        FieldValue::Int(value) => u32::try_from(*value).ok(),
        _ => None,
    }
}

fn struct_form_key(
    fields: &[(conv_legacy_model::sym::Sym, FieldValue)],
    name: &str,
    interner: &StringInterner,
) -> Option<Option<FormKey>> {
    match struct_value(fields, name, interner)? {
        FieldValue::FormKey(form_key) => Some((form_key.local != 0).then_some(*form_key)),
        FieldValue::Uint(0) | FieldValue::Int(0) | FieldValue::None => Some(None),
        _ => None,
    }
}

fn field_value_fingerprint(value: &FieldValue, interner: &StringInterner) -> String {
    match value {
        FieldValue::None => "none".to_string(),
        FieldValue::Bool(value) => format!("bool:{value}"),
        FieldValue::Int(value) => format!("int:{value}"),
        FieldValue::Uint(value) => format!("uint:{value}"),
        FieldValue::Float(value) => format!("float:{:08x}", value.to_bits()),
        FieldValue::String(value) => format!(
            "string:{}",
            interner
                .resolve(*value)
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        ),
        FieldValue::Bytes(value) => format!("bytes:{}", hex::encode(value)),
        FieldValue::FormKey(value) => {
            let (plugin, local) = form_key_sort_key(*value, interner);
            format!("form:{plugin}:{local:06x}")
        }
        FieldValue::List(values) => format!(
            "list:[{}]",
            values
                .iter()
                .map(|value| field_value_fingerprint(value, interner))
                .collect::<Vec<_>>()
                .join(",")
        ),
        FieldValue::Struct(fields) => format!(
            "struct:{{{}}}",
            fields
                .iter()
                .map(|(name, value)| format!(
                    "{}={}",
                    interner
                        .resolve(*name)
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                    field_value_fingerprint(value, interner)
                ))
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

fn family_strings(values: &[String]) -> Vec<String> {
    let mut values = values
        .iter()
        .map(|value| value.trim().to_ascii_lowercase())
        .collect::<Vec<_>>();
    values.sort();
    values.dedup();
    values
}

struct RecordIndex<'a> {
    winners: HashMap<FormKey, &'a Record>,
    keys_by_local: HashMap<u32, Vec<FormKey>>,
    ordered_keys: Vec<FormKey>,
}

impl<'a> RecordIndex<'a> {
    fn new(records: &'a [Record], interner: &StringInterner) -> Self {
        let mut winners = HashMap::new();
        for record in records {
            winners.insert(record.form_key, record);
        }
        let mut keys_by_local = HashMap::<u32, Vec<FormKey>>::new();
        for form_key in winners.keys().copied() {
            keys_by_local
                .entry(form_key.local)
                .or_default()
                .push(form_key);
        }
        for form_keys in keys_by_local.values_mut() {
            sort_form_keys(form_keys, interner);
        }
        let ordered_keys = sorted_form_keys(winners.keys().copied(), interner);
        Self {
            winners,
            keys_by_local,
            ordered_keys,
        }
    }

    fn get(&self, form_key: FormKey) -> Option<&'a Record> {
        self.winners.get(&form_key).copied()
    }

    fn records_of_signature(&self, signature: &str) -> Vec<&'a Record> {
        self.ordered_keys
            .iter()
            .filter_map(|form_key| self.get(*form_key))
            .filter(|record| record.sig.as_str() == signature)
            .collect()
    }

    fn has_signature(&self, form_key: FormKey, signature: &str) -> bool {
        self.get(form_key)
            .is_some_and(|record| record.sig.as_str() == signature)
    }

    fn has_any_signature(&self, form_key: FormKey, signatures: &[&str]) -> bool {
        self.get(form_key)
            .is_some_and(|record| signatures.contains(&record.sig.as_str()))
    }

    fn is_actor_type_npc(&self, race: &Record, interner: &StringInterner) -> bool {
        direct_form_keys(race, "KWDA").into_iter().any(|keyword| {
            keyword.local == ACTOR_TYPE_NPC_LOCAL
                || self.get(keyword).is_some_and(|record| {
                    record_editor_id(record, interner)
                        .is_some_and(|editor_id| editor_id.eq_ignore_ascii_case("ActorTypeNPC"))
                })
        })
    }

    fn resolve_embedded_form_id(
        &self,
        owner: FormKey,
        raw: u32,
        interner: &StringInterner,
    ) -> EmbeddedFormResolution {
        let local = raw & 0x00FF_FFFF;
        let exact_owner = FormKey {
            local,
            plugin: owner.plugin,
        };
        if self.winners.contains_key(&exact_owner) {
            return EmbeddedFormResolution::Resolved(exact_owner);
        }
        let Some(candidates) = self.keys_by_local.get(&local) else {
            return EmbeddedFormResolution::Missing;
        };
        if candidates.len() == 1 {
            EmbeddedFormResolution::Resolved(candidates[0])
        } else {
            EmbeddedFormResolution::Ambiguous(sorted_form_keys(
                candidates.iter().copied(),
                interner,
            ))
        }
    }
}

enum EmbeddedFormResolution {
    Resolved(FormKey),
    Ambiguous(Vec<FormKey>),
    Missing,
}

#[derive(Clone, Default)]
struct TemplateResolution {
    races: HashSet<FormKey>,
    template_records: HashSet<FormKey>,
    bodies: HashSet<TemplateBody>,
    issues: Vec<CreatureCatalogIssue>,
}

/// What an NPC's traits decide about its body.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TemplateBody {
    race: FormKey,
    skin: Option<FormKey>,
    female: bool,
}

struct TemplateResolver<'a, 'b> {
    index: &'a RecordIndex<'a>,
    interner: &'b StringInterner,
    memo: HashMap<FormKey, TemplateResolution>,
    stack: Vec<FormKey>,
}

impl<'a, 'b> TemplateResolver<'a, 'b> {
    fn new(index: &'a RecordIndex<'a>, interner: &'b StringInterner) -> Self {
        Self {
            index,
            interner,
            memo: HashMap::new(),
            stack: Vec::new(),
        }
    }

    fn resolve(&mut self, form_key: FormKey) -> TemplateResolution {
        if let Some(resolution) = self.memo.get(&form_key) {
            return resolution.clone();
        }
        if let Some(cycle_start) = self.stack.iter().position(|node| *node == form_key) {
            let mut nodes = self.stack[cycle_start..].to_vec();
            nodes.push(form_key);
            return TemplateResolution {
                issues: vec![CreatureCatalogIssue::TemplateCycle { nodes }],
                ..Default::default()
            };
        }

        self.stack.push(form_key);
        let resolution = match self.index.get(form_key) {
            None => TemplateResolution {
                issues: vec![CreatureCatalogIssue::UnresolvedTemplateTarget {
                    source: self.stack.iter().rev().nth(1).copied().unwrap_or(form_key),
                    target: form_key,
                }],
                ..Default::default()
            },
            Some(record) if record.sig.as_str() == "NPC_" => self.resolve_npc(record),
            Some(record) if record.sig.as_str() == "LVLN" => self.resolve_leveled_list(record),
            Some(record) => TemplateResolution {
                issues: vec![CreatureCatalogIssue::UnsupportedTemplateTarget {
                    target: form_key,
                    signature: record.sig.as_str().to_string(),
                }],
                ..Default::default()
            },
        };
        self.stack.pop();
        self.memo.insert(form_key, resolution.clone());
        resolution
    }

    fn resolve_npc(&mut self, npc: &Record) -> TemplateResolution {
        let mut resolution = TemplateResolution::default();
        resolution.template_records.insert(npc.form_key);
        if !npc_uses_traits(npc) {
            match first_direct_form_key(npc, "RNAM") {
                Some(race) => {
                    resolution.races.insert(race);
                    resolution.bodies.insert(TemplateBody { race, skin: first_direct_form_key(npc, "WNAM"), female: npc_is_female(npc) });
                }
                None => resolution
                    .issues
                    .push(CreatureCatalogIssue::MissingDirectRace),
            }
            return resolution;
        }

        let Some(template) = first_direct_form_key(npc, "TPLT") else {
            resolution
                .issues
                .push(CreatureCatalogIssue::MissingTemplateTarget);
            return resolution;
        };
        merge_resolution(&mut resolution, self.resolve(template));
        resolution
    }

    fn resolve_leveled_list(&mut self, leveled_list: &Record) -> TemplateResolution {
        let mut resolution = TemplateResolution::default();
        resolution.template_records.insert(leveled_list.form_key);
        let mut targets = Vec::new();
        for field in leveled_list
            .fields
            .iter()
            .filter(|field| field.sig.as_str() == "LVLO")
        {
            let direct = all_form_keys(&field.value);
            if !direct.is_empty() {
                targets.extend(direct);
                continue;
            }
            for raw in embedded_form_ids(&field.value, LVLN_REFERENCE_OFFSET, LVLN_ROW_SIZE) {
                if raw == 0 {
                    continue;
                }
                match self
                    .index
                    .resolve_embedded_form_id(leveled_list.form_key, raw, self.interner)
                {
                    EmbeddedFormResolution::Resolved(target) => targets.push(target),
                    EmbeddedFormResolution::Ambiguous(candidates) => {
                        resolution
                            .issues
                            .push(CreatureCatalogIssue::AmbiguousEmbeddedFormId {
                                owner: leveled_list.form_key,
                                field: "LVLO.npc",
                                raw,
                                candidates,
                            });
                    }
                    EmbeddedFormResolution::Missing => {
                        resolution
                            .issues
                            .push(CreatureCatalogIssue::UnresolvedEmbeddedFormId {
                                owner: leveled_list.form_key,
                                field: "LVLO.npc",
                                raw,
                            });
                    }
                }
            }
        }
        sort_form_keys(&mut targets, self.interner);
        targets.dedup();
        if targets.is_empty() {
            resolution
                .issues
                .push(CreatureCatalogIssue::EmptyLeveledTemplate {
                    leveled_list: leveled_list.form_key,
                });
            return resolution;
        }
        for target in targets {
            merge_resolution(&mut resolution, self.resolve(target));
        }
        resolution
    }
}

fn merge_resolution(into: &mut TemplateResolution, from: TemplateResolution) {
    into.races.extend(from.races);
    into.template_records.extend(from.template_records);
    into.bodies.extend(from.bodies);
    extend_unique(&mut into.issues, from.issues);
}

fn npc_uses_traits(npc: &Record) -> bool {
    npc.fields
        .iter()
        .find(|field| field.sig.as_str() == "ACBS")
        .and_then(|field| match &field.value {
            FieldValue::Bytes(bytes) if bytes.len() >= NPC_ACBS_TEMPLATE_FLAGS_OFFSET + 2 => {
                Some(u16::from_le_bytes([
                    bytes[NPC_ACBS_TEMPLATE_FLAGS_OFFSET],
                    bytes[NPC_ACBS_TEMPLATE_FLAGS_OFFSET + 1],
                ]))
            }
            _ => None,
        })
        .is_some_and(|flags| flags & TEMPLATE_FLAG_USE_TRAITS != 0)
}

fn npc_is_female(npc: &Record) -> bool {
    npc.fields
        .iter()
        .find(|field| field.sig.as_str() == "ACBS")
        .is_some_and(|field| matches!(&field.value, FieldValue::Bytes(bytes) if bytes.first().is_some_and(|flags| flags & 1 != 0)))
}

fn is_curated_exclusion(record: &Record, interner: &StringInterner) -> bool {
    record_editor_id(record, interner).is_some_and(|editor_id| {
        let editor_id = editor_id.to_ascii_lowercase();
        CURATED_NON_CREATURE_RACES.contains(&editor_id.as_str())
            || CURATED_TEST_RACES.contains(&editor_id.as_str())
    })
}

fn record_editor_id(record: &Record, interner: &StringInterner) -> Option<String> {
    record
        .eid
        .and_then(|editor_id| interner.resolve(editor_id))
        .map(str::to_string)
}

fn first_direct_form_key(record: &Record, signature: &str) -> Option<FormKey> {
    direct_form_keys(record, signature).into_iter().next()
}

fn armor_addon_applies_to_race(armor_addon: &Record, race: FormKey) -> bool {
    first_direct_form_key(armor_addon, "RNAM") == Some(race)
        || direct_form_keys(armor_addon, "MODL").contains(&race)
}

fn direct_form_keys(record: &Record, signature: &str) -> Vec<FormKey> {
    let mut form_keys = record
        .fields
        .iter()
        .filter(|field| field.sig.as_str() == signature)
        .flat_map(|field| all_form_keys(&field.value))
        .filter(|form_key| form_key.local != 0)
        .collect::<Vec<_>>();
    let mut seen = HashSet::new();
    form_keys.retain(|form_key| seen.insert(*form_key));
    form_keys
}

fn asset_paths(
    record: &Record,
    signatures: &[&str],
    extension: &str,
    interner: &StringInterner,
) -> Vec<String> {
    let mut paths = record
        .fields
        .iter()
        .filter(|field| signatures.contains(&field.sig.as_str()))
        .filter_map(|field| match field.value {
            FieldValue::String(value) => interner.resolve(value),
            _ => None,
        })
        .filter(|value| value.trim().to_ascii_lowercase().ends_with(extension))
        .map(canonical_asset_path)
        .collect::<Vec<_>>();
    paths.sort_by_key(|path| path.to_ascii_lowercase());
    paths.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    paths
}

fn asset_paths_in_record_order(
    record: &Record,
    signatures: &[&str],
    extension: &str,
    interner: &StringInterner,
) -> Vec<String> {
    let mut seen = HashSet::new();
    record
        .fields
        .iter()
        .filter(|field| signatures.contains(&field.sig.as_str()))
        .filter_map(|field| match field.value {
            FieldValue::String(value) => interner.resolve(value),
            _ => None,
        })
        .filter(|value| value.trim().to_ascii_lowercase().ends_with(extension))
        .map(canonical_asset_path)
        .filter(|path| seen.insert(path.to_ascii_lowercase()))
        .collect()
}

fn string_fields_any(
    record: &Record,
    signatures: &[&str],
    interner: &StringInterner,
) -> Vec<String> {
    let mut values = record
        .fields
        .iter()
        .filter(|field| signatures.contains(&field.sig.as_str()))
        .filter_map(|field| match field.value {
            FieldValue::String(value) => interner.resolve(value).map(str::to_string),
            _ => None,
        })
        .collect::<Vec<_>>();
    values.sort_by_key(|value| value.to_ascii_lowercase());
    values.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    values
}

fn canonical_asset_path(value: &str) -> String {
    value.trim().replace('/', "\\")
}

fn embedded_form_ids(value: &FieldValue, offset: usize, stride: usize) -> Vec<u32> {
    match value {
        FieldValue::FormKey(form_key) => vec![form_key.local],
        FieldValue::List(values) => values
            .iter()
            .flat_map(|value| embedded_form_ids(value, offset, stride))
            .collect(),
        FieldValue::Struct(fields) => fields
            .iter()
            .flat_map(|(_, value)| embedded_form_ids(value, offset, stride))
            .collect(),
        FieldValue::Bytes(bytes) => {
            if stride == 0 {
                return (bytes.len() >= offset + 4)
                    .then(|| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()))
                    .into_iter()
                    .collect();
            }
            let stride = stride.max(offset + 4);
            bytes
                .chunks(stride)
                .filter(|chunk| chunk.len() >= offset + 4)
                .map(|chunk| u32::from_le_bytes(chunk[offset..offset + 4].try_into().unwrap()))
                .collect()
        }
        _ => Vec::new(),
    }
}

fn sort_form_keys(form_keys: &mut [FormKey], interner: &StringInterner) {
    form_keys.sort_by_key(|form_key| form_key_sort_key(*form_key, interner));
}

fn sorted_form_keys(
    form_keys: impl IntoIterator<Item = FormKey>,
    interner: &StringInterner,
) -> Vec<FormKey> {
    let mut form_keys = form_keys.into_iter().collect::<Vec<_>>();
    sort_form_keys(&mut form_keys, interner);
    form_keys.dedup();
    form_keys
}

fn extend_unique<T: PartialEq>(output: &mut Vec<T>, values: impl IntoIterator<Item = T>) {
    for value in values {
        if !output.contains(&value) {
            output.push(value);
        }
    }
}

fn dedup_issues(issues: &mut Vec<CreatureCatalogIssue>) {
    let mut deduped = Vec::with_capacity(issues.len());
    extend_unique(&mut deduped, issues.drain(..));
    *issues = deduped;
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::{SigCode, SubrecordSig};
    use conv_legacy_model::record::{FieldEntry, Record};
    use smallvec::SmallVec;

    fn form_key(interner: &StringInterner, local: u32) -> FormKey {
        FormKey {
            local,
            plugin: interner.intern("CreatureCatalog.esm"),
        }
    }

    fn record(interner: &StringInterner, signature: &str, local: u32, eid: &str) -> Record {
        let mut record = Record::new(
            SigCode::from_str(signature).unwrap(),
            form_key(interner, local),
        );
        record.eid = Some(interner.intern(eid));
        record
    }

    fn push(record: &mut Record, signature: &str, value: FieldValue) {
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str(signature).unwrap(),
            value,
        });
    }

    fn push_form(record: &mut Record, signature: &str, form_key: FormKey) {
        push(record, signature, FieldValue::FormKey(form_key));
    }

    fn push_string(record: &mut Record, signature: &str, value: &str, interner: &StringInterner) {
        push(
            record,
            signature,
            FieldValue::String(interner.intern(value)),
        );
    }

    fn acbs(use_traits: bool) -> FieldValue {
        let mut bytes = vec![0u8; 24];
        if use_traits {
            bytes[NPC_ACBS_TEMPLATE_FLAGS_OFFSET..NPC_ACBS_TEMPLATE_FLAGS_OFFSET + 2]
                .copy_from_slice(&TEMPLATE_FLAG_USE_TRAITS.to_le_bytes());
        }
        FieldValue::Bytes(SmallVec::from_vec(bytes))
    }

    fn lvlo(target: FormKey) -> FieldValue {
        let mut bytes = vec![0u8; LVLN_ROW_SIZE];
        bytes[LVLN_REFERENCE_OFFSET..LVLN_REFERENCE_OFFSET + 4]
            .copy_from_slice(&target.local.to_le_bytes());
        FieldValue::Bytes(SmallVec::from_vec(bytes))
    }

    fn complete_race_records(
        interner: &StringInterner,
        base: u32,
        race_eid: &str,
        project: &str,
    ) -> Vec<Record> {
        let race_key = form_key(interner, base);
        let skin_key = form_key(interner, base + 1);
        let addon_key = form_key(interner, base + 2);
        let body_part_key = form_key(interner, base + 3);

        let mut race = record(interner, "RACE", base, race_eid);
        push_form(&mut race, "WNAM", skin_key);
        push_form(&mut race, "GNAM", body_part_key);
        push_string(&mut race, "ANAM", "Actors\\Test\\Skeleton.nif", interner);
        push_string(&mut race, "MODL", project, interner);
        push_string(&mut race, "ATKE", "attackStart_Attack1", interner);

        let mut skin = record(interner, "ARMO", base + 1, "Skin");
        push_form(&mut skin, "MODL", addon_key);
        let mut addon = record(interner, "ARMA", base + 2, "Addon");
        push_form(&mut addon, "RNAM", race_key);
        push_string(
            &mut addon,
            "MOD2",
            "Actors\\Test\\Character Assets\\Body.nif",
            interner,
        );
        let body_part = record(interner, "BPTD", base + 3, "BodyPartData");
        vec![race, skin, addon, body_part]
    }

    #[test]
    fn race_project_paths_and_spells_join_attack_dependencies() {
        {
            let interner = StringInterner::new();
            let mut records = complete_race_records(
                &interner,
                0x680,
                "DualProjectRace",
                "Actors\\Primary\\PrimaryProject.hkx",
            );
            push_string(
                &mut records[0],
                "MODL",
                "Actors\\Alternate\\AlternateProject.hkx",
                &interner,
            );

            let plan = build_creature_corpus_plan(&records, &interner);

            assert_eq!(
                plan.races[0].project_paths,
                vec![
                    "Actors\\Primary\\PrimaryProject.hkx",
                    "Actors\\Alternate\\AlternateProject.hkx"
                ]
            );
        }
        {
            let interner = StringInterner::new();
            let mut records = complete_race_records(
                &interner,
                0x690,
                "SpellCreatureRace",
                "Actors\\SpellCreature\\SpellCreatureProject.hkx",
            );
            let spell = record(&interner, "SPEL", 0x699, "SpellCreatureAttack");
            push_form(&mut records[0], "SPLO", spell.form_key);
            records.push(spell);

            let plan = build_creature_corpus_plan(&records, &interner);

            assert_eq!(
                plan.races[0].attack_spells,
                vec![form_key(&interner, 0x699)]
            );
        }
    }

    #[test]
    fn attack_data_receipt_preserves_words_and_types_nonadjacent_events() {
        {
            let interner = StringInterner::new();
            let owner = form_key(&interner, 0x700);
            let spell = record(&interner, "SHOU", 0x701, "VoiceAttack");
            let attack_type = record(&interner, "KYWD", 0x702, "BiteAttack");
            let records = vec![spell, attack_type];
            let index = RecordIndex::new(&records, &interner);
            let words = [
                1.25_f32.to_bits(),
                0.75_f32.to_bits(),
                0x701,
                0xA5A5_0001,
                45.0_f32.to_bits(),
                30.0_f32.to_bits(),
                0.5_f32.to_bits(),
                0x702,
                0.25_f32.to_bits(),
                1.5_f32.to_bits(),
                2.0_f32.to_bits(),
            ];
            let bytes = words
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect::<SmallVec<[u8; 32]>>();
            let receipt = parse_race_attack_data(
                owner,
                3,
                "attackStart_Bite".to_string(),
                &FieldValue::Bytes(bytes),
                &index,
                &interner,
            )
            .unwrap();

            assert_eq!(receipt.ordinal, 3);
            assert_eq!(receipt.event, "attackStart_Bite");
            assert_eq!(receipt.damage_multiplier_bits, words[0]);
            assert_eq!(receipt.attack_chance_bits, words[1]);
            assert_eq!(receipt.attack_spell, Some(form_key(&interner, 0x701)));
            assert_eq!(receipt.attack_spell_signature.as_deref(), Some("SHOU"));
            assert_eq!(receipt.attack_flags, words[3]);
            assert_eq!(receipt.attack_angle_bits, words[4]);
            assert_eq!(receipt.strike_angle_bits, words[5]);
            assert_eq!(receipt.stagger_bits, words[6]);
            assert_eq!(receipt.attack_type, Some(form_key(&interner, 0x702)));
            assert_eq!(receipt.attack_type_signature.as_deref(), Some("KYWD"));
            assert_eq!(receipt.knockdown_bits, words[8]);
            assert_eq!(receipt.recovery_time_bits, words[9]);
            assert_eq!(receipt.stamina_multiplier_bits, words[10]);
        }
        {
            let interner = StringInterner::new();
            let mut records = complete_race_records(
                &interner,
                0x710,
                "WolfRace",
                "Actors\\Canine\\WolfProject.hkx",
            );
            let mut attack = vec![0_u8; RACE_ATTACK_DATA_LEN];
            attack[0..4].copy_from_slice(&1.0_f32.to_le_bytes());
            records[0].fields.insert(
                3,
                FieldEntry {
                    sig: SubrecordSig::from_str("ATKD").unwrap(),
                    value: FieldValue::Bytes(SmallVec::from_vec(attack)),
                },
            );

            let plan = build_creature_corpus_plan(&records, &interner);
            assert!(plan.races[0].issues.iter().any(|issue| matches!(
                issue,
                CreatureCatalogIssue::MalformedRaceAttackData { ordinal: 1, detail }
                    if detail.contains("not followed")
            )));
        }
    }

    #[test]
    fn classifier_exclusions_and_grouping_are_deterministic() {
        {
            let interner = StringInterner::new();
            let actor_type_npc = form_key(&interner, ACTOR_TYPE_NPC_LOCAL);
            let mut keyword = record(&interner, "KYWD", ACTOR_TYPE_NPC_LOCAL, "ActorTypeNPC");
            keyword.form_key = actor_type_npc;

            let mut humanoid = record(&interner, "RACE", 0x100, "NordRace");
            push(
                &mut humanoid,
                "KWDA",
                FieldValue::List(vec![FieldValue::FormKey(actor_type_npc)]),
            );
            push_string(
                &mut humanoid,
                "ANAM",
                "Actors\\Character\\Skeleton.nif",
                &interner,
            );
            push_string(
                &mut humanoid,
                "MODL",
                "Actors\\Character\\DefaultMale.hkx",
                &interner,
            );
            let special = record(&interner, "RACE", 0x200, "DefaultRace");
            let mut records = vec![keyword, humanoid, special];
            records.extend(complete_race_records(
                &interner,
                0x300,
                "DwarvenSpiderRace",
                "Actors\\DwarvenSpider\\DwarvenSpiderProject.hkx",
            ));

            let plan = build_creature_corpus_plan(&records, &interner);
            assert_eq!(plan.summary.total_race_records, 3);
            assert_eq!(plan.summary.actor_type_npc_races, 1);
            assert_eq!(plan.summary.curated_exclusions, 1);
            assert_eq!(plan.summary.candidate_races, 1);
            assert_eq!(
                plan.races[0].editor_id.as_deref(),
                Some("DwarvenSpiderRace")
            );
        }
        {
            let interner = StringInterner::new();
            let mut records = complete_race_records(
                &interner,
                0x700,
                "WolfRace",
                "Actors\\Canine\\WolfProject.hkx",
            );
            records.extend(complete_race_records(
                &interner,
                0x800,
                "WolfSpiritRace",
                "Actors\\Canine\\WolfProject.hkx",
            ));
            let forward = build_creature_corpus_plan(&records, &interner);
            records.reverse();
            let reversed = build_creature_corpus_plan(&records, &interner);
            assert_eq!(forward.families, reversed.families);
            assert_eq!(forward.families.len(), 1);
            assert_eq!(forward.families[0].races.len(), 2);
        }
    }

    #[test]
    fn skin_closure_selects_race_conditioned_third_person_addons() {
        {
            let interner = StringInterner::new();
            let mut records = complete_race_records(
                &interner,
                0x400,
                "WolfRace",
                "Actors\\Canine\\WolfProject.hkx",
            );
            let unrelated_key = form_key(&interner, 0x410);
            let unrelated_race = form_key(&interner, 0x411);
            push_form(&mut records[1], "MODL", unrelated_key);
            let mut unrelated = record(&interner, "ARMA", 0x410, "UnrelatedAddon");
            push_form(&mut unrelated, "RNAM", unrelated_race);
            push_string(
                &mut unrelated,
                "MOD2",
                "Actors\\Wrong\\Wrong.nif",
                &interner,
            );
            records.push(unrelated);

            let plan = build_creature_corpus_plan(&records, &interner);
            assert_eq!(plan.races[0].armor_addons, vec![form_key(&interner, 0x402)]);
            assert_eq!(
                plan.races[0].body_models,
                vec!["Actors\\Test\\Character Assets\\Body.nif"]
            );
        }
        {
            let interner = StringInterner::new();
            let mut records = complete_race_records(
                &interner,
                0x440,
                "WolfRace",
                "Actors\\Canine\\WolfProject.hkx",
            );
            let race = form_key(&interner, 0x440);
            records[2]
                .fields
                .retain(|field| field.sig.as_str() != "RNAM");
            push_form(&mut records[2], "RNAM", form_key(&interner, 0x450));
            push_form(&mut records[2], "MODL", race);

            let plan = build_creature_corpus_plan(&records, &interner);

            assert_eq!(plan.races[0].armor_addons, vec![form_key(&interner, 0x442)]);
            assert_eq!(
                plan.races[0].body_models,
                vec!["Actors\\Test\\Character Assets\\Body.nif"]
            );
        }
        {
            let interner = StringInterner::new();
            let mut records = complete_race_records(
                &interner,
                0x460,
                "MG07DogRace",
                "Actors\\Canine\\DogProject.hkx",
            );
            records[2]
                .fields
                .retain(|field| field.sig.as_str() != "RNAM");
            push_form(&mut records[2], "RNAM", form_key(&interner, 0x470));

            let plan = build_creature_corpus_plan(&records, &interner);

            assert_eq!(plan.races[0].armor_addons, vec![form_key(&interner, 0x462)]);
            assert_eq!(
                plan.races[0].body_models,
                vec!["Actors\\Test\\Character Assets\\Body.nif"]
            );
            assert_eq!(plan.races[0].issues, Vec::new());
        }
        {
            let interner = StringInterner::new();
            let mut records = complete_race_records(
                &interner,
                0x480,
                "DLC1_BF_ChaurusRace",
                "Actors\\Chaurus\\ChaurusProject.hkx",
            );
            records[2]
                .fields
                .retain(|field| field.sig.as_str() != "RNAM");
            push_form(&mut records[2], "RNAM", form_key(&interner, 0x490));

            let leftover_key = form_key(&interner, 0x491);
            records[1]
                .fields
                .retain(|field| field.sig.as_str() != "MODL");
            push_form(&mut records[1], "MODL", leftover_key);
            push_form(&mut records[1], "MODL", form_key(&interner, 0x482));
            let mut leftover = record(&interner, "ARMA", 0x491, "NakedCowAA");
            push_form(&mut leftover, "RNAM", form_key(&interner, 0x492));
            push_string(
                &mut leftover,
                "MOD2",
                "Actors\\Cow\\Character Assets\\HighlandCow.nif",
                &interner,
            );
            records.push(leftover);

            let plan = build_creature_corpus_plan(&records, &interner);

            assert_eq!(plan.races[0].armor_addons, vec![form_key(&interner, 0x482)]);
            assert_eq!(
                plan.races[0].body_models,
                vec!["Actors\\Test\\Character Assets\\Body.nif"]
            );
            assert_eq!(plan.races[0].issues, Vec::new());
        }
        {
            let interner = StringInterner::new();
            let mut records = complete_race_records(
                &interner,
                0x420,
                "WerewolfRace",
                "Actors\\WerewolfBeast\\WerewolfBeastProject.hkx",
            );
            push_string(
                &mut records[2],
                "MOD3",
                "Actors\\WerewolfBeast\\Character Assets\\FemaleBodyWerewolf_1.nif",
                &interner,
            );
            push_string(
                &mut records[2],
                "MOD4",
                "Actors\\Character\\Character Assets\\1stPersonMaleBody_1.nif",
                &interner,
            );
            push_string(
                &mut records[2],
                "MOD5",
                "Actors\\Character\\Character Assets\\1stPersonFemaleBody_1.nif",
                &interner,
            );

            let plan = build_creature_corpus_plan(&records, &interner);

            assert_eq!(
                plan.races[0].body_models,
                vec![
                    "Actors\\Test\\Character Assets\\Body.nif",
                    "Actors\\WerewolfBeast\\Character Assets\\FemaleBodyWerewolf_1.nif",
                ]
            );
            assert!(
                plan.races[0]
                    .body_models
                    .iter()
                    .all(|path| !path.to_ascii_lowercase().contains("1stperson"))
            );
        }
    }

    #[test]
    fn traits_templates_expand_leveled_lists_and_type_cycles() {
        {
            let interner = StringInterner::new();
            let mut records = complete_race_records(
                &interner,
                0x500,
                "DwarvenCenturionRace",
                "Actors\\DwarvenCenturion\\CenturionProject.hkx",
            );
            let race_key = form_key(&interner, 0x500);
            let leaf_key = form_key(&interner, 0x510);
            let list_key = form_key(&interner, 0x511);
            let root_key = form_key(&interner, 0x512);

            let mut leaf = record(&interner, "NPC_", 0x510, "CenturionTemplate");
            push(&mut leaf, "ACBS", acbs(false));
            push_form(&mut leaf, "RNAM", race_key);
            let mut list = record(&interner, "LVLN", 0x511, "LCharCenturion");
            push(&mut list, "LVLO", lvlo(leaf_key));
            let mut root = record(&interner, "NPC_", 0x512, "LvlCenturionAmbush");
            push(&mut root, "ACBS", acbs(true));
            push_form(&mut root, "TPLT", list_key);
            push_form(&mut root, "RNAM", form_key(&interner, 0x999));
            records.extend([leaf, list, root]);

            let plan = build_creature_corpus_plan(&records, &interner);
            let root = plan
                .npcs
                .iter()
                .find(|npc| npc.source_npc == root_key)
                .unwrap();
            assert_eq!(root.effective_races, vec![race_key]);
            assert!(root.template_records.contains(&list_key));
            assert!(root.template_records.contains(&leaf_key));
            assert_eq!(root.readiness(), CreatureReadiness::RecordReady);
        }
        {
            let interner = StringInterner::new();
            let first_key = form_key(&interner, 0x600);
            let second_key = form_key(&interner, 0x601);
            let mut first = record(&interner, "NPC_", 0x600, "CycleA");
            push(&mut first, "ACBS", acbs(true));
            push_form(&mut first, "TPLT", second_key);
            let mut second = record(&interner, "NPC_", 0x601, "CycleB");
            push(&mut second, "ACBS", acbs(true));
            push_form(&mut second, "TPLT", first_key);

            let plan = build_creature_corpus_plan(&[first, second], &interner);
            assert!(plan.readiness_registry.iter().any(|entry| {
                matches!(entry.subject, CreaturePlanSubject::Npc(key) if key == first_key)
                    && entry
                        .issues
                        .iter()
                        .any(|issue| matches!(issue, CreatureCatalogIssue::TemplateCycle { .. }))
            }));
        }
    }

    #[test]
    fn npcs_keep_the_body_their_race_does_not_give() {
        let interner = StringInterner::new();
        let key = |local| form_key(&interner, local);
        let mut records = complete_race_records(&interner, 0x800, "FoxRace", "Actors\\Canine\\WolfProject.hkx");
        push_string(&mut records[2], "MOD3", "Actors\\Test\\Character Assets\\Vixen.nif", &interner);
        let skin = |local, addon| {
            let mut skin = record(&interner, "ARMO", local, "Skin");
            push_form(&mut skin, "MODL", key(addon));
            skin
        };
        let addon = |local, race, model: &str| {
            let mut addon = record(&interner, "ARMA", local, "Addon");
            push_form(&mut addon, "RNAM", key(race));
            push_string(&mut addon, "MOD2", model, &interner);
            addon
        };
        let mut two_races = skin(0x810, 0x811);
        push_form(&mut two_races, "MODL", key(0x812));
        push_form(&mut two_races, "MODL", key(0x813));
        let worn_on = |mut addon: Record, slots: u32| {
            push(&mut addon, "BODT", FieldValue::Bytes(SmallVec::from_slice(&slots.to_le_bytes())));
            addon
        };
        let mut painted = addon(0x821, 0x800, "Actors\\Test\\Character Assets\\Body.nif");
        let mut rows = vec![1, 0, 0, 0, 3, 0, 0, 0];
        rows.extend(b"Fur");
        rows.extend(0x830_u32.to_le_bytes());
        rows.extend(2_u32.to_le_bytes());
        push(&mut painted, "MO2S", FieldValue::Bytes(SmallVec::from_vec(rows)));
        let mut texture_set = record(&interner, "TXST", 0x830, "Paint");
        push_string(&mut texture_set, "TX00", "Actors\\Test\\Paint.dds", &interner);
        push_string(&mut texture_set, "TX03", "Actors\\Test\\Paint_sk.dds", &interner);
        let npc = |local, race, skin: Option<u32>, female| {
            let mut npc = record(&interner, "NPC_", local, "Npc");
            let FieldValue::Bytes(mut bytes) = acbs(false) else { unreachable!() };
            bytes[0] = u8::from(female);
            push(&mut npc, "ACBS", FieldValue::Bytes(bytes));
            push_form(&mut npc, "RNAM", key(race));
            if let Some(skin) = skin {
                push_form(&mut npc, "WNAM", key(skin));
            }
            npc
        };
        let mut templated = record(&interner, "NPC_", 0x844, "Templated");
        push(&mut templated, "ACBS", acbs(true));
        push_form(&mut templated, "TPLT", key(0x841));
        push_form(&mut templated, "WNAM", key(0x820));
        let mut either = record(&interner, "LVLN", 0x845, "Either");
        push(&mut either, "LVLO", lvlo(key(0x841)));
        push(&mut either, "LVLO", lvlo(key(0x842)));
        let mut leveled = record(&interner, "NPC_", 0x846, "Leveled");
        push(&mut leveled, "ACBS", acbs(true));
        push_form(&mut leveled, "TPLT", key(0x845));
        records.extend([
            two_races, addon(0x811, 0x999, "Other.nif"), worn_on(addon(0x812, 0x800, "Actors\\Wolf\\Fox.nif"), 4),
            worn_on(addon(0x813, 0x800, "Actors\\Wolf\\SecondFox.nif"), 4),
            skin(0x820, 0x821), painted, texture_set,
            npc(0x841, 0x800, Some(0x810), false), npc(0x842, 0x800, Some(0x820), false), npc(0x843, 0x800, None, true),
            templated, either, leveled,
        ]);

        let plan = build_creature_corpus_plan(&records, &interner);
        let skins = plan
            .npc_skins
            .iter()
            .map(|skin| (skin.skin.local, skin.female, skin.parts.iter().map(|part| part.body_nif.as_str()).collect::<Vec<_>>(), skin.npcs.iter().map(|npc| npc.local).collect::<Vec<_>>()))
            .collect::<Vec<_>>();
        assert_eq!(
            skins,
            [
                (0x801, true, vec!["Actors\\Test\\Character Assets\\Vixen.nif"], vec![0x843]),
                (0x810, false, vec!["Actors\\Wolf\\Fox.nif"], vec![0x841, 0x844]),
                (0x820, false, vec!["Actors\\Test\\Character Assets\\Body.nif"], vec![0x842]),
            ],
            "the leveled NPC takes the body of whichever fox the list gives it"
        );
        assert_eq!(
            plan.npc_skins[2].parts[0].alternate_textures,
            [CreatureAlternateTexture { shape_index: 2, textures: vec![(0, "Actors\\Test\\Paint.dds".into()), (2, "Actors\\Test\\Paint_sk.dds".into())] }]
        );
    }
}
