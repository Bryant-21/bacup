use crate::hkx_post::copy_character_support_files::copy_character_support_files_in_mod_path;
use crate::hkx_post::declare_engine_driven_locomotion::declare_engine_driven_locomotion_in_mod_path;
use crate::hkx_post::declare_locomotion_run_threshold::declare_run_threshold_in_mod_path;
use crate::hkx_post::normalize_creature_death_phase::normalize_creature_death_phase_in_mod_path;
use crate::hkx_post::filter_unreferenced_behaviors::filter_unreferenced_behaviors_with_cache;
use crate::hkx_post::fix_character_rig_path::fix_character_rig_path_in_mod_path;
use crate::hkx_post::inject_anim_object_loads::inject_anim_object_loads_in_mod_path;
use crate::hkx_post::inject_animation_names::inject_animation_names_with_cache;
use crate::hkx_post::inject_attack_stop_events::inject_attack_stop_events_in_mod_path;
use crate::hkx_post::inject_hitframe_events::inject_hitframe_events_in_mod_path;
use crate::hkx_post::normalize_character_properties::normalize_character_properties_in_mod_path;
use crate::hkx_post::normalize_spaced_asset_names::{
    normalize_spaced_asset_names_in_mod_path, normalized_reference,
};
use crate::hkx_post::normalize_weapon_behavior_contracts::{GraphNames, normalize_weapon_behavior_contracts_in_mod_path};
use crate::hkx_post::repair_weapon_charge_reference_frames::repair_weapon_charge_reference_frames_in_mod_path;
use crate::hkx_post::replace_reload_reference_pose::replace_reload_reference_pose_in_mod_path;
use crate::hkx_post::retime_reload_complete_events::retime_reload_complete_events_in_mod_path;
use crate::hkx_post::sanitize_ragdoll_contact_bones::sanitize_ragdoll_contact_bones_in_mod_path;
use crate::hkx_post::strip_source_game_events::strip_source_game_events_in_mod_path;
use crate::hkx_post::synthesize_weapon_animation_aliases::{
    synthesize_melee_animation_aliases_in_mod_path, synthesize_mt_animation_aliases_in_mod_path,
    synthesize_weapon_animation_aliases_in_mod_path,
};
use crate::hkx_post::wire_honeybeast_swarm_death::wire_honeybeast_swarm_death_in_mod_path;
use crate::hkx_post::declare::TreeSnapshot;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use regen_core::{JobKey, JobKind, JobRef};
use std::collections::BTreeMap;

pub struct PostprocessHavokAssetsPhase;

/// Fusion Framework adds these names to the game's own main graphs when it loads them.
fn write_graph_names(ctx: &PhaseCtx<'_>, names: &BTreeMap<String, GraphNames>) -> Result<(), PhaseError> {
    if names.is_empty() {
        return Ok(());
    }
    let failed = |error: &dyn std::fmt::Display| PhaseError::Internal(format!("graph names: {error}"));
    let directory = ctx.mod_path.join(crate::game::FUSION_FRAMEWORK_RUNTIME_DIR).join("GraphNames");
    std::fs::create_dir_all(&directory).map_err(|e| failed(&e))?;
    let bytes = serde_json::to_vec(names).map_err(|e| failed(&e))?;
    std::fs::write(directory.join(format!("{}.json", ctx.run.config.output_plugin_name)), bytes).map_err(|e| failed(&e))
}

impl Phase for PostprocessHavokAssetsPhase {
    fn name(&self) -> &'static str {
        "postprocess_havok_assets"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        // The passes change files under Meshes/ in place; the stage declares the net effect to the sink at the end.
        let data_root = ctx.mod_path.join("data");
        // A `postprocess_havok_assets:<step>` row; a step `a:b` hangs under `a`.
        let timing_row = |step: &str, seconds: f64, mut fields: Vec<(String, serde_json::Value)>| {
            let parent = step
                .rsplit_once(':')
                .map_or_else(|| self.name().to_string(), |(parent, _)| format!("{}:{parent}", self.name()));
            fields.push(("parent".into(), parent.into()));
            ctx.run.event_tx.timing(format!("{}:{step}", self.name()), seconds, fields);
        };
        let started = std::time::Instant::now();
        let before = TreeSnapshot::take(&data_root, &["Meshes"], &["meshes/precombined"]);
        timing_row("snapshot", started.elapsed().as_secs_f64(), Vec::new());

