//! The FO4 save-time gate for NULL in a slot that forbids it. The dangling-ref sweeps null a reference whose record never
//! reached the output; a lone `formid` subrecord whose schema slot takes no NULL is dropped instead, since FO4 reads an absent
//! one as "none". A placed ref whose `NAME` base is NULL is deleted. Required subrecords and other shapes are left to the validator.

use std::collections::BTreeMap;

use esp_authoring_core::plugin_runtime::{CompiledSchema, ParsedItem, ParsedRecord, effective_subrecords_for_record};
use rustc_hash::FxHashSet;

type Sig = [u8; 4];

pub(crate) const PLACED: &[&Sig] = &[b"REFR", b"ACHR", b"PGRE", b"PMIS", b"PHZD", b"PARW", b"PBAR", b"PBEA", b"PCON", b"PFLA"];

#[derive(Debug, Default)]
pub(crate) struct NullSlotReport {
    pub dropped: BTreeMap<(String, String), u32>,
    pub deleted: Vec<u32>,
    pub changed: Vec<u32>,
}

impl NullSlotReport {
    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self.dropped.iter().map(|((rec, sub), n)| format!("null_slot_gate: dropped {n} NULL {rec} {sub}")).collect();
        if !self.deleted.is_empty() {
            let ids: Vec<String> = self.deleted.iter().map(|id| format!("{id:08X}")).collect();
            lines.push(format!("null_slot_gate: deleted {} placed refs with a NULL base (unconverted base): {}", ids.len(), ids.join(" ")));
        }
        lines
    }
}

/// (record, subrecord) pairs whose every spec is an optional scalar `formid` that takes no NULL.
pub(crate) fn droppable_slots(schema: &CompiledSchema) -> FxHashSet<(Sig, Sig)> {
    let mut out = FxHashSet::default();
    for (rec, def) in &schema.records {
        let Ok(rec_sig) = <Sig>::try_from(rec.as_bytes()) else { continue };
        let mut ids: Vec<&str> = def.subrecords.iter().map(|s| s.id.as_str()).collect();
        ids.dedup();
        for id in ids {
            let Ok(sub_sig) = <Sig>::try_from(id.as_bytes()) else { continue };
            let lone_non_null = def.subrecords.iter().filter(|s| s.id == id).all(|s| {
                s.codec.as_deref() == Some("formid") && !s.required && !s.null_allowed && !s.fields.iter().any(|f| f.null_allowed)
            });
            if lone_non_null {
                out.insert((rec_sig, sub_sig));
            }
        }
    }
    out
}

pub(crate) fn gate_null_slots(items: &mut Vec<ParsedItem>, slots: &FxHashSet<(Sig, Sig)>) -> NullSlotReport {
    let mut report = NullSlotReport::default();
    walk(items, slots, &mut report);
    report
}

pub(crate) fn gate_fo4_null_slots_handle(target_handle: u64) -> Result<NullSlotReport, String> {
    use esp_authoring_core::plugin_runtime::WriteEffect;
    let schema = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4")?;
    let slots = droppable_slots(&schema);
    let mut store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref().lock().map_err(|e| e.to_string())?;
    let slot = store.get_mut(&target_handle).ok_or_else(|| format!("no plugin handle: {target_handle}"))?;
    let report = gate_null_slots(&mut slot.parsed.root_items, &slots);
    if !report.deleted.is_empty() {
        slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
    } else if !report.changed.is_empty() {
        slot.apply_write_effect(&WriteEffect::RecordContents { form_ids: report.changed.iter().copied().collect() });
    }
    Ok(report)
}

fn walk(items: &mut Vec<ParsedItem>, slots: &FxHashSet<(Sig, Sig)>, report: &mut NullSlotReport) {
    items.retain_mut(|item| match item {
        ParsedItem::Group(group) => {
            walk(&mut group.children, slots, report);
            true
        }
        ParsedItem::Record(record) => gate_record(record, slots, report),
    });
}

