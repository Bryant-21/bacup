//! The creature-corpus phase plumbing the live cluster needs: the evidence diagnostics, candidate destinations, the
//! post-translation mapper in the cluster's record model, the Actor Action reservations, and the preparation registry. The
//! translator run reaches it through [`prepare`].

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions, MapperState as LegacyMapperState};
use conv_legacy_model::ids::FormKey as OldKey;
use conv_legacy_model::sym::StringInterner;
use conv_translate::driver::mapper::MapperState;
use conv_translate::site::FormKey;
use conv_translate::world::World;
use serde::Serialize;

use super::catalog::LegacyCreatureGame;
use super::dependencies::{CreatureDependencyBlocker, FnvFo3CreatureDependencyRegistry};
use super::live_builder::FnvFo3LiveRecipeEvidence;
use super::motion::{CreatureFamilyMotionSet, CreatureMotionFamilyEvidence};
use super::candidate_adapter::{FnvFo3CandidateBlocker, FnvFo3CandidateDestination, FnvFo3CandidateDisposition, FnvFo3CandidatePreparation, FnvFo3PreparationRegistry};
use super::race_data::LegacyMovementIssue;
use super::recipe::{CreatureFamilyRecipeRegistry, CreatureGraphContractEvidence};
use super::run::{CreatureActorActionReservationReceipt, CreatureActorActionReservationRequest};

#[derive(Serialize)]
pub struct LiveRecipeDiagnostics<'a> {
    pub motion_families: &'a [CreatureMotionFamilyEvidence],
    pub motion_sets: &'a [CreatureFamilyMotionSet],
    pub movement_issues: &'a [LegacyMovementIssue],
    pub graph_contracts: &'a [CreatureGraphContractEvidence],
    pub recipe_registry: &'a CreatureFamilyRecipeRegistry,
}

impl<'a> LiveRecipeDiagnostics<'a> {
    pub fn of(evidence: &'a FnvFo3LiveRecipeEvidence) -> Self {
        LiveRecipeDiagnostics {
            motion_families: &evidence.motion_families,
            motion_sets: &evidence.motion_sets,
            movement_issues: &evidence.movement_issues,
            graph_contracts: &evidence.graph_contracts,
            recipe_registry: &evidence.recipe_registry,
        }
    }
}

/// The root `catalog::game_data_root` resolves `<root>/<game alias>` against: the run's primary extracted dir, or its parent when
/// only that parent holds the run's game namespace (an `extracted/` tree with `fnv/` and `fo3/`).
pub fn legacy_namespaced_source_data_root(source_root: &Path, game: LegacyCreatureGame) -> PathBuf {
    let aliases: &[&str] = match game {
        LegacyCreatureGame::Fnv => &["fnv", "falloutnv"],
        LegacyCreatureGame::Fo3 => &["fo3", "fallout3"],
        LegacyCreatureGame::Oblivion => return source_root.to_path_buf(),
    };
    let has_namespace = |root: &Path| aliases.iter().any(|name| source_vfs::is_dir(&root.join(name)));
    if !has_namespace(source_root)
        && let Some(parent) = source_root.parent()
        && has_namespace(parent)
    {
        return parent.to_path_buf();
    }
    source_root.to_path_buf()
}

pub fn safe_name(value: &str) -> String {
    let value = value.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c.to_ascii_lowercase() } else { '-' }).collect::<String>();
    value.trim_matches('-').to_string()
}

pub fn destinations(registry: &FnvFo3CreatureDependencyRegistry) -> Vec<FnvFo3CandidateDestination> {
    registry
        .candidates
        .iter()
        .map(|candidate| {
            let output_slug = format!("{}-{}-{:06x}", candidate.provenance.game.as_str(), safe_name(&candidate.source.plugin), candidate.source.local);
            FnvFo3CandidateDestination { source: candidate.source.clone(), publish_root: PathBuf::from("Meshes").join("Actors").join("B21LegacyCreatures").join(&output_slug), output_slug }
        })
        .collect()
}

fn old_key(world: &World, key: FormKey, interner: &StringInterner) -> OldKey {
    super::legacy::old_key(world, key, interner)
}

