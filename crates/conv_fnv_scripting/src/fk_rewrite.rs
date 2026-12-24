//! Rewrites every FormKey in a synthesizer payload (QUST, INFO, SCEN or re-emitted DIAL) through the active
//! `FormKeyMapper`: bare `"OBJID:Plugin.esm"` strings are replaced with the mapped target FormKey, and canonical-ref
//! dicts (`{"reference": {"plugin": ..., "object_id": ...}}`) get `reference` replaced in place with siblings kept.
//! Unmapped references pass through. SCEN payloads also drop any `PNAM` whose FormKey did not remap into a target plugin.
//!
//! `insert_authoring_record_value` resolves refs into master plugins but not into records translated earlier in the
//! same run, which get fresh local ids in the output plugin, so payloads are rewritten before insertion.

use serde_json::{Map, Value};

use crate::formkey_mapper::FormKeyMapper;
use crate::ids::FormKey;

/// Rewrites every FormKey reference in `payload` in place and returns how many were rewritten.
pub fn rewrite_payload_formkeys(payload: &mut Value, mapper: &FormKeyMapper) -> u32 {
    let mut counter = 0u32;
    rewrite_value(payload, mapper, &mut counter);
    counter
}

/// Drops any `PNAM` (parent-scene) reference that did not remap to a target plugin. No-op without a `fields` array or
/// PNAM entries.
pub fn drop_unmapped_scene_parent(payload: &mut Value, mapper: &FormKeyMapper) -> u32 {
    let fields = match payload
        .as_object_mut()
        .and_then(|m| m.get_mut("fields"))
        .and_then(|v| v.as_array_mut())
    {
        Some(arr) => arr,
        None => return 0,
    };

    let target_plugin_syms = collect_target_plugin_syms(mapper);
    let mut dropped: u32 = 0;
    fields.retain(|entry| {
        let obj = match entry.as_object() {
            Some(o) if o.len() == 1 => o,
            _ => return true,
        };
        let key = obj.keys().next().map(String::as_str).unwrap_or("");
        if key != "PNAM" {
            return true;
        }
        let value = match obj.get("PNAM").and_then(|v| v.as_str()) {
            Some(s) => s,
            None => return true,
        };
        if let Some(target_plugin) = plugin_from_fk_str(value) {
            if target_plugin_syms.iter().any(|p| p == target_plugin) {
                return true;
            }
        }
        dropped += 1;
        false
    });
    dropped
}

/// Drops each optional `sig` link that is null, maps to null, or points into `source_plugin` without a mapping (run
/// before the rewrite). The merged source and the output share a plugin name, so an unmapped link would encode as a
/// dangling output id. A user mod's links into its base masters map to null when the converted base dropped the record.
pub fn drop_unmapped_source_links(payload: &mut Value, sig: &str, source_plugin: &str, mapper: &FormKeyMapper) -> u32 {
    let Some(fields) = payload.get_mut("fields").and_then(Value::as_array_mut) else { return 0 };
    let before = fields.len();
    fields.retain(|field| {
        let Some(value) = field.get(sig) else { return true };
        if value.as_u64() == Some(0) {
            return false;
        }
        let Some(inner) = value.get("reference").and_then(Value::as_object) else { return true };
        let (Some(plugin), Some(object_id)) = (inner.get("plugin").and_then(Value::as_str), inner.get("object_id").and_then(Value::as_str)) else { return true };
        if is_null_object_id(object_id) {
            return false;
        }
        match parse_obj_plugin(object_id, plugin, mapper).and_then(|fk| mapper.lookup(fk)) {
            Some(target) => target.local != 0,
            None => !plugin.eq_ignore_ascii_case(source_plugin),
        }
    });
    (before - fields.len()) as u32
}

