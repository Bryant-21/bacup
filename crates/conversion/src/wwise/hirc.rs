//! Read side of Starfield's Wwise banks (version 140): each HIRC Sound and container with its direct parent.
//! Random and sequence containers play one child per post, which FO4 matches by listing every child in the SNDR.
//! Blend containers play all children at once, which one descriptor cannot, so [`HircIndex::dominant_blend_layers`] keeps the heaviest.

use std::path::Path;

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use super::bnk::{chunks, hirc_objects};

pub const HIRC_SOUND: u8 = 2;
pub const HIRC_RANDOM_SEQUENCE: u8 = 5;
pub const HIRC_SWITCH: u8 = 6;
pub const HIRC_ACTOR_MIXER: u8 = 7;
pub const HIRC_BLEND: u8 = 9;

/// `AkBankSourceData` after the object id: plugin id, stream type, source id, in-memory size, source bits.
const SOUND_SOURCE_LEN: usize = 14;
const SOUND_SOURCE_ID_AT: usize = 9;
/// `NodeInitialFxParams` entry: fx index, fx id, share set, rendered.
const FX_ENTRY_LEN: usize = 7;
/// `NodeMetadataFxParams` entry: fx index, fx id, share set.
const METADATA_FX_ENTRY_LEN: usize = 6;

/// `CAkRanSeqCntr` fields just before its children list: loop count, loop min/max modifiers (u16 each),
/// transition time and its min/max modifiers (f32 ms), avoid-repeat count (u16), transition mode, random
/// mode, mode and the flag byte.
const RANSEQ_TAIL_LEN: usize = 24;
const RANSEQ_CONTINUOUS: u8 = 0x08;
const TRANSITION_DELAY: u8 = 3;
const TRANSITION_TRIGGER_RATE: u8 = 5;

#[derive(Debug, Default)]
pub struct HircIndex {
    /// Object id -> (HIRC type, direct parent id; 0 at the top or when the parent lives outside the bank).
    nodes: FxHashMap<u32, (u8, u32)>,
    sounds_by_media: FxHashMap<u32, SmallVec<[u32; 2]>>,
    /// Random/sequence container bodies, read by [`HircIndex::resolve_schedules`] once every child is known.
    pending_containers: Vec<(u32, Vec<u8>)>,
    /// Containers that play their children one after another forever with a random gap: seconds (min, max).
    schedules: FxHashMap<u32, (f32, f32)>,
}

/// The gap a `CAkRanSeqCntr` leaves between children when it loops forever in continuous mode with a delay or trigger
/// rate. The fields sit right before the children list, found by its count and ids, so the node parameters before them need no parsing.
fn container_schedule(body: &[u8], children: &[u32]) -> Option<(f32, f32)> {
    let count = u32::try_from(children.len()).ok().filter(|count| *count > 0)?;
    let list_len = 4 + 4 * children.len();
    let at = (RANSEQ_TAIL_LEN + 4..=body.len().checked_sub(list_len)?).rev().find(|&at| {
        body[at..at + 4] == count.to_le_bytes()
            && body[at + 4..at + list_len].chunks_exact(4).all(|id| children.contains(&u32::from_le_bytes(id.try_into().unwrap())))
    })?;
    let tail = &body[at - RANSEQ_TAIL_LEN..at];
    let u16_at = |i: usize| u16::from_le_bytes([tail[i], tail[i + 1]]);
    let f32_at = |i: usize| f32::from_le_bytes(tail[i..i + 4].try_into().unwrap());
    let (loop_count, time, time_min, time_max) = (u16_at(0), f32_at(6), f32_at(10), f32_at(14));
    let (transition, flags) = (tail[20], tail[23]);
    let scheduled = loop_count == 0
        && flags & RANSEQ_CONTINUOUS != 0
        && matches!(transition, TRANSITION_DELAY | TRANSITION_TRIGGER_RATE);
    let (min, max) = (((time + time_min) / 1000.0).max(0.0), ((time + time_max) / 1000.0).max(0.0));
    (scheduled && max > 0.0 && max.is_finite()).then_some((min, max))
}

