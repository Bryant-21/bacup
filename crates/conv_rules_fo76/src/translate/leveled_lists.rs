//! `convert_fo76_leveled_list_entries`: FO76 LVLI/LVLN/LVSP entries (an `LVLO` plus its condition and
//! override tail) become FO4 `LVLO` rows; entries gated on FO76-only world state are dropped first.

use rustc_hash::FxHashMap;

use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};

use super::conditions::{
    comparison_value, function, is_fo4_incompatible_function, numeric_condition_matches, operator, parameter_1, COMPARISON_GLOBAL_FLAG, FO4_LOCATION_HAS_KEYWORD,
    FO4_QUEST_PARAMETER_1_FUNCTION_IDS, FO76_CONDITION_FORM, FO76_EDITOR_LOCATION_HAS_KEYWORD, FO76_NUKE_ZONE,
};
use super::fields::{edit, key, plugin_is, Entry, FO4_MASTER, FO76_MASTER, V};

const GET_GLOBAL_VALUE: u16 = 74;
const GET_ITEM_COUNT: u16 = 47;
const GET_LOCKED: u16 = 5;
const GET_LOCK_LEVEL: u16 = 65;
const GET_LEVEL: u16 = 80;
const HAS_PERK: u16 = 448;
const GET_RANDOM_PERCENT: u16 = 77;
const USE_ALL_FLAG: u8 = 0x04;
const LOCK_LEVEL_NOVICE: u32 = 0x0AEF4F;
const LOCK_LEVEL_ADVANCED: u32 = 0x0AEF50;
const LOCK_LEVEL_EXPERT: u32 = 0x0AEF51;
const LOCK_LEVEL_MASTER: u32 = 0x0AEF5D;
const GLOWING_CREATURE_SPAWN_CONDITION: u32 = 0x8464EF;
const SPECIAL_CREATURE_VARIANT_KEYWORDS: &[u32] = &[0x2D3EBE, 0x2D3EBF];
const ENTRY_TAIL_SIGS: &[[u8; 4]] = &[*b"COED", *b"CTDA", *b"CTDT", *b"CIS1", *b"CIS2", *b"LVUD", *b"LVOV", *b"LVOC", *b"LVOT", *b"LVIV", *b"LVIG", *b"LVIT", *b"LVLV", *b"LVOG", *b"LVLT"];
const FO76_CAPS: u32 = 0x00000F;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Disposition {
    Keep,
    Reject,
    Unknown,
}

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
}

fn spans(fields: &[Entry]) -> Vec<Span> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < fields.len() {
        if !fields[i].is(b"LVLO") {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < fields.len() && ENTRY_TAIL_SIGS.contains(&fields[i].sig) {
            i += 1;
        }
        out.push(Span { start, end: i });
    }
    out
}

fn reference(e: &Entry, plugin: u16) -> Option<FormKey> {
    let raw = |r: u32| FormKey { plugin, local: r & 0x00FF_FFFF };
    match e.v() {
        V::Fk(k) => Some(k),
        V::Uint(v) => u32::try_from(v).ok().map(raw),
        V::Int(v) => u32::try_from(v).ok().map(raw),
        V::Bytes(b) if b.len() >= 12 => Some(raw(u32::from_le_bytes(b[4..8].try_into().unwrap()))),
        V::Bytes(b) if b.len() >= 4 => Some(raw(u32::from_le_bytes(b[..4].try_into().unwrap()))),
        V::Other if matches!(e.kind, Kind::Hand(_)) => e.sites.iter().find_map(|(_, s)| match s {
            SiteKind::FormRef(k) => Some(*k),
            SiteKind::LStr(_) => None,
        }),
        _ => None,
    }
}

fn raw_u16(e: &Entry, at: usize) -> Option<u16> {
    e.raw().filter(|b| b.len() >= 12).map(|b| u16::from_le_bytes([b[at], b[at + 1]]))
}

fn following_u16(fields: &[Entry], start: usize, sig: &[u8; 4]) -> u16 {
    for e in &fields[start..] {
        if e.is(b"LVLO") {
            break;
        }
        if e.is(sig) {
            return e.u16().unwrap_or(1);
        }
    }
    1
}

