//! The eyes of an FNV/FO3 person on FO4's head ([`super::own_heads`]): FNV's or FO3's own eyeballs under their own texture, in the opening the head's lids
//! leave; FO4's lashes along those lids; and FO4's lid motion made to close that opening. FO4's own eyeballs do not fit it: however they are moved
//! and scaled, they stand through the skin round the eye. Its eye shadow and wet line lie on those eyeballs and go with them.

use std::path::{Path, PathBuf};

use conv_core::error::ConversionError;
use conv_legacy_model::record::Record;
use conv_legacy_model::sym::StringInterner;
use nif_core_native::model::{NifFile, NifValue};

use super::anim_tri::{Delta, Tri};
use super::legacy_parts::{self, FaceModel, FaceShape, SharedFaceInputs};
use super::own_heads::{FaceFiles, write_moved};
use super::race_heads::{add, positions};
use super::{HeadFrame, HeadSurface, RaceClass, append_face_part_shape, nif_triangles, sub};

type V3 = [f32; 3];

const FACE_PARTS: &str = "meshes/actors/character/characterassets/faceparts";
/// What the upper lids' closing is called, behind an L or R.
const CLOSING: &str = "UprLidDn";

/// Every head part `class` has for its eyes in FO4: the eyes, the lashes if it has any, and the rest, which FNV's eyeballs do without.
pub(super) fn vanilla_eye_parts(class: RaceClass) -> (u32, Option<u32>, &'static [u32]) {
    match class {
        RaceClass::HumanMale => (0x14_108D, Some(0x04_23AF), &[0x08_44A7, 0x11_CCBD]),
        RaceClass::GhoulMale => (0x17_A5EA, None, &[]),
        RaceClass::HumanFemale => (0x1E_55C4, Some(0x04_D0EC), &[0x0F_159E, 0x14_EC22]),
        _ => (0x17_A5EB, Some(0x04_D0EC), &[0x0F_159E, 0x14_EC22]),
    }
}

/// What an NPC's eyes are made of in its own game.
pub(super) struct SourceEyes {
    pub models: Vec<FaceModel>,
    /// The iris texture of its eye color.
    pub texture: Option<String>,
    /// Where the race's head sits, for models made in body space.
    pub facegen_origin: Option<V3>,
}

/// One eye of FO4's head: the vertices along its lids, from the inner corner to the outer.
struct Lids {
    side: f32,
    upper: Vec<usize>,
    lower: Vec<usize>,
}

impl Lids {
    fn new(head: &[V3], edge: &[usize], side: f32) -> Option<Self> {
        let across = |vertex: usize| head[vertex][0] * side;
        let mut edge: Vec<usize> = edge.iter().copied().filter(|vertex| across(*vertex) > 0.0).collect();
        edge.sort_by(|a, b| across(*a).total_cmp(&across(*b)));
        let (inner, outer) = (*edge.first()?, *edge.last()?);
        let above = |vertex: usize| {
            let along = (across(vertex) - across(inner)) / (across(outer) - across(inner)).max(1e-6);
            head[vertex][2] - head[inner][2] - along * (head[outer][2] - head[inner][2])
        };
        let lid = |upper: f32| edge.iter().copied().filter(|vertex| above(*vertex) * upper >= -1e-4).collect();
        Some(Self { side, upper: lid(1.0), lower: lid(-1.0) })
    }

    /// `value` of the lid edge right above or below `at`, a place on FO4's head.
    fn along(&self, lid: &[usize], head: &[V3], at: V3, value: impl Fn(usize) -> V3) -> V3 {
        let across = |vertex: usize| head[vertex][0] * self.side;
        let x = at[0] * self.side;
        let next = lid.partition_point(|vertex| across(*vertex) < x);
        let (Some(&before), Some(&after)) = (lid.get(next.max(1) - 1), lid.get(next.min(lid.len() - 1))) else { return [0.0; 3] };
        let t = ((x - across(before)) / (across(after) - across(before)).max(1e-6)).clamp(0.0, 1.0);
        let (a, b) = (value(before), value(after));
        std::array::from_fn(|axis| a[axis] + t * (b[axis] - a[axis]))
    }