        let mut assets_written = 0u32;
        let mut warnings = 0u32;
        let mut records_dropped = 0u32;
        macro_rules! log_timing {
            ($name:expr, $started:expr, $changed:expr, $dropped:expr, $warnings:expr) => {
                timing_row($name, $started.elapsed().as_secs_f64(), vec![("changed".into(), $changed.into())]);
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                    phase: "postprocess_havok_assets",
                    level: LogLevel::Info,
                    message: format!(
                        "[havok_postprocess_timing] pass={} elapsed_ms={} changed={} dropped={} warnings={}",
                        $name,
                        $started.elapsed().as_millis(),
                        $changed,
                        $dropped,
                        $warnings,
                    ),
                });
            };
        }
        let source_behaviors = ctx.run.source == crate::game::Game::Fo76
            && ctx.run.target == crate::game::Game::Fo4
            && source_vfs::is_file(&ctx
                .mod_path
                .join(crate::fo76_behaviors::PLAN_PATH));
        let manifest_path = ctx.mod_path.join("debug/fo76_behaviors/assets.json");
        let mut generated_manifest: Option<serde_json::Value> = if source_behaviors {
            let started = std::time::Instant::now();
            let target = ctx.target_extracted_dir.ok_or_else(|| {
                PhaseError::Internal(
                    "FO76 behavior ports require the extracted FO4 project contracts".into(),
                )
            })?;
            let generation = crate::fo76_behaviors::recovery::build(ctx, target)?;
            write_graph_names(ctx, &generation.graph_names)?;
            let generated = generation.assets_written;
            assets_written += generated;
            log_timing!("fo76_behavior_generation", started, generated, 0, 0);
            for (stage, seconds) in &generation.stages {
                timing_row(&format!("fo76_behavior_generation:{stage}"), *seconds, Vec::new());
            }
            // Summed over the threads that ran each step, so they add up past the pass's wall time.
            for (step, seconds) in &generation.steps {
                let unit = vec![("unit".into(), "worker_seconds".into())];
                timing_row(&format!("fo76_behavior_generation:{step}"), *seconds, unit);
            }
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "postprocess_havok_assets",
                level: LogLevel::Info,
                message: format!(
                    "[fo76_behavior_generation_timing] {} parsed_inputs={} shared_input_cache_hits={} bone_order_cache_hits={}",
                    generation.timing_summary(),
                    generation.parsed_inputs,
                    generation.shared_input_cache_hits,
                    generation.bone_order_cache_hits,
                ),
            });
            Some(
                serde_json::from_slice(
                    &source_vfs::read(&manifest_path)
                        .map_err(|e| PhaseError::Internal(e.to_string()))?,
                )
                .map_err(|e| PhaseError::Internal(e.to_string()))?,
            )
        } else {
            None
        };

        // Order matters: normalize_spaced_asset_names goes first, since its final names feed everything that derives creature names or project references.
        let started = std::time::Instant::now();
        let r0 = normalize_spaced_asset_names_in_mod_path(ctx.mod_path)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "normalize_spaced_asset_names",
            started,
            r0.records_changed,
            0,
            r0.warnings.len()
        );
        assets_written += r0.records_changed;
        let mut generated_files = Vec::new();
        if let Some(manifest) = &mut generated_manifest {
            if let Some(files) = manifest["files"].as_array_mut() {
                for file in files {
                    if let Some(relative) = file.as_str() {
                        let relative =
                            normalized_reference(relative).unwrap_or_else(|| relative.to_owned());
                        *file = serde_json::Value::String(relative.clone());
                        generated_files.push(relative);
                    }
                }
            }
        }

        let started = std::time::Instant::now();
        let r1 = strip_source_game_events_in_mod_path(ctx.mod_path)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "strip_source_game_events",
            started,
            r1.records_changed,
            0,
            r1.warnings.len()
        );
        assets_written += r1.records_changed;

        let started = std::time::Instant::now();
        let r2 = inject_hitframe_events_in_mod_path(ctx.mod_path)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "inject_hitframe_events",
            started,
            r2.records_changed,
            0,
            r2.warnings.len()
        );
        assets_written += r2.records_changed;

        // Runs after HitFrame injection so its exit event can clamp against the full swing/hit family.
        let started = std::time::Instant::now();
        let r2b = inject_attack_stop_events_in_mod_path(ctx.mod_path)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "inject_attack_stop_events",
            started,
            r2b.records_changed,
            0,
            r2b.warnings.len()
        );
        assets_written += r2b.records_changed;

        let started = std::time::Instant::now();
        let r2c = inject_anim_object_loads_in_mod_path(ctx.mod_path)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!("inject_anim_object_loads", started, r2c.records_changed, 0, r2c.warnings.len());
        assets_written += r2c.records_changed;

        let started = std::time::Instant::now();
        let r3 = repair_weapon_charge_reference_frames_in_mod_path(ctx.mod_path)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "repair_weapon_charge_reference_frames",
            started,
            r3.records_changed,
            0,
            r3.warnings.len()
        );
        assets_written += r3.records_changed;

        let started = std::time::Instant::now();
        let reload_events = retime_reload_complete_events_in_mod_path(ctx.mod_path)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "retime_reload_complete_events",
            started,
            reload_events.records_changed,
            0,
            reload_events.warnings.len()
        );
        assets_written += reload_events.records_changed;

        // FO4 does not bounds-check contact indices before using the ragdoll's bone-to-body map.
        let started = std::time::Instant::now();
        let ragdoll_contacts = sanitize_ragdoll_contact_bones_in_mod_path(ctx.mod_path)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "sanitize_ragdoll_contact_bones",
            started,
            ragdoll_contacts.records_changed,
            0,
            ragdoll_contacts.warnings.len()
        );
        assets_written += ragdoll_contacts.records_changed;

        // Converted custom roots must expose the FO4 WeaponBehavior name contract before RACE subgraphs select the replacement graph.
        if !source_behaviors {
            let started = std::time::Instant::now();
            let weapon_contracts = normalize_weapon_behavior_contracts_in_mod_path(
                ctx.mod_path,
                ctx.target_extracted_dir,
            )
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
            log_timing!(
                "normalize_weapon_behavior_contracts",
                started,
                weapon_contracts.records_changed,
                0,
                weapon_contracts.warnings.len()
            );
            assets_written += weapon_contracts.records_changed;
        }

        // FO76 authors some creatures with in-place locomotion clips. FO4's graph-driven movement would derive zero translation
        // from them, so they would never leave idle.
        let started = std::time::Instant::now();
        let engine_driven = declare_engine_driven_locomotion_in_mod_path(ctx.mod_path)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "declare_engine_driven_locomotion",
            started,
            engine_driven.records_changed,
            0,
            engine_driven.warnings.len()
        );
        assets_written += engine_driven.records_changed;

        // Both run before InjectAnimationNames, which prunes orphan objects: the variable arrays must stay aligned and the
        // replaced FO76 death gates must be orphaned by then.
        let fo76_to_fo4 = ctx.run.source == crate::game::Game::Fo76
            && ctx.run.target == crate::game::Game::Fo4;
        if !fo76_to_fo4 {
            let started = std::time::Instant::now();
            let run_threshold = declare_run_threshold_in_mod_path(ctx.mod_path)
                .map_err(|e| PhaseError::Internal(e.to_string()))?;
            log_timing!(
                "declare_locomotion_run_threshold",
                started,
                run_threshold.records_changed,
                0,
                run_threshold.warnings.len()
            );
            assets_written += run_threshold.records_changed;
        }
        if fo76_to_fo4 {
            let started = std::time::Instant::now();
            let death_phase = normalize_creature_death_phase_in_mod_path(ctx.mod_path)
                .map_err(|e| PhaseError::Internal(e.to_string()))?;
            log_timing!(
                "normalize_creature_death_phase",
                started,
                death_phase.records_changed,
                0,
                death_phase.warnings.len()
            );
            assets_written += death_phase.records_changed;

            let started = std::time::Instant::now();
            let reload_pose = replace_reload_reference_pose_in_mod_path(ctx.mod_path)
                .map_err(|e| PhaseError::Internal(e.to_string()))?;
            log_timing!(
                "replace_reload_reference_pose",
                started,
                reload_pose.records_changed,
                0,
                reload_pose.warnings.len()
            );
            assets_written += reload_pose.records_changed;
        }

        // FO4's shared WeaponBehavior uses different ready/additive clip names than FO76's GunBehavior; alias them before asset-name injection.
        if !source_behaviors {
            let started = std::time::Instant::now();
            let weapon_animation_aliases = ctx
                .target_extracted_dir
                .map(|target| synthesize_weapon_animation_aliases_in_mod_path(ctx.mod_path, target))
                .transpose()
                .map_err(|e| PhaseError::Internal(e.to_string()))?;
            if let Some(report) = weapon_animation_aliases {
                log_timing!(
                    "synthesize_weapon_animation_aliases",
                    started,
                    report.records_changed,
                    0,
                    report.warnings.len()
                );
                assets_written += report.records_changed;
            }

            // FO4's shared MTBehavior expects lean-named movement clips; FO76 actor directories provide equivalent left/right clips.
            let started = std::time::Instant::now();
            let mt_animation_aliases = ctx
                .target_extracted_dir
                .map(|target| synthesize_mt_animation_aliases_in_mod_path(ctx.mod_path, target))
                .transpose()
                .map_err(|e| PhaseError::Internal(e.to_string()))?;
            if let Some(report) = mt_animation_aliases {
                log_timing!(
                    "synthesize_mt_animation_aliases",
                    started,
                    report.records_changed,
                    0,
                    report.warnings.len()
                );
                assets_written += report.records_changed;
            }

            // FO4's shared MeleeBehavior requests backward, sprinting and diagonal clip names that FO76 creature H2H folders omit.
            let started = std::time::Instant::now();
            let melee_animation_aliases = ctx
                .target_extracted_dir
                .map(|target| synthesize_melee_animation_aliases_in_mod_path(ctx.mod_path, target))
                .transpose()
                .map_err(|e| PhaseError::Internal(e.to_string()))?;
            if let Some(report) = melee_animation_aliases {
                log_timing!(
                    "synthesize_melee_animation_aliases",
                    started,
                    report.records_changed,
                    0,
                    report.warnings.len()
                );
                assets_written += report.records_changed;
            }
        }

        let started = std::time::Instant::now();
        let swarm_death = wire_honeybeast_swarm_death_in_mod_path(ctx.mod_path)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "wire_honeybeast_swarm_death",
            started,
            swarm_death.records_changed,
            0,
            swarm_death.warnings.len()
        );
        assets_written += swarm_death.records_changed;

        // Behavior graphs stop changing here; retain only names, not parsed graphs.
        let mut behavior_names = crate::hkx_post::postprocess_scan::BehaviorNamesCache::default();
        let started = std::time::Instant::now();
        let r4 = inject_animation_names_with_cache(ctx.mod_path, &mut behavior_names)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "inject_animation_names",
            started,
            r4.records_changed,
            0,
            r4.warnings.len()
        );
        assets_written += r4.records_changed;
        warnings += r4.warnings.len() as u32;

        // Declared after inject_animation_names, which prunes orphan objects and the trailing variant values this borrows a slot from.
        if !source_behaviors {
            let started = std::time::Instant::now();
            let character_properties =
                normalize_character_properties_in_mod_path(ctx.mod_path, ctx.target_extracted_dir)
                    .map_err(|e| PhaseError::Internal(e.to_string()))?;
            log_timing!(
                "normalize_character_properties",
                started,
                character_properties.records_changed,
                0,
                character_properties.warnings.len()
            );
            assets_written += character_properties.records_changed;
        }

        let preserved_files: Vec<_> = generated_files
            .iter()
            .map(|relative| ctx.mod_path.join("data/Meshes").join(relative))
            .collect();
        let started = std::time::Instant::now();
        let r5 = filter_unreferenced_behaviors_with_cache(ctx.mod_path, &preserved_files, &mut behavior_names)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "filter_unreferenced_behaviors",
            started,
            r5.records_changed,
            r5.records_dropped,
            r5.warnings.len()
        );
        records_dropped += r5.records_dropped;
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "postprocess_havok_assets",
            level: LogLevel::Info,
            message: format!("[havok_behavior_names] files={} cache_hits={}", behavior_names.files(), behavior_names.hits),
        });
        drop(behavior_names);

        let started = std::time::Instant::now();
        let r6 = fix_character_rig_path_in_mod_path(ctx.mod_path)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "fix_character_rig_path",
            started,
            r6.records_changed,
            0,
            r6.warnings.len()
        );
        assets_written += r6.records_changed;

        // .ssf and bonelodsetting.txt come from the source.
        let started = std::time::Instant::now();
        let r7 = copy_character_support_files_in_mod_path(ctx.mod_path, ctx.source_extracted_dir)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_timing!(
            "copy_character_support_files",
            started,
            r7.records_changed,
            0,
            r7.warnings.len()
        );
        assets_written += r7.records_changed;

        if let Some(manifest) = generated_manifest {
            for relative in &generated_files {
                let path = ctx.mod_path.join("data/Meshes").join(relative);
                if !source_vfs::is_file(&path) {
                    return Err(PhaseError::Internal(format!(
                        "Generated behavior asset missing after postprocessing: {}",
                        path.display()
                    )));
                }
            }
            std::fs::write(
                &manifest_path,
                serde_json::to_vec_pretty(&manifest)
                    .map_err(|e| PhaseError::Internal(e.to_string()))?,
            )
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        }

        let jobs_core = crate::phase::sounds::asset_jobs_core(ctx);
        let by = JobRef {
            kind: JobKind::HkxPass,
            key: JobKey::new(JobKind::HkxPass, self.name().as_bytes(), &[]),
        };
        let started = std::time::Instant::now();
        let declared = before
            .declare(&jobs_core.sink, by)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        timing_row(
            "declare",
            started.elapsed().as_secs_f64(),
            vec![("written".into(), declared.written.into()), ("removed".into(), declared.removed.len().into())],
        );
        regen_core::sink::remove_stored_receipts(ctx.mod_path, &declared.removed)
            .and_then(|()| regen_core::sink::store_receipts(ctx.mod_path, &jobs_core.sink.receipts()))
            .map_err(|e| PhaseError::Internal(format!("postprocess_havok_assets: receipt store: {e}")))?;

        Ok(PhaseReport {
            assets_written,
            warnings,
            records_dropped,
            ..PhaseReport::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::hkx_post::filter_unreferenced_behaviors::filter_unreferenced_behaviors_in_mod_path;
    use std::fs;

    #[test]
    fn all_five_also_walk_legacy_meshes_root() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_path = tmp.path();

        let behaviors = mod_path.join("meshes/Actors/Deathclaw/Behaviors");
        fs::create_dir_all(&behaviors).unwrap();
        fs::write(behaviors.join("ambushbehavior.hkx"), b"dummy").unwrap();

        let r4 = filter_unreferenced_behaviors_in_mod_path(mod_path).unwrap();
        assert_eq!(
            r4.records_dropped, 1,
            "legacy meshes/ root must also be walked"
        );
        assert!(!behaviors.join("ambushbehavior.hkx").exists());
    }
}
