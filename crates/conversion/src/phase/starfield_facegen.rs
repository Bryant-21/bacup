//! starfield_facegen: starfield:fo4 baked NPC faces as FO4 precalc FaceGen. Params come from the record stage's
//! `starfield_facegen_face` / `starfield_facegen_part` decisions plus the NIF stage's skin options.
//! Per face the Starfield FaceGen NIF converts (vertex order and count kept) and takes vanilla FaceGen's layout
//! ([`to_facegen_layout`]). Per part (shared by every NPC), `meshes/<tri>` comes from the performance `morph.dat` mapped to
//! FO4's expression morphs (`face::sf_morph`) through the least-squares map from the Starfield mesh to its converted FO4 shape.
//! shortcut: hair keeps no cloth (FaceGen runs none: the NIF converter binds its cloth bones' vertices to
//! the skeleton bones they hang from).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rayon::prelude::*;
use serde::Deserialize;

use crate::phase::face::sf_morph;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use nif_core_native::model::{NifFile, NifValue};
use nif_core_native::convert_file::{ConvertFileOptions, convert_nif_file};

pub const FACE_DECISION: &str = conv_rules_starfield::translate::actors::FACEGEN_FACE;
pub const PART_DECISION: &str = conv_rules_starfield::translate::actors::FACEGEN_PART;

const SOURCE_PLUGIN: &str = "starfield.esm";
/// Vanilla FaceGen head flags: Specular, Skinned, Cast_Shadows, Face, Own_Emit, ZBuffer_Test.
const FACEGEN_SHADER_FLAGS_1: u64 = 0x8040_0603;
const FACEGEN_SHADER_TYPE: u64 = 4;

#[derive(Clone, Debug, Deserialize)]
pub struct Face {
    pub source_local: u32,
    pub target_plugin: String,
    pub target_local: u32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Part {
    /// The HDPT EditorID: the FaceGen shape name.
    pub edid: String,
    /// The expression tri, Meshes-relative (the HDPT's `NAM1`).
    pub tri: String,
    /// The Starfield performance morph folder (`MRPH` `TMPP`), Data-relative.
    #[serde(default)]
    pub morphs: Option<String>,
    /// A `Face` head part: takes the FaceGen shader.
    #[serde(default)]
    pub face: bool,
}

pub struct StarfieldFacegenPhase;

/// One converted shape: Starfield mesh positions (metres), FO4 positions and triangles.
struct Shape {
    source: Vec<[f32; 3]>,
    positions: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
}

pub fn facegen_rel(plugin: &str, local: u32) -> String {
    format!("meshes/actors/character/facegendata/facegeom/{}/{local:08x}.nif", plugin.to_ascii_lowercase())
}

pub fn facecustomization_rel(plugin: &str, local: u32, suffix: &str) -> String {
    format!("textures/actors/character/facecustomization/{}/{local:08x}_{suffix}.dds", plugin.to_ascii_lowercase())
}

impl Phase for StarfieldFacegenPhase {
    fn name(&self) -> &'static str {
        "starfield_facegen"
    }

    fn requires_source_plugin(&self) -> bool {
        false
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let list = |key: &str| ctx.params.get(key).cloned().unwrap_or(serde_json::Value::Array(Vec::new()));
        let faces: Vec<Face> = serde_json::from_value(list("faces")).map_err(|e| PhaseError::BadParams(format!("faces: {e}")))?;
        let parts: Vec<Part> = serde_json::from_value(list("parts")).map_err(|e| PhaseError::BadParams(format!("parts: {e}")))?;
        let path = |key: &str| ctx.params.get(key).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(PathBuf::from);
        let source = ctx.run.config.source_extracted_dir.clone().unwrap_or_else(|| ctx.source_extracted_dir.to_path_buf());
        let native = crate::run::native_assets_active(ctx.run);
        let options = ConvertFileOptions {
            target_skeleton: path("target_skeleton"),
            translation_maps_dir: path("translation_maps_dir"),
            source_material_dir: Some(source.clone()),
            keep_starfield_materials: native,
            material_namespace: native.then(|| crate::native_starfield::material_namespace(ctx.run)),
            ..Default::default()
        };
        let heads: HashSet<String> = parts.iter().filter(|p| p.face).map(|p| p.edid.to_ascii_lowercase()).collect();
        let wanted: HashSet<String> = parts.iter().map(|p| p.edid.to_ascii_lowercase()).collect();
        let shapes: Mutex<HashMap<String, Shape>> = Mutex::new(HashMap::new());
        let neck = |sex: &str| {
            let path = ctx.vanilla_target_file(&format!("meshes/actors/character/characterassets/{sex}body.nif"))?;
            body_neck_ring(&NifFile::load(path).ok()?)
        };
        let necks: NeckRings = [neck("male"), neck("female")];
        if necks.iter().any(Option::is_none) {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: "starfield_facegen", level: LogLevel::Warn, message: "starfield_facegen: no FO4 body neck ring, neck seams unsnapped".into() });
        }
        let failures: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let progress = crate::phase::progress::ProgressReporter::new(self.name(), faces.len() as u32, ctx.run.event_tx.clone());
        let sink = ctx.run.output_sink.clone();
        let data = ctx.mod_path.join("data");
        let write = |rel: &str, bytes: &[u8]| {
            crate::sinks::sink_write_or_fs(sink.as_ref(), &data.join(rel), rel, bytes).map_err(|e| format!("{rel}: {e}"))
        };
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(ctx.run.config.conversion_workers.unwrap_or(0))
            .build()
            .map_err(|e| PhaseError::Internal(format!("rayon pool: {e}")))?;
        let cancel = ctx.cancel;
        let written: usize = pool.install(|| {
            faces
                .par_iter()
                .map(|face| {
                    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        return 0;
                    }
                    progress.inc(1);
                    let mut count = 0;
                    match convert_face(&source, face, &options, &heads, &wanted, &shapes, Some(&necks)) {
                        Ok(bytes) => match write(&facegen_rel(&face.target_plugin, face.target_local), &bytes) {
                            Ok(()) => count += 1,
                            Err(e) => failures.lock().unwrap().push(e),
                        },
                        Err(e) => failures.lock().unwrap().push(format!("{SOURCE_PLUGIN} {:08X}: {e}", face.source_local)),
                    }
                    match face_textures(&source, face.source_local) {
                        Ok(textures) => {
                            for (suffix, bytes) in textures {
                                match write(&facecustomization_rel(&face.target_plugin, face.target_local, suffix), &bytes) {
                                    Ok(()) => count += 1,
                                    Err(e) => failures.lock().unwrap().push(e),
                                }
                            }
                        }
                        Err(e) => failures.lock().unwrap().push(format!("{SOURCE_PLUGIN} {:08X} textures: {e}", face.source_local)),
                    }
                    count
                })
                .sum()
        });
        ctx.check_cancel()?;
        let mut report = PhaseReport { assets_written: written as u32, ..Default::default() };
        let shapes = shapes.into_inner().unwrap();
        let mut tris = 0;
        for part in &parts {
            let Some(shape) = shapes.get(&part.edid.to_ascii_lowercase()) else { continue };
            match part_tri(&source, part, shape) {
                Ok(Some(bytes)) => match write(&format!("meshes/{}", part.tri.replace('\\', "/")), &bytes) {
                    Ok(()) => tris += 1,
                    Err(e) => failures.lock().unwrap().push(e),
                },
                Ok(None) => {}
                Err(e) => failures.lock().unwrap().push(format!("{} tri: {e}", part.edid)),
            }
        }
        report.assets_written += tris;
        let failures = failures.into_inner().unwrap();
        report.items_failed = failures.len() as u32;
        report.warnings = failures.len() as u32;
        for failure in failures.iter().take(50) {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: "starfield_facegen", level: LogLevel::Warn, message: failure.clone() });
        }
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "starfield_facegen",
            level: LogLevel::Info,
            message: format!("starfield_facegen: {} faces, {written} files, {tris} expression tris, {} failures", faces.len(), failures.len()),
        });
        Ok(report)
    }
}

