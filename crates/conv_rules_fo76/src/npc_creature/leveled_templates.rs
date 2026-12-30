//! `materialize_leveled_template_npcs` (to FO4 from FO76, FNV, FO3 and Starfield; all but FO76 are
//! target-only, see `Materialize::target_only`). FO4's CK rejects template actors inside LVLN lists, so every
//! LVLN entry naming an active template actor is repointed at a new LVLN of concrete clones.
//! - Slots: the actor's TPTA (13 template slots). A master actor takes its slots from the FO76 source actor
//!   that maps to it, with unset slots filled from TPLT per the ACBS template flags; so does an actor of our own
//!   whose TPLT is a list.
//! - Scripted actors (VMAD on the source, the actor, or the Script slot's terminals) are skipped, and so are
//!   FNV/FO3 creatures, whose templates the creature corpus resolves after the fixups.
//! - Variants: the Traits slot's terminals (LVLN leaves and NPC_ chains, duplicates kept as weights),
//!   filtered to the actor's sex when any match, at most 64; paired with the Stats slot's tiers when it has
//!   several. Each clone overlays each slot's category from that slot's terminal, drops TPTA/TPLT and the
//!   template flags, and gets `<EDID>_MAT_<k>`.
//! - The variant list `<EDID>_MAT_LIST` has one LVLO per clone at the clone's ACBS level, the weakest band
//!   anchored at 1.
//! - A FaceGen alias manifest (`.bacup/materialized_npc_facegen.json`) goes to the mod path for the asset
//!   phase.

use conv_core::error::ConversionError;
use std::collections::BTreeMap;
use std::path::PathBuf;

use conv_core::plugin::{Rec, Sub};
use conv_core::strings::StringTables;
use conv_core::world::{FormKey, World};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;

use super::creature::edid;
use super::lstrings::{id_for_text, id_for_unresolved, table_type};
use super::npc_encode::NpcEncoder;
use super::{LVLN, NPC_, u16_at, u32_at};
use super::{BuildCtx, Outcome, Rules};
use conv_core::engine::RuleFactory;
use super::support::FormIdLayouts;

pub const MATERIALIZE_LEVELED_TEMPLATE_NPCS: RuleFactory = RuleFactory { name: "materialize_leveled_template_npcs", build: |c| super::rule_set(build(c)) };
const NAME: &str = MATERIALIZE_LEVELED_TEMPLATE_NPCS.name;

const SLOT_COUNT: usize = 13;
const TRAITS_SLOT: usize = 0;
const STATS_SLOT: usize = 1;
const SCRIPT_SLOT: usize = 9;
const MAX_VARIANTS: usize = 64;
const ACBS_FEMALE: u32 = 0x0000_0001;
const ACBS_PC_LEVEL_MULT: u32 = 0x0000_0080;
const ACBS_TRAITS_MASK: u32 = 0x0008_0005;
const ACBS_STATS_MASK: u32 = 0x0004_0090;
const ACBS_MODEL_ANIMATION_MASK: u32 = 0x0000_0100;
const ACBS_ATTACK_DATA_MASK: u32 = 0x0000_0400;
const ACBS_CALC_FOR_EACH_TEMPLATE: u32 = 0x0000_0200;
const MAX_WARNINGS: usize = 256;
const RACE_DATA_FLAGS: usize = 32;
const RACE_FACEGEN_HEAD: u32 = 0x0000_0002;
const SYNTH_NPC: &str = "__synth_materialized_npc__";
const SYNTH_LIST: &str = "__synth_materialized_npc_list__";
const MANIFEST: &str = ".bacup/materialized_npc_facegen.json";
const MASTER_TEXT: &[u8] = b"\xFF\xFFLST";
const MASTER_UNRESOLVED: &[u8] = b"\xFF\xFFLSU";

type Slots = [Option<FormKey>; SLOT_COUNT];

fn build(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    // Skyrim SE strips TPLT/TPTA in translate and restores TPLT at ESP build, after this rule; Oblivion has no templates.
    if ctx.target_game != "fo4" || !matches!(ctx.source_game, "fo76" | "fnv" | "fo3" | "starfield") {
        return Ok(None);
    }
    let encoder = NpcEncoder::for_game(ctx.target_game)?;
    let (npc_formids, lvln_formids) = (FormIdLayouts::for_record(ctx.target_game, &NPC_)?, FormIdLayouts::for_record(ctx.target_game, &LVLN)?);
    let target_only = ctx.source_game != "fo76";
    Ok(Some(Box::new(Materialize { encoder, npc_formids, lvln_formids, mod_path: ctx.mod_path.map(PathBuf::from), target_only })))
}

struct Materialize {
    encoder: NpcEncoder,
    npc_formids: FormIdLayouts,
    lvln_formids: FormIdLayouts,
    mod_path: Option<PathBuf>,
    /// FNV/FO3/Starfield: only the output's own template actors, slots from their own TPTA plus TPLT per the
    /// ACBS template flags; vanilla-remapped master actors keep their FO4 entries and no source record is
    /// read.
    target_only: bool,
}

#[derive(Clone, Copy)]
struct SourceTemplate {
    slots: Slots,
    has_vmad: bool,
}

#[derive(Serialize)]
struct FacegenAlias {
    source_plugin: String,
    source_local: u32,
    target_plugin: String,
    target_local: u32,
}

#[derive(Serialize)]
struct MaterializedNpcEntry {
    source_actor_plugin: String,
    source_actor_local: u32,
    traits_source_plugin: String,
    traits_source_local: u32,
    clone_local: u32,
}

#[derive(Serialize)]
struct Manifest {
    aliases: Vec<FacegenAlias>,
    materializations: Vec<MaterializedNpcEntry>,
    template_lists: BTreeMap<String, String>,
}

