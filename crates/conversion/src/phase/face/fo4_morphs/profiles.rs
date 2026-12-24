//! The barycentric transfer can skip a narrow feature entirely. Fit the original profile against
//! the surface FO4 will actually move, and keep the whole-head objective and its seam and fold penalties.
use super::super::{HeadMesh, cross, dot, line_meets_triangle, sub};
use super::{ChargenModel, EYES, NOSE, Param, SWEEPS, nearest_vertices};
use conv_core::error::ConversionError;

type Point = [f32; 3];
type Triangle = [usize; 3];

// The first fit permits sliding on the surface; in the profile pass that lets landmarks pull cheeks and lids off target.
const SURFACE_WEIGHT: f64 = 6.0;
// The profile terms outweigh the first fit's curvature penalty, and the regions then fold the skin: a shelf along the
// cheekbone, a crease under the eye. Added on top of it, over the landmarks' skin too.
const PROFILE_CURVATURE: f64 = 9.0 * super::CURVATURE;
// A face turned 35 degrees: its far edge is the cheekbone, which neither the front nor the side outline shows.
const THREE_QUARTER: [f32; 2] = [0.819, 0.574];

struct Profile {
    neutral: Vec<Point>,
    front: Vec<Triangle>,
    jaw: Vec<[usize; 2]>,
    ridge: [usize; 7],
    chin: usize,
    chin_bottom: usize,
    fold: usize,
    lips: [usize; 2],
}

impl Profile {
    fn new((neutral, triangles): HeadMesh) -> Option<Self> {
        let mut centre: Vec<_> = (0..neutral.len()).filter(|&i| neutral[i][0].abs() < 0.08 && neutral[i][1] > 7.3).collect();
        centre.sort_by(|&a, &b| neutral[b][2].total_cmp(&neutral[a][2]));
        let extreme = |low, high, sign: f32| {
            centre
                .iter()
                .copied()
                .filter(|&i| (low..high).contains(&neutral[i][2]))
                .max_by(|&a, &b| (sign * neutral[a][1]).total_cmp(&(sign * neutral[b][1])))
        };
        let tip = extreme(-0.85, 0.3, 1.0)?;
        let at = centre.iter().position(|&i| i == tip)?;
        let ridge = centre.get(at.checked_sub(3)?..at + 4)?.try_into().ok()?;
        let chin = extreme(-5.15, -4.30, 1.0)?;
        // The most projecting point and the lower edge move independently when the chin scales.
        let chin_bottom = (0..neutral.len())
            .filter(|&i| neutral[i][0].abs() < 0.08 && (6.15..7.7).contains(&neutral[i][1]))
            .min_by(|&a, &b| neutral[a][2].total_cmp(&neutral[b][2]))?;
        let fold = extreme(-4.0, -3.32, -1.0)?;
        let lips = [extreme(-2.28, -1.86, 1.0)?, extreme(-3.2, -2.58, 1.0)?];
        let front = triangles
            .iter()
            .copied()
            .filter(|t| {
                t.iter().any(|&i| {
                    let [x, y, z] = neutral[i];
                    (y > 4.0 && x.abs() < 3.7 && (-2.5..3.9).contains(&z)) || (y > 1.6 && x.abs() < 0.45 && (-9.8..-3.0).contains(&z))
                })
            })
            .collect();
        let mut jaw: Vec<_> = triangles
            .iter()
            .flat_map(|&[a, b, c]| [[a, b], [b, c], [c, a]])
            .filter(|edge| edge.iter().any(|&i| neutral[i][0].abs() > 1.5 && neutral[i][1] > 1.0 && (-6.0..2.0).contains(&neutral[i][2])))
            .map(|[a, b]| [a.min(b), a.max(b)])
            .collect();
        jaw.sort_unstable();
        jaw.dedup();
        Some(Self { neutral, front, jaw, ridge, chin, chin_bottom, fold, lips })
    }

    fn deform(&self, offsets: &[Point]) -> Vec<Point> {
        self.neutral
            .iter()
            .enumerate()
            .map(|(i, &v)| match offsets.get(i) {
                Some(d) => std::array::from_fn(|k| v[k] + d[k]),
                None => v,
            })
            .collect()
    }

