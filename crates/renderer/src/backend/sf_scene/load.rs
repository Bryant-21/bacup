//! SFScene load side: `.mesh` assembly, NIF walk and texture resolution; `.mat` files are resolved by
//! `material::MatResolver`. CPU only until `SfScene::upload_textures`; the draw side is in `render.rs`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::{Mat4, Vec3};
use nif_core::model::{NifBlock, NifFile};
use nif_core::operations::access::{ref_id, ref_list, string_field};
use nif_core::sf_mesh::{SfRenderMesh, parse_sf_render_mesh};

use crate::error::{RenderError, Result};
use crate::gpu::Gpu;
use crate::nif::prepare::{extract_external_geometry_paths, node_transform};
use crate::texture::{Texture2d, decode_texture, upload_decoded};

pub use super::material::{AlphaMode, BlenderDef, LayerDef, MAX_LAYERS, MatDef, MatResolver, TEX_KINDS, TexKind};

/// Strips a leading `data/`, then matches the last component
/// case-insensitively inside its parent directory.
pub fn resolve_texture(rel_path: &str, extracted_dir: &Path) -> Option<PathBuf> {
    if rel_path.is_empty() {
        return None;
    }
    let normalized = rel_path.replace('\\', "/");
    let mut p = normalized.trim_start_matches('/');
    if p.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data/")) {
        p = &p[5..];
    }
    let candidate = extracted_dir.join(p);
    if source_vfs::exists(&candidate) {
        return Some(candidate);
    }
    let wanted = candidate.file_name()?.to_string_lossy().to_lowercase();
    std::fs::read_dir(candidate.parent()?)
        .ok()?
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().to_lowercase() == wanted)
        .map(|entry| entry.path())
}

/// `geometries/<id>.mesh` under the extracted dir, the NIF dir and its parent.
fn resolve_mesh(mesh_path: &str, nif_path: &Path, extracted_dir: &Path) -> Option<Vec<u8>> {
    let rel = format!("geometries/{}.mesh", mesh_path.replace('\\', "/"));
    let nif_dir = nif_path.parent();
    [Some(extracted_dir), nif_dir, nif_dir.and_then(Path::parent)]
        .into_iter()
        .flatten()
        .find_map(|base| source_vfs::read(base.join(&rel)).ok())
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SfVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 3],
    pub bitangent: [f32; 3],
    pub color: [f32; 4],
    pub uv1: [f32; 2],
    pub uv2: [f32; 2],
}

/// Texture keys (lowercased relative paths) into `SfScene::textures`, one per `TexKind`.
pub type LayerTextures = [Option<String>; TEX_KINDS.len()];

#[derive(Debug, Clone)]
pub struct RenderMesh {
    pub name: String,
    pub vertices: Vec<SfVertex>,
    pub triangles: Vec<[u32; 3]>,
    pub model: Mat4,
    pub mat: MatDef,
    pub layer_texs: [LayerTextures; MAX_LAYERS],
    /// Mask of the blender that composites layer `i` (none for layer 0).
    pub blender_masks: [Option<String>; MAX_LAYERS],
    pub visible: bool,
}

#[derive(Debug)]
pub struct SfScene {
    pub nif_path: PathBuf,
    pub extracted_dir: PathBuf,
    pub meshes: Vec<RenderMesh>,
    pub bbox_min: Vec3,
    pub bbox_max: Vec3,
    /// Resolved on-disk path per texture key, filled while loading.
    pub texture_paths: HashMap<String, PathBuf>,
    /// Filled by `upload_textures`; a key whose file fails to decode stays absent.
    pub textures: HashMap<String, Arc<Texture2d>>,
    materials: MatResolver,
}

