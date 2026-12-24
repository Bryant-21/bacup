//! The Rust translator keeps its own copy of the maps; this is the driver's view of the one table it needs (`material_overrides`).

#[cfg(test)]
use std::fs;
use std::path::Path;

use serde_json::{Map, Value};

/// The `material_overrides` mapping in `yaml_text`; empty when absent or not a mapping.
pub fn material_overrides_from_yaml(yaml_text: &str) -> Map<String, Value> {
    let Ok(Value::Object(mut root)) = serde_saphyr::from_str::<Value>(yaml_text) else {
        return Map::new();
    };
    match root.remove("material_overrides") {
        Some(Value::Object(overrides)) => overrides,
        _ => Map::new(),
    }
}

/// Reads `<maps_dir>/<source>_to_<target>.yaml`; empty when the file is missing or unreadable.
pub fn load_translation_map_overrides(maps_dir: &Path, source_game: &str, target_game: &str) -> Map<String, Value> {
    source_vfs::read_to_string(maps_dir.join(format!("{source_game}_to_{target_game}.yaml")))
        .map(|text| material_overrides_from_yaml(&text))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_malformed_sections_give_an_empty_table() {
        assert!(material_overrides_from_yaml("a: 1\n").is_empty());
        assert!(material_overrides_from_yaml("material_overrides: [1, 2]\n").is_empty());
        assert!(material_overrides_from_yaml("- just\n- a list\n").is_empty());
        assert!(material_overrides_from_yaml("").is_empty());
        let dir = tempfile::tempdir().unwrap();
        assert!(load_translation_map_overrides(dir.path(), "fo76", "fo4").is_empty());
        fs::write(dir.path().join("fo76_to_fo4.yaml"), "material_overrides:\n  k: 1\n").unwrap();
        assert_eq!(load_translation_map_overrides(dir.path(), "fo76", "fo4")["k"], 1);
    }
}
