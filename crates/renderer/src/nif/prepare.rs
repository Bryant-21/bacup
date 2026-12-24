//! CPU phase of NIF loading (geometry and tangents).
//! No GPU objects; everything here is `Send` so the editor can prepare on a worker thread.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::{Mat4, Vec3};
use nif_core::model::{NifBlock, NifFile, NifValue};
use nif_core::operations::access::{array, field, field_num, ref_id, ref_list};
pub use nif_core::operations::shape_geometry::{PreparedShape, PreparedTextureSlice};
pub(crate) use nif_core::operations::shape_geometry::{block_at, extract_legacy_shape, extract_modern_shape, is_tri_based, is_type, uses_legacy_shape_data};
use nif_core::operations::shape_geometry::{bare_shape, local_transform, scale_of, shape_name, transform_directions, transform_positions, truthy, value_string};
use nif_core::sf_mesh::{SfRenderMesh, parse_sf_render_mesh, read_sf_render_mesh};

use crate::error::{RenderError, Result};
use crate::texture::AssetContext;

const LOD_BATCH_SHAPE_THRESHOLD: usize = 512;

#[derive(Debug, Clone)]
pub struct PreparedRenderBatch {
    pub name: String,
    pub block_id: u32,
    pub material_shape_id: u32,
    pub source_block_ids: Vec<u32>,
    pub verts: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub tris: Vec<[u32; 3]>,
    pub colors: Option<Vec<[f32; 4]>>,
    pub tangents: Option<Vec<[f32; 3]>>,
    pub bitangents: Option<Vec<[f32; 3]>>,
    pub uv2: Option<Vec<[f32; 2]>>,
}

#[derive(Debug, Clone)]
pub struct PreparedNifData {
    pub nif: Arc<NifFile>,
    pub nif_id: String,
    pub filepath: PathBuf,
    pub shapes: BTreeMap<u32, PreparedShape>,
    pub assets: AssetContext,
    pub render_batches: Option<Vec<PreparedRenderBatch>>,
}

#[derive(Debug, Clone)]
pub struct PreparedAttachData {
    pub nif_id: String,
    pub prepared: PreparedNifData,
    pub child_connect_points: Vec<String>,
}

impl PreparedAttachData {
    /// Parent connect points this child can plug into (`C-X` becomes `P-X`), in child order.
    pub fn parent_candidates(&self) -> Vec<String> {
        self.child_connect_points
            .iter()
            .map(|cp| match cp.strip_prefix("C-").or_else(|| cp.strip_prefix("c-")) {
                Some(rest) => format!("P-{rest}"),
                None => format!("P-{cp}"),
            })
            .collect()
    }

    /// First candidate present in `parent_cps` and not in `occupied`.
    pub fn match_parent(&self, parent_cps: &HashSet<String>, occupied: &HashSet<String>) -> Result<String> {
        let name = self
            .prepared
            .filepath
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match self.parent_candidates().into_iter().find(|c| parent_cps.contains(c)) {
            None => {
                let mut available: Vec<&str> = parent_cps.iter().map(String::as_str).collect();
                available.sort_unstable();
                let available = if available.is_empty() { "none".to_string() } else { available.join(", ") };
                Err(RenderError::Asset(format!(
                    "Cannot attach {name}: child CPs [{}] have no matching parent CPs (available: [{available}])",
                    self.child_connect_points.join(", ")
                )))
            }
            Some(cp) if occupied.contains(&cp) => {
                Err(RenderError::Asset(format!("Cannot attach at {cp}: already attached there")))
            }
            Some(cp) => Ok(cp),
        }
    }
}

pub fn prepare_nif_data(path: &Path, assets: &AssetContext, nif_id: &str) -> Result<PreparedNifData> {
    let nif = NifFile::load(path).map_err(|e| RenderError::Asset(format!("{}: {e}", path.display())))?;
    let mut shapes = BTreeMap::new();
    if let Some(root) = nif.blocks.first() {
        walk_blocks(&nif, root, &mut shapes, path, assets);
    }
    let is_bto = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("bto"));
    let render_batches = (is_bto
        && shapes.len() >= LOD_BATCH_SHAPE_THRESHOLD
        && !shapes.values().any(|s| s.texture_slices.is_some()))
    .then(|| prepare_lod_render_batches(&nif, &shapes));
    Ok(PreparedNifData {
        nif: Arc::new(nif),
        nif_id: nif_id.to_string(),
        filepath: path.to_path_buf(),
        shapes,
        assets: assets.clone(),
        render_batches,
    })
}

