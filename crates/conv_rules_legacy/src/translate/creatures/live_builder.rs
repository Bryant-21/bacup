use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use std::fs;
use std::path::{Path, PathBuf};

use havok_native::convert::creature_ragdoll::{
    lower_primitive_shapes_to_fo4_convex_hulls, reconstruct_fo4_creature_ragdoll_packfile,
};
use nif_core_native::creature_ragdoll::{
    LegacyCreatureRagdollError, extract_fnv_fo3_creature_ragdoll,
};
use nif_core_native::model::NifFile;
use rayon::prelude::*;
use thiserror::Error;

use conv_legacy_model::record::Record;
use conv_translate::world::World;
use conv_rigs::CreatureGraphTemplate;
use conv_rigs::race_data::{Fo4RaceDataScalePolicy, MeasurementAxis};
use conv_legacy_model::sym::StringInterner;

use super::legacy::LegacyRecordSource;
use super::catalog::{
    AttackProfile, CreatureCatalogError, CreatureCatalogOptions, CreatureCorpusPlan,
    LegacyCreatureGame, MeshRoots, RigFamily, RigFamilyKey, build_creature_corpus_plan,
    find_mesh, game_mesh_root,
};
use super::motion::{
    CreatureFamilyMotionSet, CreatureKfEvidence, CreatureKfSkeletonContract,
    CreatureMotionCatalogError, CreatureMotionFamilyEvidence, KfParseEvidence, MotionRole,
    build_creature_motion_catalog,
};
#[cfg(test)]
use super::motion::parse_creature_kf_evidence;
use super::race_data::{
    LegacyMovementGraphSelection, LegacyMovementIssue, LegacyRaceDataEvidenceInputs,
    RigNifMeasurementContext, build_family_race_data_selections,
    build_legacy_movement_contexts, load_creature_record_race_data_evidence,
    load_legacy_movement_base_settings, load_nif_race_data_evidence_with_controllers,
};
use super::recipe::{
    CreatureFamilyRecipeRegistry, CreatureGraphCapability, CreatureGraphContractEvidence,
    CreatureRecipeBuildError, CreatureRecipeBuildInput, IndexedAssetKind,
    IndexedSourceAssetEvidence, RagdollCapabilityEvidence, RagdollMode,
    build_creature_family_recipe,
};

const TARGET_DEFAULT_AIM_TOLERANCE_DEGREES: f32 = 30.0;
const TARGET_DEFAULT_PITCH_LIMIT_DEGREES: f32 = 45.0;
const TARGET_DEFAULT_ROLL_LIMIT_DEGREES: f32 = 20.0;

#[derive(Clone, Copy)]
pub struct FnvFo3LiveRecipeBuildInput<'a> {
    pub world: &'a World,
    pub raw_records: &'a [super::catalog::LegacyRecordSource<'a>],
    pub winning_records: &'a [LegacyRecordSource<'a>],
    /// The WEAPs a FO3 run retargets onto FNV.esm, from Fallout3.esm: no source record, only weapon evidence.
    pub retargeted_sources: &'a [LegacyRecordSource<'a>],
    pub dependency_registry: &'a super::dependencies::FnvFo3CreatureDependencyRegistry,
    pub source_data_root: &'a Path,
    /// A user mod's own Data folders, searched before `source_data_root` (`catalog::source_mesh_roots`).
    pub mod_data_roots: &'a [PathBuf],
}

#[derive(Clone, Debug)]
pub struct FnvFo3LiveRecipeEvidence {
    pub motion_families: Vec<CreatureMotionFamilyEvidence>,
    pub motion_sets: Vec<CreatureFamilyMotionSet>,
    pub movement_issues: Vec<LegacyMovementIssue>,
    pub graph_contracts: Vec<CreatureGraphContractEvidence>,
    pub recipe_registry: CreatureFamilyRecipeRegistry,
}

