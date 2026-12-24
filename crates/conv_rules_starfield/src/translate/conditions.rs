//! Starfield `CTDA` rows → FO4: shared functions keep their id (inverse of
//! `fo4_starfield::conditions::starfield_condition_function`), a few Starfield-only functions become their
//! FO4 equivalent, the other Starfield-only functions ride FO4's `MovementIdleMatches` for B21_ToTheStars to
//! evaluate ([`CARRIER_FUNCTION`]), and the rest is dropped with a counted warning (FO4 indexes its function
//! table unchecked, and Starfield reuses FO4 ids for other functions). The FormIDs inside a row (global
//! comparison, FormID parameters, run-on reference) become sites so the mapper remaps them.

use std::sync::OnceLock;

use conv_rules_fo76::translate::conditions::sync_condition_count;
use conv_rules_fo76::translate::fields::{edit, key, Entry, FO4_MASTER};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::SiteKind;
use conv_translate::world::{Outcome, World};
use rustc_hash::FxHashMap;

use super::util::{warning, STARFIELD_METERS_TO_FO4_UNITS};
use crate::fo4_starfield::conditions::fo4_condition_function;

const STARFIELD_CONDITION_FUNCTIONS_TSV: &str = include_str!("../../data/starfield_condition_functions.tsv");

/// Starfield-only functions with an FO4 equivalent at another id (the same-id renames are
/// `fo4_condition_function`'s).
const STARFIELD_ONLY_TO_FO4: &[(u16, u16)] = &[
    (851, 359), // GetIsCurrentLocationExact → GetInCurrentLocation
    (852, 565), // GetIsEditorLocationExact → GetIsEditorLocation
    (856, 360), // GetIsCurrentLocationAliasExact → GetInCurrentLocationAlias
    (406, 707), // GetStrongestEnemyHasKeyword → GetCombatTargetHasKeyword, as for FO76: picks combat music tracks
];

/// Starfield's IsTrueForConditionForm (FO76's is 875): its rows are inlined from the `CNDF` first.
pub const IS_TRUE_FOR_CONDITION_FORM: u16 = 837;
const FLAG_OR: u8 = 0x01;
/// FO4 `MovementIdleMatches` (two `ptInteger` parameters the loader keeps raw, rare in conditions): a
/// Starfield-only function without an FO4 equivalent keeps its row on this function with parameter 2 =
/// [`CARRIER_TAG`] | Starfield function id << 16 | the low 16 bits of the Starfield parameter 2; parameter 1,
/// the comparison, run-on, reference and parameter 3 stay the Starfield row's. B21_ToTheStars hooks the
/// function's eval and runs the Starfield function for tagged rows (`StarfieldConditions.json`).
pub const CARRIER_FUNCTION: u16 = 744;
pub const CARRIER_TAG: u32 = 0xB000_0000;
const CARRIER_TAG_MASK: u32 = 0xF000_0000;
const FLAG_USE_ALIASES: u8 = 0x02;
const FLAG_USE_GLOBAL: u8 = 0x04;
const FLAG_USE_PACKDATA: u8 = 0x08;
const RUN_ON_REFERENCE: u32 = 2;
/// FO4's run-on enum ends at My Killer (10); Starfield adds packins, ships and Player (15).
const FO4_MAX_RUN_ON: u32 = 10;
const STARFIELD_RUN_ON_PLAYER: u32 = 15;
const STARFIELD_RUN_ON_PLAYER_SHIP: u32 = 14;
/// FO4's GetInCurrentLocation, GetInCurrentLocationAlias and GetInCurrentLocationFormList.
const LOCATION_FUNCTIONS: [u16; 3] = [359, 360, 444];
const FO4_PLAYER_REF: u32 = 0x14;
/// Ship and station base forms: no FO4 record type, so no row can name one in the output.
const GENERIC_BASE_FORM: &[u8; 4] = b"GBFM";

/// Shared functions that compare a length: metres in Starfield, game units in FO4.
const LENGTH_FUNCTIONS: &[u16] = &[
    1,   // GetDistance
    6,   // GetPos
    10,  // GetStartingPos
    380, // GetCommandDistance
    381, // GetCommandLocationDistance
    680, // GetActivationHeight
    720, // GetTargetHeight
    782, // GetMyDialogueTargetDistance
];
/// Its length is parameter 2, a float.
const GET_WITHIN_DISTANCE: u16 = 639;

