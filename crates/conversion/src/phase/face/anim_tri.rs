//! FO4 facial animation for source-game heads: lip-sync, expressions and blinks only drive tri diff morphs labelled as
//! `BSFaceGenMorphData::Morphs`, and a head part's morphs come from its HDPT Tri part (`BSFaceGenUtils::PrepareHeadGeometry`).
//! Every FO4 morph is rebuilt from the source head by landmark fit and proximity, and mouth morphs from its own speech morphs.

use super::legacy_parts::Memo;
use conv_core::error::ConversionError;
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use std::path::{Path, PathBuf};

/// `BSFaceGenMorphData::Morphs`, in engine index order.
pub(super) const FO4_FACE_MORPHS: [&str; 50] = [
    "BrowSqueeze", "JawFwd", "JawOpen", "LBrowOutUp", "LCheekUp", "LFrown", "LJaw", "LLipCornerIn", "LLipCornerOut",
    "LLwrLidDn", "LLwrLidUp", "LLwrLipDn", "LLwrLipUp", "LMidBrowDn", "LMidBrowUp", "LNoseUp", "LOutBrowDn", "LSmile",
    "LUprLidDn", "LUprLidUp", "LUprLipDn", "LUprLipUp", "LwrLipFunnel", "LwrLipRollIn", "LwrLipRollOut", "Pucker",
    "RBrowOutUp", "RCheekUp", "RFrown", "RJaw", "RLipCornerIn", "RLipCornerOut", "RLwrLidDn", "RLwrLidUp", "RLwrLipDn",
    "RLwrLipUp", "RMidBrowDn", "RMidBrowUp", "RNoseUp", "ROutBrowDn", "RSmile", "RUprLidDn", "RUprLidUp", "RUprLipDn",
    "RUprLipUp", "StickyLips", "UprLipFunnel", "UprLipRollIn", "UprLipRollOut", "Tongue",
];

const MOUTH_MORPHS: [&str; 28] = [
    "JawFwd", "JawOpen", "LJaw", "RJaw", "Pucker", "StickyLips", "LSmile", "RSmile", "LFrown", "RFrown", "LLipCornerIn",
    "RLipCornerIn", "LLipCornerOut", "RLipCornerOut", "LUprLipUp", "RUprLipUp", "LUprLipDn", "RUprLipDn", "LLwrLipUp",
    "RLwrLipUp", "LLwrLipDn", "RLwrLipDn", "UprLipFunnel", "LwrLipFunnel", "UprLipRollIn", "UprLipRollOut",
    "LwrLipRollIn", "LwrLipRollOut",
];

/// Oblivion-family phonemes (Skyrim `Eee`, FNV/FO3 `Ee`).
const SPEECH: [&str; 17] = ["Aah", "BigAah", "BMP", "ChJSh", "DST", "Eee", "Ee", "Eh", "FV", "I", "K", "N", "Oh", "OohQ", "R", "Th", "W"];

const EXPRESSIONS: [&str; 30] = [
    "CombatAnger", "CombatShout", "DialogueAnger", "DialogueDisgusted", "DialogueFear", "DialogueHappy",
    "DialoguePuzzled", "DialogueSad", "DialogueSurprise", "MoodAnger", "MoodDisgusted", "MoodFear", "MoodHappy",
    "MoodPuzzled", "MoodSad", "MoodSurprise", "Anger", "Disgust", "Fear", "Happy", "Sad", "Surprise", "MoodNeutral",
    "MoodAfraid", "MoodAnnoyed", "Cocky", "MoodDrugged", "MoodPleasant", "MoodAngry", "Pained",
];

pub(super) type Delta = Vec<[f32; 3]>;

/// A FaceGen `FRTRI003` file: base vertices, faces, UVs and morphs (stat morphs as deltas).
pub(super) struct Tri {
    positions: Vec<[f32; 3]>,
    triangles: Vec<[i32; 3]>,
    quads: Vec<[i32; 4]>,
    uvs: Option<(Vec<[f32; 2]>, Vec<[i32; 3]>, Vec<[i32; 4]>)>,
    pub morphs: Vec<(String, Delta)>,
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, count: usize) -> Result<&[u8], ConversionError> {
        let end = self.at.checked_add(count).filter(|end| *end <= self.bytes.len());
        let end = end.ok_or_else(|| ConversionError::InvalidData("truncated tri".to_string()))?;
        let out = &self.bytes[self.at..end];
        self.at = end;
        Ok(out)
    }
    fn i32(&mut self) -> Result<i32, ConversionError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn count(&mut self) -> Result<usize, ConversionError> {
        usize::try_from(self.i32()?).map_err(|_| ConversionError::InvalidData("negative tri count".to_string()))
    }
    fn f32(&mut self) -> Result<f32, ConversionError> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn vec3(&mut self) -> Result<[f32; 3], ConversionError> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }
    fn ints<const N: usize>(&mut self, count: usize) -> Result<Vec<[i32; N]>, ConversionError> {
        (0..count).map(|_| (0..N).map(|_| self.i32()).collect::<Result<Vec<_>, _>>().map(|v| v.try_into().unwrap())).collect()
    }
    fn label(&mut self) -> Result<String, ConversionError> {
        let len = self.count()?;
        Ok(String::from_utf8_lossy(self.take(len)?).trim_end_matches('\0').to_string())
    }
}

