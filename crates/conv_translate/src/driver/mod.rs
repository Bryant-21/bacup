//! The translate driver: passes over [`TRec`] per chunk of [`CHUNK`] source records.
//! - P (parallel): decode, `admit` and `pre` hooks, the pair map, the unsupported-target check, the FO76
//!   EditorID collision rename.
//! - A (serial): allocation, NVNM install and rewrite, the mapper walk, the vanilla-remap leave, the collision
//!   donor merge, and their hooks.
//! - F (parallel): `post` and `target` hooks, class A (FO76), the order kernel, path namespacing.
//! - E (serial): emit into the output world, whole-plugin capture.
//!
//! With preallocation a first sweep runs P over everything and allocates every translated (and FNV-scripting
//! deferred) record first, so forward references resolve.
//!
//! A hook returns an [`Outcome`]: `Drop` drops the record (a decision with an empty kind is not recorded),
//! `Defer` defers it (pass P only), `Fail` fails it with the message as its warning. The caller seeds the mapper:
//! it fills `World::mapper` and the [`MapperState`] before [`run`].

use conv_core::error::ConversionError;
pub mod base_override;
pub mod class_a;
pub mod collision;
pub mod full_plugin;
pub mod mapper;
pub mod nvnm;
pub mod paths;
pub mod policy;

use std::any::Any;

use conv_core::plugin::Sig;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::default::{Decoder, Kind};
use crate::emit::Emitter;
use crate::order::{Kernel, Normalized};
use crate::rec::TRec;
use crate::site::{FormKey, SiteKind};
use crate::slots::SchemaFlags;
use crate::world::{Decision, Deferred, Outcome, Rule, Verdict, World};
use full_plugin::FullPluginState;
use mapper::{Mapper, MapperOptions, MapperState, Unresolved};
use paths::Relocation;
use policy::Pair;

/// Records per chunk: pass F's hooks see the mappings of the chunks before theirs.
pub const CHUNK: usize = 4096;

pub type Step = Box<dyn Fn(&World, &mut Cand) -> Outcome + Send + Sync>;
pub type SerialStep = Box<dyn Fn(&World, &mut Mapper, &mut Cand) -> Outcome + Send + Sync>;

/// The rule must not add or remove subrecords: it cannot see the kinds.
pub fn step(rule: Rule) -> Step {
    Box::new(move |world, c| {
        let n = c.rec.subs.len();
        let outcome = rule(world, &mut c.rec);
        assert_eq!(n, c.rec.subs.len(), "a lifted rule changed the subrecord count");
        outcome
    })
}

#[derive(Default)]
pub struct Hooks {
    pub admit: Vec<Step>,
    pub pre: Vec<Step>,
    pub map: Option<Step>,
    pub on_allocate: Vec<SerialStep>,
    pub after_walk: Vec<SerialStep>,
    pub after_remap: Vec<SerialStep>,
    pub on_deferred: Vec<SerialStep>,
    pub post: Vec<Step>,
    pub target: Vec<Step>,
    /// Gates over a whole chunk, run after the pass they name and before its `Cand::fatal` check; an `Err` ends the run.
    pub gates: Vec<ChunkGate>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    Preallocate,
    P,
    F,
    E,
}

pub type ChunkGate = Box<dyn Fn(&World, Pass, &[Cand]) -> Result<(), ConversionError> + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Translated,
    Dropped,
    Deferred,
    Failed,
    VanillaRemapped,
}

pub struct Cand {
    pub source: FormKey,
    pub source_sig: Sig,
    pub seen: bool,
    pub rec: TRec,
    pub kinds: Vec<Kind>,
    pub disposition: Disposition,
    /// Set by `admit` hooks: the map translates even a `skip_records` signature.
    pub ignore_skip: bool,
    /// Set by hooks that write the target's own subrecord order: the order kernel leaves the record alone.
    pub ordered: bool,
    pub collision_donor: Option<FormKey>,
    pub unresolved: Unresolved,
    pub warnings: Vec<String>,
    pub decisions: Vec<Decision>,
    pub deferred: Vec<(FormKey, Deferred)>,
    pub fatal: Option<String>,
    pub notes: Vec<Box<dyn Any + Send + Sync>>,
    pub reports: Vec<Box<dyn Any + Send + Sync>>,
}

impl Cand {
    pub fn new(source: FormKey, rec: TRec, kinds: Vec<Kind>) -> Self {
        Cand {
            source,
            source_sig: rec.sig,
            seen: false,
            rec,
            kinds,
            disposition: Disposition::Translated,
            ignore_skip: false,
            ordered: false,
            collision_donor: None,
            unresolved: Unresolved::default(),
            warnings: Vec::new(),
            decisions: Vec::new(),
            deferred: Vec::new(),
            fatal: None,
            notes: Vec::new(),
            reports: Vec::new(),
        }
    }

    pub fn note<T: 'static>(&self) -> Option<&T> {
        self.notes.iter().find_map(|n| n.downcast_ref())
    }

    pub fn note_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.notes.iter_mut().find_map(|n| n.downcast_mut())
    }

    pub fn live(&self) -> bool {
        self.disposition == Disposition::Translated
    }

    pub fn apply(&mut self, outcome: Outcome) -> bool {
        self.warnings.extend(outcome.warnings.iter().map(ToString::to_string));
        match outcome.verdict {
            Verdict::Keep => return true,
            Verdict::Drop(d) => {
                if !d.kind.is_empty() {
                    self.decisions.push(d);
                }
                self.disposition = Disposition::Dropped;
            }
            Verdict::Defer(kind) => {
                self.deferred.push((self.source, kind));
                self.disposition = Disposition::Deferred;
            }
            Verdict::Fail(message) => {
                self.warnings.push(message);
                self.disposition = Disposition::Failed;
            }
        }
        false
    }
}

