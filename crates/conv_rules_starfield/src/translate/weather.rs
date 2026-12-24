//! Starfield weather on FO4 climates. A Starfield climate lists weather settings (`CLMT.WSLT` -> `WTHS`), a world
//! takes its climate from its biome, and a `WTHS` holds precipitation, cloud forms and effects but no sky colours
//! (those come from the planet's atmosphere). So each `WTHS` a climate lists becomes, at its own FormID, an FO4
//! `WTHR` with the look of the Fallout4.esm weather of its [`Class`].

use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec, Sub};
use conv_rules_fo76::translate::fields::{edit, put, take, Entry};
use conv_translate::default::Kind;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::Step;
use conv_translate::maps::layouts::fo4_precipitation;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};
use rustc_hash::FxHashSet;

use super::weapons::{edid, fitted, u32_at};
use crate::biomes::Biomes;

pub const WEATHER_UNUSED: &str = "starfield_weather_unused";
const SNOW_REGISTRY: &str = "starfield/snow-precipitation";
const CLIMATE_ROW: usize = 12;
const NAM0_ROW: usize = 32;
const CLASS_BYTE: usize = 11;
const SPELLS_LEN: usize = 24;
const SNOW_FLAG: u8 = 0x08;
/// `WTHR.DATA`: precipitation fade in and out.
const PRECIPITATION_FADE: std::ops::Range<usize> = 6..8;
const ALL_CLOUDS_OFF: u32 = u32::MAX;
/// `NAM0` rows an atmosphere colours: sky upper, fog near, sky lower, horizon, fog far, sky statics, fog near/far high.
const AIR_ROWS: [usize; 8] = [0, 1, 7, 8, 12, 13, 17, 18];
const STARS_ROW: usize = 6;
/// Slow, wide flakes, in [`fo4_precipitation`] order.
const SNOW_SETTINGS: [[u8; 4]; 12] = [
    100f32.to_le_bytes(), 100f32.to_le_bytes(), 1f32.to_le_bytes(), 1f32.to_le_bytes(), 50f32.to_le_bytes(), 185f32.to_le_bytes(),
    360f32.to_le_bytes(), 4u32.to_le_bytes(), 4u32.to_le_bytes(), 1u32.to_le_bytes(), 740u32.to_le_bytes(), 3f32.to_le_bytes(),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Clear,
    PartlyCloudy,
    Cloudy,
    Overcast,
    Fog,
    Rain,
    Storm,
    Snow,
    Sandstorm,
    Airless,
}

impl Class {
    /// By the root of the `RFDP` parent chain; the weathers of airless bodies have none.
    fn of(root_editor_id: &str) -> Self {
        match root_editor_id {
            "WeatherClearTemplate" => Class::Clear,
            "WeatherPartlyCloudyTemplate" => Class::PartlyCloudy,
            "WeatherCloudyTemplate" => Class::Cloudy,
            "WeatherOvercastTemplate" => Class::Overcast,
            "WeatherFogTemplate" | "WeatherFogHeavyTemplate" => Class::Fog,
            "WeatherRainTemplate" => Class::Rain,
            "WeatherRainHeavyTemplate" | "WeatherThunderstormTemplate" => Class::Storm,
            "WeatherSnowTemplate" => Class::Snow,
            "WeatherSandstormTemplate" => Class::Sandstorm,
            _ => Class::Airless,
        }
    }

    fn template(self) -> u32 {
        match self {
            Class::Clear | Class::Airless => 0x1D_670E, // CommonwealthClearestSkies
            Class::PartlyCloudy => 0x02_B52A,           // CommonwealthClear
            Class::Cloudy => 0x1E_5E60,                 // CommonwealthDarkSkies
            Class::Overcast | Class::Snow => 0x1C_8556, // CommonwealthOvercast
            Class::Fog => 0x1C_3473,                    // CommonwealthFoggy
            Class::Rain => 0x1C_D096,                   // CommonwealthMistyRainy
            Class::Storm => 0x1C_A7E4,                  // CommonwealthRain
            Class::Sandstorm => 0x1F_61A1,              // CommonwealthDusty
        }
    }
}

