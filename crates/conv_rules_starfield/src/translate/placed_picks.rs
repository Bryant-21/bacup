//! Placed refs whose Starfield base picks its object at run time, resolved to one fixed base per ref:
//!
//! - `BMMO` biome markers. The world's biome (`BIOM`) lists object types per marker type (`KNAM`, then a `KWDA` of type
//!   keywords); the marker stands for any base with one of those keywords and all of the marker's own (`KWDA`: its size).
//!   Flora markers take the biome's flora (`PNAM`), resource markers a leveled list (`LNAM`).
//! - NPC_s that stand for an animal of the planet ([`super::marker_animals`]).
//! - `LVLP` leveled pack-ins: one `PKIN` of the list, or nothing by its chance none.
//!
//! Picks are seeded by the ref's FormID. A picked `PKIN` is flattened with the authored ones.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use conv_core::plugin::{Plugin, Rec};
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::driver::{Cand, Step};
use conv_translate::site::SiteKind;
use conv_translate::world::{Outcome, World};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use super::marker_animals::Animals;
use super::material_swap::source_raw;
use super::util::{f32_at, u32_at};
use crate::biomes::{Biomes, NEUTRAL_BIOME};
use super::weapons::edid;

pub const MARKER_WITHOUT_OBJECT: &str = "starfield_biome_marker_without_object";
pub const LEVELED_PACKIN_NONE: &str = "starfield_leveled_packin_none";

const FLORA_MARKER_TYPE: &str = "MarkerTypePlanetFlora";
const PLANET_HAS_RESOURCE: u16 = 949;
pub(super) const IS_IN_INTERIOR: u16 = 300;
const EVALUATE_AS_STACK: u16 = 0x20;
const WORLD_CHILDREN: i32 = 1;
const CELL_CHILDREN: i32 = 6;
const MAX_LIST_DEPTH: u32 = 8;

fn condition_function(ctda: &[u8]) -> Option<u16> {
    (ctda.len() >= 16).then(|| u16::from_le_bytes([ctda[8], ctda[9]]))
}

/// The first `sig` array of a record: a `BIOM`'s own keywords precede its marker lists.
pub(super) fn form_list(rec: &Rec, sig: &[u8; 4]) -> Vec<u32> {
    rec.first(sig).unwrap_or_default().chunks_exact(4).map(|c| u32_at(c, 0)).collect()
}

pub(super) fn form_field(rec: &Rec, sig: &[u8; 4]) -> u32 {
    rec.first(sig).filter(|d| d.len() == 4).map_or(0, |d| u32_at(d, 0))
}

#[derive(Default)]
struct Biome {
    /// Marker type keyword → object type keywords.
    types: FxHashMap<u32, Vec<u32>>,
    flora: Vec<u32>,
}

impl Biome {
    fn read(rec: &Rec) -> Self {
        let mut biome = Biome { flora: form_list(rec, b"PNAM"), ..Biome::default() };
        let mut marker_type = None;
        for sub in &rec.subs {
            match &sub.sig {
                b"KNAM" if sub.data.len() == 4 => marker_type = Some(u32_at(&sub.data, 0)),
                b"KWDA" => {
                    if let Some(marker_type) = marker_type {
                        biome.types.entry(marker_type).or_default().extend(sub.data.chunks_exact(4).map(|c| u32_at(c, 0)));
                    }
                }
                _ => {}
            }
        }
        biome
    }
}

struct Marker {
    marker_type: u32,
    keywords: Vec<u32>,
    leveled: u32,
    default_object: u32,
}

#[derive(Default)]
struct Picks {
    markers: FxHashMap<u32, Marker>,
    flora_type: Option<u32>,
    biomes: FxHashMap<u32, Biome>,
    world_biomes: FxHashMap<u32, u32>,
    /// Pack-in storage cell → the biome of most worlds its pack-in is placed in, the neutral one's aside.
    storage_biomes: FxHashMap<u32, u32>,
    /// Bases carrying an object type keyword, by that keyword, and all their keywords.
    objects: FxHashMap<u32, Vec<u32>>,
    object_keywords: FxHashMap<u32, FxHashSet<u32>>,
    /// Pack-ins that hold one leveled item ref, and its list.
    single_list_packins: FxHashMap<u32, u32>,
    animals: Animals,
    world_animals: FxHashMap<u32, [Vec<u32>; 2]>,
    lookup: Biomes,
}