impl Tri {
    pub(super) fn parse(bytes: &[u8]) -> Result<Tri, ConversionError> {
        let mut r = Reader { bytes, at: 0 };
        if r.take(8)? != b"FRTRI003" {
            return Err(ConversionError::InvalidData("not a FRTRI003 tri".to_string()));
        }
        let [v, t, q, labelled_verts, labelled_surfaces, x, ext, diff, stat, extra] =
            std::array::from_fn::<_, 10, _>(|_| r.count());
        let (v, t, q, x, ext, diff, stat, extra) = (v?, t?, q?, x?, ext?, diff?, stat?, extra?);
        if labelled_verts? != 0 || labelled_surfaces? != 0 {
            return Err(ConversionError::InvalidData("tri labelled vertices/surfaces are not supported".to_string()));
        }
        r.take(16)?;
        let all = (0..v + extra).map(|_| r.vec3()).collect::<Result<Vec<_>, _>>()?;
        let triangles = r.ints::<3>(t)?;
        let quads = r.ints::<4>(q)?;
        let uvs = if ext & 1 != 0 {
            let coords = (0..x).map(|_| Ok([r.f32()?, r.f32()?])).collect::<Result<Vec<_>, ConversionError>>()?;
            Some((coords, r.ints::<3>(t)?, r.ints::<4>(q)?))
        } else {
            None
        };
        let mut morphs = Vec::new();
        for _ in 0..diff {
            let name = r.label()?;
            let scale = r.f32()?;
            let raw = r.take(6 * v)?;
            let delta = raw
                .chunks_exact(6)
                .map(|c| std::array::from_fn(|axis| i16::from_le_bytes([c[2 * axis], c[2 * axis + 1]]) as f32 * scale))
                .collect();
            morphs.push((name, delta));
        }
        // Stat morphs replace listed vertices with the extra vertices, in order.
        let mut next_extra = v;
        for _ in 0..stat {
            let name = r.label()?;
            let count = r.count()?;
            let mut delta = vec![[0.0; 3]; v];
            for _ in 0..count {
                let index = r.count()?;
                let (Some(base), Some(moved)) = (all.get(index).filter(|_| index < v), all.get(next_extra)) else {
                    return Err(ConversionError::InvalidData("tri stat morph index out of range".to_string()));
                };
                delta[index] = std::array::from_fn(|axis| moved[axis] - base[axis]);
                next_extra += 1;
            }
            morphs.push((name, delta));
        }
        Ok(Tri { positions: all[..v].to_vec(), triangles, quads, uvs, morphs })
    }

    pub(super) fn new(positions: Vec<[f32; 3]>, triangles: Vec<[i32; 3]>, morphs: Vec<(String, Delta)>) -> Tri {
        Tri { positions, triangles, quads: Vec::new(), uvs: None, morphs }
    }

    /// `coords`: one per vertex.
    #[cfg(test)]
    pub(super) fn with_uvs(mut self, coords: Vec<[f32; 2]>) -> Tri {
        self.uvs = Some((coords, self.triangles.clone(), self.quads.clone()));
        self
    }

    pub(super) fn load(path: &Path) -> Result<Tri, ConversionError> {
        let bytes = source_vfs::read(path).map_err(|error| ConversionError::context(format!("read {}: {error}", path.display()), error))?;
        Tri::parse(&bytes).map_err(|error| ConversionError::InvalidData(format!("{}: {error}", path.display())))
    }

    pub(super) fn positions(&self) -> &[[f32; 3]] {
        &self.positions
    }

    pub(super) fn vertex_count(&self) -> usize {
        self.positions.len()
    }

    /// Every face as a triangle, quads split along their first diagonal.
    pub(super) fn triangle_faces(&self) -> impl Iterator<Item = [usize; 3]> + '_ {
        let index = |i: i32| usize::try_from(i).unwrap_or(0);
        self.triangles
            .iter()
            .map(move |t| t.map(index))
            .chain(self.quads.iter().flat_map(move |q| [[index(q[0]), index(q[1]), index(q[2])], [index(q[0]), index(q[2]), index(q[3])]]))
    }

    /// [`Self::triangle_faces`] with each corner's texture coordinates; none in a tri without them.
    pub(super) fn uv_faces(&self) -> impl Iterator<Item = ([usize; 3], [[f32; 2]; 3])> + '_ {
        let place = |coords: &Vec<[f32; 2]>, corner: i32| usize::try_from(corner).ok().and_then(|corner| coords.get(corner).copied()).unwrap_or_default();
        let places = self.uvs.iter().flat_map(move |(coords, triangles, quads)| {
            let quads = quads.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]);
            triangles.iter().copied().chain(quads).map(move |face| face.map(|corner| place(coords, corner)))
        });
        self.triangle_faces().zip(places)
    }

    fn morph(&self, name: &str) -> Option<&Delta> {
        self.morphs.iter().find(|(label, _)| label.eq_ignore_ascii_case(name)).map(|(_, delta)| delta)
    }

    pub(super) fn with_morphs(&self, morphs: Vec<(String, Delta)>) -> Tri {
        Tri { positions: self.positions.clone(), triangles: self.triangles.clone(), quads: self.quads.clone(), uvs: self.uvs.clone(), morphs }
    }

    pub(super) fn to_bytes(&self) -> Vec<u8> {
        let mut out = b"FRTRI003".to_vec();
        let int = |out: &mut Vec<u8>, value: usize| out.extend_from_slice(&(value as i32).to_le_bytes());
        let (x, ext) = self.uvs.as_ref().map_or((0, 0), |(coords, _, _)| (coords.len(), 1));
        for value in [self.positions.len(), self.triangles.len(), self.quads.len(), 0, 0, x, ext, self.morphs.len(), 0, 0] {
            int(&mut out, value);
        }
        out.extend_from_slice(&[0; 16]);
        let floats = |out: &mut Vec<u8>, values: &[f32]| values.iter().for_each(|f| out.extend_from_slice(&f.to_le_bytes()));
        let ints = |out: &mut Vec<u8>, values: &[i32]| values.iter().for_each(|i| out.extend_from_slice(&i.to_le_bytes()));
        self.positions.iter().for_each(|p| floats(&mut out, p));
        self.triangles.iter().for_each(|f| ints(&mut out, f));
        self.quads.iter().for_each(|f| ints(&mut out, f));
        if let Some((coords, tris, quads)) = &self.uvs {
            coords.iter().for_each(|uv| floats(&mut out, uv));
            tris.iter().for_each(|f| ints(&mut out, f));
            quads.iter().for_each(|f| ints(&mut out, f));
        }
        for (name, delta) in &self.morphs {
            let label = format!("{name}\0");
            int(&mut out, label.len());
            out.extend_from_slice(label.as_bytes());
            let peak = delta.iter().flatten().fold(0f32, |peak, v| peak.max(v.abs()));
            let scale = if peak > 0.0 { peak / 32767.0 } else { 1.0 };
            out.extend_from_slice(&scale.to_le_bytes());
            for v in delta.iter().flatten() {
                out.extend_from_slice(&((v / scale).round().clamp(-32767.0, 32767.0) as i16).to_le_bytes());
            }
        }
        out
    }
}

