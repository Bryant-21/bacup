//! Collision overlay drawing. The line and shape data come from `nif::collision` through
//! `SceneNode::collision_overlay`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::error::Result;
use crate::frame::FrameInfo;
use crate::gpu::Gpu;
use crate::overlay::{DrawStyle, LineBatch, LineBuffer, OverlayPrograms, SolidBuffer, SolidVertex};
use crate::scene::SceneNode;

const WIRE_WIDTH: f32 = 2.0;
const SELECTED_SOLID_COLOR: [f32; 4] = [1.0, 0.55, 0.12, 0.85];

/// One virtual shape, or a whole body when `shape_index` is `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollisionShapeSelection {
    pub nif_id: String,
    pub block_id: usize,
    pub body_id: Option<usize>,
    pub shape_index: Option<usize>,
}

/// A real block selected while no scene node is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollisionBlockSelection {
    pub nif_id: Option<String>,
    pub block_id: usize,
}

/// What the selected solid is built from; compared to know when to rebuild it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionKey {
    None,
    Shape(CollisionShapeSelection),
    Block(CollisionBlockSelection),
}

/// A collision shape in world space.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapeMesh {
    pub nif_id: String,
    pub source_block_id: usize,
    pub body_id: Option<usize>,
    pub shape_index: Option<usize>,
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

/// Wireframe lines (2 px) and shape meshes of every node's collision overlay, in world space.
pub fn collect_overlays(root: &SceneNode) -> (LineBatch, Vec<ShapeMesh>) {
    fn walk(node: &SceneNode, lines: &mut LineBatch, shapes: &mut Vec<ShapeMesh>) {
        if let Some(overlay) = node.collision_overlay.as_deref().filter(|o| !o.positions.is_empty()) {
            let world = |p: &[f32; 3]| node.world.transform_point3((*p).into()).to_array();
            for pair in overlay.positions.chunks_exact(2) {
                lines.push(world(&pair[0]), world(&pair[1]), overlay.color);
            }
            for shape in &overlay.shapes {
                shapes.push(ShapeMesh {
                    nif_id: node.nif_id.clone(),
                    source_block_id: shape.source_block_id,
                    body_id: shape.body_id,
                    shape_index: shape.shape_index,
                    vertices: shape.vertices.iter().map(world).collect(),
                    triangles: shape.triangles.clone(),
                });
            }
        }
        for child in &node.children {
            walk(child, lines, shapes);
        }
    }
    let mut lines = LineBatch::new(WIRE_WIDTH);
    let mut shapes = Vec::new();
    walk(root, &mut lines, &mut shapes);
    (lines, shapes)
}

/// Changes whenever a collision-bearing node's overlay or world transform does.
fn scene_signature(root: &SceneNode) -> u64 {
    fn walk(node: &SceneNode, hasher: &mut DefaultHasher) {
        if let Some(overlay) = &node.collision_overlay {
            (Arc::as_ptr(overlay) as usize).hash(hasher);
            node.nif_id.hash(hasher);
            node.world.to_cols_array().map(f32::to_bits).hash(hasher);
        }
        for child in &node.children {
            walk(child, hasher);
        }
    }
    let mut hasher = DefaultHasher::new();
    walk(root, &mut hasher);
    hasher.finish()
}

#[derive(Default, Clone)]
struct CollisionCache {
    programs: Option<Arc<OverlayPrograms>>,
    built: bool,
    signature: u64,
    lines: Option<LineBuffer>,
    shapes: Vec<ShapeMesh>,
    solid: Option<SolidBuffer>,
    solid_key: Option<SelectionKey>,
}

impl std::fmt::Debug for CollisionCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CollisionCache").field("shapes", &self.shapes.len()).finish_non_exhaustive()
    }
}