const NON_FORM_PARAMS: &[&str] = &[
    "ptNone", "ptBiomeMask", "ptLimbCategory", "ptReactionType", "ptFloat", "ptInteger", "ptString", "ptAlias", "ptEvent",
    "ptPackdata", "ptQuestStage", "ptAlignment", "ptAxis", "ptCastingSource", "ptCrimeType", "ptCriticalStage",
    "ptDamageCauseType", "ptFormType", "ptMiscStat", "ptPerkCategory", "ptPerkSkillGroup", "ptPerkSkillGroupComparison",
    "ptPronoun", "ptSex", "ptWardState", "ptFurnitureEntry",
];
/// Reference parameters that hold an alias id / package-data index under the row's alias / packdata flags.
const ALIASABLE_PARAMS: &[&str] = &["ptActor", "ptReference", "ptLocation"];

struct Function {
    name: &'static str,
    params: [&'static str; 2],
}

fn functions() -> &'static FxHashMap<u16, Function> {
    static TABLE: OnceLock<FxHashMap<u16, Function>> = OnceLock::new();
    TABLE.get_or_init(|| {
        STARFIELD_CONDITION_FUNCTIONS_TSV
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| {
                let mut cols = line.split('\t');
                let id = cols.next().and_then(|c| c.parse().ok()).unwrap_or_else(|| panic!("bad id in Starfield condition table: {line}"));
                let name = cols.next().unwrap_or("");
                (id, Function { name, params: [cols.next().unwrap_or(""), cols.next().unwrap_or("")] })
            })
            .collect()
    })
}

pub fn fo4_function(id: u16) -> Option<u16> {
    fo4_condition_function(id).or_else(|| STARFIELD_ONLY_TO_FO4.iter().find(|(s, _)| *s == id).map(|(_, f)| *f))
}

fn is_form_param(ty: &str, flags: u8) -> bool {
    !ty.is_empty() && !NON_FORM_PARAMS.contains(&ty) && !(flags & (FLAG_USE_ALIASES | FLAG_USE_PACKDATA) != 0 && ALIASABLE_PARAMS.contains(&ty))
}

/// The byte offsets (12, 16) of the FormID parameters of a row of Starfield function `id` with `flags`.
pub(crate) fn form_param_offsets(id: u16, flags: u8) -> impl Iterator<Item = usize> {
    let params = functions().get(&id).map_or(["", ""], |f| f.params);
    [(12, params[0]), (16, params[1])].into_iter().filter(move |&(_, ty)| is_form_param(ty, flags)).map(|(off, _)| off)
}

/// FO4 has no ships: where the ship is, the player is. Dropping such a row would start a city's quest anywhere.
fn asks_player(function: u16, run_on: u32) -> bool {
    run_on == STARFIELD_RUN_ON_PLAYER || run_on == STARFIELD_RUN_ON_PLAYER_SHIP && fo4_function(function).is_some_and(|f| LOCATION_FUNCTIONS.contains(&f))
}

/// Why a 32-byte Starfield row has no FO4 equivalent (the function name or `run_on_N`), `None` when it has
/// one. Also the condition-form inliner's refusal test: a form with such a row stays one
/// IsTrueForConditionForm row (dropped here).
pub fn no_fo4_row(d: &[u8]) -> Option<String> {
    let function = u16::from_le_bytes([d[8], d[9]]);
    let run_on = u32::from_le_bytes(d[20..24].try_into().unwrap());
    if fo4_function(function).is_none() && carrier_parameter_2(d).is_none() {
        return Some(functions().get(&function).map_or_else(|| function.to_string(), |f| f.name.to_string()));
    }
    (run_on > FO4_MAX_RUN_ON && !asks_player(function, run_on)).then(|| format!("run_on_{run_on}"))
}

/// FormIDs below this are engine-reserved (hard-coded forms, actor-value slots).
const FIRST_PLUGIN_OBJECT_ID: u32 = 0x800;

/// A Starfield engine form with no record, no FO4 counterpart (`seed::SHARED_ENGINE_ACTOR_VALUES` lists the
/// shared ones) and no output AVIF (`seed::STARFIELD_ENGINE_ACTOR_VALUES` maps ENV_Damage_Soak, ProduceUses,
/// Legendary Rank, ... to theirs, so their rows convert).
fn starfield_only_engine_form(world: &World, raw: u32) -> bool {
    raw != 0
        && raw < FIRST_PLUGIN_OBJECT_ID
        && world.source.read(raw).is_none()
        && world.source_key(raw).is_some_and(|k| world.names.get(&world.source.name) == Some(k.plugin) && !world.mapper.contains_key(&k))
}

