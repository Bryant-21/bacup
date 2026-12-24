use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, Warning, World};

use super::super::fields::{Entry, edit};

/// Every Oblivion NPC is FO4's HumanRace, as the Skyrim pair's humanoids are (a copied TES4 RACE has no FO4 skeleton,
/// graph or `DATA`); `convert_face` gives it its race's head, ears and skin. The source `RACE` stays unmapped: mapped to
/// HumanRace, every `GetIsRace <race>` dialogue row would hold for everyone and win over the generic lines.
const FO4_HUMAN_RACE: u32 = 0x013746;
const DELETED: u32 = 0x20;

/// What an Oblivion race gives each of its NPCs besides the look: `RACE.DATA` male/female height (after 7 skill boosts
/// and 2 unused bytes; TES4 NPCs have no height of their own) and the race's spells (abilities such as resistances and
/// powers, which the engine adds to every actor of the race), as raw `SPLO` payloads.
fn race_traits(world: &World, race: u32, female: bool) -> (Option<f32>, Vec<Vec<u8>>) {
    let Some(record) = world.source.read(race).filter(|r| r.sig == *b"RACE") else { return (None, Vec::new()) };
    let at = if female { 20 } else { 16 };
    let height = record.first(b"DATA").and_then(|data| data.get(at..at + 4)).map(|h| f32::from_le_bytes(h.try_into().unwrap()));
    let spells = record.subs.iter().filter(|s| s.sig == *b"SPLO" && s.data.len() == 4).map(|s| s.data.clone()).collect();
    (height.filter(|h| h.is_finite() && *h > 0.0), spells)
}

/// TES4 AI values run 0-100. FO4 aggression is 0 (unaggressive) to 3 (frenzied), where 2 also attacks neutrals.
pub fn fo4_aggression(aggression: u8) -> u8 {
    if aggression >= 100 { 2 } else if aggression >= 50 { 1 } else { 0 }
}

/// FO4 confidence is 0 (cowardly) to 4 (foolhardy).
pub fn fo4_confidence(confidence: u8) -> u8 {
    (confidence / 25).min(4)
}

/// `ACBS`: the level follows the player's, between the record's minimum and maximum.
const PLAYER_LEVEL: u32 = 0x80;

/// TES4 responsibility as FO4 morality, 0 (any crime) to 3 (no crime).
pub fn fo4_morality(responsibility: u8) -> u8 {
    if responsibility >= 100 { 3 } else { 0 }
}

