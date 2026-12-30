use conv_core::error::ConversionError;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use nif_core_native::model::NifFile;
use nif_core_native::weapon_mod_split::{ModSplit, mount_mod_points, select_mountable, split_mod};
use rayon::prelude::*;
use serde_json::{Value, json};

use crate::phase::animations::weapon_events::{
    SOURCE_SPIN_START_EVENT, SOURCE_SPIN_STOP_EVENT, WeaponAnimationFields, WeaponClipAction,
    WeaponPerspective, build_weapon_event_contract, resolve_weapon_clip_candidate,
    source_weapon_clip_candidates,
};
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::game::Game;

use super::graph::{PartGraphState, build_behavior};
use super::{MorphRig, attach_behavior, attach_empty_idle, attach_rigged_weapon_part_sequence, put_idle_first, rig_weapon_morphs};

/// A reload started by the player sends `reloadStart`; the automatic reload on an empty magazine enters the actor's
/// reload state without it, and only `reloadStateEnter` reaches the weapon's graph.
const RELOAD_TRIGGERS: [&str; 3] = ["reloadStart", "ReloadStart", "reloadStateEnter"];

pub struct ConvertLegacyWeaponPartsPhase;

impl Phase for ConvertLegacyWeaponPartsPhase {
    fn name(&self) -> &'static str {
        "convert_legacy_weapon_parts"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        // Skyrim weapon sets stage through the same actor pipeline; their models only need the grip and scale.
        let skyrim = ctx.run.source == Game::SkyrimSe;
        if !(ctx.run.source.is_legacy_fallout() || skyrim) || ctx.run.target != Game::Fo4 {
            return Ok(PhaseReport::default());
        }
        let label = if skyrim { "skyrim" } else { "fnv" };
        let manifest_path = ctx.mod_path.join(format!("debug/{label}_weapon_animations.json"));
        let manifest: Value =
            serde_json::from_slice(&source_vfs::read(&manifest_path).map_err(|error| {
                PhaseError::BadParams(format!("weapon parts require source actor plans: {error}"))
            })?)
            .map_err(|error| PhaseError::BadParams(error.to_string()))?;
        let target = ctx.target_extracted_dir.ok_or_else(|| {
            PhaseError::BadParams("weapon parts require extracted FO4 FX templates".into())
        })?;
        let mut source_roots = vec![ctx.source_extracted_dir.to_path_buf()];
        source_roots.extend(ctx.run.config.additional_source_asset_roots.clone());
        let source_paths = source_inventory(&source_roots).map_err(|error| PhaseError::Internal(error.to_string()))?;
        let meshes = ctx.mod_path.join("data/meshes");
        // Outside data/: a converted master's mesh is read here, never shipped again.
        let master_meshes = ctx.mod_path.join("work/converted_master_meshes");
        let master_archives = ctx.run.config.converted_master_archives.as_slice();
        let converted = |relative: &str| converted_model(&meshes, master_archives, &master_meshes, relative);
        let mut receipts = Vec::new();
        let mut report = PhaseReport::default();
        let mut jobs = Vec::new();
        let mut mod_parts = Vec::new();
        let mut splits_by_weapon: HashMap<String, Vec<ModSplit>> = HashMap::new();
        for weapon in manifest
            .get("weapons")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|weapon| weapon.get("status").and_then(Value::as_str) == Some("staged"))
        {
            ctx.check_cancel()?;
            let set_id = weapon.get("actor_set").and_then(Value::as_str).unwrap_or_default();
            let fields: Option<WeaponAnimationFields> = if skyrim {
                None
            } else {
                Some(serde_json::from_value(weapon["animation_fields"].clone()).map_err(|error| PhaseError::BadParams(error.to_string()))?)
            };
            for model in weapon
                .get("models")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                jobs.push((weapon, set_id, fields.clone(), model));
            }
            if skyrim {
                continue;
            }
            let (splits, receipt) = split_weapon_mods(weapon, &meshes, &converted)
                .map_err(|error| PhaseError::Internal(format!("weapon mod parts [{}]: {error}", weapon["weapon"])))?;
            if !splits.is_empty() {
                splits_by_weapon.insert(weapon["weapon"].as_str().unwrap_or_default().to_string(), splits);
                mod_parts.push(receipt);
            }
        }
        // Each model writes its own NIF and graph_id folder; a plan that reuses a path stays serial.
        let mut paths = std::collections::HashSet::new();
        let disjoint = jobs.iter().all(|(_, _, _, model)| {
            let output = model.get("output_model").and_then(Value::as_str).unwrap_or_default();
            paths.insert(output.to_ascii_lowercase())
        }) && jobs.iter().all(|(_, _, _, model)| {
            let copy = model.get("copy_from_model").and_then(Value::as_str).unwrap_or_default();
            model.get("copy_from_model").is_none() || !paths.contains(&copy.to_ascii_lowercase())
        });
        // A failed load is retried per model so the error stays per model.
        let scales = [false, true].map(|first| {
            (!skyrim).then(|| super::super::legacy_weapons::legacy_weapon_rig_scale(&source_roots, target, first).ok()).flatten()
        });
        let cancel = ctx.cancel;
        let results = jobs
            .par_iter()
            .with_min_len(if disjoint { 1 } else { usize::MAX })
            .map(|(weapon, set_id, fields, model)| {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(ConversionError::Cancelled);
                }
                (|| -> Result<_, ConversionError> {
                    let perspective: WeaponPerspective =
                        serde_json::from_value(model["perspective"].clone()).map_err(ConversionError::external)?;
                    let output = model
                        .get("output_model")
                        .and_then(Value::as_str)
                        .ok_or(ConversionError::Missing("weapon model plan is missing output_model".into()))?;
                    let copy_from = model
                        .get("copy_from_model")
                        .and_then(Value::as_str)
                        .unwrap_or(output);
                    let output_path = mesh_path(&meshes, output)?;
                    let copy_path = converted(copy_from)?;
                    // A WEAP may name a mesh its own game never shipped: nothing to stage.
                    let source_model = model.get("source_model").and_then(Value::as_str).unwrap_or(copy_from);
                    if !source_vfs::is_file(&copy_path) && !source_has_mesh(&source_roots, source_model) {
                        return Ok(None);
                    }
                    let graph_hash = blake3::hash(output.to_ascii_lowercase().as_bytes()).to_hex();
                    let graph_id = format!("B21_FNVWeaponParts_{}", &graph_hash[..16]);
                    let set_key = format!("{set_id}_{}", if perspective == WeaponPerspective::First { "1P" } else { "3P" });
                    let set = manifest
                        .get("actor_sets")
                        .and_then(Value::as_array)
                        .and_then(|sets| sets.iter().find(|set| set["id"] == set_key.as_str()));
                    let grip = set
                        .and_then(|set| serde_json::from_value(set["weapon_grip"].clone()).ok())
                        .map(|grip: WeaponGrip| (grip.q, grip.t));
                    let Some(fields) = fields else {
                        let scale = set
                            .and_then(|set| set["weapon_scale"].as_f64())
                            .ok_or_else(|| ConversionError::Missing(format!("weapon scale of actor set {set_key}")))?;
                        return stage_gripped_model(&copy_path, &output_path, scale as f32, grip).map(Some);
                    };
                    stage_model_parts_scaled(
                        fields,
                        perspective,
                        &source_roots,
                        &source_paths,
                        target,
                        &meshes,
                        &copy_path,
                        &output_path,
                        &graph_id,
                        grip,
                        scales[(perspective == WeaponPerspective::First) as usize],
                        splits_by_weapon.get(weapon["weapon"].as_str().unwrap_or_default()).map_or(&[][..], Vec::as_slice),
                    )
                    .map(Some)
                })()
            })
            .collect::<Vec<_>>();
        for ((weapon, _, _, model), result) in jobs.iter().zip(results) {
            ctx.check_cancel()?;
            match result {
                Ok(None) => {
                    report.warnings += 1;
                    receipts.push(json!({"weapon":weapon["weapon"],"model":model,"status":"source_model_missing"}));
                }
                Ok(Some((receipt, outputs))) => {
                    for output in &outputs {
                        if let Some(sink) = &ctx.run.output_sink {
                            let relative = output
                                .strip_prefix(ctx.mod_path.join("data"))
                                .map_err(|error| PhaseError::Internal(error.to_string()))?
                                .to_string_lossy()
                                .replace('\\', "/");
                            if sink.ba2.as_ref().is_some_and(|ba2| ba2.contains(&relative)) {
                                return Err(PhaseError::Internal(format!(
                                    "weapon part output was streamed before part injection: {relative}"
                                )));
                            }
                            sink.add_existing_file(&relative, output)
                                .map_err(|error| PhaseError::Internal(error.to_string()))?;
                        }
                    }
                    report.assets_written += outputs.len() as u32;
                    receipts.push(json!({"weapon":weapon["weapon"],"model":model,"status":"staged","parts":receipt}));
                }
                Err(error) => {
                    report.items_failed += 1;
                    report.warnings += 1;
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: self.name(),
                        level: LogLevel::Warn,
                        message: format!("legacy weapon parts [{}]: {error}", weapon["weapon"]),
                    });
                    receipts.push(json!({"weapon":weapon["weapon"],"model":model,"status":"failed","reason":error}));
                }
            }
        }
        let part_files: Vec<PathBuf> = mod_parts
            .iter()
            .flat_map(|weapon| weapon["slots"].as_array().cloned().unwrap_or_default())
            .flat_map(|slot| ["model", "default_model"].map(|key| slot[key].as_str().map(str::to_string)))
            .flatten()
            .map(|model| mesh_path(&meshes, &model))
            .collect::<Result<_, _>>()
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
        if let Some(sink) = &ctx.run.output_sink {
            for output in &part_files {
                let relative = output
                    .strip_prefix(ctx.mod_path.join("data"))
                    .map_err(|error| PhaseError::Internal(error.to_string()))?
                    .to_string_lossy()
                    .replace('\\', "/");
                sink.add_existing_file(&relative, output).map_err(|error| PhaseError::Internal(error.to_string()))?;
            }
        }
        report.assets_written += part_files.len() as u32;
        write(
            &ctx.mod_path.join(format!("debug/{label}_weapon_mod_parts.json")),
            &serde_json::to_vec_pretty(&json!({"weapons": mod_parts}))
                .map_err(|error| PhaseError::Internal(error.to_string()))?,
        )
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
        write(
            &ctx.mod_path.join(format!("debug/{label}_weapon_parts.json")),
            &serde_json::to_vec_pretty(
                &json!({"models":receipts,"items_failed":report.items_failed}),
            )
            .map_err(|error| PhaseError::Internal(error.to_string()))?,
        )
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
        if report.items_failed != 0 {
            // Not an error of the phase: that would stop the stages after it over one bad model.
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Error,
                message: format!(
                    "{} planned weapon models failed moving-part conversion; see {}",
                    report.items_failed,
                    ctx.mod_path.join(format!("debug/{label}_weapon_parts.json")).display()
                ),
            });
        }
        Ok(report)
    }
}

