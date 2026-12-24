//! The canonical asset evidence of the vanilla FNV Gecko: body, skeleton, the 87-node bone table and
//! the five KF clip contracts. The creature corpus preflight reads it.

use conv_rigs::BoneDecl;

const SOURCE_SKELETON: &str = "creatures\\NVGecko\\skeleton.nif";
const SOURCE_BODY: &str = "creatures\\NVGecko\\NVGecko.NIF";

const SOURCE_BONES: [(&str, Option<usize>); 87] = [
    ("Bip01", None),
    ("Bip01 NonAccum", Some(0)),
    ("Bip01 Pelvis", Some(1)),
    ("Bip01 Spine1", Some(2)),
    ("Bip01 Spine2", Some(3)),
    ("Bip01 Spine3", Some(4)),
    ("Bip01 Spine4", Some(5)),
    ("Bip01 Neck1", Some(6)),
    ("Bip01 Neck2", Some(7)),
    ("Bip01 Head", Some(8)),
    ("Bip01 Jaw", Some(9)),
    ("Bip01 Tongue", Some(10)),
    ("Bip01 Tongue1", Some(11)),
    ("Bip01 Tongue2", Some(12)),
    ("Bip01 Tongue3", Some(13)),
    ("Bip01 Tongue4", Some(14)),
    ("Bip01 Tongue5", Some(15)),
    ("Bip01 Tongue6", Some(16)),
    ("Bip01 Tongue7", Some(17)),
    ("Bip01 Gullet", Some(10)),
    ("Bip01 R Fin11", Some(9)),
    ("Bip01 R Fin12", Some(20)),
    ("Bip01 L Fin01", Some(9)),
    ("Bip01 L Fin02", Some(22)),
    ("Bip01 R Fin01", Some(9)),
    ("Bip01 R Fin02", Some(24)),
    ("Bip01 L Fin11", Some(9)),
    ("Bip01 L Fin12", Some(26)),
    ("Bip01 R Fin21", Some(9)),
    ("Bip01 R Fin22", Some(28)),
    ("Bip01 L Fin21", Some(9)),
    ("Bip01 L Fin22", Some(30)),
    ("Bip01 L Eye", Some(9)),
    ("Bip01 R Eye", Some(9)),
    ("ProjectileNode_Fire", Some(9)),
    ("Bip01 L Clavicle", Some(6)),
    ("Bip01 L UpperArm", Some(35)),
    ("Bip01 L Forearm", Some(36)),
    ("Bip01 L Hand", Some(37)),
    ("Bip01 L Thumb1", Some(38)),
    ("Bip01 L Thumb2", Some(39)),
    ("Bip01 L Finger41", Some(38)),
    ("Bip01 L Finger42", Some(41)),
    ("Bip01 L Finger31", Some(38)),
    ("Bip01 L Finger32", Some(43)),
    ("Bip01 L Finger21", Some(38)),
    ("Bip01 L Finger22", Some(45)),
    ("Bip01 L Finger11", Some(38)),
    ("Bip01 L Finger12", Some(47)),
    ("Bip01 R Clavicle", Some(6)),
    ("Bip01 R UpperArm", Some(49)),
    ("Bip01 R Forearm", Some(50)),
    ("Bip01 R Hand", Some(51)),
    ("Bip01 R Thumb1", Some(52)),
    ("Bip01 R Thumb2", Some(53)),
    ("Bip01 R Finger41", Some(52)),
    ("Bip01 R Finger42", Some(55)),
    ("Bip01 R Finger31", Some(52)),
    ("Bip01 R Finger32", Some(57)),
    ("Bip01 R Finger21", Some(52)),
    ("Bip01 R Finger22", Some(59)),
    ("Bip01 R Finger11", Some(52)),
    ("Bip01 R Finger12", Some(61)),
    ("Weapon", Some(52)),
    ("Bip01 L Thigh", Some(2)),
    ("Bip01 L Calf", Some(64)),
    ("Bip01 L Foot", Some(65)),
    ("Bip01 L Toe11", Some(66)),
    ("Bip01 L Toe12", Some(67)),
    ("Bip01 L Toe21", Some(66)),
    ("Bip01 L Toe22", Some(69)),
    ("Bip01 L Toe31", Some(66)),
    ("Bip01 L Toe32", Some(71)),
    ("Bip01 Tail1", Some(2)),
    ("Bip01 Tail2", Some(73)),
    ("Bip01 Tail3", Some(74)),
    ("Bip01 Tail4", Some(75)),
    ("Bip01 Tail5", Some(76)),
    ("Bip01 R Thigh", Some(2)),
    ("Bip01 R Calf", Some(78)),
    ("Bip01 R Foot", Some(79)),
    ("Bip01 R Toe11", Some(80)),
    ("Bip01 R Toe12", Some(81)),
    ("Bip01 R Toe21", Some(80)),
    ("Bip01 R Toe22", Some(83)),
    ("Bip01 R Toe31", Some(80)),
    ("Bip01 R Toe32", Some(85)),
];