/// The source plugin's own `CNDF`s in FormID order: a form's position is its index in `ConditionForms.json`
/// and in the parameter 2 of the IsTrueForConditionForm rows that ride [`CARRIER_FUNCTION`].
#[derive(Debug, Default, Clone)]
pub struct ConditionFormIndex {
    own_master: u32,
    order: Vec<u32>,
    index: FxHashMap<u32, u16>,
}

impl ConditionFormIndex {
    /// `raw_ids`: the source's `CNDF` FormIDs; `masters`: its master count (its own records' load-order byte).
    pub fn new(masters: usize, raw_ids: impl IntoIterator<Item = u32>) -> Self {
        let own_master = masters as u32;
        let mut order: Vec<u32> = raw_ids.into_iter().filter(|raw| raw >> 24 == own_master).collect();
        order.sort_unstable();
        order.dedup();
        order.truncate(usize::from(u16::MAX) + 1);
        let index = order.iter().enumerate().map(|(i, raw)| (*raw, i as u16)).collect();
        Self { own_master, order, index }
    }

    pub fn from_world(world: &World) -> Self {
        Self::new(world.source.masters.len(), world.source.form_ids(b"CNDF").iter().copied())
    }

    pub fn get(&self, raw: u32) -> Option<u16> {
        (raw >> 24 == self.own_master).then(|| self.index.get(&raw).copied()).flatten()
    }

    pub fn forms(&self) -> &[u32] {
        &self.order
    }
}

/// A FormID a lowered row holds, by byte offset: a source FormID the mapper remaps, or an FO4 master form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowForm {
    Source(u32),
    Fo4(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoweredRow {
    pub data: Vec<u8>,
    pub forms: Vec<(usize, RowForm)>,
}

pub struct RowSource<'a> {
    pub masters: usize,
    pub engine_only: &'a dyn Fn(u32) -> bool,
    pub condition_forms: &'a ConditionFormIndex,
}

/// The [`CARRIER_FUNCTION`] parameter 2 for a Starfield-only row: `None` for IsTrueForConditionForm (its
/// carrier parameter is the form's catalog index, [`lower_row_bytes`]), a function missing from the table, or
/// a parameter 2 that is a FormID or does not fit 16 bits.
pub fn carrier_parameter_2(d: &[u8]) -> Option<u32> {
    let (flags, function) = (d[0], u16::from_le_bytes([d[8], d[9]]));
    let f = functions().get(&function).filter(|_| function != IS_TRUE_FOR_CONDITION_FORM && u32::from(function) < 0x1000)?;
    let p2 = u32::from_le_bytes(d[16..20].try_into().unwrap());
    let fits = !is_form_param(f.params[1], flags) && (p2 <= 0xFFFF || (-0x8000..0).contains(&(p2 as i32)));
    fits.then(|| CARRIER_TAG | u32::from(function) << 16 | (p2 & 0xFFFF))
}

/// Every Starfield function a row can ride [`CARRIER_FUNCTION`] with, by id: (id, name, parameter types).
/// IsTrueForConditionForm has none: its parameter 1 is 0 and parameter 2 holds the form's catalog index.
pub fn carried_functions() -> Vec<(u16, &'static str, [&'static str; 2])> {
    let mut out: Vec<_> = functions()
        .iter()
        .filter(|(id, _)| fo4_function(**id).is_none() && **id < 0x1000)
        .map(|(id, f)| (*id, f.name, if *id == IS_TRUE_FOR_CONDITION_FORM { ["", ""] } else { f.params }))
        .collect();
    out.sort_by_key(|(id, ..)| *id);
    out
}

pub fn is_carrier_tag(p2: u32) -> bool {
    p2 & CARRIER_TAG_MASK == CARRIER_TAG
}

