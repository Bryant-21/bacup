//! Read-only FNV/FO3 creature preparation adapter for the shared creature producer.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use nif_core_native::creature_closure::CreatureClosureReceipt;
use serde::Serialize;
use thiserror::Error;

use conv_rigs::{SourceCreatureIdentity, SourceRigExecutableRecipe, SourceRigRecipeBridgeInput, SourceRigRuntimeModelClosureReceipt};

use super::catalog::{CreatureProvenance, LegacyCreatureGame, RigFamilyKey, StableFormKey};
use super::dependencies::{
    CreatureDependencyBlocker, CreatureDependencyCandidateReceipt, CreatureDependencyError,
    FnvFo3CreatureDependencyRegistry, RuntimeDependencyRecordReceipt,
};
use super::recipe::{
    CreatureFamilyRecipeRegistry, CreatureRecipeBuildError, CreatureRecordRecipeDisposition,
    FamilyRecipeDisposition,
};
use super::rig_bridge::{
    FnvFo3SourceRigAdapterInput, build_fnv_fo3_source_rig_bridge_input_prevalidated,
    build_fnv_fo3_source_rig_executable_recipe_prevalidated, canonical_fnv_fo3_family_id, finish_live_source_rig,
};

pub const FNV_FO3_PREPARATION_SCHEMA_VERSION: u32 = 3;

