//! The FO76 XDI dialogue plan and the tail's XDI record edits.
//!
//! FO4 scenes hold four player and four NPC response topics per dialogue action; FO76 holds more and
//! puts a player choice's prompt either on the INFO (`RNAM`) or on its DIAL (`FULL`). The plan moves the
//! INFOs of extra topics onto the fourth one, counts each DIAL's INFOs again, and splits every INFO of a
//! combined choice topic into a generated player INFO (the prompt) and the NPC reply. XDI pairs the two by
//! their index in the two topics, so an INFO without a prompt of its own gets an empty player INFO;
//! `list_fo76_questions_once` (conv_rules_fo76) merges the prompts after the condition sweeps.
//!
//! FormIDs are source object ids: FO76 has no masters, so a raw FormID is its object id.

use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Sig, Sub};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::default::{Decoder, Kind};
use crate::rec::TRec;
use crate::site::{FormKey, Site, SiteKind};
use crate::world::World;

/// FO4 scene action response slots per side (`PTOP`/`NTOP`/`NETO`/`QTOP`, `NPOT`/`NNGT`/`NNUT`/`NQUT`).
const RESPONSE_SLOTS: usize = 4;
const TOPIC_CHILD_GROUP: i32 = 7;
const GET_IS_ALIAS_REF: u16 = 566;
const GET_IS_REFERENCE: u16 = 136;
const GET_VALUE: u16 = 14;
const RUN_ON_SUBJECT: u32 = 0;
const RUN_ON_TARGET: u32 = 1;
const RUN_ON_QUEST_ALIAS: u32 = 5;
const PLAYER_REF: u32 = 0x14;
/// FO76 alias fill `ALFE` script event / `ALFD` slot `R3`: the triggering player (see `quest_vmad.rs`).
const FO76_QUEST_EVENT_SCPT: u32 = 0x5450_4353;
const FO76_QUEST_EVENT_REFERENCE3: u32 = 13_138;
const SPECIAL_ACTOR_VALUES: std::ops::RangeInclusive<u32> = 0x0002_C2..=0x0002_C8;
const QUEST_CONTEXT_FUNCTIONS: &[u16] = &[56, 58, 59, 543, 629, 664];
const FO4_INFO_SAY_ONCE: u32 = 1 << 2;
const INFO_GROUP: u32 = 1 << 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Split {
    pub player_parent: u32,
    pub npc_parent: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Value {
    pub data: Vec<u8>,
    pub kind: Kind,
    pub sites: Vec<Site>,
}

impl Value {
    fn of(rec: &TRec, kinds: &[Kind], j: usize) -> Self {
        Value { data: rec.subs[j].data.clone(), kind: kinds[j], sites: rec.sites_in(j).cloned().collect() }
    }

    fn push(&self, rec: &mut TRec, kinds: &mut Vec<Kind>, sig: &Sig) {
        let j = rec.push_sub(Sub { sig: *sig, data: self.data.clone() });
        rec.sites.extend(self.sites.iter().map(|s| Site { sub: j as u32, ..s.clone() }));
        kinds.push(self.kind);
    }
}

#[derive(Debug, Default)]
pub struct Plan {
    pub parents: FxHashMap<u32, u32>,
    pub info_parent_overrides: FxHashMap<u32, u32>,
    pub dial_info_count_overrides: FxHashMap<u32, u32>,
    pub combined_info_splits: FxHashMap<u32, Split>,
    /// The DIAL prompt of each split line that has none of its own and none on an INFO group it sits in.
    pub combined_info_prompt_fallbacks: FxHashMap<u32, Value>,
    pub start_scene_actor_aliases: FxHashMap<(u32, Vec<u8>), u32>,
    /// Topics a scene action speaks or offers.
    scene_topics: FxHashSet<u32>,
    /// Split INFOs whose player topic holds sibling variants of one prompt: their NPC replies keep the
    /// source conditions.
    pub conditional_npc_response_infos: FxHashSet<u32>,
    /// Extra choice topics left on their own DIAL because another action keeps them in a slot or merges
    /// them under another anchor (Starfield reuses choice topics across a scene's actions).
    pub unmerged_choice_topics: Vec<u32>,
    pub player_alias_ids: FxHashMap<u32, Vec<u32>>,
    /// Starfield: a player topic's INFOs are the player's own (voiced) lines, as in FO4, so nothing splits;
    /// choice topics shared across actions stay where they are retained.
    voiced_player_choices: bool,
}

struct View<'a> {
    rec: &'a TRec,
    kinds: &'a [Kind],
}

impl View<'_> {
    fn has(&self, sig: &Sig) -> bool {
        self.rec.subs.iter().any(|s| s.sig == *sig)
    }

    fn u32(&self, j: usize) -> Option<u32> {
        let d = &self.rec.subs[j].data;
        let le = || d.iter().rev().fold(0u64, |acc, &x| acc << 8 | u64::from(x));
        match self.kinds[j] {
            Kind::Uint(_) => u32::try_from(le()).ok(),
            Kind::Int(w) => {
                let shift = 64 - 8 * u32::from(w);
                u32::try_from(((le() << shift) as i64) >> shift).ok()
            }
            Kind::Float => {
                let r = f32::from_le_bytes(d.get(..4)?.try_into().ok()?).round();
                (r.is_finite() && (0.0..=u32::MAX as f32).contains(&r)).then_some(r as u32)
            }
            k if k.is_bytes() && d.len() >= 4 => Some(u32::from_le_bytes(d[..4].try_into().unwrap())),
            _ => None,
        }
    }

    fn text(&self, j: usize) -> Option<&[u8]> {
        (self.kinds[j] == Kind::Str).then(|| self.rec.subs[j].data.split(|&b| b == 0).next().unwrap_or(&[]))
    }

    fn key(&self, j: usize) -> Option<FormKey> {
        if self.kinds[j] != Kind::FormId {
            return None;
        }
        self.rec.sites_in(j).find_map(|s| match s.kind {
            SiteKind::FormRef(k) if s.off == 0 => Some(k),
            _ => None,
        })
    }

    fn local(&self, j: usize) -> Option<u32> {
        if let Some(k) = self.key(j) {
            return Some(k.local);
        }
        let d = &self.rec.subs[j].data;
        match self.kinds[j] {
            Kind::Uint(_) | Kind::Int(_) => self.u32(j).map(|raw| raw & 0x00FF_FFFF),
            k if k.is_bytes() && d.len() == 4 => Some(u32::from_le_bytes(d[..4].try_into().unwrap()) & 0x00FF_FFFF),
            _ => None,
        }
    }

    fn first_key(&self, sig: &Sig) -> Option<FormKey> {
        (0..self.rec.subs.len()).filter(|&j| self.rec.subs[j].sig == *sig).find_map(|j| self.key(j))
    }

    fn first_text(&self, sig: &Sig) -> Option<&[u8]> {
        (0..self.rec.subs.len()).filter(|&j| self.rec.subs[j].sig == *sig).find_map(|j| self.text(j))
    }

    fn conditions(&self) -> impl Iterator<Item = Option<&[u8]>> {
        (0..self.rec.subs.len()).filter(|&j| self.rec.subs[j].sig == *b"CTDA").map(|j| self.kinds[j].is_bytes().then_some(self.rec.subs[j].data.as_slice()))
    }
}

