//! Fixed field layouts from the embedded schema data (`esp_schema`). Offsets are resolved once when a rule set is
//! built; a field the schema lacks is a startup panic, never a silent wrong offset.

use crate::error::ConversionError;
use rustc_hash::FxHashMap;
use serde_json::Value;

use crate::plugin::Sig;

#[derive(Clone, Debug)]
pub struct Layout {
    /// (field id, byte offset within one row)
    fields: Vec<(String, usize)>,
    pub row_size: usize,
}

impl Layout {
    pub fn offset(&self, field: &str) -> usize {
        self.fields
            .iter()
            .find(|(name, _)| name == field)
            .map(|(_, offset)| *offset)
            .unwrap_or_else(|| panic!("schema layout has no field {field:?} (has {:?})", self.fields))
    }
}

pub struct Schema {
    pub game: String,
    layouts: FxHashMap<(Sig, Sig), Layout>,
    /// Per record: subrecord signatures in declaration order, a signature declared twice listed twice.
    order: FxHashMap<Sig, Vec<Sig>>,
    optional_formids: rustc_hash::FxHashSet<(Sig, Sig)>,
    lstrings: rustc_hash::FxHashSet<(Sig, Sig)>,
}

impl Schema {
    pub fn for_game(game: &str) -> Result<Self, ConversionError> {
        let text = esp_schema::schema_json_for_game(game).ok_or_else(|| ConversionError::InvalidData(format!("no embedded schema for game {game:?}")))?;
        let root: Value = serde_json::from_str(text).map_err(|e| ConversionError::context(format!("{game} schema: {e}"), e))?;
        let mut layouts = FxHashMap::default();
        let mut order: FxHashMap<Sig, Vec<Sig>> = FxHashMap::default();
        let mut optional_formids = rustc_hash::FxHashSet::default();
        let mut lstrings = rustc_hash::FxHashSet::default();
        for rec in root["records"].as_array().ok_or(ConversionError::InvalidData("schema has no records".into()))? {
            let Some(rec_sig) = sig_of(&rec["id"]) else { continue };
            for sub in rec["subrecords"].as_array().into_iter().flatten() {
                let Some(sub_sig) = sig_of(&sub["id"]) else { continue };
                order.entry(rec_sig).or_default().push(sub_sig);
                if sub["codec"] == "formid" && sub["required"] != true {
                    optional_formids.insert((rec_sig, sub_sig));
                }
                if sub["codec"] == "lstring" {
                    lstrings.insert((rec_sig, sub_sig));
                }
                if let Some(layout) = layout_of(sub) {
                    // First declaration wins (a record may list a subrecord twice, e.g. CTDA).
                    layouts.entry((rec_sig, sub_sig)).or_insert(layout);
                }
            }
        }
        Ok(Schema { game: game.to_string(), layouts, order, optional_formids, lstrings })
    }

    pub fn layout(&self, rec: &Sig, sub: &Sig) -> &Layout {
        self.layouts
            .get(&(*rec, *sub))
            .unwrap_or_else(|| panic!("{} schema has no fixed layout for {}.{}", self.game, show(rec), show(sub)))
    }
}

impl Schema {
    pub fn is_lstring(&self, rec: &Sig, sub: &Sig) -> bool {
        self.lstrings.contains(&(*rec, *sub))
    }