fn source_facegen(source: &Path, local: u32) -> PathBuf {
    source.join(facegen_rel(SOURCE_PLUGIN, local))
}

/// The FO4 body neck rings head parts snap onto: male, female.
pub type NeckRings = [Option<NeckRing>; 2];

/// Converts one Starfield FaceGen NIF into FO4 FaceGen bytes; the first shape of each wanted part is recorded.
fn convert_face(
    source: &Path,
    face: &Face,
    options: &ConvertFileOptions,
    heads: &HashSet<String>,
    wanted: &HashSet<String>,
    shapes: &Mutex<HashMap<String, Shape>>,
    necks: Option<&NeckRings>,
) -> Result<Vec<u8>, String> {
    let src = source_facegen(source, face.source_local);
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let dst = temp.path().join("face.nif");
    let report = convert_nif_file(&src, &dst, "starfield", "fo4", None, options).map_err(|e| e.to_string())?;
    if !report.errors.is_empty() {
        return Err(report.errors.join("; "));
    }
    let mut nif = NifFile::load(dst).map_err(|e| e.to_string())?;
    let textures = ["d", "msn", "s"].map(|s| format!("Actors\\Character\\FaceCustomization\\{}\\{:08X}_{s}.dds", face.target_plugin, face.target_local));
    to_facegen_layout(&mut nif, heads, &textures)?;
    if let Some([male, female]) = necks {
        for (id, name) in shape_blocks(&nif).into_iter().filter(|(_, n)| heads.contains(&n.to_ascii_lowercase())) {
            if let Some(ring) = if name.to_ascii_lowercase().contains("female") { female } else { male } {
                snap_neck(&mut nif, id, ring);
            }
        }
    }
    let missing: Vec<String> = {
        let known = shapes.lock().unwrap();
        shape_blocks(&nif).into_iter().map(|(_, name)| name.to_ascii_lowercase()).filter(|n| wanted.contains(n) && !known.contains_key(n)).collect()
    };
    if !missing.is_empty() {
        let found = record_shapes(&src, source, &nif, &missing)?;
        let mut known = shapes.lock().unwrap();
        for (name, shape) in found {
            known.entry(name).or_insert(shape);
        }
    }
    nif.to_bytes().map_err(|e| e.to_string())
}

fn name_of(nif: &NifFile, id: usize) -> String {
    match nif.blocks[id].get_field("Name") {
        Some(NifValue::String(name)) => name.trim_end_matches('\0').to_string(),
        _ => String::new(),
    }
}

fn shape_blocks(nif: &NifFile) -> Vec<(usize, String)> {
    nif.blocks
        .iter()
        .filter(|b| matches!(b.type_name.as_str(), "BSTriShape" | "BSSubIndexTriShape"))
        .map(|b| (b.block_id, name_of(nif, b.block_id)))
        .collect()
}

fn refs(value: Option<&NifValue>) -> Vec<i32> {
    match value {
        Some(NifValue::Array(items)) => items.iter().filter_map(|v| if let NifValue::Ref(r) = v { Some(*r) } else { None }).collect(),
        _ => Vec::new(),
    }
}

fn set_children(nif: &mut NifFile, id: usize, children: &[usize]) {
    let block = &mut nif.blocks[id];
    block.set_field("Children", NifValue::Array(children.iter().map(|c| NifValue::Ref(*c as i32)).collect()));
    block.set_field("Num Children", NifValue::UInt(children.len() as u64));
}

