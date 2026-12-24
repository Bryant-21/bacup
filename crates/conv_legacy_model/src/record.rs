//! `Record` holds decoded, typed `FieldValue`s produced by `read_record`; it is distinct from `ParsedRecord`, the raw
//! byte-sliced form the ESP I/O layer uses.

use crate::ids::{FormKey, SigCode, SubrecordSig};
use crate::sym::Sym;
use smallvec::SmallVec;

bitflags::bitflags! {
    /// A subset of the ESP record flags.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct RecordFlags: u32 {
        const DELETED             = 0x0000_0020;
        /// Border region; turns off AI.
        const BORDER_REGION       = 0x0000_0040;
        const TURN_OFF_FIRE       = 0x0000_0080;
        const CAST_SHADOWS        = 0x0000_0200;
        /// Persistent (an initially disabled reference requires it).
        const PERSISTENT          = 0x0000_0400;
        const INITIALLY_DISABLED  = 0x0000_0800;
        const IGNORED             = 0x0000_1000;
        const VISIBLE_WHEN_DISTANT = 0x0000_8000;
        const RANDOM_ANIM_START   = 0x0001_0000;
        /// Dangerous / off limits.
        const DANGEROUS           = 0x0002_0000;
        const COMPRESSED          = 0x0004_0000;
        const CANT_WAIT           = 0x0008_0000;
        const IS_MARKER           = 0x0080_0000;
    }
}