fn norm(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn peak(delta: &[[f32; 3]]) -> f32 {
    delta.iter().map(|d| norm(*d)).fold(0.0, f32::max)
}

/// Centroid of the vertices a morph moves most (over half its peak), weighted by how far.
fn region(positions: &[[f32; 3]], delta: &[[f32; 3]]) -> [f32; 3] {
    let top = peak(delta);
    let (mut sum, mut total) = ([0f64; 3], 0f64);
    for (p, d) in positions.iter().zip(delta) {
        let w = norm(*d);
        if w > 0.5 * top {
            (0..3).for_each(|axis| sum[axis] += (p[axis] * w) as f64);
            total += w as f64;
        }
    }
    std::array::from_fn(|axis| (sum[axis] / total.max(1e-12)) as f32)
}

fn dot(a: &[[f32; 3]], b: &[[f32; 3]]) -> f64 {
    a.iter().flatten().zip(b.iter().flatten()).map(|(x, y)| (*x as f64) * (*y as f64)).sum()
}

fn gram(columns: &[Delta]) -> Vec<Vec<f64>> {
    columns.iter().map(|a| columns.iter().map(|b| dot(a, b)).collect()).collect()
}

/// Non-negative least squares by coordinate descent on the normal equations: `gram` is the
/// columns' [`gram`], `b` their dot products with the target.
fn nnls(gram: &[Vec<f64>], b: &[f64]) -> Vec<f64> {
    let n = b.len();
    let mut w = vec![0f64; n];
    let mut gw = vec![0f64; n];
    for _ in 0..2000 {
        let mut moved = 0f64;
        for i in (0..n).filter(|i| gram[*i][*i] > 1e-12) {
            let next = (w[i] - (gw[i] - b[i]) / gram[i][i]).max(0.0);
            let step = next - w[i];
            if step != 0.0 {
                (0..n).for_each(|j| gw[j] += step * gram[j][i]);
                w[i] = next;
                moved = moved.max(step.abs());
            }
        }
        if moved < 1e-9 {
            break;
        }
    }
    w
}

fn combine(weights: &[f64], columns: &[Delta], len: usize) -> Delta {
    let mut out = vec![[0f32; 3]; len];
    for (w, column) in weights.iter().zip(columns).filter(|(w, _)| **w > 0.0) {
        for (o, c) in out.iter_mut().zip(column) {
            (0..3).for_each(|axis| o[axis] += (*w as f32) * c[axis]);
        }
    }
    out
}

/// The four nearest `targets` of each point, inverse-distance weighted and fading out between
/// `reach` - 1.5 and `reach` units, the weights divided by `scale` (target frame back to the points' frame).
fn nearest(points: impl Iterator<Item = [f32; 3]>, targets: &[[f32; 3]], scale: f32, reach: f32) -> Vec<([usize; 4], [f32; 4])> {
    points
        .map(|p| {
            let mut best = [(f32::MAX, 0usize); 4];
            for (index, q) in targets.iter().enumerate() {
                let d = norm(std::array::from_fn(|axis| p[axis] - q[axis]));
                if d < best[3].0 {
                    best[3] = (d, index);
                    best.sort_by(|a, b| a.0.total_cmp(&b.0));
                }
            }
            let weights = best.map(|(d, _)| 1.0 / d.max(1e-4));
            let total: f32 = weights.iter().sum();
            let fade = ((reach - best[0].0) / 1.5).clamp(0.0, 1.0);
            (best.map(|(_, index)| index), weights.map(|w| w / total * fade / scale))
        })
        .collect()
}

/// Where a source head's proximity transfer has faded out.
const FADE_REACH: f32 = 2.5;

fn transfer(delta: &[[f32; 3]], nearest: &[([usize; 4], [f32; 4])]) -> Delta {
    nearest
        .iter()
        .map(|(indices, weights)| std::array::from_fn(|axis| (0..4).map(|k| delta[indices[k]][axis] * weights[k]).sum()))
        .collect()
}

/// Each basis morph of `tri`, masked and split into a left and a right half (4-unit seam at `centre`).
fn mouth_columns(tri: &Tri, basis: &[&str], centre: f32, mask: &[f32]) -> Vec<Delta> {
    let mut columns = Vec::new();
    for name in basis {
        let delta = tri.morph(name);
        for left in [true, false] {
            columns.push(
                (0..tri.vertex_count())
                    .map(|i| {
                        let l = (0.5 - (tri.positions[i][0] - centre) / 2.0).clamp(0.0, 1.0);
                        let w = mask[i] * if left { l } else { 1.0 - l };
                        delta.map_or([0.0; 3], |d| d[i].map(|c| c * w))
                    })
                    .collect(),
            );
        }
    }
    columns
}

pub(super) struct HeadFit {
    morphs: Vec<(String, Delta)>,
    /// Aligned with `morphs`: the left/right basis weights of each mouth morph rebuilt from the source.
    weights: Vec<Option<Vec<f64>>>,
    /// Like `weights`, refitted with a ridge: the plain fit leans on columns that barely move around the mouth with weights in the
    /// thousands, which blows up a part whose own copy of that morph moves.
    part_weights: Vec<Option<Vec<f64>>>,
    basis: Vec<&'static str>,
    /// Aligned with `basis`: how far each basis morph moves the head.
    basis_peaks: Vec<f32>,
    centre: f32,
    /// How much each head vertex takes the mouth motion (the mouth morphs are rebuilt only there).
    mask: Vec<f32>,
    /// The source blinks behind LUprLidDn and RUprLidDn.
    blinks: [&'static str; 2],
    positions: Vec<[f32; 3]>,
}

/// The ridge on [`HeadFit::part_weights`], as a share of the mean column energy.
const PART_RIDGE: f64 = 1e-3;

pub(super) fn fit_head(head: &Tri, fo4_head: &Tri) -> Result<HeadFit, ConversionError> {
    fn need<'a>(tri: &'a Tri, name: &str) -> Result<&'a Delta, ConversionError> {
        tri.morph(name).ok_or_else(|| ConversionError::Missing(format!("tri has no {name} morph")))
    }
    let (fo4_left, fo4_right, fo4_jaw) = (need(fo4_head, "LUprLidDn")?, need(fo4_head, "RUprLidDn")?, need(fo4_head, "JawOpen")?);
    let mut blinks = ["BlinkLeft", "BlinkRight"];
    let (mut blink_left, mut blink_right) = (need(head, blinks[0])?, need(head, blinks[1])?);
    let side = |positions: &[[f32; 3]], delta: &[[f32; 3]]| region(positions, delta)[0].signum();
    if side(&head.positions, blink_left) != side(&fo4_head.positions, fo4_left) {
        std::mem::swap(&mut blink_left, &mut blink_right);
        blinks.swap(0, 1);
    }
    let source_marks = [region(&head.positions, blink_left), region(&head.positions, blink_right), region(&head.positions, need(head, "Aah")?)];
    let target_marks = [region(&fo4_head.positions, fo4_left), region(&fo4_head.positions, fo4_right), region(&fo4_head.positions, fo4_jaw)];
    // Three marks can't fit a per-axis scale (both eyes share y and z): uniform scale from the
    // eye spacing, translation from all marks.
    let gap = |m: &[[f32; 3]; 3]| norm(std::array::from_fn(|axis| m[0][axis] - m[1][axis]));
    let scale = gap(&target_marks) / gap(&source_marks).max(1e-6);
    let shift: [f32; 3] = std::array::from_fn(|axis| (0..3).map(|i| target_marks[i][axis] - source_marks[i][axis] * scale).sum::<f32>() / 3.0);

    let len = head.vertex_count();
    let mapped = head.positions.iter().map(|p| std::array::from_fn(|axis| p[axis] * scale + shift[axis]));
    let nearest = nearest(mapped, &fo4_head.positions, scale, FADE_REACH);
    let mut out: Vec<(String, Delta)> =
        FO4_FACE_MORPHS.iter().filter_map(|name| fo4_head.morph(name).map(|delta| (name.to_string(), transfer(delta, &nearest)))).collect();
    for (name, delta) in &mut out {
        match name.as_str() {
            "LUprLidDn" => *delta = blink_left.clone(),
            "RUprLidDn" => *delta = blink_right.clone(),
            _ => {}
        }
    }

    let centre = (source_marks[0][0] + source_marks[1][0]) / 2.0;
    let speech: Vec<&Delta> = SPEECH.iter().filter_map(|name| head.morph(name)).collect();
    let motion: Vec<f32> = (0..len).map(|i| speech.iter().map(|d| norm(d[i])).fold(0.0, f32::max)).collect();
    let top = motion.iter().copied().fold(0.0, f32::max).max(1e-6);
    let basis: Vec<&'static str> = SPEECH.iter().chain(EXPRESSIONS.iter()).copied().filter(|name| head.morph(name).is_some()).collect();
    let head_mask: Vec<f32> = motion.iter().map(|m| (m / (0.15 * top)).min(1.0)).collect();
    let head_columns = mouth_columns(head, &basis, centre, &head_mask);
    let gram = gram(&head_columns);
    let ridge = PART_RIDGE * (0..gram.len()).map(|i| gram[i][i]).sum::<f64>() / gram.len().max(1) as f64;
    let ridged: Vec<Vec<f64>> = gram.iter().enumerate().map(|(i, row)| row.iter().enumerate().map(|(j, g)| if i == j { g + ridge } else { *g }).collect()).collect();
    let projections = |target: &[[f32; 3]]| head_columns.iter().map(|column| dot(column, target)).collect::<Vec<_>>();
    let mut weights_out = vec![None; out.len()];
    let mut part_weights = vec![None; out.len()];
    for (((name, delta), slot), part_slot) in out.iter_mut().zip(&mut weights_out).zip(&mut part_weights) {
        if !MOUTH_MORPHS.contains(&name.as_str()) {
            continue;
        }
        let mut weights = nnls(&gram, &projections(delta.as_slice()));
        let rebuilt_peak = peak(&combine(&weights, &head_columns, len));
        if rebuilt_peak == 0.0 {
            continue;
        }
        // The misplaced target only weakly overlaps a muzzle: keep the FO4 morph's reach, scaled to this head.
        let reach = peak(fo4_head.morph(name).unwrap()) / scale / rebuilt_peak;
        weights.iter_mut().for_each(|w| *w *= reach as f64);
        *delta = combine(&weights, &head_columns, len);
        *part_slot = Some(nnls(&ridged, &projections(delta.as_slice())));
        *slot = Some(weights);
    }
    let basis_peaks = basis.iter().filter_map(|name| head.morph(name)).map(|delta| peak(delta)).collect();
    Ok(HeadFit { morphs: out, weights: weights_out, part_weights, basis, basis_peaks, centre, mask: head_mask, blinks, positions: head.positions.clone() })
}

