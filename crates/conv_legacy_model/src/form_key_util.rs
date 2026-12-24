use conv_core::error::ConversionError;
use crate::ids::FormKey;
use crate::record::FieldValue;
use crate::sym::StringInterner;

/// First `FormKey` found depth-first through lists and structs, including null (`local == 0`) keys.
pub fn first_form_key(value: &FieldValue) -> Option<FormKey> {
    match value {
        FieldValue::FormKey(form_key) => Some(*form_key),
        FieldValue::List(values) => values.iter().find_map(first_form_key),
        FieldValue::Struct(fields) => fields.iter().find_map(|(_, value)| first_form_key(value)),
        _ => None,
    }
}

/// Like [`first_form_key`] but skips null (`local == 0`) keys.
pub fn first_nonzero_form_key(value: &FieldValue) -> Option<FormKey> {
    match value {
        FieldValue::FormKey(form_key) if form_key.local != 0 => Some(*form_key),
        FieldValue::List(values) => values.iter().find_map(first_nonzero_form_key),
        FieldValue::Struct(fields) => fields
            .iter()
            .find_map(|(_, value)| first_nonzero_form_key(value)),
        _ => None,
    }
}

/// Every `FormKey` in the tree, including null (`local == 0`) keys.
pub fn collect_form_keys<E: Extend<FormKey>>(value: &FieldValue, output: &mut E) {
    match value {
        FieldValue::FormKey(form_key) => output.extend(std::iter::once(*form_key)),
        FieldValue::List(values) => values
            .iter()
            .for_each(|value| collect_form_keys(value, output)),
        FieldValue::Struct(fields) => fields
            .iter()
            .for_each(|(_, value)| collect_form_keys(value, output)),
        _ => {}
    }
}

/// Every `FormKey` in the tree except null (`local == 0`) keys.
pub fn collect_nonzero_form_keys<E: Extend<FormKey>>(value: &FieldValue, output: &mut E) {
    match value {
        FieldValue::FormKey(form_key) if form_key.local != 0 => {
            output.extend(std::iter::once(*form_key))
        }
        FieldValue::List(values) => values
            .iter()
            .for_each(|value| collect_nonzero_form_keys(value, output)),
        FieldValue::Struct(fields) => fields
            .iter()
            .for_each(|(_, value)| collect_nonzero_form_keys(value, output)),
        _ => {}
    }
}

pub fn all_form_keys(value: &FieldValue) -> Vec<FormKey> {
    let mut form_keys = Vec::new();
    collect_form_keys(value, &mut form_keys);
    form_keys
}

pub fn nonzero_form_keys(value: &FieldValue) -> Vec<FormKey> {
    let mut form_keys = Vec::new();
    collect_nonzero_form_keys(value, &mut form_keys);
    form_keys
}

pub fn form_key_sort_key(form_key: FormKey, interner: &StringInterner) -> (String, u32) {
    (
        interner
            .resolve(form_key.plugin)
            .unwrap_or_default()
            .to_ascii_lowercase(),
        form_key.local,
    )
}

/// Maps a raw load-order form id to a `FormKey`. A master index past the master list means the
/// own plugin, and a zero raw id is not special-cased (it maps to local 0).
pub fn resolve_raw_form_id_or_own(
    raw: u32,
    masters: &[String],
    own_plugin: &str,
    interner: &StringInterner,
) -> FormKey {
    let plugin = masters
        .get(((raw >> 24) & 0xFF) as usize)
        .map(String::as_str)
        .unwrap_or(own_plugin);
    FormKey {
        local: raw & 0x00FF_FFFF,
        plugin: interner.intern(plugin),
    }
}

/// [`resolve_raw_form_id_or_own`] that maps a zero raw id to `None`.
pub fn resolve_nonzero_raw_form_id(
    raw: u32,
    masters: &[String],
    own_plugin: &str,
    interner: &StringInterner,
) -> Option<FormKey> {
    (raw != 0).then(|| resolve_raw_form_id_or_own(raw, masters, own_plugin, interner))
}

