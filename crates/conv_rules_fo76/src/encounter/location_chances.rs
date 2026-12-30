//! Keeps FO76's "this enemy family may appear here" gate on random-encounter quests. FO76 gates each
//! encounter on `GetActorValueForCurrentLocation(<ESSChance AV>, <location type>) > 0`, run on the trigger.
//! FO4 has neither the function nor location values. Each (AV, location type) pair therefore becomes a
//! keyword carried by every location whose subregion gives the AV a chance above 0, and each kept row becomes
//! `LocationHasKeyword(keyword) == 1`.
//!
//! Quests also look for a location by the keyword of its main enemy family, which nothing puts on in FO4, so such
//! a quest never starts. Where only one family is possible, the location carries it from the start.

use conv_core::converter_ids::ConverterKey;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::{Report, editor_id, new_report};
use crate::translate::conditions::{FO4_LOCATION_HAS_KEYWORD, FO76_GET_ACTOR_VALUE_FOR_CURRENT_LOCATION, is_location_chance_gate};

const RULE: &str = "gate_fo76_encounters_on_location_chances";
const SYNTHETIC_PLUGIN: &str = "__synth_location_chance__";
const MAIN_FAMILY_LIST: &[u8] = b"EMSMainKeywordMap";
const PRPS_ROW: usize = 12;
const MAX_PARENT_DEPTH: usize = 64;
/// `==` with the row's own OR / swap flags kept; the global-comparison flag cleared.
const KEEP_TYPE_FLAGS: u8 = 0x1B;

type Gate = (u32, u32);

pub fn run(world: &mut World<'_>) -> Report {
    let mut report = new_report(RULE);
    let Some(source) = world.source.clone() else { return report };
    let source_key = |world: &World, raw: u32| -> Option<FormKey> {
        let index = (raw >> 24) as usize;
        let name = source.masters.get(index).map_or(source.name.as_str(), String::as_str);
        (raw != 0 && index <= source.masters.len()).then(|| world.plugin_id(name)).flatten().map(|plugin| FormKey { plugin, local: raw & 0x00FF_FFFF })
    };

    let mut quest_gates: Vec<(u32, Vec<Gate>)> = Vec::new();
    for &raw in source.form_ids(b"QUST") {
        let Some(rec) = source.read(raw) else { continue };
        let gates: Vec<Gate> = rec
            .subs
            .iter()
            .filter(|s| s.sig == *b"CTDA" && is_location_chance_gate(&s.data))
            .map(|s| (u32_le(&s.data, 12), u32_le(&s.data, 16)))
            .collect();
        if !gates.is_empty() {
            quest_gates.push((raw, gates));
        }
    }
    if quest_gates.is_empty() {
        return report;
    }

    let mut pairs: Vec<Gate> = quest_gates.iter().flat_map(|(_, g)| g.iter().copied()).collect::<FxHashSet<_>>().into_iter().collect();
    pairs.sort_unstable();

    let locations = SourceLocations::read(&source);
    let mut keywords: FxHashMap<Gate, u32> = FxHashMap::default();
    let synthetic = world.intern(SYNTHETIC_PLUGIN);
    for (index, &(av, location_type)) in pairs.iter().enumerate() {
        let name = format!("B21_LocChance_{}_{}", source_editor_id(&source, av), source_editor_id(&source, location_type));
        let keyword = match world.allocate_keyed(FormKey { plugin: synthetic, local: index as u32 + 1 }, &ConverterKey::new("KYWD.location_chance", &name)) {
            Ok(keyword) => keyword,
            Err(error) => {
                report.error = Some(format!("{RULE}: {error}"));
                return report;
            }
        };
        let Some(raw) = world.target_raw(keyword) else { continue };
        if world.target_record(raw).is_none() {
            let record = Rec {
                sig: *b"KYWD",
                form_id: raw,
                flags: 0,
                version_control: 0,
                form_version: 0,
                version2: 0,
                subs: vec![Sub { sig: *b"EDID", data: name.bytes().chain([0]).collect() }, Sub { sig: *b"TNAM", data: 0u32.to_le_bytes().to_vec() }],
            };
            match world.encode_target_record(record) {
                Ok(record) => world.commit(vec![record]),
                Err(error) => {
                    report.error = Some(format!("{RULE}: {error}"));
                    return report;
                }
            }
            report.added += 1;
        }
        keywords.insert((av, location_type), raw);
    }

    let target_keyword = |world: &World, raw: u32| {
        let target = source_key(world, raw).and_then(|k| world.map_source(k)).and_then(|k| world.target_raw(k))?;
        world.target_record(target).filter(|r| r.sig == *b"KYWD").map(|_| target)
    };
    let families: Vec<(u32, u32)> =
        main_families(&source).into_iter().filter_map(|(av, keyword)| Some((av, target_keyword(world, keyword)?))).collect();
    let mut tagged = Vec::new();
    let mut location_raws: Vec<u32> = locations.by_raw.keys().copied().collect();
    location_raws.sort_unstable();
    for raw in location_raws {
        let mut wanted: Vec<u32> = pairs.iter().filter(|&&(av, kind)| locations.chance(raw, av, kind) > 0.0).filter_map(|gate| keywords.get(gate).copied()).collect();
        wanted.extend(locations.by_raw[&raw].only_family(&families));
        if wanted.is_empty() {
            continue;
        }
        let Some(target) = source_key(world, raw).and_then(|k| world.map_source(k)).and_then(|k| world.target_raw(k)) else { continue };
        let Some(mut rec) = world.target_record(target).filter(|r| r.sig == *b"LCTN") else { continue };
        if add_keywords(&mut rec, &wanted) {
            tagged.push(rec);
        }
    }
    let locations_tagged = tagged.len();
    world.commit(tagged);

    let (mut rewritten, mut dropped) = (0usize, 0usize);
    let mut quests = Vec::new();
    for (raw, gates) in &quest_gates {
        let Some(target) = source_key(world, *raw).and_then(|k| world.map_source(k)).and_then(|k| world.target_raw(k)) else { continue };
        let Some(mut rec) = world.target_record(target).filter(|r| r.sig == *b"QUST") else { continue };
        let (r, d) = rewrite_gates(&mut rec, gates, &keywords);
        if r + d > 0 {
            rewritten += r;
            dropped += d;
            quests.push(rec);
        }
    }
    report.changed += locations_tagged + quests.len();
    world.commit(quests);
    if dropped > 0 {
        report.warnings.push(format!("{RULE}:unmatched_rows_dropped:{dropped}"));
    }
    report.diagnostics.push(format!("{RULE}:keywords={} locations={locations_tagged} rows={rewritten}", keywords.len()));
    report
}

