//! Connect-point overlay.
//!
//! `BSConnectPoint::Parents` draw as small crosses at each point's world position with a link back to the
//! owner node; `BSConnectPoint::Children` only have names, so they draw at the owner node. World transforms come
//! from `nif_core` (`NifFile::world_transform`). Labels are projected for the UI to draw.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use glam::{Mat4, Vec2, Vec3};
use nif_core::model::{NifBlock, NifFile, NifValue};
use nif_core::operations::access::{field, field_num, ref_list, string_field, vec3_lenient};
use nif_core::operations::nif_file_ext::Transform;
use nif_core::schema::SCHEMA;

use crate::frame::FrameInfo;
use crate::gpu::Gpu;
use crate::overlay::{Cross, DrawStyle, LineBatch, LineBuffer, Labels, Overlay, OverlayPrograms};
use crate::scene::SceneNode;

pub const MARKER_SIZE: f32 = 1.0;
pub const LINK_COLOR: [f32; 4] = [0.9, 0.6, 0.2, 1.0];
pub const MARKER_COLOR: [f32; 4] = [1.0, 0.8, 0.2, 1.0];
pub const SELECTED_COLOR: [f32; 4] = [0.2, 1.0, 0.6, 1.0];
pub const LABEL_COLOR: [f32; 4] = [1.0, 0.9, 0.5, 1.0];
pub const LABEL_SELECTED_COLOR: [f32; 4] = [0.3, 1.0, 0.7, 1.0];
pub const CHILD_MARKER_COLOR: [f32; 4] = [0.4, 0.7, 1.0, 1.0];
pub const CHILD_LABEL_COLOR: [f32; 4] = [0.5, 0.8, 1.0, 1.0];

const PARENTS: &str = "BSConnectPoint::Parents";
const CHILDREN: &str = "BSConnectPoint::Children";
/// Starfield (bs_version >= 170) stores point translations relative to the named Parent node.
const STARFIELD_BS_VERSION: u32 = 170;
/// Label offset above the marker, in pixels.
const LABEL_Y_OFFSET: f32 = 16.0;

type Mat3 = [[f64; 3]; 3];

/// A NIF attached to a connect point of another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedNif {
    pub attachment_point: String,
    pub file_path: String,
}

/// One NIF session of the registry.
pub struct ConnectPointSource<'a> {
    pub nif_id: &'a str,
    pub nif: &'a NifFile,
    pub attached: &'a [AttachedNif],
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectPointLabel {
    pub text: String,
    pub position: [f32; 3],
    pub selected: bool,
    pub child: bool,
}

impl ConnectPointLabel {
    pub fn color(&self) -> [f32; 4] {
        if self.selected {
            LABEL_SELECTED_COLOR
        } else if self.child {
            CHILD_LABEL_COLOR
        } else {
            LABEL_COLOR
        }
    }
}

/// A label that is in front of the camera, with the viewport position its text is centred on.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedLabel {
    pub text: String,
    pub position: Vec2,
    pub color: [f32; 4],
}

/// Lightweight node for gizmo and picking, one per visible parent point, with the routing metadata the app
/// needs to write a move back.
#[derive(Debug, Clone)]
pub struct ConnectPointNode {
    pub node: SceneNode,
    pub cp_block_id: usize,
    pub cp_index: usize,
    pub owner_id: usize,
    pub owner_world_rot: Mat3,
}

#[derive(Debug, Clone, Default)]
pub struct ConnectPointGeometry {
    pub lines: LineBatch,
    pub labels: Vec<ConnectPointLabel>,
    pub nodes: Vec<ConnectPointNode>,
}

fn is_node(block: &NifBlock) -> bool {
    SCHEMA.is_subtype_of(&block.type_name, "NiNode")
}

fn text(value: &NifValue) -> Option<String> {
    match value {
        NifValue::String(s) | NifValue::Char(s) => Some(s.clone()),
        NifValue::Array(items) => Some(items.iter().filter_map(text).collect()),
        _ => None,
    }
}

fn mat_vec(m: &Mat3, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

fn mat_mul(a: &Mat3, b: &Mat3) -> Mat3 {
    [0, 1, 2].map(|r| [0, 1, 2].map(|c| a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c]))
}