impl HeadFit {
    /// A mouth part (mouth, teeth, tongue): the head's mouth weights on the part's own morphs.
    fn mouth_part_morphs(&self, part: &Tri) -> Vec<(String, Delta)> {
        let columns = mouth_columns(part, &self.basis, self.centre, &vec![1.0; part.vertex_count()]);
        self.morphs
            .iter()
            .zip(&self.weights)
            .filter_map(|((name, _), weights)| Some((name.clone(), combine(weights.as_ref()?, &columns, part.vertex_count()))))
            .filter(|(_, moved)| peak(moved) > 0.0)
            .collect()
    }

    /// A part lying on the face, `positions` being its vertices in the head's frame. Its own source tri drives the head's source-built
    /// morphs when it pairs with them one to one, masked like the nearest head vertex.
    fn face_part_morphs(&self, positions: &[[f32; 3]], own: Option<&Tri>) -> Vec<(String, Delta)> {
        let len = positions.len();
        let own = own.filter(|tri| tri.vertex_count() == len && self.basis.iter().any(|name| tri.morph(name).is_some()));
        let skin = nearest(positions.iter().copied(), &self.positions, 1.0, FADE_REACH);
        let mask: Vec<f32> = skin.iter().map(|(indices, _)| self.mask[indices[0]]).collect();
        let columns = own.map(|tri| {
            let mut columns = mouth_columns(tri, &self.basis, self.centre, &mask);
            // A part morph moving far past the head's is broken.
            for (k, name) in self.basis.iter().enumerate() {
                if tri.morph(name).is_some_and(|delta| peak(delta) > 4.0 * self.basis_peaks[k]) {
                    columns[2 * k].fill([0.0; 3]);
                    columns[2 * k + 1].fill([0.0; 3]);
                }
            }
            columns
        });
        let mut out = Vec::new();
        for ((name, delta), weights) in self.morphs.iter().zip(&self.part_weights) {
            let lid = ["LUprLidDn", "RUprLidDn"].iter().position(|lid| lid == name);
            let blink = lid.and_then(|side| own?.morph(self.blinks[side]));
            let moved = match (weights, &columns, blink) {
                (Some(weights), Some(columns), _) => combine(weights, columns, len),
                (_, _, Some(blink)) => blink.clone(),
                _ => transfer(delta, &skin),
            };
            if peak(&moved) > 0.0 {
                out.push((name.clone(), moved));
            }
        }
        out
    }
}

