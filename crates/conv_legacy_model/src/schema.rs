//! `AuthoringSchema`: a lightweight parsed view of the `AUTHORING_SCHEMA_JSON` constants from `generated/*.rs`,
//! cached per game name in a process-wide `OnceLock<HashMap>` so the ~600 kB JSON is deserialized once per game per
//! process.

use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Deserialize)]
pub struct SubrecordDef {
    /// The 4-byte subrecord signature, e.g. "EDID".
    pub id: String,
    /// "parsed" or "raw".
    #[serde(default = "default_kind")]
    pub kind: String,
    /// The codec name, e.g. "zstring", "uint32", "formid", "struct:I", etc.
    #[serde(default)]
    pub codec: Option<String>,
    /// Named fields within this subrecord (for struct codecs).
    #[serde(default)]
    pub fields: Vec<FieldDef>,
    /// Subrecord-level union variants. These are used by a few large records
    /// whose payload shape depends on record context, such as EFSH.DNAM.
    #[serde(default)]
    pub union_variants: Vec<FieldDef>,
    #[serde(default, alias = "repeatable")]
    pub multiple: bool,
    /// Grouping scope for repeated subrecord blocks, e.g. SPEL effects.
    #[serde(default)]
    pub scope_id: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub localized: bool,
}

fn default_kind() -> String {
    "parsed".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct FieldDef {
    pub id: String,
    /// The codec kind for this specific field, e.g. "zstring", "uint32", "formid", etc.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub fields: Vec<FieldDef>,
    #[serde(default)]
    pub union_variants: Vec<FieldDef>,
    #[serde(default)]
    pub display_label: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RecordDef {
    /// The 4-byte record signature, e.g. "WEAP".
    pub id: String,
    #[serde(default)]
    pub subrecords: Vec<SubrecordDef>,
    #[serde(default)]
    pub display_label: Option<String>,
}

impl RecordDef {
    pub fn subrecord_def(&self, sig: &str) -> Option<&SubrecordDef> {
        self.subrecords.iter().find(|s| s.id == sig)
    }
}

#[derive(Debug, Deserialize)]
struct AuthoringSchemaJson {
    #[serde(default)]
    records: Vec<RecordDef>,
}

/// Parsed view of one game's authoring schema. Immutable after construction.
///
/// The `records` map is the lightweight decode view used by `read_record`. Metadata that the conversion fixups
/// validate against (enums, reference target sets, header-flag masks) is not re-parsed here; it delegates to the
/// authoritative `esp_authoring_core::schema::CompiledSchema` via `compiled`, so that metadata is parsed once.
pub struct AuthoringSchema {
    records: HashMap<String, IndexedRecordDef>,
    compiled: Arc<esp_authoring_core::plugin_runtime::CompiledSchema>,
}

/// Starfield's `BFCB`..`BFCE` component runs reuse record-level 4CCs with unrelated payloads, and the generated
/// schema lists every component definition ahead of the record-level ones.
const COMPONENT_SCOPE: &str = "base_form_components";

pub struct IndexedRecordDef {
    definition: RecordDef,
    subrecord_positions: FxHashMap<String, usize>,
    component_positions: FxHashMap<String, usize>,
    record_level_positions: FxHashMap<String, usize>,
}

impl IndexedRecordDef {
    fn new(definition: RecordDef) -> Self {
        let mut subrecord_positions = FxHashMap::default();
        let mut component_positions = FxHashMap::default();
        let mut record_level_positions = FxHashMap::default();
        for (position, subrecord) in definition.subrecords.iter().enumerate() {
            // Overloaded signatures retain the decoder's first-definition rule.
            subrecord_positions
                .entry(subrecord.id.clone())
                .or_insert(position);
            let scoped_positions = if subrecord.scope_id.as_deref() == Some(COMPONENT_SCOPE) {
                &mut component_positions
            } else {
                &mut record_level_positions
            };
            scoped_positions
                .entry(subrecord.id.clone())
                .or_insert(position);
        }
        Self {
            definition,
            subrecord_positions,
            component_positions,
            record_level_positions,
        }
    }

    pub fn definition(&self) -> &RecordDef {
        &self.definition
    }

    pub fn subrecord_def(&self, sig: &str) -> Option<&SubrecordDef> {
        self.subrecord_positions
            .get(sig)
            .map(|&position| &self.definition.subrecords[position])
    }

    /// Resolves an overloaded signature by whether the source reader is inside a component run, falling back to the
    /// first definition.
    pub fn subrecord_def_in_component_run(
        &self,
        sig: &str,
        in_component_run: bool,
    ) -> Option<&SubrecordDef> {
        let scoped_positions = if in_component_run {
            &self.component_positions
        } else {
            &self.record_level_positions
        };
        scoped_positions
            .get(sig)
            .or_else(|| self.subrecord_positions.get(sig))
            .map(|&position| &self.definition.subrecords[position])
    }
}

impl AuthoringSchema {
    fn from_json(
        game: &str,
        json: &str,
        compiled: Arc<esp_authoring_core::plugin_runtime::CompiledSchema>,
    ) -> Result<Arc<Self>, ConversionError> {
        let parsed: AuthoringSchemaJson =
            serde_json::from_str(json).map_err(|e| ConversionError::context(format!("schema parse error: {e}"), e))?;
        let mut records = HashMap::with_capacity(parsed.records.len());
        for mut rec in parsed.records {
            if game == "fo4" && matches!(rec.id.as_str(), "WEAP" | "ARMO") {
                if let Some(damage) = rec.subrecords.iter_mut().find(|def| def.id == "DAMA") {
                    // The maximal schema includes a curve FormID from version 152;
                    // conversion writes FO4 version 131, where each row is 8 bytes.
                    damage.codec = Some("array_struct:I,I".to_string());
                    damage.fields.truncate(2);
                }
            }
            records.insert(rec.id.clone(), IndexedRecordDef::new(rec));
        }
        Ok(Arc::new(AuthoringSchema { records, compiled }))
    }

    pub fn record_def(&self, sig: &str) -> Option<&RecordDef> {
        self.records.get(sig).map(|record| &record.definition)
    }

    pub fn record_lookup(&self, sig: &str) -> Option<&IndexedRecordDef> {
        self.records.get(sig)
    }

    pub fn record_signatures(&self) -> impl Iterator<Item = &str> {
        self.records.keys().map(String::as_str)
    }

    /// Resolves an enum definition by `enum_ref`; Class A masking and clamping read `is_flags()`, `valid_flag_mask()`,
    /// `contains_value()` and `fallback_value()` off the result.
    pub fn enum_def(
        &self,
        enum_ref: &str,
    ) -> Option<&esp_authoring_core::plugin_runtime::SchemaEnumJson> {
        self.compiled.enum_def(enum_ref)
    }

    /// Record-header valid-flag mask for `sig`. `None` means no flag metadata was captured for this record; callers must
    /// not strip header bits (warn only), so a valid but unmodeled FO4 bit is never silently dropped. Permissive records
    /// (xEdit `(True,True)`) report `0xFFFF_FFFF`.
    pub fn header_flag_mask(&self, sig: &str) -> Option<u32> {
        self.compiled
            .record_def(sig)
            .and_then(|r| r.record_flags())
            .map(|rf| rf.valid_mask())
    }

    /// Full record-flag metadata for `sig` (strip()/invalid_bits()/permissive).
    pub fn record_flags(
        &self,
        sig: &str,
    ) -> Option<&esp_authoring_core::plugin_runtime::SchemaRecordFlagsJson> {
        self.compiled.record_def(sig).and_then(|r| r.record_flags())
    }

    /// The shared reference-target accessor (ref fixups pass 2 and the validator). `field_path` is the subrecord sig, or
    /// `"<SUB>.<field_id>"` for a field inside a struct codec.
    pub fn allowed_targets(
        &self,
        record_sig: &str,
        field_path: &str,
    ) -> Option<esp_authoring_core::plugin_runtime::RefTargetSpec<'_>> {
        self.compiled.allowed_targets(record_sig, field_path)
    }

    /// The shared enum-ref locator (enum analogue of `allowed_targets`): returns the `enum_ref` id for `enum_def` or
    /// `enum_def_at`.
    ///
    /// Scope-blind (see `esp_authoring_core`'s `enum_ref_at`): masking and clamping callers must use
    /// `enum_def_at_in_scope`.
    pub fn enum_ref_at(&self, record_sig: &str, field_path: &str) -> Option<&str> {
        self.compiled.enum_ref_at(record_sig, field_path)
    }

    pub fn enum_def_at(
        &self,
        record_sig: &str,
        field_path: &str,
    ) -> Option<&esp_authoring_core::plugin_runtime::SchemaEnumJson> {
        self.compiled.enum_def_at(record_sig, field_path)
    }

    /// Scope-aware `enum_def_at`; required for scope-overloaded subrecords (QUST.FNAM objectives vs aliases).
    pub fn enum_def_at_in_scope(
        &self,
        record_sig: &str,
        field_path: &str,
        scope: Option<&str>,
    ) -> Option<&esp_authoring_core::plugin_runtime::SchemaEnumJson> {
        self.compiled
            .enum_def_at_in_scope(record_sig, field_path, scope)
    }

    /// Authoritative compiled record def for `sig`. The conversion crate's own minimal `RecordDef` drops `enum_ref`, so
    /// the Class A masking pass walks this to enumerate enum-bearing paths and matches each against the decoded record by
    /// `id` or `display_label`.
    pub fn compiled_record_def(
        &self,
        sig: &str,
    ) -> Option<&esp_authoring_core::plugin_runtime::SchemaRecordJson> {
        self.compiled.record_def(sig)
    }

    /// Shared struct-field byte layout: each field of a `struct:`-codec subrecord with its byte offset/width, enum_ref and
    /// formlink_targets, keyed by "<SUB>.<field_id>". Class A masking, ref validation and the validator all iterate this,
    /// so they cover the same fields.
    pub fn struct_field_layout(
        &self,
        record_sig: &str,
        subrecord_sig: &str,
    ) -> Vec<esp_authoring_core::plugin_runtime::StructFieldInfo<'_>> {
        self.compiled.struct_field_layout(record_sig, subrecord_sig)
    }

    /// Union-aware struct-field layout. For a `record_form_version` union subrecord (e.g. EFSH.DNAM) the active variant,
    /// and so the field offsets and widths, depends on the record's form_version. Pass the ParsedRecord's `form_version`
    /// so the masking and validation walk targets the right variant's bytes; `None` falls back to the first variant.
    pub fn struct_field_layout_versioned(
        &self,
        record_sig: &str,
        subrecord_sig: &str,
        form_version: Option<u16>,
    ) -> Vec<esp_authoring_core::plugin_runtime::StructFieldInfo<'_>> {
        self.compiled
            .struct_field_layout_versioned(record_sig, subrecord_sig, form_version)
    }

    /// The shared flag-field enumerator: every flag-storage enum field in a record as (field_path, &SchemaEnumJson),
    /// flattening struct codecs. Class A and the validator iterate the same set; pair with `struct_field_layout` for each
    /// path's byte offset and width.
    pub fn iter_flag_fields(
        &self,
        record_sig: &str,
    ) -> Vec<(String, &esp_authoring_core::plugin_runtime::SchemaEnumJson)> {
        self.compiled.iter_flag_fields(record_sig)
    }

    /// xEdit `.SetRequired` for a subrecord; ref fixups use it to decide between stripping an optional subrecord and
    /// leaving it for NULL where required. `None` when the subrecord or record is not in the schema.
    pub fn subrecord_required(&self, record_sig: &str, subrecord_sig: &str) -> Option<bool> {
        let rec = self.compiled.record_def(record_sig)?;
        rec.subrecords
            .iter()
            .find(|s| s.id == subrecord_sig)
            .map(|s| s.required())
    }

    /// Obtains the parsed schema for `game`: the first call per game name deserializes the JSON, later calls return the
    /// cached `Arc`.
    ///
    /// Supported game names: `fo4`, `fo76`, `skyrimse`, `starfield`, `fnv`, `fo3`, `oblivion`.
    pub fn for_game(game: &str) -> Result<Arc<Self>, ConversionError> {
        static CACHE: OnceLock<Mutex<HashMap<String, Arc<AuthoringSchema>>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        {
            let guard = cache.lock().unwrap();
            if let Some(schema) = guard.get(game) {
                return Ok(schema.clone());
            }
        }
        // Deserialize outside the lock to avoid holding it during expensive JSON parse.
        let json = json_for_game(game).ok_or_else(|| ConversionError::Unsupported(format!("unsupported game: {game:?}")))?;
        let compiled = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str(game)?;
        let schema = Self::from_json(game, json, compiled)?;
        let mut guard = cache.lock().unwrap();
        // Another thread might have populated the cache while we were parsing.
        Ok(guard.entry(game.to_string()).or_insert(schema).clone())
    }
}

