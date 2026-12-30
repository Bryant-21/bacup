//! The record track, generic over [`RecordPhaseBodies`]: every call into the record runtime and every phase body goes
//! through that trait. [`NativeRecordBodies`] is the production implementation; the golden test fakes it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use conversion_native::run::OwnedRun;
use conversion_native::terrain_textures::manifest::TerrainTextureJob;
use serde_json::{Value, json};

use crate::api::LogLevel;
use crate::model::models::{AssetRef, ConversionContext, ConversionSummary, PluginPortRequest};
use crate::unified::context::UnifiedCtx;
use crate::regen::RegenResources;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;
use crate::unified::post::plugin_finalize::finalize_builds_object_lod_proxies;
use crate::unified::record::collect_assets::NativeAssets;
use crate::unified::record::fo4_starfield::{btd_params, fo4_starfield_object_lod, is_fo4_starfield, voice_params};
use crate::unified::record::legacy::LegacyWeaponAnimations;
use crate::unified::record::setup::{plugin_name, terrain_graft_source};
use crate::unified::signals::{AssetSeed, RecordAssetInputs, TerrainAssetInputs, TrackSignals};
use conversion_native::source_inventory::SourceAssetInventory;
use std::sync::Arc;
use crate::unified::sources::resolved_mod_root;
use crate::unified::timing::{memory_mark, record_timing};

#[derive(Clone, Debug, PartialEq)]
pub enum PhaseBody {
    TranslateRecords,
    ConvertTerrain,
    GraftTerrain { prior_plugin_path: PathBuf },
    EmitProjectedNavmeshes,
    ConvertInteriorCells { carry_previs: bool },
    RebuildProjectedNavi,
    CopyProjectedPlacedChildren,
    SynthesizeWorldspacePersistentCell,
    SyncProjectedCellLocations,
    SynthesizeEncounterZones,
    SynthesizeInteriorSkyRegions,
    RepairPlacedChildRefs,
    SynthesizeVendorDialogue,
    ConvertNpcFaces,
    /// `native_run`: the run exists and the ESP is built here (native phase); else the existing-output path.
    SynthesizeObjectLod { native_run: bool },
    ScaffoldMod { emit_authoring_yaml: bool },
    ConvertScripts,
    InventoryQuestRuntimeRoutes,
    SkyrimCreatureMagicRuntime,
    LegacyCreatureRuntime,
    EquipmentConditionCatalog,
    BuildEsp { emit_authoring_yaml: bool },
    CheckRuntimeHazards,
    ValidateOutput,
    Native { phase: PhaseId, source_extracted_dir: String, params: Value },
}

#[derive(Clone, Debug, PartialEq)]
pub struct PhaseSpec {
    pub phase_no: i32,
    pub label: &'static str,
    pub raise_on_error: bool,
    pub body: PhaseBody,
}

pub struct TrackState<'a> {
    pub ctx: &'a mut UnifiedCtx,
    /// `ctx.assets`: the live list (terrain appends grass).
    pub assets: &'a mut Vec<AssetRef>,
    pub source_plugin: &'a Path,
}

pub trait RecordPhaseBodies {
    fn topo_sort(&mut self, plugins: &[PathBuf], runner: &Runner) -> Vec<PathBuf>;
    fn build_context(
        &mut self,
        source_plugin: &Path,
        plugin_name: &str,
        mod_path: &Path,
        runner: &Runner,
    ) -> UnifiedResult<UnifiedCtx>;
    fn active_policies(&mut self, ctx: &mut UnifiedCtx);
    fn clean_stale_authoring_for_direct_esp(&mut self, mod_path: &Path) -> UnifiedResult<()>;
    fn collect_assets_native(
        &mut self,
        source_plugin: &Path,
        ctx: &mut UnifiedCtx,
        runner: &Runner,
    ) -> UnifiedResult<NativeAssets>;
    fn asset_seed(
        &mut self,
        ctx: &UnifiedCtx,
        assets: &[AssetRef],
        inventory: Option<Arc<SourceAssetInventory>>,
    ) -> UnifiedResult<AssetSeed>;

    fn has_rust_run(&self) -> bool;
    fn record_run(&self) -> Option<&OwnedRun>;
    /// `Err` only for a failure that aborts the run.
    fn phase(&mut self, state: &mut TrackState<'_>, spec: &PhaseSpec, runner: &Runner) -> UnifiedResult<()>;

    fn apply_registry_mappings(&mut self, ctx: &UnifiedCtx) -> UnifiedResult<()>;
    /// `Ok(true)` when the FNV legacy phase ran (phase numbers shift by one).
    fn run_optional_fnv_legacy_phase(
        &mut self,
        ctx: &UnifiedCtx,
        source_plugin: &Path,
        runner: &Runner,
    ) -> UnifiedResult<bool>;
    fn run_convert_creatures_phase(&mut self, ctx: &UnifiedCtx, runner: &Runner) -> UnifiedResult<()>;
    fn run_convert_equipment_phase(&mut self, ctx: &UnifiedCtx, runner: &Runner) -> UnifiedResult<()>;

    fn attach_sink(&mut self, sink_id: u64) -> UnifiedResult<()>;
    fn run_creature_corpus_execution(&mut self, ctx: &UnifiedCtx, runner: &Runner) -> UnifiedResult<()>;
    fn run_weapon_animation_phase(&mut self, kind: LegacyWeaponAnimations, ctx: &UnifiedCtx, runner: &Runner) -> UnifiedResult<()>;
    /// `conversion` is filled by the track.
    fn fixup_products(&mut self, ctx: &UnifiedCtx) -> RecordAssetInputs;

    fn harvest_terrain_products(&mut self, mod_path: &Path, runner: &Runner) -> UnifiedResult<Vec<TerrainTextureJob>>;

    fn close_source_handle(&mut self, ctx: &UnifiedCtx) -> UnifiedResult<()>;
    fn close_target_master_handles(&mut self, ctx: &UnifiedCtx) -> UnifiedResult<()>;
    fn release_remap_state(&mut self) -> UnifiedResult<()>;
    fn release_master_handles(&mut self) -> UnifiedResult<()>;
    fn release_source_handle(&mut self) -> UnifiedResult<bool>;
    fn trim_allocator(&mut self);
    fn emit_authoring_yaml_for_build(&mut self, ctx: &UnifiedCtx, runner: &Runner) -> bool;
    fn drain_and_drop_rust_run(&mut self, ctx: &mut UnifiedCtx);
    fn patch_projected_worldspace_subrecords(
        &mut self,
        ctx: &UnifiedCtx,
        runner: &Runner,
        source_plugin: &Path,
    ) -> UnifiedResult<()>;

    fn update_registry(&mut self, ctx: &UnifiedCtx);
    fn merge_summary(&mut self, ctx: &UnifiedCtx);
    fn merge_run_result(&mut self, ctx: &UnifiedCtx);
    fn aggregate_summary(&self) -> ConversionSummary;
}

/// The raise rule: a failed phase aborts the track only when `raise_on_error` is set and either it is
/// "Translate Records" (everything downstream needs its mapper state) or `continue_on_error` is off.
/// Cancellation and an asset-track failure always abort.
pub fn apply_raise_policy(request: &PluginPortRequest, spec: &PhaseSpec, result: UnifiedResult<()>) -> UnifiedResult<()> {
    match result {
        Err(UnifiedError::Phase { .. })
            if !(spec.raise_on_error && (spec.label == "Translate Records" || !request.options.continue_on_error)) =>
        {
            Ok(())
        }
        other => other,
    }
}

/// Stage tap around a record phase (off unless taps are on); skipped while the track has no native run.
fn tap_record_phase(bodies: &dyn RecordPhaseBodies, label: &str, when: regen_taps::When) {
    if regen_taps::active().is_none() {
        return;
    }
    if let Some(owned) = bodies.record_run() {
        let _ = owned.with(|run| {
            run.tap_record_stage(label, when);
            Ok::<_, conversion_native::run::RunError>(())
        });
    }
}

fn elapsed_text(started: Instant) -> String {
    format!("{:.3}s", started.elapsed().as_secs_f64())
}

fn secs(started: Instant) -> f64 {
    started.elapsed().as_secs_f64()
}

fn detail(parent: &'static str, extra: &[(&'static str, Value)]) -> Vec<(&'static str, Value)> {
    let mut fields = vec![("scope", json!("detail")), ("parent", json!(parent))];
    fields.extend(extra.iter().cloned());
    fields
}

pub struct UnifiedDriver<'a> {
    pub request: &'a PluginPortRequest,
    pub signals: &'a TrackSignals,
    pub sink_id: Option<u64>,
    pub defer_asset_a2_until_record_done: bool,
    pub on_terrain_done: Option<Box<dyn Fn() + Send + Sync>>,
    pub on_land_cache_ready: Option<crate::unified::driver::LandCacheHook<'a>>,
    /// The record track's context, kept after the track so later phases can read it.
    pub ctx: Option<UnifiedCtx>,
    pub summary: Option<ConversionSummary>,
    terrain_done_notified: AtomicBool,
}

impl<'a> UnifiedDriver<'a> {
    pub fn new(request: &'a PluginPortRequest, signals: &'a TrackSignals) -> Self {
        Self {
            request,
            signals,
            sink_id: None,
            defer_asset_a2_until_record_done: false,
            on_terrain_done: None,
            on_land_cache_ready: None,
            ctx: None,
            summary: None,
            terrain_done_notified: AtomicBool::new(false),
        }
    }

    pub fn run_record_track(
        &mut self,
        bodies: &mut dyn RecordPhaseBodies,
        runner: &Runner,
    ) -> UnifiedResult<ConversionSummary> {
        let mut ctx_slot = None;
        let result = self.run_record_track_inner(bodies, runner, &mut ctx_slot);
        self.ctx = ctx_slot;
        match result {
            Ok(summary) => {
                self.summary = Some(summary.clone());
                Ok(summary)
            }
            Err(err) => {
                self.signals.release_record_failed();
                Err(err)
            }
        }
    }

    fn run_record_track_inner(
        &mut self,
        bodies: &mut dyn RecordPhaseBodies,
        runner: &Runner,
        ctx_slot: &mut Option<UnifiedCtx>,
    ) -> UnifiedResult<ConversionSummary> {
        let batch_started = Instant::now();
        let mut started_plugins = 0usize;
        let mut cancelled = false;
        let result = self.convert_single_plugin(bodies, runner, ctx_slot, &mut started_plugins, &mut cancelled);
        let elapsed = elapsed_text(batch_started);
        let plugin_count = self.request.source_plugins.len();
        match (&result, cancelled) {
            (Err(_), _) => runner.emit_log(
                LogLevel::Error,
                &format!("Whole-plugin batch failed after {elapsed} ({started_plugins}/{plugin_count} plugin(s) started)"),
            ),
            (Ok(()), true) => runner.emit_log(
                LogLevel::Warn,
                &format!(
                    "Whole-plugin batch cancelled after {elapsed} ({started_plugins}/{plugin_count} plugin(s) started)"
                ),
            ),
            (Ok(()), false) => runner.emit_log(
                LogLevel::Info,
                &format!(
                    "Whole-plugin batch completed in {elapsed} ({started_plugins}/{plugin_count} plugin(s) started)"
                ),
            ),
        }
        result.map(|()| bodies.aggregate_summary())
    }

    fn convert_single_plugin(
        &self,
        bodies: &mut dyn RecordPhaseBodies,
        runner: &Runner,
        ctx_slot: &mut Option<UnifiedCtx>,
        started_plugins: &mut usize,
        cancelled: &mut bool,
    ) -> UnifiedResult<()> {
        let order_started = Instant::now();
        let ordered = bodies.topo_sort(&self.request.source_plugins, runner);
        runner.emit_log(
            LogLevel::Info,
            &format!("Resolved plugin order for {} plugin(s) in {}", ordered.len(), elapsed_text(order_started)),
        );
        if ordered.len() != 1 {
            return Err(UnifiedError::Invalid(format!(
                "unified driver expects exactly one source plugin, got {}",
                ordered.len()
            )));
        }
        let source_plugin = &ordered[0];
        if runner.is_cancelled() {
            runner.emit_log(
                LogLevel::Warn,
                &format!("Cancelled before converting {}", plugin_name(source_plugin)),
            );
            *cancelled = true;
            return Ok(());
        }
        *started_plugins = 1;
        self.convert_record_track(bodies, source_plugin, runner, ctx_slot)
    }