/// Vanilla FaceGen layout: root `NiNode` holding one flat node per skin bone and `BSFaceGenNiNodeSkinned`, which holds the shapes
/// and is their skeleton root; the embedded skeleton goes. Head parts (`heads`, lowercased names) take the `Facegen` shader on `textures`.
pub fn to_facegen_layout(nif: &mut NifFile, heads: &HashSet<String>, textures: &[String; 3]) -> Result<(), String> {
    let root = *nif.header.footer_roots.first().ok_or("no root")? as usize;
    let children = refs(nif.blocks[root].get_field("Children"));
    let shapes: Vec<usize> = children.iter().map(|c| *c as usize).filter(|c| matches!(nif.blocks[*c].type_name.as_str(), "BSTriShape" | "BSSubIndexTriShape")).collect();
    if shapes.is_empty() {
        return Err("no FaceGen shapes".into());
    }
    let rotation = nif.blocks[root].get_field("Rotation").cloned().ok_or("root has no rotation")?;
    let node = |nif: &mut NifFile, name: &str, translation: [f32; 3]| {
        let id = nif.add_block("NiNode", None);
        let block = &mut nif.blocks[id];
        block.set_field("Name", NifValue::String(name.to_string()));
        block.set_field("Flags", NifValue::UInt(14));
        block.set_field("Translation", NifValue::Vec3(translation));
        block.set_field("Rotation", rotation.clone());
        block.set_field("Scale", NifValue::Float(1.0));
        id
    };
    let facegen = node(nif, "BSFaceGenNiNodeSkinned", [0.0; 3]);
    let mut bones: Vec<(i32, usize)> = Vec::new();
    for &shape in &shapes {
        let Some(NifValue::Ref(skin)) = nif.blocks[shape].get_field("Skin").cloned() else { continue };
        if skin < 0 {
            continue;
        }
        let mut mapped = Vec::new();
        for bone in refs(nif.blocks[skin as usize].get_field("Bones")) {
            let flat = match bones.iter().find(|(old, _)| *old == bone) {
                Some((_, flat)) => *flat,
                None if bone >= 0 => {
                    let world = nif.world_transform(bone as usize).translation.map(|v| v as f32);
                    let name = name_of(nif, bone as usize);
                    let flat = node(nif, &name, world);
                    bones.push((bone, flat));
                    flat
                }
                None => return Err("skin bone has no node".into()),
            };
            mapped.push(NifValue::Ref(flat as i32));
        }
        let instance = &mut nif.blocks[skin as usize];
        instance.set_field("Bones", NifValue::Array(mapped));
        instance.set_field("Skeleton Root", NifValue::Ref(facegen as i32));
    }
    let skeleton: Vec<usize> = children.iter().map(|c| *c as usize).filter(|c| !shapes.contains(c)).collect();
    let mut flat: Vec<usize> = bones.iter().map(|(_, f)| *f).collect();
    flat.push(facegen);
    set_children(nif, root, &flat);
    set_children(nif, facegen, &shapes);
    for &shape in &shapes {
        // Vanilla's morphed parts carry no vertex colours, and a Starfield head with them drew nothing in game.
        nif_core_native::skin::pack::strip_vertex_colors(&mut nif.blocks[shape]);
        if heads.contains(&name_of(nif, shape).to_ascii_lowercase()) {
            facegen_shader(nif, shape, textures)?;
        }
    }
    // The embedded skeleton: everything reachable only through the root's replaced non-shape children.
    let mut doomed = Vec::new();
    let mut stack = skeleton;
    while let Some(id) = stack.pop() {
        doomed.push(id);
        stack.extend(refs(nif.blocks[id].get_field("Children")).into_iter().filter(|c| *c >= 0).map(|c| c as usize));
    }
    nif.remove_blocks(&doomed);
    if nif.blocks[0].type_name != "NiNode" {
        nif.convert_block_type(0, "NiNode")?;
    }
    nif.blocks[0].set_field("Name", NifValue::String(String::new()));
    Ok(())
}

fn facegen_shader(nif: &mut NifFile, shape: usize, textures: &[String; 3]) -> Result<(), String> {
    let Some(NifValue::Ref(shader)) = nif.blocks[shape].get_field("Shader Property").cloned() else { return Err("head has no shader".into()) };
    if shader < 0 || nif.blocks[shader as usize].type_name != "BSLightingShaderProperty" {
        return Err("head shader is not a lighting shader".into());
    }
    let mut slots = vec![NifValue::String(String::new()); 10];
    slots[0] = NifValue::String(textures[0].clone());
    slots[1] = NifValue::String(textures[1].clone());
    slots[7] = NifValue::String(textures[2].clone());
    let mut fields = indexmap::IndexMap::new();
    fields.insert("Num Textures".to_string(), NifValue::UInt(10));
    fields.insert("Textures".to_string(), NifValue::Array(slots));
    let set = nif.add_block("BSShaderTextureSet", Some(fields));
    let block = &mut nif.blocks[shader as usize];
    block.set_field("Shader Type", NifValue::UInt(FACEGEN_SHADER_TYPE));
    block.set_field("Name", NifValue::String(String::new()));
    block.set_field("Shader Flags 1:FO4", NifValue::UInt(FACEGEN_SHADER_FLAGS_1));
    block.set_field("Texture Set", NifValue::Ref(set as i32));
    Ok(())
}

fn vec3(value: &NifValue) -> Option<[f32; 3]> {
    match value {
        NifValue::Vec3(v) => Some(*v),
        NifValue::Struct(f) => Some(["x", "y", "z"].map(|k| f.get(k).map(|v| match v {
            NifValue::Float(x) => *x as f32,
            other => other.as_i64() as f32,
        }).unwrap_or(0.0))),
        _ => None,
    }
}

pub fn shape_geometry(nif: &NifFile, id: usize) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let block = &nif.blocks[id];
    let positions = match block.get_field("Vertex Data") {
        Some(NifValue::Array(items)) => items.iter().filter_map(|v| if let NifValue::Struct(f) = v { f.get("Vertex").and_then(vec3) } else { None }).collect(),
        _ => Vec::new(),
    };
    let triangles = match block.get_field("Triangles") {
        Some(NifValue::Array(items)) => items
            .iter()
            .filter_map(|t| if let NifValue::Struct(f) = t { Some(["v1", "v2", "v3"].map(|k| f.get(k).map(|v| v.as_i64() as u32).unwrap_or(0))) } else { None })
            .collect(),
        _ => Vec::new(),
    };
    (positions, triangles)
}