/// The translator run's mapper in the cluster's record model: every mapping by plugin name, the allocator
/// state as it stands (the cluster clones it and allocates its generated records from it).
pub fn legacy_mapper_state(world: &World, state: &MapperState, interner: &StringInterner) -> LegacyMapperState {
    let options = MapperOptions {
        output_plugin_name: world.names.name(state.options.output).to_string(),
        source_plugin_name: world.names.name(state.options.source).to_string(),
        source_master_names: state.options.source_masters.iter().map(|&p| world.names.name(p).to_string()).collect(),
        target_master_names: state.options.target_masters.iter().map(|&p| world.names.name(p).to_string()).collect(),
        preserve_source_ids: state.options.preserve_source_ids,
        generated_object_id_floor: state.options.generated_floor,
        ..MapperOptions::default()
    };
    let mut legacy = LegacyMapperState::new(std::iter::empty(), options);
    legacy.source_to_target = world.mapper.iter().map(|(s, t)| (old_key(world, *s, interner), old_key(world, *t, interner))).collect();
    legacy.next_object_id = state.next_object_id;
    legacy.used_object_ids = state.used.iter().copied().collect();
    legacy.reserved_generated_object_ids = state.reserved.iter().copied().collect();
    legacy.leased_object_ids = state.leased.iter().copied().collect();
    legacy.converter_ids = state.converter_ids.clone();
    legacy
}

pub fn absorb_allocations(state: &mut MapperState, legacy: &LegacyMapperState) -> Result<(), String> {
    state.next_object_id = legacy.next_object_id;
    state.used = legacy.used_object_ids.iter().copied().collect();
    state.reserved = legacy.reserved_generated_object_ids.iter().copied().collect();
    state.leased = legacy.leased_object_ids.iter().copied().collect();
    state.converter_ids.absorb(legacy.converter_ids.resolved().iter().cloned())
}

/// The converter key of a creature Actor Action IDLE: the one layout `reserve_actor_actions` and the conversion's
/// creature corpus share, `IDLE.creature_action|{family}|{kind}|{parent eid}|{parent id}|{behavior}|{event}`.
pub fn actor_action_key(family_id: &str, requirement: &conv_rigs::ActorActionRequirement) -> conv_core::converter_ids::ConverterKey {
    conv_core::converter_ids::ConverterKey::new(
        "IDLE.creature_action",
        format_args!(
            "{}|{:?}|{}|{:06X}|{}|{}",
            family_id.to_ascii_lowercase(),
            requirement.kind,
            requirement.parent_editor_id,
            requirement.parent_form_id,
            requirement.behavior_path.to_ascii_lowercase(),
            requirement.animation_event.to_ascii_lowercase()
        ),
    )
}

pub fn reserve_actor_actions(state: &mut LegacyMapperState, interner: &StringInterner, mut requests: Vec<CreatureActorActionReservationRequest>) -> Result<Vec<CreatureActorActionReservationReceipt>, ConversionError> {
    requests.sort_by(|l, r| {
        l.family_id
            .to_ascii_lowercase()
            .cmp(&r.family_id.to_ascii_lowercase())
            .then_with(|| l.requirement.cmp(&r.requirement))
            .then_with(|| l.editor_id.to_ascii_lowercase().cmp(&r.editor_id.to_ascii_lowercase()))
            .then_with(|| l.family_id.cmp(&r.family_id))
            .then_with(|| l.editor_id.cmp(&r.editor_id))
    });
    let mut normalized_keys = BTreeSet::new();
    let mut editor_ids = BTreeSet::new();
    for request in &requests {
        if request.family_id.trim().is_empty()
            || request.family_id != request.family_id.trim()
            || request.requirement.behavior_path.trim().is_empty()
            || request.requirement.animation_event.trim().is_empty()
            || request.requirement.parent_form_id == 0
            || request.requirement.parent_form_id > 0x00ff_ffff
            || request.editor_id.trim().is_empty()
            || !request.editor_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(ConversionError::InvalidData(format!("invalid creature Actor Action reservation request for family {:?}", request.family_id)));
        }
        if !normalized_keys.insert((request.family_id.to_ascii_lowercase(), request.requirement.clone())) {
            return Err(ConversionError::Conflict(format!("duplicate creature Actor Action reservation for family {:?}, event {:?}", request.family_id, request.requirement.animation_event)));
        }
        if !editor_ids.insert(request.editor_id.to_ascii_lowercase()) {
            return Err(ConversionError::Conflict(format!("duplicate creature Actor Action EditorID {:?}", request.editor_id)));
        }
    }
    let mut staged = state.clone();
    let mut mapper = FormKeyMapper::from_state(&mut staged, interner);
    let mut receipts = Vec::with_capacity(requests.len());
    for request in requests {
        let target = super::keyed_form_key_for(&mut mapper, interner, &actor_action_key(&request.family_id, &request.requirement))?;
        if target.local == 0 {
            return Err(ConversionError::InvalidData("creature Actor Action allocation produced a null target".to_string()));
        }
        receipts.push(CreatureActorActionReservationReceipt { family_id: request.family_id, requirement: request.requirement, editor_id: request.editor_id, target });
    }
    drop(mapper);
    FormKeyMapper::from_state(&mut staged, interner)
        .lease_allocated_object_ids(receipts.iter().map(|r| r.target.local))
        .map_err(|local| ConversionError::Conflict(format!("generated creature record {local:06X} was not freshly allocated")))?;
    *state = staged;
    Ok(receipts)
}