fn level_and_count(fields: &[Entry], at: usize) -> (u16, u16) {
    let e = &fields[at];
    (raw_u16(e, 0).unwrap_or_else(|| following_u16(fields, at + 1, b"LVLV")), raw_u16(e, 8).unwrap_or_else(|| following_u16(fields, at + 1, b"LVIV")))
}

fn chance_none(e: &Entry, tail: &[Entry]) -> u8 {
    let percent = |v: f32| v.is_finite().then(|| v.round().clamp(0.0, 100.0) as u8);
    let lvov = |x: &Entry| match x.v() {
        V::Float(v) => percent(v),
        V::Uint(v) => percent(v as f32),
        V::Int(v) => percent(v as f32),
        V::Bytes(b) if b.len() == 4 => percent(f32::from_le_bytes(b.try_into().unwrap())),
        V::Bytes(b) if b.len() == 1 => percent(f32::from(b[0])),
        _ => None,
    };
    tail.iter().find(|x| x.is(b"LVOV")).and_then(lvov).or_else(|| match e.v() {
        V::Bytes(b) if b.len() >= 12 => Some(b[10].min(100)),
        V::Other if matches!(e.kind, Kind::Hand(_)) && e.data.len() >= 12 => Some(e.data[10].min(100)),
        _ => None,
    })
    .unwrap_or(0)
}

fn fo4_lvlo(level: u16, reference: FormKey, count: u16, chance_none: u8) -> Entry {
    let mut data = Vec::with_capacity(12);
    data.extend_from_slice(&level.max(1).to_le_bytes());
    data.extend_from_slice(&[0, 0]);
    data.extend_from_slice(&(reference.local & 0x00FF_FFFF).to_le_bytes());
    data.extend_from_slice(&count.to_le_bytes());
    data.extend_from_slice(&[chance_none, 0]);
    Entry { sig: *b"LVLO", data, kind: Kind::Fitted, sites: vec![(4, SiteKind::FormRef(reference))] }
}

fn conditions(tail: &[Entry]) -> impl Iterator<Item = &[u8]> {
    tail.iter().filter(|e| matches!(&e.sig, b"CTDA" | b"CTDT")).map(|e| e.raw().unwrap_or(&[]))
}

fn uses_comparison_global(c: &[u8]) -> Option<bool> {
    c.first().map(|b| b & COMPARISON_GLOBAL_FLAG != 0)
}

fn comparison_global_id(c: &[u8]) -> Option<u32> {
    if !uses_comparison_global(c)? || c.len() < 8 {
        return None;
    }
    Some(u32::from_le_bytes(c[4..8].try_into().unwrap()) & 0x00FF_FFFF)
}

fn threshold(c: &[u8], id: u16) -> Option<f32> {
    if id == GET_LOCK_LEVEL && uses_comparison_global(c) == Some(true) {
        return match comparison_global_id(c)? {
            LOCK_LEVEL_NOVICE => Some(25.0),
            LOCK_LEVEL_ADVANCED => Some(50.0),
            LOCK_LEVEL_EXPERT => Some(75.0),
            LOCK_LEVEL_MASTER => Some(100.0),
            _ => None,
        };
    }
    comparison_value(c)
}

fn global_value(world: &World, c: &[u8]) -> f32 {
    parameter_1(c).and_then(|g| world.source_globals.get(&(g & 0x00FF_FFFF)).copied()).unwrap_or(0.0)
}

fn baseline(fields: &[Entry], spans: &[Span], id: u16) -> Option<f32> {
    spans.iter().flat_map(|s| conditions(&fields[s.start + 1..s.end])).filter(|c| function(c) == Some(id)).filter_map(|c| threshold(c, id)).filter(|v| v.is_finite()).min_by(f32::total_cmp)
}