    fn record_phase(
        &self,
        bodies: &mut dyn RecordPhaseBodies,
        state: &mut TrackState<'_>,
        runner: &Runner,
        phase_no: i32,
        label: &'static str,
        raise_on_error: bool,
        body: PhaseBody,
    ) -> UnifiedResult<()> {
        if self.signals.asset_track_failed.load(Ordering::SeqCst) {
            return Err(UnifiedError::AssetTrack(format!(
                "asset track failed — aborting record track before {label}"
            )));
        }
        *self.signals.record_label.lock().unwrap_or_else(|e| e.into_inner()) = Some(label.to_string());
        let spec = PhaseSpec { phase_no, label, raise_on_error, body };
        tap_record_phase(&*bodies, label, regen_taps::When::Before);
        // Labels the RSS sampler's samples only; record files are not asset receipts.
        let _rss_label = regen_taps::assets::stage("record", label, Path::new(""), || Value::Null);
        let result = bodies.phase(state, &spec, runner);
        if result.is_ok() {
            tap_record_phase(&*bodies, label, regen_taps::When::After);
        }
        *self.signals.record_label.lock().unwrap_or_else(|e| e.into_inner()) = None;
        result
    }

    /// Publishes the A3 hand-off (first call wins) and runs the one-shot callback.
    fn mark_terrain_done(&self, products: TerrainAssetInputs) {
        self.signals.terrain_done.publish(products);
        if self.terrain_done_notified.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(callback) = &self.on_terrain_done {
            callback();
        }
    }

    fn mark_land_cache_ready(&self, ctx: &UnifiedCtx) {
        if let Some(callback) = &self.on_land_cache_ready {
            // Without a live run the hook's `save_target` fails and it reports no snapshot.
            callback(&ctx.conversion, self.signals.record_run().as_deref());
        }
    }

    fn convert_record_track(
        &self,
        bodies: &mut dyn RecordPhaseBodies,
        source_plugin: &Path,
        runner: &Runner,
        ctx_slot: &mut Option<UnifiedCtx>,
    ) -> UnifiedResult<()> {
        let name = plugin_name(source_plugin);
        runner.plan_phases("record", planned_record_phases(self.request));
        runner.emit_log(LogLevel::Info, &format!("Converting {name}"));
        let plugin_started = Instant::now();
        let mut assets: Vec<AssetRef> = Vec::new();

        let body_result = self.convert_body(bodies, source_plugin, &name, runner, ctx_slot, &mut assets);
        let plugin_ok = body_result.is_ok();

        let mut finally_error: Option<UnifiedError> = None;
        let mut keep = |result: UnifiedResult<()>| {
            if let Err(err) = result {
                finally_error.get_or_insert(err);
            }
        };
        if let Some(ctx) = ctx_slot.as_mut() {
            let started = Instant::now();
            bodies.drain_and_drop_rust_run(ctx);
            record_timing(ctx, "unified_final_drain_drop", secs(started), &detail("record_track_finally", &[]));
            if plugin_ok && !ctx.record_flags.worldspace_patched.load(Ordering::SeqCst) {
                let started = Instant::now();
                keep(bodies.patch_projected_worldspace_subrecords(ctx, runner, source_plugin));
                record_timing(ctx, "unified_final_worldspace_patch", secs(started), &detail("record_track_finally", &[]));
            }
            if !ctx.record_flags.source_closed.load(Ordering::SeqCst) {
                let started = Instant::now();
                keep(bodies.close_source_handle(ctx));
                memory_mark(ctx, "after:source_close");
                record_timing(ctx, "unified_final_source_close", secs(started), &detail("record_track_finally", &[]));
            }
            let started = Instant::now();
            keep(bodies.close_target_master_handles(ctx));
            memory_mark(ctx, "after:masters_close");
            record_timing(ctx, "unified_final_master_handles_close", secs(started), &detail("record_track_finally", &[]));
        }

        let elapsed = elapsed_text(plugin_started);
        if plugin_ok {
            runner.emit_log(LogLevel::Info, &format!("Completed {name} in {elapsed}"));
        } else {
            runner.emit_log(LogLevel::Error, &format!("{name} failed after {elapsed}"));
        }
        body_result?;
        match finally_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn convert_body(
        &self,
        bodies: &mut dyn RecordPhaseBodies,
        source_plugin: &Path,
        name: &str,
        runner: &Runner,
        ctx_slot: &mut Option<UnifiedCtx>,
        assets: &mut Vec<AssetRef>,
    ) -> UnifiedResult<()> {
        let req = self.request;
        let opts = &req.options;
        let mod_path = resolved_mod_root(req)?;

        let setup_started = Instant::now();
        crate::util::named_fs::create_dir_all(&mod_path)?;
        crate::util::named_fs::write(mod_path.join(".game"), req.target_game.as_str())?;
        crate::util::named_fs::write(mod_path.join(".source_game"), req.source_game.as_str())?;
        crate::util::named_fs::write(mod_path.join(".source_plugin"), name)?;
        crate::util::named_fs::create_dir_all(mod_path.join("yaml"))?;

        let built = bodies.build_context(source_plugin, name, &mod_path, runner)?;
        let ctx: &mut UnifiedCtx = ctx_slot.insert(built);
        let saved_nif_inputs = req.nif_record_inputs.as_deref().map(|path| {
            crate::unified::nif_record_inputs::NifRecordInputs::load(path, source_plugin)
        }).transpose()?;
        if let Some(inputs) = &saved_nif_inputs {
            ctx.conversion.addon_index_map.clone_from(&inputs.addon_index_map);
            runner.emit_log(LogLevel::Info, &format!("Loaded {} ADDN index remaps from the verified mesh record inputs", inputs.addon_index_map.len()));
        }
        bodies.active_policies(ctx);
        memory_mark(ctx, "after:masters_open");
        for missing in &ctx.target_preflight.missing_masters {
            runner.emit_log(LogLevel::Warn, &format!("target record preflight: missing {missing}"));
        }
        for warning in &ctx.target_preflight.warnings {
            runner.emit_log(LogLevel::Warn, &format!("target record preflight: {warning}"));
        }
        if let Some(index) = &ctx.target_asset_index {
            for warning in &index.warnings {
                runner.emit_log(LogLevel::Warn, warning);
            }
        }
        if ctx.conversion.is_whole_plugin && req.nif_record_inputs.is_none() {
            bodies.clean_stale_authoring_for_direct_esp(&mod_path)?;
        }
        runner.emit_log(
            LogLevel::Info,
            &format!("Prepared output and context for {name} in {}", elapsed_text(setup_started)),
        );
        record_timing(
            ctx,
            "setup",
            secs(setup_started),
            &[("plugin", json!(name)), ("mod_path", json!(mod_path.to_string_lossy()))],
        );
        let mut phase_offset = 0;

        runner.emit_log(LogLevel::Info, &format!("Collecting asset references natively for {name}"));
        let assets_started = Instant::now();
        let collected = bodies.collect_assets_native(source_plugin, ctx, runner)?;
        runner.emit_log(
            LogLevel::Info,
            &format!("Gathered {} asset references for {name} in {}", collected.assets.len(), elapsed_text(assets_started)),
        );
        record_timing(
            ctx,
            "collect_assets",
            secs(assets_started),
            &[("source_plugin", json!(source_plugin.to_string_lossy())), ("count", json!(collected.assets.len()))],
        );
        memory_mark(ctx, "after:collect_assets");
        let handoff_started = Instant::now();
        let shared_asset_conversion = opts.convert_nifs || opts.convert_textures || opts.convert_materials;
        ctx.record_flags.shared_asset_conversion_enabled.store(shared_asset_conversion, Ordering::SeqCst);
        *assets = collected.assets;
        let published_assets = assets.len();
        let seed = bodies.asset_seed(ctx, assets, collected.inventory)?;
        self.signals.assets_ready.publish(seed);
        record_timing(
            ctx,
            "unified_asset_handoff",
            secs(handoff_started),
            &detail("record_track", &[("assets", json!(published_assets))]),
        );

        let mut state = TrackState { ctx, assets, source_plugin };
        let graft_source =
            (opts.convert_terrain && opts.reuse_terrain_navmesh).then(|| terrain_graft_source(opts, &mod_path));

        if opts.translate_records {
            self.record_phase(bodies, &mut state, runner, 2, "Translate Records", true, PhaseBody::TranslateRecords)?;
            memory_mark(state.ctx, "after:translate");
            let started = Instant::now();
            bodies.apply_registry_mappings(state.ctx)?;
            record_timing(state.ctx, "unified_registry_mappings_apply", secs(started), &detail("record_track", &[]));
            if bodies.run_optional_fnv_legacy_phase(state.ctx, source_plugin, runner)? {
                phase_offset = 1;
            }
            bodies.run_convert_creatures_phase(state.ctx, runner)?;
            bodies.run_convert_equipment_phase(state.ctx, runner)?;
        }

        if bodies.has_rust_run() {
            if let Some(sink_id) = self.sink_id {
                bodies.attach_sink(sink_id)?;
            }
            bodies.run_creature_corpus_execution(state.ctx, runner)?;
            for kind in [LegacyWeaponAnimations::Fnv, LegacyWeaponAnimations::Skyrim, LegacyWeaponAnimations::Oblivion, LegacyWeaponAnimations::Starfield] {
                bodies.run_weapon_animation_phase(kind, state.ctx, runner)?;
            }
        }

        let mut products = bodies.fixup_products(state.ctx);
        if let Some(inputs) = saved_nif_inputs {
            inputs.append_variants(&mut products.decisions);
        }
        products.conversion = Some(state.ctx.conversion.clone());
        self.signals.fixups_done.publish(products);

        let mut post_terrain_phase_offset = 0;
        let mut condition_inputs_retained = false;
        let mut placed_window = None;
        let fo76_fo4 = (req.source_game, req.target_game) == (Game::Fo76, Game::Fo4);
        if is_fo4_starfield(req.source_game, req.target_game) {
            post_terrain_phase_offset =
                self.fo4_starfield_record_tail(bodies, &mut state, runner, phase_offset, published_assets)?;
        } else if opts.convert_terrain {
            if opts.reuse_terrain_navmesh {
                let prior_plugin_path = graft_source.clone().unwrap_or_default();
                self.record_phase(
                    bodies,
                    &mut state,
                    runner,
                    3 + phase_offset,
                    "Graft Terrain + Navmesh (reuse)",
                    false,
                    PhaseBody::GraftTerrain { prior_plugin_path },
                )?;
            } else {
                self.record_phase(
                    bodies,
                    &mut state,
                    runner,
                    3 + phase_offset,
                    "Convert Terrain",
                    true,
                    PhaseBody::ConvertTerrain,
                )?;
            }
            let texture_jobs = bodies.harvest_terrain_products(&mod_path, runner)?;
            let grass_nifs = state.assets[published_assets.min(state.assets.len())..].to_vec();
            self.mark_terrain_done(TerrainAssetInputs { texture_jobs, grass_nifs });

            if opts.translate_records && fo76_fo4 {
                (post_terrain_phase_offset, placed_window) = self.fo76_world_phases(
                    bodies,
                    &mut state,
                    runner,
                    phase_offset,
                    &mut condition_inputs_retained,
                )?;
            }
        } else {
            self.mark_terrain_done(TerrainAssetInputs::default());
        }

        let mut next_phase_no = 4 + phase_offset + post_terrain_phase_offset;

        if opts.convert_npc_faces {
            self.record_phase(bodies, &mut state, runner, next_phase_no, "Convert NPC Faces", false, PhaseBody::ConvertNpcFaces)?;
            next_phase_no += 1;
        }

        if opts.synthesize_object_lod {
            let native_run = bodies.has_rust_run() && opts.build_esp;
            self.record_phase(
                bodies,
                &mut state,
                runner,
                next_phase_no,
                "Synthesize Object LOD",
                false,
                PhaseBody::SynthesizeObjectLod { native_run },
            )?;
            next_phase_no += 1;
        }

        if opts.build_esp {
            next_phase_no = self.build_esp_phases(bodies, &mut state, runner, next_phase_no, condition_inputs_retained, source_plugin, placed_window.take())?;
        }
        drop(placed_window);

        if opts.validate_output {
            if opts.build_esp {
                self.record_phase(bodies, &mut state, runner, next_phase_no, "Validate Output", true, PhaseBody::ValidateOutput)?;
            } else {
                runner.emit_log(
                    LogLevel::Warn,
                    "validate_output requested but build_esp is disabled; skipping validation",
                );
            }
        }

        let ctx: &UnifiedCtx = state.ctx;
        let started = Instant::now();
        bodies.update_registry(ctx);
        record_timing(ctx, "unified_registry_update", secs(started), &detail("record_track_finalize", &[]));
        let started = Instant::now();
        bodies.merge_summary(ctx);
        record_timing(ctx, "unified_summary_merge", secs(started), &detail("record_track_finalize", &[]));
        let started = Instant::now();
        bodies.merge_run_result(ctx);
        record_timing(ctx, "unified_result_merge", secs(started), &detail("record_track_finalize", &[]));
        Ok(())
    }

    /// The fo76:fo4 projected-world phases between Convert Terrain and the scaffold; always 6 post-terrain phase slots.
    fn fo76_world_phases(
        &self,
        bodies: &mut dyn RecordPhaseBodies,
        state: &mut TrackState<'_>,
        runner: &Runner,
        phase_offset: i32,
        condition_inputs_retained: &mut bool,
    ) -> UnifiedResult<(i32, Option<esp_authoring_core::plugin_runtime::PackedPlacedWindow>)> {
        let opts = &self.request.options;
        let phase = |bodies: &mut dyn RecordPhaseBodies, state: &mut TrackState<'_>, no: i32, label, body| {
            self.record_phase(bodies, state, runner, no + phase_offset, label, false, body)
        };
        let indexes = bodies.record_run().map(|owned| {
            owned.with(|run| Ok::<_, conversion_native::run::RunError>(run.share_world_plugin_indexes()))
        }).transpose().map_err(native_err)?;
        if !opts.reuse_terrain_navmesh {
            phase(bodies, state, 4, "Emit Projected NavMeshes", PhaseBody::EmitProjectedNavmeshes)?;
            self.mark_land_cache_ready(state.ctx);
        }
        if let Some(run) = bodies.record_run() {
            // Face conversion can still use the full source locator.
            native_run::finish_world_translation(run, !opts.convert_npc_faces).map_err(native_err)?;
            memory_mark(state.ctx, "after:world_translation_input_release");
        }
        let carry_previs = opts.carry_interior_previs;
        let placed_window = bodies.record_run().map(|owned| {
            owned.with(|run| Ok::<_, conversion_native::run::RunError>(
                esp_authoring_core::plugin_runtime::PackedPlacedWindow::open(run.target_handle_id)))
        }).transpose().map_err(|e| UnifiedError::Native(e.to_string()))?.flatten();
        phase(bodies, state, 5, "Convert Interior Cells", PhaseBody::ConvertInteriorCells { carry_previs })?;
        phase(bodies, state, 6, "Rebuild Projected NAVI", PhaseBody::RebuildProjectedNavi)?;
        phase(bodies, state, 7, "Copy Projected Placed Children", PhaseBody::CopyProjectedPlacedChildren)?;
        phase(bodies, state, 8, "Synthesize Worldspace Persistent Cell", PhaseBody::SynthesizeWorldspacePersistentCell)?;
        // The cell-location sync writes each interior cell's XLCN, which the ECZN interior pull-model links through.
        phase(bodies, state, 9, "Sync Projected Cell Locations", PhaseBody::SyncProjectedCellLocations)?;
        phase(bodies, state, 10, "Synthesize Encounter Zones", PhaseBody::SynthesizeEncounterZones)?;
        // Reads the dropped XISR weather from the source cell, so it precedes the early source close.
        phase(bodies, state, 11, "Synthesize Interior Sky Regions", PhaseBody::SynthesizeInteriorSkyRegions)?;
        drop(indexes);
        phase(bodies, state, 12, "Repair Placed-Child Refs", PhaseBody::RepairPlacedChildRefs)?;
        memory_mark(state.ctx, "after:repair");
        if !state.ctx.record_flags.source_closed.load(Ordering::SeqCst) {
            bodies.close_source_handle(state.ctx)?;
            state.ctx.record_flags.source_closed.store(true, Ordering::SeqCst);
            memory_mark(state.ctx, "after:early_source_close");
        }
        // Needs FACT.VENC finalized by the repair above, and the mapper remap state still alive.
        phase(bodies, state, 13, "Synthesize Vendor Dialogue", PhaseBody::SynthesizeVendorDialogue)?;
        memory_mark(state.ctx, "after:vendor_dialogue");
        bodies.close_target_master_handles(state.ctx)?;
        memory_mark(state.ctx, "after:masters_early_close");
        if bodies.has_rust_run() {
            *condition_inputs_retained = self.request.options.build_esp
                && self.request.source_game == Game::Fo76
                && self.request.target_game == Game::Fo4;
            if !*condition_inputs_retained {
                bodies.release_remap_state()?;
                bodies.release_master_handles()?;
            }
        }
        Ok((6, placed_window))
    }