/// A Skyrim weapon model on its set's FO4 Weapon bone: scaled as the actor clips scale it, grip under the root, collision moved with it.
fn stage_gripped_model(
    copy_from: &Path,
    output: &Path,
    scale: f32,
    grip: Option<([f32; 4], [f32; 3])>,
) -> Result<(Value, Vec<PathBuf>), ConversionError> {
    let mut weapon = NifFile::load(copy_from.to_path_buf())
        .map_err(|error| ConversionError::context(format!("converted weapon model {}: {error}", copy_from.display()), error))?;
    scale_root_children(&mut weapon, scale);
    if let Some(grip) = grip {
        grip_root_children(&mut weapon, grip);
        root_collision(&mut weapon, grip)?;
    }
    finish_weapon_nif(&mut weapon);
    write(output, &weapon.to_bytes().map_err(ConversionError::external)?)?;
    Ok((json!({"scale": scale, "grip": grip.map(|(q, t)| json!({"q": q, "t": t}))}), vec![output.to_path_buf()]))
}

pub fn stage_model_parts(
    fields: &WeaponAnimationFields,
    perspective: WeaponPerspective,
    source_roots: &[PathBuf],
    inventory: &[String],
    target_root: &Path,
    meshes: &Path,
    copy_from: &Path,
    output: &Path,
    graph_id: &str,
    grip: Option<([f32; 4], [f32; 3])>,
) -> Result<(Value, Vec<PathBuf>), ConversionError> {
    stage_model_parts_scaled(
        fields, perspective, source_roots, inventory, target_root, meshes, copy_from, output, graph_id, grip, None, &[],
    )
}

