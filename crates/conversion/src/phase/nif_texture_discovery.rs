//! Texture files a source NIF names but no record points at (`convert_textures_v2`'s NIF scan).

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use conv_core::error::ConversionError;
use nif_core_native::model::NifFile;
use rayon::prelude::*;
use serde_json::Value as JsonValue;

use crate::phase::PhaseError;
use crate::phase::progress::ProgressReporter;

const ERROR_EXAMPLE_LIMIT: usize = 25;

/// Absolute resolved source paths keep equal game-relative paths in different roots distinct.
pub(crate) type SourceNifTextureRefs = HashMap<String, Vec<String>>;

struct TextureEntry {
    source_path: String,
    resolved_path: String,
}

struct NifEntry {
    source_path: String,
    resolved_path: String,
}

#[derive(Default)]
struct NifDiscovery {
    textures: Vec<TextureEntry>,
    reused: usize,
    failures: u32,
    warning_messages: Vec<String>,
}

impl NifDiscovery {
    fn fail(&mut self, message: String) {
        self.failures += 1;
        if self.warning_messages.len() < ERROR_EXAMPLE_LIMIT {
            self.warning_messages.push(message);
        }
    }
}

pub(crate) struct NifTextureDiscovery {
    /// `(game-relative source path, absolute resolved path)`.
    pub textures: Vec<(String, String)>,
    pub reused: usize,
    pub failures: u32,
    pub warnings: Vec<String>,
}

pub(crate) fn discover_nif_texture_dependencies_with_progress(
    params: &JsonValue,
    reporter: &ProgressReporter,
    workers: Option<usize>,
    source_refs: &SourceNifTextureRefs,
) -> Result<NifTextureDiscovery, PhaseError> {
    let entries = parse_nif_entries(params)?;
    let NifDiscovery {
        textures,
        reused,
        failures,
        warning_messages,
    } = crate::worker_pool::install(workers, || discover_nif_textures_with_progress(entries, Some(reporter), source_refs))
        .map_err(|err| PhaseError::Internal(format!("rayon pool error: {err}")))?;
    Ok(NifTextureDiscovery {
        textures: textures
            .into_iter()
            .map(|entry| (entry.source_path, entry.resolved_path))
            .collect(),
        reused,
        failures,
        warnings: warning_messages,
    })
}

fn parse_nif_entries(params: &JsonValue) -> Result<Vec<NifEntry>, PhaseError> {
    let Some(entries) = params.get("nif_paths") else {
        return Ok(Vec::new());
    };
    let entries = entries
        .as_array()
        .ok_or_else(|| PhaseError::BadParams("nif_paths must be an array".into()))?;
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let source_path = entry
                .get("source_path")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| {
                    PhaseError::BadParams(format!(
                        "nif_paths[{index}].source_path missing or not a string"
                    ))
                })?
                .to_string();
            let resolved_path = entry
                .get("resolved_path")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            Ok(NifEntry {
                source_path,
                resolved_path,
            })
        })
        .collect()
}

// The `copy_textures:` message prefix is the retired phase's; kept so the warning text stays the same.
// Per-NIF results fold in input order, so the textures and the first warnings match a serial scan.
fn discover_nif_textures_with_progress(
    nif_entries: Vec<NifEntry>,
    reporter: Option<&ProgressReporter>,
    source_refs: &SourceNifTextureRefs,
) -> NifDiscovery {
    let per_nif: Vec<NifDiscovery> = nif_entries
        .into_par_iter()
        .map(|entry| scan_nif(&entry, reporter, source_refs.get(&entry.resolved_path).map(Vec::as_slice)))
        .collect();
    let mut discovery = NifDiscovery::default();
    for nif in per_nif {
        discovery.textures.extend(nif.textures);
        discovery.reused += nif.reused;
        discovery.failures += nif.failures;
        let room = ERROR_EXAMPLE_LIMIT.saturating_sub(discovery.warning_messages.len());
        discovery
            .warning_messages
            .extend(nif.warning_messages.into_iter().take(room));
    }
    discovery
}

