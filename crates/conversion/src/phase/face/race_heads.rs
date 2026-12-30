//! The player's Skyrim race on FO4's human head (`crate::race_origins`): FO4's head mesh in the race's shape, parts refitted, with the race's hair, eyes,
//! skin detail, skin tones and warpaint. Only the player's origin uses it; NPCs keep their baked faces. `skyrim_to_fo4_correspondence_<sex>.npz` maps FO4's
//! face and rear head vertices to Skyrim's head (`triangle_indices`, `barycentrics`) and face vertices to race shape vertices (`shape_indices`, `shape_weights`); neck and seam rows are zero.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use conv_core::error::ConversionError;
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use nif_core_native::model::{NifFile, NifValue};
use rayon::prelude::*;

use super::anim_tri::{self, AnimTris, Tri};
use super::legacy_parts::{self, SharedFaceInputs};
use super::{
    Correspondence, FO4_FEMALE_BODY_MEAN, FO4_MALE_BODY_MEAN, PhaseError, RaceClass, cross, dot, field_form_key, field_form_keys, field_strings,
    for_each_uv_texel, length, nif_triangles, nif_vec3, parse_npy_f32, parse_npy_i32, read_zip_entries, rgba_border_mean, soft_light_tint_matching,
    sub, tangent_frames, unit, welded_neighbours,
};
use crate::race_origins::{Look, Paint, SexLook};

mod beasts;

type V3 = [f32; 3];
type WritePart<'a> = Box<dyn Fn() -> Result<(), ConversionError> + Send + Sync + 'a>;

/// (origin, source race)
const RACES: [(&str, &str); 4] = [("high_elf", "HighElfRace"), ("wood_elf", "WoodElfRace"), ("dark_elf", "DarkElfRace"), ("orc", "OrcRace")];
/// How far out FO4's ears start.
const EARS: f32 = 5.0;
const HUMAN_RACE: u32 = 0x013746;
/// FO4's human head is one mesh for every human race, so a race's shape is what sets it apart from their mean.
const HUMANS: [&str; 4] = ["NordRace", "ImperialRace", "BretonRace", "RedguardRace"];

struct Sex {
    name: &'static str,
    female: bool,
    class: RaceClass,
    /// The field of a race's default face texture set.
    face_texture: &'static str,
    face: u32,
    eyes: u32,
    teeth: [u32; 3],
    skin_mean: [f64; 3],
    table: &'static [u8],
    /// Skyrim's head bone to FO4's.
    shift: V3,
    /// The Orc's mouth and its width on FO4's head.
    tusks: (&'static str, f32),
}

static SEXES: [Sex; 2] = [
    Sex {
        name: "male",
        female: false,
        class: RaceClass::HumanMale,
        face_texture: "DFTM",
        face: 0x01EEBB,
        eyes: 0x14108D,
        teeth: [0x051631, 0x141091, 0x141092],
        skin_mean: FO4_MALE_BODY_MEAN,
        table: include_bytes!("../resources/face/skyrim_to_fo4_correspondence_male.npz"),
        shift: [0.0, -2.01, -0.97],
        // Skyrim's jaw is wider than FO4's: full width, it comes out through the cheeks.
        tusks: ("mouthorc", 0.88),
    },
    Sex {
        name: "female",
        female: true,
        class: RaceClass::HumanFemale,
        face_texture: "DFTF",
        face: 0x0CFB3F,
        eyes: 0x1E55C4,
        teeth: [0x0CFB4E, 0x15A166, 0x15A167],
        skin_mean: FO4_FEMALE_BODY_MEAN,
        table: include_bytes!("../resources/face/skyrim_to_fo4_correspondence_female.npz"),
        shift: [0.0, -1.6, -0.77],
        tusks: ("mouthorcfemale", 0.85),
    },
];

const FO4_HEADS: &str = "meshes/actors/character/characterassets";
const SKYRIM_HEADS: &str = "meshes/actors/character/character assets";
const HDPT_PLAYABLE: u64 = 1;
const HDPT_MALE: u64 = 2;
const HDPT_FEMALE: u64 = 4;
const HDPT_EXTRA: u64 = 8;
const TYPE_EYES: u64 = 2;
const TYPE_HAIR: u64 = 3;
const TYPE_FACIAL_HAIR: u64 = 4;
const TYPE_TEETH: u64 = 8;
const PART_RACE_MORPH: u64 = 0;
const TINT_SKIN_TONE: u64 = 6;
const TINT_PAINT: u64 = 7;

struct Table {
    points: Correspondence,
    shape: Vec<Vec<(usize, f32)>>,
}

impl Table {
    fn parse(npz: &[u8]) -> Result<Self, ConversionError> {
        let entries = read_zip_entries(npz)?;
        let entry = |key: &str| entries.get(&format!("{key}.npy")).ok_or_else(|| ConversionError::Missing(format!("{key} in a head table")));
        let triangle_indices: Vec<[i32; 3]> =
            parse_npy_i32(entry("triangle_indices")?)?.0.chunks_exact(3).map(|row| [row[0], row[1], row[2]]).collect();
        let barycentrics = parse_npy_f32(entry("barycentrics")?)?.0.chunks_exact(3).map(|row| [row[0], row[1], row[2]]).collect();
        let (indices, size) = parse_npy_i32(entry("shape_indices")?)?;
        let (weights, _) = parse_npy_f32(entry("shape_weights")?)?;
        let shape = indices
            .chunks_exact(size[1])
            .zip(weights.chunks_exact(size[1]))
            .map(|(row, weights)| row.iter().zip(weights).filter(|(_, weight)| **weight != 0.0).map(|(index, weight)| (*index as usize, *weight)).collect())
            .collect();
        Ok(Table { points: Correspondence { sample_count: triangle_indices.len(), triangle_indices, barycentrics }, shape })
    }

    fn carry(&self, race: &[V3]) -> Vec<V3> {
        let moved = |row: &Vec<(usize, f32)>| {
            row.iter().fold([0.0; 3], |sum, (index, weight)| std::array::from_fn(|axis| sum[axis] + weight * race[*index][axis]))
        };
        self.shape.iter().map(moved).collect()
    }
}

/// One sex's two heads: FO4's, and Skyrim's with its race shapes and texture coordinates.
struct Heads {
    table: Table,
    fo4: NifFile,
    fo4_shape: usize,
    rest: Vec<V3>,
    triangles: Vec<[usize; 3]>,
    rear: Vec<V3>,
    rear_triangles: Vec<[usize; 3]>,
    skyrim: Vec<V3>,
    shapes: Vec<(String, Vec<V3>)>,
    skyrim_uvs: Vec<[f32; 2]>,
    neck_uvs: Vec<[f32; 2]>,
}

/// One race's head: how FO4's face vertices move, and how a part made for Skyrim's head of that race does.
struct Fit {
    moves: Vec<(V3, V3)>,
    from_skyrim: Vec<(V3, V3)>,
    scalp: legacy_parts::ScalpFit,
}

impl Fit {
    fn new(heads: &Heads, race: &str) -> Option<Fit> {
        let shape = |name: &str| heads.shapes.iter().find(|(label, _)| label.eq_ignore_ascii_case(name)).map(|(_, delta)| delta);
        let race = shape(race)?;
        let humans = HUMANS.iter().map(|name| shape(name)).collect::<Option<Vec<_>>>()?;
        let mean = |v: usize, axis: usize| humans.iter().map(|human| human[v][axis]).sum::<f32>() / HUMANS.len() as f32;
        let apart: Vec<V3> = (0..race.len()).map(|v| std::array::from_fn(|axis| race[v][axis] - mean(v, axis))).collect();
        let delta = unfold(&heads.rest, &heads.triangles, heads.table.carry(&apart));
        let skyrim: Vec<V3> = heads.skyrim.iter().zip(race).map(|(v, d)| add(*v, *d)).collect();
        let moved = heads.rest.iter().zip(&delta).map(|(v, d)| add(*v, *d)).chain(heads.rear.iter().copied());
        let from_skyrim = heads.table.points.interpolate(&skyrim).ok()?.into_iter().zip(moved).map(|(from, to)| (from, sub(to, from))).collect();
        // Hair may lie behind an ear.
        let bare = |triangle: &&[usize; 3]| triangle.iter().all(|v| heads.rest[*v][0].abs() < EARS);
        let face = heads.triangles.iter().filter(bare).map(|triangle| triangle.map(|v| add(heads.rest[v], delta[v])));
        let rear = heads.rear_triangles.iter().map(|triangle| triangle.map(|v| heads.rear[v]));
        let head: Vec<[V3; 3]> = face.chain(rear).collect();
        let scalp = legacy_parts::ScalpFit::new(head.clone(), head);
        Some(Fit { scalp, moves: heads.rest.iter().copied().zip(delta).collect(), from_skyrim })
    }

