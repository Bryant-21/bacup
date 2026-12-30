//! `upgrade_manifest.yaml`: which asset families each released version changed, per conversion.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Map, Value};

use super::py_str;
use crate::api::PairId;
use crate::assets::py_repr;

pub const VALID_FAMILIES: &[&str] =
    &["NIFs", "Havok", "Meshes", "Materials", "Textures", "Terrain", "LOD", "Animations", "Scripts", "Sounds"];
pub const FAMILY_SENTINELS: &[&str] = &["ALL", "NONE"];

const BUNDLED: &str = include_str!("../../resources/conversion/upgrade_manifest.yaml");

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("{0}")]
    Invalid(String),
    #[error("cannot read upgrade manifest: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot parse upgrade manifest: {0}")]
    Yaml(String),
}

fn invalid<T>(message: String) -> Result<T, ManifestError> {
    Err(ManifestError::Invalid(message))
}

type Scoped<T> = Vec<(String, T)>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpgradeVersion {
    pub id: String,
    pub families_by_conversion: Scoped<Vec<String>>,
    pub force_regen_by_conversion: Scoped<bool>,
    pub notes_by_conversion: Scoped<Vec<String>>,
}

fn scoped<'a, T>(items: &'a Scoped<T>, conversion_id: &str) -> Option<&'a T> {
    items.iter().find(|(key, _)| key == conversion_id).map(|(_, value)| value)
}

impl UpgradeVersion {
    pub fn notes_for_conversion(&self, conversion_id: &str) -> Vec<String> {
        scoped(&self.notes_by_conversion, conversion_id).cloned().unwrap_or_default()
    }

    /// `[NONE]` reads as no families; a conversion without an entry is an error.
    pub fn families_for_conversion(&self, conversion_id: &str) -> Result<Vec<String>, ManifestError> {
        let Some(families) = scoped(&self.families_by_conversion, conversion_id) else {
            return invalid(format!(
                "version {} has no families for conversion {}; use [NONE] for no changes",
                py_repr(&self.id),
                py_repr(conversion_id)
            ));
        };
        Ok(if families.iter().any(|f| f == "NONE") { Vec::new() } else { families.clone() })
    }

    pub fn force_regen_for_conversion(&self, conversion_id: &str) -> bool {
        scoped(&self.force_regen_by_conversion, conversion_id).copied().unwrap_or(false)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpgradeManifest {
    pub current: String,
    /// Oldest to newest.
    pub versions: Vec<UpgradeVersion>,
    pub known_issues_by_conversion: Scoped<Vec<String>>,
}

impl UpgradeManifest {
    pub fn known_issues_for_conversion(&self, conversion_id: &str) -> Vec<String> {
        scoped(&self.known_issues_by_conversion, conversion_id).cloned().unwrap_or_default()
    }

    pub fn index_of(&self, version_id: &str) -> Option<usize> {
        self.versions.iter().position(|v| v.id == version_id)
    }
}

pub fn bundled_upgrade_manifest() -> Result<UpgradeManifest, ManifestError> {
    parse_upgrade_manifest(BUNDLED)
}

pub fn load_upgrade_manifest(path: &Path) -> Result<UpgradeManifest, ManifestError> {
    parse_upgrade_manifest(&crate::util::named_fs::source::read_to_string(path)?)
}

fn known_conversion(id: &str) -> bool {
    id.parse::<PairId>().is_ok()
}

fn string_list(items: &[Value]) -> Vec<String> {
    items.iter().map(py_str).collect()
}

fn mapping(value: Option<&Value>, what: impl FnOnce() -> String) -> Result<Option<&Map<String, Value>>, ManifestError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => Ok(Some(map)),
        Some(_) => invalid(what()),
    }
}

/// YAML reads an unquoted `1.10` as the number 1.1, so a numeric version id is refused rather than mangled.
fn version_id(value: &Value, key: &str) -> Result<String, ManifestError> {
    if value.is_number() {
        return invalid(format!("{key} {value} must be quoted (\"{value}\") so it stays a version string"));
    }
    Ok(py_str(value))
}

