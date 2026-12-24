//! Race markers, shared by every → FO4 pair that puts several source races on one FO4 race. After that mapping
//! `GetIsRace NordRace` would hold for every human, the player included. Each such race gets a marker faction: NPCs of
//! the race are in it, the player joins it through FusionFramework's race origins, and `GetIsRace` on the race becomes
//! `GetInFaction` on the marker. A marker has no relations, so sharing one makes nobody friendly.
//!
//! A source player always has a race; here the player may have no marker. That player is human and must be
//! able to finish everything ([`PlayerRaces`]): a test that names every human race also holds for them, its
//! negation does not, and where the source gives each race a line of its own they take the first human race's.

use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::default::Kind;
use crate::driver::mapper::{Mapper, MapperState};
use crate::driver::Cand;
use crate::rec::TRec;
use crate::tail::xdi::info_parents;
use crate::site::{FormKey, Site, SiteKind};
use crate::world::{Outcome, World, RACE_MARKERS};

const GET_IS_RACE: u16 = 69;
const GET_IN_FACTION: u16 = 71;
const GET_PC_IS_RACE: u16 = 130;
const HIDDEN_FROM_NPC: u32 = 1;

fn marker_key(world: &World, race: FormKey) -> FormKey {
    FormKey { plugin: world.names.get(RACE_MARKERS).expect("fixed plugin names are interned by World::new"), local: race.local }
}

pub fn seed(world: &mut World, state: &mut MapperState, races: &[(FormKey, String)]) -> Result<Vec<(TRec, Vec<Kind>)>, ConversionError> {
    let mut records = Vec::with_capacity(races.len());
    for (race, editor_id) in races {
        let source = marker_key(world, *race);
        let stable = ConverterKey::new("FACT.race_marker", editor_id.to_ascii_lowercase());
        let key = Mapper { state: &mut *state, map: &mut world.mapper }.allocate_keyed(source, &stable)?;
        let edid = format!("B21_Race_{editor_id}\0").into_bytes();
        let subs = vec![Sub { sig: *b"EDID", data: edid }, Sub { sig: *b"DATA", data: HIDDEN_FROM_NPC.to_le_bytes().to_vec() }];
        records.push((TRec { sig: *b"FACT", key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites: Vec::new(), warnings: Vec::new() }, vec![Kind::Str, Kind::Uint(4)]));
    }
    Ok(records)
}

const OR: u8 = 1;
const USE_GLOBAL: u8 = 4;
const RUN_ON_TARGET: u32 = 1;
const RUN_ON_REFERENCE: u32 = 2;
const PLAYER: u32 = 0x14;

pub struct PlayerRaces {
    humans: Vec<FormKey>,
    all: Vec<FormKey>,
    default_lines: FxHashSet<u32>,
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn race_comparison(data: &[u8]) -> Option<bool> {
    if data.len() != 32 || data[0] & USE_GLOBAL != 0 {
        return None;
    }
    match (data[0] >> 5, f32::from_bits(word(data, 4))) {
        (0, 1.0) | (1, 0.0) => Some(true),
        (0, 0.0) | (1, 1.0) => Some(false),
        _ => None,
    }
}

fn clauses<'a>(rows: impl Iterator<Item = (usize, &'a Sub)>) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut open = false;
    for (at, sub) in rows.filter(|(_, sub)| sub.sig == *b"CTDA" && sub.data.len() == 32) {
        match out.last_mut().filter(|_| open) {
            Some(clause) => clause.push(at),
            None => out.push(vec![at]),
        }
        open = sub.data[0] & OR != 0;
    }
    out
}

impl PlayerRaces {
    pub fn new(world: &World, humans: Vec<FormKey>, others: Vec<FormKey>) -> Self {
        let all = humans.iter().chain(&others).copied().collect();
        let mut races = PlayerRaces { humans, all, default_lines: FxHashSet::default() };
        if !races.humans.is_empty() {
            races.default_lines = races.find_default_lines(world, info_parents(&world.source));
        }
        races
    }

