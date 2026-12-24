//! Canonical, read-only FNV/FO3 creature-family evidence recipes. It converts an explicit winning-record corpus and indexed
//! source evidence into a stable registry, without phase or publication wiring.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use conv_legacy_model::record::Record;
use conv_rigs::race_data::{
    Fo4RaceDataDerivation, Fo4RaceDataScalePolicy, RaceDataEvidenceField,
    SourceFamilyRaceDataEvidence, derive_fo4_race_data,
};
use conv_legacy_model::sym::StringInterner;

use super::legacy::LegacyRecordSource;
use super::catalog::{
    BodyVariantKey, CreatureCorpusPlan, CreatureDisposition,
    CreatureProvenance, LegacyCreatureGame, ProxyBlocker, ProxyReadiness,
    RigFamilyKey, SpecialCreatureReason, StableFormKey,
};
use super::motion::{
    BindingCompatibility, CreatureFamilyMotionSet, CreatureMotionCatalogError,
    CreatureMotionFamilyEvidence, KfParseEvidence, MotionCandidate, MotionRole, RoleReadiness,
    RootMotionEvidence, build_creature_motion_catalog,
};
use super::race_data::{
    CreatureRaceDataEvidence, FamilyRaceDataSelection, LegacyMovementBaseSettings,
    LegacyRaceDataEvidenceInputs, RaceDataFidelityReceipt, build_family_race_data_selections,
    load_creature_record_race_data_evidence, load_legacy_movement_base_settings,
};