#[derive(Debug, Error)]
pub enum FnvFo3LiveRecipeBuildError {
    #[error(transparent)]
    Catalog(#[from] CreatureCatalogError),
    #[error(transparent)]
    Motion(#[from] CreatureMotionCatalogError),
    #[error(transparent)]
    Recipe(#[from] CreatureRecipeBuildError),
    #[error("invalid live FNV/FO3 recipe input: {0}")]
    Input(String),
}

pub fn build_live_fnv_fo3_creature_recipe_evidence(
    input: FnvFo3LiveRecipeBuildInput<'_>,
    interner: &StringInterner,
) -> Result<FnvFo3LiveRecipeEvidence, FnvFo3LiveRecipeBuildError> {
    let mesh_root = extracted_mesh_root(input.source_data_root);
    validate_game_asset_roots(input.winning_records, &mesh_root)?;
    let catalog = build_creature_corpus_plan(
        input.world,
        input.raw_records,
        CreatureCatalogOptions {
            mesh_root: Some(&mesh_root),
            mod_data_roots: input.mod_data_roots,
        },
    )?;
    let roots = MeshRoots { base: &mesh_root, mods: input.mod_data_roots };
    let (skeletons, mut motion_families, kf_hashes) = load_family_kf_evidence(&catalog, roots);
    super::source_idles::attach_source_idle_claims(input.winning_records, &mut motion_families, interner)
        .map_err(|error| FnvFo3LiveRecipeBuildError::Input(error.to_string()))?;
    let reachable_idles = super::source_idles::reachable_shared_rig_idles(&catalog, input.dependency_registry);
    super::source_idles::restrict_shared_rig_idle_claims(&mut motion_families, &reachable_idles);
    super::weapon_attacks::load_weapon_attack_evidence(
        &catalog, input.winning_records, input.retargeted_sources, input.dependency_registry, &mut motion_families, interner,
    ).map_err(|error| FnvFo3LiveRecipeBuildError::Input(error.to_string()))?;
    let motion_catalog = build_creature_motion_catalog(&motion_families)?;
    let ragdoll_evidence = load_ragdoll_evidence(&catalog, roots);
    let graph_contracts =
        build_graph_contracts(&catalog, &motion_catalog.families, &ragdoll_evidence);
    let indexed_assets = index_source_assets(&catalog, roots, &skeletons, &kf_hashes);

    let selections = build_family_race_data_selections(&catalog);
    // Only the CREA selections are read: cloning every record would copy the whole source a third time.
    let source_records = input
        .winning_records
        .iter()
        .filter(|source| source.record.sig.as_str() == "CREA")
        .map(|source| source.record.clone())
        .collect::<Vec<Record>>();
    let creature_data =
        load_creature_record_race_data_evidence(&catalog, &selections, &source_records, interner);
    let base_settings =
        load_legacy_movement_base_settings(&catalog, input.winning_records, interner);
    let movement_selections = build_movement_selections(&graph_contracts, &motion_catalog.families);
    let movement = build_legacy_movement_contexts(
        &catalog,
        &selections,
        &movement_selections,
        &base_settings.settings,
        &motion_families,
        &source_records,
        interner,
    );
    let rig_contexts = catalog
        .rig_families
        .iter()
        .map(|family| RigNifMeasurementContext {
            rig: family.key.clone(),
            up_axis: MeasurementAxis::Z,
            geometry_scale_to_fo4: Some(1.0),
        })
        .collect::<Vec<_>>();
    let nif_data = load_nif_race_data_evidence_with_controllers(
        &catalog,
        roots,
        &rig_contexts,
        &movement.controllers,
    );
    let race_data = LegacyRaceDataEvidenceInputs {
        selections: &selections,
        rigs: &nif_data.rigs,
        bodies: &nif_data.bodies,
        controllers: &nif_data.controllers,
        creatures: &creature_data.creatures,
    };
    let policy = Fo4RaceDataScalePolicy {
        small_max_stature: 64.0,
        medium_max_stature: 128.0,
        large_max_stature: 256.0,
    };
    let recipe_registry = build_creature_family_recipe(
        CreatureRecipeBuildInput {
            catalog: &catalog,
            winning_records: input.winning_records,
            indexed_assets: &indexed_assets,
            motion_families: &motion_families,
            graph_contracts: &graph_contracts,
            ragdoll_evidence: &ragdoll_evidence,
            race_data,
            race_data_policy: &policy,
        },
        interner,
    )?;

    Ok(FnvFo3LiveRecipeEvidence {
        motion_families,
        motion_sets: motion_catalog.families,
        movement_issues: movement.issues,
        graph_contracts,
        recipe_registry,
    })
}

#[derive(Clone, Debug, PartialEq)]
struct LiveSkeletonEvidence {
    root_nodes: Vec<String>,
    runtime_name: String,
    ordered_bones: Vec<String>,
    float_slots: Vec<String>,
}

struct FamilyKfEvidence {
    skeleton: Option<LiveSkeletonEvidence>,
    motion: CreatureMotionFamilyEvidence,
    kf_hashes: Vec<((LegacyCreatureGame, String), String)>,
}

type KfHashes = BTreeMap<(LegacyCreatureGame, String), String>;

const KF_DECODE_BATCH: usize = 64;

fn load_family_kf_evidence(
    catalog: &CreatureCorpusPlan,
    roots: MeshRoots<'_>,
) -> (BTreeMap<RigFamilyKey, LiveSkeletonEvidence>, Vec<CreatureMotionFamilyEvidence>, KfHashes) {
    let families = catalog
        .rig_families
        .par_iter()
        .map(|family| family_kf_evidence(catalog, family, roots))
        .collect::<Vec<_>>();
    let mut skeletons = BTreeMap::new();
    let mut motion = Vec::with_capacity(families.len());
    let mut kf_hashes = BTreeMap::new();
    for (family, evidence) in catalog.rig_families.iter().zip(families) {
        if let Some(skeleton) = evidence.skeleton {
            skeletons.insert(family.key.clone(), skeleton);
        }
        motion.push(evidence.motion);
        kf_hashes.extend(evidence.kf_hashes);
    }
    (skeletons, motion, kf_hashes)
}

fn family_kf_evidence(catalog: &CreatureCorpusPlan, family: &RigFamily, roots: MeshRoots<'_>) -> FamilyKfEvidence {
    family_kf_evidence_with_limit(catalog, family, roots, 64 * 1024 * 1024)
}

fn family_kf_evidence_with_limit(
    catalog: &CreatureCorpusPlan,
    family: &RigFamily,
    roots: MeshRoots<'_>,
    retention_limit: usize,
) -> FamilyKfEvidence {
    let family_mesh_root = roots.game(family.key.game);
    let kfs = family
        .recursive_kf_paths
        .iter()
        .map(|source_kf| (source_kf, source_vfs::read(asset_file(&family_mesh_root, source_kf)).ok()))
        .collect::<Vec<_>>();
    let mut retained_bytes = 0;
    let mut slots = BTreeMap::new();
    let decode = |(source_kf, bytes): &(&String, Option<Vec<u8>>)| Some(conv_anims::decode_fnv_creature_kf(bytes.as_ref()?, source_kf, None));
    // One family (the human rig's scripted idles) holds most of the clips. Decoded a batch at a time, so at most one batch is held past the limit.
    let decoded = kfs.chunks(KF_DECODE_BATCH).flat_map(|batch| batch.par_iter().map(decode).collect::<Vec<_>>()).map(|decoded| {
        let decoded = decoded?;
        let size = decoded.as_ref().map_or(0, |decoded| {
            for slot in decoded.required_float_slots() {
                merge_animation_slot(&mut slots, slot.to_string());
            }
            decoded.retained_bytes()
        });
        // Oversized families fall back to rebinding from bytes rather than retaining every decoded clip.
        if retained_bytes + size > retention_limit { return None; }
        retained_bytes += size;
        Some(decoded)
    }).collect::<Vec<_>>();
    let float_slots = slots.into_values().collect::<Vec<_>>();
    let skeleton = reconstruct_skeleton(family, &family_mesh_root, &float_slots);
    let motion = motion_evidence(catalog, family, &family_mesh_root, skeleton.as_ref(), &kfs, decoded);
    let kf_hashes = kfs
        .par_iter()
        .filter_map(|(source_kf, bytes)| {
            let hash = blake3::hash(bytes.as_ref()?).to_hex().to_string();
            Some(((family.key.game, canonical_asset_path(source_kf)), hash))
        })
        .collect();
    FamilyKfEvidence { skeleton, motion, kf_hashes }
}

fn reconstruct_skeleton(
    family: &RigFamily,
    family_mesh_root: &[PathBuf],
    float_slots: &[String],
) -> Option<LiveSkeletonEvidence> {
    let source = asset_file(family_mesh_root, &family.key.skeleton_path);
    let runtime_name = source
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("Skeleton");
    let receipt = conv_anims::skeleton::convert_source_owned_skeleton_artifact(
        &source,
        "Actors\\B21_FnvFo3Evidence\\CharacterAssets\\Skeleton.hkx",
        runtime_name,
        float_slots,
    )
    .ok()?;
    let root_nodes = receipt
        .ordered_bone_names
        .iter()
        .zip(&receipt.parent_indices)
        .filter_map(|(name, parent)| (*parent < 0).then_some(name.clone()))
        .collect();
    Some(LiveSkeletonEvidence {
        root_nodes,
        runtime_name: receipt.skeleton_name,
        ordered_bones: receipt.ordered_bone_names,
        float_slots: receipt.float_slot_names,
    })
}

fn merge_animation_slot(slots: &mut BTreeMap<String, String>, slot: String) {
    let slot = slot.split_whitespace().collect::<Vec<_>>().join(" ");
    let normalized = normalize_animation_slot(&slot);
    slots
        .entry(normalized)
        .and_modify(|current| {
            if slot < *current {
                *current = slot.clone();
            }
        })
        .or_insert(slot);
}

fn normalize_animation_slot(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn motion_evidence(
    catalog: &CreatureCorpusPlan,
    family: &RigFamily,
    family_mesh_root: &[PathBuf],
    skeleton: Option<&LiveSkeletonEvidence>,
    kfs: &[(&String, Option<Vec<u8>>)],
    decoded: Vec<Option<Result<conv_anims::DecodedFnvCreatureKf, conv_anims::KfParseError>>>,
) -> CreatureMotionFamilyEvidence {
    // Specialanims (Gutsy saw, Robobrain/droid treads) key nodes of NIFZ body parts, not skeleton.nif; the
    // bridge poses any named node of the actor's loaded 3D, so those tracks bind to the part nodes.
    let bound_nodes = skeleton.map(|skeleton| {
        with_body_part_nodes(&skeleton.ordered_bones, catalog, &family.key, family_mesh_root)
    });
    let kf_evidence = kfs
        .par_iter()
        .zip(decoded)
        .map(|((source_kf, bytes), decoded)| {
            let Some(bytes) = bytes else {
                return CreatureKfEvidence {
                    source_game: family.key.game,
                    source_kf: (*source_kf).clone(),
                    sequence: KfParseEvidence::MissingAsset,
                    idle_claims: Vec::new(),
                };
            };
            let contract = skeleton.zip(bound_nodes.as_ref()).map(|(skeleton, bound_nodes)| CreatureKfSkeletonContract {
                skeleton_path: &family.key.skeleton_path,
                ordered_bone_names: bound_nodes,
                ordered_float_slot_names: &skeleton.float_slots,
            });
            decoded.unwrap_or_else(|| conv_anims::decode_fnv_creature_kf(bytes, source_kf, None))
                .and_then(|decoded| conv_anims::bind_fnv_creature_kf(decoded, contract))
                .and_then(|parsed| super::motion::parsed_creature_kf_evidence(parsed, family.key.game))
                .unwrap_or_else(|error| CreatureKfEvidence {
                    source_game: family.key.game,
                    source_kf: (*source_kf).clone(),
                    sequence: KfParseEvidence::ParseFailed(error.to_string()),
                    idle_claims: Vec::new(),
                })
        })
        .collect();
    CreatureMotionFamilyEvidence {
        rig: family.key.clone(),
        referenced_kfs: family.recursive_kf_paths.clone(),
        kf_evidence,
        weapon_attacks: Vec::new(),
        creature_traits: Vec::new(),
        weapon_blocker: None,
        folded_weapons: Vec::new(),
    }
}

fn with_body_part_nodes(
    skeleton_bones: &[String],
    catalog: &CreatureCorpusPlan,
    rig: &RigFamilyKey,
    family_mesh_root: &[PathBuf],
) -> Vec<String> {
    let mut nodes = skeleton_bones.to_vec();
    let mut seen = nodes.iter().map(|name| conv_anims::normalize_fnv_bone_name(name)).collect::<BTreeSet<_>>();
    let parts = catalog.body_variants.iter().filter(|body| &body.key.rig == rig)
        .flat_map(|body| &body.key.body_paths).map(|path| canonical_asset_path(path)).collect::<BTreeSet<_>>();
    for part in parts {
        let Ok(nif) = NifFile::load(asset_file(family_mesh_root, &part)) else { continue };
        for block in &nif.blocks {
            let Some(nif_core_native::model::NifValue::String(name)) = block.fields.get("Name") else { continue };
            if name.trim().is_empty() {
                continue;
            }
            // Gutsy specialanims key the saw as "##Buzzsawblad", the part's node "Buzzsawblad".
            for spelling in [name.clone(), format!("##{name}")] {
                if seen.insert(conv_anims::normalize_fnv_bone_name(&spelling)) {
                    nodes.push(spelling);
                }
            }
        }
    }
    nodes
}

fn load_ragdoll_evidence(
    catalog: &CreatureCorpusPlan,
    roots: MeshRoots<'_>,
) -> Vec<RagdollCapabilityEvidence> {
    catalog
        .rig_families
        .par_iter()
        .map(|family| {
            let source = asset_file(&roots.game(family.key.game), &family.key.skeleton_path);
            match NifFile::load(&source)
                .map_err(|error| error.to_string())
                .and_then(|nif| {
                    extract_fnv_fo3_creature_ragdoll(&nif).map_err(|error| error.to_string())
                })
                .and_then(|ir| {
                    lower_primitive_shapes_to_fo4_convex_hulls(&ir, 12)
                        .map_err(|error| error.to_string())
                })
                .and_then(|ir| {
                    reconstruct_fo4_creature_ragdoll_packfile(&ir)
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                }) {
                Ok(_) => RagdollCapabilityEvidence::Supported {
                    rig: family.key.clone(),
                    mode: RagdollMode::EmbeddedSkeleton,
                    owner_asset: family.key.skeleton_path.clone(),
                },
                Err(reason) if reason == LegacyCreatureRagdollError::MissingRagdoll.to_string() => {
                    RagdollCapabilityEvidence::ExplicitlyUnsupported {
                        rig: family.key.clone(),
                        reason: "source skeleton contains no articulated ragdoll".to_string(),
                    }
                }
                Err(reason) => RagdollCapabilityEvidence::ExplicitlyUnsupported {
                    rig: family.key.clone(),
                    reason: format!(
                        "source ragdoll is present but cannot be represented: {reason}"
                    ),
                },
            }
        })
        .collect()
}

fn build_graph_contracts(
    catalog: &CreatureCorpusPlan,
    motion: &[CreatureFamilyMotionSet],
    ragdolls: &[RagdollCapabilityEvidence],
) -> Vec<CreatureGraphContractEvidence> {
    let motion = motion
        .iter()
        .map(|family| (family.rig.clone(), family))
        .collect::<BTreeMap<_, _>>();
    let ragdolls = ragdolls
        .iter()
        .map(|evidence| {
            let rig = match evidence {
                RagdollCapabilityEvidence::Supported { rig, .. }
                | RagdollCapabilityEvidence::ExplicitlyUnsupported { rig, .. } => rig.clone(),
            };
            (rig, evidence)
        })
        .collect::<BTreeMap<_, _>>();
    let mut contracts = catalog
        .attack_sets
        .iter()
        .map(|attack| {
            let family_motion = motion.get(&attack.rig).copied();
            let capability = infer_capability(attack, family_motion);
            let required_roles = required_capability_roles(capability, family_motion);
            let requires_ragdoll = matches!(
                ragdolls.get(&attack.rig),
                Some(RagdollCapabilityEvidence::Supported { .. })
            );
            CreatureGraphContractEvidence {
                rig: attack.rig.clone(),
                capability,
                required_roles,
                requires_ragdoll,
            }
        })
        .collect::<Vec<_>>();
    contracts.sort_by(|left, right| left.rig.cmp(&right.rig));
    contracts
}

fn infer_capability(
    attack: &super::catalog::AttackSet,
    motion: Option<&CreatureFamilyMotionSet>,
) -> CreatureGraphCapability {
    let has = |role| {
        motion
            .and_then(|motion| motion.role(role))
            .is_some_and(|entry| !entry.candidates.is_empty())
    };
    let has_ground = has(MotionRole::GroundLocomotion);
    let has_mobility = has_ground || has(MotionRole::Fly) || has(MotionRole::Swim);
    let has_melee = has(MotionRole::MeleeAttack)
        || (motion.is_none() && matches!(attack.profile, AttackProfile::Melee | AttackProfile::Mixed));
    let has_ranged = has(MotionRole::RangedAttack)
        || has(MotionRole::Fire)
        || has(MotionRole::Projectile)
        || (motion.is_none() && matches!(attack.profile, AttackProfile::Ranged | AttackProfile::Mixed));
    if matches!(attack.profile, AttackProfile::Undetermined)
        && !has_melee
        && !has_ranged
    {
        CreatureGraphCapability::PassiveGround
    } else if has_looping_motion_candidate(motion, MotionRole::Overlay) {
        CreatureGraphCapability::HumanoidWeaponOverlay
    } else if has(MotionRole::Fly) && has_ground {
        CreatureGraphCapability::GroundFly
    } else if has(MotionRole::Swim) && has_ground {
        CreatureGraphCapability::GroundSwim
    } else if has(MotionRole::Fly) {
        CreatureGraphCapability::Fly
    } else if has(MotionRole::Swim) {
        CreatureGraphCapability::Swim
    } else if !has_mobility && has(MotionRole::Idle) && (has_melee || has_ranged) {
        CreatureGraphCapability::StationaryTurret
    } else if has(MotionRole::StationaryOrTurret)
        && (has(MotionRole::Fire) || has(MotionRole::Projectile))
    {
        CreatureGraphCapability::StationaryTurret
    } else if has_melee && has_ranged {
        CreatureGraphCapability::GroundMeleeRanged
    } else if has_ranged {
        CreatureGraphCapability::GroundRangedProjectile
    } else if has_melee {
        CreatureGraphCapability::GroundMelee
    } else {
        // An attack-named clip no weapon or Hit key classifies attacks nothing in the source either: The Frontier's
        // three-wheeler names 1hmattackleft.kf, but its weapons play the default AttackRight, so it is a vehicle.
        CreatureGraphCapability::PassiveGround
    }
}

fn has_looping_motion_candidate(
    motion: Option<&CreatureFamilyMotionSet>,
    role: MotionRole,
) -> bool {
    motion
        .and_then(|motion| motion.role(role))
        .is_some_and(|entry| entry.candidates.iter().any(|candidate| candidate.looping))
}

pub fn required_capability_roles(
    capability: CreatureGraphCapability,
    motion: Option<&CreatureFamilyMotionSet>,
) -> Vec<MotionRole> {
    let has = |role| {
        motion
            .and_then(|motion| motion.role(role))
            .is_some_and(|entry| !entry.candidates.is_empty())
    };
    let mut roles = capability_roles(capability).to_vec();
    let melee = has(MotionRole::MeleeAttack);
    let ranged =
        has(MotionRole::RangedAttack) || has(MotionRole::Fire) || has(MotionRole::Projectile);
    if matches!(
        capability,
        CreatureGraphCapability::GroundRangedProjectile
            | CreatureGraphCapability::GroundMeleeRanged
    ) {
        roles.push(preferred_ranged_motion_role(motion));
    }
    if capability == CreatureGraphCapability::StationaryTurret {
        if ranged {
            roles.push(preferred_ranged_motion_role(motion));
        } else if melee {
            roles.push(MotionRole::MeleeAttack);
        }
    }
    if matches!(
        capability,
        CreatureGraphCapability::GroundSwim
            | CreatureGraphCapability::GroundFly
            | CreatureGraphCapability::Swim
            | CreatureGraphCapability::Fly
            | CreatureGraphCapability::HumanoidWeaponOverlay
    ) {
        if melee {
            roles.push(MotionRole::MeleeAttack);
        }
        if ranged {
            roles.push(preferred_ranged_motion_role(motion));
        }
    }
    if matches!(capability, CreatureGraphCapability::HumanoidWeaponOverlay | CreatureGraphCapability::PassiveGround)
        && has(MotionRole::GroundLocomotion)
    {
        roles.push(MotionRole::GroundLocomotion);
    }
    for role in [MotionRole::Turn, MotionRole::Hurt, MotionRole::Death] {
        if has(role) {
            roles.push(role);
        }
    }
    if has(MotionRole::ScriptedIdle) {
        roles.push(MotionRole::ScriptedIdle);
    }
    roles.sort();
    roles.dedup();
    roles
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

fn preferred_ranged_motion_role(motion: Option<&CreatureFamilyMotionSet>) -> MotionRole {
    [
        MotionRole::RangedAttack,
        MotionRole::Fire,
        MotionRole::Projectile,
    ]
    .into_iter()
    .find(|role| {
        motion
            .and_then(|motion| motion.role(*role))
            .is_some_and(|entry| !entry.candidates.is_empty())
    })
    .or_else(|| {
        motion
            .and_then(|motion| motion.role(MotionRole::MeleeAttack))
            .is_some_and(|entry| !entry.candidates.is_empty())
            .then_some(MotionRole::MeleeAttack)
    })
    .unwrap_or(MotionRole::RangedAttack)
}

pub fn build_movement_selections(
    contracts: &[CreatureGraphContractEvidence],
    motion: &[CreatureFamilyMotionSet],
) -> Vec<LegacyMovementGraphSelection> {
    let motion = motion
        .iter()
        .map(|family| (family.rig.clone(), family))
        .collect::<BTreeMap<_, _>>();
    let mut selections = contracts
        .iter()
        .map(|contract| {
            let family = motion.get(&contract.rig).copied();
            let first = |role| {
                family
                    .and_then(|family| family.role(role))
                    .and_then(|role| role.candidates.first())
                    .map(|candidate| candidate.source_kf.clone())
            };
            let locomotion_role = movement_locomotion_role(contract.capability);
            let locomotion_source_kf = locomotion_role.and_then(first);
            let stationary_cycle_source_kf =
                first(MotionRole::StationaryOrTurret).or_else(|| first(MotionRole::Idle));
            LegacyMovementGraphSelection {
                rig: contract.rig.clone(),
                graph_template: graph_template(contract.capability),
                locomotion_source_kf: locomotion_source_kf.clone(),
                turn_source_kf: first(MotionRole::Turn),
                stationary_cycle_source_kf,
                uses_controller_speed: locomotion_role == Some(MotionRole::GroundLocomotion)
                    && locomotion_source_kf.is_some(),
                aiming_capable: matches!(
                    contract.capability,
                    CreatureGraphCapability::GroundRangedProjectile
                        | CreatureGraphCapability::GroundMeleeRanged
                        | CreatureGraphCapability::StationaryTurret
                        | CreatureGraphCapability::RobotContinuousAttack
                ),
                aim_tolerance_degrees: Some(TARGET_DEFAULT_AIM_TOLERANCE_DEGREES),
                orientation_pitch_degrees: Some(TARGET_DEFAULT_PITCH_LIMIT_DEGREES),
                orientation_roll_degrees: Some(TARGET_DEFAULT_ROLL_LIMIT_DEGREES),
            }
        })
        .collect::<Vec<_>>();
    selections.sort_by(|left, right| left.rig.cmp(&right.rig));
    selections
}

fn movement_locomotion_role(capability: CreatureGraphCapability) -> Option<MotionRole> {
    match capability {
        CreatureGraphCapability::Swim => Some(MotionRole::Swim),
        CreatureGraphCapability::Fly => Some(MotionRole::Fly),
        CreatureGraphCapability::PassiveGround => Some(MotionRole::GroundLocomotion),
        CreatureGraphCapability::StationaryTurret => None,
        _ => Some(MotionRole::GroundLocomotion),
    }
}

fn graph_template(capability: CreatureGraphCapability) -> CreatureGraphTemplate {
    match capability {
        CreatureGraphCapability::PassiveGround => CreatureGraphTemplate::PassiveGround,
        CreatureGraphCapability::GroundMelee => CreatureGraphTemplate::GroundMelee,
        CreatureGraphCapability::GroundRangedProjectile => {
            CreatureGraphTemplate::GroundRangedProjectile
        }
        CreatureGraphCapability::GroundMeleeRanged => CreatureGraphTemplate::GroundMeleeRanged,
        CreatureGraphCapability::GroundSwim => CreatureGraphTemplate::GroundSwim,
        CreatureGraphCapability::GroundFly => CreatureGraphTemplate::GroundFly,
        CreatureGraphCapability::Swim => CreatureGraphTemplate::Swim,
        CreatureGraphCapability::Fly => CreatureGraphTemplate::Fly,
        CreatureGraphCapability::StationaryTurret => CreatureGraphTemplate::StationaryTurret,
        CreatureGraphCapability::RobotContinuousAttack => {
            CreatureGraphTemplate::RobotContinuousAttack
        }
        CreatureGraphCapability::HumanoidWeaponOverlay => CreatureGraphTemplate::PassiveGround,
    }
}

fn index_source_assets(
    catalog: &CreatureCorpusPlan,
    roots: MeshRoots<'_>,
    skeletons: &BTreeMap<RigFamilyKey, LiveSkeletonEvidence>,
    kf_hashes: &KfHashes,
) -> Vec<IndexedSourceAssetEvidence> {
    let mut claims =
        BTreeMap::<(LegacyCreatureGame, String), (IndexedAssetKind, BTreeSet<String>)>::new();
    for family in &catalog.rig_families {
        let skeleton_key = canonical_asset_path(&family.key.skeleton_path);
        let dependencies = family
            .asset_dependencies
            .iter()
            .map(|path| canonical_asset_path(path))
            .filter(|path| path != &skeleton_key)
            .collect::<BTreeSet<_>>();
        merge_claim(
            &mut claims,
            family.key.game,
            skeleton_key,
            IndexedAssetKind::Skeleton,
            dependencies,
        );
        for source_kf in &family.recursive_kf_paths {
            merge_claim(
                &mut claims,
                family.key.game,
                canonical_asset_path(source_kf),
                IndexedAssetKind::Kf,
                BTreeSet::new(),
            );
        }
    }
    for body in &catalog.body_variants {
        for body_path in &body.key.body_paths {
            let root = canonical_asset_path(body_path);
            let dependencies = body
                .asset_dependencies
                .iter()
                .map(|path| canonical_asset_path(path))
                .filter(|path| path != &root)
                .collect::<BTreeSet<_>>();
            merge_claim(
                &mut claims,
                body.key.rig.game,
                root,
                IndexedAssetKind::Body,
                dependencies,
            );
        }
        for dependency in &body.asset_dependencies {
            let path = canonical_asset_path(dependency);
            if body
                .key
                .body_paths
                .iter()
                .any(|body| canonical_asset_path(body) == path)
            {
                continue;
            }
            if let Some(kind) = dependency_kind(&path) {
                merge_claim(&mut claims, body.key.rig.game, path, kind, BTreeSet::new());
            }
        }
    }

    claims
        .into_iter()
        .collect::<Vec<_>>()
        .into_par_iter()
        .filter_map(|((game, path), (kind, dependencies))| {
            let content_hash_blake3 = match kf_hashes.get(&(game, path.clone())) {
                Some(hash) => hash.clone(),
                None => {
                    let source = asset_file(&roots.game(game), &path);
                    blake3::hash(&source_vfs::read(&source).ok()?).to_hex().to_string()
                }
            };
            let skeleton = catalog
                .rig_families
                .iter()
                .find(|family| {
                    family.key.game == game && canonical_asset_path(&family.key.skeleton_path) == path
                })
                .and_then(|family| skeletons.get(&family.key));
            Some(IndexedSourceAssetEvidence {
                game,
                path,
                kind,
                content_hash_blake3,
                dependencies: dependencies.into_iter().collect(),
                root_nodes: skeleton
                    .map(|skeleton| skeleton.root_nodes.clone())
                    .unwrap_or_default(),
                skeleton_runtime_name: skeleton.map(|skeleton| skeleton.runtime_name.clone()),
                skeleton_float_slots: skeleton
                    .map(|skeleton| skeleton.float_slots.clone())
                    .unwrap_or_default(),
            })
        })
        .collect()
}

fn merge_claim(
    claims: &mut BTreeMap<(LegacyCreatureGame, String), (IndexedAssetKind, BTreeSet<String>)>,
    game: LegacyCreatureGame,
    path: String,
    kind: IndexedAssetKind,
    dependencies: BTreeSet<String>,
) {
    claims
        .entry((game, path))
        .and_modify(|(_, current)| current.extend(dependencies.iter().cloned()))
        .or_insert((kind, dependencies));
}

fn dependency_kind(path: &str) -> Option<IndexedAssetKind> {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension)?;
    match extension {
        "nif" => Some(IndexedAssetKind::Body),
        "kf" => Some(IndexedAssetKind::Kf),
        "bgsm" | "bgem" => Some(IndexedAssetKind::Material),
        "dds" => Some(IndexedAssetKind::Texture),
        _ => None,
    }
}

fn extracted_mesh_root(source_data_root: &Path) -> PathBuf {
    for name in ["Meshes", "meshes"] {
        let candidate = source_data_root.join(name);
        if source_vfs::is_dir(&candidate) {
            return candidate;
        }
    }
    source_data_root.to_path_buf()
}

/// A single-game record set reads its game's meshes from whichever root holds them (`game_mesh_root`); only a
/// record set that carries both FNV and FO3 creatures needs distinct `fnv/` and `fo3/` namespaces.
fn validate_game_asset_roots(
    records: &[LegacyRecordSource<'_>],
    mesh_root: &Path,
) -> Result<(), FnvFo3LiveRecipeBuildError> {
    let games = records
        .iter()
        .filter(|source| source.record.sig.as_str() == "CREA")
        .map(|source| source.provenance.game)
        .collect::<BTreeSet<_>>();
    if games.contains(&LegacyCreatureGame::Fnv)
        && games.contains(&LegacyCreatureGame::Fo3)
        && game_mesh_root(mesh_root, LegacyCreatureGame::Fnv)
            == game_mesh_root(mesh_root, LegacyCreatureGame::Fo3)
    {
        return Err(FnvFo3LiveRecipeBuildError::Input(
            "an FNV+FO3 record set requires distinct fnv/ and fo3/ source roots".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
fn asset_path(mesh_root: &Path, relative: &str) -> PathBuf {
    canonical_asset_path(relative)
        .split('/')
        .fold(mesh_root.to_path_buf(), |path, component| {
            path.join(component)
        })
}

fn asset_file(mesh_roots: &[PathBuf], relative: &str) -> PathBuf {
    find_mesh(mesh_roots, &canonical_asset_path(relative))
}

fn canonical_asset_path(path: &str) -> String {
    let normalized = path
        .trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase();
    normalized
        .strip_prefix("meshes/")
        .unwrap_or(&normalized)
        .to_string()
}

#[cfg(test)]
mod serial_reference {
    use super::*;

    pub(super) fn reconstruct_skeleton_evidence(
        catalog: &CreatureCorpusPlan,
        mesh_root: &Path,
        required_float_slots: &BTreeMap<RigFamilyKey, Vec<String>>,
    ) -> BTreeMap<RigFamilyKey, LiveSkeletonEvidence> {
        let mut skeletons = BTreeMap::new();
        for family in &catalog.rig_families {
            let family_mesh_root = game_mesh_root(mesh_root, family.key.game);
            let source = asset_path(&family_mesh_root, &family.key.skeleton_path);
            let runtime_name = source
                .file_stem()
                .and_then(|value| value.to_str())
                .filter(|value| !value.trim().is_empty())
                .unwrap_or("Skeleton");
            let Ok(receipt) = conv_anims::skeleton::convert_source_owned_skeleton_artifact(
                &source,
                "Actors\\B21_FnvFo3Evidence\\CharacterAssets\\Skeleton.hkx",
                runtime_name,
                required_float_slots
                    .get(&family.key)
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
            ) else {
                continue;
            };
            let root_nodes = receipt
                .ordered_bone_names
                .iter()
                .zip(&receipt.parent_indices)
                .filter_map(|(name, parent)| (*parent < 0).then_some(name.clone()))
                .collect();
            skeletons.insert(
                family.key.clone(),
                LiveSkeletonEvidence {
                    root_nodes,
                    runtime_name: receipt.skeleton_name,
                    ordered_bones: receipt.ordered_bone_names,
                    float_slots: receipt.float_slot_names,
                },
            );
        }
        skeletons
    }

    pub(super) fn collect_required_float_slots(
        catalog: &CreatureCorpusPlan,
        mesh_root: &Path,
    ) -> BTreeMap<RigFamilyKey, Vec<String>> {
        catalog
            .rig_families
            .iter()
            .map(|family| {
                let family_mesh_root = game_mesh_root(mesh_root, family.key.game);
                let mut slots = BTreeMap::<String, String>::new();
                for source_kf in &family.recursive_kf_paths {
                    let source = asset_path(&family_mesh_root, source_kf);
                    let Ok(bytes) = source_vfs::read(source) else {
                        continue;
                    };
                    let Ok(evidence) =
                        parse_creature_kf_evidence(&bytes, source_kf, family.key.game, None, None)
                    else {
                        continue;
                    };
                    let KfParseEvidence::Parsed(sequence) = evidence.sequence else {
                        continue;
                    };
                    for slot in sequence.binding.required_float_slots {
                        merge_animation_slot(&mut slots, slot);
                    }
                }
                (family.key.clone(), slots.into_values().collect())
            })
            .collect()
    }

    pub(super) fn load_motion_evidence(
        catalog: &CreatureCorpusPlan,
        mesh_root: &Path,
        skeletons: &BTreeMap<RigFamilyKey, LiveSkeletonEvidence>,
    ) -> Vec<CreatureMotionFamilyEvidence> {
        catalog
            .rig_families
            .iter()
            .map(|family| {
                let family_mesh_root = game_mesh_root(mesh_root, family.key.game);
                let skeleton = skeletons.get(&family.key);
                let bound_nodes = skeleton.map(|skeleton| {
                    with_body_part_nodes(&skeleton.ordered_bones, catalog, &family.key, std::slice::from_ref(&family_mesh_root))
                });
                let kf_evidence = family
                    .recursive_kf_paths
                    .iter()
                    .map(|source_kf| {
                        let source = asset_path(&family_mesh_root, source_kf);
                        let bytes = match source_vfs::read(&source) {
                            Ok(bytes) => bytes,
                            Err(_) => {
                                return CreatureKfEvidence {
                                    source_game: family.key.game,
                                    source_kf: source_kf.clone(),
                                    sequence: KfParseEvidence::MissingAsset,
                                    idle_claims: Vec::new(),
                                };
                            }
                        };
                        let contract = skeleton.zip(bound_nodes.as_ref()).map(|(skeleton, bound_nodes)| CreatureKfSkeletonContract {
                            skeleton_path: &family.key.skeleton_path,
                            ordered_bone_names: bound_nodes,
                            ordered_float_slot_names: &skeleton.float_slots,
                        });
                        parse_creature_kf_evidence(&bytes, source_kf, family.key.game, None, contract)
                            .unwrap_or_else(|error| CreatureKfEvidence {
                                source_game: family.key.game,
                                source_kf: source_kf.clone(),
                                sequence: KfParseEvidence::ParseFailed(error.to_string()),
                                idle_claims: Vec::new(),
                            })
                    })
                    .collect();
                CreatureMotionFamilyEvidence {
                    rig: family.key.clone(),
                    referenced_kfs: family.recursive_kf_paths.clone(),
                    kf_evidence,
                    weapon_attacks: Vec::new(),
                    creature_traits: Vec::new(),
                    weapon_blocker: None,
                    folded_weapons: Vec::new(),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_attack_named_clip_nothing_classifies_leaves_a_ground_creature_passive() {
        use super::super::catalog::{AttackSet, CreatureFamilyKind, GraphReadiness};
        use super::super::motion::{FamilyMotionReadiness, MotionCandidate, MotionRoleCandidates, RoleReadiness};
        let rig = RigFamilyKey { game: LegacyCreatureGame::Fnv, skeleton_path: "thefrontier/creatures/threewheeler/skeleton.nif".into() };
        let attack = AttackSet { rig: rig.clone(), family_kind: CreatureFamilyKind::Organic, profile: AttackProfile::Melee,
            animation_paths: vec![], melee_candidates: vec!["thefrontier/creatures/threewheeler/1hmattackleft.kf".into()],
            ranged_candidates: vec![], looping_candidates: vec![], graph_readiness: GraphReadiness::NeedsMeleeGraph };
        let clip: MotionCandidate = serde_json::from_str(r###"{"source_game":"fnv","source_kf":"thefrontier/creatures/threewheeler/mtidle.kf","sequence_index":0,"sequence_name":"mtIdle","cycle":"loop","looping":true,"events":[],"idle_claims":[],"binding":{"source_skeleton_path":"thefrontier/creatures/threewheeler/skeleton.nif","transform_track_count":1,"ordered_transform_targets":["Bip01"],"float_track_count":0,"controller_types":["NiTransformController"],"interpolator_types":["NiTransformInterpolator"],"overlay_targets":[],"required_float_slots":[],"compatibility":"verified","compatibility_detail":null},"root_motion":{"Stationary":{"accum_root":"Bip01"}},"confidence":"high","evidence":[],"ambiguous_with":[]}"###).unwrap();
        let mut motion = CreatureFamilyMotionSet { rig, readiness: FamilyMotionReadiness::Ready, kf_accounting: vec![],
            roles: [MotionRole::Idle, MotionRole::GroundLocomotion].map(|role| MotionRoleCandidates { role, candidates: vec![clip.clone()], readiness: RoleReadiness::Ready }).to_vec() };
        assert_eq!(infer_capability(&attack, Some(&motion)), CreatureGraphCapability::PassiveGround);
        motion.roles.push(MotionRoleCandidates { role: MotionRole::MeleeAttack, candidates: vec![clip], readiness: RoleReadiness::Ready });
        assert_eq!(infer_capability(&attack, Some(&motion)), CreatureGraphCapability::GroundMelee);
    }

    fn family(game: LegacyCreatureGame, skeleton_path: &str, recursive_kf_paths: Vec<String>) -> RigFamily {
        RigFamily {
            key: RigFamilyKey { game, skeleton_path: skeleton_path.to_string() },
            members: Vec::new(),
            direct_kf_paths: Vec::new(),
            asset_dependencies: std::iter::once(skeleton_path.to_string()).chain(recursive_kf_paths.iter().cloned()).collect(),
            recursive_kf_paths,
            readiness: super::super::catalog::AssetReadiness::Ready,
        }
    }

    fn catalog(rig_families: Vec<RigFamily>) -> CreatureCorpusPlan {
        CreatureCorpusPlan {
            records: Vec::new(),
            rig_families,
            body_variants: Vec::new(),
            attack_sets: Vec::new(),
            accounting: Default::default(),
        }
    }

    fn assert_matches_serial(catalog: &CreatureCorpusPlan, mesh_root: &Path) -> usize {
        let slots = serial_reference::collect_required_float_slots(catalog, mesh_root);
        let skeletons = serial_reference::reconstruct_skeleton_evidence(catalog, mesh_root, &slots);
        let motion = serial_reference::load_motion_evidence(catalog, mesh_root, &skeletons);
        let roots = MeshRoots { base: mesh_root, mods: &[] };
        let (pooled_skeletons, pooled_motion, kf_hashes) = load_family_kf_evidence(catalog, roots);
        for (family, expected_motion) in catalog.rig_families.iter().zip(&motion) {
            let fallback = family_kf_evidence_with_limit(catalog, family, roots, 0);
            assert_eq!(fallback.skeleton.as_ref(), skeletons.get(&family.key));
            assert_eq!(&fallback.motion, expected_motion);
        }
        assert_eq!(pooled_skeletons, skeletons);
        assert_eq!(pooled_motion, motion);
        assert_eq!(
            index_source_assets(catalog, roots, &pooled_skeletons, &kf_hashes),
            index_source_assets(catalog, roots, &skeletons, &KfHashes::new()),
        );
        pooled_skeletons.len()
    }

    #[test]
    fn pooled_kf_evidence_matches_serial_on_missing_and_broken_assets() {
        let temp = tempfile::tempdir().unwrap();
        let creature = temp.path().join("fnv").join("meshes").join("creatures").join("fake");
        fs::create_dir_all(&creature).unwrap();
        fs::write(creature.join("skeleton.nif"), b"not a nif").unwrap();
        fs::write(creature.join("broken.kf"), b"not a kf").unwrap();
        let plan = catalog(vec![
            family(
                LegacyCreatureGame::Fnv,
                "Creatures\\Fake\\Skeleton.nif",
                std::iter::once("creatures\\fake\\broken.kf".into()).chain((0..KF_DECODE_BATCH + 1).map(|clip| format!("creatures\\fake\\missing{clip}.kf"))).collect(),
            ),
            family(LegacyCreatureGame::Fnv, "creatures\\absent\\skeleton.nif", vec!["creatures\\absent\\idle.kf".into()]),
        ]);
        for workers in [1, 16] {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(workers).build().unwrap();
            assert_eq!(pool.install(|| assert_matches_serial(&plan, temp.path())), 0);
        }
    }

    #[test]
    fn single_game_primary_root_resolves_its_meshes_and_passes_the_two_game_guard() {
        use super::super::catalog::CreatureProvenance;
        use conv_legacy_model::ids::{FormKey, SigCode};
        let temp = tempfile::tempdir().unwrap();
        let primary = temp.path().join("extracted").join("fo3");
        let meshes = primary.join("Meshes");
        fs::create_dir_all(meshes.join("creatures")).unwrap();
        let interner = StringInterner::new();
        let record = Record::new(SigCode(*b"CREA"), FormKey { local: 0x800, plugin: interner.intern("Fallout3.esm") });
        let source = |game| LegacyRecordSource { record: &record, provenance: CreatureProvenance { game, source_plugin: "Fallout3.esm".into(), precedence: 0 } };

        let mesh_root = extracted_mesh_root(&primary);
        assert_eq!(game_mesh_root(&mesh_root, LegacyCreatureGame::Fo3), meshes);
        assert!(validate_game_asset_roots(&[source(LegacyCreatureGame::Fo3)], &mesh_root).is_ok());

        let namespaced = super::super::live::legacy_namespaced_source_data_root(&primary, LegacyCreatureGame::Fo3);
        assert_eq!(namespaced, temp.path().join("extracted"));
        let namespaced_mesh_root = extracted_mesh_root(&namespaced);
        assert_eq!(game_mesh_root(&namespaced_mesh_root, LegacyCreatureGame::Fo3), meshes);
        assert!(validate_game_asset_roots(&[source(LegacyCreatureGame::Fo3)], &namespaced_mesh_root).is_ok());

        assert!(validate_game_asset_roots(&[source(LegacyCreatureGame::Fnv), source(LegacyCreatureGame::Fo3)], &mesh_root).is_err());
    }

    fn kfs_under(mesh_root: &Path, relative: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![mesh_root.join(relative)];
        while let Some(directory) = stack.pop() {
            for entry in fs::read_dir(&directory).unwrap().flatten() {
                let path = entry.path();
                if source_vfs::is_dir(&path) {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("kf")) {
                    out.push(path.strip_prefix(mesh_root).unwrap().to_string_lossy().replace('/', "\\"));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn pooled_kf_evidence_matches_serial_on_extracted_fnv_rigs() {
        // extracted/ lives in the main checkout, an ancestor of a git worktree.
        let Some(mesh_root) = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .map(|root| root.join("extracted/fnv/meshes"))
            .chain([PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/fnv/meshes"))])
            .find(|root| source_vfs::is_dir(&root.join("creatures")))
        else {
            eprintln!("skipped: no extracted/fnv/meshes above {}", env!("CARGO_MANIFEST_DIR"));
            return;
        };
        let families = ["brahmin", "deathclaw", "blowfly", "dog", "eyebot", "ghoul", "giantant", "centaur"]
            .into_iter()
            .filter(|name| source_vfs::is_file(&mesh_root.join("creatures").join(name).join("skeleton.nif")))
            .map(|name| {
                let directory = format!("creatures\\{name}");
                family(LegacyCreatureGame::Fnv, &format!("{directory}\\skeleton.nif"), kfs_under(&mesh_root, &directory.replace('\\', "/")))
            })
            .collect::<Vec<_>>();
        let count = families.len();
        assert!(count > 0);
        let pool = rayon::ThreadPoolBuilder::new().num_threads(8).build().unwrap();
        assert_eq!(pool.install(|| assert_matches_serial(&catalog(families), &mesh_root)), count, "every real rig builds its skeleton");
    }
}
