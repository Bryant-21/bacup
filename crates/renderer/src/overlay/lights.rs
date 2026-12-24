//! Point-light overlay: port of the NIF editor's `light_display.py`.
//!
//! Each NiPointLight draws as a wireframe octahedron at its world position plus a radius circle in the XY
//! plane, with a name label; the extracted [`PointLight`]s feed the viewport's light uniforms, and one mesh-less
//! [`SceneNode`] per light serves gizmo and picking.

use std::collections::HashMap;
use std::sync::Arc;

use glam::{Mat4, Vec2, Vec3};
use nif_core::model::{NifBlock, NifFile, NifValue};
use nif_core::operations::access::{field_num, num, ref_list, string_field};
use nif_core::operations::nif_file_ext::Transform;
use nif_core::schema::SCHEMA;

use crate::frame::FrameInfo;
use crate::gpu::Gpu;
use crate::overlay::connect_point::ProjectedLabel;
use crate::overlay::{DrawStyle, LineBatch, LineBuffer, Labels, Overlay, OverlayPrograms};
use crate::scene::SceneNode;

pub const ICON_SIZE: f32 = 2.0;
pub const RADIUS_SEGMENTS: usize = 32;
pub const SELECTED_COLOR: [f32; 4] = [0.2, 1.0, 0.6, 1.0];
pub const LABEL_COLOR: [f32; 4] = [1.0, 0.95, 0.5, 1.0];
pub const LABEL_SELECTED_COLOR: [f32; 4] = [0.3, 1.0, 0.7, 1.0];
const LABEL_Y_OFFSET: f32 = 20.0;

