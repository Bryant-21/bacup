/// Returns `(object_id, plugin_name)`; either part may be empty if the input is malformed or has no separator.
pub fn split_form_key(form_key: &str) -> (&str, &str) {
    let value = form_key.trim();
    match value.split_once(':') {
        Some((object_id, plugin_name)) => (object_id.trim(), plugin_name.trim()),
        None => (value, ""),
    }
}

/// The object-ID portion, upper-cased.
pub fn object_id_from_form_key(form_key: &str) -> String {
    let (object_id, _) = split_form_key(form_key);
    object_id.to_uppercase()
}

pub fn plugin_name_from_form_key(form_key: &str) -> String {
    let (_, plugin_name) = split_form_key(form_key);
    plugin_name.to_string()
}
