//! FO4 flag/enum validity at save time for every `*:fo4` pair but FO76's (FO76 checks during translate, where its structs are
//! already FO4-laid; other sources are only FO4-laid once encoded). Each fixed struct member and scalar subrecord with an FO4
//! enum ref is checked by FO4 offset: flags keep only defined bits, an undefined enum resets to its default (left when 0 is undefined), a bool is 0 or 1.

use std::collections::BTreeMap;

use bytes::Bytes;
use esp_authoring_core::plugin_runtime::{
    CompiledSchema, ParsedItem, ParsedRecord, SchemaEnumJson, SchemaSubrecordJson, effective_subrecords_for_record,
};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

type Sig = [u8; 4];

const FO4_FORM_VERSION: u16 = 131;
const COMPRESSED_FLAG: u32 = 0x0004_0000;

struct Member {
    offset: usize,
    width: usize,
    signed: bool,
    path: String,
    enum_ref: Option<String>,
}

/// One spec a subrecord signature can be: its FO4 members and the payload size it requires (a union arm is only a candidate at that size).
struct Candidate {
    exact_len: Option<usize>,
    members: Vec<Member>,
}

pub(crate) struct EnumLayouts<'s> {
    schema: &'s CompiledSchema,
    by_sub: FxHashMap<(Sig, Sig), Vec<Candidate>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Action {
    Flags,
    Enum,
    Bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Case {
    pub count: u32,
    pub record: u32,
    pub from: i128,
    pub to: i128,
    /// Every value that was changed, with its count: a hole in the schema's value set shows as a spread.
    pub sources: BTreeMap<i128, u32>,
}

#[derive(Debug, Default)]
pub(crate) struct EnumGateReport {
    pub cases: BTreeMap<(Action, String, String), Case>,
    pub changed_records: Vec<u32>,
}

impl EnumGateReport {
    pub fn total(&self) -> u32 {
        self.cases.values().map(|c| c.count).sum()
    }

    pub fn lines(&self) -> Vec<String> {
        self.cases
            .iter()
            .map(|((action, rec, path), c)| {
                let verb = match action {
                    Action::Flags => "flags masked",
                    Action::Enum => "enum reset",
                    Action::Bool => "bool normalized",
                };
                format!("enum_gate: {verb} {} {rec} {path} (e.g. {:08X}: {:#x} -> {:#x})", c.count, c.record, c.from, c.to)
            })
            .collect()
    }
}

fn scalar_width(codec: Option<&str>) -> Option<usize> {
    match codec? {
        "int8" | "uint8" | "bool" => Some(1),
        "int16" | "uint16" | "uint16le" => Some(2),
        "int32" | "uint32" => Some(4),
        "int64" | "uint64" => Some(8),
        _ => None,
    }
}

fn members_of(spec: &SchemaSubrecordJson) -> Vec<Member> {
    let owned = |spec: &SchemaSubrecordJson| -> Vec<Member> {
        CompiledSchema::struct_field_layout_for_spec(spec, Some(FO4_FORM_VERSION))
            .into_iter()
            .map(|m| Member { offset: m.offset, width: m.width, signed: m.signed, path: m.field_path, enum_ref: m.enum_ref.map(str::to_string) })
            .collect()
    };
    let layout = owned(spec);
    if !layout.is_empty() {
        return layout;
    }
    // A struct with a trailing token-less member (REFR.XLOC's `bytes` tail): its leading members still sit at fixed offsets.
    if spec.union_variants.is_empty()
        && let Some(tokens) = spec.codec.as_deref().and_then(|c| c.strip_prefix("struct:"))
    {
        let count = tokens.split(',').filter(|t| !t.trim().is_empty()).count();
        if spec.fields.iter().all(|f| f.array.is_none()) && spec.fields.len() > count {
            let mut truncated = spec.clone();
            truncated.fields.truncate(count);
            return owned(&truncated);
        }
    }
    match scalar_width(spec.codec.as_deref()) {
        Some(width) if spec.fields.is_empty() => vec![Member {
            offset: 0,
            width,
            signed: spec.codec.as_deref().is_some_and(|c| c.starts_with("int")),
            path: spec.id.clone(),
            enum_ref: spec.enum_ref.clone(),
        }],
        _ => Vec::new(),
    }
}

pub(crate) fn enum_layouts(schema: &CompiledSchema) -> EnumLayouts<'_> {
    let mut by_sub: FxHashMap<(Sig, Sig), Vec<Candidate>> = FxHashMap::default();
    for (rec, def) in &schema.records {
        let Ok(rec_sig) = <Sig>::try_from(rec.as_bytes()) else { continue };
        for sub in &def.subrecords {
            let Ok(sub_sig) = <Sig>::try_from(sub.id.as_bytes()) else { continue };
            // Conditions belong to the condition passes (their parameters are typed by the function).
            if matches!(&sub_sig, b"CTDA" | b"CTDT") {
                continue;
            }
            let candidates = by_sub.entry((rec_sig, sub_sig)).or_default();
            // Rows of a repeated struct: only the first would be read here.
            if sub._array.is_some() {
                candidates.push(Candidate { exact_len: None, members: Vec::new() });
                continue;
            }
            if !sub.union_variants.is_empty() && sub.union_selector.as_deref() != Some("record_form_version") {
                for arm in &sub.union_variants {
                    let plain = SchemaSubrecordJson { id: sub.id.clone(), kind: sub.kind.clone(), codec: arm.codec.clone(), fields: arm.fields.clone(), enum_ref: arm.enum_ref.clone(), ..Default::default() };
                    let members = members_of(&plain);
                    let exact_len = members.last().map(|m| m.offset + m.width);
                    candidates.push(Candidate { exact_len: Some(exact_len.unwrap_or(usize::MAX)), members });
                }
            } else {
                candidates.push(Candidate { exact_len: None, members: members_of(sub) });
            }
        }
    }
    by_sub.retain(|_, c| c.iter().any(|c| c.members.iter().any(|m| m.enum_ref.is_some())));
    EnumLayouts { schema, by_sub }
}