struct Run<'a, 'h> {
    rule: &'a Materialize,
    w: &'a mut World<'h>,
    sources_of: FxHashMap<FormKey, Vec<FormKey>>,
    cache: FxHashMap<FormKey, Option<Rec>>,
    source_templates: FxHashMap<FormKey, Option<SourceTemplate>>,
    lists_of: FxHashMap<FormKey, FormKey>,
    clones: Vec<Rec>,
    lists: Vec<Rec>,
    /// Targets of FNV/FO3 creatures (CREA): the creature corpus rewrites them after the fixups and resolves
    /// their templates itself, so a clone made here copies the translate stand-in (a vanilla race, no skin)
    /// and spawns it.
    corpus_creatures: FxHashSet<FormKey>,
    aliases: Vec<FacegenAlias>,
    materializations: Vec<MaterializedNpcEntry>,
    warnings: Vec<String>,
}

impl Rules for Materialize {
    fn run(&self, w: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        let mut lists: Vec<u32> = w.target_form_ids(&LVLN);
        lists.sort_unstable_by_key(|raw| raw & 0x00FF_FFFF);
        let mut mappings: Vec<(FormKey, FormKey)> = w.mappings().collect();
        mappings.sort_unstable_by_key(|(source, _)| (w.name(*source).to_ascii_lowercase(), source.local));
        let mut sources_of: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
        for (source, target) in mappings {
            sources_of.entry(target).or_default().push(source);
        }
        let corpus_creatures = match (&w.source, self.target_only) {
            (Some(source), true) => source.form_ids(b"CREA").iter().filter_map(|raw| w.map_source(w.source_key(*raw))).collect(),
            _ => FxHashSet::default(),
        };
        let mut run = Run {
            rule: self,
            w,
            sources_of,
            cache: FxHashMap::default(),
            source_templates: FxHashMap::default(),
            lists_of: FxHashMap::default(),
            clones: Vec::new(),
            lists: Vec::new(),
            corpus_creatures,
            aliases: Vec::new(),
            materializations: Vec::new(),
            warnings: Vec::new(),
        };
        let mut changed = Vec::new();
        for raw in lists {
            let Some(mut list) = run.w.target_record(raw) else { continue };
            if run.rewrite_entries(&mut list) {
                changed.push(list);
            }
        }
        out.report.changed(NAME, changed.len());
        let template_lists: BTreeMap<String, String> =
            run.lists_of.iter().map(|(actor, list)| (run.label(*actor), run.label(*list))).collect();
        let Run { mut clones, lists, aliases, materializations, warnings, .. } = run;
        match w.strings_mut() {
            Some(strings) => {
                for clone in &mut clones {
                    encode_lstrings(clone, strings);
                }
            }
            None => out.report.warn(NAME, format!("{}: no target string tables", w.target.name)),
        }
        for warning in warnings {
            out.report.warn(NAME, warning);
        }
        for rec in clones.into_iter().chain(lists) {
            w.add(rec);
        }
        w.commit(changed);
        if let Some(mod_path) = &self.mod_path
            && let Err(e) = write_manifest(mod_path, aliases, materializations, template_lists)
        {
            out.report.warn(NAME, e.to_string());
        }
        out
    }
}

fn write_manifest(
    mod_path: &std::path::Path,
    mut aliases: Vec<FacegenAlias>,
    mut materializations: Vec<MaterializedNpcEntry>,
    template_lists: BTreeMap<String, String>,
) -> Result<(), ConversionError> {
    aliases.sort_by(|a, b| {
        (&a.target_plugin, a.target_local, &a.source_plugin, a.source_local).cmp(&(&b.target_plugin, b.target_local, &b.source_plugin, b.source_local))
    });
    aliases.dedup_by(|a, b| {
        (&a.target_plugin, a.target_local, &a.source_plugin, a.source_local) == (&b.target_plugin, b.target_local, &b.source_plugin, b.source_local)
    });
    materializations.sort_by(|a, b| {
        (&a.source_actor_plugin, a.source_actor_local, &a.traits_source_plugin, a.traits_source_local, a.clone_local).cmp(&(
            &b.source_actor_plugin,
            b.source_actor_local,
            &b.traits_source_plugin,
            b.traits_source_local,
            b.clone_local,
        ))
    });
    let path = mod_path.join(MANIFEST);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| ConversionError::context(format!("create facegen manifest dir: {e}"), e))?;
    }
    let payload = serde_json::to_vec_pretty(&Manifest { aliases, materializations, template_lists })
        .map_err(|e| ConversionError::context(format!("encode facegen manifest: {e}"), e))?;
    std::fs::write(&path, payload).map_err(|e| ConversionError::context(format!("write {}: {e}", path.display()), e))
}

impl Run<'_, '_> {
    fn label(&self, fk: FormKey) -> String {
        format!("{}:{:06X}", self.w.name(fk), fk.local)
    }

    fn warn(&mut self, detail: String) {
        if self.warnings.len() < MAX_WARNINGS && !self.warnings.contains(&detail) {
            self.warnings.push(detail);
        }
    }

    fn read(&mut self, fk: FormKey) -> Option<Rec> {
        if let Some(rec) = self.cache.get(&fk) {
            return rec.clone();
        }
        let rec = if self.w.is_target_plugin(fk) {
            self.w.target_raw(fk).and_then(|raw| self.w.target_record(raw))
        } else {
            self.read_master(fk)
        };
        self.cache.insert(fk, rec.clone());
        rec
    }

    /// `fk` from the master it names, decoded for the target: FormIDs in the target's master table, lstrings
    /// as master text (encoded into the target tables when the record is added).
    fn read_master(&mut self, fk: FormKey) -> Option<Rec> {
        let name = self.w.name(fk);
        let index = self.w.masters.iter().position(|m| m.name.eq_ignore_ascii_case(name))?;
        let master = self.w.masters[index].clone();
        let mut rec = master.read((master.own_index() << 24) | fk.local)?;
        let numbering: Vec<Option<u32>> = master
            .masters
            .iter()
            .chain([&master.name])
            .map(|p| self.w.plugin_id(p).and_then(|id| self.w.target_raw(FormKey { plugin: id, local: 0 })).map(|r| r >> 24))
            .collect();
        let own = numbering[master.masters.len()];
        let layouts = if rec.sig == LVLN { &self.rule.lvln_formids } else { &self.rule.npc_formids };
        for sub in &mut rec.subs {
            layouts.renumber(sub, &numbering, own);
        }
        rec.version_control = 0;
        rec.version2 = 0;
        for sub in rec.subs.iter_mut().filter(|s| is_lstring(&s.sig)) {
            let Some(id) = u32_at(&sub.data, 0).filter(|_| sub.data.len() == 4) else { continue };
            let text = if id == 0 { Some(String::new()) } else { self.w.master_strings(index).and_then(|t| t.resolve(id)).map(str::to_string) };
            sub.data = match text {
                Some(text) => [MASTER_TEXT, text.as_bytes()].concat(),
                None => [MASTER_UNRESOLVED, &id.to_le_bytes()].concat(),
            };
        }
        Some(rec)
    }