/// The quaternion is `(w, x, y, z)` and is normalised first.
fn quat_to_matrix([mut w, mut x, mut y, mut z]: [f64; 4]) -> Mat3 {
    let n = (w * w + x * x + y * y + z * z).sqrt();
    if n > 1e-12 {
        (w, x, y, z) = (w / n, x / n, y / n, z / n);
    }
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

/// The point's own rotation, only when it has a `w` component.
fn own_rotation(cp: &NifValue) -> Option<Mat3> {
    match field(cp, "Rotation")? {
        q @ NifValue::Struct(_) => {
            let w = field_num(q, "w")?;
            let component = |name| field_num(q, name).unwrap_or(0.0);
            Some(quat_to_matrix([w, component("x"), component("y"), component("z")]))
        }
        NifValue::Quaternion(q) => Some(quat_to_matrix(q.map(f64::from))),
        _ => None,
    }
}

/// World position and rotation of a point whose owner node has world transform `owner`.
fn place(owner: &Transform, cp: &NifValue) -> ([f64; 3], Mat3) {
    let local = vec3_lenient(field(cp, "Translation"));
    let rotated = mat_vec(&owner.rotation, local);
    let position = [0, 1, 2].map(|i| rotated[i] + owner.translation[i]);
    let rotation = own_rotation(cp).map_or(owner.rotation, |own| mat_mul(&owner.rotation, &own));
    (position, rotation)
}

struct Owners {
    name_to_block: HashMap<String, usize>,
    extra_data_owner: HashMap<usize, usize>,
}

impl Owners {
    fn of(nif: &NifFile) -> Self {
        let mut name_to_block = HashMap::new();
        let mut extra_data_owner = HashMap::new();
        for block in &nif.blocks {
            let name = string_field(block, "Name");
            if !name.is_empty() {
                name_to_block.insert(name, block.block_id);
            }
            if !is_node(block) {
                continue;
            }
            for id in ref_list(block.get_field("Extra Data List")).into_iter().filter(|id| *id >= 0) {
                extra_data_owner.insert(id as usize, block.block_id);
            }
        }
        Self { name_to_block, extra_data_owner }
    }

    fn fallback(&self, block_id: usize) -> usize {
        self.extra_data_owner.get(&block_id).copied().unwrap_or(0)
    }

    /// Starfield resolves each point's named Parent; other games use the block's owner.
    fn point_owner(&self, nif: &NifFile, cp: &NifValue, fallback: usize) -> usize {
        if nif.header.bs_version < STARFIELD_BS_VERSION {
            return fallback;
        }
        let parent = field(cp, "Parent").and_then(text).unwrap_or_default();
        self.name_to_block.get(&parent).copied().unwrap_or(fallback)
    }
}

fn connect_points(block: &NifBlock) -> &[NifValue] {
    match block.get_field("Connect Points") {
        Some(NifValue::Array(points)) => points,
        _ => &[],
    }
}

fn point_name(cp: &NifValue) -> Option<String> {
    field(cp, "Name").and_then(text)
}

/// World position and rotation of the named connect point, for syncing attachment nodes.
pub fn compute_cp_world_transform(nif: &NifFile, cp_name: &str) -> Option<([f64; 3], [[f64; 3]; 3])> {
    let owners = Owners::of(nif);
    for block in nif.blocks.iter().filter(|b| b.type_name == PARENTS) {
        let fallback = owners.fallback(block.block_id);
        for cp in connect_points(block) {
            if !matches!(cp, NifValue::Struct(_)) || point_name(cp).unwrap_or_default() != cp_name {
                continue;
            }
            let owner = owners.point_owner(nif, cp, fallback);
            return Some(place(&nif.world_transform(owner), cp));
        }
    }
    None
}

/// Marker size for a scene of this radius: about 2% of it, clamped.
pub fn marker_size_for_scene(scene_radius: f32) -> f32 {
    if scene_radius > 0.0 { (scene_radius * 0.02).max(0.005) } else { MARKER_SIZE }
}

pub struct ConnectPointDisplay {
    visible: bool,
    needs_rebuild: bool,
    marker_size: f32,
    selected_block: Option<usize>,
    selected_index: Option<usize>,
    labels: Vec<ConnectPointLabel>,
    nodes: Vec<ConnectPointNode>,
    lines: Option<LineBuffer>,
    programs: Option<Arc<OverlayPrograms>>,
}

impl Default for ConnectPointDisplay {
    fn default() -> Self {
        Self {
            visible: false,
            needs_rebuild: false,
            marker_size: MARKER_SIZE,
            selected_block: None,
            selected_index: None,
            labels: Vec::new(),
            nodes: Vec::new(),
            lines: None,
            programs: None,
        }
    }
}

impl ConnectPointDisplay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Hiding releases the buffers and labels; showing asks the app to call [`Self::rebuild`].
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if visible {
            self.needs_rebuild = true;
        } else {
            self.release();
            self.labels.clear();
        }
    }

    pub fn needs_rebuild(&self) -> bool {
        self.needs_rebuild
    }

    pub fn marker_size(&self) -> f32 {
        self.marker_size
    }

    pub fn set_scene_radius(&mut self, scene_radius: f32) {
        self.marker_size = marker_size_for_scene(scene_radius);
    }

    pub fn labels(&self) -> &[ConnectPointLabel] {
        &self.labels
    }

    pub fn nodes(&self) -> &[ConnectPointNode] {
        &self.nodes
    }

    /// Select one point of a block, or all of them with `cp_index` `None` (the scene tree calls this).
    pub fn select_connect_point(&mut self, block_id: usize, cp_index: Option<usize>) {
        self.selected_block = Some(block_id);
        self.selected_index = cp_index;
        self.visible = true;
        self.needs_rebuild = true;
    }

    /// Selection changed in the scene tree: `None` for no selection, else the block id and its type name
    /// (`None` when the block is gone). Connect-point blocks show all their points; anything else hides.
    pub fn on_selection_changed(&mut self, selected: Option<(usize, Option<&str>)>) {
        match selected {
            None => {
                self.selected_block = None;
                self.selected_index = None;
                if self.visible {
                    self.needs_rebuild = true;
                }
            }
            Some((block_id, type_name)) => {
                let is_connect_point = matches!(type_name, Some(PARENTS | CHILDREN));
                self.selected_block = is_connect_point.then_some(block_id);
                self.selected_index = None;
                self.visible = is_connect_point;
                self.needs_rebuild = true;
            }
        }
    }

    /// Segments, labels and nodes of one NIF.
    pub fn collect(&self, nif: &NifFile, nif_id: &str, attached: &[AttachedNif]) -> ConnectPointGeometry {
        let mut out = ConnectPointGeometry { lines: LineBatch::new(1.0), ..Default::default() };
        let parents: Vec<&NifBlock> = nif.blocks.iter().filter(|b| b.type_name == PARENTS).collect();
        let children: Vec<&NifBlock> = nif.blocks.iter().filter(|b| b.type_name == CHILDREN).collect();
        if parents.is_empty() && children.is_empty() {
            return out;
        }
        let owners = Owners::of(nif);
        let selected_type = self.selected_block.and_then(|id| nif.get_block(id)).map(|b| b.type_name.as_str());
        let show_parents = selected_type != Some(CHILDREN);
        let show_children = selected_type != Some(PARENTS);
        let size = self.marker_size;

        for block in parents.iter().filter(|_| show_parents) {
            let fallback = owners.fallback(block.block_id);
            let block_selected = Some(block.block_id) == self.selected_block;
            let fallback_owner = nif.world_transform(fallback);
            for (i, cp) in connect_points(block).iter().enumerate() {
                if !matches!(cp, NifValue::Struct(_)) {
                    continue;
                }
                if block_selected && self.selected_index.is_some_and(|selected| selected != i) {
                    continue;
                }
                let name = point_name(cp).unwrap_or_else(|| format!("CP_{i}"));
                let owner_id = owners.point_owner(nif, cp, fallback);
                let owner = if owner_id == fallback { fallback_owner } else { nif.world_transform(owner_id) };
                let (world, world_rot) = place(&owner, cp);
                let position = world.map(|c| c as f32);
                let is_selected = block_selected && self.selected_index.is_none_or(|selected| selected == i);

                let color = if is_selected { SELECTED_COLOR } else { MARKER_COLOR };
                Cross::new(position, size, color).push_rays(&mut out.lines);
                out.lines.push(position, owner.translation.map(|c| c as f32), LINK_COLOR);

                let attached_name = attached
                    .iter()
                    .find(|child| child.attachment_point == name)
                    .and_then(|child| Path::new(&child.file_path).file_name())
                    .map(|file| file.to_string_lossy().into_owned());
                let text = match attached_name {
                    Some(file) => format!("{name} \u{2192} {file}"),
                    None => name.clone(),
                };
                out.labels.push(ConnectPointLabel { text, position, selected: is_selected, child: false });

                let mut node = SceneNode::new(name, Some(block.block_id as u32), nif_id);
                node.world = Mat4::from_translation(Vec3::from(position));
                node.bound_center = Vec3::from(position);
                node.bound_radius = size * 3.0;
                out.nodes.push(ConnectPointNode {
                    node,
                    cp_block_id: block.block_id,
                    cp_index: i,
                    owner_id,
                    owner_world_rot: world_rot,
                });
            }
        }

        for block in children.iter().filter(|_| show_children) {
            let owner = nif.world_transform(owners.fallback(block.block_id));
            let block_selected = Some(block.block_id) == self.selected_block;
            let names: Vec<String> = match block.get_field("Point Name") {
                Some(NifValue::Array(items)) => items.iter().map(|v| text(v).unwrap_or_default()).collect(),
                Some(value) => text(value).into_iter().collect(),
                None => Vec::new(),
            };
            for (i, name) in names.iter().enumerate() {
                if block_selected && self.selected_index.is_some_and(|selected| selected != i) {
                    continue;
                }
                // Children have no transform of their own: sit at the owner, nudged per index.
                let [ox, oy, oz] = owner.translation.map(|c| c as f32);
                let position = [ox + i as f32 * size * 0.5, oy, oz];
                let is_selected = block_selected && self.selected_index.is_none_or(|selected| selected == i);
                let color = if is_selected { SELECTED_COLOR } else { CHILD_MARKER_COLOR };
                Cross::new(position, size, color).push_rays(&mut out.lines);
                let label = if name.starts_with("C-") { name.clone() } else { format!("C:{name}") };
                out.labels.push(ConnectPointLabel { text: label, position, selected: is_selected, child: true });
            }
        }
        out
    }

    fn programs(&mut self, gpu: &Gpu) -> Option<Arc<OverlayPrograms>> {
        if self.programs.is_none() {
            match OverlayPrograms::new(gpu) {
                Ok(programs) => self.programs = Some(Arc::new(programs)),
                Err(err) => log::warn!("connect point overlay unavailable: {err}"),
            }
        }
        self.programs.clone()
    }

    /// Rebuild the geometry from every NIF of the registry; `scene_radius` scales the markers.
    pub fn rebuild(&mut self, gpu: &Gpu, sources: &[ConnectPointSource], scene_radius: f32) {
        self.release();
        self.labels.clear();
        self.nodes.clear();
        self.needs_rebuild = false;
        self.set_scene_radius(scene_radius);
        if !self.visible {
            return;
        }
        let mut lines = LineBatch::new(1.0);
        for source in sources.iter().filter(|s| !s.nif.blocks.is_empty()) {
            let geometry = self.collect(source.nif, source.nif_id, source.attached);
            for segment in geometry.lines.segments() {
                lines.push_gradient(segment.p0, segment.c0, segment.p1, segment.c1);
            }
            self.labels.extend(geometry.labels);
            self.nodes.extend(geometry.nodes);
        }
        if let Some(programs) = self.programs(gpu) {
            self.lines = programs.upload_lines(gpu, &lines);
        }
    }

    /// Labels in front of the camera, positioned for the UI to draw centred.
    pub fn projected_labels(&self, view_proj: Mat4, viewport_pos: Vec2, viewport_size: Vec2) -> Vec<ProjectedLabel> {
        if !self.visible {
            return Vec::new();
        }
        self.labels
            .iter()
            .filter_map(|label| {
                let position =
                    Labels::project(Vec3::from(label.position), view_proj, viewport_pos, viewport_size, LABEL_Y_OFFSET)?;
                Some(ProjectedLabel { text: label.text.clone(), position, color: label.color() })
            })
            .collect()
    }

    fn release(&mut self) {
        self.lines = None;
    }
}

impl Overlay for ConnectPointDisplay {
    fn draw(&mut self, gpu: &Gpu, pass: &mut wgpu::RenderPass<'_>, frame: &FrameInfo) {
        if !self.visible || self.lines.is_none() {
            return;
        }
        let Some(programs) = self.programs(gpu) else { return };
        let Some(lines) = &self.lines else { return };
        let style = DrawStyle { depth_test: false, blend: false };
        programs.draw_lines(gpu, pass, lines, frame.proj * frame.view, (frame.width, frame.height), style);
    }
}
