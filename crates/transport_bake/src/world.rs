//! The cell flattened for the two consumers: world-space render triangles with a texture layer each (the GPU
//! G-buffer), and world-space collision triangles (placement rays).

use crate::scene::Scene;
use lodgen_native::terrain::textures::load_texture_scaled;
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::PathBuf;

/// Edge every diffuse is resampled to in the texture array. A 1 m surfel only keeps a mean albedo; the array's
/// mips do the filtering a 512-wide capture would.
pub const TEXTURE_EDGE: u32 = 128;
pub const FLAG_TWO_SIDED: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [u8; 4],
    pub layer: u32,
    /// Bits 8..16: alpha-test threshold (0 = none).
    pub flags: u32,
    pub pad: u32,
}

pub struct World {
    pub vertices: Vec<Vertex>,
    /// One-sided triangles first, then two-sided ones from `two_sided_start`.
    pub indices: Vec<u32>,
    pub two_sided_start: u32,
    /// Linear RGBA8 (as lodgen decodes it), `TEXTURE_EDGE`² per layer; layer 0 is flat white (missing diffuse).
    pub layers: Vec<Vec<u8>>,
    pub missing_textures: Vec<String>,
    pub collision: Vec<[[f32; 3]; 3]>,
    pub refs_with_collision: u32,
    pub refs_render_fallback: u32,
    pub refs_without_geometry: u32,
    pub bounds: ([f32; 3], [f32; 3]),
    /// Share of triangles whose winding agrees with their vertex normals; decides the front face.
    pub ccw_agreement: f64,
}

fn face_normal(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 0.0 { v.map(|c| c / l) } else { [0.0, 0.0, 1.0] }
}

pub fn build(scene: &Scene, sources: &[PathBuf], render_fallback: bool, precombined: bool) -> World {
    let mut texture_index: HashMap<String, u32> = HashMap::new();
    let mut texture_names: Vec<String> = Vec::new();
    for model in &scene.models {
        for shape in &model.shapes {
            let key = shape.diffuse.to_ascii_lowercase();
            if !key.is_empty() && !texture_index.contains_key(&key) {
                texture_index.insert(key, texture_names.len() as u32 + 1);
                texture_names.push(shape.diffuse.clone());
            }
        }
    }
    let edge = TEXTURE_EDGE as usize;
    let loaded: Vec<Option<Vec<u8>>> = texture_names
        .par_iter()
        .map(|name| {
            // An engine built-in with no file in Data; the sentinel name says 50 % grey (sRGB 128 = linear 55).
            if name.eq_ignore_ascii_case("textures\\gray.dds") {
                return Some([55, 55, 55, 255].repeat(edge * edge));
            }
            let texture = load_texture_scaled(name, "", sources, TEXTURE_EDGE)?;
            let mut rgba = Vec::with_capacity(edge * edge * 4);
            for y in 0..edge {
                for x in 0..edge {
                    rgba.extend(texture.sample_wrapped((x as f32 + 0.5) / edge as f32, (y as f32 + 0.5) / edge as f32));
                }
            }
            Some(rgba)
        })
        .collect();
    let mut layers = vec![vec![255u8; edge * edge * 4]];
    let mut missing_textures = Vec::new();
    let mut layer_of: Vec<u32> = vec![0; texture_names.len() + 1];
    for (i, texture) in loaded.into_iter().enumerate() {
        match texture {
            Some(rgba) => {
                layer_of[i + 1] = layers.len() as u32;
                layers.push(rgba);
            }
            None => missing_textures.push(texture_names[i].clone()),
        }
    }

    let mut vertices = Vec::new();
    let (mut one_sided, mut two_sided) = (Vec::new(), Vec::new());
    let mut collision = Vec::new();
    let (mut with_collision, mut fallback, mut without) = (0, 0, 0);
    let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    let (mut agree, mut total) = (0f64, 0f64);
    for placed in &scene.placed {
        let model = &scene.models[placed.model];
        for shape in &model.shapes {
            let base = vertices.len() as u32;
            let layer = layer_of[texture_index.get(&shape.diffuse.to_ascii_lowercase()).copied().unwrap_or(0) as usize];
            let world: Vec<[f32; 3]> = shape.vertices.iter().map(|&v| placed.point(v)).collect();
            let mut normals: Vec<[f32; 3]> = if shape.normals.len() == world.len() {
                shape.normals.iter().map(|&n| normalize(placed.direction(n))).collect()
            } else {
                vec![[0.0; 3]; world.len()]
            };
            if shape.normals.len() != world.len() {
                for t in &shape.triangles {
                    let n = face_normal(world[t[0] as usize], world[t[1] as usize], world[t[2] as usize]);
                    for &i in t {
                        for c in 0..3 {
                            normals[i as usize][c] += n[c];
                        }
                    }
                }
                normals.iter_mut().for_each(|n| *n = normalize(*n));
            }
            // A negative scale mirrors the ref and flips its winding; the engine renders it inside out the same way.
            for t in &shape.triangles {
                if t.iter().any(|&i| i as usize >= world.len()) {
                    continue;
                }
                let n = face_normal(world[t[0] as usize], world[t[1] as usize], world[t[2] as usize]);
                let vn: [f32; 3] = std::array::from_fn(|c| t.iter().map(|&i| normals[i as usize][c]).sum());
                let d = n[0] * vn[0] + n[1] * vn[1] + n[2] * vn[2];
                total += 1.0;
                agree += f64::from(u8::from(d > 0.0));
                let target = if shape.two_sided { &mut two_sided } else { &mut one_sided };
                target.extend(t.iter().map(|&i| base + i));
            }
            for (i, p) in world.iter().enumerate() {
                for a in 0..3 {
                    lo[a] = lo[a].min(p[a]);
                    hi[a] = hi[a].max(p[a]);
                }
                let color = shape.colors.get(i).map_or([255; 4], |c| [c[0], c[1], c[2], 1.0].map(|v| (v * 255.0).round() as u8));
                vertices.push(Vertex {
                    position: *p,
                    normal: normals[i],
                    uv: shape.uvs[i],
                    color,
                    layer,
                    flags: u32::from(shape.two_sided) * FLAG_TWO_SIDED | u32::from(shape.alpha_threshold.unwrap_or(0)) << 8,
                    pad: 0,
                });
            }
        }
        if !model.collision.is_empty() {
            with_collision += 1;
            collision.extend(model.collision.iter().map(|&(a, b, c)| [placed.point(a), placed.point(b), placed.point(c)]));
        } else if render_fallback && !model.passes_through && !model.shapes.is_empty() {
            fallback += 1;
            for shape in model.shapes.iter().filter(|s| s.alpha_threshold.is_none()) {
                for t in &shape.triangles {
                    if let (Some(&a), Some(&b), Some(&c)) =
                        (shape.vertices.get(t[0] as usize), shape.vertices.get(t[1] as usize), shape.vertices.get(t[2] as usize))
                    {
                        collision.push([placed.point(a), placed.point(b), placed.point(c)]);
                    }
                }
            }
        } else {
            without += 1;
        }
    }
    if precombined {
        collision.extend(scene.precombined_physics.iter().map(|&(a, b, c)| [a, b, c]));
    }
    let two_sided_start = one_sided.len() as u32;
    one_sided.extend(two_sided);
    World {
        vertices,
        indices: one_sided,
        two_sided_start,
        layers,
        missing_textures,
        collision,
        refs_with_collision: with_collision,
        refs_render_fallback: fallback,
        refs_without_geometry: without,
        bounds: (lo, hi),
        ccw_agreement: agree / total.max(1.0),
    }
}