    /// Face data alone is not FaceGen: every NPC_ carries HCLF, so creatures and robots (no `FaceGen Head`
    /// race) have no FaceGen geometry to copy. An unreadable race keeps the alias.
    fn has_facegen(&mut self, rec: &Rec) -> bool {
        // FNV/FO3 faces are written by the face phase after this rule, so the record has none yet.
        if !self.rule.target_only && !has_face(rec) {
            return false;
        }
        let Some(race) = rec.first(b"RNAM").and_then(|data| u32_at(data, 0)) else { return true };
        let race = self.w.target_key(race);
        self.read(race).as_ref().and_then(race_has_facegen_head).unwrap_or(true)
    }

    fn rewrite_entries(&mut self, list: &mut Rec) -> bool {
        let mut changed = false;
        for i in 0..list.subs.len() {
            if list.subs[i].sig != *b"LVLO" {
                continue;
            }
            let Some(entry) = lvlo_reference(self.w, &list.subs[i].data) else {
                self.warn(format!("issue:invalid_lvlo_reference:list={:08X}", list.form_id));
                continue;
            };
            let Some(replacement) = self.materialize(entry) else { continue };
            let Some(raw) = self.w.target_raw(replacement) else { continue };
            let offset = if list.subs[i].data.len() >= 12 { 4 } else { 2 };
            list.subs[i].data[offset..offset + 4].copy_from_slice(&raw.to_le_bytes());
            changed = true;
        }
        changed
    }

    fn materialize(&mut self, actor: FormKey) -> Option<FormKey> {
        if let Some(list) = self.lists_of.get(&actor) {
            return Some(*list);
        }
        let Some(base) = self.read(actor) else {
            let label = self.label(actor);
            self.warn(format!("issue:actor_read_failed:actor={label}"));
            return None;
        };
        if base.sig != NPC_ {
            return None;
        }
        let own = self.w.is_target_plugin(actor);
        if self.rule.target_only && (!own || self.corpus_creatures.contains(&actor)) {
            return None;
        }
        let mut slots = self.template_slots_of(&base, false);
        let default = base.first(b"TPLT").and_then(|d| u32_at(d, 0)).filter(|r| *r != 0).map(|r| self.w.target_key(r));
        // FO4 follows a TPLT to an NPC_ by itself, but one to a second list ends in its default NPC, a bodiless synth.
        if self.rule.target_only || default.is_some_and(|d| self.read(d).is_some_and(|r| r.sig == LVLN)) {
            fill_default_slots(&mut slots, &base, default);
        }
        let source = if own { None } else { self.source_template(actor) };
        if let Some(s) = source
            && s.slots.iter().any(Option::is_some)
        {
            slots = s.slots;
        }
        if slots.iter().all(Option::is_none) {
            return None;
        }
        let scripted = source.is_some_and(|s| s.has_vmad)
            || base.first(b"VMAD").is_some()
            || slots[SCRIPT_SLOT].is_some_and(|target| {
                self.terminals(target, SCRIPT_SLOT).into_iter().any(|t| self.read(t).is_some_and(|r| r.first(b"VMAD").is_some()))
            });
        if scripted {
            return None;
        }

        let mut traits = match slots[TRAITS_SLOT] {
            Some(target) => self.terminals(target, TRAITS_SLOT),
            None => vec![actor],
        };
        if traits.is_empty() {
            let label = self.label(actor);
            self.warn(format!("issue:traits_unresolved:actor={label}"));
            return None;
        }
        if let Some(female) = is_female(&base) {
            let matching: Vec<FormKey> =
                traits.iter().copied().filter(|t| self.read(*t).is_some_and(|r| is_female(&r) == Some(female))).collect();
            if !matching.is_empty() {
                traits = matching;
            }
        }
        traits.truncate(MAX_VARIANTS);
        let tiers = slots[STATS_SLOT].map(|target| self.terminals(target, STATS_SLOT)).unwrap_or_default();

        let origin = self.origin_of(actor);
        let base_eid = edid(&base).unwrap_or_else(|| format!("TemplateActor_{:06X}", origin.local));
        let mut variants: Vec<(FormKey, u16)> = Vec::new();
        let mut seen: FxHashMap<(FormKey, Option<FormKey>), usize> = FxHashMap::default();
        for (index, (traits_source, stats_source)) in plan_variant_pairs(&traits, &tiers, MAX_VARIANTS).into_iter().enumerate() {
            let Some(mut clone) = self.variant(&base, &slots, traits_source, stats_source) else {
                let label = self.label(actor);
                self.warn(format!("issue:variant_failed:actor={label}"));
                continue;
            };
            let copy = seen.entry((traits_source, stats_source)).or_default();
            *copy += 1;
            let copy = *copy;
            let stats = stats_source.map_or_else(|| "none".to_string(), |stats| self.identity(self.origin_of(stats)));
            let identity = format!("{}|{}|{stats}|{copy}", self.identity(origin), self.identity(self.origin_of(traits_source)));
            let Some(clone_fk) = self.allocate(SYNTH_NPC, "NPC_.mat", identity) else { return None };
            clone.form_id = self.w.target_raw(clone_fk).expect("target key");
            set_edid(&mut clone, &format!("{base_eid}_MAT_{index}"));
            self.rule.encoder.normalize(&mut clone);
            let face = match self.read(traits_source) {
                Some(traits) if self.has_facegen(&traits) => Some(traits_source),
                _ => self.has_facegen(&base).then_some(actor),
            };
            if let Some(face) = face {
                self.aliases.push(FacegenAlias {
                    source_plugin: self.w.name(face).to_string(),
                    source_local: face.local,
                    target_plugin: self.w.target.name.clone(),
                    target_local: clone_fk.local,
                });
            }
            self.materializations.push(MaterializedNpcEntry {
                source_actor_plugin: self.w.name(actor).to_string(),
                source_actor_local: actor.local,
                traits_source_plugin: self.w.name(traits_source).to_string(),
                traits_source_local: traits_source.local,
                clone_local: clone_fk.local,
            });
            variants.push((clone_fk, acbs_level(&clone).unwrap_or(1).max(1)));
            self.clones.push(clone);
        }
        if variants.is_empty() {
            return None;
        }
        let list = self.variant_list(&base_eid, origin, variants)?;
        self.lists_of.insert(actor, list);
        Some(list)
    }

