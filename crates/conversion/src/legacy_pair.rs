//! State the legacy pairs own (FNV/FO3 scripting, the creature corpus and its Skyrim rider), and the
//! borrowed view of the run they work through, so their code does not take `ConversionRun`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use conv_legacy_model::formkey_mapper::MapperState;
use conv_legacy_model::ids::{FormKey, SigCode};
use crate::run::{
    CreatureActorActionReservationReceipt, CreatureAncillaryNpcReservation, CreatureDependencyAdmission,
    CreaturePrimaryNpcReservation, FnvScriLink, RunConfig, SkyrimCreatureAncillaryReservationReceipt,
    SkyrimCreatureRecordReservation, SkyrimDialogueLiveProjection, SkyrimPackLiveProjection,
    SkyrimQuestRuntimeAssetCopyReceipt, SkyrimStoryManagerLiveProjection, TargetMasterRecordContext,
};
use conv_legacy_model::schema::AuthoringSchema;
use crate::sinks::SinkSet;
use conv_legacy_model::sym::StringInterner;
use crate::game::Game;

/// Written under the output root of a pair that "Convert your own" builds on: each source record of the merged plugin that translate
/// wrote somewhere other than its own id (`"moved"`, hex locals), and each record a source master owns (`"masters"`), beside
/// `"source_plugin"` and `"output_plugin"`. A "Convert your own" run reads it, with `source_id_map.json`, to map base-game references.
pub const MOVED_IDS_FILE: &str = "debug/translate_id_map.json";

