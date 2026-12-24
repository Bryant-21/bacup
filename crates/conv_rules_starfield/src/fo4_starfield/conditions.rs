//! FO4→Starfield condition-function and Story Manager event tables.
//!
//! `data/fo4_starfield_condition_functions.tsv` joins the two games' SCRIPT_FUNCTION tables by name; its
//! header names the binaries. A CTDA function id is the table index (`opcode - 0x1000`). FO4-only rows
//! have no Starfield id: a CTDA that uses one must be dropped or rewritten, never passed through, because
//! Starfield reuses many of those ids for other functions.

use std::sync::OnceLock;

use conv_rules_fo76::translate::conditions::sync_condition_count;
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::SiteKind;
use conv_translate::world::{Outcome, Warning, World};

use crate::translate::conditions::form_param_offsets;
use crate::translate::util::warning;

const CONDITION_FUNCTIONS_TSV: &str = include_str!("../../data/fo4_starfield_condition_functions.tsv");
const FLAG_OR: u8 = 0x01;
const FLAG_USE_GLOBAL: u8 = 0x04;
/// FO4's run-on values 0-10 mean the same in Starfield, which only appends to the enum.
const RUN_ON_REFERENCE: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConditionFunction {
    pub fo4_id: u16,
    pub name: &'static str,
    pub starfield_id: Option<u16>,
    /// FO4-only rows: the Starfield function that now holds the same id (review aid, never a mapping).
    pub starfield_name_at_fo4_id: Option<&'static str>,
}

/// Every FO4 condition-capable function, in FO4 id order.
pub fn condition_functions() -> &'static [ConditionFunction] {
    static TABLE: OnceLock<Vec<ConditionFunction>> = OnceLock::new();
    TABLE.get_or_init(|| {
        CONDITION_FUNCTIONS_TSV
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| {
                let mut cols = line.split('\t');
                let mut col = || cols.next().filter(|c| !c.is_empty());
                let id = |c: &str| c.parse::<u16>().unwrap_or_else(|_| panic!("bad id in condition table: {line}"));
                ConditionFunction {
                    fo4_id: id(col().expect("fo4 id")),
                    name: col().expect("name"),
                    starfield_id: col().map(id),
                    starfield_name_at_fo4_id: col(),
                }
            })
            .collect()
    })
}

pub fn condition_function(fo4_id: u16) -> Option<&'static ConditionFunction> {
    condition_functions().binary_search_by_key(&fo4_id, |f| f.fo4_id).ok().map(|i| &condition_functions()[i])
}

/// The Starfield CTDA function id for an FO4 one; `None` for FO4-only or unknown functions.
pub fn starfield_condition_function(fo4_id: u16) -> Option<u16> {
    condition_function(fo4_id)?.starfield_id
}

/// Starfield renames of an FO4 function with the same meaning (`starfield_name_at_fo4_id` rows):
/// Starfield id → FO4 id. The other reused ids name different functions and have no FO4 equivalent.
const STARFIELD_RENAMES: &[(u16, u16)] = &[
    (359, 359), // GetIsCurrentLocation = GetInCurrentLocation
    (360, 360), // GetIsCurrentLocationAlias = GetInCurrentLocationAlias
    (604, 604), // IsInSameCurrentLocationAsAlias = IsInSameCurrentLocationAsRefAlias
    (699, 699), // HasMagicEffectOrSpellKeyword: FO4 HasMagicEffectKeyword (effects only)
];

/// The FO4 CTDA function id for a Starfield one (the inverse of [`starfield_condition_function`]);
/// `None` for Starfield-only functions, including those at an id FO4 uses for something else.
pub fn fo4_condition_function(starfield_id: u16) -> Option<u16> {
    static BY_STARFIELD: OnceLock<std::collections::HashMap<u16, u16>> = OnceLock::new();
    let table = BY_STARFIELD.get_or_init(|| {
        condition_functions().iter().filter_map(|f| Some((f.starfield_id?, f.fo4_id))).chain(STARFIELD_RENAMES.iter().copied()).collect()
    });
    table.get(&starfield_id).copied()
}

/// A 32-byte FO4 row with its Starfield function id and its FormIDs (global comparison, FormID parameters,
/// run-on reference) as mapper sites, or the FO4 function's name when Starfield has none.
fn raise_row(world: &World, e: &Entry) -> Result<Entry, String> {
    let (flags, function) = (e.data[0], u16::from_le_bytes([e.data[8], e.data[9]]));
    let id = starfield_condition_function(function)
        .ok_or_else(|| condition_function(function).map_or_else(|| function.to_string(), |f| f.name.to_string()))?;
    let mut out = Entry { sig: e.sig, data: e.data.clone(), kind: Kind::Fitted, sites: Vec::new() };
    out.data[8..10].copy_from_slice(&id.to_le_bytes());
    let run_on = u32::from_le_bytes(e.data[20..24].try_into().unwrap());
    let global = (flags & FLAG_USE_GLOBAL != 0).then_some(4);
    let reference = (run_on == RUN_ON_REFERENCE).then_some(24);
    for off in global.into_iter().chain(form_param_offsets(id, flags)).chain(reference) {
        if let Some(k) = world.source_key(u32::from_le_bytes(out.data[off..off + 4].try_into().unwrap())) {
            out.sites.push((off as u32, SiteKind::FormRef(k)));
        }
    }
    Ok(out)
}

