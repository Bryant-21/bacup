//! What a Starfield world takes from its biome. FO4 has no biomes: a converted world needs the ground
//! textures, ground cover, climate and music Starfield looks up at run time put on its own records.

use conv_core::plugin::{Plugin, Rec};
use rustc_hash::FxHashMap;

/// `SavannaLife01`, dirt and dry grass: the look of a world Starfield places anywhere. A lifeless biome would leave the
/// shrub, tree and flora markers of those worlds without an object.
pub const NEUTRAL_BIOME: u32 = 0x2C_998C;
const OVERLAY_COMPONENT: &[u8] = b"BGSWorldSpaceOverlay_Component";
const BIOME_HAS_KEYWORD: u16 = 859;
const OCEAN: u8 = 1;
const GROUND_ROW: usize = 12;

/// The placeholder LTEX a world's terrain paints -> the `LNAM` row (its mask) of the layer that replaces it.
const PLACEHOLDERS: [(u32, u32); 7] = [
    (0x01_0861, 0), // LDefault006Base
    (0x01_0860, 1), // LDefault005Flow
    (0x01_085F, 2), // LDefault004FlatOut
    (0x01_085E, 3), // LDefault003FlatIn
    (0x01_085D, 4), // LDefault002Talus
    (0x01_085C, 5), // LDefault001Solid
    (0x12_35C2, 6), // LDirtFootprints01, the path
];

struct Layer {
    slot: u32,
    ltex: u32,
    cover: u32,
}

#[derive(Default)]
struct Biome {
    layers: Vec<Layer>,
    keywords: Vec<u32>,
    climate: Option<u32>,
    music: Option<u32>,
    ocean: bool,
    /// Summed share of every planet, in percent.
    spread: f32,
}

/// A world's ground, by LTEX object id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ground {
    /// Placeholder layer -> the biome's layer.
    pub layers: FxHashMap<u32, u32>,
    /// Layer -> its ground cover (`GCVR`); absent when it has none.
    pub covers: FxHashMap<u32, u32>,
}

#[derive(Default)]
pub struct Biomes {
    /// Most widespread first.
    biomes: Vec<(u32, Biome)>,
    /// (star system, planet) -> its biomes and their share.
    planets: FxHashMap<(u32, u32), Vec<(u32, f32)>>,
    /// The animals (`NPC_`) of each biome of each planet.
    animals: Vec<(Option<(u32, u32)>, u32, Vec<u32>)>,
    /// LTEX -> the ground cover most biomes put on it, 0 for none.
    usual_covers: FxHashMap<u32, u32>,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn form(data: &[u8]) -> Option<u32> {
    u32_at(data, 0).filter(|&id| id != 0)
}

impl Biome {
    fn read(rec: &Rec) -> Self {
        Biome {
            layers: rec
                .subs
                .iter()
                .filter(|s| s.sig == *b"LNAM" && s.data.len() == GROUND_ROW)
                .filter_map(|s| Some(Layer { slot: u32_at(&s.data, 0)?, ltex: u32_at(&s.data, 4)?, cover: u32_at(&s.data, 8)? }))
                .filter(|l| l.ltex != 0)
                .collect(),
            keywords: rec.first(b"KWDA").unwrap_or_default().chunks_exact(4).filter_map(form).collect(),
            climate: rec.first(b"ENAM").and_then(form),
            music: rec.first(b"BIMT").and_then(form),
            ocean: rec.first(b"TNAM").and_then(|d| d.first()) == Some(&OCEAN),
            spread: 0.0,
        }
    }