pub fn parse_upgrade_manifest(text: &str) -> Result<UpgradeManifest, ManifestError> {
    let data: Value = serde_saphyr::from_str(text).map_err(|e| ManifestError::Yaml(e.to_string()))?;
    let missing = |key: &str| ManifestError::Invalid(format!("missing key {}", py_repr(key)));
    let current = version_id(data.get("current").ok_or_else(|| missing("current"))?, "current")?;
    let raw_versions = data.get("versions").and_then(Value::as_array).ok_or_else(|| missing("versions"))?;

    let mut versions = Vec::new();
    for raw in raw_versions {
        let id = version_id(raw.get("id").ok_or_else(|| missing("id"))?, "id")?;
        let mut legacy: Vec<&str> =
            ["families", "force_regen", "notes"].into_iter().filter(|name| raw.get(name).is_some()).collect();
        if !legacy.is_empty() {
            legacy.sort_unstable();
            return invalid(format!(
                "legacy global field(s) {} are not supported in version {}; use per-conversion mappings",
                legacy.join(", "),
                py_repr(&id)
            ));
        }

        let mut notes_by_conversion = Vec::new();
        let notes = mapping(raw.get("notes_by_conversion"), || {
            format!("notes_by_conversion must be a mapping in version {}", py_repr(&id))
        })?;
        for (conversion_id, notes) in notes.into_iter().flatten() {
            let Value::Array(items) = notes else {
                return invalid(format!("notes_by_conversion[{}] must be a list in version {}", py_repr(conversion_id), py_repr(&id)));
            };
            notes_by_conversion.push((conversion_id.clone(), string_list(items)));
        }

        let Some(Value::Object(raw_families)) = raw.get("families_by_conversion") else {
            return invalid(format!(
                "families_by_conversion is required and must be a mapping in version {}",
                py_repr(&id)
            ));
        };
        let mut families_by_conversion = Vec::new();
        for (conversion_id, families) in raw_families {
            let Value::Array(items) = families else {
                return invalid(format!("families_by_conversion[{}] must be a list in version {}", py_repr(conversion_id), py_repr(&id)));
            };
            families_by_conversion.push((conversion_id.clone(), string_list(items)));
        }
        // Conversions the version does not mention change nothing.
        let configured: BTreeSet<&String> = raw_families.keys().collect();
        let mut unconfigured: Vec<&str> =
            PairId::ALL.iter().map(|pair| pair.as_str()).filter(|pair| !configured.contains(&pair.to_string())).collect();
        unconfigured.sort_unstable();
        families_by_conversion.extend(unconfigured.into_iter().map(|pair| (pair.to_owned(), vec!["NONE".to_owned()])));

        let mut force_regen_by_conversion = Vec::new();
        let forced = mapping(raw.get("force_regen_by_conversion"), || {
            format!("force_regen_by_conversion must be a mapping in version {}", py_repr(&id))
        })?;
        for (conversion_id, flag) in forced.into_iter().flatten() {
            let Value::Bool(flag) = flag else {
                return invalid(format!(
                    "force_regen_by_conversion[{}] must be true or false in version {}",
                    py_repr(conversion_id),
                    py_repr(&id)
                ));
            };
            force_regen_by_conversion.push((conversion_id.clone(), *flag));
        }

        versions.push(UpgradeVersion { id, families_by_conversion, force_regen_by_conversion, notes_by_conversion });
    }

    for version in &versions {
        for (conversion_id, families) in &version.families_by_conversion {
            let field_name = format!("families_by_conversion[{}]", py_repr(conversion_id));
            if families.iter().any(|f| f == "NONE") && families.len() != 1 {
                return invalid(format!(
                    "NONE cannot be combined with other families in {field_name} for version {}",
                    py_repr(&version.id)
                ));
            }
            for family in families {
                if !FAMILY_SENTINELS.contains(&family.as_str()) && !VALID_FAMILIES.contains(&family.as_str()) {
                    return invalid(format!("unknown family {} in version {}", py_repr(family), py_repr(&version.id)));
                }
            }
        }
        let mut unknown: Vec<&str> = version
            .families_by_conversion
            .iter()
            .map(|(conversion_id, _)| conversion_id.as_str())
            .filter(|id| !known_conversion(id))
            .collect();
        unknown.sort_unstable();
        if !unknown.is_empty() {
            return invalid(format!("version {} has unknown conversion entries: {}", py_repr(&version.id), unknown.join(", ")));
        }
    }

    Ok(UpgradeManifest {
        current,
        versions,
        known_issues_by_conversion: parse_known_issues(data.get("known_issues_by_conversion"))?,
    })
}

