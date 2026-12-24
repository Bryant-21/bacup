//! FNV/FO3 faces as FO4 face morphs (the `fo4_morph_faces` option): the NPC wears FO4's own head, shaped at runtime from the
//! record's morph sliders (MSDK/MSDV) and face regions (FMRI/FMRS). Each NPC's FaceGen deviation from its race head is fitted by
//! bounded least squares over presets (MPPI), sliders (MSID, MSM0/MSM1) and face regions (bones moved, turned and scaled about their origin).

use conv_core::error::ConversionError;
use conv_legacy_model::ids::SubrecordSig;
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use std::path::Path;

use super::RaceClass;
use super::anim_tri::Tri;

mod profiles;

const CHARACTER_ASSETS: &str = "meshes/actors/character/characterassets";
const SWEEPS: usize = 150;
/// Values below this are left out of the record.
const MIN_WEIGHT: f64 = 0.01;
/// Ridge weight relative to the mean column energy: keeps redundant regions from fighting each other.
const RIDGE: f64 = 1e-3;
/// The engine multiplies every region channel by FMIN (`CalcWeightedTransform`'s weight), which vanilla sets as high as 2, so regions
/// are fitted to ±2.
const REGION_LIMIT: f64 = 2.0;

/// `(morph group, chargen morph, MPPI preset key, old-skin preset key)`. HumanRace keeps one preset per morph and head texture set,
/// and chargen lists a head's presets by its FTST: an old head names the old-skin twin.
type Preset = (u8, &'static str, u32, u32);
const EYES: u8 = 0;
const NOSE: u8 = 1;
const EARS: u8 = 2;
const MOUTH: u8 = 3;

const MALE_PRESETS: [Preset; 30] = [
    (EYES, "EyesFeature1", 921646205, 921646460), (EYES, "EyesFeature2", 921646206, 921646461), (EYES, "EyesFeature3", 921646207, 921646462),
    (EYES, "EyesFeature4", 921646208, 921646463), (EYES, "EyesFeature5", 921646209, 921646464), (EYES, "EyesFeature6", 921646210, 921646616),
    (EYES, "EyesFeature7", 921646211, 921646617), (EYES, "EyesFeature8", 921646212, 921646618), (EYES, "EyesFeature9", 921646213, 921646619),
    (EYES, "EyesFeature10", 921646214, 921646620),
    (NOSE, "NoseFeature1", 921646304, 921646635), (NOSE, "NoseFeature2", 921646305, 921646636), (NOSE, "NoseFeature3", 921646306, 921646637),
    (NOSE, "NoseFeature4", 921646307, 921646638), (NOSE, "NoseFeature5", 921646308, 921646639),
    (EARS, "EarsFeature1", 921646234, 921646652), (EARS, "EarsFeature2", 921646235, 921646653), (EARS, "EarsFeature3", 921646236, 921646654),
    (EARS, "EarsFeature4", 921646237, 921646655), (EARS, "EarsFeature5", 921646238, 921646656),
    (MOUTH, "LipFeature1", 921646249, 921646642), (MOUTH, "LipFeature2", 921646250, 921646643), (MOUTH, "LipFeature3", 921646251, 921646644),
    (MOUTH, "LipFeature4", 921646252, 921646645), (MOUTH, "LipFeature5", 921646253, 921646646), (MOUTH, "LipFeature6", 921646254, 921646647),
    (MOUTH, "LipFeature7", 921646255, 921646648), (MOUTH, "LipFeature8", 921646256, 921646649), (MOUTH, "LipFeature9", 921646257, 921646650),
    (MOUTH, "LipFeature10", 921646258, 921646651),
];

const FEMALE_PRESETS: [Preset; 30] = [
    (EYES, "EyesFeature1", 921646320, 921646662), (EYES, "EyesFeature2", 921646321, 921646663), (EYES, "EyesFeature3", 921646322, 921646664),
    (EYES, "EyesFeature4", 921646323, 921646665), (EYES, "EyesFeature5", 921646324, 921646666), (EYES, "EyesFeature6", 921646325, 921646667),
    (EYES, "EyesFeature7", 921646326, 921646668), (EYES, "EyesFeature8", 921646327, 921646669), (EYES, "EyesFeature9", 921646328, 921646670),
    (EYES, "EyesFeature10", 921646329, 921646671),
    (NOSE, "NoseFeature1", 921646370, 921646691), (NOSE, "NoseFeature2", 921646371, 921646692), (NOSE, "NoseFeature3", 921646379, 921646693),
    (NOSE, "NoseFeature4", 921646380, 921646694), (NOSE, "NoseFeature5", 921646381, 921646695),
    (EARS, "EarsFeature1", 921646392, 921646701), (EARS, "EarsFeature2", 921646393, 921646702), (EARS, "EarsFeature3", 921646394, 921646703),
    (EARS, "EarsFeature4", 921646395, 921646704), (EARS, "EarsFeature5", 921646397, 921646705),
    (MOUTH, "LipFeature1", 921646421, 921646736), (MOUTH, "LipFeature2", 921646422, 921646737), (MOUTH, "LipFeature3", 921646423, 921646738),
    (MOUTH, "LipFeature4", 921646424, 921646739), (MOUTH, "LipFeature5", 921646430, 921646740), (MOUTH, "LipFeature6", 921646431, 921646741),
    (MOUTH, "LipFeature7", 921646432, 921646742), (MOUTH, "LipFeature8", 921646433, 921646743), (MOUTH, "LipFeature9", 921646434, 921646744),
    (MOUTH, "LipFeature10", 921646436, 921646745),
];

/// `(MSID slider key, morph below 0, morph above 0)`, HumanRace MPGS per sex.
type Slider = (u32, &'static str, &'static str);
const MALE_SLIDERS: [Slider; 5] = [
    (921646547, "EyesUpprLidDown", "EyesUpprLidUp"),
    (921646548, "EyesHoodThin", "EyesHoodFat"),
    (921646549, "EyesLowLidDown", "EyesLowLidUp"),
    (921646550, "EyesLowSunken", "EyesLowFat"),
    (921646200, "Underbite", "Overbite"),
];
const FEMALE_SLIDERS: [Slider; 5] = [
    (921646551, "EyesUpprLidDown", "EyesUpprLidUp"),
    (921646552, "EyesHoodThin", "EyesHoodFat"),
    (921646553, "EyesLowLidDown", "EyesLowLidUp"),
    (921646554, "EyesLowSunken", "EyesLowFat"),
    (921646364, "Overbite", "Underbite"),
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Param {
    Preset { key: u32, group: u8 },
    /// `negative`: the column is the slider's min morph, its weight the value's magnitude below 0.
    Slider { key: u32, negative: bool },
    /// `channel`: the FMRS slot, 0..3 position along the bone axis, 3..6 rotation about it, `SCALE`.
    Region { id: u32, channel: usize, negative: bool },
}

impl Param {
    fn rival(self, other: Self) -> bool {
        match (self, other) {
            (Self::Preset { group: a, .. }, Self::Preset { group: b, .. }) => a == b,
            (Self::Slider { key: a, .. }, Self::Slider { key: b, .. }) => a == b,
            (Self::Region { id: a, channel: c, .. }, Self::Region { id: b, channel: d, .. }) => a == b && c == d,
            _ => false,
        }
    }
}

/// FMRS slots: position xyz, rotation xyz, scale.
const SCALE: usize = 6;
/// A positive FMRS rotation (degrees) turns a bone's vertices clockwise about its own axis.
const TURN: f32 = -1.0;

#[derive(Debug, Default, PartialEq)]
pub(super) struct FittedMorphs {
    pub morphs: Vec<(u32, f32)>,
    pub regions: Vec<(u32, [f32; 7])>,
}

/// `(morph group, preset key)`: each HumanRace preset group's texture-only preset on the old-skin head, which draws that face region
/// with the old head texture. Forehead, cheeks and neck (`None`) have no feature presets.
const MALE_OLD_SKIN_REGIONS: [(Option<u8>, u32); 7] = [
    (Some(EYES), 921646459), (None, 921646615), (Some(NOSE), 921646634), (Some(EARS), 921646496),
    (None, 921646606), (Some(MOUTH), 921646641), (None, 921646611),
];
const FEMALE_OLD_SKIN_REGIONS: [(Option<u8>, u32); 7] = [
    (Some(EYES), 921646661), (None, 921646676), (Some(NOSE), 921646690), (Some(EARS), 921646700),
    (None, 921646710), (Some(MOUTH), 921646735), (None, 921646750),
];

impl FittedMorphs {
    /// The same presets as an old-skin head names them (see [`Preset`]), and every preset group the fit left empty
    /// takes its old-skin texture-only preset.
    pub(super) fn on_old_skin(mut self, female: bool) -> Self {
        let presets = if female { &FEMALE_PRESETS } else { &MALE_PRESETS };
        let mut fitted_groups = Vec::new();
        for (key, _) in &mut self.morphs {
            if let Some(&(group, _, _, old)) = presets.iter().find(|preset| preset.2 == *key) {
                *key = old;
                fitted_groups.push(group);
            }
        }
        let regions = if female { &FEMALE_OLD_SKIN_REGIONS } else { &MALE_OLD_SKIN_REGIONS };
        for &(group, key) in regions {
            if group.is_none_or(|group| !fitted_groups.contains(&group)) {
                self.morphs.push((key, 1.0));
            }
        }
        self
    }
}

/// Each eye's lid margin ring, and each vertex of the skin above an upper lid paired with the lid edge vertex below it.
#[derive(Default)]
pub(super) struct Eyes {
    pub(super) lids: Vec<Vec<usize>>,
    pub(super) folds: Vec<(usize, usize)>,
}

/// The morph basis of one FO4 head (per sex), shared by every NPC of the run.
pub(super) struct ChargenModel {
    params: Vec<Param>,
    /// One displacement per chargen tri vertex for each param at weight 1, flattened xyz.
    columns: Vec<Vec<f32>>,
    /// `AᵀA + ridge`, row-major.
    gram: Vec<f64>,
    head_index: Vec<usize>,
    /// How far each tri vertex is into the neck, 0 (face) to 1 ([`neck_share`]).
    neck: Vec<f32>,
    /// Tri vertices inside the mouth ([`hidden_from_the_front`]): fitted at no weight.
    hidden: Vec<bool>,
    emphasis: Vec<f32>,
    /// Each tri vertex's neighbours over the welded surface (none without a tri), for [`ChargenModel::add_region_curvature`].
    neighbours: Vec<Vec<usize>>,
    /// Per tri vertex, the outward normal its fit error is measured along ([`ChargenModel::emphasize`]); none: every way.
    normals: Vec<Option<[f32; 3]>>,
    /// The eyes' lid margins and upper lid skin, in tri rows ([`LID_SHAPE`], [`LID_FOLD`]).
    eyes: Eyes,
    /// Keep scale locked in the initial fit. Only the profile pass can distinguish projection from width.
    unscaled: Vec<u32>,
    profile_regions: Vec<(u32, f64)>,
    neck_fill: Option<usize>,
    profiles: Option<profiles::Profiles>,
    head_vertex_count: usize,
    /// How much of each base head vertex rides on FO4's nose bones (`skin_bone_C_MasterNose` and the bones under it).
    nose: Vec<f32>,
    mouth: Vec<f32>,
    mouth_corner: Vec<f32>,
}

/// The neck fades in below this height (FO4 head space) over `NECK_FADE`. Both sexes' chins reach -5.9 at the front.
const NECK_TOP: f32 = -6.0;
const NECK_FADE: f32 = 2.0;
/// Least-squares weight of a neck vertex: the neck meets the body's neck seam, so moving it opens a gap there, and FNV's neck is
/// not FO4's.
const NECK_PIN: f64 = 30.0;
/// Weight of the region displacement's curvature against the fit error (both per tri vertex).
const CURVATURE: f64 = 100.0;
/// The share of a vertex's fit error that still counts along FNV's surface ([`ChargenModel::emphasize`]).
const SLIDE: f64 = 0.1;
/// Weight of each lid margin's shape about its own middle, apart from where the eye sits. Fitted point to point only, FO4's wider and
/// higher set eyes take the presets that narrow them by closing them. Past 50 the fit picks a preset that flattens the upper lid.
const LID_SHAPE: f64 = 30.0;
/// Weight of the skin above each upper lid keeping its height over the lid edge ([`ChargenModel::add_lid_fold`]).
const LID_FOLD: f64 = 100.0;

/// Σ over `rows` of (a − its mean over `rows`)·(b − its mean): how `a` and `b` agree on those rows' shape, wherever
/// they sit.
fn centred_dot(rows: &[usize], a: &[f32], b: &[f32]) -> f64 {
    let mean = |v: &[f32], axis: usize| rows.iter().map(|&row| f64::from(v[row * 3 + axis])).sum::<f64>() / rows.len().max(1) as f64;
    (0..3)
        .map(|axis| {
            let (mean_a, mean_b) = (mean(a, axis), mean(b, axis));
            rows.iter().map(|&row| (f64::from(a[row * 3 + axis]) - mean_a) * (f64::from(b[row * 3 + axis]) - mean_b)).sum::<f64>()
        })
        .sum()
}

fn neck_share(vertex: [f32; 3]) -> f32 {
    ((NECK_TOP - vertex[2]) / NECK_FADE).clamp(0.0, 1.0)
}

/// The visible corners of the mouth, `[left (-x), right]`: the outermost visible vertex below the nose (z < -1.5) sharing a face with
/// the inside of the mouth. FNV's closed lips hide a hole, so the same rule works on both heads.
pub(super) fn mouth_corners(positions: &[[f32; 3]], triangles: &[[usize; 3]], hidden: &[bool]) -> [Option<usize>; 2] {
    let lip_edge: Vec<usize> = (0..positions.len())
        .filter(|&vertex| positions[vertex][2] < -1.5 && !hidden[vertex])
        .filter(|&vertex| triangles.iter().any(|triangle| triangle.contains(&vertex) && triangle.iter().any(|&corner| hidden[corner])))
        .collect();
    let outermost = |side: f32| lip_edge.iter().copied().max_by(|&a, &b| (positions[a][0] * side).total_cmp(&(positions[b][0] * side)));
    [outermost(-1.0), outermost(1.0)]
}

/// The vertices inside FO4's mouth: in front (y > 3, above the neck) yet out of sight from every direction in front of the face
/// (yaw +-60 degrees, pitch +-40). FNV's head has a hole there, so the correspondence puts them anywhere and fitting them drags the mouth corners.
pub(super) fn hidden_from_the_front(positions: &[[f32; 3]], triangles: &[[usize; 3]]) -> Vec<bool> {
    let directions: Vec<[f32; 3]> = [-60.0f32, -30.0, 0.0, 30.0, 60.0]
        .iter()
        .flat_map(|&yaw| {
            [-40.0f32, -15.0, 15.0, 40.0].map(|pitch| {
                let (yaw, pitch) = (yaw.to_radians(), pitch.to_radians());
                [yaw.sin() * pitch.cos(), yaw.cos() * pitch.cos(), pitch.sin()]
            })
        })
        .collect();
    let blocked = |index: usize, direction: [f32; 3]| {
        triangles.iter().any(|triangle| {
            !triangle.contains(&index)
                && super::line_meets_triangle(positions[index], direction, triangle.map(|corner| positions[corner])).is_some_and(|distance| distance > 1e-3)
        })
    };
    (0..positions.len())
        .map(|index| positions[index][1] > 3.0 && positions[index][2] > NECK_TOP && directions.iter().all(|&direction| blocked(index, direction)))
        .collect()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RegionJson {
    #[serde(rename = "ID")]
    id: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    bones_a: Vec<RegionBoneJson>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RegionBoneJson {
    bone: String,
    maxima: TransformJson,
    minima: TransformJson,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TransformJson {
    position: Xyz,
    rotation: Xyz,
    scale: Xyz,
}

#[derive(serde::Deserialize)]
struct Xyz {
    x: f32,
    y: f32,
    z: f32,
}

impl Xyz {
    fn array(&self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }
}

/// A skin bone's frame in head-shape space: `local = rotation * vertex + translation` (the BSSkin bind).
#[derive(Clone, Copy)]
struct BoneFrame {
    rotation: [[f32; 3]; 3],
    translation: [f32; 3],
}

impl ChargenModel {
    /// `head_vertices`: the FO4 base head the NPC offsets are given on (the correspondence's target). The chargen tri, that head and the
    /// face-bones skin order the same surface differently, so the model works on the tri's vertices and finds each one's head and skin
    /// vertex by position. A ghoul model (face regions alone, no chargen tri) works on the head's own vertices.
    pub(super) fn load(target_extracted: &Path, race_class: RaceClass, head_vertices: &[[f32; 3]]) -> Result<Self, ConversionError> {
        let dir = target_extracted.join(CHARACTER_ASSETS);
        let female = race_class.is_female();
        let sex = if female { "female" } else { "male" };
        let ghoul = matches!(race_class, RaceClass::GhoulMale | RaceClass::GhoulFemale);
        let (tri, skin_path, regions_path) = if ghoul {
            (None, dir.join(format!("{sex}ghoulhead_facebones.nif")), dir.join(format!("ghoulracefacialboneregions{sex}.txt")))
        } else {
            (
                Some(Tri::load(&dir.join(format!("base{sex}headchargen.tri")))?),
                dir.join(format!("base{sex}head_facebones.nif")),
                dir.join(format!("humanracefacialboneregions{sex}.txt")),
            )
        };
        let positions = tri.as_ref().map_or(head_vertices, Tri::positions);
        let skin = nif_core_native::skinning::reference_body::extract_skin_data_from_nif_path(&skin_path)
            .map_err(|error| ConversionError::InvalidData(format!("{}: {error}", skin_path.display())))?;
        let tri_to_head = nearest_vertices(positions, head_vertices, "base head")?;
        let tri_to_skin = nearest_vertices(positions, &skin.vertices, "face-bones head")?;
        let regions_text = source_vfs::read_to_string(&regions_path)
            .map_err(|error| ConversionError::context(format!("read {}: {error}", regions_path.display()), error))?;
        let regions: Vec<RegionJson> = serde_json::from_str(&regions_text)
            .map_err(|error| ConversionError::InvalidData(format!("{}: {error}", regions_path.display())))?;

        let morph = |name: &str| {
            let tri = tri.as_ref()?;
            tri.morphs.iter().find(|(morph, _)| morph == name).map(|(_, delta)| delta.iter().flatten().copied().collect::<Vec<_>>())
        };
        let (presets, sliders): (&[Preset], &[Slider]) = match (ghoul, female) {
            (true, _) => (&[], &[]),
            (false, true) => (&FEMALE_PRESETS, &FEMALE_SLIDERS),
            (false, false) => (&MALE_PRESETS, &MALE_SLIDERS),
        };
        let mut params = Vec::new();
        let mut columns = Vec::new();
        for &(group, name, key, _) in presets {
            let column = morph(name).ok_or_else(|| ConversionError::Missing(format!("chargen morph {name} ({sex})")))?;
            params.push(Param::Preset { key, group });
            columns.push(column);
        }
        for &(key, below, above) in sliders {
            for (name, negative) in [(below, true), (above, false)] {
                let column = morph(name).ok_or_else(|| ConversionError::Missing(format!("chargen morph {name} ({sex})")))?;
                params.push(Param::Slider { key, negative });
                columns.push(column);
            }
        }
        let frames: Vec<BoneFrame> = skin
            .inv_bind_transforms
            .iter()
            .map(|m| BoneFrame {
                rotation: std::array::from_fn(|row| std::array::from_fn(|col| m[row][col])),
                translation: [m[0][3], m[1][3], m[2][3]],
            })
            .collect();
        let parents = face_bone_parents(&dir.join(if female { "skeleton_female_facebones.nif" } else { "skeleton_facebones.nif" }))?;
        let carried_by = |bone: &str| -> Vec<usize> {
            (0..skin.bone_names.len())
                .filter(|&other| {
                    std::iter::successors(Some(skin.bone_names[other].as_str()), |name| parents.get(*name).map(String::as_str)).any(|name| name == bone)
                })
                .collect()
        };
        let head_nif = nif_core_native::model::NifFile::load(skin_path.clone())
            .map_err(|error| ConversionError::context(format!("load {}", skin_path.display()), error))?;
        let head_parents = head_nif.parent_map();
        let node = |name: &str| {
            let block = head_nif.blocks.iter().find(|block| nif_core_native::operations::access::string_field(block, "Name") == name)?;
            Some(head_nif.world_transform_in(&head_parents, block.block_id))
        };
        // The brow master (Eyebrows - Full) skins no vertex, so BSSkin lists no bind for it: its frame is a bone it
        // carries, seen from the master's node.
        let bone_frame = |name: &str| -> Option<BoneFrame> {
            if let Some(index) = skin.bone_names.iter().position(|bone| bone == name) {
                return Some(frames[index]);
            }
            let &rider = carried_by(name).first()?;
            let (master, child) = (node(name)?, node(&skin.bone_names[rider])?);
            let (m, c, bind) = (&master.rotation, &child.rotation, &frames[rider]);
            let to_master: [[f64; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| m[k][i] * c[k][j]).sum()));
            let offset: [f64; 3] = std::array::from_fn(|i| (0..3).map(|k| m[k][i] * (child.translation[k] - master.translation[k])).sum());
            Some(BoneFrame {
                rotation: std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| to_master[i][k] * f64::from(bind.rotation[k][j])).sum::<f64>() as f32)),
                translation: std::array::from_fn(|i| ((0..3).map(|k| to_master[i][k] * f64::from(bind.translation[k])).sum::<f64>() + offset[i]) as f32),
            })
        };
        for region in &regions {
            for channel in 0..=SCALE {
                for negative in [false, true] {
                    let mut column = vec![0.0f32; positions.len() * 3];
                    for bone in &region.bones_a {
                        let limit = if negative { &bone.minima } else { &bone.maxima };
                        let name = format!("skin_{}", bone.bone);
                        let Some(frame) = bone_frame(&name) else { continue };
                        add_bone_column(&mut column, &skin, &tri_to_skin, &carried_by(&name), &frame, channel, limit);
                    }
                    if column.iter().any(|value| value.abs() > 1e-6) {
                        params.push(Param::Region { id: region.id, channel, negative });
                        columns.push(column);
                    }
                }
            }
        }
        let unscaled = regions
            .iter()
            .filter(|region| ["Nose", "Nostrils", "Mouth"].iter().any(|feature| region.name.starts_with(feature)) || region.name == "Eyes")
            .map(|region| region.id)
            .collect();
        let neck = positions.iter().map(|&vertex| neck_share(vertex)).collect();
        // shortcut: ghoul heads have no chargen tri here, so their mouth insides stay in the fit; give them triangles
        // if a ghoul's mouth comes out wide.
        let triangles: Vec<[usize; 3]> = tri.as_ref().map(|tri| tri.triangle_faces().collect()).unwrap_or_default();
        let hidden = hidden_from_the_front(positions, &triangles);
        let head_to_skin = nearest_vertices(head_vertices, &skin.vertices, "face-bones head")?;
        let share = |root: &str| -> Vec<f32> {
            let bones = carried_by(root);
            head_to_skin
                .iter()
                .map(|&vertex| {
                    let weights = skin.weights[vertex].iter().zip(&skin.bone_indices[vertex]);
                    weights.filter(|(_, bone)| usize::try_from(**bone).is_ok_and(|bone| bones.contains(&bone))).map(|(weight, _)| *weight).sum::<f32>().min(1.0)
                })
                .collect()
        };
        let (nose, mouth) = (share("skin_bone_C_MasterNose"), share("skin_bone_C_MasterMouth"));
        let mouth_corner = share("skin_bone_L_MouthCorner").iter().zip(share("skin_bone_R_MouthCorner")).map(|(left, right)| left + right).collect();
        let emphasis = vec![1.0; positions.len()];
        let neighbours = super::welded_neighbours(positions, &triangles);
        let model = Self::from_columns_weighted(params, columns, tri_to_head, neck, hidden, emphasis, neighbours, Vec::new(), Eyes::default(), head_vertices.len());
        let profile_regions = regions
            .iter()
            .filter_map(|r| {
                let limit = match r.name.as_str() {
                    "Mouth - Bottom" | "Mouth - Full" => 0.14,
                    "Eyes" | "Nostrils" => 0.65,
                    name if name.starts_with("Nose") => 0.65,
                    "Chin" | "Face - Lower" => REGION_LIMIT,
                    name if ["Cheek", "Jaw", "Jowls", "Eyebrows"].iter().any(|part| name.starts_with(part)) => REGION_LIMIT,
                    _ => return None,
                };
                Some((r.id, limit))
            })
            .collect();
        let neck_id = regions.iter().find(|r| r.name == "Neck").map(|r| r.id);
        let neck_fill = model
            .params
            .iter()
            .position(|&param| matches!(param, Param::Region { id, channel: 2, negative: false } if Some(id) == neck_id));
        Ok(Self { nose, mouth, mouth_corner, unscaled, profile_regions, neck_fill, ..model })
    }

    /// Per base head vertex, 0..1: how much of it the mouth corner bones carry.
    pub(super) fn mouth_corner_share(&self) -> &[f32] {
        &self.mouth_corner
    }

    pub(super) fn nose_share(&self) -> &[f32] {
        &self.nose
    }

    pub(super) fn mouth_share(&self) -> &[f32] {
        &self.mouth
    }

    /// Per base head vertex: inside the mouth or behind an eyeball ([`hidden_from_the_front`]). `head_vertices` welds the
    /// seam copies the tri does not carry, so a hidden vertex's visible twin is not taken for a mouth corner.
    pub(super) fn hidden(&self, head_vertices: &[[f32; 3]]) -> Vec<bool> {
        let mut hidden = vec![false; self.head_vertex_count];
        for (&head, _) in self.head_index.iter().zip(&self.hidden).filter(|(_, hidden)| **hidden) {
            hidden[head] = true;
        }
        let key = |vertex: [f32; 3]| vertex.map(|c| (c * 1000.0).round() as i64);
        let welded: std::collections::HashSet<[i64; 3]> = (0..hidden.len()).filter(|&v| hidden[v]).map(|v| key(head_vertices[v])).collect();
        (0..hidden.len()).map(|v| hidden[v] || welded.contains(&key(head_vertices[v]))).collect()
    }

    #[cfg(test)]
    fn from_columns(params: Vec<Param>, columns: Vec<Vec<f32>>, head_index: Vec<usize>, neck: Vec<f32>, hidden: Vec<bool>, head_vertex_count: usize) -> Self {
        let emphasis = vec![1.0; head_index.len()];
        Self::from_columns_weighted(params, columns, head_index, neck, hidden, emphasis, Vec::new(), Vec::new(), Eyes::default(), head_vertex_count)
    }

    #[allow(clippy::too_many_arguments)]
    fn from_columns_weighted(
        params: Vec<Param>,
        columns: Vec<Vec<f32>>,
        head_index: Vec<usize>,
        neck: Vec<f32>,
        hidden: Vec<bool>,
        emphasis: Vec<f32>,
        neighbours: Vec<Vec<usize>>,
        normals: Vec<Option<[f32; 3]>>,
        eyes: Eyes,
        head_vertex_count: usize,
    ) -> Self {
        let n = columns.len();
        let mut model = Self {
            params,
            columns,
            gram: vec![0.0f64; n * n],
            head_index,
            neck,
            hidden,
            emphasis,
            neighbours,
            normals,
            eyes,
            unscaled: Vec::new(),
            profile_regions: Vec::new(),
            neck_fill: None,
            profiles: None,
            head_vertex_count,
            nose: vec![0.0; head_vertex_count],
            mouth: vec![0.0; head_vertex_count],
            mouth_corner: vec![0.0; head_vertex_count],
        };
        for i in 0..n {
            for j in i..n {
                let dot = model.weighted_dot(&model.columns[i], &model.columns[j]);
                model.gram[i * n + j] = dot;
                model.gram[j * n + i] = dot;
            }
        }
        let mut gram = std::mem::take(&mut model.gram);
        model.add_region_curvature(&mut gram, CURVATURE, false);
        model.gram = gram;
        model.add_lid_fold();
        let mean_diagonal = (0..n).map(|i| model.gram[i * n + i]).sum::<f64>() / n.max(1) as f64;
        for i in 0..n {
            model.gram[i * n + i] += RIDGE * mean_diagonal;
        }
        model
    }

    fn weighted_dot(&self, a: &[f32], b: &[f32]) -> f64 {
        let along = |v: &[f32], normal: [f32; 3]| (0..3).map(|axis| f64::from(v[axis]) * f64::from(normal[axis])).sum::<f64>();
        let lid_shape = LID_SHAPE * self.eyes.lids.iter().map(|rows| centred_dot(rows, a, b)).sum::<f64>();
        lid_shape
            + a.chunks_exact(3)
                .zip(b.chunks_exact(3))
                .enumerate()
                .map(|(row, (a, b))| {
                    if self.hidden[row] {
                        return 0.0;
                    }
                    let weight = (1.0 + (NECK_PIN - 1.0) * f64::from(self.neck[row])) * f64::from(self.emphasis[row]);
                    let full = a.iter().zip(b).map(|(a, b)| f64::from(*a) * f64::from(*b)).sum::<f64>();
                    match self.normals.get(row) {
                        Some(&Some(normal)) => weight * (SLIDE * full + (1.0 - SLIDE) * along(a, normal) * along(b, normal)),
                        _ => weight * full,
                    }
                })
                .sum::<f64>()
    }

    /// Weighs each base head vertex's fit error by `head_weights` (1 = plain). Where `head_normals` has one (FNV's race head on FO4's) the
    /// error is measured mostly along it, since the correspondence's points slide along FNV's surface.
    /// `head_eyes`: the eyes on base head vertices, for [`LID_SHAPE`] and [`LID_FOLD`].
    pub(super) fn emphasize(self, head_weights: &[f32], head_normals: &[Option<[f32; 3]>], head_eyes: &Eyes) -> Self {
        let emphasis = self.head_index.iter().map(|&head| head_weights[head]).collect();
        let normals = self.head_index.iter().map(|&head| head_normals[head]).collect();
        let row = |head: usize| self.head_index.iter().position(|&other| other == head);
        let eyes = Eyes {
            lids: head_eyes.lids.iter().map(|lid| (0..self.head_index.len()).filter(|&row| lid.contains(&self.head_index[row])).collect()).collect(),
            folds: head_eyes.folds.iter().filter_map(|&(skin, edge)| Some((row(skin)?, row(edge)?))).collect(),
        };
        let Self {
            params, columns, head_index, neck, hidden, neighbours, unscaled, profile_regions, neck_fill, head_vertex_count, nose, mouth, mouth_corner, ..
        } = self;
        let model = Self::from_columns_weighted(params, columns, head_index, neck, hidden, emphasis, neighbours, normals, eyes, head_vertex_count);
        Self { unscaled, profile_regions, neck_fill, nose, mouth, mouth_corner, ..model }
    }

    /// Regions are bones under skin weights, so at their limits they fold the skin where the weights end. The regions' combined
    /// displacement therefore also pays `strength` times its uniform Laplacian over the visible face. Presets and sliders are free
    /// (authored shapes), as are the landmarks and the chin ([`ChargenModel::emphasize`]) unless `landmarks`.
    fn add_region_curvature(&self, gram: &mut [f64], strength: f64, landmarks: bool) {
        if self.neighbours.is_empty() {
            return;
        }
        let weight: Vec<f64> = (0..self.head_index.len())
            .map(|row| {
                let skipped = self.hidden[row] || (!landmarks && self.emphasis[row] > 1.0) || self.neighbours[row].is_empty();
                if skipped { 0.0 } else { 1.0 - f64::from(self.neck[row]) }
            })
            .collect();
        let regions: Vec<usize> = (0..self.params.len()).filter(|&i| matches!(self.params[i], Param::Region { .. })).collect();
        let curvature: Vec<Vec<f64>> = regions
            .iter()
            .map(|&i| {
                let column = &self.columns[i];
                let mut out = vec![0.0f64; column.len()];
                for (row, near) in self.neighbours.iter().enumerate().filter(|(row, _)| weight[*row] > 0.0) {
                    for axis in 0..3 {
                        let mean = near.iter().map(|&other| f64::from(column[other * 3 + axis])).sum::<f64>() / near.len() as f64;
                        out[row * 3 + axis] = weight[row] * (f64::from(column[row * 3 + axis]) - mean);
                    }
                }
                out
            })
            .collect();
        let n = self.params.len();
        for (a, &i) in regions.iter().enumerate() {
            for (b, &j) in regions.iter().enumerate().skip(a) {
                let dot = strength * curvature[a].iter().zip(&curvature[b]).map(|(x, y)| x * y).sum::<f64>();
                gram[i * n + j] += dot;
                if i != j {
                    gram[j * n + i] += dot;
                }
            }
        }
    }

    /// FO4's upper lid folds under the skin above it, but FNV's lid is smooth: fitted to it, the fold slider and the brow regions drop that
    /// skin to fill the fold. Each vertex of that skin therefore pays `LID_FOLD` times the change of its height over the lid edge below it.
    /// Height alone: held in depth too, the brow follows the lid forward and pushes foreheads through hats.
    fn add_lid_fold(&mut self) {
        if self.eyes.folds.is_empty() {
            return;
        }
        let gaps: Vec<Vec<f64>> = self
            .columns
            .iter()
            .map(|column| {
                let at = |row: usize, axis: usize| f64::from(column[row * 3 + axis]);
                self.eyes.folds.iter().map(|&(skin, edge)| at(skin, 2) - at(edge, 2)).collect()
            })
            .collect();
        let n = self.params.len();
        for i in 0..n {
            for j in i..n {
                let dot = LID_FOLD * gaps[i].iter().zip(&gaps[j]).map(|(a, b)| a * b).sum::<f64>();
                self.gram[i * n + j] += dot;
                if i != j {
                    self.gram[j * n + i] += dot;
                }
            }
        }
    }

    pub(super) fn vertex_count(&self) -> usize {
        self.head_vertex_count
    }

    #[cfg(test)]
    fn fit(&self, offsets: &[[f32; 3]]) -> FittedMorphs {
        self.fit_face(offsets, &[])
    }

    /// Regions may reach `REGION_LIMIT`; `write_fields` brings them back into chargen's -1..1 through FMIN.
    pub(super) fn fit_face(&self, offsets: &[[f32; 3]], source: &[[f32; 3]]) -> FittedMorphs {
        let n = self.params.len();
        // The neck stays where the body's neck seam is.
        let target: Vec<f32> =
            self.head_index.iter().zip(&self.neck).flat_map(|(&head, &neck)| offsets[head].map(|value| value * (1.0 - neck))).collect();
        let rhs: Vec<f64> = self.columns.iter().map(|column| self.weighted_dot(column, &target)).collect();
        let mut upper: Vec<f64> = self
            .params
            .iter()
            .map(|param| match *param {
                Param::Region { id, channel: SCALE, .. } if self.unscaled.contains(&id) => 0.0,
                // Turns are fitted linearised, which drifts from the engine's rotation past the regions' own limits (to 30°).
                Param::Region { channel: 3..6, .. } => 1.0,
                Param::Region { .. } => REGION_LIMIT,
                _ => 1.0,
            })
            .collect();
        let mut weights = self.solve(&rhs, &vec![true; n], &upper);

        // The engine applies every key, but chargen offers one preset per group and a value has one sign.
        let mut active = vec![true; n];
        for i in 0..n {
            for j in 0..n {
                let rival = self.params[i].rival(self.params[j]);
                if i != j && rival && (weights[j] > weights[i] || (weights[j] == weights[i] && j < i)) {
                    active[i] = false;
                }
            }
        }
        weights = self.solve(&rhs, &active, &upper);
        if let Some(profiles) = &self.profiles {
            for (param, limit) in self.params.iter().zip(&mut upper) {
                if let Param::Region { id, channel: SCALE, .. } = param
                    && let Some((_, cap)) = self.profile_regions.iter().find(|(region, _)| id == region)
                {
                    *limit = *cap;
                }
            }
            profiles.refine(self, source, &target, &rhs, &upper, &mut weights);
        }

        let mut fitted = FittedMorphs::default();
        for (param, &weight) in self.params.iter().zip(&weights) {
            if weight < MIN_WEIGHT {
                continue;
            }
            let signed = |negative: bool| if negative { -weight } else { weight } as f32;
            match *param {
                Param::Preset { key, .. } => fitted.morphs.push((key, weight as f32)),
                Param::Slider { key, negative } => fitted.morphs.push((key, signed(negative))),
                Param::Region { id, channel, negative } => {
                    let at = match fitted.regions.iter().position(|(region, _)| *region == id) {
                        Some(at) => at,
                        None => {
                            fitted.regions.push((id, [0.0; 7]));
                            fitted.regions.len() - 1
                        }
                    };
                    fitted.regions[at].1[channel] = signed(negative);
                }
            }
        }
        fitted
    }

    /// Projected coordinate descent on `½xᵀGx - bᵀx`, `0 <= x <= upper`, inactive weights held at 0.
    fn solve(&self, rhs: &[f64], active: &[bool], upper: &[f64]) -> Vec<f64> {
        let n = rhs.len();
        let mut x = vec![0.0f64; n];
        let mut gx = vec![0.0f64; n];
        for _ in 0..SWEEPS {
            let mut moved = 0.0f64;
            for j in (0..n).filter(|&j| active[j]) {
                let diagonal = self.gram[j * n + j];
                if diagonal <= 0.0 {
                    continue;
                }
                let next = (x[j] - (gx[j] - rhs[j]) / diagonal).clamp(0.0, upper[j]);
                let step = next - x[j];
                if step != 0.0 {
                    x[j] = next;
                    for (k, value) in gx.iter_mut().enumerate() {
                        *value += step * self.gram[k * n + j];
                    }
                    moved = moved.max(step.abs());
                }
            }
            if moved < 1e-6 {
                break;
            }
        }
        x
    }
}

/// Child bone name to parent bone name in FO4's face skeleton. It nests the region bones (`skin_bone_C_MasterBot` carries the jaw,
/// cheek, chin and whole mouth bones, `MasterNose` the nose, `Eye` the lids), and the engine moves a region's bone with everything under
/// it: moving only the bone's own vertices makes the fit pin regions at their limits.
fn face_bone_parents(skeleton: &Path) -> Result<std::collections::HashMap<String, String>, ConversionError> {
    use nif_core_native::operations::access::string_field;
    let nif = nif_core_native::model::NifFile::load(skeleton.to_path_buf())
        .map_err(|error| ConversionError::context(format!("load {}", skeleton.display()), error))?;
    Ok(nif
        .parent_map()
        .into_iter()
        .map(|(child, parent)| (string_field(&nif.blocks[child], "Name"), string_field(&nif.blocks[parent], "Name")))
        .filter(|(child, parent)| !child.is_empty() && !parent.is_empty())
        .collect())
}

/// One bone's share of a region column. `bones`: the region's bone and every bone under it, which all ride on its transform.
fn add_bone_column(
    column: &mut [f32],
    skin: &nif_core_native::skinning::SkinData,
    tri_to_skin: &[usize],
    bones: &[usize],
    frame: &BoneFrame,
    channel: usize,
    limit: &TransformJson,
) {
    let r = &frame.rotation;
    // The bone's axes in shape space are the bind rotation's rows.
    let local_delta = |vertex: [f32; 3]| -> [f32; 3] {
        let local: [f32; 3] =
            std::array::from_fn(|axis| r[axis][0] * vertex[0] + r[axis][1] * vertex[1] + r[axis][2] * vertex[2] + frame.translation[axis]);
        match channel {
            0..3 => {
                let mut delta = [0.0; 3];
                delta[channel] = limit.position.array()[channel];
                delta
            }
            3..6 => {
                let axis = channel - 3;
                let angle = TURN * limit.rotation.array()[axis].to_radians();
                let mut unit = [0.0f32; 3];
                unit[axis] = 1.0;
                let turned = [unit[1] * local[2] - unit[2] * local[1], unit[2] * local[0] - unit[0] * local[2], unit[0] * local[1] - unit[1] * local[0]];
                turned.map(|value| angle * value)
            }
            _ => {
                let scale = limit.scale.array();
                std::array::from_fn(|axis| scale[axis] * local[axis])
            }
        }
    };
    for (index, &vertex) in tri_to_skin.iter().enumerate() {
        let weight = skin.weights[vertex]
            .iter()
            .zip(&skin.bone_indices[vertex])
            .filter(|(_, b)| usize::try_from(**b).is_ok_and(|b| bones.contains(&b)))
            .map(|(w, _)| *w)
            .sum::<f32>();
        if weight <= 0.0 {
            continue;
        }
        let local = local_delta(skin.vertices[vertex]);
        for axis in 0..3 {
            column[index * 3 + axis] += weight * (r[0][axis] * local[0] + r[1][axis] * local[1] + r[2][axis] * local[2]);
        }
    }
}

/// For each `from` vertex, the nearest `to` vertex. Seam duplicates share a position, so either is right. The chargen tri sits up to
/// ~0.65 off the head at the lips, so only a vertex past a unit means the files do not belong together.
pub(super) fn nearest_vertices(from: &[[f32; 3]], to: &[[f32; 3]], label: &str) -> Result<Vec<usize>, ConversionError> {
    const TOLERANCE: f32 = 1.0;
    let distance = |a: [f32; 3], b: [f32; 3]| (0..3).map(|axis| (a[axis] - b[axis]).powi(2)).sum::<f32>();
    from.iter()
        .map(|&point| {
            let (index, squared) = to
                .iter()
                .enumerate()
                .map(|(index, &other)| (index, distance(point, other)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .ok_or_else(|| ConversionError::InvalidData(format!("{label} has no vertices")))?;
            if squared > TOLERANCE * TOLERANCE {
                return Err(ConversionError::InvalidData(format!(
                    "chargen tri vertex at {point:?} is {:.3} from the {label}",
                    squared.sqrt()
                )));
            }
            Ok(index)
        })
        .collect()
}

/// MSDK/MSDV and FMRI/FMRS in NPC_ order (`... QNAM MSDK MSDV TETI/TEND MRSV FMRI FMRS FMIN ...`). Regions past
/// ±1 are written divided by an FMIN that restores them.
pub(super) fn write_fields(record: &mut Record, fitted: &FittedMorphs) {
    let sig = |name: &str| SubrecordSig::from_str(name).expect("4-byte signature");
    record.fields.retain(|entry| !matches!(entry.sig.as_str(), "MSDK" | "MSDV" | "FMRI" | "FMRS"));
    let intensity = fitted.regions.iter().flat_map(|(_, slots)| slots).fold(1.0f32, |max, value| max.max(value.abs()));
    let position_before = |record: &Record, later: &[&str]| {
        record.fields.iter().position(|entry| later.contains(&entry.sig.as_str())).unwrap_or(record.fields.len())
    };
    if !fitted.morphs.is_empty() {
        let keys = fitted.morphs.iter().flat_map(|(key, _)| key.to_le_bytes()).collect();
        let values = fitted.morphs.iter().flat_map(|(_, value)| value.to_le_bytes()).collect();
        let at = position_before(record, &["TETI", "TEND", "MRSV", "FMRI", "FMRS", "FMIN"]);
        record.fields.insert(at, FieldEntry { sig: sig("MSDK"), value: FieldValue::Bytes(keys) });
        record.fields.insert(at + 1, FieldEntry { sig: sig("MSDV"), value: FieldValue::Bytes(values) });
    }
    let mut at = position_before(record, &["FMIN"]);
    for (id, slots) in &fitted.regions {
        // FMRS: position xyz, rotation xyz, scale, 8 unknown bytes (0 in every vanilla NPC).
        let mut values = smallvec::SmallVec::new();
        for value in slots {
            values.extend_from_slice(&(value / intensity).to_le_bytes());
        }
        values.extend_from_slice(&[0; 8]);
        record.fields.insert(at, FieldEntry { sig: sig("FMRI"), value: FieldValue::Uint(u64::from(*id)) });
        record.fields.insert(at + 1, FieldEntry { sig: sig("FMRS"), value: FieldValue::Bytes(values) });
        at += 2;
    }
    let fmin = FieldValue::Bytes(smallvec::SmallVec::from_slice(&intensity.to_le_bytes()));
    match record.fields.get_mut(at) {
        Some(entry) if entry.sig.as_str() == "FMIN" => entry.value = fmin,
        _ => record.fields.insert(at, FieldEntry { sig: sig("FMIN"), value: fmin }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(values: &[f32]) -> Vec<f32> {
        values.to_vec()
    }

    fn offsets(model: &ChargenModel, weights: &[f32]) -> Vec<[f32; 3]> {
        let mut flat = vec![0.0f32; model.columns[0].len()];
        for (column, weight) in model.columns.iter().zip(weights) {
            for (out, value) in flat.iter_mut().zip(column) {
                *out += weight * value;
            }
        }
        flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()
    }

    #[test]
    fn fit_recovers_one_preset_per_group_a_signed_slider_and_a_signed_region() {
        let params = vec![
            Param::Preset { key: 10, group: EYES },
            Param::Preset { key: 11, group: EYES },
            Param::Slider { key: 20, negative: true },
            Param::Slider { key: 20, negative: false },
            Param::Region { id: 30, channel: 0, negative: false },
            Param::Region { id: 30, channel: 0, negative: true },
            Param::Region { id: 30, channel: SCALE, negative: false },
        ];
        let columns = vec![
            column(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            column(&[0.8, 0.3, 0.0, 0.0, 0.0, 0.0]),
            column(&[0.0, 0.0, -1.0, 0.0, 0.0, 0.0]),
            column(&[0.0, 0.0, 1.0, 0.2, 0.0, 0.0]),
            column(&[0.0, 0.0, 0.0, 0.0, 2.0, 0.0]),
            column(&[0.0, 0.0, 0.0, 0.0, -1.5, 0.0]),
            column(&[0.0, 0.0, 0.0, 0.0, 0.0, 1.0]),
        ];
        let model = ChargenModel::from_columns(params, columns, vec![0, 1], vec![0.0; 2], vec![false; 2], 2);
        let target = offsets(&model, &[0.0, 0.7, 0.6, 0.0, 0.0, 0.4, 0.5]);
        let fitted = model.fit(&target);
        assert_eq!(fitted.morphs.len(), 2, "{fitted:?}");
        assert_eq!(fitted.morphs[0].0, 11);
        assert!((fitted.morphs[0].1 - 0.7).abs() < 0.02, "{fitted:?}");
        assert_eq!(fitted.morphs[1].0, 20);
        assert!((fitted.morphs[1].1 + 0.6).abs() < 0.02, "{fitted:?}");
        assert_eq!(fitted.regions.len(), 1, "{fitted:?}");
        let (id, slots) = fitted.regions[0];
        assert_eq!(id, 30);
        assert!((slots[0] + 0.4).abs() < 0.02 && slots[1] == 0.0 && (slots[SCALE] - 0.5).abs() < 0.02, "{fitted:?}");
    }

    #[test]
    fn regions_that_fold_the_skin_lose_to_smooth_ones() {
        let params = vec![Param::Region { id: 1, channel: 0, negative: false }, Param::Region { id: 2, channel: 0, negative: false }];
        let columns = || vec![column(&[0.5, 0.0, 0.0, 0.5, 0.0, 0.0, 0.5, 0.0, 0.0]), column(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0])];
        let target = [[0.0; 3], [1.0, 0.0, 0.0], [0.0; 3]];
        let (rows, neck, hidden) = (vec![0, 1, 2], vec![0.0; 3], vec![false; 3]);
        let value = |fitted: &FittedMorphs, id: u32| fitted.regions.iter().find(|r| r.0 == id).map_or(0.0, |r| r.1[0]);

        let flat = ChargenModel::from_columns(params.clone(), columns(), rows.clone(), neck.clone(), hidden.clone(), 3).fit(&target);
        assert!(value(&flat, 2) > 0.95 && value(&flat, 1) < 0.05, "{flat:?}");

        let line = vec![vec![1], vec![0, 2], vec![1]];
        let surface = ChargenModel::from_columns_weighted(params, columns(), rows, neck, hidden, vec![1.0; 3], line, Vec::new(), Eyes::default(), 3).fit(&target);
        assert!(value(&surface, 2) < 0.05 && value(&surface, 1) > 0.5, "{surface:?}");
    }

    #[test]
    fn the_lid_shape_counts_wherever_the_eye_sits() {
        let opening = vec![column(&[0.0, 0.0, 0.5, 0.0, 0.0, -0.5])];
        let target = [[0.0, 0.0, 3.5], [0.0, 0.0, 2.5]];
        let (rows, neck, hidden, unweighted) = (vec![0, 1], vec![0.0; 2], vec![false; 2], vec![0.0; 2]);
        let params = || vec![Param::Preset { key: 1, group: NOSE }];
        let eyes = Eyes { lids: vec![vec![0, 1]], folds: Vec::new() };
        let fitted = ChargenModel::from_columns_weighted(params(), opening, rows, neck, hidden, unweighted, Vec::new(), Vec::new(), eyes, 2).fit(&target);
        assert!(fitted.morphs.first().is_some_and(|&(_, weight)| weight > 0.95), "{fitted:?}");
        let translated = [0.0, 0.0, 3.0, 0.0, 0.0, 3.0];
        assert!(centred_dot(&[0, 1], &translated, &[0.0, 0.0, 0.5, 0.0, 0.0, -0.5]).abs() < 1e-9);
    }

    #[test]
    fn the_skin_above_the_lid_rises_with_it() {
        let params = || vec![Param::Preset { key: 1, group: NOSE }, Param::Preset { key: 2, group: NOSE }];
        let columns = || vec![column(&[0.0, 0.0, 0.5, 0.0, 0.0, 0.0]), column(&[0.0, 0.0, 0.5, 0.0, 0.0, 0.5])];
        let target = [[0.0, 0.0, 0.5], [0.0; 3]];
        let chosen = |eyes: Eyes| {
            let fitted = ChargenModel::from_columns_weighted(params(), columns(), vec![0, 1], vec![0.0; 2], vec![false; 2], vec![1.0; 2], Vec::new(), Vec::new(), eyes, 2)
                .fit(&target);
            fitted.morphs.iter().map(|&(key, _)| key).collect::<Vec<_>>()
        };
        assert_eq!(chosen(Eyes::default()), [1]);
        assert_eq!(chosen(Eyes { lids: Vec::new(), folds: vec![(1, 0)] }), [2]);
    }

    #[test]
    fn the_fit_reads_the_error_along_the_surface() {
        let params = || vec![Param::Preset { key: 1, group: NOSE }];
        let target = [[0.0, 0.0, 1.0]];
        let every_way = ChargenModel::from_columns(params(), vec![column(&[1.0, 0.0, 0.8])], vec![0], vec![0.0], vec![false], 1).fit(&target);
        assert!((every_way.morphs[0].1 - 0.49).abs() < 0.02, "{every_way:?}");
        let along = ChargenModel::from_columns(params(), vec![column(&[1.0, 0.0, 0.8])], vec![0], vec![0.0], vec![false], 1)
            .emphasize(&[1.0], &[Some([0.0, 0.0, 1.0])], &Eyes::default())
            .fit(&target);
        assert!(along.morphs[0].1 > 0.95, "{along:?}");
    }

    #[test]
    fn fields_land_before_fmin_in_npc_order() {
        let interner = conv_legacy_model::sym::StringInterner::default();
        let sig = |name: &str| SubrecordSig::from_str(name).unwrap();
        let form_key = conv_legacy_model::ids::FormKey { plugin: interner.intern("FNV.esm"), local: 0x800 };
        let mut record = Record::new(conv_legacy_model::ids::SigCode::from_str("NPC_").unwrap(), form_key);
        for name in ["QNAM", "TETI", "TEND", "FMIN", "MWGT"] {
            record.fields.push(FieldEntry { sig: sig(name), value: FieldValue::Bytes(smallvec::SmallVec::new()) });
        }
        let fitted = FittedMorphs { morphs: vec![(7, 0.5), (8, -1.0)], regions: vec![(3, [0.25, 0.0, -0.5, 0.0, 0.0, 0.0, 0.125])] };
        write_fields(&mut record, &fitted);
        let order: Vec<&str> = record.fields.iter().map(|entry| entry.sig.as_str()).collect();
        assert_eq!(order, ["QNAM", "MSDK", "MSDV", "TETI", "TEND", "FMRI", "FMRS", "FMIN", "MWGT"]);
        let bytes = |at: usize| match &record.fields[at].value {
            FieldValue::Bytes(bytes) => bytes.to_vec(),
            other => panic!("{other:?}"),
        };
        assert_eq!(bytes(1), [7u32.to_le_bytes(), 8u32.to_le_bytes()].concat());
        assert_eq!(bytes(2), [0.5f32.to_le_bytes(), (-1.0f32).to_le_bytes()].concat());
        let fmrs = bytes(6);
        assert_eq!(fmrs.len(), 36);
        assert_eq!(fmrs[8..12], (-0.5f32).to_le_bytes());
        assert_eq!(fmrs[24..28], 0.125f32.to_le_bytes());
        assert_eq!(bytes(7), 1.0f32.to_le_bytes(), "regions within ±1 keep FMIN 1");
    }

    #[test]
    fn regions_past_one_ride_on_fmin() {
        let interner = conv_legacy_model::sym::StringInterner::default();
        let form_key = conv_legacy_model::ids::FormKey { plugin: interner.intern("FNV.esm"), local: 0x800 };
        let mut record = Record::new(conv_legacy_model::ids::SigCode::from_str("NPC_").unwrap(), form_key);
        record.fields.push(FieldEntry { sig: SubrecordSig::from_str("FMIN").unwrap(), value: FieldValue::Bytes(smallvec::SmallVec::new()) });
        write_fields(&mut record, &FittedMorphs { morphs: vec![], regions: vec![(3, [1.6, 0.0, -0.4, 0.0, 0.0, 0.0, 0.8])] });
        let order: Vec<&str> = record.fields.iter().map(|entry| entry.sig.as_str()).collect();
        assert_eq!(order, ["FMRI", "FMRS", "FMIN"]);
        let FieldValue::Bytes(fmrs) = &record.fields[1].value else { panic!() };
        let float = |at: usize| f32::from_le_bytes(fmrs[at..at + 4].try_into().unwrap());
        assert_eq!((float(0), float(8), float(24)), (1.0, -0.25, 0.5));
        assert_eq!(record.fields[2].value, FieldValue::Bytes(smallvec::SmallVec::from_slice(&1.6f32.to_le_bytes())));

        let model = ChargenModel::from_columns(vec![Param::Region { id: 3, channel: 0, negative: false }], vec![column(&[1.0, 0.0, 0.0])], vec![0], vec![0.0], vec![false], 1);
        let past_one = model.fit(&[[1.8, 0.0, 0.0]]).regions;
        assert!(past_one.len() == 1 && (past_one[0].1[0] - 1.8).abs() < 0.01, "{past_one:?}");
        assert_eq!(model.fit(&[[3.0, 0.0, 0.0]]).regions, vec![(3, [REGION_LIMIT as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])]);
    }

    #[test]
    fn the_neck_holds_still() {
        let params = vec![Param::Preset { key: 1, group: NOSE }, Param::Preset { key: 2, group: EYES }];
        let columns = vec![column(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), column(&[0.9, 0.0, 0.0, 0.0, 0.0, 0.0])];
        let neck = vec![neck_share([0.0, 0.0, 0.0]), neck_share([0.0, 0.0, NECK_TOP - NECK_FADE])];
        assert_eq!(neck, [0.0, 1.0]);
        let model = ChargenModel::from_columns(params, columns, vec![0, 1], neck, vec![false; 2], 2);
        let fitted = model.fit(&[[0.9, 0.0, 0.0], [0.9, 0.0, 0.0]]);
        assert_eq!(fitted.morphs.len(), 1, "{fitted:?}");
        assert_eq!(fitted.morphs[0].0, 2, "{fitted:?}");
        assert!((fitted.morphs[0].1 - 1.0).abs() < 0.02, "{fitted:?}");
    }

    #[test]
    fn the_fitted_forehead_stays_under_a_hat_fitted_to_the_fnv_face() {
        use nif_core_native::model::{NifFile, NifValue};
        let Some(root) = fo4_extracted() else { return };
        let fnv = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted/fnv");
        let hat_path = fnv.join("meshes/armor/headgear/cowboyhat/cowboyhat3.nif");
        if !hat_path.is_file() || !fnv.join("meshes/characters/head/headhuman.tri").is_file() {
            return;
        }
        let hat = NifFile::load(hat_path).unwrap();
        let data = hat.blocks.iter().find(|block| block.type_name == "NiTriShapeData").unwrap();
        let Some(NifValue::Array(raw)) = data.get_field("Vertices") else { panic!("no hat vertices") };
        const MODEL_TO_HEAD: [f32; 3] = [0.0, 0.8818, -120.8437];
        let fit = nif_core_native::tes_shield::legacy_head_fit("fnv", false).unwrap();
        let placed: Vec<[f32; 3]> = raw
            .iter()
            .map(|vertex| {
                let p = nif_core_native::operations::access::vec3(vertex).unwrap().map(|c| c as f32);
                let model = fit.bake(p);
                std::array::from_fn(|axis| model[axis] + MODEL_TO_HEAD[axis])
            })
            .collect();
        let band: Vec<[[f32; 3]; 3]> = nif_core_native::operations::access::triangle_indices(data)
            .unwrap()
            .iter()
            .map(|triangle| triangle.map(|i| placed[i as usize]))
            .collect();
        let centre = [0.0f32, 0.5, 2.0];
        let sub = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] { std::array::from_fn(|i| a[i] - b[i]) };
        let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let through = |head: &[[f32; 3]]| {
            head.iter()
                .filter(|vertex| vertex[2] > 3.0)
                .filter(|&&vertex| {
                    let ray = sub(vertex, centre);
                    let mut crossings: Vec<f32> = band
                        .iter()
                        .filter_map(|&[a, b, c]| {
                            let (e1, e2, s) = (sub(b, a), sub(c, a), sub(centre, a));
                            let p = cross(ray, e2);
                            let inv = 1.0 / dot(e1, p);
                            let (u, q) = (dot(s, p) * inv, cross(s, e1));
                            let w = dot(ray, q) * inv;
                            let t = dot(e2, q) * inv;
                            (inv.is_finite() && u >= 0.0 && w >= 0.0 && u + w <= 1.0 && t > 0.05 && t < 1.0).then_some(t)
                        })
                        .collect();
                    crossings.sort_by(f32::total_cmp);
                    crossings.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
                    !crossings.is_empty() && crossings.len() % 2 == 0
                })
                .count()
        };

        let mesh = super::super::load_fo4_head_mesh(&root.join(CHARACTER_ASSETS).join("basemalehead.nif")).unwrap();
        let neutral = mesh.0.clone();
        let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/phase/resources/face");
        let shipped = super::super::Correspondence::load(&resources.join("fnv_to_fo4_correspondence_male.npz")).unwrap();
        let (model, correspondence, race_head) = super::super::morph_fit_inputs(&root, &[fnv.as_path()], RaceClass::HumanMale, &mesh, &shipped).unwrap();
        let fnv_head = fnv.join("meshes/characters/head/headhuman.nif");
        let frame = super::super::fit_head_frame(
            &shipped.interpolate(&super::super::parse_tri_neutral_vertices(&fnv_head.with_extension("tri")).unwrap()).unwrap(),
            &neutral,
        );
        let fggs = "B03C823E1A61053FFA1E583FE57387BFC06F203C9F5CA9BFEFF1343F22DA9C3F28813D3EEA19453E7E21A9BF64AB71BE9C94BEBF385579BF5446593E\
                    DB1EA6BFCA8786BF60B918BE1C59813FA818B2BEE848243F20EC913D8002EABDC04BCFBEC48182BEDC80D63EA0CA3BBF1A040C3F00E426BBEE361A3F\
                    C0F1893D3E6DAABFA05D913E7110DB3EA072DBBD89AB4A3FF80FA33FF0812B3F7AE3E3BF5308583FC1E068BF6E286CBF0E84603F2006BF3EF07FDE3F\
                    F91BC13F8C8784BF98B2923F64E6CABF96C2843F";
        let mut coefficients: Vec<f32> = (0..fggs.len())
            .step_by(8)
            .map(|at| f32::from_le_bytes(std::array::from_fn(|byte| u8::from_str_radix(&fggs[at + byte * 2..at + byte * 2 + 2], 16).unwrap())))
            .collect();
        assert_eq!(coefficients.len(), 50);
        coefficients.resize(80, 0.0);
        let (deviation, source) = super::super::fo4_morph_face_offsets(&fnv_head, &coefficients, &frame, &correspondence, &mut Default::default()).unwrap();
        let offsets: Vec<[f32; 3]> = deviation.iter().zip(&race_head).map(|(npc, race)| std::array::from_fn(|axis| npc[axis] + race[axis])).collect();
        let shaped = |fitted: &FittedMorphs| -> Vec<[f32; 3]> {
            let moved = displacement(&model, fitted);
            let mut head = neutral.clone();
            for (row, &vertex) in model.head_index.iter().enumerate().rev() {
                head[vertex] = std::array::from_fn(|axis| neutral[vertex][axis] + moved[row * 3 + axis]);
            }
            head
        };

        let fnv_face: Vec<[f32; 3]> = neutral.iter().zip(&offsets).map(|(fo4, offset)| std::array::from_fn(|axis| fo4[axis] + offset[axis])).collect();
        assert_eq!(through(&fnv_face), 0, "the FNV face itself comes through the hat: the hat fit moved");
        assert_eq!(through(&shaped(&model.fit_face(&offsets, &source))), 0, "GSSettlerCM's fitted forehead comes through his hat");

        let regions = [
            (1, [-0.1666, -0.1373, 0.1277], 0.0), (2, [0.1095, 0.2445, 0.2916], 0.0), (3, [0.0745, 0.0227, -0.1153], -0.3184),
            (4, [0.0, 0.0, -0.0796], -0.3010), (5, [0.2066, -0.1883, -0.4123], 0.0325), (6, [0.2178, -0.2044, -0.1881], 0.0),
            (7, [0.4167, -0.3377, -0.3490], 0.0), (8, [0.3005, -0.1982, -0.1259], -0.0280), (9, [0.0475, 0.1720, 0.1597], -0.2567),
            (10, [0.2753, 0.0, -0.2939], -0.1200), (25, [0.0, 1.0, 0.2867], 0.3635), (26, [-0.0426, -0.4563, -0.2500], 0.0),
            (27, [-0.3110, 0.2354, -0.3908], 0.0), (62, [-0.0640, -0.2302, -0.2810], 0.0), (63, [0.0, -0.2536, -0.0916], 0.0),
            (921646266, [0.4938, -0.4403, -0.8191], -0.0648), (921646267, [0.3395, -0.2636, -0.4645], 0.0), (921646268, [0.0, -0.0053, -0.1420], 0.0),
            (921646269, [0.0132, 0.0690, 0.0318], -0.1387), (921646270, [0.0, 0.0, -0.1718], 0.0), (921646271, [0.1230, -0.2966, -0.0542], -0.2827),
            (921646272, [0.0, -0.5237, -0.2957], 0.0), (921646273, [0.0, 0.0177, -0.0750], 0.1594), (921646274, [0.0, -0.0973, 0.1106], 0.0),
            (921646275, [0.0068, -0.1881, -0.0130], -0.1976), (921646276, [-0.0068, 0.0200, -0.0141], -0.0227), (921646277, [-0.0404, -0.0477, -0.4463], 0.0),
            (921646278, [0.0, 0.1579, 0.3017], 0.0487), (921646279, [0.0, -0.1066, 0.1445], 0.0768),
        ];
        let build_1129 = FittedMorphs {
            morphs: vec![(921646210, 0.247), (921646304, 0.1441), (921646250, 0.1299), (921646547, -1.0), (921646548, -0.5776), (921646549, -1.0), (921646200, 0.0301)],
            regions: regions.into_iter().map(|(id, [x, y, z], scale): (u32, [f32; 3], f32)| (id, [x, y, z, 0.0, 0.0, 0.0, scale].map(|v| v * 2.0))).collect(),
        };
        assert!(through(&shaped(&build_1129)) >= 3, "the 11-29 build's forehead no longer shows through the hat: the check went blind");
    }

    #[test]
    fn regions_move_the_bones_under_them_as_the_engine_bakes_vanilla_heads() {
        use nif_core_native::operations::access::{string_field, vertex_positions};
        let Some(root) = fo4_extracted() else { return };
        let Ok(baked) = nif_core_native::model::NifFile::load(root.join("meshes/actors/character/facegendata/facegeom/fallout4.esm/00002f1e.nif")) else { return };
        let truth = baked.blocks.iter().find(|b| string_field(b, "Name") == "FemaleHeadHuman").and_then(vertex_positions).unwrap();
        let neutral = super::super::load_fo4_neutral_vertices(&root.join(CHARACTER_ASSETS).join("basefemalehead.nif")).unwrap();
        let model = ChargenModel::load(&root, RaceClass::HumanFemale, &neutral).unwrap();
        const FMIN: f32 = 2.0;
        let regions: [(u32, [f32; 3], f32); 27] = [
            (100015, [0.0, 0.0, -0.48], 0.0), (100004, [0.0, 0.0, -0.125], 0.0), (100018, [0.0, -0.5, -0.2], -0.125),
            (100025, [0.0, 0.135, -0.5], 0.0), (100005, [0.0, 0.155, -0.51], -0.16), (100014, [0.0, 0.37, -0.24], 0.17),
            (100024, [0.0, -0.5, -0.15], -0.175), (100019, [0.0, -0.095, -0.08], 0.26), (100027, [0.0, 0.03, -0.73], 0.0),
            (100016, [0.41, -0.14, -0.305], 0.04), (100013, [0.0, 0.0, -0.73], 0.0), (100017, [0.0, -0.09, -0.335], 0.28),
            (100026, [0.6, -0.02, -0.14], 0.0), (100012, [0.13, 0.27, -0.08], 0.0), (100023, [0.0, -0.08, 0.255], 0.03),
            (100010, [-0.09, -0.45, 0.275], -0.5), (100001, [0.52, -0.48, 0.0], 0.0), (100022, [0.0, 0.025, 0.075], 0.105),
            (100000, [0.0, -0.84, -0.18], 0.0), (100011, [0.69, 0.44, -0.46], 0.11), (100003, [0.64, -0.055, -0.17], -0.03),
            (10062, [-0.215, 0.21, 0.01], 0.0), (100021, [-0.02, -0.03, 0.26], 0.0), (100009, [-0.01, 0.26, -0.115], -0.445),
            (100002, [0.5, -0.36, 0.015], 0.0), (100020, [0.0, 0.19, -0.14], 0.0), (10063, [0.0, -0.13, -0.04], 0.0),
        ];
        let rotations: [(u32, [f32; 3]); 4] = [(100000, [0.245, 0.0, 0.0]), (100014, [-0.09, 0.0, 0.0]), (100016, [0.0, 0.0, 0.31]), (100021, [0.0, 0.0, -0.14])];
        let piper = |turned: bool| FittedMorphs {
            morphs: vec![(921646551, 0.52), (921646553, -0.46), (921646715, 1.0), (921646385, 1.0), (921646557, 0.96), (921646364, -0.69), (921646552, 0.89)],
            regions: regions
                .iter()
                .map(|&(id, [x, y, z], scale)| {
                    let turn = rotations.iter().find(|r| r.0 == id).filter(|_| turned).map_or([0.0; 3], |r| r.1);
                    (id, [x, y, z, turn[0], turn[1], turn[2], scale].map(|v| v * FMIN))
                })
                .collect(),
        };
        let head = |fitted: &FittedMorphs| {
            let moved = displacement(&model, fitted);
            let mut head = neutral.clone();
            for (row, &vertex) in model.head_index.iter().enumerate().rev() {
                head[vertex] = std::array::from_fn(|axis| neutral[vertex][axis] + moved[row * 3 + axis]);
            }
            head
        };
        let rms = |shape: &[[f32; 3]]| {
            let sum: f32 = shape.iter().zip(&truth).map(|(p, t)| (0..3).map(|a| (p[a] - t[a]).powi(2)).sum::<f32>()).sum();
            (sum / truth.len() as f32).sqrt()
        };
        assert!(rms(&neutral) > 0.35, "Piper's baked head is FO4's base head: wrong file? {:.3}", rms(&neutral));
        let (unturned, turned) = (head(&piper(false)), head(&piper(true)));
        assert!(rms(&turned) < 0.09, "the model is {:.3} off Piper's baked head", rms(&turned));
        for &(id, turn) in &rotations {
            let mut one = piper(false);
            one.regions.iter_mut().find(|region| region.0 == id).unwrap().1[3..6].copy_from_slice(&turn.map(|value| value * FMIN));
            let one = head(&one);
            let moved: Vec<usize> = (0..one.len()).filter(|&v| (0..3).any(|a| (one[v][a] - unturned[v][a]).abs() > 0.01)).collect();
            let near = |shape: &[[f32; 3]]| moved.iter().map(|&v| (0..3).map(|a| (shape[v][a] - truth[v][a]).powi(2)).sum::<f32>()).sum::<f32>();
            assert!(!moved.is_empty() && near(&one) < near(&unturned), "region {id}'s turn moves Piper's head away from the bake");
        }
    }

    /// Offline preview of one NPC's face-morph fit, written as `{positions, triangles, uvs}` JSON per stage in FO4 head space.
    /// `FACE_PREVIEW_FGGS` is the NPC's FGGS plus its race's as 50 little-endian f32s in hex; `FACE_PREVIEW_SEX=male` for men.
    /// Run: `cargo test -p conversion_native --lib face_preview_dump -- --ignored`.
    #[test]
    #[ignore]
    fn face_preview_dump() {
        use nif_core_native::model::{NifFile, NifValue};
        use nif_core_native::operations::access::{array, field, field_num};
        let root = fo4_extracted().expect("FO4 extracted");
        let fnv = std::env::var_os("FONV_EXTRACTED_DIR").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted/fnv"), Into::into);
        let out = std::path::PathBuf::from(std::env::var("FACE_PREVIEW_OUT").expect("FACE_PREVIEW_OUT"));
        std::fs::create_dir_all(&out).unwrap();
        let female = std::env::var("FACE_PREVIEW_SEX").map_or(true, |sex| sex == "female");
        let (race, head_name, sex) =
            if female { (RaceClass::HumanFemale, "basefemalehead.nif", "female") } else { (RaceClass::HumanMale, "basemalehead.nif", "male") };
        let hex = std::env::var("FACE_PREVIEW_FGGS").expect("FACE_PREVIEW_FGGS");
        let mut coefficients: Vec<f32> = (0..hex.len())
            .step_by(8)
            .map(|at| f32::from_le_bytes(std::array::from_fn(|byte| u8::from_str_radix(&hex[at + byte * 2..at + byte * 2 + 2], 16).unwrap())))
            .collect();
        coefficients.resize(80, 0.0);

        let head_path = root.join(CHARACTER_ASSETS).join(head_name);
        let mesh = super::super::load_fo4_head_mesh(&head_path).unwrap();
        let neutral = mesh.0.clone();
        let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/phase/resources/face");
        let shipped = super::super::Correspondence::load(&resources.join(format!("fnv_to_fo4_correspondence_{sex}.npz"))).unwrap();
        let (model, correspondence, race_head) = super::super::morph_fit_inputs(&root, &[fnv.as_path()], race, &mesh, &shipped).unwrap();
        let fnv_head = super::super::find_source_head_nif(&[fnv.as_path()], race, super::super::SourceHeadProfile::Standard).unwrap();
        let fnv_neutral = super::super::parse_tri_neutral_vertices(&fnv_head.with_extension("tri")).unwrap();
        let fnv_triangles = super::super::parse_tri_triangles(&fnv_head.with_extension("tri")).unwrap();
        let frame = super::super::fit_head_frame(&shipped.interpolate(&fnv_neutral).unwrap(), &neutral);
        let (deviation, source) = super::super::fo4_morph_face_offsets(&fnv_head, &coefficients, &frame, &correspondence, &mut Default::default()).unwrap();
        let offsets: Vec<[f32; 3]> = deviation.iter().zip(&race_head).map(|(npc, race)| std::array::from_fn(|axis| npc[axis] + race[axis])).collect();
        let fitted = model.fit_face(&offsets, &source);
        eprintln!("fitted {fitted:?}");

        let (count, verts, basis) = super::super::parse_egm_basis(&fnv_head.with_extension("egm")).unwrap();
        let fnv_face = super::super::reconstruct_fnv_face_from_basis(&fnv_neutral[..verts], count, verts, &basis, &coefficients).unwrap();
        let framed = |points: &[[f32; 3]]| points.iter().map(|&p| super::super::apply_head_frame(&frame, p)).collect::<Vec<_>>();

        let uv = |value: &NifValue| Some([field_num(value, "u")? as f32, field_num(value, "v")? as f32]);
        let fo4_nif = NifFile::load(head_path.clone()).unwrap();
        let fo4_uvs: Vec<[f32; 2]> = fo4_nif
            .blocks
            .iter()
            .find_map(|block| match block.get_field("Vertex Data") {
                Some(NifValue::Array(data)) => Some(data.iter().map(|entry| field(entry, "UV").and_then(uv).unwrap_or([0.0; 2])).collect()),
                _ => None,
            })
            .unwrap();
        let fnv_nif = NifFile::load(fnv_head.clone()).unwrap();
        let fnv_uvs: Vec<[f32; 2]> = fnv_nif
            .blocks
            .iter()
            .find_map(|block| {
                let sets = array(block.get_field("UV Sets"));
                let first = sets.first()?;
                let set = if matches!(first, NifValue::Array(_)) { array(Some(first)) } else { sets };
                Some(set.iter().map(|entry| uv(entry).unwrap_or([0.0; 2])).collect())
            })
            .unwrap();
        eprintln!("fnv tri verts {} (egm {verts}), nif uvs {}", fnv_neutral.len(), fnv_uvs.len());

        let head_to_row: Vec<usize> = neutral
            .iter()
            .map(|&vertex| {
                (0..model.head_index.len())
                    .min_by(|&a, &b| {
                        let d = |row: usize| (0..3).map(|k| (neutral[model.head_index[row]][k] - vertex[k]).powi(2)).sum::<f32>();
                        d(a).total_cmp(&d(b))
                    })
                    .unwrap()
            })
            .collect();
        let shaped = |values: &FittedMorphs| -> Vec<[f32; 3]> {
            let moved = displacement(&model, values);
            neutral.iter().zip(&head_to_row).map(|(n, &row)| std::array::from_fn(|k| n[k] + moved[row * 3 + k])).collect()
        };
        let plus = |offsets: &[[f32; 3]]| neutral.iter().zip(offsets).map(|(n, o)| std::array::from_fn(|k| n[k] + o[k])).collect::<Vec<[f32; 3]>>();

        let write = |name: &str, positions: &[[f32; 3]], triangles: &[[usize; 3]], uvs: &[[f32; 2]]| {
            let json = serde_json::json!({ "positions": positions, "triangles": triangles, "uvs": uvs });
            std::fs::write(out.join(format!("{name}.json")), json.to_string()).unwrap();
        };
        let fnv_uvs = &fnv_uvs[..fnv_uvs.len().min(verts)];
        write("fnv_face", &framed(&fnv_face), &fnv_triangles, fnv_uvs);
        write("fnv_race", &framed(&fnv_neutral[..verts]), &fnv_triangles, fnv_uvs);
        write("fo4_neutral", &neutral, &mesh.1, &fo4_uvs);
        write("fo4_race", &plus(&race_head), &mesh.1, &fo4_uvs);
        write("target", &plus(&offsets), &mesh.1, &fo4_uvs);
        write("fitted", &shaped(&fitted), &mesh.1, &fo4_uvs);
        std::fs::write(out.join("fitted.txt"), format!("{fitted:?}")).unwrap();
        std::fs::write(out.join("hidden.json"), serde_json::json!(model.hidden(&neutral)).to_string()).unwrap();

        // `FACE_PREVIEW_BEARD` (a Meshes-relative NIF) also writes that beard on each head it is placed on.
        let Ok(beard) = std::env::var("FACE_PREVIEW_BEARD") else { return };
        let profile = if beard.ends_with("old.nif") { super::super::SourceHeadProfile::Old } else { super::super::SourceHeadProfile::Standard };
        let mut nif = NifFile::load(fnv.join("meshes").join(&beard)).unwrap();
        nif_core_native::convert_file::prepare_legacy_face_part_for_fo4(&mut nif);
        let shape = nif.blocks.iter().position(|block| matches!(block.get_field("Vertex Data"), Some(NifValue::Array(_)))).unwrap();
        nif_core_native::processors::bake_shape_hierarchy_transform(&mut nif, shape).unwrap();
        let block = &nif.blocks[shape];
        let raw = nif_core_native::operations::access::vertex_positions(block).unwrap();
        let beard_triangles = nif_core_native::operations::access::triangle_indices(block).unwrap();
        let beard_triangles: Vec<[usize; 3]> = beard_triangles.iter().map(|t| t.map(|v| v as usize)).collect();
        let beard_uvs: Vec<[f32; 2]> = match block.get_field("Vertex Data") {
            Some(NifValue::Array(data)) => data.iter().map(|entry| field(entry, "UV").and_then(uv).unwrap_or([0.0; 2])).collect(),
            _ => Vec::new(),
        };
        let source_head = super::super::find_source_head_nif(&[fnv.as_path()], race, profile).unwrap().with_extension("tri");
        let source_neutral = super::super::parse_tri_neutral_vertices(&source_head).unwrap();
        let source_frame = super::super::fit_head_frame(&shipped.interpolate(&source_neutral).unwrap(), &neutral);
        let on_source: Vec<[f32; 3]> = raw.iter().map(|&p| super::super::apply_head_frame(&source_frame, p)).collect();
        let face = super::super::morph_face_fit(&[fnv.as_path()], &root, &Default::default(), race, profile, &source_frame, &model, &race_head).unwrap();
        let placed = face.place_shell(&(on_source.clone(), beard_triangles.clone()));
        let head = |points: &[[f32; 3]]| super::super::HeadSurface::new(points, mesh.1.iter().copied());
        let moved = shaped(&fitted);
        let (base, morphed) = (head(&neutral), head(&moved));
        let carried: Vec<[f32; 3]> = placed
            .iter()
            .map(|&p| {
                let mut near: Vec<(f32, usize)> = neutral.iter().enumerate().map(|(i, n)| ((0..3).map(|k| (n[k] - p[k]).powi(2)).sum::<f32>().sqrt().max(1e-4), i)).collect();
                near.sort_by(|a, b| a.0.total_cmp(&b.0));
                let total: f32 = near[..4].iter().map(|n| 1.0 / n.0).sum();
                std::array::from_fn(|k| p[k] + near[..4].iter().map(|&(d, i)| (moved[i][k] - neutral[i][k]) / d).sum::<f32>() / total)
            })
            .collect();
        let young = super::super::parse_tri_neutral_vertices(&fnv_head.with_extension("tri")).unwrap();
        let young = super::super::HeadSurface::new(&young, fnv_triangles.iter().copied());
        let old = super::super::HeadSurface::new(&source_neutral, super::super::parse_tri_triangles(&source_head).unwrap().into_iter());
        let gaps = |label: &str, gaps: Vec<f32>| {
            let mut sorted = gaps.clone();
            sorted.sort_by(f32::total_cmp);
            let at = |q: usize| sorted[(sorted.len() - 1) * q / 100];
            eprintln!("{label}: {} of {} inside; p5 {:.3} p25 {:.3} median {:.3} p75 {:.3} p95 {:.3}", gaps.iter().filter(|gap| **gap < 0.0).count(), gaps.len(), at(5), at(25), at(50), at(75), at(95));
        };
        gaps("beard over the young source head", raw.iter().map(|&p| young.standoff(p).0).collect());
        gaps("beard over the profile's source head", raw.iter().map(|&p| old.standoff(p).0).collect());
        gaps("placed over FO4's base head", placed.iter().map(|&p| base.standoff(p).0).collect());
        gaps("carried over the fitted head", carried.iter().map(|&p| morphed.standoff(p).0).collect());
        write("beard_source", &on_source, &beard_triangles, &beard_uvs);
        write("beard_placed", &placed, &beard_triangles, &beard_uvs);
        write("beard_fitted", &carried, &beard_triangles, &beard_uvs);
        write("source_head", &source_neutral.iter().map(|&p| super::super::apply_head_frame(&source_frame, p)).collect::<Vec<_>>(), &super::super::parse_tri_triangles(&source_head).unwrap(), &[]);
    }

    /// Writes `nif_core`'s head-gear envelope (`skin_retarget/head_envelope.json`): per FO4 base head vertex, how far out along its
    /// normal the converted HumanRace NPCs' heads reach, at the 99th percentile (`firm`) and the 75th (`soft`).
    /// `HEAD_ENVELOPE_NPCS`: `;`-separated JSON arrays of `{race, female, traits, keys, values, regions: [[id, 7 FMRS slots]], intensity}`,
    /// one per NPC_ record (`modkit esp query --type NPC_`). Run: `cargo test -p conversion_native --lib head_envelope_dump -- --ignored`.
    #[test]
    #[ignore]
    fn head_envelope_dump() {
        #[derive(serde::Deserialize)]
        struct Npc {
            race: String,
            female: bool,
            traits: bool,
            keys: Vec<u32>,
            values: Vec<f32>,
            regions: Vec<Vec<f64>>,
            intensity: f32,
        }
        let root = fo4_extracted().expect("FO4 extracted");
        let paths = std::env::var("HEAD_ENVELOPE_NPCS").expect("HEAD_ENVELOPE_NPCS");
        let npcs: Vec<Npc> = paths.split(';').flat_map(|path| serde_json::from_slice::<Vec<Npc>>(&std::fs::read(path).unwrap()).unwrap()).collect();
        let mut sexes = serde_json::Map::new();
        for (race, head_name, presets) in [(RaceClass::HumanMale, "basemalehead.nif", &MALE_PRESETS), (RaceClass::HumanFemale, "basefemalehead.nif", &FEMALE_PRESETS)] {
            let (neutral, triangles) = super::super::load_fo4_head_mesh(&root.join(CHARACTER_ASSETS).join(head_name)).unwrap();
            let model = ChargenModel::load(&root, race, &neutral).unwrap();
            // Seam copies share one area-weighted normal; the winding is turned outward over the whole shell.
            let key = |p: [f32; 3]| p.map(|c| (c * 1000.0).round() as i64);
            let mut summed: std::collections::HashMap<[i64; 3], [f64; 3]> = std::collections::HashMap::new();
            let (centroid, mut volume) = (neutral.iter().fold([0.0f64; 3], |acc, p| std::array::from_fn(|k| acc[k] + f64::from(p[k]) / neutral.len() as f64)), 0.0);
            for t in &triangles {
                let [a, b, c] = t.map(|v| neutral[v].map(f64::from));
                let (u, w) = (std::array::from_fn::<f64, 3, _>(|k| b[k] - a[k]), std::array::from_fn::<f64, 3, _>(|k| c[k] - a[k]));
                let n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
                volume += (0..3).map(|k| (a[k] - centroid[k]) * n[k]).sum::<f64>();
                for &v in t {
                    let sum = summed.entry(key(neutral[v])).or_default();
                    *sum = std::array::from_fn(|k| sum[k] + n[k]);
                }
            }
            let normals: Vec<[f32; 3]> = neutral
                .iter()
                .map(|&p| {
                    let n = summed.get(&key(p)).copied().unwrap_or_default();
                    let len = (0..3).map(|k| n[k] * n[k]).sum::<f64>().sqrt().max(1e-12) * volume.signum();
                    n.map(|c| (c / len) as f32)
                })
                .collect();
            let head_to_row: Vec<usize> = neutral
                .iter()
                .map(|&vertex| {
                    let d = |row: usize| (0..3).map(|k| (neutral[model.head_index[row]][k] - vertex[k]).powi(2)).sum::<f32>();
                    (0..model.head_index.len()).min_by(|&a, &b| d(a).total_cmp(&d(b))).unwrap()
                })
                .collect();
            let mut offsets: Vec<Vec<f32>> = vec![Vec::new(); neutral.len()];
            for npc in npcs.iter().filter(|npc| npc.race == "Fallout4.esm:013746" && !npc.traits && npc.female == race.is_female()) {
                let morphs = npc.keys.iter().zip(&npc.values).map(|(&key, &value)| (presets.iter().find(|p| p.3 == key).map_or(key, |p| p.2), value)).collect();
                let regions = npc.regions.iter().filter_map(|r| Some((*r.first()? as u32, std::array::from_fn(|k| r.get(k + 1).copied().unwrap_or(0.0) as f32 * npc.intensity)))).collect();
                let moved = displacement(&model, &FittedMorphs { morphs, regions });
                for (v, &row) in head_to_row.iter().enumerate() {
                    offsets[v].push((0..3).map(|k| moved[row * 3 + k] * normals[v][k]).sum());
                }
            }
            offsets.iter_mut().for_each(|o| o.sort_by(f32::total_cmp));
            let quantile = |q: f32| -> Vec<f64> { offsets.iter().map(|o| (f64::from(o[((o.len() - 1) as f32 * q).round() as usize]) * 1000.0).round() / 1000.0).collect() };
            let (firm, soft) = (quantile(0.99), quantile(0.75));
            let stats = |v: &[f64]| (v.iter().copied().fold(f64::MIN, f64::max), v.iter().sum::<f64>() / v.len() as f64);
            eprintln!("{race:?}: {} heads, firm max/mean {:?}, soft {:?}", offsets[0].len(), stats(&firm), stats(&soft));
            let sex = if race.is_female() { "female" } else { "male" };
            sexes.insert(sex.into(), serde_json::json!({ "vertices": neutral.len(), "heads": offsets[0].len(), "firm": firm, "soft": soft }));
        }
        let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../creation-lib-rs/crates/nif_core/src/skin_retarget/head_envelope.json");
        std::fs::write(out, serde_json::to_string(&sexes).unwrap() + "\n").unwrap();
    }

    pub(super) fn fo4_extracted() -> Option<std::path::PathBuf> {
        let root = std::env::var_os("FO4_EXTRACTED_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted/fo4"));
        root.join(CHARACTER_ASSETS).join("basemaleheadchargen.tri").is_file().then_some(root)
    }

    pub(super) fn displacement(model: &ChargenModel, fitted: &FittedMorphs) -> Vec<f32> {
        let mut fit = vec![0.0f32; model.head_index.len() * 3];
        for (param, column) in model.params.iter().zip(&model.columns) {
            let weight = match *param {
                Param::Preset { key, .. } => fitted.morphs.iter().find(|m| m.0 == key).map_or(0.0, |m| m.1),
                Param::Slider { key, negative } => fitted.morphs.iter().find(|m| m.0 == key).map_or(0.0, |m| if negative { -m.1 } else { m.1 }),
                Param::Region { id, channel, negative } => {
                    fitted.regions.iter().find(|r| r.0 == id).map_or(0.0, |r| if negative { -r.1[channel] } else { r.1[channel] })
                }
            }
            .max(0.0);
            for (out, value) in fit.iter_mut().zip(column) {
                *out += weight * value;
            }
        }
        fit
    }
}