/// `false`: the record goes.
fn gate_record(record: &mut ParsedRecord, slots: &FxHashSet<(Sig, Sig)>, report: &mut NullSlotReport) -> bool {
    let Ok(rec_sig) = <Sig>::try_from(record.signature.as_bytes()) else { return true };
    let subrecords = effective_subrecords_for_record(record);
    let null = |data: &[u8]| data.len() == 4 && u32::from_le_bytes(data.try_into().unwrap()) & 0x00FF_FFFF == 0;
    if PLACED.contains(&&rec_sig) && subrecords.iter().find(|s| s.signature == "NAME").is_some_and(|s| null(&s.data)) {
        report.deleted.push(record.form_id);
        return false;
    }
    let drop: Vec<bool> = subrecords
        .iter()
        .map(|s| <Sig>::try_from(s.signature.as_bytes()).is_ok_and(|sub| slots.contains(&(rec_sig, sub))) && null(&s.data))
        .collect();
    if !drop.contains(&true) {
        return true;
    }
    let mut kept = Vec::with_capacity(subrecords.len());
    for (sub, drop) in subrecords.iter().zip(&drop) {
        if *drop {
            *report.dropped.entry((record.signature.to_string(), sub.signature.to_string())).or_default() += 1;
        } else {
            kept.push(sub.clone());
        }
    }
    record.subrecords = kept;
    // The writer prefers a stored payload; the edited subrecords must be what it encodes.
    record.raw_payload = None;
    report.changed.push(record.form_id);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use esp_authoring_core::plugin_runtime::{ParsedGroup, ParsedSubrecord, compiled_schema_for_game_str};
    use smol_str::SmolStr;

    fn record(sig: &str, form_id: u32, subs: &[(&str, u32)]) -> ParsedItem {
        ParsedItem::Record(ParsedRecord {
            signature: SmolStr::new(sig),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: None,
            subrecords: subs.iter().map(|(s, v)| ParsedSubrecord { signature: SmolStr::new(*s), data: Bytes::from(v.to_le_bytes().to_vec()), semantic_type: None }).collect(),
            raw_payload: None,
            parse_error: None,
        })
    }

    fn sigs(item: &ParsedItem) -> Vec<String> {
        match item {
            ParsedItem::Record(r) => r.subrecords.iter().map(|s| s.signature.to_string()).collect(),
            ParsedItem::Group(_) => unreachable!(),
        }
    }

    #[test]
    fn null_non_nullable_formids_drop_and_baseless_placed_refs_go() {
        let schema = compiled_schema_for_game_str("fo4").unwrap();
        let slots = droppable_slots(&schema);
        assert!(slots.contains(&(*b"NPC_", *b"CSCR")) && slots.contains(&(*b"INFO", *b"TPIC")));
        assert!(!slots.contains(&(*b"NPC_", *b"RNAM")), "a required slot is never dropped");
        assert!(!slots.contains(&(*b"INFO", *b"PNAM")), "a nullable slot keeps its NULL");
        let own = 0x0700_0000;
        let mut items = vec![
            record("NPC_", own | 0x801, &[("RNAM", 0x13746), ("CSCR", 0)]),
            record("NPC_", own | 0x802, &[("CSCR", own | 0x801)]),
            record("INFO", own | 0x803, &[("TPIC", 0xFF00_0000), ("PNAM", 0)]),
            ParsedItem::Group(ParsedGroup { label: *b"CELL", group_type: 9, tail: Bytes::new(), children: vec![record("ACHR", own | 0x804, &[("NAME", 0)]), record("ACHR", own | 0x805, &[("NAME", own | 0x801)])] }),
        ];
        let report = gate_null_slots(&mut items, &slots);
        assert_eq!(sigs(&items[0]), ["RNAM"]);
        assert_eq!(sigs(&items[1]), ["CSCR"]);
        assert_eq!(sigs(&items[2]), ["PNAM"]);
        let ParsedItem::Group(group) = &items[3] else { unreachable!() };
        assert_eq!(group.children.len(), 1);
        assert_eq!(report.deleted, vec![own | 0x804]);
        assert!(report.lines().iter().any(|l| l.ends_with(": 07000804")), "{:?}", report.lines());
        assert_eq!(report.changed, vec![own | 0x801, own | 0x803]);
    }
}