impl Picks {
    fn new(source: &Plugin) -> Self {
        let markers: FxHashMap<u32, Marker> = source
            .form_ids(b"BMMO")
            .iter()
            .filter_map(|&raw| {
                let rec = source.read(raw)?;
                Some((raw, Marker { marker_type: form_field(&rec, b"KNAM"), keywords: form_list(&rec, b"KWDA"), leveled: form_field(&rec, b"LNAM"), default_object: form_field(&rec, b"LNA2") }))
            })
            .collect();
        if markers.is_empty() && source.form_ids(b"LVLP").is_empty() {
            return Picks::default();
        }
        let biome_records: Vec<(u32, Rec)> = source.form_ids(b"BIOM").iter().filter_map(|&raw| Some((raw, source.read(raw)?))).collect();
        let biomes: FxHashMap<u32, Biome> = biome_records.iter().map(|(raw, rec)| (*raw, Biome::read(rec))).collect();
        let types: FxHashSet<u32> = biomes.values().flat_map(|b| b.types.values().flatten().copied()).collect();
        let mut objects: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        let mut object_keywords = FxHashMap::default();
        for sig in [b"STAT", b"PKIN"] {
            for &raw in source.form_ids(sig) {
                let keywords: FxHashSet<u32> = source.read(raw).map(|rec| form_list(&rec, b"KWDA").into_iter().collect()).unwrap_or_default();
                let mut typed = false;
                for &keyword in keywords.iter().filter(|k| types.contains(k)) {
                    objects.entry(keyword).or_default().push(raw);
                    typed = true;
                }
                if typed {
                    object_keywords.insert(raw, keywords);
                }
            }
        }
        let world_lookup = Biomes::read(source);
        let worlds: Vec<(u32, Rec)> = source.form_ids(b"WRLD").iter().filter_map(|&raw| Some((raw, source.read(raw)?))).collect();
        let world_biomes: FxHashMap<u32, u32> = worlds.iter().filter_map(|(raw, rec)| Some((*raw, world_lookup.of_world(rec)?))).collect();
        let mut picks = Picks {
            flora_type: source.form_ids(b"KYWD").iter().copied().find(|&raw| source.read(raw).is_some_and(|rec| edid(&rec) == FLORA_MARKER_TYPE)),
            markers,
            biomes,
            world_biomes,
            objects,
            object_keywords,
            animals: Animals::new(source, &world_lookup.all_animals()),
            world_animals: worlds.iter().map(|(raw, rec)| (*raw, world_lookup.animals_of_world(rec))).collect(),
            lookup: world_lookup,
            ..Picks::default()
        };
        picks.read_packins(source);
        picks
    }

    fn read_packins(&mut self, source: &Plugin) {
        let storage: FxHashMap<u32, u32> =
            source.form_ids(b"PKIN").iter().filter_map(|&raw| Some((raw, form_field(&source.read(raw)?, b"CNAM")))).filter(|(_, cell)| *cell != 0).collect();
        let storage_cells: FxHashSet<u32> = storage.values().copied().collect();
        let of_interest = |base: u32| storage.contains_key(&base) || self.animals.is_marker(base) || matches!(source.sig(base).as_ref(), Some(b"BMMO" | b"LVLI"));
        let refs: Vec<(u32, u32)> =
            source.form_ids(b"REFR").par_iter().chain(source.form_ids(b"ACHR")).filter_map(|&raw| Some((raw, source.read(raw)?.first(b"NAME").map(|d| u32_at(d, 0))?))).filter(|&(_, base)| of_interest(base)).collect();
        // Where each pack-in stands: worlds, and storage cells of the pack-ins that hold it.
        let mut placed_in: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        let mut marker_cells: FxHashSet<u32> = FxHashSet::default();
        let mut lists: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for (raw, base) in refs {
            let (world, cell) = place_of(source, raw);
            match (source.sig(base).as_ref(), cell) {
                (Some(b"BMMO" | b"NPC_"), Some(cell)) if storage_cells.contains(&cell) => {
                    marker_cells.insert(cell);
                }
                (Some(b"LVLI"), Some(cell)) if storage_cells.contains(&cell) => lists.entry(cell).or_default().push(base),
                (Some(b"PKIN"), _) => placed_in.entry(storage[&base]).or_default().extend(world.or(cell)),
                _ => {}
            }
        }
        for cell in marker_cells {
            let mut votes: BTreeMap<u32, u32> = BTreeMap::new();
            let (mut seen, mut open) = (FxHashSet::from_iter([cell]), vec![cell]);
            while let Some(at) = open.pop() {
                for &place in placed_in.get(&at).into_iter().flatten() {
                    if let Some(&biome) = self.world_biomes.get(&place) {
                        if biome != NEUTRAL_BIOME {
                            *votes.entry(biome).or_default() += 1;
                        }
                    } else if seen.insert(place) {
                        open.push(place);
                    }
                }
            }
            if let Some((&biome, _)) = votes.iter().max_by_key(|&(&biome, &count)| (count, Reverse(biome))) {
                self.storage_biomes.insert(cell, biome);
            }
        }
        self.single_list_packins = storage.iter().filter_map(|(&packin, cell)| match lists.get(cell)?.as_slice() {
            [list] => Some((packin, *list)),
            _ => None,
        }).collect();
    }