    fn origin_of(&self, target: FormKey) -> FormKey {
        self.sources_of.get(&target).and_then(|sources| sources.first().copied()).unwrap_or(target)
    }

    fn identity(&self, source: FormKey) -> String {
        conv_core::converter_ids::form(self.w.name(source), source.local).to_string()
    }

    fn allocate(&mut self, plugin: &str, kind: &str, identity: String) -> Option<FormKey> {
        let key = conv_core::converter_ids::ConverterKey::new(kind, identity);
        let source = FormKey { plugin: self.w.intern(&format!("{plugin}:{key}")), local: 1 };
        match self.w.allocate_keyed(source, &key) {
            Ok(fk) => Some(fk),
            Err(error) => {
                self.warn(format!("issue:id_allocation_failed:{error}"));
                None
            }
        }
    }

    fn variant_list(&mut self, base_eid: &str, origin: FormKey, mut variants: Vec<(FormKey, u16)>) -> Option<FormKey> {
        if let Some(weakest) = variants.iter().map(|(_, level)| *level).min() {
            for (_, level) in &mut variants {
                if *level == weakest {
                    *level = 1;
                }
            }
        }
        let identity = self.identity(origin);
        let list_fk = self.allocate(SYNTH_LIST, "LVLN.mat_list", identity)?;
        let raw = self.w.target_raw(list_fk).expect("target key");
        let mut subs = vec![
            Sub { sig: *b"EDID", data: format!("{base_eid}_MAT_LIST\0").into_bytes() },
            Sub { sig: *b"LVLD", data: vec![0] },
            Sub { sig: *b"LLCT", data: vec![variants.len() as u8] },
        ];
        for (clone, level) in variants {
            let npc = self.w.target_raw(clone).expect("target key");
            let data = [&level.to_le_bytes()[..], &[0, 0], &npc.to_le_bytes(), &1u16.to_le_bytes(), &[0, 0]].concat();
            subs.push(Sub { sig: *b"LVLO", data });
        }
        self.lists.push(Rec { sig: LVLN, form_id: raw, flags: 0, version_control: 0, form_version: 131, version2: 0, subs });
        Some(list_fk)
    }

    fn variant(&mut self, base: &Rec, slots: &Slots, traits_source: FormKey, stats_source: Option<FormKey>) -> Option<Rec> {
        let mut out = base.clone();
        for slot in 0..SLOT_COUNT {
            let Some(target) = slots[slot] else { continue };
            let source = if slot == TRAITS_SLOT {
                traits_source
            } else if slot == STATS_SLOT && stats_source.is_some() {
                stats_source?
            } else {
                let terminals = self.terminals(target, slot);
                if terminals.contains(&traits_source) { traits_source } else { *terminals.first()? }
            };
            let source = self.read(source)?;
            overlay(&mut out, &source, slot);
        }
        out.subs.retain(|s| !matches!(&s.sig, b"TPTA" | b"TPLT"));
        if let Some(acbs) = out.subs.iter_mut().find(|s| s.sig == *b"ACBS")
            && acbs.data.len() >= 16
        {
            let flags = u32_at(&acbs.data, 0).unwrap() & !ACBS_CALC_FOR_EACH_TEMPLATE;
            acbs.data[0..4].copy_from_slice(&flags.to_le_bytes());
            acbs.data[14..16].fill(0);
        }
        Some(out)
    }

    fn terminals(&mut self, start: FormKey, slot: usize) -> Vec<FormKey> {
        self.walk(start, slot, &mut FxHashSet::default(), 0)
    }

    fn walk(&mut self, current: FormKey, slot: usize, visited: &mut FxHashSet<FormKey>, depth: u8) -> Vec<FormKey> {
        if depth > 12 || !visited.insert(current) {
            let label = self.label(current);
            self.warn(format!("issue:template_cycle_or_depth:slot={slot}:current={label}"));
            return Vec::new();
        }
        let Some(rec) = self.read(current) else {
            let label = self.label(current);
            self.warn(format!("issue:template_record_read_failed:slot={slot}:current={label}"));
            return Vec::new();
        };
        match rec.sig {
            LVLN => {
                let mut out = Vec::new();
                for lvlo in rec.subs.iter().filter(|s| s.sig == *b"LVLO") {
                    let Some(entry) = lvlo_reference(self.w, &lvlo.data) else { continue };
                    out.extend(self.walk(entry, slot, &mut visited.clone(), depth + 1));
                }
                out
            }
            NPC_ => match self.template_slots_of(&rec, false)[slot] {
                Some(next) => self.walk(next, slot, visited, depth + 1),
                None => vec![current],
            },
            _ => Vec::new(),
        }
    }