    /// Whether the biome passes the world's `BiomeHasKeyword` conditions. The rest (human presence, distance, ...)
    /// pass: they choose where Starfield places the world, not what its ground is.
    fn passes(&self, world: &Rec) -> bool {
        conditions_pass(world, |function, parameter| (function == BIOME_HAS_KEYWORD).then(|| self.keywords.contains(&parameter)))
    }
}

/// Whether a record's yes-or-no conditions hold, by what `holds` says of a function and its first parameter; one it does
/// not know (`None`) passes.
pub(crate) fn conditions_pass(rec: &Rec, holds: impl Fn(u16, u32) -> Option<bool>) -> bool {
    let mut group = None;
    for s in rec.subs.iter().filter(|s| s.sig == *b"CTDA" && s.data.len() >= 16) {
        let d = &s.data;
        let passes = holds(u16::from_le_bytes([d[8], d[9]]), u32_at(d, 12).unwrap_or(0)).is_none_or(|has| {
            let wanted = u32_at(d, 4).is_some_and(|v| f32::from_bits(v) != 0.0);
            let not_equal = d[0] >> 5 == 1;
            (has == wanted) != not_equal
        });
        let any = group.unwrap_or(false) || passes;
        let or_next = d[0] & 1 != 0;
        if !or_next && !any {
            return false;
        }
        group = or_next.then_some(any);
    }
    group.unwrap_or(true)
}

/// The animals of a `PNDT` biome row (`PPBD`).
fn row_animals(row: &[u8]) -> Vec<u32> {
    let count = u32_at(row, 16).unwrap_or(0) as usize;
    (0..count).map_while(|n| u32_at(row, 20 + 4 * n)).collect()
}

/// The planet a world lies on: `SNAM` (star system) and `PNAM` (planet) of its overlay component.
fn planet(world: &Rec) -> Option<(u32, u32)> {
    let start = world.subs.iter().position(|s| s.sig == *b"BFCB" && s.data.starts_with(OVERLAY_COMPONENT))?;
    let fields = world.subs[start..].iter().take_while(|s| s.sig != *b"BFCE");
    let value = |sig| fields.clone().find(|s| s.sig == sig).and_then(|s| u32_at(&s.data, 0));
    Some((value(*b"SNAM")?, value(*b"PNAM")?))
}

impl Biomes {
    pub fn read(source: &Plugin) -> Self {
        let mut spread: FxHashMap<u32, f32> = FxHashMap::default();
        let mut planets = FxHashMap::default();
        let mut animals = Vec::new();
        for rec in source.form_ids(b"PNDT").iter().filter_map(|&id| source.read(id)) {
            let shares: Vec<(u32, f32)> =
                rec.subs.iter().filter(|s| s.sig == *b"PPBD").filter_map(|s| Some((u32_at(&s.data, 0)?, f32::from_bits(u32_at(&s.data, 4)?)))).collect();
            for (biome, share) in &shares {
                *spread.entry(*biome).or_default() += share;
            }
            // A shorter GNAM comes first.
            let key = rec.subs.iter().filter(|s| s.sig == *b"GNAM").find_map(|s| Some((u32_at(&s.data, 0)?, u32_at(&s.data, 8)?)));
            animals.extend(rec.subs.iter().filter(|s| s.sig == *b"PPBD").filter_map(|s| Some((key, u32_at(&s.data, 0)?, row_animals(&s.data)))));
            if let Some(key) = key {
                planets.entry(key).or_insert(shares);
            }
        }
        let mut biomes: Vec<(u32, Biome)> = source
            .form_ids(b"BIOM")
            .iter()
            .filter_map(|&id| Some((id, Biome { spread: spread.get(&id).copied().unwrap_or(0.0), ..Biome::read(&source.read(id)?) })))
            .collect();
        biomes.sort_by(|a, b| b.1.spread.total_cmp(&a.1.spread).then(a.0.cmp(&b.0)));
        let mut counts: FxHashMap<u32, FxHashMap<u32, u32>> = FxHashMap::default();
        for layer in biomes.iter().flat_map(|(_, b)| &b.layers) {
            *counts.entry(layer.ltex).or_default().entry(layer.cover).or_default() += 1;
        }
        let usual_covers = counts.into_iter().filter_map(|(ltex, covers)| Some((ltex, covers.into_iter().max_by_key(|&(cover, n)| (n, std::cmp::Reverse(cover)))?.0))).collect();
        Biomes { biomes, planets, animals, usual_covers }
    }

