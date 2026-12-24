//! Schema definitions per game (`Defs`, every subrecord definition in declaration order) and the per-pair
//! default-rule plan: one row per (target record, subrecord, context) saying how the source subrecord becomes
//! the target one. The plan is pinned as a snapshot (`tests/snapshots/plan_<pair>.txt`), so a schema change
//! shows up as a plan diff.

use conv_core::error::ConversionError;
use std::fmt::Write as _;

use conv_core::plugin::Sig;
use rustc_hash::FxHashMap;
use serde_json::Value;

use crate::slots;

#[derive(Clone, Debug)]
pub struct Def {
    pub sig: Sig,
    pub codec: Option<String>,
    pub raw_kind: bool,
    pub scope: Option<String>,
    pub localized: bool,
    pub fields: Vec<(String, bool)>,
    pub union_codecs: Vec<String>,
    pub kind: String,
    pub field_defs: Vec<FieldDef>,
    pub variants: Vec<FieldDef>,
    pub multiple: bool,
    pub required: bool,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct FieldDef {
    pub id: String,
    pub kind: String,
    pub codec: Option<String>,
    pub fields: Vec<FieldDef>,
    pub union_variants: Vec<FieldDef>,
    pub display_label: Option<String>,
}

impl FieldDef {
    pub fn codec(&self) -> Option<&str> {
        self.codec.as_deref().or_else(|| (!self.kind.is_empty()).then_some(self.kind.as_str()))
    }
}

impl Def {
    pub fn codec(&self) -> Option<&str> {
        if self.raw_kind { None } else { self.codec.as_deref() }
    }

    pub fn fixed_size(&self) -> Option<usize> {
        self.codec
            .as_deref()
            .and_then(fixed_size_for_codec)
            .or_else(|| self.union_codecs.iter().rev().find_map(|c| fixed_size_for_codec(c)))
    }

    pub fn union_sizes(&self) -> Vec<usize> {
        self.union_codecs.iter().filter_map(|c| fixed_size_for_codec(c)).collect()
    }

    pub fn has_variable_tail(&self) -> bool {
        let Some(body) = self.codec.as_deref().and_then(|c| c.strip_prefix("struct:").or_else(|| c.strip_prefix("array_struct:")))
        else {
            return false;
        };
        body.split(',').map(str::trim).filter(|t| !t.is_empty()).count() != self.fields.len()
    }

    pub fn fk_offsets(&self) -> Option<Vec<usize>> {
        let body = self.codec.as_deref()?.strip_prefix("struct:")?;
        let mut out = Vec::new();
        let mut offset = 0;
        for (i, token) in body.split(',').map(str::trim).enumerate() {
            let width = token_width(token)?;
            if width == 4 && self.fields.get(i).is_some_and(|f| f.1) {
                out.push(offset);
            }
            offset += width;
        }
        Some(out)
    }
}

#[derive(Clone, Debug, Default)]
pub struct RecDefs {
    pub defs: Vec<Def>,
    first: FxHashMap<Sig, u16>,
    record_level: FxHashMap<Sig, u16>,
    component: FxHashMap<Sig, u16>,
}

/// Starfield `BFCB`…`BFCE` component runs reuse record-level 4CCs (listed first in the schema).
const COMPONENT_SCOPE: &str = "base_form_components";

impl RecDefs {
    pub fn first(&self, sig: &Sig) -> Option<u16> {
        self.first.get(sig).copied()
    }

    pub fn for_decode(&self, sig: &Sig, in_component_run: bool) -> Option<u16> {
        let scoped = if in_component_run { &self.component } else { &self.record_level };
        scoped.get(sig).or_else(|| self.first.get(sig)).copied()
    }

    pub fn def(&self, index: u16) -> &Def {
        &self.defs[index as usize]
    }

    pub fn all(&self, sig: &Sig) -> impl Iterator<Item = (u16, &Def)> {
        self.defs.iter().enumerate().filter(move |(_, d)| d.sig == *sig).map(|(i, d)| (i as u16, d))
    }

    pub fn find(&self, sig: &Sig, scope: Option<&str>, codec: Option<&str>) -> Option<u16> {
        self.all(sig).find(|(_, d)| d.scope.as_deref() == scope && (codec.is_none() || d.codec.as_deref() == codec)).map(|(i, _)| i)
    }

