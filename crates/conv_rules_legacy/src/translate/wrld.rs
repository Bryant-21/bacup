//! FNV/FO3 `WRLD.DATA` flags mapped by meaning (bits 0-1 shared, legacy `No LOD Water` bit 4 → FO4 bit 3, the rest dropped), a
//! zero `DATA` when missing, `INAM` dropped; `CNAM`/`NAM2`/`NAM3`/`ZNAM` are evidence only.

use conv_translate::driver::Cand;
use conv_translate::world::World;

use super::fields::{edit, Entry, V};
use super::serial::{Diag, Normalized};
use super::Family;

const LEGACY_SMALL_WORLD: u8 = 1 << 0;
const LEGACY_CANT_FAST_TRAVEL: u8 = 1 << 1;
const LEGACY_NO_LOD_WATER: u8 = 1 << 4;
const FO4_NO_LOD_WATER: u8 = 1 << 3;
const SHARED_FLAGS: u8 = LEGACY_SMALL_WORLD | LEGACY_CANT_FAST_TRAVEL;
const LEGACY_PRESERVED_FLAGS: u8 = SHARED_FLAGS | LEGACY_NO_LOD_WATER;

const REFERENCE_SIGS: [[u8; 4]; 4] = [*b"CNAM", *b"NAM2", *b"NAM3", *b"ZNAM"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefState {
    Missing,
    PreservedValid,
    PreservedInvalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum WrldNormalizationError {
    UnsupportedDataValue { field_index: usize },
    DuplicateDataFields { first_index: usize, duplicate_index: usize },
}

pub const fn map_legacy_wrld_data_flags(source: u8) -> u8 {
    (source & SHARED_FLAGS) | if source & LEGACY_NO_LOD_WATER != 0 { FO4_NO_LOD_WATER } else { 0 }
}

/// An undecodable or repeated `DATA` drops the record.
pub fn normalize(_world: &World, c: &mut Cand, _family: Family, prefix: &str) -> Normalized {
    let result = edit(c, |entries| {
        let data: Vec<(usize, u8)> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.is(b"DATA"))
            .map(|(i, e)| data_flags(e).map(|f| (i, f)).ok_or(WrldNormalizationError::UnsupportedDataValue { field_index: i }))
            .collect::<Result<_, _>>()?;
        if let [first, duplicate, ..] = data.as_slice() {
            return Err(WrldNormalizationError::DuplicateDataFields { first_index: first.0, duplicate_index: duplicate.0 });
        }
        let changes: Vec<(usize, u8, u8, u8)> = data.iter().map(|&(i, s)| (i, s, map_legacy_wrld_data_flags(s), s & !LEGACY_PRESERVED_FLAGS)).collect();
        for &(i, _, t, _) in &changes {
            entries[i] = Entry::uint(b"DATA", u32::from(t));
        }
        let synthesized = changes.is_empty();
        if synthesized {
            let at = entries.iter().position(|e| [b"NAM0", b"NAM9", b"ZNAM", b"NNAM", b"XNAM", b"OFST"].iter().any(|s| e.is(s))).unwrap_or(entries.len());
            entries.insert(at, Entry::uint(b"DATA", 0));
        }
        let before = entries.len();
        entries.retain(|e| !e.is(b"INAM"));
        let dropped_inam = before - entries.len();
        let references: Vec<([u8; 4], RefState)> = REFERENCE_SIGS
            .iter()
            .map(|sig| {
                let found: Vec<&Entry> = entries.iter().filter(|e| e.is(sig)).collect();
                let state = match (found.is_empty(), found.iter().any(|e| valid_reference(e))) {
                    (true, _) => RefState::Missing,
                    (false, true) => RefState::PreservedValid,
                    (false, false) => RefState::PreservedInvalid,
                };
                (*sig, state)
            })
            .collect();
        Ok((changes, synthesized, dropped_inam, references))
    });
    match result {
        Ok((changes, synthesized, dropped_inam, references)) => {
            let mut out = vec![Diag::new(synthesized || dropped_inam != 0, format!("{prefix}:wrld_summary:applied=true;synthesized_data={synthesized};dropped_inam={dropped_inam}"))];
            out.extend(changes.iter().map(|&(i, s, t, d)| Diag::new(d != 0, format!("{prefix}:wrld_data:index={i};source={s:#04X};target={t:#04X};dropped={d:#04X}"))));
            out.extend(references.iter().map(|(sig, state)| Diag::new(*state == RefState::PreservedInvalid, format!("{prefix}:wrld_reference:{}:{state:?}", String::from_utf8_lossy(sig)))));
            Normalized { diagnostics: out, ..Normalized::default() }
        }
        Err(error) => Normalized { diagnostics: vec![Diag::new(true, format!("legacy_serial:WRLD:{:06X}:wrld_drop:{error:?}", c.rec.key.local))], drop: true, ..Normalized::default() },
    }
}

/// On the decoded `DATA` (an integer, or 1/4 raw bytes).
fn data_flags(e: &Entry) -> Option<u8> {
    match e.v() {
        V::Uint(v) => u8::try_from(v).ok(),
        V::Int(v) => u8::try_from(v).ok(),
        V::Bytes(b) if matches!(b.len(), 1 | 4) => Some(b[0]),
        _ => None,
    }
}

fn valid_reference(e: &Entry) -> bool {
    match e.v() {
        V::Fk(k) => k.local != 0,
        V::Bytes(b) if b.len() >= 4 => u32::from_le_bytes(b[..4].try_into().unwrap()) != 0,
        V::Uint(v) => v != 0,
        V::Int(v) => v > 0,
        _ => false,
    }
}
