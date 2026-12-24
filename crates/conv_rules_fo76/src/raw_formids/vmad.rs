//! VMAD script object properties (and QUST fragment / alias scripts): a source-local object the first master
//! does not hold is rewritten to its converted target. The walk works on a copy and keeps it only when the
//! whole VMAD parsed.

use super::{Cx, rewrite_formid_at};

pub(super) fn rewrite(bytes: &mut [u8], record_sig: &[u8; 4], cx: &Cx) -> bool {
    let mut rewritten = bytes.to_vec();
    match inner(&mut rewritten, record_sig, cx) {
        Some(true) => {
            bytes.copy_from_slice(&rewritten);
            true
        }
        _ => false,
    }
}

fn inner(bytes: &mut [u8], record_sig: &[u8; 4], cx: &Cx) -> Option<bool> {
    if bytes.len() < 6 {
        return None;
    }
    let format = u16_at(bytes, 2)?;
    let scripts = u16_at(bytes, 4)? as usize;
    let mut offset = 6;
    let mut changed = false;
    for _ in 0..scripts {
        changed |= script(bytes, &mut offset, format, cx)?;
    }
    if record_sig == b"QUST"
        && offset < bytes.len()
        && let Some(fragments_changed) = quest_tail(bytes, &mut offset, format, cx)
    {
        changed |= fragments_changed;
    }
    Some(changed)
}

fn quest_tail(bytes: &mut [u8], offset: &mut usize, format: u16, cx: &Cx) -> Option<bool> {
    advance(bytes, offset, 1)?;
    let fragments = u16_at(bytes, *offset)? as usize;
    advance(bytes, offset, 2)?;
    let name_len = u16_at(bytes, *offset)? as usize;
    advance(bytes, offset, 2)?;
    let mut changed = false;
    if name_len > 0 {
        advance(bytes, offset, name_len)?;
        advance(bytes, offset, 1)?;
        let properties = u16_at(bytes, *offset)? as usize;
        advance(bytes, offset, 2)?;
        for _ in 0..properties {
            changed |= property(bytes, offset, format, cx)?;
        }
    }
    for _ in 0..fragments {
        advance(bytes, offset, 9)?;
        skip_string(bytes, offset)?;
        skip_string(bytes, offset)?;
    }
    let aliases = u16_at(bytes, *offset)? as usize;
    advance(bytes, offset, 2)?;
    for _ in 0..aliases {
        changed |= object(bytes, offset, format, cx)?;
        advance(bytes, offset, 2)?;
        let alias_format = u16_at(bytes, *offset)?;
        advance(bytes, offset, 2)?;
        let alias_scripts = u16_at(bytes, *offset)? as usize;
        advance(bytes, offset, 2)?;
        for _ in 0..alias_scripts {
            changed |= script(bytes, offset, alias_format, cx)?;
        }
    }
    Some(changed)
}

fn script(bytes: &mut [u8], offset: &mut usize, format: u16, cx: &Cx) -> Option<bool> {
    skip_string(bytes, offset)?;
    advance(bytes, offset, 1)?;
    let properties = u16_at(bytes, *offset)? as usize;
    advance(bytes, offset, 2)?;
    let mut changed = false;
    for _ in 0..properties {
        changed |= property(bytes, offset, format, cx)?;
    }
    Some(changed)
}

fn property(bytes: &mut [u8], offset: &mut usize, format: u16, cx: &Cx) -> Option<bool> {
    skip_string(bytes, offset)?;
    let kind = *bytes.get(*offset)?;
    advance(bytes, offset, 2)?;
    value(bytes, offset, kind, format, cx)
}

fn value(bytes: &mut [u8], offset: &mut usize, kind: u8, format: u16, cx: &Cx) -> Option<bool> {
    match kind {
        0 | 6 => Some(false),
        1 => object(bytes, offset, format, cx),
        2 => skip_string(bytes, offset).map(|_| false),
        3 | 4 | 16 => advance(bytes, offset, 4).map(|_| false),
        5 => advance(bytes, offset, 1).map(|_| false),
        7 => structure(bytes, offset, format, cx),
        11 => {
            let count = count(bytes, offset)?;
            let mut changed = false;
            for _ in 0..count {
                changed |= object(bytes, offset, format, cx)?;
            }
            Some(changed)
        }
        12 => {
            for _ in 0..count(bytes, offset)? {
                skip_string(bytes, offset)?;
            }
            Some(false)
        }
        13 | 14 => {
            let count = count(bytes, offset)?;
            advance(bytes, offset, count.checked_mul(4)?).map(|_| false)
        }
        15 => {
            let count = count(bytes, offset)?;
            advance(bytes, offset, count).map(|_| false)
        }
        17 => {
            let count = count(bytes, offset)?;
            let mut changed = false;
            for _ in 0..count {
                changed |= structure(bytes, offset, format, cx)?;
            }
            Some(changed)
        }
        _ => None,
    }
}

fn structure(bytes: &mut [u8], offset: &mut usize, format: u16, cx: &Cx) -> Option<bool> {
    let members = count(bytes, offset)?;
    let mut changed = false;
    for _ in 0..members {
        changed |= property(bytes, offset, format, cx)?;
    }
    Some(changed)
}

fn object(bytes: &mut [u8], offset: &mut usize, format: u16, cx: &Cx) -> Option<bool> {
    bytes.get(*offset..(*offset).checked_add(8)?)?;
    let at = if format == 2 { *offset + 4 } else { *offset };
    let raw = u32::from_le_bytes(bytes[at..at + 4].try_into().ok()?);
    let changed = !cx.valid(raw) && rewrite_formid_at(bytes, at, &cx.encoded);
    advance(bytes, offset, 8)?;
    Some(changed)
}

fn skip_string(bytes: &[u8], offset: &mut usize) -> Option<()> {
    let len = u16_at(bytes, *offset)? as usize;
    advance(bytes, offset, 2)?;
    advance(bytes, offset, len)
}

fn count(bytes: &[u8], offset: &mut usize) -> Option<usize> {
    let value = i32::from_le_bytes(bytes.get(*offset..(*offset).checked_add(4)?)?.try_into().ok()?);
    advance(bytes, offset, 4)?;
    usize::try_from(value).ok()
}

fn advance(bytes: &[u8], offset: &mut usize, len: usize) -> Option<()> {
    let end = (*offset).checked_add(len)?;
    bytes.get(*offset..end)?;
    *offset = end;
    Some(())
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?))
}