fn class_of(source: &Plugin, weather: u32) -> Class {
    let mut root = source.read(weather);
    // The bound only stops a cycle; shipped chains are three deep.
    for _ in 0..16 {
        let Some(parent) = root.as_ref().and_then(|r| u32_at(r.first(b"RFDP")?, 0)).and_then(|id| source.read(id)) else { break };
        root = Some(parent);
    }
    Class::of(&root.map(|r| edid(&r)).unwrap_or_default())
}

/// (`WTHS`, chance) of a climate.
fn weathers<'a>(source: &'a Plugin, climate: &'a Rec) -> impl Iterator<Item = (u32, u32)> + 'a {
    let rows = climate.subs.iter().filter(|s| s.sig == *b"WSLT").flat_map(|s| s.data.chunks_exact(CLIMATE_ROW));
    rows.filter_map(|row| Some((u32_at(row, 0)?, u32_at(row, 4)?))).filter(|(id, _)| source.sig(*id) == Some(*b"WTHS"))
}

fn listed(source: &Plugin) -> FxHashSet<u32> {
    source.form_ids(b"CLMT").iter().filter_map(|&id| source.read(id)).flat_map(|c| weathers(source, &c).map(|(id, _)| id).collect::<Vec<_>>()).collect()
}

/// The FormID offsets of a vanilla `WTHR` subrecord.
fn link_offsets(sub: &Sub) -> Vec<usize> {
    match &sub.sig {
        b"MNAM" | b"NNAM" | b"TNAM" | b"GNAM" | b"SNAM" => vec![0],
        b"IMSP" | b"WGDR" => (0..sub.data.len() / 4).map(|i| i * 4).collect(),
        b"UNAM" => vec![0, 8, 16],
        _ => Vec::new(),
    }
}

fn blacken(nam0: &mut [u8]) {
    for row in AIR_ROWS {
        nam0[row * NAM0_ROW..][..NAM0_ROW].fill(0);
    }
    for color in nam0[STARS_ROW * NAM0_ROW..][..NAM0_ROW].chunks_exact_mut(4) {
        color[..3].fill(0xFF);
    }
}

/// `template`'s subrecords after its EditorID, as the weather of `class`.
fn dressed(class: Class, template: &Rec, storm: &Rec, fo4: u16, snow: Option<FormKey>) -> Vec<Entry> {
    let airless = class == Class::Airless;
    let mut out = Vec::new();
    for sub in template.subs.iter().filter(|s| s.sig != *b"EDID") {
        // Cloud layers, cloud statics and god rays need air.
        if airless && (sub.sig[1..] == *b"0TX" || matches!(&sub.sig, b"TNAM" | b"WGDR")) {
            continue;
        }
        let mut entry = fitted(&sub.sig, &sub.data);
        match &sub.sig {
            b"NAM0" if airless => blacken(&mut entry.data),
            b"NAM1" if airless => entry.data = ALL_CLOUDS_OFF.to_le_bytes().to_vec(),
            b"DATA" if class == Class::Snow => {
                if let Some(fade) = storm.first(b"DATA").and_then(|d| d.get(PRECIPITATION_FADE)) {
                    entry.data[PRECIPITATION_FADE].copy_from_slice(fade);
                }
                entry.data[CLASS_BYTE] = SNOW_FLAG;
            }
            b"MNAM" if class == Class::Snow => {
                out.extend(snow.map(|k| Entry::fk(b"MNAM", k)));
                continue;
            }
            // Some vanilla weathers are saved in an older, shorter layout.
            b"UNAM" => entry.data.resize(SPELLS_LEN, 0),
            _ => {}
        }
        for at in link_offsets(sub) {
            if let Some(local) = u32_at(&sub.data, at).filter(|&id| id != 0) {
                entry.sites.push((at as u32, SiteKind::FormRef(FormKey { plugin: fo4, local: local & 0x00FF_FFFF })));
            }
        }
        out.push(entry);
    }
    out
}