/// One light for the shader: a smooth quadratic falloff fitted to `radius` instead of the NIF's raw
/// attenuation, which FO4 interprets differently.
#[derive(Debug, Clone, PartialEq)]
pub struct PointLight {
    pub block_id: usize,
    pub position: [f32; 3],
    /// Diffuse colour times the dimmer.
    pub color: [f32; 3],
    pub radius: f32,
    pub const_atten: f32,
    pub linear_atten: f32,
    pub quad_atten: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LightLabel {
    pub text: String,
    pub position: [f32; 3],
    pub selected: bool,
}

#[derive(Debug, Clone, Default)]
pub struct LightGeometry {
    pub lines: LineBatch,
    pub labels: Vec<LightLabel>,
    pub lights: Vec<PointLight>,
    pub nodes: Vec<SceneNode>,
}

pub fn is_point_light(type_name: &str) -> bool {
    matches!(type_name, "NiPointLight" | "BSLight") || SCHEMA.is_subtype_of(type_name, "NiPointLight")
}

/// Distance where `1/(c + l·d + q·d²)` falls to 1%; 50 when the attenuation is negligible.
pub fn estimate_radius(constant: f64, linear: f64, quadratic: f64) -> f64 {
    let target = 100.0;
    if quadratic > 1e-6 {
        let disc = linear * linear - 4.0 * quadratic * (constant - target);
        if disc >= 0.0 {
            return (-linear + disc.sqrt()) / (2.0 * quadratic);
        }
    } else if linear > 1e-6 {
        return (target - constant) / linear;
    }
    50.0
}

/// Parent of every block listed in a node's `Children` or `Effects` (lights hang off either).
fn parent_map(nif: &NifFile) -> HashMap<usize, usize> {
    let mut parents = HashMap::new();
    for block in nif.blocks.iter().filter(|b| SCHEMA.is_subtype_of(&b.type_name, "NiNode")) {
        for name in ["Children", "Effects"] {
            for child in ref_list(block.get_field(name)).into_iter().filter(|r| *r >= 0) {
                parents.insert(child as usize, block.block_id);
            }
        }
    }
    parents
}

pub fn light_world_position(nif: &NifFile, block_id: usize, parents: &HashMap<usize, usize>) -> [f64; 3] {
    let mut chain = vec![block_id];
    while let Some(&parent) = parents.get(chain.last().unwrap()) {
        if chain.contains(&parent) {
            break;
        }
        chain.push(parent);
    }
    chain
        .iter()
        .rev()
        .filter_map(|&id| nif.get_block(id))
        .fold(Transform::IDENTITY, |world, block| world.compose(&Transform::from_block(block)))
        .translation
}

/// A missing or zero field takes the default.
fn or_default(block: &NifBlock, name: &str, default: f64) -> f64 {
    block.get_field(name).and_then(num).filter(|v| *v != 0.0).unwrap_or(default)
}

fn color3(block: &NifBlock, name: &str, default: f64) -> [f64; 3] {
    let value = block.get_field(name);
    let channel = |k| match value {
        Some(v @ NifValue::Struct(_)) => field_num(v, k).unwrap_or(default),
        Some(NifValue::Color3(c)) => f64::from(c[["r", "g", "b"].iter().position(|n| *n == k).unwrap()]),
        Some(NifValue::Color4(c)) => f64::from(c[["r", "g", "b"].iter().position(|n| *n == k).unwrap()]),
        _ => default,
    };
    [channel("r"), channel("g"), channel("b")]
}

fn light_name(block: &NifBlock) -> String {
    let name = string_field(block, "Name");
    if name.is_empty() { format!("Light_{}", block.block_id) } else { name }
}

/// Lines, labels, shader lights and pick nodes for every point light of `nif`.
pub fn collect_lights(nif: &NifFile, nif_id: &str, selected: Option<usize>) -> LightGeometry {
    let mut out = LightGeometry { lines: LineBatch::new(1.0), ..Default::default() };
    let parents = parent_map(nif);
    for block in nif.blocks.iter().filter(|b| is_point_light(&b.type_name)) {
        let world = light_world_position(nif, block.block_id, &parents);
        let position = world.map(|c| c as f32);
        let [r, g, b] = color3(block, "Diffuse Color", 1.0);
        let dimmer = or_default(block, "Dimmer", 1.0);
        // FO4 stores the radius in Specular Color (R = G = B = radius); a real colour (<= 1) means estimate.
        let spec_r = color3(block, "Specular Color", 0.0)[0];
        let radius = if spec_r > 1.0 {
            spec_r
        } else {
            let constant = block.get_field("Constant Attenuation").and_then(num).unwrap_or(0.0);
            estimate_radius(constant, or_default(block, "Linear Attenuation", 1.0), block.get_field("Quadratic Attenuation").and_then(num).unwrap_or(0.0))
        };
        let light_rgb = [r * dimmer, g * dimmer, b * dimmer].map(|c| c as f32);
        out.lights.push(PointLight {
            block_id: block.block_id,
            position,
            color: light_rgb,
            radius: radius as f32,
            const_atten: 1.0,
            linear_atten: 0.0,
            quad_atten: 1.0 / (radius * radius).max(1.0) as f32,
        });

        let name = light_name(block);
        let mut node = SceneNode::new(name.clone(), Some(block.block_id as u32), nif_id);
        node.world = Mat4::from_translation(Vec3::from(position));
        node.bound_center = Vec3::from(position);
        node.bound_radius = ICON_SIZE * 2.0;
        out.nodes.push(node);

        let is_selected = selected == Some(block.block_id);
        let (icon, circle) = if is_selected {
            (SELECTED_COLOR, [SELECTED_COLOR[0], SELECTED_COLOR[1], SELECTED_COLOR[2], 0.5])
        } else {
            let brightness = r.max(g).max(b).max(0.3);
            let tint = |c: f64| (c / brightness * 0.8 + 0.2).min(1.0) as f32;
            let icon = [tint(r), tint(g), tint(b), 1.0];
            (icon, [icon[0], icon[1], icon[2], 0.4])
        };
        push_octahedron(&mut out.lines, position, ICON_SIZE, icon);
        if radius > 0.0 {
            push_circle(&mut out.lines, position, radius as f32, circle);
        }
        out.labels.push(LightLabel { text: name, position, selected: is_selected });
    }
    out
}

fn push_octahedron(lines: &mut LineBatch, [x, y, z]: [f32; 3], size: f32, color: [f32; 4]) {
    let (top, bottom) = ([x, y, z + size], [x, y, z - size]);
    let ring = [[x + size, y, z], [x, y + size, z], [x - size, y, z], [x, y - size, z]];
    for i in 0..4 {
        lines.push(top, ring[i], color);
        lines.push(bottom, ring[i], color);
        lines.push(ring[i], ring[(i + 1) % 4], color);
    }
}

fn push_circle(lines: &mut LineBatch, [x, y, z]: [f32; 3], radius: f32, color: [f32; 4]) {
    let point = |i: usize| {
        let a = std::f32::consts::TAU * (i % RADIUS_SEGMENTS) as f32 / RADIUS_SEGMENTS as f32;
        [x + a.cos() * radius, y + a.sin() * radius, z]
    };
    for i in 0..RADIUS_SEGMENTS {
        lines.push(point(i), point(i + 1), color);
    }
}

pub struct LightDisplay {
    visible: bool,
    needs_rebuild: bool,
    selected: Option<usize>,
    labels: Vec<LightLabel>,
    point_lights: Vec<PointLight>,
    nodes: Vec<SceneNode>,
    lines: Option<LineBuffer>,
    programs: Option<Arc<OverlayPrograms>>,
}

impl Default for LightDisplay {
    fn default() -> Self {
        Self { visible: true, needs_rebuild: false, selected: None, labels: Vec::new(), point_lights: Vec::new(), nodes: Vec::new(), lines: None, programs: None }
    }
}

impl LightDisplay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if visible {
            self.needs_rebuild = true;
        } else {
            self.lines = None;
            self.labels.clear();
        }
    }

    pub fn needs_rebuild(&self) -> bool {
        self.needs_rebuild
    }

    pub fn point_lights(&self) -> &[PointLight] {
        &self.point_lights
    }

    pub fn light_nodes(&self) -> &[SceneNode] {
        &self.nodes
    }

    pub fn labels(&self) -> &[LightLabel] {
        &self.labels
    }

    /// Selection changed: `None`, or the block id and whether that block is a point light.
    pub fn on_selection_changed(&mut self, selected: Option<(usize, bool)>) {
        match selected {
            Some((block_id, true)) => {
                self.selected = Some(block_id);
                self.needs_rebuild = true;
            }
            _ => {
                if self.selected.take().is_some() || (selected.is_none() && self.visible && !self.point_lights.is_empty()) {
                    self.needs_rebuild = true;
                }
            }
        }
    }

    pub fn rebuild(&mut self, gpu: &Gpu, nif: Option<&NifFile>, nif_id: &str) {
        self.lines = None;
        self.labels.clear();
        self.point_lights.clear();
        self.nodes.clear();
        self.needs_rebuild = false;
        let Some(nif) = nif else { return };
        let geometry = collect_lights(nif, nif_id, self.selected);
        self.labels = geometry.labels;
        self.point_lights = geometry.lights;
        self.nodes = geometry.nodes;
        if geometry.lines.segments().is_empty() {
            return;
        }
        if self.programs.is_none() {
            match OverlayPrograms::new(gpu) {
                Ok(programs) => self.programs = Some(Arc::new(programs)),
                Err(err) => log::warn!("light overlay unavailable: {err}"),
            }
        }
        if let Some(programs) = &self.programs {
            self.lines = programs.upload_lines(gpu, &geometry.lines);
        }
    }

    pub fn projected_labels(&self, view_proj: Mat4, viewport_pos: Vec2, viewport_size: Vec2) -> Vec<ProjectedLabel> {
        if !self.visible {
            return Vec::new();
        }
        self.labels
            .iter()
            .filter_map(|label| {
                let position = Labels::project(Vec3::from(label.position), view_proj, viewport_pos, viewport_size, LABEL_Y_OFFSET)?;
                let color = if label.selected { LABEL_SELECTED_COLOR } else { LABEL_COLOR };
                Some(ProjectedLabel { text: label.text.clone(), position, color })
            })
            .collect()
    }
}

