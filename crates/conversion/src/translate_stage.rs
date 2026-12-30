//! The record translate on a run: the translate stage ([`conv_translate_stage::run`]) over the run's source and target
//! masters, its output written into the target handle, and what later phases read handed back (mapper, warnings, decisions,
//! deferrals, full-plugin state, FNV `SCRI` links, creature plan reservations). Then the tails that need the finished target.

use conv_core::plugin::{Plugin, Sig};
use conv_rules_legacy::translate::lane_c::{self, FnvScriLink as StageScriLink};
use conv_rules_legacy::translate::preflight;
use conv_rules_skyrim::translate::creatures::{self, Admission as SkyrimAdmission, Owner, Plan as SkyrimPlan, ReservationSource, ReservedKind};
use conv_translate::driver::mapper::MapperState as StageState;
use conv_translate::driver::paths::Relocation;
use conv_translate::driver::RunReport;
use conv_translate::site::{FormKey as RawKey, PluginNames};
use conv_translate::world::{Deferred, World};
use conv_translate_stage::{LegacyCreaturePlan, Options, PreflightRow};

use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState, ResolutionMode};
use crate::game::{DeferredKind, Decision, Game};
use conv_legacy_model::ids::{FormKey, SigCode};
use crate::run::{
    ConversionRun, CreatureAncillaryNpcReservation, CreaturePrimaryNpcReservation, FnvScriLink, RunError, SkyrimCreatureRecordReservation,
    SkyrimCreatureReservationOwner, SkyrimCreatureReservedRecordKind, TranslateStats,
};
use crate::subset_bridge::{self, StageInputs};
use conv_legacy_model::sym::{StringInterner, Sym};

fn err(e: impl std::fmt::Display) -> RunError {
    RunError::InvalidConfig(format!("translate_stage:{e}"))
}

fn log(run: &ConversionRun, message: impl Into<String>) {
    let _ = run.event_tx.try_send(crate::phase::PhaseEvent::Log { phase: "translate_v2", level: crate::phase::LogLevel::Info, message: message.into() });
}

fn raw_key(names: &mut PluginNames, interner: &StringInterner, key: FormKey) -> RawKey {
    RawKey { plugin: names.intern(&interner.resolve(key.plugin).unwrap_or_default()), local: key.local }
}

fn run_key(names: &PluginNames, interner: &StringInterner, key: RawKey) -> FormKey {
    subset_bridge::run_key(interner, names, key)
}

fn sig4(sig: SigCode) -> Sig {
    sig.0
}

/// `--exclude-record` and, with the terrain phase, the terrain-owned LTEX/GRAS.
pub(crate) fn exclusions(config: &crate::run::RunConfig, source: Game, target: Game) -> Vec<Sig> {
    let mut sigs: Vec<Sig> = config.skip_record_signatures.iter().filter_map(|s| s.trim().to_ascii_uppercase().as_bytes().try_into().ok()).collect();
    if target == Game::Fo4 && matches!(source, Game::Fo76 | Game::Starfield) && config.asset_phases.terrain {
        sigs.extend([*b"LTEX", *b"GRAS"]);
    }
    sigs
}

fn relocation(run: &ConversionRun) -> Relocation {
    Relocation {
        members: run.relocation_members.iter().cloned().collect(),
        namespace: crate::run::base_asset_namespace(&run.config, run.source, run.target).unwrap_or("").to_string(),
        legacy_texture_sets: matches!(run.source, Game::Fnv | Game::Fo3 | Game::SkyrimSe),
    }
}

/// The admissions in a fixed order (the run keeps them in a map).
fn sorted_admissions(run: &ConversionRun) -> Vec<&crate::run::CreatureDependencyAdmission> {
    let mut admissions: Vec<_> = run.legacy.creature_dependency_admissions.values().collect();
    admissions.sort_by_cached_key(|a| (a.source_signature.0, run.interner.resolve(a.source_form_key.plugin).unwrap_or_default().to_ascii_lowercase(), a.source_form_key.local));
    admissions
}

fn skyrim_plan(world: &mut World, run: &ConversionRun) -> Option<SkyrimPlan> {
    let input = run.legacy.creature_plan.as_ref().filter(|_| run.source == Game::SkyrimSe)?;
    let (names, interner) = (&mut world.names, &run.interner);
    let admissions = sorted_admissions(run)
        .into_iter()
        .map(|a| SkyrimAdmission { key: raw_key(names, interner, a.source_form_key), sig: sig4(a.source_signature), owner_family_ids: a.owner_family_ids.clone() })
        .collect();
    let reservations = input
        .skyrim_sources
        .iter()
        .map(|s| ReservationSource {
            source: raw_key(names, interner, s.source),
            kind: match s.kind {
                SkyrimCreatureReservedRecordKind::Race => ReservedKind::Race,
                SkyrimCreatureReservedRecordKind::Npc => ReservedKind::Npc,
                SkyrimCreatureReservedRecordKind::Armor => ReservedKind::Armor,
                SkyrimCreatureReservedRecordKind::ArmorAddon => ReservedKind::ArmorAddon,
                SkyrimCreatureReservedRecordKind::BodyPartData => ReservedKind::BodyPartData,
            },
            owners: s
                .owners
                .iter()
                .map(|o| Owner { source_race: raw_key(names, interner, o.source_race), motion_family_id: o.motion_family_id.clone(), normalized_project_path: o.normalized_project_path.clone() })
                .collect(),
        })
        .collect();
    let human_idles = input
        .human_idles
        .iter()
        .map(|(key, clip, event)| (raw_key(names, interner, *key), conv_rules_skyrim::translate::human_idles::HumanIdle { clip: clip.clone(), event: event.to_string() }))
        .collect();
    let held_objects = input.held_objects.iter().map(|(key, name)| (raw_key(names, interner, *key), name.clone())).collect();
    Some(SkyrimPlan { admissions, reservations, expected_candidates: input.expected_candidates, human_idles, held_objects })
}

