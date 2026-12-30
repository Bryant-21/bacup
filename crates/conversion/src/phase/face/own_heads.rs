//! FNV/FO3 people on FO4's own head (the `fo4_morph_faces` option): FO4's head mesh in the shape of their own FaceGen face, under a face texture
//! repainted with their own. FO4's expressions, lip movement and blinks work on it, as its vertices are still FO4's.
//! `fnv_head_on_fo4_<head>.npz` (`devtools/face_preview/fit_head_tables.py`) says where each FO4 head vertex lies on FNV's head. All FNV and FO3 heads,
//! young, old and ghoul, share one topology and one texture layout, so one table per FO4 head serves them all.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use conv_core::error::ConversionError;
use conv_legacy_model::ids::{FormKey, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use directxtex_native::DdsRgbaImage;
use nif_core_native::model::{NifFile, NifValue};
use rayon::prelude::*;

use super::anim_tri::{self, AnimTris, Tri};
use super::legacy_parts::{self, ScalpFit, SharedFaceInputs, Shell, facegen_model_mesh, part_texture, source_file};
use super::own_eyes::{EyeModel, SourceEyes, vanilla_eye_parts};
use super::race_heads::{add, move_unfolded, nearby, set_field, uint};
use super::{
    FacePartAsset, HeadFrame, HeadMesh, HeadSurface, LEGACY_HEAD_SPEC, RaceClass, closest_on_triangle, distance_squared, field_strings,
    fo4_body_diffuse_mean, for_each_uv_texel, legacy_model_relative, load_fo4_head_mesh, parse_egm_basis, parse_npy_f32, parse_npy_i32, read_zip_entries,
    add_fo4_tint, apply_head_frame, reconstruct_fnv_face_from_basis, set_shape_texture, set_skin_tone, soft_light_tint_matching, tangent_frames, welded_neighbours,
};

type V3 = [f32; 3];

/// FO4's face textures are slices of one array per head, so an NPC's own must match their size.
const FACE_SIZE: u32 = 1024;
const SPEC_SIZE: u32 = 512;
const REAR_SIZE: u32 = 512;

/// Where FO4's head vertices lie on FNV's head; see the module's note for who writes it.
struct Table {
    triangles: Vec<[usize; 3]>,
    barycentrics: Vec<V3>,
    /// How far the skin around the ears goes with them, which stand elsewhere on FNV's head; all of it is taken.
    slide: Vec<V3>,
    /// The same of FO4's rear head, which meets the face behind the ears.
    rear: Vec<V3>,
    /// How much of FNV's texture shows on a rear head of its own ([`OwnRear`]).
    rear_skin: Vec<f32>,
    /// FNV's race head minus FO4's head and `slide`, as far as FO4's head bone carries the skin.
    moves: Vec<V3>,
    uvs: Vec<[f32; 2]>,
    /// How much of FNV's texture shows; FO4's own skin has the rest (ears, neck, scalp, eye sockets, mouth).
    skin: Vec<f32>,
    /// The same with the scalp, for people without hair ([`Face::bare`]). A ghoul's always shows.
    bare_skin: Option<Vec<f32>>,
    /// How much of the move the mesh takes: none at the seams.
    shape: Vec<f32>,
    lids: Vec<usize>,
    seam: Vec<usize>,
    ears: Vec<usize>,
    /// The vertices of FNV's ears.
    fnv_ears: Vec<usize>,
    /// FNV's head space to FO4's.
    frame: HeadFrame,
}

impl Table {
    fn parse(npz: &[u8]) -> Result<Self, ConversionError> {
        let entries = read_zip_entries(npz)?;
        let entry = |key: &str| entries.get(&format!("{key}.npy")).ok_or_else(|| ConversionError::Missing(format!("{key} in a head table")));
        let floats = |key: &str| Ok::<_, ConversionError>(parse_npy_f32(entry(key)?)?.0);
        let indices = |key: &str| Ok::<_, ConversionError>(parse_npy_i32(entry(key)?)?.0.into_iter().map(|index| index as usize).collect::<Vec<_>>());
        let rows = |key: &str| Ok::<_, ConversionError>(floats(key)?.chunks_exact(3).map(|row| [row[0], row[1], row[2]]).collect::<Vec<V3>>());
        let frame = floats("frame")?;
        let table = Table {
            triangles: indices("triangle_indices")?.chunks_exact(3).map(|row| [row[0], row[1], row[2]]).collect(),
            barycentrics: rows("barycentrics")?,
            slide: rows("slide")?,
            rear: rows("rear")?,
            rear_skin: floats("rear_skin")?,
            moves: rows("moves")?,
            uvs: floats("uvs")?.chunks_exact(2).map(|row| [row[0], row[1]]).collect(),
            skin: floats("skin")?,
            bare_skin: entries.contains_key("bare_skin.npy").then(|| floats("bare_skin")).transpose()?,
            shape: floats("shape")?,
            lids: indices("lids")?,
            seam: indices("seam")?,
            ears: indices("ears")?,
            fnv_ears: indices("nv_ears")?,
            frame: std::array::from_fn(|axis| std::array::from_fn(|k| frame[axis * 2 + k])),
        };
        Ok(table)
    }

    fn for_class(class: RaceClass) -> Option<&'static [u8]> {
        Some(match class {
            RaceClass::HumanMale => include_bytes!("../resources/face/fnv_head_on_fo4_male.npz"),
            RaceClass::HumanFemale => include_bytes!("../resources/face/fnv_head_on_fo4_female.npz"),
            RaceClass::GhoulMale => include_bytes!("../resources/face/fnv_head_on_fo4_ghoul_male.npz"),
            RaceClass::GhoulFemale => include_bytes!("../resources/face/fnv_head_on_fo4_ghoul_female.npz"),
            _ => return None,
        })
    }
}

/// An FNV/FO3 head and its FaceGen shapes. The vertices are the model's, which the game draws: its tri, which pairs with them, holds another face
/// (the women's differs by up to 0.8 units, with the eyes closer together and the brow further out).
pub(super) struct SourceHead {
    vertices: Vec<V3>,
    tri: Tri,
    shapes: (usize, usize, Vec<f32>),
}

impl SourceHead {
    pub(super) fn load(nif: &Path) -> Result<Self, ConversionError> {
        let tri = Tri::load(&nif.with_extension("tri"))?;
        let (vertices, _) = facegen_model_mesh(nif, None).ok_or_else(|| ConversionError::InvalidData(format!("no head in {}", nif.display())))?;
        if vertices.len() != tri.vertex_count() {
            return Err(ConversionError::InvalidData(format!("{} and its tri are different heads", nif.display())));
        }
        Ok(Self { vertices, tri, shapes: parse_egm_basis(&nif.with_extension("egm"))? })
    }

    fn triangles(&self) -> Vec<[usize; 3]> {
        self.tri.triangle_faces().filter(|triangle| triangle.iter().all(|vertex| *vertex < self.vertices.len())).collect()
    }

    fn face(&self, coefficients: &[f32]) -> Result<Vec<V3>, ConversionError> {
        let (count, vertices, basis) = &self.shapes;
        let moves = reconstruct_fnv_face_from_basis(&vec![[0.0; 3]; *vertices], *count, *vertices, basis, coefficients)?;
        Ok(self.vertices.iter().zip(moves).map(|(at, by)| add(*at, by)).collect())
    }
}

/// An eyebrow part, hair-colored strips lying on the face, as texels of the head texture.
pub(super) struct Brow {
    image: Arc<Option<DdsRgbaImage>>,
    /// Texel of the head texture, place on the brow's.
    texels: Vec<(usize, [f32; 2])>,
}

impl Brow {
    /// `part`: the HDPT, `head`: the race head it is worn on.
    pub(super) fn load(part: &Record, head: &SourceHead, roots: &[&Path], inputs: &SharedFaceInputs, interner: &StringInterner) -> Result<Self, ConversionError> {
        let model = field_strings(part, "MODL", interner).next().ok_or_else(|| ConversionError::Missing("model".into()))?;
        let path = source_file(roots, Path::new("Meshes").join(legacy_model_relative(model)));
        let texture = part_texture(part, false, roots, inputs, interner)?;
        Ok(Self::new(&Tri::load(&path.with_extension("tri"))?, head, inputs.image(&texture)))
    }

    fn new(part: &Tri, head: &SourceHead, image: Arc<Option<DdsRgbaImage>>) -> Self {
        let head_faces: Vec<_> = head.tri.uv_faces().map(|(triangle, uvs)| (triangle.map(|corner| head.vertices[corner]), uvs)).collect();
        let places: Vec<[f32; 2]> = part.positions().iter().map(|vertex| nearest_uv(&head_faces, *vertex)).collect();
        let mut texels = Vec::new();
        for (triangle, uvs) in part.uv_faces() {
            for_each_uv_texel(&triangle.map(|corner| places[corner]), &[[0, 1, 2]], FACE_SIZE as usize, FACE_SIZE as usize, |texel, _, l| {
                texels.push((texel, std::array::from_fn(|axis| (0..3).map(|k| l[k] * uvs[k][axis]).sum())));
            });
        }
        // Texels on the edge two strips share are drawn once.
        texels.sort_by_key(|(texel, _)| *texel);
        texels.dedup_by_key(|(texel, _)| *texel);
        Self { image, texels }
    }

    /// Gamebryo draws hair as its texture x 2 x the hair color.
    fn paint(&self, face: &mut [V3], color: [u8; 3]) {
        let Some(image) = self.image.as_ref() else { return };
        for &(texel, uv) in &self.texels {
            let hair = sample(image, uv);
            face[texel] = std::array::from_fn(|c| {
                let drawn = (hair[c] * 2.0 * f32::from(color[c]) / 255.0).min(1.0);
                face[texel][c] + hair[3] * (drawn - face[texel][c])
            });
        }
    }
}

/// The texture's place at the point of `faces` (corners, their places) nearest to `point`.
fn nearest_uv(faces: &[([V3; 3], [[f32; 2]; 3])], point: V3) -> [f32; 2] {
    let mut nearest = (f32::MAX, [0.0; 2]);
    for (corners, uvs) in faces {
        let weights = closest_on_triangle(point, *corners);
        let gap = distance_squared(point, std::array::from_fn(|axis| (0..3).map(|k| weights[k] * corners[k][axis]).sum()));
        if gap < nearest.0 {
            nearest = (gap, std::array::from_fn(|axis| (0..3).map(|k| weights[k] * uvs[k][axis]).sum()));
        }
    }
    nearest.1
}

/// The texture's place where the ray from `centre`, or from the axis under it, out to `point` leaves `faces`. FO4's skull stands around the coarser one
/// of FNV, where all the points outside an edge are nearest to that edge and smear its color.
fn outward_uv(faces: &[([V3; 3], [[f32; 2]; 3])], centre: V3, point: V3) -> [f32; 2] {
    let from = [centre[0], centre[1], centre[2].min(point[2])];
    let way = std::array::from_fn(|axis| point[axis] - from[axis]);
    let crossed = faces.iter().filter_map(|face| Some((legacy_parts::ray_hit(face.0, from, way)?, face)));
    crossed.max_by(|a, b| a.0.total_cmp(&b.0)).map_or_else(
        || nearest_uv(faces, point),
        |(reach, face)| nearest_uv(std::slice::from_ref(face), std::array::from_fn(|axis| from[axis] + reach * way[axis])),
    )
}

/// A texel of an ear drawn on people's head texture, places beside the ear and how much they count: the nearer the more.
type EarTexel = (usize, Vec<([f32; 2], f32)>);

const EAR_BLUR: isize = 4;

