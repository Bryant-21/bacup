use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::fixups::FixupConfig;
use crate::fixups::face::legacy_weapon_profiles::{
    LegacyWeaponProfile, LegacyWeaponProfileRegistration, discover_legacy_weapon_donor_profiles,
    legacy_weapon_donor, register_gun_fire_sounds, register_legacy_weapon_profiles_shared_race,
    weapon_perspective,
};
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode};
use crate::fixups::face::build_additive_race_record::SubgraphBlock;
use std::sync::{Arc, Mutex, OnceLock};
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use crate::game::Game;
use conv_anims::legacy_clip_ops::{repeat_fire_clip, slice_clip};
use rayon::prelude::*;

use super::weapon_events::{
    SOURCE_SPIN_START_EVENT, SOURCE_SPIN_STOP_EVENT, WeaponAnimationFields, WeaponAttackTiming,
    WeaponClipAction, WeaponClipCandidate, WeaponEventContract, WeaponPerspective, build_weapon_event_contract,
    decode_weapon_animation_fields, resolve_weapon_clip_candidate, source_weapon_clip_candidates,
};
use super::weapon_actor_graph::{ActorGraphClones, DonorGraphXml, TriggerRetime, VanillaClipDurations};
use super::weapon_retarget::{
    FNV_BONES, SourceBones, humanoid_bone_map, retarget_weapon_clip, target_reference_pose,
};

pub struct ConvertLegacyWeaponAnimationsPhase;

impl Phase for ConvertLegacyWeaponAnimationsPhase {
    fn name(&self) -> &'static str {
        "convert_legacy_weapon_animations"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        if !ctx.run.source.is_legacy_fallout() || ctx.run.target != Game::Fo4 {
            return Ok(PhaseReport::default());
        }
        ctx.check_cancel()?;
        let phase_started = std::time::Instant::now();
        let target_root = ctx.target_extracted_dir.ok_or_else(|| {
            PhaseError::BadParams(
                "legacy weapon animations require extracted Fallout 4 contracts".into(),
            )
        })?;
        let mut source_roots = vec![ctx.source_extracted_dir.to_path_buf()];
        source_roots.extend(ctx.run.config.additional_source_asset_roots.clone());
        let source_paths = source_weapon_paths(&source_roots).map_err(|error| PhaseError::Internal(error.to_string()))?;
        let prefix = ctx
            .params
            .get("mod_prefix")
            .and_then(|value| value.as_str())
            .unwrap_or(default_prefix(ctx.run.source));
        let config = FixupConfig {
            target_master_handle_ids: ctx.run.master_handle_ids.clone(),
            target_schema: Some(ctx.run.schema_target.clone()),
            source_schema: Some(ctx.run.schema_source.clone()),
            target_extracted_dir: Some(target_root.to_path_buf()),
            mod_path: Some(ctx.mod_path.to_path_buf()),
            ..Default::default()
        };
        let mut session =
            crate::session::open_session(ctx.run.target_handle_id, Some(ctx.run.source_handle_id))
                .map_err(|error| PhaseError::Internal(error.to_string()))?;
        let namespace = crate::run::base_asset_namespace_for_run(ctx.run);
        let state = ctx.run.mapper_state.as_mut().ok_or_else(|| {
            PhaseError::Internal(
                "legacy weapon animation phase requires retained mapper state".into(),
            )
        })?;
        let mut mapper = FormKeyMapper::from_state(state, &ctx.run.interner);
        let output_plugin = mapper.output_plugin_sym();
        let source_schema = ctx.run.schema_source.clone();
        let target_schema = ctx.run.schema_target.clone();
        let keys = session
            .source_form_keys_of_sig(SigCode(*b"WEAP"), mapper.interner)
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
        let sounds = sound_editor_id_map(
            &mut session,
            &mut mapper,
            &source_schema,
            &target_schema,
            &config,
        )?;
        let mut report = PhaseReport::default();
        let mut receipts = Vec::new();
        let mut registrations = Vec::new();
        // The report and archive take sets and graphs in this order, so a run's output is byte-identical.
        let mut staged = BTreeMap::<String, StagedActorSet>::new();
        let mut graph_wrappers = HashMap::<(String, String), String>::new();
        let mut graph_outputs = BTreeSet::new();
        let mut attack_timings = HashMap::new();
        let mut automatic_timings = HashMap::new();
        let mut ammo_units = HashMap::new();
        // A failed load falls back to stage_actor_set so the error stays per weapon.
        let rigs = [false, true].map(|first| load_legacy_rigs(&source_roots, target_root, first).ok());
        let parent = || ("parent".to_string(), json!(self.name()));
        let step = |name: &str, started: std::time::Instant, mut fields: Vec<(String, serde_json::Value)>| {
            let (group, _) = name.split_once(':').expect("step rows are named group:step");
            fields.push(("parent".to_string(), json!(format!("{}:{group}", self.name()))));
            ctx.run.event_tx.timing(format!("{}:{name}", self.name()), started.elapsed().as_secs_f64(), fields);
        };
        ctx.run.event_tx.timing(format!("{}:setup", self.name()), phase_started.elapsed().as_secs_f64(), vec![parent()]);
        let loop_started = std::time::Instant::now();
        let mut per_key = crate::phase::SecondsHistogram::default();
        let mut donor_profiles = HashMap::<FormKey, Result<Vec<SubgraphBlock>, ConversionError>>::new();
        let mut plans = Vec::<WeaponPlan>::new();
        let progress = crate::phase::progress::ProgressReporter::new(self.name(), keys.len() as u32, ctx.run.event_tx.clone());
        for source_key in keys {
            progress.inc(1);
            let _lap = per_key.lap();
            if ctx.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(PhaseError::Cancelled);
            }
            let Some(target_key) = mapper
                .lookup(source_key)
                .filter(|key| key.plugin == output_plugin)
            else {
                continue;
            };
            let source = session
                .source_record_decoded(&source_key, &source_schema, mapper.interner)
                .map_err(|error| PhaseError::Internal(error.to_string()))?;
            let eid = editor_id(&source, mapper.interner)
                .unwrap_or_else(|| format!("Weapon{:06X}", source_key.local));
            // A model-less weapon has nothing to animate; some also carry zero timings.
            let source_world = model_path(&source, b"MODL", mapper.interner);
            if source_world.as_deref().is_none_or(str::is_empty) {
                continue;
            }
            let source_script = source.fields.iter().find_map(|field| {
                if let (b"SCRI", FieldValue::FormKey(key)) = (&field.sig.0, &field.value) {
                    Some(json!({"form_key":key.format(mapper.interner),"local_id":key.local}))
                } else {
                    None
                }
            });
            let fields = match decode_weapon_animation_fields(&source, mapper.interner) {
                Ok(fields) if (1..=9).contains(&fields.animation_type) && !fields.throws_or_places() => fields,
                Ok(fields) => {
                    receipts.push(json!({"weapon":eid,"source_local":source_key.local,
                        "status":"unsupported_source_weapon_family","animation_fields":fields,
                        "reason":"source unarmed and thrown weapon behavior has not been ported"}));
                    report.warnings += 1;
                    continue;
                }
                Err(error) => {
                    receipts.push(json!({"weapon":eid,"status":"failed","reason":error}));
                    report.items_failed += 1;
                    continue;
                }
            };
            if source_script.is_some() && fields.ammo_use == 0 && fields.attack_animation == 255 {
                receipts.push(json!({"weapon":eid,"source_local":source_key.local,
                    "status":"unsupported_scripted_weapon",
                    "source_script":source_script,
                    "reason":"source scripted tool behavior requires a runtime adapter"}));
                report.warnings += 1;
                continue;
            }
            let target = session
                .record_decoded(&target_key, &target_schema, mapper.interner)
                .map_err(|error| PhaseError::Internal(error.to_string()))?;
            let source_first = source
                .fields
                .iter()
                .find_map(|field| match (&field.sig.0, &field.value) {
                    (b"WNAM", FieldValue::FormKey(key)) => Some(*key),
                    _ => None,
                })
                .and_then(|key| {
                    session
                        .source_record_decoded(&key, &source_schema, mapper.interner)
                        .ok()
                })
                .and_then(|record| model_path(&record, b"MODL", mapper.interner))
                .or_else(|| source_world.clone());
            let Some(copy_world) = model_path(&target, b"MODL", mapper.interner)
                .filter(|path| !path.is_empty())
                .map(|path| in_namespace(&path, &namespace))
            else {
                continue;
            };
            let copy_first = model_path(&target, b"MOD4", mapper.interner)
                .filter(|path| !path.is_empty())
                .map(|path| in_namespace(&path, &namespace))
                .unwrap_or_else(|| copy_world.clone());
            let model_root = format!(
                "Weapons/{}/{}_{:06X}",
                safe_name(prefix),
                safe_name(&eid),
                source_key.local
            );
            let world_model = format!("{model_root}/World.nif");
            let first_model = format!("{model_root}/FirstPerson.nif");
            let stat_model = |key: FormKey| {
                session.source_record_decoded(&key, &source_schema, mapper.interner).ok().and_then(|record| model_path(&record, b"MODL", mapper.interner))
            };
            let mod_variants: Vec<serde_json::Value> = mod_variant_models(&source, mapper.interner, stat_model)
                .into_iter()
                .filter_map(|(slot, variant)| {
                    let model = converted_sibling(source_world.as_deref()?, &copy_world, &variant)?;
                    Some(json!({"slot": slot, "source_model": variant, "model": model}))
                })
                .collect();
            let models = json!([
                {"perspective":"Third","source_model":source_world,"output_model":world_model,"copy_from_model":copy_world},
                {"perspective":"First","source_model":source_first,"output_model":first_model,"copy_from_model":copy_first},
            ]);
            let mut fields = fields;
            if is_zoom_tool(&target) {
                // attackright exists for every 1HP weapon; a source attack is never shown or fired.
                fields.non_firing = true;
                fields.automatic = false;
                fields.attack_animation = 32;
            }
            let set = (|| -> Result<_, ConversionError> {
                let donor_key = legacy_weapon_donor(
                    fields.animation_type,
                    fields.attack_animation,
                    fields.per_round_reload,
                    mapper.interner,
                )
                .ok_or(ConversionError::InvalidData("source weapon has no matching FO4 graph topology".into()))?;
                let donors = donor_profiles
                    .entry(donor_key)
                    .or_insert_with(|| {
                        discover_legacy_weapon_donor_profiles(&mut session, &mut mapper, &config, donor_key)
                            .map_err(ConversionError::external)
                    })
                    .clone()?;
                if !donors
                    .iter()
                    .any(|donor| weapon_perspective(donor) == Some(0))
                    || !donors
                        .iter()
                        .any(|donor| weapon_perspective(donor) == Some(1))
                {
                    return Err(ConversionError::InvalidData("weapon animation donor lacks one of the two perspectives".into()));
                }
                let set_fields = animation_set_fields(&fields);
                let fingerprint =
                    blake3::hash(&serde_json::to_vec(&set_fields).map_err(ConversionError::external)?)
                        .to_hex()
                        .to_string();
                Ok(WeaponSetChoice { donor_key, donors, set_fields, set_key: fingerprint })
            })();
            // Filled in pass 3, so receipts keep key order.
            receipts.push(serde_json::Value::Null);
            plans.push(WeaponPlan {
                receipt_index: receipts.len() - 1,
                source_key,
                target_key,
                target,
                eid,
                fields,
                source_script,
                models,
                mod_variants,
                world_model,
                first_model,
                set,
            });
        }
        step("loop:plan", loop_started, Vec::new());
        let stage_started = std::time::Instant::now();
        // Pass 2 (parallel): each set staged once, from its first weapon's donor folders and every donor graph its weapons name.
        let meshes_root = ctx.mod_path.join("data/meshes");
        let removed = remove_earlier_set_outputs(&meshes_root).map_err(|error| PhaseError::Internal(error.to_string()))?;
        if removed != 0 {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Info,
                message: format!("legacy weapon animations: removed {removed} set folder(s) and graph(s) of an earlier run"),
            });
        }
        let mut set_index = HashMap::<String, usize>::new();
        let mut requests = Vec::<WeaponSetRequest>::new();
        for plan in &plans {
            let Ok(choice) = &plan.set else { continue };
            let index = *set_index.entry(choice.set_key.clone()).or_insert_with(|| {
                let family = type_folder(game_prefix(prefix), choice.set_fields.animation_type);
                requests.push(WeaponSetRequest {
                    set_id: format!("{family}_{}", safe_name(&plan.eid)),
                    family,
                    fields: choice.set_fields.clone(),
                    donor_paths: [false, true].map(|first| player_donor_paths(&choice.donors, first, mapper.interner)),
                    graphs: Default::default(),
                    sight_model: plan.models.as_array().and_then(|models| {
                        models.iter().find(|model| model["perspective"] == "First")?["source_model"].as_str().map(str::to_string)
                    }),
                });
                requests.len() - 1
            });
            for first in [false, true] {
                for donor in choice.donors.iter().filter(|donor| weapon_perspective(donor) == Some(first as u16)) {
                    let Some(graph) = mapper.interner.resolve(donor.behaviour_graph) else { continue };
                    let graphs = &mut requests[index].graphs[first as usize];
                    if !graphs.iter().any(|known| known == graph) {
                        graphs.push(graph.to_string());
                    }
                }
            }
        }
        let tracks = VanillaTracks::default();
        let clip_lengths = VanillaClipDurations::default();
        let graph_xml = DonorGraphXml::default();
        let cancel = ctx.cancel;
        let set_progress = crate::phase::progress::ProgressReporter::new(self.name(), requests.len() as u32, ctx.run.event_tx.clone());
        let mut families = Vec::<Vec<usize>>::new();
        let mut family_index = HashMap::<&str, usize>::new();
        for (index, request) in requests.iter().enumerate() {
            let family = *family_index.entry(&request.family).or_insert_with(|| {
                families.push(Vec::new());
                families.len() - 1
            });
            families[family].push(index);
        }
        let staged_families = crate::worker_pool::install(ctx.run.config.conversion_workers, || {
            families
                .par_iter()
                .map(|members| {
                    let members = members.iter().map(|&index| &requests[index]).collect::<Vec<_>>();
                    let staged = (!cancel.load(std::sync::atomic::Ordering::Relaxed)).then(|| {
                        stage_weapon_family(
                            &members, &source_roots, &source_paths, target_root, &meshes_root, &sounds, &rigs, &tracks, &clip_lengths,
                            &graph_xml,
                        )
                    });
                    set_progress.inc(members.len() as u32);
                    staged
                })
                .collect::<Vec<_>>()
        })
        .map_err(|error| PhaseError::Internal(format!("rayon pool: {error}")))?;
        let Some(staged_families) = staged_families.into_iter().collect::<Option<Vec<_>>>() else {
            return Err(PhaseError::Cancelled);
        };
        let mut staged_sets = std::iter::repeat_with(|| None).take(requests.len()).collect::<Vec<Option<StagedWeaponSet>>>();
        for (members, sets) in families.iter().zip(staged_families) {
            for (&index, set) in members.iter().zip(sets) {
                staged_sets[index] = Some(set);
            }
        }
        let staged_sets = staged_sets.into_iter().map(|set| set.expect("every set belongs to one family")).collect::<Vec<_>>();
        drop((tracks, graph_xml));
        step("loop:stage_sets", stage_started, vec![("sets".to_string(), json!(staged_sets.len()))]);
        let apply_started = std::time::Instant::now();
        let mut sight_zooms = BTreeMap::<[i32; 3], (FormKey, Record)>::new();
        for plan in plans {
            let WeaponPlan {
                receipt_index, source_key, target_key, mut target, eid, fields, source_script, models,
                mod_variants, world_model, first_model, set,
            } = plan;
            let result = (|| -> Result<_, ConversionError> {
                let WeaponSetChoice { donor_key, donors, set_key, .. } = set?;
                let set_id = requests[set_index[&set_key]].set_id.clone();
                let staged_set = &staged_sets[set_index[&set_key]];
                let mut profiles = Vec::new();
                let mut attack_timing = None;
                let mut automatic_timing = None;
                for perspective in [WeaponPerspective::Third, WeaponPerspective::First] {
                    let first = perspective == WeaponPerspective::First;
                    let key = format!("{set_id}_{}", if first { "1P" } else { "3P" });
                    if !staged.contains_key(&key) {
                        let actor = staged_set.actors[first as usize].clone()?;
                        report.assets_written += staged_set.written[first as usize];
                        staged.insert(key.clone(), actor);
                    }
                    let actor = &staged[&key];
                    if !first {
                        attack_timing = weapon_attack_timing(actor.attack_timing.clone(), &fields);
                        automatic_timing = actor.automatic_timing.clone();
                    } else if let (Some(timing), Some(own)) = (attack_timing.as_mut(), weapon_attack_timing(actor.attack_timing.clone(), &fields)) {
                        // Each graph leaves its attack state by its own set's refire; AttackDelay is one value for both.
                        timing.attack_delay_seconds = timing.attack_delay_seconds.max(own.attack_delay_seconds);
                    }
                    for donor in donors
                        .iter()
                        .filter(|donor| weapon_perspective(donor) == Some(first as u16))
                    {
                        let donor_graph = mapper
                            .interner
                            .resolve(donor.behaviour_graph)
                            .ok_or(ConversionError::InvalidData("unresolved donor graph".into()))?;
                        let cache_key = (key.clone(), donor_graph.to_string());
                        if !graph_wrappers.contains_key(&cache_key) {
                            let (wrapper_path, assets) = staged_set.graphs[first as usize][donor_graph].clone()?;
                            for path in assets {
                                if graph_outputs.insert(path) {
                                    report.assets_written += 1;
                                }
                            }
                            graph_wrappers.insert(cache_key.clone(), wrapper_path);
                        }
                        let custom_graph = &graph_wrappers[&cache_key];
                        profiles.push(LegacyWeaponProfile {
                            donor: donor.clone(),
                            custom_graph_path: custom_graph.replace('/', "\\"),
                            custom_animation_folders: staged_set.folders[first as usize].iter().map(|folder| folder.replace('/', "\\")).collect(),
                            emitted_clip_paths: actor.clips.clone(),
                        });
                    }
                }
                let aimed = &staged[&format!("{set_id}_1P")];
                let sight_offset = aimed.sighted_hold.zip(aimed.receipt["weapon_scale"].as_f64()).and_then(|(held, scale)| {
                    let model = models.as_array()?.iter().find(|model| model["perspective"] == "First")?["source_model"].as_str()?;
                    sight_camera_offset(&held, &source_weapon_points(&source_roots, model, scale as f32).ok()?)
                });
                Ok((profiles, set_id, attack_timing, automatic_timing, donor_key, sight_offset))
            })();
            match result {
                Ok((profiles, set_id, attack_timing, automatic_timing, donor_weapon, sight_offset)) => {
                    ammo_units.insert(target_key, fields.ammo_use);
                    if let Some(timing) = attack_timing {
                        attack_timings.insert(target_key, timing);
                    }
                    if let Some(timing) = automatic_timing {
                        automatic_timings.insert(target_key, timing);
                    }
                    set_model_path(&mut target, b"MODL", &world_model, mapper.interner);
                    set_model_path(&mut target, b"MOD4", &first_model, mapper.interner);
                    let sight_zoom = match sight_offset {
                        Some(offset) => set_sight_zoom(&mut target, offset, &format!("{}_ZM_{}", safe_name(prefix), safe_name(&eid)), &mut sight_zooms, &mut mapper)
                            .map_err(|error| PhaseError::Internal(error.to_string()))?,
                        None => None,
                    };
                    session
                        .replace_record_contents(target, &target_schema, mapper.interner)
                        .map_err(|error| PhaseError::Internal(error.to_string()))?;
                    registrations.push(LegacyWeaponProfileRegistration {
                        source_weapon: source_key,
                        target_weapon: target_key,
                        donor_weapon,
                        editor_id: format!(
                            "{}_{}_{:06X}",
                            safe_name(prefix),
                            safe_name(&eid),
                            source_key.local
                        ),
                        profiles,
                        // The keyword keeps the author prefix the folders drop.
                        animation_set: Some(format!("{}{set_id}", prefix.strip_suffix(game_prefix(prefix)).unwrap_or_default())),
                    });
                    receipts[receipt_index] =
                        json!({"weapon":eid,"source_local":source_key.local,"actor_set":set_id,
                        "status":"staged","scope":"actor_animations","functionality_certified":false,
                        "ammo_consumption":{"source_units_per_shot":fields.ammo_use,
                            "runtime_adapter":(fields.ammo_use > 1).then_some("LegacyWeaponAmmo")},
                        "source_script":source_script,"animation_fields":fields,"models":models,
                        "mod_variants":mod_variants,"sight_camera_offset":sight_offset,"sight_zoom":sight_zoom});
                }
                // A clip the source never shipped, or a loop clip on a single-shot weapon (no fire point), leaves the weapon on its donor animations.
                Err(ConversionError::Missing(reason) | ConversionError::InvalidData(reason))
                    if reason.starts_with("required source weapon KF is missing")
                        || reason == "nonautomatic attack clip has no source Hit or Fire key" =>
                {
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: self.name(),
                        level: LogLevel::Warn,
                        message: format!("legacy weapon animations [{eid}]: {reason}"),
                    });
                    receipts[receipt_index] = json!({"weapon":eid,"source_local":source_key.local,
                        "status":"source_animation_missing","reason":reason});
                    report.warnings += 1;
                }
                Err(error) => {
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: self.name(),
                        level: LogLevel::Warn,
                        message: format!("legacy weapon animations [{eid}]: {error}"),
                    });
                    receipts[receipt_index] = json!({"weapon":eid,"status":"failed","reason":error});
                    report.items_failed += 1;
                    report.warnings += 1;
                }
            }
        }
        for (_, zoom) in sight_zooms.into_values() {
            session.add_record(zoom, &target_schema, mapper.interner).map_err(|error| PhaseError::Internal(error.to_string()))?;
            report.records_added += 1;
        }
        step("loop:apply", apply_started, Vec::new());
        let mut fields = vec![parent()];
        fields.extend(per_key.fields());
        ctx.run.event_tx.timing(format!("{}:loop", self.name()), loop_started.elapsed().as_secs_f64(), fields);
        let tail_started = std::time::Instant::now();
        // Normalize before registering, so a weapon whose stats can't be rebased is blocked alone.
        let mut normalized = Vec::with_capacity(registrations.len());
        for registration in registrations {
            let mut weapon = session
                .record_decoded(&registration.target_weapon, &target_schema, mapper.interner)
                .map_err(|error| PhaseError::Internal(error.to_string()))?;
            match normalize_baked_weapon_stats(
                &mut weapon,
                mapper.interner,
                attack_timings.get(&registration.target_weapon),
                automatic_timings.get(&registration.target_weapon),
            ) {
                Ok(()) => {
                    session
                        .replace_record_contents(weapon, &target_schema, mapper.interner)
                        .map_err(|error| PhaseError::Internal(error.to_string()))?;
                    normalized.push(registration);
                }
                Err(error) => {
                    let reason = format!("baked weapon stats: {error}");
                    if let Some(receipt) = receipts.iter_mut().find(|receipt| {
                        receipt["source_local"] == registration.source_weapon.local
                            && receipt["status"] == "staged"
                    }) {
                        receipt["status"] = json!("blocked");
                        receipt["reason"] = json!(reason);
                    }
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: self.name(),
                        level: LogLevel::Warn,
                        message: format!(
                            "legacy weapon animations [{}]: blocked, {reason}",
                            registration.editor_id
                        ),
                    });
                    report.warnings += 1;
                }
            }
        }
        let registrations = normalized;
        step("tail:normalize_stats", tail_started, vec![("weapons".to_string(), json!(registrations.len()))]);
        let register_started = std::time::Instant::now();
        let registered = register_legacy_weapon_profiles_shared_race(
            &mut session,
            &mut mapper,
            &config,
            &ctx.mod_path.join("data/meshes"),
            &registrations,
            &format!("{}_WeaponHumanRaceAdditive", safe_name(prefix)),
        )
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
        report.records_added += registered.records_added;
        report.records_changed += registered.records_changed;
        report.warnings += registered.warnings.len() as u32;
        report.items_failed += registered.warnings.len() as u32;
        step("tail:register_profiles", register_started, vec![("records_added".to_string(), json!(registered.records_added))]);
        let fire_sounds_started = std::time::Instant::now();
        let fire_sounds = register_gun_fire_sounds(
            &mut session,
            &mut mapper,
            &safe_name(prefix),
            registrations.iter().map(|registration| registration.target_weapon),
        )
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
        report.records_added += fire_sounds.records_added;
        report.records_changed += fire_sounds.records_changed;
        step("tail:fire_sounds", fire_sounds_started, vec![("records_added".to_string(), json!(fire_sounds.records_added))]);
        let manifest_started = std::time::Instant::now();
        let profile_warnings = registered
            .warnings
            .iter()
            .filter_map(|warning| mapper.interner.resolve(*warning))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let ammo_catalog = legacy_ammo_catalog(
            ctx.run.source,
            registrations
                .iter()
                .map(|item| (item.target_weapon, ammo_units[&item.target_weapon])),
            mapper.interner,
        );
        let output_plugin_name = mapper
            .interner
            .resolve(output_plugin)
            .ok_or_else(|| PhaseError::Internal("unresolved legacy weapon output plugin".into()))?
            .to_owned();
        if output_plugin_name.is_empty()
            || output_plugin_name.contains(['/', '\\', ':'])
            || matches!(output_plugin_name.as_str(), "." | "..")
        {
            return Err(PhaseError::Internal(
                "legacy weapon output plugin must be a file name".into(),
            ));
        }
        drop(session);
        drop(mapper);
        let still_locomotion: usize = staged
            .values()
            .map(|set| set.receipt["still_locomotion"].as_array().map_or(0, Vec::len))
            .sum();
        if still_locomotion != 0 {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Warn,
                message: format!("legacy weapon animations: {still_locomotion} 1P walk/run clips hold a still pose"),
            });
            report.warnings += 1;
        }
        let manifest = ctx.mod_path.join("debug/fnv_weapon_animations.json");
        write_asset(
            &manifest,
            &serde_json::to_vec_pretty(&json!({"weapons":receipts,
                "records_changed":report.records_changed,"items_failed":report.items_failed,
                "profile_warnings":profile_warnings,"still_1p_locomotion_clips":still_locomotion,
                "actor_sets":staged.values().map(|set| &set.receipt).collect::<Vec<_>>()
            }))
            .map_err(|error| PhaseError::Internal(error.to_string()))?,
        )
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
        if report.items_failed != 0 {
            return Err(PhaseError::Internal(format!(
                "{} legacy weapon animation profiles failed; inspect {}",
                report.items_failed,
                manifest.display(),
            )));
        }
        write_asset(
            &ctx.mod_path
                .join(crate::game::LEGENDS_RUNTIME_DIR).join("LegacyWeaponAmmo")
                .join(format!("{output_plugin_name}.json")),
            &serde_json::to_vec_pretty(&ammo_catalog)
                .map_err(|error| PhaseError::Internal(error.to_string()))?,
        )
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
        report.assets_written += 1;
        step("tail:manifest", manifest_started, Vec::new());
        if let Some(sink) = &ctx.run.output_sink {
            let archive_started = std::time::Instant::now();
            let mut seen = HashSet::new();
            let mut files = Vec::new();
            for graph in graph_outputs {
                let relative = format!("meshes/{}", graph.replace('\\', "/"));
                if seen.insert(relative.clone()) {
                    files.push(relative);
                }
            }
            for registration in registrations {
                for profile in registration.profiles {
                    for mesh in
                        std::iter::once(profile.custom_graph_path).chain(profile.emitted_clip_paths)
                    {
                        let relative = format!("meshes/{}", mesh.replace('\\', "/"));
                        if seen.insert(relative.clone()) {
                            files.push(relative);
                        }
                    }
                }
            }
            let data = ctx.mod_path.join("data");
            let absolute: Vec<PathBuf> = files.iter().map(|relative| data.join(relative)).collect();
            let batch: Vec<(&str, &Path)> =
                files.iter().map(String::as_str).zip(absolute.iter().map(PathBuf::as_path)).collect();
            crate::worker_pool::install(ctx.run.config.conversion_workers, || sink.add_existing_files(&batch))
                .map_err(|error| PhaseError::Internal(format!("rayon pool: {error}")))?
                .map_err(|error| PhaseError::Internal(error.to_string()))?;
            // Not `:sink`: the timing report reads that suffix as a wait summed over workers.
            step("tail:archive", archive_started, vec![("files".to_string(), json!(files.len()))]);
        }
        ctx.run.event_tx.timing(format!("{}:tail", self.name()), tail_started.elapsed().as_secs_f64(), vec![parent()]);
        Ok(report)
    }
}

fn legacy_ammo_catalog(
    source: Game,
    profiles: impl IntoIterator<Item = (conv_legacy_model::ids::FormKey, u8)>,
    interner: &StringInterner,
) -> serde_json::Value {
    json!({"version":1,"source_game":source.as_str(),"weapons":profiles.into_iter()
        .filter(|(_, units)| *units > 1)
        .map(|(weapon, units)| json!({"weapon":format!("{:06X}:{}", weapon.local,
            interner.resolve(weapon.plugin).expect("weapon plugin must be interned in the conversion run")),
            "units_per_shot":units}))
        .collect::<Vec<_>>()})
}

struct WeaponSetChoice {
    donor_key: FormKey,
    donors: Vec<SubgraphBlock>,
    set_fields: WeaponAnimationFields,
    set_key: String,
}

struct WeaponPlan {
    receipt_index: usize,
    source_key: FormKey,
    target_key: FormKey,
    target: Record,
    eid: String,
    fields: WeaponAnimationFields,
    source_script: Option<serde_json::Value>,
    models: serde_json::Value,
    mod_variants: Vec<serde_json::Value>,
    world_model: String,
    first_model: String,
    set: Result<WeaponSetChoice, ConversionError>,
}

/// Indexed by perspective (`first as usize`).
struct WeaponSetRequest {
    set_id: String,
    family: String,
    fields: WeaponAnimationFields,
    donor_paths: [Vec<String>; 2],
    graphs: [Vec<String>; 2],
    sight_model: Option<String>,
}

/// (wrapper path, every graph asset written) of one donor graph.
pub(super) type StagedGraph = Result<(String, Vec<String>), ConversionError>;

struct StagedWeaponSet {
    actors: [Result<StagedActorSet, ConversionError>; 2],
    graphs: [HashMap<String, StagedGraph>; 2],
    /// The SAPT folders the actor's clips are in, self first.
    folders: [Vec<String>; 2],
    /// Clip files this set wrote; a family's shared clip counts once, for the first set that plays it.
    written: [u32; 2],
}

/// Memo shared by one family's sets: converted source clips by their inputs, encoded files by (file name, clip content).
#[derive(Default)]
pub(super) struct FamilyClips {
    prepared: Memo<PreparedKey, (WeaponEventContract, super::AnimationClip, Vec<String>)>,
    encoded: Memo<(String, blake3::Hash), Arc<Vec<u8>>>,
}

type Memo<K, V> = Mutex<HashMap<K, Arc<OnceLock<Result<V, ConversionError>>>>>;

/// Source KF, action, `family_fields` as JSON, and the rest of what the clip's conversion reads: playback speed,
/// the event contract's speed and, for an attack, its fire rate.
type PreparedKey = (String, WeaponClipAction, String, [u64; 5]);

fn memoized<K: Eq + std::hash::Hash, V: Clone>(
    memo: &Memo<K, V>,
    key: K,
    init: impl FnOnce() -> Result<V, ConversionError>,
) -> Result<V, ConversionError> {
    let cell = memo.lock().expect("family clip memo poisoned").entry(key).or_default().clone();
    cell.get_or_init(init).clone()
}

fn prepared_key(fields: &WeaponAnimationFields, candidate: &WeaponClipCandidate) -> PreparedKey {
    let attack = candidate.action.is_attack() || candidate.action.is_melee_attack();
    let rate = |value: f64| if attack { value.to_bits() } else { 0 };
    (
        candidate.source_path.clone(),
        candidate.action,
        serde_json::to_string(&family_fields(fields)).expect("weapon fields serialize"),
        [
            candidate.playback_speed.to_bits(),
            fields.animation_multiplier.to_bits(),
            rate(fields.attack_multiplier),
            rate(fields.fire_rate),
            rate(fields.attack_shots_sec),
        ],
    )
}

fn clip_digest(clip: &super::AnimationClip) -> blake3::Hash {
    let mut hasher = blake3::Hasher::new();
    let text = |hasher: &mut blake3::Hasher, value: &str| {
        hasher.update(&(value.len() as u64).to_le_bytes());
        hasher.update(value.as_bytes());
    };
    let keys = |hasher: &mut blake3::Hasher, keys: &[super::AnimationKeyframe]| {
        hasher.update(&(keys.len() as u64).to_le_bytes());
        for key in keys {
            hasher.update(&key.time.to_le_bytes());
            hasher.update(&(key.value.len() as u64).to_le_bytes());
            for value in &key.value {
                hasher.update(&value.to_le_bytes());
            }
            hasher.update(&[key.interpolation as u8]);
        }
    };
    text(&mut hasher, &clip.name);
    for value in [clip.source_start_time, clip.source_stop_time, clip.duration, clip.frequency] {
        hasher.update(&value.to_le_bytes());
    }
    text(&mut hasher, &clip.cycle_type);
    text(&mut hasher, &clip.accum_root);
    hasher.update(&(clip.channels.len() as u64).to_le_bytes());
    for channel in &clip.channels {
        text(&mut hasher, &channel.bone_name);
        keys(&mut hasher, &channel.rotations);
        keys(&mut hasher, &channel.translations);
        keys(&mut hasher, &channel.scales);
    }
    hasher.update(&(clip.float_channels.len() as u64).to_le_bytes());
    for channel in &clip.float_channels {
        text(&mut hasher, &channel.slot_name);
        text(&mut hasher, &channel.target_name);
        keys(&mut hasher, &channel.keyframes);
    }
    for list in [&clip.controller_types, &clip.interpolator_types, &clip.warnings] {
        hasher.update(&(list.len() as u64).to_le_bytes());
        for value in list {
            text(&mut hasher, value);
        }
    }
    hasher.update(&(clip.events.len() as u64).to_le_bytes());
    for event in &clip.events {
        hasher.update(&event.time.to_le_bytes());
        hasher.update(&event.source_time.to_le_bytes());
        text(&mut hasher, &event.text);
    }
    hasher.update(&clip.actor_accumulator_track.map_or(u64::MAX, |track| track as u64).to_le_bytes());
    hasher.finalize()
}

/// Weapons whose clips are chosen alike: the set fields less the speeds and rates that only retime them.
fn family_fields(set: &WeaponAnimationFields) -> WeaponAnimationFields {
    WeaponAnimationFields {
        animation_multiplier: 1.0,
        attack_multiplier: 1.0,
        fire_rate: 0.0,
        attack_shots_sec: 0.0,
        ..set.clone()
    }
}

