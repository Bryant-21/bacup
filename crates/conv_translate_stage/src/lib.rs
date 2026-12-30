//! One entry point that runs the raw-record translator for any pair: mapper seeding, the pair's hooks
//! and map, the main loop ([`conv_translate::driver::run`]), the FO76 quest-child tail
//! ([`conv_translate::tail::run`]) and the closing summary. [`gate`] compares a run with a capture.

use conv_core::error::ConversionError;
pub mod gate;
pub mod preflight;
pub mod subset;

use conv_core::plugin::Sig;
use conv_translate::default::Decoder;
use conv_translate::driver::mapper::{EidIndex, Mapper, MapperState};
use conv_translate::driver::paths::Relocation;
use conv_translate::driver::{self, Cand, DriverConfig, Hooks, RunReport, Step};
use conv_translate::emit::Emitter;
use conv_translate::maps::{map_step, target::target_step, PairMap};
use conv_translate::slots::SchemaFlags;
use conv_translate::tail;
use conv_translate::world::World;
use rustc_hash::FxHashSet;
use std::sync::Arc;

pub use preflight::PreflightRow;

#[derive(Default)]
pub struct Options {
    /// `--exclude-record` signatures, added to the map's `skip_records`.
    pub exclude: Vec<Sig>,
    pub preflight: Vec<PreflightRow>,
    /// Generated object ids that a later phase (terrain/navmesh graft) fills in.
    pub reservations: Vec<u32>,
    /// The mapper's floor for fresh ids (FO76: [`fo76_generated_floor`]).
    pub generated_floor: u32,
    /// The relocation member set; `None` is the pair default (empty).
    pub relocation: Option<Relocation>,
    pub whole_plugin: bool,
    /// When off, there is no preflight EditorID remap of base-game records.
    pub use_base_game_assets: bool,
    pub skyrim_creatures: Option<conv_rules_skyrim::translate::creatures::Plan>,
    pub legacy_creatures: Option<LegacyCreaturePlan>,
    /// FO76: the run skips `QUST`/`DIAL`/`INFO`, so the quest-child tail writes scenes only.
    pub skip_quest_dialogue: bool,
    /// Target masters that are another pair's converted output (FO3.esm's FNV.esm). They stay out of the
    /// vanilla EditorID index; only the run's mapper seed reaches their records.
    pub converted_masters: Vec<String>,
    /// A user mod's edits of `converted_masters` records written as overrides: source raw FormID and how.
    pub base_overrides: Vec<(u32, conv_translate::driver::base_override::BaseOverride)>,
}

#[derive(Clone, Debug, Default)]
pub struct LegacyCreaturePlan {
    pub admissions: Vec<conv_rules_legacy::translate::lane_c::Admission>,
    pub primary: Vec<conv_translate::site::FormKey>,
    pub ancillary: Vec<conv_translate::site::FormKey>,
    pub expected_candidates: usize,
}

pub struct Ran {
    pub report: RunReport,
    pub state: MapperState,
    pub log: Vec<String>,
    /// FNV/FO3: the plan's primary and ancillary `NPC_` reservations.
    pub legacy_reservations: Option<(Vec<conv_rules_legacy::translate::seed::NpcReservation>, Vec<conv_rules_legacy::translate::seed::NpcReservation>)>,
}

/// Floor for fresh ids in a new FO76 output: the source's highest object id plus 0x100000, aligned up to
/// a 0x100000 boundary. 0 for other pairs.
pub fn fo76_generated_floor(world: &World) -> Result<u32, ConversionError> {
    if world.config.source_game != "fo76" {
        return Ok(0);
    }
    let Some(max) = world.source.own_object_ids().max().filter(|m| *m != 0) else { return Ok(0) };
    let aligned = max.saturating_add(0x0010_0000).saturating_add(0x000F_FFFF) & !0x000F_FFFF;
    match aligned {
        a if a <= 0x00FF_FFFF => Ok(a),
        _ if max < 0x00FF_FFFF => Ok(max + 1),
        _ => Err(ConversionError::InvalidData("FO76 source plugin has no remaining local FormID space".into())),
    }
}

pub fn skip_signatures(world: &World, opts: &Options) -> Result<FxHashSet<Sig>, ConversionError> {
    skip_for_pair(&world.config.source_game, &world.config.target_game, &opts.exclude)
}

/// [`skip_signatures`] without a world, for the fixups.
pub fn skip_for_pair(source: &str, target: &str, exclude: &[Sig]) -> Result<FxHashSet<Sig>, ConversionError> {
    let map = PairMap::for_pair(source, target)?;
    let mut skip = map.skip;
    if source == "oblivion" && target == "fo4" {
        let defs = conv_translate::plan::Defs::for_game(source)?;
        skip.extend(defs.recs.keys().filter(|sig| {
            !map.recs.contains_key(*sig) && !map.routes.get(*sig).is_some_and(|route| *route != conv_translate::maps::Route::Blocked)
        }).copied());
    }
    skip.extend(exclude.iter().copied());
    if source == "starfield" && target == "fo4" {
        skip.extend(conv_rules_starfield::translate::EXCLUDED_SIGNATURES.iter().map(|(s, _)| sig4(s)));
    }
    Ok(skip)
}

fn sig4(text: &str) -> Sig {
    text.as_bytes().try_into().expect("4-character signature")
}

pub fn hooks(world: &World, skip: &FxHashSet<Sig>, tail: bool) -> Result<Hooks, ConversionError> {
    hooks_with_converted_masters(world, skip, tail, &[])
}

/// [`hooks`] for a run whose `converted_masters` are not FO4's own (their `GMST`s are not FO4 settings).
pub fn hooks_with_converted_masters(world: &World, skip: &FxHashSet<Sig>, tail: bool, converted_masters: &[String]) -> Result<Hooks, ConversionError> {
    let (source, target) = (world.config.source_game.as_str(), world.config.target_game.as_str());
    let mut hooks = match (source, target) {
        ("fo76", "fo4") => {
            let mut h = conv_rules_fo76::translate::hooks(world);
            h.pre = report_record_warnings(std::mem::take(&mut h.pre), tail);
            h.pre.push(Box::new(conv_rules_fo76::translate::strings::misc_static_model_variant));
            h
        }
        ("skyrimse", "fo4") => {
            let mut h = conv_rules_skyrim::translate::hooks(world, &[])?;
            let races = conv_rules_skyrim::translate::seed::player_races(world);
            h.pre.insert(0, Box::new(move |world, c| conv_translate::race_markers::rewrite_conditions(world, &races, c)));
            h
        }
        ("starfield", "fo4") => conv_rules_starfield::translate::hooks(world),
        ("oblivion", "fo4") => conv_rules_legacy::translate::oblivion::hooks(world),
        ("fnv" | "fo3", "fo4") => {
            let mut h = conv_rules_legacy::translate::hooks(world);
            h.pre = report_record_warnings(std::mem::take(&mut h.pre), false);
            h.pre.push(Box::new(conv_rules_legacy::translate::oblivion::placed_sounds::capture));
            h.post.push(Box::new(conv_rules_legacy::translate::oblivion::placed_sounds::replace_base));
            h.post.push(Box::new(conv_rules_legacy::translate::static_creatures::replace_base));
            h
        }
        ("fo4", "starfield") => conv_rules_starfield::fo4_starfield::hooks(world),
        _ => return Err(ConversionError::InvalidData(format!("no translate stage for {source} -> {target}"))),
    };
    let mut map = PairMap::for_pair(source, target)?;
    map.skip = skip.clone();
    map.converted_masters = converted_masters.to_vec();
    hooks.map = Some(map_step(map));
    if target == "fo4" {
        hooks.target.push(target_step());
    }
    Ok(hooks)
}

/// Adds the record warnings a `pre` step left on the record to the step's outcome when it lacks them.
/// With `tail`, DIAL/INFO/SCEN are left out because the quest-child tail does not list them.
fn report_record_warnings(pre: Vec<Step>, tail: bool) -> Vec<Step> {
    pre.into_iter()
        .map(|step| -> Step {
            Box::new(move |w, c: &mut Cand| {
                let before = c.rec.warnings.len();
                let mut o = step(w, c);
                if !(tail && matches!(&c.source_sig, b"DIAL" | b"INFO" | b"SCEN")) {
                    for x in c.rec.warnings.iter().skip(before) {
                        if !o.warnings.iter().any(|y| y.kind == x.kind && y.detail == x.detail) {
                            o.warnings.push(x.clone());
                        }
                    }
                }
                o
            })
        })
        .collect()
}

/// Signature order, then file order. With `tail`, DIAL/INFO/SCEN are left to [`tail::run`].
///
/// shortcut: the signature set is the source schema's, so a record whose signature the schema lacks is not
/// enumerated; add `Plugin::signatures` to conv_core to fix.
pub fn enumeration(world: &World, tail: bool, dialogue: bool) -> Vec<(Sig, u32)> {
    let mut sigs: Vec<Sig> = world.source_defs.recs.keys().copied().collect();
    sigs.sort_unstable();
    sigs.dedup();
    sigs.into_iter()
        .filter(|s| !(tail && (s == b"SCEN" || (dialogue && matches!(s, b"DIAL" | b"INFO")) || (s == b"DLBR" && world.config.target_game == "starfield"))))
        .flat_map(|s| world.source.form_ids(&s).iter().map(move |raw| (s, *raw)))
        .collect()
}

/// Whether the quest-child tail writes DIAL/INFO/SCEN under their quests and topics.
fn fo76_tail(world: &World, opts: &Options) -> bool {
    let nested = match world.config.target_game.as_str() {
        "fo4" => opts.whole_plugin && matches!(world.config.source_game.as_str(), "fo76" | "skyrimse" | "starfield"),
        "starfield" => world.config.source_game == "fo4" && !opts.exclude.contains(b"QUST"),
        _ => false,
    };
    nested
}

/// Seeds `world.mapper` and `state` for the pair; Skyrim's runtime records go to `out` first.
fn seed(world: &mut World, state: &mut MapperState, opts: &Options, out: &mut conv_core::world::World, emitter: &mut Emitter, log: &mut Vec<String>) -> Result<(), ConversionError> {
    let (source, target) = (world.config.source_game.clone(), world.config.target_game.clone());
    match (source.as_str(), target.as_str()) {
        ("fo76", "fo4") => {
            let rows: Vec<conv_rules_fo76::translate::seed::PreflightRow> = opts.preflight.iter().map(|r| (r.editor_id.clone(), r.target, r.sig)).collect();
            let s = conv_rules_fo76::translate::seed::seed(world, state, &rows);
            log.push(format!("seed fo76: {s:?}"));
        }
        ("fnv" | "fo3", "fo4") => {
            let rows: Vec<conv_rules_legacy::translate::seed::PreflightRow> =
                opts.preflight.iter().map(|r| conv_rules_legacy::translate::seed::PreflightRow { editor_id: r.editor_id.clone(), target: r.target, sig: r.sig }).collect();
            let greets = conv_rules_legacy::translate::packages::seed_greet_templates(world, state, out, emitter)?;
            log.push(format!("seed legacy greeting templates: {greets}"));
            let mut generated = conv_rules_legacy::translate::seed::seed_mapper(world, state, &rows)?;
            log.push(format!("seed legacy: preflight rows {}, embedded-slot EQUPs {}", rows.len(), generated.len()));
            let reputations = conv_rules_legacy::translate::reputation::seed(world, state);
            log.push(format!("seed legacy reputations: {} AVIFs", reputations.len()));
            generated.extend(reputations);
            let perk_runtime = conv_rules_legacy::translate::legacy_perks::seed_runtime(world, state);
            log.push(format!("seed legacy perk runtime: {} records", perk_runtime.len()));
            generated.extend(perk_runtime);
            let tflags = SchemaFlags::of(&world.target_defs);
            for g in generated {
                let rec = emitter.emit(&world.target_defs, &world.source_defs, &tflags, &world.names, &g.trec.sig, &g.trec, &g.kinds);
                out.try_add(rec)?;
            }
        }
        ("starfield", "fo4") => {
            log.extend(seed_starfield(world, state, &opts.preflight));
            let n = conv_rules_starfield::translate::resources::seed(world, state)?;
            log.push(format!("seed starfield resources -> CMPO: {n}"));
            if let Some((trec, kinds)) = conv_rules_starfield::translate::weather::seed_snow(world, state)? {
                let tflags = SchemaFlags::of(&world.target_defs);
                let rec = emitter.emit(&world.target_defs, &world.source_defs, &tflags, &world.names, &trec.sig, &trec, &kinds);
                out.try_add(rec)?;
                log.push("seed starfield snow precipitation: 1".into());
            }
            let skins = conv_rules_starfield::translate::skins::seed(world, state)?;
            log.push(format!("seed starfield skins: {}", skins.len()));
            for (head, subs, sites) in skins {
                out.try_add(emitter.bind(&world.names, &head, subs, &sites))?;
            }
        }
        _ => {
            let n = conv_rules_starfield::translate::seed::seed_mapper(world, state, &starfield_rows(&opts.preflight));
            log.push(format!("seed preflight: {n}"));
        }
    }
    if target == "fo4" && matches!(source.as_str(), "fnv" | "fo3" | "oblivion") {
        let follows = conv_rules_legacy::translate::packages::seed_follow_template(world, state, out, emitter)?;
        log.push(format!("seed legacy follow template: {follows}"));
    }
    if target == "fo4" && source != target {
        // Only Skyrim's MATTs are FO4's forebears, so only there does a shared object id mean the same material.
        let mappings = conv_translate::material_types::fold(world, source == "skyrimse");
        log.push(format!("seed fo4 material types: {}", mappings.len()));
        world.mapper.extend(mappings);
    }
    if source == "starfield" && target == "fo4" {
        let mappings = conv_rules_starfield::translate::actors::seed_mappings(world);
        log.push(format!("seed starfield actors: {}", mappings.len()));
        world.mapper.extend(mappings);
    }
    if source == "fo4" && target == "starfield" {
        let mappings = conv_rules_starfield::fo4_starfield::weapon::damage_type_mappings(world);
        log.push(format!("seed fo4 damage types: {}", mappings.len()));
        world.mapper.extend(mappings);
        let shared = conv_rules_starfield::fo4_starfield::behaviour::seed_shared_records(world);
        log.push(format!("seed records both games have: {shared}"));
        let templates = conv_rules_starfield::fo4_starfield::behaviour::seed_shared_templates(world);
        log.push(format!("seed shared package templates: {templates}"));
    }
    if source == "skyrimse" && target == "fo4" {
        let mappings = conv_rules_skyrim::translate::seed::seed_mappings(world);
        log.push(format!("seed skyrim mappings: {}", mappings.len()));
        world.mapper.extend(mappings);
        let races = conv_rules_skyrim::translate::seed::humanoid_races(world);
        let markers = conv_translate::race_markers::seed(world, state, &races)?;
        log.push(format!("seed skyrim race markers: {}", markers.len()));
        let decoder = Decoder::new(world);
        let mut map = std::mem::take(&mut world.mapper);
        let generated = conv_rules_skyrim::translate::seed::allocate_runtime_records(world, &decoder, &mut Mapper { state, map: &mut map });
        world.mapper = map;
        let generated = generated?;
        let tflags = SchemaFlags::of(&world.target_defs);
        log.push(format!("seed skyrim runtime records: {}", generated.len()));
        for (trec, kinds) in generated.into_iter().map(|g| (g.trec, g.kinds)).chain(markers) {
            let rec = emitter.emit(&world.target_defs, &world.source_defs, &tflags, &world.names, &trec.sig, &trec, &kinds);
            out.try_add(rec)?;
        }
        if let Some(plan) = &opts.skyrim_creatures {
            use conv_rules_skyrim::translate::creatures;
            let reservations = creatures::reserve(world, state, plan.reservations.clone(), plan.expected_candidates)?;
            log.push(format!("skyrim creature plan: {} admissions, {} reservations", plan.admissions.len(), reservations.len()));
            creatures::install(world, creatures::CreatureRun::new(plan.admissions.clone(), reservations)?);
            conv_rules_skyrim::translate::human_idles::install(world, plan.human_idles.clone(), plan.held_objects.clone());
        }
    }
    // Skyrim, FNV/FO3 and Oblivion register no engine actor value past FO4's table (FO4 inherited Skyrim's).
    let engine_values = match (source.as_str(), target.as_str()) {
        ("fo76", "fo4") => conv_rules_fo76::actor_values::FO76_ENGINE_ACTOR_VALUES,
        ("starfield", "fo4") => conv_rules_starfield::translate::seed::STARFIELD_ENGINE_ACTOR_VALUES,
        _ => &[],
    };
    if !engine_values.is_empty() {
        let fo4_avif = |eid: &str| {
            let eid = conv_rules_starfield::translate::seed::fo4_actor_value_editor_id(eid);
            opts.preflight.iter().find(|r| r.sig == *b"AVIF" && r.editor_id.eq_ignore_ascii_case(eid)).map(|r| r.target)
        };
        let generated = conv_translate::engine_actor_values::seed(world, state, engine_values, fo4_avif)?;
        log.push(format!("seed engine actor values: {} AVIFs", generated.len()));
        let tflags = SchemaFlags::of(&world.target_defs);
        for (trec, kinds) in generated {
            let rec = emitter.emit(&world.target_defs, &world.source_defs, &tflags, &world.names, &trec.sig, &trec, &kinds);
            out.try_add(rec)?;
        }
    }
    if target == "fo4" {
        // FO76's own idles convert, as do the human idles the other sources list on their markers.
        let legacy = conv_rules_legacy::translate::lane_c::run_of(world);
        let skyrim = conv_rules_skyrim::translate::human_idles::markers(world);
        let markers = conv_translate::idle_markers::seed(world, state, |key| source != "fo76" && !legacy.admitted(key, b"IDLM") && !skyrim.contains(&key));
        log.push(format!("seed idle markers -> FO4 IDLM: {markers:?}"));
    }
    Ok(())
}

fn starfield_rows(preflight: &[PreflightRow]) -> Vec<conv_rules_starfield::translate::seed::PreflightRow> {
    preflight.iter().map(|r| conv_rules_starfield::translate::seed::PreflightRow { editor_id: r.editor_id.clone(), target: r.target, sig: r.sig }).collect()
}

/// The Starfield to FO4 seed: vanilla tables for actor values and damage types FO4 names differently,
/// then the generic preflight EditorID remap.
pub fn seed_starfield(world: &mut World, state: &MapperState, preflight: &[PreflightRow]) -> Vec<String> {
    let mut log = Vec::new();
    let rows = starfield_rows(preflight);
    let n = conv_rules_starfield::translate::seed::seed_equivalents(world, state, &rows);
    log.push(format!("seed starfield vanilla equivalents: {n}"));
    let n = conv_rules_starfield::translate::seed::seed_mapper(world, state, &rows);
    log.push(format!("seed preflight: {n}"));
    log
}

/// Runs the whole translate stage. `world` has the source, its strings and the target masters; `out` is the
/// empty target; `emitter` holds the target's string tables; `tap` sees the FO76 tail's steps.
pub fn run(world: &mut World, opts: &Options, out: &mut conv_core::world::World, emitter: &mut Emitter, tap: tail::Tap) -> Result<Ran, ConversionError> {
    let mut log = Vec::new();
    let skip = skip_signatures(world, opts)?;
    let legacy = matches!(world.config.source_game.as_str(), "fnv" | "fo3" | "oblivion") && world.config.target_game == "fo4";
    if legacy {
        let mut run = conv_rules_legacy::translate::lane_c::LegacyRun::for_world(world);
        run.skip = skip.clone();
        run.whole_plugin = opts.whole_plugin;
        if let Some(plan) = &opts.legacy_creatures {
            run = run.with_admissions(plan.admissions.clone())?;
        }
        conv_rules_legacy::translate::lane_c::install(world, run);
    }
    let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
    let masters = world.masters.clone();
    let eids = EidIndex::from_official_masters(&masters, &opts.converted_masters, &sigs, &mut world.names);
    let mut options = driver::mapper_options(world);
    options.generated_floor = opts.generated_floor;
    options.use_base_game_assets = opts.use_base_game_assets;
    if world.config.source_game == "oblivion" && world.config.target_game == "fo4" {
        // Oblivion's sounds and ground keep their own files where FO4 has a record of the same name.
        for sig in [b"SOUN", b"LTEX", b"GRAS"] {
            options.blocked_sources.extend(world.source.form_ids(sig).iter().filter_map(|raw| world.source_key(*raw)));
        }
    }
    if let Some(bindings) = conv_rules_legacy::translate::oblivion::model_bindings(world) {
        options.blocked_sources.extend(bindings.keys().copied());
    }
    if let Some(plan) = conv_rules_legacy::translate::oblivion::terrain::plan(world) {
        options.blocked_sources.extend(plan.source_ltex.iter().map(|(source, _)| *source));
    }
    // FO4's namesakes hold other models on other bones.
    if let Some(plan) = &opts.skyrim_creatures {
        options.blocked_sources.extend(plan.held_objects.keys().copied());
    }
    let mut state = MapperState::new(options, Arc::new(eids));
    state.reserved.extend(opts.reservations.iter().copied());
    let output = state.options.plugin_name(state.options.output).to_owned();
    state.converter_ids.adopt_registry_ids(&output, opts.reservations.iter().copied()).map_err(ConversionError::InvalidData)?;
    let tail = fo76_tail(world, opts);
    let dialogue = !opts.skip_quest_dialogue;
    let enumeration = enumeration(world, tail, dialogue);
    // Before the reservations and seeds: an id they take below the floor is also a source local, and in an
    // output named like its source (FNV_FO3) a later sweep reads the reference as that source record's.
    driver::legacy_allocation_floor(world, &mut state, &enumeration)?;
    let mut legacy_reservations = None;
    if let Some(plan) = opts.legacy_creatures.as_ref().filter(|_| legacy) {
        // Before the seeding: its preflight EditorID remap would map the ancillary `Player` NPC_ first.
        let reserved = conv_rules_legacy::translate::seed::reserve_creature_npcs(world, &mut state, &plan.primary, plan.expected_candidates, &plan.ancillary)?;
        log.push(format!("legacy creature plan: {} admissions, {} primary + {} ancillary reservations", plan.admissions.len(), reserved.0.len(), reserved.1.len()));
        legacy_reservations = Some(reserved);
    }
    seed(world, &mut state, opts, out, emitter, &mut log)?;
    if world.config.source_game == "oblivion" && world.config.target_game == "fo4" {
        let generated = conv_rules_legacy::translate::oblivion::terrain::seed(world, &mut state, out, emitter)?;
        if generated > 0 { log.push(format!("seed Oblivion terrain: {generated}")); }
        let actor_values = conv_rules_legacy::translate::oblivion::progression::seed(world, &mut state);
        log.push(format!("seed Oblivion actor values: {}", actor_values.len()));
        let snow = if skip.contains(b"WTHR") { Vec::new() } else { conv_rules_legacy::translate::oblivion::sky::seed_snow(world, &mut state) };
        if !snow.is_empty() { log.push("seed Oblivion snow precipitation: 1".into()); }
        let tflags = SchemaFlags::of(&world.target_defs);
        for g in actor_values.into_iter().chain(snow) {
            let rec = emitter.emit(&world.target_defs, &world.source_defs, &tflags, &world.names, &g.trec.sig, &g.trec, &g.kinds);
            out.try_add(rec)?;
        }
        let effects = conv_rules_legacy::translate::oblivion::magic::seed(world, &mut state)?;
        log.push(format!("seed Oblivion magic effects: {effects}"));
        if !skip.contains(b"ARMO") && !skip.contains(b"ARMA") {
            let addons = conv_rules_legacy::translate::oblivion::armor::seed(world, &mut state)?;
            if addons > 0 { log.push(format!("seed Oblivion wearable addons: {addons}")); }
        }
        if !skip.contains(b"AMMO") && !skip.contains(b"PROJ") {
            let projectiles = conv_rules_legacy::translate::oblivion::weapons::seed(world, &mut state)?;
            if projectiles > 0 { log.push(format!("seed Oblivion arrow projectiles: {projectiles}")); }
        }
        if !skip.contains(b"SOUN") && !skip.contains(b"REFR") {
            state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00ff_ffff));
            let markers = conv_rules_legacy::translate::oblivion::placed_sounds::seed(world, &mut state)?;
            if markers > 0 { log.push(format!("seed Oblivion sound markers: {markers}")); }
        }
        if !skip.contains(b"NPC_") {
            let voices = conv_rules_legacy::translate::oblivion::voices::seed(world, &mut state)?;
            if voices > 0 { log.push(format!("seed Oblivion voice types: {voices}")); }
        }
    }
    // FO4 places a sound through a SOUN marker that names the SNDR; the legacy SOUN itself becomes the SNDR.
    let legacy_sound_markers = matches!(world.config.source_game.as_str(), "fnv" | "fo3") && world.config.target_game == "fo4" && !skip.contains(b"SOUN") && !skip.contains(b"REFR");
    if legacy_sound_markers {
        let markers = conv_rules_legacy::translate::oblivion::placed_sounds::seed(world, &mut state)?;
        if markers > 0 { log.push(format!("seed legacy sound markers: {markers}")); }
    }
    let static_creatures = matches!(world.config.source_game.as_str(), "fnv" | "fo3") && world.config.target_game == "fo4" && !skip.contains(b"ACRE") && !skip.contains(b"STAT");
    if static_creatures {
        let bodies = conv_rules_legacy::translate::static_creatures::seed(world, &mut state)?;
        if bodies > 0 { log.push(format!("seed legacy static creature bodies: {bodies}")); }
    }
    let creature_hit_effects = matches!(world.config.source_game.as_str(), "fnv" | "fo3") && world.config.target_game == "fo4" && !skip.contains(b"SPEL");
    if creature_hit_effects {
        let effects = conv_rules_legacy::translate::hit_effects::seed(world, &mut state)?;
        if effects > 0 { log.push(format!("seed legacy creature hit effects: {effects}")); }
    }
    if world.config.source_game == "fo4" && world.config.target_game == "starfield" {
        let menus = conv_rules_starfield::fo4_starfield::objects::seed_terminal_menus(world, &mut state)?;
        if menus > 0 { log.push(format!("seed fo4:starfield terminal menus: {menus}")); }
        let paints = conv_rules_starfield::fo4_starfield::power_armor::seed_paints(world, &mut state)?;
        if paints > 0 { log.push(format!("seed fo4:starfield power armor paints: {paints}")); }
        let load_doors = conv_rules_starfield::fo4_starfield::objects::seed_load_doors(world);
        log.push(format!("seed fo4:starfield load doors: {load_doors}"));
        if tail {
            use conv_rules_starfield::fo4_starfield::quests;
            let lines = quests::seed_lines(world, &mut state);
            let events = quests::seed_story_events(world);
            log.push(format!("seed fo4:starfield quests: {lines} topics, lines and scenes, {events} story events"));
        }
        let materials = conv_rules_starfield::fo4_starfield::decals::seed_material_forms(world, &mut state)?;
        if materials > 0 { log.push(format!("seed fo4:starfield decal and cable materials: {materials}")); }
        let sounds = conv_rules_starfield::fo4_starfield::vmad::seed_sound_events(world, &mut state)?;
        if sounds > 0 { log.push(format!("seed fo4:starfield script sounds: {sounds}")); }
        let (covers, biomes) = conv_rules_starfield::fo4_starfield::grass::seed(world, &mut state)?;
        if covers > 0 { log.push(format!("seed fo4:starfield grass: {covers} ground covers, {biomes} world biomes")); }
    }
    let starfield_swaps = world.config.source_game == "starfield" && world.config.target_game == "fo4" && !skip.contains(b"LMSW");
    if starfield_swaps {
        let (swaps, merged) = conv_rules_starfield::translate::material_swap::seed(world, &mut state)?;
        log.push(format!("seed starfield material swaps: {swaps} LMSW with pairs, {merged} merged lists"));
    }
    let hooks = hooks_with_converted_masters(world, &skip, tail, &opts.converted_masters)?;
    log.push(format!("enumerated: {}", enumeration.len()));
    let mut config = DriverConfig::for_pair(world);
    config.whole_plugin = opts.whole_plugin;
    config.base_overrides = opts.base_overrides.iter().filter_map(|(raw, how)| Some((world.source_key(*raw)?, *how))).collect();
    if let Some(r) = &opts.relocation {
        config.relocation = Relocation { members: r.members.clone(), namespace: r.namespace.clone(), legacy_texture_sets: r.legacy_texture_sets };
    }
    config.excluded_bases = if legacy {
        let run = conv_rules_legacy::translate::lane_c::run_of(world);
        // A skipped base the seeding mapped onto a target record (legacy IDLM) keeps its placed refs.
        driver::excluded_bases(world, &enumeration, |sig, key| run.excludes(sig, key) && !world.mapper.contains_key(&key))
    } else {
        let creatures = conv_rules_skyrim::translate::creatures::run_of(world);
        driver::excluded_bases(world, &enumeration, |sig, key| skip.contains(sig) && !creatures.as_ref().is_some_and(|r| r.admitted(key, sig)))
    };
    let mut report = driver::run(world, &mut state, &hooks, &config, &enumeration, out, emitter)?;
    if starfield_swaps {
        let merged = conv_rules_starfield::translate::material_swap::emit(world, out, emitter)?;
        log.push(format!("emit starfield merged material swaps: {merged}"));
    }
    if legacy_sound_markers {
        conv_rules_legacy::translate::oblivion::placed_sounds::emit(world, out, emitter)?;
    }
    if static_creatures {
        conv_rules_legacy::translate::static_creatures::emit(world, out, emitter)?;
    }
    if creature_hit_effects {
        let effects = conv_rules_legacy::translate::hit_effects::emit(world, out, emitter)?;
        if effects > 0 { log.push(format!("emit legacy hit effects cast on the attacker: {effects}")); }
    }
    if world.config.source_game == "oblivion" && world.config.target_game == "fo4" {
        conv_rules_legacy::translate::oblivion::placed_sounds::emit(world, out, emitter)?;
        conv_rules_legacy::translate::oblivion::armor::emit(world, out, emitter, &config.relocation)?;
        let projectiles = conv_rules_legacy::translate::oblivion::weapons::emit(world, out, emitter)?;
        if projectiles > 0 { log.push(format!("emit Oblivion arrow projectiles: {projectiles}")); }
        conv_rules_legacy::translate::oblivion::voices::emit(world, out, emitter)?;
        let (effects, scripted) = conv_rules_legacy::translate::oblivion::magic::emit(world, out, emitter)?;
        log.push(format!("emit Oblivion magic effects: {effects} ({scripted} Script effects for the runtime; effect visuals use FO4 defaults)"));
    }
    if world.config.source_game == "fo4" && world.config.target_game == "starfield" {
        conv_rules_starfield::fo4_starfield::creature::emit(world, out, emitter, &report.reports)?;
        conv_rules_starfield::fo4_starfield::objects::emit_terminal_menus(world, out, emitter, &report.reports)?;
        conv_rules_starfield::fo4_starfield::decals::emit_material_forms(world, out, emitter)?;
        conv_rules_starfield::fo4_starfield::grass::emit(world, out, emitter)?;
        // Before the fixups' sweeps, which null every reference to a record the mapper does not know.
        let placed = conv_rules_starfield::fo4_starfield::location::register_placed_identities(world, &mut state);
        let unmapped = report.full_plugin.unresolved_source_ref_owners.keys().filter(|key| !world.mapper.contains_key(key)).count();
        log.push(format!("registered fo4:starfield placed-ref and interior-cell identities: {placed}; unresolved refs still unmapped: {unmapped}"));
        log.push(unresolved_breakdown(world, &report.full_plugin));
    }
    if world.config.source_game == "fo76" && world.config.target_game == "fo4" {
        // Before the fixups' raw-FormID passes, which drop a condition naming a record the mapper does not know.
        let interiors: FxHashSet<_> = conv_rules_fo76::translate::interior_identities::register(world, &mut state).into_iter().collect();
        report.full_plugin.unresolved_source_ref_owners.retain(|key, _| !interiors.contains(key));
        log.push(format!("registered fo76 interior-cell and placed-ref identities: {}", interiors.len()));
    }
    let skyrim_menu = tail && dialogue && world.config.source_game == "skyrimse" && world.config.target_game == "fo4";
    let owner = if skyrim_menu {
        use conv_rules_skyrim::translate::dialogue_menu;
        let owner = dialogue_menu::owner_quest(world, &mut state, out, emitter)?;
        config.owner_quest = Some(emitter.raw(&world.names, owner));
        Some(owner)
    } else {
        None
    };
    if tail {
        tail::run(world, &mut state, &hooks, &config, dialogue, out, emitter, &mut report, tap)?;
    }
    if let Some(owner) = owner {
        log.extend(conv_rules_skyrim::translate::dialogue_menu::synthesize(world, &mut state, owner, out, emitter)?);
    }
    if tail && world.config.source_game == "starfield" && world.config.target_game == "fo4" {
        log.push(conv_rules_starfield::translate::greetings::synthesize(world, &mut state, out, emitter)?);
    }
    if legacy {
        log.push(conv_rules_legacy::translate::lane_c::finish(world)?);
    }
    conv_rules_skyrim::translate::creatures::finish(world)?;
    driver::finish(&mut report, &config);
    Ok(Ran { report, state, log, legacy_reservations })
}

