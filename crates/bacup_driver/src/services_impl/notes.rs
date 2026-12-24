use crate::api::{DriverError, PairId};
use crate::model::upgrade_manifest::{ManifestError, UpgradeManifest, bundled_upgrade_manifest};
use crate::services::VersionNotes;

/// An unloadable manifest reads as no notes.
pub fn changelog_from(manifest: Result<UpgradeManifest, ManifestError>, pair: PairId) -> Vec<VersionNotes> {
    let Ok(manifest) = manifest else { return Vec::new() };
    manifest
        .versions
        .iter()
        .rev()
        .filter_map(|version| {
            let notes = version.notes_for_conversion(pair.as_str());
            (!notes.is_empty()).then(|| VersionNotes { id: version.id.clone(), current: version.id == manifest.current, notes })
        })
        .collect()
}

pub fn known_issues_from(manifest: Result<UpgradeManifest, ManifestError>, pair: PairId) -> Vec<String> {
    manifest.map(|m| m.known_issues_for_conversion(pair.as_str())).unwrap_or_default()
}

pub fn changelog(pair: PairId) -> Result<Vec<VersionNotes>, DriverError> {
    Ok(changelog_from(bundled_upgrade_manifest(), pair))
}

pub fn known_issues(pair: PairId) -> Result<Vec<String>, DriverError> {
    Ok(known_issues_from(bundled_upgrade_manifest(), pair))
}