/// Scales every delta per axis (source head frame -> the converted mesh's frame).
pub(super) fn scale_morphs(morphs: &mut [(String, Delta)], scale: [f32; 3]) {
    for (_, delta) in morphs {
        delta.iter_mut().for_each(|d| (0..3).for_each(|axis| d[axis] *= scale[axis]));
    }
}

fn file_stem(path: &Path) -> String {
    path.file_stem().and_then(|s| s.to_str()).unwrap_or("part").to_ascii_lowercase()
}

/// A face part's geometry in the head's frame, in its vertex order: positions and triangles.
pub(super) type Mesh = (Vec<[f32; 3]>, Vec<[i32; 3]>);

/// The run's facial animation tris under `<data>/Meshes/<out_dir>`: one fit per source head and one
/// tri per head and part, shared by the face jobs because none depends on the NPC's face shape.
pub(super) struct AnimTris {
    data_dir: PathBuf,
    out_dir: String,
    fits: Memo<(PathBuf, PathBuf), Option<(Tri, HeadFit)>>,
    heads: Memo<String, Option<(String, Vec<Option<String>>)>>,
    parts: Memo<String, Option<String>>,
}

impl AnimTris {
    pub(super) fn new(data_dir: PathBuf, out_dir: String) -> Self {
        Self { data_dir, out_dir, fits: Memo::default(), heads: Memo::default(), parts: Memo::default() }
    }