fn json_for_game(game: &str) -> Option<&'static str> {
    esp_authoring_core::schema_registry::schema_json_for_game(game)
}

/// FO4 record form version every conversion output record carries; target struct layouts resolve at it
/// (doc and reasoning: `conversion_native::fixups::remap_struct_internal_formids`).
pub const FO4_TARGET_FORM_VERSION: u16 = 131;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_membership_matches_normalizer_signature_sets() {
        use crate::ids::SubrecordSig;
        use std::collections::HashSet;

        for game in [
            "fo76", "fo4", "skyrimse", "fnv", "fo3", "starfield", "oblivion",
        ] {
            let schema = AuthoringSchema::for_game(game).unwrap();
            let mut candidates: HashSet<SubrecordSig> = schema
                .record_signatures()
                .flat_map(|signature| &schema.record_def(signature).unwrap().subrecords)
                .filter_map(|subrecord| SubrecordSig::from_str(&subrecord.id).ok())
                .collect();
            candidates.insert(SubrecordSig::from_str("ZZZZ").unwrap());
            for signature in schema.record_signatures() {
                let indexed = schema.record_lookup(signature).unwrap();
                let supported: HashSet<SubrecordSig> = indexed
                    .definition()
                    .subrecords
                    .iter()
                    .filter_map(|subrecord| SubrecordSig::from_str(&subrecord.id).ok())
                    .collect();
                for candidate in &candidates {
                    assert_eq!(
                        supported.contains(candidate),
                        indexed.subrecord_def(candidate.as_str()).is_some(),
                        "{game} {signature}.{}",
                        candidate.as_str(),
                    );
                }
            }
        }
    }

    #[test]
    fn indexed_subrecords_preserve_every_game_definition_and_first_match() {
        for game in [
            "fo76",
            "fo4",
            "skyrimse",
            "fnv",
            "fo3",
            "starfield",
            "oblivion",
        ] {
            let schema = AuthoringSchema::for_game(game).unwrap();
            for signature in schema.record_signatures() {
                let definition = schema.record_def(signature).unwrap();
                let indexed = schema.record_lookup(signature).unwrap();
                for subrecord in &definition.subrecords {
                    let old = definition.subrecord_def(&subrecord.id).unwrap();
                    let new = indexed.subrecord_def(&subrecord.id).unwrap();
                    assert!(
                        std::ptr::eq(old, new),
                        "{game} {signature}.{}",
                        subrecord.id
                    );
                }
                for missing in ["", "XYZ", "UNKNOWN", "\0\0\0\0"] {
                    assert_eq!(
                        definition.subrecord_def(missing).is_some(),
                        indexed.subrecord_def(missing).is_some()
                    );
                }
            }
            assert!(schema.record_lookup("UNKNOWN").is_none());
        }
        let definition: RecordDef = serde_json::from_value(serde_json::json!({
            "id":"TEST", "subrecords":[{"id":"TNAM","codec":"float32"},{"id":"TNAM","codec":"formid"},{"id":"FULL","localized":true}]
        })).unwrap();
        let indexed = IndexedRecordDef::new(definition);
        assert_eq!(
            indexed.subrecord_def("TNAM").unwrap().codec.as_deref(),
            Some("float32")
        );
        assert!(indexed.subrecord_def("FULL").unwrap().localized);
    }
}