#[derive(Default)]
pub struct LegacyPairState {
    /// Native FNV SCRI links captured before the FNV pair hook drops SCRI.
    pub fnv_scri_links: Vec<FnvScriLink>,
    pub(crate) skyrim_bow_stagger_races:
        Vec<crate::skyrimse_fo4_runtime::bow_stagger::ProjectedRaceStagger>,
    pub(crate) legacy_pack_preflight_report: Option<conv_rules_legacy::translate::preflight::Report>,
    pub(crate) fnv_pending_vmad_targets: Vec<(String, String)>,
    pub(crate) fnv_pending_vmad_scripts:
        Vec<crate::fnv_legacy_scripting::script_synthesizer::TranslatedScript>,
    pub(crate) fnv_pending_info_fragments: Vec<crate::fnv_legacy_scripting::vmad::PendingInfoFragmentBinding>,
    /// Talk-scene INFOs that repeat another INFO's response, as (copy, original) output object ids; the copy gets its original's fragment.
    pub(crate) fnv_info_fragment_copies: Vec<(u32, u32)>,
    pub(crate) fnv_pending_quest_fragments: Vec<crate::fnv_legacy_scripting::vmad::PendingQuestFragmentBinding>,
    pub(crate) fnv_pending_term_fragments: Vec<crate::fnv_legacy_scripting::vmad::PendingTerminalFragmentBinding>,
    pub(crate) fnv_pending_pack_fragments: Vec<crate::fnv_legacy_scripting::vmad::PendingPackageFragmentBinding>,
    pub(crate) fnv_pending_scene_fragments:
        Vec<crate::fnv_legacy_scripting::vmad::PendingSceneFragmentBinding>,
    pub(crate) fnv_quest_runtime_component_plans: Vec<conv_quest_runtime::QuestRuntimeComponentPlan>,
    pub(crate) fnv_quest_runtime_expected_receipts: Vec<conv_quest_runtime::QuestRuntimeExpectedReceipt>,
    pub(crate) fnv_quest_runtime_synthetic_targets:
        BTreeMap<conv_quest_runtime::QuestRecordKey, conv_quest_runtime::QuestRecordKey>,
    pub(crate) fnv_quest_runtime_compiler_evidence:
        Vec<crate::fnv_legacy_scripting::vmad::CompiledScriptEvidence>,
    pub(crate) fnv_quest_runtime_receipts_finalized: bool,
    /// Output ids of deferred FNV quest/dialogue/scene records the scripting pass skipped; fixups null every reference to them.
    pub(crate) fnv_skipped_targets: Vec<FormKey>,
    /// Reserved NPC_ ids of creatures the corpus blocked: translate's generic stand-in there is removed too.
    pub(crate) fnv_blocked_creature_targets: Vec<FormKey>,
    /// Admitted creature scripts that failed translation (skipped with receipts, not required at compile).
    pub(crate) fnv_skipped_creature_scripts: Vec<FormKey>,
    pub(crate) skyrim_runtime_capability_plan:
        Option<crate::skyrimse_fo4_runtime::planner::SkyrimCapabilityPlan>,
    pub(crate) skyrim_runtime_receipt: Option<crate::skyrimse_fo4_runtime::SkyrimRuntimeReceipt>,
    pub(crate) skyrim_minimal_quest_action_requests:
        HashMap<String, Vec<crate::skyrimse_fo4_runtime::planner::SkyrimMinimalQuestActionSpec>>,
    pub(crate) skyrim_minimal_quest_class_prefix: Option<String>,
    pub(crate) skyrim_minimal_quest_projections:
        Vec<crate::skyrimse_fo4_runtime::quest::SkyrimQuestProjection>,
    pub(crate) skyrim_minimal_alias_projections:
        Vec<crate::skyrimse_fo4_runtime::alias::SkyrimAliasProjection>,
    pub(crate) skyrim_pack_projections: Vec<SkyrimPackLiveProjection>,
    pub(crate) skyrim_scene_projections: Vec<crate::skyrimse_fo4_runtime::scene::SkyrimSceneProjection>,
    pub(crate) skyrim_dialogue_projections: Vec<SkyrimDialogueLiveProjection>,
    pub(crate) skyrim_story_manager_projections: Vec<SkyrimStoryManagerLiveProjection>,
    pub(crate) skyrim_quest_runtime_voice_receipt:
        Option<crate::skyrimse_fo4_runtime::voice::SkyrimDialogueVoiceAssetReceipt>,
    pub(crate) skyrim_quest_runtime_asset_copy_receipt: Option<SkyrimQuestRuntimeAssetCopyReceipt>,
    pub(crate) skyrim_minimal_quest_compiler_evidence:
        Vec<crate::skyrimse_fo4_runtime::papyrus::SkyrimPscCompilerEvidence>,
    pub(crate) skyrim_minimal_quest_receipts_finalized: bool,
    pub(crate) skyrim_magic_resource_records: Option<[FormKey; 7]>,
    pub(crate) creature_dependency_plan_installed: bool,
    pub(crate) creature_plan: Option<crate::run::CreaturePlanInput>,
    pub(crate) creature_dependency_admissions: FxHashMap<FormKey, CreatureDependencyAdmission>,
    pub(crate) creature_dependency_terminals: FxHashSet<FormKey>,
    pub(crate) creature_primary_npc_reservations: Vec<CreaturePrimaryNpcReservation>,
    pub(crate) creature_ancillary_npc_reservations: Vec<CreatureAncillaryNpcReservation>,
    pub(crate) skyrim_creature_record_reservations: Vec<SkyrimCreatureRecordReservation>,
    pub(crate) skyrim_creature_batch_owned_sources: FxHashSet<FormKey>,
    pub(crate) skyrim_creature_ancillary_reservations: Vec<SkyrimCreatureAncillaryReservationReceipt>,
    pub(crate) skyrim_creature_ancillary_reservations_installed: bool,
    pub(crate) creature_actor_action_reservations: Vec<CreatureActorActionReservationReceipt>,
    pub(crate) creature_actor_action_reservations_installed: bool,
    /// The recipe evidence plan_creature_dependencies built, with its registry; discover_creature_corpus takes it when its own registry is equal.
    pub(crate) creature_recipe_evidence: Option<(
        conv_rules_legacy::translate::creatures::dependencies::FnvFo3CreatureDependencyRegistry,
        conv_rules_legacy::translate::creatures::live_builder::FnvFo3LiveRecipeEvidence,
    )>,
}

pub struct LegacyRun<'a> {
    pub source: Game,
    pub target: Game,
    pub source_handle_id: u64,
    pub target_handle_id: u64,
    pub master_handle_ids: &'a [u64],
    pub(crate) target_master_record_contexts: &'a [TargetMasterRecordContext],
    pub interner: &'a mut StringInterner,
    pub schema_source: &'a Arc<AuthoringSchema>,
    pub schema_target: &'a Arc<AuthoringSchema>,
    pub config: &'a RunConfig,
    pub mapper_state: &'a mut Option<MapperState>,
    pub output_sink: Option<&'a SinkSet>,
    pub legacy: &'a mut LegacyPairState,
}

impl LegacyRun<'_> {
    /// The record a converted master (a `converted_masters` plugin) holds at `form_key`, if it is open.
    pub(crate) fn read_target_record_if_available(&self, form_key: FormKey) -> Result<Option<conv_legacy_model::record::Record>, crate::run::RunError> {
        crate::run::read_target_record_if_available(
            self.interner, &self.config.output_plugin_name, self.target_handle_id, self.target_master_record_contexts, self.schema_target, form_key,
        )
    }

    pub(crate) fn is_admitted_creature_dependency(&self, form_key: FormKey, signature: SigCode) -> bool {
        self.legacy
            .creature_dependency_admissions
            .get(&form_key)
            .is_some_and(|admission| admission.source_signature == signature)
    }

}
