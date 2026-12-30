//! The UI's view of `bacup_driver::services` as a trait, so fixtures and tests run on canned data.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bacup_driver::services::*;
use bacup_driver::{DiskUsage, DriverError, InstallTarget, PairId, RunRequest, StoreInstallStatus};
use mk_core::settings::ToolkitSettings;

pub trait Services: Send + Sync {
    fn detect_installed_version(&self, pair: PairId, target: &InstallTarget) -> Result<InstalledVersion, DriverError>;
    fn deploy_state(&self, request: &RunRequest) -> Result<DeployState, DriverError>;
    fn install_information(&self, pair: PairId) -> Result<InstallInformation, DriverError>;
    fn upgrade_plan(
        &self,
        pair: PairId,
        target: &InstallTarget,
        from_override: Option<String>,
    ) -> Result<UpgradePlan, DriverError>;
    fn install_audit(&self, request: &RunRequest) -> Result<AuditReport, DriverError>;
    fn install_repair(&self, request: &RunRequest) -> Result<Vec<String>, DriverError>;
    fn vortex_state(&self, request: &RunRequest) -> VortexState;
    fn vortex_add(&self, request: &RunRequest) -> Result<bool, DriverError>;
    fn vortex_check(&self, request: &RunRequest) -> Result<Vec<VortexCheck>, DriverError>;
    fn cleanup_discover(&self, context: &CleanupContext) -> Result<Vec<CleanupTarget>, DriverError>;
    fn cleanup_delete(&self, targets: &[CleanupTarget]) -> Result<CleanupResult, DriverError>;
    fn is_elevated(&self) -> bool;
    fn restart_elevated(&self) -> Result<(), DriverError>;
    fn tales_ini(&self, request: &RunRequest) -> Result<TalesIni, DriverError>;
    fn changelog(&self, pair: PairId) -> Result<Vec<VersionNotes>, DriverError>;
    fn known_issues(&self, pair: PairId) -> Result<Vec<String>, DriverError>;
    fn release_label(&self, pair: PairId) -> String;
    fn prepare_setup(&self, project: &str, settings: &ToolkitSettings) -> Result<SetupPrep, DriverError>;
    fn validate_game_path(&self, game: &str, path: &Path) -> Result<bool, DriverError>;
    fn validate_store_install(&self, game: &str, path: &Path) -> Result<StoreInstallStatus, DriverError>;
    fn extract_games(&self, jobs: &[ExtractJob]) -> Result<ExtractHandle, DriverError>;
    fn extracted_output_dir(&self, game: &str) -> PathBuf;
    fn reset_project_extractions(&self, project: &str, settings: &mut ToolkitSettings) -> Result<(), DriverError>;
    fn record_app_owned_extraction(
        &self,
        project: &str,
        settings: &mut ToolkitSettings,
        game: &str,
        out_dir: &Path,
    ) -> Result<(), DriverError>;
}

/// Canned, deterministic answers for fixtures and tests; touches no disk.
#[derive(Debug, Default)]
pub struct CannedServices {
    /// Changelog and known issues fail like a missing bundled manifest.
    pub no_manifest: bool,
}

#[allow(non_upper_case_globals)]
pub const FakeServices: CannedServices = CannedServices { no_manifest: false };

impl Services for CannedServices {
    fn detect_installed_version(&self, _: PairId, _: &InstallTarget) -> Result<InstalledVersion, DriverError> {
        Ok(InstalledVersion {
            plugin: Some("SeventySix.esm 0.0.1".into()),
            game_exe: Some("1.10.163".into()),
            checked_root: Some(PathBuf::from(r"C:\Games\Fallout 4")),
        })
    }

    fn deploy_state(&self, _: &RunRequest) -> Result<DeployState, DriverError> {
        Ok(DeployState {
            fusion_shaders_available: false,
            esm_exists: true,
            can_convert: true,
            convert_blocker: None,
            can_deploy_existing: true,
            can_deploy_companions: true,
            can_undeploy: true,
            can_add_fallout3: false,
            undeploy_targets: vec!["SeventySix.esm".into(), "Tales From Appalachia".into()],
            path_error: None,
            hint: String::new(),
        })
    }

    fn install_information(&self, pair: PairId) -> Result<InstallInformation, DriverError> {
        let source = bacup_driver::model::source_pairs::get_pair(pair).source_install_game;
        let status = |game: &str| StoreInstallStatus {
            game: game.into(),
            ok: true,
            store: Some("Steam".into()),
            message: String::new(),
        };
        Ok(InstallInformation {
            games: vec![
                InstallGame { display_name: "Fallout 4".into(), status: status("fo4") },
                InstallGame { display_name: crate::screens::setup::paths::game_label(source).into(), status: status(source) },
            ],
            extracted_dir: Some(PathBuf::from(r"C:\BACUP\extracted\fo76")),
            target_root: Some(PathBuf::from(r"C:\Games\Fallout 4\Data")),
            deploy_folder: Some(PathBuf::from(r"C:\Games\Fallout 4\Data")),
            ini_path: Some(PathBuf::from(r"D:\Documents\My Games\Fallout4\Fallout4Custom.ini")),
            warning: None,
        })
    }

