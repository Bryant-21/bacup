//! Subset translation: the stage's per-record pipeline on a caller-chosen list of source records after
//! [`crate::run`] has finished, for the structured writers that translate late (Convert Interior Cells, Emit
//! Projected NavMeshes, Emit Starfield Cells + Placed Refs).
//!
//! The stage's `World` is not kept: [`Persisted`] holds what a later subset needs (the mapper table and allocator
//! state, the plugin-name ids its FormKeys use, and the run settings the hooks read). A [`Session`] puts it into a
//! fresh `World` over the same source and masters, rebuilds the pair's hooks and runs the pipeline per record.
//! [`Session::emit`] encodes a record when the caller wants it.

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sig};
use conv_translate::driver::class_a::ClassA;
use conv_translate::driver::mapper::{Journal, Mapper, MapperState};
use conv_translate::driver::paths::Relocation;
use conv_translate::driver::nvnm::{self, Cleanup};
use conv_translate::driver::{self, Cand, Disposition, DriverConfig, Hooks, Parts, Step};
use conv_translate::emit::Emitter;
use conv_translate::order::Normalized;
use conv_translate::site::{FormKey, PluginNames};
use conv_translate::world::{Outcome, World};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::Options;

pub struct Persisted {
    pub state: MapperState,
    /// source → target, keyed by `names` ids.
    pub map: FxHashMap<FormKey, FormKey>,
    pub names: PluginNames,
    pub skip: FxHashSet<Sig>,
    pub relocation: Relocation,
    pub whole_plugin: bool,
}

/// Call after [`crate::run`]: moves the mapper table out of the stage's `world`, which the caller then drops.
pub fn persist(world: &mut World, state: MapperState, opts: &Options) -> Result<Persisted, ConversionError> {
    let skip = crate::skip_signatures(world, opts)?;
    let mut relocation = DriverConfig::for_pair(world).relocation;
    if let Some(r) = &opts.relocation {
        relocation = r.clone();
    }
    Ok(Persisted { state, map: std::mem::take(&mut world.mapper), names: world.names.clone(), skip, relocation, whole_plugin: opts.whole_plugin })
}

#[derive(Default)]
pub struct SubsetOptions {
    /// Translate records whose signature is in `skip_records`.
    pub ignore_skip: bool,
    /// Take back what each record's pass A allocates; the caller allocates each record's own id first.
    pub ephemeral: bool,
    /// Run class A even where the main stage does not.
    pub class_a: bool,
    /// Steps before the pair's `admit` hooks (a writer's own source rewrite).
    pub before: Vec<Step>,
    /// Rewrite `NVNM`/`MNAM` in pass A with this cleanup for a pair the driver does not rewrite; a failure fails
    /// the record.
    pub navmesh_cleanup: Option<Cleanup>,
}

/// A writer's edit after class A and before the order kernel.
pub type Edit<'e> = &'e (dyn Fn(&World, &mut Cand) + Sync);

/// A [`Persisted`] state installed in a `World`; dropping the session puts it back.
pub struct Session<'a> {
    world: &'a mut World,
    persisted: &'a mut Persisted,
    parts: Parts,
    hooks: Hooks,
    config: DriverConfig,
    ephemeral: bool,
}

