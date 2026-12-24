//! FO76 build menu recipes that create a `PKIN`: a cell of objects placed together. FO4 can build only one object,
//! so the recipe builds the pack-in's main piece and `B21:WorkshopPackin`, attached to that piece, places the rest
//! around it when it is built.

use conv_codecs::vmad::{Member, Object, Property, Script, Value};
use conv_core::plugin::{Plugin, Rec, Sig};
use conv_core::world::{FormKey, World};
use rustc_hash::FxHashMap;

use super::{FALLOUT4, eid_of, fo4_key, object_property, u32_at};

const SCRIPT_NAME: &str = "B21:WorkshopPackin";
const CELL_CHILDREN_GROUPS: std::ops::RangeInclusive<i32> = 8..=9;
const LOCAL: u32 = 0x00FF_FFFF;
/// Actor values that make a piece part of a power grid: generated, radiated and required power.
const POWER_VALUES: [u32; 3] = [0x32E, 0x32F, 0x330];
const CAN_BE_POWERED_KEYWORDS: [u32; 2] = [0x03_037E, 0x05_4BA4];
const WORKSHOP_ITEM_KEYWORD: u32 = 0x05_4BA6;
const STACKED_ITEM_PARENT_KEYWORD: u32 = 0x1C_5EDD;
/// Pieces that hang above the pack-in's origin would put the rest of it under the ground.
const MAIN_PIECE_MAX_HEIGHT: f32 = 24.0;
/// Scripts that need the build menu's own events, so their piece has to be the one that is built.
const MAIN_PIECE_SCRIPTS: [&[u8]; 2] = [b"CampObjectScript", b"shelters:shelterentrance"];

#[derive(Clone, Debug)]
struct Piece {
    reference: u32,
    base: u32,
    position: [f32; 3],
    angle: f32,
    scale: f32,
    links: Vec<(u32, u32)>,
}

#[derive(Debug)]
pub(super) struct Packin {
    pub main: FormKey,
    main_piece: Piece,
    parts: Vec<(Piece, FormKey, bool)>,
    wires: Vec<(u32, u32, u32)>,
}

/// The placed references of every pack-in storage cell, by cell object id.
pub(super) struct StorageCells(FxHashMap<u32, Vec<u32>>);

impl StorageCells {
    pub(super) fn read(source: &Plugin) -> Self {
        let mut cells: FxHashMap<u32, Vec<u32>> = source
            .form_ids(b"PKIN")
            .iter()
            .filter_map(|id| u32_at(source.read(*id)?.first(b"CNAM")?, 0))
            .map(|cell| (cell & LOCAL, Vec::new()))
            .collect();
        for id in source.form_ids(b"REFR") {
            let cell = source.group_path(*id).last().filter(|group| CELL_CHILDREN_GROUPS.contains(&group.kind)).map(|group| u32::from_le_bytes(group.label));
            if let Some(refs) = cell.and_then(|cell| cells.get_mut(&(cell & LOCAL))) {
                refs.push(*id);
            }
        }
        Self(cells)
    }

    pub(super) fn packin(&self, world: &World, packin: u32) -> Option<Packin> {
        let source = world.source.as_ref()?;
        let own = source.own_index() << 24;
        let cell = u32_at(source.read(own | (packin & LOCAL))?.first(b"CNAM")?, 0)?;
        let mut pieces = Vec::new();
        let mut wires = Vec::new();
        for reference in self.0.get(&(cell & LOCAL))?.iter().filter_map(|id| source.read(*id)) {
            let Some(base) = reference.first(b"NAME").and_then(|data| u32_at(data, 0)).and_then(|raw| source.read(raw)) else { continue };
            if base.sig == *b"BNDS" {
                let ends: Vec<u32> = reference.subs.iter().filter(|sub| sub.sig == *b"XPLK").filter_map(|sub| u32_at(&sub.data, 0)).collect();
                if let [from, to] = ends[..] {
                    wires.push((base.form_id, from, to));
                }
                continue;
            }
            if !is_editor_helper(&base)
                && let Some(piece) = read_piece(&reference, base.form_id)
            {
                pieces.push((piece, base));
            }
        }
        let output = world.plugin_id(&world.target.name)?;
        let mut mapped: Vec<(Piece, Rec, FormKey)> = pieces
            .into_iter()
            .filter_map(|(piece, base)| {
                let target = world.map_source(world.source_key(piece.base))?;
                Some((piece, base, target))
            })
            .collect();
        // A main piece in a master cannot carry the script. With nothing to place around it, that does not matter.
        let alone = mapped.len() == 1;
        let main = mapped
            .iter()
            .enumerate()
            .min_by_key(|(_, (piece, base, target))| (!alone && target.plugin != output, main_piece_rank(piece, base), std::cmp::Reverse(volume(base))))
            .map(|(index, _)| index)?;
        let (main_piece, _, main) = mapped.remove(main);
        let parts = if main.plugin == output {
            mapped.into_iter().map(|(piece, base, target)| (piece, target, takes_power(&base))).filter(|(_, target, _)| world.target_raw(*target).is_some()).collect()
        } else {
            Vec::new()
        };
        Some(Packin { main, main_piece, parts, wires })
    }
}

