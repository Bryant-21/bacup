//! Pure FNV/FO3 recipe-to-source-rig adapter: validates already converted artifacts and constructs an executable precommit
//! recipe. It performs no conversion or publication.

use std::collections::BTreeSet;
use std::sync::Arc;

use nif_core_native::creature_closure::{CreatureClosureReceipt, CreatureNifRole};
use serde::Serialize;
use thiserror::Error;

use conv_rigs::{
    CapabilityGraphManifest, CreatureActorActionRecordPlan, CreatureAttackRecordProjection,
    CreatureBodyPartProjection, CreatureGraphTemplate, CreatureManifest,
    CreatureRecordKeyPlan, CreatureRecordProjectionManifest, RaceDataMapping,
    SourceRigArtifactReceipt, SourceRigBridgeError,
    SourceRigConvertedArtifactRequestReceipt, SourceRigExecutableRecipe, SourceRigFieldDecision,
    SourceRigFieldReceipt, SourceRigPairRegistryEvidence, SourceRigRecipeBridgeInput,
    SourceRigRecipeError, SourceRigRecordBatchIntent, SourceRigRuntimeModelClosureReceipt,
    SourceRigSelectedFamilyEvidence, SkeletonDecl,
    build_source_rig_executable_recipe_with_runtime_model_closure,
};

use super::catalog::{LegacyCreatureGame, RigFamilyKey};
use super::motion::MotionRole;
use super::recipe::{
    CanonicalAssetClaim, CreatureFamilyRecipeJob, CreatureFamilyRecipeRegistry,
    CreatureGraphCapability, CreatureRecipeAccounting, CreatureRecordRecipeDisposition,
    CreatureRecordRecipeEntry, FamilyRecipeDisposition, IndexedAssetKind,
};

pub const FNV_FO3_SOURCE_RIG_BRIDGE_SCHEMA: &str = "fnv_fo3_creature_recipe_v4";

#[derive(Serialize)]
struct SelectedPairRegistryEvidence<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    profile_race_data: Option<&'a super::profile_race_data::CreatureProfileRaceData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    template_branch: Option<&'a super::templates::LegacyTemplateBranchReceipt>,
    schema_version: u32,
    registry_blake3: &'a str,
    accounting: &'a CreatureRecipeAccounting,
    record: &'a CreatureRecordRecipeEntry,
    family: &'a CreatureFamilyRecipeJob,
}

#[derive(Clone, Debug)]
pub struct FnvFo3SourceRigAdapterInput {
    pub profile_race_data: Option<super::profile_race_data::CreatureProfileRaceData>,
    pub template_branch: Option<super::templates::LegacyTemplateBranchReceipt>,
    pub registry: Arc<CreatureFamilyRecipeRegistry>,
    pub family: RigFamilyKey,
    pub creature_closure: CreatureClosureReceipt,
    pub creature_closure_request_blake3: String,
    pub artifact_requests: Vec<SourceRigConvertedArtifactRequestReceipt>,
    pub artifact_receipts: Vec<SourceRigArtifactReceipt>,
    pub runtime_model_closure: Option<SourceRigRuntimeModelClosureReceipt>,
    pub rig: CreatureManifest,
    pub graph: CapabilityGraphManifest,
    pub projection: CreatureRecordProjectionManifest,
    pub key_plan: CreatureRecordKeyPlan,
    pub actor_action_records: Vec<CreatureActorActionRecordPlan>,
    pub batch_intent: SourceRigRecordBatchIntent,
    pub field_receipts: Vec<SourceRigFieldReceipt>,
}

