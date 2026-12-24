//! Starfield `PERK` → FO4.
//!
//! Starfield keeps every rank in one record: a perk header (`DATA` = category, skill group, crew
//! requirement, flags), then per rank `PRRK`, rank conditions, its `PRKE`…`PRKF` entries (already
//! tagged with the rank), "attached components" (`ATCP`…`ATAF`, rank challenges), a rank `DESC`,
//! `PRUC` and `PRRF`. FO4 reads the Skyrim-era layout: perk conditions, a 5-byte `DATA` (trait, level,
//! rank count, playable, hidden) and the entries with their rank byte. So the header and the first
//! rank's conditions become the FO4 perk, every rank's entries stay, and the rest drops.
//!
//! Entry points: the Starfield CreationKit's entry-point table (254 rows) keeps FO4's 158 rows at the
//! same index, renaming Action Points to Oxygen, except two rows reused for other effects; rows 158+
//! are Starfield's own. Function 16 and `EPFT` 9 are past FO4's tables.

use conv_core::fo4;
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, Warning, World};

/// Starfield entry points whose FO4 row (same index) is another effect.
pub const REUSED_ENTRY_POINTS: [(u8, &str, &str); 2] =
    [(136, "Mod Oxygen Use", "Apply Bloody Mess Spell"), (155, "Mod Jumping Oxygen", "VATS Apply Paralyzing Palm Spell")];
const ENTRY_POINT_EFFECT: u8 = 2;

const FLAG_TRAIT: u8 = 1;
const FLAG_PLAYABLE: u8 = 2;
const FLAG_HIDDEN: u8 = 4;

/// Why FO4 cannot run this entry-point effect, or `None`.
fn unsupported_entry(effect: &[Entry]) -> Option<String> {
    if effect.first().and_then(|e| e.data.first()) != Some(&ENTRY_POINT_EFFECT) {
        return None;
    }
    let data = &effect.iter().find(|e| e.is(b"DATA"))?.data;
    let (entry_point, function) = (*data.first()?, data.get(1).copied().unwrap_or(0));
    if let Some((_, sf, fo4)) = REUSED_ENTRY_POINTS.iter().find(|(id, ..)| *id == entry_point) {
        return Some(format!("entry point {entry_point} ({sf}) is FO4's {fo4}"));
    }
    let epft = effect.iter().find(|e| e.is(b"EPFT")).and_then(|e| e.data.first().copied()).unwrap_or(0);
    fo4::perk_entry_point_unsupported(entry_point, function, epft)
}