/// FNV and FO3 install side by side, so each names its files for its own game; a shared name lets the later archive replace the other's.
fn default_prefix(source: Game) -> &'static str {
    if source == Game::Fo3 { "B21_FO3" } else { "B21_FNV" }
}

/// `B21_FNV` -> `FNV`: the folders name the source game, not the author.
fn game_prefix(prefix: &str) -> &str {
    prefix.split_once('_').map_or(prefix, |(_, game)| game)
}

/// The family folder of a source weapon type, in the GECK's terms; a set's own folder adds its first weapon.
fn type_folder(prefix: &str, animation_type: u32) -> String {
    let kind = match animation_type {
        1 => "OneHandMelee".to_string(),
        2 => "TwoHandMelee".to_string(),
        3 => "Pistol".to_string(),
        4 => "EnergyPistol".to_string(),
        5 => "Rifle".to_string(),
        6 => "AutomaticRifle".to_string(),
        7 => "EnergyRifle".to_string(),
        8 => "TwoHandHandle".to_string(),
        9 => "Launcher".to_string(),
        other => format!("Type{other}"),
    };
    format!("{}_{kind}", safe_name(prefix))
}

struct ClipPlacement {
    /// Planned path (under the set's own folder) -> the path the clip is played from.
    moved: HashMap<String, String>,
    folders: Vec<String>,
    /// (path, file name, content) of each file this set writes.
    writes: Vec<(String, String, blake3::Hash)>,
}

/// A file every set has goes once to the family's `shared_folder`, in the content most sets agree on (the first on a tie).
/// A set keeps its other clips in its own folder, ahead of the shared one in its SAPT chain, so the shared folder never answers for a clip a set lacks.
fn place_family_clips(sets: &[Option<(&str, &[(String, blake3::Hash)])>], shared_folder: &str) -> Vec<Option<ClipPlacement>> {
    let name_of = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
    let names = |clips: &[(String, blake3::Hash)]| clips.iter().map(|(path, _)| name_of(path)).collect::<BTreeSet<_>>();
    // A set staged without the family (no clips listed) wrote its own files and shares nothing.
    let common = sets
        .iter()
        .flatten()
        .filter(|(_, clips)| !clips.is_empty())
        .map(|(_, clips)| names(clips))
        .reduce(|left, right| left.intersection(&right).cloned().collect())
        .unwrap_or_default();
    let mut seen = HashMap::<String, Vec<(blake3::Hash, usize)>>::new();
    for (_, clips) in sets.iter().flatten() {
        for (path, hash) in clips.iter().filter(|(path, _)| common.contains(&name_of(path))) {
            let contents = seen.entry(name_of(path)).or_default();
            match contents.iter_mut().find(|(known, _)| known == hash) {
                Some((_, count)) => *count += 1,
                None => contents.push((*hash, 1)),
            }
        }
    }
    let shared: HashMap<String, blake3::Hash> = seen
        .into_iter()
        .map(|(name, contents)| {
            let most = contents.iter().map(|(_, count)| *count).max().unwrap_or(0);
            (name, contents.into_iter().find(|(_, count)| *count == most).map(|(hash, _)| hash).expect("a counted file"))
        })
        .collect();
    let mut claimed = HashSet::new();
    sets.iter()
        .map(|set| {
            let (own, clips) = (*set)?;
            let (mut moved, mut writes) = (HashMap::new(), Vec::new());
            let (mut uses_own, mut uses_shared) = (false, false);
            for (path, hash) in clips {
                let name = name_of(path);
                let path_used = if shared.get(&name) == Some(hash) {
                    uses_shared = true;
                    format!("{shared_folder}/{name}")
                } else {
                    uses_own = true;
                    path.clone()
                };
                if path_used == *path || claimed.insert(path_used.clone()) {
                    writes.push((path_used.clone(), name, *hash));
                }
                moved.insert(path.clone(), path_used);
            }
            let folders = [(uses_own || !uses_shared).then(|| own.to_string()), uses_shared.then(|| shared_folder.to_string())];
            Some(ClipPlacement { moved, folders: folders.into_iter().flatten().collect(), writes })
        })
        .collect()
}


/// The player's block (fewest extra actor keywords, not injured): the camera and rest pose follow the player, not the NPC chain.
pub(super) fn player_donor_paths(donors: &[SubgraphBlock], first: bool, interner: &StringInterner) -> Vec<String> {
    donors
        .iter()
        .filter(|donor| weapon_perspective(donor) == Some(first as u16))
        .map(|donor| {
            let paths = donor.paths.iter().filter_map(|path| interner.resolve(*path).map(str::to_string));
            (paths.collect::<Vec<_>>(), donor.subgraph_keywords.len())
        })
        .min_by_key(|(paths, keywords)| (!paths.iter().any(|path| path.ends_with("\\Player")), *keywords))
        .map(|(paths, _)| paths)
        .unwrap_or_default()
}

/// Both perspectives of one family's sets and donor graphs. Every path written is the family's or a set's own, so families stage in parallel.
#[allow(clippy::too_many_arguments)]
fn stage_weapon_family(
    members: &[&WeaponSetRequest],
    source_roots: &[PathBuf],
    source_paths: &[String],
    target_root: &Path,
    meshes_root: &Path,
    sounds: &HashMap<String, String>,
    rigs: &[Option<LegacyRigs>; 2],
    tracks: &VanillaTracks,
    clip_lengths: &VanillaClipDurations,
    graph_xml: &DonorGraphXml,
) -> Vec<StagedWeaponSet> {
    let stage = |first: bool| {
        let perspective = if first { WeaponPerspective::First } else { WeaponPerspective::Third };
        let suffix = if first { "1P" } else { "3P" };
        let clips = FamilyClips::default();
        let actors = members
            .par_iter()
            .map(|request| {
                let key = format!("{}_{suffix}", request.set_id);
                let donor_paths = &request.donor_paths[first as usize];
                match &rigs[first as usize] {
                    Some(rigs) => stage_actor_set_with_rigs(
                        &request.fields, perspective, &key, source_roots, source_paths, target_root, meshes_root, sounds,
                        donor_paths, rigs, tracks, Some(&clips), request.sight_model.as_deref(),
                    ),
                    None => stage_actor_set(
                        &request.fields, perspective, &key, source_roots, source_paths, target_root, meshes_root, sounds,
                        donor_paths,
                    )
                    .map(|actor| (actor, Vec::new())),
                }
            })
            .collect::<Vec<_>>();
        let actor_root = if first { "Actors/Character/_1stPerson" } else { "Actors/Character" };
        let shared_folder = format!("{actor_root}/Animations/{}", members[0].family);
        let placements = place_family_clips(
            &actors
                .iter()
                .map(|actor| actor.as_ref().ok().map(|(actor, encoded)| (actor.folder.as_str(), encoded.as_slice())))
                .collect::<Vec<_>>(),
            &shared_folder,
        );
        actors
            .into_par_iter()
            .zip(placements)
            .zip(members)
            .map(|((actor, placement), request)| {
                let key = format!("{}_{suffix}", request.set_id);
                let placed = actor.and_then(|(mut actor, _)| {
                    let placement = placement.expect("a staged set is placed");
                    for (path, name, hash) in &placement.writes {
                        let bytes = clips.encoded.lock().expect("family clip memo poisoned")[&(name.clone(), *hash)]
                            .get()
                            .cloned()
                            .expect("a placed clip was encoded")?;
                        write_asset(&meshes_root.join(path), &bytes)?;
                    }
                    let moved = |path: &String| placement.moved.get(path).cloned().unwrap_or_else(|| path.clone());
                    actor.clips = actor.clips.iter().map(moved).collect();
                    actor.clips.sort();
                    actor.clips.dedup();
                    actor.clip_durations = actor.clip_durations.iter().map(|(path, seconds)| (moved(path), *seconds)).collect();
                    Ok((actor, placement.folders, placement.writes.len() as u32))
                });
                let (actor, folders, written) = match placed {
                    Ok((actor, folders, written)) => (Ok(actor), folders, written),
                    Err(error) => (Err(error), Vec::new(), 0),
                };
                let mut clones = ActorGraphClones::default();
                let graphs = match &actor {
                    Ok(actor) => request.graphs[first as usize]
                        .iter()
                        .map(|graph| (graph.clone(), stage_weapon_graph(graph, &key, actor, target_root, meshes_root, clip_lengths, &request.donor_paths[first as usize], graph_xml, &mut clones)))
                        .collect(),
                    Err(_) => HashMap::new(),
                };
                (actor, graphs, folders, written)
            })
            .collect::<Vec<_>>()
    };
    // Side by side: the slowest set's serial convert and encode would hold the phase open.
    let (third, first) = rayon::join(|| stage(false), || stage(true));
    third
        .into_iter()
        .zip(first)
        .map(|((third, third_graphs, third_folders, third_written), (first, first_graphs, first_folders, first_written))| StagedWeaponSet {
            actors: [third, first],
            graphs: [third_graphs, first_graphs],
            folders: [third_folders, first_folders],
            written: [third_written, first_written],
        })
        .collect()
}

pub(super) fn stage_weapon_graph(
    donor_graph: &str,
    key: &str,
    actor: &StagedActorSet,
    target_root: &Path,
    meshes_root: &Path,
    clip_lengths: &VanillaClipDurations,
    donor_folders: &[String],
    graph_xml: &DonorGraphXml,
    clones: &mut ActorGraphClones,
) -> StagedGraph {
    let normalized = donor_graph.replace('\\', "/");
    let bytes = source_vfs::read(target_root.join("meshes").join(&normalized)).map_err(ConversionError::external)?;
    let events = actor.attachment_events.iter().map(String::as_str).collect::<Vec<_>>();
    let graphs = super::weapon_actor_graph::stage_actor_attachment_graphs(
        donor_graph,
        &bytes,
        &target_root.join("meshes"),
        key,
        &events,
        &actor.clips,
        Some(&TriggerRetime {
            emitted: &actor.clip_durations,
            vanilla: clip_lengths,
            donor_folders,
            refire: actor.attack_timing.as_ref().map(|timing| timing.attack_delay_seconds),
            reload_capacity: actor.reload_capacity,
            aims_from_fire: actor.aims_from_fire(),
        }),
        graph_xml,
        clones,
    )?;
    let mut paths = Vec::with_capacity(graphs.assets.len());
    for (path, bytes) in graphs.assets {
        write_asset(&meshes_root.join(&path), &bytes)?;
        paths.push(path);
    }
    Ok((graphs.wrapper_path, paths))
}

/// Run-scoped memo of a vanilla clip's bone track by (clip, perspective, bone).
pub(super) type VanillaTrack = Option<Vec<([f32; 4], [f32; 3])>>;
pub(super) type VanillaTracks = Mutex<HashMap<(PathBuf, bool, String), VanillaTrack>>;

#[derive(Clone)]
pub(super) struct StagedActorSet {
    pub(super) folder: String,
    pub(super) clips: Vec<String>,
    pub(super) receipt: serde_json::Value,
    pub(super) attachment_events: Vec<String>,
    pub(super) attack_timing: Option<WeaponAttackTiming>,
    pub(super) automatic_timing: Option<AutomaticWeaponTiming>,
    pub(super) clip_durations: HashMap<String, f64>,
    /// Weapon bone local (under the right hand) of our idle relative to FO4's donor idle, carried by the weapon NIF.
    pub(super) grip: Option<super::weapon_retarget::Rigid>,
    /// A per-round reload with its start, loop and end clips: the most rounds its graph loads.
    pub(super) reload_capacity: Option<u32>,
    /// 1P: the `Weapon` bone in the camera's space at the set's (centred) aimed hold (`sight_camera_offset`).
    pub(super) sighted_hold: Option<super::weapon_retarget::Rigid>,
}

impl StagedActorSet {
    /// Whether `aim_reference_from_fire` gave the set its aim reference.
    fn aims_from_fire(&self) -> bool {
        self.clips.iter().any(|clip| clip.ends_with("/DirectAt_CapturePose_ReadyState.hkx"))
    }
}

#[derive(Clone)]
pub(super) struct AutomaticWeaponTiming {
    animation_attack_seconds: f64,
    charge_seconds: Option<f64>,
}

/// Gamebryo plays a sequence with its accumulation root (`Bip01`) at the actor origin, so the `Bip01 NonAccum` keys are
/// actor-space, not relative to Bip01's bind. Posing the accum root at its bind turns and lifts converted bodies.
pub(crate) fn neutralize_accum_root(clip: &mut super::AnimationClip) {
    if clip.accum_root.trim().is_empty() {
        return;
    }
    let key = |value: Vec<f64>| super::AnimationKeyframe {
        time: 0.0,
        value,
        interpolation: super::Interpolation::Linear,
    };
    let root = clip.accum_root.clone();
    clip.channels.retain(|channel| !channel.bone_name.eq_ignore_ascii_case(&root));
    clip.channels.push(super::BoneChannel {
        bone_name: root,
        rotations: vec![key(vec![0.0, 0.0, 0.0, 1.0])],
        translations: vec![key(vec![0.0, 0.0, 0.0])],
        scales: Vec::new(),
    });
}

/// Gamebryo leaves a node no playing sequence keys where the last one put it. FNV/FO3's two-handed-handle aims never key
/// `Weapon`, so the gun holds where the equip clip ends, off the skeleton bind.
/// `rig` with `Weapon` at `equip`'s last pose when `aim` keys no `Weapon` and `equip` does; else `rig` as is.
pub(super) fn rig_holding_equipped_weapon(
    rig: &havok_native::animation::pose::PoseSkeleton,
    aim: &super::AnimationClip,
    equip: &super::AnimationClip,
) -> havok_native::animation::pose::PoseSkeleton {
    let keys_weapon = |clip: &super::AnimationClip| {
        clip.channels.iter().any(|channel| channel.bone_name.eq_ignore_ascii_case("Weapon") && !(channel.rotations.is_empty() && channel.translations.is_empty()))
    };
    let mut held = rig.clone();
    if let Some(weapon) = rig.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case("Weapon")).filter(|_| !keys_weapon(aim) && keys_weapon(equip)) {
        held.reference_local[weapon] = super::weapon_retarget::sample_pose(equip, rig, equip.duration).local_at(weapon).clone();
    }
    held
}

/// `rig_holding_equipped_weapon` for a set's resolved clips (no aim or equip: `rig` as is).
pub(super) fn rig_for_candidates(
    source_roots: &[PathBuf],
    rig: &havok_native::animation::pose::PoseSkeleton,
    candidates: &[WeaponClipCandidate],
) -> Result<havok_native::animation::pose::PoseSkeleton, ConversionError> {
    let load = |action: WeaponClipAction| {
        candidates
            .iter()
            .find(|candidate| candidate.action == action)
            .map(|candidate| -> Result<_, ConversionError> {
                let bytes = source_vfs::read(resolve_source(source_roots, &candidate.source_path)?).map_err(ConversionError::external)?;
                super::parse_kf_bytes(&bytes, &candidate.source_path).map_err(ConversionError::external)
            })
            .transpose()
    };
    Ok(match (load(WeaponClipAction::Aim)?, load(WeaponClipAction::Equip)?) {
        (Some(aim), Some(equip)) => rig_holding_equipped_weapon(rig, &aim, &equip),
        _ => rig.clone(),
    })
}

pub(super) type LegacyRigs = (
    havok_native::animation::pose::PoseSkeleton,
    havok_native::animation::parsers::SkeletonRecord,
    havok_native::animation::pose::PoseSkeleton,
);

pub(super) fn load_legacy_rigs(
    source_roots: &[PathBuf],
    target_root: &Path,
    first: bool,
) -> Result<LegacyRigs, ConversionError> {
    let source_rig_path = format!(
        "meshes/characters/{}/skeleton.nif",
        if first { "_1stperson" } else { "_male" }
    );
    let source_rig = nif_core_native::model::NifFile::from_bytes(
        &source_vfs::read(resolve_source(source_roots, &source_rig_path)?).map_err(ConversionError::external)?,
        None,
    )
    .map_err(|error| ConversionError::external(error))?;
    let source_pose = crate::phase::skeleton::nif_reference_pose(&source_rig)?;
    let actor_root = if first { "Actors/Character/_1stPerson" } else { "Actors/Character" };
    let bytes = source_vfs::read(target_root.join("meshes").join(format!("{actor_root}/CharacterAssets/Skeleton.hkx")))
        .map_err(ConversionError::external)?;
    let xml = havok_native::api::havok_hkx_to_xml(&bytes).map_err(ConversionError::external)?;
    let target_record = havok_native::animation::parsers::parse_skeleton_xml(&xml).map_err(ConversionError::external)?;
    let target_pose = target_reference_pose(&target_record)?;
    Ok((source_pose, target_record, target_pose))
}

/// `legacy_weapon_scale` for the rigs of one perspective (the weapon NIFs are scaled by it).
pub(crate) fn legacy_weapon_rig_scale(
    source_roots: &[PathBuf],
    target_root: &Path,
    first: bool,
) -> Result<f32, ConversionError> {
    let (source, _, target) = load_legacy_rigs(source_roots, target_root, first)?;
    legacy_weapon_scale(&source, &target, first, &FNV_BONES)
}

/// The source fields that change staged clips, so weapons that animate alike share one set. Reload time and ammo count never
/// reach a clip; a semi-auto's shots/sec only sets the WEAP refire delay (`weapon_attack_timing`), an automatic's rate places weaponFire keys.
fn animation_set_fields(fields: &WeaponAnimationFields) -> WeaponAnimationFields {
    let mut set = fields.clone();
    set.ammo_use = u8::from(fields.ammo_use != 0);
    set.reload_time = 0.0;
    if !fields.per_round_reload {
        set.clip_size = 0;
    }
    if fields.automatic {
        set.fire_rate = if fields.fire_rate > 0.0 { fields.fire_rate } else { fields.attack_shots_sec };
        set.attack_shots_sec = 0.0;
    } else {
        set.fire_rate = 0.0;
        set.attack_shots_sec = f64::from(u8::from(fields.attack_shots_sec > 0.0));
    }
    set
}

/// The set's timing was staged from `animation_set_fields`; a shots/sec refire is the weapon's own.
fn weapon_attack_timing(
    timing: Option<WeaponAttackTiming>,
    fields: &WeaponAnimationFields,
) -> Option<WeaponAttackTiming> {
    timing.map(|mut timing| {
        if timing.refire_authority == "source_attack_shots_sec" {
            timing.attack_delay_seconds = fields.attack_shots_sec.recip();
        }
        timing
    })
}

pub(super) fn stage_actor_set(
    fields: &WeaponAnimationFields,
    perspective: WeaponPerspective,
    set_id: &str,
    source_roots: &[PathBuf],
    source_paths: &[String],
    target_root: &Path,
    meshes_root: &Path,
    sounds: &HashMap<String, String>,
    donor_paths: &[String],
) -> Result<StagedActorSet, ConversionError> {
    let rigs = load_legacy_rigs(source_roots, target_root, perspective == WeaponPerspective::First)?;
    stage_actor_set_with_rigs(
        fields, perspective, set_id, source_roots, source_paths, target_root, meshes_root, sounds,
        donor_paths, &rigs, &VanillaTracks::default(), None, None,
    )
    .map(|(actor, _)| actor)
}

/// With `family`, the set's clips are converted and encoded through the family's memo and left for
/// `place_family_clips` to write: the second value is each planned path with its content.
#[allow(clippy::too_many_arguments)]
fn stage_actor_set_with_rigs(
    fields: &WeaponAnimationFields,
    perspective: WeaponPerspective,
    set_id: &str,
    source_roots: &[PathBuf],
    source_paths: &[String],
    target_root: &Path,
    meshes_root: &Path,
    sounds: &HashMap<String, String>,
    donor_paths: &[String],
    rigs: &LegacyRigs,
    tracks: &VanillaTracks,
    family: Option<&FamilyClips>,
    sight_model: Option<&str>,
) -> Result<(StagedActorSet, Vec<(String, blake3::Hash)>), ConversionError> {
    let first = perspective == WeaponPerspective::First;
    let melee = matches!(fields.animation_type, 1 | 2);
    let actor_root = if first {
        "Actors/Character/_1stPerson"
    } else {
        "Actors/Character"
    };
    let (source_pose, target_record, target_pose) = rigs;
    let folder = format!("{actor_root}/Animations/{set_id}");
    let map = humanoid_bone_map()?;
    let weapon_scale = legacy_weapon_scale(source_pose, target_pose, first, &FNV_BONES)?;
    let mut pending = Vec::new();
    let mut receipts = Vec::new();
    let mut attachment_events = Vec::new();
    let mut attack_timing = None;
    let mut automatic_timing = None;
    let mut source_loop_aliases = HashSet::new();
    let mut candidates = source_weapon_clip_candidates(fields, perspective)?
        .iter()
        .map(|candidate| resolve_weapon_clip_candidate(candidate, source_paths))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    if first {
        candidates.extend(family_aimed_fire(&candidates, source_paths)?);
    }
    let held_rig = rig_for_candidates(source_roots, source_pose, &candidates)?;
    let source_pose = &held_rig;
    let grip = candidates
        .iter()
        .find(|candidate| candidate.action == WeaponClipAction::HandGrip)
        .map(|candidate| {
            let bytes = source_vfs::read(resolve_source(source_roots, &candidate.source_path)?).map_err(ConversionError::external)?;
            super::parse_kf_bytes(&bytes, &candidate.source_path).map_err(ConversionError::external)
        })
        .transpose()?;
    // 3P only: 1P arms hang off the camera-anchored hand IK and the shoulders are off screen.
    let rest_idle = if first { None } else { vanilla_clip_path(target_root, first, donor_paths, if melee { &["Idle"] } else { &["WPNIdleReady"] }) };
    let rest = match (rest_idle, candidates.iter().find(|candidate| candidate.action == WeaponClipAction::Aim)) {
        (Some(path), Some(aim)) => match load_vanilla_clip(&path, target_record, &super::AnimationClip::default())? {
            Some(rest) => {
                let bytes = source_vfs::read(resolve_source(source_roots, &aim.source_path)?).map_err(ConversionError::external)?;
                let mut idle = super::parse_kf_bytes(&bytes, &aim.source_path).map_err(ConversionError::external)?;
                neutralize_accum_root(&mut idle);
                Some((
                    super::weapon_retarget::sample_pose(&idle, source_pose, 0.0).all_model(),
                    super::weapon_retarget::sample_pose(&rest, target_pose, 0.0).all_model(),
                ))
            }
            None => None,
        },
        _ => None,
    };
    let retarget_reference = super::weapon_retarget::weapon_retarget_reference(
        target_pose,
        source_pose,
        &map,
        &FNV_BONES,
        rest.as_ref().map(|(idle, rest)| (idle.as_slice(), rest.as_slice())),
    );
    let clip_candidates = || candidates.iter().filter(|candidate| candidate.action != WeaponClipAction::HandGrip);
    let aim_source = candidates.iter().find(|candidate| candidate.action == WeaponClipAction::Aim).map(|candidate| candidate.source_path.clone());
    let prepare = |candidate: &WeaponClipCandidate| -> Result<_, ConversionError> {
        let source_path = match (&aim_source, fields.non_firing && candidate.action.is_attack()) {
            (Some(aim), true) => aim.clone(),
            _ => candidate.source_path.clone(),
        };
        let bytes = source_vfs::read(resolve_source(source_roots, &source_path)?).map_err(ConversionError::external)?;
        let mut parsed = super::parse_kf_bytes(&bytes, &source_path).map_err(ConversionError::external)?;
        neutralize_accum_root(&mut parsed);
        if candidate.action.is_locomotion() {
            let aim = aim_source.as_deref().ok_or(ConversionError::InvalidData("1P locomotion has no aim to play under".into()))?;
            let aim_bytes = source_vfs::read(resolve_source(source_roots, aim)?).map_err(ConversionError::external)?;
            let mut base = super::parse_kf_bytes(&aim_bytes, aim).map_err(ConversionError::external)?;
            neutralize_accum_root(&mut base);
            parsed = layer_locomotion(base, parsed);
        }
        // The neutralized accum root sits at the actor origin, so a bind-relative delta onto FO4 Root would write inv(bind).
        // Root keeps FO4's identity; `Camera` is its child and would sit low otherwise.
        let mut clip_map = map.clone();
        clip_map.retain(|source, _| !source.eq_ignore_ascii_case(&parsed.accum_root));
        if candidate.action.is_attack()
            || candidate.action.is_locomotion()
            || matches!(
                candidate.action,
                WeaponClipAction::Aim
                    | WeaponClipAction::AimIronSights
                    | WeaponClipAction::SneakAim
                    | WeaponClipAction::SneakAimIronSights
            )
        {
            if let Some(grip) = &grip {
                apply_finger_grip(&mut parsed, grip);
            }
        }
        let evidence = super::parse_fnv_creature_kf(&bytes, &source_path, None, None).map_err(ConversionError::external)?;
        let contract_action = if fields.non_firing && candidate.action.is_attack() { WeaponClipAction::Aim } else { candidate.action };
        let contract = build_weapon_event_contract(fields, contract_action, &evidence, sounds)?;
        parsed.events = contract
            .annotations
            .iter()
            .map(|event| super::AnimationEvent {
                time: event.time,
                source_time: event.time,
                text: event.text.clone(),
            })
            .collect();
        let (mut clip, omitted) = convert_weapon_clip(
            &parsed,
            source_pose,
            &retarget_reference,
            target_pose,
            &clip_map,
            &FNV_BONES,
            first,
            &[(["Weapon", "WEAPON", "Bip01 R Hand", "RArm_Hand"], legacy_weapon_basis(fields.animation_type))],
            None,
            weapon_scale,
            candidate.playback_speed,
        )?;
        if first && !candidate.action.is_locomotion() {
            super::weapon_retarget::steady_first_person_camera(&mut clip, target_pose)?;
        }
        Ok((contract, clip, omitted))
    };
    let prepared = clip_candidates()
        .collect::<Vec<_>>()
        .into_par_iter()
        .map(|candidate| match family {
            Some(family) => memoized(&family.prepared, prepared_key(fields, candidate), || prepare(candidate)),
            None => prepare(candidate),
        })
        .collect::<Vec<_>>();
    // Consumed in candidate order, so first-hit timing, events, loop aliases and the first error match the serial run.
    for (candidate, prepared) in clip_candidates().zip(prepared) {
        let (contract, clip, omitted) = prepared?;
        if matches!(
            candidate.action,
            WeaponClipAction::Attack | WeaponClipAction::AttackLoop
        ) && attack_timing.is_none()
            && automatic_timing.is_none()
        {
            attack_timing = contract.attack_timing.clone();
            automatic_timing = contract.continuous_fire.as_ref().map(|continuous| {
                AutomaticWeaponTiming {
                    // FO4 GetShotsPerSecond divides fDispRoFShotsPerFile (20) by this value.
                    animation_attack_seconds: 20.0 * continuous.shot_interval_seconds,
                    charge_seconds: continuous
                        .source_internal_loop
                        .then(|| continuous.loop_start_seconds.unwrap() / contract.playback_speed),
                }
            });
        }
        for annotation in &contract.annotations {
            if matches!(annotation.text.as_str(), "weaponDraw" | "weaponSheathe")
                && !attachment_events.contains(&annotation.text)
            {
                attachment_events.push(annotation.text.clone());
            }
        }
        let internal_loop = contract
            .continuous_fire
            .as_ref()
            .filter(|fire| fire.source_internal_loop);
        let mut aliases = if matches!(fields.animation_type, 1 | 2) {
            melee_aliases(candidate.action, first)
        } else if internal_loop.is_some() {
            internal_loop_aliases(candidate.action, first)
        } else {
            action_aliases(candidate.action, first)
        };
        if first {
            for &(name, action, _) in movement_clips(melee) {
                if Some(candidate.action) == action {
                    aliases.push(name);
                }
            }
        }
        if contract
            .reload
            .as_ref()
            .is_some_and(|reload| reload.per_round)
            && candidate.action == WeaponClipAction::Reload
        {
            aliases.push("WPNReloadLoop");
            aliases.push("WPNReloadEnd");
        }
        if fields.automatic
            && candidate.action == WeaponClipAction::Attack
            && internal_loop.is_none()
        {
            aliases.extend(action_aliases(WeaponClipAction::AttackLoop, first));
        }
        if !first && matches!(fields.animation_type, 5..=7) && internal_loop.is_none() {
            let variants: Vec<_> = aliases.iter().flat_map(|alias| rifle_3p_variants(alias)).copied().collect();
            aliases.extend(variants);
        }
        if !first && !melee {
            let relaxed: Vec<_> = aliases.iter().flat_map(|alias| legacy_3p_relaxed_aliases(alias)).map(|(name, _)| *name).collect();
            aliases.extend(relaxed);
        }
        aliases.retain(|alias| !source_loop_aliases.contains(alias));
        for alias in &aliases {
            let mut alias_clip = clip.clone();
            if let Some(fire) = internal_loop {
                let start = fire
                    .loop_start_seconds
                    .ok_or(ConversionError::InvalidData("source internal fire loop has no start".into()))?
                    / candidate.playback_speed;
                let end = fire.loop_end_seconds / candidate.playback_speed;
                let marker = if alias.starts_with("WPNChargeUp") {
                    alias_clip = slice_clip(&clip, 0.0, start, false)?;
                    Some(SOURCE_SPIN_START_EVENT)
                } else if alias.starts_with("WPNChargeDown") {
                    alias_clip = slice_clip(&clip, end, clip.duration, true)?;
                    Some(SOURCE_SPIN_STOP_EVENT)
                } else {
                    alias_clip = slice_clip(&clip, start, end, false)?;
                    alias_clip = repeat_fire_clip(
                        &alias_clip,
                        fire.loop_repeat_count,
                        fire.shot_interval_seconds,
                    )?;
                    None
                };
                if let Some(marker) = marker {
                    alias_clip.events.retain(|event| event.text != "weaponFire");
                    alias_clip.events.push(super::AnimationEvent {
                        time: 0.00001,
                        source_time: 0.0,
                        text: marker.into(),
                    });
                    if !attachment_events.iter().any(|event| event == marker) {
                        attachment_events.push(marker.into());
                    }
                }
                source_loop_aliases.insert(*alias);
            } else if let Some(fire) = contract.continuous_fire.as_ref() {
                if matches!(
                    candidate.action,
                    WeaponClipAction::AttackLoop
                        | WeaponClipAction::AttackLoopIronSights
                        | WeaponClipAction::SneakAttackLoop
                        | WeaponClipAction::SneakAttackLoopIronSights
                ) {
                    alias_clip = repeat_fire_clip(
                        &clip,
                        fire.loop_repeat_count,
                        fire.shot_interval_seconds,
                    )?;
                }
            }
            if let Some(seconds) = legacy_3p_relaxed_aliases("WPNIdleReady")
                .iter()
                .find_map(|(name, seconds)| (!first && name == alias).then_some(*seconds))
                .flatten()
            {
                alias_clip = slice_clip(&clip, 0.0, seconds.min(clip.duration), false)?;
            }
            if let Some(reload) = &contract.reload {
                if reload.per_round {
                    if *alias == "WPNReloadLoop" {
                        let end = reload
                            .repeat_until_seconds
                            .ok_or(ConversionError::InvalidData("per-round reload has no repeat boundary".into()))?
                            / candidate.playback_speed;
                        alias_clip = slice_clip(&clip, 0.0, end, false)?;
                        alias_clip.events.retain(|event| event.text != "reloadEnd");
                    } else if *alias == "WPNReloadEnd" {
                        let start = reload
                            .exit_tail_start_seconds
                            .ok_or(ConversionError::InvalidData("per-round reload has no exit tail".into()))?
                            / candidate.playback_speed;
                        alias_clip = slice_clip(&clip, start, clip.duration, true)?;
                    }
                }
            }
            if fields.per_round_reload {
                super::weapon_reload_loop::annotate_per_round_clip(alias, &mut alias_clip);
            }
            // A clip FO4 has no player version of keeps the camera of the state it stands in for, or the camera jumps when it plays.
            let camera = (!first).then(|| {
                let idle = if melee { "Idle" } else { "WPNIdleReady" };
                let fallback = if alias.starts_with("Sneak") { format!("Sneak{idle}") } else { idle.to_string() };
                [alias.to_string(), aliases[0].to_string(), fallback]
            });
            pending.push((format!("{folder}/{alias}.hkx"), alias_clip, camera));
        }
        receipts.push(
            json!({"source":candidate.source_path,"action":candidate.action,
            "aliases":aliases,"omitted_actor_channels":omitted,"event_contract":contract}),
        );
    }
    if pending.is_empty() {
        return Err(ConversionError::InvalidData("weapon actor set emitted no playable clips".into()));
    }
    let mut sighted_hold = None;
    if first {
        sighted_fire_from_hip_fire(&mut pending, target_pose, &mut receipts)?;
        // A WEAP may name a model its game never shipped: its aim is centred without a sight height.
        let sights = sight_model.and_then(|model| source_weapon_points(source_roots, model, weapon_scale).ok());
        center_sighted_holds(&mut pending, target_pose, sights.as_ref().map(|sights| sights.points.as_slice()), &mut receipts)?;
        sighted_hold = aimed_hold(&pending).and_then(|hold| super::weapon_retarget::weapon_in_camera(hold, target_pose));
        let fo4_idle = match (staged_clip(&pending, "WPNIdleReady"), vanilla_clip_path(target_root, true, donor_paths, &["WPNIdleReady"])) {
            (Some(hold), Some(path)) => load_vanilla_clip(&path, target_record, hold)?,
            _ => None,
        };
        for name in HELD_ACTION_CLIPS {
            let (None, Some(hold), Some(fo4_idle), Some(path)) =
                (staged_clip(&pending, name), staged_clip(&pending, "WPNIdleReady"), &fo4_idle, vanilla_clip_path(target_root, true, donor_paths, &[name]))
            else {
                continue;
            };
            // An additive clip (None) plays over ours as it is.
            let Some(vanilla) = load_vanilla_clip(&path, target_record, hold)? else { continue };
            let clip = held_action_hybrid(&vanilla, fo4_idle, hold, target_pose)?;
            pending.push((format!("{folder}/{name}.hkx"), clip, None));
            receipts.push(json!({"held_action":name,"vanilla":path.to_string_lossy()}));
        }
        key_first_person_fov(&mut pending, |name| vanilla_track(target_root, target_record, true, donor_paths, &[name], "Camera Control", tracks))?;
        if fields.animation_type == 8 && sighted_hold.is_none() {
            hip_clips_when_aimed(&mut pending, &mut receipts, true);
        }
    } else if !melee {
        if fields.animation_type == 8 && aimed_hold(&pending).is_none() {
            hip_clips_when_aimed(&mut pending, &mut receipts, false);
        }
        let one_handed = matches!(fields.animation_type, 3 | 4);
        hold_through_3p_locomotion(&mut pending, &mut receipts, target_root, donor_paths, one_handed, target_record, target_pose)?;
        aim_reference_from_fire(&mut pending);
    }
    let (finished, encoded) = finish_actor_set_into(
        pending,
        &mut receipts,
        first,
        melee,
        !matches!(fields.animation_type, 1 | 3 | 4),
        (target_record, target_pose),
        target_root,
        meshes_root,
        donor_paths,
        tracks,
        "Weapon",
        family,
    )?;
    let reload_capacity = (fields.per_round_reload
        && super::weapon_reload_loop::PER_ROUND_CLIPS.iter().all(|stem| {
            finished.clips.iter().any(|clip| {
                clip.rsplit('/').next().and_then(|leaf| leaf.rsplit_once('.')).is_some_and(|(leaf, _)| leaf.eq_ignore_ascii_case(stem))
            })
        }))
    .then_some(u32::from(fields.clip_size));
    Ok((StagedActorSet {
        folder,
        clips: finished.clips,
        attachment_events,
        attack_timing,
        automatic_timing,
        clip_durations: finished.clip_durations,
        grip: None,
        reload_capacity,
        sighted_hold,
        receipt: json!({"id":set_id,"perspective":perspective,"source_grip":fields.grip_animation,
            "grip_overlay_applied":grip.is_some(),"clips":receipts,"still_locomotion":finished.still_locomotion,
            "weapon_grip":null,"weapon_scale":weapon_scale}),
    }, encoded))
}

