use std::path::Path;

use mk_core::unreal_source::UnrealSource;
use serde::{Deserialize, Serialize};

use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialImport {
    pub package: String,
    pub prefix: String,
    pub recipe: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnrealMaterialParams {
    pub source: UnrealSource,
    pub materials: Vec<MaterialImport>,
    #[serde(default)]
    pub exports: std::collections::BTreeMap<String, std::path::PathBuf>,
}

pub struct UnrealMaterialsPhase;

pub fn validate_prefix(prefix: &str) -> Result<(), String> {
    if prefix.is_empty() || prefix.contains(['\\', ':'])
        || prefix.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return Err(format!("Invalid material or mesh output prefix: {prefix}"));
    }
    Ok(())
}

pub fn validate_materials(materials: &[MaterialImport]) -> Result<(), String> {
    let mut prefixes = std::collections::HashSet::new();
    let mut packages = std::collections::HashSet::new();
    for material in materials {
        validate_prefix(&material.prefix)?;
        if !prefixes.insert(material.prefix.to_lowercase()) || !packages.insert(material.package.to_lowercase()) {
            return Err(format!("Duplicate material output prefix or package: {}", material.prefix));
        }
    }
    Ok(())
}

impl Phase for UnrealMaterialsPhase {
    fn name(&self) -> &'static str { "convert_unreal_materials" }

    fn requires_source_plugin(&self) -> bool { false }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let params: UnrealMaterialParams = serde_json::from_value(ctx.params.clone())
            .map_err(|error| PhaseError::BadParams(error.to_string()))?;
        let report = import_materials(&params, ctx.mod_path, ctx.cancel).map_err(|error| {
            if ctx.cancel.load(std::sync::atomic::Ordering::Relaxed) { PhaseError::Cancelled }
            else { PhaseError::Internal(error) }
        })?;
        if !params.materials.is_empty() {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: self.name(), level: LogLevel::Warn,
                message: "Unreal material recipes use a static dry-weather profile. See debug/unreal for source bindings and conversion evidence.".into() });
        }
        Ok(report)
    }
}

pub fn import_materials(params: &UnrealMaterialParams, mod_path: &Path, cancel: &std::sync::atomic::AtomicBool) -> Result<PhaseReport, String> {
    validate_materials(&params.materials)?;
    let mut report = PhaseReport::default();
    for material in &params.materials {
        report.assets_written += import_material(params, material, mod_path, cancel)?;
        report.warnings += 1;
    }
    Ok(report)
}

/// Converts one material and returns the number of files written under `mod_path/data`.
pub fn import_material(params: &UnrealMaterialParams, material: &MaterialImport, mod_path: &Path, cancel: &std::sync::atomic::AtomicBool) -> Result<u32, String> {
    let debug = mod_path.join("debug/unreal");
    std::fs::create_dir_all(&debug).map_err(|e| e.to_string())?;
    let mut written = 0;
    {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) { return Err("cancelled".into()); }
        let stage = tempfile::tempdir_in(&debug).map_err(|e| e.to_string())?;
        let cached = params.exports.get(&material.package.to_ascii_lowercase());
        let raw = cached.cloned().unwrap_or_else(|| stage.path().join("source"));
        let export = if cached.is_some() { params.source.read_export("material", &material.package, &raw)? }
            else { params.source.export("material", &material.package, &raw, cancel)? };
        let normalized = materials_native::unreal::normalize_export(&export, &material.recipe).map_err(|e| e.to_string())?;
        let converted = stage.path().join("Data");
        materials_native::unreal::convert_nnrm_manifest(&normalized, &raw, &converted, &material.prefix).map_err(|e| e.to_string())?;
        for relative in converted_asset_paths(&converted, &["Materials", "Textures"])? {
            let target = mod_path.join("data").join(&relative);
            std::fs::create_dir_all(target.parent().ok_or("Invalid material destination")?).map_err(|e| e.to_string())?;
            source_vfs::copy(converted.join(relative), target).map_err(|e| e.to_string())?;
            written += 1;
        }
        let evidence = debug.join(&material.prefix);
        std::fs::create_dir_all(&evidence).map_err(|e| e.to_string())?;
        source_vfs::copy(raw.join("manifest.json"), evidence.join("source.json")).map_err(|e| e.to_string())?;
        std::fs::write(evidence.join("normalized.json"), serde_json::to_vec_pretty(&normalized).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        source_vfs::copy(converted.join("conversion.json"), evidence.join("conversion.json")).map_err(|e| e.to_string())?;
    }
    Ok(written)
}

pub(super) fn converted_asset_paths(output: &Path, folders: &[&str]) -> Result<Vec<std::path::PathBuf>, String> {
    let mut directories: Vec<_> = folders.iter().map(|folder| output.join(folder)).collect();
    let mut paths = Vec::new();
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_dir() { directories.push(entry.path()); }
            else if kind.is_file() { paths.push(entry.path().strip_prefix(output).map_err(|e| e.to_string())?.to_owned()); }
            else { return Err("Converted material output contains a non-file asset".into()); }
        }
    }
    paths.sort();
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_output_escape_before_invoking_reader() {
        let root = tempfile::tempdir().unwrap();
        let params = UnrealMaterialParams {
            source: UnrealSource { game_id: "test".into(), paks: root.path().into(), usmap: "missing".into(),
                engine: "GAME_UE5_3".into(), exporter: "missing".into() },
            materials: vec![MaterialImport { package: "/Game/Test".into(), prefix: "../escape".into(), recipe: "test".into() }],
            exports: Default::default(),
        };
        let error = import_materials(&params, root.path(), &std::sync::atomic::AtomicBool::new(false)).unwrap_err();
        assert!(error.contains("Invalid material or mesh"));
        assert!(!root.path().join("data").exists());
    }
}