#[derive(Default)]
struct Action {
    player_topics: Vec<u32>,
    npc_topics: Vec<u32>,
    line_topic: Option<u32>,
    start_phase: Option<Vec<u8>>,
    actor_alias: Option<u32>,
}

fn actions(scene: &View<'_>, player_sig: &[u8; 4]) -> Vec<Action> {
    let mut out = Vec::new();
    let mut current: Option<Action> = None;
    for (j, sub) in scene.rec.subs.iter().enumerate() {
        if sub.sig == *b"ANAM" {
            out.extend(current.replace(Action::default()));
            continue;
        }
        let Some(action) = current.as_mut() else { continue };
        match &sub.sig {
            b"NAM0" => {
                if let Some(phase) = scene.text(j) {
                    action.start_phase = Some(phase.to_vec());
                }
            }
            b"ALID" => action.actor_alias = scene.u32(j),
            b"DATA" => action.line_topic = scene.local(j),
            sig if sig == player_sig => action.player_topics.extend(scene.local(j)),
            b"ESCS" | b"ESCE" => action.npc_topics.extend(scene.local(j)),
            _ => {}
        }
    }
    out.extend(current);
    out
}

pub fn info_parents(source: &Plugin) -> FxHashMap<u32, u32> {
    source
        .form_ids(b"INFO")
        .iter()
        .filter_map(|&raw| {
            let group = source.group_path(raw).last().filter(|g| g.kind == TOPIC_CHILD_GROUP)?;
            Some((raw & 0x00FF_FFFF, u32::from_le_bytes(group.label) & 0x00FF_FFFF))
        })
        .collect()
}

fn by_parent(parents: &FxHashMap<u32, u32>) -> FxHashMap<u32, Vec<u32>> {
    let mut out: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for (&info, &parent) in parents {
        out.entry(parent).or_default().push(info);
    }
    out
}

impl Plan {
    pub fn build(world: &World, decoder: &Decoder) -> Result<Plan, ConversionError> {
        let source = &world.source;
        let raw_parents = info_parents(source);
        // Starfield lists each choice as player `ESCE` then NPC `ESCS`; FO76 the other way round.
        let player_sig = if world.config.source_game == "starfield" { b"ESCE" } else { b"ESCS" };
        let decode = |raw: u32| source.read(raw).map(|r| decoder.decode(world, &r));
        let scenes = source.form_ids(b"SCEN").iter().map(|&raw| decode(raw).ok_or_else(|| ConversionError::InvalidData(format!("XDI SCEN read {raw:06X}")))).collect::<Result<Vec<_>, _>>()?;
        let scene_actions: Vec<(u32, Vec<Action>)> = scenes.iter().map(|d| (d.trec.key.local, actions(&View { rec: &d.trec, kinds: &d.kinds }, player_sig))).collect();
        let mut plan = Plan { parents: raw_parents.clone(), voiced_player_choices: world.config.source_game == "starfield", ..Plan::default() };
        if scenes.is_empty() {
            return Ok(plan);
        }
        let infos_by_parent = by_parent(&raw_parents);
        let mut candidates: Vec<u32> = if plan.voiced_player_choices { Vec::new() } else { candidates(&scene_actions, &infos_by_parent).into_iter().collect() };
        candidates.sort_unstable();
        let mut prompts = FxHashSet::default();
        let mut fallbacks = FxHashMap::default();
        let mut own_prompts = FxHashSet::default();
        let mut groups: FxHashMap<u32, u32> = FxHashMap::default();
        let mut dial_prompts: FxHashMap<u32, Option<Value>> = FxHashMap::default();
        for local in candidates {
            let info = decode(local).ok_or_else(|| ConversionError::InvalidData(format!("XDI INFO read {local:06X}")))?;
            let view = View { rec: &info.trec, kinds: &info.kinds };
            let has_rnam = view.has(b"RNAM");
            if has_rnam {
                own_prompts.insert(local);
            }
            if let Some(group) = view.first_key(b"GNAM") {
                groups.insert(local, group.local);
            }
            let dial_prompt = match raw_parents.get(&local) {
                Some(&parent) if !has_rnam => dial_prompts
                    .entry(parent)
                    .or_insert_with(|| {
                        let dial = decode(parent)?;
                        let j = dial.trec.position(b"FULL")?;
                        Some(Value::of(&dial.trec, &dial.kinds, j))
                    })
                    .clone(),
                _ => None,
            };
            if info.trec.sig == *b"INFO" && (dial_prompt.is_some() || has_rnam) {
                prompts.insert(local);
                if let Some(prompt) = dial_prompt.filter(|_| info.trec.flags & INFO_GROUP == 0) {
                    fallbacks.insert(local, prompt);
                }
            }
        }
        plan.plan(&scene_actions, &infos_by_parent, &prompts)?;
        fallbacks.retain(|local, _| plan.combined_info_splits.contains_key(local) && !group_has_prompt(*local, &groups, &own_prompts));
        let mut quest_player_aliases: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        let mut splits: Vec<u32> = plan.combined_info_splits.keys().copied().collect();
        splits.sort_unstable();
        for info in splits {
            let Some(quest) = raw_parents.get(&info).and_then(|&dial| decode(dial)).and_then(|d| View { rec: &d.trec, kinds: &d.kinds }.first_key(b"QNAM")) else { continue };
            let aliases = quest_player_aliases
                .entry(quest.local)
                .or_insert_with(|| decode(quest.local).map(|q| player_alias_ids(&View { rec: &q.trec, kinds: &q.kinds })).unwrap_or_default());
            if !aliases.is_empty() {
                plan.player_alias_ids.insert(info, aliases.clone());
            }
        }
        plan.combined_info_prompt_fallbacks = fallbacks;
        for (&info, &parent) in &plan.info_parent_overrides {
            plan.parents.insert(info, parent);
        }
        Ok(plan)
    }