    fn line(&self, world: &World, rec: &Rec) -> (Option<FxHashSet<FormKey>>, FxHashSet<Vec<u8>>) {
        let (mut races, mut rest): (Option<FxHashSet<FormKey>>, _) = (None, FxHashSet::default());
        for clause in clauses(rec.subs.iter().enumerate()) {
            let named: Option<FxHashSet<FormKey>> = clause
                .iter()
                .map(|&at| {
                    let d = &rec.subs[at].data;
                    let on_player = match u16::from_le_bytes([d[8], d[9]]) {
                        GET_PC_IS_RACE => true,
                        GET_IS_RACE => word(d, 20) == RUN_ON_REFERENCE && word(d, 24) == PLAYER,
                        _ => false,
                    };
                    let race = world.source_key(word(d, 12))?;
                    (on_player && race_comparison(d)? && self.all.contains(&race)).then_some(race)
                })
                .collect();
            match named {
                Some(named) => races = Some(races.map_or(named.clone(), |races| &races & &named)),
                None => {
                    let rows = clause.iter().map(|&at| &rec.subs[at].data);
                    // Bytes 1..4 and 10..12 are padding.
                    rest.insert(rows.flat_map(|d| [&[d[0]], &d[4..10], &d[12..28]].concat()).collect());
                }
            }
        }
        (races, rest)
    }

    /// Where the lines of one topic, or the choices after one line, differ only by the player's race and cover every
    /// race, the source player always gets one: the first human race's.
    fn find_default_lines(&self, world: &World, parents: FxHashMap<u32, u32>) -> FxHashSet<u32> {
        let source = &world.source;
        let mut lines = FxHashMap::default();
        let mut choices: Vec<Vec<u32>> = Vec::new();
        for &raw in source.form_ids(b"INFO") {
            let Some(rec) = source.read(raw) else { continue };
            lines.insert(raw & 0x00FF_FFFF, self.line(world, &rec));
            let links: Vec<u32> = rec.subs.iter().filter(|s| s.sig == *b"TCLT" && s.data.len() == 4).map(|s| word(&s.data, 0) & 0x00FF_FFFF).collect();
            choices.push(links);
        }
        let mut topics: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for (info, topic) in parents {
            topics.entry(topic).or_default().push(info);
        }
        let linked = choices.iter().map(|links| links.iter().filter_map(|topic| topics.get(topic)).flatten().copied().collect::<Vec<u32>>());
        let mut out = FxHashSet::default();
        for group in topics.values().cloned().chain(linked) {
            let members = || group.iter().filter_map(|info| Some((*info, lines.get(info)?)));
            for (_, (races, rest)) in members() {
                if races.is_none() {
                    continue;
                }
                let alike: Vec<_> = members().filter_map(|(info, (races, other))| Some((info, races.as_ref().filter(|_| other == rest)?))).collect();
                let covered = self.all.iter().all(|race| alike.iter().any(|(_, races)| races.contains(race)));
                let open = members().any(|(_, (races, other))| races.is_none() && other.is_subset(rest));
                if covered && !open {
                    let first = self.humans[0];
                    out.extend(alike.iter().filter(|(_, races)| races.contains(&first)).map(|(info, _)| *info));
                }
            }
        }
        out
    }

    fn admit_the_unmarked(&self, c: &mut Cand) {
        let is_default = c.source_sig == *b"INFO" && self.default_lines.contains(&c.source.local);
        let condition = |sub: &Sub| matches!(&sub.sig, b"CTDA" | b"CIS1" | b"CIS2");
        // Last list first, so the rows ahead keep their places.
        let mut end = c.rec.subs.len();
        while end > 0 {
            if !condition(&c.rec.subs[end - 1]) {
                end -= 1;
                continue;
            }
            let start = c.rec.subs[..end].iter().rposition(|sub| !condition(sub)).map_or(0, |at| at + 1);
            self.admit_in_list(c, start, end, is_default);
            if start > 0 && c.rec.subs[start - 1].sig == *b"CITC" && c.rec.subs[start - 1].data.len() == 4 {
                let count = c.rec.subs[start..].iter().take_while(|sub| condition(sub)).filter(|sub| sub.sig == *b"CTDA").count();
                c.rec.subs[start - 1].data = (count as u32).to_le_bytes().to_vec();
            }
            end = start;
        }
    }