fn legacy_plan(world: &mut World, run: &ConversionRun) -> Option<LegacyCreaturePlan> {
    let input = run.legacy.creature_plan.as_ref().filter(|_| matches!(run.source, Game::Fnv | Game::Fo3 | Game::Oblivion))?;
    let (names, interner) = (&mut world.names, &run.interner);
    let admissions = sorted_admissions(run)
        .into_iter()
        .map(|a| lane_c::Admission {
            key: raw_key(names, interner, a.source_form_key),
            sig: sig4(a.source_signature),
            owner_family_ids: a.owner_family_ids.clone(),
            legacy_idle: a.legacy_idle.as_ref().map(|idle| conv_rules_legacy::translate::idles::IdleBinding {
                source_kf: idle.source_kf.clone(),
                previous: idle.previous.map(|k| raw_key(names, interner, k)),
                behavior_path: idle.behavior_path.clone(),
                event: idle.event.clone(),
                dynamic_clip: idle.dynamic_clip.clone(),
                on_command: idle.on_command,
            }),
        })
        .collect();
    Some(LegacyCreaturePlan {
        admissions,
        primary: input.primary.iter().map(|k| raw_key(names, interner, *k)).collect(),
        ancillary: input.ancillary.iter().map(|k| raw_key(names, interner, *k)).collect(),
        expected_candidates: input.expected_candidates,
    })
}

fn preflight_rows(world: &mut World, run: &ConversionRun) -> Vec<PreflightRow> {
    run.config
        .target_record_preflight
        .iter()
        .filter(|row| !row.editor_id.is_empty())
        .filter_map(|row| {
            let sig: Sig = row.signature.as_bytes().try_into().ok()?;
            let target = world.names.parse(&row.form_key)?;
            Some(PreflightRow { editor_id: row.editor_id.clone(), target, sig })
        })
        .collect()
}

/// The PACK preflight alone (the driver runs it before the run's phases).
pub(crate) fn preflight_packs(run: &mut ConversionRun) -> Result<(), RunError> {
    if !run.legacy_pack_gate_active() {
        return Ok(());
    }
    let world = subset_bridge::source_world(run, false)?;
    legacy_pack_preflight(&world, run)
}

fn legacy_pack_preflight(world: &World, run: &mut ConversionRun) -> Result<(), RunError> {
    if !run.legacy_pack_gate_active() {
        return Ok(());
    }
    run.legacy.legacy_pack_preflight_report = None;
    let family = if run.source == Game::Fnv { conv_rules_legacy::translate::Family::Fnv } else { conv_rules_legacy::translate::Family::Fo3 };
    let counts = |c: crate::legacy_pack_preflight::LegacyPackExpectedCounts| preflight::Counts { fnv: c.fnv, fo3: c.fo3 };
    let config = preflight::Config {
        origins: run
            .config
            .legacy_pack_origins
            .iter()
            .map(|o| preflight::OriginRow {
                merged_form_key: o.merged_form_key.clone(),
                source_game: o.source_game.clone(),
                source_plugin: o.source_plugin.clone(),
                source_form_key: o.source_form_key.clone(),
            })
            .collect(),
        raw_source_counts: run.config.legacy_pack_raw_source_counts.map(counts),
        expected: run.config.legacy_pack_expected_counts.map(counts),
        provenance_required: run.config.legacy_pack_provenance_required,
        explicitly_excluded: run.config.skip_record_signatures.iter().any(|s| s.trim().eq_ignore_ascii_case("PACK")),
    };
    let report = preflight::preflight(world, family, &config);
    let blocked = report.is_blocked();
    let event = |level, message| {
        let _ = run.event_tx.try_send(crate::phase::PhaseEvent::Log { phase: "preflight", level, message });
    };
    event(crate::phase::LogLevel::Info, report.start_line());
    event(if blocked { crate::phase::LogLevel::Error } else { crate::phase::LogLevel::Info }, report.line());
    run.legacy.legacy_pack_preflight_report = Some(report.clone());
    if blocked {
        return Err(RunError::LegacyPackPreflight(Box::new(report)));
    }
    Ok(())
}