fn u32_le(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap()))
}

fn source_editor_id(source: &conv_core::plugin::Plugin, raw: u32) -> String {
    source.read(raw).and_then(|r| editor_id(&r).map(|e| String::from_utf8_lossy(e).into_owned())).unwrap_or_else(|| format!("{:06X}", raw & 0x00FF_FFFF))
}

/// Each main family's chance AV with the keyword its location gets.
fn main_families(source: &conv_core::plugin::Plugin) -> Vec<(u32, u32)> {
    let list = source.form_ids(b"FLST").iter().filter_map(|&raw| source.read(raw)).find(|r| editor_id(r).is_some_and(|e| e == MAIN_FAMILY_LIST));
    let Some(list) = list else { return Vec::new() };
    list.subs
        .iter()
        .filter(|s| s.sig == *b"LNAM")
        .filter_map(|s| {
            let av = u32_le(&s.data, 0);
            let keyword = u32_le(source.read(av)?.first(b"NAM3")?, 0);
            (keyword != 0).then_some((av, keyword))
        })
        .collect()
}

#[derive(Default)]
struct SourceLocation {
    parent: u32,
    keywords: Vec<u32>,
    chances: FxHashMap<u32, f32>,
}

#[derive(Default)]
struct SourceLocations {
    by_raw: FxHashMap<u32, SourceLocation>,
}

impl SourceLocations {
    fn read(source: &conv_core::plugin::Plugin) -> Self {
        let mut out = SourceLocations::default();
        for &raw in source.form_ids(b"LCTN") {
            let Some(rec) = source.read(raw) else { continue };
            out.by_raw.insert(raw, SourceLocation::from_record(&rec));
        }
        out
    }

    /// FO76's lookup: the AV on the nearest ancestor-or-self that has the location-type keyword.
    fn chance(&self, mut raw: u32, av: u32, location_type: u32) -> f32 {
        for _ in 0..MAX_PARENT_DEPTH {
            let Some(location) = self.by_raw.get(&raw) else { return 0.0 };
            if location.keywords.contains(&location_type) {
                return location.chances.get(&av).copied().unwrap_or(0.0);
            }
            raw = location.parent;
        }
        0.0
    }
}

