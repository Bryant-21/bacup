//! LOD settings profile resolution shared by the CLI and UI callers. The caller passes in the FO4 engine defaults
//! (`lodgen`'s `default_settings_json()`) instead of this module reading them.
use std::io::BufReader;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use thiserror::Error;

pub const PROFILE_AUTO: &str = "auto";
pub const PROFILE_NATIVE: &str = "native";
pub const PROFILE_HIGH_QUALITY: &str = "high-quality";
pub const PROFILE_PERFORMANCE: &str = "performance";

pub const PROFILE_CHOICES: [&str; 4] = [
    PROFILE_AUTO,
    PROFILE_NATIVE,
    PROFILE_HIGH_QUALITY,
    PROFILE_PERFORMANCE,
];

const PROFILE_ORDER: [&str; 3] = [PROFILE_NATIVE, PROFILE_HIGH_QUALITY, PROFILE_PERFORMANCE];

const FO76_FO4_PROFILES: &[(&str, &str)] = &[
    (PROFILE_NATIVE, "native.fo76fo4.json"),
    (PROFILE_HIGH_QUALITY, "hybrid-high.fo76fo4.json"),
    (PROFILE_PERFORMANCE, "hybrid-performance.fo76fo4.json"),
];
const SKYRIMSE_FO4_PROFILES: &[(&str, &str)] =
    &[(PROFILE_HIGH_QUALITY, "high-quality.skyrimsefo4.json")];
const FNV_FO4_PROFILES: &[(&str, &str)] =
    &[(PROFILE_HIGH_QUALITY, "high-quality.fnvfo4.json")];
const FO3_FO4_PROFILES: &[(&str, &str)] =
    &[(PROFILE_HIGH_QUALITY, "high-quality.fo3fo4.json")];
const STARFIELD_FO4_PROFILES: &[(&str, &str)] =
    &[(PROFILE_HIGH_QUALITY, "high-quality.starfieldfo4.json")];
const OBLIVION_REMASTERED_FO4_PROFILES: &[(&str, &str)] =
    &[(PROFILE_HIGH_QUALITY, "high-quality.oblivionremasteredfo4.json")];

// The release ships no bacup/scripts tree, so every profile is compiled in; a file on disk still wins for tuning.
macro_rules! embedded_profiles {
    ($($file:literal),* $(,)?) => {
        &[$(($file, include_str!(concat!("../../../../bacup/scripts/lod_settings/", $file)))),*]
    };
}
const EMBEDDED_PROFILES: &[(&str, &str)] = embedded_profiles!(
    "native.fo76fo4.json",
    "hybrid-high.fo76fo4.json",
    "hybrid-performance.fo76fo4.json",
    "high-quality.skyrimsefo4.json",
    "high-quality.fnvfo4.json",
    "high-quality.fo3fo4.json",
    "high-quality.starfieldfo4.json",
    "high-quality.oblivionremasteredfo4.json",
);

#[derive(Debug, Error)]
pub enum LodSettingsError {
    #[error("unknown LOD settings profile: {0:?}")]
    UnknownProfile(String),
    #[error("LOD profile '{profile}' is not available for {pair_id}")]
    ProfileUnavailable { profile: String, pair_id: String },
    #[error(
        "LOD settings profile '{profile}' was not found; checked: {}",
        join_paths(checked)
    )]
    NotFound {
        profile: String,
        checked: Vec<PathBuf>,
    },
    #[error("reading LOD settings: {0}")]
    Io(#[from] std::io::Error),
    #[error("parsing LOD settings: {0}")]
    Json(#[from] serde_json::Error),
}

fn join_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn pair_profiles(pair_id: &str) -> &'static [(&'static str, &'static str)] {
    match pair_id {
        "fo76:fo4" => FO76_FO4_PROFILES,
        "skyrimse:fo4" => SKYRIMSE_FO4_PROFILES,
        "fnv:fo4" => FNV_FO4_PROFILES,
        "fo3:fo4" => FO3_FO4_PROFILES,
        "starfield:fo4" => STARFIELD_FO4_PROFILES,
        "oblivionremastered:fo4" => OBLIVION_REMASTERED_FO4_PROFILES,
        _ => &[],
    }
}

/// Named profiles shipped for a pair; empty when it uses engine defaults.
pub fn available_profiles(pair_id: &str) -> Vec<&'static str> {
    let shipped = pair_profiles(pair_id);
    PROFILE_ORDER
        .into_iter()
        .filter(|profile| shipped.iter().any(|(name, _)| name == profile))
        .collect()
}

