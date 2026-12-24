use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Map, Value};

use crate::assets::normalize_asset_source_path;
use crate::assets::melee_assets::MeleeAssets;
use crate::assets::weapon_report::MetadataRow;
use crate::model::models::AssetRef;
use crate::model::py_str;

pub fn append_unique_strings(target: &mut Vec<String>, values: &[String]) {
    for value in values {
        if !target.contains(value) {
            target.push(value.clone());
        }
    }
}

pub fn is_precombined_nif_asset(asset: &AssetRef) -> bool {
    if asset.asset_type != "nif" {
        return false;
    }
    [asset.source_path.as_str(), asset.resolved_path.as_deref().unwrap_or("")].into_iter().any(|value| {
        let normalized = normalize_asset_source_path(value).to_lowercase();
        let normalized = normalized.trim_start_matches('/');
        normalized == "meshes/precombined"
            || normalized.starts_with("meshes/precombined/")
            || normalized == "precombined"
            || normalized.starts_with("precombined/")
    })
}

pub fn nif_normalize_asset_key(path: &str) -> String {
    path.replace('\\', "/").to_lowercase()
}

pub fn weapon_model_key(path: &str) -> String {
    let key = normalize_asset_source_path(path).to_lowercase();
    if !key.is_empty() && key.split('/').next() != Some("meshes") {
        return format!("meshes/{key}");
    }
    key
}

pub fn first_person_model_path(path: &str, source_game: &str) -> String {
    let mut relative = path.trim().trim_end_matches('\0').replace('\\', "/").trim_start_matches('/').to_string();
    for prefix in ["data/", "meshes/"] {
        if relative.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix)) {
            relative = relative[prefix.len()..].to_string();
        }
    }
    let namespace = if source_game == "skyrimse" { "skyrim" } else { source_game };
    let namespace_prefix = format!("{namespace}/");
    if relative.get(..namespace_prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(&namespace_prefix)) {
        relative = relative[namespace_prefix.len()..].to_string();
    }
    if relative.get(..12).is_some_and(|head| head.eq_ignore_ascii_case("firstperson/")) {
        return relative;
    }
    format!("FirstPerson/{relative}")
}

pub fn armor_cloth_companions(asset: &AssetRef, first_person: bool) -> Vec<String> {
    let roles: [&str; 2] = if first_person { ["MOD4", "MOD5"] } else { ["MOD2", "MOD3"] };
    let mut paths: BTreeMap<String, String> = BTreeMap::new();
    for claim in &asset.cloth_companion_claims {
        let field_matches = claim.get("consumer_field").and_then(Value::as_str).is_some_and(|field| roles.contains(&field));
        if let Some(path) = claim.get("resolved_path").and_then(Value::as_str).filter(|path| field_matches && !path.is_empty()) {
            paths.entry(path.replace('\\', "/").to_lowercase()).or_insert_with(|| path.to_string());
        }
    }
    paths.into_values().collect()
}

fn claim_text(map: &Map<String, Value>, key: &str) -> String {
    map.get(key).map(py_str).unwrap_or_default()
}

/// Perspective tags ("base", "first_person", "third_person") per model key.
pub fn armor_model_roles(assets: &[&AssetRef]) -> HashMap<String, BTreeSet<String>> {
    let mut roles: HashMap<String, BTreeSet<String>> = HashMap::new();
    for asset in assets {
        let mut owners: Vec<(String, String)> = Vec::new();
        let (signature, field) = asset
            .provenance
            .as_ref()
            .map(|p| (p.added_by_record_sig.clone(), p.added_by_field.clone()))
            .unwrap_or_default();
        owners.push((signature, field));
        for owner in &asset.owner_claims {
            owners.push((claim_text(owner, "source_record_signature"), claim_text(owner, "source_subrecord_sig")));
        }
        for (signature, field) in owners {
            let field = field.to_lowercase();
            let normalized = field.replace('/', ".");
            let tokens: Vec<&str> = normalized.split('.').collect();
            let key = weapon_model_key(&asset.source_path);
            if signature.to_uppercase() != "ARMA" {
                if !signature.is_empty() {
                    roles.entry(key).or_default().insert("base".into());
                }
                continue;
            }
            let role = if field.contains("1stperson") || tokens.iter().any(|t| matches!(*t, "mod4" | "mod5")) {
                "first_person"
            } else if field.contains("bipedmodels") || tokens.iter().any(|t| matches!(*t, "mod2" | "mod3")) {
                "third_person"
            } else {
                continue;
            };
            roles.entry(key).or_default().insert(role.into());
        }
    }
    roles
}

fn weapon_metadata_model_paths(row: &MetadataRow) -> Vec<String> {
    let mut paths = Vec::new();
    for field in ["base_model", "model_mod1", "model_mod2", "model_mod3", "first_person_model"] {
        if let Some(value) = row.get(field).and_then(Value::as_str).filter(|v| !v.trim().is_empty()) {
            paths.push(value.to_string());
        }
    }
    for field in ["first_person_models", "other_models"] {
        if let Some(models) = row.get(field).and_then(Value::as_array) {
            paths.extend(models.iter().filter_map(Value::as_str).filter(|v| !v.trim().is_empty()).map(String::from));
        }
    }
    paths
}

/// The weapon role cache plus the role conflicts it records.
#[derive(Clone, Debug, Default)]
pub struct WeaponRoles {
    roles: HashMap<String, String>,
    pub conflicts: BTreeMap<String, Vec<String>>,
}

impl WeaponRoles {
    pub fn build(
        graph_assets: &[AssetRef],
        metadata_rows: &[MetadataRow],
        include_legacy_metadata: bool,
    ) -> Self {
        let mut claims: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (_, model) in MeleeAssets::build(graph_assets, metadata_rows).models {
            claims.entry(model).or_default().insert("melee".into());
        }
        if include_legacy_metadata {
            for row in metadata_rows {
                let role = row.get("weapon_role").filter(|v| !v.is_null()).map(py_str).unwrap_or_default().to_lowercase();
                if !matches!(role.as_str(), "gun" | "melee") {
                    continue;
                }
                for path in weapon_metadata_model_paths(row) {
                    let key = weapon_model_key(&path);
                    if !key.is_empty() {
                        claims.entry(key).or_default().insert(role.clone());
                    }
                }
            }
        }
        let mut roles = HashMap::new();
        let mut conflicts = BTreeMap::new();
        for (key, found) in claims {
            if found.len() == 1 {
                roles.insert(key, found.into_iter().next().unwrap());
            } else {
                conflicts.insert(key, found.into_iter().collect());
            }
        }
        Self { roles, conflicts }
    }

    pub fn role_for(&self, asset_source_path: &str) -> Option<&str> {
        self.roles.get(&weapon_model_key(asset_source_path)).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_person_path_drops_game_namespace_once() {
        assert_eq!(first_person_model_path("Data/Meshes/Skyrim/Armor/x.nif", "skyrimse"), "FirstPerson/Armor/x.nif");
        assert_eq!(first_person_model_path("firstperson/x.nif", "fnv"), "firstperson/x.nif");
    }

    #[test]
    fn precombined_matches_whole_path_components_only() {
        let asset = |path: &str| AssetRef { asset_type: "nif".into(), source_path: path.into(), ..AssetRef::default() };
        assert!(is_precombined_nif_asset(&asset("Data/Meshes/Precombined/a.nif")));
        assert!(!is_precombined_nif_asset(&asset("Meshes/Precombinedx/a.nif")));
    }
}