fn parse_known_issues(raw: Option<&Value>) -> Result<Scoped<Vec<String>>, ManifestError> {
    let map = match raw {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Object(map)) => map,
        // Python reads `or {}`, so only falsy non-mappings (empty list, 0, "") fall back to empty.
        Some(other) if !super::py_truthy(other) => return Ok(Vec::new()),
        Some(_) => return invalid("known_issues_by_conversion must be a mapping".into()),
    };
    let mut unknown: Vec<&str> = map.keys().map(String::as_str).filter(|id| !known_conversion(id)).collect();
    unknown.sort_unstable();
    if !unknown.is_empty() {
        return invalid(format!("known_issues_by_conversion has unknown conversion entries: {}", unknown.join(", ")));
    }
    let mut parsed = Vec::new();
    for (conversion_id, issues) in map {
        let Value::Array(items) = issues else {
            return invalid(format!("known_issues_by_conversion[{}] must be a list", py_repr(conversion_id)));
        };
        parsed.push((conversion_id.clone(), string_list(items)));
    }
    Ok(parsed)
}

fn unknown_target(target_version: &str) -> ManifestError {
    ManifestError::Invalid(format!("target version {} not in manifest", py_repr(target_version)))
}

/// Union of families changed after `from_version` up to and including `target_version`;
/// `{"ALL"}` for a fresh or unrecognised install, or when any crossed version says ALL.
pub fn resolve_family_union(
    manifest: &UpgradeManifest,
    from_version: Option<&str>,
    target_version: &str,
    conversion_id: &str,
) -> Result<BTreeSet<String>, ManifestError> {
    let all = || BTreeSet::from(["ALL".to_owned()]);
    let target_idx = manifest.index_of(target_version).ok_or_else(|| unknown_target(target_version))?;
    let Some(from_version) = from_version else { return Ok(all()) };
    let Some(from_idx) = manifest.index_of(from_version) else { return Ok(all()) };
    if from_idx > target_idx {
        return invalid(format!("downgrade {} -> {} not supported", py_repr(from_version), py_repr(target_version)));
    }
    let mut families = BTreeSet::new();
    for version in &manifest.versions[from_idx + 1..=target_idx] {
        let version_families = version.families_for_conversion(conversion_id)?;
        if version_families.iter().any(|f| f == "ALL") {
            return Ok(all());
        }
        families.extend(version_families);
    }
    let target_families = manifest.versions[target_idx].families_for_conversion(conversion_id)?;
    if target_families.iter().any(|f| f == "ALL") {
        return Ok(all());
    }
    families.extend(target_families);
    Ok(families)
}

pub fn requires_forced_regen(
    manifest: &UpgradeManifest,
    from_version: Option<&str>,
    target_version: &str,
    conversion_id: &str,
) -> Result<bool, ManifestError> {
    let target_idx = manifest.index_of(target_version).ok_or_else(|| unknown_target(target_version))?;
    let from_idx = from_version.and_then(|v| manifest.index_of(v));
    if let (Some(from_idx), Some(from_version)) = (from_idx, from_version)
        && from_idx > target_idx
    {
        return invalid(format!("downgrade {} -> {} not supported", py_repr(from_version), py_repr(target_version)));
    }
    let start = from_idx.map_or(0, |i| i + 1);
    Ok(manifest.versions[start..=target_idx].iter().any(|v| v.force_regen_for_conversion(conversion_id)))
}