/// `faces`: the vertices of FNV's head triangles and their places on its texture.
fn drawn_ears(faces: impl Iterator<Item = ([usize; 3], [[f32; 2]; 3])>, ears: &[usize]) -> Vec<EarTexel> {
    const SIZE: isize = FACE_SIZE as isize;
    let (mut ear, mut skin) = (vec![false; (SIZE * SIZE) as usize], vec![false; (SIZE * SIZE) as usize]);
    for (triangle, uvs) in faces {
        let part = if triangle.iter().any(|vertex| ears.contains(vertex)) { &mut ear } else { &mut skin };
        for_each_uv_texel(&uvs, &[[0, 1, 2]], SIZE as usize, SIZE as usize, |texel, _, _| part[texel] = true);
    }
    let beside = |texel: usize| {
        let at = |[dx, dy]: [isize; 2], step: isize| {
            let place = [texel as isize % SIZE + dx * step, texel as isize / SIZE + dy * step];
            place.iter().all(|at| (0..SIZE).contains(at)).then_some(place)
        };
        let bare = |[x, y]: [isize; 2]| skin[(y * SIZE + x) as usize] && !ear[(y * SIZE + x) as usize];
        let places = [[-1, 0], [1, 0], [0, -1], [0, 1]].into_iter().filter_map(|way| {
            let step = (1..SIZE).find(|step| at(way, *step).is_some_and(bare))?;
            // A little further, clear of the ear's outline.
            Some((at(way, step + EAR_BLUR)?.map(|at| (at as f32 + 0.5) / SIZE as f32), 1.0 / step as f32))
        });
        places.collect::<Vec<_>>()
    };
    (0..ear.len()).filter(|texel| ear[*texel]).map(|texel| (texel, beside(texel))).filter(|(_, places)| !places.is_empty()).collect()
}

/// Paints the skin and hair around the drawn ears over them: FO4's stand elsewhere on a bald head.
fn cover_ears(ears: &[EarTexel], face: &mut [V3]) {
    let covered: Vec<V3> = ears
        .iter()
        .map(|(_, places)| {
            let total: f32 = places.iter().map(|(_, share)| share).sum();
            let around = places.iter().map(|(uv, share)| mean_around(|texel| face[texel], *uv, EAR_BLUR).map(|c| c * share / total));
            around.fold([0.0; 3], add)
        })
        .collect();
    ears.iter().zip(covered).for_each(|((texel, _), color)| face[*texel] = color);
}

/// The texel at `uv`, bilinear and repeating.
fn bilinear<const N: usize>(width: usize, height: usize, uv: [f32; 2], texel: impl Fn(usize) -> [f32; N]) -> [f32; N] {
    let (x, y) = (uv[0].rem_euclid(1.0) * width as f32 - 0.5, uv[1].rem_euclid(1.0) * height as f32 - 0.5);
    let (fx, fy) = (x - x.floor(), y - y.floor());
    let at = |dx: f32, dy: f32| {
        let (x, y) = ((x.floor() + dx).rem_euclid(width as f32) as usize, (y.floor() + dy).rem_euclid(height as f32) as usize);
        texel(y.min(height - 1) * width + x.min(width - 1))
    };
    let corners = [(at(0.0, 0.0), (1.0 - fx) * (1.0 - fy)), (at(1.0, 0.0), fx * (1.0 - fy)), (at(0.0, 1.0), (1.0 - fx) * fy), (at(1.0, 1.0), fx * fy)];
    std::array::from_fn(|c| corners.iter().map(|(texel, weight)| texel[c] * weight).sum())
}

fn sample(image: &DdsRgbaImage, uv: [f32; 2]) -> [f32; 4] {
    bilinear(image.width as usize, image.height as usize, uv, |texel| std::array::from_fn(|c| f32::from(image.rgba[texel * 4 + c]) / 255.0))
}

fn rgb([r, g, b, _]: [f32; 4]) -> V3 {
    [r, g, b]
}

/// The race head's texture under the NPC's own FaceGen detail (`SKIN2000.pso`: base + 2 x detail - 1), 0..1 at [`FACE_SIZE`].
fn source_face(head: &DdsRgbaImage, detail: Option<&DdsRgbaImage>) -> Vec<V3> {
    let size = FACE_SIZE as usize;
    (0..size * size)
        .map(|texel| {
            let uv = [((texel % size) as f32 + 0.5) / size as f32, ((texel / size) as f32 + 0.5) / size as f32];
            let base = sample(head, uv);
            let detail = detail.map(|detail| sample(detail, uv));
            std::array::from_fn(|c| detail.map_or(base[c], |detail| (base[c] + 2.0 * detail[c] - 1.0).clamp(0.0, 1.0)))
        })
        .collect()
}

/// The mean of a [`FACE_SIZE`] image over a box of `2 * reach + 1` texels.
fn mean_around(texel: impl Fn(usize) -> V3, uv: [f32; 2], reach: isize) -> V3 {
    let size = FACE_SIZE as isize;
    let [x, y] = uv.map(|place| (place.rem_euclid(1.0) * size as f32) as isize);
    let mut sum = [0.0; 3];
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let (x, y) = ((x + dx).clamp(0, size - 1), (y + dy).clamp(0, size - 1));
            sum = add(sum, texel((y * size + x) as usize));
        }
    }
    sum.map(|value| value / ((2 * reach + 1) * (2 * reach + 1)) as f32)
}

/// The darkest texel stored under a skin tone. Below it DXT5 rounds red and blue in coarser steps than green, and the tint's square root makes that
/// plain to see: black eyebrows had green spots.
const DARKEST: f32 = 8.0 / 255.0;

/// The engine's skin tint on a face texture, both 0..1 and gamma encoded.
fn soft_light(base: f32, tone: f32) -> f32 {
    if tone <= 0.5 { base * base + 2.0 * tone * base * (1.0 - base) } else { 2.0 * base - base.sqrt() + 2.0 * tone * (base.sqrt() - base) }
}

/// The texel [`soft_light`] turns into `shown`.
fn unlit(shown: f32, tone: f32) -> f32 {
    let shown = shown.clamp(0.0, 1.0);
    let base = if tone <= 0.5 {
        let square = 1.0 - 2.0 * tone;
        if square < 1e-4 { shown } else { ((tone * tone + square * shown).sqrt() - tone) / square }
    } else {
        let square = 2.0 - 2.0 * tone;
        let root = 2.0 * tone - 1.0;
        if square < 1e-4 { shown * shown } else { ((root * root + 4.0 * square * shown).sqrt() - root).powi(2) / (4.0 * square * square) }
    };
    base.clamp(0.0, 1.0)
}

/// The texel stored for `shown` under an NPC's skin tone, if it has one.
fn stored(shown: f32, tone: Option<f32>) -> f32 {
    tone.map_or(shown, |tone| unlit(shown, tone).max(DARKEST))
}

type Neighbours = Vec<Vec<(usize, f32)>>;

/// Each vertex's neighbours over the welded surface and how much they count: the nearer the more.
fn near_neighbours(vertices: &[V3], triangles: &[[usize; 3]]) -> Neighbours {
    let near = |a: usize, b: usize| 1.0 / distance_squared(vertices[a], vertices[b]).sqrt().max(0.05);
    let welded = welded_neighbours(vertices, triangles).into_iter().enumerate();
    welded.map(|(vertex, others)| others.into_iter().map(|other| (other, near(vertex, other))).collect()).collect()
}

/// Pulls the `ears` flat onto the skin around them: hair goes behind ears, not over. With a hole there instead, the hair beside it had no scalp to go by.
fn flatten_ears(vertices: &mut [V3], neighbours: &Neighbours, ears: &[usize]) {
    const SWEEPS: usize = 200;
    for _ in 0..SWEEPS {
        for &ear in ears.iter().filter(|ear| !neighbours[**ear].is_empty()) {
            let (sum, total) = neighbours[ear].iter().fold(([0.0; 3], 0.0), |(sum, total), (other, share)| (add(sum, vertices[*other].map(|at| at * share)), total + share));
            vertices[ear] = sum.map(|at| at / total);
        }
    }
}

/// One FO4 head and what FNV's need on it.
pub(super) struct HeadModel {
    class: RaceClass,
    nif: PathBuf,
    rest: Vec<V3>,
    triangles: Vec<[usize; 3]>,
    table: Table,
    race_head: Arc<SourceHead>,
    eyes: EyeModel,
    uvs: Vec<[f32; 2]>,
    /// The texels the head covers: texel, corners, barycentrics.
    texels: Vec<(usize, [usize; 3], V3)>,
    /// Each vertex's neighbours over the welded surface, the nearer the more.
    neighbours: Neighbours,
    /// The same on FNV's head.
    race_neighbours: Neighbours,
    seam: Vec<bool>,
    /// FO4's young and old face texture, its normal map and its specular map.
    fills: [DdsRgbaImage; 2],
    normal: DdsRgbaImage,
    spec: DdsRgbaImage,
    /// FO4's face part and texture set, which every NPC's own are copies of; and its eyes and lashes.
    vanilla: [Record; 2],
    vanilla_eyes: Vec<Record>,
    rear: RearHead,
    own_rear: OwnRear,
    drawn_ears: Vec<EarTexel>,
}

struct RearHead {
    nif: PathBuf,
    mesh: HeadMesh,
    vanilla: Record,
}

/// What puts the skull's own colors on a rear head. FO4 takes the body's there, pale behind a ghoul's face and without the hair, scars and paint that the
/// original has on a bald head.
struct OwnRear {
    /// The rear head's part of the body's texture spread over a texture of its own.
    uvs: Vec<[f32; 2]>,
    /// Texel, its place on FNV's head texture, how much of that shows and the body's color, normal and shine under it.
    texels: Vec<(usize, [f32; 2], f32, [V3; 3])>,
}

impl OwnRear {
    /// `rear`: the moved rear head and its places on `body`, FO4's textures; `head`: FNV's head in FO4's space.
    fn new((vertices, triangles): &HeadMesh, uvs: &[[f32; 2]], skin: &[f32], body: &[DdsRgbaImage; 3], head: &[([V3; 3], [[f32; 2]; 3])]) -> Self {
        const MARGIN: f32 = 0.02;
        let bound = |pick: fn(f32, f32) -> f32| uvs.iter().copied().reduce(|a, b| [pick(a[0], b[0]), pick(a[1], b[1])]).unwrap_or_default();
        let (low, high) = (bound(f32::min), bound(f32::max));
        let spread = |uv: &[f32; 2]| std::array::from_fn(|axis| MARGIN + (1.0 - 2.0 * MARGIN) * (uv[axis] - low[axis]) / (high[axis] - low[axis]).max(1e-6));
        let own: Vec<[f32; 2]> = uvs.iter().map(spread).collect();
        let edge = |axis: usize, pick: fn(f32, f32) -> f32| vertices.iter().map(|at| at[axis]).reduce(pick).unwrap_or_default();
        let centre = std::array::from_fn(|axis| (edge(axis, f32::min) + edge(axis, f32::max)) / 2.0);
        let mut texels = Vec::new();
        for_each_uv_texel(&own, triangles, REAR_SIZE as usize, REAR_SIZE as usize, |texel, corners, l| texels.push((texel, corners, l)));
        let texels = texels
            .into_par_iter()
            .map(|(texel, corners, l)| {
                let at = std::array::from_fn(|axis| (0..3).map(|k| l[k] * vertices[corners[k]][axis]).sum());
                let place = std::array::from_fn(|axis| (0..3).map(|k| l[k] * uvs[corners[k]][axis]).sum());
                let under = body.each_ref().map(|map| rgb(sample(map, place)));
                (texel, outward_uv(head, centre, at), (0..3).map(|k| l[k] * skin[corners[k]]).sum(), under)
            })
            .collect();
        Self { uvs: own, texels }
    }

    /// The body's color, normal or shine `map` under what `own` gives for a place of FNV's head texture. Around the rear head the mean, which the smaller
    /// mipmaps mix in.
    fn paint(&self, map: usize, own: Option<&dyn Fn([f32; 2]) -> V3>) -> Vec<u8> {
        let colors: Vec<(usize, V3)> = self
            .texels
            .iter()
            .map(|(at, uv, skin, body)| {
                let body = body[map];
                let own = own.map_or(body, |own| own(*uv));
                (*at, std::array::from_fn(|c| skin * own[c] + (1.0 - skin) * body[c]))
            })
            .collect();
        let mean = colors.iter().fold([0.0; 3], |sum, (_, color)| add(sum, *color)).map(|sum| sum / colors.len().max(1) as f32);
        let byte = |value: f32| (value * 255.0).round() as u8;
        let mut rgba = [byte(mean[0]), byte(mean[1]), byte(mean[2]), 255].repeat((REAR_SIZE * REAR_SIZE) as usize);
        for (at, color) in colors {
            rgba[at * 4..][..3].copy_from_slice(&color.map(byte));
        }
        rgba
    }

