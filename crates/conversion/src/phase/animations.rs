// FNV/FO3 creature KF helpers and the weapon animation phases. The clip core and the FNV creature KF staging live in
// conv_anims; legacy_weapons emits the record-driven weapon profiles.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use nif_core_native::model::{NifFile, NifValue};

#[cfg(test)]
use crate::source_rig::{ClipBinding, ClipDecl};

pub use conv_anims::*;

pub(crate) mod human_idles;
pub(crate) mod skyrim_idles;
pub(crate) mod knvse_clips;
pub(crate) mod legacy_weapons;
pub(crate) mod oblivion_weapons;
pub(crate) mod tes_weapons;
pub use legacy_weapons::stage_weapon_actor_assets;
pub use weapon_parts::stage_model_parts;
pub(crate) mod weapon_actor_graph;
mod weapon_reload_loop;
pub mod weapon_parts;
pub(crate) mod weapon_retarget;
pub mod legacy_pipboy_arm;
pub(crate) mod skyrim_rider;
pub(crate) mod skyrim_weapons;
pub(crate) mod starfield_rover;
pub(crate) mod starfield_weapons;
pub(crate) mod starfield_weapons_phase;

pub(crate) fn load_ordered_source_skeleton_names(
    path: &Path,
) -> Result<Vec<String>, FnvKfConversionError> {
    let bytes = source_vfs::read(path).map_err(|source| FnvKfConversionError::ReadSourceSkeleton {
        path: path.to_path_buf(),
        source,
    })?;
    let nif = NifFile::from_bytes(&bytes, None).map_err(|source| {
        FnvKfConversionError::ParseSourceSkeleton {
            path: path.to_path_buf(),
            message: source.to_string(),
        }
    })?;
    let names = ordered_named_nif_nodes(&nif);
    if names.is_empty() {
        return Err(FnvKfConversionError::SourceSkeletonHasNoNamedNodes {
            path: path.to_path_buf(),
        });
    }
    Ok(names)
}

