//! Schema-driven struct-codec facade for conversion fixups. `struct:` subrecords decode through `source_read.rs` as
//! raw `FieldValue::Bytes`; [`decode_subrecord`] turns one into a name-keyed `serde_json::Value`. Decode only:
//! encoding would need `NativeImportContext` mutations (master growth, localized-string allocation) written back.

use crate::fixups::FixupError;
use conv_legacy_model::ids::{SigCode, SubrecordSig};
use esp_authoring_core::plugin_runtime::authoring::authoring_serialize::{
    compact_subrecord_to_json, schema_subrecord_to_decode_spec,
};
use esp_authoring_core::plugin_runtime::{
    LocalizedStringsState, compiled_schema_for_game, plugin_handle_store_ref, schema_record_spec,
    schema_subrecord_spec,
};

/// Decodes a subrecord payload into a name-keyed `serde_json::Value`; `handle_id` selects the masters, name and
/// strings for FormID and lstring resolution. Errors with `HandleError` for an unknown handle, or `SchemaError` when
/// the plugin has no recorded game, the schema lacks the record/subrecord def, or the codec is not a decodable struct.
pub fn decode_subrecord(
    handle_id: u64,
    record_sig: SigCode,
    subrec_sig: SubrecordSig,
    data: &[u8],
) -> Result<serde_json::Value, FixupError> {
    let (plugin_name, game_opt, masters, strings) = snapshot_plugin_state(handle_id)?;

    let game = game_opt.ok_or_else(|| {
        FixupError::SchemaError(format!(
            "plugin handle {handle_id} has no recorded game; cannot decode {}.{}",
            record_sig.as_str(),
            subrec_sig.as_str()
        ))
    })?;

    let compiled = compiled_schema_for_game(game.as_str())
        .map_err(|e| FixupError::SchemaError(format!("compiled_schema_for_game({game}): {e}")))?;

    let record_spec = schema_record_spec(&compiled, record_sig.as_str()).ok_or_else(|| {
        FixupError::SchemaError(format!(
            "no record_spec for {} in game {game}",
            record_sig.as_str()
        ))
    })?;

    let sub_spec = schema_subrecord_spec(record_spec, subrec_sig.as_str(), 0).ok_or_else(|| {
        FixupError::SchemaError(format!(
            "no subrecord_spec for {}.{} in game {game}",
            record_sig.as_str(),
            subrec_sig.as_str()
        ))
    })?;

    let decode_spec = schema_subrecord_to_decode_spec(sub_spec, &compiled).ok_or_else(|| {
        FixupError::SchemaError(format!(
            "schema_subrecord_to_decode_spec returned None for {}.{} (kind={}, codec={:?})",
            record_sig.as_str(),
            subrec_sig.as_str(),
            sub_spec.kind,
            sub_spec.codec
        ))
    })?;

    let value = compact_subrecord_to_json(
        data,
        Some(&decode_spec),
        Some((sub_spec, &compiled)),
        &strings,
        &masters,
        plugin_name.as_str(),
        None,
        None,
        None,
    );

    Ok(value)
}

/// The fields map of a decoded JSON object; `None` for a scalar, array, or raw-only wrapper (`{"value": ..., "raw_hex": ...}`).
pub fn decoded_field_object(
    value: serde_json::Value,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    match value {
        serde_json::Value::Object(map) => Some(map),
        _ => None,
    }
}