pub fn canonical_recipe_source_key(source: &StableFormKey) -> StableFormKey {
    StableFormKey {
        local: source.local,
        plugin: source.plugin.to_ascii_lowercase(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnvFo3CandidateDestination {
    pub source: StableFormKey,
    pub output_slug: String,
    pub publish_root: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct FnvFo3ConvertedArtifact {
    pub runtime_path: String,
    pub source_path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct FnvFo3CandidatePreparationInput {
    pub source: StableFormKey,
    pub family: RigFamilyKey,
    pub source_rig: FnvFo3SourceRigAdapterInput,
    pub closure_staged_data_root: PathBuf,
    pub converted_artifacts: Vec<FnvFo3ConvertedArtifact>,
    pub bridge_degradations: Vec<conv_rigs::CreatureDegradationReceipt>,
}

pub(super) struct PreparedCandidate {
    context: CandidateContext,
    recipe: Result<(SourceRigExecutableRecipe, CreatureClosureReceipt), ConversionError>,
}

pub(super) struct PendingCandidate {
    context: CandidateContext,
    paths: Result<(), ConversionError>,
    bridge: SourceRigRecipeBridgeInput,
    runtime_model_closure: Option<SourceRigRuntimeModelClosureReceipt>,
    game: LegacyCreatureGame,
    source_game: &'static str,
}

impl PendingCandidate {
    pub(super) fn finish(
        self,
        field_receipts: impl FnOnce(&mut SourceRigRecipeBridgeInput, &str) -> Vec<conv_rigs::SourceRigFieldReceipt>,
    ) -> PreparedCandidate {
        let Self { context, paths, mut bridge, runtime_model_closure, game, source_game } = self;
        // Keep final recipe failures behind path checks in the adapter's FamilyPreparation blocker.
        let recipe = paths.and_then(|()| {
            bridge.field_receipts = field_receipts(&mut bridge, source_game);
            finish_live_source_rig(bridge, runtime_model_closure, game).map_err(ConversionError::external)
        });
        PreparedCandidate { context, recipe }
    }
}

struct CandidateContext {
    source: StableFormKey,
    family: RigFamilyKey,
    family_matches: bool,
    template_branch: Option<super::templates::LegacyTemplateBranchReceipt>,
    registry_blake3: String,
    source_identity: SourceCreatureIdentity,
    closure_staged_data_root: PathBuf,
    converted_artifacts: Vec<FnvFo3ConvertedArtifact>,
    bridge_degradations: Vec<conv_rigs::CreatureDegradationReceipt>,
}

impl FnvFo3CandidatePreparationInput {
    fn into_parts(self) -> (CandidateContext, FnvFo3SourceRigAdapterInput) {
        let Self { source, family, source_rig, closure_staged_data_root, mut converted_artifacts, bridge_degradations } = self;
        converted_artifacts.sort_by_key(|artifact| canonical_runtime_path(&artifact.runtime_path));
        (CandidateContext {
            source,
            family_matches: family == source_rig.family,
            family,
            template_branch: source_rig.template_branch.clone(),
            registry_blake3: source_rig.registry.content_hash_blake3.clone(),
            source_identity: source_rig.projection.source_primary_identity.clone(),
            closure_staged_data_root, converted_artifacts, bridge_degradations,
        }, source_rig)
    }

    /// Everything whose failure drops the candidate; [`PendingCandidate::finish`] builds the recipe.
    pub(super) fn prepare_live(self, expected_registry_hash: &str, source_game: &'static str) -> Result<PendingCandidate, ConversionError> {
        let (context, mut source_rig) = self.into_parts();
        let paths = validate_family_paths(&context, &source_rig);
        let game = source_rig.family.game;
        let runtime_model_closure = source_rig.runtime_model_closure.take();
        let bridge = build_fnv_fo3_source_rig_bridge_input_prevalidated(source_rig, expected_registry_hash)
            .map_err(ConversionError::external)?;
        Ok(PendingCandidate { context, paths, bridge, runtime_model_closure, game, source_game })
    }

    fn prepare(self, expected_registry_hash: &str) -> PreparedCandidate {
        let (context, source_rig) = self.into_parts();
        let recipe = validate_family_paths(&context, &source_rig).and_then(|()| {
            let closure = source_rig.creature_closure.clone();
            build_fnv_fo3_source_rig_executable_recipe_prevalidated(source_rig, expected_registry_hash)
                .map(|recipe| (recipe, closure)).map_err(ConversionError::external)
        });
        PreparedCandidate { context, recipe }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum FnvFo3CandidateBlocker {
    Dependency(CreatureDependencyBlocker),
    RecordDisposition { detail: String },
    FamilyDisposition { detail: String },
    MissingCandidatePreparation,
    FamilyPreparation { detail: String },
    MissingPrimaryNpcReservation,
    InvalidPrimaryNpcReservation { detail: String },
    RecordProjection { detail: String },
    AssetPreparation { detail: String },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "disposition", rename_all = "snake_case")]
pub enum FnvFo3CandidateDisposition {
    Ready {
        additional_branches: Vec<FnvFo3PreparedBranch>,
        recipe: SourceRigExecutableRecipe,
        closure: CreatureClosureReceipt,
        closure_staged_data_root: PathBuf,
        converted_artifacts: Vec<FnvFo3ConvertedArtifact>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        bridge_degradations: Vec<conv_rigs::CreatureDegradationReceipt>,
    },
    Blocked {
        reasons: Vec<FnvFo3CandidateBlocker>,
    },
    Accounted {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FnvFo3PreparedBranch {
    pub family_id: String,
    pub recipe: SourceRigExecutableRecipe,
    pub closure: CreatureClosureReceipt,
    pub closure_staged_data_root: PathBuf,
    pub converted_artifacts: Vec<FnvFo3ConvertedArtifact>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FnvFo3CandidatePreparation {
    pub source: StableFormKey,
    pub source_key: String,
    pub provenance: CreatureProvenance,
    pub output_slug: String,
    pub family_id: String,
    pub publish_root: PathBuf,
    pub dependency_seed_form_keys: Vec<StableFormKey>,
    pub dependency_records: Vec<RuntimeDependencyRecordReceipt>,
    pub disposition: FnvFo3CandidateDisposition,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FnvFo3PreparationRegistry {
    pub schema_version: u32,
    pub candidates: Vec<FnvFo3CandidatePreparation>,
    pub candidate_count: usize,
    pub ready_count: usize,
    pub accounted_count: usize,
    pub blocked_count: usize,
    pub content_hash_blake3: String,
    /// Keys the preparations resolved on their copy of the mapper, for the run's registry.
    #[serde(skip)]
    pub converter_ids: Vec<conv_core::converter_ids::RegistryEntry>,
}

impl FnvFo3PreparationRegistry {
    pub fn validate(&self) -> Result<(), FnvFo3AdapterError> {
        self.validate_structure()?;
        let actual = preparation_hash(self)?;
        if self.content_hash_blake3 != actual {
            return Err(FnvFo3AdapterError::HashMismatch {
                expected: self.content_hash_blake3.clone(),
                actual,
            });
        }
        Ok(())
    }

    fn validate_structure(&self) -> Result<(), FnvFo3AdapterError> {
        if self.schema_version != FNV_FO3_PREPARATION_SCHEMA_VERSION
            || self.candidate_count != self.candidates.len()
            || self.ready_count + self.accounted_count + self.blocked_count != self.candidate_count
            || self.ready_count
                != self
                    .candidates
                    .iter()
                    .filter(|candidate| {
                        matches!(
                            candidate.disposition,
                            FnvFo3CandidateDisposition::Ready { .. }
                        )
                    })
                    .count()
            || self.accounted_count
                != self
                    .candidates
                    .iter()
                    .filter(|candidate| {
                        matches!(
                            candidate.disposition,
                            FnvFo3CandidateDisposition::Accounted { .. }
                        )
                    })
                    .count()
            || !strictly_sorted_unique(self.candidates.iter().map(|candidate| &candidate.source))
        {
            return Err(FnvFo3AdapterError::InvalidInput(
                "preparation terminal accounting is not canonical".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum FnvFo3AdapterError {
    #[error(transparent)]
    Dependency(#[from] CreatureDependencyError),
    #[error(transparent)]
    Recipe(#[from] CreatureRecipeBuildError),
    #[error("invalid FNV/FO3 preparation input: {0}")]
    InvalidInput(String),
    #[error("FNV/FO3 preparation hash mismatch: expected {expected}, actual {actual}")]
    HashMismatch { expected: String, actual: String },
    #[error("FNV/FO3 preparation is not serializable: {0}")]
    Serialization(String),
}


pub fn build_fnv_fo3_candidate_preparations_with_live_blockers(
    dependency_registry: &FnvFo3CreatureDependencyRegistry,
    recipe_registry: &CreatureFamilyRecipeRegistry,
    destinations: Vec<FnvFo3CandidateDestination>,
    candidate_inputs: Vec<FnvFo3CandidatePreparationInput>,
    live_blockers: BTreeMap<StableFormKey, Vec<FnvFo3CandidateBlocker>>,
) -> Result<FnvFo3PreparationRegistry, FnvFo3AdapterError> {
    let inputs = candidate_inputs.into_iter().map(|input| input.prepare(&recipe_registry.content_hash_blake3));
    build_preparation_registry(dependency_registry, recipe_registry, destinations, inputs, live_blockers)
}

pub(super) fn build_preparation_registry(
    dependency_registry: &FnvFo3CreatureDependencyRegistry,
    recipe_registry: &CreatureFamilyRecipeRegistry,
    destinations: Vec<FnvFo3CandidateDestination>,
    candidate_inputs: impl IntoIterator<Item = PreparedCandidate>,
    live_blockers: BTreeMap<StableFormKey, Vec<FnvFo3CandidateBlocker>>,
) -> Result<FnvFo3PreparationRegistry, FnvFo3AdapterError> {
    dependency_registry.validate()?;
    recipe_registry.validate()?;

    let destination_by_source = canonical_destinations(destinations, dependency_registry)?;
    let record_by_source = recipe_registry
        .records
        .iter()
        .map(|record| (canonical_recipe_source_key(&record.source), record))
        .collect::<BTreeMap<_, _>>();
    let family_by_rig = recipe_registry
        .families
        .iter()
        .map(|family| (family.rig.clone(), family))
        .collect::<BTreeMap<_, _>>();
    let dependency_records = dependency_registry
        .records
        .iter()
        .map(|record| (record.source.clone(), record))
        .collect::<BTreeMap<_, _>>();
    let mut prepared_candidates = prepare_candidates(recipe_registry, candidate_inputs)?;
    let live_blockers = canonical_live_blockers(live_blockers, dependency_registry)?;

    let mut candidates = Vec::with_capacity(dependency_registry.candidates.len());
    for dependency in &dependency_registry.candidates {
        let destination = &destination_by_source[&dependency.source];
        let mut blockers = dependency
            .blockers
            .iter()
            .cloned()
            .map(FnvFo3CandidateBlocker::Dependency)
            .collect::<BTreeSet<_>>();
        blockers.extend(
            live_blockers
                .get(&dependency.source)
                .into_iter()
                .flatten()
                .cloned(),
        );
        let recipe_source = canonical_recipe_source_key(&dependency.source);
        let record = record_by_source.get(&recipe_source).copied();
        let mut accounted_reason = None;
        let mut family = record.and_then(|record| match &record.disposition {
            CreatureRecordRecipeDisposition::VisualOwner { rig, .. }
            | CreatureRecordRecipeDisposition::Proxy { rig, .. } => Some(rig.clone()),
            CreatureRecordRecipeDisposition::RejectedProxy { blockers: rejected } => {
                accounted_reason = Some(format!("rejected_proxy:{rejected:?}"));
                None
            }
            CreatureRecordRecipeDisposition::Special { reason } => {
                accounted_reason = Some(format!("special:{reason:?}"));
                None
            }
        });
        if record.is_none() {
            blockers.insert(FnvFo3CandidateBlocker::RecordDisposition {
                detail: "recipe_record_missing".to_string(),
            });
        }
        // Moved out, not cloned: each Ready recipe is megabytes and the registry keeps one per candidate.
        let candidate_preparations = prepared_candidates.remove(&dependency.source);
        if let Some(PreparedFamily::Ready { family: template_family, template_branch: Some(_), .. }) = candidate_preparations.as_ref().and_then(|items| items.first()) {
            family = Some(template_family.clone());
            accounted_reason = None;
        }

        if let Some(family) = &family {
            match family_by_rig.get(family).map(|family| &family.disposition) {
                Some(FamilyRecipeDisposition::Ready) => {}
                Some(FamilyRecipeDisposition::Rejected { blockers: rejected }) => {
                    blockers.insert(FnvFo3CandidateBlocker::FamilyDisposition {
                        detail: format!("{rejected:?}"),
                    });
                }
                None => {
                    blockers.insert(FnvFo3CandidateBlocker::FamilyDisposition {
                        detail: "recipe_family_missing".to_string(),
                    });
                }
            }
        }

        let family_id = family
            .as_ref()
            .map(canonical_fnv_fo3_family_id)
            .unwrap_or_else(|| terminal_family_id(dependency));
        let candidate_preparation = candidate_preparations.as_ref().and_then(|items| items.first());
        for preparation in candidate_preparations.iter().flatten() {
            if let PreparedFamily::Blocked(detail) = preparation {
                blockers.insert(FnvFo3CandidateBlocker::FamilyPreparation {
                    detail: detail.clone(),
                });
            }
        }
        if candidate_preparation.is_none() && family.is_some() && blockers.is_empty() {
            blockers.insert(FnvFo3CandidateBlocker::MissingCandidatePreparation);
        }

        let dependency_records = dependency
            .closure_form_keys
            .iter()
            .filter_map(|source| {
                dependency_records
                    .get(source)
                    .map(|record| (*record).clone())
            })
            .collect::<Vec<_>>();
        let disposition = if blockers.is_empty() && accounted_reason.is_some() {
            FnvFo3CandidateDisposition::Accounted {
                reason: accounted_reason.expect("accounted reason was checked"),
            }
        } else if blockers.is_empty() {
            let mut preparations = candidate_preparations.expect("an unblocked candidate has a prepared family").into_iter();
            let Some(PreparedFamily::Ready {
                recipe,
                closure,
                closure_staged_data_root,
                converted_artifacts,
                bridge_degradations,
                ..
            }) = preparations.next()
            else {
                unreachable!("an unblocked candidate has a prepared family")
            };
            FnvFo3CandidateDisposition::Ready {
                additional_branches: preparations.map(|branch| {
                    let PreparedFamily::Ready { recipe, closure, closure_staged_data_root, converted_artifacts, .. } = branch else {
                        unreachable!("all branch blockers were checked")
                    };
                    FnvFo3PreparedBranch {
                        family_id: recipe.batch_intent.family_id.clone(), recipe, closure,
                        closure_staged_data_root, converted_artifacts,
                    }
                }).collect(),
                recipe,
                closure,
                closure_staged_data_root,
                converted_artifacts,
                bridge_degradations,
            }
        } else {
            FnvFo3CandidateDisposition::Blocked {
                reasons: blockers.into_iter().collect(),
            }
        };
        candidates.push(FnvFo3CandidatePreparation {
            source: dependency.source.clone(),
            source_key: dependency.source.to_string(),
            provenance: dependency.provenance.clone(),
            output_slug: destination.output_slug.clone(),
            family_id,
            publish_root: destination.publish_root.clone(),
            dependency_seed_form_keys: dependency.dependency_seed_form_keys.clone(),
            dependency_records,
            disposition,
        });
    }

    let ready_count = candidates
        .iter()
        .filter(|candidate| {
            matches!(
                candidate.disposition,
                FnvFo3CandidateDisposition::Ready { .. }
            )
        })
        .count();
    let accounted_count = candidates
        .iter()
        .filter(|candidate| {
            matches!(
                candidate.disposition,
                FnvFo3CandidateDisposition::Accounted { .. }
            )
        })
        .count();
    let mut registry = FnvFo3PreparationRegistry {
        schema_version: FNV_FO3_PREPARATION_SCHEMA_VERSION,
        candidate_count: candidates.len(),
        ready_count,
        accounted_count,
        blocked_count: candidates.len() - ready_count - accounted_count,
        candidates,
        content_hash_blake3: String::new(),
        converter_ids: Vec::new(),
    };
    registry.content_hash_blake3 = preparation_hash(&registry)?;
    registry.validate_structure()?;
    Ok(registry)
}

fn canonical_live_blockers(
    mut blockers: BTreeMap<StableFormKey, Vec<FnvFo3CandidateBlocker>>,
    dependency_registry: &FnvFo3CreatureDependencyRegistry,
) -> Result<BTreeMap<StableFormKey, Vec<FnvFo3CandidateBlocker>>, FnvFo3AdapterError> {
    let candidates = dependency_registry
        .candidates
        .iter()
        .map(|candidate| &candidate.source)
        .collect::<BTreeSet<_>>();
    if blockers.keys().any(|source| !candidates.contains(source)) {
        return Err(FnvFo3AdapterError::InvalidInput(
            "live preparation blocker names a noncandidate source".to_string(),
        ));
    }
    for reasons in blockers.values_mut() {
        reasons.sort();
        reasons.dedup();
        if reasons.is_empty() {
            return Err(FnvFo3AdapterError::InvalidInput(
                "live preparation blocker set is empty".to_string(),
            ));
        }
    }
    Ok(blockers)
}

#[derive(Clone, Debug)]
enum PreparedFamily {
    Ready {
        family: RigFamilyKey,
        template_branch: Option<super::templates::LegacyTemplateBranchReceipt>,
        recipe: SourceRigExecutableRecipe,
        closure: CreatureClosureReceipt,
        closure_staged_data_root: PathBuf,
        converted_artifacts: Vec<FnvFo3ConvertedArtifact>,
        bridge_degradations: Vec<conv_rigs::CreatureDegradationReceipt>,
    },
    Blocked(String),
}

fn prepare_candidates(
    recipe_registry: &CreatureFamilyRecipeRegistry,
    candidate_inputs: impl IntoIterator<Item = PreparedCandidate>,
) -> Result<BTreeMap<StableFormKey, Vec<PreparedFamily>>, FnvFo3AdapterError> {
    let expected_registry_hash = recipe_registry.content_hash_blake3.clone();
    let mut prepared = BTreeMap::new();
    let record_by_source = recipe_registry
        .records
        .iter()
        .map(|record| (canonical_recipe_source_key(&record.source), record))
        .collect::<BTreeMap<_, _>>();
    let mut groups = BTreeMap::<StableFormKey, Vec<PreparedCandidate>>::new();
    for input in candidate_inputs {
        groups.entry(input.context.source.clone()).or_default().push(input);
    }
    for (source, mut inputs) in groups {
        if inputs.iter().any(|input| input.context.template_branch.is_some()) {
            let branches = inputs.iter().map(|input| input.context.template_branch.as_ref())
                .collect::<Option<Vec<_>>>().ok_or_else(|| FnvFo3AdapterError::InvalidInput("template and non-template preparations cannot share a root".into()))?;
            let first = branches[0];
            let paths = branches.iter().map(|branch| branch.entry_indices.clone()).collect::<BTreeSet<_>>();
            if branches.iter().any(|branch| branch.plan != first.plan || branch.profile().map_or(true, |profile| canonical_recipe_source_key(&profile.root) != canonical_recipe_source_key(&source)))
                || branches.iter().filter(|branch| branch.wrapper).count() != 1
                || paths.len() != branches.len() || paths != first.plan.branch_paths().into_iter().collect() {
                return Err(FnvFo3AdapterError::InvalidInput(format!("template candidate {source} must cover every ordered source branch exactly once")));
            }
            inputs.sort_by_key(|input| {
                let branch = input.context.template_branch.as_ref().unwrap();
                (!branch.wrapper, branch.entry_indices.clone())
            });
        } else if inputs.len() != 1 {
            return Err(FnvFo3AdapterError::InvalidInput(format!("duplicate candidate preparation {source}")));
        }
        let mut preparations = Vec::new();
        for PreparedCandidate { context: input, recipe } in inputs {
        if !input.family_matches {
            return Err(FnvFo3AdapterError::InvalidInput(
                "family preparation and source-rig family differ".to_string(),
            ));
        }
        if input.registry_blake3 != expected_registry_hash {
            return Err(FnvFo3AdapterError::InvalidInput(format!(
                "family {} uses a different recipe registry",
                canonical_fnv_fo3_family_id(&input.family)
            )));
        }
        let template_branch = input.template_branch;
        let owner = template_branch.as_ref().map(|branch| &branch.profile().unwrap().owners[6]).unwrap_or(&input.source);
        let expected_family = record_by_source
            .get(&canonical_recipe_source_key(owner))
            .and_then(|record| match &record.disposition {
                CreatureRecordRecipeDisposition::VisualOwner { rig, .. }
                | CreatureRecordRecipeDisposition::Proxy { rig, .. } => Some(rig),
                CreatureRecordRecipeDisposition::RejectedProxy { .. }
                | CreatureRecordRecipeDisposition::Special { .. } => None,
            });
        let identity = &input.source_identity;
        let identity_matches = if let Some(branch) = template_branch.as_ref().filter(|branch| !branch.wrapper) {
            identity == &branch.generated_identity
        } else {
            identity.local_form_id == input.source.local && identity.plugin.eq_ignore_ascii_case(&input.source.plugin)
        };
        if expected_family != Some(&input.family) || !identity_matches
        {
            return Err(FnvFo3AdapterError::InvalidInput(format!(
                "candidate {} preparation identity or family differs from the recipe registry",
                input.source
            )));
        }
        let preparation = recipe
            .map(|(recipe, closure)| PreparedFamily::Ready {
                family: input.family,
                template_branch,
                recipe,
                closure,
                closure_staged_data_root: input.closure_staged_data_root,
                converted_artifacts: input.converted_artifacts,
                bridge_degradations: input.bridge_degradations,
            })
            .unwrap_or_else(|error| PreparedFamily::Blocked(error.to_string()));
        preparations.push(preparation);
        }
        prepared.insert(source, preparations);
    }
    Ok(prepared)
}

fn validate_family_paths(
    input: &CandidateContext,
    source_rig: &FnvFo3SourceRigAdapterInput,
) -> Result<(), ConversionError> {
    if input.closure_staged_data_root.as_os_str().is_empty() {
        return Err(ConversionError::InvalidData("closure_staged_data_root_empty".to_string()));
    }
    let mut expected = source_rig
        .artifact_receipts
        .iter()
        .map(|receipt| canonical_runtime_path(&receipt.runtime_path))
        .collect::<BTreeSet<_>>();
    if let Some(receipt) = &source_rig.runtime_model_closure {
        expected.extend(
            receipt
                .canonical_target_artifacts().map_err(ConversionError::external)?
                .into_iter()
                .map(|artifact| canonical_runtime_path(&artifact.target_data_path)),
        );
    }
    let actual = input.converted_artifacts
        .iter()
        .map(|artifact| canonical_runtime_path(&artifact.runtime_path))
        .collect::<BTreeSet<_>>();
    if expected != actual
        || actual.len() != input.converted_artifacts.len()
        || input.converted_artifacts
            .iter()
            .any(|artifact| artifact.source_path.as_os_str().is_empty())
    {
        return Err(ConversionError::InvalidData("converted_artifact_path_closure_mismatch".to_string()));
    }
    Ok(())
}

fn canonical_destinations(
    destinations: Vec<FnvFo3CandidateDestination>,
    dependency_registry: &FnvFo3CreatureDependencyRegistry,
) -> Result<BTreeMap<StableFormKey, FnvFo3CandidateDestination>, FnvFo3AdapterError> {
    let mut result = BTreeMap::new();
    for destination in destinations {
        if destination.output_slug.trim().is_empty()
            || destination.publish_root.as_os_str().is_empty()
            || result
                .insert(destination.source.clone(), destination)
                .is_some()
        {
            return Err(FnvFo3AdapterError::InvalidInput(
                "candidate destinations are empty or duplicated".to_string(),
            ));
        }
    }
    let expected = dependency_registry
        .candidates
        .iter()
        .map(|candidate| &candidate.source)
        .collect::<BTreeSet<_>>();
    let actual = result.keys().collect::<BTreeSet<_>>();
    if expected != actual {
        return Err(FnvFo3AdapterError::InvalidInput(
            "candidate destinations do not exactly cover the dependency registry".to_string(),
        ));
    }
    Ok(result)
}

fn terminal_family_id(candidate: &CreatureDependencyCandidateReceipt) -> String {
    format!(
        "{}|terminal|{}",
        match candidate.provenance.game {
            super::catalog::LegacyCreatureGame::Fnv => "fnv",
            super::catalog::LegacyCreatureGame::Fo3 => "fo3",
            super::catalog::LegacyCreatureGame::Oblivion => "oblivion",
        },
        candidate.source
    )
}

fn canonical_runtime_path(path: &str) -> String {
    path.trim().replace('/', "\\").to_ascii_lowercase()
}

fn preparation_hash(registry: &FnvFo3PreparationRegistry) -> Result<String, FnvFo3AdapterError> {
    // Same bytes as serializing the registry with an empty hash, streamed: the Ready registry holds every candidate's
    // recipe, so cloning it and buffering its JSON took >15 GB on the full FNV corpus.
    #[derive(Serialize)]
    struct Unhashed<'a> {
        schema_version: u32,
        candidates: &'a [FnvFo3CandidatePreparation],
        candidate_count: usize,
        ready_count: usize,
        accounted_count: usize,
        blocked_count: usize,
        content_hash_blake3: &'a str,
    }
    let mut hasher = blake3::Hasher::new();
    let mut writer = std::io::BufWriter::with_capacity(1 << 16, &mut hasher);
    serde_json::to_writer(&mut writer, &Unhashed {
        schema_version: registry.schema_version,
        candidates: &registry.candidates,
        candidate_count: registry.candidate_count,
        ready_count: registry.ready_count,
        accounted_count: registry.accounted_count,
        blocked_count: registry.blocked_count,
        content_hash_blake3: "",
    })
    .map_err(|error| FnvFo3AdapterError::Serialization(error.to_string()))?;
    std::io::Write::flush(&mut writer).map_err(|error| FnvFo3AdapterError::Serialization(error.to_string()))?;
    drop(writer);
    Ok(hasher.finalize().to_hex().to_string())
}

fn strictly_sorted_unique<'a, T: Ord + 'a>(values: impl Iterator<Item = &'a T>) -> bool {
    let values = values.collect::<Vec<_>>();
    values.windows(2).all(|pair| pair[0] < pair[1])
}

impl std::fmt::Display for FnvFo3CandidateBlocker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for FnvFo3CandidateBlocker {}
