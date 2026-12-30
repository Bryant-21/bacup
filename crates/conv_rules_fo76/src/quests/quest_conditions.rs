//! Quest-typed condition parameters and quest-alias references that do not resolve. Six FO4 condition
//! functions take a QUST in Parameter #1 (GetQuestRunning, GetStage, GetStageDone, GetQuestCompleted,
//! GetVMQuestVariable, HasValidRumorTopic); converted FO76 rows often carry a stage number, a dropped quest
//! or a non-quest form there. First the exact FO76 quest-context stage gates are lowered to FO4's layout and
//! stage gates the translation lost on PACKs and TERM menu items are restored from the source record. Then
//! each CTDA whose quest, worldspace, typed Parameter #1 or required Parameter #2 does not resolve is dropped
//! with its CIS1/CIS2 (a GetInWorldspace naming a WRLD that moved into the output is repaired instead), and
//! alias references the owning quest provably lacks are dropped (ALEA), unbound (VMAD objects) or neutralised
//! (PACK target/location unions).

use conv_codecs::Codec;
use conv_codecs::ctda::Ctda;
use conv_codecs::vmad::{Fragments, Object, Script, Tail};
use conv_codecs::Game;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::{Plugin, Rec, Sub};
use conv_core::world::{FormKey, World};

use super::common::{key_in, sync_condition_counts};
use super::vmad_refs::edit_vmad;
use super::{OBJECT_ID, u16_at, u32_at};
use crate::actor_values::fo4_hardcoded_actor_value;

const QUEST_PARAMETER_1_FUNCTIONS: &[u16] = &[56, 58, 59, 543, 629, 664];
const GET_VALUE: u16 = 14;
const GET_QUEST_RUNNING: u16 = 56;
const GET_STAGE: u16 = 58;
const GET_STAGE_DONE: u16 = 59;
const DIALOGUE_GET_AV: u16 = 506;
const GET_QUEST_COMPLETED: u16 = 543;
const GET_IS_ALIAS_REF: u16 = 566;
const GET_IS_ACTIVE_PLAYER: u16 = 837;
const GET_IN_WORLDSPACE: u16 = 310;
const GET_EVENT_DATA: u16 = 576;
const RUN_ON_QUEST_ALIAS: u32 = 5;
/// High 16 bits of FO76's procedural runtime ids (`0x07A0xxxx`); they never resolve to an alias.
const FO76_PROCEDURAL_PREFIX: u32 = 0x07A0;
const ALIAS_ANCHORS: &[[u8; 4]] = &[*b"ALST", *b"ALLS", *b"ALCS"];
const TOPIC_CHILDREN: i32 = 7;

const TYPED_PARAMETER_1: &[(u16, &[[u8; 4]])] =
    &[(GET_VALUE, &[*b"AVIF"]), (74, &[*b"GLOB"]), (163, &[*b"FLST", *b"FURN"]), (248, &[*b"SCEN"]), (426, &[*b"FLST", *b"VTYP"])];

pub(super) struct QuestConditions {
    valid_quests: FxHashSet<u32>,
    lower: bool,
    target_aliases: FxHashMap<u32, FxHashSet<u32>>,
    source_aliases: FxHashMap<u32, FxHashSet<u32>>,
    stages: FxHashMap<u32, FxHashSet<u32>>,
    quest_by_key: FxHashMap<FormKey, u32>,
    info_owner: FxHashMap<u32, u32>,
    typed: FxHashMap<u16, FxHashSet<u32>>,
    worldspaces: FxHashSet<u32>,
    output_worldspace: FxHashMap<u32, u32>,
    pack_groups: FxHashMap<FormKey, (u32, Vec<PackGroup>)>,
    menu_groups: FxHashMap<FormKey, Vec<(u32, Vec<Sub>)>>,
}

struct PackGroup {
    conditions: Vec<Vec<u8>>,
    previous: Option<[u8; 4]>,
    next: Option<[u8; 4]>,
}

#[derive(Clone, Copy)]
enum AliasContext<'a> {
    Known { target: &'a FxHashSet<u32>, source: Option<&'a FxHashSet<u32>> },
    Unknown,
    None,
}

impl<'a> AliasContext<'a> {
    fn known(self) -> Option<&'a FxHashSet<u32>> {
        match self {
            AliasContext::Known { target, .. } => Some(target),
            _ => None,
        }
    }

    fn lacks(self, alias: u32) -> bool {
        matches!(self, AliasContext::Known { target, source: Some(source) } if !target.contains(&alias) && !source.contains(&alias))
    }
}

/// `fk` as `(master index << 24) | local` in the target's master order (the output's own index for any plugin
/// outside it); `None` for object id 0.
pub(super) fn encode(world: &World, fk: FormKey) -> Option<u32> {
    let masters = &world.target.masters;
    let index = masters.iter().position(|m| m.eq_ignore_ascii_case(world.name(fk))).unwrap_or(masters.len());
    (fk.local != 0 && index <= 0xFF).then_some(((index as u32) << 24) | fk.local)
}

pub(super) fn encoded_ids(world: &World, sig: &[u8; 4]) -> Vec<u32> {
    let mut out: Vec<u32> = world.target_form_ids(sig).into_iter().filter_map(|raw| encode(world, world.target_key(raw))).collect();
    for master in &world.masters {
        out.extend(master.form_ids(sig).iter().filter_map(|raw| encode(world, key_in(world, master, *raw)?)));
    }
    out
}

fn form_key(data: &[u8], key: impl Fn(u32) -> FormKey) -> Option<FormKey> {
    let raw = u32_at(data.get(..4)?, 0);
    (raw & OBJECT_ID != 0).then(|| key(raw))
}