/// Clears each TRDA `sound_file` that names an unconverted source-plugin sound; returns how many were cleared.
pub fn drop_unmapped_response_sounds(payload: &mut Value, source_plugin: &str, mapper: &FormKeyMapper) -> u32 {
    let Some(fields) = payload.get_mut("fields").and_then(Value::as_array_mut) else { return 0 };
    let mut dropped = 0;
    for trda in fields.iter_mut().filter_map(|field| field.get_mut("TRDA").and_then(Value::as_object_mut)) {
        let Some(inner) = trda.get("sound_file").and_then(|sound| sound.get("reference")).and_then(Value::as_object) else { continue };
        let (Some(plugin), Some(object_id)) = (inner.get("plugin").and_then(Value::as_str), inner.get("object_id").and_then(Value::as_str)) else { continue };
        let mapped = parse_obj_plugin(object_id, plugin, mapper).and_then(|fk| mapper.lookup(fk));
        if mapped.is_some_and(|target| target.local == 0) || (mapped.is_none() && plugin.eq_ignore_ascii_case(source_plugin)) {
            trda.remove("sound_file");
            dropped += 1;
        }
    }
    dropped
}

fn rewrite_value(value: &mut Value, mapper: &FormKeyMapper, counter: &mut u32) {
    match value {
        Value::String(s) => {
            if let Some(new_s) = remap_fk_string(s, mapper) {
                *s = new_s;
                *counter += 1;
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_value(item, mapper, counter);
            }
        }
        Value::Object(map) => {
            if let Some(new_inner) = remap_canonical_ref(map, mapper) {
                if let Some(slot) = map.get_mut("reference") {
                    *slot = Value::Object(new_inner);
                    *counter += 1;
                }
                // Sibling keys of `reference` are still rewritten.
                for (k, v) in map.iter_mut() {
                    if k == "reference" {
                        continue;
                    }
                    rewrite_value(v, mapper, counter);
                }
                return;
            }
            for v in map.values_mut() {
                rewrite_value(v, mapper, counter);
            }
        }
        _ => {}
    }
}

fn remap_fk_string(s: &str, mapper: &FormKeyMapper) -> Option<String> {
    if !looks_like_fk(s) {
        return None;
    }
    let source_fk = parse_colon_fk(s, mapper)?;
    let mapped = mapper.lookup(source_fk)?;
    if mapped == source_fk {
        return None; // identity mapping, no change.
    }
    Some(render_colon_fk(mapped, mapper))
}

