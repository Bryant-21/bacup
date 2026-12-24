//! FO4 climates on Starfield's own weathers.
//!
//! A FO4 `WTHR` has no Starfield counterpart to convert to: vanilla Starfield keeps three, and its climates pick
//! `WTHS` weather settings instead. So a climate keeps its chances and sunrise, and each weather becomes the vanilla
//! `WTHS` of its kind.

use conv_core::plugin::Rec;
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};

use super::location::source_raw;
use super::relayout::{fitted, u32_at};

const STARFIELD_MASTER: &str = "Starfield.esm";
/// `Starfield.esm` `CLMT` `DefaultClimate`.
const SF_DEFAULT_CLIMATE: u32 = 0x00_015F;

const SF_CLEAR: u32 = 0x02_B07E;
const SF_PARTLY_CLOUDY: u32 = 0x02_B544;
const SF_OVERCAST: u32 = 0x02_B53C;
const SF_MIST: u32 = 0x02_B51F;
const SF_FOG: u32 = 0x02_B523;
const SF_RAIN: u32 = 0x0C_3048;
const SF_SANDSTORM: u32 = 0x0C_304A;
const SF_SNOW: u32 = 0x0C_304C;
const SF_THUNDERSTORM: u32 = 0x0C_304E;

const CLOUDY: u8 = 0x02;
const RAINY: u8 = 0x04;
const SNOW: u8 = 0x08;

/// Sunrise begin and end, sunset begin and end. FO4's volatility and moons follow; vanilla Starfield ends in a zero.
const CLIMATE_TIMES: usize = 4;

/// The `WTHS` for a FO4 weather. Its flags cannot tell fog from overcast, nor a radstorm from snow; its name can.
fn weather_settings(name: &str, flags: u8) -> u32 {
    let name = name.to_ascii_lowercase();
    let named = |parts: &[&str]| parts.iter().any(|p| name.contains(p));
    match () {
        () if named(&["radstorm"]) => SF_THUNDERSTORM,
        () if flags & RAINY != 0 => SF_RAIN,
        () if named(&["fogg"]) => SF_FOG,
        () if named(&["mist"]) => SF_MIST,
        // The Glowing Sea's standing weather is flagged pleasant.
        () if named(&["gsovercast", "dust"]) => SF_SANDSTORM,
        () if flags & SNOW != 0 => SF_SNOW,
        () if flags & CLOUDY != 0 => SF_OVERCAST,
        () if named(&["clearest"]) => SF_CLEAR,
        () => SF_PARTLY_CLOUDY,
    }
}

fn source(world: &World, key: FormKey) -> Option<Rec> {
    world.source.read(source_raw(world, key)?)
}

/// (`WTHS`, chance) rows of a FO4 climate, a kind once.
fn rows(world: &World, climate: &Rec) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for row in climate.first(b"WLST").unwrap_or_default().chunks_exact(12) {
        let Some(weather) = world.source.read(u32_at(row, 0)).filter(|r| r.sig == *b"WTHR") else { continue };
        let name = String::from_utf8_lossy(weather.first(b"EDID").unwrap_or_default());
        let settings = weather_settings(&name, weather.first(b"DATA").and_then(|d| d.get(11)).copied().unwrap_or(0));
        match out.iter_mut().find(|(s, _)| *s == settings) {
            Some((_, chance)) => *chance += u32_at(row, 4),
            None => out.push((settings, u32_at(row, 4))),
        }
    }
    out
}

/// The climate a world shows: its own, else its parent's.
fn climate_of(world: &World, c: &Cand) -> Option<FormKey> {
    let rec = source(world, c.source)?;
    let form = |rec: &Rec, sig: &[u8; 4]| rec.first(sig).filter(|d| d.len() >= 4).and_then(|d| world.source_key(u32_at(d, 0)));
    let climate = form(&rec, b"CNAM").or_else(|| form(&source(world, form(&rec, b"WNAM")?)?, b"CNAM"))?;
    world.mapper.get(&climate).copied()
}

