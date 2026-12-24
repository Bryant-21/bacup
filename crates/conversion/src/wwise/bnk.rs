//! Native Wwise soundbank (`.bnk`, bank version 140) writer, and a reader for the object subset it writes.
//! Layout: `docs/RE/wwise_native_spec.md` §3. A bank is `BKHD` + `HIRC`; every Sound is streamed, so no
//! `DIDX`/`DATA`.

pub const BANK_VERSION: u32 = 140;
/// `FNV1_32("sfx")`.
pub const LANGUAGE_SFX: u32 = 393_239_870;
const PROJECT_ID: u32 = 0x1A4B;

pub const PLUGIN_PCM: u32 = 0x0001_0001;
const STREAMED: u8 = 2;
pub const ACTION_PLAY: u16 = 0x0403;
pub const ACTION_STOP: u16 = 0x0103;
const FADE_CURVE: u8 = 4;
const STOP_BITS: u8 = 6;
const ADV_PARAMS: [u8; 6] = [0, 1, 0, 0, 0, 0];

pub const PROP_TRANSITION_TIME: u8 = 0x10;
pub const PROP_LOOP_COUNT: u8 = 0x3A;
pub const PROP_ATTENUATION: u8 = 0x46;

const TYPE_SOUND: u8 = 2;
const TYPE_ACTION: u8 = 3;
const TYPE_EVENT: u8 = 4;
const TYPE_ACTOR_MIXER: u8 = 7;

/// Vanilla attenuation `0x34CFF4B3` (30 m), shipped in SFBGS004 and used across Starfield_AMB: type, size, body.
pub const ATTENUATION_30M_ID: u32 = 0x34CF_F4B3;
pub const ATTENUATION_30M: [u8; 150] = [
    0x0e, 0x91, 0x00, 0x00, 0x00, 0xb3, 0xf4, 0xcf, 0x34, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0xff, 0xff, 0x03, 0x02,
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x40, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x41, 0x00, 0x00, 0x80, 0xbf, 0x04, 0x00, 0x00, 0x00, 0x00, 0x03,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00, 0x6e, 0x34, 0x42, 0x40, 0x00, 0x00, 0x00,
    0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x41, 0x00, 0x00, 0x0c, 0x42, 0x04, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00, 0x15, 0x74, 0x47, 0x40, 0x00, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x00, 0x00, 0xd3, 0x4d, 0xc4, 0x40, 0x00, 0x00, 0x70, 0x41, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x41,
    0x00, 0x00, 0x0c, 0x42, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// NodeBaseParams with no FX, metadata, ranged props, aux sends, states or RTPCs (§3.3).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NodeBase {
    pub override_bus: u32,
    pub parent: u32,
    pub node_bits: u8,
    /// `(prop id, raw 32-bit value)`, written ids first, then values.
    pub props: Vec<(u8, u32)>,
    pub positioning: u8,
    /// Written only when `positioning & 2`.
    pub bits3d: u8,
    pub aux_bits: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Object {
    Sound { id: u32, plugin_id: u32, media_id: u32, in_memory_size: u32, node: NodeBase },
    ActorMixer { id: u32, node: NodeBase, children: Vec<u32> },
    /// `bank_id` is written for Play actions only.
    Action { id: u32, action_type: u16, target: u32, props: Vec<(u8, u32)>, bank_id: u32 },
    Event { id: u32, actions: Vec<u32> },
    /// Any other object, body verbatim (starts with its id).
    Raw { kind: u8, body: Vec<u8> },
}

impl Object {
    pub fn id(&self) -> u32 {
        match self {
            Object::Sound { id, .. } | Object::ActorMixer { id, .. } | Object::Action { id, .. } | Object::Event { id, .. } => *id,
            Object::Raw { body, .. } => u32::from_le_bytes(body[..4].try_into().unwrap()),
        }
    }

    fn kind_and_body(&self) -> (u8, Vec<u8>) {
        let mut b = Vec::new();
        let kind = match self {
            Object::Sound { id, plugin_id, media_id, in_memory_size, node } => {
                put32(&mut b, *id);
                put32(&mut b, *plugin_id);
                b.push(STREAMED);
                put32(&mut b, *media_id);
                put32(&mut b, *in_memory_size);
                b.push(0);
                write_node(&mut b, node);
                TYPE_SOUND
            }
            Object::ActorMixer { id, node, children } => {
                put32(&mut b, *id);
                write_node(&mut b, node);
                let mut sorted = children.clone();
                sorted.sort_unstable();
                put32(&mut b, sorted.len() as u32);
                sorted.iter().for_each(|c| put32(&mut b, *c));
                TYPE_ACTOR_MIXER
            }
            Object::Action { id, action_type, target, props, bank_id } => {
                put32(&mut b, *id);
                b.extend_from_slice(&action_type.to_le_bytes());
                put32(&mut b, *target);
                b.push(0);
                write_props(&mut b, props);
                b.push(0);
                b.push(FADE_CURVE);
                if action_type >> 8 == ACTION_PLAY >> 8 {
                    put32(&mut b, *bank_id);
                } else {
                    b.extend_from_slice(&[STOP_BITS, 0]);
                }
                TYPE_ACTION
            }
            Object::Event { id, actions } => {
                put32(&mut b, *id);
                b.push(var_u8(actions.len()));
                actions.iter().for_each(|a| put32(&mut b, *a));
                TYPE_EVENT
            }
            Object::Raw { kind, body } => {
                b.extend_from_slice(body);
                *kind
            }
        };
        (kind, b)
    }
}

fn put32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}