/// The run's mapper from the stage's: options, EditorID index (preflight rows, then the masters') and the stage's table and allocator state.
fn run_mapper(run: &ConversionRun, world: &World, state: &StageState, target_masters: Vec<String>) -> Result<MapperState, RunError> {
    let interner = &run.interner;
    let options = MapperOptions {
        output_plugin_name: run.config.output_plugin_name.clone(),
        source_plugin_name: world.source.name.clone(),
        source_master_names: world.source.masters.clone(),
        target_master_names: if run.config.target_master_names.is_empty() { target_masters } else { run.config.target_master_names.clone() },
        use_base_game_assets: run.config.use_base_game_assets,
        vanilla_remap_blocked_signatures: crate::run::editor_id_vanilla_remap_blocked_sigs(run.source, run.target),
        vanilla_remap_blocked_source_form_keys: crate::run::editor_id_vanilla_remap_blocked_source_form_keys(run.source, run.target, interner),
        shared_dna_remap_signatures: crate::run::editor_id_shared_dna_remap_sigs(run.source, run.target),
        preserve_source_ids: run.config.preserve_source_ids,
        // The stage raises the floor past a legacy output's source ids (`legacy_allocation_floor`).
        generated_object_id_floor: state.options.generated_floor,
        resolution_mode: if run.config.strict_mapper { ResolutionMode::Strict } else { ResolutionMode::DeferAndFixup },
    };
    let mut entries = crate::run::mapper_entries_from_preflight(&run.config, interner);
    for (eid, rows) in &state.eids.by_eid {
        let eid: Sym = interner.intern(eid);
        entries.extend(rows.iter().map(|(key, sig)| (eid, run_key(&world.names, interner, *key), SigCode(*sig))));
    }
    let mut old = MapperState::new(entries, options);
    old.source_to_target.reserve(world.mapper.len());
    for (source, target) in &world.mapper {
        old.source_to_target.insert(run_key(&world.names, interner, *source), run_key(&world.names, interner, *target));
    }
    old.next_object_id = state.next_object_id;
    old.used_object_ids = state.used.clone();
    old.reserved_generated_object_ids = state.reserved.clone();
    old.leased_object_ids = state.leased.clone();
    old.ess_clone_registry = state.ess_clone_registry.iter().map(|(k, v)| (*k, run_key(&world.names, interner, *v))).collect();
    old.ess_clone_next_local = state.ess_clone_next_local;
    old.converter_ids.absorb(state.converter_ids.resolved().iter().cloned()).map_err(err)?;
    Ok(old)
}

fn stats_of(report: &RunReport) -> TranslateStats {
    let mut stats = TranslateStats {
        records_translated: report.totals.translated,
        records_vanilla_remapped: report.totals.vanilla_remapped,
        records_dropped: report.totals.dropped,
        records_deferred: report.totals.deferred,
        records_failed: report.totals.failed,
        ..Default::default()
    };
    for (sig, s) in &report.by_sig {
        let entry = stats.by_signature.entry(String::from_utf8_lossy(sig).into_owned()).or_default();
        entry.seen = s.seen;
        entry.translated = s.translated;
        entry.vanilla_remapped = s.vanilla_remapped;
        entry.dropped = s.dropped;
        entry.deferred = s.deferred;
        entry.failed = s.failed;
    }
    stats
}

fn absorb_report(run: &mut ConversionRun, names: &PluginNames, report: &RunReport) {
    for warning in &report.warnings {
        let sym = run.interner.intern(warning);
        run.warnings.push(sym);
    }
    for d in &report.decisions {
        let kind = run.interner.intern(d.kind);
        run.decisions.push(Decision { kind, message: d.message.clone() });
    }
    for (key, kind) in &report.deferred {
        let kind = match kind {
            Deferred::FnvLegacyScripting => DeferredKind::FnvLegacyScripting,
            Deferred::V2Pipeline => DeferredKind::V2Pipeline,
        };
        let key = run_key(names, &run.interner, *key);
        run.deferred.push((key, kind));
    }
    for link in report.reports.iter().filter_map(|r| r.downcast_ref::<StageScriLink>()) {
        run.legacy.fnv_scri_links.push(FnvScriLink { target_form_key: link.target_form_key.clone(), source_scpt_form_key: link.source_scpt_form_key.clone() });
    }
    if run.config.is_whole_plugin {
        let interner = &run.interner;
        run.full_plugin_state.absorb_stage(&report.full_plugin, |k| run_key(names, interner, k));
    }
}

