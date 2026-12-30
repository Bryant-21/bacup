//! Every step `run_unified` performs after the record and asset tracks, in run order, with its label gate.

use std::sync::{Arc, Mutex};

use conv_core::converter_ids::ConverterIds;
use conversion_native::hkx_post::declare::TreeSnapshot;
use conversion_native::game::Game;
use regen_core::{ArchiveSink, JobKey, JobKind, JobRef, StageId};

use crate::model::models::{ConversionContext, PluginPortOptions, PluginPortRequest};
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::system::target_assets::TargetAssetStore;
use crate::unified::post::inputs::PostInputs;
use crate::unified::post::{
    catalogs, first_person_arms, legacy_addon_skins, legacy_pipboy, legacy_weapon_mods, lighting, lodl, materials, menu_media, tales_ui, water_recx, world,
};

pub struct PostEnv<'a> {
    pub request: &'a PluginPortRequest,
    pub ctx: &'a ConversionContext,
    pub runner: &'a Runner<'a>,
    pub native_overwrite_paths: &'a [String],
    pub target_asset_store: Option<&'a dyn TargetAssetStore>,
    pub inputs: &'a PostInputs,
    /// Spill mode: the run's archive, so declared outputs land in the spills like other sink writes.
    pub archive: Option<Arc<dyn ArchiveSink>>,
    pub converter_ids: &'a Mutex<Option<ConverterIds>>,
}

impl PostEnv<'_> {
    /// `f` over the record run's keyed converter ids. Without a record run, keys resolve against the shipped registry alone.
    pub fn with_converter_ids<T>(&self, f: impl FnOnce(&mut ConverterIds) -> T) -> T {
        let mut held = self.converter_ids.lock().unwrap_or_else(|e| e.into_inner());
        match held.as_mut() {
            Some(ids) => f(ids),
            None => f(&mut ConverterIds::shipped(&self.ctx.output_plugin_name)),
        }
    }
}

pub type PostBody = fn(&PostEnv) -> UnifiedResult<()>;

pub enum Body {
    Run(PostBody),
    /// Needs the driver's track state (asset runs, sink, hooks); the driver dispatches it.
    Driver(DriverStage),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverStage {
    FinalizePluginRecords,
    BuildPrecombines,
    GeneratePrevis,
    AnimText,
    Lod,
    PackBa2,
}

#[derive(Clone, Debug, Default)]
pub struct PostGate {
    pub has_ctx: bool,
    pub fo76_fo4: bool,
    /// fnv:fo4 or fo3:fo4.
    pub legacy_fo4: bool,
    pub build_precombines: bool,
    pub generate_previs: bool,
    pub upgrade_fo4_materials: bool,
    pub validate_collision: bool,
    pub has_lod_hook: bool,
    pub enable_ba2: bool,
    /// `generate_anim_text_data`, weapon animation profiles, or FO76 behaviour anim-text needed.
    pub anim_text: bool,
    /// The run writes a plugin (an assets-only user mod does not).
    pub build_esp: bool,
    pub user_mod: bool,
    /// `bake_lighting` on a FO4 target that writes a plugin.
    pub bake_lighting: bool,
    /// `bake_world` on a FO4 target that writes a plugin.
    pub bake_world: bool,
    /// `write_lodl` on fo76:fo4 when the run writes a plugin.
    pub write_lodl: bool,
}

impl PostGate {
    pub fn for_request(request: &PluginPortRequest, has_ctx: bool, has_lod_hook: bool, enable_ba2: bool) -> Self {
        let options = &request.options;
        Self {
            has_ctx,
            fo76_fo4: (request.source_game, request.target_game) == (Game::Fo76, Game::Fo4),
            legacy_fo4: matches!(request.source_game, Game::Fnv | Game::Fo3) && request.target_game == Game::Fo4,
            build_precombines: options.build_precombines,
            generate_previs: options.generate_previs,
            upgrade_fo4_materials: options.upgrade_fo4_materials,
            validate_collision: options.validate_collision,
            has_lod_hook,
            enable_ba2,
            anim_text: false,
            build_esp: options.build_esp,
            user_mod: request.user_mod,
            bake_lighting: options.bake_lighting && request.target_game == Game::Fo4 && options.build_esp,
            bake_world: options.bake_world && request.target_game == Game::Fo4 && options.build_esp,
            write_lodl: options.write_lodl
                && (request.source_game, request.target_game) == (Game::Fo76, Game::Fo4)
                && options.build_esp,
        }
    }
}

pub struct PostPhase {
    pub id: StageId,
    pub label: &'static str,
    pub gate: fn(&PostGate) -> bool,
    pub body: Body,
    /// Stages whose products this one reads, besides the join.
    pub reads: &'static [StageId],
    /// Data-relative folders the body writes; its net change there is declared to the sink.
    pub writes: &'static [&'static str],
}