    /// Puts the rear head's shape under `textures`: diffuse, normal and specular map.
    fn wear(&self, nif: &mut NifFile, shape: usize, textures: [&str; 3]) {
        if let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field_mut("Vertex Data") {
            for (vertex, uv) in vertices.iter_mut().zip(&self.uvs) {
                if let NifValue::Struct(fields) = vertex
                    && let Some(NifValue::Struct(place)) = fields.get_mut("UV")
                {
                    place.insert("u".into(), NifValue::Float(f64::from(uv[0])));
                    place.insert("v".into(), NifValue::Float(f64::from(uv[1])));
                }
            }
        }
        // The material's textures would win over these.
        if let Some(NifValue::Ref(shader)) = nif.blocks[shape].get_field("Shader Property").cloned()
            && let Ok(shader) = usize::try_from(shader)
        {
            nif.blocks[shader].set_field("Name", NifValue::String(String::new()));
        }
        for (slot, texture) in [0, 1, 7].into_iter().zip(textures) {
            set_shape_texture(nif, shape, slot, &format!("textures\\{}", texture.replace('/', "\\")));
        }
    }
}

/// An NPC's face in FNV or FO3.
pub(super) struct Face {
    pub class: RaceClass,
    pub old: bool,
    pub head: Arc<SourceHead>,
    pub coefficients: Vec<f32>,
    /// The race head's texture.
    pub texture: PathBuf,
    /// The NPC's own FaceGen texture over it.
    pub detail: Option<PathBuf>,
    /// Whether the skull shows, a ghoul's or that of a person without hair, and has the original's colors. Hair hides the others', which stay FO4's: these
    /// cost a model and a texture per face.
    pub bare: bool,
    /// Its eyebrow part, which many wear over the ones on the texture, and their color.
    pub brow: Option<(FormKey, Arc<Brow>, [u8; 3])>,
    pub eyes: SourceEyes,
}

/// A face's files under `meshes/` and `textures/`, without what tells them apart. The texture, with a bare skull's rear head, and the expressions are those
/// of the first face with the same skin or shape: every fourth face of FO3 has the skin of another one, every tenth the shape.
pub(super) struct FaceFiles {
    pub own: String,
    pub texture: String,
    pub expressions: String,
}

/// The records a face has.
#[derive(Clone, Copy)]
pub(super) struct FaceKeys {
    pub head: FormKey,
    /// The rear head: its own on a [`Face::bare`] skull, else shared by all people of a sex.
    pub rear: FormKey,
    pub texture_set: FormKey,
    pub eyes: FormKey,
    pub lashes: FormKey,
}

impl Face {
    /// NPCs whose faces have the same identity look alike and share one head.
    pub(super) fn identity(&self, interner: &StringInterner) -> [u8; 32] {
        *blake3::hash(format!("{:?}|{:?}|{:?}", self.skin(interner), self.shape(), self.eyes.texture).as_bytes()).as_bytes()
    }

    /// What the head's texture depends on.
    pub(super) fn skin(&self, interner: &StringInterner) -> [u8; 32] {
        let mut hash = blake3::Hasher::new();
        let brow = self.brow.as_ref().map(|(key, _, color)| (interner.resolve(key.plugin), key.local, color));
        hash.update(format!("{:?}|{}|{}|{}|{brow:?}|", self.class, self.old, self.bare, self.texture.display()).as_bytes());
        if let Some(detail) = self.detail.as_ref().and_then(|path| source_vfs::read(path).ok()) {
            hash.update(&detail);
        }
        *hash.finalize().as_bytes()
    }

    /// What the head's vertices and expressions depend on.
    pub(super) fn shape(&self) -> [u8; 32] {
        let mut hash = blake3::Hasher::new();
        hash.update(format!("{:?}|{:?}|", self.class, self.eyes.models).as_bytes());
        self.head.vertices.iter().flatten().chain(&self.coefficients).for_each(|value| {
            hash.update(&value.to_le_bytes());
        });
        *hash.finalize().as_bytes()
    }
}

impl HeadModel {
    /// `nif`: FO4's base head. `race_head`: FNV's or FO3's of the same sex and kind, young. `read` reads a Fallout4.esm record.
    pub(super) fn load(
        target_extracted: &Path,
        class: RaceClass,
        nif: PathBuf,
        race_head: Arc<SourceHead>,
        read: impl Fn(u32) -> Option<Record>,
    ) -> Result<Self, ConversionError> {
        let bad = |what: &str| ConversionError::InvalidData(format!("{what} for {class:?}"));
        let read = |local| read(local).ok_or_else(|| ConversionError::Missing(format!("Fallout4.esm {local:06X}")));
        let (face_part, texture_set) = vanilla_records(class).ok_or_else(|| bad("no FO4 face part"))?;
        let vanilla = [read(face_part)?, read(texture_set)?];
        let (eyes, lashes, _) = vanilla_eye_parts(class);
        let vanilla_eyes = std::iter::once(eyes).chain(lashes).map(&read).collect::<Result<_, _>>()?;
        let table = Table::parse(Table::for_class(class).ok_or_else(|| bad("no head table"))?)?;
        let model = NifFile::load(nif.clone()).map_err(|error| ConversionError::context(format!("load {}: {error}", nif.display()), error))?;
        let (rest, triangles): HeadMesh = load_fo4_head_mesh(&nif)?;
        let shape = head_shape(&model).ok_or_else(|| bad("no head shape"))?;
        let uvs: Vec<[f32; 2]> = tangent_frames(&model, shape).ok_or_else(|| bad("no texture coordinates"))?.iter().map(|frame| frame.uv).collect();
        let rear = target_extracted.join(class.head_rear_model().ok_or_else(|| bad("no FO4 rear head"))?);
        let rear = RearHead { mesh: load_fo4_head_mesh(&rear)?, nif: rear, vanilla: read(vanilla_rear(class))? };
        let count = rest.len();
        let known = [table.triangles.len(), table.barycentrics.len(), table.moves.len(), table.slide.len(), table.uvs.len(), table.skin.len(), table.shape.len(), uvs.len()];
        if known.iter().any(|rows| *rows != count) || table.rear.len() != rear.mesh.0.len() || table.lids.iter().chain(&table.seam).any(|vertex| *vertex >= count) {
            return Err(bad("not the head the table was made for (a replacer?)"));
        }
        let eyes = EyeModel::load(target_extracted, class, &nif.with_file_name(expressions(class)), &rest, &table.lids)?;
        let mut texels = Vec::new();
        for_each_uv_texel(&uvs, &triangles, FACE_SIZE as usize, FACE_SIZE as usize, |texel, corners, l| texels.push((texel, corners, l)));
        let neighbours = near_neighbours(&rest, &triangles);
        let race_neighbours = near_neighbours(&race_head.vertices, &race_head.triangles());
        let mut seam = vec![false; count];
        table.seam.iter().for_each(|vertex| seam[*vertex] = true);
        let texture = |name: &str, size: u32| {
            let path = target_extracted.join("textures/actors/character").join(name);
            let image = directxtex_native::read_dds_rgba_image(&path).map_err(|error| ConversionError::InvalidData(format!("{}: {error}", path.display())))?;
            if (image.width, image.height) == (size, size) {
                Ok(image)
            } else {
                Err(ConversionError::InvalidData(format!("{} is {}x{}", path.display(), image.width, image.height)))
            }
        };
        let [young, old, body] = match class {
            RaceClass::HumanMale => ["basehumanmale/youngmalehead", "oldhumanmale/oldhumanmalehead", "basehumanmale/basemalebody"],
            RaceClass::HumanFemale => ["basehumanfemale/basefemalehead", "oldhumanfemale/oldhumanfemalehead", "basehumanfemale/femalebody"],
            RaceClass::GhoulMale => ["ghoulmale/ghoulmalehead", "ghoulmale/ghoulmalehead", "ghoulmale/ghoulmalebody"],
            _ => ["ghoulfemale/ghoulfemalehead", "ghoulfemale/ghoulfemalehead", "ghoulfemale/ghoulfemalebody"],
        };
        let rear_nif = NifFile::load(rear.nif.clone()).map_err(|error| ConversionError::context(format!("load {}: {error}", rear.nif.display()), error))?;
        let rear_uvs = head_shape(&rear_nif).and_then(|shape| tangent_frames(&rear_nif, shape)).ok_or_else(|| bad("no rear head texture coordinates"))?;
        let rear_uvs: Vec<[f32; 2]> = rear_uvs.iter().map(|frame| frame.uv).collect();
        if table.rear_skin.len() != rear_uvs.len() {
            return Err(bad("not the rear head the table was made for (a replacer?)"));
        }
        let body = |map: &str| {
            let path = target_extracted.join("textures/actors/character").join(format!("{body}_{map}.dds"));
            directxtex_native::read_dds_rgba_image(&path).map_err(|error| ConversionError::InvalidData(format!("{}: {error}", path.display())))
        };
        let vertices: Vec<V3> = race_head.vertices.iter().map(|at| apply_head_frame(&table.frame, *at)).collect();
        let head: Vec<_> = race_head.tri.uv_faces().map(|(triangle, uvs)| (triangle.map(|vertex| vertices[vertex]), uvs)).collect();
        let moved = rear.mesh.0.iter().zip(&table.rear).map(|(at, by)| add(*at, *by)).collect();
        let own_rear = OwnRear::new(&(moved, rear.mesh.1.clone()), &rear_uvs, &table.rear_skin, &[body("d")?, body("n")?, body("s")?], &head);
        if table.bare_skin.is_none() {
            // The face goes on over this seam: only the neck's is held to FO4's colors.
            let behind = |vertex: usize| rear.mesh.0.iter().any(|at| distance_squared(*at, rest[vertex]) < 0.02 * 0.02);
            (0..count).filter(|vertex| seam[*vertex] && behind(*vertex)).collect::<Vec<_>>().into_iter().for_each(|vertex| seam[vertex] = false);
        }
        let drawn_ears = drawn_ears(race_head.tri.uv_faces(), &table.fnv_ears);
        let fills = [texture(&format!("{young}_d.dds"), FACE_SIZE)?, texture(&format!("{old}_d.dds"), FACE_SIZE)?];
        let (normal, spec) = (texture(&format!("{young}_n.dds"), FACE_SIZE)?, texture(&format!("{young}_s.dds"), SPEC_SIZE)?);
        Ok(Self { class, nif, rest, triangles, table, race_head, eyes, uvs, texels, neighbours, race_neighbours, seam, fills, normal, spec, vanilla, vanilla_eyes, rear, own_rear, drawn_ears })
    }

    pub(super) fn frame(&self) -> HeadFrame {
        self.table.frame
    }

    /// How FO4's head moves onto `face`.
    pub(super) fn moves(&self, face: &Face) -> Result<Vec<V3>, ConversionError> {
        self.shape(&face.head.face(&face.coefficients)?)
    }

    /// The vertices of FO4's head, moved by `moves`, and its rear head, and how they move: FO4's hair follows these.
    pub(super) fn skin_moves(&self, moves: &[V3]) -> Vec<(V3, V3)> {
        self.rest.iter().chain(&self.rear.mesh.0).copied().zip(moves.iter().chain(&self.table.rear).copied()).collect()
    }

    /// The triangles of the head, moved by `moves`, without its ears and of the rear head.
    fn scalp(&self, moves: &[V3]) -> Vec<[V3; 3]> {
        let mut vertices: Vec<V3> = self.skin_moves(moves).into_iter().map(|(at, by)| add(at, by)).collect();
        flatten_ears(&mut vertices, &self.neighbours, &self.table.ears);
        let rear = self.rear.mesh.1.iter().map(|triangle| triangle.map(|corner| corner + self.rest.len()));
        self.triangles.iter().copied().chain(rear).map(|triangle| triangle.map(|corner| vertices[corner])).collect()
    }

    /// Sets hair in `face`'s own FNV/FO3 shape on its FO4 head, moved by `moves`. Fitted to the race's FO4 head instead, it sank into every fourth
    /// person's forehead or temples, which stand up to 0.8 units further out.
    fn hair_fit(&self, face: &Face, moves: &[V3]) -> Result<ScalpFit, ConversionError> {
        let mut source: Vec<V3> = face.head.face(&face.coefficients)?.into_iter().map(|at| apply_head_frame(&self.table.frame, at)).collect();
        flatten_ears(&mut source, &self.race_neighbours, &self.table.fnv_ears);
        let source = face.head.triangles().into_iter().map(|triangle| triangle.map(|vertex| source[vertex])).collect();
        Ok(ScalpFit::new(source, self.scalp(moves)).level_at_the_neck())
    }

