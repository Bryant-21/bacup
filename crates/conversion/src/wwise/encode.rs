//! Wwise id primitives: FNV-1 32-bit hashing (bank/event ids), the WWED GUID codec, and event-name
//! sanitization.

use conv_core::error::ConversionError;

/// FNV-1 (not FNV-1a) 32-bit hash of the lowercased input, used by Wwise for bank ShortName -> bank ID and
/// event name -> event ShortID.
pub fn fnv1_32(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.to_lowercase().as_bytes() {
        h = h.wrapping_mul(0x0100_0193);
        h ^= *b as u32;
    }
    h
}

/// `FO4SF_` + the source path uppercased, every non-alphanumeric byte mapped to `_`. The fixed prefix also
/// satisfies the engine's `[A-Za-z0-9_]`, no-leading-digit event-name rule.
pub fn sanitize_event_name(source_rel_path: &str) -> String {
    let sanitized: String = source_rel_path
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("FO4SF_{sanitized}")
}

/// A deterministic, well-formed Wwise object GUID string (no braces) derived
/// from `seed`: the bank and event GUIDs written to the bank JSON.
pub fn wwise_object_guid(seed: &str) -> String {
    let hash = blake3::hash(seed.as_bytes());
    let bytes = hash.as_bytes();
    let hex: String = bytes[..16].iter().map(|b| format!("{b:02X}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// WWED stores a Wwise object GUID as two little-endian u64s (hi‖lo), not a Microsoft-ordered GUID. Parses the string
/// form (as in the bank JSON's `IncludedEvents[].GUID`) into those bytes.
pub fn guid_string_to_bytes(s: &str) -> Result<[u8; 16], ConversionError> {
    let cleaned: String = s
        .chars()
        .filter(|c| *c != '{' && *c != '}' && *c != '-')
        .collect();
    if cleaned.len() != 32 || !cleaned.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(ConversionError::InvalidData(format!("invalid Wwise object GUID string: {s}")));
    }
    let hi = u64::from_str_radix(&cleaned[0..16], 16).map_err(ConversionError::external)?;
    let lo = u64::from_str_radix(&cleaned[16..32], 16).map_err(ConversionError::external)?;
    let mut out = [0u8; 16];
    out[0..8].copy_from_slice(&hi.to_le_bytes());
    out[8..16].copy_from_slice(&lo.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_string_to_bytes_roundtrips_and_rejects_malformed() {
        {
            let bytes: [u8; 16] = [42, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 143];
            let hi = u64::from_le_bytes(bytes[0..8].try_into().unwrap());
            let lo = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
            let s = format!("{hi:016X}{lo:016X}");
            let guid = format!(
                "{}-{}-{}-{}-{}",
                &s[0..8],
                &s[8..12],
                &s[12..16],
                &s[16..20],
                &s[20..32]
            );
            assert_eq!(guid_string_to_bytes(&guid).unwrap(), bytes);
        }
        {
            let a = guid_string_to_bytes("E563D9FB-C52A-492A-8FF7-6623CB5CDC31").unwrap();
            let b = guid_string_to_bytes("{E563D9FB-C52A-492A-8FF7-6623CB5CDC31}").unwrap();
            assert_eq!(a, b);
        }
        {
            assert!(guid_string_to_bytes("not-a-guid").is_err());
        }
    }
}
