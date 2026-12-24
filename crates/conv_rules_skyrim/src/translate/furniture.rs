//! Skyrim seats, beds and leans (`WBDT` type 0). FO4 places the actor from the record's `SNAM` rows and picks the
//! animation by an `AnimFurn*` keyword; Skyrim has the places in the model's `BSFurnitureMarkerNode` and no such
//! keyword. Furniture FO4 has no human pose for (work, ambushes, upright coffins) stays as it is; a lever becomes an activator.

use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

use conv_core::plugin::Plugin;
use conv_rules_legacy::translate::fields::{Entry, edit};
use conv_rules_legacy::translate::lane_a::{STANDING_ENTRY, THROUGH_GEOMETRY_KEYWORDS, add_fo4_keywords, read_furniture_markers};
use conv_translate::default::zstring;
use conv_translate::driver::Cand;
use conv_translate::world::World;
use nif_core_native::legacy_furniture::{BEHIND, FRONT, Fo4Marker, LEFT, RIGHT, SIT, model_key, node_markers};

pub const MARKERS: &str = "skyrim/furniture-markers";
pub type Markers = HashMap<String, Vec<Fo4Marker>>;

pub fn read_markers(source: &Plugin, roots: &[&std::path::Path]) -> Markers {
    read_furniture_markers(source, roots, node_markers)
}

const HAS_MODEL: u32 = 0x4000_0000;
const IS_SLEEP: u32 = 0x8000_0000;
const MUST_EXIT_TO_TALK: u32 = 0x0800_0000;

/// Every way in, and the only one of vanilla's picnic tables.
const ANY_ENTRY: u8 = 0xFF;
const TABLE_ENTRY: u8 = 0xF0;
const UNUSED_ENTRY_BITS: u8 = 0xE0;

// The keywords of a vanilla base each, less `FurnitureScaleActorToOne`, which grows a seated child to adult size.
const CHAIR: &[u32] = &[0x03_0BB2, 0x14_4A65, 0x18_F692];
const STOOL: &[u32] = &[0x07_4EC7, 0x14_4A65, 0x18_F692];
const PICNIC_TABLE: &[u32] = &[0x1B_9AF6, 0x14_4A65, 0x18_F692];
const BED: &[u32] = &[0x0B_C262, 0x02_1B18];
const FLOOR_BED: &[u32] = &[0x03_ADA2, 0x02_1B18];
const GROUND_SIT: &[u32] = &[0x02_99C3, 0x18_F692];
const CHILD_GROUND_SIT: &[u32] = &[0x14_6E91, 0x18_F692];
const CAPTIVE: &[u32] = &[0x0D_9C36];
const WALL_LEAN: &[u32] = &[0x02_4831, 0x18_F692, 0x06_E9C7];
const RAIL_LEAN: &[u32] = &[0x0C_18A2, 0x18_F692, 0x06_E9C7];
const COUNTER_LEAN: &[u32] = &[0x05_BC4E, 0x18_F691, 0x06_E9C7];
const TABLE_LEAN: &[u32] = &[0x16_BAE0, 0x18_F691, 0x06_E9C7];
const CLIPBOARD: &[u32] = &[0x18_3AD5, 0x18_F691, 0x06_E9C7];
const HOSTAGE_KNEEL: &[u32] = &[0x18_33EA];
const KNEEL: &[u32] = &[0x1C_C204];

/// Where Hadvar reads out the prisoners' names at Helgen. Its marker's model is shared with places to pray.
const HADVARS_LEDGER: &str = "HadvarWriteLedger";
/// Helgen's. The headsman and the captain have a place each beside the prisoner's, but an FO4 furniture has one pose for
/// all of its places, so only the prisoner's is kept.
const CHOPPING_BLOCK: &str = "headchoppingblock";
const PRISONERS_PLACE: u32 = 1;
const NOT_PRISONERS: [&str; 3] = ["MQ101HeadsmanWaitAtChoppingBlock", "MQ101FortGuard1SitBlock", "MQ101FortGuardPlayerBlockSit"];