impl<'a> Session<'a> {
    /// `world` is a fresh `World` over the stage's source, its strings and the target masters.
    pub fn open(world: &'a mut World, persisted: &'a mut Persisted, opts: SubsetOptions) -> Result<Self, ConversionError> {
        let w = &*world;
        let interned = std::iter::once(&w.source.name).chain(&w.source.masters).chain(w.masters.iter().map(|m| &m.name)).chain(std::iter::once(&w.config.output_plugin));
        for name in interned {
            if persisted.names.get(name) != w.names.get(name) {
                return Err(ConversionError::InvalidData(format!("plugin {name}: subset world id {:?}, stage id {:?}", w.names.get(name), persisted.names.get(name))));
            }
        }
        world.names = std::mem::take(&mut persisted.names);
        world.mapper = std::mem::take(&mut persisted.map);
        if matches!(world.config.source_game.as_str(), "fnv" | "fo3") && world.config.target_game == "fo4" {
            let mut run = conv_rules_legacy::translate::lane_c::LegacyRun::for_world(world);
            run.skip = persisted.skip.clone();
            run.whole_plugin = persisted.whole_plugin;
            conv_rules_legacy::translate::lane_c::install(world, run);
        }
        let mut hooks = crate::hooks(world, &persisted.skip, false)?;
        let mut admit = opts.before;
        if opts.ignore_skip {
            admit.push(Box::new(|_, c: &mut Cand| {
                c.ignore_skip = true;
                Outcome::KEEP
            }));
        }
        admit.append(&mut hooks.admit);
        hooks.admit = admit;
        let mut parts = Parts::new(world)?;
        if let Some(cleanup) = opts.navmesh_cleanup {
            let cx = parts.nvnm.clone();
            hooks.on_allocate.insert(
                0,
                Box::new(move |_, mapper: &mut Mapper, c: &mut Cand| match nvnm::rewrite_record(&mut c.rec, &mut c.kinds, mapper, &cx, cleanup) {
                    Ok(()) => Outcome::KEEP,
                    Err(e) => Outcome::fail(format!("fo76_navm:{e}")),
                }),
            );
        }
        if opts.class_a && parts.class_a.is_none() {
            parts.class_a = Some(ClassA::new(world.target_defs.clone(), world.source_defs.clone())?);
        }
        let mut config = DriverConfig::for_pair(world);
        config.preallocate = false;
        config.whole_plugin = persisted.whole_plugin;
        config.relocation = persisted.relocation.clone();
        Ok(Session { world, persisted, parts, hooks, config, ephemeral: opts.ephemeral })
    }

    pub fn world(&self) -> &World {
        self.world
    }

    pub fn mapper(&mut self) -> Mapper<'_> {
        Mapper { state: &mut self.persisted.state, map: &mut self.world.mapper }
    }

    /// `records` (source signature and raw FormID) in the caller's order: pass P in parallel, pass A in
    /// order, then `post`/`target`, class A, `edit` and the order kernel. A kernel drop leaves the
    /// record `Dropped`. EditorID collision donors are not merged.
    pub fn translate(&mut self, records: &[(Sig, u32)], edit: Option<Edit<'_>>) -> Vec<Cand> {
        let mut out = Vec::new();
        for chunk in records.chunks(driver::CHUNK) {
            let mut cands = driver::pass_p(self.world, &self.parts, &self.persisted.state, &self.hooks, &self.config, chunk);
            for c in &mut cands {
                c.collision_donor = None;
            }
            for i in 0..cands.len() {
                let ephemeral = self.ephemeral && cands[i].live();
                let next_object_id = self.persisted.state.next_object_id;
                if ephemeral {
                    self.persisted.state.journal = Some(Journal::default());
                }
                driver::pass_a(self.world, &self.parts, &mut self.persisted.state, &self.hooks, &mut cands[i..i + 1]);
                if ephemeral && let Some(journal) = self.persisted.state.journal.take() {
                    for key in journal.keys {
                        self.world.mapper.remove(&key);
                    }
                    for local in journal.used {
                        self.persisted.state.used.remove(&local);
                    }
                    self.persisted.state.next_object_id = next_object_id;
                }
            }
            let (world, parts, hooks, config) = (&*self.world, &self.parts, &self.hooks, &self.config);
            cands.par_iter_mut().filter(|c| c.live()).for_each(|c| pass_f(world, parts, hooks, config, edit, c));
            if records.len() == chunk.len() {
                return cands;
            }
            if out.is_empty() {
                out.reserve_exact(records.len());
            }
            out.extend(cands);
        }
        out
    }

    pub fn emit(&self, cand: &Cand, emitter: &mut Emitter) -> Rec {
        let w = &*self.world;
        emitter.emit(&w.target_defs, &w.source_defs, &self.parts.tflags, &w.names, &cand.source_sig, &cand.rec, &cand.kinds)
    }

    /// Encodes a translated record while deferring string allocation until its turn in placement order.
    pub fn prepare_emission(&self, cand: Cand) -> conv_translate::rec::TRec {
        let mut rec = cand.rec;
        (rec.subs, rec.sites) = conv_translate::emit::encode(
            &self.world.target_defs, &self.world.source_defs, &self.parts.tflags, &cand.source_sig, &rec, &cand.kinds,
        );
        rec.warnings = Vec::new();
        rec
    }

    pub fn target_masters(&self) -> &[u16] {
        &self.parts.target_masters
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.persisted.map = std::mem::take(&mut self.world.mapper);
        self.persisted.names = self.world.names.clone();
    }
}