/// The closed boundary loops of a triangle mesh (edges one triangle uses), as vertex index rings.
fn boundary_loops(triangles: &[[u32; 3]]) -> Vec<Vec<u32>> {
    let mut count: HashMap<(u32, u32), u32> = HashMap::new();
    for t in triangles {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            *count.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    let mut next: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&(a, b), _) in count.iter().filter(|(_, n)| **n == 1) {
        next.entry(a).or_default().push(b);
        next.entry(b).or_default().push(a);
    }
    let mut seen: HashSet<u32> = HashSet::new();
    let mut loops = Vec::new();
    let mut starts: Vec<u32> = next.keys().copied().collect();
    starts.sort_unstable();
    for start in starts {
        if !seen.insert(start) {
            continue;
        }
        let mut ring = vec![start];
        let mut current = start;
        while let Some(&n) = next[&current].iter().find(|n| !seen.contains(n)) {
            seen.insert(n);
            ring.push(n);
            current = n;
        }
        loops.push(ring);
    }
    loops
}

fn mean_z(positions: &[[f32; 3]], ring: &[u32]) -> f32 {
    ring.iter().map(|v| positions[*v as usize][2]).sum::<f32>() / ring.len().max(1) as f32
}

/// A skinned FO4 shape's skin space -> model space via its first bone (bind pose is rigid, so any bone gives the same map).
fn skin_to_model(nif: &NifFile, shape: usize) -> Option<nif_core_native::operations::nif_file_ext::Transform> {
    let Some(NifValue::Ref(skin)) = nif.blocks[shape].get_field("Skin").cloned() else { return Some(nif.world_transform(shape)) };
    let skin = usize::try_from(skin).ok()?;
    let bone = *refs(nif.blocks[skin].get_field("Bones")).first()?;
    let Some(NifValue::Ref(data)) = nif.blocks[skin].get_field("Data").cloned() else { return None };
    let Some(NifValue::Array(list)) = nif.blocks[usize::try_from(data).ok()?].get_field("Bone List") else { return None };
    let NifValue::Struct(fields) = list.first()? else { return None };
    let mut entry = nif.blocks[shape].clone();
    entry.fields = fields.clone();
    let bind = nif_core_native::operations::nif_file_ext::Transform::from_block(&entry);
    Some(nif.world_transform(usize::try_from(bone).ok()?).compose(&bind))
}

/// The FO4 body's neck opening: the highest boundary loop of its largest shape (the others are the wrists and ankles), model space.
pub fn body_neck_ring(body: &NifFile) -> Option<NeckRing> {
    let (id, _) = shape_blocks(body).into_iter().max_by_key(|(id, _)| shape_geometry(body, *id).0.len())?;
    let (positions, triangles) = shape_geometry(body, id);
    let world = skin_to_model(body, id)?;
    let positions: Vec<[f32; 3]> = positions.iter().map(|p| world.apply([p[0] as f64, p[1] as f64, p[2] as f64]).map(|v| v as f32)).collect();
    let ring = boundary_loops(&triangles).into_iter().filter(|r| r.len() >= 8).max_by(|a, b| mean_z(&positions, a).total_cmp(&mean_z(&positions, b)))?;
    NeckRing::new(&ring.iter().map(|v| positions[*v as usize]).collect::<Vec<_>>())
}

/// The body neck ring around its centre: per ring vertex (angle in XY, radius, height), by angle.
pub struct NeckRing {
    centre: [f32; 2],
    samples: Vec<(f32, f32, f32)>,
}

impl NeckRing {
    pub fn new(ring: &[[f32; 3]]) -> Option<Self> {
        if ring.len() < 3 {
            return None;
        }
        let n = ring.len() as f32;
        let centre = [ring.iter().map(|p| p[0]).sum::<f32>() / n, ring.iter().map(|p| p[1]).sum::<f32>() / n];
        let mut samples: Vec<(f32, f32, f32)> = ring
            .iter()
            .map(|p| {
                let (dx, dy) = (p[0] - centre[0], p[1] - centre[1]);
                (dy.atan2(dx), dx.hypot(dy), p[2])
            })
            .collect();
        samples.sort_by(|a, b| a.0.total_cmp(&b.0));
        Some(Self { centre, samples })
    }

    /// (radius, height) of the ring at `angle`, interpolated.
    fn at(&self, angle: f32) -> (f32, f32) {
        let s = &self.samples;
        let tau = std::f32::consts::TAU;
        let i = s.iter().position(|x| x.0 > angle).unwrap_or(s.len());
        let (lo, hi) = (s[(i + s.len() - 1) % s.len()], s[i % s.len()]);
        let span = (hi.0 - lo.0).rem_euclid(tau);
        let t = if span > 0.0 { ((angle - lo.0).rem_euclid(tau) / span).clamp(0.0, 1.0) } else { 0.0 };
        (lo.1 + (hi.1 - lo.1) * t, lo.2 + (hi.2 - lo.2) * t)
    }

    fn polar(&self, p: [f32; 3]) -> (f32, f32) {
        let (dx, dy) = (p[0] - self.centre[0], p[1] - self.centre[1]);
        (dy.atan2(dx), dx.hypot(dy))
    }

    /// Radial gap of the head surface at the ring: per vertex up to 1 unit below the ring's height there.
    pub fn gaps(&self, positions: &[[f32; 3]]) -> Vec<f32> {
        positions
            .iter()
            .filter_map(|p| {
                let (angle, r) = self.polar(*p);
                let (ring_r, ring_z) = self.at(angle);
                (p[2] <= ring_z && p[2] >= ring_z - 1.0).then_some((r - ring_r).abs())
            })
            .collect()
    }
}