fn u32_field(data: &[u8]) -> Option<u32> {
    data.get(..4).map(|d| u32_at(d, 0))
}

fn alias_ids(rec: &Rec) -> FxHashSet<u32> {
    rec.subs.iter().filter(|s| ALIAS_ANCHORS.contains(&s.sig)).filter_map(|s| u32_field(&s.data)).collect()
}

fn stage_ids(rec: &Rec) -> FxHashSet<u32> {
    rec.subs.iter().filter(|s| s.sig == *b"INDX" && s.data.len() >= 2).map(|s| u16_at(&s.data, 0) as u32).collect()
}

fn is_condition_field(sig: &[u8; 4]) -> bool {
    matches!(sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2")
}

fn unique_position(rec: &Rec, sig: [u8; 4]) -> Option<usize> {
    let mut positions = rec.subs.iter().enumerate().filter(|(_, s)| s.sig == sig).map(|(i, _)| i);
    let first = positions.next()?;
    positions.next().is_none().then_some(first)
}

fn ctda(data: &[u8]) -> Option<Ctda> {
    Ctda::parse(data, Game::Fo4)
}

impl QuestConditions {
    pub(super) fn build(world: &World, lower: bool) -> Self {
        let valid_quests: FxHashSet<u32> = encoded_ids(world, b"QUST").into_iter().collect();
        let mut target_aliases = FxHashMap::default();
        let mut stages = FxHashMap::default();
        let mut quest_by_key = FxHashMap::default();
        let mut index_quest = |fk: FormKey, rec: Option<Rec>| {
            let Some(encoded) = encode(world, fk) else { return };
            quest_by_key.insert(fk, encoded);
            if let Some(rec) = rec {
                target_aliases.insert(encoded, alias_ids(&rec));
                stages.insert(encoded, stage_ids(&rec));
            }
        };
        for raw in world.target_form_ids(b"QUST") {
            index_quest(world.target_key(raw), world.target_record(raw));
        }
        for master in &world.masters {
            for raw in master.form_ids(b"QUST") {
                if let Some(fk) = key_in(world, master, *raw) {
                    index_quest(fk, master.read(*raw));
                }
            }
        }
        let typed = TYPED_PARAMETER_1
            .iter()
            .map(|(function, sigs)| (*function, sigs.iter().flat_map(|sig| encoded_ids(world, sig)).collect()))
            .collect();
        let worldspaces = encoded_ids(world, b"WRLD").into_iter().collect();
        let output_worldspace = world
            .target_form_ids(b"WRLD")
            .into_iter()
            .filter_map(|raw| Some((raw & OBJECT_ID, encode(world, world.target_key(raw))?)))
            .collect();
        let mut mappings: Vec<(FormKey, FormKey)> = world.mappings().collect();
        mappings.sort_unstable();
        for (source, target) in mappings {
            if let Some(encoded) = encode(world, target).filter(|e| valid_quests.contains(e)) {
                quest_by_key.insert(source, encoded);
                quest_by_key.insert(target, encoded);
            }
        }
        let mut index = QuestConditions {
            valid_quests,
            lower,
            target_aliases,
            source_aliases: FxHashMap::default(),
            stages,
            quest_by_key,
            info_owner: info_owners(world),
            typed,
            worldspaces,
            output_worldspace,
            pack_groups: FxHashMap::default(),
            menu_groups: FxHashMap::default(),
        };
        if let Some(source) = &world.source {
            if lower {
                index.pack_groups = index.collect_pack_groups(world, source);
            }
            index.source_aliases = index.collect_source_aliases(world, source);
            if lower {
                index.menu_groups = index.collect_menu_groups(world, source);
            }
        }
        index
    }

    pub(super) fn can_classify(&self) -> bool {
        !self.valid_quests.is_empty() || !self.worldspaces.is_empty()
    }

    fn context_for_quest(&self, encoded: u32) -> AliasContext<'_> {
        match self.target_aliases.get(&encoded) {
            Some(target) => AliasContext::Known { target, source: self.source_aliases.get(&encoded) },
            None if self.valid_quests.contains(&encoded) => AliasContext::Unknown,
            None => AliasContext::None,
        }
    }

    fn context_for_record(&self, world: &World, rec: &Rec) -> AliasContext<'_> {
        match &rec.sig {
            b"QUST" => encode(world, world.target_key(rec.form_id)).map_or(AliasContext::None, |e| self.context_for_quest(e)),
            b"INFO" => self.info_owner.get(&(rec.form_id & OBJECT_ID)).map_or(AliasContext::Unknown, |e| self.context_for_quest(*e)),
            sig => {
                let owner: &[u8; 4] = match sig {
                    b"SCEN" => b"PNAM",
                    b"PACK" | b"DIAL" => b"QNAM",
                    _ => return AliasContext::None,
                };
                rec.subs
                    .iter()
                    .filter(|s| s.sig == *owner)
                    .filter_map(|s| encode(world, form_key(&s.data, |raw| world.target_key(raw))?))
                    .map(|e| self.context_for_quest(e))
                    .find(|c| !matches!(c, AliasContext::None))
                    .unwrap_or(AliasContext::None)
            }
        }
    }

    fn pack_owner(&self, rec: &Rec, key: impl Fn(u32) -> FormKey) -> Option<u32> {
        if rec.sig != *b"PACK" {
            return None;
        }
        let mut qnams = rec.subs.iter().filter(|s| s.sig == *b"QNAM");
        let qnam = qnams.next()?;
        if qnams.next().is_some() {
            return None;
        }
        self.quest_by_key.get(&form_key(&qnam.data, key)?).copied()
    }

    fn stage_owner(&self, world: &World, rec: &Rec) -> Option<u32> {
        let key = |raw| world.target_key(raw);
        let owner = match &rec.sig {
            b"QUST" => encode(world, key(rec.form_id)),
            b"INFO" => self.info_owner.get(&(rec.form_id & OBJECT_ID)).copied(),
            b"SCEN" => self.quest_by_key.get(&form_key(&rec.subs.iter().rev().find(|s| s.sig == *b"PNAM")?.data, key)?).copied(),
            b"PACK" | b"DIAL" => {
                let mut owners = rec.subs.iter().filter(|s| s.sig == *b"QNAM");
                let owner = owners.next()?;
                if owners.next().is_some() {
                    return None;
                }
                self.quest_by_key.get(&form_key(&owner.data, key)?).copied()
            }
            _ => None,
        };
        owner.filter(|e| self.valid_quests.contains(e))
    }

    fn collect_pack_groups(&self, world: &World, source: &Plugin) -> FxHashMap<FormKey, (u32, Vec<PackGroup>)> {
        let mut out = FxHashMap::default();
        let mut ambiguous = FxHashSet::default();
        for raw in source.form_ids(b"PACK") {
            let Some(target) = world.map_source(world.source_key(*raw)) else { continue };
            if ambiguous.contains(&target) {
                continue;
            }
            let Some(rec) = source.read(*raw) else { continue };
            let Some(owner) = self.pack_owner(&rec, |raw| world.source_key(raw)) else { continue };
            let Some(stages) = self.stages.get(&owner) else { continue };
            let groups = self.pack_groups_of(&rec, owner, stages);
            if groups.is_empty() {
                continue;
            }
            if out.insert(target, (owner, groups)).is_some() {
                out.remove(&target);
                ambiguous.insert(target);
            }
        }
        out
    }

    fn pack_groups_of(&self, rec: &Rec, owner: u32, stages: &FxHashSet<u32>) -> Vec<PackGroup> {
        let subs = &rec.subs;
        let mut groups = Vec::new();
        let mut i = 0;
        while i < subs.len() {
            if !is_condition_field(&subs[i].sig) {
                i += 1;
                continue;
            }
            let start = i;
            while i < subs.len() && is_condition_field(&subs[i].sig) {
                i += 1;
            }
            let previous = start.checked_sub(1).map(|p| subs[p].sig);
            let next = subs.get(i).map(|s| s.sig);
            if previous == next
                || previous.is_some_and(|sig| unique_position(rec, sig) != Some(start - 1))
                || next.is_some_and(|sig| unique_position(rec, sig) != Some(i))
            {
                continue;
            }
            let conditions: Option<Vec<Vec<u8>>> = subs[start..i]
                .iter()
                .map(|s| {
                    let mut data = s.data.clone();
                    (s.sig == *b"CTDA" && lower_stage_condition(&mut data, owner, stages, &self.valid_quests)).then_some(data)
                })
                .collect();
            if let Some(conditions) = conditions {
                groups.push(PackGroup { conditions, previous, next });
            }
        }
        groups
    }

    fn collect_source_aliases(&self, world: &World, source: &Plugin) -> FxHashMap<u32, FxHashSet<u32>> {
        let mut out: FxHashMap<u32, FxHashSet<u32>> = FxHashMap::default();
        for raw in source.form_ids(b"QUST") {
            let source_key = world.source_key(*raw);
            let mut encodings: Vec<u32> = Vec::new();
            let mut push = |encoded: Option<u32>| {
                if let Some(e) = encoded.filter(|e| !encodings.contains(e)) {
                    encodings.push(e);
                }
            };
            if let Some(target) = world.map_source(source_key) {
                push(self.quest_by_key.get(&target).copied());
                push(encode(world, target));
            }
            push(self.quest_by_key.get(&source_key).copied());
            push(encode(world, source_key));
            if encodings.is_empty() {
                continue;
            }
            let Some(rec) = source.read(*raw) else { continue };
            let ids = alias_ids(&rec);
            for e in encodings {
                out.entry(e).or_default().extend(ids.iter().copied());
            }
        }
        out
    }

    fn collect_menu_groups(&self, world: &World, source: &Plugin) -> FxHashMap<FormKey, Vec<(u32, Vec<Sub>)>> {
        let mut out = FxHashMap::default();
        let mut ambiguous = FxHashSet::default();
        for raw in source.form_ids(b"TERM") {
            let Some(target) = world.map_source(world.source_key(*raw)) else { continue };
            if ambiguous.contains(&target) {
                continue;
            }
            let Some(rec) = source.read(*raw) else { continue };
            let mut owners = rec.subs.iter().filter(|s| s.sig == *b"QNAM");
            let Some(owner_sub) = owners.next() else { continue };
            let Some(source_owner) = form_key(&owner_sub.data, |raw| world.source_key(raw)) else { continue };
            if owners.next().is_some() {
                continue;
            }
            let source_owner_raw = u32_at(&owner_sub.data, 0);
            let target_owner = world.map_source(source_owner).unwrap_or(source_owner);
            let Some(owner) = self.quest_by_key.get(&target_owner).copied() else { continue };
            let Some(quest) = world.target_raw(target_owner).and_then(|raw| world.target_record(raw)) else { continue };
            let map_form = |raw| world.target_raw(world.map_source(world.source_key(raw))?);
            let groups = self.menu_groups_of(&rec, (source_owner_raw, owner), &forced_alias_references(world, &quest), map_form);
            if groups.is_empty() {
                continue;
            }
            if out.insert(target, groups).is_some() {
                out.remove(&target);
                ambiguous.insert(target);
            }
        }
        out
    }

    fn menu_groups_of(
        &self,
        source: &Rec,
        (source_owner, owner): (u32, u32),
        references: &FxHashMap<u32, u32>,
        map_form: impl Fn(u32) -> Option<u32>,
    ) -> Vec<(u32, Vec<Sub>)> {
        let Some(stages) = self.stages.get(&owner) else { return Vec::new() };
        let ranges = menu_ranges(source);
        let mut id_counts: FxHashMap<u32, usize> = FxHashMap::default();
        for range in &ranges {
            if let Some(id) = menu_id(&source.subs[range.clone()]) {
                *id_counts.entry(id).or_default() += 1;
            }
        }
        let mut groups = Vec::new();
        for range in ranges {
            let subs = &source.subs[range];
            let Some(item) = menu_id(subs).filter(|id| id_counts.get(id) == Some(&1)) else { continue };
            let steelheart_activation = source.form_id & OBJECT_ID == 0x002A_CF55 && source_owner & OBJECT_ID == 0x0015_D682 && item == 1;
            let mut has_quest_gate = false;
            let conditions: Option<Vec<Sub>> = subs
                .iter()
                .filter(|s| is_condition_field(&s.sig))
                .map(|s| {
                    let c = ctda(&s.data).filter(|c| {
                        s.sig == *b"CTDA" && c.type_flags & 0x1E == 0 && c.param2 == 0 && c.reference == 0 && c.param3 == -1 && c.run_on <= 1
                    })?;
                    has_quest_gate |= c.function != DIALOGUE_GET_AV;
                    let mut data = s.data.clone();
                    let lowered = match c.function {
                        GET_STAGE | GET_STAGE_DONE => lower_stage_condition(&mut data, owner, stages, &self.valid_quests),
                        // Steelheart's inactive option already checks that RS02 is stopped. Use its
                        // inverse for solo activation or the unsupported player check loses both stage gates.
                        GET_IS_ACTIVE_PLAYER
                            if steelheart_activation && c.run_on == 1 && c.param1 == 0 && c.type_flags == 0 && c.comparison_f32() == 1.0 =>
                        {
                            data = Ctda { function: GET_QUEST_RUNNING, param1: owner, run_on: 0, ..c }.encode();
                            true
                        }
                        DIALOGUE_GET_AV => {
                            let actor_values = self.typed.get(&GET_VALUE)?;
                            let param1 = map_form(c.param1).filter(|id| actor_values.contains(id))?;
                            data = Ctda { param1, ..c }.encode();
                            true
                        }
                        GET_IS_ALIAS_REF => references.get(&c.param1).is_some_and(|reference| {
                            data = Ctda { function: 136, param1: *reference, ..c }.encode();
                            true
                        }),
                        // GetQuestCompleted(own quest) shares menu items with the stage gates (P01B_Lying
                        // terminal: "completed OR GetStageDone(775)"); without it the whole item was skipped.
                        GET_QUEST_COMPLETED if c.param1 == source_owner => {
                            data = Ctda { param1: owner, ..c }.encode();
                            true
                        }
                        _ => false,
                    };
                    lowered.then_some(Sub { sig: s.sig, data })
                })
                .collect();
            if let Some(conditions) = conditions.filter(|_| has_quest_gate) {
                groups.push((item, conditions));
            }
        }
        groups
    }

    pub(super) fn scrub(&self, world: &World, rec: &mut Rec) -> bool {
        let context = self.context_for_record(world, rec);
        let mut changed = false;
        if self.lower {
            changed |= self.lower_stage_conditions(world, rec);
            changed |= self.restore_pack_conditions(world, rec);
            changed |= self.restore_menu_conditions(world, rec);
        }
        let quests = !self.valid_quests.is_empty();
        let mut repaired = false;
        changed |= drop_conditions(rec, |data| {
            let Some(mut c) = ctda(data) else { return false };
            let (bad_worldspace, fixed) = self.repair_worldspace(&mut c);
            if fixed {
                *data = c.encode();
                repaired = true;
            }
            bad_worldspace
                || (quests && QUEST_PARAMETER_1_FUNCTIONS.contains(&c.function) && !self.valid_quests.contains(&c.param1))
                || (quests && invalid_alias_ref(&c, context))
                || self.invalid_typed_param1(&c)
                || null_required_formlink(&c)
                || fo76_only_event_member(&c)
        });
        changed |= repaired;
        if !quests {
            return changed;
        }
        if self.lower && rec.sig == *b"QUST" {
            let local = rec.form_id & OBJECT_ID;
            let stage = match local {
                0x18C91A => Some(512),
                0x548B7A => Some(107),
                _ => None,
            };
            if let Some(stage) = stage
                && let Some(source) = world.source.as_ref().and_then(|s| s.read(local))
                && source.sig == rec.sig
            {
                changed |= self.restore_marker_gates(&source, rec, stage);
            }
        }
        if !matches!(context, AliasContext::Unknown) {
            changed |= self.drop_invalid_external_aliases(world, rec, context.known());
        }
        if let Some(ids) = context.known() {
            changed |= self.scrub_vmad_aliases(rec, ids);
        }
        changed | neutralize_pack_alias_targets(rec, context)
    }

    fn restore_marker_gates(&self, source: &Rec, target: &mut Rec, stage: u32) -> bool {
        let owner = target.form_id;
        let Some(stages) = self.stages.get(&owner) else { return false };
        if !stages.contains(&stage) || !stage_ids(source).contains(&stage) {
            return false;
        }
        let markers = |rec: &Rec| {
            let mut objective = None;
            let mut rows = Vec::new();
            for (i, sub) in rec.subs.iter().enumerate() {
                if sub.sig == *b"QOBJ" {
                    objective = sub.data.get(..2).map(|b| u16_at(b, 0));
                } else if sub.sig == *b"QSTA" {
                    rows.push((objective, u32_field(&sub.data), i + 1));
                }
            }
            rows
        };
        let from = markers(source);
        let to = markers(target);
        if from.len() != to.len() {
            return false;
        }
        let mut changed = false;
        for ((obj, alias, start), (dest, other, at)) in from.into_iter().zip(to).rev() {
            if obj.is_none() || alias.is_none() || obj != dest || alias != other {
                continue;
            }
            let mut rows: Vec<_> = source.subs[start..].iter().take_while(|s| is_condition_field(&s.sig)).cloned().collect();
            let count = target.subs[at..].iter().take_while(|s| is_condition_field(&s.sig)).count();
            if count == 0 || rows.len() != count + 1 {
                continue;
            }
            let mut missing = None;
            for (i, row) in rows.iter_mut().enumerate().filter(|(_, r)| r.sig == *b"CTDA") {
                if lower_stage_condition(&mut row.data, owner, stages, &self.valid_quests)
                    && ctda(&row.data).is_some_and(|c| c.function == GET_STAGE_DONE && c.param2 == stage && c.type_flags == 0)
                {
                    missing = Some(i);
                }
            }
            let Some(i) = missing else { continue };
            let gate = rows.remove(i);
            if rows == target.subs[at..at + count] {
                target.subs.insert(at + i, gate);
                changed = true;
            }
        }
        changed
    }

    fn lower_stage_conditions(&self, world: &World, rec: &mut Rec) -> bool {
        let Some(owner) = self.stage_owner(world, rec) else { return false };
        let Some(stages) = self.stages.get(&owner) else { return false };
        let mut changed = false;
        for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"CTDA") {
            changed |= lower_stage_condition(&mut sub.data, owner, stages, &self.valid_quests);
        }
        changed
    }

    fn restore_pack_conditions(&self, world: &World, rec: &mut Rec) -> bool {
        let Some((owner, groups)) = self.pack_groups.get(&world.target_key(rec.form_id)) else { return false };
        if self.pack_owner(rec, |raw| world.target_key(raw)) != Some(*owner) {
            return false;
        }
        let mut changed = false;
        for group in groups {
            let at = match (group.previous, group.next) {
                (Some(previous), Some(next)) => match (unique_position(rec, previous), unique_position(rec, next)) {
                    (Some(p), Some(n)) if n == p + 1 => n,
                    _ => continue,
                },
                (None, Some(next)) if unique_position(rec, next) == Some(0) => 0,
                (Some(previous), None) if unique_position(rec, previous).is_some_and(|p| p + 1 == rec.subs.len()) => rec.subs.len(),
                _ => continue,
            };
            let rows = group.conditions.iter().map(|data| Sub { sig: *b"CTDA", data: data.clone() });
            rec.subs.splice(at..at, rows);
            changed = true;
        }
        if changed && rec.has(b"CITC") {
            sync_condition_counts(rec);
        }
        changed
    }

    fn restore_menu_conditions(&self, world: &World, rec: &mut Rec) -> bool {
        if rec.sig != *b"TERM" {
            return false;
        }
        let Some(groups) = self.menu_groups.get(&world.target_key(rec.form_id)) else { return false };
        let mut changed = false;
        for (item, conditions) in groups {
            changed |= replace_menu_conditions(rec, *item, conditions);
        }
        changed
    }

    /// `(drop, repaired)` for a GetInWorldspace whose WRLD does not resolve; one that moved into the output
    /// keeps its object id and takes the output's master byte.
    fn repair_worldspace(&self, c: &mut Ctda) -> (bool, bool) {
        if c.function != GET_IN_WORLDSPACE || self.worldspaces.contains(&c.param1) {
            return (false, false);
        }
        match self.output_worldspace.get(&(c.param1 & OBJECT_ID)) {
            Some(output) => {
                c.param1 = *output;
                (false, true)
            }
            None => (true, false),
        }
    }

    fn invalid_typed_param1(&self, c: &Ctda) -> bool {
        let Some(ids) = self.typed.get(&c.function) else { return false };
        // The engine's own actor values have no record to list.
        if c.function == GET_VALUE && fo4_hardcoded_actor_value(c.param1, true).is_some() {
            return false;
        }
        c.param1 == 0 || (!ids.is_empty() && !ids.contains(&c.param1))
    }

    fn drop_invalid_external_aliases(&self, world: &World, rec: &mut Rec, current: Option<&FxHashSet<u32>>) -> bool {
        if rec.sig != *b"QUST" {
            return false;
        }
        let missing = |data: &[u8], ids: Option<&FxHashSet<u32>>| {
            let alias = u32_field(data).filter(|a| (*a as i32) >= 0);
            alias.is_none_or(|a| ids.is_none_or(|ids| !ids.contains(&a)))
        };
        let old = std::mem::take(&mut rec.subs);
        let mut changed = false;
        let mut iter = old.into_iter().peekable();
        while let Some(sub) = iter.next() {
            if sub.sig == *b"ALEQ" && iter.peek().is_some_and(|next| next.sig == *b"ALEA") {
                let alea = iter.next().unwrap();
                let quest = form_key(&sub.data, |raw| world.target_key(raw)).and_then(|fk| encode(world, fk));
                let external = quest.map_or(AliasContext::None, |q| self.context_for_quest(q));
                if !matches!(external, AliasContext::Unknown) && missing(&alea.data, external.known().or(current)) {
                    changed = true;
                    continue;
                }
                rec.subs.push(sub);
                rec.subs.push(alea);
                continue;
            }
            if sub.sig == *b"ALEA" && missing(&sub.data, current) {
                changed = true;
                continue;
            }
            rec.subs.push(sub);
        }
        changed
    }

    fn scrub_vmad_aliases(&self, rec: &mut Rec, owner_aliases: &FxHashSet<u32>) -> bool {
        let sig = rec.sig;
        let mut changed = false;
        for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"VMAD") {
            changed |= edit_vmad(&mut sub.data, sig, |vmad| {
                let mut scripts: Vec<&mut Script> = vmad.scripts.iter_mut().collect();
                let mut objects: Vec<&mut Object> = Vec::new();
                if let Tail::Fragments(fragments) = &mut vmad.tail {
                    match fragments {
                        Fragments::InfoPack(block) | Fragments::Scen { base: block, .. } if matches!(&sig, b"INFO" | b"PACK" | b"SCEN") => {
                            scripts.push(&mut block.script)
                        }
                        Fragments::Quest(block) if sig == *b"QUST" => {
                            scripts.push(&mut block.script);
                            for alias in &mut block.aliases {
                                objects.push(&mut alias.object);
                                scripts.extend(alias.scripts.iter_mut());
                            }
                        }
                        _ => {}
                    }
                }
                for script in scripts {
                    for property in &mut script.properties {
                        objects.extend(property.value.objects_mut());
                    }
                }
                let mut changed = false;
                for object in objects {
                    if object.alias == -1 {
                        continue;
                    }
                    let ids = match self.context_for_quest(object.form_id) {
                        AliasContext::Known { target, .. } => target,
                        AliasContext::Unknown => continue,
                        AliasContext::None => owner_aliases,
                    };
                    if !ids.contains(&(object.alias as u16 as u32)) {
                        object.alias = -1;
                        changed = true;
                    }
                }
                changed
            });
        }
        changed
    }
}

