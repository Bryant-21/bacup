//! Canonical asset-path prefixing for converted records.

use mk_core::game_profiles::PROFILES;

const KNOWN_ROOTS: [&str; 4] = ["Meshes", "Textures", "Materials", "Sound"];

fn asset_extensions(root: &str) -> &'static [&'static str] {
    match root {
        "Meshes" => &[".nif", ".hkx", ".kf", ".egm", ".egt"],
        "Textures" => &[".dds", ".tga", ".png"],
        "Materials" => &[".bgsm", ".bgem", ".mat"],
        "Sound" => &[".wav", ".xwm", ".ogg", ".mp3"],
        _ => &[],
    }
}

fn canonical_root(root: &str) -> Option<&'static str> {
    KNOWN_ROOTS
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(root))
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
        .trim()
        .trim_start_matches('/')
        .to_string()
}

fn strip_data_prefix_before_known_root(path: &str) -> &str {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() > 2
        && parts[0].eq_ignore_ascii_case("data")
        && canonical_root(parts[1]).is_some()
    {
        let start = path.find('/').map_or(0, |i| i + 1);
        return &path[start..];
    }
    path
}

fn is_formkey(path: &str) -> bool {
    let Some((prefix, rest)) = path.split_once(':') else {
        return false;
    };
    (6..=8).contains(&prefix.len())
        && prefix.bytes().all(|b| b.is_ascii_hexdigit())
        && !rest.is_empty()
        && !rest.contains(['/', '\\'])
}

fn looks_like_relative_asset_path(path: &str, root: &str) -> bool {
    if path.is_empty() || is_formkey(path) {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    if lower == "null" || lower == "none" || lower.starts_with("0x") || path.contains(':') {
        return false;
    }
    let leaf = path.rsplit('/').next().unwrap_or(path);
    let Some((_, ext)) = leaf.rsplit_once('.') else {
        return false;
    };
    let suffix = format!(".{}", ext.to_ascii_lowercase());
    asset_extensions(root).contains(&suffix.as_str())
}

pub fn apply_asset_prefix(path: &str) -> String {
    let normalized = normalize_path(path);
    let normalized = strip_data_prefix_before_known_root(&normalized);
    if normalized.is_empty() {
        return path.to_string();
    }

    let mut parts: Vec<&str> = normalized.split('/').collect();
    let Some(root) = canonical_root(parts[0]) else {
        return path.to_string();
    };
    parts[0] = root;
    if parts.len() > 1 && PROFILES.iter().any(|p| p.id.eq_ignore_ascii_case(parts[1])) {
        parts.remove(1);
    }
    parts.join("/")
}

pub fn apply_asset_prefix_for_root(path: &str, root: &str) -> String {
    let Some(canonical) = canonical_root(root) else {
        return path.to_string();
    };

    let normalized = normalize_path(path);
    let normalized = strip_data_prefix_before_known_root(&normalized).to_string();
    if normalized.is_empty() {
        return path.to_string();
    }

    let first = normalized.split('/').next().unwrap_or_default();
    if canonical_root(first).is_some() {
        return apply_asset_prefix(&normalized);
    }

    if !looks_like_relative_asset_path(&normalized, canonical) {
        return path.to_string();
    }

    apply_asset_prefix(&format!("{canonical}/{normalized}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_root_paths_pass_through_unchanged() {
        for path in [
            "Meshes/weapons/2hammer/club.nif",
            "Textures/clutter/jukebox/jukebox_d.dds",
            "Materials/architecture/goodsprings/sign.bgsm",
            "Sound/voice/falloutnv.esm/maleadult/foo.ogg",
            "interface/foo.swf",
        ] {
            assert_eq!(apply_asset_prefix(path), path);
        }
    }

    #[test]
    fn game_id_segment_after_root_is_dropped() {
        assert_eq!(
            apply_asset_prefix("Meshes/fnv/weapons/2hammer/club.nif"),
            "Meshes/weapons/2hammer/club.nif"
        );
        assert_eq!(
            apply_asset_prefix("meshes/FO76/foo/bar.nif"),
            "Meshes/foo/bar.nif"
        );
        assert_eq!(
            apply_asset_prefix("data\\Meshes\\fo76\\bar.nif"),
            "Meshes/bar.nif"
        );
    }

    #[test]
    fn root_prefix_applies_only_to_relative_asset_paths() {
        let cases = [
            (
                "weapons/2hammer/club.nif",
                "Meshes",
                "Meshes/weapons/2hammer/club.nif",
            ),
            (
                "clutter/jukebox/jukebox_d.dds",
                "Textures",
                "Textures/clutter/jukebox/jukebox_d.dds",
            ),
            ("FX/WPN/fire.wav", "Sound", "Sound/FX/WPN/fire.wav"),
            (
                "Textures/fnv/clutter/jukebox/jukebox_d.dds",
                "Textures",
                "Textures/clutter/jukebox/jukebox_d.dds",
            ),
            ("Null", "Meshes", "Null"),
            ("null", "Meshes", "null"),
            ("0ABC12:FalloutNV.esm", "Meshes", "0ABC12:FalloutNV.esm"),
            ("interface/foo.swf", "Meshes", "interface/foo.swf"),
            ("weapons/club.nif", "Scripts", "weapons/club.nif"),
        ];
        for (raw, root, expected) in cases {
            assert_eq!(
                apply_asset_prefix_for_root(raw, root),
                expected,
                "{raw} under {root}"
            );
        }
    }
}