fn hand_back_creature_plan(run: &mut ConversionRun, world: &World, ran: &conv_translate_stage::Ran) {
    let interner = &run.interner;
    let key = |k: RawKey| run_key(&world.names, interner, k);
    if let Some(creatures) = creatures::run_of(world) {
        run.legacy.skyrim_creature_record_reservations = creatures
            .reservations
            .iter()
            .map(|r| SkyrimCreatureRecordReservation {
                source: key(r.source),
                target: key(r.target),
                kind: match r.kind {
                    ReservedKind::Race => SkyrimCreatureReservedRecordKind::Race,
                    ReservedKind::Npc => SkyrimCreatureReservedRecordKind::Npc,
                    ReservedKind::Armor => SkyrimCreatureReservedRecordKind::Armor,
                    ReservedKind::ArmorAddon => SkyrimCreatureReservedRecordKind::ArmorAddon,
                    ReservedKind::BodyPartData => SkyrimCreatureReservedRecordKind::BodyPartData,
                },
                owners: r
                    .owners
                    .iter()
                    .map(|o| SkyrimCreatureReservationOwner { source_race: key(o.source_race), motion_family_id: o.motion_family_id.clone(), normalized_project_path: o.normalized_project_path.clone() })
                    .collect(),
            })
            .collect();
        run.legacy.skyrim_creature_batch_owned_sources = run
            .legacy
            .skyrim_creature_record_reservations
            .iter()
            .filter(|r| matches!(r.kind, SkyrimCreatureReservedRecordKind::Race | SkyrimCreatureReservedRecordKind::Npc))
            .map(|r| r.source)
            .collect();
        run.legacy.creature_dependency_terminals = creatures.terminals().into_iter().map(key).collect();
    }
    if let Some((primary, ancillary)) = &ran.legacy_reservations {
        run.legacy.creature_primary_npc_reservations = primary.iter().map(|r| CreaturePrimaryNpcReservation { source: key(r.source), target: key(r.target) }).collect();
        run.legacy.creature_ancillary_npc_reservations = ancillary.iter().map(|r| CreatureAncillaryNpcReservation { source: key(r.source), target: key(r.target) }).collect();
        run.legacy.creature_dependency_terminals = lane_c::run_of(world).terminals().into_iter().map(key).collect();
    }
}

fn install_unreal_models(world: &mut World, mod_path: &std::path::Path) -> Result<(), RunError> {
    let path = mod_path.join("unreal_import.json");
    if !source_vfs::is_file(&path) { return Ok(()); }
    let import: serde_json::Value = serde_json::from_slice(&source_vfs::read(&path).map_err(err)?).map_err(err)?;
    if import["manifest"]["schema"] != 1 || import["manifest"]["source_game"] != "oblivionremastered" {
        return Err(err("Unreal asset manifest does not match the Oblivion source"));
    }
    let meshes: Vec<crate::phase::unreal_meshes::MeshImport> = serde_json::from_value(import["manifest"]["meshes"].clone()).map_err(err)?;
    let mut bindings = conv_rules_legacy::translate::oblivion::ModelBindings::default();
    let model_keys: std::collections::HashSet<_> = conv_rules_legacy::translate::oblivion::MODEL_SIGNATURES.iter()
        .flat_map(|sig| world.source.form_ids(sig)).filter_map(|&raw| world.source_key(raw)).collect();
    for mesh in meshes {
        mesh.validate_source_form().map_err(err)?;
        let Some(form) = &mesh.source_form else { continue };
        let key = world.names.parse(&form).ok_or_else(|| err(format!("Invalid Unreal model FormKey: {form}")))?;
        if !model_keys.contains(&key) {
            return Err(err(format!("Unreal model binding is not a supported source model base: {form}")));
        }
        crate::phase::unreal_materials::validate_prefix(&mesh.prefix).map_err(err)?;
        let model = format!("{}.nif", mesh.prefix);
        let bytes = source_vfs::read(mod_path.join("data/Meshes").join(&model)).map_err(err)?;
        let nif = nif_core_native::model::NifFile::from_bytes(&bytes, None).map_err(err)?;
        let bounds = crate::phase::unreal_meshes::baked_model_bounds(&nif).map_err(err)?;
        if bindings.insert(key, conv_rules_legacy::translate::oblivion::ModelBinding { path: model, bounds }).is_some() {
            return Err(err(format!("Duplicate Unreal model binding: {form}")));
        }
    }
    world.registries.insert("unreal/models", vec![bindings]);
    Ok(())
}

/// The vanilla Starfield NPC_s with a baked FaceGen NIF, so fo4:starfield faces only pick those.
fn install_starfield_facegen_nifs(world: &mut World, run: &ConversionRun) {
    const DIR: &str = "meshes/actors/character/facegendata/facegeom/starfield.esm/";
    let Some(store) = run.target_assets.as_deref() else { return };
    let locals: Vec<u32> = store
        .list_assets(DIR, ".nif")
        .iter()
        .filter_map(|path| u32::from_str_radix(path.rsplit('/').next()?.strip_suffix(".nif")?, 16).ok())
        .collect();
    if !locals.is_empty() {
        world.registries.insert(conv_rules_starfield::fo4_starfield::npc::FACEGEN_NIFS_REGISTRY, locals);
    }
}

/// starfield:fo4: the source NPC_s whose FaceGen NIF is in the source extracted dir, so actors keep their Starfield head parts.
fn install_starfield_source_facegen_nifs(world: &mut World, run: &ConversionRun) {
    const DIR: &str = "meshes/actors/character/facegendata/facegeom/starfield.esm";
    let Some(dir) = run.config.source_extracted_dir.as_deref().map(|d| d.join(DIR)) else { return };
    if !world.source.name.eq_ignore_ascii_case("Starfield.esm") {
        return;
    }
    let Ok(entries) = source_vfs::read_dir(dir) else { return };
    let locals: Vec<u32> = entries
        .into_iter()
        .filter_map(|e| u32::from_str_radix(e.file_name()?.to_str()?.to_ascii_lowercase().strip_suffix(".nif")?, 16).ok())
        .collect();
    if !locals.is_empty() {
        world.registries.insert(conv_rules_starfield::fo4_starfield::npc::FACEGEN_NIFS_REGISTRY, locals);
    }
}

