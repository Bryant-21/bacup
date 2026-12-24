//! Slow: the UI calls it off-thread.

use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};

use mk_core::paths::AppPaths;
use mk_core::settings::{SettingsOptions, ToolkitSettings};

use crate::api::{DiskUsage, DriverError, PairId, RunMode, RunRequest, SpaceCheck, SpaceVolume};

use super::request_map::regen_paths;
use crate::regen::chain;

const GIB: u64 = 1 << 30;
// Measured fo76:fo4 with native assets, replace FO4 materials and PBR carry: 153 GiB loose, 88.6 GiB of BA2s.
// The base alone must cover that: a same-drive default run ran dry while packing at ~244 GB used.
const LOOSE_WORKSPACE_PEAK_BYTES: u64 = 160 * GIB;
const PACKED_MOD_PEAK_BYTES: u64 = 95 * GIB;
const UPGRADE_FO4_MATERIALS_BYTES: u64 = 20 * GIB;
const NATIVE_ASSETS_BYTES: u64 = 40 * GIB;
const DELETE_RESERVE_BYTES: u64 = 5 * GIB;
const SETTINGS_VARIANT: &str = "appalachia";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskStats {
    pub total: u64,
    pub free: u64,
}

/// `None` = the drive could not be measured; `Err` aborts the whole projection.
pub type UsageFn<'a> = &'a dyn Fn(&Path) -> io::Result<Option<DiskStats>>;

pub fn space_check(app: &AppPaths, request: &RunRequest) -> Result<SpaceCheck, DriverError> {
    if !request.chain.is_empty() {
        let checks = request.pairs().into_iter().map(|pair| space_check(app, &chain::step_request(request, pair)));
        return Ok(merge_space_checks(checks.collect::<Result<Vec<_>, _>>()?));
    }
    let settings = ToolkitSettings::open(SettingsOptions {
        shared_path: Some(app.shared_settings_path()),
        variant_path: Some(app.variant_settings_path(SETTINGS_VARIANT)),
        variant_id: SETTINGS_VARIANT.into(),
        ..Default::default()
    });
    let paths = regen_paths(app, &settings, request)?;
    let deploy_root = paths.deploy_data_dir.clone().unwrap_or_else(|| paths.target_data_dir.clone());
    let archive_root = disk_space_archive_root(&paths.output_root, &deploy_root, request.deploy, !request.deploy_loose, request.deploy_loose);
    let (loose_estimate, packed_estimate) =
        space_estimates(request.pair, request.native_assets, request.upgrade_fo4_materials)?;
    let plan = SpacePlan {
        output_root: paths.output_root.clone(),
        archive_root,
        deploy_root,
        mod_name: paths.mod_name.clone(),
        loose_estimate,
        packed_estimate,
    };
    let scan = || Ok(scan_disk_usage(&plan.output_root, &plan.deploy_root, &plan.mod_name));
    let mut check = check_space(&plan, &scan, &disk_usage_for_target);
    if deletes_while_packing(request) {
        take_off_deleted_files(&mut check.volumes, plan.loose_estimate, plan.packed_estimate);
    }
    Ok(check)
}

/// Whether loose files go during packing: not when a bake still reads them, or in an upgrade or user mod.
fn deletes_while_packing(request: &RunRequest) -> bool {
    request.delete_while_packing
        && request.mode == RunMode::Full
        && request.deploy
        && !request.deploy_loose
        && !request.stream_archives
        && !(request.bake_lighting || request.bake_world || request.write_lodl)
        && request.user_mod.is_none()
        && !matches!(request.pair, PairId::FolonFo4 | PairId::Fo4Starfield)
}

/// The loose files go as the BA2s grow, so a drive that holds both needs only the larger, plus the batch being packed
/// and the BA2 index.
pub fn take_off_deleted_files(volumes: &mut [SpaceVolume], loose: u64, packed: u64) {
    for volume in volumes.iter_mut().filter(|volume| volume.labels.len() > 1) {
        volume.required_bytes = volume.required_bytes.saturating_sub(loose.min(packed).saturating_sub(DELETE_RESERVE_BYTES));
    }
}

pub fn disk_space_archive_root(
    output_root: &Path,
    deploy_root: &Path,
    deploy: bool,
    direct_deploy_archives: bool,
    deploy_loose: bool,
) -> PathBuf {
    if deploy && (direct_deploy_archives || deploy_loose) { deploy_root } else { output_root }.to_path_buf()
}

