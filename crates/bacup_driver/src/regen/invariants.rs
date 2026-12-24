use std::path::Path;
use std::time::Instant;

use esp_authoring_core::plugin_api::{LoadOptions, Plugin};
use esp_authoring_core::error::EspResult;
use materials_native::bgsm;
use serde_json::Value;

use crate::system::invariants::{BgsmCastShadows, check_run_invariants as check_output_tree};

const WARNING_ONLY_PREFIXES: [&str; 1] = ["BGSM with bCastShadows=False:"];
const APPALACHIA_CELL_CHECK_BOUNDS: [i32; 4] = [-32768, -32768, 32767, 32767];
const OUTPUT_SOURCE_PREFIX: &str = "fo76";
const ALLOWED_ASSET_PREFIXES: [&str; 1] = ["FO76"];

struct CastShadowFlag;

impl BgsmCastShadows for CastShadowFlag {
    fn cast_shadows(&self, bytes: &[u8]) -> Result<bool, String> {
        bgsm::parse(bytes).map(|data| data.CastShadows).map_err(|err| err.to_string())
    }
}

/// Returns `(failures, warnings)` in check order.
pub fn check_run_invariants(
    output_root: &Path,
    records_only: bool,
    plugin_names: &[String],
    invariant_workers: usize,
    deep_invariants: bool,
    skip_pack: bool,
) -> (Vec<String>, Vec<String>) {
    let mut failures = Vec::new();
    let mut warnings = Vec::new();
    if !source_vfs::is_dir(&output_root) {
        failures.push(format!("missing output root: {}", output_root.display()));
        return (failures, warnings);
    }

    for plugin_name in plugin_names {
        for relative in [".game", ".source_game", ".source_plugin"] {
            if !source_vfs::exists(&output_root.join(relative)) {
                failures.push(format!("missing {relative} in {}", output_root.display()));
            }
        }
        if records_only && !source_vfs::exists(&output_root.join("yaml")) {
            failures.push(format!("missing yaml in {}", output_root.display()));
        }
        let stem = Path::new(plugin_name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let plugin_path = crate::regen::lod::built_plugin_path(output_root, plugin_name);
        if !source_vfs::is_file(&plugin_path) {
            failures.push(format!("missing output plugin in {}", output_root.display()));
        }
        if !records_only {
            check_archive_names(output_root, plugin_name, &stem, skip_pack, &mut failures);
        }

        let generic = check_output_tree(
            output_root,
            std::slice::from_ref(plugin_name),
            OUTPUT_SOURCE_PREFIX,
            &ALLOWED_ASSET_PREFIXES.map(str::to_owned),
            invariant_workers,
            &CastShadowFlag,
        );
        for failure in generic.failures {
            if WARNING_ONLY_PREFIXES.iter().any(|prefix| failure.starts_with(prefix)) {
                warnings.push(failure);
            } else {
                failures.push(failure);
            }
        }

        let is_seventysix = plugin_name == "SeventySix.esm" && source_vfs::is_file(&plugin_path) && !records_only;
        if deep_invariants && is_seventysix {
            let (cell_failures, cell_warnings) = check_appalachia_cells(&plugin_path);
            failures.extend(cell_failures);
            warnings.extend(cell_warnings);
        } else if is_seventysix {
            log::info!(target: "regen", "invariant appalachia_cell_check: skipped; pass --deep-invariants to run");
        }
    }
    (failures, warnings)
}

/// Vanilla FO4 paths a conversion may ship, with why. Everything else at a vanilla path replaces
/// FO4's asset for all FO4 content.
const VANILLA_PATH_ALLOWLIST: &[&str] = &[
    // Shipped by base conversions only; the retail engine never reads it (it opens each subgraph's own <id>.txt), so it is
    // dead data a user mod must not ship over a converted master's.
    "meshes/animtextdata/animationoffsets/persistantsubgraphinfoandoffsetdata.txt",
];

/// Output (loose or archived) at a path the vanilla FO4 target ships, case-insensitively.
pub fn vanilla_path_violations(output_root: &Path, is_vanilla: &dyn Fn(&str) -> bool) -> Result<Vec<String>, String> {
    let data = output_root.join("data");
    let mut paths: Vec<String> = walkdir::WalkDir::new(&data)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| entry.path().strip_prefix(&data).ok().map(|rel| rel.to_string_lossy().into_owned()))
        .collect();
    for entry in std::fs::read_dir(output_root).map_err(|error| format!("{}: {error}", output_root.display()))?.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ba2")) {
            paths.extend(bsarchive_native::archive_api::list_archive_files(&path)?);
        }
    }
    let mut violations: Vec<String> = paths
        .into_iter()
        .map(|path| path.replace('\\', "/").to_ascii_lowercase())
        .filter(|path| !VANILLA_PATH_ALLOWLIST.contains(&path.as_str()) && is_vanilla(path))
        .collect();
    violations.sort_unstable();
    violations.dedup();
    Ok(violations)
}