/// Starfield `.mat` → the material name the NIF stage writes (`Materials\` left out), so `MSWP` keys match the converted
/// shapes: native keeps the `.mat` under the run's namespace, legacy names the baked BGSM, or BGEM for an effect material.
// shortcut: legacy assumes no per-NIF material namespace (Starfield NIFs get one only from an explicit
// output subpath); route the NIF entry's namespace here if a relocated Starfield model ever needs swaps.
fn install_starfield_material_paths(world: &mut World, run: &ConversionRun) {
    use conv_rules_starfield::translate::material_swap::{MaterialPaths, MATERIAL_PATHS};
    let path: Box<dyn Fn(&str) -> String + Send + Sync> = if crate::native_starfield::active(run) {
        let namespace = crate::native_starfield::material_namespace(run).trim_matches(['/', '\\']).to_string();
        Box::new(move |p| format!("{namespace}\\{p}"))
    } else {
        let cdb = run.config.source_extracted_dir.as_ref().map(|d| d.join("Materials/materialsbeta.cdb")).filter(|p| source_vfs::is_file(&p));
        let effects = std::sync::Mutex::new(rustc_hash::FxHashMap::<String, bool>::default());
        Box::new(move |p| {
            if !p.to_ascii_lowercase().ends_with(".mat") {
                return p.to_string();
            }
            let effect = *effects.lock().unwrap().entry(p.to_ascii_lowercase()).or_insert_with(|| {
                cdb.as_deref().is_some_and(|db| materials_native::cdb_to_bgsm::starfield_material_is_effect(db, p))
            });
            materials_native::sf_mat_bake::output_material_path(p, effect)
        })
    };
    world.registries.insert(MATERIAL_PATHS, vec![MaterialPaths(path)]);
}

/// fnv/fo3/oblivion:fo4: each source FURN model's legacy furniture markers, so the record pass lays out `SNAM`/`MNAM`/`FNPR` from the markers the NIF gets.
fn install_legacy_furniture_markers(world: &mut World, run: &ConversionRun) {
    use conv_rules_legacy::translate::lane_a::{read_furniture_markers, LEGACY_FURNITURE_MARKERS};
    let roots: Vec<&std::path::Path> = run.config.source_extracted_dir.iter().chain(&run.config.additional_source_asset_roots).map(|p| p.as_path()).collect();
    let markers = read_furniture_markers(&world.source, &roots, nif_core_native::legacy_furniture::legacy_markers);
    log(run, format!("translate_v2: {} legacy furniture models with markers", markers.len()));
    world.registries.insert(LEGACY_FURNITURE_MARKERS, vec![markers]);
}

/// skyrimse:fo4: each source FURN model's furniture markers, which FO4 reads from the record.
fn install_skyrim_furniture_markers(world: &mut World, run: &ConversionRun) {
    let roots: Vec<&std::path::Path> = run.config.source_extracted_dir.iter().chain(&run.config.additional_source_asset_roots).map(|p| p.as_path()).collect();
    let markers = conv_rules_skyrim::translate::furniture::read_markers(&world.source, &roots);
    log(run, format!("translate_v2: {} Skyrim furniture models with markers", markers.len()));
    world.registries.insert(conv_rules_skyrim::translate::furniture::MARKERS, vec![markers]);
}

/// oblivion:fo4: the weapon basis the NIF stage puts under each placeable model's mesh, so the record pass turns placed refs of it back.
fn install_oblivion_weapon_mesh_bases(world: &mut World, run: &ConversionRun) {
    use conv_rules_legacy::translate::oblivion::weapons::{read_mesh_bases, MESH_BASES};
    let roots: Vec<&std::path::Path> = run.config.source_extracted_dir.iter().chain(&run.config.additional_source_asset_roots).map(|p| p.as_path()).collect();
    let bases = read_mesh_bases(world, &roots);
    log(run, format!("translate_v2: {} Oblivion models seated by a weapon basis", bases.len()));
    world.registries.insert(MESH_BASES, vec![bases]);
}

/// skyrimse:fo4: each Skyrim.esm cell's water before Update.esm moved it onto flowmap water, read from the unmerged plugin.
fn install_skyrim_cell_water(world: &mut World, run: &ConversionRun) {
    use conv_rules_skyrim::translate::water::{read_cell_water, CELL_WATER};
    let roots: Vec<&std::path::Path> = run.config.source_extracted_dir.iter().chain(&run.config.additional_source_asset_roots).map(|p| p.as_path()).collect();
    match read_cell_water(&roots) {
        Some(water) => {
            log(run, format!("translate_v2: {} Skyrim.esm cells read for their own water", water.0.len()));
            world.registries.insert(CELL_WATER, vec![water]);
        }
        None => log(run, "translate_v2: no Skyrim.esm in the source roots; flowmap water cells keep it"),
    }
}

