//! Pre-conversion scan of FO76 extracted inputs and the FO4 target corpus. Catches incomplete extraction (e.g.
//! missing APPALACHIA terrain-LOD BTOs) before a run starts instead of failing deep in LOD generation. Pure and
//! path-explicit: no environment, no settings.

use std::path::{Path, PathBuf};

use crate::api::MissingInput;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputPreflightReport {
    pub required_missing: Vec<MissingInput>,
    pub optional_missing: Vec<MissingInput>,
}

impl InputPreflightReport {
    pub fn ok(&self) -> bool {
        self.required_missing.is_empty()
    }
}

/// The resolved install/extraction paths the scan reads (empty path = unset).
#[derive(Clone, Debug, Default)]
pub struct ScanPaths {
    pub source_data_dir: PathBuf,
    pub source_extracted_dir: PathBuf,
    /// The run reads the source archives in place, so no extracted copy is required.
    pub source_archives: bool,
    pub target_data_dir: PathBuf,
    pub target_extracted_dir: PathBuf,
}

/// Facts the scan needs from native or bundled code.
pub trait PreflightProbes {
    /// A script corpus shipped with the app lets a conversion compile without reading the game.
    fn bundled_fo4_papyrus_corpus_available(&self) -> bool;
    /// Whether the FO4 archives hold every `scripts/<anchor>.pex` (opens the target asset store).
    fn fo4_archives_hold_scripts(&self, fo4_data: &Path, anchors: &[String]) -> bool;
}

// Compiling any converted script needs the type of everything it touches, and those resolve
// transitively through this chain. Without them every script fails at once.
const PAPYRUS_ANCHOR_TYPES: [&str; 3] = ["ScriptObject", "Form", "ObjectReference"];

fn find_child_ci(base: &Path, name: &str) -> Option<PathBuf> {
    let lowered = name.to_lowercase();
    source_vfs::read_dir(base)
        .ok()?
        .into_iter()
        .find(|path| path.file_name().unwrap_or_default().to_string_lossy().to_lowercase() == lowered)
}

/// Case-insensitive descent; the first missing part is joined literally so the reported path
/// stays readable.
fn resolve_ci_path(base: &Path, parts: &[&str]) -> PathBuf {
    let mut current = base.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        match find_child_ci(&current, part) {
            Some(child) => current = child,
            None => return parts[index..].iter().fold(current, |acc, p| acc.join(p)),
        }
    }
    current
}

fn has_bto(objects_dir: &Path) -> bool {
    source_vfs::read_dir(objects_dir).is_ok_and(|entries| {
        entries
            .iter()
            .any(|p| source_vfs::is_file(p) && p.file_name().unwrap_or_default().to_string_lossy().to_lowercase().ends_with(".bto"))
    })
}

/// Anchor types absent from every candidate FO4 script corpus. The type universe is built from the game's compiled
/// `.pex`, and anchor presence (not directory existence) is the test: a partial `Scripts` directory still compiles
/// nothing.
fn missing_papyrus_anchors(roots: &[&Path], fo4_data: &Path, probes: &dyn PreflightProbes) -> Vec<String> {
    let mut found = std::collections::HashSet::new();
    for root in roots.iter().filter(|r| !r.as_os_str().is_empty()) {
        let scripts_dir = resolve_ci_path(root, &["Scripts"]);
        let Ok(entries) = source_vfs::read_dir(&scripts_dir) else { continue };
        for path in entries {
            let is_pex = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pex"));
            if let (true, Some(stem)) = (is_pex, path.file_stem()) {
                found.insert(stem.to_string_lossy().to_lowercase());
            }
        }
    }
    let missing: Vec<String> = PAPYRUS_ANCHOR_TYPES
        .iter()
        .filter(|anchor| !found.contains(&anchor.to_lowercase()))
        .map(|a| a.to_string())
        .collect();
    if missing.is_empty() || (source_vfs::is_dir(&fo4_data) && probes.fo4_archives_hold_scripts(fo4_data, &missing)) {
        return Vec::new();
    }
    if probes.bundled_fo4_papyrus_corpus_available() {
        return Vec::new();
    }
    missing
}