/// A Wwise var-int below 128 is one byte; nothing this writer emits needs more.
fn var_u8(n: usize) -> u8 {
    assert!(n < 128, "Wwise var-int {n} needs more than one byte");
    n as u8
}

fn write_props(b: &mut Vec<u8>, props: &[(u8, u32)]) {
    b.push(var_u8(props.len()));
    props.iter().for_each(|(id, _)| b.push(*id));
    props.iter().for_each(|(_, v)| put32(b, *v));
}

fn write_node(b: &mut Vec<u8>, n: &NodeBase) {
    b.extend_from_slice(&[0, 0, 0, 0, 0]);
    put32(b, n.override_bus);
    put32(b, n.parent);
    b.push(n.node_bits);
    write_props(b, &n.props);
    b.push(0);
    b.push(n.positioning);
    if n.positioning & 2 != 0 {
        assert!((n.positioning >> 5) & 3 == 0, "automated 3D paths are not written");
        b.push(n.bits3d);
    }
    assert!(n.aux_bits & 8 == 0, "aux bus sends are not written");
    b.push(n.aux_bits);
    put32(b, 0);
    b.extend_from_slice(&ADV_PARAMS);
    b.extend_from_slice(&[0, 0, 0, 0]);
}

pub fn write_bank(bank_id: u32, objects: &[Object]) -> Vec<u8> {
    let mut hirc = Vec::new();
    put32(&mut hirc, objects.len() as u32);
    for object in objects {
        let (kind, body) = object.kind_and_body();
        hirc.push(kind);
        put32(&mut hirc, body.len() as u32);
        hirc.extend_from_slice(&body);
    }
    let mut out = Vec::with_capacity(32 + 8 + hirc.len());
    out.extend_from_slice(b"BKHD");
    put32(&mut out, 24);
    for v in [BANK_VERSION, bank_id, LANGUAGE_SFX, 0x10, PROJECT_ID, 0] {
        put32(&mut out, v);
    }
    out.extend_from_slice(b"HIRC");
    put32(&mut out, hirc.len() as u32);
    out.extend_from_slice(&hirc);
    out
}

/// `(tag, body)` of each top-level chunk.
pub fn chunks(bytes: &[u8]) -> Result<Vec<([u8; 4], &[u8])>, String> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let header = bytes.get(at..at + 8).ok_or("truncated bank chunk header")?;
        let size = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        let body = bytes.get(at + 8..at + 8 + size).ok_or("truncated bank chunk")?;
        out.push((header[..4].try_into().unwrap(), body));
        at += 8 + size;
    }
    Ok(out)
}

/// `(type, body)` of each HIRC object.
pub fn hirc_objects(hirc: &[u8]) -> Result<Vec<(u8, &[u8])>, String> {
    let count = u32::from_le_bytes(hirc.get(..4).ok_or("short HIRC")?.try_into().unwrap());
    let mut at = 4;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let header = hirc.get(at..at + 5).ok_or("truncated HIRC object header")?;
        let size = u32::from_le_bytes(header[1..5].try_into().unwrap()) as usize;
        let body = hirc.get(at + 5..at + 5 + size).filter(|b| b.len() >= 4).ok_or("truncated HIRC object")?;
        out.push((header[0], body));
        at += 5 + size;
    }
    Ok(out)
}

