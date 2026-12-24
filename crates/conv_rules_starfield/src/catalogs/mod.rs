//! The JSON catalogs B21_ToTheStars reads from `F4SE/Plugins/B21_ToTheStars/` for the Starfield systems FO4
//! has no records for (written by the `emit_starfield_runtime_data` phase):
//!
//! - `SpeechChallenges.json` ([`speech`]), `Affinity.json` ([`affinity`]), `ConditionForms.json`
//!   ([`condition_forms`]), `Research.json` ([`research`]), `MissionBoard.json` ([`missions`]), `QuestRewards.json`
//!   ([`quest_rewards`]).
//!
//! Every form is an output `"Plugin|XXXXXX"` key (6-hex local id) after mapping, `null` (or left out of a
//! list) when it did not convert. AFFE/CNDF/SPCH/RSPJ entries are keyed by their stand-in `KYWD`
//! (`translate::stand_ins`) and carry their Starfield key as `source`.

pub mod affinity;
pub mod condition_forms;
pub mod missions;
pub mod quest_rewards;
pub mod research;
pub mod speech;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

pub const CATALOG_VERSION: u32 = 1;

pub trait CatalogSource {
    fn ids(&self, sig: &[u8; 4]) -> Vec<u32>;
    /// Calls `f` with each subrecord of the record, in order; false when there is no such record.
    fn each_sub(&self, raw: u32, f: &mut dyn FnMut(&[u8; 4], &[u8])) -> bool;
    /// The output key of a source FormID, `None` when it did not convert.
    fn key(&self, raw: u32) -> Option<String>;
    /// The source key of a source FormID (`"Starfield.esm|00125F"`).
    fn source_key(&self, raw: u32) -> String;
    /// The source's master count (its own records' load-order byte).
    fn masters(&self) -> usize;
    /// An `lstring` subrecord's text, when the source's strings are at hand.
    fn text(&self, _data: &[u8]) -> Option<String> {
        None
    }
}

/// A form's value read from a global, with the global (the plugin reads the live value first).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct GlobalValue {
    pub global: Option<String>,
    pub value: Option<f32>,
}

pub(crate) type Subs = Vec<([u8; 4], Vec<u8>)>;

pub(crate) fn subs(src: &dyn CatalogSource, raw: u32) -> Subs {
    let mut out = Vec::new();
    src.each_sub(raw, &mut |sig, data| out.push((*sig, data.to_vec())));
    out
}

pub(crate) fn field<'a>(subs: &'a Subs, sig: &[u8; 4]) -> Option<&'a [u8]> {
    subs.iter().find(|(s, _)| s == sig).map(|(_, d)| d.as_slice())
}