    fn fo4_starfield_record_tail(
        &self,
        bodies: &mut dyn RecordPhaseBodies,
        state: &mut TrackState<'_>,
        runner: &Runner,
        phase_offset: i32,
        published_assets: usize,
    ) -> UnifiedResult<i32> {
        let req = self.request;
        let opts = &req.options;
        if !bodies.has_rust_run() {
            runner.emit_log(LogLevel::Warn, "fo4:starfield record tail: no rust run; skipping");
            self.mark_terrain_done(TerrainAssetInputs::default());
            return Ok(0);
        }
        let source_extracted = state
            .ctx
            .conversion
            .source_data_dir
            .as_ref()
            .or(req.source_data_dir.as_ref())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut used = 0;

        if opts.convert_terrain {
            let params = btd_params(&opts.terrain.worldspace_editor_id);
            let body = PhaseBody::Native { phase: PhaseId::TerrainBtdWrite, source_extracted_dir: String::new(), params };
            self.record_phase(bodies, state, runner, 3 + phase_offset + used, "Write Starfield BTD Terrain", false, body)?;
            used += 1;
        }
        let grass_nifs = state.assets[published_assets.min(state.assets.len())..].to_vec();
        self.mark_terrain_done(TerrainAssetInputs { texture_jobs: Vec::new(), grass_nifs });

        let body = PhaseBody::Native { phase: PhaseId::StarfieldCells, source_extracted_dir: String::new(), params: json!({}) };
        self.record_phase(bodies, state, runner, 3 + phase_offset + used, "Emit Starfield Cells + Placed Refs", false, body)?;
        used += 1;
        let body = PhaseBody::Native { phase: PhaseId::StarfieldNavmesh, source_extracted_dir: String::new(), params: json!({}) };
        self.record_phase(bodies, state, runner, 3 + phase_offset + used, "Convert Navmeshes", false, body)?;
        used += 1;

        if fo4_starfield_object_lod(opts) {
            let body = PhaseBody::Native { phase: PhaseId::StarfieldObjectLod, source_extracted_dir: String::new(), params: json!({}) };
            self.record_phase(bodies, state, runner, 3 + phase_offset + used, "Starfield Object LOD", false, body)?;
            used += 1;
        }

        let body = PhaseBody::Native {
            phase: PhaseId::WwiseAudio,
            source_extracted_dir: source_extracted.clone(),
            params: json!({}),
        };
        self.record_phase(bodies, state, runner, 3 + phase_offset + used, "Wwise Audio (bank build)", false, body)?;
        used += 1;

        let body = PhaseBody::Native { phase: PhaseId::AudioRewire, source_extracted_dir: String::new(), params: json!({}) };
        self.record_phase(bodies, state, runner, 3 + phase_offset + used, "Audio Rewire", false, body)?;
        used += 1;

        let params = voice_params(state.ctx.conversion.target_data_dir.as_deref().or(req.target_data_dir.as_deref()));
        let body = PhaseBody::Native { phase: PhaseId::Fo4StarfieldVoice, source_extracted_dir: source_extracted, params };
        self.record_phase(bodies, state, runner, 3 + phase_offset + used, "Convert Voices", false, body)?;
        used += 1;
        Ok(used)
    }

    fn build_esp_phases(
        &self,
        bodies: &mut dyn RecordPhaseBodies,
        state: &mut TrackState<'_>,
        runner: &Runner,
        mut next_phase_no: i32,
        condition_inputs_retained: bool,
        source_plugin: &Path,
        placed_window: Option<esp_authoring_core::plugin_runtime::PackedPlacedWindow>,
    ) -> UnifiedResult<i32> {
        let req = self.request;
        let opts = &req.options;
        let fo76_fo4 = (req.source_game, req.target_game) == (Game::Fo76, Game::Fo4);
        let rust_run = bodies.has_rust_run();
        let emit_authoring_yaml = bodies.emit_authoring_yaml_for_build(state.ctx, runner);

        macro_rules! phase {
            ($label:expr, $raise:expr, $body:expr) => {{
                self.record_phase(bodies, state, runner, next_phase_no, $label, $raise, $body)?;
                next_phase_no += 1;
            }};
        }

        phase!("Scaffold Mod", false, PhaseBody::ScaffoldMod { emit_authoring_yaml });
        if opts.convert_scripts && converts_scripts(req.source_game, req.target_game) {
            phase!("Convert Scripts", false, PhaseBody::ConvertScripts);
            memory_mark(state.ctx, "after:convert_scripts");
        }
        if fo76_fo4 {
            phase!("Inventory Quest Runtime Routes", false, PhaseBody::InventoryQuestRuntimeRoutes);
        }

        if rust_run {
            if let Some(source) = req.unreal_source.as_ref().filter(|_| opts.translate_records) {
                let params = json!({ "source": source });
                phase!("Convert Unreal Navmeshes", false,
                    PhaseBody::Native { phase: PhaseId::ConvertUnrealNavmesh, source_extracted_dir: String::new(), params });
            }
            if (req.source_game, req.target_game) == (Game::SkyrimSe, Game::Fo4) {
                phase!("Skyrim Creature Magic Runtime", true, PhaseBody::SkyrimCreatureMagicRuntime);
            }
            if matches!(req.source_game, Game::Fnv | Game::Fo3) && req.target_game == Game::Fo4 {
                phase!("Legacy Creature Runtime", true, PhaseBody::LegacyCreatureRuntime);
            }
            if fo76_fo4 {
                phase!("Equipment Condition Catalog", true, PhaseBody::EquipmentConditionCatalog);
            }
            if condition_inputs_retained {
                bodies.release_remap_state()?;
                bodies.release_master_handles()?;
            }
            memory_mark(state.ctx, "before:native_source_release");
            let started = Instant::now();
            let released = bodies.release_source_handle()?;
            if released {
                bodies.trim_allocator();
            }
            memory_mark(state.ctx, "after:native_source_release");
            record_timing(
                state.ctx,
                "unified_source_handle_release",
                secs(started),
                &detail("record_track_cleanup", &[("released", json!(released))]),
            );
        }

        if let Some(window) = placed_window {
            let started = Instant::now();
            drop(window);
            record_timing(state.ctx, "restore_placed_subrecords", secs(started), &[]);
            memory_mark(state.ctx, "after:restore_placed_subrecords");
        }
        phase!("Build ESP", true, PhaseBody::BuildEsp { emit_authoring_yaml });
        memory_mark(state.ctx, "after:build_esp");
        let started = Instant::now();
        bodies.drain_and_drop_rust_run(state.ctx);
        record_timing(state.ctx, "unified_record_run_drain_drop", secs(started), &detail("record_track_cleanup", &[]));

        let started = Instant::now();
        bodies.patch_projected_worldspace_subrecords(state.ctx, runner, source_plugin)?;
        state.ctx.record_flags.worldspace_patched.store(true, Ordering::SeqCst);
        record_timing(state.ctx, "unified_worldspace_final_patch", secs(started), &detail("record_track_cleanup", &[]));

        if !state.ctx.record_flags.source_closed.load(Ordering::SeqCst) {
            let started = Instant::now();
            bodies.close_source_handle(state.ctx)?;
            state.ctx.record_flags.source_closed.store(true, Ordering::SeqCst);
            memory_mark(state.ctx, "after:early_source_close");
            record_timing(state.ctx, "unified_source_handle_close", secs(started), &detail("record_track_cleanup", &[]));
        }

        if req.target_game == Game::Fo4 {
            phase!("Check Runtime Hazards", true, PhaseBody::CheckRuntimeHazards);
        }
        Ok(next_phase_no)
    }
}