/// `post`, so the vanilla keys are not mapped again.
pub fn climates(world: &World, c: &mut Cand) -> Outcome {
    // The run names Starfield.esm as a target master; without it there is nothing to point at.
    let Some(plugin) = world.names.get(STARFIELD_MASTER) else { return Outcome::KEEP };
    match &c.rec.sig {
        b"CLMT" => {
            let rows = source(world, c.source).map(|r| rows(world, &r)).unwrap_or_default();
            let mut list = fitted(b"WSLT", rows.iter().flat_map(|(w, chance)| [*w, *chance, 0]).flat_map(u32::to_le_bytes).collect());
            list.sites = rows.iter().zip((0u32..).step_by(12)).map(|((w, _), at)| (at, SiteKind::FormRef(FormKey { plugin, local: *w }))).collect();
            edit(c, |entries| {
                for e in entries.iter_mut().filter(|e| e.is(b"TNAM") && e.data.len() > CLIMATE_TIMES) {
                    *e = fitted(b"TNAM", [&e.data[..CLIMATE_TIMES], &[0]].concat());
                }
                if !list.data.is_empty() {
                    entries.push(list);
                }
            });
        }
        // A Starfield exterior with no climate has no sky at all.
        b"WRLD" => {
            let climate = climate_of(world, c).unwrap_or(FormKey { plugin, local: SF_DEFAULT_CLIMATE });
            edit(c, |entries| {
                entries.retain(|e| !e.is(b"CNAM"));
                entries.push(Entry::fk(b"CNAM", climate));
            });
        }
        _ => {}
    }
    Outcome::KEEP
}

/// `RDAT` types.
const REGION_WEATHER: u32 = 3;

/// `pre`: a region's weather goes. A Starfield region can only name a `WTHR`, which would hold one sky over the climate.
pub fn region_weather(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"REGN" {
        edit(c, |entries| {
            entries.retain(|e| !e.is(b"RDWT") && !(e.is(b"RDAT") && e.data.len() >= 4 && u32_at(&e.data, 0) == REGION_WEATHER));
        });
    }
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fo4_starfield::tests::world_of;
    use crate::translate::records::tests::cand;

    fn rec(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], &[u8])]) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| conv_core::plugin::Sub { sig: **s, data: d.to_vec() }).collect() }
    }

    #[test]
    fn a_climate_keeps_its_chances_on_vanilla_weathers() {
        let flags = |f: u8| { let mut d = vec![0; 20]; d[11] = f; d };
        let row = |id: u32, chance: u32| [id.to_le_bytes(), chance.to_le_bytes(), [0; 4]].concat();
        let w = world_of(&[
            rec(b"WTHR", 0x801, &[(b"EDID", b"SunnyDay\0"), (b"DATA", &flags(1))]),
            rec(b"WTHR", 0x802, &[(b"EDID", b"HardRain\0"), (b"DATA", &flags(0xC4))]),
            rec(b"WTHR", 0x803, &[(b"EDID", b"LightRain\0"), (b"DATA", &flags(4))]),
            rec(b"CLMT", 0x804, &[(b"EDID", b"Coast\0"), (b"WLST", &[row(0x801, 70), row(0x802, 20), row(0x803, 10)].concat())]),
        ]);
        let mut c = cand(b"CLMT", vec![Entry::bytes(b"TNAM", &[1, 2, 3, 4, 5, 6])]);
        c.source = w.source_key(0x804).unwrap();
        climates(&w, &mut c);
        assert_eq!(c.rec.subs[0].data, [1, 2, 3, 4, 0]);
        let list = &c.rec.subs[1].data;
        assert_eq!((u32_at(list, 0), u32_at(list, 4)), (SF_PARTLY_CLOUDY, 70));
        assert_eq!((list.len(), u32_at(list, 12), u32_at(list, 16)), (24, SF_RAIN, 30));
        assert_eq!(c.rec.sites.len(), 2);
    }

    #[test]
    fn fog_and_radstorms_go_by_name() {
        assert_eq!(weather_settings("CommonwealthGSRadstorm", 24), SF_THUNDERSTORM);
        assert_eq!(weather_settings("CommonwealthMistyRainy", 0xC4), SF_RAIN);
        assert_eq!(weather_settings("CommonwealthFoggy", 2), SF_FOG);
        assert_eq!(weather_settings("CommonwealthOvercast", 2), SF_OVERCAST);
    }

    #[test]
    fn a_region_loses_only_its_weather() {
        let w = world_of(&[]);
        let mut c = cand(b"REGN", vec![Entry::bytes(b"RDAT", &[3, 0, 0, 0, 0, 50, 0, 0]), Entry::bytes(b"RDWT", &[7; 24]), Entry::bytes(b"RDAT", &[2, 0, 0, 0, 0, 0, 0, 0])]);
        region_weather(&w, &mut c);
        assert_eq!(c.rec.subs.len(), 1);
        assert_eq!(c.rec.subs[0].data[0], 2);
    }
}