/// One source clip on the FO4 rig, shared by every source game's weapon clips: rotations retargeted against `reference`
/// (`weapon_retarget_reference`), hands and each `weapons` bone ([source bone, FO4 bone, source hand, FO4 hand], with its
/// basis for `place_source_weapon`) placed where the source had them, at `scale`. `lead` is the hand the other keeps to.
#[allow(clippy::too_many_arguments)]
pub(super) fn convert_weapon_clip(
    source_clip: &super::AnimationClip,
    source: &havok_native::animation::pose::PoseSkeleton,
    reference: &havok_native::animation::pose::PoseSkeleton,
    target: &havok_native::animation::pose::PoseSkeleton,
    bone_map: &HashMap<String, String>,
    bones: &SourceBones,
    first: bool,
    weapons: &[([&str; 4], [f32; 4])],
    lead: Option<usize>,
    scale: f32,
    playback_speed: f64,
) -> Result<(super::AnimationClip, Vec<String>), ConversionError> {
    let off_hand = first
        && weapons.iter().any(|([source_weapon, _, source_hand, _], _)| weapon_leaves_hand(source_clip, source, source_weapon, source_hand));
    let rate = if off_hand { OFF_HAND_KEYS_PER_SECOND } else { 30.0 };
    let (mut clip, omitted) = retarget_weapon_clip(source_clip, source, reference, bone_map, rate, playback_speed)?;
    super::weapon_retarget::fold_pelvis_into_com(&mut clip, target)?;
    super::weapon_retarget::share_unkeyed_forearm_roll(source_clip, &mut clip, target, bone_map);
    super::weapon_retarget::pair_forearm_twist(&mut clip, target)?;
    super::weapon_retarget::match_source_hands(source_clip, &mut clip, source, target, bones, first, lead, scale, playback_speed)?;
    for (weapon, basis) in weapons {
        super::weapon_retarget::place_source_weapon(source_clip, &mut clip, source, target, *weapon, *basis, scale, playback_speed)?;
    }
    Ok((clip, omitted))
}

/// FO4 hangs `Weapon` off the right hand and blends each bone's local transform between keys, so a gun the left hand
/// holds drifts between 30 fps keys; the drift falls with the square of the key step.
const OFF_HAND_KEYS_PER_SECOND: f64 = 120.0;

/// Whether the source gun moves against the source hand it hangs on (beyond 0.5 units or 2 deg of its first frame).
fn weapon_leaves_hand(clip: &super::AnimationClip, source: &havok_native::animation::pose::PoseSkeleton, weapon: &str, hand: &str) -> bool {
    let index = |name: &str| source.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case(name));
    let (Some(weapon), Some(hand)) = (index(weapon), index(hand)) else { return false };
    let in_hand = |time: f64| {
        let model = super::weapon_retarget::sample_pose(clip, source, time).all_model();
        let rigid = |bone: usize| (model[bone].rotation, model[bone].translation);
        super::weapon_retarget::rigid_mul(&super::weapon_retarget::rigid_inverse(&rigid(hand)), &rigid(weapon))
    };
    let first = in_hand(0.0);
    let frames = (clip.duration * 30.0).round() as usize;
    (1..=frames).any(|frame| {
        let (rotation, translation) = in_hand((frame as f64 / 30.0).min(clip.duration));
        let dot = (0..4).map(|i| rotation[i] * first.0[i]).sum::<f32>().abs().min(1.0);
        let moved = (0..3).map(|i| (translation[i] - first.1[i]).powi(2)).sum::<f32>().sqrt();
        moved > 0.5 || 2.0 * dot.acos().to_degrees() > 2.0
    })
}

/// A converted clip as a validated FO4 HKX bound to the perspective's FO4 skeleton.
pub(super) fn encode_weapon_clip(
    clip: &super::AnimationClip,
    target_record: &havok_native::animation::parsers::SkeletonRecord,
    target: &havok_native::animation::pose::PoseSkeleton,
    skeleton_path: &str,
    path: &str,
) -> Result<Vec<u8>, ConversionError> {
    let declaration = super::bind_fnv_kf_clip(&target.bone_names, clip, skeleton_path, path, &target_record.name, &[])
        .map_err(ConversionError::external)?;
    // FO4's own Root as accumulation root marks a clip carrying 3P travel; a source accumulation root (FNV Bip01) is never keyed on the FO4 rig.
    let motion = if clip.accum_root == "Root" {
        super::FnvExtractedMotionPolicy::ExtractPlanarReferenceFrame
    } else {
        super::FnvExtractedMotionPolicy::RejectNonzero
    };
    let dense = clip.duration > 0.0
        && clip.channels.iter().any(|channel| channel.rotations.len() as f64 > clip.duration * 60.0 + 1.0);
    let (xml, samples, _) = super::clip_to_havok_xml_and_samples(
        clip,
        &declaration,
        &[],
        &target_record.name,
        if dense { OFF_HAND_KEYS_PER_SECOND } else { 30.0 },
        motion,
    )
    .map_err(ConversionError::external)?;
    let packed = super::pack_clip_xml(&xml, samples).map_err(ConversionError::external)?;
    super::validate_staged_fo4_animation(&packed).map_err(ConversionError::external)?;
    Ok(packed)
}

/// A clip waiting for the shared tail: meshes-relative path, clip, and in 3P the FO4 clips whose camera it takes.
pub(super) type PendingClip = (String, super::AnimationClip, Option<[String; 3]>);

pub(super) struct FinishedActorSet {
    pub(super) clips: Vec<String>,
    pub(super) clip_durations: HashMap<String, f64>,
    pub(super) still_locomotion: Vec<&'static str>,
}

/// The tail every actor set shares: FO4's own 1P movement clips carrying our hold where the source has none, FO4's 3P
/// camera, encode and write. `grip_bone` is the bone the weapon NIF hangs on; `folder` holds every pending clip.
#[allow(clippy::too_many_arguments)]
pub(super) fn finish_actor_set(
    pending: Vec<PendingClip>,
    receipts: &mut Vec<serde_json::Value>,
    first: bool,
    melee: bool,
    two_handed: bool,
    (target_record, target_pose): (&havok_native::animation::parsers::SkeletonRecord, &havok_native::animation::pose::PoseSkeleton),
    target_root: &Path,
    meshes_root: &Path,
    donor_paths: &[String],
    tracks: &VanillaTracks,
    grip_bone: &str,
) -> Result<FinishedActorSet, ConversionError> {
    finish_actor_set_into(
        pending, receipts, first, melee, two_handed, (target_record, target_pose), target_root, meshes_root, donor_paths, tracks,
        grip_bone, None,
    )
    .map(|(finished, _)| finished)
}

/// `finish_actor_set`; with `family`, each clip is encoded through the family's memo and nothing is
/// written: the second value is each path with the content it holds.
#[allow(clippy::too_many_arguments)]
fn finish_actor_set_into(
    mut pending: Vec<PendingClip>,
    receipts: &mut Vec<serde_json::Value>,
    first: bool,
    melee: bool,
    two_handed: bool,
    (target_record, target_pose): (&havok_native::animation::parsers::SkeletonRecord, &havok_native::animation::pose::PoseSkeleton),
    target_root: &Path,
    meshes_root: &Path,
    donor_paths: &[String],
    tracks: &VanillaTracks,
    grip_bone: &str,
    family: Option<&FamilyClips>,
) -> Result<(FinishedActorSet, Vec<(String, blake3::Hash)>), ConversionError> {
    let skeleton_path = format!(
        "{}/CharacterAssets/Skeleton.hkx",
        if first { "Actors/Character/_1stPerson" } else { "Actors/Character" }
    );
    let folder = pending
        .first()
        .and_then(|(path, _, _)| path.rsplit_once('/'))
        .map(|(folder, _)| folder.to_string())
        .ok_or(ConversionError::InvalidData("weapon actor set emitted no playable clips".into()))?;
    if let Some(clip) = sighted_idle_from_sighted_fire(&pending) {
        pending.push((format!("{folder}/WPNIdleSighted.hkx"), clip, None));
        receipts.push(json!({"synthesized":"WPNIdleSighted","from":"sighted fire, first frame"}));
    }
    let mut still_locomotion = Vec::new();
    if first {
        // A name the source has no 1P clip for plays FO4's own clip of that name carrying our still hold.
        for &(name, _, hold) in movement_clips(melee) {
            if staged_clip(&pending, name).is_some() {
                continue;
            }
            let (Some(hold), Some(path)) = (staged_clip(&pending, hold), vanilla_clip_path(target_root, first, donor_paths, &[name])) else {
                continue;
            };
            let Some(vanilla) = load_vanilla_clip(&path, target_record, hold)? else { continue };
            let (clip, report) = locomotion_hybrid(&vanilla, hold, target_pose, two_handed)?;
            pending.push((format!("{folder}/{name}.hkx"), clip, None));
            receipts.push(json!({"hybrid":name,"report":report,"vanilla":path.to_string_lossy()}));
        }
        for &(name, _, _) in movement_clips(melee) {
            if staged_clip(&pending, name)
                .and_then(|clip| first_person_travel(clip, target_pose, "Camera", grip_bone))
                .is_some_and(|travel| travel.iter().any(|&units| units < STILL_TRAVEL))
            {
                still_locomotion.push(name);
            }
        }
    }
    // No weapon NIF carries a grip: FO4's arms are posed for FO4's hold, so a grip would carry our hold into FO4's own clips and turn the weapon off.
    let last_writer: HashMap<String, usize> =
        pending.iter().enumerate().map(|(index, (path, _, _))| (path.to_ascii_lowercase(), index)).collect();
    let clip_durations: HashMap<String, f64> = pending
        .iter()
        .enumerate()
        .filter(|(index, (path, _, _))| last_writer[&path.to_ascii_lowercase()] == *index)
        .map(|(_, (path, clip, _))| (path.clone(), clip.duration))
        .collect();
    let written = pending.into_par_iter().enumerate().map(|(index, (path, mut clip, camera))| -> Result<_, ConversionError> {
        if let Some(names) = &camera {
            let names = names.each_ref().map(String::as_str);
            key_player_camera(&mut clip, |bone| vanilla_track(target_root, target_record, first, donor_paths, &names, bone, tracks))?;
        }
        // A path several aliases share keeps its last clip, as the serial overwrites did.
        let last = last_writer[&path.to_ascii_lowercase()] == index;
        let Some(family) = family else {
            let packed = encode_weapon_clip(&clip, target_record, target_pose, &skeleton_path, &path)?;
            if last {
                write_asset(&meshes_root.join(&path), &packed)?;
            }
            return Ok((path, None));
        };
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        let digest = clip_digest(&clip);
        memoized(&family.encoded, (name, digest), || {
            encode_weapon_clip(&clip, target_record, target_pose, &skeleton_path, &path).map(Arc::new)
        })?;
        Ok((path.clone(), last.then_some(digest)))
    }).collect::<Vec<_>>();
    let written = written.into_iter().collect::<Result<Vec<_>, _>>()?;
    let encoded = written.iter().filter_map(|(path, digest)| digest.map(|digest| (path.clone(), digest))).collect();
    let mut clips = written.into_iter().map(|(path, _)| path).collect::<Vec<_>>();
    clips.sort();
    clips.dedup();
    Ok((FinishedActorSet { clips, clip_durations, still_locomotion }, encoded))
}

/// FO4's 3P camera is the `Camera` bone's offset, `CamTarget` and `Camera Control` (FOV). Each is keyed from FO4's own
/// clip (`fo4_track`) stretched over the clip; a bone FO4's clip leaves unkeyed keeps the clip's own.
pub(super) fn key_player_camera(
    clip: &mut super::AnimationClip,
    mut fo4_track: impl FnMut(&str) -> Result<VanillaTrack, ConversionError>,
) -> Result<(), ConversionError> {
    for bone in ["Camera", "Camera Control", "CamTarget"] {
        if let Some(track) = fo4_track(bone)? {
            super::starfield_weapons::key_camera(clip, bone, &track);
        }
    }
    Ok(())
}

/// FO4's own track for `bone` in the first of `names` the donor's SAPT folder chain holds (`donor_paths`, meshes-relative,
/// searched in order), else in the 3P `Player`/`1HM`/`2HM` folders. Returns (rotation, translation) samples spread evenly
/// over the vanilla clip. A source camera (on the head) would put the drawn-weapon camera inside the player.
pub(super) fn vanilla_track(
    target_root: &Path,
    record: &havok_native::animation::parsers::SkeletonRecord,
    first: bool,
    donor_paths: &[String],
    names: &[&str],
    bone: &str,
    tracks: &VanillaTracks,
) -> Result<VanillaTrack, ConversionError> {
    let Some(path) = vanilla_clip_path(target_root, first, donor_paths, names) else {
        return Ok(None);
    };
    let key = (path, first, bone.to_string());
    if let Some(track) = tracks.lock().expect("vanilla tracks poisoned").get(&key) {
        return Ok(track.clone());
    }
    let track = decode_vanilla_track(&key.0, record, bone)?;
    tracks.lock().expect("vanilla tracks poisoned").insert(key, track.clone());
    Ok(track)
}

fn decode_vanilla_track(
    path: &Path,
    record: &havok_native::animation::parsers::SkeletonRecord,
    bone: &str,
) -> Result<VanillaTrack, ConversionError> {
    let xml = havok_native::api::havok_hkx_to_xml(&source_vfs::read(path).map_err(ConversionError::external)?)
        .map_err(ConversionError::external)?;
    let clip = havok_native::animation::clip::extract_clip(&xml, Some(record)).map_err(ConversionError::external)?;
    let wanted = record.bone_names.iter().position(|name| name == bone);
    // extract_clip names tracks by index; the binding maps each track to its bone.
    let Some((_, channel)) = clip.channels.iter().enumerate().find(|(track, channel)| {
        let index = clip.track_to_bone_indices.get(*track).map_or_else(
            || record.bone_names.iter().position(|name| *name == channel.bone_name),
            |&index| Some(index as usize),
        );
        index.is_some() && index == wanted
    }) else {
        return Ok(None);
    };
    let samples = channel.rotations.len().max(channel.translations.len());
    let pick = |count: usize, sample: usize| (sample * count.saturating_sub(1)) / samples.saturating_sub(1).max(1);
    Ok((samples > 0 && !channel.rotations.is_empty() && !channel.translations.is_empty()).then(|| {
        (0..samples)
            .map(|sample| {
                (channel.rotations[pick(channel.rotations.len(), sample)].value,
                 channel.translations[pick(channel.translations.len(), sample)].value)
            })
            .collect()
    }))
}

pub(super) fn vanilla_clip_path(target_root: &Path, first: bool, donor_paths: &[String], names: &[&str]) -> Option<PathBuf> {
    let mut folders: Vec<String> = donor_paths.iter().map(|path| path.replace('\\', "/")).collect();
    if !first {
        folders.extend(["Player", "1HM", "2HM"].map(|folder| format!("Actors/Character/Animations/{folder}")));
    }
    names
        .iter()
        .flat_map(|name| folders.iter().map(move |folder| target_root.join(format!("meshes/{folder}/{name}.hkx"))))
        .find(|path| source_vfs::is_file(&path))
}

/// A vanilla FO4 clip as an `AnimationClip` on the target bones (the clip's fields come from
/// `like`, a staged clip of the same skeleton). None for an additive clip.
pub(super) fn load_vanilla_clip(
    path: &Path,
    record: &havok_native::animation::parsers::SkeletonRecord,
    like: &super::AnimationClip,
) -> Result<Option<super::AnimationClip>, ConversionError> {
    let xml = havok_native::api::havok_hkx_to_xml(&source_vfs::read(path).map_err(ConversionError::external)?)
        .map_err(ConversionError::external)?;
    let decoded = havok_native::animation::clip::extract_clip(&xml, Some(record)).map_err(ConversionError::external)?;
    if decoded.is_additive {
        return Ok(None);
    }
    let key = |time: f32, value: &[f32]| super::AnimationKeyframe {
        time: f64::from(time),
        value: value.iter().map(|v| f64::from(*v)).collect(),
        interpolation: super::Interpolation::Linear,
    };
    let channels = decoded
        .channels
        .iter()
        .enumerate()
        .filter_map(|(track, channel)| {
            let bone = decoded.track_to_bone_indices.get(track).map_or(track, |&index| index as usize);
            Some(super::BoneChannel {
                bone_name: record.bone_names.get(bone)?.clone(),
                rotations: channel.rotations.iter().map(|k| key(k.time, &k.value)).collect(),
                translations: channel.translations.iter().map(|k| key(k.time, &k.value)).collect(),
                scales: channel.scales.iter().map(|k| key(k.time, &k.value)).collect(),
            })
        })
        .collect();
    Ok(Some(super::AnimationClip {
        duration: f64::from(decoded.duration),
        channels,
        float_channels: Vec::new(),
        events: decoded
            .events
            .iter()
            .map(|event| super::AnimationEvent { time: f64::from(event.time), source_time: f64::from(event.time), text: event.text.clone() })
            .collect(),
        warnings: Vec::new(),
        ..like.clone()
    }))
}

/// The locomotion clips FO4's 1P graphs play: name, the FNV locomotion KF it converts when the weapon ships one, and the
/// still clip FO4's own clip carries when it doesn't.
pub(super) fn movement_clips(melee: bool) -> &'static [(&'static str, Option<WeaponClipAction>, &'static str)] {
    use WeaponClipAction::*;
    if melee {
        &[("RunForward", Some(Run), "Idle"), ("SprintForward", None, "Idle")]
    } else {
        &[
            ("WPNWalkForwardReady", Some(Walk), "WPNIdleReady"),
            ("WPNRunForwardReady", Some(Run), "WPNIdleReady"),
            ("WPNRunLeftReady", Some(RunLeft), "WPNIdleReady"),
            ("WPNRunRightReady", Some(RunRight), "WPNIdleReady"),
            ("WPNWalkForwardSighted", None, "WPNIdleSighted"),
            ("WPNSprint", None, "WPNIdleReady"),
        ]
    }
}

/// A 1P walk or run whose camera, or gun in camera space, travels less than this (game units, peak to peak) holds a still
/// pose. A still aim moves the camera not at all and the gun by no more than its idle sway.
const STILL_TRAVEL: f32 = 0.05;

/// FO3 has no aimed idle for two-handed automatics and aimed fire for their left attack only, so the others aimed with the
/// FO4 donor's clip, which holds a FO4 gun. A 1P set with no aimed clip takes its family's aimed left attack (its first frame is the aimed hold).
fn family_aimed_fire(
    candidates: &[WeaponClipCandidate],
    source_paths: &[String],
) -> Result<Option<WeaponClipCandidate>, ConversionError> {
    use WeaponClipAction::*;
    if candidates.iter().any(|candidate| matches!(candidate.action, AimIronSights | AttackIronSights | AttackLoopIronSights)) {
        return Ok(None);
    }
    let Some(aim) = candidates.iter().find(|candidate| candidate.action == Aim) else {
        return Ok(None);
    };
    let Some(prefix) = aim.source_path.to_ascii_lowercase().strip_suffix("aim.kf").map(str::to_string) else {
        return Ok(None);
    };
    let attack = candidates.iter().find(|candidate| matches!(candidate.action, Attack | AttackLoop));
    let stand_in = WeaponClipCandidate {
        source_path: format!("{prefix}attackleftis.kf"),
        action: AttackIronSights,
        playback_speed: attack.map_or(aim.playback_speed, |attack| attack.playback_speed),
        optional: true,
    };
    resolve_weapon_clip_candidate(&stand_in, source_paths)
}

/// Fire with no aimed version would play the FO4 donor's aimed fire, which holds a FO4 gun elsewhere, so the gun jumps at
/// every shot. The hip fire moves into the set's aimed hold by the camera-space move taking its first frame's weapon to the hold's.
fn sighted_fire_from_hip_fire(
    pending: &mut Vec<PendingClip>,
    target: &havok_native::animation::pose::PoseSkeleton,
    receipts: &mut Vec<serde_json::Value>,
) -> Result<(), ConversionError> {
    let Some(hold) = ["WPNIdleSighted", "WPNFireSingleSighted", "WPNFireAutoSighted"]
        .into_iter()
        .find_map(|name| staged_clip(pending, name))
        .and_then(|clip| super::weapon_retarget::weapon_in_camera(clip, target))
    else {
        return Ok(());
    };
    for (hip, aimed) in [("WPNFireSingleReady", "WPNFireSingleSighted"), ("WPNFireAutoReady", "WPNFireAutoSighted")] {
        if staged_clip(pending, aimed).is_some() {
            continue;
        }
        let Some((path, fire)) = pending
            .iter()
            .find(|(path, _, _)| path.ends_with(&format!("/{hip}.hkx")))
            .map(|(path, clip, _)| (path.clone(), clip.clone()))
        else {
            continue;
        };
        let Some(start) = super::weapon_retarget::weapon_in_camera(&fire, target) else { continue };
        let mut clip = fire;
        let correction = super::weapon_retarget::rigid_mul(&hold, &super::weapon_retarget::rigid_inverse(&start));
        super::weapon_retarget::move_rig_in_camera_space(&mut clip, target, &correction)?;
        pending.push((path.replace(&format!("/{hip}.hkx"), &format!("/{aimed}.hkx")), clip, None));
        receipts.push(json!({"synthesized":aimed,"from":hip,"moved_into":"aimed hold"}));
    }
    Ok(())
}

/// FNV/FO3 have no aimed two-handed-handle clips (no `2hhaimis`): aiming only zooms the hip hold. Without ours, FO4's
/// aimed states play the FO4 minigun's own aim, off ours. Each sighted name with a full (non-additive) clip in FO4's
/// Minigun/GripHeavy folders plays its hip clip unmoved: in 1P after the sighted holds are centred, in 3P under FO4's aimed camera.
fn hip_clips_when_aimed(pending: &mut Vec<PendingClip>, receipts: &mut Vec<serde_json::Value>, first: bool) {
    for (hip, aimed) in [
        ("WPNIdleReady", "WPNIdleSighted"),
        ("WPNIdleReady", "WPNIdleSightedWobble"),
        ("WPNFireSingleReady", "WPNFireSingleSighted"),
        ("WPNFireAutoReady", "WPNFireAutoSighted"),
        ("WPNChargeUp", "WPNChargeUpSighted"),
        ("WPNChargeDown", "WPNChargeDownSighted"),
    ] {
        if staged_clip(pending, aimed).is_some() {
            continue;
        }
        let Some((path, clip)) = pending.iter().rev().find(|(path, _, _)| path.ends_with(&format!("/{hip}.hkx"))).map(|(path, clip, _)| (path.clone(), clip.clone())) else {
            continue;
        };
        let camera = (!first).then(|| [aimed.to_string(), aimed.to_string(), "WPNIdleReady".to_string()]);
        pending.push((path.replace(&format!("/{hip}.hkx"), &format!("/{aimed}.hkx")), clip, camera));
        receipts.push(json!({"synthesized":aimed,"from":hip,"moved_into":"none (aiming zooms the hip hold)"}));
    }
}

/// FO3 aims by zooming: its 1P aimed holds keep the gun right of the camera and pistols turned off its axis, where FNV's
/// and FO4's put the barrel down it. Every sighted clip of the set moves by the one camera-space correction that centres
/// the set's aimed hold, so its aimed fire still starts from the idle. With `sights` (the set's gun, `source_weapon_points`)
/// the hold also moves up or down until the gun's highest point along its middle is on the axis, since FO3 never lined
/// sights up. FNV's holds are left alone. Each gun's own sight line is its WEAP's ZOOM offset (`sight_camera_offset`).
fn center_sighted_holds(
    pending: &mut [PendingClip],
    target: &havok_native::animation::pose::PoseSkeleton,
    sights: Option<&[[f32; 3]]>,
    receipts: &mut Vec<serde_json::Value>,
) -> Result<(), ConversionError> {
    let Some(hold) = aimed_hold(pending) else {
        return Ok(());
    };
    let Some(mut correction) = super::weapon_retarget::sight_alignment(hold, target) else {
        return Ok(());
    };
    let lift = sights.zip(super::weapon_retarget::weapon_in_camera(hold, target)).and_then(|(points, held)| {
        sight_lift(&super::weapon_retarget::rigid_mul(&correction, &held), points)
    });
    if let Some(lift) = lift {
        correction.1[1] += lift;
    }
    let mut moved = Vec::new();
    for (path, clip, _) in pending.iter_mut() {
        let name = path.rsplit('/').next().unwrap_or(path);
        if name.to_ascii_lowercase().contains("sighted") {
            super::weapon_retarget::move_rig_in_camera_space(clip, target, &correction)?;
            moved.push(name.to_string());
        }
    }
    receipts.push(json!({"centred_sighted_clips":moved,"camera_space_move":correction.1,"turn":correction.0,"sight_lift":lift}));
    Ok(())
}

/// FO4's iron-sight ZOOMs (`ZM_Default`, `ZM_HuntingRifle`), the ones the WEAP rule gives an unscoped legacy gun.
const IRON_SIGHT_ZOOMS: [u32; 2] = [0x04_B246, 0x1E_C01E];

/// Points an iron-sighted `weapon`'s WZMD at a ZOOM carrying its `sight_camera_offset` (one per offset to 0.01 units, named for
/// the first weapon that takes it, other fields `ZM_Default`'s). A gun already on its line, or with a scope, keeps its ZOOM. Returns the EditorID.
fn set_sight_zoom(
    weapon: &mut Record,
    offset: [f32; 3],
    eid: &str,
    zooms: &mut BTreeMap<[i32; 3], (FormKey, Record)>,
    mapper: &mut FormKeyMapper<'_>,
) -> Result<Option<String>, ConversionError> {
    let interner = mapper.interner;
    let Some(entry) = weapon.fields.iter_mut().find(|entry| entry.sig.0 == *b"WZMD") else { return Ok(None) };
    let FieldValue::FormKey(zoom) = &mut entry.value else { return Ok(None) };
    let fallout4 = interner.resolve(zoom.plugin).is_some_and(|plugin| plugin.eq_ignore_ascii_case("Fallout4.esm"));
    if !fallout4 || !IRON_SIGHT_ZOOMS.contains(&zoom.local) {
        return Ok(None);
    }
    let key = offset.map(|value| (value * 100.0).round() as i32);
    if key.iter().all(|value| value.abs() < 5) {
        zoom.local = IRON_SIGHT_ZOOMS[0];
        return Ok(None);
    }
    let form_key = match zooms.get(&key) {
        Some((form_key, _)) => *form_key,
        None => crate::fixups::allocate_keyed(mapper, "ZOOM.sight", format_args!("{}|{}|{}", key[0], key[1], key[2]))
            .map_err(|error| ConversionError::InvalidData(error.to_string()))?,
    };
    let (form_key, record) = zooms.entry(key).or_insert_with(|| {
        let mut record = Record::new(SigCode(*b"ZOOM"), form_key);
        let eid = interner.intern(eid);
        record.eid = Some(eid);
        let mut gnam = Vec::with_capacity(24);
        gnam.extend_from_slice(&[0; 12]);
        for value in key {
            gnam.extend_from_slice(&(value as f32 / 100.0).to_le_bytes());
        }
        for (sig, value) in [(*b"EDID", FieldValue::String(eid)), (*b"GNAM", FieldValue::Bytes(smallvec::SmallVec::from_slice(&gnam)))] {
            record.fields.push(conv_legacy_model::record::FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(sig), value });
        }
        (form_key, record)
    });
    *zoom = *form_key;
    Ok(record.eid.and_then(|eid| interner.resolve(eid)).map(str::to_string))
}

/// FO4 sets the 1P view's FOV with `Camera Control` in each clip; a source clip has none, so the view pumps as aimed
/// clips swap. Each clip without the channel takes FO4's own clip of its name's (`fo4_track`); one FO4 lacks keeps none.
fn key_first_person_fov(
    pending: &mut [PendingClip],
    mut fo4_track: impl FnMut(&str) -> Result<VanillaTrack, ConversionError>,
) -> Result<(), ConversionError> {
    for (path, clip, _) in pending.iter_mut() {
        if clip.channels.iter().any(|channel| channel.bone_name == "Camera Control") {
            continue;
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        if let Some(track) = fo4_track(name.strip_suffix(".hkx").unwrap_or(name))? {
            super::starfield_weapons::key_camera(clip, "Camera Control", &track);
        }
    }
    Ok(())
}

/// The set's aimed hold: its aimed idle, else the first frame of its aimed fire.
fn aimed_hold(pending: &[PendingClip]) -> Option<&super::AnimationClip> {
    ["WPNIdleSighted", "WPNFireSingleSighted", "WPNFireAutoSighted"].into_iter().find_map(|name| staged_clip(pending, name))
}

/// How far up (camera y) `weapon`, held at `held` in the 1P camera's space (x right, y up, z back), moves to put its
/// highest point on the camera's axis. Only the gun's middle and what lies 10 units or more ahead count (not side-mounted parts or the stock).
fn sight_lift(held: &super::weapon_retarget::Rigid, weapon: &[[f32; 3]]) -> Option<f32> {
    weapon
        .iter()
        .map(|point| {
            let turned = havok_native::animation::pose::quat_rotate(&held.0, point);
            std::array::from_fn::<f32, 3, _>(|axis| turned[axis] + held.1[axis])
        })
        .filter(|point| point[0].abs() < 3.0 && -point[2] > 10.0)
        .map(|point| point[1])
        .reduce(f32::max)
        .map(|top| -top)
}

pub(super) struct SourceWeapon {
    points: Vec<[f32; 3]>,
    /// FNV's `##SightingNode` (some name it `SightingNode`): aimed, the eye sits there looking down the barrel. FO3 models have none.
    sighting_node: Option<[f32; 3]>,
}

/// A legacy weapon model's vertices in the frame its converted NIF gives the FO4 `Weapon` bone: the source geometry under
/// the root, through each node's transform, turned by `LegacyWeaponBasis` (`nif_core::legacy_weapon`) and scaled like the clips.
fn source_weapon_points(source_roots: &[PathBuf], model: &str, scale: f32) -> Result<SourceWeapon, ConversionError> {
    let path = resolve_source(source_roots, &format!("meshes/{model}"))?;
    let nif = nif_core_native::model::NifFile::from_bytes(&source_vfs::read(path).map_err(ConversionError::external)?, None)
        .map_err(ConversionError::external)?;
    Ok(weapon_points(&nif, scale))
}

/// `source_weapon_points` of a loaded model. Only drawn shapes count: Gamebryo draws none without a shader property and
/// the NIF conversion drops them (`drop_shaderless_shapes`), so a bare shaderless pole is no part of the gun's top.
fn weapon_points(nif: &nif_core_native::model::NifFile, scale: f32) -> SourceWeapon {
    use nif_core_native::operations::access::{array, rotation_rows, vec3_lenient};
    // A node maps a child point p to translation + scale * sum_r p[r] * rotation[r] (rows are its axes).
    type Node = ([[f64; 3]; 3], [f64; 3], f64);
    let apply = |(rotation, translation, scale): &Node, p: [f64; 3]| -> [f64; 3] {
        std::array::from_fn(|axis| translation[axis] + scale * (0..3).map(|row| p[row] * rotation[row][axis]).sum::<f64>())
    };
    let block_ref = |value: &nif_core_native::model::NifValue| usize::try_from(value.as_i64()).ok();
    let mut points = Vec::new();
    let mut sighting_node = None;
    let mut stack: Vec<(usize, Option<Node>)> = vec![(0, None)];
    while let Some((id, parent)) = stack.pop() {
        let Some(block) = nif.blocks.get(id) else { continue };
        if block.get_field("Rotation").is_none() {
            continue;
        }
        let here = match parent {
            None => ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3], 1.0),
            Some(parent) => {
                let rotation = rotation_rows(block.get_field("Rotation"));
                let scale = block.get_field("Scale").and_then(nif_core_native::operations::access::num).unwrap_or(1.0);
                let rows = std::array::from_fn(|row| apply(&(parent.0, [0.0; 3], 1.0), rotation[row]));
                (rows, apply(&parent, vec3_lenient(block.get_field("Translation"))), parent.2 * scale)
            }
        };
        if block.get_field("Name").and_then(nif_core_native::operations::shape_geometry::value_string).is_some_and(|name| name.trim_start_matches('#') == "SightingNode") {
            sighting_node = Some(here.1);
        }
        let drawn = array(block.get_field("Properties"))
            .iter()
            .filter_map(block_ref)
            .filter_map(|property| nif.blocks.get(property))
            .any(|property| property.type_name.contains("Shader"));
        if let Some(data) = block.get_field("Data").and_then(block_ref).and_then(|data| nif.blocks.get(data)).filter(|_| drawn) {
            points.extend(array(data.get_field("Vertices")).iter().map(|vertex| apply(&here, vec3_lenient(Some(vertex)))));
        }
        stack.extend(array(block.get_field("Children")).iter().filter_map(block_ref).map(|child| (child, Some(here))));
    }
    let basis = |[x, y, z]: [f64; 3]| [z as f32, x as f32, y as f32].map(|value| scale * value);
    SourceWeapon { points: points.into_iter().map(basis).collect(), sighting_node: sighting_node.map(basis) }
}

/// The ZOOM camera offset (FO4's 1P camera: x right, y forward, z up) that puts the eye on `weapon`'s sight line while
/// the set's aimed hold holds it at `held` (x right, y up, z back): down the barrel through its `##SightingNode` as FNV
/// aims, else over its top (`sight_lift`, FO3). None when the barrel does not point ahead.
fn sight_camera_offset(held: &super::weapon_retarget::Rigid, weapon: &SourceWeapon) -> Option<[f32; 3]> {
    use havok_native::animation::pose::quat_rotate;
    let barrel = quat_rotate(&held.0, &[0.0, 1.0, 0.0]);
    if barrel[2] > -0.9 {
        return None;
    }
    let on_line = match weapon.sighting_node {
        Some(node) => {
            let turned = quat_rotate(&held.0, &node);
            std::array::from_fn(|axis| turned[axis] + held.1[axis])
        }
        None => [held.1[0], -sight_lift(held, &weapon.points)?, held.1[2]],
    };
    let along = -on_line[2] / barrel[2];
    Some([on_line[0] + along * barrel[0], 0.0, on_line[1] + along * barrel[1]])
}