    fn get(&self, id: u32) -> Option<&Biome> {
        self.biomes.iter().find(|(b, _)| *b == id).map(|(_, b)| b)
    }

    /// The world's own biome, else the largest land biome of its planet, else the most widespread one with its climate.
    /// A world Starfield places anywhere takes the neutral biome, or the most widespread one its conditions allow.
    pub fn of_world(&self, world: &Rec) -> Option<u32> {
        let own = world.subs.iter().filter(|s| s.sig == *b"BNAM").filter_map(|s| form(&s.data)).find(|&id| self.get(id).is_some());
        let allowed = |id: u32| self.get(id).is_some_and(|b| !b.ocean && b.passes(world));
        let on_planet = || {
            let shares = self.planets.get(&planet(world)?)?;
            shares.iter().filter(|(id, _)| allowed(*id)).max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0))).map(|(id, _)| *id)
        };
        let with_climate = || {
            let climate = world.first(b"CNAM").and_then(form)?;
            self.biomes.iter().find(|(_, b)| b.climate == Some(climate)).map(|(id, _)| *id)
        };
        let anywhere = || {
            allowed(NEUTRAL_BIOME)
                .then_some(NEUTRAL_BIOME)
                .or_else(|| self.biomes.iter().find(|(id, _)| allowed(*id)).map(|(id, _)| *id))
                .or_else(|| self.biomes.iter().find(|(_, b)| b.passes(world)).map(|(id, _)| *id))
        };
        own.or_else(on_planet).or_else(with_climate).or_else(anywhere)
    }

    /// The animals of a biome, on every planet that has it.
    pub fn animals(&self, biome: u32) -> Vec<u32> {
        self.animals_where(|_, of| of == biome)
    }

    /// The animals of the world's biome on its planet, then those of all the planet. A world Starfield places anywhere has
    /// those of its biome on every planet, then those of the neutral biome.
    pub fn animals_of_world(&self, world: &Rec) -> [Vec<u32>; 2] {
        let biome = self.of_world(world);
        match planet(world).filter(|p| self.planets.contains_key(p)) {
            Some(planet) => [self.animals_where(|on, of| on == Some(planet) && Some(of) == biome), self.animals_where(|on, _| on == Some(planet))],
            None => [biome, Some(NEUTRAL_BIOME)].map(|b| b.map(|b| self.animals(b)).unwrap_or_default()),
        }
    }

    pub fn all_animals(&self) -> Vec<u32> {
        self.animals_where(|_, _| true)
    }

    fn animals_where(&self, row: impl Fn(Option<(u32, u32)>, u32) -> bool) -> Vec<u32> {
        let mut found: Vec<u32> = self.animals.iter().filter(|(planet, biome, _)| row(*planet, *biome)).flat_map(|(_, _, animals)| animals).copied().collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    fn biome(&self, world: &Rec) -> Option<&Biome> {
        self.get(self.of_world(world)?)
    }

    /// The world's own climate (`CNAM`), else its biome's.
    pub fn climate(&self, world: &Rec) -> Option<u32> {
        world.first(b"CNAM").and_then(form).or_else(|| self.biome(world)?.climate)
    }

    /// The world's own music (`ZNAM`), else its biome's.
    pub fn music(&self, world: &Rec) -> Option<u32> {
        world.first(b"ZNAM").and_then(form).or_else(|| self.biome(world)?.music)
    }

    pub fn ground(&self, world: &Rec) -> Ground {
        let none = Biome::default();
        let biome = self.biome(world).unwrap_or(&none);
        let slot = |slot: u32| biome.layers.iter().find(|l| l.slot == slot).map(|l| l.ltex);
        let layers = PLACEHOLDERS.iter().filter_map(|&(ltex, row)| Some((ltex, slot(row).or_else(|| slot(0))?))).collect();
        let mut covers = self.usual_covers.clone();
        // A biome may use one layer in two slots and cover only one of them.
        for layer in biome.layers.iter().filter(|l| l.cover == 0).chain(biome.layers.iter().rev().filter(|l| l.cover != 0)) {
            covers.insert(layer.ltex, layer.cover);
        }
        covers.retain(|_, cover| *cover != 0);
        Ground { layers, covers }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() }
    }

    fn ids(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn share(biome: u32, percent: f32) -> (&'static [u8; 4], Vec<u8>) {
        (b"PPBD", ids(&[biome, percent.to_bits()]))
    }

    fn has_keyword(op: u8, keyword: u32) -> (&'static [u8; 4], Vec<u8>) {
        (b"CTDA", [ids(&[u32::from(op), 1f32.to_bits()]), 859u32.to_le_bytes().to_vec(), ids(&[keyword])].concat())
    }

    fn overlay(system: u32, planet: u32) -> Vec<(&'static [u8; 4], Vec<u8>)> {
        vec![(b"BFCB", [OVERLAY_COMPONENT, b"\0"].concat()), (b"SNAM", ids(&[system])), (b"PNAM", ids(&[planet])), (b"BNAM", ids(&[0x600])), (b"BFCE", vec![])]
    }

    const FOREST: u32 = 0x700;
    const SEA: u32 = 0x701;
    const SNOW: u32 = 0x702;
    const FROZEN: u32 = 0x900;

    fn source() -> Plugin {
        let records = [
            rec(b"BIOM", FOREST, vec![
                (b"KWDA", ids(&[0x901])), (b"TNAM", vec![0]), (b"ENAM", ids(&[0xC1])), (b"BIMT", ids(&[0x500])),
                (b"LNAM", ids(&[0, 0x100, 0])), (b"LNAM", ids(&[2, 0x101, 0x201])), (b"LNAM", ids(&[3, 0x101, 0])),
            ]),
            rec(b"BIOM", SEA, vec![(b"KWDA", ids(&[0x902])), (b"TNAM", vec![OCEAN]), (b"ENAM", ids(&[0xC2])), (b"LNAM", ids(&[0, 0x102, 0x202]))]),
            rec(b"BIOM", SNOW, vec![(b"KWDA", ids(&[FROZEN])), (b"TNAM", vec![0]), (b"ENAM", ids(&[0xC3])), (b"LNAM", ids(&[0, 0x103, 0])), (b"LNAM", ids(&[1, 0x102, 0x202]))]),
            rec(b"BIOM", NEUTRAL_BIOME, vec![(b"TNAM", vec![0]), (b"ENAM", ids(&[0xC4])), (b"LNAM", ids(&[0, 0x104, 0]))]),
            rec(b"PNDT", 0xA00, vec![(b"GNAM", ids(&[7])), (b"GNAM", ids(&[9, 0, 2])), share(SEA, 60.0), share(FOREST, 30.0), share(SNOW, 10.0)]),
            rec(b"PNDT", 0xA01, vec![(b"GNAM", ids(&[9, 0, 3])), share(SNOW, 90.0)]),
            rec(b"STAT", 0x600, vec![]),
        ];
        Plugin::from_records("Starfield.esm", &[], &records).unwrap()
    }

    #[test]
    fn a_world_finds_its_biome() {
        let biomes = Biomes::read(&source());
        let of = |subs| biomes.of_world(&rec(b"WRLD", 0x800, subs));
        let mut own = overlay(9, 3);
        own.push((b"BNAM", ids(&[FOREST])));
        assert_eq!(of(own), Some(FOREST), "its own, not the overlay's BNAM or planet");
        assert_eq!(of(overlay(9, 2)), Some(FOREST), "the planet's largest land biome");
        assert_eq!(of(vec![(b"CNAM", ids(&[0xC3]))]), Some(SNOW), "the biome with its climate");
        assert_eq!(of(vec![]), Some(NEUTRAL_BIOME));
        assert_eq!(of(vec![has_keyword(0, FROZEN)]), Some(SNOW));
        assert_eq!(of(vec![has_keyword(1, 0x901), has_keyword(0x20, FROZEN)]), Some(NEUTRAL_BIOME), "(forest or not frozen)");
        assert_eq!(of(vec![has_keyword(0, 0x902)]), Some(SEA), "sea only when nothing else passes");
    }

    #[test]
    fn a_world_has_the_animals_of_its_planet() {
        let row = |biome: u32, share: f32, animals: &[u32]| (b"PPBD", ids(&[&[biome, share.to_bits(), 0, 0, animals.len() as u32][..], animals, &[0]].concat()));
        let biomes = Biomes::read(&Plugin::from_records("Starfield.esm", &[], &[
            rec(b"BIOM", FOREST, vec![(b"TNAM", vec![0])]),
            rec(b"BIOM", SNOW, vec![(b"TNAM", vec![0])]),
            rec(b"PNDT", 0xA00, vec![(b"GNAM", ids(&[9, 0, 2])), row(FOREST, 60.0, &[0x31, 0x30]), row(SNOW, 10.0, &[0x32])]),
            rec(b"PNDT", 0xA01, vec![(b"GNAM", ids(&[9, 0, 3])), row(FOREST, 90.0, &[]), row(SNOW, 5.0, &[0x33])]),
            rec(b"PNDT", 0xA02, vec![(b"GNAM", ids(&[9, 0, 4])), row(FOREST, 90.0, &[])]),
        ]).unwrap());
        let of = |subs| biomes.animals_of_world(&rec(b"WRLD", 0x800, subs));
        assert_eq!(of(overlay(9, 2)), [vec![0x30, 0x31], vec![0x30, 0x31, 0x32]]);
        assert_eq!(of(overlay(9, 3)), [vec![], vec![0x33]]);
        assert!(of(overlay(9, 4)).concat().is_empty(), "a planet without animals");
        assert_eq!(of(vec![(b"BNAM", ids(&[SNOW]))]), [vec![0x32, 0x33], vec![]], "of no planet");
    }

    #[test]
    fn a_world_takes_ground_climate_and_music_from_its_biome() {
        let biomes = Biomes::read(&source());
        let forest = rec(b"WRLD", 0x800, vec![(b"BNAM", ids(&[FOREST]))]);
        let ground = biomes.ground(&forest);
        assert_eq!(ground.layers[&0x01_0861], 0x100);
        assert_eq!(ground.layers[&0x01_085F], 0x101);
        assert_eq!(ground.layers[&0x01_085C], 0x100, "a slot the biome leaves out takes its base layer");
        assert_eq!(ground.covers.get(&0x101), Some(&0x201), "covered in one of its two slots");
        assert_eq!(ground.covers.get(&0x102), Some(&0x202), "a layer of other biomes keeps its usual cover");
        assert!(!ground.covers.contains_key(&0x100));
        assert_eq!((biomes.climate(&forest), biomes.music(&forest)), (Some(0xC1), Some(0x500)));
        let own = rec(b"WRLD", 0x801, vec![(b"BNAM", ids(&[FOREST])), (b"CNAM", ids(&[0xC9])), (b"ZNAM", ids(&[0x501]))]);
        assert_eq!((biomes.climate(&own), biomes.music(&own)), (Some(0xC9), Some(0x501)));
        let null = rec(b"WRLD", 0x802, vec![(b"BNAM", ids(&[FOREST])), (b"ZNAM", ids(&[0]))]);
        assert_eq!(biomes.music(&null), Some(0x500));
    }
}