/// Zero raw id and master indices beyond the own-plugin slot (`masters.len()`) are `None`.
pub fn resolve_raw_form_id_strict(
    raw: u32,
    masters: &[String],
    own_plugin: &str,
    interner: &StringInterner,
) -> Option<FormKey> {
    if raw == 0 {
        return None;
    }
    let index = (raw >> 24) as usize;
    let plugin = if index < masters.len() {
        masters[index].as_str()
    } else if index == masters.len() {
        own_plugin
    } else {
        return None;
    };
    Some(FormKey {
        local: raw & 0x00FF_FFFF,
        plugin: interner.intern(plugin),
    })
}

/// Accepts `LOCAL@Plugin` or `LOCAL:Plugin` (hex local); `what` names the caller in the error.
pub fn parse_form_key_labeled(
    value: &str,
    what: &str,
    interner: &StringInterner,
) -> Result<FormKey, ConversionError> {
    if value.contains('@') {
        return FormKey::parse(value, interner);
    }
    let (local, plugin) = value
        .split_once(':')
        .ok_or_else(|| ConversionError::InvalidData(format!("invalid {what} {value}")))?;
    FormKey::parse(&format!("{local}@{plugin}"), interner)
}

#[doc(hidden)]
pub mod test_support {
    use crate::ids::FormKey;
    use crate::sym::{StringInterner, Sym};

    pub fn fk(local: u32, plugin: &str, interner: &StringInterner) -> FormKey {
        FormKey {
            local,
            plugin: interner.intern(plugin),
        }
    }

    pub fn form_key(interner: &StringInterner, plugin: &str, local: u32) -> FormKey {
        fk(local, plugin, interner)
    }

    pub fn fk_sym(local: u32, plugin: Sym) -> FormKey {
        FormKey { local, plugin }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sym::StringInterner;

    fn key(interner: &StringInterner, local: u32) -> FormKey {
        FormKey {
            local,
            plugin: interner.intern("P.esm"),
        }
    }

    #[test]
    fn zero_keys_are_kept_or_skipped_by_variant() {
        let interner = StringInterner::new();
        let value = FieldValue::List(vec![
            FieldValue::FormKey(key(&interner, 0)),
            FieldValue::Struct(vec![(interner.intern("a"), FieldValue::FormKey(key(&interner, 7)))]),
        ]);
        assert_eq!(first_form_key(&value), Some(key(&interner, 0)));
        assert_eq!(first_nonzero_form_key(&value), Some(key(&interner, 7)));
        assert_eq!(all_form_keys(&value).len(), 2);
        assert_eq!(nonzero_form_keys(&value), vec![key(&interner, 7)]);
    }

    #[test]
    fn raw_form_id_variants_differ_on_zero_and_out_of_range_master_index() {
        let interner = StringInterner::new();
        let masters = vec!["A.esm".to_string()];
        let own = interner.intern("Own.esp");
        let a = interner.intern("A.esm");
        let local = |local, plugin| FormKey { local, plugin };
        assert_eq!(resolve_raw_form_id_or_own(0x0000_0005, &masters, "Own.esp", &interner), local(5, a));
        assert_eq!(resolve_raw_form_id_or_own(0x0100_0005, &masters, "Own.esp", &interner), local(5, own));
        assert_eq!(resolve_raw_form_id_or_own(0x0900_0005, &masters, "Own.esp", &interner), local(5, own));
        assert_eq!(resolve_raw_form_id_or_own(0, &masters, "Own.esp", &interner), local(0, a));
        assert_eq!(resolve_nonzero_raw_form_id(0, &masters, "Own.esp", &interner), None);
        assert_eq!(resolve_nonzero_raw_form_id(0x0900_0005, &masters, "Own.esp", &interner), Some(local(5, own)));
        assert_eq!(resolve_raw_form_id_strict(0x0100_0005, &masters, "Own.esp", &interner), Some(local(5, own)));
        assert_eq!(resolve_raw_form_id_strict(0x0900_0005, &masters, "Own.esp", &interner), None);
        assert_eq!(resolve_raw_form_id_strict(0, &masters, "Own.esp", &interner), None);
    }
}
