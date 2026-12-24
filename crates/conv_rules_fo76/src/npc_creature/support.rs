//! Local helpers for things `conv_core` does not do yet: [`MemberOrder`] (the target schema's subrecord
//! order, so an inserted subrecord lands in schema position) and [`FormIdLayouts`] (renumbering a master
//! record's FormIDs into the target's master table).

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sig, Sub};
use rustc_hash::FxHashMap;
use serde_json::Value;

pub struct MemberOrder(FxHashMap<Sig, Vec<Sig>>);

impl MemberOrder {
    pub fn for_game(game: &str) -> Result<Self, ConversionError> {
        let text = esp_schema::schema_json_for_game(game).ok_or_else(|| ConversionError::InvalidData(format!("no embedded schema for game {game:?}")))?;
        let root: Value = serde_json::from_str(text).map_err(|e| ConversionError::context(format!("{game} schema: {e}"), e))?;
        let sig = |v: &Value| v.as_str().and_then(|s| <Sig>::try_from(s.as_bytes()).ok());
        let mut map = FxHashMap::default();
        for rec in root["records"].as_array().ok_or(ConversionError::InvalidData("schema has no records".into()))? {
            let Some(rec_sig) = sig(&rec["id"]) else { continue };
            let subs = rec["subrecords"].as_array().into_iter().flatten().filter_map(|s| sig(&s["id"])).collect();
            map.insert(rec_sig, subs);
        }
        Ok(MemberOrder(map))
    }

    fn index(&self, rec: &Sig, sub: &Sig) -> Option<usize> {
        self.0.get(rec)?.iter().position(|s| s == sub)
    }

    /// Insert `sub` before the first subrecord whose (first) schema position comes after its own; at the end
    /// when there is none or the signature is not in the schema.
    pub fn insert(&self, rec: &mut Rec, sub: Sub) {
        let at = self.index(&rec.sig, &sub.sig).and_then(|own| {
            rec.subs.iter().position(|s| self.index(&rec.sig, &s.sig).is_some_and(|i| i > own))
        });
        rec.subs.insert(at.unwrap_or(rec.subs.len()), sub);
    }
}

impl MemberOrder {
    pub fn position_by_last(&self, rec: &Rec, sig: &Sig) -> Option<usize> {
        let order = self.0.get(&rec.sig)?;
        let last = |s: &Sig| order.iter().rposition(|o| o == s);
        let own = last(sig)?;
        Some(rec.subs.iter().position(|s| last(&s.sig).is_some_and(|i| i > own)).unwrap_or(rec.subs.len()))
    }
}


enum FormIdLayout {
    Keys,
    Rows { row: usize, offsets: Vec<usize> },
}

pub struct FormIdLayouts(FxHashMap<[u8; 4], FormIdLayout>);

impl FormIdLayouts {
    pub fn for_record(game: &str, rec: &[u8; 4]) -> Result<Self, ConversionError> {
        let text = esp_schema::schema_json_for_game(game).ok_or_else(|| ConversionError::InvalidData(format!("no embedded schema for {game}")))?;
        let root: Value = serde_json::from_str(text).map_err(ConversionError::external)?;
        let mut map = FxHashMap::default();
        let name = std::str::from_utf8(rec).map_err(ConversionError::external)?;
        let def = root["records"].as_array().into_iter().flatten().find(|r| r["id"] == name).ok_or_else(|| ConversionError::InvalidData(format!("schema has no {name}")))?;
        for sub in def["subrecords"].as_array().into_iter().flatten() {
            let Some(sig) = sub["id"].as_str().and_then(|s| <[u8; 4]>::try_from(s.as_bytes()).ok()) else { continue };
            if map.contains_key(&sig) || sub["kind"] == "raw" {
                continue;
            }
            let codec = sub["codec"].as_str().unwrap_or("");
            let layout = if codec == "formid" || codec == "formid_array" {
                FormIdLayout::Keys
            } else if let Some(spec) = codec.strip_prefix("struct:").or_else(|| codec.strip_prefix("array_struct:")) {
                let sizes: Vec<usize> = spec.split(',').map(|c| match c {
                    "b" | "B" => 1,
                    "h" | "H" => 2,
                    "q" | "Q" | "d" => 8,
                    _ => 4,
                }).collect();
                let fields = sub["fields"].as_array().cloned().unwrap_or_default();
                let mut offsets = Vec::new();
                let mut at = 0;
                for (i, size) in sizes.iter().enumerate() {
                    if fields.get(i).is_some_and(|f| f["kind"] == "formid") {
                        offsets.push(at);
                    }
                    at += size;
                }
                if offsets.is_empty() {
                    continue;
                }
                FormIdLayout::Rows { row: at, offsets }
            } else {
                continue;
            };
            map.insert(sig, layout);
        }
        Ok(FormIdLayouts(map))
    }

    pub fn renumber(&self, sub: &mut Sub, numbering: &[Option<u32>], own: Option<u32>) {
        let Some(layout) = self.0.get(&sub.sig) else { return };
        let fix = |slot: &mut [u8], keys: bool| {
            let raw = u32::from_le_bytes([slot[0], slot[1], slot[2], slot[3]]);
            if raw == 0 {
                return;
            }
            let index = (raw >> 24) as usize;
            let mapped = match numbering.get(index) {
                Some(n) => *n,
                None if keys => own,
                None => None,
            };
            if let Some(n) = mapped {
                slot.copy_from_slice(&((n << 24) | (raw & 0xFF_FFFF)).to_le_bytes());
            }
        };
        match layout {
            FormIdLayout::Keys => sub.data.chunks_exact_mut(4).for_each(|c| fix(c, true)),
            FormIdLayout::Rows { row, offsets } => {
                for chunk in sub.data.chunks_mut(*row) {
                    for &o in offsets {
                        if let Some(slot) = chunk.get_mut(o..o + 4) {
                            fix(slot, false);
                        }
                    }
                }
            }
        }
    }
}