    /// From the upper lid down to the lower one at `at`.
    fn opening(&self, head: &[V3], shape: &[V3], at: V3) -> V3 {
        let edge = |lid| self.along(lid, head, at, |vertex| shape[vertex]);
        sub(edge(&self.lower), edge(&self.upper))
    }

    fn width(&self, shape: &[V3]) -> f32 {
        let ends = self.upper.first().zip(self.upper.last());
        ends.map_or(0.0, |(inner, outer)| (shape[*outer][0] - shape[*inner][0]).abs())
    }
}

struct Lashes {
    nif: PathBuf,
    rest: Vec<V3>,
    tri: Tri,
}

/// FO4's eyes on one of its heads.
pub(super) struct EyeModel {
    lids: Vec<Lids>,
    /// The expressions of the head.
    head: Tri,
    /// FO4's eyes, whose material and bone the own ones take.
    nif: PathBuf,
    lashes: Option<Lashes>,
}

impl EyeModel {
    /// `head`: FO4's base head, `edge`: its vertices along the lids.
    pub(super) fn load(target_extracted: &Path, class: RaceClass, tri: &Path, head: &[V3], edge: &[usize]) -> Result<Self, ConversionError> {
        let parts = target_extracted.join(FACE_PARTS);
        let (eyes, lashes) = if class.is_female() { ("femaleeyes.nif", "femalelashes.nif") } else { ("maleeyes.nif", "eyeparts.nif") };
        let lashes = match vanilla_eye_parts(class).1 {
            Some(_) => {
                let nif = parts.join(lashes);
                Some(Lashes { rest: super::load_fo4_head_mesh(&nif)?.0, tri: Tri::load(&nif.with_extension("tri"))?, nif })
            }
            None => None,
        };
        let lids = [-1.0, 1.0].into_iter().filter_map(|side| Lids::new(head, edge, side)).collect();
        Ok(Self { lids, head: Tri::load(tri)?, nif: parts.join(eyes), lashes })
    }

    #[cfg(test)]
    pub(super) fn none() -> Self {
        Self { lids: vec![], head: Tri::new(vec![], vec![], vec![]), nif: PathBuf::new(), lashes: None }
    }

    /// The lid that motion `name` moves, and FO4's own closing of it.
    fn closing(&self, name: &str) -> Option<(&Lids, &Delta)> {
        let closing = format!("{}{CLOSING}", name.get(..1)?);
        let (_, closing) = self.head.morphs.iter().find(|(name, _)| *name == closing)?;
        let comes_down = |lids: &Lids| lids.upper.iter().map(|vertex| length(closing.get(*vertex).copied().unwrap_or_default())).fold(0.0, f32::max);
        Some((self.lids.iter().max_by(|a, b| comes_down(a).total_cmp(&comes_down(b)))?, closing))
    }

    /// The expressions of `part`, whose vertices lie at `places` on FO4's head, on a head in another shape (`moved`): the upper lid comes down as far as
    /// the lower one is away there, and `forward` (per head vertex); in a narrower opening the other lid motions are smaller, or a squint would cross the lids.
    fn expressions(&self, part: &Tri, places: &[V3], head: &[V3], moved: &[V3], forward: &[f32]) -> Tri {
        let mut morphs = part.morphs.clone();
        for (name, delta) in &mut morphs {
            let Some((lids, closing)) = self.closing(name).filter(|_| name.contains("Lid")) else { continue };
            for (delta, at) in delta.iter_mut().zip(places).filter(|(_, at)| at[0] * lids.side > 0.0) {
                let (had, has) = (lids.opening(head, head, *at), lids.opening(head, moved, *at));
                if name.ends_with(CLOSING) {
                    let edge = length(lids.along(&lids.upper, head, *at, |vertex| closing.get(vertex).copied().unwrap_or_default()));
                    let share = (length(*delta) / edge.max(0.05)).min(1.0);
                    let forward = lids.along(&lids.upper, head, *at, |vertex| [0.0, forward[vertex], 0.0]);
                    *delta = std::array::from_fn(|axis| delta[axis] + share * (has[axis] - had[axis] + forward[axis]));
                } else {
                    let narrower = ((length(has) + 0.02) / (length(had) + 0.02)).min(1.0);
                    *delta = delta.map(|by| by * narrower);
                }
            }
        }
        part.with_morphs(morphs)
    }

