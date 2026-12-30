use std::collections::{BTreeMap, HashSet};

use nif_core_native::model::{NifFile, NifValue};
use nif_core_native::operations::access::{array, field, num, structure, triangle_value, vec3};
use nif_core_native::skin::bone_remap::VertexInfluences;
use nif_core_native::skin::pack::{pack_skinned_vertex_data, vertex_desc_skinned};
use nif_core_native::skin::segment::{SegmentSpec, build_segment_data};
use nif_core_native::skin::source::SkinTransform;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_SCALE_ANISOTROPY: f32 = 2e-4;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnrealBone {
    pub name: String,
    pub parent: i32,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnrealSkeleton {
    pub schema: String,
    pub source: String,
    pub coordinate_space: String,
    pub bones: Vec<UnrealBone>,
}

pub fn transform_bone(bone: &UnrealBone, unit_scale: f32) -> Result<SkinTransform, String> {
    if !unit_scale.is_finite()
        || unit_scale <= 0.0
        || bone
            .translation
            .iter()
            .chain(&bone.rotation)
            .chain(&bone.scale)
            .any(|v| !v.is_finite())
        || bone.scale[0] <= 0.0
        || bone
            .scale
            .iter()
            .any(|v| (v - bone.scale[0]).abs() > MAX_SCALE_ANISOTROPY)
    {
        return Err(format!(
            "Unsupported nonfinite, nonuniform or negative bone transform: {}",
            bone.name
        ));
    }
    let length = bone.rotation.iter().map(|v| v * v).sum::<f32>().sqrt();
    if (length - 1.0).abs() > 1e-3 {
        return Err(format!("Unnormalized bone quaternion: {}", bone.name));
    }
    let translation = reflected(bone.translation, unit_scale);
    if translation.iter().any(|v| !v.is_finite()) {
        return Err("Scaled bone translation overflow".into());
    }
    // F R F^-1 for F=diag(1,-1,1); all translations also change units.
    let [w, x, y, z] = [
        bone.rotation[0],
        -bone.rotation[1],
        bone.rotation[2],
        -bone.rotation[3],
    ]
    .map(|v| v / length);
    Ok(SkinTransform {
        translation,
        scale: bone.scale[0],
        rotation: [
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y - z * w),
                2.0 * (x * z + y * w),
            ],
            [
                2.0 * (x * y + z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z - x * w),
            ],
            [
                2.0 * (x * z - y * w),
                2.0 * (y * z + x * w),
                1.0 - 2.0 * (x * x + y * y),
            ],
        ],
    })
}

fn reflected(v: [f32; 3], scale: f32) -> [f32; 3] {
    [v[0] * scale, -v[1] * scale, v[2] * scale]
}

fn world_transforms(bones: &[UnrealBone], unit_scale: f32) -> Result<Vec<SkinTransform>, String> {
    let mut worlds: Vec<SkinTransform> = Vec::with_capacity(bones.len());
    let mut names = HashSet::new();
    for (index, bone) in bones.iter().enumerate() {
        if bone.name.is_empty()
            || bone.name.contains('\0')
            || !names.insert(bone.name.to_lowercase())
            || (index == 0 && bone.parent != -1)
            || (index > 0 && (bone.parent < 0 || bone.parent as usize >= index))
        {
            return Err(format!("Invalid source bone hierarchy at {}", bone.name));
        }
        let local = transform_bone(bone, unit_scale)?;
        let world = if bone.parent < 0 {
            local
        } else {
            worlds[bone.parent as usize].compose(&local)
        };
        if world
            .translation
            .iter()
            .chain(world.rotation.iter().flatten())
            .chain(std::iter::once(&world.scale))
            .any(|v| !v.is_finite())
            || world.scale <= 1e-12
        {
            return Err(format!(
                "Nonfinite or singular bone world transform: {}",
                bone.name
            ));
        }
        worlds.push(world);
    }
    if worlds.is_empty() {
        return Err("Empty source skeleton".into());
    }
    Ok(worlds)
}

pub fn build_skeleton(
    skeleton: &UnrealSkeleton,
    unit_scale: f32,
    saddle_alias: Option<&str>,
) -> Result<NifFile, String> {
    if skeleton.schema != "unreal-skeleton-v1"
        || skeleton.coordinate_space != "unreal-local"
        || skeleton.source.is_empty()
    {
        return Err("Expected a local Unreal skeleton export".into());
    }
    world_transforms(&skeleton.bones, unit_scale)?;
    let mut nif = NifFile::new("fo4");
    nif.blocks[0].type_name = "NiNode".into();
    if skeleton
        .bones
        .iter()
        .any(|b| b.name.eq_ignore_ascii_case("BACUP_AccumulationRoot"))
    {
        return Err("Source bone conflicts with accumulation root".into());
    }
    nif.blocks[0].set_field("Name", NifValue::String("BACUP_AccumulationRoot".into()));
    let mut children = vec![Vec::new(); skeleton.bones.len() + 1];
    for bone in &skeleton.bones {
        let id = nif.add_block("NiNode", None);
        let transform = transform_bone(bone, unit_scale)?;
        for (field, value) in [
            ("Name", NifValue::String(bone.name.clone())),
            ("Flags", NifValue::UInt(14)),
            ("Translation", NifValue::Vec3(transform.translation)),
            ("Rotation", NifValue::Matrix33(transform.rotation)),
            ("Scale", NifValue::Float(transform.scale as f64)),
        ] {
            nif.blocks[id].set_field(field, value);
        }
        children[(bone.parent + 1) as usize].push(NifValue::Ref(id as i32));
    }
    if let Some(source_saddle) = saddle_alias {
        let parent = skeleton
            .bones
            .iter()
            .position(|b| b.name == source_saddle)
            .ok_or("Missing source saddle bone")?
            + 1;
        if source_saddle != "SaddleBone" {
            if skeleton
                .bones
                .iter()
                .any(|b| b.name.eq_ignore_ascii_case("SaddleBone"))
            {
                return Err("SaddleBone alias conflicts with source skeleton".into());
            }
            let id = nif.add_block("NiNode", None);
            nif.blocks[id].set_field("Name", NifValue::String("SaddleBone".into()));
            nif.blocks[id].set_field("Flags", NifValue::UInt(14));
            nif.blocks[id].set_field(
                "Rotation",
                NifValue::Matrix33(SkinTransform::identity().rotation),
            );
            nif.blocks[id].set_field("Scale", NifValue::Float(1.0));
            children[parent].push(NifValue::Ref(id as i32));
        }
    }
    for (id, children) in children.into_iter().enumerate() {
        nif.blocks[id].set_field("Num Children", NifValue::UInt(children.len() as u64));
        nif.blocks[id].set_field("Children", NifValue::Array(children));
    }
    Ok(nif)
}