const ATTACK_TEXT_KEYS: [(u32, &str); 12] = [
    (0x0000_0000, "start"),
    (0x3D08_8900, "Enum: Left"),
    (0x3E08_8880, "Enum: Auxiliary2"),
    (0x3E2A_AAC0, "Enum: Auxiliary6"),
    (0x3F2A_AAB0, "Enum: Auxiliary5"),
    (0x3F44_4450, "Enum: Left"),
    (0x3F4C_CCD0, "Enum: Right"),
    (0x3F5D_DDE0, "Enum: Attack"),
    (0x3F6E_EEF0, "Hit"),
    (0x3FA2_2228, "Enum: Right"),
    (0x3FBB_BBC0, "Enum: Left"),
    (0x3FD9_9998, "end"),
];
const FORWARD_TEXT_KEYS: [(u32, &str); 7] = [
    (0x0000_0000, "start"),
    (0x3727_C5AC, "Enum: Auxiliary1"),
    (0x3D4C_CCCD, "Sound: NPCGeckoSwim"),
    (0x3D4C_D749, "Sound: NPCGeckoSwimSurface"),
    (0x3F77_7778, "Sound: NPCGeckoSwim"),
    (0x3F77_7820, "Sound: NPCGeckoSwimSurface"),
    (0x3FCC_CCCD, "end"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct LegacyGeckoTextKeyEvidence {
    pub time: f32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LegacyGeckoClipEvidence {
    pub source_path: String,
    pub sequence_name: String,
    pub controlled_nodes: Vec<String>,
    pub cycle_loop: bool,
    pub frequency: f32,
    pub start_time: f32,
    pub stop_time: f32,
    pub accumulation_root: String,
    pub text_keys: Vec<LegacyGeckoTextKeyEvidence>,
    pub extracted_planar_reference_frames: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LegacyGeckoAssetEvidence {
    pub body_nif: String,
    pub skeleton_nif: String,
    pub skeleton_bones: Vec<BoneDecl>,
    pub clips: Vec<LegacyGeckoClipEvidence>,
}

pub fn canonical_gecko_asset_evidence() -> LegacyGeckoAssetEvidence {
    LegacyGeckoAssetEvidence {
        body_nif: SOURCE_BODY.to_string(),
        skeleton_nif: SOURCE_SKELETON.to_string(),
        skeleton_bones: source_bones(),
        clips: clip_specs()
            .into_iter()
            .map(|spec| LegacyGeckoClipEvidence {
                source_path: spec.path.to_string(),
                sequence_name: spec.sequence.to_string(),
                controlled_nodes: source_track_nodes(spec.include_root, spec.include_weapon),
                cycle_loop: spec.cycle_loop,
                frequency: 1.0,
                start_time: 0.0,
                stop_time: f32::from_bits(spec.stop_time_bits),
                accumulation_root: "Bip01".to_string(),
                text_keys: spec
                    .text_keys
                    .iter()
                    .map(|(time_bits, text)| LegacyGeckoTextKeyEvidence {
                        time: f32::from_bits(*time_bits),
                        text: (*text).to_string(),
                    })
                    .collect(),
                extracted_planar_reference_frames: usize::from(spec.animation_driven),
            })
            .collect(),
    }
}

#[derive(Clone, Copy)]
struct ClipSpec {
    path: &'static str,
    sequence: &'static str,
    include_root: bool,
    include_weapon: bool,
    cycle_loop: bool,
    animation_driven: bool,
    stop_time_bits: u32,
    text_keys: &'static [(u32, &'static str)],
}

fn clip_specs() -> [ClipSpec; 5] {
    [
        ClipSpec {
            path: "creatures\\NVGecko\\mtidle.kf",
            sequence: "Idle",
            include_root: false,
            include_weapon: false,
            cycle_loop: true,
            animation_driven: false,
            stop_time_bits: 0x4155_5556,
            text_keys: &[(0x0000_0000, "start"), (0x4155_5556, "end")],
        },
        ClipSpec {
            path: "creatures\\NVGecko\\swimmtforward.kf",
            sequence: "Forward",
            include_root: true,
            include_weapon: false,
            cycle_loop: true,
            animation_driven: true,
            stop_time_bits: 0x3FCC_CCCD,
            text_keys: &FORWARD_TEXT_KEYS,
        },
        ClipSpec {
            path: "creatures\\NVGecko\\mtturnleft.kf",
            sequence: "TurnLeft",
            include_root: false,
            include_weapon: false,
            cycle_loop: true,
            animation_driven: false,
            stop_time_bits: 0x3F4C_CCCD,
            text_keys: &[(0x0000_0000, "start"), (0x3F4C_CCCD, "end")],
        },
        ClipSpec {
            path: "creatures\\NVGecko\\mtturnright.kf",
            sequence: "TurnRight",
            include_root: true,
            include_weapon: false,
            cycle_loop: true,
            animation_driven: false,
            stop_time_bits: 0x3F4C_CCC8,
            text_keys: &[(0x0000_0000, "start"), (0x3F4C_CCC8, "end")],
        },
        ClipSpec {
            path: "creatures\\NVGecko\\h2hattackforwardpower.kf",
            sequence: "AttackForwardPower",
            include_root: true,
            include_weapon: true,
            cycle_loop: false,
            animation_driven: true,
            stop_time_bits: 0x3FD9_9998,
            text_keys: &ATTACK_TEXT_KEYS,
        },
    ]
}

fn source_bones() -> Vec<BoneDecl> {
    SOURCE_BONES
        .iter()
        .map(|(name, parent_index)| BoneDecl {
            name: (*name).to_string(),
            parent_index: *parent_index,
        })
        .collect()
}

fn source_track_map(bones: &[BoneDecl], include_root: bool, include_weapon: bool) -> Vec<usize> {
    let mut indices = Vec::with_capacity(bones.len());
    if include_root {
        indices.push(0);
    }
    for (index, bone) in bones.iter().enumerate().skip(2) {
        if bone.name == "ProjectileNode_Fire" || (!include_weapon && bone.name == "Weapon") {
            continue;
        }
        indices.push(index);
    }
    indices.push(1);
    indices
}

fn source_track_nodes(include_root: bool, include_weapon: bool) -> Vec<String> {
    let bones = source_bones();
    source_track_map(&bones, include_root, include_weapon)
        .into_iter()
        .map(|index| bones[index].name.clone())
        .collect()
}