/// Exact FO76 stage gate -> FO4 layout: `GetStageDone(stage)` -> `GetStageDone(owner, stage)`, `GetStage() ==
/// stage` -> `GetStage(owner) == stage`, run on the subject.
fn lower_stage_condition(data: &mut Vec<u8>, owner: u32, stages: &FxHashSet<u32>, valid_quests: &FxHashSet<u32>) -> bool {
    let Some(mut c) = ctda(data).filter(|c| c.operator() <= 5) else { return false };
    match c.function {
        GET_STAGE_DONE if !c.uses_global() && c.param2 == 0 && !valid_quests.contains(&c.param1) && stages.contains(&c.param1) => {
            c.param2 = c.param1;
        }
        GET_STAGE if c.param1 == 0 && c.param2 == 0 && !c.uses_global() => {
            let stage = c.comparison_f32();
            if !(stage.is_finite() && (0.0..=u16::MAX as f32).contains(&stage) && stage.fract() == 0.0 && stages.contains(&(stage as u32))) {
                return false;
            }
        }
        _ => return false,
    }
    c.param1 = owner;
    c.run_on = 0;
    c.reference = 0;
    c.param3 = -1;
    *data = c.encode();
    true
}

fn invalid_alias_ref(c: &Ctda, context: AliasContext<'_>) -> bool {
    if c.function == GET_IS_ALIAS_REF {
        return c.param1 >> 16 == FO76_PROCEDURAL_PREFIX || context.lacks(c.param1);
    }
    c.run_on == RUN_ON_QUEST_ALIAS && context.lacks(c.param3 as u32)
}