    /// FO4's head and the one in another shape (`moved`) with the upper lids closed.
    pub(super) fn closed(&self, head: &[V3], moved: &[V3]) -> [Vec<V3>; 2] {
        let own = self.expressions(&self.head, head, head, moved, &vec![0.0; head.len()]);
        [(&self.head, head), (&own, moved)].map(|(tri, head)| {
            let mut closed = head.to_vec();
            for (_, delta) in tri.morphs.iter().filter(|(name, _)| name.ends_with(CLOSING)) {
                closed.iter_mut().zip(delta).for_each(|(at, by)| *at = add(*at, *by));
            }
            closed
        })
    }

    /// Brings the closing lids of `tri` forward, clear of the eyeballs all the way down, and says by how much, per head vertex. Each lid is a few flat
    /// triangles, and FNV's eyeball bulges.
    fn clear_eyeballs(&self, tri: &mut Tri, moved: &[V3], triangles: &[[usize; 3]], eyeballs: &[HeadSurface]) -> Vec<f32> {
        const CLEAR: f32 = 0.02;
        const FURTHEST: f32 = 0.2;
        /// The socket's walls, behind the eyeball.
        const BEHIND: f32 = -0.25;
        /// What moves less than this is not the lid.
        const LID: f32 = 0.1;
        const PASSES: usize = 8;
        let mut first = std::collections::HashMap::new();
        let weld: Vec<usize> = moved.iter().enumerate().map(|(vertex, at)| *first.entry(at.map(f32::to_bits)).or_insert(vertex)).collect();
        let mut forward = vec![0.0f32; moved.len()];
        for (name, delta) in tri.morphs.iter_mut().filter(|(name, _)| name.ends_with(CLOSING)) {
            let Some((lids, _)) = self.closing(name) else { continue };
            let Some(eyeball) = eyeballs.iter().find(|eyeball| eyeball.triangles.iter().flatten().map(|at| at[0]).sum::<f32>() * lids.side > 0.0) else { continue };
            let by = |vertex: usize| delta.get(vertex).copied().unwrap_or_default();
            let lid: Vec<bool> = (0..moved.len()).map(|vertex| moved[vertex][0] * lids.side > 0.0 && length(by(vertex)) > LID).collect();
            let covers = |corners: &&[usize; 3]| corners.iter().any(|corner| lid[*corner]) && corners.iter().all(|corner| eyeball.standoff(moved[*corner]).0 > BEHIND);
            let covering: Vec<[usize; 3]> = triangles.iter().filter(covers).copied().collect();
            for _ in 0..PASSES {
                let mut lifts = vec![0.0f32; moved.len()];
                for corners in &covering {
                    let mut lift = 0.0f32;
                    for closed in [0.25, 0.5, 0.75, 1.0] {
                        let at = corners.map(|corner| {
                            let by = by(corner);
                            [moved[corner][0] + closed * by[0], moved[corner][1] + closed * (by[1] + forward[corner]), moved[corner][2] + closed * by[2]]
                        });
                        // Where the lid cannot move, no push helps.
                        let moves = |weights: &[i32; 3]| corners.iter().zip(weights).any(|(corner, weight)| *weight > 0 && lid[*corner]);
                        for weights in (0..=3).flat_map(|a| (0..=3 - a).map(move |b| [a, b, 3 - a - b])).filter(moves) {
                            let point = std::array::from_fn(|axis| (0..3).map(|k| at[k][axis] * weights[k] as f32 / 3.0).sum());
                            let (gap, normal) = eyeball.standoff(point);
                            lift = lift.max((CLEAR - gap) / normal[1].max(0.5) / closed);
                        }
                    }
                    for corner in corners.iter().filter(|corner| lid[**corner]) {
                        lifts[weld[*corner]] = lifts[weld[*corner]].max(lift);
                    }
                }
                if lifts.iter().all(|lift| *lift < 1e-3) {
                    break;
                }
                for vertex in (0..moved.len()).filter(|vertex| lid[*vertex]) {
                    forward[vertex] = (forward[vertex] + 0.6 * lifts[weld[vertex]]).min(FURTHEST);
                }
            }
            for (delta, vertex) in delta.iter_mut().zip(0..).filter(|(_, vertex)| lid[*vertex]) {
                delta[1] += forward[vertex];
            }
        }
        forward
    }

