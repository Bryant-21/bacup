//! FO4 worldspaces and map markers in Starfield's units and layouts.

use conv_core::plugin::Rec;
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::driver::Cand;
use conv_translate::site::FormKey;
use conv_translate::world::{Outcome, World};

use super::relayout::{f32_at, fitted, u32_at, FO4_TO_SF_SPATIAL};

/// `WRLD.PNAM` bit 0: the world shows its parent's land, so also its parent's water.
pub const USE_PARENT_LAND: u16 = 0x0001;

pub fn parent_flags(world: &Rec) -> u16 {
    world.first(b"PNAM").and_then(|d| d.get(..2)).map_or(0, |d| u16::from_le_bytes([d[0], d[1]]))
}

/// A worldspace's default (land, water) heights in FO4 units: its own, else its parent's.
pub fn default_heights(source: &conv_core::plugin::Plugin, raw: u32) -> Option<(f32, f32)> {
    let mut raw = raw;
    // A child of a child is the deepest vanilla nesting.
    for _ in 0..3 {
        let rec = source.read(raw)?;
        if let Some(d) = rec.first(b"DNAM").filter(|d| d.len() >= 8) {
            return Some((f32_at(d, 0), f32_at(d, 4)));
        }
        raw = u32_at(rec.first(b"WNAM").filter(|d| d.len() >= 4)?, 0);
    }
    None
}

fn scaled(raw: &[u8]) -> Vec<u8> {
    raw.chunks_exact(4).flat_map(|v| (f32_at(v, 0) * FO4_TO_SF_SPATIAL).to_le_bytes()).collect()
}

/// `pre`: default heights (a child world's from its parent), distant water height and object bounds to metres, plus the
/// subrecords every vanilla `WRLD` carries. A child world stands on its own: `terrain_btd` cuts it its own terrain, and
/// no vanilla Starfield child inherits anything (`PNAM` 0).
pub fn worldspace(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"WRLD" {
        return Outcome::KEEP;
    }
    let raw = world.source.form_ids(b"WRLD").iter().copied().find(|raw| world.source_key(*raw) == Some(c.source));
    let heights = raw.and_then(|raw| default_heights(&world.source, raw));
    edit(c, |entries| {
        entries.retain(|e| !matches!(&e.sig, b"DNAM" | b"MNAM"));
        for e in entries.iter_mut() {
            match &e.sig {
                b"NAM0" | b"NAM9" if e.data.len() == 8 => *e = fitted(&e.sig, scaled(&e.data)),
                b"NAM4" if e.data.len() == 4 => e.data = scaled(&e.data),
                b"PNAM" if e.data.len() == 2 => e.data = vec![0; 2],
                _ => {}
            }
        }
        if let Some((land, water)) = heights {
            entries.push(fitted(b"DNAM", scaled(&[land.to_le_bytes(), water.to_le_bytes()].concat())));
        }
        entries.push(fitted(b"MNAM", vec![0; 16]));
        entries.push(fitted(b"FNAM", vec![0]));
        entries.push(fitted(b"GNAM", 1f32.to_le_bytes().to_vec()));
        entries.push(fitted(b"HNAM", vec![5]));
        entries.push(Entry::none(b"XCLW"));
        entries.push(Entry::none(b"WHGT"));
        if let Some((_, water)) = heights.filter(|_| !entries.iter().any(|e| e.is(b"NAM4"))) {
            entries.push(fitted(b"NAM4", scaled(&water.to_le_bytes())));
        }
    });
    Outcome::KEEP
}

/// `Starfield.esm` `DefaultWater`, the distant water of all 433 vanilla worldspaces.
const SF_DEFAULT_WATER: u32 = 0x00_0018;