    fn outline(&self, points: &[Point], z: f32, [across, ahead]: [f32; 2]) -> Option<(f32, Sample)> {
        self.jaw
            .iter()
            .filter_map(|&[i, j]| {
                let (a, b) = (points[i], points[j]);
                if (a[2] > z) == (b[2] > z) {
                    return None;
                }
                let edge = sub(b, a);
                let t = (z - a[2]) / edge[2];
                if a[1] + edge[1] * t < 3.0 {
                    return None;
                }
                let reach = |v: Point| across * v[0] + ahead * v[1];
                let normal = [across, ahead, -reach(edge) / edge[2]];
                Some((reach(a) + reach(edge) * t, Sample { tri: [i, j, j], bary: [1.0 - t, t, 0.0], normal }))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
    }

    fn depth(&self, points: &[Point], x: f32, z: f32) -> Option<(f32, Sample)> {
        self.sample(points, [x, 0.0, z], [0.0, 1.0, 0.0])
    }

    // Oblique slices cross both the nearly horizontal underside and the vertical throat.
    fn under_chin(&self, points: &[Point], y: f32) -> Option<(f32, Sample)> {
        self.sample(points, [0.0, y, -6.0], [0.0, 0.6, -0.8])
    }

    fn sample(&self, points: &[Point], origin: Point, direction: Point) -> Option<(f32, Sample)> {
        let (distance, tri) = self
            .front
            .iter()
            .filter_map(|&tri| {
                let face = tri.map(|i| points[i]);
                line_meets_triangle(origin, direction, face).map(|t| (t, tri))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))?;
        let [a, b, c] = tri.map(|i| points[i]);
        let normal = cross(sub(b, a), sub(c, a));
        let point = std::array::from_fn(|i| origin[i] + distance * direction[i]);
        let bary = super::super::closest_on_triangle(point, [a, b, c]);
        let projection = dot(normal, direction);
        Some((distance, Sample { tri, bary, normal: normal.map(|v| v / projection) }))
    }
}

// At a fixed slice a moving surface slides through the sample. Its first-order depth change
// is the displacement along the normal divided by the normal's depth component.
struct Sample {
    tri: Triangle,
    bary: Point,
    normal: Point,
}

impl Sample {
    fn change(&self, column: &[f32]) -> f32 {
        let at = |i: usize| {
            let v = self.tri[i] * 3;
            self.bary[i] * dot(self.normal, [column[v], column[v + 1], column[v + 2]])
        };
        at(0) + at(1) + at(2)
    }
}

pub(super) struct Profiles {
    original: Profile,
    head: Profile,
    groups: Vec<Vec<usize>>,
    surface: Vec<Triangle>,
    gram: Vec<f64>,
    visible: Vec<Vec<(usize, f64)>>,
}

impl ChargenModel {
    pub(in super::super) fn with_profiles(mut self, source: HeadMesh, target: &HeadMesh) -> Result<Self, ConversionError> {
        let rows: Vec<_> = self.head_index.iter().map(|&i| target.0[i]).collect();
        let row = nearest_vertices(&target.0, &rows, "profile samples")?;
        let surface: Vec<_> = target.1.iter().map(|t| t.map(|i| row[i])).collect();
        if let (Some(original), Some(head)) = (Profile::new(source), Profile::new((rows, surface.clone()))) {
            let mut groups: Vec<Vec<usize>> = Vec::new();
            for (i, &param) in self.params.iter().enumerate() {
                let local = match param {
                    Param::Preset { group, .. } => matches!(group, EYES | NOSE),
                    Param::Slider { key, .. } => !matches!(key, 921646200 | 921646364),
                    Param::Region { id, .. } => self.profile_regions.iter().any(|&(region, _)| id == region),
                };
                if local {
                    if let Some(g) = groups.last_mut().filter(|g| self.params[g[0]].rival(param)) {
                        g.push(i);
                    } else {
                        groups.push(vec![i]);
                    }
                }
            }
            let n = self.params.len();
            let mut gram = self.gram.clone();
            self.add_region_curvature(&mut gram, PROFILE_CURVATURE, true);
            let mut visible = vec![Vec::new(); n];
            let mut nonzero = Vec::with_capacity(n);
            for row in 0..head.neutral.len() {
                if self.hidden[row] || self.neck[row] > 0.0 {
                    continue;
                }
                for k in row * 3..row * 3 + 3 {
                    nonzero.clear();
                    for (i, column) in self.columns.iter().enumerate() {
                        let value = f64::from(column[k]);
                        if value != 0.0 {
                            nonzero.push((i, value));
                            visible[i].push((k, SURFACE_WEIGHT * value));
                        }
                    }
                    for &(i, a) in &nonzero {
                        for &(j, b) in &nonzero {
                            gram[i * n + j] += SURFACE_WEIGHT * a * b;
                        }
                    }
                }
            }
            self.profiles = Some(Profiles { original, head, groups, surface, gram, visible });
        }
        Ok(self)
    }
}

struct Objective<'a> {
    model: &'a ChargenModel,
    gram: Vec<f64>,
    residual: Vec<f64>,
    row: Vec<(usize, f64)>,
}

impl Objective<'_> {
    fn observe(&mut self, weight: f64, error: f32, derivative: impl Fn(&[f32]) -> f32) {
        self.row.clear();
        for (i, col) in self.model.columns.iter().enumerate() {
            let d = derivative(col);
            if d != 0.0 {
                self.row.push((i, f64::from(d)));
            }
        }
        let n = self.residual.len();
        for &(i, a) in &self.row {
            self.residual[i] += weight * a * f64::from(error);
            for &(j, b) in &self.row {
                self.gram[i * n + j] += weight * a * b;
            }
        }
    }