pub const CREATURE_RECIPE_SCHEMA_VERSION: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexedAssetKind {
    Skeleton,
    Body,
    Kf,
    Material,
    Texture,
    Ragdoll,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedSourceAssetEvidence {
    pub game: LegacyCreatureGame,
    pub path: String,
    pub kind: IndexedAssetKind,
    pub content_hash_blake3: String,
    pub dependencies: Vec<String>,
    /// Exact roots decoded from a skeleton NIF. Non-skeleton assets leave this empty; a family skeleton must expose exactly one
    /// actual root.
    pub root_nodes: Vec<String>,
    /// Exact `hkaSkeleton.name` reconstructed from this skeleton; never inferred from the asset path.
    pub skeleton_runtime_name: Option<String>,
    pub skeleton_float_slots: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreatureGraphCapability {
    PassiveGround,
    GroundMelee,
    GroundRangedProjectile,
    GroundMeleeRanged,
    GroundSwim,
    GroundFly,
    Swim,
    Fly,
    StationaryTurret,
    RobotContinuousAttack,
    HumanoidWeaponOverlay,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatureGraphContractEvidence {
    pub rig: RigFamilyKey,
    pub capability: CreatureGraphCapability,
    pub required_roles: Vec<MotionRole>,
    pub requires_ragdoll: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RagdollMode {
    EmbeddedSkeleton,
    ExternalAsset,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "capability", rename_all = "snake_case")]
pub enum RagdollCapabilityEvidence {
    Supported {
        rig: RigFamilyKey,
        mode: RagdollMode,
        owner_asset: String,
    },
    ExplicitlyUnsupported {
        rig: RigFamilyKey,
        reason: String,
    },
}

impl RagdollCapabilityEvidence {
    fn rig(&self) -> &RigFamilyKey {
        match self {
            Self::Supported { rig, .. } | Self::ExplicitlyUnsupported { rig, .. } => rig,
        }
    }
}

#[derive(Clone, Copy)]
pub struct CreatureRecipeBuildInput<'a> {
    /// Built with the mesh root: an Oblivion body variant depends on which NIFZ parts exist on disk.
    pub catalog: &'a CreatureCorpusPlan,
    pub winning_records: &'a [LegacyRecordSource<'a>],
    pub indexed_assets: &'a [IndexedSourceAssetEvidence],
    pub motion_families: &'a [CreatureMotionFamilyEvidence],
    pub graph_contracts: &'a [CreatureGraphContractEvidence],
    pub ragdoll_evidence: &'a [RagdollCapabilityEvidence],
    pub race_data: LegacyRaceDataEvidenceInputs<'a>,
    pub race_data_policy: &'a Fo4RaceDataScalePolicy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "disposition", rename_all = "snake_case")]
pub enum CreatureRecordRecipeDisposition {
    VisualOwner {
        rig: RigFamilyKey,
        body: BodyVariantKey,
    },
    Proxy {
        rig: RigFamilyKey,
        terminal_visual_owners: Vec<StableFormKey>,
    },
    RejectedProxy {
        blockers: Vec<RecordRecipeBlocker>,
    },
    Special {
        reason: SpecialCreatureReason,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RecordRecipeBlocker {
    Catalog(ProxyBlocker),
    MissingTerminalOwner(StableFormKey),
    TerminalOwnerIsNotVisual(StableFormKey),
    RequiresLeveledTemplateProjection(Vec<StableFormKey>),
    AmbiguousFamilies(Vec<RigFamilyKey>),
    NoResolvedFamily,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatureRecordRecipeEntry {
    pub source: StableFormKey,
    pub editor_id: Option<String>,
    pub provenance: CreatureProvenance,
    pub record_dependencies: Vec<StableFormKey>,
    pub disposition: CreatureRecordRecipeDisposition,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovementSettingsReceipt {
    pub game: LegacyCreatureGame,
    pub f_move_base_speed_source: StableFormKey,
    pub locomotion_multiplier_source: StableFormKey,
    pub f_move_base_speed_bits: u32,
    pub locomotion_multiplier_bits: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oblivion_walk_min: Option<(StableFormKey, u32)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FamilyRaceDataRecipe {
    pub selection: FamilyRaceDataSelection,
    pub scale_policy: Fo4RaceDataScalePolicy,
    pub measured_evidence: SourceFamilyRaceDataEvidence,
    pub derivation: Fo4RaceDataDerivation,
    pub policy_receipts: Vec<RaceDataFidelityReceipt>,
    pub movement_settings: MovementSettingsReceipt,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RequiredMotionRoleRecipe {
    pub role: MotionRole,
    pub candidates: Vec<MotionCandidate>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecursiveAssetClaim {
    pub root: String,
    pub closure: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalAssetClaim {
    pub game: LegacyCreatureGame,
    pub path: String,
    pub kind: IndexedAssetKind,
    pub content_hash_blake3: String,
    pub dependencies: Vec<String>,
    pub root_nodes: Vec<String>,
    pub skeleton_runtime_name: Option<String>,
    pub skeleton_float_slots: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum FamilyRecipeBlocker {
    MissingGraphContract,
    DuplicateGraphContract,
    MissingRagdollEvidence,
    DuplicateRagdollEvidence,
    UnsupportedGraphCapability(CreatureGraphCapability),
    MissingCapabilityRole(MotionRole),
    UnexpectedCapabilityRole(MotionRole),
    DuplicateCapabilityRole(MotionRole),
    MissingMotionFamily,
    MotionFamilyNotReady(String),
    MissingRequiredRole(MotionRole),
    AmbiguousRequiredRole {
        role: MotionRole,
        candidates: Vec<String>,
    },
    FilenameOnlyRoleEvidence {
        role: MotionRole,
        source_kf: String,
    },
    InvalidMotionEvidence {
        source_kf: String,
        detail: String,
    },
    MissingIdleRecord(StableFormKey),
    WrongIdleSignature {
        source: StableFormKey,
        signature: String,
    },
    MissingAsset(String),
    AmbiguousAsset(String),
    InvalidAssetEvidence {
        path: String,
        detail: String,
    },
    AssetGameMismatch {
        path: String,
        expected: LegacyCreatureGame,
        actual: LegacyCreatureGame,
    },
    AssetKindMismatch {
        path: String,
        expected: IndexedAssetKind,
        actual: IndexedAssetKind,
    },
    MissingActualRoot(String),
    AmbiguousActualRoot {
        path: String,
        roots: Vec<String>,
    },
    MissingFamilySelection,
    DuplicateFamilySelection,
    MissingRigRaceData,
    DuplicateRigRaceData,
    MissingBodyRaceData,
    DuplicateBodyRaceData,
    MissingControllerRaceData,
    DuplicateControllerRaceData,
    MissingCreatureRaceData,
    DuplicateCreatureRaceData,
    MissingRaceDataFields(Vec<RaceDataEvidenceField>),
    InvalidRaceData(String),
    MissingCapsule,
    MissingMovementSettings(LegacyCreatureGame),
    AmbiguousMovementSettings(LegacyCreatureGame),
    InvalidMovementSettings(LegacyCreatureGame),
    MissingRagdollOwner(String),
    RagdollOwnerKindMismatch {
        path: String,
        actual: IndexedAssetKind,
    },
    RagdollRequiredButUnsupported,
    UnsupportedOverlayChannels(String),
    MissingScalarSlotEvidence(String),
    WeaponEvidence(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "disposition", rename_all = "snake_case")]
pub enum FamilyRecipeDisposition {
    Ready,
    Rejected { blockers: Vec<FamilyRecipeBlocker> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreatureFamilyRecipeJob {
    pub rig: RigFamilyKey,
    pub source_plugins: Vec<String>,
    pub members: Vec<StableFormKey>,
    pub actual_root_node: Option<String>,
    pub body_variants: Vec<BodyVariantKey>,
    pub graph_contract: Option<CreatureGraphContractEvidence>,
    pub indexed_motion_evidence: Option<CreatureMotionFamilyEvidence>,
    pub motion_evidence: Option<CreatureFamilyMotionSet>,
    pub required_motion: Vec<RequiredMotionRoleRecipe>,
    pub ragdoll: Option<RagdollCapabilityEvidence>,
    pub race_data: Option<FamilyRaceDataRecipe>,
    pub recursive_asset_claims: Vec<RecursiveAssetClaim>,
    pub assets: Vec<CanonicalAssetClaim>,
    pub disposition: FamilyRecipeDisposition,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatureRecipeAccounting {
    pub winning_creatures: usize,
    pub record_dispositions: usize,
    pub fnv_creatures: usize,
    pub fo3_creatures: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub oblivion_creatures: usize,
    pub rig_families: usize,
    pub family_jobs: usize,
    pub ready_families: usize,
    pub rejected_families: usize,
}

fn is_zero(value: &usize) -> bool { *value == 0 }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatureFamilyRecipeRegistry {
    pub schema_version: u32,
    pub records: Vec<CreatureRecordRecipeEntry>,
    pub families: Vec<CreatureFamilyRecipeJob>,
    pub accounting: CreatureRecipeAccounting,
    pub content_hash_blake3: String,
}

impl CreatureFamilyRecipeRegistry {


    pub fn validate(&self) -> Result<(), CreatureRecipeBuildError> {
        self.validate_structure()?;
        let actual = self.compute_content_hash_blake3()?;
        if self.content_hash_blake3 != actual {
            return Err(CreatureRecipeBuildError::HashMismatch {
                expected: self.content_hash_blake3.clone(),
                actual,
            });
        }
        Ok(())
    }

    fn validate_structure(&self) -> Result<(), CreatureRecipeBuildError> {
        if self.schema_version != CREATURE_RECIPE_SCHEMA_VERSION {
            return Err(CreatureRecipeBuildError::InvalidRegistry(format!(
                "unsupported schema version {}; expected {}",
                self.schema_version, CREATURE_RECIPE_SCHEMA_VERSION
            )));
        }
        if !strictly_sorted_unique(self.records.iter().map(|record| &record.source)) {
            return Err(CreatureRecipeBuildError::InvalidRegistry(
                "record order is not canonical and unique".to_string(),
            ));
        }
        if !strictly_sorted_unique(self.families.iter().map(|family| &family.rig)) {
            return Err(CreatureRecipeBuildError::InvalidRegistry(
                "family order is not canonical and unique".to_string(),
            ));
        }
        let expected_accounting = account(&self.records, &self.families);
        validate_accounting(&expected_accounting)?;
        if self.accounting != expected_accounting {
            return Err(CreatureRecipeBuildError::InvalidRegistry(
                "accounting differs from record and family dispositions".to_string(),
            ));
        }
        validate_registry_references_and_order(self)?;
        if !canonical_blake3_hash(&self.content_hash_blake3) {
            return Err(CreatureRecipeBuildError::InvalidRegistry(
                "registry content hash is not lowercase 64-hex BLAKE3".to_string(),
            ));
        }
        Ok(())
    }

    pub fn canonical_hash_blake3(&self) -> Result<String, CreatureRecipeBuildError> {
        self.validate()?;
        Ok(self.content_hash_blake3.clone())
    }

    fn compute_content_hash_blake3(&self) -> Result<String, CreatureRecipeBuildError> {
        let mut unhashed = self.clone();
        unhashed.content_hash_blake3.clear();
        let bytes = serde_json::to_vec(&unhashed)
            .map_err(|error| CreatureRecipeBuildError::Serialization(error.to_string()))?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum CreatureRecipeBuildError {
    #[error(transparent)]
    Motion(#[from] CreatureMotionCatalogError),
    #[error("recipe accounting drifted: {0}")]
    Accounting(String),
    #[error("creature recipe registry is invalid: {0}")]
    InvalidRegistry(String),
    #[error("creature recipe content hash mismatch: expected {expected}, actual {actual}")]
    HashMismatch { expected: String, actual: String },
    #[error("recipe evidence is not JSON-serializable: {0}")]
    Serialization(String),
}


pub fn build_creature_family_recipe(
    input: CreatureRecipeBuildInput<'_>,
    interner: &StringInterner,
) -> Result<CreatureFamilyRecipeRegistry, CreatureRecipeBuildError> {
    let catalog = input.catalog;
    let motion_catalog = build_creature_motion_catalog(input.motion_families)?;
    let winning_records = select_explicit_winners(input.winning_records, interner);
    let source_crea = catalog
        .records
        .iter()
        .filter_map(|entry| {
            winning_records
                .get(&entry.source)
                .map(|winner| (*winner).clone())
        })
        .collect::<Vec<Record>>();
    let generated_selections;
    let selections = if input.race_data.selections.is_empty() {
        generated_selections = build_family_race_data_selections(catalog);
        generated_selections.as_slice()
    } else {
        input.race_data.selections
    };
    let loaded_creatures =
        load_creature_record_race_data_evidence(catalog, selections, &source_crea, interner);
    let movement = load_legacy_movement_base_settings(catalog, input.winning_records, interner);
    let assets = AssetIndex::new(input.indexed_assets);

    let records = build_record_entries(catalog);
    let graph_contracts = grouped_by_rig(input.graph_contracts, |entry| &entry.rig);
    let ragdolls = grouped_by_rig(input.ragdoll_evidence, RagdollCapabilityEvidence::rig);
    let motion_families = motion_catalog
        .families
        .iter()
        .map(|family| (family.rig.clone(), family))
        .collect::<BTreeMap<_, _>>();

    let mut families = Vec::with_capacity(catalog.rig_families.len());
    for family in &catalog.rig_families {
        let mut blockers = Vec::new();
        let mut graph_contract = exactly_one(
            graph_contracts.get(&family.key),
            &mut blockers,
            FamilyRecipeBlocker::MissingGraphContract,
            FamilyRecipeBlocker::DuplicateGraphContract,
        )
        .cloned();
        if let Some(contract) = &mut graph_contract {
            contract.required_roles.sort();
            for pair in contract.required_roles.windows(2) {
                if pair[0] == pair[1] {
                    blockers.push(FamilyRecipeBlocker::DuplicateCapabilityRole(pair[0]));
                }
            }
            contract.required_roles.dedup();
        }
        let ragdoll = exactly_one(
            ragdolls.get(&family.key),
            &mut blockers,
            FamilyRecipeBlocker::MissingRagdollEvidence,
            FamilyRecipeBlocker::DuplicateRagdollEvidence,
        )
        .cloned();
        if let Some(contract) = &graph_contract {
            validate_graph_contract(contract, &mut blockers);
        }

        let motion = motion_families.get(&family.key).copied();
        if motion.is_none() {
            blockers.push(FamilyRecipeBlocker::MissingMotionFamily);
        }
        if let Some(overflow) = input
            .motion_families
            .iter()
            .find(|evidence| evidence.rig == family.key)
            .and_then(|evidence| evidence.weapon_blocker.clone())
        {
            blockers.push(FamilyRecipeBlocker::WeaponEvidence(overflow));
        }
        let mut complete_motion = motion.cloned();
        if let Some(motion) = &mut complete_motion {
            normalize_and_validate_motion_family(
                family.key.game,
                motion,
                &winning_records,
                &mut blockers,
            );
        }
        let mut indexed_motion_evidence = input
            .motion_families
            .iter()
            .find(|evidence| evidence.rig == family.key)
            .cloned();
        if let Some(evidence) = &mut indexed_motion_evidence {
            normalize_and_validate_indexed_motion(evidence, &winning_records, &mut blockers);
        }
        let required_motion = match (&graph_contract, motion) {
            (Some(contract), Some(motion)) => build_required_motion(
                family.key.game,
                contract,
                motion,
                &winning_records,
                &mut blockers,
            ),
            _ => Vec::new(),
        };

        let family_bodies = catalog
            .body_variants
            .iter()
            .filter(|body| body.key.rig == family.key)
            .map(|body| body.key.clone())
            .collect::<Vec<_>>();
        let mut asset_roots = vec![(family.key.skeleton_path.clone(), IndexedAssetKind::Skeleton)];
        asset_roots.extend(
            family_bodies
                .iter()
                .flat_map(|body| body.body_paths.iter().cloned())
                .filter(|path| assets.unique(family.key.game, path).is_some())
                .map(|path| (path, IndexedAssetKind::Body)),
        );
        if let Some(evidence) = input
            .motion_families
            .iter()
            .find(|evidence| evidence.rig == family.key)
        {
            asset_roots.extend(
                evidence
                    .referenced_kfs
                    .iter()
                    .cloned()
                    .map(|path| (path, IndexedAssetKind::Kf)),
            );
        }
        if let Some(RagdollCapabilityEvidence::Supported {
            mode, owner_asset, ..
        }) = &ragdoll
        {
            let expected = match mode {
                RagdollMode::EmbeddedSkeleton => IndexedAssetKind::Skeleton,
                RagdollMode::ExternalAsset => IndexedAssetKind::Ragdoll,
            };
            asset_roots.push((owner_asset.clone(), expected));
        }
        let (actual_root_node, recursive_asset_claims, claimed_assets) = assets.claim_family(
            family.key.game,
            &family.key.skeleton_path,
            &asset_roots,
            &mut blockers,
        );
        validate_ragdoll(&ragdoll, &graph_contract, &assets, &mut blockers);

        let race_data = build_family_race_recipe(
            &family.key,
            selections,
            input.race_data,
            &loaded_creatures.creatures,
            &loaded_creatures.fidelity_receipts,
            &movement.settings,
            input.race_data_policy,
            &mut blockers,
        );
        blockers.sort();
        blockers.dedup();
        let source_plugins = family
            .members
            .iter()
            .filter_map(|member| catalog.record(member))
            .map(|record| record.provenance.source_plugin.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        families.push(CreatureFamilyRecipeJob {
            rig: family.key.clone(),
            source_plugins,
            members: family.members.clone(),
            actual_root_node,
            body_variants: family_bodies,
            graph_contract,
            indexed_motion_evidence,
            motion_evidence: complete_motion,
            required_motion,
            ragdoll,
            race_data,
            recursive_asset_claims,
            assets: claimed_assets,
            disposition: if blockers.is_empty() {
                FamilyRecipeDisposition::Ready
            } else {
                FamilyRecipeDisposition::Rejected { blockers }
            },
        });
    }
    families.sort_by(|left, right| left.rig.cmp(&right.rig));

    let accounting = account(&records, &families);
    validate_accounting(&accounting)?;
    let mut registry = CreatureFamilyRecipeRegistry {
        schema_version: CREATURE_RECIPE_SCHEMA_VERSION,
        records,
        families,
        accounting,
        content_hash_blake3: String::new(),
    };
    registry.content_hash_blake3 = registry.compute_content_hash_blake3()?;
    registry.validate_structure()?;
    Ok(registry)
}

fn build_record_entries(
    catalog: &super::catalog::CreatureCorpusPlan,
) -> Vec<CreatureRecordRecipeEntry> {
    let mut records = catalog
        .records
        .iter()
        .map(|record| {
            let disposition = match &record.disposition {
                CreatureDisposition::VisualOwner { rig, body } => {
                    CreatureRecordRecipeDisposition::VisualOwner {
                        rig: rig.clone(),
                        body: body.clone(),
                    }
                }
                CreatureDisposition::Special { reason } => {
                    CreatureRecordRecipeDisposition::Special {
                        reason: reason.clone(),
                    }
                }
                CreatureDisposition::Proxy {
                    terminal_visual_owners,
                    readiness,
                } => {
                    let mut blockers = match readiness {
                        ProxyReadiness::Ready => Vec::new(),
                        ProxyReadiness::Blocked(blockers) => blockers
                            .iter()
                            .cloned()
                            .map(RecordRecipeBlocker::Catalog)
                            .collect(),
                    };
                    if terminal_visual_owners.len() > 1 {
                        blockers.push(RecordRecipeBlocker::RequiresLeveledTemplateProjection(
                            terminal_visual_owners.clone(),
                        ));
                    }
                    let mut rigs = BTreeSet::new();
                    for owner in terminal_visual_owners {
                        match catalog.record(owner) {
                            None => blockers
                                .push(RecordRecipeBlocker::MissingTerminalOwner(owner.clone())),
                            Some(owner_record) => match &owner_record.disposition {
                                CreatureDisposition::VisualOwner { rig, .. } => {
                                    rigs.insert(rig.clone());
                                }
                                _ => blockers.push(RecordRecipeBlocker::TerminalOwnerIsNotVisual(
                                    owner.clone(),
                                )),
                            },
                        }
                    }
                    if blockers.is_empty() && rigs.len() == 1 {
                        CreatureRecordRecipeDisposition::Proxy {
                            rig: rigs.into_iter().next().expect("one proxy family"),
                            terminal_visual_owners: terminal_visual_owners.clone(),
                        }
                    } else {
                        if blockers.is_empty() {
                            if rigs.is_empty() {
                                blockers.push(RecordRecipeBlocker::NoResolvedFamily);
                            } else {
                                blockers.push(RecordRecipeBlocker::AmbiguousFamilies(
                                    rigs.into_iter().collect(),
                                ));
                            }
                        }
                        blockers.sort();
                        blockers.dedup();
                        CreatureRecordRecipeDisposition::RejectedProxy { blockers }
                    }
                }
            };
            CreatureRecordRecipeEntry {
                source: record.source.clone(),
                editor_id: record.editor_id.clone(),
                provenance: record.provenance.clone(),
                record_dependencies: record.record_dependencies.clone(),
                disposition,
            }
        })
        .collect::<Vec<_>>();
    records.sort_by(|left, right| left.source.cmp(&right.source));
    records
}

fn build_required_motion(
    game: LegacyCreatureGame,
    contract: &CreatureGraphContractEvidence,
    motion: &CreatureFamilyMotionSet,
    winning_records: &BTreeMap<StableFormKey, &Record>,
    blockers: &mut Vec<FamilyRecipeBlocker>,
) -> Vec<RequiredMotionRoleRecipe> {
    let mut recipes = Vec::new();
    for role in &contract.required_roles {
        let Some(role_evidence) = motion.role(*role) else {
            blockers.push(FamilyRecipeBlocker::MissingRequiredRole(*role));
            continue;
        };
        match &role_evidence.readiness {
            RoleReadiness::Missing => {
                blockers.push(FamilyRecipeBlocker::MissingRequiredRole(*role));
                continue;
            }
            RoleReadiness::Ready | RoleReadiness::Ambiguous(_) => {}
        }
        let mut candidates = role_evidence.candidates.clone();
        for candidate in &mut candidates {
            normalize_candidate(candidate);
            validate_candidate(
                game,
                &contract.rig.skeleton_path,
                *role,
                candidate,
                winning_records,
                blockers,
            );
        }
        recipes.push(RequiredMotionRoleRecipe {
            role: *role,
            candidates,
        });
    }
    recipes.sort_by_key(|recipe| recipe.role);
    recipes
}

fn validate_candidate(
    game: LegacyCreatureGame,
    skeleton_path: &str,
    role: MotionRole,
    candidate: &MotionCandidate,
    winning_records: &BTreeMap<StableFormKey, &Record>,
    blockers: &mut Vec<FamilyRecipeBlocker>,
) {
    if candidate.source_game != game {
        blockers.push(FamilyRecipeBlocker::InvalidMotionEvidence {
            source_kf: candidate.source_kf.clone(),
            detail: "KF provenance does not match the rig family".to_string(),
        });
    }
    if blank(&candidate.source_kf) || blank(&candidate.sequence_name) {
        blockers.push(FamilyRecipeBlocker::InvalidMotionEvidence {
            source_kf: candidate.source_kf.clone(),
            detail: "KF path and sequence name must be explicit".to_string(),
        });
    }
    if candidate.binding.compatibility != BindingCompatibility::Verified
        || blank(&candidate.binding.source_skeleton_path)
    {
        blockers.push(FamilyRecipeBlocker::InvalidMotionEvidence {
            source_kf: candidate.source_kf.clone(),
            detail: "skeleton binding is not explicitly verified".to_string(),
        });
    }
    if canonical_path(&candidate.binding.source_skeleton_path) != canonical_path(skeleton_path) {
        blockers.push(FamilyRecipeBlocker::InvalidMotionEvidence {
            source_kf: candidate.source_kf.clone(),
            detail: "KF binding skeleton does not match the rig family".to_string(),
        });
    }
    if candidate.binding.float_track_count > 0 && candidate.binding.required_float_slots.is_empty()
    {
        blockers.push(FamilyRecipeBlocker::MissingScalarSlotEvidence(
            candidate.source_kf.clone(),
        ));
    }
    match &candidate.root_motion {
        RootMotionEvidence::Unknown | RootMotionEvidence::Unsupported { .. } => {
            blockers.push(FamilyRecipeBlocker::InvalidMotionEvidence {
                source_kf: candidate.source_kf.clone(),
                detail: "root motion is missing or unsupported".to_string(),
            });
        }
        RootMotionEvidence::Planar {
            accum_root,
            distance,
            yaw_radians,
        } if blank(accum_root) || !distance.is_finite() || !yaw_radians.is_finite() => {
            blockers.push(FamilyRecipeBlocker::InvalidMotionEvidence {
                source_kf: candidate.source_kf.clone(),
                detail: "planar root motion is malformed".to_string(),
            });
        }
        _ => {}
    }
    let _ = (role, winning_records);
}

fn normalize_and_validate_motion_family(
    _game: LegacyCreatureGame,
    motion: &mut CreatureFamilyMotionSet,
    _winning_records: &BTreeMap<StableFormKey, &Record>,
    _blockers: &mut Vec<FamilyRecipeBlocker>,
) {
    motion
        .kf_accounting
        .sort_by(|left, right| left.source_kf.cmp(&right.source_kf));
    for role in &mut motion.roles {
        for candidate in &mut role.candidates {
            normalize_candidate(candidate);
        }
    }
    motion.roles.sort_by_key(|role| role.role);
}

fn normalize_and_validate_indexed_motion(
    evidence: &mut CreatureMotionFamilyEvidence,
    winning_records: &BTreeMap<StableFormKey, &Record>,
    blockers: &mut Vec<FamilyRecipeBlocker>,
) {
    evidence
        .referenced_kfs
        .sort_by_key(|path| canonical_path(path).unwrap_or_else(|| path.to_ascii_lowercase()));
    evidence.creature_traits.sort_by(|left, right| {
        left.motion_trait
            .cmp(&right.motion_trait)
            .then_with(|| left.source_creature.cmp(&right.source_creature))
            .then_with(|| left.field.cmp(&right.field))
            .then_with(|| left.value.cmp(&right.value))
    });
    for trait_evidence in &evidence.creature_traits {
        if blank(&trait_evidence.field)
            || blank(&trait_evidence.value)
            || !winning_records.contains_key(&trait_evidence.source_creature)
        {
            blockers.push(FamilyRecipeBlocker::InvalidMotionEvidence {
                source_kf: evidence.rig.skeleton_path.clone(),
                detail: "creature trait lacks an explicit source record, field, or value"
                    .to_string(),
            });
        }
    }
    for kf in &mut evidence.kf_evidence {
        kf.idle_claims
            .sort_by(|left, right| left.source_idle.cmp(&right.source_idle));
        if kf.source_game != evidence.rig.game || canonical_path(&kf.source_kf).is_none() {
            blockers.push(FamilyRecipeBlocker::InvalidMotionEvidence {
                source_kf: kf.source_kf.clone(),
                detail: "KF path or game provenance is invalid".to_string(),
            });
        }
        match &mut kf.sequence {
            KfParseEvidence::Parsed(sequence) => {
                sequence.text_keys.sort_by(|left, right| {
                    left.time
                        .total_cmp(&right.time)
                        .then_with(|| left.text.cmp(&right.text))
                });
                sequence.binding.controller_types.sort();
                sequence.binding.interpolator_types.sort();
                sequence.binding.target_names.sort();
                if blank(&sequence.name)
                    || !sequence.start_time.is_finite()
                    || !sequence.stop_time.is_finite()
                    || !sequence.frequency.is_finite()
                    || sequence.stop_time < sequence.start_time
                    || sequence.frequency <= 0.0
                {
                    blockers.push(FamilyRecipeBlocker::InvalidMotionEvidence {
                        source_kf: kf.source_kf.clone(),
                        detail: "sequence identity or timing is invalid".to_string(),
                    });
                }
            }
            KfParseEvidence::MissingAsset | KfParseEvidence::ParseFailed(_) => {}
        }
        for claim in &kf.idle_claims {
            match winning_records.get(&claim.source_idle) {
                Some(record) if record.sig.as_str() == "IDLE" => {},
                Some(record) => blockers.push(FamilyRecipeBlocker::WrongIdleSignature {
                    source: claim.source_idle.clone(), signature: record.sig.as_str().to_string(),
                }),
                None => blockers.push(FamilyRecipeBlocker::MissingIdleRecord(claim.source_idle.clone())),
            }
            for node in &claim.ancestry {
                match winning_records.get(&node.form_key) {
                    None => blockers.push(FamilyRecipeBlocker::MissingIdleRecord(
                        node.form_key.clone(),
                    )),
                    Some(record) if record.sig.as_str() != "IDLE" => {
                        blockers.push(FamilyRecipeBlocker::WrongIdleSignature {
                            source: node.form_key.clone(),
                            signature: record.sig.as_str().to_string(),
                        });
                    }
                    Some(_) => {}
                }
            }
        }
    }
    evidence.kf_evidence.sort_by(|left, right| {
        canonical_path(&left.source_kf)
            .cmp(&canonical_path(&right.source_kf))
            .then_with(|| left.source_kf.cmp(&right.source_kf))
    });
}

fn normalize_candidate(candidate: &mut MotionCandidate) {
    candidate.events.sort_by(|left, right| {
        left.time
            .total_cmp(&right.time)
            .then_with(|| left.raw_text.cmp(&right.raw_text))
    });
    candidate.evidence.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then_with(|| left.detail.cmp(&right.detail))
            .then_with(|| match (left.event_time, right.event_time) {
                (Some(left), Some(right)) => left.total_cmp(&right),
                (None, Some(_)) => std::cmp::Ordering::Less,
                (Some(_), None) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
    });
    candidate.binding.controller_types.sort();
    candidate.binding.interpolator_types.sort();
    candidate.binding.overlay_targets.sort();
    candidate.ambiguous_with.sort();
}

fn validate_graph_contract(
    contract: &CreatureGraphContractEvidence,
    blockers: &mut Vec<FamilyRecipeBlocker>,
) {
    let required = capability_roles(contract.capability);
    let declared = contract
        .required_roles
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    for role in required {
        if !declared.contains(&role) {
            blockers.push(FamilyRecipeBlocker::MissingCapabilityRole(*role));
        }
    }
    let has_ranged = [
        MotionRole::RangedAttack,
        MotionRole::Fire,
        MotionRole::Projectile,
    ]
    .iter()
    .any(|role| declared.contains(role));
    let needs_ranged = matches!(
        contract.capability,
        CreatureGraphCapability::GroundRangedProjectile
            | CreatureGraphCapability::GroundMeleeRanged
    ) || (contract.capability == CreatureGraphCapability::StationaryTurret
        && !declared.contains(&MotionRole::MeleeAttack));
    if needs_ranged && !has_ranged {
        blockers.push(FamilyRecipeBlocker::MissingCapabilityRole(
            MotionRole::RangedAttack,
        ));
    }
    let mut seen = BTreeSet::new();
    for role in &contract.required_roles {
        if !seen.insert(*role) {
            blockers.push(FamilyRecipeBlocker::UnexpectedCapabilityRole(*role));
        }
    }
}

fn capability_roles(capability: CreatureGraphCapability) -> &'static [MotionRole] {
    use MotionRole::*;
    match capability {
        CreatureGraphCapability::PassiveGround => &[Idle],
        CreatureGraphCapability::GroundMelee => &[Idle, GroundLocomotion, MeleeAttack],
        CreatureGraphCapability::GroundRangedProjectile => &[Idle, GroundLocomotion],
        CreatureGraphCapability::GroundMeleeRanged => &[Idle, GroundLocomotion, MeleeAttack],
        CreatureGraphCapability::GroundSwim => &[Idle, GroundLocomotion, Swim],
        CreatureGraphCapability::GroundFly => &[Idle, GroundLocomotion, Fly],
        CreatureGraphCapability::Swim => &[Idle, Swim],
        CreatureGraphCapability::Fly => &[Idle, Fly],
        CreatureGraphCapability::StationaryTurret => &[Idle],
        CreatureGraphCapability::RobotContinuousAttack => {
            &[Idle, GroundLocomotion, ContinuousOrRobot]
        }
        CreatureGraphCapability::HumanoidWeaponOverlay => &[Idle, Overlay],
    }
}

fn build_family_race_recipe(
    rig: &RigFamilyKey,
    selections: &[FamilyRaceDataSelection],
    inputs: LegacyRaceDataEvidenceInputs<'_>,
    loaded_creatures: &[CreatureRaceDataEvidence],
    receipts: &[RaceDataFidelityReceipt],
    movement_settings: &[LegacyMovementBaseSettings],
    policy: &Fo4RaceDataScalePolicy,
    blockers: &mut Vec<FamilyRecipeBlocker>,
) -> Option<FamilyRaceDataRecipe> {
    let selection = one_for(
        selections,
        |selection| &selection.rig == rig,
        blockers,
        FamilyRecipeBlocker::MissingFamilySelection,
        FamilyRecipeBlocker::DuplicateFamilySelection,
    )?;
    let rig_evidence = one_for(
        inputs.rigs,
        |evidence| &evidence.rig == rig,
        blockers,
        FamilyRecipeBlocker::MissingRigRaceData,
        FamilyRecipeBlocker::DuplicateRigRaceData,
    )?;
    let body_evidence = one_for(
        inputs.bodies,
        |evidence| evidence.body == selection.source_body,
        blockers,
        FamilyRecipeBlocker::MissingBodyRaceData,
        FamilyRecipeBlocker::DuplicateBodyRaceData,
    )?;
    let controller = one_for(
        inputs.controllers,
        |evidence| &evidence.rig == rig,
        blockers,
        FamilyRecipeBlocker::MissingControllerRaceData,
        FamilyRecipeBlocker::DuplicateControllerRaceData,
    )?;
    let creature = one_for(
        loaded_creatures,
        |evidence| evidence.creature == selection.source_creature,
        blockers,
        FamilyRecipeBlocker::MissingCreatureRaceData,
        FamilyRecipeBlocker::DuplicateCreatureRaceData,
    )?;
    let settings = one_for(
        movement_settings,
        |settings| settings.game == rig.game,
        blockers,
        FamilyRecipeBlocker::MissingMovementSettings(rig.game),
        FamilyRecipeBlocker::AmbiguousMovementSettings(rig.game),
    )?;
    if controller.capsule.is_none() {
        blockers.push(FamilyRecipeBlocker::MissingCapsule);
    }
    let measured_evidence = SourceFamilyRaceDataEvidence {
        body_bounds: body_evidence.body_bounds.clone(),
        skeleton_bounds: rig_evidence.skeleton_bounds.clone(),
        up_axis: rig_evidence.up_axis,
        capsule: controller.capsule.clone(),
        geometry_scale_to_fo4: rig_evidence.geometry_scale_to_fo4,
        male_actor_scale: creature.male_actor_scale,
        female_actor_scale: creature.female_actor_scale,
        default_weights: creature.default_weights.clone(),
        movement: controller.movement.clone(),
        injured_health_percent: creature.injured_health_percent,
        body_biped_object: creature.body_biped_object,
        xp_value: creature.xp_value,
        flight_radius: None,
    };
    let derivation = match derive_fo4_race_data(&measured_evidence, policy) {
        Ok(derivation) => derivation,
        Err(error) => {
            blockers.push(FamilyRecipeBlocker::InvalidRaceData(error.to_string()));
            return None;
        }
    };
    if !derivation.missing_evidence.is_empty() {
        blockers.push(FamilyRecipeBlocker::MissingRaceDataFields(
            derivation.missing_evidence.clone(),
        ));
    }
    let mut policy_receipts = receipts
        .iter()
        .filter(|receipt| receipt_creature(receipt) == &selection.source_creature)
        .cloned()
        .collect::<Vec<_>>();
    policy_receipts.sort();
    policy_receipts.dedup();
    Some(FamilyRaceDataRecipe {
        selection: selection.clone(),
        scale_policy: policy.clone(),
        measured_evidence,
        derivation,
        policy_receipts,
        movement_settings: MovementSettingsReceipt {
            game: settings.game,
            f_move_base_speed_source: settings.f_move_base_speed_source.clone(),
            locomotion_multiplier_source: settings.locomotion_multiplier_source.clone(),
            f_move_base_speed_bits: settings.f_move_base_speed.to_bits(),
            locomotion_multiplier_bits: settings.locomotion_multiplier.to_bits(),
            oblivion_walk_min: settings.oblivion_walk_min.as_ref().map(|(key, value)| (key.clone(), value.to_bits())),
        },
    })
}

fn receipt_creature(receipt: &RaceDataFidelityReceipt) -> &StableFormKey {
    match receipt {
        RaceDataFidelityReceipt::SchemaAbsentDefaulted { creature, .. }
        | RaceDataFidelityReceipt::LevelAsXp { creature, .. } => creature,
    }
}

fn validate_ragdoll(
    ragdoll: &Option<RagdollCapabilityEvidence>,
    graph: &Option<CreatureGraphContractEvidence>,
    assets: &AssetIndex<'_>,
    blockers: &mut Vec<FamilyRecipeBlocker>,
) {
    match ragdoll {
        Some(RagdollCapabilityEvidence::Supported {
            rig,
            mode,
            owner_asset,
        }) => {
            let expected = match mode {
                RagdollMode::EmbeddedSkeleton => IndexedAssetKind::Skeleton,
                RagdollMode::ExternalAsset => IndexedAssetKind::Ragdoll,
            };
            match assets.unique(rig.game, owner_asset) {
                None => blockers.push(FamilyRecipeBlocker::MissingRagdollOwner(
                    owner_asset.clone(),
                )),
                Some(asset) if asset.kind != expected => {
                    blockers.push(FamilyRecipeBlocker::RagdollOwnerKindMismatch {
                        path: canonical_path(owner_asset).unwrap_or_else(|| owner_asset.clone()),
                        actual: asset.kind,
                    });
                }
                Some(_) => {}
            }
        }
        Some(RagdollCapabilityEvidence::ExplicitlyUnsupported { reason, .. }) => {
            if blank(reason) {
                blockers.push(FamilyRecipeBlocker::InvalidAssetEvidence {
                    path: "ragdoll".to_string(),
                    detail: "unsupported ragdoll evidence requires a reason".to_string(),
                });
            }
            if graph.as_ref().is_some_and(|graph| graph.requires_ragdoll) {
                blockers.push(FamilyRecipeBlocker::RagdollRequiredButUnsupported);
            }
        }
        None => {}
    }
}

struct AssetIndex<'a> {
    entries: BTreeMap<(LegacyCreatureGame, String), Vec<&'a IndexedSourceAssetEvidence>>,
}

impl<'a> AssetIndex<'a> {
    fn new(evidence: &'a [IndexedSourceAssetEvidence]) -> Self {
        let mut entries = BTreeMap::<(LegacyCreatureGame, String), Vec<_>>::new();
        for asset in evidence {
            let key =
                canonical_path(&asset.path).unwrap_or_else(|| asset.path.to_ascii_lowercase());
            entries.entry((asset.game, key)).or_default().push(asset);
        }
        Self { entries }
    }

    fn unique(
        &self,
        game: LegacyCreatureGame,
        path: &str,
    ) -> Option<&'a IndexedSourceAssetEvidence> {
        let key = canonical_path(path)?;
        match self.entries.get(&(game, key)).map(Vec::as_slice) {
            Some([asset]) => Some(*asset),
            _ => None,
        }
    }

    fn claim_family(
        &self,
        game: LegacyCreatureGame,
        skeleton_path: &str,
        roots: &[(String, IndexedAssetKind)],
        blockers: &mut Vec<FamilyRecipeBlocker>,
    ) -> (
        Option<String>,
        Vec<RecursiveAssetClaim>,
        Vec<CanonicalAssetClaim>,
    ) {
        let mut all_paths = BTreeSet::new();
        let mut claims = Vec::new();
        for (root, expected_kind) in roots {
            let Some(root_key) = canonical_path(root) else {
                blockers.push(FamilyRecipeBlocker::InvalidAssetEvidence {
                    path: root.clone(),
                    detail: "asset path is empty, absolute, or traverses upward".to_string(),
                });
                continue;
            };
            let mut closure = BTreeSet::new();
            self.visit(
                game,
                &root_key,
                Some(*expected_kind),
                &mut closure,
                blockers,
            );
            all_paths.extend(closure.iter().cloned());
            claims.push(RecursiveAssetClaim {
                root: root_key,
                closure: closure.into_iter().collect(),
            });
        }
        claims.sort_by(|left, right| left.root.cmp(&right.root));
        claims.dedup_by(|left, right| left.root == right.root);

        let skeleton_key = canonical_path(skeleton_path);
        let actual_root = skeleton_key
            .as_deref()
            .and_then(|path| self.unique(game, path).map(|asset| (path, asset)))
            .and_then(|(path, asset)| {
                let mut roots = asset
                    .root_nodes
                    .iter()
                    .filter(|root| !blank(root))
                    .cloned()
                    .collect::<Vec<_>>();
                roots.sort();
                roots.dedup();
                match roots.as_slice() {
                    [] => {
                        blockers.push(FamilyRecipeBlocker::MissingActualRoot(path.to_string()));
                        None
                    }
                    [root] => Some(root.clone()),
                    _ => {
                        blockers.push(FamilyRecipeBlocker::AmbiguousActualRoot {
                            path: path.to_string(),
                            roots,
                        });
                        None
                    }
                }
            });
        let assets = all_paths
            .into_iter()
            .filter_map(|path| self.unique(game, &path))
            .filter_map(canonical_asset_claim)
            .collect();
        (actual_root, claims, assets)
    }

    fn visit(
        &self,
        game: LegacyCreatureGame,
        path: &str,
        expected_kind: Option<IndexedAssetKind>,
        closure: &mut BTreeSet<String>,
        blockers: &mut Vec<FamilyRecipeBlocker>,
    ) {
        if closure.contains(path) {
            return;
        }
        let Some(candidates) = self.entries.get(&(game, path.to_string())) else {
            if expected_kind.is_none() && path.ends_with(".nif") {
                return;
            }
            closure.insert(path.to_string());
            blockers.push(FamilyRecipeBlocker::MissingAsset(path.to_string()));
            return;
        };
        closure.insert(path.to_string());
        if candidates.len() != 1 {
            blockers.push(FamilyRecipeBlocker::AmbiguousAsset(path.to_string()));
            return;
        }
        let asset = candidates[0];
        if asset.game != game {
            blockers.push(FamilyRecipeBlocker::AssetGameMismatch {
                path: path.to_string(),
                expected: game,
                actual: asset.game,
            });
        }
        if let Some(expected) = expected_kind
            && asset.kind != expected
            && !(expected == IndexedAssetKind::Body && asset.kind == IndexedAssetKind::Skeleton)
        {
            blockers.push(FamilyRecipeBlocker::AssetKindMismatch {
                path: path.to_string(),
                expected,
                actual: asset.kind,
            });
        }
        if !canonical_blake3_hash(&asset.content_hash_blake3) {
            blockers.push(FamilyRecipeBlocker::InvalidAssetEvidence {
                path: path.to_string(),
                detail: "content hash must be a non-placeholder lowercase 64-hex BLAKE3 digest"
                    .to_string(),
            });
        }
        if asset.kind != IndexedAssetKind::Skeleton && !asset.root_nodes.is_empty() {
            blockers.push(FamilyRecipeBlocker::InvalidAssetEvidence {
                path: path.to_string(),
                detail: "only skeleton evidence may declare root nodes".to_string(),
            });
        }
        let skeleton_contract_valid = match asset.kind {
            IndexedAssetKind::Skeleton => {
                asset
                    .skeleton_runtime_name
                    .as_deref()
                    .is_some_and(|name| !blank(name))
                    && asset.skeleton_float_slots.iter().all(|slot| !blank(slot))
                    && asset
                        .skeleton_float_slots
                        .iter()
                        .collect::<BTreeSet<_>>()
                        .len()
                        == asset.skeleton_float_slots.len()
            }
            _ => asset.skeleton_runtime_name.is_none() && asset.skeleton_float_slots.is_empty(),
        };
        if !skeleton_contract_valid {
            blockers.push(FamilyRecipeBlocker::InvalidAssetEvidence {
                path: path.to_string(),
                detail: "skeleton runtime name/ordered float slots are missing or invalid"
                    .to_string(),
            });
        }
        let mut dependencies = asset.dependencies.clone();
        dependencies.sort_by_key(|path| path.to_ascii_lowercase());
        for dependency in dependencies {
            let Some(dependency) = canonical_path(&dependency) else {
                blockers.push(FamilyRecipeBlocker::InvalidAssetEvidence {
                    path: path.to_string(),
                    detail: "dependency path is invalid".to_string(),
                });
                continue;
            };
            self.visit(game, &dependency, None, closure, blockers);
        }
    }
}

fn canonical_asset_claim(asset: &IndexedSourceAssetEvidence) -> Option<CanonicalAssetClaim> {
    let skeleton_contract_valid = match asset.kind {
        IndexedAssetKind::Skeleton => {
            asset
                .skeleton_runtime_name
                .as_deref()
                .is_some_and(|name| !blank(name))
                && asset.skeleton_float_slots.iter().all(|slot| !blank(slot))
                && asset
                    .skeleton_float_slots
                    .iter()
                    .collect::<BTreeSet<_>>()
                    .len()
                    == asset.skeleton_float_slots.len()
        }
        _ => asset.skeleton_runtime_name.is_none() && asset.skeleton_float_slots.is_empty(),
    };
    if !canonical_blake3_hash(&asset.content_hash_blake3) || !skeleton_contract_valid {
        return None;
    }
    let mut dependencies = asset
        .dependencies
        .iter()
        .filter_map(|path| canonical_path(path))
        .collect::<Vec<_>>();
    dependencies.sort();
    dependencies.dedup();
    let mut root_nodes = asset.root_nodes.clone();
    root_nodes.sort();
    root_nodes.dedup();
    Some(CanonicalAssetClaim {
        game: asset.game,
        path: canonical_path(&asset.path).unwrap_or_else(|| asset.path.to_ascii_lowercase()),
        kind: asset.kind,
        content_hash_blake3: asset.content_hash_blake3.clone(),
        dependencies,
        root_nodes,
        skeleton_runtime_name: asset.skeleton_runtime_name.clone(),
        skeleton_float_slots: asset.skeleton_float_slots.clone(),
    })
}

fn canonical_path(path: &str) -> Option<String> {
    let path = path.trim().replace('\\', "/");
    if path.is_empty() || path.starts_with('/') || path.contains(':') {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            part => parts.push(part.to_ascii_lowercase()),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn select_explicit_winners<'a>(
    records: &'a [LegacyRecordSource<'a>],
    interner: &StringInterner,
) -> BTreeMap<StableFormKey, &'a Record> {
    let mut winners = BTreeMap::<StableFormKey, (&Record, u32)>::new();
    for source in records {
        let Some(plugin) = interner.resolve(source.record.form_key.plugin) else {
            continue;
        };
        let key = StableFormKey {
            local: source.record.form_key.local,
            plugin: plugin.to_ascii_lowercase(),
        };
        if winners
            .get(&key)
            .is_none_or(|(_, precedence)| source.provenance.precedence > *precedence)
        {
            winners.insert(key, (source.record, source.provenance.precedence));
        }
    }
    winners
        .into_iter()
        .map(|(key, (record, _))| (key, record))
        .collect()
}

fn grouped_by_rig<'a, T, F>(values: &'a [T], rig: F) -> BTreeMap<RigFamilyKey, Vec<&'a T>>
where
    F: Fn(&T) -> &RigFamilyKey,
{
    let mut grouped = BTreeMap::<RigFamilyKey, Vec<&T>>::new();
    for value in values {
        grouped.entry(rig(value).clone()).or_default().push(value);
    }
    grouped
}

fn exactly_one<'a, T>(
    candidates: Option<&'a Vec<&T>>,
    blockers: &mut Vec<FamilyRecipeBlocker>,
    missing: FamilyRecipeBlocker,
    duplicate: FamilyRecipeBlocker,
) -> Option<&'a T> {
    match candidates.map(Vec::as_slice).unwrap_or(&[]) {
        [candidate] => Some(*candidate),
        [] => {
            blockers.push(missing);
            None
        }
        _ => {
            blockers.push(duplicate);
            None
        }
    }
}

fn one_for<'a, T, F>(
    values: &'a [T],
    predicate: F,
    blockers: &mut Vec<FamilyRecipeBlocker>,
    missing: FamilyRecipeBlocker,
    duplicate: FamilyRecipeBlocker,
) -> Option<&'a T>
where
    F: Fn(&T) -> bool,
{
    let matches = values
        .iter()
        .filter(|value| predicate(value))
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [candidate] => Some(*candidate),
        [] => {
            blockers.push(missing);
            None
        }
        _ => {
            blockers.push(duplicate);
            None
        }
    }
}

fn validate_registry_references_and_order(
    registry: &CreatureFamilyRecipeRegistry,
) -> Result<(), CreatureRecipeBuildError> {
    let family_ids = registry
        .families
        .iter()
        .map(|family| &family.rig)
        .collect::<BTreeSet<_>>();
    let records = registry
        .records
        .iter()
        .map(|record| (&record.source, record))
        .collect::<BTreeMap<_, _>>();

    for record in &registry.records {
        if !strictly_sorted_unique(record.record_dependencies.iter()) {
            return invalid_registry(format!(
                "record {:?} dependencies are not canonical and unique",
                record.source
            ));
        }
        match &record.disposition {
            CreatureRecordRecipeDisposition::VisualOwner { rig, body } => {
                if !family_ids.contains(rig) || &body.rig != rig {
                    return invalid_registry(format!(
                        "record {:?} references an invalid visual family",
                        record.source
                    ));
                }
            }
            CreatureRecordRecipeDisposition::Proxy {
                rig,
                terminal_visual_owners,
            } => {
                if !family_ids.contains(rig)
                    || terminal_visual_owners.is_empty()
                    || !strictly_sorted_unique(terminal_visual_owners.iter())
                {
                    return invalid_registry(format!(
                        "record {:?} has invalid proxy-family references",
                        record.source
                    ));
                }
                for owner in terminal_visual_owners {
                    let Some(owner) = records.get(owner) else {
                        return invalid_registry(format!(
                            "record {:?} references an absent terminal owner",
                            record.source
                        ));
                    };
                    if !matches!(
                        &owner.disposition,
                        CreatureRecordRecipeDisposition::VisualOwner {
                            rig: owner_rig,
                            ..
                        } if owner_rig == rig
                    ) {
                        return invalid_registry(format!(
                            "record {:?} terminal owner is not in its proxy family",
                            record.source
                        ));
                    }
                }
            }
            CreatureRecordRecipeDisposition::RejectedProxy { blockers } => {
                if blockers.is_empty() || !strictly_sorted_unique(blockers.iter()) {
                    return invalid_registry(format!(
                        "record {:?} proxy blockers are not canonical and unique",
                        record.source
                    ));
                }
            }
            CreatureRecordRecipeDisposition::Special { .. } => {}
        }
    }

    for family in &registry.families {
        if family.source_plugins.is_empty()
            || !strictly_sorted_unique(family.source_plugins.iter())
            || family.source_plugins.iter().any(|plugin| blank(plugin))
            || family.members.is_empty()
            || !strictly_sorted_unique(family.members.iter())
            || !strictly_sorted_unique(family.body_variants.iter())
            || !strictly_sorted_unique_by(&family.required_motion, |recipe| recipe.role)
            || !strictly_sorted_unique_by(&family.recursive_asset_claims, |claim| {
                claim.root.clone()
            })
            || !strictly_sorted_unique_by(&family.assets, |asset| (asset.game, asset.path.clone()))
        {
            return invalid_registry(format!(
                "family {:?} collections are not canonical and unique",
                family.rig
            ));
        }
        if family
            .members
            .iter()
            .any(|member| !records.contains_key(member))
            || family
                .body_variants
                .iter()
                .any(|body| body.rig != family.rig)
        {
            return invalid_registry(format!(
                "family {:?} contains a foreign or absent member",
                family.rig
            ));
        }
        if let Some(contract) = &family.graph_contract
            && (contract.rig != family.rig
                || !strictly_sorted_unique(contract.required_roles.iter()))
        {
            return invalid_registry(format!(
                "family {:?} graph contract is not canonical",
                family.rig
            ));
        }
        if family
            .indexed_motion_evidence
            .as_ref()
            .is_some_and(|motion| motion.rig != family.rig)
            || family
                .motion_evidence
                .as_ref()
                .is_some_and(|motion| motion.rig != family.rig)
            || family
                .ragdoll
                .as_ref()
                .is_some_and(|ragdoll| ragdoll.rig() != &family.rig)
        {
            return invalid_registry(format!("family {:?} contains foreign evidence", family.rig));
        }
        for claim in &family.recursive_asset_claims {
            if canonical_path(&claim.root).as_deref() != Some(claim.root.as_str())
                || !strictly_sorted_unique(claim.closure.iter())
                || claim
                    .closure
                    .iter()
                    .any(|path| canonical_path(path).as_deref() != Some(path.as_str()))
            {
                return invalid_registry(format!(
                    "family {:?} recursive asset claim is not canonical",
                    family.rig
                ));
            }
        }
        for asset in &family.assets {
            let skeleton_contract_valid = match asset.kind {
                IndexedAssetKind::Skeleton => {
                    asset
                        .skeleton_runtime_name
                        .as_deref()
                        .is_some_and(|name| !blank(name))
                        && asset.skeleton_float_slots.iter().all(|slot| !blank(slot))
                        && asset
                            .skeleton_float_slots
                            .iter()
                            .collect::<BTreeSet<_>>()
                            .len()
                            == asset.skeleton_float_slots.len()
                }
                _ => asset.skeleton_runtime_name.is_none() && asset.skeleton_float_slots.is_empty(),
            };
            if asset.game != family.rig.game
                || canonical_path(&asset.path).as_deref() != Some(asset.path.as_str())
                || !canonical_blake3_hash(&asset.content_hash_blake3)
                || !strictly_sorted_unique(asset.dependencies.iter())
                || !strictly_sorted_unique(asset.root_nodes.iter())
                || asset
                    .dependencies
                    .iter()
                    .any(|path| canonical_path(path).as_deref() != Some(path.as_str()))
                || (asset.kind != IndexedAssetKind::Skeleton && !asset.root_nodes.is_empty())
                || !skeleton_contract_valid
            {
                return invalid_registry(format!(
                    "family {:?} has invalid canonical asset evidence for {}",
                    family.rig, asset.path
                ));
            }
        }
        match &family.disposition {
            FamilyRecipeDisposition::Ready => {
                let assets = family
                    .assets
                    .iter()
                    .map(|asset| asset.path.as_str())
                    .collect::<BTreeSet<_>>();
                if family
                    .actual_root_node
                    .as_ref()
                    .is_none_or(|root| blank(root))
                    || family.recursive_asset_claims.iter().any(|claim| {
                        claim
                            .closure
                            .iter()
                            .any(|path| !assets.contains(path.as_str()))
                    })
                {
                    return invalid_registry(format!(
                        "ready family {:?} has an incomplete asset closure",
                        family.rig
                    ));
                }
            }
            FamilyRecipeDisposition::Rejected { blockers } => {
                if blockers.is_empty() || !strictly_sorted_unique(blockers.iter()) {
                    return invalid_registry(format!(
                        "family {:?} blockers are not canonical and unique",
                        family.rig
                    ));
                }
            }
        }
    }
    Ok(())
}

fn invalid_registry<T>(detail: String) -> Result<T, CreatureRecipeBuildError> {
    Err(CreatureRecipeBuildError::InvalidRegistry(detail))
}

fn strictly_sorted_unique<'a, T: Ord + 'a>(values: impl IntoIterator<Item = &'a T>) -> bool {
    let mut values = values.into_iter();
    let Some(mut previous) = values.next() else {
        return true;
    };
    for current in values {
        if previous >= current {
            return false;
        }
        previous = current;
    }
    true
}

fn strictly_sorted_unique_by<T, K: Ord>(values: &[T], key: impl Fn(&T) -> K) -> bool {
    values.windows(2).all(|pair| key(&pair[0]) < key(&pair[1]))
}

fn canonical_blake3_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && value.bytes().any(|byte| byte != b'0')
}

fn account(
    records: &[CreatureRecordRecipeEntry],
    families: &[CreatureFamilyRecipeJob],
) -> CreatureRecipeAccounting {
    let mut accounting = CreatureRecipeAccounting {
        winning_creatures: records.len(),
        record_dispositions: records.len(),
        rig_families: families.len(),
        family_jobs: families.len(),
        ..CreatureRecipeAccounting::default()
    };
    for record in records {
        match record.provenance.game {
            LegacyCreatureGame::Fnv => accounting.fnv_creatures += 1,
            LegacyCreatureGame::Fo3 => accounting.fo3_creatures += 1,
            LegacyCreatureGame::Oblivion => accounting.oblivion_creatures += 1,
        }
    }
    for family in families {
        match family.disposition {
            FamilyRecipeDisposition::Ready => accounting.ready_families += 1,
            FamilyRecipeDisposition::Rejected { .. } => accounting.rejected_families += 1,
        }
    }
    accounting
}

fn validate_accounting(
    accounting: &CreatureRecipeAccounting,
) -> Result<(), CreatureRecipeBuildError> {
    if accounting.winning_creatures != accounting.record_dispositions {
        return Err(CreatureRecipeBuildError::Accounting(
            "every winning CREA must have exactly one disposition".to_string(),
        ));
    }
    if accounting.fnv_creatures + accounting.fo3_creatures + accounting.oblivion_creatures != accounting.winning_creatures {
        return Err(CreatureRecipeBuildError::Accounting(
            "FNV/FO3 provenance does not partition the winning CREA census".to_string(),
        ));
    }
    if accounting.rig_families != accounting.family_jobs
        || accounting.ready_families + accounting.rejected_families != accounting.family_jobs
    {
        return Err(CreatureRecipeBuildError::Accounting(
            "rig families are not represented by exactly one family job".to_string(),
        ));
    }
    Ok(())
}

fn blank(value: &str) -> bool {
    value.trim().is_empty()
}
