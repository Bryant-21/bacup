//! The context slot walker: which schema definition a subrecord instance is read and written with, given
//! where it sits in its record. One table, [`RULES`], states every override; [`walk`] evaluates it over a
//! record's subrecords with state machines (SCEN phases, PERK entries, PACK package data and procedure
//! trees, TERM/FURN marker models, Starfield component runs).

use conv_core::plugin::{Sig, Sub};

use crate::plan::{Defs, RecDefs};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Hand {
    HazdData,
    NpcPrkr,
    PerkEpfd,
    PerkDataRef,
    LvspLvlo,
    IdleCtda,
    LvlnLvlo,
    LvlcLvlo,
    ImadDnam,
    SkyrimCtda,
    SkyrimAtkd,
    ContactSndd,
    SkyrimStruct,
    IdleAnam,
    RegnRdwt,
    CobjFvpa,
    LctnLcun,
    LctnLcep,
    LlkcFo76,
    LlkcFo4,
    ShouSnam,
    RegnRdot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Always,
    DecAfterVnam,
    ScenRadioAction,
    ScenPhase,
    DecPackData,
    DecAfterXnam,
    LegacySchema,
    NonEmptyLenMod(usize),
    NonEmptyAfterXmrk,
    AfterXmrk,
    BeforeXmrk,
    Len(usize),
    Skyrim,
    SkyrimLen(usize),
    SkyrimLenMod(usize),
    SkyrimPerkEntry(u8),
    /// Skyrim PERK `EPFD` after an `EPFT` of 4 or 5, 4 bytes.
    SkyrimPerkFormParam,
    /// Starfield PERK `EPFD` after an `EPFT` of 3 (LVLI), 5 (SPEL) or 8 (AVIF + float).
    StarfieldPerkFormParam,
    /// PERK `DATA` in an entry of type 0 or 1, at least 4 bytes.
    PerkRefEntry,
    /// Skyrim IDLE `CTDA`, 32 bytes, function 579 (shout) or 596 (keyword).
    SkyrimShoutKeywordCtda,
    /// IMAD `DNAM` in a schema with `hdr_skin_dimmer_mult_count`, exactly one row.
    CreatureImagespace,
    Codec(&'static str),
    CodecLen(&'static str, usize),
    /// A `struct:` codec, payload a multiple of 74 or 76.
    StructLenMod74or76,
    EncPackData,
    EncProcedureTree,
    EncPerkEffect,
    EncScenRadioAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    Codec(&'static str),
    Raw,
    Hand(Hand),
    EncDef(Option<&'static str>, &'static str),
    EncLoopingSound,
    /// Encode SCEN `TNAM`: the template (formid) definition after the body `VNAM` or for a FormID
    /// value, else the action timer (float32).
    EncScenTnam,
    EncScenAnamMarker,
    EncPackCnam,
    EncPackPnam,
    EncDupByPayload,
    CkLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Decode,
    Encode,
    Emit,
}

pub struct Rule {
    pub name: &'static str,
    pub side: Side,
    pub rec: &'static Sig,
    pub sub: &'static Sig,
    pub when: When,
    pub then: Then,
}

const fn r(name: &'static str, side: Side, rec: &'static Sig, sub: &'static Sig, when: When, then: Then) -> Rule {
    Rule { name, side, rec, sub, when, then }
}

use Side::{Decode as D, Emit as X, Encode as E};

pub const RULES: &[Rule] = &[
    // Hand decoders checked before the forced-raw overrides.
    r("hand:hazd-data", D, b"HAZD", b"DATA", When::SkyrimLen(40), Then::Hand(Hand::HazdData)),
    r("hand:npc-prkr", D, b"NPC_", b"PRKR", When::SkyrimLen(8), Then::Hand(Hand::NpcPrkr)),
    r("hand:perk-epfd", D, b"PERK", b"EPFD", When::SkyrimPerkFormParam, Then::Hand(Hand::PerkEpfd)),
    r("hand:perk-data-ref", D, b"PERK", b"DATA", When::PerkRefEntry, Then::Hand(Hand::PerkDataRef)),
    r("hand:starfield-perk-epfd", D, b"PERK", b"EPFD", When::StarfieldPerkFormParam, Then::Hand(Hand::PerkDataRef)),
    r("hand:lvsp-lvlo", D, b"LVSP", b"LVLO", When::SkyrimLen(12), Then::Hand(Hand::LvspLvlo)),
    r("hand:idle-ctda", D, b"IDLE", b"CTDA", When::SkyrimShoutKeywordCtda, Then::Hand(Hand::IdleCtda)),
    r("hand:lvln-lvlo", D, b"LVLN", b"LVLO", When::Len(12), Then::Hand(Hand::LvlnLvlo)),
    r("hand:lvlc-lvlo", D, b"LVLC", b"LVLO", When::Len(12), Then::Hand(Hand::LvlcLvlo)),
    r("hand:imad-dnam", D, b"IMAD", b"DNAM", When::CreatureImagespace, Then::Hand(Hand::ImadDnam)),
    r("raw:pack-data-cnam", D, b"PACK", b"CNAM", When::DecPackData, Then::Raw),
    r("raw:pack-procedure-pnam", D, b"PACK", b"PNAM", When::DecAfterXnam, Then::Raw),
    r("raw:qust-snam", D, b"QUST", b"SNAM", When::Always, Then::Raw),
    r("raw:legacy-idle-anam", D, b"IDLE", b"ANAM", When::LegacySchema, Then::Raw),
    r("raw:term-znam", D, b"TERM", b"ZNAM", When::NonEmptyLenMod(24), Then::Raw),
    r("raw:term-marker-snam", D, b"TERM", b"SNAM", When::NonEmptyAfterXmrk, Then::Raw),
    r("raw:furn-marker-snam", D, b"FURN", b"SNAM", When::AfterXmrk, Then::Raw),
    r("raw:skyrim-perk-data-2", D, b"PERK", b"DATA", When::SkyrimPerkEntry(2), Then::Raw),
    // Hand decoders checked after the forced-raw overrides.
    r("hand:skyrim-ctda", D, b"SPEL", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"MGEF", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"PERK", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"ALCH", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"COBJ", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"CPTH", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"ENCH", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"FACT", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"IDLE", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"LSCR", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"MESG", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"MUST", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"SCRL", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"SNDR", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-atkd", D, b"RACE", b"ATKD", When::SkyrimLen(44), Then::Hand(Hand::SkyrimAtkd)),
    r("hand:skyrim-atkd", D, b"NPC_", b"ATKD", When::SkyrimLen(44), Then::Hand(Hand::SkyrimAtkd)),
    r("hand:skyrim-ctda", D, b"QUST", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"DIAL", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"INFO", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"SCEN", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"SMQN", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"SMBN", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"SMEN", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:skyrim-ctda", D, b"PACK", b"CTDA", When::SkyrimLen(32), Then::Hand(Hand::SkyrimCtda)),
    r("hand:contact-sndd", D, b"MGEF", b"SNDD", When::SkyrimLenMod(8), Then::Hand(Hand::ContactSndd)),
    r("hand:skyrim-struct-formids", D, b"SPEL", b"SPIT", When::Skyrim, Then::Hand(Hand::SkyrimStruct)),
    r("hand:skyrim-struct-formids", D, b"MGEF", b"DATA", When::Skyrim, Then::Hand(Hand::SkyrimStruct)),
    r("raw:scen-tnam-template", D, b"SCEN", b"TNAM", When::DecAfterVnam, Then::Codec("formid")),
    r("raw:scen-phase-fnam", D, b"SCEN", b"FNAM", When::ScenPhase, Then::Codec("uint16")),
    r("raw:scen-radio-htid", D, b"SCEN", b"HTID", When::ScenRadioAction, Then::Codec("formid")),
    // Hand decoders by codec (after struct relayout).
    r("hand:idle-anam", D, b"IDLE", b"ANAM", When::CodecLen("struct:I,I", 8), Then::Hand(Hand::IdleAnam)),
    r("hand:regn-rdwt", D, b"REGN", b"RDWT", When::Codec("array_struct:I,I,I"), Then::Hand(Hand::RegnRdwt)),
    r("hand:cobj-fvpa", D, b"COBJ", b"FVPA", When::Codec("array_struct:I,I,I"), Then::Hand(Hand::CobjFvpa)),
    r("hand:lctn-lcun", D, b"LCTN", b"LCUN", When::Codec("array_struct:I,I,I"), Then::Hand(Hand::LctnLcun)),
    r("hand:lctn-lcep", D, b"LCTN", b"LCEP", When::Codec("array_struct:I,I,B,B,B,B"), Then::Hand(Hand::LctnLcep)),
    r("hand:lvli-llkc", D, b"LVLI", b"LLKC", When::Codec("array_struct:I,I,I"), Then::Hand(Hand::LlkcFo76)),
    r("hand:lvli-llkc", D, b"LVLI", b"LLKC", When::Codec("array_struct:I,I"), Then::Hand(Hand::LlkcFo4)),
    r("hand:shou-snam", D, b"SHOU", b"SNAM", When::CodecLen("struct:I,I,f", 12), Then::Hand(Hand::ShouSnam)),
    r("hand:regn-rdot", D, b"REGN", b"RDOT", When::StructLenMod74or76, Then::Hand(Hand::RegnRdot)),
    r("enc:scen-anam-marker", E, b"SCEN", b"ANAM", When::Always, Then::EncScenAnamMarker),
    r("enc:pack-data-cnam", E, b"PACK", b"CNAM", When::EncPackData, Then::EncPackCnam),
    r("enc:pack-procedure-pnam", E, b"PACK", b"PNAM", When::EncProcedureTree, Then::EncPackPnam),
    r("enc:term-looping-sound", E, b"TERM", b"SNAM", When::BeforeXmrk, Then::EncLoopingSound),
    r("enc:term-marker-snam", E, b"TERM", b"SNAM", When::AfterXmrk, Then::EncDef(None, "array_struct:")),
    r("enc:scen-tnam", E, b"SCEN", b"TNAM", When::Always, Then::EncScenTnam),
    r("enc:perk-effect-data", E, b"PERK", b"DATA", When::EncPerkEffect, Then::EncDef(Some("effects"), "")),
    // A null Play Sound decodes to no value; the headtracking array def would write it as 0 bytes.
    r("enc:scen-radio-htid", E, b"SCEN", b"HTID", When::EncScenRadioAction, Then::EncDef(Some("actions"), "formid")),
    r("enc:race-bsms", E, b"RACE", b"BSMS", When::Always, Then::EncDupByPayload),
    r("enc:wrld-cnam", E, b"WRLD", b"CNAM", When::Always, Then::EncDupByPayload),
    r("limit:scen-data", X, b"SCEN", b"DATA", When::Always, Then::CkLimit),
    r("limit:scen-fnam", X, b"SCEN", b"FNAM", When::Always, Then::CkLimit),
    r("limit:scen-scqs", X, b"SCEN", b"SCQS", When::Always, Then::CkLimit),
    r("limit:furn-wbdt", X, b"FURN", b"WBDT", When::Always, Then::CkLimit),
    r("limit:furn-marker", X, b"FURN", b"SNAM", When::Always, Then::CkLimit),
    r("limit:term-wbdt", X, b"TERM", b"WBDT", When::Always, Then::CkLimit),
    r("limit:movt-sped", X, b"MOVT", b"SPED", When::Always, Then::CkLimit),
];

/// The first rule name for (record, subrecord) that can apply to a pair with this source game, for
/// the plan. Skyrim-only and legacy-only rules are skipped for other sources.
pub fn named(rec: &Sig, sub: &Sig, source_game: &str) -> Option<&'static str> {
    let skyrim = source_game == "skyrimse";
    let legacy = matches!(source_game, "fnv" | "fo3");
    RULES
        .iter()
        .filter(|r| r.rec == rec && r.sub == sub)
        .find(|r| match r.when {
            When::Skyrim | When::SkyrimLen(_) | When::SkyrimLenMod(_) | When::SkyrimPerkEntry(_) | When::SkyrimPerkFormParam | When::SkyrimShoutKeywordCtda => skyrim,
            When::LegacySchema | When::CreatureImagespace => legacy,
            When::StarfieldPerkFormParam => source_game == "starfield",
            _ => true,
        })
        .map(|r| r.name)
}

pub fn check_rules(defs: &Defs) {
    if defs.game != "fo4" {
        return;
    }
    for rule in RULES.iter().filter(|r| r.side == Side::Encode) {
        let Some(rec) = defs.rec(rule.rec) else { continue };
        let found = match rule.then {
            Then::EncDef(scope, codec) => select(rec, rule.sub, scope, codec).is_some(),
            Then::EncLoopingSound => select(rec, rule.sub, None, "formid").is_some(),
            Then::EncScenTnam => select(rec, rule.sub, None, "formid").is_some() && select(rec, rule.sub, Some("actions"), "float32").is_some(),
            _ => true,
        };
        assert!(found, "fo4 schema lacks the definition context rule {} selects", rule.name);
    }
}

fn select(rec: &RecDefs, sub: &Sig, scope: Option<&str>, codec_prefix: &str) -> Option<u16> {
    rec.all(sub)
        .find(|(_, d)| d.scope.as_deref() == scope && (codec_prefix.is_empty() || d.codec.as_deref().is_some_and(|c| c.starts_with(codec_prefix))))
        .map(|(i, _)| i)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dec {
    Schema,
    Codec(&'static str),
    Raw,
    Hand(Hand),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enc {
    Def,
    /// TERM `SNAM` before the marker: a null value is dropped; written with `enc_def` (the formid
    /// def), or by payload shape if the schema has none.
    LoopingSound,
    /// SCEN `TNAM`: the template (formid) def after the body `VNAM` or for a FormID value, else the
    /// action timer; the first def if the chosen one is missing.
    ScenTnam { seen_vnam: bool, template: Option<u16>, timer: Option<u16> },
    ScenAnamMarker,
    PackCnam,
    PackPnam,
    DupByPayload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub skip: bool,
    pub dec: Dec,
    pub dec_def: Option<u16>,
    pub dec_rule: Option<&'static str>,
    pub enc: Enc,
    pub enc_def: Option<u16>,
    pub enc_rule: Option<&'static str>,
}

#[derive(Default)]
struct DecodeState {
    after_vnam: bool,
    scen_radio_action: bool,
    scen_phase: bool,
    pack_data: bool,
    after_xnam: bool,
    after_xmrk: bool,
    component_run: bool,
    perk_entry: Option<u8>,
    perk_param: Option<u8>,
}

#[derive(Default)]
struct EncodeState {
    pack_data: bool,
    procedure_tree: bool,
    seen_xmrk: bool,
    seen_vnam: bool,
    perk_effect: bool,
    scen_radio_action: bool,
}

pub struct SchemaFlags {
    pub skyrim: bool,
    pub legacy: bool,
    pub starfield: bool,
    pub creature_imagespace: bool,
}

impl SchemaFlags {
    pub fn of(defs: &Defs) -> Self {
        SchemaFlags {
            skyrim: defs.is_skyrim(),
            legacy: defs.is_legacy(),
            starfield: defs.game == "starfield",
            creature_imagespace: defs.rec(b"IMAD").is_some_and(|r| r.has_field(b"DNAM", "hdr_skin_dimmer_mult_count")),
        }
    }
}

pub fn walk(defs: &Defs, flags: &SchemaFlags, rec_sig: &Sig, subs: &[Sub]) -> Vec<Slot> {
    let rec = defs.rec(rec_sig);
    let mut ds = DecodeState::default();
    let mut es = EncodeState::default();
    let mut out = Vec::with_capacity(subs.len());
    for sub in subs {
        if std::str::from_utf8(&sub.sig).is_err() {
            out.push(Slot { skip: true, dec: Dec::Raw, dec_def: None, dec_rule: None, enc: Enc::Def, enc_def: None, enc_rule: None });
            continue;
        }
        let dec_def = rec.and_then(|r| r.for_decode(&sub.sig, ds.component_run));
        let schema_codec = dec_def.and_then(|i| rec.unwrap().def(i).codec());
        // Duplicate 4CCs pick a definition by payload shape, else the first.
        let dup = matches!((rec_sig, &sub.sig), (b"TERM", b"SNAM") | (b"RACE", b"BSMS") | (b"WRLD", b"CNAM"));
        let mut slot = Slot {
            skip: false,
            dec: Dec::Schema,
            dec_def,
            dec_rule: None,
            enc: if dup { Enc::DupByPayload } else { Enc::Def },
            enc_def: rec.and_then(|r| r.first(&sub.sig)),
            enc_rule: None,
        };
        for rule in RULES.iter().filter(|r| r.rec == rec_sig && r.sub == &sub.sig) {
            match rule.side {
                Side::Decode if !matches!(slot.dec, Dec::Raw | Dec::Hand(_)) => {
                    let codec = if let Dec::Codec(c) = slot.dec { Some(c) } else { schema_codec };
                    if decode_when(rule.when, &ds, flags, sub, codec) {
                        slot.dec = match rule.then {
                            Then::Codec(c) => Dec::Codec(c),
                            Then::Raw => Dec::Raw,
                            Then::Hand(h) => Dec::Hand(h),
                            _ => unreachable!("decode rule {}", rule.name),
                        };
                        slot.dec_rule = Some(rule.name);
                    }
                }
                Side::Encode if slot.enc_rule.is_none() && encode_when(rule.when, &es) => {
                    let r = rec.expect("encode rules only match records the schema has");
                    match rule.then {
                        Then::EncDef(scope, codec) => {
                            let Some(def) = select(r, &sub.sig, scope, codec) else { continue };
                            slot.enc = Enc::Def;
                            slot.enc_def = Some(def);
                        }
                        Then::EncLoopingSound => {
                            slot.enc = Enc::LoopingSound;
                            slot.enc_def = select(r, &sub.sig, None, "formid");
                        }
                        Then::EncScenTnam => {
                            let template = select(r, &sub.sig, None, "formid");
                            let timer = select(r, &sub.sig, Some("actions"), "float32");
                            slot.enc = Enc::ScenTnam { seen_vnam: es.seen_vnam, template, timer };
                        }
                        Then::EncScenAnamMarker => slot.enc = Enc::ScenAnamMarker,
                        Then::EncPackCnam => slot.enc = Enc::PackCnam,
                        Then::EncPackPnam => slot.enc = Enc::PackPnam,
                        Then::EncDupByPayload => slot.enc = Enc::DupByPayload,
                        _ => unreachable!("encode rule {}", rule.name),
                    }
                    slot.enc_rule = Some(rule.name);
                }
                _ => {}
            }
        }
        out.push(slot);
        update_decode_state(&mut ds, flags, rec_sig, sub);
        update_encode_state(&mut es, rec_sig, sub);
    }
    out
}

fn decode_when(when: When, s: &DecodeState, f: &SchemaFlags, sub: &Sub, codec: Option<&str>) -> bool {
    let len = sub.data.len();
    match when {
        When::Always => true,
        When::DecAfterVnam => s.after_vnam,
        When::ScenRadioAction => s.scen_radio_action,
        When::ScenPhase => s.scen_phase,
        When::DecPackData => s.pack_data,
        When::DecAfterXnam => s.after_xnam,
        When::LegacySchema => f.legacy,
        When::NonEmptyLenMod(n) => len != 0 && len.is_multiple_of(n),
        When::NonEmptyAfterXmrk => len != 0 && s.after_xmrk,
        When::AfterXmrk => s.after_xmrk,
        When::BeforeXmrk => !s.after_xmrk,
        When::Len(n) => len == n,
        When::Skyrim => f.skyrim,
        When::SkyrimLen(n) => f.skyrim && len == n,
        When::SkyrimLenMod(n) => f.skyrim && len.is_multiple_of(n),
        When::SkyrimPerkEntry(t) => f.skyrim && s.perk_entry == Some(t),
        When::SkyrimPerkFormParam => f.skyrim && matches!(s.perk_param, Some(4 | 5)) && len == 4,
        When::StarfieldPerkFormParam => f.starfield && matches!(s.perk_param, Some(3 | 5 | 8)) && len >= 4,
        When::PerkRefEntry => matches!(s.perk_entry, Some(0 | 1)) && len >= 4,
        When::SkyrimShoutKeywordCtda => f.skyrim && len == 32 && matches!(u16::from_le_bytes([sub.data[8], sub.data[9]]), 579 | 596),
        // shortcut: compares the unversioned codec size, not the form-version layout span. It only marks which
        // FNV IMAD DNAM a hand decoder takes.
        When::CreatureImagespace => f.creature_imagespace,
        When::Codec(c) => codec == Some(c),
        When::CodecLen(c, n) => codec == Some(c) && len == n,
        When::StructLenMod74or76 => codec.is_some_and(|c| c.starts_with("struct:")) && (len.is_multiple_of(74) || len.is_multiple_of(76)),
        When::EncPackData | When::EncProcedureTree | When::EncPerkEffect | When::EncScenRadioAction => false,
    }
}

fn encode_when(when: When, s: &EncodeState) -> bool {
    match when {
        When::Always => true,
        When::EncPackData => s.pack_data,
        When::EncProcedureTree => s.procedure_tree,
        When::EncPerkEffect => s.perk_effect,
        When::EncScenRadioAction => s.scen_radio_action,
        When::BeforeXmrk => !s.seen_xmrk,
        When::AfterXmrk => s.seen_xmrk,
        _ => false,
    }
}

fn update_decode_state(s: &mut DecodeState, f: &SchemaFlags, rec: &Sig, sub: &Sub) {
    let d = &sub.data;
    match (rec, &sub.sig) {
        (b"PERK", b"PRKE") => {
            s.perk_entry = (d.len() == 2 || (f.skyrim || f.starfield) && d.len() == 3).then(|| d[0]);
            s.perk_param = None;
        }
        (b"PERK", b"EPFT") => s.perk_param = d.first().copied(),
        (b"PERK", b"PRKF") => {
            s.perk_entry = None;
            s.perk_param = None;
        }
        (b"SCEN", b"HNAM") => s.scen_phase = !s.scen_phase,
        (b"SCEN", b"VNAM") => s.after_vnam = true,
        (b"SCEN", b"ANAM") => s.scen_radio_action = d.as_slice() == [6, 0],
        (b"TERM" | b"FURN", b"XMRK") => s.after_xmrk = true,
        (b"PACK", b"PKCU") => s.pack_data = true,
        (b"PACK", b"XNAM") => {
            s.pack_data = false;
            s.after_xnam = true;
        }
        _ => {}
    }
    match &sub.sig {
        b"BFCB" => s.component_run = true,
        b"BFCE" => s.component_run = false,
        _ => {}
    }
}

fn update_encode_state(s: &mut EncodeState, rec: &Sig, sub: &Sub) {
    match (rec, &sub.sig) {
        (b"TERM", b"XMRK") => s.seen_xmrk = true,
        (b"SCEN", b"VNAM") => s.seen_vnam = true,
        (b"SCEN", b"ANAM") => s.scen_radio_action = sub.data.as_slice() == [6, 0],
        (b"PERK", b"PRKE") => s.perk_effect = true,
        (b"PERK", b"PRKF") => s.perk_effect = false,
        (b"PACK", b"PKCU") => {
            s.pack_data = true;
            s.procedure_tree = false;
        }
        (b"PACK", b"XNAM") => {
            s.pack_data = false;
            s.procedure_tree = true;
        }
        (b"PACK", b"UNAM" | b"BNAM" | b"POBA" | b"POEA" | b"POCA") => s.procedure_tree = false,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(sig: &Sig, data: &[u8]) -> Sub {
        Sub { sig: *sig, data: data.to_vec() }
    }

    #[test]
    fn scen_tnam_and_phase_fnam_follow_context() {
        let defs = Defs::for_game("fo4").unwrap();
        let flags = SchemaFlags::of(&defs);
        let subs = [sub(b"HNAM", &[]), sub(b"FNAM", &[1, 0]), sub(b"HNAM", &[]), sub(b"FNAM", &[0; 4]), sub(b"TNAM", &[0; 4]), sub(b"VNAM", &[]), sub(b"TNAM", &[1, 0, 0, 0])];
        let slots = walk(&defs, &flags, b"SCEN", &subs);
        assert_eq!(slots[1].dec, Dec::Codec("uint16"));
        assert_eq!(slots[3].dec, Dec::Schema);
        assert_eq!(slots[4].dec, Dec::Schema);
        assert_eq!(slots[6].dec, Dec::Codec("formid"));
        assert_eq!(slots[6].dec_rule, Some("raw:scen-tnam-template"));
        assert!(matches!(slots[4].enc, Enc::ScenTnam { seen_vnam: false, .. }));
        assert!(matches!(slots[6].enc, Enc::ScenTnam { seen_vnam: true, .. }));
        let fo76_order = [sub(b"VNAM", &[]), sub(b"SCQS", &[0; 4]), sub(b"TNAM", &[1, 0, 0, 0])];
        assert_eq!(walk(&defs, &flags, b"SCEN", &fo76_order)[2].dec, Dec::Codec("formid"));
        let actions = [sub(b"ANAM", &[0, 0]), sub(b"HTID", &[1, 0, 0, 0]), sub(b"ANAM", &[]), sub(b"ANAM", &[6, 0]), sub(b"HTID", &[1, 0, 0, 0]), sub(b"ANAM", &[])];
        let slots = walk(&defs, &flags, b"SCEN", &actions);
        assert_eq!((slots[1].dec, slots[4].dec), (Dec::Schema, Dec::Codec("formid")));
    }

    #[test]
    fn pack_and_term_contexts() {
        let defs = Defs::for_game("fo4").unwrap();
        let flags = SchemaFlags::of(&defs);
        let pack = [sub(b"CNAM", &[0; 4]), sub(b"PKCU", &[0; 12]), sub(b"CNAM", &[1]), sub(b"XNAM", &[0]), sub(b"PNAM", b"Trav\0"), sub(b"POBA", &[]), sub(b"PNAM", &[1, 0, 0, 0])];
        let slots = walk(&defs, &flags, b"PACK", &pack);
        assert_eq!((slots[0].dec, slots[2].dec, slots[4].dec, slots[6].dec), (Dec::Schema, Dec::Raw, Dec::Raw, Dec::Raw));
        assert_eq!((slots[2].enc, slots[4].enc, slots[6].enc), (Enc::PackCnam, Enc::PackPnam, Enc::Def));
        let term = [sub(b"SNAM", &[0; 4]), sub(b"XMRK", b"m\0"), sub(b"SNAM", &[0; 24])];
        let slots = walk(&defs, &flags, b"TERM", &term);
        assert_eq!((slots[0].enc, slots[2].dec), (Enc::LoopingSound, Dec::Raw));
        let t = defs.rec(b"TERM").unwrap();
        assert!(t.def(slots[2].enc_def.unwrap()).codec.as_deref().unwrap().starts_with("array_struct:"));
    }

    #[test]
    fn starfield_perk_effects_decode_their_form_references() {
        let defs = Defs::for_game("starfield").unwrap();
        let flags = SchemaFlags::of(&defs);
        let subs = [
            sub(b"PRKE", &[1, 0, 0]),
            sub(b"DATA", &[0; 4]),
            sub(b"PRKF", &[]),
            sub(b"PRKE", &[2, 0, 0]),
            sub(b"EPFT", &[8]),
            sub(b"EPFD", &[0; 8]),
            sub(b"EPFT", &[1]),
            sub(b"EPFD", &[0; 4]),
        ];
        let slots = walk(&defs, &flags, b"PERK", &subs);
        assert_eq!(slots[1].dec, Dec::Hand(Hand::PerkDataRef), "ability");
        assert_eq!(slots[5].dec, Dec::Hand(Hand::PerkDataRef), "actor value and float");
        assert_ne!(slots[7].dec, Dec::Hand(Hand::PerkDataRef), "a float parameter holds no form");
    }

    #[test]
    fn fo4_schema_has_every_selected_definition() {
        check_rules(&Defs::for_game("fo4").unwrap());
    }
}
