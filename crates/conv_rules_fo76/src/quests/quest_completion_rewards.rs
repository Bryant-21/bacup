//! Attaches `B21:QuestRewards` to converted quests whose FO76 stages pay local rewards through `GMRW` (stage
//! XP outside the completing stage, caps, items), and `B21:CurrencyQuestRewards` for scrip, bullion and
//! treasury-note payouts. FO76 hands quest rewards out server-side from `QRWD` -> `GMRW` rows; FO4 has no
//! equivalent, so the reward scripts pay them when the stage is set. Per `ITME`-separated reward group:
//! condition-free rows pay always; rows gated on the player's actor values or globals carry their conditions
//! for the script; gates only the engine can read become a gated item of the stage, which the script answers;
//! teammate rows (`GetIsActivePlayer == 0`) and gates FO4 lacks are skipped.
//! Completion XP stays on `XNAM` (`repair_quest_completion_xp`).

use conv_core::error::ConversionError;
mod condition_forms;
mod currencies;

use conv_codecs::ctda::Ctda;
use conv_codecs::vmad::{Property, Value, Vmad};
use conv_codecs::{Codec, Game};
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use super::rewards::{Attach, attach_script, complete_flag, form_field, object, objects, property, quests_with_source, raw_form, raw_form_at0, script, stage_index};

pub const FACTORY: RuleFactory = RuleFactory { name: "repair_quest_completion_rewards", build };

const REWARD_SCRIPT: &str = "B21:QuestRewards";
const FO76_CAPS: u32 = 0x00000F;
const FO76_BOOK_IS_RECIPE_FLAG: u8 = 0x20;
const MAX_REWARD_LIST_DEPTH: usize = 32;
const LEVELED_USE_ALL: u8 = 0x04;
const GET_IS_ACTIVE_PLAYER: u16 = 837;
const GET_VALUE: u16 = 14;
const GET_GLOBAL_VALUE: u16 = 74;
const CONDITION_FLAG_MASK: u8 = 0x1F;
const STAGE_ITEM: i32 = 3;

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let source_game = run.source_game;
    Ok((source_game == "fo76").then(|| Box::new(Rules { target_fo4: run.target_game == "fo4" }) as Box<dyn RuleSet>))
}

struct Rules {
    target_fo4: bool,
}

#[derive(Clone)]
struct SourcePayload {
    stage: i32,
    completes_quest: bool,
    xp_global: Option<FormKey>,
    caps_item: Option<FormKey>,
    caps_amount: Option<FormKey>,
    items: Vec<(FormKey, i32)>,
    conditions: Vec<RewardCondition>,
    stage_item: Vec<Sub>,
}

impl SourcePayload {
    fn new(stage: i32, completes_quest: bool, conditions: Vec<RewardCondition>) -> Self {
        Self { stage, completes_quest, xp_global: None, caps_item: None, caps_amount: None, items: Vec::new(), conditions, stage_item: Vec::new() }
    }
}

#[derive(Default)]
struct TargetPayload {
    xp: Vec<(i32, FormKey)>,
    caps_item: Option<FormKey>,
    caps: Vec<(i32, FormKey)>,
    items: Vec<(i32, FormKey, i32)>,
    xp_sets: Vec<i32>,
    caps_sets: Vec<i32>,
    item_sets: Vec<i32>,
    condition_sets: Vec<Vec<RewardCondition>>,
}

/// One CTDA the reward script evaluates against the player; `kind` is the script's `ConditionKinds` code (1
/// actor value, 2 global, 3 the stage item that ran).
#[derive(Clone, Copy, PartialEq, Eq)]
struct RewardCondition {
    kind: i32,
    form: FormKey,
    operator: u8,
    comparison_bits: u32,
}