    // shortcut: a marker inside a pack-in resolves once for all its instances, from the biome most of them stand in; resolve it
    // while flattening if one pack-in is ever seen in clashing biomes.
    fn biome_at(&self, source: &Plugin, placed: u32) -> Option<&Biome> {
        let (world, cell) = place_of(source, placed);
        let own = world.and_then(|w| self.world_biomes.get(&w)).or_else(|| self.storage_biomes.get(&cell?));
        self.biomes.get(own.unwrap_or(&NEUTRAL_BIOME))
    }

    fn marker_object(&self, source: &Plugin, marker: &Marker, placed: u32) -> Option<u32> {
        if marker.leveled != 0 {
            return leveled_pick(source, marker.leveled, placed, 0);
        }
        let biome = self.biome_at(source, placed)?;
        if Some(marker.marker_type) == self.flora_type {
            return pick(&biome.flora, placed, marker.marker_type);
        }
        let mut objects: Vec<u32> = biome.types.get(&marker.marker_type)?.iter().filter_map(|t| self.objects.get(t)).flatten().copied().collect();
        objects.retain(|o| marker.keywords.iter().all(|k| self.object_keywords[o].contains(k)));
        objects.sort_unstable();
        objects.dedup();
        pick(&objects, placed, marker.marker_type).or(Some(marker.default_object).filter(|&o| o != 0))
    }

    /// One animal for all of a stand-in's refs in a place, so that a herd is of one kind.
    fn animal(&self, source: &Plugin, stand_in: u32, placed: u32) -> Option<u32> {
        let (world, cell) = place_of(source, placed);
        let place = world.or(cell).unwrap_or(0);
        let inside = || [self.storage_biomes.get(&place).copied().unwrap_or(NEUTRAL_BIOME), NEUTRAL_BIOME].map(|biome| self.lookup.animals(biome));
        let choices = self.world_animals.get(&place).cloned().unwrap_or_else(inside);
        choices.into_iter().find_map(|animals| pick(&self.animals.fitting(stand_in, animals, world.is_none()), place, stand_in))
    }

    fn leveled_packin(&self, source: &Plugin, list: u32, placed: u32) -> Option<u32> {
        let packin = leveled_pick(source, list, placed, 0)?;
        // A pack-in around one ore list: picked here, each ref gets its own ore, where the pack-in's own ref would give every one the same.
        let ore = self.single_list_packins.get(&packin).and_then(|&items| leveled_pick(source, items, placed, 0)).filter(|&o| source.sig(o) == Some(*b"FLOR"));
        Some(ore.unwrap_or(packin))
    }
}

/// `(world, cell)` a placed ref stands in.
fn place_of(source: &Plugin, placed: u32) -> (Option<u32>, Option<u32>) {
    let label = |kind: i32| source.group_path(placed).iter().find(|g| g.kind == kind).map(|g| u32::from_le_bytes(g.label));
    (label(WORLD_CHILDREN), label(CELL_CHILDREN))
}