    /// How the vertices of a vanilla part on FO4's head move; the head itself moves vertex by vertex, as its lips touch.
    fn part(&self, vertices: &[V3]) -> Vec<V3> {
        if vertices.len() == self.moves.len() {
            return self.moves.iter().map(|(_, delta)| *delta).collect();
        }
        vertices.iter().map(|vertex| nearby(&self.moves, *vertex)).collect()
    }
}

pub(super) fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// The move of the points nearest to `at`, the nearer the more; the farther off, the more evenly they count.
pub(super) fn nearby(moves: &[(V3, V3)], at: V3) -> V3 {
    const COUNT: usize = 24;
    let mut near = [(f32::INFINITY, [0.0; 3]); COUNT];
    for (point, delta) in moves {
        let gap = sub(*point, at);
        let gap = dot(gap, gap);
        if gap < near[COUNT - 1].0 {
            let slot = near.partition_point(|(other, _)| *other <= gap);
            near.copy_within(slot..COUNT - 1, slot + 1);
            near[slot] = (gap, *delta);
        }
    }
    let blur = near[0].0.max(1e-6);
    let (mut sum, mut total) = ([0.0; 3], 0.0);
    for (gap, delta) in near.into_iter().filter(|(gap, _)| gap.is_finite()) {
        let weight = 1.0 / (gap + blur);
        total += weight;
        sum = std::array::from_fn(|axis| sum[axis] + weight * delta[axis]);
    }
    sum.map(|value| value / total.max(1e-6))
}

/// The triangles `delta` turns inside out. The ears are left out: an elf's really turn their backs round.
fn folded(rest: &[V3], triangles: &[[usize; 3]], delta: &[V3]) -> Vec<[usize; 3]> {
    let normal = |[a, b, c]: [usize; 3], at: &dyn Fn(usize) -> V3| cross(sub(at(b), at(a)), sub(at(c), at(a)));
    let turned = |triangle: &[usize; 3]| {
        let before = normal(*triangle, &|v| rest[v]);
        length(before) > 0.004 && dot(before, normal(*triangle, &|v| add(rest[v], delta[v]))) < 0.0
    };
    triangles.iter().copied().filter(|triangle| triangle.iter().all(|v| rest[*v][0].abs() < EARS) && turned(triangle)).collect()
}

/// Smooths the moves around every folded triangle, wider while that does not help: a race's lips and nostrils crowd FO4's
/// finer ones.
fn unfold(rest: &[V3], triangles: &[[usize; 3]], mut delta: Vec<V3>) -> Vec<V3> {
    let pinned: Vec<bool> = delta.iter().map(|delta| *delta == [0.0; 3]).collect();
    let neighbours = welded_neighbours(rest, triangles);
    let key = |v: usize| rest[v].map(f32::to_bits);
    let mut patch = HashSet::new();
    for pass in 1..=60 {
        let folded = folded(rest, triangles, &delta);
        if folded.is_empty() {
            break;
        }
        patch.extend(folded.iter().flatten().map(|v| key(*v)));
        if pass % 12 == 0 {
            let wider: Vec<_> = (0..rest.len()).filter(|v| neighbours[*v].iter().any(|near| patch.contains(&key(*near)))).map(key).collect();
            patch.extend(wider);
        }
        delta = (0..rest.len())
            .map(|v| {
                let pull = if patch.contains(&key(v)) {
                    0.5
                } else if neighbours[v].iter().any(|near| patch.contains(&key(*near))) {
                    0.25
                } else {
                    return delta[v];
                };
                if pinned[v] || neighbours[v].is_empty() {
                    return delta[v];
                }
                let count = neighbours[v].len() as f32;
                let mean = neighbours[v].iter().fold([0.0; 3], |sum, near| add(sum, delta[*near])).map(|sum| sum / count);
                std::array::from_fn(|axis| delta[v][axis] + pull * (mean[axis] - delta[v][axis]))
            })
            .collect();
    }
    delta
}

fn shapes(nif: &NifFile) -> Vec<usize> {
    let has_vertices = |id: &usize| matches!(nif.blocks[*id].get_field("Vertex Data"), Some(NifValue::Array(vertices)) if !vertices.is_empty());
    (0..nif.blocks.len()).filter(has_vertices).collect()
}

pub(super) fn positions(nif: &NifFile, shape: usize) -> Vec<V3> {
    let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field("Vertex Data") else { return Vec::new() };
    let position = |vertex: &NifValue| match vertex {
        NifValue::Struct(fields) => fields.get("Vertex").and_then(nif_vec3),
        _ => None,
    };
    vertices.iter().map(|vertex| position(vertex).unwrap_or_default()).collect()
}

fn smooth_normals(rest: &[V3], at: &[V3], triangles: &[[usize; 3]]) -> Vec<V3> {
    let key = |v: usize| rest[v].map(f32::to_bits);
    let mut sums: HashMap<[u32; 3], V3> = HashMap::new();
    for &[a, b, c] in triangles {
        let normal = cross(sub(at[b], at[a]), sub(at[c], at[a]));
        for corner in [a, b, c] {
            let sum = sums.entry(key(corner)).or_default();
            *sum = add(*sum, normal);
        }
    }
    (0..rest.len()).map(|v| sums.get(&key(v)).copied().unwrap_or_default()).collect()
}

/// Turns `v` as `from` turns to `to`, both unit vectors.
fn turned(v: V3, from: V3, to: V3) -> V3 {
    let (axis, cos) = (cross(from, to), dot(from, to));
    if cos < -0.99 {
        return v;
    }
    let (across, along) = (cross(axis, v), dot(axis, v) / (1.0 + cos));
    std::array::from_fn(|i| v[i] * cos + across[i] + axis[i] * along)
}

fn set_vec3(value: &mut NifValue, v: V3) {
    match value {
        NifValue::Struct(fields) => {
            for (axis, value) in ["x", "y", "z"].into_iter().zip(v) {
                fields.insert(axis.into(), NifValue::Float(f64::from(value)));
            }
        }
        value => *value = NifValue::Vec3(v),
    }
}

/// Moves a shape's vertices and turns the stored normals and tangents with the surface. A vertex that stays keeps its own, so the seams
/// still light alike.
pub(super) fn move_vertices(nif: &mut NifFile, shape: usize, delta: &[V3]) {
    move_unfolded(nif, shape, delta, None);
}

/// [`move_vertices`] of a surface whose folds, as over an open eye, are too tight to tell which way they turn: `unfolded` is it without them, before and
/// after.
pub(super) fn move_unfolded(nif: &mut NifFile, shape: usize, delta: &[V3], unfolded: Option<&[Vec<V3>; 2]>) {
    const BITANGENT: [&str; 3] = ["Bitangent X", "Bitangent Y", "Bitangent Z"];
    let rest = positions(nif, shape);
    let moved: Vec<V3> = rest.iter().zip(delta).map(|(v, d)| add(*v, *d)).collect();
    let triangles = nif_triangles(nif.blocks[shape].get_field("Triangles"));
    let [before, after] = unfolded.map_or([&rest, &moved], |[before, after]| [before, after]).map(|at| smooth_normals(&rest, at, &triangles));
    let furthest = delta.iter().map(|delta| length(*delta)).fold(0.0, f32::max);
    if let Some(NifValue::Struct(sphere)) = nif.blocks[shape].get_field_mut("Bounding Sphere")
        && let Some(NifValue::Float(radius)) = sphere.get_mut("Radius")
    {
        *radius += f64::from(furthest);
    }
    let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field_mut("Vertex Data") else { return };
    for (v, vertex) in vertices.iter_mut().enumerate().filter(|(v, _)| delta[*v] != [0.0; 3]) {
        let NifValue::Struct(fields) = vertex else { continue };
        if let Some(position) = fields.get_mut("Vertex") {
            set_vec3(position, moved[v]);
        }
        let (Some(from), Some(to)) = (unit(before[v]), unit(after[v])) else { continue };
        for key in ["Normal", "Tangent"] {
            if let Some(value) = fields.get_mut(key)
                && let Some(old) = nif_vec3(value)
            {
                set_vec3(value, turned(old, from, to));
            }
        }
        let old = BITANGENT.map(|key| match fields.get(key) {
            Some(NifValue::Float(value)) => *value as f32,
            _ => 0.0,
        });
        for (key, value) in BITANGENT.into_iter().zip(turned(old, from, to)) {
            if let Some(slot) = fields.get_mut(key) {
                *slot = NifValue::Float(f64::from(value));
            }
        }
    }
}

/// Halves the pull of the sculpting bones that raise and lower the lips: an Orc's lips stand so far out that their full
/// reach folds one through the other.
fn ease_lip_bones(nif: &mut NifFile, shape: usize) {
    const LIPS: [&str; 6] =
        ["skin_bone_L_MouthTop", "skin_bone_C_MouthTop", "skin_bone_R_MouthTop", "skin_bone_L_MouthBot", "skin_bone_C_MouthBot", "skin_bone_R_MouthBot"];
    let Some(NifValue::Ref(instance)) = nif.blocks[shape].get_field("Skin") else { return };
    let Some(NifValue::Array(bones)) = usize::try_from(*instance).ok().and_then(|id| nif.blocks[id].get_field("Bones")) else { return };
    let name = |bone: &NifValue| match bone {
        NifValue::Ref(id) if *id >= 0 => match nif.blocks[*id as usize].get_field("Name") {
            Some(NifValue::String(name)) => name.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    let names: Vec<String> = bones.iter().map(name).collect();
    let lips: HashSet<usize> = (0..names.len()).filter(|bone| LIPS.iter().any(|lip| names[*bone].eq_ignore_ascii_case(lip))).collect();
    let Some(mouth) = names.iter().position(|name| name.eq_ignore_ascii_case("skin_bone_C_MasterMouth")) else { return };
    let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field_mut("Vertex Data") else { return };
    for vertex in vertices {
        let NifValue::Struct(fields) = vertex else { continue };
        let (Some(NifValue::Array(weights)), Some(NifValue::Array(indices))) = (fields.get("Bone Weights"), fields.get("Bone Indices")) else { continue };
        let mut weights: Vec<f64> = weights.iter().map(|weight| if let NifValue::Float(weight) = weight { *weight } else { 0.0 }).collect();
        let mut indices: Vec<usize> = indices.iter().map(|index| index.as_i64() as usize).collect();
        let pulled: Vec<usize> = (0..weights.len()).filter(|slot| weights[*slot] > 0.0 && lips.contains(&indices[*slot])).collect();
        let keeper = (0..weights.len())
            .find(|slot| weights[*slot] > 0.0 && indices[*slot] == mouth)
            .or_else(|| weights.iter().position(|weight| *weight == 0.0))
            .or_else(|| (0..weights.len()).find(|slot| !pulled.contains(slot)));
        let Some(keeper) = keeper.filter(|_| !pulled.is_empty()) else { continue };
        if weights[keeper] == 0.0 {
            indices[keeper] = mouth;
        }
        for slot in pulled {
            weights[slot] /= 2.0;
            weights[keeper] += weights[slot];
        }
        fields.insert("Bone Weights".into(), NifValue::Array(weights.into_iter().map(NifValue::Float).collect()));
        fields.insert("Bone Indices".into(), NifValue::Array(indices.into_iter().map(|index| NifValue::UInt(index as u64)).collect()));
    }
}

fn number(value: &FieldValue) -> Option<u64> {
    match value {
        FieldValue::Uint(value) => Some(*value),
        FieldValue::Int(value) => u64::try_from(*value).ok(),
        FieldValue::Bytes(bytes) => Some(bytes.iter().take(8).rev().fold(0, |sum, byte| sum << 8 | u64::from(*byte))),
        _ => None,
    }
}

pub(super) fn uint(record: &Record, sig: &str) -> Option<u64> {
    record.fields.iter().find(|entry| entry.sig.as_str() == sig).and_then(|entry| number(&entry.value))
}

pub(super) fn set_field(record: &mut Record, sig: [u8; 4], value: FieldValue) {
    match record.fields.iter_mut().find(|entry| entry.sig.0 == sig) {
        Some(entry) => entry.value = value,
        None => record.fields.push(FieldEntry { sig: SubrecordSig(sig), value }),
    }
}

/// One sex's tints of a source race: mask, kind, colors with the usual one first.
fn race_tints(race: &Record, female: bool, interner: &StringInterner) -> Vec<(String, u64, Vec<(FormKey, f32)>)> {
    let mut tints = Vec::<(String, u64, Vec<(FormKey, f32)>)>::new();
    let (mut in_head, mut section, mut color, mut usual) = (false, None, None, None);
    for entry in &race.fields {
        match (entry.sig.as_str(), &entry.value) {
            ("NAM0", _) => in_head = true,
            ("MNAM", _) if in_head => section = Some(false),
            ("FNAM", _) if in_head => section = Some(true),
            _ if section != Some(female) => {}
            ("TINT", FieldValue::String(mask)) => tints.push((interner.resolve(*mask).unwrap_or("").to_string(), u64::MAX, Vec::new())),
            ("TINP", value) => {
                if let (Some(tint), Some(kind)) = (tints.last_mut(), number(value)) {
                    tint.1 = kind;
                }
            }
            ("TIND", FieldValue::FormKey(key)) => usual = Some(*key),
            ("TINC", FieldValue::FormKey(key)) => color = Some(*key),
            ("TINV", FieldValue::Float(value)) => {
                if let (Some(tint), Some(color)) = (tints.last_mut(), color.take()) {
                    let at = if usual == Some(color) { 0 } else { tint.2.len() };
                    tint.2.insert(at, (color, *value));
                }
            }
            _ => {}
        }
    }
    tints
}

fn color(record: &Record) -> Option<[u8; 3]> {
    match &record.fields.iter().find(|entry| entry.sig.as_str() == "CNAM")?.value {
        FieldValue::Struct(fields) => {
            let channels: Vec<u8> = fields.iter().take(3).filter_map(|(_, value)| number(value).map(|value| value as u8)).collect();
            channels.try_into().ok()
        }
        value => number(value).map(|rgba| [rgba as u8, (rgba >> 8) as u8, (rgba >> 16) as u8]),
    }
}

fn hex(color: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2])
}

/// What the race's model-space normal map has that the human one lacks, without its broad shapes: the mesh has those.
fn normal_detail(race: &directxtex_native::DdsRgbaImage, human: &directxtex_native::DdsRgbaImage) -> Vec<V3> {
    let (width, height) = (race.width as usize, race.height as usize);
    let decode = |image: &directxtex_native::DdsRgbaImage, index: usize| {
        let (x, y) = (index % width * image.width as usize / width, index / width * image.height as usize / height);
        let at = (y * image.width as usize + x) * 4;
        [0, 2, 1].map(|channel| f32::from(image.rgba[at + channel]) / 127.5 - 1.0)
    };
    let apart: Vec<V3> = (0..width * height).map(|i| sub(decode(race, i), decode(human, i))).collect();
    let reach = (width / 24).max(1);
    let blur = |from: &[V3], lines: usize, count: usize, step: usize, start: &dyn Fn(usize) -> usize| {
        let mut out = vec![[0.0; 3]; from.len()];
        for line in 0..lines {
            let at = |i: usize| start(line) + i * step;
            let mut sums = vec![[0.0f32; 3]; count + 1];
            for i in 0..count {
                sums[i + 1] = add(sums[i], from[at(i)]);
            }
            for i in 0..count {
                let (low, high) = (i.saturating_sub(reach), (i + reach + 1).min(count));
                out[at(i)] = sub(sums[high], sums[low]).map(|sum| sum / (high - low) as f32);
            }
        }
        out
    };
    let across = blur(&apart, height, width, 1, &|row| row * width);
    let broad = blur(&across, width, height, width, &|column| column);
    apart.into_iter().zip(broad).map(|(detail, broad)| sub(detail, broad)).collect()
}

fn image(path: &Path) -> Result<directxtex_native::DdsRgbaImage, ConversionError> {
    directxtex_native::read_dds_rgba_image(path).map_err(|error| ConversionError::InvalidData(format!("{}: {error}", path.display())))
}

fn skyrim_uv(table: &Table, uvs: &[[f32; 2]], vertex: usize) -> [f32; 2] {
    let (corners, l) = (table.points.triangle_indices[vertex], table.points.barycentrics[vertex]);
    std::array::from_fn(|axis| (0..3).map(|i| l[i] * uvs[corners[i] as usize][axis]).sum())
}

fn wrap(uv: f32, size: u32) -> usize {
    ((uv.rem_euclid(1.0) * size as f32) as usize).min(size as usize - 1)
}

fn create_parent(path: &Path) -> Result<(), ConversionError> {
    let parent = path.parent().ok_or_else(|| ConversionError::InvalidData("no parent folder".into()))?;
    std::fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))
}