/// Where the Tales and catalog stages write under `data/`. Their `F4SE/` catalogs sit beside it and are not archive members.
pub const TALES_OUTPUTS: &[&str] = &[
    "Interface",
    "Meshes/actors/character/animations/B21",
    "Meshes/actors/PowerArmor/animations/B21",
    "Meshes/ATX/architecture/Workshop",
    "Meshes/Architecture/workshop",
    "Meshes/B21",
    "Sound/B21Legacy",
    "Sound/B21Skyrim",
    "Sound/FX/B21",
    "Sound/FX/UI",
    "Sound/FX/WPN/equipdown",
    "Textures/atx/interface",
    "Textures/interface",
    "Textures/shared",
];

const TALES_READS: &[StageId] = &[StageId::WriteEsm];

pub enum Step {
    Phase(PostPhase),
    /// `remove_legacy_tales_catalogs(mod_root)`, unlabelled, always runs.
    RemoveLegacyTalesCatalogs,
    /// Collision validation, unlabelled and report-only; runs when `validate_collision`.
    CollisionValidation,
    /// Writes the final plugin Finalize Plugin Records left pending, with the precombine and previs
    /// stamps; unlabelled, always runs.
    WriteEsm,
}

impl Step {
    pub fn id(&self) -> StageId {
        match self {
            Step::Phase(phase) => phase.id,
            Step::RemoveLegacyTalesCatalogs => StageId::RemoveLegacyTalesCatalogs,
            Step::CollisionValidation => StageId::CollisionValidation,
            Step::WriteEsm => StageId::WriteEsm,
        }
    }

    pub fn reads(&self) -> &'static [StageId] {
        match self {
            Step::Phase(phase) => phase.reads,
            Step::WriteEsm => &[StageId::FinalizePluginRecords, StageId::BuildPrecombines, StageId::GeneratePrevis],
            _ => &[],
        }
    }
}

fn phase(id: StageId, gate: fn(&PostGate) -> bool, body: Body) -> Step {
    Step::Phase(PostPhase { id, label: id.label(), gate, body, reads: &[], writes: &[] })
}

/// A FO76 Tales or catalog stage: runs with a ctx on fo76:fo4, reads the final plugin, writes [`TALES_OUTPUTS`].
fn tales(id: StageId, body: Body) -> Step {
    tales_gated(id, fo76_ctx, body)
}

fn tales_gated(id: StageId, gate: fn(&PostGate) -> bool, body: Body) -> Step {
    Step::Phase(PostPhase { id, label: id.label(), gate, body, reads: TALES_READS, writes: TALES_OUTPUTS })
}

/// Tales stages are independent, so the driver runs them all and stops at Pack BA2 with every failure, not the first.
pub fn is_tales_stage(phase: &PostPhase) -> bool {
    phase.reads == TALES_READS && phase.writes == TALES_OUTPUTS
}

/// Runs after the AnimTextData generator, which deletes the tree it writes into.
fn pipboy2000(body: Body) -> Step {
    let id = StageId::GeneratePipBoy2000AnimText;
    let reads = &[StageId::GenerateAnimText];
    Step::Phase(PostPhase { id, label: id.label(), gate: fo76_ctx, body, reads, writes: &["Meshes/AnimTextData"] })
}

fn always(_: &PostGate) -> bool {
    true
}