/// Models used where they stand. Their marker's height means nothing: the counter's is 32 up, all are placed on the floor.
const ON_THE_FLOOR: [(&str, &[u32]); 9] = [
    (CHOPPING_BLOCK, HOSTAGE_KNEEL),
    ("idlekneeling", KNEEL),
    ("wallleanmarker", WALL_LEAN),
    ("railleanmarker", RAIL_LEAN),
    ("counterleanmarker", COUNTER_LEAN),
    ("leantablemarker", TABLE_LEAN),
    ("sitcrossleggedmarker", GROUND_SIT),
    ("sitledgemarker", GROUND_SIT),
    ("boundcaptivemarker", CAPTIVE),
];
const FLOOR_BEDS: [&str; 3] = ["bedroll", "laydownmarker", "nordiccoffin"];
const BEDS: [&str; 3] = ["bed", "cot", "altar"];
/// Cart seats, whose markers are a seat's height above the cart's boards.
const CART_SEATS: [&str; 3] = ["cartfurnpassanger", "cartfurndriver", "prisonercarriagefurniture"];

/// Levers and pull chains, which the actor's animation works in Skyrim. Told to activate a furniture without a place, an
/// FO4 actor never sets off.
const LEVERS: [&str; 2] = ["leveranimating", "pullchainanim"];
const ACTIVATOR_FIELDS: [&[u8; 4]; 10] = [b"EDID", b"VMAD", b"OBND", b"FULL", b"MODL", b"MODT", b"KSIZ", b"KWDA", b"PNAM", b"FNAM"];

/// How far a Skyrim marker is above the origin of the FO4 pose that replaces it: Skyrim's is on the seat or mattress,
/// FO4's under it on the floor.
const SEAT_HEIGHT: f32 = 34.0;
const STOOL_HEIGHT: f32 = 54.0;
const BED_HEIGHT: f32 = 37.0;
const FLOOR_BED_HEIGHT: f32 = 3.0;