    // Minimize over the whole preset group or both signs of a slider at once: the largest weight in the relaxed fit need not be the best preset.
    fn solve(&mut self, groups: &[Vec<usize>], upper: &[f64], weights: &mut [f64]) {
        let n = weights.len();
        for _ in 0..SWEEPS {
            let mut moved = 0.0_f64;
            for group in groups {
                let old = group.iter().copied().find(|&i| weights[i] > 0.0).unwrap_or(group[0]);
                let previous = weights[old];
                let mut best = (old, 0.0, 0.0);
                for &j in group {
                    let limit = upper[j];
                    let rhs = self.residual[j] + previous * self.gram[old * n + j];
                    let diag = self.gram[j * n + j];
                    let value = (rhs / diag).clamp(0.0, limit);
                    let gain = value * (2.0 * rhs - diag * value);
                    if gain > best.2 {
                        best = (j, value, gain);
                    }
                }
                let (chosen, value, _) = best;
                let step = if old == chosen { (value - previous).abs() } else { value.max(previous) };
                if step < 1e-9 {
                    continue;
                }
                weights[old] = 0.0;
                weights[chosen] = value;
                moved = moved.max(step);
                for (k, r) in self.residual.iter_mut().enumerate() {
                    *r += previous * self.gram[old * n + k] - value * self.gram[chosen * n + k];
                }
            }
            if moved < 1e-6 {
                break;
            }
        }
    }
}

impl Profiles {
    fn shape(&self, model: &ChargenModel, weights: &[f64], face: &mut [Point]) {
        face.copy_from_slice(&self.head.neutral);
        for (&weight, column) in weights.iter().zip(&model.columns).filter(|(w, _)| **w >= super::MIN_WEIGHT) {
            for (p, d) in face.iter_mut().zip(column.chunks_exact(3)) {
                for k in 0..3 {
                    p[k] += weight as f32 * d[k];
                }
            }
        }
    }