    fn upgrade_plan(&self, _: PairId, _: &InstallTarget, _: Option<String>) -> Result<UpgradePlan, DriverError> {
        Ok(UpgradePlan {
            manifest_found: true,
            requires_full: false,
            detected: Some("alpha_v0.0.1".into()),
            target: "alpha_v0.0.2".into(),
            preview: vec!["Regenerate: weapons".into(), "Regenerate: armor".into()],
        })
    }

    fn install_audit(&self, _: &RunRequest) -> Result<AuditReport, DriverError> {
        Ok(AuditReport {
            error: None,
            plugin: None,
            note: None,
            archives: vec![
                ArchiveEntry { name: "SeventySix - Main.ba2".into(), present: true },
                ArchiveEntry { name: "SeventySix - Textures.ba2".into(), present: true },
            ],
            stale: Vec::new(),
        })
    }

    fn install_repair(&self, _: &RunRequest) -> Result<Vec<String>, DriverError> {
        Ok(vec!["Registered 2 archives".into()])
    }

    fn vortex_state(&self, _: &RunRequest) -> VortexState {
        let staging = PathBuf::from(r"D:\Vortex Mods\fallout4");
        let mod_name = "BACUP - Tales From Appalachia".to_owned();
        VortexState { mod_folder: Some(staging.join(&mod_name)), staging: Some(staging), mod_name }
    }

    fn vortex_add(&self, _: &RunRequest) -> Result<bool, DriverError> {
        Ok(true)
    }

    fn vortex_check(&self, _: &RunRequest) -> Result<Vec<VortexCheck>, DriverError> {
        let line = |ok: bool, text: &str| VortexCheck { ok, text: text.into() };
        Ok(vec![
            line(true, "The converted mod is in the game (24 files)."),
            line(false, "Fusion Papyrus is in Vortex but not in the game. Enable it under Mods and press Deploy Mods."),
            line(true, "9 of the needed mods are in the game."),
            line(false, "Turned off: SeventySix.esm. Turn them on in Vortex under Plugins."),
        ])
    }

    fn cleanup_discover(&self, _: &CleanupContext) -> Result<Vec<CleanupTarget>, DriverError> {
        let target = |key: &str, label: &str, gib: u64| CleanupTarget {
            key: key.into(),
            label: label.into(),
            detail: String::new(),
            paths: vec![PathBuf::from(format!(r"C:\BACUP\{key}"))],
            bytes: gib << 30,
        };
        Ok(vec![
            target("fo76_extracted", "Fallout 76 extracted data", 90),
            target("mod_output", "Loose mod output", 40),
            target("cache", "Conversion cache", 12),
        ])
    }

    fn cleanup_delete(&self, targets: &[CleanupTarget]) -> Result<CleanupResult, DriverError> {
        Ok(CleanupResult {
            freed_bytes: targets.iter().map(|t| t.bytes).sum(),
            deleted_keys: targets.iter().map(|t| t.key.clone()).collect(),
            removed: targets.iter().flat_map(|t| &t.paths).map(|p| p.display().to_string()).collect(),
            failures: Vec::new(),
        })
    }

    fn is_elevated(&self) -> bool {
        false
    }

    fn restart_elevated(&self) -> Result<(), DriverError> {
        Ok(())
    }

    fn tales_ini(&self, _: &RunRequest) -> Result<TalesIni, DriverError> {
        Ok(TalesIni::default())
    }

    fn changelog(&self, _: PairId) -> Result<Vec<VersionNotes>, DriverError> {
        if self.no_manifest {
            return Err(DriverError::Other("manifest unavailable".into()));
        }
        Ok(vec![
            VersionNotes { id: "alpha_v0.0.2".into(), current: true, notes: vec!["Faster conversion.".into()] },
            VersionNotes { id: "alpha_v0.0.1".into(), current: false, notes: vec!["First alpha.".into()] },
        ])
    }

    fn known_issues(&self, _: PairId) -> Result<Vec<String>, DriverError> {
        if self.no_manifest {
            return Err(DriverError::Other("manifest unavailable".into()));
        }
        Ok(vec!["Some power armor frames float.".into()])
    }

    fn release_label(&self, _: PairId) -> String {
        "Alpha 0.0.2".into()
    }

    fn prepare_setup(&self, _: &str, _: &ToolkitSettings) -> Result<SetupPrep, DriverError> {
        Ok(SetupPrep {
            game_roots: vec![("fo4".into(), PathBuf::from(r"C:\Games\Fallout 4"))],
            estimated_extract_gb: HashMap::from([("fo76".to_owned(), 90.0)]),
            space_usage: DiskUsage::default(),
        })
    }