fn remap_canonical_ref(
    map: &Map<String, Value>,
    mapper: &FormKeyMapper,
) -> Option<Map<String, Value>> {
    let inner = map.get("reference")?.as_object()?;
    let plugin = inner.get("plugin")?.as_str()?;
    let object_id_raw = inner.get("object_id")?;
    let object_id = match object_id_raw {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    if is_null_object_id(&object_id) {
        return None;
    }
    let source_fk = parse_obj_plugin(&object_id, plugin, mapper)?;
    let mapped = mapper.lookup(source_fk)?;
    if mapped == source_fk {
        return None;
    }
    let target_plugin = mapper.interner.resolve(mapped.plugin)?.to_string();
    let mut new_inner = Map::new();
    new_inner.insert("plugin".to_string(), Value::String(target_plugin));
    new_inner.insert(
        "object_id".to_string(),
        Value::String(format!("{:06X}", mapped.local)),
    );
    Some(new_inner)
}

/// Accepts 1-8 hex digits (the authoring layer sometimes renders full 8-digit ids); a false positive just finds no
/// mapping.
fn looks_like_fk(s: &str) -> bool {
    let (hex, plugin) = match s.split_once(':') {
        Some(pair) => pair,
        None => return false,
    };
    if hex.is_empty() || hex.len() > 8 {
        return false;
    }
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    let lc = plugin.to_ascii_lowercase();
    lc.ends_with(".esm") || lc.ends_with(".esp") || lc.ends_with(".esl")
}

fn parse_colon_fk(s: &str, mapper: &FormKeyMapper) -> Option<FormKey> {
    let (hex, plugin) = s.split_once(':')?;
    parse_obj_plugin(hex, plugin, mapper)
}

fn parse_obj_plugin(hex: &str, plugin: &str, mapper: &FormKeyMapper) -> Option<FormKey> {
    let trimmed_plugin = plugin.trim();
    if trimmed_plugin.is_empty() {
        return None;
    }
    let local = u32::from_str_radix(hex.trim(), 16).ok()?;
    // Read-only lookup: a plugin the interner has not seen cannot be in the mapper's source_to_target table.
    let plugin_sym = mapper.interner.get(trimmed_plugin)?;
    Some(FormKey {
        local,
        plugin: plugin_sym,
    })
}

fn render_colon_fk(fk: FormKey, mapper: &FormKeyMapper) -> String {
    let plugin = mapper.interner.resolve(fk.plugin).unwrap_or("<unknown>");
    format!("{:06X}:{}", fk.local, plugin)
}

/// All-zero object IDs are null sentinels.
fn is_null_object_id(s: &str) -> bool {
    s.trim().trim_start_matches('0').is_empty()
}

fn plugin_from_fk_str(s: &str) -> Option<&str> {
    let (_, plugin) = s.split_once(':')?;
    let trimmed = plugin.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn collect_target_plugin_syms(mapper: &FormKeyMapper) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_src, tgt) in mapper.source_to_target_iter() {
        if let Some(name) = mapper.interner.resolve(tgt.plugin) {
            let owned = name.to_string();
            if !out.contains(&owned) {
                out.push(owned);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formkey_mapper::{FormKeyMapper, MapperOptions};
    use crate::ids::{FormKey, SigCode};
    use crate::sym::{StringInterner, Sym};
    use serde_json::json;

    fn mapper_with_mapping<'a>(
        interner: &'a mut StringInterner,
        source: (u32, &str),
        target: (u32, &str),
    ) -> FormKeyMapper<'a> {
        let src_plugin = interner.intern(source.1);
        let tgt_plugin = interner.intern(target.1);
        let src_fk = FormKey {
            local: source.0,
            plugin: src_plugin,
        };
        let tgt_fk = FormKey {
            local: target.0,
            plugin: tgt_plugin,
        };
        let mut mapper = FormKeyMapper::new(
            std::iter::empty::<(Sym, FormKey, SigCode)>(),
            MapperOptions::default(),
            interner,
        );
        mapper.add_mapping(src_fk, tgt_fk);
        mapper
    }

    #[test]
    fn looks_like_fk_accepts_only_canonical_shape() {
        {
            assert!(looks_like_fk("001234:FNV.esm"));
            assert!(looks_like_fk("AB:Plugin.esp"));
            assert!(looks_like_fk("0001:My.esl"));
        }
        {
            assert!(!looks_like_fk(""));
            assert!(!looks_like_fk("not-an-fk"));
            assert!(!looks_like_fk("123:NoExtension"));
            assert!(!looks_like_fk("XYZ:Plugin.esm"));
            assert!(!looks_like_fk("123456789:Plugin.esm"));
        }
    }

    #[test]
    fn rewrite_string_fk_replaces_only_mapped_fk_strings() {
        {
            let mut interner = StringInterner::new();
            let mapper =
                mapper_with_mapping(&mut interner, (0x100, "FNV.esm"), (0x800, "Output.esp"));

            let mut payload = json!({
                "form_id": "000100",
                "fields": [
                    { "QNAM": "000100:FNV.esm" },
                ]
            });
            let n = rewrite_payload_formkeys(&mut payload, &mapper);
            assert_eq!(n, 1);
            assert_eq!(
                payload["fields"][0]["QNAM"].as_str().unwrap(),
                "000800:Output.esp"
            );
        }
        {
            let mut interner = StringInterner::new();
            let _src_plugin_intern = interner.intern("FNV.esm");
            let mapper = FormKeyMapper::new(
                std::iter::empty::<(Sym, FormKey, SigCode)>(),
                MapperOptions::default(),
                &mut interner,
            );

            let mut payload = json!({ "QNAM": "000100:FNV.esm" });
            let n = rewrite_payload_formkeys(&mut payload, &mapper);
            assert_eq!(n, 0);
            assert_eq!(payload["QNAM"].as_str().unwrap(), "000100:FNV.esm");
        }
        {
            let mut interner = StringInterner::new();
            let mapper = FormKeyMapper::new(
                std::iter::empty::<(Sym, FormKey, SigCode)>(),
                MapperOptions::default(),
                &mut interner,
            );
            let mut payload = json!({ "eid": "MyEditorID", "note": "no FK here" });
            let n = rewrite_payload_formkeys(&mut payload, &mapper);
            assert_eq!(n, 0);
            assert_eq!(payload["eid"].as_str().unwrap(), "MyEditorID");
        }

        {
            let mut interner = StringInterner::new();
            let mapper = mapper_with_mapping(&mut interner, (0x100, "FNV.esm"), (0x800, "Output.esp"));

            let mut payload = json!({
                "fields": [
                    { "Conditions": [
                        { "CTDA": { "form_id": "000100:FNV.esm", "value": 1.0 } },
                        { "CTDA": "000100:FNV.esm" },
                    ]},
                ]
            });
            let n = rewrite_payload_formkeys(&mut payload, &mapper);
            assert_eq!(n, 2);
            assert_eq!(
                payload["fields"][0]["Conditions"][0]["CTDA"]["form_id"]
                    .as_str()
                    .unwrap(),
                "000800:Output.esp"
            );
            assert_eq!(
                payload["fields"][0]["Conditions"][1]["CTDA"]
                    .as_str()
                    .unwrap(),
                "000800:Output.esp"
            );
        }
    }

    #[test]
    fn rewrite_canonical_ref_replaces_inner_keys_and_preserves_siblings() {
        {
            let mut interner = StringInterner::new();
            let mapper =
                mapper_with_mapping(&mut interner, (0x100, "FNV.esm"), (0x800, "Output.esp"));

            let mut payload = json!({
                "fields": [
                    {
                        "QNAM": {
                            "reference": {
                                "plugin": "FNV.esm",
                                "object_id": "000100"
                            }
                        }
                    }
                ]
            });
            let n = rewrite_payload_formkeys(&mut payload, &mapper);
            assert_eq!(n, 1);
            let ref_inner = &payload["fields"][0]["QNAM"]["reference"];
            assert_eq!(ref_inner["plugin"].as_str().unwrap(), "Output.esp");
            assert_eq!(ref_inner["object_id"].as_str().unwrap(), "000800");
        }
        {
            let mut interner = StringInterner::new();
            let mapper =
                mapper_with_mapping(&mut interner, (0x100, "FNV.esm"), (0x800, "Output.esp"));

            let mut payload = json!({
                "QNAM": {
                    "reference": {"plugin": "FNV.esm", "object_id": "000100"},
                    "_comment": "preserved"
                }
            });
            rewrite_payload_formkeys(&mut payload, &mapper);
            assert_eq!(payload["QNAM"]["_comment"].as_str().unwrap(), "preserved");
            assert_eq!(
                payload["QNAM"]["reference"]["plugin"].as_str().unwrap(),
                "Output.esp"
            );
        }
        {
            let mut interner = StringInterner::new();
            let mapper =
                mapper_with_mapping(&mut interner, (0x100, "FNV.esm"), (0x800, "Output.esp"));

            let mut payload = json!({
                "QNAM": {"reference": {"plugin": "FNV.esm", "object_id": "000000"}}
            });
            let n = rewrite_payload_formkeys(&mut payload, &mapper);
            assert_eq!(n, 0); // null FK never matches
        }
    }

    #[test]
    fn unmapped_source_links_and_response_sounds_are_dropped() {
        let mut interner = StringInterner::new();
        interner.intern("Fallout4.esm");
        let mapper = mapper_with_mapping(&mut interner, (0x123, "FalloutNV.esm"), (0x900, "FalloutNV.esm"));
        let link = |plugin: &str, id: &str| json!({ "SNAM": { "reference": { "plugin": plugin, "object_id": id } } });
        let mut payload = json!({ "fields": [link("FalloutNV.esm", "000123"), link("FalloutNV.esm", "075236"), link("Fallout4.esm", "000456"), { "SNAM": 0 }] });
        assert_eq!(drop_unmapped_source_links(&mut payload, "SNAM", "FalloutNV.esm", &mapper), 2);
        assert_eq!(payload["fields"], json!([link("FalloutNV.esm", "000123"), link("Fallout4.esm", "000456")]));

        {
            let mut interner = StringInterner::new();
            interner.intern("The Frontier.esm");
            let (source, base) = (interner.intern("FalloutNV.esm"), interner.intern("FNV.esm"));
            let mut mapper = mapper_with_mapping(&mut interner, (0x024274, "FalloutNV.esm"), (0, "__null__"));
            mapper.add_mapping(FormKey { local: 0x0155A9, plugin: source }, FormKey { local: 0x0155A9, plugin: base });
            let link = |sig: &str, id: &str| json!({ sig: { "reference": { "plugin": "FalloutNV.esm", "object_id": id } } });
            let mut payload = json!({ "fields": [link("SNAM", "024274"), link("LNAM", "0155A9")] });
            assert_eq!(drop_unmapped_source_links(&mut payload, "SNAM", "The Frontier.esm", &mapper), 1);
            assert_eq!(drop_unmapped_source_links(&mut payload, "LNAM", "The Frontier.esm", &mapper), 0);
            assert_eq!(payload["fields"], json!([link("LNAM", "0155A9")]));
        }

        {
            let mut interner = StringInterner::new();
            let mapper = mapper_with_mapping(&mut interner, (0x123, "FalloutNV.esm"), (0x900, "FalloutNV.esm"));
            let trda = |id: &str| json!({ "TRDA": { "response_number": 1, "sound_file": { "reference": { "plugin": "FalloutNV.esm", "object_id": id } } } });
            let mut payload = json!({ "fields": [trda("000123"), trda("237E24")] });
            assert_eq!(drop_unmapped_response_sounds(&mut payload, "FalloutNV.esm", &mapper), 1);
            assert_eq!(payload["fields"], json!([trda("000123"), { "TRDA": { "response_number": 1 } }]));
        }
    }

    #[test]
    fn drop_pnam_removes_only_source_plugin_refs() {
        {
            let mut interner = StringInterner::new();
            let mapper =
                mapper_with_mapping(&mut interner, (0x100, "FNV.esm"), (0x800, "Output.esp"));

            let mut payload = json!({
                "fields": [
                    { "EDID": "SceneA" },
                    { "PNAM": "000800:Output.esp" },  // already on the target plugin
                ]
            });
            let dropped = drop_unmapped_scene_parent(&mut payload, &mapper);
            assert_eq!(dropped, 0);
            let pnam = payload["fields"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f.as_object().unwrap().contains_key("PNAM"));
            assert!(pnam.is_some(), "PNAM should be preserved");
        }
        {
            let mut interner = StringInterner::new();
            let mapper =
                mapper_with_mapping(&mut interner, (0x100, "FNV.esm"), (0x800, "Output.esp"));

            let mut payload = json!({
                "fields": [
                    { "EDID": "SceneA" },
                    { "PNAM": "000100:FNV.esm" },  // source plugin: dropped
                ]
            });
            let dropped = drop_unmapped_scene_parent(&mut payload, &mapper);
            assert_eq!(dropped, 1);
            let pnam_left = payload["fields"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f.as_object().unwrap().contains_key("PNAM"));
            assert!(!pnam_left, "PNAM should have been dropped");
        }
        {
            let mut interner = StringInterner::new();
            let mapper = FormKeyMapper::new(
                std::iter::empty::<(Sym, FormKey, SigCode)>(),
                MapperOptions::default(),
                &mut interner,
            );
            let mut payload = json!({ "form_id": "000100" });
            let dropped = drop_unmapped_scene_parent(&mut payload, &mapper);
            assert_eq!(dropped, 0);
        }
    }
}
