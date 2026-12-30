//! REFR light data and map-marker types, CELL `DATA` flags.

use conv_rules_fo76::translate::fields::{bind_struct_links, edit, Entry, V};
use conv_translate::default::Kind;
use conv_translate::driver::{Cand, Step};
use conv_translate::site::SiteKind;
use conv_translate::world::{Outcome, World};
use rustc_hash::FxHashSet;

use super::material_swap::source_raw;
use super::placed_picks::base_raw;
use super::seed::{PLATFORM_HELPER, PLATFORM_HELPER_SCALE};
use super::util::{f32_at, set_bytes, u32_at, STARFIELD_METERS_TO_FO4_UNITS};

const STARFIELD_XLIG_LEN: usize = 32;
/// `ExtraLightDataStruct::fDefaultShadowDepthBias` in Fallout4.exe; the other defaults are zero.
const FO4_DEFAULT_SHADOW_DEPTH_BIAS: f32 = 1.0;
const FO4_DEFAULT_VOLUMETRIC_INTENSITY: f32 = 0.0;
/// Bits 0-3, 5-8 and 10-13 mean the same in both games; 16+ are Starfield-only.
const FO4_CELL_DATA_FLAGS: u32 = 0x3DEF;
/// Generic `POIMarker` icon (FO4 HUDMenu and Pipboy_MapPage).
const FO4_POI_MARKER_TYPE: u8 = 77;

/// Placed-ref links that are `struct:` bytes in both games, laid out alike, and the offsets of their
/// FormIDs: teleport door and transition cell, linked keyword and ref, spline link, parent, owner.
/// Raw bytes keep the Starfield FormID, which FO4 reads as a `Fallout4.esm` record.
const STRUCT_LINKS: &[(&[u8; 4], &[usize])] = &[(b"XTEL", &[0, 32]), (b"XLKR", &[0, 4]), (b"XPLK", &[0]), (b"XESP", &[0]), (b"XOWN", &[0])];

/// "No AI Acquire" in the header of a placed ref. In a fight FO4's people take better weapons from any other container
/// near them, whoever owns it.
const NO_AI_ACQUIRE: u32 = 0x0200_0000;

/// Five Starfield refs carry a `LCTN` in `XEZN`; FO4's field only takes an `ECZN`.
fn location_as_encounter_zone(world: &World, e: &Entry) -> bool {
    e.is(b"XEZN") && e.sites.iter().any(|(_, kind)| matches!(kind, SiteKind::FormRef(k) if world.sig_of(*k) == Some(*b"LCTN")))
}

/// A container a quest points at (a location ref type, or an alias that names it) keeps its contents for the player.
pub fn quest_containers(world: &World) -> Step {
    let source = &world.source;
    let named: FxHashSet<u32> = source
        .form_ids(b"QUST")
        .iter()
        .filter_map(|&quest| source.read(quest))
        .flat_map(|quest| quest.subs.into_iter().filter(|s| s.sig == *b"ALFR" && s.data.len() == 4).map(|s| u32_at(&s.data, 0)))
        .collect();
    Box::new(move |world, c| {
        let quest_points_at_it = |c: &Cand| c.rec.subs.iter().any(|s| s.sig == *b"XLRT") || source_raw(world, c.source).is_some_and(|raw| named.contains(&raw));
        if c.rec.sig == *b"REFR" && quest_points_at_it(c) && base_raw(world, c).and_then(|base| world.source.sig(base)) == Some(*b"CONT") {
            c.rec.flags |= NO_AI_ACQUIRE;
        }
        Outcome::KEEP
    })
}

pub fn normalize_placed_reference(world: &World, c: &mut Cand) -> Outcome {
    let is_reference = match &c.rec.sig {
        b"REFR" | b"ACHR" => true,
        b"CELL" => false,
        _ => return Outcome::KEEP,
    };
    edit(c, |entries| {
        // The door's navmesh link: Starfield NAVM/NAVI do not convert (the pair map skips them).
        entries.retain(|e| !(is_reference && (e.is(b"XNDP") || location_as_encounter_zone(world, e))));
        for e in entries.iter_mut() {
            if is_reference {
                bind_struct_links(world, e, STRUCT_LINKS);
            }
            let relaid = match (is_reference, &e.sig) {
                (true, b"XLIG") => relay_light_data(e),
                (true, b"TNAM") => scalar(e).map(|t| vec![fo4_map_marker_type(t), 0]),
                (false, b"DATA") => scalar(e).map(|flags| ((flags & FO4_CELL_DATA_FLAGS) as u16).to_le_bytes().to_vec()),
                _ => None,
            };
            if let Some(data) = relaid {
                set_bytes(e, data);
            }
        }
        if is_reference && entries.iter().any(|e| e.is(b"NAME") && matches!(e.v(), V::Fk(k) if Some(k) == world.source_key(PLATFORM_HELPER))) {
            match entries.iter_mut().find(|e| e.is(b"XSCL")) {
                Some(e) => e.data = (f32_at(&e.data, 0) * PLATFORM_HELPER_SCALE).to_le_bytes().to_vec(),
                None => entries.push(Entry { sig: *b"XSCL", data: PLATFORM_HELPER_SCALE.to_le_bytes().to_vec(), kind: Kind::Float, sites: Vec::new() }),
            }
        }
    });
    Outcome::KEEP
}