pub fn scan_conversion_inputs(paths: &ScanPaths, worldspaces: &[&str], probes: &dyn PreflightProbes) -> InputPreflightReport {
    let mut report = InputPreflightReport::default();
    let missing = |label: String, checked: &Path, hint: &str| MissingInput {
        label,
        checked_path: checked.display().to_string(),
        fix_hint: hint.to_string(),
    };

    let fo76_data = &paths.source_data_dir;
    let fo76_ext = &paths.source_extracted_dir;
    let fo4_data = &paths.target_data_dir;

    let source_plugin = resolve_ci_path(fo76_data, &["SeventySix.esm"]);
    if !source_vfs::is_file(&source_plugin) {
        report.required_missing.push(missing(
            "FO76 source plugin".into(),
            &source_plugin,
            "Point the Fallout 76 install path at a valid Fallout 76 Data folder containing SeventySix.esm.",
        ));
    }

    if paths.source_archives {
        // The BTOs are checked against the archives when the run mounts them.
    } else if !source_vfs::is_dir(&fo76_ext) {
        report.required_missing.push(missing(
            "FO76 extracted directory".into(),
            fo76_ext,
            "Extract Fallout 76 in Settings > Extraction, or select its extracted directory there, before converting.",
        ));
    } else {
        for world in worldspaces {
            let objects_dir = resolve_ci_path(fo76_ext, &["Meshes", "Terrain", world, "Objects"]);
            if !has_bto(&objects_dir) {
                report.required_missing.push(missing(
                    format!("FO76 terrain-LOD BTOs ({world})"),
                    &objects_dir,
                    &format!(
                        "Re-extract the Fallout 76 terrain-LOD archives into your FO76 extracted dir (expected *.bto under Meshes/Terrain/{world}/Objects)."
                    ),
                ));
            }
        }
    }

    if !source_vfs::is_dir(&fo4_data) {
        report.required_missing.push(missing(
            "FO4 Data directory".into(),
            fo4_data,
            "Point the Fallout 4 install path at a valid Data directory containing Fallout4.esm and the official BA2 archives.",
        ));
    } else {
        let target_master = resolve_ci_path(fo4_data, &["Fallout4.esm"]);
        if !source_vfs::is_file(&target_master) {
            report.required_missing.push(missing(
                "FO4 base master".into(),
                &target_master,
                "Verify the Fallout 4 Data directory contains Fallout4.esm.",
            ));
        }

        let fo4_ext = &paths.target_extracted_dir;
        let anchors = missing_papyrus_anchors(&[fo4_ext, fo4_data], fo4_data, probes);
        if !anchors.is_empty() {
            let scripts_base = if fo4_ext.as_os_str().is_empty() { fo4_data } else { fo4_ext };
            report.required_missing.push(missing(
                format!("FO4 Papyrus script corpus (missing {})", anchors.join(", ")),
                &resolve_ci_path(scripts_base, &["Scripts"]),
                "Verify the Fallout 4 install: neither its loose Scripts directory nor its archives hold the base script types. The converter builds the Papyrus type universe from those .pex; without them no converted script compiles and its records lose their script bindings.",
            ));
        }
    }

    if source_vfs::is_dir(&fo4_data) {
        let installed: std::collections::HashSet<String> = std::fs::read_dir(fo4_data)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_lowercase())
            .filter(|name| name.ends_with(".ba2"))
            .collect();
        if !installed.iter().any(|name| name.starts_with("fallout4 - ")) {
            report.required_missing.push(missing(
                "FO4 archive (Fallout4)".into(),
                &fo4_data.join("Fallout4 - Main.ba2"),
                "Verify the corresponding Fallout 4 base game or DLC files.",
            ));
        }
        report.required_missing.extend(missing_fo4_dlc(fo4_data));
    }

    report
}

