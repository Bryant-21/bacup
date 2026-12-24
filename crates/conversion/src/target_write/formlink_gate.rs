//! The last check before an FO4 target is saved: every schema FormID slot (struct fields included) must name a record of one
//! of its `formlink_targets`. A wrong-typed one is nulled where the schema allows NULL, else left and reported; a FormID that
//! resolves nowhere is only reported (the dangling-ref sweeps own those). Cases are counted per (record type, field).

use std::collections::BTreeMap;

use bytes::Bytes;
use conv_rules_fo76::{FormidLayout, formid_layout};
use esp_authoring_core::plugin_runtime::{CompiledSchema, ParsedItem, ParsedRecord, effective_subrecords_for_record};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

type Sig = [u8; 4];

const MASK: u32 = 0x00FF_FFFF;
const FO4_FORM_VERSION: u16 = 131;
const PLAYER_REF: u32 = 0x14;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Action {
    Nulled,
    /// Wrong-typed where NULL is not allowed.
    Reported,
    Unresolved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Case {
    pub count: u32,
    pub record: u32,
    pub raw: u32,
    /// The signature found (`None`: unresolved).
    pub found: Option<Sig>,
}

/// (action, record signature, field path) → its cases.
#[derive(Debug, Default)]
pub(crate) struct GateReport {
    pub cases: BTreeMap<(Action, String, String), Case>,
    pub changed_records: Vec<u32>,
}

impl GateReport {
    pub fn total(&self, action: Action) -> u32 {
        self.cases.iter().filter(|((a, _, _), _)| *a == action).map(|(_, c)| c.count).sum()
    }

    pub fn lines(&self) -> Vec<String> {
        self.cases
            .iter()
            .map(|((action, rec, path), case)| {
                let found = case.found.map_or_else(|| "nothing".to_string(), |s| String::from_utf8_lossy(&s).into_owned());
                let verb = match action {
                    Action::Nulled => "nulled",
                    Action::Reported => "wrong type, not nullable",
                    Action::Unresolved => "unresolved",
                };
                format!("formlink_gate: {verb} {} {rec} {path} (found {found}; e.g. {:08X} -> {:08X})", case.count, case.record, case.raw)
            })
            .collect()
    }
}

pub(crate) fn schema_layouts(schema: &CompiledSchema) -> FxHashMap<(Sig, Sig), FormidLayout> {
    let mut out = FxHashMap::default();
    for (rec, def) in &schema.records {
        let Ok(rec_sig) = <Sig>::try_from(rec.as_bytes()) else { continue };
        for sub in &def.subrecords {
            let Ok(sub_sig) = <Sig>::try_from(sub.id.as_bytes()) else { continue };
            // Condition parameters are typed by their function, which the static schema cannot say.
            if matches!(&sub_sig, b"CTDA" | b"CTDT") || out.contains_key(&(rec_sig, sub_sig)) {
                continue;
            }
            if let Some(layout) = formid_layout(schema, rec, &sub.id, FO4_FORM_VERSION) {
                out.insert((rec_sig, sub_sig), layout);
            }
        }
    }
    out
}

/// Gates every record under `items`. `own_index` is the output's master index; `master_sig` gives the signature
/// of an output-space FormID a master owns.
pub(crate) fn gate_formlink_targets(
    items: &mut [ParsedItem],
    own_index: u32,
    layouts: &FxHashMap<(Sig, Sig), FormidLayout>,
    master_sig: &(dyn Fn(u32) -> Option<Sig> + Sync),
) -> GateReport {
    let mut records = Vec::new();
    collect_records(items, &mut records);
    let own: FxHashMap<u32, Sig> = records
        .iter()
        .filter(|r| r.form_id >> 24 == own_index && r.form_id & MASK != 0)
        .filter_map(|r| Some((r.form_id & MASK, <Sig>::try_from(r.signature.as_bytes()).ok()?)))
        .collect();
    let resolve = |raw: u32| match raw >> 24 {
        index if index == own_index => own.get(&(raw & MASK)).copied(),
        index if index < own_index => master_sig(raw),
        _ => None,
    };
    let findings: Vec<(u32, Vec<Finding>)> = records
        .par_iter_mut()
        .filter_map(|record| {
            let findings = gate_record(record, layouts, &resolve);
            (!findings.is_empty()).then(|| (record.form_id, findings))
        })
        .collect();
    let mut report = GateReport::default();
    for (form_id, findings) in findings {
        if findings.iter().any(|f| f.action == Action::Nulled) {
            report.changed_records.push(form_id);
        }
        for f in findings {
            let case = report.cases.entry((f.action, f.rec, f.path)).or_insert(Case { count: 0, record: form_id, raw: f.raw, found: f.found });
            case.count += 1;
        }
    }
    report
}

pub(crate) fn gate_fo4_target_handle(target_handle: u64, master_handles: &[u64]) -> Result<GateReport, String> {
    // Opened before the store lock: reading a master may take it.
    let masters = master_handles.iter().map(|h| crate::rules_bridge::open_handle_file(*h).map_err(|e| e.to_string())).collect::<Result<Vec<_>, _>>()?;
    let schema = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4")?;
    let layouts = schema_layouts(&schema);
    let mut store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref().lock().map_err(|e| e.to_string())?;
    let slot = store.get_mut(&target_handle).ok_or_else(|| format!("no plugin handle: {target_handle}"))?;
    let by_index: Vec<Option<&conv_core::plugin::Plugin>> =
        slot.parsed.header.masters.iter().map(|name| masters.iter().find(|m| m.name.eq_ignore_ascii_case(name)).map(|m| m.as_ref())).collect();
    let own_index = by_index.len() as u32;
    let master_sig = |raw: u32| {
        let master = by_index.get((raw >> 24) as usize).copied().flatten()?;
        master.sig((master.own_index() << 24) | (raw & MASK))
    };
    let report = gate_formlink_targets(&mut slot.parsed.root_items, own_index, &layouts, &master_sig);
    if !report.changed_records.is_empty() {
        slot.apply_write_effect(&esp_authoring_core::plugin_runtime::WriteEffect::RecordContents { form_ids: report.changed_records.iter().copied().collect() });
    }
    Ok(report)
}

fn collect_records<'a>(items: &'a mut [ParsedItem], out: &mut Vec<&'a mut ParsedRecord>) {
    for item in items {
        match item {
            ParsedItem::Record(record) => out.push(record),
            ParsedItem::Group(group) => collect_records(&mut group.children, out),
        }
    }
}