/// Every raw 32-byte FO4 `CTDA` raised to Starfield ([`raise_row`]). A row whose function Starfield lacks
/// goes with its `CIS1`/`CIS2`, returned as `fo4_condition_dropped:<function>` (Starfield reuses those ids
/// for other functions); a dropped row that closed an OR group closes it at the previous kept row; `CITC`
/// re-counted. The mirror of `translate::conditions::lower_conditions`.
pub(super) fn raise_entries(world: &World, entries: &mut Vec<Entry>) -> Vec<Warning> {
    let mut warnings = Vec::new();
    let mut dropping_strings = false;
    let mut kept: Vec<Entry> = Vec::with_capacity(entries.len());
    for e in entries.drain(..) {
        match &e.sig {
            b"CTDA" if e.kind.is_bytes() && e.data.len() == 32 => match raise_row(world, &e) {
                Ok(row) => {
                    dropping_strings = false;
                    kept.push(row);
                }
                Err(name) => {
                    dropping_strings = true;
                    if e.data[0] & FLAG_OR == 0
                        && let Some(prev) = kept.iter_mut().rev().find(|k| k.is(b"CTDA")).filter(|k| k.data.len() == 32 && k.data[0] & FLAG_OR != 0)
                    {
                        prev.data[0] &= !FLAG_OR;
                    }
                    warnings.push(warning(&format!("fo4_condition_dropped:{name}")));
                }
            },
            b"CIS1" | b"CIS2" if dropping_strings => {}
            _ => {
                dropping_strings = false;
                kept.push(e);
            }
        }
    }
    sync_condition_count(&mut kept);
    *entries = kept;
    warnings
}

/// `pre`: [`raise_entries`] on the record.
pub fn raise_conditions(world: &World, c: &mut Cand) -> Outcome {
    let mut out = Outcome::KEEP;
    if c.rec.subs.iter().any(|s| s.sig == *b"CTDA") {
        edit(c, |entries| out.warnings = raise_entries(world, entries));
    }
    out
}

/// Story Manager event types: FO4 `SMEN.ENAM` / `QUST.ENAM` 4CC → Starfield 4CC and the Starfield SMEN
/// event node. All 17 FO4 events exist in Starfield.esm with the same 4CC and the same SMEN object id;
/// Starfield adds `DOCK`, `LAND` and `XPLL`, which have no FO4 source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoryEvent {
    pub fo4: [u8; 4],
    pub starfield: [u8; 4],
    /// `Starfield.esm` object id of the SMEN node for this event (same id as in Fallout4.esm).
    pub starfield_smen: u32,
}

const fn ev(code: &[u8; 4], smen: u32) -> StoryEvent {
    StoryEvent { fo4: *code, starfield: *code, starfield_smen: smen }
}

pub const STORY_EVENTS: &[StoryEvent] = &[
    ev(b"ADCR", 0x245FD3),
    ev(b"ADIA", 0x021E65),
    ev(b"AHEL", 0x175B78),
    ev(b"AIPL", 0x0792FE),
    ev(b"AOBJ", 0x043F0D),
    ev(b"ASSU", 0x245FCF),
    ev(b"CLOC", 0x0238DB),
    ev(b"HACK", 0x1244D0),
    ev(b"IRON", 0x1256F0),
    ev(b"KILL", 0x034A37),
    ev(b"LCLD", 0x05FD8C),
    ev(b"LEVL", 0x16556F),
    ev(b"LOCK", 0x0A51B5),
    ev(b"OAAT", 0x038602),
    ev(b"REMP", 0x07956B),
    ev(b"SCPT", 0x029152),
    ev(b"TMEE", 0x02A68B),
];

pub const STARFIELD_ONLY_STORY_EVENTS: &[[u8; 4]] = &[*b"DOCK", *b"LAND", *b"XPLL"];

pub fn starfield_story_event(fo4: [u8; 4]) -> Option<&'static StoryEvent> {
    STORY_EVENTS.iter().find(|e| e.fo4 == fo4)
}

