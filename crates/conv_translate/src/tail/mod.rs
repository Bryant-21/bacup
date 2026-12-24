//! The quest-child tail: after the main loop, FO76 → FO4 writes DIAL, INFO and SCEN under their quests and
//! topics, with the XDI dialogue plan ([`xdi`]). [`skyrim`] places the Skyrim quest projections the same way.
//!
//! Each mode runs the driver's passes on its records in source file order, in chunks. The hooks read no mapping,
//! so chunking changes nothing. The caller leaves DIAL/INFO (with `dialogue`) and SCEN out of the main
//! enumeration, runs [`run`] after [`crate::driver::run`] and before [`crate::driver::finish`].

use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
pub mod skyrim;
pub mod xdi;

use conv_core::plugin::{Plugin, Rec, Sig};
use conv_core::strings::{Kind as StringKind, StringTables};
use rayon::prelude::*;
use conv_core::world::GroupKey;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

use crate::default::Kind;
use crate::driver::{self, Cand, Disposition, DriverConfig, Hooks, Parts, Pass, RunReport, CHUNK};
use crate::driver::mapper::{Mapper, MapperState};
use crate::emit::{self, Emitter};
use crate::order::Normalized;
use crate::rec::TRec;
use crate::site::{FormKey, SiteKind};
use crate::world::{Decision, World};

const QUEST_CHILD_GROUP: i32 = 10;
const TOPIC_CHILD_GROUP: i32 = 7;
const FO76_DIAL_CATEGORY_DETECTION: u8 = 4;
const FO76_DIAL_CATEGORY_MISCELLANEOUS: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    QuestChild,
    TopicChildInfo,
}

pub struct Extra {
    pub mode: Mode,
    pub links: Vec<(Sig, FormKey)>,
    pub player: Option<(TRec, Vec<Kind>)>,
    pub written: Vec<Rec>,
}

/// Called after each step (`pre`, `map`, `pass_a`, `post`, `target_hook`, `class_a`, `normalize`,
/// `paths`, `encode`) with the chunk's records; the baseline gate compares them there.
pub type Tap<'a> = &'a mut dyn FnMut(&str, &[Cand], &[Extra]);

#[derive(Default)]
pub struct Placement {
    dials: FxHashMap<u32, u32>,
}

impl Placement {
    pub fn quest_child(&mut self, out: &mut conv_core::world::World, rec: Rec) -> bool {
        let Some(parent) = emit::quest_parent(&rec) else { return false };
        if !out.target_record(parent).is_some_and(|q| q.sig == *b"QUST") {
            return false;
        }
        if out.target_record(rec.form_id).is_some() {
            out.delete(rec.form_id);
        }
        if rec.sig == *b"DIAL" {
            self.dials.insert(rec.form_id & 0x00FF_FFFF, rec.form_id);
        }
        out.add_in_group(rec, vec![GroupKey { label: *b"QUST", kind: 0 }, GroupKey { label: parent.to_le_bytes(), kind: QUEST_CHILD_GROUP }]);
        true
    }

    pub fn topic_child(&mut self, out: &mut conv_core::world::World, rec: Rec, dial_local: u32) -> bool {
        if rec.sig != *b"INFO" {
            return false;
        }
        if out.target_record(rec.form_id).is_some() {
            out.delete(rec.form_id);
        }
        let Some(&dial) = self.dials.get(&(dial_local & 0x00FF_FFFF)) else { return false };
        let mut path = out.group_path(dial).to_vec();
        path.push(GroupKey { label: dial.to_le_bytes(), kind: TOPIC_CHILD_GROUP });
        out.add_in_group(rec, path);
        true
    }
}

const LSTRING_FIELDS: [(Sig, Sig); 4] = [(*b"QUST", *b"FULL"), (*b"QUST", *b"NNAM"), (*b"QUST", *b"CNAM"), (*b"DIAL", *b"FULL")];