pub fn cross_game_default_settings(fo4_defaults: &Value) -> Value {
    let mut settings = fo4_defaults.clone();
    let global = &mut settings["global"];
    global["worldspaces"] = json!([]);
    global["stride"] = Value::Null;
    global["southwest_cell"] = Value::Null;
    global["bounds"] = Value::Null;
    global["generate_terrain"] = json!(true);
    global["generate_objects"] = json!(true);
    global["generate_trees"] = json!(true);
    settings["objects"]["source"] = json!("records");
    settings["trees"]["trees_3d"] = json!(true);
    settings
}

pub fn normalize_profile(
    profile: Option<&str>,
    _lod_mode: &str,
) -> Result<&'static str, LodSettingsError> {
    let raw = profile.filter(|p| !p.is_empty()).unwrap_or(PROFILE_AUTO);
    let value = raw.trim().to_lowercase().replace('_', "-");
    match value.as_str() {
        // User rule: every project defaults to high-quality LOD, whatever the LOD mode.
        PROFILE_AUTO => Ok(PROFILE_HIGH_QUALITY),
        PROFILE_NATIVE => Ok(PROFILE_NATIVE),
        PROFILE_HIGH_QUALITY => Ok(PROFILE_HIGH_QUALITY),
        PROFILE_PERFORMANCE => Ok(PROFILE_PERFORMANCE),
        _ => Err(LodSettingsError::UnknownProfile(raw.to_string())),
    }
}

fn read_settings(path: &Path, pair_id: &str) -> Result<Value, LodSettingsError> {
    let mut settings: Value = serde_json::from_reader(BufReader::new(crate::util::named_fs::source::open(path)?))?;
    settings["_pair_id"] = json!(pair_id);
    Ok(settings)
}

