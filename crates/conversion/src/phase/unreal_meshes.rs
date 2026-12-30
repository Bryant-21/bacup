use std::collections::{BTreeMap, BTreeSet};

use materials_native::unreal::PBRM_VERSION;
use nif_core_native::model::{NifFile, NifValue};
use nif_core_native::operations::access::{structure, triangle_value, vec3_value};
use serde::{Deserialize, Serialize};
use serde_json::Value;

mod trees;

#[derive(Deserialize)]
struct Mesh {
    coordinate_space: String,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uv_sets: Vec<Vec<[f32; 2]>>,
    #[serde(default, deserialize_with = "vertex_colors")]
    vertex_colors: Vec<[u8; 4]>,
    indices: Vec<u32>,
    sections: Vec<Section>,
}

// The exporter writes each colour as a C# byte[], which Json.NET serialises as a base64 string, not an array.
fn vertex_colors<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<[u8; 4]>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Color {
        Array([u8; 4]),
        Base64(String),
    }
    use base64::Engine as _;
    Vec::<Color>::deserialize(deserializer)?.into_iter().map(|color| match color {
        Color::Array(rgba) => Ok(rgba),
        Color::Base64(text) => base64::engine::general_purpose::STANDARD.decode(&text).ok()
            .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
            .ok_or_else(|| serde::de::Error::custom(format!("vertex colour {text:?} is not 4 base64 bytes"))),
    }).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Section {
    material_index: usize,
    first_index: usize,
    num_triangles: usize,
}

fn section_batches(mesh: &Mesh) -> Result<Vec<(usize, std::ops::Range<usize>)>, String> {
    let mut batches = Vec::new();
    let mut covered = vec![false; mesh.indices.len() / 3];
    for (section_id, section) in mesh.sections.iter().enumerate() {
        let end = section.num_triangles.checked_mul(3).and_then(|n| section.first_index.checked_add(n)).ok_or("Mesh section overflow")?;
        if section.first_index % 3 != 0 || end > mesh.indices.len() || section.num_triangles == 0 {
            return Err("Invalid mesh section range".into());
        }
        for used in &mut covered[section.first_index / 3..end / 3] {
            if *used { return Err("Overlapping mesh sections".into()); }
            *used = true;
        }
        let mut vertices = std::collections::HashSet::new();
        let mut start = section.first_index;
        for index in (start..end).step_by(3) {
            let triangle = &mesh.indices[index..index + 3];
            vertices.extend(triangle.iter().copied());
            if vertices.len() > u16::MAX as usize || index - start >= 131072 * 3 {
                batches.push((section_id, start..index));
                vertices.clear();
                vertices.extend(triangle.iter().copied());
                start = index;
            }
        }
        batches.push((section_id, start..end));
    }
    if covered.iter().any(|used| !used) { return Err("Mesh sections do not cover all triangles".into()); }
    Ok(batches)
}

fn identity_transform() -> [[f32; 4]; 3] {
    [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]
}

pub struct MeshTransform {
    matrix: [[f32; 4]; 3],
    normal_matrix: [[f32; 3]; 3],
    determinant: f32,
}

impl MeshTransform {
    pub fn new(matrix: [[f32; 4]; 3]) -> Result<Self, String> {
        let cofactors: [[f32; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|j| {
            matrix[(i + 1) % 3][(j + 1) % 3] * matrix[(i + 2) % 3][(j + 2) % 3]
                - matrix[(i + 1) % 3][(j + 2) % 3] * matrix[(i + 2) % 3][(j + 1) % 3]
        }));
        let determinant = (0..3).map(|j| matrix[0][j] * cofactors[0][j]).sum::<f32>();
        let normal_matrix = cofactors.map(|row| row.map(|v| v / determinant));
        if matrix.iter().flatten().chain(normal_matrix.iter().flatten()).any(|v| !v.is_finite())
            || !determinant.is_finite() || determinant.abs() < 1e-12 {
            return Err("Invalid or singular mesh transform".into());
        }
        Ok(Self { matrix, normal_matrix, determinant })
    }

    fn point(&self, point: [f32; 3]) -> [f32; 3] {
        self.matrix.map(|row| row[3] + (0..3).map(|i| row[i] * point[i]).sum::<f32>())
    }

    fn normal(&self, normal: [f32; 3]) -> [f32; 3] {
        self.normal_matrix.map(|row| (0..3).map(|i| row[i] * normal[i]).sum())
    }

    /// Unreal winds a face the other way round than Fallout 4, which hides the back of a face and collides only with its
    /// front. A mirrored part comes out right by itself.
    fn outward<T>(&self, mut triangle: [T; 3]) -> [T; 3] {
        if self.determinant > 0.0 { triangle.swap(1, 2); }
        triangle
    }
}

/// Half floats step by one unit from 1024 on, which mangles fine geometry: a part that reaches that far from the model's
/// origin is stored around its own middle. Whole units keep neighbouring parts on the same grid.
fn shape_offset(points: impl Iterator<Item = [f32; 3]>) -> [f32; 3] {
    let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for point in points { for i in 0..3 { min[i] = min[i].min(point[i]); max[i] = max[i].max(point[i]); } }
    if min.iter().chain(&max).all(|v| v.abs() < 1024.0) { return [0.0; 3]; }
    std::array::from_fn(|i| ((min[i] + max[i]) * 0.5).round())
}

pub struct BuiltMesh {
    pub bytes: Vec<u8>,
    pub collision_triangles_skipped: usize,
}

pub struct MeshMaterial {
    pub path: String,
    pub diffuse: String,
    pub normal: String,
    pub requires_unreal_surface: bool,
    pub two_sided: bool,
    pub alpha_test: Option<u8>,
    /// The mesh UV set the material's textures were made for.
    pub uv_set: usize,
}

fn unreal_surface_data(uv0: &[[f64; 2]], values: &[[f32; 8]], triangles: &[[u16; 3]]) -> Result<Vec<u8>, String> {
    if triangles.len() > 131072 || values.len() > u16::MAX as usize || uv0.len() != values.len() {
        return Err("Unreal surface exceeds shape limits".into());
    }
    let mut hash = 0xcbf29ce484222325u64;
    for byte in triangles.iter().flatten().flat_map(|index| index.to_le_bytes()) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    let mut bytes = b"FUS2".to_vec();
    for value in [2, triangles.len() as u32, values.len() as u32] { bytes.extend_from_slice(&value.to_le_bytes()); }
    bytes.extend_from_slice(&hash.to_le_bytes());
    for value in [8u32, 0] { bytes.extend_from_slice(&value.to_le_bytes()); }
    for (triangle_index, triangle) in triangles.iter().enumerate() {
        let uv = triangle.map(|i| uv0[i as usize]);
        let [du, dv] = [uv[1][0] - uv[0][0], uv[1][1] - uv[0][1]];
        let [eu, ev] = [uv[2][0] - uv[0][0], uv[2][1] - uv[0][1]];
        let determinant = du * ev - eu * dv;
        if !determinant.is_finite() || determinant == 0.0 { return Err("Unreal surface has degenerate half-precision UV0".into()); }
        for row in 0..8 {
            let samples = triangle.map(|i| f64::from(values[i as usize][row]));
            let a = ((samples[1] - samples[0]) * ev - (samples[2] - samples[0]) * dv) / determinant;
            let b = (du * (samples[2] - samples[0]) - eu * (samples[1] - samples[0])) / determinant;
            let coefficients = [a as f32, b as f32, samples[0] as f32, if row < 2 { uv[0][row] as f32 } else { 0.0 }];
            if coefficients.iter().any(|v| !v.is_finite()) { return Err("Unreal surface has nonfinite coefficients".into()); }
            for (sample_uv, expected) in uv.iter().zip(samples) {
                let reconstructed = coefficients[0] * (sample_uv[0] as f32 - uv[0][0] as f32)
                    + coefficients[1] * (sample_uv[1] as f32 - uv[0][1] as f32) + coefficients[2];
                if !expected.is_finite() || !reconstructed.is_finite()
                    || (f64::from(reconstructed) - expected).abs() > 1e-5f64.max(expected.abs() * 2e-5) {
                    return Err(format!("Unreal surface affine reconstruction exceeds tolerance: triangle {triangle_index}, row {row}, UV {uv:?}, expected {expected}, got {reconstructed}, coefficients {coefficients:?}"));
                }
            }
            for coefficient in coefficients { bytes.extend_from_slice(&coefficient.to_le_bytes()); }
        }
    }
    Ok(bytes)
}

pub fn build_visual_nif(export: &Value, materials: &[Option<MeshMaterial>], transform: &MeshTransform, static_collision: bool) -> Result<BuiltMesh, String> {
    build_nif(export, materials, transform, &|_| static_collision)
}