#[derive(Deserialize)]
struct SkeletalMesh {
    schema: String,
    coordinate_space: String,
    source: String,
    skeleton_source: String,
    bones: Vec<UnrealBone>,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    tangents: Vec<[f32; 4]>,
    uv_sets: Vec<Vec<[f32; 2]>>,
    vertex_colors: Vec<VertexColors>,
    influences: Vec<Vec<Influence>>,
    indices: Vec<u32>,
    sections: Vec<Section>,
    morph_targets: Vec<String>,
}

#[derive(Deserialize)]
struct VertexColors {
    colors: Vec<[u8; 4]>,
}
#[derive(Clone, Deserialize)]
struct Influence {
    bone: usize,
    weight: f32,
}
#[derive(Deserialize)]
struct Section {
    material_index: usize,
    first_index: usize,
    num_triangles: usize,
}

pub struct UnrealSkinMaterial {
    pub path: String,
    pub diffuse: String,
    pub normal: String,
    pub requires_unreal_surface: bool,
    pub two_sided: bool,
    pub alpha_test: Option<u8>,
}

#[derive(Debug, Serialize)]
pub struct UnrealSkinReceipt {
    pub source: String,
    pub vertices: usize,
    pub reduced_vertices: usize,
    pub max_discarded_weight: f32,
    pub validated_poses: usize,
    pub max_deformation_error: f32,
    pub rms_deformation_error: f64,
    pub allowed_deformation_error: f32,
    pub max_scale_anisotropy: f32,
    pub scale_anisotropy_limit: f32,
    pub projected_scale_bones: Vec<String>,
}

pub struct BuiltUnrealSkin {
    pub bytes: Vec<u8>,
    pub receipt: UnrealSkinReceipt,
}

#[derive(Clone, Copy)]
struct Affine {
    linear: [[f32; 3]; 3],
    translation: [f32; 3],
}

impl Affine {
    fn point(&self, p: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| {
            self.translation[i] + (0..3).map(|j| self.linear[i][j] * p[j]).sum::<f32>()
        })
    }

    fn compose(&self, inner: &Self) -> Self {
        Self {
            translation: self.point(inner.translation),
            linear: std::array::from_fn(|i| {
                std::array::from_fn(|j| {
                    (0..3).map(|k| self.linear[i][k] * inner.linear[k][j]).sum()
                })
            }),
        }
    }

    fn inverse(&self) -> Result<Self, String> {
        let a = self.linear;
        let cofactors: [[f32; 3]; 3] = std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                a[(i + 1) % 3][(j + 1) % 3] * a[(i + 2) % 3][(j + 2) % 3]
                    - a[(i + 1) % 3][(j + 2) % 3] * a[(i + 2) % 3][(j + 1) % 3]
            })
        });
        let determinant: f32 = (0..3).map(|j| a[0][j] * cofactors[0][j]).sum();
        if !determinant.is_finite() || determinant.abs() < 1e-12 {
            return Err("Singular source affine bind".into());
        }
        let mut result = Self {
            linear: std::array::from_fn(|i| std::array::from_fn(|j| cofactors[j][i] / determinant)),
            translation: [0.0; 3],
        };
        result.translation = result.point(self.translation).map(|v| -v);
        Ok(result)
    }
}

fn source_world_transforms(bones: &[UnrealBone], unit_scale: f32) -> Result<Vec<Affine>, String> {
    let mut worlds: Vec<Affine> = Vec::with_capacity(bones.len());
    for bone in bones {
        let transform = transform_bone(bone, unit_scale)?;
        let local = Affine {
            translation: transform.translation,
            linear: std::array::from_fn(|i| {
                std::array::from_fn(|j| transform.rotation[i][j] * bone.scale[j])
            }),
        };
        worlds.push(if bone.parent < 0 {
            local
        } else {
            worlds[bone.parent as usize].compose(&local)
        });
    }
    Ok(worlds)
}

fn skeleton_key(path: &str) -> &str {
    path.rsplit_once('.').map_or(path, |(package, _)| package)
}