/// Snapshots `(plugin_name, game, masters, strings)` so the plugin lock is not held through the expensive decode.
fn snapshot_plugin_state(
    handle_id: u64,
) -> Result<(String, Option<String>, Vec<String>, LocalizedStringsState), FixupError> {
    let store = plugin_handle_store_ref()
        .lock()
        .map_err(|e| FixupError::HandleError(format!("plugin handle store poisoned: {e}")))?;
    let slot = store
        .get(&handle_id)
        .ok_or_else(|| FixupError::HandleError(format!("no plugin handle: {handle_id}")))?;
    Ok((
        slot.parsed.plugin_name.clone(),
        slot.parsed.game.clone(),
        slot.parsed.header.masters.clone(),
        slot.strings_ref().clone(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::{SigCode, SubrecordSig};

    /// Closes the plugin handle on drop, so cleanup runs even when an assertion fails.
    struct CloseOnDrop(u64);
    impl Drop for CloseOnDrop {
        fn drop(&mut self) {
            esp_authoring_core::plugin_runtime::plugin_handle_close_native(self.0);
        }
    }

    #[test]
    fn decode_unknown_record_sig_returns_schema_error() {
        let handle_id =
            esp_authoring_core::plugin_runtime::plugin_handle_new_native("Output.esp", Some("fo4"))
                .expect("create handle");
        let _guard = CloseOnDrop(handle_id);

        let bogus_record = SigCode::from_str("XXXX").unwrap();
        let dnam = SubrecordSig::from_str("DNAM").unwrap();
        let result = decode_subrecord(handle_id, bogus_record, dnam, &[0u8; 16]);
        match result {
            Err(FixupError::SchemaError(msg)) => {
                assert!(msg.contains("XXXX"), "msg should mention sig: {msg}");
            }
            other => panic!("expected SchemaError, got {other:?}"),
        }
    }

    /// FACT.XNAM (`struct:I,i,I`, 12 bytes) is `repeatable`; this decodes a single per-entry payload.
    #[test]
    fn decode_fact_xnam_relations_e2e() {
        let handle_id =
            esp_authoring_core::plugin_runtime::plugin_handle_new_native("Output.esp", Some("fo4"))
                .expect("create handle");
        let _guard = CloseOnDrop(handle_id);

        let mut data = vec![0u8; 12];
        data[0..4].copy_from_slice(&0x00_001234u32.to_le_bytes()); // faction (formid)
        data[4..8].copy_from_slice(&(-7i32).to_le_bytes()); // modifier (i32)
        data[8..12].copy_from_slice(&2u32.to_le_bytes()); // group_combat_reaction (u32)

        let record_sig = SigCode::from_str("FACT").unwrap();
        let subrec_sig = SubrecordSig::from_str("XNAM").unwrap();
        let decoded = decode_subrecord(handle_id, record_sig, subrec_sig, &data)
            .expect("decode FACT.XNAM should succeed");

        let map = decoded_field_object(decoded.clone())
            .unwrap_or_else(|| panic!("expected typed object for FACT.XNAM, got: {decoded}"));

        assert!(
            map.contains_key("Faction"),
            "decoded FACT.XNAM must expose `Faction` key; got: {:?}",
            map.keys().collect::<Vec<_>>()
        );
        let modifier = map
            .get("Modifier")
            .and_then(|v| v.as_i64())
            .unwrap_or_else(|| panic!("Modifier missing/not-int: {map:?}"));
        assert_eq!(modifier, -7, "Modifier should round-trip as -7");
        assert_eq!(
            map.get("GroupCombatReaction").and_then(|v| v.as_str()),
            Some("Ally"),
            "GroupCombatReaction 2 decodes to its enum label: {map:?}"
        );
    }

    /// RACE.ATKD is `struct:f,f,I,I,f,f,I,f,f,f,i` (44 bytes).
    #[test]
    fn decode_race_atkd_attack_data_e2e() {
        let handle_id =
            esp_authoring_core::plugin_runtime::plugin_handle_new_native("Output.esp", Some("fo4"))
                .expect("create handle");
        let _guard = CloseOnDrop(handle_id);

        let mut data = vec![0u8; 44];
        data[0..4].copy_from_slice(&2.5_f32.to_le_bytes()); // damage_mult
        data[4..8].copy_from_slice(&0.75_f32.to_le_bytes()); // attack_chance
        data[8..12].copy_from_slice(&0u32.to_le_bytes()); // attack_spell (NULL FK)
        data[12..16].copy_from_slice(&0x40u32.to_le_bytes()); // attack_flags (FO76 0x40)
        data[16..20].copy_from_slice(&90.0_f32.to_le_bytes()); // attack_angle
        data[20..24].copy_from_slice(&60.0_f32.to_le_bytes()); // strike_angle
        data[24..28].copy_from_slice(&0x1234_u32.to_le_bytes()); // attack_type
        data[28..32].copy_from_slice(&0.1_f32.to_le_bytes()); // knockdown
        data[32..36].copy_from_slice(&1.0_f32.to_le_bytes()); // recovery_time
        data[36..40].copy_from_slice(&1.0_f32.to_le_bytes()); // action_points_mult
        data[40..44].copy_from_slice(&(-3i32).to_le_bytes()); // stagger_offset

        let record_sig = SigCode::from_str("RACE").unwrap();
        let subrec_sig = SubrecordSig::from_str("ATKD").unwrap();
        let decoded = decode_subrecord(handle_id, record_sig, subrec_sig, &data)
            .expect("decode RACE.ATKD should succeed");

        let map = decoded_field_object(decoded.clone())
            .unwrap_or_else(|| panic!("expected typed object for RACE.ATKD, got: {decoded}"));

        let damage_mult = map
            .get("DamageMult")
            .and_then(|v| v.as_f64())
            .unwrap_or_else(|| panic!("DamageMult missing/not-float: {map:?}"));
        assert!(
            (damage_mult - 2.5_f64).abs() < 1e-6,
            "DamageMult ≈ 2.5, got {damage_mult}"
        );
        let stagger_offset = map
            .get("StaggerOffset")
            .and_then(|v| v.as_i64())
            .unwrap_or_else(|| panic!("StaggerOffset missing/not-int: {map:?}"));
        assert_eq!(stagger_offset, -3, "StaggerOffset should round-trip as -3");
        assert_eq!(map["AttackType"]["reference"]["object_id"], "001234");
        assert!(!map.contains_key("Stagger"));
        let npc = decoded_field_object(decode_subrecord(
            handle_id, SigCode::from_str("NPC_").unwrap(), subrec_sig, &data,
        ).unwrap()).unwrap();
        assert_eq!(npc["AttackType"], map["AttackType"]);
        data[24..28].fill(0);
        let null_attack_type = decoded_field_object(decode_subrecord(
            handle_id, record_sig, subrec_sig, &data,
        ).unwrap()).unwrap();
        assert!(!null_attack_type.contains_key("AttackType"));
        // The 0x40 bit is FO76-only with no FO4 name, so the schema labels it "Unknown6"; only check the field exists and is an array.
        let flags = map
            .get("AttackFlags")
            .unwrap_or_else(|| panic!("AttackFlags missing: {map:?}"));
        assert!(
            flags.is_array(),
            "AttackFlags should decode as a token-array (enum_ref flags), got: {flags}"
        );
        // A NULL FormID is omitted, so a missing key means "absent", not "decode failed".
        assert!(
            !map.contains_key("AttackSpell"),
            "NULL FormID slots are omitted from typed decode (got: {map:?})"
        );
    }
}