#[derive(Clone, Debug, Serialize)]
pub struct CreatureLivePreparationRegistry {
    pub version: u32,
    pub source_game: String,
    pub candidate_count: usize,
    pub family_count: usize,
    pub ready_candidate_count: usize,
    pub accounted_candidate_count: usize,
    pub blocked_candidate_count: usize,
    pub ready_family_count: usize,
    pub accounted_family_count: usize,
    pub blocked_family_count: usize,
    pub terminals: Vec<CreatureLiveFamilyTerminal>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CreatureLiveFamilyTerminal {
    pub family_id: String,
    pub member_source_keys: Vec<String>,
    pub disposition: String,
    pub blockers: Vec<CreatureLivePreparationBlocker>,
    pub warnings: Vec<conv_rigs::CreatureDegradationReceipt>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct CreatureLivePreparationBlocker {
    pub code: String,
    pub detail: String,
}

pub fn legacy_dependency_blocker_code(blocker: &CreatureDependencyBlocker) -> String {
    match blocker {
        CreatureDependencyBlocker::MissingSourceRecord { .. } => "missing_source_record".to_string(),
        CreatureDependencyBlocker::LoweringUnavailable { signature, reason_code, .. } => format!("lowering_unavailable:{signature}:{reason_code}"),
    }
}

fn live_blocker_code(reason: &FnvFo3CandidateBlocker) -> String {
    match reason {
        FnvFo3CandidateBlocker::Dependency(blocker) => legacy_dependency_blocker_code(blocker),
        FnvFo3CandidateBlocker::RecordDisposition { .. } => "record_disposition".into(),
        FnvFo3CandidateBlocker::FamilyDisposition { .. } => "family_disposition".into(),
        FnvFo3CandidateBlocker::MissingCandidatePreparation => "missing_candidate_preparation".into(),
        FnvFo3CandidateBlocker::FamilyPreparation { .. } => "family_preparation".into(),
        FnvFo3CandidateBlocker::MissingPrimaryNpcReservation => "missing_primary_npc_reservation".into(),
        FnvFo3CandidateBlocker::InvalidPrimaryNpcReservation { .. } => "invalid_primary_npc_reservation".into(),
        FnvFo3CandidateBlocker::RecordProjection { .. } => "record_projection".into(),
        FnvFo3CandidateBlocker::AssetPreparation { .. } => "asset_preparation".into(),
    }
}

pub fn candidate_source_key(candidate: &FnvFo3CandidatePreparation) -> String {
    conv_rigs::SourceCreatureIdentity {
        namespace: candidate.provenance.game.as_str().to_string(),
        plugin: candidate.source.plugin.clone(),
        local_form_id: candidate.source.local,
    }
    .stable_key()
}

fn validate_degradation_receipts(mut warnings: Vec<conv_rigs::CreatureDegradationReceipt>, family_id: &str) -> Result<Vec<conv_rigs::CreatureDegradationReceipt>, ConversionError> {
    for warning in &mut warnings {
        warning.canonicalize();
        warning.validate().map_err(|error| ConversionError::context(format!("invalid FNV/FO3 creature degradation receipt in family {family_id:?}: {error}"), error))?;
    }
    warnings.sort();
    warnings.dedup();
    Ok(warnings)
}

pub fn preparation_registry(prepared: &FnvFo3PreparationRegistry, source_game: LegacyCreatureGame) -> Result<CreatureLivePreparationRegistry, ConversionError> {
    let mut terminals = BTreeMap::<String, CreatureLiveFamilyTerminal>::new();
    let terminal = |terminals: &mut BTreeMap<String, CreatureLiveFamilyTerminal>, family_id: &str| -> () {
        terminals.entry(family_id.to_string()).or_insert_with(|| CreatureLiveFamilyTerminal { family_id: family_id.to_string(), member_source_keys: Vec::new(), disposition: "ready".into(), blockers: Vec::new(), warnings: Vec::new() });
    };
    for candidate in &prepared.candidates {
        let source_key = candidate_source_key(candidate);
        terminal(&mut terminals, &candidate.family_id);
        let t = terminals.get_mut(&candidate.family_id).unwrap();
        t.member_source_keys.push(source_key);
        t.warnings.extend(candidate.dependency_records.iter().flat_map(|r| r.degradations.iter().cloned()));
        match &candidate.disposition {
            FnvFo3CandidateDisposition::Ready { bridge_degradations, .. } => t.warnings.extend(bridge_degradations.iter().cloned()),
            FnvFo3CandidateDisposition::Accounted { reason } => {
                t.disposition = "accounted".into();
                t.blockers.push(CreatureLivePreparationBlocker { code: "not_applicable_to_asset_synthesis".into(), detail: format!("{}: {reason}", candidate.source) });
            }
            FnvFo3CandidateDisposition::Blocked { reasons } => {
                t.disposition = "blocked".into();
                t.blockers.extend(reasons.iter().map(|reason| CreatureLivePreparationBlocker { code: live_blocker_code(reason), detail: format!("{}: {reason:?}", candidate.source) }));
            }
        }
    }
    for candidate in &prepared.candidates {
        if let FnvFo3CandidateDisposition::Ready { additional_branches, .. } = &candidate.disposition {
            for branch in additional_branches {
                terminal(&mut terminals, &branch.family_id);
                let t = terminals.get_mut(&branch.family_id).unwrap();
                t.member_source_keys.push(candidate_source_key(candidate));
                t.warnings.extend(candidate.dependency_records.iter().flat_map(|r| r.degradations.iter().cloned()));
            }
        }
    }
    let mut terminals = terminals.into_values().collect::<Vec<_>>();
    for t in &mut terminals {
        t.member_source_keys.sort_by_key(|v| v.to_ascii_lowercase());
        t.member_source_keys.dedup_by(|l, r| l.eq_ignore_ascii_case(r));
        t.blockers.sort();
        t.blockers.dedup();
        t.warnings = validate_degradation_receipts(std::mem::take(&mut t.warnings), &t.family_id)?;
    }
    let count = |d: &str| terminals.iter().filter(|t| t.disposition == d).count();
    Ok(CreatureLivePreparationRegistry {
        version: 2,
        source_game: source_game.as_str().into(),
        candidate_count: prepared.candidate_count,
        family_count: terminals.len(),
        ready_candidate_count: prepared.ready_count,
        accounted_candidate_count: prepared.accounted_count,
        blocked_candidate_count: prepared.blocked_count,
        ready_family_count: count("ready"),
        accounted_family_count: count("accounted"),
        blocked_family_count: count("blocked"),
        terminals,
    })
}

pub struct LegacySources {
    pub interner: StringInterner,
    pub records: Vec<conv_legacy_model::record::Record>,
    pub provenance: super::catalog::CreatureProvenance,
}

impl LegacySources {
    pub fn new(world: &World, raw: &[conv_translate::driver::Cand]) -> Result<Self, ConversionError> {
        let game = LegacyCreatureGame::of(world).ok_or_else(|| ConversionError::InvalidData(format!("legacy creature source {} has unsupported game {}", world.source.name, world.config.source_game)))?;
        let interner = StringInterner::new();
        let records = raw.iter().map(|c| super::legacy::record(world, c, &interner)).collect();
        let provenance = super::catalog::CreatureProvenance { game, source_plugin: world.source.name.clone(), precedence: 0 };
        Ok(LegacySources { interner, records, provenance })
    }

    pub fn sources(&self) -> Vec<super::legacy::LegacyRecordSource<'_>> {
        self.records.iter().map(|record| super::legacy::LegacyRecordSource { record, provenance: self.provenance.clone() }).collect()
    }
}

pub fn evidence(world: &World, raw: &[conv_translate::driver::Cand], legacy: &LegacySources, registry: &FnvFo3CreatureDependencyRegistry, source_data_root: &Path) -> Result<FnvFo3LiveRecipeEvidence, ConversionError> {
    let raw_sources = raw.iter().map(|record| super::catalog::LegacyRecordSource { record, provenance: legacy.provenance.clone() }).collect::<Vec<_>>();
    let sources = legacy.sources();
    super::live_builder::build_live_fnv_fo3_creature_recipe_evidence(
        super::live_builder::FnvFo3LiveRecipeBuildInput { world, raw_records: &raw_sources, winning_records: &sources, retargeted_sources: &[], dependency_registry: registry, source_data_root, mod_data_roots: &[] },
        &legacy.interner,
    ).map_err(ConversionError::external)
}

pub fn idle_routes(evidence: &FnvFo3LiveRecipeEvidence) -> Vec<super::plan::IdleRoute> {
    evidence
        .recipe_registry
        .families
        .iter()
        .filter(|family| matches!(family.disposition, super::recipe::FamilyRecipeDisposition::Ready))
        .flat_map(|family| super::source_idles::selected_source_idle_routes(family).into_iter().map(|(source, path)| (family.rig.clone(), source, path)))
        .collect()
}

pub struct LivePreparation {
    pub prepared: FnvFo3PreparationRegistry,
    pub actions: Vec<CreatureActorActionReservationReceipt>,
    pub mapper: LegacyMapperState,
}

/// The Actor Action reservations on the run's mapper, then every candidate's preparation (recipes, record closures, staged
/// assets under `staging_root`). The allocations the cluster made are written back into `state`; the creature `NPC_`s must
/// already be reserved (`seed::reserve_creature_npcs`, before `seed_mapper`).
#[allow(clippy::too_many_arguments)]
pub fn prepare(
    world: &World,
    state: &mut MapperState,
    raw: &[conv_translate::driver::Cand],
    legacy: &LegacySources,
    registry: &FnvFo3CreatureDependencyRegistry,
    evidence: &FnvFo3LiveRecipeEvidence,
    source_data_root: &Path,
    target_data_root: &Path,
    staging_root: &Path,
    compiled_script: &dyn Fn(OldKey, OldKey) -> Result<conv_rigs::CreatureNpcScriptAttachment, ConversionError>,
    editor_id_prefix: &str,
) -> Result<LivePreparation, ConversionError> {
    let interner = &legacy.interner;
    let mut mapper = legacy_mapper_state(world, state, interner);
    let requests = super::live_preparations::fnv_fo3_actor_action_reservation_requests(evidence, registry, editor_id_prefix).map_err(ConversionError::external)?;
    let actions = reserve_actor_actions(&mut mapper, interner, requests)?;
    let raw_sources = raw.iter().map(|record| super::catalog::LegacyRecordSource { record, provenance: legacy.provenance.clone() }).collect::<Vec<_>>();
    let sources = legacy.sources();
    let destinations = destinations(registry);
    let prepared = super::live_preparations::build_live_fnv_fo3_candidate_preparations_with_evidence(
        super::live_preparations::FnvFo3LivePreparationBuildInput {
            world,
            raw_records: &raw_sources,
            winning_records: &sources,
            retargeted_sources: &[],
            dependency_registry: registry,
            source_data_root,
            mod_data_roots: &[],
            target_data_root,
            private_staging_root: staging_root,
            mapper_state: &mapper,
            compiled_script,
            actor_action_reservations: &actions,
            destinations: &destinations,
            editor_id_prefix,
            converted_masters: &[],
            retargeted_records: &Default::default(),
        },
        evidence,
        interner,
        &mut Vec::new(),
    ).map_err(ConversionError::external)?;
    mapper.absorb_converter_ids(&prepared.converter_ids).map_err(ConversionError::InvalidData)?;
    absorb_allocations(state, &mapper).map_err(ConversionError::InvalidData)?;
    Ok(LivePreparation { prepared, actions, mapper })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key the creature cluster resolved on its copy of the mapper comes back with the ids it leased, so it reaches
    /// the run's registry.
    #[test]
    fn absorbing_the_cluster_carries_its_keyed_ids_back() {
        use conv_core::converter_ids::{ConverterKey, form};
        let interner = StringInterner::new();
        let mut legacy = LegacyMapperState::new(std::iter::empty(), MapperOptions { output_plugin_name: "FNV.esm".into(), ..MapperOptions::default() });
        let key = ConverterKey::new("RACE.creature", format_args!("fnv|{}|race", form("FalloutNV.esm", 0x0E_8E95)));
        let source = OldKey { plugin: interner.intern("__creature_race__"), local: 1 };
        let mut cluster = FormKeyMapper::from_state(&mut legacy, &interner);
        let target = cluster.allocate_keyed(source, &key).unwrap();
        assert_eq!(cluster.keyed(&key), Some(target));
        let mut state = MapperState::default();
        absorb_allocations(&mut state, &legacy).unwrap();
        assert_eq!(state.converter_ids.get(&key).map(|e| e.object_id), Some(target.local));
        assert!(state.used.contains(&target.local));
    }
}