#[derive(Default)]
pub struct DriverConfig {
    pub preallocate: bool,
    pub excluded_bases: FxHashSet<FormKey>,
    pub relocation: Relocation,
    pub whole_plugin: bool,
    /// The QUST (target raw FormID) the quest-child tail places a topic or scene under when its own
    /// quest is not in the output (Skyrim: the dialogue-menu owner quest).
    pub owner_quest: Option<u32>,
    pub base_overrides: FxHashMap<FormKey, base_override::BaseOverride>,
}

impl DriverConfig {
    pub fn for_pair(world: &World) -> Self {
        let pair = pair(world);
        DriverConfig {
            preallocate: matches!((pair.source, pair.target), ("fo76" | "fnv" | "fo3" | "skyrimse" | "oblivion" | "starfield", "fo4") | ("fo4", "starfield")),
            relocation: Relocation { namespace: pair.default_namespace().unwrap_or("").into(), legacy_texture_sets: matches!(pair.source, "fnv" | "fo3" | "skyrimse"), ..Relocation::default() },
            whole_plugin: true,
            ..DriverConfig::default()
        }
    }
}

pub fn pair(world: &World) -> Pair<'_> {
    Pair { source: &world.config.source_game, target: &world.config.target_game }
}

/// The regen's mapper options for the world's pair (base-game assets on, source ids preserved,
/// generated floor 0, unmapped refs deferred to the fixups).
pub fn mapper_options(world: &World) -> MapperOptions {
    let pair = pair(world);
    let id = |name: &str| world.names.get(name).expect("World::new interns the source, its masters, the targets and the output");
    let fo76 = world.names.get(policy::FO76_MASTER);
    MapperOptions {
        output: id(&world.config.output_plugin),
        source: id(&world.source.name),
        source_masters: world.source.masters.iter().map(|m| id(m)).collect(),
        target_masters: world.masters.iter().map(|m| id(&m.name)).collect(),
        use_base_game_assets: true,
        blocked_sigs: pair.blocked_sigs(),
        blocked_sources: fo76.map(|plugin| pair.blocked_source_ids().into_iter().map(|local| FormKey { plugin, local }).collect()).unwrap_or_default(),
        shared_dna_sigs: pair.shared_dna_sigs(),
        preserve_source_ids: true,
        generated_floor: 0,
        resolution: mapper::Resolution::DeferAndFixup,
        plugin_names: world.names.names().into(),
    }
}

