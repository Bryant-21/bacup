//! Skyrim's side of race origins (`crate::race_origins`): each NPC's race marker and height, and the catalog of races
//! the player can pick. Every Skyrim humanoid is FO4's HumanRace (or HumanChildRace), so both would be lost.

use std::collections::HashMap;

use conv_core::error::ConversionError;
use conv_legacy_model::formkey_mapper::MapperState;
use conv_legacy_model::ids::FormKey;
use conv_legacy_model::sym::StringInterner;

use super::npc_templates;
use super::raw::{self, RawRecord, f32_at};
use crate::game::Game;
use crate::race_origins::{Height, Origin, OriginCatalog, marker};
use crate::run::ConversionRun;

const TRAITS: u16 = 0x1;
const FACTIONS: u16 = 0x4;
const FEMALE: u32 = 0x1;

/// (origin id, name, source race)
const ORIGINS: [(&str, &str, &str); 10] = [
    ("nord", "Nord", "NordRace"),
    ("imperial", "Imperial", "ImperialRace"),
    ("breton", "Breton", "BretonRace"),
    ("redguard", "Redguard", "RedguardRace"),
    ("high_elf", "High Elf", "HighElfRace"),
    ("wood_elf", "Wood Elf", "WoodElfRace"),
    ("dark_elf", "Dark Elf", "DarkElfRace"),
    ("orc", "Orc", "OrcRace"),
    ("khajiit", "Khajiit", "KhajiitRace"),
    ("argonian", "Argonian", "ArgonianRace"),
];

/// The racial abilities FO4 runs as Skyrim does. Out: `RaceBreton` (FO4's magic resistance also weakens helpful effects),
/// `RaceImperial` (a script effect), `AbHighElfMagicka` (magicka is the Skyrim companion's own), `RaceArgonianWaterbreathing`
/// (no strength in Skyrim), `RaceKhajiitClaws` (unclear FO4's fists use the value it raises); the rest are powers.
const ABILITIES: [&str; 5] = ["RaceNord", "RaceRedguard", "RaceWoodElf", "RaceDarkElf", "RaceArgonianResistDisease"];

/// FO4's height of the human race `race`, by [male, female].
fn fo4_heights(race: FormKey, interner: &StringInterner) -> Option<[f32; 2]> {
    if interner.resolve(race.plugin)? != "Fallout4.esm" {
        return None;
    }
    match race.local {
        0x013746 => Some([1.0, 0.98]),
        0x11D83F => Some([0.825, 0.825]),
        _ => None,
    }
}

/// A race's [male, female] height.
fn race_heights(race: &RawRecord) -> Option<[f32; 2]> {
    let data = race.first(b"DATA")?;
    let heights = [f32_at(data, 16)?, f32_at(data, 20)?];
    heights.iter().all(|height| height.is_finite() && *height > 0.0).then_some(heights)
}

/// The race `npc` has in game; none when a leveled template rolls between several.
fn race_of(npc: &RawRecord, sources: &HashMap<FormKey, RawRecord>, interner: &StringInterner) -> Option<FormKey> {
    let mut races = npc_templates::raw_owners(npc, TRAITS, sources, interner).ok()?.into_iter().map(|owner| owner.form_of(b"RNAM"));
    let first = races.next()??;
    races.all(|race| race == Some(first)).then_some(first)
}

/// The marker `record` (an NPC or leveled NPC) hands on to an NPC that takes its factions; none when its entries differ.
fn marker_handed_on(record: &RawRecord, sources: &HashMap<FormKey, RawRecord>, marker_of: &impl Fn(&RawRecord) -> Option<FormKey>) -> Option<Option<FormKey>> {
    let next = |key: Option<FormKey>| marker_handed_on(sources.get(&key?)?, sources, marker_of);
    if record.sig == *b"LVLN" {
        let mut entries = record.all(b"LVLO").filter_map(|data| record.form_at(data, 4)).map(|key| next(Some(key)));
        let first = entries.next()??;
        return entries.all(|entry| entry == Some(first)).then_some(first);
    }
    let both = FACTIONS | TRAITS;
    if npc_templates::raw_template_flags(record).ok()? & both == both { next(record.form_of(b"TPLT")) } else { Some(marker_of(record)) }
}