#[derive(Clone, Copy, PartialEq)]
enum Pose {
    Seat(&'static [u32], f32),
    Table,
    Bed,
    FloorBed,
    OnTheFloor(&'static [u32]),
}

fn pose(editor_id: &str, model: &str, sleeps: bool, markers: &[Fo4Marker]) -> Option<Pose> {
    let stem = model.rsplit('/').next().unwrap_or(model);
    let is = |names: &[&str]| names.iter().any(|name| stem.contains(name));
    if sleeps {
        // A creature's ambush also has the sleep bit.
        return if is(&FLOOR_BEDS) { Some(Pose::FloorBed) } else { is(&BEDS).then_some(Pose::Bed) };
    }
    if editor_id == HADVARS_LEDGER {
        return Some(Pose::OnTheFloor(CLIPBOARD));
    }
    if let Some((_, keywords)) = ON_THE_FLOOR.iter().find(|(name, _)| stem.contains(name)) {
        let id = editor_id.to_ascii_lowercase();
        return match () {
            _ if id.contains("layonfloor") => None,
            _ if id.contains("childsit") => Some(Pose::OnTheFloor(CHILD_GROUND_SIT)),
            _ => Some(Pose::OnTheFloor(keywords)),
        };
    }
    if is(&["barstool"]) {
        return Some(Pose::Seat(STOOL, STOOL_HEIGHT));
    }
    let seats = markers.iter().all(|m| m.animation == SIT && (33.0..36.0).contains(&m.offset[2])) && !is(&["coffin", "dragon"]);
    if !seats && !is(&CART_SEATS) {
        return None;
    }
    // Only a bench at a table is entered from behind alone.
    let at_table = seats && markers.iter().all(|m| m.entry & (FRONT | BEHIND) == BEHIND);
    Some(if at_table { Pose::Table } else { Pose::Seat(CHAIR, SEAT_HEIGHT) })
}

/// The sides of each marker the record closes: an `ENAM` marker index, then `NAM0` with the sides in its second half.
fn closed_sides(es: &[Entry]) -> HashMap<u32, u16> {
    let index = |e: &Entry| Some(u32::from_le_bytes(e.data.get(..4)?.try_into().ok()?));
    let sides = |e: &Entry| Some(u16::from_le_bytes(e.data.get(2..4)?.try_into().ok()?));
    es.windows(2).filter(|pair| pair[0].is(b"ENAM") && pair[1].is(b"NAM0")).filter_map(|pair| Some((index(&pair[0])?, sides(&pair[1])?))).collect()
}

fn row(pose: Pose, marker: &Fo4Marker, closed: u16) -> Vec<u8> {
    let [x, y, z] = marker.offset;
    // Both beds are named by the sleeper's side; a side Skyrim leaves out is the outer one of a double bed.
    let sides = match marker.entry & (LEFT | RIGHT) {
        0 if x < 0.0 => LEFT,
        0 => RIGHT,
        sides => sides,
    };
    let (z, turn, entry) = match pose {
        Pose::Seat(_, height) => {
            // FO4 takes the nearest way in without asking the navmesh, so a closed front closes the standing one too.
            let standing = if closed & FRONT != 0 { STANDING_ENTRY } else { 0 };
            (z - height, 0.0, ANY_ENTRY & !((closed & 0xF | standing) as u8))
        }
        Pose::Table => (z - SEAT_HEIGHT, 0.0, TABLE_ENTRY),
        // Skyrim's sleeper has the head at -Y, FO4's in a bed at -X with the sides swapped, on the floor at +Y.
        Pose::Bed => {
            let swapped = if sides == LEFT | RIGHT { sides } else { sides ^ (LEFT | RIGHT) };
            (z - BED_HEIGHT, -FRAC_PI_2, UNUSED_ENTRY_BITS | swapped as u8)
        }
        Pose::FloorBed => (z - FLOOR_BED_HEIGHT, PI, UNUSED_ENTRY_BITS | sides as u8),
        Pose::OnTheFloor(_) => (0.0, 0.0, ANY_ENTRY),
    };
    let heading = (marker.heading + turn).rem_euclid(TAU);
    let place: Vec<u8> = [x, y, z, heading].iter().flat_map(|n| n.to_le_bytes()).collect();
    [place, vec![0, 0, 0, 0, entry, 0xFF, 0xFF, 0xFF]].concat()
}

pub fn seats_beds_and_leans(world: &World, c: &mut Cand) {
    if c.rec.sig != *b"FURN" {
        return;
    }
    let lever = edit(c, |es| {
        let stem = es.iter().find(|e| e.is(b"MODL")).map(|e| model_key(&zstring(&e.data))).unwrap_or_default();
        let lever = LEVERS.iter().any(|name| stem.rsplit('/').next().is_some_and(|stem| stem.contains(name)));
        if lever {
            es.retain(|e| ACTIVATOR_FIELDS.contains(&&e.sig));
        }
        lever
    });
    if lever {
        c.rec.sig = *b"ACTI";
        return;
    }
    let Some(models) = world.registries.try_get::<Markers>(MARKERS).and_then(|m| m.first()) else { return };
    edit(c, |es| {
        let text = |sig: &[u8; 4]| es.iter().find(|e| e.is(sig)).map(|e| zstring(&e.data)).unwrap_or_default();
        let model = model_key(&text(b"MODL"));
        let flags = es.iter().find(|e| e.is(b"MNAM")).and_then(|e| Some(u32::from_le_bytes(e.data.as_slice().try_into().ok()?))).unwrap_or(0);
        let plain = es.iter().any(|e| e.is(b"WBDT") && e.data.first() == Some(&0));
        let Some(markers) = models.get(&model).filter(|_| plain) else { return };
        let Some(pose) = pose(&text(b"EDID"), &model, flags & IS_SLEEP != 0, markers) else { return };
        let prisoners_only = model.contains(CHOPPING_BLOCK);
        let flags = if prisoners_only { 1 } else { flags };
        let (keywords, kind) = match pose {
            Pose::Seat(keywords, _) | Pose::OnTheFloor(keywords) => (keywords, HAS_MODEL),
            Pose::Table => (PICNIC_TABLE, HAS_MODEL),
            Pose::Bed => (BED, MUST_EXIT_TO_TALK),
            Pose::FloorBed => (FLOOR_BED, MUST_EXIT_TO_TALK),
        };
        let closed = closed_sides(es);
        let places = markers.iter().zip(0u32..).filter(|(_, i)| !prisoners_only || *i == PRISONERS_PLACE);
        let rows: Vec<u8> = places.flat_map(|(marker, i)| row(pose, marker, closed.get(&i).copied().unwrap_or(0))).collect();
        for e in es.iter_mut() {
            match &e.sig {
                b"MNAM" => *e = Entry::uint(b"MNAM", flags | kind),
                b"WBDT" => *e = Entry::bytes(b"WBDT", &[0]),
                _ => {}
            }
        }
        add_fo4_keywords(world, es, &[keywords, &THROUGH_GEOMETRY_KEYWORDS].concat());
        es.push(Entry::bytes(b"SNAM", &rows));
    });
}

/// Sent to the block, they took the prisoner's place; with nowhere to sit they stand where they are.
pub fn off_the_chopping_block(c: &mut Cand) {
    edit(c, |es| {
        if es.iter().any(|e| e.is(b"EDID") && NOT_PRISONERS.contains(&zstring(&e.data).as_str())) {
            es.iter_mut().filter(|e| e.is(b"PTDA")).for_each(|e| *e = Entry::bytes(b"PTDA", &[0; 12]));
        }
    });
}
