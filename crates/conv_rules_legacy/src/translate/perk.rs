//! One FNV/FO3 PERK → FO4 in the serial pass, once per source key. Entries (`PRKE … PRKF`) and conditions (`CTDA` +
//! `CIS1`/`CIS2`) are rebuilt as atomic scopes; an unresolved reference drops its smallest owner and is reported.

use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::Cand;
use conv_translate::default::Kind;
use conv_translate::site::FormKey;
use conv_translate::world::World;

use super::conditions::{normalize_condition, ConditionNormalizeError, ConditionReferenceOutcome, FO4_CTDA_LEN, LEGACY_CTDA_LEN};
use super::fields::{put, take, Entry, V};
use super::lane_a::{eid, key, FO4_MASTER};
use super::legacy_perks::{self, Adapt, WholePerk};
use super::mgef::{u32_at, OldFk};
use super::serial::{Diag, Normalized};
use super::Family;

pub const LEGACY_QUEST_DATA_LEN: usize = 8;
pub const FO4_QUEST_DATA_LEN: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PerkReferenceOutcome {
    SourceNull,
    MappedRaw { source_raw: u32, target_raw: u32 },
    MappedTyped { source: OldFk, target: OldFk },
    UnmappedRaw { source_raw: u32 },
    UnmappedTyped { source: OldFk },
    UnsupportedValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerkDropReason {
    MissingEndMarker,
    MalformedHeader,
    MissingData,
    MalformedData,
    UnsupportedEntryType,
    UnsupportedEntryPoint,
    UnsupportedEntryFunction,
    UnsupportedScriptParameter,
    MalformedFunctionParameters,
    UnmappedRequiredReference,
    MalformedCondition,
    UnsupportedConditionFunction,
    UnmappedConditionReference,
    OrphanCompanion,
}

struct RefDecision {
    entry_index: Option<usize>,
    condition_index: Option<usize>,
    field: &'static str,
    outcome: PerkReferenceOutcome,
}

struct DropDecision {
    entry_index: Option<usize>,
    condition_index: Option<usize>,
    reason: PerkDropReason,
}

struct EnumDecision {
    entry_index: Option<usize>,
    field: &'static str,
    source: u32,
    target: u32,
}

#[derive(Default)]
struct Report {
    converted_entries: usize,
    adapted_entries: usize,
    dropped_entries: usize,
    converted_conditions: usize,
    preserved_target_conditions: usize,
    dropped_conditions: usize,
    orphan_companions_dropped: usize,
    /// Entries FO4 has nothing to change for (entry index, why): dropped without a warning.
    obsolete: Vec<(usize, &'static str)>,
    /// Entries with no FO4 equivalent (entry index, what): dropped, warned.
    missing: Vec<(usize, &'static str)>,
    references: Vec<RefDecision>,
    enums: Vec<EnumDecision>,
    drops: Vec<DropDecision>,
}

impl Report {
    fn diagnostics(&self, prefix: &str) -> Vec<Diag> {
        let mut out = vec![Diag::new(
            self.dropped_entries != 0 || self.dropped_conditions != 0 || self.orphan_companions_dropped != 0,
            format!(
                "{prefix}:perk_summary:entries={}/{};conditions={}/{}/{};orphan_companions={}",
                self.converted_entries, self.dropped_entries, self.converted_conditions, self.preserved_target_conditions, self.dropped_conditions, self.orphan_companions_dropped
            ),
        )];
        out.extend(self.references.iter().map(|d| {
            let warning = matches!(d.outcome, PerkReferenceOutcome::UnmappedRaw { .. } | PerkReferenceOutcome::UnmappedTyped { .. } | PerkReferenceOutcome::UnsupportedValue);
            Diag::new(warning, format!("{prefix}:perk_reference:entry={:?}:condition={:?}:{}:{:?}", d.entry_index, d.condition_index, d.field, d.outcome))
        }));
        out.extend(self.enums.iter().map(|d| Diag::new(false, format!("{prefix}:perk_enum:entry={:?}:{}:source={};target={}", d.entry_index, d.field, d.source, d.target))));
        out.extend(self.drops.iter().map(|d| Diag::new(true, format!("{prefix}:perk_drop:entry={:?}:condition={:?}:{:?}", d.entry_index, d.condition_index, d.reason))));
        out.extend(self.obsolete.iter().map(|(entry, why)| Diag::new(false, format!("{prefix}:perk_obsolete_entry:entry={entry}:{why}"))));
        out.extend(self.missing.iter().map(|(entry, what)| Diag::new(true, format!("{prefix}:perk_missing_entry_point:entry={entry}:{what}"))));
        out
    }

    fn targets(&self) -> Vec<FormKey> {
        self.references.iter().filter_map(|d| if let PerkReferenceOutcome::MappedTyped { target, .. } = &d.outcome { Some(target.0) } else { None }).collect()
    }

    fn reference(&mut self, entry_index: Option<usize>, condition_index: Option<usize>, field: &'static str, outcome: PerkReferenceOutcome) {
        self.references.push(RefDecision { entry_index, condition_index, field, outcome });
    }

    fn drop_entry(&mut self, entry_index: usize, reason: PerkDropReason) {
        if self.drops.iter().any(|d| d.entry_index == Some(entry_index) && d.condition_index.is_none()) {
            return;
        }
        self.dropped_entries += 1;
        self.drops.push(DropDecision { entry_index: Some(entry_index), condition_index: None, reason });
    }

    fn drop_condition(&mut self, entry_index: Option<usize>, condition_index: usize, reason: PerkDropReason) {
        self.dropped_conditions += 1;
        self.drops.push(DropDecision { entry_index, condition_index: Some(condition_index), reason });
    }
}

struct Cx<'a, 'm> {
    world: &'a World,
    mapper: &'a Mapper<'m>,
    family: Family,
    report: Report,
    /// The perk's activate-choice function, and whether an entry took it.
    choice: Option<&'static str>,
    has_choice: bool,
}

pub fn normalize(world: &World, mapper: &mut Mapper, c: &mut Cand, family: Family, prefix: &str) -> Normalized {
    let power_armor_training = is_power_armor_training(world, c, family);
    let editor_id = eid(c).unwrap_or_default();
    let mut cx = Cx { world, mapper, family, report: Report::default(), choice: legacy_perks::choice_function(&editor_id), has_choice: false };
    let mut input = take(c);
    // Chemist, Chem Resistant and Paralyzing Palm have the older 4-byte DATA without the Hidden byte.
    if let Some(data) = input.iter_mut().take_while(|e| !e.is(b"PRKE")).find(|e| e.is(b"DATA") && e.data.len() == 4) {
        data.data.push(0);
    }
    let mut output = Vec::with_capacity(input.len());
    let (mut index, mut entry_index, mut top_condition_index) = (0, 0, 0);
    while index < input.len() {
        let sig = input[index].sig;
        if &sig == b"PRKE" {
            let next = input[index + 1..].iter().position(|e| e.is(b"PRKE")).map_or(input.len(), |o| index + 1 + o);
            let marker = input[index..next].iter().position(|e| e.is(b"PRKF")).map(|o| index + o);
            let end = marker.map_or(next, |m| m + 1);
            if marker.is_none() {
                cx.report.drop_entry(entry_index, PerkDropReason::MissingEndMarker);
            } else if power_armor_training && is_power_armor_training_quest_entry(&input[index..end]) {
                cx.report.adapted_entries += 1;
            } else if let Some(converted) = cx.entry(&input[index..end], entry_index) {
                output.extend(converted);
            }
            entry_index += 1;
            index = end;
        } else if &sig == b"CTDA" {
            let end = companion_end(&input, index);
            match cx.condition(&input[index], None, top_condition_index) {
                Some(row) => {
                    output.push(row);
                    output.extend_from_slice(&input[index + 1..end]);
                }
                None => cx.report.orphan_companions_dropped += end - index - 1,
            }
            top_condition_index += 1;
            index = end;
        } else if is_entry_companion(&sig) || &sig == b"CIS1" || &sig == b"CIS2" {
            cx.report.orphan_companions_dropped += 1;
            cx.report.drops.push(DropDecision { entry_index: None, condition_index: None, reason: PerkDropReason::OrphanCompanion });
            index += 1;
        } else {
            output.push(input[index].clone());
            index += 1;
        }
    }
    match legacy_perks::whole_perk(&editor_id) {
        Some(WholePerk::Unplayable(why)) => {
            clear_playable(&mut output);
            cx.report.obsolete.push((entry_index, why));
        }
        Some(whole) => cx.whole_perk(whole, &mut output),
        None if entry_index > 0 && cx.report.converted_entries == 0 && cx.report.adapted_entries == 0 => {
            if clear_playable(&mut output) {
                cx.report.obsolete.push((entry_index, "no entry left that FO4 can run; removed from the perk chart"));
            }
        }
        None => {}
    }
    hide_from_fo4_chart(&mut output);
    if let Some(function) = cx.choice.filter(|_| cx.has_choice) {
        let at = output.iter().position(|e| e.is(b"EDID")).map_or(0, |i| i + 1);
        output.insert(at, Entry::bytes(b"VMAD", &legacy_perks::choice_vmad(function)));
    }
    put(c, output);
    Normalized { targets: cx.report.targets(), diagnostics: cx.report.diagnostics(prefix), drop: false }
}

fn is_power_armor_training(world: &World, c: &Cand, family: Family) -> bool {
    if family != Family::Fnv || c.source.local != 0x058FDF || !world.names.name(c.source.plugin).eq_ignore_ascii_case("FalloutNV.esm") {
        return false;
    }
    if !eid(c).is_some_and(|e| e.eq_ignore_ascii_case("PowerArmorTraining")) {
        return false;
    }
    let Some(first) = c.rec.subs.iter().position(|s| s.sig == *b"PRKE") else { return false };
    (0..first).any(|j| c.rec.subs[j].sig == *b"DATA" && c.kinds[j].is_bytes() && c.rec.subs[j].data == [1, 0, 0, 0, 0])
}

fn is_power_armor_training_quest_entry(group: &[Entry]) -> bool {
    let exact = |e: &Entry, b: &[u8]| e.raw() == Some(b);
    group.len() == 3
        && group[0].is(b"PRKE")
        && exact(&group[0], &[0, 0, 0])
        && group[1].is(b"DATA")
        && exact(&group[1], &[0xB2, 0x38, 0x00, 0x00, 0x50, 0x00, 0x00, 0x00])
        && group[2].is(b"PRKF")
        && is_none(&group[2])
}

fn clear_playable(entries: &mut [Entry]) -> bool {
    let first_entry = entries.iter().position(|e| e.is(b"PRKE")).unwrap_or(entries.len());
    match entries[..first_entry].iter_mut().find(|e| e.is(b"DATA") && e.data.len() == 5) {
        Some(data) if data.data[3] != 0 => {
            data.data[3] = 0;
            true
        }
        _ => false,
    }
}

/// Sets `Hidden` on a playable perk or trait. FO4's LevelUpMenu lists every playable, non-hidden perk and files it by its
/// actor value condition, so a converted skill >= 80 perk made grid row 80 and the chart drew nothing. No FNV/FO3 source
/// perk is playable and hidden, so B21_LegendsOfTheWasteland reads playable/trait alone for its own Skills & Perks menu.
fn hide_from_fo4_chart(entries: &mut [Entry]) {
    let first_entry = entries.iter().position(|e| e.is(b"PRKE")).unwrap_or(entries.len());
    if let Some(data) = entries[..first_entry].iter_mut().find(|e| e.is(b"DATA") && e.data.len() == 5) {
        if data.data[0] != 0 || data.data[3] != 0 {
            data.data[4] = 1;
        }
    }
}

fn prkf() -> Entry {
    Entry { sig: *b"PRKF", data: Vec::new(), kind: Kind::None, sites: Vec::new() }
}

fn retain_tabs_below(output: &mut Vec<Entry>, tabs: u8) {
    let mut keep = true;
    output.retain(|e| {
        if e.is(b"PRKC") {
            keep = scalar_u8(e).is_some_and(|tab| tab < tabs);
        } else if !matches!(&e.sig, b"CTDA" | b"CIS1" | b"CIS2") {
            keep = true;
        }
        keep
    });
}

const EP_MOD_RECOVERED_HEALTH: u8 = 6;

/// A ModRecoveredHealth entry whose owner tab tests the used item's keyword (the lowered GetIsUsedItemEquipType): FO4 runs that
/// entry point without the consumed item, so the test never holds. Vanilla scales consumable healing with ModSpellMagnitude and
/// the keyword test on its Spell tab (Medic01). Rows joined by OR stay put.
fn used_item_test_on_spell_tab(output: &mut Vec<Entry>) -> bool {
    let function = |e: &Entry| e.data.get(8..10).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let is_used_item = |e: &Entry| e.is(b"CTDA") && e.data.len() == FO4_CTDA_LEN && function(e) == Some(legacy_perks::CF_SPELL_HAS_KEYWORD);
    let tab = output.iter().find(|e| e.is(b"PRKC")).cloned();
    if output[1].data.first() != Some(&EP_MOD_RECOVERED_HEALTH)
        || !output.iter().any(is_used_item)
        || output.iter().any(|e| e.is(b"CTDA") && e.data[0] & 0x01 != 0)
    {
        return false;
    }
    let Some(tab) = tab else { return false };
    let (mut owner, mut spell, mut to_spell) = (Vec::new(), Vec::new(), false);
    for e in output.drain(2..) {
        if e.is(b"PRKC") {
            continue;
        }
        if e.is(b"CTDA") {
            to_spell = is_used_item(&e);
        }
        if to_spell { spell.push(e) } else { owner.push(e) }
    }
    output[1].data = vec![legacy_perks::EP_MOD_SPELL_MAGNITUDE, output[1].data[1], 3];
    if !owner.is_empty() {
        output.push(scalar_u8_value(&tab, 0));
        output.extend(owner);
    }
    output.push(scalar_u8_value(&tab, 1));
    output.extend(spell);
    true
}

enum Parameter {
    Float(f32),
    Spell(FormKey),
}

fn is_none(e: &Entry) -> bool {
    e.kind == Kind::None
}

impl Cx<'_, '_> {
    fn entry(&mut self, group: &[Entry], entry_index: usize) -> Option<Vec<Entry>> {
        let Some(data_index) = group.iter().position(|e| e.is(b"DATA")) else {
            self.report.drop_entry(entry_index, PerkDropReason::MissingData);
            return None;
        };
        if data_index != 1 {
            self.report.drop_entry(entry_index, PerkDropReason::MalformedHeader);
            return None;
        }
        let Some(entry_type) = group[0].raw().filter(|b| b.len() == 3).map(|b| b[0]) else {
            self.report.drop_entry(entry_index, PerkDropReason::MalformedHeader);
            return None;
        };
        if entry_type == 2
            && let Some(source) = group[data_index].raw().filter(|b| b.len() == 3).map(|b| b[0])
            && let Some(adapt) = legacy_perks::adapt(self.family, source)
        {
            return self.adapted_entry(group, entry_index, adapt);
        }
        let mut output = vec![group[0].clone()];
        let data = match entry_type {
            0 => self.quest_data(&group[data_index], entry_index),
            1 => self.required_reference(&group[data_index], entry_index, "ability"),
            2 => self.entry_point_data(&group[data_index], entry_index),
            _ => {
                self.report.drop_entry(entry_index, PerkDropReason::UnsupportedEntryType);
                return None;
            }
        };
        let Some(data) = data else {
            if !self.report.drops.iter().any(|d| d.entry_index == Some(entry_index)) {
                self.report.drop_entry(entry_index, PerkDropReason::MalformedData);
            }
            return None;
        };
        output.push(data);
        let marker = group.len() - 1;
        let function_start = group[data_index + 1..marker].iter().position(|e| e.is(b"EPFT")).map_or(marker, |o| data_index + 1 + o);
        if !self.entry_conditions(&group[data_index + 1..function_start], entry_index, &mut output) {
            self.report.drop_entry(entry_index, PerkDropReason::MalformedCondition);
            return None;
        }
        if entry_type == 2 && used_item_test_on_spell_tab(&mut output)
            && let Some(decision) = self.report.enums.iter_mut().rev().find(|d| d.entry_index == Some(entry_index) && d.field == "entry_point")
        {
            decision.target = u32::from(legacy_perks::EP_MOD_SPELL_MAGNITUDE);
        }
        if function_start < marker && !self.function_parameters(&group[function_start..marker], entry_index, &mut output) {
            return None;
        }
        output.push(group[marker].clone());
        self.report.converted_entries += 1;
        Some(output)
    }

    fn adapted_entry(&mut self, group: &[Entry], entry_index: usize, adapt: Adapt) -> Option<Vec<Entry>> {
        let marker = group.len() - 1;
        let (entry_point, tabs, function, parameter) = match adapt {
            Adapt::Obsolete(why) => {
                self.report.obsolete.push((entry_index, why));
                return None;
            }
            Adapt::Missing(why) => {
                self.report.drop_entry(entry_index, PerkDropReason::UnsupportedEntryPoint);
                self.report.missing.push((entry_index, why));
                return None;
            }
            Adapt::Companion => {
                self.report.adapted_entries += 1;
                return None;
            }
            Adapt::Ability(spell) => return Some(self.ability_entry(&group[0], key(self.world, FO4_MASTER, spell), entry_index)),
            Adapt::Runtime(mode) => {
                let Some(target) = mode.key(self.world).and_then(|k| self.mapper.lookup(k)) else {
                    self.report.drop_entry(entry_index, PerkDropReason::UnmappedRequiredReference);
                    return None;
                };
                return Some(self.ability_entry(&group[0], target, entry_index));
            }
            Adapt::ChanceOnHit { entry_point, tabs, mode } => {
                let Some(spell) = mode.key(self.world).and_then(|k| self.mapper.lookup(k)) else {
                    self.report.drop_entry(entry_index, PerkDropReason::UnmappedRequiredReference);
                    return None;
                };
                (entry_point, tabs, legacy_perks::FN_SELECT_SPELL, Parameter::Spell(spell))
            }
            Adapt::Rewrite { entry_point, tabs, function, value } => (entry_point, tabs, function, Parameter::Float(value)),
            Adapt::Spell { entry_point, tabs, spell } => (entry_point, tabs, legacy_perks::FN_SELECT_SPELL, Parameter::Spell(key(self.world, FO4_MASTER, spell))),
            Adapt::IncomingDamageFromThreshold => {
                let dt = group.iter().find(|e| e.is(b"EPFD")).and_then(|e| e.raw()).filter(|b| b.len() == 4).map(|b| f32::from_le_bytes(b.try_into().unwrap()));
                let Some(dt) = dt else {
                    self.report.drop_entry(entry_index, PerkDropReason::MalformedFunctionParameters);
                    return None;
                };
                let (entry_point, tabs) = legacy_perks::INCOMING_DAMAGE_ENTRY;
                (entry_point, tabs, legacy_perks::FN_MULTIPLY_VALUE, Parameter::Float(legacy_perks::incoming_damage_mult(dt)))
            }
        };
        let mut output = vec![group[0].clone(), Entry::bytes(b"DATA", &[entry_point, function, tabs])];
        let function_start = group[2..marker].iter().position(|e| e.is(b"EPFT")).map_or(marker, |o| 2 + o);
        if !self.entry_conditions(&group[2..function_start], entry_index, &mut output) {
            self.report.drop_entry(entry_index, PerkDropReason::MalformedCondition);
            return None;
        }
        retain_tabs_below(&mut output, tabs);
        if let Adapt::ChanceOnHit { .. } = adapt {
            let Some(chance) = group.iter().find(|e| e.is(b"EPFD")).and_then(|e| e.raw()).and_then(|b| Some(f32::from_le_bytes(b.try_into().ok()?))) else {
                self.report.drop_entry(entry_index, PerkDropReason::MalformedFunctionParameters);
                return None;
            };
            if !output.get(2).is_some_and(|e| e.is(b"PRKC") && scalar_u8(e) == Some(0)) {
                output.insert(2, Entry::bytes(b"PRKC", &[0]));
            }
            output.insert(3, Entry::bytes(b"CTDA", &legacy_perks::percent_chance(chance * 100.0)));
        }
        let epft = group[function_start..marker].iter().find(|e| e.is(b"EPFT"));
        let epft_value = |value: u8| epft.map_or_else(|| Entry::bytes(b"EPFT", &[value]), |t| scalar_u8_value(t, value));
        match parameter {
            Parameter::Float(value) => output.extend([epft_value(legacy_perks::EPFT_FLOAT), Entry::bytes(b"EPFD", &value.to_le_bytes())]),
            Parameter::Spell(spell) => {
                self.written(Some(entry_index), "spell_parameter", spell);
                output.extend([epft_value(legacy_perks::EPFT_SPELL), Entry::fk(b"EPFD", spell)]);
            }
        }
        output.push(group[marker].clone());
        self.report.adapted_entries += 1;
        self.report.enums.push(EnumDecision { entry_index: Some(entry_index), field: "adapted_entry_point", source: u32::from(group[1].raw().map_or(0, |b| b[0])), target: u32::from(entry_point) });
        Some(output)
    }

    fn ability_entry(&mut self, header: &Entry, spell: FormKey, entry_index: usize) -> Vec<Entry> {
        let mut prke = header.clone();
        prke.data[0] = 1;
        self.report.adapted_entries += 1;
        self.written(Some(entry_index), "ability", spell);
        vec![prke, Entry::fk(b"DATA", spell), prkf()]
    }

    fn written(&mut self, entry_index: Option<usize>, field: &'static str, target: FormKey) {
        let outcome = PerkReferenceOutcome::MappedTyped { source: OldFk::new(self.world, target), target: OldFk::new(self.world, target) };
        self.report.references.push(RefDecision { entry_index, condition_index: None, field, outcome });
    }

    fn entry_conditions(&mut self, fields: &[Entry], entry_index: usize, output: &mut Vec<Entry>) -> bool {
        let (mut index, mut condition_index) = (0, 0);
        while index < fields.len() {
            if !fields[index].is(b"PRKC") {
                return false;
            }
            let start = output.len();
            output.push(fields[index].clone());
            index += 1;
            let mut kept = 0;
            while index < fields.len() && !fields[index].is(b"PRKC") {
                if !fields[index].is(b"CTDA") {
                    output.truncate(start);
                    return false;
                }
                let end = companion_end(fields, index);
                match self.condition(&fields[index], Some(entry_index), condition_index) {
                    Some(row) => {
                        output.push(row);
                        output.extend_from_slice(&fields[index + 1..end]);
                        kept += 1;
                    }
                    None => self.report.orphan_companions_dropped += end - index - 1,
                }
                condition_index += 1;
                index = end;
            }
            if kept == 0 {
                output.truncate(start);
            }
        }
        true
    }

    fn function_parameters(&mut self, fields: &[Entry], entry_index: usize, output: &mut Vec<Entry>) -> bool {
        let malformed = |cx: &mut Self| {
            cx.report.drop_entry(entry_index, PerkDropReason::MalformedFunctionParameters);
            false
        };
        if fields.is_empty() || !fields[0].is(b"EPFT") {
            return malformed(self);
        }
        let Some(source_type) = scalar_u8(&fields[0]) else { return malformed(self) };
        if source_type == 4 {
            let label = fields.iter().find(|e| e.is(b"EPF2")).filter(|_| self.choice.is_some() && !self.has_choice);
            let Some(label) = label else {
                self.report.drop_entry(entry_index, PerkDropReason::UnsupportedScriptParameter);
                return false;
            };
            output.extend([fields[0].clone(), Entry::bytes(b"EPFB", &[0, 0]), label.clone(), Entry::bytes(b"EPF3", &[0, 0])]);
            self.has_choice = true;
            return true;
        }
        let target_type = match source_type {
            0..=3 => source_type,
            5 => 8,
            _ => return malformed(self),
        };
        let (mut epfd, mut epfb, mut epf2, mut epf3) = (None, None, None, None);
        for e in &fields[1..] {
            match &e.sig {
                b"EPFD" if epfd.is_none() => epfd = Some(e.clone()),
                b"EPFB" if epfb.is_none() => epfb = Some(e.clone()),
                b"EPF2" if epf2.is_none() => epf2 = Some(e.clone()),
                b"EPF3" if epf3.is_none() => epf3 = Some(e.clone()),
                _ => return malformed(self),
            }
        }
        if matches!(source_type, 1 | 2 | 3 | 5) != epfd.is_some() || epf2.is_some() || epf3.is_some() {
            return malformed(self);
        }
        if source_type == 3 {
            let e = epfd.as_mut().expect("type 3 has EPFD");
            let Some(value) = self.required_reference(e, entry_index, "leveled_item_parameter") else {
                self.report.drop_entry(entry_index, PerkDropReason::UnmappedRequiredReference);
                return false;
            };
            *e = value;
        }
        if source_type == 5 {
            return malformed(self);
        }
        output.push(scalar_u8_value(&fields[0], target_type));
        output.extend(epfb);
        output.extend(epf2);
        output.extend(epf3);
        output.extend(epfd);
        if source_type != target_type {
            self.report.enums.push(EnumDecision { entry_index: Some(entry_index), field: "function_parameter_type", source: u32::from(source_type), target: u32::from(target_type) });
        }
        true
    }

    fn quest_data(&mut self, e: &Entry, entry_index: usize) -> Option<Entry> {
        let b = e.raw()?;
        match b.len() {
            LEGACY_QUEST_DATA_LEN => {
                let mut target = vec![0_u8; FO4_QUEST_DATA_LEN];
                target[..4].copy_from_slice(&b[..4]);
                target[4..6].copy_from_slice(&u16::from(b[4]).to_le_bytes());
                if !self.raw_reference_at(&mut target, 0, Some(entry_index), None, "quest") {
                    self.report.drop_entry(entry_index, PerkDropReason::UnmappedRequiredReference);
                    return None;
                }
                Some(Entry::bytes(b"DATA", &target))
            }
            FO4_QUEST_DATA_LEN => Some(e.clone()),
            _ => None,
        }
    }

    fn entry_point_data(&mut self, e: &Entry, entry_index: usize) -> Option<Entry> {
        let b = e.raw().filter(|b| b.len() == 3)?;
        let Some((value, tabs)) = map_legacy_entry_point(self.family, b[0]) else {
            self.report.drop_entry(entry_index, PerkDropReason::UnsupportedEntryPoint);
            return None;
        };
        let Some(function) = (1..=9).contains(&b[1]).then_some(b[1]) else {
            self.report.drop_entry(entry_index, PerkDropReason::UnsupportedEntryFunction);
            return None;
        };
        self.report.enums.push(EnumDecision { entry_index: Some(entry_index), field: "entry_point", source: u32::from(b[0]), target: u32::from(value) });
        self.report.enums.push(EnumDecision { entry_index: Some(entry_index), field: "entry_function", source: u32::from(b[1]), target: u32::from(function) });
        Some(Entry::bytes(b"DATA", &[value, function, tabs]))
    }

    fn whole_perk(&mut self, whole: WholePerk, output: &mut Vec<Entry>) {
        let entry_point = |(entry_point, function, tabs, value): (u8, u8, u8, f32), conditions: Vec<Entry>| {
            let mut entry = vec![Entry::bytes(b"PRKE", &[2, 0, 0]), Entry::bytes(b"DATA", &[entry_point, function, tabs])];
            entry.extend(conditions);
            entry.extend([Entry::bytes(b"EPFT", &[legacy_perks::EPFT_FLOAT]), Entry::bytes(b"EPFD", &value.to_le_bytes()), prkf()]);
            entry
        };
        match whole {
            WholePerk::StimpakHealing => {
                let (tab, ctda, keyword) = legacy_perks::stimpak_condition();
                let keyword = key(self.world, FO4_MASTER, keyword);
                self.written(None, "condition_keyword", keyword);
                let condition = Entry::fitted(b"CTDA", ctda, &[(12, keyword)]);
                output.extend(entry_point(legacy_perks::STIMPAK_ENTRY, vec![Entry::bytes(b"PRKC", &[tab]), condition]));
            }
            WholePerk::RadsToHealth => output.extend(entry_point(legacy_perks::RADS_TO_HEALTH_ENTRY, Vec::new())),
            WholePerk::Runtime(mode) => match mode.key(self.world).and_then(|k| self.mapper.lookup(k)) {
                Some(target) => {
                    self.written(None, "ability", target);
                    output.extend([Entry::bytes(b"PRKE", &[1, 0, 0]), Entry::fk(b"DATA", target), prkf()]);
                }
                None => {
                    self.report.missing.push((usize::MAX, "runtime ability not seeded"));
                    return;
                }
            },
            WholePerk::Unplayable(_) => return,
        }
        self.report.adapted_entries += 1;
    }

    fn condition(&mut self, e: &Entry, entry_index: Option<usize>, condition_index: usize) -> Option<Entry> {
        let len = e.raw().map(<[u8]>::len);
        if len == Some(FO4_CTDA_LEN) {
            self.report.preserved_target_conditions += 1;
            return Some(e.clone());
        }
        if len != Some(LEGACY_CTDA_LEN) {
            self.report.drop_condition(entry_index, condition_index, PerkDropReason::MalformedCondition);
            return None;
        }
        let (target, cr) = match normalize_condition(e.raw(), self.family, self.mapper) {
            Ok(v) => v,
            Err(err) => {
                let reason = match err {
                    ConditionNormalizeError::UnsupportedFunction { .. } => PerkDropReason::UnsupportedConditionFunction,
                    ConditionNormalizeError::UnmappedRequiredReference { .. } => PerkDropReason::UnmappedConditionReference,
                    _ => PerkDropReason::MalformedCondition,
                };
                self.report.drop_condition(entry_index, condition_index, reason);
                return None;
            }
        };
        if cr.converted {
            self.report.converted_conditions += 1;
        }
        for d in cr.references {
            let outcome = match d.outcome {
                ConditionReferenceOutcome::SourceNull => PerkReferenceOutcome::SourceNull,
                ConditionReferenceOutcome::MappedRaw { source_raw, target_raw } => PerkReferenceOutcome::MappedRaw { source_raw, target_raw },
            };
            self.report.reference(entry_index, Some(condition_index), d.field, outcome);
        }
        if let (Some(source), Some(target)) = (cr.source_function, cr.target_function) {
            self.report.enums.push(EnumDecision { entry_index, field: "condition_function", source: u32::from(source), target: u32::from(target) });
        }
        Some(Entry::bytes(b"CTDA", &target))
    }

    /// `None` when null or unresolved.
    fn required_reference(&mut self, e: &Entry, entry_index: usize, field: &'static str) -> Option<Entry> {
        match e.v() {
            V::None => {
                self.report.reference(Some(entry_index), None, field, PerkReferenceOutcome::SourceNull);
                None
            }
            V::Fk(source) => match self.mapper.lookup(source) {
                Some(target) => {
                    self.report.reference(Some(entry_index), None, field, PerkReferenceOutcome::MappedTyped { source: OldFk::new(self.world, source), target: OldFk::new(self.world, target) });
                    Some(Entry::fk(&e.sig, target))
                }
                None => {
                    self.report.reference(Some(entry_index), None, field, PerkReferenceOutcome::UnmappedTyped { source: OldFk::new(self.world, source) });
                    None
                }
            },
            V::Bytes(b) if b.len() == 4 => {
                let mut target = b.to_vec();
                (self.raw_reference_at(&mut target, 0, Some(entry_index), None, field) && u32_at(&target, 0) != 0).then(|| Entry::bytes(&e.sig, &target))
            }
            _ => {
                self.report.reference(Some(entry_index), None, field, PerkReferenceOutcome::UnsupportedValue);
                None
            }
        }
    }

    fn raw_reference_at(&mut self, bytes: &mut [u8], off: usize, entry_index: Option<usize>, condition_index: Option<usize>, field: &'static str) -> bool {
        let source_raw = u32_at(bytes, off);
        if source_raw == 0 {
            self.report.reference(entry_index, condition_index, field, PerkReferenceOutcome::SourceNull);
            return true;
        }
        match self.mapper.rewrite_raw_formid_at(bytes, off) {
            Some(_) => {
                self.report.reference(entry_index, condition_index, field, PerkReferenceOutcome::MappedRaw { source_raw, target_raw: u32_at(bytes, off) });
                true
            }
            None => {
                self.report.reference(entry_index, condition_index, field, PerkReferenceOutcome::UnmappedRaw { source_raw });
                false
            }
        }
    }
}

/// (FO4 entry point, condition tab count).
pub const fn map_legacy_entry_point(family: Family, source: u8) -> Option<(u8, u8)> {
    let fnv = matches!(family, Family::Fnv);
    Some(match source {
        0 => (35, 3),
        1 => (1, 3),
        2 => (2, 3),
        3 => (79, 2),
        4 => (3, 2),
        6 => (115, 3),
        7 => (141, 2),
        8 => (123, 3),
        9 => (22, 1),
        // Adjust Gained Skill Points (Educated): FO4 has none, so it rides Skyrim's alchemy-only "Mod Initial
        // Ingredient Effects Learned", which FO4 never runs; B21_LegendsOfTheWasteland runs it at level-up.
        10 => (72, 1),
        11 => (5, 1),
        12 => (6, 1),
        15 => (7, 2),
        17 => (8, 2),
        21 => (9, 2),
        22 => (10, 1),
        23 => (11, 1),
        24 => (12, 1),
        25 => (13, 1),
        27 => (14, 2),
        31 => (15, 1),
        33 => (109, 1),
        34 => (134, 2),
        36 => (17, 3),
        40 if fnv => (79, 2),
        // Adjust Attack Speed: FO4 has none, so it rides Skyrim's "Modify Bow Zoom", which no FO4 weapon asks for;
        // B21_LegendsOfTheWasteland runs it on the player's weapon animation speed.
        43 if fnv => (20, 2),
        57 if fnv => (145, 2),
        59 if fnv => (103, 2),
        72 if fnv => (100, 1),
        _ => return None,
    })
}

fn companion_end(fields: &[Entry], index: usize) -> usize {
    fields[index + 1..].iter().position(|e| !(e.is(b"CIS1") || e.is(b"CIS2"))).map_or(fields.len(), |o| index + 1 + o)
}

fn is_entry_companion(sig: &[u8; 4]) -> bool {
    matches!(sig, b"PRKC" | b"EPFT" | b"EPFB" | b"EPFD" | b"EPF2" | b"EPF3" | b"SCHR" | b"SCDA" | b"SCTX" | b"SLSD" | b"SCVR" | b"SCRO" | b"SCRV" | b"PRKF")
}

fn scalar_u8(e: &Entry) -> Option<u8> {
    match e.v() {
        V::Bytes(b) if b.len() == 1 => Some(b[0]),
        V::Uint(v) => u8::try_from(v).ok(),
        V::Int(v) => u8::try_from(v).ok(),
        _ => None,
    }
}

fn scalar_u8_value(template: &Entry, value: u8) -> Entry {
    match template.kind {
        Kind::Uint(w) | Kind::Int(w) => {
            let mut data = vec![0; usize::from(w)];
            data[0] = value;
            Entry { data, ..template.clone() }
        }
        _ => Entry::bytes(&template.sig, &[value]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_translate::driver::mapper::{EidIndex, MapperState};
    use conv_translate::world::RunConfig;
    use std::sync::Arc;

    fn world() -> World {
        let source = Arc::new(conv_core::plugin::Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap());
        World::new(RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "FalloutNV.esm".into(), target_localized: false }, source, false, Default::default(), vec![], vec![]).unwrap()
    }

    fn perk(editor_id: &str, entries: &[(u8, u8, f32)]) -> Vec<Entry> {
        let mut e = vec![Entry::str(b"EDID", editor_id), Entry::bytes(b"DATA", &[0, 2, 1, 1, 0])];
        for &(entry_point, function, value) in entries {
            e.extend([
                Entry::bytes(b"PRKE", &[2, 0, 0]),
                Entry::bytes(b"DATA", &[entry_point, function, 1]),
                Entry::bytes(b"EPFT", &[1]),
                Entry::bytes(b"EPFD", &value.to_le_bytes()),
                prkf(),
            ]);
        }
        e
    }

    fn run(world: &mut World, entries: Vec<Entry>) -> (Vec<Entry>, Normalized) {
        let mut state = MapperState::new(conv_translate::driver::mapper_options(world), Arc::new(EidIndex::default()));
        legacy_perks::seed_runtime(world, &mut state);
        let mut map = world.mapper.clone();
        let mut mapper = Mapper { state: &mut state, map: &mut map };
        let mut c = Cand::new(FormKey { plugin: 0, local: 0x900 }, conv_translate::rec::TRec { sig: *b"PERK", key: FormKey { plugin: 0, local: 0x900 }, flags: 0, version_control: 0, form_version: 15, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
        put(&mut c, entries);
        let n = normalize(world, &mut mapper, &mut c, Family::Fnv, "t");
        (take(&mut c), n)
    }

    fn playable(entries: &[Entry]) -> bool {
        entries.iter().find(|e| e.is(b"DATA") && e.data.len() == 5).is_some_and(|d| d.data[3] != 0)
    }

    #[test]
    fn computer_whiz_and_toughness_become_fo4_entry_points() {
        let mut w = world();
        let (out, _) = run(&mut w, perk("ComputerWhiz", &[(20, 1, 1.0)]));
        let data = out.iter().filter(|e| e.is(b"DATA")).nth(1).unwrap();
        assert_eq!(data.data, [127, 1, 1]);
        assert_eq!(out.iter().find(|e| e.is(b"EPFD")).unwrap().data, 0f32.to_le_bytes());
        let (out, _) = run(&mut w, perk("Toughness", &[(56, 2, 3.0)]));
        assert_eq!(out.iter().filter(|e| e.is(b"DATA")).nth(1).unwrap().data, [36, 3, 3]);
        assert_eq!(out.iter().find(|e| e.is(b"EPFD")).unwrap().data, legacy_perks::incoming_damage_mult(3.0).to_le_bytes());
        assert!(playable(&out));
        let (out, _) = run(&mut w, perk("Slayer", &[(43, 3, 1.3)]));
        assert_eq!(out.iter().filter(|e| e.is(b"DATA")).nth(1).unwrap().data, [20, 3, 2], "attack speed on the carrier the companion mod runs");
        assert!(playable(&out));
        {
            let mut w = world();
            let hidden = |out: &[Entry]| out.iter().find(|e| e.is(b"DATA") && e.data.len() == 5).unwrap().data[4] == 1;
            let (out, _) = run(&mut w, perk("Toughness", &[(56, 2, 3.0)]));
            assert!(playable(&out) && hidden(&out));
            let mut trait_perk = perk("FastShot", &[]);
            trait_perk[1] = Entry::bytes(b"DATA", &[1, 0, 1, 0, 0]);
            let (out, _) = run(&mut w, trait_perk);
            assert!(hidden(&out));
            let mut short = perk("Chemist", &[]);
            short[1] = Entry::bytes(b"DATA", &[0, 14, 1, 1]);
            let (out, _) = run(&mut w, short);
            assert_eq!(out.iter().find(|e| e.is(b"DATA")).unwrap().data, [0, 14, 1, 1, 1]);
            let (out, _) = run(&mut w, perk("PipHacker", &[(45, 3, 1.5)]));
            assert!(!playable(&out) && !hidden(&out));
        }
    }

    #[test]
    fn a_perk_the_companion_mod_runs_stays_and_loses_its_entry() {
        let mut w = world();
        let (out, n) = run(&mut w, perk("Meltdown", &[(46, 1, 1.0)]));
        assert!(playable(&out) && !out.iter().any(|e| e.is(b"PRKE")));
        assert!(!n.diagnostics.iter().any(|d| d.message.contains("perk_missing_entry_point")));
    }

    #[test]
    fn a_knockdown_chance_casts_a_spell_on_a_lucky_hit() {
        let mut w = world();
        let (out, _) = run(&mut w, perk("NVDLC01AndStayBack", &[(52, 1, 0.1)]));
        let entry: Vec<_> = out.iter().skip_while(|e| !e.is(b"PRKE")).collect();
        assert_eq!(entry.iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"PRKE", *b"DATA", *b"PRKC", *b"CTDA", *b"EPFT", *b"EPFD", *b"PRKF"]);
        assert_eq!((entry[1].data.as_slice(), entry[4].data.as_slice()), ([51, 10, 3].as_slice(), [5].as_slice()));
        assert_eq!((entry[3].data[0], f32::from_le_bytes(entry[3].data[4..8].try_into().unwrap()), entry[3].data[8]), (0xA0, 10.0, 77));
        let spell = legacy_perks::Mode::KnockDown.key(&w).and_then(|k| w.mapper.get(&k).copied()).unwrap();
        assert!(matches!(entry[5].v(), V::Fk(k) if k == spell));
    }

    #[test]
    fn an_activate_choice_runs_the_companion_mods_function() {
        let mut w = world();
        let choice = |name: &str| {
            let mut entries = perk(name, &[]);
            entries.extend([Entry::bytes(b"PRKE", &[2, 0, 0]), Entry::bytes(b"DATA", &[27, 9, 2]), Entry::bytes(b"EPFT", &[4]), Entry::str(b"EPF2", "Devour"), Entry::bytes(b"EPF3", &[0, 0]), Entry::str(b"SCTX", "StartCannibal Player"), prkf()]);
            entries
        };
        let (out, _) = run(&mut w, choice("Cannibal"));
        assert!(playable(&out));
        assert_eq!(out.iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"EDID", *b"VMAD", *b"DATA", *b"PRKE", *b"DATA", *b"EPFT", *b"EPFB", *b"EPF2", *b"EPF3", *b"PRKF"]);
        assert_eq!(out[4].data, [14, 9, 2]);
        let vmad = &out[1].data;
        // Fallout4.esm Cannibal01's layout: the script, no properties, one fragment for entry 0.
        assert_eq!(vmad[..7], [6, 0, 2, 0, 0, 0, 3]);
        assert!(vmad.ends_with(b"\x14\x00B21_LotW_PerkChoices\x08\x00Cannibal"));
        let (out, _) = run(&mut w, choice("SomeModPerk"));
        assert!(!playable(&out) && !out.iter().any(|e| e.is(b"VMAD")), "no function runs it");
    }

    #[test]
    fn long_haul_and_pack_rat_become_abilities() {
        let mut w = world();
        let (out, n) = run(&mut w, perk("LongHaul", &[(51, 1, 1.0)]));
        assert_eq!(out.iter().find(|e| e.is(b"PRKE")).unwrap().data, [1, 0, 0]);
        let spell = legacy_perks::Mode::FastTravelEncumbered.key(&w).and_then(|k| w.mapper.get(&k).copied()).unwrap();
        assert!(matches!(out.iter().filter(|e| e.is(b"DATA")).nth(1).unwrap().v(), V::Fk(k) if k == spell));
        assert!(n.targets.contains(&spell));
        let (out, _) = run(&mut w, perk("PackRat", &[(55, 1, 1.0)]));
        assert!(matches!(out.iter().filter(|e| e.is(b"DATA")).nth(1).unwrap().v(), V::Fk(k) if k.local == 0x04B252));
    }

    #[test]
    fn obsolete_perks_leave_the_chart_and_engine_perks_gain_entries() {
        let mut w = world();
        let (out, n) = run(&mut w, perk("PipHacker", &[(45, 3, 1.5)]));
        assert!(!playable(&out) && !out.iter().any(|e| e.is(b"PRKE")));
        assert!(n.diagnostics.iter().any(|d| d.message.contains("perk_missing_entry_point")));
        let (out, _) = run(&mut w, perk("JuryRigging", &[(48, 1, 1.0)]));
        assert!(!playable(&out));
        let (out, _) = run(&mut w, perk("Tag", &[]));
        assert!(!playable(&out));

        let (out, n) = run(&mut w, perk("FastMetabolism", &[]));
        assert!(playable(&out));
        assert_eq!(out.iter().filter(|e| e.is(b"DATA")).nth(1).unwrap().data, [29, 3, 3]);
        let ctda = out.iter().find(|e| e.is(b"CTDA")).unwrap();
        assert_eq!((ctda.data.len(), u16::from_le_bytes([ctda.data[8], ctda.data[9]])), (32, 693));
        assert!(n.targets.iter().any(|k| k.local == 0x04C948));
        let (out, _) = run(&mut w, perk("DLC03DeepSleep", &[]));
        assert_eq!(out.iter().find(|e| e.is(b"PRKE")).unwrap().data, [1, 0, 0]);
    }

    #[test]
    fn recovered_health_on_a_used_item_becomes_spell_magnitude_with_a_spell_tab() {
        let plugin = |name: &str| Arc::new(conv_core::plugin::Plugin::from_records(name, &[], &[]).unwrap());
        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "FalloutNV.esm".into(), target_localized: false };
        let mut w = World::new(config, plugin("FalloutNV.esm"), false, Default::default(), vec![], vec![plugin(FO4_MASTER)]).unwrap();
        let legacy_ctda = |flags: u8, value: f32, function: u16, param1: u32| {
            let mut row = vec![0_u8; LEGACY_CTDA_LEN];
            row[0] = flags;
            row[4..8].copy_from_slice(&value.to_le_bytes());
            row[8..10].copy_from_slice(&function.to_le_bytes());
            row[12..16].copy_from_slice(&param1.to_le_bytes());
            Entry::bytes(b"CTDA", &row)
        };
        // NVDLC03CardiacArrestMirrorPerk: Modify Recovered Health × 1.25 when GetIsUsedItemEquipType Chems == 1.
        let entry = |conditions: Vec<Entry>| {
            let mut e = vec![Entry::str(b"EDID", "CardiacArrest"), Entry::bytes(b"DATA", &[0, 0, 1, 1, 0]), Entry::bytes(b"PRKE", &[2, 0, 0]), Entry::bytes(b"DATA", &[12, 3, 1]), Entry::bytes(b"PRKC", &[0])];
            e.extend(conditions);
            e.extend([Entry::bytes(b"EPFT", &[1]), Entry::bytes(b"EPFD", &1.25f32.to_le_bytes()), prkf()]);
            e
        };
        let level = legacy_ctda(0x60, 1.0, 80, 0);
        let (out, _) = run(&mut w, entry(vec![level.clone(), legacy_ctda(0, 1.0, 480, 10)]));
        let body: Vec<(&[u8], Vec<u8>)> = out.iter().skip_while(|e| !e.is(b"PRKE")).map(|e| (&e.sig[..], e.data.clone())).collect();
        let function = |row: &[u8]| u16::from_le_bytes([row[8], row[9]]);
        assert_eq!(body[1], (&b"DATA"[..], vec![29, 3, 3]), "ModSpellMagnitude, MultiplyValue, three tabs");
        assert_eq!(body[2], (&b"PRKC"[..], vec![0]));
        assert_eq!((body[3].0, function(&body[3].1)), (&b"CTDA"[..], 80), "the owner test stays on the Perk Owner tab");
        assert_eq!(body[4], (&b"PRKC"[..], vec![1]));
        assert_eq!((body[5].0, body[5].1.len(), function(&body[5].1)), (&b"CTDA"[..], FO4_CTDA_LEN, 693), "the used-item test is on the Spell tab");
        assert_eq!(u32::from_le_bytes(body[5].1[12..16].try_into().unwrap()) & 0xFF_FFFF, 0x0F4AE7);
        assert_eq!(body[7], (&b"EPFD"[..], 1.25f32.to_le_bytes().to_vec()));

        let (out, _) = run(&mut w, entry(vec![level]));
        assert_eq!(out.iter().filter(|e| e.is(b"DATA")).nth(1).unwrap().data, [6, 3, 1]);
    }
}