    pub fn order(&self, rec: &Sig) -> &[Sig] {
        self.order.get(rec).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Inserts `sub` where the schema order puts it: after the last present subrecord declared at or
    /// before it (so after existing ones of the same signature), else before the first declared after it.
    /// Signatures the schema does not list go at the end.
    pub fn insert_in_order(&self, rec: &mut crate::plugin::Rec, sub: crate::plugin::Sub) {
        let order = self.order(&rec.sig);
        let rank = |sig: &Sig| order.iter().position(|s| s == sig);
        let at = match rank(&sub.sig) {
            Some(own) => rec.subs.iter().rposition(|s| rank(&s.sig).is_some_and(|r| r <= own)).map_or(0, |i| i + 1),
            None => rec.subs.len(),
        };
        rec.subs.insert(at, sub);
    }

    /// Only for records whose repeated subrecords are not interleaved groups (CELL, placed refs, LCTN).
    pub fn reorder(&self, rec: &mut crate::plugin::Rec) {
        reorder_subs(self.order(&rec.sig), &mut rec.subs);
    }

    /// Raw rules do not re-encode, so they drop null optional single-FormID subrecords explicitly.
    pub fn drop_null_optional_formids(&self, rec: &mut crate::plugin::Rec) -> bool {
        let before = rec.subs.len();
        let sig = rec.sig;
        // The CK writes CELL LTMP on every cell, null included.
        rec.subs.retain(|s| {
            !(s.data == [0u8; 4] && (sig, s.sig) != (*b"CELL", *b"LTMP") && self.optional_formids.contains(&(sig, s.sig)))
        });
        rec.subs.len() != before
    }
}

/// Stable sort of `subs` into the declaration `order`; signatures `order` lacks go last. A signature
/// declared twice (REFR `INAM`: image space early, patrol idle after `XPPA`) takes its first slot at or
/// after the previous subrecord's, so a later slot is not pulled up into the earlier one.
pub fn reorder_subs(order: &[Sig], subs: &mut Vec<crate::plugin::Sub>) {
    let mut previous = 0;
    let mut ranks = Vec::with_capacity(subs.len());
    for sub in subs.iter() {
        let mut slots = order.iter().enumerate().filter(|(_, s)| **s == sub.sig).map(|(i, _)| i);
        let first = slots.next();
        let rank = first.map(|first| if first >= previous { first } else { slots.find(|i| *i >= previous).unwrap_or(first) });
        if let Some(rank) = rank {
            previous = rank;
        }
        ranks.push(rank.unwrap_or(usize::MAX));
    }
    let mut ranked: Vec<_> = ranks.into_iter().zip(subs.drain(..)).collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    subs.extend(ranked.into_iter().map(|(_, sub)| sub));
}

fn sig_of(value: &Value) -> Option<Sig> {
    value.as_str().and_then(|s| <Sig>::try_from(s.as_bytes()).ok())
}

fn show(sig: &Sig) -> String {
    String::from_utf8_lossy(sig).into_owned()
}

fn layout_of(sub: &Value) -> Option<Layout> {
    let codec = sub["codec"].as_str()?;
    let names: Vec<String> = sub["fields"].as_array()?.iter().filter_map(|f| f["id"].as_str().map(str::to_string)).collect();
    let sizes: Vec<usize> = if let Some(spec) = codec.strip_prefix("struct:").or_else(|| codec.strip_prefix("array_struct:")) {
        spec.split(',').map(code_size).collect::<Option<_>>()?
    } else {
        vec![scalar_size(codec)?]
    };
    if names.len() != sizes.len() {
        return None;
    }
    let mut offset = 0;
    let mut fields = Vec::with_capacity(names.len());
    for (name, size) in names.into_iter().zip(&sizes) {
        fields.push((name, offset));
        offset += size;
    }
    Some(Layout { fields, row_size: offset })
}

fn code_size(code: &str) -> Option<usize> {
    Some(match code {
        "b" | "B" => 1,
        "h" | "H" => 2,
        "i" | "I" | "f" => 4,
        "q" | "Q" | "d" => 8,
        _ => return None,
    })
}

fn scalar_size(codec: &str) -> Option<usize> {
    Some(match codec {
        "uint8" | "int8" => 1,
        "uint16" | "int16" => 2,
        "uint32" | "int32" | "float32" | "formid" => 4,
        "uint64" | "int64" => 8,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorders_fo76_placed_refs_into_fo4_order_keeping_the_patrol_idle_slot() {
        use crate::plugin::{Rec, Sub};
        let schema = Schema::for_game("fo4").unwrap();
        let sigs = |rec: &Rec| rec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect::<Vec<_>>().join(" ");
        let placed = |sig: &[u8; 4], order: &str| Rec {
            sig: *sig,
            form_id: 1,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: order.split(' ').map(|s| Sub { sig: s.as_bytes().try_into().unwrap(), data: vec![] }).collect(),
        };
        for (sig, fo76, fo4) in [
            (b"REFR", "NAME XLOC XTEL XNDP XLRT XTNM DATA", "NAME XTEL XTNM XLOC XNDP XLRT DATA"),
            (b"REFR", "NAME XLKR XLKT XBSD XLYR DATA", "NAME XLKT XLYR XBSD XLKR DATA"),
            (b"PHZD", "NAME XESP XRFG XLYR DATA", "NAME XLYR XRFG XESP DATA"),
            (b"REFR", "NAME LNAM INAM XPRD XPPA INAM PDTO DATA", "NAME LNAM INAM XPRD XPPA INAM PDTO DATA"),
        ] {
            let mut rec = placed(sig, fo76);
            schema.reorder(&mut rec);
            assert_eq!(sigs(&rec), fo4);
        }
    }

    #[test]
    fn inserts_in_schema_order_and_drops_null_optional_formids() {
        use crate::plugin::{Rec, Sub};
        let schema = Schema::for_game("fo4").unwrap();
        let sub = |sig: &[u8; 4], data: &[u8]| Sub { sig: *sig, data: data.to_vec() };
        let mut rec = Rec { sig: *b"LVLI", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![sub(b"EDID", b"x\0"), sub(b"LVLO", &[0; 12]), sub(b"LVSG", &[0; 4])] };
        schema.insert_in_order(&mut rec, sub(b"LVLD", &[5]));
        schema.insert_in_order(&mut rec, sub(b"LVLO", &[1; 12]));
        let sigs: Vec<&[u8; 4]> = rec.subs.iter().map(|s| &s.sig).collect();
        assert_eq!(sigs, [b"EDID", b"LVLD", b"LVLO", b"LVLO", b"LVSG"]);
        assert!(schema.drop_null_optional_formids(&mut rec));
        assert!(!rec.has(b"LVSG"));
    }
}