/// The snow particles every snow weather drops, when the source has one.
pub fn seed_snow(world: &mut World, state: &mut MapperState) -> Result<Option<(TRec, Vec<Kind>)>, ConversionError> {
    if !listed(&world.source).into_iter().any(|w| class_of(&world.source, w) == Class::Snow) {
        return Ok(None);
    }
    let reserved = state.reserved.clone();
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00FF_FFFF));
    let mut mapper = Mapper { state: &mut *state, map: &mut world.mapper };
    let key = mapper.allocate_keyed_unmapped(&ConverterKey::new("SPGD.singleton", "snow"));
    state.reserved = reserved;
    let key = key?;
    // The weathers' MNAM sites name the generated record itself.
    Mapper { state, map: &mut world.mapper }.add_mapping(key, key);
    world.registries.insert(SNOW_REGISTRY, vec![key]);
    let (data, material) = fo4_precipitation(SNOW_SETTINGS);
    let subs = vec![Sub { sig: *b"EDID", data: b"Weather_Precipitation_SnowParticles\0".to_vec() }, Sub { sig: *b"DATA", data }, Sub { sig: *b"MNAM", data: material }];
    let rec = TRec { sig: *b"SPGD", key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites: Vec::new(), warnings: Vec::new() };
    Ok(Some((rec, vec![Kind::Str, Kind::Bytes, Kind::Str])))
}