    /// FO4's lashes on the lids of `moved`, as much smaller as the opening is.
    fn lash_moves(&self, lashes: &[V3], head: &[V3], moved: &[V3]) -> Vec<V3> {
        let on_lids = |at: &V3| {
            let lids = self.lids.iter().find(|lids| at[0] * lids.side > 0.0)?;
            let edge = |lid: &[usize], shape: &[V3]| lids.along(lid, head, *at, |vertex| shape[vertex]);
            let gap = |lid: &[usize]| length(sub(*at, edge(lid, head)));
            let lid = if gap(&lids.upper) <= gap(&lids.lower) { &lids.upper } else { &lids.lower };
            let (from, to) = (edge(lid, head), edge(lid, moved));
            let size = lids.width(moved) / lids.width(head).max(1e-6);
            Some(std::array::from_fn(|axis| to[axis] + size * (at[axis] - from[axis]) - at[axis]))
        };
        lashes.iter().map(|at| on_lids(at).unwrap_or_default()).collect()
    }

    /// Writes the head's expressions, the eyes and the lashes beside the model of `files`. `moved`: the NPC's head in FO4's vertices, `head`: FO4's,
    /// `triangles`: of both. `names`: of the eyes' and the lashes' head parts.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn write(
        &self,
        eyes: &SourceEyes,
        coefficients: &[f32],
        frame: &HeadFrame,
        ([head, moved], triangles): ([&[V3]; 2], &[[usize; 3]]),
        names: [&str; 2],
        files: &FaceFiles,
        (source_roots, mod_path, namespace): (&[&Path], &Path, &str),
        inputs: &SharedFaceInputs,
    ) -> Result<(), ConversionError> {
        let (data, file) = (mod_path.join("data"), files.own.as_str());
        let write_tri = |mut tri: Tri, file: String| {
            // Steps of a 10,000th of a head, which pack to half the size.
            const STEP: f32 = 0.002;
            tri.morphs.iter_mut().flat_map(|(_, delta)| delta).flatten().for_each(|by| *by = (*by / STEP).round() * STEP);
            let out = data.join("Meshes").join(file);
            regen_core::sink::write_creating_parent(&out, &tri.to_bytes()).map_err(|error| ConversionError::context(format!("write {}: {error}", out.display()), error))
        };
        let shapes = legacy_parts::legacy_face_shapes(
            &eyes.models, eyes.texture.as_deref(), coefficients, frame, &[], eyes.facegen_origin, source_roots, mod_path, namespace, inputs,
        )?;
        let surface = |eye: &FaceShape| HeadSurface::new(&positions(&eye.nif, eye.shape), nif_triangles(eye.nif.blocks[eye.shape].get_field("Triangles")).into_iter());
        let eyeballs: Vec<HeadSurface> = shapes.iter().map(surface).collect();
        let mut expressions = self.expressions(&self.head, head, head, moved, &vec![0.0; head.len()]);
        let forward = self.clear_eyeballs(&mut expressions, moved, triangles, &eyeballs);
        if files.expressions == files.own {
            write_tri(expressions, format!("{file}.tri"))?;
        }
        if let Some(lashes) = &self.lashes {
            write_moved(&lashes.nif, &self.lash_moves(&lashes.rest, head, moved), Some(names[1]), &data, &lashes_file(file), inputs)?;
            write_tri(self.expressions(&lashes.tri, &lashes.rest, head, moved, &forward), format!("{}.tri", lashes_file(file)))?;
        }
        let (source, shape) = join_eyeballs(shapes)?;
        let vanilla = inputs.nif(self.nif.clone());
        let vanilla = vanilla.as_ref().as_ref().map_err(|error| ConversionError::context(format!("load {}: {error}", self.nif.display()), error.clone()))?;
        let missing = || ConversionError::InvalidData(format!("no eyes in {}", self.nif.display()));
        let schema = nif_core_native::schema::NifSchema::from_generated();
        let material = vanilla.blocks.iter().position(|block| schema.is_subtype_of(&block.type_name, "BSTriShape")).ok_or_else(missing)?;
        let mut out = vanilla.clone();
        legacy_parts::remove_shapes_with_properties(&mut out, &schema);
        let root = out.header.footer_roots.first().and_then(|root| usize::try_from(*root).ok()).ok_or_else(missing)?;
        out.blocks[root].set_field("Name", NifValue::String("BSFaceGenNiNodeSkinned".into()));
        let shape = append_face_part_shape(&mut out, &source, shape, root, names[0])?;
        nif_core_native::skin::rig_facegen_shape_rigid_to_bone(&mut out, shape, vanilla, "HEAD")?;
        nif_core_native::convert_file::finalize_assembled_facegeom_for_fo4(&mut out);
        legacy_parts::mirror_reference_material(&mut out, shape, vanilla, material)?;
        let out_path = data.join("Meshes").join(eyes_file(file)).with_extension("nif");
        out.save(Some(out_path)).map_err(ConversionError::external)?;
        Ok(())
    }

    /// The head parts of [`Self::write`]'s eyes and lashes, made from FO4's.
    pub(super) fn records(&self, vanilla: &[Record], keys: [super::FormKey; 2], names: [&str; 2], file: &str, interner: &StringInterner) -> Vec<Record> {
        let part = |vanilla: &Record, index: usize, file: &str| super::own_heads::head_part(vanilla.clone(), keys[index], names[index], &format!("{file}.nif"), interner);
        let mut eyes = part(&vanilla[0], 0, &eyes_file(file));
        // FO4's lashes and shadows, and the character creation shapes of its eyeballs.
        eyes.fields.retain(|entry| !matches!(entry.sig.as_str(), "HNAM" | "NAM0" | "NAM1"));
        let mut records = Vec::new();
        if let Some(vanilla) = vanilla.get(1) {
            legacy_parts::add_extra_parts(&mut eyes, &[keys[1]]);
            let mut lashes = part(vanilla, 1, &lashes_file(file));
            super::anim_tri::add_tri_part(&mut lashes, &format!("{}.tri", lashes_file(file)), interner);
            records.push(lashes);
        }
        records.push(eyes);
        records
    }
}