/// A 32-byte Starfield row as FO4 bytes, or the reason it has none. An IsTrueForConditionForm row of one
/// of the source's own forms rides [`CARRIER_FUNCTION`] with parameter 1 = 0 and parameter 2 = [`CARRIER_TAG`]
/// | 837 << 16 | the form's [`ConditionFormIndex`] index.
pub fn lower_row_bytes(d: &[u8], source: &RowSource) -> Result<LoweredRow, String> {
    let (flags, function) = (d[0], u16::from_le_bytes([d[8], d[9]]));
    let run_on = u32::from_le_bytes(d[20..24].try_into().unwrap());
    let u32_at = |off: usize| u32::from_le_bytes(d[off..off + 4].try_into().unwrap());
    let form_index = (function == IS_TRUE_FOR_CONDITION_FORM).then(|| source.condition_forms.get(u32_at(12))).flatten();
    match form_index {
        None => {
            if let Some(why) = no_fo4_row(d) {
                return Err(why);
            }
        }
        Some(_) if run_on > FO4_MAX_RUN_ON && run_on != STARFIELD_RUN_ON_PLAYER => return Err(format!("run_on_{run_on}")),
        Some(_) => {}
    }
    let table = functions().get(&function);
    let carried = fo4_function(function).is_none();
    let fo4 = fo4_function(function).unwrap_or(CARRIER_FUNCTION);
    let mut out = LoweredRow { data: d.to_vec(), forms: Vec::new() };
    out.data[8..10].copy_from_slice(&fo4.to_le_bytes());
    if let Some(index) = form_index {
        out.data[12..16].copy_from_slice(&0u32.to_le_bytes());
        out.data[16..20].copy_from_slice(&(CARRIER_TAG | u32::from(function) << 16 | u32::from(index)).to_le_bytes());
    } else if carried {
        let p2 = carrier_parameter_2(d).expect("no_fo4_row checked the carrier");
        out.data[16..20].copy_from_slice(&p2.to_le_bytes());
    }
    let length = match function {
        GET_WITHIN_DISTANCE => Some(16),
        _ => (LENGTH_FUNCTIONS.contains(&function) && flags & FLAG_USE_GLOBAL == 0).then_some(4),
    };
    if let Some(raw) = length.and_then(|off| out.data[off..].first_chunk_mut::<4>()) {
        *raw = (f32::from_le_bytes(*raw) * STARFIELD_METERS_TO_FO4_UNITS).to_le_bytes();
    }
    let mut offsets: Vec<usize> = Vec::new();
    if flags & FLAG_USE_GLOBAL != 0 {
        offsets.push(4);
    }
    if let Some(f) = table.filter(|_| form_index.is_none()) {
        offsets.extend([(12, f.params[0]), (16, f.params[1])].into_iter().filter(|&(off, ty)| is_form_param(ty, flags) && !(carried && off == 16)).map(|(off, _)| off));
    }
    if offsets.iter().any(|&off| (source.engine_only)(u32_at(off))) {
        return Err("starfield_only_engine_form".into());
    }
    if asks_player(function, run_on) {
        out.data[20..24].copy_from_slice(&RUN_ON_REFERENCE.to_le_bytes());
        out.data[24..28].copy_from_slice(&FO4_PLAYER_REF.to_le_bytes());
    } else if run_on == RUN_ON_REFERENCE {
        offsets.push(24);
    }
    // A load-order index past the source's own is already a target FormID (the Story Manager stage's
    // `B21_SMEvent_*` keyword gate).
    out.forms = offsets.into_iter().map(|off| (off, u32_at(off))).filter(|(_, raw)| (raw >> 24) as usize <= source.masters).map(|(off, raw)| (off, RowForm::Source(raw))).collect();
    if asks_player(function, run_on) {
        out.forms.push((24, RowForm::Fo4(FO4_PLAYER_REF)));
    }
    Ok(out)
}

/// [`lower_row_bytes`] as an FO4 entry whose FormIDs are mapper sites.
fn lower_row(world: &World, forms: &ConditionFormIndex, e: &Entry) -> Result<Entry, String> {
    let engine_only = |raw| starfield_only_engine_form(world, raw);
    let row = lower_row_bytes(&e.data, &RowSource { masters: world.source.masters.len(), engine_only: &engine_only, condition_forms: forms })?;
    let mut out = Entry { sig: e.sig, data: row.data, kind: Kind::Fitted, sites: Vec::new() };
    for (off, form) in row.forms {
        let k = match form {
            RowForm::Source(raw) => {
                let Some(k) = world.source_key(raw) else { continue };
                // Null, not dropped: FO4 evaluates `GetIsID(None)` false, so `== 1` stays false and `== 0` true,
                // exactly what the row means for a subject that can never be a ship.
                if matches!(off, 12 | 16) && world.sig_of(k) == Some(*GENERIC_BASE_FORM) {
                    out.data[off..off + 4].fill(0);
                    continue;
                }
                out.data[off..off + 4].copy_from_slice(&k.local.to_le_bytes());
                k
            }
            RowForm::Fo4(local) => key(world, FO4_MASTER, local),
        };
        out.sites.push((off as u32, SiteKind::FormRef(k)));
    }
    Ok(out)
}

