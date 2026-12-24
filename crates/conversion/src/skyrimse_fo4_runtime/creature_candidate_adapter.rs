use conv_legacy_model::form_key_util::{form_key_sort_key};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use conv_legacy_model::ids::FormKey;
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::schema::AuthoringSchema;
use crate::source_rig::CreatureTargetRecordReference;
use conv_legacy_model::sym::StringInterner;

use super::translate_lowering::TranslateLowering;
use super::creature_catalog::{
    CreatureCatalogIssue, CreatureCorpusPlan, CreatureNpcPlan, CreatureRacePlan,
};

pub const SKYRIM_CREATURE_DEPENDENCY_SCHEMA: &str = "skyrim_creature_dependencies_v1";

const REQUIRED_SIGNATURES: &[&str] = &[
    "AACT", "ACTI", "ALCH", "AMMO", "ARMA", "ARMO", "ARTO", "AVIF", "BOOK", "BPTD", "CLAS", "CSTY", "EFSH",
    "DEBR", "ENCH", "EQUP", "EXPL", "FACT", "FLST", "GLOB", "GMST", "HAZD", "IDLE", "IMAD", "INGR", "IPCT", "IPDS",
    "KYWD", "KEYM", "LIGH", "LVLI", "LVLN", "LVSP", "MGEF", "MISC", "MOVT", "MSTT", "NPC_", "OTFT", "PACK",
    "PERK", "PROJ", "QUST", "RACE", "RFCT", "SCEN", "SCOL", "SCRL", "SHOU", "SLGM", "SNCT", "SNDR", "SOUN", "SPEL", "STAT",
    "TXST", "VTYP", "WEAP",
];
const CNTO_REFERENCE_OFFSET: usize = 0;
const LVLO_REFERENCE_OFFSET: usize = 4;
const LVLO_ROW_SIZE: usize = 12;
const ATKD_ATTACK_TYPE_OFFSET: usize = 28;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimSourceRecordLocator {
    pub form_key: FormKey,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimSourceReferenceLocator {
    pub owner: SkyrimSourceRecordLocator,
    pub field_path: String,
    pub target: FormKey,
    pub target_signature: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimSourceFieldLocator {
    pub owner: SkyrimSourceRecordLocator,
    pub field_path: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SkyrimRecordLoweringKind {
    SourceRigProjection,
    SkyrimPairHook,
    SkyrimMagicContract,
    /// An MGEF whose VMAD names a script with no FO4 port: the effect converts, the unported script stays inert.
    SkyrimMagicContractUnportedScript,
    SkyrimTargetProjection,
    SchemaIdentical,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkyrimCreatureDependencyBlocker {
    CuratedNonCreatureRace,
    CatalogIssue(String),
    MissingSourceRecord { form_key: FormKey },
    TargetRecordUnsupported { signature: String },
    TargetFieldUnsupported { signature: String, field: String },
    TargetFieldLayoutMismatch { signature: String, field: String },
    UnsupportedMagicLowering { signature: String },
    UnsupportedCreatureWeapon,
    MissingFamily,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkyrimRecordLoweringDisposition {
    Ready {
        kind: SkyrimRecordLoweringKind,
    },
    Blocked {
        blockers: Vec<SkyrimCreatureDependencyBlocker>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimCreatureDependencyRecord {
    pub source: SkyrimSourceRecordLocator,
    pub owners: Vec<String>,
    pub fields: Vec<SkyrimSourceFieldLocator>,
    pub references: Vec<SkyrimSourceReferenceLocator>,
    pub disposition: SkyrimRecordLoweringDisposition,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkyrimCreatureDependencyCandidateDisposition {
    Ready,
    Blocked {
        blockers: Vec<SkyrimCreatureDependencyBlocker>,
    },
    CuratedExclusion,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimCreatureDependencyCandidate {
    pub source_race: FormKey,
    pub family_id: Option<String>,
    pub npc_sources: Vec<FormKey>,
    pub template_sources: Vec<FormKey>,
    pub seeds: Vec<FormKey>,
    pub closure: Vec<FormKey>,
    pub disposition: SkyrimCreatureDependencyCandidateDisposition,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimCreatureDependencyFamily {
    pub family_id: String,
    pub source_races: Vec<FormKey>,
    pub npc_sources: Vec<FormKey>,
    pub closure: Vec<FormKey>,
    pub disposition: SkyrimCreatureDependencyCandidateDisposition,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkyrimCreatureDependencyAccounting {
    pub candidate_races: usize,
    pub curated_exclusions: usize,
    pub families: usize,
    pub npc_records: usize,
    pub template_records: usize,
    pub closure_records: usize,
    pub ready_records: usize,
    pub blocked_records: usize,
    pub ready_candidates: usize,
    pub blocked_candidates: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimCreatureDependencyRegistry {
    pub schema: &'static str,
    pub candidates: Vec<SkyrimCreatureDependencyCandidate>,
    pub families: Vec<SkyrimCreatureDependencyFamily>,
    pub records: Vec<SkyrimCreatureDependencyRecord>,
    pub accounting: SkyrimCreatureDependencyAccounting,
}

impl SkyrimCreatureDependencyRegistry {
    pub fn ready_form_keys(&self) -> Vec<FormKey> {
        self.records
            .iter()
            .filter_map(|record| {
                matches!(
                    record.disposition,
                    SkyrimRecordLoweringDisposition::Ready { .. }
                )
                .then_some(record.source.form_key)
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimCreatureTargetDependencyProjection {
    pub source: SkyrimSourceRecordLocator,
    pub target: CreatureTargetRecordReference,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkyrimCreatureSourceFieldDecision {
    Preserved {
        target_signature: String,
        target_field: String,
    },
    Lowered {
        target_signature: String,
        target_field: String,
        policy_id: String,
    },
    Derived {
        target_signature: String,
        target_field: String,
        policy_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimCreatureSourceFieldReceipt {
    pub source: SkyrimSourceFieldLocator,
    pub decision: SkyrimCreatureSourceFieldDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimCreatureConvertedArtifact {
    pub runtime_path: String,
    pub source_path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SkyrimCreatureAdapterError {
    #[error("duplicate source record {signature} {form_key:?}")]
    DuplicateSourceRecord {
        signature: String,
        form_key: FormKey,
    },
    #[error("Skyrim creature dependency input accounting drifted: {0}")]
    Accounting(String),
    #[error("Skyrim or Fallout 4 schema unavailable: {0}")]
    Schema(String),
}

pub fn required_skyrim_creature_dependency_signatures() -> &'static [&'static str] {
    REQUIRED_SIGNATURES
}

pub fn build_skyrim_creature_dependency_registry(
    records: &[Record],
    catalog: &CreatureCorpusPlan,
    interner: &StringInterner,
) -> Result<SkyrimCreatureDependencyRegistry, SkyrimCreatureAdapterError> {
    build_dependency_registry(records, catalog, interner, None, None, &HashSet::new())
}

/// The run's registry: `lowering` answers which records the translate stage refuses.
pub(crate) fn build_skyrim_creature_dependency_registry_with_context(
    records: &[Record],
    catalog: &CreatureCorpusPlan,
    interner: &StringInterner,
    plugin_name: &str,
    masters: &[String],
    lowering: &TranslateLowering,
    converted_base: &HashSet<FormKey>,
) -> Result<SkyrimCreatureDependencyRegistry, SkyrimCreatureAdapterError> {
    build_dependency_registry(records, catalog, interner, Some((plugin_name, masters)), Some(lowering), converted_base)
}

/// Without `lowering` (fixtures without a source plugin) every magic and projected record counts as lowered.
fn build_dependency_registry(
    records: &[Record],
    catalog: &CreatureCorpusPlan,
    interner: &StringInterner,
    source_context: Option<(&str, &[String])>,
    lowering: Option<&TranslateLowering>,
    converted_base: &HashSet<FormKey>,
) -> Result<SkyrimCreatureDependencyRegistry, SkyrimCreatureAdapterError> {
    validate_catalog_shape(catalog)?;
    let source_schema =
        AuthoringSchema::for_game("skyrimse").map_err(|error| SkyrimCreatureAdapterError::Schema(error.to_string()))?;
    let target_schema =
        AuthoringSchema::for_game("fo4").map_err(|error| SkyrimCreatureAdapterError::Schema(error.to_string()))?;
    let mut records_by_key = HashMap::new();
    for record in records {
        if records_by_key.insert(record.form_key, record).is_some() {
            return Err(SkyrimCreatureAdapterError::DuplicateSourceRecord {
                signature: record.sig.as_str().to_string(),
                form_key: record.form_key,
            });
        }
    }

    let family_by_race = catalog
        .families
        .iter()
        .flat_map(|family| {
            family
                .races
                .iter()
                .map(move |race| (*race, family.family_id.clone()))
        })
        .collect::<HashMap<_, _>>();
    let mut candidates = Vec::with_capacity(
        catalog
            .races
            .len()
            .saturating_add(catalog.excluded_races.len()),
    );
    let mut owners = HashMap::<FormKey, BTreeSet<String>>::new();
    let mut all_references = HashMap::<FormKey, Vec<SkyrimSourceReferenceLocator>>::new();
    for record in records {
        let mut references = record_references(record, &records_by_key, interner);
        if let Some((plugin_name, masters)) = source_context {
            let in_record = |detail: String| {
                let editor_id = record.fields.iter().find_map(|field| match (&field.sig.0, &field.value) {
                    (b"EDID", conv_legacy_model::record::FieldValue::String(symbol)) => interner.resolve(*symbol),
                    _ => None,
                });
                SkyrimCreatureAdapterError::Accounting(format!(
                    "{} {} ({}): {detail}",
                    record.sig.as_str(),
                    source_key(record.form_key, interner),
                    editor_id.unwrap_or("<no EditorID>")
                ))
            };
            for (field_path, target) in crate::source_rig::body_parts::source_body_part_form_references(record, "skyrimse", plugin_name, masters, interner).map_err(|error| in_record(error.to_string()))? {
                let target_signature = records_by_key.get(&target).map(|record| record.sig.as_str().to_string()).or_else(|| {
                    if field_path.ends_with("debris") { Some("DEBR".into()) } else if field_path.ends_with("explosion") { Some("EXPL".into()) } else if field_path.ends_with("impact_dataset") { Some("IPDS".into()) } else { None }
                });
                references.push(SkyrimSourceReferenceLocator { owner: locator(record), field_path, target, target_signature });
            }
            for (field_path, target) in
                super::creature_attack_scripts::attack_script_form_references(
                    record,
                    plugin_name,
                    masters,
                    interner,
                )
                .map_err(|error| in_record(error.to_string()))?
            {
                references.push(SkyrimSourceReferenceLocator {
                    owner: locator(record),
                    field_path,
                    target,
                    target_signature: records_by_key
                        .get(&target)
                        .map(|record| record.sig.as_str().to_string()),
                });
            }
        }
        all_references.insert(record.form_key, references);
    }

    for race in &catalog.races {
        let family_id = family_by_race.get(&race.source_race).cloned();
        let owner = source_key(race.source_race, interner);
        let npcs = catalog.npcs_for_race(race.source_race).collect::<Vec<_>>();
        let mut npc_sources = npcs.iter().map(|npc| npc.source_npc).collect::<Vec<_>>();
        sort_form_keys(&mut npc_sources, interner);
        let mut template_sources = npcs
            .iter()
            .flat_map(|npc| npc.template_records.iter().copied())
            .collect::<Vec<_>>();
        sort_form_keys(&mut template_sources, interner);
        let mut seeds = race_seeds(race, &npcs);
        sort_form_keys(&mut seeds, interner);
        let (mut closure, mut blockers) =
            dependency_closure(&seeds, &records_by_key, &all_references, converted_base, interner);
        blockers.extend(
            race.issues
                .iter()
                .map(|issue| SkyrimCreatureDependencyBlocker::CatalogIssue(issue_code(issue))),
        );
        if family_id.is_none() {
            blockers.push(SkyrimCreatureDependencyBlocker::MissingFamily);
        }
        for form_key in &closure {
            owners.entry(*form_key).or_default().insert(owner.clone());
        }
        canonical_blockers(&mut blockers);
        sort_form_keys(&mut closure, interner);
        candidates.push(SkyrimCreatureDependencyCandidate {
            source_race: race.source_race,
            family_id,
            npc_sources,
            template_sources,
            seeds,
            closure,
            disposition: if blockers.is_empty() {
                SkyrimCreatureDependencyCandidateDisposition::Ready
            } else {
                SkyrimCreatureDependencyCandidateDisposition::Blocked { blockers }
            },
        });
    }
    for source_race in &catalog.excluded_races {
        candidates.push(SkyrimCreatureDependencyCandidate {
            source_race: *source_race,
            family_id: None,
            npc_sources: Vec::new(),
            template_sources: Vec::new(),
            seeds: vec![*source_race],
            closure: Vec::new(),
            disposition: SkyrimCreatureDependencyCandidateDisposition::CuratedExclusion,
        });
    }
    candidates.sort_by_key(|candidate| form_key_sort_key(candidate.source_race, interner));

    let closure_keys = owners.keys().copied().collect::<HashSet<_>>();
    let mut dependency_records = Vec::with_capacity(closure_keys.len());
    for form_key in closure_keys {
        let Some(record) = records_by_key.get(&form_key).copied() else {
            continue;
        };
        dependency_records.push(SkyrimCreatureDependencyRecord {
            source: locator(record),
            owners: owners
                .remove(&form_key)
                .unwrap_or_default()
                .into_iter()
                .collect(),
            fields: record
                .fields
                .iter()
                .enumerate()
                .map(|(index, field)| SkyrimSourceFieldLocator {
                    owner: locator(record),
                    field_path: format!("{}[{index}]", field.sig.as_str()),
                })
                .collect(),
            references: all_references.remove(&form_key).unwrap_or_default(),
            disposition: record_lowering(record, &source_schema, &target_schema, interner, lowering),
        });
    }
    dependency_records.sort_by_key(|record| {
        (
            form_key_sort_key(record.source.form_key, interner),
            record.source.signature.clone(),
        )
    });
    let disposition_by_key = dependency_records
        .iter()
        .map(|record| (record.source.form_key, &record.disposition))
        .collect::<HashMap<_, _>>();
    for candidate in &mut candidates {
        let SkyrimCreatureDependencyCandidateDisposition::Ready = candidate.disposition else {
            continue;
        };
        let blockers = candidate
            .closure
            .iter()
            .flat_map(|form_key| match disposition_by_key.get(form_key) {
                Some(SkyrimRecordLoweringDisposition::Ready { .. }) => Vec::new(),
                Some(SkyrimRecordLoweringDisposition::Blocked { blockers }) => blockers.clone(),
                None => vec![SkyrimCreatureDependencyBlocker::MissingSourceRecord {
                    form_key: *form_key,
                }],
            })
            .collect::<Vec<_>>();
        if !blockers.is_empty() {
            let mut blockers = blockers;
            canonical_blockers(&mut blockers);
            candidate.disposition =
                SkyrimCreatureDependencyCandidateDisposition::Blocked { blockers };
        }
    }

    let mut families = catalog
        .families
        .iter()
        .map(|family| {
            let family_candidates = candidates
                .iter()
                .filter(|candidate| {
                    candidate.family_id.as_deref() == Some(family.family_id.as_str())
                })
                .collect::<Vec<_>>();
            let mut npc_sources = family_candidates
                .iter()
                .flat_map(|candidate| candidate.npc_sources.iter().copied())
                .collect::<Vec<_>>();
            sort_form_keys(&mut npc_sources, interner);
            let mut closure = family_candidates
                .iter()
                .flat_map(|candidate| candidate.closure.iter().copied())
                .collect::<Vec<_>>();
            sort_form_keys(&mut closure, interner);
            let blockers = family_candidates
                .iter()
                .flat_map(|candidate| match &candidate.disposition {
                    SkyrimCreatureDependencyCandidateDisposition::Blocked { blockers } => {
                        blockers.clone()
                    }
                    SkyrimCreatureDependencyCandidateDisposition::Ready
                    | SkyrimCreatureDependencyCandidateDisposition::CuratedExclusion => Vec::new(),
                })
                .collect::<Vec<_>>();
            let disposition = if blockers.is_empty() && !family_candidates.is_empty() {
                SkyrimCreatureDependencyCandidateDisposition::Ready
            } else {
                let mut blockers = blockers;
                canonical_blockers(&mut blockers);
                SkyrimCreatureDependencyCandidateDisposition::Blocked { blockers }
            };
            SkyrimCreatureDependencyFamily {
                family_id: family.family_id.clone(),
                source_races: family.races.clone(),
                npc_sources,
                closure,
                disposition,
            }
        })
        .collect::<Vec<_>>();
    families.sort_by(|left, right| left.family_id.cmp(&right.family_id));

    let accounting = account(&candidates, &families, &dependency_records);
    let registry = SkyrimCreatureDependencyRegistry {
        schema: SKYRIM_CREATURE_DEPENDENCY_SCHEMA,
        candidates,
        families,
        records: dependency_records,
        accounting,
    };
    validate_registry(&registry, catalog)?;
    Ok(registry)
}

fn validate_catalog_shape(
    catalog: &CreatureCorpusPlan,
) -> Result<(), SkyrimCreatureAdapterError> {
    if catalog.races.len() != catalog.summary.candidate_races
        || catalog.excluded_races.len() != catalog.summary.curated_exclusions
        || catalog.families.len() != catalog.summary.family_count
    {
        return Err(SkyrimCreatureAdapterError::Accounting(
            "catalog vectors differ from summary".to_string(),
        ));
    }
    Ok(())
}

fn validate_registry(
    registry: &SkyrimCreatureDependencyRegistry,
    catalog: &CreatureCorpusPlan,
) -> Result<(), SkyrimCreatureAdapterError> {
    if registry.candidates.len()
        != catalog
            .races
            .len()
            .saturating_add(catalog.excluded_races.len())
        || registry.families.len() != catalog.families.len()
        || registry.accounting.npc_records != catalog.npcs.len()
    {
        return Err(SkyrimCreatureAdapterError::Accounting(
            "dependency registry omitted a race, family, or NPC".to_string(),
        ));
    }
    let candidate_races = registry
        .candidates
        .iter()
        .map(|candidate| candidate.source_race)
        .collect::<HashSet<_>>();
    if candidate_races.len() != registry.candidates.len() {
        return Err(SkyrimCreatureAdapterError::Accounting(
            "dependency registry contains duplicate race candidates".to_string(),
        ));
    }
    Ok(())
}

fn race_seeds(race: &CreatureRacePlan, npcs: &[&CreatureNpcPlan]) -> Vec<FormKey> {
    let mut seeds = vec![race.source_race];
    seeds.extend(race.skin);
    seeds.extend(race.body_part_data);
    seeds.extend(race.armor_addons.iter().copied());
    seeds.extend(race.attack_spells.iter().copied());
    for npc in npcs {
        seeds.push(npc.source_npc);
        seeds.extend(npc.template_records.iter().copied());
    }
    seeds
}

fn dependency_closure(
    seeds: &[FormKey],
    records: &HashMap<FormKey, &Record>,
    references: &HashMap<FormKey, Vec<SkyrimSourceReferenceLocator>>,
    converted_base: &HashSet<FormKey>,
    interner: &StringInterner,
) -> (Vec<FormKey>, Vec<SkyrimCreatureDependencyBlocker>) {
    let mut queue = VecDeque::from_iter(seeds.iter().copied());
    let mut closure = HashSet::new();
    let mut expanded_shouts = HashSet::new();
    let mut blockers = Vec::new();
    while let Some(current) = queue.pop_front() {
        if current.local == 0 {
            continue;
        }
        if let Some(record) = records.get(&current).filter(|record| record.sig.0 == *b"SHOU") {
            if expanded_shouts.insert(current) {
                match super::creature_casting::shout_words(record, interner) {
                    Ok(words) => queue.extend(words.into_iter().map(|word| word.spell)),
                    Err(_) => blockers.push(SkyrimCreatureDependencyBlocker::UnsupportedMagicLowering { signature: "SHOU".to_string() }),
                }
            }
            continue;
        }
        if records
            .get(&current)
            .is_some_and(|record| is_source_only_optional_record(record, interner))
        {
            continue;
        }
        // A base-game record of a mod's master: the converted base already holds it and the run's seed maps it.
        if converted_base.contains(&current) {
            continue;
        }
        if !closure.insert(current) {
            continue;
        }
        if !records.contains_key(&current) {
            blockers
                .push(SkyrimCreatureDependencyBlocker::MissingSourceRecord { form_key: current });
            continue;
        }
        // Another RACE (an ARMA's additional race, an ARMO's RNAM) converts on its own; walking it would pull every playable race's powers into the closure.
        if !seeds.contains(&current) && records.get(&current).is_some_and(|record| record.sig.0 == *b"RACE") {
            continue;
        }
        if let Some(edges) = references.get(&current) {
            queue.extend(
                edges
                    .iter()
                    // A script property naming a form outside the creature corpus stays unresolved; it is not a creature dependency.
                    .filter(|edge| edge.target_signature.is_some())
                    .map(|edge| edge.target),
            );
        }
    }
    let mut closure = closure.into_iter().collect::<Vec<_>>();
    sort_form_keys(&mut closure, interner);
    canonical_blockers(&mut blockers);
    (closure, blockers)
}

fn is_source_only_optional_record(record: &Record, _interner: &StringInterner) -> bool {
    matches!(record.sig.as_str(), "SHOU" | "WOOP")
}

fn record_references(
    record: &Record,
    records: &HashMap<FormKey, &Record>,
    interner: &StringInterner,
) -> Vec<SkyrimSourceReferenceLocator> {
    let owner = locator(record);
    let mut references = Vec::new();
    for (field_index, field) in record.fields.iter().enumerate() {
        let reference_count = references.len();
        collect_value_references(
            &field.value,
            &format!("{}[{field_index}]", field.sig.as_str()),
            &owner,
            records,
            interner,
            &mut references,
        );
        if matches!(record.sig.as_str(), "SPEL" | "MGEF" | "PERK")
            && field.sig.as_str() == "CTDA"
            && let Some(target) = lowered_magic_condition_actor_value(&field.value, interner)
        {
            let operand_path = format!("CTDA[{field_index}].parameter_1");
            references.retain(|reference| {
                reference.target != target || reference.field_path != operand_path
            });
        }
        if references.len() == reference_count {
            let raw_layout = match field.sig.as_str() {
                "CNTO" => Some((CNTO_REFERENCE_OFFSET, 0, "item")),
                "LVLO" => Some((LVLO_REFERENCE_OFFSET, LVLO_ROW_SIZE, "reference")),
                "ATKD" => Some((ATKD_ATTACK_TYPE_OFFSET, 0, "attack_type")),
                _ => None,
            };
            if let Some((offset, stride, member)) = raw_layout {
                for raw in embedded_form_ids(&field.value, offset, stride) {
                    let Some(target) = resolve_embedded_form_id(record.form_key, raw, records)
                    else {
                        continue;
                    };
                    references.push(SkyrimSourceReferenceLocator {
                        owner: owner.clone(),
                        field_path: format!("{}[{field_index}].{member}", field.sig.as_str()),
                        target,
                        target_signature: records
                            .get(&target)
                            .map(|record| record.sig.as_str().to_string()),
                    });
                }
            }
        }
    }
    references.sort_by_key(|reference| {
        (
            form_key_sort_key(reference.owner.form_key, interner),
            reference.owner.signature.clone(),
            reference.field_path.clone(),
            form_key_sort_key(reference.target, interner),
            reference.target_signature.clone(),
        )
    });
    references.dedup();
    references
}

pub(crate) fn embedded_form_ids(value: &FieldValue, offset: usize, stride: usize) -> Vec<u32> {
    match value {
        FieldValue::FormKey(form_key) => (form_key.local != 0)
            .then_some(form_key.local)
            .into_iter()
            .collect(),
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

pub(crate) fn resolve_embedded_form_id(
    owner: FormKey,
    raw: u32,
    records: &HashMap<FormKey, &Record>,
) -> Option<FormKey> {
    let local = raw & 0x00FF_FFFF;
    if local == 0 {
        return None;
    }
    let owner_local = FormKey {
        local,
        plugin: owner.plugin,
    };
    if records.contains_key(&owner_local) {
        return Some(owner_local);
    }
    let mut matches = records.keys().filter(|key| key.local == local).copied();
    let target = matches.next()?;
    matches.next().is_none().then_some(target)
}

fn collect_value_references(
    value: &FieldValue,
    path: &str,
    owner: &SkyrimSourceRecordLocator,
    records: &HashMap<FormKey, &Record>,
    interner: &StringInterner,
    output: &mut Vec<SkyrimSourceReferenceLocator>,
) {
    match value {
        FieldValue::FormKey(target) if target.local != 0 => {
            output.push(SkyrimSourceReferenceLocator {
                owner: owner.clone(),
                field_path: path.to_string(),
                target: *target,
                target_signature: records
                    .get(target)
                    .map(|record| record.sig.as_str().to_string()),
            });
        }
        FieldValue::List(values) => {
            for (index, value) in values.iter().enumerate() {
                collect_value_references(
                    value,
                    &format!("{path}[{index}]"),
                    owner,
                    records,
                    interner,
                    output,
                );
            }
        }
        FieldValue::Struct(fields) => {
            for (name, value) in fields {
                let name = interner.resolve(*name).unwrap_or("<unresolved>");
                collect_value_references(
                    value,
                    &format!("{path}.{name}"),
                    owner,
                    records,
                    interner,
                    output,
                );
            }
        }
        _ => {}
    }
}

/// A magic condition whose `parameter_1` the source decoder already lowered to a target actor value (functions 14/277/640/696), not a source reference.
fn lowered_magic_condition_actor_value(value: &FieldValue, interner: &StringInterner) -> Option<FormKey> {
    let FieldValue::Struct(fields) = value else {
        return None;
    };
    let member = |name| fields.iter().find(|(key, _)| interner.resolve(*key) == Some(name)).map(|(_, value)| value);
    if !matches!(member("function"), Some(FieldValue::Uint(14 | 277 | 640 | 696))) {
        return None;
    }
    let FieldValue::FormKey(target) = member("parameter_1")? else {
        return None;
    };
    Some(*target)
}

fn record_lowering(
    record: &Record,
    source_schema: &AuthoringSchema,
    target_schema: &AuthoringSchema,
    interner: &StringInterner,
    lowering: Option<&TranslateLowering>,
) -> SkyrimRecordLoweringDisposition {
    let signature = record.sig.as_str();
    if matches!(signature, "RACE" | "NPC_" | "ARMO" | "ARMA" | "BPTD") {
        return SkyrimRecordLoweringDisposition::Ready {
            kind: SkyrimRecordLoweringKind::SourceRigProjection,
        };
    }
    if matches!(signature, "SPEL" | "MGEF" | "SCRL") {
        let unported_script = signature == "MGEF" && super::creature_attack_scripts::has_unported_attack_scripts(record);
        return match lowering.map_or(Ok(()), |l| l.magic(record.form_key, interner)) {
            Ok(()) if unported_script => SkyrimRecordLoweringDisposition::Ready {
                kind: SkyrimRecordLoweringKind::SkyrimMagicContractUnportedScript,
            },
            Ok(()) => SkyrimRecordLoweringDisposition::Ready {
                kind: SkyrimRecordLoweringKind::SkyrimMagicContract,
            },
            Err(_) => SkyrimRecordLoweringDisposition::Blocked {
                blockers: vec![SkyrimCreatureDependencyBlocker::UnsupportedMagicLowering {
                    signature: signature.to_string(),
                }],
            },
        };
    }
    if signature == "WEAP" {
        return SkyrimRecordLoweringDisposition::Ready {
            kind: SkyrimRecordLoweringKind::SkyrimPairHook,
        };
    }
    if matches!(signature, "PROJ" | "AMMO" | "EXPL" | "CSTY" | "ALCH") {
        return SkyrimRecordLoweringDisposition::Ready {
            kind: SkyrimRecordLoweringKind::SkyrimPairHook,
        };
    }
    if skyrim_creature_target_signature(signature) != signature {
        return SkyrimRecordLoweringDisposition::Ready {
            kind: SkyrimRecordLoweringKind::SkyrimTargetProjection,
        };
    }
    // The translator drops a record whose FO4 projection fails.
    if lowering.is_some_and(|l| l.projection(record.form_key, interner).is_err()) {
        return SkyrimRecordLoweringDisposition::Blocked {
            blockers: vec![SkyrimCreatureDependencyBlocker::TargetRecordUnsupported { signature: signature.to_string() }],
        };
    }
    schema_identical_lowering(record, source_schema, target_schema)
}

pub fn skyrim_creature_target_signature(source_signature: &str) -> &str {
    match source_signature {
        "SLGM" => "MISC",
        _ => source_signature,
    }
}

fn schema_identical_lowering(
    record: &Record,
    source_schema: &AuthoringSchema,
    target_schema: &AuthoringSchema,
) -> SkyrimRecordLoweringDisposition {
    let signature = record.sig.as_str();
    if source_schema.record_def(signature).is_none() {
        return SkyrimRecordLoweringDisposition::Blocked {
            blockers: vec![SkyrimCreatureDependencyBlocker::TargetRecordUnsupported {
                signature: signature.to_string(),
            }],
        };
    }
    if target_schema.record_def(signature).is_none() {
        return SkyrimRecordLoweringDisposition::Blocked {
            blockers: vec![SkyrimCreatureDependencyBlocker::TargetRecordUnsupported {
                signature: signature.to_string(),
            }],
        };
    }
    SkyrimRecordLoweringDisposition::Ready {
        kind: SkyrimRecordLoweringKind::SchemaIdentical,
    }
}

fn locator(record: &Record) -> SkyrimSourceRecordLocator {
    SkyrimSourceRecordLocator {
        form_key: record.form_key,
        signature: record.sig.as_str().to_string(),
    }
}

fn source_key(form_key: FormKey, interner: &StringInterner) -> String {
    format!(
        "skyrimse:{}:{:06X}",
        interner.resolve(form_key.plugin).unwrap_or("<unresolved>"),
        form_key.local
    )
}

fn issue_code(issue: &CreatureCatalogIssue) -> String {
    let value = format!("{issue:?}");
    value
        .split([' ', '{'])
        .next()
        .unwrap_or("unknown_catalog_issue")
        .to_string()
}

fn sort_form_keys(form_keys: &mut Vec<FormKey>, interner: &StringInterner) {
    form_keys.sort_by_key(|form_key| form_key_sort_key(*form_key, interner));
    form_keys.dedup();
}

fn canonical_blockers(blockers: &mut Vec<SkyrimCreatureDependencyBlocker>) {
    blockers.sort_by_key(|blocker| format!("{blocker:?}"));
    blockers.dedup();
}

fn account(
    candidates: &[SkyrimCreatureDependencyCandidate],
    families: &[SkyrimCreatureDependencyFamily],
    records: &[SkyrimCreatureDependencyRecord],
) -> SkyrimCreatureDependencyAccounting {
    let npc_records = candidates
        .iter()
        .flat_map(|candidate| candidate.npc_sources.iter().copied())
        .collect::<HashSet<_>>()
        .len();
    let template_records = candidates
        .iter()
        .flat_map(|candidate| candidate.template_sources.iter().copied())
        .collect::<HashSet<_>>()
        .len();
    SkyrimCreatureDependencyAccounting {
        candidate_races: candidates
            .iter()
            .filter(|candidate| {
                !matches!(
                    candidate.disposition,
                    SkyrimCreatureDependencyCandidateDisposition::CuratedExclusion
                )
            })
            .count(),
        curated_exclusions: candidates
            .iter()
            .filter(|candidate| {
                matches!(
                    candidate.disposition,
                    SkyrimCreatureDependencyCandidateDisposition::CuratedExclusion
                )
            })
            .count(),
        families: families.len(),
        npc_records,
        template_records,
        closure_records: records.len(),
        ready_records: records
            .iter()
            .filter(|record| {
                matches!(
                    record.disposition,
                    SkyrimRecordLoweringDisposition::Ready { .. }
                )
            })
            .count(),
        blocked_records: records
            .iter()
            .filter(|record| {
                matches!(
                    record.disposition,
                    SkyrimRecordLoweringDisposition::Blocked { .. }
                )
            })
            .count(),
        ready_candidates: candidates
            .iter()
            .filter(|candidate| {
                matches!(
                    candidate.disposition,
                    SkyrimCreatureDependencyCandidateDisposition::Ready
                )
            })
            .count(),
        blocked_candidates: candidates
            .iter()
            .filter(|candidate| {
                matches!(
                    candidate.disposition,
                    SkyrimCreatureDependencyCandidateDisposition::Blocked { .. }
                )
            })
            .count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::{SigCode, SubrecordSig};
    use conv_legacy_model::record::FieldEntry;

    #[test]
    fn dependency_registry_joins_inventory_raw_ids_and_package_edges() {
        {
            for signature in ["BOOK", "INGR", "KEYM", "SLGM"] {
                assert!(required_skyrim_creature_dependency_signatures().contains(&signature));
            }
        }
        {
            let interner = StringInterner::new();
            let (records, catalog) = fixture(&interner);
            let registry =
                build_skyrim_creature_dependency_registry(&records, &catalog, &interner).unwrap();
            assert_eq!(registry.accounting.candidate_races, 1);
            assert_eq!(registry.accounting.npc_records, 1);
            assert_eq!(
                registry.candidates[0].npc_sources,
                vec![key(&interner, 0x101)]
            );
            assert!(
                registry.candidates[0]
                    .closure
                    .contains(&key(&interner, 0x102))
            );
            assert!(registry.records.iter().any(|record| {
                record.source.form_key == key(&interner, 0x101)
                    && record.references.iter().any(|reference| {
                        reference.field_path == "PKID[1]"
                            && reference.target == key(&interner, 0x102)
                    })
            }));
        }
        {
            let interner = StringInterner::new();
            let mut npc = record(&interner, "NPC_", 0x101);
            let mut cnto = vec![0_u8; 8];
            cnto[..4].copy_from_slice(&0x102_u32.to_le_bytes());
            cnto[4..].copy_from_slice(&1_i32.to_le_bytes());
            npc.fields.push(FieldEntry {
                sig: SubrecordSig::from_str("CNTO").unwrap(),
                value: FieldValue::Bytes(smallvec::SmallVec::from_vec(cnto)),
            });
            let mut lvln = record(&interner, "LVLN", 0x103);
            let mut lvlo = vec![0_u8; 12];
            lvlo[4..8].copy_from_slice(&0x101_u32.to_le_bytes());
            lvln.fields.push(FieldEntry {
                sig: SubrecordSig::from_str("LVLO").unwrap(),
                value: FieldValue::Bytes(smallvec::SmallVec::from_vec(lvlo)),
            });
            let item = record(&interner, "MISC", 0x102);
            let records = [&npc, &item, &lvln]
                .into_iter()
                .map(|record| (record.form_key, record))
                .collect::<HashMap<_, _>>();

            let npc_references = record_references(&npc, &records, &interner);
            assert!(npc_references.iter().any(|reference| {
                reference.field_path == "CNTO[0].item" && reference.target == item.form_key
            }));
            let lvln_references = record_references(&lvln, &records, &interner);
            assert!(lvln_references.iter().any(|reference| {
                reference.field_path == "LVLO[0].reference" && reference.target == npc.form_key
            }));

            assert_eq!(
                embedded_form_ids(&FieldValue::FormKey(item.form_key), 0, 0),
                [item.form_key.local]
            );
        }
        {
            let interner = StringInterner::new();
            let (mut records, catalog) = fixture(&interner);
            push_form(&mut records[1], "INAM", key(&interner, 0x200));

            let registry =
                build_skyrim_creature_dependency_registry(&records, &catalog, &interner).unwrap();

            assert!(
                !registry.candidates[0]
                    .closure
                    .contains(&key(&interner, 0x200))
            );
            assert!(matches!(
                registry.candidates[0].disposition,
                SkyrimCreatureDependencyCandidateDisposition::Ready
            ));
        }
    }

    #[test]
    fn closure_stops_at_another_race() {
        let interner = StringInterner::new();
        let edge = |owner: &Record, target: &Record| SkyrimSourceReferenceLocator {
            owner: locator(owner),
            field_path: "X[0]".to_string(),
            target: target.form_key,
            target_signature: Some(target.sig.as_str().to_string()),
        };
        let (own, armo, other, spell) = (
            record(&interner, "RACE", 0x100),
            record(&interner, "ARMO", 0x101),
            record(&interner, "RACE", 0x102),
            record(&interner, "SPEL", 0x103),
        );
        let records = [&own, &armo, &other, &spell].map(|r| (r.form_key, r)).into_iter().collect::<HashMap<_, _>>();
        let references = HashMap::from([
            (own.form_key, vec![edge(&own, &armo), edge(&own, &spell)]),
            (armo.form_key, vec![edge(&armo, &other)]),
            (other.form_key, vec![edge(&other, &record(&interner, "SPEL", 0x104))]),
        ]);
        let (closure, blockers) = dependency_closure(&[own.form_key], &records, &references, &HashSet::new(), &interner);
        assert_eq!(closure.iter().map(|k| k.local).collect::<Vec<_>>(), [0x100, 0x101, 0x102, 0x103]);
        assert!(blockers.is_empty(), "the other race's missing spell stays out: {blockers:?}");
    }

    #[test]
    fn closure_stops_at_a_converted_base_record_and_blocks_on_an_unknown_one() {
        let interner = StringInterner::new();
        let own = record(&interner, "RACE", 0x100);
        let master = |local| FormKey { local, plugin: interner.intern("Base.esm") };
        let edge = |target| SkyrimSourceReferenceLocator { owner: locator(&own), field_path: "X[0]".to_string(), target, target_signature: Some("KYWD".to_string()) };
        let records = HashMap::from([(own.form_key, &own)]);
        let references = HashMap::from([(own.form_key, vec![edge(master(0x10)), edge(master(0x11))])]);
        let (closure, blockers) = dependency_closure(&[own.form_key], &records, &references, &HashSet::from([master(0x10)]), &interner);
        assert!(closure.contains(&master(0x11)) && !closure.contains(&master(0x10)), "{closure:?}");
        assert_eq!(blockers, [SkyrimCreatureDependencyBlocker::MissingSourceRecord { form_key: master(0x11) }]);
    }

    fn key(interner: &StringInterner, local: u32) -> FormKey {
        FormKey {
            local,
            plugin: interner.intern("Skyrim.esm"),
        }
    }

    fn record(interner: &StringInterner, signature: &str, local: u32) -> Record {
        Record::new(SigCode::from_str(signature).unwrap(), key(interner, local))
    }

    fn push_form(record: &mut Record, signature: &str, value: FormKey) {
        record.fields.push(FieldEntry {
            sig: SubrecordSig::from_str(signature).unwrap(),
            value: FieldValue::FormKey(value),
        });
    }

    fn fixture(interner: &StringInterner) -> (Vec<Record>, CreatureCorpusPlan) {
        let race_key = key(interner, 0x100);
        let npc_key = key(interner, 0x101);
        let package_key = key(interner, 0x102);
        let mut race = record(interner, "RACE", 0x100);
        let mut npc = record(interner, "NPC_", 0x101);
        push_form(&mut npc, "RNAM", race_key);
        push_form(&mut npc, "PKID", package_key);
        let package = record(interner, "PACK", 0x102);
        let catalog = CreatureCorpusPlan {
            races: vec![CreatureRacePlan {
                source_race: race_key,
                source_plugin: "Skyrim.esm".to_string(),
                editor_id: Some("FixtureRace".to_string()),
                skin: None,
                armor_addons: Vec::new(),
                body_models: Vec::new(),
                body_model_parts: Vec::new(),
                body_part_data: None,
                project_paths: vec!["actors/fixture/project.hkx".to_string()],
                skeleton_paths: vec!["actors/fixture/skeleton.nif".to_string()],
                attack_events: Vec::new(),
                attack_contract: Vec::new(),
                attack_data: Vec::new(),
                attack_spells: Vec::new(),
                issues: Vec::new(),
            }],
            npcs: vec![CreatureNpcPlan {
                source_npc: npc_key,
                effective_races: vec![race_key],
                template_records: Vec::new(),
                family_ids: vec!["family".to_string()],
                issues: Vec::new(),
            }],
            families: vec![super::super::creature_catalog::CreatureFamilyPlan {
                family_id: "family".to_string(),
                key: super::super::creature_catalog::CreatureFamilyKey {
                    project_paths: vec!["actors/fixture/project.hkx".to_string()],
                    skeleton_paths: vec!["actors/fixture/skeleton.nif".to_string()],
                    body_models: Vec::new(),
                    attack_contract: Vec::new(),
                },
                races: vec![race_key],
                issues: Vec::new(),
            }],
            summary: super::super::creature_catalog::CreatureCorpusSummary {
                candidate_races: 1,
                family_count: 1,
                candidate_npcs: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        race.eid = Some(interner.intern("FixtureRace"));
        (vec![race, npc, package], catalog)
    }

    #[test]
    fn malformed_shout_attack_is_blocked_instead_of_silently_omitted() {
        let interner = StringInterner::new();
        let (mut records, mut catalog) = fixture(&interner);
        let shout = key(&interner, 0x103);
        push_form(&mut records[0], "SPLO", shout);
        records.push(record(&interner, "SHOU", 0x103));
        catalog.races[0].attack_spells.push(shout);

        let registry =
            build_skyrim_creature_dependency_registry(&records, &catalog, &interner).unwrap();

        assert!(!registry.candidates[0].closure.contains(&shout));
        assert!(
            !registry
                .records
                .iter()
                .any(|record| record.source.form_key == shout)
        );
        assert!(matches!(
            registry.candidates[0].disposition,
            SkyrimCreatureDependencyCandidateDisposition::Blocked { .. }
        ));
    }
}