#[derive(Clone, PartialEq, Eq)]
enum Gate {
    Unconditional,
    Teammates,
    Conditions(Vec<RewardCondition>),
    StageItem(Vec<Sub>),
    Unsupported,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Disposition {
    Grantable,
    Recipe,
    Unresolved,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let mut changed = Vec::new();
        let mut disposition_cache = FxHashMap::default();
        let warn = |report: &mut Report, raw: u32, reason: &str| report.warn(FACTORY.name, format!("repair_quest_completion_rewards:{:06X}:{reason}", raw & 0x00FF_FFFF));
        for (raw, source_fk) in quests_with_source(world) {
            let Some(source) = world.source_record(source_fk) else {
                warn(&mut report, raw, "source_quest_read");
                continue;
            };
            let stages = reward_stages(world, &source);
            if stages.is_empty() {
                continue;
            }
            let Some(mut target) = world.target_record(raw) else { continue };
            let mut record_changed = false;
            let currency = match currencies::repair(world, &source, &mut target) {
                Ok(repair) => {
                    record_changed |= repair.changed;
                    repair
                }
                Err(reason) => {
                    warn(&mut report, raw, &reason.to_string());
                    currencies::CurrencyRepair::default()
                }
            };

            let mut payloads = Vec::new();
            let mut seen = FxHashSet::default();
            let mut unreadable = false;
            for (stage, completes, rewards) in stages {
                for reward in rewards {
                    if !seen.insert((stage, reward)) {
                        continue;
                    }
                    match world.source_record(reward) {
                        Some(rec) => payloads.extend(group_payloads(world, &rec, stage, completes, target.form_id).into_iter().flatten()),
                        None => unreadable = true,
                    }
                }
            }
            if unreadable {
                warn(&mut report, raw, "reward_payload_unreadable");
            }
            for payload in &mut payloads {
                payload.items.retain(|(item, _)| !currency.consumed.contains(&(payload.stage, *item)));
                if self.target_fo4 {
                    defer_grave_journal(source_fk, world.name(source_fk), payload);
                }
            }
            for payload in &mut payloads {
                stand_up_power_armor(world, &mut payload.items);
            }
            let mut unresolved_items = 0;
            for payload in &mut payloads {
                payload.items.retain(|(item, _)| {
                    let disposition = classify(world, *item, &mut disposition_cache, &mut FxHashSet::default(), 0);
                    unresolved_items += usize::from(disposition == Disposition::Unresolved);
                    disposition != Disposition::Unresolved
                });
            }
            if unresolved_items > 0 {
                warn(&mut report, raw, "reward_item_type_unresolved");
            }
            payloads.retain(|p| (!p.completes_quest && p.xp_global.is_some()) || (p.caps_item.is_some() && p.caps_amount.is_some()) || !p.items.is_empty());
            let already_attached = target.first(b"VMAD").and_then(|v| Vmad::parse(v, (Game::Fo4, *b"QUST"))).is_some_and(|v| v.scripts.iter().any(|s| s.name == REWARD_SCRIPT.as_bytes()));
            if !payloads.is_empty() && !already_attached {
                let gated: Vec<_> = payloads.iter().filter(|p| !p.stage_item.is_empty()).map(|p| (p.stage, p.stage_item.clone())).collect();
                let mut edited = target.clone();
                match currencies::append_items(&mut edited, &gated) {
                    Ok(indices) => {
                        for (payload, index) in payloads.iter_mut().filter(|p| !p.stage_item.is_empty()).zip(indices) {
                            payload.conditions = vec![RewardCondition { kind: STAGE_ITEM, form: source_fk, operator: 0, comparison_bits: (index as f32).to_bits() }];
                        }
                    }
                    Err(reason) => {
                        warn(&mut report, raw, &reason.to_string());
                        payloads.retain(|p| p.stage_item.is_empty());
                        edited = target.clone();
                    }
                }
                let target_payload = map_payloads(world, payloads);
                if target_payload.xp.is_empty() && target_payload.caps.is_empty() && target_payload.items.is_empty() {
                    warn(&mut report, raw, "reward_payload_unmapped");
                } else if let Some(properties) = script_properties(world, &target_payload) {
                    let reward_script = script(REWARD_SCRIPT, properties);
                    let mut vmads = edited.subs.iter_mut().filter(|s| s.sig == *b"VMAD");
                    let outcome = match (vmads.next(), vmads.next()) {
                        (Some(vmad), None) => Some(attach_script(&mut vmad.data, &reward_script)),
                        (Some(_), Some(_)) => Some(Attach::Conflict("multiple_vmad_subrecords")),
                        (None, _) => None,
                    };
                    if outcome == Some(Attach::Changed) {
                        record_changed = true;
                        target = edited;
                    }
                    match outcome {
                        Some(Attach::Changed | Attach::AlreadyPresent) => {}
                        Some(Attach::Conflict(reason)) => warn(&mut report, raw, reason),
                        None => warn(&mut report, raw, "quest_vmad_missing"),
                    }
                } else {
                    warn(&mut report, raw, "reward_vmad_encode_failed");
                }
            }
            if record_changed {
                changed.push(target);
            }
        }
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

fn reward_stages(world: &World, quest: &Rec) -> Vec<(i32, bool, Vec<FormKey>)> {
    let mut stage = None;
    let mut completes = false;
    let mut stages: Vec<(i32, bool, Vec<FormKey>)> = Vec::new();
    for sub in &quest.subs {
        match &sub.sig {
            b"INDX" => (stage, completes) = (stage_index(&sub.data), false),
            b"QSDT" if stage.is_some() => completes = complete_flag(&sub.data),
            b"QRWD" => {
                let (Some(stage), Some(reward)) = (stage, form_field(world, &sub.data)) else { continue };
                match stages.iter_mut().find(|s| s.0 == stage) {
                    Some(existing) => {
                        existing.1 |= completes;
                        if !existing.2.contains(&reward) {
                            existing.2.push(reward);
                        }
                    }
                    None => stages.push((stage, completes, vec![reward])),
                }
            }
            _ => {}
        }
    }
    stages
}

fn is_reward_group_field(sig: &[u8; 4]) -> bool {
    matches!(
        sig,
        b"CTRG" | b"NAM7" | b"XPCT" | b"NAM8" | b"QRCO" | b"NAM9" | b"QRLI" | b"QRCX" | b"ESRE" | b"QRLR" | b"QRRI" | b"QSRD" | b"CENT" | b"CTDA" | b"CIS1" | b"CIS2" | b"DNAM"
    )
}

fn group_conditions<'a>(group: &[&'a Sub]) -> Vec<&'a Sub> {
    group.iter().copied().filter(|s| matches!(&s.sig, b"CTDA" | b"CIS1" | b"CIS2")).collect()
}