    pub(super) fn refine(&self, model: &ChargenModel, source: &[Point], target: &[f32], rhs: &[f64], upper: &[f64], weights: &mut [f64]) {
        let original = self.original.deform(source);
        let initial = weights.to_vec();
        let mut baseline = self.head.neutral.clone();
        self.shape(model, weights, &mut baseline);
        let mut face = baseline.clone();
        let n = weights.len();
        let rhs: Vec<_> =
            rhs.iter().zip(&self.visible).map(|(&b, column)| b + column.iter().map(|&(k, w)| w * f64::from(target[k])).sum::<f64>()).collect();
        let mut loss = Objective { model, gram: self.gram.clone(), residual: vec![0.; n], row: Vec::with_capacity(n) };
        // Relinearize the cross sections once after the nose and jaw have moved.
        for pass in 0..2 {
            let mut chin_height = original[self.original.chin_bottom][2];
            if pass > 0 {
                if let Some(i) = model.neck_fill {
                    self.fit_neck(model, i, &original, &mut face, weights);
                    // The neck also moves the skin under the chin. Refit jaw width
                    // without making the chin bone lift to cancel that displacement.
                    chin_height += (weights[i] - initial[i]) as f32 * model.columns[i][3 * self.head.chin_bottom + 2];
                }
                self.shape(model, weights, &mut face);
                loss.gram.copy_from_slice(&self.gram);
            }
            for (i, row) in self.gram.chunks_exact(n).enumerate() {
                loss.residual[i] = rhs[i] - row.iter().zip(weights.iter()).map(|(g, x)| g * x).sum::<f64>() + 4.0 * (initial[i] - weights[i]);
                loss.gram[i * n + i] += 4.0;
            }
            self.landmarks(&mut loss, &original, &face, target, chin_height);
            self.contours(&mut loss, &original, &face);
            self.nose_surface(&mut loss, &original, &face);
            loss.solve(&self.groups, upper, weights);
        }
        for _ in 0..3 {
            self.shape(model, weights, &mut face);
            if !self.prevent_folds(&mut loss, &baseline, &face) {
                break;
            }
            loss.solve(&self.groups, upper, weights);
        }
    }

    // A joint solve can fill the throat by lifting the chin and moving the lower lip.
    // Hold the face fixed and use only FO4's neck translation for this adjustment.
    fn fit_neck(&self, model: &ChargenModel, i: usize, original: &[Point], face: &mut [Point], weights: &mut [f64]) {
        if model.params.iter().enumerate().any(|(j, &p)| j != i && p.rival(model.params[i]) && weights[j] > 0.0) {
            return;
        }
        // The neutral heads have different throats. Limit the correction by the extra
        // volume on the source NPC so the neutral difference cannot thicken lean faces.
        let src = &self.original;
        let fullness =
            [4.2, 4.8, 5.4].into_iter().filter_map(|y| Some(src.under_chin(original, y)?.0 - src.under_chin(&src.neutral, y)?.0)).sum::<f32>() / 3.0;
        if fullness <= 0.0 {
            return;
        }
        let start = weights[i];
        let limit = (start + 4.0 * f64::from(fullness)).min(super::REGION_LIMIT);
        for _ in 0..2 {
            self.shape(model, weights, face);
            let (mut rhs, mut diag) = (0.0, 0.0);
            for y in [3.05, 3.6, 4.2, 4.8, 5.4, 6.0] {
                let Some((want, _)) = src.under_chin(original, y) else { continue };
                let Some((actual, hit)) = self.head.under_chin(face, y) else { continue };
                let d = hit.change(&model.columns[i]);
                let scale = dot(hit.normal, hit.normal);
                rhs += d * (want - actual) / scale;
                diag += d * d / scale;
            }
            if diag > 0.0 {
                weights[i] = (weights[i] + f64::from(rhs / diag)).clamp(start, limit);
            }
        }
    }

    // A large motion can turn a thin strip at a nostril or lid inside out. Constrain only compressed triangles, by the derivative
    // of signed area in the original tangent plane.
    fn prevent_folds(&self, loss: &mut Objective<'_>, baseline: &[Point], face: &[Point]) -> bool {
        let mut changed = false;
        for &[i, j, k] in &self.surface {
            let normal = cross(sub(baseline[j], baseline[i]), sub(baseline[k], baseline[i]));
            let (u, v) = (sub(face[j], face[i]), sub(face[k], face[i]));
            let area = dot(normal, normal);
            if area < 1e-10 {
                continue;
            }
            let ratio = dot(cross(u, v), normal) / area;
            if ratio >= 0.15 {
                continue;
            }
            changed = true;
            loss.observe(1000.0, 0.25 - ratio, |c| {
                let at = |r: usize| [c[3 * r], c[3 * r + 1], c[3 * r + 2]];
                (dot(cross(sub(at(j), at(i)), v), normal) + dot(cross(u, sub(at(k), at(i))), normal)) / area
            });
        }
        changed
    }