    fn plan(&mut self, scenes: &[(u32, Vec<Action>)], infos_by_parent: &FxHashMap<u32, Vec<u32>>, prompts: &FxHashSet<u32>) -> Result<(), ConversionError> {
        let mut retained: FxHashMap<u32, usize> = FxHashMap::default();
        let mut anchors: FxHashMap<u32, usize> = FxHashMap::default();
        for (_, actions) in scenes {
            for action in actions {
                for topics in [&action.player_topics, &action.npc_topics] {
                    for t in topics.iter().take(RESPONSE_SLOTS) {
                        *retained.entry(*t).or_default() += 1;
                    }
                    if topics.len() > RESPONSE_SLOTS {
                        *anchors.entry(topics[RESPONSE_SLOTS - 1]).or_default() += 1;
                    }
                }
            }
        }
        let mut aliases: FxHashMap<(u32, Vec<u8>), Option<u32>> = FxHashMap::default();
        for (scene, actions) in scenes {
            for action in actions {
                if action.player_topics.is_empty() && action.npc_topics.is_empty() {
                    continue;
                }
                let (Some(phase), Some(alias)) = (&action.start_phase, action.actor_alias) else { continue };
                aliases.entry((*scene, phase.clone())).and_modify(|known| if *known != Some(alias) { *known = None }).or_insert(Some(alias));
            }
        }
        self.scene_topics = scenes.iter().flat_map(|(_, actions)| actions).flat_map(|a| a.player_topics.iter().chain(&a.npc_topics).chain(&a.line_topic)).copied().collect();
        self.start_scene_actor_aliases = aliases.into_iter().filter_map(|(k, a)| Some((k, a?))).collect();
        let mut merged: FxHashMap<u32, u32> = FxHashMap::default();
        for (_, actions) in scenes {
            if !actions.iter().any(|a| !a.player_topics.is_empty()) {
                continue;
            }
            for action in actions {
                for topics in [&action.player_topics, &action.npc_topics] {
                    if topics.len() > RESPONSE_SLOTS {
                        self.merge_topic_tail(topics, &retained, &anchors, infos_by_parent, &mut merged)?;
                    }
                }
            }
        }
        let count = |plan: &Plan, dial: u32| plan.dial_info_count_overrides.get(&dial).copied().unwrap_or_else(|| infos_by_parent.get(&dial).map_or(0, Vec::len) as u32);
        for (_, actions) in scenes {
            for action in actions {
                for (player_topic, npc_topic) in action.player_topics.iter().zip(&action.npc_topics) {
                    if infos_by_parent.get(npc_topic).is_some_and(|infos| !infos.is_empty()) {
                        continue;
                    }
                    let Some(topic_infos) = infos_by_parent.get(player_topic) else { continue };
                    if !topic_infos.iter().any(|i| prompts.contains(i)) {
                        continue;
                    }
                    let player_parent = merged.get(player_topic).copied().unwrap_or(*player_topic);
                    let npc_parent = merged.get(npc_topic).copied().unwrap_or(*npc_topic);
                    for &info in topic_infos {
                        let split = Split { player_parent, npc_parent };
                        if let Some(previous) = self.combined_info_splits.insert(info, split) {
                            if previous != split {
                                return Err(ConversionError::Conflict(format!(
                                    "INFO {info:06X} has conflicting dialogue splits {:06X}/{:06X} and {player_parent:06X}/{npc_parent:06X}",
                                    previous.player_parent, previous.npc_parent
                                )));
                            }
                            continue;
                        }
                        let previous = self.info_parent_overrides.insert(info, npc_parent);
                        if let Some(p) = previous
                            && p != player_parent
                            && p != npc_parent
                        {
                            return Err(ConversionError::Conflict(format!("INFO {info:06X} has conflicting dialogue parents {p:06X} and {npc_parent:06X}")));
                        }
                        let n = count(self, npc_parent).checked_add(1).ok_or_else(|| ConversionError::InvalidData(format!("DIAL {npc_parent:06X} INFO count overflow")))?;
                        self.dial_info_count_overrides.insert(npc_parent, n);
                    }
                }
            }
        }
        let mut by_player: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for (&info, split) in &self.combined_info_splits {
            by_player.entry(split.player_parent).or_default().push(info);
        }
        self.conditional_npc_response_infos = by_player.into_values().filter(|v| v.len() > 1).flatten().collect();
        Ok(())
    }

    fn merge_topic_tail(&mut self, topics: &[u32], retained: &FxHashMap<u32, usize>, anchors: &FxHashMap<u32, usize>, infos_by_parent: &FxHashMap<u32, Vec<u32>>, merged: &mut FxHashMap<u32, u32>) -> Result<(), ConversionError> {
        let anchor = topics[RESPONSE_SLOTS - 1];
        if retained.get(&anchor).copied().unwrap_or_default() != anchors.get(&anchor).copied().unwrap_or_default() {
            return Err(ConversionError::InvalidData(format!("XDI merge anchor DIAL {anchor:06X} is shared in a retained SCEN slot without the same merged tail")));
        }
        let mut anchor_count = self.dial_info_count_overrides.get(&anchor).copied().unwrap_or_else(|| infos_by_parent.get(&anchor).map_or(0, Vec::len) as u32);
        for &extra in &topics[RESPONSE_SLOTS..] {
            // shortcut: under `voiced_player_choices` such a choice stays unreachable from this action (Starfield:
            // 11 choices in 3 scenes), upgrade by copying its INFOs under a per-action anchor DIAL.
            let shared = retained.get(&extra).copied().unwrap_or_default() != 0;
            let other_anchor = merged.get(&extra).copied().filter(|&previous| previous != anchor);
            if self.voiced_player_choices && (shared || other_anchor.is_some()) {
                self.unmerged_choice_topics.push(extra);
                continue;
            }
            if shared {
                return Err(ConversionError::InvalidData(format!("XDI merged DIAL {extra:06X} is shared in a retained SCEN slot")));
            }
            if let Some(previous) = other_anchor {
                return Err(ConversionError::Conflict(format!("DIAL {extra:06X} has conflicting XDI merge parents {previous:06X} and {anchor:06X}")));
            }
            if merged.insert(extra, anchor).is_some() {
                continue;
            }
            for &info in infos_by_parent.get(&extra).into_iter().flatten() {
                if let Some(previous) = self.info_parent_overrides.insert(info, anchor)
                    && previous != anchor
                {
                    return Err(ConversionError::Conflict(format!("INFO {info:06X} has conflicting XDI merge parents {previous:06X} and {anchor:06X}")));
                }
                anchor_count = anchor_count.checked_add(1).ok_or_else(|| ConversionError::InvalidData(format!("DIAL {anchor:06X} INFO count overflow")))?;
            }
            self.dial_info_count_overrides.insert(extra, 0);
        }
        self.dial_info_count_overrides.insert(anchor, anchor_count);
        Ok(())
    }
}

