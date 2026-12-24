//! FO3/FNV terminal menu-row scripts -> FO4 terminal fragments.
//!
//! A row's item id is its 1-based `ITXT` position (`conv_rules_legacy`'s `rewrite_term_menu_rows`), which is the
//! `Fragment Index` FO4 looks up when the row runs.

use serde_json::Value;

use super::dialogue::{InfoFragmentProperty, decode_script_source};
use super::naming::terminal_fragment_name;
use super::quest::has_script_code;
use super::script_synthesizer::{PapyrusType, translate_fragment_body};
use super::TranslateError;

/// Source keys of a TERM's row notes that are not text, so FO4 cannot show them in the row.
pub const NON_TEXT_NOTES_KEY: &str = "__non_text_notes";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFragment {
    pub item_id: u16,
    pub function_name: String,
}

#[derive(Debug, Clone)]
pub struct TranslatedTerminal {
    pub source_form_key: String,
    pub fragment_class_name: String,
    pub fragment_psc_text: String,
    pub fragments: Vec<TerminalFragment>,
    pub fragment_properties: Vec<InfoFragmentProperty>,
    pub warnings: Vec<String>,
}

fn note_property_name(key: &str) -> String {
    format!("Note_{}", key.split(':').next().unwrap_or(key))
}

/// The row scripts of one TERM as a fragment script; `None` when no row has code or a note to hand over.
pub fn translate_terminal_record(record: &Value, mod_prefix: &str, source_form_key: &str) -> Result<Option<TranslatedTerminal>, TranslateError> {
    static SELF_REF: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\bSelf\b").unwrap());
    let non_text: Vec<&str> = record.get(NON_TEXT_NOTES_KEY).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let (mut item_id, mut bodies, mut properties, mut warnings) = (0u16, Vec::<(u16, String)>::new(), Vec::<InfoFragmentProperty>::new(), Vec::new());
    let mut append = |item_id: u16, line: String| match bodies.iter_mut().find(|(known, _)| *known == item_id) {
        Some((_, body)) => {
            body.push('\n');
            body.push_str(&line);
        }
        None => bodies.push((item_id, line)),
    };
    for field in record.get("fields").and_then(Value::as_array).into_iter().flatten() {
        let Some((signature, value)) = field.as_object().and_then(|object| object.iter().next()) else { continue };
        match signature.as_str() {
            "ITXT" => item_id = item_id.saturating_add(1),
            "SCTX" if item_id > 0 => {
                let source = decode_script_source(value)?;
                if !has_script_code(&source) {
                    continue;
                }
                let translated = translate_fragment_body(&source, record, mod_prefix, source_form_key, PapyrusType::ObjectReference);
                if translated.losses > 0 {
                    warnings.push(format!("TERM {source_form_key} row {item_id}: {} statement(s) unconverted", translated.losses));
                }
                for property in translated.properties {
                    if !properties.iter().any(|known| known.name.eq_ignore_ascii_case(&property.papyrus_name)) {
                        properties.push(InfoFragmentProperty { name: property.papyrus_name, papyrus_type: property.papyrus_type, source_form_key: property.source_form_key });
                    }
                }
                append(item_id, SELF_REF.replace_all(&translated.body, "akTerminalRef").into_owned());
            }
            "INAM" if item_id > 0 => {
                let Some(key) = value.as_str().filter(|key| non_text.iter().any(|note| note.eq_ignore_ascii_case(key))) else { continue };
                let name = note_property_name(key);
                if !properties.iter().any(|known| known.name.eq_ignore_ascii_case(&name)) {
                    properties.push(InfoFragmentProperty { name: name.clone(), papyrus_type: "Holotape".to_string(), source_form_key: key.to_string() });
                }
                append(item_id, format!("Game.GetPlayer().AddItem({name})"));
            }
            _ => {}
        }
    }
    if bodies.is_empty() {
        return Ok(None);
    }
    let short_form_id = source_form_key.split(':').next().unwrap_or(source_form_key);
    let class_name = terminal_fragment_name(mod_prefix, short_form_id);
    let mut psc = format!("ScriptName {class_name} extends Terminal Hidden Const\n\n");
    for property in &properties {
        psc.push_str(&format!("{} Property {} Auto Const\n", property.papyrus_type, property.name));
    }
    let mut fragments = Vec::with_capacity(bodies.len());
    for (item_id, body) in &bodies {
        let function_name = format!("Fragment_Terminal_{item_id:02}");
        psc.push_str(&format!("\nFunction {function_name}(ObjectReference akTerminalRef)\n"));
        for line in body.lines().filter(|line| !line.trim().is_empty()) {
            psc.push_str(&format!("    {}\n", line.trim_start()));
        }
        psc.push_str("EndFunction\n");
        fragments.push(TerminalFragment { item_id: *item_id, function_name });
    }
    Ok(Some(TranslatedTerminal {
        source_form_key: source_form_key.to_string(),
        fragment_class_name: class_name,
        fragment_psc_text: psc,
        fragments,
        fragment_properties: properties,
        warnings,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(fields: Value) -> Value {
        json!({"eid": "T", "fields": fields, "__source_form_symbols": {}, "__mapped_form_keys": {}})
    }

    #[test]
    fn row_scripts_become_fragments_indexed_by_row() {
        let term = record(json!([
            {"ITXT": "Read"}, {"RNAM": "text"},
            {"ITXT": "Disengage Lock"}, {"SCHR": null},
            {"SCTX": "ref myLink\r\nset myLink to getLinkedRef\r\nmyLink.unlock"},
        ]));
        let out = translate_terminal_record(&term, "B21", "064B87:FalloutNV.esm").unwrap().unwrap();
        assert_eq!(out.fragment_class_name, "TERM_B21_064B87");
        assert_eq!(out.fragments, [TerminalFragment { item_id: 2, function_name: "Fragment_Terminal_02".into() }]);
        let psc = out.fragment_psc_text;
        assert!(psc.contains("extends Terminal Hidden Const"), "{psc}");
        assert!(psc.contains("Function Fragment_Terminal_02(ObjectReference akTerminalRef)"), "{psc}");
        assert!(psc.contains("akTerminalRef.GetLinkedRef("), "{psc}");
        assert!(psc.to_ascii_lowercase().contains(".unlock("), "{psc}");
        assert!(!psc.contains("B21 unconverted"), "{psc}");

        {
            let mut term = record(json!([{"ITXT": "a"}, {"INAM": "000AAA:FalloutNV.esm"}, {"ITXT": "b"}, {"INAM": "000BBB:FalloutNV.esm"}]));
            term[NON_TEXT_NOTES_KEY] = json!(["000BBB:FalloutNV.esm"]);
            let out = translate_terminal_record(&term, "B21", "000901:FalloutNV.esm").unwrap().unwrap();
            assert_eq!(out.fragments[0].item_id, 2);
            assert_eq!(out.fragment_properties[0].source_form_key, "000BBB:FalloutNV.esm");
            assert_eq!(out.fragment_properties[0].papyrus_type, "Holotape");
            assert!(out.fragment_psc_text.contains("Game.GetPlayer().AddItem(Note_000BBB)"));
        }
    }
}
