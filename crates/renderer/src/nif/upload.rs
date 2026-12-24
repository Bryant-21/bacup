//! GPU phase of NIF loading (upload, rebuild and load): builds the `SceneNode` tree from prepared shapes and uploads the buffers.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use glam::Mat4;
use nif_core::model::{NifBlock, NifFile};
use nif_core::operations::access::{ref_list, string_field};

use mk_core::game_profiles::get_profile;

use crate::error::Result;
use crate::families::GameId;
use crate::gpu::Gpu;
use crate::material::fo4::{MaterialCache, TexturePaths, build_material_traced};
use crate::material::Material;
use crate::nif::collision::extract_collision_overlay;
use crate::nif::prepare::{
    PreparedNifData, PreparedRenderBatch, PreparedShape, block_at, extract_legacy_shape, extract_modern_shape,
    is_tri_based, is_type, node_transform, prepare_nif_data, uses_legacy_shape_data,
};
use crate::scene::{Mesh, SceneNode, VertexStreams, interleave_vertex_data, update_world_transforms};
use crate::texture::{AssetContext, TextureCache};

/// A placeholder bounding box (8 vertices) stands in for a Starfield external mesh that did not load.
const BBOX_PLACEHOLDER_VERTS: usize = 8;

struct Uploader<'a> {
    gpu: &'a Gpu,
    textures: &'a mut TextureCache,
    materials: MaterialCache,
    assets: &'a AssetContext,
    nif: &'a NifFile,
    nif_id: &'a str,
    shapes: &'a BTreeMap<u32, PreparedShape>,
    /// Upload handles `BSGeometry`; rebuild does not.
    external_geometry: bool,
    /// The game profile's scale on upload; `None` (the FO4 default) on rebuild.
    havok_scale: Option<f64>,
}

fn profile_havok_scale(game: GameId) -> Option<f64> {
    let id = match game {
        GameId::Fo4 => "fo4",
        GameId::Fo76 => "fo76",
        GameId::SkyrimSe => "skyrimse",
        GameId::Fo3 => "fo3",
        GameId::Fnv => "fnv",
        GameId::Oblivion => "oblivion",
        GameId::Starfield => "starfield",
    };
    get_profile(id).and_then(|profile| profile.havok_scale)
}

struct MeshSource<'a> {
    verts: &'a [[f32; 3]],
    normals: &'a [[f32; 3]],
    uvs: &'a [[f32; 2]],
    tris: &'a [[u32; 3]],
    streams: VertexStreams<'a>,
}

fn build_mesh(gpu: &Gpu, src: &MeshSource, material: Material) -> Mesh {
    let (data, layout) = interleave_vertex_data(src.verts, src.normals, src.uvs, src.streams);
    let indices: Vec<u32> = src.tris.iter().flatten().copied().collect();
    Mesh::from_interleaved(gpu, &data, &indices, layout, material)
}

fn shape_source(ps: &PreparedShape) -> MeshSource<'_> {
    MeshSource {
        verts: &ps.verts,
        normals: &ps.normals,
        uvs: &ps.uvs,
        tris: &ps.tris,
        streams: VertexStreams {
            uv2: ps.uv2.as_deref(),
            colors: ps.colors.as_deref(),
            tangents: ps.tangents.as_deref(),
            bitangents: ps.bitangents.as_deref(),
        },
    }
}