/// Puts `target` in its race's marker faction and at its race's height. `take_factions` gives it another source NPC's
/// faction lists, for an NPC with a race of its own and a faction template of another (that one's marker would come along at spawn).
pub(super) fn place_race(
    target: &mut RawRecord,
    npc: &RawRecord,
    sources: &HashMap<FormKey, RawRecord>,
    mapper: &MapperState,
    interner: &StringInterner,
    take_factions: impl FnOnce(&mut RawRecord, &RawRecord) -> Result<(), ConversionError>,
) -> Result<(), ConversionError> {
    if npc.sig != *b"NPC_" {
        return Ok(());
    }
    let marker_of = |npc: &RawRecord| race_of(npc, sources, interner).and_then(|race| marker(mapper, race, interner));
    let own = marker_of(npc);
    if npc_templates::raw_template_flags(npc)? & (FACTIONS | TRAITS) == FACTIONS {
        if let Ok([owner]) = npc_templates::raw_owners(npc, FACTIONS, sources, interner).as_deref()
            && npc.form_of(b"TPLT").and_then(|key| marker_handed_on(sources.get(&key)?, sources, &marker_of)) != Some(own)
        {
            take_factions(target, owner)?;
            let (_, config) = target
                .subs
                .iter_mut()
                .find(|(sig, data)| sig == b"ACBS" && data.len() == 20)
                .ok_or(ConversionError::InvalidData("target NPC has no ACBS".into()))?;
            let mut bytes = config.to_vec();
            bytes[14] &= !(FACTIONS as u8);
            *config = bytes.into();
        }
    }
    if let Some(raw) = own.and_then(|own| target.raw_of(own)) {
        target.insert_in_fo4_order(vec![(*b"SNAM", [&raw.to_le_bytes()[..], &[0]].concat().into())]);
    }
    place_height(target, npc, sources, interner)
}

fn place_height(
    target: &mut RawRecord,
    npc: &RawRecord,
    sources: &HashMap<FormKey, RawRecord>,
    interner: &StringInterner,
) -> Result<(), ConversionError> {
    let Some(fo4) = target.form_of(b"RNAM").and_then(|race| fo4_heights(race, interner)) else { return Ok(()) };
    let Some(source) = npc.form_of(b"RNAM").and_then(|race| sources.get(&race)).and_then(race_heights) else { return Ok(()) };
    let sex = (npc_templates::raw_actor_flags(npc)? & FEMALE) as usize;
    let own = npc.first(b"NAM6").and_then(|data| f32_at(data, 0)).filter(|own| own.is_finite() && *own > 0.0).unwrap_or(1.0);
    let height = own * source[sex] / fo4[sex];
    // FO4 rolls between a minimum (NAM6) and a maximum (NAM4).
    target.subs.retain(|(sig, _)| sig != b"NAM6" && sig != b"NAM4");
    for sig in [*b"NAM6", *b"NAM4"] {
        target.insert_in_fo4_order(vec![(sig, height.to_le_bytes().to_vec().into())]);
    }
    Ok(())
}

pub(crate) fn prepare_race_origin_output(run: &ConversionRun) -> Result<Option<OriginCatalog>, ConversionError> {
    if run.source != Game::SkyrimSe || run.target != Game::Fo4 {
        return Ok(None);
    }
    let mapper = run.mapper_state.as_ref().ok_or(ConversionError::InvalidData("Race origin mapper is unavailable".into()))?;
    let output = run.interner.intern(&run.config.output_plugin_name);
    raw::read(run, |reader| {
        let mut races = Vec::new();
        for key in reader.source_keys(*b"RACE") {
            races.push(reader.source(key)?);
        }
        let emitted = |key: Option<FormKey>, sig: &[u8; 4]| {
            key.filter(|key| key.plugin == output && reader.target_sig(*key) == Some(*sig))
        };
        let mut origins = origins(&races, &run.interner, |race| emitted(marker(mapper, race, &run.interner), b"FACT"), |spell| {
            let editor_id = reader.source(spell).ok()?.eid()?;
            let target = emitted(mapper.source_to_target.get(&spell).copied(), b"SPEL")?;
            ABILITIES.contains(&editor_id.as_str()).then_some(target)
        });
        for origin in &mut origins {
            origin.look = run.race_looks.get(origin.id).cloned();
        }
        Ok((!origins.is_empty()).then_some(OriginCatalog { origins }))
    })
}