struct Finding {
    action: Action,
    rec: String,
    path: String,
    raw: u32,
    found: Option<Sig>,
}

fn gate_record(record: &mut ParsedRecord, layouts: &FxHashMap<(Sig, Sig), FormidLayout>, resolve: &(dyn Fn(u32) -> Option<Sig> + Sync)) -> Vec<Finding> {
    let Ok(rec_sig) = <Sig>::try_from(record.signature.as_bytes()) else { return Vec::new() };
    let subrecords = effective_subrecords_for_record(record);
    let mut findings = Vec::new();
    let mut edits: Vec<(usize, usize)> = Vec::new();
    for (index, sub) in subrecords.iter().enumerate() {
        let Ok(sub_sig) = <Sig>::try_from(sub.signature.as_bytes()) else { continue };
        let Some(layout) = layouts.get(&(rec_sig, sub_sig)) else { continue };
        for (offset, slot) in layout.slots_in(sub.data.len()) {
            let raw = u32::from_le_bytes(sub.data[offset..offset + 4].try_into().unwrap());
            if raw & MASK == 0 {
                continue;
            }
            let found = resolve(raw);
            let action = match found {
                Some(sig) if FormidLayout::accepts(slot, &sig) => continue,
                Some(_) if raw == PLAYER_REF && slot.targets.iter().any(|t| t == b"PLYR") => continue,
                Some(_) if slot.null_allowed => Action::Nulled,
                Some(_) => Action::Reported,
                // Engine-reserved ids below 0x800 need no record.
                None if raw >> 24 == 0 && raw < 0x800 => continue,
                None => Action::Unresolved,
            };
            if action == Action::Nulled {
                edits.push((index, offset));
            }
            findings.push(Finding { action, rec: record.signature.to_string(), path: slot.path.clone(), raw, found });
        }
    }
    if !edits.is_empty() {
        let mut subrecords = subrecords.into_owned();
        for (index, offset) in edits {
            let mut data = subrecords[index].data.to_vec();
            data[offset..offset + 4].fill(0);
            subrecords[index].data = Bytes::from(data);
        }
        record.subrecords = subrecords;
        // The writer prefers a stored payload; the edited subrecords must be what it encodes.
        record.raw_payload = None;
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_authoring_core::plugin_runtime::{ParsedGroup, ParsedSubrecord, compiled_schema_for_game_str};
    use smol_str::SmolStr;

    fn record(sig: &str, form_id: u32, subs: &[(&str, Vec<u8>)]) -> ParsedItem {
        ParsedItem::Record(ParsedRecord {
            signature: SmolStr::new(sig),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: None,
            subrecords: subs.iter().map(|(s, d)| ParsedSubrecord { signature: SmolStr::new(*s), data: Bytes::from(d.clone()), semantic_type: None }).collect(),
            raw_payload: None,
            parse_error: None,
        })
    }

    fn u32s(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn wrong_typed_formids_are_nulled_where_allowed_and_reported_otherwise() {
        let schema = compiled_schema_for_game_str("fo4").unwrap();
        let layouts = schema_layouts(&schema);
        let own = 0x0700_0000;
        let mut items = vec![
            record("LAND", own | 0x2CB0, &[]),
            record("REFR", own | 0x01_2F34, &[]),
            record("IPCT", own | 0x900, &[]),
            ParsedItem::Group(ParsedGroup { label: *b"STAT", group_type: 0, tail: Bytes::new(), children: Vec::new() }),
            // PKCU template → LAND (nullable): nulled. A Fallout4.esm PACK template is fine.
            record("PACK", own | 0x801, &[("PKCU", u32s(&[4, own | 0x2CB0, 1]))]),
            record("PACK", own | 0x802, &[("PKCU", u32s(&[4, 0x2CB0, 1]))]),
            // IPDS material → REFR (not nullable): reported, left in place.
            record("IPDS", own | 0x803, &[("PNAM", u32s(&[own | 0x01_2F34, own | 0x900]))]),
            record("LVLN", own | 0x804, &[("LVLO", [1u16.to_le_bytes().to_vec(), vec![0, 0], u32s(&[own | 0xBEEF]), vec![1, 0, 0, 0]].concat())]),
        ];
        if let ParsedItem::Group(group) = &mut items[3] {
            group.children.push(record("STAT", own | 0x805, &[]));
        }
        let master = |raw: u32| match raw {
            0x2CB0 => Some(*b"PACK"),
            _ => None,
        };
        let report = gate_formlink_targets(&mut items, 7, &layouts, &master);

        let pkcu = |item: &ParsedItem| match item {
            ParsedItem::Record(r) => r.subrecords[0].data.to_vec(),
            _ => unreachable!(),
        };
        assert_eq!(pkcu(&items[4]), u32s(&[4, 0, 1]));
        assert_eq!(pkcu(&items[5]), u32s(&[4, 0x2CB0, 1]));
        assert_eq!(pkcu(&items[6]), u32s(&[own | 0x01_2F34, own | 0x900]));
        assert_eq!(report.changed_records, vec![own | 0x801]);
        assert_eq!(report.total(Action::Nulled), 1);
        assert_eq!(report.total(Action::Reported), 1);
        assert_eq!(report.total(Action::Unresolved), 1);
        let keys: Vec<_> = report.cases.keys().map(|(a, r, p)| (*a, r.as_str(), p.as_str())).collect();
        assert!(keys.iter().any(|(a, r, _)| *a == Action::Reported && *r == "IPDS"), "{keys:?}");
        let lines = report.lines();
        assert!(lines.iter().any(|l| l.starts_with("formlink_gate: nulled 1 PACK PKCU.") && l.contains("found LAND")), "{lines:?}");
    }
}