fn read_piece(reference: &Rec, base: u32) -> Option<Piece> {
    let data = reference.first(b"DATA").filter(|data| data.len() >= 24)?;
    let float = |data: &[u8], index: usize| f32::from_le_bytes(data[index * 4..index * 4 + 4].try_into().unwrap());
    Some(Piece {
        reference: reference.form_id,
        base,
        position: [float(data, 0), float(data, 1), float(data, 2)],
        angle: float(data, 5),
        scale: reference.first(b"XSCL").filter(|data| data.len() == 4).map_or(1.0, |data| float(data, 0)),
        links: reference
            .subs
            .iter()
            .filter(|sub| sub.sig == *b"XLKR" && sub.data.len() == 8)
            .filter_map(|sub| Some((u32_at(&sub.data, 0)?, u32_at(&sub.data, 4)?)))
            .collect(),
    })
}

fn is_editor_helper(base: &Rec) -> bool {
    eid_of(base).is_some_and(|eid| eid.ends_with(b"PackInDummy") || eid.starts_with(b"WorkshopFloraDamageHelper"))
}

fn takes_power(base: &Rec) -> bool {
    base.first(b"KWDA").is_some_and(|data| data.chunks_exact(4).any(|raw| CAN_BE_POWERED_KEYWORDS.contains(&u32::from_le_bytes(raw.try_into().unwrap()))))
}

fn main_piece_rank(piece: &Piece, base: &Rec) -> u8 {
    let powered = base.first(b"PRPS").is_some_and(|data| data.chunks_exact(12).any(|row| POWER_VALUES.contains(&u32::from_le_bytes(row[..4].try_into().unwrap()))));
    let scripted = base.first(b"VMAD").is_some_and(|data| MAIN_PIECE_SCRIPTS.iter().any(|script| data.windows(script.len()).any(|part| part == *script)));
    match &base.sig {
        b"SOUN" | b"LIGH" => 5,
        _ if piece.position[2] > MAIN_PIECE_MAX_HEIGHT => 4,
        _ if powered => 0,
        b"FLOR" | b"LVLI" => 1,
        _ if scripted => 2,
        // Frames carry the snap points, and one terminal record serves many pack-ins.
        b"DOOR" | b"TERM" => 4,
        _ => 3,
    }
}

fn volume(base: &Rec) -> i64 {
    let Some(bounds) = base.first(b"OBND").filter(|data| data.len() >= 12) else { return 0 };
    let at = |index: usize| i64::from(i16::from_le_bytes(bounds[index * 2..index * 2 + 2].try_into().unwrap()));
    (0..3).map(|axis| at(axis + 3) - at(axis)).product()
}

impl Packin {
    pub(super) fn has_parts(&self) -> bool {
        !self.parts.is_empty()
    }

    pub(super) fn script(&self, world: &World) -> Option<Script> {
        let index_of = |reference: u32| -> Option<i32> {
            if reference == self.main_piece.reference {
                return Some(-1);
            }
            self.parts.iter().position(|(piece, ..)| piece.reference == reference).map(|index| index as i32)
        };
        let raw = |fk: FormKey| world.target_raw(fk);
        let fallout4 = |local: u32| fo4_key(world, local).and_then(raw);
        let parts = self
            .parts
            .iter()
            .map(|(piece, base, powered)| {
                let (offset, angle) = relative(&self.main_piece, piece);
                Some(vec![
                    member("Base", object(raw(*base)?)),
                    member("X", Value::Float(offset[0])),
                    member("Y", Value::Float(offset[1])),
                    member("Z", Value::Float(offset[2])),
                    member("Angle", Value::Float(angle)),
                    member("Scale", Value::Float(piece.scale)),
                    member("Powered", Value::Bool(u8::from(*powered))),
                ])
            })
            .collect::<Option<Vec<_>>>()?;
        let mut links = Vec::new();
        for piece in std::iter::once(&self.main_piece).chain(self.parts.iter().map(|(piece, ..)| piece)) {
            for (keyword, to) in &piece.links {
                let (Some(from), Some(to)) = (index_of(piece.reference), index_of(*to)) else { continue };
                let mut link = vec![member("From", Value::Int(from)), member("To", Value::Int(to))];
                match keyword & LOCAL {
                    0 => {}
                    STACKED_ITEM_PARENT_KEYWORD => continue,
                    _ => match world.map_source(world.source_key(*keyword)).and_then(raw) {
                        Some(keyword) => link.push(member("Via", object(keyword))),
                        None => continue,
                    },
                }
                links.push(link);
            }
        }
        let wires: Vec<_> = self
            .wires
            .iter()
            .filter_map(|(_, from, to)| Some(vec![member("From", Value::Int(index_of(*from)?)), member("To", Value::Int(index_of(*to)?))]))
            .collect();

        let mut properties = vec![
            property("Parts", Value::StructArray(parts)),
            object_property("WorkshopItem", fallout4(WORKSHOP_ITEM_KEYWORD)?),
            object_property("StackedItemParent", fallout4(STACKED_ITEM_PARENT_KEYWORD)?),
        ];
        if !links.is_empty() {
            properties.push(property("Links", Value::StructArray(links)));
        }
        if let (false, Some(spline)) = (wires.is_empty(), self.wires.first().and_then(|(spline, ..)| wire_spline(world, *spline))) {
            properties.push(property("Wires", Value::StructArray(wires)));
            properties.push(object_property("WireSpline", spline));
        }
        Some(Script { name: SCRIPT_NAME.as_bytes().to_vec(), flags: 0, properties })
    }
}