/// FO76 topics of the quests FO76 shares with Fallout4.esm (`CreatureDialogueProtectron`, the generic and
/// workshop dialogue quests). The quest maps onto FO4's, which the output does not hold, so the topic and every
/// line under it would be dropped. FO4 nests a topic in its quest's children group, so an unchanged copy of the
/// quest holds it (DLCRobot.esm does the same for `CreatureDialogueEyebot`). FO4's own topic stands in for
/// FO76's when FO4 has it; INFOs FO4 already has stay FO4's.
struct Fo4Hosts {
    fo4: Arc<Plugin>,
    topics: FxHashSet<u32>,
}

impl Fo4Hosts {
    fn new(world: &World, plan: &xdi::Plan) -> Option<Self> {
        let fo4 = world.masters.first().filter(|m| driver::pair(world).is_fo76_fo4() && m.name.eq_ignore_ascii_case("Fallout4.esm"))?.clone();
        let mut hosts = Fo4Hosts { fo4, topics: FxHashSet::default() };
        hosts.topics = plan.parents.iter().filter(|&(&info, &topic)| !(hosts.has(topic, b"DIAL") && hosts.has(info, b"INFO"))).map(|(_, &topic)| topic).collect();
        Some(hosts)
    }

    fn has(&self, local: u32, sig: &Sig) -> bool {
        self.fo4.sig(local) == Some(*sig)
    }

    fn holds(&self, rec: &Rec) -> bool {
        emit::quest_parent(rec).is_some_and(|q| q >> 24 == 0 && self.has(q, b"QUST"))
    }

    /// Places FO76 topic `rec` (source object id `local`) under a copy of its Fallout4.esm quest, as FO4's
    /// own topic when FO4 has it under that quest. The copies it wrote and whether FO4's topic stands in;
    /// `None` when the quest is no Fallout4.esm quest or the topic has no line to write.
    fn host(&self, out: &mut conv_core::world::World, strings: &mut StringTables, placement: &mut Placement, rec: &Rec, local: u32) -> Option<(Vec<Rec>, bool)> {
        let quest = emit::quest_parent(rec).filter(|_| rec.sig == *b"DIAL" && self.holds(rec) && self.topics.contains(&local))?;
        let mut copies = Vec::new();
        if out.target_record(quest).is_none() {
            let copy = self.copy(out, strings, self.fo4.read(quest)?);
            out.try_add(copy.clone()).ok()?;
            copies.push(copy);
        }
        let fo4_topic = self.fo4.read(local).filter(|t| t.sig == *b"DIAL" && emit::quest_parent(t) == Some(quest)).map(|t| self.copy(out, strings, t));
        let dial = fo4_topic.clone().unwrap_or_else(|| rec.clone());
        if !placement.quest_child(out, dial.clone()) {
            return None;
        }
        placement.dials.insert(rec.form_id & 0x00FF_FFFF, dial.form_id);
        copies.extend(fo4_topic);
        Some((copies, dial.form_id != rec.form_id))
    }

    /// A Fallout4.esm record as `carry_fo76_vanilla_info_conditions` copies one: form version 131, no
    /// version control, each localized field re-filed in the target's tables.
    fn copy(&self, out: &conv_core::world::World, strings: &mut StringTables, rec: Rec) -> Rec {
        let master = out.master_strings(0);
        let sig = rec.sig;
        let mut rec = Rec { version_control: 0, form_version: 131, version2: 0, ..rec };
        for sub in rec.subs.iter_mut().filter(|s| s.data.len() == 4 && LSTRING_FIELDS.contains(&(sig, s.sig))) {
            let id = u32::from_le_bytes(sub.data[..4].try_into().unwrap());
            let text = if id == 0 { Some("") } else { master.and_then(|t| t.resolve(id)) };
            sub.data = strings.intern_master_text(id, text, StringKind::for_field(&sig, &sub.sig)).to_le_bytes().to_vec();
        }
        rec
    }

    /// A line in FO4's topic `topic` whose `PNAM`/`GNAM` names an INFO FO4 has (not written here): FO4's
    /// INFO when it sits in that topic in Fallout4.esm, else no link, since TESTopic::InitInfoTree indexes
    /// a group parent in its own topic and reads garbage for another topic's INFO.
    fn relink(&self, rec: &mut Rec, links: &[(Sig, FormKey)], topic: u32) {
        for (sig, source) in links.iter().filter(|(_, source)| self.has(source.local, b"INFO")) {
            let Some(j) = rec.subs.iter().position(|s| s.sig == *sig) else { continue };
            if self.fo4.group_path(source.local).last().is_some_and(|g| g.kind == TOPIC_CHILD_GROUP && u32::from_le_bytes(g.label) == topic) {
                rec.subs[j].data = source.local.to_le_bytes().to_vec();
            } else {
                rec.subs.remove(j);
            }
        }
    }
}