fn translate_records(run: &mut ConversionRun) -> Result<TranslateStats, RunError> {
    let started = std::time::Instant::now();
    log(run, "translate_v2: opening the stage world");
    let StageInputs { mut world, target_masters, mut emitter } = subset_bridge::open_stage(run)?;
    if run.source == Game::Oblivion && run.target == Game::Fo4 {
        if let Some(mod_path) = &run.config.mod_path {
            install_unreal_models(&mut world, mod_path)?;
        }
        install_oblivion_weapon_mesh_bases(&mut world, run);
    }
    if run.source == Game::Fo4 && run.target == Game::Starfield {
        install_starfield_facegen_nifs(&mut world, run);
    }
    if run.source == Game::Starfield && run.target == Game::Fo4 {
        install_starfield_source_facegen_nifs(&mut world, run);
        install_starfield_material_paths(&mut world, run);
    }
    if matches!(run.source, Game::Fnv | Game::Fo3 | Game::Oblivion) && run.target == Game::Fo4 {
        install_legacy_furniture_markers(&mut world, run);
    }
    if run.source == Game::SkyrimSe && run.target == Game::Fo4 {
        install_skyrim_cell_water(&mut world, run);
        install_skyrim_furniture_markers(&mut world, run);
    }
    legacy_pack_preflight(&world, run)?;
    for ((source_plugin, source_local), (target_plugin, target_local)) in &run.config.mapper_seed {
        let source = RawKey { plugin: world.names.intern(source_plugin), local: *source_local };
        let target = RawKey { plugin: world.names.intern(target_plugin), local: *target_local };
        world.mapper.insert(source, target);
    }
    let opts = Options {
        exclude: exclusions(&run.config, run.source, run.target),
        preflight: preflight_rows(&mut world, run),
        reservations: run.generated_object_id_reservations.iter().copied().collect(),
        generated_floor: run.config.generated_object_id_floor,
        relocation: Some(relocation(run)),
        whole_plugin: run.config.is_whole_plugin,
        use_base_game_assets: run.config.use_base_game_assets,
        skyrim_creatures: skyrim_plan(&mut world, run),
        legacy_creatures: legacy_plan(&mut world, run),
        skip_quest_dialogue: run.config.skips_fo76_quest_dialogue(),
        converted_masters: run.config.converted_masters.clone(),
        base_overrides: run.config.base_overrides.clone(),
    };
    let masters: Vec<&str> = target_masters.iter().map(String::as_str).collect();
    let target = Plugin::from_records(&run.config.output_plugin_name, &masters, &[]).map_err(err)?;
    // The FO76 tail copies Fallout4.esm quests and topics, whose lstrings resolve in that master's tables.
    let master_strings = conv_core::strings::MasterStrings::new(run.master_handle_ids.iter().map(|h| crate::rules_bridge::file_of(*h).unwrap_or_default()).collect());
    let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(world.source.clone())).with_master_strings(std::sync::Arc::new(master_strings));
    log(run, format!("translate_v2: stage world ready in {:.1}s", started.elapsed().as_secs_f64()));
    let mut tap = |_: &str, _: &[conv_translate::driver::Cand], _: &[conv_translate::tail::Extra]| {};
    let ran = conv_translate_stage::run(&mut world, &opts, &mut out, &mut emitter, &mut tap).map_err(err)?;
    for line in &ran.log {
        log(run, format!("translate_v2: {line}"));
    }
    log(run, format!("translate_v2: stage done in {:.1}s; writing the target", started.elapsed().as_secs_f64()));
    let mut output = out.into_output();
    subset_bridge::restore_strings(run.target_handle_id, &mut emitter);
    crate::rules_bridge::write_back(run.target_handle_id, &mut output).map_err(err)?;
    crate::rules_bridge::write_back_strings(run.target_handle_id, &output.strings).map_err(err)?;
    drop(output);
    absorb_report(run, &world.names, &ran.report);
    hand_back_creature_plan(run, &world, &ran);
    run.mapper_state = Some(run_mapper(run, &world, &ran.state, target_masters)?);
    // The sources "Convert your own" takes (bacup_driver's UserModGame): their base conversions are what user mods master on.
    if matches!(run.source, Game::Fnv | Game::Fo3 | Game::SkyrimSe | Game::Oblivion | Game::Fo4 | Game::Starfield) && run.config.is_whole_plugin && !run.config.user_mod
        && let Some(mod_path) = &run.config.mod_path
        && let Err(error) = write_moved_ids(&world, &run.config.output_plugin_name, &mod_path.join(crate::legacy_pair::MOVED_IDS_FILE))
    {
        log(run, format!("translate_v2: {}: {error}", crate::legacy_pair::MOVED_IDS_FILE));
    }
    if run.source == Game::SkyrimSe {
        if let Some(mapper) = &run.mapper_state {
            let interner = &run.interner;
            run.legacy.skyrim_magic_resource_records = crate::skyrimse_fo4_runtime::magic_resources::resource_targets(&mapper.source_to_target, interner);
        }
    }
    if run.source == Game::Oblivion {
        if let Some(mod_path) = &run.config.mod_path {
            write_oblivion_catalogs(&world, mod_path, &run.config.output_plugin_name)?;
        }
    }
    let stats = stats_of(&ran.report);
    log(run, format!("translate_v2: translated={} dropped={} deferred={} failed={}", stats.records_translated, stats.records_dropped, stats.records_deferred, stats.records_failed));
    Ok(stats)
}

