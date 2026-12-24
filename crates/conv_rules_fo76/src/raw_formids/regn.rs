//! Weather lists (CLMT `WLST`, REGN `RDWT`/`RDSA`, WTHR slots) and the REGN reference sanitizer: a region
//! whose world, weather or music no longer resolves loses that entry, and region-data blocks left without a
//! matching payload are pruned.

use super::{Cx, Field, MASK, put, rewrite_formid_at, rewrite_or_null_formid_at};
use crate::decoded::Shape;
use crate::family::u32_at;

const ROW: usize = 12;

fn remap_leaves(f: &mut Field<'_>, cx: &Cx) -> bool {
    let mut changed = false;
    for (offset, _) in f.leaves.clone() {
        let Some(raw) = u32_at(&f.sub.data, offset).filter(|raw| *raw != 0 && cx.source_index(*raw)) else { continue };
        let Some(target) = cx.encoded.get(&(raw & MASK)).copied() else { continue };
        if target != 0 && target >> 24 > cx.n {
            continue;
        }
        if target != cx.norm(raw) {
            put(&mut f.sub.data, offset, target);
            changed = true;
        }
    }
    changed
}

fn rows(data: &mut [u8], offsets: &[usize], cx: &Cx) -> bool {
    if data.len() % ROW != 0 {
        return false;
    }
    let mut changed = false;
    for row in (0..data.len()).step_by(ROW) {
        for offset in offsets {
            changed |= rewrite_formid_at(data, row + offset, &cx.encoded);
        }
    }
    changed
}