fn stage_model_parts_scaled(
    fields: &WeaponAnimationFields,
    perspective: WeaponPerspective,
    source_roots: &[PathBuf],
    inventory: &[String],
    target_root: &Path,
    meshes: &Path,
    copy_from: &Path,
    output: &Path,
    graph_id: &str,
    grip: Option<([f32; 4], [f32; 3])>,
    scale: Option<f32>,
    mod_splits: &[ModSplit],
) -> Result<(Value, Vec<PathBuf>), ConversionError> {
    let mut weapon = NifFile::load(copy_from.to_path_buf())
        .map_err(|error| ConversionError::context(format!("converted weapon model {}: {error}", copy_from.display()), error))?;
    // The mod slots' default parts leave the base before rigging; the parts hang off its connect points.
    mount_mod_points(&mut weapon, &mod_splits.iter().collect::<Vec<_>>());
    let backpack = mount_backpack(&mut weapon, fields, source_roots, inventory, target_root)?;
    let scale = match scale {
        Some(scale) => scale,
        None => super::super::legacy_weapons::legacy_weapon_rig_scale(
            source_roots,
            target_root,
            perspective == WeaponPerspective::First,
        )?,
    };
    scale_root_children(&mut weapon, scale);
    if let Some(grip) = grip {
        grip_root_children(&mut weapon, grip);
        root_collision(&mut weapon, grip)?;
    }
    let morphs = rig_source_morphs(&mut weapon, source_roots, meshes, copy_from)?;
    let mut receipts = Vec::new();
    let mut states = vec![PartGraphState {
        sequence: "LegacyIdle".into(),
        triggers: vec![],
        exits: vec![],
        exit_sequence: "LegacyIdle".into(),
    }];
    let mut has_idle = false;
    let mut contextual = Vec::new();
    let mut has_source_internal_loop = false;
    let mut reload_per_round = false;
    let candidates = source_weapon_clip_candidates(fields, perspective)?
        .iter()
        .map(|candidate| resolve_weapon_clip_candidate(candidate, inventory))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let has_explicit_tail = candidates
        .iter()
        .any(|candidate| candidate.action == WeaponClipAction::ReloadEnd);
    for candidate in candidates {
        let action = candidate.action;
        if action == WeaponClipAction::AttackLoop && has_source_internal_loop {
            continue;
        }
        let (name, triggers, looping) = match action {
            WeaponClipAction::Aim => ("LegacyIdle", vec![], true),
            WeaponClipAction::Equip => ("LegacyEquip", vec!["weaponDraw"], false),
            WeaponClipAction::Unequip => ("LegacyUnequip", vec!["weaponSheathe"], false),
            WeaponClipAction::Attack => (
                "LegacyFire",
                if fields.automatic {
                    vec![]
                } else {
                    vec!["WeaponFire"]
                },
                false,
            ),
            WeaponClipAction::AttackLoop => ("LegacyAuto", vec!["attackStartAuto"], true),
            WeaponClipAction::Reload => (
                "LegacyReload",
                RELOAD_TRIGGERS.to_vec(),
                fields.per_round_reload,
            ),
            WeaponClipAction::ReloadStart => ("LegacyReloadStart", vec![], false),
            WeaponClipAction::ReloadEnd => ("LegacyReloadTail", vec![], false),
            WeaponClipAction::HandGrip => continue,
            // Body and camera only: nothing for the weapon's own parts to play.
            action if action.is_locomotion() => continue,
            _ => {
                contextual.push(candidate.source_path);
                continue;
            }
        };
        let source_path = source_roots
            .iter()
            .map(|root| root.join(&candidate.source_path))
            .find(|path| source_vfs::is_file(&path))
            .ok_or_else(|| ConversionError::Missing(format!("weapon KF missing: {}", candidate.source_path)))?;
        let bytes = source_vfs::read(source_path).map_err(ConversionError::external)?;
        let evidence = crate::phase::animations::parse_fnv_creature_kf(
            &bytes,
            &candidate.source_path,
            None,
            None,
        ).map_err(ConversionError::external)?;
        let contract = build_weapon_event_contract(fields, action, &evidence, &HashMap::new())?;
        let kf = NifFile::from_bytes(&bytes, None).map_err(ConversionError::external)?;
        if let Some(fire) = contract
            .continuous_fire
            .as_ref()
            .filter(|fire| fire.source_internal_loop)
        {
            let start = fire
                .loop_start_seconds
                .ok_or(ConversionError::InvalidData("source internal fire loop has no start".into()))?;
            let end = fire.loop_end_seconds;
            for (name, start, end, triggers, exits, destination, looping) in [
                (
                    "LegacySpinStart",
                    0.0,
                    Some(start),
                    vec![SOURCE_SPIN_START_EVENT],
                    vec!["end"],
                    "LegacyAuto",
                    false,
                ),
                (
                    "LegacyAuto",
                    start,
                    Some(end),
                    vec!["attackStartAuto"],
                    vec!["attackStateExit", "attackStop"],
                    "LegacyIdle",
                    true,
                ),
                (
                    "LegacySpinStop",
                    end,
                    None,
                    vec![SOURCE_SPIN_STOP_EVENT],
                    vec!["end"],
                    "LegacyIdle",
                    false,
                ),
            ] {
                let receipt = attach_rigged_weapon_part_sequence(
                    &mut weapon,
                    &kf,
                    0,
                    name,
                    start,
                    end,
                    candidate.playback_speed,
                    looping,
                    &morphs,
                )?;
                if !receipt.matched_tracks.is_empty() {
                    has_source_internal_loop = true;
                    states.push(PartGraphState {
                        sequence: name.into(),
                        triggers: triggers.into_iter().map(String::from).collect(),
                        exits: exits.into_iter().map(String::from).collect(),
                        exit_sequence: destination.into(),
                    });
                }
                receipts.push(json!({"source_kf":candidate.source_path,"sequence":receipt}));
            }
            continue;
        }
        let start = match action {
            WeaponClipAction::Attack => contract.fire_seconds.first().copied().unwrap_or(0.0),
            WeaponClipAction::Equip | WeaponClipAction::Unequip => contract
                .annotations
                .iter()
                .find(|annotation| {
                    matches!(annotation.text.as_str(), "weaponDraw" | "weaponSheathe")
                })
                .map_or(0.0, |annotation| annotation.time),
            _ => 0.0,
        };
        let per_round = contract
            .reload
            .as_ref()
            .is_some_and(|reload| reload.per_round);
        if action == WeaponClipAction::Reload {
            reload_per_round = per_round;
        }
        let looping = if action.is_reload() {
            per_round
        } else {
            looping
        };
        let end = contract
            .reload
            .as_ref()
            .and_then(|reload| reload.repeat_until_seconds);
        let receipt = attach_rigged_weapon_part_sequence(
            &mut weapon,
            &kf,
            0,
            name,
            start,
            end,
            candidate.playback_speed,
            looping,
            &morphs,
        )?;
        if receipt.matched_tracks.is_empty() {
            receipts.push(json!({"source_kf":candidate.source_path,"sequence":receipt}));
            continue;
        }
        if name == "LegacyIdle" {
            has_idle = true;
        } else {
            states.push(PartGraphState {
                sequence: name.into(),
                triggers: triggers.into_iter().map(String::from).collect(),
                exits: if action == WeaponClipAction::AttackLoop {
                    vec!["attackStateExit".into(), "attackStop".into()]
                } else if per_round && action == WeaponClipAction::Reload {
                    // The actor's closing clip fills the magazine as it starts (`annotate_per_round_clip`).
                    vec![
                        "Reload_to_Idle".into(),
                        "reloadComplete".into(),
                        "reloadEnd".into(),
                        "ReloadEnd".into(),
                    ]
                } else {
                    vec!["end".into()]
                },
                exit_sequence: "LegacyIdle".into(),
            });
        }
        if per_round && action == WeaponClipAction::Reload && !has_explicit_tail {
            let boundary = contract
                .reload
                .as_ref()
                .and_then(|reload| reload.exit_tail_start_seconds)
                .ok_or(ConversionError::InvalidData("per-round reload has no exit tail".into()))?;
            let tail = attach_rigged_weapon_part_sequence(
                &mut weapon,
                &kf,
                0,
                "LegacyReloadTail",
                boundary,
                None,
                candidate.playback_speed,
                false,
                &morphs,
            )?;
            if !tail.matched_tracks.is_empty() {
                states.push(PartGraphState {
                    sequence: "LegacyReloadTail".into(),
                    triggers: vec![],
                    exits: vec!["end".into()],
                    exit_sequence: "LegacyIdle".into(),
                });
                receipts.push(json!({"source_kf":candidate.source_path,"sequence":tail}));
            }
        }
        receipts.push(json!({"source_kf":candidate.source_path,"sequence":receipt}));
    }
    let has_parts = receipts.iter().any(|receipt| {
        receipt["sequence"]["matched_tracks"]
            .as_array()
            .is_some_and(|tracks| !tracks.is_empty())
    });
    if !has_parts {
        finish_weapon_nif(&mut weapon);
        write(
            output,
            &weapon.to_bytes().map_err(ConversionError::external)?,
        )?;
        return Ok((
            json!({"sequences":receipts,"has_matching_parts":false,"backpack":backpack}),
            vec![output.to_path_buf()],
        ));
    }
    if !has_idle {
        attach_empty_idle(&mut weapon)?;
    }
    put_idle_first(&mut weapon);
    if has_source_internal_loop {
        states[0].triggers = vec!["attackStateExit".into(), "attackStop".into()];
    }
    let has_auto = states.iter().any(|state| state.sequence == "LegacyAuto");
    let has_tail = states
        .iter()
        .any(|state| state.sequence == "LegacyReloadTail");
    let has_start = states
        .iter()
        .any(|state| state.sequence == "LegacyReloadStart");
    for state in &mut states {
        if fields.automatic && !has_auto && state.sequence == "LegacyFire" {
            state.triggers = vec!["WeaponFire".into()];
        }
        if reload_per_round && state.sequence == "LegacyReload" {
            if has_tail {
                state.exit_sequence = "LegacyReloadTail".into();
            }
            if has_start {
                state.triggers.clear();
            }
        }
        if state.sequence == "LegacyReloadStart" {
            state.triggers = RELOAD_TRIGGERS.map(String::from).to_vec();
            state.exit_sequence = "LegacyReload".into();
        }
    }
    let project = format!("UniqueBehaviors/{graph_id}/{graph_id}.hkx");
    attach_behavior(&mut weapon, &project)?;
    let behavior = build_behavior(&states)?;
    let template = target_root.join("meshes/UniqueBehaviors/BroadsiderFX");
    let project_bytes = source_vfs::read(template.join("BroadsiderFX.hkx"))
        .map_err(|error| ConversionError::context(format!("weapon FX project template: {error}"), error))?;
    let character_bytes = source_vfs::read(template.join("Characters/Character.hkx"))
        .map_err(|error| ConversionError::context(format!("weapon FX character template: {error}"), error))?;
    for bytes in [&project_bytes, &character_bytes] {
        havok_native::hkx::HkxFile::read(bytes).map_err(ConversionError::external)?;
    }
    let outputs = vec![
        output.to_path_buf(),
        meshes.join(&project),
        meshes.join(format!(
            "UniqueBehaviors/{graph_id}/Characters/Character.hkx"
        )),
        meshes.join(format!("UniqueBehaviors/{graph_id}/Behaviors/Behavior.hkx")),
    ];
    finish_weapon_nif(&mut weapon);
    let nif_bytes = weapon.to_bytes().map_err(ConversionError::external)?;
    NifFile::from_bytes(&nif_bytes, None)
        .map_err(|error| ConversionError::context(format!("weapon part NIF cannot reload: {error}"), error))?;
    for (path, bytes) in
        outputs
            .iter()
            .zip([&nif_bytes, &project_bytes, &character_bytes, &behavior])
    {
        write(path, bytes)?;
    }
    Ok((
        json!({"sequences":receipts,"has_matching_parts":true,"backpack":backpack,"project":project,"contextual_part_reuse_requires_runtime_validation":contextual,"graph_sequences":states.iter().map(|state|&state.sequence).collect::<Vec<_>>()}),
        outputs,
    ))
}