fn group_payloads(world: &World, rec: &Rec, stage: i32, completes: bool, owner: u32) -> Option<Vec<SourcePayload>> {
    if rec.sig != *b"GMRW" {
        return None;
    }
    let groups: Vec<Vec<&Sub>> = rec
        .subs
        .split(|s| s.sig == *b"ITME")
        .map(|g| g.iter().filter(|s| is_reward_group_field(&s.sig)).collect::<Vec<_>>())
        .filter(|g| !g.is_empty())
        .collect();
    let first_conditions = group_conditions(groups.first()?);
    let first_gate = match gate(world, &first_conditions, owner) {
        Gate::Unsupported => Gate::Unconditional,
        gate => gate,
    };
    let mut unconditional = SourcePayload::new(stage, completes, Vec::new());
    let mut conditional = Vec::new();
    for (index, group) in groups.iter().enumerate() {
        let conditions = group_conditions(group);
        let gate = if index == 0 || conditions == first_conditions { first_gate.clone() } else { gate(world, &conditions, owner) };
        let payload = match gate {
            Gate::Unconditional => &mut unconditional,
            Gate::Conditions(conditions) => {
                conditional.push(SourcePayload::new(stage, completes, conditions));
                conditional.last_mut().expect("just pushed")
            }
            Gate::StageItem(conditions) => {
                conditional.push(SourcePayload { stage_item: conditions, ..SourcePayload::new(stage, completes, Vec::new()) });
                conditional.last_mut().expect("just pushed")
            }
            Gate::Teammates | Gate::Unsupported => continue,
        };
        add_group(world, payload, group);
    }
    let mut payloads = vec![unconditional];
    payloads.extend(conditional);
    for payload in &mut payloads {
        if payload.caps_item.is_none() {
            payload.caps_amount = None;
        }
    }
    Some(payloads)
}