/// The output's race markers: each race's source editor ID and its marker's object id.
pub(crate) fn race_markers(run: &ConversionRun) -> Result<Vec<(String, u32)>, ConversionError> {
    let Some(mapper) = &run.mapper_state else { return Ok(Vec::new()) };
    let output = run.interner.intern(&run.config.output_plugin_name);
    raw::read(run, |reader| {
        let mut markers = Vec::new();
        for key in reader.source_keys(*b"RACE") {
            if let Some(marker) = marker(mapper, key, &run.interner).filter(|marker| marker.plugin == output)
                && let Some(editor_id) = reader.source(key)?.eid()
            {
                markers.push((editor_id, marker.local));
            }
        }
        Ok(markers)
    })
}

fn origins(
    races: &[RawRecord],
    interner: &StringInterner,
    marker: impl Fn(FormKey) -> Option<FormKey>,
    ability: impl Fn(FormKey) -> Option<FormKey>,
) -> Vec<Origin> {
    let key = |key: FormKey| Some(format!("{:06X}:{}", key.local, interner.resolve(key.plugin)?));
    ORIGINS
        .iter()
        .filter_map(|&(id, name, editor_id)| {
            let race = races.iter().find(|race| !race.deleted() && race.eid().as_deref() == Some(editor_id))?;
            let [male, female] = race_heights(race)?;
            let spells = race.all(b"SPLO").filter_map(|data| race.form_at(data, 0));
            Some(Origin {
                id,
                name,
                marker: key(marker(race.key)?)?,
                height: Height { male, female },
                abilities: spells.filter_map(&ability).filter_map(key).collect(),
                look: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::race_origins;
    use conv_legacy_model::sym::Sym;
    use conv_translate::world::RACE_MARKERS;

    const NORD: u32 = 0x013746;
    const IMPERIAL: u32 = 0x013744;

    struct Fixture {
        interner: StringInterner,
        skyrim: [Sym; 1],
        output: [Sym; 2],
        sources: HashMap<FormKey, RawRecord>,
        mapper: MapperState,
    }

    fn race(files: &[Sym], local: u32, editor_id: &str, heights: [f32; 2], spells: &[u32]) -> RawRecord {
        let mut data = vec![0; 16];
        heights.iter().for_each(|height| data.extend(height.to_le_bytes()));
        let mut subs = vec![(b"EDID", format!("{editor_id}\0").into_bytes()), (b"DATA", data)];
        subs.extend(spells.iter().map(|spell| (b"SPLO", spell.to_le_bytes().to_vec())));
        RawRecord::new(b"RACE", FormKey { local, plugin: files[0] }, subs, files)
    }

    impl Fixture {
        fn new() -> Self {
            let interner = StringInterner::new();
            let skyrim = [interner.intern("Skyrim.esm")];
            let output = [interner.intern("Fallout4.esm"), interner.intern("Out.esm")];
            let mut mapper = MapperState::new(std::iter::empty(), Default::default());
            let markers = interner.intern(RACE_MARKERS);
            for (local, target) in [(NORD, 0xFF0001), (IMPERIAL, 0xFF0002)] {
                mapper.source_to_target.insert(FormKey { local, plugin: markers }, FormKey { local: target, plugin: output[1] });
            }
            let races = [race(&skyrim, NORD, "NordRace", [1.03, 1.03], &[0x0AA020, 0x0E40C3]), race(&skyrim, IMPERIAL, "ImperialRace", [1.0, 0.98], &[])];
            let sources = races.into_iter().map(|race| (race.key, race)).collect();
            Fixture { interner, skyrim, output, sources, mapper }
        }

        fn npc(&mut self, local: u32, race: u32, female: bool, template: Option<(u32, u16)>, faction: u32) -> RawRecord {
            let mut config = vec![0; 24];
            config[0] = female as u8;
            let mut subs = Vec::new();
            if let Some((_, flags)) = template {
                config[18..20].copy_from_slice(&flags.to_le_bytes());
            }
            subs.push((b"ACBS", config));
            subs.push((b"SNAM", [&faction.to_le_bytes()[..], &[0; 4]].concat()));
            subs.push((b"RNAM", race.to_le_bytes().to_vec()));
            if let Some((owner, _)) = template {
                subs.push((b"TPLT", owner.to_le_bytes().to_vec()));
            }
            let npc = RawRecord::new(b"NPC_", FormKey { local, plugin: self.skyrim[0] }, subs, &self.skyrim);
            self.sources.insert(npc.key, npc.clone());
            npc
        }

        /// (template flags, factions, heights) of the placed target.
        fn place(&self, npc: &RawRecord) -> (u8, Vec<u32>, Vec<f32>) {
            let mut config = vec![0; 20];
            config[14] = npc_templates::raw_template_flags(npc).unwrap() as u8;
            let faction = |npc: &RawRecord| [&npc.first(b"SNAM").unwrap()[..4], &[0]].concat();
            let subs = vec![(b"ACBS", config), (b"SNAM", faction(npc)), (b"RNAM", 0x013746u32.to_le_bytes().to_vec())];
            let mut target = RawRecord::new(b"NPC_", FormKey { local: 0x900, plugin: self.output[1] }, subs, &self.output);
            place_race(&mut target, npc, &self.sources, &self.mapper, &self.interner, |target, owner| {
                target.subs.retain(|(sig, _)| sig != b"SNAM");
                target.insert_in_fo4_order(vec![(*b"SNAM", faction(owner).into())]);
                Ok(())
            })
            .unwrap();
            let heights = [b"NAM6", b"NAM4"].iter().filter_map(|sig| f32_at(target.first(sig)?, 0)).collect();
            (target.first(b"ACBS").unwrap()[14], target.all(b"SNAM").map(|row| raw::u32_at(row, 0).unwrap()).collect(), heights)
        }
    }

    #[test]
    fn npcs_join_their_own_races_marker_whatever_race_their_faction_template_is() {
        let mut fixture = Fixture::new();
        let owner = fixture.npc(0x100, IMPERIAL, false, None, 0xA);
        assert_eq!(fixture.place(&owner).1, [0xA, 0x01FF0002]);
        // Own traits, factions from the Imperial: the Imperial's factions, the Nord's marker, no faction template left.
        let nord = fixture.npc(0x101, NORD, false, Some((0x100, FACTIONS | 2)), 0xB);
        assert_eq!(fixture.place(&nord).0, 2);
        assert_eq!(fixture.place(&nord).1, [0xA, 0x01FF0001]);
        let imperial = fixture.npc(0x105, IMPERIAL, false, Some((0x100, FACTIONS)), 0xB);
        assert_eq!(fixture.place(&imperial).0, FACTIONS as u8);
        let second = fixture.npc(0x106, IMPERIAL, false, Some((0x101, FACTIONS)), 0xB);
        assert_eq!((fixture.place(&second).0, fixture.place(&second).1), (0, vec![0xA, 0x01FF0002]));
        // The Imperial's traits too: its race, and its factions at spawn.
        let copy = fixture.npc(0x102, NORD, false, Some((0x100, FACTIONS | TRAITS)), 0xB);
        assert_eq!(fixture.place(&copy).0, (FACTIONS | TRAITS) as u8);
        let wolf = fixture.npc(0x103, 0x999, false, None, 0xC);
        assert_eq!(fixture.place(&wolf).1, [0xC]);
        let pup = fixture.npc(0x104, 0x999, false, Some((0x103, FACTIONS)), 0xD);
        assert_eq!(fixture.place(&pup), (FACTIONS as u8, vec![0xD], vec![]));
    }

    #[test]
    fn an_npc_whose_race_is_rolled_at_spawn_gets_no_marker() {
        let mut fixture = Fixture::new();
        fixture.npc(0x100, IMPERIAL, false, None, 0xA);
        fixture.npc(0x101, NORD, false, None, 0xA);
        let entry = |npc: u32| [&1u32.to_le_bytes()[..], &npc.to_le_bytes(), &1u32.to_le_bytes()].concat();
        let list = RawRecord::new(b"LVLN", FormKey { local: 0x200, plugin: fixture.skyrim[0] }, vec![(b"LVLO", entry(0x100)), (b"LVLO", entry(0x101))], &fixture.skyrim);
        fixture.sources.insert(list.key, list);
        let rolled = fixture.npc(0x102, NORD, false, Some((0x200, TRAITS)), 0xB);
        assert_eq!(fixture.place(&rolled).1, [0xB]);
    }

    #[test]
    fn an_npc_that_rolls_its_race_and_factions_keeps_the_markers_of_the_roll() {
        let mut fixture = Fixture::new();
        fixture.npc(0x100, IMPERIAL, false, None, 0xA);
        // Both entries take their factions from the one Imperial; the Nord gets its own copy with its own marker.
        fixture.npc(0x101, NORD, false, Some((0x100, FACTIONS)), 0xB);
        fixture.npc(0x102, IMPERIAL, false, Some((0x100, FACTIONS)), 0xB);
        let entry = |npc: u32| [&1u32.to_le_bytes()[..], &npc.to_le_bytes(), &1u32.to_le_bytes()].concat();
        let list = RawRecord::new(b"LVLN", FormKey { local: 0x200, plugin: fixture.skyrim[0] }, vec![(b"LVLO", entry(0x101)), (b"LVLO", entry(0x102))], &fixture.skyrim);
        fixture.sources.insert(list.key, list);
        let rolled = fixture.npc(0x103, NORD, false, Some((0x200, TRAITS | FACTIONS)), 0xC);
        assert_eq!((fixture.place(&rolled).0, fixture.place(&rolled).1), ((TRAITS | FACTIONS) as u8, vec![0xC]));
        let own = fixture.npc(0x104, IMPERIAL, false, Some((0x200, FACTIONS)), 0xC);
        assert_eq!((fixture.place(&own).0, fixture.place(&own).1), (0, vec![0xA, 0x01FF0002]));
    }

    #[test]
    fn npcs_stand_at_their_races_height() {
        let mut fixture = Fixture::new();
        let male = fixture.npc(0x100, NORD, false, None, 0xA);
        assert_eq!(fixture.place(&male).2, [1.03, 1.03]);
        let female = fixture.npc(0x101, NORD, true, None, 0xA);
        assert_eq!(fixture.place(&female).2, [1.03 / 0.98; 2]);
    }

    #[test]
    fn the_catalog_lists_the_races_that_have_a_marker_with_their_sound_abilities() {
        let fixture = Fixture::new();
        let mut races: Vec<_> = fixture.sources.values().cloned().collect();
        races.sort_by_key(|race| race.key.local);
        races.push(race(&fixture.skyrim, 0x013741, "BretonRace", [1.0, 1.0], &[]));
        let ability = |spell: FormKey| (spell.local == 0x0AA020).then_some(FormKey { local: 0xFF0003, plugin: fixture.output[1] });
        let origins = origins(&races, &fixture.interner, |race| race_origins::marker(&fixture.mapper, race, &fixture.interner), ability);
        assert_eq!(
            serde_json::to_value(OriginCatalog { origins }).unwrap(),
            serde_json::json!({"origins": [
                {"id": "nord", "name": "Nord", "marker": "FF0001:Out.esm", "height": {"male": 1.03f32, "female": 1.03f32}, "abilities": ["FF0003:Out.esm"]},
                {"id": "imperial", "name": "Imperial", "marker": "FF0002:Out.esm", "height": {"male": 1.0, "female": 0.98f32}},
            ]})
        );
    }
}