    fn landmarks(&self, loss: &mut Objective<'_>, original: &[Point], face: &[Point], target: &[f32], chin_height: f32) {
        let model = loss.model;
        for lid in &model.eyes.lids {
            for axis in [0, 2] {
                let position = |&i: &usize| self.head.neutral[i][axis];
                let Some(&lo) = lid.iter().min_by(|a, b| position(a).total_cmp(&position(b))) else { continue };
                let hi = *lid.iter().max_by(|a, b| position(a).total_cmp(&position(b))).unwrap();
                let desired = |&i: &usize| position(&i) + target[i * 3 + axis];
                let low = lid.iter().map(desired).fold(f32::INFINITY, f32::min);
                let high = lid.iter().map(desired).fold(f32::NEG_INFINITY, f32::max);
                let a = lo * 3 + axis;
                let b = hi * 3 + axis;
                loss.observe(if axis == 2 { 3800.0 } else { 2200.0 }, high - low - (face[hi][axis] - face[lo][axis]), |c| c[b] - c[a]);
                loss.observe(1500.0, high + low - face[hi][axis] - face[lo][axis], |c| c[a] + c[b]);
            }
        }

        let (src, dst) = (&self.original, &self.head);
        for (k, (&i, &j)) in src.ridge.iter().zip(&dst.ridge).enumerate() {
            for axis in [1, 2] {
                loss.observe(if k == 3 { 5300.0 } else { 150.0 }, original[i][axis] - face[j][axis], |c| c[3 * j + axis]);
            }
        }
        let (tip, above) = (dst.ridge[3], dst.ridge[2]);
        // Keep the crest ahead of the bridge and preserve the lift over the underside.
        let projection = original[src.ridge[3]][1] - original[src.ridge[2]][1];
        loss.observe(12000.0, projection.max(0.065) - (face[tip][1] - face[above][1]), |c| c[3 * tip + 1] - c[3 * above + 1]);
        let rise = original[src.ridge[3]][2] - original[src.ridge[5]][2];
        loss.observe(2600.0, rise - (face[tip][2] - face[dst.ridge[5]][2]), |c| c[3 * tip + 2] - c[3 * dst.ridge[5] + 2]);
        for (i, j) in src.lips.into_iter().zip(dst.lips) {
            loss.observe(850.0, original[i][1] - face[j][1], |c| c[3 * j + 1]);
        }
        loss.observe(9500.0, chin_height - face[dst.chin_bottom][2], |c| c[3 * dst.chin_bottom + 2]);
        for (i, j) in [(src.chin, dst.chin), (src.fold, dst.fold)] {
            // A one-sided triangle normal at the midline can trade depth for a sideways shift.
            for axis in [0, 1] {
                loss.observe(4800.0, original[i][axis] - face[j][axis], |c| c[3 * j + axis]);
            }
            loss.observe(860.0, original[i][2] - face[j][2], |c| c[3 * j + 2]);
        }
        let chin = original[src.chin][1] - original[src.fold][1];
        loss.observe(4800.0, chin - (face[dst.chin][1] - face[dst.fold][1]), |c| c[3 * dst.chin + 1] - c[3 * dst.fold + 1]);
    }

    fn nose_surface(&self, loss: &mut Objective<'_>, original: &[Point], face: &[Point]) {
        let (src, dst) = (&self.original, &self.head);
        // A tip and several matching widths can still hide a bump between them.
        // Match both depth and the change in depth between neighbouring samples.
        let mut section = |samples: &[(f32, f32)], weight: f64, slope_weight: f64| {
            let mut last: Option<(Sample, f32, f32)> = None;
            for &(x, z) in samples {
                let (Some((want, _)), Some((actual, hit))) = (src.depth(original, x, z), dst.depth(face, x, z)) else {
                    last = None;
                    continue;
                };
                let error = want - actual;
                let scale = dot(hit.normal, hit.normal);
                loss.observe(weight / f64::from(scale), error, |c| hit.change(c));
                if let Some((previous, prev_error, prev_scale)) = last {
                    let delta = error - prev_error;
                    // Penalize only excess rise out of the crease; real folds stay.
                    let crease = (1.85..=2.75).contains(&x.abs()) && z < 0.3 && delta < 0.0;
                    let w = slope_weight + if crease { 2100.0 } else { 0.0 };
                    loss.observe(w / f64::from(scale.max(prev_scale)), delta, |c| hit.change(c) - previous.change(c));
                }
                last = Some((hit, error, scale));
            }
        };
        let tip = original[src.ridge[3]][2];
        let bridge = [0.27, 0.52, 0.78, 1.02, 1.3, 1.6, 1.95, 2.3, 2.65, 3.0, 3.3].map(|dz| (0.0, tip + dz));
        section(&bridge, 850.0, 1700.0);
        for side in [-1.0, 1.0] {
            for z in [-1.5, -1.05, -0.65, -0.3, 0.1, 0.55, 0.95] {
                let cheek = [1.15, 1.5, 1.85, 2.25, 2.75, 3.3].map(|x| (side * x, z));
                section(&cheek, 85.0, 255.0);
            }
        }
    }

