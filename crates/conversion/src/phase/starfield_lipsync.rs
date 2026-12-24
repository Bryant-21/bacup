//! Starfield voice-line lip sync: each line's `.ffxanim` becomes an FO4 performance LIP (`TOM3`, [`PcapLip`]) that drives the converted head's
//! expression morphs directly. The heads carry Starfield's FACS blendshapes as FO4's 50 animation morphs (`face::sf_morph::FACS`), so each FO4
//! channel is sampled from its Starfield curve(s) at 30 fps. There is no phoneme stage: a line without an `.ffxanim` gets no `.lip`.

use std::path::Path;

use audio_native::ffx::{name_hash, Actor, Anim, Key};
use audio_native::lip::{Lip, PcapLip, FO4_TARGETS, PCAP_CHANNELS};
use lipgen::phoneme::Phoneme::{self, *};

use super::face::sf_morph::{lip_channels, mirror};

// Male, then female `.ffxactor`, relative to the Starfield data root.
const ACTORS: [&str; 2] = ["meshes/facefx/starfieldhumanmale.ffxactor", "meshes/facefx/starfieldhumanfemale.ffxactor"];

struct Rig {
    skeleton: u64,
    /// FO4 channel ← the actor curve ids that drive it.
    channels: Vec<(usize, Vec<u16>)>,
}

pub struct LipConverter {
    rigs: Vec<Rig>,
}

impl LipConverter {
    pub fn from_actors(male: &[u8], female: &[u8]) -> Result<Self, String> {
        let wanted = lip_channels();
        let rig = |bytes: &[u8]| -> Result<Rig, String> {
            let actor = Actor::parse(bytes)?;
            let channels = wanted
                .iter()
                .map(|(channel, names)| (*channel, names.iter().filter_map(|n| actor.curve(n)).collect::<Vec<_>>()))
                .filter(|(_, curves)| !curves.is_empty())
                .collect();
            Ok(Rig { skeleton: actor.skeleton, channels })
        };
        Ok(Self { rigs: vec![rig(male)?, rig(female)?] })
    }

    pub fn load(source_root: &Path) -> Result<Self, String> {
        let read = |rel: &str| source_vfs::read(source_root.join(rel)).map_err(|e| format!("{rel}: {e}"));
        Self::from_actors(&read(ACTORS[0])?, &read(ACTORS[1])?)
    }

    /// `female`: the speaker's voice type is female; picks the actor when the anim names neither.
    pub fn convert(&self, ffxanim: &[u8], female: bool) -> Result<PcapLip, String> {
        let anim = Anim::parse(ffxanim)?;
        let rig = self.rigs.iter().find(|r| r.skeleton == anim.skeleton).unwrap_or(&self.rigs[usize::from(female)]);
        let (start, end) = anim.time_range().ok_or("anim has no keys")?;
        let first = (start * 30.0).floor() as i32;
        let last = (end * 30.0).ceil() as i32;
        let frames = (last - first + 1) as u32;
        let channels = PCAP_CHANNELS as usize;
        let mut weights = vec![0.0; frames as usize * channels];
        for (row, frame) in weights.chunks_exact_mut(channels).zip(first..) {
            let time = frame as f32 / 30.0;
            for (channel, curves) in &rig.channels {
                let value = curves.iter().map(|&c| anim.sample(c, time)).fold(0.0, f32::max);
                row[*channel] = value.clamp(0.0, 1.0);
            }
        }
        Ok(PcapLip { first_frame: first, channels: PCAP_CHANNELS, frames, weights })
    }
}

const MODIFIERS: usize = FO4_TARGETS as usize;