/// FO3 ships aimed fire for its automatic rifles but no aimed idle, so without a `WPNIdleSighted` the SAPT chain falls through
/// to the FO4 donor's, which lines up a FO4 gun's sights. The aimed fire clip's first frame, before the recoil, is the source's own sighted hold: it is held for the ready idle.
fn sighted_idle_from_sighted_fire(pending: &[PendingClip]) -> Option<super::AnimationClip> {
    if staged_clip(pending, "WPNIdleSighted").is_some() {
        return None;
    }
    let fire = staged_clip(pending, "WPNFireSingleSighted").or_else(|| staged_clip(pending, "WPNFireAutoSighted"))?;
    Some(held_first_frame(fire, staged_clip(pending, "WPNIdleReady")))
}

/// `fire`'s first frame, before the recoil, held for `idle`'s length and loop.
fn held_first_frame(fire: &super::AnimationClip, idle: Option<&super::AnimationClip>) -> super::AnimationClip {
    let mut clip = fire.clone();
    clip.duration = idle.map_or(fire.duration, |idle| idle.duration);
    if let Some(idle) = idle {
        clip.cycle_type = idle.cycle_type.clone();
    }
    let duration = clip.duration;
    let hold = |keys: &mut Vec<super::AnimationKeyframe>| {
        if let Some(first) = keys.first().cloned() {
            *keys = vec![
                super::AnimationKeyframe { time: 0.0, ..first.clone() },
                super::AnimationKeyframe { time: duration, ..first },
            ];
        }
    };
    for channel in &mut clip.channels {
        hold(&mut channel.rotations);
        hold(&mut channel.translations);
        hold(&mut channel.scales);
    }
    for channel in &mut clip.float_channels {
        hold(&mut channel.keyframes);
    }
    clip.events.clear();
    clip
}

/// FO4 turns an actor's spine by the angle from the gun in `DirectAt_CapturePose_*` to the target, on top of the clip playing. FO4's own is its
/// ready idle, which holds the gun as its fire does. FNV/FO3 carry a ready gun low and raise it to fire, so theirs is the fire's first frame:
/// measured from the low carry, every shot went as far over the target as the carry is under it.
fn aim_reference_from_fire(pending: &mut Vec<PendingClip>) {
    let Some(folder) = pending.first().and_then(|(path, _, _)| path.rsplit_once('/')).map(|(folder, _)| folder.to_string()) else { return };
    for (name, idle, single, auto) in [
        ("DirectAt_CapturePose_ReadyState", "WPNIdleReady", "WPNFireSingleReady", "WPNFireAutoReady"),
        ("DirectAt_CapturePose_SneakState", "SneakWPNIdleReady", "SneakWPNFireSingleReady", "SneakWPNFireAutoReady"),
    ] {
        let Some(fire) = staged_clip(pending, single).or_else(|| staged_clip(pending, auto)) else { continue };
        let clip = held_first_frame(fire, staged_clip(pending, idle));
        pending.push((format!("{folder}/{name}.hkx"), clip, None));
    }
}

/// FNV/FO3 move a gun in 3P by playing the aim over shared leg cycles, so a set has no locomotion and FO4's own walks,
/// runs, sprint, jumps and turns play instead, with FO4's arms and bind `Weapon` under the hand. Each such clip in the
/// donor folders (the first folder's wins) is staged as `hold_upper_body` of it under its own name, keeping FO4's camera:
/// `WPNSightedAdd` on our aimed hold, sneak clips on our sneak hold, the rest on our ready hold. The cloned graph has
/// `WPNSightedAdd` drive the upper body alone (`weapon_actor_graph::bind_sighted_add_to_upper_body`); FO4 blends it evenly over the body.
// shortcut: each set decodes its donors' FO4 clips again (~1-2 s of a regen); memoize per family if it grows.
fn hold_through_3p_locomotion(
    pending: &mut Vec<PendingClip>,
    receipts: &mut Vec<serde_json::Value>,
    target_root: &Path,
    donor_paths: &[String],
    one_handed: bool,
    target_record: &havok_native::animation::parsers::SkeletonRecord,
    target_pose: &havok_native::animation::pose::PoseSkeleton,
) -> Result<(), ConversionError> {
    const MOVES: [&str; 10] = [
        "wpnwalk", "wpnrun", "wpnsprint", "turninplace", "wpnsightedadd", "wpnjump", "relaxedturninplace", "sneakwpnwalk",
        "sneakwpnrun", "sneakturninplace",
    ];
    let Some(ready) = staged_clip(pending, "WPNIdleReady").cloned() else { return Ok(()) };
    let sighted = staged_clip(pending, "WPNIdleSighted").cloned().unwrap_or_else(|| ready.clone());
    let sneak = staged_clip(pending, "SneakWPNIdleReady").cloned().unwrap_or_else(|| ready.clone());
    let Some(folder) = pending.first().and_then(|(path, _, _)| path.rsplit_once('/')).map(|(folder, _)| folder.to_string()) else {
        return Ok(());
    };
    let staged: HashSet<String> =
        pending.iter().filter_map(|(path, _, _)| path.rsplit_once('/')).map(|(_, file)| file.to_ascii_lowercase()).collect();
    let mut moves = BTreeMap::new();
    for donor in donor_paths {
        let Ok(entries) = source_vfs::read_dir(target_root.join("meshes").join(donor.replace('\\', "/"))) else { continue };
        for path in entries {
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()).map(str::to_ascii_lowercase) else { continue };
            if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("hkx"))
                && MOVES.iter().any(|prefix| stem.starts_with(prefix))
                && !staged.contains(&format!("{stem}.hkx"))
            {
                moves.entry(stem).or_insert(path);
            }
        }
    }
    let mut clips = BTreeMap::new();
    for (name, path) in moves {
        if let Some(clip) = load_vanilla_clip(&path, target_record, &ready)? {
            clips.insert(name, (path, clip));
        }
    }
    for (name, (path, vanilla)) in &clips {
        let hold = if name.contains("sighted") {
            &sighted
        } else if name.starts_with("sneak") {
            &sneak
        } else {
            &ready
        };
        // Our gun stays up while FO4's relaxed walks lower theirs, and FO4's ready walks keep the left hand on the gun, so each
        // takes the other's half; the two step in phase.
        let twin = |own: &str, other: &str| clips.get(&name.replace(own, other)).map_or(vanilla, |(_, clip)| clip);
        let trunk = if name.contains("jump") {
            Trunk::Jump
        } else if ["walk", "run", "sprint"].iter().any(|gait| name.contains(gait)) {
            Trunk::Gait { trunk: twin("relaxed", "ready"), free_arm: one_handed.then(|| twin("ready", "relaxed")) }
        } else {
            Trunk::Held
        };
        let mut hybrid = hold_upper_body(vanilla, hold, target_pose, trunk)?;
        // The decoded tracks drop the reference frame FO4 moves a 3P actor by (AnimationSpeedInfo is built from it).
        let bytes = source_vfs::read(path).map_err(ConversionError::external)?;
        if let Some(travel) = super::skyrim_weapons::ranged::vanilla_travel(&bytes)? {
            super::skyrim_weapons::ranged::carry_travel(&mut hybrid, &travel, target_pose)?;
        }
        pending.push((format!("{folder}/{name}.hkx"), hybrid, Some([name.clone(), name.clone(), "WPNIdleReady".into()])));
        receipts.push(json!({"hybrid_3p":name,"vanilla":path.to_string_lossy()}));
    }
    Ok(())
}

const TRUNK_BONES: [&str; 5] = ["Spine1", "Spine2", "Chest", "Neck", "Head"];
const FREE_ARM_BONES: [&str; 3] = ["LArm_Collarbone", "LArm_UpperArm", "LArm_ForeArm1"];

/// How a 3P hold's trunk moves over FO4's legs.
#[derive(Clone, Copy)]
enum Trunk<'a> {
    /// Still, as in a standing turn, whose feet catch up under the aim.
    Held,
    /// As the clip's own, away from its first frame, carrying the arms.
    Jump,
    /// As `trunk`'s, about its cycle's mean, under hands that keep the gun where the hold has it over the COM, as FO4's do.
    /// A one-handed gun's left arm swings as `free_arm`'s. Both clips step in time with the walk.
    Gait { trunk: &'a super::AnimationClip, free_arm: Option<&'a super::AnimationClip> },
}

/// `vanilla` (legs, pelvis, camera, events, length) with every bone from Spine1 down at `hold`'s first frame, as FNV/FO3 hold their 3P aim over
/// a walk. The trunk takes FO4's turns in actor space: FO4's spine turns against its COM, which stays still here, so its local turns would
/// twist the trunk the other way. Bones `hold` leaves unkeyed stay unkeyed.
/// FO4's COM is turned from ours, so when `hold` keys Spine1's parent it keeps `hold`'s turn throughout (and `vanilla`'s bob), while its other children (the pelvis) keep their place.
fn hold_upper_body(
    vanilla: &super::AnimationClip,
    hold: &super::AnimationClip,
    target: &havok_native::animation::pose::PoseSkeleton,
    trunk: Trunk,
) -> Result<super::AnimationClip, ConversionError> {
    use super::weapon_retarget::{pin_hands, sample_pose_sorted, sorted_channels};
    use havok_native::animation::pose::{quat_conjugate, quat_mul, quat_normalize, quat_rotate};
    let index_of = |name: &str| target.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case(name));
    let spine = index_of("Spine1").ok_or(ConversionError::InvalidData("3P hold locomotion requires bone Spine1".into()))?;
    let parent = |index: usize| usize::try_from(target.parent_indices[index]).ok();
    let upper_body = |mut index: usize| loop {
        if index == spine {
            break true;
        }
        match parent(index) {
            Some(parent) => index = parent,
            None => break false,
        }
    };
    let held = super::weapon_retarget::sample_pose(hold, target, 0.0);
    let held_model = held.clone().all_model();
    let values = |array: &[f32]| array.iter().map(|&v| f64::from(v)).collect::<Vec<_>>();
    let keyed = |index: usize, clip: &super::AnimationClip| clip.channels.iter().any(|channel| channel.bone_name.eq_ignore_ascii_case(&target.bone_names[index]));
    let frames = super::target_sample_count(vanilla.duration, 30.0).max(2);
    let model_turns = |clip: &super::AnimationClip| -> Vec<Vec<[f32; 4]>> {
        let sorted = sorted_channels(clip);
        (0..frames)
            .map(|frame| {
                let time = clip.duration * frame as f64 / (frames - 1) as f64;
                sample_pose_sorted(clip, &sorted, target, time).all_model().iter().map(|bone| bone.rotation).collect()
            })
            .collect()
    };
    // Each frame's turn away from the clip's middle (or start), which goes on top of the hold.
    let sways = |turns: &[[f32; 4]]| -> Vec<[f32; 4]> {
        let middle = if matches!(trunk, Trunk::Gait { .. }) {
            let sum = turns[..frames - 1].iter().fold([0.0f32; 4], |sum, turn| {
                let sign = if (0..4).map(|k| turn[k] * turns[0][k]).sum::<f32>() < 0.0 { -1.0 } else { 1.0 };
                std::array::from_fn(|k| sum[k] + sign * turn[k])
            });
            quat_normalize(&sum)
        } else {
            turns[0]
        };
        turns.iter().map(|turn| quat_mul(turn, &quat_conjugate(&middle))).collect()
    };
    let bones = |names: &[&str]| names.iter().filter_map(|name| index_of(name)).filter(|&bone| keyed(bone, hold)).collect::<Vec<_>>();
    let (swaying, free_arm) = match trunk {
        Trunk::Held => (None, None),
        Trunk::Jump => (Some(vanilla), None),
        Trunk::Gait { trunk, free_arm } => (Some(trunk), free_arm),
    };
    let mut sway = HashMap::<usize, Vec<[f32; 4]>>::new();
    if let Some(clip) = swaying {
        let turns = model_turns(clip);
        for bone in bones(&TRUNK_BONES) {
            sway.insert(bone, sways(&turns.iter().map(|pose| pose[bone]).collect::<Vec<_>>()));
        }
    }
    if let (Some(clip), Some(chest)) = (free_arm, index_of("Chest").filter(|chest| sway.contains_key(chest))) {
        let theirs = model_turns(clip);
        let their_chest = sways(&theirs.iter().map(|pose| pose[chest]).collect::<Vec<_>>());
        for bone in bones(&FREE_ARM_BONES) {
            let arm = sways(&theirs.iter().map(|pose| pose[bone]).collect::<Vec<_>>());
            let on_our_chest = (0..frames).map(|frame| quat_mul(&sway[&chest][frame], &quat_mul(&quat_conjugate(&their_chest[frame]), &arm[frame])));
            sway.insert(bone, on_our_chest.collect());
        }
    }
    let base = parent(spine);
    let mut rotations = HashMap::<usize, Vec<[f32; 4]>>::new();
    for (frame, mut model) in model_turns(vanilla).into_iter().enumerate() {
        if let Some(base) = base.filter(|&base| keyed(base, hold)) {
            let above = parent(base).map_or([0.0, 0.0, 0.0, 1.0], |above| model[above]);
            model[base] = quat_mul(&above, &held.local_at(base).rotation);
        }
        for bone in (0..target.bone_count()).filter(|&bone| upper_body(bone)) {
            let above = parent(bone).map_or([0.0, 0.0, 0.0, 1.0], |above| model[above]);
            let local = sway.get(&bone).map_or(held.local_at(bone).rotation, |sway| {
                quat_normalize(&quat_mul(&quat_conjugate(&above), &quat_mul(&sway[frame], &held_model[bone].rotation)))
            });
            model[bone] = quat_normalize(&quat_mul(&above, &local));
            rotations.entry(bone).or_default().push(local);
        }
    }
    let mut hybrid = vanilla.clone();
    hybrid.channels.retain(|channel| index_of(&channel.bone_name).is_none_or(|index| !upper_body(index)));
    for channel in &hold.channels {
        if let Some(index) = index_of(&channel.bone_name).filter(|&index| upper_body(index)) {
            let pose = held.local_at(index);
            let key = |time: f64, value: Vec<f64>| super::AnimationKeyframe { time, value, interpolation: super::Interpolation::Linear };
            let still = |value: Vec<f64>| [0.0, vanilla.duration].map(|time| key(time, value.clone())).to_vec();
            hybrid.channels.push(super::BoneChannel {
                bone_name: channel.bone_name.clone(),
                rotations: rotations[&index].iter().enumerate().map(|(frame, turn)| key(vanilla.duration * frame as f64 / (frames - 1) as f64, values(turn))).collect(),
                translations: still(values(&pose.translation)),
                scales: still(values(&pose.scale)),
            });
        }
    }
    let Some(base) = base.filter(|&base| keyed(base, hold)) else { return Ok(hybrid) };
    let moved: Vec<_> = std::iter::once(base)
        .chain((0..target.bone_count()).filter(|&index| index != spine && parent(index) == Some(base)))
        .map(|index| (index, vanilla.channels.iter().find(|channel| channel.bone_name.eq_ignore_ascii_case(&target.bone_names[index]))))
        .collect();
    let sample = |(index, channel): (usize, Option<&super::BoneChannel>), time: f64| {
        channel.map_or_else(|| target.reference_local[index].clone(), |channel| super::weapon_retarget::sample_channel(channel, &target.reference_local[index], time))
    };
    let mut times: Vec<f64> =
        moved.iter().filter_map(|(_, channel)| *channel).flat_map(|channel| channel.rotations.iter().chain(&channel.translations).map(|key| key.time)).chain([0.0]).collect();
    times.sort_by(f64::total_cmp);
    times.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let turn = held.local_at(base).rotation;
    let rebased: Vec<_> = moved
        .iter()
        .map(|&(index, channel)| {
            let mut rebased = super::BoneChannel { bone_name: target.bone_names[index].clone(), rotations: Vec::new(), translations: Vec::new(), scales: Vec::new() };
            for &time in &times {
                let own = sample(moved[0], time).rotation;
                let local = sample((index, channel), time);
                // The parent turns by `turn`, not `own`; a child of it is turned back by the difference.
                let back = quat_mul(&quat_conjugate(&turn), &own);
                let (rotation, translation) =
                    if index == base { (turn, local.translation) } else { (quat_mul(&back, &local.rotation), quat_rotate(&back, &local.translation)) };
                let key = |value: Vec<f64>| super::AnimationKeyframe { time, value, interpolation: super::Interpolation::Linear };
                rebased.rotations.push(key(values(&rotation)));
                rebased.translations.push(key(values(&translation)));
                rebased.scales.push(key(values(&local.scale)));
            }
            rebased
        })
        .collect();
    hybrid.channels.retain(|channel| !rebased.iter().any(|own| own.bone_name.eq_ignore_ascii_case(&channel.bone_name)));
    hybrid.channels.extend(rebased);
    if let (Trunk::Gait { .. }, [Some(right), Some(left)]) = (trunk, ["RArm_Hand", "LArm_Hand"].map(index_of)) {
        pin_hands(&mut hybrid, target, |_, _, side, world| {
            (side == 0 || free_arm.is_none()).then(|| {
                let hand = &held_model[[right, left][side]];
                (std::array::from_fn(|axis| world[base].translation[axis] + hand.translation[axis] - held_model[base].translation[axis]), Some(hand.rotation))
            })
        })?;
    }
    Ok(hybrid)
}

fn staged_clip<'a>(
    pending: &'a [(String, super::AnimationClip, Option<[String; 3]>)],
    name: &str,
) -> Option<&'a super::AnimationClip> {
    let file = format!("/{name}.hkx");
    pending.iter().rev().find(|(path, _, _)| path.ends_with(&file)).map(|(_, clip, _)| clip)
}

/// An FNV 1P locomotion KF over the aim it plays under: its own tracks (FNV ranks them above the aim's few shared ones),
/// its length, loop and keys, and the aim's arms held at their first frame so the cycle loops cleanly.
fn layer_locomotion(aim: super::AnimationClip, mut locomotion: super::AnimationClip) -> super::AnimationClip {
    for mut channel in aim.channels {
        if locomotion.channels.iter().any(|own| own.bone_name.eq_ignore_ascii_case(&channel.bone_name)) {
            continue;
        }
        for keys in [&mut channel.rotations, &mut channel.translations, &mut channel.scales] {
            keys.truncate(1);
        }
        locomotion.channels.push(channel);
    }
    locomotion
}

/// FO4's own 1P clips of the gun actions no source gun has (bash, lowered gun, landing, grenade and mine throws).
const HELD_ACTION_CLIPS: [&str; 6] = ["WPNMelee", "WPNIdleGunDown", "WPNRunGunDown", "WPNJumpImpactLand", "WPNGrenadeThrow", "WPNMineThrow"];

/// How far FO4's left hand leaves its gun before a one-handed hold's free hand has come off its rest to follow it.
const FREE_HAND_UNITS: f32 = 8.0;

/// FO4's own 1P clip of a gun action the source has none of (`HELD_ACTION_CLIPS`) carrying our hold. Played as it is,
/// it holds FO4's gun, and FO4's local-space crossfade back to our idle sweeps each wrist on its own arc. So each body
/// bone is our idle hold's first frame moved by FO4's own motion from its ready idle (`fo4_idle`), and `pin_hands` reaches
/// the arms: the right hand takes the gun through FO4's gun motion in the camera's view; a two-handed hold's left hand stays
/// on our gun, moved as far as FO4's leaves FO4's, and a one-handed one hangs from its shoulder until FO4's lets go (`FREE_HAND_UNITS`).
fn held_action_hybrid(
    vanilla: &super::AnimationClip,
    fo4_idle: &super::AnimationClip,
    hold: &super::AnimationClip,
    target: &havok_native::animation::pose::PoseSkeleton,
) -> Result<super::AnimationClip, ConversionError> {
    use super::weapon_retarget::{Rigid, pin_hands, rigid_inverse, rigid_mul, sample_pose};
    use havok_native::animation::pose::{QsTransform, quat_conjugate, quat_mul, quat_normalize};
    let bone = |name: &str| {
        target.bone_names.iter().position(|bone| bone == name).ok_or_else(|| ConversionError::InvalidData(format!("held action requires bone {name}")))
    };
    let (camera, weapon, com, spine) = (bone("Camera")?, bone("Weapon")?, bone("COM")?, bone("Spine1")?);
    let hands = [bone("RArm_Hand")?, bone("LArm_Hand")?];
    let rigid = |t: &QsTransform| -> Rigid { (t.rotation, t.translation) };
    let relative = |world: &[QsTransform], from: usize, to: usize| rigid_mul(&rigid_inverse(&rigid(&world[from])), &rigid(&world[to]));
    let held_pose = sample_pose(hold, target, 0.0);
    let held_world = held_pose.clone().all_model();
    let held = relative(&held_world, camera, weapon);
    let gun_to_hands = hands.map(|hand| relative(&held_world, weapon, hand));
    let idle_pose = sample_pose(fo4_idle, target, 0.0);
    let idle_world = idle_pose.clone().all_model();
    let (rest, rest_left) = (relative(&idle_world, camera, weapon), relative(&idle_world, weapon, hands[1]));
    // FNV's pistols hold the left hand down by the side, behind the eye; a hand on the gun is ahead of it.
    let two_handed = relative(&held_world, camera, hands[1]).1[2] < 0.0;
    let left_arm = [bone("LArm_UpperArm")?, bone("LArm_ForeArm1")?];
    let collar = usize::try_from(target.parent_indices[left_arm[0]]).map_err(|_| ConversionError::InvalidData("LArm_UpperArm has no parent".into()))?;
    let hanging = relative(&held_world, collar, hands[1]);
    let distance = |a: [f32; 3], b: [f32; 3]| (0..3).map(|axis| (a[axis] - b[axis]).powi(2)).sum::<f32>().sqrt();
    let [shoulder, elbow, wrist] = [left_arm[0], left_arm[1], hands[1]].map(|index| held_world[index].translation);
    let left_reach = distance(shoulder, elbow) + distance(elbow, wrist) - 1.0e-2;
    let body = |mut index: usize| loop {
        if index == spine || index == com {
            break true;
        }
        match usize::try_from(target.parent_indices[index]) {
            Ok(parent) if parent != com => index = parent,
            _ => break index == com,
        }
    };
    let frames = (vanilla.duration * 30.0).round().max(1.0) as usize;
    let times: Vec<f64> = (0..=frames).map(|frame| (frame as f64 / 30.0).min(vanilla.duration)).collect();
    let key = |time: f64, value: &[f32]| super::AnimationKeyframe { time, value: value.iter().map(|&v| f64::from(v)).collect(), interpolation: super::Interpolation::Linear };
    let fo4_poses: Vec<_> = times.iter().map(|&time| sample_pose(vanilla, target, time)).collect();
    let keyed = |clip: &super::AnimationClip, index: usize| clip.channels.iter().any(|channel| channel.bone_name == target.bone_names[index]);
    let mut hybrid = vanilla.clone();
    hybrid.channels.retain(|channel| target.bone_names.iter().position(|bone| *bone == channel.bone_name).is_none_or(|index| !body(index)));
    // Keyed at every frame, which `pin_hands` rewrites; a bone neither clip keys stays unkeyed.
    for index in (0..target.bone_count()).filter(|&index| body(index) && (keyed(hold, index) || keyed(vanilla, index))) {
        let (ours, idle) = (held_pose.local_at(index), idle_pose.local_at(index));
        let moved: Vec<Rigid> = fo4_poses
            .iter()
            .map(|pose| {
                // FO4's rifle bash shifts its gun in the hand; ours stays in the hand as held.
                if index == weapon {
                    return (ours.rotation, ours.translation);
                }
                let theirs = pose.local_at(index);
                let rotation = quat_normalize(&quat_mul(&ours.rotation, &quat_mul(&quat_conjugate(&idle.rotation), &theirs.rotation)));
                (rotation, std::array::from_fn(|axis| ours.translation[axis] + theirs.translation[axis] - idle.translation[axis]))
            })
            .collect();
        hybrid.channels.push(super::BoneChannel {
            bone_name: target.bone_names[index].clone(),
            rotations: times.iter().zip(&moved).map(|(&time, local)| key(time, &local.0)).collect(),
            translations: times.iter().zip(&moved).map(|(&time, local)| key(time, &local.1)).collect(),
            scales: vec![],
        });
    }
    let fo4: Vec<_> = fo4_poses.into_iter().map(|mut pose| pose.all_model()).collect();
    let guns: Vec<Rigid> = fo4
        .iter()
        .map(|world| {
            let now = relative(world, camera, weapon);
            let turn = quat_mul(&now.0, &quat_conjugate(&rest.0));
            (quat_normalize(&quat_mul(&turn, &held.0)), std::array::from_fn(|axis| held.1[axis] + now.1[axis] - rest.1[axis]))
        })
        .collect();
    let fo4_left = |frame: usize| {
        let into_view = |pose: Rigid| rigid_mul(&rigid_inverse(&rigid(&fo4[frame][camera])), &pose);
        (into_view(rigid(&fo4[frame][hands[1]])), into_view(rigid_mul(&rigid(&fo4[frame][weapon]), &rest_left)))
    };
    let left_on = |frame: usize, gun: &Rigid| -> Rigid {
        let ((theirs, on_theirs), on_gun) = (fo4_left(frame), rigid_mul(gun, &gun_to_hands[1]));
        let turn = quat_mul(&theirs.0, &quat_conjugate(&on_theirs.0));
        (quat_normalize(&quat_mul(&turn, &on_gun.0)), std::array::from_fn(|axis| on_gun.1[axis] + theirs.1[axis] - on_theirs.1[axis]))
    };
    pin_hands(&mut hybrid, target, |frame, _, side, world| {
        let view = rigid(&world[camera]);
        let goal = if side == 0 {
            let mut gun = guns[frame];
            if two_handed {
                // FNV's rifles hold the left hand far up the handguard, where FO4's bash swings it past the arm's reach: the gun stops short there.
                let shoulder = rigid_mul(&rigid_inverse(&view), &(QsTransform::IDENTITY.rotation, world[left_arm[0]].translation)).1;
                let out: [f32; 3] = std::array::from_fn(|axis| left_on(frame, &gun).1[axis] - shoulder[axis]);
                let far = distance(out, [0.0; 3]);
                if far > left_reach {
                    gun.1 = std::array::from_fn(|axis| gun.1[axis] - out[axis] * (far - left_reach) / far);
                }
            }
            rigid_mul(&gun, &gun_to_hands[0])
        } else if two_handed {
            left_on(frame, &relative(world, camera, weapon))
        } else {
            let (theirs, on_theirs) = fo4_left(frame);
            let hanging = rigid_mul(&rigid_inverse(&view), &rigid_mul(&rigid(&world[collar]), &hanging));
            let weight = (distance(theirs.1, on_theirs.1) / FREE_HAND_UNITS).clamp(0.0, 1.0);
            let weight = weight * weight * (3.0 - 2.0 * weight);
            let sign = if (0..4).map(|k| hanging.0[k] * theirs.0[k]).sum::<f32>() < 0.0 { -1.0 } else { 1.0 };
            (
                quat_normalize(&std::array::from_fn(|k| hanging.0[k] * (1.0 - weight) + sign * theirs.0[k] * weight)),
                std::array::from_fn(|axis| hanging.1[axis] * (1.0 - weight) + theirs.1[axis] * weight),
            )
        };
        let goal = rigid_mul(&view, &goal);
        Some((goal.1, Some(goal.0)))
    })?;
    Ok(hybrid)
}

/// One of FO4's own locomotion clips (legs, camera bob, events, length and loop) carrying our FNV hold.
/// FO4 crossfades its states in local space, so every bone from Spine1 down is the hold's first frame: otherwise the two arm
/// chains differ from the idle's and each wrist sweeps its own arc mid-blend, taking the off hand off the gun. COM carries
/// that upper body so the right hand sits at the hold's camera-relative place plus the clip's right-hand swing about its
/// mean. The hold is its first frame (an aim's own sway would jump at every loop); a one-handed grip's free left hand is pinned to the hold plus its own swing.
fn locomotion_hybrid(
    vanilla: &super::AnimationClip,
    hold: &super::AnimationClip,
    target: &havok_native::animation::pose::PoseSkeleton,
    two_handed: bool,
) -> Result<(super::AnimationClip, serde_json::Value), ConversionError> {
    use super::weapon_retarget::{Rigid, pin_hands, rigid_inverse, rigid_mul, sample_pose};
    use havok_native::animation::pose::QsTransform;
    let bone = |name: &str| {
        target
            .bone_names
            .iter()
            .position(|bone| bone == name)
            .ok_or_else(|| ConversionError::InvalidData(format!("locomotion hybrid requires bone {name}")))
    };
    let (camera, weapon, com, spine) = (bone("Camera")?, bone("Weapon")?, bone("COM")?, bone("Spine1")?);
    let hands = [bone("RArm_Hand")?, bone("LArm_Hand")?];
    let rigid = |t: &QsTransform| -> Rigid { (t.rotation, t.translation) };
    let relative = |world: &[QsTransform], from: usize, to: usize| rigid_mul(&rigid_inverse(&rigid(&world[from])), &rigid(&world[to]));
    let times: Vec<f64> = vanilla
        .channels
        .iter()
        .find(|channel| channel.bone_name == "RArm_Hand")
        .ok_or(ConversionError::InvalidData("vanilla locomotion clip does not animate RArm_Hand".into()))?
        .rotations
        .iter()
        .map(|key| key.time)
        .collect();
    let track = |name: &str, poses: &[QsTransform]| {
        let keys = |value: &dyn Fn(&QsTransform) -> Vec<f64>| {
            times
                .iter()
                .zip(poses)
                .map(|(&time, pose)| super::AnimationKeyframe { time, value: value(pose), interpolation: super::Interpolation::Linear })
                .collect::<Vec<_>>()
        };
        super::BoneChannel {
            bone_name: name.to_string(),
            rotations: keys(&|pose| pose.rotation.iter().map(|&v| f64::from(v)).collect()),
            translations: keys(&|pose| pose.translation.iter().map(|&v| f64::from(v)).collect()),
            scales: keys(&|pose| pose.scale.iter().map(|&v| f64::from(v)).collect()),
        }
    };
    let upper_body = |mut index: usize| loop {
        if index == spine {
            break true;
        }
        match usize::try_from(target.parent_indices[index]) {
            Ok(parent) => index = parent,
            Err(_) => break false,
        }
    };
    let index_of = |name: &str| target.bone_names.iter().position(|bone| bone == name);
    let held_pose = sample_pose(hold, target, 0.0);
    let held_world = held_pose.clone().all_model();
    // A bone the hold leaves unkeyed stays unkeyed, as in the idle, rather than taking FO4's key.
    let mut hybrid = vanilla.clone();
    hybrid.channels.retain(|channel| channel.bone_name != "COM" && index_of(&channel.bone_name).is_none_or(|index| !upper_body(index)));
    for held in &hold.channels {
        if let Some(index) = index_of(&held.bone_name).filter(|&index| upper_body(index)) {
            hybrid.channels.push(track(&held.bone_name, &vec![held_pose.local_at(index).clone(); times.len()]));
        }
    }
    let in_camera = |world: &[QsTransform]| -> [Rigid; 2] { [relative(world, camera, hands[0]), relative(world, camera, hands[1])] };
    let vanilla_world: Vec<_> = times.iter().map(|&time| sample_pose(vanilla, target, time).all_model()).collect();
    let swing_source: Vec<_> = vanilla_world.iter().map(|world| in_camera(world)).collect();
    let held = in_camera(&held_world);
    let frames = times.len().max(1) as f32;
    let mean: [[f32; 3]; 2] = std::array::from_fn(|side| {
        std::array::from_fn(|axis| swing_source.iter().map(|frame| frame[side].1[axis]).sum::<f32>() / frames)
    });
    let goal_local = |frame: usize, side: usize| -> Rigid {
        let swing_side = if two_handed { 0 } else { side };
        let (rotation, position) = held[side];
        (rotation, std::array::from_fn(|axis| position[axis] + swing_source[frame][swing_side].1[axis] - mean[swing_side][axis]))
    };
    let carried = rigid_inverse(&relative(&held_world, com, hands[0]));
    let com_poses: Vec<QsTransform> = vanilla_world
        .iter()
        .enumerate()
        .map(|(frame, world)| {
            let parent = usize::try_from(target.parent_indices[com]).map_or(QsTransform::IDENTITY, |parent| world[parent].clone());
            let goal = rigid_mul(&rigid_mul(&rigid(&world[camera]), &goal_local(frame, 0)), &carried);
            let (rotation, translation) = rigid_mul(&rigid_inverse(&rigid(&parent)), &goal);
            QsTransform { rotation, translation, ..held_pose.local_at(com).clone() }
        })
        .collect();
    hybrid.channels.push(track("COM", &com_poses));
    if !two_handed {
        pin_hands(&mut hybrid, target, |frame, _, side, world| {
            (side == 1).then(|| {
                let goal = rigid_mul(&rigid(&world[camera]), &goal_local(frame, 1));
                (goal.1, Some(goal.0))
            })
        })?;
    }
    let distance = |a: &[f32; 3], b: &[f32; 3]| a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f32>().sqrt();
    let (mut ik, mut off_hold, mut weapon_drift, mut left_on_weapon) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut start_end = [[0.0f32; 3]; 2];
    for (frame, &time) in times.iter().enumerate() {
        let world = sample_pose(&hybrid, target, time).all_model();
        for side in 0..2 {
            let achieved = relative(&world, camera, hands[side]).1;
            off_hold = off_hold.max(distance(&achieved, &held[side].1));
            let goal = rigid_mul(&rigid(&world[camera]), &goal_local(frame, side)).1;
            ik = ik.max(distance(&world[hands[side]].translation, &goal));
            if frame == 0 {
                start_end[side] = achieved;
            } else if frame + 1 == times.len() {
                start_end[side] = [distance(&achieved, &start_end[side]), 0.0, 0.0];
            }
        }
        weapon_drift = weapon_drift
            .max(distance(&relative(&world, hands[0], weapon).1, &relative(&held_world, hands[0], weapon).1));
        if two_handed {
            left_on_weapon = left_on_weapon
                .max(distance(&relative(&world, weapon, hands[1]).1, &relative(&held_world, weapon, hands[1]).1));
        }
    }
    let round = |value: f32| (value * 100.0).round() / 100.0;
    Ok((
        hybrid,
        json!({"frames":times.len(),"duration":vanilla.duration,"events":vanilla.events.len(),
            "ik_residual_max":round(ik),"hand_swing_off_hold_max":round(off_hold),
            "weapon_in_right_hand_drift_max":round(weapon_drift),"left_hand_on_weapon_drift_max":round(left_on_weapon),
            "upper_body":"hold","left_hand":if two_handed { "carried with the grip" } else { "pinned to the hold" },
            "loop_closure":[round(start_end[0][0]),round(start_end[1][0])]}),
    ))
}