pub fn normalize_perk(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"PERK" || !c.rec.subs.iter().any(|s| s.sig == *b"PRRK") {
        return Outcome::KEEP;
    }
    let warnings = edit(c, |entries| {
        let mut warnings = Vec::new();
        let mut header: Vec<Entry> = Vec::new();
        let mut conditions: Vec<Entry> = Vec::new();
        let mut effects: Vec<Entry> = Vec::new();
        let mut effect: Vec<Entry> = Vec::new();
        let (mut ranks, mut in_component, mut later_rank_conditions) = (0u8, false, 0);
        for e in entries.drain(..) {
            if in_component {
                in_component = !e.is(b"ATAF");
                continue;
            }
            if !effect.is_empty() {
                let closes = e.is(b"PRKF");
                effect.push(e);
                if closes {
                    match unsupported_entry(&effect) {
                        Some(reason) => warnings.push(Warning::new("starfield_perk_entry_dropped", reason)),
                        None => effects.append(&mut effect),
                    }
                    effect.clear();
                }
                continue;
            }
            match &e.sig {
                b"PRRK" => ranks = ranks.saturating_add(1),
                b"PRKE" => effect.push(e),
                b"ATCP" => in_component = true,
                b"CTDA" | b"CIS1" | b"CIS2" if ranks == 1 => conditions.push(e),
                b"CTDA" if ranks > 1 => later_rank_conditions += 1,
                _ if ranks == 0 && matches!(&e.sig, b"EDID" | b"VMAD" | b"FULL" | b"DESC" | b"DATA") => header.push(e),
                _ => {}
            }
        }
        if later_rank_conditions > 0 {
            warnings.push(Warning::new("starfield_perk_rank_conditions_dropped", later_rank_conditions.to_string()));
        }
        for e in header {
            if e.is(b"DATA") {
                entries.extend(conditions.drain(..));
                let flags = e.data.get(3).copied().unwrap_or(0);
                let bit = |f: u8| u8::from(flags & f != 0);
                // Hidden from FO4's perk chart, which files every playable, non-hidden perk by its actor value condition
                // and draws nothing when a converted one lands on a row FO4 has no perks for.
                entries.push(Entry::bytes(b"DATA", &[bit(FLAG_TRAIT), 0, ranks, bit(FLAG_PLAYABLE), bit(FLAG_HIDDEN | FLAG_PLAYABLE | FLAG_TRAIT)]));
            } else {
                entries.push(e);
            }
        }
        entries.append(&mut effects);
        warnings
    });
    Outcome { warnings, ..Outcome::KEEP }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;

    fn b(sig: &[u8; 4], d: &[u8]) -> Entry {
        Entry::bytes(sig, d)
    }

    fn effect(rank: u8, entry_point: u8, function: u8) -> Vec<Entry> {
        vec![b(b"PRKE", &[2, rank, 0]), b(b"DATA", &[entry_point, function, 1]), b(b"PRKC", &[0]), b(b"CTDA", &[0; 32]), b(b"EPFT", &[1]), b(b"EPFB", &[0, 0]), b(b"EPFD", &[0; 4]), b(b"PRKF", &[])]
    }

    #[test]
    fn ranks_fold_into_one_fo4_perk() {
        let w = crate::translate::tests::world();
        let mut entries = vec![Entry::str(b"EDID", "Gunslinger"), b(b"FULL", &[1, 0, 0, 0]), b(b"DESC", &[2, 0, 0, 0]), b(b"DATA", &[1, 1, 0, FLAG_PLAYABLE]), Entry::str(b"GNAM", "icon")];
        entries.extend([b(b"PRRK", &[]), b(b"CTDA", &[1; 32])]);
        entries.extend(effect(0, 36, 3));
        entries.extend([b(b"ATCP", &[1, 0, 0, 0]), b(b"CTDA", &[3; 32]), b(b"ATAF", &[]), b(b"DESC", &[3, 0, 0, 0]), b(b"PRUC", &[0; 4]), b(b"PRRF", &[])]);
        entries.extend([b(b"PRRK", &[]), b(b"CTDA", &[2; 32])]);
        entries.extend(effect(1, 36, 3));
        entries.extend(effect(1, 200, 3));
        entries.extend(effect(1, 136, 3));
        entries.extend([b(b"DESC", &[4, 0, 0, 0]), b(b"PRUC", &[0; 4]), b(b"PRRF", &[])]);
        let mut c = cand(b"PERK", entries);
        let out = normalize_perk(&w, &mut c);
        let sigs: Vec<String> = c.rec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect();
        let fx = ["PRKE", "DATA", "PRKC", "CTDA", "EPFT", "EPFB", "EPFD", "PRKF"];
        let want: Vec<&str> = ["EDID", "FULL", "DESC", "CTDA", "DATA"].into_iter().chain(fx).chain(fx).collect();
        assert_eq!(sigs, want);
        assert_eq!(c.rec.subs[3].data, [1; 32], "the first rank's condition is the perk's");
        assert_eq!(c.rec.subs[4].data, [0, 0, 2, 1, 1], "trait, level, ranks, playable, hidden from the FO4 chart");
        assert_eq!(c.rec.subs[13].data[1], 1, "the second rank's entry keeps its rank");
        let kinds: Vec<&str> = out.warnings.iter().map(|w| w.kind).collect();
        assert_eq!(kinds, ["starfield_perk_entry_dropped", "starfield_perk_entry_dropped", "starfield_perk_rank_conditions_dropped"]);
    }
}