use std::sync::RwLock;
use std::collections::HashMap;

use conversion_native::api::run::{self as native_run, CreateRunParams, RunTarget, SaveTargetParams};
use conversion_native::api::sinks::{attach_sink_to_run, sink_spills};
use conversion_native::fnv_legacy_scripting::FnvLegacyScriptingResult;
use conversion_native::phase::{DispatchParams, PhaseId, PhaseReport};
use conversion_native::game::Game;

use crate::api::{PhaseProgress, PhaseStatus};
use crate::model::models::{
    ConversionDecision, ConversionDecisionKind, ConvertedPluginRegistry, RunResult,
};
use crate::system::target_assets::TargetAssetStore;
use crate::unified::events::{PhaseFailures, RecordPhase};
use crate::unified::pair_policy::{PairPolicyDriver, PolicyPhaseInputs};
use crate::unified::record::collect_assets::collect_assets_native;
use crate::unified::record::legacy::{
    FaceResourceDirs, fnv_legacy_phase_applies, fnv_legacy_raises_on_error, run_convert_creatures_phase,
    run_convert_equipment_phase, run_convert_face_phase, run_fnv_legacy_phase_from_run, run_weapon_animation_phase,
    weapon_animation_gate,
};
use crate::unified::record::setup::{
    build_context_for, clean_stale_authoring_for_direct_esp, emit_authoring_yaml_for_build, merge_addon_index_map,
    native_run_config, resolve_source_strings_dir, topo_sort,
};
use conversion_native::script_conversion::converts_scripts;
use crate::unified::record::scripts::{resources_root, run_convert_scripts_phase, run_convert_scripts_phase_on};
use crate::unified::record::summary::{RunResultInputs, merge_run_result, merge_summary};
use crate::unified::record::world::{self, ExistingOutputInputs, WorldBuildOptions, WorldEnv};
use crate::unified::record::terrain::{PhaseEnv, dispatch_params, harvest_terrain_products};
use crate::unified::record::translate::{
    NativeRun, TranslateHooks, TranslateInput, TranslateRun, apply_registry_mappings, emit_equipment_condition_catalog,
    translate_records, update_registry,
};
use crate::unified::record::validate::{
    ValidationTarget, check_held_runtime_hazards, check_output_runtime_hazards, validate_output_plugin,
};
use crate::unified::post::plugin_finalize::{held_final_plugin, holds_final_plugin};
use conversion_native::phase::final_plugin::FinalPlugin;

use crate::unified::record::quest_runtime::{compile_fnv_generated_psc_manifest, run_quest_runtime_inventory_phase};
use crate::unified::record::script_compile::{ScriptCompileEnv, ScriptCompiler};
use crate::unified::record::skyrim_quests::{
    QuestCompileOptions, compile_and_attach_skyrim_minimal_quests, copy_skyrim_quest_runtime_assets,
    port_skyrim_scripts, port_skyrim_voices, prepare_skyrim_minimal_quest_actions,
};
use crate::asset_phases::nif_options::NifSkinInputs;
use crate::asset_phases::target_dedupe::{ConvertedBase, TargetDedupe, TargetIndexLookup};
use crate::unified::driver::RecordTrackArgs;
use crate::unified::signals::SharedRows;
use crate::asset_plan::planner::AssetPolicy;
use std::collections::BTreeMap;
use crate::unified::run_handle::RecordRun;

pub struct SeamEnv<'a> {
    pub request: &'a PluginPortRequest,
    pub ctx: &'a UnifiedCtx,
    pub runner: &'a Runner<'a>,
    pub run: Option<&'a RecordRun>,
    pub source_plugin: &'a Path,
    pub assets: &'a [AssetRef],
}

/// The world and script phase bodies plus the resource-directory lookups, behind a trait so tests can observe them.
pub trait RecordSeams: Sync {
    /// The seven projected-world phase bodies (`PhaseBody::CopyProjectedPlacedChildren` ... `SynthesizeVendorDialogue`).
    fn world_phase(&self, env: &SeamEnv<'_>, body: &PhaseBody, progress: &mut PhaseProgress) -> UnifiedResult<()>;
    fn synthesize_object_lod_existing_output(&self, env: &SeamEnv<'_>) -> UnifiedResult<()>;
    fn apply_placed_record_position_offset(&self, env: &SeamEnv<'_>) -> UnifiedResult<()>;
    fn patch_projected_worldspace_subrecords(&self, env: &SeamEnv<'_>) -> UnifiedResult<()>;
    fn convert_scripts(&self, env: &SeamEnv<'_>) -> UnifiedResult<()>;
    fn companion_search_start(&self) -> &Path;
    /// The driver `resources` directory (script patches/additions, support manifest) the quest runtime inventory reads.
    fn resources_root(&self) -> PathBuf;
    /// `native_translation_maps_dir()` for the NIF skin inputs of the asset seed.
    fn translation_maps_dir(&self) -> UnifiedResult<PathBuf>;
    fn face_resource_dirs(&self) -> UnifiedResult<FaceResourceDirs>;
}

pub struct NativeSeams {
    companion_start: PathBuf,
}

impl Default for NativeSeams {
    fn default() -> Self {
        Self { companion_start: std::env::current_exe().unwrap_or_default() }
    }
}

fn world_env<'e>(env: &'e SeamEnv<'_>) -> WorldEnv<'e> {
    let (x, y, z) = env.request.options.placed_record_position_offset;
    WorldEnv {
        runner: env.runner,
        ctx: &env.ctx.conversion,
        summary: &env.ctx.summary,
        run: env.run,
        placed_record_position_offset: [x, y, z],
    }
}

fn active_resources() -> UnifiedResult<&'static RegenResources> {
    RegenResources::active().map_err(|e| UnifiedError::Invalid(e.to_string()))
}

/// `native_translation_maps_dir()`: `CREATION_LIB_TRANSLATION_MAPS_DIR`, else the regen resources' maps.
pub(crate) fn native_translation_maps_dir() -> UnifiedResult<PathBuf> {
    let env_override = std::env::var("CREATION_LIB_TRANSLATION_MAPS_DIR").ok();
    let candidates: Vec<PathBuf> = env_override
        .map(|dir| dir.trim().to_string())
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .chain([active_resources()?.translation_maps()])
        .collect();
    find_resource_dir("Native translation maps", &candidates, "fo76_to_fo4.yaml")
}

/// The first candidate holding `sentinel`, else a "not found. Checked:" error.
fn find_resource_dir(what: &str, candidates: &[PathBuf], sentinel: &str) -> UnifiedResult<PathBuf> {
    if let Some(dir) = candidates.iter().find(|dir| source_vfs::is_file(&dir.join(sentinel))) {
        return Ok(dir.clone());
    }
    let checked: Vec<String> = candidates.iter().map(|dir| dir.display().to_string()).collect();
    Err(UnifiedError::Invalid(format!("{what} directory not found. Checked:\n  - {}", checked.join("\n  - "))))
}

impl RecordSeams for NativeSeams {
    fn world_phase(&self, env: &SeamEnv<'_>, body: &PhaseBody, progress: &mut PhaseProgress) -> UnifiedResult<()> {
        let world = world_env(env);
        match body {
            PhaseBody::CopyProjectedPlacedChildren => world::copy_fo76_projected_placed_children(&world, progress),
            PhaseBody::SynthesizeWorldspacePersistentCell => {
                world::synthesize_worldspace_persistent_cells(&world, progress)
            }
            PhaseBody::SyncProjectedCellLocations => world::sync_fo76_projected_cell_locations(&world, progress),
            PhaseBody::SynthesizeEncounterZones => world::synthesize_encounter_zones(&world, progress),
            PhaseBody::SynthesizeInteriorSkyRegions => world::synthesize_sky_regions(&world, progress),
            PhaseBody::RepairPlacedChildRefs => world::repair_placed_child_refs(&world, progress),
            PhaseBody::SynthesizeVendorDialogue => world::synthesize_vendor_dialogue(&world, progress),
            other => Err(UnifiedError::Invalid(format!("{other:?} is not a world phase"))),
        }
    }

    fn synthesize_object_lod_existing_output(&self, env: &SeamEnv<'_>) -> UnifiedResult<()> {
        let (request, ctx) = (env.request, env.ctx);
        // native_run_config records the active policies on its ctx; this scratch copy keeps the track's ctx untouched.
        let mut scratch = UnifiedCtx::new(ctx.conversion.clone(), ctx.source_plugin_path.clone());
        let config = native_run_config(request, &mut scratch)?;
        let roots: Vec<Option<&Path>> = ctx
            .conversion
            .source_archive_dirs
            .iter()
            .map(|p| Some(p.as_path()))
            .chain([ctx.conversion.source_data_dir.as_deref(), request.source_data_dir.as_deref()])
            .collect();
        let inputs = ExistingOutputInputs {
            request_source_data_dir: request.source_data_dir.clone(),
            master_plugin_paths: ctx.target_master_plugin_paths.clone(),
            source_strings_dir: resolve_source_strings_dir(env.source_plugin, &roots),
            config,
        };
        world::run_synthesize_object_lod_existing_output(env.source_plugin, &ctx.conversion, &ctx.summary, inputs, env.runner)
    }

    fn apply_placed_record_position_offset(&self, env: &SeamEnv<'_>) -> UnifiedResult<()> {
        world::apply_placed_record_position_offset(&world_env(env))
    }

    /// The native run owns the source parse tree and is dropped before this runs, so the source is reopened.
    fn patch_projected_worldspace_subrecords(&self, env: &SeamEnv<'_>) -> UnifiedResult<()> {
        let opts = &env.request.options;
        let options = WorldBuildOptions { build_esp: opts.build_esp, convert_terrain: opts.convert_terrain };
        world::patch_projected_worldspace_subrecords(&world_env(env), env.source_plugin, held_final_plugin(env.ctx), options);

        Ok(())
    }

    fn convert_scripts(&self, env: &SeamEnv<'_>) -> UnifiedResult<()> {
        match env.run {
            Some(run) => run_convert_scripts_phase_on(env.ctx, env.runner, env.request, run),
            None => run_convert_scripts_phase(env.ctx, env.runner, env.request),
        }
    }

    fn companion_search_start(&self) -> &Path {
        &self.companion_start
    }

    fn resources_root(&self) -> PathBuf {
        resources_root()
    }

    fn translation_maps_dir(&self) -> UnifiedResult<PathBuf> {
        native_translation_maps_dir()
    }

    fn face_resource_dirs(&self) -> UnifiedResult<FaceResourceDirs> {
        let candidates = [active_resources()?.face_resources.clone()];
        Ok(FaceResourceDirs {
            face_resources: find_resource_dir(
                "Native face resources",
                &candidates,
                "fnv_to_fo4_correspondence_male.npz",
            )?,
            translation_maps: self.translation_maps_dir()?,
        })
    }
}

fn native_err(err: impl std::fmt::Display) -> UnifiedError {
    UnifiedError::Native(err.to_string())
}

fn game_of(name: &str) -> UnifiedResult<Game> {
    Game::from_str(name).ok_or_else(|| UnifiedError::Invalid(format!("unknown game {name:?}")))
}

struct TranslateStepHooks<'h> {
    request: &'h PluginPortRequest,
    ctx: &'h UnifiedCtx,
    runner: &'h Runner<'h>,
    run: &'h RecordRun,
    source_plugin: &'h Path,
    assets: &'h [AssetRef],
    seams: &'h dyn RecordSeams,
    policies: &'h SharedPolicies,
    weapon_rows: &'h SharedRows,
}

impl TranslateStepHooks<'_> {
    fn seam_env(&self) -> SeamEnv<'_> {
        SeamEnv {
            request: self.request,
            ctx: self.ctx,
            runner: self.runner,
            run: Some(self.run),
            source_plugin: self.source_plugin,
            assets: self.assets,
        }
    }

    fn policy_inputs(&self) -> PolicyPhaseInputs<'_> {
        policy_inputs(self.request, self.ctx, self.assets)
    }