fn condition_disposition(world: &World, c: &[u8], lock_level: Option<f32>, level: Option<f32>) -> Disposition {
    let Some(id) = function(c) else { return Disposition::Unknown };
    if id == FO76_NUKE_ZONE || id == HAS_PERK || FO4_QUEST_PARAMETER_1_FUNCTION_IDS.contains(&id) {
        return Disposition::Reject;
    }
    if id == FO4_LOCATION_HAS_KEYWORD || id == GET_RANDOM_PERCENT {
        return Disposition::Keep;
    }
    // A condition form hides world state (nuke/radstorm variants); its row is dropped downstream.
    if id == FO76_CONDITION_FORM {
        return Disposition::Unknown;
    }
    if is_fo4_incompatible_function(id) {
        return Disposition::Keep;
    }
    let base = match id {
        GET_ITEM_COUNT | GET_LOCKED => Some(0.0),
        GET_GLOBAL_VALUE => Some(global_value(world, c)),
        GET_LOCK_LEVEL => lock_level,
        GET_LEVEL => level,
        _ => None,
    };
    let (Some(base), Some(op), Some(t)) = (base, operator(c), threshold(c, id)) else { return Disposition::Unknown };
    if numeric_condition_matches(base, op, t) { Disposition::Keep } else { Disposition::Reject }
}

fn entry_disposition(world: &World, tail: &[Entry], lock_level: Option<f32>, level: Option<f32>) -> Disposition {
    let mut out = Disposition::Keep;
    for c in conditions(tail) {
        match condition_disposition(world, c, lock_level, level) {
            Disposition::Reject => return Disposition::Reject,
            Disposition::Unknown => out = Disposition::Unknown,
            Disposition::Keep => {}
        }
    }
    out
}

fn requires_global_on(c: &[u8], value: f32) -> bool {
    let (Some(op), Some(cmp)) = (operator(c), comparison_value(c)) else { return false };
    match op {
        0 => cmp != value,
        1 => cmp == value,
        2 => cmp >= value,
        3 => cmp > value,
        _ => false,
    }
}

fn gates_dropped_world_state(world: &World, c: &[u8], is_bytes: bool) -> bool {
    let id = function(c);
    if id == Some(FO76_NUKE_ZONE) {
        return true;
    }
    if id == Some(FO76_CONDITION_FORM) {
        return parameter_1(c).is_some_and(|p| p & 0x00FF_FFFF == GLOWING_CREATURE_SPAWN_CONDITION);
    }
    if matches!(id, Some(FO76_EDITOR_LOCATION_HAS_KEYWORD | FO4_LOCATION_HAS_KEYWORD)) {
        return parameter_1(c).is_some_and(|p| SPECIAL_CREATURE_VARIANT_KEYWORDS.contains(&(p & 0x00FF_FFFF)));
    }
    is_bytes && id == Some(GET_GLOBAL_VALUE) && requires_global_on(c, global_value(world, c))
}

fn fallback_key(fields: &[Entry], s: Span) -> (u16, u16, f32) {
    let (level, count) = level_and_count(fields, s.start);
    let lowest = conditions(&fields[s.start + 1..s.end]).filter_map(|c| threshold(c, function(c)?)).filter(|v| v.is_finite()).min_by(f32::total_cmp).unwrap_or(f32::INFINITY);
    (level, count, lowest)
}