/// Marks a record the order kernel dropped after it counted as translated.
pub struct KernelDropped;

pub fn kernel_dropped(c: &Cand) -> bool {
    c.note::<KernelDropped>().is_some()
}

fn pass_f(world: &World, parts: &Parts, hooks: &Hooks, config: &DriverConfig, edit: Option<Edit<'_>>, c: &mut Cand) {
    for hook in hooks.post.iter().chain(&hooks.target) {
        let outcome = hook(world, c);
        if !c.apply(outcome) {
            return;
        }
    }
    if let Some(class_a) = &parts.class_a {
        let report = class_a.apply(&c.source_sig, &mut c.rec, &mut c.kinds);
        c.decisions.extend(report.decisions.into_iter().map(|message| conv_translate::world::Decision { kind: "class_a_normalize", message }));
        c.warnings.extend(report.warnings.iter().map(ToString::to_string));
    }
    if let Some(edit) = edit {
        edit(world, c);
        if !c.live() {
            return;
        }
    }
    if let Normalized::Drop(_) = parts.kernel.normalize(Some(&c.source_sig), &mut c.rec, &mut c.kinds) {
        c.disposition = Disposition::Dropped;
        c.notes.push(Box::new(KernelDropped));
        return;
    }
    config.relocation.apply(&mut c.rec, &c.kinds);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::world::{RunConfig, World};
    use rustc_hash::FxHashMap;

    use super::*;

    fn rec(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect() }
    }

    fn world(source: &Arc<Plugin>, starfield: &Arc<Plugin>) -> World {
        let config = RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Mod.esp".into(), target_localized: false };
        World::new(config, source.clone(), false, FxHashMap::default(), Vec::new(), vec![starfield.clone()]).unwrap()
    }

    /// The main stage translates the STAT and skips the REFR (FO4 to Starfield `skip_records`); a later session over a
    /// fresh world translates the REFR alone with the stage's mapper, and its allocation persists.
    #[test]
    fn a_session_translates_a_skipped_record_with_the_stage_state() {
        let source = Arc::new(
            Plugin::from_records(
                "Mod.esp",
                &[],
                &[rec(b"STAT", 0x000800, &[(b"EDID", b"Rock\0".to_vec())]), rec(b"REFR", 0x000801, &[(b"NAME", 0x000800u32.to_le_bytes().to_vec())])],
            )
            .unwrap(),
        );
        let starfield = Arc::new(Plugin::from_records("Starfield.esm", &[], &[]).unwrap());
        let mut main = world(&source, &starfield);
        let target = Plugin::from_records("Mod.esp", &["Starfield.esm"], &[]).unwrap();
        let mut out = conv_core::world::World::new(target, vec![starfield.clone()], Some(source.clone()));
        let mut emitter = Emitter::new("starfield", &["Starfield.esm".to_string()], None);
        let opts = Options::default();
        let ran = crate::run(&mut main, &opts, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
        assert_eq!(ran.report.by_sig[b"REFR"].dropped, 1);
        let mut persisted = persist(&mut main, ran.state, &opts).unwrap();
        drop(main);
        let stat = persisted.map.len();

        let mut later = world(&source, &starfield);
        let mut session = Session::open(&mut later, &mut persisted, SubsetOptions { ignore_skip: true, ..Default::default() }).unwrap();
        let mut cands = session.translate(&[(*b"REFR", 0x000801)], None);
        let c = cands.pop().unwrap();
        assert!(c.live(), "{:?}", c.warnings);
        let written = session.emit(&c, &mut emitter);
        assert_eq!(written.form_id, 0x01_000801);
        assert_eq!(written.first(b"NAME"), Some(&0x01_000800u32.to_le_bytes()[..]));
        drop(session);
        assert_eq!(persisted.map.len(), stat, "the session reuses the identity the stage registered for the REFR");
    }
}