pub(crate) fn gate_enums(items: &mut [ParsedItem], layouts: &EnumLayouts<'_>) -> EnumGateReport {
    let mut records = Vec::new();
    collect_records(items, &mut records);
    let findings: Vec<(u32, Vec<Finding>)> = records
        .par_iter_mut()
        .filter_map(|record| {
            let findings = gate_record(record, layouts);
            (!findings.is_empty()).then(|| (record.form_id, findings))
        })
        .collect();
    let mut report = EnumGateReport::default();
    for (form_id, findings) in findings {
        report.changed_records.push(form_id);
        for f in findings {
            let case = report.cases.entry((f.action, f.rec, f.path)).or_insert(Case { count: 0, record: form_id, from: f.from, to: f.to, sources: BTreeMap::new() });
            case.count += 1;
            *case.sources.entry(f.from).or_default() += 1;
        }
    }
    report
}

pub(crate) fn gate_fo4_enums_handle(target_handle: u64) -> Result<EnumGateReport, String> {
    let schema = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4")?;
    let layouts = enum_layouts(&schema);
    let mut store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref().lock().map_err(|e| e.to_string())?;
    let slot = store.get_mut(&target_handle).ok_or_else(|| format!("no plugin handle: {target_handle}"))?;
    let report = gate_enums(&mut slot.parsed.root_items, &layouts);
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
    from: i128,
    to: i128,
}