// FO4 drops the nested page-count conditions from 8F2AFD. The Disturbed Grave
// stage fragment delivers the next readable page to the active MQ02 alias.
fn defer_grave_journal(quest: FormKey, plugin: &str, payload: &mut SourcePayload) {
    if quest.local == 0x8F1665 && payload.stage == 400 && !payload.completes_quest && payload.conditions.is_empty() && plugin.eq_ignore_ascii_case("SeventySix.esm") {
        let journal = FormKey { plugin: quest.plugin, local: 0x8F2AFD };
        payload.items.retain(|row| *row != (journal, 1));
    }
}

fn is_caps(world: &World, form: FormKey) -> bool {
    form.local == FO76_CAPS && world.source.as_ref().is_some_and(|s| world.name(form) == s.name)
}

fn add_group(world: &World, payload: &mut SourcePayload, group: &[&Sub]) {
    let mut currency = None;
    let mut amount = None;
    for sub in group {
        match &sub.sig {
            b"NAM7" => payload.xp_global = form_field(world, &sub.data),
            b"QRCO" => currency = form_field(world, &sub.data),
            b"NAM8" => amount = form_field(world, &sub.data),
            b"QSRD" => payload.items.extend(reward_items(world, &sub.data)),
            _ => {}
        }
    }
    if currency.is_some_and(|c| is_caps(world, c))
        && let Some(amount) = amount
    {
        payload.caps_item = currency;
        payload.caps_amount = Some(amount);
    }
}

pub(super) fn reward_items(world: &World, data: &[u8]) -> Vec<(FormKey, i32)> {
    data.chunks_exact(8)
        .filter_map(|row| {
            let count = i32::try_from(u32::from_le_bytes(row[4..8].try_into().unwrap())).ok().filter(|c| *c > 0)?;
            Some((raw_form(world, u32::from_le_bytes(row[..4].try_into().unwrap()))?, count))
        })
        .collect()
}

// FO76 marks the teammate rows with GetIsActivePlayer == 0 and gates quest choices and event tiers on the
// player's actor values and globals.
fn gate(world: &World, conditions: &[&Sub], owner: u32) -> Gate {
    let mut gates = Vec::new();
    let mut supported = true;
    for sub in conditions {
        match parse_condition(world, sub) {
            Some(Ok(true)) => {}
            Some(Ok(false)) => return Gate::Teammates,
            Some(Err(condition)) => gates.push(condition),
            None => supported = false,
        }
    }
    if !supported {
        let mapped = conditions.iter().map(|sub| currencies::mapped_condition(world, sub, owner)).collect::<Result<_, _>>();
        mapped.map_or(Gate::Unsupported, Gate::StageItem)
    } else if gates.is_empty() {
        Gate::Unconditional
    } else {
        Gate::Conditions(gates)
    }
}

fn parse_condition(world: &World, sub: &Sub) -> Option<Result<bool, RewardCondition>> {
    if sub.sig != *b"CTDA" {
        return None;
    }
    let ctda = Ctda::parse(&sub.data, Game::Fo76)?;
    let operator = ctda.operator();
    if ctda.type_flags & CONDITION_FLAG_MASK != 0 || operator > 5 || ctda.run_on != 0 {
        return None;
    }
    let comparison = ctda.comparison_f32();
    let kind = match ctda.function {
        GET_IS_ACTIVE_PLAYER => {
            return match operator {
                0 if comparison == 1.0 => Some(Ok(true)),
                0 if comparison == 0.0 => Some(Ok(false)),
                _ => None,
            };
        }
        GET_VALUE => 1,
        GET_GLOBAL_VALUE => 2,
        _ => return None,
    };
    Some(Err(RewardCondition { kind, form: raw_form(world, ctda.param1)?, operator, comparison_bits: ctda.comparison }))
}

