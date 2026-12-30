//! Every `--fixture <name>` is registered here; the owning module's `fixture()` supplies the state.

use bacup_driver::{Driver, FakeDriver};

use crate::app::App;
use crate::screens::main_view::{self, action_bar, conversion_settings, install_audit, storage as main_storage};
use crate::screens::setup::{agreements, extraction, features, paths, storage as setup_storage, welcome};
use crate::{dialogs, menu, music, screens, tools};

pub const NAMES: &[&str] = &[
    "main-idle",
    "main-idle-logs",
    "main-running",
    "main-running-logs",
    "main-error",
    "main-error-logs",
    "main-cancelled",
    "main-cancelled-logs",
    "main-completed",
    "main-completed-logs",
    "main-other-project",
    "picker",
    "picker-second-selected",
    "setup-0-welcome",
    "setup-1-agreements",
    "setup-1-agreements-ready",
    "setup-2-features-tales",
    "setup-2-features-other",
    "setup-3-storage-preparing",
    "setup-3-storage",
    "setup-4-paths-valid",
    "setup-4-paths-invalid",
    "setup-5-extracting",
    "setup-5-extraction-error",
    "setup-5-nothing-to-extract",
    "main-settings-mo2-packed",
    "main-settings-loose-game",
    "main-settings-native-on",
    "main-settings-wasteland-faces",
    "main-settings-native-starfield",
    "main-settings-london",
    "main-settings-advanced-open",
    "main-settings-companions-open",
    "main-settings-running-disabled",
    "main-settings-upgrade-available",
    "main-settings-upgrade-forced-full",
    "main-settings-native-pbr",
    "main-settings-install-info-open",
    "main-settings-mo2-loose",
    "main-settings-vortex-new",
    "main-settings-vortex-ready",
    "main-settings-vortex-checked",
    "main-storage-admin-error",
    "main-audit-error",
    "cleanup-scan-error",
    "setup-4-paths-loading",
    "main-storage-single-drive",
    "main-storage-two-drives",
    "main-storage-admin",
    "main-audit-ok",
    "main-audit-stale",
    "main-actions-running",
    "music-off",
    "music-playing",
    "music-paused",
    "music-preparing",
    "music-idle-waiting",
    "prefs-general",
    "prefs-paths-fo4",
    "prefs-paths-fo76-pts",
    "prefs-paths-starfield",
    "prefs-paths-script-sources",
    "prefs-extraction-no-root",
    "prefs-extraction-not-extracted",
    "prefs-extraction-up-to-date",
    "prefs-extraction-running",
    "about",
    "theme",
    "theme-fallout76-customised",
    "theme-starfield",
    "changelog",
    "changelog-empty",
    "known-issues",
    "known-issues-empty",
    "credits",
    "confirm-rerun-setup",
    "confirm-undeploy-tales",
    "confirm-undeploy-other",
    "preflight",
    "preflight-optional-only-visible",
    "nexus-companions",
    "space-wait",
    "space-warning-red",
    "space-warning-yellow",
    "space-warning-blocked",
    "space-warning-unmeasurable",
    "cleanup",
    "cleanup-empty",
    "cleanup-scanning",
    "cleanup-deleting",
    "cleanup-result-ok",
    "cleanup-result-failed",
    "completion-deployed",
    "completion-vortex",
    "completion-built-only",
    "completion-built-only-ini",
    "completion-with-failures",
    "completion-undeployed",
    "completion-companions",
    "completion-resumed",
    "completion-existing-deployed",
    "tales-config-first-page",
    "tales-config-search",
    "tales-config-color",
    "tales-config-with-edits",
    "tales-config-no-ini",
    "tales-config-load-error",
    "menu-app-open",
    "menu-help-open",
    "menu-setup-open",
    "menu-tools-open",
    "menu-credits-open",
    "error-popup",
    "error-popup-long-details",
    "catalog-editor-open",
    "texture-upgrader-result",
];

/// Every module that owns fixtures; first `Some` wins.
const OWNERS: &[fn(&str) -> Option<App>] = &[
    main_view::fixture,
    conversion_settings::fixture,
    main_storage::fixture,
    install_audit::fixture,
    action_bar::fixture,
    screens::picker::fixture,
    welcome::fixture,
    agreements::fixture,
    features::fixture,
    setup_storage::fixture,
    paths::fixture,
    extraction::fixture,
    music::fixture,
    menu::fixture,
    dialogs::preferences::fixture,
    dialogs::about::fixture,
    dialogs::theme::fixture,
    dialogs::changelog::fixture,
    dialogs::known_issues::fixture,
    dialogs::credits::fixture,
    dialogs::confirm::fixture,
    dialogs::preflight::fixture,
    dialogs::nexus_companions::fixture,
    dialogs::space_warning::fixture,
    dialogs::cleanup::fixture,
    dialogs::completion::fixture,
    dialogs::tales_config::fixture,
    dialogs::error_popup::fixture,
    tools::fixture,
];

pub fn build(name: &str) -> Result<App, String> {
    if !NAMES.contains(&name) {
        return Err(format!("unknown fixture {name:?}; `--fixture list` prints the registered names"));
    }
    OWNERS.iter().find_map(|owner| owner(name)).ok_or_else(|| format!("fixture {name:?} has no owner"))
}

/// Feeds the first `max_events` events of an ndjson stream through a [`FakeDriver`] into the active project's `RunState`.
pub fn replay(app: &mut App, ndjson: &str, max_events: usize) {
    let driver = FakeDriver::from_ndjson(ndjson).expect("fixture stream parses");
    let handle = driver.start_run(Default::default()).expect("fake driver starts");
    let project = app.active_project;
    for event in handle.events.iter().take(max_events) {
        app.deliver_event(project, &event);
    }
    app.driver = std::sync::Arc::new(driver);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_all_build() {
        let mut seen = std::collections::HashSet::new();
        assert!(NAMES.iter().all(|name| seen.insert(*name)));
        for name in NAMES {
            assert!(build(name).is_ok(), "{name}");
        }
        assert!(build("nope").is_err());
    }
}