/// Height above the ring over which the fit fades out (FO4 units).
pub const NECK_BLEND: f32 = 3.0;

/// Starfield necks run below FO4's opening, so every head vertex at or below the ring (by angle) takes the ring's radius there,
/// fading back to its own over [`NECK_BLEND`] above it. Heights stay. Returns the vertices moved.
pub fn snap_neck(nif: &mut NifFile, shape: usize, ring: &NeckRing) -> usize {
    let (mut positions, _) = shape_geometry(nif, shape);
    let mut moved = 0;
    for p in &mut positions {
        let (angle, r) = ring.polar(*p);
        let (ring_r, ring_z) = ring.at(angle);
        let w = ((ring_z + NECK_BLEND - p[2]) / NECK_BLEND).clamp(0.0, 1.0);
        if w == 0.0 || r <= f32::EPSILON {
            continue;
        }
        let k = (r + (ring_r - r) * w) / r;
        p[0] = ring.centre[0] + (p[0] - ring.centre[0]) * k;
        p[1] = ring.centre[1] + (p[1] - ring.centre[1]) * k;
        moved += 1;
    }
    if let Some(NifValue::Array(items)) = nif.blocks[shape].fields.get_mut("Vertex Data") {
        for (item, p) in items.iter_mut().zip(&positions) {
            if let NifValue::Struct(f) = item {
                match f.get_mut("Vertex") {
                    Some(NifValue::Vec3(v)) => *v = *p,
                    Some(NifValue::Struct(xyz)) => ["x", "y", "z"].iter().zip(p).for_each(|(k, c)| {
                        xyz.insert((*k).to_string(), NifValue::Float(*c as f64));
                    }),
                    _ => {}
                }
            }
        }
    }
    moved
}

/// The Starfield mesh positions of each named shape of the source FaceGen NIF, beside its converted shape.
fn record_shapes(src: &Path, source: &Path, converted: &NifFile, names: &[String]) -> Result<Vec<(String, Shape)>, String> {
    let sf = NifFile::load(src.to_path_buf()).map_err(|e| e.to_string())?;
    let geometries = source.join("geometries");
    let mut out = Vec::new();
    for (id, name) in shape_blocks(converted) {
        let lower = name.to_ascii_lowercase();
        if !names.contains(&lower) {
            continue;
        }
        let Some(block) = sf.blocks.iter().find(|b| b.type_name == "BSGeometry" && name_of(&sf, b.block_id).eq_ignore_ascii_case(&name)) else { continue };
        let Some(mesh) = nif_core_native::sf_convert::external_mesh_path(block) else { continue };
        let mesh = nif_core_native::sf_mesh::read_sf_mesh(&nif_core_native::sf_mesh::resolve_geometry_path(&geometries, &mesh))?;
        let (positions, triangles) = shape_geometry(converted, id);
        if positions.len() != mesh.positions.len() {
            return Err(format!("{name}: {} FO4 vertices for {} Starfield vertices", positions.len(), mesh.positions.len()));
        }
        out.push((lower, Shape { source: mesh.positions, positions, triangles }));
    }
    Ok(out)
}

/// The part's expression tri, `None` when it has no performance morphs.
fn part_tri(source: &Path, part: &Part, shape: &Shape) -> Result<Option<Vec<u8>>, String> {
    let Some(folder) = part.morphs.as_deref() else { return Ok(None) };
    let folder = folder.replace('\\', "/");
    let rel = match folder.split_once('/') {
        Some((first, rest)) if first.eq_ignore_ascii_case("meshes") => rest.to_string(),
        _ => folder,
    };
    let path = source.join("meshes").join(rel).join("morph.dat");
    let Ok(bytes) = source_vfs::read(&path) else { return Ok(None) };
    let mdat = sf_morph::read_mdat(&bytes)?;
    if mdat.vertex_count != shape.positions.len() {
        return Err(format!("{} has {} vertices, the shape {}", path.display(), mdat.vertex_count, shape.positions.len()));
    }
    let map = sf_morph::fit_linear(&shape.source, &shape.positions).ok_or("degenerate shape")?;
    let morphs = sf_morph::expression_morphs(&mdat, &shape.positions, &map);
    Ok((!morphs.is_empty()).then(|| sf_morph::part_tri_bytes(&shape.positions, &shape.triangles, morphs)))
}

pub fn face_textures(source: &Path, local: u32) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    let file = |suffix: &str| source.join(facecustomization_rel(SOURCE_PLUGIN, local, suffix));
    let mut color = source_vfs::read(file("color")).map_err(|e| format!("color: {e}"))?;
    // BC1_UNORM_SRGB (72) → BC1_UNORM (71): FO4 reads diffuse payloads as UNORM, the bytes stay.
    if color.get(84..88) == Some(b"DX10") && color.get(128..132) == Some(&72u32.to_le_bytes()) {
        color[128..132].copy_from_slice(&71u32.to_le_bytes());
    }
    let normal = directxtex_native::read_dds_rgba_image(&file("normal"))?;
    let msn = encode(normal.width, normal.height, &crate::phase::final_plugin::face_texture_sets::normal_with_z(&normal.rgba), "BC1_UNORM")?;
    let rough = directxtex_native::read_dds_rgba_image(&file("rough"))?;
    let ao = directxtex_native::read_dds_rgba_image(&file("ao"))?;
    if (rough.width, rough.height) != (ao.width, ao.height) {
        return Err("rough and ao sizes differ".into());
    }
    let spec: Vec<u8> = rough
        .rgba
        .chunks_exact(4)
        .zip(ao.rgba.chunks_exact(4))
        .flat_map(|(r, a)| {
            let gloss = 255 - r[0];
            [((u16::from(gloss) * u16::from(a[0])) / 255) as u8, gloss, 0, 255]
        })
        .collect();
    let s = encode(rough.width, rough.height, &spec, "BC5_UNORM")?;
    Ok(vec![("d", color), ("msn", msn), ("s", s)])
}

