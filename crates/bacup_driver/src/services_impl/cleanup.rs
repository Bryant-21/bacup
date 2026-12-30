use std::io;
use std::path::{Path, PathBuf};

use mk_core::settings::{SettingsOptions, ToolkitSettings};

use crate::api::DriverError;
use crate::assets::skyrim_runtime_assets::resolve;
use crate::real_driver::request_map::regen_paths;
use crate::regen::chain;
use crate::services::{CleanupContext, CleanupResult, CleanupTarget};

const TEMP_DIR_PREFIXES: [&str; 5] = ["bacup-", "bacup_", "behavior_render_", "hkxunpack_", "weapon_combo_"];

/// Every location `discover_targets` reads; the production wrapper fills them from settings.
#[derive(Clone, Debug, Default)]
pub struct CleanupRoots {
    pub fo4_extracted_dir: Option<PathBuf>,
    pub fo76_extracted_dir: Option<PathBuf>,
    pub forbidden_roots: Vec<PathBuf>,
    pub game_roots: Vec<PathBuf>,
    pub temp_root: PathBuf,
    pub legacy_local_data_root: PathBuf,
    /// The project's own `mods/<name>` folders.
    pub work_dirs: Vec<PathBuf>,
    /// Where the project's archives are installed, with the archive base name.
    pub install_dirs: Vec<(PathBuf, String)>,
    /// One subfolder of reports per run.
    pub run_logs_dir: Option<PathBuf>,
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default()
}

pub fn legacy_local_data_dir() -> PathBuf {
    let root = match std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        Some(local) => PathBuf::from(local),
        None => home_dir().join("AppData").join("Local"),
    };
    root.join("modkit21").join("conversion")
}

fn resolved(path: &Path) -> PathBuf {
    let path = resolve(path);
    if path.is_absolute() { path } else { std::path::absolute(&path).unwrap_or(path) }
}

fn is_ancestor(ancestor: &Path, path: &Path) -> bool {
    path != ancestor && path.starts_with(ancestor)
}

fn safe_standalone_directory(path: &Path, forbidden_roots: &[PathBuf], game_roots: &[PathBuf]) -> bool {
    if !source_vfs::is_dir(&path) {
        return false;
    }
    let candidate = resolved(path);
    if candidate.parent().is_none() || candidate == resolved(&home_dir()) {
        return false;
    }
    if forbidden_roots.iter().map(|f| resolved(f)).any(|f| candidate == f || is_ancestor(&candidate, &f)) {
        return false;
    }
    !game_roots.iter().map(|g| resolved(g)).any(|g| candidate == g || is_ancestor(&candidate, &g) || is_ancestor(&g, &candidate))
}

fn case_insensitive_child(root: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().to_lowercase() == name && source_vfs::is_dir(&entry.path()))
        .map(|entry| entry.path())
}

fn target(key: &str, label: &str, detail: &str, paths: Vec<PathBuf>) -> CleanupTarget {
    CleanupTarget { key: key.into(), label: label.into(), detail: detail.into(), paths, bytes: 0 }
}

pub fn discover_targets(roots: &CleanupRoots) -> Vec<CleanupTarget> {
    let protected: Vec<PathBuf> = roots.forbidden_roots.iter().cloned().chain([roots.temp_root.clone()]).collect();
    let mut targets = Vec::new();

    if let Some(dir) = roots.fo4_extracted_dir.as_ref().filter(|d| !d.as_os_str().is_empty())
        && safe_standalone_directory(dir, &protected, &roots.game_roots)
    {
        targets.push(target(
            "fo4_extracted",
            "Fallout 4 extracted directory",
            "Optional loose-file development cache. BACUP reads official Fallout 4 BA2s directly.",
            vec![dir.clone()],
        ));
    }

    if let Some(dir) = roots.fo76_extracted_dir.as_ref().filter(|d| source_vfs::is_dir(&d)) {
        for (name, key, label, detail) in [
            ("geoexporter", "fo76_geoexporter", "Fallout 76 GeoExporter data", "GeoExporter files are not consumed by the converter."),
            ("vis", "fo76_vis", "Fallout 76 VIS data", "VIS files are not consumed by the converter."),
        ] {
            if let Some(child) = case_insensitive_child(dir, name)
                && safe_standalone_directory(&child, &roots.forbidden_roots, &roots.game_roots)
            {
                targets.push(target(key, label, detail, vec![child]));
            }
        }
    }

    let mut temp_paths: Vec<PathBuf> = std::fs::read_dir(&roots.temp_root)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|child| safe_standalone_directory(child, &roots.forbidden_roots, &roots.game_roots))
        .filter(|child| {
            let lowered = child.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            TEMP_DIR_PREFIXES.iter().any(|prefix| lowered.starts_with(prefix))
        })
        .collect();
    temp_paths.sort_by_key(|path| path.file_name().unwrap_or_default().to_string_lossy().to_lowercase());
    if !temp_paths.is_empty() {
        targets.push(target("bacup_temp", "Previous BACUP temporary folders", "Abandoned conversion work folders under Windows Temp.", temp_paths));
    }

    if safe_standalone_directory(&roots.legacy_local_data_root, &protected, &roots.game_roots) {
        targets.push(target(
            "legacy_local_data",
            "Previous BACUP LocalAppData cache",
            "Legacy FO4 catalog and extracted target assets. Current builds store BACUP data beside the application instead.",
            vec![roots.legacy_local_data_root.clone()],
        ));
    }
    // BACUP may sit inside a game's folder, so its own folders are only kept from holding a game or the app.
    let holds_nothing_else: Vec<PathBuf> = roots.forbidden_roots.iter().chain(&roots.game_roots).cloned().collect();
    let safe = |path: &Path| safe_standalone_directory(path, &holds_nothing_else, &[]);
    for dir in roots.work_dirs.iter().filter(|dir| safe(dir)) {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        targets.push(target(
            &format!("work_{name}"),
            &format!("Converted files of {name}"),
            "Work folder of the last conversion, finished or not. An installed mod keeps working without it, but resuming, \
             installing again and upgrading need it. If you did not install the mod, this is its only copy.",
            vec![dir.clone()],
        ));
    }
    let abandoned = abandoned_paths(roots, &safe);
    if !abandoned.is_empty() {
        targets.push(target(
            "abandoned_files",
            "Unfinished files of stopped conversions",
            "Half-written archives and temporary folders of a conversion that was closed or crashed.",
            abandoned,
        ));
    }
    if let Some(dir) = roots.run_logs_dir.as_ref().filter(|dir| safe(dir)) {
        targets.push(target("run_logs", "Reports of earlier conversions", "Logs and reports, about 1 GB per run. Keep them while you report a problem.", vec![dir.clone()]));
    }
    targets
}