/// A location's placed-ref rows: their length and the offset of the ref, which its world or cell and its grid square
/// (y, x) follow.
const LOCATION_ROWS: &[(&[u8; 4], usize, usize)] = &[(b"LCPR", 16, 0), (b"ACPR", 16, 0), (b"LCSR", 20, 4), (b"ACSR", 20, 4)];
const NO_GRID: [u8; 4] = [0xFF, 0x7F, 0xFF, 0x7F];
const FO4_CELL_UNITS: f32 = 4096.0;

/// Exterior rows name the 100 m cell their ref stands in. FO4 needs the 4096-unit one: a row naming another cell is
/// dropped, and quest aliases that look for that ref in the location never fill.
pub fn location_grids(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"LCTN" {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for e in entries.iter_mut() {
            let Some(&(_, length, at)) = LOCATION_ROWS.iter().find(|(sig, ..)| e.is(sig)) else { continue };
            for row in e.raw_mut().into_iter().flat_map(|rows| rows.chunks_exact_mut(length)) {
                let grid = at + 8..at + 12;
                if row[grid.clone()] == NO_GRID {
                    continue;
                }
                if let Some(cell) = fo4_grid(world, u32::from_le_bytes(row[at..at + 4].try_into().unwrap())) {
                    row[grid].copy_from_slice(&cell);
                }
            }
        }
    });
    Outcome::KEEP
}

/// The FO4 cell (y, x) a source ref converts into.
fn fo4_grid(world: &World, raw: u32) -> Option<[u8; 4]> {
    let rec = world.source.read(raw)?;
    let position = rec.first(b"DATA").filter(|d| d.len() >= 8)?;
    let cell = |offset| ((f32_at(position, offset) * STARFIELD_METERS_TO_FO4_UNITS / FO4_CELL_UNITS).floor() as i16).to_le_bytes();
    let (x, y) = (cell(0), cell(4));
    Some([y[0], y[1], x[0], x[1]])
}

/// Starfield: FOV, luminous scale, end distance cap, near clip, inner FOV, shadow offset, 8-byte tail.
/// FO4: FOV, fade, end distance cap, shadow depth bias, near clip, volumetric intensity. A zero
/// luminous scale is unset (only in all-zero structs on lit ship-interior lights), not dark; FO4 adds
/// the fade delta to the base fade (1.0).
fn relay_light_data(e: &Entry) -> Option<Vec<u8>> {
    let b = e.raw().filter(|b| b.len() == STARFIELD_XLIG_LEN)?;
    let float = |i: usize| f32_at(b, i * 4);
    let luminous_scale = float(1);
    let fade = if luminous_scale == 0.0 { 0.0 } else { luminous_scale - 1.0 };
    let fo4 = [float(0), fade, float(2) * STARFIELD_METERS_TO_FO4_UNITS, FO4_DEFAULT_SHADOW_DEPTH_BIAS, float(3) * STARFIELD_METERS_TO_FO4_UNITS, FO4_DEFAULT_VOLUMETRIC_INTENSITY];
    Some(fo4.iter().flat_map(|v| v.to_le_bytes()).collect())
}

fn scalar(e: &Entry) -> Option<u32> {
    match e.v() {
        V::Uint(n) => Some(n as u32),
        V::Bytes(b) if !b.is_empty() => Some(b.iter().take(4).enumerate().fold(0, |bits, (i, x)| bits | (u32::from(*x) << (i * 8)))),
        _ => None,
    }
}