/// `solid`: whether the triangles drawn with a material slot also build the static collision.
fn build_nif(export: &Value, materials: &[Option<MeshMaterial>], transform: &MeshTransform, solid: &dyn Fn(usize) -> bool) -> Result<BuiltMesh, String> {
    if export["schema"] != "bethesda-unreal-export-v1" || export["operation"] != "mesh" {
        return Err("Expected a Bethesda Unreal mesh export".into());
    }
    build_mesh(&Mesh::deserialize(&export["payload"]).map_err(|e| e.to_string())?, materials, transform, solid)
}

fn build_mesh(mesh: &Mesh, materials: &[Option<MeshMaterial>], transform: &MeshTransform, solid: &dyn Fn(usize) -> bool) -> Result<BuiltMesh, String> {
    if mesh.coordinate_space != "unreal-local" || mesh.positions.is_empty() || mesh.sections.is_empty()
        || mesh.normals.len() != mesh.positions.len()
        || mesh.uv_sets.first().is_none_or(|uv| uv.len() != mesh.positions.len())
        || mesh.indices.len() % 3 != 0 || mesh.indices.iter().any(|&i| i as usize >= mesh.positions.len())
        || mesh.positions.iter().chain(&mesh.normals).flatten().any(|v| !v.is_finite())
        || mesh.uv_sets[0].iter().flatten().any(|v| !v.is_finite() || v.abs() > 65504.0) {
        return Err("Invalid Unreal mesh buffers or coordinate transform".into());
    }
    if !mesh.vertex_colors.is_empty() && (mesh.vertex_colors.len() != mesh.positions.len()
        || mesh.vertex_colors.iter().any(|color| *color != [255; 4])) {
        return Err("Vertex-painted meshes require a material recipe that preserves vertex colors".into());
    }
    for material in materials.iter().flatten() {
        let material = &material.path;
        if !material.to_lowercase().ends_with(".bgsm") || material.contains(['\\', ':'])
            || material.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
            return Err(format!("Invalid mesh material path: {material}"));
        }
    }
    let mut nif = NifFile::new("fo4");
    let mut children = Vec::new();
    let mut surfaces = Vec::new();
    for (batch_id, (section_id, range)) in section_batches(mesh)?.into_iter().enumerate() {
        let section = &mesh.sections[section_id];
        let material = materials.get(section.material_index).and_then(Option::as_ref).ok_or("Unresolved mesh material slot")?;
        if material.requires_unreal_surface && mesh.uv_sets.get(1).is_none_or(|uv| uv.len() != mesh.positions.len() || uv.iter().flatten().any(|v| !v.is_finite())) {
            return Err("Unreal surface requires finite UV1 for every vertex".into());
        }
        // Unreal reads the last UV set where a mesh has fewer than its material asks for.
        let uvs = &mesh.uv_sets[material.uv_set.min(mesh.uv_sets.len() - 1)];
        if uvs.len() != mesh.positions.len() || uvs.iter().flatten().any(|v| !v.is_finite() || v.abs() > 65504.0) {
            return Err(format!("Mesh UV set {} is invalid", material.uv_set));
        }
        let mut remap = BTreeMap::new();
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        let mut surface_values = Vec::new();
        let mut surface_triangles = Vec::new();
        let offset = if material.requires_unreal_surface { [0.0; 3] } else {
            shape_offset(mesh.indices[range.clone()].iter().map(|&i| transform.point(mesh.positions[i as usize])))
        };
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for triangle in mesh.indices[range].chunks_exact(3) {
            let mut mapped = [0i64; 3];
            for (corner, &source) in triangle.iter().enumerate() {
                let next = remap.len();
                let index = *remap.entry(source).or_insert(next);
                if index == vertices.len() {
                    let point = transform.point(mesh.positions[source as usize]);
                    let point: [f32; 3] = std::array::from_fn(|i| point[i] - offset[i]);
                    if point.iter().any(|v| !v.is_finite() || v.abs() > 65504.0) { return Err("Mesh position exceeds half-float range".into()); }
                    let normal = transform.normal(mesh.normals[source as usize]);
                    let length = normal.iter().map(|v| v * v).sum::<f32>().sqrt();
                    if !length.is_finite() || length < 1e-6 { return Err("Mesh contains an invalid normal".into()); }
                    for i in 0..3 { min[i] = min[i].min(point[i]); max[i] = max[i].max(point[i]); }
                    let uv = uvs[source as usize];
                    if material.requires_unreal_surface {
                        let uv1 = mesh.uv_sets[1][source as usize];
                        surface_values.push([uv1[0], uv1[1], point[0], point[1], point[2], normal[0] / length, normal[1] / length, normal[2] / length]);
                    }
                    vertices.push(structure([
                        ("Vertex", vec3_value(point.map(f64::from))),
                        ("Normal", vec3_value(normal.map(|v| f64::from(v / length)))),
                        ("UV", structure([("u", NifValue::Float(uv[0] as f64)), ("v", NifValue::Float(uv[1] as f64))])),
                    ]));
                }
                mapped[corner] = index as i64;
            }
            let mapped = transform.outward(mapped);
            if material.requires_unreal_surface { surface_triangles.push(mapped.map(|i| i as u16)); }
            triangles.push(triangle_value(mapped));
        }
        let texture_set = nif.add_block("BSShaderTextureSet", None);
        let mut textures = vec![NifValue::String(String::new()); 10];
        // FO4's linked texture set can replace the external BGSM's texture identity.
        textures[0] = NifValue::String(material.diffuse.clone());
        textures[1] = NifValue::String(material.normal.clone());
        nif.blocks[texture_set].set_field("Num Textures", NifValue::UInt(10));
        nif.blocks[texture_set].set_field("Textures", NifValue::Array(textures));
        let shader = nif.add_block("BSLightingShaderProperty", None);
        for (field, value) in [
            // FO4 finds no material behind "Materials/...": the shape would draw magenta.
            ("Name", NifValue::String(material.path.replace('/', "\\"))), ("Shader Type", NifValue::UInt(0)),
            ("Shader Flags 1:FO4", NifValue::UInt(0x80400201)), ("Shader Flags 2:FO4", NifValue::UInt(1 | if material.two_sided { 1 << 4 } else { 0 })),
            ("Texture Set", NifValue::Ref(texture_set as i32)), ("Alpha", NifValue::Float(1.0)),
            ("Rimlight Power", NifValue::Float(f32::MAX as f64)),
            ("UV Scale", structure([("u", NifValue::Float(1.0)), ("v", NifValue::Float(1.0))])),
        ] { nif.blocks[shader].set_field(field, value); }
        let shape = nif.add_block("BSTriShape", None);
        let alpha = if let Some(threshold) = material.alpha_test {
            let alpha = nif.add_block("NiAlphaProperty", None);
            nif.blocks[alpha].set_field("Flags", NifValue::UInt(4844));
            nif.blocks[alpha].set_field("Threshold", NifValue::UInt(u64::from(threshold)));
            alpha as i32
        } else { -1 };
        let center = std::array::from_fn::<_, 3, _>(|i| (min[i] + max[i]) * 0.5);
        let radius = (0..3).map(|i| (max[i] - center[i]).powi(2)).sum::<f32>().sqrt();
        for (field, value) in [
            ("Name", NifValue::String(format!("section_{section_id}_{batch_id}"))), ("Flags", NifValue::UInt(14)),
            ("Translation", vec3_value(offset.map(f64::from))),
            ("Scale", NifValue::Float(1.0)), ("Skin", NifValue::Ref(-1)), ("Shader Property", NifValue::Ref(shader as i32)),
            ("Alpha Property", NifValue::Ref(alpha)), ("Vertex Desc", NifValue::UInt(0x1b00000430205)),
            ("Bounding Sphere", structure([("Center", vec3_value(center.map(f64::from))), ("Radius", NifValue::Float(radius as f64))])),
            ("Num Vertices", NifValue::UInt(vertices.len() as u64)), ("Vertex Data", NifValue::Array(vertices)),
            ("Num Triangles", NifValue::UInt(triangles.len() as u64)), ("Triangles", NifValue::Array(triangles)),
        ] { nif.blocks[shape].set_field(field, value); }
        let tangents = nif_core_native::operations::tangent_space::generate_tangent_space(&mut nif, shape);
        if !tangents.success { return Err(tangents.description); }
        if material.requires_unreal_surface { surfaces.push((shape, surface_values, surface_triangles)); }
        children.push(NifValue::Ref(shape as i32));
    }
    nif.blocks[0].set_field("Num Children", NifValue::UInt(children.len() as u64));
    nif.blocks[0].set_field("Children", NifValue::Array(children));
    let mut collision_triangles_skipped = 0;
    let solid_indices: Vec<u32> = mesh.sections.iter().filter(|section| solid(section.material_index))
        .flat_map(|section| &mesh.indices[section.first_index..section.first_index + section.num_triangles * 3]).copied().collect();
    if !solid_indices.is_empty() {
        use nif_core_native::operations::collision::{CollisionParams, ShapeType, generate_collision_from_geometry, HAVOK_SCALE};
        use havok_native::collision::compressed_mesh::validate_compressed_triangle;
        let profile = mk_core::game_profiles::get_profile("fo4");
        let havok_scale = profile.and_then(|p| p.havok_scale).unwrap_or(HAVOK_SCALE) as f32;
        let vertices: Vec<_> = mesh.positions.iter().map(|&v| transform.point(v)).collect();
        let physics_vertices: Vec<_> = vertices.iter().map(|v| v.map(|x| x / havok_scale)).collect();
        let triangles: Vec<[i32; 3]> = solid_indices.chunks_exact(3).enumerate().filter_map(|(index, t)| {
            let triangle = [t[0], t[1], t[2]];
            // Havok discards sub-tolerance slivers; retain them in the visual mesh.
            if validate_compressed_triangle(&physics_vertices, &triangle, index).is_err() {
                collision_triangles_skipped += 1;
                return None;
            }
            Some(transform.outward(triangle).map(|i| i as i32))
        }).collect();
        // A part with nothing collision-sized adds none; import_mesh still requires it per model.
        if !triangles.is_empty() {
            let collision = generate_collision_from_geometry(&mut nif, 0, &vertices, Some(&triangles), &CollisionParams {
                shape_type: ShapeType::CompressedMesh, profile,
                ..Default::default()
            });
            if !collision.success { return Err(format!("FO4 static collision: {}", collision.description)); }
        }
    }
    let bytes = nif.to_bytes().map_err(|e| e.to_string())?;
    // A decoded shape is a large value tree: drop the built one and read back serialized.
    drop(nif);
    let mut nif = NifFile::from_bytes_serialized_geometry(&bytes, None).map_err(|e| format!("Unreal NIF readback failed: {e}"))?;
    if surfaces.is_empty() { return Ok(BuiltMesh { bytes, collision_triangles_skipped }); }
    for (shape, values, triangles) in surfaces {
        use nif_core_native::operations::access::{array, field, num};
        // Read back the serializer's exact half-precision UV0 before fitting the surface.
        nif.blocks[shape].inflate_geometry();
        let uv0: Vec<_> = array(nif.blocks[shape].get_field("Vertex Data")).iter().map(|vertex| {
            let uv = field(vertex, "UV");
            [uv.and_then(|v| field(v, "u")).and_then(num).unwrap_or(f64::NAN), uv.and_then(|v| field(v, "v")).and_then(num).unwrap_or(f64::NAN)]
        }).collect();
        let data = unreal_surface_data(&uv0, &values, &triangles)?;
        let extra = nif.add_block("NiBinaryExtraData", None);
        nif.blocks[extra].set_field("Name", NifValue::String("F4FS_UnrealSurface_v2".into()));
        nif.blocks[extra].set_field("Binary Data", structure([
            ("Data Size", NifValue::UInt(data.len() as u64)), ("Data", NifValue::Bytes(data)),
        ]));
        nif.blocks[shape].set_field("Num Extra Data List", NifValue::UInt(1));
        nif.blocks[shape].set_field("Extra Data List", NifValue::Array(vec![NifValue::Ref(extra as i32)]));
    }
    let bytes = nif.to_bytes().map_err(|e| e.to_string())?;
    drop(nif);
    NifFile::from_bytes_serialized_geometry(&bytes, None).map_err(|e| format!("Unreal surface NIF readback failed: {e}"))?;
    Ok(BuiltMesh { bytes, collision_triangles_skipped })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeshImport {
    pub prefix: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_form: Option<String>,
    pub scale: [f32; 3],
    pub offset: [f32; 3],
    #[serde(flatten)]
    pub geometry: MeshGeometry,
    #[serde(default)]
    pub static_collision: bool,
    /// Built from its full Nanite geometry by `trees`; only the trunk and limbs are solid.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tree: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum MeshGeometry {
    Single(MeshPart),
    Composite { parts: Vec<MeshPart> },
    Blueprint { blueprint: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshPart {
    pub package: String,
    #[serde(default = "identity_transform")]
    pub component_transform: [[f32; 4]; 3],
    #[serde(default)]
    pub material_overrides: Vec<Option<String>>,
}

pub fn material_override_packages(values: &[Value]) -> Result<Vec<Option<String>>, String> {
    values.iter().map(|value| {
        if value.is_null() { return Ok(None); }
        let path = value.as_str().or_else(|| value["ObjectPath"].as_str()).ok_or("Invalid material override reference")?;
        let package = path.split('.').next().unwrap_or_default();
        if !(package.starts_with("/Game/") || package.starts_with("/Engine/"))
            || package.contains(['\\', ':', '\0']) || package.split('/').skip(1).any(str::is_empty) {
            return Err(format!("Invalid material override package: {path}"));
        }
        Ok(Some(package.to_string()))
    }).collect()
}

impl MeshImport {
    pub fn validate_source_form(&self) -> Result<(), String> {
        if let Some(form) = &self.source_form {
            let (id, plugin) = form.split_once(':').or_else(|| form.split_once('@')).ok_or("Expected source FormKey ObjectID:Plugin")?;
            let id = u32::from_str_radix(id, 16).map_err(|e| e.to_string())?;
            if id == 0 || id > 0xFFFFFF || plugin.trim().is_empty() || plugin.contains(['/', '\\', ':', '@', '\0']) {
                return Err(format!("Invalid source FormKey: {form}"));
            }
        }
        Ok(())
    }

    pub fn parts(&self) -> &[MeshPart] {
        match &self.geometry {
            MeshGeometry::Single(part) => std::slice::from_ref(part),
            MeshGeometry::Composite { parts } => parts,
            MeshGeometry::Blueprint { .. } => &[],
        }
    }

    pub fn transform(&self, part: &MeshPart) -> Result<MeshTransform, String> {
        MeshTransform::new(std::array::from_fn(|i| std::array::from_fn(|j| {
            self.scale[i] * part.component_transform[i][j] + if j == 3 { self.offset[i] } else { 0.0 }
        })))
    }
}

/// `weapon`: FO4 weapon models are static, so a skeletal mesh is baked at its reference pose and particle effects are left
/// out (the caller reports them from `notes`). Other models refuse both.
pub fn scene_parts(scene: &Value, weapon: bool) -> Result<Vec<MeshPart>, String> {
    if scene["issues"].as_array().is_none_or(|issues| !issues.is_empty()) {
        return Err(format!("Unresolved Unreal scene: {}", scene["issues"]));
    }
    if !weapon && scene["notes"].as_array().is_some_and(|notes| !notes.is_empty()) {
        return Err(format!("Particle effects are only left out of WEAP models: {}", scene["notes"]));
    }
    let components = scene["components"].as_array().ok_or("Scene has no components")?;
    let mut named = BTreeMap::new();
    for component in components {
        let name = component["name"].as_str().ok_or("Scene component has no name")?;
        if named.insert(name, component).is_some() { return Err(format!("Duplicate scene component: {name}")); }
    }
    let mut parts = Vec::new();
    for component in components {
        // An emissive light plane lights the room or street from behind a window; it is not a part of the model.
        if component["visible"] != true || component["type"] == "EmissiveLightComponent" { continue; }
        let Some(package) = component["mesh"].as_str() else { continue };
        if component["skeletal"] == true && !weapon {
            return Err(format!("Skeletal mesh is only baked at its reference pose for WEAP models: {}", component["name"]));
        }
        let mut transform = identity_transform();
        let mut current = Some(component);
        let mut visited = std::collections::HashSet::new();
        while let Some(node) = current {
            let name = node["name"].as_str().ok_or("Scene component has no name")?;
            if !visited.insert(name) { return Err(format!("Scene attachment cycle: {name}")); }
            let local: [[f32; 4]; 3] = serde_json::from_value(node["component_transform"].clone())
                .map_err(|e| format!("Invalid scene transform for {name}: {e}"))?;
            transform = std::array::from_fn(|i| std::array::from_fn(|j| {
                (0..3).map(|k| local[i][k] * transform[k][j]).sum::<f32>() + if j == 3 { local[i][3] } else { 0.0 }
            }));
            current = match node["parent"].as_str() {
                Some(parent) => Some(*named.get(parent).ok_or_else(|| format!("Missing scene parent: {parent}"))?),
                None => None,
            };
        }
        MeshTransform::new(transform)?;
        let overrides = component["material_overrides"].as_array().ok_or("Scene component has no material overrides")?;
        let material_overrides = material_override_packages(overrides)?;
        parts.push(MeshPart { package: package.split('.').next().unwrap_or_default().into(), component_transform: transform, material_overrides });
    }
    if parts.is_empty() { return Err("Unreal scene has no visible static meshes".into()); }
    Ok(parts)
}

pub fn used_material_slots(export: &Value) -> Result<BTreeSet<usize>, String> {
    if export["schema"] != "bethesda-unreal-export-v1" || export["operation"] != "mesh" {
        return Err("Expected a Bethesda Unreal mesh export".into());
    }
    let slots = export["payload"]["materials"].as_array().ok_or("Mesh has no material slots")?;
    let sections: Vec<Section> = serde_json::from_value(export["payload"]["sections"].clone()).map_err(|e| e.to_string())?;
    if sections.is_empty() { return Err("Mesh has no sections".into()); }
    sections.iter().map(|section| {
        if section.material_index >= slots.len() { return Err("Mesh section material index exceeds slot count".into()); }
        Ok(section.material_index)
    }).collect()
}

pub fn mesh_material_packages(export: &Value) -> Result<Vec<Option<String>>, String> {
    if export["schema"] != "bethesda-unreal-export-v1" || export["operation"] != "mesh" {
        return Err("Expected a Bethesda Unreal mesh export".into());
    }
    let used = used_material_slots(export)?;
    export["payload"]["materials"].as_array().ok_or("Mesh has no material slots")?.iter().enumerate().map(|(index, slot)| {
        if !used.contains(&index) || slot.is_null() { return Ok(None); }
        let package = slot.as_str().ok_or("Invalid mesh material reference")?.split('.').next().unwrap_or_default();
        if !(package.starts_with("/Game/") || package.starts_with("/Engine/")) || package.contains(['\\', ':'])
            || package.split('/').skip(1).any(|part| part.is_empty() || part == "..") {
            return Err(format!("Invalid mesh material package: {package}"));
        }
        Ok(Some(package.into()))
    }).collect()
}

fn append_part(assembly: &mut NifFile, bytes: &[u8]) -> Result<(), String> {
    // Serialized geometry keeps the assembly near its file size instead of a value tree per vertex.
    let part = NifFile::from_bytes_serialized_geometry(bytes, None).map_err(|e| e.to_string())?;
    nif_core_native::operations::copy::copy_blocks(&part, &[0], assembly, Some(0));
    if part.blocks.iter().any(|b| b.type_name == "bhkNPCollisionObject") {
        nif_core_native::operations::collision::ensure_root_havok_bsx_flag(assembly, 0);
    }
    Ok(())
}

pub(crate) fn baked_model_bounds(nif: &NifFile) -> Result<[i16; 6], String> {
    let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for shape in nif.blocks.iter().filter(|b| b.type_name == "BSTriShape") {
        let offset = nif_core_native::operations::access::vec3_lenient(shape.get_field("Translation"));
        for vertex in nif_core_native::operations::access::vertex_positions(shape).ok_or("Model has no vertex positions")? {
            if vertex.iter().any(|v| !v.is_finite()) { return Err("Nonfinite model bounds".into()); }
            let vertex: [f32; 3] = std::array::from_fn(|i| vertex[i] + offset[i] as f32);
            for i in 0..3 { min[i] = min[i].min(vertex[i]); max[i] = max[i].max(vertex[i]); }
        }
    }
    let bounds = [min[0].floor(), min[1].floor(), min[2].floor(), max[0].ceil(), max[1].ceil(), max[2].ceil()];
    if bounds.iter().any(|v| !v.is_finite() || *v < i16::MIN as f32 || *v > i16::MAX as f32) {
        return Err("Model bounds cannot fit a FO4 object-bounds record".into());
    }
    Ok(bounds.map(|v| v as i16))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnrealMeshParams {
    pub source: mk_core::unreal_source::UnrealSource,
    pub meshes: Vec<MeshImport>,
    pub materials: Vec<super::unreal_materials::MaterialImport>,
    #[serde(default)]
    pub exports: BTreeMap<String, std::path::PathBuf>,
}

pub struct UnrealMeshesPhase;

pub(crate) fn requires_unreal_surface(path: &std::path::Path) -> Result<bool, String> {
    let bytes = match source_vfs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    if bytes.len() < 12 || &bytes[..4] != b"PBRM" || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != PBRM_VERSION
        || u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize != bytes.len() - 12 {
        return Err(format!("Invalid mesh PBRM envelope: {}", path.display()));
    }
    let document: Value = serde_json::from_slice(&bytes[12..]).map_err(|e| e.to_string())?;
    match document["requirements"].get("standard.unrealLayerStack") {
        None => Ok(false),
        Some(version) if version == 1 => Ok(true),
        Some(_) => Err("Unsupported Unreal surface capability version".into()),
    }
}

impl super::Phase for UnrealMeshesPhase {
    fn name(&self) -> &'static str { "convert_unreal_meshes" }

    fn requires_source_plugin(&self) -> bool { false }

    fn run(&self, ctx: &mut super::PhaseCtx<'_>) -> Result<super::PhaseReport, super::PhaseError> {
        let params: UnrealMeshParams = serde_json::from_value(ctx.params.clone())
            .map_err(|e| super::PhaseError::BadParams(e.to_string()))?;
        import_meshes(&params, ctx.mod_path, ctx.cancel).map_err(|e| {
            if ctx.cancel.load(std::sync::atomic::Ordering::Relaxed) { super::PhaseError::Cancelled }
            else { super::PhaseError::Internal(e) }
        })
    }
}

pub fn import_meshes(params: &UnrealMeshParams, output: &std::path::Path, cancel: &std::sync::atomic::AtomicBool) -> Result<super::PhaseReport, String> {
    super::unreal_materials::validate_materials(&params.materials)?;
    let mut prefixes = std::collections::HashSet::new();
    for mesh in &params.meshes {
        super::unreal_materials::validate_prefix(&mesh.prefix)?;
        if !prefixes.insert(mesh.prefix.to_lowercase()) {
            return Err(format!("Duplicate mesh prefix: {}", mesh.prefix));
        }
    }
    let mut report = super::PhaseReport::default();
    for mesh in &params.meshes {
        import_mesh(params, mesh, output, cancel)?;
        report.assets_written += 1;
        report.warnings += 1;
    }
    Ok(report)
}

/// Builds one model NIF from the manifest; its materials must already be converted into `output`.
pub fn import_mesh(params: &UnrealMeshParams, mesh: &MeshImport, output: &std::path::Path, cancel: &std::sync::atomic::AtomicBool) -> Result<(), String> {
    let debug = output.join("debug/unreal/meshes");
    std::fs::create_dir_all(&debug).map_err(|e| e.to_string())?;
    {
        let parts = if let MeshGeometry::Blueprint { blueprint } = &mesh.geometry {
            let stage = tempfile::tempdir_in(&debug).map_err(|e| e.to_string())?;
            let scene = params.source.export("scene", blueprint, &stage.path().join("scene"), cancel)?;
            scene_parts(&scene["payload"], false)?
        } else { mesh.parts().to_vec() };
        if parts.is_empty() { return Err("Composite mesh has no parts".into()); }
        let mut assembly = NifFile::new("fo4");
        let mut collision_triangles_skipped = 0;
        let mut distant = NifFile::new("fo4");
        let mut sources = Vec::new();
        let mut exports = BTreeMap::new();
        // A manifest holds its geometry as a JSON tree; keep it only until the last part that uses it.
        let last_use: BTreeMap<String, usize> = parts.iter().enumerate().map(|(index, part)| (part.package.to_lowercase(), index)).collect();
        for (index, part) in parts.iter().enumerate() {
            let package_key = part.package.to_lowercase();
            if !exports.contains_key(&package_key) {
                let export = if let Some(cached) = params.exports.get(&package_key) {
                    params.source.read_export("mesh", &part.package, cached)?
                } else {
                    let stage = tempfile::tempdir_in(&debug).map_err(|e| e.to_string())?;
                    params.source.export("mesh", &part.package, &stage.path().join("source"), cancel)?
                };
                exports.insert(package_key.clone(), export);
            }
            if cancel.load(std::sync::atomic::Ordering::Relaxed) { return Err("cancelled".into()); }
            let export = &exports[&package_key];
            let slots = mesh_material_packages(export)?;
            let mut materials: Vec<Option<MeshMaterial>> = (0..slots.len()).map(|_| None).collect();
            let mut vertex_colors_used = false;
            // Overrides past the mesh's slot count are ignored, as in Unreal (GetMaterial only reads existing slots).
            for index in used_material_slots(export)? {
                let slot = &slots[index];
                let package = part.material_overrides.get(index).and_then(|s| s.as_deref()).or_else(|| slot.as_deref())
                    .ok_or("Mesh has a null material slot")?;
                let material = params.materials.iter().find(|m| m.package.eq_ignore_ascii_case(package))
                    .ok_or_else(|| format!("Mesh material is not in the import manifest: {package}"))?;
                let path = format!("Materials/{}.bgsm", material.prefix);
                if !source_vfs::is_file(&output.join("data").join(&path)) {
                    return Err(format!("Convert the mesh material first: {path}"));
                }
                let bytes = source_vfs::read(output.join("data").join(&path)).map_err(|e| e.to_string())?;
                let bgsm = materials_native::bgsm::parse(&bytes).map_err(|e| e.to_string())?;
                let requires_unreal_surface = requires_unreal_surface(&output.join("data").join(&path).with_extension("pbrm"))?;
                // The material import's recipe evidence says whether its shader reads mesh vertex colours.
                let recipe = source_vfs::read(output.join("debug/unreal").join(&material.prefix).join("normalized.json")).ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                vertex_colors_used |= recipe.as_ref().is_none_or(|recipe| recipe["vertex_colors"] != "unused");
                let uv_set = recipe.as_ref().and_then(|recipe| recipe["uv_set"].as_u64()).unwrap_or(0) as usize;
                materials[index] = Some(MeshMaterial {
                    path, diffuse: bgsm.DiffuseTexture, normal: bgsm.NormalTexture, requires_unreal_surface,
                    two_sided: bgsm.header.two_sided, alpha_test: bgsm.header.alpha_test.then_some(bgsm.header.alpha_test_ref), uv_set,
                });
            }
            if mesh.tree {
                let (built, far) = import_tree(params, mesh, part, index, materials, output, &debug, cancel)?;
                append_part(&mut distant, &far.bytes)?;
                append_part(&mut assembly, &built.bytes)?;
                collision_triangles_skipped += built.collision_triangles_skipped;
                sources.push(package_key);
                continue;
            }
            let stripped;
            let export = if vertex_colors_used || export["payload"]["vertex_colors"].is_null() { export } else {
                let mut copy = export.clone();
                copy["payload"].as_object_mut().ok_or("Mesh export payload is not an object")?.remove("vertex_colors");
                stripped = copy;
                &stripped
            };
            let built = build_visual_nif(export, &materials, &mesh.transform(part)?, mesh.static_collision)?;
            append_part(&mut assembly, &built.bytes)?;
            collision_triangles_skipped += built.collision_triangles_skipped;
            if last_use[&package_key] == index { exports.remove(&package_key); }
            sources.push(package_key);
        }
        if mesh.static_collision && !mesh.tree && !assembly.blocks.iter().any(|b| b.type_name == "bhkNPCollisionObject") {
            return Err("No triangles large enough for FO4 static collision".into());
        }
        let bytes = assembly.to_bytes().map_err(|e| e.to_string())?;
        drop(assembly);
        NifFile::from_bytes_serialized_geometry(&bytes, None).map_err(|e| format!("Unreal composite NIF readback failed: {e}"))?;
        let target = output.join("data/Meshes").join(format!("{}.nif", mesh.prefix));
        std::fs::create_dir_all(target.parent().ok_or("Invalid mesh output")?).map_err(|e| e.to_string())?;
        std::fs::write(&target, bytes).map_err(|e| e.to_string())?;
        if mesh.tree {
            std::fs::write(target.with_file_name(distant_tree_name(&target)), distant.to_bytes().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        }
        let evidence = debug.join(format!("{}.json", mesh.prefix));
        std::fs::create_dir_all(evidence.parent().ok_or("Invalid mesh evidence path")?).map_err(|e| e.to_string())?;
        std::fs::write(evidence, serde_json::to_vec_pretty(&serde_json::json!({
            "status":"experimental-static-mesh", "import":mesh, "part_sources":sources,
            "collision_triangles_skipped":collision_triangles_skipped,
            "limitations":["Optional static collision uses render triangles, not source physics", "Only trees and meshes with a collapsed stand-in use Nanite geometry", "Uses one UV set per material; transforms require source-specific calibration"]
        })).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The distant model `import_mesh` writes beside a tree; the object LOD ships it as it is.
pub(crate) fn distant_tree_name(model: &std::path::Path) -> String {
    format!("{}_lod.nif", model.file_stem().unwrap_or_default().to_string_lossy())
}

/// Reads the part's Nanite geometry, writes its branch-card material and builds the reduced tree.
#[allow(clippy::too_many_arguments)]
fn import_tree(params: &UnrealMeshParams, mesh: &MeshImport, part: &MeshPart, index: usize, mut materials: Vec<Option<MeshMaterial>>,
    output: &std::path::Path, debug: &std::path::Path, cancel: &std::sync::atomic::AtomicBool) -> Result<(BuiltMesh, BuiltMesh), String> {
    let data = output.join("data");
    let geometry = {
        let stage = tempfile::tempdir_in(debug).map_err(|e| e.to_string())?;
        let source = stage.path().join("nanite");
        let export = params.source.export("nanite-mesh", &part.package, &source, cancel)?;
        let count = |key: &str| export["payload"][key].as_u64().map(|n| n as usize).ok_or("Nanite export has no geometry counts");
        let bytes = source_vfs::read(source.join("geometry.bin")).map_err(|e| e.to_string())?;
        trees::Geometry::parse(&bytes, count("vertices")?, count("triangles")?, materials.len())?
    };
    let textures = materials.iter().map(|material| material.as_ref().map(|material| {
        let read = |path: &std::path::Path| directxtex_native::read_dds_rgba_image(path).map_err(|e| format!("{}: {e}", path.display()));
        let stem = material.path.trim_start_matches("Materials/").trim_end_matches(".bgsm");
        Ok::<_, String>(trees::SlotTextures { base: read(&data.join(format!("Textures/{stem}_d.dds")))?,
            rmaos: read(&data.join(format!("Textures/{stem}_rmaos.dds")))?, alpha_test: material.alpha_test })
    }).transpose()).collect::<Result<Vec<_>, _>>()?;
    // Unreal measures in centimetres.
    let tree = trees::build(&geometry, &textures, 100.0)?;
    let wood = materials.len();
    let cards = |kind: &str, two_sided: bool, atlas: &trees::Atlas| {
        let prefix = format!("{}_{kind}{index}", mesh.prefix);
        materials_native::unreal::write_foliage_cards(&data, &prefix, two_sided, atlas.size as u32, &atlas.base, &atlas.normal, &atlas.rmaos).map_err(|e| e.to_string())?;
        Ok::<_, String>(Some(MeshMaterial { path: format!("Materials/{prefix}.bgsm"), diffuse: format!("{prefix}_d.dds"), normal: format!("{prefix}_n.dds"),
            requires_unreal_surface: false, two_sided, alpha_test: Some(materials_native::unreal::FOLIAGE_ALPHA_TEST), uv_set: 0 }))
    };
    let transform = mesh.transform(part)?;
    let (distant, atlas) = &tree.distant;
    // Each side of the distant planes has its own picture.
    materials.push(cards("lod", false, atlas)?);
    let distant = build_mesh(distant, &materials, &transform, &|_| false)?;
    if let Some(atlas) = &tree.atlas { materials[wood] = cards("cards", true, atlas)?; }
    Ok((build_mesh(&tree.mesh, &materials, &transform, &|slot| mesh.static_collision && slot < wood)?, distant))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_sections_at_surface_triangle_limit() {
        let mesh = Mesh { coordinate_space:"unreal-local".into(), positions:vec![], normals:vec![], uv_sets:vec![], vertex_colors:vec![],
            indices:[0,1,2].repeat(131073), sections:vec![Section { material_index:0, first_index:0, num_triangles:131073 }] };
        assert_eq!(section_batches(&mesh).unwrap(), [(0, 0..393216), (0, 393216..393219)]);
    }
    use serde_json::json;

    fn surface_payload(nif: &NifFile, shape: usize) -> Vec<u8> {
        use nif_core_native::operations::access::{field, ref_list, triangle_indices};
        let refs = ref_list(nif.blocks[shape].get_field("Extra Data List"));
        assert_eq!(refs.len(), 1);
        let extra = &nif.blocks[refs[0] as usize];
        assert_eq!(extra.get_field("Name"), Some(&NifValue::String("F4FS_UnrealSurface_v2".into())));
        let binary = extra.get_field("Binary Data").expect("Missing surface payload");
        let bytes = match field(binary, "Data") {
            Some(NifValue::Bytes(bytes)) => bytes.clone(),
            Some(NifValue::Array(values)) => values.iter().map(|value| u8::try_from(value.as_i64()).unwrap()).collect(),
            _ => panic!("Missing surface bytes"),
        };
        assert_eq!(field(binary, "Data Size").unwrap().as_i64() as usize, bytes.len());
        let triangles = triangle_indices(&nif.blocks[shape]).unwrap();
        assert_eq!(&bytes[..4], b"FUS2");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize, triangles.len());
        assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as i64, nif.blocks[shape].get_field("Num Vertices").unwrap().as_i64());
        let hash = triangles.iter().flatten().flat_map(|index| (*index as u16).to_le_bytes())
            .fold(0xcbf29ce484222325u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3));
        assert_eq!(u64::from_le_bytes(bytes[16..24].try_into().unwrap()), hash);
        assert_eq!(&bytes[24..32], &[8,0,0,0,0,0,0,0]);
        assert_eq!(bytes.len(), 32 + triangles.len() * 128);
        bytes
    }

    #[test]
    fn unreal_surface_preserves_uv1_position_and_normals_and_turns_faces_outward() {
        let mut export = json!({"schema":"bethesda-unreal-export-v1", "operation":"mesh", "payload":{
            "coordinate_space":"unreal-local", "positions":[[0,0,0],[2,0,0],[0,4,0]],
            "normals":[[0,0,1],[0,0,1],[0,0,1]],
            "uv_sets":[[[0.1,0.2],[1.1,0.2],[0.1,1.2]],[[2,3],[6,3],[2,9]]],
            "indices":[0,2,1], "sections":[{"MaterialIndex":0,"FirstIndex":0,"NumTriangles":1}]}});
        let materials = [Some(MeshMaterial { path:"Materials/Test.bgsm".into(), diffuse:"d.dds".into(), normal:"n.dds".into(), requires_unreal_surface:true, two_sided:false, alpha_test:None, uv_set:0 })];
        let transform = MeshTransform::new([[-1.0,0.0,0.0,10.0],[0.0,1.0,0.0,20.0],[0.0,0.0,1.0,30.0]]).unwrap();
        let built = build_visual_nif(&export, &materials, &transform, false).unwrap();
        let nif = NifFile::from_bytes(&built.bytes, None).unwrap();
        let shape = nif.blocks.iter().position(|b| b.type_name == "BSTriShape").unwrap();
        use nif_core_native::operations::access::{array, field, field_num, triangle_indices, vec3};
        let upright = MeshTransform::new([[1.0,0.0,0.0,0.0],[0.0,1.0,0.0,0.0],[0.0,0.0,1.0,0.0]]).unwrap();
        for transform in [&transform, &upright] {
            let nif = NifFile::from_bytes(&build_visual_nif(&export, &materials, transform, false).unwrap().bytes, None).unwrap();
            let shape = nif.blocks.iter().find(|b| b.type_name == "BSTriShape").unwrap();
            let corners: Vec<_> = triangle_indices(shape).unwrap()[0].iter().map(|&i| vec3(field(&array(shape.get_field("Vertex Data"))[i as usize], "Vertex").unwrap()).unwrap()).collect();
            let [a, b] = [1, 2].map(|i| [0, 1].map(|axis| corners[i][axis] - corners[0][axis]));
            assert!(a[0] * b[1] - a[1] * b[0] > 0.0, "the face must look the way its normal points");
        }
        let bytes = surface_payload(&nif, shape);
        let rows: Vec<Vec<f32>> = bytes[32..].chunks_exact(16).map(|row| row.chunks_exact(4).map(|v| f32::from_le_bytes(v.try_into().unwrap())).collect()).collect();
        let vertices = array(nif.blocks[shape].get_field("Vertex Data"));
        let mut midpoint = [0.0f32; 2];
        for vertex in vertices {
            let uv = field(vertex, "UV").unwrap();
            midpoint[0] += field_num(uv, "u").unwrap() as f32 / 3.0;
            midpoint[1] += field_num(uv, "v").unwrap() as f32 / 3.0;
        }
        let expected = [10.0/3.0,5.0,10.0-2.0/3.0,20.0+4.0/3.0,30.0,0.0,0.0,1.0];
        for (row, expected) in rows.iter().zip(expected) {
            assert!((row[0] * (midpoint[0] - rows[0][3]) + row[1] * (midpoint[1] - rows[1][3]) + row[2] - expected).abs() < 1e-4);
        }
        export["payload"]["uv_sets"][0] = json!([[1,1],[1.0001,1],[1,1.0001]]);
        assert!(build_visual_nif(&export, &materials, &transform, false).err().unwrap().contains("degenerate half-precision UV0"));
        export["payload"]["uv_sets"] = json!([[[0,0],[1,0],[0,1]]]);
        assert!(build_visual_nif(&export, &materials, &transform, false).err().unwrap().contains("UV1"));
    }

    #[test]
    fn unreal_surface_requirement_reads_validated_adjacent_pbrm() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("material.pbrm");
        assert!(!requires_unreal_surface(&path).unwrap());
        let payload = serde_json::to_vec(&json!({"requirements":{"standard.unrealLayerStack":1}})).unwrap();
        let mut bytes = b"PBRM".to_vec();
        bytes.extend_from_slice(&PBRM_VERSION.to_le_bytes());
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&payload);
        std::fs::write(&path, &bytes).unwrap();
        assert!(requires_unreal_surface(&path).unwrap());
        bytes.pop();
        std::fs::write(&path, &bytes).unwrap();
        assert!(requires_unreal_surface(&path).is_err());
    }

    #[test]
    fn unreal_surface_preserves_small_samples_at_large_uv_origins() {
        let uv = [[1024.0,1024.0],[1025.0,1024.0],[1024.0,1025.0]];
        let values = [[0.058964312;8],[0.065;8],[-0.2;8]];
        let bytes = unreal_surface_data(&uv,&values,&[[0,1,2]]).unwrap();
        let rows: Vec<Vec<f32>> = bytes[32..].chunks_exact(16).map(|row| row.chunks_exact(4)
            .map(|v| f32::from_le_bytes(v.try_into().unwrap())).collect()).collect();
        for weights in [[1.0,0.0,0.0],[0.0,1.0,0.0],[0.0,0.0,1.0],[0.25,0.25,0.5]] {
            let sample: [f32;2] = std::array::from_fn(|axis| (0..3).map(|i| weights[i]*uv[i][axis] as f32).sum());
            for (index,row) in rows.iter().enumerate() {
                let actual = row[0]*(sample[0]-rows[0][3])+row[1]*(sample[1]-rows[1][3])+row[2];
                let expected: f32 = (0..3).map(|i| weights[i]*values[i][index]).sum();
                assert!((actual-expected).abs()<1e-6,"{actual} != {expected}");
            }
        }
    }

    #[test]
    fn unreal_surface_rejects_nonfinite_and_unstable_affine_fits() {
        let uv = [[0.0,0.0],[1.0,0.0],[0.0,1.0]];
        let mut values = [[0.0;8];3];
        values[0][0] = f32::NAN;
        assert!(unreal_surface_data(&uv, &values, &[[0,1,2]]).is_err());
        values[0][0] = f32::MAX;
        values[1][0] = -f32::MAX;
        assert!(unreal_surface_data(&uv, &values, &[[0,1,2]]).is_err());
    }

    #[test]
    fn material_slots_preserve_nulls_for_component_overrides() {
        let mut export = json!({"schema":"bethesda-unreal-export-v1", "operation":"mesh",
            "payload":{"materials":["/Game/Materials/Stone.Stone",null,"/Engine/BasicShapes/BasicShapeMaterial.0"],
            "sections":[{"MaterialIndex":0,"FirstIndex":0,"NumTriangles":1},{"MaterialIndex":2,"FirstIndex":3,"NumTriangles":1}]}});
        assert_eq!(mesh_material_packages(&export).unwrap(), [Some("/Game/Materials/Stone".into()), None, Some("/Engine/BasicShapes/BasicShapeMaterial".into())]);
        for bad in [json!(42), json!("C:/Material"), json!("/Game/../Material"), json!("/Game//Material")] {
            export["payload"]["materials"][0] = bad;
            assert!(mesh_material_packages(&export).is_err());
        }
    }

    #[test]
    fn a_material_made_for_the_second_uv_set_gets_it() {
        use nif_core_native::operations::access::{array, field, field_num};
        let mut export = json!({"schema":"bethesda-unreal-export-v1", "operation":"mesh", "payload":{
            "coordinate_space":"unreal-local", "positions":[[0,0,0],[1,0,0],[0,1,0]],
            "normals":[[0,0,1],[0,0,1],[0,0,1]], "uv_sets":[[[4,0],[5,0],[4,1]],[[0.25,0.5],[0.75,0.5],[0.25,1]]],
            "indices":[0,1,2], "sections":[{"MaterialIndex":0,"FirstIndex":0,"NumTriangles":1}]}});
        let materials = [Some(MeshMaterial { path:"Materials/Test.bgsm".into(), diffuse:"d.dds".into(), normal:"n.dds".into(),
            requires_unreal_surface:false, two_sided:false, alpha_test:None, uv_set:1 })];
        let transform = MeshTransform::new(identity_transform()).unwrap();
        let uvs = |export: &Value| -> Vec<[f64; 2]> {
            let nif = NifFile::from_bytes(&build_visual_nif(export, &materials, &transform, false).unwrap().bytes, None).unwrap();
            let shape = nif.blocks.iter().find(|b| b.type_name == "BSTriShape").unwrap();
            array(shape.get_field("Vertex Data")).iter().map(|v| field(v, "UV").map(|uv| [field_num(uv, "u").unwrap(), field_num(uv, "v").unwrap()]).unwrap()).collect()
        };
        assert_eq!(uvs(&export), [[0.25, 0.5], [0.75, 0.5], [0.25, 1.0]]);
        export["payload"]["uv_sets"].as_array_mut().unwrap().pop();
        assert_eq!(uvs(&export), [[4.0, 0.0], [5.0, 0.0], [4.0, 1.0]]);
    }

    #[test]
    fn unused_null_material_slot_is_accepted_but_used_null_is_rejected() {
        let mut export = json!({"schema":"bethesda-unreal-export-v1", "operation":"mesh", "payload":{
            "coordinate_space":"unreal-local", "positions":[[0,0,0],[1,0,0],[0,1,0]],
            "normals":[[0,0,1],[0,0,1],[0,0,1]], "uv_sets":[[[0,0],[1,0],[0,1]]],
            "indices":[0,1,2], "materials":[null,"/Game/Material"],
            "sections":[{"MaterialIndex":1,"FirstIndex":0,"NumTriangles":1}]}});
        let materials = [None, Some(MeshMaterial {
            path:"Materials/Test.bgsm".into(), diffuse:"test_d.dds".into(), normal:"test_n.dds".into(), requires_unreal_surface: false, two_sided:false, alpha_test:None, uv_set:0,
        })];
        let transform = MeshTransform::new(identity_transform()).unwrap();
        assert_eq!(used_material_slots(&export).unwrap(), BTreeSet::from([1]));
        export["payload"]["materials"][0] = json!(42);
        assert_eq!(mesh_material_packages(&export).unwrap(), [None, Some("/Game/Material".into())]);
        assert!(build_visual_nif(&export, &materials, &transform, false).is_ok());
        export["payload"]["sections"][0]["MaterialIndex"] = json!(0);
        assert_eq!(used_material_slots(&export).unwrap(), BTreeSet::from([0]));
        assert!(build_visual_nif(&export, &materials, &transform, false).err().unwrap().contains("Unresolved mesh material slot"));
        for index in [json!(2), json!(-1), json!(0.5)] {
            export["payload"]["sections"][0]["MaterialIndex"] = index;
            assert!(used_material_slots(&export).is_err());
        }
    }

    #[test]
    fn large_section_roundtrips_as_multiple_shapes_without_lost_triangles() {
        let count = u16::MAX as usize + 3;
        let positions: Vec<[f32; 3]> = (0..count).map(|i| {
            let triangle = i / 3;
            let corner = i % 3;
            [(triangle % 128 * 2 + usize::from(corner == 1)) as f32,
                (triangle / 128 * 2 + usize::from(corner == 2)) as f32, 0.0]
        }).collect();
        let uv: Vec<[f32; 2]> = (0..count).map(|i| [if i % 3 == 1 { 1.0 } else { 0.0 }, if i % 3 == 2 { 1.0 } else { 0.0 }]).collect();
        let export = json!({"schema":"bethesda-unreal-export-v1", "operation":"mesh", "payload":{
            "coordinate_space":"unreal-local", "positions":positions, "normals":vec![[0.0,0.0,1.0];count],
            "uv_sets":[uv.clone(),uv], "indices":(0..count as u32).collect::<Vec<_>>(),
            "sections":[{"MaterialIndex":0,"FirstIndex":0,"NumTriangles":count/3}]}});
        let material = MeshMaterial { path:"Materials/Test.bgsm".into(), diffuse:"test_d.dds".into(), normal:"test_n.dds".into(), requires_unreal_surface: true, two_sided:false, alpha_test:None, uv_set:0 };
        let built = build_visual_nif(&export, &[Some(material)], &MeshTransform::new(identity_transform()).unwrap(), false).unwrap();
        let nif = NifFile::from_bytes(&built.bytes, None).unwrap();
        let shapes: Vec<_> = nif.blocks.iter().filter(|b| b.type_name == "BSTriShape").collect();
        assert_eq!(shapes.len(), 2);
        assert_eq!(shapes.iter().map(|b| b.get_field("Num Vertices").unwrap().as_i64()).sum::<i64>(), count as i64);
        assert_eq!(shapes.iter().map(|b| b.get_field("Num Triangles").unwrap().as_i64()).sum::<i64>(), (count / 3) as i64);
        for shape in shapes {
            assert!(shape.get_field("Num Vertices").unwrap().as_i64() <= u16::MAX as i64);
        }
        for (index, block) in nif.blocks.iter().enumerate().filter(|(_, b)| b.type_name == "BSTriShape") {
            surface_payload(&nif, index);
            assert!(block.get_field("Num Triangles").unwrap().as_i64() > 0);
        }
    }

    #[test]
    fn scene_composes_parent_transforms_and_preserves_instance_overrides() {
        let mut scene = json!({"issues":[], "components":[
            {"name":"root", "parent":null, "mesh":null, "component_transform":[[0,-2,0,10],[3,0,0,20],[0,0,4,30]]},
            {"name":"instance", "parent":"root", "visible":true, "mesh":"/Game/Mesh.0",
                "component_transform":[[1,0,0,1],[0,1,0,2],[0,0,1,3]],
                "material_overrides":[null,{"ObjectPath":"/Game/Material.0"}]},
            {"name":"window light", "type":"EmissiveLightComponent", "parent":"root", "visible":true, "mesh":"/Engine/BasicShapes/Plane.2",
                "component_transform":[[1,0,0,0],[0,1,0,0],[0,0,1,0]], "material_overrides":[]}
        ]});
        let parts = scene_parts(&scene, false).unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].component_transform, [[0.0,-2.0,0.0,6.0],[3.0,0.0,0.0,23.0],[0.0,0.0,4.0,42.0]]);
        assert_eq!(parts[0].package, "/Game/Mesh");
        assert_eq!(parts[0].material_overrides, [None, Some("/Game/Material".into())]);
        scene["components"][0]["parent"] = json!("instance");
        assert!(scene_parts(&scene, false).unwrap_err().contains("cycle"));
        scene["components"][0]["parent"] = json!("missing");
        assert!(scene_parts(&scene, false).unwrap_err().contains("Missing scene parent"));
        scene["issues"] = json!(["Unsupported render component"]);
        assert!(scene_parts(&scene, true).is_err());
    }

    #[test]
    fn only_weapon_scenes_bake_skeletal_meshes_and_leave_out_effects() {
        let mut scene = json!({"issues":[], "notes":[], "components":[
            {"name":"bow", "parent":null, "visible":true, "mesh":"/Game/SK_Bow.1", "skeletal":true,
                "component_transform":[[1,0,0,0],[0,1,0,0],[0,0,1,0]], "material_overrides":[]}
        ]});
        assert_eq!(scene_parts(&scene, true).unwrap()[0].package, "/Game/SK_Bow");
        assert!(scene_parts(&scene, false).unwrap_err().contains("only baked at its reference pose for WEAP"));
        scene["components"][0]["skeletal"] = json!(false);
        scene["notes"] = json!(["Particle effect left out of the geometry: BoundEffect (NiagaraComponent)"]);
        assert_eq!(scene_parts(&scene, true).unwrap().len(), 1);
        assert!(scene_parts(&scene, false).unwrap_err().contains("BoundEffect"));
    }

    #[test]
    fn mesh_manifest_preserves_single_and_composite_forms() {
        let base = json!({"prefix":"B21_ImperialCity/test", "scale":[1,1,1], "offset":[0,0,0]});
        for geometry in [json!({"package":"/Game/Mesh"}), json!({"parts":[{"package":"/Game/Mesh"}]}), json!({"blueprint":"/Game/Blueprint"})] {
            let mut value = base.clone();
            value.as_object_mut().unwrap().extend(geometry.as_object().unwrap().clone());
            let parsed: MeshImport = serde_json::from_value(value).unwrap();
            let roundtrip: MeshImport = serde_json::from_value(serde_json::to_value(&parsed).unwrap()).unwrap();
            assert_eq!(parsed, roundtrip);
            let mut parsed = parsed;
            parsed.source_form = Some("000800:Oblivion.esm".into());
            assert!(parsed.validate_source_form().is_ok());
            for form in ["01000800:Oblivion.esm", "000000:Oblivion.esm", "000800:", "invalid"] {
                parsed.source_form = Some(form.into());
                assert!(parsed.validate_source_form().is_err());
            }
        }
        let mut ambiguous = base;
        ambiguous["package"] = json!("/Game/Mesh");
        ambiguous["parts"] = json!([]);
        assert!(serde_json::from_value::<MeshImport>(ambiguous).is_err());
    }

    #[test]
    fn visual_mesh_roundtrip_and_rejects_invalid_index() {
        let mut export = json!({"schema":"bethesda-unreal-export-v1", "operation":"mesh", "payload":{
            "coordinate_space":"unreal-local", "positions":[[0,0,0],[100,0,0],[0,100,0],[1,0,0],[0,1,0]],
            "normals":[[0,0,1],[0,0,1],[0,0,1],[0,0,1],[0,0,1]],
            "uv_sets":[[[0,0],[1,0],[0,1],[1,0],[0,1]]], "indices":[0,1,2,0,3,4],
            "sections":[{"MaterialIndex":0,"FirstIndex":0,"NumTriangles":2}]}});
        let materials = [Some(MeshMaterial {
            path: "Materials/B21_ImperialCity/test.bgsm".into(),
            diffuse: "B21_ImperialCity/test_d.dds".into(),
            normal: "B21_ImperialCity/test_n.dds".into(),
            requires_unreal_surface: false,
            two_sided: true,
            alpha_test: Some(173),
            uv_set: 0,
        })];
        let transform = MeshTransform::new([[0.0, 0.7, 0.0, 2.0], [0.7, 0.0, 0.0, 3.0], [0.0, 0.0, 0.7, 4.0]]).unwrap();
        let built = build_visual_nif(&export, &materials, &transform, true).unwrap();
        assert_eq!(built.collision_triangles_skipped, 1);
        let nif = NifFile::from_bytes(&built.bytes, None).unwrap();
        assert_eq!(nif.header.bs_version, 130);
        let shader = nif.blocks.iter().find(|b| b.type_name == "BSLightingShaderProperty").unwrap();
        assert_eq!(shader.get_field("Name"), Some(&NifValue::String(r"Materials\B21_ImperialCity\test.bgsm".into())));
        assert_ne!(shader.get_field("Shader Flags 2:FO4").unwrap().as_i64() & (1 << 4), 0);
        // FO4 only consumes the serialized Backlight Power when Rimlight Power is FLT_MAX.
        assert_eq!(shader.get_field("Rimlight Power"), Some(&NifValue::Float(f32::MAX as f64)));
        let textures = nif.blocks.iter().find(|b| b.type_name == "BSShaderTextureSet").unwrap();
        let slots = nif_core_native::operations::access::array(textures.get_field("Textures"));
        assert_eq!(slots[0], NifValue::String(materials[0].as_ref().unwrap().diffuse.clone()));
        assert_eq!(slots[1], NifValue::String(materials[0].as_ref().unwrap().normal.clone()));
        assert_eq!(nif.blocks.iter().filter(|b| b.type_name == "BSTriShape").count(), 1);
        assert!(nif.blocks.iter().any(|b| b.type_name == "bhkPhysicsSystem"));
        assert!(nif.blocks.iter().any(|b| b.type_name == "bhkNPCollisionObject"));
        let shape = nif.blocks.iter().find(|b| b.type_name == "BSTriShape").unwrap();
        let alpha = &nif.blocks[shape.get_field("Alpha Property").unwrap().as_i64() as usize];
        assert_eq!(alpha.type_name, "NiAlphaProperty");
        let flags = alpha.get_field("Flags").unwrap().as_i64();
        assert_eq!(flags & 1, 0);
        assert_ne!(flags & (1 << 9), 0);
        assert_eq!((flags >> 10) & 7, 4);
        assert_eq!(alpha.get_field("Threshold").unwrap().as_i64(), 173);
        use nif_core_native::operations::access::{array, field, vec3_lenient};
        let vertices = array(shape.get_field("Vertex Data"));
        assert_eq!(vec3_lenient(field(&vertices[0], "Vertex")), [2.0, 3.0, 4.0]);
        let mut assembly = NifFile::new("fo4");
        append_part(&mut assembly, &built.bytes).unwrap();
        append_part(&mut assembly, &built.bytes).unwrap();
        let assembled = assembly.to_bytes().unwrap();
        let mut decoded = NifFile::new("fo4");
        for _ in 0..2 {
            nif_core_native::operations::copy::copy_blocks(&NifFile::from_bytes(&built.bytes, None).unwrap(), &[0], &mut decoded, Some(0));
            nif_core_native::operations::collision::ensure_root_havok_bsx_flag(&mut decoded, 0);
        }
        assert_eq!(assembled, decoded.to_bytes().unwrap(), "parts read with serialized geometry assemble to the same bytes");
        let assembly = NifFile::from_bytes(&assembled, None).unwrap();
        let roots = nif_core_native::operations::access::ref_list(assembly.blocks[0].get_field("Children"));
        assert_eq!(roots.len(), 2);
        assert_eq!(assembly.blocks.iter().filter(|b| b.type_name == "BSTriShape").count(), 2);
        assert_eq!(baked_model_bounds(&assembly).unwrap(), [2, 3, 4, 72, 73, 4]);
        let flags = nif_core_native::operations::access::ref_list(assembly.blocks[0].get_field("Extra Data List"));
        assert_eq!(flags.len(), 1);
        assert_eq!(assembly.blocks[flags[0] as usize].get_field("Integer Data").unwrap().as_i64() & 2, 2);
        for root in roots {
            let collision = assembly.blocks[root as usize].get_field("Collision Object").unwrap().as_i64();
            assert!(collision >= 0);
            assert_eq!(assembly.blocks[collision as usize].get_field("Target"), Some(&NifValue::Ref(root)));
        }
        export["payload"]["indices"][0] = json!(99);
        assert!(build_visual_nif(&export, &materials, &transform, false).is_err());
    }

    #[test]
    fn part_without_collision_sized_triangles_builds_without_collision() {
        let export = json!({"schema":"bethesda-unreal-export-v1", "operation":"mesh", "payload":{
            "coordinate_space":"unreal-local", "positions":[[0,0,0],[0.01,0,0],[0,0.01,0]],
            "normals":[[0,0,1],[0,0,1],[0,0,1]], "uv_sets":[[[0,0],[1,0],[0,1]]], "indices":[0,1,2],
            "sections":[{"MaterialIndex":0,"FirstIndex":0,"NumTriangles":1}]}});
        let materials = [Some(MeshMaterial { path:"Materials/Test.bgsm".into(), diffuse:String::new(), normal:String::new(),
            requires_unreal_surface:false, two_sided:false, alpha_test:None, uv_set:0 })];
        let built = build_visual_nif(&export, &materials, &MeshTransform::new(identity_transform()).unwrap(), true).unwrap();
        assert_eq!(built.collision_triangles_skipped, 1);
        let nif = NifFile::from_bytes(&built.bytes, None).unwrap();
        assert!(nif.blocks.iter().any(|b| b.type_name == "BSTriShape"));
        assert!(!nif.blocks.iter().any(|b| b.type_name == "bhkNPCollisionObject"));
    }

    #[test]
    fn a_part_far_from_the_model_origin_keeps_its_detail() {
        let export = json!({"schema":"bethesda-unreal-export-v1", "operation":"mesh", "payload":{
            "coordinate_space":"unreal-local", "positions":[[0,0,0],[10.25,0,0],[0,10.25,0]],
            "normals":[[0,0,1],[0,0,1],[0,0,1]], "uv_sets":[[[0,0],[1,0],[0,1]]], "indices":[0,1,2],
            "sections":[{"MaterialIndex":0,"FirstIndex":0,"NumTriangles":1}]}});
        let materials = [Some(MeshMaterial { path:"Materials/Test.bgsm".into(), diffuse:String::new(), normal:String::new(),
            requires_unreal_surface:false, two_sided:false, alpha_test:None, uv_set:0 })];
        let far = MeshTransform::new([[1.0, 0.0, 0.0, -2777.0], [0.0, 1.0, 0.0, 589.0], [0.0, 0.0, 1.0, 40.0]]).unwrap();
        let nif = NifFile::from_bytes(&build_visual_nif(&export, &materials, &far, false).unwrap().bytes, None).unwrap();
        let shape = nif.blocks.iter().find(|b| b.type_name == "BSTriShape").unwrap();
        use nif_core_native::operations::access::{array, field, vec3_lenient};
        let offset = vec3_lenient(shape.get_field("Translation"));
        let corners: Vec<[f64; 3]> = array(shape.get_field("Vertex Data")).iter().map(|vertex| {
            let local = vec3_lenient(field(vertex, "Vertex"));
            std::array::from_fn(|i| offset[i] + local[i])
        }).collect();
        assert_eq!(corners, [[-2777.0, 589.0, 40.0], [-2766.75, 589.0, 40.0], [-2777.0, 599.25, 40.0]]);
        assert_eq!(baked_model_bounds(&nif).unwrap(), [-2777, 589, 40, -2766, 600, 40]);
    }

    #[test]
    fn affine_normals_remain_perpendicular_under_nonuniform_scale_and_shear() {
        let transform = MeshTransform::new([[0.0, -3.0, 0.0, 10.0], [2.0, 1.0, 0.0, 20.0], [0.0, 0.0, 4.0, 30.0]]).unwrap();
        let tangent = transform.point([1.0, 0.0, 0.0]);
        let origin = transform.point([0.0; 3]);
        let normal = transform.normal([0.0, 1.0, 0.0]);
        assert!((0..3).map(|i| (tangent[i] - origin[i]) * normal[i]).sum::<f32>().abs() < 1e-6);
        assert!(MeshTransform::new([[0.0; 4]; 3]).is_err());
    }
}