    fn fit(&self, head: &Path, fo4_head: &Path) -> std::sync::Arc<Option<(Tri, HeadFit)>> {
        self.fits.get((head.to_path_buf(), fo4_head.to_path_buf()), || {
            let fitted = Tri::load(head).and_then(|tri| {
                let fit = fit_head(&tri, &Tri::load(fo4_head)?)?;
                Ok((tri, fit))
            });
            fitted.map_err(|error| eprintln!("[convert_face] WARN facial animation tri for {}: {error}", head.display())).ok()
        })
    }

    /// Writes `<name>_<hash of the bytes>.tri`: one head and part give different morphs per head frame and FO4 head.
    fn write(&self, name: &str, tri: &Tri) -> Result<String, ConversionError> {
        let bytes = tri.to_bytes();
        let relative = format!("{}/{name}_{}.tri", self.out_dir, &blake3::hash(&bytes).to_hex()[..8]);
        let path = self.data_dir.join("Meshes").join(&relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
        }
        std::fs::write(&path, bytes).map_err(|error| ConversionError::context(format!("write {}: {error}", path.display()), error))?;
        Ok(relative)
    }

    /// The head tri and per-part tris (Meshes-relative; `None` for a part with no mouth motion), or
    /// `None` after a logged failure, in which case the head doesn't animate.
    pub(super) fn get(&self, head: &Path, parts: &[&Path], fo4_head: &Path, delta_scale: [f32; 3]) -> Option<(String, Vec<Option<String>>)> {
        let key = format!("{head:?}|{parts:?}|{fo4_head:?}|{delta_scale:?}");
        let written = self.heads.get(key, || {
            let fit = self.fit(head, fo4_head);
            let (head_tri, fit) = fit.as_ref().as_ref()?;
            let written = (|| {
                let loaded = parts.iter().map(|path| Tri::load(path)).collect::<Result<Vec<_>, _>>()?;
                let head_stem = file_stem(head);
                let mut morphs = fit.morphs.clone();
                scale_morphs(&mut morphs, delta_scale);
                let head_out = self.write(&head_stem, &head_tri.with_morphs(morphs))?;
                let mut parts_out = Vec::new();
                for (part, path) in loaded.iter().zip(parts) {
                    let mut morphs = fit.mouth_part_morphs(part);
                    if morphs.is_empty() {
                        parts_out.push(None);
                        continue;
                    }
                    scale_morphs(&mut morphs, delta_scale);
                    parts_out.push(Some(self.write(&format!("{head_stem}_{}", file_stem(path)), &part.with_morphs(morphs))?));
                }
                Ok::<_, ConversionError>((head_out, parts_out))
            })();
            written.map_err(|error| eprintln!("[convert_face] WARN facial animation tri for {}: {error}", head.display())).ok()
        });
        written.as_ref().clone()
    }

    /// The tri (Meshes-relative, `<head stem>_<stem>.tri`) of a part lying on the face. `tri` is where its source FaceGen tri would be,
    /// `mesh` its geometry (`None` takes the tri's). `None` when nothing on the head moves it or after a logged failure.
    pub(super) fn face_part(
        &self,
        head: &Path,
        fo4_head: &Path,
        delta_scale: [f32; 3],
        stem: &str,
        tri: Option<&Path>,
        mesh: impl FnOnce() -> Option<Mesh>,
    ) -> Option<String> {
        let key = format!("{head:?}|{fo4_head:?}|{delta_scale:?}|{stem}|{tri:?}");
        let written = self.parts.get(key, || {
            let fit = self.fit(head, fo4_head);
            let (_, fit) = fit.as_ref().as_ref()?;
            let own = tri
                .filter(|path| source_vfs::is_file(&path))
                .and_then(|path| Tri::load(path).map_err(|error| eprintln!("[convert_face] WARN facial animation tri for {stem}: {error}")).ok());
            let (positions, triangles) = mesh().or_else(|| own.as_ref().map(|own| (own.positions.clone(), own.triangles.clone())))?;
            let mut morphs = fit.face_part_morphs(&positions, own.as_ref());
            if morphs.is_empty() {
                return None;
            }
            scale_morphs(&mut morphs, delta_scale);
            let out = match own.filter(|own| own.vertex_count() == positions.len()) {
                Some(own) => own.with_morphs(morphs),
                None => Tri::new(positions, triangles, morphs),
            };
            let name = format!("{}_{stem}", file_stem(head));
            self.write(&name, &out).map_err(|error| eprintln!("[convert_face] WARN facial animation tri {name}: {error}")).ok()
        });
        written.as_ref().clone()
    }