/// The collision overlay of a [`crate::SceneRenderer`]. `visible` is the global wireframe toggle; a selection
/// draws its solid even when `visible` is off.
#[derive(Debug, Default, Clone)]
pub struct CollisionView {
    pub visible: bool,
    pub shape: Option<CollisionShapeSelection>,
    pub block: Option<CollisionBlockSelection>,
    cache: CollisionCache,
}

impl CollisionView {
    pub fn selection_requested(&self) -> bool {
        self.shape.is_some() || self.block.is_some()
    }

    pub fn wants_draw(&self) -> bool {
        self.visible || self.selection_requested()
    }

    /// The key plus the meshes the current selection names.
    pub fn selected_shapes<'a>(&self, shapes: &'a [ShapeMesh]) -> (SelectionKey, Vec<&'a ShapeMesh>) {
        if let Some(virtual_shape) = &self.shape {
            let selected = shapes
                .iter()
                .filter(|s| {
                    s.nif_id == virtual_shape.nif_id
                        && s.source_block_id == virtual_shape.block_id
                        && s.body_id == virtual_shape.body_id
                        && (virtual_shape.shape_index.is_none() || s.shape_index == virtual_shape.shape_index)
                })
                .collect();
            return (SelectionKey::Shape(virtual_shape.clone()), selected);
        }
        let Some(block) = &self.block else { return (SelectionKey::None, Vec::new()) };
        let selected = shapes
            .iter()
            .filter(|s| {
                s.source_block_id == block.block_id && block.nif_id.as_ref().is_none_or(|id| *id == s.nif_id)
            })
            .collect();
        (SelectionKey::Block(block.clone()), selected)
    }

    fn rebuild(&mut self, gpu: &Gpu, programs: &OverlayPrograms, root: Option<&SceneNode>, signature: u64) {
        let (lines, shapes) = root.map(collect_overlays).unwrap_or_default();
        self.cache.lines = programs.upload_lines(gpu, &lines);
        self.cache.shapes = shapes;
        self.cache.solid_key = None;
        self.cache.signature = signature;
        self.cache.built = true;
    }

    fn rebuild_solid(&mut self, gpu: &Gpu, programs: &OverlayPrograms) {
        let (key, selected) = self.selected_shapes(&self.cache.shapes);
        let vertices: Vec<SolidVertex> = selected
            .iter()
            .flat_map(|shape| {
                shape
                    .triangles
                    .iter()
                    .flatten()
                    .map(|&i| SolidVertex { position: shape.vertices[i as usize], color: SELECTED_SOLID_COLOR })
            })
            .collect();
        self.cache.solid = programs.upload_triangles(gpu, &vertices);
        self.cache.solid_key = Some(key);
    }

    pub(crate) fn draw(
        &mut self,
        gpu: &Gpu,
        root: Option<&SceneNode>,
        pass: &mut wgpu::RenderPass<'_>,
        frame: &FrameInfo,
    ) -> Result<()> {
        let programs = match &self.cache.programs {
            Some(programs) => programs.clone(),
            None => {
                let programs = Arc::new(OverlayPrograms::new(gpu)?);
                self.cache.programs = Some(programs.clone());
                programs
            }
        };
        let signature = root.map_or(0, scene_signature);
        if !self.cache.built || signature != self.cache.signature {
            self.rebuild(gpu, &programs, root, signature);
        }
        let key = self.selected_shapes(&self.cache.shapes).0;
        if self.cache.solid_key.as_ref() != Some(&key) {
            self.rebuild_solid(gpu, &programs);
        }

        let view_proj = frame.proj * frame.view;
        let viewport = (frame.width, frame.height);
        if let Some(solid) = &self.cache.solid {
            let style = DrawStyle { depth_test: true, blend: true };
            programs.draw_triangles(gpu, pass, solid, view_proj, viewport, style);
        }
        if let (true, Some(lines)) = (self.visible, &self.cache.lines) {
            let style = DrawStyle { depth_test: false, blend: true };
            programs.draw_lines(gpu, pass, lines, view_proj, viewport, style);
        }
        Ok(())
    }
}
