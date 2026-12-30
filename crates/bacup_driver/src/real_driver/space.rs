//! Slow: the UI calls it off-thread.

use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};

use mk_core::paths::AppPaths;
use mk_core::settings::{SettingsOptions, ToolkitSettings};

use crate::api::{DiskUsage, DriverError, PairId, RunMode, RunRequest, SpaceCheck, SpaceLevel, SpaceVolume};

use super::nexus_companions::pbr_allowed;
use super::request_map::regen_paths;
use crate::regen::chain;

const GIB: u64 = 1 << 30;
// Measured fo76:fo4 with native assets, replace FO4 materials and PBR carry: 153 GiB loose, 88.6 GiB of BA2s.
// The base alone must cover that: a same-drive default run ran dry while packing at ~244 GB used.
const LOOSE_WORKSPACE_PEAK_BYTES: u64 = 160 * GIB;
const PACKED_MOD_PEAK_BYTES: u64 = 95 * GIB;
const UPGRADE_FO4_MATERIALS_BYTES: u64 = 20 * GIB;
const NATIVE_ASSETS_BYTES: u64 = 40 * GIB;
/// The estimates are measured on 4 KiB blocks.
const MEASURED_BLOCK_BYTES: u64 = 4096;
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
    let mut check = if request.chain.is_empty() {
        pair_space_check(app, request)?
    } else {
        let checks = request.pairs().into_iter().map(|pair| pair_space_check(app, &chain::step_request(request, pair)));
        merge_space_checks(checks.collect::<Result<Vec<_>, _>>()?)
    };
    if request.mode == RunMode::Full && request.user_mod.is_none() && request.pairs().into_iter().all(|pair| loose_file_count(pair) > 0) {
        block_hopeless(&mut check.volumes);
    }
    Ok(check)
}

/// The estimates carry up to a third of reserve, so only a drive under two thirds of the need is certain to run full.
fn block_hopeless(volumes: &mut [SpaceVolume]) {
    for volume in volumes {
        volume.blocked = volume.free_bytes.is_some_and(|free| free.saturating_mul(3) < volume.required_bytes.saturating_mul(2));
    }
}

fn pair_space_check(app: &AppPaths, request: &RunRequest) -> Result<SpaceCheck, DriverError> {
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
        space_estimates(request.pair, request.native_assets && pbr_allowed(app.app_root(), &settings, request), request.upgrade_fo4_materials)?;
    let block = block_bytes(&paths.output_root);
    let files = if request.user_mod.is_some() { 0 } else { loose_file_count(request.pair) };
    let block_loss = block_loss_bytes(files, block);
    let loose_estimate = loose_estimate + block_loss;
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
    if let Some(volume) = check.volumes.iter_mut().find(|volume| volume.key == volume_key(&plan.output_root)) {
        if block_loss > GIB {
            volume.notes.push(format!(
                "This drive uses blocks of {} KB, and every file takes at least one. A conversion writes about {files} files, \
                 so it needs about {} GB more here than on a drive with the usual 4 KB blocks (NTFS).",
                block / 1024,
                block_loss / GIB
            ));
        }
        // Counting the old files takes a while, so only when the answer matters.
        if volume.level() != SpaceLevel::Green {
            let old = tree_size(&plan.output_root, block);
            take_off_old_files(volume, &plan, old, check.usage.mod_ba2);
        }
    }
    Ok(check)
}

/// A new run writes over the last run's loose files, so they are no extra need. Its archives stay until the new ones are done.
fn take_off_old_files(volume: &mut SpaceVolume, plan: &SpacePlan, old: TreeSize, old_archives: u64) {
    if old.files == 0 {
        return;
    }
    let loose = old.bytes.saturating_sub(old_archives).min(plan.loose_estimate);
    volume.required_bytes = volume.required_bytes.saturating_sub(loose);
    volume.notes.push(format!(
        "{} already holds {} GB in {} files from an earlier conversion. A new one writes over them.",
        plan.output_root.display(),
        old.bytes / GIB,
        old.files
    ));
}

/// Loose files of one finished conversion, 0 where none was measured.
fn loose_file_count(pair: PairId) -> u64 {
    match pair {
        PairId::Fo76Fo4 => 1_650_000,
        PairId::FnvFo4 => 270_000,
        PairId::Fo3Fo4 => 260_000,
        PairId::SkyrimSeFo4 => 350_000,
        PairId::StarfieldFo4 => 760_000,
        PairId::OblivionRemasteredFo4 => 400_000,
        PairId::Fo4Starfield | PairId::FolonFo4 => 0,
    }
}

