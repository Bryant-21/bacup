//! starfield_materials: BGSM -> Starfield `.mat` phase. Params are a pre-resolved `materials` entry list (`bgsm_rel`, `resolved_path`) plus
//! `source_extracted`, built by the driver's NIF/record walk. Output: one loose `.mat` (never packed) per BGSM at `<mod>/data/<mat_out_rel(bgsm_rel)>`.
//! CRC casing contract: the NIF's MaterialID extra-data CRC and this phase's `.mat` object ids are both `bethesda_crc32(mat_rel.lower())`, where
//! `mat_rel` is the backslash form written into the NIF's BSLightingShaderProperty.Name; `mat_out_rel` forces backslashes so the CRC input does not
//! depend on the caller's `bgsm_rel` spelling.

use conv_core::error::ConversionError;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::Value as JsonValue;

use crate::phase::progress::ProgressReporter;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use material_upgrade_native::classify::MaterialClass;
use material_upgrade_native::pbr_core::describe_bgsm;
use materials_native::starfield_mat::{MatSettings, MatTextures, ShaderModel, map_bgsm_to_mat_inputs, palette_suffix, parse_fo4_material, write_starfield_mat};

// The record stage's `LMSW` swap paths go through the same function.
pub use conv_rules_starfield::fo4_starfield::material_swap::mat_out_rel;

fn resolve_path(source_extracted: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        source_extracted.join(p)
    }
}

pub use conv_rules_starfield::fo4_starfield::decals::TEXTURE_SET_MATERIAL;

/// Writes one BGSM's mapped `.mat` (from [`MaterialJob`]) through the sink at `mat_out_rel(bgsm_rel)`. `seen_crcs` guards CRC32
/// collisions across the phase run (threaded in plan order); a collision is a hard error, never a silent overwrite.
fn write_mat(
    mapped: &(MatTextures, MatSettings),
    bgsm_rel: &str,
    sink: &regen_core::Sink,
    by: regen_core::JobRef,
    seen_crcs: &mut HashSet<u32>,
) -> Result<(), ConversionError> {
    let rel = mat_out_rel(bgsm_rel);
    let json_text = write_starfield_mat(&rel, &mapped.0, &mapped.1, seen_crcs)?;
    let at = regen_core::DataPath::new(&rel).map_err(ConversionError::external)?;
    sink.put(&at, json_text.as_bytes(), by).map(|_| ()).map_err(ConversionError::external)
}

/// Reads and maps one BGSM; the stage writes the `.mat` in plan order (the CRC guard is
/// order-dependent).
struct MaterialJob<'a> {
    entry: &'a MaterialEntry,
    /// Whether a texture (relative to `Textures/`) exists in the source data, as `starfield_textures` resolves it.
    source_exists: &'a (dyn Fn(&str) -> bool + Sync),
}

impl regen_core::AssetJob for MaterialJob<'_> {
    const KIND: regen_core::JobKind = regen_core::JobKind::Material;
    type Out = Result<(MatTextures, MatSettings), ConversionError>;

    fn key(&self) -> regen_core::JobKey {
        let params = format!("fo4>starfield pbr1 {}", self.entry.bgsm_rel);
        regen_core::JobKey::new(Self::KIND, params.as_bytes(), &[regen_core::jobs::input_fingerprint(&self.entry.resolved_path)])
    }

    fn estimate(&self) -> u64 {
        Self::KIND.estimate(0)
    }

    fn run(&self, _cx: &regen_core::JobCx<'_>) -> Result<Self::Out, regen_core::ItemFailure> {
        Ok(source_vfs::read(&self.entry.resolved_path)
            .map_err(|e| ConversionError::context(format!("{}: {e}", self.entry.resolved_path.display()), e))
            .and_then(|bytes| {
                let (mut tex, settings) = map_material(&bytes, &self.entry.bgsm_rel).map_err(ConversionError::external)?;
                let (data, _) = parse_fo4_material(&bytes).map_err(ConversionError::external)?;
                drop_absent_maps(&mut tex, &data, self.source_exists);
                Ok((tex, settings))
            }))
    }
}