pub fn bind_skeleton(export: &Value, source: &UnrealSkeleton) -> Result<UnrealSkeleton, String> {
    if export["schema"] != "bethesda-unreal-export-v1" || export["operation"] != "skeletal-mesh" {
        return Err("Expected a Bethesda Unreal skeletal mesh export".into());
    }
    let mesh: SkeletalMesh =
        serde_json::from_value(export["payload"].clone()).map_err(|e| e.to_string())?;
    if mesh.schema != "unreal-skeletal-mesh-v1"
        || mesh.coordinate_space != "unreal-local"
        || skeleton_key(&mesh.skeleton_source) != skeleton_key(&source.source)
    {
        return Err("Skeletal mesh and animation skeleton sources differ".into());
    }
    world_transforms(&mesh.bones, 1.0)?;
    let names: BTreeMap<_, _> = source
        .bones
        .iter()
        .enumerate()
        .map(|(i, b)| (b.name.as_str(), i))
        .collect();
    if names.len() != source.bones.len() {
        return Err("Duplicate animation skeleton bone names".into());
    }
    let mut bound = source.clone();
    for bone in &mesh.bones {
        let target = *names
            .get(bone.name.as_str())
            .ok_or_else(|| format!("Mesh bone absent from animation skeleton: {}", bone.name))?;
        let parent = if bone.parent < 0 {
            None
        } else {
            Some(mesh.bones[bone.parent as usize].name.as_str())
        };
        let source_parent = source.bones[target].parent;
        let target_parent = if source_parent < 0 {
            None
        } else {
            Some(
                source
                    .bones
                    .get(source_parent as usize)
                    .ok_or("Invalid animation bone parent")?
                    .name
                    .as_str(),
            )
        };
        if parent != target_parent {
            return Err(format!(
                "Mesh and animation bone parents differ at {}",
                bone.name
            ));
        }
        bound.bones[target].translation = bone.translation;
        bound.bones[target].rotation = bone.rotation;
        bound.bones[target].scale = bone.scale;
    }
    world_transforms(&bound.bones, 1.0)?;
    Ok(bound)
}

fn normalized(v: [f32; 3]) -> Result<[f32; 3], String> {
    let length = v.iter().map(|v| v * v).sum::<f32>().sqrt();
    if !length.is_finite() || length < 1e-6 {
        return Err("Invalid mesh tangent frame".into());
    }
    Ok(v.map(|v| v / length))
}

fn sphere(points: &[[f32; 3]]) -> NifValue {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for point in points {
        for i in 0..3 {
            min[i] = min[i].min(point[i]);
            max[i] = max[i].max(point[i]);
        }
    }
    let center = if points.is_empty() {
        [0.0; 3]
    } else {
        std::array::from_fn(|i| (min[i] + max[i]) * 0.5)
    };
    let radius = points
        .iter()
        .map(|p| {
            (0..3)
                .map(|i| (p[i] - center[i]).powi(2))
                .sum::<f32>()
                .sqrt()
        })
        .fold(0.0, f32::max);
    structure([
        ("Center", NifValue::Vec3(center)),
        ("Radius", NifValue::Float(radius as f64)),
    ])
}