/// FO4 icons are indexed by type: a Starfield index past FO4's table, or on an unrelated FO4 landmark,
/// breaks the compass.
fn fo4_map_marker_type(source_type: u32) -> u8 {
    match source_type {
        // Akila City, Cydonia, Dazra, Neon, New Atlantis, The Well.
        0..=4 | 61 => 1,
        // Ryujin tower (FO4 Mass Fusion, Trinity Tower).
        5 => 54,
        // Scaled Citadel.
        6 => 53,
        // The Lodge (Cabot House); Bar, Food, Vendors, Realtor (Shamrock Taphouse, Fallon's).
        7 | 51..=55 | 58 => 9,
        // The MAST (State House); NASA; Starborn Obelisk.
        8 | 23 | 50 => 5,
        // Cave, Crystal Grotto, Animal Den.
        10 | 18 | 27 => 0,
        // Mining Base.
        11 => 40,
        // Outpost.
        12 => 3,
        // Science Lab (Cambridge Polymer Labs).
        13 => 33,
        // Natural landmarks, asteroids.
        14 | 16 | 17 | 25 | 26 | 29 | 40 | 41 => 8,
        // Mech/space graveyards, debris field.
        15 | 39 | 46 => 36,
        // Crashed, legendary, derelict ships (Skylanes Flight 1981).
        19 | 36..=38 | 47 => 16,
        // Farm, Industrial, Military Base.
        20 => 26,
        21 => 4,
        22 => 7,
        // Starborn Temple and the six shrines.
        24 | 64..=69 => 20,
        // Frozen water source, boiling hot springs.
        28 | 30 => 39,
        // Acid fog, radiation zone.
        31 | 32 => 41,
        // Star Station, Star Yard, The Eye, The Key.
        33 | 34 | 43 | 44 => 62,
        // Settlements; Player House (Diamond City home).
        35 | 48 | 59 => 13,
        // Distress Call.
        49 => 42,
        // Aid Vendor, Surgery.
        56 | 57 => 31,
        // Transit (Nuka-World Transit Center).
        60 => 73,
        // Trackers Alliance.
        62 => 58,
        _ => FO4_POI_MARKER_TYPE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;
    use conv_rules_fo76::translate::fields::take;

    #[test]
    fn platform_helpers_travel_as_far_as_in_starfield() {
        let w = crate::translate::tests::world();
        let helper = || Entry::fk(b"NAME", w.source_key(PLATFORM_HELPER).unwrap());
        let scale = |v: f32| Entry { sig: *b"XSCL", data: v.to_le_bytes().to_vec(), kind: Kind::Float, sites: vec![] };
        for (fields, expected) in [(vec![helper(), scale(2.0)], 2.0 * PLATFORM_HELPER_SCALE), (vec![helper()], PLATFORM_HELPER_SCALE), (vec![Entry::fk(b"NAME", w.source_key(0x1234).unwrap()), scale(2.0)], 2.0)] {
            let mut c = cand(b"REFR", fields);
            normalize_placed_reference(&w, &mut c);
            assert_eq!(take(&mut c).iter().find(|e| e.is(b"XSCL")).map(|e| f32_at(&e.data, 0)), Some(expected));
        }
    }

    #[test]
    fn quest_containers_are_left_to_the_player() {
        use crate::translate::resources::tests::rec;
        let records = [
            rec(b"CONT", 0x10, &[]),
            rec(b"ACTI", 0x11, &[]),
            rec(b"QUST", 0x12, &[(b"ALFR", 0x901u32.to_le_bytes().to_vec())]),
            rec(b"LCRT", 0x13, &[]),
        ];
        let source = conv_core::plugin::Plugin::from_records("Starfield.esm", &[], &records).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let w = World::new(config, std::sync::Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let step = quest_containers(&w);
        let flags = |placed: u32, base: u32, typed: bool| {
            let mut fields = vec![Entry::fk(b"NAME", w.source_key(base).unwrap())];
            fields.extend(typed.then(|| Entry::fk(b"XLRT", w.source_key(0x13).unwrap())));
            let mut c = cand(b"REFR", fields);
            c.source = conv_translate::site::FormKey { local: placed, ..w.source_key(base).unwrap() };
            step(&w, &mut c);
            c.rec.flags
        };
        assert_eq!(flags(0x900, 0x10, true), NO_AI_ACQUIRE, "by location ref type");
        assert_eq!(flags(0x901, 0x10, false), NO_AI_ACQUIRE, "named by an alias");
        assert_eq!(flags(0x902, 0x10, false), 0, "any other container");
        assert_eq!(flags(0x901, 0x11, true), 0, "not a container");
    }

    #[test]
    fn location_rows_name_the_fo4_cell_of_their_ref() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_translate::world::RunConfig;
        let position: Vec<u8> = [150.0f32, -20.0, 0.0, 0.0, 0.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let refr = Rec { sig: *b"REFR", form_id: 0x900, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"DATA", data: position }] };
        let source = Plugin::from_records("Starfield.esm", &[], &[refr]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let w = World::new(config, std::sync::Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let row = |ref_type: Option<u32>, y: i16, x: i16| -> Vec<u8> {
            let ids = ref_type.into_iter().chain([0x900, 0xA00]).flat_map(u32::to_le_bytes);
            ids.chain(y.to_le_bytes()).chain(x.to_le_bytes()).chain([0xFF; 4]).collect()
        };
        let special = [row(Some(0xB00), -1, 1), row(Some(0xB00), 0x7FFF, 0x7FFF)].concat();
        let mut c = cand(b"LCTN", vec![Entry::bytes(b"LCPR", &row(None, -1, 1)), Entry::bytes(b"LCSR", &special)]);
        location_grids(&w, &mut c);
        assert_eq!(c.rec.subs[0].data, row(None, -1, 2), "150 m is 10499 units");
        assert_eq!(c.rec.subs[1].data, [row(Some(0xB00), -1, 2), row(Some(0xB00), 0x7FFF, 0x7FFF)].concat(), "interior rows have no grid");
    }

    #[test]
    fn place_records_take_fo4_layouts() {
        let w = crate::translate::tests::world();
        let xlig: Vec<u8> = [60.0f32, 2.0, 3.0, 0.5, 10.0, 0.0, 0.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut c = cand(b"REFR", vec![Entry::bytes(b"XLIG", &xlig), Entry::bytes(b"TNAM", &[5, 0]), Entry::bytes(b"XLIG", &[0; 8])]);
        normalize_placed_reference(&w, &mut c);
        let f: Vec<f32> = c.rec.subs[0].data.chunks_exact(4).map(|x| f32::from_le_bytes(x.try_into().unwrap())).collect();
        assert_eq!(f, vec![60.0, 1.0, 3.0 * STARFIELD_METERS_TO_FO4_UNITS, 1.0, 0.5 * STARFIELD_METERS_TO_FO4_UNITS, 0.0]);
        assert_eq!((c.rec.subs[1].data.clone(), c.rec.subs[2].data.len()), (vec![54, 0], 8));
        let mut c = cand(b"CELL", vec![Entry { sig: *b"DATA", data: 0x0003_FFFFu32.to_le_bytes().to_vec(), kind: Kind::Uint(4), sites: vec![] }]);
        normalize_placed_reference(&w, &mut c);
        assert_eq!((c.rec.subs[0].data.clone(), c.kinds[0]), (vec![0xEF, 0x3D], Kind::Bytes));
        {
            use conv_core::plugin::{Plugin, Rec};
            use conv_translate::site::FormKey;
            use conv_translate::world::RunConfig;
            use std::sync::Arc;
            let rec = |sig: &[u8; 4], form_id| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![] };
            let sf = Plugin::from_records("Starfield.esm", &[], &[rec(b"LCTN", 0x04_AEC8), rec(b"ECZN", 0x06_0000)]).unwrap();
            let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
            let w = World::new(config, Arc::new(sf), false, Default::default(), Vec::new(), Vec::new()).unwrap();
            let key = |local| FormKey { plugin: w.names.get("Starfield.esm").unwrap(), local };

            let mut location = cand(b"ACHR", vec![Entry::fk(b"XEZN", key(0x04_AEC8))]);
            normalize_placed_reference(&w, &mut location);
            assert!(location.rec.subs.is_empty());

            let mut zone = cand(b"REFR", vec![Entry::fk(b"XEZN", key(0x06_0000))]);
            normalize_placed_reference(&w, &mut zone);
            assert_eq!(zone.rec.subs[0].data, 0x06_0000u32.to_le_bytes());
        }
        {
            let w = crate::translate::tests::world();
            let mut xtel = vec![0u8; 36];
            xtel[0..4].copy_from_slice(&0x0D_D2A5u32.to_le_bytes());
            xtel[4..8].copy_from_slice(&1.5f32.to_le_bytes());
            xtel[32..36].copy_from_slice(&0x23_422Cu32.to_le_bytes());
            let xndp = [0x2D, 0x12, 0x14, 0, 154, 0, 0, 0];
            let mut c = cand(b"REFR", vec![Entry::bytes(b"XTEL", &xtel), Entry::bytes(b"XNDP", &xndp), Entry::bytes(b"XLKR", &[0; 8])]);
            normalize_placed_reference(&w, &mut c);
            let e = take(&mut c);
            let key = |raw| SiteKind::FormRef(w.source_key(raw).unwrap());
            assert_eq!(e[0].sites, vec![(0, key(0x0D_D2A5)), (32, key(0x23_422C))]);
            assert_eq!((e[0].kind, &e[0].data[4..8]), (Kind::Fitted, &1.5f32.to_le_bytes()[..]), "positions stay");
            assert_eq!(e.iter().map(|e| e.sig).collect::<Vec<_>>(), vec![*b"XTEL", *b"XLKR"], "no navmesh converts, so no door link");
            assert!(e[1].sites.is_empty(), "a null link stays null");
        }
    }
}