/// LVLI drops entries whose conditions cannot hold in FO4 (and keeps the most conservative unknown one when
/// nothing else survives, clearing Use All); LVLN/LVSP drop entries gated on FO76-only world state and keep
/// the rarest of first-match alternatives.
pub fn convert_fo76_leveled_list_entries(world: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.rec.sig, b"LVLI" | b"LVLN" | b"LVSP") {
        return Outcome::KEEP;
    }
    let (sig, plugin) = (c.rec.sig, c.rec.key.plugin);
    let caps = key(world, FO4_MASTER, FO76_CAPS);
    edit(c, |fields| {
        let old = std::mem::take(fields);
        let spans = spans(&old);
        let mut keep = vec![true; spans.len()];
        let mut used_fallback = false;
        if sig == *b"LVLI" {
            let lock_level = baseline(&old, &spans, GET_LOCK_LEVEL);
            let level = baseline(&old, &spans, GET_LEVEL);
            let dispositions: Vec<Disposition> = spans.iter().map(|s| entry_disposition(world, &old[s.start + 1..s.end], lock_level, level)).collect();
            keep = dispositions.iter().map(|d| *d == Disposition::Keep).collect();
            if !keep.iter().any(|k| *k) {
                let fallback = (0..spans.len()).filter(|&i| dispositions[i] == Disposition::Unknown).min_by(|&l, &r| {
                    let (a, b) = (fallback_key(&old, spans[l]), fallback_key(&old, spans[r]));
                    a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then_with(|| a.2.total_cmp(&b.2)).then(l.cmp(&r))
                });
                if let Some(i) = fallback {
                    keep[i] = true;
                    used_fallback = true;
                }
            }
        } else {
            for (i, s) in spans.iter().enumerate() {
                keep[i] = !old[s.start + 1..s.end].iter().filter(|e| matches!(&e.sig, b"CTDA" | b"CTDT")).any(|e| gates_dropped_world_state(world, e.raw().unwrap_or(&[]), e.raw().is_some()));
            }
            let first_match = old.iter().any(|e| {
                e.is(b"LVLF")
                    && match e.v() {
                        V::Bytes(b) => b.first().copied().map(u16::from),
                        _ => e.u16(),
                    }
                    .is_some_and(|f| f & 0x40 != 0)
            });
            if first_match {
                // Ordered conditional alternatives are not independent weights: keep the rarest
                // surviving alternative per object/level/count.
                let mut alternatives: FxHashMap<(FormKey, u16, u16), (usize, u8)> = FxHashMap::default();
                for (i, s) in spans.iter().enumerate() {
                    if !keep[i] {
                        continue;
                    }
                    let Some(r) = reference(&old[s.start], plugin) else { continue };
                    let (level, count) = level_and_count(&old, s.start);
                    let chance = chance_none(&old[s.start], &old[s.start + 1..s.end]);
                    if let Some(&(previous, previous_chance)) = alternatives.get(&(r, level, count)) {
                        if previous_chance >= chance {
                            keep[i] = false;
                            continue;
                        }
                        keep[previous] = false;
                    }
                    alternatives.insert((r, level, count), (i, chance));
                }
            }
        }

        let mut converted = 0usize;
        let (mut i, mut s) = (0usize, 0usize);
        while i < old.len() {
            if s < spans.len() && i == spans[s].start {
                let span = spans[s];
                if keep[s]
                    && let Some(r) = reference(&old[i], plugin)
                {
                    let r = if r.local == FO76_CAPS && plugin_is(world, r, FO76_MASTER) { caps } else { r };
                    let (level, count) = level_and_count(&old, i);
                    fields.push(fo4_lvlo(level, r, count, chance_none(&old[i], &old[i + 1..span.end])));
                    fields.extend(old[i + 1..span.end].iter().cloned());
                    converted += 1;
                }
                i = span.end;
                s += 1;
                continue;
            }
            fields.push(old[i].clone());
            i += 1;
        }
        if used_fallback {
            for e in fields.iter_mut().filter(|e| e.is(b"LVLF")) {
                if matches!(e.kind, Kind::Uint(_) | Kind::Int(_) | Kind::Bytes | Kind::Relaid) && !e.data.is_empty() {
                    e.data[0] &= !USE_ALL_FLAG;
                }
            }
        }
        if !spans.is_empty() {
            let llct = Entry::uint(b"LLCT", converted.min(u8::MAX as usize) as u32);
            match fields.iter_mut().find(|e| e.is(b"LLCT")) {
                Some(e) => *e = llct,
                None => fields.insert(0, llct),
            }
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fo4_row_layout() {
        let k = FormKey { plugin: 0, local: 0x12_3456 };
        let e = fo4_lvlo(0, k, 3, 25);
        assert_eq!(e.data, [1, 0, 0, 0, 0x56, 0x34, 0x12, 0, 3, 0, 25, 0]);
        assert_eq!(chance_none(&e, &[]), 25);
        assert_eq!(reference(&Entry::bytes(b"LVLO", &e.data), 9), Some(FormKey { plugin: 9, local: 0x12_3456 }));
    }
}