fn encode(width: u32, height: u32, rgba: &[u8], format: &str) -> Result<Vec<u8>, String> {
    let chain = directxtex_native::rgba8_box_mip_chain(width, height, rgba)?;
    directxtex_native::encode_dds_from_rgba8_chain(&chain, format, true, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// `extracted/` lives in the main checkout; a secondary checkout points `SF_PROBE_ROOT` at it.
    fn extracted() -> PathBuf {
        std::env::var("SF_PROBE_ROOT").map(PathBuf::from).unwrap_or_else(|_| repo()).join("extracted")
    }

    #[test]
    #[ignore = "requires extracted Starfield and FO4 assets"]
    fn real_facegen_converts_in_vanilla_layout_with_vertex_order_kept() {
        let extracted = extracted();
        let source = extracted.join("starfield");
        let options = ConvertFileOptions {
            target_skeleton: Some(extracted.join("fo4/meshes/actors/character/characterassets/skeleton.nif")),
            translation_maps_dir: Some(repo().join("crates/conversion/src/embedded/translation_maps")),
            source_material_dir: Some(source.clone()),
            ..Default::default()
        };
        let face = Face { source_local: 0x9137, target_plugin: "Starfield.esm".into(), target_local: 0x9137 };
        let heads: HashSet<String> = ["human_male_head".to_string()].into();
        let wanted: HashSet<String> = ["human_male_head".to_string(), "human_male_teeth".to_string()].into();
        let shapes = Mutex::new(HashMap::new());
        let bytes = convert_face(&source, &face, &options, &heads, &wanted, &shapes, None).unwrap();
        let nif = NifFile::from_bytes(&bytes, None).unwrap();

        assert_eq!(nif.blocks[0].type_name, "NiNode");
        let facegen = nif.blocks.iter().find(|b| name_of(&nif, b.block_id) == "BSFaceGenNiNodeSkinned").expect("BSFaceGenNiNodeSkinned");
        let shapes_in = refs(facegen.get_field("Children"));
        assert_eq!(shapes_in.len(), 9, "one shape per head part");
        assert!(nif.blocks.iter().all(|b| name_of(&nif, b.block_id) != "skeleton.nif"), "embedded skeleton removed");

        let sf = NifFile::load(source_facegen(&source, 0x9137)).unwrap();
        let geometries = source.join("geometries");
        let mut bones = HashSet::new();
        for (id, name) in shape_blocks(&nif) {
            let block = sf.blocks.iter().find(|b| b.type_name == "BSGeometry" && name_of(&sf, b.block_id) == name).unwrap();
            let mesh = nif_core_native::sf_mesh::read_sf_mesh(&nif_core_native::sf_mesh::resolve_geometry_path(&geometries, &nif_core_native::sf_convert::external_mesh_path(block).unwrap())).unwrap();
            let (positions, triangles) = shape_geometry(&nif, id);
            assert_eq!(positions.len(), mesh.positions.len(), "{name} vertex count");
            // Triangles may be regrouped (body segments); each must still name the same vertices.
            let canonical = |t: &[[u32; 3]]| {
                let mut out: Vec<[u32; 3]> = t.iter().map(|t| { let r = (0..3).min_by_key(|i| t[*i]).unwrap(); [t[r], t[(r + 1) % 3], t[(r + 2) % 3]] }).collect();
                out.sort();
                out
            };
            assert!(canonical(&triangles) == canonical(&mesh.triangles), "{name} triangles index the same vertices");
            if name == "Human_Male_Head" {
                assert_eq!(positions.len(), 15_370);
                // The converted vertices are one linear map of the Starfield ones, up to the neck's non-rigid retarget.
                let map = sf_morph::fit_linear(&mesh.positions, &positions).unwrap();
                let (ms, mt) = ([0, 1, 2].map(|k| mesh.positions.iter().map(|v| v[k]).sum::<f32>() / mesh.positions.len() as f32), [0, 1, 2].map(|k| positions.iter().map(|v| v[k]).sum::<f32>() / positions.len() as f32));
                let mut misses: Vec<f32> = mesh.positions.iter().zip(&positions).map(|(s, t)| {
                    (0..3).map(|a| ((0..3).map(|k| map[a][k] * (s[k] - ms[k])).sum::<f32>() + mt[a] - t[a]).abs()).fold(0.0, f32::max)
                }).collect();
                misses.sort_by(f32::total_cmp);
                let (median, worst) = (misses[misses.len() / 2], misses[misses.len() - 1]);
                assert!(median < 0.5 && worst < 5.0, "vertex order or retarget broke the head (median {median}, worst {worst} units)");
                let scale = (0..3).map(|a| map[a].iter().map(|v| v * v).sum::<f32>().sqrt()).sum::<f32>() / 3.0;
                assert!((scale - 69.99).abs() < 3.0, "metres → units ({scale})");
            }
            let skin = match nif.blocks[id].get_field("Skin") { Some(NifValue::Ref(s)) => *s as usize, _ => panic!("{name} unskinned") };
            assert_eq!(nif.blocks[skin].get_field("Skeleton Root"), Some(&NifValue::Ref(facegen.block_id as i32)));
            bones.extend(refs(nif.blocks[skin].get_field("Bones")).into_iter().map(|b| name_of(&nif, b as usize)));
        }
        // Vanilla FaceGen's bones plus the upper arms Starfield's deltoids map to (skinned by name, like apparel).
        let allowed = ["LArm_UpperArm", "RArm_UpperArm", "HEAD", "Neck", "Neck1_skin", "Neck_skin", "Neck_Low_skin", "Head_skin", "Chest", "Chest_skin", "LArm_Collarbone", "RArm_Collarbone", "LArm_Collarbone_skin", "RArm_Collarbone_skin", "SPINE2", "SPINE2_skin"];
        assert!(bones.iter().all(|b| allowed.contains(&b.as_str())), "bones {bones:?}");
        assert!(bones.contains("HEAD"));

        let head = shape_blocks(&nif).into_iter().find(|(_, n)| n == "Human_Male_Head").unwrap().0;
        let shader = match nif.blocks[head].get_field("Shader Property") { Some(NifValue::Ref(s)) => *s as usize, _ => panic!() };
        assert_eq!(nif.blocks[shader].get_field("Shader Type").map(NifValue::as_i64), Some(4));
        let set = match nif.blocks[shader].get_field("Texture Set") { Some(NifValue::Ref(s)) => *s as usize, _ => panic!() };
        let textures = format!("{:?}", nif.blocks[set].get_field("Textures"));
        assert!(textures.contains(r"FaceCustomization\\Starfield.esm\\00009137_d.dds") && textures.contains("00009137_msn.dds") && textures.contains("00009137_s.dds"), "{textures}");

        let recorded = shapes.into_inner().unwrap();
        assert!(recorded.contains_key("human_male_head") && recorded.contains_key("human_male_teeth"));
        let part = Part { edid: "Human_Male_Head".into(), tri: String::new(), morphs: Some(r"Meshes\Morphs\Human\Male\Performance\Head".into()), face: true };
        let tri = part_tri(&source, &part, &recorded["human_male_head"]).unwrap().unwrap();
        let tri = crate::phase::face::sf_morph::parse_tri_for_tests(&tri);
        assert_eq!(tri.0, 15_370);
        assert_eq!(tri.1.len(), 47, "FO4 morphs with a Starfield source: 50 less the lower lids and Tongue (the tongue part has it); {:?}", tri.1);
        for name in ["JawOpen", "LSmile", "RSmile", "LUprLidDn", "RUprLidDn", "BrowSqueeze"] {
            assert!(tri.1.iter().any(|n| n == name), "{name} in {:?}", tri.1);
        }

        let textures = face_textures(&source, 0x9137).unwrap();
        assert_eq!(textures.iter().map(|(s, _)| *s).collect::<Vec<_>>(), ["d", "msn", "s"]);
        for (suffix, bytes) in &textures {
            let image = directxtex_native::read_dds_rgba_image_bytes(bytes).unwrap();
            assert_eq!((image.width, image.height), (1024, 1024));
            if *suffix == "msn" {
                // Face normals average near flat (128,128,255); reading BC5 SNORM as signed twice tilted them 45 degrees.
                let mean = |c: usize| image.rgba.chunks_exact(4).map(|p| f64::from(p[c])).sum::<f64>() / f64::from(image.width * image.height);
                assert!((mean(0) - 128.0).abs() < 12.0 && (mean(1) - 128.0).abs() < 12.0 && mean(2) > 230.0, "msn mean {:?}", [mean(0), mean(1), mean(2)]);
            }
        }
    }

    /// Hair hangs on Starfield cloth bones; every part must bind FO4 skeleton bones only, and the hair binds HEAD as the face does.
    #[test]
    #[ignore = "requires extracted Starfield and FO4 assets"]
    fn real_facegen_hair_binds_only_fo4_skeleton_bones() {
        let extracted = extracted();
        let source = extracted.join("starfield");
        let skeleton = extracted.join("fo4/meshes/actors/character/characterassets/skeleton.nif");
        let options = ConvertFileOptions {
            target_skeleton: Some(skeleton.clone()),
            translation_maps_dir: Some(repo().join("crates/conversion/src/embedded/translation_maps")),
            source_material_dir: Some(source.clone()),
            ..Default::default()
        };
        let face = Face { source_local: 0x0316FF, target_plugin: "Starfield.esm".into(), target_local: 0x0316FF };
        let heads: HashSet<String> = ["human_female_head".to_string()].into();
        let bytes = convert_face(&source, &face, &options, &heads, &HashSet::new(), &Mutex::new(HashMap::new()), None).unwrap();
        let nif = NifFile::from_bytes(&bytes, None).unwrap();
        let fo4 = NifFile::load(skeleton).unwrap();
        let fo4_bones: HashSet<String> = fo4.blocks.iter().map(|b| name_of(&fo4, b.block_id)).collect();
        let mut head_binds = Vec::new();
        for (id, name) in shape_blocks(&nif) {
            let Some(NifValue::Ref(skin)) = nif.blocks[id].get_field("Skin") else { panic!("{name} unskinned") };
            let skin = &nif.blocks[*skin as usize];
            let Some(NifValue::Ref(data)) = skin.get_field("Data") else { panic!("{name} has no bone data") };
            let Some(NifValue::Array(binds)) = nif.blocks[*data as usize].get_field("Bone List") else { panic!() };
            for (bone, bind) in refs(skin.get_field("Bones")).into_iter().zip(binds) {
                let bone = name_of(&nif, bone as usize);
                assert!(fo4_bones.contains(&bone), "{name} binds {bone}, not a FO4 skeleton bone");
                let NifValue::Struct(bind) = bind else { panic!() };
                if bone == "HEAD" {
                    head_binds.push((name.clone(), [bind.get("Rotation").cloned(), bind.get("Translation").cloned()]));
                }
            }
        }
        assert!(head_binds.iter().any(|(name, _)| name == "Human_Female_Hair_Tousled_Bob"), "{head_binds:?}");
        assert!(head_binds.iter().all(|(_, bind)| *bind == head_binds[0].1), "{head_binds:?}");
    }

    /// Eyes bind `L_Eye`/`R_Eye` alone; each eye centre must land where the head's own socket map (head vertices within 2 cm) takes it.
    #[test]
    #[ignore = "requires extracted Starfield and FO4 assets"]
    fn real_facegen_eyes_keep_their_place_in_the_sockets() {
        let extracted = extracted();
        let source = extracted.join("starfield");
        let options = ConvertFileOptions {
            target_skeleton: Some(extracted.join("fo4/meshes/actors/character/characterassets/skeleton.nif")),
            translation_maps_dir: Some(repo().join("crates/conversion/src/embedded/translation_maps")),
            source_material_dir: Some(source.clone()),
            ..Default::default()
        };
        let face = Face { source_local: 0x0316FF, target_plugin: "Starfield.esm".into(), target_local: 0x0316FF };
        let heads: HashSet<String> = ["human_female_head".to_string()].into();
        let wanted: HashSet<String> = ["human_female_head", "human_female_lefteye", "human_female_righteye"].map(String::from).into();
        let shapes = Mutex::new(HashMap::new());
        convert_face(&source, &face, &options, &heads, &wanted, &shapes, None).unwrap();
        let shapes = shapes.into_inner().unwrap();
        let head = &shapes["human_female_head"];
        let mean = |points: &[[f32; 3]]| -> [f32; 3] { std::array::from_fn(|a| points.iter().map(|p| p[a]).sum::<f32>() / points.len() as f32) };
        for name in ["human_female_lefteye", "human_female_righteye"] {
            let eye = &shapes[name];
            let centre = mean(&eye.source);
            let socket: Vec<usize> = (0..head.source.len())
                .filter(|&i| (0..3).map(|a| (head.source[i][a] - centre[a]).powi(2)).sum::<f32>() < 0.02 * 0.02)
                .collect();
            let (from, to): (Vec<[f32; 3]>, Vec<[f32; 3]>) = socket.iter().map(|&i| (head.source[i], head.positions[i])).unzip();
            let map = sf_morph::fit_linear(&from, &to).unwrap();
            let (ms, mt) = (mean(&from), mean(&to));
            let expected: [f32; 3] = std::array::from_fn(|a| (0..3).map(|k| map[a][k] * (centre[k] - ms[k])).sum::<f32>() + mt[a]);
            let actual = mean(&eye.positions);
            let miss = (0..3).map(|a| (actual[a] - expected[a]).powi(2)).sum::<f32>().sqrt();
            assert!(miss < 0.05, "{name}: centre {actual:?}, its socket puts it at {expected:?} ({miss} units off)");
        }
    }

    #[test]
    fn neck_takes_the_body_ring_radius_and_fades_out_above() {
        let ring_at = |z: f32, r: f32| {
            (0..12)
                .map(|i| {
                    let a = i as f32 * std::f32::consts::TAU / 12.0;
                    [r * a.cos(), r * a.sin(), z]
                })
                .collect::<Vec<_>>()
        };
        let positions: Vec<[f32; 3]> = [0.0, 2.0, 2.0 + NECK_BLEND / 2.0, 6.0].iter().flat_map(|z| ring_at(*z, 4.0)).collect();
        let mut nif = NifFile::new("fo4");
        let shape = nif.add_block("BSTriShape", None);
        let vertex = |p: &[f32; 3]| NifValue::Struct([("Vertex".to_string(), NifValue::Vec3(*p))].into_iter().collect());
        nif.blocks[shape].set_field("Vertex Data", NifValue::Array(positions.iter().map(vertex).collect()));
        let ring = NeckRing::new(&ring_at(2.0, 5.0)).unwrap();
        assert!(ring.gaps(&positions).iter().all(|g| (g - 1.0).abs() < 1e-3));
        assert_eq!(snap_neck(&mut nif, shape, &ring), 36);
        let (after, _) = shape_geometry(&nif, shape);
        let radius = |p: &[f32; 3]| p[0].hypot(p[1]);
        assert!(after[..24].iter().all(|p| (radius(p) - 5.0).abs() < 1e-3), "at and below the ring");
        assert!(after[24..36].iter().all(|p| (radius(p) - 4.5).abs() < 1e-3), "half way up the blend");
        assert!(after[36..].iter().all(|p| (radius(p) - 4.0).abs() < 1e-4), "above the blend");
        assert!(ring.gaps(&after).iter().all(|g| *g < 1e-3));
    }

    #[test]
    #[ignore = "requires extracted Starfield and FO4 assets"]
    fn starfield_left_is_fo4_left() {
        let extracted = extracted();
        let source = extracted.join("starfield");
        let options = ConvertFileOptions {
            target_skeleton: Some(extracted.join("fo4/meshes/actors/character/characterassets/skeleton.nif")),
            translation_maps_dir: Some(repo().join("crates/conversion/src/embedded/translation_maps")),
            source_material_dir: Some(source.clone()),
            ..Default::default()
        };
        let face = Face { source_local: 0x9137, target_plugin: "Starfield.esm".into(), target_local: 0x9137 };
        let wanted: HashSet<String> = ["human_male_head".to_string()].into();
        let shapes = Mutex::new(HashMap::new());
        convert_face(&source, &face, &options, &HashSet::new(), &wanted, &shapes, None).unwrap();
        let shape = &shapes.into_inner().unwrap()["human_male_head"];
        let mdat = sf_morph::read_mdat(&source_vfs::read(source.join("meshes/morphs/human/male/performance/head/morph.dat")).unwrap()).unwrap();
        let map = sf_morph::fit_linear(&shape.source, &shape.positions).unwrap();
        let morphs = sf_morph::expression_morphs(&mdat, &shape.positions, &map);
        let side = |positions: &[[f32; 3]], delta: &[[f32; 3]]| {
            let centre = positions.iter().map(|p| p[0]).sum::<f32>() / positions.len() as f32;
            positions.iter().zip(delta).map(|(p, d)| (p[0] - centre) * (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()).sum::<f32>()
        };
        let ours = side(&shape.positions, &morphs.iter().find(|(n, _)| n == "LSmile").unwrap().1);
        let fo4 = crate::phase::face::sf_morph::parse_tri_morph_for_tests(&source_vfs::read(extracted.join("fo4/meshes/actors/character/characterassets/basemalehead.tri")).unwrap(), "LSmile");
        let theirs = side(&fo4.0, &fo4.1);
        assert!(ours.signum() == theirs.signum() && ours != 0.0, "Starfield L side {ours}, FO4 LSmile side {theirs}");
    }
}