/// The FO4 NIF conversion strips morph controllers (no FO4 RTTI), so the targets come from the source model the converted copy mirrors.
fn rig_source_morphs(
    weapon: &mut NifFile,
    source_roots: &[PathBuf],
    meshes: &Path,
    copy_from: &Path,
) -> Result<Vec<MorphRig>, ConversionError> {
    // The converted copy sits under the run's asset namespace (`fo3\`), which the source tree does not have.
    let Some(source) = copy_from
        .strip_prefix(meshes)
        .ok()
        .and_then(|relative| {
            let unnamespaced = relative.components().skip(1).collect::<PathBuf>();
            source_roots
                .iter()
                .flat_map(|root| [root.join("meshes").join(relative), root.join("meshes").join(&unnamespaced)])
                .find(|path| source_vfs::is_file(&path))
        })
    else {
        return Ok(Vec::new());
    };
    let source = NifFile::load(source).map_err(ConversionError::external)?;
    rig_weapon_morphs(weapon, &source)
}

/// FO4 cannot draw shaderless geometry; the shared validator fixes put the part sequences, palettes and shader flags in vanilla's form.
fn finish_weapon_nif(nif: &mut NifFile) {
    use nif_core_native::model::NifValue;
    use nif_core_native::schema::registry::SCHEMA;
    let shaderless: Vec<usize> = nif
        .blocks
        .iter()
        .filter(|block| SCHEMA.is_subtype_of(&block.type_name, "BSTriShape"))
        .filter(|block| !matches!(block.get_field("Shader Property"), Some(NifValue::Ref(id)) if *id >= 0))
        .map(|block| block.block_id)
        .collect();
    nif.remove_blocks(&shaderless);
    // The FNV `_m` environment mask lives on in the BGSM's `_s` (LegacySpecGloss); FO4 has no slot for it.
    for block in nif.blocks.iter_mut().filter(|block| block.type_name == "BSShaderTextureSet") {
        if let Some(NifValue::Array(textures)) = block.get_field("Textures") {
            let mut textures = textures.clone();
            if let Some(NifValue::String(mask)) = textures.get_mut(5)
                && mask.to_ascii_lowercase().ends_with("_m.dds")
            {
                mask.clear();
                block.set_field("Textures", NifValue::Array(textures));
            }
        }
    }
    nif_core_native::validation::sanitize_nif(nif);
}

#[derive(serde::Deserialize)]
struct WeaponGrip {
    q: [f32; 4],
    t: [f32; 3],
}

/// Applies `grip` (rotation x,y,z,w; translation) to every root child's own transform. No node is added: an extra parent
/// between the root and the model hides the in-hand weapon in game.
fn grip_root_children(nif: &mut NifFile, (q, t): ([f32; 4], [f32; 3])) {
    use nif_core_native::model::NifValue;
    let children: Vec<usize> = nif
        .header
        .footer_roots
        .iter()
        .filter_map(|root| nif.blocks.get(usize::try_from(*root).ok()?))
        .filter_map(|root| match root.get_field("Children") {
            Some(NifValue::Array(children)) => Some(children.clone()),
            _ => None,
        })
        .flatten()
        .filter_map(|child| usize::try_from(child.as_i64()).ok())
        .collect();
    for child in children {
        if let Some(block) = nif.blocks.get_mut(child) {
            premultiply_node(block, q, t);
        }
    }
}

/// `(q, t)` applied in front of the node's own transform (parent space).
fn premultiply_node(block: &mut nif_core_native::model::NifBlock, q: [f32; 4], t: [f32; 3]) {
    use nif_core_native::model::NifValue;
    if block.get_field("Rotation").is_none() {
        return;
    }
    let local = conv_anims::skeleton::extract_rotation(block);
    let [x, y, z, w] = havok_native::animation::pose::quat_normalize(&havok_native::animation::pose::quat_mul(&q, &local));
    block.set_field("Rotation", NifValue::Matrix33([
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ]));
    let translation = match block.get_field("Translation") {
        Some(NifValue::Vec3(v)) => *v,
        Some(NifValue::Struct(fields)) => ["x", "y", "z"].map(|k| match fields.get(k) {
            Some(NifValue::Float(v)) => *v as f32,
            _ => 0.0,
        }),
        _ => [0.0; 3],
    };
    let moved = havok_native::animation::pose::quat_rotate(&q, &translation);
    block.set_field("Translation", NifValue::Vec3(std::array::from_fn(|axis| moved[axis] + t[axis])));
}