fn pad<T: Clone>(mut v: Vec<T>, n: usize, fill: T) -> Vec<T> {
    v.resize(n, fill);
    v
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Parses the second UV set and interleaves it with the geometry.
fn assemble_vertices(data: &[u8]) -> Option<(Vec<SfVertex>, Vec<[u32; 3]>)> {
    if data.len() < 20 {
        return None;
    }
    let SfRenderMesh { positions, normals, uvs, uv2, has_uv2, vertex_colors, triangles, tangents, bitangents } =
        parse_sf_render_mesh(data).ok()?;
    let n = positions.len();
    let colors = vertex_colors.map(|raw| {
        raw.into_iter().map(|[b, g, r, a]| [r, g, b, a].map(|v| f32::from(v) / 255.0)).collect::<Vec<_>>()
    });
    let uv1 = pad(uvs, n, [0.0; 2]);
    let uv2 = if has_uv2 { pad(uv2, n, [0.0; 2]) } else { uv1.clone() };
    let normals = pad(normals, n, [0.0; 3]);
    let (tangents, bitangents) = match tangents {
        Some(t) => {
            let t = pad(t, n, [0.0; 3]);
            let b = bitangents.map_or_else(
                || normals.iter().zip(&t).map(|(nn, tt)| cross(*nn, *tt)).collect(),
                |b| pad(b, n, [0.0; 3]),
            );
            (t, b)
        }
        None => (vec![[0.0; 3]; n], vec![[0.0; 3]; n]),
    };
    let colors = pad(colors.unwrap_or_else(|| vec![[1.0; 4]; n]), n, [0.0; 4]);
    let vertices = (0..n)
        .map(|i| SfVertex {
            position: positions[i],
            normal: normals[i],
            tangent: tangents[i],
            bitangent: bitangents[i],
            color: colors[i],
            uv1: uv1[i],
            uv2: uv2[i],
        })
        .collect();
    Some((vertices, triangles))
}

impl SfScene {
    pub fn load(nif_path: &Path, extracted_dir: &Path) -> Result<Self> {
        let mut scene = SfScene {
            nif_path: nif_path.to_path_buf(),
            extracted_dir: extracted_dir.to_path_buf(),
            meshes: Vec::new(),
            bbox_min: Vec3::splat(1e9),
            bbox_max: Vec3::splat(-1e9),
            texture_paths: HashMap::new(),
            textures: HashMap::new(),
            materials: MatResolver::new(extracted_dir),
        };
        let nif = NifFile::load(nif_path).map_err(|e| RenderError::Asset(format!("{}: {e}", nif_path.display())))?;
        if let Some(root) = nif.blocks.first() {
            scene.walk_block(&nif, root, Mat4::IDENTITY);
        }
        if scene.bbox_max.x < scene.bbox_min.x {
            scene.bbox_min = Vec3::splat(-1.0);
            scene.bbox_max = Vec3::splat(1.0);
        }
        Ok(scene)
    }

    /// Appends every geometry of `nif_path` under `parent_xform`; returns the new mesh indices.
    pub fn add_attached_nif(&mut self, nif_path: &Path, parent_xform: Mat4) -> std::ops::Range<usize> {
        let before = self.meshes.len();
        match NifFile::load(nif_path) {
            Ok(nif) => {
                if let Some(root) = nif.blocks.first() {
                    self.walk_block(&nif, root, parent_xform);
                }
            }
            Err(e) => log::error!("add_attached_nif: failed to load {}: {e}", nif_path.display()),
        }
        before..self.meshes.len()
    }

    fn walk_block(&mut self, nif: &NifFile, block: &NifBlock, parent_xform: Mat4) {
        let world = parent_xform * node_transform(block);
        if block.type_name == "BSGeometry" {
            if let Some(mesh) = self.load_bsgeometry(nif, block, world) {
                self.meshes.push(mesh);
            }
            return;
        }
        for id in ref_list(block.get_field("Children")) {
            if let Some(child) = usize::try_from(id).ok().and_then(|i| nif.get_block(i)) {
                self.walk_block(nif, child, world);
            }
        }
    }

    fn load_bsgeometry(&mut self, nif: &NifFile, block: &NifBlock, world: Mat4) -> Option<RenderMesh> {
        let name = Some(string_field(block, "Name"))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Geom_{}", block.block_id));
        let Some(mesh_path) = extract_external_geometry_paths(block).into_iter().next() else {
            log::debug!("{name}: no external mesh path");
            return None;
        };
        let Some(bytes) = resolve_mesh(&mesh_path, &self.nif_path, &self.extracted_dir) else {
            log::warn!("{name}: could not resolve mesh {mesh_path}");
            return None;
        };
        let Some((vertices, triangles)) = assemble_vertices(&bytes) else {
            log::warn!("{name}: mesh parse failed");
            return None;
        };

        let mat_name = block
            .get_field("Shader Property")
            .map(ref_id)
            .and_then(|id| usize::try_from(id).ok())
            .and_then(|id| nif.get_block(id))
            .map(|sp| string_field(sp, "Name").trim_end_matches('\0').to_string())
            .unwrap_or_default();
        let mat = Some(&mat_name)
            .filter(|n| !n.is_empty())
            .and_then(|n| self.materials.resolve(n))
            .unwrap_or_else(|| MatDef::fallback(if mat_name.is_empty() { name.clone() } else { mat_name.clone() }));

        for v in &vertices {
            let p = world.transform_point3(Vec3::from(v.position));
            self.bbox_min = self.bbox_min.min(p);
            self.bbox_max = self.bbox_max.max(p);
        }

        let mut layer_texs: [LayerTextures; MAX_LAYERS] = Default::default();
        for (slot, layer) in layer_texs.iter_mut().zip(&mat.layers) {
            for (key, texture) in slot.iter_mut().zip(&layer.textures) {
                *key = self.load_tex(&texture.path);
            }
        }
        let mut blender_masks: [Option<String>; MAX_LAYERS] = Default::default();
        for (slot, blender) in blender_masks.iter_mut().skip(1).zip(&mat.blenders) {
            *slot = self.load_tex(&blender.mask.path);
        }

        Some(RenderMesh { name, vertices, triangles, model: world, mat, layer_texs, blender_masks, visible: true })
    }

    /// Resolves `rel` on disk and returns its cache key; nothing is decoded until `upload_textures`.
    fn load_tex(&mut self, rel: &str) -> Option<String> {
        if rel.is_empty() {
            return None;
        }
        let key = rel.to_lowercase();
        if self.texture_paths.contains_key(&key) {
            return Some(key);
        }
        let Some(path) = resolve_texture(rel, &self.extracted_dir) else {
            log::debug!("texture not found: {rel}");
            return None;
        };
        self.texture_paths.insert(key.clone(), path);
        Some(key)
    }

    /// Decode and upload with a full mip chain.
    pub fn upload_textures(&mut self, gpu: &Gpu) {
        for (key, path) in &self.texture_paths {
            if self.textures.contains_key(key) {
                continue;
            }
            match decode_texture(path) {
                Some(decoded) => {
                    self.textures.insert(key.clone(), upload_decoded(gpu, &decoded, true));
                }
                None => log::warn!("dds_load_image {}: decode failed", path.display()),
            }
        }
    }

    pub fn texture(&self, key: &Option<String>) -> Option<&Arc<Texture2d>> {
        self.textures.get(key.as_deref()?)
    }

    pub fn bounds(&self) -> (Vec3, f32) {
        let center = (self.bbox_min + self.bbox_max) * 0.5;
        (center, ((self.bbox_max - self.bbox_min).length() * 0.5).max(1.0))
    }
}