/// Whether an INFO group `info` sits in, at any depth, carries the question.
fn group_has_prompt(info: u32, groups: &FxHashMap<u32, u32>, own_prompts: &FxHashSet<u32>) -> bool {
    let mut visited = FxHashSet::from_iter([info]);
    let mut at = info;
    while let Some(&group) = groups.get(&at).filter(|group| visited.insert(**group)) {
        if own_prompts.contains(&group) {
            return true;
        }
        at = group;
    }
    false
}

/// A quest's player aliases: forced to the player (`ALFR` PlayerRef), or player-named and filled from
/// the script event's `Reference3` (the rule `quest_vmad.rs` forces to the player).
fn player_alias_ids(quest: &View<'_>) -> Vec<u32> {
    let mut out = Vec::new();
    let (mut alias, mut named) = (None, false);
    let subs = &quest.rec.subs;
    for j in 0..subs.len() {
        match &subs[j].sig {
            b"ALST" | b"ALLS" | b"ALCS" => {
                alias = (subs[j].sig == *b"ALST").then(|| quest.u32(j)).flatten();
                named = false;
            }
            b"ALID" => {
                let compact: Vec<u8> = quest.text(j).unwrap_or(&[]).iter().filter(|c| !matches!(c, b'_' | b' ' | b'-')).map(u8::to_ascii_lowercase).collect();
                named = compact.ends_with(b"player") || compact.ends_with(b"players") || compact == b"playeralias" || compact == b"playerref";
            }
            b"ALFR" if quest.local(j) == Some(PLAYER_REF) => out.extend(alias),
            b"ALFE" if named && quest.u32(j) == Some(FO76_QUEST_EVENT_SCPT) && subs.get(j + 1).is_some_and(|n| n.sig == *b"ALFD") && quest.u32(j + 1) == Some(FO76_QUEST_EVENT_REFERENCE3) => {
                out.extend(alias)
            }
            _ => {}
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn candidates(scenes: &[(u32, Vec<Action>)], infos_by_parent: &FxHashMap<u32, Vec<u32>>) -> FxHashSet<u32> {
    let mut out = FxHashSet::default();
    for (_, actions) in scenes {
        for action in actions {
            for (player, npc) in action.player_topics.iter().zip(&action.npc_topics) {
                if infos_by_parent.get(npc).is_some_and(|i| !i.is_empty()) {
                    continue;
                }
                out.extend(infos_by_parent.get(player).into_iter().flatten().copied());
            }
        }
    }
    out
}

pub fn set_info_count(rec: &mut TRec, kinds: &mut [Kind], count: u32) -> Result<(), ConversionError> {
    let j = rec.position(b"TIFC").ok_or_else(|| ConversionError::InvalidData(format!("DIAL {:06X} has no TIFC field", rec.key.local)))?;
    let data = &rec.subs[j].data;
    match kinds[j] {
        Kind::Uint(w) | Kind::Int(w) if !data.is_empty() => rec.replace_data(j, u64::from(count).to_le_bytes()[..w as usize].to_vec()),
        k if k.is_bytes() && data.len() >= 4 => rec.subs[j].data[..4].copy_from_slice(&count.to_le_bytes()),
        _ => {
            rec.replace_data(j, count.to_le_bytes().to_vec());
            kinds[j] = Kind::Uint(4);
        }
    }
    Ok(())
}

fn has_authoritative_speaker(view: &View<'_>) -> bool {
    let mut previous_or = false;
    for c in view.conditions() {
        let Some(c) = c else {
            previous_or = true;
            continue;
        };
        let authoritative = !previous_or
            && c.len() == 32
            && c[0] == 0
            && c[4..8] == 1f32.to_le_bytes()
            && c[8..10] == GET_IS_ALIAS_REF.to_le_bytes()
            && c[20..24] == RUN_ON_SUBJECT.to_le_bytes();
        if authoritative {
            return true;
        }
        previous_or = c.first().is_some_and(|f| f & 1 != 0);
    }
    false
}

impl Plan {
    /// A start-scene INFO with no speaker of its own (or in its INFO group chain) gets
    /// `GetIsAliasRef(<the phase's actor alias>)` before `TSCE`. `read` decodes a source INFO (the group chain).
    /// Not a line of a scene action: the action names its speaker, who may be another actor than the next
    /// scene's (GHL00_Quest 797ED5), and a player choice with the condition can be missing from the menu.
    pub fn scope_start_scene_info(&self, rec: &mut TRec, kinds: &mut Vec<Kind>, mut read: impl FnMut(FormKey) -> Result<Option<(TRec, Vec<Kind>)>, ConversionError>) -> Result<bool, ConversionError> {
        let view = View { rec, kinds };
        if rec.sig != *b"INFO" || !view.has(b"TSCE") || view.has(b"ANAM") || has_authoritative_speaker(&view) {
            return Ok(false);
        }
        if self.parents.get(&rec.key.local).is_some_and(|topic| self.scene_topics.contains(topic)) {
            return Ok(false);
        }
        let (Some(scene), Some(phase)) = (view.first_key(b"TSCE"), view.first_text(b"NAM0")) else { return Ok(false) };
        let Some(&alias) = self.start_scene_actor_aliases.get(&(scene.local, phase.to_vec())) else { return Ok(false) };
        let mut group = view.first_key(b"GNAM");
        let mut visited = FxHashSet::from_iter([rec.key]);
        while let Some(key) = group {
            if !visited.insert(key) {
                break;
            }
            let Some((parent, parent_kinds)) = read(key)? else { break };
            if parent.sig != *b"INFO" || parent.key != key {
                break;
            }
            let parent = View { rec: &parent, kinds: &parent_kinds };
            if has_authoritative_speaker(&parent) {
                return Ok(false);
            }
            group = parent.first_key(b"GNAM");
        }
        let view = View { rec, kinds };
        let present = view.conditions().flatten().any(|c| {
            c.len() >= 32 && c[8..10] == GET_IS_ALIAS_REF.to_le_bytes() && c[12..16] == alias.to_le_bytes() && c[20..24] == RUN_ON_SUBJECT.to_le_bytes()
        });
        if present {
            return Ok(false);
        }
        let mut condition = vec![0u8; 32];
        condition[4..8].copy_from_slice(&1f32.to_le_bytes());
        condition[8..10].copy_from_slice(&GET_IS_ALIAS_REF.to_le_bytes());
        condition[12..16].copy_from_slice(&alias.to_le_bytes());
        condition[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
        let at = rec.position(b"TSCE").unwrap_or(rec.subs.len());
        // Bethesda left an OR on the last condition of 13 INFOs. Without a follower it means nothing; with one, "or the
        // speaker is this alias" always holds.
        if let Some(last) = rec.subs[..at].iter().rposition(|s| s.sig == *b"CTDA").filter(|&j| kinds[j].is_bytes()) {
            rec.subs[last].data[0] &= !1;
        }
        rec.insert_sub(at, Sub { sig: *b"CTDA", data: condition });
        kinds.insert(at, Kind::Bytes);
        Ok(true)
    }
}

pub fn tree_links(rec: &TRec, kinds: &[Kind]) -> Vec<(Sig, FormKey)> {
    let view = View { rec, kinds };
    (0..rec.subs.len()).filter(|&j| matches!(&rec.subs[j].sig, b"PNAM" | b"GNAM")).filter_map(|j| Some((rec.subs[j].sig, view.key(j)?))).collect()
}

pub fn retarget_tree_links(rec: &mut TRec, kinds: &mut Vec<Kind>, links: &[(Sig, FormKey)], player_parent: u32, plan: &Plan, generated: &FxHashMap<FormKey, FormKey>, generated_record: bool) -> Result<(), ConversionError> {
    for &(sig, source) in links {
        if !plan.combined_info_splits.get(&source.local).is_some_and(|s| s.player_parent == player_parent) {
            // A generated player INFO's link to an INFO with no player copy (an INFO group) names an
            // INFO of another topic: TESTopic::InitInfoTree reads garbage and CTDs on load.
            if generated_record {
                retain(rec, kinds, |s| s.sig != sig);
            }
            continue;
        }
        let target = generated.get(&source).copied().ok_or_else(|| ConversionError::InvalidData(format!("player INFO tree link {} -> {:06X} has no generated player target", String::from_utf8_lossy(&sig), source.local)))?;
        if let Some(j) = rec.position(&sig) {
            rec.replace_data(j, vec![0; 4]);
            rec.set_form_ref(j, 0, target);
            kinds[j] = Kind::FormId;
        }
    }
    Ok(())
}

fn retain(rec: &mut TRec, kinds: &mut Vec<Kind>, keep: impl Fn(&Sub) -> bool) {
    let mut j = 0;
    while j < rec.subs.len() {
        if keep(&rec.subs[j]) {
            j += 1;
        } else {
            rec.remove_sub(j);
            kinds.remove(j);
        }
    }
}

fn u32_at(c: &[u8], off: usize) -> Option<u32> {
    c.get(off..off + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn swap_participants(c: &mut [u8]) {
    let function = c.get(8..10).map(|b| u16::from_le_bytes([b[0], b[1]]));
    if function.is_some_and(|f| QUEST_CONTEXT_FUNCTIONS.contains(&f)) {
        return;
    }
    let swapped = match u32_at(c, 20) {
        Some(0) => 1u32,
        Some(1) => 0,
        _ => return,
    };
    c[20..24].copy_from_slice(&swapped.to_le_bytes());
}

/// XDI evaluates choice conditions without the quest's alias context: a condition run on FO76's
/// owning-player alias fails either way (Wayward's `KilledRoper < 1` and `>= 1` choices both hid).
/// The player is the generated player INFO's subject and the NPC reply's target, so run it there.
fn player_alias_to(c: &mut [u8], player_aliases: &[u32], run_on: u32) {
    if c.len() < 32 {
        return;
    }
    // GetIsAliasRef has no scope quest under XDI either and returns 0; the player is PlayerRef.
    if c[8..10] == GET_IS_ALIAS_REF.to_le_bytes() && u32_at(c, 12).is_some_and(|alias| player_aliases.contains(&alias)) {
        c[8..10].copy_from_slice(&GET_IS_REFERENCE.to_le_bytes());
        c[12..16].copy_from_slice(&PLAYER_REF.to_le_bytes());
        if u32_at(c, 20) == Some(RUN_ON_QUEST_ALIAS) {
            c[20..24].copy_from_slice(&run_on.to_le_bytes());
        }
        c[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
        return;
    }
    if u32_at(c, 20) != Some(RUN_ON_QUEST_ALIAS) {
        return;
    }
    let function = c.get(8..10).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let special = function == Some(GET_VALUE) && u32_at(c, 12).is_some_and(|av| SPECIAL_ACTOR_VALUES.contains(&(av & 0x00FF_FFFF)));
    let player_alias = u32_at(c, 28).is_some_and(|alias| player_aliases.contains(&alias));
    if !(player_alias || (special && run_on == RUN_ON_SUBJECT)) {
        return;
    }
    c[20..24].copy_from_slice(&run_on.to_le_bytes());
    c[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
}

fn say_once(data: &[u8], kind: Kind) -> bool {
    let le = || data.iter().rev().fold(0u64, |acc, &x| acc << 8 | u64::from(x));
    match kind {
        Kind::Uint(_) => le() & u64::from(FO4_INFO_SAY_ONCE) != 0,
        Kind::Int(w) => {
            let shift = 64 - 8 * u32::from(w);
            let v = ((le() << shift) as i64) >> shift;
            v >= 0 && (v as u64) & u64::from(FO4_INFO_SAY_ONCE) != 0
        }
        k if k.is_bytes() => data.first().is_some_and(|f| u32::from(*f) & FO4_INFO_SAY_ONCE != 0),
        _ => false,
    }
}

pub fn split(npc: &mut TRec, kinds: &mut Vec<Kind>, player: FormKey, dial_prompt: Option<&Value>, keep_npc_conditions: bool, player_aliases: &[u32]) -> (TRec, Vec<Kind>) {
    let prompt = npc
        .position(b"RNAM")
        .map(|j| Value::of(npc, kinds, j))
        .or_else(|| dial_prompt.cloned());
    let mut conditions = Vec::new();
    for j in 0..npc.subs.len() {
        let sig = npc.subs[j].sig;
        if !matches!(&sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2") {
            continue;
        }
        let mut v = Value::of(npc, kinds, j);
        if matches!(&sig, b"CTDA" | b"CTDT") && v.kind.is_bytes() {
            swap_participants(&mut v.data);
            player_alias_to(&mut v.data, player_aliases, RUN_ON_SUBJECT);
            if keep_npc_conditions && kinds[j].is_bytes() {
                player_alias_to(&mut npc.subs[j].data, player_aliases, RUN_ON_TARGET);
            }
        }
        conditions.push((sig, v));
    }
    let first = |sig: &Sig| npc.position(sig).map(|j| Value::of(npc, kinds, j));
    let (group, priority) = (first(b"GNAM"), first(b"INAM"));
    // FO4 offers the choice from the player INFO: a one-time source choice must be Say Once there.
    let flags = if (0..npc.subs.len()).any(|j| npc.subs[j].sig == *b"ENAM" && say_once(&npc.subs[j].data, kinds[j])) { FO4_INFO_SAY_ONCE } else { 0 };
    retain(npc, kinds, |s| !matches!(&s.sig, b"RNAM" | b"GNAM") && (keep_npc_conditions || !matches!(&s.sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2")));
    let mut rec = TRec { key: player, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new(), ..npc.clone() };
    let mut pk = Vec::new();
    let bytes = |data: Vec<u8>| Value { data, kind: Kind::Bytes, sites: Vec::new() };
    bytes(flags.to_le_bytes().to_vec()).push(&mut rec, &mut pk, b"ENAM");
    if let Some(prompt) = prompt {
        let mut response = Vec::with_capacity(20);
        // No emotion is FFFFFFFF in vanilla FO4; a NULL emotion KYWD is a CK/xEdit error.
        response.extend_from_slice(&u32::MAX.to_le_bytes());
        response.push(1);
        response.extend_from_slice(&0u32.to_le_bytes());
        response.push(0);
        response.extend_from_slice(&0u16.to_le_bytes());
        response.extend_from_slice(&(-1i32).to_le_bytes());
        response.extend_from_slice(&(-1i32).to_le_bytes());
        bytes(response).push(&mut rec, &mut pk, b"TRDA");
        prompt.push(&mut rec, &mut pk, b"NAM1");
        for sig in [b"NAM2", b"NAM3", b"NAM4"] {
            Value { data: vec![0], kind: Kind::Str, sites: Vec::new() }.push(&mut rec, &mut pk, sig);
        }
        // FO4 labels the dialogue wheel from RNAM (the prompt), not from NAM1.
        prompt.push(&mut rec, &mut pk, b"RNAM");
    }
    if let Some(g) = group {
        g.push(&mut rec, &mut pk, b"GNAM");
    }
    for (sig, v) in &conditions {
        v.push(&mut rec, &mut pk, sig);
    }
    if let Some(p) = priority {
        p.push(&mut rec, &mut pk, b"INAM");
    }
    (rec, pk)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(sig: &Sig, data: &[u8]) -> Sub {
        Sub { sig: *sig, data: data.to_vec() }
    }

    fn trec(sig: &Sig, local: u32, subs: Vec<Sub>) -> TRec {
        TRec { sig: *sig, key: FormKey { plugin: 0, local }, flags: 0, version_control: 0, form_version: 0, version2: 0, subs, sites: Vec::new(), warnings: Vec::new() }
    }

    fn scene(id: u32, players: &[u32], npcs: &[u32]) -> (u32, Vec<Action>) {
        (id, vec![Action { player_topics: players.to_vec(), npc_topics: npcs.to_vec(), start_phase: Some(b"P".to_vec()), actor_alias: Some(3), ..Action::default() }])
    }

    #[test]
    fn plans_merges_and_splits() {
        let mut parents = FxHashMap::default();
        for (info, dial) in [(0x101, 0x10), (0x102, 0x10), (0x601, 0x16), (0x501, 0x15)] {
            parents.insert(info, dial);
        }
        let by = by_parent(&parents);
        let prompts = FxHashSet::from_iter([0x101]);
        let scenes = vec![scene(0x900, &[0x10, 0x12, 0x13, 0x15, 0x16], &[0x20, 0x21, 0x22, 0x23])];
        let mut plan = Plan::default();
        plan.plan(&scenes, &by, &prompts).unwrap();
        assert_eq!(plan.info_parent_overrides.get(&0x601), Some(&0x15));
        assert_eq!(plan.dial_info_count_overrides.get(&0x16), Some(&0));
        assert_eq!(plan.combined_info_splits.get(&0x101), Some(&Split { player_parent: 0x10, npc_parent: 0x20 }));
        assert_eq!(plan.combined_info_splits.get(&0x102), Some(&Split { player_parent: 0x10, npc_parent: 0x20 }), "a line without a prompt keeps its index in both topics");
        assert_eq!((plan.dial_info_count_overrides.get(&0x10), plan.dial_info_count_overrides.get(&0x20)), (None, Some(&2)));
        assert_eq!(plan.start_scene_actor_aliases.get(&(0x900, b"P".to_vec())), Some(&3));
        assert_eq!(plan.conditional_npc_response_infos, FxHashSet::from_iter([0x101, 0x102]));
    }

    /// Starfield: a scene's actions list one choice topic at different slots; the one a retained slot holds
    /// stays put (counted), the rest merge.
    #[test]
    fn starfield_choices_shared_with_a_retained_slot_stay() {
        let parents = FxHashMap::from_iter([(0x501, 0x15), (0x601, 0x16)]);
        let by = by_parent(&parents);
        let scenes = || [(0x900, vec![scene(0, &[0x10, 0x11, 0x12, 0x13, 0x15, 0x16], &[]).1.remove(0), scene(0, &[0x10, 0x11, 0x15, 0x17], &[]).1.remove(0)])];
        let mut plan = Plan { voiced_player_choices: true, ..Plan::default() };
        plan.plan(&scenes(), &by, &FxHashSet::default()).unwrap();
        assert_eq!(plan.unmerged_choice_topics, vec![0x15]);
        assert_eq!(plan.info_parent_overrides.get(&0x601), Some(&0x13));
        assert!(!plan.info_parent_overrides.contains_key(&0x501));
        assert!(Plan::default().plan(&scenes(), &by, &FxHashSet::default()).is_err(), "FO76 keeps the hard error");
    }

    #[test]
    fn splits_a_combined_choice() {
        let mut ctda = vec![0u8; 32];
        ctda[8..10].copy_from_slice(&14u16.to_le_bytes());
        ctda[12..16].copy_from_slice(&0x2C3u32.to_le_bytes());
        ctda[20..24].copy_from_slice(&5u32.to_le_bytes());
        let mut npc = trec(b"INFO", 0x101, vec![sub(b"ENAM", &[4, 0, 0, 0]), sub(b"RNAM", &[0; 4]), sub(b"GNAM", &[1, 2, 0, 0]), sub(b"CTDA", &ctda), sub(b"NAM1", &[0; 4])]);
        npc.sites.push(Site { sub: 1, off: 0, kind: SiteKind::LStr(crate::site::LStr::Text("Ask".into())) });
        let mut kinds = vec![Kind::Bytes, Kind::LStr, Kind::Bytes, Kind::Bytes, Kind::LStr];
        let (player, pk) = split(&mut npc, &mut kinds, FormKey { plugin: 0, local: 0x900 }, None, false, &[]);
        assert_eq!(npc.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"ENAM", *b"NAM1"]);
        assert_eq!(player.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"ENAM", *b"TRDA", *b"NAM1", *b"NAM2", *b"NAM3", *b"NAM4", *b"RNAM", *b"GNAM", *b"CTDA"]);
        assert_eq!(player.subs[0].data, 4u32.to_le_bytes());
        assert_eq!(player.subs[1].data.len(), 20);
        assert_eq!(player.subs[1].data[..4], u32::MAX.to_le_bytes(), "no emotion");
        assert_eq!(&player.subs[8].data[20..24], &0u32.to_le_bytes(), "SPECIAL check moved to the subject");
        assert_eq!(player.sites.iter().map(|s| s.sub).collect::<Vec<_>>(), [2, 6]);
        assert_eq!(pk.len(), player.subs.len());
        assert_eq!(kinds.len(), npc.subs.len());
    }

    /// An INFO group's children answer the group's question: only the group's player INFO carries it.
    #[test]
    fn a_line_under_a_group_with_the_question_gets_an_empty_player_info() {
        let groups = FxHashMap::from_iter([(0x102, 0x101), (0x103, 0x102), (0x105, 0x104)]);
        let own_prompts = FxHashSet::from_iter([0x101]);
        assert_eq!([0x101, 0x102, 0x103, 0x105].map(|info| group_has_prompt(info, &groups, &own_prompts)), [false, true, true, false]);
        let mut npc = trec(b"INFO", 0x102, vec![sub(b"ENAM", &[2, 0, 0, 0]), sub(b"GNAM", &[1, 1, 0, 0]), sub(b"NAM1", &[0; 4])]);
        let mut kinds = vec![Kind::Bytes, Kind::Bytes, Kind::LStr];
        let (player, _) = split(&mut npc, &mut kinds, FormKey { plugin: 0, local: 0x900 }, None, true, &[]);
        assert_eq!(player.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"ENAM", *b"GNAM"]);
    }

    fn quest_alias_condition(function: u16, parameter_1: u32, alias: u32) -> Vec<u8> {
        let mut c = vec![0u8; 32];
        c[4..8].copy_from_slice(&1f32.to_le_bytes());
        c[8..10].copy_from_slice(&function.to_le_bytes());
        c[12..16].copy_from_slice(&parameter_1.to_le_bytes());
        c[20..24].copy_from_slice(&RUN_ON_QUEST_ALIAS.to_le_bytes());
        c[28..32].copy_from_slice(&alias.to_le_bytes());
        c
    }

    fn run_on(c: &[u8]) -> (u32, u32) {
        (u32_at(c, 20).unwrap(), u32_at(c, 28).unwrap())
    }

    /// Storm_MQ01 760289 / Storm_MQ07's choices: `GetIsAliasRef(<Player alias>)` returns 0 with no scope
    /// quest, so it becomes `GetIsReference(PlayerRef)` on the player; another alias's check stays.
    #[test]
    fn player_alias_conditions_move_to_the_player_and_identity_checks_become_player_ref_checks() {
        let mut is_player = vec![0u8; 32];
        is_player[4..8].copy_from_slice(&1f32.to_le_bytes());
        is_player[8..10].copy_from_slice(&GET_IS_ALIAS_REF.to_le_bytes());
        is_player[12..16].copy_from_slice(&3u32.to_le_bytes());
        is_player[20..24].copy_from_slice(&RUN_ON_TARGET.to_le_bytes());
        let mut is_other = is_player.clone();
        is_other[12..16].copy_from_slice(&7u32.to_le_bytes());
        let mut npc = trec(b"INFO", 0x76_0289, vec![sub(b"RNAM", &[0; 4]), sub(b"CTDA", &is_player), sub(b"CTDA", &is_other)]);
        let mut kinds = vec![Kind::LStr, Kind::Bytes, Kind::Bytes];
        let (player, _) = split(&mut npc, &mut kinds, FormKey { plugin: 0, local: 0x900 }, None, true, &[3]);
        let shape = |c: &[u8]| (u16::from_le_bytes([c[8], c[9]]), u32_at(c, 12).unwrap(), u32_at(c, 20).unwrap());
        let conditions = |rec: &TRec| rec.subs.iter().filter(|s| s.sig == *b"CTDA").map(|s| shape(&s.data)).collect::<Vec<_>>();
        assert_eq!(conditions(&player), [(GET_IS_REFERENCE, PLAYER_REF, RUN_ON_SUBJECT), (GET_IS_ALIAS_REF, 7, RUN_ON_SUBJECT)]);
        assert_eq!(conditions(&npc), [(GET_IS_REFERENCE, PLAYER_REF, RUN_ON_TARGET), (GET_IS_ALIAS_REF, 7, RUN_ON_TARGET)]);
        {
            let killed_roper = quest_alias_condition(GET_VALUE, 0x54_80C8, 6);
            let batter_dead = quest_alias_condition(46, 0, 8);
            let mut npc = trec(b"INFO", 0x40_BD45, vec![sub(b"ENAM", &[0; 4]), sub(b"RNAM", &[0; 4]), sub(b"CTDA", &killed_roper), sub(b"CTDA", &batter_dead)]);
            let mut kinds = vec![Kind::Bytes, Kind::LStr, Kind::Bytes, Kind::Bytes];
            let (player, _) = split(&mut npc, &mut kinds, FormKey { plugin: 0, local: 0x900 }, None, true, &[6]);
            let conditions = |rec: &TRec| rec.subs.iter().filter(|s| s.sig == *b"CTDA").map(|s| run_on(&s.data)).collect::<Vec<_>>();
            assert_eq!(conditions(&player), [(RUN_ON_SUBJECT, u32::MAX), (RUN_ON_QUEST_ALIAS, 8)]);
            assert_eq!(conditions(&npc), [(RUN_ON_TARGET, u32::MAX), (RUN_ON_QUEST_ALIAS, 8)]);
        }
    }

    /// Player aliases: Wayward's `owningPlayer` (event `Reference3`) and a forced PlayerRef alias. Not: a
    /// non-player `Reference3` alias (`Attacker`), a location alias, a player-named alias with another fill.
    #[test]
    fn finds_a_quests_player_aliases() {
        let u = |v: u32| v.to_le_bytes().to_vec();
        let subs = vec![
            sub(b"ALST", &u(6)), sub(b"ALID", b"owningPlayer\0"), sub(b"FNAM", &u(0)), sub(b"ALFE", &u(FO76_QUEST_EVENT_SCPT)), sub(b"ALFD", &u(FO76_QUEST_EVENT_REFERENCE3)),
            sub(b"ALST", &u(2)), sub(b"ALID", b"Attacker\0"), sub(b"ALFE", &u(FO76_QUEST_EVENT_SCPT)), sub(b"ALFD", &u(FO76_QUEST_EVENT_REFERENCE3)),
            sub(b"ALST", &u(3)), sub(b"ALID", b"Player\0"), sub(b"ALFR", &u(PLAYER_REF)),
            sub(b"ALLS", &u(4)), sub(b"ALID", b"PlayerLocation_Player\0"), sub(b"ALFE", &u(FO76_QUEST_EVENT_SCPT)), sub(b"ALFD", &u(FO76_QUEST_EVENT_REFERENCE3)),
            sub(b"ALST", &u(5)), sub(b"ALID", b"OtherPlayer\0"), sub(b"ALFA", &u(1)),
        ];
        let kinds: Vec<Kind> = subs.iter().map(|s| if s.sig == *b"ALID" { Kind::Str } else { Kind::Uint(4) }).collect();
        let quest = trec(b"QUST", 0x40_5E14, subs);
        assert_eq!(player_alias_ids(&View { rec: &quest, kinds: &kinds }), [3, 6]);
    }

    #[test]
    fn scopes_a_start_scene_info_to_its_actor() {
        let mut plan = Plan::default();
        plan.start_scene_actor_aliases.insert((0x900, b"P".to_vec()), 7);
        let mut info = trec(b"INFO", 0x101, vec![sub(b"ENAM", &[0; 4]), sub(b"TSCE", &[0, 9, 0, 0]), sub(b"NAM0", b"P\0")]);
        info.sites.push(Site { sub: 1, off: 0, kind: SiteKind::FormRef(FormKey { plugin: 0, local: 0x900 }) });
        let mut kinds = vec![Kind::Bytes, Kind::FormId, Kind::Str];
        assert!(plan.scope_start_scene_info(&mut info, &mut kinds, |_| Ok(None)).unwrap());
        assert_eq!(info.subs[1].sig, *b"CTDA");
        assert_eq!(&info.subs[1].data[12..16], &7u32.to_le_bytes());
        assert_eq!(info.sites[0].sub, 2);
        assert!(!plan.scope_start_scene_info(&mut info, &mut kinds, |_| Ok(None)).unwrap(), "a speaker condition is not added twice");

        let mut or_last = trec(b"INFO", 0x102, vec![sub(b"CTDA", &[&[0x61u8][..], &[0; 31]].concat()), sub(b"TSCE", &[0, 9, 0, 0]), sub(b"NAM0", b"P\0")]);
        or_last.sites.push(Site { sub: 1, off: 0, kind: SiteKind::FormRef(FormKey { plugin: 0, local: 0x900 }) });
        let mut kinds = vec![Kind::Bytes, Kind::FormId, Kind::Str];
        assert!(plan.scope_start_scene_info(&mut or_last, &mut kinds, |_| Ok(None)).unwrap());
        assert_eq!(or_last.subs[0].data[0], 0x60, "the line's own condition counts");
    }

    /// GHL00_Quest: Parthenia's 797ED5 is an action's line in one scene and starts the next, whose player
    /// dialogue is Leamon's. The greeting that starts the same scene has no action to name its speaker.
    #[test]
    fn a_scene_actions_lines_keep_their_own_speaker() {
        let id = |v: u32| v.to_le_bytes().to_vec();
        let action = |alias: u32, topics: &[(&Sig, u32)]| {
            let mut subs = vec![sub(b"ANAM", &[0, 0]), sub(b"NAM0", b"\0"), sub(b"ALID", &id(alias))];
            subs.extend(topics.iter().map(|(sig, topic)| sub(sig, &id(*topic))));
            let kinds: Vec<Kind> = subs.iter().map(|s| if s.sig == *b"NAM0" { Kind::Str } else { Kind::Uint(4) }).collect();
            actions(&View { rec: &trec(b"SCEN", 0, subs), kinds: &kinds }, b"ESCS")
        };
        let scenes = [(0x900, action(7, &[(b"DATA", 0x10)])), (0x901, action(6, &[(b"ESCS", 0x11), (b"ESCE", 0x12)]))];
        let mut plan = Plan { parents: FxHashMap::from_iter([(0x101, 0x10), (0x102, 0x11), (0x103, 0x12), (0x104, 0x13)]), ..Plan::default() };
        plan.plan(&scenes, &by_parent(&plan.parents), &FxHashSet::default()).unwrap();
        let scoped = [0x101, 0x102, 0x103, 0x104].map(|local| {
            let mut info = trec(b"INFO", local, vec![sub(b"TSCE", &id(0x901)), sub(b"NAM0", b"\0")]);
            info.sites.push(Site { sub: 0, off: 0, kind: SiteKind::FormRef(FormKey { plugin: 0, local: 0x901 }) });
            plan.scope_start_scene_info(&mut info, &mut vec![Kind::FormId, Kind::Str], |_| Ok(None)).unwrap()
        });
        assert_eq!(scoped, [false, false, false, true]);
    }
}