pub struct SpacePlan {
    pub output_root: PathBuf,
    pub archive_root: PathBuf,
    /// Where deployed archives sit (`deploy_data_dir`, else the target Data dir).
    pub deploy_root: PathBuf,
    pub mod_name: String,
    pub loose_estimate: u64,
    pub packed_estimate: u64,
}

/// A failed scan counts as an empty one; a failed projection is redone with every drive unmeasurable.
pub fn check_space(
    plan: &SpacePlan,
    scan: &dyn Fn() -> io::Result<DiskUsage>,
    usage: UsageFn,
) -> SpaceCheck {
    let summary = scan().unwrap_or_else(|error| {
        log::warn!("Disk usage scan failed: {error}");
        DiskUsage::default()
    });
    let loose = plan.loose_estimate.max(summary.mod_output.saturating_sub(summary.mod_ba2));
    let packed = plan.packed_estimate.max(summary.mod_ba2).max(summary.deployed_ba2);
    let project = |usage: UsageFn| project_disk_space(&plan.output_root, &plan.archive_root, loose, packed, usage);
    let volumes = project(usage).unwrap_or_else(|error| {
        log::warn!("Available disk space scan failed: {error}");
        project(&|_| Ok(None)).unwrap_or_default()
    });
    SpaceCheck { volumes, usage: summary }
}

/// A chained run's need: every pair's run stays on disk (a later pair builds on an earlier one), so
/// each drive needs the sum, and the usage is every run's together.
pub fn merge_space_checks(checks: Vec<SpaceCheck>) -> SpaceCheck {
    let mut merged = SpaceCheck::default();
    for check in checks {
        for volume in check.volumes {
            match merged.volumes.iter_mut().find(|known| known.key == volume.key) {
                Some(known) => {
                    known.required_bytes += volume.required_bytes;
                    for label in volume.labels {
                        if !known.labels.contains(&label) {
                            known.labels.push(label);
                        }
                    }
                }
                None => merged.volumes.push(volume),
            }
        }
        let usage = &mut merged.usage;
        usage.extracted += check.usage.extracted;
        usage.mod_output += check.usage.mod_output;
        usage.mod_ba2 += check.usage.mod_ba2;
        usage.deployed_ba2 += check.usage.deployed_ba2;
    }
    merged
}