/// Mouth shape of each FO4 phoneme on Starfield's curves (left side named; the right follows), as weights.
const VISEMES: &[(&[Phoneme], &[(&str, f32)])] = &[
    (&[AA, AY, AW], &[("jawOpen", 0.55), ("lowerLipDepressL", 0.25)]),
    (&[AE, EH], &[("jawOpen", 0.4), ("lipStretchL", 0.3), ("lowerLipDepressL", 0.3), ("upperLipRaiseL", 0.15)]),
    (&[AH, AX, HH], &[("jawOpen", 0.3), ("lowerLipDepressL", 0.15)]),
    (&[AO, OY], &[("jawOpen", 0.45), ("lipPucker", 0.3), ("upperLipFunnel", 0.3), ("lowerLipFunnel", 0.3)]),
    (&[OW], &[("jawOpen", 0.3), ("lipPucker", 0.5), ("upperLipFunnel", 0.3), ("lowerLipFunnel", 0.3)]),
    (&[UH, UW, W], &[("jawOpen", 0.15), ("lipPucker", 0.75), ("upperLipFunnel", 0.2), ("lowerLipFunnel", 0.2)]),
    (&[IY, EY, IH, Y], &[("jawOpen", 0.2), ("lipStretchL", 0.45), ("lowerLipDepressL", 0.25), ("lipCornerPullL", 0.15)]),
    (&[ER, R], &[("jawOpen", 0.2), ("lipPucker", 0.35), ("lowerLipFunnel", 0.25)]),
    (&[SH, ZH, CH, JH], &[("jawOpen", 0.1), ("upperLipFunnel", 0.5), ("lowerLipFunnel", 0.5), ("lipPucker", 0.2)]),
    (&[S, Z], &[("jawOpen", 0.08), ("lipStretchL", 0.3), ("lowerLipDepressL", 0.3), ("upperLipRaiseL", 0.15)]),
    (&[F, V], &[("jawOpen", 0.05), ("lowerLipSuck", 0.55), ("upperLipRaiseL", 0.3)]),
    (&[TH, DH], &[("jawOpen", 0.2), ("tongueOut", 0.4), ("lowerLipDepressL", 0.2)]),
    (&[M, B, P], &[("lipPress", 0.7), ("lowerLipUpL", 0.2)]),
    (&[N, NG, L, D, T, FLAP, G, K], &[("jawOpen", 0.18), ("lipStretchL", 0.12), ("lowerLipDepressL", 0.2)]),
];

/// FO4's modifier channels that move the face: blink, brow down, brow in, brow up and squint, left then right. The gaze and
/// head turns stay behind, because Starfield's actors look by their own rules.
const MODIFIER_CURVES: &[(usize, &[&str])] = &[(0, &["eyeClosedL"]), (2, &["browLowererL"]), (4, &["browLowererL"]), (6, &["innerBrowRaiseL", "outerBrowRaiseL"]), (12, &["lidTightenerL"])];

const FRAMES_PER_SECOND: f32 = 30.0;
/// The error a dropped frame may leave on a curve.
const TOLERANCE: f32 = 0.01;

/// FO4 phoneme lip sync as Starfield face animations, male then female.
pub struct FaceWriter {
    rigs: Vec<(u64, Vec<Channel>)>,
}

/// A curve and the LIP channels whose weighted sum it follows.
type Channel = (u16, Vec<(usize, f32)>);

impl FaceWriter {
    pub fn load(file: impl Fn(&str) -> Option<std::path::PathBuf>) -> Result<Self, String> {
        let rig = |rel: &str| -> Result<(u64, Vec<Channel>), String> {
            let actor = Actor::parse(&source_vfs::read(file(rel).ok_or_else(|| format!("{rel} is missing"))?).map_err(|e| format!("{rel}: {e}"))?)?;
            let mut channels: std::collections::BTreeMap<u16, Vec<(usize, f32)>> = Default::default();
            let mut drive = |name: &str, right: bool, channel: usize, weight: f32| {
                let name = if right { mirror(name) } else { name.to_string() };
                if let Some(curve) = actor.curve(&name) {
                    channels.entry(curve).or_default().push((channel, weight));
                }
            };
            for (phonemes, shape) in VISEMES {
                for (phoneme, (name, weight)) in phonemes.iter().flat_map(|p| shape.iter().map(move |s| (p, s))) {
                    drive(name, false, phoneme.index(), *weight);
                    if mirror(name) != *name {
                        drive(name, true, phoneme.index(), *weight);
                    }
                }
            }
            for (channel, names) in MODIFIER_CURVES {
                for name in *names {
                    drive(name, false, MODIFIERS + channel, 1.0);
                    drive(name, true, MODIFIERS + channel + 1, 1.0);
                }
            }
            Ok((actor.skeleton, channels.into_iter().collect()))
        };
        Ok(Self { rigs: vec![rig(ACTORS[0])?, rig(ACTORS[1])?] })
    }