/// Counts of unresolved source refs the mapper does not know, by target and by owner signature (`SIG:count`, largest first).
fn unresolved_breakdown(world: &World, state: &driver::full_plugin::FullPluginState) -> String {
    let own = world.names.get(&world.source.name);
    let own_raw = (world.source.masters.len() as u32) << 24;
    let mut targets: std::collections::BTreeMap<Sig, u32> = Default::default();
    let mut owners: std::collections::BTreeMap<Sig, u32> = Default::default();
    for (key, refs) in state.unresolved_source_ref_owners.iter().filter(|(key, _)| !world.mapper.contains_key(key)) {
        let sig = (Some(key.plugin) == own).then(|| world.source.sig(own_raw | key.local)).flatten().unwrap_or(*b"????");
        *targets.entry(sig).or_default() += 1;
        for r in refs {
            *owners.entry(r.owner_sig).or_default() += 1;
        }
    }
    let counts = |m: std::collections::BTreeMap<Sig, u32>| {
        let mut rows: Vec<_> = m.into_iter().collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        rows.iter().map(|(sig, n)| format!("{}:{n}", String::from_utf8_lossy(sig))).collect::<Vec<_>>().join(",")
    };
    format!("unresolved refs still unmapped by target type: [{}]; by referencing type: [{}]", counts(targets), counts(owners))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::world::RunConfig;

    fn record(sig: &[u8; 4], id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() }
    }

    #[test]
    fn skyrim_quests_topics_and_scenes_translate_under_their_quest() {
        let mut ctda = vec![0u8, 0, 0, 0];
        ctda.extend(1f32.to_le_bytes());
        ctda.extend(59u16.to_le_bytes());
        ctda.extend([0, 0]);
        for v in [0x800u32, 10, 0, 0, 0] {
            ctda.extend(v.to_le_bytes());
        }
        let mut emotion_less = ctda.clone();
        emotion_less[8..10].copy_from_slice(&434u16.to_le_bytes());
        // GetDialogueEmotion reads Neutral (0) in FO4, so "== 0" holds and the row drops; "== 1" would fail and keep an always-false row.
        emotion_less[4..8].copy_from_slice(&0f32.to_le_bytes());
        let dnam = [1u16.to_le_bytes().to_vec(), vec![80, 0, 0, 0, 0, 0], 1u32.to_le_bytes().to_vec()].concat();
        let source = Arc::new(Plugin::from_records("Skyrim.esm", &[], &[
            record(b"QUST", 0x800, vec![(b"EDID", b"MQ101\0".to_vec()), (b"DNAM", dnam), (b"CTDA", ctda.clone()), (b"CTDA", emotion_less), (b"INDX", vec![10, 0, 0, 0])]),
            record(b"DIAL", 0x801, vec![(b"EDID", b"MQ101Topic\0".to_vec()), (b"QNAM", 0x800u32.to_le_bytes().to_vec()), (b"DATA", vec![0, 7, 86, 0]), (b"SNAM", b"SOFU".to_vec()), (b"TIFC", 0u32.to_le_bytes().to_vec())]),
            record(b"SCEN", 0x802, vec![(b"EDID", b"MQ101Scene\0".to_vec()), (b"PNAM", 0x800u32.to_le_bytes().to_vec())]),
        ]).unwrap());
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![]).unwrap();
        let (out, ran) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0);
        let find = |sig: &[u8; 4]| out.added.iter().find(|r| r.sig == *sig).unwrap_or_else(|| panic!("{} missing", String::from_utf8_lossy(sig)));
        let quest = find(b"QUST");
        let subs = |r: &Rec, sig: &[u8; 4]| r.subs.iter().filter(|s| s.sig == *sig).map(|s| s.data.clone()).collect::<Vec<_>>();
        // Main Quest keeps FO4's type 1; the GetStageDone condition stays, the dialogue-emotion one goes.
        assert_eq!(subs(quest, b"DNAM")[0][8], 1);
        let conditions = subs(quest, b"CTDA");
        assert_eq!((conditions.len(), u16::from_le_bytes([conditions[0][8], conditions[0][9]])), (1, 59));
        assert_eq!(subs(find(b"DIAL"), b"DATA")[0][2..4], 95u16.to_le_bytes());
        for sig in [b"DIAL", b"SCEN"] {
            let id = find(sig).form_id;
            assert_eq!(out.placement[&id].last().map(|g| (g.label, g.kind)), Some((quest.form_id.to_le_bytes(), 10)), "{}", String::from_utf8_lossy(sig));
        }
    }

    #[test]
    fn skyrim_creature_dependency_on_a_scene_reaches_its_terminal_in_the_tail() {
        use conv_rules_skyrim::translate::creatures::{Admission, Plan};
        let source = Arc::new(Plugin::from_records("Skyrim.esm", &[], &[
            record(b"QUST", 0x800, vec![(b"EDID", b"MQ101\0".to_vec())]),
            record(b"SCEN", 0x802, vec![(b"EDID", b"MQ101Scene\0".to_vec()), (b"PNAM", 0x800u32.to_le_bytes().to_vec())]),
        ]).unwrap());
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![]).unwrap();
        let scene = world.source_key(0x802).unwrap();
        let plan = Plan { admissions: vec![Admission { key: scene, sig: *b"SCEN", owner_family_ids: vec!["wolf".into()] }], ..Plan::default() };
        let (out, _) = translate(&mut world, Options { whole_plugin: true, skyrim_creatures: Some(plan), ..Options::default() });
        assert!(out.added.iter().any(|r| r.sig == *b"SCEN"));
    }

    /// FNV `EFIT` range (offset 12): 0 Self, 1 Touch. FO4 aims an attack's spell at the victim whatever its delivery.
    #[test]
    fn a_creature_hit_effect_lasts_on_the_victim_and_a_self_effect_stays_on_the_attacker() {
        let effect = |id: u32, eid: &[u8]| record(b"MGEF", id, vec![(b"EDID", eid.to_vec()), (b"DATA", vec![0; 72])]);
        let spell = |id: u32, eid: &[u8], kind: u32, range: u32| {
            let efit = [5u32, 0, 10, range, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
            record(b"SPEL", id, vec![(b"EDID", eid.to_vec()), (b"SPIT", [kind, 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect()), (b"EFID", 0x810u32.to_le_bytes().to_vec()), (b"EFIT", efit)])
        };
        let creature = |id: u32, spell: u32| record(b"CREA", id, vec![(b"EDID", b"C\0".to_vec()), (b"EITM", spell.to_le_bytes().to_vec()), (b"EAMT", vec![255, 0])]);
        let source = Arc::new(Plugin::from_records("FalloutNV.esm", &[], &[
            effect(0x810, b"Poison\0"),
            spell(0x820, b"Sting\0", 5, 1), spell(0x821, b"Burst\0", 0, 0), spell(0x822, b"Glow\0", 4, 0), spell(0x823, b"Unrelated\0", 0, 1),
            creature(0x830, 0x820), creature(0x831, 0x821), creature(0x832, 0x822),
        ]).unwrap());
        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "FNV.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![]).unwrap();
        let (out, _) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
        let find = |eid: &str| out.added.iter().find(|r| r.first(b"EDID").is_some_and(|data| data == [eid.as_bytes(), &[0]].concat())).unwrap_or_else(|| panic!("{eid} missing"));
        let u32_at = |data: &[u8], at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        // (type, casting type, delivery): fire and forget on touch for the victim's, on self for the attacker's.
        let spit = |eid: &str| { let data = find(eid).first(b"SPIT").unwrap(); (u32_at(data, 8), u32_at(data, 16), u32_at(data, 20)) };
        assert_eq!(spit("Sting"), (5, 1, 1));
        assert_eq!(spit("Burst"), (0, 1, 0));
        assert_eq!(spit("Glow"), (4, 0, 0));
        assert_eq!(spit("Unrelated"), (0, 0, 0));

        let relay = find("B21_HitEffectOnAttacker_Burst");
        assert_eq!(spit("B21_HitEffectOnAttacker_Burst"), (0, 1, 1));
        let script = find("B21_HitEffectOnAttacker_BurstEffect");
        assert_eq!(relay.first(b"EFID"), Some(&script.form_id.to_le_bytes()[..]));
        assert!(script.first(b"VMAD").unwrap().ends_with(&find("Burst").form_id.to_le_bytes()));
        assert_eq!(out.added.iter().filter(|r| r.first(b"EDID").is_some_and(|data| data.starts_with(b"B21_HitEffectOnAttacker_"))).count(), 2);
    }

    /// A plugin of top groups whose records may carry topic-child groups (INFOs under their DIAL).
    fn grouped_plugin(name: &str, top: &[(&[u8; 4], Vec<(Rec, Vec<Rec>)>)]) -> Plugin {
        let sub = |out: &mut Vec<u8>, sig: &[u8; 4], data: &[u8]| {
            out.extend_from_slice(sig);
            out.extend_from_slice(&(data.len() as u16).to_le_bytes());
            out.extend_from_slice(data);
        };
        let record = |out: &mut Vec<u8>, rec: &Rec| {
            let mut payload = Vec::new();
            rec.subs.iter().for_each(|s| sub(&mut payload, &s.sig, &s.data));
            out.extend_from_slice(&rec.sig);
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&rec.form_id.to_le_bytes());
            out.extend_from_slice(&[0; 8]);
            out.extend(payload);
        };
        let group = |out: &mut Vec<u8>, label: [u8; 4], kind: i32, body: Vec<u8>| {
            out.extend_from_slice(b"GRUP");
            out.extend_from_slice(&((body.len() + 24) as u32).to_le_bytes());
            out.extend_from_slice(&label);
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&[0; 8]);
            out.extend(body);
        };
        let mut header = Vec::new();
        sub(&mut header, b"HEDR", &[0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0]);
        let mut bytes = Vec::new();
        record(&mut bytes, &Rec { sig: *b"TES4", form_id: 0, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![Sub { sig: *b"HEDR", data: header[6..].to_vec() }] });
        for (sig, records) in top {
            let mut body = Vec::new();
            for (rec, children) in records {
                record(&mut body, rec);
                if !children.is_empty() {
                    let mut inner = Vec::new();
                    children.iter().for_each(|c| record(&mut inner, c));
                    group(&mut body, rec.form_id.to_le_bytes(), 7, inner);
                }
            }
            group(&mut bytes, **sig, 0, body);
        }
        Plugin::from_bytes(name, bytes).unwrap()
    }

    #[test]
    fn skyrim_player_dialogue_becomes_menu_scenes_under_the_owner_quest() {
        let u32s = |v: u32| v.to_le_bytes().to_vec();
        let topic = |id: u32, quest: u32, full: &str| {
            record(b"DIAL", id, vec![(b"EDID", format!("Topic{id:X}\0").into_bytes()), (b"FULL", format!("{full}\0").into_bytes()), (b"PNAM", 50f32.to_le_bytes().to_vec()), (b"QNAM", u32s(quest)), (b"DATA", vec![0, 0, 0, 0]), (b"SNAM", b"CUST".to_vec())])
        };
        let info = |id: u32, flags: u16, link: Option<u32>| {
            let mut subs = vec![(b"ENAM", [flags.to_le_bytes(), [0, 0]].concat()), (b"CNAM", vec![0])];
            subs.extend(link.map(|l| (b"TCLT", u32s(l))));
            record(b"INFO", id, subs)
        };
        let dnam = [0u16.to_le_bytes().to_vec(), vec![50, 0, 0, 0, 0, 0], 0u32.to_le_bytes().to_vec()].concat();
        let source = Arc::new(grouped_plugin("Skyrim.esm", &[
            (b"QUST", vec![(record(b"QUST", 0x800, vec![(b"EDID", b"DialogueWhiterun\0".to_vec()), (b"DNAM", dnam)]), vec![])]),
            (b"DLBR", vec![(record(b"DLBR", 0x820, vec![(b"QNAM", u32s(0x800)), (b"TNAM", u32s(0)), (b"DNAM", u32s(1)), (b"SNAM", u32s(0x821))]), vec![])]),
            (b"DIAL", vec![
                (topic(0x821, 0x800, "Ask about the war"), vec![info(0x822, 0, Some(0x823)), info(0x824, 1, None)]),
                (topic(0x823, 0x800, "Tell me more"), vec![info(0x825, 0, None)]),
                (topic(0x830, 0x8FF, "Orphan"), vec![]),
            ]),
        ]));
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let xdi = Arc::new(Plugin::from_records("XDI.esm", &[], &[]).unwrap());
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![xdi]).unwrap();
        let (out, ran) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0);
        let eid = |r: &Rec| r.subs.iter().find(|s| s.sig == *b"EDID").map(|s| String::from_utf8_lossy(&s.data).trim_end_matches('\0').to_string()).unwrap_or_default();
        let by_eid = |e: &str| out.added.iter().find(|r| eid(r) == e).unwrap_or_else(|| panic!("{e} missing"));
        let by_id = |id: u32| out.added.iter().find(|r| r.form_id & 0x00FF_FFFF == id).unwrap_or_else(|| panic!("{id:06X} missing"));
        let first = |r: &Rec, sig: &[u8; 4]| r.subs.iter().find(|s| s.sig == *sig).map(|s| s.data.clone());
        let owner = by_eid("B21_SkyrimSE_DialogueMenu").form_id;
        let parent = |r: &Rec| out.placement[&r.form_id].last().map(|g| (u32::from_le_bytes(g.label), g.kind));
        assert_eq!(parent(by_id(0x830)), Some((owner, 10)));
        let list = by_eid("B21_SkyrimSE_MenuList_0");
        assert_eq!(parent(list), Some((owner, 10)));
        let player_lines: Vec<&Rec> = out.added.iter().filter(|r| r.sig == *b"INFO" && parent(r) == Some((list.form_id, 7))).collect();
        assert_eq!(player_lines.len(), 1, "both answers share a prompt, so one option");
        assert_eq!(first(player_lines[0], b"RNAM"), Some(b"Ask about the war\0".to_vec()));
        assert_eq!(first(player_lines[0], b"NAM1"), Some(b"Ask about the war\0".to_vec()), "XDI lists NAM1 and skips an INFO without it");
        // The top-level menu is an XDI list; the option's line starts the scene saying the Skyrim topic.
        let menu = out.added.iter().find(|r| r.sig == *b"SCEN" && first(r, b"PTOP") == Some(list.form_id.to_le_bytes().to_vec())).expect("menu scene");
        assert_eq!(first(menu, b"KWDA"), Some(0x0100_0800u32.to_le_bytes().to_vec()), "XDI.esm follows Fallout4.esm");
        let answers = first(menu, b"NPOT").map(|raw| u32::from_le_bytes(raw[..4].try_into().unwrap())).unwrap();
        let bridge = out.added.iter().find(|r| r.sig == *b"INFO" && parent(r) == Some((answers, 7))).expect("the option's NPC line");
        let scene = out.added.iter().find(|r| Some(r.form_id.to_le_bytes().to_vec()) == first(bridge, b"TSCE")).expect("its answer scene");
        assert_eq!(first(scene, b"DATA"), Some(by_id(0x821).form_id.to_le_bytes().to_vec()));
        let chained = |id: u32| first(by_id(id), b"TSCE").is_some() && first(by_id(id), b"ALFA").is_some();
        assert_eq!((chained(0x822), chained(0x824), chained(0x825)), (true, false, true));
        let topic_data = first(by_id(0x821), b"DATA").unwrap();
        assert_eq!((topic_data[1], u16::from_le_bytes([topic_data[2], topic_data[3]])), (2, 14));
        by_eid("B21_SkyrimSE_DialogueMenuGreeting");
        // Scene action types are uint16 (Dialogue 0, Player Dialogue 3).
        assert_eq!(first(by_eid("B21_SkyrimSE_DialogueMenuHub"), b"ANAM"), Some(vec![0, 0]));
        assert_eq!(first(menu, b"ANAM"), Some(vec![3, 0]));
    }

    /// The output shares the source's name, so a target key reads as a source key: a ref mapped twice
    /// reaches whatever source record owns its target local. Seeded relocations make both hops visible.
    #[test]
    fn skyrim_quest_child_refs_are_mapped_once() {
        let u32s = |v: u32| v.to_le_bytes().to_vec();
        let action = [
            (b"ANAM", 0u16.to_le_bytes().to_vec()), (b"NAM0", b"\0".to_vec()), (b"ALID", u32s(0)), (b"FNAM", u32s(0)), (b"INAM", u32s(1)),
            (b"SNAM", u32s(0)), (b"ENAM", u32s(0)), (b"DATA", u32s(0x881)), (b"HTID", u32s(u32::MAX)), (b"DMAX", 0f32.to_le_bytes().to_vec()),
            (b"DMIN", 0f32.to_le_bytes().to_vec()), (b"DEMO", u32s(0)), (b"DEVA", u32s(0)), (b"ANAM", Vec::new()),
        ];
        let mut scene = vec![(b"EDID", b"Scene\0".to_vec()), (b"FNAM", u32s(0)), (b"HNAM", vec![]), (b"NAM0", b"\0".to_vec()), (b"HNAM", vec![])];
        scene.extend(action);
        scene.extend([(b"PNAM", u32s(0x800)), (b"INAM", u32s(1)), (b"VNAM", vec![0; 16])]);
        let dnam = [0u16.to_le_bytes().to_vec(), vec![50, 0, 0, 0, 0, 0], 0u32.to_le_bytes().to_vec()].concat();
        let topic = |id: u32| record(b"DIAL", id, vec![(b"PNAM", 50f32.to_le_bytes().to_vec()), (b"QNAM", u32s(0x800)), (b"DATA", vec![0, 2, 14, 0]), (b"SNAM", b"SCEN".to_vec())]);
        let info = |id: u32| record(b"INFO", id, vec![(b"ENAM", vec![0; 4]), (b"CNAM", vec![0]), (b"ONAM", u32s(0x880))]);
        let source = Arc::new(grouped_plugin("Skyrim.esm", &[
            (b"SOPM", vec![(record(b"SOPM", 0x880, vec![(b"EDID", b"Output\0".to_vec())]), vec![])]),
            (b"VTYP", vec![(record(b"VTYP", 0x890, vec![(b"EDID", b"Voice\0".to_vec()), (b"DNAM", vec![0])]), vec![])]),
            (b"QUST", vec![(record(b"QUST", 0x800, vec![(b"EDID", b"Quest\0".to_vec()), (b"DNAM", dnam)]), vec![record(b"SCEN", 0x8B0, scene)])]),
            (b"DIAL", vec![(topic(0x881), vec![info(0x882)]), (topic(0x891), vec![info(0x892)])]),
        ]));
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![]).unwrap();
        let skyrim = world.names.get("Skyrim.esm").unwrap();
        let key = |local| conv_translate::site::FormKey { plugin: skyrim, local };
        // SOPM 880 -> 890 (VTYP's local), VTYP 890 -> 8A0; DIAL 881 -> 891 (the other DIAL's local), DIAL 891 -> 8A1.
        for (from, to) in [(0x880, 0x890), (0x890, 0x8A0), (0x881, 0x891), (0x891, 0x8A1)] {
            world.mapper.insert(key(from), key(to));
        }
        let (out, ran) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let local_of = |data: &[u8]| u32::from_le_bytes(data[..4].try_into().unwrap()) & 0x00FF_FFFF;
        for rec in out.added.iter().filter(|r| r.sig == *b"INFO") {
            if let Some(onam) = rec.first(b"ONAM") {
                assert_eq!(local_of(onam), 0x890, "INFO {:08X} ONAM mapped twice", rec.form_id);
            }
        }
        let scene = out.added.iter().find(|r| r.sig == *b"SCEN").expect("the SCEN");
        let data = scene.subs.iter().find(|s| s.sig == *b"DATA").expect("the dialogue action topic");
        assert_eq!(local_of(&data.data), 0x891, "SCEN DATA mapped twice");
    }

    #[test]
    fn fo76_lines_in_a_shared_fo4_quest_land_under_copies_of_its_quest_and_topic() {
        let u32s = |v: u32| v.to_le_bytes().to_vec();
        let quest = record(b"QUST", 0x0B_24A7, vec![(b"EDID", b"CreatureDialogueProtectron\0".to_vec())]);
        let topic = |id: u32, subtype: &[u8; 4]| record(b"DIAL", id, vec![(b"QNAM", u32s(0x0B_24A7)), (b"DATA", vec![0, 7, 0, 0]), (b"SNAM", subtype.to_vec()), (b"TIFC", u32s(1))]);
        let info = |id: u32, previous: Option<u32>| {
            let mut subs = vec![(b"ENAM", vec![0; 8])];
            subs.extend(previous.map(|p| (b"PNAM", u32s(p))));
            record(b"INFO", id, subs)
        };
        let fo4 = Arc::new(grouped_plugin("Fallout4.esm", &[
            (b"QUST", vec![(quest.clone(), vec![])]),
            (b"DIAL", vec![
                (topic(0x0B_F987, b"HELO"), vec![info(0x0B_F98A, None)]),
                (topic(0x0B_F988, b"IDLE"), vec![info(0x0B_F98B, None)]),
                (topic(0x1C_5A1A, b"HELO"), vec![info(0x1C_5A27, None)]),
            ]),
        ]));
        let source = Arc::new(grouped_plugin("SeventySix.esm", &[
            (b"QUST", vec![(quest, vec![])]),
            (b"DIAL", vec![
                // FO4's hello topic: FO4's 0BF98A, FO4's 1C5A27 moved in from another FO4 topic, two FO76 lines.
                (topic(0x0B_F987, b"HELO"), vec![info(0x0B_F98A, None), info(0x3D_27CA, Some(0x0B_F98A)), info(0x1C_5A27, Some(0x3D_27CA)), info(0x3D_27CB, Some(0x1C_5A27))]),
                // Only FO4's line: nothing to write.
                (topic(0x0B_F988, b"IDLE"), vec![info(0x0B_F98B, None)]),
                (topic(0x30_9399, b"IDAT"), vec![info(0x30_939D, None)]),
            ]),
        ]));
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "SeventySix.esm".into(), target_localized: true };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![fo4]).unwrap();
        let key = |plugin: &str, local| conv_translate::site::FormKey { plugin: world.names.get(plugin).unwrap(), local };
        // The preflight maps the quest onto FO4's by EditorID.
        let (from, to) = (key("SeventySix.esm", 0x0B_24A7), key("Fallout4.esm", 0x0B_24A7));
        world.mapper.insert(from, to);
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(world.source.clone()));
        let mut emitter = Emitter::new("fo4", &["Fallout4.esm".into()], Some(conv_core::strings::StringTables::new("en", [("en".to_string(), vec![])], [])));
        let ran = run(&mut world, &Options { whole_plugin: true, ..Options::default() }, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let out = out.into_output();
        let parent = |id: u32| out.placement.get(&id).and_then(|path| path.last()).map(|g| (u32::from_le_bytes(g.label), g.kind));
        let added = |id: u32| out.added.iter().find(|r| r.form_id == id);
        let copy = added(0x0B_24A7).expect("a copy of FO4's quest");
        assert_eq!((copy.sig, copy.form_version), (*b"QUST", 131));
        assert_eq!(parent(0x0B_F987), Some((0x0B_24A7, 10)), "FO4's topic copy under the quest copy");
        assert!(added(0x0B_F988).is_none() && added(0x010B_F988).is_none(), "a topic with only FO4 lines stays out");
        assert_eq!(parent(0x0130_9399), Some((0x0B_24A7, 10)), "FO76's own topic under the quest copy");
        assert_eq!(parent(0x0130_939D), Some((0x0130_9399, 7)));
        for id in [0x013D_27CA, 0x013D_27CB] {
            assert_eq!(parent(id), Some((0x0B_F987, 7)), "FO76 line {id:08X} in FO4's topic");
        }
        let lines: Vec<u32> = out.added.iter().filter(|r| r.sig == *b"INFO").map(|r| r.form_id & 0x00FF_FFFF).collect();
        assert!(!lines.iter().any(|l| [0x0B_F98A, 0x0B_F98B, 0x1C_5A27].contains(l)), "FO4's own lines stay FO4's: {lines:X?}");
        // The link to FO4's line in this topic names FO4's INFO; the one to an INFO of another FO4 topic goes.
        assert_eq!(added(0x013D_27CA).unwrap().first(b"PNAM"), Some(&0x0B_F98Au32.to_le_bytes()[..]));
        assert_eq!(added(0x013D_27CB).unwrap().first(b"PNAM"), None);
    }

    fn fnv_world(records: &[Rec]) -> World {
        let source = Arc::new(Plugin::from_records("FalloutNV.esm", &[], records).unwrap());
        let mut world = World::new(RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "FalloutNV.esm".into(), target_localized: false }, source, false, Default::default(), vec![], vec![]).unwrap();
        world.masters.push(Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap()));
        world
    }

    /// AudioExtNellisAFB's most common chance, 400,000, is vanilla FO4's most common 0.04.
    #[test]
    fn legacy_region_sounds_reach_fo4_without_the_missing_ones() {
        let row = |sound: u32, chance: u32| [sound, 15, chance].map(u32::to_le_bytes).concat();
        let sound = record(b"SOUN", 0x800, vec![(b"EDID", b"AMBWind\0".to_vec()), (b"FNAM", b"fx\\amb\\wind.wav\0".to_vec()), (b"SNDD", vec![0; 36])]);
        let region = record(b"REGN", 0x801, vec![(b"EDID", b"AudioExt\0".to_vec()), (b"RCLR", vec![10, 15, 200, 0]), (b"RDAT", vec![7, 0, 0, 0, 0, 50, 0, 0]),
            (b"RDSD", [row(0x800, 400_000), row(0x9FA55, 400_000), row(0x800, 10_000_000)].concat())]);
        let mut world = fnv_world(&[sound, region]);
        let (output, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let region = output.added.iter().find(|r| r.sig == *b"REGN").unwrap();
        assert_eq!(region.first(b"RDAT").unwrap()[0], 7);
        let expected = [0.04f32, 1.0].map(|chance| [0x0100_0800u32.to_le_bytes(), 15u32.to_le_bytes(), chance.to_le_bytes()].concat()).concat();
        assert_eq!(region.first(b"RDSA").unwrap(), expected);
        assert!(region.first(b"RDSD").is_none());
    }

    #[test]
    fn legacy_grass_density_fits_the_closer_fo4_grid() {
        for (game, master) in [("fnv", "FalloutNV.esm"), ("fo3", "Fallout3.esm"), ("oblivion", "Oblivion.esm")] {
            let grass = |id: u32, density: u8| record(b"GRAS", id, vec![(b"EDID", format!("Grass{density}\0").into_bytes()), (b"MODL", b"Landscape\\Grass\\Tuft.NIF\0".to_vec()), (b"DATA", [vec![density, 5, 40, 0xCD], vec![0; 28]].concat())]);
            let source = Arc::new(Plugin::from_records(master, &[], &[grass(0x900, 0), grass(0x901, 3), grass(0x902, 30), grass(0x903, 100)]).unwrap());
            let config = RunConfig { source_game: game.into(), target_game: "fo4".into(), output_plugin: master.into(), target_localized: false };
            let mut world = World::new(config, source, false, Default::default(), vec![], vec![Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap())]).unwrap();
            let (output, ran) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
            assert_eq!(ran.report.totals.failed, 0, "{game}: {:?}", ran.report.warnings);
            let data: Vec<_> = output.added.iter().filter(|r| r.sig == *b"GRAS").map(|r| r.first(b"DATA").unwrap()).collect();
            assert_eq!(data.iter().map(|d| d[0]).collect::<Vec<_>>(), [0, 1, 2, 7], "{game}: grass that grows keeps at least 1%");
            assert!(data.iter().all(|d| d[1..3] == [5, 40] && d.len() == 32), "{game}: only the density changes");
        }
    }

    /// The hook drops the ARMO's model path before the kernel turns `BMDT` into `BOD2`, so only the whole pipeline shows
    /// which slots a hat gets.
    #[test]
    fn legacy_party_hats_leave_the_hair_on() {
        // HatParty and OutfitWastelandMerchantHat: BMDT Hair | Headband | Hat, Headband | Hat.
        let hat = |id, biped: u32, model: &[u8]| record(b"ARMO", id, vec![(b"EDID", format!("Hat{id}\0").into_bytes()), (b"BMDT", [biped.to_le_bytes(), [0; 4]].concat()), (b"MODL", model.to_vec()), (b"DATA", vec![0; 12]), (b"DNAM", vec![0; 12])]);
        let mut world = fnv_world(&[hat(0x800, 0x602, b"Armor\\HeadGear\\PartyHat\\M\\PartyHat.NIF\0"), hat(0x801, 0x600, b"Armor\\HeadGear\\WastelandMerchant\\Hat.NIF\0")]);
        let (output, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let slots: Vec<u32> = output.added.iter().filter(|r| r.sig == *b"ARMO").map(|r| u32::from_le_bytes(r.first(b"BOD2").unwrap()[..4].try_into().unwrap())).collect();
        assert_eq!(slots, [1 << (46 - 30), 1 | 1 << (46 - 30)]);
    }

    #[test]
    fn fnv_placeable_water_becomes_a_water_activator() {
        let dnam = [0u32.to_le_bytes(), 0x801u32.to_le_bytes()].concat();
        let mut world = fnv_world(&[
            record(b"PWAT", 0x800, vec![(b"EDID", b"WaterDirty\0".to_vec()), (b"OBND", vec![0; 12]), (b"MODL", b"Water\\w.nif\0".to_vec()), (b"DNAM", dnam)]),
        ]);
        let (output, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let water = output.added.iter().find(|record| record.sig == *b"ACTI").expect("an ACTI");
        assert_eq!(water.first(b"MODL"), Some(b"fnv\\Water\\w.nif\0".as_slice()), "the model takes the per-game asset root");
        assert!(water.first(b"WNAM").is_some() && water.first(b"DNAM").is_none());
        assert!(output.added.iter().all(|record| record.sig != *b"REFR"));
    }

    /// Fort Greymoor: the garrisons' enable markers share object ids with Fallout4.esm refs.
    #[test]
    fn skyrim_placed_ref_links_stay_own_when_fallout4_has_records_at_those_ids() {
        let data = vec![0u8; 24];
        let pair = |a: u32, b: u32| [a.to_le_bytes(), b.to_le_bytes()].concat();
        let mut teleport = vec![0u8; 32];
        teleport[..4].copy_from_slice(&0x90Au32.to_le_bytes());
        let source = Arc::new(Plugin::from_records("Skyrim.esm", &[], &[
            record(b"STAT", 0x800, vec![(b"EDID", b"Rock\0".to_vec()), (b"OBND", vec![0; 12]), (b"MODL", b"rock.nif\0".to_vec())]),
            record(b"KYWD", 0x802, vec![(b"EDID", b"B21_LinkGuard\0".to_vec())]),
            record(b"REFR", 0x900, vec![(b"EDID", b"GarrisonEnabler\0".to_vec()), (b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", data.clone())]),
            record(b"REFR", 0x901, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", data.clone())]),
            record(b"REFR", 0x90A, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", data.clone())]),
            record(b"REFR", 0x910, vec![
                (b"NAME", 0x800u32.to_le_bytes().to_vec()),
                (b"XTEL", teleport),
                (b"XAPD", vec![0]),
                (b"XAPR", pair(0x901, 0)),
                (b"XPWR", pair(0x901, 1)),
                (b"XPOD", pair(0x900, 0x901)),
                (b"XLKR", pair(0x802, 0x901)),
                (b"XESP", pair(0x900, 0)),
                (b"DATA", data.clone()),
            ]),
        ]).unwrap());
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[0x900u32, 0x901, 0x802, 0x90A].map(|id| record(b"REFR", id, vec![(b"NAME", 0x3Bu32.to_le_bytes().to_vec())]))).unwrap());
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![fo4]).unwrap();
        let (output, ran) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let own = |id: u32| (0x0100_0000 | id).to_le_bytes();
        let placed = output.added.iter().find(|r| r.form_id & 0x00FF_FFFF == 0x910).expect("the linked ref");
        let slot = |sig: &[u8; 4], at: usize| placed.first(sig).unwrap_or_else(|| panic!("{}", String::from_utf8_lossy(sig)))[at..at + 4].to_vec();
        assert_eq!(slot(b"XESP", 0), own(0x900), "the enable parent is Skyrim.esm's marker, not Fallout4.esm's ref");
        assert_eq!(slot(b"XLKR", 0), own(0x802));
        assert_eq!(slot(b"XLKR", 4), own(0x901));
        assert_eq!(slot(b"XAPR", 0), own(0x901));
        assert_eq!(slot(b"XPWR", 0), own(0x901));
        assert_eq!((slot(b"XPOD", 0), slot(b"XPOD", 4)), (own(0x900).to_vec(), own(0x901).to_vec()));
        assert_eq!(placed.first(b"XTEL").unwrap().len(), 36, "FO4's teleport carries the transition cell");
        assert_eq!(slot(b"XTEL", 0), own(0x90A));
    }

    /// Falmer chests and the Butcher's journals; gold, lockpicks and the Player are FO4's own forms everywhere.
    #[test]
    fn skyrim_record_struct_links_stay_own_when_fallout4_has_records_at_those_ids() {
        let data = vec![0u8; 24];
        let cnto = |id: u32| (b"CNTO", [id.to_le_bytes(), 1u32.to_le_bytes()].concat());
        let lvlo = [1u16.to_le_bytes().to_vec(), vec![0, 0], 0x901u32.to_le_bytes().to_vec(), 1u16.to_le_bytes().to_vec(), vec![0, 0]].concat();
        let row = |a: u32, b: u32, c: u32| [a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes()].concat();
        let source = Arc::new(Plugin::from_records("Skyrim.esm", &[], &[
            record(b"MISC", 0x0F, vec![(b"EDID", b"Gold001\0".to_vec()), (b"DATA", vec![0; 8])]),
            record(b"MISC", 0x0A, vec![(b"EDID", b"Lockpick\0".to_vec()), (b"DATA", vec![0; 8])]),
            record(b"NPC_", 0x07, vec![(b"EDID", b"Player\0".to_vec()), (b"ACBS", vec![0; 24]), (b"RNAM", 0x013746u32.to_le_bytes().to_vec())]),
            record(b"RACE", 0x013746, vec![(b"EDID", b"NordRace\0".to_vec())]),
            record(b"FLST", 0x907, vec![(b"EDID", b"EngineForms\0".to_vec()), (b"LNAM", vec![7, 0, 0, 0]), (b"LNAM", vec![0x0F, 0, 0, 0])]),
            record(b"ARMO", 0x908, vec![(b"EDID", b"ArmorIronCuirass\0".to_vec()), (b"BOD2", vec![4, 0, 0, 0, 1, 0, 0, 0]), (b"DATA", vec![0; 8]), (b"DNAM", 2500u32.to_le_bytes().to_vec())]),
            record(b"ACTI", 0x909, vec![(b"EDID", b"MineOre\0".to_vec()), (b"OBND", vec![0; 12]), (b"RNAM", b"Mine\0".to_vec())]),
            record(b"STAT", 0x800, vec![(b"EDID", b"Marker\0".to_vec()), (b"OBND", vec![0; 12]), (b"MODL", b"marker.nif\0".to_vec())]),
            record(b"LVLI", 0x900, vec![(b"EDID", b"LootFalmerGems25\0".to_vec()), (b"LVLD", vec![0]), (b"LVLF", vec![0]), (b"LVLO", lvlo)]),
            record(b"MISC", 0x901, vec![(b"EDID", b"GemRuby\0".to_vec()), (b"DATA", vec![0; 8])]),
            record(b"CONT", 0x902, vec![(b"EDID", b"TreasFalmerChest\0".to_vec()), (b"DATA", vec![0; 5]), cnto(0x900), cnto(0x0F), cnto(0x0A)]),
            record(b"LCTN", 0x903, vec![
                (b"EDID", b"FalkreathLocation\0".to_vec()),
                (b"ACUN", row(0, 0x906, 0x903)),
                (b"ACEP", [row(0x904, 0x905, 0), row(0x906, 0x905, 0)].concat()),
                (b"RCEC", [0x3Cu32.to_le_bytes().to_vec(), vec![0; 4]].concat()),
            ]),
            record(b"REFR", 0x904, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", data.clone())]),
            record(b"REFR", 0x905, vec![(b"EDID", b"CWGarrisonEnableMarkerImperialFalkreath\0".to_vec()), (b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", data.clone())]),
            record(b"REFR", 0x906, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", data.clone())]),
        ]).unwrap());
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[
            record(b"MISC", 0x0F, vec![(b"EDID", b"Caps001\0".to_vec())]),
            record(b"MISC", 0x0A, vec![(b"EDID", b"BobbyPin\0".to_vec())]),
            record(b"WRLD", 0x3C, vec![(b"EDID", b"Commonwealth\0".to_vec())]),
            record(b"STAT", 0x900, vec![]),
            record(b"STAT", 0x901, vec![]),
            record(b"REFR", 0x904, vec![]),
            record(b"REFR", 0x905, vec![]),
            record(b"REFR", 0x906, vec![]),
        ]).unwrap());
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![fo4]).unwrap();
        let (output, ran) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let own = |id: u32| 0x0100_0000 | id;
        let added = |sig: &[u8; 4], id: u32| output.added.iter().find(|r| r.sig == *sig && r.form_id & 0x00FF_FFFF == id).unwrap_or_else(|| panic!("{} {id:06X}", String::from_utf8_lossy(sig)));
        let ids = |data: &[u8], at: &[usize]| at.iter().map(|&o| u32::from_le_bytes(data[o..o + 4].try_into().unwrap())).collect::<Vec<_>>();
        let chest = added(b"CONT", 0x902);
        let items: Vec<u32> = chest.subs.iter().filter(|s| s.sig == *b"CNTO").map(|s| ids(&s.data, &[0])[0]).collect();
        assert_eq!(items, [own(0x900), 0x0F, 0x0A], "Skyrim's leveled list, FO4's caps and bobby pins");
        let listed: Vec<u32> = added(b"FLST", 0x907).subs.iter().filter(|s| s.sig == *b"LNAM").map(|s| ids(&s.data, &[0])[0]).collect();
        assert_eq!(listed, [0x07, 0x0F], "the Player and caps, not converted copies");
        assert!(output.added.iter().all(|r| ![&b"Player\0"[..], b"Gold001\0", b"Lockpick\0"].contains(&r.first(b"EDID").unwrap_or_default())));
        assert_eq!(added(b"ARMO", 0x908).first(b"FNAM").unwrap(), [25, 0, 0, 0, 0, 0, 0, 0], "armor rating");
        assert_eq!(added(b"ACTI", 0x909).first(b"ATTX").unwrap(), b"Mine\0", "activation prompt");
        assert_eq!(ids(added(b"LVLI", 0x900).first(b"LVLO").unwrap(), &[4]), [own(0x901)], "the ruby, not a Fallout4.esm static");
        let location = added(b"LCTN", 0x903);
        assert_eq!(ids(location.first(b"ACEP").unwrap(), &[0, 4, 12, 16]), [own(0x904), own(0x905), own(0x906), own(0x905)], "the garrison marker gates Skyrim's guards");
        assert_eq!(ids(location.first(b"ACUN").unwrap(), &[4, 8]), [own(0x906), own(0x903)]);
        assert_ne!(ids(location.first(b"RCEC").unwrap(), &[0])[0], 0x3C, "Skyrim's world, not the Commonwealth");
    }

    /// Addressing someone starts the latest greeting scene that holds; a scene without the greeting flag is no answer.
    #[test]
    fn starfield_greeting_scenes_start_from_their_quests_greeting_topic() {
        let u32s = |v: u32| v.to_le_bytes().to_vec();
        let test = |function: u16, param: u32, value: f32| {
            let mut row = vec![0u8; 32];
            row[4..8].copy_from_slice(&value.to_le_bytes());
            row[8..10].copy_from_slice(&function.to_le_bytes());
            row[12..16].copy_from_slice(&param.to_le_bytes());
            (b"CTDA", row)
        };
        let scene = |id: u32, flags: u32, index: u32, tests: Vec<(&'static [u8; 4], Vec<u8>)>| {
            let mut subs = vec![(b"EDID", format!("Scene{id:X}\0").into_bytes()), (b"FNAM", u32s(flags)), (b"PNAM", u32s(0x800)), (b"INAM", u32s(1)), (b"VNAM", vec![0; 20])];
            subs.extend(tests);
            subs.push((b"XNAM", u32s(index)));
            record(b"SCEN", id, subs)
        };
        let person = || test(72, 0x810, 1.0);
        let source = Arc::new(Plugin::from_records("Starfield.esm", &[], &[
            record(b"NPC_", 0x810, vec![(b"EDID", b"Sarah\0".to_vec())]),
            record(b"QUST", 0x800, vec![(b"EDID", b"MQ102\0".to_vec()), (b"DNAM", vec![0; 12])]),
            scene(0x820, 0x1010, 100, vec![person()]),
            scene(0x821, 0x1010, 200, vec![person()]),
            scene(0x822, 0x1010, 200, vec![test(59, 0x800, 1.0), person()]),
            scene(0x823, 0x2010, 300, vec![person()]),
        ]).unwrap());
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap())]).unwrap();
        let (out, ran) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let first = |r: &Rec, sig: &[u8; 4]| r.subs.iter().find(|s| s.sig == *sig).map(|s| s.data.clone());
        let parent = |r: &Rec| out.placement[&r.form_id].last().map(|g| (u32::from_le_bytes(g.label), g.kind));
        let greeting = out.added.iter().find(|r| r.sig == *b"DIAL" && first(r, b"SNAM") == Some(b"GREE".to_vec())).expect("greeting topic");
        assert_eq!(parent(greeting), Some((0x0100_0800, 10)));
        let lines: Vec<&Rec> = out.added.iter().filter(|r| r.sig == *b"INFO" && parent(r) == Some((greeting.form_id, 7))).collect();
        let started: Vec<Vec<u8>> = lines.iter().map(|r| first(r, b"TSCE").unwrap()).collect();
        assert_eq!(started, [0x0100_0822, 0x0100_0821, 0x0100_0820].map(u32s));
        assert_eq!(lines[0].subs.iter().filter(|s| s.sig == *b"CTDA").count(), 2);
    }

    /// A Starfield safe keeps its loot rows; the row whose item FO4 has no record type for goes, with a warning.
    #[test]
    fn starfield_containers_keep_their_items() {
        use conv_core::{error::ConversionError, mapper::NamedKey, strings::TouchedString};
        struct Passthrough;
        impl conv_core::host::Host for Passthrough {
            fn sync(&mut self, _: &[(NamedKey, NamedKey)], _: &[TouchedString]) {}
            fn take_strings(&mut self) -> Vec<TouchedString> { Vec::new() }
            fn vanilla_for(&self, _: &NamedKey, _: &str, _: Sig) -> Option<NamedKey> { None }
            fn find_vanilla(&self, _: &str, _: Sig) -> Option<NamedKey> { None }
            fn project_source_record(&mut self, _: &NamedKey, _: &NamedKey) -> Result<Rec, ConversionError> { unreachable!() }
            fn source_form_keys(&mut self, _: &NamedKey) -> Result<Vec<NamedKey>, ConversionError> { unreachable!() }
            fn source_text(&mut self, _: &NamedKey, _: Sig) -> Result<Option<String>, ConversionError> { unreachable!() }
            fn master_record_for_target(&mut self, _: &NamedKey) -> Result<Rec, ConversionError> { unreachable!() }
            fn encode_target_record(&mut self, rec: Rec) -> Result<Rec, ConversionError> { Ok(rec) }
        }
        let cnto = |id: u32, count: i32| (b"CNTO", [id.to_le_bytes(), count.to_le_bytes()].concat());
        let lvlo = [1u16.to_le_bytes().to_vec(), vec![0, 0], 0x901u32.to_le_bytes().to_vec(), 1u16.to_le_bytes().to_vec(), vec![0, 0]].concat();
        let source = Arc::new(Plugin::from_records("Starfield.esm", &[], &[
            record(b"MISC", 0x901, vec![(b"EDID", b"B21_SafeKey\0".to_vec()), (b"DATA", vec![0; 8])]),
            record(b"LVLI", 0x902, vec![(b"EDID", b"B21_SafeLoot\0".to_vec()), (b"LVLD", 0f32.to_le_bytes().to_vec()), (b"LVLF", vec![0; 2]), (b"LLCT", vec![1]), (b"LVLO", lvlo)]),
            record(b"GBFM", 0x903, vec![(b"EDID", b"B21_NoFo4Type\0".to_vec())]),
            record(b"CONT", 0x904, vec![
                (b"EDID", b"B21_Safe\0".to_vec()), (b"OBND", vec![0; 24]), (b"MODL", b"safe.nif\0".to_vec()), (b"COCT", 3u32.to_le_bytes().to_vec()),
                cnto(0x902, 1), cnto(0x903, 2), cnto(0x901, 60), (b"DATA", vec![0]),
            ]),
        ]).unwrap());
        // Other FO4 records hold the items' ids.
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[0x901u32, 0x902, 0x903].map(|id| record(b"STAT", id, vec![]))).unwrap());
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![fo4.clone()]).unwrap();
        let (out, ran) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let target = Plugin::from_records("Starfield.esm", &["Fallout4.esm"], &out.added).unwrap();
        let mut host = Passthrough;
        let mut fixed = conv_core::world::World::new(target, vec![fo4], Some(world.source.clone())).with_host(&mut host);
        let rules = (conv_rules_fo76::find("null_dangling_own_plugin_refs").unwrap().build)(&conv_core::engine::RunContext { source_game: "starfield", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        let report = rules.run(&mut fixed);
        let safe = fixed.target_record(0x0100_0904).unwrap();
        let sigs: Vec<Sig> = safe.subs.iter().map(|s| s.sig).filter(|s| !matches!(s, b"KSIZ" | b"KWDA")).collect();
        assert_eq!(sigs, [*b"EDID", *b"OBND", *b"MODL", *b"COCT", *b"CNTO", *b"CNTO", *b"DATA"]);
        assert_eq!(safe.first(b"COCT"), Some(2u32.to_le_bytes().as_slice()));
        let rows: Vec<Vec<u8>> = safe.subs.iter().filter(|s| s.sig == *b"CNTO").map(|s| s.data.clone()).collect();
        assert_eq!(rows, [cnto(0x0100_0902, 1).1, cnto(0x0100_0901, 60).1]);
        let warnings: Vec<&String> = report.rules.iter().flat_map(|r| &r.warnings).collect();
        assert_eq!(warnings, ["inventory_items_dropped:CONT 01000904: 1 row(s) whose item is not in the output"]);
    }

    /// FO4 has a `RobotProtectron` voice type too. A faction of the same name is FO4's; the voice type stays ours,
    /// so FNV.esm's and FO3.esm's protectron lines do not all key on one FO4 record.
    #[test]
    fn fnv_fo3_voice_types_stay_their_own_beside_an_fo4_namesake() {
        for (game, master) in [("fnv", "FalloutNV.esm"), ("fo3", "Fallout3.esm")] {
            let source = Arc::new(Plugin::from_records(master, &[], &[
                record(b"VTYP", 0x01_9FDA, vec![(b"EDID", b"RobotProtectron\0".to_vec()), (b"DNAM", vec![0])]),
                record(b"FACT", 0x01_B2A4, vec![(b"EDID", b"PlayerFaction\0".to_vec())]),
            ]).unwrap());
            let fo4 = Plugin::from_records("Fallout4.esm", &[], &[
                record(b"VTYP", 0x06_E5A1, vec![(b"EDID", b"RobotProtectron\0".to_vec())]),
                record(b"FACT", 0x01_C21C, vec![(b"EDID", b"PlayerFaction\0".to_vec())]),
            ]).unwrap();
            let config = RunConfig { source_game: game.into(), target_game: "fo4".into(), output_plugin: master.into(), target_localized: false };
            let mut world = World::new(config, source, false, Default::default(), vec![], vec![Arc::new(fo4)]).unwrap();
            let (out, ran) = translate(&mut world, Options { use_base_game_assets: true, ..Options::default() });
            assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
            assert_eq!(ran.report.totals.vanilla_remapped, 1, "{game}: only the faction is FO4's");
            let voice = out.added.iter().find(|r| r.sig == *b"VTYP").expect("our own voice type");
            assert_eq!((voice.form_id & 0xFF_FFFF, voice.first(b"EDID")), (0x01_9FDA, Some(b"RobotProtectron\0".as_slice())), "{game}");
        }
    }

    #[test]
    fn a_skyrim_npc_keeps_its_death_item_as_the_converted_list() {
        let u32s = |v: u32| v.to_le_bytes().to_vec();
        let source = Arc::new(Plugin::from_records("Skyrim.esm", &[], &[
            record(b"RACE", 0x810, vec![(b"EDID", b"NordRace\0".to_vec())]),
            record(b"LVLI", 0x830, vec![(b"EDID", b"DeathItemBandit\0".to_vec()), (b"LVLD", vec![0]), (b"LVLF", vec![0])]),
            record(b"NPC_", 0x820, vec![(b"EDID", b"EncBandit\0".to_vec()), (b"ACBS", vec![0; 24]), (b"INAM", u32s(0x830)), (b"RNAM", u32s(0x810))]),
        ]).unwrap());
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![fo4]).unwrap();
        let (out, ran) = translate(&mut world, Options { use_base_game_assets: true, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let find = |sig: &[u8; 4]| out.added.iter().find(|r| r.sig == *sig).unwrap();
        let list = find(b"LVLI").form_id;
        assert_eq!(list >> 24, 1, "the list is the output's own record");
        assert_eq!(find(b"NPC_").first(b"INAM"), Some(&list.to_le_bytes()[..]));
    }

    /// Skyrim's namesakes of FO4's voice types stay ours. A line's voice file is in its speaker's own voice type
    /// folder and Skyrim's lines condition on Skyrim's voice types, so an NPC keeps its voice type (or its race's default).
    #[test]
    fn skyrim_npcs_keep_their_own_voice_types_beside_fo4_namesakes() {
        let u32s = |v: u32| v.to_le_bytes().to_vec();
        let voice_type = |id: u32, name: &[u8]| record(b"VTYP", id, vec![(b"EDID", name.to_vec()), (b"DNAM", vec![0])]);
        let npc = |id: u32, name: &[u8], female: bool, voice: Option<u32>| {
            let mut acbs = vec![0; 24];
            acbs[0] = u8::from(female);
            let mut subs = vec![(b"EDID", name.to_vec()), (b"ACBS", acbs)];
            subs.extend(voice.map(|voice| (b"VTCK", u32s(voice))));
            subs.push((b"RNAM", u32s(0x810)));
            record(b"NPC_", id, subs)
        };
        let source = Arc::new(Plugin::from_records("Skyrim.esm", &[], &[
            voice_type(0x01_3AD2, b"MaleEvenToned\0"),
            voice_type(0x01_3ADD, b"FemaleEvenToned\0"),
            voice_type(0x800, b"MaleUniqueUlfric\0"),
            record(b"FACT", 0x01_B2A4, vec![(b"EDID", b"PlayerFaction\0".to_vec())]),
            record(b"RACE", 0x810, vec![(b"EDID", b"NordRace\0".to_vec()), (b"VTCK", [u32s(0x01_3AD2), u32s(0x01_3ADD)].concat())]),
            npc(0x820, b"Ulfric\0", false, Some(0x800)),
            npc(0x821, b"Guard\0", false, None),
            npc(0x822, b"Housecarl\0", true, None),
        ]).unwrap());
        let fo4 = Plugin::from_records("Fallout4.esm", &[], &[
            record(b"VTYP", 0x01_3AD2, vec![(b"EDID", b"MaleEvenToned\0".to_vec())]),
            record(b"VTYP", 0x01_3ADD, vec![(b"EDID", b"FemaleEvenToned\0".to_vec())]),
            record(b"FACT", 0x01_C21C, vec![(b"EDID", b"PlayerFaction\0".to_vec())]),
        ]).unwrap();
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![Arc::new(fo4)]).unwrap();
        let (out, ran) = translate(&mut world, Options { use_base_game_assets: true, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        // The totals also count NordRace, which the seed puts on FO4's HumanRace.
        let remapped = |sig: &[u8; 4]| ran.report.by_sig.get(sig).map_or(0, |stats| stats.vanilla_remapped);
        assert_eq!((remapped(b"FACT"), remapped(b"VTYP")), (1, 0), "the fold runs: the faction is FO4's, no voice type is");
        let named = |sig: &[u8; 4], name: &[u8]| out.added.iter().find(|r| r.sig == *sig && r.first(b"EDID") == Some(name)).unwrap_or_else(|| panic!("{} missing", String::from_utf8_lossy(name)));
        let ours = |name: &[u8]| named(b"VTYP", name).form_id;
        let voice_of = |name: &[u8]| named(b"NPC_", name).first(b"VTCK").map(|data| u32::from_le_bytes(data.try_into().unwrap()));
        assert_eq!((ours(b"MaleEvenToned\0"), ours(b"FemaleEvenToned\0")), (0x0101_3AD2, 0x0101_3ADD), "ours, not Fallout4.esm's 00013AD2 and 00013ADD");
        assert_eq!(voice_of(b"Ulfric\0"), Some(ours(b"MaleUniqueUlfric\0")));
        assert_eq!(voice_of(b"Guard\0"), Some(0x0101_3AD2), "NordRace's default, not HumanRace's");
        assert_eq!(voice_of(b"Housecarl\0"), Some(0x0101_3ADD));
    }

    /// FO4 reads a recipe's ingredients from `FVPA`, its menu category from `FNAM` and its created count from `INTV`.
    #[test]
    fn skyrim_recipes_keep_their_ingredients_and_created_count_and_get_a_category_and_a_bench() {
        let cnto = |id: u32, count: u32| (b"CNTO", [id.to_le_bytes(), count.to_le_bytes()].concat());
        let misc = |id: u32, name: &[u8]| record(b"MISC", id, vec![(b"EDID", name.to_vec()), (b"DATA", vec![0; 8])]);
        let bench = |id: u32, name: &[u8], model: &[u8], keyword: Option<u32>, rest: Vec<(&'static [u8; 4], Vec<u8>)>| {
            let mut subs = vec![(b"EDID", name.to_vec()), (b"OBND", [-40i16, -44, -51, 40, 44, 0].iter().flat_map(|n| n.to_le_bytes()).collect()), (b"MODL", model.to_vec())];
            subs.extend(keyword.into_iter().flat_map(|k| [(b"KSIZ", 1u32.to_le_bytes().to_vec()), (b"KWDA", k.to_le_bytes().to_vec())]));
            subs.extend(rest);
            record(b"FURN", id, subs)
        };
        let marker = |kind: u8| vec![(b"MNAM", 0x4000_0001u32.to_le_bytes().to_vec()), (b"WBDT", vec![kind, 0xFF]), (b"FNPR", vec![1, 0, 2, 0])];
        let source = Arc::new(Plugin::from_records("Skyrim.esm", &[], &[
            bench(0x910, b"Forge\0", b"Furniture\\BlacksmithForgeMarker.nif\0", Some(0x810), marker(1)),
            bench(0x911, b"FireSpit\0", b"Furniture\\FireSpitCooking.nif\0", Some(0x812), marker(1)),
            bench(0x912, b"TrophyBase\0", b"TrophyPedistal.nif\0", Some(0x810), vec![(b"MNAM", 1u32.to_le_bytes().to_vec()), (b"WBDT", vec![1, 0xFF])]),
            bench(0x913, b"SpitNotCrafting\0", b"Furniture\\FireSpitCooking.nif\0", None, marker(1)),
            bench(0x914, b"Grindstone\0", b"Furniture\\Grindstone.nif\0", Some(0x811), marker(2)),
            bench(0x915, b"ArmorTable\0", b"Furniture\\BlacksmithWorkbench01.nif\0", Some(0x811), marker(7)),
            bench(0x916, b"AlchemyLab\0", b"Furniture\\AlchemyWorkbench.nif\0", Some(0x811), marker(5)),
            bench(0x917, b"Enchanter\0", b"Furniture\\EnchantingWorkbench.nif\0", Some(0x811), marker(3)),
            misc(0x800, b"IngotIron\0"),
            misc(0x801, b"LeatherStrips\0"),
            misc(0x802, b"ArrowBundle\0"),
            misc(0x0F, b"Gold001\0"),
            record(b"KYWD", 0x810, vec![(b"EDID", b"CraftingSmithingForge\0".to_vec())]),
            record(b"KYWD", 0x811, vec![(b"EDID", b"CraftingSmithingSharpeningWheel\0".to_vec())]),
            record(b"KYWD", 0x812, vec![(b"EDID", b"CraftingCookpot\0".to_vec())]),
            record(b"ALCH", 0x803, vec![(b"EDID", b"FoodBeefStew\0".to_vec())]),
            record(b"COBJ", 0x901, vec![(b"EDID", b"RecipeStew\0".to_vec()), (b"CNAM", 0x803u32.to_le_bytes().to_vec()), (b"BNAM", 0x812u32.to_le_bytes().to_vec())]),
            record(b"COBJ", 0x902, vec![(b"EDID", b"TemperArrows\0".to_vec()), (b"CNAM", 0x802u32.to_le_bytes().to_vec()), (b"BNAM", 0x811u32.to_le_bytes().to_vec())]),
            record(b"COBJ", 0x900, vec![(b"EDID", b"RecipeArrows\0".to_vec()), (b"COCT", 4u32.to_le_bytes().to_vec()),
                cnto(0x800, 2), cnto(0x8FF, 5), cnto(0x801, 1), cnto(0x0F, 3),
                (b"CNAM", 0x802u32.to_le_bytes().to_vec()), (b"BNAM", 0x810u32.to_le_bytes().to_vec()), (b"NAM1", 24u16.to_le_bytes().to_vec())]),
        ]).unwrap());
        // FO4 owns a record at an ingredient's id: the row still names ours.
        let fo4 = Plugin::from_records("Fallout4.esm", &[], &[record(b"STAT", 0x800, vec![]), record(b"MISC", 0x0F, vec![])]).unwrap();
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![Arc::new(fo4)]).unwrap();
        let (out, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let id = |name: &[u8]| out.added.iter().find(|r| r.first(b"EDID") == Some(name)).unwrap().form_id;
        let named = |name: &[u8]| out.added.iter().find(|r| r.first(b"EDID") == Some(name)).unwrap();
        let recipe = named(b"RecipeArrows\0");
        let rows: Vec<u8> = [id(b"IngotIron\0"), 2, id(b"LeatherStrips\0"), 1, 0x0F, 3].iter().flat_map(|n: &u32| n.to_le_bytes()).collect();
        assert_eq!(recipe.first(b"FVPA"), Some(rows.as_slice()));
        assert_eq!(recipe.first(b"INTV"), Some([24, 0, 0, 0].as_slice()));
        let sigs: Vec<_> = recipe.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, [*b"EDID", *b"FVPA", *b"CNAM", *b"BNAM", *b"FNAM", *b"INTV"]);
        let materials = named(b"B21_SkyrimRecipeMaterials\0");
        assert_eq!((materials.first(b"TNAM"), materials.first(b"FULL")), (Some([9, 0, 0, 0].as_slice()), Some(b"MATERIALS\0".as_slice())), "a Recipe Filter with a name");
        assert_eq!(recipe.first(b"FNAM"), Some(materials.form_id.to_le_bytes().as_slice()));
        assert_eq!(named(b"RecipeStew\0").first(b"FNAM"), Some(0x10_214Eu32.to_le_bytes().as_slice()), "FO4's RecipeSoup");
        assert_eq!(named(b"TemperArrows\0").first(b"FNAM"), None, "an upgrade is not crafted");
        for (bench, animation, place, keyword) in [
            (b"Forge\0".as_slice(), 0x14_D04Fu32, [0.0f32, 0.0, 0.0], b"CraftingSmithingForge\0".as_slice()),
            (b"FireSpit\0", 0x14_FBCE, [-31.9, -45.1, 0.0], b"CraftingCookpot\0"),
            (b"TrophyBase\0", 0x14_D04F, [0.0, -64.0, -51.0], b"CraftingSmithingForge\0"),
        ] {
            let furniture = named(bench);
            let keywords: Vec<u8> = [id(keyword), animation, 0x12_F848, 0x09_1FD4, 0x1C_C206, 0x12_FD88].iter().flat_map(|n| n.to_le_bytes()).collect();
            assert_eq!(furniture.first(b"WBDT"), Some([5].as_slice()), "the CookingMenu's type");
            assert_eq!((furniture.first(b"KSIZ"), furniture.first(b"KWDA")), (Some([6, 0, 0, 0].as_slice()), Some(keywords.as_slice())));
            assert_eq!(furniture.first(b"MNAM"), Some(0x4000_0001u32.to_le_bytes().as_slice()));
            let row: Vec<u8> = place.iter().flat_map(|n| n.to_le_bytes()).chain([0; 8]).chain([0xFF; 4]).collect();
            assert_eq!(furniture.first(b"SNAM"), Some(row.as_slice()));
        }
        for (bench, kind, own, place) in [
            (b"Grindstone\0".as_slice(), 2u8, &[0x17_B3A2u32][..], [0.0f32; 4]),
            (b"ArmorTable\0", 7, &[0x14_D04F, 0x06_57FF], [-61.8, 0.0, 0.0, std::f32::consts::FRAC_PI_2]),
            (b"AlchemyLab\0", 5, &[0x14_87BE, 0x10_2158], [0.0; 4]),
        ] {
            let furniture = named(bench);
            let keywords: Vec<u8> = [&[id(b"CraftingSmithingSharpeningWheel\0")], own, &[0x12_F848, 0x09_1FD4, 0x1C_C206, 0x12_FD88]].concat().iter().flat_map(|n| n.to_le_bytes()).collect();
            assert_eq!((furniture.first(b"WBDT"), furniture.first(b"KWDA")), (Some([kind].as_slice()), Some(keywords.as_slice())));
            let row: Vec<u8> = place.iter().flat_map(|n| n.to_le_bytes()).chain([0; 4]).chain([0xFF; 4]).collect();
            assert_eq!(furniture.first(b"SNAM"), Some(row.as_slice()));
        }
        for (bench, kind) in [(b"SpitNotCrafting\0".as_slice(), 1u8), (b"Enchanter\0", 3)] {
            assert_eq!((named(bench).first(b"WBDT"), named(bench).first(b"SNAM")), (Some([kind].as_slice()), None), "no menu to open here");
        }
        assert!(ran.report.warnings.iter().any(|w| w == "skyrim_recipe_ingredient_missing:COBJ 000900: 0008FF x5 has no converted record"), "{:?}", ran.report.warnings);
    }

    /// FO4 takes a furniture's places from `SNAM` and its animation from an `AnimFurn*` keyword; Skyrim has the places
    /// in the model, on the seat or mattress.
    #[test]
    fn skyrim_seats_beds_and_leans_get_fo4_places_and_animations() {
        use conv_rules_skyrim::translate::furniture::{MARKERS, Markers};
        use nif_core_native::legacy_furniture::Fo4Marker;
        const SIT: u32 = 0x4000_0001;
        const SLEEP: u32 = 0x8800_0001;
        let furniture = |id: u32, name: &[u8], model: &[u8], flags: u32, closed: Option<u16>| {
            let mut subs = vec![(b"EDID", name.to_vec()), (b"OBND", vec![0; 12]), (b"MODL", model.to_vec()), (b"MNAM", flags.to_le_bytes().to_vec()), (b"WBDT", vec![0, 0xFF])];
            subs.extend(closed.into_iter().flat_map(|sides| [(b"ENAM", vec![0; 4]), (b"NAM0", [[0; 2], sides.to_le_bytes()].concat())]));
            subs.push((b"FNPR", vec![1, 0, 1, 0]));
            record(b"FURN", id, subs)
        };
        let source = Arc::new(Plugin::from_records("Skyrim.esm", &[], &[
            furniture(0x900, b"Chair\0", b"Furniture\\Chair01.nif\0", SIT, None),
            furniture(0x901, b"ChairAtDesk\0", b"Furniture\\Chair01.nif\0", SIT, Some(1)),
            furniture(0x902, b"TableBench\0", b"Furniture\\TableBench.nif\0", SIT | 2, None),
            furniture(0x903, b"BarStool\0", b"Furniture\\WoodenBarStool.nif\0", SIT, None),
            furniture(0x904, b"BedDouble\0", b"Furniture\\CommonBedDouble01.nif\0", SLEEP | 2, None),
            furniture(0x905, b"Bedroll\0", b"Furniture\\Bedroll\\BedrollGround.nif\0", SLEEP, None),
            furniture(0x906, b"WallLean\0", b"Furniture\\WallLeanMarker.nif\0", 1, None),
            furniture(0x907, b"CounterLean\0", b"Furniture\\CounterLeanMarker.nif\0", SIT, None),
            furniture(0x908, b"SpiderAmbush\0", b"Furniture\\CreatureExit\\FrostSpiderAmbush01.nif\0", 0x8000_0001, None),
            furniture(0x909, b"Pickaxe\0", b"Furniture\\PickaxeWallMarker.nif\0", SIT, None),
            furniture(0x90B, b"Kneeling\0", b"Furniture\\IdleKneeling.nif\0", SIT, None),
            furniture(0x90A, b"Lever\0", b"Furniture\\Clutter\\LeverAnimatingMetal.nif\0", SIT, None),
        ]).unwrap());
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap())]).unwrap();
        let marker = |offset: [f32; 3], degrees: f32, animation: u16, entry: u16| Fo4Marker { offset, heading: degrees.to_radians(), animation, entry, sources: 1 };
        let models: Markers = [
            ("furniture/chair01.nif", vec![marker([1.0, 2.0, 34.0], 0.0, 1, 13)]),
            ("furniture/tablebench.nif", vec![marker([-30.0, -86.0, 34.0], 0.0, 1, 2), marker([-30.0, 86.0, 34.0], 180.0, 1, 2)]),
            ("furniture/woodenbarstool.nif", vec![marker([0.0, 5.0, 50.0], 0.0, 1, 2)]),
            ("furniture/commonbeddouble01.nif", vec![marker([-32.0, -11.0, 37.0], 0.0, 2, 8), marker([32.0, -11.0, 37.0], 0.0, 2, 16)]),
            ("furniture/bedroll/bedrollground.nif", vec![marker([0.0; 3], 180.0, 2, 13)]),
            ("furniture/wallleanmarker.nif", vec![marker([0.0; 3], 0.0, 4, 1)]),
            ("furniture/counterleanmarker.nif", vec![marker([0.0, 0.0, 32.0], 0.0, 1, 2)]),
            ("furniture/creatureexit/frostspiderambush01.nif", vec![marker([0.0; 3], 0.0, 2, 16)]),
            ("furniture/pickaxewallmarker.nif", vec![marker([0.0; 3], 0.0, 1, 2)]),
            ("furniture/idlekneeling.nif", vec![marker([0.0; 3], 0.0, 1, 2)]),
        ].into_iter().map(|(model, markers)| (model.to_string(), markers)).collect();
        world.registries.insert(MARKERS, vec![models]);
        let (out, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let named = |name: &[u8]| out.added.iter().find(|r| r.first(b"EDID") == Some(name)).unwrap();
        let rows = |name: &[u8]| -> Vec<([i32; 3], i32, u8)> {
            let n = |b: &[u8]| f32::from_le_bytes(b.try_into().unwrap());
            named(name).first(b"SNAM").unwrap_or_default().chunks_exact(24)
                .map(|r| ([0, 4, 8].map(|at| n(&r[at..at + 4]).round() as i32), n(&r[12..16]).to_degrees().round() as i32 % 360, r[20])).collect()
        };
        let animation = |name: &[u8]| named(name).first(b"KWDA").map(|k| u32::from_le_bytes(k[..4].try_into().unwrap()));
        let flags = |name: &[u8]| u32::from_le_bytes(named(name).first(b"MNAM").unwrap().try_into().unwrap());

        assert_eq!((animation(b"Chair\0"), rows(b"Chair\0")), (Some(0x03_0BB2), vec![([1, 2, 0], 0, 0xFF)]), "the seat's floor");
        assert_eq!(rows(b"ChairAtDesk\0"), [([1, 2, 0], 0, 0xEE)], "not from the closed front");
        assert_eq!((animation(b"TableBench\0"), rows(b"TableBench\0")), (Some(0x1B_9AF6), vec![([-30, -86, 0], 0, 0xF0), ([-30, 86, 0], 180, 0xF0)]));
        assert_eq!((animation(b"BarStool\0"), rows(b"BarStool\0")), (Some(0x07_4EC7), vec![([0, 5, -4], 0, 0xFF)]));
        assert_eq!((animation(b"BedDouble\0"), rows(b"BedDouble\0")), (Some(0x0B_C262), vec![([-32, -11, 0], 270, 0xE4), ([32, -11, 0], 270, 0xE8)]), "each from the outer side");
        assert_eq!((animation(b"Bedroll\0"), rows(b"Bedroll\0")), (Some(0x03_ADA2), vec![([0, 0, -3], 0, 0xEC)]));
        assert_eq!((animation(b"WallLean\0"), rows(b"WallLean\0"), flags(b"WallLean\0")), (Some(0x02_4831), vec![([0; 3], 0, 0xFF)], SIT));
        assert_eq!((animation(b"CounterLean\0"), rows(b"CounterLean\0")), (Some(0x05_BC4E), vec![([0; 3], 0, 0xFF)]), "its marker is 32 up, the counter is not");
        assert_eq!((animation(b"Kneeling\0"), rows(b"Kneeling\0")), (Some(0x1C_C204), vec![([0; 3], 0, 0xFF)]));
        assert_eq!((flags(b"BedDouble\0"), flags(b"TableBench\0")), (SLEEP | 2, SIT | 2));
        for name in [b"SpiderAmbush\0".as_slice(), b"Pickaxe\0"] {
            assert_eq!((animation(name), rows(name)), (None, vec![]), "no human pose");
        }
        let lever = named(b"Lever\0");
        assert_eq!((lever.sig, lever.first(b"MNAM"), lever.first(b"FNPR")), (*b"ACTI", None, None), "an actor can only activate it");
    }

    /// A CNTO item is a source id even where FO4 owns a CNTO-legal record at that id; the engine items are FO4's.
    #[test]
    fn fnv_fo3_container_items_bind_to_our_records_and_engine_items_to_fo4() {
        for (game, master) in [("fnv", "FalloutNV.esm"), ("fo3", "Fallout3.esm")] {
            let cnto = |id: u32| (b"CNTO", [id.to_le_bytes(), 1u32.to_le_bytes()].concat());
            let source = Arc::new(Plugin::from_records(master, &[], &[
                record(b"MISC", 0x900, vec![(b"EDID", b"ClutterFactoryB15\0".to_vec()), (b"DATA", vec![0; 8])]),
                record(b"MISC", 0x0F, vec![(b"EDID", b"Caps001\0".to_vec()), (b"DATA", vec![0; 8])]),
                record(b"CONT", 0x901, vec![(b"DATA", vec![0; 5]), cnto(0x900), cnto(0x0F)]),
            ]).unwrap());
            let fo4 = Plugin::from_records("Fallout4.esm", &[], &[record(b"STAT", 0x900, vec![]), record(b"MISC", 0x0F, vec![])]).unwrap();
            let config = RunConfig { source_game: game.into(), target_game: "fo4".into(), output_plugin: master.into(), target_localized: false };
            let mut world = World::new(config, source, false, Default::default(), vec![], vec![Arc::new(fo4)]).unwrap();
            let (out, ran) = translate(&mut world, Options::default());
            assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
            let misc = out.added.iter().find(|r| r.sig == *b"MISC" && r.form_id & 0xFF_FFFF == 0x900).expect("our MISC at its preserved id");
            assert!(out.added.iter().all(|r| !(r.sig == *b"MISC" && r.first(b"EDID") == Some(b"Caps001\0".as_slice()))), "{game}: caps are FO4's, no look-alike");
            let container = out.added.iter().find(|r| r.sig == *b"CONT").unwrap();
            let items: Vec<u32> = container.subs.iter().filter(|s| s.sig == *b"CNTO").map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())).collect();
            assert_eq!(items, [misc.form_id, 0x0F], "{game}");
        }
    }

    /// fo3:fo4 on FNV.esm: leveled-list and container entries for the retargeted FO3 weapon and ammo land on the
    /// FNV.esm records; a FO3 record sharing an FNV.esm EditorID outside the table stays FO3's own, and nothing
    /// overrides FNV.esm. A table row FNV.esm lacks (FNV's `Ammo10mm` is Fallout4.esm 01F276) stays in the FO3
    /// merge and vanilla-remaps to the same FO4 record, and a FO3 weapon's ammo follows it.
    #[test]
    fn fo3_references_to_retargeted_records_land_on_fnv_esm() {
        let lvlo = [1u16.to_le_bytes().to_vec(), vec![0, 0], 0xA01u32.to_le_bytes().to_vec(), 1u16.to_le_bytes().to_vec(), vec![0, 0]].concat();
        let cnto = |id: u32| (b"CNTO", [id.to_le_bytes(), 1u32.to_le_bytes()].concat());
        let source = Arc::new(Plugin::from_records("Fallout3.esm", &[], &[
            record(b"MISC", 0x900, vec![(b"EDID", b"SharedName\0".to_vec()), (b"DATA", vec![0; 8])]),
            record(b"MISC", 0x901, vec![(b"EDID", b"FO3Unique\0".to_vec()), (b"DATA", vec![0; 8])]),
            record(b"LVLI", 0x902, vec![(b"EDID", b"Loot\0".to_vec()), (b"LVLD", vec![0]), (b"LVLF", vec![0]), (b"LVLO", lvlo)]),
            record(b"CONT", 0x903, vec![(b"DATA", vec![0; 5]), cnto(0xA00), cnto(0x901), cnto(0x904)]),
            record(b"AMMO", 0x904, vec![(b"EDID", b"Ammo10mm\0".to_vec())]),
            record(b"WEAP", 0x905, vec![(b"EDID", b"WeapFO3Only10mm\0".to_vec()), (b"NAM0", 0x904u32.to_le_bytes().to_vec())]),
        ]).unwrap());
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[
            record(b"MISC", 0x0F, vec![]),
            record(b"AMMO", 0x01F276, vec![(b"EDID", b"Ammo10mm\0".to_vec())]),
        ]).unwrap());
        let fnv = Arc::new(Plugin::from_records("FNV.esm", &["Fallout4.esm"], &[
            record(b"WEAP", 0x01_000900, vec![(b"EDID", b"Weap10mmPistol\0".to_vec())]),
            record(b"AMMO", 0x01_000901, vec![(b"EDID", b"AmmoFNVOnly\0".to_vec())]),
            record(b"MISC", 0x01_000950, vec![(b"EDID", b"SharedName\0".to_vec())]),
        ]).unwrap());
        let config = RunConfig { source_game: "fo3".into(), target_game: "fo4".into(), output_plugin: "FO3.esm".into(), target_localized: false };
        let mut world = World::new(config, source.clone(), false, Default::default(), vec![], vec![fo4, fnv]).unwrap();
        let (fallout3, fnv_name) = (world.names.intern("Fallout3.esm"), world.names.intern("FNV.esm"));
        for (local, fnv_local) in [(0xA00, 0x900), (0xA01, 0x901)] {
            world.mapper.insert(conv_translate::site::FormKey { plugin: fallout3, local }, conv_translate::site::FormKey { plugin: fnv_name, local: fnv_local });
        }
        let options = Options { use_base_game_assets: true, whole_plugin: true, converted_masters: vec!["FNV.esm".into()], ..Options::default() };
        let target = Plugin::from_records("FO3.esm", &["Fallout4.esm", "FNV.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, vec![], Some(source));
        let mut emitter = Emitter::new("fo4", &["Fallout4.esm".into(), "FNV.esm".into()], None);
        let ran = run(&mut world, &options, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
        let out = out.into_output();
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let added = |sig: &[u8; 4], editor_id: &[u8]| out.added.iter().find(|r| r.sig == *sig && r.first(b"EDID") == Some(editor_id));
        assert_eq!(added(b"MISC", b"SharedName\0").map(|r| r.form_id), Some(0x02_000900), "not folded onto FNV.esm by EditorID");
        let unique = added(b"MISC", b"FO3Unique\0").expect("FO3-unique record kept").form_id;
        let list = added(b"LVLI", b"Loot\0").expect("the leveled list");
        assert_eq!(u32::from_le_bytes(list.first(b"LVLO").unwrap()[4..8].try_into().unwrap()), 0x01_000901, "LVLI entry is FNV.esm's ammo");
        let container = out.added.iter().find(|r| r.sig == *b"CONT").unwrap();
        let items: Vec<u32> = container.subs.iter().filter(|s| s.sig == *b"CNTO").map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())).collect();
        assert_eq!(items, [0x01_000900, unique, 0x01F276], "retargeted weapon, FO3 item, FO4 ammo");
        assert!(added(b"AMMO", b"Ammo10mm\0").is_none(), "Ammo10mm is Fallout4.esm's, as in the FNV run");
        assert!(added(b"WEAP", b"WeapFO3Only10mm\0").is_some(), "the FO3 weapon");
        // FO4 WEAP carries its ammo in DNAM, which the weapon phase fills from the source NAM0 through this table.
        let fo4_name = world.names.get("Fallout4.esm").unwrap();
        assert_eq!(
            world.mapper.get(&conv_translate::site::FormKey { plugin: fallout3, local: 0x904 }),
            Some(&conv_translate::site::FormKey { plugin: fo4_name, local: 0x01F276 }),
            "the FO3 weapon's ammo resolves to Fallout4.esm 01F276"
        );
        assert!(out.added.iter().all(|r| r.form_id >> 24 == 2 || r.form_id >> 24 == 0), "no FNV.esm override");
    }

    #[test]
    fn fnv_alternate_textures_do_not_become_material_swaps() {
        let mods = [1u32.to_le_bytes().as_slice(), &4u32.to_le_bytes(), b"Leg", &0x801u32.to_le_bytes(), &0i32.to_le_bytes()].concat();
        let mut world = fnv_world(&[record(b"STAT", 0x800, vec![(b"EDID", b"Rock\0".to_vec()), (b"OBND", vec![0; 12]), (b"MODL", b"rock.nif\0".to_vec()), (b"MODS", mods)])]);
        let (output, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let rock = output.added.iter().find(|record| record.sig == *b"STAT").expect("the STAT");
        assert!(rock.first(b"MODL").is_some() && rock.first(b"MODS").is_none());
    }

    #[test]
    fn fnv_placed_sounds_use_markers() {
        let mut world = fnv_world(&[
            record(b"SOUN", 0x800, vec![(b"EDID", b"Turbine\0".to_vec()), (b"FNAM", b"fx\\turbine.wav\0".to_vec()), (b"SNDD", vec![0; 36])]),
            record(b"REFR", 0x900, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 24])]),
        ]);
        let (output, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let marker = output.added.iter().find(|record| record.sig == *b"SOUN").expect("a SOUN marker");
        let descriptor = output.added.iter().find(|record| record.sig == *b"SNDR").expect("the SNDR");
        assert_eq!(marker.first(b"SDSC"), Some(descriptor.form_id.to_le_bytes().as_slice()));
        let placed = output.added.iter().find(|record| record.sig == *b"REFR").unwrap();
        assert_eq!(placed.first(b"NAME"), Some(marker.form_id.to_le_bytes().as_slice()));
    }

    #[test]
    fn fnv_placed_idle_markers_keep_their_refs_on_fallout4_markers() {
        let mut world = fnv_world(&[
            record(b"IDLM", 0x800, vec![(b"EDID", b"DefaultHumanPatrolIdleMarker\0".to_vec()), (b"OBND", vec![0; 12]), (b"IDLF", vec![0]), (b"IDLC", vec![0])]),
            record(b"REFR", 0x900, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 24])]),
            record(b"REFR", 0x901, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"XLKR", 0x900u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 24])]),
        ]);
        let (output, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        assert!(output.added.iter().all(|record| record.sig != *b"IDLM"), "the FNV IDLM is not emitted");
        let placed: Vec<_> = output.added.iter().filter(|record| record.sig == *b"REFR").collect();
        assert_eq!(placed.len(), 2);
        // Fallout4.esm is master 0: PatrolIdleMarker.
        assert!(placed.iter().all(|r| r.first(b"NAME") == Some(0x00_2CE2u32.to_le_bytes().as_slice())));
        let target = placed.iter().find(|r| r.form_id & 0x00FF_FFFF == 0x900).expect("the linked marker");
        let link = placed.iter().find_map(|r| r.first(b"XLKR")).expect("the XLKR");
        assert_eq!(&link[link.len() - 4..], target.form_id.to_le_bytes().as_slice());
    }

    /// VCG01PlayerSection0's shape: the package and the marker play the retargeted idle, and nothing else on their lists.
    #[test]
    fn fnv_packages_and_markers_play_their_converted_human_idles() {
        use conv_rules_legacy::translate::{idles::{HUMAN_IDLE_BEHAVIOR, HUMAN_IDLE_EVENT, IdleBinding}, lane_c::Admission};
        let idle = |local, eid: &[u8]| record(b"IDLE", local, vec![(b"EDID", eid.to_vec()), (b"MODL", b"Characters\\_Male\\IdleAnims\\A.kf\0".to_vec()), (b"ANAM", vec![0; 8]), (b"DATA", vec![0x47, 1, 2, 0xCD, 0, 0, 0, 0x0E])]);
        let list = || vec![(b"IDLF", vec![1]), (b"IDLC", vec![2, 0, 0, 0]), (b"IDLT", 5f32.to_le_bytes().to_vec()), (b"IDLA", [0x700u32, 0x701].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>())];
        let mut marker = vec![(b"EDID", b"WakeMarker\0".to_vec()), (b"OBND", vec![0; 12])];
        marker.extend(list());
        let mut pack = vec![(b"EDID", b"WakePackage\0".to_vec()), (b"PKDT", vec![0, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]), (b"PLDT", [vec![2, 0, 0, 0], vec![0; 8]].concat()), (b"PSDT", vec![0xFF, 0xFF, 0, 0xFF, 0, 0, 0, 0])];
        pack.extend(list());
        let mut world = fnv_world(&[
            idle(0x700, b"Wake\0"),
            idle(0x701, b"Unconverted\0"),
            record(b"IDLM", 0x800, marker),
            record(b"ANIO", 0x820, vec![(b"EDID", b"aoPaper\0".to_vec()), (b"MODL", b"AnimObjects\\aoPaper.NIF\0".to_vec()), (b"DATA", 0x700u32.to_le_bytes().to_vec())]),
            record(b"PACK", 0x810, pack),
            record(b"REFR", 0x900, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 24])]),
        ]);
        let key = |local| world.source_key(local).unwrap();
        let admission = |local, sig, legacy_idle| Admission { key: key(local), sig, owner_family_ids: vec!["human".into()], legacy_idle };
        let binding = IdleBinding { source_kf: r"Characters\_Male\IdleAnims\A.kf".into(), previous: None, behavior_path: HUMAN_IDLE_BEHAVIOR.into(), event: HUMAN_IDLE_EVENT.into(), dynamic_clip: Some("Actors\\Character\\Animations\\FalloutNV\\A.hkx".into()), on_command: false };
        let admissions = vec![admission(0x700, *b"IDLE", Some(binding)), admission(0x800, *b"IDLM", None), admission(0x820, *b"ANIO", None)];
        let (output, ran) = translate(&mut world, Options { whole_plugin: true, legacy_creatures: Some(LegacyCreaturePlan { admissions, ..Default::default() }), ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let find = |sig: &[u8; 4]| {
            let found: Vec<_> = output.added.iter().filter(|r| r.sig == *sig).collect();
            assert_eq!(found.len(), 1, "{}", String::from_utf8_lossy(sig));
            found[0]
        };
        let (idle, marker) = (find(b"IDLE"), find(b"IDLM"));
        assert!(idle.first(b"GNAM").is_some());
        let held = find(b"ANIO");
        assert_eq!((held.first(b"EDID"), held.first(b"BNAM"), held.first(b"DATA")), (Some(b"aoPaper\0".as_slice()), Some(b"AnimObjUnequip\0".as_slice()), None));
        for list in [marker, find(b"PACK")] {
            assert_eq!([list.first(b"IDLF"), list.first(b"IDLC"), list.first(b"IDLT"), list.first(b"IDLA")], [Some([9].as_slice()), Some([1].as_slice()), Some(5f32.to_le_bytes().as_slice()), Some(idle.form_id.to_le_bytes().as_slice())]);
        }
        assert_eq!(find(b"REFR").first(b"NAME"), Some(marker.form_id.to_le_bytes().as_slice()));
    }

    #[test]
    fn skyrim_marker_listing_a_human_idle_converts_with_it() {
        use conv_rules_skyrim::translate::{creatures::Plan, human_idles::HumanIdle};
        let source = Arc::new(Plugin::from_records("Skyrim.esm", &[], &[
            record(b"IDLE", 0x700, vec![(b"EDID", b"IdleWarmHands\0".to_vec()), (b"DNAM", b"Actors\\Character\\Behaviors\\0_Master.hkx\0".to_vec()), (b"ENAM", b"IdleWarmHands\0".to_vec()), (b"ANAM", [0x7FFu32, 0].iter().flat_map(|v| v.to_le_bytes()).collect()), (b"DATA", vec![0, 0, 0, 0, 0, 0])]),
            record(b"ANIO", 0x780, vec![(b"EDID", b"AnimObjectHoe\0".to_vec()), (b"MODL", b"AnimObjects\\AnimObjectHoe.nif\0".to_vec()), (b"BNAM", b"AnimObjectUnequip\0".to_vec())]),
            record(b"IDLM", 0x800, vec![(b"EDID", b"WarmHandsMarker\0".to_vec()), (b"OBND", vec![0; 12]), (b"IDLF", vec![1]), (b"IDLC", vec![1]), (b"IDLT", 5f32.to_le_bytes().to_vec()), (b"IDLA", 0x700u32.to_le_bytes().to_vec())]),
            record(b"PACK", 0xA00, vec![(b"EDID", b"WarmHandsPackage\0".to_vec()), (b"PKDT", vec![0; 12]), (b"IDLF", vec![8]), (b"IDLC", vec![1]), (b"IDLT", vec![0; 4]), (b"IDLA", 0x700u32.to_le_bytes().to_vec()), (b"POBA", vec![]), (b"INAM", vec![0; 4]), (b"PDTO", vec![0; 8]), (b"POEA", vec![]), (b"INAM", vec![0; 4]), (b"PDTO", vec![0; 8]), (b"POCA", vec![]), (b"INAM", vec![0; 4]), (b"PDTO", vec![0; 8])]),
            record(b"REFR", 0x900, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 24])]),
        ]).unwrap());
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![]).unwrap();
        world.masters.push(Arc::new(Plugin::from_records("Fallout4.esm", &[], &[record(b"ANIO", 0x3931, vec![(b"EDID", b"AnimObjectHoe\0".to_vec())]), record(b"IDLE", 0xE9855, vec![(b"EDID", b"IdleStop\0".to_vec())])]).unwrap()));
        let idle = world.source_key(0x700).unwrap();
        let clip = "Actors\\Character\\Animations\\Skyrim\\WarmHands.hkx";
        let plan = Plan { human_idles: [(idle, HumanIdle { clip: clip.into(), event: "dyn_ActivationLoop".into() })].into_iter().collect(), held_objects: [(world.source_key(0x780).unwrap(), "AnimObjectHoeskyrimse".to_string())].into_iter().collect(), ..Plan::default() };
        let (output, ran) = translate(&mut world, Options { whole_plugin: true, skyrim_creatures: Some(plan), ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let find = |sig: &[u8; 4]| output.added.iter().find(|r| r.sig == *sig).unwrap_or_else(|| panic!("{}", String::from_utf8_lossy(sig)));
        let (idle, marker) = (find(b"IDLE"), find(b"IDLM"));
        let text = |sig| conv_translate::default::zstring(idle.first(sig).unwrap());
        assert_eq!([text(b"DNAM"), text(b"ENAM"), text(b"GNAM")], ["Actors\\Character\\Behaviors\\RaiderRootBehavior.hkx", "dyn_ActivationLoop", clip]);
        assert_eq!((idle.first(b"ANAM"), idle.first(b"DATA")), (Some([0; 8].as_slice()), Some([0, 0, 1, 0, 0, 0].as_slice())));
        let held = find(b"ANIO");
        assert_eq!((held.first(b"EDID"), held.first(b"BNAM")), (Some(b"AnimObjectHoeskyrimse\0".as_slice()), Some(b"AnimObjUnequip\0".as_slice())), "its own record, not FO4's hoe");
        assert_eq!(marker.first(b"IDLA"), Some(idle.form_id.to_le_bytes().as_slice()));
        assert_eq!((marker.first(b"IDLF"), marker.first(b"IDLC")), (Some([1].as_slice()), Some([1].as_slice())));
        assert_eq!(find(b"REFR").first(b"NAME"), Some(marker.form_id.to_le_bytes().as_slice()));
        let on_package_event: Vec<u32> = find(b"PACK").subs.iter().filter(|s| s.sig == *b"INAM").map(|s| u32::from_le_bytes(s.data.as_slice().try_into().unwrap())).collect();
        assert_eq!(on_package_event, [0, 0xE9855, 0xE9855], "the loop stops when the package ends or changes");
    }

    /// FO3 `FEVSubject`: a CREA with a lone skinned mesh (no skeleton, no template) has no FO4 actor, so its ACRE is
    /// placed as a static; an ACHR on an unwritten reserved base would be deleted by the save gate.
    #[test]
    fn fnv_static_model_creature_is_placed_as_a_static() {
        let mut world = fnv_world(&[
            record(b"CREA", 0x800, vec![(b"EDID", b"FEVSubject\0".to_vec()), (b"OBND", vec![1; 12]), (b"MODL", b"Creatures\\FailedFEVSubject\\FailedFEVSubject.NIF\0".to_vec())]),
            record(b"ACRE", 0x801, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"XRGD", vec![0; 28]), (b"DATA", vec![0; 24])]),
        ]);
        let source = world.source_key(0x800).unwrap();
        let (out, ran) = translate(&mut world, Options { legacy_creatures: Some(LegacyCreaturePlan {
            primary: vec![source], expected_candidates: 1, ..Default::default()
        }), ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let stat = out.added.iter().find(|r| r.sig == *b"STAT").expect("a STAT for the static-model creature");
        assert_eq!(conv_translate::default::zstring(stat.first(b"MODL").unwrap()), "Creatures\\FailedFEVSubject\\FailedFEVSubject.NIF");
        assert_eq!(stat.first(b"OBND"), Some([1u8; 12].as_slice()));
        assert!(out.added.iter().all(|r| r.sig != *b"ACHR"));
        let placed = out.added.iter().find(|r| r.sig == *b"REFR").expect("the placed static");
        assert_eq!(placed.first(b"NAME"), Some(stat.form_id.to_le_bytes().as_slice()));
        assert!(placed.first(b"XRGD").is_none());
    }

    /// FO3 `DemoDeadAnt1`: FO4 only sees a corpse through the reference's own Starts Dead bit, and the header mask must keep it.
    #[test]
    fn fnv_placed_starts_dead_creature_writes_the_reference_flag() {
        let mut world = fnv_world(&[
            Rec { flags: 0x0008_0000, ..record(b"CREA", 0x800, vec![(b"EDID", b"DemoDeadAnt1\0".to_vec()), (b"MODL", b"creatures/nvgiantrat/skeleton.nif\0".to_vec())]) },
            // A legacy corpse is a posed placement: its own ragdoll rows on a flagged base.
            record(b"ACRE", 0x801, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"XRGD", vec![0; 28]), (b"DATA", vec![0; 24])]),
        ]);
        let source = world.source_key(0x800).unwrap();
        let (out, ran) = translate(&mut world, Options { legacy_creatures: Some(LegacyCreaturePlan {
            primary: vec![source], expected_candidates: 1, ..Default::default()
        }), ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let placed = out.added.iter().find(|r| r.sig == *b"ACHR").expect("the placed creature");
        assert_eq!(placed.flags & 0x200, 0x200, "flags {:08X}", placed.flags);
    }

    fn oblivion_world(records: &[Rec]) -> World {
        let source = Arc::new(Plugin::from_records("Oblivion.esm", &[], records).unwrap());
        World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "ImperialCity.esm".into(), target_localized: false }, source, false, Default::default(), vec![], vec![]).unwrap()
    }

    /// FO4 has a `Hoe` of its own: the run would rename the anim object after a clip named it.
    #[test]
    fn oblivion_anim_objects_ship_under_the_name_their_clips_load() {
        use conv_rules_legacy::translate::{idles::held_object_name, lane_c::Admission};
        let object = |local, eid: &[u8]| record(b"ANIO", local, vec![(b"EDID", eid.to_vec()), (b"MODL", b"IdleObjects\\Hoe01.NIF\0".to_vec()), (b"MODB", vec![0; 4]), (b"DATA", 0x700u32.to_le_bytes().to_vec())]);
        let mut world = oblivion_world(&[object(0x820, b"Hoe\0"), object(0x821, b"Unconverted\0")]);
        world.masters.push(Arc::new(Plugin::from_records("Fallout4.esm", &[], &[record(b"MISC", 0x900, vec![(b"EDID", b"Hoe\0".to_vec())])]).unwrap()));
        let admissions = vec![Admission { key: world.source_key(0x820).unwrap(), sig: *b"ANIO", owner_family_ids: vec!["human".into()], legacy_idle: None }];
        let (output, ran) = translate(&mut world, Options { whole_plugin: true, legacy_creatures: Some(LegacyCreaturePlan { admissions, ..Default::default() }), ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let objects: Vec<_> = output.added.iter().filter(|r| r.sig == *b"ANIO").collect();
        assert_eq!(objects.len(), 1, "the other's idle has no clip");
        let text = |sig| conv_translate::default::zstring(objects[0].first(sig).unwrap());
        assert_eq!([text(b"EDID"), text(b"MODL"), text(b"BNAM")], [held_object_name("Hoe", "oblivion"), r"IdleObjects\Hoe01.NIF".into(), "AnimObjUnequip".into()]);
        assert!(objects[0].first(b"DATA").is_none());
    }

    #[test]
    fn oblivion_creatures_do_not_admit_unconverted_magic_dependencies() {
        use conv_rules_legacy::translate::creatures::plan;
        let world = oblivion_world(&[
            record(b"CREA", 0x800, vec![(b"EDID", b"SpellCreature\0".to_vec()), (b"MODL", b"creatures/rat/skeleton.nif\0".to_vec()), (b"SPLO", 0x801u32.to_le_bytes().to_vec()), (b"SPLO", 0x802u32.to_le_bytes().to_vec())]),
            record(b"SPEL", 0x801, vec![(b"EDID", b"SourceSpell\0".to_vec())]),
            record(b"LVSP", 0x802, vec![(b"EDID", b"SourceDiseaseList\0".to_vec())]),
        ]);
        let records = plan::source_records(&world).unwrap();
        let planned = plan::plan(&world, &records, &Default::default(), None).unwrap();
        assert_eq!(planned.registry.ready_candidates, 1);
        assert!(planned.admissions.iter().all(|entry| entry.sig != *b"SPEL"));
        assert!(planned.registry.records.iter().any(|record| record.signature == "SPEL"
            && record.degradations.iter().any(|receipt| receipt.code == "oblivion_creature_spells_omitted")));
        assert!(planned.registry.records.iter().any(|record| record.signature == "LVSP"
            && record.degradations.iter().any(|receipt| receipt.code == "oblivion_creature_spells_omitted")));
        let malformed = oblivion_world(&[record(b"CREA", 0x800, vec![(b"SPLO", vec![1, 2])])]);
        assert!(plan::source_records(&malformed).is_err());
    }

    #[test]
    fn oblivion_deferred_creature_scripts_keep_the_reserved_npc_attachment() {
        use conv_rules_legacy::translate::{creatures::plan, lane_c::FnvScriLink};
        let mut world = oblivion_world(&[
            record(b"CREA", 0x800, vec![(b"EDID", b"ScriptedRat\0".to_vec()), (b"SCRI", 0x801u32.to_le_bytes().to_vec())]),
            record(b"SCPT", 0x801, vec![(b"EDID", b"RatScript\0".to_vec()), (b"SCTX", b"scn RatScript\0".to_vec())]),
        ]);
        let plan = plan::plan(&world, &plan::source_records(&world).unwrap(), &Default::default(), None).unwrap();
        assert!(plan.admissions.iter().any(|entry| entry.sig == *b"SCPT"));
        let (_, ran) = translate(&mut world, Options { whole_plugin: true, legacy_creatures: Some(LegacyCreaturePlan {
            admissions: plan.admissions, primary: plan.primary, ancillary: plan.ancillary, expected_candidates: 1,
        }), ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0);
        let target = ran.legacy_reservations.as_ref().unwrap().0[0].target;
        let links: Vec<_> = ran.report.reports.iter().filter_map(|report| report.downcast_ref::<FnvScriLink>()).collect();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target_form_key, format!("{:06X}:ImperialCity.esm", target.local));
        assert_eq!(links[0].source_scpt_form_key, "000801:Oblivion.esm");
    }

    #[test]
    fn oblivion_script_properties_do_not_admit_unconverted_inventory() {
        use conv_rules_legacy::translate::creatures::plan;
        let creature = |fields| record(b"CREA", 0x800, fields);
        let records = |creature| vec![creature,
            record(b"SCPT", 0x801, vec![(b"EDID", b"CreatureScript\0".to_vec()), (b"SCRO", 0x802u32.to_le_bytes().to_vec())]),
            record(b"ALCH", 0x802, vec![(b"EDID", b"Potion\0".to_vec())])];
        let world = oblivion_world(&records(creature(vec![(b"SCRI", 0x801u32.to_le_bytes().to_vec())])));
        let planned = plan::plan(&world, &plan::source_records(&world).unwrap(), &Default::default(), None).unwrap();
        assert_eq!(planned.registry.ready_candidates, 1);
        assert!(planned.admissions.iter().all(|entry| entry.sig != *b"ALCH"));
        let disabled = plan::plan(&world, &plan::source_records(&world).unwrap(), &["SCPT".into()].into_iter().collect(), None).unwrap();
        assert_eq!(disabled.registry.blocked_candidates, 1);
        assert!(disabled.admissions.iter().all(|entry| entry.sig != *b"SCPT"));
        let world = oblivion_world(&records(creature(vec![(b"CNTO", [0x802u32.to_le_bytes(), 1u32.to_le_bytes()].concat())])));
        let planned = plan::plan(&world, &plan::source_records(&world).unwrap(), &Default::default(), None).unwrap();
        assert_eq!(planned.registry.blocked_candidates, 1);
    }

    #[test]
    fn oblivion_creature_dependencies_and_placements_keep_reserved_actor_links() {
        let mut world = oblivion_world(&[
            record(b"CREA", 0x800, vec![(b"EDID", b"Rat\0".to_vec()), (b"MODL", b"creatures/rat/skeleton.nif\0".to_vec())]),
            record(b"ACRE", 0x801, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 24])]),
            record(b"FACT", 0x802, vec![(b"EDID", b"CreatureFaction\0".to_vec()), (b"DATA", vec![4])]),
            record(b"FACT", 0x803, vec![(b"EDID", b"EnemyFaction\0".to_vec()), (b"DATA", vec![0]), (b"XNAM", [0x802u32.to_le_bytes(), (-100i32).to_le_bytes()].concat())]),
            record(b"LVLC", 0x804, vec![(b"EDID", b"RatList\0".to_vec()), (b"LVLD", vec![0]), (b"LVLF", vec![0]), (b"LVLO", [1u32.to_le_bytes(), 0x800u32.to_le_bytes()].concat())]),
        ]);
        let source = world.source_key(0x800).unwrap();
        let (out, ran) = translate(&mut world, Options { legacy_creatures: Some(LegacyCreaturePlan {
            primary: vec![source], expected_candidates: 1, ..Default::default()
        }), ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let target = ran.legacy_reservations.as_ref().unwrap().0[0].target.local;
        let actor = out.added.iter().find(|record| record.sig == *b"ACHR").unwrap();
        assert_eq!(u32::from_le_bytes(actor.first(b"NAME").unwrap().try_into().unwrap()) & 0xffffff, target);
        let list = out.added.iter().find(|record| record.sig == *b"LVLN").unwrap_or_else(|| panic!("Missing LVLN: {:?}; records: {:?}", ran.report.warnings, out.added.iter().map(|r| (r.sig, r.form_id)).collect::<Vec<_>>()));
        let entry = list.first(b"LVLO").unwrap();
        assert_eq!(entry.len(), 12);
        assert_eq!(u32::from_le_bytes(entry[4..8].try_into().unwrap()) & 0xffffff, target);
        assert_eq!(u16::from_le_bytes(entry[8..10].try_into().unwrap()), 1);
        let reaction = out.added.iter().find_map(|record| record.first(b"XNAM")).unwrap();
        assert_eq!(reaction.len(), 12);
        assert_eq!(i32::from_le_bytes(reaction[4..8].try_into().unwrap()), -100);
        assert_eq!(&reaction[8..], &[1, 0, 0, 0], "an enemy in combat");
    }

    #[test]
    /// FNV_FO3 writes FalloutNV.esm over a source of that name, so a reserved creature id that is also a
    /// source local (the merged CELL 000D8C) reads as that source record's to a later sweep.
    fn fnv_creature_reservations_stay_above_every_source_local() {
        let lvlo = |target: u32| [1u16.to_le_bytes().to_vec(), vec![0, 0], target.to_le_bytes().to_vec(), 1u16.to_le_bytes().to_vec(), vec![0, 0]].concat();
        let mut world = fnv_world(&[
            // A source local below 0x800, as FalloutNV.esm's engine records are: generated ids go above the source.
            record(b"GLOB", 0x10, vec![(b"EDID", b"GameHour\0".to_vec()), (b"FNAM", b"f".to_vec()), (b"FLTV", 0f32.to_le_bytes().to_vec())]),
            record(b"MISC", 0x800, vec![(b"EDID", b"Clutter\0".to_vec())]),
            record(b"CREA", 0x900, vec![(b"EDID", b"Rat\0".to_vec()), (b"MODL", b"creatures/nvgiantrat/skeleton.nif\0".to_vec())]),
            record(b"LVLC", 0x904, vec![(b"EDID", b"RatList\0".to_vec()), (b"LVLD", vec![0]), (b"LVLF", vec![1]), (b"LVLO", lvlo(0x900))]),
        ]);
        let source = world.source_key(0x900).unwrap();
        let (out, ran) = translate(&mut world, Options { legacy_creatures: Some(LegacyCreaturePlan {
            primary: vec![source], expected_candidates: 1, ..Default::default()
        }), ..Options::default() });
        let target = ran.legacy_reservations.as_ref().unwrap().0[0].target.local;
        assert!(target > 0x904, "reservation {target:06X} collides with the source id space");
        let list = out.added.iter().find(|record| record.sig == *b"LVLN").unwrap();
        let entry = list.first(b"LVLO").unwrap();
        assert_eq!(u32::from_le_bytes(entry[4..8].try_into().unwrap()) & 0xffffff, target);
    }

    #[test]
    fn fnv_adults_pay_xp_when_killed_and_children_do_not() {
        let mut acbs = vec![0u8; 24];
        acbs[8..10].copy_from_slice(&9u16.to_le_bytes());
        let person = |id: u32, name: &[u8], race: u32| {
            record(b"NPC_", id, vec![(b"EDID", name.to_vec()), (b"ACBS", acbs.clone()), (b"RNAM", race.to_le_bytes().to_vec()), (b"AIDT", vec![0; 20])])
        };
        let mut world = fnv_world(&[
            record(b"RACE", 0x900, vec![(b"EDID", b"Caucasian\0".to_vec())]),
            record(b"RACE", 0x901, vec![(b"EDID", b"CaucasianChild\0".to_vec())]),
            person(0x902, b"Raider\0", 0x900),
            person(0x903, b"Kid\0", 0x901),
        ]);
        let race = |id, name: &[u8]| record(b"RACE", id, vec![(b"EDID", name.to_vec())]);
        world.masters[0] = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[race(0x01_3746, b"HumanRace\0"), race(0x11_D83F, b"HumanChildRace\0")]).unwrap());
        let (out, _) = translate(&mut world, Options::default());
        let xp_offset = |name: &[u8]| {
            let npc = out.added.iter().find(|r| r.sig == *b"NPC_" && r.first(b"EDID") == Some(name)).unwrap();
            i16::from_le_bytes(npc.first(b"ACBS").unwrap()[4..6].try_into().unwrap())
        };
        assert_eq!((xp_offset(b"Raider\0"), xp_offset(b"Kid\0")), (15, 0));
    }

    #[test]
    /// A modelless FO3/FNV CREA with a TPLT is a template proxy: FO4 must keep Use Traits (as
    /// MS15SupermutantBigGun) or `Actor::InitItemImpl` dereferences a null race, and its RNAM is non-null
    /// (the giant rat has no audited donor, so the HumanRace fallback).
    fn fnv_template_proxy_creature_keeps_its_template_flags() {
        let lvlo = |target: u32| [1u16.to_le_bytes().to_vec(), vec![0, 0], target.to_le_bytes().to_vec(), 1u16.to_le_bytes().to_vec(), vec![0, 0]].concat();
        let mut acbs = vec![0u8; 24];
        acbs[8..10].copy_from_slice(&1u16.to_le_bytes());
        acbs[20..22].copy_from_slice(&35u16.to_le_bytes());
        acbs[22..24].copy_from_slice(&0x015Bu16.to_le_bytes());
        let mut world = fnv_world(&[
            record(b"CREA", 0x900, vec![(b"EDID", b"Rat\0".to_vec()), (b"MODL", b"creatures/nvgiantrat/skeleton.nif\0".to_vec())]),
            record(b"LVLC", 0x904, vec![(b"EDID", b"RatList\0".to_vec()), (b"LVLD", vec![0]), (b"LVLF", vec![1]), (b"LVLO", lvlo(0x900))]),
            record(b"CREA", 0x905, vec![(b"EDID", b"RatProxy\0".to_vec()), (b"ACBS", acbs), (b"TPLT", 0x904u32.to_le_bytes().to_vec())]),
        ]);
        world.masters[0] = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[record(b"RACE", 0x01_3746, vec![(b"EDID", b"HumanRace\0".to_vec())])]).unwrap());
        let rat = world.source_key(0x900).unwrap();
        let proxy = world.source_key(0x905).unwrap();
        let (out, ran) = translate(&mut world, Options { legacy_creatures: Some(LegacyCreaturePlan {
            primary: vec![rat, proxy], expected_candidates: 2, ..Default::default()
        }), ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let npc = out.added.iter().find(|r| r.sig == *b"NPC_" && r.first(b"EDID") == Some(b"RatProxy\0".as_slice())).expect("the proxy NPC_");
        assert_eq!(npc.first(b"RNAM").map(|d| u32::from_le_bytes(d.try_into().unwrap()) & 0xFF_FFFF), Some(0x01_3746));
        let acbs = npc.first(b"ACBS").unwrap();
        assert_eq!(u16::from_le_bytes(acbs[14..16].try_into().unwrap()), 0x015B);
    }

    #[test]
    fn oblivion_magic_items_use_generated_effects_and_fill_the_runtime_catalog() {
        let le = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let mut mgef = le(&[0x10_0002, 2f32.to_bits(), 0, 5, u32::MAX]);
        mgef.resize(64, 0);
        let effect = || vec![(b"EFID", b"FOAT".to_vec()), (b"EFIT", [b"FOAT".to_vec(), le(&[10, 0, 60, 0, 1])].concat())];
        let mut spell = vec![(b"EDID", b"StandardFortifyIntelligence\0".to_vec()), (b"FULL", b"Fortify Wits\0".to_vec()), (b"SPIT", [vec![0, 0, 0, 0], le(&[40, 1, 0])].concat())];
        spell.extend(effect());
        let mut root = vec![(b"EDID", b"Root\0".to_vec()), (b"DATA", 0.1f32.to_le_bytes().to_vec()), (b"ENIT", [le(&[5]), vec![0, 0, 0, 0]].concat())];
        root.extend(effect());
        let mut world = oblivion_world(&[
            // The skills' plugin gets the B21_OB_* actor values the attribute effect binds.
            record(b"SKIL", 0x3D, vec![(b"EDID", b"SkillArmorer\0".to_vec())]),
            record(b"MGEF", 0x10, vec![(b"EDID", b"FOAT\0".to_vec()), (b"FULL", b"Fortify Attribute\0".to_vec()), (b"DATA", mgef)]),
            record(b"SPEL", 0x800, spell),
            record(b"INGR", 0x801, root),
            record(b"SLGM", 0x802, vec![(b"EDID", b"SoulGemPetty\0".to_vec()), (b"DATA", le(&[25, 0.5f32.to_bits()])), (b"SOUL", vec![0]), (b"SLCP", vec![1])]),
        ]);
        let (out, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let eid = |r: &Rec| r.subs.iter().find(|s| s.sig == *b"EDID").map(|s| String::from_utf8_lossy(&s.data).trim_end_matches('\0').to_string()).unwrap_or_default();
        let effect = out.added.iter().find(|r| eid(r) == "B21_OB_FOAT_Intelligence_FS").expect("generated effect");
        let data = &effect.subs.iter().find(|s| s.sig == *b"DATA").unwrap().data;
        assert_eq!((data.len(), u32::from_le_bytes(data[64..68].try_into().unwrap())), (152, 34));
        let spell = out.added.iter().find(|r| r.sig == *b"SPEL").unwrap();
        assert_eq!(spell.subs.iter().find(|s| s.sig == *b"EFID").unwrap().data, effect.form_id.to_le_bytes());
        assert!(out.added.iter().any(|r| r.sig == *b"MISC" && eid(r) == "SoulGemPetty"));
        let catalog: serde_json::Value = serde_json::from_slice(&conv_rules_legacy::translate::oblivion::magic::catalog_json(&world).unwrap().unwrap()).unwrap();
        assert_eq!(catalog["spells"][0]["cost"], 40);
        assert_eq!(catalog["spells"][0]["level"], 1);
        assert_eq!(catalog["soul_gems"][0]["capacity"], 1);
        let mgef_key = format!("{:06X}:ImperialCity.esm", effect.form_id & 0x00ff_ffff);
        assert_eq!(catalog["ingredients"][0]["effects"][0], serde_json::Value::String(mgef_key));
        assert_eq!(catalog["effects"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn oblivion_enchanted_items_scrolls_and_skill_books_keep_their_magic() {
        let le = |v: &[u32]| v.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let text = |s: &str| [s.as_bytes(), &[0]].concat();
        let mut mgef = le(&[0x10_0002, 2f32.to_bits(), 0, 5, u32::MAX]);
        mgef.resize(64, 0);
        let ench = |id, name: &str, kind, ranges: &[u32]| {
            let mut fields = vec![(b"EDID", text(name)), (b"ENIT", le(&[kind, 800, 20, 0]))];
            for range in ranges { fields.extend([(b"EFID", b"FOAT".to_vec()), (b"EFIT", [b"FOAT".to_vec(), le(&[10, 0, 60, *range, 1])].concat())]); }
            record(b"ENCH", id, fields)
        };
        let weapon = |kind: u8| {
            let mut data = vec![0u8; 30];
            data[0] = kind;
            data[4..8].copy_from_slice(&1f32.to_le_bytes());
            data
        };
        let book = |id, name: &str, skill: u8, ench: u32| record(b"BOOK", id, vec![(b"EDID", text(name)), (b"FULL", text(name)), (b"MODL", text("Clutter\\Scroll.NIF")), (b"DESC", text("")),
            (b"ENAM", le(&[ench])), (b"DATA", [vec![u8::from(ench != 0), skill], le(&[40, 0.1f32.to_bits()])].concat())]);
        let item = |sig, id, name: &str, ench: u32, extra: Vec<(&'static [u8; 4], Vec<u8>)>| {
            record(sig, id, [vec![(b"EDID", text(name)), (b"FULL", text(name)), (b"MODL", text("Weapons\\Item.NIF")), (b"ENAM", le(&[ench])), (b"ANAM", vec![0x20, 3])], extra].concat())
        };
        let mut world = oblivion_world(&[
            record(b"SKIL", 0x3D, vec![(b"EDID", text("SkillArmorer"))]),
            record(b"MGEF", 0x10, vec![(b"EDID", text("FOAT")), (b"FULL", text("Fortify Attribute")), (b"DATA", mgef)]),
            ench(0x900, "Strike", 2, &[1]), ench(0x901, "Cast", 1, &[2]), ench(0x902, "Worn", 3, &[0]), ench(0x903, "Reader", 0, &[2, 0]), ench(0x904, "Target", 0, &[2]),
            item(b"WEAP", 0x801, "Sword", 0x900, vec![(b"DATA", weapon(0))]), item(b"WEAP", 0x802, "Bow", 0x900, vec![(b"DATA", weapon(5))]), item(b"WEAP", 0x803, "Staff", 0x901, vec![(b"DATA", weapon(4))]),
            item(b"ARMO", 0x804, "Helmet", 0x902, vec![(b"BMDT", le(&[1])), (b"DATA", vec![0; 14])]), item(b"CLOT", 0x805, "Ring", 0x902, vec![(b"BMDT", le(&[0x40])), (b"DATA", vec![0; 8])]),
            item(b"AMMO", 0x809, "FlareArrow", 0x900, vec![(b"DATA", [1f32.to_le_bytes().to_vec(), vec![0; 12], vec![8, 0]].concat())]),
            book(0x806, "ReaderScroll", 0xFF, 0x903), book(0x807, "TargetScroll", 0xFF, 0x904), book(0x808, "SkillBook", 0, 0),
        ]);
        let (out, ran) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let read = |local: u32| out.added.iter().find(|r| r.form_id & 0xFF_FFFF == local).unwrap();
        for (item, sig, ench) in [(0x801, b"WEAP", 0x900), (0x802, b"WEAP", 0x900), (0x803, b"WEAP", 0x901), (0x804, b"ARMO", 0x902), (0x805, b"ARMO", 0x902)] {
            let item = read(item);
            assert_eq!((item.sig, item.first(b"EITM")), (*sig, Some(read(ench).form_id.to_le_bytes().as_slice())));
            assert!([b"ENAM", b"ANAM", b"EAMT"].iter().all(|sig| item.first(sig).is_none()));
        }
        assert_eq!(read(0x900).first(b"ENIT").unwrap()[..24], le(&[0, 1, 1, 0, 1, 6]), "a strike the weapon pays no charge for");
        let by_edid = |name: &str| out.added.iter().find(|r| r.first(b"EDID") == Some(text(name).as_slice())).unwrap();
        let (flight, explosion) = (by_edid("FlareArrowProjectile").first(b"DNAM").unwrap(), by_edid("FlareArrowExplosion"));
        assert_eq!((flight[0], &flight[32..36]), (0xC2, explosion.form_id.to_le_bytes().as_slice()), "the arrow explodes on what it strikes");
        assert_eq!((explosion.sig, explosion.first(b"EITM"), explosion.first(b"DATA").unwrap().len()), (*b"EXPL", Some(read(0x900).form_id.to_le_bytes().as_slice()), 84));
        let effect = |local: u32| read(local).subs.iter().filter(|s| s.sig == *b"EFID").map(|s| s.data.clone()).collect::<Vec<_>>();
        let reader = read(0x806);
        assert_eq!((reader.sig, reader.first(b"DATA"), &reader.first(b"ENIT").unwrap()[..8]), (*b"ALCH", Some(0.1f32.to_le_bytes().as_slice()), le(&[40, 1]).as_slice()));
        assert_eq!(effect(0x806), effect(0x903)[1..], "only what the reader casts on themself");
        assert_eq!(read(0x807).sig, *b"BOOK");
        let armorer = out.added.iter().find(|r| r.first(b"EDID") == Some(b"B21_OB_Armorer\0")).unwrap();
        assert_eq!(read(0x808).first(b"DNAM").unwrap()[..5], [&[1][..], &armorer.form_id.to_le_bytes()].concat());
    }

    #[test]
    fn oblivion_shared_worn_and_ground_models_have_distinct_outputs() {
        let mut world = oblivion_world(&[record(b"CLOT", 0x800, vec![
            (b"EDID", b"SilverRing\0".to_vec()), (b"BMDT", 64u32.to_le_bytes().to_vec()),
            (b"DATA", [10u32.to_le_bytes(), 1f32.to_le_bytes()].concat()),
            (b"MODL", b"Clothes/Ring/RingSilver.nif\0".to_vec()),
            (b"MOD2", b"clothes\\ring\\ringsilver.NIF\0".to_vec()),
        ]), record(b"CREA", 0x801, vec![(b"CNTO", [0x800u32.to_le_bytes(), 1u32.to_le_bytes()].concat())])]);
        use conv_rules_legacy::translate::creatures::plan;
        let planned = plan::plan(&world, &plan::source_records(&world).unwrap(), &Default::default(), None).unwrap();
        assert_eq!(planned.registry.ready_candidates, 1);
        assert!(planned.admissions.iter().any(|entry| entry.sig == *b"CLOT"));
        let (out, ran) = translate(&mut world, Options { legacy_creatures: Some(LegacyCreaturePlan {
            admissions: planned.admissions, primary: planned.primary, ancillary: planned.ancillary, expected_candidates: 1,
        }), ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0);
        let armor = out.added.iter().find(|r| r.sig == *b"ARMO").unwrap();
        let addon = out.added.iter().find(|r| r.sig == *b"ARMA").unwrap();
        assert_eq!(armor.first(b"MOD2"), armor.first(b"MOD4"));
        assert_eq!(conv_translate::default::zstring(armor.first(b"MOD2").unwrap()), "clothes\\ring\\ringsilver_ground.nif");
        assert_eq!(conv_translate::default::zstring(addon.first(b"MOD2").unwrap()), "Clothes/Ring/RingSilver.nif");
        assert_eq!(ran.report.decisions.iter().filter(|d| d.kind == "oblivion_wearable_ground_variant").count(), 1);
    }

    #[test]
    fn oblivion_clothes_and_armor_keep_separate_slots_and_inventory_links() {
        let mut records = Vec::new();
        for (id, sig, slot, model) in [(0x800, b"ARMO", 4u16, "armor/iron/m/cuirass.nif"),
            (0x801, b"CLOT", 8, "clothes/pants.nif"), (0x802, b"CLOT", 16, "clothes/gloves.nif"),
            (0x803, b"CLOT", 32, "clothes/shoes.nif")] {
            records.push(record(sig, id, vec![(b"EDID", format!("Wearable{id}\0").into_bytes()),
                (b"BMDT", [slot.to_le_bytes().to_vec(), vec![0x40, 0]].concat()),
                (b"MODL", format!("{model}\0").into_bytes()), (b"MOD3", format!("female/{model}\0").into_bytes()),
                (b"DATA", if sig == b"CLOT" { [10u32.to_le_bytes(), 2f32.to_le_bytes()].concat() }
                    else { [1000u16.to_le_bytes().to_vec(), 80u32.to_le_bytes().to_vec(), 250u32.to_le_bytes().to_vec(), 20f32.to_le_bytes().to_vec()].concat() })]));
        }
        let mut npc = record(b"NPC_", 0x810, vec![(b"ACBS", vec![0; 16]), (b"DATA", vec![0; 33]), (b"AIDT", vec![0; 12])]);
        for id in 0x800u32..=0x803 { npc.subs.push(Sub { sig: *b"CNTO", data: [id.to_le_bytes(), 1u32.to_le_bytes()].concat() }); }
        records.push(npc);
        let mut world = oblivion_world(&records);
        let (out, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        assert_eq!(out.added.iter().filter(|r| r.sig == *b"ARMO").count(), 4);
        assert!(!out.added.iter().any(|r| r.sig == *b"CLOT"));
        let mut used_slots = 0;
        for armor in out.added.iter().filter(|r| r.sig == *b"ARMO") {
            assert_ne!(armor.flags & 4, 0);
            assert_eq!(armor.first(b"DATA").unwrap().len(), 12);
            assert_eq!(&armor.first(b"FNAM").unwrap()[4..], &[0; 4]);
            let mask = u32::from_le_bytes(armor.first(b"BOD2").unwrap().try_into().unwrap());
            assert_eq!(used_slots & mask, 0, "separate garments must equip together");
            used_slots |= mask;
            let addon = out.added.iter().find(|r| r.sig == *b"ARMA" && Some(r.form_id.to_le_bytes().as_slice()) == armor.first(b"MODL")).unwrap();
            assert_eq!(addon.first(b"BOD2"), armor.first(b"BOD2"));
            assert!(addon.first(b"MOD3").unwrap().starts_with(b"female"));
            assert_eq!(addon.first(b"MOD4").is_some(), mask & 0x1f0 != 0);
        }
        let npc = out.added.iter().find(|r| r.sig == *b"NPC_").unwrap();
        for item in npc.subs.iter().filter(|s| s.sig == *b"CNTO") {
            let raw = u32::from_le_bytes(item.data[..4].try_into().unwrap());
            assert!(out.added.iter().any(|r| r.sig == *b"ARMO" && r.form_id == raw));
        }
        let table = conv_core::mapper::MapperTable {
            map: world.mapper.iter().map(|(source, target)| ((world.names.name(source.plugin).into(), source.local), (world.names.name(target.plugin).into(), target.local))).collect(),
            next_object_id: out.added.iter().map(|r| r.form_id & 0xffffff).max().unwrap() + 1,
            ..Default::default()
        };
        let target = Plugin::from_records("ImperialCity.esm", &["Fallout4.esm"], &out.added).unwrap();
        let mut fixed = conv_core::world::World::new(target, vec![], Some(world.source.clone())).with_mapper(&table);
        let factory = conv_rules_fo76::find("materialize_legacy_npc_outfits").unwrap();
        let rules = (factory.build)(&conv_core::engine::RunContext { source_game: "oblivion", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        assert_eq!(rules.run(&mut fixed).total_changed(), 1);
        let outfitted = fixed.target_record(npc.form_id).unwrap();
        let outfit = fixed.target_record(u32::from_le_bytes(outfitted.first(b"DOFT").unwrap().try_into().unwrap())).unwrap();
        assert_eq!(outfit.first(b"INAM").unwrap().len(), 16);
        assert_eq!(rules.run(&mut fixed).total_changed(), 0);
        for (sig, value) in [(b"BMDT", vec![4]), (b"MODL", b"../bad.nif\0".to_vec()), (b"DATA", vec![0; 3])] {
            let mut bad = records[0].clone();
            bad.subs.iter_mut().find(|s| s.sig == *sig).unwrap().data = value;
            let (out, ran) = translate(&mut oblivion_world(&[bad]), Options::default());
            assert_eq!(ran.report.totals.failed, 1);
            assert!(!out.added.iter().any(|r| matches!(&r.sig, b"ARMO" | b"ARMA")));
        }
    }

    #[test]
    fn oblivion_shields_emit_linked_addons_and_relocated_models_in_both_views() {
        let shield = record(b"ARMO", 0x800, vec![(b"EDID", b"IronShield\0".to_vec()), (b"FULL", b"Iron Shield\0".to_vec()),
            (b"BMDT", vec![0, 0x20, 1, 0]), (b"MODL", b"armor/iron/shield.nif\0".to_vec()),
            (b"DATA", [1200u16.to_le_bytes().to_vec(), 45u32.to_le_bytes().to_vec(), 225u32.to_le_bytes().to_vec(), 12f32.to_le_bytes().to_vec()].concat())]);
        let container = record(b"CONT", 0x801, vec![(b"DATA", vec![0; 5]), (b"CNTO", [0x800u32.to_le_bytes(), 1u32.to_le_bytes()].concat())]);
        let mut world = oblivion_world(&[shield.clone(), container]);
        let (out, ran) = translate(&mut world, Options { relocation: Some(Relocation {
            members: ["meshes/armor/iron/shield.nif".into()].into_iter().collect(), namespace: "ImperialCity".into(), legacy_texture_sets: true,
        }), ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let armor = out.added.iter().find(|record| record.sig == *b"ARMO").unwrap();
        let addon = out.added.iter().find(|record| record.sig == *b"ARMA").unwrap();
        assert_eq!(armor.first(b"BOD2"), Some((1u32 << 29).to_le_bytes().as_slice()));
        assert_eq!(armor.first(b"MODL"), Some(addon.form_id.to_le_bytes().as_slice()), "{armor:?} {:?}", ran.report.warnings);
        assert_eq!(&armor.first(b"FNAM").unwrap()[..2], &12u16.to_le_bytes());
        assert_eq!(armor.first(b"DATA").unwrap().len(), 12);
        for field in [b"MOD2", b"MOD3"] {
            assert_eq!(addon.first(field), Some(b"ImperialCity\\armor\\iron\\shield.nif\0".as_slice()));
        }
        for field in [b"MOD4", b"MOD5"] {
            assert_eq!(addon.first(field), Some(b"ImperialCity\\armor\\iron\\shield_1stPerson.nif\0".as_slice()));
        }
        let container = out.added.iter().find(|record| record.sig == *b"CONT").unwrap();
        assert_eq!(&container.first(b"CNTO").unwrap()[..4], &armor.form_id.to_le_bytes());
        for malformed in [true, false] {
            let mut source = shield.clone();
            if malformed { source.subs.iter_mut().find(|sub| sub.sig == *b"DATA").unwrap().data.truncate(10); }
            else { source.subs.iter_mut().find(|sub| sub.sig == *b"BMDT").unwrap().data = vec![0, 2, 1, 0]; }
            let (out, ran) = translate(&mut oblivion_world(&[source]), Options::default());
            assert_eq!(ran.report.totals.failed, 1);
            assert!(!out.added.iter().any(|record| matches!(&record.sig, b"ARMO" | b"ARMA")));
        }
        let (out, _) = translate(&mut oblivion_world(&[shield]), Options { exclude: vec![*b"ARMO"], ..Options::default() });
        assert!(!out.added.iter().any(|record| record.sig == *b"ARMA"));
    }

    #[test]
    fn oblivion_melee_npc_and_script_links_use_existing_fo4_templates() {
        let mut weapon = vec![0; 30];
        weapon[0] = 1;
        weapon[16..20].copy_from_slice(&75u32.to_le_bytes());
        weapon[24..28].copy_from_slice(&12f32.to_le_bytes());
        weapon[28..30].copy_from_slice(&20u16.to_le_bytes());
        let mut actor = vec![0; 16];
        actor[..4].copy_from_slice(&1u32.to_le_bytes());
        actor[10..12].copy_from_slice(&7i16.to_le_bytes());
        let mut stats = vec![0; 33];
        stats[21..23].copy_from_slice(&90u16.to_le_bytes());
        let mut records = [
            record(b"WEAP", 0x800, vec![(b"EDID", b"Claymore\0".to_vec()), (b"MODL", b"weapons/claymore.nif\0".to_vec()),
                (b"DATA", weapon.clone()), (b"SCRI", 0x803u32.to_le_bytes().to_vec())]),
            record(b"NPC_", 0x801, vec![(b"EDID", b"Citizen\0".to_vec()), (b"ACBS", actor), (b"AIDT", vec![0; 12]),
                (b"DATA", stats), (b"CNTO", [0x800u32.to_le_bytes(), 1u32.to_le_bytes()].concat())]),
            record(b"ACHR", 0x802, vec![(b"NAME", 0x801u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 24])]),
            record(b"SCPT", 0x803, vec![(b"EDID", b"TestScript\0".to_vec()), (b"SCTX", b"scn TestScript\0".to_vec())]),
        ];
        records[1].flags = 0x80000;
        let mut world = oblivion_world(&records);
        let (output, ran) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
        let weap = output.added.iter().find(|r| r.sig == *b"WEAP").unwrap();
        assert_eq!(weap.first(b"ETYP").unwrap(), 0x013F45u32.to_le_bytes());
        assert!(weap.first(b"DNAM").is_some());
        assert!(weap.first(b"SCRI").is_none());
        let npc = output.added.iter().find(|r| r.sig == *b"NPC_").unwrap();
        assert_eq!(npc.first(b"ACBS").unwrap().len(), 20);
        assert_eq!(&npc.first(b"ACBS").unwrap()[..4], &0x04000001u32.to_le_bytes());
        assert_eq!(npc.flags & 0x80000, 0);
        assert_eq!(&npc.first(b"ACBS").unwrap()[6..8], &7u16.to_le_bytes());
        assert_eq!(npc.first(b"VTCK").unwrap(), 0x013ADDu32.to_le_bytes());
        assert_eq!(&npc.first(b"DNAM").unwrap()[..2], &90u16.to_le_bytes());
        assert_eq!(&npc.first(b"CNTO").unwrap()[..4], &weap.form_id.to_le_bytes());
        let placed = output.added.iter().find(|r| r.sig == *b"ACHR").unwrap();
        assert_eq!(placed.first(b"NAME").unwrap(), npc.form_id.to_le_bytes());
        assert!(ran.report.reports.iter().any(|r| r.is::<conv_rules_legacy::translate::lane_c::FnvScriLink>()));
        for (kind, equip, animation_keyword) in [(0, 0x013f42u32, 0x023465u32), (2, 0x013f42, 0x023465), (1, 0x013f45, 0x0eb4a2), (3, 0x013f45, 0x0eb4a2)] {
            let mut source = records[0].clone();
            source.subs.iter_mut().find(|sub| sub.sig == *b"DATA").unwrap().data[0] = kind;
            let (output, _) = translate(&mut oblivion_world(&[source]), Options::default());
            let weapon = output.added.iter().find(|record| record.sig == *b"WEAP").unwrap();
            assert_eq!(weapon.first(b"ETYP"), Some(equip.to_le_bytes().as_slice()));
            assert!(weapon.first(b"KWDA").unwrap().chunks_exact(4).any(|bytes| bytes == animation_keyword.to_le_bytes()));
        }
        weapon[0] = 255;
        let mut world = oblivion_world(&[record(b"WEAP", 0x800, vec![(b"DATA", weapon.clone())])]);
        assert!(translate(&mut world, Options::default()).0.added.is_empty());
    }

    /// Bows and staffs take the FO4 ranged writer the Skyrim pair uses; each arrow fires a generated PROJ.
    #[test]
    fn oblivion_bows_staffs_and_arrows_become_fo4_ranged_weapons_and_projectiles() {
        let weapon = |kind: u8| {
            let mut data = vec![0; 30];
            data[0] = kind;
            data[4..8].copy_from_slice(&1.25f32.to_le_bytes());
            data[8..12].copy_from_slice(&1f32.to_le_bytes());
            data[16..20].copy_from_slice(&30u32.to_le_bytes());
            data[24..28].copy_from_slice(&9f32.to_le_bytes());
            data[28..30].copy_from_slice(&9u16.to_le_bytes());
            data
        };
        let mut arrow = 1.5f32.to_le_bytes().to_vec();
        arrow.extend([0, 0, 0, 0]);
        arrow.extend(1u32.to_le_bytes());
        arrow.extend(0.1f32.to_le_bytes());
        arrow.extend(8u16.to_le_bytes());
        let records = [
            record(b"AMMO", 0x810, vec![(b"EDID", b"Arrow1Iron\0".to_vec()), (b"FULL", b"Iron Arrow\0".to_vec()), (b"MODL", b"weapons/iron/arrow.nif\0".to_vec()),
                (b"MODB", vec![0; 4]), (b"ICON", b"weapons/ironarrow.dds\0".to_vec()), (b"DATA", arrow)]),
            record(b"WEAP", 0x811, vec![(b"EDID", b"WeapIronBow\0".to_vec()), (b"FULL", b"Iron Bow\0".to_vec()), (b"MODL", b"weapons/iron/bow.nif\0".to_vec()), (b"DATA", weapon(5))]),
            record(b"WEAP", 0x812, vec![(b"EDID", b"StaffBase\0".to_vec()), (b"MODL", b"weapons/staff/staff.nif\0".to_vec()), (b"DATA", weapon(4))]),
        ];
        let mut world = oblivion_world(&records);
        let (out, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let by_edid = |sig: &[u8; 4], editor_id: &[u8]| out.added.iter().find(|r| r.sig == *sig && r.first(b"EDID") == Some(editor_id)).unwrap();
        let (bow, staff) = (by_edid(b"WEAP", b"WeapIronBow\0"), by_edid(b"WEAP", b"StaffBase\0"));
        let ammo = by_edid(b"AMMO", b"Arrow1Iron\0");
        let projectile = by_edid(b"PROJ", b"Arrow1IronProjectile\0");
        let dnam = bow.first(b"DNAM").unwrap();
        assert_eq!(&dnam[..4], &ammo.form_id.to_le_bytes(), "the bow is loaded with the base arrow");
        assert_eq!((dnam[54], u32::from_le_bytes(dnam[48..52].try_into().unwrap()) & 0x800), (7, 0x800), "Bow, HoldInputToPower");
        assert_eq!(f32::from_le_bytes(dnam[4..8].try_into().unwrap()), 1.25);
        assert_eq!(bow.first(b"ETYP"), Some(0x013F45u32.to_le_bytes().as_slice()));
        assert_eq!(bow.first(b"MOD4"), Some(b"weapons/iron/bow.nif\0".as_slice()));
        assert_eq!(staff.first(b"DNAM").unwrap()[54], 8, "Staff");
        assert_eq!(staff.first(b"ETYP"), Some(0x013F42u32.to_le_bytes().as_slice()));
        assert_eq!(ammo.first(b"DATA").map(<[u8]>::len), Some(8));
        assert_eq!(&ammo.first(b"DNAM").unwrap()[..4], &projectile.form_id.to_le_bytes());
        assert!(ammo.first(b"MODB").is_none() && ammo.first(b"ICON").is_none());
        let flight = projectile.first(b"DNAM").unwrap();
        assert_eq!((u16::from_le_bytes([flight[0], flight[1]]), u16::from_le_bytes([flight[2], flight[3]])), (0xC0, 0x40), "CanBePickedUp | Supersonic, Arrow");
        assert_eq!(f32::from_le_bytes(flight[8..12].try_into().unwrap()), 2250.0, "fArrowSpeedMult x the arrow's speed");
        assert_eq!(projectile.first(b"MODL"), ammo.first(b"MODL"));
        let catalog: serde_json::Value = serde_json::from_slice(&conv_rules_legacy::translate::oblivion::weapons::catalog_json(&world).unwrap()).unwrap();
        let key = |record: &Rec| format!("{:06X}:ImperialCity.esm", record.form_id & 0x00ff_ffff);
        assert_eq!(catalog, serde_json::json!({
            "version": 1, "source_game": "oblivion",
            "weapons": [{"weapon": key(bow), "animation_type": 7, "dwarven_crossbow": false}, {"weapon": key(staff), "animation_type": 8, "dwarven_crossbow": false}],
            "ammunition": [{"ammo": key(ammo), "non_bolt": true, "damage": 8.0, "projectile": key(projectile)}],
        }));
    }

    #[test]
    fn oblivion_npcs_and_their_lists_keep_bows_and_staffs() {
        let weapon = |id: u32, kind: u8, editor_id: &[u8]| {
            let mut data = vec![0; 30];
            data[0] = kind;
            data[4..8].copy_from_slice(&1f32.to_le_bytes());
            record(b"WEAP", id, vec![(b"EDID", editor_id.to_vec()), (b"MODL", b"weapons/w.nif\0".to_vec()), (b"DATA", data)])
        };
        let list = |id: u32, editor_id: &[u8], items: &[u32]| {
            let mut subs = vec![(b"EDID", editor_id.to_vec()), (b"LVLD", vec![0])];
            subs.extend(items.iter().map(|item| (b"LVLO", [1u32.to_le_bytes(), item.to_le_bytes(), 1u32.to_le_bytes()].concat())));
            record(b"LVLI", id, subs)
        };
        let cnto = |item: u32| (b"CNTO", [item.to_le_bytes(), 1u32.to_le_bytes()].concat());
        let records = [
            weapon(0x800, 5, b"Bow\0"), weapon(0x801, 4, b"Staff\0"), weapon(0x802, 0, b"Sword\0"),
            list(0x810, b"NpcWeapons\0", &[0x800, 0x802]),
            list(0x811, b"CreatureWeapons\0", &[0x800, 0x802]),
            record(b"NPC_", 0x820, vec![(b"ACBS", vec![0; 16]), (b"DATA", vec![0; 33]), (b"AIDT", vec![0; 12]), cnto(0x800), cnto(0x801), cnto(0x802), cnto(0x810)]),
            record(b"CREA", 0x821, vec![(b"EDID", b"SkeletonArcher\0".to_vec()), cnto(0x811)]),
        ];
        let (out, ran) = translate(&mut oblivion_world(&records), Options::default());
        let items = |rec: &Rec, sig: &[u8; 4], at: usize| rec.subs.iter().filter(|s| s.sig == *sig).map(|s| u32::from_le_bytes(s.data[at..at + 4].try_into().unwrap())).collect::<Vec<_>>();
        let by_edid = |sig: &[u8; 4], editor_id: &[u8]| out.added.iter().find(|r| r.sig == *sig && r.first(b"EDID") == Some(editor_id)).unwrap();
        let [bow, staff, sword] = [b"Bow\0".as_slice(), b"Staff\0", b"Sword\0"].map(|editor_id| by_edid(b"WEAP", editor_id).form_id);
        let npc_list = by_edid(b"LVLI", b"NpcWeapons\0");
        let npc = out.added.iter().find(|r| r.sig == *b"NPC_").unwrap();
        assert_eq!(items(npc, b"CNTO", 0), [bow, staff, sword, npc_list.form_id]);
        assert_eq!(items(npc_list, b"LVLO", 4), [bow, sword]);
        assert_eq!(items(by_edid(b"LVLI", b"CreatureWeapons\0"), b"LVLO", 4), [bow, sword]);
        assert!(!format!("{:?}", ran.report.warnings).contains("withheld"), "{:?}", ran.report.warnings);
    }

    fn translate(world: &mut World, options: Options) -> (conv_core::world::Output, Ran) {
        let target = Plugin::from_records("ImperialCity.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, vec![], Some(world.source.clone()));
        let mut emitter = Emitter::new("fo4", &["Fallout4.esm".into()], None);
        let ran = run(world, &options, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
        (out.into_output(), ran)
    }

    #[test]
    fn fo4_starfield_maps_placed_ref_and_interior_cell_identities() {
        let source = Arc::new(
            Plugin::from_records(
                "Fallout4.esm",
                &[],
                &[
                    record(b"STAT", 0x000800, vec![(b"EDID", b"Rock\0".to_vec())]),
                    record(b"CELL", 0x000802, vec![(b"EDID", b"Vault\0".to_vec()), (b"DATA", vec![1, 0])]),
                    record(b"REFR", 0x000801, vec![(b"NAME", 0x000800u32.to_le_bytes().to_vec())]),
                    record(b"REFR", 0x000804, vec![(b"NAME", 0x0008FFu32.to_le_bytes().to_vec())]),
                    record(b"LCTN", 0x000803, vec![(b"EDID", b"Loc\0".to_vec()), (b"LCID", [0x000801u32.to_le_bytes(), 0x000804u32.to_le_bytes()].concat())]),
                ],
            )
            .unwrap(),
        );
        let starfield = Arc::new(Plugin::from_records("Starfield.esm", &[], &[]).unwrap());
        let config = RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), Vec::new(), vec![starfield.clone()]).unwrap();
        let target = Plugin::from_records("Out.esm", &["Starfield.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, vec![starfield], Some(world.source.clone()));
        let mut emitter = Emitter::new("starfield", &["Starfield.esm".into()], None);
        let ran = run(&mut world, &Options { whole_plugin: true, ..Options::default() }, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
        let key = |local| world.source_key(local).unwrap();
        let mapped = |local| world.mapper.get(&key(local)).map(|t| t.local);
        assert_eq!((mapped(0x000801), mapped(0x000802)), (Some(0x000801), Some(0x000802)), "{:?}", ran.log);
        assert_eq!(mapped(0x000804), None, "a ref whose base never converted stays unmapped");
        assert!(ran.log.iter().any(|l| l.ends_with("identities: 2; unresolved refs still unmapped: 1")), "{:?}", ran.log);
        assert!(ran.log.iter().any(|l| l == "unresolved refs still unmapped by target type: [REFR:1]; by referencing type: [LCTN:1]"), "{:?}", ran.log);
    }

    #[test]
    fn oblivion_doors_keep_remastered_models_sound_lock_and_teleport_dependencies() {
        let mut teleport = vec![0; 28];
        teleport[..4].copy_from_slice(&0x901u32.to_le_bytes());
        let mut lock = vec![0; 12];
        lock[0] = 50;
        lock[4..8].copy_from_slice(&0x802u32.to_le_bytes());
        let mut world = oblivion_world(&[
            record(b"DOOR", 0x800, vec![(b"EDID", b"B21_Door\0".to_vec()), (b"MODL", b"door.nif\0".to_vec()), (b"FNAM", vec![0]), (b"SNAM", 0x801u32.to_le_bytes().to_vec())]),
            record(b"SOUN", 0x801, vec![(b"FNAM", b"FX\\door.wav\0".to_vec()), (b"SNDX", vec![0; 12])]),
            record(b"KEYM", 0x802, vec![(b"DATA", [1i32.to_le_bytes(), 0f32.to_le_bytes()].concat())]),
            record(b"REFR", 0x900, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"XTEL", teleport), (b"XLOC", lock), (b"DATA", vec![0; 24])]),
            record(b"REFR", 0x901, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 24])]),
        ]);
        let key = world.source_key(0x800).unwrap();
        let mut models = conv_rules_legacy::translate::oblivion::ModelBindings::default();
        models.insert(key, conv_rules_legacy::translate::oblivion::ModelBinding { path: "B21_ImperialCity/door.nif".into(), bounds: [-1, -2, -3, 1, 2, 3] });
        world.registries.insert("unreal/models", vec![models]);
        let (output, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        assert_eq!(output.added.len(), 5);
        let door = output.added.iter().find(|r| r.sig == *b"DOOR").unwrap();
        assert_eq!(door.first(b"MODL"), Some(b"B21_ImperialCity/door.nif\0".as_slice()));
        assert_eq!(door.first(b"SNAM"), Some(0x0100_0801u32.to_le_bytes().as_slice()));
        assert!(output.added.iter().any(|r| r.sig == *b"SNDR" && r.form_id == 0x0100_0801));
        let placed = output.added.iter().find(|r| r.form_id == 0x0100_0900).unwrap();
        assert_eq!(&placed.first(b"XTEL").unwrap()[..4], &0x0100_0901u32.to_le_bytes());
        assert_eq!(&placed.first(b"XLOC").unwrap()[4..8], &0x0100_0802u32.to_le_bytes());
    }

    /// Oblivion.esm fixtures: `Rain` (038EF2), `DementiaRegion` (01E99B, first two sound and weather rows),
    /// `DefaultWater` (000018), `TamrielClimate` (0688E2).
    #[test]
    fn oblivion_sky_records_take_fo4_layouts_and_keep_their_links() {
        let floats = |v: &[f32]| v.iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>();
        let hex = |h: &str| (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect::<Vec<u8>>();
        let nam0 = hex("1D1F2300B0B8BD00323A43000C101400202D2F0037424800202935000B1015004D5C5E00969B9E00535966001A1F26002E42520047566300323A4E00303E5A00B3D7F700C5CFE400AABAD500687EAC00797A5A00FFFFFF0000000000000000000000000000000000000000000C10140031434400444D5100323A43000C10140024313300454A5000242B35000B0F13005B696C00D0D2D5006B757E00242B3100");
        let rain_data = vec![14, 71, 25, 255, 0, 84, 203, 52, 255, 255, 255, 4, 255, 255, 255];
        let snam = |sound: u32, kind: u32| [sound.to_le_bytes(), kind.to_le_bytes()].concat();
        let sound = |id: u32| record(b"SOUN", id, vec![(b"FNAM", b"fx/ambient/rain.wav\0".to_vec()), (b"SNDX", vec![0; 12])]);
        let mut water = floats(&[5.0, 100.0, 0.15, 0.7, 15.0, 0.9, 0.15, 0.0011, 0.0011, -8192.0, 1024.0]);
        water.extend([2, 21, 30, 0, 32, 46, 53, 0, 31, 68, 75, 0, 0, 78, 67, 72]);
        water.extend(floats(&[0.2, 0.5, 0.97, 0.6, 0.01, 0.4, 0.6, 0.94, 10.0, 0.05]));
        water.extend([0, 0]);
        let rows = |r: &[(u32, u32)]| r.iter().flat_map(|(a, b)| [a.to_le_bytes(), b.to_le_bytes()].concat()).collect::<Vec<u8>>();
        let rdsd = hex("647F06000F00000080841E00727F06000F00000060E31600");
        let mut world = oblivion_world(&[
            record(b"WTHR", 0x038EF2, vec![(b"EDID", b"Rain\0".to_vec()), (b"CNAM", b"Sky/CloudsRainLower.dds\0".to_vec()),
                (b"DNAM", b"Sky/CloudsRain.dds\0".to_vec()), (b"MODL", b"Sky/RainLight.NIF\0".to_vec()), (b"MODB", vec![0; 4]),
                (b"NAM0", nam0.clone()), (b"FNAM", hex("00803BC400401C460080BBC40060EA45")),
                (b"HNAM", floats(&[0.7, 6.0, 2.0, 1.0, 1.2, 1.0, 2.0, 0.275, 1.11, 0.0, 0.0, 0.5, 0.85, 1.2])),
                (b"DATA", rain_data), (b"SNAM", snam(0x086579, 1)), (b"SNAM", snam(0x086585, 2))]),
            sound(0x086579), sound(0x086585), sound(0x067F64), sound(0x067F72),
            record(b"REGN", 0x01E99B, vec![(b"EDID", b"DementiaRegion\0".to_vec()), (b"RCLR", vec![0, 125, 125, 0]),
                (b"RDAT", vec![7, 0, 0, 0, 0, 50, 0, 0]), (b"RDMD", vec![0; 4]), (b"RDSD", rdsd),
                (b"RDAT", vec![3, 0, 0, 0, 0, 50, 0, 0]), (b"RDWT", rows(&[(0x038EF2, 50), (0x038EF2, 30)]))]),
            record(b"WATR", 0x000018, vec![(b"EDID", b"DefaultWater\0".to_vec()), (b"TNAM", b"\0".to_vec()), (b"ANAM", vec![100]),
                (b"FNAM", vec![2]), (b"MNAM", b"\0".to_vec()), (b"SNAM", 0x067F64u32.to_le_bytes().to_vec()), (b"DATA", water)]),
            record(b"CLMT", 0x0688E2, vec![(b"EDID", b"TamrielClimate\0".to_vec()), (b"WLST", rows(&[(0x038EF2, 100)])),
                (b"FNAM", b"Sky/Sun.dds\0".to_vec()), (b"GNAM", b"Sky/SunGlare.dds\0".to_vec()), (b"MODL", b"Sky/Stars.nif\0".to_vec()),
                (b"MODB", vec![0; 4]), (b"TNAM", vec![36, 60, 96, 120, 174, 195])]),
        ]);
        world.names.intern("Fallout4.esm");
        let (output, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let find = |sig: &[u8; 4]| output.added.iter().find(|r| r.sig == *sig).unwrap_or_else(|| panic!("{} missing", String::from_utf8_lossy(sig)));
        let sub = |r: &Rec, sig: &[u8; 4]| r.first(sig).unwrap_or_else(|| panic!("{} missing", String::from_utf8_lossy(sig))).to_vec();
        let f32_at = |d: &[u8], o: usize| f32::from_le_bytes(d[o..o + 4].try_into().unwrap());

        let weather = find(b"WTHR");
        assert_eq!(weather.form_id, 0x0103_8EF2);
        assert_eq!(sub(weather, b"40TX"), b"Sky/CloudsRain.dds\0");
        assert_eq!(sub(weather, b"10TX"), b"Sky/CloudsRainLower.dds\0");
        assert_eq!(sub(weather, b"MNAM"), 0x001C_CE1Fu32.to_le_bytes(), "rain falls as FO4's ActualRain");
        let data = sub(weather, b"DATA");
        assert_eq!((data.len(), data[1], data[2], data[11]), (20, 0, 0, 0xC4));
        let qnam = sub(weather, b"QNAM");
        assert_eq!((qnam[4], qnam[1]), (127 + 25, 127 + 71), "upper and lower cloud speeds on their layers");
        let pnam = sub(weather, b"PNAM");
        assert_eq!(&pnam[4 * 32 + 4..4 * 32 + 8], &nam0[9 * 16 + 4..9 * 16 + 8], "upper cloud day colour");
        let fog = sub(weather, b"FNAM");
        assert_eq!((fog.len(), f32_at(&fog, 4), f32_at(&fog, 16)), (72, 10000.0, 1.0));
        let imsp = sub(weather, b"IMSP");
        assert_eq!(u32::from_le_bytes(imsp[4..8].try_into().unwrap()), 0x0021_6A9C, "CommonwealthClear's day image space");
        assert_eq!(sub(weather, b"NAM0").len(), 608);
        assert!(weather.first(b"HNAM").is_none() && weather.first(b"MODL").is_none());
        let sounds: Vec<_> = weather.subs.iter().filter(|s| s.sig == *b"SNAM").map(|s| s.data.clone()).collect();
        assert_eq!(sounds, [snam(0x0108_6579, 1), snam(0x0108_6585, 2)]);

        let region = find(b"REGN");
        let rdwt = sub(region, b"RDWT");
        assert_eq!(rdwt.len(), 24);
        assert_eq!(&rdwt[..12], &[0x0103_8EF2u32.to_le_bytes(), 50u32.to_le_bytes(), [0; 4]].concat());
        let rdsa = sub(region, b"RDSA");
        assert_eq!(rdsa.len(), 24);
        assert_eq!(&rdsa[..8], &[0x0106_7F64u32.to_le_bytes(), 15u32.to_le_bytes()].concat());
        assert!((f32_at(&rdsa, 8) - 0.2).abs() < 1e-6 && (f32_at(&rdsa, 20) - 0.15).abs() < 1e-6, "TES4 chance 2,000,000 / 1,500,000");
        assert!(region.first(b"RDMD").is_none() && region.first(b"RDSD").is_none());

        let water = find(b"WATR");
        let dnam = sub(water, b"DNAM");
        assert_eq!((dnam.len(), f32_at(&dnam, 0), f32_at(&dnam, 100), f32_at(&dnam, 64)), (201, 1024.0, 15.0, 0.9));
        assert_eq!((&dnam[4..7], &dnam[8..11], &dnam[96..99]), (&[2u8, 21, 30][..], &[32u8, 46, 53][..], &[31u8, 68, 75][..]));
        assert_eq!(sub(water, b"SNAM"), 0x0106_7F64u32.to_le_bytes());
        assert!(water.first(b"TNAM").is_none() && water.first(b"NAM2").is_some());

        let climate = find(b"CLMT");
        assert_eq!(sub(climate, b"WLST"), [0x0103_8EF2u32.to_le_bytes(), 100u32.to_le_bytes(), [0; 4]].concat());
        assert_eq!(sub(climate, b"TNAM"), [36, 60, 96, 120, 174, 195]);
        assert!(climate.first(b"MODB").is_none());
    }

    fn spgd_setting(data: &[u8], index: usize) -> [u8; 4] {
        data[index * 8..index * 8 + 4].try_into().unwrap()
    }

    /// Oblivion.esm `Snow` (038EED, class Snow, `Sky\Snow.NIF`) and `SETestAsh` (071D2F, class Snow, no
    /// precipitation mesh): only the falling snow gets a precipitation record.
    #[test]
    fn oblivion_falling_snow_gets_a_generated_snow_precipitation() {
        let nam0 = vec![0u8; 160];
        let fog = vec![0u8; 16];
        let class = |c: u8| vec![7, 46, 29, 255, 0, 84, 205, 50, 255, 255, 255, c, 255, 255, 255];
        let mut world = oblivion_world(&[
            record(b"WTHR", 0x038EED, vec![(b"EDID", b"Snow\0".to_vec()), (b"MODL", b"Sky\\Snow.NIF\0".to_vec()), (b"MODB", vec![0; 4]),
                (b"NAM0", nam0.clone()), (b"FNAM", fog.clone()), (b"DATA", class(0x08))]),
            record(b"WTHR", 0x071D2F, vec![(b"EDID", b"SETestAsh\0".to_vec()), (b"NAM0", nam0), (b"FNAM", fog), (b"DATA", class(0x08))]),
        ]);
        world.names.intern("Fallout4.esm");
        let (output, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let spgd = output.added.iter().find(|r| r.sig == *b"SPGD").expect("the generated snow");
        assert_eq!(spgd.first(b"EDID"), Some(b"B21_OB_SnowParticles\0".as_slice()));
        assert_eq!(spgd.first(b"MNAM"), Some(b"effects\\FXWeatherRaindrops.BGEM\0".as_slice()));
        let data = spgd.first(b"DATA").unwrap();
        assert_eq!(data.len(), 96);
        assert_eq!(f32::from_le_bytes(spgd_setting(data, 0)), 100.0, "falls under F4FS's 200 u/s snow line");
        assert_eq!((f32::from_le_bytes(spgd_setting(data, 11)), u32::from_le_bytes(spgd_setting(data, 10))), (3.0, 740), "density, box size");
        let weather = |id: u32| output.added.iter().find(|r| r.form_id == id).unwrap();
        assert_eq!(weather(0x0103_8EED).first(b"MNAM"), Some(spgd.form_id.to_le_bytes().as_slice()));
        assert_eq!(weather(0x0107_1D2F).first(b"MNAM"), Some([0u8; 4].as_slice()), "ash without falling particles stays dry");
    }

    /// Skyrim.esm `SnowParticlesMed` (023C49): Skyrim packs the twelve settings into 48 bytes and names a
    /// texture; FO4 pads each setting to 8 bytes and names a material. A straight copy puts the density and
    /// box size in FO4's padding. `RainStormParticles` (10780F) draws FO4's drops, twice as dense as FO4's rain.
    #[test]
    fn skyrim_precipitation_takes_fo4_spgd_layout_and_material() {
        let packed: Vec<u8> = [100f32.to_le_bytes(), 100f32.to_le_bytes(), 1f32.to_le_bytes(), 1f32.to_le_bytes(), 50f32.to_le_bytes(), 185f32.to_le_bytes(),
            360f32.to_le_bytes(), 4u32.to_le_bytes(), 4u32.to_le_bytes(), 1u32.to_le_bytes(), 740u32.to_le_bytes(), 3f32.to_le_bytes()].concat();
        let rain: Vec<u8> = [675f32.to_le_bytes(), [0; 4], 0.35f32.to_le_bytes(), 2f32.to_le_bytes(), [0; 4], [0; 4], [0; 4], 4u32.to_le_bytes(),
            2u32.to_le_bytes(), [0; 4], 1400u32.to_le_bytes(), 2f32.to_le_bytes()].concat();
        let source = Arc::new(Plugin::from_records("Skyrim.esm", &[], &[
            record(b"SPGD", 0x023C49, vec![(b"EDID", b"SnowParticlesMed\0".to_vec()), (b"DATA", packed), (b"ICON", b"Effects\\FXSnowSoftSub.dds\0".to_vec())]),
            record(b"SPGD", 0x10780F, vec![(b"EDID", b"RainStormParticles\0".to_vec()), (b"DATA", rain), (b"ICON", b"Effects\\FXRaindrops.dds\0".to_vec())]),
        ]).unwrap());
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false };
        let mut world = World::new(config, source, false, Default::default(), vec![], vec![]).unwrap();
        world.masters.push(Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap()));
        let (output, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let particles = |edid: &[u8]| output.added.iter().find(|r| r.sig == *b"SPGD" && r.first(b"EDID") == Some(edid)).unwrap();
        let rain = particles(b"RainStormParticles\0");
        let data = rain.first(b"DATA").unwrap();
        assert_eq!([0, 2, 3, 11].map(|i| f32::from_le_bytes(spgd_setting(data, i))), [675.0, 1.5, 0.35, 14.0], "speed, drop size, density");
        assert_eq!([7, 8, 9, 10].map(|i| u32::from_le_bytes(spgd_setting(data, i))), [8, 2, 0, 1400], "raindrop atlas, rain type, box size");
        assert_eq!(rain.first(b"MNAM"), Some(b"effects\\FXWeatherRaindrops.BGEM\0".as_slice()));
        let spgd = particles(b"SnowParticlesMed\0");
        let data = spgd.first(b"DATA").unwrap();
        assert_eq!(data.len(), 96);
        let f = |i| f32::from_le_bytes(spgd_setting(data, i));
        let u = |i| u32::from_le_bytes(spgd_setting(data, i));
        assert_eq!((f(0), f(1), f(2), f(3), f(4), f(5), f(6)), (100.0, 100.0, 1.0, 1.0, 50.0, 185.0, 360.0));
        assert_eq!((u(7), u(8), u(9), u(10), f(11)), (4, 4, 1, 740, 3.0), "snow atlas, snow type, box size, density");
        assert!(data.chunks_exact(8).all(|s| s[4..] == [0; 4]), "FO4's unused bytes");
        assert_eq!(spgd.first(b"MNAM"), Some(b"Precipitation\\Effects\\FXSnowSoftSub.BGEM\0".as_slice()));
        assert!(spgd.first(b"ICON").is_none());
    }

    #[test]
    fn oblivion_placed_sounds_use_markers_while_doors_keep_descriptor_links() {
        let mut world = oblivion_world(&[
            record(b"SOUN", 0x800, vec![(b"EDID", b"Birds\0".to_vec()), (b"FNAM", b"FX/birds.wav\0".to_vec()), (b"SNDX", vec![0; 12])]),
            record(b"DOOR", 0x801, vec![(b"FNAM", vec![0]), (b"SNAM", 0x800u32.to_le_bytes().to_vec())]),
            record(b"REFR", 0x900, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 24])]),
            record(b"REFR", 0x901, vec![(b"NAME", 0x800u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 24])]),
        ]);
        world.masters.push(Arc::new(Plugin::from_records("Fallout4.esm", &[], &[record(b"SNDR", 0x999, vec![(b"EDID", b"Birds\0".to_vec())])]).unwrap()));
        let vanilla = conv_translate::site::FormKey { plugin: world.names.intern("Fallout4.esm"), local: 0x999 };
        let (output, ran) = translate(&mut world, Options { use_base_game_assets: true,
            preflight: vec![PreflightRow { editor_id: "Birds".into(), target: vanilla, sig: *b"SNDR" }], ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        assert_eq!(output.added.len(), 5);
        let marker = output.added.iter().find(|record| record.sig == *b"SOUN").unwrap();
        assert_eq!(marker.form_id, 0x01FF_FFFF, "the converter window's first id");
        assert_eq!(marker.first(b"SDSC"), Some(0x0100_0800u32.to_le_bytes().as_slice()));
        for reference in output.added.iter().filter(|record| record.sig == *b"REFR") {
            assert_eq!(reference.first(b"NAME"), Some(marker.form_id.to_le_bytes().as_slice()));
        }
        let door = output.added.iter().find(|record| record.sig == *b"DOOR").unwrap();
        assert_eq!(door.first(b"SNAM"), marker.first(b"SDSC"));
        assert!(output.added.iter().any(|record| record.sig == *b"SNDR" && record.form_id == 0x0100_0800));
    }

    #[test]
    fn oblivion_trees_require_remastered_meshes_and_drop_incompatible_speedtree_data() {
        let sources = [record(b"TREE", 0x800, vec![(b"MODL", b"trees/pine.spt\0".to_vec()), (b"ICON", b"leaves.dds\0".to_vec()),
            (b"SNAM", vec![0; 4]), (b"CNAM", vec![0; 32]), (b"BNAM", vec![0; 8])])];
        let mut missing = oblivion_world(&sources);
        let (output, ran) = translate(&mut missing, Options::default());
        assert!(output.added.is_empty());
        assert_eq!(ran.report.totals.failed, 1);
        let mut world = oblivion_world(&sources);
        let mut bindings = conv_rules_legacy::translate::oblivion::ModelBindings::default();
        bindings.insert(world.source_key(0x800).unwrap(), conv_rules_legacy::translate::oblivion::ModelBinding {
            path: "B21_ImperialCity/pine.nif".into(), bounds: [-10, -10, 0, 10, 10, 500],
        });
        world.registries.insert("unreal/models", vec![bindings]);
        let (output, ran) = translate(&mut world, Options::default());
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let tree = &output.added[0];
        assert_eq!(tree.sig, *b"TREE");
        assert_eq!(tree.first(b"MODL"), Some(b"B21_ImperialCity/pine.nif\0".as_slice()));
        assert_eq!(tree.first(b"OBND"), Some([-10i16, -10, 0, 10, 10, 500].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>().as_slice()));
        for field in [b"ICON", b"SNAM", b"CNAM", b"BNAM"] { assert!(tree.first(field).is_none()); }
        assert!(ran.report.warnings.iter().any(|warning| warning.contains("oblivion_tree_baked_geometry")));
    }

    #[test]
    fn oblivion_ground_keeps_its_textures_and_grass() {
        let grass = [vec![35, 0, 45, 0xCD, 0, 0, 0xCD, 0xCD], vec![0; 24]].concat();
        let mut world = oblivion_world(&[
            record(b"LTEX", 0x8C0, vec![(b"EDID", b"TerrainHDDirt01dds\0".to_vec()), (b"ICON", b"TerrainHDDirt01.dds\0".to_vec())]),
            record(b"LTEX", 0x900, vec![(b"EDID", b"Clover\0".to_vec()), (b"ICON", b"Clover.dds\0".to_vec()), (b"HNAM", vec![4, 20, 25]), (b"SNAM", vec![40]), (b"GNAM", 0x901u32.to_le_bytes().to_vec())]),
            record(b"GRAS", 0x901, vec![(b"EDID", b"CloverGrass\0".to_vec()), (b"MODL", b"Plants\\Clover.NIF\0".to_vec()), (b"MODB", vec![0; 4]), (b"DATA", grass)]),
            record(b"LAND", 0x910, vec![(b"DATA", vec![0x19, 0, 0, 0]), (b"BTXT", [0x900u32.to_le_bytes(), [2, 0, 0xFF, 0xFF]].concat())]),
            record(b"LAND", 0x911, vec![(b"DATA", vec![0x19, 0, 0, 0])]),
        ]);
        let preflight = vec![PreflightRow { editor_id: "Clover".into(), target: conv_translate::site::FormKey { plugin: world.names.intern("Fallout4.esm"), local: 0x999 }, sig: *b"LTEX" }];
        let (output, ran) = translate(&mut world, Options { whole_plugin: true, use_base_game_assets: true, preflight, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let read = |local: u32| output.added.iter().find(|r| r.form_id & 0xFF_FFFF == local).unwrap();
        let clover = read(0x900);
        assert_eq!((clover.first(b"HNAM"), clover.first(b"SNAM")), (Some([20, 25].as_slice()), Some([40].as_slice())));
        assert_eq!(clover.first(b"GNAM"), Some(0x0100_0901u32.to_le_bytes().as_slice()));
        assert!(clover.first(b"ICON").is_none() && clover.first(b"MNAM").is_some());
        assert_eq!((read(0x8C0).first(b"HNAM"), read(0x8C0).first(b"SNAM")), (Some([30, 30].as_slice()), Some([30].as_slice())), "the engine's own land texture carries neither");
        let grass = read(0x901);
        assert_eq!((grass.first(b"DATA").unwrap()[0], grass.first(b"DATA").unwrap().len()), (3, 32), "as much grass on FO4's closer grid");
        assert!(grass.first(b"OBND").is_some() && grass.first(b"MODB").is_none());
        let bases = |local| read(local).subs.iter().filter(|s| s.sig == *b"BTXT").map(|s| (s.data[4], u32::from_le_bytes(s.data[..4].try_into().unwrap()))).collect::<Vec<_>>();
        let dirt = 0x0100_08C0;
        assert_eq!(bases(0x910), [(0, dirt), (1, dirt), (2, 0x0100_0900), (3, dirt)]);
        assert_eq!(bases(0x911), [0, 1, 2, 3].map(|q| (q, dirt)), "a cell without layers draws the default ground");
        assert_eq!(read(0x911).first(b"DATA").unwrap()[0], 0x1D);
    }

    #[test]
    fn oblivion_effect_shaders_keep_their_textures_and_colours() {
        let mut data = vec![0u8; 224];
        data[0] = 1;
        data[4..8].copy_from_slice(&5u32.to_le_bytes());
        data[16..19].copy_from_slice(&[10, 20, 30]);
        data[56..59].copy_from_slice(&[40, 50, 60]);
        let mut world = oblivion_world(&[record(b"EFSH", 0x900, vec![(b"EDID", b"SE32GhostEffect\0".to_vec()), (b"ICON", b"Effects\\GhostEffectMap.dds\0".to_vec()),
            (b"ICO2", b"Magic\\FrostVapors.dds\0".to_vec()), (b"DATA", data)])]);
        let (output, ran) = translate(&mut world, Options { whole_plugin: true, ..Options::default() });
        assert_eq!(ran.report.totals.failed, 0, "{:?}", ran.report.warnings);
        let shader = &output.added[0];
        assert_eq!((shader.first(b"ICON"), shader.first(b"ICO2")), (Some(b"Effects\\GhostEffectMap.dds\0".as_slice()), Some(b"Magic\\FrostVapors.dds\0".as_slice())));
        let dnam = shader.first(b"DNAM").unwrap();
        assert_eq!((dnam.len(), &dnam[12..15], &dnam[52..55], dnam[145]), (157, [10, 20, 30].as_slice(), [40, 50, 60].as_slice(), 1), "fill colour, edge colour, flags");
        assert_eq!(shader.first(b"DATA").map(<[u8]>::len), Some(0));
    }

    /// `OBLIVION_MERGED_SOURCE` is a regen's merged plugin (`logs/<run>/logs/unreal_source/AltarESPMain.esp`), `FO4_DATA` the game's Data.
    #[test]
    #[ignore = "reads a regen's merged Oblivion source and the installed Fallout4.esm"]
    fn installed_oblivion_translates_without_losing_records() {
        let path = |key: &str| std::path::PathBuf::from(std::env::var(key).unwrap_or_else(|_| panic!("set {key}")));
        let source = Arc::new(Plugin::open(&path("OBLIVION_MERGED_SOURCE")).unwrap());
        let fallout4 = Arc::new(Plugin::open(&path("FO4_DATA").join("Fallout4.esm")).unwrap());
        let config = RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "Oblivion.esm".into(), target_localized: false };
        let mut world = World::new(config, source.clone(), false, Default::default(), vec![], vec![fallout4]).unwrap();
        let (output, ran) = translate(&mut world, Options { whole_plugin: true, use_base_game_assets: true, ..Options::default() });
        let mut tally = std::collections::BTreeMap::<String, usize>::new();
        for warning in &ran.report.warnings {
            let shape: String = warning.chars().map(|c| if c.is_ascii_hexdigit() && !c.is_ascii_lowercase() { '#' } else { c }).take(150).collect();
            *tally.entry(shape).or_default() += 1;
        }
        let mut tally: Vec<_> = tally.into_iter().collect();
        tally.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        println!("{} added, {} failed", output.added.len(), ran.report.totals.failed);
        for (shape, count) in tally.iter().take(60) { println!("{count:6} {shape}"); }
        let count = |sig: &[u8; 4]| output.added.iter().filter(|r| r.sig == *sig).count();
        for sig in [b"LTEX", b"GRAS", b"LAND", b"LIGH", b"BOOK", b"ENCH", b"WEAP", b"ARMO", b"AMMO", b"DOOR", b"CONT"] {
            println!("{} {} of {}", String::from_utf8_lossy(sig), count(sig), source.form_ids(sig).len());
        }
        let written: std::collections::HashSet<u32> = output.added.iter().filter(|r| r.sig == *b"LTEX").map(|r| r.form_id).collect();
        let (mut links, mut empty) = (0, 0);
        for land in output.added.iter().filter(|r| r.sig == *b"LAND") {
            for head in land.subs.iter().filter(|s| matches!(&s.sig, b"BTXT" | b"ATXT")) {
                links += 1;
                empty += usize::from(!written.contains(&u32::from_le_bytes(head.data[..4].try_into().unwrap())));
            }
            assert_eq!(land.subs.iter().filter(|s| s.sig == *b"BTXT").count(), 4, "LAND {:08X}", land.form_id);
        }
        println!("{links} land texture links, {empty} name no written LTEX");
        assert_eq!(empty, 0);
        assert_eq!((count(b"LTEX"), count(b"GRAS")), (source.form_ids(b"LTEX").len(), source.form_ids(b"GRAS").len()));
    }

    #[test]
    fn generated_terrain_links_and_land_bindings_use_shared_reserved_allocator() {
        use conv_rules_legacy::translate::oblivion::terrain::{self, GeneratedLink, GeneratedRecord, LinkTarget, Plan};
        let sources = [
            record(b"LTEX", 0x800, vec![(b"EDID", b"Soil\0".to_vec())]),
            record(b"STAT", 0x801, vec![(b"MODL", b"static.nif\0".to_vec())]),
            record(b"LAND", 0x900, vec![(b"BTXT", [0x800u32.to_le_bytes(), [0; 4]].concat())]),
        ];
        let mut world = oblivion_world(&sources);
        let make = |key: &str, sig: &[u8; 4], subs| GeneratedRecord { key: key.into(), signature: *sig, subs, links: vec![] };
        let mut ltex = make("material/soil", b"LTEX", vec![Sub { sig: *b"TNAM", data: vec![0; 4] }, Sub { sig: *b"GNAM", data: vec![0; 4] }]);
        ltex.links = vec![GeneratedLink { sub: 0, target: LinkTarget::Generated("texture/soil".into()) }, GeneratedLink { sub: 1, target: LinkTarget::Generated("grass/forest/0".into()) }];
        let plan = Plan { records: vec![
            make("texture/soil", b"TXST", vec![Sub { sig: *b"OBND", data: vec![0; 12] }]),
            ltex,
            make("grass/forest/0", b"GRAS", vec![Sub { sig: *b"OBND", data: vec![0; 12] }, Sub { sig: *b"MODL", data: b"grass.nif\0".to_vec() }, Sub { sig: *b"DATA", data: vec![0; 32] }]),
        ], source_ltex: vec![(world.source_key(0x800).unwrap(), "material/soil".into())] };
        terrain::install(&mut world, plan.clone());
        let vanilla = conv_translate::site::FormKey { plugin: world.names.intern("Fallout4.esm"), local: 0x999 };
        let (output, _) = translate(&mut world, Options { reservations: vec![0xFF_FFFF], use_base_game_assets: true,
            preflight: vec![PreflightRow { editor_id: "Soil".into(), target: vanilla, sig: *b"LTEX" }], ..Options::default() });
        let bindings = terrain::bindings(&world).unwrap();
        assert_eq!(bindings["grass/forest/0"].local, 0xFF_FFFE);
        assert_eq!(bindings["material/soil"].local, 0xFF_FFFD);
        assert_eq!(bindings["texture/soil"].local, 0xFF_FFFC);
        let ltex = output.added.iter().find(|r| r.sig == *b"LTEX").unwrap();
        assert_eq!(ltex.first(b"TNAM"), Some(0x01FF_FFFCu32.to_le_bytes().as_slice()));
        assert_eq!(ltex.first(b"GNAM"), Some(0x01FF_FFFEu32.to_le_bytes().as_slice()));
        let land = output.added.iter().find(|r| r.sig == *b"LAND").unwrap();
        assert_eq!(&land.first(b"BTXT").unwrap()[..4], &0x01FF_FFFDu32.to_le_bytes());
        assert!(output.added.iter().any(|r| r.sig == *b"STAT" && r.form_id == 0x0100_0801));
        let roundtrip = Plugin::from_records("ImperialCity.esm", &["Fallout4.esm"], &output.added).unwrap();
        assert_eq!(roundtrip.masters, ["Fallout4.esm"]);
        assert_eq!(roundtrip.read(0x01FF_FFFD).unwrap().first(b"TNAM"), Some(0x01FF_FFFCu32.to_le_bytes().as_slice()));
        assert_eq!(roundtrip.sig(0x01FF_FFFC), Some(*b"TXST"));
        assert_eq!(roundtrip.sig(0x01FF_FFFE), Some(*b"GRAS"));
        let mut second = oblivion_world(&sources);
        let mut reversed = plan;
        reversed.records.reverse();
        terrain::install(&mut second, reversed);
        translate(&mut second, Options { reservations: vec![0xFF_FFFF], ..Options::default() });
        assert_eq!(terrain::bindings(&world), terrain::bindings(&second));
    }

    #[test]
    fn generated_terrain_rejects_duplicate_conflicting_and_raw_links_before_emission() {
        use conv_rules_legacy::translate::oblivion::terrain::{self, GeneratedLink, GeneratedRecord, LinkTarget, Plan};
        let mut world = oblivion_world(&[record(b"LTEX", 0x800, vec![])]);
        let source = world.source_key(0x800).unwrap();
        let texture = GeneratedRecord { key: "texture/soil".into(), signature: *b"TXST", subs: vec![Sub { sig: *b"OBND", data: vec![0; 12] }], links: vec![] };
        let ltex = GeneratedRecord { key: "material/soil".into(), signature: *b"LTEX", subs: vec![Sub { sig: *b"TNAM", data: vec![0; 4] }],
            links: vec![GeneratedLink { sub: 0, target: LinkTarget::Generated(texture.key.clone()) }] };
        let valid = Plan { records: vec![texture.clone(), ltex], source_ltex: vec![(source, "material/soil".into())] };
        let mut duplicate = valid.clone();
        duplicate.records.push(texture);
        let mut duplicate_source = valid.clone();
        duplicate_source.source_ltex.push((source, "material/soil".into()));
        let mut raw = valid.clone();
        raw.records[1].links.clear();
        let mut wrong_type = valid.clone();
        wrong_type.records[1].links[0].target = LinkTarget::Generated("material/soil".into());
        for (plan, message) in [(duplicate, "duplicate key"), (duplicate_source, "conflicting source"), (raw, "untyped FormID"), (wrong_type, "wrong-signature")] {
            terrain::install(&mut world, plan);
            let target = Plugin::from_records("ImperialCity.esm", &["Fallout4.esm"], &[]).unwrap();
            let mut out = conv_core::world::World::new(target, vec![], Some(world.source.clone()));
            let mut emitter = Emitter::new("fo4", &["Fallout4.esm".into()], None);
            let failure = run(&mut world, &Options::default(), &mut out, &mut emitter, &mut |_, _, _| {}).err().unwrap();
            assert!(failure.to_string().contains(message), "{failure}");
            assert!(out.into_output().added.is_empty());
            assert!(terrain::bindings(&world).is_none());
        }
        world.mapper.insert(source, conv_translate::site::FormKey { plugin: world.names.intern("Fallout4.esm"), local: 0x999 });
        terrain::install(&mut world, valid);
        let target = Plugin::from_records("ImperialCity.esm", &[], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, vec![], Some(world.source.clone()));
        let mut emitter = Emitter::new("fo4", &[], None);
        let failure = run(&mut world, &Options::default(), &mut out, &mut emitter, &mut |_, _, _| {}).err().unwrap();
        assert!(failure.to_string().contains("conflicting source"));
    }

    #[test]
    fn generated_records_reserve_master_owned_winners_in_load_order_snapshots() {
        use conv_rules_legacy::translate::oblivion::terrain::{self, GeneratedRecord, Plan};
        let records = [record(b"STAT", 0x800, vec![(b"MODL", b"static.nif\0".to_vec())])];
        let original = Arc::new(Plugin::from_records("Oblivion.esm", &[], &records).unwrap());
        let source = Arc::new(Plugin::from_records("AltarESPMain.esp", &["Oblivion.esm"], &records).unwrap());
        assert_eq!(source.own_object_ids().count(), 0);
        let mut world = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "ImperialCity.esm".into(), target_localized: false },
            source, false, Default::default(), vec![original], vec![]).unwrap();
        terrain::install(&mut world, Plan { records: vec![GeneratedRecord { key: "texture/soil".into(), signature: *b"TXST",
            subs: vec![Sub { sig: *b"OBND", data: vec![0; 12] }], links: vec![] }], source_ltex: vec![] });
        let (output, _) = translate(&mut world, Options::default());
        assert_eq!(terrain::bindings(&world).unwrap()["texture/soil"].local, 0xFF_FFFF);
        assert!(output.added.iter().any(|record| record.sig == *b"STAT" && record.form_id == 0x0100_0800));
        assert!(output.added.iter().any(|record| record.sig == *b"TXST" && record.form_id == 0x01FF_FFFF));
    }

    /// Real FO4 creatures of every family through the fo4:starfield fence. A skipped race (the vertibird) drops with its
    /// reason. `B21_CREATURES_OUT` also writes the output plugin there.
    #[test]
    #[ignore = "set FO4_ESM and STARFIELD_ESM to the installed masters"]
    fn fo4_creatures_translate_onto_starfield_creature_templates() {
        use conv_rules_starfield::fo4_starfield::creature;
        let open = |var: &str| Plugin::open(std::path::Path::new(&std::env::var(var).unwrap_or_else(|_| panic!("{var}")))).unwrap();
        let (fo4, starfield) = (open("FO4_ESM"), open("STARFIELD_ESM"));
        let edid = |r: &Rec| r.first(b"EDID").map(|e| String::from_utf8_lossy(e.strip_suffix(&[0]).unwrap_or(e)).into_owned()).unwrap_or_default();
        let u32_of = |d: &[u8]| u32::from_le_bytes(d[..4].try_into().unwrap());
        let races = ["RadRoachRace", "MoleratRace", "DeathclawRace", "SynthGen2Race", "BloatflyRace", "TurretBubbleRace"];
        // Each race, its skin ARMO + ARMAs and its first NPC_; VertibirdRace (skipped) and EncRaider02b (a human).
        let vertibird = fo4.form_ids(b"RACE").iter().copied().find(|id| edid(&fo4.read(*id).unwrap()) == "VertibirdRace").unwrap();
        let mut ids = vec![vertibird, 0x1E7429];
        let race_ids: Vec<u32> = fo4.form_ids(b"RACE").iter().copied().filter(|id| races.iter().any(|r| r.eq_ignore_ascii_case(&edid(&fo4.read(*id).unwrap())))).collect();
        assert_eq!(race_ids.len(), races.len());
        for race in &race_ids {
            ids.push(*race);
            ids.extend(creature::race_heads(&fo4.read(*race).unwrap()));
            let skin = u32_of(fo4.read(*race).unwrap().first(b"WNAM").unwrap());
            ids.push(skin);
            ids.extend(fo4.read(skin).unwrap().subs.iter().filter(|s| s.sig == *b"MODL" && s.data.len() == 4).map(|s| u32_of(&s.data)));
            let npc = fo4.form_ids(b"NPC_").iter().copied().find(|id| fo4.read(*id).unwrap().first(b"RNAM").map(u32_of) == Some(*race)).unwrap();
            ids.push(npc);
        }
        ids.sort();
        ids.dedup();
        let records: Vec<Rec> = ids.iter().map(|id| fo4.read(*id).unwrap()).collect();
        let source = Arc::new(Plugin::from_records("Fallout4.esm", &[], &records).unwrap());
        let config = RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Radroach.esm".into(), target_localized: true };
        let mut world = World::new(config, source.clone(), false, Default::default(), vec![], vec![Arc::new(starfield)]).unwrap();
        let target = Plugin::from_records("Radroach.esm", &["Starfield.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(source));
        let mut emitter = Emitter::new("starfield", &["Starfield.esm".into()], None);
        let exclude = vec![*b"RACE", *b"NPC_", *b"ARMO", *b"ARMA", *b"HDPT"];
        let ran = run(&mut world, &Options { exclude, ..Options::default() }, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
        let output = out.into_output();
        eprintln!("warnings {:?}", ran.report.warnings);
        // The Gen2 synth skin wears its FO4 addons and then the race's head parts, rebuilt as ARMAs.
        let synth_race = fo4.read(race_ids.iter().copied().find(|id| edid(&fo4.read(*id).unwrap()) == "SynthGen2Race").unwrap()).unwrap();
        let heads = creature::race_heads(&synth_race);
        assert_eq!(heads.len(), 4, "SynthGen2Race male head parts");
        let skin = output.added.iter().find(|r| r.form_id & 0xFF_FFFF == u32_of(synth_race.first(b"WNAM").unwrap()) & 0xFF_FFFF).expect("synth skin");
        let worn: Vec<u32> = skin.subs.iter().filter(|s| s.sig == *b"MODL").map(|s| u32_of(&s.data) & 0xFF_FFFF).collect();
        assert!(heads.iter().all(|h| worn.contains(&(h & 0xFF_FFFF))), "skin addons {worn:06X?} lack the heads {heads:06X?}");
        for head in &heads {
            let arma = output.added.iter().find(|r| r.form_id & 0xFF_FFFF == head & 0xFF_FFFF).unwrap_or_else(|| panic!("head {head:06X} not converted"));
            assert_eq!(arma.sig, *b"ARMA", "{}", edid(arma));
            let model = fo4.read(*head).unwrap().first(b"MODL").unwrap().to_vec();
            assert_eq!(arma.first(b"MOD6"), Some(&model[..]), "{}", edid(arma));
            assert_eq!(arma.first(b"RNAM").map(u32_of).map(|r| r & 0xFF_FFFF), Some(synth_race.form_id & 0xFF_FFFF), "{} is the synth race's", edid(arma));
        }
        let sigs: Vec<Sig> = output.added.iter().map(|r| r.sig).collect();
        eprintln!("added {:?} decisions {:?}", sigs.iter().map(|s| String::from_utf8_lossy(s).into_owned()).collect::<Vec<_>>(), ran.report.decisions.iter().map(|d| (d.kind, &d.message)).collect::<Vec<_>>());
        assert_eq!(sigs.iter().filter(|s| **s == *b"NPC_").count(), races.len(), "one NPC_ per admitted race, the human stays fenced");
        assert!(
            ran.report.decisions.iter().any(|d| d.kind == "creature_race_skipped" && d.message.contains("vertibird")),
            "the vertibird race drops with its reason"
        );
        assert!(!output.added.iter().any(|r| edid(r) == "VertibirdRace"));
        let check_template = |rec: &Rec, template: u32| {
            let tpl = world.masters[0].read(template).unwrap();
            let vanilla: FxHashSet<Sig> = tpl.subs.iter().map(|s| s.sig).chain([*b"EDID", *b"FULL"]).collect();
            let extra: Vec<String> = rec.subs.iter().filter(|s| !vanilla.contains(&s.sig)).map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect();
            assert!(extra.is_empty(), "{} {} has non-template subrecords {extra:?}", String::from_utf8_lossy(&rec.sig), edid(rec));
            assert_eq!(rec.form_version, tpl.form_version, "{}", edid(rec));
        };
        for rec in &output.added {
            match &rec.sig {
                b"ARMO" => check_template(rec, 0x1D2F70),
                b"ARMA" => check_template(rec, 0x1D2F71),
                b"NPC_" => {
                    let fo4_rec = records.iter().find(|r| r.sig == *b"NPC_" && edid(r) == edid(rec)).unwrap();
                    let race = records.iter().find(|r| Some(r.form_id) == fo4_rec.first(b"RNAM").map(u32_of)).unwrap();
                    let family = creature::admitted(&edid(race)).unwrap().family;
                    check_template(rec, family.sf_npc());
                    if family == creature::Family::Turret {
                        let gun = rec.subs.iter().find(|s| s.sig == *b"CNTO").map(|s| u32_of(&s.data));
                        assert_eq!(gun, Some(0x17964A), "{}: no FO4 gun in the source, the template's stays", edid(rec));
                    }
                    let (ours, theirs) = (rec.first(b"ACBS").unwrap(), fo4_rec.first(b"ACBS").unwrap());
                    let fo4_templated = u16::from_le_bytes([theirs[14], theirs[15]]);
                    if fo4_templated & 0x02 == 0 {
                        assert_eq!(ours[4..12], theirs[4..12], "{}: FO4 level fields", edid(rec));
                    }
                    if fo4_templated & 0x10 == 0 {
                        assert_eq!(rec.first(b"AIDT").unwrap()[..2], fo4_rec.first(b"AIDT").unwrap()[..2], "{}: aggression + confidence", edid(rec));
                    }
                    let health = rec.first(b"PRPS").unwrap().chunks_exact(12).find(|r| r[..4] == 0x2D4u32.to_le_bytes()).map(|r| f32::from_le_bytes(r[4..8].try_into().unwrap()));
                    eprintln!("{}: level {} health {health:?} aggression {}", edid(rec), i16::from_le_bytes([ours[6], ours[7]]), rec.first(b"AIDT").unwrap()[0]);
                }
                _ => {}
            }
        }
        let zstr = |s: &str| [s.as_bytes(), &[0]].concat();
        for name in races {
            let c = creature::admitted(name).unwrap();
            let rec = output.added.iter().find(|r| r.sig == *b"RACE" && edid(r).eq_ignore_ascii_case(name)).unwrap_or_else(|| panic!("no {name}"));
            check_template(rec, c.family.sf_race());
            assert_eq!(rec.first(b"ANAM"), Some(&zstr(&c.skeleton_nif())[..]), "{name}");
            assert_eq!(rec.first(b"NAM5"), Some(&zstr(&c.skeleton_rig())[..]), "{name}");
            let graphs: Vec<&[u8]> = rec.subs.iter().filter(|s| s.sig == *b"SGNM").map(|s| s.data.as_slice()).collect();
            assert!(!graphs.is_empty() && graphs.iter().all(|g| g.eq_ignore_ascii_case(&zstr(c.family.graph()))), "{name}: only {} blocks", c.family.graph());
            assert!(rec.subs.iter().filter(|s| s.sig == *b"SAPT").all(|s| s.data == zstr(&c.animations())), "{name}: blocks search our clips");
            let events: Vec<String> = rec.subs.iter().filter(|s| s.sig == *b"ATKE").map(|s| String::from_utf8_lossy(s.data.strip_suffix(&[0]).unwrap_or(&s.data)).into_owned()).collect();
            let melee = c.family != creature::Family::Turret;
            assert!(events.is_empty() != melee && events.iter().all(|e| creature::ATTACK_TAGS.contains(&e.as_str())), "{name}: attacks {events:?}");
            eprintln!("{name} -> {:?} {:06X}: attacks {events:?}", c.family, c.family.sf_race());
        }
        if let Ok(path) = std::env::var("B21_CREATURES_OUT") {
            let plugin = Plugin::from_records("Creatures.esm", &["Starfield.esm"], &output.added).unwrap();
            std::fs::write(path, plugin.bytes()).unwrap();
        }
    }

    /// Every FO4 human NPC_ (Human, Ghoul and their child races) with the outfits, item lists and armor they reach,
    /// through the fo4:starfield fence. `B21_HUMANS_OUT` also writes the output plugin there.
    #[test]
    #[ignore = "set FO4_ESM and STARFIELD_ESM to the installed masters"]
    fn fo4_humans_translate_onto_starfield_npc_and_clothing_templates() {
        use conv_rules_starfield::fo4_starfield::npc::{self, FACEGEN_ALIAS, HUMAN_RACES};
        use rustc_hash::FxHashMap;
        use std::collections::BTreeMap;
        let open = |var: &str| Plugin::open(std::path::Path::new(&std::env::var(var).unwrap_or_else(|_| panic!("{var}")))).unwrap();
        let (fo4, starfield) = (open("FO4_ESM"), open("STARFIELD_ESM"));
        let edid = |r: &Rec| r.subs.iter().find(|s| s.sig == *b"EDID").map(|s| String::from_utf8_lossy(&s.data).trim_end_matches('\0').to_string()).unwrap_or_default();
        let u32_of = |r: &Rec, sig: &Sig| r.subs.iter().find(|s| s.sig == *sig).and_then(|s| s.data.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
        let sigs_in: [&Sig; 9] = [b"RACE", b"NPC_", b"ARMO", b"ARMA", b"OTFT", b"LVLI", b"LVLN", b"CLFM", b"FACT"];
        let records: Vec<Rec> = sigs_in.iter().flat_map(|sig| fo4.form_ids(sig)).map(|id| fo4.read(*id).unwrap()).collect();
        let races: FxHashSet<u32> = fo4.form_ids(b"RACE").iter().copied().filter(|id| HUMAN_RACES.iter().any(|(e, ..)| edid(&fo4.read(*id).unwrap()) == *e)).collect();
        let tpta = |r: &Rec, off: usize| r.subs.iter().find(|s| s.sig == *b"TPTA").and_then(|s| s.data.get(off..off + 4)).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
        let plain: Vec<String> = fo4
            .form_ids(b"NPC_")
            .iter()
            .map(|id| fo4.read(*id).unwrap())
            .filter(|r| u32_of(r, b"RNAM").is_some_and(|race| races.contains(&race)) && r.form_id != 7 && !tpta(r, 4).is_some_and(|s| s != 0 && tpta(r, 8) == Some(s)))
            .map(|r| edid(&r))
            .collect();
        let source = Arc::new(Plugin::from_records("Fallout4.esm", &[], &records).unwrap());
        let config = RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Humans.esm".into(), target_localized: true };
        let mut world = World::new(config, source.clone(), false, Default::default(), vec![], vec![Arc::new(starfield)]).unwrap();
        let extracted = std::path::PathBuf::from(std::env::var("STARFIELD_EXTRACTED_DIR").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/starfield").into()));
        let nif_dir = extracted.join("meshes/actors/character/facegendata/facegeom/starfield.esm");
        let baked: Vec<u32> = std::fs::read_dir(&nif_dir).unwrap().filter_map(|e| u32::from_str_radix(e.ok()?.path().file_stem()?.to_str()?, 16).ok()).collect();
        world.registries.insert(npc::FACEGEN_NIFS_REGISTRY, baked.clone());
        let target = Plugin::from_records("Humans.esm", &["Starfield.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(source));
        let mut emitter = Emitter::new("starfield", &["Starfield.esm".into()], None);
        let exclude = vec![*b"RACE", *b"NPC_", *b"ARMO", *b"ARMA", *b"LVLN", *b"CLFM", *b"FACT"];
        let ran = run(&mut world, &Options { exclude, ..Options::default() }, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
        let output = out.into_output();
        let by_id: FxHashMap<u32, &Rec> = output.added.iter().map(|r| (r.form_id, r)).collect();
        let by_edid = |e: &str| output.added.iter().find(|r| edid(r) == e).unwrap_or_else(|| panic!("no {e}"));
        let sigs = |r: &Rec| r.subs.iter().map(|s| s.sig).collect::<FxHashSet<Sig>>();
        let vanilla = |local: u32| world.masters[0].read(local).unwrap();
        let same_face = |ours: &Rec, preset: &Rec| {
            [b"PNAM", b"FMRI", b"FMRG", b"STON", b"HCOL", b"MRSV"].iter().all(|sig| ours.subs.iter().filter(|s| s.sig == **sig).map(|s| &s.data).eq(preset.subs.iter().filter(|s| s.sig == **sig).map(|s| &s.data)))
        };
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for r in &output.added {
            *counts.entry(String::from_utf8_lossy(&r.sig).into_owned()).or_default() += 1;
        }
        let mut skipped: BTreeMap<&str, usize> = BTreeMap::new();
        for d in ran.report.decisions.iter().filter(|d| ["power_armor_frame", "armor_no_starfield_slot", "npc_face_pool_empty", "npc_template_missing", "npc_face_template_missing"].contains(&d.kind)) {
            *skipped.entry(d.kind).or_default() += 1;
        }
        eprintln!("added {counts:?}\nskipped {skipped:?}\nwarnings {}", ran.report.warnings.len());

        // Every plain human NPC_: the template's subrecords + its face, the face copied verbatim.
        let pool = npc::face_pool(&world.masters[0], Some(&baked));
        let facegen: FxHashMap<u32, serde_json::Value> = ran.report.decisions.iter().filter(|d| d.kind == FACEGEN_ALIAS).map(|d| serde_json::from_str::<serde_json::Value>(&d.message).unwrap()).map(|a| (a["target_local"].as_u64().unwrap() as u32, a)).collect();
        let mut missing_nifs = FxHashSet::default();
        let mut faces = FxHashSet::default();
        for eid in &plain {
            let rec = by_edid(eid);
            let race = u32_of(rec, b"RNAM").unwrap();
            let child = race == npc::SF_CHILD_RACE;
            assert!(child || race == npc::SF_HUMAN_RACE, "{eid}: race {race:08X}");
            let face = *pool.iter().find(|f| f.child == child && same_face(rec, &vanilla(f.local))).unwrap_or_else(|| panic!("{eid}: face from no preset"));
            let face_rec = vanilla(face.local);
            let tpl = vanilla(if child { npc::SF_CHILD_NPC } else { npc::SF_NPC });
            let allowed: FxHashSet<Sig> = sigs(&tpl).union(&sigs(&face_rec)).copied().chain([*b"EDID", *b"FULL", *b"DOFT"]).collect();
            let extra: Vec<_> = sigs(rec).difference(&allowed).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
            assert!(extra.is_empty(), "{eid}: non-template {extra:?}");
            assert_eq!(rec.form_version, tpl.form_version, "{eid}");
            faces.insert(face.local);
            match facegen.get(&(rec.form_id & 0xFF_FFFF)) {
                Some(alias) => {
                    assert!(!child && alias["target_plugin"] == "Humans.esm", "{eid}: alias {alias}");
                    let source = alias["source_local"].as_u64().unwrap() as u32;
                    assert!(same_face(rec, &vanilla(source)), "{eid}: alias names {source:06X}, not the face it wears");
                    if !source_vfs::is_file(&extracted.join(npc::facegen_path("Starfield.esm", source))) {
                        missing_nifs.insert(source);
                    }
                }
                None => assert!(child, "{eid}: an adult without a FaceGen alias"),
            }
            // Without a FO4 outfit the template's vanilla one stays.
            if let Some(outfit) = u32_of(rec, b"DOFT").filter(|o| o >> 24 != 0 || world.masters[0].sig(*o) != Some(*b"OTFT")) {
                let otft = by_id.get(&outfit).filter(|r| r.sig == *b"OTFT").unwrap_or_else(|| panic!("{eid}: outfit {outfit:08X} not converted"));
                let mut stack: Vec<u32> = otft.subs.iter().filter(|s| s.sig == *b"INAM").flat_map(|s| s.data.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap()))).collect();
                while let Some(item) = stack.pop() {
                    let item_rec = by_id.get(&item).unwrap_or_else(|| panic!("{eid}: outfit entry {item:08X} not converted"));
                    match &item_rec.sig {
                        b"LVLI" => stack.extend(item_rec.subs.iter().filter(|s| s.sig == *b"LVLO").map(|s| u32::from_le_bytes(s.data[4..8].try_into().unwrap()))),
                        b"ARMO" => {
                            for addon in item_rec.subs.iter().filter(|s| s.sig == *b"MODL").map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())) {
                                assert!(by_id.get(&addon).is_some_and(|a| a.sig == *b"ARMA"), "{eid}: {} addon {addon:08X} not converted", edid(item_rec));
                            }
                            assert_ne!(u32_of(item_rec, b"BO64"), Some(0), "{eid}: {} takes no slot", edid(item_rec));
                        }
                        sig => panic!("{eid}: outfit entry {item:08X} is a {}", String::from_utf8_lossy(sig)),
                    }
                }
            }
        }
        eprintln!("{} plain humans wear {} distinct faces; faces without a vanilla NIF {missing_nifs:06X?}", plain.len(), faces.len());
        assert!(missing_nifs.is_empty(), "face presets without a baked FaceGen NIF");
        assert!(plain.iter().any(|e| u32_of(by_edid(e), b"RNAM") == Some(npc::SF_CHILD_RACE)), "children are on ChildRace");
        let out_edids: FxHashSet<String> = output.added.iter().filter(|r| r.sig == *b"NPC_").map(edid).collect();
        let unconverted: Vec<String> = fo4.form_ids(b"NPC_").iter().map(|id| fo4.read(*id).unwrap()).filter(|r| u32_of(r, b"RNAM").is_some_and(|race| races.contains(&race))).map(|r| edid(&r)).filter(|e| !out_edids.contains(e)).collect();
        eprintln!("leveled NPC_s {}; human-race NPC_s not converted {} e.g. {:?}", counts["NPC_"] - plain.len(), unconverted.len(), &unconverted[..unconverted.len().min(8)]);
        assert!(skipped.get("power_armor_frame").is_some_and(|n| *n > 0), "power armor frames are skipped with a reason");

        let face_of = |e: &str| *pool.iter().find(|f| same_face(by_edid(e), &vanilla(f.local))).unwrap();
        for e in ["PrestonGarvey", "Sturges", "MarcyLong", "JunLong", "MamaMurphy", "EncRaider01Template", "Hancock", "EncGunner01Template"] {
            eprintln!("{e} -> face {:06X?}", face_of(e));
        }
        assert!(face_of("Hancock").old, "a ghoul wears an old-bracket face");
        assert!(face_of("MamaMurphy").female && !face_of("PrestonGarvey").female);
        for (eid, tpl) in [("Outfit_Raider", npc::SF_OUTFIT), ("LLI_Armor_Raider", npc::SF_ITEM_LIST), ("Armor_Raider_Underwear", npc::SF_BODY_ARMOR), ("ArmorPrestonGarveyOutfit", npc::SF_BODY_ARMOR), ("ArmorPrestonGarveyHat", npc::SF_HAT_ARMOR), ("AA_Underwear_Raider", npc::SF_ADDON), ("AAPrestonGarveyTorso", npc::SF_ADDON), ("AAPrestonHat", npc::SF_ADDON)] {
            let rec = by_edid(eid);
            let allowed: FxHashSet<Sig> = sigs(&vanilla(tpl)).into_iter().chain([*b"EDID", *b"FULL"]).collect();
            let extra: Vec<_> = sigs(rec).difference(&allowed).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
            assert!(extra.is_empty(), "{eid}: non-template {extra:?}");
            assert_eq!(rec.form_version, vanilla(tpl).form_version, "{eid}");
        }
        let model = by_edid("AA_Underwear_Raider").subs.iter().find(|s| s.sig == *b"MOD2").unwrap();
        assert_eq!(model.data, b"Armor\\Raider02\\Raider02BaseArmor.nif\0");
        if let Ok(path) = std::env::var("B21_HUMANS_OUT") {
            let plugin = Plugin::from_records("Humans.esm", &["Starfield.esm"], &output.added).unwrap();
            std::fs::write(path, plugin.bytes()).unwrap();
        }
    }

    /// FO4 power armor through the fo4:starfield fence as wearable armour: each piece is an ARMO on its slot-table
    /// template with one ARMA naming a FO4 PA mesh in `FO4_EXTRACTED_DIR` (default `extracted/fo4`). Frames are skipped.
    #[test]
    #[ignore = "set FO4_ESM and STARFIELD_ESM to the installed masters"]
    fn fo4_power_armor_translates_onto_starfield_spacesuit_templates() {
        use conv_rules_starfield::fo4_starfield::power_armor::{self, Piece};
        use rustc_hash::FxHashMap;
        use std::collections::BTreeMap;
        let open = |var: &str| Plugin::open(std::path::Path::new(&std::env::var(var).unwrap_or_else(|_| panic!("{var}")))).unwrap();
        let (fo4, starfield) = (open("FO4_ESM"), open("STARFIELD_ESM"));
        let edid = |r: &Rec| r.first(b"EDID").map(|e| String::from_utf8_lossy(e.strip_suffix(&[0]).unwrap_or(e)).into_owned()).unwrap_or_default();
        let u32_of = |r: &Rec, sig: &Sig| r.first(sig).and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
        let sigs_in: [&Sig; 7] = [b"RACE", b"NPC_", b"ARMO", b"ARMA", b"OMOD", b"OTFT", b"LVLI"];
        let records: Vec<Rec> = sigs_in.iter().flat_map(|sig| fo4.form_ids(sig)).map(|id| fo4.read(*id).unwrap()).collect();
        let source = Arc::new(Plugin::from_records("Fallout4.esm", &[], &records).unwrap());
        let config = RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "PowerArmor.esm".into(), target_localized: true };
        let mut world = World::new(config, source.clone(), false, Default::default(), vec![], vec![Arc::new(starfield)]).unwrap();
        let target = Plugin::from_records("PowerArmor.esm", &["Starfield.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(source));
        let mut emitter = Emitter::new("starfield", &["Starfield.esm".into()], None);
        let exclude = vec![*b"RACE", *b"NPC_", *b"ARMO", *b"ARMA", *b"OMOD", *b"LVLN", *b"CLFM", *b"FACT"];
        let ran = run(&mut world, &Options { exclude, ..Options::default() }, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
        let output = out.into_output();
        let by_id: FxHashMap<u32, &Rec> = output.added.iter().map(|r| (r.form_id, r)).collect();
        assert_eq!(by_id.len(), output.added.len(), "each FormID once (the OMOD-sourced ARMAs replace their copy)");
        let by_edid = |e: &str| output.added.iter().find(|r| edid(r) == e);
        let fo4_by_edid = |e: &str| fo4.form_ids(b"ARMO").iter().map(|id| fo4.read(*id).unwrap()).find(|r| edid(r) == e).unwrap_or_else(|| panic!("FO4 has no {e}"));
        let extracted = std::path::PathBuf::from(std::env::var("FO4_EXTRACTED_DIR").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/fo4").into()));

        let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
        for d in ran.report.decisions.iter().filter(|d| d.kind.starts_with("power_armor")) {
            *skipped.entry(format!("{}: {}", d.kind, d.message)).or_default() += 1;
        }
        let pa_armo = output.added.iter().filter(|r| r.sig == *b"ARMO" && edid(r).starts_with("Armor_Power_")).count();
        eprintln!("PA ARMO converted {pa_armo}, skipped {skipped:?}");
        assert!(skipped.keys().any(|k| k.starts_with("power_armor_frame")), "frames are skipped with a reason");
        assert!(by_edid("ArmorPoweredFrame").is_none(), "no frame ARMO");

        let pieces = [("Torso", Piece::Torso), ("ArmLeft", Piece::LeftArm), ("ArmRight", Piece::RightArm), ("LegLeft", Piece::LeftLeg), ("LegRight", Piece::RightLeg), ("Helm", Piece::Helmet)];
        for set in ["T45", "T60", "X01", "Raider"] {
            for (name, piece) in pieces {
                let eid = format!("Armor_Power_{set}_{name}");
                let rec = by_edid(&eid).unwrap_or_else(|| panic!("{eid} not converted"));
                let source = fo4_by_edid(&eid);
                let tpl = world.masters[0].read(power_armor::armor_template(piece)).unwrap();
                let allowed: FxHashSet<Sig> = tpl.subs.iter().map(|s| s.sig).chain([*b"EDID", *b"FULL"]).collect();
                let extra: Vec<String> = rec.subs.iter().filter(|s| !allowed.contains(&s.sig)).map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect();
                assert!(extra.is_empty(), "{eid}: non-template {extra:?}");
                assert_eq!(rec.first(b"BO64").map(|d| u64::from_le_bytes(d.try_into().unwrap())), Some(power_armor::sf_slots(piece)), "{eid} slot");
                assert_eq!(rec.first(b"FNAM").and_then(|d| d.get(..2)), source.first(b"FNAM").and_then(|d| d.get(..2)), "{eid} armor rating");
                assert_eq!(rec.first(b"DATA"), source.first(b"DATA"), "{eid} value/weight/health");
                let addons: Vec<u32> = rec.subs.iter().filter(|s| s.sig == *b"MODL").map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())).collect();
                assert_eq!(addons.len(), 1, "{eid} wears one addon");
                let arma = by_id.get(&addons[0]).filter(|a| a.sig == *b"ARMA").unwrap_or_else(|| panic!("{eid}: addon {:08X} is no converted ARMA", addons[0]));
                let model = arma.first(b"MOD2").map(|m| String::from_utf8_lossy(m.strip_suffix(&[0]).unwrap_or(m)).into_owned()).unwrap_or_default();
                assert!(model.to_ascii_lowercase().starts_with("actors\\powerarmor\\characterassets\\mods\\pa_"), "{eid}: model {model}");
                assert!(extracted.join("meshes").join(model.replace('\\', "/")).is_file(), "{eid}: {model} is not in {}", extracted.display());
                assert_eq!(arma.first(b"BO64").map(|d| u64::from_le_bytes(d.try_into().unwrap())), Some(power_armor::sf_slots(piece)), "{eid} addon slot");
                assert_eq!(u32_of(arma, b"RNAM"), Some(conv_rules_starfield::fo4_starfield::npc::SF_HUMAN_RACE), "{eid} addon is for Starfield humans");
                eprintln!("{eid} -> {} -> {model}", edid(arma));
            }
        }

        let pa_lists: Vec<&Rec> = output
            .added
            .iter()
            .filter(|r| r.sig == *b"LVLI")
            .filter(|r| r.subs.iter().filter(|s| s.sig == *b"LVLO").any(|s| by_id.get(&u32::from_le_bytes(s.data[4..8].try_into().unwrap())).is_some_and(|e| e.sig == *b"ARMO" && edid(e).starts_with("Armor_Power_"))))
            .collect();
        assert!(!pa_lists.is_empty(), "no item list holds a converted PA piece");
        for list in &pa_lists {
            for entry in list.subs.iter().filter(|s| s.sig == *b"LVLO").map(|s| u32::from_le_bytes(s.data[4..8].try_into().unwrap())) {
                assert!(by_id.contains_key(&entry), "{}: entry {entry:08X} not converted", edid(list));
            }
        }
        eprintln!("{} item lists hold PA pieces", pa_lists.len());
        if let Ok(path) = std::env::var("B21_POWER_ARMOR_OUT") {
            let plugin = Plugin::from_records("PowerArmor.esm", &["Starfield.esm"], &output.added).unwrap();
            std::fs::write(path, plugin.bytes()).unwrap();
        }
    }

    /// Every FO4 WEAP, its AMMO and their PROJ through the fo4:starfield fence onto Starfield templates (one sample per
    /// weapon type checked in detail). Weapon OMODs on a Starfield attach point convert; the rest drop with a reason.
    #[test]
    #[ignore = "set FO4_ESM and STARFIELD_ESM to the installed masters"]
    fn fo4_weapons_translate_onto_starfield_weapon_templates() {
        use conv_rules_starfield::fo4_starfield::weapon;
        let open = |var: &str| Plugin::open(std::path::Path::new(&std::env::var(var).unwrap_or_else(|_| panic!("{var}")))).unwrap();
        let (fo4, starfield) = (open("FO4_ESM"), open("STARFIELD_ESM"));
        let sigs: [&Sig; 7] = [b"WEAP", b"AMMO", b"PROJ", b"OMOD", b"KYWD", b"COBJ", b"DMGT"];
        let records: Vec<Rec> = sigs.iter().flat_map(|s| fo4.form_ids(s)).map(|id| fo4.read(*id).unwrap()).collect();
        let source = Arc::new(Plugin::from_records("Fallout4.esm", &[], &records).unwrap());
        let builds = weapon::admitted_builds(&source);
        let config = RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Weapons.esm".into(), target_localized: true };
        let mut world = World::new(config, source.clone(), false, Default::default(), vec![], vec![Arc::new(starfield)]).unwrap();
        let target = Plugin::from_records("Weapons.esm", &["Starfield.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(source.clone()));
        let mut emitter = Emitter::new("starfield", &["Starfield.esm".into()], None);
        let exclude = vec![*b"WEAP", *b"OMOD", *b"AMMO", *b"PROJ", *b"COBJ"];
        let ran = run(&mut world, &Options { exclude, ..Options::default() }, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
        let output = out.into_output();
        eprintln!("warnings {:?}", ran.report.warnings);
        let edid = |r: &Rec| r.first(b"EDID").map(|e| String::from_utf8_lossy(e.strip_suffix(&[0]).unwrap_or(e)).into_owned()).unwrap_or_default();
        let of = |sig: &Sig| output.added.iter().filter(|r| r.sig == *sig).collect::<Vec<&Rec>>();
        let by_edid = |sig: &Sig, name: &str| output.added.iter().find(|r| r.sig == *sig && edid(r) == name).unwrap_or_else(|| panic!("no {name}"));
        let u32_at = |d: &[u8], at: usize| u32::from_le_bytes(d[at..at + 4].try_into().unwrap());
        let vanilla = |local: u32| world.masters[0].read(local).unwrap();
        let fo4_weaps = fo4.form_ids(b"WEAP").len();
        assert_eq!(of(b"WEAP").len(), fo4_weaps, "every FO4 WEAP passes the fence");

        // Starfield WGEN type uses FO4's weapon-type enum (the knife's type is patched from FO4 DNAM).
        for (local, kind) in [(weapon::SF_UNARMED, 0), (weapon::SF_COMBAT_KNIFE, 2), (weapon::SF_RESCUE_AXE, 3), (weapon::SF_ECLIPTIC, 9), (weapon::SF_FRAG_GRENADE, 10), (weapon::SF_FRAG_MINE, 11)] {
            assert_eq!(u32_at(vanilla(local).first(b"WGEN").unwrap(), 0), kind, "{local:06X} WGEN type");
        }

        let always: [Sig; 22] = [
            *b"ODTY", *b"MODL", *b"FLLD", *b"ETYP", *b"KWDA", *b"NNAM", *b"WAIM", *b"WAM2", *b"WAUD", *b"WTUR", *b"WCHG", *b"WDMG", *b"WFIR", *b"WFLG", *b"WGEN",
            *b"WMEL", *b"QNAM", *b"WRLO", *b"WVAR", *b"MOD4", *b"WVIS", *b"WTRM",
        ];
        let templates: Vec<u32> = [weapon::SF_ECLIPTIC, weapon::SF_COACHMAN, weapon::SF_MICROGUN, weapon::SF_ROCKETLAUNCHER, weapon::SF_SOLSTICE, weapon::SF_EQUINOX, weapon::SF_COMBAT_KNIFE, weapon::SF_RESCUE_AXE, weapon::SF_UNARMED, weapon::SF_FRAG_GRENADE, weapon::SF_FRAG_MINE]
            .into_iter()
            .chain(weapon::GRENADE_TEMPLATES.iter().chain(weapon::MINE_TEMPLATES).map(|(_, t)| *t))
            .collect();
        let identity = |r: &Rec| [b"WAUD", b"WVIS", b"PTT2", b"ETYP"].map(|s| r.first(s).map(<[u8]>::to_vec));
        let dropped: [Sig; 11] = [*b"EDID", *b"FULL", *b"DESC", *b"OBND", *b"DAMA", *b"APPR", *b"OBTE", *b"OBTF", *b"OBTS", *b"QUPA", *b"INRD"];
        let shape = |r: &Rec| r.subs.iter().map(|s| s.sig).filter(|s| !dropped.contains(s)).collect::<Vec<Sig>>();
        let on = |rec: &Rec, t: u32| {
            let tpl = vanilla(t);
            identity(&tpl) == identity(rec) && shape(&tpl) == shape(rec)
        };
        let template_of = |rec: &Rec| -> u32 { *templates.iter().find(|t| on(rec, **t)).unwrap_or_else(|| panic!("{}: no template matches", edid(rec))) };
        for rec in of(b"WEAP") {
            let name = edid(rec);
            let vanilla = vanilla(template_of(rec));
            // DAMA: the FO4 typed damage, which a template without one gains after WDMG.
            let allowed: FxHashSet<Sig> = vanilla.subs.iter().map(|s| s.sig).chain([*b"EDID", *b"DAMA", *b"APPR", *b"OBTE", *b"OBTF", *b"OBTS"]).collect();
            let sigs: FxHashSet<Sig> = rec.subs.iter().map(|s| s.sig).collect();
            let extra: Vec<String> = sigs.iter().filter(|s| !allowed.contains(*s)).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
            let missing: Vec<String> = always.iter().filter(|s| allowed.contains(*s) && !sigs.contains(*s)).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
            assert!(extra.is_empty() && missing.is_empty(), "{name}: extra {extra:?} missing {missing:?}");
            if let Some(at) = rec.subs.iter().position(|s| s.sig == *b"DAMA") {
                assert_eq!(rec.subs[at - 1].sig, *b"WDMG", "{name}: DAMA follows WDMG");
                assert_eq!(rec.subs[at].data.len() % 12, 0, "{name}: Starfield DAMA rows");
            }
            if let Some(at) = rec.subs.iter().position(|s| s.sig == *b"OBTE") {
                let block = &rec.subs[at..];
                let obts = block.iter().take_while(|s| s.sig != *b"STOP").filter(|s| s.sig == *b"OBTS").count() as u32;
                assert_eq!(u32_at(&rec.subs[at].data, 0), obts, "{name}: OBTE counts its OBTS");
                assert!(block.iter().any(|s| s.sig == *b"STOP"), "{name}: object templates end in STOP");
            }
            let obnd = rec.first(b"OBND").unwrap();
            assert_eq!(obnd.len(), 24, "{name}: Starfield OBND");
            assert_eq!(rec.form_version, vanilla.form_version, "{name}");
            let keywords: Vec<u32> = weapon::u32s(rec.first(b"KWDA").unwrap());
            assert_eq!(rec.first(b"KSIZ").map(|k| u32::from_le_bytes(k.try_into().unwrap())), Some(keywords.len() as u32), "{name}");
        }

        // One weapon per type: (EditorID, template, grip/anim keyword, type keyword).
        let samples = [
            ("PipeGun", weapon::SF_ECLIPTIC, 0x00E6C5, 0x04A0A0),
            ("10mm", weapon::SF_ECLIPTIC, 0x00E6C5, 0x04A0A0),
            ("HuntingRifle", weapon::SF_ECLIPTIC, 0x015EAD, 0x04A0A1),
            ("CombatShotgun", weapon::SF_COACHMAN, 0x015EAD, 0x226454),
            ("Minigun", weapon::SF_MICROGUN, 0x016759, 0x04A0A3),
            ("MissileLauncher", weapon::SF_ROCKETLAUNCHER, 0x01EC33, 0x04C922),
            ("LaserGun", weapon::SF_SOLSTICE, 0x00E6C5, 0x092A84),
            ("GatlingLaser", weapon::SF_EQUINOX, 0x016759, 0x04A0A3),
            ("Knife", weapon::SF_COMBAT_KNIFE, 0x00B0A1, 0x04A0A4),
            ("Sledgehammer", weapon::SF_RESCUE_AXE, 0x040DD3, 0x04A0A5),
            ("PowerFist", weapon::SF_COMBAT_KNIFE, 0x02405E, 0x05240E),
            ("HandySawLeft", weapon::SF_UNARMED, 0x00B0A1, 0x04A0A4),
            ("fragGrenade", weapon::SF_FRAG_GRENADE, 0x012345, 0x04A0A6),
            ("MolotovCocktail", 0x26F180, 0x012345, 0x04A0A6),
            ("fragMine", weapon::SF_FRAG_MINE, 0x0E56C4, 0x10C414),
            ("CryoMine", 0x389F34, 0x0E56C4, 0x10C414),
        ];
        for (name, template, grip, kind) in samples {
            let rec = by_edid(b"WEAP", name);
            assert!(on(rec, template), "{name} template");
            let keywords: Vec<u32> = weapon::u32s(rec.first(b"KWDA").unwrap());
            assert!(keywords.contains(&grip) && keywords.contains(&kind), "{name} keywords {keywords:06X?}");
            let build = builds.iter().find(|b| b.edid == name).unwrap();
            let model = [build.model().as_bytes(), &[0]].concat();
            if !build.model().is_empty() {
                assert_eq!(rec.first(b"MODL"), Some(&model[..]), "{name}");
                assert!(rec.first(b"MOD4").is_none_or(|m| m == &model[..]), "{name}: mines have no MOD4");
            }
            let wam2 = rec.first(b"WAM2").unwrap();
            let damage = f32::from_le_bytes(rec.first(b"WDMG").unwrap()[..4].try_into().unwrap());
            let dama = rec.first(b"DAMA").map(|d| u32_at(d, 4));
            eprintln!("{name}: model {} damage {damage} DAMA {dama:?} ammo {:08X} capacity {} projectile {:08X}", build.model(), u32_at(wam2, 0), u32_at(wam2, 4), u32_at(wam2, 12));
        }
        assert_eq!(u32_at(by_edid(b"WEAP", "Knife").first(b"WGEN").unwrap(), 0), 1, "FO4 OneHandSword");
        assert_eq!(by_edid(b"WEAP", "LaserGun").first(b"DAMA").map(|d| (u32_at(d, 0), u32_at(d, 4))), Some((0x060A81, 24)), "laser energy damage");

        for (gun, ammo, projectile) in [("10mm", "Ammo10mm", "Projectile10mm"), ("LaserGun", "AmmoFusionCell", "LaserRifleBeamRed"), ("MissileLauncher", "AmmoMissile", "MissileProjectile")] {
            let wam2 = by_edid(b"WEAP", gun).first(b"WAM2").unwrap();
            assert_eq!(u32_at(wam2, 0), by_edid(b"AMMO", ammo).form_id, "{gun} ammo");
            assert_eq!(u32_at(wam2, 8), 0, "{gun}: no vanilla ammo list");
            assert_eq!(u32_at(wam2, 12), by_edid(b"PROJ", projectile).form_id, "{gun} projectile");
        }
        let fo4_by_edid = |name: &str| source.form_ids(b"AMMO").iter().map(|id| source.read(*id).unwrap()).find(|r| edid(r) == name).unwrap();
        let ammo_tpl = vanilla(weapon::SF_AMMO_TEMPLATE);
        for rec in of(b"AMMO") {
            let allowed: FxHashSet<Sig> = ammo_tpl.subs.iter().map(|s| s.sig).chain([*b"EDID"]).collect();
            assert!(rec.subs.iter().all(|s| allowed.contains(&s.sig)), "{}: non-template subrecords", edid(rec));
            assert_eq!(rec.form_version, ammo_tpl.form_version);
        }
        let fo4_10mm = fo4_by_edid("Ammo10mm");
        let (sf_ammo, fo4_ammo) = (by_edid(b"AMMO", "Ammo10mm").first(b"DATA").unwrap(), fo4_10mm.first(b"DATA").unwrap());
        assert_eq!(u32_at(sf_ammo, 0), (u32_at(fo4_ammo, 0) as f32 * weapon::AMMO_VALUE_SCALE).round() as u32, "value on the Starfield scale");
        assert_eq!(sf_ammo[4..8], fo4_ammo[4..8], "weight");
        assert!(by_edid(b"AMMO", "Ammo10mm").first(b"FULL").is_some());
        let missile = by_edid(b"PROJ", "MissileProjectile");
        let rocket = vanilla(weapon::SF_ROCKET_PROJECTILE);
        assert!(missile.subs.iter().all(|s| rocket.subs.iter().any(|t| t.sig == s.sig) || s.sig == *b"EDID"));
        let speed = f32::from_le_bytes(missile.first(b"PROD").unwrap()[8..12].try_into().unwrap());
        assert!((speed - 2500.0 / 69.99125).abs() < 0.01, "missile speed {speed} m/s");
        assert_eq!(by_edid(b"PROJ", "Projectile10mm").first(b"PROD").unwrap()[8..12], vanilla(weapon::SF_BULLET_PROJECTILE).first(b"PROD").unwrap()[8..12], "bullet speed stays the template's");

        let weapon_omods = source.form_ids(b"OMOD").iter().filter(|id| source.read(**id).unwrap().first(b"DATA").is_some_and(|d| d.get(10..14) == Some(b"WEAP"))).count();
        let skips: Vec<&String> = ran.report.decisions.iter().filter(|d| d.kind == weapon::OMOD_SKIP).map(|d| &d.message).collect();
        let omods = of(b"OMOD");
        assert_eq!(skips.len() + omods.len(), weapon_omods, "every weapon OMOD converts or drops");
        assert!(!omods.is_empty(), "some weapon OMOD converts");
        let added: FxHashSet<u32> = output.added.iter().map(|r| r.form_id).collect();
        for rec in &omods {
            let data = rec.first(b"DATA").unwrap();
            let parsed = <conv_codecs::obts::OmodData as conv_codecs::Codec>::parse(data, conv_codecs::Game::Starfield).unwrap_or_else(|| panic!("{}: DATA does not parse", edid(rec)));
            assert_eq!(conv_codecs::Codec::encode(&parsed), data, "{}: DATA round-trips", edid(rec));
            for include in &parsed.includes {
                assert!(added.contains(&include.omod), "{}: include {:08X} is a converted OMOD", edid(rec), include.omod);
            }
            for p in parsed.properties.iter().filter(|p| p.property_code().to_le_bytes() == *b"WKEY") {
                let starfield = p.value1 >> 24 == 0 && world.masters[0].read(p.value1).is_some_and(|k| k.sig == *b"KYWD");
                assert!(starfield || added.contains(&p.value1), "{}: WKEY {:08X} is a Starfield or converted keyword", edid(rec), p.value1);
            }
        }
        let fo4_models: rustc_hash::FxHashMap<String, Option<Vec<u8>>> = source.form_ids(b"OMOD").iter().map(|id| source.read(*id).unwrap()).map(|r| (edid(&r), r.first(b"MODL").filter(|m| m.len() > 1).map(<[u8]>::to_vec))).collect();
        for rec in &omods {
            assert_eq!(rec.first(b"MODL"), fo4_models[&edid(rec)].as_deref(), "{}: the FO4 part model", edid(rec));
        }
        let laser_mag =*omods.iter().find(|r| edid(r).starts_with("mod_10mm_Receiver")).expect("a converted 10mm receiver");
        eprintln!("{} {:?}", edid(laser_mag), <conv_codecs::obts::OmodData as conv_codecs::Codec>::parse(laser_mag.first(b"DATA").unwrap(), conv_codecs::Game::Starfield).unwrap());
        let ten_mm = by_edid(b"WEAP", "10mm");
        assert!(ten_mm.first(b"OBTS").is_some() && ten_mm.first(b"APPR").is_some(), "10mm keeps its object templates and attach points");
        let mut by_reason: std::collections::BTreeMap<(&str, &str), usize> = Default::default();
        for message in &skips {
            let (ap, reason) = message.split_once(": ").unwrap();
            *by_reason.entry((ap, reason.split(':').next().unwrap())).or_default() += 1;
        }
        let count = |kind: &str| ran.report.decisions.iter().filter(|d| d.kind == kind).count();
        let recipes = of(b"COBJ");
        for rec in &recipes {
            assert!(added.contains(&u32_at(rec.first(b"CNAM").unwrap(), 0)), "{}: CNAM is a converted OMOD", edid(rec));
        }
        eprintln!("WEAP {} AMMO {}/{} PROJ {}/{} weapon OMOD {} converted {} skipped (part models {}, properties dropped {}) recipes {} converted {} skipped",
            of(b"WEAP").len(), of(b"AMMO").len(), source.form_ids(b"AMMO").len(), of(b"PROJ").len(), source.form_ids(b"PROJ").len(),
            omods.len(), skips.len(), count(weapon::WEAPON_PART), count(weapon::OMOD_PROPERTIES_DROPPED), recipes.len(), count(weapon::RECIPE_SKIP));
        eprintln!("OMOD skips by (attach point, reason): {by_reason:#?}");
        let mut dropped_ids: std::collections::BTreeMap<u16, usize> = Default::default();
        for d in ran.report.decisions.iter().filter(|d| d.kind == weapon::OMOD_PROPERTIES_DROPPED) {
            for item in d.message.split_once(": ").unwrap().1.split(", ") {
                *dropped_ids.entry(item.split(" ").next().unwrap().parse().unwrap()).or_default() += 1;
            }
        }
        eprintln!("dropped FO4 property rows by id: {dropped_ids:?}");
        let unresolved: Vec<&String> = ran.report.warnings.iter().filter(|w| w.contains("unresolved") || w.contains("dangling")).collect();
        eprintln!("unresolved warnings: {}", unresolved.len());
        if let Ok(path) = std::env::var("B21_WEAPONS_OUT") {
            let plugin = Plugin::from_records("Weapons.esm", &["Starfield.esm"], &output.added).unwrap();
            std::fs::write(path, plugin.bytes()).unwrap();
        }
    }

    /// Every FO4 DOOR, CONT, FURN, MISC, ALCH, BOOK, NOTE, KEYM, FLOR, TERM, IDLM and LVLI (with the weapons, ammo and armor
    /// their inventories reach) through the fo4:starfield fence, then the Red Rocket cellar's placed refs.
    /// `B21_OBJECTS_OUT` also writes the output plugin there.
    #[test]
    #[ignore = "set FO4_ESM and STARFIELD_ESM to the installed masters"]
    fn fo4_objects_and_red_rocket_refs_translate_onto_starfield_templates() {
        use conv_rules_starfield::fo4_starfield::objects;
        const RED_ROCKET_CELLAR: u32 = 0x05E62F;
        let open = |var: &str| Plugin::open(std::path::Path::new(&std::env::var(var).unwrap_or_else(|_| panic!("{var}")))).unwrap();
        let (fo4, starfield) = (open("FO4_ESM"), open("STARFIELD_ESM"));
        let edid = |r: &Rec| r.first(b"EDID").map(|e| String::from_utf8_lossy(e.strip_suffix(&[0]).unwrap_or(e)).into_owned()).unwrap_or_default();
        let u32_at = |d: &[u8], at: usize| u32::from_le_bytes(d[at..at + 4].try_into().unwrap());
        let name = |s: &Sig| String::from_utf8_lossy(s).into_owned();

        let in_cellar = |path: &[conv_core::world::GroupKey]| path.iter().any(|g| matches!(g.kind, 8..=10) && u32::from_le_bytes(g.label) == RED_ROCKET_CELLAR);
        let refs: Vec<u32> = fo4.file_order().filter(|(id, path)| in_cellar(path) && fo4.sig(*id) == Some(*b"REFR")).map(|(id, _)| id).collect();
        let base_of = |raw: u32| fo4.read(raw).and_then(|r| r.first(b"NAME").map(|d| u32_at(d, 0)));
        // XTEL destinations live in the exterior: read them too, so the door graph is checkable.
        let doors: Vec<u32> = refs.iter().filter_map(|r| fo4.read(*r)?.first(b"XTEL").map(|x| u32_at(x, 0))).collect();
        let sigs: [&Sig; 10] = [b"KYWD", b"WEAP", b"AMMO", b"ARMO", b"ARMA", b"RACE", b"STAT", b"SCOL", b"MSTT", b"LIGH"];
        let mut ids: Vec<u32> = objects::SIGNATURES.iter().chain(&sigs).flat_map(|s| fo4.form_ids(s)).copied().collect();
        ids.extend(refs.iter().chain(&doors).copied());
        ids.extend(refs.iter().chain(&doors).filter_map(|r| base_of(*r)));
        ids.sort_unstable();
        ids.dedup();
        let records: Vec<Rec> = ids.iter().filter_map(|id| fo4.read(*id)).collect();
        let source = Arc::new(Plugin::from_records("Fallout4.esm", &[], &records).unwrap());
        let starfield = Arc::new(starfield);
        let config = || RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Objects.esm".into(), target_localized: true };
        let mut main = World::new(config(), source.clone(), false, Default::default(), vec![], vec![starfield.clone()]).unwrap();
        let target = Plugin::from_records("Objects.esm", &["Starfield.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, main.masters.clone(), Some(source.clone()));
        let mut emitter = Emitter::new("starfield", &["Starfield.esm".into()], None);
        // The production fence (`bacup_driver` `FO4_EXCLUDE_SIGNATURES`).
        let fence = ["ACHR", "AMMO", "ARMA", "ARMO", "BPTD", "CLFM", "CSTY", "DLVW", "DOBJ", "EYES", "FURN", "HDPT", "LSCR", "LVLN", "MOVT", "NPC_", "OMOD", "PROJ", "RACE", "TERM", "WEAP"];
        let opts = Options { exclude: fence.iter().map(|s| s.as_bytes().try_into().unwrap()).collect(), ..Options::default() };
        let ran = run(&mut main, &opts, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
        let mut persisted = subset::persist(&mut main, ran.state, &opts).unwrap();
        drop(main);
        let output = out.into_output();

        let mut reasons: std::collections::BTreeMap<&str, usize> = Default::default();
        for d in &ran.report.decisions {
            *reasons.entry(d.kind).or_default() += 1;
        }
        eprintln!("decisions {reasons:#?}");
        for sig in objects::SIGNATURES {
            let s = ran.report.by_sig.get(sig).copied().unwrap_or_default();
            eprintln!("{}: source {} seen {} converted {} vanilla {} dropped {} failed {}", name(sig), source.form_ids(sig).len(), s.seen, s.translated, s.vanilla_remapped, s.dropped, s.failed);
            assert_eq!(s.failed, 0, "{}", name(sig));
            assert_eq!(s.translated + s.vanilla_remapped + s.dropped, source.form_ids(sig).len() as u32, "{}", name(sig));
            if !matches!(sig, b"FURN" | b"LVLI") {
                assert_eq!(s.dropped, 0, "every FO4 {} converts", name(sig));
            }
        }
        let skip_kinds = ["fo4_power_armor_furniture", "fo4_workbench_unsupported", "fo4_creature_furniture"];
        let furn = ran.report.by_sig[b"FURN"];
        assert_eq!(furn.dropped as usize, skip_kinds.iter().map(|k| reasons.get(k).copied().unwrap_or(0)).sum::<usize>(), "every dropped FURN has a reason");

        // Rebuilt records carry only subrecords vanilla records of their type have.
        let mut vanilla: rustc_hash::FxHashMap<Sig, FxHashSet<Sig>> = Default::default();
        for sig in [b"DOOR", b"CONT", b"FURN", b"MISC", b"ALCH", b"BOOK", b"KEYM", b"FLOR", b"TERM", b"TMLM", b"IDLM", b"LVLI"] {
            vanilla.insert(*sig, starfield.form_ids(sig).iter().take(4000).filter_map(|id| starfield.read(*id)).flat_map(|r| r.subs.into_iter().map(|s| s.sig)).chain([*b"EDID"]).collect());
        }
        let rebuilt: Vec<&Rec> = output.added.iter().filter(|r| vanilla.contains_key(&r.sig)).collect();
        for rec in &rebuilt {
            let extra: Vec<String> = rec.subs.iter().filter(|s| !vanilla[&rec.sig].contains(&s.sig)).map(|s| name(&s.sig)).collect();
            assert!(extra.is_empty(), "{} {}: non-vanilla {extra:?}", name(&rec.sig), edid(rec));
            assert_eq!(rec.form_version, 581, "{} {}", name(&rec.sig), edid(rec));
        }
        let by_edid = |sig: &Sig, e: &str| output.added.iter().find(|r| r.sig == *sig && edid(r) == e).unwrap_or_else(|| panic!("no {} {e}", name(sig)));
        let added: FxHashSet<u32> = output.added.iter().map(|r| r.form_id).collect();
        let door = by_edid(b"DOOR", "PaintedWoodDoorLoadC02");
        assert!(door.first(b"DOSH").is_some() && door.first(b"MODL") == Some(&b"SetDressing\\Doors\\PaintedWoodDoorLoad02.nif\0"[..]));
        let cabinet = by_edid(b"CONT", "OfficeFileCabinet03");
        let entries: Vec<u32> = cabinet.subs.iter().filter(|s| s.sig == *b"CNTO").map(|s| u32_at(&s.data, 0)).collect();
        assert_eq!(cabinet.first(b"COCT").map(|c| u32_at(c, 0)), Some(entries.len() as u32).filter(|n| *n > 0));
        assert!(entries.iter().all(|e| added.contains(e)), "OfficeFileCabinet03 entries are converted items: {entries:08X?}");
        let bench = by_edid(b"FURN", "NpcBenchHighTechMetalBenchSit01");
        assert!(bench.first(b"SNAM").is_some_and(|m| !m.is_empty() && m.len() % 28 == 0) && bench.first(b"FNPR").is_some());
        let terminal = by_edid(b"TERM", "MS11PurserTerminal");
        assert_eq!(terminal.first(b"MODL"), Some(&b"Furniture\\Terminals\\TerminalOn.nif\0"[..]));
        let menus: rustc_hash::FxHashMap<u32, &Rec> = output.added.iter().filter(|r| r.sig == *b"TMLM").map(|r| (r.form_id, r)).collect();
        assert_eq!(menus.len(), source.form_ids(b"TERM").len(), "a menu per FO4 terminal");
        let menu = terminal.first(b"DNAM").and_then(|d| menus.get(&u32_at(d, 0))).expect("MS11PurserTerminal opens its own menu");
        assert!(menu.subs.iter().any(|s| s.sig == *b"ITXT"), "{} has items", edid(menu));
        for menu in menus.values() {
            for tnam in menu.subs.iter().filter(|s| s.sig == *b"TNAM") {
                assert!(menus.contains_key(&u32_at(&tnam.data, 0)), "{}: a submenu opens a converted menu", edid(menu));
            }
        }
        let items: usize = menus.values().map(|m| m.subs.iter().filter(|s| s.sig == *b"ITXT").count()).sum();
        eprintln!("terminal menus {} with {items} items, terminals rebuilt {}", menus.len(), rebuilt.iter().filter(|r| r.sig == *b"TERM").count());
        assert!(by_edid(b"BOOK", "CodsworthHolotape01").first(b"FULL").is_some());
        let workbenches: Vec<&Rec> = rebuilt.iter().copied().filter(|r| r.sig == *b"FURN" && r.first(b"WBDT").is_some_and(|b| b[0] != 0)).collect();
        eprintln!("workbenches {} ({:?})", workbenches.len(), workbenches.iter().take(8).map(|r| edid(r)).collect::<Vec<_>>());
        assert!(!workbenches.is_empty());

        let mut later = World::new(config(), source.clone(), false, Default::default(), vec![], vec![starfield.clone()]).unwrap();
        let mut session = subset::Session::open(&mut later, &mut persisted, subset::SubsetOptions { ignore_skip: true, class_a: true, ..Default::default() }).unwrap();
        let in_scope = |s: &subset::Session<'_>, base: u32| s.world().source_key(base).is_some_and(|k| s.world().mapper.contains_key(&k));
        let dropped_bases: FxHashSet<u32> = source.form_ids(b"FURN").iter().copied().filter(|id| !in_scope(&session, *id)).collect();
        let mut by_base: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
        let mut placed = Vec::new();
        for r in &refs {
            let base = base_of(*r).unwrap();
            let sig = source.sig(base).unwrap();
            let resolved = in_scope(&session, base);
            let row = by_base.entry(name(&sig)).or_default();
            row.0 += 1;
            row.1 += usize::from(resolved);
            if objects::SIGNATURES.contains(&&sig) {
                assert!(resolved || dropped_bases.contains(&base), "{r:06X}: {} base {base:06X} {} did not convert", name(&sig), edid(&fo4.read(base).unwrap()));
                if !resolved {
                    eprintln!("{r:06X}: skipped {} base {}", name(&sig), edid(&fo4.read(base).unwrap()));
                }
            }
            if resolved {
                placed.push((*b"REFR", *r));
            }
        }
        eprintln!("RedRocket01 refs {} by base signature (placed, resolved): {by_base:?}", refs.len());
        let cands = session.translate(&placed, None);
        let (mut checked, mut locked) = (0, 0);
        for ((_, r), c) in placed.iter().zip(&cands) {
            assert!(c.live(), "{r:06X}: {:?}", c.warnings);
            let rec = session.emit(c, &mut emitter);
            let base = base_of(*r).unwrap();
            if fo4.read(*r).unwrap().first(b"XLOC").is_some() {
                locked += 1;
                assert_eq!(rec.first(b"XLOC").map(<[u8]>::len), Some(16), "{r:06X}: the lock carries");
            }
            if objects::SIGNATURES.contains(&&source.sig(base).unwrap()) {
                let target = rec.first(b"NAME").map(|d| u32_at(d, 0)).unwrap();
                assert!(added.contains(&target), "{r:06X}: NAME {target:08X} is the converted base");
                checked += 1;
            }
        }
        for door in &doors {
            let base = base_of(*door).unwrap();
            assert!(in_scope(&session, base), "XTEL destination {door:06X}: its door {base:06X} converts");
        }
        eprintln!("cellar refs of converted objects {checked}, locked {locked}, teleport destinations {}", doors.len());
        assert!(checked > 0 && !doors.is_empty());
        if let Ok(path) = std::env::var("B21_OBJECTS_OUT") {
            let plugin = Plugin::from_records("Objects.esm", &["Starfield.esm"], &output.added).unwrap();
            std::fs::write(path, plugin.bytes()).unwrap();
        }
    }
}
