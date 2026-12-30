use std::collections::HashSet;
use std::path::{Path, PathBuf};

use materials_native::convert::ConvertMaterialsRequest;
use nif_core_native::model::NifFile;
use serde_json::Value;

use crate::phase::{PhaseCtx, PhaseError, PhaseReport};
use crate::run::ConversionRun;
use crate::source_inventory::Inventory;
use crate::game::Game;

pub use conv_rules_starfield::translate::material_swap::SWAP_TARGETS as STARFIELD_MATERIAL_SWAP_TARGETS;

pub fn active(run: &ConversionRun) -> bool {
    crate::run::native_assets_active(run) && run.source == Game::Starfield
}

pub fn material_namespace(run: &ConversionRun) -> String {
    let namespace = crate::run::base_asset_namespace_for_run(run);
    if namespace.is_empty() {
        "Starfield".into()
    } else {
        namespace
    }
}

fn resource_path(path: &str, root: &str) -> Result<String, PhaseError> {
    let path = path
        .trim_end_matches('\0')
        .replace('\\', "/")
        .to_ascii_lowercase();
    // Build-tree prefixes: .mat files name `../../pc/data/textures/...`; some records name the build machine's absolute
    // path ending in `pc/data/materials/...` (which the asset graph also prefixes with `materials/`).
    let path = after_segment(&path, "pc/data/")
        .or_else(|| path.contains(':').then(|| after_segment(&path, "data/")).flatten())
        .unwrap_or(&path);
    let path = path.strip_prefix("data/").unwrap_or(path);
    if path.is_empty()
        || path.contains(':')
        || path.starts_with('/')
        || path
            .split('/')
            .any(|part| part == ".." || part == "." || part.is_empty())
    {
        return Err(PhaseError::BadParams(format!(
            "invalid Starfield resource path: {path}"
        )));
    }
    Ok(if path.starts_with(&format!("{root}/")) {
        path.into()
    } else {
        format!("{root}/{path}")
    })
}

/// The rest of `path` after the last `segment` that starts a path component.
fn after_segment<'a>(path: &'a str, segment: &str) -> Option<&'a str> {
    path.rmatch_indices(segment)
        .find(|(index, _)| *index == 0 || path.as_bytes()[index - 1] == b'/')
        .map(|(index, _)| &path[index + segment.len()..])
}

/// One unresolvable path costs its own item, never the stage.
fn reject(ctx: &PhaseCtx<'_>, phase: &'static str, error: PhaseError) {
    let _ = ctx.run.event_tx.try_send(crate::phase::PhaseEvent::Log {
        phase,
        level: crate::phase::LogLevel::Error,
        message: format!("{error}; skipped"),
    });
}

fn source_root<'a>(ctx: &'a PhaseCtx<'_>) -> &'a Path {
    ctx.run
        .config
        .source_extracted_dir
        .as_deref()
        .unwrap_or(ctx.source_extracted_dir)
}

fn resolve(inventory: &mut Inventory, root: &Path, path: &str) -> Option<PathBuf> {
    let mut current = root.to_path_buf();
    for part in path.split('/') {
        current = inventory.child_case_insensitive(&current, part)?;
    }
    source_vfs::is_file(&current).then_some(current)
}

fn namespaced(path: &str, namespace: &str) -> String {
    crate::relocation::insert_namespace_after_root(path, namespace)
}

fn target_owns(ctx: &PhaseCtx<'_>, path: &str) -> bool {
    ctx.run.target_assets.as_ref().is_some_and(|store| store.has_asset(path))
        || [ctx.target_extracted_dir, ctx.target_data_dir].into_iter().flatten().any(|root| source_vfs::is_file(&root.join(path)))
}

/// Where a source texture ships: under its own path, so records and materials share one copy, or in the namespace when
/// Fallout 4 has a file of that name.
fn shipped_texture(ctx: &PhaseCtx<'_>, source: &str) -> String {
    if ctx.run.relocation_members.contains(source) || target_owns(ctx, source) {
        namespaced(source, &material_namespace(ctx.run))
    } else {
        source.to_owned()
    }
}

