//! Picks the plugin a mod deploys: an authoring directory, a whole-plugin YAML/JSON file, or a plugin binary.

use std::path::{Path, PathBuf};

use crate::error::BuildError;
use crate::hooks::BuildHooks;
use crate::layout::{lexical_normalize, path_starts_with};

const PLUGIN_EXTENSIONS: &[&str] = &["esp", "esm", "esl"];
const DOCUMENT_EXTENSIONS: &[&str] = &["yaml", "yml", "json"];

/// Returns `(build source, deployed plugin path)`. The build source is `None` for a plugin binary, which is
/// copied as-is, and a directory or document otherwise.
pub fn resolve_plugin_source(
    mod_dir: &Path,
    source: Option<&Path>,
    hooks: &dyn BuildHooks,
) -> Result<(Option<PathBuf>, PathBuf), BuildError> {
    let source = match source {
        Some(given) => Some(explicit_source(mod_dir, given)?),
        None => implicit_document_source(mod_dir)?,
    };
    match source {
        Some(path) => document_or_directory_source(mod_dir, path, hooks),
        None => binary_or_authoring_dir(mod_dir, hooks),
    }
}

fn explicit_source(mod_dir: &Path, given: &Path) -> Result<PathBuf, BuildError> {
    let joined = if given.is_absolute() { given.to_path_buf() } else { mod_dir.join(given) };
    let resolved = lexical_normalize(&joined);
    if !path_starts_with(&resolved, &lexical_normalize(mod_dir)) {
        return Err(BuildError::Message(
            "Deployment sources must be inside the mod folder".to_string(),
        ));
    }
    if !source_vfs::exists(&resolved) {
        return Err(BuildError::Message(format!(
            "Plugin source not found: {}",
            resolved.display()
        )));
    }
    Ok(resolved)
}

fn implicit_document_source(mod_dir: &Path) -> Result<Option<PathBuf>, BuildError> {
    let yaml_dir = mod_dir.join("yaml");
    if plugin_metadata(&yaml_dir).is_some() {
        return Ok(Some(yaml_dir));
    }
    let stems = [file_name(mod_dir), "plugin".to_string()];
    let candidates: Vec<PathBuf> = stems
        .iter()
        .flat_map(|stem| DOCUMENT_EXTENSIONS.iter().map(move |ext| mod_dir.join(format!("{stem}.{ext}"))))
        .filter(|path| source_vfs::is_file(&path))
        .collect();
    match candidates.len() {
        0 => Ok(None),
        1 => Ok(candidates.into_iter().next()),
        _ => Err(BuildError::Message(
            "Multiple whole-plugin sources found; select one with --source".to_string(),
        )),
    }
}

fn document_or_directory_source(
    mod_dir: &Path,
    mut source: PathBuf,
    hooks: &dyn BuildHooks,
) -> Result<(Option<PathBuf>, PathBuf), BuildError> {
    if source_vfs::is_dir(&source) {
        let metadata = plugin_metadata(&source);
        let document = match &metadata {
            Some(file) => Some(read_document(file)?),
            None => None,
        };
        let has_items = document.as_ref().and_then(|d| d.as_object()).is_some_and(|o| o.contains_key("items"));
        match metadata.filter(|_| has_items) {
            Some(metadata) => source = metadata,
            None => {
                let named = document
                    .as_ref()
                    .and_then(|d| d.get("plugin"))
                    .and_then(|v| v.as_str())
                    .filter(|name| !name.contains(['/', '\\']) && has_extension(Path::new(name), PLUGIN_EXTENSIONS));
                let deployed = match named {
                    Some(name) => mod_dir.join(name),
                    None => {
                        let ext = hooks.plugin_ext(mod_dir, Some(&source.to_string_lossy()));
                        mod_dir.join(format!("{}.{ext}", file_name(mod_dir)))
                    }
                };
                return Ok((Some(source), deployed));
            }
        }
    }
    if has_extension(&source, PLUGIN_EXTENSIONS) {
        return Ok((None, source));
    }
    if !has_extension(&source, DOCUMENT_EXTENSIONS) {
        return Err(BuildError::Message(
            "--source must select a plugin binary, whole-plugin YAML/JSON, or authoring directory".to_string(),
        ));
    }
    let document = read_document(&source)?;
    let name = document.get("plugin").and_then(|value| value.as_str()).unwrap_or_default();
    let plain_name = !name.is_empty() && !name.contains(['/', '\\']);
    if !plain_name || !has_extension(Path::new(name), PLUGIN_EXTENSIONS) {
        return Err(BuildError::Message(format!(
            "Whole-plugin source needs a plain .esp/.esm/.esl filename in 'plugin': {}",
            source.display()
        )));
    }
    Ok((Some(source), mod_dir.join(name)))
}