    /// How FO4's head moves onto `face`, an FNV/FO3 head's vertices.
    fn shape(&self, face: &[V3]) -> Result<Vec<V3>, ConversionError> {
        let race = &self.race_head.vertices;
        (0..self.rest.len())
            .map(|vertex| {
                let (corners, l) = (self.table.triangles[vertex], self.table.barycentrics[vertex]);
                let own = |corner: usize, axis: usize| Some((face.get(corner)?[axis] - race.get(corner)?[axis]) * self.table.frame[axis][0]);
                let mut moved = self.table.moves[vertex];
                for (corner, weight) in corners.into_iter().zip(l) {
                    for (axis, sum) in moved.iter_mut().enumerate() {
                        *sum += weight * own(corner, axis).ok_or_else(|| ConversionError::InvalidData("not one of FNV's or FO3's heads".into()))?;
                    }
                }
                Ok(std::array::from_fn(|axis| self.table.slide[vertex][axis] + self.table.shape[vertex] * moved[axis]))
            })
            .collect()
    }

    /// Per head vertex, how much brighter than FO4's `shown` skin the NPC's is: measured where the NPC's shows, 1 at the seams, and spread over the rest.
    fn gain(&self, face: &[V3], shown: impl Fn(usize) -> V3 + Copy) -> Vec<V3> {
        const SURE: f32 = 0.9;
        const HOLD: f32 = 20.0;
        const SWEEPS: usize = 400;
        let sure: Vec<bool> = self.table.skin.iter().map(|skin| *skin >= SURE).collect();
        let measured: Vec<V3> = (0..self.rest.len())
            .map(|vertex| {
                if self.seam[vertex] || !sure[vertex] {
                    return [1.0; 3];
                }
                let (theirs, ours) = (mean_around(|texel| face[texel], self.table.uvs[vertex], 16), mean_around(shown, self.uvs[vertex], 16));
                std::array::from_fn(|c| (theirs[c] / ours[c].max(0.02)).clamp(0.2, 5.0))
            })
            .collect();
        let mut gain = measured.clone();
        for _ in 0..SWEEPS {
            for vertex in (0..gain.len()).filter(|vertex| !self.seam[*vertex]) {
                let hold = if sure[vertex] { HOLD } else { 0.0 };
                let (mut sum, mut total) = (measured[vertex].map(|value| value * hold), hold);
                for &(other, weight) in &self.neighbours[vertex] {
                    sum = std::array::from_fn(|c| sum[c] + weight * gain[other][c]);
                    total += weight;
                }
                if total > 0.0 {
                    gain[vertex] = sum.map(|value| value / total);
                }
            }
        }
        gain
    }

    fn skins(&self, bare: bool) -> &[f32] {
        self.table.bare_skin.as_ref().filter(|_| bare).unwrap_or(&self.table.skin)
    }

    /// The NPC's face texture on FO4's layout, as stored: without the skin tone, which the engine puts back. Also that tone, which gives the body the
    /// NPC's neck color; ghouls have none.
    fn paint(&self, face: &[V3], old: bool, bare: bool) -> (Vec<u8>, Option<V3>) {
        let tone = fo4_body_diffuse_mean(self.class).and_then(|body| {
            let neck = (0..self.rest.len()).filter(|v| (-10.0..-7.0).contains(&self.rest[*v][2]) && self.table.skin[*v] > 0.05);
            let (sum, count) = neck.fold(([0.0; 3], 0), |(sum, count), v| (add(sum, mean_around(|texel| face[texel], self.table.uvs[v], 8)), count + 1));
            (count > 0).then(|| soft_light_tint_matching(body, sum.map(|value| f64::from(value) * 255.0 / f64::from(count))))
        });
        let fill = &self.fills[usize::from(old)].rgba;
        let lit: [[f32; 256]; 3] = std::array::from_fn(|c| std::array::from_fn(|value| tone.map_or(value as f32 / 255.0, |tone| soft_light(value as f32 / 255.0, tone[c]))));
        let shown = |texel: usize| std::array::from_fn(|c| lit[c][usize::from(fill[texel * 4 + c])]);
        let gain = self.gain(face, shown);
        let size = FACE_SIZE as usize;
        let mut out = fill.clone();
        let skins = self.skins(bare);
        for &(texel, corners, l) in &self.texels {
            let skin: f32 = (0..3).map(|k| l[k] * skins[corners[k]]).sum();
            let ours: V3 = shown(texel);
            let gained: V3 = std::array::from_fn(|c| (ours[c] * (0..3).map(|k| l[k] * gain[corners[k]][c]).sum::<f32>()).min(1.0));
            let uv = std::array::from_fn(|axis| (0..3).map(|k| l[k] * self.table.uvs[corners[k]][axis]).sum());
            let own = if skin > 0.0 { bilinear(size, size, uv, |texel| face[texel]) } else { [0.0; 3] };
            for c in 0..3 {
                let color = skin * own[c] + (1.0 - skin) * gained[c];
                out[texel * 4 + c] = (stored(color, tone.map(|tone| tone[c])) * 255.0).round() as u8;
            }
        }
        (out, tone)
    }

    fn write_normal(&self, texture: &Path, out: &Path, inputs: &SharedFaceInputs) -> Result<(), ConversionError> {
        let source = normal_map(texture);
        let theirs = directxtex_native::read_dds_rgba_image(&source).map_err(|error| ConversionError::InvalidData(format!("{}: {error}", source.display())))?;
        let mut rgba = self.normal.rgba.clone();
        for &(texel, corners, l) in &self.texels {
            let skin: f32 = (0..3).map(|k| l[k] * self.table.skin[corners[k]]).sum();
            let own = sample(&theirs, std::array::from_fn(|axis| (0..3).map(|k| l[k] * self.table.uvs[corners[k]][axis]).sum()));
            for (value, own) in rgba[texel * 4..][..3].iter_mut().zip(own) {
                *value = (skin * own * 255.0 + (1.0 - skin) * f32::from(*value)).round() as u8;
            }
        }
        write_face_texture(&rgba, FACE_SIZE, "BC5_UNORM", out, inputs)
    }

    /// The shine of the FaceGen heads where the NPC's face shows. FO4's map has the forehead, nose and cheeks of its own face shine up to twice as much, which
    /// on another face looks like swellings.
    fn write_spec(&self, bare: bool, out: &Path, inputs: &SharedFaceInputs) -> Result<(), ConversionError> {
        let mut rgba = self.spec.rgba.clone();
        let skins = self.skins(bare);
        for_each_uv_texel(&self.uvs, &self.triangles, SPEC_SIZE as usize, SPEC_SIZE as usize, |texel, corners, l| {
            let skin: f32 = (0..3).map(|k| l[k] * skins[corners[k]]).sum();
            for (value, own) in rgba[texel * 4..][..2].iter_mut().zip(LEGACY_HEAD_SPEC) {
                *value = (skin * f32::from(own) + (1.0 - skin) * f32::from(*value)).round() as u8;
            }
        });
        write_face_texture(&rgba, SPEC_SIZE, "BC5_UNORM", out, inputs)
    }

    /// Writes the model of `files` with its `_faceBones` twin, their shape named `name`, its expressions, eyes and lashes, and its texture. Gives the
    /// NPC's skin tone and what its hair and beards need.
    pub(super) fn write(
        &self, face: &Face, name: &str, files: &FaceFiles, plugin: &str, out @ (_, mod_path, _): (&[&Path], &Path, &str), inputs: &SharedFaceInputs,
    ) -> Result<(Option<V3>, PartFits), ConversionError> {
        let (data, file) = (&mod_path.join("data"), files.own.as_str());
        let moves = self.moves(face)?;
        let moved: Vec<V3> = self.rest.iter().zip(&moves).map(|(at, by)| add(*at, *by)).collect();
        // The engine morphs the shape named after the head part. It keeps the normals when a lid closes: those of the folded lid turned away and left a dark
        // patch on it.
        let closed = self.eyes.closed(&self.rest, &moved);
        write_twins(&self.nif, &moves, Some(&closed), data, file, inputs, |head, shape| {
            head.blocks[shape].set_field("Name", NifValue::String(name.into()));
        })?;
        let [eyes, lashes] = eye_part_names(name);
        self.eyes.write(&face.eyes, &face.coefficients, &self.table.frame, ([&self.rest, &moved], &self.triangles), [&eyes, &lashes], files, out, inputs)?;
        let texture = inputs.image(&face.texture);
        let texture = texture.as_ref().as_ref().ok_or_else(|| ConversionError::Missing(format!("face texture {}", face.texture.display())))?;
        let detail = face.detail.as_ref().and_then(|path| directxtex_native::read_dds_rgba_image(path).ok());
        let mut skin = source_face(texture, detail.as_ref());
        if let Some((_, brow, color)) = &face.brow {
            brow.paint(&mut skin, *color);
        }
        if face.bare {
            cover_ears(&self.drawn_ears, &mut skin);
        }
        let (rgba, tone) = self.paint(&skin, face.old, face.bare);
        let first = files.texture == files.own;
        if face.bare && first {
            let (rear, own) = (rear_file(file), &self.own_rear);
            let color = |uv| {
                let color: V3 = bilinear(FACE_SIZE as usize, FACE_SIZE as usize, uv, |texel| skin[texel]);
                std::array::from_fn(|c| stored(color[c], tone.map(|tone| tone[c])))
            };
            let rgba = own.paint(0, Some(&color));
            write_face_texture(&rgba, REAR_SIZE, "DXT1", &data.join("Textures").join(format!("{rear}_d.dds")), inputs)?;
            let shared = shared_rear(plugin, self.class);
            let textures = [format!("{rear}_d.dds"), format!("{shared}_n.dds"), format!("{shared}_s.dds")];
            write_twins(&self.rear.nif, &self.table.rear, None, data, &rear, inputs, |nif, shape| own.wear(nif, shape, textures.each_ref().map(String::as_str)))?;
        }
        if first {
            write_face_texture(&rgba, FACE_SIZE, "DXT5", &data.join("Textures").join(format!("{file}_d.dds")), inputs)?;
        }
        Ok((tone, PartFits { hair: self.hair_fit(face, &moves)?, beard: self.beard_fit(&moves) }))
    }

    /// Writes what the faces of this kind share under `data`: the specular map and the rear head, which has a gap behind the ears if it stays FO4's, and
    /// gives that one's part. The `bare` share only the maps of theirs; `texture` is one of their race heads'.
    pub(super) fn write_shared(
        &self, key: FormKey, bare: bool, texture: &Path, data: &Path, plugin: &str, inputs: &SharedFaceInputs, interner: &StringInterner,
    ) -> Result<Option<Record>, ConversionError> {
        self.write_spec(bare, &data.join("Textures").join(spec_file(plugin, self.class, bare)), inputs)?;
        let file = shared_rear(plugin, self.class);
        if !bare {
            write_moved(&self.rear.nif, &self.table.rear, None, data, &file, inputs)?;
            return Ok(Some(head_part(self.rear.vanilla.clone(), key, &format!("B21_{:?}HeadRear", self.class), &format!("{file}.nif"), interner)));
        }
        let normal = inputs.image(&normal_map(texture));
        let normal = |uv| normal.as_ref().as_ref().map_or([0.5, 0.5, 1.0], |normal| rgb(sample(normal, uv)));
        let shine = |_| [LEGACY_HEAD_SPEC[0], LEGACY_HEAD_SPEC[1], 0].map(|value| f32::from(value) / 255.0);
        // The faces of people keep the normals of FO4's scalp.
        let normal = self.table.bare_skin.is_none().then_some(&normal as &dyn Fn([f32; 2]) -> V3);
        for (map, name, own) in [(1, "n", normal), (2, "s", Some(&shine as _))] {
            let rgba = self.own_rear.paint(map, own);
            write_face_texture(&rgba, REAR_SIZE, "BC5_UNORM", &data.join("Textures").join(format!("{file}_{name}.dds")), inputs)?;
        }
        Ok(None)
    }