impl Heads {
    fn load(sex: &Sex, source: &Path, target: &Path, translation_maps: &Path) -> Result<Heads, ConversionError> {
        let load = |path: PathBuf| NifFile::load(path.clone()).map_err(|error| ConversionError::context(format!("load {}: {error}", path.display()), error));
        let bad = |what: &str| ConversionError::InvalidData(what.to_string());
        let table = Table::parse(sex.table)?;
        let fo4 = load(target.join(format!("{FO4_HEADS}/base{}head.nif", sex.name)))?;
        let fo4_shape = *shapes(&fo4).first().ok_or_else(|| bad("FO4's head has no shape"))?;
        let rest = positions(&fo4, fo4_shape);
        let triangles = nif_triangles(fo4.blocks[fo4_shape].get_field("Triangles"));
        let rear = load(target.join(format!("{FO4_HEADS}/faceparts/{}headrear.nif", sex.name)))?;
        let rear_shape = *shapes(&rear).first().ok_or_else(|| bad("FO4's rear head has no shape"))?;
        let rear_triangles = nif_triangles(rear.blocks[rear_shape].get_field("Triangles"));
        let rear = positions(&rear, rear_shape);
        let folder = source.join(SKYRIM_HEADS);
        let skyrim = Tri::load(&folder.join(format!("{}head.tri", sex.name)))?.positions().to_vec();
        let races = Tri::load(&folder.join(format!("{}headraces.tri", sex.name)))?;
        // The texture coordinates come with the model, whose vertices are the tri's.
        let model = converted_model(&folder.join(format!("{}head.nif", sex.name)), translation_maps, None)?;
        let shape = *shapes(&model).first().ok_or_else(|| bad("Skyrim's head has no shape"))?;
        let skyrim_uvs: Vec<[f32; 2]> =
            tangent_frames(&model, shape).ok_or_else(|| bad("Skyrim's head has no texture coordinates"))?.iter().map(|v| v.uv).collect();
        let known = table.shape.len() == rest.len()
            && table.points.sample_count == rest.len() + rear.len()
            && table.points.triangle_indices.iter().flatten().all(|index| (*index as usize) < skyrim.len())
            && table.shape.iter().flatten().all(|(index, _)| *index < skyrim.len())
            && skyrim_uvs.len() == skyrim.len()
            && races.vertex_count() == skyrim.len();
        if !known {
            return Err(bad("not the heads the table was made for (a replacer?)"));
        }
        let lowest = rest.iter().map(|v| v[2]).fold(f32::INFINITY, f32::min);
        let neck = (0..rest.len()).filter(|v| rest[*v][2] < lowest + 1.5);
        let neck_uvs = neck.map(|v| skyrim_uv(&table, &skyrim_uvs, v)).collect();
        Ok(Heads { table, fo4, fo4_shape, rest, triangles, rear, rear_triangles, skyrim, shapes: races.morphs, skyrim_uvs, neck_uvs })
    }