/// Drops the slots whose FO4 source map is absent (`starfield_textures` cannot write them) so the shader model's default applies.
/// A missing greyscale palette falls back to the set's plain `_color`; a missing `_d` drops every slot.
fn drop_absent_maps(tex: &mut MatTextures, data: &materials_native::bgsm::BgsmData, source_exists: &dyn Fn(&str) -> bool) {
    let absent = |raw: &str| {
        let rel = crate::phase::starfield_textures::texture_reference(raw);
        !rel.is_empty() && !source_exists(&rel)
    };
    if absent(&data.DiffuseTexture) {
        *tex = MatTextures::default();
        return;
    }
    let emissive_is_color = tex.emissive.as_ref() == Some(&tex.color);
    if absent(&data.NormalTexture) {
        tex.normal = None;
        tex.ao = None;
    }
    if absent(data.DisplacementTexture.as_deref().unwrap_or_default()) {
        tex.height = None;
    }
    if !emissive_is_color && absent(data.GlowTexture.as_deref().unwrap_or_default()) {
        tex.emissive = None;
    }
    if let Some(suffix) = palette_suffix(data).filter(|_| absent(&data.GreyscaleTexture)) {
        if let Some(stem) = tex.color.strip_suffix(&format!("_{suffix}_color.dds")) {
            tex.color = format!("{stem}_color.dds");
            if emissive_is_color {
                tex.emissive = Some(tex.color.clone());
            }
        }
    }
}

/// [`map_bgsm_to_mat_inputs`] plus the class-level choices it cannot make: FO4 foliage (translucent organic, on a tree or two-sided
/// card) takes Starfield's vegetation model; subsurface skin-class bodies (no skin-tint flag) take the SSS body-skin model; other
/// SSS bodies stay standard, like vanilla Starfield creatures.
pub(crate) fn map_material(bytes: &[u8], bgsm_rel: &str) -> Result<(MatTextures, MatSettings), String> {
    let (tex, mut settings) = map_bgsm_to_mat_inputs(bytes)?;
    let (data, bgem) = parse_fo4_material(bytes)?;
    if bgem.is_some() || settings.shader_model != ShaderModel::Standard {
        return Ok((tex, settings));
    }
    let surface = describe_bgsm(&data, &bgsm_rel.to_ascii_lowercase().replace('\\', "/"));
    if surface.translucent && (data.Tree || data.header.two_sided) {
        settings.shader_model = ShaderModel::Vegetation;
    } else if data.SubsurfaceLighting == Some(true) && surface.class == MaterialClass::Skin {
        settings.shader_model = ShaderModel::BodySkin;
    }
    Ok((tex, settings))
}

struct MaterialEntry {
    bgsm_rel: String,
    resolved_path: PathBuf,
}

fn parse_materials(
    params: &JsonValue,
    source_extracted: &Path,
) -> Result<Vec<MaterialEntry>, PhaseError> {
    let Some(arr) = params.get("materials").and_then(JsonValue::as_array) else {
        return Ok(Vec::new());
    };
    arr.iter()
        .enumerate()
        .map(|(index, entry)| {
            let bgsm_rel = entry
                .get("bgsm_rel")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| {
                    PhaseError::BadParams(format!("materials[{index}].bgsm_rel missing"))
                })?
                .to_string();
            let resolved_raw = entry
                .get("resolved_path")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| {
                    PhaseError::BadParams(format!("materials[{index}].resolved_path missing"))
                })?;
            Ok(MaterialEntry {
                resolved_path: resolve_path(source_extracted, resolved_raw),
                bgsm_rel,
            })
        })
        .collect()
}

pub struct StarfieldMaterialsPhase;

impl Phase for StarfieldMaterialsPhase {
    fn name(&self) -> &'static str {
        "starfield_materials"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let entries = parse_materials(ctx.params, ctx.source_extracted_dir)?;

        let mut seen_crcs: HashSet<u32> = HashSet::new();
        let mut mats_written = 0u32;
        let mut bgsm_failed = 0u32;

        let reporter = ProgressReporter::new(
            "starfield_materials",
            entries.len() as u32,
            ctx.run.event_tx.clone(),
        );