/// The catalogs B21_ImperialCity (magic, progression) and FusionFramework (bows, staffs, arrows) read. Written here and
/// not by Build ESP, which a full conversion leaves to Finalize Plugin Records.
fn write_oblivion_catalogs(world: &World, mod_path: &std::path::Path, output: &str) -> Result<(), RunError> {
    use conv_rules_legacy::translate::oblivion::{magic, progression, weapons};
    let catalogs = [
        (magic::RUNTIME_DIR, magic::catalog_json(world).map_err(err)?),
        (progression::RUNTIME_DIR, progression::catalog_json(world)),
        (conv_translate::ranged::CATALOG_DIR, weapons::catalog_json(world)),
    ];
    for (directory, catalog) in catalogs {
        let directory = mod_path.join(directory);
        let path = directory.join(format!("{output}.json"));
        let written = match catalog {
            Some(catalog) => std::fs::create_dir_all(&directory).and_then(|()| std::fs::write(&path, catalog)),
            None => match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            },
        };
        written.map_err(|error| err(conv_core::error::ConversionError::InvalidData(format!("{}: {error}", path.display()))))?;
    }
    Ok(())
}

/// [`crate::legacy_pair::MOVED_IDS_FILE`] from the stage's mapper.
fn write_moved_ids(world: &World, output: &str, path: &std::path::Path) -> std::io::Result<()> {
    let source = world.source.name.as_str();
    let moved: std::collections::BTreeMap<String, String> = world
        .mapper
        .iter()
        .filter(|(from, _)| world.names.name(from.plugin).eq_ignore_ascii_case(source))
        .filter(|(from, to)| to.local != 0 && !(to.local == from.local && world.names.name(to.plugin).eq_ignore_ascii_case(output)))
        .map(|(from, to)| (format!("{:06X}", from.local), format!("{:06X}:{}", to.local, world.names.name(to.plugin))))
        .collect();
    // A snapshot source (Oblivion's) keeps its masters' records under their own plugins: every one written, same id or not.
    let mut masters: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>> = Default::default();
    for (from, to) in world.mapper.iter().filter(|(_, to)| to.local != 0) {
        let plugin = world.names.name(from.plugin);
        if let Some(master) = world.source.masters.iter().find(|m| m.eq_ignore_ascii_case(plugin)) {
            masters.entry(master.clone()).or_default().insert(format!("{:06X}", from.local), format!("{:06X}:{}", to.local, world.names.name(to.plugin)));
        }
    }
    let json = serde_json::json!({ "source_plugin": source, "output_plugin": output, "moved": moved, "masters": masters });
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_vec(&json)?)
}

