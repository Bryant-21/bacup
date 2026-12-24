use conv_core::error::ConversionError;
use crate::sym::{StringInterner, Sym};
use slotmap::new_key_type;

new_key_type! {
    /// Stable, versioned id for records in `RecordStore`. SlotMap-backed:
    /// dropped+reallocated slots return a different `RecordId`.
    pub struct RecordId;
}

/// Index into the GraphStore's nodes vector. Not versioned; never reused
/// because the graph is built once per run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

/// 4-byte ESP record signature ("WEAP", "ARMO").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SigCode(pub [u8; 4]);

impl SigCode {
    pub fn from_str(s: &str) -> Result<Self, ConversionError> {
        let bytes = s.as_bytes();
        if bytes.len() != 4 {
            return Err(ConversionError::InvalidData(format!(
                "SigCode requires 4 ASCII bytes, got {}: {s:?}",
                bytes.len()
            )));
        }
        Ok(SigCode([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("SigCode bytes are always valid UTF-8 by construction")
    }
}

/// 4-byte ESP subrecord signature ("EDID", "FULL"); like `SigCode` but for subrecords.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SubrecordSig(pub [u8; 4]);

impl SubrecordSig {
    pub fn from_str(s: &str) -> Result<Self, ConversionError> {
        let bytes = s.as_bytes();
        if bytes.len() != 4 {
            return Err(ConversionError::InvalidData(format!(
                "SubrecordSig requires 4 ASCII bytes, got {}: {s:?}",
                bytes.len()
            )));
        }
        Ok(SubrecordSig([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0)
            .expect("SubrecordSig bytes are always valid UTF-8 by construction")
    }

    pub fn from_bytes(b: &[u8]) -> Result<Self, ConversionError> {
        if b.len() < 4 {
            return Err(ConversionError::InvalidData(format!("SubrecordSig requires 4 bytes, got {}", b.len())));
        }
        Ok(SubrecordSig([b[0], b[1], b[2], b[3]]))
    }
}

/// A 32-bit local id plus an interned plugin name. The local id conventionally holds the post-master-strip value (the
/// lower 24 bits of a FormID) but is u32 so full 32-bit hex inputs parse.
///
/// String form: "<6-hex>@<plugin-name>", e.g. "000810@SeventySix.esm". The plugin name is case-insensitive but stored
/// as the exact intern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FormKey {
    pub local: u32,
    pub plugin: Sym,
}

impl FormKey {
    /// Parses `"00000810@Plugin.esm"`; the hex prefix may be 1-8 chars.
    pub fn parse(s: &str, interner: &StringInterner) -> Result<Self, ConversionError> {
        let (hex, plugin) = s
            .split_once('@')
            .ok_or_else(|| ConversionError::Missing(format!("FormKey missing '@': {s:?}")))?;
        if hex.is_empty() || hex.len() > 8 {
            return Err(ConversionError::InvalidData(format!("FormKey hex must be 1-8 chars: {s:?}")));
        }
        let local = u32::from_str_radix(hex, 16)
            .map_err(|e| ConversionError::context(format!("FormKey hex parse error in {s:?}: {e}"), e))?;
        if plugin.is_empty() {
            return Err(ConversionError::InvalidData(format!("FormKey plugin name is empty: {s:?}")));
        }
        Ok(FormKey {
            local,
            plugin: interner.intern(plugin),
        })
    }

    pub fn format(&self, interner: &StringInterner) -> String {
        format!(
            "{:06X}@{}",
            self.local,
            interner
                .resolve(self.plugin)
                .expect("FormKey plugin Sym must be interned in the same run")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formkey_parses_formats_and_compares_canonical_form() {
        let mut interner = StringInterner::new();
        let fk = FormKey::parse("000810@SeventySix.esm", &mut interner).unwrap();
        assert_eq!(fk.local, 0x810);
        assert_eq!(interner.resolve(fk.plugin), Some("SeventySix.esm"));
        assert_eq!(fk.format(&interner), "000810@SeventySix.esm");
        let same = FormKey::parse("000810@SeventySix.esm", &mut interner).unwrap();
        assert_eq!(fk, same);
    }

    #[test]
    fn formkey_rejects_malformed_strings() {
        let mut interner = StringInterner::new();
        for (name, input) in [
            ("missing at sign", "000810SeventySix.esm"),
            ("empty hex", "@SeventySix.esm"),
            ("empty plugin", "000810@"),
        ] {
            assert!(FormKey::parse(input, &mut interner).is_err(), "{name}");
        }
    }
}