impl Overlay for LightDisplay {
    fn draw(&mut self, gpu: &Gpu, pass: &mut wgpu::RenderPass<'_>, frame: &FrameInfo) {
        if !self.visible {
            return;
        }
        let (Some(programs), Some(lines)) = (&self.programs, &self.lines) else { return };
        let style = DrawStyle { depth_test: true, blend: true };
        programs.draw_lines(gpu, pass, lines, frame.proj * frame.view, (frame.width, frame.height), style);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_positions_match_baseline_goldens() {
        let golden_dir = std::path::PathBuf::from(std::env::var_os("MK_PARITY_DIR").unwrap_or_default()).join("a1/editor/lights");
        let extracted = std::path::PathBuf::from(std::env::var_os("FO4_EXTRACTED_DIR").unwrap_or_default());
        let Ok(entries) = std::fs::read_dir(&golden_dir) else {
            eprintln!("skipped world_positions_match_baseline_goldens: MK_PARITY_DIR is not set");
            return;
        };
        let mut checked = 0;
        for entry in entries.flatten() {
            let golden: serde_json::Value = serde_json::from_str(&source_vfs::read_to_string(entry.path()).unwrap()).unwrap();
            let Ok(nif) = NifFile::load(extracted.join(golden["nif"].as_str().unwrap())) else { continue };
            let geometry = collect_lights(&nif, "main", None);
            let expected = golden["lights"].as_array().unwrap();
            assert_eq!(geometry.lights.len(), expected.len());
            for (light, want) in geometry.lights.iter().zip(expected) {
                assert_eq!(light.block_id as u64, want["block_id"].as_u64().unwrap());
                let f = |v: &serde_json::Value| v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap() as f32).collect::<Vec<_>>();
                for (got, want) in light.position.iter().zip(f(&want["position"])) {
                    assert!((got - want).abs() < 1e-3, "{:?} vs {:?}", light.position, want);
                }
                assert_eq!(light.color.to_vec(), f(&want["color"]));
                assert!((light.radius - want["radius"].as_f64().unwrap() as f32).abs() < 1e-3);
            }
            let labels: Vec<_> = geometry.labels.iter().map(|l| serde_json::Value::from(l.text.clone())).collect();
            assert_eq!(&labels, golden["labels"].as_array().unwrap());
            checked += 1;
        }
        assert!(checked > 0 || !extracted.is_dir());
    }

