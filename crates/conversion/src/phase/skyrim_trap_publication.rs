use conv_core::error::ConversionError;
use super::{PhaseCtx, PhaseError};
use conv_legacy_model::ids::SigCode;
use crate::skyrimse_fo4_runtime::creature_attack_scripts;
use crate::game::Game;

pub(super) fn publish_trap_scripts(ctx: &PhaseCtx<'_>) -> Result<u32, PhaseError> {
    if ctx.run.source != Game::SkyrimSe || ctx.run.target != Game::Fo4 {
        return Ok(0);
    }
    let mut names = std::collections::BTreeSet::new();
    for key in crate::source_read::iter_form_keys_of_sig(
        ctx.run.target_handle_id,
        SigCode(*b"ACTI"),
        &ctx.run.interner,
    )
    .map_err(|error| PhaseError::Internal(error.to_string()))?
    {
        let record = ctx
            .run
            .read_target_record_if_available(key)
            .map_err(|error| PhaseError::Internal(error.to_string()))?
            .ok_or_else(|| {
                PhaseError::Internal(format!(
                    "missing converted trap {}",
                    key.format(&ctx.run.interner)
                ))
            })?;
        let required = creature_attack_scripts::traps::required_target_scripts(&record)
            .map_err(|error| PhaseError::Internal(error.to_string()))?;
        if !required.is_empty() {
            validate_trap_dependencies(ctx, &record).map_err(|error| PhaseError::Internal(error.to_string()))?;
            names.extend(required);
        }
    }
    if names.is_empty() {
        return Ok(0);
    }
    let staging_root = ctx.mod_path.join(".bacup/skyrim_trap_scripts");
    let headers = crate::script_headers::prepare_headers(
        ctx.target_extracted_dir,
        ctx.target_data_dir,
        &staging_root,
        ctx.params
            .get("bundled_corpus_root")
            .and_then(serde_json::Value::as_str)
            .map(std::path::Path::new),
        ctx.run.target_assets.as_deref(),
        "fo4",
    )
    .map_err(|error| PhaseError::Internal(error.to_string()))?;
    if headers.import_roots.is_empty() {
        return Err(PhaseError::Internal(
            "Skyrim trap conversion requires Fallout 4 Papyrus headers".into(),
        ));
    }
    let imports = headers
        .import_roots
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let flags = headers
        .flags_file
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let artifacts = creature_attack_scripts::stage_attack_scripts(
        &names,
        ctx.source_extracted_dir,
        &staging_root,
        &imports,
        flags.as_deref(),
    )
    .map_err(|error| PhaseError::Internal(error.to_string()))?;
    creature_attack_scripts::publish_attack_scripts(&staging_root, ctx.mod_path)
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    Ok((artifacts.len() * 2) as u32)
}

fn validate_trap_dependencies(
    ctx: &PhaseCtx<'_>,
    target: &conv_legacy_model::record::Record,
) -> Result<(), ConversionError> {
    let run = &ctx.run;
    let mappings = &run
        .mapper_state
        .as_ref()
        .ok_or(ConversionError::InvalidData("trap scripts require source mappings".into()))?
        .source_to_target;
    let source_key = mappings
        .iter()
        .find_map(|(source, mapped)| (*mapped == target.form_key).then_some(*source))
        .ok_or_else(|| {
            ConversionError::InvalidData(format!(
                "converted trap {} has no source mapping",
                target.form_key.format(&run.interner)
            ))
        })?;
    let source = crate::source_read::read_record_relayout_by_form_key(
        run.source_handle_id,
        &source_key,
        &run.schema_source,
        &run.interner,
        None,
    ).map_err(ConversionError::external)?;
    let (source_plugin, source_masters) =
        crate::source_read::plugin_context_for_handle(run.source_handle_id).map_err(ConversionError::external)?;
    let (target_plugin, target_masters) =
        crate::source_read::plugin_context_for_handle(run.target_handle_id).map_err(ConversionError::external)?;
    let payload = |record: &conv_legacy_model::record::Record, plugin: &str, masters: &[String]| {
        let bytes = record
            .fields
            .iter()
            .find_map(|field| match (&field.sig.0, &field.value) {
                (b"VMAD", conv_legacy_model::record::FieldValue::Bytes(bytes)) => Some(bytes),
                _ => None,
            })
            .ok_or(ConversionError::Missing("trap VMAD is missing".into()))?;
        esp_authoring_core::plugin_runtime::authoring::authoring_serialize::compact_vmad_payload_json(bytes, masters, plugin, Some("ACTI"))
            .ok_or(ConversionError::InvalidData("cannot decode trap properties".into()))
    };
    let source_payload = payload(&source, &source_plugin, &source_masters)?;
    let target_payload = payload(target, &target_plugin, &target_masters)?;
    creature_attack_scripts::traps::validate_properties(
        &source_payload,
        &target_payload,
        &mut |key| {
            // validate_properties speaks the VMAD payload's `local:plugin`; FormKey text is `local@plugin`.
            let source = conv_legacy_model::ids::FormKey::parse(&key.replacen(':', "@", 1), &run.interner)?;
            let mapped = *mappings
                .get(&source)
                .ok_or_else(|| ConversionError::InvalidData(format!("unmapped trap dependency {key}")))?;
            let record = run
                .read_target_record_if_available(mapped).map_err(ConversionError::external)?
                .ok_or_else(|| ConversionError::InvalidData(format!(
                    "trap dependency {key} was not emitted as {}",
                    mapped.format(&run.interner)
                )))?;
            Ok(bound_form(&record).format(&run.interner).replacen('@', ":", 1))
        },
    )
}

/// The form a script property naming `record` holds: record translation binds a SOUN's descriptor instead of the SOUN.
fn bound_form(record: &conv_legacy_model::record::Record) -> conv_legacy_model::ids::FormKey {
    use conv_legacy_model::record::FieldValue;
    if record.sig.0 != *b"SOUN" {
        return record.form_key;
    }
    record.fields.iter()
        .find_map(|field| match (&field.sig.0, &field.value) {
            (b"SDSC", FieldValue::FormKey(key)) if key.local != 0 => Some(*key),
            _ => None,
        })
        .unwrap_or(record.form_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::{FormKey, SubrecordSig};
    use conv_legacy_model::record::{FieldEntry, FieldValue, Record};

    #[test]
    fn a_trap_sound_property_is_expected_to_hold_the_descriptor() {
        let plugin = conv_legacy_model::sym::StringInterner::new().intern("Skyrim.esm");
        let key = |local| FormKey { plugin, local };
        let record = |sig: &[u8; 4], descriptor| {
            let mut record = Record::new(SigCode(*sig), key(0x0EBC27));
            record.fields.push(FieldEntry { sig: SubrecordSig(*b"SDSC"), value: FieldValue::FormKey(key(descriptor)) });
            record
        };
        assert_eq!(bound_form(&record(b"SOUN", 0x0EBC26)), key(0x0EBC26));
        assert_eq!(bound_form(&record(b"SOUN", 0)), key(0x0EBC27), "no descriptor: the SOUN stays");
        assert_eq!(bound_form(&record(b"MGEF", 0x0EBC26)), key(0x0EBC27));
    }
}