fn ordered_named_nif_nodes(nif: &NifFile) -> Vec<String> {
    let named_nodes: Vec<(usize, &nif_core_native::model::NifBlock)> = nif
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, block)| {
            block.type_name == "NiNode"
                && matches!(block.get_field("Name"), Some(NifValue::String(name)) if !name.is_empty())
        })
        .collect();
    let node_ids: HashSet<usize> = named_nodes.iter().map(|(id, _)| *id).collect();
    let mut parent_by_child = HashMap::new();
    for (parent, block) in &named_nodes {
        let Some(NifValue::Array(children)) = block.get_field("Children") else {
            continue;
        };
        for child in children {
            let child = match child {
                NifValue::Ref(index) if *index >= 0 => *index as usize,
                NifValue::Int(index) if *index >= 0 => *index as usize,
                _ => continue,
            };
            if node_ids.contains(&child) {
                parent_by_child.insert(child, *parent);
            }
        }
    }

    fn visit(
        id: usize,
        named_nodes: &[(usize, &nif_core_native::model::NifBlock)],
        node_ids: &HashSet<usize>,
        ordered: &mut Vec<usize>,
        visited: &mut HashSet<usize>,
    ) {
        if !node_ids.contains(&id) || !visited.insert(id) {
            return;
        }
        ordered.push(id);
        let Some((_, block)) = named_nodes.iter().find(|(block_id, _)| *block_id == id) else {
            return;
        };
        let Some(NifValue::Array(children)) = block.get_field("Children") else {
            return;
        };
        for child in children {
            let child = match child {
                NifValue::Ref(index) if *index >= 0 => *index as usize,
                NifValue::Int(index) if *index >= 0 => *index as usize,
                _ => continue,
            };
            visit(child, named_nodes, node_ids, ordered, visited);
        }
    }

    let mut ordered = Vec::with_capacity(named_nodes.len());
    let mut visited = HashSet::with_capacity(named_nodes.len());
    for (id, _) in named_nodes
        .iter()
        .filter(|(id, _)| !parent_by_child.contains_key(id))
    {
        visit(*id, &named_nodes, &node_ids, &mut ordered, &mut visited);
    }
    for (id, _) in &named_nodes {
        visit(*id, &named_nodes, &node_ids, &mut ordered, &mut visited);
    }

    ordered
        .into_iter()
        .filter_map(|id| {
            let (_, block) = named_nodes.iter().find(|(block_id, _)| *block_id == id)?;
            match block.get_field("Name") {
                Some(NifValue::String(name)) => Some(name.clone()),
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
#[test]
fn source_float_controller_identity_is_exact_and_order_independent() {
    let name = |target, property, controller, id| canonical_float_slot_name(target, property, controller, id, None);
    assert_ne!(name("A|B", "C", "D", "E"), name("A", "B|C", "D", "E"));
    assert_ne!(name(" A", "B", "C", "D"), name("A", "B", "C", "D"));
    assert_ne!(canonical_float_slot_name("A", "B", "C", "D", Some("X")), canonical_float_slot_name("A", "B", "C", "D", Some("Y")));
    let mut channel = FloatChannel { slot_name: name("A", "B", "C", "D"), target_name: "A".into(), keyframes: Vec::new() };
    let mut other = channel.clone();
    qualify_float_slot(&mut channel, "First");
    qualify_float_slot(&mut other, "Second");
    assert_ne!(channel.slot_name, other.slot_name);
    let slots = vec![channel.slot_name.clone(), other.slot_name.clone()];
    assert_eq!(bind_fnv_kf_float_tracks(Some(&slots), &[other.clone(), channel.clone()]).unwrap(), [1, 0]);
    assert!(bind_fnv_kf_float_tracks(Some(&slots), &[channel.clone(), channel]).is_err());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding_test_clip(track_names: &[&str]) -> AnimationClip {
        AnimationClip {
            name: "Idle".to_string(),
            duration: 2.5,
            cycle_type: "loop".to_string(),
            events: vec![AnimationEvent {
                time: 1.0,
                source_time: 1.0,
                text: "sound".to_string(),
            }],
            channels: track_names
                .iter()
                .map(|name| BoneChannel {
                    bone_name: (*name).to_string(),
                    rotations: Vec::new(),
                    translations: Vec::new(),
                    scales: Vec::new(),
                })
                .collect(),
            ..Default::default()
        }
    }

    fn reference_frame_samples(xml: &str) -> (f64, Vec<[f64; 4]>) {
        let document = roxmltree::Document::parse(xml).unwrap();
        let reference_frame = document
            .descendants()
            .find(|node| {
                node.has_tag_name("hkobject")
                    && node.attribute("class") == Some("hkaDefaultAnimatedReferenceFrame")
            })
            .expect("round-trip XML missing extracted-motion reference frame");
        let param = |name| {
            reference_frame
                .children()
                .find(|node| node.has_tag_name("hkparam") && node.attribute("name") == Some(name))
                .unwrap()
        };
        let duration = param("duration").text().unwrap().trim().parse().unwrap();
        let text = param("referenceFrameSamples").text().unwrap_or_default();
        let samples = text
            .split('(')
            .skip(1)
            .filter_map(|group| group.split_once(')').map(|(values, _)| values))
            .map(|values| {
                let values = values
                    .split_whitespace()
                    .map(|value| value.parse::<f64>().unwrap())
                    .collect::<Vec<_>>();
                [values[0], values[1], values[2], values[3]]
            })
            .collect();
        (duration, samples)
    }

    #[test]
    fn compact_cubic_bspline_evaluates_endpoints_and_midpoint() {
        let sampling = CompactSplineSampling::new(4, 0.0, 1.0).unwrap();
        let samples =
            evaluate_compact_channel(&[0, 0, 0, i16::MAX], 0, 4, 1, 0.0, 1.0, &sampling, "test")
                .unwrap();

        assert!((samples[0][0] - 0.0).abs() < 1.0e-12);
        assert!((samples[1][0] - 1.0 / 27.0).abs() < 1.0e-12);
        assert!((samples[2][0] - 8.0 / 27.0).abs() < 1.0e-12);
        assert!((samples[3][0] - 1.0).abs() < 1.0e-12);
        for weights in &sampling.weights {
            assert!((weights.1.iter().sum::<f64>() - 1.0).abs() < 1.0e-12);
        }
        assert!((decompress_compact(i16::MIN + 1, 2.0, 1.5) - 0.5).abs() < 1.0e-12);
        assert!((decompress_compact(0, 2.0, 1.5) - 2.0).abs() < 1.0e-12);
        assert!((decompress_compact(i16::MAX, 2.0, 1.5) - 3.5).abs() < 1.0e-12);
    }

    /// The Cox-de Boor table over every control point, which the sampling keeps the four non-zero weights of.
    fn dense_weights(num_control_points: usize, parameter: f64) -> Vec<f64> {
        let order = COMPACT_SPLINE_DEGREE + 1;
        let endpoint = (num_control_points - COMPACT_SPLINE_DEGREE) as f64;
        if parameter >= endpoint {
            let mut weights = vec![0.0; num_control_points];
            weights[num_control_points - 1] = 1.0;
            return weights;
        }

        let knot_count = num_control_points + order;
        let mut knots = vec![0.0; knot_count];
        for (index, knot) in knots.iter_mut().enumerate() {
            *knot = if index < order {
                0.0
            } else if index < num_control_points {
                (index - order + 1) as f64
            } else {
                endpoint
            };
        }

        let mut basis = vec![0.0; knot_count - 1];
        for index in 0..basis.len() {
            if knots[index] <= parameter && parameter < knots[index + 1] {
                basis[index] = 1.0;
            }
        }
        for current_order in 2..=order {
            let basis_count = knot_count - current_order;
            let mut next = vec![0.0; knot_count - 1];
            for index in 0..basis_count {
                let left_denominator = knots[index + current_order - 1] - knots[index];
                let right_denominator = knots[index + current_order] - knots[index + 1];
                if left_denominator != 0.0 {
                    next[index] += (parameter - knots[index]) / left_denominator * basis[index];
                }
                if right_denominator != 0.0 {
                    next[index] += (knots[index + current_order] - parameter) / right_denominator
                        * basis[index + 1];
                }
            }
            basis = next;
        }
        basis.truncate(num_control_points);
        basis
    }

    #[test]
    fn spline_sampling_keeps_every_nonzero_weight_bit_for_bit() {
        for num_control_points in [4, 5, 6, 7, 8, 31, 90] {
            let sampling = CompactSplineSampling::new(num_control_points, 0.0, 2.5).unwrap();
            for (sample, (first, weights)) in sampling.weights.iter().enumerate() {
                let fraction = sample as f64 / (num_control_points - 1) as f64;
                let mut expanded = vec![0.0; num_control_points];
                expanded[*first..first + 4].copy_from_slice(weights);
                assert_eq!(expanded, dense_weights(num_control_points, (num_control_points - 3) as f64 * fraction), "{num_control_points} points, sample {sample}");
            }
        }
    }

    #[test]
    fn compact_sampling_rejects_malformed_metadata() {
        assert!(matches!(
            CompactSplineSampling::new(3, 0.0, 1.0),
            Err(CompactSplineError::InvalidControlPointCount(3))
        ));
        assert!(matches!(
            CompactSplineSampling::new(4, 2.0, 1.0),
            Err(CompactSplineError::InvalidTimeRange {
                start: 2.0,
                stop: 1.0
            })
        ));
    }

    #[test]
    fn fnv_binding_uses_canonical_names_and_leaves_untracked_bones_unmapped() {
        let clip = binding_test_clip(&["root", " BIP01   Spine "]);
        let duration = clip.duration;
        let events: Vec<(f64, String)> = clip
            .events
            .iter()
            .map(|event| (event.time, event.text.clone()))
            .collect();
        let declaration = bind_fnv_kf_clip(
            &[
                "Root".to_string(),
                "Bip01 Spine".to_string(),
                "Unused".to_string(),
            ],
            &clip,
            "Actors\\Test\\CharacterAssets\\Skeleton.hkx",
            "Actors\\Test\\Animations\\Idle.hkx",
            "TestSkeleton",
            &[],
        )
        .unwrap();

        assert_eq!(declaration.name, "Idle");
        assert_eq!(declaration.path, "Actors\\Test\\Animations\\Idle.hkx");
        assert!(declaration.looping);
        assert_eq!(
            declaration.binding.skeleton_path,
            "Actors\\Test\\CharacterAssets\\Skeleton.hkx"
        );
        assert_eq!(declaration.binding.original_skeleton_name, "TestSkeleton");
        assert_eq!(declaration.binding.declared_transform_tracks, 2);
        assert_eq!(
            declaration.binding.transform_track_to_bone_indices,
            vec![0, 1]
        );
        assert_eq!(declaration.binding.declared_float_tracks, 0);
        assert!(
            declaration
                .binding
                .float_track_to_float_slot_indices
                .is_empty()
        );
        assert_eq!(clip.duration, duration);
        assert_eq!(
            clip.events
                .iter()
                .map(|event| (event.time, event.text.clone()))
                .collect::<Vec<_>>(),
            events
        );
    }

    #[test]
    fn fnv_binding_rejects_duplicate_ambiguous_missing_and_invalid_mappings() {
        let clip = binding_test_clip(&["Root"]);
        assert!(matches!(
            bind_fnv_kf_transform_tracks(&["Root".to_string(), "Root".to_string()], &clip),
            Err(FnvKfBindingError::DuplicateSkeletonBone { .. })
        ));
        assert!(matches!(
            bind_fnv_kf_transform_tracks(&["Root".to_string(), " root ".to_string()], &clip),
            Err(FnvKfBindingError::AmbiguousSkeletonBone { .. })
        ));

        let duplicate_tracks = binding_test_clip(&["Root", " root "]);
        assert!(matches!(
            bind_fnv_kf_transform_tracks(&["Root".to_string()], &duplicate_tracks),
            Err(FnvKfBindingError::DuplicateTrackTarget { .. })
        ));

        let missing = binding_test_clip(&["Missing"]);
        assert!(matches!(
            bind_fnv_kf_transform_tracks(&["Root".to_string()], &missing),
            Err(FnvKfBindingError::MissingTrackTarget { .. })
        ));
        assert!(matches!(
            validate_fnv_kf_mapping(&[0, 2], 2),
            Err(FnvKfBindingError::OutOfRangeMapping { .. })
        ));
        assert!(matches!(
            validate_fnv_kf_mapping(&[0, 0], 2),
            Err(FnvKfBindingError::DuplicateBoneMapping { .. })
        ));
    }

    #[test]
    fn fo4_xml_uses_fixed_output_rate_and_strict_binding() {
        let mut clip = binding_test_clip(&["Root", "Child"]);
        clip.frequency = 120.0;
        let declaration = ClipDecl {
            name: "Idle".to_string(),
            path: "Actors\\Test\\Animations\\Idle.hkx".to_string(),
            binding: ClipBinding {
                skeleton_path: "Actors\\Test\\CharacterAssets\\Skeleton.hkx".to_string(),
                original_skeleton_name: "TestSkeleton".to_string(),
                declared_transform_tracks: 2,
                transform_track_to_bone_indices: vec![2, 0],
                declared_float_tracks: 0,
                float_track_to_float_slot_indices: Vec::new(),
            },
            looping: true,
        };

        let (xml, motion) = clip_to_havok_xml(
            &clip,
            &declaration,
            "TestSkeleton",
            30.0,
            FnvExtractedMotionPolicy::RejectNonzero,
        )
        .unwrap();
        assert_eq!(motion, FnvClipMotion::InPlace);
        let document = roxmltree::Document::parse(&xml).unwrap();
        let root = document.root_element();
        assert_eq!(root.attribute("classversion"), Some("11"));
        assert_eq!(root.attribute("contentsversion"), Some("hk_2014.1.0-r1"));
        let layout = load_fo4_animation_class_layout().unwrap();
        assert_eq!(layout.root_level_container_signature, "0x2772c11e");
        assert_eq!(layout.animation_container_signature, "0x26859f4c");
        assert_eq!(layout.interleaved_animation_signature, "0xa5eff3f2");
        assert_eq!(layout.animation_binding_signature, "0x0faf9150");
        assert_eq!(layout.default_reference_frame_signature, "0x60f8e0b8");
        for signature in ["0x2772c11e", "0x26859f4c", "0xa5eff3f2", "0x0faf9150"] {
            assert!(xml.contains(&format!("signature=\"{signature}\"")));
        }
        assert!(xml.contains("name=\"partitionIndices\" numelements=\"0\""));
        let transforms = document
            .descendants()
            .find(|node| {
                node.has_tag_name("hkparam") && node.attribute("name") == Some("transforms")
            })
            .unwrap();
        assert_eq!(target_sample_count(clip.duration, 30.0), 76);
        assert_eq!(transforms.attribute("numelements"), Some("152"));
        assert!(xml.contains(">TestSkeleton</hkparam>"));
        assert!(xml.contains("\n                    2\n                    0"));
    }

    #[test]
    fn output_clip_path_drives_runtime_binding_and_deploy_destination() {
        let runtime = validate_output_clip_path("Actors/B21_FNVGecko/Animations/Idle.hkx").unwrap();
        assert_eq!(runtime, "Actors\\B21_FNVGecko\\Animations\\Idle.hkx");
        for invalid in [
            "",
            "../Idle.hkx",
            "Actors/../Idle.hkx",
            "C:/Actors/Idle.hkx",
            "/Actors/Idle.hkx",
            "Meshes/Actors/Idle.hkx",
            "Data/Meshes/Actors/Idle.hkx",
            "Actors/Idle.xml",
            "Actors/Idle.hkt",
        ] {
            assert!(
                validate_output_clip_path(invalid).is_err(),
                "unexpectedly accepted {invalid:?}"
            );
        }
    }

    #[test]
    fn planar_yaw_root_motion_roundtrips_and_zeroes_root_yaw() {
        let key = |time, value| AnimationKeyframe {
            time,
            value,
            interpolation: Interpolation::Linear,
        };
        let mut clip = binding_test_clip(&["Root"]);
        clip.duration = 1.0;
        clip.accum_root = "Root".to_string();
        clip.channels[0].translations = vec![
            key(0.0, vec![0.0, 0.0, 0.0]),
            key(1.0, vec![10.0, 0.0, 0.0]),
        ];
        clip.channels[0].rotations = vec![
            key(0.0, vec![0.0, 0.0, 0.0, 1.0]),
            key(
                1.0,
                vec![
                    0.0,
                    0.0,
                    (std::f64::consts::FRAC_PI_4).sin(),
                    (std::f64::consts::FRAC_PI_4).cos(),
                ],
            ),
        ];
        let declaration = bind_fnv_kf_clip(
            &["Root".to_string()],
            &clip,
            "Actors\\Test\\Skeleton.hkx",
            "Actors\\Test\\Yaw.hkx",
            "TestSkeleton",
            &[],
        )
        .unwrap();
        let (xml, motion) = clip_to_havok_xml(
            &clip,
            &declaration,
            "TestSkeleton",
            30.0,
            FnvExtractedMotionPolicy::ExtractPlanarReferenceFrame,
        )
        .unwrap();
        assert!(matches!(
            motion,
            FnvClipMotion::ExtractedPlanarYaw {
                end_displacement: [x, y],
                end_yaw_radians,
                ..
            } if (x - 10.0).abs() < 1.0e-6
                && y.abs() < 1.0e-6
                && (end_yaw_radians - std::f64::consts::FRAC_PI_2).abs() < 1.0e-6
        ));
        let packed = havok_native::api::havok_xml_to_hkx(&xml).unwrap();
        let roundtrip = havok_native::api::havok_hkx_to_xml(&packed).unwrap();
        let (_, samples) = reference_frame_samples(&roundtrip);
        assert!((samples.last().unwrap()[0] - 10.0).abs() < 1.0e-5);
        assert!((samples.last().unwrap()[3] - std::f64::consts::FRAC_PI_2).abs() < 1.0e-5);
        let roundtrip_clip = havok_native::animation::clip::extract_clip(&roundtrip, None).unwrap();
        assert!(roundtrip_clip.channels[0].rotations.iter().all(|key| {
            key.value[0].abs() < 1.0e-6
                && key.value[1].abs() < 1.0e-6
                && key.value[2].abs() < 1.0e-6
                && (key.value[3] - 1.0).abs() < 1.0e-6
        }));
    }

    #[test]
    fn root_motion_rejects_vertical_pitch_and_roll() {
        let key = |time, value| AnimationKeyframe {
            time,
            value,
            interpolation: Interpolation::Linear,
        };
        let mut clip = binding_test_clip(&["Root"]);
        clip.duration = 1.0;
        clip.accum_root = "Root".to_string();
        let declaration = bind_fnv_kf_clip(
            &["Root".to_string()],
            &clip,
            "Actors\\Test\\Skeleton.hkx",
            "Actors\\Test\\Unsupported.hkx",
            "TestSkeleton",
            &[],
        )
        .unwrap();

        clip.channels[0].translations =
            vec![key(0.0, vec![0.0, 0.0, 0.0]), key(1.0, vec![0.0, 0.0, 1.0])];
        assert!(matches!(
            extract_planar_root_motion(
                &clip,
                &declaration,
                31,
                FnvExtractedMotionPolicy::ExtractPlanarReferenceFrame,
            ),
            Err(FnvKfConversionError::UnsupportedVerticalRootMotion { .. })
        ));

        clip.channels[0].translations = Vec::new();
        clip.channels[0].rotations = vec![
            key(0.0, vec![0.0, 0.0, 0.0, 1.0]),
            key(1.0, vec![(0.05_f64).sin(), 0.0, 0.0, (0.05_f64).cos()]),
        ];
        clip.channels[0].translations = vec![key(0.0, vec![0.0, 0.0, 0.0]), key(1.0, vec![8.0, 0.0, 0.0])];
        let motion = extract_planar_root_motion(&clip, &declaration, 31, FnvExtractedMotionPolicy::ExtractPlanarReferenceFrame).unwrap().unwrap();
        assert!(motion.tilts && !motion.has_yaw, "the pose keeps the roll");
    }

    #[test]
    fn keyframe_sampling_interpolates_holds_and_uses_shortest_rotation() {
        let pairs = vec![(0.0f64, 0.0f64), (1.0, 10.0)];
        let v = sample_at_time(&pairs, 0.5);
        assert!((v - 5.0).abs() < 1e-6, "expected 5.0, got {v}");
        let single = vec![AnimationKeyframe {
            time: 0.0,
            value: vec![1.0, 2.0, 3.0],
            interpolation: Interpolation::Linear,
        }];
        assert_eq!(interp_keyframes(&single, 5.0), vec![1.0, 2.0, 3.0]);

        let key = |time, value| AnimationKeyframe {
            time,
            value,
            interpolation: Interpolation::Linear,
        };
        let rotation = sample_rotation(
            &[
                key(0.0, vec![0.0, 0.0, 0.0, 1.0]),
                key(1.0, vec![0.0, 0.0, 0.0, -1.0]),
            ],
            0.5,
        );
        assert!(rotation.0.abs() < 1.0e-9);
        assert!(rotation.1.abs() < 1.0e-9);
        assert!(rotation.2.abs() < 1.0e-9);
        assert!((rotation.3.abs() - 1.0).abs() < 1.0e-9);
    }

    /// `keys_from` hands the samplers the binary-searched tail of a sorted key list. Each sampler must return
    /// from it, bit for bit, what its scan of the whole list returns; unsorted lists must come back whole.
    #[test]
    fn binary_searched_keys_sample_exactly_like_the_scan_from_the_first_key() {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        // Empty, single-key and up to nine-key lists on a coarse time grid (ties are common), with held keys mixed in and every fourth list unsorted.
        let mut lists: Vec<Vec<AnimationKeyframe>> = vec![vec![]];
        for case in 0..400 {
            let mut times: Vec<f64> = (0..1 + next() % 9)
                .map(|_| (next() % 12) as f64 * 0.25 + if next() % 5 == 0 { 5.0e-10 } else { 0.0 })
                .collect();
            if case % 4 != 0 {
                times.sort_by(f64::total_cmp);
            }
            lists.push(
                times
                    .into_iter()
                    .map(|time| AnimationKeyframe {
                        time,
                        value: (0..4).map(|_| (next() % 2001) as f64 / 1000.0 - 1.0).collect(),
                        interpolation: if next() % 3 == 0 { Interpolation::Constant } else { Interpolation::Linear },
                    })
                    .collect(),
            );
        }
        let bits = |values: &[f64]| values.iter().map(|value| value.to_bits()).collect::<Vec<_>>();
        let (mut narrowed, mut unsorted, mut unsorted_would_differ) = (0, 0, 0);
        for keys in &lists {
            let sorted = keys_sorted(keys);
            unsorted += usize::from(!sorted);
            // On, just before and just after every key, between keys, outside the list, and non-finite times.
            let mut times: Vec<f64> =
                keys.iter().flat_map(|key| [key.time, key.time - 1.0e-10, key.time + 1.0e-10, key.time + 0.1]).collect();
            times.extend([-1.0, 100.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY]);
            for t in times {
                let tail = keys_from(keys, t, sorted);
                assert!(sorted || tail.len() == keys.len(), "unsorted keys were narrowed: {keys:?}");
                narrowed += usize::from(tail.len() < keys.len());
                unsorted_would_differ +=
                    usize::from(!sorted && bits(&interp_keyframes(keys_from(keys, t, true), t)) != bits(&interp_keyframes(keys, t)));
                assert_eq!(bits(&interp_keyframes(tail, t)), bits(&interp_keyframes(keys, t)), "{keys:?} at {t}");
                let (fast, scan) = (sample_translation(tail, t), sample_translation(keys, t));
                assert_eq!(bits(&[fast.0, fast.1, fast.2]), bits(&[scan.0, scan.1, scan.2]), "{keys:?} at {t}");
                let (fast, scan) = (sample_rotation(tail, t), sample_rotation(keys, t));
                assert_eq!(bits(&[fast.0, fast.1, fast.2, fast.3]), bits(&[scan.0, scan.1, scan.2, scan.3]), "{keys:?} at {t}");
                assert_eq!(bits(&sample_scale_axes(tail, t)), bits(&sample_scale_axes(keys, t)), "{keys:?} at {t}");
            }
        }
        // The cases must exercise the search, and the sorted check must be what keeps unsorted lists exact.
        assert!(narrowed > 1000 && unsorted > 50 && unsorted_would_differ > 50, "{narrowed} {unsorted} {unsorted_would_differ}");
    }
}
