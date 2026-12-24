//! Triangle BVH answering the one question placement asks: where does the segment from `a` to `b` first meet a
//! surface. Faces hit from either side, as a Havok pick against a mesh shape does.

type V3 = [f32; 3];

struct Node {
    lo: V3,
    hi: V3,
    /// Leaf: triangles `start..start + count` of `order`; inner (count 0): children at `start`, `start + 1`.
    start: u32,
    count: u32,
}

pub struct Bvh {
    tris: Vec<[V3; 3]>,
    nodes: Vec<Node>,
    order: Vec<u32>,
    /// Per triangle (input order): the caller's label, e.g. a world bake's class and ref.
    tags: Vec<u32>,
}

const LEAF: usize = 4;

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Bvh {
    pub fn new(tris: Vec<[V3; 3]>) -> Self {
        let tags = vec![0; tris.len()];
        Self::with_tags(tris, tags)
    }

    pub fn with_tags(tris: Vec<[V3; 3]>, tags: Vec<u32>) -> Self {
        let centres: Vec<V3> = tris.iter().map(|t| std::array::from_fn(|a| (t[0][a] + t[1][a] + t[2][a]) / 3.0)).collect();
        let mut bvh = Self { order: (0..tris.len() as u32).collect(), tris, nodes: Vec::new(), tags };
        if !bvh.tris.is_empty() {
            bvh.nodes.push(Node { lo: [0.0; 3], hi: [0.0; 3], start: 0, count: bvh.tris.len() as u32 });
            let mut stack = vec![0usize];
            while let Some(node) = stack.pop() {
                let (start, count) = (bvh.nodes[node].start as usize, bvh.nodes[node].count as usize);
                let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
                for &t in &bvh.order[start..start + count] {
                    for p in &bvh.tris[t as usize] {
                        for a in 0..3 {
                            lo[a] = lo[a].min(p[a]);
                            hi[a] = hi[a].max(p[a]);
                        }
                    }
                }
                bvh.nodes[node].lo = lo;
                bvh.nodes[node].hi = hi;
                if count <= LEAF {
                    continue;
                }
                let ext = sub(hi, lo);
                let axis = if ext[0] >= ext[1] && ext[0] >= ext[2] { 0 } else if ext[1] >= ext[2] { 1 } else { 2 };
                let mid = count / 2;
                bvh.order[start..start + count]
                    .select_nth_unstable_by(mid, |&a, &b| centres[a as usize][axis].total_cmp(&centres[b as usize][axis]));
                let first = bvh.nodes.len();
                bvh.nodes.push(Node { lo, hi, start: start as u32, count: mid as u32 });
                bvh.nodes.push(Node { lo, hi, start: (start + mid) as u32, count: (count - mid) as u32 });
                bvh.nodes[node].start = first as u32;
                bvh.nodes[node].count = 0;
                stack.push(first);
                stack.push(first + 1);
            }
        }
        bvh
    }

    pub fn first_hit(&self, from: V3, to: V3) -> Option<f32> {
        let delta = sub(to, from);
        let length = dot(delta, delta).sqrt();
        if self.nodes.is_empty() || !(length > 0.0) {
            return None;
        }
        let dir = delta.map(|c| c / length);
        let inv = dir.map(|c| 1.0 / c);
        let mut best = length;
        let mut hit = false;
        let mut stack = vec![0u32];
        while let Some(n) = stack.pop() {
            let node = &self.nodes[n as usize];
            let (mut t0, mut t1) = (0.0f32, best);
            for a in 0..3 {
                let (mut near, mut far) = ((node.lo[a] - from[a]) * inv[a], (node.hi[a] - from[a]) * inv[a]);
                if near > far {
                    std::mem::swap(&mut near, &mut far);
                }
                // NaN (0 * inf on a slab the ray runs inside) leaves the bound untouched.
                t0 = if near > t0 { near } else { t0 };
                t1 = if far < t1 { far } else { t1 };
            }
            if t0 > t1 {
                continue;
            }
            if node.count == 0 {
                stack.push(node.start);
                stack.push(node.start + 1);
                continue;
            }
            for &t in &self.order[node.start as usize..(node.start + node.count) as usize] {
                if let Some(d) = intersect(from, dir, &self.tris[t as usize]).filter(|&d| d <= best) {
                    best = d;
                    hit = true;
                }
            }
        }
        hit.then_some(best)
    }

    /// Every surface on the segment from `from` to `to`, in traversal order: `f(distance, triangle)` returns false to
    /// stop.
    pub fn visit(&self, from: V3, to: V3, mut f: impl FnMut(f32, usize) -> bool) {
        let delta = sub(to, from);
        let length = dot(delta, delta).sqrt();
        if self.nodes.is_empty() || !(length > 0.0) {
            return;
        }
        let dir = delta.map(|c| c / length);
        let inv = dir.map(|c| 1.0 / c);
        let mut stack = vec![0u32];
        while let Some(n) = stack.pop() {
            let node = &self.nodes[n as usize];
            let (mut t0, mut t1) = (0.0f32, length);
            for a in 0..3 {
                let (mut near, mut far) = ((node.lo[a] - from[a]) * inv[a], (node.hi[a] - from[a]) * inv[a]);
                if near > far {
                    std::mem::swap(&mut near, &mut far);
                }
                t0 = if near > t0 { near } else { t0 };
                t1 = if far < t1 { far } else { t1 };
            }
            if t0 > t1 {
                continue;
            }
            if node.count == 0 {
                stack.push(node.start);
                stack.push(node.start + 1);
                continue;
            }
            for &t in &self.order[node.start as usize..(node.start + node.count) as usize] {
                if let Some(d) = intersect(from, dir, &self.tris[t as usize]).filter(|&d| d <= length) {
                    if !f(d, t as usize) {
                        return;
                    }
                }
            }
        }
    }

    /// The nearest surface on the segment whose tag passes `accept`: its distance, and whether the segment meets it
    /// from behind (along its normal `(b - a) x (c - a)`). Faces within `tie` of the nearest count as the same
    /// surface: one front face among them makes it a front hit, so a doubled two-sided face reads as front.
    pub fn nearest(&self, from: V3, to: V3, tie: f32, accept: impl Fn(u32) -> bool) -> Option<(f32, bool)> {
        let delta = sub(to, from);
        let length = dot(delta, delta).sqrt();
        if self.nodes.is_empty() || !(length > 0.0) {
            return None;
        }
        let dir = delta.map(|c| c / length);
        let inv = dir.map(|c| 1.0 / c);
        let mut best: Option<(f32, bool)> = None;
        let mut stack = vec![0u32];
        while let Some(n) = stack.pop() {
            let node = &self.nodes[n as usize];
            let (mut t0, mut t1) = (0.0f32, best.map_or(length, |(d, _)| d + tie));
            for a in 0..3 {
                let (mut near, mut far) = ((node.lo[a] - from[a]) * inv[a], (node.hi[a] - from[a]) * inv[a]);
                if near > far {
                    std::mem::swap(&mut near, &mut far);
                }
                t0 = if near > t0 { near } else { t0 };
                t1 = if far < t1 { far } else { t1 };
            }
            if t0 > t1 {
                continue;
            }
            if node.count == 0 {
                stack.push(node.start);
                stack.push(node.start + 1);
                continue;
            }
            for &t in &self.order[node.start as usize..(node.start + node.count) as usize] {
                if !accept(self.tags[t as usize]) {
                    continue;
                }
                let tri = &self.tris[t as usize];
                let Some(d) = intersect(from, dir, tri).filter(|&d| d <= length) else { continue };
                let back = dot(cross(sub(tri[1], tri[0]), sub(tri[2], tri[0])), dir) > 0.0;
                best = match best {
                    Some((b, _)) if d < b - tie => Some((d, back)),
                    Some((b, was_back)) if d <= b + tie => Some((b.min(d), was_back && back)),
                    Some(kept) => Some(kept),
                    None => Some((d, back)),
                };
            }
        }
        best
    }

    pub fn len(&self) -> usize {
        self.tris.len()
    }

    pub fn triangle(&self, t: usize) -> &[V3; 3] {
        &self.tris[t]
    }

    pub fn tag(&self, t: usize) -> u32 {
        self.tags[t]
    }

    pub fn bounds(&self) -> Option<(V3, V3)> {
        self.nodes.first().map(|n| (n.lo, n.hi))
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Nodes `range` for a GPU traversal, as (lo, start, hi, count). Built in slices so a large tree never has a
    /// second full copy in memory.
    pub fn gpu_nodes(&self, range: std::ops::Range<usize>) -> Vec<[f32; 8]> {
        self.nodes[range]
            .iter()
            .map(|n| [n.lo[0], n.lo[1], n.lo[2], f32::from_bits(n.start), n.hi[0], n.hi[1], n.hi[2], f32::from_bits(n.count)])
            .collect()
    }

    /// Triangles `range` in leaf order, each as three vec4 with the tag's bits in the first w.
    pub fn gpu_tris(&self, range: std::ops::Range<usize>) -> Vec<[f32; 12]> {
        self.order[range]
            .iter()
            .map(|&t| {
                let [a, b, c] = self.tris[t as usize];
                [a[0], a[1], a[2], f32::from_bits(self.tags[t as usize]), b[0], b[1], b[2], 0.0, c[0], c[1], c[2], 0.0]
            })
            .collect()
    }
}

/// Möller-Trumbore, either face: the distance along unit `dir`, when not behind `from`.
fn intersect(from: V3, dir: V3, [a, b, c]: &[V3; 3]) -> Option<f32> {
    let e1 = sub(*b, *a);
    let e2 = sub(*c, *a);
    let h = cross(dir, e2);
    let det = dot(e1, h);
    if det.abs() < 1e-9 {
        return None;
    }
    let f = 1.0 / det;
    let s = sub(from, *a);
    let u = f * dot(s, h);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = f * dot(dir, q);
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let d = f * dot(e2, q);
    (d >= 0.0).then_some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_hit_is_the_nearest_face_either_side() {
        let quad = |z: f32| [[[-10.0, -10.0, z], [10.0, -10.0, z], [10.0, 10.0, z]], [[-10.0, -10.0, z], [10.0, 10.0, z], [-10.0, 10.0, z]]];
        let mut tris = Vec::new();
        for z in [0.0, 5.0, -7.0] {
            tris.extend(quad(z));
        }
        let bvh = Bvh::new(tris);
        assert_eq!(bvh.first_hit([1.0, 2.0, 10.0], [1.0, 2.0, -20.0]), Some(5.0));
        assert_eq!(bvh.first_hit([1.0, 2.0, -20.0], [1.0, 2.0, 10.0]), Some(13.0));
        assert_eq!(bvh.first_hit([1.0, 2.0, 4.0], [1.0, 2.0, 1.0]), None);
        assert_eq!(bvh.first_hit([50.0, 2.0, 10.0], [50.0, 2.0, -20.0]), None);
    }
}