    #[test]
    fn effects_parent_radius_and_geometry() {
        let mut nif = NifFile::new("fo4");
        let light = nif.add_block("NiPointLight", None);
        nif.blocks[0].set_field("Translation", nif_core::operations::access::vec3_value([1.0, 2.0, 3.0]));
        nif.blocks[0].set_field("Effects", NifValue::Array(vec![NifValue::Ref(light as i32)]));
        nif.blocks[light].set_field("Translation", nif_core::operations::access::vec3_value([10.0, 0.0, 0.0]));
        nif.blocks[light].set_field("Linear Attenuation", NifValue::Float(0.0));
        nif.blocks[light].set_field("Quadratic Attenuation", NifValue::Float(0.01));
        let geometry = collect_lights(&nif, "main", Some(light));
        let l = &geometry.lights[0];
        assert_eq!(l.position, [11.0, 2.0, 3.0]);
        // Linear 0 reads as 1: (-1 + sqrt(5)) / 0.02.
        assert!((l.radius - 61.803).abs() < 0.01, "{}", l.radius);
        assert_eq!(geometry.lines.segments().len(), 12 + RADIUS_SEGMENTS);
        assert!(geometry.labels[0].selected && geometry.labels[0].text == format!("Light_{light}"));
        assert_eq!(estimate_radius(0.0, 0.0, 0.0), 50.0);
        assert_eq!(estimate_radius(0.0, 2.0, 0.0), 50.0);
    }
}