/// Every raw 32-byte `CTDA` lowered ([`lower_row`]); a row without an FO4 equivalent goes with its
/// `CIS1`/`CIS2`, counted as `starfield_condition_dropped:<function>`; `CITC` re-counted.
pub fn lower_conditions(world: &World, forms: &ConditionFormIndex, c: &mut Cand) -> Outcome {
    let mut out = Outcome::KEEP;
    if !c.rec.subs.iter().any(|s| s.sig == *b"CTDA") {
        return out;
    }
    edit(c, |entries| {
        let mut dropping_strings = false;
        let mut kept = Vec::with_capacity(entries.len());
        for e in entries.drain(..) {
            match &e.sig {
                b"CTDA" if e.kind.is_bytes() && e.data.len() == 32 => match lower_row(world, forms, &e) {
                    Ok(row) => {
                        dropping_strings = false;
                        if row.data[12..16] == [0; 4] && e.data[12..16] != [0; 4] && u16::from_le_bytes([row.data[8], row.data[9]]) != CARRIER_FUNCTION {
                            out.warnings.push(warning("starfield_condition_ship_parameter_cleared"));
                        }
                        if u16::from_le_bytes([row.data[8], row.data[9]]) == CARRIER_FUNCTION && is_carrier_tag(u32::from_le_bytes(row.data[16..20].try_into().unwrap())) {
                            let function = u16::from_le_bytes([e.data[8], e.data[9]]);
                            let name = functions().get(&function).map_or(function.to_string(), |f| f.name.to_string());
                            out.warnings.push(warning(&format!("starfield_condition_carried:{name}")));
                        }
                        kept.push(row);
                    }
                    Err(why) => {
                        dropping_strings = true;
                        // A dropped group-closing row (no OR) closes its OR group at the previous kept row.
                        if e.data[0] & FLAG_OR == 0
                            && let Some(prev) = kept.iter_mut().rev().find(|k: &&mut Entry| k.is(b"CTDA")).filter(|k| k.data.len() == 32 && k.data[0] & FLAG_OR != 0)
                        {
                            prev.data[0] &= !FLAG_OR;
                        }
                        out.warnings.push(warning(&format!("starfield_condition_dropped:{why}")));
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
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;
    use conv_rules_fo76::translate::fields::take;

    fn ctda(flags: u8, function: u16, p1: u32, run_on: u32, reference: u32) -> Entry {
        let mut b = vec![0u8; 32];
        b[0] = flags;
        b[8..10].copy_from_slice(&function.to_le_bytes());
        b[12..16].copy_from_slice(&p1.to_le_bytes());
        b[20..24].copy_from_slice(&run_on.to_le_bytes());
        b[24..28].copy_from_slice(&reference.to_le_bytes());
        Entry::bytes(b"CTDA", &b)
    }

    #[test]
    fn condition_rows_keep_ids_type_formids_and_rename_run_on() {
        assert_eq!(functions().get(&817).map(|f| f.name), Some("IsDockedWith"));
        assert_eq!(functions().get(&58).map(|f| f.params[0]), Some("ptQuest"));
        assert_eq!(fo4_function(851), Some(359));
        assert_eq!(fo4_function(406), Some(707));
        assert_eq!(fo4_function(820), None);
        assert_eq!(fo4_function(36), None);
        {
            let w = crate::translate::tests::world();
            // GetStageDone(quest 0x2FAE) run on reference 0x1234, then IsSnappedTo (Starfield only, a snap
            // template FormID in parameter 2) with its string.
            let mut c = cand(b"INFO", vec![Entry::uint(b"CITC", 2), ctda(0, 59, 0x2FAE, 2, 0x1234), ctda(0, 840, 0, 0, 0), Entry::str(b"CIS1", "x"), Entry::bytes(b"RNAM", &[0; 4])]);
            let o = lower_conditions(&w, &ConditionFormIndex::default(), &mut c);
            assert_eq!(o.warnings.iter().map(|w| w.kind).collect::<Vec<_>>(), vec!["starfield_condition_dropped:IsSnappedTo"]);
            let e = take(&mut c);
            assert_eq!(e.iter().map(|e| e.sig).collect::<Vec<_>>(), vec![*b"CITC", *b"CTDA", *b"RNAM"]);
            assert_eq!(e[0].u32(), Some(1));
            assert_eq!(e[1].kind, Kind::Fitted);
            let sites: Vec<(u32, u32)> = e[1].sites.iter().map(|(o, s)| (*o, if let SiteKind::FormRef(k) = s { k.local } else { 0 })).collect();
            assert_eq!(sites, vec![(12, 0x2FAE), (24, 0x1234)]);
        }
        {
            let w = crate::translate::tests::world();
            let mut gate = ctda(0, 576, 0x314B_0000, 0, 0);
            gate.data[16..20].copy_from_slice(&0x0100_0900u32.to_le_bytes());
            let mut c = cand(b"SMBN", vec![gate]);
            lower_conditions(&w, &ConditionFormIndex::default(), &mut c);
            let e = take(&mut c);
            assert_eq!((&e[0].data[16..20], e[0].sites.len()), (&0x0100_0900u32.to_le_bytes()[..], 0));
        }
        {
            let w = crate::translate::tests::world();
            // GetIsCurrentLocationExact run on Player; GetDistance with an alias parameter; a My Ship row;
            // the player's ship asked for its location and for something else.
            let mut c = cand(b"QUST", vec![ctda(0, 851, 0x855, 15, 0), ctda(FLAG_USE_ALIASES, 1, 3, 0, 0), ctda(0, 59, 1, 13, 0), ctda(0, 359, 0x855, 14, 0), ctda(0, 59, 1, 14, 0)]);
            let o = lower_conditions(&w, &ConditionFormIndex::default(), &mut c);
            assert_eq!(o.warnings.len(), 2);
            let e = take(&mut c);
            assert_eq!(e.len(), 3);
            assert_eq!(&e[2].data[20..28], &[2, 0, 0, 0, 0x14, 0, 0, 0]);
            assert_eq!(u16::from_le_bytes([e[0].data[8], e[0].data[9]]), 359);
            assert_eq!(&e[0].data[20..28], &[2, 0, 0, 0, 0x14, 0, 0, 0]);
            assert_eq!(e[0].sites.len(), 2, "location parameter and the FO4 PlayerRef");
            assert!(e[1].sites.is_empty(), "an alias id is not a FormID");
        }
    }

    #[test]
    fn length_comparisons_go_from_metres_to_units() {
        let w = crate::translate::tests::world();
        let metres = |offset: usize, flags: u8, function: u16| {
            let mut row = ctda(flags, function, 0x1234, 0, 0);
            row.data[offset..offset + 4].copy_from_slice(&1.5f32.to_le_bytes());
            row
        };
        // GetDistance, GetDistance against a global, GetActorValue, GetWithinDistance.
        let mut c = cand(b"PACK", vec![metres(4, 0, 1), metres(4, FLAG_USE_GLOBAL, 1), metres(4, 0, 14), metres(16, 0, 639)]);
        lower_conditions(&w, &ConditionFormIndex::default(), &mut c);
        let e = take(&mut c);
        let at = |i: usize, offset: usize| f32::from_le_bytes(e[i].data[offset..offset + 4].try_into().unwrap());
        assert_eq!(at(0, 4), 1.5 * STARFIELD_METERS_TO_FO4_UNITS);
        assert_ne!(at(1, 4), 1.5 * STARFIELD_METERS_TO_FO4_UNITS);
        assert_eq!(at(2, 4), 1.5);
        assert_eq!(at(3, 16), 1.5 * STARFIELD_METERS_TO_FO4_UNITS);
    }

    #[test]
    fn condition_forms_inline_unless_a_row_has_no_fo4_equivalent() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_rules_fo76::translate::conditions::{inline_condition_forms, ConditionForms};
        use conv_translate::world::RunConfig;
        use std::sync::Arc;
        let cndf = |id: u32, row: Entry| Rec { sig: *b"CNDF", flags: 0, form_id: id, version_control: 0, form_version: 0, version2: 0, subs: vec![Sub { sig: *b"CTDA", data: row.data }] };
        let source = Plugin::from_records("Starfield.esm", &[], &[cndf(0x900, ctda(0, 59, 0x2FAE, 0, 0)), cndf(0x901, ctda(0, 840, 0, 0, 0))]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: true };
        let w = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let forms = ConditionForms::for_function(&w, IS_TRUE_FOR_CONDITION_FORM, no_fo4_row);
        let is_true = |form: u32, run_on: u32, reference: u32| {
            let mut e = ctda(0, IS_TRUE_FOR_CONDITION_FORM, form, run_on, reference);
            e.data[4..8].copy_from_slice(&1.0f32.to_le_bytes());
            e
        };
        let mut c = cand(b"INFO", vec![Entry::uint(b"CITC", 3), is_true(0x900, 0, 0), is_true(0x901, 0, 0), is_true(0x900, 2, 0x1234)]);
        inline_condition_forms(&w, &forms, &mut c);
        let o = lower_conditions(&w, &ConditionFormIndex::from_world(&w), &mut c);
        assert_eq!(o.warnings.iter().map(|w| w.kind).collect::<Vec<_>>(), vec!["starfield_condition_carried:IsTrueForConditionForm"]);
        let e = take(&mut c);
        assert_eq!((e.len(), e[0].u32()), (4, Some(3)));
        assert_eq!((u16::from_le_bytes([e[1].data[8], e[1].data[9]]), e[1].sites.len()), (59, 1), "the form's GetStageDone, its quest a site");
        let p = |e: &Entry, off: usize| u32::from_le_bytes(e.data[off..off + 4].try_into().unwrap());
        assert_eq!((u16::from_le_bytes([e[2].data[8], e[2].data[9]]), p(&e[2], 12), p(&e[2], 16), e[2].sites.len()), (CARRIER_FUNCTION, 0, 0xB345_0001, 0), "the IsSnappedTo form rides the carrier as index 1");
        assert_eq!((&e[3].data[20..28], e[3].sites.len()), (&[2, 0, 0, 0, 0x34, 0x12, 0, 0][..], 2), "run on the form row's reference");
        let mut foreign = ctda(0, IS_TRUE_FOR_CONDITION_FORM, 0x0100_0900, 0, 0);
        foreign.data[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        let mut c = cand(b"INFO", vec![foreign]);
        let o = lower_conditions(&w, &ConditionFormIndex::from_world(&w), &mut c);
        assert_eq!(o.warnings.iter().map(|w| w.kind).collect::<Vec<_>>(), ["starfield_condition_dropped:IsTrueForConditionForm"], "a master's form has no index");
    }

    #[test]
    fn starfield_only_engine_values_drop_and_close_their_or_group() {
        let w = crate::translate::tests::world();
        // GetValue(ENV_Damage_Soak 0x313) OR'd into GetStageDone, then an AND row.
        let mut c = cand(b"SPEL", vec![Entry::uint(b"CITC", 3), ctda(FLAG_OR, 59, 0x2FAE, 0, 0), ctda(0, 14, 0x313, 0, 0), ctda(0, 59, 0x2FAF, 0, 0)]);
        let o = lower_conditions(&w, &ConditionFormIndex::default(), &mut c);
        assert_eq!(o.warnings.iter().map(|w| w.kind).collect::<Vec<_>>(), vec!["starfield_condition_dropped:starfield_only_engine_form"]);
        let e = take(&mut c);
        assert_eq!((e.len(), e[0].u32()), (3, Some(2)));
        assert_eq!(e[1].data[0] & FLAG_OR, 0, "the OR group ends where the dropped row ended it");
    }

    #[test]
    fn ship_base_form_parameters_go_null_and_keep_the_row() {
        use conv_core::plugin::{Plugin, Rec};
        use conv_translate::world::RunConfig;
        use std::sync::Arc;
        let rec = |sig: &[u8; 4], form_id| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![] };
        let source = Plugin::from_records("Starfield.esm", &[], &[rec(b"GBFM", 0x1F_6793), rec(b"NPC_", 0x2F_AE00)]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: true };
        let w = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let mut c = cand(b"SCEN", vec![ctda(0, 72, 0x1F_6793, 0, 0), ctda(0, 72, 0x2F_AE00, 0, 0)]);
        let o = lower_conditions(&w, &ConditionFormIndex::default(), &mut c);
        assert_eq!(o.warnings.iter().map(|w| w.kind).collect::<Vec<_>>(), ["starfield_condition_ship_parameter_cleared"]);
        let e = take(&mut c);
        assert_eq!((&e[0].data[12..16], e[0].sites.len()), (&[0u8; 4][..], 0));
        assert_eq!((&e[1].data[12..16], e[1].sites.len()), (&0x2F_AE00u32.to_le_bytes()[..], 1));
    }

    #[test]
    fn starfield_only_functions_ride_the_carrier() {
        let w = crate::translate::tests::world();
        // BodyHasKeyword(keyword 0x2FAE) run on the player; BodyHasResource(resource 0x2FAF, count -2);
        // IsInSpace (no parameters) with its string; GetBiomeMaskValue's 32-bit mask does not fit.
        let mut has_resource = ctda(0, 949, 0x2FAF, 0, 0);
        has_resource.data[16..20].copy_from_slice(&(-2i32).to_le_bytes());
        let mut mask = ctda(0, 865, 0, 0, 0);
        mask.data[16..20].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        let mut c = cand(b"QUST", vec![ctda(0, 858, 0x2FAE, 15, 0), has_resource, ctda(0, 820, 0, 0, 0), Entry::str(b"CIS1", "x"), mask]);
        let o = lower_conditions(&w, &ConditionFormIndex::default(), &mut c);
        assert_eq!(
            o.warnings.iter().map(|w| w.kind).collect::<Vec<_>>(),
            ["starfield_condition_carried:BodyHasKeyword", "starfield_condition_carried:BodyHasResource", "starfield_condition_carried:IsInSpace", "starfield_condition_dropped:GetBiomeMaskValue"]
        );
        let e = take(&mut c);
        assert_eq!(e.iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"CTDA", *b"CTDA", *b"CTDA", *b"CIS1"]);
        let function = |e: &Entry| u16::from_le_bytes([e.data[8], e.data[9]]);
        let p2 = |e: &Entry| u32::from_le_bytes(e.data[16..20].try_into().unwrap());
        assert!(e[..3].iter().all(|e| function(e) == CARRIER_FUNCTION && is_carrier_tag(p2(e))));
        assert_eq!([p2(&e[0]), p2(&e[1]), p2(&e[2])], [0xB35A_0000, 0xB3B5_FFFE, 0xB334_0000]);
        assert_eq!(&e[0].data[20..28], &[2, 0, 0, 0, 0x14, 0, 0, 0], "run on the FO4 PlayerRef");
        let site_offsets = |e: &Entry| e.sites.iter().map(|(o, _)| *o).collect::<Vec<_>>();
        assert_eq!((site_offsets(&e[0]), site_offsets(&e[1])), (vec![12, 24], vec![12]), "form parameter 1 stays a site");
        assert!(!is_carrier_tag(3), "a vanilla MovementIdleMatches row is not tagged");
    }

    /// The IsTrueForConditionForm rows the inliner leaves, over every condition-bearing record of the real
    /// `Starfield.esm`: dropped before the condition-form carrier, carried with it.
    #[test]
    #[ignore = "reads the installed Starfield.esm (STARFIELD_ESM)"]
    fn real_condition_form_rows_ride_the_carrier() {
        use conv_rules_fo76::translate::conditions::{inline_condition_forms, ConditionForms};
        use conv_translate::world::RunConfig;
        use std::collections::BTreeMap;
        let path = std::env::var("STARFIELD_ESM").unwrap_or_else(|_| "C:/Games/Starfield/Data/Starfield.esm".into());
        let source = conv_core::plugin::Plugin::open(std::path::Path::new(&path)).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: true };
        let w = World::new(config, std::sync::Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let inliner = ConditionForms::for_function(&w, IS_TRUE_FOR_CONDITION_FORM, no_fo4_row);
        let (none, index) = (ConditionFormIndex::default(), ConditionFormIndex::from_world(&w));
        let mut counts: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        let sigs: Vec<[u8; 4]> = w.source_defs.recs.keys().copied().filter(|s| !matches!(s, b"REFR" | b"ACHR" | b"NAVM" | b"LAND" | b"CELL" | b"WRLD" | b"PGRE" | b"PHZD" | b"NAVI")).filter(|s| !super::super::stand_ins::STAND_IN_SIGNATURES.contains(&s)).collect();
        for sig in &sigs {
            for &raw in w.source.form_ids(sig) {
                let rec = w.source.read(raw).unwrap();
                if !rec.subs.iter().any(|s| s.sig == *b"CTDA" && u16::from_le_bytes([s.data[8], s.data[9]]) == IS_TRUE_FOR_CONDITION_FORM) {
                    continue;
                }
                let entries: Vec<Entry> = rec.subs.iter().map(|s| Entry::bytes(&s.sig, &s.data)).collect();
                for (label, forms) in [("before", &none), ("after", &index)] {
                    let mut c = cand(sig, entries.clone());
                    inline_condition_forms(&w, &inliner, &mut c);
                    for warning in lower_conditions(&w, forms, &mut c).warnings {
                        if warning.kind.ends_with(":IsTrueForConditionForm") {
                            *counts.entry((label, if warning.kind.contains("carried") { "carried" } else { "dropped" })).or_default() += 1;
                        }
                    }
                }
            }
        }
        println!("IsTrueForConditionForm rows after inlining: {counts:?}");
        let dropped_before = counts.get(&("before", "dropped")).copied().unwrap_or(0);
        assert!(dropped_before > 1000, "{counts:?}");
        // The rest drop for their run-on (Starfield run-on 14 has no FO4 slot).
        assert!(counts.get(&("after", "carried")).copied().unwrap_or(0) + 16 >= dropped_before, "{counts:?}");
    }
}