    /// The head parts and the texture set of [`Self::write`]'s files. `normal`: the face's normal map under `textures/`, FO4's when it has none.
    pub(super) fn records(
        &self, name: &str, keys: &FaceKeys, files: &FaceFiles, bare: bool, plugin: &str, normal: Option<&str>, interner: &StringInterner,
    ) -> Vec<Record> {
        let file = files.own.as_str();
        let [vanilla_part, vanilla_textures] = self.vanilla.clone();
        let mut head = head_part(vanilla_part, keys.head, name, &format!("{file}.nif"), interner);
        anim_tri::add_tri_part(&mut head, &format!("{}.tri", files.expressions), interner);
        let maps = [Some(format!("{}_d.dds", files.texture)), normal.map(str::to_string), Some(spec_file(plugin, self.class, bare))];
        let textures = texture_set(self.class, vanilla_textures, keys.texture_set, &format!("{name}Skin"), maps, interner);
        let [eyes, lashes] = eye_part_names(name);
        let eyes = self.eyes.records(&self.vanilla_eyes, [keys.eyes, keys.lashes], [&eyes, &lashes], file, interner);
        let rear = bare.then(|| {
            let mut rear = head_part(self.rear.vanilla.clone(), keys.rear, &format!("{name}Rear"), &format!("{}.nif", rear_file(&files.texture)), interner);
            const BODY_TEXTURE: u64 = 0x20;
            let flags = uint(&rear, "DATA").unwrap_or(0) & !BODY_TEXTURE;
            set_field(&mut rear, *b"DATA", FieldValue::Uint(flags));
            rear
        });
        [head, textures].into_iter().chain(eyes).chain(rear).collect()
    }

    fn beard_fit(&self, moves: &[V3]) -> BeardFit {
        let head: Vec<V3> = self.rest.iter().zip(moves).map(|(at, by)| add(*at, *by)).collect();
        let bare = |triangle: &&[usize; 3]| triangle.iter().any(|vertex| self.table.skin[*vertex] > 0.0);
        let tri = self.nif.with_file_name(expressions(self.class));
        BeardFit {
            surface: HeadSurface::new(&head, self.triangles.iter().filter(bare).copied()),
            back: head.iter().zip(moves).map(|(at, by)| (*at, by.map(|value| -value))).collect(),
            tri,
        }
    }
}

/// FO4's expressions of `class`'s head.
fn expressions(class: RaceClass) -> &'static str {
    match class {
        RaceClass::HumanMale => "basemalehead.tri",
        RaceClass::GhoulMale => "humanoidhead.tri",
        _ => "basefemalehead.tri",
    }
}

fn eye_part_names(head: &str) -> [String; 2] {
    ["Eyes", "Lashes"].map(|part| format!("{head}{part}"))
}

fn rear_file(head: &str) -> String {
    format!("{head}Rear")
}

/// The rear head all people of a sex share, and what the ghouls' share, without what tells the files apart.
fn shared_rear(plugin: &str, class: RaceClass) -> String {
    format!("Actors/Character/FaceParts/{plugin}/{class:?}_HeadRear")
}

fn normal_map(texture: &Path) -> PathBuf {
    texture.with_file_name(format!("{}_n.dds", texture.file_stem().and_then(|stem| stem.to_str()).unwrap_or("head")))
}

/// The specular map of all faces of `class`, those with a bare skull apart, under `textures/`.
fn spec_file(plugin: &str, class: RaceClass, bare: bool) -> String {
    format!("Actors/Character/FaceParts/{plugin}/{class:?}{}_s.dds", if bare { "Bare" } else { "" })
}

/// Copies `nif` and its `_faceBones` twin to `data`/meshes/`file`.nif, their shape moved by `moves` and named `name`.
pub(super) fn write_moved(nif: &Path, moves: &[V3], name: Option<&str>, data: &Path, file: &str, inputs: &SharedFaceInputs) -> Result<(), ConversionError> {
    write_twins(nif, moves, None, data, file, inputs, |head, shape| {
        if let Some(name) = name {
            head.blocks[shape].set_field("Name", NifValue::String(name.into()));
        }
    })
}

/// `unfolded`: see [`move_unfolded`].
fn write_twins(
    nif: &Path, moves: &[V3], unfolded: Option<&[Vec<V3>; 2]>, data: &Path, file: &str, inputs: &SharedFaceInputs, edit: impl Fn(&mut NifFile, usize),
) -> Result<(), ConversionError> {
    for twin in ["", "_faceBones"] {
        let from = nif.with_file_name(format!("{}{twin}.nif", nif.file_stem().and_then(|stem| stem.to_str()).unwrap_or("head")));
        let head = inputs.nif(from.clone());
        let mut head = head.as_ref().as_ref().map_err(|error| ConversionError::context(format!("load {}: {error}", from.display()), error.clone()))?.clone();
        let shape = head_shape(&head).ok_or_else(|| ConversionError::InvalidData(format!("no head shape in {}", from.display())))?;
        if nif_core_native::operations::access::vertex_positions(&head.blocks[shape]).is_none_or(|vertices| vertices.len() != moves.len()) {
            return Err(ConversionError::InvalidData(format!("{} is not the head's twin", from.display())));
        }
        move_unfolded(&mut head, shape, moves, unfolded);
        edit(&mut head, shape);
        let out = data.join("Meshes").join(format!("{file}{twin}.nif"));
        let folder = out.parent().ok_or_else(|| ConversionError::InvalidData("no parent folder".into()))?;
        std::fs::create_dir_all(folder).map_err(|error| ConversionError::context(format!("create {}: {error}", folder.display()), error))?;
        head.save(Some(out)).map_err(ConversionError::external)?;
    }
    Ok(())
}

fn head_shape(nif: &NifFile) -> Option<usize> {
    nif.blocks.iter().position(|block| matches!(block.get_field("Vertex Data"), Some(NifValue::Array(_))))
}

/// Writes the normal map of every race head texture the faces have, and says where each is under `textures/`.
pub(super) fn write_normals<'a>(
    models: &HashMap<RaceClass, Result<HeadModel, ConversionError>>,
    faces: impl Iterator<Item = &'a Face>,
    mod_path: &Path,
    plugin: &str,
    inputs: &SharedFaceInputs,
) -> HashMap<(RaceClass, PathBuf), String> {
    let mut textures = Vec::new();
    for face in faces {
        let texture = (face.class, face.texture.clone());
        if !textures.contains(&texture) {
            textures.push(texture);
        }
    }
    textures
        .into_par_iter()
        .enumerate()
        .filter_map(|(index, (class, texture))| {
            let file = format!("Actors/Character/FaceParts/{plugin}/{class:?}{index}_n.dds");
            let written = models.get(&class)?.as_ref().ok()?.write_normal(&texture, &mod_path.join("data/Textures").join(&file), inputs);
            written.map_err(|error| eprintln!("[convert_face] WARN faces keep FO4's normal map: {error}")).ok()?;
            Some(((class, texture), file))
        })
        .collect()
}

fn write_face_texture(rgba: &[u8], size: u32, format: &str, out: &Path, inputs: &SharedFaceInputs) -> Result<(), ConversionError> {
    directxtex_native::rgba8_box_mip_chain(size, size, rgba)
        .and_then(|chain| directxtex_native::encode_dds_from_rgba8_chain(&chain, format, false, None))
        .and_then(|bytes| inputs.write_dds(out, &bytes))
        .map_err(|error| ConversionError::InvalidData(format!("write {}: {error}", out.display())))
}

/// FO4's face part for `class`, and its texture set.
fn vanilla_records(class: RaceClass) -> Option<(u32, u32)> {
    Some(match class {
        RaceClass::HumanMale => (0x01_EEBB, 0x16_F83D),
        RaceClass::HumanFemale => (0x0C_FB3F, 0x04_D0EA),
        RaceClass::GhoulMale => (0x0E_AFBB, 0x19_5A61),
        RaceClass::GhoulFemale => (0x0F_6E5A, 0x0F_6E5C),
        _ => return None,
    })
}

/// FO4's rear head part for `class`; ghoul women have the human one.
fn vanilla_rear(class: RaceClass) -> u32 {
    match class {
        RaceClass::HumanMale => 0x01_F735,
        RaceClass::GhoulMale => 0x05_18FD,
        _ => 0x04_D0E9,
    }
}

pub(super) fn rename(record: &mut Record, key: FormKey, eid: &str, interner: &StringInterner) {
    let eid = interner.intern(eid);
    record.form_key = key;
    record.eid = Some(eid);
    set_field(record, *b"EDID", FieldValue::String(eid));
}

/// FO4's texture set with the NPC's own diffuse, normal and specular map (under `textures/`).
fn texture_set(class: RaceClass, mut vanilla: Record, key: FormKey, eid: &str, [diffuse, normal, specular]: [Option<String>; 3], interner: &StringInterner) -> Record {
    rename(&mut vanilla, key, eid, interner);
    // GhoulRace's sets name a material, which would win over the textures.
    vanilla.fields.retain(|entry| entry.sig.as_str() != "MNAM");
    let ghoul = match class {
        RaceClass::GhoulMale => Some("Actors/Character/GhoulMale/GhoulMaleHead"),
        RaceClass::GhoulFemale => Some("Actors/Character/GhoulFemale/GhoulFemaleHead"),
        _ => None,
    };
    let normal = normal.or(ghoul.map(|ghoul| format!("{ghoul}_n.dds")));
    let slots = [(*b"TX00", diffuse), (*b"TX01", normal), (*b"TX07", specular)];
    let slots = slots.into_iter().filter_map(|(sig, path)| Some((sig, FieldValue::String(interner.intern(&path?.replace('/', "\\"))))));
    let at = vanilla.fields.iter().position(|entry| entry.sig.as_str() == "DNAM").unwrap_or(vanilla.fields.len());
    for (offset, (sig, value)) in slots.enumerate() {
        match vanilla.fields.iter_mut().find(|entry| entry.sig.0 == sig) {
            Some(entry) => entry.value = value,
            None => vanilla.fields.insert(at + offset, FieldEntry { sig: SubrecordSig(sig), value }),
        }
    }
    vanilla
}

/// FO4's face part with the NPC's head model (under `meshes/`), never offered in character creation.
pub(super) fn head_part(mut vanilla: Record, key: FormKey, eid: &str, model: &str, interner: &StringInterner) -> Record {
    const PLAYABLE: u64 = 1;
    rename(&mut vanilla, key, eid, interner);
    vanilla.fields.retain(|entry| !matches!(entry.sig.as_str(), "FULL" | "MODT" | "TNAM"));
    set_field(&mut vanilla, *b"MODL", FieldValue::String(interner.intern(&model.replace('/', "\\"))));
    let flags = uint(&vanilla, "DATA").unwrap_or(0) & !PLAYABLE;
    set_field(&mut vanilla, *b"DATA", FieldValue::Uint(flags));
    vanilla
}

/// Gives the record its own head parts (ghouls name no rear head and get their race's), texture set and skin tone, in place of FO4's and of every
/// tint, preset and face slider, whose textures would cover the face and whose shapes would bend it.
pub(super) fn write_fields(record: &mut Record, class: RaceClass, keys: &FaceKeys, tone: Option<V3>, interner: &StringInterner) {
    if let Some((vanilla, _)) = vanilla_records(class) {
        let fo4 = |local| FieldValue::FormKey(FormKey { plugin: interner.intern("Fallout4.esm"), local });
        let (eyes, lashes, others) = vanilla_eye_parts(class);
        // The lashes come with the eyes, as their extra part.
        let others: Vec<FieldValue> = others.iter().copied().chain(lashes).map(fo4).collect();
        record.fields.retain(|entry| entry.sig.0 != *b"PNAM" || !others.contains(&entry.value));
        for (vanilla, own) in [(vanilla, keys.head), (vanilla_rear(class), keys.rear), (eyes, keys.eyes)] {
            let vanilla = fo4(vanilla);
            record.fields.iter_mut().filter(|entry| entry.sig.0 == *b"PNAM" && entry.value == vanilla).for_each(|entry| entry.value = FieldValue::FormKey(own));
        }
        let rear = FieldEntry { sig: SubrecordSig(*b"PNAM"), value: FieldValue::FormKey(keys.rear) };
        if !record.fields.contains(&rear)
            && let Some(last) = record.fields.iter().rposition(|entry| entry.sig == rear.sig)
        {
            record.fields.insert(last + 1, rear);
        }
    }
    record.fields.retain(|entry| !matches!(entry.sig.as_str(), "FTST" | "TETI" | "TEND" | "MSDK" | "MSDV" | "FMRI" | "FMRS"));
    let at = record.fields.iter().position(|entry| ["QNAM", "MRSV", "FMIN"].contains(&entry.sig.as_str())).unwrap_or(record.fields.len());
    record.fields.insert(at, FieldEntry { sig: SubrecordSig(*b"FTST"), value: FieldValue::FormKey(keys.texture_set) });
    // `BGSCharacterTint::Entries::MakeContiguous` paints HumanRace's default brow on an NPC whose tints do not name it.
    match class {
        RaceClass::HumanMale => add_fo4_tint(record, 1230, 0),
        RaceClass::HumanFemale => add_fo4_tint(record, 1238, 0),
        _ => {}
    }
    if let Some(tone) = tone {
        set_skin_tone(record, tone, class);
    }
}