/// Every HIRC object id in a bank (any chunk layout).
pub fn hirc_ids(bytes: &[u8]) -> Result<Vec<u32>, String> {
    let mut ids = Vec::new();
    for (tag, body) in chunks(bytes)? {
        if &tag == b"HIRC" {
            ids.extend(hirc_objects(body)?.iter().map(|(_, b)| u32::from_le_bytes(b[..4].try_into().unwrap())));
        }
    }
    Ok(ids)
}

/// A `BKHD`+`HIRC` bank as `(bank id, objects)`; objects outside the written subset come back as `Raw`.
pub fn read_bank(bytes: &[u8]) -> Result<(u32, Vec<Object>), String> {
    let chunks = chunks(bytes)?;
    let [(bkhd_tag, bkhd), (hirc_tag, hirc)] = chunks.as_slice() else {
        return Err(format!("expected BKHD + HIRC, got {} chunks", chunks.len()));
    };
    if bkhd_tag != b"BKHD" || hirc_tag != b"HIRC" || bkhd.len() != 24 {
        return Err("expected a 24-byte BKHD then HIRC".into());
    }
    let bank_id = u32::from_le_bytes(bkhd[4..8].try_into().unwrap());
    let objects = hirc_objects(hirc)?
        .into_iter()
        .map(|(kind, body)| parse_object(kind, body).unwrap_or_else(|| Object::Raw { kind, body: body.to_vec() }))
        .collect();
    Ok((bank_id, objects))
}

struct Cursor<'a> {
    b: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.at)?;
        self.at += 1;
        Some(v)
    }
    fn u16(&mut self) -> Option<u16> {
        let v = u16::from_le_bytes(self.b.get(self.at..self.at + 2)?.try_into().ok()?);
        self.at += 2;
        Some(v)
    }
    fn u32(&mut self) -> Option<u32> {
        let v = u32::from_le_bytes(self.b.get(self.at..self.at + 4)?.try_into().ok()?);
        self.at += 4;
        Some(v)
    }
    fn zero(&mut self) -> Option<()> {
        (self.u8()? == 0).then_some(())
    }
    fn props(&mut self) -> Option<Vec<(u8, u32)>> {
        let n = self.u8()?;
        if n >= 128 {
            return None;
        }
        let ids: Vec<u8> = (0..n).map(|_| self.u8()).collect::<Option<_>>()?;
        ids.into_iter().map(|id| Some((id, self.u32()?))).collect()
    }
    fn node(&mut self) -> Option<NodeBase> {
        (0..5).try_for_each(|_| self.zero())?;
        let override_bus = self.u32()?;
        let parent = self.u32()?;
        let node_bits = self.u8()?;
        let props = self.props()?;
        self.zero()?;
        let positioning = self.u8()?;
        let bits3d = if positioning & 2 != 0 && (positioning >> 5) & 3 == 0 { self.u8()? } else if positioning & 2 != 0 { return None } else { 0 };
        let aux_bits = self.u8()?;
        if aux_bits & 8 != 0 || self.u32()? != 0 {
            return None;
        }
        let adv: Vec<u8> = (0..6).map(|_| self.u8()).collect::<Option<_>>()?;
        if adv != ADV_PARAMS {
            return None;
        }
        (0..2).try_for_each(|_| self.zero())?;
        (self.u16()? == 0).then_some(NodeBase { override_bus, parent, node_bits, props, positioning, bits3d, aux_bits })
    }
}