fn gate_record(record: &mut ParsedRecord, layouts: &EnumLayouts<'_>) -> Vec<Finding> {
    // The layouts are FO4's form version 131; another version's unions would be read at the wrong arm.
    if record.form_version.is_some_and(|v| v != FO4_FORM_VERSION) {
        return Vec::new();
    }
    let Ok(rec_sig) = <Sig>::try_from(record.signature.as_bytes()) else { return Vec::new() };
    let mut findings = Vec::new();
    // FO3/FNV header bits FO4 never defined for the signature; compression is the writer's bit, never the record's.
    if let Some(rf) = layouts.schema.record_def(&record.signature).and_then(|d| d.record_flags()) {
        let kept = rf.strip(record.flags) | (record.flags & COMPRESSED_FLAG);
        if kept != record.flags {
            findings.push(Finding { action: Action::Flags, rec: record.signature.to_string(), path: "Record Header Flags".into(), from: i128::from(record.flags), to: i128::from(kept) });
            record.flags = kept;
        }
    }
    let subrecords = effective_subrecords_for_record(record);
    let mut edits: Vec<(usize, Vec<u8>)> = Vec::new();
    for (index, sub) in subrecords.iter().enumerate() {
        let Ok(sub_sig) = <Sig>::try_from(sub.signature.as_bytes()) else { continue };
        let Some(candidates) = layouts.by_sub.get(&(rec_sig, sub_sig)) else { continue };
        let len = sub.data.len();
        let live: Vec<&Candidate> = candidates.iter().filter(|c| c.exact_len.is_none_or(|n| n == len)).collect();
        let Some((first, rest)) = live.split_first() else { continue };
        let mut data: Option<Vec<u8>> = None;
        for member in &first.members {
            if member.enum_ref.is_none() || member.width == 0 || member.width > 8 || member.offset + member.width > len {
                continue;
            }
            let mut enums: Vec<&SchemaEnumJson> = Vec::with_capacity(live.len());
            let agreed = std::iter::once(member)
                .chain(rest.iter().map(|c| c.members.iter().find(|m| m.offset == member.offset && m.width == member.width)).map(|m| m.unwrap_or(&NO_MEMBER)))
                .all(|m| match m.enum_ref.as_deref().and_then(|r| layouts.schema.enum_def(r)) {
                    Some(e) => {
                        enums.push(e);
                        true
                    }
                    None => false,
                });
            if !agreed {
                continue;
            }
            let bytes = &data.as_deref().unwrap_or(&sub.data)[member.offset..member.offset + member.width];
            let raw = le(bytes);
            let Some((action, from, to)) = check(&enums, raw, member.width, member.signed) else { continue };
            let buf = data.get_or_insert_with(|| sub.data.to_vec());
            put(&mut buf[member.offset..member.offset + member.width], to);
            findings.push(Finding { action, rec: record.signature.to_string(), path: member.path.clone(), from, to });
        }
        if let Some(data) = data {
            edits.push((index, data));
        }
    }
    if !edits.is_empty() {
        let mut subrecords = subrecords.into_owned();
        for (index, data) in edits {
            subrecords[index].data = Bytes::from(data);
        }
        record.subrecords = subrecords;
        // The writer prefers a stored payload; the edited subrecords must be what it encodes.
        record.raw_payload = None;
    }
    findings
}

static NO_MEMBER: Member = Member { offset: 0, width: 0, signed: false, path: String::new(), enum_ref: None };

/// The new value when the member is invalid for every enum it could be (`raw` is the unsigned read).
fn check(enums: &[&SchemaEnumJson], raw: u64, width: usize, signed: bool) -> Option<(Action, i128, i128)> {
    let unsigned = i128::from(raw);
    if enums.iter().all(|e| e.is_flags()) {
        if enums.iter().any(|e| e.unknown_is_unused) {
            return None;
        }
        let mask = enums.iter().fold(0i128, |m, e| m | e.valid_flag_mask());
        let masked = unsigned & mask;
        return (masked != unsigned).then_some((Action::Flags, unsigned, masked));
    }
    if enums.iter().any(|e| e.is_flags()) {
        return None;
    }
    if enums.iter().all(|e| e.is_bool_enum()) {
        let truth = i128::from(raw != 0);
        return (truth != unsigned).then_some((Action::Bool, unsigned, truth));
    }
    // A one-value enum is likely a schema the generator could not evaluate, so its other values are kept as data.
    if enums.iter().any(|e| e.values.len() < 2) {
        return None;
    }
    let value = if signed && width < 8 { unsigned - (i128::from(raw >> (8 * width - 1) & 1) << (8 * width)) } else { unsigned };
    // An all-ones value is the "unset" sentinel (-1 / 0xFF..), not a stray enum value.
    if enums.iter().any(|e| e.contains_value(value)) || raw == u64::MAX >> (64 - 8 * width as u32) {
        return None;
    }
    let reset = |e: &&SchemaEnumJson| e.fallback_value().or_else(|| e.contains_value(0).then_some(0));
    let to = reset(&enums[0])?;
    if enums.iter().any(|e| reset(e) != Some(to)) {
        return None;
    }
    // Written back in the member's width (a negative default is its two's complement).
    let to_bits = to & ((1i128 << (8 * width)) - 1);
    (to_bits != unsigned).then_some((Action::Enum, unsigned, to_bits))
}