/// Only names BACUP gives its own unfinished files, beside the work folder and in the install folder.
fn abandoned_paths(roots: &CleanupRoots, safe: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mods_dirs: std::collections::BTreeSet<&Path> = roots.work_dirs.iter().filter_map(|dir| dir.parent()).collect();
    for entry in mods_dirs.into_iter().filter_map(|dir| std::fs::read_dir(dir).ok()).flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let removing = roots.work_dirs.iter().filter_map(|dir| dir.file_name()).any(|work| name.starts_with(&format!("{}.bacup-removing-", work.to_string_lossy())));
        if (removing || name.starts_with("bacup-pack-preflight-")) && safe(&entry.path()) {
            found.push(entry.path());
        }
    }
    for (dir, base) in &roots.install_dirs {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let unfinished = name.strip_prefix(&format!("{base} - ")).is_some_and(|rest| rest.ends_with(".ba2.spill") || rest.ends_with(".ba2.tmp"));
            if unfinished && entry.file_type().is_ok_and(|kind| kind.is_file()) {
                found.push(entry.path());
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

fn path_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return 0 };
    if !meta.is_dir() {
        return meta.len();
    }
    let (mut total, mut pending) = (0, vec![path.to_path_buf()]);
    while let Some(current) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else { continue };
        for entry in entries.filter_map(Result::ok) {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                total += entry.metadata().map_or(0, |m| m.len());
            }
        }
    }
    total
}

pub fn measure_targets(mut targets: Vec<CleanupTarget>) -> Vec<CleanupTarget> {
    for target in &mut targets {
        target.bytes = target.paths.iter().map(|p| path_size_bytes(p)).sum();
    }
    targets
}

pub fn cleanup_discover(context: &CleanupContext) -> Result<Vec<CleanupTarget>, DriverError> {
    let (app, app_settings) = super::open_context();
    let runs: Vec<_> = context
        .request
        .pairs()
        .into_iter()
        .filter_map(|pair| regen_paths(&app, &app_settings, &chain::step_request(&context.request, pair)).ok())
        .collect();
    let settings = ToolkitSettings::open(SettingsOptions::default());
    let game_dir = |game: &str, key: &str| {
        settings.get_game_paths(game).get(key).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(PathBuf::from)
    };
    let (fo4_root, fo76_root) = (game_dir("fo4", "root_dir"), game_dir("fo76", "root_dir"));
    let mut forbidden = vec![mk_core::paths::AppPaths::exe_dir(), home_dir()];
    for root in fo4_root.iter().chain(&fo76_root) {
        forbidden.extend([root.clone(), root.join("Data")]);
    }
    let roots = CleanupRoots {
        fo4_extracted_dir: game_dir("fo4", "extracted_dir"),
        fo76_extracted_dir: game_dir("fo76", "extracted_dir"),
        forbidden_roots: forbidden,
        game_roots: fo4_root.into_iter().chain(fo76_root).collect(),
        temp_root: std::env::temp_dir(),
        legacy_local_data_root: legacy_local_data_dir(),
        work_dirs: runs.iter().map(|paths| paths.output_root.clone()).collect(),
        install_dirs: runs
            .iter()
            .map(|paths| (paths.deploy_data_dir.clone().unwrap_or_else(|| paths.target_data_dir.clone()), paths.archive_base_name.clone()))
            .collect(),
        run_logs_dir: Some(app.logs_dir().join("conversion")),
    };
    Ok(measure_targets(discover_targets(&roots)))
}