/// Peak-to-peak travel (game units, largest axis) of `camera` in model space and of `weapon` in
/// camera space over the clip, sampled at 30 Hz.
fn first_person_travel(
    clip: &super::AnimationClip,
    skeleton: &havok_native::animation::pose::PoseSkeleton,
    camera: &str,
    weapon: &str,
) -> Option<[f32; 2]> {
    use super::weapon_retarget::{rigid_inverse, rigid_mul, sample_pose};
    let bone = |name: &str| skeleton.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case(name));
    let (camera, weapon) = (bone(camera)?, bone(weapon)?);
    let samples = super::target_sample_count(clip.duration, 30.0);
    let mut bounds = [[[f32::MAX, f32::MIN]; 3]; 2];
    for sample in 0..samples {
        let time = clip.duration * sample as f64 / (samples - 1).max(1) as f64;
        let world = sample_pose(clip, skeleton, time).all_model();
        let cam = (world[camera].rotation, world[camera].translation);
        let held = rigid_mul(&rigid_inverse(&cam), &(world[weapon].rotation, world[weapon].translation)).1;
        for (bound, point) in bounds.iter_mut().zip([cam.1, held]) {
            for (axis, value) in bound.iter_mut().zip(point) {
                *axis = [axis[0].min(value), axis[1].max(value)];
            }
        }
    }
    Some(bounds.map(|bound| bound.iter().map(|[low, high]| high - low).fold(0.0, f32::max)))
}

/// Rotation the NIF conversion puts under a converted weapon's root (`nif_core::legacy_weapon` `align_gun_axes`: FNV gun
/// +X barrel / +Y up -> FO4 +Y barrel / +Z up). Melee and thrown models already use FO4's axes and are not rotated.
pub(crate) fn legacy_weapon_basis(animation_type: u32) -> [f32; 4] {
    if (3..=9).contains(&animation_type) {
        conv_anims::skeleton::matrix33_to_quat([[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]])
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

/// FO4 / source size ratio the converted weapon is scaled by so it keeps its in-hand size:
/// body height (head) in third person, upper-arm-to-hand length in first person (floating arms).
pub(crate) fn legacy_weapon_scale(
    source: &havok_native::animation::pose::PoseSkeleton,
    target: &havok_native::animation::pose::PoseSkeleton,
    first: bool,
    bones: &SourceBones,
) -> Result<f32, ConversionError> {
    let model = |skeleton: &havok_native::animation::pose::PoseSkeleton, name: &str| {
        let index = skeleton
            .bone_names
            .iter()
            .position(|bone| bone.eq_ignore_ascii_case(name))
            .ok_or_else(|| ConversionError::InvalidData(format!("skeleton has no {name}")))?;
        Ok::<_, ConversionError>(
            havok_native::animation::pose::Pose::from_reference(skeleton.clone()).all_model()[index].translation,
        )
    };
    let size = |skeleton, (a, b): (&str, &str)| -> Result<f32, ConversionError> {
        let (a, b) = (model(skeleton, a)?, model(skeleton, b)?);
        Ok(((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt())
    };
    let ratio = if first {
        size(target, ("RArm_UpperArm", "RArm_Hand"))? / size(source, (bones.upper_arm, bones.hands[0]))?
    } else {
        // Both rigs stand on z = 0, so head height is body height.
        model(target, "Head")?[2] / model(source, bones.head)?[2]
    };
    if !(ratio.is_finite() && (0.5..2.0).contains(&ratio)) {
        return Err(ConversionError::InvalidData(format!("implausible weapon scale {ratio}")));
    }
    Ok(ratio)
}

/// FO4 1HM/2HM clip names (MeleeBehavior 3P, 1HM/2HM_MeleeWrappingBehavior 1P) for FNV melee clips.
/// FNV has fewer directional swings, so its A/B swings cover FO4's moving variants.
pub(super) fn melee_aliases(action: WeaponClipAction, first: bool) -> Vec<&'static str> {
    use WeaponClipAction::*;
    match (action, first) {
        (Aim, _) => vec!["Idle"],
        (Equip, true) => vec!["Equip", "EquipFast"],
        (Equip, false) => vec!["Equip"],
        (Unequip, _) => vec!["UnEquip"],
        (MeleeAttackRightA, true) => vec!["AttackA", "AttackSprinting"],
        (MeleeAttackLeftA, true) => vec!["AttackB"],
        (MeleePowerAttack, true) => vec!["AttackPowerStanding"],
        (MeleeAttackRightA, false) => vec!["AttackStandingA", "AttackForwardA", "AttackRightA", "AttackSprinting"],
        (MeleeAttackLeftA, false) => vec!["AttackStandingB", "AttackForwardB", "AttackLeftA"],
        (MeleeAttackRightB, false) => vec!["AttackRightB", "AttackBackwardA"],
        (MeleeAttackLeftB, false) => vec!["AttackLeftB", "AttackBackwardB"],
        (MeleePowerAttack, false) => vec!["AttackStandingPower"],
        (MeleePowerForward, false) => vec!["AttackForwardPower"],
        (MeleePowerLeft, false) => vec!["AttackLeftPowerFromRunning"],
        (MeleePowerRight, false) => vec!["AttackRightPowerFromRunning"],
        (MeleePowerBack, false) => vec!["AttackBackwardPowerFromRunning"],
        (MeleeBlock, _) => vec!["Block"],
        (MeleeRecoil, _) => vec!["RecoilRight"],
        (SneakAim, false) => vec!["SneakIdle"],
        _ => Vec::new(),
    }
}

pub(super) fn action_aliases(action: WeaponClipAction, first: bool) -> Vec<&'static str> {
    match action {
        WeaponClipAction::Aim => vec![
            "WPNIdleReady",
            "WPNIdleReadyA",
            "WPNIdleReadyB",
            "WPNIdleReadyC",
            "WPNIdleReadyD",
        ],
        WeaponClipAction::AimIronSights => vec!["WPNIdleSighted"],
        WeaponClipAction::Equip => vec!["WPNEquip", "WPNEquipFast"],
        WeaponClipAction::Unequip => vec!["WPNUnequip"],
        WeaponClipAction::Attack => vec![
            "WPNFireSingleReady",
            "WPNFireSingleReadyA",
            "WPNFireSingleReadyB",
        ],
        WeaponClipAction::AttackIronSights => vec!["WPNFireSingleSighted"],
        WeaponClipAction::AttackLoop if first => vec![
            "WPNFireAutoReady",
            "WPNFireAutoReadyBack",
            "WPNFireAutoReadyForward",
        ],
        WeaponClipAction::AttackLoop => vec!["WPNFireAutoReady"],
        WeaponClipAction::AttackLoopIronSights => vec!["WPNFireAutoSighted"],
        WeaponClipAction::Reload => vec!["WPNReload"],
        WeaponClipAction::ReloadStart => vec!["WPNReloadStart"],
        WeaponClipAction::ReloadEnd => vec!["WPNReloadEnd"],
        WeaponClipAction::SneakAim => vec!["SneakWPNIdleReady"],
        WeaponClipAction::SneakAimIronSights => vec!["SneakWPNIdleSighted"],
        WeaponClipAction::SneakEquip => vec!["SneakWPNEquip"],
        WeaponClipAction::SneakUnequip => vec!["SneakWPNUnequip"],
        WeaponClipAction::SneakAttack => vec!["SneakWPNFireSingleReady"],
        WeaponClipAction::SneakAttackIronSights => vec!["SneakWPNFireSingleSighted"],
        WeaponClipAction::SneakAttackLoop => vec!["SneakWPNFireAutoReady"],
        WeaponClipAction::SneakAttackLoopIronSights => vec!["SneakWPNFireAutoSighted"],
        WeaponClipAction::SneakReload => vec!["SneakWPNReload"],
        _ => Vec::new(),
    }
}

/// AnimTextData lists these 3P rifle clip names in the weapon's own folder, so each one gets a copy of the base clip it stands in for.
pub(super) fn rifle_3p_variants(alias: &str) -> &'static [&'static str] {
    match alias {
        "WPNIdleReady" => &[
            "CameraIdle",
            "Debug_DynClip",
            "Debug_DynClipMirrored",
            "DirectAt_CapturePose_ReadyState",
            "WPNIdleReady00",
            "WPNIdleReadyFidget_Var1",
        ],
        "WPNIdleSighted" => &[
            "CoverSightedOverRightIdle",
            "DirectAt_CapturePose_SightedState",
            "SightedUpperBodyPoseLeft",
            "SightedUpperBodyPoseRight",
            "WPNIdleSighted00",
        ],
        "SneakWPNIdleReady" => &["DirectAt_CapturePose_SneakState"],
        "WPNFireSingleReady" => &["WPNFireSingleReadyLeft"],
        "WPNFireSingleSighted" => &["CoverSightedOverRightFire"],
        "SneakWPNFireSingleReady" => &["RifleSneakFireSingle"],
        "WPNFireAutoReady" => &["WPNFireAutoReady02"],
        "WPNFireAutoSighted" => &["CoverSightedOverRightFireAuto"],
        "SneakWPNFireAutoReady" => &["SneakWPNFireAutoReady00"],
        _ => &[],
    }
}

/// FNV/FO3 hold a drawn gun at ready; FO4's 3P graph drops to a relaxed stance out of combat (`PoseA_Idle1`, the random
/// idles beside it, and its transitions) and, with no clip of ours, plays the donor grip's own relaxed hold, which floats a
/// flamer or minigun's backpack off the back. Each relaxed name plays the ready idle; a transition is its opening slice, as
/// long as the vanilla GripHeavy transition (`None`: the whole clip). The names are every `PoseA_*` clip in vanilla `Weapon\GripHeavy` but a surrender.
pub(super) fn legacy_3p_relaxed_aliases(alias: &str) -> &'static [(&'static str, Option<f64>)] {
    match alias {
        "WPNIdleReady" => &[
            ("PoseA_Idle1", None),
            ("PoseA_IdleFlavor1", None),
            ("PoseA_IdleFlavor2", None),
            ("PoseA_IdleFlavor3", None),
            ("PoseA_IdleFlavor4", None),
            ("PoseA_IdleDialogue1", None),
            ("PoseA_IdleDialogue2", None),
            ("PoseA_PatrolSearching1", None),
            ("PoseA_PatrolSearching2", None),
            ("PoseA_PatrolSearching3", None),
            ("PoseA_PatrolSearching4", None),
            ("WPNIdleReady_to_Relaxed", Some(1.333333)),
            ("WPNIdleRelaxed_to_Ready", Some(0.233333)),
        ],
        _ => &[],
    }
}

fn internal_loop_aliases(action: WeaponClipAction, first: bool) -> Vec<&'static str> {
    match action {
        WeaponClipAction::Attack => {
            let mut aliases = vec!["WPNChargeUp", "WPNChargeDown"];
            aliases.extend(action_aliases(WeaponClipAction::AttackLoop, first));
            aliases
        }
        WeaponClipAction::AttackIronSights => vec![
            "WPNChargeUpSighted",
            "WPNChargeDownSighted",
            "WPNFireAutoSighted",
        ],
        WeaponClipAction::SneakAttack => vec!["SneakWPNFireAutoReady"],
        WeaponClipAction::SneakAttackIronSights => vec!["SneakWPNFireAutoSighted"],
        _ => Vec::new(),
    }
}

/// Run-free entry for examples and standalone test plugins: stages one weapon's 3P and 1P actor clips and one wrapper per
/// donor behaviour graph (`(perspective, graph)`, 0 = 3P, 1 = 1P) under `meshes_root`, as the phase does. Returns
/// per-perspective folders, clips, wrappers and the attack timing the phase bakes into WEAP DNAM.
pub fn stage_weapon_actor_assets(
    fields: &WeaponAnimationFields,
    set_id: &str,
    source_roots: &[PathBuf],
    target_root: &Path,
    meshes_root: &Path,
    donor_graphs: &[(u16, String)],
    donor_paths: &[(u16, Vec<String>)],
    sounds: &HashMap<String, String>,
) -> Result<serde_json::Value, ConversionError> {
    let source_paths = source_weapon_paths(source_roots)?;
    let mut out = serde_json::Map::new();
    for (perspective, first) in [(WeaponPerspective::Third, 0u16), (WeaponPerspective::First, 1u16)] {
        let key = format!("{set_id}_{}", if first == 1 { "1P" } else { "3P" });
        let actor = stage_actor_set(
            fields,
            perspective,
            &key,
            source_roots,
            &source_paths,
            target_root,
            meshes_root,
            sounds,
            donor_paths.iter().find(|(p, _)| *p == first).map_or(&[][..], |(_, paths)| paths),
        )?;
        let events = actor.attachment_events.iter().map(String::as_str).collect::<Vec<_>>();
        let mut wrappers = serde_json::Map::new();
        for (_, graph) in donor_graphs.iter().filter(|(p, _)| *p == first) {
            let normalized = graph.replace('\\', "/");
            let bytes = source_vfs::read(target_root.join("meshes").join(&normalized))
                .map_err(|error| ConversionError::context(format!("donor graph {normalized}: {error}"), error))?;
            let graphs = super::weapon_actor_graph::stage_source_attachment_graphs(
                graph,
                &bytes,
                &target_root.join("meshes"),
                &key,
                &events,
                &actor.clips,
                Some(&TriggerRetime {
                    emitted: &actor.clip_durations,
                    vanilla: &VanillaClipDurations::default(),
                    donor_folders: donor_paths.iter().find(|(p, _)| *p == first).map_or(&[][..], |(_, paths)| paths),
                    refire: actor.attack_timing.as_ref().map(|timing| timing.attack_delay_seconds),
                    reload_capacity: actor.reload_capacity,
                    aims_from_fire: actor.aims_from_fire(),
                }),
            )?;
            for (path, bytes) in graphs.assets {
                write_asset(&meshes_root.join(&path), &bytes)?;
            }
            wrappers.insert(graph.clone(), json!(graphs.wrapper_path.replace('/', "\\")));
        }
        out.insert(
            key,
            json!({"perspective": first, "folder": actor.folder.replace('/', "\\"), "clips": actor.clips,
                "wrappers": wrappers, "attack_timing": actor.attack_timing,
                "automatic_timing": actor.automatic_timing.as_ref().map(|timing| json!({
                    "animation_attack_seconds": timing.animation_attack_seconds,
                    "charge_seconds": timing.charge_seconds})),
                "grip": actor.grip.map(|(q, t)| json!({"q": q, "t": t})),
                "receipt": actor.receipt}),
        );
    }
    Ok(serde_json::Value::Object(out))
}

fn apply_finger_grip(clip: &mut super::AnimationClip, grip: &super::AnimationClip) {
    for channel in &grip.channels {
        let name = channel.bone_name.to_ascii_lowercase();
        if !name.contains("finger") && !name.contains("thumb") {
            continue;
        }
        if let Some(existing) = clip
            .channels
            .iter_mut()
            .find(|existing| existing.bone_name.eq_ignore_ascii_case(&channel.bone_name))
        {
            *existing = channel.clone();
        } else {
            clip.channels.push(channel.clone());
        }
    }
}

/// The `synthesize_weap_data_blocks` rule's verdict: a real scope and nothing to launch.
fn is_zoom_tool(target: &Record) -> bool {
    let bytes = |sig: &[u8; 4]| {
        target.fields.iter().find_map(|field| match &field.value {
            FieldValue::Bytes(bytes) if field.sig.0 == *sig => Some(bytes),
            _ => None,
        })
    };
    let has_scope = bytes(b"DNAM").is_some_and(|dnam| dnam.get(50).is_some_and(|byte| byte & 0x20 != 0));
    has_scope && bytes(b"FNAM").and_then(|fnam| fnam.get(28)).copied() == Some(0)
}

/// Deletes every legacy set folder and wrapping graph an earlier run left, for either source game: the pack step archives
/// everything in `data/`, and a stale `FNV_*` set in FO3's archive, loaded after FNV's, would serve over FNV's own.
fn remove_earlier_set_outputs(meshes_root: &Path) -> std::io::Result<usize> {
    let mut removed = 0;
    for actor in ["Actors/Character", "Actors/Character/_1stPerson"] {
        for (folder, sets) in [("Animations", true), ("Behaviors", false)] {
            let Ok(entries) = std::fs::read_dir(meshes_root.join(actor).join(folder)) else { continue };
            for entry in entries {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if !(name.starts_with("fnv_") || name.starts_with("fo3_")) || entry.file_type()?.is_dir() != sets {
                    continue;
                }
                if sets {
                    std::fs::remove_dir_all(entry.path())?;
                } else {
                    std::fs::remove_file(entry.path())?;
                }
                removed += 1;
            }
        }
    }
    Ok(removed)
}

pub(super) fn write_asset(path: &Path, bytes: &[u8]) -> Result<(), ConversionError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(ConversionError::external)?;
    }
    std::fs::write(path, bytes).map_err(ConversionError::external)
}

pub(super) fn safe_name(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

pub(super) fn resolve_source(roots: &[PathBuf], relative: &str) -> Result<PathBuf, ConversionError> {
    roots
        .iter()
        .map(|root| root.join(relative.replace('\\', "/")))
        .find(|path| source_vfs::is_file(&path))
        .ok_or_else(|| ConversionError::Missing(format!("source asset is missing: {relative}")))
}

pub(super) fn source_weapon_paths(roots: &[PathBuf]) -> Result<Vec<String>, ConversionError> {
    let mut paths = HashSet::new();
    for root in roots {
        for folder in ["meshes/characters/_male", "meshes/characters/_1stperson", "meshes/characters/_1stperson/locomotion"] {
            let directory = root.join(folder);
            if !source_vfs::is_dir(&directory) {
                continue;
            }
            for path in source_vfs::read_dir(directory).map_err(ConversionError::external)? {
                if path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("kf"))
                {
                    paths.insert(format!(
                        "{folder}/{}",
                        path.file_name().unwrap().to_string_lossy()
                    ));
                }
            }
        }
    }
    Ok(paths.into_iter().collect())
}

pub(super) fn editor_id(record: &Record, interner: &StringInterner) -> Option<String> {
    record
        .fields
        .iter()
        .find_map(|field| match (&field.sig.0, &field.value) {
            (b"EDID", FieldValue::String(symbol)) => interner.resolve(*symbol).map(str::to_string),
            _ => None,
        })
}

pub(super) fn model_path(record: &Record, signature: &[u8; 4], interner: &StringInterner) -> Option<String> {
    record
        .fields
        .iter()
        .find_map(|field| match (&field.sig.0, &field.value) {
            (sig, FieldValue::String(symbol)) if sig == signature => {
                interner.resolve(*symbol).map(str::to_string)
            }
            _ => None,
        })
}

/// Every converted mesh sits under the run's asset namespace, but a WEAP's MODL/MOD4 can still name the
/// source path at this point (DLC folders, first-person models).
fn in_namespace(path: &str, namespace: &str) -> String {
    let lower = path.replace('/', "\\").to_ascii_lowercase();
    let ns = namespace.trim_matches(['/', '\\']).to_ascii_lowercase();
    if ns.is_empty() || lower.starts_with(&format!("{ns}\\")) {
        path.to_owned()
    } else {
        format!("{namespace}\\{path}")
    }
}

/// FNV mod 1/2/3 alone, converted beside the base the way the base is. Only a slot with an item mod (WMI1-3) gets the OMOD
/// that attaches its default part, so a leftover variant model on a mod-less weapon must not split the base into an empty
/// frame. The world models (MWD1/MWD2/MWD4) share no part with the base, so those slots take the first-person STATs' models (WNM1/WNM2/WNM4).
fn mod_variant_models(source: &Record, interner: &StringInterner, mut stat_model: impl FnMut(FormKey) -> Option<String>) -> Vec<(u8, String)> {
    let ground = model_path(source, b"MOD4", interner).is_some_and(|path| !path.is_empty());
    let form = |sig: &[u8; 4]| {
        source.fields.iter().find_map(|field| match field.value {
            FieldValue::FormKey(key) if field.sig.0 == *sig && key.local != 0 => Some(key),
            _ => None,
        })
    };
    [(1, b"MWD1", b"WNM1", b"WMI1"), (2, b"MWD2", b"WNM2", b"WMI2"), (3, b"MWD4", b"WNM4", b"WMI3")]
        .into_iter()
        .filter(|(_, _, _, item_mod)| form(item_mod).is_some())
        .filter_map(|(slot, world, first, _)| {
            let model = if ground { form(first).and_then(&mut stat_model) } else { model_path(source, world, interner) };
            Some((slot, model.filter(|path| !path.is_empty())?))
        })
        .collect()
}

/// Where a sibling of the source base model was converted: the base's converted path with the
/// source base path swapped for the sibling's (the conversion keeps or prefixes source paths).
fn converted_sibling(source_base: &str, converted_base: &str, source_sibling: &str) -> Option<String> {
    let (base, converted) = (source_base.replace('\\', "/").to_ascii_lowercase(), converted_base.replace('\\', "/"));
    let prefix = converted.len().checked_sub(base.len()).filter(|at| converted.to_ascii_lowercase()[*at..] == base)?;
    Some(format!("{}{}", &converted[..prefix], source_sibling.replace('\\', "/")))
}

pub(super) fn set_model_path(record: &mut Record, signature: &[u8; 4], path: &str, interner: &StringInterner) {
    let value = FieldValue::String(interner.intern(&path.replace('/', "\\")));
    if let Some(field) = record
        .fields
        .iter_mut()
        .find(|field| field.sig.0 == *signature)
    {
        field.value = value;
    } else {
        record.fields.push(conv_legacy_model::record::FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig(*signature),
            value,
        });
    }
}

fn normalize_baked_weapon_stats(
    record: &mut Record,
    interner: &StringInterner,
    attack_timing: Option<&WeaponAttackTiming>,
    automatic_timing: Option<&AutomaticWeaponTiming>,
) -> Result<(), ConversionError> {
    let attack_seconds = attack_timing
        .map(|timing| timing.animation_attack_seconds)
        .or_else(|| automatic_timing.map(|timing| timing.animation_attack_seconds));
    let charge_seconds = automatic_timing.and_then(|timing| timing.charge_seconds);
    let field = record
        .fields
        .iter_mut()
        .find(|field| field.sig.0 == *b"DNAM")
        .ok_or(ConversionError::Missing("generated weapon profile is missing target DNAM".into()))?;
    // Source multipliers are baked into these clips; a base speed of one lets bound and unbound FO4 clip routes agree.
    match &mut field.value {
        FieldValue::Bytes(bytes) if bytes.len() >= 12 => {
            bytes[4..8].copy_from_slice(&1.0f32.to_le_bytes());
            if let Some(seconds) = attack_seconds {
                if bytes.len() < 110 {
                    return Err(ConversionError::InvalidData("generated weapon DNAM is truncated".into()));
                }
                let mut flags = u32::from_le_bytes(bytes[48..52].try_into().unwrap())
                    & !(0x0040_0000 | 0x0000_0200);
                if charge_seconds.is_some() {
                    flags |= 0x0000_0200;
                }
                bytes[48..52].copy_from_slice(&flags.to_le_bytes());
                if let Some(timing) = attack_timing {
                    bytes[24..28]
                        .copy_from_slice(&(timing.attack_delay_seconds as f32).to_le_bytes());
                }
                bytes[106..110].copy_from_slice(&(seconds as f32).to_le_bytes());
            }
        }
        FieldValue::Struct(fields) => {
            let speed = fields
                .iter_mut()
                .find(|(name, _)| interner.resolve(*name) == Some("speed"))
                .ok_or(ConversionError::InvalidData("generated weapon DNAM has no speed field".into()))?;
            speed.1 = FieldValue::Float(1.0);
            if let Some(seconds) = attack_seconds {
                for (name, seconds) in std::iter::once(("animation_attack_seconds", seconds)).chain(
                    attack_timing.map(|timing| ("attack_delay", timing.attack_delay_seconds)),
                ) {
                    let entry = fields
                        .iter_mut()
                        .find(|(key, _)| interner.resolve(*key) == Some(name))
                        .ok_or_else(|| ConversionError::InvalidData(format!("generated weapon DNAM has no {name}")))?;
                    entry.1 = FieldValue::Float(seconds as f32);
                }
                let entry = fields
                    .iter_mut()
                    .find(|(key, _)| interner.resolve(*key) == Some("flags"))
                    .ok_or(ConversionError::InvalidData("generated weapon DNAM has no flags".into()))?;
                let FieldValue::Uint(flags) = &mut entry.1 else {
                    return Err(ConversionError::InvalidData("generated weapon DNAM flags are not numeric".into()));
                };
                // FNV's shot clip already includes the bolt cycle; FO4's extra BoltAction state would play a second one.
                *flags &= !(0x0040_0000 | 0x0000_0200);
                if charge_seconds.is_some() {
                    *flags |= 0x0000_0200;
                }
            }
        }
        _ => return Err(ConversionError::InvalidData("generated weapon profile has malformed target DNAM".into())),
    }
    if let Some(seconds) = charge_seconds {
        let field = record
            .fields
            .iter_mut()
            .find(|field| field.sig.0 == *b"FNAM")
            .ok_or(ConversionError::InvalidData("generated charging weapon has no FNAM".into()))?;
        match &mut field.value {
            FieldValue::Bytes(bytes) if bytes.len() >= 4 => {
                bytes[..4].copy_from_slice(&(seconds as f32).to_le_bytes());
            }
            FieldValue::Struct(fields) => {
                let entry = fields
                    .iter_mut()
                    .find(|(key, _)| interner.resolve(*key) == Some("animation_fire_seconds"))
                    .ok_or(ConversionError::InvalidData("generated charging weapon FNAM has no fire duration".into()))?;
                entry.1 = FieldValue::Float(seconds as f32);
            }
            _ => return Err(ConversionError::InvalidData("generated charging weapon has malformed FNAM".into())),
        }
    }
    Ok(())
}