/// What sets an NPC's hair and beards on its FO4 head.
pub(super) struct PartFits {
    pub(super) hair: ScalpFit,
    pub(super) beard: BeardFit,
}

/// A beard in the NPC's own face shape on its FO4 head: that head's skin under it, and FO4's base head, whose expressions it follows.
pub(super) struct BeardFit {
    surface: HeadSurface,
    /// The NPC's head vertices, and their way back to FO4's base head.
    back: Vec<(V3, V3)>,
    tri: PathBuf,
}

/// How far a beard's vertices, and the middles of its triangles, stay off the skin. FNV/FO3 beards dip under their own heads, and
/// their flat triangles cut into FO4's rounder lips.
const BEARD_CLEARANCE: f32 = 0.04;
const BEARD_SAG_CLEARANCE: f32 = 0.02;
const BEARD_SAG_PASSES: usize = 8;

impl BeardFit {
    /// A beard shape lifted clear of the skin. Seam copies of a vertex move as one.
    pub(super) fn place_shell(&self, (vertices, triangles): &Shell) -> Vec<V3> {
        let mut first = std::collections::HashMap::new();
        let weld: Vec<usize> = vertices.iter().enumerate().map(|(vertex, p)| *first.entry(p.map(f32::to_bits)).or_insert(vertex)).collect();
        let lift = |p: V3, normal: V3, by: f32| std::array::from_fn(|axis| p[axis] + normal[axis] * by);
        let mut placed: Vec<V3> = vertices
            .iter()
            .map(|&p| {
                let (gap, normal) = self.surface.standoff(p);
                lift(p, normal, (BEARD_CLEARANCE - gap).max(0.0))
            })
            .collect();
        let mut dipping: Vec<[usize; 3]> = triangles.iter().copied().filter(|t| t.iter().all(|&i| i < vertices.len())).collect();
        for _ in 0..BEARD_SAG_PASSES {
            let mut lifts = vec![0.0f32; placed.len()];
            dipping.retain(|t| {
                let corners = t.map(|i| placed[i]);
                let longest = (0..3).map(|k| distance_squared(corners[k], corners[(k + 1) % 3])).fold(0.0, f32::max).sqrt();
                // The triangle's interior and edge points a quarter apart; a dip deeper than a quarter of it is a
                // triangle spanning the face, as in `ScalpFit::fit_shells`.
                let deficit = (0..=4)
                    .flat_map(|a| (0..=4 - a).map(move |b| [a, b, 4 - a - b]))
                    .filter(|weights| !weights.contains(&4))
                    .map(|weights| std::array::from_fn(|axis| (0..3).map(|k| corners[k][axis] * weights[k] as f32 / 4.0).sum()))
                    .map(|point| BEARD_SAG_CLEARANCE - self.surface.standoff(point).0)
                    .fold(0.0, f32::max);
                if deficit <= 0.0 || deficit > longest / 4.0 {
                    return false;
                }
                for &i in t {
                    lifts[weld[i]] = lifts[weld[i]].max(deficit);
                }
                true
            });
            if dipping.is_empty() {
                break;
            }
            for vertex in 0..placed.len() {
                let by = lifts[weld[vertex]];
                if by > 0.0 {
                    placed[vertex] = lift(placed[vertex], self.surface.standoff(placed[vertex]).1, by);
                }
            }
        }
        placed
    }