/// `post`: a child world names no distant water in FO4 (it shows its parent's).
pub fn default_lod_water(world: &World, c: &mut Cand) -> Outcome {
    if let Some(plugin) = world.names.get("Starfield.esm").filter(|_| c.rec.sig == *b"WRLD" && !c.rec.subs.iter().any(|s| s.sig == *b"NAM3")) {
        edit(c, |entries| entries.push(Entry::fk(b"NAM3", FormKey { plugin, local: SF_DEFAULT_WATER })));
    }
    Outcome::KEEP
}

/// `REFR.VNAM` categories.
const NONE: u16 = 0;
const LANDMARK: u16 = 1;
const STRUCTURE: u16 = 2;
const HAZARD: u16 = 4;
const SHIP: u16 = 6;

/// Starfield's (icon, category) for a FO4 marker type, each a pair vanilla markers use together. Types with no Starfield
/// counterpart take the plain point of interest.
fn starfield_marker(fo4_type: u8) -> (u16, u16) {
    match fo4_type {
        // Cave; sewer.
        0 | 14 => (10, NONE),
        // City, Diamond City, Sanctuary, settlement, Bunker Hill, Goodneighbor, town, vassal settlements.
        1 | 2 | 12 | 13 | 17 | 29 | 49 | 67 | 68 => (35, STRUCTURE),
        // Factory, industrial domes and stacks, Mechanist's lair, bottling plant.
        4 | 32 | 33 | 65 | 69 => (21, STRUCTURE),
        // Military base, airfield, Brotherhood, bunker, police station, Sentinel.
        7 | 16 | 50 | 52 | 58 | 63 => (22, STRUCTURE),
        // Monument, natural landmark, forest, lake, swan pond.
        5 | 8 | 28 | 39 | 47 => (14, LANDMARK),
        // Encampment, Castle, Minutemen, raider settlement.
        3 | 53 | 57 | 66 => (12, STRUCTURE),
        // Vault, quarry.
        15 | 40 => (11, STRUCTURE),
        // Institute, observatory, satellite array.
        34 | 37 | 62 => (13, STRUCTURE),
        // Junkyard.
        36 => (15, LANDMARK),
        26 => (20, STRUCTURE),
        41 => (32, HAZARD),
        // Shipwreck, submarine, Libertalia.
        45 | 46 | 55 => (19, SHIP),
        // Prydwen, USS Constitution.
        59 | 64 => (47, SHIP),
        _ => (45, NONE),
    }
}

/// `pre`: a placed map marker's flags, icon and category. `FNAM` and `TNAM` mean nothing else on a FO4 ref.
pub fn map_marker(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"REFR" || !c.rec.subs.iter().any(|s| matches!(&s.sig, b"XMRK" | b"FNAM" | b"TNAM")) {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        let marker = entries.iter().any(|e| e.is(b"XMRK"));
        let byte = |sig: &[u8; 4]| entries.iter().find(|e| e.is(sig)).and_then(|e| e.data.first().copied()).unwrap_or(0);
        // Visible, can travel to, "Show All" hidden and use location name are the same bits.
        let flags = u32::from(byte(b"FNAM"));
        let (icon, category) = starfield_marker(byte(b"TNAM"));
        entries.retain(|e| !matches!(&e.sig, b"FNAM" | b"TNAM"));
        if marker {
            entries.push(fitted(b"FNAM", flags.to_le_bytes().to_vec()));
            entries.push(fitted(b"TNAM", icon.to_le_bytes().to_vec()));
            entries.push(fitted(b"VNAM", category.to_le_bytes().to_vec()));
            entries.push(fitted(b"UNAM", vec![0; 4]));
            entries.push(fitted(b"VISI", vec![0]));
        }
    });
    Outcome::KEEP
}