    fn script_compiler(&self) -> ScriptCompiler<'_> {
        script_compiler(self.request, self.ctx, self.runner, self.seams)
    }
}

fn script_compiler<'a>(
    request: &'a PluginPortRequest,
    ctx: &'a UnifiedCtx,
    runner: &'a Runner,
    seams: &'a dyn RecordSeams,
) -> ScriptCompiler<'a> {
    let env = ScriptCompileEnv {
        mod_path: &ctx.mod_path,
        source_game: request.source_game.as_str(),
        target_game: request.target_game.as_str(),
        target_data_dir: ctx.conversion.target_data_dir.as_deref().or(request.target_data_dir.as_deref()),
        target_extracted_dir: ctx.conversion.target_extracted_dir.as_deref().or(request.target_extracted_dir.as_deref()),
        output_root: &request.output_root,
        target_store: None,
        companion_search_start: seams.companion_search_start(),
        selector: request.options.papyrus_compiler,
        base_script_roots: request.target_master_paths.iter()
            .filter(|path| path.file_name().is_some_and(|name| request.converted_masters.iter().any(|master| name.to_string_lossy().eq_ignore_ascii_case(master))))
            .filter_map(|path| Some(path.parent()?.join("Scripts/Source/User")))
            .filter(|root| source_vfs::is_dir(&root))
            .collect(),
    };
    ScriptCompiler::new(env, runner)
}

fn policy_inputs<'a>(request: &'a PluginPortRequest, ctx: &'a UnifiedCtx, assets: &'a [AssetRef]) -> PolicyPhaseInputs<'a> {
    let pick = |ctx_path: &'a Option<PathBuf>, request_path: &'a Option<PathBuf>| {
        ctx_path.as_deref().filter(|p| !p.as_os_str().is_empty()).or(request_path.as_deref())
    };
    PolicyPhaseInputs {
        source_game: request.source_game.as_str(),
        target_game: request.target_game.as_str(),
        mod_path: &ctx.mod_path,
        assets,
        source_data_dir: pick(&ctx.conversion.source_data_dir, &request.source_data_dir),
        target_extracted_dir: pick(&ctx.conversion.target_extracted_dir, &request.target_extracted_dir),
        target_store: ctx.target_asset_store.as_deref().map(|s| s as &dyn TargetAssetStore),
        target_data_dir: pick(&ctx.conversion.target_data_dir, &request.target_data_dir),
    }
}

impl TranslateHooks for TranslateStepHooks<'_> {
    fn prepare_skyrim_minimal_quest_actions(&self) -> UnifiedResult<()> {
        let compiler = self.script_compiler();
        let native = NativeRun { owned: self.run.owned() };
        prepare_skyrim_minimal_quest_actions(&native, &self.ctx.conversion, &compiler, self.runner).map(|_| ())
    }

    fn run_creature_dependency_plan(&self) -> UnifiedResult<()> {
        let inputs = self.policy_inputs();
        self.policies.write().run_creature_dependency_plan(self.run, self.runner, &inputs).map(|_| ())
    }

    fn compile_and_attach_skyrim_minimal_quests(&self) -> UnifiedResult<()> {
        let compiler = self.script_compiler();
        let native = NativeRun { owned: self.run.owned() };
        let opts = &self.request.options;
        let options = QuestCompileOptions {
            convert_scripts: opts.convert_scripts,
            conversion_workers: self.ctx.conversion.conversion_workers.unwrap_or(1),
            selector: opts.papyrus_compiler,
            target_data_dir: self.ctx.conversion.target_data_dir.as_deref().or(self.request.target_data_dir.as_deref()),
        };
        compile_and_attach_skyrim_minimal_quests(&native, &self.ctx.conversion, &compiler, options, self.runner)?;
        port_skyrim_scripts(&self.ctx.conversion, &compiler, options, &native, self.runner).map(|_| ())
    }

    fn copy_skyrim_quest_runtime_assets(&self) -> UnifiedResult<()> {
        let native = NativeRun { owned: self.run.owned() };
        copy_skyrim_quest_runtime_assets(&native, &self.ctx.conversion, self.runner)?;
        port_skyrim_voices(&self.ctx.conversion, self.source_plugin, self.runner).map(|_| ())
    }

    fn run_fnv_legacy_phase(&self) -> UnifiedResult<()> {
        if !fnv_legacy_phase_applies(self.request, self.ctx) { return Ok(()); }
        let compiler = self.script_compiler();
        let compile = |result: &FnvLegacyScriptingResult| {
            compile_fnv_generated_psc_manifest(&compiler, self.ctx, self.request, self.runner, result)
        };
        run_fnv_legacy_phase_from_run(self.ctx, self.request, self.runner, self.run, self.source_plugin, &compile)
    }

    fn plan_weapon_assets(&self) -> UnifiedResult<()> {
        *self.weapon_rows.lock().unwrap_or_else(|e| e.into_inner()) = self.policies.write().plan_weapon_assets(self.run, self.assets)?;
        Ok(())
    }

    fn run_creature_corpus_discovery(&self) -> UnifiedResult<()> {
        let inputs = self.policy_inputs();
        self.policies.write().run_creature_corpus_discovery(self.run, self.runner, &inputs).map(|_| ())
    }

    fn apply_placed_record_position_offset(&self) -> UnifiedResult<()> {
        self.seams.apply_placed_record_position_offset(&self.seam_env())
    }

    fn emit_run_warnings_inline(&self) {
        if let Ok(count) = self.run.emit_warnings_inline(self.runner) {
            self.ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).records_warnings += count as u64;
        }
    }
}

fn decision_row(kind: &str, message: &str) -> Option<ConversionDecision> {
    let kind: ConversionDecisionKind = serde_json::from_value(Value::String(kind.to_string())).ok()?;
    Some(ConversionDecision {
        kind,
        record_type: String::new(),
        field: String::new(),
        reason: message.to_string(),
        source_value: Value::Null,
        target_value: Value::Null,
    })
}

pub struct NativeRecordBodies<'a> {
    request: &'a PluginPortRequest,
    signals: &'a TrackSignals,
    seams: &'a dyn RecordSeams,
    sink_id: Option<u64>,
    run: Option<RecordRun>,
    policies: Option<Arc<SharedPolicies>>,
    failures: &'a PhaseFailures,
    registry: ConvertedPluginRegistry,
    aggregate_summary: ConversionSummary,
    run_result: RunResult,
    decisions: Vec<ConversionDecision>,
    log_lines: Vec<String>,
    raw_decisions: Vec<(String, String)>,
    weapon_rows: SharedRows,
    translate_stats: Value,
    story_manager_stats: Value,
    native_overwrite_paths: Vec<String>,
    preset_ctx: Option<UnifiedCtx>,
    policy_error: Option<UnifiedError>,
}

impl<'a> NativeRecordBodies<'a> {
    pub fn new(
        request: &'a PluginPortRequest,
        signals: &'a TrackSignals,
        seams: &'a dyn RecordSeams,
        failures: &'a PhaseFailures,
    ) -> Self {
        Self {
            request,
            signals,
            seams,
            sink_id: None,
            run: None,
            policies: None,
            failures,
            registry: ConvertedPluginRegistry::default(),
            aggregate_summary: ConversionSummary::default(),
            run_result: RunResult::default(),
            decisions: Vec::new(),
            log_lines: Vec::new(),
            raw_decisions: Vec::new(),
            weapon_rows: SharedRows::default(),
            translate_stats: Value::Null,
            story_manager_stats: Value::Null,
            native_overwrite_paths: Vec::new(),
            preset_ctx: None,
            policy_error: None,
        }
    }

    pub fn with_sink(mut self, sink_id: Option<u64>) -> Self {
        self.sink_id = sink_id;
        self
    }

    /// The driver built the context up front; `build_context` hands that one back instead of building a second.
    pub fn with_ctx(mut self, ctx: UnifiedCtx) -> Self {
        self.preset_ctx = Some(ctx);
        self
    }

    pub fn run_result(&self) -> &RunResult {
        &self.run_result
    }

    /// `ctx.native_overwrite_paths`: assets the native record run replaced (the material upgrade skips them).
    pub fn native_overwrite_paths(&self) -> &[String] {
        &self.native_overwrite_paths
    }

    fn finish(&mut self, ctx: &mut UnifiedCtx) {
        *ctx.summary.lock().unwrap_or_else(|e| e.into_inner()) = self.aggregate_summary.clone();
        *ctx.run_result.lock().unwrap_or_else(|e| e.into_inner()) = self.run_result.clone();
        ctx.native_stats.translate = self.translate_stats.clone();
        ctx.native_stats.story_manager = self.story_manager_stats.clone();
        ctx.native_stats.overwrite_paths = self.native_overwrite_paths.clone();
    }

    pub fn registry(&self) -> &ConvertedPluginRegistry {
        &self.registry
    }

    fn merge_run_decisions(&mut self, ctx: &mut UnifiedCtx) {
        let Some(run) = &self.run else { return };
        let rows = run.take_decisions();
        self.absorb_decisions(ctx, rows);
    }

    fn absorb_decisions(&mut self, ctx: &mut UnifiedCtx, rows: Vec<(String, String)>) {
        let values: Vec<Value> = rows.iter().map(|(kind, message)| json!({"kind": kind, "message": message})).collect();
        merge_addon_index_map(&mut ctx.conversion, &values);
        self.decisions.extend(rows.iter().filter_map(|(kind, message)| decision_row(kind, message)));
        self.raw_decisions.extend(rows);
    }

    fn create_run(&mut self, ctx: &mut UnifiedCtx, source_plugin: &Path, runner: &Runner) -> UnifiedResult<()> {
        let request = self.request;
        let config = native_run_config(request, ctx)?;
        runner.emit_log(LogLevel::Info, "Native backend: creating ConversionRun");
        let roots: Vec<Option<&Path>> = ctx
            .conversion
            .source_archive_dirs
            .iter()
            .map(|p| Some(p.as_path()))
            .chain([
                ctx.source_extracted_dir.as_deref(),
                ctx.conversion.source_data_dir.as_deref(),
                ctx.extracted_dir.as_deref(),
            ])
            .collect();
        let run = RecordRun::create(CreateRunParams {
            source: game_of(&ctx.conversion.source_game)?,
            target: game_of(&ctx.conversion.target_game)?,
            source_plugin_path: Some(ctx.source_plugin_path.clone()),
            target_plugin: RunTarget::New { plugin_name: ctx.conversion.output_plugin_name.clone() },
            master_plugin_paths: ctx.target_master_plugin_paths.clone(),
            source_strings_dir: resolve_source_strings_dir(source_plugin, &roots),
            config,
        })?;
        self.native_overwrite_paths = native_run::native_overwrite_paths(run.owned()).unwrap_or_default();
        *self.signals.record_run.lock().unwrap_or_else(|e| e.into_inner()) = run.downgrade();
        self.hold_run(run)
    }