    /// The beard's Tri part, from its first shape as written.
    pub(super) fn add_tri(&self, record: &mut Record, part: &FacePartAsset, tris: &AnimTris, interner: &StringInterner) {
        use nif_core_native::operations::access::{triangle_indices, vertex_positions};
        let Some(shape) = part.shape_ids.first().map(|&shape| &part.nif.blocks[shape]) else { return };
        let triangles: Vec<[i32; 3]> = triangle_indices(shape).unwrap_or_default().iter().map(|t| t.map(|v| v as i32)).collect();
        let positions: Vec<V3> = vertex_positions(shape).unwrap_or_default();
        let on_base_head: Vec<V3> = positions.iter().map(|&at| add(at, nearby(&self.back, at))).collect();
        if let Some(tri) = tris.fo4_head_part(&self.tri, &part.spec.shape_name, (positions, triangles), &on_base_head) {
            anim_tri::add_tri_part(record, &tri, interner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::legacy_parts::FaceModel;
    use conv_legacy_model::ids::SigCode;

    const SIDE: usize = 5;

    /// A flat head, `SIDE` x `SIDE` vertices from z -10 to 10 with the texture over all of it, and FNV's: the same sheet moved by 1 in y.
    /// The rim is the seam and FO4's own; FNV's face shows inside it.
    fn sheet_head(class: RaceClass, fill: [u8; 3]) -> HeadModel {
        let at = |v: usize| [(v % SIDE) as f32 * 5.0 - 10.0, 0.0, (v / SIDE) as f32 * 5.0 - 10.0];
        let rest: Vec<V3> = (0..SIDE * SIDE).map(at).collect();
        let triangles: Vec<[usize; 3]> = (0..SIDE * SIDE)
            .filter(|v| v % SIDE < SIDE - 1 && v / SIDE < SIDE - 1)
            .flat_map(|v| [[v, v + 1, v + SIDE], [v + 1, v + SIDE + 1, v + SIDE]])
            .collect();
        let uvs: Vec<[f32; 2]> = rest.iter().map(|p| [(p[0] + 10.0) / 20.0, (p[2] + 10.0) / 20.0]).collect();
        let rim: Vec<bool> = (0..rest.len()).map(|v| [0, SIDE - 1].contains(&(v % SIDE)) || [0, SIDE - 1].contains(&(v / SIDE))).collect();
        let inside: Vec<f32> = rim.iter().map(|rim| if *rim { 0.0 } else { 1.0 }).collect();
        let race: Vec<V3> = rest.iter().map(|p| add(*p, [0.0, 1.0, 0.0])).collect();
        let tri_faces = triangles.iter().map(|t| t.map(|v| v as i32)).collect();
        let mut texels = Vec::new();
        for_each_uv_texel(&uvs, &triangles, FACE_SIZE as usize, FACE_SIZE as usize, |texel, corners, l| texels.push((texel, corners, l)));
        let image = |rgb: [u8; 3]| DdsRgbaImage { width: FACE_SIZE, height: FACE_SIZE, rgba: [rgb[0], rgb[1], rgb[2], 255].repeat((FACE_SIZE * FACE_SIZE) as usize), dxgi_format: 28 };
        let record = |sig: &str| Record::new(SigCode::from_str(sig).unwrap(), FormKey { plugin: StringInterner::new().intern("Fallout4.esm"), local: 1 });
        HeadModel {
            class,
            nif: PathBuf::new(),
            table: Table {
                triangles: (0..rest.len()).map(|v| [v; 3]).collect(),
                barycentrics: vec![[1.0, 0.0, 0.0]; rest.len()],
                slide: vec![[0.0; 3]; rest.len()],
                rear: vec![],
                rear_skin: vec![],
                moves: vec![[0.0, 1.0, 0.0]; rest.len()],
                uvs: uvs.clone(),
                skin: inside.clone(),
                bare_skin: None,
                shape: inside,
                lids: vec![],
                seam: (0..rest.len()).filter(|v| rim[*v]).collect(),
                ears: vec![],
                fnv_ears: vec![],
                frame: [[2.0, 0.0], [1.0, 0.0], [1.0, 0.0]],
            },
            race_head: Arc::new(SourceHead { vertices: race.clone(), tri: Tri::new(race, tri_faces, vec![]), shapes: (0, rest.len(), vec![]) }),
            eyes: EyeModel::none(),
            neighbours: near_neighbours(&rest, &triangles),
            race_neighbours: vec![],
            rest,
            triangles,
            uvs,
            texels,
            seam: rim,
            fills: [image(fill), image(fill)],
            normal: image([128, 128, 255]),
            spec: DdsRgbaImage { width: SPEC_SIZE, height: SPEC_SIZE, rgba: [90, 200, 0, 255].repeat((SPEC_SIZE * SPEC_SIZE) as usize), dxgi_format: 28 },
            vanilla: [record("HDPT"), record("TXST")],
            vanilla_eyes: vec![record("HDPT")],
            rear: RearHead { nif: PathBuf::new(), mesh: (vec![], vec![]), vanilla: record("HDPT") },
            own_rear: OwnRear { uvs: vec![], texels: vec![] },
            drawn_ears: vec![],
        }
    }

    #[test]
    fn the_head_takes_the_npcs_own_shape_but_not_at_the_seams() {
        let model = sheet_head(RaceClass::GhoulMale, [0; 3]);
        let mut face = model.race_head.vertices.clone();
        let (middle, corner) = (SIDE * SIDE / 2, 0);
        face[middle] = add(face[middle], [0.5, 0.25, 0.0]);
        face[corner] = add(face[corner], [3.0, 3.0, 3.0]);
        let moves = model.shape(&face).unwrap();
        assert_eq!(moves[middle], [1.0, 1.25, 0.0], "FNV's race head, and the NPC's own shape in FO4's scale");
        assert_eq!(moves[middle + 1], [0.0, 1.0, 0.0]);
        assert_eq!(moves[corner], [0.0; 3]);
        assert!(model.shape(&face[..3]).is_err(), "another head's vertices");
    }

    #[test]
    fn the_texture_shows_the_npcs_face_under_its_skin_tone_and_fades_to_fo4s_at_the_seam() {
        let model = sheet_head(RaceClass::HumanMale, [150, 110, 90]);
        // The neck, z -10..-7, takes some of the face so that the body can be matched to it.
        let mut model = HeadModel { table: Table { skin: model.table.skin.iter().map(|skin| skin.max(0.1)).collect(), ..model.table }, ..model };
        let color = [0.45, 0.32, 0.26];
        let face = vec![color; (FACE_SIZE * FACE_SIZE) as usize];
        let (rgba, tone) = model.paint(&face, false, false);
        let tone = tone.expect("people have a skin tone");
        let half = (FACE_SIZE / 2) as usize;
        let shown = |texel: usize| -> V3 { std::array::from_fn(|c| soft_light(f32::from(rgba[texel * 4 + c]) / 255.0, tone[c])) };
        let middle = shown(half * FACE_SIZE as usize + half);
        assert!((0..3).all(|c| (middle[c] - color[c]).abs() < 0.01), "{middle:?}");
        let body = fo4_body_diffuse_mean(RaceClass::HumanMale).unwrap();
        assert!((0..3).all(|c| (soft_light(body[c] as f32 / 255.0, tone[c]) - color[c]).abs() < 0.01), "the body's skin is the neck's: {tone:?}");
        let size = FACE_SIZE as usize;
        let spot = |texel: usize| [texel % size, texel / size].iter().all(|at| at.abs_diff(half) < 40);
        let (rgba, _) = model.paint(&(0..face.len()).map(|texel| if spot(texel) { [0.0; 3] } else { color }).collect::<Vec<_>>(), false, false);
        assert_eq!(&rgba[(half * size + half) * 4..][..3], [8; 3], "black hair on the skin takes no color");
        model.table.bare_skin = Some(vec![1.0; model.rest.len()]);
        let (bald, _) = model.paint(&vec![[0.0; 3]; face.len()], false, true);
        assert_eq!(bald[..3], [8; 3], "a scalp without hair is the original's up to the seam");

        model.class = RaceClass::GhoulMale;
        model.table.skin.iter_mut().zip(&model.seam).filter(|(_, seam)| **seam).for_each(|(skin, _)| *skin = 0.0);
        let (rgba, tone) = model.paint(&face, false, false);
        assert_eq!(tone, None);
        assert!((0..3).all(|c| rgba[c].abs_diff([150, 110, 90][c]) <= 2), "FO4's own at the seam: {:?}", &rgba[..3]);
        assert_eq!(rgba[3], 255);
    }

    #[test]
    fn the_shine_is_the_facegen_heads_where_the_npcs_face_shows() {
        let (model, out) = (sheet_head(RaceClass::HumanMale, [0; 3]), tempfile::tempdir().unwrap());
        let file = out.path().join("s.dds");
        model.write_spec(false, &file, &SharedFaceInputs::default()).unwrap();
        let spec = directxtex_native::read_dds_rgba_image(&file).unwrap();
        assert_eq!((spec.width, spec.height), (SPEC_SIZE, SPEC_SIZE));
        let at = |x: usize, y: usize| [0, 1].map(|c| spec.rgba[(y * SPEC_SIZE as usize + x) * 4 + c]);
        let near = |a: [u8; 2], b: [u8; 2]| a[0].abs_diff(b[0]) <= 3 && a[1].abs_diff(b[1]) <= 3;
        assert!(near(at(256, 256), [LEGACY_HEAD_SPEC[0], LEGACY_HEAD_SPEC[1]]) && near(at(0, 0), [90, 200]), "{:?} {:?}", at(256, 256), at(0, 0));
    }

    #[test]
    fn stored_texels_come_back_through_the_engines_skin_tint() {
        for tone in [0.0, 0.2, 0.5, 0.7, 1.0] {
            for base in [0.05, 0.3, 0.6, 0.95] {
                let back = unlit(soft_light(base, tone), tone);
                assert!((back - base).abs() < 1e-3, "{base} under {tone}: {back}");
            }
        }
    }

    #[test]
    fn eyebrows_are_painted_where_they_lie_on_the_head() {
        let head = {
            let corners = vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 0.0, 10.0], [10.0, 0.0, 10.0]];
            // The tri holds another face, a unit further back.
            let behind = corners.iter().map(|corner| add(*corner, [0.0, -1.0, 0.0])).collect();
            let tri = Tri::new(behind, vec![[0, 1, 2], [1, 3, 2]], vec![]).with_uvs(vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]]);
            SourceHead { vertices: corners, tri: Tri::parse(&tri.to_bytes()).unwrap(), shapes: (0, 4, vec![]) }
        };
        let part = Tri::new(vec![[2.0, 0.1, 2.0], [4.0, 0.1, 2.0], [2.0, 0.1, 4.0]], vec![[0, 1, 2]], vec![]).with_uvs(vec![[0.5, 0.5]; 3]);
        let image = DdsRgbaImage { width: 2, height: 2, rgba: [100, 100, 100, 255].repeat(4), dxgi_format: 28 };
        let brow = Brow::new(&part, &head, Arc::new(Some(image)));
        let mut face = vec![[1.0; 3]; (FACE_SIZE * FACE_SIZE) as usize];
        brow.paint(&mut face, [255, 128, 0]);
        let at = |x: f32, z: f32| face[(z / 10.0 * FACE_SIZE as f32) as usize * FACE_SIZE as usize + (x / 10.0 * FACE_SIZE as f32) as usize];
        let painted = at(2.5, 2.5);
        assert!((painted[0] - 200.0 / 255.0).abs() < 0.01 && (painted[1] - 100.4 / 255.0).abs() < 0.01 && painted[2] < 0.01, "{painted:?}");
        assert_eq!((at(1.5, 2.5), at(5.0, 5.0)), ([1.0; 3], [1.0; 3]));
    }

    #[test]
    fn the_ears_drawn_on_a_bald_head_give_way_to_what_is_around_them() {
        let head = sheet_head(RaceClass::HumanMale, [0; 3]);
        let size = FACE_SIZE as usize;
        let ears = drawn_ears(head.triangles.iter().map(|triangle| (*triangle, triangle.map(|vertex| head.uvs[vertex]))), &[SIDE * (SIDE / 2) + SIDE / 2]);
        let mut face: Vec<V3> = (0..size * size).map(|texel| if texel % size < size / 2 { [1.0, 0.0, 0.0] } else { [0.0, 0.0, 1.0] }).collect();
        ears.iter().for_each(|(texel, _)| face[*texel] = [0.0, 1.0, 0.0]);
        let (before, middle) = (face.clone(), size / 2 * size + size / 2);
        assert_eq!(face[middle], [0.0, 1.0, 0.0]);
        cover_ears(&ears, &mut face);
        assert!(face.iter().all(|color| color[1] < 0.2));
        let [left, right] = [middle - size / 16, middle + size / 16].map(|texel| face[texel]);
        assert!(left[0] > left[2] && right[2] > right[0], "{left:?} {right:?}");
        assert!(before.iter().zip(&face).all(|(old, new)| old[1] == 1.0 || old == new), "only the ear changes");
    }

    #[test]
    fn a_rounder_skull_takes_the_colors_under_it() {
        let side = |x: f32| ([[0.0, 5.0, -5.0], [5.0 * x, 0.0, -5.0], [0.0, 5.0, 5.0]], [[0.0, 0.0], [x, 0.0], [0.0, 0.0]]);
        let edge = [side(1.0), side(-1.0)];
        assert_eq!(nearest_uv(&edge, [0.5, 6.0, 0.0])[0], 0.0, "all round the edge is nearest to it");
        for x in [-0.5f32, 0.5, 1.0] {
            let u = outward_uv(&edge, [0.0, 0.0, 2.0], [x, 6.0, 0.0])[0];
            assert!((u - x / (6.0 + x.abs())).abs() < 1e-3, "{x}: {u}");
        }
    }

    #[test]
    fn faces_are_shared_only_when_they_look_alike() {
        let interner = StringInterner::new();
        let head = sheet_head(RaceClass::GhoulMale, [0; 3]).race_head;
        let brow = Arc::new(Brow { image: Arc::new(None), texels: vec![] });
        let key = FormKey { plugin: interner.intern("FalloutNV.esm"), local: 0xB5BEA };
        let eyes = |texture: &str| SourceEyes { models: vec![], texture: Some(texture.into()), facegen_origin: None };
        let face = |weight: f32, color: [u8; 3]| Face {
            class: RaceClass::HumanMale,
            old: false,
            head: head.clone(),
            coefficients: vec![0.0, weight],
            texture: "headhuman.dds".into(),
            detail: None,
            bare: false,
            brow: Some((key, brow.clone(), color)),
            eyes: eyes("eyebrown.dds"),
        };
        assert!(face(0.5, [1, 2, 3]).skin(&interner) == face(0.6, [1, 2, 3]).skin(&interner) && face(0.5, [1, 2, 3]).shape() == face(0.5, [9, 2, 3]).shape());
        let identity = face(0.5, [1, 2, 3]).identity(&interner);
        assert_eq!(identity, face(0.5, [1, 2, 3]).identity(&interner));
        assert_ne!(identity, face(0.6, [1, 2, 3]).identity(&interner));
        assert_ne!(identity, face(0.5, [9, 2, 3]).identity(&interner));
        assert_ne!(identity, Face { eyes: eyes("eyegreen.dds"), ..face(0.5, [1, 2, 3]) }.identity(&interner));
    }

    #[test]
    fn records_are_fo4s_with_the_npcs_files() {
        let interner = StringInterner::new();
        let fo4 = |local| FormKey { plugin: interner.intern("Fallout4.esm"), local };
        let own = |local| FormKey { plugin: interner.intern("FNV.esm"), local };
        let text = |text: &str| FieldValue::String(interner.intern(text));
        let with = |sig: &str, key, fields: Vec<(&str, FieldValue)>| {
            let mut record = Record::new(SigCode::from_str(sig).unwrap(), key);
            record.fields.extend(fields.into_iter().map(|(sig, value)| FieldEntry { sig: SubrecordSig::from_str(sig).unwrap(), value }));
            record
        };
        let part = with("HDPT", fo4(0x0E_AFBB), vec![
            ("EDID", text("MaleHeadGhoul")),
            ("FULL", text("Ghoul")),
            ("MODL", text("vanilla.nif")),
            ("DATA", FieldValue::Uint(0b11)),
            ("HNAM", FieldValue::FormKey(fo4(7))),
            ("TNAM", FieldValue::FormKey(fo4(0x19_5A61))),
        ]);
        let textures = with("TXST", fo4(0x19_5A61), vec![("EDID", text("SkinHeadGhoulMale")), ("DNAM", FieldValue::Uint(2)), ("MNAM", text("ghoul.bgsm"))]);
        let eyes = with("HDPT", fo4(0x17_A5EA), vec![("EDID", text("Eyes")), ("MODL", text("eyes.nif")), ("DATA", FieldValue::Uint(0b11)), ("PNAM", FieldValue::Uint(2)), ("HNAM", FieldValue::FormKey(fo4(8))), ("TNAM", FieldValue::FormKey(fo4(9)))]);
        let lashes = with("HDPT", fo4(0x04_D0EC), vec![("EDID", text("Lashes")), ("MODL", text("lashes.nif")), ("DATA", FieldValue::Uint(0b1000)), ("PNAM", FieldValue::Uint(0)), ("NAM0", FieldValue::Uint(1)), ("NAM1", text("lashes.tri"))]);
        let model = HeadModel { vanilla: [part, textures], vanilla_eyes: vec![eyes, lashes], ..sheet_head(RaceClass::GhoulMale, [0; 3]) };
        let keys = FaceKeys { head: own(0x900), rear: own(0xA15), texture_set: own(0x901), eyes: own(0x902), lashes: own(0x903) };
        let file = |npc: &str| format!("Actors/Character/FaceParts/FNV.esm/{npc}_Head");
        let files = FaceFiles { own: file("00000A11"), texture: file("00000A05"), expressions: file("00000A06") };
        let records = model.records("RaulFaceHead", &keys, &files, false, "FNV.esm", None, &interner);
        let [part, textures, lashes, eyes] = <[Record; 4]>::try_from(records).unwrap();
        let list = |record: &Record| record.fields.iter().map(|entry| (entry.sig.as_str().to_string(), entry.value.clone())).collect::<Vec<_>>();
        let path = |path: &str| text(&format!(r"Actors\Character\{path}"));
        assert_eq!([&part, &textures, &lashes, &eyes].map(|record| record.form_key), [keys.head, keys.texture_set, keys.lashes, keys.eyes]);
        assert_eq!(list(&part), [
            ("EDID".into(), text("RaulFaceHead")),
            ("MODL".into(), path(r"FaceParts\FNV.esm\00000A11_Head.nif")),
            ("DATA".into(), FieldValue::Uint(0b10)),
            ("HNAM".into(), FieldValue::FormKey(fo4(7))),
            ("NAM0".into(), FieldValue::Uint(1)),
            ("NAM1".into(), path(r"FaceParts\FNV.esm\00000A06_Head.tri")),
        ]);
        assert_eq!(list(&eyes), [
            ("EDID".into(), text("RaulFaceHeadEyes")),
            ("MODL".into(), path(r"FaceParts\FNV.esm\00000A11_HeadEyes.nif")),
            ("DATA".into(), FieldValue::Uint(0b10)),
            ("PNAM".into(), FieldValue::Uint(2)),
            ("HNAM".into(), FieldValue::FormKey(keys.lashes)),
        ]);
        assert_eq!(list(&lashes)[4..], [("NAM0".into(), FieldValue::Uint(1)), ("NAM1".into(), path(r"FaceParts\FNV.esm\00000A11_HeadLashes.tri"))]);
        assert_eq!(list(&textures), [
            ("EDID".into(), text("RaulFaceHeadSkin")),
            ("TX00".into(), path(r"FaceParts\FNV.esm\00000A05_Head_d.dds")),
            ("TX01".into(), path(r"GhoulMale\GhoulMaleHead_n.dds")),
            ("TX07".into(), path(r"FaceParts\FNV.esm\GhoulMale_s.dds")),
            ("DNAM".into(), FieldValue::Uint(2)),
        ]);

        let mut npc = with("NPC_", own(0xA11), vec![
            ("PNAM", FieldValue::FormKey(fo4(0x0E_AFBB))),
            ("PNAM", FieldValue::FormKey(fo4(5))),
            ("PNAM", FieldValue::FormKey(fo4(0x05_18FD))),
            ("PNAM", FieldValue::FormKey(fo4(0x17_A5EA))),
            ("FTST", FieldValue::FormKey(fo4(6))),
            ("TETI", FieldValue::Uint(1)),
            ("TEND", FieldValue::Uint(1)),
            ("FMRI", FieldValue::Uint(1)),
            ("FMIN", FieldValue::Bytes(smallvec::SmallVec::new())),
        ]);
        let mut man = with("NPC_", own(0xA12), [0x01_EEBB, 0x01_F735, 0x14_108D, 0x04_23AF, 0x08_44A7, 0x11_CCBD].map(|part| ("PNAM", FieldValue::FormKey(fo4(part)))).to_vec());
        let mut bare = npc.clone();
        bare.fields.retain(|entry| entry.value != FieldValue::FormKey(fo4(0x05_18FD)));
        write_fields(&mut npc, RaceClass::GhoulMale, &keys, None, &interner);
        let named = |sig: &str, key| (sig.to_string(), FieldValue::FormKey(key));
        assert_eq!(list(&npc)[..5], [named("PNAM", keys.head), named("PNAM", fo4(5)), named("PNAM", keys.rear), named("PNAM", keys.eyes), named("FTST", keys.texture_set)]);
        assert_eq!(list(&npc)[5..].iter().map(|(sig, _)| sig.as_str()).collect::<Vec<_>>(), ["FMIN"], "no tints or face sliders");
        write_fields(&mut bare, RaceClass::GhoulMale, &keys, None, &interner);
        let parts = |record: &Record| {
            let mut parts: Vec<u32> = record.fields.iter().filter(|entry| entry.sig.as_str() == "PNAM").filter_map(|entry| if let FieldValue::FormKey(key) = entry.value { Some(key.local) } else { None }).collect();
            parts.sort_unstable();
            parts
        };
        assert_eq!(parts(&bare), parts(&npc), "one that leaves the rear head to its race");

        write_fields(&mut man, RaceClass::HumanMale, &keys, None, &interner);
        assert_eq!(parts(&man), [keys.head, keys.eyes, keys.rear].map(|key| key.local), "FO4's lashes and eye shadow go with its eyes");
        let bytes = |sig: &str| list(&man).into_iter().filter(|(own, _)| own == sig).map(|(_, value)| value).collect::<Vec<_>>();
        assert_eq!(bytes("TETI"), [FieldValue::Bytes(smallvec::smallvec![2, 0, 0xCE, 4])], "the race's default brow, by its index");
        assert_eq!(bytes("TEND"), [FieldValue::Bytes(smallvec::smallvec![0])], "is not painted");
    }

    #[test]
    fn beards_are_lifted_clear_of_the_head_they_sit_on() {
        let model = sheet_head(RaceClass::GhoulMale, [0; 3]);
        // Outward is away from the middle, so the sheet needs a point behind it.
        let mut head = model.rest.clone();
        head.push([0.0, -20.0, 0.0]);
        let beard = BeardFit { surface: HeadSurface::new(&head, model.triangles.iter().copied()), back: vec![], tri: PathBuf::new() };
        let shell = (vec![[-2.0, -0.3, 0.0], [2.0, -0.3, 0.0], [0.0, 0.5, 2.0]], vec![[0, 1, 2]]);
        let placed = beard.place_shell(&shell);
        assert!(placed.iter().all(|p| p[1] >= BEARD_CLEARANCE - 1e-4), "{placed:?}");
        assert_eq!(placed[2], shell.0[2], "already clear");
    }

    #[test]
    fn the_rear_head_goes_along_where_the_face_meets_it() {
        let mut model = sheet_head(RaceClass::HumanMale, [0; 3]);
        assert!(model.seam[0]);
        model.table.slide[0] = [0.0, 0.0, -1.0];
        model.rear.mesh = (vec![model.rest[0]; 3], vec![[0, 1, 2]]);
        model.table.rear = vec![[0.0, 0.0, -1.0]; 3];
        let moves = model.shape(&model.race_head.vertices).unwrap();
        let skin = model.skin_moves(&moves);
        assert_eq!(skin[0], *skin.last().unwrap());
        let edge = add(model.rest[0], [0.0, 0.0, -1.0]);
        let scalp = model.scalp(&moves);
        assert_eq!(*scalp.last().unwrap(), [edge; 3]);
        let ear = SIDE + 1;
        assert!(scalp.iter().flatten().any(|at| at[1] == 1.0), "the middle has moved out");
        model.table.ears = vec![ear];
        model.table.shape.iter_mut().enumerate().for_each(|(vertex, shape)| *shape = f32::from(vertex == ear));
        let scalp = model.scalp(&model.shape(&model.race_head.vertices).unwrap());
        assert!(scalp.iter().flatten().all(|at| at[1] == 0.0), "hair does not lie on an ear");
    }

    #[test]
    fn the_shipped_tables_lie_on_fnvs_head() {
        for class in [RaceClass::HumanMale, RaceClass::HumanFemale, RaceClass::GhoulMale, RaceClass::GhoulFemale] {
            let table = Table::parse(Table::for_class(class).unwrap()).unwrap();
            let count = table.moves.len();
            assert!([table.triangles.len(), table.barycentrics.len(), table.uvs.len(), table.skin.len(), table.shape.len(), table.slide.len()].iter().all(|rows| *rows == count), "{class:?}");
            assert!(table.triangles.iter().flatten().chain(&table.fnv_ears).all(|corner| *corner < 1211), "{class:?}");
            assert!(!table.ears.is_empty() && table.fnv_ears.is_empty() == table.bare_skin.is_none() && table.ears.iter().all(|vertex| *vertex < count), "{class:?}");
            assert!(table.barycentrics.iter().all(|l| (l.iter().sum::<f32>() - 1.0).abs() < 1e-3 && l.iter().all(|l| *l > -1e-3)), "{class:?}");
            assert!(table.seam.iter().all(|vertex| table.shape[*vertex] == 0.0) && !table.lids.is_empty(), "{class:?}");
        }
    }

    /// With the games' files at hand: FO4's head, the eyes and a beard in the race's own shape.
    #[test]
    fn a_race_head_and_its_beard_ride_fo4s_head() {
        use nif_core_native::operations::access::vertex_positions;
        let root = std::env::var_os("B21_EXTRACTED").map(PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted"));
        let (fnv, fo4) = (root.join("fnv"), root.join("fo4"));
        let nif = fo4.join("meshes/actors/character/characterassets/basemalehead.nif");
        let fnv_head = fnv.join("meshes/characters/head/headhuman.nif");
        if !fnv.join("meshes/characters/hair/beardfull.nif").is_file() || !nif.is_file() {
            return;
        }
        let interner = StringInterner::new();
        let record = |sig: &str, local| Record::new(SigCode::from_str(sig).unwrap(), FormKey { plugin: interner.intern("Fallout4.esm"), local });
        let head = Arc::new(SourceHead::load(&fnv_head).unwrap());
        let class = RaceClass::HumanMale;
        let model = HeadModel::load(&fo4, class, nif, head.clone(), |local| Some(record("HDPT", local))).unwrap();
        let (out, inputs) = (tempfile::tempdir().unwrap(), SharedFaceInputs::default());
        let face = Face {
            class,
            old: false,
            head: head.clone(),
            coefficients: vec![0.0; 80],
            texture: fnv.join("textures/characters/male/headhuman.dds"),
            detail: None,
            bare: false,
            brow: None,
            eyes: SourceEyes {
                models: [(6, "eyelefthuman"), (7, "eyerighthuman")].map(|(index, eye)| FaceModel { index, model: format!("characters/head/{eye}.nif"), icon: None }).to_vec(),
                texture: Some("characters/eyes/eyebrown.dds".into()),
                facegen_origin: None,
            },
        };
        let under_the_jaw = |[x, y, z]: V3| x.abs() < 0.12 && (1.5..3.3).contains(&y) && (-7.1..-5.9).contains(&z);
        let throat: Vec<f32> = model.rest.iter().zip(model.moves(&face).unwrap()).filter(|(at, _)| under_the_jaw(**at)).map(|(_, by)| by[1]).collect();
        assert!(!throat.is_empty() && throat.iter().all(|out| *out < 0.7), "the throat swells out in front of FO4's neck: {throat:?}");

        let data = out.path().join("data");
        let [own, texture, expressions] = ["FNV.esm/Test_Head"; 3].map(String::from);
        let files = FaceFiles { own, texture, expressions };
        let (_, PartFits { beard: beard_fit, .. }) = model.write(&face, "TestFaceHead", &files, "FNV.esm", (&[fnv.as_path()], out.path(), "FNV"), &inputs).unwrap();
        for part in ["Eyes", "Lashes"] {
            let written = NifFile::load(data.join(format!("Meshes/FNV.esm/Test_Head{part}.nif"))).unwrap();
            let shape = &written.blocks[head_shape(&written).unwrap()];
            assert!(matches!(shape.get_field("Name"), Some(NifValue::String(name)) if *name == format!("TestFaceHead{part}")));
            assert!(nif_core_native::operations::access::triangle_indices(shape).is_some());
        }
        let blink = Tri::load(&data.join("Meshes/FNV.esm/Test_Head.tri")).unwrap();
        assert_eq!(blink.vertex_count(), Tri::load(&model.nif.with_extension("tri")).unwrap().vertex_count());
        for twin in ["", "_faceBones"] {
            let written = NifFile::load(data.join(format!("Meshes/FNV.esm/Test_Head{twin}.nif"))).unwrap();
            let shape = &written.blocks[head_shape(&written).unwrap()];
            assert!(matches!(shape.get_field("Name"), Some(NifValue::String(name)) if name == "TestFaceHead"));
            assert_eq!(vertex_positions(shape).unwrap().len(), model.rest.len());
        }
        let texture = directxtex_native::read_dds_rgba_image(&data.join("Textures/FNV.esm/Test_Head_d.dds")).unwrap();
        assert_eq!((texture.width, texture.height), (FACE_SIZE, FACE_SIZE));

        let mut beard = record("HDPT", 0x02E379);
        beard.form_key.plugin = interner.intern("FalloutNV.esm");
        beard.fields.push(FieldEntry { sig: SubrecordSig(*b"MODL"), value: FieldValue::String(interner.intern(r"Characters\Hair\BeardFull.NIF")) });
        let reference = super::super::target_beard_spec(&super::super::HairRef::from_key(beard.form_key, &interner), class).unwrap();
        let key = FormKey { plugin: interner.intern("FNV.esm"), local: 0x900 };
        let (asset, mut records) = super::super::legacy_parts::convert_part(
            &beard, "B21_LegacyHeadPart_Test", key, None, class, &reference, Some(&model.frame()), None, Some(&beard_fit), Some(&face.coefficients),
            &[fnv.as_path()], &fo4, out.path(), &interner, &inputs, None, false, None,
        )
        .unwrap();
        beard_fit.add_tri(&mut records[0], &asset, &AnimTris::new(data.clone(), anim_tri::out_dir("FNV.esm")), &interner);
        let positions = vertex_positions(&asset.nif.blocks[asset.shape_ids[0]]).unwrap();
        let under = positions.iter().filter(|&&p| beard_fit.surface.standoff(p).0 < BEARD_CLEARANCE - 1e-3).count();
        assert_eq!(under, 0, "beard vertices under or on the skin");
        let tri = anim_tri::tri_part_filename(&records[0], &interner).expect("a Tri part");
        let tri = Tri::load(&data.join("Meshes").join(tri.replace('\\', "/"))).unwrap();
        assert_eq!(tri.vertex_count(), positions.len());
        let jaw = tri.morphs.iter().find(|(name, _)| name == "JawOpen").expect("JawOpen");
        assert!(jaw.1.iter().any(|by| by.iter().map(|c| c * c).sum::<f32>() > 4.0), "the jaw carries the chin");
    }
}