    /// The tri (Meshes-relative, `<tri stem>_<name>.tri`) giving a part on a vanilla FO4 head every morph of that head's `tri`: each part
    /// vertex moves like the head vertices nearest to its place `on_head`, with no fade. `None` when no morph moves it or after a logged failure.
    pub(super) fn fo4_head_part(&self, tri: &Path, name: &str, (positions, triangles): Mesh, on_head: &[[f32; 3]]) -> Option<String> {
        let head = Tri::load(tri).map_err(|error| eprintln!("[convert_face] WARN head part tri {name}: {error}")).ok()?;
        let skin = nearest(on_head.iter().copied(), &head.positions, 1.0, f32::INFINITY);
        let morphs: Vec<(String, Delta)> =
            head.morphs.iter().map(|(label, delta)| (label.clone(), transfer(delta, &skin))).filter(|(_, moved)| peak(moved) > 0.0).collect();
        if morphs.is_empty() {
            return None;
        }
        let name = format!("{}_{}", file_stem(tri), name.to_ascii_lowercase());
        self.write(&name, &Tri::new(positions, triangles, morphs)).map_err(|error| eprintln!("[convert_face] WARN head part tri {name}: {error}")).ok()
    }
}

pub(super) fn fo4_head_tri(target_extracted: &Path, female: bool) -> std::path::PathBuf {
    target_extracted
        .join("meshes/actors/character/characterassets")
        .join(if female { "basefemalehead.tri" } else { "basemalehead.tri" })
}

/// `Actors/Character/FaceParts/<plugin>/Anim`, under Meshes.
pub(super) fn out_dir(output_plugin_name: &str) -> String {
    format!("Actors/Character/FaceParts/{output_plugin_name}/Anim")
}

/// The Tri part of an HDPT authoring JSON (`{"PartType": "Tri"}` then `{"Filename": ...}`).
pub(super) fn hdpt_tri_filename(record: &serde_json::Value) -> Option<String> {
    let fields = record.get("fields")?.as_array()?;
    fields
        .windows(2)
        .find(|pair| pair[0].get("PartType").and_then(|v| v.as_str()) == Some("Tri"))
        .and_then(|pair| pair[1].get("Filename")?.as_str().map(str::to_string))
}

/// The index of an HDPT's Tri part filename (`NAM0` = 1, then `NAM1`).
fn tri_part_filename_index(record: &Record) -> Option<usize> {
    let is_tri = |value: &FieldValue| match value {
        FieldValue::Uint(kind) => *kind == 1,
        FieldValue::Int(kind) => *kind == 1,
        FieldValue::Bytes(bytes) => bytes.first() == Some(&1) && bytes[1..].iter().all(|b| *b == 0),
        _ => false,
    };
    let at = record.fields.windows(2).position(|pair| pair[0].sig.0 == *b"NAM0" && is_tri(&pair[0].value) && pair[1].sig.0 == *b"NAM1")?;
    Some(at + 1)
}

pub(super) fn tri_part_filename<'a>(record: &Record, interner: &'a StringInterner) -> Option<&'a str> {
    match record.fields[tri_part_filename_index(record)?].value {
        FieldValue::String(path) => interner.resolve(path).filter(|path| !path.is_empty()),
        _ => None,
    }
}

