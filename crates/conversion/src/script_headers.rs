use conv_core::error::ConversionError;
use crate::target_assets::TargetAssetStore;
use papyrus_core::{corpus, headers};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

// F4SE ships ScriptObject/Form/ObjectReference loose in Data/Scripts, so those alone would take an install's F4SE scripts
// for the whole universe; Debug is in every vanilla corpus and never loose.
const ANCHORS: [&str; 4] = ["scriptobject", "form", "objectreference", "debug"];

fn pex_paths(root: &Path, recursive: bool) -> Vec<PathBuf> {
    let mut paths = corpus::pex_files(root, recursive).unwrap_or_default();
    paths.sort_by_cached_key(|path| path.to_string_lossy().to_lowercase());
    paths
}

pub fn has_anchors(paths: &[String]) -> bool {
    let names: HashSet<_> = paths
        .iter()
        .filter_map(|path| Path::new(path).file_stem())
        .map(|name| name.to_string_lossy().to_lowercase())
        .collect();
    ANCHORS.iter().all(|anchor| names.contains(*anchor))
}

pub fn find_pex_corpus(roots: &[PathBuf]) -> Option<PathBuf> {
    roots
        .iter()
        .find(|root| {
            has_anchors(
                &pex_paths(root, false)
                    .iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect::<Vec<_>>(),
            )
        })
        .cloned()
}

#[derive(Default, Serialize)]
pub struct HeaderPreparation {
    pub import_roots: Vec<PathBuf>,
    pub flags_file: Option<PathBuf>,
    pub logs: Vec<(String, String)>,
}