pub fn prepare_attach_data(path: &Path, assets: &AssetContext, nif_id: &str) -> Result<PreparedAttachData> {
    let prepared = prepare_nif_data(path, assets, nif_id)?;
    let mut child_connect_points = Vec::new();
    for block in prepared.nif.blocks.iter().filter(|b| b.type_name == "BSConnectPoint::Children") {
        match block.get_field("Point Name") {
            Some(NifValue::Array(names)) => child_connect_points.extend(names.iter().filter_map(value_string)),
            Some(other) => child_connect_points.extend(value_string(other)),
            None => {}
        }
    }
    if child_connect_points.is_empty() {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return Err(RenderError::Asset(format!(
            "Cannot attach {name}: no child connect points (BSConnectPoint::Children) found"
        )));
    }
    Ok(PreparedAttachData { nif_id: nif_id.to_string(), prepared, child_connect_points })
}

/// Per-vertex tangents from UV gradients, plus `bitangent = cross(normal, tangent)`.
pub fn compute_tangents(
    pos: &[[f32; 3]],
    nrm: &[[f32; 3]],
    uv: &[[f32; 2]],
    tris: &[[u32; 3]],
) -> (Vec<[f32; 3]>, Vec<[f32; 3]>) {
    let mut acc = vec![Vec3::ZERO; pos.len()];
    for tri in tris {
        let [i0, i1, i2] = tri.map(|i| i as usize);
        let (p0, p1, p2) = (Vec3::from(pos[i0]), Vec3::from(pos[i1]), Vec3::from(pos[i2]));
        let (e1, e2) = (p1 - p0, p2 - p0);
        let duv1 = [uv[i1][0] - uv[i0][0], uv[i1][1] - uv[i0][1]];
        let duv2 = [uv[i2][0] - uv[i0][0], uv[i2][1] - uv[i0][1]];
        let denom = duv1[0] * duv2[1] - duv2[0] * duv1[1];
        if denom.abs() < 1e-8 {
            continue;
        }
        let t = (duv2[1] * e1 - duv1[1] * e2) / denom;
        acc[i0] += t;
        acc[i1] += t;
        acc[i2] += t;
    }
    let mut tangents = Vec::with_capacity(pos.len());
    let mut bitangents = Vec::with_capacity(pos.len());
    for (t, n) in acc.into_iter().zip(nrm) {
        let n = Vec3::from(*n);
        let t = t - n * n.dot(t);
        let t = if t.length() > 1e-6 {
            t / t.length()
        } else {
            let axis = if n.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
            let c = n.cross(axis);
            c / c.length()
        };
        tangents.push(t.to_array());
        bitangents.push(n.cross(t).to_array());
    }
    (tangents, bitangents)
}

// Texture/material path collection needs the BGSM/BGEM resolution.
pub fn collect_nif_texture_paths(_nif: &NifFile, _assets: &AssetContext) -> Vec<String> {
    Vec::new()
}

pub fn collect_nif_material_paths(_nif: &NifFile, _assets: &AssetContext) -> Vec<String> {
    Vec::new()
}

/// Node transforms keep a zero scale.
pub(crate) fn node_transform(block: &NifBlock) -> Mat4 {
    let scale = scale_of(block.get_field("Scale")).unwrap_or(1.0);
    local_transform(block.get_field("Translation"), block.get_field("Rotation"), scale)
}