/// A pair with no shipped profile gets the engine defaults in `fo4_defaults` rather than an error, so every caller
/// resolves the same settings.
pub fn load_profile_settings(
    code_roots: &[PathBuf],
    profile: Option<&str>,
    lod_mode: &str,
    pair_id: &str,
    fo4_defaults: &Value,
) -> Result<Value, LodSettingsError> {
    let resolved = normalize_profile(profile, lod_mode)?;
    let shipped = pair_profiles(pair_id);
    if shipped.is_empty() {
        return Ok(cross_game_default_settings(fo4_defaults));
    }
    let resolved = if shipped.iter().all(|(name, _)| *name != resolved)
        && shipped
            .iter()
            .any(|(name, _)| *name == PROFILE_HIGH_QUALITY)
    {
        PROFILE_HIGH_QUALITY
    } else {
        resolved
    };
    let Some((_, filename)) = shipped.iter().find(|(name, _)| *name == resolved) else {
        return Err(LodSettingsError::ProfileUnavailable {
            profile: resolved.to_string(),
            pair_id: pair_id.to_string(),
        });
    };

    let mut checked = Vec::new();
    for root in code_roots {
        let path = root
            .join("bacup")
            .join("scripts")
            .join("lod_settings")
            .join(filename);
        checked.push(path.clone());
        if source_vfs::is_file(&path) {
            return read_settings(&path, pair_id);
        }
    }

    if pair_id == "fo76:fo4" && resolved == PROFILE_HIGH_QUALITY {
        for root in code_roots {
            let legacy = root
                .join("bacup")
                .join("scripts")
                .join("lod_settings.fo76fo4.json");
            checked.push(legacy.clone());
            if source_vfs::is_file(&legacy) {
                return read_settings(&legacy, pair_id);
            }
        }
    }

    if let Some((_, text)) = EMBEDDED_PROFILES.iter().find(|(name, _)| name == filename) {
        let mut settings: Value = serde_json::from_str(text)?;
        settings["_pair_id"] = json!(pair_id);
        return Ok(settings);
    }

    Err(LodSettingsError::NotFound {
        profile: resolved.to_string(),
        checked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_fo4_defaults() -> Value {
        json!({
            "global": {"worldspaces": ["X"], "stride": 4, "southwest_cell": [0, 0], "bounds": [1], "generate_terrain": false, "lod_min": 4},
            "objects": {"source": "esp"},
            "trees": {"trees_3d": false},
        })
    }

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("b1b_lod_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// Land LOD normals are model space: the game reads all three channels, and BC5 keeps only two.
    #[test]
    fn shipped_land_normals_keep_all_three_channels() {
        for (name, text) in EMBEDDED_PROFILES {
            let settings: Value = serde_json::from_str(text).unwrap();
            for level in settings["terrain"]["levels"].as_array().unwrap() {
                assert_ne!(level["normal_format"], "Bc5", "{name}");
            }
        }
    }

    #[test]
    fn unavailable_performance_profile_falls_back_to_high_quality() {
        let root = temp_root("fallback");
        let profile_dir = root.join("bacup").join("scripts").join("lod_settings");
        std::fs::create_dir_all(&profile_dir).unwrap();
        std::fs::write(
            profile_dir.join("high-quality.skyrimsefo4.json"),
            r#"{"global": {"worldspaces": ["Tamriel"]}}"#,
        )
        .unwrap();

        let settings = load_profile_settings(
            std::slice::from_ref(&root),
            Some("performance"),
            "hybrid-atlas",
            "skyrimse:fo4",
            &fixture_fo4_defaults(),
        )
        .unwrap();

        assert_eq!(
            settings,
            json!({"global": {"worldspaces": ["Tamriel"]}, "_pair_id": "skyrimse:fo4"})
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pair_without_shipped_profile_uses_engine_defaults_for_every_choice() {
        let defaults = fixture_fo4_defaults();
        let expected = cross_game_default_settings(&defaults);
        for profile in PROFILE_CHOICES {
            let settings =
                load_profile_settings(&[], Some(profile), "generate", "fo4:starfield", &defaults)
                    .unwrap();
            assert_eq!(settings, expected);
        }
        assert_eq!(expected["objects"]["source"], "records");
        assert_eq!(expected["global"]["worldspaces"], json!([]));
        assert_eq!(expected["global"]["stride"], Value::Null);
        assert_eq!(expected["global"]["bounds"], Value::Null);
        assert_eq!(expected["global"]["generate_trees"], json!(true));
        assert_eq!(expected["trees"]["trees_3d"], json!(true));
    }

    #[test]
    fn legacy_fallout_auto_loads_the_shipped_high_quality_profile() {
        let code_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let defaults: Value = serde_json::from_str(&lodgen_native::settings::default_settings_json()).unwrap();
        for pair in ["fnv:fo4", "fo3:fo4"] {
            let settings = load_profile_settings(&[code_root.clone()], Some("auto"), "generate", pair, &defaults).unwrap();
            let parsed = crate::regen::lod::lod_settings_from_value(&settings).unwrap();
            assert_eq!(parsed.terrain.levels[0].diffuse_size, 1024, "{pair}");
            assert_eq!(parsed.terrain.default_diffuse_size, Some(256), "{pair}");
        }
    }

    #[test]
    fn every_shipped_profile_loads_without_a_bacup_scripts_tree() {
        let missing_root = temp_root("embedded");
        let defaults = fixture_fo4_defaults();
        for pair in ["fo76:fo4", "skyrimse:fo4", "fnv:fo4", "fo3:fo4", "starfield:fo4", "oblivionremastered:fo4"] {
            for profile in available_profiles(pair) {
                let settings =
                    load_profile_settings(std::slice::from_ref(&missing_root), Some(profile), "generate", pair, &defaults)
                        .unwrap_or_else(|e| panic!("{pair} {profile}: {e}"));
                assert_eq!(settings["_pair_id"], pair);
            }
        }
        std::fs::remove_dir_all(&missing_root).unwrap();
    }

    #[test]
    fn unknown_profile_is_still_rejected() {
        let err = load_profile_settings(
            &[],
            Some("ultra"),
            "generate",
            "fnv:fo4",
            &fixture_fo4_defaults(),
        )
        .unwrap_err();
        assert!(err.to_string().starts_with("unknown LOD settings profile"));
    }

    #[test]
    fn auto_resolves_to_high_quality_in_every_lod_mode() {
        assert_eq!(normalize_profile(None, "generate").unwrap(), PROFILE_HIGH_QUALITY);
        assert_eq!(
            normalize_profile(Some(""), "hybrid-atlas").unwrap(),
            PROFILE_HIGH_QUALITY
        );
        assert_eq!(
            normalize_profile(Some(" High_Quality "), "generate").unwrap(),
            PROFILE_HIGH_QUALITY
        );
    }
}