/// The FO4 story event for a Starfield `SMEN.ENAM` / `QUST.ENAM` 4CC; `None` for `DOCK`, `LAND`, `XPLL`.
pub fn fo4_story_event(starfield: [u8; 4]) -> Option<&'static StoryEvent> {
    STORY_EVENTS.iter().find(|e| e.starfield == starfield)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn condition_table_is_sorted_complete_and_unique() {
        let table = condition_functions();
        assert_eq!(table.len(), 479);
        assert!(table.windows(2).all(|w| w[0].fo4_id < w[1].fo4_id));
        assert_eq!(table.iter().filter(|f| f.starfield_id.is_none()).count(), 21);
        let mut sf: Vec<u16> = table.iter().filter_map(|f| f.starfield_id).collect();
        sf.sort_unstable();
        sf.dedup();
        assert_eq!(sf.len(), 458, "two FO4 functions must not map to one Starfield id");
    }

    #[test]
    fn condition_function_ids_map_both_ways_by_name() {
        assert_eq!(starfield_condition_function(59), Some(59)); // GetStageDone
        assert_eq!(starfield_condition_function(74), Some(74)); // GetGlobalValue
        assert_eq!(starfield_condition_function(77), Some(77)); // GetRandomPercent
        assert_eq!(condition_function(72).map(|f| f.name), Some("GetIsID"));
        {
            let menu = condition_function(36).expect("MenuMode");
            assert_eq!((menu.name, menu.starfield_id, menu.starfield_name_at_fo4_id), ("MenuMode", None, Some("MenuPaused")));
            assert_eq!(starfield_condition_function(817), None); // IsInRobotWorkbench; 817 is IsDockedWith in Starfield
            assert_eq!(starfield_condition_function(2), None); // AddItem is not a condition function
        }
        {
            assert_eq!(fo4_condition_function(72), Some(72)); // GetIsID
            assert_eq!(fo4_condition_function(36), None); // MenuPaused, MenuMode in FO4
            assert_eq!(fo4_condition_function(817), None); // IsDockedWith, IsInRobotWorkbench in FO4
            assert_eq!(fo4_condition_function(699), Some(699)); // HasMagicEffectOrSpellKeyword
            assert_eq!(fo4_condition_function(820), None);
        }
    }

    #[test]
    fn story_events_map_one_to_one() {
        assert_eq!(STORY_EVENTS.len(), 17);
        assert_eq!(starfield_story_event(*b"CLOC").map(|e| e.starfield_smen), Some(0x0238DB));
        assert!(starfield_story_event(*b"DOCK").is_none());
        assert!(STARFIELD_ONLY_STORY_EVENTS.iter().all(|c| starfield_story_event(*c).is_none()));
        assert_eq!(fo4_story_event(*b"KILL").map(|e| e.fo4), Some(*b"KILL"));
        assert!(STARFIELD_ONLY_STORY_EVENTS.iter().all(|c| fo4_story_event(*c).is_none()));
    }

    fn ctda(flags: u8, function: u16, p1: u32, run_on: u32, reference: u32) -> Entry {
        let mut b = vec![0u8; 32];
        b[0] = flags;
        b[8..10].copy_from_slice(&function.to_le_bytes());
        b[12..16].copy_from_slice(&p1.to_le_bytes());
        b[20..24].copy_from_slice(&run_on.to_le_bytes());
        b[24..28].copy_from_slice(&reference.to_le_bytes());
        Entry::bytes(b"CTDA", &b)
    }

    fn sites(e: &Entry) -> Vec<(u32, u32)> {
        e.sites.iter().map(|(o, s)| (*o, if let SiteKind::FormRef(k) = s { k.local } else { 0 })).collect()
    }

    /// FO4 MUST rows: GetStageDone(quest) on a reference, OR'd into MenuMode (FO4 only; Starfield's 36 is
    /// MenuPaused) with its string, then GetRandomPercent compared against a global.
    #[test]
    fn condition_rows_type_their_formids_and_alias_parameters_are_not_formids() {
        use conv_rules_fo76::translate::fields::take;
        let w = super::super::tests::world();
        let mut global_row = ctda(FLAG_USE_GLOBAL, 77, 0, 0, 0);
        global_row.data[4..8].copy_from_slice(&0x0000_1000u32.to_le_bytes());
        let mut c = crate::translate::records::tests::cand(
            b"MUST",
            vec![Entry::uint(b"CITC", 3), ctda(FLAG_OR, 59, 0x2FAE, 2, 0x1234), ctda(0, 36, 0, 0, 0), Entry::str(b"CIS1", "x"), global_row],
        );
        let o = raise_conditions(&w, &mut c);
        assert_eq!(o.warnings.iter().map(|w| w.kind).collect::<Vec<_>>(), ["fo4_condition_dropped:MenuMode"]);
        let e = take(&mut c);
        assert_eq!(e.iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"CITC", *b"CTDA", *b"CTDA"]);
        assert_eq!(e[0].u32(), Some(2));
        assert_eq!((e[1].kind, e[1].data[0] & FLAG_OR), (Kind::Fitted, 0), "the dropped row closed the OR group");
        assert_eq!(sites(&e[1]), [(12, 0x2FAE), (24, 0x1234)], "quest parameter and run-on reference");
        assert_eq!(sites(&e[2]), [(4, 0x1000)], "the global comparison");
        {
            use conv_rules_fo76::translate::fields::take;
            let w = super::super::tests::world();
            let mut c = crate::translate::records::tests::cand(b"MUST", vec![ctda(0, 72, 0x2FAE, 0, 0), ctda(0x02, 1, 3, 0, 0)]);
            raise_conditions(&w, &mut c);
            let e = take(&mut c);
            assert_eq!((sites(&e[0]), sites(&e[1])), (vec![(12, 0x2FAE)], vec![]));
        }
    }
}