pub(crate) fn translate_all(run: &mut ConversionRun) -> Result<TranslateStats, RunError> {
    let mut stats = translate_records(run)?;
    let legacy_fallout_navmesh_tail = matches!(run.source, Game::Fnv | Game::Fo3) && run.target == Game::Fo4;
    if legacy_fallout_navmesh_tail {
        log(run, "translate_v2: rebuild legacy worldspace groups");
        run.rebuild_full_plugin_worldspace_groups()?;
        log(run, "translate_v2: emit legacy projected NAVM");
        stats.absorb(run.emit_projected_navmeshes()?);
    }
    if (legacy_fallout_navmesh_tail || run.source == Game::SkyrimSe) && run.target == Game::Fo4 {
        log(run, "translate_v2: rebuild source NAVI");
        stats.absorb(run.rebuild_projected_navi()?);
    }
    if !legacy_fallout_navmesh_tail {
        log(run, "translate_v2: rebuild worldspace groups");
        run.rebuild_full_plugin_worldspace_groups()?;
    }
    // After the re-lattice: the navmeshes are clipped onto, and filed under, the cells it made.
    if run.source == Game::Starfield && run.target == Game::Fo4 {
        log(run, "translate_v2: convert Starfield navmeshes");
        if let Err(error) = crate::phase::starfield_navmesh::convert_to_fo4(run) {
            log(run, format!("starfield_fo4_navmesh: failed: {error}"));
        }
    }
    let terrain_cells = crate::phase::unreal_terrain::land::synchronize(run).map_err(err)?;
    if terrain_cells != 0 {
        log(run, format!("translate_v2: synchronized {terrain_cells} LAND records with imported BTD4 heights"));
    }
    if run.config.is_whole_plugin {
        let warning = format!(
            "full_plugin_state:unresolved_refs={};target_master_refs={}",
            run.full_plugin_state.unresolved_ref_count(),
            run.full_plugin_state.target_master_ref_count()
        );
        let sym = run.interner.intern(&warning);
        run.warnings.push(sym);
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    /// The source's own records list only those written elsewhere; its masters' (a snapshot's) list every written one.
    #[test]
    fn moved_ids_list_the_sources_moved_records_and_every_written_master_record() {
        let source = Plugin::from_records("AltarESPMain.esp", &["Oblivion.esm"], &[]).unwrap();
        let mut world = World::new(conv_translate::world::RunConfig {
            source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "OblivionRemastered.esm".into(), target_localized: false,
        }, Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let mut map = |from: &str, from_local: u32, to: &str, to_local: u32| {
            let from = RawKey { plugin: world.names.intern(from), local: from_local };
            let to = RawKey { plugin: world.names.intern(to), local: to_local };
            world.mapper.insert(from, to);
        };
        map("AltarESPMain.esp", 0x800, "OblivionRemastered.esm", 0x800);
        map("AltarESPMain.esp", 0x801, "OblivionRemastered.esm", 0x900);
        map("Oblivion.esm", 0x10, "OblivionRemastered.esm", 0x10);
        map("Oblivion.esm", 0x11, "Fallout4.esm", 0x1F276);
        map("Oblivion.esm", 0x12, "OblivionRemastered.esm", 0);
        map("Fallout4.esm", 0x13, "OblivionRemastered.esm", 0x13);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::legacy_pair::MOVED_IDS_FILE);
        write_moved_ids(&world, "OblivionRemastered.esm", &path).unwrap();
        let written: serde_json::Value = serde_json::from_slice(&source_vfs::read(&path).unwrap()).unwrap();
        assert_eq!(written["moved"], json!({"000801": "000900:OblivionRemastered.esm"}));
        assert_eq!(written["masters"], json!({"Oblivion.esm": {"000010": "000010:OblivionRemastered.esm", "000011": "01F276:Fallout4.esm"}}));
    }

    #[test]
    fn unreal_model_bindings_require_existing_source_records_and_built_meshes() {
        let source = Plugin::from_records("Oblivion.esm", &[], &[conv_core::plugin::Rec {
            sig: *b"DOOR", form_id: 0x800, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![],
        }]).unwrap();
        let mut world = World::new(conv_translate::world::RunConfig {
            source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "ImperialCity.esm".into(), target_localized: false,
        }, Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut import = json!({"manifest":{"schema":1,"source_game":"oblivionremastered","meshes":[{
            "source_form":"000800:Oblivion.esm", "prefix":"B21_ImperialCity/test", "package":"/Game/Test",
            "scale":[1,1,1], "offset":[0,0,0]
        }]}});
        let manifest = temp.path().join("unreal_import.json");
        std::fs::write(&manifest, serde_json::to_vec(&import).unwrap()).unwrap();
        assert!(install_unreal_models(&mut world, temp.path()).is_err());
        use crate::phase::unreal_meshes::{build_visual_nif, MeshMaterial, MeshTransform};
        let export = json!({"schema":"bethesda-unreal-export-v1", "operation":"mesh", "payload":{
            "coordinate_space":"unreal-local", "positions":[[-0.25,0,0],[1,0,0],[0,2.5,0]],
            "normals":[[0,0,1],[0,0,1],[0,0,1]], "uv_sets":[[[0,0],[1,0],[0,1]]], "indices":[0,1,2],
            "sections":[{"MaterialIndex":0,"FirstIndex":0,"NumTriangles":1}]}});
        let materials = [Some(MeshMaterial { path:"Materials/B21_ImperialCity/test.bgsm".into(), diffuse:"test_d.dds".into(), normal:"test_n.dds".into(), requires_unreal_surface: false, two_sided: false, alpha_test: None, uv_set:0 })];
        let transform = MeshTransform::new([[1.0,0.0,0.0,0.0],[0.0,1.0,0.0,0.0],[0.0,0.0,1.0,0.0]]).unwrap();
        let model = temp.path().join("data/Meshes/B21_ImperialCity/test.nif");
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, build_visual_nif(&export, &materials, &transform, false).unwrap().bytes).unwrap();
        install_unreal_models(&mut world, temp.path()).unwrap();
        let key = world.source_key(0x800).unwrap();
        let binding = &conv_rules_legacy::translate::oblivion::model_bindings(&world).unwrap()[&key];
        assert_eq!(binding.path, "B21_ImperialCity/test.nif");
        assert_eq!(binding.bounds, [-1, 0, 0, 1, 3, 0]);
        import["manifest"]["meshes"][0]["source_form"] = json!("000801:Oblivion.esm");
        std::fs::write(&manifest, serde_json::to_vec(&import).unwrap()).unwrap();
        assert!(install_unreal_models(&mut world, temp.path()).unwrap_err().to_string().contains("not a supported source model base"));
        import["manifest"]["source_game"] = json!("another-game");
        std::fs::write(&manifest, serde_json::to_vec(&import).unwrap()).unwrap();
        assert!(install_unreal_models(&mut world, temp.path()).is_err());
    }
}
