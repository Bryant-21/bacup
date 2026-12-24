//! The embedded schema's subrecord definitions per game, as declared and in order. `conv_translate` plans its default
//! rules on them.

use crate::error::ConversionError;
use rustc_hash::FxHashMap;
use serde_json::Value;

use crate::plugin::Sig;

#[derive(Clone, Debug)]
pub struct Def {
    pub sig: Sig,
    /// The schema codec, also for `kind: raw` defs.
    pub codec: Option<String>,
    pub raw_kind: bool,
    pub scope: Option<String>,
    pub localized: bool,
    /// Top-level field ids, and whether each is a FormID link.
    pub fields: Vec<(String, bool)>,
    pub union_codecs: Vec<String>,
}

impl Def {
    pub fn codec(&self) -> Option<&str> {
        if self.raw_kind { None } else { self.codec.as_deref() }
    }

    /// The codec's fixed size, else the last union variant with one.
    pub fn fixed_size(&self) -> Option<usize> {
        self.codec
            .as_deref()
            .and_then(fixed_size_for_codec)
            .or_else(|| self.union_codecs.iter().rev().find_map(|c| fixed_size_for_codec(c)))
    }

    pub fn union_sizes(&self) -> Vec<usize> {
        self.union_codecs.iter().filter_map(|c| fixed_size_for_codec(c)).collect()
    }

    /// A struct codec whose token count differs from its field count: a fixed prefix plus a variable tail.
    pub fn has_variable_tail(&self) -> bool {
        let Some(body) = self.codec.as_deref().and_then(|c| c.strip_prefix("struct:").or_else(|| c.strip_prefix("array_struct:")))
        else {
            return false;
        };
        body.split(',').map(str::trim).filter(|t| !t.is_empty()).count() != self.fields.len()
    }

    /// (offset, 4) of each FormID-linked 4-byte field of a `struct:` codec; `None` if the codec is not a struct of known tokens.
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

/// Starfield `BFCB` to `BFCE` component runs reuse record-level 4CCs (listed first in the schema).
const COMPONENT_SCOPE: &str = "base_form_components";

impl RecDefs {
    pub fn first(&self, sig: &Sig) -> Option<u16> {
        self.first.get(sig).copied()
    }

    /// The first record-level (or component, inside a run) definition, falling back to the first one.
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

    /// `scope` `None` means record level.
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
                };
                // Narrows FO4 DAMA to the form-version 131 row (conversion writes 131).
                if game == "fo4" && matches!(&rec_sig, b"WEAP" | b"ARMO") && sig == *b"DAMA" {
                    def.codec = Some("array_struct:I,I".into());
                    def.fields.truncate(2);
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

    /// MGEF `DATA` has `magic_skill`.
    pub fn is_skyrim(&self) -> bool {
        self.rec(b"MGEF").is_some_and(|r| r.has_field(b"DATA", "magic_skill"))
    }

    /// Legacy Fallout (FO3/FNV) schemas have CREA.
    pub fn is_legacy(&self) -> bool {
        self.rec(b"CREA").is_some()
    }
}

fn sig_of(value: &Value) -> Option<Sig> {
    value.as_str().and_then(|s| <Sig>::try_from(s.as_bytes()).ok())
}

pub fn token_width(token: &str) -> Option<usize> {
    Some(match token {
        "B" | "b" | "u8" | "i8" | "uint8" | "int8" => 1,
        "H" | "h" | "u16" | "i16" | "uint16" | "int16" => 2,
        "I" | "i" | "f" | "u32" | "i32" | "uint32" | "int32" | "float" | "float32" | "formid" | "form_id" => 4,
        "Q" | "q" | "d" | "u64" | "i64" | "uint64" | "int64" | "double" => 8,
        _ => return None,
    })
}

/// `None` for variable-size codecs, `array_struct:` and `fixed_string:`.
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