/// The weapon's `Backpack` node and the bone its UPB names. FNV hangs that node on a bone; FO4 attaches the whole NIF to the Weapon bone.
fn backpack_node(nif: &NifFile) -> Option<(usize, String)> {
    use nif_core_native::model::NifValue;
    nif.blocks.iter().enumerate().find_map(|(index, block)| {
        if block.get_field("Name") != Some(&NifValue::String("Backpack".into())) {
            return None;
        }
        let Some(NifValue::Array(extra)) = block.get_field("Extra Data List") else { return None };
        extra.iter().filter_map(|id| nif.blocks.get(usize::try_from(id.as_i64()).ok()?)).find_map(|data| {
            match (data.get_field("Name"), data.get_field("String Data")) {
                (Some(NifValue::String(name)), Some(NifValue::String(bone))) if name == "UPB" && !bone.is_empty() => Some((index, bone.clone())),
                _ => None,
            }
        })
    })
}

/// Moves the `Backpack` node (`backpack_node`) to its bone's place relative to the Weapon bone in the source 3P aim pose,
/// so the pack sits on the back. The node must hang off the model root (inside `LegacyWeaponBasis`), as FNV models carry it.
/// shortcut: one pose, so the pack moves with the hands when a clip moves them (reloads); per-sequence `Backpack`
/// tracks from the source clips would keep it on the spine throughout.
fn mount_backpack(
    weapon: &mut NifFile,
    fields: &WeaponAnimationFields,
    source_roots: &[PathBuf],
    inventory: &[String],
    target_root: &Path,
) -> Result<Option<String>, ConversionError> {
    use havok_native::animation::pose::{quat_conjugate, quat_mul, quat_rotate};
    let Some((node, bone)) = backpack_node(weapon) else { return Ok(None) };
    let candidates = source_weapon_clip_candidates(fields, WeaponPerspective::Third)?
        .iter()
        .map(|candidate| resolve_weapon_clip_candidate(candidate, inventory))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let aim = candidates
        .iter()
        .find(|candidate| candidate.action == WeaponClipAction::Aim)
        .ok_or_else(|| ConversionError::Missing(format!("third-person aim clip to place the backpack on {bone}")))?;
    let (rig, _, _) = super::super::legacy_weapons::load_legacy_rigs(source_roots, target_root, false)?;
    let rig = super::super::legacy_weapons::rig_for_candidates(source_roots, &rig, &candidates)?;
    let bytes = source_vfs::read(super::super::legacy_weapons::resolve_source(source_roots, &aim.source_path)?)
        .map_err(ConversionError::external)?;
    let mut clip = super::super::parse_kf_bytes(&bytes, &aim.source_path).map_err(ConversionError::external)?;
    super::super::legacy_weapons::neutralize_accum_root(&mut clip);
    let pose = super::super::weapon_retarget::sample_pose(&clip, &rig, 0.0).all_model();
    let world = |name: &str| {
        rig.bone_names
            .iter()
            .position(|known| known.eq_ignore_ascii_case(name))
            .map(|index| pose[index].clone())
            .ok_or_else(|| ConversionError::InvalidData(format!("source rig has no {name} for the weapon backpack")))
    };
    let (gun, spine) = (world("Weapon")?, world(&bone)?);
    let inverse = quat_conjugate(&gun.rotation);
    let offset = quat_rotate(&inverse, &std::array::from_fn(|axis| spine.translation[axis] - gun.translation[axis]));
    premultiply_node(&mut weapon.blocks[node], quat_mul(&inverse, &spine.rotation), offset);
    Ok(Some(bone))
}

/// Moves the weapon's collision onto the NIF root, as vanilla weapons carry it, with its hull baked through the node it sat on.
/// The grip moves that node, and a collision node with a moved transform leaves the in-hand Weapon bone app-culled.
/// shortcut: one convex hull of every source hull (built like the NIF conversion's), so a
/// compound collision (9mm) loses its concavity; split per child if dropped guns need it.
fn root_collision(nif: &mut NifFile, grip: ([f32; 4], [f32; 3])) -> Result<(), ConversionError> {
    use havok_native::animation::pose::quat_rotate;
    use nif_core_native::model::NifValue;
    let root = nif.header.footer_roots.first().and_then(|id| usize::try_from(*id).ok())
        .ok_or(ConversionError::InvalidData("weapon NIF has no root".into()))?;
    let Some(object) = nif.blocks.iter().position(|block| block.type_name == "bhkNPCollisionObject") else {
        return Ok(());
    };
    let target = nif.blocks[object].get_field("Target").map_or(-1, NifValue::as_i64);
    let Ok(target) = usize::try_from(target) else { return Ok(()) };
    // A root collision did not move with the gripped children; it takes the grip itself.
    let to_root = if target == root {
        havok_native::animation::pose::QsTransform { rotation: grip.0, translation: grip.1, ..havok_native::animation::pose::QsTransform::IDENTITY }
    } else {
        node_to_root(nif, target, root)?
    };
    let system = usize::try_from(nif.blocks[object].get_field("Data").map_or(-1, NifValue::as_i64))
        .map_err(|_| ConversionError::InvalidData("weapon collision has no physics system".into()))?;
    let points: Vec<[f32; 3]> = collision_hull_points(nif, system)?
        .into_iter()
        .map(|v| {
            let r = quat_rotate(&to_root.rotation, &v.map(|x| x * to_root.scale[0]));
            std::array::from_fn(|axis| (r[axis] + to_root.translation[axis]) / HAVOK_SCALE)
        })
        .collect();
    if points.len() < 4 {
        return Err(ConversionError::InvalidData("weapon collision has no convex hull vertices".into()));
    }
    // Vanilla FO4 guns: one dynamic WEAPON-layer (5) body with a real motion.
    // A dynamic body without a motion is never created and BipedAnim attach dereferences it (crash).
    use havok_native::collision::multi_body::{BodyMeta, MultiBodyShape, build_fo4_multi_body_collision};
    const WEAPON_LAYER: u8 = 5;
    const WEAPON_MASS: f32 = 0.5;
    let options = havok_native::collision::compressed_mesh::BuildOptions {
        layer: WEAPON_LAYER,
        mass: WEAPON_MASS,
        ..Default::default()
    };
    let meta = BodyMeta { layer: WEAPON_LAYER, dynamic: Some(true), body_mass: Some(WEAPON_MASS), ..Default::default() };
    let rebuilt = build_fo4_multi_body_collision(&[MultiBodyShape::Polytope { vertices: points }], &options, None, Some(&[meta]))
        .map_err(ConversionError::external)?;
    let mut array = indexmap::IndexMap::new();
    array.insert("Data Size".to_string(), NifValue::UInt(rebuilt.len() as u64));
    array.insert("Data".to_string(), NifValue::Bytes(rebuilt));
    nif.blocks[system].set_field("Binary Data", NifValue::Struct(array));
    nif.blocks[target].set_field("Collision Object", NifValue::Ref(-1));
    nif.blocks[root].set_field("Collision Object", NifValue::Ref(object as i32));
    nif.blocks[object].set_field("Target", NifValue::Ref(root as i32));
    Ok(())
}

/// `node`'s transform in the space of `root` (uniform scale).
fn node_to_root(nif: &NifFile, node: usize, root: usize) -> Result<havok_native::animation::pose::QsTransform, ConversionError> {
    use havok_native::animation::pose::QsTransform;
    use nif_core_native::model::NifValue;
    let mut to_root = QsTransform::IDENTITY;
    let mut node = node;
    while node != root {
        let block = &nif.blocks[node];
        let translation = match block.get_field("Translation") {
            Some(NifValue::Vec3(v)) => *v,
            Some(NifValue::Struct(fields)) => ["x", "y", "z"].map(|k| match fields.get(k) {
                Some(NifValue::Float(v)) => *v as f32,
                _ => 0.0,
            }),
            _ => [0.0; 3],
        };
        let scale = match block.get_field("Scale") {
            Some(NifValue::Float(s)) => *s as f32,
            _ => 1.0,
        };
        let local = QsTransform { translation, rotation: conv_anims::skeleton::extract_rotation(block), scale: [scale; 3] };
        to_root = QsTransform::compose(&local, &to_root);
        node = nif
            .blocks
            .iter()
            .position(|block| matches!(block.get_field("Children"),
                Some(NifValue::Array(children)) if children.iter().any(|c| c.as_i64() == node as i64)))
            .ok_or(ConversionError::InvalidData("weapon node is not under the root".into()))?;
    }
    Ok(to_root)
}

