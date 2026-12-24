use std::path::PathBuf;

pub fn normalize_material_source_override(value: &str) -> String {
    let path = value.trim().replace('\\', "/");
    let bytes = path.as_bytes();
    let windows_absolute = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/';
    if path.is_empty() || path.starts_with('/') || windows_absolute {
        return String::new();
    }
    let mut parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    if parts.is_empty() || parts.contains(&"..") {
        return String::new();
    }
    if parts[0].eq_ignore_ascii_case("data") {
        parts.remove(0);
    }
    parts.join("/")
}

pub fn source_root_from_resolved_asset(source_path: &str, resolved_path: &str) -> Option<PathBuf> {
    if source_path.is_empty() || resolved_path.is_empty() {
        return None;
    }
    let resolved = resolved_path.replace('\\', "/");
    let source = source_path.replace('\\', "/");
    let source = source.trim_start_matches('/');
    // ASCII lowering keeps byte offsets aligned with `resolved`.
    let index = resolved.to_ascii_lowercase().find(&source.to_ascii_lowercase())?;
    if index == 0 {
        return None;
    }
    let root = resolved[..index].trim_end_matches('/');
    (!root.is_empty()).then(|| PathBuf::from(root))
}

/// The existing override file for a material, or "" when the override is unsafe or missing.
pub fn resolve_material_source_override(source_path: &str, resolved_path: &str, override_value: &str) -> String {
    let relative = normalize_material_source_override(override_value);
    if relative.is_empty() {
        return String::new();
    }
    let Some(root) = source_root_from_resolved_asset(source_path, resolved_path) else {
        return String::new();
    };
    let relative_path: PathBuf = relative.split('/').collect();
    [root.join(&relative_path), root.join("Data").join(&relative_path)]
        .into_iter()
        .find(|candidate| source_vfs::is_file(&candidate))
        .map(|candidate| candidate.to_string_lossy().into_owned())
        .unwrap_or_default()
}