/// The direct parent id of a Sound or container body (`NodeBaseParams`): fx block, metadata-fx block,
/// override-attachment byte, output bus, then the parent.
fn direct_parent(kind: u8, body: &[u8]) -> Option<u32> {
    let mut at = 4 + if kind == HIRC_SOUND { SOUND_SOURCE_LEN } else { 0 };
    let fx = usize::from(*body.get(at + 1)?);
    at += 2 + if fx > 0 { 1 + fx * FX_ENTRY_LEN } else { 0 };
    let metadata = usize::from(*body.get(at + 1)?);
    at += 2 + metadata * METADATA_FX_ENTRY_LEN + 1 + 4;
    Some(u32::from_le_bytes(body.get(at..at + 4)?.try_into().ok()?))
}

impl HircIndex {
    /// Adds one bank's Sounds and containers; other chunks and object types are skipped.
    pub fn add_bank(&mut self, bytes: &[u8]) -> Result<(), String> {
        for (tag, body) in chunks(bytes)? {
            if &tag != b"HIRC" {
                continue;
            }
            for (kind, object) in hirc_objects(body)? {
                if !matches!(kind, HIRC_SOUND | HIRC_RANDOM_SEQUENCE | HIRC_SWITCH | HIRC_ACTOR_MIXER | HIRC_BLEND) {
                    continue;
                }
                let id = u32::from_le_bytes(object[..4].try_into().unwrap());
                let Some(parent) = direct_parent(kind, object) else { continue };
                self.nodes.insert(id, (kind, parent));
                if kind == HIRC_RANDOM_SEQUENCE {
                    self.pending_containers.push((id, object.to_vec()));
                }
                if kind == HIRC_SOUND {
                    if let Some(media) = object.get(SOUND_SOURCE_ID_AT..SOUND_SOURCE_ID_AT + 4) {
                        let media = u32::from_le_bytes(media.try_into().unwrap());
                        let sounds = self.sounds_by_media.entry(media).or_default();
                        if !sounds.contains(&id) {
                            sounds.push(id);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn load_dir(dir: &Path) -> Result<Self, String> {
        let mut index = Self::default();
        let entries = source_vfs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for path in entries {
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("bnk")) {
                let bytes = source_vfs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                index.add_bank(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
        index.resolve_schedules();
        Ok(index)
    }

    pub fn resolve_schedules(&mut self) {
        let mut children: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for (&id, &(_, parent)) in &self.nodes {
            if parent != 0 {
                children.entry(parent).or_default().push(id);
            }
        }
        for (id, body) in std::mem::take(&mut self.pending_containers) {
            if let Some(schedule) = children.get(&id).and_then(|kids| container_schedule(&body, kids)) {
                self.schedules.insert(id, schedule);
            }
        }
    }

    /// The (min, max) seconds between plays when `media` plays through a container that spaces its children with a random
    /// gap (a one-shot sweetener, not a continuous bed). None when unknown or there is no such gap.
    pub fn repeat_gap(&self, media: u32) -> Option<(f32, f32)> {
        self.chains(media).iter().find_map(|chain| chain.iter().skip(1).find_map(|id| self.schedules.get(id).copied()))
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn kind(&self, id: u32) -> Option<u8> {
        self.nodes.get(&id).map(|n| n.0)
    }

    /// Leaf-first ancestor chains (Sound, its container, ..) of every Sound playing `media`.
    fn chains(&self, media: u32) -> SmallVec<[SmallVec<[u32; 8]>; 2]> {
        let mut out = SmallVec::new();
        for &sound in self.sounds_by_media.get(&media).into_iter().flatten() {
            let mut chain: SmallVec<[u32; 8]> = SmallVec::new();
            let mut at = sound;
            while at != 0 && !chain.contains(&at) {
                let Some(&(_, parent)) = self.nodes.get(&at) else { break };
                chain.push(at);
                at = parent;
            }
            out.push(chain);
        }
        out
    }

    /// The subset of an event's `media` one FO4 descriptor should list: under every blend container the media reach through two
    /// or more of its children, only the child whose media weigh most (`weight`, e.g. file size) stays. Outer blends decide first.
    /// Media the banks do not know, and media outside any blend, stay. Order is kept.
    pub fn dominant_blend_layers(&self, media: &[u32], weight: impl Fn(u32) -> u64) -> Vec<u32> {
        let chains: Vec<(u32, SmallVec<[SmallVec<[u32; 8]>; 2]>)> = media.iter().map(|&m| (m, self.chains(m))).collect();
        let mut blends: Vec<(usize, u32)> = Vec::new();
        for (_, cs) in &chains {
            for chain in cs {
                for (i, id) in chain.iter().enumerate() {
                    if self.kind(*id) == Some(HIRC_BLEND) && i > 0 {
                        let depth = chain.len() - i;
                        if !blends.iter().any(|(_, b)| b == id) {
                            blends.push((depth, *id));
                        }
                    }
                }
            }
        }
        blends.sort_unstable();
        let mut kept: Vec<bool> = vec![true; chains.len()];
        for (_, blend) in blends {
            let child_of = |cs: &SmallVec<[SmallVec<[u32; 8]>; 2]>| cs.iter().find_map(|c| c.iter().position(|x| *x == blend).map(|i| c[i - 1]));
            let mut totals: Vec<(u32, u64)> = Vec::new();
            for (i, (m, cs)) in chains.iter().enumerate() {
                if !kept[i] {
                    continue;
                }
                if let Some(child) = child_of(cs) {
                    match totals.iter_mut().find(|(c, _)| *c == child) {
                        Some(t) => t.1 += weight(*m),
                        None => totals.push((child, weight(*m))),
                    }
                }
            }
            if totals.len() < 2 {
                continue;
            }
            let dominant = totals.iter().max_by_key(|(c, w)| (*w, std::cmp::Reverse(*c))).map(|(c, _)| *c).unwrap();
            for (i, (_, cs)) in chains.iter().enumerate() {
                if kept[i] && child_of(cs).is_some_and(|c| c != dominant) {
                    kept[i] = false;
                }
            }
        }
        media.iter().zip(kept).filter(|(_, k)| *k).map(|(m, _)| *m).collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn object(kind: u8, id: u32, parent: u32, media: Option<u32>) -> Vec<u8> {
        object_with_tail(kind, id, parent, media, &[])
    }

    pub(crate) fn container(id: u32, parent: u32, loops: u16, time: [f32; 3], transition: u8, flags: u8, children: &[u32]) -> Vec<u8> {
        let mut tail = Vec::new();
        for value in [loops, 0, 0] {
            tail.extend_from_slice(&value.to_le_bytes());
        }
        for value in time {
            tail.extend_from_slice(&value.to_le_bytes());
        }
        tail.extend_from_slice(&[0, 0, transition, 0, 0, flags]);
        tail.extend_from_slice(&(children.len() as u32).to_le_bytes());
        children.iter().for_each(|child| tail.extend_from_slice(&child.to_le_bytes()));
        tail.extend_from_slice(&(children.len() as u16).to_le_bytes());
        children.iter().for_each(|child| tail.extend_from_slice(&[child.to_le_bytes(), 50_000u32.to_le_bytes()].concat()));
        object_with_tail(HIRC_RANDOM_SEQUENCE, id, parent, None, &tail)
    }

    fn object_with_tail(kind: u8, id: u32, parent: u32, media: Option<u32>, tail: &[u8]) -> Vec<u8> {
        let mut body = id.to_le_bytes().to_vec();
        if let Some(media) = media {
            body.extend_from_slice(&0x0004_0001u32.to_le_bytes());
            body.push(2);
            body.extend_from_slice(&media.to_le_bytes());
            body.extend_from_slice(&[0; 5]);
        }
        body.extend_from_slice(&[0, 1, 0, 0, 0xAA, 0xAA, 0xAA, 0xAA, 0, 0, 0, 0, 0, 0xBB, 0xBB, 0xBB, 0xBB]);
        body.extend_from_slice(&parent.to_le_bytes());
        body.extend_from_slice(&[0; 12]);
        body.extend_from_slice(tail);
        let mut out = vec![kind];
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }

    pub(crate) fn bank(objects: &[Vec<u8>]) -> Vec<u8> {
        let mut hirc = (objects.len() as u32).to_le_bytes().to_vec();
        for o in objects {
            hirc.extend_from_slice(o);
        }
        let mut out = b"BKHD".to_vec();
        out.extend_from_slice(&24u32.to_le_bytes());
        out.extend_from_slice(&[0; 24]);
        out.extend_from_slice(b"HIRC");
        out.extend_from_slice(&(hirc.len() as u32).to_le_bytes());
        out.extend(hirc);
        out
    }

    /// Blend 100 { random 10 { 1, 2 }, random 20 { 3 } }, random 30 { 4, 5 } beside it, 6 unknown.
    #[test]
    fn blends_keep_their_heaviest_layer_and_random_children_all_stay() {
        let mut index = HircIndex::default();
        index
            .add_bank(&bank(&[
                object(HIRC_BLEND, 100, 0, None),
                object(HIRC_RANDOM_SEQUENCE, 10, 100, None),
                object(HIRC_RANDOM_SEQUENCE, 20, 100, None),
                object(HIRC_RANDOM_SEQUENCE, 30, 0, None),
                object(HIRC_SOUND, 1001, 10, Some(1)),
                object(HIRC_SOUND, 1002, 10, Some(2)),
                object(HIRC_SOUND, 1003, 20, Some(3)),
                object(HIRC_SOUND, 1004, 30, Some(4)),
                object(HIRC_SOUND, 1005, 30, Some(5)),
            ]))
            .unwrap();
        assert_eq!(index.node_count(), 9);
        let weight = |m: u32| [0, 10, 10, 50, 1, 1, 1][m as usize];
        assert_eq!(index.dominant_blend_layers(&[1, 2, 3, 4, 5, 6], weight), vec![3, 4, 5, 6], "layer 20 outweighs 10");
        assert_eq!(index.dominant_blend_layers(&[1, 2, 4], weight), vec![1, 2, 4], "one layer reached: nothing to choose");
    }

    #[test]
    fn continuous_delay_containers_give_their_gap_and_beds_give_none() {
        let mut index = HircIndex::default();
        index
            .add_bank(&bank(&[
                container(10, 0, 0, [10_000.0, -2_500.0, 7_500.0], TRANSITION_DELAY, 0x1A, &[1001, 1002]),
                container(20, 0, 0, [2_000.0, 0.0, 3_000.0], TRANSITION_TRIGGER_RATE, 0x08, &[1003]),
                // A crossfaded bed, a one-shot pick and a step container stay unscheduled.
                container(30, 0, 0, [1_000.0, 0.0, 0.0], 1, 0x08, &[1004]),
                container(40, 0, 1, [10_000.0, 0.0, 0.0], TRANSITION_DELAY, 0x08, &[1005]),
                container(50, 0, 0, [10_000.0, 0.0, 0.0], TRANSITION_DELAY, 0x00, &[1006]),
                object(HIRC_SOUND, 1001, 10, Some(1)),
                object(HIRC_SOUND, 1002, 10, Some(2)),
                object(HIRC_SOUND, 1003, 20, Some(3)),
                object(HIRC_SOUND, 1004, 30, Some(4)),
                object(HIRC_SOUND, 1005, 40, Some(5)),
                object(HIRC_SOUND, 1006, 50, Some(6)),
            ]))
            .unwrap();
        index.resolve_schedules();
        assert_eq!(index.repeat_gap(1), Some((7.5, 17.5)));
        assert_eq!(index.repeat_gap(3), Some((2.0, 5.0)));
        for unscheduled in [4, 5, 6, 7] {
            assert_eq!(index.repeat_gap(unscheduled), None, "media {unscheduled}");
        }
    }
}