fn eyes_file(head: &str) -> String {
    format!("{head}Eyes")
}

fn lashes_file(head: &str) -> String {
    format!("{head}Lashes")
}

fn length(v: V3) -> f32 {
    super::dot(v, v).sqrt()
}

/// Both eyeballs as one shape, since FO4 turns the gaze by scrolling the texture of the Eyes part. On FO4's eyeballs U falls towards +x; an eyeball where it
/// rises would look the other way, so it is turned about the pupil, which sits in the middle.
fn join_eyeballs(shapes: Vec<FaceShape>) -> Result<(NifFile, usize), ConversionError> {
    let (mut vertices, mut triangles) = (Vec::new(), Vec::new());
    let mut shapes = shapes.into_iter();
    let mut joined = shapes.next().ok_or_else(|| ConversionError::Missing("eyeballs".into()))?;
    for (nif, shape) in std::iter::once((&joined.nif, joined.shape)).chain(shapes.as_slice().iter().map(|eye| (&eye.nif, eye.shape))) {
        let start = vertices.len();
        let places = positions(nif, shape);
        let Some(NifValue::Array(own)) = nif.blocks[shape].get_field("Vertex Data") else { continue };
        let mut own = own.clone();
        let middle = places.iter().map(|at| at[0]).sum::<f32>() / places.len().max(1) as f32;
        let mut us: Vec<&mut f64> = own
            .iter_mut()
            .filter_map(|vertex| match vertex {
                NifValue::Struct(fields) => match fields.get_mut("UV")? {
                    NifValue::Struct(uv) => match uv.get_mut("u")? {
                        NifValue::Float(u) => Some(u),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let rising: f64 = us.iter().zip(&places).map(|(u, at)| (**u - 0.5) * f64::from(at[0] - middle)).sum();
        if rising > 0.0 {
            us.iter_mut().for_each(|u| **u = 1.0 - **u);
        }
        vertices.extend(own);
        let corners = nif_triangles(nif.blocks[shape].get_field("Triangles"));
        triangles.extend(corners.into_iter().map(|corners| nif_core_native::operations::access::triangle_value(corners.map(|corner| (corner + start) as i64))));
    }
    let block = &mut joined.nif.blocks[joined.shape];
    let all = vec![true; triangles.len()];
    block.set_field("Vertex Data", NifValue::Array(vertices));
    block.set_field("Triangles", NifValue::Array(triangles));
    // Sets the counts and the segment too: the game draws no triangle past a segment's.
    super::keep_shape_triangles(block, &all);
    nif_core_native::operations::mesh::update_bounds(&mut joined.nif, Some(joined.shape));
    Ok((joined.nif, joined.shape))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two eyes, their lids meeting at the corners: x 1..3 on each side, the upper lid at z 1 and the lower at z -1 in the middle.
    fn head() -> (Vec<V3>, Vec<usize>) {
        let eye = |side: f32| [[1.0, 0.0, 0.0], [2.0, 0.0, 1.0], [3.0, 0.0, 0.0], [2.0, 0.0, -1.0]].map(|[x, y, z]| [x * side, y, z]);
        ([eye(-1.0), eye(1.0)].concat(), (0..8).collect())
    }

    fn model(head: &[V3], edge: &[usize], morphs: Vec<(String, Delta)>) -> EyeModel {
        EyeModel { lids: [-1.0, 1.0].into_iter().filter_map(|side| Lids::new(head, edge, side)).collect(), head: Tri::new(head.to_vec(), vec![], morphs), ..EyeModel::none() }
    }

    #[test]
    fn a_blink_closes_the_npcs_own_opening_and_a_squint_shrinks_with_it() {
        let (head, edge) = head();
        let only = |vertex: usize, by: V3| (0..8).map(|v| if v == vertex { by } else { [0.0; 3] }).collect::<Delta>();
        let morphs = vec![
            ("LUprLidDn".to_string(), only(1, [0.0, 0.0, -2.0])),
            ("LLwrLidUp".to_string(), only(3, [0.0, 0.0, 1.0])),
            ("RUprLidDn".to_string(), only(5, [0.0, 0.0, -2.0])),
            ("JawOpen".to_string(), only(1, [0.0, 0.0, -0.5])),
        ];
        let model = model(&head, &edge, morphs);
        assert_eq!(model.lids.iter().map(|lids| (lids.upper.len(), lids.lower.len())).collect::<Vec<_>>(), [(3, 3), (3, 3)]);
        let mut moved = head.clone();
        // The first eye half as open and further forward; the second as in FO4.
        moved[1] = [-2.0, 0.5, 0.5];
        moved[3] = [-2.0, 0.5, -0.5];
        let tri = model.expressions(&model.head, &head, &head, &moved, &[0.0; 8]);
        let morph = |name: &str| &tri.morphs.iter().find(|(own, _)| own == name).unwrap().1;
        let near = |a: V3, b: V3| length(sub(a, b)) < 0.005;
        assert!(near(add(moved[1], morph("LUprLidDn")[1]), moved[3]), "{:?}", morph("LUprLidDn")[1]);
        assert!(near(morph("LLwrLidUp")[3], [0.0, 0.0, 0.505]), "{:?}", morph("LLwrLidUp")[3]);
        assert!(near(morph("RUprLidDn")[5], [0.0, 0.0, -2.0]) && near(morph("JawOpen")[1], [0.0, 0.0, -0.5]));
        for (closed, open) in model.closed(&head, &moved).iter().zip([&head, &moved]) {
            assert!(near(closed[1], open[3]) && near(closed[5], open[7]) && near(closed[3], open[3]), "{closed:?}");
        }
    }

    #[test]
    fn a_closing_lid_goes_round_the_eyeball() {
        // The lid hangs from a crease above it down over an eyeball that stands out in the middle of the opening.
        let (mut head, edge) = head();
        head.push([-2.0, 0.5, 2.0]);
        let morphs = vec![("LUprLidDn".to_string(), (0..9).map(|v| if v == 1 { [0.0, 0.0, -2.0] } else { [0.0; 3] }).collect::<Delta>())];
        let model = model(&head, &edge, morphs);
        let ball = |y: f32| [[-4.5, y - 0.1, -1.5], [0.5, y - 0.1, -1.5], [-2.0, y - 0.1, 1.5], [-2.0, y - 3.0, 0.0]];
        let eyeball = |y: f32| [HeadSurface::new(&ball(y), [[0, 1, 2], [0, 3, 1], [1, 3, 2], [2, 3, 0]].into_iter())];
        let triangles = [[0, 1, 8], [1, 2, 8]];
        let clear = |y: f32| {
            let mut tri = model.head.with_morphs(model.head.morphs.clone());
            let forward = model.clear_eyeballs(&mut tri, &head, &triangles, &eyeball(y));
            (forward, tri.morphs[0].1.clone())
        };
        let (forward, delta) = clear(0.15);
        assert!(forward[1] > 0.04 && forward[1] <= 0.2, "{forward:?}");
        assert_eq!(delta[1], [0.0, forward[1], -2.0]);
        assert!(forward.iter().enumerate().all(|(vertex, by)| vertex == 1 || *by == 0.0), "only the lid moves: {forward:?}");
        assert_eq!(clear(-0.5).0, [0.0; 9], "already clear");
    }

    #[test]
    fn lashes_stay_on_their_lid_in_the_size_of_the_eye() {
        let (head, edge) = head();
        let model = model(&head, &edge, vec![]);
        let moved: Vec<V3> = head.iter().map(|at| [at[0] * 0.5, 1.0, at[2] * 0.5]).collect();
        let lashes = [[2.0, 0.0, 1.0], [2.0, 0.4, 1.2], [-2.0, 0.4, -1.2]];
        let placed: Vec<V3> = model.lash_moves(&lashes, &head, &moved).iter().zip(&lashes).map(|(by, at)| add(*at, *by)).collect();
        for (placed, expected) in placed.iter().zip([[1.0, 1.0, 0.5], [1.0, 1.2, 0.6], [-1.0, 1.2, -0.6]]) {
            assert!(length(sub(*placed, expected)) < 1e-4, "{placed:?} not {expected:?}");
        }
    }

    #[test]
    fn both_eyeballs_are_one_shape_whose_texture_scrolls_one_way() {
        use nif_core_native::operations::access::{structure, triangle_value};
        let eye = |x: f32, u: [f64; 3]| {
            let mut nif = NifFile::new("fo4");
            let shape = nif.add_block("BSSubIndexTriShape", None);
            let vertex = |k: usize| {
                let place = NifValue::Vec3([x + k as f32, 0.0, 0.0]);
                structure([("Vertex", place), ("UV", structure([("u", NifValue::Float(u[k])), ("v", NifValue::Float(0.5))]))])
            };
            nif.blocks[shape].set_field("Vertex Data", NifValue::Array((0..3).map(vertex).collect()));
            nif.blocks[shape].set_field("Triangles", NifValue::Array(vec![triangle_value([0, 1, 2])]));
            FaceShape { index: 6, nif, shape }
        };
        let (nif, shape) = join_eyeballs(vec![eye(-3.0, [0.9, 0.5, 0.1]), eye(1.0, [0.2, 0.5, 0.8])]).unwrap();
        let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field("Vertex Data") else { panic!() };
        let us: Vec<f64> = vertices
            .iter()
            .map(|vertex| match vertex {
                NifValue::Struct(fields) => match &fields["UV"] {
                    NifValue::Struct(uv) => if let NifValue::Float(u) = uv["u"] { u } else { panic!() },
                    _ => panic!(),
                },
                _ => panic!(),
            })
            .collect();
        assert!(us.iter().zip([0.9, 0.5, 0.1, 0.8, 0.5, 0.2]).all(|(a, b)| (a - b).abs() < 1e-9), "{us:?}");
        assert_eq!(nif_triangles(nif.blocks[shape].get_field("Triangles")), [[0, 1, 2], [3, 4, 5]]);
        let Some(NifValue::Array(segments)) = nif.blocks[shape].get_field("Segment") else { panic!() };
        assert!(matches!(&segments[..], [NifValue::Struct(all)] if all["Num Primitives"] == NifValue::UInt(2)), "the game draws no triangle past the segment's");
        let Some(NifValue::Struct(sphere)) = nif.blocks[shape].get_field("Bounding Sphere") else { panic!() };
        assert!(matches!(sphere["Radius"], NifValue::Float(radius) if radius >= 3.0), "both eyes");
        assert!(join_eyeballs(vec![]).is_err());
    }
}