pub fn step(world: &World) -> Step {
    let biomes = Biomes::read(&world.source);
    let listed = listed(&world.source);
    let fo4 = world.masters.iter().find(|m| m.name.eq_ignore_ascii_case("Fallout4.esm")).and_then(|m| Some((world.names.get(&m.name)?, m.clone())));
    Box::new(move |world, c| {
        let source_id = world.source.own_index() << 24 | c.source.local;
        match &c.rec.sig {
            b"WTHS" => {
                let class = class_of(&world.source, source_id);
                let template = |fo4: &Plugin, class: Class| fo4.read(class.template());
                let (true, Some((plugin, master))) = (listed.contains(&source_id), &fo4) else {
                    return Outcome::drop(WEATHER_UNUSED, "no climate lists it");
                };
                let (Some(look), Some(storm)) = (template(master, class), template(master, Class::Storm)) else {
                    return Outcome::drop(WEATHER_UNUSED, "Fallout4.esm has no weather of its class");
                };
                let snow = world.registries.try_get::<FormKey>(SNOW_REGISTRY).and_then(|keys| keys.first().copied());
                let mut out: Vec<Entry> = take(c).into_iter().filter(|e| e.is(b"EDID")).collect();
                out.extend(dressed(class, &look, &storm, *plugin, snow));
                c.rec.sig = *b"WTHR";
                put(c, out);
            }
            b"CLMT" => {
                let Some(climate) = world.source.read(source_id) else { return Outcome::KEEP };
                let mut list = fitted(b"WLST", &[]);
                for (weather, chance) in weathers(&world.source, &climate) {
                    let Some(key) = world.source_key(weather) else { continue };
                    list.sites.push((list.data.len() as u32, SiteKind::FormRef(key)));
                    list.data.extend([key.local, chance, 0].iter().flat_map(|v| v.to_le_bytes()));
                }
                if !list.data.is_empty() {
                    edit(c, |entries| {
                        entries.retain(|e| !e.is(b"WLST") && !e.is(b"WSLT"));
                        let at = usize::from(entries.first().is_some_and(|e| e.is(b"EDID")));
                        entries.insert(at, list);
                    });
                }
            }
            b"WRLD" => {
                let climate = world.source.read(source_id).and_then(|w| biomes.climate(&w)).and_then(|id| world.source_key(id));
                if let Some(climate) = climate {
                    edit(c, |entries| {
                        if !entries.iter().any(|e| e.is(b"CNAM")) {
                            entries.push(Entry::fk(b"CNAM", climate));
                        }
                    });
                }
            }
            _ => {}
        }
        Outcome::KEEP
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_translate::driver::mapper::EidIndex;
    use conv_translate::driver::Cand;
    use conv_translate::world::RunConfig;

    use super::*;
    use crate::translate::records::tests::cand;
    use crate::translate::resources::tests::{rec, row, z};

    fn id(v: u32) -> Vec<u8> {
        v.to_le_bytes().to_vec()
    }

    fn vanilla(form_id: u32) -> Rec {
        rec(b"WTHR", form_id, &[
            (b"EDID", z("Vanilla")), (b"00TX", z("Sky\\Cloud.dds")), (b"MNAM", id(0)), (b"NNAM", id(0x02_AE7A)), (b"NAM0", vec![0x40; 608]),
            (b"DATA", vec![form_id as u8; 20]), (b"NAM1", id(0xFFFF_2FC0)), (b"SNAM", [id(0x22_C1C9), id(3)].concat()), (b"TNAM", id(0x01_7520)), (b"UNAM", vec![0; 12]),
        ])
    }

    fn world() -> World {
        let source = Plugin::from_records("Starfield.esm", &[], &[
            rec(b"WTHS", 0x500, &[(b"EDID", z("WeatherSnowTemplate"))]),
            rec(b"WTHS", 0x501, &[(b"EDID", z("WeatherSnowList")), (b"RFDP", id(0x500))]),
            rec(b"WTHS", 0x502, &[(b"EDID", z("WeatherNone"))]),
            rec(b"CLMT", 0x600, &[(b"EDID", z("ClimateFrozen")), (b"WSLT", [row(0x501, 70), row(0x502, 30)].concat())]),
            rec(b"BIOM", 0x700, &[(b"ENAM", id(0x600))]),
            rec(b"WRLD", 0x800, &[(b"EDID", z("World")), (b"BNAM", id(0x700))]),
        ])
        .unwrap();
        let fo4 = Plugin::from_records("Fallout4.esm", &[], &[0x1D_670E, 0x1C_8556, 0x1C_A7E4].map(vanilla)).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: false };
        World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap()
    }

    fn run(w: &World, sig: &[u8; 4], local: u32) -> (Cand, bool) {
        let editor_id = Entry::str(b"EDID", &edid(&w.source.read(local).unwrap()));
        let mut c = cand(sig, vec![editor_id, fitted(b"WSLT", &[0; 12])]);
        c.source = w.source_key(local).unwrap();
        let outcome = step(w)(w, &mut c);
        let kept = c.apply(outcome);
        (c, kept)
    }

    #[test]
    fn a_listed_weather_takes_the_vanilla_look_of_its_class() {
        let mut w = world();
        let mut state = MapperState::new(conv_translate::driver::mapper_options(&w), Arc::new(EidIndex::default()));
        let (snow, _) = seed_snow(&mut w, &mut state).unwrap().expect("a climate lists snow");
        assert!(w.source.read(snow.key.local).is_none(), "never a source id");
        let fo4 = |local| SiteKind::FormRef(FormKey { plugin: w.names.get("Fallout4.esm").unwrap(), local });
        let find = |entries: &[Entry], sig: &[u8; 4]| entries.iter().find(|e| e.is(sig)).cloned();

        let (mut c, kept) = run(&w, b"WTHS", 0x501);
        assert!(kept);
        assert_eq!(c.rec.sig, *b"WTHR");
        let e = take(&mut c);
        assert_eq!(e[0].data, z("WeatherSnowList"));
        assert_eq!(find(&e, b"MNAM").unwrap().fk_key(), Some(snow.key));
        assert_eq!(find(&e, b"SNAM").unwrap().sites, [(0, fo4(0x22_C1C9))]);
        assert_eq!(find(&e, b"UNAM").unwrap().data.len(), SPELLS_LEN);
        let data = find(&e, b"DATA").unwrap().data;
        assert_eq!((data[0], data[6], data[11]), (0x56, 0xE4, SNOW_FLAG), "overcast, with the rain's fade");

        let (mut c, _) = run(&w, b"WTHS", 0x502);
        let e = take(&mut c);
        assert!(find(&e, b"00TX").is_none() && find(&e, b"TNAM").is_none(), "no clouds without air");
        let colors = find(&e, b"NAM0").unwrap().data;
        assert_eq!((colors[0], &colors[STARS_ROW * NAM0_ROW..][..4], colors[4 * NAM0_ROW]), (0, &[0xFF, 0xFF, 0xFF, 0x40][..], 0x40), "black sky, stars, sunlight kept");
        assert!(!run(&w, b"WTHS", 0x500).1, "a template no climate lists");
    }

    #[test]
    fn climates_list_their_weathers_and_worlds_get_their_biome_climate() {
        let w = world();
        let key = |id| w.source_key(id).unwrap();
        let (mut c, _) = run(&w, b"CLMT", 0x600);
        let e = take(&mut c);
        assert_eq!(e.iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"EDID", *b"WLST"]);
        assert_eq!(e[1].data, [row(0x501, 70), row(0x502, 30)].concat());
        assert_eq!(e[1].sites, [(0, SiteKind::FormRef(key(0x501))), (12, SiteKind::FormRef(key(0x502)))]);
        let (mut c, _) = run(&w, b"WRLD", 0x800);
        assert_eq!(take(&mut c).last().unwrap().fk_key(), Some(key(0x600)));
    }
}
