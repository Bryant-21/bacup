//! Upgrade preview service: the panel's own reading of the manifest (an unknown installed version is a full clean build,
//! a downgrade is reported), built on the code `regen::upgrade::resolve_upgrade_plan` uses.

use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;

use super::install::detect_installed_version_in;
use super::{open_context, project_settings};
use crate::api::{DriverError, InstallTarget, PairId};
use crate::model::family_map::resolve_upgrade_plan;
use crate::model::upgrade_manifest::{UpgradeManifest, bundled_upgrade_manifest, requires_forced_regen, resolve_family_union};
use crate::services::UpgradePlan;

const NOT_DEPLOYED: &str = "(not deployed)";

fn project_label(pair: PairId) -> &'static str {
    match pair {
        PairId::Fo76Fo4 => "Tales From Appalachia",
        PairId::FnvFo4 => "Legends of the Wasteland (Fallout: New Vegas)",
        PairId::Fo3Fo4 => "Legends of the Wasteland (Fallout 3)",
        PairId::SkyrimSeFo4 => "Northern Lands",
        PairId::StarfieldFo4 | PairId::Fo4Starfield => "To The Stars",
        PairId::OblivionRemasteredFo4 => "Fallout 4: Imperial City",
        PairId::FolonFo4 => "London Immigration",
    }
}

pub fn upgrade_plan(pair: PairId, target: &InstallTarget, from_override: Option<String>) -> Result<UpgradePlan, DriverError> {
    let (app, settings) = open_context();
    upgrade_plan_in(&app, &settings, bundled_upgrade_manifest().ok().as_ref(), pair, target, from_override)
}

pub fn upgrade_plan_in(
    app: &AppPaths,
    settings: &ToolkitSettings,
    manifest: Option<&UpgradeManifest>,
    pair: PairId,
    install: &InstallTarget,
    from_override: Option<String>,
) -> Result<UpgradePlan, DriverError> {
    let detected = detect_installed_version_in(app, settings, pair, install)?.plugin;
    let Some(manifest) = manifest else {
        return Ok(UpgradePlan {
            manifest_found: false,
            requires_full: false,
            detected,
            target: String::new(),
            preview: vec!["No upgrade manifest found - full build only.".into()],
        });
    };
    let target = manifest.current.clone();
    let from_version = from_override.or_else(|| detected.clone()).unwrap_or_else(|| NOT_DEPLOYED.into());
    let conversion_id = pair.as_str();
    let union = resolve_family_union(manifest, Some(&from_version), &target, conversion_id);
    let forced = requires_forced_regen(manifest, Some(&from_version), &target, conversion_id);
    let requires_full = match (&union, &forced) {
        (Ok(families), Ok(forced)) => families.contains("ALL") || *forced,
        _ => false,
    };

    let preview = match union {
        Err(error) => format!("Cannot resolve upgrade plan: {error}"),
        Ok(_) if forced.unwrap_or(false) => {
            "Full clean build required by this upgrade (local output will be cleared).".into()
        }
        Ok(families) if families.is_empty() => {
            if from_version == target {
                "Already at the current version.".into()
            } else {
                format!("No changes for {} in this upgrade.", project_label(pair))
            }
        }
        Ok(families) => {
            let plan = resolve_upgrade_plan(&families).map_err(|error| DriverError::Other(error.to_string()))?;
            if plan.full_build {
                "Full build (no reuse).".into()
            } else {
                let output_format = match project_settings(settings, pair)?
                    .get("deploy_format")
                    .and_then(serde_json::Value::as_str)
                    .map(|format| format.trim().to_lowercase())
                    .as_deref()
                {
                    Some("expanded") => "Expanded BA2s",
                    Some("loose") => "loose files",
                    _ => "Standard BA2s",
                };
                format!(
                    "Will regenerate: {}; reuse complete local loose assets or restore them from the deployed BA2s; \
                     redeploy the complete mod as {output_format}.",
                    families.into_iter().collect::<Vec<_>>().join(", ")
                )
            }
        }
    };
    Ok(UpgradePlan { manifest_found: true, requires_full, detected, target, preview: vec![preview] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_manifest_is_a_full_build_only() {
        let tmp = tempfile::tempdir().unwrap();
        let settings = ToolkitSettings::from_path(tmp.path().join("variant.json"), tmp.path().join("editor.json"));
        let plan = upgrade_plan_in(&AppPaths::new(tmp.path()), &settings, None, PairId::Fo76Fo4, &InstallTarget::default(), None).unwrap();
        assert!(!plan.manifest_found && !plan.requires_full);
        assert_eq!(plan.preview, ["No upgrade manifest found - full build only."]);
    }
}