fn classify(world: &World, form: FormKey, cache: &mut FxHashMap<FormKey, Disposition>, visiting: &mut FxHashSet<FormKey>, depth: usize) -> Disposition {
    if let Some(disposition) = cache.get(&form) {
        return *disposition;
    }
    if depth > MAX_REWARD_LIST_DEPTH || !visiting.insert(form) {
        return Disposition::Unresolved;
    }
    let disposition = match world.source_record(form) {
        None => Disposition::Unresolved,
        Some(rec) if rec.sig == *b"BOOK" => match rec.subs.iter().filter(|s| s.sig == *b"DNAM").find_map(|s| s.data.first()) {
            Some(flags) if flags & FO76_BOOK_IS_RECIPE_FLAG != 0 => Disposition::Recipe,
            Some(_) => Disposition::Grantable,
            None => Disposition::Unresolved,
        },
        Some(rec) if rec.sig == *b"LVLI" => match leveled_members(world, &rec) {
            Some(members) if !members.is_empty() => {
                let (mut grantable, mut recipe) = (false, false);
                for member in members {
                    match classify(world, member, cache, visiting, depth + 1) {
                        Disposition::Grantable => grantable = true,
                        Disposition::Recipe => recipe = true,
                        Disposition::Unresolved => {}
                    }
                }
                if grantable {
                    Disposition::Grantable
                } else if recipe {
                    Disposition::Recipe
                } else {
                    Disposition::Unresolved
                }
            }
            _ => Disposition::Unresolved,
        },
        Some(_) => Disposition::Grantable,
    };
    visiting.remove(&form);
    if disposition != Disposition::Unresolved {
        cache.insert(form, disposition);
    }
    disposition
}

/// FO4 has no chassis item. Each chassis, given by itself or in a list that gives everything, becomes the furniture
/// its suit stands in; the reward script places that.
fn stand_up_power_armor(world: &World, items: &mut Vec<(FormKey, i32)>) {
    let stands = |form: FormKey| -> Vec<FormKey> {
        let Some(rec) = world.source_record(form) else { return Vec::new() };
        match &rec.sig {
            b"PACH" => chassis_furniture(world, &rec).into_iter().collect(),
            b"LVLI" if gives_everything(&rec) => leveled_members(world, &rec)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|member| chassis_furniture(world, &world.source_record(member)?))
                .collect(),
            _ => Vec::new(),
        }
    };
    let placed: Vec<(FormKey, i32)> = items.iter().flat_map(|(form, count)| stands(*form).into_iter().map(|stand| (stand, *count))).collect();
    items.retain(|(form, _)| world.source_record(*form).is_none_or(|rec| rec.sig != *b"PACH"));
    items.extend(placed);
}

fn chassis_furniture(world: &World, chassis: &Rec) -> Option<FormKey> {
    if chassis.sig != *b"PACH" {
        return None;
    }
    let list = chassis.subs.iter().find(|s| s.sig == *b"PAEQ").and_then(|s| form_field(world, &s.data))?;
    leveled_members(world, &world.source_record(list)?)?.into_iter().find(|form| world.source_record(*form).is_some_and(|rec| rec.sig == *b"FURN"))
}

fn gives_everything(list: &Rec) -> bool {
    list.subs.iter().find(|s| s.sig == *b"LVLF").and_then(|s| s.data.first()).is_some_and(|flags| flags & LEVELED_USE_ALL != 0)
}

/// `LVLO`/`LVLE` references: FO4's 12-byte entry (reference at offset 4) or a bare 4-byte reference.
fn leveled_members(world: &World, rec: &Rec) -> Option<Vec<FormKey>> {
    let mut members = Vec::new();
    let mut saw_entry = false;
    for sub in rec.subs.iter().filter(|s| matches!(&s.sig, b"LVLO" | b"LVLE")) {
        saw_entry = true;
        let at = if sub.data.len() >= 12 { 4 } else { 0 };
        members.push(raw_form_at0(world, sub.data.get(at..)?)?);
    }
    saw_entry.then_some(members)
}