    fn admit_in_list(&self, c: &mut Cand, start: usize, end: usize, is_default: bool) {
        let test = |rec: &TRec, at: usize| {
            let d = &rec.subs[at].data;
            let race = rec.sites_in(at).find_map(|site| match site.kind {
                SiteKind::FormRef(key) if site.off == 12 && self.all.contains(&key) => Some(key),
                _ => None,
            })?;
            let run_on = word(d, 20);
            let subject = run_on == RUN_ON_TARGET || (run_on == RUN_ON_REFERENCE && word(d, 24) == PLAYER);
            (subject && d[8..10] == GET_IS_RACE.to_le_bytes()).then_some((race, race_comparison(d)?, run_on))
        };
        let list = clauses(c.rec.subs.iter().enumerate().take(end).skip(start));
        for run_on in [RUN_ON_TARGET, RUN_ON_REFERENCE] {
            let denied: Vec<(usize, FormKey)> = list
                .iter()
                .filter_map(|clause| match (clause.as_slice(), test(&c.rec, clause[0])) {
                    (&[at], Some((race, false, on))) if on == run_on => Some((at, race)),
                    _ => None,
                })
                .collect();
            let is_denied = |race: &FormKey| denied.iter().any(|(_, denied)| denied == race);
            let rest: Vec<FormKey> = self.all.iter().filter(|race| !is_denied(race)).copied().collect();
            if self.humans.iter().all(is_denied) && !rest.is_empty() {
                let last = *list.last().unwrap().last().unwrap();
                c.rec.subs[last].data[0] &= !OR;
                for (i, race) in rest.iter().enumerate().rev() {
                    let or = if i + 1 < rest.len() { OR } else { 0 };
                    self.insert_test(c, denied[0].0, end, *race, 1.0, or);
                }
            }
        }
        for clause in list.iter().rev() {
            // A creature is in no marker either, so only the player is taken for a human.
            let named: Option<Vec<FormKey>> =
                clause.iter().map(|&at| test(&c.rec, at).filter(|t| t.1 && t.2 == RUN_ON_REFERENCE).map(|t| t.0)).collect();
            let Some(named) = named else { continue };
            if !is_default && !self.humans.iter().all(|race| named.contains(race)) {
                continue;
            }
            let after = clause.last().unwrap() + 1;
            for race in self.all.iter().rev().filter(|race| !named.contains(race)) {
                self.insert_test(c, clause[0], after, *race, 0.0, 0);
            }
            for &at in clause.iter().rev() {
                c.rec.remove_sub(at);
                c.kinds.remove(at);
            }
        }
    }

    fn insert_test(&self, c: &mut Cand, like: usize, at: usize, race: FormKey, value: f32, or: u8) {
        let mut sub = c.rec.subs[like].clone();
        sub.data[0] = or;
        sub.data[4..8].copy_from_slice(&value.to_le_bytes());
        let sites: Vec<Site> = c.rec.sites_in(like).cloned().collect();
        let kind = c.kinds[like];
        c.rec.insert_sub(at, sub);
        c.kinds.insert(at, kind);
        for site in sites {
            let key = match site.kind {
                SiteKind::FormRef(_) if site.off == 12 => race,
                SiteKind::FormRef(key) => key,
                SiteKind::LStr(_) => continue,
            };
            c.rec.set_form_ref(at, site.off as usize, key);
        }
    }
}