    fn contours(&self, loss: &mut Objective<'_>, original: &[Point], face: &[Point]) {
        let (src, dst) = (&self.original, &self.head);
        let [turned, ahead] = THREE_QUARTER;
        let front = [0.0, -0.4, -1.5, -2.5, -2.9, -3.2, -3.5, -3.8, -4.1, -4.4].map(|z| (z, [1.0, 0.0]));
        let three_quarter = [1.5, 1.0, 0.5, 0.0, -0.5, -1.0, -2.0].map(|z| (z, [turned, ahead]));
        for (z, [across, ahead]) in front.into_iter().chain(three_quarter) {
            for side in [-across, across] {
                let view = [side, ahead];
                if let (Some((want, _)), Some((at, p))) = (src.outline(original, z, view), dst.outline(face, z, view)) {
                    loss.observe(800.0 / f64::from(dot(p.normal, p.normal)), want - at, |c| p.change(c));
                }
            }
        }

        // A landmark can move vertically and leave a flat profile at the intended height.
        let depth_error = |z| {
            let (wanted, _) = src.depth(original, 0.0, z)?;
            let (actual, hit) = dst.depth(face, 0.0, z)?;
            Some((wanted - actual, hit))
        };
        if let (Some((chin, a)), Some((fold, b))) = (depth_error(-5.2), depth_error(-4.0)) {
            let slope = f64::from(dot(a.normal, a.normal).max(dot(b.normal, b.normal)));
            loss.observe(1200.0 / slope, chin, |c| a.change(c));
            loss.observe(1200.0 / slope, fold, |c| b.change(c));
            loss.observe(6800.0 / slope, chin - fold, |c| a.change(c) - b.change(c));
        }

        // At a fixed height measure width relative to the drop from the bridge to the cheek.
        // Absolute depth alone lets wider, flatter noses stand in for a projected tip.
        for dz in [-1.1, -0.7, -0.1, 0.0, 0.18, 0.85, 1.25] {
            let z = original[src.ridge[3]][2] + dz;
            let Some((centre, _)) = src.depth(original, 0.0, z) else { continue };
            let Some((front, mid)) = dst.depth(face, 0.0, z) else { continue };
            // Below the tip the nostrils interrupt the width samples. Fit only the midline there.
            if dz < -0.5 {
                loss.observe(900.0 / f64::from(dot(mid.normal, mid.normal)), centre - front, |c| mid.change(c));
                continue;
            }
            loss.observe(250.0, centre - front, |c| mid.change(c));
            for side in [-1.0, 1.0] {
                let Some((outer, _)) = src.depth(original, side * 2.0, z) else { continue };
                let Some((back, edge)) = dst.depth(face, side * 2.0, z) else { continue };
                if centre - outer < 0.3 {
                    continue;
                }
                for fraction in [0.5, 0.8] {
                    if dz > 0.4 && fraction > 0.5 {
                        continue;
                    }
                    let y = centre + fraction * (outer - centre);
                    let x = src
                        .front
                        .iter()
                        .filter_map(|t| line_meets_triangle([0., y, z], [side, 0., 0.], t.map(|i| original[i])))
                        .filter(|&x| x > 0.0 && x < 1.8)
                        .fold(f32::INFINITY, f32::min);
                    if !x.is_finite() {
                        continue;
                    }
                    let Some((depth, p)) = dst.depth(face, x * side, z) else { continue };
                    let w = 125.0 / f64::from(dot(p.normal, p.normal));
                    loss.observe(w, y - depth, |c| p.change(c));
                    let width_weight = if fraction > 0.5 || dz > 0.8 { 65.0 } else { 36.0 };
                    loss.observe(width_weight * w, front + fraction * (back - front) - depth, |c| {
                        p.change(c) - (1.0 - fraction) * mid.change(c) - fraction * edge.change(c)
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sliding_surface_changes_depth_even_under_a_sideways_motion() {
        let hit = Sample { tri: [0, 1, 2], bary: [0.25, 0.5, 0.25], normal: [-2.0, 1.0, 0.0] };
        assert_eq!(hit.change(&[1.0, 2.0, 0.0, 1.0, 2.0, 0.0, 1.0, 2.0, 0.0]), 0.0);
        assert_eq!(hit.change(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]), -1.0);
    }

    /// Ringo's coefficients on top of his race's. Fitted to the front and side outlines alone, his cheekbones stood 0.25-0.33 outside FNV's at eye level.
    #[test]
    fn cheekbones_stay_on_the_fnv_faces_three_quarter_outline() {
        use super::super::super as face;
        use super::super::tests::{displacement, fo4_extracted};
        use std::path::Path;
        let Some(root) = fo4_extracted() else { return };
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let fnv = std::env::var_os("FONV_EXTRACTED_DIR").map_or_else(|| crate_dir.join("../../extracted/fnv"), Into::into);
        let fnv_head = fnv.join("meshes/characters/head/headhuman.nif");
        if !fnv_head.with_extension("tri").is_file() {
            return;
        }
        let mesh = face::load_fo4_head_mesh(&root.join(super::super::CHARACTER_ASSETS).join("basemalehead.nif")).unwrap();
        let shipped = face::Correspondence::load(&crate_dir.join("src/phase/resources/face/fnv_to_fo4_correspondence_male.npz")).unwrap();
        let (model, correspondence, race_head) =
            face::morph_fit_inputs(&root, &[fnv.as_path()], face::RaceClass::HumanMale, &mesh, &shipped).unwrap();
        let neutral = face::parse_tri_neutral_vertices(&fnv_head.with_extension("tri")).unwrap();
        let frame = face::fit_head_frame(&shipped.interpolate(&neutral).unwrap(), &mesh.0);
        let fggs = "9E13683F4F8E2F3F2B64EC3EEEDE8ABECCD7D9BE384B4B3D4036C93F48BE57BE313FABBEDD1F883F9ADC113FDC18803E3F71F33EC5151A40B8A5733F\
                    5D9A14BE208948BDBA7369BFA10D353FEA12D73F71CB0ABFBCB30A3F9AD415C0F07F07403DDFF13F70D9863F7B0E23C0B58DFE3F9CEB6FBF2A636F3E\
                    36751640DCFC4CBF089387BF2F6922C0DCA86FC0F5558440E639AA3FB82A9E3EE8B2803E81591C40588239C019E74E4054611BC0DA050D40B6FA8FBF\
                    F87973BFF4D6C23F7C13E1BFB2BE47C09E86FB3E";
        let mut coefficients: Vec<f32> = (0..fggs.len())
            .step_by(8)
            .map(|at| f32::from_le_bytes(std::array::from_fn(|byte| u8::from_str_radix(&fggs[at + byte * 2..at + byte * 2 + 2], 16).unwrap())))
            .collect();
        coefficients.resize(80, 0.0);
        let (deviation, source) = face::fo4_morph_face_offsets(&fnv_head, &coefficients, &frame, &correspondence, &mut Default::default()).unwrap();
        let offsets: Vec<Point> = deviation.iter().zip(&race_head).map(|(npc, race)| std::array::from_fn(|k| npc[k] + race[k])).collect();
        let moved = displacement(&model, &model.fit_face(&offsets, &source));

        let Profiles { original, head, .. } = model.profiles.as_ref().unwrap();
        let fnv_face = original.deform(&source);
        let fitted = head.deform(&moved.chunks_exact(3).map(|d| [d[0], d[1], d[2]]).collect::<Vec<_>>());
        let [across, ahead] = THREE_QUARTER;
        for z in [1.0, 1.5] {
            for view in [[-across, ahead], [across, ahead]] {
                let over = head.outline(&fitted, z, view).unwrap().0 - original.outline(&fnv_face, z, view).unwrap().0;
                assert!(over < 0.2, "the cheekbone stands {over:.2} outside FNV's at z {z}");
            }
        }
    }
}