    /// Starfield's sounds, voice and particles write during Translate Records, so a spilling sink is attached from the
    /// start. The shared job core and a streaming sink (it moves files out of the loose tree) still attach after that
    /// phase.
    fn hold_run(&mut self, run: RecordRun) -> UnifiedResult<()> {
        if let Some(sink_id) = self.sink_id.filter(|&id| sink_spills(id).unwrap_or(false)) {
            let spill = conversion_native::sinks::sink_handle(sink_id).map_err(native_err)?;
            run.owned()
                .with(|native| {
                    native.output_sink = Some(spill);
                    Ok::<_, conversion_native::run::RunError>(())
                })
                .map_err(native_err)?;
        }
        self.run = Some(run);
        Ok(())
    }

    fn fail_before_run(&self, ctx: &UnifiedCtx, runner: &Runner, spec: &PhaseSpec, err: UnifiedError) -> UnifiedError {
        let env = Envelope { run: None, runner, failures: &self.failures, ctx };
        let msg = err.message();
        let _ = env.body(spec.phase_no, spec.label, |_| Err(UnifiedError::Native(msg.clone())));
        UnifiedError::Phase { label: spec.label.into(), msg }
    }

    fn translate_records(&mut self, st: &mut TrackState<'_>, spec: &PhaseSpec, runner: &Runner) -> UnifiedResult<()> {
        if let Err(err) = self.create_run(st.ctx, st.source_plugin, runner) {
            return Err(self.fail_before_run(st.ctx, runner, spec, err));
        }
        let request = self.request;
        let opts = &request.options;
        let Self { run, failures, policies, seams, weapon_rows, .. } = self;
        let failures = &*failures;
        let run = run.as_ref().expect("run created above");
        let ctx: &UnifiedCtx = &*st.ctx;
        let assets: &[AssetRef] = &*st.assets;
        let policies = policies.as_ref().expect("policies driver created by active_policies");
        let hooks = TranslateStepHooks {
            request,
            ctx,
            runner,
            run,
            source_plugin: st.source_plugin,
            assets,
            seams: *seams,
            policies: &**policies,
            weapon_rows,
        };
        let graft = (opts.convert_terrain && opts.reuse_terrain_navmesh)
            .then(|| crate::unified::record::setup::terrain_graft_source(opts, &ctx.mod_path));
        let source_extracted = ctx
            .conversion
            .source_data_dir
            .as_deref()
            .filter(|p| !p.as_os_str().is_empty())
            .or(request.source_data_dir.as_deref());
        let input = TranslateInput {
            source_game: &ctx.conversion.source_game,
            target_game: &ctx.conversion.target_game,
            mod_path: &ctx.mod_path,
            source_extracted_dir: source_extracted,
            terrain_graft_source: graft.as_deref(),
            source_archive_dirs: &ctx.conversion.source_archive_dirs,
            user_mod: request.user_mod,
        };
        let phase = RecordPhase { run, runner, failures };
        let outcome = phase.run_body_with_ctx(ctx, spec.phase_no, spec.label, |progress| {
            let outcome = translate_records(&input, &NativeRun { owned: run.owned() }, &hooks, runner, &ctx.summary)?;
            progress.total_items = outcome.stats.total();
            progress.completed_items = progress.total_items;
            Ok(outcome)
        });
        drop(hooks);
        let outcome = outcome?;
        self.translate_stats = outcome.stats.to_json();
        self.story_manager_stats = report_json(&outcome.story_manager_report);
        if outcome.fnv_legacy_completed {
            ctx.fnv_legacy.completed.store(true, Ordering::SeqCst);
        }
        for timing in &outcome.timings {
            let fields: Vec<(&str, Value)> = timing.fields.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
            record_timing(ctx, &timing.name, timing.elapsed_seconds, &fields);
        }
        Ok(())
    }

    fn dispatch_phase(&mut self, st: &mut TrackState<'_>, spec: &PhaseSpec, runner: &Runner) -> UnifiedResult<()> {
        if matches!(spec.body, PhaseBody::TranslateRecords) {
            return self.translate_records(st, spec, runner);
        }
        let request = self.request;
        let opts = &request.options;
        let Self { run, failures, seams, .. } = self;
        let failures = &*failures;
        let seams: &dyn RecordSeams = *seams;
        let ctx: &UnifiedCtx = &*st.ctx;
        let source_plugin = st.source_plugin;
        let run_ref = run.as_ref();
        let env = Envelope { run: run_ref, runner, failures, ctx };
        let (no, label) = (spec.phase_no, spec.label);
        let mod_path = &ctx.mod_path;
        let phase = run_ref.map(|run| RecordPhase { run, runner, failures });
        let terrain_env = PhaseEnv { phase: phase.as_ref(), runner, ctx, asset_track_failed: None };
        match &spec.body {
            PhaseBody::TranslateRecords => unreachable!("handled above"),
            PhaseBody::ConvertTerrain => {
                let shared = ctx.record_flags.shared_asset_conversion_enabled.load(Ordering::SeqCst);
                terrain_env.convert_terrain(no, &ctx.conversion, shared, st.assets)
            }
            PhaseBody::GraftTerrain { prior_plugin_path } => terrain_env.graft_terrain_navmesh(no, prior_plugin_path),
            PhaseBody::EmitProjectedNavmeshes => terrain_env.emit_projected_navmeshes(no),
            PhaseBody::ConvertInteriorCells { carry_previs } => terrain_env.convert_interior_cells(no, *carry_previs),
            PhaseBody::RebuildProjectedNavi => terrain_env.rebuild_projected_navi(no),
            PhaseBody::CopyProjectedPlacedChildren
            | PhaseBody::SynthesizeWorldspacePersistentCell
            | PhaseBody::SyncProjectedCellLocations
            | PhaseBody::SynthesizeEncounterZones
            | PhaseBody::SynthesizeInteriorSkyRegions
            | PhaseBody::RepairPlacedChildRefs
            | PhaseBody::SynthesizeVendorDialogue => {
                let assets: &[AssetRef] = &*st.assets;
                let seam = SeamEnv { request, ctx, runner, run: run_ref, source_plugin, assets };
                env.body(no, label, |progress| seams.world_phase(&seam, &spec.body, progress))
            }
            PhaseBody::ConvertNpcFaces => env.body(no, label, |_| {
                let dirs = seams.face_resource_dirs()?;
                run_convert_face_phase(ctx, request, runner, run_ref, &dirs)
            }),
            PhaseBody::SynthesizeObjectLod { native_run: true } => {
                let source_extracted = ctx
                    .conversion
                    .source_data_dir
                    .clone()
                    .filter(|p| !p.as_os_str().is_empty())
                    .or_else(|| request.source_data_dir.clone())
                    .unwrap_or_default();
                let params = json!({
                    "conversion_workers": ctx.conversion.conversion_workers,
                    "defer_proxies": finalize_builds_object_lod_proxies(request),
                });
                env.native(no, label, PhaseId::SynthesizeObjectLod, dispatch_params(mod_path, &source_extracted, params))
            }
            PhaseBody::SynthesizeObjectLod { native_run: false } => {
                let assets: &[AssetRef] = &*st.assets;
                let seam = SeamEnv { request, ctx, runner, run: run_ref, source_plugin, assets };
                env.body(no, label, |_| seams.synthesize_object_lod_existing_output(&seam))
            }
            PhaseBody::ScaffoldMod { emit_authoring_yaml } => match run_ref {
                Some(_) => {
                    let mod_prefix = mod_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let params = json!({
                        "mod_prefix": mod_prefix,
                        "output_plugin_name": ctx.conversion.output_plugin_name,
                        "emit_authoring_yaml": emit_authoring_yaml,
                    });
                    env.native(no, label, PhaseId::Scaffold, dispatch_params(mod_path, Path::new(""), params))
                }
                None => env.body(no, label, |_| Ok(())),
            },
            PhaseBody::ConvertScripts => {
                let assets: &[AssetRef] = &*st.assets;
                let seam = SeamEnv { request, ctx, runner, run: run_ref, source_plugin, assets };
                env.body(no, label, |_| seams.convert_scripts(&seam))
            }
            PhaseBody::InventoryQuestRuntimeRoutes => {
                env.body(no, label, |_| {
                    run_quest_runtime_inventory_phase(ctx, request, runner, run_ref, &seams.resources_root());
                    Ok(())
                })
            }
            PhaseBody::SkyrimCreatureMagicRuntime => {
                let inputs = policy_inputs(request, ctx, st.assets);
                let dispatch = DispatchParams {
                    mod_path: mod_path.clone(),
                    source_extracted_dir: inputs.source_data_dir.map(Path::to_path_buf).unwrap_or_default(),
                    target_extracted_dir: inputs.target_extracted_dir.map(Path::to_path_buf),
                    target_data_dir: inputs.target_data_dir.map(Path::to_path_buf),
                    params: json!({}),
                };
                env.native(no, label, PhaseId::PrepareSkyrimMagicRuntime, dispatch)
            }
            PhaseBody::LegacyCreatureRuntime => {
                env.native(no, label, PhaseId::PrepareFnvRadiationRuntime, dispatch_params(mod_path, Path::new(""), json!({})))
            }
            PhaseBody::EquipmentConditionCatalog => env.body(no, label, |_| {
                let run = run_ref.ok_or_else(|| UnifiedError::Invalid("equipment condition catalog: no rust run".into()))?;
                emit_equipment_condition_catalog(
                    &NativeRun { owned: run.owned() },
                    mod_path,
                    &ctx.conversion.output_plugin_name,
                    runner,
                )
            }),
            PhaseBody::BuildEsp { emit_authoring_yaml } => env.body(no, label, |_| {
                let run = run_ref.ok_or_else(|| UnifiedError::Invalid("build_esp: no rust run; cannot save ESP".into()))?;
                if let Some(version) = request.mod_version.as_deref().filter(|v| !v.is_empty()) {
                    native_run::set_target_description(run.owned(), version).map_err(native_err)?;
                }
                let output_path = mod_path.join(&ctx.conversion.output_plugin_name);
                if holds_final_plugin(request, *emit_authoring_yaml) {
                    let handle = native_run::detach_target(run.owned(), !ctx.conversion.is_whole_plugin).map_err(native_err)?;
                    // Finalize Plugin Records writes it; a stale plugin of an earlier run must not stand in meanwhile.
                    match std::fs::remove_file(&output_path) {
                        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
                        _ => {}
                    }
                    *ctx.final_plugin.lock().unwrap_or_else(|e| e.into_inner()) = Some(FinalPlugin { handle, path: output_path });
                    ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).esp_built = true;
                    return Ok(());
                }
                native_run::save_target(
                    run.owned(),
                    SaveTargetParams {
                        output_path: Some(output_path.clone()),
                        emit_authoring_yaml: *emit_authoring_yaml,
                        run_nvnm_validator: !ctx.conversion.is_whole_plugin,
                        preserve_target_identity: false,
                    },
                )
                .map_err(native_err)?;
                if !source_vfs::is_file(&output_path) {
                    return Err(UnifiedError::Io(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        format!("build_esp completed but did not write {}", output_path.display()),
                    )));
                }
                ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).esp_built = true;
                Ok(())
            }),
            PhaseBody::CheckRuntimeHazards => env.body(no, label, |_| match held_final_plugin(ctx) {
                Some(handle) => check_held_runtime_hazards(handle, &validation_target(request, ctx), runner),
                None => check_output_runtime_hazards(&validation_target(request, ctx), runner),
            }),
            PhaseBody::ValidateOutput => env.body(no, label, |_| {
                validate_output_plugin(
                    &validation_target(request, ctx),
                    opts.validation_fail_on_error,
                    &ctx.summary,
                    runner,
                )
            }),
            PhaseBody::Native { phase: native_phase, source_extracted_dir, params } => env.native(
                no,
                label,
                *native_phase,
                dispatch_params(mod_path, Path::new(source_extracted_dir), params.clone()),
            ),
        }
    }
}