fn read(path: &Path) -> Result<Vec<u8>, PhaseError> {
    source_vfs::read(path)
        .map_err(|error| PhaseError::Internal(format!("{}: {error}", path.display())))
}

enum Payload {
    Bytes(Vec<u8>),
    File(PathBuf),
}

/// Writes the planned outputs on the stage's worker pool. A later write of the same output wins, as in plan
/// order; the first failure in plan order is the error.
fn write_planned(ctx: &PhaseCtx<'_>, planned: Vec<(String, Payload)>) -> Result<(), PhaseError> {
    use rayon::prelude::*;
    let last: rustc_hash::FxHashMap<String, usize> =
        planned.iter().enumerate().map(|(index, (output, _))| (output.to_ascii_lowercase(), index)).collect();
    let (sink, data, cancel) = (ctx.run.output_sink.as_ref(), ctx.mod_path.join("data"), ctx.cancel);
    let results: Vec<Result<(), PhaseError>> = planned
        .par_iter()
        .enumerate()
        .filter(|(index, (output, _))| last[&output.to_ascii_lowercase()] == *index)
        .map(|(_, (output, payload))| {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(PhaseError::Cancelled);
            }
            let read_bytes;
            let bytes = match payload {
                Payload::Bytes(bytes) => bytes,
                Payload::File(file) => {
                    read_bytes = read(file)?;
                    &read_bytes
                }
            };
            match sink {
                Some(sink) => sink.write_asset(output, bytes).map_err(|error| PhaseError::Internal(error.to_string())),
                None => regen_core::sink::write_creating_parent(&data.join(output), bytes)
                    .map_err(|error| PhaseError::Internal(format!("{output}: {error}"))),
            }
        })
        .collect();
    results.into_iter().collect()
}