fn null_required_formlink(c: &Ctda) -> bool {
    c.function == GET_EVENT_DATA && c.param2 == 0 && matches!(c.param1 & 0xFFFF, 0 | 1 | 3)
}

/// GetEventData on FO76's global member (`G1`, LCPG's changed GLOB): no FO4 Story Manager event carries
/// one, so the row can never match and xEdit rejects its GLOB Parameter #2.
fn fo76_only_event_member(c: &Ctda) -> bool {
    c.function == GET_EVENT_DATA && (c.param1 >> 16) & 0xFF == u32::from(b'G')
}

#[cfg(test)]
mod menu_condition_tests {
    use super::*;

    const SOURCE_QUEST: u32 = 0x0047_8DD3;
    const TARGET_QUEST: u32 = 0x0547_8DD3;

    fn row(type_flags: u8, comparison: f32, function: u16, param1: u32, param2: u32, run_on: u32) -> Sub {
        let c = Ctda {
            type_flags,
            unused: [0; 3],
            comparison: comparison.to_bits(),
            function,
            unused2: [0; 2],
            param1,
            param2,
            run_on,
            reference: 0,
            param3: -1,
            size: 32,
        };
        Sub { sig: *b"CTDA", data: c.encode() }
    }

    fn sub(sig: &[u8; 4], data: &[u8]) -> Sub {
        Sub { sig: *sig, data: data.to_vec() }
    }