/// A `pre` step: `GetIsRace` on a race with a marker tests the marker. Both functions return 0 or 1, so the comparison
/// and the run-on stay.
pub fn rewrite_conditions(world: &World, races: &PlayerRaces, c: &mut Cand) -> Outcome {
    if races.humans.first().is_some_and(|race| world.mapper.contains_key(&marker_key(world, *race))) {
        races.admit_the_unmarked(c);
    }
    let source = world.names.get(&world.source.name);
    for site in &mut c.rec.sites {
        let SiteKind::FormRef(race) = &mut site.kind else { continue };
        let sub = &mut c.rec.subs[site.sub as usize];
        if site.off != 12 || sub.sig != *b"CTDA" || sub.data.get(8..10) != Some(&GET_IS_RACE.to_le_bytes()) || Some(race.plugin) != source {
            continue;
        }
        let marker = marker_key(world, *race);
        if world.mapper.contains_key(&marker) {
            sub.data[8..10].copy_from_slice(&GET_IN_FACTION.to_le_bytes());
            *race = marker;
        }
    }
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::default::Decoder;
    use crate::driver::mapper::EidIndex;
    use crate::driver::mapper_options;
    use crate::world::RunConfig;
    use conv_core::plugin::{Plugin, Rec};

    const NORD: u32 = 0x013746;
    const WEREWOLF: u32 = 0x0CDD84;

    fn ctda(function: u16, flags: u8, value: f32, race: u32, run_on: u32, reference: u32) -> Sub {
        let mut data = vec![0; 32];
        data[0] = flags;
        data[4..8].copy_from_slice(&value.to_le_bytes());
        data[8..10].copy_from_slice(&function.to_le_bytes());
        data[12..16].copy_from_slice(&race.to_le_bytes());
        data[20..24].copy_from_slice(&run_on.to_le_bytes());
        data[24..28].copy_from_slice(&reference.to_le_bytes());
        Sub { sig: *b"CTDA", data }
    }

    fn world(markers: bool) -> World {
        let race = |form_id| Rec { sig: *b"RACE", flags: 0, form_id, version_control: 0, form_version: 44, version2: 0, subs: vec![] };
        let source = Plugin::from_records("Skyrim.esm", &[], &[race(NORD), race(WEREWOLF)]).unwrap();
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: true };
        let mut world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        if markers {
            let mut state = MapperState::new(mapper_options(&world), Arc::new(EidIndex::default()));
            let nord = world.source_key(NORD).unwrap();
            let records = seed(&mut world, &mut state, &[(nord, "NordRace".into())]).unwrap();
            assert_eq!(records[0].0.subs[0].data, b"B21_Race_NordRace\0");
        }
        world
    }

    fn rewritten(world: &World, sig: &[u8; 4], sub: Sub) -> (u16, FormKey, f32, u8, u32, u32) {
        let rec = Rec { sig: *sig, flags: 0, form_id: 0x800, version_control: 0, form_version: 44, version2: 0, subs: vec![sub] };
        let decoded = Decoder::new(world).decode(world, &rec);
        let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        rewrite_conditions(world, &PlayerRaces::new(world, Vec::new(), Vec::new()), &mut c);
        let d = &c.rec.subs[0].data;
        let word = |at: usize| u32::from_le_bytes(d[at..at + 4].try_into().unwrap());
        let key = c.rec.sites.iter().find_map(|s| match &s.kind { SiteKind::FormRef(k) if s.off == 12 => Some(*k), _ => None }).unwrap();
        (u16::from_le_bytes([d[8], d[9]]), key, f32::from_bits(word(4)), d[0], word(20), word(24))
    }

    #[test]
    fn race_tests_become_marker_tests_on_every_subject() {
        let world = world(true);
        let marker = marker_key(&world, world.source_key(NORD).unwrap());
        for sig in [b"INFO", b"SPEL", b"PACK", b"MGEF", b"PERK", b"QUST", b"IDLE"] {
            assert_eq!(rewritten(&world, sig, ctda(GET_IS_RACE, 0, 1.0, NORD, 0, 0)), (GET_IN_FACTION, marker, 1.0, 0, 0, 0), "subject");
            assert_eq!(rewritten(&world, sig, ctda(GET_IS_RACE, 0x21, 1.0, NORD, 1, 0)), (GET_IN_FACTION, marker, 1.0, 0x21, 1, 0), "!= 1 OR on the target");
            assert_eq!(rewritten(&world, sig, ctda(GET_IS_RACE, 0, 0.0, NORD, 2, 0x14)), (GET_IN_FACTION, marker, 0.0, 0, 2, 0x14), "player");
            assert_eq!(rewritten(&world, sig, ctda(GET_PC_IS_RACE, 0, 1.0, NORD, 0, 0)), (GET_IN_FACTION, marker, 1.0, 0, 2, 0x14), "GetPCIsRace");
        }
    }

    const RACES: [&str; 10] = ["Nord", "Imperial", "Breton", "Redguard", "HighElf", "WoodElf", "DarkElf", "Orc", "Argonian", "Khajiit"];
    const EMBASSY_DISGUISE: u16 = 182;

    fn race(i: usize) -> u32 {
        0x100 + i as u32
    }

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, flags: 0, form_id, version_control: 0, form_version: 44, version2: 0, subs }
    }

    fn link(topic: u32) -> Sub {
        Sub { sig: *b"TCLT", data: topic.to_le_bytes().to_vec() }
    }

    fn pc(i: usize) -> Sub {
        ctda(GET_PC_IS_RACE, 0, 1.0, race(i), 0, 0)
    }

    fn any_of(rows: Vec<Sub>) -> Vec<Sub> {
        // Skyrim leaves OR on the last row too.
        rows.into_iter().map(|mut sub| { sub.data[0] |= OR; sub }).collect()
    }

    fn player_world(records: &[Rec], topics: &[(u32, u32)]) -> (World, PlayerRaces) {
        let mut all: Vec<Rec> = (0..10).map(|i| rec(b"RACE", race(i), vec![])).collect();
        all.extend_from_slice(records);
        let source = Plugin::from_records("Skyrim.esm", &[], &all).unwrap();
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: true };
        let mut world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let mut state = MapperState::new(mapper_options(&world), Arc::new(EidIndex::default()));
        let keys: Vec<FormKey> = (0..10).map(|i| world.source_key(race(i)).unwrap()).collect();
        let named: Vec<_> = keys.iter().copied().zip(RACES.map(String::from)).collect();
        seed(&mut world, &mut state, &named).unwrap();
        let mut races = PlayerRaces::new(&world, keys[..4].to_vec(), keys[4..].to_vec());
        races.default_lines = races.find_default_lines(&world, topics.iter().copied().collect());
        (world, races)
    }

    fn passes(world: &World, races: &PlayerRaces, record: &Rec, marker: Option<usize>) -> bool {
        let decoded = Decoder::new(world).decode(world, record);
        let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        rewrite_conditions(world, races, &mut c);
        assert_eq!(c.rec.subs.len(), c.kinds.len());
        clauses(c.rec.subs.iter().enumerate()).iter().all(|clause| {
            clause.iter().any(|&at| {
                let d = &c.rec.subs[at].data;
                if d[8..10] != GET_IN_FACTION.to_le_bytes() {
                    return true;
                }
                let tested = c.rec.sites_in(at).find_map(|s| match s.kind { SiteKind::FormRef(k) if s.off == 12 => Some(k.local), _ => None });
                let value = f32::from(u8::from(tested == marker.map(race)));
                (value == f32::from_bits(word(d, 4))) == (d[0] >> 5 == 0)
            })
        })
    }

    fn passing(world: &World, races: &PlayerRaces, records: &[Rec], marker: Option<usize>) -> Vec<u32> {
        records.iter().filter(|r| passes(world, races, r, marker)).map(|r| r.form_id).collect()
    }

    #[test]
    fn a_player_without_a_marker_gets_a_choice_or_scene_topic_line_unless_some_race_lacks_one() {
        let gianna = || ctda(72, 0, 1.0, 0x999, 0, 0);
        let mut records = vec![rec(b"INFO", 0x300, (0..10).map(|i| link(0x500 + i)).collect())];
        records.extend((0..10).map(|i| rec(b"INFO", 0x400 + i as u32, vec![pc(i), gianna()])));
        let topics: Vec<_> = (0..10).map(|i| (0x400 + i, 0x500 + i)).collect();
        let (world, races) = player_world(&records, &topics);
        assert_eq!(passing(&world, &races, &records[1..], None), [0x400]);
        for i in 0..10 {
            assert_eq!(passing(&world, &races, &records[1..], Some(i)), [0x400 + i as u32]);
        }
        // A choice any player has: nobody needs another's.
        records[0].subs.push(link(0x50A));
        records.push(rec(b"INFO", 0x40A, vec![gianna()]));
        let (world, races) = player_world(&records, &[topics, vec![(0x40A, 0x50A)]].concat());
        assert_eq!(passing(&world, &races, &records[1..], None), [0x40A]);
        {
            let mut records: Vec<Rec> = (0..10).rev().map(|i| rec(b"INFO", 0x400 + i as u32, vec![pc(i)])).collect();
            let topics: Vec<_> = (0..10).map(|i| (0x400 + i, 0x500)).collect();
            let (world, races) = player_world(&records, &topics);
            assert_eq!(passing(&world, &races, &records, None), [0x400]);
            assert_eq!(passing(&world, &races, &records, Some(6)), [0x406]);
            records.remove(0);
            let (world, races) = player_world(&records, &topics);
            assert_eq!(passing(&world, &races, &records, None), [0u32; 0]);
        }
    }

    /// The embassy's packages: one for disguised humans, one for elves, none for the rest.
    #[test]
    fn a_player_without_a_marker_is_human_where_a_test_names_every_human_race() {
        let player = |i| ctda(GET_IS_RACE, 0, 1.0, race(i), 2, PLAYER);
        let disguised = || ctda(EMBASSY_DISGUISE, 0, 1.0, 0x999, 2, PLAYER);
        let pack = |id, rows| rec(b"PACK", id, [vec![disguised()], any_of(rows)].concat());
        let records = [pack(0x400, vec![player(2), player(3), player(1), player(0)]), pack(0x401, vec![player(5), player(6)]), pack(0x402, vec![player(0), player(1)])];
        let (world, races) = player_world(&records, &[]);
        assert_eq!(passing(&world, &races, &records, None), [0x400]);
        assert_eq!(passing(&world, &races, &records, Some(0)), [0x400, 0x402]);
        assert_eq!(passing(&world, &races, &records, Some(5)), [0x401]);
        assert_eq!(passing(&world, &races, &records, Some(7)), [0u32; 0]);
        let count = |n: u32| Sub { sig: *b"CITC", data: n.to_le_bytes().to_vec() };
        let branches = [vec![count(0), count(4)], any_of((0..4).map(player).collect()), vec![count(1), disguised()]].concat();
        let decoded = Decoder::new(&world).decode(&world, &rec(b"PACK", 0x403, branches));
        let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        rewrite_conditions(&world, &races, &mut c);
        let counts: Vec<u32> = c.rec.subs.iter().filter(|s| s.sig == *b"CITC").map(|s| word(&s.data, 0)).collect();
        assert_eq!(counts, [0, 6, 1]);
    }

    /// "You thieving little elf!" excludes every race but the elves.
    #[test]
    fn a_player_without_a_marker_is_not_what_a_line_leaves_after_every_human_race() {
        let not = |i, run_on, reference| ctda(GET_IS_RACE, 0, 0.0, race(i), run_on, reference);
        let mut elf: Vec<Sub> = [8, 2, 1, 9, 0, 7, 3].map(|i| not(i, 1, 0)).to_vec();
        elf.push(ctda(72, OR, 1.0, 0x999, 0, 0));
        let records = [
            rec(b"INFO", 0x400, elf),
            rec(b"INFO", 0x401, (0..4).map(|i| not(i, 2, PLAYER)).collect()),
            rec(b"INFO", 0x402, vec![not(0, 2, PLAYER)]),
        ];
        let (world, races) = player_world(&records, &[]);
        assert_eq!(passing(&world, &races, &records, None), [0x402]);
        assert_eq!(passing(&world, &races, &records, Some(0)), [0u32; 0]);
        assert_eq!(passing(&world, &races, &records, Some(5)), [0x400, 0x401, 0x402]);
        assert_eq!(passing(&world, &races, &records, Some(7)), [0x401, 0x402]);
    }
}