#[derive(Debug, Error)]
pub enum FnvFo3SourceRigBridgeError {
    #[error("invalid FNV/FO3 source-rig adapter evidence ({code}): {message}")]
    Invalid { code: &'static str, message: String },
    #[error("FNV/FO3 creature registry is invalid: {0}")]
    Registry(String),
    #[error(transparent)]
    SourceRig(#[from] SourceRigBridgeError),
    #[error(transparent)]
    Recipe(#[from] SourceRigRecipeError),
}


pub fn build_fnv_fo3_source_rig_bridge_input_prevalidated(
    input: FnvFo3SourceRigAdapterInput,
    expected_registry_blake3: &str,
) -> Result<SourceRigRecipeBridgeInput, FnvFo3SourceRigBridgeError> {
    build_fnv_fo3_source_rig_bridge_input_impl(input, Some(expected_registry_blake3))
}

fn build_fnv_fo3_source_rig_bridge_input_impl(
    input: FnvFo3SourceRigAdapterInput,
    expected_registry_blake3: Option<&str>,
) -> Result<SourceRigRecipeBridgeInput, FnvFo3SourceRigBridgeError> {
    let registry_blake3 = if let Some(expected) = expected_registry_blake3 {
        if input.registry.content_hash_blake3 != expected {
            return Err(FnvFo3SourceRigBridgeError::Registry(
                "prevalidated recipe registry hash differs from the adapter registry".to_string(),
            ));
        }
        expected.to_string()
    } else {
        input
            .registry
            .canonical_hash_blake3()
            .map_err(|error| FnvFo3SourceRigBridgeError::Registry(error.to_string()))?
    };
    let family = input
        .registry
        .families
        .iter()
        .find(|job| job.rig == input.family)
        .ok_or_else(|| {
            invalid(
                "family_missing",
                "selected family is absent from the registry",
            )
        })?;
    if !matches!(family.disposition, FamilyRecipeDisposition::Ready) {
        return Err(invalid(
            "family_not_ready",
            "only a terminal Ready family can produce a source-rig recipe",
        ));
    }

    let source_game = game_name(family.rig.game);
    validate_source_identity(&input, family, source_game)?;
    validate_family_contract(&input, family, source_game)?;
    validate_nif_closure(&input, family, source_game)?;
    validate_field_decisions(&input.field_receipts, source_game)?;

    let source_identity = input.projection.source_primary_identity.clone();
    let source_root_identity = input.template_branch.as_ref().map(|branch| {
        let root = &branch.profile().expect("validated template branch").root;
        conv_rigs::SourceCreatureIdentity { namespace: source_game.into(), plugin: root.plugin.clone(), local_form_id: root.local }
    });
    let record_identity = source_root_identity.as_ref().unwrap_or(&source_identity);
    let record = input
        .registry
        .records
        .iter()
        .find(|record| {
            record.source.local == record_identity.local_form_id
                && record
                    .source
                    .plugin
                    .eq_ignore_ascii_case(&record_identity.plugin)
        })
        .ok_or_else(|| {
            invalid(
                "source_member_missing",
                "primary source identity is absent from the selected registry evidence",
            )
        })?;
    let canonical_json =
        selected_pair_registry_canonical_json(&input.registry, record, family, &registry_blake3, input.template_branch.as_ref(), input.profile_race_data.as_ref())?;
    let canonical_json_blake3 = blake3::hash(canonical_json.as_bytes()).to_hex().to_string();
    let family_id = canonical_fnv_fo3_family_id(&family.rig);
    if input.batch_intent.family_id != family_id {
        return Err(invalid(
            "family_id_mismatch",
            format!(
                "batch family {:?} differs from evidence family {:?}",
                input.batch_intent.family_id, family_id
            ),
        ));
    }

    let actual_root_bone = family
        .actual_root_node
        .clone()
        .ok_or_else(|| invalid("actual_root_missing", "Ready family has no actual root"))?;
    let race_data = input.projection.race_data.clone();
    let selected_family = SourceRigSelectedFamilyEvidence {
        source_games: vec![source_game.to_string()],
        actual_root_bone,
        visual_skeleton_nif: input.rig.visual_skeleton_nif.clone(),
        visual_creature_closure_target_path: visual_closure_target(&input)?,
        animation_skeleton: input.rig.animation_skeleton.clone(),
        controller: input.rig.controller,
        graph: input.graph.clone(),
        clips: input.rig.clips.clone(),
        ragdoll: input.rig.ragdoll.clone(),
        race_data,
    };

    Ok(SourceRigRecipeBridgeInput {
        pair_registry: SourceRigPairRegistryEvidence {
            source_root_identity,
            schema: FNV_FO3_SOURCE_RIG_BRIDGE_SCHEMA.to_string(),
            canonical_json,
            registry_blake3,
            canonical_json_blake3,
            source_identity,
            family_id,
        },
        selected_family,
        creature_closure: input.creature_closure,
        creature_closure_request_blake3: input.creature_closure_request_blake3,
        artifact_requests: input.artifact_requests,
        artifact_receipts: input.artifact_receipts,
        rig: input.rig,
        graph: input.graph,
        projection: input.projection,
        key_plan: input.key_plan,
        actor_action_records: input.actor_action_records,
        batch_intent: input.batch_intent,
        field_receipts: input.field_receipts,
    })
}

fn selected_pair_registry_canonical_json(
    registry: &CreatureFamilyRecipeRegistry,
    record: &CreatureRecordRecipeEntry,
    family: &CreatureFamilyRecipeJob,
    registry_blake3: &str,
    template_branch: Option<&super::templates::LegacyTemplateBranchReceipt>,
    profile_race_data: Option<&super::profile_race_data::CreatureProfileRaceData>,
) -> Result<String, FnvFo3SourceRigBridgeError> {
    serde_json::to_string(&SelectedPairRegistryEvidence {
        profile_race_data,
        template_branch,
        schema_version: registry.schema_version,
        registry_blake3,
        accounting: &registry.accounting,
        record,
        family,
    })
    .map_err(|error| FnvFo3SourceRigBridgeError::Registry(error.to_string()))
}


pub fn build_fnv_fo3_source_rig_executable_recipe_prevalidated(
    mut input: FnvFo3SourceRigAdapterInput,
    expected_registry_blake3: &str,
) -> Result<SourceRigExecutableRecipe, FnvFo3SourceRigBridgeError> {
    let runtime_model_closure = input.runtime_model_closure.take();
    let bridge = build_fnv_fo3_source_rig_bridge_input_prevalidated(input, expected_registry_blake3)?;
    finish_source_rig_recipe(bridge, runtime_model_closure)
}

pub(super) fn finish_live_source_rig(
    bridge: SourceRigRecipeBridgeInput,
    runtime_model_closure: Option<SourceRigRuntimeModelClosureReceipt>,
    game: LegacyCreatureGame,
) -> Result<(SourceRigExecutableRecipe, CreatureClosureReceipt), FnvFo3SourceRigBridgeError> {
    validate_field_decisions(&bridge.field_receipts, game_name(game))?;
    let closure = bridge.creature_closure.clone();
    finish_source_rig_recipe(bridge, runtime_model_closure).map(|recipe| (recipe, closure))
}

fn finish_source_rig_recipe(
    bridge: SourceRigRecipeBridgeInput,
    runtime_model_closure: Option<SourceRigRuntimeModelClosureReceipt>,
) -> Result<SourceRigExecutableRecipe, FnvFo3SourceRigBridgeError> {
    build_source_rig_executable_recipe_with_runtime_model_closure(bridge, runtime_model_closure)
        .map_err(|error| match error {
            SourceRigBridgeError::RuntimeModelClosure(error) => FnvFo3SourceRigBridgeError::Recipe(error),
            error => FnvFo3SourceRigBridgeError::SourceRig(error),
        })
}

fn validate_source_identity(
    input: &FnvFo3SourceRigAdapterInput,
    family: &CreatureFamilyRecipeJob,
    source_game: &str,
) -> Result<(), FnvFo3SourceRigBridgeError> {
    let identity = &input.projection.source_primary_identity;
    if let Some(branch) = &input.template_branch {
        return validate_template_branch_identity(input, family, branch);
    }
    if !identity.namespace.eq_ignore_ascii_case(source_game) {
        return Err(invalid(
            "source_game_mismatch",
            "source identity namespace does not preserve the family game",
        ));
    }
    let member = input.registry.records.iter().find(|record| {
        record.source.local == identity.local_form_id
            && record.source.plugin.eq_ignore_ascii_case(&identity.plugin)
    });
    let Some(member) = member else {
        return Err(invalid(
            "source_member_missing",
            "primary source identity is not a family registry member",
        ));
    };
    let family_member = match &member.disposition {
        CreatureRecordRecipeDisposition::VisualOwner { rig, .. } => {
            rig == &family.rig && family.members.contains(&member.source)
        }
        CreatureRecordRecipeDisposition::Proxy {
            rig,
            terminal_visual_owners,
        } => {
            rig == &family.rig
                && terminal_visual_owners
                    .iter()
                    .any(|owner| family.members.contains(owner))
        }
        CreatureRecordRecipeDisposition::RejectedProxy { .. }
        | CreatureRecordRecipeDisposition::Special { .. } => false,
    };
    if member.provenance.game != family.rig.game || !family_member {
        return Err(invalid(
            "source_member_not_visual_owner",
            "source identity is not a visual owner or proven proxy of the selected family",
        ));
    }
    // The member lookup already pins the identity to the record's own plugin. Provenance names the run's source
    // plugin, which for Oblivion's AltarESPMain.esp snapshot is not the master each record lives in.
    Ok(())
}

fn validate_template_branch_identity(
    input: &FnvFo3SourceRigAdapterInput,
    family: &CreatureFamilyRecipeJob,
    branch: &super::templates::LegacyTemplateBranchReceipt,
) -> Result<(), FnvFo3SourceRigBridgeError> {
    branch.validate(family.rig.game).map_err(|error| invalid("template_branch_identity", error))?;
    let profile = branch.profile().map_err(|error| invalid("template_branch_path", error))?;
    let lookup = |key: &super::catalog::StableFormKey| input.registry.records.iter()
        .find(|record| record.source.local == key.local && record.source.plugin.eq_ignore_ascii_case(&key.plugin));
    let root = lookup(&profile.root).ok_or_else(|| invalid("template_root_missing", "template root is absent from source registry"))?;
    let model_owner = &profile.owners[6];
    let owner = lookup(model_owner).ok_or_else(|| invalid("template_model_owner_missing", "template model owner is absent from source registry"))?;
    if root.provenance.game != family.rig.game || owner.provenance.game != family.rig.game
        || !matches!(&owner.disposition, CreatureRecordRecipeDisposition::VisualOwner { rig, .. } if rig == &family.rig)
        || !family.members.contains(&owner.source) {
        return Err(invalid("template_model_owner_family", "template branch does not use its proven source visual family"));
    }
    // The catalog names a root's terminal visual owner by the first MODL along TPLT, ignoring "Use Model/Animation";
    // the branch profile follows the template flags, so its model owner (proven a VisualOwner of this family above)
    // may sit deeper than the catalog's terminal, or replace a root's own (marker) model. Only blockers unrelated to
    // template projection still reject the branch.
    let allowed = match &root.disposition {
        CreatureRecordRecipeDisposition::VisualOwner { .. } => true,
        CreatureRecordRecipeDisposition::Proxy { rig, .. } => rig == &family.rig,
        CreatureRecordRecipeDisposition::RejectedProxy { blockers } => !blockers.is_empty() && blockers.iter().all(|blocker| match blocker {
            super::recipe::RecordRecipeBlocker::RequiresLeveledTemplateProjection(_) => true,
            super::recipe::RecordRecipeBlocker::AmbiguousFamilies(families) => families.contains(&family.rig),
            _ => false,
        }),
        CreatureRecordRecipeDisposition::Special { reason } => matches!(reason, super::catalog::SpecialCreatureReason::StaticOrMarkerModel(_)),
    };
    if !allowed {
        return Err(invalid("template_source_boundary", format!("template branch bypasses an unrelated catalog blocker (root {} is {:?})", profile.root, root.disposition)));
    }
    if let Some(key) = profile.owners.iter().find(|key| lookup(key).is_none_or(|record| record.provenance.game != root.provenance.game)) {
        return Err(invalid("template_source_boundary", format!("template owner {key} is outside the root's source registry")));
    }
    let expected = if branch.wrapper {
        conv_rigs::SourceCreatureIdentity { namespace: game_name(family.rig.game).into(), plugin: profile.root.plugin.clone(), local_form_id: profile.root.local }
    } else { branch.generated_identity.clone() };
    if input.projection.source_primary_identity != expected
        || branch.wrapper != input.projection.templates.is_some()
        || !input.projection.variants.iter().any(|variant| variant.source_identity == branch.generated_identity)
        || (branch.wrapper && branch.plan.branch_paths().first() != Some(&branch.entry_indices)) {
        return Err(invalid("template_projection_identity", "template primary, generated branch NPC or canonical wrapper ownership differs from source proof"));
    }
    Ok(())
}

fn validate_family_contract(
    input: &FnvFo3SourceRigAdapterInput,
    family: &CreatureFamilyRecipeJob,
    source_game: &str,
) -> Result<(), FnvFo3SourceRigBridgeError> {
    let contract = family.graph_contract.as_ref().ok_or_else(|| {
        invalid(
            "graph_contract_missing",
            "Ready family has no graph contract",
        )
    })?;
    let expected_templates = match contract.capability {
        CreatureGraphCapability::PassiveGround => vec![CreatureGraphTemplate::PassiveGround],
        CreatureGraphCapability::GroundMelee => vec![CreatureGraphTemplate::GroundMelee],
        CreatureGraphCapability::GroundRangedProjectile => {
            vec![CreatureGraphTemplate::GroundRangedProjectile]
        }
        CreatureGraphCapability::GroundMeleeRanged => {
            vec![CreatureGraphTemplate::GroundMeleeRanged]
        }
        CreatureGraphCapability::GroundSwim => vec![CreatureGraphTemplate::GroundSwim],
        CreatureGraphCapability::GroundFly => vec![CreatureGraphTemplate::GroundFly],
        CreatureGraphCapability::Swim => vec![CreatureGraphTemplate::Swim],
        CreatureGraphCapability::Fly => vec![CreatureGraphTemplate::Fly],
        CreatureGraphCapability::StationaryTurret => {
            vec![CreatureGraphTemplate::StationaryTurret]
        }
        CreatureGraphCapability::RobotContinuousAttack => {
            vec![CreatureGraphTemplate::RobotContinuousAttack]
        }
        CreatureGraphCapability::HumanoidWeaponOverlay => {
            let has = |role| contract.required_roles.contains(&role);
            vec![super::live_preparations::humanoid_overlay_template(
                has(MotionRole::MeleeAttack),
                has(MotionRole::RangedAttack) || has(MotionRole::Projectile),
                family.indexed_motion_evidence.iter().flat_map(|motion| &motion.weapon_attacks).any(|weapon| weapon.is_ranged()),
            )]
        }
    };
    let overlays_match = match contract.capability {
        CreatureGraphCapability::HumanoidWeaponOverlay => !input.graph.overlays.is_empty(),
        _ => input.graph.overlays.is_empty(),
    };
    if !expected_templates.contains(&input.graph.template) || !overlays_match {
        return Err(invalid(
            "graph_template_mismatch",
            "target graph template or overlay channels differ from pair evidence",
        ));
    }
    let actual_root = family
        .actual_root_node
        .as_deref()
        .ok_or_else(|| invalid("actual_root_missing", "Ready family has no actual root"))?;
    let roots = input
        .rig
        .animation_skeleton
        .bones
        .iter()
        .filter(|bone| bone.parent_index.is_none())
        .collect::<Vec<_>>();
    if roots.len() != 1 || roots[0].name != actual_root {
        return Err(invalid(
            "actual_root_mismatch",
            "converted skeleton root differs from measured NIF root",
        ));
    }
    validate_body_part_root(&input.projection.body_parts, &input.rig.animation_skeleton, actual_root)?;
    let target = if let Some(profile) = &input.profile_race_data {
        super::profile_race_data::validate(profile, family)
            .map_err(|error| invalid("profile_race_data_invalid", error))?;
        if let Some(branch) = &input.template_branch {
            let expected_owner = &branch.profile().map_err(|error| invalid("profile_race_data_invalid", error))?.owners[1];
            if profile.stats_owner != *expected_owner {
                return Err(invalid("profile_race_data_owner_mismatch", "RACE Stats owner differs from the selected template branch"));
            }
        }
        match &profile.derivation.mapping {
            RaceDataMapping::Mapped { target } => target,
            _ => return Err(invalid("profile_race_data_invalid", "profile RACE is unmapped")),
        }
    } else {
        mapped_race_data(family)?
    };
    if &input.projection.race_data != target {
        return Err(invalid(
            "race_data_mismatch",
            "record projection RACE.DATA differs from measured derivation",
        ));
    }
    // FO4 scales this shared model-space shape through ScaleCustomCharacterController.
    if !input.projection.race_keywords.contains(&super::profile_race_data::controller_scale_keyword()) {
        return Err(invalid("controller_scale_keyword_missing", "source controller capsules require the target ScaleCustomCharacterController keyword"));
    }
    let capsule = family
        .race_data
        .as_ref()
        .and_then(|race| race.measured_evidence.capsule.as_ref())
        .ok_or_else(|| {
            invalid(
                "capsule_missing",
                "Ready family lacks a source controller capsule",
            )
        })?;
    if input.rig.capsule.height.to_bits() != capsule.total_height.to_bits()
        || input.rig.capsule.radius.to_bits() != capsule.radius.to_bits()
    {
        return Err(invalid(
            "capsule_mismatch",
            "runtime capsule differs from the shared family artifact evidence",
        ));
    }
    let controller_values = input
        .rig
        .controller
        .model_up_ms
        .into_iter()
        .chain(input.rig.controller.model_forward_ms)
        .chain(input.rig.controller.model_right_ms)
        .chain([input.rig.controller.model_scale]);
    if controller_values
        .into_iter()
        .any(|value| !value.is_finite())
        || input.rig.controller.model_scale <= 0.0
    {
        return Err(invalid(
            "controller_invalid",
            "controller basis and scale must be explicit finite evidence",
        ));
    }
    if input
        .projection
        .source_primary_identity
        .namespace
        .to_ascii_lowercase()
        != source_game
    {
        return Err(invalid(
            "controller_game_mismatch",
            "controller source game differs",
        ));
    }

    let unarmed = |projection: &CreatureAttackRecordProjection| matches!(projection, CreatureAttackRecordProjection::MeleeUnarmed { .. });
    let melee = !input.key_plan.melee_attacks.is_empty() || input.projection.attacks.iter().any(|attack| unarmed(&attack.projection));
    // A turret fires; a stationary creature with no ranged attack (Oblivion's Mehrunes Dagon) strikes unarmed.
    let fires = input.projection.attacks.iter().any(|attack| !unarmed(&attack.projection));
    let phantom = match contract.capability {
        CreatureGraphCapability::GroundRangedProjectile => melee,
        CreatureGraphCapability::StationaryTurret => melee && fires,
        _ => false,
    };
    if phantom {
        return Err(invalid(
            "phantom_melee_weapon",
            "nonmelee family declares a melee WEAP projection",
        ));
    }
    Ok(())
}

// The projection names `SkeletonDecl::body_part_root` of the measured root (live_preparations), not the root itself.
fn validate_body_part_root(
    body_parts: &CreatureBodyPartProjection,
    skeleton: &SkeletonDecl,
    actual_root: &str,
) -> Result<(), FnvFo3SourceRigBridgeError> {
    let expected = skeleton.body_part_root(actual_root);
    match body_parts {
        CreatureBodyPartProjection::SourceParts { root_node, .. } if *root_node == expected => Ok(()),
        CreatureBodyPartProjection::RootOnly32 { node, vats_target, .. } if *node == expected && *vats_target == expected => Ok(()),
        _ => Err(invalid("body_root_mismatch", "BPTD root projection differs from measured root")),
    }
}

fn validate_nif_closure(
    input: &FnvFo3SourceRigAdapterInput,
    family: &CreatureFamilyRecipeJob,
    source_game: &str,
) -> Result<(), FnvFo3SourceRigBridgeError> {
    input
        .creature_closure
        .validate()
        .map_err(|error| invalid("nif_closure_invalid", error.to_string()))?;
    if !input
        .creature_closure
        .source_game
        .eq_ignore_ascii_case(source_game)
        || !input
            .creature_closure
            .target_game
            .eq_ignore_ascii_case("fo4")
        || !is_lower_blake3(&input.creature_closure_request_blake3)
        || input.creature_closure_request_blake3 != input.creature_closure.request_blake3
    {
        return Err(invalid(
            "nif_closure_game",
            "NIF closure game or request hash differs from selected family",
        ));
    }
    let expected_skeleton = canonical_mesh_path(&family.rig.skeleton_path);
    let selected_body_paths = family
        .body_variants
        .iter()
        .flat_map(|variant| &variant.body_paths)
        .map(|path| canonical_mesh_path(path))
        .collect::<BTreeSet<_>>();
    let expected_bodies = family
        .assets
        .iter()
        .filter(|asset| {
            matches!(asset.kind, IndexedAssetKind::Body | IndexedAssetKind::Skeleton)
                && selected_body_paths.contains(&canonical_mesh_path(&asset.path))
        })
        .map(|asset| canonical_mesh_path(&asset.path))
        .collect::<BTreeSet<_>>();
    let actual_skeletons = input
        .creature_closure
        .inputs
        .iter()
        .filter(|entry| entry.role == CreatureNifRole::Skeleton)
        .map(|entry| canonical_mesh_path(&entry.source_data_relative_path))
        .collect::<BTreeSet<_>>();
    let actual_bodies = input
        .creature_closure
        .inputs
        .iter()
        .filter(|entry| entry.role == CreatureNifRole::Body)
        .map(|entry| canonical_mesh_path(&entry.source_data_relative_path))
        .collect::<BTreeSet<_>>();
    if actual_skeletons != BTreeSet::from([expected_skeleton]) || actual_bodies != expected_bodies {
        return Err(invalid(
            "nif_closure_sources",
            "NIF closure does not exactly cover the family skeleton and body variants",
        ));
    }
    for disposition in &input.creature_closure.inputs {
        let kind = match disposition.role {
            CreatureNifRole::Skeleton => IndexedAssetKind::Skeleton,
            CreatureNifRole::Body => IndexedAssetKind::Body,
            CreatureNifRole::BodyPartReplacement | CreatureNifRole::DependencyModel => {
                if disposition.source_byte_len == 0 || !is_lower_blake3(&disposition.source_blake3) || !input.creature_closure.artifacts.iter().any(|artifact| artifact.target_data_relative_path == disposition.target_data_relative_path && artifact.byte_len > 0 && is_lower_blake3(&artifact.fingerprint)) {
                    return Err(invalid("nif_closure_source_hash", "replacement NIF lacks source and output byte evidence"));
                }
                continue;
            }
        };
        let claim = asset(family, &disposition.source_data_relative_path, kind)?;
        if disposition.source_byte_len == 0
            || disposition.source_blake3 != claim.content_hash_blake3
        {
            return Err(invalid(
                "nif_closure_source_hash",
                format!(
                    "closure source bytes for {:?} differ from strict registry evidence",
                    disposition.source_data_relative_path
                ),
            ));
        }
    }
    let body_runtime = canonical_mesh_path(&input.projection.base.body_nif);
    if !input.creature_closure.inputs.iter().any(|entry| {
        entry.role == CreatureNifRole::Body
            && canonical_mesh_path(&entry.target_data_relative_path) == body_runtime
    }) {
        return Err(invalid(
            "body_projection_mismatch",
            "record body NIF is absent from the validated converted closure",
        ));
    }
    if let CreatureBodyPartProjection::SourceParts { parts, .. } = &input.projection.body_parts {
        for part in parts.iter().filter(|part| !part.limb_replacement.is_empty()) {
            if !input.creature_closure.inputs.iter().any(|entry| entry.role == CreatureNifRole::BodyPartReplacement && canonical_mesh_path(&entry.target_data_relative_path) == canonical_mesh_path(&part.limb_replacement)) {
                return Err(invalid("replacement_projection_mismatch", "BPTD replacement NIF is absent from converted closure"));
            }
        }
    }
    Ok(())
}

fn validate_field_decisions(
    receipts: &[SourceRigFieldReceipt],
    source_game: &str,
) -> Result<(), FnvFo3SourceRigBridgeError> {
    if receipts.is_empty() {
        return Err(invalid(
            "field_decisions_missing",
            "explicit per-field decisions are required",
        ));
    }
    for receipt in receipts {
        if receipt.field.trim().is_empty() || !is_lower_blake3(&receipt.value_blake3) {
            return Err(invalid(
                "field_decision_invalid",
                "field decision has an empty field or noncanonical hash",
            ));
        }
        let games_match = match &*receipt.decision {
            SourceRigFieldDecision::Source {
                source_game: game,
                source_field,
            } => game.eq_ignore_ascii_case(source_game) && !source_field.trim().is_empty(),
            SourceRigFieldDecision::Derived {
                source_games,
                source_fields,
                policy_id,
            } => {
                !source_games.is_empty()
                    && source_games
                        .iter()
                        .all(|game| game.eq_ignore_ascii_case(source_game))
                    && !source_fields.is_empty()
                    && source_fields.iter().all(|field| !field.trim().is_empty())
                    && !policy_id.trim().is_empty()
            }
            SourceRigFieldDecision::Policy { policy_id } => !policy_id.trim().is_empty(),
        };
        if !games_match {
            return Err(invalid(
                "field_decision_provenance",
                "field decision loses or changes FNV/FO3 provenance",
            ));
        }
    }
    Ok(())
}

fn mapped_race_data(
    family: &CreatureFamilyRecipeJob,
) -> Result<&conv_rigs::Fo4RaceDataTarget, FnvFo3SourceRigBridgeError> {
    let race = family
        .race_data
        .as_ref()
        .ok_or_else(|| invalid("race_data_missing", "Ready family has no RACE.DATA recipe"))?;
    match &race.derivation.mapping {
        RaceDataMapping::Mapped { target } => Ok(target),
        RaceDataMapping::Missing { .. } => Err(invalid(
            "race_data_missing",
            "Ready family has an incomplete RACE.DATA mapping",
        )),
    }
}

fn asset<'a>(
    family: &'a CreatureFamilyRecipeJob,
    path: &str,
    kind: IndexedAssetKind,
) -> Result<&'a CanonicalAssetClaim, FnvFo3SourceRigBridgeError> {
    let matches = family
        .assets
        .iter()
        .filter(|claim| {
            claim.game == family.rig.game
                && canonical_mesh_path(&claim.path) == canonical_mesh_path(path)
                && (claim.kind == kind || (kind == IndexedAssetKind::Body && claim.kind == IndexedAssetKind::Skeleton))
        })
        .collect::<Vec<_>>();
    if matches.len() != 1 || !is_lower_blake3(&matches[0].content_hash_blake3) {
        return Err(invalid(
            "asset_evidence_mismatch",
            format!("asset {path:?} has missing, ambiguous, or invalid {kind:?} evidence"),
        ));
    }
    Ok(matches[0])
}

fn visual_closure_target(
    input: &FnvFo3SourceRigAdapterInput,
) -> Result<String, FnvFo3SourceRigBridgeError> {
    let runtime_path = canonical_mesh_path(&input.rig.visual_skeleton_nif);
    let targets = input
        .creature_closure
        .inputs
        .iter()
        .filter(|entry| {
            entry.role == CreatureNifRole::Skeleton
                && canonical_mesh_path(&entry.target_data_relative_path) == runtime_path
        })
        .map(|entry| entry.target_data_relative_path.clone())
        .collect::<Vec<_>>();
    if targets.len() != 1 {
        return Err(invalid(
            "visual_closure_target_missing",
            "visual skeleton path is not uniquely owned by the NIF closure",
        ));
    }
    Ok(targets[0].clone())
}

pub fn canonical_fnv_fo3_family_id(rig: &RigFamilyKey) -> String {
    format!(
        "{}|{}",
        game_name(rig.game),
        canonical_mesh_path(&rig.skeleton_path)
    )
}

fn game_name(game: LegacyCreatureGame) -> &'static str {
    match game {
        LegacyCreatureGame::Fnv => "fnv",
        LegacyCreatureGame::Fo3 => "fo3",
        LegacyCreatureGame::Oblivion => "oblivion",
    }
}