fn rewrite_dependencies(
    value: &mut Value,
    shipped: &dyn Fn(&str) -> String,
    dependencies: &mut Vec<String>,
) -> Result<(), PhaseError> {
    match value {
        Value::String(path) => {
            let lower = path.to_ascii_lowercase();
            let root = if lower.ends_with(".mat") {
                "materials"
            } else if lower.ends_with(".dds") {
                "textures"
            } else {
                return Ok(());
            };
            let source = resource_path(path, root)?;
            // These are engine schema identifiers, not files in the extracted material tree.
            if source.starts_with("materials/layered/root/") {
                return Ok(());
            }
            *path = shipped(&source);
            dependencies.push(source);
        }
        Value::Array(values) => {
            for value in values {
                rewrite_dependencies(value, shipped, dependencies)?;
            }
        }
        Value::Object(values) => {
            for value in values.values_mut() {
                rewrite_dependencies(value, shipped, dependencies)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Fusion Shaders blends Summary layers as Linear, PositionContrast or Additive and refuses the whole material on any other
/// mode, which then draws untextured. Apparel and skin layers ship as Linear, as the BGSM bake already blends them.
fn fusion_blend_modes(material: &mut Value) {
    let Some(Value::Object(summary)) = material.get_mut("Summary") else {
        return;
    };
    for layer in summary.values_mut() {
        if let Some(Value::String(mode)) = layer.pointer_mut("/Blender/BlendMode")
            && matches!(mode.as_str(), "CharacterCombine" | "Skin")
        {
            *mode = "Linear".into();
        }
    }
}

/// `materials/...` paths of every `.mat` the run's NIFs (`params.nif_paths`) name.
/// Unresolvable references are logged and counted in `rejected`.
pub fn nif_material_refs(ctx: &PhaseCtx<'_>, rejected: &mut u32) -> Result<Vec<String>, PhaseError> {
    let mut materials = Vec::new();
    for entry in ctx.params["nif_paths"].as_array().into_iter().flatten() {
        ctx.check_cancel()?;
        let Some(path) = entry["resolved_path"].as_str().filter(|path| !path.is_empty()) else {
            continue;
        };
        let references = NifFile::load_referenced_asset_paths(Path::new(path))
            .map_err(|error| PhaseError::Internal(format!("{path}: {error}")))?;
        for material in references.materials {
            if material.to_ascii_lowercase().ends_with(".mat") {
                match resource_path(&material, "materials") {
                    Ok(material) => materials.push(material),
                    Err(error) => {
                        *rejected += 1;
                        reject(ctx, "convert_materials_v2", error);
                    }
                }
            }
        }
    }
    Ok(materials)
}

// Starfield's loader accepts raw control characters inside strings (a texture path can hold a newline); serde_json does not, so they are dropped.
pub(crate) fn parse_mat_json(bytes: &[u8]) -> Result<Value, serde_json::Error> {
    serde_json::from_slice(bytes).or_else(|_| {
        let mut cleaned = Vec::with_capacity(bytes.len());
        let (mut in_string, mut escaped) = (false, false);
        for &byte in bytes {
            if in_string {
                if byte < 0x20 {
                    continue;
                }
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
            } else if byte == b'"' {
                in_string = true;
            }
            cleaned.push(byte);
        }
        serde_json::from_slice(&cleaned)
    })
}

pub fn copy_materials(ctx: &PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
    let request = ConvertMaterialsRequest::from_json(ctx.params).map_err(PhaseError::BadParams)?;
    let source = source_root(ctx);
    let namespace = material_namespace(ctx.run);
    let shipped = |path: &str| if path.starts_with("textures/") { shipped_texture(ctx, path) } else { namespaced(path, &namespace) };
    let texture_stage_copies_all = ctx.params["textures_copied"].as_bool().unwrap_or(false);
    let mut inventory = Inventory::default();
    let mut report = PhaseReport::default();
    let mut pending = Vec::new();
    for entry in request.materials {
        match resource_path(&entry.source_path, "materials") {
            Ok(path) => pending.push((path, (!entry.resolved_path.is_empty()).then(|| PathBuf::from(entry.resolved_path)))),
            Err(error) => {
                report.items_failed += 1;
                reject(ctx, "convert_materials_v2", error);
            }
        }
    }
    if request.convert_all {
        for path in inventory.files(
            &source.join("materials"),
            &[".mat".into()],
            true,
            true,
            false,
        ) {
            let file = PathBuf::from(path);
            let relative = file
                .strip_prefix(source)
                .map_err(|error| PhaseError::Internal(error.to_string()))?;
            pending.push((
                resource_path(&relative.to_string_lossy(), "materials")?,
                Some(file),
            ));
        }
    }
    for material in nif_material_refs(ctx, &mut report.items_failed)? {
        pending.push((material, None));
    }
    let mut seen = HashSet::new();
    let mut planned = Vec::new();
    while let Some((path, resolved)) = pending.pop() {
        ctx.check_cancel()?;
        if !seen.insert(path.clone()) {
            continue;
        }
        // One absent file (Starfield names a few textures it never ships) costs that file, not the run.
        let Some(resolved) = resolved.filter(|file| source_vfs::is_file(&file)).or_else(|| resolve(&mut inventory, source, &path)) else {
            report.warnings += 1;
            let _ = ctx.run.event_tx.try_send(crate::phase::PhaseEvent::Log {
                phase: "convert_materials_v2",
                level: crate::phase::LogLevel::Warn,
                message: format!("Starfield native dependency missing: {path}; extract JSON .mat files and their textures"),
            });
            continue;
        };
        let output = shipped(&path);
        if texture_stage_copies_all && output == path {
            continue;
        }
        // A .mat is read here for its dependencies; every other file is copied by write_planned.
        let payload = if path.ends_with(".mat") {
            let bytes = read(&resolved)?;
            let mut material = match parse_mat_json(&bytes) {
                Ok(material) => material,
                Err(error) => {
                    report.warnings += 1;
                    let _ = ctx.run.event_tx.try_send(crate::phase::PhaseEvent::Log {
                        phase: "convert_materials_v2",
                        level: crate::phase::LogLevel::Warn,
                        message: format!("{path}: skipped, not a JSON .mat: {error}"),
                    });
                    continue;
                }
            };
            let mut dependencies = Vec::new();
            if let Err(error) = rewrite_dependencies(&mut material, &shipped, &mut dependencies) {
                report.items_failed += 1;
                reject(ctx, "convert_materials_v2", PhaseError::BadParams(format!("{path}: {error}")));
                continue;
            }
            fusion_blend_modes(&mut material);
            pending.extend(dependencies.into_iter().map(|path| (path, None)));
            Payload::Bytes(serde_json::to_vec(&material).map_err(|error| PhaseError::Internal(error.to_string()))?)
        } else {
            Payload::File(resolved)
        };
        planned.push((output, payload));
        report.assets_written += 1;
    }
    write_planned(ctx, planned)?;
    Ok(report)
}

pub fn copy_textures(ctx: &PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
    let source = source_root(ctx);
    let mut inventory = Inventory::default();
    let mut entries = crate::phase::textures::parse_texture_entries(ctx.params.get("textures"));
    if ctx.params["convert_all"].as_bool().unwrap_or(false) {
        entries.extend(
            inventory
                .files(
                    &source.join("textures"),
                    &[".dds".into()],
                    true,
                    true,
                    false,
                )
                .into_iter()
                .map(|source_path| crate::phase::textures::TextureEntry {
                    source_path,
                    output_subpath: None,
                }),
        );
    }
    let mut seen = HashSet::new();
    let mut report = PhaseReport::default();
    let mut planned = Vec::new();
    for entry in entries {
        ctx.check_cancel()?;
        let candidate = Path::new(&entry.source_path);
        let own = ctx.run.config.user_mod_asset_roots.iter().find_map(|root| candidate.strip_prefix(root).ok());
        let relative = own.or_else(|| candidate.strip_prefix(source).ok()).unwrap_or(candidate);
        let paths = resource_path(&relative.to_string_lossy(), "textures").and_then(|relative| {
            Ok(match entry.output_subpath {
                Some(path) => (relative, Some(resource_path(&path, "textures")?)),
                None => (relative, None),
            })
        });
        let (relative, output) = match paths {
            Ok(paths) => paths,
            Err(error) => {
                report.items_failed += 1;
                reject(ctx, "convert_textures_v2", error);
                continue;
            }
        };
        let output = if let Some(output) = output {
            output
        } else if own.is_some() {
            shipped_texture(ctx, &relative)
        } else if ctx.run.relocation_members.contains(&relative) {
            namespaced(&relative, &material_namespace(ctx.run))
        } else {
            relative.clone()
        };
        if !seen.insert(output.to_ascii_lowercase()) {
            continue;
        }
        if target_owns(ctx, &output) {
            report.records_dropped += 1;
            continue;
        }
        let resolved = own.map(|_| candidate.to_path_buf()).or_else(|| resolve(&mut inventory, source, &relative)).ok_or_else(|| {
            PhaseError::Internal(format!("Starfield texture missing: {relative}"))
        })?;
        // Always replace an earlier converted DDS, even with skip-existing enabled.
        planned.push((output, Payload::File(resolved)));
        report.assets_written += 1;
    }
    // FO4's landscape shader draws the terrain TXSTs, so they name copies of the terrain stage's CE2 bakes.
    for job in crate::phase::textures_v2::parse_terrain_jobs(ctx.params)? {
        let Some(maps) = job.baked_fo4_maps() else {
            report.items_failed += 1;
            let _ = ctx.run.event_tx.try_send(crate::phase::PhaseEvent::Log {
                phase: "convert_textures_v2",
                level: crate::phase::LogLevel::Error,
                message: format!("Starfield terrain bundle {} has no baked FO4 maps", job.output_prefix),
            });
            continue;
        };
        for (suffix, source) in maps {
            let output = resource_path(&format!("{}_{suffix}.dds", job.output_prefix), "textures")?;
            if seen.insert(output.to_ascii_lowercase()) {
                planned.push((output, Payload::File(PathBuf::from(source))));
                report.assets_written += 1;
            }
        }
    }
    write_planned(ctx, planned)?;
    Ok(report)
}

#[cfg(test)]
mod tests;