fn wire_spline(world: &World, spline: u32) -> Option<u32> {
    let mapped = world.map_source(world.source_key(spline));
    let vanilla = world.plugin_id(FALLOUT4).map(|plugin| FormKey { plugin, local: spline & LOCAL });
    mapped.or(vanilla).and_then(|fk| world.target_raw(fk))
}

/// A part's offset and turn (degrees) in the main piece's own space. The game turns clockwise, and every pack-in in
/// the build menu stands upright.
fn relative(main: &Piece, part: &Piece) -> ([f32; 3], f32) {
    let delta = [0, 1, 2].map(|axis| part.position[axis] - main.position[axis]);
    let (sine, cosine) = main.angle.sin_cos();
    ([delta[0] * cosine - delta[1] * sine, delta[0] * sine + delta[1] * cosine, delta[2]], (part.angle - main.angle).to_degrees())
}

fn object(form_id: u32) -> Value {
    Value::Object(Object { form_id, alias: -1, unused: 0 })
}

fn member(name: &str, value: Value) -> Member {
    Member { name: name.as_bytes().to_vec(), flags: 1, value }
}

fn property(name: &str, value: Value) -> Property {
    Property { name: name.as_bytes().to_vec(), flags: 1, value }
}

pub(super) const PKIN: Sig = *b"PKIN";

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    fn piece(position: [f32; 3], angle: f32) -> Piece {
        Piece { reference: 1, base: 2, position, angle, scale: 1.0, links: Vec::new() }
    }

    fn base(sig: &[u8; 4], subs: &[(&[u8; 4], Vec<u8>)]) -> Rec {
        let subs = subs.iter().map(|(sig, data)| Sub { sig: **sig, data: data.clone() }).collect();
        Rec { sig: *sig, form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn a_part_keeps_its_place_when_the_script_turns_it_back() {
        let (main, part) = (piece([10.0, 20.0, 5.0], 1.2), piece([74.8, -69.5, -1.0], 4.68));
        let (offset, angle) = relative(&main, &part);
        // The script's own placement at the main piece's angle.
        let (sine, cosine) = 1.2f32.sin_cos();
        let placed = [10.0 + offset[0] * cosine + offset[1] * sine, 20.0 + offset[1] * cosine - offset[0] * sine, 5.0 + offset[2]];
        for axis in 0..3 {
            assert!((placed[axis] - part.position[axis]).abs() < 1e-3, "{placed:?}");
        }
        assert!((angle.to_radians() + 1.2 - 4.68).abs() < 1e-5);
    }

    #[test]
    fn the_main_piece_is_the_powered_one_then_plants_then_scripted_furniture() {
        let ground = piece([0.0; 3], 0.0);
        let power: Vec<u8> = 0x330u32.to_le_bytes().into_iter().chain([0; 8]).collect();
        let ally = base(b"FURN", &[(b"VMAD", b"\x06\0\x02\0\x01\0\x10\0CampObjectScript".to_vec())]);
        assert_eq!(main_piece_rank(&ground, &base(b"FURN", &[(b"PRPS", power.clone())])), 0);
        assert_eq!(main_piece_rank(&ground, &base(b"FLOR", &[])), 1);
        assert_eq!(main_piece_rank(&ground, &ally), 2);
        assert_eq!(main_piece_rank(&ground, &base(b"STAT", &[])), 3);
        assert_eq!(main_piece_rank(&piece([0.0, 0.0, 96.0], 0.0), &base(b"ACTI", &[(b"PRPS", power)])), 4);
    }
}