        let jobs_core = crate::phase::nifs::outputs::job_core(ctx);
        let textures_dir = ctx.source_extracted_dir.join("Textures");
        let name_index = std::sync::OnceLock::new();
        let source_exists = |rel: &str| {
            let stated = textures_dir.join(rel);
            source_vfs::exists(&stated)
                || crate::phase::starfield_textures::relocate_by_name(name_index.get_or_init(|| crate::phase::starfield_textures::texture_name_index(&textures_dir)), &stated).is_some()
        };
        let jobs: Vec<MaterialJob<'_>> = entries.iter().map(|entry| MaterialJob { entry, source_exists: &source_exists }).collect();
        let runner = regen_core::Jobs {
            workers: ctx.run.config.conversion_workers,
            budget: &jobs_core.budget,
            sink: &jobs_core.sink,
            gpu: None,
            cancel: ctx.cancel,
        };
        let mapped = runner.run_with(&jobs, || reporter.inc(1));
        reporter.finish();
        ctx.check_cancel()?;

        for (job, mapped) in jobs.iter().zip(mapped) {
            let entry = job.entry;
            let by = regen_core::JobRef { kind: regen_core::JobKind::Material, key: regen_core::AssetJob::key(job) };
            let result = mapped
                .map_err(ConversionError::external)
                .and_then(|mapped| mapped)
                .and_then(|mapped| write_mat(&mapped, &entry.bgsm_rel, &jobs_core.sink, by, &mut seen_crcs));

            match result {
                Ok(_) => mats_written += 1,
                Err(error) => {
                    bgsm_failed += 1;
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: "starfield_materials",
                        level: LogLevel::Error,
                        message: format!("starfield_materials: {}: {error}", entry.bgsm_rel),
                    });
                }
            }
        }
        if let Err(error) = regen_core::sink::store_receipts(ctx.mod_path, &jobs_core.sink.receipts()) {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "starfield_materials",
                level: LogLevel::Error,
                message: format!("starfield_materials: receipt store: {error}"),
            });
        }

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "starfield_materials",
            level: LogLevel::Info,
            message: format!(
                "starfield_materials: mats_written={mats_written} bgsm_failed={bgsm_failed}"
            ),
        });

        Ok(PhaseReport {
            assets_written: mats_written,
            warnings: bgsm_failed,
            items_failed: bgsm_failed,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use materials_native::bgsm;

    fn write_fixture_bgsm(path: &Path, diffuse: &str, normal: &str) {
        let mut data = bgsm::BgsmData::default();
        data.header.signature = bgsm::BGSM_SIGNATURE;
        data.header.version = 20;
        data.DiffuseTexture = diffuse.to_string();
        data.NormalTexture = normal.to_string();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bgsm::write(&data)).unwrap();
    }

    #[test]
    fn foliage_cards_use_the_vegetation_model_and_sss_bodies_do_not() {
        let mut data = bgsm::BgsmData::default();
        data.header.signature = bgsm::BGSM_SIGNATURE;
        data.header.version = 2; // FO4 retail: SubsurfaceLighting is serialized below v8 only
        data.DiffuseTexture = "Landscape/Plants/Fern01_d.dds".into();
        data.Tree = true;
        let model = |data: &bgsm::BgsmData, rel: &str| map_material(&bgsm::write(data), rel).unwrap().1.shader_model;
        assert_eq!(model(&data, "Materials/Landscape/Plants/Fern01.BGSM"), ShaderModel::Vegetation);
        data.Tree = false;
        data.SubsurfaceLighting = Some(true);
        data.DiffuseTexture = "Actors/Dogmeat/DogmeatBody_d.dds".into();
        assert_eq!(model(&data, "Materials/Actors/Dogmeat/DogmeatBody.BGSM"), ShaderModel::Standard);
        data.DiffuseTexture = "Actors/Character/BaseHumanMale/BodyMale_d.dds".into();
        assert_eq!(model(&data, "Materials/Actors/Character/BaseHumanMale/BodyMale.BGSM"), ShaderModel::BodySkin, "SSS skin-class bodies take the skin model");
    }

    #[test]
    fn absent_source_maps_drop_their_mat_slots() {
        let mut data = bgsm::BgsmData::default();
        data.header.signature = bgsm::BGSM_SIGNATURE;
        data.header.version = 2;
        data.header.grayscale_to_palette_color = true;
        data.DiffuseTexture = "Props\\Grognak\\Jul_d.dds".into();
        data.NormalTexture = "Default_n.dds".into();
        data.GlowTexture = Some("Props\\Grognak\\Jul_g.dds".into());
        data.EmitEnabled = true;
        data.DisplacementTexture = Some("Props\\Grognak\\Jul_h.dds".into());
        data.GreyscaleTexture = "Props\\Grognak\\JulLGrad.dds".into();
        let bytes = bgsm::write(&data);
        let data = parse_fo4_material(&bytes).unwrap().0;
        let (full, _) = map_material(&bytes, "materials/props/jul.bgsm").unwrap();
        assert!(full.normal.is_some() && full.ao.is_some() && full.emissive.is_some() && full.height.is_some());
        assert!(full.color.ends_with("_p0_color.dds"), "{}", full.color);

        let mut kept = full.clone();
        drop_absent_maps(&mut kept, &data, &|_| true);
        assert_eq!(kept, full, "present maps keep every slot");

        let mut tex = full.clone();
        drop_absent_maps(&mut tex, &data, &|rel| rel == "Props/Grognak/Jul_d.dds");
        assert_eq!((tex.normal, tex.ao, tex.emissive, tex.height), (None, None, None, None));
        assert_eq!(tex.color, "Textures/Props/Grognak/Jul_color.dds", "missing palette -> plain _color");
        assert_eq!((tex.rough, tex.metal), (full.rough, full.metal), "always written by starfield_textures");

        let (mut tex, settings) = map_material(&bytes, "materials/props/jul.bgsm").unwrap();
        drop_absent_maps(&mut tex, &data, &|_| false);
        assert_eq!(tex, MatTextures::default(), "no _d: the set is skipped, so no slot names it");
        let text = write_starfield_mat("materials\\props\\jul.mat", &tex, &settings, &mut HashSet::new()).unwrap();
        assert!(!text.contains("MRTextureFile"), "the shader model's defaults apply");
    }

    #[test]
    fn same_stem_bgsm_and_bgem_get_distinct_mats_and_ids() {
        let (bgsm, bgem) = (
            mat_out_rel("Materials/SetDressing/Jukebox/Jukebox01.BGSM"),
            mat_out_rel("materials/setdressing/jukebox/jukebox01.bgem"),
        );
        assert_ne!(bgsm, bgem);
        assert_ne!(materials_native::cdb::bethesda_crc32(bgsm.as_bytes()), materials_native::cdb::bethesda_crc32(bgem.as_bytes()));
    }

    #[test]
    fn mat_out_rel_lowercases_swaps_extension_and_forces_backslash() {
        // Must stay byte-identical to `phase::starfield_meshes::mat_out_rel`.
        assert_eq!(
            mat_out_rel("Materials/Foo/Bar.BGSM"),
            "materials\\foo\\bar.mat"
        );
        assert_eq!(
            mat_out_rel("Materials\\Foo\\Bar.BGSM"),
            "materials\\foo\\bar.mat"
        );
        assert_eq!(
            mat_out_rel("Materials/Foo/Bar.other"),
            "materials\\foo\\bar.other"
        );
        assert_eq!(
            mat_out_rel("Materials/Foo/Bar.BGSM"),
            crate::phase::starfield_meshes::mat_out_rel("Materials/Foo/Bar.BGSM")
        );
    }

    fn convert_one_bgsm(
        bgsm_bytes: &[u8],
        bgsm_rel: &str,
        sink: &regen_core::Sink,
        seen_crcs: &mut HashSet<u32>,
    ) -> Result<PathBuf, ConversionError> {
        let kind = regen_core::JobKind::Material;
        let by = regen_core::JobRef { kind, key: regen_core::JobKey::new(kind, bgsm_rel.as_bytes(), &[]) };
        write_mat(&map_material(bgsm_bytes, bgsm_rel)?, bgsm_rel, sink, by, seen_crcs)?;
        Ok(sink.data_root().join(mat_out_rel(bgsm_rel).replace('\\', "/")))
    }

    #[test]
    fn convert_one_bgsm_writes_mat_and_guards_crc_collisions() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("Materials/Weapons/Foo.bgsm");
        write_fixture_bgsm(
            &src,
            "Textures\\Weapons\\Foo_d.dds",
            "Textures\\Weapons\\Foo_n.dds",
        );
        let bytes = source_vfs::read(&src).unwrap();

        let data_root = tmp.path().join("data");
        let sink = regen_core::Sink::loose(data_root.clone());
        let mut seen = HashSet::new();
        let dest =
            convert_one_bgsm(&bytes, "Materials/Weapons/Foo.BGSM", &sink, &mut seen).unwrap();

        assert_eq!(dest, data_root.join("materials/weapons/foo.mat"));
        assert!(dest.is_file());

        let text = source_vfs::read_to_string(&dest).unwrap();
        let doc: JsonValue = serde_json::from_str(&text).expect("output .mat must parse as JSON");
        let has_color_path = doc["Objects"]
            .as_array()
            .expect("Objects array")
            .iter()
            .flat_map(|obj| obj["Components"].as_array().cloned().unwrap_or_default())
            .any(|component| {
                component["Data"]
                    .get("FileName")
                    .and_then(JsonValue::as_str)
                    .map(|f| f.to_ascii_lowercase().contains("_color"))
                    .unwrap_or(false)
            });
        assert!(has_color_path, "expected a _color texture path in {text}");

        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("Materials/Weapons/Foo.bgsm");
        write_fixture_bgsm(&src, "Textures\\Weapons\\Foo_d.dds", "");
        let bytes = source_vfs::read(&src).unwrap();

        let data_root = tmp.path().join("data");
        let sink = regen_core::Sink::loose(data_root.clone());
        let mut seen = HashSet::new();

        convert_one_bgsm(&bytes, "Materials/Weapons/Foo.BGSM", &sink, &mut seen)
            .expect("first write succeeds");
        let error = convert_one_bgsm(&bytes, "Materials/Weapons/Foo.BGSM", &sink, &mut seen)
            .expect_err("same output path must trip the CRC collision guard");
        assert!(
            error.to_string().to_ascii_lowercase().contains("collision"),
            "expected a CRC collision error, got: {error}"
        );
    }

    #[test]
    fn phase_run_converts_one_material_and_reports_missing_file_by_path() {
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let mod_path = tmp.path().join("mod");
        write_fixture_bgsm(
            &source.join("Materials/Weapons/Foo.bgsm"),
            "Textures\\Weapons\\Foo_d.dds",
            "",
        );

        let owned = create_run(RunParams {
            source: Game::Fo4,
            target: Game::Starfield,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Fallout4_SF.esm".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let params = serde_json::json!({
            "materials": [
                { "bgsm_rel": "Materials/Weapons/Foo.BGSM", "resolved_path": "Materials/Weapons/Foo.bgsm" },
                { "bgsm_rel": "Materials/Missing/Bar.BGSM", "resolved_path": "Materials/Missing/Bar.bgsm" }
            ],
            "source_extracted": source.to_string_lossy(),
        });

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = AtomicBool::new(false);
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_path,
                source_extracted_dir: &source,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            StarfieldMaterialsPhase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 1, "mats_written");
        assert_eq!(report.warnings, 1, "bgsm_failed");
        assert!(mod_path.join("data/materials/weapons/foo.mat").is_file());

        let events = owned.with(|run| -> Result<Vec<PhaseEvent>, RunError> {
            Ok(run.event_rx.try_iter().collect())
        })
        .unwrap();
        assert!(
            events.iter().any(|event| matches!(
                event,
                PhaseEvent::Log { level: LogLevel::Error, message, .. }
                    if message.contains("Materials/Missing/Bar.BGSM")
            )),
            "missing BGSM must be reported by path in a Log event, not silently dropped"
        );

        drop(owned);
    }
}