fn validation_target<'a>(request: &'a PluginPortRequest, ctx: &'a UnifiedCtx) -> ValidationTarget<'a> {
    ValidationTarget {
        mod_path: &ctx.mod_path,
        output_plugin_name: &ctx.conversion.output_plugin_name,
        source_game: request.source_game.as_str(),
        target_game: request.target_game.as_str(),
        target_master_paths: &ctx.target_master_plugin_paths,
        target_data_dir: ctx.conversion.target_data_dir.as_deref().or(request.target_data_dir.as_deref()),
    }
}

struct Envelope<'e> {
    run: Option<&'e RecordRun>,
    runner: &'e Runner<'e>,
    failures: &'e PhaseFailures,
    ctx: &'e UnifiedCtx,
}

impl Envelope<'_> {
    fn body(
        &self,
        phase_no: i32,
        label: &str,
        body: impl FnOnce(&mut PhaseProgress) -> UnifiedResult<()>,
    ) -> UnifiedResult<()> {
        match self.run {
            Some(run) => RecordPhase { run, runner: self.runner, failures: self.failures }
                .run_body_with_ctx(self.ctx, phase_no, label, body),
            None => self.no_run_body(phase_no, label, body),
        }
    }

    fn native(&self, phase_no: i32, label: &str, native_phase: PhaseId, dispatch: DispatchParams) -> UnifiedResult<()> {
        match self.run {
            Some(run) => RecordPhase { run, runner: self.runner, failures: self.failures }
                .run_phase_with_ctx(self.ctx, phase_no, label, native_phase, dispatch)
                .map(|_| ()),
            None => self.no_run_body(phase_no, label, |_| {
                Err(UnifiedError::Invalid(format!("{}: no rust run", native_phase.name())))
            }),
        }
    }

    fn no_run_body(
        &self,
        phase_no: i32,
        label: &str,
        body: impl FnOnce(&mut PhaseProgress) -> UnifiedResult<()>,
    ) -> UnifiedResult<()> {
        if self.runner.is_cancelled() {
            return Err(UnifiedError::Cancelled(format!("conversion cancelled before {label}")));
        }
        let started = Instant::now();
        let mut progress = PhaseProgress {
            phase: phase_no,
            phase_name: label.to_string(),
            status: PhaseStatus::Running,
            ..Default::default()
        };
        self.runner.emit_phase_start(&progress);
        let outcome = body(&mut progress);
        progress.elapsed_seconds = Some(started.elapsed().as_secs_f64());
        let reported = progress.status == PhaseStatus::Error;
        if let Err(err) = &outcome {
            progress.error = Some(err.message());
            self.runner.emit_log(LogLevel::Error, &format!("{label} failed: {}", err.message()));
        }
        progress.status = if outcome.is_err() || reported { PhaseStatus::Error } else { PhaseStatus::Completed };
        let status = if progress.status == PhaseStatus::Error { "error" } else { "completed" };
        let fields = [("phase", json!(phase_no)), ("phase_name", json!(label)), ("status", json!(status))];
        record_timing(self.ctx, label, progress.elapsed_seconds.unwrap_or(0.0), &fields);
        self.runner.emit_phase_complete(&progress);
        match outcome {
            Ok(()) => {
                if reported {
                    self.failures.record(label, "reported an error");
                }
                Ok(())
            }
            Err(err) => {
                self.failures.record(label, &err.message());
                Err(UnifiedError::Phase { label: label.to_string(), msg: err.message() })
            }
        }
    }
}

impl RecordPhaseBodies for NativeRecordBodies<'_> {
    fn topo_sort(&mut self, plugins: &[PathBuf], runner: &Runner) -> Vec<PathBuf> {
        topo_sort(plugins, self.request.source_game.as_str(), runner)
    }

    fn build_context(
        &mut self,
        source_plugin: &Path,
        plugin_name: &str,
        mod_path: &Path,
        runner: &Runner,
    ) -> UnifiedResult<UnifiedCtx> {
        match self.preset_ctx.take() {
            Some(ctx) => Ok(ctx),
            None => build_context_for(self.request, source_plugin, plugin_name, mod_path, runner),
        }
    }

    /// `native_run_config` derives the active policies onto `ctx.policies`; the shared driver the asset waves read starts here.
    fn active_policies(&mut self, ctx: &mut UnifiedCtx) {
        if let Err(err) = native_run_config(self.request, ctx) {
            self.policy_error = Some(err);
        }
        self.policies = Some(Arc::new(SharedPolicies(RwLock::new(PairPolicyDriver::new(self.request, &ctx.policies)))));
    }

    fn clean_stale_authoring_for_direct_esp(&mut self, mod_path: &Path) -> UnifiedResult<()> {
        Ok(clean_stale_authoring_for_direct_esp(mod_path)?)
    }

    fn collect_assets_native(
        &mut self,
        source_plugin: &Path,
        ctx: &mut UnifiedCtx,
        runner: &Runner,
    ) -> UnifiedResult<NativeAssets> {
        collect_assets_native(self.request, source_plugin, ctx, self.run.as_ref(), runner)
    }

    fn has_rust_run(&self) -> bool {
        self.run.is_some()
    }

    fn record_run(&self) -> Option<&OwnedRun> {
        self.run.as_ref().map(RecordRun::owned)
    }

    fn phase(&mut self, state: &mut TrackState<'_>, spec: &PhaseSpec, runner: &Runner) -> UnifiedResult<()> {
        let result = self.dispatch_phase(state, spec, runner);
        self.merge_run_decisions(state.ctx);
        apply_raise_policy(self.request, spec, result)
    }

    fn apply_registry_mappings(&mut self, _: &UnifiedCtx) -> UnifiedResult<()> {
        let run = self.run.as_ref().map(|run| NativeRun { owned: run.owned() });
        apply_registry_mappings(run.as_ref().map(|r| r as &dyn TranslateRun), &self.registry)
    }

    fn run_optional_fnv_legacy_phase(
        &mut self,
        ctx: &UnifiedCtx,
        source_plugin: &Path,
        runner: &Runner,
    ) -> UnifiedResult<bool> {
        let request = self.request;
        if !fnv_legacy_phase_applies(request, ctx) {
            return Ok(false);
        }
        let Self { run, failures, seams, .. } = self;
        let Some(run) = run.as_ref() else { return Ok(false) };
        let failures = &*failures;
        let spec = PhaseSpec {
            phase_no: 3,
            label: "Translate Legacy Scripting",
            raise_on_error: fnv_legacy_raises_on_error(request),
            body: PhaseBody::TranslateRecords,
        };
        let compiler = script_compiler(request, ctx, runner, *seams);
        let compile = |result: &FnvLegacyScriptingResult| {
            compile_fnv_generated_psc_manifest(&compiler, ctx, request, runner, result)
        };
        let result = RecordPhase { run, runner, failures }.run_body_with_ctx(ctx, spec.phase_no, spec.label, |_| {
            run_fnv_legacy_phase_from_run(ctx, request, runner, run, source_plugin, &compile)
        });
        apply_raise_policy(request, &spec, result)?;
        Ok(true)
    }

    fn run_convert_creatures_phase(&mut self, ctx: &UnifiedCtx, runner: &Runner) -> UnifiedResult<()> {
        if let Some(run) = &self.run {
            run_convert_creatures_phase(ctx, runner, run);
        }
        Ok(())
    }

    fn run_convert_equipment_phase(&mut self, ctx: &UnifiedCtx, runner: &Runner) -> UnifiedResult<()> {
        if let Some(run) = &self.run {
            run_convert_equipment_phase(ctx, runner, run);
        }
        Ok(())
    }

    fn attach_sink(&mut self, sink_id: u64) -> UnifiedResult<()> {
        self.sink_id = Some(sink_id);
        match &self.run {
            Some(run) => attach_sink_to_run(run.owned(), sink_id).map_err(native_err),
            None => Ok(()),
        }
    }

    fn run_creature_corpus_execution(&mut self, ctx: &UnifiedCtx, runner: &Runner) -> UnifiedResult<()> {
        let (Some(run), Some(policies)) = (&self.run, &self.policies) else { return Ok(()) };
        let inputs = policy_inputs(self.request, ctx, &[]);
        if ctx.policies.creature_corpus_policy.is_none() {
            return policies.write().run_creature_corpus_execution(run, runner, &inputs).map(|_| ());
        }
        let label = "Convert Creature Corpus";
        runner.emit_log(LogLevel::Info, &format!("{label}: started"));
        RecordPhase { run, runner, failures: &self.failures }.run_body_with_ctx(ctx, 3, label, |_| {
            policies.write().run_creature_corpus_execution(run, runner, &inputs).map(|_| ())
        })
    }

    fn run_weapon_animation_phase(&mut self, kind: LegacyWeaponAnimations, ctx: &UnifiedCtx, runner: &Runner) -> UnifiedResult<()> {
        let Self { run, request, failures, aggregate_summary, .. } = self;
        let Some(run) = run.as_ref() else { return Ok(()) };
        if !weapon_animation_gate(kind, request)? {
            return Ok(());
        }
        let label = kind.label();
        runner.emit_log(LogLevel::Info, &format!("{label}: started"));
        RecordPhase { run, runner, failures: &*failures }.run_body_with_ctx(ctx, 3, label, |_| {
            run_weapon_animation_phase(kind, request, ctx, run, aggregate_summary)
        })
    }

    fn asset_seed(
        &mut self,
        ctx: &UnifiedCtx,
        assets: &[AssetRef],
        inventory: Option<Arc<SourceAssetInventory>>,
    ) -> UnifiedResult<AssetSeed> {
        if let Some(err) = self.policy_error.take() {
            return Err(err);
        }
        let request = self.request;
        let maps_dir = self.seams.translation_maps_dir()?;
        let conversion = &ctx.conversion;
        let store = ctx.target_asset_store.clone();
        let dedupe_store = store.clone();
        let target_index = ctx.target_asset_index.clone();
        let (source_game, target_game) = (conversion.source_game.clone(), conversion.target_game.clone());
        let target_extracted_dir = conversion.target_extracted_dir.clone();
        let mod_path = ctx.mod_path.clone();
        let converted_base = request.user_mod.then(|| ConvertedBase {
            mod_roots: request.user_mod_asset_roots.clone(),
            base_roots: [ctx.source_extracted_dir.clone().unwrap_or_default(), conversion.source_data_dir.clone().unwrap_or_default()]
                .into_iter()
                .filter(|root| !root.as_os_str().is_empty() && !request.user_mod_asset_roots.contains(root))
                .collect(),
        });
        let preserve_stale_outputs = request.nif_record_inputs.is_some();
        let dedupe = move || {
            let mut dedupe = TargetDedupe::default();
            dedupe.use_base_game_assets = true;
            dedupe.target_is_fo4 = target_game == "fo4";
            dedupe.preserve_stale_outputs = preserve_stale_outputs;
            dedupe.apply_source_prefix = source_game != "fo4";
            dedupe.source_game = source_game.clone();
            dedupe.target_game = target_game.clone();
            dedupe.target_extracted_dir = target_extracted_dir.clone();
            dedupe.target_store = dedupe_store.clone().map(|s| Box::new(SharedStore(s)) as Box<dyn TargetAssetStore>);
            // The wave fixups see the target asset index, which the dedupe asks first.
            dedupe.target_index = target_index.clone().map(|index| {
                Box::new(move |path: &str, kind: &str| index.has_asset(path, kind)) as TargetIndexLookup
            });
            dedupe.mod_path = mod_path.clone();
            dedupe.converted_base = converted_base.clone();
            dedupe
        };
        let policies: Option<Arc<dyn AssetPolicy + Send + Sync>> = self.policies.clone().map(|m| m as Arc<dyn AssetPolicy + Send + Sync>);
        Ok(AssetSeed {
            conversion: conversion.clone(),
            assets: assets.to_vec(),
            translate_records: request.options.translate_records,
            relocation_source_plugin: request.nif_record_inputs.as_ref().map(|_| ctx.source_plugin_path.clone()),
            user_mod: request.user_mod,
            user_mod_assets_only: request.user_mod_assets_only,
            source_extracted_dir: ctx.source_extracted_dir.clone(),
            extracted_dir: ctx.extracted_dir.clone(),
            weapon_metadata_rows: Arc::clone(&self.weapon_rows),
            skin: NifSkinInputs::new(maps_dir),
            target_store: store,
            dedupe: Some(Box::new(dedupe)),
            forced_output: None,
            forced_base: None,
            policies,
            inventory,
            creature_corpus_policy_present: ctx.policies.creature_corpus_policy.is_some(),
            converted_master_archives: super::setup::converted_master_archives(&ctx.target_master_plugin_paths, &request.converted_masters),
            user_mod_asset_roots: request.user_mod_asset_roots.clone(),
            user_mod_base_masters: request.user_mod_base_masters.clone(),
        })
    }

    fn fixup_products(&mut self, ctx: &UnifiedCtx) -> RecordAssetInputs {
        let executed = self.policies.as_ref().is_some_and(|m| m.read().creature_corpus_executed());
        RecordAssetInputs {
            conversion: None,
            decisions: std::mem::take(&mut self.raw_decisions),
            creature_corpus_executed: executed,
            fnv_weapon_animation_profiles: ctx.fnv_legacy.weapon_animation_profiles.load(Ordering::SeqCst)
                || ctx.fnv_legacy.skyrim_weapon_animation_profiles.load(Ordering::SeqCst),
            native_overwrite: self.native_overwrite_paths.clone(),
            relocation: self.run.as_ref().and_then(|run| match native_run::relocation_plan(run.owned()) {
                Ok(plan) => Some(Arc::new(plan)),
                Err(error) => {
                    log::error!("relocation plan not handed to the asset runs: {error}");
                    None
                }
            }),
        }
    }

    fn harvest_terrain_products(&mut self, mod_path: &Path, runner: &Runner) -> UnifiedResult<Vec<TerrainTextureJob>> {
        harvest_terrain_products(self.record_run(), self.sink_id, mod_path, runner)
    }

    /// The native run owns the source parse tree and releases it through `release_source_handle`.
    fn close_source_handle(&mut self, _: &UnifiedCtx) -> UnifiedResult<()> {
        Ok(())
    }

    /// The native run owns the master parse trees (`release_master_handles`).
    fn close_target_master_handles(&mut self, _: &UnifiedCtx) -> UnifiedResult<()> {
        Ok(())
    }

    fn release_remap_state(&mut self) -> UnifiedResult<()> {
        match &self.run {
            Some(run) => native_run::release_remap_state(run.owned()).map_err(native_err),
            None => Ok(()),
        }
    }

    fn release_master_handles(&mut self) -> UnifiedResult<()> {
        match &self.run {
            Some(run) => native_run::release_master_handles(run.owned()).map(|_| ()).map_err(native_err),
            None => Ok(()),
        }
    }

    fn release_source_handle(&mut self) -> UnifiedResult<bool> {
        match &self.run {
            Some(run) => native_run::release_source_handle(run.owned()).map_err(native_err),
            None => Ok(false),
        }
    }

    fn trim_allocator(&mut self) {
        esp_authoring_core::trim_allocator();
    }

    fn emit_authoring_yaml_for_build(&mut self, ctx: &UnifiedCtx, runner: &Runner) -> bool {
        emit_authoring_yaml_for_build(&ctx.conversion, runner)
    }

    /// Leftover events go to the runner; leftover warnings become log lines and count against the summary. Idempotent.
    fn drain_and_drop_rust_run(&mut self, ctx: &mut UnifiedCtx) {
        let Some(run) = self.run.take() else { return };
        let id = run.owned();
        if let Ok(Some(ids)) = native_run::take_converter_ids(id) {
            *ctx.converter_ids.get_mut().unwrap_or_else(|e| e.into_inner()) = Some(ids);
        }
        let decisions = native_run::drain_decisions(id).unwrap_or_default();
        let warnings = native_run::drain_warnings(id).unwrap_or_default();
        let mut rows = run.take_decisions();
        rows.extend(decisions);
        self.absorb_decisions(ctx, rows);
        self.log_lines.extend(warnings.iter().map(|w| format!("[WARN] {w}")));
        ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).records_warnings += warnings.len() as u64;
        drop(run);
    }

    fn patch_projected_worldspace_subrecords(
        &mut self,
        ctx: &UnifiedCtx,
        runner: &Runner,
        source_plugin: &Path,
    ) -> UnifiedResult<()> {
        let env = SeamEnv { request: self.request, ctx, runner, run: self.run.as_ref(), source_plugin, assets: &[] };
        self.seams.patch_projected_worldspace_subrecords(&env)
    }

    fn update_registry(&mut self, ctx: &UnifiedCtx) {
        let esp_built = ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).esp_built;
        let output_exists = source_vfs::is_file(&ctx.mod_path.join(&ctx.conversion.output_plugin_name));
        // The native record run populates no formkey mappings.
        update_registry(&mut self.registry, esp_built, output_exists, &HashMap::new());
    }

    fn merge_summary(&mut self, ctx: &UnifiedCtx) {
        merge_summary(&mut self.aggregate_summary, &ctx.summary.lock().unwrap_or_else(|e| e.into_inner()));
    }

    fn merge_run_result(&mut self, ctx: &UnifiedCtx) {
        let stats = self.translate_stats.clone();
        let summary = ctx.summary.lock().unwrap_or_else(|e| e.into_inner()).clone();
        merge_run_result(
            &mut self.run_result,
            &RunResultInputs {
                decisions: &self.decisions,
                native_translate_stats: &stats,
                log_lines: &self.log_lines,
                face_failed_form_keys: &[],
                face_degraded_form_keys: &[],
                summary: Some(&summary),
            },
        );
    }

    fn aggregate_summary(&self) -> ConversionSummary {
        self.aggregate_summary.clone()
    }
}

