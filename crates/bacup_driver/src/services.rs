//! Everything BACUP's UI calls beyond [`crate::Driver`]. Names and shapes are the contract with
//! `bacup_app::services::Services`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use mk_core::settings::ToolkitSettings;
pub use mk_index::extract_job::{ExtractHandle, ExtractJob, ExtractResult};

use crate::api::{DiskUsage, DriverError, InstallTarget, PairId, RunRequest, StoreInstallStatus};
pub use crate::real_driver::vortex::{VortexCheck, VortexState};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstalledVersion {
    pub plugin: Option<String>,
    pub game_exe: Option<String>,
    pub checked_root: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeployState {
    pub fusion_shaders_available: bool,
    pub esm_exists: bool,
    pub can_convert: bool,
    /// Why `can_convert` is false, for the first of the request's pairs that cannot run.
    pub convert_blocker: Option<String>,
    pub can_deploy_existing: bool,
    pub can_deploy_companions: bool,
    pub can_undeploy: bool,
    /// New Vegas is converted and installed and Fallout 3 is not: Fallout 3 can be converted alone.
    pub can_add_fallout3: bool,
    pub undeploy_targets: Vec<String>,
    pub path_error: Option<String>,
    pub hint: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallGame {
    pub display_name: String,
    pub status: StoreInstallStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstallInformation {
    pub games: Vec<InstallGame>,
    pub extracted_dir: Option<PathBuf>,
    pub target_root: Option<PathBuf>,
    pub deploy_folder: Option<PathBuf>,
    pub ini_path: Option<PathBuf>,
    pub warning: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpgradePlan {
    pub manifest_found: bool,
    pub requires_full: bool,
    pub detected: Option<String>,
    pub target: String,
    pub preview: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub name: String,
    pub present: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuditReport {
    pub error: Option<String>,
    /// The plugin row; shown, but only the archives and `stale` decide whether a repair is offered.
    pub plugin: Option<ArchiveEntry>,
    /// "No INI target ..." / "INI not found: ..."; shown as a warning.
    pub note: Option<String>,
    pub archives: Vec<ArchiveEntry>,
    pub stale: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CleanupContext {
    pub project: String,
    pub request: RunRequest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupTarget {
    pub key: String,
    pub label: String,
    pub detail: String,
    pub paths: Vec<PathBuf>,
    pub bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CleanupResult {
    pub freed_bytes: u64,
    pub deleted_keys: Vec<String>,
    pub removed: Vec<String>,
    pub failures: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TalesIni {
    pub path: Option<PathBuf>,
    pub text: Option<String>,
    /// The installed `FusionHUD.toml`, shown beside Tales' settings.
    pub fusion_hud_text: Option<String>,
    /// Each bundled standalone B21 mod's settings: (name, shipped TOML, installed TOML).
    pub split_mods: Vec<(String, String, Option<String>)>,
    /// Fusion Framework's settings (New Game Start, Fixes): (shipped TOML, installed TOML).
    pub framework: Option<(String, Option<String>)>,
    /// Fusion Papyrus's settings (Papyrus engine fixes, experimental VM switches): (shipped TOML, installed TOML).
    pub papyrus: Option<(String, Option<String>)>,
    /// The mods with a new-game start this install offers: installed by the pair, or already in the Data folder.
    pub start_mods: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionNotes {
    pub id: String,
    pub current: bool,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SetupPrep {
    pub game_roots: Vec<(String, PathBuf)>,
    /// Per source game, as the wizard keeps it; games without a known install are absent.
    pub estimated_extract_gb: HashMap<String, f64>,
    pub space_usage: DiskUsage,
}

pub fn detect_installed_version(pair: PairId, target: &InstallTarget) -> Result<InstalledVersion, DriverError> {
    crate::services_impl::install::detect_installed_version(pair, target)
}

pub fn deploy_state(request: &RunRequest) -> Result<DeployState, DriverError> {
    crate::services_impl::install::deploy_state(request)
}

pub fn install_information(pair: PairId) -> Result<InstallInformation, DriverError> {
    crate::services_impl::install::install_information(pair)
}

pub fn upgrade_plan(pair: PairId, target: &InstallTarget, from_override: Option<String>) -> Result<UpgradePlan, DriverError> {
    crate::services_impl::upgrade::upgrade_plan(pair, target, from_override)
}

pub fn install_audit(request: &RunRequest) -> Result<AuditReport, DriverError> {
    crate::services_impl::install::install_audit(request)
}

pub fn install_repair(request: &RunRequest) -> Result<Vec<String>, DriverError> {
    crate::services_impl::install::install_repair(request)
}

pub fn vortex_state(request: &RunRequest) -> VortexState {
    let (_, settings) = crate::services_impl::open_context();
    crate::real_driver::vortex::state(&settings, request)
}

/// Has Vortex install BACUP's placeholder mod; false when the player has to install its zip by hand.
pub fn vortex_add(request: &RunRequest) -> Result<bool, DriverError> {
    let (app, _) = crate::services_impl::open_context();
    crate::real_driver::vortex::add(&app, request)
}

pub fn vortex_check(request: &RunRequest) -> Result<Vec<VortexCheck>, DriverError> {
    let (app, settings) = crate::services_impl::open_context();
    crate::real_driver::vortex::check(&app, &settings, request)
}

pub fn cleanup_discover(context: &CleanupContext) -> Result<Vec<CleanupTarget>, DriverError> {
    crate::services_impl::cleanup::cleanup_discover(context)
}

pub fn cleanup_delete(targets: &[CleanupTarget]) -> Result<CleanupResult, DriverError> {
    crate::services_impl::cleanup::cleanup_delete(targets)
}

pub fn is_elevated() -> bool {
    crate::services_impl::cleanup::is_elevated()
}

pub fn restart_elevated() -> Result<(), DriverError> {
    crate::services_impl::cleanup::restart_elevated()
}

pub fn tales_ini(request: &RunRequest) -> Result<TalesIni, DriverError> {
    crate::services_impl::tales::tales_ini(request)
}

pub fn changelog(pair: PairId) -> Result<Vec<VersionNotes>, DriverError> {
    crate::services_impl::notes::changelog(pair)
}

pub fn known_issues(pair: PairId) -> Result<Vec<String>, DriverError> {
    crate::services_impl::notes::known_issues(pair)
}

/// Formats a release label: "alpha_v0.0.1" -> "Alpha 0.0.1", "beta1.0.0" -> "Beta 1.0.0".
pub fn format_release_label(release_id: &str) -> String {
    let normalized = release_id.trim();
    for stage in ["Alpha", "Beta"] {
        let n = stage.len();
        if normalized.len() >= n && normalized.is_char_boundary(n) && normalized[..n].eq_ignore_ascii_case(stage) {
            let suffix = normalized[n..].trim_matches(|c| " _-vV".contains(c));
            if !suffix.is_empty() {
                return format!("{stage} {suffix}");
            }
        }
    }
    if normalized.is_empty() { "Current Release".into() } else { normalized.into() }
}

pub fn release_label(_pair: PairId) -> String {
    crate::model::upgrade_manifest::bundled_upgrade_manifest()
        .map(|manifest| format_release_label(&manifest.current))
        .unwrap_or_else(|_| format_release_label(""))
}

pub fn prepare_setup(project: &str, settings: &ToolkitSettings) -> Result<SetupPrep, DriverError> {
    crate::services_impl::setup::prepare_setup(project, settings)
}

pub fn validate_game_path(game: &str, path: &Path) -> Result<bool, DriverError> {
    crate::services_impl::setup::validate_game_path(game, path)
}

pub fn validate_store_install(game: &str, path: &Path) -> Result<StoreInstallStatus, DriverError> {
    crate::services_impl::setup::validate_store_install(game, path)
}

pub fn extract_games(jobs: &[ExtractJob]) -> Result<ExtractHandle, DriverError> {
    crate::services_impl::extract::extract_games(jobs)
}

pub fn reset_project_extractions(project: &str, settings: &mut ToolkitSettings) -> Result<(), DriverError> {
    crate::services_impl::setup::reset_project_extractions(project, settings)
}

pub fn record_app_owned_extraction(
    project: &str,
    settings: &mut ToolkitSettings,
    game: &str,
    out_dir: &Path,
) -> Result<(), DriverError> {
    crate::services_impl::setup::record_app_owned_extraction(project, settings, game, out_dir)
}
