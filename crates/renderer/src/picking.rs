//! Mesh picking: ray unprojection, vertex/face/surface picks, BVH for large meshes.
//! All arithmetic is f64 over f32 vertex data.

use glam::{DVec3, Mat4, Vec4};

const EPS: f64 = 1e-6;
const BVH_THRESHOLD: usize = 1000;
const BVH_LEAF_SIZE: usize = 32;

pub type Triangle = [u32; 3];

fn to_d(v: &[f32; 3]) -> DVec3 {
    DVec3::new(f64::from(v[0]), f64::from(v[1]), f64::from(v[2]))
}

/// Viewport-local pixels (0,0 = top-left) to a world-space ray `(origin, unit direction)`.
pub fn unproject_ray(
    screen_x: f32,
    screen_y: f32,
    viewport_width: f32,
    viewport_height: f32,
    view: &Mat4,
    proj: &Mat4,
) -> (DVec3, DVec3) {
    let ndc_x = (screen_x / viewport_width.max(1.0)) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen_y / viewport_height.max(1.0)) * 2.0;
    let inv_vp = (*proj * *view).inverse();
    let near = inv_vp * Vec4::new(ndc_x, ndc_y, -1.0, 1.0);
    let far = inv_vp * Vec4::new(ndc_x, ndc_y, 1.0, 1.0);
    let near = near / near.w;
    let far = far / far.w;
    let origin = near.truncate().as_dvec3();
    let mut direction = far.truncate().as_dvec3() - origin;
    let length = direction.length();
    if length > EPS {
        direction /= length;
    }
    (origin, direction)
}

/// Nearest in-front vertex within `radius` (world-space perpendicular distance) of the ray.
pub fn pick_vertex(
    origin: DVec3,
    direction: DVec3,
    vertices: &[[f32; 3]],
    radius: f64,
) -> Option<usize> {
    let radius_sq = radius * radius;
    let mut best: Option<(usize, f64)> = None;
    for (i, v) in vertices.iter().enumerate() {
        let p = to_d(v);
        let t = (p - origin).dot(direction);
        let diff = p - (origin + t * direction);
        if t > EPS && diff.length_squared() < radius_sq && best.is_none_or(|(_, bt)| t < bt) {
            best = Some((i, t));
        }
    }
    best.map(|(i, _)| i)
}

/// Moller-Trumbore hit: `(t, u, v)` or `None`.
fn intersect(origin: DVec3, direction: DVec3, tri: [DVec3; 3]) -> Option<(f64, f64, f64)> {
    let edge1 = tri[1] - tri[0];
    let edge2 = tri[2] - tri[0];
    let h = direction.cross(edge2);
    let a = edge1.dot(h);
    if a.abs() <= EPS {
        return None;
    }
    let f = 1.0 / a;
    let s = origin - tri[0];
    let u = f * s.dot(h);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(edge1);
    let v = f * q.dot(direction);
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = f * edge2.dot(q);
    (t > EPS).then_some((t, u, v))
}

fn tri_points(vertices: &[[f32; 3]], tri: &Triangle) -> [DVec3; 3] {
    tri.map(|i| to_d(&vertices[i as usize]))
}

fn closest_hit(
    origin: DVec3,
    direction: DVec3,
    vertices: &[[f32; 3]],
    triangles: &[Triangle],
    candidates: impl Iterator<Item = usize>,
) -> Option<(usize, DVec3)> {
    let mut best: Option<(usize, f64, f64, f64)> = None;
    for idx in candidates {
        if let Some((t, u, v)) = intersect(origin, direction, tri_points(vertices, &triangles[idx]))
            && best.is_none_or(|(_, bt, _, _)| t < bt)
        {
            best = Some((idx, t, u, v));
        }
    }
    best.map(|(idx, _, u, v)| (idx, DVec3::new(1.0 - u - v, u, v)))
}

/// Closest hit as `(triangle_index, [1-u-v, u, v])`.
pub fn pick_face(
    origin: DVec3,
    direction: DVec3,
    vertices: &[[f32; 3]],
    triangles: &[Triangle],
) -> Option<(usize, DVec3)> {
    closest_hit(origin, direction, vertices, triangles, 0..triangles.len())
}

fn surface_point(
    vertices: &[[f32; 3]],
    triangles: &[Triangle],
    (tri_idx, bary): (usize, DVec3),
) -> (DVec3, usize) {
    let [v0, v1, v2] = tri_points(vertices, &triangles[tri_idx]);
    (bary.x * v0 + bary.y * v1 + bary.z * v2, tri_idx)
}

/// `(hit_point, triangle_index)` where the ray meets the mesh.
pub fn pick_surface_point(
    origin: DVec3,
    direction: DVec3,
    vertices: &[[f32; 3]],
    triangles: &[Triangle],
) -> Option<(DVec3, usize)> {
    pick_face(origin, direction, vertices, triangles)
        .map(|hit| surface_point(vertices, triangles, hit))
}