fn report_json(report: &PhaseReport) -> Value {
    json!({
        "records_changed": report.records_changed,
        "records_added": report.records_added,
        "records_dropped": report.records_dropped,
        "warnings": report.warnings,
        "assets_written": report.assets_written,
    })
}

/// The pair policy driver shared between the record track (which mutates it) and the asset waves (which read it).
pub struct SharedPolicies(RwLock<PairPolicyDriver>);

impl SharedPolicies {
    fn read(&self) -> std::sync::RwLockReadGuard<'_, PairPolicyDriver> {
        self.0.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, PairPolicyDriver> {
        self.0.write().unwrap_or_else(|e| e.into_inner())
    }
}

impl AssetPolicy for SharedPolicies {
    fn exclusions_active(&self) -> bool {
        self.read().exclusions_active()
    }
    fn is_world_only_audio(&self, path: &str) -> bool {
        self.read().is_world_only_audio(path)
    }
    fn is_selected_asset(&self, asset: &AssetRef) -> bool {
        self.read().is_selected_asset(asset)
    }
    fn closure_allows(&self, asset: &AssetRef) -> bool {
        self.read().closure_allows(asset)
    }
}

pub(crate) struct SharedStore(pub(crate) Arc<dyn TargetAssetStore + Send + Sync>);

impl TargetAssetStore for SharedStore {
    fn has_asset(&self, path: &str) -> bool {
        self.0.has_asset(path)
    }
    fn has_asset_for_type(&self, path: &str, asset_type: &str) -> bool {
        self.0.has_asset_for_type(path, asset_type)
    }
    fn list_assets(&self, prefix: &str, suffix: &str) -> Vec<String> {
        self.0.list_assets(prefix, suffix)
    }
    fn dependency_closure(&self, paths: &[String]) -> Vec<String> {
        self.0.dependency_closure(paths)
    }
    fn resolve(&self, path: &str) -> Option<PathBuf> {
        self.0.resolve(path)
    }
    fn data_root(&self) -> PathBuf {
        self.0.data_root()
    }
    fn archive_paths(&self) -> Vec<PathBuf> {
        self.0.archive_paths()
    }
    fn asset_count(&self) -> u64 {
        self.0.asset_count()
    }
    fn warnings(&self) -> Vec<String> {
        self.0.warnings()
    }
    fn stats(&self) -> BTreeMap<String, u64> {
        self.0.stats()
    }
    fn open_timings(&self) -> BTreeMap<String, f64> {
        self.0.open_timings()
    }
}

/// Runs [`UnifiedDriver`] over [`NativeRecordBodies`] on the driver's context; every gate is released on failure.
pub fn run_native_record_track(args: RecordTrackArgs<'_>, seams: &dyn RecordSeams) -> UnifiedResult<()> {
    let RecordTrackArgs { request, ctx, signals, failures, sink_id, land_cache_hook, runner } = args;
    let placeholder = UnifiedCtx::new(ConversionContext::default(), PathBuf::new());
    let preset = std::mem::replace(ctx, placeholder);
    let mut bodies = NativeRecordBodies::new(request, signals, seams, failures).with_sink(Some(sink_id)).with_ctx(preset);
    let mut driver = UnifiedDriver::new(request, signals);
    driver.sink_id = Some(sink_id);
    driver.on_land_cache_ready = land_cache_hook.map(|hook| Box::new(move |c: &ConversionContext, run: Option<&OwnedRun>| hook(c, run)) as Box<_>);
    let result = driver.run_record_track(&mut bodies, runner);
    if let Some(done) = driver.ctx.take().or_else(|| bodies.preset_ctx.take()) {
        *ctx = done;
    }
    bodies.finish(ctx);
    result.map(|_| ())
}

/// The phases the record track runs for `req`, counted without running them. Phases the native run's own contents decide
/// (the FNV legacy script phase) are counted from the games alone; the numbering's floor absorbs any difference.
pub fn planned_record_phases(req: &PluginPortRequest) -> usize {
    let opts = &req.options;
    let (source, target) = (req.source_game, req.target_game);
    let fo76_fo4 = (source, target) == (Game::Fo76, Game::Fo4);
    let legacy_fo4 = matches!(source, Game::Fnv | Game::Fo3) && target == Game::Fo4;
    let mut count = 0;
    if opts.translate_records {
        count += 1;
        if legacy_fo4 {
            count += 1;
        }
    }
    if is_fo4_starfield(source, target) {
        count += usize::from(opts.convert_terrain) + usize::from(fo4_starfield_object_lod(opts)) + 4;
    } else if opts.convert_terrain {
        count += 1;
        if opts.translate_records && fo76_fo4 {
            count += 9 + usize::from(!opts.reuse_terrain_navmesh);
        }
    }
    count += usize::from(opts.convert_npc_faces) + usize::from(opts.synthesize_object_lod);
    if opts.build_esp {
        count += 2 + usize::from(opts.convert_scripts && converts_scripts(source, target)) + usize::from(fo76_fo4) * 2;
        count += usize::from((source, target) == (Game::SkyrimSe, Game::Fo4));
        count += usize::from(legacy_fo4);
        count += usize::from(target == Game::Fo4);
        count += usize::from(opts.validate_output);
    }
    count
}

#[cfg(test)]
#[path = "track_tests.rs"]
mod tests;