    pub fn has_field(&self, sig: &Sig, field: &str) -> bool {
        self.first(sig).is_some_and(|i| self.def(i).fields.iter().any(|(id, _)| id == field))
    }
}

pub struct Defs {
    pub game: String,
    pub recs: FxHashMap<Sig, RecDefs>,
}

impl Defs {
    pub fn for_game(game: &str) -> Result<Self, ConversionError> {
        let text = esp_schema::schema_json_for_game(game).ok_or_else(|| ConversionError::InvalidData(format!("no embedded schema for game {game:?}")))?;
        let root: Value = serde_json::from_str(text).map_err(|e| ConversionError::context(format!("{game} schema: {e}"), e))?;
        let mut recs = FxHashMap::default();
        for rec in root["records"].as_array().ok_or(ConversionError::InvalidData("schema has no records".into()))? {
            let Some(rec_sig) = sig_of(&rec["id"]) else { continue };
            let mut defs = RecDefs::default();
            for sub in rec["subrecords"].as_array().into_iter().flatten() {
                let Some(sig) = sig_of(&sub["id"]) else { continue };
                let mut def = Def {
                    sig,
                    codec: sub["codec"].as_str().map(str::to_string),
                    raw_kind: sub["kind"] == "raw",
                    scope: sub["scope_id"].as_str().map(str::to_string),
                    localized: sub["localized"] == true,
                    fields: sub["fields"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|f| (f["id"].as_str().unwrap_or_default().to_string(), f["formlink_targets"].as_array().is_some_and(|t| !t.is_empty())))
                        .collect(),
                    union_codecs: sub["union_variants"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v["codec"].as_str().or_else(|| v["kind"].as_str().filter(|k| !k.is_empty())).map(str::to_string))
                        .collect(),
                    kind: sub["kind"].as_str().unwrap_or_default().to_string(),
                    field_defs: serde_json::from_value(sub["fields"].clone()).unwrap_or_default(),
                    variants: serde_json::from_value(sub["union_variants"].clone()).unwrap_or_default(),
                    multiple: sub["multiple"] == true || sub["repeatable"] == true,
                    required: sub["required"] == true,
                };
                // Narrow FO4 DAMA to the form-version 131 row: conversion writes 131.
                if game == "fo4" && matches!(&rec_sig, b"WEAP" | b"ARMO") && sig == *b"DAMA" {
                    def.codec = Some("array_struct:I,I".into());
                    def.fields.truncate(2);
                    def.field_defs.truncate(2);
                }
                let index = defs.defs.len() as u16;
                defs.first.entry(sig).or_insert(index);
                let scoped = if def.scope.as_deref() == Some(COMPONENT_SCOPE) { &mut defs.component } else { &mut defs.record_level };
                scoped.entry(sig).or_insert(index);
                defs.defs.push(def);
            }
            recs.insert(rec_sig, defs);
        }
        Ok(Defs { game: game.to_string(), recs })
    }

    pub fn rec(&self, sig: &Sig) -> Option<&RecDefs> {
        self.recs.get(sig)
    }

    pub fn is_skyrim(&self) -> bool {
        self.rec(b"MGEF").is_some_and(|r| r.has_field(b"DATA", "magic_skill"))
    }