fn sound_editor_id_map(
    session: &mut crate::session::PluginSession,
    mapper: &mut FormKeyMapper,
    source_schema: &conv_legacy_model::schema::AuthoringSchema,
    target_schema: &conv_legacy_model::schema::AuthoringSchema,
    config: &FixupConfig,
) -> Result<HashMap<String, String>, PhaseError> {
    let mut map = HashMap::new();
    let keys = session
        .source_form_keys_of_sig(SigCode(*b"SOUN"), mapper.interner)
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    for source_key in keys {
        let Some(target_key) = mapper.lookup(source_key) else {
            continue;
        };
        let source = session
            .source_record_decoded(&source_key, source_schema, mapper.interner)
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
        let Some(mut target) = session.record_decoded(&target_key, target_schema, mapper.interner).ok()
            .or_else(|| crate::fixups::master_record_numbering::load_target_race_template_from_masters(
                session, target_schema, mapper, config, target_key,
            ))
        else {
            continue;
        };
        if target.sig.as_str() == "SOUN" {
            let descriptor =
                target
                    .fields
                    .iter()
                    .find_map(|field| match (&field.sig.0, &field.value) {
                        (b"SDSC", FieldValue::FormKey(key)) => Some(*key),
                        _ => None,
                    });
            if let Some(descriptor) = descriptor {
                if let Some(record) =
                    session.record_decoded(&descriptor, target_schema, mapper.interner).ok()
                        .or_else(|| crate::fixups::master_record_numbering::load_target_race_template_from_masters(
                            session, target_schema, mapper, config, descriptor,
                        ))
                {
                    target = record;
                }
            }
        }
        if target.sig.as_str() == "SNDR" {
            if let (Some(source), Some(target)) = (
                editor_id(&source, mapper.interner),
                editor_id(&target, mapper.interner),
            ) {
                map.insert(source.to_ascii_lowercase(), target);
            }
        }
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::FormKey;

    #[test]
    fn a_gun_the_right_hand_lets_go_of_takes_dense_keys() {
        use havok_native::animation::pose::{PoseSkeleton, QsTransform};
        let skeleton = PoseSkeleton {
            bone_names: vec!["Bip01".into(), "Bip01 R Hand".into(), "Weapon".into()],
            parent_indices: vec![-1, 0, 1],
            reference_local: vec![QsTransform::IDENTITY; 3],
        };
        let turn = |degrees: f64| {
            let half = degrees.to_radians() / 2.0;
            vec![0.0, 0.0, half.sin(), half.cos()]
        };
        let track = |bone: &str, end: f64| super::super::BoneChannel {
            bone_name: bone.into(),
            rotations: vec![super::super::AnimationKeyframe { time: 0.0, value: turn(0.0), interpolation: super::super::Interpolation::Linear },
                super::super::AnimationKeyframe { time: 1.0, value: turn(end), interpolation: super::super::Interpolation::Linear }],
            translations: vec![],
            scales: vec![],
        };
        let clip = |weapon_turn: f64| super::super::AnimationClip {
            duration: 1.0,
            channels: vec![track("Bip01 R Hand", 40.0), track("Weapon", weapon_turn)],
            ..Default::default()
        };
        assert!(weapon_leaves_hand(&clip(-40.0), &skeleton, "Weapon", "Bip01 R Hand"));
        assert!(!weapon_leaves_hand(&clip(0.0), &skeleton, "Weapon", "Bip01 R Hand"));
    }

    /// The checkout holding `extracted/`: `B21_REPO`, else this one (a secondary checkout has none of its own).
    fn repo() -> PathBuf {
        std::env::var_os("B21_REPO").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."), PathBuf::from)
    }

    /// Checks a staged 1P set's `HELD_ACTION_CLIPS` against FO4's own in `fo4_folder`, frame by frame in the camera's view; returns how many clips it checked.
    fn check_held_actions(
        meshes: &Path,
        clips: &[String],
        fo4_folder: &Path,
        record: &havok_native::animation::parsers::SkeletonRecord,
        target: &havok_native::animation::pose::PoseSkeleton,
    ) -> usize {
        use super::super::weapon_retarget::{Rigid, rigid_inverse, rigid_mul, sample_pose};
        use havok_native::animation::pose::QsTransform;
        let load = |path: &Path| load_vanilla_clip(path, record, &super::super::AnimationClip::default()).unwrap();
        let ours = |name: &str| clips.iter().find(|path| path.ends_with(&format!("/{name}.hkx"))).and_then(|path| load(&meshes.join(path)));
        let fo4 = |name: &str| load(&fo4_folder.join(format!("{name}.hkx")));
        let bone = |name: &str| target.bone_names.iter().position(|bone| bone == name).unwrap();
        let (weapon, camera, left) = (bone("Weapon"), bone("Camera"), bone("LArm_Hand"));
        let rigid = |world: &[QsTransform], at: usize| -> Rigid { (world[at].rotation, world[at].translation) };
        let within = |world: &[QsTransform], from: usize, to: usize| rigid_mul(&rigid_inverse(&rigid(world, from)), &rigid(world, to));
        let distance = |a: [f32; 3], b: [f32; 3]| (0..3).map(|axis| (a[axis] - b[axis]).powi(2)).sum::<f32>().sqrt();
        let (held, rest) = (sample_pose(&ours("WPNIdleReady").unwrap(), target, 0.0).all_model(), sample_pose(&fo4("WPNIdleReady").unwrap(), target, 0.0).all_model());
        let two_handed = within(&held, camera, left).1[2] < 0.0;
        let collar = target.parent_indices[bone("LArm_UpperArm")] as usize;
        let hanging = within(&held, collar, left).1;
        let departure = |world: &[QsTransform], idle: &[QsTransform]| distance(within(world, camera, left).1, rigid_mul(&within(world, camera, weapon), &within(idle, weapon, left)).1);
        let mut checked = 0;
        for name in HELD_ACTION_CLIPS {
            let (Some(clip), Some(theirs)) = (ours(name), fo4(name)) else { continue };
            checked += 1;
            // A hand more than 0.5 short of its goal must be on an arm at full stretch: past its reach, not a wrong goal.
            let stretched = |world: &[QsTransform], side: &str| {
                let at = |part: &str| world[bone(&format!("{side}Arm_{part}"))].translation;
                distance(at("UpperArm"), at("Hand")) > 0.99 * (distance(at("UpperArm"), at("ForeArm1")) + distance(at("ForeArm1"), at("Hand")))
            };
            let (mut travel, mut short, mut off, mut out_of_reach) = (0.0f32, 0.0f32, 0.0f32, 0);
            for frame in 0..=(clip.duration * 30.0).round() as usize {
                let time = (frame as f64 / 30.0).min(clip.duration);
                let (world, fo4_world) = (sample_pose(&clip, target, time).all_model(), sample_pose(&theirs, target, time).all_model());
                let (gun, home) = (within(&world, camera, weapon).1, within(&held, camera, weapon).1);
                let (their_gun, their_home) = (within(&fo4_world, camera, weapon).1, within(&rest, camera, weapon).1);
                travel = travel.max(distance(gun, home));
                let gun_short = distance(gun, std::array::from_fn(|axis| home[axis] + their_gun[axis] - their_home[axis]));
                let theirs_away = departure(&fo4_world, &rest);
                let miss = if two_handed {
                    (departure(&world, &held) - theirs_away).abs()
                } else if theirs_away < 0.1 {
                    distance(within(&world, collar, left).1, hanging)
                } else if theirs_away > FREE_HAND_UNITS {
                    distance(within(&world, camera, left).1, within(&fo4_world, camera, left).1)
                } else {
                    0.0
                };
                for (gap, side) in [(gun_short, "R"), (miss, "L")] {
                    if gap > 0.5 {
                        let reaching = stretched(&world, side) || (side == "R" && two_handed && stretched(&world, "L"));
                        assert!(reaching, "{name} frame {frame}: {side} hand {gap} short of its goal with the arm bent");
                        out_of_reach += 1;
                    }
                }
                short = short.max(gun_short);
                off = off.max(miss);
            }
            println!(
                "{name} ({}): gun travels {travel:.2}, {short:.2} short of FO4's; left hand {off:.2} off its place; {out_of_reach} arm-frames past reach",
                if two_handed { "two-handed" } else { "one-handed" }
            );
            // Where FO4's left hand stays on FO4's gun, ours stays on ours: at most slid along the barrel (+Y).
            if two_handed {
                for frame in 0..=(clip.duration * 30.0).round() as usize {
                    let time = (frame as f64 / 30.0).min(clip.duration);
                    if departure(&sample_pose(&theirs, target, time).all_model(), &rest) < 0.5 {
                        let (now, home) = (within(&sample_pose(&clip, target, time).all_model(), weapon, left).1, within(&held, weapon, left).1);
                        let away = (now[0] - home[0]).hypot(now[2] - home[2]);
                        assert!(away < 0.5, "{name} frame {frame}: the left hand {away} off the gun");
                    }
                }
            }
        }
        checked
    }

    #[test]
    fn mod_variants_need_an_item_mod_in_their_slot() {
        let interner = StringInterner::new();
        let plugin = interner.intern("FalloutNV.esm");
        let mut weapon = Record::new(SigCode(*b"WEAP"), FormKey { plugin, local: 0x900806 });
        let mut push = |sig: &[u8; 4], value: FieldValue| {
            weapon.fields.push(conv_legacy_model::record::FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(*sig), value })
        };
        push(b"MWD1", FieldValue::String(interner.intern("weapons\\2handautomatic\\LightMachineGunExt.NIF")));
        push(b"MWD2", FieldValue::String(interner.intern("weapons\\mod2.nif")));
        push(b"WMI2", FieldValue::FormKey(FormKey { plugin, local: 0 }));
        push(b"MWD4", FieldValue::String(interner.intern("weapons\\mod3.nif")));
        push(b"WMI3", FieldValue::FormKey(FormKey { plugin, local: 0x10C858 }));
        assert_eq!(mod_variant_models(&weapon, &interner, |_| None), [(3, "weapons\\mod3.nif".to_string())]);
    }

    #[test]
    fn a_weapon_with_a_ground_model_splits_against_its_first_person_mod_models() {
        let interner = StringInterner::new();
        let plugin = interner.intern("FalloutNV.esm");
        let mut weapon = Record::new(SigCode(*b"WEAP"), FormKey { plugin, local: 0x432E });
        let mut push = |sig: &[u8; 4], value: FieldValue| {
            weapon.fields.push(conv_legacy_model::record::FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(*sig), value })
        };
        push(b"MOD4", FieldValue::String(interner.intern("Weapons\\2HandHandle\\GatlingLaserGO.NIF")));
        push(b"MWD1", FieldValue::String(interner.intern("weapons\\2handhandle\\lasergatlingCFFrameGO.nif")));
        push(b"WNM1", FieldValue::FormKey(FormKey { plugin, local: 0x1715AA }));
        push(b"WMI1", FieldValue::FormKey(FormKey { plugin, local: 0x10C86D }));
        let stat = |key: FormKey| (key.local == 0x1715AA).then(|| "Weapons\\2HandHandle\\LaserGatlingCFFrame.nif".to_string());
        assert_eq!(mod_variant_models(&weapon, &interner, stat), [(1, "Weapons\\2HandHandle\\LaserGatlingCFFrame.nif".to_string())]);
    }

    #[test]
    fn a_3p_hold_walk_keeps_our_com_turn_and_fo4_legs() {
        use super::super::{AnimationClip, AnimationKeyframe, BoneChannel, Interpolation};
        use havok_native::animation::pose::{PoseSkeleton, QsTransform, quat_from_axis_angle};
        let key = |time: f64, value: Vec<f64>| AnimationKeyframe { time, value, interpolation: Interpolation::Linear };
        let turn = |degrees: f32| quat_from_axis_angle(&[0.0, 0.0, 1.0], degrees.to_radians());
        let keyed = |degrees: f32| turn(degrees).map(f64::from).to_vec();
        let track = |bone: &str, rotations: Vec<AnimationKeyframe>, at: [f64; 3]| BoneChannel {
            bone_name: bone.into(),
            rotations,
            translations: vec![key(0.0, at.to_vec())],
            scales: vec![],
        };
        let clip = |channels: Vec<BoneChannel>| AnimationClip { duration: 1.0, cycle_type: "CYCLE_LOOP".into(), channels, ..AnimationClip::default() };
        let rig = PoseSkeleton {
            bone_names: ["Root", "COM", "Pelvis", "LLeg_Thigh", "SPINE1", "WEAPON"].map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 1, 2, 1, 4],
            reference_local: vec![QsTransform::IDENTITY; 6],
        };
        let walk = clip(vec![
            track("COM", vec![key(0.0, keyed(0.0)), key(0.5, keyed(5.0)), key(1.0, keyed(10.0))], [0.0, 0.0, 60.0]),
            track("Pelvis", vec![key(0.0, keyed(5.0)), key(0.5, keyed(0.0)), key(1.0, keyed(-5.0))], [0.0, 2.0, 0.0]),
            track("LLeg_Thigh", vec![key(0.0, keyed(0.0))], [3.0, 0.0, 0.0]),
            track("SPINE1", vec![key(0.0, keyed(0.0)), key(0.5, keyed(-4.0)), key(1.0, keyed(-8.0))], [0.0, 0.0, 5.0]),
        ]);
        let idle = clip(vec![track("COM", vec![key(0.0, keyed(41.0))], [0.0, 0.0, 60.0]), track("SPINE1", vec![key(0.0, keyed(-30.0))], [0.0, 0.0, 5.0])]);
        let hybrid = hold_upper_body(&walk, &idle, &rig, Trunk::Jump).unwrap();
        let same_turn = |a: &[f32; 4], b: &[f32; 4]| a.iter().zip(b).map(|(p, q)| p * q).sum::<f32>().abs() > 1.0 - 1e-5;
        let same_place = |a: &[f32; 3], b: &[f32; 3]| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3);
        for time in [0.0, 0.5, 1.0] {
            let model = |clip: &AnimationClip| super::super::weapon_retarget::sample_pose(clip, &rig, time).all_model().to_vec();
            let (ours, theirs) = (model(&hybrid), model(&walk));
            for bone in [2, 3] {
                assert!(same_turn(&ours[bone].rotation, &theirs[bone].rotation) && same_place(&ours[bone].translation, &theirs[bone].translation), "{} at {time}", rig.bone_names[bone]);
            }
            // FO4's spine takes back 4 of its COM's 5 degrees, so the trunk turns by the 1 that is left, not by -4.
            assert!(same_turn(&ours[4].rotation, &turn(11.0 + 2.0 * time as f32)), "SPINE1 at {time} turns {:?}", ours[4].rotation);
        }
    }

    #[test]
    fn a_one_handed_3p_walk_swings_the_free_arm_and_keeps_the_gun_hand_still() {
        use super::super::{AnimationClip, AnimationKeyframe, BoneChannel, Interpolation};
        use havok_native::animation::pose::{PoseSkeleton, QsTransform, quat_from_axis_angle};
        let key = |time: f64, value: Vec<f64>| AnimationKeyframe { time, value, interpolation: Interpolation::Linear };
        let track = |bone: &str, axis: [f32; 3], degrees: &[f32]| BoneChannel {
            bone_name: bone.into(),
            rotations: degrees
                .iter()
                .enumerate()
                .map(|(at, degrees)| key(at as f64 * 0.25, quat_from_axis_angle(&axis, degrees.to_radians()).map(f64::from).to_vec()))
                .collect(),
            translations: vec![],
            scales: vec![],
        };
        let clip = |channels: Vec<BoneChannel>| AnimationClip { duration: 1.0, cycle_type: "CYCLE_LOOP".into(), channels, ..AnimationClip::default() };
        let at = |translation: [f32; 3]| QsTransform { translation, ..QsTransform::IDENTITY };
        let rig = PoseSkeleton {
            bone_names: ["Root", "COM", "Spine1", "Chest", "LArm_UpperArm", "LArm_ForeArm1", "LArm_Hand", "RArm_UpperArm", "RArm_ForeArm1", "RArm_Hand"]
                .map(String::from)
                .to_vec(),
            parent_indices: vec![-1, 0, 1, 2, 3, 4, 5, 3, 7, 8],
            reference_local: [[0.0; 3], [0.0, 0.0, 60.0], [0.0; 3], [0.0, 0.0, 30.0], [-8.0, 0.0, 0.0], [0.0, 0.0, -12.0], [0.0, 0.0, -12.0], [8.0, 0.0, 0.0], [0.0, 0.0, -12.0], [0.0, 0.0, -12.0]]
                .map(at)
                .to_vec(),
        };
        let (pitch, yaw) = ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        let walk = clip(vec![track("Chest", yaw, &[0.0, 8.0, 0.0, -8.0, 0.0])]);
        // Its first frame is one end of the swing.
        let relaxed = clip(vec![track("LArm_UpperArm", pitch, &[50.0, 30.0, 10.0, 30.0, 50.0])]);
        let still = |bone: &str, degrees: f32| track(bone, pitch, &[degrees]);
        let hold = clip(vec![
            still("COM", 0.0), still("Spine1", 0.0), still("Chest", 0.0), still("LArm_UpperArm", 0.0), still("LArm_ForeArm1", 10.0),
            still("LArm_Hand", 0.0), still("RArm_UpperArm", 40.0), still("RArm_ForeArm1", 50.0), still("RArm_Hand", 0.0),
        ]);
        let hybrid = hold_upper_body(&walk, &hold, &rig, Trunk::Gait { trunk: &walk, free_arm: Some(&relaxed) }).unwrap();
        let sample = |clip: &AnimationClip, time: f64| super::super::weapon_retarget::sample_pose(clip, &rig, time);
        let held = sample(&hold, 0.0).all_model();
        for (time, chest, left) in [(0.0, 0.0, 20.0), (0.25, 8.0, 0.0), (0.5, 0.0, -20.0), (0.75, -8.0, 0.0)] {
            let mut pose = sample(&hybrid, time);
            let turn = |bone: usize, axis: usize| 2.0 * pose.local_at(bone).rotation[axis].atan2(pose.local_at(bone).rotation[3]).to_degrees();
            assert!((turn(3, 2) - chest).abs() < 0.7, "chest at {time}: {}", turn(3, 2));
            assert!((turn(4, 0) - left).abs() < 1.5, "free arm at {time}: {}", turn(4, 0));
            let hand = &pose.all_model()[9];
            assert!((0..3).all(|k| (hand.translation[k] - held[9].translation[k]).abs() < 0.05), "gun hand at {time}: {:?}", hand.translation);
            assert!((0..4).map(|k| hand.rotation[k] * held[9].rotation[k]).sum::<f32>().abs() > 0.9999, "gun hand turned at {time}");
        }
    }

    #[test]
    fn a_3p_hold_walk_sways_the_trunk_and_carries_the_arms() {
        use super::super::{AnimationClip, AnimationKeyframe, BoneChannel, Interpolation};
        use havok_native::animation::pose::{PoseSkeleton, QsTransform, quat_from_axis_angle};
        let key = |time: f64, value: Vec<f64>| AnimationKeyframe { time, value, interpolation: Interpolation::Linear };
        let keyed = |degrees: f32| quat_from_axis_angle(&[0.0, 1.0, 0.0], degrees.to_radians()).map(f64::from).to_vec();
        let track = |bone: &str, rotations: Vec<AnimationKeyframe>| BoneChannel { bone_name: bone.into(), rotations, translations: vec![], scales: vec![] };
        let clip = |channels: Vec<BoneChannel>| AnimationClip { duration: 1.0, cycle_type: "CYCLE_LOOP".into(), channels, ..AnimationClip::default() };
        let rig = PoseSkeleton {
            bone_names: ["Root", "COM", "SPINE1", "RArm_Hand"].map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 1, 2],
            reference_local: vec![QsTransform::IDENTITY; 4],
        };
        let walk = clip(vec![
            track("SPINE1", vec![key(0.0, keyed(10.0)), key(0.5, keyed(16.0)), key(1.0, keyed(10.0))]),
            track("RArm_Hand", vec![key(0.0, keyed(0.0)), key(0.5, keyed(40.0)), key(1.0, keyed(0.0))]),
        ]);
        let idle = clip(vec![track("SPINE1", vec![key(0.0, keyed(-30.0))]), track("RArm_Hand", vec![key(0.0, keyed(20.0))])]);
        let hybrid = hold_upper_body(&walk, &idle, &rig, Trunk::Jump).unwrap();
        let pose = super::super::weapon_retarget::sample_pose(&hybrid, &rig, 0.5);
        let degrees = |rotation: [f32; 4]| 2.0 * rotation[1].atan2(rotation[3]).to_degrees();
        assert!((degrees(pose.local_at(2).rotation) - -24.0).abs() < 1e-3, "trunk: hold -30 plus the walk's 6");
        assert!((degrees(pose.local_at(3).rotation) - 20.0).abs() < 1e-3, "the arm keeps the hold, not the walk's 40");
    }

    #[test]
    fn an_aim_without_a_weapon_track_holds_the_gun_where_equip_left_it() {
        use super::super::{AnimationClip, AnimationKeyframe, BoneChannel, Interpolation};
        use havok_native::animation::pose::{PoseSkeleton, QsTransform};
        let key = |time: f64, value: Vec<f64>| AnimationKeyframe { time, value, interpolation: Interpolation::Linear };
        let clip = |channels: Vec<BoneChannel>| AnimationClip {
            name: String::new(),
            source_start_time: 0.0,
            source_stop_time: 1.0,
            duration: 1.0,
            cycle_type: "CYCLE_CLAMP".into(),
            frequency: 1.0,
            accum_root: String::new(),
            channels,
            float_channels: vec![],
            controller_types: vec![],
            interpolator_types: vec![],
            events: vec![],
            warnings: vec![],
            actor_accumulator_track: None,
        };
        let channel = |bone: &str, start: [f64; 3], end: [f64; 3]| BoneChannel {
            bone_name: bone.into(),
            rotations: vec![],
            translations: vec![key(0.0, start.to_vec()), key(1.0, end.to_vec())],
            scales: vec![],
        };
        let bind = QsTransform { translation: [6.0, 2.0, 1.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] };
        let rig = PoseSkeleton {
            bone_names: vec!["Bip01 R Hand".into(), "Weapon".into()],
            parent_indices: vec![-1, 0],
            reference_local: vec![QsTransform::IDENTITY, bind.clone()],
        };
        let equip = clip(vec![channel("Weapon", [-40.0, 30.0, -100.0], [6.4, 2.1, 2.8])]);
        let aim_2hh = clip(vec![channel("Bip01 R Hand", [0.0; 3], [0.0; 3])]);
        let held = rig_holding_equipped_weapon(&rig, &aim_2hh, &equip);
        let moved = held.reference_local[1].translation;
        assert!(moved.iter().zip([6.4, 2.1, 2.8]).all(|(got, want)| (got - want).abs() < 1e-4), "{moved:?}");
        let aim_rifle = clip(vec![channel("Weapon", [6.0, 2.0, 1.0], [6.0, 2.0, 1.0])]);
        assert_eq!(rig_holding_equipped_weapon(&rig, &aim_rifle, &equip).reference_local[1].translation, bind.translation);
    }

    #[test]
    fn a_set_without_an_aimed_idle_holds_its_aimed_fire_pose() {
        use super::super::{AnimationClip, AnimationEvent, AnimationKeyframe, BoneChannel, Interpolation};
        let key = |time: f64, x: f64| AnimationKeyframe { time, value: vec![x, 0.0, 0.0], interpolation: Interpolation::Linear };
        let clip = |duration: f64, cycle: &str, keys: Vec<AnimationKeyframe>| AnimationClip {
            name: String::new(),
            source_start_time: 0.0,
            source_stop_time: duration,
            duration,
            cycle_type: cycle.into(),
            frequency: 1.0,
            accum_root: String::new(),
            channels: vec![BoneChannel { bone_name: "Weapon".into(), rotations: vec![], translations: keys, scales: vec![] }],
            float_channels: vec![],
            controller_types: vec![],
            interpolator_types: vec![],
            events: vec![],
            warnings: vec![],
            actor_accumulator_track: None,
        };
        let mut fire = clip(0.4, "CYCLE_CLAMP", vec![key(0.0, 5.0), key(0.1, 9.0), key(0.4, 5.5)]);
        fire.events.push(AnimationEvent { time: 0.03, source_time: 0.03, text: "weaponFire".into() });
        let pending = vec![
            ("S/WPNIdleReady.hkx".to_string(), clip(2.5, "CYCLE_LOOP", vec![key(0.0, 1.0)]), None),
            ("S/WPNFireSingleSighted.hkx".to_string(), fire, None),
        ];
        let idle = sighted_idle_from_sighted_fire(&pending).unwrap();
        assert_eq!((idle.duration, idle.cycle_type.as_str()), (2.5, "CYCLE_LOOP"));
        let keys = &idle.channels[0].translations;
        assert_eq!(keys.iter().map(|key| (key.time, key.value[0])).collect::<Vec<_>>(), [(0.0, 5.0), (2.5, 5.0)]);
        assert!(idle.events.is_empty(), "a held pose fires nothing");
        let mut with_idle = pending.clone();
        with_idle.push(("S/WPNIdleSighted.hkx".to_string(), clip(3.0, "CYCLE_LOOP", vec![key(0.0, 7.0)]), None));
        assert!(sighted_idle_from_sighted_fire(&with_idle).is_none());
    }

    /// The Service Rifle's ready idle holds the gun 45 degrees down and its fire holds it level: troopers fired that far over their target.
    #[test]
    fn an_actor_aims_from_the_pose_it_fires_in_not_the_low_carry() {
        use super::super::{AnimationClip, AnimationKeyframe, BoneChannel, Interpolation};
        let clip = |duration: f64, pitches: &[f64]| AnimationClip {
            name: String::new(),
            source_start_time: 0.0,
            source_stop_time: duration,
            duration,
            cycle_type: "CYCLE_LOOP".into(),
            frequency: 1.0,
            accum_root: String::new(),
            channels: vec![BoneChannel {
                bone_name: "Weapon".into(),
                rotations: pitches.iter().enumerate().map(|(index, pitch)| AnimationKeyframe { time: index as f64 * 0.1, value: vec![*pitch], interpolation: Interpolation::Linear }).collect(),
                translations: vec![],
                scales: vec![],
            }],
            float_channels: vec![],
            controller_types: vec![],
            interpolator_types: vec![],
            events: vec![],
            warnings: vec![],
            actor_accumulator_track: None,
        };
        let mut pending = vec![
            ("S/WPNIdleReady.hkx".to_string(), clip(2.5, &[-45.0]), None),
            ("S/DirectAt_CapturePose_ReadyState.hkx".to_string(), clip(2.5, &[-45.0]), None),
            ("S/WPNFireSingleReady.hkx".to_string(), clip(0.3, &[0.0, 12.0, 0.0]), None),
            ("S/SneakWPNIdleReady.hkx".to_string(), clip(2.5, &[-29.0]), None),
            ("S/SneakWPNFireAutoReady.hkx".to_string(), clip(0.3, &[1.0, 5.0]), None),
        ];
        aim_reference_from_fire(&mut pending);
        for (name, pitch) in [("DirectAt_CapturePose_ReadyState", 0.0), ("DirectAt_CapturePose_SneakState", 1.0), ("WPNIdleReady", -45.0)] {
            let keys = &staged_clip(&pending, name).unwrap().channels[0].rotations;
            assert!(keys.iter().all(|key| key.value[0] == pitch), "{name}: {keys:?}");
        }
    }

    #[test]
    fn fo3_aimed_holds_are_centred_on_the_camera() {
        use super::super::weapon_retarget::{Rigid, rigid_inverse, rigid_mul, sample_pose, sight_alignment};
        use super::super::{AnimationClip, AnimationKeyframe, BoneChannel, Interpolation};
        use havok_native::animation::pose::{PoseSkeleton, QsTransform, quat_from_axis_angle, quat_mul, quat_rotate};
        let at = |translation: [f32; 3], rotation: [f32; 4]| QsTransform { translation, rotation, scale: [1.0; 3] };
        let sighted = [-std::f32::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2];
        let camera_at = [0.0f32, 0.0, 120.0];
        let rig = |hold: [f32; 3], turn_deg: f32| PoseSkeleton {
            bone_names: ["Root", "Camera", "COM", "RArm_Hand", "Weapon"].map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 0, 2, 3],
            reference_local: vec![
                QsTransform::IDENTITY,
                at(camera_at, QsTransform::IDENTITY.rotation),
                QsTransform::IDENTITY,
                at(std::array::from_fn(|axis| camera_at[axis] + hold[axis]), QsTransform::IDENTITY.rotation),
                at([0.0; 3], quat_mul(&quat_from_axis_angle(&[0.0, 1.0, 0.0], turn_deg.to_radians()), &sighted)),
            ],
        };
        let key = |time: f64, value: Vec<f64>| AnimationKeyframe { time, value, interpolation: Interpolation::Linear };
        let bob = BoneChannel {
            bone_name: "Camera".into(),
            rotations: vec![],
            translations: [[0.0, 0.0, 0.0], [0.0, 0.6, 0.0], [0.3, 1.0, 0.0]]
                .iter()
                .enumerate()
                .map(|(frame, step)| key(frame as f64 / 30.0, (0..3).map(|axis| f64::from(camera_at[axis]) + step[axis]).collect()))
                .collect(),
            scales: vec![],
        };
        let set = || -> Vec<PendingClip> {
            ["WPNIdleReady", "WPNIdleSighted", "WPNFireSingleSighted"]
                .map(|name| (format!("S/{name}.hkx"), AnimationClip { duration: 2.0 / 30.0, channels: vec![bob.clone()], ..Default::default() }, None))
                .into()
        };
        let in_camera = |clip: &AnimationClip, skeleton: &PoseSkeleton, time: f64| -> Rigid {
            let mut pose = sample_pose(clip, skeleton, time);
            let (camera, weapon) = (pose.model_at(1), pose.model_at(4));
            rigid_mul(&rigid_inverse(&(camera.rotation, camera.translation)), &(weapon.rotation, weapon.translation))
        };
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1.0e-3);

        let fo3 = rig([7.28, -8.21, -32.69], 4.2);
        let mut pending = set();
        let last = 2.0 / 30.0;
        let fire_before = in_camera(&pending[2].1, &fo3, last);
        let correction = sight_alignment(&pending[1].1, &fo3).expect("FO3's aim is off the camera's axis");
        let mut receipts = Vec::new();
        center_sighted_holds(&mut pending, &fo3, None, &mut receipts).unwrap();
        assert_eq!(receipts[0]["centred_sighted_clips"], json!(["WPNIdleSighted.hkx", "WPNFireSingleSighted.hkx"]));
        assert_eq!(pending[0].1.channels.len(), 1, "the hip idle keeps its own tracks");
        for (path, clip, _) in &pending[1..] {
            let (rotation, position) = in_camera(clip, &fo3, 0.0);
            assert!(close(position, [0.0, -8.21, -32.69]), "{path}: {position:?}");
            assert!(close(quat_rotate(&rotation, &[0.0, 1.0, 0.0]), [0.0, 0.0, -1.0]), "{path}: barrel straight ahead");
            assert!(close(quat_rotate(&rotation, &[0.0, 0.0, 1.0]), [0.0, 1.0, 0.0]), "{path}: level");
            assert!(sight_alignment(clip, &fo3).is_none(), "{path}: centred once");
        }
        // A later frame moves by the same camera-space correction: the camera bobs and the hold keeps its own motion.
        let (rotation, position) = in_camera(&pending[2].1, &fo3, last);
        let expected = rigid_mul(&correction, &fire_before);
        assert!(close(position, expected.1), "{position:?} vs {:?}", expected.1);
        assert!(close(quat_rotate(&rotation, &[0.0, 1.0, 0.0]), quat_rotate(&expected.0, &[0.0, 1.0, 0.0])));

        // With the gun: its front sight 10 units up the barrel and 5 over the bone lands on the axis; a dial or cheek rest doesn't count.
        let gun = [[0.0, 10.0, 5.0], [0.0, -5.0, 4.0], [4.0, 5.0, 9.0], [0.0, -30.0, 12.0]];
        let mut sighted = set();
        let mut receipts = Vec::new();
        center_sighted_holds(&mut sighted, &fo3, Some(&gun), &mut receipts).unwrap();
        assert!((receipts[0]["sight_lift"].as_f64().unwrap() - 3.21).abs() < 1.0e-3, "{}", receipts[0]);
        for (path, clip, _) in &sighted[1..] {
            let (rotation, position) = in_camera(clip, &fo3, 0.0);
            assert!(close(position, [0.0, -5.0, -32.69]), "{path}: {position:?}");
            let sight = quat_rotate(&rotation, &gun[0]);
            assert!(sight[1] + position[1] < 1.0e-3 && sight[1] + position[1] > -1.0e-3, "{path}: the sight on the axis");
        }

        let fnv = rig([0.05, -9.76, -31.33], 0.0);
        let mut centred = set();
        let mut receipts = Vec::new();
        center_sighted_holds(&mut centred, &fnv, Some(&[[0.0, 10.0, 5.0]]), &mut receipts).unwrap();
        assert!(receipts.is_empty());
        assert!(centred.iter().all(|(_, clip, _)| clip.channels.len() == 1), "FNV's aim is never touched");
    }

    #[test]
    fn a_set_with_no_aimed_clip_takes_its_familys_aimed_left_attack() {
        use WeaponClipAction::*;
        let candidate = |path: &str, action, playback_speed| WeaponClipCandidate { source_path: path.into(), action, playback_speed, optional: false };
        let source = ["meshes/characters/_1stperson/2haattackleftis.kf".to_string()];
        let auto = [
            candidate("meshes/characters/_1stperson/2haaim.kf", Aim, 1.0),
            candidate("meshes/characters/_1stperson/2haattackloop.kf", AttackLoop, 1.5),
        ];
        let stand_in = family_aimed_fire(&auto, &source).unwrap().expect("the family's aimed left attack");
        assert_eq!(
            (stand_in.source_path.as_str(), stand_in.action, stand_in.playback_speed),
            ("meshes/characters/_1stperson/2haattackleftis.kf", AttackIronSights, 1.5)
        );
        let mut aimed = auto.to_vec();
        aimed.push(candidate("meshes/characters/_1stperson/2haattackloopis.kf", AttackLoopIronSights, 1.5));
        assert!(family_aimed_fire(&aimed, &source).unwrap().is_none(), "its own aimed fire wins");
        assert!(family_aimed_fire(&auto, &[]).unwrap().is_none(), "heavy and launcher families have none");
    }

    #[test]
    fn hip_fire_with_no_aimed_version_fires_from_the_aimed_hold() {
        use super::super::weapon_retarget::{Rigid, rigid_inverse, rigid_mul, sample_pose, weapon_in_camera};
        use super::super::{AnimationClip, AnimationKeyframe, BoneChannel, Interpolation};
        use havok_native::animation::pose::{PoseSkeleton, QsTransform, quat_from_axis_angle, quat_rotate};
        let camera_at = [0.0f32, 0.0, 120.0];
        let rig = PoseSkeleton {
            bone_names: ["Root", "Camera", "COM", "RArm_Hand", "Weapon"].map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 0, 2, 3],
            reference_local: vec![QsTransform::IDENTITY; 5],
        };
        let key = |time: f64, value: Vec<f64>| AnimationKeyframe { time, value, interpolation: Interpolation::Linear };
        let hand = |frames: &[([f32; 3], f32)]| BoneChannel {
            bone_name: "RArm_Hand".into(),
            rotations: frames
                .iter()
                .enumerate()
                .map(|(frame, (_, yaw))| key(frame as f64 / 30.0, quat_from_axis_angle(&[0.0, 1.0, 0.0], yaw.to_radians()).map(f64::from).to_vec()))
                .collect(),
            translations: frames
                .iter()
                .enumerate()
                .map(|(frame, (offset, _))| key(frame as f64 / 30.0, (0..3).map(|axis| f64::from(camera_at[axis] + offset[axis])).collect()))
                .collect(),
            scales: vec![],
        };
        let camera = |kick: f32| BoneChannel {
            bone_name: "Camera".into(),
            rotations: vec![],
            translations: [0.0, kick].iter().enumerate().map(|(frame, up)| key(frame as f64 / 30.0, vec![0.0, f64::from(*up), 120.0])).collect(),
            scales: vec![],
        };
        let clip = |channels: Vec<BoneChannel>| AnimationClip { duration: 1.0 / 30.0, channels, ..Default::default() };
        let hip = [([10.0, -20.0, -25.0], 0.0), ([10.0, -19.0, -27.0], 3.0)];
        let mut pending: Vec<PendingClip> = vec![
            ("S/WPNIdleReady.hkx".into(), clip(vec![camera(0.0), hand(&[hip[0], hip[0]])]), None),
            ("S/WPNIdleSighted.hkx".into(), clip(vec![camera(0.0), hand(&[([6.18, -10.68, -9.47], 1.5); 2])]), None),
            ("S/WPNFireSingleReady.hkx".into(), clip(vec![camera(0.4), hand(&hip)]), None),
        ];
        let in_camera = |clip: &AnimationClip, time: f64| -> Rigid {
            let mut pose = sample_pose(clip, &rig, time);
            let (camera, weapon) = (pose.model_at(1), pose.model_at(4));
            rigid_mul(&rigid_inverse(&(camera.rotation, camera.translation)), &(weapon.rotation, weapon.translation))
        };
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1.0e-3);
        let hold = weapon_in_camera(&pending[1].1, &rig).unwrap();
        let (fire_start, fire_kick) = (in_camera(&pending[2].1, 0.0), in_camera(&pending[2].1, 1.0 / 30.0));

        let mut receipts = Vec::new();
        sighted_fire_from_hip_fire(&mut pending, &rig, &mut receipts).unwrap();
        assert_eq!(receipts, [json!({"synthesized":"WPNFireSingleSighted","from":"WPNFireSingleReady","moved_into":"aimed hold"})]);
        assert_eq!(pending.len(), 4, "no automatic fire, no aimed automatic fire");
        let (path, aimed, _) = &pending[3];
        assert_eq!(path, "S/WPNFireSingleSighted.hkx");
        let start = in_camera(aimed, 0.0);
        assert!(close(start.1, hold.1), "starts on the aimed hold: {:?} vs {:?}", start.1, hold.1);
        assert!(close(quat_rotate(&start.0, &[0.0, 1.0, 0.0]), quat_rotate(&hold.0, &[0.0, 1.0, 0.0])));
        let expected = rigid_mul(&rigid_mul(&hold, &rigid_inverse(&fire_start)), &fire_kick);
        let kick = in_camera(aimed, 1.0 / 30.0);
        assert!(close(kick.1, expected.1), "keeps the recoil: {:?} vs {:?}", kick.1, expected.1);

        receipts.clear();
        center_sighted_holds(&mut pending, &rig, None, &mut receipts).unwrap();
        assert_eq!(receipts[0]["centred_sighted_clips"], json!(["WPNIdleSighted.hkx", "WPNFireSingleSighted.hkx"]));
        assert!(close(in_camera(&pending[3].1, 0.0).1, in_camera(&pending[1].1, 0.0).1), "aimed fire still starts on the idle");

        let before = pending.len();
        receipts.clear();
        sighted_fire_from_hip_fire(&mut pending, &rig, &mut receipts).unwrap();
        assert_eq!((pending.len(), receipts.len()), (before, 0));
    }

    #[test]
    fn earlier_runs_set_folders_and_graphs_are_removed_and_nothing_else() {
        let temp = tempfile::tempdir().unwrap();
        let meshes = temp.path();
        let touch = |relative: &str| write_asset(&meshes.join(relative), b"x").unwrap();
        let stale = [
            "Actors/Character/_1stPerson/Animations/FNV_Pistol/WPNIdleSighted.hkx",
            "Actors/Character/Animations/FNV_Rifle_WeapHuntingRifle_3P/WPNIdleReady.hkx",
            "Actors/Character/_1stPerson/Animations/FO3_Pistol/WPNIdleSighted.hkx",
            "Actors/Character/_1stPerson/Behaviors/FNV_Pistol_WeapChinesePistol_1P_Wrapping_GunBehavior.hkx",
            "Actors/Character/Behaviors/fo3_rifle_weaphuntingrifle_3P_Wrapping_WeaponBehavior.hkx",
        ];
        let kept = [
            "Actors/Character/Animations/FalloutNV/IdleAnims/CheeringClapping.hkx",
            "Actors/Character/_1stPerson/Animations/Paired/Kill.hkx",
            "Actors/Character/_1stPerson/Behaviors/GunBehavior.hkx",
            "Actors/Character/Behaviors/B21_FNV_WeaponHumanRaceAdditive.hkx",
            "Actors/Deathclaw/Animations/FNV_Pistol/Idle.hkx",
        ];
        stale.iter().chain(&kept).for_each(|path| touch(path));
        assert_eq!(remove_earlier_set_outputs(meshes).unwrap(), stale.len());
        for path in stale {
            assert!(!meshes.join(path).exists(), "{path} survived");
        }
        for path in kept {
            assert!(meshes.join(path).is_file(), "{path} was removed");
        }
        assert_eq!(remove_earlier_set_outputs(&meshes.join("missing")).unwrap(), 0);
    }

    #[test]
    fn a_family_shares_only_what_its_conversion_reads() {
        let pistol = WeaponAnimationFields {
            animation_type: 3,
            grip_animation: 255,
            attack_animation: 32,
            reload_animation: 1,
            ammo_use: 1,
            automatic: false,
            per_round_reload: false,
            clip_size: 0,
            animation_multiplier: 1.0,
            attack_multiplier: 1.25,
            fire_rate: 0.0,
            attack_shots_sec: 1.0,
            reload_time: 0.0,
            non_firing: false,
        };
        let candidate = |action, speed| WeaponClipCandidate { source_path: "1hpequip.kf".into(), action, playback_speed: speed, optional: false };
        let equip = candidate(WeaponClipAction::Equip, 1.0);
        let faster = WeaponAnimationFields { attack_multiplier: 1.5, ..pistol.clone() };
        assert_eq!(prepared_key(&pistol, &equip), prepared_key(&faster, &equip));
        let fire = candidate(WeaponClipAction::Attack, 1.25);
        assert_ne!(prepared_key(&pistol, &fire), prepared_key(&faster, &fire));
        let other_attack = WeaponAnimationFields { attack_animation: 38, ..pistol.clone() };
        assert_ne!(prepared_key(&pistol, &equip), prepared_key(&other_attack, &equip));
        let slower = WeaponAnimationFields { animation_multiplier: 0.9, ..pistol.clone() };
        assert_ne!(prepared_key(&pistol, &equip), prepared_key(&slower, &equip));
    }

    #[test]
    fn a_family_shares_the_clips_most_sets_agree_on() {
        let hash = |byte: u8| blake3::hash(&[byte]);
        let set = |folder: &str, clips: &[(&str, u8)]| {
            clips.iter().map(|(name, content)| (format!("{folder}/{name}.hkx"), hash(*content))).collect::<Vec<_>>()
        };
        let a = set("F_A", &[("Idle", 1), ("Fire", 10)]);
        let b = set("F_B", &[("Idle", 1), ("Fire", 11)]);
        let c = set("F_C", &[("Idle", 1), ("Fire", 11)]);
        // A file only some sets have stays with them: the shared folder must not answer for it in the others.
        let d = set("F_D", &[("Idle", 1), ("Fire", 11), ("Extra", 5)]);
        let placed = place_family_clips(
            &[Some(("F_A", &a)), Some(("F_B", &b)), None, Some(("F_C", &c)), Some(("F_D", &d))],
            "F",
        );
        let (a, b, failed, c, d) = (
            placed[0].as_ref().unwrap(),
            placed[1].as_ref().unwrap(),
            &placed[2],
            placed[3].as_ref().unwrap(),
            placed[4].as_ref().unwrap(),
        );
        assert!(failed.is_none());
        assert_eq!(a.folders, ["F_A", "F"]);
        assert_eq!(a.moved["F_A/Idle.hkx"], "F/Idle.hkx");
        assert_eq!(a.moved["F_A/Fire.hkx"], "F_A/Fire.hkx");
        let writes = |placement: &ClipPlacement| placement.writes.iter().map(|(path, _, _)| path.clone()).collect::<Vec<_>>();
        assert_eq!(writes(a), ["F/Idle.hkx", "F_A/Fire.hkx"]);
        assert_eq!(b.folders, ["F"]);
        assert_eq!(writes(b), ["F/Fire.hkx"]);
        assert_eq!(c.folders, ["F"]);
        assert!(writes(c).is_empty());
        assert_eq!(d.folders, ["F_D", "F"]);
        assert_eq!(d.moved["F_D/Fire.hkx"], "F/Fire.hkx");
        assert_eq!(writes(d), ["F_D/Extra.hkx"]);
        let lone = place_family_clips(&[Some(("F_A", &set("F_A", &[("Idle", 1)])))], "F");
        assert_eq!(lone[0].as_ref().unwrap().folders, ["F"]);
        let x = set("F_X", &[("Fire", 20)]);
        let y = set("F_Y", &[("Fire", 21)]);
        let tie = place_family_clips(&[Some(("F_X", &x)), Some(("F_Y", &y))], "F");
        assert_eq!(tie[0].as_ref().unwrap().folders, ["F"]);
        assert_eq!(tie[1].as_ref().unwrap().folders, ["F_Y"]);
    }

    #[test]
    fn weapons_share_a_set_unless_their_clips_differ() {
        let pistol = WeaponAnimationFields {
            animation_type: 3,
            grip_animation: 255,
            attack_animation: 32,
            reload_animation: 11,
            ammo_use: 1,
            automatic: false,
            per_round_reload: false,
            clip_size: 0,
            animation_multiplier: 1.0,
            attack_multiplier: 1.25,
            fire_rate: 1.0,
            attack_shots_sec: 3.125,
            reload_time: 1.6667,
            non_firing: false,
        };
        let variant = WeaponAnimationFields { ammo_use: 2, fire_rate: 0.5, attack_shots_sec: 2.0, reload_time: 3.0, ..pistol.clone() };
        assert_eq!(animation_set_fields(&pistol), animation_set_fields(&variant));
        let faster = WeaponAnimationFields { attack_multiplier: 1.5, ..pistol.clone() };
        assert_ne!(animation_set_fields(&pistol), animation_set_fields(&faster));
        let no_ammo = WeaponAnimationFields { ammo_use: 0, ..pistol.clone() };
        assert_ne!(animation_set_fields(&pistol), animation_set_fields(&no_ammo));
        let no_rate = WeaponAnimationFields { attack_shots_sec: 0.0, ..pistol.clone() };
        assert_ne!(animation_set_fields(&pistol), animation_set_fields(&no_rate));
        let auto = WeaponAnimationFields { automatic: true, fire_rate: 10.0, ..pistol.clone() };
        assert_eq!(animation_set_fields(&auto), animation_set_fields(&WeaponAnimationFields { attack_shots_sec: 9.0, ..auto.clone() }));
        assert_ne!(animation_set_fields(&auto), animation_set_fields(&WeaponAnimationFields { fire_rate: 12.0, ..auto.clone() }));
        let rate_only = WeaponAnimationFields { fire_rate: 0.0, attack_shots_sec: 10.0, ..auto.clone() };
        assert_eq!(animation_set_fields(&auto), animation_set_fields(&rate_only));

        let staged = WeaponAttackTiming {
            attack_delay_seconds: 1.0,
            animation_attack_seconds: 0.4,
            refire_authority: "source_attack_shots_sec".into(),
            combined_source_bolt_cycle: false,
        };
        let timing = weapon_attack_timing(Some(staged.clone()), &variant).unwrap();
        assert_eq!(timing.attack_delay_seconds, 0.5);
        assert_eq!(timing.animation_attack_seconds, 0.4);
        let keyed = WeaponAttackTiming { refire_authority: "source_refire_text_key".into(), ..staged };
        assert_eq!(weapon_attack_timing(Some(keyed.clone()), &variant), Some(keyed));
    }

    #[test]
    fn multi_unit_ammo_catalog_uses_registered_target_ownership_and_source_units() {
        let interner = StringInterner::new();
        let profiles = [(0x800, 0), (0x801, 1), (0x802, 3), (0x803, 255)].map(|(local, units)| {
            (
                FormKey {
                    plugin: interner.intern("FO3.esm"),
                    local,
                },
                units,
            )
        });
        assert_eq!(legacy_ammo_catalog(Game::Fo3, profiles, &interner), json!({
            "version":1,"source_game":"fo3","weapons":[
                {"weapon":"000802:FO3.esm","units_per_shot":3},
                {"weapon":"000803:FO3.esm","units_per_shot":255}
            ]
        }));
    }

    #[test]
    fn automatic_loop_wrap_preserves_motion_and_record_shot_cadence() {
        let clip = super::super::AnimationClip {
            duration: 2.0 / 3.0,
            channels: vec![super::super::BoneChannel {
                bone_name: "Barrel".into(),
                translations: [0.0, 1.0 / 3.0, 2.0 / 3.0]
                    .into_iter()
                    .map(|time| super::super::AnimationKeyframe {
                        time,
                        value: vec![time, 0.0, 0.0],
                        interpolation: super::super::Interpolation::Linear,
                    })
                    .collect(),
                rotations: Vec::new(),
                scales: Vec::new(),
            }],
            events: vec![super::super::AnimationEvent {
                time: 0.1,
                source_time: 0.1,
                text: "weaponFire".into(),
            }],
            ..Default::default()
        };
        let repeated = repeat_fire_clip(&clip, 3, 0.05).unwrap();
        assert_eq!(repeated.duration, 2.0);
        assert_eq!(repeated.events.len(), 40);
        for (index, event) in repeated.events.iter().enumerate() {
            assert!((event.time - (index as f64 * 0.05).max(0.00001)).abs() < 1e-6);
        }
        let keys = &repeated.channels[0].translations;
        assert_eq!(keys.len(), 7);
        assert!(keys.windows(2).all(|pair| pair[0].time < pair[1].time));
        assert_eq!(keys.last().unwrap().time, 2.0);
    }

    #[test]
    fn per_round_reload_tail_does_not_repeat_ammo_transfer() {
        let clip = super::super::AnimationClip {
            duration: 1.5,
            events: [
                (0.0, "reloadStart"),
                (0.6, "reloadComplete"),
                (1.5, "reloadEnd"),
            ]
            .into_iter()
            .map(|(time, text)| super::super::AnimationEvent {
                time,
                source_time: time,
                text: text.into(),
            })
            .collect(),
            ..Default::default()
        };
        let loop_clip = slice_clip(&clip, 0.0, 0.6, false).unwrap();
        let tail = slice_clip(&clip, 0.6, clip.duration, true).unwrap();
        assert_eq!(
            loop_clip
                .events
                .iter()
                .filter(|event| event.text == "reloadComplete")
                .count(),
            1
        );
        assert_eq!(tail.events.len(), 1);
        assert_eq!(tail.events[0].text, "reloadEnd");
        assert!((tail.events[0].time - 0.9).abs() < 1.0e-5);
    }

    #[test]
    fn source_combined_bolt_cycle_sets_cooldown_without_fo4_second_bolt() {
        let interner = StringInterner::new();
        let mut record = Record::new(
            SigCode(*b"WEAP"),
            conv_legacy_model::ids::FormKey {
                plugin: interner.intern("Output.esm"),
                local: 0x800,
            },
        );
        let mut bytes = vec![0; 132];
        bytes[48..52].copy_from_slice(&0x0040_0100u32.to_le_bytes());
        bytes[67..69].copy_from_slice(&37u16.to_le_bytes());
        record.fields.push(conv_legacy_model::record::FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig(*b"DNAM"),
            value: FieldValue::Bytes(bytes.into()),
        });
        let timing = WeaponAttackTiming {
            attack_delay_seconds: 1.055_555_6,
            animation_attack_seconds: 1.194_444_4,
            refire_authority: "source_a_marker".into(),
            combined_source_bolt_cycle: true,
        };
        normalize_baked_weapon_stats(&mut record, &interner, Some(&timing), None).unwrap();
        let FieldValue::Bytes(bytes) = &record.fields[0].value else {
            panic!()
        };
        assert_eq!(u32::from_le_bytes(bytes[48..52].try_into().unwrap()), 0x100);
        assert_eq!(u16::from_le_bytes(bytes[67..69].try_into().unwrap()), 37);
        assert!(
            (f32::from_le_bytes(bytes[24..28].try_into().unwrap()) - 1.055_555_6).abs() < 1.0e-6
        );
        assert!(
            (f32::from_le_bytes(bytes[106..110].try_into().unwrap()) - 1.194_444_4).abs() < 1.0e-6
        );
    }

    #[test]
    fn automatic_rate_and_charge_duration_follow_source_timing() {
        let interner = StringInterner::new();
        for structured in [false, true] {
            let mut record = Record::new(
                SigCode(*b"WEAP"),
                conv_legacy_model::ids::FormKey {
                    plugin: interner.intern("Output.esm"),
                    local: 0x800,
                },
            );
            let (dnam, fnam) = if structured {
                (
                    FieldValue::Struct(vec![
                        (interner.intern("speed"), FieldValue::Float(3.0)),
                        (interner.intern("flags"), FieldValue::Uint(0x8000)),
                        (
                            interner.intern("animation_attack_seconds"),
                            FieldValue::Float(0.0),
                        ),
                    ]),
                    FieldValue::Struct(vec![(
                        interner.intern("animation_fire_seconds"),
                        FieldValue::Float(1.0),
                    )]),
                )
            } else {
                let mut bytes = vec![0; 132];
                bytes[4..8].copy_from_slice(&3.0f32.to_le_bytes());
                bytes[48..52].copy_from_slice(&0x8000u32.to_le_bytes());
                (
                    FieldValue::Bytes(bytes.into()),
                    FieldValue::Bytes(vec![0; 41].into()),
                )
            };
            for (sig, value) in [(b"DNAM", dnam), (b"FNAM", fnam)] {
                record.fields.push(conv_legacy_model::record::FieldEntry {
                    sig: conv_legacy_model::ids::SubrecordSig(*sig),
                    value,
                });
            }
            let timing = AutomaticWeaponTiming {
                animation_attack_seconds: 20.0 / 20.0,
                charge_seconds: Some(0.2),
            };
            normalize_baked_weapon_stats(&mut record, &interner, None, Some(&timing)).unwrap();
            match &record.fields[0].value {
                FieldValue::Bytes(bytes) => {
                    assert_eq!(f32::from_le_bytes(bytes[4..8].try_into().unwrap()), 1.0);
                    assert_eq!(f32::from_le_bytes(bytes[106..110].try_into().unwrap()), 1.0);
                    assert_eq!(
                        u32::from_le_bytes(bytes[48..52].try_into().unwrap()),
                        0x8200
                    );
                }
                FieldValue::Struct(fields) => {
                    for (name, expected) in [
                        ("speed", FieldValue::Float(1.0)),
                        ("animation_attack_seconds", FieldValue::Float(1.0)),
                        ("flags", FieldValue::Uint(0x8200)),
                    ] {
                        assert_eq!(
                            &fields
                                .iter()
                                .find(|(key, _)| interner.resolve(*key) == Some(name))
                                .unwrap()
                                .1,
                            &expected
                        );
                    }
                }
                _ => panic!(),
            }
            match &record.fields[1].value {
                FieldValue::Bytes(bytes) => {
                    assert_eq!(f32::from_le_bytes(bytes[..4].try_into().unwrap()), 0.2)
                }
                FieldValue::Struct(fields) => assert_eq!(fields[0].1, FieldValue::Float(0.2)),
                _ => panic!(),
            }
        }
    }

    /// The cloned fire clips must release the attack state one frame before the refire. B21_RELEASE_OUT keeps the staged files.
    #[test]
    #[ignore = "requires locally extracted FO3 and Fallout 4 assets"]
    fn real_fo3_32_pistol_fire_clips_release_the_attack_state_before_its_refire() {
        let root = repo();
        let source_roots = vec![root.join("extracted/fo3")];
        let target_root = root.join("extracted/fo4");
        let temporary = tempfile::tempdir().unwrap();
        let out = std::env::var_os("B21_RELEASE_OUT").map_or_else(|| temporary.path().to_path_buf(), PathBuf::from);
        let meshes = out.join("meshes");
        let fields = WeaponAnimationFields {
            animation_type: 3,
            grip_animation: 255,
            attack_animation: 26,
            reload_animation: 10,
            ammo_use: 1,
            automatic: false,
            per_round_reload: false,
            clip_size: 0,
            animation_multiplier: 1.0,
            attack_multiplier: 2.0,
            fire_rate: 1.0,
            attack_shots_sec: 6.0,
            reload_time: 2.3333,
            non_firing: false,
        };
        let key = "FO3_Pistol_WeapUniqueLawDog32CalPistol_1P";
        let paths = source_weapon_paths(&source_roots).unwrap();
        let actor = stage_actor_set(&fields, WeaponPerspective::First, key, &source_roots, &paths, &target_root, &meshes, &HashMap::new(), &[])
            .unwrap();
        let refire = actor.attack_timing.as_ref().unwrap().attack_delay_seconds;
        assert!((refire - 1.0 / 6.0).abs() < 1e-4, "{refire}");
        stage_weapon_graph(
            r"Actors\Character\_1stPerson\Behaviors\Pistol_GunWrappingBehavior.hkx",
            key,
            &actor,
            &target_root,
            &meshes,
            &VanillaClipDurations::default(),
            &[],
            &DonorGraphXml::default(),
            &mut ActorGraphClones::default(),
        )
        .unwrap();
        let graph = meshes.join(format!("Actors/Character/_1stPerson/Behaviors/{key}_Wrapping_GunBehavior.hkx"));
        let xml = havok_native::api::havok_hkx_to_xml(&source_vfs::read(graph).unwrap()).unwrap();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let param = |node: roxmltree::Node, name: &str| {
            node.children().find(|child| child.attribute("name") == Some(name)).and_then(|child| child.text()).map(str::to_string)
        };
        let mut checked = 0;
        for generator in doc.descendants().filter(|node| node.attribute("class") == Some("hkbClipGenerator")) {
            let animation = param(generator, "animationName").unwrap_or_default();
            let Some(stem) = animation.rsplit('\\').next().and_then(|file| file.strip_suffix(".hkx")) else { continue };
            if !stem.starts_with("WPNFireSingle") {
                continue;
            }
            let length = actor.clip_durations.iter().find(|(path, _)| path.ends_with(&format!("/{stem}.hkx"))).map(|(_, seconds)| *seconds).unwrap();
            let triggers = param(generator, "triggers").unwrap();
            let array = doc.descendants().find(|node| node.attribute("name") == Some(triggers.as_str())).unwrap();
            let release = array
                .descendants()
                .filter(|node| node.tag_name().name() == "hkobject" && param(*node, "relativeToEndOfClip").as_deref() == Some("1"))
                .map(|node| length + param(node, "localTime").unwrap().parse::<f64>().unwrap())
                .fold(f64::NEG_INFINITY, f64::max);
            assert!(release <= refire - 1.0 / 30.0 + 1e-5, "{stem}: released at {release} of {length}, refire {refire}");
            checked += 1;
        }
        assert!(checked >= 2, "the hip and sighted fire clips are both checked");
    }

    #[test]
    fn sight_camera_offset_puts_the_eye_on_the_sight_line() {
        use havok_native::animation::pose::{quat_from_axis_angle, quat_mul, quat_rotate};
        let sighted = [-std::f32::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2];
        let held = (sighted, [0.5, -3.0, -20.0]);
        let top = vec![[0.0, 15.0, 4.0], [0.0, -15.0, 9.0], [3.5, 15.0, 6.0], [0.0, 2.0, -1.0]];
        let fnv = SourceWeapon { points: top.clone(), sighting_node: Some([0.0, -25.0, 6.5]) };
        let offset = sight_camera_offset(&held, &fnv).unwrap();
        assert!((0..3).all(|axis| (offset[axis] - [0.5, 0.0, 3.5][axis]).abs() < 1e-4), "{offset:?}");
        let fo3 = SourceWeapon { points: top, sighting_node: None };
        let offset = sight_camera_offset(&held, &fo3).unwrap();
        assert!((0..3).all(|axis| (offset[axis] - [0.5, 0.0, 1.0][axis]).abs() < 1e-4), "{offset:?}");
        // Tilted 0.1 rad nose-down: the node 5 units behind the eye's plane drops 0.5 by the plane.
        let tilt = quat_mul(&quat_from_axis_angle(&[1.0, 0.0, 0.0], -0.1), &sighted);
        let offset = sight_camera_offset(&(tilt, [0.0, 0.0, -30.0]), &SourceWeapon { points: vec![], sighting_node: Some([0.0, -30.0, 2.0]) }).unwrap();
        let node = quat_rotate(&tilt, &[0.0, -30.0, 2.0]);
        assert!((offset[2] - (node[1] - (node[2] - 30.0) * (0.1f32).tan())).abs() < 1e-3, "{offset:?} {node:?}");
        let sideways = quat_from_axis_angle(&[0.0, 0.0, 1.0], std::f32::consts::FRAC_PI_2);
        assert!(sight_camera_offset(&(sideways, [0.0; 3]), &fnv).is_none());
    }

    #[test]
    #[ignore = "requires locally extracted FNV and Fallout 4 assets"]
    fn real_3p_guns_walk_and_aim_on_our_hold() {
        use super::super::weapon_retarget::{Rigid, rigid_inverse, rigid_mul, sample_pose};
        use havok_native::animation::pose::{Pose, quat_rotate};
        let root = repo();
        let source_roots = vec![root.join("extracted/fnv")];
        let target_root = root.join("extracted/fo4");
        let paths = source_weapon_paths(&source_roots).unwrap();
        let (_, record, target) = load_legacy_rigs(&source_roots, &target_root, false).unwrap();
        let bone = |name: &str| target.bone_names.iter().position(|b| b.eq_ignore_ascii_case(name)).unwrap();
        let (weapon, right, spine) = (bone("Weapon"), bone("RArm_Hand"), bone("Spine1"));
        let hold = |mut pose: Pose| -> (Rigid, [f32; 2]) {
            let world = pose.all_model();
            let rigid = |i: usize| -> Rigid { (world[i].rotation, world[i].translation) };
            let barrel = quat_rotate(&world[weapon].rotation, &[0.0, 1.0, 0.0]);
            let aim = [barrel[0].atan2(barrel[1]), barrel[2].atan2(barrel[0].hypot(barrel[1]))].map(f32::to_degrees);
            (rigid_mul(&rigid_inverse(&rigid(right)), &rigid(weapon)), aim)
        };
        let upper = |mut index: usize| loop {
            if index == spine {
                break true;
            }
            match usize::try_from(target.parent_indices[index]) {
                Ok(parent) => index = parent,
                Err(_) => break false,
            }
        };
        // FO4's turn-while-aimed masks: the add above Spine1, the walk below it.
        let masked = |add: &super::super::AnimationClip, walk: &super::super::AnimationClip, time: f64| {
            let (add, walk) = (sample_pose(add, &target, 0.0), sample_pose(walk, &target, time));
            Pose::from_local(target.clone(), (0..target.bone_count()).map(|i| if upper(i) { add.local_at(i).clone() } else { walk.local_at(i).clone() }).collect())
        };
        let close = |(a, aim_a): (Rigid, [f32; 2]), (b, aim_b): (Rigid, [f32; 2]), what: &str| {
            let gap = (0..3).map(|k| (a.1[k] - b.1[k]).powi(2)).sum::<f32>().sqrt();
            let turn = 2.0 * a.0.iter().zip(&b.0).map(|(p, q)| p * q).sum::<f32>().abs().min(1.0).acos().to_degrees();
            assert!(gap < 0.05 && turn < 0.2 && (0..2).all(|k| (aim_a[k] - aim_b[k]).abs() < 0.2), "{what}: gun {gap:.2} units / {turn:.2} deg off our hold, aim {aim_a:?} vs {aim_b:?}");
        };
        let pistol = WeaponAnimationFields {
            animation_type: 3,
            grip_animation: 255,
            attack_animation: 50,
            reload_animation: 20,
            ammo_use: 1,
            automatic: false,
            per_round_reload: true,
            clip_size: 6,
            animation_multiplier: 1.0,
            attack_multiplier: 0.7,
            fire_rate: 1.0,
            attack_shots_sec: 1.75,
            reload_time: 0.6333,
            non_firing: false,
        };
        let shotgun = WeaponAnimationFields { animation_type: 5, attack_animation: 26, reload_animation: 8, per_round_reload: false, clip_size: 2, attack_multiplier: 1.5, fire_rate: 2.0, attack_shots_sec: 3.2143, reload_time: 1.5, ..pistol.clone() };
        for (id, fields, donors) in [
            ("357", pistol, ["44Pistol\\Player", "44Pistol", "Pistol\\Player", "Pistol"].as_slice()),
            ("CaravanShotgun", shotgun, ["CombatShotgun\\Player", "CombatShotgun", "GripRifleStraight\\Player", "GripRifleStraight"].as_slice()),
        ] {
            let donors = donors.iter().map(|folder| format!("Actors\\Character\\Animations\\Weapon\\{folder}")).collect::<Vec<_>>();
            let meshes = tempfile::tempdir().unwrap();
            let staged = stage_actor_set(&fields, WeaponPerspective::Third, &format!("B21_Test{id}_3P"), &source_roots, &paths, &target_root, meshes.path(), &HashMap::new(), &donors)
                .unwrap();
            let clip = |name: &str| {
                let path = staged.clips.iter().find(|path| path.to_ascii_lowercase().ends_with(&format!("/{}.hkx", name.to_ascii_lowercase()))).unwrap_or_else(|| panic!("{id}: no {name}"));
                load_vanilla_clip(&meshes.path().join(path), &record, &super::super::AnimationClip::default()).unwrap().unwrap()
            };
            let (ready, add) = (clip("WPNIdleReady"), clip("WPNSightedAdd"));
            let (ours, aimed) = (hold(sample_pose(&ready, &target, 0.0)), hold(sample_pose(&clip("WPNIdleSighted"), &target, 0.0)));
            assert!(aimed.1.iter().all(|degrees| degrees.abs() < 1.0), "{id}: our aimed hold points {:?}", aimed.1);
            for (reference, fire) in [("DirectAt_CapturePose_ReadyState", "WPNFireSingleReady"), ("DirectAt_CapturePose_SneakState", "SneakWPNFireSingleReady")] {
                close(hold(sample_pose(&clip(reference), &target, 0.0)), hold(sample_pose(&clip(fire), &target, 0.0)), &format!("{id} {reference}"));
            }
            for name in ["WPNWalkForwardReady", "WPNRunForwardReady", "TurnInPlaceRight60_loop"] {
                let walk = clip(name);
                for time in [0.0, walk.duration / 2.0] {
                    close(hold(sample_pose(&walk, &target, time)), ours, &format!("{id} {name} at {time:.2}"));
                    close(hold(masked(&add, &walk, time)), aimed, &format!("{id} WPNSightedAdd over {name} at {time:.2}"));
                }
            }
        }
    }

    #[test]
    fn weapon_points_skip_shapes_without_a_shader() {
        use nif_core_native::model::{NifFile, NifValue};
        let mut nif = NifFile::new("fnv");
        let shape = |nif: &mut NifFile, property: &str, vertices: Vec<[f32; 3]>| {
            let property = nif.add_block(property, None) as i32;
            let data = nif.add_block("NiTriStripsData", None) as i32;
            nif.blocks[data as usize].set_field("Vertices", NifValue::Array(vertices.into_iter().map(NifValue::Vec3).collect()));
            let shape = nif.add_block("NiTriStrips", None);
            nif.blocks[shape].set_field("Rotation", NifValue::Matrix33([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]));
            nif.blocks[shape].set_field("Translation", NifValue::Vec3([0.0; 3]));
            nif.blocks[shape].set_field("Scale", NifValue::Float(1.0));
            nif.blocks[shape].set_field("Properties", NifValue::Array(vec![NifValue::Ref(property)]));
            nif.blocks[shape].set_field("Data", NifValue::Ref(data));
            NifValue::Ref(shape as i32)
        };
        let body = shape(&mut nif, "BSShaderPPLightingProperty", vec![[-9.0, -13.0, 0.0], [15.0, 4.0, 0.0]]);
        let pole = shape(&mut nif, "NiMaterialProperty", vec![[0.0, 0.0, 0.0], [0.0, 66.57, 0.0]]);
        nif.blocks[0].set_field("Children", NifValue::Array(vec![body, pole]));
        let points = weapon_points(&nif, 1.0).points;
        // Source +Y up is the Weapon bone's +Z.
        assert_eq!(points.len(), 2, "{points:?}");
        assert_eq!(points.iter().map(|point| point[2]).fold(f32::MIN, f32::max), 4.0);
    }

    #[test]
    fn sight_zooms_are_shared_per_offset_and_leave_scopes_alone() {
        use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
        let interner = StringInterner::new();
        let mut state = MapperState::new(
            std::iter::empty(),
            MapperOptions { output_plugin_name: "FNV.esm".into(), generated_object_id_floor: 0x900000, ..Default::default() },
        );
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        let fallout4 = interner.intern("Fallout4.esm");
        let weapon = |zoom: u32| {
            let mut record = Record::new(SigCode(*b"WEAP"), FormKey { plugin: interner.intern("FNV.esm"), local: 0x800 });
            record.fields.push(conv_legacy_model::record::FieldEntry {
                sig: conv_legacy_model::ids::SubrecordSig(*b"WZMD"),
                value: FieldValue::FormKey(FormKey { plugin: fallout4, local: zoom }),
            });
            record
        };
        let zoom_of = |record: &Record| match record.fields[0].value {
            FieldValue::FormKey(key) => key,
            _ => unreachable!(),
        };
        let mut zooms = BTreeMap::new();
        let (mut pistol, mut rifle, mut scoped, mut level) = (weapon(0x04B246), weapon(0x1EC01E), weapon(0x0AF2A9), weapon(0x1EC01E));
        assert_eq!(set_sight_zoom(&mut pistol, [0.3, 0.0, -1.234], "B21_ZM_Pistol", &mut zooms, &mut mapper).unwrap().as_deref(), Some("B21_ZM_Pistol"));
        assert_eq!(set_sight_zoom(&mut rifle, [0.302, 0.0, -1.231], "B21_ZM_Rifle", &mut zooms, &mut mapper).unwrap().as_deref(), Some("B21_ZM_Pistol"));
        assert_eq!(set_sight_zoom(&mut scoped, [0.3, 0.0, -1.234], "B21_ZM_Scoped", &mut zooms, &mut mapper).unwrap(), None);
        assert_eq!(set_sight_zoom(&mut level, [0.01, 0.0, 0.02], "B21_ZM_Level", &mut zooms, &mut mapper).unwrap(), None);
        assert_eq!(zooms.len(), 1);
        let (key, record) = zooms.values().next().unwrap();
        assert_eq!((zoom_of(&pistol), zoom_of(&rifle)), (*key, *key));
        assert_eq!(zoom_of(&scoped), FormKey { plugin: fallout4, local: 0x0AF2A9 });
        assert_eq!(zoom_of(&level), FormKey { plugin: fallout4, local: 0x04B246 });
        let FieldValue::Bytes(gnam) = &record.fields.iter().find(|entry| entry.sig.0 == *b"GNAM").unwrap().value else { panic!() };
        let floats = |at: usize| f32::from_le_bytes(gnam[at..at + 4].try_into().unwrap());
        assert_eq!((gnam.len(), &gnam[..12], floats(12), floats(16), floats(20)), (24, &[0u8; 12][..], 0.3, 0.0, -1.23));
        let id = key.local;
        drop(mapper);
        assert!(state.converter_ids.run_text().contains(&format!("{id:06X}\tFNV.esm\tZOOM.sight|30|0|-123\n")), "keyed by the offset");
    }

    #[test]
    fn first_person_camera_holds_still_and_the_rig_keeps_its_place_in_view() {
        use super::super::weapon_retarget::{rigid_inverse, rigid_mul, sample_pose, steady_first_person_camera};
        use super::super::{AnimationClip, AnimationKeyframe, BoneChannel, Interpolation};
        use havok_native::animation::pose::{PoseSkeleton, QsTransform, quat_from_axis_angle};
        let at = |translation: [f32; 3]| QsTransform { translation, ..QsTransform::IDENTITY };
        let rig = PoseSkeleton {
            bone_names: ["Root", "Camera", "COM", "Weapon"].map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 0, 2],
            reference_local: vec![QsTransform::IDENTITY, at([0.0, 0.03, 120.48]), at([0.0, 0.0, 68.91]), at([8.3, 26.7, 41.2])],
        };
        let key = |time: f64, value: Vec<f64>| AnimationKeyframe { time, value, interpolation: Interpolation::Linear };
        let camera = |forward: [f64; 3]| BoneChannel {
            bone_name: "Camera".into(),
            rotations: [0.0, 0.1, 0.2].map(|time| key(time, quat_from_axis_angle(&[1.0, 0.0, 0.0], (time * 0.05) as f32).iter().map(|&v| f64::from(v)).collect())).to_vec(),
            translations: [0.0, 0.1, 0.2].iter().zip(forward).map(|(&time, y)| key(time, vec![0.0, 0.03 + y, 120.48])).collect(),
            scales: vec![],
        };
        let recoil = BoneChannel {
            bone_name: "Weapon".into(),
            rotations: vec![],
            translations: [(0.0, 26.7), (0.1, 25.75), (0.2, 26.7)].map(|(time, y)| key(time, vec![8.3, y, 41.2])).to_vec(),
            scales: vec![],
        };
        let mut fire = AnimationClip { duration: 0.2, channels: vec![camera([0.23, 2.0, 0.23]), recoil], ..Default::default() };
        let in_view = |clip: &AnimationClip, time: f64| {
            let mut pose = sample_pose(clip, &rig, time);
            let (camera, weapon) = (pose.model_at(1), pose.model_at(3));
            (camera.translation, rigid_mul(&rigid_inverse(&(camera.rotation, camera.translation)), &(weapon.rotation, weapon.translation)))
        };
        let before: Vec<_> = (0..=6).map(|frame| in_view(&fire, frame as f64 / 30.0)).collect();
        steady_first_person_camera(&mut fire, &rig).unwrap();
        for (frame, (_, held)) in before.iter().enumerate() {
            let (camera_at, now) = in_view(&fire, frame as f64 / 30.0);
            assert!(camera_at.iter().zip([0.0, 0.03, 120.48]).all(|(a, b)| (a - b).abs() < 1e-3), "frame {frame}: camera at {camera_at:?}");
            assert!((0..3).all(|axis| (now.1[axis] - held.1[axis]).abs() < 1e-3), "frame {frame}: gun in view {:?} vs {:?}", now.1, held.1);
            assert!((0..4).all(|axis| (now.0[axis] - held.0[axis]).abs() < 1e-4), "frame {frame}: gun's turn in view");
        }
        let still = AnimationClip { duration: 0.2, channels: vec![camera([0.0; 3])], ..Default::default() };
        let mut steadied = still.clone();
        steady_first_person_camera(&mut steadied, &rig).unwrap();
        assert_eq!(steadied.channels.len(), 1);
        assert_eq!(steadied.channels[0].translations.len(), still.channels[0].translations.len(), "a still camera is not rekeyed");
    }

    #[test]
    fn held_action_carries_fo4s_gun_motion_on_our_hold() {
        use super::super::weapon_retarget::{Rigid, rigid_inverse, rigid_mul, sample_pose};
        use super::super::{AnimationClip, AnimationEvent, AnimationKeyframe, BoneChannel, Interpolation};
        use havok_native::animation::pose::{PoseSkeleton, QsTransform, quat_conjugate, quat_from_axis_angle, quat_mul, quat_rotate};
        let at = |translation: [f32; 3]| QsTransform { translation, ..QsTransform::IDENTITY };
        let names = ["Root", "Camera", "COM", "Spine1", "RArm_UpperArm", "RArm_ForeArm1", "RArm_Hand", "Weapon", "LArm_UpperArm", "LArm_ForeArm1", "LArm_Hand", "Pelvis"];
        let rig = PoseSkeleton {
            bone_names: names.map(String::from).to_vec(),
            parent_indices: vec![-1, 0, 0, 2, 3, 4, 5, 6, 3, 8, 9, 2],
            reference_local: vec![
                QsTransform::IDENTITY, at([0.0, 0.0, 120.0]), at([0.0, 0.0, 69.0]), at([0.0, 0.0, 10.0]),
                at([12.0, -20.0, 21.0]), at([1.0, 24.0, -12.0]), at([-5.0, 23.0, 22.0]), at([0.0, 2.0, 0.0]),
                at([-12.0, -20.0, 21.0]), at([8.0, 30.0, -8.0]), at([6.0, 30.0, 20.0]), QsTransform::IDENTITY,
            ],
        };
        let bone = |name: &str| names.iter().position(|known| *known == name).unwrap();
        let key = |time: f64, value: &[f32]| AnimationKeyframe { time, value: value.iter().map(|&v| f64::from(v)).collect(), interpolation: Interpolation::Linear };
        let channel = |name: &str, keys: &[(f64, [f32; 4], [f32; 3])]| BoneChannel {
            bone_name: name.into(),
            rotations: keys.iter().map(|(time, rotation, _)| key(*time, rotation)).collect(),
            translations: keys.iter().map(|(time, _, translation)| key(*time, translation)).collect(),
            scales: vec![],
        };
        let still = QsTransform::IDENTITY.rotation;
        let rest = |name: &str| channel(name, &[(0.0, still, rig.reference_local[bone(name)].translation)]);
        let our_grip = quat_from_axis_angle(&[0.0, 0.0, 1.0], 0.17);
        let hold = AnimationClip {
            duration: 1.0,
            channels: vec![
                rest("COM"), rest("Spine1"), rest("RArm_UpperArm"), rest("RArm_ForeArm1"), rest("LArm_UpperArm"), rest("LArm_ForeArm1"),
                channel("RArm_Hand", &[(0.0, our_grip, [1.0, 23.0, 22.0]), (1.0, our_grip, [1.0, 23.5, 22.0])]),
                channel("Weapon", &[(0.0, still, [0.0, 0.0, 0.0])]),
                channel("LArm_Hand", &[(0.0, still, [15.9, 28.8, 20.0])]),
            ],
            ..Default::default()
        };
        let fo4_idle = AnimationClip { duration: 1.0, channels: vec![rest("RArm_Hand"), rest("Weapon"), rest("LArm_Hand")], ..Default::default() };
        let tip = quat_from_axis_angle(&[1.0, 0.0, 0.0], -0.35);
        let bash = AnimationClip {
            duration: 0.5,
            channels: vec![
                channel("RArm_Hand", &[(0.0, still, [-5.0, 23.0, 22.0]), (7.0 / 30.0, tip, [-5.0, 29.0, 22.0]), (0.5, still, [-5.0, 23.0, 22.0])]),
                rest("Weapon"),
                rest("LArm_Hand"),
                channel("COM", &[(0.0, still, [0.0, 0.0, 69.0]), (7.0 / 30.0, still, [0.0, 3.0, 69.0]), (0.5, still, [0.0, 0.0, 69.0])]),
                channel("Pelvis", &[(0.0, still, [0.0, 0.0, 0.0]), (0.5, still, [0.0, 1.0, 0.0])]),
            ],
            events: vec![AnimationEvent { time: 0.2, source_time: 0.2, text: "HitFrame".into() }],
            ..Default::default()
        };
        let rigid = |world: &[QsTransform], at: usize| -> Rigid { (world[at].rotation, world[at].translation) };
        let within = |world: &[QsTransform], from: usize, to: usize| rigid_mul(&rigid_inverse(&rigid(world, from)), &rigid(world, to));
        let close = |a: [f32; 3], b: [f32; 3], limit: f32| (0..3).all(|axis| (a[axis] - b[axis]).abs() < limit);
        let (camera, weapon, left) = (bone("Camera"), bone("Weapon"), bone("LArm_Hand"));
        let held = sample_pose(&hold, &rig, 0.0).all_model();
        let rest_gun = within(&sample_pose(&fo4_idle, &rig, 0.0).all_model(), camera, weapon);

        let hybrid = held_action_hybrid(&bash, &fo4_idle, &hold, &rig).unwrap();
        assert_eq!((hybrid.duration, hybrid.events.len()), (0.5, 1), "FO4's length and events");
        assert!(hybrid.channels.iter().any(|channel| channel.bone_name == "Pelvis"), "the legs stay FO4's");
        let spine = hybrid.channels.iter().find(|channel| channel.bone_name == "Spine1").unwrap();
        assert!(spine.translations.iter().all(|key| key.value == spine.translations[0].value), "Spine1, which FO4 leaves still, holds the hold's");
        let lunge = |time: f64| sample_pose(&hybrid, &rig, time).all_model()[bone("COM")].translation[1];
        assert!((lunge(7.0 / 30.0) - lunge(0.0) - 3.0).abs() < 1e-3, "COM lunges with FO4's");
        for frame in [0, 3, 7, 8, 12, 15] {
            let time = frame as f64 / 30.0;
            let (world, fo4) = (sample_pose(&hybrid, &rig, time).all_model(), sample_pose(&bash, &rig, time).all_model());
            let (gun, theirs) = (within(&world, camera, weapon), within(&fo4, camera, weapon));
            let moved: [f32; 3] = std::array::from_fn(|axis| theirs.1[axis] - rest_gun.1[axis]);
            assert!(close(gun.1, std::array::from_fn(|axis| within(&held, camera, weapon).1[axis] + moved[axis]), 0.01), "frame {frame}: gun at {:?}", gun.1);
            let barrel = |rotation: &[f32; 4]| quat_rotate(rotation, &[0.0, 1.0, 0.0]);
            let turn = quat_mul(&theirs.0, &quat_conjugate(&rest_gun.0));
            assert!(close(barrel(&gun.0), quat_rotate(&turn, &barrel(&within(&held, camera, weapon).0)), 0.01), "frame {frame}: barrel");
        }
        for time in [0.0, 0.5] {
            let world = sample_pose(&hybrid, &rig, time).all_model();
            for hand in ["RArm_Hand", "LArm_Hand"] {
                assert!(close(within(&world, camera, bone(hand)).1, within(&held, camera, bone(hand)).1, 0.01), "t {time}: {hand}");
            }
        }

        let throw = AnimationClip {
            duration: 0.5,
            channels: vec![
                rest("RArm_Hand"),
                rest("Weapon"),
                channel("LArm_Hand", &[(0.0, still, [6.0, 30.0, 20.0]), (7.0 / 30.0, still, [6.0, 20.0, 28.0]), (0.5, still, [6.0, 30.0, 20.0])]),
            ],
            ..Default::default()
        };
        let thrown = held_action_hybrid(&throw, &fo4_idle, &hold, &rig).unwrap();
        for (frame, off) in [(0, [0.0, 0.0, 0.0]), (7, [0.0, -10.0, 8.0]), (15, [0.0, 0.0, 0.0])] {
            let world = sample_pose(&thrown, &rig, frame as f64 / 30.0).all_model();
            let (ours, on_gun) = (within(&world, camera, left).1, within(&held, camera, left).1);
            assert!(close(ours, std::array::from_fn(|axis| on_gun[axis] + off[axis]), 0.05), "throw frame {frame}: left hand at {ours:?}");
            assert!(close(within(&world, camera, weapon).1, within(&held, camera, weapon).1, 0.01), "throw frame {frame}: the gun holds still");
        }
    }

    #[test]
    fn first_person_clips_take_fo4s_fov_for_their_state() {
        use super::super::{AnimationClip, AnimationKeyframe, BoneChannel, Interpolation};
        let key = |time: f64| AnimationKeyframe { time, value: vec![0.0, 0.0, 0.0, 1.0], interpolation: Interpolation::Linear };
        let channel = |bone: &str| BoneChannel { bone_name: bone.into(), rotations: vec![key(0.0), key(0.5)], translations: vec![], scales: vec![] };
        let clip = |bones: &[&str]| AnimationClip { duration: 0.5, channels: bones.iter().map(|bone| channel(bone)).collect(), ..Default::default() };
        let mut pending: Vec<PendingClip> = vec![
            ("S/WPNIdleSighted.hkx".into(), clip(&["COM"]), None),
            ("S/WPNWalkForwardSighted.hkx".into(), clip(&["COM", "Camera Control"]), None),
            ("S/WPNFireSingleReadyA.hkx".into(), clip(&["COM"]), None),
        ];
        let mut asked = Vec::new();
        key_first_person_fov(&mut pending, |name| {
            asked.push(name.to_string());
            Ok((name == "WPNIdleSighted").then(|| vec![([0.0, 0.0, 0.0, 1.0], [0.0, 0.0, -5.486])]))
        })
        .unwrap();
        assert_eq!(asked, ["WPNIdleSighted", "WPNFireSingleReadyA"]);
        let fov = |clip: &AnimationClip| clip.channels.iter().find(|channel| channel.bone_name == "Camera Control").map(|channel| channel.translations.iter().map(|key| key.value[2]).collect::<Vec<_>>());
        assert_eq!(fov(&pending[0].1), Some(vec![-5.486f32 as f64; 2]));
        assert_eq!(pending[1].1.channels[1].translations.len(), 0, "FO4's own aimed walk keeps its track");
        assert_eq!(fov(&pending[2].1), None);
    }

    #[test]
    #[ignore = "requires locally extracted FNV and Fallout 4 assets"]
    fn real_rifle_locomotion_hybrids_bob_at_vanilla_frequency_and_keep_the_hold_grip() {
        use super::super::weapon_retarget::{Rigid, rigid_inverse, rigid_mul, sample_pose};
        let root = repo();
        let source_roots = vec![root.join("extracted/fnv")];
        let target_root = root.join("extracted/fo4");
        let temporary = tempfile::tempdir().unwrap();
        let fields = WeaponAnimationFields {
            animation_type: 5,
            grip_animation: 255,
            attack_animation: 68,
            reload_animation: 12,
            ammo_use: 1,
            automatic: false,
            per_round_reload: false,
            clip_size: 0,
            animation_multiplier: 1.1,
            attack_multiplier: 1.4,
            fire_rate: 1.0,
            attack_shots_sec: 1.2158,
            reload_time: 2.1633,
            non_firing: false,
        };
        let donor = ["Actors\\Character\\_1stPerson\\Animations\\CombatShotgun".to_string()];
        let paths = source_weapon_paths(&source_roots).unwrap();
        let stage = |meshes: &Path| {
            stage_actor_set(&fields, WeaponPerspective::First, "B21_TestVarmint", &source_roots, &paths, &target_root, meshes, &HashMap::new(), &donor)
                .unwrap()
        };
        let staged = stage(temporary.path());
        assert_eq!(staged.receipt["still_locomotion"], json!([]));
        {
            let (_, record, target) = load_legacy_rigs(&source_roots, &target_root, true).unwrap();
            let folder = target_root.join("meshes/actors/character/_1stperson/animations/combatshotgun");
            assert!(check_held_actions(temporary.path(), &staged.clips, &folder, &record, &target) >= 4);
        }
        let again = tempfile::tempdir().unwrap();
        stage(again.path());
        for clip in &staged.clips {
            let read = |root: &Path| source_vfs::read(root.join(clip)).unwrap();
            assert!(read(temporary.path()) == read(again.path()), "{clip} differs between runs");
        }
        let (_, record, target) = load_legacy_rigs(&source_roots, &target_root, true).unwrap();
        let bone = |name: &str| target.bone_names.iter().position(|b| b == name).unwrap();
        let (camera, weapon, right, left) = (bone("Camera"), bone("Weapon"), bone("RArm_Hand"), bone("LArm_Hand"));
        let load = |path: PathBuf| load_vanilla_clip(&path, &record, &super::super::AnimationClip::default()).unwrap().unwrap();
        let ours = |name: &str| load(temporary.path().join(format!("{}/{name}.hkx", staged.folder)));
        let rigid = |world: &[havok_native::animation::pose::QsTransform], bone: usize| -> Rigid { (world[bone].rotation, world[bone].translation) };
        let within = |world: &[havok_native::animation::pose::QsTransform], from: usize, to: usize| rigid_mul(&rigid_inverse(&rigid(world, from)), &rigid(world, to));
        // Strongest DFT bin over one loop: the oscillation's cycles per clip.
        let cycles = |signal: &[f32]| {
            let mean = signal.iter().sum::<f32>() / signal.len() as f32;
            let power = |k: usize| {
                let (re, im) = signal.iter().enumerate().fold((0.0f32, 0.0f32), |(re, im), (i, v)| {
                    let phase = std::f32::consts::TAU * (k * i) as f32 / signal.len() as f32;
                    (re + (v - mean) * phase.cos(), im - (v - mean) * phase.sin())
                });
                re * re + im * im
            };
            (1..signal.len() / 2).max_by(|&a, &b| power(a).total_cmp(&power(b))).unwrap()
        };
        let correlation = |a: &[f32], b: &[f32]| {
            let mean = |s: &[f32]| s.iter().sum::<f32>() / s.len() as f32;
            let (ma, mb) = (mean(a), mean(b));
            let dot = |x: &[f32], mx: f32, y: &[f32], my: f32| x.iter().zip(y).map(|(x, y)| (x - mx) * (y - my)).sum::<f32>();
            dot(a, ma, b, mb) / (dot(a, ma, a, ma) * dot(b, mb, b, mb)).sqrt()
        };
        let distance = |a: [f32; 3], b: [f32; 3]| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt();
        // FO4 crossfades states in local space: nlerp per bone, and a bone only one clip keys takes that clip's value.
        // The worst left-hand distance is taken over a grid of both clips' times.
        let crossfade = |target: &havok_native::animation::pose::PoseSkeleton, a: &super::super::AnimationClip, b: &super::super::AnimationClip| {
            use havok_native::animation::pose::{Pose, QsTransform, quat_normalize};
            let bone = |name: &str| target.bone_names.iter().position(|b| b == name).unwrap();
            let (weapon, left) = (bone("Weapon"), bone("LArm_Hand"));
            let keyed = |clip: &super::super::AnimationClip| -> Vec<bool> {
                target.bone_names.iter().map(|name| clip.channels.iter().any(|channel| &channel.bone_name == name)).collect()
            };
            let (keyed_a, keyed_b) = (keyed(a), keyed(b));
            let grip = |mut pose: Pose| within(&pose.all_model(), weapon, left).1;
            let mut worst = 0.0f32;
            for i in 0..6 {
                for j in 0..6 {
                    let (pa, pb) = (sample_pose(a, target, a.duration * f64::from(i) / 6.0), sample_pose(b, target, b.duration * f64::from(j) / 6.0));
                    let locals = (0..target.bone_count())
                        .map(|bone| {
                            let (x, y) = (pa.local_at(bone), pb.local_at(bone));
                            match (keyed_a[bone], keyed_b[bone]) {
                                (true, false) => x.clone(),
                                (false, true) => y.clone(),
                                _ => {
                                    let sign = if x.rotation.iter().zip(&y.rotation).map(|(p, q)| p * q).sum::<f32>() < 0.0 { -1.0 } else { 1.0 };
                                    QsTransform {
                                        translation: std::array::from_fn(|k| (x.translation[k] + y.translation[k]) / 2.0),
                                        rotation: quat_normalize(&std::array::from_fn(|k| (x.rotation[k] + sign * y.rotation[k]) / 2.0)),
                                        scale: std::array::from_fn(|k| (x.scale[k] + y.scale[k]) / 2.0),
                                    }
                                }
                            }
                        })
                        .collect();
                    let (ga, gb) = (grip(pa), grip(pb));
                    let middle = grip(Pose::from_local(target.clone(), locals));
                    worst = worst.max(distance(middle, std::array::from_fn(|k| (ga[k] + gb[k]) / 2.0)));
                }
            }
            worst
        };
        for (name, hold_name) in [
            ("WPNWalkForwardReady", "WPNIdleReady"),
            ("WPNRunForwardReady", "WPNIdleReady"),
            ("WPNRunLeftReady", "WPNIdleReady"),
            ("WPNRunRightReady", "WPNIdleReady"),
            ("WPNWalkForwardSighted", "WPNIdleSighted"),
        ] {
            let (hybrid, hold) = (ours(name), ours(hold_name));
            let vanilla = load(target_root.join(format!("meshes/actors/character/_1stperson/animations/combatshotgun/{name}.hkx")));
            assert!((hybrid.duration - vanilla.duration).abs() < 1e-4, "{name}");
            let feet = |clip: &super::super::AnimationClip| {
                clip.events.iter().filter(|e| e.text.starts_with("Foot")).map(|e| (e.text.clone(), (e.time * 100.0).round() as i64)).collect::<Vec<_>>()
            };
            assert!(feet(&vanilla).len() >= 2 && feet(&hybrid) == feet(&vanilla), "{name}: {:?}", feet(&hybrid));
            let frames = super::super::target_sample_count(vanilla.duration, 30.0) - 1;
            let (mut camera_z, mut vanilla_z, mut gun, mut swing) = (vec![], vec![], vec![[0.0f32; 3]; 0], vec![[0.0f32; 3]; 0]);
            let (mut grip_drift, mut left_drift) = (0.0f32, 0.0f32);
            let held = sample_pose(&hold, &target, 0.0).all_model();
            for frame in 0..frames {
                let time = vanilla.duration * frame as f64 / frames as f64;
                let (world, base) = (sample_pose(&hybrid, &target, time).all_model(), sample_pose(&vanilla, &target, time).all_model());
                camera_z.push(world[camera].translation[2]);
                vanilla_z.push(base[camera].translation[2]);
                gun.push(within(&world, camera, weapon).1);
                swing.push(within(&base, camera, right).1);
                grip_drift = grip_drift.max(distance(within(&world, right, weapon).1, within(&held, right, weapon).1));
                left_drift = left_drift.max(distance(within(&world, weapon, left).1, within(&held, weapon, left).1));
            }
            assert_eq!(cycles(&camera_z), cycles(&vanilla_z), "{name} camera bob");
            assert!(correlation(&camera_z, &vanilla_z) > 0.99, "{name} camera bob");
            let axis = (0..3)
                .max_by(|&a, &b| {
                    let spread = |axis: usize| swing.iter().map(|p| p[axis]).fold(f32::MIN, f32::max) - swing.iter().map(|p| p[axis]).fold(f32::MAX, f32::min);
                    spread(a).total_cmp(&spread(b))
                })
                .unwrap();
            let (gun, swing): (Vec<f32>, Vec<f32>) = gun.iter().zip(&swing).map(|(g, s)| (g[axis], s[axis])).unzip();
            assert_eq!(cycles(&gun), cycles(&swing), "{name} gun sway");
            assert!(correlation(&gun, &swing) > 0.9, "{name} gun sway {}", correlation(&gun, &swing));
            assert!(grip_drift < 0.05, "{name} gun left the right hand by {grip_drift}");
            assert!(left_drift < 1.0, "{name} left hand left the gun by {left_drift}");
            let fade = crossfade(&target, &hold, &hybrid);
            println!("type 5 Varmint {hold_name} -> {name}: {fade:.2}");
            assert!(fade < 0.1, "{hold_name} to {name}: left hand {fade} off the gun halfway through the crossfade");
        }
        let fade = crossfade(&target, &ours("WPNRunForwardReady"), &ours("WPNSprint"));
        println!("type 5 Varmint WPNRunForwardReady -> WPNSprint: {fade:.2}");
        assert!(fade < 0.1, "WPNRunForwardReady to WPNSprint: left hand {fade} off the gun halfway through the crossfade");
        for (id, animation_type, attack_animation, reload_animation, automatic, rate, donor) in [
            ("ServiceRifle", 6, 38, 5, false, 1.0, "CombatShotgun"),
            ("LaserRifle", 7, 44, 1, false, 1.0, "CombatShotgun"),
            ("Minigun", 8, 80, 4, true, 20.0, "Minigun"),
            ("MissileLauncher", 9, 32, 4, false, 1.0, "MissileLauncher"),
        ] {
            let fields = WeaponAnimationFields { animation_type, attack_animation, reload_animation, automatic, fire_rate: rate, attack_shots_sec: rate, ..fields.clone() };
            let donor = [format!("Actors\\Character\\_1stPerson\\Animations\\{donor}")];
            let meshes = tempfile::tempdir().unwrap();
            let staged = stage_actor_set(&fields, WeaponPerspective::First, &format!("B21_Test{id}"), &source_roots, &paths, &target_root, meshes.path(), &HashMap::new(), &donor)
                .unwrap();
            let clip = |name: &str| {
                let path = meshes.path().join(format!("{}/{name}.hkx", staged.folder));
                source_vfs::is_file(&path).then(|| load(path))
            };
            for (from, to) in [("WPNIdleReady", "WPNRunForwardReady"), ("WPNIdleSighted", "WPNWalkForwardSighted"), ("WPNRunForwardReady", "WPNSprint")] {
                let (Some(a), Some(b)) = (clip(from), clip(to)) else { continue };
                let fade = crossfade(&target, &a, &b);
                println!("type {animation_type} {id} {from} -> {to}: {fade:.2}");
                assert!(fade < 0.1, "{id} {from} to {to}: left hand {fade} off the gun halfway through the crossfade");
            }
        }
    }

    #[test]
    #[ignore = "requires locally extracted FNV and Fallout 4 assets"]
    fn real_zoom_tool_fire_states_hold_the_aim_pose_without_fire_events() {
        let root = repo();
        let source_roots = vec![root.join("extracted/fnv")];
        let paths = source_weapon_paths(&source_roots).unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let fields = WeaponAnimationFields {
            animation_type: 3,
            grip_animation: 255,
            attack_animation: 32,
            reload_animation: 11,
            ammo_use: 1,
            automatic: false,
            per_round_reload: false,
            clip_size: 0,
            animation_multiplier: 1.0,
            attack_multiplier: 1.3,
            fire_rate: 1.0,
            attack_shots_sec: 1.69,
            reload_time: 1.3,
            non_firing: true,
        };
        for perspective in [WeaponPerspective::Third, WeaponPerspective::First] {
            let staged = stage_actor_set(
                &fields,
                perspective,
                "B21_TestZoomTool",
                &source_roots,
                &paths,
                &root.join("extracted/fo4"),
                temporary.path(),
                &HashMap::new(),
                &[],
            )
            .unwrap();
            assert!(staged.clips.iter().any(|path| path.ends_with("WPNFireSingleReady.hkx")));
            assert!(staged.attack_timing.is_none());
            assert!(!staged.receipt.to_string().contains("weaponFire"), "no clip may call TESObjectWEAP::Fire");
        }
    }

    #[test]
    #[ignore = "requires locally extracted FNV and Fallout 4 assets"]
    fn real_two_handed_handle_first_person_gun_sits_where_fnv_holds_it() {
        use super::super::weapon_retarget::sample_pose;
        use havok_native::animation::pose::{QsTransform, quat_conjugate, quat_rotate};
        let root = repo();
        let source_roots = vec![root.join("extracted/fnv")];
        let paths = source_weapon_paths(&source_roots).unwrap();
        let fo4 = root.join("extracted/fo4");
        let (source, record, target) = load_legacy_rigs(&source_roots, &fo4, true).unwrap();
        let fields = WeaponAnimationFields {
            animation_type: 8,
            grip_animation: 255,
            attack_animation: 74,
            reload_animation: 2,
            ammo_use: 1,
            automatic: true,
            per_round_reload: false,
            clip_size: 0,
            animation_multiplier: 1.0,
            attack_multiplier: 1.0,
            fire_rate: 30.0,
            attack_shots_sec: 30.0,
            reload_time: 3.0,
            non_firing: false,
        };
        let temporary = tempfile::tempdir().unwrap();
        let staged = stage_actor_set(&fields, WeaponPerspective::First, "B21_TestGatling", &source_roots, &paths, &fo4, temporary.path(), &HashMap::new(), &[])
            .unwrap();
        let idle = temporary.path().join(staged.clips.iter().find(|clip| clip.ends_with("/WPNIdleReady.hkx")).unwrap());
        let idle = load_vanilla_clip(&idle, &record, &super::super::AnimationClip::default()).unwrap().unwrap();
        let kf = |name: &str| {
            let path = format!("meshes/characters/_1stperson/{name}.kf");
            let mut clip = super::super::parse_kf_bytes(&source_vfs::read(resolve_source(&source_roots, &path).unwrap()).unwrap(), &path).unwrap();
            neutralize_accum_root(&mut clip);
            clip
        };
        let aim = kf("2hhaim");
        let held = rig_holding_equipped_weapon(&source, &aim, &kf("2hhequip"));
        let local = |frame: &QsTransform, p: [f32; 3]| quat_rotate(&quat_conjugate(&frame.rotation), &std::array::from_fn(|i| p[i] - frame.translation[i]));
        let world = |frame: &QsTransform, p: [f32; 3]| {
            let turned = quat_rotate(&frame.rotation, &p);
            std::array::from_fn::<f32, 3, _>(|i| turned[i] + frame.translation[i])
        };
        let gun = source_weapon_points(&source_roots, "weapons/2handhandle/lasergatling.nif", 1.0).unwrap();
        // Each gun point as (right, forward, up) from the camera: FNV's Camera1st, FO4's Camera (looking along -Z, +Y up).
        let fnv = sample_pose(&aim, &held, 0.0).all_model();
        let s = |name: &str| held.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case(name)).unwrap();
        // `source_weapon_points` gives FNV's weapon (x, y, z) as (z, x, y).
        let theirs = gun.points.iter().map(|p| local(&fnv[s("Camera1st")], world(&fnv[s("Weapon")], [p[1], p[2], p[0]])));
        let ours = sample_pose(&idle, &target, 0.0).all_model();
        let t = |name: &str| target.bone_names.iter().position(|bone| bone.eq_ignore_ascii_case(name)).unwrap();
        let scale = legacy_weapon_scale(&source, &target, true, &FNV_BONES).unwrap();
        let ours = gun.points.iter().map(|p| {
            let seen = local(&ours[t("Camera")], world(&ours[t("Weapon")], p.map(|v| v * scale)));
            [seen[0], -seen[2], seen[1]]
        });
        let worst = theirs.zip(ours).map(|(a, b)| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()).fold(0.0, f32::max);
        assert!(worst < 1.0, "a point of the gun sits {worst:.2} units off FNV's hold in the camera's view");
    }

    #[test]
    fn a_two_handed_handle_set_aims_with_its_hip_clips() {
        let clip = |duration: f64| super::super::AnimationClip { duration, ..Default::default() };
        let mut pending: Vec<PendingClip> = vec![
            ("S/WPNIdleReady.hkx".into(), clip(3.0), None),
            ("S/WPNFireAutoReady.hkx".into(), clip(0.2), None),
            ("S/WPNChargeUp.hkx".into(), clip(0.5), None),
        ];
        let mut receipts = Vec::new();
        let mut third = pending.clone();
        hip_clips_when_aimed(&mut pending, &mut receipts, true);
        let durations: Vec<_> = pending.iter().map(|(path, clip, _)| (path.as_str(), clip.duration)).collect();
        assert_eq!(
            durations[3..],
            [("S/WPNIdleSighted.hkx", 3.0), ("S/WPNIdleSightedWobble.hkx", 3.0), ("S/WPNFireAutoSighted.hkx", 0.2), ("S/WPNChargeUpSighted.hkx", 0.5)]
        );
        assert!(pending.iter().all(|(_, _, camera)| camera.is_none()));
        hip_clips_when_aimed(&mut third, &mut receipts, false);
        let cameras: Vec<_> = third[3..].iter().map(|(_, _, camera)| camera.as_ref().map(|names| names[0].as_str())).collect();
        assert_eq!(cameras, [Some("WPNIdleSighted"), Some("WPNIdleSightedWobble"), Some("WPNFireAutoSighted"), Some("WPNChargeUpSighted")]);
    }

    #[test]
    #[ignore = "requires locally extracted FNV and Fallout 4 assets"]
    fn real_minigun_stages_source_startup_loop_and_shutdown_without_tail_shots() {
        let root = repo();
        let source_roots = vec![root.join("extracted/fnv")];
        let paths = source_weapon_paths(&source_roots).unwrap();
        let temporary = tempfile::tempdir().unwrap();
        let fields = WeaponAnimationFields {
            animation_type: 8,
            grip_animation: 255,
            attack_animation: 80,
            reload_animation: 4,
            ammo_use: 1,
            automatic: true,
            per_round_reload: false,
            clip_size: 0,
            animation_multiplier: 1.0,
            attack_multiplier: 1.0,
            fire_rate: 20.0,
            attack_shots_sec: 20.0,
            reload_time: 4.0,
            non_firing: false,
        };
        for perspective in [WeaponPerspective::Third, WeaponPerspective::First] {
            let staged = stage_actor_set(
                &fields,
                perspective,
                "TestMinigun",
                &source_roots,
                &paths,
                &root.join("extracted/fo4"),
                temporary.path(),
                &HashMap::new(),
                &[],
            )
            .unwrap();
            assert!(
                (staged
                    .automatic_timing
                    .as_ref()
                    .unwrap()
                    .charge_seconds
                    .unwrap()
                    - 0.2)
                    .abs()
                    < 1e-5
            );
            assert!(
                staged
                    .attachment_events
                    .contains(&SOURCE_SPIN_START_EVENT.into())
            );
            assert!(
                staged
                    .attachment_events
                    .contains(&SOURCE_SPIN_STOP_EVENT.into())
            );
            for (alias, expected_duration, marker, fire_count) in [
                ("WPNChargeUp", 0.2, Some(SOURCE_SPIN_START_EVENT), 0),
                ("WPNFireAutoReady", 2.0, None, 40),
                ("WPNChargeDown", 0.8666667, Some(SOURCE_SPIN_STOP_EVENT), 0),
            ] {
                let path = staged
                    .clips
                    .iter()
                    .find(|path| path.ends_with(&format!("/{alias}.hkx")))
                    .unwrap();
                let bytes = source_vfs::read(temporary.path().join(path)).unwrap();
                super::super::validate_staged_fo4_animation(&bytes).unwrap();
                let xml = havok_native::api::havok_hkx_to_xml(&bytes).unwrap();
                let doc = roxmltree::Document::parse(&xml).unwrap();
                let animation = doc
                    .descendants()
                    .find(|node| {
                        node.attribute("class") == Some("hkaInterleavedUncompressedAnimation")
                    })
                    .unwrap();
                let duration: f64 = animation
                    .children()
                    .find(|node| node.attribute("name") == Some("duration"))
                    .unwrap()
                    .text()
                    .unwrap()
                    .parse()
                    .unwrap();
                assert!(
                    (duration - expected_duration).abs() < 1e-4,
                    "{alias}: {duration}"
                );
                let annotations: Vec<_> = animation
                    .descendants()
                    .filter(|node| node.attribute("name") == Some("annotations"))
                    .flat_map(|node| node.children().filter(roxmltree::Node::is_element))
                    .collect();
                let annotation_text = |node: &roxmltree::Node<'_, '_>| {
                    node.children()
                        .find(|child| child.attribute("name") == Some("text"))
                        .and_then(|child| child.text())
                        .unwrap_or("")
                        .to_string()
                };
                assert_eq!(
                    annotations
                        .iter()
                        .filter(|node| annotation_text(node) == "weaponFire")
                        .count(),
                    fire_count,
                    "{alias}"
                );
                if let Some(marker) = marker {
                    assert!(
                        annotations
                            .iter()
                            .any(|node| annotation_text(node) == marker),
                        "{alias}"
                    );
                }
            }
        }
    }

    #[test]
    fn player_camera_takes_each_camera_bone_fo4s_clip_keys() {
        use super::super::{AnimationKeyframe, BoneChannel, Interpolation};
        let keys = |value: &[f64]| {
            (0..3).map(|i| AnimationKeyframe { time: f64::from(i) * 0.5, value: value.to_vec(), interpolation: Interpolation::Linear }).collect::<Vec<_>>()
        };
        let channel = |bone: &str, translation: [f64; 3]| BoneChannel {
            bone_name: bone.into(),
            rotations: keys(&[0.0, 0.0, 0.0, 1.0]),
            translations: keys(&translation),
            scales: Vec::new(),
        };
        let mut clip = super::super::AnimationClip {
            duration: 1.0,
            channels: vec![channel("COM", [0.0, 0.0, 60.0]), channel("Camera", [0.0, 0.03, 120.5]), channel("Camera Control", [0.0, 0.0, 5.0])],
            ..Default::default()
        };
        let fo4 = |bone: &str| -> Result<VanillaTrack, ConversionError> {
            Ok(match bone {
                "Camera" => Some(vec![([0.7071, 0.0, 0.0, 0.7071], [40.0, -74.0, 112.0])]),
                "CamTarget" => Some(vec![([0.0, 0.0, 0.0, 1.0], [40.0, 4.0, 112.0])]),
                _ => None,
            })
        };
        key_player_camera(&mut clip, fo4).unwrap();
        let translations = |bone: &str| -> Vec<Vec<f64>> {
            clip.channels.iter().filter(|c| c.bone_name == bone).flat_map(|c| c.translations.iter().map(|k| k.value.clone())).collect()
        };
        assert_eq!(translations("Camera"), vec![vec![40.0, -74.0, 112.0]; 3]);
        assert_eq!(translations("CamTarget"), vec![vec![40.0, 4.0, 112.0]; 3]);
        assert_eq!(translations("Camera Control"), vec![vec![0.0, 0.0, 5.0]; 3]);
        assert_eq!(translations("COM"), vec![vec![0.0, 0.0, 60.0]; 3]);
    }
}