fn canonical_mesh_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/").to_ascii_lowercase();
    path.strip_prefix("meshes/").unwrap_or(&path).to_string()
}

fn is_lower_blake3(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn invalid(code: &'static str, message: impl std::fmt::Display) -> FnvFo3SourceRigBridgeError {
    FnvFo3SourceRigBridgeError::Invalid {
        code,
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_rigs::BoneDecl;

    #[test]
    fn a_scene_root_with_several_nodes_validates_the_bone_tree_body_part_root() {
        // nvsecuritron/skeleton.nif: live_preparations projects Bip01; rejecting it dropped every securitron NPC.
        let skeleton = SkeletonDecl {
            path: String::new(),
            runtime_name: String::new(),
            bones: [("Scene Root", None), ("Bip01", Some(0)), ("Bip01 NonAccum", Some(1)), ("PCloud02Smoke-Emitter", Some(0))]
                .into_iter()
                .map(|(name, parent_index)| BoneDecl { name: name.to_string(), parent_index })
                .collect(),
            float_slots: Vec::new(),
        };
        let projected = CreatureBodyPartProjection::root_only_32(skeleton.body_part_root("Scene Root"));
        assert!(validate_body_part_root(&projected, &skeleton, "Scene Root").is_ok());
        assert!(matches!(
            validate_body_part_root(&CreatureBodyPartProjection::root_only_32("Scene Root"), &skeleton, "Scene Root"),
            Err(FnvFo3SourceRigBridgeError::Invalid { code: "body_root_mismatch", .. })
        ));
    }
}

