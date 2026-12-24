//! `ConditionForms.json`: every Starfield condition form (`CNDF`) with its rows lowered to FO4 the way the
//! translate lowers a record's (`translate::conditions::lower_row_bytes`), at its [`ConditionFormIndex`]
//! index: an IsTrueForConditionForm row the inliner cannot replace exactly rides the carrier with that index,
//! and B21_ToTheStars evaluates the form's rows here. A nested form row is itself a
//! carrier row naming its form's index.
//!
//! A row's FormIDs are zero in `hex` and named in `forms` (byte offset → output key), so the plugin
//! resolves them through the load order. A row that does not lower is left out (`lossy`, `reasons`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{editor_id_of, field, form_key, subs, zstring, CatalogSource, Subs, CATALOG_VERSION};
use crate::translate::conditions::{lower_row_bytes, ConditionFormIndex, RowForm, RowSource};

pub const FILE: &str = "ConditionForms.json";
const FLAG_OR: u8 = 0x01;
/// FormIDs below this are engine-reserved.
const FIRST_PLUGIN_OBJECT_ID: u32 = 0x800;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ConditionForms {
    pub version: u32,
    /// By index (the carrier's parameter 2 low 16 bits).
    pub forms: Vec<ConditionForm>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ConditionForm {
    pub index: u16,
    /// The stand-in keyword.
    pub key: Option<String>,
    pub source: String,
    pub editor_id: String,
    /// `QNAM`: the quest that resolves alias parameters and run-ons.
    pub owner_quest: Option<String>,
    pub rows: Vec<Row>,
    /// `CIS1`/`CIS2` parameter strings, by row.
    pub strings: Vec<RowString>,
    pub lossy: bool,
    pub reasons: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Row {
    /// The 32-byte FO4 `CTDA`, FormIDs zeroed.
    pub hex: String,
    /// Byte offset → output key of the FormID there.
    pub forms: BTreeMap<u32, String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RowString {
    pub row: usize,
    pub sig: String,
    pub text: String,
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02X}")).collect()
}

/// Condition rows lowered to FO4, with what was lost.
#[derive(Default)]
pub(crate) struct Lowered {
    rows: Vec<Row>,
    strings: Vec<RowString>,
    reasons: Vec<String>,
}

/// Runs `f` with the function that lowers a record's `CTDA`/`CIS1`/`CIS2` subrecords; the others are skipped.
pub(crate) fn with_lowering<R>(src: &dyn CatalogSource, f: impl FnOnce(&ConditionFormIndex, &dyn Fn(&Subs) -> Lowered) -> R) -> R {
    let index = ConditionFormIndex::new(src.masters(), src.ids(b"CNDF"));
    let engine_only = |raw: u32| raw != 0 && raw < FIRST_PLUGIN_OBJECT_ID && src.key(raw).is_none() && !src.each_sub(raw, &mut |_, _| {});
    let source = RowSource { masters: src.masters(), engine_only: &engine_only, condition_forms: &index };
    f(&index, &|subs| lower(src, &source, subs))
}

fn lower(src: &dyn CatalogSource, source: &RowSource, subs: &Subs) -> Lowered {
    let (mut rows, mut strings, mut reasons): (Vec<(Vec<u8>, BTreeMap<u32, String>)>, _, _) = (Vec::new(), Vec::new(), Vec::new());
    let mut dropped = false;
    for (sig, data) in subs {
        match sig {
            b"CTDA" if data.len() == 32 => {
                let lowered = lower_row_bytes(data, source).and_then(|row| {
                    let mut bytes = row.data;
                    let mut forms = BTreeMap::new();
                    for (off, form) in row.forms.into_iter().filter(|(_, form)| *form != RowForm::Source(0)) {
                        let key = match form {
                            RowForm::Source(raw) => src.key(raw).ok_or_else(|| format!("unconverted_form:{}", src.source_key(raw)))?,
                            RowForm::Fo4(local) => format!("Fallout4.esm|{local:06X}"),
                        };
                        bytes[off..off + 4].fill(0);
                        forms.insert(off as u32, key);
                    }
                    Ok((bytes, forms))
                });
                dropped = lowered.is_err();
                match lowered {
                    Ok((bytes, forms)) => rows.push((bytes, forms)),
                    Err(why) => {
                        // A dropped group-closing row closes its OR group at the previous kept row.
                        if data[0] & FLAG_OR == 0
                            && let Some((prev, _)) = rows.last_mut().filter(|(b, _)| b[0] & FLAG_OR != 0)
                        {
                            prev[0] &= !FLAG_OR;
                        }
                        reasons.push(why);
                    }
                }
            }
            b"CTDA" => reasons.push(format!("ctda_length_{}", data.len())),
            b"CIS1" | b"CIS2" if !dropped && !rows.is_empty() => {
                strings.push(RowString { row: rows.len() - 1, sig: String::from_utf8_lossy(sig).into_owned(), text: zstring(data) })
            }
            _ => {}
        }
    }
    Lowered { rows: rows.into_iter().map(|(bytes, forms)| Row { hex: hex(&bytes), forms }).collect(), strings, reasons }
}

impl ConditionForms {
    pub(crate) fn push(&mut self, key: Option<String>, source: String, editor_id: String, owner_quest: Option<String>, lowered: Lowered) -> u16 {
        let index = self.forms.len() as u16;
        let Lowered { rows, strings, reasons } = lowered;
        self.forms.push(ConditionForm { index, key, source, editor_id, owner_quest, rows, strings, lossy: !reasons.is_empty(), reasons });
        index
    }
}

pub fn build(src: &dyn CatalogSource) -> ConditionForms {
    with_lowering(src, |index, lower| {
        let mut out = ConditionForms { version: CATALOG_VERSION, forms: Vec::new() };
        for &raw in index.forms() {
            let subs = subs(src, raw);
            out.push(src.key(raw), src.source_key(raw), editor_id_of(&subs), form_key(src, field(&subs, b"QNAM")), lower(&subs));
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::tests::{id, round_trip, z, Mem, Real};
    use crate::translate::conditions::{CARRIER_FUNCTION, CARRIER_TAG, IS_TRUE_FOR_CONDITION_FORM};

    fn ctda(flags: u8, function: u16, p1: u32, run_on: u32) -> Vec<u8> {
        let mut b = vec![0u8; 32];
        b[0] = flags;
        b[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        b[8..10].copy_from_slice(&function.to_le_bytes());
        b[12..16].copy_from_slice(&p1.to_le_bytes());
        b[20..24].copy_from_slice(&run_on.to_le_bytes());
        b
    }

    #[test]
    fn rows_lower_with_nested_forms_on_the_carrier() {
        let mut m = Mem::default();
        // GetStageDone(quest) OR IsSnappedTo (no FO4 row, dropped: the OR group closes) then the nested form, run on the player.
        m.add(0x2B9018, b"CNDF", &[(b"EDID", z("COM_CND_StoryGate_01")), (b"CTDA", ctda(FLAG_OR, 59, 0x1234, 0)), (b"CTDA", ctda(0, 840, 0, 0)), (b"CIS1", z("x")), (b"CTDA", ctda(0, IS_TRUE_FOR_CONDITION_FORM, 0x732F9, 15)), (b"QNAM", id(0x1000))]);
        m.add(0x732F9, b"CNDF", &[(b"EDID", z("COM_CND_PersonalQuestNotStarted")), (b"CTDA", ctda(0, 59, 0x1235, 0)), (b"CIS2", z("::var"))]);
        let c = build(&m);
        assert_eq!(c.forms.iter().map(|f| (f.index, f.source.as_str())).collect::<Vec<_>>(), [(0, "Starfield.esm|0732F9"), (1, "Starfield.esm|2B9018")], "FormID order");
        let gate = &c.forms[1];
        assert_eq!((gate.rows.len(), gate.lossy, gate.reasons.as_slice()), (2, true, &["IsSnappedTo".to_string()][..]));
        assert_eq!(&gate.rows[0].hex[..2], "00", "the dropped row closed the OR group");
        assert_eq!(gate.rows[0].forms, BTreeMap::from([(12, "Starfield.esm|001234".to_string())]));
        assert_eq!(&gate.rows[0].hex[24..32], "00000000", "FormIDs are zeroed in the hex");
        let nested = &gate.rows[1];
        let p2 = CARRIER_TAG | u32::from(IS_TRUE_FOR_CONDITION_FORM) << 16;
        assert_eq!((&nested.hex[16..20], &nested.hex[32..40]), (&hex(&CARRIER_FUNCTION.to_le_bytes())[..], &hex(&p2.to_le_bytes())[..]), "index 0");
        assert_eq!(nested.forms, BTreeMap::from([(24, "Fallout4.esm|000014".to_string())]), "run on the FO4 player");
        assert_eq!((gate.owner_quest.as_deref(), gate.strings.len()), (Some("Starfield.esm|001000"), 0), "the dropped row's string went with it");
        assert_eq!(c.forms[0].strings, [RowString { row: 0, sig: "CIS2".into(), text: "::var".into() }]);
        round_trip(&c);
    }

    #[test]
    #[ignore = "reads the installed Starfield.esm (STARFIELD_ESM)"]
    fn real_condition_forms() {
        let c = build(&Real::open());
        let json = round_trip(&c);
        assert_eq!(c.forms.len(), 899);
        let carried = c.forms.iter().flat_map(|f| &f.rows).filter(|r| &r.hex[16..20] == "E802" && &r.hex[36..40] == "45B3").count();
        let lossy: Vec<_> = c.forms.iter().filter(|f| f.lossy).collect();
        let mut reasons = BTreeMap::<&str, usize>::new();
        lossy.iter().flat_map(|f| &f.reasons).for_each(|r| *reasons.entry(r.split(':').next().unwrap()).or_default() += 1);
        println!("rows {}, nested carrier rows {carried}, lossy forms {}, reasons {reasons:?}", c.forms.iter().map(|f| f.rows.len()).sum::<usize>(), lossy.len());
        let gate = c.forms.iter().find(|f| f.editor_id == "COM_CND_StoryGate_01_RequirementsAchieved").unwrap();
        assert_eq!(gate.rows.len(), 8);
        println!("{}", serde_json::to_string(&json["forms"][gate.index as usize]).unwrap());
    }
}