fn scan_nif(entry: &NifEntry, reporter: Option<&ProgressReporter>, source_refs: Option<&[String]>) -> NifDiscovery {
    let mut discovery = NifDiscovery::default();
    if let Some(reporter) = reporter {
        reporter.set_item(format!("Scanning NIF textures: {}", entry.source_path));
    }
    let nif_path = Path::new(&entry.resolved_path);
    let refs = match source_refs {
        Some(refs) => {
            discovery.reused = 1;
            Ok(Cow::Borrowed(refs))
        }
        None => NifFile::load(nif_path).map(|nif| Cow::Owned(nif.referenced_asset_paths().textures)),
    };
    match refs {
        Ok(refs) => match extracted_root_from_nif(nif_path) {
            Ok(source_root) => {
                append_nif_texture_refs(&mut discovery, &source_root, &refs, &entry.source_path);
            }
            Err(error) => discovery.fail(format!(
                "copy_textures: NIF dependency root failed {}: {error}",
                entry.source_path
            )),
        },
        Err(error) => discovery.fail(format!(
            "copy_textures: NIF dependency scan failed {}: {error}",
            entry.source_path
        )),
    }
    if let Some(reporter) = reporter {
        reporter.inc(1);
    }
    discovery
}

fn append_nif_texture_refs(
    discovery: &mut NifDiscovery,
    source_root: &Path,
    refs: &[String],
    source_path: &str,
) {
    for texture_ref in refs {
        match texture_entry_from_ref(source_root, texture_ref) {
            Ok(texture) => discovery.textures.push(texture),
            Err(error) => discovery.fail(format!(
                "copy_textures: NIF texture ref rejected {source_path} ({texture_ref}): {error}"
            )),
        }
    }
}

fn extracted_root_from_nif(nif_path: &Path) -> Result<PathBuf, ConversionError> {
    let mut ancestor = nif_path.parent();
    while let Some(directory) = ancestor {
        if directory
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("Meshes"))
        {
            return directory
                .parent()
                .map(Path::to_path_buf)
                .ok_or_else(|| ConversionError::InvalidData(format!("Meshes directory has no parent: {}", directory.display())));
        }
        ancestor = directory.parent();
    }
    Err(ConversionError::InvalidData(format!(
        "resolved NIF path has no Meshes ancestor: {}",
        nif_path.display()
    )))
}

fn texture_entry_from_ref(source_root: &Path, texture_ref: &str) -> Result<TextureEntry, ConversionError> {
    // The converted mesh names the `pc` copy of an `xbox` texture, so that is the file to convert.
    if let Cow::Owned(platform) = conv_core::legacy_assets::pc_platform_path(texture_ref)
        && let Ok(pc) = texture_entry_at(source_root, &platform)
        && source_vfs::is_file(Path::new(&pc.resolved_path))
    {
        return Ok(pc);
    }
    texture_entry_at(source_root, texture_ref)
}

fn texture_entry_at(source_root: &Path, texture_ref: &str) -> Result<TextureEntry, ConversionError> {
    let parts = texture_relative_parts(texture_ref)?;
    let source_path = format!("Textures/{}", parts.join("/"));
    let resolved_path = parts
        .iter()
        .fold(source_root.join("Textures"), |path, part| path.join(part));
    Ok(TextureEntry {
        source_path,
        resolved_path: resolved_path.to_string_lossy().to_string(),
    })
}