pub fn excluded_bases(world: &World, enumeration: &[(Sig, u32)], excluded: impl Fn(&Sig, FormKey) -> bool) -> FxHashSet<FormKey> {
    enumeration.iter().filter_map(|(sig, raw)| Some((sig, world.source_key(*raw)?))).filter(|(sig, key)| excluded(sig, *key)).map(|(_, key)| key).collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SigStats {
    pub seen: u32,
    pub translated: u32,
    pub dropped: u32,
    pub deferred: u32,
    pub failed: u32,
    pub vanilla_remapped: u32,
}

#[derive(Default)]
pub struct RunReport {
    pub totals: SigStats,
    pub by_sig: FxHashMap<Sig, SigStats>,
    pub warnings: Vec<String>,
    pub decisions: Vec<Decision>,
    pub deferred: Vec<(FormKey, Deferred)>,
    pub full_plugin: FullPluginState,
    pub reports: Vec<Box<dyn Any + Send + Sync>>,
}

pub struct Parts {
    pub decoder: Decoder,
    pub kernel: Kernel,
    pub class_a: Option<class_a::ClassA>,
    pub donors: collision::Donors,
    pub skyrim_navmeshes: Option<nvnm::SkyrimNavmeshes>,
    pub nvnm: nvnm::Context,
    pub target_masters: Vec<u16>,
    pub tflags: SchemaFlags,
    pub base_overrides: FxHashMap<FormKey, base_override::BaseOverride>,
}

impl Parts {
    pub fn new(world: &World) -> Result<Self, ConversionError> {
        let pair = pair(world);
        let id = |name: &str| world.names.get(name).ok_or_else(|| ConversionError::InvalidData(format!("plugin not interned: {name}")));
        let target_masters = world.masters.iter().map(|m| id(&m.name)).collect::<Result<Vec<_>, _>>()?;
        Ok(Parts {
            decoder: Decoder::new(world),
            kernel: Kernel::new(world.target_defs.clone(), Some(world.source_defs.clone()), &world.names),
            class_a: if pair.is_fo76_fo4() {
                Some(class_a::ClassA::new(world.target_defs.clone(), world.source_defs.clone())?)
            } else if pair.cross_game_to_fo4() {
                Some(class_a::ClassA::cross_game(world.target_defs.clone(), world.source_defs.clone())?)
            } else {
                None
            },
            donors: collision::Donors::new(world),
            skyrim_navmeshes: (pair.source == "skyrimse" && pair.target == "fo4").then(|| nvnm::SkyrimNavmeshes::prepare(&world.source)),
            nvnm: nvnm::Context {
                source: id(&world.source.name)?,
                source_masters: world.source.masters.iter().map(|m| id(m)).collect::<Result<_, _>>()?,
                output: id(&world.config.output_plugin)?,
                target_masters: target_masters.clone(),
                fallout4: id("Fallout4.esm")?,
            },
            target_masters,
            tflags: SchemaFlags::of(&world.target_defs),
            base_overrides: FxHashMap::default(),
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    world: &mut World,
    state: &mut MapperState,
    hooks: &Hooks,
    config: &DriverConfig,
    enumeration: &[(Sig, u32)],
    out: &mut conv_core::world::World,
    emitter: &mut Emitter,
) -> Result<RunReport, ConversionError> {
    let mut parts = Parts::new(world)?;
    parts.base_overrides = config.base_overrides.clone();
    legacy_allocation_floor(world, state, enumeration)?;
    let mut failed_bases = FxHashSet::default();
    if config.preallocate {
        for chunk in enumeration.chunks(CHUNK) {
            let cands = pass_p(world, &parts, state, hooks, config, chunk);
            gates(world, hooks, Pass::Preallocate, &cands)?;
            fatal(&cands)?;
            if world.config.source_game == "oblivion" {
                failed_bases.extend(cands.iter().filter(|c| c.disposition == Disposition::Failed).map(|c| c.source));
            }
            let mut map = std::mem::take(&mut world.mapper);
            preallocate(&mut Mapper { state, map: &mut map }, &cands);
            world.mapper = map;
        }
    }
    let mut report = RunReport::default();
    for chunk in enumeration.chunks(CHUNK) {
        let mut cands = pass_p(world, &parts, state, hooks, config, chunk);
        for cand in &mut cands {
            if cand.live() && placed_with_excluded_base(&cand.rec, &failed_bases) {
                cand.apply(Outcome::drop("failed_base", "Placed reference base failed conversion"));
            }
        }
        gates(world, hooks, Pass::P, &cands)?;
        fatal(&cands)?;
        pass_a(world, &parts, state, hooks, &mut cands);
        fatal(&cands)?;
        pass_f(world, &parts, hooks, config, &mut cands);
        gates(world, hooks, Pass::F, &cands)?;
        fatal(&cands)?;
        pass_e(world, &parts, config, &mut cands, out, emitter, &mut report.full_plugin);
        gates(world, hooks, Pass::E, &cands)?;
        merge(&mut report, cands);
    }
    Ok(report)
}

pub fn finish(report: &mut RunReport, config: &DriverConfig) {
    if config.whole_plugin {
        report.warnings.push(report.full_plugin.summary());
    }
}

/// A cross-game output written under its source's own name keeps fresh ids above every enumerated source id: a later
/// sweep reads a reference in that plugin as its source record's. FNV.esm and FO3.esm take the same floor under their
/// own names, so a fresh id handed out early (an engine form below 0x800) cannot take a local a source record keeps.
pub fn legacy_allocation_floor(world: &World, state: &mut MapperState, enumeration: &[(Sig, u32)]) -> Result<(), ConversionError> {
    let pair = pair(world);
    // FO76 has its own floor (`fo76_generated_floor`). The Oblivion winning snapshot keeps its masters'
    // namespaces, so the output can be named like one of them (Oblivion.esm) instead of the source file.
    let output = world.config.output_plugin.as_str();
    let output_names_a_source_namespace =
        std::iter::once(&world.source.name).chain(&world.source.masters).any(|name| name.eq_ignore_ascii_case(output));
    let legacy_fallout = matches!(pair.source, "fnv" | "fo3");
    if !(pair.target == "fo4" && pair.source != "fo76" && (output_names_a_source_namespace || legacy_fallout)) {
        return Ok(());
    }
    let locals = || enumeration.iter().map(|(_, raw)| raw & 0x00FF_FFFF);
    let o = &state.options;
    let needs_generated = !o.preserve_source_ids || o.source_masters.contains(&o.output) || locals().any(|l| l < mapper::FIRST_ALLOCATION_ID);
    if let (true, Some(max)) = (needs_generated, locals().max()) {
        let next = max + 1;
        if next > 0x00FF_FFFF {
            return Err(ConversionError::InvalidData("legacy source/output plugin identity leaves no disjoint FormID allocation space".into()));
        }
        state.options.generated_floor = state.options.generated_floor.max(next);
    }
    Ok(())
}

pub(crate) fn gates(world: &World, hooks: &Hooks, pass: Pass, cands: &[Cand]) -> Result<(), ConversionError> {
    hooks.gates.iter().try_for_each(|gate| gate(world, pass, cands))
}

fn fatal(cands: &[Cand]) -> Result<(), ConversionError> {
    cands.iter().find_map(|c| c.fatal.clone()).map_or(Ok(()), |error| Err(ConversionError::InvalidData(error)))
}

pub fn pass_p(world: &World, parts: &Parts, state: &MapperState, hooks: &Hooks, config: &DriverConfig, chunk: &[(Sig, u32)]) -> Vec<Cand> {
    chunk.par_iter().map(|&(sig, raw)| p_one(world, parts, state, hooks, config, sig, raw)).collect()
}

fn p_one(world: &World, parts: &Parts, state: &MapperState, hooks: &Hooks, config: &DriverConfig, sig: Sig, raw: u32) -> Cand {
    let mut c = p_pre(world, parts, hooks, config, sig, raw);
    if c.live() {
        p_map(world, state, hooks, &mut c);
    }
    c
}

pub fn p_pre(world: &World, parts: &Parts, hooks: &Hooks, config: &DriverConfig, sig: Sig, raw: u32) -> Cand {
    let key = world.source_key(raw).unwrap_or(FormKey { plugin: 0, local: 0 });
    let Some(rec) = world.source.read(raw) else {
        let mut c = Cand::new(key, empty(sig, key), Vec::new());
        c.disposition = Disposition::Failed;
        c.warnings.push(format!("read_error:record {raw:08X} missing"));
        return c;
    };
    let d = parts.decoder.decode(world, &rec);
    let mut c = Cand::new(key, d.trec, d.kinds);
    c.seen = true;
    if placed_with_excluded_base(&c.rec, &config.excluded_bases) {
        c.apply(Outcome::drop("excluded_base", format!("{} {:06X} base record excluded from output", sig_str(&c.source_sig), key.local)));
        return c;
    }
    for hook in hooks.admit.iter().chain(&hooks.pre) {
        let outcome = hook(world, &mut c);
        if !c.apply(outcome) {
            c.seen &= c.disposition != Disposition::Failed;
            return c;
        }
    }
    c
}

pub fn p_map(world: &World, state: &MapperState, hooks: &Hooks, c: &mut Cand) {
    let key = c.source;
    if let Some(map) = &hooks.map {
        let outcome = map(world, c);
        if !c.apply(outcome) {
            return;
        }
    }
    if world.target_defs.rec(&c.rec.sig).is_none() {
        c.warnings.push(format!("unsupported_target_record:{} not in {} generated schema", sig_str(&c.rec.sig), world.config.target_game));
        c.disposition = Disposition::Dropped;
        return;
    }
    let pair = pair(world);
    if pair.is_fo76_fo4()
        && let Some((old, new)) = collision::rename(pair, &state.eids, &state.options, &mut c.rec, &mut c.kinds)
    {
        let keeps_vmad = world.names.name(key.plugin).eq_ignore_ascii_case(policy::FO76_MASTER) && pair.keeps_source_vmad(key.local);
        c.collision_donor = collision::donor(&state.eids, &state.options, &old, &c.rec.sig).filter(|_| !keeps_vmad);
        c.warnings.push(format!("fo76_target_edid_collision_renamed:{old}->{new}"));
    }
}

fn empty(sig: Sig, key: FormKey) -> TRec {
    TRec { sig, key, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() }
}

fn sig_str(sig: &Sig) -> String {
    String::from_utf8_lossy(sig).into_owned()
}

pub fn placed_with_excluded_base(rec: &TRec, excluded: &FxHashSet<FormKey>) -> bool {
    matches!(&rec.sig, b"REFR" | b"ACHR")
        && rec.sites.iter().any(|s| rec.subs[s.sub as usize].sig == *b"NAME" && matches!(s.kind, SiteKind::FormRef(k) if excluded.contains(&k)))
}

pub fn preallocate(mapper: &mut Mapper, cands: &[Cand]) {
    for c in cands {
        let eligible = c.live() || (c.disposition == Disposition::Deferred && c.deferred.iter().any(|(_, k)| *k == Deferred::FnvLegacyScripting));
        if eligible {
            mapper.allocate_or_resolve(c.source, collision::editor_id(&c.rec).as_deref(), c.rec.sig);
        }
    }
}

pub fn pass_a(world: &mut World, parts: &Parts, state: &mut MapperState, hooks: &Hooks, cands: &mut [Cand]) {
    let mut map = std::mem::take(&mut world.mapper);
    let mut mapper = Mapper { state, map: &mut map };
    let w = &*world;
    let pair = pair(w);
    for c in cands.iter_mut() {
        if c.disposition == Disposition::Deferred {
            for hook in &hooks.on_deferred {
                let outcome = hook(w, &mut mapper, c);
                c.warnings.extend(outcome.warnings.iter().map(ToString::to_string));
            }
        }
        if c.live() {
            a_one(w, parts, pair, hooks, &mut mapper, c);
        }
    }
    drop(mapper);
    world.mapper = map;
    let w = &*world;
    for c in cands.iter_mut().filter(|c| c.live()) {
        if let Some(donor) = c.collision_donor
            && let Err(e) = collision::merge(w, &parts.donors, state, &mut c.rec, &mut c.kinds, donor)
        {
            c.warnings.push(format!("collision_donor_merge:{e}"));
        }
    }
}

fn a_one(w: &World, parts: &Parts, pair: Pair, hooks: &Hooks, mapper: &mut Mapper, c: &mut Cand) {
    let target = mapper.allocate_or_resolve(c.source, collision::editor_id(&c.rec).as_deref(), c.rec.sig);
    c.rec.key = target;
    // A seed row with no target: the converted base has no record for this base-game one.
    if target.local == 0 {
        c.apply(Outcome::drop("unmapped_base_record", format!("{} {:06X} has no converted record", sig_str(&c.source_sig), c.source.local)));
        return;
    }
    if pair.cross_game_to_fo4()
        && target.plugin == mapper.state.options.output
        && let Some((old, new)) = collision::rename_vanilla_namesake(pair, &mapper.state.eids, &mut c.rec, &mut c.kinds)
    {
        c.warnings.push(format!("target_edid_collision_renamed:{old}->{new}"));
    }
    for hook in &hooks.on_allocate {
        let outcome = hook(w, mapper, c);
        if !c.apply(outcome) {
            return;
        }
    }
    if let Some(navmeshes) = &parts.skyrim_navmeshes
        && c.rec.sig == *b"NAVM"
    {
        let index = parts.nvnm.source_masters.iter().position(|m| *m == c.source.plugin).unwrap_or(parts.nvnm.source_masters.len());
        let raw = (index as u32) << 24 | c.source.local;
        if let Err(e) = navmeshes.install(&mut c.rec, &c.kinds, raw, c.source) {
            c.warnings.push(format!("skyrim_navm:{e}"));
            c.disposition = Disposition::Failed;
            return;
        }
    }
    if matches!(pair.source, "fo76" | "skyrimse")
        && pair.target == "fo4"
        && c.rec.subs.iter().any(|s| s.sig == *b"NVNM" || s.sig == *b"MNAM")
        && let Err(e) = nvnm::rewrite_record(&mut c.rec, &mut c.kinds, mapper, &parts.nvnm, nvnm::Cleanup::Fo76)
    {
        c.warnings.push(format!("{}_navm:{e}", pair.source));
    }
    match mapper.walk(&mut c.rec) {
        Ok(unresolved) => c.unresolved = unresolved,
        Err(e) => c.warnings.push(format!("rewrite_record:{e}")),
    }
    for hook in &hooks.after_walk {
        let outcome = hook(w, mapper, c);
        if !c.apply(outcome) {
            return;
        }
    }
    if parts.target_masters.contains(&target.plugin) && !parts.base_overrides.contains_key(&c.source) {
        c.disposition = Disposition::VanillaRemapped;
        return;
    }
    for hook in &hooks.after_remap {
        let outcome = hook(w, mapper, c);
        if !c.apply(outcome) {
            return;
        }
    }
}

pub fn pass_f(world: &World, parts: &Parts, hooks: &Hooks, config: &DriverConfig, cands: &mut [Cand]) {
    cands.par_iter_mut().filter(|c| c.live()).for_each(|c| {
        for hook in hooks.post.iter().chain(&hooks.target) {
            let outcome = hook(world, c);
            if !c.apply(outcome) {
                return;
            }
        }
        if let Some(class_a) = &parts.class_a {
            let report = class_a.apply(&c.source_sig, &mut c.rec, &mut c.kinds);
            c.decisions.extend(report.decisions.into_iter().map(|message| Decision { kind: "class_a_normalize", message }));
            c.warnings.extend(report.warnings.iter().map(ToString::to_string));
        }
        if !c.ordered && let Normalized::Drop(_) = parts.kernel.normalize(Some(&c.source_sig), &mut c.rec, &mut c.kinds) {
            c.disposition = Disposition::Dropped;
            return;
        }
        config.relocation.apply(&mut c.rec, &c.kinds);
    });
}

pub fn pass_e(world: &World, parts: &Parts, config: &DriverConfig, cands: &mut [Cand], out: &mut conv_core::world::World, emitter: &mut Emitter, full: &mut FullPluginState) {
    let first_master = parts.target_masters.first().copied();
    for c in cands.iter_mut().filter(|c| c.live()) {
        let mut rec = emitter.emit(&world.target_defs, &world.source_defs, &parts.tflags, &world.names, &c.source_sig, &c.rec, &c.kinds);
        if let Some(how) = parts.base_overrides.get(&c.source) {
            match base_override::write(rec, *how, &world.masters) {
                Ok(over) => rec = over,
                Err(e) => {
                    c.warnings.push(format!("base_override:{e}"));
                    c.disposition = Disposition::Failed;
                    continue;
                }
            }
        }
        let error = if out.target_record(rec.form_id).is_some() {
            Some(format!("{:08X} already exists", rec.form_id))
        } else if world.config.source_game == "skyrimse" && rec.sig == *b"NAVM" && !rec.subs.iter().any(|s| s.sig == *b"NVNM") {
            Some("encode failure: Skyrim NAVM has no NVNM subrecord".into())
        } else {
            None
        };
        if let Some(e) = error {
            c.warnings.push(format!("write_error:{e}"));
            c.disposition = Disposition::Failed;
            continue;
        }
        out.add(rec);
        if config.whole_plugin {
            full.capture(&c.rec, &c.kinds, &c.unresolved, &parts.target_masters, first_master);
        }
    }
}

pub fn merge(report: &mut RunReport, cands: Vec<Cand>) {
    for c in cands {
        let sig = report.by_sig.entry(c.source_sig);
        let add = |s: &mut SigStats, seen: bool, d: Disposition| {
            s.seen += u32::from(seen);
            match d {
                Disposition::Translated => s.translated += 1,
                Disposition::Dropped => s.dropped += 1,
                Disposition::Deferred => s.deferred += 1,
                Disposition::Failed => s.failed += 1,
                Disposition::VanillaRemapped => s.vanilla_remapped += 1,
            }
        };
        if c.seen || c.disposition != Disposition::Failed {
            add(sig.or_default(), c.seen, c.disposition);
        }
        add(&mut report.totals, c.seen, c.disposition);
        report.deferred.extend(c.deferred);
        report.decisions.extend(c.decisions);
        report.warnings.extend(c.warnings);
        report.reports.extend(c.reports);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Rec, Sub};

    use super::*;
    use crate::world::RunConfig;

    fn rec(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect() }
    }

    fn eid(text: &str) -> Vec<u8> {
        [text.as_bytes(), &[0]].concat()
    }

    /// FO3.esm is not named like Fallout3.esm, yet an engine form's fresh id must not take 0x000800 from the
    /// source record that keeps it (FO3 base ids equal the source).
    #[test]
    fn legacy_outputs_allocate_past_the_source_id_space() {
        let ids = [(*b"MISC", 0x00_0014), (*b"MISC", 0x00_0800), (*b"NPC_", 0x50_0A6A)];
        let source = Arc::new(Plugin::from_records("Fallout3.esm", &[], &ids.map(|(sig, id)| rec(&sig, id, &[]))).unwrap());
        let config = RunConfig { source_game: "fo3".into(), target_game: "fo4".into(), output_plugin: "FO3.esm".into(), target_localized: false };
        let world = World::new(config, source, false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let mut state = MapperState::new(mapper_options(&world), Arc::new(mapper::EidIndex::default()));
        legacy_allocation_floor(&world, &mut state, &ids).unwrap();
        assert_eq!(state.floor(), 0x50_0A6B);
        {
            let ids = [(*b"MISC", 0x00_0010), (*b"MISC", 0x00_18D937), (*b"MISC", 0x01_014E2C)];
            let source = Plugin::from_records("AltarESPMain.esp", &["Oblivion.esm"], &ids.map(|(sig, id)| rec(&sig, id, &[]))).unwrap();
            let config = RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "Oblivion.esm".into(), target_localized: false };
            let world = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
            let mut state = MapperState::new(mapper_options(&world), Arc::new(mapper::EidIndex::default()));
            legacy_allocation_floor(&world, &mut state, &ids).unwrap();
            assert_eq!(state.floor(), 0x18D938);
            // Only the namespace named like the output keeps its ids: a Knights.esp local cannot take Oblivion.esm's.
            let key = |plugin: &str, local| FormKey { plugin: world.names.get(plugin).unwrap(), local };
            let fresh = state.next_object_id;
            let mut map = FxHashMap::default();
            let mut mapper = mapper::Mapper { state: &mut state, map: &mut map };
            assert_eq!(mapper.allocate_or_resolve(key("AltarESPMain.esp", 0x1250), None, *b"FACT").local, fresh);
            assert_eq!(mapper.allocate_or_resolve(key("Oblivion.esm", 0x1250), None, *b"FACT").local, 0x1250);
        }
    }

    #[test]
    fn runs_every_pass_into_the_output_world() {
        let fo4 = Plugin::from_records("Fallout4.esm", &[], &[rec(b"MISC", 0x000900, &[(b"EDID", eid("Vanilla"))])]).unwrap();
        let source = Plugin::from_records(
            "Src.esm",
            &["Fallout4.esm"],
            &[
                rec(b"MISC", 0x01_000800, &[(b"EDID", eid("Mine"))]),
                rec(b"MISC", 0x01_000802, &[(b"EDID", eid("Vanilla"))]),
                rec(b"MISC", 0x01_000803, &[(b"EDID", eid("Hooked"))]),
                rec(b"FLST", 0x01_000801, &[(b"EDID", eid("List")), (b"LNAM", 0x01_000800u32.to_le_bytes().to_vec()), (b"LNAM", 0x01_000802u32.to_le_bytes().to_vec())]),
                rec(b"REFR", 0x01_000804, &[(b"NAME", 0x01_000803u32.to_le_bytes().to_vec())]),
            ],
        )
        .unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let fo4 = Arc::new(fo4);
        let source = Arc::new(source);
        let mut world = World::new(config, source.clone(), false, FxHashMap::default(), Vec::new(), vec![fo4.clone()]).unwrap();
        let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
        let eids = mapper::EidIndex::from_masters(&[fo4.clone()], &sigs, &mut world.names);
        let mut state = MapperState::new(mapper_options(&world), Arc::new(eids));
        let hooked = world.source_key(0x01_000803).unwrap();
        let hooks = Hooks {
            admit: vec![Box::new(move |_, c: &mut Cand| if c.source == hooked { Outcome::drop("test_hook", "hooked") } else { Outcome::KEEP })],
            ..Hooks::default()
        };
        let mut config = DriverConfig::for_pair(&world);
        config.excluded_bases.insert(hooked);
        let enumeration: Vec<(Sig, u32)> = [(*b"FLST", 0x01_000801), (*b"MISC", 0x01_000800), (*b"MISC", 0x01_000802), (*b"MISC", 0x01_000803), (*b"REFR", 0x01_000804)].into();
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, vec![fo4], Some(source));
        let mut emitter = Emitter::new("fo4", &["Fallout4.esm".to_string()], None);
        let mut report = run(&mut world, &mut state, &hooks, &config, &enumeration, &mut out, &mut emitter).unwrap();
        finish(&mut report, &config);

        assert_eq!((report.totals.translated, report.totals.vanilla_remapped, report.totals.dropped), (2, 1, 2), "{:?}", report.warnings);
        assert_eq!(report.decisions.iter().map(|d| d.kind).collect::<Vec<_>>(), ["test_hook", "excluded_base"]);
        let list = out.target_record(0x01_000801).expect("FLST written at its preserved id");
        let lnams: Vec<&[u8]> = list.subs.iter().filter(|s| s.sig == *b"LNAM").map(|s| &s.data[..]).collect();
        assert_eq!(lnams, [&0x01_000800u32.to_le_bytes()[..], &0x00_000900u32.to_le_bytes()[..]]);
        assert!(out.target_record(0x01_000800).is_some());
        assert!(out.target_record(0x01_000802).is_none(), "vanilla-remapped records are not written");
        assert_eq!(report.full_plugin.translated_by_signature.get(b"FLST"), Some(&1));
        assert_eq!(report.warnings.last().unwrap(), "full_plugin_state:unresolved_refs=0;target_master_refs=1");
    }

    /// Starfield.esm's `DebugRange` and `QASmoke` cells took FO4's `coc` targets: a cross-game record the output
    /// owns gets `<eid><source>` when a FO4 master uses its EditorID.
    #[test]
    fn cross_game_records_never_keep_a_vanilla_editor_id() {
        let fo4 = Arc::new(
            Plugin::from_records(
                "Fallout4.esm",
                &[],
                &[
                    rec(b"CELL", 0x09BD2A, &[(b"EDID", eid("DebugRange"))]),
                    rec(b"QUST", 0x0003F5, &[(b"EDID", eid("MQ101"))]),
                    rec(b"STAT", 0x000901, &[(b"EDID", eid("MQ101starfield"))]),
                ],
            )
            .unwrap(),
        );
        let source = Arc::new(
            Plugin::from_records(
                "Starfield.esm",
                &[],
                &[
                    rec(b"CELL", 0x09BD2A, &[(b"EDID", eid("DebugRange"))]),
                    rec(b"QUST", 0x003448, &[(b"EDID", eid("mq101"))]),
                    rec(b"QUST", 0x003449, &[(b"EDID", eid("MQ105"))]),
                ],
            )
            .unwrap(),
        );
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: false };
        let mut world = World::new(config, source.clone(), false, FxHashMap::default(), Vec::new(), vec![fo4.clone()]).unwrap();
        let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
        let eids = mapper::EidIndex::from_masters(&[fo4.clone()], &sigs, &mut world.names);
        let mut state = MapperState::new(mapper_options(&world), Arc::new(eids));
        let config = DriverConfig::for_pair(&world);
        let enumeration: Vec<(Sig, u32)> = [(*b"CELL", 0x09BD2A), (*b"QUST", 0x003448), (*b"QUST", 0x003449)].into();
        let target = Plugin::from_records("Starfield.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, vec![fo4], Some(source));
        let mut emitter = Emitter::new("fo4", &["Fallout4.esm".to_string()], None);
        let report = run(&mut world, &mut state, &Hooks::default(), &config, &enumeration, &mut out, &mut emitter).unwrap();

        let written = |sig: &[u8; 4], eid: &str| {
            out.target_form_ids(sig).into_iter().filter_map(|id| out.target_record(id)).any(|r| r.first(b"EDID") == Some(&[eid.as_bytes(), &[0]].concat()[..]))
        };
        assert!(written(b"CELL", "DebugRangestarfield"), "{:?}", report.warnings);
        assert!(written(b"QUST", "mq101starfield1"), "a free name past every master's, case-insensitive");
        assert!(written(b"QUST", "MQ105"), "a name FO4 does not use stays");
        assert!(report.warnings.iter().any(|w| w == "target_edid_collision_renamed:DebugRange->DebugRangestarfield"));
    }

    /// A listed edit of a converted record is written over it and keeps the keywords only the base conversion
    /// gave it; an unlisted edit stays the master's; an edit with no converted record is dropped, not written
    /// at FormID 0.
    #[test]
    fn listed_base_edits_are_written_over_the_converted_record() {
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let keyword = 0x00_000123u32.to_le_bytes().to_vec();
        let fnv = Arc::new(
            Plugin::from_records(
                "FNV.esm",
                &["Fallout4.esm"],
                &[
                    rec(b"MISC", 0x01_000900, &[(b"EDID", eid("Thing")), (b"KSIZ", 1u32.to_le_bytes().to_vec()), (b"KWDA", keyword.clone())]),
                    rec(b"MISC", 0x01_000901, &[(b"EDID", eid("Other"))]),
                ],
            )
            .unwrap(),
        );
        let source = Arc::new(
            Plugin::from_records(
                "Mod.esp",
                &["FalloutNV.esm"],
                &[rec(b"MISC", 0x00_000900, &[(b"EDID", eid("ThingRenamed"))]), rec(b"MISC", 0x00_000901, &[(b"EDID", eid("Other"))]), rec(b"MISC", 0x00_000902, &[(b"EDID", eid("Gone"))])],
            )
            .unwrap(),
        );
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "Mod.esp".into(), target_localized: false };
        let masters = vec![fo4, fnv];
        let mut world = World::new(config, source.clone(), false, FxHashMap::default(), Vec::new(), masters.clone()).unwrap();
        let (game, fnv_name, null) = (world.names.intern("FalloutNV.esm"), world.names.intern("FNV.esm"), world.names.intern("__null__"));
        for (local, target) in [(0x900, FormKey { plugin: fnv_name, local: 0x900 }), (0x901, FormKey { plugin: fnv_name, local: 0x901 }), (0x902, FormKey { plugin: null, local: 0 })] {
            world.mapper.insert(FormKey { plugin: game, local }, target);
        }
        let mut state = MapperState::new(mapper_options(&world), Arc::new(mapper::EidIndex::default()));
        let mut config = DriverConfig::for_pair(&world);
        config.base_overrides.insert(FormKey { plugin: game, local: 0x900 }, base_override::BaseOverride { translate: true, strip_precombines: false });
        let enumeration: Vec<(Sig, u32)> = [(*b"MISC", 0x00_000900), (*b"MISC", 0x00_000901), (*b"MISC", 0x00_000902)].into();
        let target = Plugin::from_records("Mod.esp", &["Fallout4.esm", "FNV.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, masters, Some(source));
        let mut emitter = Emitter::new("fo4", &["Fallout4.esm".to_string(), "FNV.esm".to_string()], None);
        let report = run(&mut world, &mut state, &Hooks::default(), &config, &enumeration, &mut out, &mut emitter).unwrap();

        let written = out.target_record(0x01_000900).unwrap_or_else(|| panic!("override written; {:?}", report.warnings));
        assert_eq!(written.first(b"EDID"), Some(&eid("ThingRenamed")[..]), "the mod's edit");
        assert_eq!(written.first(b"KWDA"), Some(&keyword[..]), "the base conversion's keyword");
        assert!(out.target_record(0x01_000901).is_none(), "an unlisted edit is not written");
        assert!(out.target_record(0).is_none());
        assert_eq!((report.totals.translated, report.totals.vanilla_remapped, report.totals.dropped), (1, 1, 1), "{:?}", report.warnings);
        assert!(report.decisions.iter().any(|d| d.kind == "unmapped_base_record"));
    }

    /// References to a record the merge dropped (seeded onto FNV.esm) land on the FNV.esm key in every site kind. Nothing
    /// is written as an FNV.esm override, and a record sharing an FNV.esm EditorID but not seeded stays the source's own.
    #[test]
    fn seeded_references_land_on_a_converted_master_that_never_folds_by_editor_id() {
        fn wstring(text: &str) -> Vec<u8> {
            [&(text.len() as u16).to_le_bytes()[..], text.as_bytes()].concat()
        }
        let (weapon, ammo) = (0x00_000A00u32, 0x00_000A01u32);
        let vmad = [
            &6i16.to_le_bytes()[..],
            &2i16.to_le_bytes(),
            &1u16.to_le_bytes(),
            &wstring("TestScript"),
            &[0],
            &1u16.to_le_bytes(),
            &wstring("Target"),
            &[1, 1],
            &0u16.to_le_bytes(),
            &(-1i16).to_le_bytes(),
            &weapon.to_le_bytes(),
        ]
        .concat();
        // The fixture runs on the generic fo76 schema: FVPA rows are (component, count, curve table).
        let fvpa = [ammo.to_le_bytes(), 1u32.to_le_bytes(), 0u32.to_le_bytes()].concat();
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let fnv = Arc::new(
            Plugin::from_records(
                "FNV.esm",
                &["Fallout4.esm"],
                &[
                    rec(b"WEAP", 0x01_000900, &[(b"EDID", eid("Weap10mmPistol"))]),
                    rec(b"AMMO", 0x01_000901, &[(b"EDID", eid("Ammo10mm"))]),
                    rec(b"MISC", 0x01_000950, &[(b"EDID", eid("SharedName"))]),
                ],
            )
            .unwrap(),
        );
        let source = Arc::new(
            Plugin::from_records(
                "Fallout3.esm",
                &[],
                &[
                    rec(b"MISC", 0x000801, &[(b"EDID", eid("SharedName"))]),
                    rec(b"MISC", 0x000802, &[(b"EDID", eid("Scripted")), (b"VMAD", vmad)]),
                    rec(b"FLST", 0x000803, &[(b"EDID", eid("List")), (b"LNAM", weapon.to_le_bytes().to_vec()), (b"LNAM", ammo.to_le_bytes().to_vec())]),
                    rec(b"COBJ", 0x000804, &[(b"EDID", eid("Recipe")), (b"FVPA", fvpa), (b"CNAM", weapon.to_le_bytes().to_vec())]),
                    rec(b"WEAP", 0x000806, &[(b"EDID", eid("FO3Unique"))]),
                ],
            )
            .unwrap(),
        );
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "FO3.esm".into(), target_localized: false };
        let masters = vec![fo4.clone(), fnv.clone()];
        let mut world = World::new(config, source.clone(), false, FxHashMap::default(), Vec::new(), masters.clone()).unwrap();
        let (source_name, fnv_name) = (world.names.intern("Fallout3.esm"), world.names.intern("FNV.esm"));
        for (source_local, fnv_local) in [(weapon, 0x900), (ammo, 0x901)] {
            world.mapper.insert(FormKey { plugin: source_name, local: source_local }, FormKey { plugin: fnv_name, local: fnv_local });
        }
        let sigs: Vec<Sig> = world.target_defs.recs.keys().copied().collect();
        let every = mapper::EidIndex::from_masters(&masters, &sigs, &mut world.names);
        assert!(every.find("SharedName", b"MISC").is_some(), "an unfiltered index would fold SharedName onto FNV.esm");
        let eids = mapper::EidIndex::from_official_masters(&masters, &["fnv.esm".to_string()], &sigs, &mut world.names);
        assert_eq!(eids.find("SharedName", b"MISC"), None);
        let mut state = MapperState::new(mapper_options(&world), Arc::new(eids));
        let config = DriverConfig::for_pair(&world);
        let enumeration: Vec<(Sig, u32)> =
            [(*b"MISC", 0x000801), (*b"MISC", 0x000802), (*b"FLST", 0x000803), (*b"COBJ", 0x000804), (*b"WEAP", 0x000806)].into();
        let target = Plugin::from_records("FO3.esm", &["Fallout4.esm", "FNV.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, masters, Some(source));
        let mut emitter = Emitter::new("fo4", &["Fallout4.esm".to_string(), "FNV.esm".to_string()], None);
        let mut report = run(&mut world, &mut state, &Hooks::default(), &config, &enumeration, &mut out, &mut emitter).unwrap();
        finish(&mut report, &config);

        let (fnv_weapon, fnv_ammo) = (0x01_000900u32.to_le_bytes(), 0x01_000901u32.to_le_bytes());
        let holds = |form_id: u32, sub: &[u8; 4], raw: &[u8; 4]| {
            let rec = out.target_record(form_id).unwrap_or_else(|| panic!("{form_id:06X} written; {:?}", report.warnings));
            rec.subs.iter().filter(|s| s.sig == *sub).any(|s| s.data.windows(4).any(|w| w == raw))
        };
        assert!(holds(0x02_000802, b"VMAD", &fnv_weapon), "VMAD object property");
        assert!(holds(0x02_000803, b"LNAM", &fnv_weapon) && holds(0x02_000803, b"LNAM", &fnv_ammo), "FLST entries");
        assert!(holds(0x02_000804, b"CNAM", &fnv_weapon), "COBJ result");
        assert!(holds(0x02_000804, b"FVPA", &fnv_ammo), "COBJ component");
        let mut ctda_param = weapon.to_le_bytes();
        let mapper = mapper::Mapper { state: &mut state, map: &mut world.mapper };
        assert!(mapper.rewrite_raw_formid_at(&mut ctda_param, 0).is_some());
        assert_eq!(ctda_param, fnv_weapon, "CTDA parameter");
        assert!(out.target_record(0x02_000801).is_some(), "an EditorID shared with FNV.esm alone does not fold");
        assert!(out.target_record(0x02_000806).is_some(), "a FO3-unique weapon is untouched");
        for dropped in [0x02_000A00, 0x02_000A01, 0x01_000900, 0x01_000901, 0x01_000950] {
            assert!(out.target_record(dropped).is_none(), "{dropped:08X}: no FO3 copy and no FNV.esm override");
        }
        assert_eq!(report.totals.vanilla_remapped, 0);
    }
}