    fn term(subs: Vec<Sub>) -> Rec {
        Rec { sig: *b"TERM", form_id: 0x0047_7F9D, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn index() -> QuestConditions {
        QuestConditions {
            valid_quests: [TARGET_QUEST].into_iter().collect(),
            lower: true,
            target_aliases: FxHashMap::default(),
            source_aliases: FxHashMap::default(),
            stages: [(TARGET_QUEST, [500, 625, 775, 800].into_iter().collect())].into_iter().collect(),
            quest_by_key: FxHashMap::default(),
            info_owner: FxHashMap::default(),
            typed: FxHashMap::default(),
            worldspaces: FxHashSet::default(),
            output_worldspace: FxHashMap::default(),
            pack_groups: FxHashMap::default(),
            menu_groups: FxHashMap::default(),
        }
    }

    #[test]
    fn marker_gates_require_the_declared_stage_and_the_same_surviving_conditions() {
        let mut index = index();
        index.stages.get_mut(&TARGET_QUEST).unwrap().extend([100, 107, 110, 512]);
        let marker = |alias: u32| sub(b"QSTA", &alias.to_le_bytes());
        let gate = |done, stage| row(0, done, GET_STAGE_DONE, stage, 0, 0);
        let lowered = |done, stage| row(0, done, GET_STAGE_DONE, TARGET_QUEST, stage, 0);
        let alias_gate = row(0, 0.0, 360, 1, 0, RUN_ON_QUEST_ALIAS);
        let mut source = term(vec![
            sub(b"INDX", &107u16.to_le_bytes()), sub(b"INDX", &512u16.to_le_bytes()),
            sub(b"QOBJ", &100u16.to_le_bytes()),
            marker(83), gate(1.0, 100), gate(0.0, 107),
            marker(83), alias_gate.clone(), gate(1.0, 107), gate(0.0, 110),
            sub(b"QOBJ", &500u16.to_le_bytes()), marker(17), gate(1.0, 500), gate(0.0, 512),
        ]);
        source.sig = *b"QUST";
        let mut target = source.clone();
        target.form_id = TARGET_QUEST;
        target.subs = vec![
            sub(b"QOBJ", &100u16.to_le_bytes()),
            marker(83), lowered(1.0, 100),
            marker(83), alias_gate.clone(), lowered(0.0, 110),
            sub(b"QOBJ", &500u16.to_le_bytes()), marker(17), lowered(1.0, 500),
        ];
        let mut changed = target.clone();
        changed.subs[4] = row(0, 1.0, 360, 1, 0, RUN_ON_QUEST_ALIAS);
        assert!(index.restore_marker_gates(&source, &mut target, 107));
        assert!(index.restore_marker_gates(&source, &mut target, 512));
        assert_eq!(target.subs[3], lowered(0.0, 107));
        assert_eq!(target.subs[6], lowered(1.0, 107));
        assert_eq!(target.subs.last(), Some(&lowered(0.0, 512)));
        assert!(!index.restore_marker_gates(&source, &mut target, 107));
        assert!(index.restore_marker_gates(&source, &mut changed, 107));
        assert_eq!(changed.subs.len(), 10);
        index.stages.get_mut(&TARGET_QUEST).unwrap().remove(&512);
        assert!(!index.restore_marker_gates(&source, &mut changed, 512));
    }

    #[test]
    fn rs03_analyze_items_keep_opposite_stage_checks_beside_the_completion_value() {
        let source_av = 0x003D_A99F;
        let target_av = 0x053D_A99F;
        let source = term(vec![
            sub(b"ITXT", b"Analyze\0"),
            sub(b"ITID", &2u16.to_le_bytes()),
            row(0, 0.0, 506, source_av, 0, 1),
            row(0, 1.0, GET_STAGE_DONE, 500, 0, 0),
            sub(b"ITXT", b"Analyze\0"),
            sub(b"ITID", &3u16.to_le_bytes()),
            row(0, 0.0, 506, source_av, 0, 1),
            row(0, 0.0, GET_STAGE_DONE, 500, 0, 0),
            sub(b"ITXT", b"Analyze\0"),
            sub(b"ITID", &5u16.to_le_bytes()),
            row(0, 1.0, 506, source_av, 0, 1),
        ]);
        let mut index = index();
        index.typed.insert(GET_VALUE, [target_av].into_iter().collect());
        let owner = (SOURCE_QUEST, TARGET_QUEST);
        let map_form = |raw| (raw == source_av).then_some(target_av);
        let groups = index.menu_groups_of(&source, owner, &FxHashMap::default(), map_form);
        let expected = |done| vec![row(0, 0.0, 506, target_av, 0, 1), row(0, done, GET_STAGE_DONE, TARGET_QUEST, 500, 0)];
        assert_eq!(groups, vec![(2, expected(1.0)), (3, expected(0.0))]);
        assert!(index.menu_groups_of(&source, owner, &FxHashMap::default(), |_| Some(TARGET_QUEST)).is_empty());
        assert!(index.menu_groups_of(&source, owner, &FxHashMap::default(), |_| None).is_empty());
    }

    #[test]
    fn an_actor_value_of_the_engine_is_valid_without_a_record() {
        let mut index = index();
        index.typed.insert(GET_VALUE, [0x0800_1000].into_iter().collect());
        let invalid = |value| index.invalid_typed_param1(&ctda(&row(0, 0.0, GET_VALUE, value, 0, 0).data).unwrap());
        assert_eq!([0x336, 0x0800_1000, 0x2F5, 0x0800_1001, 0].map(invalid), [false, false, true, true, true]);
    }

    #[test]
    fn quest_completed_rows_travel_with_the_stage_gates_they_share_an_item_with() {
        let source = term(vec![
            sub(b"ITXT", b"Locked\0"),
            sub(b"ITID", &1u16.to_le_bytes()),
            row(0x00, 0.0, GET_QUEST_COMPLETED, SOURCE_QUEST, 0, 1),
            row(0x20, 1.0, GET_STAGE_DONE, 775, 0, 0),
            sub(b"ITXT", b"Unlocked\0"),
            sub(b"ITID", &3u16.to_le_bytes()),
            row(0x01, 1.0, GET_QUEST_COMPLETED, SOURCE_QUEST, 0, 1),
            row(0x01, 1.0, GET_STAGE_DONE, 775, 0, 0),
        ]);
        let groups = index().menu_groups_of(&source, (SOURCE_QUEST, TARGET_QUEST), &FxHashMap::default(), |_| None);
        let expected_unlocked =
            vec![row(0x01, 1.0, GET_QUEST_COMPLETED, TARGET_QUEST, 0, 1), row(0x01, 1.0, GET_STAGE_DONE, TARGET_QUEST, 775, 0)];
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[1], (3, expected_unlocked.clone()));

        let mut target = term(vec![
            sub(b"ITXT", b"Unlocked\0"),
            sub(b"ITID", &3u16.to_le_bytes()),
            sub(b"TNAM", &0x0540_3152u32.to_le_bytes()),
            row(0x01, 1.0, GET_QUEST_COMPLETED, TARGET_QUEST, 0, 1),
        ]);
        assert!(replace_menu_conditions(&mut target, 3, &expected_unlocked));
        assert_eq!(target.subs[3..], expected_unlocked[..]);
        assert_eq!(target.subs[2].sig, *b"TNAM");
        assert!(!replace_menu_conditions(&mut target, 3, &expected_unlocked));
    }
}

/// Drops each CTDA/CTDT `drop` matches with its trailing CIS1/CIS2 and recounts CITC (a stale count makes FO4
/// read phantom conditions).
fn drop_conditions(rec: &mut Rec, mut drop: impl FnMut(&mut Vec<u8>) -> bool) -> bool {
    let before = rec.subs.len();
    let mut dropping = false;
    rec.subs.retain_mut(|sub| match &sub.sig {
        b"CTDA" | b"CTDT" => {
            dropping = drop(&mut sub.data);
            !dropping
        }
        b"CIS1" | b"CIS2" => !dropping,
        _ => {
            dropping = false;
            true
        }
    });
    let dropped = rec.subs.len() < before;
    if dropped {
        sync_condition_counts(rec);
    }
    dropped
}

// PACK target (PTDA) and location (PLDT/PLVD) unions can select a quest alias of the owning quest.
// One the owning quest provably lacks becomes the benign non-alias selector (Self / Near Package Start).
fn neutralize_pack_alias_targets(rec: &mut Rec, context: AliasContext<'_>) -> bool {
    if rec.sig != *b"PACK" {
        return false;
    }
    let mut changed = false;
    for sub in &mut rec.subs {
        let (alias_types, replacement): (&[i32], i32) = match &sub.sig {
            b"PLDT" | b"PLVD" => (&[8, 9, 14], 2),
            b"PTDA" => (&[4], 6),
            _ => continue,
        };
        if sub.data.len() < 8 || !alias_types.contains(&(u32_at(&sub.data, 0) as i32)) || !context.lacks(u32_at(&sub.data, 4)) {
            continue;
        }
        sub.data[0..4].copy_from_slice(&replacement.to_le_bytes());
        sub.data[4..8].copy_from_slice(&0u32.to_le_bytes());
        changed = true;
    }
    changed
}

fn info_owners(world: &World) -> FxHashMap<u32, u32> {
    let target = &world.target;
    let mut topic_quests = FxHashMap::default();
    for raw in target.form_ids(b"DIAL") {
        if let Some(quest) = target.read(*raw).and_then(|rec| rec.first(b"QNAM").and_then(u32_field)).filter(|q| *q != 0) {
            topic_quests.insert(raw & OBJECT_ID, quest);
        }
    }
    target
        .form_ids(b"INFO")
        .iter()
        .filter_map(|raw| {
            let group = target.group_path(*raw).last().filter(|g| g.kind == TOPIC_CHILDREN)?;
            Some((raw & OBJECT_ID, *topic_quests.get(&(u32::from_le_bytes(group.label) & OBJECT_ID))?))
        })
        .collect()
}

fn menu_ranges(rec: &Rec) -> Vec<std::ops::Range<usize>> {
    let starts: Vec<usize> = rec.subs.iter().enumerate().filter(|(_, s)| s.sig == *b"ITXT").map(|(i, _)| i).collect();
    starts.iter().enumerate().map(|(i, start)| *start..starts.get(i + 1).copied().unwrap_or(rec.subs.len())).collect()
}

/// Gives menu item `item` exactly `conditions`. The group is the item's whole source condition set lowered,
/// so it replaces whatever part of it the translation kept (a surviving GetQuestCompleted beside lost stage
/// gates inverts the item).
fn replace_menu_conditions(rec: &mut Rec, item: u32, conditions: &[Sub]) -> bool {
    let ranges: Vec<_> = menu_ranges(rec).into_iter().filter(|r| menu_id(&rec.subs[r.clone()]) == Some(item)).collect();
    let [range] = ranges.as_slice() else { return false };
    let restored: Vec<Sub> =
        rec.subs[range.clone()].iter().filter(|s| !is_condition_field(&s.sig)).cloned().chain(conditions.iter().cloned()).collect();
    if rec.subs[range.clone()] == restored[..] {
        return false;
    }
    rec.subs.splice(range.clone(), restored);
    true
}

fn menu_id(subs: &[Sub]) -> Option<u32> {
    let mut ids = subs.iter().filter(|s| s.sig == *b"ITID");
    let id = ids.next()?;
    if ids.next().is_some() {
        return None;
    }
    (id.data.len() >= 2).then(|| u16_at(&id.data, 0) as u32)
}

fn forced_alias_references(world: &World, quest: &Rec) -> FxHashMap<u32, u32> {
    let mut out = FxHashMap::default();
    let mut alias = None;
    for sub in &quest.subs {
        match &sub.sig {
            b"ALST" => alias = u32_field(&sub.data),
            b"ALLS" | b"ALCS" | b"ALED" => alias = None,
            b"ALFR" => {
                if let (Some(alias), Some(reference)) =
                    (alias, form_key(&sub.data, |raw| world.target_key(raw)).and_then(|fk| encode(world, fk)))
                {
                    out.insert(alias, reference);
                }
            }
            _ => {}
        }
    }
    out
}