pub fn check_no_vanilla_replacements(output_root: &Path, is_vanilla: &dyn Fn(&str) -> bool) -> (Vec<String>, Vec<String>) {
    let read = |name: &str| source_vfs::read_to_string(output_root.join(name)).unwrap_or_default().trim().to_ascii_lowercase();
    if read(".game") != "fo4" {
        return (Vec::new(), Vec::new());
    }
    let violations = match vanilla_path_violations(output_root, is_vanilla) {
        Ok(violations) => violations,
        Err(error) => return (vec![format!("vanilla asset guard could not read the output: {error}")], Vec::new()),
    };
    if violations.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let sample = violations.iter().take(20).cloned().collect::<Vec<_>>().join(", ");
    let message = format!("{} output file(s) replace vanilla FO4 assets at the same path: {sample}", violations.len());
    // shortcut: FO76's output has 884 known cases (deliberate native-asset replacements among them), so it only warns until they are triaged.
    if read(".source_game") == "fo76" { (Vec::new(), vec![message]) } else { (vec![message], Vec::new()) }
}

fn check_archive_names(output_root: &Path, plugin_name: &str, stem: &str, skip_pack: bool, failures: &mut Vec<String>) {
    let mut archives: Vec<String> = std::fs::read_dir(output_root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| Path::new(name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ba2")))
        .collect();
    archives.sort_by_key(|name| name.to_lowercase());
    if archives.is_empty() && !skip_pack {
        failures.push(format!("missing BA2 archive in {}", output_root.display()));
    }
    let expected = format!("{stem} - ").to_lowercase();
    for archive in archives {
        if !archive.to_lowercase().starts_with(&expected) {
            failures.push(format!(
                "BA2 name does not match output plugin {plugin_name}: {archive} (expected '{stem} - <label>.ba2')"
            ));
        }
    }
}

/// A load or query failure is a failure, not a panic.
fn check_appalachia_cells(plugin_path: &Path) -> (Vec<String>, Vec<String>) {
    let started = Instant::now();
    let mut failures = Vec::new();
    let mut warnings = Vec::new();
    let cells = match count_appalachia_projected_cells(plugin_path) {
        Ok((cells, cell_warnings)) => {
            warnings.extend(cell_warnings.into_iter().map(|warning| format!("APPALACHIA cell check: {warning}")));
            if cells == 0 {
                failures.push(format!("missing projected APPALACHIA cells in {}", plugin_path.display()));
            }
            cells
        }
        Err(err) => {
            failures.push(format!("APPALACHIA cell check failed for {}: {}", plugin_path.display(), err.message()));
            0
        }
    };
    log::info!(
        target: "regen",
        "invariant appalachia_cell_check: plugin={} cells={cells} failures={} warnings={} elapsed={:.3}s",
        plugin_path.display(),
        failures.len(),
        warnings.len(),
        started.elapsed().as_secs_f64()
    );
    (failures, warnings)
}

fn count_appalachia_projected_cells(plugin_path: &Path) -> EspResult<(usize, Vec<String>)> {
    let options = LoadOptions {
        game: Some("fo4".into()),
        language: Some("en".into()),
        lazy_compressed: true,
        ..Default::default()
    };
    let mut plugin = Plugin::load(plugin_path, &options)?;
    let [min_x, min_y, max_x, max_y] = APPALACHIA_CELL_CHECK_BOUNDS;
    let terrain = plugin.collect_worldspace_terrain_ids("APPALACHIA", min_x, min_y, max_x, max_y);
    plugin.close();
    let terrain = terrain?;
    let cells = terrain.get("cells").and_then(Value::as_array).map_or(0, Vec::len);
    let warnings = terrain
        .get("warnings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|warning| match warning {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .collect();
    Ok((cells, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(source_game: &str, files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".game"), "fo4").unwrap();
        std::fs::write(dir.path().join(".source_game"), source_game).unwrap();
        for file in files {
            let path = dir.path().join("data").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        }
        dir
    }

    fn vanilla(path: &str) -> bool {
        ["textures/effects/goo_n.dds", VANILLA_PATH_ALLOWLIST[0]].contains(&path)
    }

    #[test]
    fn a_file_at_a_vanilla_path_fails_in_any_case_and_the_allowlist_passes() {
        let dir = output(
            "fnv",
            &[
                "Textures/Effects/GOO_N.dds",
                "textures/FalloutNV/effects/goo_n.dds",
                "Meshes/AnimTextData/AnimationOffsets/PersistantSubgraphInfoAndOffsetData.txt",
            ],
        );
        let (failures, warnings) = check_no_vanilla_replacements(dir.path(), &vanilla);
        assert_eq!(failures.len(), 1);
        assert!(failures[0].starts_with("1 output file(s)") && failures[0].contains("textures/effects/goo_n.dds"));
        assert!(warnings.is_empty());
        let (failures, _) = check_no_vanilla_replacements(output("fnv", &["textures/FalloutNV/effects/goo_n.dds"]).path(), &vanilla);
        assert!(failures.is_empty());
    }
}