/// splitmix64 of the ref and what is being decided for it.
fn roll(placed: u32, salt: u32) -> u64 {
    let mut x = ((u64::from(placed & 0x00FF_FFFF) << 32) | u64::from(salt)).wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn pick(from: &[u32], placed: u32, salt: u32) -> Option<u32> {
    (!from.is_empty()).then(|| from[(roll(placed, salt) % from.len() as u64) as usize])
}

/// Whether an entry's condition can hold for a fixed ref: any resource may be on its planet, a pack-in's cell counts as an
/// interior, and nothing else (a quest, a faction's location) is known.
fn entry_condition_holds(source: &Plugin, ctda: &[u8], placed: u32) -> bool {
    match condition_function(ctda) {
        Some(PLANET_HAS_RESOURCE) => true,
        Some(IS_IN_INTERIOR) => (f32_at(ctda, 4) == 1.0) == place_of(source, placed).0.is_none(),
        _ => false,
    }
}

/// One form of a leveled list for the ref, `None` by chance none. Conditions on the list itself are ignored. Every row of
/// these lists is level 1.
fn leveled_pick(source: &Plugin, list: u32, placed: u32, depth: u32) -> Option<u32> {
    if depth > MAX_LIST_DEPTH {
        return None;
    }
    let rec = source.read(list)?;
    let misses = |chance_none: f32, salt: u32| (roll(placed, salt) % 10_000) as f32 / 100.0 < chance_none;
    if rec.first(b"LVLD").filter(|d| d.len() == 4).is_some_and(|d| misses(f32_at(d, 0), list)) {
        return None;
    }
    let mut rows: Vec<(u32, u8, bool)> = Vec::new();
    for sub in &rec.subs {
        match &sub.sig {
            b"LVLO" if sub.data.len() >= 12 => rows.push((u32_at(&sub.data, 4), sub.data[10], true)),
            b"CTDA" => {
                if let Some(row) = rows.last_mut() {
                    row.2 &= entry_condition_holds(source, &sub.data, placed);
                }
            }
            _ => {}
        }
    }
    let mut rows: Vec<(usize, u32, u8)> = rows.into_iter().enumerate().filter(|(_, row)| row.2).map(|(at, (form, chance_none, _))| (at, form, chance_none)).collect();
    let stack = rec.first(b"LVLF").is_some_and(|d| d.len() == 2 && u16::from_le_bytes([d[0], d[1]]) & EVALUATE_AS_STACK != 0);
    if !stack && !rows.is_empty() {
        let at = (roll(placed, !list) % rows.len() as u64) as usize;
        rows = vec![rows[at]];
    }
    rows.into_iter().find_map(|(at, form, chance_none)| {
        if misses(f32::from(chance_none), list ^ ((at as u32 + 1) << 24)) {
            return None;
        }
        match source.sig(form)?.as_ref() {
            b"LVLI" | b"LVLP" => leveled_pick(source, form, placed, depth + 1),
            _ => Some(form),
        }
    })
}

/// The raw FormID of a placed ref's base.
pub(super) fn base_raw(world: &World, c: &Cand) -> Option<u32> {
    let name = c.rec.subs.iter().position(|s| s.sig == *b"NAME")? as u32;
    c.rec.sites.iter().find(|s| s.sub == name).and_then(|s| match s.kind {
        SiteKind::FormRef(key) => source_raw(world, key),
        _ => None,
    })
}

pub fn step(world: &World) -> Step {
    let picks = Picks::new(&world.source);
    Box::new(move |world, c| {
        let source = &world.source;
        if c.rec.sig == *b"NPC_" {
            // shortcut: a stand-in quests or lists use has one animal of the neutral biome; pick by planet once they need it.
            if let Some((marker, animal)) = source_raw(world, c.source).and_then(|npc| {
                let marker = picks.animals.marker(npc)?;
                Some((world.source_key(marker)?, world.source_key(pick(&picks.animals.fitting(npc, picks.lookup.animals(NEUTRAL_BIOME), false), npc, marker)?)?))
            }) {
                let sites: Vec<(u32, u32)> = c.rec.sites.iter().filter(|s| s.kind == SiteKind::FormRef(marker)).map(|s| (s.sub, s.off)).collect();
                sites.into_iter().for_each(|(sub, off)| c.rec.set_form_ref(sub as usize, off as usize, animal));
            }
            return Outcome::KEEP;
        }
        if !matches!(&c.rec.sig, b"REFR" | b"ACHR") {
            return Outcome::KEEP;
        }
        let (Some(base), Some(placed)) = (base_raw(world, c), source_raw(world, c.source)) else { return Outcome::KEEP };
        let picked = match source.sig(base).as_ref() {
            Some(b"NPC_") if picks.animals.is_marker(base) => match picks.animal(source, base, placed) {
                Some(animal) => animal,
                None => return Outcome::drop(MARKER_WITHOUT_OBJECT, "no animal of its planet fits the marker"),
            },
            Some(b"BMMO") => match picks.markers.get(&base).and_then(|marker| picks.marker_object(source, marker, placed)) {
                Some(object) => object,
                None => return Outcome::drop(MARKER_WITHOUT_OBJECT, "its biome has nothing for the marker"),
            },
            Some(b"LVLP") => match picks.leveled_packin(source, base, placed) {
                Some(packin) => packin,
                None => return Outcome::drop(LEVELED_PACKIN_NONE, "chance none, or every entry has an unmet condition"),
            },
            _ => return Outcome::KEEP,
        };
        let Some(key) = world.source_key(picked) else { return Outcome::KEEP };
        edit(c, |entries| {
            for name in entries.iter_mut().filter(|e| e.is(b"NAME")) {
                *name = Entry::fk(b"NAME", key);
            }
        });
        Outcome::KEEP
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::translate::records::tests::cand;
    use crate::translate::resources::tests::{rec, z};
    use conv_translate::world::RunConfig;

    const ROCK: u32 = 0x10;
    const TREE: u32 = 0x11;
    const FLORA: u32 = 0x12;
    const ROUGH: u32 = 0x13;
    const SMALL: u32 = 0x14;
    const HUNTER: u32 = 0x16;
    const SWIMMER: u32 = 0x17;

    fn ids(forms: &[u32]) -> Vec<u8> {
        forms.iter().flat_map(|f| f.to_le_bytes()).collect()
    }

    fn row(form: u32, chance_none: u8) -> Vec<u8> {
        [&[1, 0, 0, 0][..], &form.to_le_bytes(), &[1, 0, chance_none, 0]].concat()
    }

    fn condition(function: u16, value: f32, parameter: u32) -> Vec<u8> {
        let mut d = vec![0u8; 32];
        d[4..8].copy_from_slice(&value.to_le_bytes());
        d[8..10].copy_from_slice(&function.to_le_bytes());
        d[12..16].copy_from_slice(&parameter.to_le_bytes());
        d
    }

    fn world() -> World {
        let none = |percent: f32| percent.to_le_bytes().to_vec();
        let records = [
            rec(b"KYWD", FLORA, &[(b"EDID", z(FLORA_MARKER_TYPE))]),
            rec(b"BIOM", NEUTRAL_BIOME, &[(b"KWDA", ids(&[0x15])), (b"PNAM", ids(&[0x40])), (b"KNAM", ids(&[ROCK])), (b"KWDA", ids(&[ROUGH]))]),
            rec(b"STAT", 0x30, &[(b"KWDA", ids(&[ROUGH, SMALL]))]),
            rec(b"STAT", 0x31, &[(b"KWDA", ids(&[ROUGH]))]),
            rec(b"STAT", 0x32, &[(b"KWDA", ids(&[ROUGH, SMALL]))]),
            rec(b"FLOR", 0x40, &[]),
            rec(b"BMMO", 0x50, &[(b"KNAM", ids(&[ROCK])), (b"KWDA", ids(&[SMALL]))]),
            rec(b"BMMO", 0x51, &[(b"KNAM", ids(&[TREE]))]),
            rec(b"BMMO", 0x52, &[(b"KNAM", ids(&[FLORA]))]),
            rec(b"BMMO", 0x53, &[(b"KNAM", ids(&[0])), (b"LNAM", ids(&[0])), (b"CTDA", condition(560, 1.0, HUNTER)), (b"CTDA", condition(837, 0.0, 0x54))]),
            rec(b"CNDF", 0x54, &[(b"CTDA", condition(560, 1.0, SWIMMER))]),
            rec(b"BMMO", 0x55, &[(b"CTDA", condition(560, 1.0, SWIMMER)), (b"CTDA", condition(560, 0.0, HUNTER))]),
            rec(b"NPC_", 0x80, &[(b"TPLT", ids(&[0x53]))]),
            rec(b"NPC_", 0x81, &[(b"TPLT", ids(&[0x55]))]),
            rec(b"NPC_", 0x90, &[(b"KWDA", ids(&[HUNTER]))]),
            rec(b"NPC_", 0x91, &[(b"KWDA", ids(&[SMALL]))]),
            rec(b"NPC_", 0x92, &[(b"KWDA", ids(&[HUNTER, SWIMMER]))]),
            rec(b"PNDT", 0xA0, &[(b"PPBD", ids(&[NEUTRAL_BIOME, 0, 0, 0, 3, 0x90, 0x91, 0x92]))]),
            rec(b"PKIN", 0x60, &[]),
            rec(b"PKIN", 0x61, &[]),
            rec(b"LVLP", 0x70, &[(b"LVLD", none(0.0)), (b"LVLO", row(0x60, 0)), (b"CTDA", condition(543, 1.0, 0x99)), (b"LVLO", row(0x71, 0)), (b"CTDA", condition(PLANET_HAS_RESOURCE, 1.0, 0x98))]),
            rec(b"LVLP", 0x71, &[(b"LVLD", none(0.0)), (b"LVLO", row(0x60, 0)), (b"CTDA", condition(IS_IN_INTERIOR, 0.0, 0)), (b"LVLO", row(0x61, 0)), (b"CTDA", condition(IS_IN_INTERIOR, 1.0, 0))]),
            rec(b"LVLP", 0x72, &[(b"LVLD", none(50.0)), (b"LVLO", row(0x61, 0))]),
        ];
        let source = Plugin::from_records("Starfield.esm", &[], &records).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap()
    }

    fn placed_base(world: &World, step: &Step, placed: u32, base: u32) -> Option<u32> {
        let mut c = cand(b"REFR", vec![Entry::fk(b"NAME", world.source_key(base).unwrap())]);
        c.source = world.source_key(placed).unwrap();
        let outcome = step(world, &mut c);
        c.apply(outcome).then(|| base_raw(world, &c).unwrap())
    }

    #[test]
    fn a_marker_takes_an_object_of_its_type_and_size() {
        let w = world();
        let step = step(&w);
        let rocks: FxHashSet<u32> = (0x1000..0x1040).map(|placed| placed_base(&w, &step, placed, 0x50).unwrap()).collect();
        assert_eq!(rocks, FxHashSet::from_iter([0x30, 0x32]), "both small rocks, never the unsized one");
        assert_eq!(placed_base(&w, &step, 0x1000, 0x50), placed_base(&w, &step, 0x1000, 0x50));
        assert_eq!(placed_base(&w, &step, 0x1000, 0x52), Some(0x40));
        assert_eq!(placed_base(&w, &step, 0x1000, 0x51), None, "the biome has no trees");
        assert_eq!(placed_base(&w, &step, 0x1000, 0x53), None, "a creature marker placed on its own");
    }

    #[test]
    fn a_stand_in_becomes_an_animal_its_marker_allows() {
        let w = world();
        let step = step(&w);
        assert_eq!(placed_base(&w, &step, 0x1000, 0x80), Some(0x90), "hunts and does not swim");
        assert_eq!(placed_base(&w, &step, 0x1000, 0x81), None, "nothing here swims and does not hunt");
        assert_eq!(placed_base(&w, &step, 0x1000, 0x91), Some(0x91));
        let key = |raw| w.source_key(raw).unwrap();
        let mut npc = cand(b"NPC_", vec![Entry::fk(b"TPLT", key(0x53))]);
        npc.source = key(0x80);
        step(&w, &mut npc);
        assert_eq!(npc.rec.sites[0].kind, SiteKind::FormRef(key(0x90)), "where no ref picks for it");
    }

    #[test]
    fn a_leveled_packin_honours_conditions_and_chance_none() {
        let w = world();
        let step = step(&w);
        assert_eq!(placed_base(&w, &step, 0x1000, 0x70), Some(0x61), "the quest entry never passes; the nested list does, with its indoor entry");
        let kept = (0x1000..0x1400).filter(|&placed| placed_base(&w, &step, placed, 0x72).is_some()).count();
        assert!((400..624).contains(&kept), "half of 1024: {kept}");
    }
}
