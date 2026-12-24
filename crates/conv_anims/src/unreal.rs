use std::collections::{BTreeMap, HashSet};

use conv_rigs::unreal::{UnrealBone, UnrealSkeleton};
use havok_native::animation::bridge::b21clip::{self, Channel, Clip, Event, Track};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const ACCUMULATION_ROOT: &str = "BACUP_AccumulationRoot";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct UnrealTrack {
    pub bone: String,
    pub translation: Vec<[f32; 3]>,
    pub rotation: Vec<[f32; 4]>,
    pub scale: Vec<[f32; 3]>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct UnrealEvent {
    pub id: String,
    pub time: f32,
    pub duration: f32,
    pub name: String,
    pub properties: Value,
    pub details: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct UnrealAnimation {
    pub schema: String,
    pub source: String,
    pub coordinate_space: String,
    pub skeleton: UnrealSkeleton,
    pub duration: f32,
    pub frame_count: u32,
    pub source_rate_scale: f32,
    pub interpolation: String,
    pub codec: String,
    pub root_motion: Value,
    pub tracks: Vec<UnrealTrack>,
    pub events: Vec<UnrealEvent>,
    pub curves: Value,
}

#[derive(Debug)]
pub struct ConvertedUnrealClip {
    pub clip: Clip,
    pub unresolved_events: Vec<String>,
    pub unsupported_features: Vec<String>,
}

fn validate_text(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > u16::MAX as usize || value.contains('\0') {
        return Err(
            "Clip strings must be nonempty UTF-8, without NUL, and fit the b21clip length field"
                .into(),
        );
    }
    Ok(())
}

fn validate_channel<const N: usize>(values: &[[f32; N]], frames: usize) -> Result<(), String> {
    if (!values.is_empty() && values.len() != 1 && values.len() != frames)
        || values.iter().flatten().any(|v| !v.is_finite())
    {
        return Err(
            "Animation channels must be absent, constant or exactly frame_count finite samples"
                .into(),
        );
    }
    Ok(())
}

fn channel<const N: usize>(values: Vec<[f32; N]>) -> Channel<N> {
    if values.len() == 1 {
        Channel::Constant(values[0])
    } else {
        Channel::Sampled(values)
    }
}

pub fn read_export(export: &Value) -> Result<UnrealAnimation, String> {
    if export["schema"] != "bethesda-unreal-export-v1" || export["operation"] != "animation" {
        return Err("Expected a Bethesda Unreal animation export".into());
    }
    let animation: UnrealAnimation =
        serde_json::from_value(export["payload"].clone()).map_err(|e| e.to_string())?;
    animation.validate()?;
    Ok(animation)
}

impl UnrealAnimation {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != "unreal-animation-v1"
            || self.coordinate_space != "unreal-local"
            || self.skeleton.schema != "unreal-skeleton-v1"
            || self.skeleton.coordinate_space != "unreal-local"
            || self.frame_count < 2
            || !self.duration.is_finite()
            || self.duration <= 0.0
            || !self.source_rate_scale.is_finite()
            || self.source_rate_scale <= 0.0
            || self.interpolation != "Linear"
            || self.tracks.is_empty()
            || self.tracks.len() >= u16::MAX as usize
            || self.tracks.len() != self.skeleton.bones.len()
            || self.events.len() > u16::MAX as usize
        {
            return Err(
                "Unsupported animation schema, interpolation, timing or track counts".into(),
            );
        }
        let mut names = HashSet::new();
        for (index, (track, bone)) in self.tracks.iter().zip(&self.skeleton.bones).enumerate() {
            validate_text(&track.bone)?;
            if track.bone == ACCUMULATION_ROOT
                || track.bone != bone.name
                || !names.insert(track.bone.to_lowercase())
                || (index == 0 && bone.parent != -1)
                || (index > 0 && (bone.parent < 0 || bone.parent as usize >= index))
            {
                return Err("Animation tracks must match a unique, parent-before-child skeleton with one root".into());
            }
            validate_channel(&track.translation, self.frame_count as usize)?;
            validate_channel(&track.rotation, self.frame_count as usize)?;
            validate_channel(&track.scale, self.frame_count as usize)?;
            for quaternion in &track.rotation {
                let length = quaternion.iter().map(|v| v * v).sum::<f32>().sqrt();
                if (length - 1.0).abs() > 0.001 {
                    return Err(format!("Non-unit quaternion on {}", track.bone));
                }
            }
            if track
                .scale
                .iter()
                .any(|s| s[0] <= 0.0 || (s[0] - s[1]).abs() > 1e-5 || (s[0] - s[2]).abs() > 1e-5)
            {
                return Err(format!(
                    "FO4 animation requires positive uniform scale: {}",
                    track.bone
                ));
            }
        }
        if self.root_motion["root_bone"].as_str() != Some(&self.skeleton.bones[0].name) {
            return Err("Animation accumulation root does not match the skeleton root".into());
        }
        for event in &self.events {
            validate_text(&event.id)?;
            validate_text(&event.name)?;
            if !event.time.is_finite()
                || event.time < 0.0
                || event.time > self.duration
                || !event.duration.is_finite()
                || event.duration < 0.0
                || event.time + event.duration > self.duration + 1e-5
            {
                return Err(format!(
                    "Animation notify falls outside the sequence: {}",
                    event.id
                ));
            }
        }
        Ok(())
    }

    pub fn poses(&self) -> Result<Vec<Vec<UnrealBone>>, String> {
        self.validate()?;
        Ok((0..self.frame_count as usize)
            .map(|frame| {
                self.tracks
                    .iter()
                    .zip(&self.skeleton.bones)
                    .map(|(track, bone)| UnrealBone {
                        name: bone.name.clone(),
                        parent: bone.parent,
                        translation: sample(&track.translation, frame, bone.translation),
                        rotation: sample(&track.rotation, frame, bone.rotation),
                        scale: sample(&track.scale, frame, bone.scale),
                    })
                    .collect()
            })
            .collect())
    }

    pub fn bind_to_mesh_skeleton(&mut self, skeleton: &UnrealSkeleton) -> Result<(), String> {
        if self.skeleton.source != skeleton.source
            || self.skeleton.bones.len() != skeleton.bones.len()
            || self
                .skeleton
                .bones
                .iter()
                .zip(&skeleton.bones)
                .any(|(a, b)| a.name != b.name || a.parent != b.parent)
        {
            return Err("Animation and mesh skeleton names/parents differ".into());
        }
        if self.codec.contains("ACL")
            && self
                .skeleton
                .bones
                .iter()
                .zip(&skeleton.bones)
                .any(|(a, b)| {
                    a.translation != b.translation || a.rotation != b.rotation || a.scale != b.scale
                })
        {
            return Err(
                "ACL default subtracks require decoding against the mesh reference pose".into(),
            );
        }
        self.skeleton = skeleton.clone();
        for (track, bone) in self.tracks.iter_mut().zip(&skeleton.bones) {
            if track.translation.is_empty() {
                track.translation.push(bone.translation);
            }
            if track.rotation.is_empty() {
                track.rotation.push(bone.rotation);
            }
            if track.scale.is_empty() {
                track.scale.push(bone.scale);
            }
        }
        self.validate()
    }

    pub fn convert(
        &self,
        unit_scale: f32,
        event_bindings: &BTreeMap<String, String>,
    ) -> Result<ConvertedUnrealClip, String> {
        self.validate()?;
        if self
            .tracks
            .iter()
            .any(|t| t.translation.is_empty() || t.rotation.is_empty() || t.scale.is_empty())
        {
            return Err("Absent animation channels must be bound to the target mesh reference pose before conversion".into());
        }
        if !unit_scale.is_finite() || unit_scale <= 0.0 {
            return Err("Invalid Unreal unit scale".into());
        }
        let mut tracks = Vec::with_capacity(self.tracks.len());
        for track in &self.tracks {
            let translation: Vec<_> = track
                .translation
                .iter()
                .map(|[x, y, z]| [x * unit_scale, -y * unit_scale, z * unit_scale])
                .collect();
            if translation.iter().flatten().any(|v| !v.is_finite()) {
                return Err("Translated animation overflows target coordinates".into());
            }
            let rotation = track
                .rotation
                .iter()
                .map(|[w, x, y, z]| {
                    let length = (w * w + x * x + y * y + z * z).sqrt();
                    // The bridge's GamebryoRotation uses the conjugate quaternion convention.
                    [w / length, x / length, -y / length, z / length]
                })
                .collect();
            tracks.push(Track {
                bone: track.bone.clone(),
                translation: channel(translation),
                rotation: channel(rotation),
                scale: channel(track.scale.iter().map(|s| [s[0]]).collect()),
            });
        }
        let mut unresolved_events = Vec::new();
        let mut unsupported_features = Vec::new();
        let locked = self.root_motion["enabled"]
            .as_bool()
            .ok_or("Missing root-motion enabled flag")?
            || self.root_motion["force_lock"]
                .as_bool()
                .ok_or("Missing root-motion force-lock flag")?;
        let mut accumulator = Track {
            bone: ACCUMULATION_ROOT.into(),
            translation: Channel::Constant([0.0; 3]),
            rotation: Channel::Constant([1.0, 0.0, 0.0, 0.0]),
            scale: Channel::Constant([1.0]),
        };
        if locked {
            let root = &self.skeleton.bones[0];
            let mode = self.root_motion["lock_mode"]
                .as_str()
                .ok_or("Missing root-lock mode")?;
            let (translation, rotation, scale) = match mode.rsplit("::").next().unwrap_or(mode) {
                "RefPose" => (root.translation, root.rotation, root.scale),
                "AnimFirstFrame" => (
                    self.tracks[0].translation[0],
                    self.tracks[0].rotation[0],
                    self.tracks[0].scale[0],
                ),
                "Zero" => ([0.0; 3], [1.0, 0.0, 0.0, 0.0], [1.0; 3]),
                _ => return Err(format!("Unsupported root-lock mode: {mode}")),
            };
            conv_rigs::unreal::transform_bone(
                &UnrealBone {
                    name: root.name.clone(),
                    parent: -1,
                    translation,
                    rotation,
                    scale,
                },
                unit_scale,
            )?;
            if self.tracks[0]
                .scale
                .iter()
                .any(|s| (s[0] - scale[0]).abs() > 1e-5)
            {
                unsupported_features
                    .push("Animated root scale requires runtime accumulation support".into());
            }
            let length = rotation.iter().map(|v| v * v).sum::<f32>().sqrt();
            let locked_rotation =
                [rotation[0], rotation[1], -rotation[2], rotation[3]].map(|v| v / length);
            let inverse = [
                locked_rotation[0],
                -locked_rotation[1],
                -locked_rotation[2],
                -locked_rotation[3],
            ];
            let rotations: Vec<_> = self.tracks[0]
                .rotation
                .iter()
                .map(|q| quaternion_product(inverse, [q[0], q[1], -q[2], q[3]]))
                .collect();
            if rotations
                .iter()
                .any(|q| q[1].abs() > 1e-4 || q[2].abs() > 1e-4)
            {
                unsupported_features
                    .push("Root pitch/roll accumulation requires runtime support".into());
            }
            let positions = self.tracks[0]
                .translation
                .iter()
                .map(|p| [p[0] * unit_scale, -p[1] * unit_scale, p[2] * unit_scale])
                .collect::<Vec<_>>();
            if positions
                .iter()
                .any(|p| (p[2] - positions[0][2]).abs() > 1e-4)
            {
                unsupported_features
                    .push("Vertical root-motion accumulation requires runtime support".into());
            }
            accumulator.translation = channel(positions);
            accumulator.rotation = channel(rotations);
            tracks[0].translation = Channel::Constant([
                translation[0] * unit_scale,
                -translation[1] * unit_scale,
                translation[2] * unit_scale,
            ]);
            tracks[0].rotation = Channel::Constant(locked_rotation);
            tracks[0].scale = Channel::Constant([scale[0]]);
        }
        tracks.push(accumulator);
        let mut events = Vec::new();
        for event in &self.events {
            if event.duration != 0.0 || !event.properties["NotifyStateClass"].is_null() {
                unsupported_features.push(format!(
                    "State notify requires begin/end semantics: {}",
                    event.id
                ));
            }
            let text = if let Some(binding) = event_bindings.get(&event.id) {
                validate_text(binding)?;
                binding.clone()
            } else {
                unresolved_events.push(event.id.clone());
                format!("UnrealNotify:{}", event.id)
            };
            validate_text(&text)?;
            events.push(Event {
                time: event.time,
                text,
            });
        }
        events.sort_by(|a, b| a.time.total_cmp(&b.time));
        if self.curves["compressed_bytes"].as_u64().unwrap_or(0) != 0
            || self.curves["names"]
                .as_array()
                .is_some_and(|v| !v.is_empty())
            || !self.curves["raw"].is_null()
            || !self.curves["decoded"].is_null()
        {
            unsupported_features
                .push("Animation curves require target morph/constraint bindings".into());
        }
        let clip = Clip {
            duration: self.duration,
            frame_count: self.frame_count,
            accumulation_root: ACCUMULATION_ROOT.into(),
            tracks,
            events,
        };
        b21clip::read(&b21clip::write(&clip))
            .map_err(|e| format!("Target clip failed round-trip: {e}"))?;
        Ok(ConvertedUnrealClip {
            clip,
            unresolved_events,
            unsupported_features,
        })
    }
}

fn quaternion_product(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let [aw, ax, ay, az] = a;
    let [bw, bx, by, bz] = b;
    [
        aw * bw - ax * bx - ay * by - az * bz,
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
    ]
}

fn sample<const N: usize>(values: &[[f32; N]], frame: usize, default: [f32; N]) -> [f32; N] {
    if values.is_empty() {
        default
    } else {
        values[if values.len() == 1 { 0 } else { frame }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn animation() -> UnrealAnimation {
        serde_json::from_value(json!({"schema":"unreal-animation-v1", "source":"/Game/Run.Run", "coordinate_space":"unreal-local",
            "skeleton":{"schema":"unreal-skeleton-v1","source":"/Game/Rig.Rig","coordinate_space":"unreal-local",
                "bones":[{"name":"Root","parent":-1,"translation":[0,0,0],"rotation":[1,0,0,0],"scale":[1,1,1]}]},
            "duration":0.4,"frame_count":3,"source_rate_scale":1,"interpolation":"Linear","codec":"FUECompressedAnimData", "root_motion":{"root_bone":"Root","enabled":false,"force_lock":true,"lock_mode":"RefPose"},
            "tracks":[{"bone":"Root","translation":[[0,0,0],[0,5,0],[0,10,0]],"rotation":[[1,0,0,0]],"scale":[[1,1,1]]}],
            "events":[], "curves":{"names":[],"raw":null,"decoded":null,"compressed_bytes":0}})).unwrap()
    }

    #[test]
    fn preserves_endpoints_and_reflects_authored_root_motion() {
        let source = animation();
        let converted = source.convert(0.5, &BTreeMap::new()).unwrap();
        let parsed = b21clip::read(&b21clip::write(&converted.clip)).unwrap();
        assert_eq!(parsed.duration, 0.4);
        assert_eq!(parsed.frame_count, 3);
        assert_eq!(parsed.tracks[0].translation, Channel::Constant([0.0; 3]));
        assert_eq!(
            parsed.tracks[1].translation,
            Channel::Sampled(vec![[0.0, 0.0, 0.0], [0.0, -2.5, 0.0], [0.0, -5.0, 0.0]])
        );
        assert_eq!(source.poses().unwrap()[2][0].translation, [0.0, 10.0, 0.0]);
    }

    #[test]
    fn root_lock_preserves_source_bind_rotation_under_native_identity_accumulator() {
        let mut source = animation();
        source.skeleton.bones[0].rotation = [0.0, 0.0, 0.0, 1.0];
        source.tracks[0].rotation = vec![[0.0, 0.0, 0.0, -1.0]];
        let converted = source.convert(1.0, &BTreeMap::new()).unwrap();
        assert_eq!(converted.clip.accumulation_root, ACCUMULATION_ROOT);
        assert_eq!(
            converted.clip.tracks[0].rotation,
            Channel::Constant([0.0, 0.0, 0.0, 1.0])
        );
        if let Channel::Constant(q) = converted.clip.tracks[1].rotation {
            assert!((q[0].abs() - 1.0).abs() < 1e-6);
        } else {
            panic!("expected constant root rotation");
        }
    }

    #[test]
    fn bridge_gamebryo_quaternion_matches_nif_bind_matrix() {
        let mut source = animation();
        source.root_motion["force_lock"] = json!(false);
        source.tracks[0].rotation = vec![[0.5, 0.5, 0.5, 0.5]];
        source.skeleton.bones[0].rotation = source.tracks[0].rotation[0];
        let clip = source.convert(1.0, &BTreeMap::new()).unwrap().clip;
        let Channel::Constant([w, x, y, z]) = clip.tracks[0].rotation else {
            panic!("constant");
        };
        let native = [
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y + z * w),
                2.0 * (x * z - y * w),
            ],
            [
                2.0 * (x * y - z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z + x * w),
            ],
            [
                2.0 * (x * z + y * w),
                2.0 * (y * z - x * w),
                1.0 - 2.0 * (x * x + y * y),
            ],
        ];
        let nif = conv_rigs::unreal::transform_bone(&source.skeleton.bones[0], 1.0).unwrap();
        assert_eq!(native, nif.rotation);
    }

    #[test]
    fn absent_channels_use_mesh_bind_instead_of_unrelated_skeleton_defaults() {
        let mut source = animation();
        source.skeleton.bones[0].scale = [-1.0; 3];
        source.tracks[0].scale.clear();
        assert!(
            source
                .convert(1.0, &BTreeMap::new())
                .unwrap_err()
                .contains("reference pose")
        );
        let mut mesh_bind = source.skeleton.clone();
        mesh_bind.bones[0].scale = [1.0; 3];
        source.bind_to_mesh_skeleton(&mesh_bind).unwrap();
        assert_eq!(source.tracks[0].scale, vec![[1.0; 3]]);
        assert!(source.convert(1.0, &BTreeMap::new()).is_ok());
    }

    #[test]
    fn rejects_mismatched_tracks_invalid_scales_and_bad_samples() {
        let mut source = animation();
        source.tracks[0].translation.pop();
        assert!(source.validate().is_err());
        source = animation();
        source.tracks[0].scale[0] = [1.0, 2.0, 1.0];
        assert!(source.validate().is_err());
        source = animation();
        source.tracks[0].rotation[0] = [0.0; 4];
        assert!(source.validate().is_err());
        source = animation();
        source.skeleton.bones[0].parent = 0;
        assert!(source.validate().is_err());
        source = animation();
        source.tracks[0].translation[0][0] = f32::NAN;
        assert!(source.validate().is_err());
    }

    #[test]
    fn preserves_unmapped_notifies_and_reports_unsupported_curves() {
        let mut source = animation();
        source.events.push(UnrealEvent {
            id: "/Game/Run.1".into(),
            time: 0.2,
            duration: 0.0,
            name: "VFoot".into(),
            properties: json!({}),
            details: json!({}),
        });
        let converted = source.convert(1.0, &BTreeMap::new()).unwrap();
        assert_eq!(converted.unresolved_events, ["/Game/Run.1"]);
        assert_eq!(converted.clip.events[0].time, 0.2);
        assert_eq!(converted.clip.events[0].text, "UnrealNotify:/Game/Run.1");
        source.curves["compressed_bytes"] = json!(24);
        let converted = source
            .convert(
                1.0,
                &BTreeMap::from([("/Game/Run.1".into(), "FootLeft".into())]),
            )
            .unwrap();
        assert!(converted.unresolved_events.is_empty());
        assert_eq!(converted.clip.events[0].text, "FootLeft");
        assert_eq!(converted.unsupported_features.len(), 1);
    }
}