    /// The `.ffxanim` of a line, `None` when its LIP is not FO4's or moves nothing.
    pub fn convert(&self, lip: &Lip, female: bool, line: &str) -> Option<Vec<u8>> {
        let (skeleton, channels) = &self.rigs[usize::from(female)];
        if !lip.is_fo4_layout() || lip.frames == 0 {
            return None;
        }
        let rows: Vec<&[f32]> = lip.weights.chunks_exact(lip.channels()).collect();
        let curves: std::collections::BTreeMap<u16, Vec<Key>> = channels
            .iter()
            .filter_map(|(curve, sources)| {
                let values: Vec<f32> = rows.iter().map(|row| sources.iter().map(|(channel, weight)| row[*channel] * weight).sum::<f32>().clamp(0.0, 1.0)).collect();
                values.iter().any(|v| *v > TOLERANCE).then(|| (*curve, keys(&values, lip.first_frame)))
            })
            .collect();
        (!curves.is_empty()).then(|| Anim { skeleton: *skeleton, curves }.to_bytes(name_hash(line)))
    }
}

/// Straight segments through the frames, leaving out those a segment already passes within [`TOLERANCE`] of.
fn keys(values: &[f32], first_frame: i32) -> Vec<Key> {
    let mut kept = vec![0];
    let mut start = 0;
    while start + 1 < values.len() {
        let mut end = start + 1;
        while end + 1 < values.len() {
            let slope = (values[end + 1] - values[start]) / (end + 1 - start) as f32;
            if (start + 1..=end).any(|i| (values[start] + slope * (i - start) as f32 - values[i]).abs() > TOLERANCE) {
                break;
            }
            end += 1;
        }
        kept.push(end);
        start = end;
    }
    let slope = |a: usize, b: usize| (values[b] - values[a]) / (b - a) as f32 * FRAMES_PER_SECOND;
    (0..kept.len())
        .map(|i| Key {
            time: (first_frame as f32 + kept[i] as f32) / FRAMES_PER_SECOND,
            value: values[kept[i]],
            slope_in: if i > 0 { slope(kept[i - 1], kept[i]) } else { 0.0 },
            slope_out: kept.get(i + 1).map_or(0.0, |next| slope(kept[i], *next)),
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use audio_native::ffx::name_hash;

    fn blob(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut out = b"__ffx\x00\x00".to_vec();
        out.push(kind);
        out.extend_from_slice(&((16 + body.len()) as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(body);
        out
    }

    pub(crate) fn actor(skeleton: u64, names: &[&str]) -> Vec<u8> {
        let mut body = vec![0u8; 8];
        body.extend_from_slice(&skeleton.to_le_bytes());
        body.extend_from_slice(&(names.len() as u16).to_le_bytes());
        body.extend_from_slice(&[0xFF; 6]);
        for name in names {
            body.extend_from_slice(&name_hash(name).to_le_bytes());
            body.extend_from_slice(&0f32.to_le_bytes());
            body.extend_from_slice(&1f32.to_le_bytes());
        }
        blob(1, &body)
    }

    pub(crate) fn anim(skeleton: u64, keys: &[(f32, i16, u16)]) -> Vec<u8> {
        let mut body = vec![0u8; 8];
        body.extend_from_slice(&skeleton.to_le_bytes());
        body.extend_from_slice(&(keys.len() as u32).to_le_bytes());
        for &(time, value, curve) in keys {
            body.extend_from_slice(&time.to_le_bytes());
            body.extend_from_slice(&value.to_le_bytes());
            body.extend_from_slice(&[0; 4]);
            body.extend_from_slice(&curve.to_le_bytes());
        }
        blob(3, &body)
    }

    /// Channel 5 is the phoneme AA, 43 the left eye's blink.
    #[test]
    fn a_phoneme_line_opens_the_jaw_and_blinks_on_starfields_curves() {
        let dir = tempfile::tempdir().unwrap();
        for rel in ACTORS {
            std::fs::create_dir_all(dir.path().join(rel).parent().unwrap()).unwrap();
            std::fs::write(dir.path().join(rel), actor(7, &["other", "jawOpen", "eyeClosedL", "lipPucker"])).unwrap();
        }
        let faces = FaceWriter::load(|rel| Some(dir.path().join(rel))).unwrap();
        let frames = 9;
        let mut lip = Lip { kind: audio_native::lip::TARGETED_KIND, first_frame: -3, targets: FO4_TARGETS, frames, weights: vec![0.0; 60 * frames as usize] };
        for frame in 0..frames as usize {
            lip.weights[frame * 60 + 5] = 1.0 - (frame as f32 - 4.0).abs() / 4.0;
            lip.weights[frame * 60 + 43] = f32::from(u8::from(frame == 6));
        }
        let anim = Anim::parse(&faces.convert(&lip, false, "line").unwrap()).unwrap();
        assert_eq!((anim.skeleton, anim.curves.keys().copied().collect::<Vec<_>>()), (7, vec![1, 2]));
        assert_eq!(anim.curves[&1].len(), 3, "two straight segments");
        for frame in 0..frames as usize {
            let time = (frame as f32 - 3.0) / 30.0;
            assert!((anim.sample(1, time) - 0.55 * lip.weights[frame * 60 + 5]).abs() < 0.01, "{frame}");
        }
        assert!((anim.sample(2, 0.1) - 1.0).abs() < 0.01);
    }

    fn morph(name: &str) -> usize {
        super::super::face::sf_morph::lip_channel_index(name).unwrap()
    }

    #[test]
    fn facs_curves_land_on_their_fo4_morph_channels() {
        let names = ["eyeClosedL", "jawOpen", "lipPress", "lipZipperL", "jawRight"];
        let converter = LipConverter::from_actors(&actor(1, &names), &actor(2, &names)).unwrap();
        let bytes = anim(1, &[(-0.2, 0, 1), (0.5, 256, 1), (0.0, 64, 2), (0.0, 128, 3), (0.1, 300, 0), (0.0, 32, 4)]);
        let lip = converter.convert(&bytes, true).unwrap();
        assert_eq!((lip.first_frame, lip.frames, lip.channels), (-6, 22, PCAP_CHANNELS));
        let at = |frame: i32, name: &str| lip.weights[(frame - lip.first_frame) as usize * lip.channels as usize + morph(name)];
        assert_eq!(at(-6, "JawOpen"), 0.0);
        assert_eq!(at(15, "JawOpen"), 1.0);
        assert!(at(5, "JawOpen") > 0.3 && at(5, "JawOpen") < 0.9);
        assert_eq!(at(0, "StickyLips"), 0.5);
        assert_eq!(at(3, "LUprLidDn"), 1.0, "clamped to 1");
        assert_eq!(at(0, "RJaw"), 0.125);
        assert_eq!(at(0, "LJaw"), 0.0);
        assert_eq!(at(0, "BrowSqueeze"), 0.0);
        assert!(PcapLip::parse(&lip.to_bytes()).is_ok());
    }

    #[test]
    fn unknown_skeleton_falls_back_to_the_voice_type_sex() {
        let converter = LipConverter::from_actors(&actor(1, &["jawOpen"]), &actor(2, &["eyeClosedL", "jawOpen"])).unwrap();
        let bytes = anim(9, &[(0.0, 256, 1)]);
        let female = converter.convert(&bytes, true).unwrap();
        let male = converter.convert(&bytes, false).unwrap();
        assert_eq!(female.weights[morph("JawOpen")], 1.0);
        assert_eq!(male.weights[morph("JawOpen")], 0.0);
        assert!(converter.convert(&anim(1, &[]), false).is_err());
    }
}