fn source_raw(world: &World, key: FormKey) -> u32 {
    let name = world.names.name(key.plugin);
    let index = world.source.masters.iter().position(|m| m.eq_ignore_ascii_case(name)).unwrap_or(world.source.masters.len());
    (index as u32) << 24 | key.local
}

fn read_str(world: &World, key: FormKey) -> String {
    format!("{}:{:06X}", world.names.name(key.plugin), key.local)
}

/// FO76 DIAL category 4 (Detection) is FO4's 5, FO76 5 (Miscellaneous) FO4's 7. Not idempotent: once,
/// after the hooks.
pub fn remap_dial_category(rec: &mut TRec, kinds: &[Kind]) {
    if rec.sig != *b"DIAL" {
        return;
    }
    for (s, k) in rec.subs.iter_mut().zip(kinds) {
        if s.sig == *b"DATA" && k.is_bytes() && s.data.len() >= 2 {
            s.data[1] = match s.data[1] {
                FO76_DIAL_CATEGORY_DETECTION => 5,
                FO76_DIAL_CATEGORY_MISCELLANEOUS => 7,
                other => other,
            };
        }
    }
}

fn refs_into_source(world: &World, rec: &TRec, players: &FxHashSet<FormKey>) -> FxHashSet<FormKey> {
    let source = world.names.get(&world.source.name);
    rec.sites.iter().filter_map(|s| match s.kind {
        SiteKind::FormRef(k) if Some(k.plugin) == source && !players.contains(&k) => Some(k),
        _ => None,
    }).collect()
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    world: &mut World,
    state: &mut MapperState,
    hooks: &Hooks,
    config: &DriverConfig,
    dialogue: bool,
    out: &mut conv_core::world::World,
    emitter: &mut Emitter,
    report: &mut RunReport,
    tap: Tap,
) -> Result<(), ConversionError> {
    let parts = Parts::new(world)?;
    let plan = xdi::Plan::build(world, &parts.decoder).map_err(|e| ConversionError::context(format!("fo76_xdi_dialogue:{e}"), e))?;
    report.warnings.extend(plan.unmerged_choice_topics.iter().map(|t| format!("xdi_choice_topic_unmerged:{t:06X}")));
    let hosts = Fo4Hosts::new(world, &plan);
    let mut placement = Placement::default();
    let mut modes = Vec::new();
    if dialogue {
        modes.extend([(*b"DIAL", Mode::QuestChild), (*b"INFO", Mode::TopicChildInfo)]);
    }
    modes.push((*b"SCEN", Mode::QuestChild));
    if dialogue && world.config.target_game == "starfield" {
        modes.push((*b"DLBR", Mode::QuestChild));
    }
    for (sig, mode) in modes {
        let keys: Vec<(Sig, u32)> = world.source.form_ids(&sig).iter().map(|&raw| (sig, raw)).collect();
        let generated = if mode == Mode::TopicChildInfo { allocate_players(world, state, &plan, &keys)? } else { FxHashMap::default() };
        // Generated player INFOs share the source plugin's name but have no source record: captured as
        // unresolved source refs, the unmapped-FormKey sweep would null every link to them.
        let players: FxHashSet<FormKey> = generated.values().copied().collect();
        for chunk in keys.chunks(CHUNK) {
            let mut cands = p(world, &parts, state, hooks, config, &plan, mode, chunk, tap)?;
            // The run's gates (Skyrim creature-dependency terminals) must see the records the tail writes.
            driver::gates(world, hooks, Pass::P, &cands)?;
            let mut extra: Vec<Extra> = cands.iter().map(|c| Extra { mode, links: xdi::tree_links(&c.rec, &c.kinds), player: None, written: Vec::new() }).collect();
            tap("map", &cands, &extra);
            if mode == Mode::TopicChildInfo {
                allocate_infos(world, state, &plan, &cands);
            }
            driver::pass_a(world, &parts, state, hooks, &mut cands);
            tap("pass_a", &cands, &extra);
            f(world, &parts, hooks, config, &plan, &generated, &mut cands, &mut extra, tap);
            driver::gates(world, hooks, Pass::F, &cands)?;
            fatal(&cands)?;
            e(world, &parts, config, &plan, hosts.as_ref(), &players, &mut placement, &mut cands, &mut extra, out, emitter, report)?;
            driver::gates(world, hooks, Pass::E, &cands)?;
            tap("encode", &cands, &extra);
            driver::merge(report, cands);
        }
        if config.whole_plugin {
            report.warnings.push(report.full_plugin.summary());
        }
    }
    Ok(())
}