pub fn ensure_headers(pex_root: &Path, out_root: &Path) -> Result<Vec<(String, String)>, ConversionError> {
    fs::create_dir_all(out_root).map_err(ConversionError::external)?;
    let paths = pex_paths(pex_root, true);
    let mut digest = Sha256::new();
    digest.update(headers::EMITTER_SOURCE);
    digest.update(headers::DEFAULT_MANIFEST);
    digest.update(headers::FLAGS);
    let stamp = format!("{:x}", digest.finalize());
    let mut fingerprint = HashMap::new();
    for path in &paths {
        let Ok(len) = source_vfs::len(path) else { continue };
        let Ok(modified) = source_vfs::modified(path).and_then(|time| {
            time.duration_since(UNIX_EPOCH)
                .map_err(std::io::Error::other)
        }) else {
            continue;
        };
        fingerprint.insert(
            path.file_name().unwrap().to_string_lossy().to_lowercase(),
            [len, modified.as_secs()],
        );
    }
    let expected = json!({"emitter": &stamp[..16], "sources": fingerprint});
    let manifest_path = out_root.join(".header_cache.json");
    let cached: Option<Value> = source_vfs::read(&manifest_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    if cached.as_ref() == Some(&expected) {
        return Ok(vec![(
            "INFO".into(),
            format!("[Scripts] type universe up to date ({} pex)", paths.len()),
        )]);
    }
    fs::write(out_root.join(headers::FLAGS_FILE_NAME), headers::FLAGS).map_err(ConversionError::external)?;
    let api_manifest =
        serde_json::from_str(headers::DEFAULT_MANIFEST).map_err(ConversionError::external)?;
    let mut written = 0;
    let mut failed = 0;
    let mut logs = Vec::new();
    for path in &paths {
        match corpus::write_headers_for_file(path, &api_manifest, out_root, cfg!(windows)) {
            Ok(count) => written += count,
            Err(error) => {
                failed += 1;
                if failed <= 10 {
                    logs.push((
                        "WARN".into(),
                        format!(
                            "[Scripts] could not read {}: {error}",
                            path.file_name().unwrap().to_string_lossy()
                        ),
                    ));
                }
            }
        }
    }
    fs::write(manifest_path, expected.to_string()).map_err(ConversionError::external)?;
    logs.push((
        "INFO".into(),
        format!(
            "[Scripts] built type universe from {} pex: {written} header(s), {failed} unreadable",
            paths.len()
        ),
    ));
    Ok(logs)
}

pub fn prepare_headers(
    target_extracted_dir: Option<&Path>,
    target_data_dir: Option<&Path>,
    output_root: &Path,
    bundled_root: Option<&Path>,
    store: Option<&TargetAssetStore>,
    target_game: &str,
) -> Result<HeaderPreparation, ConversionError> {
    let mut result = HeaderPreparation::default();
    let roots: Vec<_> = [target_extracted_dir, target_data_dir]
        .into_iter()
        .flatten()
        .map(|path| path.join("scripts"))
        .collect();
    let mut corpus = find_pex_corpus(&roots);
    if corpus.is_none() {
        if let Some(store) = store {
            corpus = has_anchors(&store.list_assets("scripts/", ".pex")).then(|| store.data_root().join("scripts"));
            if let Some(path) = &corpus {
                result.logs.push(("INFO".into(), format!("[Scripts] building the Papyrus type universe from the game's archives ({})", path.display())));
            }
        }
    }
    if let Some(corpus) = corpus {
        // Never under a mount root with no real folder behind it (no extraction).
        let root = target_extracted_dir
            .filter(|dir| fs::metadata(dir).is_ok_and(|meta| meta.is_dir()))
            .unwrap_or(output_root)
            .join("Scripts/GeneratedHeaders");
        result.logs.extend(ensure_headers(&corpus, &root)?);
        result.import_roots.push(root);
    } else if let Some(root) = bundled_root {
        result.logs.push((
            "INFO".into(),
            format!(
                "[Scripts] using the bundled {target_game} Papyrus type universe ({})",
                root.display()
            ),
        ));
        result.import_roots.push(root.to_owned());
    }
    if let Some(root) = bundled_root {
        if !result.import_roots.is_empty()
            && !result.import_roots.iter().any(|existing| {
                existing.to_string_lossy().to_lowercase() == root.to_string_lossy().to_lowercase()
            })
        {
            result.import_roots.push(root.to_owned());
        }
    }
    result.flags_file = result
        .import_roots
        .first()
        .map(|root| root.join(headers::FLAGS_FILE_NAME))
        .filter(|path| source_vfs::is_file(&path));
    // F4SE's script classes ship as loose .pex only, so their headers go first: the bundled copy, then the install's (a newer F4SE wins).
    if target_game.eq_ignore_ascii_case("fo4")
        && let Ok(Some(f4se)) = corpus::bundled_corpus_root("fo4_f4se")
    {
        result.import_roots.insert(0, f4se);
    }
    if let Some(data) = target_data_dir
        && let Ok(Some(installed)) = papyrus_core::corpus::install_headers_root(target_game, &data.join("Scripts"))
    {
        result.logs.push(("INFO".into(), format!("[Scripts] using headers from the install's loose scripts ({})", installed.display())));
        result.import_roots.insert(0, installed);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_headers_matches_the_install_golden_modulo_crlf() {
        let pex = tempfile::tempdir().unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../creation-lib-rs/crates/papyrus_core/tests/codegen_golden");
        for name in ["GAnd", "GBool", "GCast", "GArrLen"] {
            source_vfs::copy(fixtures.join(format!("{name}.pex")), pex.path().join(format!("{name}.pex"))).unwrap();
        }
        fs::create_dir(pex.path().join("sub")).unwrap();
        source_vfs::copy(fixtures.join("GArrGet.pex"), pex.path().join("sub/GArrGet.pex")).unwrap();
        let out = tempfile::tempdir().unwrap();
        ensure_headers(pex.path(), out.path()).unwrap();
        let golden = include_str!("../../../creation-lib-rs/crates/papyrus_core/tests/header_cache_golden.txt");
        for line in golden.lines().filter(|line| !line.starts_with(".complete")) {
            let (name, hash) = line.split_once(' ').unwrap();
            let text = source_vfs::read_to_string(out.path().join(name)).unwrap();
            assert_eq!(text.contains("\r\n"), cfg!(windows), "{name}");
            assert_eq!(format!("{:x}", Sha256::digest(text.replace("\r\n", "\n"))), hash, "{name}");
        }
        assert!(out.path().join("GArrGet.psc").is_file());
        assert!(out.path().join(headers::FLAGS_FILE_NAME).is_file());
        assert!(out.path().join(".header_cache.json").is_file());
    }

    #[test]
    fn corpus_requires_all_anchors_and_uses_first_viable_root() {
        let temp = tempfile::tempdir().unwrap();
        let partial = temp.path().join("partial");
        let full = temp.path().join("full");
        fs::create_dir_all(&partial).unwrap();
        fs::create_dir_all(&full).unwrap();
        fs::write(partial.join("Form.pex"), b"pex").unwrap();
        for name in ANCHORS {
            fs::write(full.join(format!("{name}.pex")), b"pex").unwrap();
        }
        assert_eq!(find_pex_corpus(&[partial, full.clone()]), Some(full));
    }

    #[test]
    fn unreadable_pex_is_reported_and_fingerprint_invalidates_on_change() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("scripts");
        let output = temp.path().join("headers");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("broken.pex"), b"broken").unwrap();
        let initial = ensure_headers(&source, &output).unwrap();
        assert!(initial.iter().any(|(level, _)| level == "WARN"));
        assert!(
            ensure_headers(&source, &output).unwrap()[0]
                .1
                .contains("up to date")
        );
        fs::write(source.join("broken.pex"), b"changed and still broken").unwrap();
        assert!(
            ensure_headers(&source, &output)
                .unwrap()
                .iter()
                .any(|(level, _)| level == "WARN")
        );
    }
}
