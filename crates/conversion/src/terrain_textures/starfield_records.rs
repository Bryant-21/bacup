use conv_core::error::ConversionError;

use esp_authoring_core::plugin_runtime::plugin_handle_resolve_form_id_no_py;
use serde_json::Value as JsonValue;

pub(crate) fn raw_hex_bytes(value: &JsonValue) -> Option<Vec<u8>> {
    let raw_hex = value.get("raw_hex")?.as_str()?;
    hex::decode(raw_hex).ok()
}

pub(crate) fn raw_u16_le(value: &JsonValue) -> Option<u16> {
    let bytes = raw_hex_bytes(value)?;
    let bytes: [u8; 2] = bytes.get(..2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

pub(crate) fn raw_u32_le(value: &JsonValue) -> Option<u32> {
    let bytes = raw_hex_bytes(value)?;
    let bytes: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

pub(crate) fn resolve_raw_form_id(
    handle_id: u64,
    value: &JsonValue,
) -> Result<Option<String>, ConversionError> {
    let Some(raw_form_id) = raw_u32_le(value) else {
        return Ok(None);
    };
    if raw_form_id == 0 {
        return Ok(None);
    }
    let form_key = plugin_handle_resolve_form_id_no_py(handle_id, raw_form_id)?;
    if form_key.is_empty() {
        Ok(None)
    } else {
        Ok(Some(form_key))
    }
}