pub fn space_estimates(pair: PairId, native_assets: bool, upgrade_fo4_materials: bool) -> Result<(u64, u64), DriverError> {
    let (loose, packed) = match pair {
        PairId::Fo76Fo4 => (LOOSE_WORKSPACE_PEAK_BYTES, PACKED_MOD_PEAK_BYTES),
        // Estimate: the combined FNV+FO3 allowance (25/10 GiB) split by content size, FNV ~60%, FO3 ~40%.
        PairId::FnvFo4 => (15 * GIB, 6 * GIB),
        PairId::Fo3Fo4 => (10 * GIB, 4 * GIB),
        PairId::SkyrimSeFo4 => (25 * GIB, 15 * GIB),
        PairId::StarfieldFo4 => (75 * GIB, 45 * GIB),
        // shortcut: conservative allowance from installed content size; replace with measured output after a full conversion.
        PairId::OblivionRemasteredFo4 => (180 * GIB, 120 * GIB),
        // shortcut: the FO4 Starfield-pair allowance; replace with measured output after a full Commonwealth conversion.
        PairId::Fo4Starfield => (25 * GIB, 15 * GIB),
        // Measured: the repacked archives, plugin and precombine sidecars are 34 GiB; data/ holds a few MiB.
        PairId::FolonFo4 => (40 * GIB, 40 * GIB),
    };
    let native = native_assets && pair == PairId::Fo76Fo4;
    let upgrade = upgrade_fo4_materials && native;
    let extra = if upgrade { UPGRADE_FO4_MATERIALS_BYTES } else { 0 } + if native { NATIVE_ASSETS_BYTES } else { 0 };
    Ok((loose + extra, packed + extra))
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn normcase(path: &Path) -> String {
    absolute(path).to_string_lossy().replace('/', "\\").to_lowercase()
}

pub fn volume_key(path: &Path) -> String {
    let abs = absolute(path);
    match abs.components().next() {
        Some(Component::Prefix(prefix)) => prefix.as_os_str().to_string_lossy().to_lowercase(),
        Some(anchor) => anchor.as_os_str().to_string_lossy().to_lowercase(),
        None => String::new(),
    }
}

pub fn project_disk_space(
    output_root: &Path,
    archive_root: &Path,
    loose_bytes: u64,
    packed_bytes: u64,
    usage: UsageFn,
) -> io::Result<Vec<SpaceVolume>> {
    let mut grouped: Vec<(String, PathBuf, Vec<String>, u64)> = Vec::new();
    for (path, label, required) in
        [(output_root, "loose workspace", loose_bytes), (archive_root, "packed BA2s", packed_bytes)]
    {
        let key = volume_key(path);
        match grouped.iter_mut().find(|entry| entry.0 == key) {
            Some(entry) => {
                entry.2.push(label.into());
                entry.3 += required;
            }
            None => grouped.push((key, path.to_path_buf(), vec![label.into()], required)),
        }
    }
    grouped
        .into_iter()
        .map(|(key, path, labels, required_bytes)| {
            let stats = usage(&path)?;
            Ok(SpaceVolume {
                key,
                path,
                labels,
                required_bytes,
                total_bytes: stats.map_or(0, |s| s.total),
                free_bytes: stats.map(|s| s.free),
            })
        })
        .collect()
}

/// Generated `.ba2`/`.bsa` bytes in the output root and in the deploy root; an archive reachable
/// through both counts once, and a deploy root equal to the output root counts as 0.
pub fn mod_archive_sizes(output_root: &Path, deploy_root: &Path, mod_name: &str) -> (u64, u64) {
    let mut seen_roots = HashSet::new();
    let mut seen_archives = HashSet::new();
    let mut totals = [0u64; 2];
    for (total, root) in totals.iter_mut().zip([output_root, deploy_root]) {
        if !seen_roots.insert(normcase(root)) {
            continue;
        }
        let archives = mk_build::archive_plan::discover_mod_archives(root, mod_name, &["ba2", "bsa"]).unwrap_or_default();
        for archive in archives {
            if seen_archives.insert(normcase(&archive)) {
                *total += std::fs::metadata(&archive).map_or(0, |m| m.len());
            }
        }
    }
    (totals[0], totals[1])
}

pub fn scan_disk_usage(output_root: &Path, deploy_root: &Path, mod_name: &str) -> DiskUsage {
    let (mod_ba2, deployed_ba2) = mod_archive_sizes(output_root, deploy_root, mod_name);
    DiskUsage { extracted: 0, mod_output: mod_ba2, mod_ba2, deployed_ba2 }
}

/// Usage of the first existing ancestor (the drive may not hold the folder yet).
pub fn disk_usage_for_target(path: &Path) -> io::Result<Option<DiskStats>> {
    disk_usage_walk_up(path, &query_disk)
}

pub fn disk_usage_walk_up(path: &Path, query: &dyn Fn(&Path) -> io::Result<DiskStats>) -> io::Result<Option<DiskStats>> {
    let mut candidate = absolute(path);
    while !source_vfs::exists(&candidate) {
        match candidate.parent() {
            Some(parent) => candidate = parent.to_path_buf(),
            None => return Ok(None),
        }
    }
    Ok(query(&candidate).ok())
}

#[cfg(windows)]
fn query_disk(path: &Path) -> io::Result<DiskStats> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
    // SAFETY: `wide` is NUL-terminated and the three out-pointers are live locals.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(DiskStats { total, free }) }
}

#[cfg(not(windows))]
fn query_disk(_path: &Path) -> io::Result<DiskStats> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_while_packing_lowers_only_a_drive_that_holds_both() {
        let volumes = |archives: &str| {
            let mut volumes =
                project_disk_space(Path::new("C:/out"), Path::new(archives), 160 * GIB, 95 * GIB, &|_| Ok(None)).unwrap();
            take_off_deleted_files(&mut volumes, 160 * GIB, 95 * GIB);
            volumes.iter().map(|volume| volume.required_bytes / GIB).collect::<Vec<_>>()
        };
        assert_eq!(volumes("C:/deploy"), [165]);
        assert_eq!(volumes("D:/deploy"), [160, 95]);
        let on = RunRequest { delete_while_packing: true, deploy: true, ..RunRequest::default() };
        assert!(deletes_while_packing(&on));
        assert!(!deletes_while_packing(&RunRequest { delete_while_packing: false, ..on.clone() }));
        assert!(!deletes_while_packing(&RunRequest { bake_world: true, ..on }));
    }
}
