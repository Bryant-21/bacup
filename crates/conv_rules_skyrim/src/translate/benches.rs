//! Skyrim crafting benches. FO4 has no menu for `WBDT` type 1 and opens the CookingMenu, its general recipe menu, for
//! type 5. The weapon, armor and alchemy types (2, 7, 5) have the same number in both games. A menu opens once the
//! player is on the bench, which takes an `AnimFurn*` keyword (the animations) and an `SNAM` row (the place to stand).
//! Skyrim keeps the place in the model and has no such keywords.

use std::f32::consts::FRAC_PI_2;

use conv_rules_legacy::translate::fields::{edit, Entry};
use conv_rules_legacy::translate::lane_a::{add_fo4_keywords, THROUGH_GEOMETRY_KEYWORDS};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::World;
use rustc_hash::FxHashSet;

const CREATE_OBJECT: u8 = 1;
const WEAPONS: u8 = 2;
const ALCHEMY: u8 = 5;
const ARMOR: u8 = 7;
const HAS_MODEL: u32 = 0x4000_0000;

/// `FurnitureScaleActorToOne` and `Workbench_General`, on every vanilla bench.
const BENCH_KEYWORDS: [u32; 2] = [0x12_F848, 0x09_1FD4];

const ANIM_WOOD_COOKING_FIRE: u32 = 0x10_C3B7;
const ANIM_COOKING_SPIT: u32 = 0x14_FBCE;
const ANIM_COOKING_STOVE: u32 = 0x18_65BA;
const ANIM_ARMOR_WORKBENCH: u32 = 0x14_D04F;
const ANIM_WEAPONS_WORKBENCH: u32 = 0x17_B3A2;
const ANIM_CHEMISTRY_STATION: u32 = 0x14_87BE;

/// The keyword FO4's chemistry recipes name as their bench. Skyrim's alchemy has no recipes of its own.
const WORKBENCH_CHEMLAB: u32 = 0x10_2158;
const WORKBENCH_ARMOR: u32 = 0x06_57FF;

/// The models whose `BSFurnitureMarkerNode` is off the model's origin: x, y, heading. Its height is not the floor's:
/// Skyrim places a forge (34) and a smelter (0) at the same height, so every bench stands on its origin.
const OFF_ORIGIN: [(&str, [f32; 3]); 3] =
    [("sfarmhousemill.nif", [142.0, 0.0, 0.0]), ("firespitcooking.nif", [-31.9, -45.1, 0.0]), ("blacksmithworkbench01.nif", [-61.8, 0.0, FRAC_PI_2])];

/// How far in front of a model without a marker the player stands.
const ARM_REACH: f32 = 20.0;

/// The keywords some recipe names as its bench.
pub struct RecipeBenches(FxHashSet<FormKey>);

impl RecipeBenches {
    pub fn of(world: &World) -> Self {
        let bench = |&id: &u32| world.source_key(u32::from_le_bytes(world.source.read(id)?.first(b"BNAM")?.try_into().ok()?));
        Self(world.source.form_ids(b"COBJ").iter().filter_map(bench).collect())
    }

    fn uses(&self, bench: &Entry) -> bool {
        bench.sites.iter().any(|(_, site)| matches!(site, SiteKind::FormRef(key) if self.0.contains(key)))
    }
}

fn animation(model: &str) -> u32 {
    if model.contains("cookingpot") {
        ANIM_WOOD_COOKING_FIRE
    } else if model.contains("firespit") {
        ANIM_COOKING_SPIT
    } else if model.contains("oven") {
        ANIM_COOKING_STOVE
    } else {
        ANIM_ARMOR_WORKBENCH
    }
}

/// Where the player stands (x, y, z, heading): at the model's marker, or in front of the bounds of a model without one
/// (the trophy bases, whose origin is their top).
fn standing_place(es: &[Entry], model: &str) -> [f32; 4] {
    if es.iter().any(|e| e.is(b"FNPR")) {
        let [x, y, heading] = OFF_ORIGIN.iter().find(|(name, _)| model.ends_with(name)).map_or([0.0; 3], |(_, place)| *place);
        return [x, y, 0.0, heading];
    }
    let bound = es.iter().find(|e| e.is(b"OBND") && e.data.len() == 12);
    let low = |at: usize| bound.map_or(0.0, |e| f32::from(i16::from_le_bytes([e.data[at], e.data[at + 1]])));
    [0.0, low(2) - ARM_REACH, low(4), 0.0]
}

pub fn open_crafting_menu(world: &World, benches: &RecipeBenches, c: &mut Cand) {
    if c.rec.sig != *b"FURN" {
        return;
    }
    edit(c, |es| {
        let Some(&source_kind) = es.iter().find(|e| e.is(b"WBDT")).and_then(|e| e.data.first()) else { return };
        let model = es.iter().find(|e| e.is(b"MODL")).map(|e| conv_translate::default::zstring(&e.data).to_ascii_lowercase()).unwrap_or_default();
        let (kind, own_keywords) = match source_kind {
            CREATE_OBJECT if es.iter().any(|e| e.is(b"KWDA") && benches.uses(e)) => (ALCHEMY, vec![animation(&model)]),
            WEAPONS => (WEAPONS, vec![ANIM_WEAPONS_WORKBENCH]),
            ALCHEMY => (ALCHEMY, vec![ANIM_CHEMISTRY_STATION, WORKBENCH_CHEMLAB]),
            ARMOR => (ARMOR, vec![ANIM_ARMOR_WORKBENCH, WORKBENCH_ARMOR]),
            _ => return,
        };
        let place = standing_place(es, &model);
        for e in es.iter_mut() {
            match &e.sig {
                b"WBDT" => *e = Entry::bytes(b"WBDT", &[kind]),
                b"MNAM" => *e = Entry::uint(b"MNAM", e.data.as_slice().try_into().map_or(1, u32::from_le_bytes) | HAS_MODEL),
                _ => {}
            }
        }
        add_fo4_keywords(world, es, &[own_keywords.as_slice(), BENCH_KEYWORDS.as_slice(), &THROUGH_GEOMETRY_KEYWORDS].concat());
        // The place, no required keyword, every way in.
        let row: Vec<u8> = place.iter().flat_map(|n| n.to_le_bytes()).chain([0; 4]).chain([0xFF; 4]).collect();
        es.push(Entry::bytes(b"SNAM", &row));
    });
}