    fn template_slots_of(&self, rec: &Rec, source: bool) -> Slots {
        let mut slots = [None; SLOT_COUNT];
        if let Some(tpta) = rec.first(b"TPTA") {
            for (i, chunk) in tpta.chunks_exact(4).take(SLOT_COUNT).enumerate() {
                let raw = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                if raw != 0 {
                    slots[i] = Some(if source { self.w.source_key(raw) } else { self.w.target_key(raw) });
                }
            }
        }
        slots
    }

    fn source_template(&mut self, actor: FormKey) -> Option<SourceTemplate> {
        if let Some(cached) = self.source_templates.get(&actor) {
            return *cached;
        }
        let source_name = self.w.source.as_ref().map(|s| s.name.clone()).unwrap_or_default();
        let same_local = FormKey { plugin: self.w.intern(&source_name), local: actor.local };
        let mut result = (self.w.map_source(same_local) == Some(actor)).then(|| self.source_template_of(same_local)).flatten();
        if result.is_none() {
            let candidates = self.sources_of.get(&actor).cloned().unwrap_or_default();
            for source in candidates {
                if source == same_local {
                    continue;
                }
                result = self.source_template_of(source);
                if result.is_some() {
                    break;
                }
            }
        }
        self.source_templates.insert(actor, result);
        result
    }

    fn source_template_of(&mut self, source_actor: FormKey) -> Option<SourceTemplate> {
        let Some(rec) = self.w.source_record(source_actor) else {
            let label = self.label(source_actor);
            self.warn(format!("issue:source_record_read_failed:actor={label}"));
            return None;
        };
        if rec.sig != NPC_ {
            return None;
        }
        let mut slots = self.template_slots_of(&rec, true);
        for slot in slots.iter_mut() {
            *slot = slot.and_then(|s| self.w.map_source(s));
        }
        let default = rec.first(b"TPLT").and_then(|d| u32_at(d, 0)).filter(|r| *r != 0).and_then(|r| self.w.map_source(self.w.source_key(r)));
        fill_default_slots(&mut slots, &rec, default);
        Some(SourceTemplate { slots, has_vmad: rec.first(b"VMAD").is_some() })
    }
}

fn fill_default_slots(slots: &mut Slots, rec: &Rec, default: Option<FormKey>) {
    if let Some(default) = default
        && let Some(flags) = rec.first(b"ACBS").filter(|d| d.len() >= 16).and_then(|d| u16_at(d, 14))
    {
        for (i, slot) in slots.iter_mut().enumerate() {
            if flags & (1 << i) != 0 && slot.is_none() {
                *slot = Some(default);
            }
        }
    }
}

fn lvlo_reference(w: &World, data: &[u8]) -> Option<FormKey> {
    let offset = match data.len() {
        12.. => 4,
        8.. => 2,
        _ => return None,
    };
    let raw = u32_at(data, offset)?;
    let fk = w.target_key(raw);
    (raw != 0 && (data.len() != 12 || fk.local != 0)).then_some(fk)
}

fn plan_variant_pairs(traits: &[FormKey], tiers: &[FormKey], cap: usize) -> Vec<(FormKey, Option<FormKey>)> {
    if traits.is_empty() {
        return Vec::new();
    }
    if tiers.len() < 2 {
        return traits.iter().map(|t| (*t, None)).collect();
    }
    let count = traits.len().max(tiers.len()).min(cap.max(traits.len()));
    (0..count)
        .map(|i| {
            let face = traits[i % traits.len()];
            let tier = if tiers.contains(&face) { face } else { tiers[i % tiers.len()] };
            (face, Some(tier))
        })
        .collect()
}

fn category_sigs(slot: usize) -> &'static [&'static [u8; 4]] {
    match slot {
        0 => &[
            b"INAM", b"VTCK", b"RNAM", b"WNAM", b"ANAM", b"APPR", b"OBTE", b"OBTF", b"OBTS", b"STOP", b"PNAM", b"HCLF", b"BCLF",
            b"FTST", b"QNAM", b"MSDK", b"MSDV", b"TETI", b"TEND", b"MRSV", b"FMRI", b"FMRS", b"FMIN", b"NAM4", b"NAM5", b"NAM6",
            b"NAM7", b"MWGT",
        ],
        1 => &[b"PRPS", b"CNAM"],
        2 => &[b"SNAM", b"CRIF"],
        3 => &[b"SPCT", b"SPLO", b"PRKZ", b"PRKR"],
        4 => &[b"AIDT", b"ZNAM", b"GNAM"],
        5 => &[b"SPOR", b"OCOR", b"GWOR", b"ECOR", b"FCPL", b"RCLR", b"PKID"],
        6 => &[b"STCP", b"NAM8", b"CS2H", b"CS2K", b"CS2D", b"CS2E", b"CS2F", b"CSCR"],
        7 => &[
            b"OBND", b"PTRN", b"DEST", b"DAMC", b"DSTD", b"DSTA", b"DMDL", b"DMDT", b"DMDC", b"DMDS", b"DSTF", b"FTYP", b"NTRM", b"FULL",
            b"SHRT", b"DATA", b"ATTX",
        ],
        8 => &[b"COCT", b"CNTO", b"COED", b"DOFT", b"SOFT", b"PFRN"],
        9 => &[b"VMAD"],
        10 => &[b"DPLT"],
        11 => &[b"ATKR", b"ATKD", b"ATKE", b"ATKW", b"ATKS", b"ATKT"],
        12 => &[b"KSIZ", b"KWDA"],
        _ => &[],
    }
}

fn acbs_flag_mask(slot: usize) -> u32 {
    match slot {
        0 => ACBS_TRAITS_MASK,
        1 => ACBS_STATS_MASK,
        6 => ACBS_MODEL_ANIMATION_MASK,
        7 => !(ACBS_TRAITS_MASK | ACBS_STATS_MASK | ACBS_MODEL_ANIMATION_MASK | ACBS_ATTACK_DATA_MASK | ACBS_CALC_FOR_EACH_TEMPLATE),
        11 => ACBS_ATTACK_DATA_MASK,
        _ => 0,
    }
}