/// `pre`: a placed light's fade offset becomes the factor on its base light's lumens (Starfield's luminous scale is
/// 1.0 or 1.6 on most vanilla lights, FO4's is added to the base's Fade Value), and its near clip a distance in metres.
pub fn placed_light(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"REFR" || !c.rec.subs.iter().any(|s| s.sig == *b"XLIG") {
        return Outcome::KEEP;
    }
    let base = super::decals::base_of(world, c).filter(|r| r.sig == *b"LIGH");
    let fade = super::relayout::light_fade(base.as_ref().and_then(|r| r.first(b"FNAM")));
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"XLIG")) {
            let at = |off: usize| if e.data.len() >= off + 4 { f32_at(&e.data, off) } else { 0.0 };
            // shortcut: a base light with no fade of its own stays dark, whatever a ref adds; upgrade if one matters.
            let luminous = if fade > 0.0 { ((fade + at(4)) / fade).max(0.0) } else { 1.0 };
            let values = [at(0), luminous, at(8) * FO4_TO_SF_SPATIAL, at(16) * FO4_TO_SF_SPATIAL, 0.0, 0.0, 0.0, 0.0];
            *e = fitted(b"XLIG", values.iter().flat_map(|v: &f32| v.to_le_bytes()).collect());
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fo4_starfield::tests::world_of;
    use crate::translate::records::tests::cand;
    use conv_core::plugin::{Sig, Sub};

    fn rec(sig: &Sig, form_id: u32, subs: &[(&Sig, Vec<u8>)]) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect() }
    }

    fn floats(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn get<'a>(c: &'a Cand, sig: &Sig) -> &'a [u8] {
        &c.rec.subs.iter().find(|s| s.sig == *sig).unwrap().data
    }

    #[test]
    fn a_child_world_takes_its_parents_water_in_metres() {
        let w = world_of(&[
            rec(b"WRLD", 0x803, &[(b"EDID", b"Parent\0".to_vec()), (b"DNAM", floats(&[0.0, 450.0]))]),
            rec(b"WRLD", 0x804, &[(b"EDID", b"Child\0".to_vec()), (b"WNAM", 0x803u32.to_le_bytes().to_vec()), (b"PNAM", vec![0x1F, 0])]),
        ]);
        let mut c = cand(b"WRLD", vec![Entry::bytes(b"PNAM", &[0x1F, 0]), Entry::bytes(b"NAM0", &floats(&[-4096.0, 8192.0]))]);
        c.source = w.source_key(0x804).unwrap();
        worldspace(&w, &mut c);
        assert!((f32_at(get(&c, b"DNAM"), 4) - 6.4294).abs() < 1e-3);
        assert!((f32_at(get(&c, b"NAM0"), 0) + 58.5216).abs() < 1e-3);
        assert_eq!(get(&c, b"PNAM"), [0, 0]);
    }

    #[test]
    fn a_ref_fade_offset_becomes_a_factor_on_the_base_light() {
        let w = world_of(&[rec(b"LIGH", 0x805, &[(b"FNAM", floats(&[2.0]))])]);
        let mut c = cand(b"REFR", vec![Entry::fk(b"NAME", w.source_key(0x805).unwrap()), Entry::bytes(b"XLIG", &floats(&[5.0, -1.0, 0.0, 1.0, 0.0, 0.0]))]);
        placed_light(&w, &mut c);
        let out = get(&c, b"XLIG");
        assert_eq!((out.len(), f32_at(out, 0), f32_at(out, 4)), (32, 5.0, 0.5));
    }

    #[test]
    fn a_map_marker_takes_starfields_icon_and_category() {
        let w = world_of(&[]);
        let mut c = cand(b"REFR", vec![Entry::none(b"XMRK"), Entry::bytes(b"FNAM", &[8]), Entry::bytes(b"TNAM", &[4, 0])]);
        map_marker(&w, &mut c);
        assert_eq!((get(&c, b"FNAM"), get(&c, b"TNAM"), get(&c, b"VNAM")), (&[8, 0, 0, 0][..], &[21, 0][..], &[2, 0][..]));
        assert!((0..=80).map(starfield_marker).all(|(icon, _)| icon <= 47));
    }
}