fn parse_object(kind: u8, body: &[u8]) -> Option<Object> {
    let mut c = Cursor { b: body, at: 0 };
    let id = c.u32()?;
    let object = match kind {
        TYPE_SOUND => {
            let plugin_id = c.u32()?;
            if c.u8()? != STREAMED || plugin_id & 0xF == 2 {
                return None;
            }
            let media_id = c.u32()?;
            let in_memory_size = c.u32()?;
            c.zero()?;
            Object::Sound { id, plugin_id, media_id, in_memory_size, node: c.node()? }
        }
        TYPE_ACTOR_MIXER => {
            let node = c.node()?;
            let children: Vec<u32> = (0..c.u32()?).map(|_| c.u32()).collect::<Option<_>>()?;
            if !children.is_sorted() {
                return None;
            }
            Object::ActorMixer { id, node, children }
        }
        TYPE_ACTION => {
            let action_type = c.u16()?;
            let target = c.u32()?;
            c.zero()?;
            let props = c.props()?;
            c.zero()?;
            if c.u8()? != FADE_CURVE {
                return None;
            }
            let bank_id = match action_type >> 8 {
                0x04 => c.u32()?,
                0x01 if c.u8()? == STOP_BITS && c.u8()? == 0 => 0,
                _ => return None,
            };
            Object::Action { id, action_type, target, props, bank_id }
        }
        TYPE_EVENT => {
            let n = c.u8()?;
            if n >= 128 {
                return None;
            }
            Object::Event { id, actions: (0..n).map(|_| c.u32()).collect::<Option<_>>()? }
        }
        _ => return None,
    };
    (c.at == body.len()).then_some(object)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wwise::encode::fnv1_32;


    #[test]
    fn fnv1_ids_match_vanilla_names() {
        for (name, id) in [
            ("sfx", 393239870),
            ("SFBGS004", 2344192834),
            ("Fallout4_SF", 3768386522),
            ("Bus_AMB", 17439960),
            ("Bus_MUS_Score", 3384531126),
            ("Bus_DRS", 4195508233),
            ("SFBGS003_AMB__Bathroom_Stop", 3824836995),
        ] {
            assert_eq!(fnv1_32(name), id, "{name}");
        }
    }

    #[test]
    fn rebuilds_sfbgs004_bank_byte_for_byte() {
        let Some(bytes) = crate::wwise::vanilla_soundbank_file("2344192834.bnk") else {
            eprintln!("skipped: no extracted Starfield sound/soundbanks/2344192834.bnk");
            return;
        };
        let attenuation_80m = hirc_objects(chunks(&bytes).unwrap()[1].1).unwrap()[0].1.to_vec();
        let f = |v: f32| v.to_bits();
        let objects = vec![
            Object::Raw { kind: 14, body: attenuation_80m },
            Object::Raw { kind: ATTENUATION_30M[0], body: ATTENUATION_30M[5..].to_vec() },
            Object::Sound {
                id: 0x3C87_1F30,
                plugin_id: 0x0004_0001,
                media_id: 447_378_573,
                in_memory_size: 1317,
                node: NodeBase {
                    parent: 0x1557_2285,
                    node_bits: 2,
                    props: vec![(0x00, f(-96.0)), (0x07, f(70.0)), (0x08, f(-20.0)), (0x17, f(-6.0))],
                    aux_bits: 2,
                    ..NodeBase::default()
                },
            },
            Object::ActorMixer {
                id: 0x1557_2285,
                node: NodeBase {
                    override_bus: fnv1_32("bus_veh_pc"),
                    props: vec![(PROP_ATTENUATION, 0x03AE_B6EA)],
                    positioning: 3,
                    bits3d: 9,
                    ..NodeBase::default()
                },
                children: vec![0x3C87_1F30],
            },
            Object::Action { id: 0x38E1_45D0, action_type: ACTION_PLAY, target: 0x3C87_1F30, props: vec![], bank_id: 2_344_192_834 },
            Object::Event { id: fnv1_32("SFBGS004_CreationsVehicle_Dummy"), actions: vec![0x38E1_45D0] },
        ];
        assert_eq!(write_bank(fnv1_32("SFBGS004"), &objects), bytes);
        let (bank_id, parsed) = read_bank(&bytes).unwrap();
        assert_eq!((bank_id, parsed), (2_344_192_834, objects), "the reader parses back the modelled objects");
    }

    #[test]
    fn modelled_vanilla_objects_reencode_exactly() {
        for name in ["2344192834.bnk", "2344192837.bnk"] {
            let Some(bytes) = crate::wwise::vanilla_soundbank_file(name) else {
                eprintln!("skipped: no extracted {name}");
                return;
            };
            let (bank_id, objects) = read_bank(&bytes).unwrap();
            assert_eq!(write_bank(bank_id, &objects), bytes, "{name}");
            let modelled = objects.iter().filter(|o| !matches!(o, Object::Raw { .. })).count();
            assert!(modelled > 0, "{name}: no object modelled");
            if name == "2344192837.bnk" {
                let stop = objects.iter().find(|o| o.id() == 0x15E2_9748).unwrap();
                assert_eq!(stop, &Object::Action { id: 0x15E2_9748, action_type: ACTION_STOP, target: 0x0C80_DCAD, props: vec![(PROP_TRANSITION_TIME, 1500)], bank_id: 0 });
            }
        }
    }
}