    fn frames(&self) -> Result<Vec<super::TangentFrameVertex>, ConversionError> {
        tangent_frames(&self.fo4, self.fo4_shape).ok_or_else(|| ConversionError::InvalidData("FO4's head has no tangents".into()))
    }

    /// Each texel of FO4's face map, with the place on Skyrim's head map it corresponds to.
    fn each_face_texel(&self, frames: &[super::TangentFrameVertex], [width, height]: [usize; 2], mut texel: impl FnMut(usize, [usize; 3], V3, [f32; 2])) {
        let uvs: Vec<[f32; 2]> = frames.iter().map(|frame| frame.uv).collect();
        let skyrim: Vec<[f32; 2]> = (0..uvs.len()).map(|v| skyrim_uv(&self.table, &self.skyrim_uvs, v)).collect();
        // A triangle across Skyrim's texture seam would smear the whole map into it.
        let near = |p: usize, q: usize| (0..2).all(|axis| (skyrim[p][axis] - skyrim[q][axis]).abs() < 0.2);
        let triangles: Vec<[usize; 3]> = self.triangles.iter().copied().filter(|&[a, b, c]| near(a, b) && near(b, c) && near(c, a)).collect();
        for_each_uv_texel(&uvs, &triangles, width, height, |index, triangle, l| {
            texel(index, triangle, l, std::array::from_fn(|axis| (0..3).map(|i| l[i] * skyrim[triangle[i]][axis]).sum()))
        });
    }
}

/// A Skyrim head part as an FO4 model in the head bone's frame, unskinned.
fn converted_model(path: &Path, translation_maps: &Path, materials: Option<&Path>) -> Result<NifFile, ConversionError> {
    use nif_core_native::convert_file::{ConvertFileOptions, convert_nif_file};
    let temporary = tempfile::Builder::new().prefix("bacup-race-head-").tempdir().map_err(ConversionError::external)?;
    let out = temporary.path().join("part.nif");
    let options = ConvertFileOptions { translation_maps_dir: Some(translation_maps.to_path_buf()), ..ConvertFileOptions::default() };
    let report = convert_nif_file(path, &out, "skyrimse", "fo4", materials, &options).map_err(ConversionError::external)?;
    if !report.supported || !report.errors.is_empty() {
        return Err(ConversionError::InvalidData(format!("convert {}: {}", path.display(), report.errors.join("; "))));
    }
    let mut nif = NifFile::load(out).map_err(ConversionError::external)?;
    for shape in shapes(&nif) {
        let shape = &mut nif.blocks[shape];
        shape.set_field("Skin", NifValue::Ref(-1));
        shape.set_field("Skin Instance", NifValue::Ref(-1));
        super::unbake_facegen_shape_translation(shape);
    }
    Ok(nif)
}