pub fn lower(world: &World, c: &mut Cand) -> Outcome {
    match &c.rec.sig {
        b"CREA" | b"ACRE" => return Outcome::fail("Oblivion creature requires a matching Animation Bridge skeleton, race and behavior profile"),
        b"ACHR" => return placed(world, c),
        b"NPC_" => {}
        _ => return Outcome::KEEP,
    }
    let starts_dead = c.rec.flags & 0x80000 != 0;
    let source_npc = c.source;
    let result = edit(c, |entries| -> Result<(), String> {
        let bytes = |sig: &[u8; 4], len: usize| -> Result<Vec<u8>, String> {
            let matches: Vec<_> = entries.iter().filter(|e| e.is(sig)).collect();
            match matches.as_slice() {
                [entry] if entry.data.len() == len => Ok(entry.data.clone()),
                _ => Err(format!("Oblivion NPC_ requires one {} of {len} bytes", String::from_utf8_lossy(sig))),
            }
        };
        let source = bytes(b"ACBS", 16)?;
        let stats = bytes(b"DATA", 33)?;
        let ai = bytes(b"AIDT", 12)?;
        let flags = u32::from_le_bytes(source[..4].try_into().unwrap());
        let mut acbs = vec![0; 20];
        let target_flags = (flags & (1 | 2 | 8 | 16 | PLAYER_LEVEL | 0x2000 | 0x4000)) | if starts_dead { 0x04000000 } else { 0 };
        acbs[..4].copy_from_slice(&target_flags.to_le_bytes());
        // TES4 adds an offset (mostly -5 to 10) to the player's level where FO4 multiplies it by thousandths: it follows without the offset.
        let level = if flags & PLAYER_LEVEL != 0 { 1000 } else { i16::from_le_bytes(source[10..12].try_into().unwrap()).max(1) as u16 };
        acbs[6..8].copy_from_slice(&level.to_le_bytes());
        acbs[8..12].copy_from_slice(&source[12..16]);
        let mut aidt = vec![0; 24];
        aidt[0] = fo4_aggression(ai[0]);
        aidt[1] = fo4_confidence(ai[1]);
        aidt[2] = ai[2];
        aidt[3] = fo4_morality(ai[3]);
        let mut dnam = vec![0; 8];
        dnam[..2].copy_from_slice(&stats[21..23]);
        dnam[2..4].copy_from_slice(&source[6..8]);
        let fo4 = |local| FormKey { plugin: world.names.get("Fallout4.esm").unwrap(), local };
        let voice = super::voices::voice_types(world).and_then(|voices| voices.by_npc.get(&source_npc)).copied()
            .unwrap_or_else(|| fo4(if flags & 1 != 0 { 0x013ADD } else { 0x013AD2 }));
        let raw = |e: &Entry| <[u8; 4]>::try_from(e.data.as_slice()).ok().map(u32::from_le_bytes);
        let class = entries.iter().find(|e| e.is(b"CNAM")).and_then(raw)
            .filter(|raw| world.source.read(*raw).is_some_and(|r| r.sig == *b"CLAS")).and_then(|raw| world.source_key(raw))
            .unwrap_or_else(|| fo4(0x01326B));
        let (height, race_spells) = entries.iter().find(|e| e.is(b"RNAM")).and_then(raw)
            .map_or((None, Vec::new()), |race| race_traits(world, race, flags & 1 != 0));
        entries.retain(|e| matches!(&e.sig, b"EDID" | b"FULL" | b"CNTO" | b"SPLO" | b"PKID" | b"SNAM" | b"INAM"));
        for (sig, target) in [(b"SNAM", b"FACT"), (b"INAM", b"LVLI")] {
            entries.retain(|e| !e.is(sig) || e.data.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .and_then(|raw| world.source.read(raw)).is_some_and(|r| r.sig == *target && r.flags & DELETED == 0));
        }
        entries.retain(|e| !e.is(b"PKID") || raw(e).and_then(|raw| world.source.read(raw)).is_some_and(|r| r.sig == *b"PACK" && r.flags & DELETED == 0));
        for spell in race_spells {
            if !entries.iter().any(|e| e.is(b"SPLO") && e.data == spell) { entries.push(Entry::bytes(b"SPLO", &spell)); }
        }
        for entry in entries.iter_mut().filter(|e| e.is(b"SNAM")) {
            super::size(entry, 8)?;
            super::embedded_reference(world, entry, 0);
            // FO4's row ends at the rank byte.
            entry.data.truncate(5);
        }
        for entry in entries.iter_mut().filter(|e| e.is(b"CNTO") || e.is(b"SPLO")) {
            super::size(entry, if entry.is(b"CNTO") { 8 } else { 4 })?;
            super::embedded_reference(world, entry, 0);
        }
        let spells = entries.iter().filter(|e| e.is(b"SPLO")).count() as u32;
        if spells > 0 { entries.push(Entry::uint(b"SPCT", spells)); }
        entries.extend(super::progression::npc_properties(world, &stats));
        entries.extend([
            Entry::bytes(b"OBND", &[0; 12]),
            Entry::fitted(b"ACBS", acbs, &[]),
            Entry::fk(b"RNAM", fo4(FO4_HUMAN_RACE)),
            Entry::fk(b"CNAM", class),
            Entry::fk(b"VTCK", voice),
            Entry::fitted(b"AIDT", aidt, &[]),
            Entry::bytes(b"DATA", &[]),
            Entry::fitted(b"DNAM", dnam, &[]),
            Entry::uint(b"COCT", entries.iter().filter(|e| e.is(b"CNTO")).count() as u32),
        ]);
        if let Some(height) = height {
            entries.extend([b"NAM6", b"NAM4"].map(|sig| Entry::fitted(sig, height.to_le_bytes().to_vec(), &[])));
        }
        Ok(())
    });
    match result {
        Err(error) => Outcome::fail(error),
        Ok(()) => {
            c.rec.flags &= !(0x400 | 0x80000);
            Outcome { warnings: vec![Warning::new("oblivion_npc_preview", "FO4 human actor template retains name, sex, health, supported inventory, factions, death item and packages. Source appearance, races and spells are incomplete")], ..Outcome::KEEP }
        }
    }
}