/// These are listed for every pair, but their bodies no-op off fo76:fo4. A FO76 user mod is a few assets
/// over the converted base, never a second copy of its Tales UI and catalogs.
fn fo76_ctx(gate: &PostGate) -> bool {
    gate.has_ctx && gate.fo76_fo4 && !gate.user_mod
}

pub fn post_steps() -> Vec<Step> {
    use Body::{Driver, Run};
    use DriverStage::*;
    vec![
        phase(StageId::FinalizePluginRecords, always, Driver(FinalizePluginRecords)),
        phase(StageId::BuildPrecombines, |g| g.build_precombines, Driver(BuildPrecombines)),
        phase(StageId::GeneratePrevis, |g| g.generate_previs, Driver(GeneratePrevis)),
        Step::WriteEsm,
        // First after Write ESM: it adds records to the written plugin before any stage opens it.
        Step::Phase(PostPhase {
            id: StageId::ConvertLegacyPipBoy,
            label: StageId::ConvertLegacyPipBoy.label(),
            // The Pip-Boy model belongs to the base master (FNV.esm/FO3.esm); a user mod built from the same
            // source data would ship duplicate records, a rejected catalog and copies of the master's meshes.
            gate: |g| g.has_ctx && g.legacy_fo4 && !g.user_mod,
            body: Run(|e| legacy_pipboy::convert_legacy_pipboy(e).map(drop)),
            reads: &[StageId::WriteEsm],
            writes: &["Meshes/fnv/pipboy3000fo4", "Meshes/fo3/pipboy3000fo4", "Meshes/fnv/actors/character/_1stperson/animations/pipboy",
                "Meshes/fo3/actors/character/_1stperson/animations/pipboy", "Textures/fnv/pipboy3000", "Textures/fo3/pipboy3000"],
        }),
        // Also edits the written plugin, so after the Pip-Boy and before the stages that open it.
        Step::Phase(PostPhase {
            id: StageId::ConvertLegacyWeaponMods,
            label: StageId::ConvertLegacyWeaponMods.label(),
            gate: |g| g.has_ctx && g.legacy_fo4,
            body: Run(|e| legacy_weapon_mods::convert_legacy_weapon_mods(e).map(drop)),
            reads: &[StageId::ConvertLegacyPipBoy],
            writes: &[],
        }),
        // Also edits the written plugin; it reads the converted armor's meshes and materials, loose until the archives are packed.
        Step::Phase(PostPhase {
            id: StageId::NameLegacyAddonSkins,
            label: StageId::NameLegacyAddonSkins.label(),
            gate: |g| g.has_ctx && g.legacy_fo4 && g.build_esp,
            body: Run(legacy_addon_skins::name_legacy_addon_skins),
            reads: &[StageId::ConvertLegacyWeaponMods],
            writes: &[],
        }),
        // Also edits the written plugin (the converted races' skin add-ons), so before the stages that open it.
        Step::Phase(PostPhase {
            id: StageId::GenerateFirstPersonArms,
            label: StageId::GenerateFirstPersonArms.label(),
            gate: |g| fo76_ctx(g) && g.build_esp,
            body: Run(first_person_arms::generate_first_person_arms),
            reads: &[StageId::ConvertLegacyWeaponMods],
            writes: &["Meshes/FirstPersonArms"],
        }),
        tales(StageId::FinalizePipBoyMap, Run(|e| tales_ui::finalize_pipboy_map_phase(e).map(drop))),
        tales(StageId::RestoreMissingUiSources, Run(|e| catalogs::restore_ui_sources(e).map(drop))),
        tales(StageId::CopyVaultBoySwfs, Run(|e| catalogs::copy_vaultboy_swfs(e).map(drop))),
        tales(StageId::ConvertPerkVaultBoys, Run(|e| tales_ui::convert_perk_vaultboys(e).map(drop))),
        tales(StageId::ConvertLegendaryPerkUi, Run(|e| tales_ui::convert_legendary_perk_ui(e).map(drop))),
        tales(StageId::ConvertRegularPerkUi, Run(|e| tales_ui::convert_perk_card_ui(e).map(drop))),
        tales(StageId::ConvertDailyOpsUi, Run(|e| tales_ui::convert_daily_ops_ui(e).map(drop))),
        tales(StageId::ConvertMissionMapUi, Run(|e| tales_ui::convert_mission_map_ui(e).map(drop))),
        tales(StageId::ConvertCampBuildUi, Run(|e| tales_ui::convert_camp_build_ui(e).map(drop))),
        tales(StageId::PrepareCampWallpapers, Run(|e| catalogs::prepare_camp_wallpapers(e).map(drop))),
        tales(StageId::PrepareCampSnapping, Run(|e| catalogs::prepare_camp_snap(e).map(drop))),
        tales(StageId::PrepareCampScrapping, Run(|e| catalogs::prepare_camp_scrap(e).map(drop))),
        tales(StageId::ConvertPhotoModeUi, Run(|e| tales_ui::convert_photo_mode_ui(e).map(drop))),
        tales(StageId::ConvertMenuPresentation, Run(|e| tales_ui::convert_menu_presentation(e).map(drop))),
        phase(StageId::ConvertMenuMedia, |g| g.has_ctx, Run(|e| menu_media::convert_menu_media(e).map(drop))),
        tales(StageId::ConvertFishingUi, Run(|e| tales_ui::convert_fishing_ui(e).map(drop))),
        tales(StageId::ConvertBarterUi, Run(|e| tales_ui::convert_barter_ui(e).map(drop))),
        // Every pair into FO4; the body checks the games.
        tales_gated(StageId::GenerateItemIcons, |g| g.has_ctx && (g.build_esp || !g.user_mod), Run(|e| tales_ui::generate_item_icons(e).map(drop))),
        // Both rework the game's own files, which the base conversion already ships; a user mod would copy them all.
        phase(StageId::UpgradeFo4Materials, |g| g.has_ctx && g.upgrade_fo4_materials && !g.user_mod, Run(|e| materials::upgrade_fo4_materials(e).map(drop))),
        phase(StageId::RepairFaceHeads, |g| g.has_ctx && g.fo76_fo4 && !g.user_mod, Run(materials::repair_face_heads_for)),
        tales(StageId::ConvertChallenges, Run(|e| tales_ui::convert_challenges(e).map(drop))),
        tales(StageId::ConvertExpeditionResults, Run(|e| tales_ui::convert_expedition_results(e).map(drop))),
        tales(StageId::ConvertRaidRewards, Run(|e| tales_ui::convert_raid_rewards_ui(e).map(drop))),
        tales(StageId::ConvertReputationPresentation, Run(|e| tales_ui::convert_reputation_presentation(e).map(drop))),
        tales(StageId::BuildPetRuntimeCatalog, Run(|e| catalogs::convert_pets(e).map(drop))),
        tales(StageId::BuildPlayerGhoulRules, Run(|e| catalogs::convert_player_ghoul(e).map(drop))),
        tales(StageId::ConvertRespawnMap, Run(|e| tales_ui::convert_respawn_map(e).map(drop))),
        tales(StageId::ConvertInfestations, Run(|e| catalogs::convert_infestations(e).map(drop))),
        tales(StageId::BuildPipBoyQuestCategories, Run(|e| catalogs::convert_quest_tabs(e).map(drop))),
        tales(StageId::ConvertCasinoUi, Run(|e| tales_ui::convert_casino_ui(e).map(drop))),
        tales(StageId::CopyHolotapeGames, Run(|e| tales_ui::copy_holotape_programs(e).map(drop))),
        tales(StageId::ConvertCombatPerks, Run(|e| tales_ui::convert_combat_perks(e).map(drop))),
        tales(StageId::ConvertEmotes, Run(|e| tales_ui::convert_emotes(e).map(drop))),
        tales(StageId::EmitRealtimeVatsCatalog, Run(|e| catalogs::emit_realtime_vats_catalog(e).map(drop))),
        Step::RemoveLegacyTalesCatalogs,
        // Opens the written plugin, as LOD does: both wait for the Pip-Boy and weapon-mod records to be added to it.
        Step::Phase(PostPhase {
            id: StageId::GenerateAnimText,
            label: StageId::GenerateAnimText.label(),
            gate: |g| g.anim_text && (g.build_esp || !g.user_mod),
            body: Driver(AnimText),
            reads: &[StageId::ConvertLegacyWeaponMods],
            writes: &[],
        }),
        pipboy2000(Run(|e| tales_ui::convert_pipboy2000_anim_text(e).map(drop))),
        tales_gated(StageId::EmitAnimationBridgeCatalog, |g| g.has_ctx && g.build_esp, Run(|e| catalogs::emit_animation_bridge_catalog(e).map(drop))),
        // Opens the written plugin after the legacy Pip-Boy and weapon-mod records are in it; Skyrim's track audio goes to Music.
        Step::Phase(PostPhase {
            id: StageId::EmitBattleMusicCatalog,
            label: StageId::EmitBattleMusicCatalog.label(),
            gate: |g| g.has_ctx && g.build_esp,
            body: Run(|e| catalogs::emit_battle_music_catalog(e).map(drop)),
            reads: &[StageId::ConvertLegacyWeaponMods],
            writes: &["Music"],
        }),
        Step::Phase(PostPhase {
            id: StageId::EmitCloudsCatalog,
            label: StageId::EmitCloudsCatalog.label(),
            gate: |g| g.has_ctx && g.build_esp,
            body: Run(|e| catalogs::emit_clouds_catalog(e).map(drop)),
            reads: &[],
            writes: &[],
        }),
        Step::Phase(PostPhase {
            id: StageId::EmitPrecipitationMaterials,
            label: StageId::EmitPrecipitationMaterials.label(),
            gate: |g| g.has_ctx && g.build_esp,
            body: Run(catalogs::emit_precipitation_materials),
            reads: &[],
            writes: &["Materials/Precipitation"],
        }),
        // Reads the source and written plugins' WATRs; its loose `Plugins/` output is never packed.
        Step::Phase(PostPhase {
            id: StageId::EmitWaterRecx,
            label: StageId::EmitWaterRecx.label(),
            gate: |g| fo76_ctx(g) && g.build_esp,
            body: Run(water_recx::emit_water_recx),
            reads: &[StageId::WriteEsm],
            writes: &[],
        }),
        // LOD takes the records Write ESM kept and the written plugin's fingerprint.
        Step::Phase(PostPhase {
            id: StageId::GenerateLod,
            label: StageId::GenerateLod.label(),
            gate: |g| g.has_lod_hook,
            body: Driver(Lod),
            reads: &[StageId::WriteEsm, StageId::ConvertLegacyWeaponMods],
            writes: &[],
        }),
        Step::CollisionValidation,
        phase(StageId::PackBa2, |g| g.enable_ba2, Driver(PackBa2)),
        // Last: it reads the packed archives, and its loose `F4SE/` output is never packed.
        Step::Phase(PostPhase {
            id: StageId::BakeLighting,
            label: StageId::BakeLighting.label(),
            gate: |g| g.has_ctx && g.bake_lighting,
            body: Run(lighting::bake_lighting),
            reads: &[StageId::PackBa2],
            writes: &[],
        }),
        // Independent of Bake Lighting: each reads only the packed plugin and archives.
        Step::Phase(PostPhase {
            id: StageId::BakeWorld,
            label: StageId::BakeWorld.label(),
            gate: |g| g.has_ctx && g.bake_world,
            body: Run(world::bake_world),
            reads: &[StageId::PackBa2],
            writes: &[],
        }),
        // Reads the packed water meshes; its loose `FO4CSLOD/` output is never packed.
        Step::Phase(PostPhase {
            id: StageId::WriteLodl,
            label: StageId::WriteLodl.label(),
            gate: |g| g.has_ctx && g.write_lodl,
            body: Run(lodl::write_lodl),
            reads: &[StageId::PackBa2],
            writes: &[],
        }),
    ]
}