/// Also refits the `_faceBones` twin whose vertices the engine pairs with the part.
fn write_refit(source: &Path, out: &Path, fit: &Fit, ease_lips: bool) -> Result<(), ConversionError> {
    create_parent(out)?;
    for twin in ["", "_faceBones"] {
        let named = |path: &Path| path.with_file_name(format!("{}{twin}.nif", path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("part")));
        let from = named(source);
        if !twin.is_empty() && !source_vfs::is_file(&from) {
            continue;
        }
        let mut nif = NifFile::load(from.clone()).map_err(|error| ConversionError::context(format!("load {}: {error}", from.display()), error))?;
        for shape in shapes(&nif) {
            let delta = fit.part(&positions(&nif, shape));
            move_vertices(&mut nif, shape, &delta);
            if ease_lips && !twin.is_empty() {
                ease_lip_bones(&mut nif, shape);
            }
        }
        nif.save(Some(named(out))).map_err(ConversionError::external)?;
    }
    Ok(())
}

fn replace_lost_extras(record: &mut Record, lost: &HashMap<FormKey, Option<FormKey>>) {
    record.fields.retain_mut(|entry| match &mut entry.value {
        FieldValue::FormKey(key) if entry.sig.as_str() == "HNAM" => match lost.get(key) {
            Some(Some(vanilla)) => {
                *key = *vanilla;
                true
            }
            found => found.is_none(),
        },
        _ => true,
    });
}

struct Part<'a> {
    record: Record,
    vanilla: Option<FormKey>,
    write: WritePart<'a>,
}

pub(super) struct Build<'a> {
    pub source: &'a Path,
    pub target: &'a Path,
    pub mod_path: &'a Path,
    pub plugin: &'a str,
    pub translation_maps: &'a Path,
    pub interner: &'a StringInterner,
    pub tris: &'a AnimTris,
    /// FO4's records, and its head parts.
    pub fo4: &'a dyn Fn(FormKey) -> Option<Record>,
    pub fo4_parts: Vec<FormKey>,
    /// The source's records, and its races and head parts.
    pub skyrim: &'a dyn Fn(FormKey) -> Option<Record>,
    pub skyrim_races: Vec<FormKey>,
    pub skyrim_parts: Vec<FormKey>,
    /// A source record's converted record.
    pub converted: &'a dyn Fn(FormKey) -> Option<Record>,
    pub allocate: &'a mut dyn FnMut(&str, &str) -> Result<FormKey, PhaseError>,
}

#[derive(Default)]
pub(super) struct Built {
    pub records: Vec<Record>,
    pub looks: BTreeMap<&'static str, Look>,
    pub failures: Vec<String>,
}

impl<'a> Build<'a> {
    pub(super) fn run(mut self) -> Result<Built, PhaseError> {
        let inputs = Arc::new(SharedFaceInputs::new(false));
        let mut built = Built::default();
        let races: HashMap<String, Record> = self
            .skyrim_races
            .iter()
            .filter_map(|key| (self.skyrim)(*key))
            .filter_map(|race| Some((self.interner.resolve(race.eid?)?.to_string(), race)))
            .collect();
        if !RACES.iter().any(|(_, race)| races.contains_key(*race)) {
            return Ok(built);
        }
        let own_parts = self.own_parts(&races);
        let beards: Vec<FormKey> = self
            .fo4_parts
            .iter()
            .filter_map(|key| (self.fo4)(*key))
            .filter(|part| uint(part, "PNAM") == Some(TYPE_FACIAL_HAIR) && uint(part, "DATA").is_some_and(|flags| flags & HDPT_PLAYABLE != 0))
            .map(|part| part.form_key)
            .collect();
        let mut parts = Vec::new();
        let mut looks = Vec::new();
        let mut warpaints = HashSet::new();
        for sex in &SEXES {
            let skin = format!("Actors/Character/FaceParts/{}/{}head_d.dds", self.plugin, sex.name);
            let heads = Heads::load(sex, self.source, self.target, self.translation_maps).and_then(|heads| self.write_face_skin(&heads, sex, &skin).map(|()| heads));
            let heads = match heads {
                Ok(heads) => heads,
                Err(error) => {
                    built.failures.push(format!("{} heads: {error}", sex.name));
                    continue;
                }
            };
            let mut eyes = HashMap::new();
            for (origin, race_eid) in RACES {
                let (Some(race), Some(fit)) = (races.get(race_eid), Fit::new(&heads, race_eid)) else {
                    built.failures.push(format!("{race_eid}: no {} head shape", sex.name));
                    continue;
                };
                let fit = Arc::new(fit);
                let mut look = SexLook::default();
                let face = FormKey { local: sex.face, plugin: self.interner.intern("Fallout4.esm") };
                let normal = format!("Actors/Character/FaceParts/{}/{race_eid}/{}head_n.dds", self.plugin, sex.name);
                let face_texture = match self.write_face_normal(&heads, sex, race, &normal) {
                    Ok(()) => {
                        let vanilla = (self.fo4)(FormKey { local: HUMAN_RACE, ..face }).and_then(|human| field_form_key(&human, sex.face_texture));
                        self.texture_set(vanilla, &format!("{race_eid}Face{}", sex.name), &[(*b"TX00", &skin), (*b"TX01", &normal)])?
                    }
                    Err(error) => {
                        built.failures.push(format!("{race_eid} {} face detail: {error}", sex.name));
                        None
                    }
                };
                let texture = face_texture.as_ref().map(|record| record.form_key);
                look.skin.face = texture.and_then(|key| self.key(key));
                built.records.extend(face_texture);
                let mut refitted = HashMap::new();
                for part in std::iter::once(face).chain(beards.iter().copied().filter(|_| !sex.female)) {
                    let refit = self.refit(part, race_eid, &fit, texture.filter(|_| part == face), &mut refitted, &mut parts)?;
                    if let (Some(from), Some(to)) = (self.key(part), refit.and_then(|refit| self.key(refit))) {
                        look.replace_parts.insert(from, to);
                    }
                }
                if race_eid == "OrcRace" {
                    let tusks = self.tusks(sex, &inputs, &mut parts)?;
                    for local in sex.teeth {
                        if let (Some(from), Some(to)) = (self.key(FormKey { local, ..face }), self.key(tusks)) {
                            look.replace_parts.insert(from, to);
                        }
                    }
                }
                for (part, wearers) in &own_parts {
                    let worn = uint(part, "DATA").unwrap_or(0) & if sex.female { HDPT_FEMALE } else { HDPT_MALE } != 0;
                    if !worn || !wearers.contains(&race.form_key) {
                        continue;
                    }
                    let key = match eyes.get(&part.form_key) {
                        Some(key) => Some(*key),
                        None if uint(part, "PNAM") == Some(TYPE_HAIR) => self.hair(part, race_eid, sex, Some(&fit), &inputs, &mut parts)?,
                        None => {
                            let key = self.eyes(part, sex, &mut built.records)?;
                            eyes.extend(key.map(|key| (part.form_key, key)));
                            key
                        }
                    };
                    look.head_parts.extend(key.and_then(|key| self.key(key)));
                }
                if let Err(error) = self.tints(&heads, sex, race, &mut warpaints, &mut look) {
                    built.failures.push(format!("{race_eid} {} tints: {error}", sex.name));
                }
                looks.push((origin, sex.female, self.key(face), look));
            }
        }
        let beasts = self.beasts(&races, &inputs, &mut parts, &mut built)?;
        let results: Vec<_> = parts.par_iter().map(|part: &Part| (part.write)()).collect();
        let mut lost = HashMap::new();
        for (part, result) in parts.into_iter().zip(results) {
            match result {
                Ok(()) => built.records.push(part.record),
                Err(error) => {
                    built.failures.push(format!("{}: {error}", self.eid(&part.record)));
                    lost.insert(part.record.form_key, part.vanilla);
                }
            }
        }
        for record in &mut built.records {
            replace_lost_extras(record, &lost);
        }
        let lost: HashSet<String> = lost.into_keys().filter_map(|key| self.key(key)).collect();
        for (origin, female, face, mut look) in looks {
            look.drop_parts(&lost);
            // The rest of a race's look belongs on its head.
            if face.is_some_and(|face| look.replace_parts.contains_key(&face)) {
                built.looks.entry(origin).or_default().set(female, look);
            }
        }
        for (origin, female, mut look) in beasts {
            look.drop_parts(&lost);
            if !look.presets.is_empty() {
                built.looks.entry(origin).or_default().set(female, look);
            }
        }
        Ok(built)
    }