fn fatal(cands: &[Cand]) -> Result<(), ConversionError> {
    cands.iter().find_map(|c| c.fatal.clone()).map_or(Ok(()), |error| Err(ConversionError::InvalidData(error)))
}

#[allow(clippy::too_many_arguments)]
fn p(world: &World, parts: &Parts, state: &MapperState, hooks: &Hooks, config: &DriverConfig, plan: &xdi::Plan, mode: Mode, chunk: &[(Sig, u32)], tap: Tap) -> Result<Vec<Cand>, ConversionError> {
    let mut cands: Vec<Cand> = chunk
        .par_iter()
        .map(|&(sig, raw)| {
            let mut c = driver::p_pre(world, parts, hooks, config, sig, raw);
            if c.live() {
                xdi_pre(world, parts, plan, &mut c);
            }
            c
        })
        .collect();
    fatal(&cands)?;
    tap("pre", &cands, &[]);
    cands.par_iter_mut().filter(|c| c.live()).for_each(|c| {
        c.ignore_skip |= matches!((mode, &c.source_sig), (Mode::QuestChild, b"DIAL") | (Mode::TopicChildInfo, b"INFO"));
        driver::p_map(world, state, hooks, c);
    });
    Ok(cands)
}

fn xdi_pre(world: &World, parts: &Parts, plan: &xdi::Plan, c: &mut Cand) {
    if c.rec.sig == *b"DIAL"
        && let Some(&count) = plan.dial_info_count_overrides.get(&c.source.local)
        && let Err(e) = xdi::set_info_count(&mut c.rec, &mut c.kinds, count)
    {
        c.fatal = Some(format!("fo76_xdi_dialogue:{e}"));
    }
    if c.rec.sig == *b"INFO" {
        let read = |key: FormKey| -> Result<Option<(TRec, Vec<Kind>)>, ConversionError> {
            let rec = world.source.read(source_raw(world, key)).ok_or_else(|| ConversionError::Missing(format!("XDI INFO group read {}: record missing", read_str(world, key))))?;
            let d = parts.decoder.decode(world, &rec);
            Ok(Some((d.trec, d.kinds)))
        };
        if let Err(e) = plan.scope_start_scene_info(&mut c.rec, &mut c.kinds, read) {
            c.fatal = Some(e.to_string());
        }
    }
}