/// Every official FO4 DLC plugin or main archive absent from `fo4_data`, as required inputs.
pub fn missing_fo4_dlc(fo4_data: &Path) -> Vec<MissingInput> {
    crate::system::target_masters::missing_fo4_dlc_files(fo4_data)
        .into_iter()
        .map(|name| MissingInput {
            label: format!("FO4 DLC ({name})"),
            checked_path: fo4_data.join(&name).display().to_string(),
            fix_hint: "Install every official Fallout 4 DLC (Automatron, Wasteland Workshop, Far Harbor, Contraptions, Vault-Tec, Nuka-World) and verify the game files: converted records that point at a missing DLC would take new FormIDs.".into(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Probes {
        bundled: bool,
    }
    impl PreflightProbes for Probes {
        fn bundled_fo4_papyrus_corpus_available(&self) -> bool {
            self.bundled
        }
        fn fo4_archives_hold_scripts(&self, _: &Path, _: &[String]) -> bool {
            false
        }
    }

    fn put(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn make_corpus(root: &Path) {
        for anchor in PAPYRUS_ANCHOR_TYPES {
            put(&root.join("Scripts").join(format!("{anchor}.pex")), b"pex");
        }
    }

    fn layout(root: &Path) -> ScanPaths {
        let fo76_data = root.join("FO76/Data");
        let fo76_ext = root.join("ext/fo76");
        let fo4_data = root.join("FO4/Data");
        put(&fo76_data.join("SeventySix.esm"), b"esm");
        put(&fo76_ext.join("Meshes/Terrain/Appalachia/Objects/Appalachia.16.-14.-13.bto"), b"bto");
        put(&fo4_data.join("Fallout4.esm"), b"esm");
        put(&fo4_data.join("Fallout4 - Main.ba2"), b"ba2");
        for plugin in crate::system::target_masters::official_target_master_names("fo4", &[]).iter().skip(1) {
            put(&fo4_data.join(plugin), b"esm");
            put(&fo4_data.join(format!("{} - Main.ba2", plugin.trim_end_matches(".esm"))), b"ba2");
        }
        make_corpus(&fo4_data);
        ScanPaths {
            source_data_dir: fo76_data,
            source_extracted_dir: fo76_ext,
            source_archives: false,
            target_data_dir: fo4_data,
            target_extracted_dir: PathBuf::new(),
        }
    }

    const NO_BUNDLE: Probes = Probes { bundled: false };

    #[test]
    fn bundle_covers_missing_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = layout(dir.path());
        assert!(scan_conversion_inputs(&paths, &["Appalachia"], &NO_BUNDLE).ok());
        assert!(scan_conversion_inputs(&paths, &["APPALACHIA"], &NO_BUNDLE).ok());
        std::fs::remove_dir_all(paths.target_data_dir.join("Scripts")).unwrap();
        assert!(scan_conversion_inputs(&paths, &["Appalachia"], &Probes { bundled: true }).ok());
        paths.target_extracted_dir = dir.path().join("ext/fo4");
        make_corpus(&paths.target_extracted_dir);
        assert!(scan_conversion_inputs(&paths, &["Appalachia"], &NO_BUNDLE).ok());
    }

    #[test]
    fn each_missing_required_input_blocks_the_run_exactly_once() {
        type Case = (&'static str, fn(&ScanPaths), fn(&MissingInput, &ScanPaths) -> bool);
        let cases: [Case; 5] = [
            ("archive", |p| std::fs::remove_file(p.target_data_dir.join("Fallout4 - Main.ba2")).unwrap(), |i, _| i.label.contains("FO4 archive")),
            (
                "bto",
                |p| std::fs::remove_file(p.source_extracted_dir.join("Meshes/Terrain/Appalachia/Objects/Appalachia.16.-14.-13.bto")).unwrap(),
                |i, _| i.label.contains("BTO"),
            ),
            ("plugin", |p| std::fs::remove_file(p.source_data_dir.join("SeventySix.esm")).unwrap(), |i, _| i.checked_path.contains("SeventySix.esm")),
            (
                "extracted",
                |p| std::fs::remove_dir_all(&p.source_extracted_dir).unwrap(),
                |i, p| i.label == "FO76 extracted directory" && i.checked_path == p.source_extracted_dir.display().to_string(),
            ),
            (
                "scripts",
                |p| {
                    for anchor in PAPYRUS_ANCHOR_TYPES {
                        std::fs::remove_file(p.target_data_dir.join("Scripts").join(format!("{anchor}.pex"))).unwrap();
                    }
                },
                |i, _| i.label.contains("Papyrus"),
            ),
        ];
        for (name, mutate, matches) in cases {
            let dir = tempfile::tempdir().unwrap();
            let paths = layout(dir.path());
            mutate(&paths);
            let report = scan_conversion_inputs(&paths, &["Appalachia"], &NO_BUNDLE);
            assert!(!report.ok(), "{name}");
            assert_eq!(report.required_missing.iter().filter(|i| matches(i, &paths)).count(), 1, "{name}");
        }
    }

    #[test]
    fn a_missing_dlc_plugin_or_archive_blocks_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let paths = layout(dir.path());
        std::fs::remove_file(paths.target_data_dir.join("DLCCoast - Main.ba2")).unwrap();
        std::fs::remove_file(paths.target_data_dir.join("DLCRobot.esm")).unwrap();
        let report = scan_conversion_inputs(&paths, &["Appalachia"], &NO_BUNDLE);
        assert!(!report.ok());
        let labels: Vec<&str> = report.required_missing.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["FO4 DLC (DLCRobot.esm)", "FO4 DLC (DLCCoast - Main.ba2)"]);
        assert!(report.optional_missing.is_empty());
    }
}