fn overlay(target: &mut Rec, source: &Rec, slot: usize) {
    if let (Some(from), Some(to)) = (source.first(b"ACBS").map(<[u8]>::to_vec), target.subs.iter_mut().find(|s| s.sig == *b"ACBS"))
        && from.len() >= 20
        && to.data.len() >= 20
    {
        let to = &mut to.data;
        let mask = acbs_flag_mask(slot);
        if mask != 0 {
            let flags = (u32_at(to, 0).unwrap() & !mask) | (u32_at(&from, 0).unwrap() & mask);
            to[0..4].copy_from_slice(&flags.to_le_bytes());
        }
        match slot {
            0 => to[12..14].copy_from_slice(&from[12..14]),
            1 => {
                to[4..12].copy_from_slice(&from[4..12]);
                to[16..18].copy_from_slice(&from[16..18]);
            }
            7 => to[18..20].copy_from_slice(&from[18..20]),
            _ => {}
        }
    }
    if let (Some(from), Some(to)) = (source.first(b"DNAM").map(<[u8]>::to_vec), target.subs.iter_mut().find(|s| s.sig == *b"DNAM"))
        && from.len() >= 8
        && to.data.len() >= 8
    {
        match slot {
            0 => to.data[4..6].copy_from_slice(&from[4..6]),
            1 => to.data[0..4].copy_from_slice(&from[0..4]),
            7 => to.data[7] = from[7],
            8 => to.data[6] = from[6],
            _ => {}
        }
    }
    let sigs = category_sigs(slot);
    if sigs.is_empty() {
        return;
    }
    let replacement: Vec<Sub> =
        source.subs.iter().zip(category_members(source, slot)).filter(|(_, member)| *member).map(|(s, _)| s.clone()).collect();
    let members = category_members(target, slot);
    let at = members.iter().position(|m| *m);
    let mut members = members.into_iter();
    target.subs.retain(|_| !members.next().unwrap_or(false));
    if replacement.is_empty() {
        return;
    }
    let at = at.unwrap_or_else(|| {
        let rank = replacement.iter().map(|s| npc_field_rank(&s.sig)).min().unwrap_or(u16::MAX);
        target.subs.iter().position(|s| npc_field_rank(&s.sig) > rank).unwrap_or(target.subs.len())
    });
    target.subs.splice(at..at, replacement);
}

/// Which subrecords belong to a slot's category.
fn category_members(rec: &Rec, slot: usize) -> Vec<bool> {
    let sigs = category_sigs(slot);
    let mut in_template = false;
    rec.subs
        .iter()
        .map(|s| match &s.sig {
            b"OBTE" => {
                in_template = true;
                sigs.contains(&&s.sig)
            }
            b"STOP" => {
                in_template = false;
                sigs.contains(&&s.sig)
            }
            b"FULL" if in_template => slot == TRAITS_SLOT,
            _ => sigs.contains(&&s.sig),
        })
        .collect()
}

fn npc_field_rank(sig: &[u8; 4]) -> u16 {
    match sig {
        b"EDID" => 0,
        b"VMAD" => 1,
        b"OBND" => 2,
        b"ACBS" => 3,
        b"SNAM" => 4,
        b"INAM" => 5,
        b"VTCK" => 6,
        b"TPLT" => 7,
        b"LTPT" => 8,
        b"LTPC" => 9,
        b"TPTA" => 10,
        b"RNAM" => 11,
        b"SPCT" | b"SPLO" => 12,
        b"DEST" | b"DSTD" | b"DMDL" | b"DMDT" | b"DMDC" | b"DMDS" | b"DSTF" => 13,
        b"WNAM" => 14,
        b"ANAM" => 15,
        b"ATKR" | b"ATKD" | b"ATKE" => 16,
        b"SPOR" | b"OCOR" | b"GWOR" | b"ECOR" | b"FCPL" | b"RCLR" => 17,
        b"PRKZ" | b"PRKR" => 18,
        b"PRPS" => 19,
        b"FTYP" | b"NTRM" => 20,
        b"COCT" | b"CNTO" => 21,
        b"AIDT" => 22,
        b"PKID" => 23,
        b"KSIZ" | b"KWDA" => 24,
        b"APPR" => 25,
        b"OBTE" | b"OBTF" | b"OBTS" => 26,
        b"CNAM" => 27,
        b"FULL" => 28,
        b"SHRT" => 29,
        b"DATA" => 30,
        b"DNAM" => 31,
        b"PNAM" | b"HCLF" | b"BCLF" | b"ZNAM" | b"GNAM" | b"NAM5" | b"NAM6" | b"NAM7" | b"NAM4" | b"MWGT" | b"NAM8" | b"CS2H"
        | b"CS2K" | b"CS2D" | b"CS2E" | b"CS2F" | b"CSCR" | b"PFRN" | b"DOFT" | b"SOFT" | b"DPLT" | b"CRIF" | b"FTST" | b"QNAM"
        | b"MSDK" | b"MSDV" | b"TETI" | b"TEND" | b"MRSV" | b"FMRI" | b"FMRS" | b"FMIN" | b"ATTX" => 32,
        _ => 1000,
    }
}

fn is_female(rec: &Rec) -> Option<bool> {
    rec.first(b"ACBS").and_then(|d| u32_at(d, 0)).map(|flags| flags & ACBS_FEMALE != 0)
}

fn acbs_level(rec: &Rec) -> Option<u16> {
    let acbs = rec.first(b"ACBS").filter(|d| d.len() >= 8)?;
    (u32_at(acbs, 0)? & ACBS_PC_LEVEL_MULT == 0).then(|| u16_at(acbs, 6)).flatten()
}

fn has_face(rec: &Rec) -> bool {
    rec.subs.iter().any(|s| matches!(&s.sig, b"PNAM" | b"HCLF" | b"BCLF" | b"MSDK" | b"MSDV" | b"FMRI" | b"FMRS"))
}

fn race_has_facegen_head(race: &Rec) -> Option<bool> {
    race.first(b"DATA").and_then(|data| u32_at(data, RACE_DATA_FLAGS)).map(|flags| flags & RACE_FACEGEN_HEAD != 0)
}