pub fn label_selected(options: &PluginPortOptions, label: &str) -> bool {
    if let Some(only) = &options.post_phases_only
        && !only.iter().any(|name| name == label)
    {
        return false;
    }
    !options.post_phases_skip.iter().any(|name| name == label)
}

pub fn planned_labels(steps: &[Step], gate: &PostGate, options: &PluginPortOptions) -> Vec<&'static str> {
    steps
        .iter()
        .filter_map(|step| match step {
            Step::Phase(phase) if (phase.gate)(gate) && label_selected(options, phase.label) => Some(phase.label),
            _ => None,
        })
        .collect()
}

/// `Body::Driver` phases are dispatched by the driver, never here.
pub fn run_body(phase: &PostPhase, env: &PostEnv) -> UnifiedResult<()> {
    match phase.body {
        Body::Run(body) if phase.writes.is_empty() => body(env),
        Body::Run(body) => declared(phase, env, body),
        Body::Driver(_) => Err(UnifiedError::Invalid(format!("{}: driver-owned post phase", phase.label))),
    }
}

/// The body's net change under its `writes` becomes the sink's: new files are adopted, rewritten
/// ones replace their spill entry, deleted ones leave the receipt store.
fn declared(phase: &PostPhase, env: &PostEnv, body: PostBody) -> UnifiedResult<()> {
    let mod_root = &env.ctx.mod_path;
    let data_root = mod_root.join("data");
    let before = TreeSnapshot::take(&data_root, phase.writes, &[]);
    body(env)?;
    let sink = env.inputs.sink(&data_root, env.archive.clone());
    let by = JobRef { kind: JobKind::Stage, key: JobKey::new(JobKind::Stage, phase.label.as_bytes(), &[]) };
    let invalid = |error: &dyn std::fmt::Display| UnifiedError::Invalid(format!("{}: {error}", phase.label));
    let declared = before.declare(sink, by).map_err(|error| invalid(&error))?;
    regen_core::sink::remove_stored_receipts(mod_root, &declared.removed)
        .and_then(|()| regen_core::sink::store_receipts(mod_root, &sink.receipts()))
        .map_err(|error| invalid(&error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fo76_user_mod_runs_no_tales_stage_and_reworks_no_game_files() {
        let steps = post_steps();
        let options = PluginPortOptions::default();
        let base = PostGate { has_ctx: true, fo76_fo4: true, upgrade_fo4_materials: true, ..PostGate::default() };
        let planned = planned_labels(&steps, &base, &options);
        assert!(planned.contains(&StageId::ConvertPhotoModeUi.label()) && planned.contains(&StageId::UpgradeFo4Materials.label()));
        let user_mod = planned_labels(&steps, &PostGate { user_mod: true, ..base }, &options);
        let tales: Vec<_> = steps.iter().filter_map(|step| match step {
            Step::Phase(phase) if is_tales_stage(phase) && phase.id != StageId::GenerateItemIcons => Some(phase.label),
            _ => None,
        }).filter(|label| user_mod.contains(label)).collect();
        assert!(tales.is_empty(), "{tales:?}");
        for id in [StageId::UpgradeFo4Materials, StageId::RepairFaceHeads, StageId::GeneratePipBoy2000AnimText] {
            assert!(!user_mod.contains(&id.label()), "{id:?}");
        }
        for id in [StageId::GenerateItemIcons, StageId::GenerateAnimText] {
            let planned = |build_esp| {
                planned_labels(&steps, &PostGate { has_ctx: true, user_mod: true, anim_text: true, build_esp, ..PostGate::default() }, &options)
                    .contains(&id.label())
            };
            assert!(planned(true) && !planned(false), "{id:?} opens the plugin, which an assets-only mod has none of");
        }
    }

    #[test]
    fn world_bake_is_its_own_last_step_for_fo4_targets_that_write_a_plugin() {
        let mut request = PluginPortRequest { target_game: Game::Fo4, ..PluginPortRequest::default() };
        let gate = |request: &PluginPortRequest| PostGate::for_request(request, true, false, true);
        assert!(!gate(&request).bake_world, "off by default");
        request.options.bake_world = true;
        assert!(gate(&request).bake_world);
        assert!(!gate(&request).bake_lighting, "the world bake does not turn the lighting bake on");
        request.options.build_esp = false;
        assert!(!gate(&request).bake_world);
        request.options.build_esp = true;
        request.target_game = Game::Starfield;
        assert!(!gate(&request).bake_world);
        let world = post_steps().into_iter().find(|s| s.id() == StageId::BakeWorld).unwrap();
        assert_eq!(world.reads(), &[StageId::PackBa2]);
    }
}