/// Most converted files are far smaller than a big block, so about nine tenths of one is lost per file (measured from
/// the file sizes of finished conversions at 128 KiB to 1 MiB).
fn block_loss_bytes(files: u64, block: u64) -> u64 {
    files * block.saturating_sub(MEASURED_BLOCK_BYTES) / 10 * 9
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TreeSize {
    pub files: u64,
    pub bytes: u64,
}

/// What a folder takes on a drive with blocks of `block` bytes. Links are not followed.
pub fn tree_size(root: &Path, block: u64) -> TreeSize {
    let mut size = TreeSize::default();
    for entry in walkdir::WalkDir::new(root).into_iter().flatten().filter(|entry| entry.file_type().is_file()) {
        size.files += 1;
        size.bytes += entry.metadata().map_or(0, |meta| meta.len()).next_multiple_of(block.max(1));
    }
    size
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
                    for note in volume.notes {
                        if !known.notes.contains(&note) {
                            known.notes.push(note);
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
        // Measured on finished conversions, plus about a fifth: 26/14, 27/13, 47/26, 211/119 and 67/42 GiB.
        PairId::FnvFo4 => (32 * GIB, 17 * GIB),
        PairId::Fo3Fo4 => (32 * GIB, 16 * GIB),
        PairId::SkyrimSeFo4 => (56 * GIB, 32 * GIB),
        PairId::StarfieldFo4 => (250 * GIB, 140 * GIB),
        PairId::OblivionRemasteredFo4 => (80 * GIB, 50 * GIB),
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
    // The drive behind a linked folder is the one that fills up.
    let abs = absolute(&crate::unified::sources::resolve_lenient(path));
    match abs.components().next() {
        Some(Component::Prefix(prefix)) => prefix.as_os_str().to_string_lossy().trim_start_matches(r"\\?\").to_lowercase(),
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
                notes: Vec::new(),
                blocked: false,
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

/// The smallest piece of the drive a file can take; the usual one when it cannot be asked.
#[cfg(windows)]
pub fn block_bytes(path: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceW, GetVolumePathNameW};

    let resolved = crate::unified::sources::resolve_lenient(&absolute(path));
    let wide: Vec<u16> = resolved.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut root = vec![0u16; wide.len().max(260) + 1];
    let (mut sectors, mut bytes, mut free, mut total) = (0u32, 0u32, 0u32, 0u32);
    // SAFETY: both strings are NUL-terminated, `root` is as long as stated and the out-pointers are live locals.
    let ok = unsafe {
        GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
            && GetDiskFreeSpaceW(root.as_ptr(), &mut sectors, &mut bytes, &mut free, &mut total) != 0
    };
    if ok { (u64::from(sectors) * u64::from(bytes)).max(1) } else { MEASURED_BLOCK_BYTES }
}

#[cfg(not(windows))]
pub fn block_bytes(_path: &Path) -> u64 {
    MEASURED_BLOCK_BYTES
}

#[cfg(not(windows))]
fn query_disk(_path: &Path) -> io::Result<DiskStats> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_blocks_raise_the_need_to_what_the_files_take() {
        // Measured from the file sizes of a finished Fallout 76 conversion: 142 GiB on 4 KiB blocks.
        for (block_kib, measured_gib) in [(128, 316), (256, 505), (512, 889), (1024, 1663)] {
            let estimate = 142 + block_loss_bytes(loose_file_count(PairId::Fo76Fo4), block_kib << 10) / GIB;
            assert!(estimate.abs_diff(measured_gib) * 10 <= measured_gib, "{block_kib} KiB: {estimate} for {measured_gib}");
        }
        assert_eq!(block_loss_bytes(1_650_000, 4096), 0);
        assert_eq!(block_loss_bytes(1_650_000, 512), 0);
    }

    #[test]
    fn only_a_drive_far_below_the_need_is_blocked() {
        let blocked = |free| {
            let mut volumes = project_disk_space(Path::new("C:/out"), Path::new("C:/out"), 160 * GIB, 95 * GIB, &|_| {
                Ok(Some(DiskStats { total: 2000 * GIB, free: free * GIB }))
            })
            .unwrap();
            block_hopeless(&mut volumes);
            volumes[0].blocked
        };
        assert!(blocked(169));
        assert!(!blocked(171));
    }

    #[test]
    fn an_earlier_runs_loose_files_are_no_extra_need_and_are_named() {
        let plan = SpacePlan {
            output_root: "C:/out/SeventySix".into(),
            archive_root: "C:/out/SeventySix".into(),
            deploy_root: "C:/out/SeventySix".into(),
            mod_name: "SeventySix".into(),
            loose_estimate: 160 * GIB,
            packed_estimate: 95 * GIB,
        };
        let need = |files, gib| {
            let mut volume = project_disk_space(&plan.output_root, &plan.archive_root, 160 * GIB, 95 * GIB, &|_| Ok(None)).unwrap().remove(0);
            take_off_old_files(&mut volume, &plan, TreeSize { files, bytes: gib * GIB }, 40 * GIB);
            (volume.required_bytes / GIB, volume.notes)
        };
        assert_eq!(need(0, 0), (255, Vec::new()));
        let (required, notes) = need(1000, 140);
        assert_eq!(required, 155);
        assert!(notes[0].contains("SeventySix") && notes[0].contains("140 GB in 1000 files"), "{notes:?}");
        assert_eq!(need(1000, 900).0, 95);
    }

    #[test]
    fn a_tree_counts_whole_blocks() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("sub")).unwrap();
        std::fs::write(temp.path().join("a"), [0; 10]).unwrap();
        std::fs::write(temp.path().join("sub/b"), [0; 5000]).unwrap();
        assert_eq!(tree_size(temp.path(), 4096), TreeSize { files: 2, bytes: 3 * 4096 });
        assert!(block_bytes(&temp.path().join("not/made/yet")) >= 512);
    }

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