struct BvhNode {
    min: DVec3,
    max: DVec3,
    children: Option<Box<(BvhNode, BvhNode)>>,
    tri_indices: Vec<usize>,
}

struct TriBounds {
    min: Vec<DVec3>,
    max: Vec<DVec3>,
    centroid: Vec<DVec3>,
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    }
}

fn build_bvh(bounds: &TriBounds, indices: Vec<usize>) -> BvhNode {
    let mut min = DVec3::splat(f64::INFINITY);
    let mut max = DVec3::splat(f64::NEG_INFINITY);
    for &i in &indices {
        min = min.min(bounds.min[i]);
        max = max.max(bounds.max[i]);
    }
    let leaf = |tri_indices| BvhNode { min, max, children: None, tri_indices };
    if indices.len() <= BVH_LEAF_SIZE {
        return leaf(indices);
    }
    let extent = max - min;
    let axis = if extent.x >= extent.y && extent.x >= extent.z {
        0
    } else if extent.y >= extent.z {
        1
    } else {
        2
    };
    let mut values: Vec<f64> = indices.iter().map(|&i| bounds.centroid[i][axis]).collect();
    let split = median(&mut values);
    let (left, right): (Vec<usize>, Vec<usize>) =
        indices.iter().partition(|&&i| bounds.centroid[i][axis] <= split);
    if left.is_empty() || right.is_empty() {
        return leaf(indices);
    }
    BvhNode {
        min,
        max,
        children: Some(Box::new((build_bvh(bounds, left), build_bvh(bounds, right)))),
        tri_indices: Vec::new(),
    }
}

fn ray_hits_aabb(origin: DVec3, inv_dir: DVec3, min: DVec3, max: DVec3) -> bool {
    let t1 = (min - origin) * inv_dir;
    let t2 = (max - origin) * inv_dir;
    let exit = t1.max(t2).min_element();
    t1.min(t2).max_element() <= exit && exit >= 0.0
}

fn collect_candidates(node: &BvhNode, origin: DVec3, inv_dir: DVec3, out: &mut Vec<usize>) {
    if !ray_hits_aabb(origin, inv_dir, node.min, node.max) {
        return;
    }
    match &node.children {
        None => out.extend_from_slice(&node.tri_indices),
        Some(children) => {
            collect_candidates(&children.0, origin, inv_dir, out);
            collect_candidates(&children.1, origin, inv_dir, out);
        }
    }
}

/// Cached mesh picker; builds a BVH above 1000 triangles.
#[derive(Default)]
pub struct MeshPicker {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<Triangle>,
    bvh: Option<BvhNode>,
}

impl MeshPicker {
    pub fn new(vertices: &[[f32; 3]], triangles: &[Triangle]) -> Self {
        let mut picker = Self::default();
        picker.set_mesh(vertices, triangles);
        picker
    }

    pub fn set_mesh(&mut self, vertices: &[[f32; 3]], triangles: &[Triangle]) {
        self.vertices = vertices.to_vec();
        self.triangles = triangles.to_vec();
        self.bvh = (triangles.len() > BVH_THRESHOLD).then(|| self.build());
    }

    fn build(&self) -> BvhNode {
        let mut bounds = TriBounds { min: Vec::new(), max: Vec::new(), centroid: Vec::new() };
        for tri in &self.triangles {
            let [a, b, c] = tri_points(&self.vertices, tri);
            bounds.min.push(a.min(b).min(c));
            bounds.max.push(a.max(b).max(c));
            bounds.centroid.push((a + b + c) / 3.0);
        }
        build_bvh(&bounds, (0..self.triangles.len()).collect())
    }

    pub fn pick_vertex(&self, origin: DVec3, direction: DVec3, radius: f64) -> Option<usize> {
        pick_vertex(origin, direction, &self.vertices, radius)
    }

    pub fn pick_face(&self, origin: DVec3, direction: DVec3) -> Option<(usize, DVec3)> {
        let Some(root) = &self.bvh else {
            return pick_face(origin, direction, &self.vertices, &self.triangles);
        };
        let inv_dir = direction.to_array().map(|d| {
            if d.abs() > EPS {
                1.0 / d
            } else if d >= 0.0 {
                1e18
            } else {
                -1e18
            }
        });
        let mut candidates = Vec::new();
        collect_candidates(root, origin, DVec3::from_array(inv_dir), &mut candidates);
        closest_hit(origin, direction, &self.vertices, &self.triangles, candidates.into_iter())
    }

    pub fn pick_surface_point(&self, origin: DVec3, direction: DVec3) -> Option<(DVec3, usize)> {
        self.pick_face(origin, direction)
            .map(|hit| surface_point(&self.vertices, &self.triangles, hit))
    }
}