pub(super) fn weather_lists(sig: &[u8; 4], fs: &mut [Field<'_>], cx: &Cx) -> bool {
    let mut changed = false;
    for f in fs.iter_mut() {
        changed |= match (sig, &f.sub.sig) {
            (b"CLMT", b"WLST") | (b"REGN", b"RDWT") if f.is_bytes() => rows(&mut f.sub.data, &[0, 8], cx),
            (b"CLMT", b"WLST") | (b"REGN", b"RDWT") => remap_leaves(f, cx),
            (b"WTHR", sub) if f.is_bytes() => match sub {
                b"IMSP" | b"WGDR" | b"HNAM" => {
                    f.sub.data.len() % 4 == 0
                        && (0..f.sub.data.len()).step_by(4).fold(false, |c, offset| rewrite_or_null_formid_at(&mut f.sub.data, offset, cx) | c)
                }
                b"SNAM" => rewrite_or_null_formid_at(&mut f.sub.data, 0, cx),
                b"UNAM" => rewrite_or_null_formid_at(&mut f.sub.data, 0, cx) | rewrite_or_null_formid_at(&mut f.sub.data, 8, cx),
                _ => false,
            },
            (b"WTHR", _) => remap_leaves(f, cx),
            _ => false,
        };
    }
    if sig == b"REGN" {
        for f in fs.iter_mut().filter(|f| f.sub.sig == *b"RDSA" && f.is_bytes()) {
            changed |= rows(&mut f.sub.data, &[0], cx);
        }
    }
    changed
}

fn regn_target_valid(encoded: u32, expected: Option<&[u8; 4]>, cx: &Cx) -> bool {
    if encoded == 0 {
        return false;
    }
    match cx.sig(encoded) {
        Some(sig) => expected.is_none_or(|expected| sig == expected),
        None => encoded >> 24 == 0 && cx.valid(encoded),
    }
}

fn check_leaf(data: &mut [u8], offset: usize, expected: Option<&[u8; 4]>, cx: &Cx, changed: &mut bool) -> bool {
    let Some(mut raw) = u32_at(data, offset) else { return false };
    if raw & MASK == 0 {
        return false;
    }
    if let Some(target) = cx.mapped_leaf(raw) {
        put(data, offset, target);
        raw = target;
        *changed = true;
    }
    regn_target_valid(cx.norm(raw), expected, cx)
}

fn check_raw(data: &mut [u8], offset: usize, expected: Option<&[u8; 4]>, cx: &Cx, changed: &mut bool) -> bool {
    let Some(mut raw) = u32_at(data, offset) else { return false };
    if raw == 0 {
        return false;
    }
    if raw >> 24 == 0
        && let Some(target) = cx.encoded.get(&raw).copied()
        && target != raw
    {
        raw = target;
        put(data, offset, target);
        *changed = true;
    }
    regn_target_valid(raw, expected, cx)
}

fn single_ref(f: &mut Field<'_>, expected: Option<&[u8; 4]>, cx: &Cx, changed: &mut bool) -> bool {
    if f.is_bytes() {
        return check_raw(&mut f.sub.data, 0, expected, cx, changed);
    }
    match f.formid() {
        Some(None) => false,
        Some(Some(_)) => check_leaf(&mut f.sub.data, 0, expected, cx, changed),
        None => true,
    }
}

fn weather_rows(f: &mut Field<'_>, cx: &Cx, changed: &mut bool) -> bool {
    let data = &mut f.sub.data;
    match f.shape {
        Shape::Bytes => {
            if data.len() % ROW != 0 {
                return true;
            }
            let mut kept = Vec::with_capacity(data.len());
            for row in data.chunks(ROW) {
                let mut row = row.to_vec();
                if !check_raw(&mut row, 0, None, cx, changed) {
                    *changed = true;
                    continue;
                }
                if !check_raw(&mut row, 8, None, cx, changed) {
                    put(&mut row, 8, 0);
                    *changed = true;
                }
                kept.extend_from_slice(&row);
            }
            if kept.is_empty() {
                return false;
            }
            if kept != *data {
                *data = kept;
                *changed = true;
            }
            true
        }
        Shape::Leaves => {
            let before = data.len() / ROW;
            let mut kept = Vec::with_capacity(data.len());
            for row in data.chunks(ROW) {
                let mut row = row.to_vec();
                let weather_ok = u32_at(&row, 0) == Some(0) || check_leaf(&mut row, 0, None, cx, changed);
                if u32_at(&row, 8) != Some(0) && !check_leaf(&mut row, 8, None, cx, changed) {
                    put(&mut row, 8, 0);
                    *changed = true;
                }
                if weather_ok {
                    kept.extend_from_slice(&row);
                }
            }
            if kept.len() / ROW != before {
                *changed = true;
            }
            *data = kept;
            !data.is_empty()
        }
        Shape::Scalar => true,
    }
}

pub(super) fn sanitize(sig: &[u8; 4], fs: &mut Vec<Field<'_>>, cx: &Cx, lstring_set: &dyn Fn(u32) -> bool, localized: bool) -> bool {
    if sig != b"REGN" {
        return false;
    }
    let mut changed = false;
    fs.retain_mut(|f| {
        let keep = match &f.sub.sig {
            b"WNAM" => single_ref(f, Some(b"WRLD"), cx, &mut changed),
            b"RDMO" => single_ref(f, None, cx, &mut changed),
            b"RDWT" => weather_rows(f, cx, &mut changed),
            _ => true,
        };
        changed |= !keep;
        keep
    });
    if !fs.iter().any(|f| f.sub.sig == *b"WNAM") {
        let mut in_region_data = false;
        fs.retain(|f| {
            in_region_data |= f.sub.sig == *b"RDAT";
            let drop = !in_region_data && matches!(&f.sub.sig, b"RPLI" | b"RPLD" | b"ANAM");
            changed |= drop;
            !drop
        });
    }
    changed | prune_orphan_data(fs, lstring_set, localized)
}

fn is_payload(sig: &[u8; 4]) -> bool {
    matches!(sig, b"ICON" | b"RDMO" | b"RDMP" | b"RDOT" | b"RDGS" | b"RDWT" | b"RLDM" | b"ANAM" | b"RDSA")
}

fn non_empty(f: &Field<'_>, lstring_set: &dyn Fn(u32) -> bool, localized: bool) -> bool {
    let data = &f.sub.data;
    match f.shape {
        Shape::Bytes | Shape::Leaves => !data.is_empty(),
        Shape::Scalar => match f.codec {
            Some("formid") => u32_at(data, 0).is_some_and(|raw| raw & MASK != 0),
            Some("zstring") => data.first().is_some_and(|b| *b != 0),
            Some("lstring") if localized => u32_at(data, 0).is_some_and(lstring_set),
            Some("lstring") => data.first().is_some_and(|b| *b != 0),
            _ => !data.is_empty(),
        },
    }
}

fn prune_orphan_data(fs: &mut Vec<Field<'_>>, lstring_set: &dyn Fn(u32) -> bool, localized: bool) -> bool {
    let mut changed = false;
    let mut kept = Vec::with_capacity(fs.len());
    let mut index = 0;
    while index < fs.len() {
        let entry = &fs[index];
        index += 1;
        if entry.sub.sig != *b"RDAT" {
            kept.push(entry.clone());
            continue;
        }
        let rdat_type = if entry.is_bytes() { u32_at(&entry.sub.data, 0) } else { None };
        let start = index;
        while index < fs.len() && fs[index].sub.sig != *b"RDAT" && is_payload(&fs[index].sub.sig) {
            index += 1;
        }
        let payload = &fs[start..index];
        let matches = |f: &Field<'_>| {
            non_empty(f, lstring_set, localized)
                && match rdat_type {
                    Some(2 | 5) => f.sub.sig == *b"RDOT",
                    Some(3) => f.sub.sig == *b"RDWT",
                    Some(4) => matches!(&f.sub.sig, b"ICON" | b"RDMP"),
                    Some(6) => f.sub.sig == *b"RDGS",
                    Some(7) => matches!(&f.sub.sig, b"RDMO" | b"RDSA"),
                    _ => is_payload(&f.sub.sig),
                }
        };
        if rdat_type.is_some() && payload.iter().any(matches) {
            kept.push(entry.clone());
            kept.extend(payload.iter().cloned());
        } else {
            changed = true;
        }
    }
    if changed {
        *fs = kept;
    }
    changed
}