const HAVOK_SCALE: f32 = nif_core_native::operations::collision::HAVOK_SCALE as f32;

/// Every convex hull vertex of a bhkPhysicsSystem in game units, in the space of the node it collides for.
fn collision_hull_points(nif: &NifFile, system: usize) -> Result<Vec<[f32; 3]>, ConversionError> {
    use havok_native::hkx::types::HkxValue;
    use nif_core_native::model::NifValue;
    let blob = match nif.blocks[system].get_field("Binary Data") {
        Some(NifValue::Struct(fields)) => match fields.get("Data") {
            Some(NifValue::Bytes(bytes)) => bytes.clone(),
            Some(NifValue::Array(values)) => values.iter().map(|v| (v.as_i64() & 0xFF) as u8).collect(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    let file = havok_native::hkx::model::HkxFile::read(&blob).map_err(ConversionError::external)?;
    let points: Vec<[f32; 3]> = file
        .objects()
        .iter()
        .filter(|o| matches!(o.class_name.as_str(), "hknpConvexPolytopeShape" | "hknpConvexShape"))
        .filter_map(|o| match o.members.iter().find(|m| m.name == "vertices").map(|m| &m.value) {
            Some(HkxValue::Array(vertices)) => Some(vertices),
            _ => None,
        })
        .flatten()
        .filter_map(|v| match v {
            HkxValue::F32List(v) if v.len() >= 3 => Some([v[0], v[1], v[2]].map(|x| x * HAVOK_SCALE)),
            _ => None,
        })
        .collect();
    Ok(points)
}

/// Scales the model under its root; the root's own transform belongs to the attach point.
fn scale_root_children(nif: &mut NifFile, scale: f32) {
    use nif_core_native::model::NifValue;
    let children: Vec<usize> = nif
        .header
        .footer_roots
        .iter()
        .filter_map(|root| nif.blocks.get(usize::try_from(*root).ok()?))
        .filter_map(|root| match root.get_field("Children") {
            Some(NifValue::Array(children)) => Some(children.clone()),
            _ => None,
        })
        .flatten()
        .filter_map(|child| usize::try_from(child.as_i64()).ok())
        .collect();
    for child in children {
        let Some(block) = nif.blocks.get_mut(child) else { continue };
        if let Some(NifValue::Float(value)) = block.get_field("Scale").cloned() {
            block.set_field("Scale", NifValue::Float(value * f64::from(scale)));
        }
        match block.get_field("Translation").cloned() {
            Some(NifValue::Vec3(t)) => block.set_field("Translation", NifValue::Vec3(t.map(|v| v * scale))),
            Some(NifValue::Struct(mut fields)) => {
                for value in fields.values_mut() {
                    if let NifValue::Float(v) = value {
                        *v *= f64::from(scale);
                    }
                }
                block.set_field("Translation", NifValue::Struct(fields));
            }
            _ => {}
        }
    }
}

fn source_inventory(roots: &[PathBuf]) -> Result<Vec<String>, ConversionError> {
    let mut files = Vec::new();
    for root in roots {
        for folder in ["meshes/characters/_male", "meshes/characters/_1stperson"] {
            let directory = root.join(folder);
            if !source_vfs::is_dir(&directory) {
                continue;
            }
            for path in source_vfs::read_dir(directory).map_err(ConversionError::external)? {
                if path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("kf"))
                {
                    files.push(format!(
                        "{folder}/{}",
                        path.file_name().unwrap().to_string_lossy()
                    ));
                }
            }
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// Splits each FNV single-mod variant against the converted base into FO4 part meshes written beside
/// the weapon's `World.nif`; the receipt names them for the OMOD records.
fn split_weapon_mods(
    weapon: &Value,
    meshes: &Path,
    converted: &dyn Fn(&str) -> Result<PathBuf, ConversionError>,
) -> Result<(Vec<ModSplit>, Value), ConversionError> {
    let variants = weapon.get("mod_variants").and_then(Value::as_array).cloned().unwrap_or_default();
    let third = weapon["models"].as_array().and_then(|models| models.iter().find(|m| m["perspective"] == "Third"));
    let (Some(third), false) = (third, variants.is_empty()) else { return Ok((Vec::new(), Value::Null)) };
    let output = third["output_model"].as_str().unwrap_or_default();
    let base_path = converted(third["copy_from_model"].as_str().unwrap_or(output))?;
    // A weapon whose own model the game does not have is left out with its mods, not the weapons beside it.
    if !source_vfs::is_file(&base_path) {
        return Ok((Vec::new(), Value::Null));
    }
    let base = NifFile::load(base_path.clone())
        .map_err(|error| ConversionError::context(format!("converted weapon model {}: {error}", base_path.display()), error))?;
    let folder = output.replace('\\', "/").rsplit_once('/').map_or(String::new(), |(dir, _)| dir.to_string());
    let mut slots = Vec::new();
    let mut candidates = Vec::new();
    for variant in variants {
        let slot = variant["slot"].as_u64().unwrap_or_default() as u8;
        let path = converted(variant["model"].as_str().unwrap_or_default())?;
        match NifFile::load(path.clone()) {
            Ok(variant_nif) => candidates.push((split_mod(&base, &variant_nif, slot, &format!("FNVMod{slot}")), variant_nif)),
            Err(_) => slots.push(json!({"slot": slot, "status": "missing_variant", "variant": path.to_string_lossy()})),
        }
    }
    let details: Vec<Value> = candidates
        .iter()
        .map(|(split, _)| json!({"slot": split.slot, "anchor": split.anchor, "removed": split.removed, "warnings": split.warnings}))
        .collect();
    let (splits, rejected) = select_mountable(&base, candidates);
    for (slot, reason) in rejected {
        let mut receipt = details.iter().find(|d| d["slot"] == slot).cloned().unwrap_or_default();
        receipt["status"] = json!(reason);
        slots.push(receipt);
    }
    for split in &splits {
        let slot = split.slot;
        let mut receipt = details.iter().find(|d| d["slot"] == slot).cloned().unwrap_or_default();
        for (part, key, file) in [(&split.mod_part, "model", format!("Mod{slot}.nif")), (&split.default_part, "default_model", format!("Mod{slot}Default.nif"))] {
            if let Some(part) = part {
                let relative = format!("{folder}/{file}");
                let path = mesh_path(meshes, &relative)?;
                // The base's World.nif is copied into this folder later, so it may not exist yet.
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!("weapon mod part {relative}: {error}"), error))?;
                }
                let mut part = part.clone();
                // FNV's root marker stubs fall into the parts and draw as FO4's "!" marker.
                finish_weapon_nif(&mut part);
                part.save(Some(path))
                    .map_err(|error| ConversionError::context(format!("weapon mod part {relative}: {error}"), error))?;
                receipt[key] = json!(relative.replace('/', "\\"));
            }
        }
        receipt["status"] = json!("split");
        slots.push(receipt);
    }
    slots.sort_by_key(|receipt| receipt["slot"].as_u64());
    let receipt = json!({"weapon": weapon["weapon"], "source_local": weapon["source_local"], "slots": slots});
    Ok((splits, receipt))
}

/// A converted model: the run's own, else its converted master's (the asset dedupe keeps base models out of the mod). A model neither has keeps the run's path.
fn converted_model(meshes: &Path, archives: &[PathBuf], staging: &Path, relative: &str) -> Result<PathBuf, ConversionError> {
    let own = mesh_path(meshes, relative)?;
    if source_vfs::is_file(&own) {
        return Ok(own);
    }
    Ok(converted_master_mesh(archives, staging, relative)?.unwrap_or(own))
}

/// The converted master's loose `data/meshes` beside its archive, else the NIF extracted from that archive.
fn converted_master_mesh(archives: &[PathBuf], staging: &Path, relative: &str) -> Result<Option<PathBuf>, ConversionError> {
    for archive in archives {
        let loose = archive.parent().map(|dir| mesh_path(&dir.join("data/meshes"), relative)).transpose()?;
        if let Some(loose) = loose.filter(|path| source_vfs::is_file(&path)) {
            return Ok(Some(loose));
        }
    }
    let path = mesh_path(staging, relative)?;
    if source_vfs::is_file(&path) {
        return Ok(Some(path));
    }
    let entry = format!("meshes/{}", relative.replace('\\', "/").trim_start_matches("meshes/"));
    for archive in archives.iter().filter(|archive| source_vfs::is_file(&archive)) {
        if let Ok(bytes) = bsarchive_native::archive_api::extract_one_impl(archive, &entry) {
            // Weapons sharing the model stage it in parallel: each writes its own file, then renames over.
            let partial = path.with_extension(format!("{:?}.part", std::thread::current().id()).replace(['(', ')'], ""));
            write(&partial, &bytes)?;
            std::fs::rename(&partial, &path).map_err(ConversionError::external)?;
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn mesh_path(root: &Path, relative: &str) -> Result<PathBuf, ConversionError> {
    let normalized = relative.replace('\\', "/");
    if Path::new(&normalized).is_absolute() || normalized.split('/').any(|part| part == "..") {
        return Err(ConversionError::InvalidData(format!("invalid mesh-relative path: {relative}")));
    }
    let relative = normalized
        .strip_prefix("meshes/")
        .or_else(|| normalized.strip_prefix("Meshes/"))
        .unwrap_or(&normalized);
    Ok(root.join(relative))
}

fn source_has_mesh(roots: &[PathBuf], relative: &str) -> bool {
    roots.iter().any(|root| mesh_path(&root.join("meshes"), relative).is_ok_and(|path| source_vfs::is_file(&path)))
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), ConversionError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(ConversionError::external)?;
    }
    std::fs::write(path, bytes).map_err(ConversionError::external)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nif_core_native::model::NifValue;

    #[test]
    fn a_model_only_the_converted_master_ships_is_read_from_its_archive() {
        let temp = tempfile::tempdir().unwrap();
        let loose = temp.path().join("base");
        std::fs::create_dir_all(loose.join("meshes/fnv/weapons")).unwrap();
        std::fs::write(loose.join("meshes/fnv/weapons/1stAxe.nif"), b"nif").unwrap();
        let archive = temp.path().join("FNV - Main.ba2");
        bsarchive_native::archive_api::pack_archive_impl(&loose, &archive, "fo4", false, 1, false, None, None, vec![], vec![]).unwrap();
        let staging = temp.path().join("work");
        let staged = converted_master_mesh(&[archive.clone()], &staging, "fnv\\weapons\\1stAxe.nif").unwrap().unwrap();
        assert_eq!(source_vfs::read(&staged).unwrap(), b"nif");
        assert_eq!(converted_master_mesh(&[archive], &staging, "fnv\\weapons\\Other.nif").unwrap(), None);
    }

    #[test]
    fn a_base_model_the_mod_does_not_ship_comes_from_the_converted_base_loose_tree() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("FNV");
        std::fs::create_dir_all(base.join("data/meshes/fnv/weapons")).unwrap();
        std::fs::write(base.join("data/meshes/fnv/weapons/ServiceRifle.NIF"), b"nif").unwrap();
        let meshes = temp.path().join("Mod/data/meshes");
        let archives = [base.join("FNV - Main.ba2")];
        let found = converted_model(&meshes, &archives, &temp.path().join("work"), "fnv\\weapons\\ServiceRifle.NIF").unwrap();
        assert_eq!(source_vfs::read(found).unwrap(), b"nif");
        let missing = converted_model(&meshes, &archives, &temp.path().join("work"), "fnv\\weapons\\Other.nif").unwrap();
        assert!(missing.starts_with(&meshes));
    }

    #[test]
    fn a_weapon_without_its_own_model_is_left_out() {
        let weapon = json!({"weapon": "WeapGone", "models": [{"perspective": "Third", "output_model": "Weapons/B21_FNV/Gone/World.nif"}],
            "mod_variants": [{"slot": 1, "model": "weapons\\gone_mod.nif"}]});
        let temp = tempfile::tempdir().unwrap();
        let (splits, receipt) = split_weapon_mods(&weapon, temp.path(), &|relative| mesh_path(temp.path(), relative)).unwrap();
        assert!(splits.is_empty() && receipt.is_null());
    }

    #[test]
    fn split_weapon_parts_carry_no_shaderless_shapes() {
        let converted = std::env::var_os("FNV_CONVERTED_MESHES").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../mods/FNV/data/meshes/FNV")));
        let names = ["LaserGatling.NIF", "lasergatlingCFFrameGO.nif"];
        if !names.iter().all(|name| source_vfs::is_file(&converted.join("weapons/2handhandle").join(name))) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let meshes = temp.path().join("meshes");
        std::fs::create_dir_all(meshes.join("weapons/2handhandle")).unwrap();
        for name in names {
            source_vfs::copy(converted.join("weapons/2handhandle").join(name), meshes.join("weapons/2handhandle").join(name)).unwrap();
        }
        let weapon = json!({"weapon": "WeapGatlingLaser", "source_local": 0x432E,
            "models": [{"perspective": "Third", "output_model": "Weapons/B21_FNV/WeapGatlingLaser_00432E/World.nif", "copy_from_model": "Weapons\\2HandHandle\\LaserGatling.NIF"}],
            "mod_variants": [{"slot": 1, "model": "weapons\\2handhandle\\lasergatlingCFFrameGO.nif"}]});
        let (splits, receipt) = split_weapon_mods(&weapon, &meshes, &|relative| mesh_path(&meshes, relative)).unwrap();
        assert_eq!(splits.len(), 1, "{receipt}");
        let folder = meshes.join("Weapons/B21_FNV/WeapGatlingLaser_00432E");
        for file in ["Mod1.nif", "Mod1Default.nif"] {
            let part = NifFile::load(folder.join(file)).unwrap();
            let shaderless: Vec<_> = part
                .blocks
                .iter()
                .filter(|b| b.type_name == "BSTriShape" && !matches!(b.get_field("Shader Property"), Some(NifValue::Ref(id)) if *id >= 0))
                .filter_map(|b| b.get_field("Name").cloned())
                .collect();
            assert!(shaderless.is_empty(), "{file}: {shaderless:?}");
        }
    }

    #[test]
    #[ignore = "requires extracted FNV and FO4 assets"]
    fn real_dart_gun_and_red_glare_rig_morphs_and_emitters() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let source = repo.join("extracted/fnv");
        let target = repo.join("extracted/fo4");
        let inventory = source_inventory(&[source.clone()]).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let meshes = temp.path().join("meshes");
        std::fs::create_dir_all(&meshes).unwrap();
        for (model, family, attack, reload, automatic, fire_rate, attack_shots, reload_time, track) in [
            ("weapons/1handpistol/dartgun.nif", 3, 32, 1, false, 5.0, 5.999988555908203, 2.3333001136779785, "##dgRubberBand:0:NiGeomMorpherController"),
            ("nvdlc04/weapons/2handlauncher/nvdlc04redglare.nif", 9, 74, 5, true, 4.0, 4.0, 6.8333001136779785, "##RGSmoke:NiPSysEmitterCtlr"),
        ] {
            let fields = WeaponAnimationFields {
                animation_type: family,
                grip_animation: 255,
                attack_animation: attack,
                reload_animation: reload,
                ammo_use: 1,
                automatic,
                per_round_reload: false,
                clip_size: 0,
                animation_multiplier: 1.0,
                attack_multiplier: 1.0,
                fire_rate,
                attack_shots_sec: attack_shots,
                reload_time,
                non_firing: false,
            };
            let copy = meshes.join(model);
            std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
            let converted = nif_core_native::convert_file::convert_nif_file(
                &source.join("meshes").join(model),
                &copy,
                "fnv",
                "fo4",
                None,
                &nif_core_native::convert_file::ConvertFileOptions { weapon_role: Some("gun".into()), ..Default::default() },
            )
            .unwrap();
            assert!(converted.supported && converted.errors.is_empty(), "{:?}", converted.errors);
            for (perspective, suffix) in [(WeaponPerspective::Third, "3P"), (WeaponPerspective::First, "1P")] {
                let output = meshes.join(format!("{model}_{suffix}.nif"));
                let graph_id = format!("Parts{attack}{suffix}");
                let (receipt, _) = stage_model_parts(&fields, perspective, &[source.clone()], &inventory, &target, &meshes, &copy, &output, &graph_id, None).unwrap();
                eprintln!("output: {}", output.display());
                let tracks: Vec<_> = receipt["sequences"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|sequence| sequence["sequence"]["matched_tracks"].as_array())
                    .flatten()
                    .filter_map(|track| track.as_str())
                    .collect();
                assert!(receipt["has_matching_parts"] == true, "{suffix}: {receipt}");
                let nif = NifFile::load(output).unwrap();
                if track.starts_with("##RG") && suffix == "1P" {
                    assert!(!tracks.contains(&track), "the 1P Red Glare clips have no smoke track");
                    continue;
                }
                assert!(tracks.contains(&track), "{suffix}: {tracks:?}");
                if track.contains("Morpher") {
                    let shape = nif.blocks.iter().find(|block| block.type_name == "BSTriShape" && matches!(block.get_field("Name"), Some(NifValue::String(name)) if name == "##dgRubberBand:0")).unwrap();
                    assert!(matches!(shape.get_field("Skin"), Some(NifValue::Ref(id)) if *id >= 0));
                    assert!(nif.blocks.iter().any(|block| block.type_name == "NiNode" && matches!(block.get_field("Name"), Some(NifValue::String(name)) if name.starts_with("##dgRubberBand:0_Morph"))));
                } else {
                    let emitter = nif.blocks.iter().find(|block| block.type_name == "NiPSysEmitterCtlr").unwrap();
                    assert_eq!(emitter.get_field("Flags"), Some(&NifValue::UInt(108)));
                    let interpolator = match emitter.get_field("Interpolator") { Some(NifValue::Ref(id)) => usize::try_from(*id).ok(), _ => None };
                    assert!(interpolator.is_some_and(|id| nif.blocks[id].type_name == "NiBlendFloatInterpolator"));
                }
            }
        }
    }

    #[test]
    #[ignore = "requires extracted FNV weapons/KFs and vanilla FO4 FX templates"]
    fn real_models_emit_separate_pov_nifs_with_packed_part_graphs() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let source = repo.join("extracted/fnv");
        let target = repo.join("extracted/fo4");
        let inventory = source_inventory(&[source.clone()]).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let meshes = temp.path().join("meshes");
        std::fs::create_dir_all(&meshes).unwrap();
        for (index, model, family, attack, reload, per_round, reload_time) in [
            (0, "weapons/1handpistol/9mm.nif", 3, 32, 11, false, 1.6667),
            (
                1,
                "weapons/2handrifle/huntingrifle.nif",
                5,
                38,
                0,
                false,
                1.9667,
            ),
            (
                2,
                "weapons/1handpistol/357revolverShort.nif",
                3,
                50,
                20,
                true,
                0.6333,
            ),
        ] {
            let fields = WeaponAnimationFields {
                animation_type: family,
                grip_animation: 255,
                attack_animation: attack,
                reload_animation: reload,
                ammo_use: 1,
                automatic: false,
                per_round_reload: per_round,
                clip_size: 0,
                animation_multiplier: 1.0,
                attack_multiplier: 1.0,
                fire_rate: 1.0,
                attack_shots_sec: 1.0,
                reload_time,
                non_firing: false,
            };
            let copy = meshes.join(format!("source{index}.nif"));
            let converted = nif_core_native::convert_file::convert_nif_file(
                &source.join("meshes").join(model),
                &copy,
                "fnv",
                "fo4",
                None,
                &nif_core_native::convert_file::ConvertFileOptions {
                    weapon_role: Some("gun".into()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(
                converted.supported && converted.errors.is_empty(),
                "{:?}",
                converted.errors
            );
            let before = source_vfs::read(&copy).unwrap();
            let mut references = Vec::new();
            for (perspective, suffix) in [
                (WeaponPerspective::Third, "3P"),
                (WeaponPerspective::First, "1P"),
            ] {
                let output = meshes.join(format!("{index}/{suffix}.nif"));
                let (receipt, outputs) = stage_model_parts(
                    &fields,
                    perspective,
                    &[source.clone()],
                    &inventory,
                    &target,
                    &meshes,
                    &copy,
                    &output,
                    &format!("WeaponParts{index}{suffix}"),
                    None,
                )
                .unwrap();
                assert_eq!(outputs.len(), 4);
                assert!(outputs.iter().all(|path| path.is_file()));
                assert_eq!(receipt["has_matching_parts"], true);
                let nif = NifFile::load(output).unwrap();
                let bged = nif
                    .blocks
                    .iter()
                    .find(|block| block.type_name == "BSBehaviorGraphExtraData")
                    .unwrap();
                let Some(NifValue::String(project)) = bged.get_field("Behaviour Graph File") else {
                    panic!()
                };
                references.push(project.clone());
                let behavior = source_vfs::read(&outputs[3]).unwrap();
                let xml = havok_native::api::havok_hkx_to_xml(&behavior).unwrap();
                assert!(
                    xml.contains("LegacyFire")
                        && xml.contains("WeaponFire")
                        && xml.contains("LegacyReload")
                        && xml.contains("reloadStateEnter"),
                    "an empty-magazine reload only sends reloadStateEnter to the weapon graph"
                );
                if per_round {
                    assert!(xml.contains("LegacyReloadTail") && xml.contains("Reload_to_Idle"));
                }
            }
            assert_ne!(references[0], references[1]);
            assert_eq!(before, source_vfs::read(copy).unwrap());
        }
    }
}