fn placed(world: &World, c: &mut Cand) -> Outcome {
    let result = edit(c, |entries| -> Result<(), String> {
        for (sig, len) in [(b"NAME", 4), (b"DATA", 24)] {
            let matches: Vec<_> = entries.iter().filter(|e| e.is(sig)).collect();
            if matches.len() != 1 { return Err(format!("ACHR requires one {}", String::from_utf8_lossy(sig))); }
            super::size(matches[0], len)?;
        }
        entries.retain(|e| matches!(&e.sig, b"EDID" | b"NAME" | b"DATA" | b"XSCL" | b"XESP" | b"XOWN" | b"XRNK" | b"XGLB"));
        if let Some(transform) = entries.iter_mut().find(|e| e.is(b"DATA")) { transform.kind = Kind::Fitted; }
        // A `struct:` left as bytes keeps index 00, which the struct sweep reads as a Fallout4.esm ref (as REFR XESP).
        for parent in entries.iter_mut().filter(|e| e.is(b"XESP")) {
            super::size(parent, 8)?;
            super::embedded_reference(world, parent, 0);
        }
        Ok(())
    });
    match result { Ok(()) => Outcome::KEEP, Err(error) => Outcome::fail(error) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::default::Decoder;
    use conv_translate::driver::mapper::{EidIndex, MapperOptions, MapperState};
    use conv_translate::world::{RunConfig, Verdict};
    use rustc_hash::FxHashMap;

    #[test]
    fn placed_actor_enable_parent_is_bound_to_its_own_plugin() {
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let parent = [0x0001_2345u32.to_le_bytes().as_slice(), &[1, 0, 0, 0]].concat();
        let achr = Rec { sig: *b"ACHR", form_id: 0x800, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: vec![sub(b"NAME", 0x0000_0900u32.to_le_bytes().to_vec()), sub(b"XESP", parent), sub(b"DATA", vec![0; 24])] };
        let plugin = Plugin::from_records("Oblivion.esm", &[], &[achr.clone()]).unwrap();
        let world = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "ImperialCity.esm".into(), target_localized: false }, Arc::new(plugin), false, FxHashMap::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &achr);
        let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        assert_eq!(lower(&world, &mut c).verdict, Verdict::Keep);
        let xesp = c.rec.subs.iter().position(|s| s.sig == *b"XESP").unwrap() as u32;
        let bound = c.rec.sites.iter().find(|s| s.sub == xesp && s.off == 0).map(|s| &s.kind);
        assert!(matches!(bound, Some(SiteKind::FormRef(key)) if key.local == 0x01_2345 && world.names.name(key.plugin) == "Oblivion.esm"), "{bound:?}");
    }

    #[test]
    fn npcs_keep_their_race_height_spells_and_player_level() {
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let rec = |sig: &[u8; 4], form_id: u32, subs| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs };
        // HighElf: 7 skill boosts, 2 unused, male height 1.1, female 1.05, weights, flags; two racial spells.
        let data = [vec![0; 16], [1.1f32, 1.05, 1.0, 0.9].iter().flat_map(|v| v.to_le_bytes()).collect(), vec![1, 0, 0, 0]].concat();
        let race = rec(b"RACE", 0x801, vec![sub(b"EDID", b"HighElf\0".to_vec()), sub(b"SPLO", 0x804u32.to_le_bytes().to_vec()),
            sub(b"SPLO", 0x805u32.to_le_bytes().to_vec()), sub(b"DATA", data)]);
        let npc = |form_id, flags: u32| rec(b"NPC_", form_id, vec![
            // Level -2, minimum 5, maximum 15.
            sub(b"ACBS", [flags.to_le_bytes().to_vec(), vec![0; 6], vec![0xFE, 0xFF, 5, 0, 15, 0]].concat()),
            sub(b"RNAM", 0x801u32.to_le_bytes().to_vec()),
            sub(b"SPLO", 0x805u32.to_le_bytes().to_vec()),
            sub(b"DATA", vec![0; 33]),
            sub(b"AIDT", vec![0; 12]),
        ]);
        let spell = |form_id| rec(b"SPEL", form_id, vec![]);
        let (male, female) = (npc(0x802, 0), npc(0x803, 1 | PLAYER_LEVEL));
        let plugin = Plugin::from_records("Oblivion.esm", &[], &[race, male.clone(), female.clone(), spell(0x804), spell(0x805)]).unwrap();
        let mut world = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "Oblivion.esm".into(), target_localized: false }, Arc::new(plugin), false, FxHashMap::default(), vec![], vec![]).unwrap();
        world.names.intern("Fallout4.esm");

        for (npc, height, level) in [(male, 1.1f32, 1u16), (female, 1.05, 1000)] {
            let decoded = Decoder::new(&world).decode(&world, &npc);
            let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            assert_eq!(lower(&world, &mut c).verdict, Verdict::Keep);
            let sub = |sig: &[u8; 4]| c.rec.subs.iter().position(|s| s.sig == *sig);
            for sig in [b"NAM6", b"NAM4"] {
                let value = sub(sig).map(|at| f32::from_le_bytes(c.rec.subs[at].data[..4].try_into().unwrap()));
                assert_eq!(value, Some(height), "{}", String::from_utf8_lossy(sig));
            }
            let acbs = &c.rec.subs[sub(b"ACBS").unwrap()].data;
            assert_eq!((acbs[0] & 0x80 != 0, &acbs[6..12]), (level == 1000, [level, 5, 15].map(u16::to_le_bytes).concat().as_slice()), "once the player's level, or its own");
            let race = c.rec.subs.iter().find(|s| s.sig == *b"RNAM").map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap()));
            assert_eq!(race, Some(FO4_HUMAN_RACE));
            let spells: Vec<u32> = c.rec.sites.iter().filter(|s| c.rec.subs[s.sub as usize].sig == *b"SPLO")
                .filter_map(|s| match &s.kind { SiteKind::FormRef(key) => Some(key.local), _ => None }).collect();
            assert_eq!(spells, [0x805, 0x804]);
            let count = sub(b"SPCT").map(|at| u32::from_le_bytes(c.rec.subs[at].data[..4].try_into().unwrap()));
            assert_eq!(count, Some(2));
        }
    }

    #[test]
    fn npcs_keep_their_factions_death_item_and_voice() {
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let rec = |sig: &[u8; 4], form_id: u32, subs| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs };
        let member = |faction: u32, rank: u8| sub(b"SNAM", [faction.to_le_bytes().as_slice(), &[rank, 0x73, 0x74, 0x75]].concat());
        let npc = rec(b"NPC_", 0x802, vec![sub(b"ACBS", vec![0; 16]), member(0x803, 2), member(0x999, 1), sub(b"INAM", 0x804u32.to_le_bytes().to_vec()),
            sub(b"RNAM", 0x801u32.to_le_bytes().to_vec()), sub(b"DATA", vec![0; 33]), sub(b"AIDT", vec![0; 12])]);
        let race = rec(b"RACE", 0x801, vec![sub(b"EDID", b"HighElf\0".to_vec()), sub(b"FULL", b"High Elf\0".to_vec())]);
        let plugin = Plugin::from_records("Oblivion.esm", &[], &[race, npc.clone(), rec(b"FACT", 0x803, vec![]), rec(b"LVLI", 0x804, vec![])]).unwrap();
        let mut world = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "Oblivion.esm".into(), target_localized: false }, Arc::new(plugin), false, FxHashMap::default(), vec![], vec![]).unwrap();
        world.names.intern("Fallout4.esm");
        let (source, fallout4) = (world.names.get("Oblivion.esm").unwrap(), world.names.get("Fallout4.esm").unwrap());
        let options = MapperOptions { source, output: source, target_masters: vec![fallout4], preserve_source_ids: true, plugin_names: world.names.names().into(), ..MapperOptions::default() };
        let mut state = MapperState::new(options, Arc::new(EidIndex::default()));
        super::super::voices::seed(&mut world, &mut state).unwrap();

        let decoded = Decoder::new(&world).decode(&world, &npc);
        let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        assert_eq!(lower(&world, &mut c).verdict, Verdict::Keep);
        let rows: Vec<_> = c.rec.subs.iter().enumerate().filter(|(_, s)| s.sig == *b"SNAM").collect();
        assert_eq!(rows.len(), 1, "a membership in no faction record is left out");
        assert_eq!((rows[0].1.data.len(), rows[0].1.data[4]), (5, 2));
        let form = |sig: &[u8; 4]| c.rec.sites.iter().find(|s| c.rec.subs[s.sub as usize].sig == *sig)
            .and_then(|s| match &s.kind { SiteKind::FormRef(key) => Some(*key), _ => None });
        assert_eq!((form(b"SNAM").map(|k| k.local), form(b"INAM").map(|k| k.local)), (Some(0x803), Some(0x804)));
        let voice = form(b"VTCK").unwrap();
        assert_eq!(world.mapper.get(&voice), Some(&voice), "the sweep nulls a generated key that no mapping knows");
    }

    /// `OBLIVION_DATA=<the remaster's ObvData/Data> cargo test -p conv_rules_legacy --lib npcs_keep_their_packages -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads the installed Oblivion.esm"]
    fn npcs_keep_their_packages_in_order() {
        let path = std::path::PathBuf::from(std::env::var("OBLIVION_DATA").expect("OBLIVION_DATA must be set")).join("Oblivion.esm");
        let plugin = Arc::new(Plugin::open(&path).unwrap());
        let mut world = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "Oblivion.esm".into(), target_localized: false }, plugin.clone(), false, FxHashMap::default(), vec![], vec![]).unwrap();
        world.names.intern("Fallout4.esm");
        let decoder = Decoder::new(&world);
        let (mut npcs, mut with_packages, mut source_links, mut links) = (0, 0, 0, 0);
        for &id in plugin.form_ids(b"NPC_") {
            let npc = plugin.read(id).unwrap();
            let source: Vec<_> = npc.subs.iter().filter(|s| s.sig == *b"PKID")
                .map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())).collect();
            source_links += source.len();
            let expected: Vec<_> = source.iter().filter_map(|raw| world.source_key(*raw)).collect();
            let decoded = decoder.decode(&world, &npc);
            let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            if lower(&world, &mut c).verdict != Verdict::Keep { continue }
            let kept: Vec<_> = c.rec.sites.iter().filter(|s| c.rec.subs[s.sub as usize].sig == *b"PKID")
                .filter_map(|s| match &s.kind { SiteKind::FormRef(key) => Some(*key), _ => None }).collect();
            assert_eq!(kept, expected, "{id:08X}");
            npcs += 1;
            with_packages += usize::from(!kept.is_empty());
            links += kept.len();
        }
        eprintln!("{with_packages} of {npcs} NPCs carry {links} of {source_links} links");
        assert!(npcs > 0 && links == source_links);
    }
}