impl Uploader<'_> {
    fn material(&mut self, shape: &NifBlock, paths: Option<&TexturePaths>) -> Material {
        build_material_traced(
            self.gpu,
            self.textures,
            &mut self.materials,
            self.assets,
            self.nif,
            shape,
            paths,
            &mut Vec::new(),
        )
    }

    fn block(&mut self, block: &NifBlock) -> Option<SceneNode> {
        let mut node = if is_type(&block.type_name, "NiNode") {
            self.ninode(block)
        } else if is_tri_based(&block.type_name) || (self.external_geometry && block.type_name == "BSGeometry") {
            self.shape(block)?
        } else {
            return None;
        };
        // The games never draw editor-marker geometry (`EditorMarker`, `EditorMarker:0`, `VisibilityEditorMarker`, ...);
        // the Creation Kit does. It stays in the tree, hidden, so an outliner can still show it.
        if string_field(block, "Name").to_ascii_lowercase().contains("editormarker") {
            node.visible = false;
        }
        Some(node)
    }

    fn ninode(&mut self, block: &NifBlock) -> SceneNode {
        let name = string_field(block, "Name");
        let name = if name.is_empty() { format!("NiNode_{}", block.block_id) } else { name };
        let mut node = SceneNode::new(name, Some(block.block_id as u32), self.nif_id);
        node.transform = node_transform(block);
        for id in ref_list(block.get_field("Children")) {
            if let Some(child) = block_at(self.nif, id).and_then(|b| self.block(b)) {
                node.children.push(child);
            }
        }
        node.collision_overlay = extract_collision_overlay(self.nif, block, self.havok_scale).map(Arc::new);
        node
    }

    fn shape(&mut self, block: &NifBlock) -> Option<SceneNode> {
        let block_id = block.block_id as u32;
        let ps = self.shapes.get(&block_id)?;
        if let Some(slices) = ps.texture_slices.as_ref().filter(|s| !s.is_empty()) {
            let mut parent = SceneNode::new(ps.name.clone(), Some(block_id), self.nif_id);
            parent.transform = ps.transform;
            for slice in slices {
                let paths = TexturePaths { paths: slice.texture_paths.clone(), ..TexturePaths::default() };
                let material = self.material(block, Some(&paths));
                let src = MeshSource {
                    verts: &slice.verts,
                    normals: &slice.normals,
                    uvs: &slice.uvs,
                    tris: &slice.tris,
                    streams: VertexStreams {
                        uv2: slice.uv2.as_deref(),
                        colors: slice.colors.as_deref(),
                        tangents: slice.tangents.as_deref(),
                        bitangents: slice.bitangents.as_deref(),
                    },
                };
                let mut child = SceneNode::new(
                    format!("{} [texture {}]", ps.name, slice.slice_index),
                    Some(block_id),
                    self.nif_id,
                );
                child.meshes.push(build_mesh(self.gpu, &src, material));
                child.local_verts = Some(Arc::new(slice.verts.clone()));
                child.local_tris = Some(Arc::new(slice.tris.clone()));
                parent.children.push(child);
            }
            return Some(parent);
        }

        let external = !ps.external_mesh_paths.is_empty();
        let placeholder = external && ps.verts.len() <= BBOX_PLACEHOLDER_VERTS;
        let material = if placeholder { Material::default() } else { self.material(block, None) };
        let mut node = SceneNode::new(ps.name.clone(), Some(block_id), self.nif_id);
        node.meshes.push(build_mesh(self.gpu, &shape_source(ps), material));
        node.local_verts = Some(Arc::new(ps.verts.clone()));
        node.local_tris = Some(Arc::new(ps.tris.clone()));
        node.transform = ps.transform;
        if external {
            node.is_external_geometry = true;
            node.external_mesh_path = ps.external_mesh_paths[0].clone();
        }
        Some(node)
    }

    fn render_batches(&mut self, batches: &[PreparedRenderBatch], filepath: &Path) -> Option<SceneNode> {
        let stem = filepath.file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty());
        let stem = stem.unwrap_or_else(|| "BTO batches".to_string());
        let mut root = SceneNode::new(format!("{stem} (batched)"), Some(0), self.nif_id);
        for batch in batches {
            let Some(source) = self.nif.get_block(batch.material_shape_id as usize) else {
                continue;
            };
            let material = self.material(source, None);
            let src = MeshSource {
                verts: &batch.verts,
                normals: &batch.normals,
                uvs: &batch.uvs,
                tris: &batch.tris,
                streams: VertexStreams {
                    uv2: batch.uv2.as_deref(),
                    colors: batch.colors.as_deref(),
                    tangents: batch.tangents.as_deref(),
                    bitangents: batch.bitangents.as_deref(),
                },
            };
            let mut node = SceneNode::new(batch.name.clone(), Some(batch.block_id), self.nif_id);
            node.meshes.push(build_mesh(self.gpu, &src, material));
            node.local_verts = Some(Arc::new(batch.verts.clone()));
            node.local_tris = Some(Arc::new(batch.tris.clone()));
            node.source_block_ids = batch.source_block_ids.clone();
            node.is_lod_batch = true;
            root.children.push(node);
        }
        (!root.children.is_empty()).then_some(root)
    }
}

fn scene_root(nif_id: &str, child: Option<SceneNode>) -> SceneNode {
    let mut root = SceneNode::new("nif_root", None, nif_id);
    root.children.extend(child);
    update_world_transforms(&mut root, Mat4::IDENTITY);
    root
}

pub fn upload_nif(gpu: &Gpu, cache: &mut TextureCache, prepared: PreparedNifData) -> Result<SceneNode> {
    let mut up = Uploader {
        gpu,
        textures: cache,
        materials: MaterialCache::default(),
        assets: &prepared.assets,
        nif: &prepared.nif,
        nif_id: &prepared.nif_id,
        shapes: &prepared.shapes,
        external_geometry: true,
        havok_scale: profile_havok_scale(prepared.assets.game),
    };
    let child = match &prepared.render_batches {
        Some(batches) if !batches.is_empty() => up.render_batches(batches, &prepared.filepath),
        _ => prepared.nif.blocks.first().and_then(|root| up.block(root)),
    };
    Ok(scene_root(&prepared.nif_id, child))
}

pub fn load_nif_to_scene(
    gpu: &Gpu,
    cache: &mut TextureCache,
    path: &Path,
    assets: &AssetContext,
) -> Result<SceneNode> {
    upload_nif(gpu, cache, prepare_nif_data(path, assets, "main")?)
}

fn collect_tri_shapes(nif: &NifFile, block: &NifBlock, shapes: &mut BTreeMap<u32, PreparedShape>) {
    if is_tri_based(&block.type_name) {
        let shape =
            if uses_legacy_shape_data(block) { extract_legacy_shape(nif, block) } else { extract_modern_shape(nif, block) };
        if let Some(shape) = shape {
            shapes.insert(block.block_id as u32, shape);
        }
    } else if is_type(&block.type_name, "NiNode") {
        for id in ref_list(block.get_field("Children")) {
            if let Some(child) = block_at(nif, id) {
                collect_tri_shapes(nif, child, shapes);
            }
        }
    }
}

pub fn rebuild_scene_from_nif(
    gpu: &Gpu,
    cache: &mut TextureCache,
    nif: &NifFile,
    assets: &AssetContext,
    nif_id: &str,
) -> Result<SceneNode> {
    let mut shapes = BTreeMap::new();
    if let Some(root) = nif.blocks.first() {
        collect_tri_shapes(nif, root, &mut shapes);
    }
    let mut up = Uploader {
        gpu,
        textures: cache,
        materials: MaterialCache::default(),
        assets,
        nif,
        nif_id,
        shapes: &shapes,
        external_geometry: false,
        havok_scale: None,
    };
    let child = nif.blocks.first().and_then(|root| up.block(root));
    Ok(scene_root(nif_id, child))
}