    fn validate_game_path(&self, _: &str, path: &Path) -> Result<bool, DriverError> {
        Ok(!path.as_os_str().is_empty())
    }

    fn validate_store_install(&self, game: &str, path: &Path) -> Result<StoreInstallStatus, DriverError> {
        let ok = !path.as_os_str().is_empty();
        Ok(StoreInstallStatus {
            game: game.into(),
            ok,
            store: ok.then(|| "Steam".to_owned()),
            message: if ok { String::new() } else { "No install folder set".into() },
        })
    }

    fn extract_games(&self, _: &[ExtractJob]) -> Result<ExtractHandle, DriverError> {
        let handle = ExtractHandle::default();
        handle.report(0.4, "Extracting Fallout 76 archives (40%)");
        Ok(handle)
    }

    fn extracted_output_dir(&self, game: &str) -> PathBuf {
        PathBuf::from(format!(r"C:\BACUP\extracted\{game}"))
    }

    fn reset_project_extractions(&self, _: &str, _: &mut ToolkitSettings) -> Result<(), DriverError> {
        Ok(())
    }

    fn record_app_owned_extraction(
        &self,
        _: &str,
        _: &mut ToolkitSettings,
        _: &str,
        _: &Path,
    ) -> Result<(), DriverError> {
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct RealServices;

impl Services for RealServices {
    fn detect_installed_version(&self, pair: PairId, target: &InstallTarget) -> Result<InstalledVersion, DriverError> {
        detect_installed_version(pair, target)
    }
    fn deploy_state(&self, request: &RunRequest) -> Result<DeployState, DriverError> {
        deploy_state(request)
    }
    fn install_information(&self, pair: PairId) -> Result<InstallInformation, DriverError> {
        install_information(pair)
    }
    fn upgrade_plan(
        &self,
        pair: PairId,
        target: &InstallTarget,
        from_override: Option<String>,
    ) -> Result<UpgradePlan, DriverError> {
        upgrade_plan(pair, target, from_override)
    }
    fn install_audit(&self, request: &RunRequest) -> Result<AuditReport, DriverError> {
        install_audit(request)
    }
    fn install_repair(&self, request: &RunRequest) -> Result<Vec<String>, DriverError> {
        install_repair(request)
    }
    fn vortex_state(&self, request: &RunRequest) -> VortexState {
        vortex_state(request)
    }
    fn vortex_add(&self, request: &RunRequest) -> Result<bool, DriverError> {
        vortex_add(request)
    }
    fn vortex_check(&self, request: &RunRequest) -> Result<Vec<VortexCheck>, DriverError> {
        vortex_check(request)
    }
    fn cleanup_discover(&self, context: &CleanupContext) -> Result<Vec<CleanupTarget>, DriverError> {
        cleanup_discover(context)
    }
    fn cleanup_delete(&self, targets: &[CleanupTarget]) -> Result<CleanupResult, DriverError> {
        cleanup_delete(targets)
    }
    fn is_elevated(&self) -> bool {
        is_elevated()
    }
    fn restart_elevated(&self) -> Result<(), DriverError> {
        restart_elevated()
    }
    fn tales_ini(&self, request: &RunRequest) -> Result<TalesIni, DriverError> {
        tales_ini(request)
    }
    fn changelog(&self, pair: PairId) -> Result<Vec<VersionNotes>, DriverError> {
        changelog(pair)
    }
    fn known_issues(&self, pair: PairId) -> Result<Vec<String>, DriverError> {
        known_issues(pair)
    }
    fn release_label(&self, pair: PairId) -> String {
        release_label(pair)
    }
    fn prepare_setup(&self, project: &str, settings: &ToolkitSettings) -> Result<SetupPrep, DriverError> {
        prepare_setup(project, settings)
    }
    fn validate_game_path(&self, game: &str, path: &Path) -> Result<bool, DriverError> {
        validate_game_path(game, path)
    }
    fn validate_store_install(&self, game: &str, path: &Path) -> Result<StoreInstallStatus, DriverError> {
        validate_store_install(game, path)
    }
    fn extract_games(&self, jobs: &[ExtractJob]) -> Result<ExtractHandle, DriverError> {
        extract_games(jobs)
    }
    fn extracted_output_dir(&self, game: &str) -> PathBuf {
        bacup_driver::services_impl::setup::default_extracted_dir(game)
    }
    fn reset_project_extractions(&self, project: &str, settings: &mut ToolkitSettings) -> Result<(), DriverError> {
        reset_project_extractions(project, settings)
    }
    fn record_app_owned_extraction(
        &self,
        project: &str,
        settings: &mut ToolkitSettings,
        game: &str,
        out_dir: &Path,
    ) -> Result<(), DriverError> {
        record_app_owned_extraction(project, settings, game, out_dir)
    }
}