fn set_edid(rec: &mut Rec, eid: &str) {
    let data = format!("{eid}\0").into_bytes();
    match rec.subs.iter_mut().find(|s| s.sig == *b"EDID") {
        Some(sub) => sub.data = data,
        None => rec.subs.insert(0, Sub { sig: *b"EDID", data }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_facegen_head_races_have_facegen() {
        let race = |flags: u32| {
            let mut data = vec![0u8; RACE_DATA_FLAGS];
            data.extend_from_slice(&flags.to_le_bytes());
            Rec { sig: *b"RACE", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"DATA", data }] }
        };
        assert_eq!(race_has_facegen_head(&race(0x1 | 0x2 | 0x40)), Some(true));
        assert_eq!(race_has_facegen_head(&race(0x200)), Some(false));
        let no_data = Rec { subs: Vec::new(), ..race(0) };
        assert_eq!(race_has_facegen_head(&no_data), None);
    }

    fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub {
        Sub { sig: *sig, data }
    }

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn lvlo(level: u16, form_id: u32) -> Sub {
        let mut d = vec![0u8; 12];
        d[..2].copy_from_slice(&level.to_le_bytes());
        d[4..8].copy_from_slice(&form_id.to_le_bytes());
        d[8..10].copy_from_slice(&1u16.to_le_bytes());
        sub(b"LVLO", d)
    }

    fn acbs(level: u16, template_flags: u16) -> Sub {
        let mut d = vec![0u8; 20];
        d[8..10].copy_from_slice(&level.to_le_bytes());
        d[14..16].copy_from_slice(&template_flags.to_le_bytes());
        sub(b"ACBS", d)
    }

    fn encode(rec: &Rec) -> Vec<u8> {
        let body: Vec<u8> = rec
            .subs
            .iter()
            .flat_map(|s| s.sig.iter().copied().chain((s.data.len() as u16).to_le_bytes()).chain(s.data.iter().copied()))
            .collect();
        let mut out = rec.sig.to_vec();
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(rec.flags.to_le_bytes());
        out.extend(rec.form_id.to_le_bytes());
        out.extend([0u8; 8]);
        out.extend(body);
        out
    }

    fn world(records: &[Rec]) -> World<'static> {
        World::new(plugin_file("Out.esp", records), Vec::new(), None)
    }

    fn plugin_file(name: &str, records: &[Rec]) -> conv_core::plugin::Plugin {
        let mut groups = Vec::new();
        for sig in [LVLN, NPC_, *b"CREA"] {
            let body: Vec<u8> = records.iter().filter(|r| r.sig == sig).flat_map(encode).collect();
            groups.extend(b"GRUP");
            groups.extend(((body.len() + 24) as u32).to_le_bytes());
            groups.extend(sig);
            groups.extend([0u8; 12]);
            groups.extend(body);
        }
        let hedr = [1.0f32.to_le_bytes(), 0u32.to_le_bytes(), 0x900u32.to_le_bytes()].concat();
        let mut bytes = encode(&rec(b"TES4", 0, vec![sub(b"HEDR", hedr)]));
        bytes.extend(groups);
        conv_core::plugin::Plugin::from_bytes(name, bytes).unwrap()
    }

    #[test]
    fn target_only_materializes_a_tplt_template_actor_from_its_own_record() {
        let face = |id, eid: &str| rec(&NPC_, id, vec![sub(b"EDID", format!("{eid}\0").into_bytes()), acbs(5, 0)]);
        let faces = rec(&LVLN, 0x820, vec![sub(b"LLCT", vec![2]), lvlo(1, 0x810), lvlo(1, 0x811)]);
        let template =
            rec(&NPC_, 0x830, vec![sub(b"EDID", b"VMS_Raider\0".to_vec()), acbs(1, 0x0001), sub(b"TPLT", 0x820u32.to_le_bytes().to_vec())]);
        let outer = rec(&LVLN, 0x840, vec![sub(b"LLCT", vec![1]), lvlo(3, 0x830)]);
        let mut w = world(&[face(0x810, "FaceA"), face(0x811, "FaceB"), faces, template, outer]);
        let rule = build(&BuildCtx { source_game: "fnv", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        let out = rule.run(&mut w);
        assert_eq!(out.report.total_changed(), 1);
        let outer = w.target_record(0x840).unwrap();
        let entry = u32_at(outer.first(b"LVLO").unwrap(), 4).unwrap();
        assert_ne!(entry, 0x830);
        let list = w.target_record(entry).unwrap();
        assert_eq!(list.sig, LVLN);
        assert_eq!(list.subs.iter().filter(|s| s.sig == *b"LVLO").count(), 2);
        for clone in list.subs.iter().filter(|s| s.sig == *b"LVLO").map(|s| w.target_record(u32_at(&s.data, 4).unwrap()).unwrap()) {
            assert!(clone.first(b"TPLT").is_none(), "{clone:?}");
        }
    }

    #[test]
    fn fo76_materializes_an_actor_whose_only_template_is_a_list() {
        let tier = rec(&NPC_, 0x810, vec![sub(b"EDID", b"Tier01\0".to_vec()), acbs(5, 0), sub(b"RNAM", 0x700u32.to_le_bytes().to_vec())]);
        let tiers = rec(&LVLN, 0x820, vec![sub(b"LLCT", vec![1]), lvlo(1, 0x810)]);
        let actor = |id, template: u32| {
            rec(&NPC_, id, vec![sub(b"EDID", format!("Rifle{id:X}\0").into_bytes()), acbs(1, 0x0001), sub(b"TPLT", template.to_le_bytes().to_vec())])
        };
        let outer = rec(&LVLN, 0x840, vec![sub(b"LLCT", vec![2]), lvlo(1, 0x830), lvlo(1, 0x831)]);
        let mut w = world(&[tier, tiers, actor(0x830, 0x820), actor(0x831, 0x810), outer]);
        let rule = build(&BuildCtx { source_game: "fo76", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        rule.run(&mut w);
        let outer = w.target_record(0x840).unwrap();
        let entries: Vec<u32> = outer.subs.iter().filter(|s| s.sig == *b"LVLO").map(|s| u32_at(&s.data, 4).unwrap()).collect();
        assert_eq!(entries[1], 0x831, "a template that is an NPC stays");
        let list = w.target_record(entries[0]).unwrap();
        assert_eq!(list.sig, LVLN);
        let clone = w.target_record(u32_at(list.first(b"LVLO").unwrap(), 4).unwrap()).unwrap();
        assert!(clone.first(b"TPLT").is_none(), "{clone:?}");
        assert_eq!(clone.first(b"RNAM").and_then(|d| u32_at(d, 0)), Some(0x700));
    }

    fn keyed_ids(records: &[Rec], registry: conv_core::converter_ids::Registry) -> Vec<conv_core::converter_ids::RegistryEntry> {
        use conv_core::converter_ids::ConverterIds;
        let registry = std::sync::Arc::new(registry);
        let table = conv_core::mapper::MapperTable { next_object_id: registry.cursor_start("Out.esp"), floor: 0x800, ..Default::default() };
        let mut w = World::new(plugin_file("Out.esp", records), Vec::new(), None).with_mapper(&table).with_converter_ids(ConverterIds::new(registry));
        let rule = build(&BuildCtx { source_game: "fnv", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        rule.run(&mut w);
        w.into_output().converter_ids
    }

    #[test]
    fn materialized_clones_keep_their_ids_when_another_template_actor_comes_first() {
        use conv_core::converter_ids::Registry;
        let face = |id, eid: &str| rec(&NPC_, id, vec![sub(b"EDID", format!("{eid}\0").into_bytes()), acbs(5, 0)]);
        let faces = rec(&LVLN, 0x820, vec![sub(b"LLCT", vec![2]), lvlo(1, 0x810), lvlo(1, 0x811)]);
        let template = |id, eid: &str| rec(&NPC_, id, vec![sub(b"EDID", format!("{eid}\0").into_bytes()), acbs(1, 0x0001), sub(b"TPLT", 0x820u32.to_le_bytes().to_vec())]);
        let outer = |id, template| rec(&LVLN, id, vec![sub(b"LLCT", vec![1]), lvlo(3, template)]);
        let base = [face(0x810, "FaceA"), face(0x811, "FaceB"), faces.clone(), template(0x830, "Raider"), outer(0x840, 0x830)];
        let first = keyed_ids(&base, Registry::default());
        assert_eq!(first.len(), 3, "two clones and their list: {first:?}");
        assert!(first.iter().any(|e| e.key.as_str().starts_with("LVLN.mat_list|")));

        let registry = Registry::from_entries(first.clone()).unwrap();
        let reordered = rec(&LVLN, 0x820, vec![sub(b"LLCT", vec![3]), lvlo(1, 0x812), lvlo(1, 0x811), lvlo(1, 0x810)]);
        let mut earlier = vec![face(0x810, "FaceA"), face(0x811, "FaceB"), face(0x812, "FaceC"), reordered, template(0x830, "Raider"), outer(0x840, 0x830)];
        earlier.extend([template(0x825, "Scavenger"), outer(0x835, 0x825)]);
        let second = keyed_ids(&earlier, registry);
        assert_eq!(second.len(), 8);
        assert!(first.iter().all(|entry| second.contains(entry)), "{first:?} vs {second:?}");
    }

    #[test]
    fn target_only_leaves_creature_template_actors_to_the_creature_corpus() {
        let creature = rec(&NPC_, 0x810, vec![sub(b"EDID", b"CrCoyote\0".to_vec()), acbs(4, 0)]);
        let templated =
            rec(&NPC_, 0x830, vec![sub(b"EDID", b"VCrTier1CoyoteMed\0".to_vec()), acbs(3, 0x0001), sub(b"TPLT", 0x810u32.to_le_bytes().to_vec())]);
        let outer = rec(&LVLN, 0x840, vec![sub(b"LLCT", vec![1]), lvlo(1, 0x830)]);
        let records = [creature, templated, outer];
        let rule = build(&BuildCtx { source_game: "fnv", target_game: "fo4", ..Default::default() }).unwrap().unwrap();
        assert_eq!(rule.run(&mut world(&records)).report.total_changed(), 1, "an NPC_ template actor is still materialized");

        let source = plugin_file("FalloutNV.esm", &[rec(b"CREA", 0x810, Vec::new()), rec(b"CREA", 0x830, Vec::new())]);
        let mut w = World::new(plugin_file("Out.esp", &records), Vec::new(), Some(std::sync::Arc::new(source)));
        for local in [0x810, 0x830] {
            let (source, target) = (w.source_key(local), w.target_key(local));
            w.add_mapping(source, target);
        }
        assert_eq!(rule.run(&mut w).report.total_changed(), 0);
        assert_eq!(u32_at(w.target_record(0x840).unwrap().first(b"LVLO").unwrap(), 4), Some(0x830));
    }
}


fn encode_lstrings(rec: &mut Rec, strings: &mut StringTables) {
    for sub in rec.subs.iter_mut().filter(|s| is_lstring(&s.sig)) {
        let kind = table_type(&sub.sig);
        let (text, id) = if let Some(text) = sub.data.strip_prefix(MASTER_TEXT) {
            (Some(String::from_utf8_lossy(text).into_owned()), 0)
        } else if let Some(id) = sub.data.strip_prefix(MASTER_UNRESOLVED).and_then(|d| u32_at(d, 0)) {
            (None, id)
        } else if let Some(id) = u32_at(&sub.data, 0).filter(|_| sub.data.len() == 4) {
            (strings.resolve(id).map(str::to_string), id)
        } else {
            continue;
        };
        let target = match text {
            Some(text) => id_for_text(strings, &text, kind),
            None => id_for_unresolved(strings, id, kind),
        };
        sub.data = target.to_le_bytes().to_vec();
    }
}

fn is_lstring(sig: &[u8; 4]) -> bool {
    matches!(sig, b"FULL" | b"SHRT" | b"ATTX")
}