pub(crate) fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    data.get(off..off + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

pub(crate) fn u16_at(data: &[u8], off: usize) -> Option<u16> {
    data.get(off..off + 2).map(|b| u16::from_le_bytes(b.try_into().unwrap()))
}

pub(crate) fn f32_at(data: &[u8], off: usize) -> Option<f32> {
    u32_at(data, off).map(f32::from_bits).filter(|v| v.is_finite())
}

pub(crate) fn zstring(data: &[u8]) -> String {
    String::from_utf8_lossy(data.split(|&b| b == 0).next().unwrap_or_default()).into_owned()
}

pub(crate) fn editor_id_of(subs: &Subs) -> String {
    field(subs, b"EDID").map(zstring).unwrap_or_default()
}

pub(crate) fn editor_id(src: &dyn CatalogSource, raw: u32) -> String {
    let mut out = String::new();
    src.each_sub(raw, &mut |sig, data| {
        if sig == b"EDID" && out.is_empty() {
            out = zstring(data);
        }
    });
    out
}

pub(crate) fn form_ids(data: &[u8]) -> Vec<u32> {
    data.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect()
}

/// The output keys of FormIDs, unconverted ones left out.
pub(crate) fn keys(src: &dyn CatalogSource, raws: impl IntoIterator<Item = u32>) -> Vec<String> {
    raws.into_iter().filter_map(|raw| src.key(raw)).collect()
}

pub(crate) fn form_key(src: &dyn CatalogSource, data: Option<&[u8]>) -> Option<String> {
    src.key(u32_at(data?, 0).filter(|&raw| raw != 0)?)
}

/// The global a FormID subrecord names and its `FLTV` value.
pub(crate) fn global_value(src: &dyn CatalogSource, data: Option<&[u8]>) -> Option<GlobalValue> {
    let raw = u32_at(data?, 0).filter(|&raw| raw != 0)?;
    let mut value = None;
    src.each_sub(raw, &mut |sig, data| {
        if sig == b"FLTV" {
            value = f32_at(data, 0);
        }
    });
    Some(GlobalValue { global: src.key(raw), value })
}

pub(crate) fn by_editor_id(src: &dyn CatalogSource, sig: &[u8; 4]) -> FxHashMap<String, u32> {
    src.ids(sig).into_iter().map(|raw| (editor_id(src, raw), raw)).filter(|(eid, _)| !eid.is_empty()).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Records in memory, mapped to themselves (`"Starfield.esm|<local>"`), except `unmapped`.
    #[derive(Default)]
    pub struct Mem {
        pub records: BTreeMap<u32, ([u8; 4], Subs)>,
        pub unmapped: Vec<u32>,
    }

    impl Mem {
        pub fn add(&mut self, raw: u32, sig: &[u8; 4], subs: &[(&[u8; 4], Vec<u8>)]) {
            self.records.insert(raw, (*sig, subs.iter().map(|(s, d)| (**s, d.clone())).collect()));
        }
    }

    impl CatalogSource for Mem {
        fn ids(&self, sig: &[u8; 4]) -> Vec<u32> {
            self.records.iter().filter(|(_, (s, _))| s == sig).map(|(raw, _)| *raw).collect()
        }
        fn each_sub(&self, raw: u32, f: &mut dyn FnMut(&[u8; 4], &[u8])) -> bool {
            let Some((_, subs)) = self.records.get(&raw) else { return false };
            subs.iter().for_each(|(s, d)| f(s, d));
            true
        }
        fn key(&self, raw: u32) -> Option<String> {
            (!self.unmapped.contains(&raw)).then(|| self.source_key(raw))
        }
        fn source_key(&self, raw: u32) -> String {
            format!("Starfield.esm|{:06X}", raw & 0xFF_FFFF)
        }
        fn masters(&self) -> usize {
            0
        }
    }

    pub fn z(text: &str) -> Vec<u8> {
        let mut b = text.as_bytes().to_vec();
        b.push(0);
        b
    }

    pub fn id(raw: u32) -> Vec<u8> {
        raw.to_le_bytes().to_vec()
    }

    /// The real `Starfield.esm`, mapped to itself (`STARFIELD_ESM`, default the Steam install).
    pub struct Real(pub conv_core::plugin::Plugin);

    impl Real {
        pub fn open() -> Self {
            let path = std::env::var("STARFIELD_ESM").unwrap_or_else(|_| "C:/Games/Starfield/Data/Starfield.esm".into());
            Real(conv_core::plugin::Plugin::open(std::path::Path::new(&path)).unwrap())
        }
    }

    impl CatalogSource for Real {
        fn ids(&self, sig: &[u8; 4]) -> Vec<u32> {
            self.0.form_ids(sig).to_vec()
        }
        fn each_sub(&self, raw: u32, f: &mut dyn FnMut(&[u8; 4], &[u8])) -> bool {
            let Some(rec) = self.0.read(raw) else { return false };
            rec.subs.iter().for_each(|s| f(&s.sig, &s.data));
            true
        }
        fn key(&self, raw: u32) -> Option<String> {
            (raw != 0 && (raw >> 24) as usize <= self.0.masters.len()).then(|| self.source_key(raw))
        }
        fn source_key(&self, raw: u32) -> String {
            format!("{}|{:06X}", self.0.name, raw & 0xFF_FFFF)
        }
        fn masters(&self) -> usize {
            self.0.masters.len()
        }
    }

    /// Serializes and reads back a catalog: the schema round-trips.
    pub fn round_trip<T: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(catalog: &T) -> serde_json::Value {
        let text = serde_json::to_string_pretty(catalog).unwrap();
        let back: T = serde_json::from_str(&text).unwrap();
        assert_eq!(&back, catalog);
        serde_json::from_str(&text).unwrap()
    }
}