pub fn build_skinned_nif(
    export: &Value,
    skeleton: &UnrealSkeleton,
    materials: &[UnrealSkinMaterial],
    unit_scale: f32,
    saddle_alias: Option<&str>,
    poses: &[Vec<UnrealBone>],
    max_deformation_error: f32,
) -> Result<BuiltUnrealSkin, String> {
    if export["schema"] != "bethesda-unreal-export-v1" || export["operation"] != "skeletal-mesh" {
        return Err("Expected a Bethesda Unreal skeletal mesh export".into());
    }
    let mesh: SkeletalMesh =
        serde_json::from_value(export["payload"].clone()).map_err(|e| e.to_string())?;
    if mesh.schema != "unreal-skeletal-mesh-v1"
        || mesh.coordinate_space != "unreal-local"
        || skeleton_key(&mesh.skeleton_source) != skeleton_key(&skeleton.source)
        || mesh.positions.is_empty()
        || mesh.sections.is_empty()
        || mesh.indices.is_empty()
        || mesh.indices.len() % 3 != 0
        || mesh.normals.len() != mesh.positions.len()
        || mesh.tangents.len() != mesh.positions.len()
        || mesh.influences.len() != mesh.positions.len()
        || mesh
            .uv_sets
            .first()
            .is_none_or(|v| v.len() != mesh.positions.len())
        || mesh
            .indices
            .iter()
            .any(|&i| i as usize >= mesh.positions.len())
        || mesh
            .positions
            .iter()
            .chain(&mesh.normals)
            .flatten()
            .chain(mesh.tangents.iter().flatten())
            .any(|v| !v.is_finite())
        || mesh.uv_sets[0]
            .iter()
            .flatten()
            .any(|v| !v.is_finite() || v.abs() > 65504.0)
        || !max_deformation_error.is_finite()
        || max_deformation_error < 0.0
    {
        return Err(
            "Invalid Unreal skeletal mesh buffers, skeleton binding or error tolerance".into(),
        );
    }
    if !mesh.morph_targets.is_empty() {
        return Err("Skeletal morph targets require a FO4 morph conversion".into());
    }
    if mesh
        .vertex_colors
        .iter()
        .any(|v| v.colors.len() != mesh.positions.len() || v.colors.iter().any(|c| *c != [255; 4]))
    {
        return Err(
            "Vertex-painted skin requires a material recipe that preserves vertex colors".into(),
        );
    }
    for material in materials {
        if material.requires_unreal_surface {
            return Err(
                "Unreal layer-stack surface attributes are not supported on skinned meshes".into(),
            );
        }
        if !material.path.to_lowercase().ends_with(".bgsm")
            || material.path.contains(['\\', ':', '\0'])
            || material
                .path
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err("Invalid skin material path".into());
        }
    }
    let skeleton_bind = world_transforms(&skeleton.bones, unit_scale)?;
    let mesh_bind = world_transforms(&mesh.bones, unit_scale)?;
    let names: BTreeMap<_, _> = skeleton
        .bones
        .iter()
        .enumerate()
        .map(|(i, b)| (b.name.as_str(), i))
        .collect();
    let mut bone_map = Vec::new();
    for (index, bone) in mesh.bones.iter().enumerate() {
        let target = *names
            .get(bone.name.as_str())
            .ok_or_else(|| format!("Mesh bone absent from animation skeleton: {}", bone.name))?;
        let parent = (bone.parent >= 0).then(|| mesh.bones[bone.parent as usize].name.as_str());
        let target_parent = (skeleton.bones[target].parent >= 0).then(|| {
            skeleton.bones[skeleton.bones[target].parent as usize]
                .name
                .as_str()
        });
        let a = mesh_bind[index];
        let b = skeleton_bind[target];
        if parent != target_parent
            || a.translation
                .iter()
                .zip(b.translation)
                .any(|(a, b)| (a - b).abs() > 0.01)
            || a.rotation
                .iter()
                .flatten()
                .zip(b.rotation.iter().flatten())
                .any(|(a, b)| (a - b).abs() > 1e-3)
            || (a.scale - b.scale).abs() > 1e-4
        {
            return Err(format!(
                "Mesh and animation bind poses differ at {}",
                bone.name
            ));
        }
        bone_map.push(target);
    }
    let positions: Vec<_> = mesh
        .positions
        .iter()
        .map(|&p| reflected(p, unit_scale))
        .collect();
    if positions
        .iter()
        .flatten()
        .any(|v| !v.is_finite() || v.abs() > 65504.0)
    {
        return Err("Skin position exceeds half-float range".into());
    }
    let inverse_bind: Vec<_> = mesh_bind.iter().map(SkinTransform::inverse).collect();
    let source_inverse_bind = source_world_transforms(&mesh.bones, unit_scale)?
        .iter()
        .map(Affine::inverse)
        .collect::<Result<Vec<_>, _>>()?;
    let mut reduced = Vec::with_capacity(mesh.positions.len());
    let mut reduced_vertices = 0;
    let mut max_discarded_weight = 0.0_f32;
    for influences in &mesh.influences {
        let mut seen = HashSet::new();
        if influences.is_empty()
            || influences.iter().any(|i| {
                i.bone >= mesh.bones.len()
                    || !i.weight.is_finite()
                    || i.weight <= 0.0
                    || !seen.insert(i.bone)
            })
        {
            return Err("Invalid or duplicated skeletal vertex influence".into());
        }
        let total: f32 = influences.iter().map(|i| i.weight).sum();
        if (total - 1.0).abs() > 0.01 {
            return Err("Skeletal vertex weights are not normalized".into());
        }
        let mut ranked = influences.clone();
        ranked.sort_by(|a, b| b.weight.total_cmp(&a.weight).then(a.bone.cmp(&b.bone)));
        if ranked.len() > 4 {
            reduced_vertices += 1;
        }
        let kept: f32 = ranked.iter().take(4).map(|i| i.weight).sum();
        max_discarded_weight = max_discarded_weight.max((total - kept) / total);
        reduced.push(VertexInfluences {
            slots: ranked
                .iter()
                .take(4)
                .map(|i| (i.bone, i.weight / kept))
                .collect(),
        });
    }
    if reduced_vertices > 0 && poses.is_empty() {
        return Err("Four-weight reduction requires all exported animation poses for deformation validation".into());
    }
    let mut nif = build_skeleton(skeleton, unit_scale, saddle_alias)?;
    let mut covered = vec![false; mesh.indices.len() / 3];
    let mut emitted = Vec::new();
    for (section_index, section) in mesh.sections.iter().enumerate() {
        let end = section
            .num_triangles
            .checked_mul(3)
            .and_then(|n| section.first_index.checked_add(n))
            .ok_or("Skin section overflow")?;
        if section.first_index % 3 != 0 || end > mesh.indices.len() || section.num_triangles == 0 {
            return Err("Invalid skin section range".into());
        }
        for used in &mut covered[section.first_index / 3..end / 3] {
            if *used {
                return Err("Overlapping skin sections".into());
            }
            *used = true;
        }
        let material = materials
            .get(section.material_index)
            .ok_or("Unresolved skin material slot")?;
        let mut start = section.first_index;
        while start < end {
            let mut remap = BTreeMap::new();
            let mut palette = BTreeMap::new();
            let mut ids = Vec::new();
            let mut triangles = Vec::new();
            let mut next = start;
            while next < end {
                let triangle = &mesh.indices[next..next + 3];
                let new_vertices = triangle
                    .iter()
                    .filter(|i| !remap.contains_key(*i))
                    .collect::<HashSet<_>>()
                    .len();
                let new_bones = triangle
                    .iter()
                    .flat_map(|&i| reduced[i as usize].slots.iter().map(|(bone, _)| *bone))
                    .filter(|b| !palette.contains_key(b))
                    .collect::<HashSet<_>>()
                    .len();
                if remap.len() + new_vertices > u16::MAX as usize || palette.len() + new_bones > 256
                {
                    break;
                }
                let mut mapped = [0_u32; 3];
                for (corner, &source) in triangle.iter().enumerate() {
                    let index = remap.len();
                    mapped[corner] = *remap.entry(source).or_insert_with(|| {
                        ids.push(source as usize);
                        index
                    }) as u32;
                    for (bone, _) in &reduced[source as usize].slots {
                        let index = palette.len();
                        palette.entry(*bone).or_insert(index);
                    }
                }
                mapped.swap(1, 2);
                triangles.push(mapped);
                next += 3;
            }
            if next == start {
                return Err("A skin triangle exceeds FO4 vertex/bone palette limits".into());
            }
            let batch_positions: Vec<_> = ids.iter().map(|&i| positions[i]).collect();
            let normals: Vec<_> = ids
                .iter()
                .map(|&i| normalized(reflected(mesh.normals[i], 1.0)))
                .collect::<Result<_, _>>()?;
            let along_u: Vec<_> = ids
                .iter()
                .map(|&i| normalized(reflected(mesh.tangents[i][..3].try_into().unwrap(), 1.0)))
                .collect::<Result<_, _>>()?;
            let along_v: Vec<_> = ids
                .iter()
                .enumerate()
                .map(|(v, &i)| {
                    let sign = mesh.tangents[i][3];
                    if (sign.abs() - 1.0).abs() > 0.02 {
                        return Err("Invalid skeletal tangent handedness".into());
                    }
                    normalized(havok_native::math::cross(normals[v], along_u[v]).map(|x| -sign * x))
                })
                .collect::<Result<_, _>>()?;
            let uvs: Vec<_> = ids.iter().map(|&i| mesh.uv_sets[0][i]).collect();
            let influences: Vec<_> = ids
                .iter()
                .map(|&i| VertexInfluences {
                    slots: reduced[i]
                        .slots
                        .iter()
                        .map(|(b, w)| (palette[b], *w))
                        .collect(),
                })
                .collect();
            let mut bones = vec![0; palette.len()];
            for (source, index) in palette {
                bones[index] = source;
            }
            let bone_data = nif.add_block("BSSkin::BoneData", None);
            nif.blocks[bone_data].set_field("Num Bones", NifValue::UInt(bones.len() as u64));
            nif.blocks[bone_data].set_field(
                "Bone List",
                NifValue::Array(
                    bones
                        .iter()
                        .map(|&bone| {
                            let bind = inverse_bind[bone];
                            let points: Vec<_> = ids
                                .iter()
                                .filter(|&&i| reduced[i].slots.iter().any(|(b, _)| *b == bone))
                                .map(|&i| bind.transform_point(positions[i]))
                                .collect();
                            structure([
                                ("Bounding Sphere", sphere(&points)),
                                ("Rotation", NifValue::Matrix33(bind.rotation)),
                                ("Translation", NifValue::Vec3(bind.translation)),
                                ("Scale", NifValue::Float(bind.scale as f64)),
                            ])
                        })
                        .collect(),
                ),
            );
            let skin = nif.add_block("BSSkin::Instance", None);
            for (name, value) in [
                ("Data", NifValue::Ref(bone_data as i32)),
                ("Skeleton Root", NifValue::Ref(0)),
                ("Num Bones", NifValue::UInt(bones.len() as u64)),
                (
                    "Bones",
                    NifValue::Array(
                        bones
                            .iter()
                            .map(|&i| NifValue::Ref((bone_map[i] + 1) as i32))
                            .collect(),
                    ),
                ),
            ] {
                nif.blocks[skin].set_field(name, value);
            }
            let texture_set = nif.add_block("BSShaderTextureSet", None);
            let mut textures = vec![NifValue::String(String::new()); 10];
            textures[0] = NifValue::String(material.diffuse.clone());
            textures[1] = NifValue::String(material.normal.clone());
            nif.blocks[texture_set].set_field("Num Textures", NifValue::UInt(10));
            nif.blocks[texture_set].set_field("Textures", NifValue::Array(textures));
            let shader = nif.add_block("BSLightingShaderProperty", None);
            for (name, value) in [
                // FO4 finds no material behind "Materials/...": the shape would draw magenta.
                ("Name", NifValue::String(material.path.replace('/', "\\"))),
                ("Shader Type", NifValue::UInt(0)),
                ("Shader Flags 1:FO4", NifValue::UInt(0x80400203)),
                (
                    "Shader Flags 2:FO4",
                    NifValue::UInt(1 | if material.two_sided { 1 << 4 } else { 0 }),
                ),
                ("Texture Set", NifValue::Ref(texture_set as i32)),
                ("Alpha", NifValue::Float(1.0)),
                ("Rimlight Power", NifValue::Float(f32::MAX as f64)),
                (
                    "UV Scale",
                    structure([("u", NifValue::Float(1.0)), ("v", NifValue::Float(1.0))]),
                ),
            ] {
                nif.blocks[shader].set_field(name, value);
            }
            let alpha = if let Some(threshold) = material.alpha_test {
                let alpha = nif.add_block("NiAlphaProperty", None);
                nif.blocks[alpha].set_field("Flags", NifValue::UInt(4844));
                nif.blocks[alpha].set_field("Threshold", NifValue::UInt(u64::from(threshold)));
                alpha as i32
            } else {
                -1
            };
            let shape = nif.add_block("BSSubIndexTriShape", None);
            let (segment_count, segments, segment_total) = build_segment_data(&[SegmentSpec {
                triangle_start: 0,
                triangle_count: triangles.len() as u32,
                user_index: 32,
            }]);
            for (name, value) in [
                (
                    "Name",
                    NifValue::String(format!("skin_{section_index}_{start}")),
                ),
                ("Flags", NifValue::UInt(14)),
                ("Scale", NifValue::Float(1.0)),
                ("Skin", NifValue::Ref(skin as i32)),
                ("Shader Property", NifValue::Ref(shader as i32)),
                ("Alpha Property", NifValue::Ref(alpha)),
                ("Vertex Desc", NifValue::Int(vertex_desc_skinned(false))),
                ("Bounding Sphere", sphere(&batch_positions)),
                ("Num Vertices", NifValue::UInt(ids.len() as u64)),
                (
                    "Vertex Data",
                    NifValue::Array(pack_skinned_vertex_data(
                        &batch_positions,
                        &normals,
                        &along_v,
                        &along_u,
                        &uvs,
                        None,
                        &influences,
                    )),
                ),
                ("Num Triangles", NifValue::UInt(triangles.len() as u64)),
                (
                    "Triangles",
                    NifValue::Array(
                        triangles
                            .iter()
                            .map(|t| triangle_value(t.map(i64::from)))
                            .collect(),
                    ),
                ),
                (
                    "Data Size",
                    NifValue::UInt((ids.len() * 32 + triangles.len() * 6) as u64),
                ),
                ("Num Primitives", NifValue::UInt(triangles.len() as u64)),
                ("Num Segments", NifValue::UInt(segment_count as u64)),
                ("Total Segments", NifValue::UInt(segment_total as u64)),
                ("Segment", segments),
            ] {
                nif.blocks[shape].set_field(name, value);
            }
            let mut children = array(nif.blocks[0].get_field("Children")).to_vec();
            children.push(NifValue::Ref(shape as i32));
            nif.blocks[0].set_field("Num Children", NifValue::UInt(children.len() as u64));
            nif.blocks[0].set_field("Children", NifValue::Array(children));
            emitted.push((shape, ids, bones));
            start = next;
        }
    }
    if covered.iter().any(|used| !used) {
        return Err("Skin sections do not cover all triangles".into());
    }
    let bytes = nif.to_bytes().map_err(|e| e.to_string())?;
    let readback = NifFile::from_bytes(&bytes, None).map_err(|e| format!("Skin readback: {e}"))?;
    let mut output_vertices = vec![None; mesh.positions.len()];
    for (shape, ids, bones) in emitted {
        let vertices = array(readback.blocks[shape].get_field("Vertex Data"));
        if vertices.len() != ids.len() {
            return Err("Skin vertex readback count mismatch".into());
        }
        for (&id, vertex) in ids.iter().zip(vertices) {
            let position = field(vertex, "Vertex")
                .and_then(vec3)
                .ok_or("Missing readback position")?
                .map(|v| v as f32);
            let weights = array(field(vertex, "Bone Weights"));
            let indices = array(field(vertex, "Bone Indices"));
            if weights.len() != 4 || indices.len() != 4 {
                return Err("Malformed readback skin weights".into());
            }
            let mut influences = Vec::new();
            for (weight, index) in weights.iter().zip(indices) {
                let weight = num(weight).ok_or("Malformed readback weight")? as f32;
                if weight > 0.0 {
                    influences.push((
                        bones[num(index).ok_or("Malformed readback bone index")? as usize],
                        weight,
                    ));
                }
            }
            output_vertices[id] = Some((position, influences));
        }
    }
    let mut receipt = UnrealSkinReceipt {
        source: mesh.source,
        vertices: mesh.positions.len(),
        reduced_vertices,
        max_discarded_weight,
        validated_poses: poses.len() + 1,
        max_deformation_error: 0.0,
        rms_deformation_error: 0.0,
        allowed_deformation_error: max_deformation_error,
        max_scale_anisotropy: 0.0,
        scale_anisotropy_limit: MAX_SCALE_ANISOTROPY,
        projected_scale_bones: Vec::new(),
    };
    let mut tested = 0_usize;
    for pose in std::iter::once(&skeleton.bones).chain(poses) {
        if pose.len() != skeleton.bones.len()
            || pose
                .iter()
                .zip(&skeleton.bones)
                .any(|(a, b)| a.name != b.name || a.parent != b.parent)
        {
            return Err("Animation pose does not match skin skeleton".into());
        }
        let worlds = world_transforms(pose, unit_scale)?;
        for bone in pose {
            let anisotropy = bone
                .scale
                .iter()
                .map(|v| (v - bone.scale[0]).abs())
                .fold(0.0, f32::max);
            receipt.max_scale_anisotropy = receipt.max_scale_anisotropy.max(anisotropy);
            if anisotropy > 0.0 && !receipt.projected_scale_bones.contains(&bone.name) {
                receipt.projected_scale_bones.push(bone.name.clone());
            }
        }
        let source_worlds = source_world_transforms(pose, unit_scale)?;
        let source_skin_matrices: Vec<_> = bone_map
            .iter()
            .zip(&source_inverse_bind)
            .map(|(&bone, bind)| source_worlds[bone].compose(bind))
            .collect();
        let skin_matrices: Vec<_> = bone_map
            .iter()
            .zip(&inverse_bind)
            .map(|(&bone, bind)| worlds[bone].compose(bind))
            .collect();
        for (index, output) in output_vertices.iter().enumerate() {
            let Some((position, influences)) = output else {
                continue;
            };
            let mut source_point = [0.0_f32; 3];
            let mut target_point = [0.0_f32; 3];
            for influence in &mesh.influences[index] {
                let p = source_skin_matrices[influence.bone].point(positions[index]);
                for i in 0..3 {
                    source_point[i] += p[i] * influence.weight;
                }
            }
            for &(bone, weight) in influences {
                let p = skin_matrices[bone].transform_point(*position);
                for i in 0..3 {
                    target_point[i] += p[i] * weight;
                }
            }
            let error = (0..3)
                .map(|i| (source_point[i] - target_point[i]).powi(2))
                .sum::<f32>()
                .sqrt();
            if !error.is_finite() {
                return Err("Nonfinite animated skin readback".into());
            }
            receipt.max_deformation_error = receipt.max_deformation_error.max(error);
            receipt.rms_deformation_error += f64::from(error).powi(2);
            tested += 1;
        }
    }
    receipt.rms_deformation_error = (receipt.rms_deformation_error / tested as f64).sqrt();
    if receipt.max_deformation_error > max_deformation_error {
        return Err(format!(
            "FO4 skin error {} exceeds {} target units over {} poses ({} reduced vertices)",
            receipt.max_deformation_error,
            max_deformation_error,
            receipt.validated_poses,
            receipt.reduced_vertices
        ));
    }
    Ok(BuiltUnrealSkin { bytes, receipt })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> (Value, UnrealSkeleton, Vec<UnrealSkinMaterial>) {
        let bones: Vec<_> = (0..5)
            .map(|i| UnrealBone {
                name: format!("bone{i}"),
                parent: if i == 0 { -1 } else { 0 },
                translation: [0.0; 3],
                rotation: [1.0, 0.0, 0.0, 0.0],
                scale: [1.0; 3],
            })
            .collect();
        let skeleton = UnrealSkeleton {
            schema: "unreal-skeleton-v1".into(),
            source: "/Game/Test/Skeleton.Skeleton".into(),
            coordinate_space: "unreal-local".into(),
            bones,
        };
        let mesh = json!({"schema":"bethesda-unreal-export-v1","operation":"skeletal-mesh","payload":{
            "schema":"unreal-skeletal-mesh-v1","source":"/Game/Test/Mesh.Mesh","coordinate_space":"unreal-local",
            "skeleton_source":skeleton.source,"bones":skeleton.bones,
            "positions":[[0,0,0],[1,0,0],[0,1,0]],"normals":[[0,0,1],[0,0,1],[0,0,1]],
            "tangents":[[1,0,0,1],[1,0,0,1],[1,0,0,1]],"uv_sets":[[[0,0],[1,0],[0,1]]],"vertex_colors":[],
            "influences":[[{"bone":0,"weight":1}],[{"bone":0,"weight":1}],[{"bone":0,"weight":1}]],
            "indices":[0,1,2],"sections":[{"material_index":0,"first_index":0,"num_triangles":1}],"morph_targets":[]
        }});
        let materials = vec![UnrealSkinMaterial {
            path: "BACUP/test.bgsm".into(),
            diffuse: "BACUP/test_d.dds".into(),
            normal: "BACUP/test_n.dds".into(),
            requires_unreal_surface: false,
            two_sided: false,
            alpha_test: None,
        }];
        (mesh, skeleton, materials)
    }

    #[test]
    fn unreal_skeleton_reflection_and_saddle_alias_preserve_source_bones() {
        let (_, mut skeleton, _) = fixture();
        let angle = std::f32::consts::FRAC_PI_4;
        skeleton.bones[0].rotation = [angle.cos(), 0.0, 0.0, angle.sin()];
        skeleton.bones[0].translation = [2.0, 3.0, 4.0];
        let transformed = transform_bone(&skeleton.bones[0], 0.5).unwrap();
        let actual = transformed.transform_point([0.5, 0.0, 0.0]);
        for (a, b) in actual.into_iter().zip([1.0, -2.0, 2.0]) {
            assert!((a - b).abs() < 1e-6);
        }
        let mut nif = build_skeleton(&skeleton, 0.5, Some("bone1")).unwrap();
        let bytes = nif.to_bytes().unwrap();
        let loaded = NifFile::from_bytes(&bytes, None).unwrap();
        assert_eq!(loaded.blocks.len(), 7);
        assert_eq!(
            loaded.blocks[2].get_field("Name").unwrap(),
            &NifValue::String("bone1".into())
        );
        assert_eq!(
            loaded.blocks[6].get_field("Name").unwrap(),
            &NifValue::String("SaddleBone".into())
        );
        assert_eq!(array(loaded.blocks[2].get_field("Children"))[0].as_i64(), 6);
        skeleton.bones[1].scale[0] = 2.0;
        assert!(build_skeleton(&skeleton, 1.0, None).is_err());
        skeleton.bones[0].scale = [1e30; 3];
        skeleton.bones[1].scale = [1e30; 3];
        assert!(build_skeleton(&skeleton, 1.0, None).is_err());
    }

    #[test]
    fn unreal_skin_roundtrip_preserves_bind_and_animated_weights() {
        let (mesh, skeleton, materials) = fixture();
        let mut pose = skeleton.bones.clone();
        pose[0].translation = [4.0, 8.0, 2.0];
        let built =
            build_skinned_nif(&mesh, &skeleton, &materials, 1.0, None, &[pose], 0.001).unwrap();
        assert_eq!(built.receipt.reduced_vertices, 0);
        assert!(built.receipt.max_deformation_error < 1e-5);
        let nif = NifFile::from_bytes(&built.bytes, None).unwrap();
        let shape = nif
            .blocks
            .iter()
            .find(|b| b.type_name == "BSSubIndexTriShape")
            .unwrap();
        assert_eq!(shape.get_field("Num Vertices").unwrap().as_i64(), 3);
        assert!(nif.blocks.iter().any(|b| b.type_name == "BSSkin::BoneData"));
    }

    #[test]
    fn unreal_skin_reduction_requires_poses_and_rejects_excess_deformation() {
        let (mut mesh, skeleton, materials) = fixture();
        let influences: Vec<_> = (0..5)
            .map(|bone| json!({"bone":bone,"weight":0.2}))
            .collect();
        mesh["payload"]["influences"] = json!([influences, influences, influences]);
        assert!(
            build_skinned_nif(&mesh, &skeleton, &materials, 1.0, None, &[], 0.1)
                .err()
                .unwrap()
                .contains("requires all")
        );
        let mut pose = skeleton.bones.clone();
        pose[4].translation = [1.0, 0.0, 0.0];
        assert!(
            build_skinned_nif(
                &mesh,
                &skeleton,
                &materials,
                1.0,
                None,
                &[pose.clone()],
                0.1
            )
            .err()
            .unwrap()
            .contains("exceeds")
        );
        let built =
            build_skinned_nif(&mesh, &skeleton, &materials, 1.0, None, &[pose], 0.21).unwrap();
        assert_eq!(built.receipt.reduced_vertices, 3);
        assert!((built.receipt.max_deformation_error - 0.2).abs() < 1e-5);
    }

    #[test]
    fn unreal_skin_preserves_masked_two_sided_materials_and_rejects_static_surface_recipes() {
        let (mesh, skeleton, mut materials) = fixture();
        materials[0].two_sided = true;
        materials[0].alpha_test = Some(173);
        let built = build_skinned_nif(&mesh, &skeleton, &materials, 1.0, None, &[], 0.001).unwrap();
        let nif = NifFile::from_bytes(&built.bytes, None).unwrap();
        let shader = nif
            .blocks
            .iter()
            .find(|b| b.type_name == "BSLightingShaderProperty")
            .unwrap();
        assert_eq!(shader.get_field("Name"), Some(&NifValue::String(r"BACUP\test.bgsm".into())));
        assert_ne!(
            shader.get_field("Shader Flags 2:FO4").unwrap().as_i64() & 16,
            0
        );
        let alpha = nif
            .blocks
            .iter()
            .find(|b| b.type_name == "NiAlphaProperty")
            .unwrap();
        assert_eq!(alpha.get_field("Threshold").unwrap().as_i64(), 173);
        materials[0].requires_unreal_surface = true;
        assert!(
            build_skinned_nif(&mesh, &skeleton, &materials, 1.0, None, &[], 0.001)
                .err()
                .unwrap()
                .contains("not supported on skinned")
        );
    }

    #[test]
    #[ignore = "Requires local licensed source exports; no game launch"]
    fn unreal_installed_horse_skin_offline_proof() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp/imperialcity");
        let export: Value = serde_json::from_slice(
            &source_vfs::read(root.join("horse-skin-production/manifest.json")).unwrap(),
        )
        .unwrap();
        let payload = &export["payload"];
        let mut poses = Vec::new();
        let mut skeleton = None;
        for path in [
            "animation-export-idle-v3/manifest.json",
            "animation-export-gallop-v3/manifest.json",
        ] {
            let value: Value =
                serde_json::from_slice(&source_vfs::read(root.join(path)).unwrap()).unwrap();
            let animation = &value["payload"];
            let reference: UnrealSkeleton = bind_skeleton(
                &export,
                &serde_json::from_value(animation["skeleton"].clone()).unwrap(),
            )
            .unwrap();
            let frame_count = animation["frame_count"].as_u64().unwrap() as usize;
            for frame in 0..frame_count {
                let mut pose = reference.bones.clone();
                for (bone, track) in pose.iter_mut().zip(animation["tracks"].as_array().unwrap()) {
                    for (field, target) in [
                        ("translation", &mut bone.translation),
                        ("scale", &mut bone.scale),
                    ] {
                        let keys = track[field].as_array().unwrap();
                        if !keys.is_empty() {
                            *target = serde_json::from_value(
                                keys[if keys.len() == 1 { 0 } else { frame }].clone(),
                            )
                            .unwrap();
                        }
                    }
                    let keys = track["rotation"].as_array().unwrap();
                    if !keys.is_empty() {
                        bone.rotation = serde_json::from_value(
                            keys[if keys.len() == 1 { 0 } else { frame }].clone(),
                        )
                        .unwrap();
                    }
                }
                poses.push(pose);
            }
            skeleton = Some(reference);
        }
        let materials = payload["materials"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, _)| UnrealSkinMaterial {
                path: format!("BACUP/horse_{i}.bgsm"),
                diffuse: format!("BACUP/horse_{i}_d.dds"),
                normal: format!("BACUP/horse_{i}_n.dds"),
                requires_unreal_surface: false,
                two_sided: false,
                alpha_test: None,
            })
            .collect::<Vec<_>>();
        let built = build_skinned_nif(
            &export,
            &skeleton.unwrap(),
            &materials,
            1.0 / 1.42875,
            Some("Saddle_tag_jnt"),
            &poses,
            100.0,
        )
        .unwrap();
        std::fs::write(root.join("horse-skin-offline.nif"), &built.bytes).unwrap();
        std::fs::write(
            root.join("horse-skin-offline-receipt.json"),
            serde_json::to_vec_pretty(&built.receipt).unwrap(),
        )
        .unwrap();
        println!("{}", serde_json::to_string(&built.receipt).unwrap());
    }
}