/// A decoded field value produced by the schema-driven source decoder.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    /// Subrecord existed but had no decodable content (zero-length, etc.).
    None,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f32),
    String(Sym),
    Bytes(SmallVec<[u8; 32]>),
    FormKey(FormKey),
    List(Vec<FieldValue>),
    Struct(Vec<(Sym, FieldValue)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldEntry {
    pub sig: SubrecordSig,
    pub value: FieldValue,
}

#[derive(Debug, Clone)]
pub struct Record {
    pub sig: SigCode,
    pub form_key: FormKey,
    /// Editor ID, if an EDID subrecord was present and decoded.
    pub eid: Option<Sym>,
    pub flags: RecordFlags,
    pub fields: SmallVec<[FieldEntry; 8]>,
    /// Non-fatal decode warnings (unknown codecs, truncated data, etc.).
    pub warnings: SmallVec<[Sym; 2]>,
}

impl Record {
    pub fn new(sig: SigCode, form_key: FormKey) -> Self {
        Record {
            sig,
            form_key,
            eid: None,
            flags: RecordFlags::empty(),
            fields: SmallVec::new(),
            warnings: SmallVec::new(),
        }
    }

    /// Reconciles each `CITC` (condition item count) with the `CTDA`/`CTDT` conditions actually present. Returns whether
    /// any `CITC` changed.
    ///
    /// Condition-dropping passes `retain` away `CTDA`s but leave `CITC`, and FO4 then evaluates phantom conditions off
    /// uninitialized memory (a region-music `MUST` track whose FO76-only condition was stripped null-derefs in the
    /// audio-manager update).
    ///
    /// Each `CITC` counts only its own group: the `CTDA`/`CTDT` rows right after it (skipping interleaved `CIS1`/`CIS2`),
    /// up to the next non-condition subrecord. A `SCEN` has per-action `CITC`s plus phase conditions under no `CITC`; a
    /// record-wide total would give a zero-condition action the phase count, and FO4 would read phantom conditions off
    /// the next action and crash.
    pub fn sync_condition_count(&mut self) -> bool {
        let len = self.fields.len();
        let mut changed = false;
        for i in 0..len {
            if self.fields[i].sig.0 != *b"CITC" {
                continue;
            }
            let mut count = 0u32;
            let mut j = i + 1;
            while j < len {
                match &self.fields[j].sig.0 {
                    b"CTDA" | b"CTDT" => count += 1,
                    b"CIS1" | b"CIS2" => {}
                    _ => break,
                }
                j += 1;
            }
            changed |= write_u32_field(&mut self.fields[i].value, count);
        }
        changed
    }
}

pub fn write_u32_field(field: &mut FieldValue, value: u32) -> bool {
    match field {
        FieldValue::Uint(n) => {
            let changed = *n != u64::from(value);
            *n = u64::from(value);
            changed
        }
        FieldValue::Int(n) => {
            let changed = *n != i64::from(value);
            *n = i64::from(value);
            changed
        }
        FieldValue::Bytes(bytes) if bytes.len() >= 4 => {
            let prev = u32::from_le_bytes(bytes[..4].try_into().unwrap());
            bytes[..4].copy_from_slice(&value.to_le_bytes());
            prev != value
        }
        FieldValue::Bytes(bytes) => {
            bytes.clear();
            bytes.extend_from_slice(&value.to_le_bytes());
            true
        }
        FieldValue::Struct(fields) => fields
            .first_mut()
            .map(|(_, first)| write_u32_field(first, value))
            .unwrap_or(false),
        other => {
            *other = FieldValue::Uint(u64::from(value));
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SubrecordSig;
    use crate::sym::StringInterner;

    fn null_form_key(interner: &StringInterner) -> FormKey {
        FormKey::parse("000000@test.esm", interner).unwrap()
    }

    fn sub(sig: &str, value: FieldValue) -> FieldEntry {
        FieldEntry {
            sig: SubrecordSig::from_str(sig).unwrap(),
            value,
        }
    }

    #[test]
    fn sync_condition_count_follows_dropped_ctda() {
        let mut interner = StringInterner::new();
        let fk = null_form_key(&mut interner);
        let mut r = Record::new(SigCode::from_str("MUST").unwrap(), fk);
        // CITC says 2 but only one CTDA survives: the post-drop state that crashed the FO4 audio update on a converted
        // region-music track.
        r.fields.push(sub("CITC", FieldValue::Uint(2)));
        r.fields.push(sub(
            "CTDA",
            FieldValue::Bytes(SmallVec::from_vec(vec![0u8; 32])),
        ));

        assert!(r.sync_condition_count(), "CITC 2 -> 1 is a change");
        let citc = r.fields.iter().find(|e| e.sig.0 == *b"CITC").unwrap();
        assert_eq!(citc.value, FieldValue::Uint(1));
        assert!(!r.sync_condition_count(), "second pass is idempotent");
    }

    #[test]
    fn sync_condition_count_handles_raw_bytes_citc() {
        let mut interner = StringInterner::new();
        let fk = null_form_key(&mut interner);
        let mut r = Record::new(SigCode::from_str("PACK").unwrap(), fk);
        r.fields.push(sub(
            "CITC",
            FieldValue::Bytes(SmallVec::from_vec(3u32.to_le_bytes().to_vec())),
        ));
        // No CTDA at all -> count must drop to 0.
        assert!(r.sync_condition_count());
        let citc = r.fields.iter().find(|e| e.sig.0 == *b"CITC").unwrap();
        assert_eq!(
            citc.value,
            FieldValue::Bytes(SmallVec::from_vec(0u32.to_le_bytes().to_vec()))
        );
    }

    #[test]
    fn sync_condition_count_scen_per_group_ignores_phase_conditions() {
        let mut interner = StringInterner::new();
        let fk = null_form_key(&mut interner);
        let mut r = Record::new(SigCode::from_str("SCEN").unwrap(), fk);
        // Two phase conditions (belong to no CITC) precede a per-action CITC whose own action has zero conditions. A
        // record-wide count would stamp 2 here, so FO4 read two phantom conditions off the next action and crashed
        // (test_VHarbison_Dialogue_Someone scene CTD).
        r.fields.push(sub(
            "CTDA",
            FieldValue::Bytes(SmallVec::from_vec(vec![0u8; 32])),
        ));
        r.fields.push(sub(
            "CTDA",
            FieldValue::Bytes(SmallVec::from_vec(vec![0u8; 32])),
        ));
        r.fields.push(sub("ANAM", FieldValue::Uint(0)));
        r.fields.push(sub("CITC", FieldValue::Uint(2)));
        r.fields.push(sub("ANAM", FieldValue::Uint(0)));

        assert!(r.sync_condition_count(), "stale action CITC 2 -> 0");
        let citc = r.fields.iter().find(|e| e.sig.0 == *b"CITC").unwrap();
        assert_eq!(citc.value, FieldValue::Uint(0));
    }

    #[test]
    fn sync_condition_count_multiple_groups_each_local() {
        let mut interner = StringInterner::new();
        let fk = null_form_key(&mut interner);
        let mut r = Record::new(SigCode::from_str("SCEN").unwrap(), fk);
        // action 1: CITC + 1 CTDA (with a CIS1 param string) ; action 2: CITC + 2 CTDA.
        r.fields.push(sub("CITC", FieldValue::Uint(0)));
        r.fields.push(sub(
            "CTDA",
            FieldValue::Bytes(SmallVec::from_vec(vec![0u8; 32])),
        ));
        r.fields.push(sub(
            "CIS1",
            FieldValue::Bytes(SmallVec::from_vec(vec![0u8; 4])),
        ));
        r.fields.push(sub("ANAM", FieldValue::Uint(0)));
        r.fields.push(sub("CITC", FieldValue::Uint(0)));
        r.fields.push(sub(
            "CTDA",
            FieldValue::Bytes(SmallVec::from_vec(vec![0u8; 32])),
        ));
        r.fields.push(sub(
            "CTDA",
            FieldValue::Bytes(SmallVec::from_vec(vec![0u8; 32])),
        ));

        assert!(r.sync_condition_count());
        let counts: Vec<_> = r
            .fields
            .iter()
            .filter(|e| e.sig.0 == *b"CITC")
            .map(|e| e.value.clone())
            .collect();
        assert_eq!(counts, vec![FieldValue::Uint(1), FieldValue::Uint(2)]);
    }
}