fn map_payloads(world: &World, source: Vec<SourcePayload>) -> TargetPayload {
    let mut target = TargetPayload::default();
    for payload in source {
        let set = if payload.conditions.is_empty() {
            -1
        } else {
            let Some(conditions) = payload
                .conditions
                .iter()
                .map(|c| world.map_source(c.form).map(|form| RewardCondition { form, ..*c }))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let index = target.condition_sets.iter().position(|s| *s == conditions).unwrap_or_else(|| {
                target.condition_sets.push(conditions);
                target.condition_sets.len() - 1
            });
            i32::try_from(index).unwrap_or(i32::MAX)
        };
        if !payload.completes_quest
            && let Some(xp) = payload.xp_global.and_then(|xp| world.map_source(xp))
            && !target.xp.iter().zip(&target.xp_sets).any(|(row, s)| *row == (payload.stage, xp) && *s == set)
        {
            target.xp.push((payload.stage, xp));
            target.xp_sets.push(set);
        }
        if let (Some(item), Some(amount)) = (payload.caps_item, payload.caps_amount)
            && let (Some(item), Some(amount)) = (world.map_source(item), world.map_source(amount))
        {
            target.caps_item.get_or_insert(item);
            if target.caps_item == Some(item) {
                target.caps.push((payload.stage, amount));
                target.caps_sets.push(set);
            }
        }
        for (form, count) in payload.items {
            if let Some(mapped) = world.map_source(form) {
                target.items.push((payload.stage, mapped, count));
                target.item_sets.push(set);
            }
        }
    }
    target
}