impl SourceLocation {
    /// The keyword of the one family this location's own chances allow.
    fn only_family(&self, families: &[(u32, u32)]) -> Option<u32> {
        let mut possible = families.iter().filter(|(av, _)| self.chances.get(av).is_some_and(|chance| *chance > 0.0));
        match (possible.next(), possible.next()) {
            (Some((_, keyword)), None) => Some(*keyword),
            _ => None,
        }
    }

    fn from_record(rec: &Rec) -> Self {
        let mut location = SourceLocation { parent: rec.first(b"PNAM").map_or(0, |d| u32_le(d, 0)), ..Default::default() };
        if let Some(kwda) = rec.first(b"KWDA") {
            location.keywords = kwda.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        }
        if let Some(prps) = rec.first(b"PRPS") {
            for row in prps.chunks_exact(PRPS_ROW) {
                location.chances.insert(u32_le(row, 0), f32::from_le_bytes(row[4..8].try_into().unwrap()));
            }
        }
        location
    }
}

fn add_keywords(rec: &mut Rec, wanted: &[u32]) -> bool {
    let mut ids: Vec<u32> = rec.first(b"KWDA").map(|d| d.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()).unwrap_or_default();
    let before = ids.len();
    for &keyword in wanted {
        if !ids.contains(&keyword) {
            ids.push(keyword);
        }
    }
    if ids.len() == before {
        return false;
    }
    let data: Vec<u8> = ids.iter().flat_map(|id| id.to_le_bytes()).collect();
    let count = (ids.len() as u32).to_le_bytes().to_vec();
    match rec.subs.iter().position(|s| s.sig == *b"KWDA") {
        Some(at) => {
            rec.subs[at].data = data;
            match rec.subs.iter().position(|s| s.sig == *b"KSIZ") {
                Some(ksiz) => rec.subs[ksiz].data = count,
                None => rec.subs.insert(at, Sub { sig: *b"KSIZ", data: count }),
            }
        }
        None => {
            let at = rec.subs.iter().position(|s| matches!(&s.sig, b"PNAM" | b"NAM1" | b"FNAM" | b"MNAM" | b"RNAM" | b"NAM0" | b"CNAM")).unwrap_or(rec.subs.len());
            rec.subs.insert(at, Sub { sig: *b"KWDA", data });
            rec.subs.insert(at, Sub { sig: *b"KSIZ", data: count });
        }
    }
    true
}

fn rewrite_gates(rec: &mut Rec, gates: &[Gate], keywords: &FxHashMap<Gate, u32>) -> (usize, usize) {
    let kept = rec.subs.iter().filter(|s| s.sig == *b"CTDA" && is_gate_row(&s.data)).count();
    if kept == 0 {
        return (0, 0);
    }
    if kept != gates.len() {
        let before = rec.subs.len();
        rec.subs.retain(|s| !(s.sig == *b"CTDA" && is_gate_row(&s.data)));
        sync_condition_counts(rec);
        return (0, before - rec.subs.len());
    }
    let mut rewritten = 0;
    let mut next = gates.iter();
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"CTDA" && is_gate_row(&s.data)) {
        let Some(keyword) = next.next().and_then(|gate| keywords.get(gate)) else { continue };
        let b = &mut sub.data;
        b[0] &= KEEP_TYPE_FLAGS;
        b[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        b[8..10].copy_from_slice(&FO4_LOCATION_HAS_KEYWORD.to_le_bytes());
        b[12..16].copy_from_slice(&keyword.to_le_bytes());
        b[16..20].copy_from_slice(&0u32.to_le_bytes());
        rewritten += 1;
    }
    (rewritten, 0)
}

fn is_gate_row(b: &[u8]) -> bool {
    b.len() >= 32 && u16::from_le_bytes([b[8], b[9]]) == FO76_GET_ACTOR_VALUE_FOR_CURRENT_LOCATION
}