/// `remove` is the seam for tests; production passes the native remover on the absolute path.
pub fn delete_with(targets: &[CleanupTarget], remove: &dyn Fn(&Path) -> io::Result<()>) -> CleanupResult {
    let mut result = CleanupResult::default();
    for target in targets {
        let mut failed = false;
        for path in &target.paths {
            match remove(path) {
                Ok(()) => result.removed.push(path.display().to_string()),
                Err(error) => {
                    failed = true;
                    result.failures.push(format!("{}: {error}", path.display()));
                }
            }
        }
        if !failed {
            result.deleted_keys.push(target.key.clone());
            result.freed_bytes += target.bytes;
        }
    }
    result
}

pub fn cleanup_delete(targets: &[CleanupTarget]) -> Result<CleanupResult, DriverError> {
    Ok(delete_with(targets, &|path| conversion_native::filesystem::remove_path(&std::path::absolute(path)?)))
}

#[cfg(windows)]
mod shell {
    #[link(name = "shell32")]
    unsafe extern "system" {
        pub fn IsUserAnAdmin() -> i32;
        pub fn ShellExecuteW(hwnd: isize, verb: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
    }
}

pub fn is_elevated() -> bool {
    #[cfg(windows)]
    {
        // SAFETY: IsUserAnAdmin takes no arguments and has no preconditions.
        unsafe { shell::IsUserAnAdmin() != 0 }
    }
    #[cfg(not(windows))]
    false
}

/// `subprocess.list2cmdline`.
fn list2cmdline(args: &[String]) -> String {
    let mut out = Vec::new();
    for arg in args {
        let mut piece = String::new();
        let quote = arg.is_empty() || arg.contains([' ', '\t']);
        if quote {
            piece.push('"');
        }
        let mut backslashes = 0;
        for c in arg.chars() {
            match c {
                '\\' => backslashes += 1,
                '"' => {
                    piece.push_str(&"\\".repeat(backslashes * 2 + 1));
                    piece.push('"');
                    backslashes = 0;
                }
                _ => {
                    piece.push_str(&"\\".repeat(backslashes));
                    backslashes = 0;
                    piece.push(c);
                }
            }
        }
        piece.push_str(&"\\".repeat(backslashes));
        if quote {
            piece.push_str(&"\\".repeat(backslashes));
            piece.push('"');
        }
        out.push(piece);
    }
    out.join(" ")
}

/// `(executable, parameters, working_dir)`; `argv[0]` is skipped. Unfrozen launches go through
/// `-m bacup_ui` (the dev fallback); the shipped binary is always frozen.
pub fn elevated_launch_command(frozen: bool, executable: &str, argv: &[String], cwd: &str) -> (String, String, String) {
    let rest = argv.get(1..).unwrap_or_default();
    let (arguments, dir) = if frozen {
        let parent = Path::new(executable).parent().map(|p| p.display().to_string()).unwrap_or_default();
        (rest.to_vec(), parent)
    } else {
        (["-m".to_owned(), "bacup_ui".to_owned()].into_iter().chain(rest.iter().cloned()).collect(), cwd.to_owned())
    };
    (executable.to_owned(), list2cmdline(&arguments), dir)
}

pub type ShellExecute<'a> = &'a dyn Fn(&str, &str, &str, &str, i32) -> isize;

/// `shell_execute(verb, file, params, dir, show)`; `None` is a platform without ShellExecute.
pub fn restart_with(command: (String, String, String), shell_execute: Option<ShellExecute<'_>>) -> Result<(), DriverError> {
    let Some(shell_execute) = shell_execute else {
        return Err(DriverError::Other("Administrator restart is only available on Windows".into()));
    };
    let result = shell_execute("runas", &command.0, &command.1, &command.2, 1);
    if result <= 32 {
        return Err(DriverError::Other(format!("Windows elevation request failed ({result})")));
    }
    Ok(())
}

pub fn restart_elevated() -> Result<(), DriverError> {
    let exe = std::env::current_exe().map_err(|e| DriverError::Other(e.to_string()))?;
    let argv: Vec<String> = std::env::args().collect();
    let command = elevated_launch_command(true, &exe.display().to_string(), &argv, "");
    #[cfg(windows)]
    {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let run = |verb: &str, file: &str, params: &str, dir: &str, show: i32| {
            let (verb, file, params, dir) = (wide(verb), wide(file), wide(params), wide(dir));
            // SAFETY: all four strings are NUL-terminated and outlive the call.
            unsafe { shell::ShellExecuteW(0, verb.as_ptr(), file.as_ptr(), params.as_ptr(), dir.as_ptr(), show) }
        };
        restart_with(command, Some(&run))
    }
    #[cfg(not(windows))]
    restart_with(command, None)
}