fn texture_relative_parts(source_path: &str) -> Result<Vec<String>, ConversionError> {
    let normalized = source_path.replace('\\', "/");
    let mut parts = normalized
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != ".")
        .map(str::to_string)
        .collect::<Vec<_>>();
    if parts.iter().any(|part| part == ".." || part.contains(':')) {
        return Err(ConversionError::InvalidData(format!("unsafe texture path: {source_path}")));
    }
    for root in ["data", "textures"] {
        if parts
            .first()
            .is_some_and(|part| part.eq_ignore_ascii_case(root))
        {
            parts.remove(0);
        }
    }
    if parts.first().is_some_and(|part| mk_core::asset_path::is_known_asset_prefix(part)) {
        parts.remove(0);
    }
    if parts.is_empty() {
        return Err(ConversionError::InvalidData(format!(
            "texture path has no relative filename: {source_path}"
        )));
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "nif_texture_discovery_{label}_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn texture_ref_outside_the_root_is_rejected() {
        assert!(
            texture_entry_from_ref(Path::new("C:/extracted/fnv"), "textures/../escape.dds")
                .is_err()
        );
    }

    #[test]
    fn parallel_scan_keeps_serial_warning_order_and_cap() {
        let temp = temp_dir("nif_order");
        let count = ERROR_EXAMPLE_LIMIT + 15;
        let entries: Vec<NifEntry> = (0..count)
            .map(|index| NifEntry {
                source_path: format!("Meshes/fnv/missing_{index:03}.nif"),
                resolved_path: temp
                    .join(format!("extracted/fnv/Meshes/missing_{index:03}.nif"))
                    .to_string_lossy()
                    .to_string(),
            })
            .collect();

        let discovery = crate::worker_pool::install(Some(8), || {
            discover_nif_textures_with_progress(entries, None, &HashMap::new())
        })
        .unwrap();

        assert_eq!(discovery.failures as usize, count);
        assert_eq!(discovery.warning_messages.len(), ERROR_EXAMPLE_LIMIT);
        for (index, message) in discovery.warning_messages.iter().enumerate() {
            assert!(
                message.contains(&format!("missing_{index:03}.nif")),
                "warning {index} out of order: {message}"
            );
        }
    }

    #[test]
    fn nif_dependency_scan_finds_fnv_tall_grass_and_no_lighting_textures() {
        let temp = temp_dir("fnv_grass");
        let root = temp.join("extracted/fnv");

        let mut nif = NifFile::new("fnv");
        let mut shader = nif_core_native::model::NifBlock::new(0, "TallGrassShaderProperty");
        shader.set_field(
            "File Name",
            nif_core_native::model::NifValue::String(
                "textures\\landscape\\grass\\GrassWastelandComp01.dds".to_string(),
            ),
        );
        nif.blocks.push(shader);

        let mut discovery = NifDiscovery::default();
        append_nif_texture_refs(
            &mut discovery,
            &root,
            &nif.referenced_asset_paths().textures,
            "Meshes/landscape/grass/grasswasteland01.nif",
        );

        assert_eq!(discovery.failures, 0, "{:?}", discovery.warning_messages);
        assert_eq!(discovery.textures.len(), 1);
        assert_eq!(
            discovery.textures[0].source_path,
            "Textures/landscape/grass/grasswastelandcomp01.dds"
        );
        assert_eq!(
            Path::new(&discovery.textures[0].resolved_path),
            root.join("Textures/landscape/grass/grasswastelandcomp01.dds")
        );

        let temp = temp_dir("fnv_no_lighting");
        let root = temp.join("extracted/fnv");

        let mut nif = NifFile::new("fnv");
        let mut shader = nif_core_native::model::NifBlock::new(0, "BSShaderNoLightingProperty");
        shader.set_field(
            "File Name",
            nif_core_native::model::NifValue::String(
                "textures\\effects\\FXDustSmallGen01.dds".to_string(),
            ),
        );
        nif.blocks.push(shader);

        let mut discovery = NifDiscovery::default();
        append_nif_texture_refs(
            &mut discovery,
            &root,
            &nif.referenced_asset_paths().textures,
            "Meshes/effects/ambient/fxswampgas01.nif",
        );

        assert_eq!(discovery.failures, 0, "{:?}", discovery.warning_messages);
        assert_eq!(discovery.textures.len(), 1);
        assert_eq!(
            discovery.textures[0].source_path,
            "Textures/effects/fxdustsmallgen01.dds"
        );
        assert_eq!(
            Path::new(&discovery.textures[0].resolved_path),
            root.join("Textures/effects/fxdustsmallgen01.dds")
        );
    }
}