/// Allocates the player INFO of each combined split, keyed by the source INFO it splits from; the NPC INFO keeps
/// its own mapping. Every source INFO's id stays free for the INFOs themselves.
fn allocate_players(world: &mut World, state: &mut MapperState, plan: &xdi::Plan, keys: &[(Sig, u32)]) -> Result<FxHashMap<FormKey, FormKey>, ConversionError> {
    let mut map = std::mem::take(&mut world.mapper);
    let mut mapper = Mapper { state, map: &mut map };
    mapper.state.reserved.extend(keys.iter().map(|(_, raw)| raw & 0x00FF_FFFF));
    let mut generated = FxHashMap::default();
    let mut result = Ok(());
    for &(_, raw) in keys {
        if plan.combined_info_splits.contains_key(&(raw & 0x00FF_FFFF))
            && let Some(key) = world.source_key(raw)
        {
            let player = ConverterKey::new("INFO.xdi_player", form(world.names.name(key.plugin), key.local));
            match mapper.allocate_keyed_unmapped(&player) {
                Ok(id) => {
                    generated.insert(key, id);
                }
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
    }
    world.mapper = map;
    result.map(|()| generated)
}

/// An INFO is allocated under the EditorID it was decoded with, or none when its topic is in the output:
/// `strip_info_editor_id` removed the `EDID`, but the record kept its `eid`, so INFOs under vanilla topics still
/// remap to their FO4 namesakes. Pass A then finds the mapping.
fn allocate_infos(world: &mut World, state: &mut MapperState, plan: &xdi::Plan, cands: &[Cand]) {
    let output = state.options.output;
    let mut map = std::mem::take(&mut world.mapper);
    let mut mapper = Mapper { state, map: &mut map };
    for c in cands.iter().filter(|c| c.live() && c.rec.sig == *b"INFO") {
        let parent = plan.combined_info_splits.get(&c.source.local).map(|s| s.npc_parent).or_else(|| plan.parents.get(&c.source.local).copied());
        let in_output = parent.and_then(|local| mapper.lookup(FormKey { local, ..c.source })).is_some_and(|t| t.plugin == output);
        let eid = (!in_output).then(|| world.source.read(source_raw(world, c.source)).and_then(|r| r.first(b"EDID").map(crate::default::zstring))).flatten();
        mapper.allocate_or_resolve(c.source, eid.as_deref(), c.rec.sig);
    }
    world.mapper = map;
}

#[allow(clippy::too_many_arguments)]
fn f(world: &World, parts: &Parts, hooks: &Hooks, config: &DriverConfig, plan: &xdi::Plan, generated: &FxHashMap<FormKey, FormKey>, cands: &mut [Cand], extra: &mut [Extra], tap: Tap) {
    for (name, slot) in [("post", &hooks.post), ("target_hook", &hooks.target)] {
        cands.par_iter_mut().filter(|c| c.live()).for_each(|c| {
            for hook in slot {
                let outcome = hook(world, c);
                if !c.apply(outcome) {
                    return;
                }
            }
        });
        tap(name, cands, extra);
    }
    cands.par_iter_mut().filter(|c| c.live()).for_each(|c| {
        if driver::pair(world).is_fo76_fo4() {
            remap_dial_category(&mut c.rec, &c.kinds);
        }
        if let Some(class_a) = &parts.class_a {
            let report = class_a.apply(&c.source_sig, &mut c.rec, &mut c.kinds);
            c.decisions.extend(report.decisions.into_iter().map(|message| Decision { kind: "class_a_normalize", message }));
            c.warnings.extend(report.warnings.iter().map(ToString::to_string));
        }
    });
    tap("class_a", cands, extra);
    cands.par_iter_mut().zip(extra.par_iter_mut()).filter(|(c, _)| c.live()).for_each(|(c, x)| {
        if let Err(e) = split(plan, generated, c, x) {
            c.fatal = Some(format!("fo76_xdi_dialogue:{e}"));
            return;
        }
        if !c.ordered && let Normalized::Drop(_) = parts.kernel.normalize(Some(&c.source_sig), &mut c.rec, &mut c.kinds) {
            c.disposition = Disposition::Dropped;
            return;
        }
        if let Some((p, pk)) = x.player.as_mut()
            && let Normalized::Drop(_) = parts.kernel.normalize(Some(&c.source_sig), p, pk)
        {
            c.fatal = Some(format!("fo76_xdi_dialogue:generated player INFO for {:#08X} was rejected by the FO4 schema", c.source.local));
        }
    });
    tap("normalize", cands, extra);
    cands.par_iter_mut().zip(extra.par_iter_mut()).filter(|(c, _)| c.live()).for_each(|(c, x)| {
        config.relocation.apply(&mut c.rec, &c.kinds);
        if let Some((p, pk)) = x.player.as_mut() {
            config.relocation.apply(p, pk);
        }
    });
    tap("paths", cands, extra);
}

fn split(plan: &xdi::Plan, generated: &FxHashMap<FormKey, FormKey>, c: &mut Cand, x: &mut Extra) -> Result<(), ConversionError> {
    if x.mode != Mode::TopicChildInfo {
        return Ok(());
    }
    let local = c.source.local;
    let planned = plan.combined_info_splits.get(&local).copied();
    if planned.is_some() {
        let player = generated.get(&c.source).copied().ok_or_else(|| ConversionError::InvalidData(format!("INFO {local:06X} has no generated player FormKey")))?;
        let keep = plan.conditional_npc_response_infos.contains(&local);
        let player_aliases = plan.player_alias_ids.get(&local).map_or(&[][..], Vec::as_slice);
        x.player = Some(xdi::split(&mut c.rec, &mut c.kinds, player, plan.combined_info_prompt_fallbacks.get(&local), keep, player_aliases)?);
    }
    let Some(player_parent) = planned.map(|s| s.player_parent).or_else(|| plan.parents.get(&local).copied()) else { return Ok(()) };
    let generated_record = x.player.is_some();
    let (rec, kinds) = match x.player.as_mut() {
        Some((p, pk)) => (p, pk),
        None => (&mut c.rec, &mut c.kinds),
    };
    xdi::retarget_tree_links(rec, kinds, &x.links, player_parent, plan, generated, generated_record)
}

#[allow(clippy::too_many_arguments)]
fn e(
    world: &World,
    parts: &Parts,
    config: &DriverConfig,
    plan: &xdi::Plan,
    hosts: Option<&Fo4Hosts>,
    players: &FxHashSet<FormKey>,
    placement: &mut Placement,
    cands: &mut [Cand],
    extra: &mut [Extra],
    out: &mut conv_core::world::World,
    emitter: &mut Emitter,
    report: &mut RunReport,
) -> Result<(), ConversionError> {
    let first_master = parts.target_masters.first().copied();
    let resolve = |source: FormKey, local: u32| world.mapper.get(&FormKey { local, ..source }).map(|t| t.local);
    for (c, x) in cands.iter_mut().zip(extra.iter_mut()).filter(|(c, _)| c.live()) {
        let shape = c.source_sig;
        let mut emit = |rec: &TRec, kinds: &[Kind]| emitter.emit(&world.target_defs, &world.source_defs, &parts.tflags, &world.names, &shape, rec, kinds);
        let local = c.source.local;
        match (x.mode, plan.combined_info_splits.get(&local)) {
            (Mode::QuestChild, _) => {
                let mut rec = emit(&c.rec, &c.kinds);
                // Only through `hosts`: a quest copy made for one topic must not take in the others.
                let fo4_quest = hosts.filter(|h| h.holds(&rec));
                let mut placed = fo4_quest.is_none() && placement.quest_child(out, rec.clone());
                if !placed && let Some(owner) = config.owner_quest {
                    emit::set_quest_parent(&mut rec, owner);
                    placed = placement.quest_child(out, rec.clone());
                    if placed {
                        c.warnings.push(format!("quest_child_owner_quest:{}", read_str(world, c.source)));
                    }
                }
                if let (Some(hosts), Some(strings)) = (fo4_quest, emitter.strings.as_mut())
                    && let Some((copies, fo4_topic)) = hosts.host(out, strings, placement, &rec, local)
                {
                    c.warnings.push(format!("quest_child_in_fo4_quest:{}", read_str(world, c.source)));
                    x.written.extend(copies);
                    if fo4_topic {
                        continue;
                    }
                    placed = true;
                }
                if !placed {
                    c.warnings.push(format!("quest_child_record_skipped:{}", read_str(world, c.source)));
                    c.disposition = Disposition::Dropped;
                    continue;
                }
                x.written.push(rec);
            }
            (Mode::TopicChildInfo, Some(split)) => {
                let player_parent = resolve(c.source, split.player_parent).ok_or_else(|| ConversionError::InvalidData(format!("fo76_xdi_dialogue:player DIAL {:06X} for INFO {local:06X} has no target mapping", split.player_parent)))?;
                let npc_parent = resolve(c.source, split.npc_parent).ok_or_else(|| ConversionError::InvalidData(format!("fo76_xdi_dialogue:NPC DIAL {:06X} for INFO {local:06X} has no target mapping", split.npc_parent)))?;
                let (p, pk) = x.player.as_ref().ok_or_else(|| ConversionError::InvalidData(format!("fo76_xdi_dialogue:INFO {local:06X} split has no generated player record")))?;
                let player = emit(p, pk);
                if !placement.topic_child(out, player.clone(), player_parent) {
                    return Err(ConversionError::InvalidData(format!("fo76_xdi_dialogue:player INFO {local:06X} was skipped")));
                }
                let npc = emit(&c.rec, &c.kinds);
                if !placement.topic_child(out, npc.clone(), npc_parent) {
                    return Err(ConversionError::InvalidData(format!("fo76_xdi_dialogue:NPC INFO {local:06X} was skipped")));
                }
                x.written.extend([player, npc]);
            }
            (Mode::TopicChildInfo, None) => {
                let Some(parent) = plan.parents.get(&local).and_then(|&dial| resolve(c.source, dial)) else {
                    c.warnings.push(format!("topic_child_info_no_parent:{}", read_str(world, c.source)));
                    c.disposition = Disposition::Dropped;
                    continue;
                };
                // Only [`Fo4Hosts`] places a topic under a Fallout4.esm FormID.
                let fo4_topic = hosts.zip(placement.dials.get(&parent).copied().filter(|dial| dial >> 24 == 0));
                if let Some((hosts, _)) = fo4_topic
                    && hosts.has(local, b"INFO")
                {
                    c.warnings.push(format!("topic_child_info_fo4_line:{}", read_str(world, c.source)));
                    c.disposition = Disposition::Dropped;
                    continue;
                }
                let mut rec = emit(&c.rec, &c.kinds);
                if let Some((hosts, topic)) = fo4_topic {
                    hosts.relink(&mut rec, &x.links, topic);
                }
                if !placement.topic_child(out, rec.clone(), parent) {
                    c.warnings.push(format!("topic_child_info_skipped:{}", read_str(world, c.source)));
                    c.disposition = Disposition::Dropped;
                    continue;
                }
                x.written.push(rec);
            }
        }
        if config.whole_plugin {
            report.full_plugin.capture(&c.rec, &c.kinds, &refs_into_source(world, &c.rec, players), &parts.target_masters, first_master);
            if let Some((p, pk)) = &x.player {
                report.full_plugin.capture(p, pk, &refs_into_source(world, p, players), &parts.target_masters, first_master);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::mapper::EidIndex;
    use crate::driver::mapper_options;
    use crate::world::RunConfig;
    use conv_core::converter_ids::{ConverterIds, Registry};
    use conv_core::plugin::Sub;

    /// A split's player INFO keeps its id from run to run although another record took an id first, and the source
    /// INFO it splits from stays unmapped for its own allocation.
    #[test]
    fn xdi_player_infos_keep_their_ids_from_run_to_run() {
        let info = |form_id| Rec { sig: *b"INFO", form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![Sub { sig: *b"ENAM", data: vec![0; 4] }] };
        let run = |ids: Option<ConverterIds>| {
            let source = Plugin::from_records("SeventySix.esm", &[], &[info(0x1000), info(0x1001)]).unwrap();
            let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "SeventySix.esm".into(), target_localized: true };
            let mut world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
            let mut state = MapperState::new(mapper_options(&world), Arc::new(EidIndex::default()));
            if let Some(ids) = ids {
                state.next_object_id = ids.cursor_start("SeventySix.esm");
                state.converter_ids = ids;
                let ahead = FormKey { plugin: world.names.intern("__test__"), local: 1 };
                Mapper { state: &mut state, map: &mut world.mapper }.allocate_keyed(ahead, &ConverterKey::new("GLOB.test", "ahead")).unwrap();
            }
            let mut plan = xdi::Plan::default();
            plan.combined_info_splits.insert(0x1000, xdi::Split { player_parent: 0x10, npc_parent: 0x11 });
            let players = allocate_players(&mut world, &mut state, &plan, &[(*b"INFO", 0x1000), (*b"INFO", 0x1001)]).unwrap();
            let split = world.source_key(0x1000).unwrap();
            assert!(!world.mapper.contains_key(&split), "the split INFO keeps its own allocation");
            assert_eq!(players.len(), 1);
            (players[&split], state.converter_ids)
        };
        let (first, ids) = run(None);
        let registry = Registry::from_entries(ids.resolved().to_vec()).unwrap();
        assert_eq!(run(Some(ConverterIds::new(Arc::new(registry)))).0, first);
    }
}