#[cfg(test)]
mod parallel_set_tests {
    use super::*;

    fn repo() -> PathBuf {
        std::env::var_os("B21_REPO").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."), PathBuf::from)
    }

    /// Stages `sets` as the phase does and each set alone, and requires every clip a set wrote alone to be, byte for byte, the file its SAPT chain plays. Returns how many the family's shared folder serves.
    fn assert_families_play_what_sets_wrote_alone(sets: &[WeaponAnimationFields]) -> usize {
        let repo = repo();
        let source_roots = vec![repo.join("extracted/fnv")];
        let target_root = repo.join("extracted/fo4");
        let paths = source_weapon_paths(&source_roots).unwrap();
        let sounds = HashMap::new();
        let requests: Vec<_> = sets
            .iter()
            .enumerate()
            .map(|(index, fields)| WeaponSetRequest {
                set_id: format!("S{index}"),
                family: type_folder("B21_Test", fields.animation_type),
                fields: fields.clone(),
                donor_paths: Default::default(),
                graphs: Default::default(),
                sight_model: None,
            })
            .collect();
        let mut families = BTreeMap::<&str, Vec<&WeaponSetRequest>>::new();
        for request in &requests {
            families.entry(&request.family).or_default().push(request);
        }
        let family_root = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let rigs = [false, true].map(|first| load_legacy_rigs(&source_roots, &target_root, first).ok());
        let (tracks, clip_lengths) = (VanillaTracks::default(), VanillaClipDurations::default());
        let staged: HashMap<String, StagedWeaponSet> = families
            .into_par_iter()
            .flat_map_iter(|(_, members)| {
                let sets = stage_weapon_family(
                    &members, &source_roots, &paths, &target_root, family_root.path(), &sounds, &rigs, &tracks, &clip_lengths,
                    &DonorGraphXml::default(),
                );
                members.into_iter().map(|request| request.set_id.clone()).zip(sets).collect::<Vec<_>>()
            })
            .collect();
        let family_seconds = started.elapsed().as_secs_f64();

        let alone_root = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let mut shared = 0;
        for request in &requests {
            let set = &staged[&request.set_id];
            for (perspective, first) in [(WeaponPerspective::Third, false), (WeaponPerspective::First, true)] {
                let key = format!("{}_{}", request.set_id, if first { "1P" } else { "3P" });
                let alone = stage_actor_set(
                    &request.fields, perspective, &key, &source_roots, &paths, &target_root, alone_root.path(), &sounds, &[],
                );
                let (alone, actor) = match (alone, &set.actors[first as usize]) {
                    (Ok(alone), Ok(actor)) => (alone, actor),
                    (Err(alone), Err(actor)) => {
                        assert_eq!(alone.to_string(), actor.to_string(), "{key}");
                        continue;
                    }
                    (alone, actor) => panic!("{key}: alone {:?}, in its family {:?}", alone.err(), actor.as_ref().err()),
                };
                let folders = &set.folders[first as usize];
                assert_eq!(actor.clips.len(), alone.clips.len(), "{key}");
                for path in &alone.clips {
                    let name = path.rsplit('/').next().unwrap();
                    let played = folders
                        .iter()
                        .map(|folder| format!("{folder}/{name}"))
                        .find(|candidate| source_vfs::is_file(&family_root.path().join(candidate)))
                        .unwrap_or_else(|| panic!("{key}: {name} is in none of {folders:?}"));
                    assert!(
                        source_vfs::read(family_root.path().join(&played)).unwrap() == source_vfs::read(alone_root.path().join(path)).unwrap(),
                        "{key}: {played} differs from {path}"
                    );
                    assert!(actor.clips.contains(&played), "{key}: {played}");
                    assert!(actor.clip_durations.contains_key(&played), "{key}: {played}");
                    shared += usize::from(!played.contains(&format!("/{}/", request.set_id)) && !played.contains(&format!("/{key}/")));
                }
            }
        }
        println!("{} sets: in families {family_seconds:.1}s, alone {:.1}s", sets.len(), started.elapsed().as_secs_f64());
        shared
    }

    #[test]
    #[ignore = "requires locally extracted FNV and Fallout 4 assets"]
    fn speed_variants_play_what_they_wrote_alone() {
        let pistol = WeaponAnimationFields {
            animation_type: 3,
            grip_animation: 255,
            attack_animation: 32,
            reload_animation: 11,
            ammo_use: 1,
            automatic: false,
            per_round_reload: false,
            clip_size: 0,
            animation_multiplier: 1.0,
            attack_multiplier: 1.25,
            fire_rate: 0.0,
            attack_shots_sec: 1.0,
            reload_time: 0.0,
            non_firing: false,
        };
        let sets = [
            pistol.clone(),
            WeaponAnimationFields { attack_multiplier: 1.5, ..pistol.clone() },
            WeaponAnimationFields { attack_animation: 38, ..pistol.clone() },
            WeaponAnimationFields { animation_multiplier: 1.1, ..pistol.clone() },
        ];
        assert!(assert_families_play_what_sets_wrote_alone(&sets) > 0);
    }
}
