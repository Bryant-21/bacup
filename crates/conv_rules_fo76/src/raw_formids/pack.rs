//! PACK templates: a package whose `PKCU` names a template with a newer version gains the template's
//! missing data inputs (`ANAM` rows keyed by `UNAM`), the template's input count and version, and its
//! `XNAM`. Three audited FNV packages keep their FO4 template contract.

use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;

use conv_core::world::World;

use super::{Cx, Field, MASK, take_fields};
use crate::decoded::Decoder;
use crate::family::u32_at;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Pkcu {
    data_input_count: u32,
    package_template: u32,
    version: u32,
}

pub(super) fn audited_template(local: u32) -> Option<Pkcu> {
    match local {
        0x0012_31B6 | 0x0013_3F3E => Some(Pkcu { data_input_count: 7, package_template: 0x0000_2CE0, version: 2 }),
        0x0012_31B7 => Some(Pkcu { data_input_count: 6, package_template: 0x0000_3896, version: 3 }),
        _ => None,
    }
}

const FALLBACK_TRAVEL: Pkcu = Pkcu { data_input_count: 4, package_template: 0x0000_2CB0, version: 1 };

/// An audited package whose procedure did not prove out was lowered to the fallback travel package (its
/// record warnings are the receipt), so its template contract does not apply.
pub(super) fn fell_back(fs: &[Field<'_>], expected: Pkcu) -> bool {
    expected != FALLBACK_TRAVEL && read_pkcu(fs).is_some_and(|(_, actual)| actual == FALLBACK_TRAVEL)
}

fn audited_pkcu(fs: &[Field<'_>], raw: u32) -> Result<(usize, Pkcu), ConversionError> {
    let local = raw & MASK;
    let mut matches = fs.iter().enumerate().filter(|(_, f)| f.sub.sig == *b"PKCU");
    let (index, f) = matches.next().ok_or_else(|| ConversionError::Missing(format!("audited FNV PACK {local:06X} is missing PKCU")))?;
    if matches.next().is_some() {
        return Err(ConversionError::Conflict(format!("audited FNV PACK {local:06X} has duplicate PKCU subrecords")));
    }
    if !f.is_bytes() {
        return Err(ConversionError::InvalidData(format!("audited FNV PACK {local:06X} PKCU is not raw target-layout bytes")));
    }
    if f.sub.data.len() != 12 {
        return Err(ConversionError::InvalidData(format!("audited FNV PACK {local:06X} PKCU is {} bytes, expected 12", f.sub.data.len())));
    }
    let d = &f.sub.data;
    Ok((index, Pkcu { data_input_count: u32_at(d, 0).unwrap(), package_template: u32_at(d, 4).unwrap(), version: u32_at(d, 8).unwrap() }))
}

pub(super) fn validate_audited(fs: &[Field<'_>], raw: u32, expected: Pkcu) -> Result<(), ConversionError> {
    let (_, actual) = audited_pkcu(fs, raw)?;
    if actual.data_input_count != expected.data_input_count || actual.package_template != expected.package_template || actual.version != expected.version {
        return Err(ConversionError::InvalidData(format!(
            "audited FNV PACK {:06X} PKCU changed: got ({}, {:08X}, {}), expected ({}, {:08X}, {})",
            raw & MASK,
            actual.data_input_count,
            actual.package_template,
            actual.version,
            expected.data_input_count,
            expected.package_template,
            expected.version
        )));
    }
    Ok(())
}

pub(super) fn restore_audited(fs: &mut [Field<'_>], raw: u32, expected: Pkcu) -> Result<bool, ConversionError> {
    let (index, actual) = audited_pkcu(fs, raw)?;
    if actual.data_input_count != expected.data_input_count || actual.version != expected.version {
        return Err(ConversionError::InvalidData(format!("audited FNV PACK {:06X} PKCU shape changed during raw FormID rewrite", raw & MASK)));
    }
    if actual.package_template == expected.package_template {
        return Ok(false);
    }
    fs[index].sub.data[4..8].copy_from_slice(&expected.package_template.to_le_bytes());
    Ok(true)
}

fn read_pkcu(fs: &[Field<'_>]) -> Option<(usize, Pkcu)> {
    let (index, f) = fs.iter().enumerate().find(|(_, f)| f.sub.sig == *b"PKCU")?;
    if !f.is_bytes() || f.sub.data.len() < 12 {
        return None;
    }
    let d = &f.sub.data;
    Some((index, Pkcu { data_input_count: u32_at(d, 0)?, package_template: u32_at(d, 4)?, version: u32_at(d, 8)? }))
}

fn data_end(fs: &[Field<'_>], pkcu: usize) -> usize {
    (pkcu + 1..fs.len()).find(|i| fs[*i].sub.sig == *b"XNAM").unwrap_or(fs.len())
}

fn unam_value(f: &Field<'_>) -> Option<u32> {
    if f.sub.sig != *b"UNAM" {
        return None;
    }
    let data = &f.sub.data;
    if f.is_bytes() {
        return if data.len() >= 4 { u32_at(data, 0) } else { data.first().map(|b| u32::from(*b)) };
    }
    match f.codec {
        Some("int8") => data.first().map(|b| *b as i8).and_then(|v| u32::try_from(v).ok()),
        Some("uint8") => data.first().map(|b| u32::from(*b)),
        Some("int16" | "uint16") => data.get(0..2).map(|b| u16::from_le_bytes([b[0], b[1]])).map(|v| if f.codec == Some("int16") { v as i16 as i64 } else { v as i64 }).and_then(|v| u32::try_from(v).ok()),
        Some("int32") => u32_at(data, 0).and_then(|v| u32::try_from(v as i32).ok()),
        Some("uint32") => u32_at(data, 0),
        _ => None,
    }
}

struct Trailing {
    anams: Vec<usize>,
    unams: Vec<usize>,
    first_unam: usize,
}

fn trailing_layout(fs: &[Field<'_>], pkcu: usize, end: usize) -> Option<Trailing> {
    let anams: Vec<usize> = (pkcu + 1..end).filter(|i| fs[*i].sub.sig == *b"ANAM").collect();
    let unams: Vec<usize> = (pkcu + 1..end).filter(|i| fs[*i].sub.sig == *b"UNAM").collect();
    if anams.is_empty() || anams.len() != unams.len() {
        return None;
    }
    let first_unam = *unams.first()?;
    if first_unam <= *anams.last()? || !fs[first_unam..end].iter().all(|f| f.sub.sig == *b"UNAM") {
        return None;
    }
    Some(Trailing { anams, unams, first_unam })
}

struct Chunk<'d> {
    unam: Option<u32>,
    data: Vec<Field<'d>>,
    unam_field: Option<Field<'d>>,
}

fn chunks<'d>(fs: &[Field<'d>]) -> Vec<Chunk<'d>> {
    let Some((pkcu, _)) = read_pkcu(fs) else { return Vec::new() };
    let end = data_end(fs, pkcu);
    if let Some(layout) = trailing_layout(fs, pkcu, end) {
        return layout
            .anams
            .iter()
            .enumerate()
            .map(|(input, start)| {
                let stop = layout.anams.get(input + 1).copied().unwrap_or(layout.first_unam);
                let unam = fs[layout.unams[input]].clone();
                Chunk { unam: unam_value(&unam), data: fs[*start..stop].to_vec(), unam_field: Some(unam) }
            })
            .collect();
    }
    let mut out = Vec::new();
    let mut start = None;
    for index in pkcu + 1..end {
        if start.is_none() {
            if fs[index].sub.sig != *b"ANAM" {
                continue;
            }
            start = Some(index);
        }
        if fs[index].sub.sig != *b"UNAM" {
            continue;
        }
        let Some(from) = start.take() else { continue };
        out.push(Chunk { unam: unam_value(&fs[index]), data: fs[from..=index].to_vec(), unam_field: None });
    }
    out
}

fn insert<'d>(fs: &mut Vec<Field<'d>>, pkcu: usize, chunks: Vec<Chunk<'d>>) {
    let end = data_end(fs, pkcu);
    let trailing = if chunks.iter().all(|c| c.unam_field.is_some()) { trailing_layout(fs, pkcu, end) } else { None };
    if let Some(layout) = trailing {
        let mut at = layout.first_unam;
        for chunk in &chunks {
            for f in &chunk.data {
                fs.insert(at, f.clone());
                at += 1;
            }
        }
        let mut at = data_end(fs, pkcu);
        for chunk in chunks {
            if let Some(f) = chunk.unam_field {
                fs.insert(at, f);
                at += 1;
            }
        }
        return;
    }
    let mut at = data_end(fs, pkcu);
    for chunk in chunks {
        for f in chunk.data.into_iter().chain(chunk.unam_field) {
            fs.insert(at, f);
            at += 1;
        }
    }
}

fn from_template<'d>(fs: &mut Vec<Field<'d>>, template: &[Field<'d>]) -> bool {
    let Some((pkcu, instance)) = read_pkcu(fs) else { return false };
    let Some((_, template_pkcu)) = read_pkcu(template) else { return false };
    if instance.package_template == 0 || instance.version >= template_pkcu.version {
        return false;
    }
    let end = data_end(fs, pkcu);
    let mut existing: Vec<u32> = fs[pkcu + 1..end].iter().filter(|f| f.sub.sig == *b"UNAM").filter_map(unam_value).collect();
    let mut missing = Vec::new();
    for chunk in chunks(template) {
        let Some(unam) = chunk.unam else { continue };
        if existing.contains(&unam) {
            continue;
        }
        existing.push(unam);
        missing.push(chunk);
    }
    if !missing.is_empty() {
        insert(fs, pkcu, missing);
    }
    let end = data_end(fs, pkcu);
    let count = fs[pkcu + 1..end].iter().filter(|f| f.sub.sig == *b"ANAM").count() as u32;
    if count < template_pkcu.data_input_count {
        return false;
    }
    let pkcu_data = &mut fs[pkcu].sub.data;
    let mut changed = false;
    if pkcu_data[0..4] != count.to_le_bytes() {
        pkcu_data[0..4].copy_from_slice(&count.to_le_bytes());
        changed = true;
    }
    if pkcu_data[8..12] != template_pkcu.version.to_le_bytes() {
        pkcu_data[8..12].copy_from_slice(&template_pkcu.version.to_le_bytes());
        changed = true;
    }
    let xnam = template.iter().find(|f| f.sub.sig == *b"XNAM").map(|f| f.sub.data.clone());
    if let (Some(xnam), Some(own)) = (xnam, fs.iter_mut().find(|f| f.sub.sig == *b"XNAM"))
        && own.sub.data != xnam
    {
        own.sub.data = xnam;
        changed = true;
    }
    changed
}

pub(super) fn resolve_template_inputs<'d>(
    world: &World<'_>,
    decoder: &'d Decoder,
    rewritten: &FxHashMap<u32, Vec<Field<'d>>>,
    fs: &mut Vec<Field<'d>>,
    sig: &[u8; 4],
    cx: &Cx,
) -> bool {
    if sig != b"PACK" {
        return false;
    }
    let Some((_, pkcu)) = read_pkcu(fs) else { return false };
    let template = pkcu.package_template;
    if template == 0 || (template >> 24) > cx.n {
        return false;
    }
    if let Some(template_fields) = rewritten.get(&cx.norm(template)) {
        return from_template(fs, template_fields);
    }
    let raw = if template >> 24 == cx.n { (world.target.own_index() << 24) | (template & MASK) } else { template };
    let Some(mut rec) = world.target_record(raw).filter(|rec| rec.sig == *b"PACK") else { return false };
    from_template(fs, &take_fields(decoder, &mut rec))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    fn pkcu(count: u32, template: u32, version: u32) -> Vec<Field<'static>> {
        let data = [count, template, version].iter().flat_map(|v| v.to_le_bytes()).collect();
        vec![Field { sub: Sub { sig: *b"PKCU", data }, shape: crate::decoded::Shape::Bytes, codec: None, leaves: Vec::new() }]
    }

    #[test]
    fn only_a_patrol_contract_lowered_to_travel_counts_as_fallen_back() {
        let patrol = audited_template(0x0013_3F3E).unwrap();
        let sit = audited_template(0x0012_31B7).unwrap();
        assert!(fell_back(&pkcu(4, 0x2CB0, 1), patrol));
        assert!(!fell_back(&pkcu(7, 0x2CE0, 2), patrol));
        assert!(!fell_back(&pkcu(6, 0x3896, 3), sit));
        assert!(!fell_back(&pkcu(4, 0x2CB0, 1), FALLBACK_TRAVEL));
        assert!(validate_audited(&pkcu(5, 0x2CB0, 1), 0x0013_3F3E, patrol).is_err());
    }

    #[test]
    fn owned_template_fields_preserve_inputs_and_rewritten_template_priority() {
        use conv_core::plugin::{Plugin, Rec};

        let decoder = Decoder::for_game("fo4").unwrap();
        let template = |version, value: f32| Rec {
            sig: *b"PACK", form_id: 0x120, flags: 0, version_control: 0, form_version: 131, version2: 0,
            subs: vec![
                pkcu(1, 0, version).remove(0).sub,
                Sub { sig: *b"ANAM", data: b"Float\0".to_vec() },
                Sub { sig: *b"CNAM", data: value.to_le_bytes().to_vec() },
                Sub { sig: *b"UNAM", data: vec![0] },
                Sub { sig: *b"XNAM", data: version.to_le_bytes().to_vec() },
            ],
        };
        let world = World::new(Plugin::from_records("Test.esp", &[], &[template(2, 1.0)]).unwrap(), vec![], None);
        let original = world.target_record(0x120);
        let cx = Cx::new(0, FxHashMap::default(), FxHashMap::default(), None, &|_| None, "fo76");
        let rewritten = FxHashMap::from_iter([(0x120, take_fields(&decoder, &mut template(3, 2.0)))]);
        for (templates, version, value) in [(&FxHashMap::default(), 2, 1.0f32), (&rewritten, 3, 2.0)] {
            let mut fs = pkcu(0, 0x120, 0);
            fs.push(Field { sub: Sub { sig: *b"XNAM", data: vec![0; 4] }, shape: crate::decoded::Shape::Bytes, codec: None, leaves: vec![] });
            assert!(resolve_template_inputs(&world, &decoder, templates, &mut fs, b"PACK", &cx));
            assert_eq!(fs.iter().map(|field| field.sub.clone()).collect::<Vec<_>>(), vec![
                pkcu(1, 0x120, version).remove(0).sub,
                Sub { sig: *b"ANAM", data: b"Float\0".to_vec() },
                Sub { sig: *b"CNAM", data: value.to_le_bytes().to_vec() },
                Sub { sig: *b"UNAM", data: vec![0] },
                Sub { sig: *b"XNAM", data: version.to_le_bytes().to_vec() },
            ]);
            assert!(fs[2].is_bytes());
        }
        assert_eq!(world.target_record(0x120), original);
    }
}