fn script_properties(world: &World, payload: &TargetPayload) -> Option<Vec<Property>> {
    let ints = |values: Vec<i32>| Value::IntArray(values);
    let mut properties = Vec::new();
    if !payload.xp.is_empty() {
        properties.push(property("XPStages", ints(payload.xp.iter().map(|(stage, _)| *stage).collect())));
        properties.push(property("RewardXP", objects(world, payload.xp.iter().map(|(_, xp)| *xp))?));
    }
    if !payload.caps.is_empty() {
        let caps_item = payload.caps_item?;
        properties.push(property("CapsStages", ints(payload.caps.iter().map(|(stage, _)| *stage).collect())));
        properties.push(property("RewardCaps", objects(world, payload.caps.iter().map(|(_, amount)| *amount))?));
        properties.push(property("CapsItem", Value::Object(object(world, caps_item)?)));
    }
    if !payload.items.is_empty() {
        properties.push(property("ItemStages", ints(payload.items.iter().map(|(stage, _, _)| *stage).collect())));
        properties.push(property("RewardItems", objects(world, payload.items.iter().map(|(_, form, _)| *form))?));
        properties.push(property("RewardCounts", ints(payload.items.iter().map(|(_, _, count)| *count).collect())));
    }
    if properties.is_empty() {
        return None;
    }
    if !payload.condition_sets.is_empty() {
        let conditions: Vec<&RewardCondition> = payload.condition_sets.iter().flatten().collect();
        for (name, sets) in [("XPConditionSets", &payload.xp_sets), ("CapsConditionSets", &payload.caps_sets), ("ItemConditionSets", &payload.item_sets)] {
            if !sets.is_empty() {
                properties.push(property(name, ints(sets.clone())));
            }
        }
        let mut starts = Vec::new();
        let mut next = 0;
        for set in &payload.condition_sets {
            starts.push(next);
            next += set.len() as i32;
        }
        properties.push(property("ConditionSetStarts", ints(starts)));
        properties.push(property("ConditionSetCounts", ints(payload.condition_sets.iter().map(|set| set.len() as i32).collect())));
        properties.push(property("ConditionKinds", ints(conditions.iter().map(|c| c.kind).collect())));
        properties.push(property("ConditionOperators", ints(conditions.iter().map(|c| i32::from(c.operator)).collect())));
        properties.push(property("ConditionForms", objects(world, conditions.iter().map(|c| c.form))?));
        properties.push(property("ConditionValues", Value::FloatArray(conditions.iter().map(|c| f32::from_bits(c.comparison_bits)).collect())));
    }
    Some(properties)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;
    use std::sync::Arc;

    const QUEST: u32 = 0x054B3FA;
    const FULL: u32 = 0x000900;
    const PART: u32 = 0x000901;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub {
        Sub { sig: *sig, data }
    }

    fn meter(function: u16, flags: u8, value: f32) -> Vec<Sub> {
        let mut data = vec![0; 32];
        data[0] = flags;
        data[4..8].copy_from_slice(&value.to_le_bytes());
        data[8..10].copy_from_slice(&function.to_le_bytes());
        data[12..16].copy_from_slice(&QUEST.to_le_bytes());
        vec![sub(b"CTDA", data), sub(b"CIS2", b"::CurrPercentage_var\0".to_vec())]
    }

    fn pays(item: u32) -> Sub {
        sub(b"QSRD", [item.to_le_bytes(), 1u32.to_le_bytes()].concat())
    }

    #[test]
    fn rewards_by_a_script_meter_hang_on_gated_stage_items() {
        let stage = || vec![sub(b"INDX", vec![0x28, 0x23, 0, 0]), sub(b"QSDT", vec![1])];
        let mut source_quest = stage();
        source_quest.push(sub(b"QRWD", 0x631201u32.to_le_bytes().to_vec()));
        let mut rewards = vec![pays(FULL)];
        rewards.extend(meter(834, 0x60, 100.0));
        rewards.extend([sub(b"ITME", vec![]), pays(PART)]);
        rewards.extend(meter(834, 0x80, 100.0));
        let source = Plugin::from_records(
            "SeventySix.esm",
            &[],
            &[rec(b"QUST", QUEST, source_quest), rec(b"GMRW", 0x631201, rewards), rec(b"MISC", FULL, vec![]), rec(b"MISC", PART, vec![])],
        )
        .unwrap();
        let mut quest = vec![sub(b"VMAD", vec![6, 0, 2, 0, 0, 0])];
        quest.extend(stage());
        quest.push(sub(b"ANAM", vec![0; 4]));
        let target = Plugin::from_records("SeventySix.esm", &[], &[rec(b"QUST", QUEST, quest)]).unwrap();
        let mut world = World::new(target, vec![], Some(Arc::new(source)));
        for id in [QUEST, FULL, PART] {
            let key = world.source_key(id);
            world.add_mapping(key, key);
        }

        let rules = Rules { target_fo4: true };
        rules.run(&mut world);
        let once = world.target_record(QUEST).unwrap();
        rules.run(&mut world);
        assert!(world.target_record(QUEST).unwrap().subs == once.subs, "a second run adds no more items");

        let mut expected = vec![sub(b"QSDT", vec![1])];
        for flags in [0x60, 0x80] {
            expected.push(sub(b"QSDT", vec![0]));
            expected.extend(meter(629, flags, 100.0));
        }
        expected.push(sub(b"ANAM", vec![0; 4]));
        assert!(once.subs[2..] == expected[..]);
        let vmad = Vmad::parse(&once.subs[0].data, (Game::Fo4, *b"QUST")).unwrap();
        let value = |name: &str| &vmad.scripts[0].properties.iter().find(|p| p.name == name.as_bytes()).unwrap().value;
        assert!(matches!(value("ItemConditionSets"), Value::IntArray(v) if v == &[0, 1]));
        assert!(matches!(value("ConditionKinds"), Value::IntArray(v) if v == &[STAGE_ITEM; 2]));
        assert!(matches!(value("ConditionValues"), Value::FloatArray(v) if v == &[1.0, 2.0]));
    }

    #[test]
    fn a_chassis_becomes_the_furniture_its_suit_stands_in() {
        let form = |sig, id: u32| sub(sig, id.to_le_bytes().to_vec());
        let list = |id, flags, members: &[u32]| {
            let mut subs = vec![sub(b"LVLF", vec![flags])];
            subs.extend(members.iter().map(|m| form(b"LVLO", *m)));
            rec(b"LVLI", id, subs)
        };
        let source = Plugin::from_records(
            "SeventySix.esm",
            &[],
            &[rec(b"FURN", 0x801, vec![]), list(0x802, 0, &[0x801]), rec(b"PACH", 0x803, vec![form(b"PAEQ", 0x802)]), rec(b"MISC", 0x804, vec![]), list(0x805, 4, &[0x804, 0x803]), list(0x806, 0, &[0x804, 0x803])],
        )
        .unwrap();
        let world = World::new(Plugin::from_records("SeventySix.esm", &[], &[]).unwrap(), vec![], Some(Arc::new(source)));
        let given = |id: u32| {
            let mut items = vec![(world.source_key(id), 1)];
            stand_up_power_armor(&world, &mut items);
            items.into_iter().map(|(form, _)| form.local).collect::<Vec<_>>()
        };
        assert_eq!(given(0x803), [0x801]);
        assert_eq!(given(0x805), [0x805, 0x801]);
        assert_eq!(given(0x806), [0x806]);
        assert_eq!(given(0x804), [0x804]);
    }
}