    pub fn is_legacy(&self) -> bool {
        self.rec(b"CREA").is_some()
    }
}

fn sig_of(value: &Value) -> Option<Sig> {
    value.as_str().and_then(|s| <Sig>::try_from(s.as_bytes()).ok())
}

pub(crate) fn token_width(token: &str) -> Option<usize> {
    Some(match token {
        "B" | "b" | "u8" | "i8" | "uint8" | "int8" => 1,
        "H" | "h" | "u16" | "i16" | "uint16" | "int16" => 2,
        "I" | "i" | "f" | "u32" | "i32" | "uint32" | "int32" | "float" | "float32" | "formid" | "form_id" => 4,
        "Q" | "q" | "d" | "u64" | "i64" | "uint64" | "int64" | "double" => 8,
        _ => return None,
    })
}

pub fn fixed_size_for_codec(codec: &str) -> Option<usize> {
    match codec {
        "u8" | "i8" | "int8" | "uint8" => Some(1),
        "u16" | "i16" | "int16" | "uint16" => Some(2),
        "u32" | "i32" | "int32" | "uint32" | "f32" | "float" | "float32" | "formid" | "form_id" => Some(4),
        "u64" | "i64" | "int64" | "uint64" | "f64" | "double" => Some(8),
        "empty" => Some(0),
        "zstring" | "lstring" | "bytes" | "raw" | "string" | "lenstring16" | "omod_data" | "formid_array" => None,
        other => {
            let body = other.strip_prefix("struct:")?;
            body.split(',').map(str::trim).filter(|t| !t.is_empty()).map(token_width).sum()
        }
    }
}

fn scalar_width(codec: &str) -> Option<usize> {
    match codec {
        "uint8" | "int8" => Some(1),
        "uint16" | "int16" => Some(2),
        "uint32" | "int32" | "float32" => Some(4),
        "uint64" | "int64" => Some(8),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Class {
    Copy,
    FormId,
    FormIdArray,
    /// Scalar codec in both, different widths: first N bytes, re-encoded at the target width.
    ScalarWidth { from: String, to: String },
    Clamp(usize),
    Union(usize),
    VarTail,
    ZString,
    LString,
    /// A `struct:` whose FormID offsets differ between the games: `struct_relayout`.
    Relayout,
    Drop,
    /// A named Rust rule: a context override, a hand decoder, a CK limit, or a pair
    /// the plan cannot classify.
    Named(&'static str),
}

impl std::fmt::Display for Class {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Class::Copy => f.write_str("copy"),
            Class::FormId => f.write_str("copy+site"),
            Class::FormIdArray => f.write_str("copy+sites"),
            Class::ScalarWidth { from, to } => write!(f, "scalar {from}->{to}"),
            Class::Clamp(n) => write!(f, "clamp {n}"),
            Class::Union(n) => write!(f, "union <={n}"),
            Class::VarTail => f.write_str("var-tail"),
            Class::ZString => f.write_str("zstring"),
            Class::LString => f.write_str("lstring"),
            Class::Relayout => f.write_str("relayout"),
            Class::Drop => f.write_str("drop"),
            Class::Named(name) => write!(f, "named {name}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub rec: Sig,
    pub sub: Sig,
    pub ctx: String,
    pub source_codec: Option<String>,
    pub target_codec: Option<String>,
    pub class: Class,
}

pub struct PairPlan {
    pub source_game: String,
    pub target_game: String,
    pub rows: Vec<Row>,
    pub dropped_records: Vec<Sig>,
}

impl PairPlan {
    /// Panics on an inconsistent schema: a context rule naming a definition the schema lacks.
    pub fn build(source: &Defs, target: &Defs) -> Self {
        slots::check_rules(source);
        slots::check_rules(target);
        let relayout_source = matches!(source.game.as_str(), "fo76") && target.game == "fo4";
        let mut rows = Vec::new();
        let mut rec_sigs: Vec<&Sig> = target.recs.keys().collect();
        rec_sigs.sort();
        for rec_sig in rec_sigs {
            let Some(src) = source.rec(rec_sig) else { continue };
            let tgt = &target.recs[rec_sig];
            let mut seen: FxHashMap<(Sig, Option<&str>), usize> = FxHashMap::default();
            for t in &tgt.defs {
                let n = seen.entry((t.sig, t.scope.as_deref())).or_default();
                *n += 1;
                let mut ctx = t.scope.clone().unwrap_or_else(|| "-".into());
                if *n > 1 {
                    let _ = write!(ctx, "#{n}");
                }
                let s = src.find(&t.sig, t.scope.as_deref(), None).or_else(|| src.first(&t.sig)).map(|i| src.def(i));
                let Some(s) = s else { continue };
                let class = slots::named(rec_sig, &t.sig, &source.game)
                    .map(Class::Named)
                    .unwrap_or_else(|| classify(s, t, relayout_source));
                rows.push(Row { rec: *rec_sig, sub: t.sig, ctx, source_codec: s.codec.clone(), target_codec: t.codec.clone(), class });
            }
            let mut drops: Vec<&Def> = src.defs.iter().filter(|s| tgt.first(&s.sig).is_none()).collect();
            drops.dedup_by_key(|d| d.sig);
            for s in drops {
                if rows.iter().any(|r| r.rec == *rec_sig && r.sub == s.sig) {
                    continue;
                }
                rows.push(Row { rec: *rec_sig, sub: s.sig, ctx: "-".into(), source_codec: s.codec.clone(), target_codec: None, class: Class::Drop });
            }
        }
        let mut dropped_records: Vec<Sig> = source.recs.keys().filter(|s| !target.recs.contains_key(*s)).copied().collect();
        dropped_records.sort();
        PairPlan { source_game: source.game.clone(), target_game: target.game.clone(), rows, dropped_records }
    }

    pub fn dump(&self) -> String {
        let mut out = format!("# plan {}->{}\n", self.source_game, self.target_game);
        let show = |s: &Sig| s.escape_ascii().to_string();
        let _ = writeln!(out, "dropped records: {}", self.dropped_records.iter().map(show).collect::<Vec<_>>().join(" "));
        for r in &self.rows {
            let codec = |c: &Option<String>| c.clone().unwrap_or_else(|| "raw".into());
            let _ = writeln!(
                out,
                "{} {} {}\t{} -> {}\t{}",
                show(&r.rec),
                show(&r.sub),
                r.ctx,
                codec(&r.source_codec),
                codec(&r.target_codec),
                r.class
            );
        }
        out
    }

    pub fn row(&self, rec: &Sig, sub: &Sig, ctx: &str) -> Option<&Row> {
        self.rows.iter().find(|r| r.rec == *rec && r.sub == *sub && r.ctx == ctx)
    }
}

/// Whether `struct_relayout` may rewrite this FO76 `struct:` (it compares the form-version layouts; this
/// is the unversioned approximation): FormID offsets or field ids differ, or the target is a union.
pub fn relayout_candidate(s: &Def, t: &Def) -> bool {
    if !s.codec.as_deref().is_some_and(|c| c.starts_with("struct:")) {
        return false;
    }
    match t.codec.as_deref() {
        Some(c) if c.starts_with("struct:") => s.fk_offsets() != t.fk_offsets() || s.fields.iter().map(|f| &f.0).ne(t.fields.iter().map(|f| &f.0)),
        None => !t.union_codecs.is_empty(),
        _ => false,
    }
}

fn classify(s: &Def, t: &Def, relayout_source: bool) -> Class {
    let (sc, tc) = (s.codec().unwrap_or(""), t.codec().unwrap_or(""));
    if sc == "lstring" || tc == "lstring" || s.localized || t.localized {
        return Class::LString;
    }
    match (sc, tc) {
        ("zstring", "zstring") => return Class::ZString,
        ("formid", "formid") => return Class::FormId,
        ("formid_array", "formid_array") => return Class::FormIdArray,
        _ => {}
    }
    if ["formid", "formid_array"].contains(&sc) || ["formid", "formid_array"].contains(&tc) {
        return Class::Named("codec-change");
    }
    if let (Some(a), Some(b)) = (scalar_width(sc), scalar_width(tc)) {
        return if sc == tc || a == b && sc.starts_with("float") == tc.starts_with("float") {
            Class::Copy
        } else {
            Class::ScalarWidth { from: sc.into(), to: tc.into() }
        };
    }
    let sizes = t.union_sizes();
    if sizes.len() > 1 && sizes.iter().any(|&n| n != sizes[0]) {
        return Class::Union(*sizes.iter().max().unwrap());
    }
    if matches!(&t.sig, b"NVNM" | b"VMAD") || t.has_variable_tail() {
        return Class::VarTail;
    }
    if relayout_source && relayout_candidate(s, t) {
        return Class::Relayout;
    }
    if sc == tc && !sc.is_empty() {
        return Class::Copy;
    }
    if let Some(n) = t.fixed_size() {
        return Class::Clamp(n);
    }
    Class::Named("unclassified")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_picks_record_level_defs_and_encode_the_first() {
        let sf = Defs::for_game("starfield").unwrap();
        let achr = sf.rec(b"ACHR").unwrap();
        let first = achr.def(achr.first(b"INAM").unwrap());
        let decode = achr.def(achr.for_decode(b"INAM", false).unwrap());
        assert_eq!(first.scope.as_deref(), Some("base_form_components"));
        assert_eq!(decode.scope.as_deref(), Some("grouped_pack_in"));
        let fo4 = Defs::for_game("fo4").unwrap();
        let dama = fo4.rec(b"WEAP").unwrap();
        assert_eq!(dama.def(dama.first(b"DAMA").unwrap()).codec.as_deref(), Some("array_struct:I,I"));
    }
}