fn binary_or_authoring_dir(
    mod_dir: &Path,
    hooks: &dyn BuildHooks,
) -> Result<(Option<PathBuf>, PathBuf), BuildError> {
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(mod_dir)
        .map_err(|source| BuildError::Io {
            path: mod_dir.to_path_buf(),
            source,
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| source_vfs::is_file(&path) && has_extension(path, PLUGIN_EXTENSIONS))
        .collect();
    candidates.sort();
    let folder = file_name(mod_dir).to_lowercase();
    let matching: Vec<PathBuf> = candidates
        .iter()
        .filter(|path| {
            path.file_stem()
                .is_some_and(|stem| stem.to_string_lossy().to_lowercase() == folder)
        })
        .cloned()
        .collect();
    let candidates = if matching.is_empty() { candidates } else { matching };
    match candidates.len() {
        1 => Ok((None, candidates.into_iter().next().unwrap_or_default())),
        2.. => Err(BuildError::Message(
            "Multiple plugin binaries found; select one with --source".to_string(),
        )),
        0 if source_vfs::is_dir(&mod_dir.join("yaml")) => {
            let ext = hooks.plugin_ext(mod_dir, None);
            Ok((
                Some(mod_dir.join("yaml")),
                mod_dir.join(format!("{}.{ext}", file_name(mod_dir))),
            ))
        }
        0 => Err(BuildError::Message(format!(
            "No plugin binary or authoring source found in {}; use --source for a whole-plugin file",
            mod_dir.display()
        ))),
    }
}

fn plugin_metadata(dir: &Path) -> Option<PathBuf> {
    ["yaml", "json"]
        .iter()
        .map(|ext| dir.join(format!("plugin.{ext}")))
        .find(|candidate| source_vfs::is_file(&candidate))
}

fn read_document(path: &Path) -> Result<serde_json::Value, BuildError> {
    let text = source_vfs::read_to_string(path).map_err(|source| BuildError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let parsed: Result<serde_json::Value, String> = if has_extension(path, &["json"]) {
        serde_json::from_str(text).map_err(|err| err.to_string())
    } else {
        serde_saphyr::from_str(text).map_err(|err| err.to_string())
    };
    parsed.map_err(|err| BuildError::Message(format!("{}: {err}", path.display())))
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .is_some_and(|ext| extensions.iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::FakeHooks;

    fn mod_dir(root: &Path) -> PathBuf {
        let dir = root.join("B21_Test");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn binary_matching_the_folder_name_wins_over_others() {
        let root = tempfile::tempdir().unwrap();
        let dir = mod_dir(root.path());
        touch(&dir.join("Other.esp"));
        touch(&dir.join("b21_test.ESM"));
        let (_, plugin) = resolve_plugin_source(&dir, None, &FakeHooks).unwrap();
        assert_eq!(plugin, dir.join("b21_test.ESM"));
    }

    #[test]
    fn two_unmatched_binaries_are_ambiguous() {
        let root = tempfile::tempdir().unwrap();
        let dir = mod_dir(root.path());
        touch(&dir.join("One.esp"));
        touch(&dir.join("Two.esl"));
        assert!(resolve_plugin_source(&dir, None, &FakeHooks).is_err());
    }

    #[test]
    fn yaml_authoring_dir_builds_into_the_mod_named_plugin() {
        let root = tempfile::tempdir().unwrap();
        let dir = mod_dir(root.path());
        touch(&dir.join("yaml").join("plugin.yaml"));
        let (source, plugin) = resolve_plugin_source(&dir, None, &FakeHooks).unwrap();
        assert_eq!(source, Some(dir.join("yaml")));
        assert_eq!(plugin, dir.join("B21_Test.esp"));
    }

    #[test]
    fn yaml_authoring_dir_uses_the_plugin_yaml_name() {
        let root = tempfile::tempdir().unwrap();
        let dir = mod_dir(root.path());
        std::fs::create_dir_all(dir.join("yaml")).unwrap();
        std::fs::write(dir.join("yaml").join("plugin.yaml"), "plugin: FusionFramework.esl\n").unwrap();
        let (_, plugin) = resolve_plugin_source(&dir, None, &FakeHooks).unwrap();
        assert_eq!(plugin, dir.join("FusionFramework.esl"));
    }

    #[test]
    fn whole_plugin_yaml_names_its_plugin() {
        let root = tempfile::tempdir().unwrap();
        let dir = mod_dir(root.path());
        std::fs::write(
            dir.join("B21_Test.yaml"),
            "plugin: B21_Other.esm\nitems: []\n",
        )
        .unwrap();
        let (source, plugin) = resolve_plugin_source(&dir, None, &FakeHooks).unwrap();
        assert_eq!(source, Some(dir.join("B21_Test.yaml")));
        assert_eq!(plugin, dir.join("B21_Other.esm"));
    }

    #[test]
    fn whole_plugin_name_with_a_path_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let dir = mod_dir(root.path());
        std::fs::write(dir.join("B21_Test.json"), r#"{"plugin": "sub/B21.esp"}"#).unwrap();
        assert!(resolve_plugin_source(&dir, None, &FakeHooks).is_err());
    }

    #[test]
    fn explicit_source_must_stay_inside_the_mod() {
        let root = tempfile::tempdir().unwrap();
        let dir = mod_dir(root.path());
        touch(&root.path().join("outside.esp"));
        let outside = root.path().join("outside.esp");
        assert!(resolve_plugin_source(&dir, Some(&outside), &FakeHooks).is_err());
        assert!(resolve_plugin_source(&dir, Some(Path::new("../outside.esp")), &FakeHooks).is_err());
    }
}