fn le(bytes: &[u8]) -> u64 {
    bytes.iter().enumerate().fold(0, |v, (i, &b)| v | u64::from(b) << (8 * i))
}

fn put(bytes: &mut [u8], value: i128) {
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = (value >> (8 * i)) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_authoring_core::plugin_runtime::{ParsedSubrecord, compiled_schema_for_game_str};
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

    fn subs(item: &ParsedItem) -> Vec<Vec<u8>> {
        match item {
            ParsedItem::Record(r) => r.subrecords.iter().map(|s| s.data.to_vec()).collect(),
            ParsedItem::Group(_) => unreachable!(),
        }
    }

    fn gate(items: &mut [ParsedItem]) -> EnumGateReport {
        let schema = compiled_schema_for_game_str("fo4").unwrap();
        let layouts = enum_layouts(&schema);
        gate_enums(items, &layouts)
    }

    fn enum_def(name: &str) -> SchemaEnumJson {
        compiled_schema_for_game_str("fo4").unwrap().enum_def(name).unwrap().clone()
    }

    #[test]
    fn fnv_shaped_dest_and_xloc_are_masked_at_fo4_offsets() {
        let mut dest = 50i32.to_le_bytes().to_vec();
        dest.extend([1, 0x41, 0, 0]);
        let mut xloc = vec![40, 0, 0, 0];
        xloc.extend(0x0700_1234u32.to_le_bytes());
        xloc.extend([0xFF, 0, 0, 0]);
        xloc.extend([0; 8]);
        let mut items = vec![record("PROJ", 0x0700_0801, &[("DEST", dest.clone())]), record("REFR", 0x0700_0802, &[("XLOC", xloc.clone())])];
        let report = gate(&mut items);

        let mut want_dest = dest;
        want_dest[5] = 0x01;
        assert_eq!(subs(&items[0])[0], want_dest, "only DEST.flags changes; health and count stay");
        let out = &subs(&items[1])[0];
        assert_eq!(&out[4..8], &0x0700_1234u32.to_le_bytes(), "the key FormID is untouched");
        assert_eq!(&out[12..], &[0; 8], "the trailing bytes are untouched");
        let level = enum_def("REFR.XLOC.level");
        assert!(level.contains_value(i128::from(out[0])), "level reset to a defined FO4 level, got {}", out[0]);
        let flags = enum_def("REFR.XLOC.flags");
        assert_eq!(i128::from(out[8]), 0xFF & flags.valid_flag_mask());
        assert_eq!(report.changed_records, vec![0x0700_0801, 0x0700_0802]);
        let lines = report.lines();
        assert!(lines.iter().any(|l| l.starts_with("enum_gate: flags masked 1 PROJ DEST.flags")), "{lines:?}");
    }

    #[test]
    fn skyrim_shaped_enum_bool_and_flags_fields() {
        let schema = compiled_schema_for_game_str("fo4").unwrap();
        let mgef = CompiledSchema::struct_field_layout_for_spec(schema.records["MGEF"].subrecords.iter().find(|s| s.id == "DATA").unwrap(), Some(131));
        let archetype = mgef.iter().find(|m| m.field_id == "archetype").unwrap();
        let mut data = vec![0x11u8; mgef.last().map(|m| m.offset + m.width).unwrap()];
        put(&mut data[archetype.offset..archetype.offset + 4], 200);
        let mut rdat = 8u32.to_le_bytes().to_vec();
        rdat.extend([0x7F, 50, 0, 0]);
        let mut cams = [0u32, 0, 0, 0x300 | 0x1].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        cams.extend(1.5f32.to_le_bytes().repeat(12));
        let mut items = vec![
            record("REGN", 0x0800_0801, &[("RDAT", rdat)]),
            record("CAMS", 0x0800_0802, &[("DATA", cams.clone())]),
            record("MGEF", 0x0800_0803, &[("DATA", data.clone())]),
        ];
        let report = gate(&mut items);

        let mgef_out = &subs(&items[2])[0];
        let arch = enum_def(archetype.enum_ref.unwrap());
        assert!(!arch.contains_value(200));
        assert_eq!(i128::from(u32::from_le_bytes(mgef_out[archetype.offset..archetype.offset + 4].try_into().unwrap())), arch.fallback_value().unwrap());
        let out = &subs(&items[0])[0];
        assert_eq!(out[..4], 8u32.to_le_bytes(), "no reset target: the type is left");
        assert_eq!(out[4..], [1, 50, 0, 0], "bool -> 1, priority untouched");
        let cams_out = &subs(&items[1])[0];
        let mask = enum_def("CAMS.DATA.flags").valid_flag_mask();
        assert_eq!(i128::from(u32::from_le_bytes(cams_out[12..16].try_into().unwrap())), 0x301 & mask);
        assert_eq!(cams_out[16..], cams[16..], "the floats after the flags are untouched");
        assert!(report.total() >= 3, "{:?}", report.lines());
    }

    /// Non-Playable, Deleted and the compression bit stay; a permissive signature (REFR) keeps everything.
    #[test]
    fn fnv_weap_header_flags_masked_to_fo4_set() {
        let set_flags = |item: &mut ParsedItem, flags: u32| {
            if let ParsedItem::Record(r) = item {
                r.flags = flags;
            }
        };
        let flags_of = |item: &ParsedItem| match item {
            ParsedItem::Record(r) => r.flags,
            ParsedItem::Group(_) => unreachable!(),
        };
        let fnv = 1 << 10 | 1 << 27 | 1 << 29;
        let mut items = vec![record("WEAP", 0x0700_0A01, &[]), record("REFR", 0x0700_0A02, &[])];
        set_flags(&mut items[0], fnv | 0x4 | 0x20 | COMPRESSED_FLAG);
        set_flags(&mut items[1], fnv);
        let report = gate(&mut items);
        assert_eq!(flags_of(&items[0]), 0x4 | 0x20 | COMPRESSED_FLAG);
        assert_eq!(flags_of(&items[1]), fnv);
        assert_eq!(report.changed_records, vec![0x0700_0A01]);
        assert!(report.lines().iter().any(|l| l.starts_with("enum_gate: flags masked 1 WEAP Record Header Flags")), "{:?}", report.lines());
    }

    #[test]
    fn valid_values_unused_flag_sets_and_unset_sentinels_are_left() {
        assert_eq!(check(&[&enum_def("REGN.RDAT.type")], u64::from(u32::MAX), 4, false), None, "all-ones sentinel");
        let unused = compiled_schema_for_game_str("fo4").unwrap().enums.values().find(|e| e.is_flags() && e.unknown_is_unused).unwrap().clone();
        assert_eq!(check(&[&unused], u64::MAX >> 1, 8, false), None, "unknown_is_unused keeps unnamed bits");
        assert_eq!(check(&[&enum_def("mood_enum")], 3, 1, false), None, "FO4 moods 0-7 are defined since the schema fix");
        let dest = enum_def("PROJ.DEST.flags");
        assert_eq!(check(&[&dest], 0x01, 1, false), None);
        // A scope-overloaded member is reset only when every reading agrees it is invalid.
        let rtype = enum_def("REGN.RDAT.type");
        assert_eq!(check(&[&rtype, &dest], 8, 4, false), None, "flags and enum readings disagree");

        let mut items = vec![record("PROJ", 0x0700_0801, &[("DEST", vec![50, 0, 0, 0, 1, 0x01, 0, 0])])];
        let report = gate(&mut items);
        assert!(report.changed_records.is_empty());
        assert_eq!(subs(&items[0])[0], [50, 0, 0, 0, 1, 0x01, 0, 0]);
    }
}