fn sync_condition_counts(rec: &mut Rec) {
    for i in 0..rec.subs.len() {
        if rec.subs[i].sig != *b"CITC" {
            continue;
        }
        let count = rec.subs[i + 1..]
            .iter()
            .take_while(|sub| matches!(&sub.sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2"))
            .filter(|sub| matches!(&sub.sig, b"CTDA" | b"CTDT"))
            .count() as u32;
        rec.subs[i].data = count.to_le_bytes().to_vec();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub {
        Sub { sig: *sig, data }
    }

    fn rec(sig: &[u8; 4], subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id: 0x0100_0800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn location(parent: u32, keywords: &[u32], chances: &[(u32, f32)]) -> SourceLocation {
        let mut subs = vec![sub(b"PNAM", parent.to_le_bytes().to_vec()), sub(b"KWDA", keywords.iter().flat_map(|k| k.to_le_bytes()).collect())];
        let prps: Vec<u8> = chances.iter().flat_map(|(av, v)| [av.to_le_bytes(), v.to_le_bytes(), [0; 4]].concat()).collect();
        subs.push(sub(b"PRPS", prps));
        SourceLocation::from_record(&rec(b"LCTN", subs))
    }

    const SUBREGION: u32 = 0x3A404E;
    const SCORCHED: u32 = 0x5951;
    const ANGLER: u32 = 0x52556B;

    #[test]
    fn a_location_takes_its_subregions_chance_not_its_own() {
        let mut locations = SourceLocations::default();
        locations.by_raw.insert(0x10, location(0, &[], &[(ANGLER, 9.0)]));
        locations.by_raw.insert(0x20, location(0x10, &[SUBREGION], &[(SCORCHED, 5.0)]));
        locations.by_raw.insert(0x30, location(0x20, &[], &[(ANGLER, 5.0)]));
        assert_eq!(locations.chance(0x30, SCORCHED, SUBREGION), 5.0);
        assert_eq!(locations.chance(0x30, ANGLER, SUBREGION), 0.0, "the subregion gives anglers nothing");
        assert_eq!(locations.chance(0x10, ANGLER, SUBREGION), 0.0, "a region above any subregion has none");
    }

    #[test]
    fn only_a_location_with_one_possible_family_carries_its_keyword() {
        let families = [(SCORCHED, 0xA1), (ANGLER, 0xA2)];
        assert_eq!(location(0, &[], &[(SCORCHED, 5.0), (ANGLER, 0.0), (0x99, 1.0)]).only_family(&families), Some(0xA1));
        assert_eq!(location(0, &[], &[(SCORCHED, 5.0), (ANGLER, 1.0)]).only_family(&families), None, "either may be picked");
        assert_eq!(location(0, &[], &[]).only_family(&families), None);
    }

    fn gate_row(av: u32, or: bool) -> Vec<u8> {
        let mut b = vec![0u8; 32];
        b[0] = 0x40 | u8::from(or);
        b[8..10].copy_from_slice(&FO76_GET_ACTOR_VALUE_FOR_CURRENT_LOCATION.to_le_bytes());
        b[12..16].copy_from_slice(&av.to_le_bytes());
        b[16..20].copy_from_slice(&SUBREGION.to_le_bytes());
        b[20..24].copy_from_slice(&7u32.to_le_bytes());
        b[28..32].copy_from_slice(&12626u32.to_le_bytes());
        b
    }

    #[test]
    fn kept_rows_become_location_has_keyword_in_source_order() {
        let mut quest = rec(b"QUST", vec![sub(b"CTDA", gate_row(0, true)), sub(b"CTDA", gate_row(0, false))]);
        let keywords: FxHashMap<Gate, u32> = [((ANGLER, SUBREGION), 0x0100_0A01), ((SCORCHED, SUBREGION), 0x0100_0A02)].into_iter().collect();
        assert_eq!(rewrite_gates(&mut quest, &[(ANGLER, SUBREGION), (SCORCHED, SUBREGION)], &keywords), (2, 0));
        let rows: Vec<&Vec<u8>> = quest.subs.iter().map(|s| &s.data).collect();
        assert_eq!(u16::from_le_bytes([rows[0][8], rows[0][9]]), FO4_LOCATION_HAS_KEYWORD);
        assert_eq!(u32_le(rows[0], 12), 0x0100_0A01);
        assert_eq!(u32_le(rows[1], 12), 0x0100_0A02);
        assert_eq!((rows[0][0], rows[1][0]), (0x01, 0x00), "== with the OR flag kept");
        assert_eq!(f32::from_le_bytes(rows[0][4..8].try_into().unwrap()), 1.0);
        assert_eq!((u32_le(rows[0], 16), u32_le(rows[0], 20), u32_le(rows[0], 28)), (0, 7, 12626));
    }

    #[test]
    fn keywords_are_added_once_with_their_count() {
        let mut lctn = rec(b"LCTN", vec![sub(b"EDID", b"X\0".to_vec()), sub(b"PNAM", vec![0; 4])]);
        assert!(add_keywords(&mut lctn, &[7, 8]));
        assert!(!add_keywords(&mut lctn, &[8]));
        let sigs: Vec<[u8; 4]> = lctn.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, vec![*b"EDID", *b"KSIZ", *b"KWDA", *b"PNAM"]);
        assert_eq!(u32_le(&lctn.subs[1].data, 0), 2);
    }
}