    fn key(&self, key: FormKey) -> Option<String> {
        Some(format!("{:06X}:{}", key.local, self.interner.resolve(key.plugin)?))
    }

    fn eid(&self, record: &Record) -> &'a str {
        record.eid.and_then(|eid| self.interner.resolve(eid)).unwrap_or("")
    }

    /// The playable hair and eyes of the four races, with the races each is for. One that a human race may wear too is
    /// an ordinary Skyrim part.
    fn own_parts(&self, races: &HashMap<String, Record>) -> Vec<(Record, HashSet<FormKey>)> {
        let key_of = |eid: &str| races.get(eid).map(|race| race.form_key);
        let humans: Vec<FormKey> = HUMANS.iter().filter_map(|eid| key_of(eid)).collect();
        let wearers: Vec<FormKey> = RACES.iter().filter_map(|(_, eid)| key_of(eid)).collect();
        self.skyrim_parts
            .iter()
            .filter_map(|key| (self.skyrim)(*key))
            .filter(|part| match uint(part, "PNAM") {
                // Eyes of two colors are two parts, and FO4's are one.
                Some(TYPE_EYES) => field_form_key(part, "HNAM").is_none(),
                kind => kind == Some(TYPE_HAIR),
            })
            .filter(|part| uint(part, "DATA").is_some_and(|flags| flags & HDPT_PLAYABLE != 0))
            .filter_map(|part| {
                let list = (self.skyrim)(field_form_key(&part, "RNAM")?)?;
                let valid: HashSet<FormKey> = field_form_keys(&list, *b"LNAM").collect();
                (wearers.iter().any(|race| valid.contains(race)) && !humans.iter().any(|race| valid.contains(race))).then_some((part, valid))
            })
            .collect()
    }

    fn rename(&self, record: &mut Record, key: FormKey, eid: &str) {
        let eid = self.interner.intern(eid);
        record.form_key = key;
        record.eid = Some(eid);
        set_field(record, *b"EDID", FieldValue::String(eid));
    }

    /// A head part made from FO4's, offered only through the origin that has it.
    fn own_head_part(&self, record: &mut Record, key: FormKey, eid: &str) {
        self.rename(record, key, eid);
        // A name whose string table is not loaded is only a number.
        record.fields.retain(|entry| match entry.sig.as_str() {
            "FULL" => matches!(entry.value, FieldValue::String(_)),
            sig => sig != "MODT",
        });
        let flags = uint(record, "DATA").unwrap_or(0) & !HDPT_PLAYABLE;
        set_field(record, *b"DATA", FieldValue::Uint(flags));
    }

    /// FO4's `part`, and its extra parts, on the race's head; none when they fit as they are.
    fn refit(
        &mut self,
        part: FormKey,
        race: &'static str,
        fit: &Arc<Fit>,
        texture: Option<FormKey>,
        refitted: &mut HashMap<FormKey, Option<FormKey>>,
        parts: &mut Vec<Part<'a>>,
    ) -> Result<Option<FormKey>, PhaseError> {
        if let Some(known) = refitted.get(&part) {
            return Ok(*known);
        }
        refitted.insert(part, None);
        let Some(mut record) = (self.fo4)(part) else { return Ok(None) };
        let Some(model) = field_strings(&record, "MODL", self.interner).next().map(|model| model.replace('\\', "/")) else { return Ok(None) };
        let mut extras = HashMap::new();
        for extra in field_form_keys(&record, *b"HNAM") {
            if let Some(refit) = self.refit(extra, race, fit, None, refitted, parts)? {
                extras.insert(extra, refit);
            }
        }
        let source = self.target.join("meshes").join(&model);
        let moves = NifFile::load(source.clone())
            .is_ok_and(|nif| shapes(&nif).iter().any(|shape| fit.part(&positions(&nif, *shape)).iter().any(|delta| length(*delta) > 0.03)));
        if !moves {
            return Ok(None);
        }
        let plugin = self.interner.resolve(part.plugin).unwrap_or("");
        let key = (self.allocate)("HDPT.race_fit", &format!("{race}|{}", conv_core::converter_ids::form(plugin, part.local)))?;
        refitted.insert(part, Some(key));
        let eid = format!("{race}{}", self.eid(&record));
        self.own_head_part(&mut record, key, &eid);
        let stem = source.file_stem().and_then(|stem| stem.to_str()).unwrap_or("part").to_ascii_lowercase();
        let relative = format!("Actors/Character/FaceParts/{}/{race}/{stem}_{:06x}.nif", self.plugin, part.local);
        set_field(&mut record, *b"MODL", FieldValue::String(self.interner.intern(&relative.replace('/', "\\"))));
        if let Some(texture) = texture.filter(|_| field_form_key(&record, "TNAM").is_some()) {
            set_field(&mut record, *b"TNAM", FieldValue::FormKey(texture));
        }
        for entry in record.fields.iter_mut().filter(|entry| entry.sig.as_str() == "HNAM") {
            if let FieldValue::FormKey(extra) = &mut entry.value {
                *extra = extras.get(extra).copied().unwrap_or(*extra);
            }
        }
        let out = self.mod_path.join("data/Meshes").join(relative);
        let fit = fit.clone();
        let ease_lips = race == "OrcRace";
        parts.push(Part { record, vanilla: Some(part), write: Box::new(move || write_refit(&source, &out, &fit, ease_lips)) });
        Ok(Some(key))
    }

    fn texture_set(&mut self, vanilla: Option<FormKey>, eid: &str, textures: &[([u8; 4], &str)]) -> Result<Option<Record>, PhaseError> {
        let Some(mut record) = vanilla.and_then(|set| (self.fo4)(set)) else { return Ok(None) };
        let key = (self.allocate)("TXST.race_look", eid)?;
        self.rename(&mut record, key, eid);
        for (slot, texture) in textures {
            set_field(&mut record, *slot, FieldValue::String(self.interner.intern(&texture.replace('/', "\\"))));
        }
        Ok(Some(record))
    }

    fn eyes(&mut self, part: &Record, sex: &Sex, records: &mut Vec<Record>) -> Result<Option<FormKey>, PhaseError> {
        let Some(set) = field_form_key(part, "TNAM").and_then(|set| (self.converted)(set)) else { return Ok(None) };
        let Some(diffuse) = field_strings(&set, "TX00", self.interner).next() else { return Ok(None) };
        let vanilla = FormKey { local: sex.eyes, plugin: self.interner.intern("Fallout4.esm") };
        let eid = format!("{}FO4{}", self.eid(part), sex.name);
        let Some(mut record) = (self.fo4)(vanilla) else { return Ok(None) };
        let Some(texture) = self.texture_set(field_form_key(&record, "TNAM"), &format!("{eid}Texture"), &[(*b"TX00", diffuse)])? else { return Ok(None) };
        let key = (self.allocate)("HDPT.race_eyes", &eid)?;
        self.own_head_part(&mut record, key, &eid);
        set_field(&mut record, *b"TNAM", FieldValue::FormKey(texture.form_key));
        self.take_name(&mut record, part);
        records.push(texture);
        records.push(record);
        Ok(Some(key))
    }

    fn take_name(&self, record: &mut Record, part: &Record) {
        record.fields.retain(|entry| entry.sig.as_str() != "FULL");
        let name = (self.converted)(part.form_key).and_then(|part| part.fields.into_iter().find(|entry| entry.sig.as_str() == "FULL"));
        if let Some(name) = name {
            record.fields.insert(1, name);
        }
    }

    fn new_head_part(&mut self, kind: &str, eid: &str, relative: &str, flags: u64, part_type: u64) -> Result<Record, PhaseError> {
        let eid_symbol = self.interner.intern(eid);
        let mut record = Record::new(SigCode(*b"HDPT"), (self.allocate)(kind, eid)?);
        record.eid = Some(eid_symbol);
        let wearers = FormKey { local: legacy_parts::HEAD_PARTS_HUMAN_GHOULS, plugin: self.interner.intern("Fallout4.esm") };
        for (sig, value) in [
            (*b"EDID", FieldValue::String(eid_symbol)),
            (*b"MODL", FieldValue::String(self.interner.intern(&relative.replace('/', "\\")))),
            (*b"DATA", FieldValue::Uint(flags)),
            (*b"PNAM", FieldValue::Uint(part_type)),
            (*b"RNAM", FieldValue::FormKey(wearers)),
        ] {
            record.fields.push(FieldEntry { sig: SubrecordSig(sig), value });
        }
        Ok(record)
    }

    fn hair(
        &mut self,
        part: &Record,
        race: &'static str,
        sex: &Sex,
        fit: Option<&Arc<Fit>>,
        inputs: &Arc<SharedFaceInputs>,
        parts: &mut Vec<Part<'a>>,
    ) -> Result<Option<FormKey>, PhaseError> {
        let Some(model) = field_strings(part, "MODL", self.interner).next().map(|model| model.replace('\\', "/")) else { return Ok(None) };
        let mut extras = Vec::new();
        for extra in field_form_keys(part, *b"HNAM") {
            if let Some(extra) = (self.skyrim)(extra) {
                extras.extend(self.hair(&extra, race, sex, fit, inputs, parts)?);
            }
        }
        let eid = format!("{}{race}{}", self.eid(part), sex.name);
        let relative = format!("Actors/Character/FaceParts/{}/{race}/{eid}.nif", self.plugin);
        let flags = uint(part, "DATA").unwrap_or(0) & (HDPT_EXTRA | HDPT_MALE | HDPT_FEMALE);
        let mut record = self.new_head_part("HDPT.race_hair", &eid, &relative, flags, uint(part, "PNAM").unwrap_or(0))?;
        let key = record.form_key;
        // Several hairs may share a hairline.
        if parts.iter().any(|part| part.record.form_key == key) {
            return Ok(Some(key));
        }
        let at = record.fields.len() - 1;
        record.fields.insert_many(at, extras.into_iter().map(|key| FieldEntry { sig: SubrecordSig(*b"HNAM"), value: FieldValue::FormKey(key) }));
        self.take_name(&mut record, part);

        let files: Vec<&FieldEntry> = part.fields.iter().filter(|entry| matches!(entry.sig.as_str(), "NAM0" | "NAM1")).collect();
        let race_tri = files.windows(2).find_map(|pair| match &pair[1].value {
            FieldValue::String(tri) if pair[0].sig.as_str() == "NAM0" && number(&pair[0].value) == Some(PART_RACE_MORPH) => self.interner.resolve(*tri),
            _ => None,
        });
        let race_tri = race_tri.map(|tri| self.source.join("meshes").join(tri.replace('\\', "/")));
        let fit = fit.cloned();
        let place = move |vertices: &[V3], triangles: &[[usize; 3]]| -> Vec<V3> {
            let shape = race_tri.as_deref().and_then(|tri| Tri::load(tri).ok()).and_then(|tri| {
                tri.morphs.into_iter().find(|(label, delta)| label.eq_ignore_ascii_case(race) && delta.len() == vertices.len())
            });
            let worn = |v: usize| shape.as_ref().map_or(vertices[v], |(_, delta)| add(vertices[v], delta[v]));
            let Some(fit) = &fit else { return (0..vertices.len()).map(worn).collect() };
            let placed = (0..vertices.len()).map(|v| add(worn(v), nearby(&fit.from_skyrim, worn(v)))).collect();
            fit.scalp.fit_shells(&[(placed, triangles.to_vec())]).remove(0)
        };
        let write = self.skyrim_part(&model, &relative, &eid, sex, inputs, place);
        parts.push(Part { record, vanilla: None, write });
        Ok(Some(key))
    }

    /// The Orc's mouth in place of FO4's teeth; it moves as a Skyrim head's does on FO4.
    fn tusks(&mut self, sex: &'static Sex, inputs: &Arc<SharedFaceInputs>, parts: &mut Vec<Part<'a>>) -> Result<FormKey, PhaseError> {
        let (stem, width) = sex.tusks;
        let folder = self.source.join(SKYRIM_HEADS);
        // Both sexes' mouths are one mesh, and the female's own speech morphs hardly open it.
        let mouth = folder.join("mouth/mouthorc.tri");
        let moving = self.tris.get(&folder.join("malehead.tri"), &[&mouth], &anim_tri::fo4_head_tri(self.target, sex.female), [1.0; 3]);
        let eid = format!("OrcRaceMouth{}", sex.name);
        let relative = format!("Actors/Character/FaceParts/{}/OrcRace/{eid}.nif", self.plugin);
        let flags = if sex.female { HDPT_FEMALE } else { HDPT_MALE };
        let mut record = self.new_head_part("HDPT.race_mouth", &eid, &relative, flags, TYPE_TEETH)?;
        if let Some(tri) = moving.and_then(|(_, parts)| parts.into_iter().next().flatten()) {
            anim_tri::add_tri_part(&mut record, &tri, self.interner);
        }
        let key = record.form_key;
        let place = move |vertices: &[V3], _: &[[usize; 3]]| vertices.iter().map(|v| add([v[0] * width, v[1], v[2]], sex.shift)).collect();
        let write = self.skyrim_part(&format!("actors/character/character assets/mouth/{stem}.nif"), &relative, &eid, sex, inputs, place);
        parts.push(Part { record, vanilla: None, write });
        Ok(key)
    }

    fn skyrim_part(
        &self,
        model: &str,
        relative: &str,
        name: &str,
        sex: &Sex,
        inputs: &Arc<SharedFaceInputs>,
        place: impl Fn(&[V3], &[[usize; 3]]) -> Vec<V3> + Send + Sync + 'a,
    ) -> WritePart<'a> {
        let model = self.source.join("meshes").join(model);
        let out = self.mod_path.join("data/Meshes").join(relative);
        let materials = self.mod_path.join("data/Materials");
        let (maps, target, class, name, inputs) = (self.translation_maps, self.target, sex.class, name.to_string(), inputs.clone());
        Box::new(move || {
            let mut source = converted_model(&model, maps, Some(&materials))?;
            let reference = NifFile::load(target.join(legacy_parts::HAIR_MATERIAL_REFERENCE)).map_err(ConversionError::external)?;
            let mut output = reference.clone();
            legacy_parts::remove_shapes_with_properties(&mut output, &nif_core_native::schema::NifSchema::from_generated());
            let root = output.header.footer_roots.first().and_then(|id| usize::try_from(*id).ok());
            let root = root.ok_or_else(|| ConversionError::InvalidData("head-part reference has no root".into()))?;
            output.blocks[root].set_field("Name", NifValue::String("BSFaceGenNiNodeSkinned".into()));
            let mut copied = Vec::new();
            for (index, shape) in shapes(&source).into_iter().enumerate() {
                let vertices = positions(&source, shape);
                let triangles = nif_triangles(source.blocks[shape].get_field("Triangles"));
                let delta: Vec<V3> = place(&vertices, &triangles).into_iter().zip(&vertices).map(|(to, from)| sub(to, *from)).collect();
                move_vertices(&mut source, shape, &delta);
                let name = if index == 0 { name.clone() } else { format!("{name}:{index}") };
                let shape = super::append_face_part_shape(&mut output, &source, shape, root, &name)?;
                nif_core_native::skin::rig_facegen_shape_rigid_to_bone(&mut output, shape, &reference, "HEAD")?;
                copied.push(shape);
            }
            if copied.is_empty() {
                return Err(ConversionError::InvalidData(format!("{} has no shape", model.display())));
            }
            nif_core_native::convert_file::finalize_assembled_facegeom_for_fo4(&mut output);
            create_parent(&out)?;
            legacy_parts::write_facebones_variant(&output, &copied, class, target, &out.with_file_name(format!("{name}_faceBones.nif")), &inputs)?;
            output.save(Some(out.clone())).map_err(ConversionError::external)
        })
    }

    /// Takes most of the red blush out of FO4's face: under a green or grey skin tone it would turn the face brown.
    fn write_face_skin(&self, heads: &Heads, sex: &Sex, relative: &str) -> Result<(), ConversionError> {
        const EVENED: f64 = 0.7;
        let out = self.mod_path.join("data/Textures").join(relative);
        let mut face = image(&self.target.join(format!("textures/actors/character/basehuman{0}/base{0}head_d.dds", sex.name)))?;
        let seam: Vec<[f32; 2]> = heads.frames()?.iter().zip(&heads.table.shape).filter(|(_, row)| row.is_empty()).map(|(frame, _)| frame.uv).collect();
        let seam = rgba_border_mean(&face.rgba, face.width, face.height, &seam).ok_or_else(|| ConversionError::InvalidData("FO4's head has no seam".into()))?;
        let brightness = |color: [f64; 3]| 0.299 * color[0] + 0.587 * color[1] + 0.114 * color[2];
        for pixel in face.rgba.chunks_exact_mut(4) {
            let own = [pixel[0], pixel[1], pixel[2]].map(f64::from);
            let shade = brightness(own) / brightness(seam).max(1.0);
            for channel in 0..3 {
                pixel[channel] = (own[channel] + EVENED * (seam[channel] * shade - own[channel])).round().clamp(0.0, 255.0) as u8;
            }
        }
        create_parent(&out)?;
        directxtex_native::write_dds_rgba_image(&out, face.width, face.height, &face.rgba, "BC3_UNORM", true).map_err(ConversionError::InvalidData)
    }

    /// FO4's face normal map with the race's detail. It fades out with the race's shape towards the neck and the rear
    /// head, which keep FO4's own maps.
    fn write_face_normal(&self, heads: &Heads, sex: &Sex, race: &Record, relative: &str) -> Result<(), ConversionError> {
        let textures = self.source.join("textures");
        let set = field_form_key(race, sex.face_texture).and_then(|set| (self.skyrim)(set));
        let own = set.as_ref().and_then(|set| field_strings(set, "TX01", self.interner).next());
        let own = own.ok_or_else(|| ConversionError::Missing("the race's face texture set".into()))?.replace('\\', "/").to_ascii_lowercase();
        let own = image(&textures.join(own.strip_prefix("textures/").unwrap_or(&own)))?;
        let detail = normal_detail(&own, &image(&textures.join(format!("actors/character/{0}/{0}head_msn.dds", sex.name)))?);
        let mut face = image(&self.target.join(format!("textures/actors/character/basehuman{0}/base{0}head_n.dds", sex.name)))?;
        let frames = heads.frames()?;
        let shown: Vec<f32> = heads.table.shape.iter().map(|row| row.iter().map(|(_, weight)| weight).sum::<f32>().clamp(0.0, 1.0)).collect();
        heads.each_face_texel(&frames, [face.width as usize, face.height as usize], |texel, triangle, l, uv| {
            let detail = detail[wrap(uv[1], own.height) * own.width as usize + wrap(uv[0], own.width)];
            let amount: f32 = (0..3).map(|i| l[i] * shown[triangle[i]]).sum();
            let along = |axis: &dyn Fn(usize) -> V3| {
                let corners = triangle.map(axis);
                unit(std::array::from_fn(|i| (0..3).map(|corner| l[corner] * corners[corner][i]).sum())).unwrap_or_default()
            };
            for (channel, axis) in [along(&|v| frames[v].along_u), along(&|v| frames[v].along_v)].into_iter().enumerate() {
                let value = &mut face.rgba[texel * 4 + channel];
                *value = (f32::from(*value) + 127.5 * amount * dot(detail, axis)).round().clamp(0.0, 255.0) as u8;
            }
        });
        let out = self.mod_path.join("data/Textures").join(relative);
        create_parent(&out)?;
        super::timed_encode(0, || directxtex_native::write_dds_rgba_image(&out, face.width, face.height, &face.rgba, "BC5_UNORM", true))
            .map_err(ConversionError::InvalidData)
    }

    /// The race's skin tones, as the colors FO4's own skin tone takes, and its warpaints as FO4 face paint masks.
    fn tints(&self, heads: &Heads, sex: &Sex, race: &Record, written: &mut HashSet<String>, look: &mut SexLook) -> Result<(), ConversionError> {
        const MASK: usize = 512;
        let skin = image(&self.source.join(format!("textures/actors/character/{0}/{0}head.dds", sex.name)))?;
        let neck = rgba_border_mean(&skin.rgba, skin.width, skin.height, &heads.neck_uvs)
            .ok_or_else(|| ConversionError::InvalidData("Skyrim's head has no neck".into()))?;
        let frames = heads.frames()?;
        for (mask, kind, colors) in race_tints(race, sex.female, self.interner) {
            let colors: Vec<([u8; 3], f32)> =
                colors.into_iter().filter_map(|(key, amount)| Some(((self.skyrim)(key).as_ref().and_then(color)?, amount))).collect();
            match kind {
                TINT_SKIN_TONE => {
                    for (tone, amount) in colors {
                        let rendered = std::array::from_fn(|channel| {
                            let tone = 0.5 + (f64::from(tone[channel]) / 255.0 - 0.5) * f64::from(amount.clamp(0.0, 1.0));
                            let base = neck[channel] / 255.0;
                            (base * base + 2.0 * tone * base * (1.0 - base)) * 255.0
                        });
                        let tone = hex(soft_light_tint_matching(sex.skin_mean, rendered).map(|channel| (channel * 255.0).round() as u8));
                        if !look.skin.tones.contains(&tone) {
                            look.skin.tones.push(tone);
                        }
                    }
                }
                TINT_PAINT => {
                    let source = mask.replace('\\', "/");
                    let source = source.strip_prefix("textures/").or_else(|| source.strip_prefix("Textures/")).unwrap_or(&source);
                    let Ok(paint) = image(&self.source.join("textures").join(source)) else { continue };
                    let stem = Path::new(source).file_stem().and_then(|stem| stem.to_str()).unwrap_or("paint").to_ascii_lowercase();
                    let relative = format!("Actors/Character/FaceParts/{}/Warpaint/{stem}.dds", self.plugin);
                    // Races share many of them.
                    if written.insert(relative.clone()) {
                        let mut out = [0u8, 0, 0, 255].repeat(MASK * MASK);
                        heads.each_face_texel(&frames, [MASK; 2], |texel, _, _, uv| {
                            let at = wrap(uv[1], paint.height) * paint.width as usize + wrap(uv[0], paint.width);
                            out[texel * 4..texel * 4 + 3].fill(paint.rgba[at * 4]);
                        });
                        let file = self.mod_path.join("data/Textures").join(&relative);
                        create_parent(&file)?;
                        directxtex_native::write_dds_rgba_image(&file, MASK as u32, MASK as u32, &out, "BC1_UNORM", false)
                            .map_err(ConversionError::InvalidData)?;
                    }
                    let mut paint = Paint { texture: relative.replace('/', "\\"), colors: Vec::new() };
                    for color in colors.into_iter().map(|(color, _)| hex(color)) {
                        if !paint.colors.contains(&color) {
                            paint.colors.push(color);
                        }
                    }
                    look.warpaint.push(paint);
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "race_heads_tests.rs"]
mod tests;