/// Points the HDPT Tri part `PrepareHeadGeometry` loads the morphs from at `tri`, and adds the part when there is none
/// (a translated Skyrim part names its source tri, whose morphs FO4 can't use).
pub(super) fn add_tri_part(record: &mut Record, tri: &str, interner: &StringInterner) {
    use conv_legacy_model::ids::SubrecordSig;
    use conv_legacy_model::record::FieldEntry;
    let path = FieldValue::String(interner.intern(&tri.replace('/', "\\")));
    match tri_part_filename_index(record) {
        Some(at) => record.fields[at].value = path,
        None => {
            record.fields.push(FieldEntry { sig: SubrecordSig(*b"NAM0"), value: FieldValue::Uint(1) });
            record.fields.push(FieldEntry { sig: SubrecordSig(*b"NAM1"), value: path });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid_tri(morphs: Vec<(String, Delta)>) -> Tri {
        let positions = (0..4).map(|i| [i as f32, 0.0, 0.0]).collect();
        Tri { positions, triangles: vec![[0, 1, 2], [1, 2, 3]], quads: vec![], uvs: Some((vec![[0.0, 0.0]; 4], vec![[0, 1, 2], [1, 2, 3]], vec![])), morphs }
    }

    #[test]
    fn tri_round_trips_and_reads_stat_morphs_as_deltas() {
        let tri = grid_tri(vec![("JawOpen".into(), vec![[0.0, 0.0, -1.0], [0.5, 0.0, 0.0], [0.0; 3], [0.0, 0.25, 0.0]])]);
        let back = Tri::parse(&tri.to_bytes()).unwrap();
        assert_eq!(back.vertex_count(), 4);
        assert_eq!(back.morphs[0].0, "JawOpen");
        for (a, b) in back.morphs[0].1.iter().flatten().zip(tri.morphs[0].1.iter().flatten()) {
            assert!((a - b).abs() < 1e-4);
        }

        let mut clean = b"FRTRI003".to_vec();
        for value in [3i32, 1, 0, 0, 0, 0, 0, 0, 1, 1] {
            clean.extend_from_slice(&value.to_le_bytes());
        }
        clean.extend_from_slice(&[0; 16]);
        for f in [0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0, 2.0, 0.0, 3.0] {
            clean.extend_from_slice(&f.to_le_bytes());
        }
        for i in [0i32, 1, 2] {
            clean.extend_from_slice(&i.to_le_bytes());
        }
        clean.extend_from_slice(&6i32.to_le_bytes());
        clean.extend_from_slice(b"Blink\0");
        clean.extend_from_slice(&1i32.to_le_bytes());
        clean.extend_from_slice(&2i32.to_le_bytes());
        let stat = Tri::parse(&clean).unwrap();
        assert_eq!(stat.vertex_count(), 3);
        assert_eq!(stat.morph("blink").unwrap(), &vec![[0.0; 3], [0.0; 3], [0.0, 0.0, 3.0]]);
    }

    #[test]
    fn nnls_recovers_non_negative_weights_and_clamps_negative_ones() {
        let a: Delta = vec![[1.0, 0.0, 0.0], [0.0, 0.0, 0.0]];
        let b: Delta = vec![[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let target: Delta = vec![[2.0, 0.0, 0.0], [0.0, -3.0, 0.0]];
        let w = nnls(&gram(&[a.clone(), b.clone()]), &[dot(&a, &target), dot(&b, &target)]);
        assert!((w[0] - 2.0).abs() < 1e-9 && w[1] == 0.0);
    }

    #[test]
    fn face_part_tris_pair_with_the_part_geometry() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted");
        let head = root.join("fnv/meshes/characters/head/headhuman.tri");
        let fo4_head = root.join("fo4/meshes/actors/character/characterassets/basemalehead.tri");
        let goatee_path = root.join("fnv/meshes/characters/hair/beardgoatee.tri");
        let (Ok(goatee), true, true) = (Tri::load(&goatee_path), source_vfs::is_file(&head), source_vfs::is_file(&fo4_head)) else {
            eprintln!("extracted FNV/FO4 tris missing; skipped");
            return;
        };
        let out = tempfile::tempdir().unwrap();
        let tris = AnimTris::new(out.path().to_path_buf(), "Anim".into());
        let written = |relative: &str| Tri::load(&out.path().join("Meshes").join(relative)).unwrap();
        let own = tris.face_part(&head, &fo4_head, [1.1, 1.0, 0.9], "beardgoatee", Some(&goatee_path), || None).unwrap();
        assert!(own.starts_with("Anim/headhuman_beardgoatee_") && own.ends_with(".tri"), "{own}");
        assert_eq!(written(&own).vertex_count(), goatee.vertex_count());
        assert!(written(&own).morph("JawOpen").is_some());
        let mesh = || Some((goatee.positions.clone(), goatee.triangles.clone()));
        let skin = tris.face_part(&head, &fo4_head, [1.1, 1.0, 0.9], "goatee", Some(&out.path().join("none.tri")), mesh).unwrap();
        assert_eq!(written(&skin).vertex_count(), goatee.vertex_count());
        let far = || Some((goatee.positions.iter().map(|p| [p[0], p[1] + 50.0, p[2]]).collect(), goatee.triangles.clone()));
        assert_eq!(tris.face_part(&head, &fo4_head, [1.1, 1.0, 0.9], "far", None, far), None);
    }

    #[test]
    fn a_part_fitted_for_two_head_frames_gets_a_file_for_each() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted");
        let head = root.join("fnv/meshes/characters/head/headhuman.tri");
        let fo4_head = root.join("fo4/meshes/actors/character/characterassets/basemalehead.tri");
        let goatee = root.join("fnv/meshes/characters/hair/beardgoatee.tri");
        if ![&head, &fo4_head, &goatee].iter().all(|path| source_vfs::is_file(&path)) {
            eprintln!("extracted FNV/FO4 tris missing; skipped");
            return;
        }
        let out = tempfile::tempdir().unwrap();
        let read = |relative: &str| source_vfs::read(out.path().join("Meshes").join(relative)).unwrap();
        let fitted = |tris: &AnimTris, scale| tris.face_part(&head, &fo4_head, scale, "beardgoatee", Some(&goatee), || None).unwrap();
        let tris = AnimTris::new(out.path().to_path_buf(), "Anim".into());
        let first = fitted(&tris, [1.0; 3]);
        let first_bytes = read(&first);
        let second = fitted(&tris, [0.8, 0.8, 0.5]);
        assert!(read(&second) != first_bytes, "the two scales give different morphs");
        assert!(read(&first) == first_bytes, "the second fit overwrote the first's file {first}");
        let another_run = AnimTris::new(out.path().to_path_buf(), "Anim".into());
        assert_eq!(fitted(&another_run, [1.0; 3]), first, "the same morphs always land in the same file");
    }

    #[test]
    fn tri_part_filename_is_replaced_or_added() {
        use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
        use conv_legacy_model::record::FieldEntry;
        let interner = StringInterner::new();
        let mut record = Record::new(SigCode(*b"HDPT"), FormKey { plugin: interner.intern("Test.esm"), local: 1 });
        add_tri_part(&mut record, "Anim/a.tri", &interner);
        assert_eq!(tri_part_filename(&record, &interner), Some("Anim\\a.tri"));
        record.fields.insert(0, FieldEntry { sig: SubrecordSig(*b"NAM0"), value: FieldValue::Uint(0) });
        record.fields.insert(1, FieldEntry { sig: SubrecordSig(*b"NAM1"), value: FieldValue::String(interner.intern("Morph.tri")) });
        add_tri_part(&mut record, "Anim/b.tri", &interner);
        assert_eq!(tri_part_filename(&record, &interner), Some("Anim\\b.tri"));
        assert_eq!(record.fields.len(), 4, "the Tri part is replaced, the race morph part kept");
    }
}
