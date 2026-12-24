pub mod fnv_voice;
pub mod legacy_music;
pub mod oblivion_voice;
pub mod precombine_generation;
pub mod previs_generation;
pub mod skyrim_papyrus;
pub mod skyrim_runtime_assets;
pub mod skyrim_script_port;
pub mod skyrim_voice;
pub mod skse_map;
pub mod source_reextract;
pub mod weapon_attachment_surgery;
pub mod melee_assets;
pub mod weapon_report;

const DATA_ROOTS: [&str; 4] = ["meshes", "textures", "materials", "sound"];

pub fn normalize_asset_source_path(source_path: &str) -> String {
    let mut rel = source_path.replace('\\', "/").replace('\0', "").trim().trim_matches('"').to_string();
    let lower = rel.to_lowercase();
    let bytes = rel.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/';
    let absolute_like = drive || lower.starts_with('/');

    if let Some(index) = lower.rfind("/data/") {
        rel = rel[index + 6..].to_string();
    } else if lower.starts_with("data/") {
        rel = rel[5..].to_string();
    }

    let rel = rel.trim_start_matches('/');
    let rel = rel.split('/').map(str::trim).collect::<Vec<_>>().join("/");
    let lower = rel.to_lowercase();
    let parts: Vec<&str> = rel.split('/').collect();

    if DATA_ROOTS.contains(&parts[0].to_lowercase().as_str()) {
        return rel;
    }
    if (absolute_like || lower.contains("/build/pc/"))
        && let Some(index) = parts.iter().position(|part| DATA_ROOTS.contains(&part.to_lowercase().as_str()))
    {
        return parts[index..].join("/");
    }
    rel
}

/// A string in single-quoted form (double quotes when it holds a single quote and no double quote).
pub(crate) fn py_repr(text: &str) -> String {
    if text.contains('\'') && !text.contains('"') {
        format!("\"{}\"", text.replace('\\', "\\\\"))
    } else {
        format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

/// `(plugin file name casefolded, form id)` of a `FormID:Plugin` / `Plugin@FormID` key, unmasked.
pub fn form_key_identity(form_key: &str) -> Option<(String, u32)> {
    let text = form_key.trim();
    let mut separators = text.match_indices(['@', ':']);
    let (index, _) = separators.next()?;
    if separators.next().is_some() {
        return None;
    }
    let (left, right) = (text[..index].trim(), text[index + 1..].trim());
    let hex_id = |part: &str| {
        let digits = part.strip_prefix("0x").unwrap_or(part);
        (!digits.is_empty() && digits.len() <= 8 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| u32::from_str_radix(digits, 16).unwrap())
    };
    let (plugin, id) = if let (Some(id), false) = (hex_id(left), right.is_empty()) {
        (right, id)
    } else if let (Some(id), false) = (hex_id(right), left.is_empty()) {
        (left, id)
    } else {
        return None;
    };
    let name = plugin.rsplit(['/', '\\']).next().unwrap_or(plugin);
    Some((name.to_lowercase(), id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_like_the_baseline() {
        assert_eq!(normalize_asset_source_path("Data\\Meshes\\X.nif"), "Meshes/X.nif");
        assert_eq!(normalize_asset_source_path("C:/Games/Data/textures/a.dds"), "textures/a.dds");
        assert_eq!(normalize_asset_source_path("weapons/x.nif"), "weapons/x.nif");
        assert_eq!(normalize_asset_source_path("D:/work/build/pc/stuff/Meshes/y.nif"), "Meshes/y.nif");
    }

    #[test]
    fn form_key_identity_accepts_both_orders() {
        assert_eq!(form_key_identity("0x11A8E4:FalloutNV.esm"), Some(("falloutnv.esm".into(), 0x11A8E4)));
        assert_eq!(form_key_identity("Skyrim.esm@013984"), Some(("skyrim.esm".into(), 0x13984)));
        assert_eq!(form_key_identity("not a key"), None);
        assert_eq!(form_key_identity("a:b:c"), None);
    }
}