pub(crate) fn extract_external_geometry_paths(block: &NifBlock) -> Vec<String> {
    array(block.get_field("Meshes"))
        .iter()
        .filter(|e| matches!(e, NifValue::Struct(_)) && truthy(field(e, "Has Mesh")))
        .filter_map(|e| match field(e, "Mesh") {
            Some(m @ NifValue::Struct(_)) => value_string(field(m, "Mesh Path")?),
            _ => None,
        })
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

fn make_bbox_placeholder(block: &NifBlock, external_paths: Vec<String>) -> PreparedShape {
    let num = |v: Option<&NifValue>, key: &str, default: f64| v.and_then(|v| field_num(v, key)).unwrap_or(default) as f32;
    let bbox = block.get_field("Bounding Box").filter(|b| matches!(b, NifValue::Struct(_)) && truthy(Some(b)));
    let bsphere = block.get_field("Bounding Sphere").filter(|b| matches!(b, NifValue::Struct(_)) && truthy(Some(b)));
    let ((cx, cy, cz), (hx, hy, hz)) = if let Some(b) = bbox {
        let (c, d) = (field(b, "Center"), field(b, "Dimensions"));
        ((num(c, "x", 0.0), num(c, "y", 0.0), num(c, "z", 0.0)), (num(d, "x", 1.0), num(d, "y", 1.0), num(d, "z", 1.0)))
    } else if let Some(s) = bsphere {
        let c = field(s, "Center");
        let r = num(Some(s), "Radius", 1.0);
        ((num(c, "x", 0.0), num(c, "y", 0.0), num(c, "z", 0.0)), (r, r, r))
    } else {
        ((0.0, 0.0, 0.0), (1.0, 1.0, 1.0))
    };
    let verts = vec![
        [cx - hx, cy - hy, cz - hz],
        [cx + hx, cy - hy, cz - hz],
        [cx + hx, cy + hy, cz - hz],
        [cx - hx, cy + hy, cz - hz],
        [cx - hx, cy - hy, cz + hz],
        [cx + hx, cy - hy, cz + hz],
        [cx + hx, cy + hy, cz + hz],
        [cx - hx, cy + hy, cz + hz],
    ];
    let tris = vec![
        [0, 1, 2], [0, 2, 3], [4, 6, 5], [4, 7, 6], [0, 4, 5], [0, 5, 1],
        [2, 6, 7], [2, 7, 3], [0, 3, 7], [0, 7, 4], [1, 5, 6], [1, 6, 2],
    ];
    PreparedShape {
        normals: vec![[0.0; 3]; 8],
        uvs: vec![[0.0; 2]; 8],
        verts,
        tris,
        external_mesh_paths: external_paths,
        ..bare_shape(block, shape_name(block, "BSGeometry"))
    }
}

/// Texture dirs, then `geometries/` siblings up the NIF path, then archives.
fn load_sf_mesh(mesh_path: &str, nif_path: &Path, assets: &AssetContext) -> Option<SfRenderMesh> {
    let rel = format!("geometries/{}.mesh", mesh_path.replace('\\', "/"));
    let mut roots: Vec<PathBuf> = assets.texture_dirs.clone();
    roots.extend(nif_path.ancestors().skip(1).take(8).map(Path::to_path_buf));
    if let Some(candidate) = roots.iter().map(|r| r.join(&rel)).find(|c| source_vfs::is_file(&c)) {
        return read_sf_render_mesh(&candidate).ok();
    }
    assets
        .archives
        .iter()
        .find_map(|archive| bsarchive::archive_api::extract_one_impl(archive, &rel).ok())
        .and_then(|bytes| parse_sf_render_mesh(&bytes).ok())
}

fn load_sf_geometry(block: &NifBlock, ext_paths: &[String], nif_path: &Path, assets: &AssetContext) -> Option<PreparedShape> {
    let mesh = load_sf_mesh(&ext_paths[0], nif_path, assets)?;
    let n = mesh.positions.len();
    Some(PreparedShape {
        verts: mesh.positions,
        normals: mesh.normals,
        uvs: mesh.uvs,
        tris: mesh.triangles,
        colors: Some(vec![[1.0; 4]; n]),
        tangents: mesh.tangents,
        bitangents: mesh.bitangents,
        external_mesh_paths: ext_paths.to_vec(),
        uv2: Some(mesh.uv2),
        ..bare_shape(block, shape_name(block, "BSGeometry"))
    })
}

fn walk_blocks(nif: &NifFile, block: &NifBlock, shapes: &mut BTreeMap<u32, PreparedShape>, nif_path: &Path, assets: &AssetContext) {
    if is_tri_based(&block.type_name) {
        let shape = if uses_legacy_shape_data(block) {
            extract_legacy_shape(nif, block)
        } else {
            extract_modern_shape(nif, block)
        };
        if let Some(shape) = shape {
            shapes.insert(block.block_id as u32, shape);
        }
    } else if block.type_name == "BSGeometry" {
        let ext_paths = extract_external_geometry_paths(block);
        if !ext_paths.is_empty() {
            let shape = load_sf_geometry(block, &ext_paths, nif_path, assets)
                .unwrap_or_else(|| make_bbox_placeholder(block, ext_paths));
            shapes.insert(block.block_id as u32, shape);
        }
    } else if is_type(&block.type_name, "NiNode") {
        for id in ref_list(block.get_field("Children")) {
            if let Some(child) = block_at(nif, id) {
                walk_blocks(nif, child, shapes, nif_path, assets);
            }
        }
    }
}

fn freeze(value: &NifValue, out: &mut String) {
    match value {
        NifValue::Float(f) => out.push_str(&format!("{f:.6}f")),
        NifValue::Array(items) => {
            out.push('[');
            for v in items {
                freeze(v, out);
                out.push(',');
            }
            out.push(']');
        }
        NifValue::Struct(fields) => {
            let mut entries: Vec<_> = fields.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (k, v) in entries {
                out.push_str(k);
                out.push('=');
                freeze(v, out);
                out.push(',');
            }
            out.push('}');
        }
        other => out.push_str(&format!("{other:?}")),
    }
}

fn block_signature(block: Option<&NifBlock>) -> String {
    let Some(block) = block else { return String::new() };
    let mut out = format!("{}|", block.type_name);
    for (name, value) in &block.fields {
        if matches!(name.as_str(), "Controller" | "Extra Data List" | "Num Extra Data List") {
            continue;
        }
        out.push_str(name);
        out.push('=');
        freeze(value, &mut out);
        out.push(';');
    }
    out
}

fn lod_batch_signature(nif: &NifFile, shape: &NifBlock) -> String {
    let get = |name: &str| shape.get_field(name).and_then(|v| block_at(nif, ref_id(v)));
    format!("{}##{}", block_signature(get("Shader Property")), block_signature(get("Alpha Property")))
}

fn collect_shape_world_transforms<'a>(
    nif: &'a NifFile,
    block: &'a NifBlock,
    shapes: &BTreeMap<u32, PreparedShape>,
    parent_world: Mat4,
    out: &mut Vec<(&'a NifBlock, Mat4)>,
) {
    if is_type(&block.type_name, "NiNode") {
        let world = parent_world * node_transform(block);
        for id in ref_list(block.get_field("Children")) {
            if let Some(child) = block_at(nif, id) {
                collect_shape_world_transforms(nif, child, shapes, world, out);
            }
        }
    } else if (is_tri_based(&block.type_name) || block.type_name == "BSGeometry")
        && let Some(ps) = shapes.get(&(block.block_id as u32))
    {
        out.push((block, parent_world * ps.transform));
    }
}

fn prepare_lod_render_batches(nif: &NifFile, shapes: &BTreeMap<u32, PreparedShape>) -> Vec<PreparedRenderBatch> {
    let Some(root) = nif.blocks.first() else { return Vec::new() };
    let mut items = Vec::new();
    collect_shape_world_transforms(nif, root, shapes, Mat4::IDENTITY, &mut items);
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<(&NifBlock, Mat4)>> = HashMap::new();
    for item in items {
        let sig = lod_batch_signature(nif, item.0);
        if !groups.contains_key(&sig) {
            order.push(sig.clone());
        }
        groups.entry(sig).or_default().push(item);
    }
    order
        .iter()
        .enumerate()
        .map(|(index, sig)| {
            let group = &groups[sig];
            let parts: Vec<(&PreparedShape, Mat4)> =
                group.iter().map(|(b, w)| (&shapes[&(b.block_id as u32)], *w)).collect();
            let source_ids: Vec<u32> = group.iter().map(|(b, _)| b.block_id as u32).collect();
            combine_batch(format!("BTO batch {} ({} shapes)", index + 1, group.len()), source_ids, &parts)
        })
        .collect()
}

fn combine_batch(name: String, source_block_ids: Vec<u32>, items: &[(&PreparedShape, Mat4)]) -> PreparedRenderBatch {
    let all = |f: fn(&PreparedShape) -> bool| items.iter().all(|(ps, _)| f(ps));
    let (use_colors, use_tangents, use_bitangents, use_uv2) = (
        all(|p| p.colors.is_some()),
        all(|p| p.tangents.is_some()),
        all(|p| p.bitangents.is_some()),
        all(|p| p.uv2.is_some()),
    );
    let block_id = source_block_ids[0];
    let mut batch = PreparedRenderBatch {
        name,
        block_id,
        material_shape_id: block_id,
        source_block_ids,
        verts: Vec::new(),
        normals: Vec::new(),
        uvs: Vec::new(),
        tris: Vec::new(),
        colors: use_colors.then(Vec::new),
        tangents: use_tangents.then(Vec::new),
        bitangents: use_bitangents.then(Vec::new),
        uv2: use_uv2.then(Vec::new),
    };
    for (ps, world) in items {
        let offset = batch.verts.len() as u32;
        batch.verts.extend(transform_positions(&ps.verts, *world));
        batch.normals.extend(transform_directions(&ps.normals, *world));
        batch.uvs.extend_from_slice(&ps.uvs);
        batch.tris.extend(ps.tris.iter().map(|t| t.map(|i| i + offset)));
        if let (Some(dst), Some(src)) = (&mut batch.colors, &ps.colors) {
            dst.extend_from_slice(src);
        }
        if let (Some(dst), Some(src)) = (&mut batch.tangents, &ps.tangents) {
            dst.extend(transform_directions(src, *world));
        }
        if let (Some(dst), Some(src)) = (&mut batch.bitangents, &ps.bitangents) {
            dst.extend(transform_directions(src, *world));
        }
        if let (Some(dst), Some(src)) = (&mut batch.uv2, &ps.uv2) {
            dst.extend_from_slice(src);
        }
    }
    batch
}
