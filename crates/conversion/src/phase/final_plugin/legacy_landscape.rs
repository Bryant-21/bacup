use conv_core::error::ConversionError;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use materials_native::texture_convert::{legacy_specular_exponent_to_fo4_smoothness, output_format_for_source};

use conv_core::converter_ids::ConverterKey;
use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions, MapperState};
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use crate::phase::{LogLevel, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::schema::AuthoringSchema;
use crate::session::{PluginSession, open_session};
use conv_legacy_model::sym::StringInterner;
use crate::game::Game;

struct LandscapeJob {
    land: Record,
    texture: Record,
    copies: Vec<LandCopy>,
}

/// A landscape set's own copy of a texture meshes share, with one channel set to a constant.
struct LandCopy {
    input: PathBuf,
    output: PathBuf,
    format: String,
    channel: usize,
    value: u8,
}

fn field<'a>(record: &'a Record, sig: &[u8; 4]) -> Option<&'a FieldValue> {
    record
        .fields
        .iter()
        .find(|field| &field.sig.0 == sig)
        .map(|field| &field.value)
}

fn texture_path(record: &Record, sig: &[u8; 4], interner: &StringInterner) -> Option<String> {
    match field(record, sig)? {
        FieldValue::String(sym) => Some(interner.resolve(*sym)?.to_owned()),
        _ => None,
    }
}

fn below_textures(path: &str) -> Result<String, ConversionError> {
    let path = crate::relocation::normalize_rel(path);
    let path = path.strip_prefix("textures/").unwrap_or(&path);
    if path.contains(':') || path.split('/').any(|part| part == "..") {
        return Err(ConversionError::InvalidData(format!("invalid landscape texture path {path}")));
    }
    Ok(path.to_owned())
}

/// Fusion Shaders marches a landscape diffuse's alpha as a height, and these games keep a mask there. Meshes cut out by the same
/// image, so the ground gets an opaque copy.
fn opaque_diffuse(texture: &mut Record, interner: &StringInterner, data_root: &Path) -> Result<Option<LandCopy>, ConversionError> {
    const BC1: [u32; 2] = [71, 72];
    let Some(diffuse) = texture_path(texture, b"TX00", interner) else {
        return Ok(None);
    };
    let diffuse = below_textures(&diffuse)?;
    let input = data_root.join("textures").join(&diffuse);
    let Some(stem) = diffuse.strip_suffix(".dds").filter(|_| source_vfs::is_file(&input)) else {
        return Ok(None);
    };
    let dxgi_format = directxtex_native::read_dds_probe(&input)
        .map_err(|e| ConversionError::context(format!("landscape diffuse {}: {e}", input.display()), e))?
        .dxgi_format;
    if BC1.contains(&dxgi_format) {
        return Ok(None);
    }
    let output = format!("{stem}_bacup_land.dds");
    for field in texture.fields.iter_mut().filter(|field| field.sig.0 == *b"TX00") {
        field.value = FieldValue::String(interner.intern(&output));
    }
    Ok(Some(LandCopy {
        input,
        output: data_root.join("textures").join(output),
        format: output_format_for_source(dxgi_format, "BC7_UNORM"),
        channel: 3,
        value: 255,
    }))
}

fn prepare_jobs(
    session: &mut PluginSession,
    mapper: &mut FormKeyMapper,
    schema: &AuthoringSchema,
    data_root: &Path,
) -> Result<(Vec<LandscapeJob>, Vec<String>), ConversionError> {
    let mut keys = session
        .form_keys_of_sig(SigCode(*b"LTEX"), mapper.interner).map_err(ConversionError::external)?;
    keys.sort_by_key(|key| key.local);
    let mut jobs = Vec::new();
    let mut dangling = Vec::new();
    for key in keys {
        let mut land = session
            .record_decoded(&key, schema, mapper.interner).map_err(ConversionError::external)?;
        let Some(FieldValue::FormKey(texture_key)) = field(&land, b"TNAM") else {
            continue;
        };
        if texture_key.plugin != mapper.output_plugin_sym() {
            continue;
        }
        let exponent = match field(&land, b"SNAM") {
            Some(FieldValue::Uint(n)) => u8::try_from(*n).ok(),
            Some(FieldValue::Int(n)) => u8::try_from(*n).ok(),
            Some(FieldValue::Bytes(data)) if data.len() == 1 => Some(data[0]),
            _ => None,
        }
        .ok_or_else(|| ConversionError::Missing(format!("LTEX {:06X}: missing source specular exponent", key.local)))?;
        let mut texture = session
            .record_decoded(texture_key, schema, mapper.interner).map_err(ConversionError::external)?;
        let Some(spec) = texture_path(&texture, b"TX07", mapper.interner) else {
            // A normal not named `_n` has no derived `_s`.
            let normal = texture_path(&texture, b"TX01", mapper.interner).unwrap_or_default();
            if normal.to_ascii_lowercase().rsplit_once('.').is_some_and(|(stem, _)| stem.ends_with("_n")) {
                return Err(ConversionError::InvalidData(format!(
                    "LTEX {:06X}: TXST has no converted smooth/spec map",
                    key.local
                )));
            }
            dangling.push(format!("LTEX {:06X} (no smooth/spec map beside normal {normal:?})", key.local));
            continue;
        };
        let spec = below_textures(&spec)?;
        let suffix = format!("_bacup_land{exponent}.dds");
        if spec.ends_with(&suffix) {
            let existing = data_root.join("textures").join(&spec);
            directxtex_native::read_dds_mips_rgba8(&existing)
                .map_err(|e| ConversionError::context(format!("landscape smooth/spec {}: {e}", existing.display()), e))?;
            continue;
        }
        let input = data_root.join("textures").join(&spec);
        // Vanilla ships landscape sets naming textures it never packed: with no converted diffuse either, there is nothing to convert. A missing
        // map beside a converted diffuse still fails.
        if !source_vfs::is_file(&input) {
            let diffuse = texture_path(&texture, b"TX00", mapper.interner).map(|p| crate::relocation::normalize_rel(&p));
            let diffuse = diffuse.as_deref().map(|p| p.strip_prefix("textures/").unwrap_or(p));
            if diffuse.is_none_or(|p| !source_vfs::is_file(&data_root.join("textures").join(p))) {
                dangling.push(format!("LTEX {:06X} ({spec})", key.local));
                continue;
            }
        }
        let stem = spec
            .strip_suffix(".dds")
            .ok_or_else(|| ConversionError::InvalidData(format!("invalid landscape specular path {spec}")))?;
        let output = format!("{stem}{suffix}");
        // One TXST per landscape LTEX, keyed by the LTEX's EditorID, else its source record; never by its id.
        let ltex_name = match land.eid.and_then(|eid| mapper.interner.resolve(eid)) {
            Some(editor_id) => editor_id.to_ascii_lowercase(),
            None => mapper.state().converter_ids.record_identity(&mapper.state().options.output_plugin_name, key.local),
        };
        let texture_key = mapper
            .allocate_keyed(
                FormKey {
                    plugin: mapper.interner.intern("__legacy_landscape_spec__"),
                    local: key.local,
                },
                &ConverterKey::new("TXST.landscape", ltex_name),
            )
            .map_err(ConversionError::InvalidData)?;
        texture.form_key = texture_key;
        texture.eid = None;
        texture
            .fields
            .retain(|field| !matches!(&field.sig.0, b"EDID" | b"TX07"));
        texture.fields.push(FieldEntry {
            sig: SubrecordSig(*b"TX07"),
            value: FieldValue::String(mapper.interner.intern(&output)),
        });
        for field in &mut land.fields {
            if field.sig.0 == *b"TNAM" {
                field.value = FieldValue::FormKey(texture_key);
            }
        }
        let mut copies = vec![LandCopy {
            input,
            output: data_root.join("textures").join(output),
            format: "BC5_UNORM".to_owned(),
            channel: 1,
            value: (legacy_specular_exponent_to_fo4_smoothness(f32::from(exponent)) * 255.0).round() as u8,
        }];
        copies.extend(opaque_diffuse(&mut texture, mapper.interner, data_root)?);
        jobs.push(LandscapeJob { land, texture, copies });
    }
    Ok((jobs, dangling))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phase::Phase;
    use crate::run::{RunConfig, RunError, RunParams, create_run};
    use esp_authoring_core::plugin_runtime::{
        plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_load_no_py,
        plugin_handle_new_no_py, plugin_handle_save_no_py,
    };
    use std::sync::{Arc, atomic::AtomicBool};

    fn run_final(handle: u64, root: &Path) -> Result<PhaseReport, RunError> {
        let owned = create_run(RunParams {
            source: Game::Fnv,
            target: Game::Fo4,
            source_handle_id: 0,
            target_handle_id: handle,
            master_handle_ids: vec![],
            config: RunConfig::default(),
        })?;
        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            assert!(run.mapper_state.is_none());
            let params = serde_json::json!({"regenerate_modt": false, "rebuild_cell_offsets": false,
                "convert_legacy_landscape_specular": true, "fail_on_duplicate_form_ids": true});
            let cancel = Arc::new(AtomicBool::new(false));
            let mut ctx = PhaseCtx {
                run,
                mod_path: root,
                source_extracted_dir: root,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            super::super::FinalizePluginRecordsPhase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        });
        drop(owned);
        report
    }

    #[test]
    fn legacy_landscape_specular_preserves_shared_mesh_and_distinct_land_exponents_after_save() {
        const OUTPUT: &str = "LandscapeShine.esp";
        let directory = tempfile::tempdir().unwrap();
        let data_root = directory.path().join("data");
        let texture_dir = data_root.join("textures/landscape");
        std::fs::create_dir_all(&texture_dir).unwrap();
        let generic = texture_dir.join("asphalt02_s.dds");
        let chain = [(4, 56_u8), (2, 72), (1, 88)]
            .into_iter()
            .map(|(size, red)| {
                (
                    size,
                    size,
                    [red, 255, 0, 255].repeat((size * size) as usize),
                )
            })
            .collect();
        let original = directxtex_native::encode_dds_from_owned_rgba8_chain(
            chain,
            "R8G8B8A8_UNORM",
            false,
            None,
        )
        .unwrap();
        std::fs::write(&generic, &original).unwrap();
        let diffuse = texture_dir.join("asphalt02.dds");
        let masked = [4_u32, 2, 1]
            .map(|size| (size, size, (0..size * size).flat_map(|i| [120, 90, 60, (i * 16) as u8]).collect()))
            .to_vec();
        let cutout = directxtex_native::encode_dds_from_owned_rgba8_chain(masked, "BC7_UNORM", false, None).unwrap();
        std::fs::write(&diffuse, &cutout).unwrap();
        let interner = StringInterner::new();
        let key = |local| FormKey {
            plugin: interner.intern(OUTPUT),
            local,
        };
        let mut texture = Record::new(SigCode(*b"TXST"), key(0x900));
        for (sig, path) in [
            (*b"TX00", "Landscape/Asphalt02.dds"),
            (*b"TX01", "Landscape/Asphalt02_n.dds"),
        ] {
            texture.fields.push(FieldEntry {
                sig: SubrecordSig(sig),
                value: FieldValue::String(interner.intern(path)),
            });
        }
        texture.fields.push(FieldEntry {
            sig: SubrecordSig(*b"TX07"),
            value: FieldValue::String(interner.intern("Landscape/Asphalt02_s.dds")),
        });
        let mut dangling = Record::new(SigCode(*b"TXST"), key(0x901));
        for (sig, path) in [(*b"TX00", "Landscape/Ghost02_d.dds"), (*b"TX07", "Landscape/Ghost02_s.dds")] {
            dangling.fields.push(FieldEntry { sig: SubrecordSig(sig), value: FieldValue::String(interner.intern(path)) });
        }
        let mut bump = Record::new(SigCode(*b"TXST"), key(0x902));
        for (sig, path) in [(*b"TX00", "Landscape/Snow01.dds"), (*b"TX01", "Landscape/Snow01_bump.dds")] {
            bump.fields.push(FieldEntry { sig: SubrecordSig(sig), value: FieldValue::String(interner.intern(path)) });
        }
        let mut records = vec![texture, dangling, bump];
        for (local, exponent, txst) in [(0xA00, 30_u64, 0x900), (0xA01, 60, 0x900), (0xA02, 45, 0x901), (0xA03, 100, 0x902)] {
            let mut land = Record::new(SigCode(*b"LTEX"), key(local));
            land.fields.extend([
                FieldEntry {
                    sig: SubrecordSig(*b"TNAM"),
                    value: FieldValue::FormKey(key(txst)),
                },
                FieldEntry {
                    sig: SubrecordSig(*b"SNAM"),
                    value: FieldValue::Uint(exponent),
                },
            ]);
            records.push(land);
        }
        let handle = plugin_handle_new_no_py(OUTPUT, Some("fo4"));
        plugin_handle_add_master_native(handle, "Fallout4.esm", None).unwrap();
        let schema = AuthoringSchema::for_game("fo4").unwrap();
        {
            let mut session = open_session(handle, None).unwrap();
            session.add_records(records, &schema, &interner).unwrap();
        }
        let path = directory.path().join(OUTPUT);
        plugin_handle_save_no_py(handle, path.to_str().unwrap()).unwrap();
        assert!(plugin_handle_close_native(handle));
        let handle =
            plugin_handle_load_no_py(path.to_str().unwrap(), Some("fo4"), None, None, false)
                .unwrap();
        {
            let mut session = open_session(handle, None).unwrap();
            let saved = session
                .record_decoded(&key(0x900), &schema, &interner)
                .unwrap();
            assert!(
                texture_path(&saved, b"TX07", &interner).is_some(),
                "decoded TXST: {saved:?}"
            );
        }
        let report = run_final(handle, directory.path()).unwrap();
        assert_eq!(
            (
                report.assets_written,
                report.records_changed,
                report.records_added
            ),
            (3, 2, 2)
        );
        let ground = directxtex_native::read_dds_mips_rgba8(&texture_dir.join("asphalt02_bacup_land.dds")).unwrap();
        assert_eq!(ground.mips.len(), 3);
        for pixel in ground.mips.iter().flat_map(|(_, _, mip)| mip.chunks_exact(4)) {
            assert!(pixel[3] >= 254, "a ground alpha that varies is read as a height: {pixel:?}");
            assert!(pixel.iter().zip([120_u8, 90, 60]).all(|(got, want)| got.abs_diff(want) <= 2), "{pixel:?}");
        }
        assert_eq!(source_vfs::read(&diffuse).unwrap(), cutout, "meshes keep the cut-out");
        for source_exponent in [30_u8, 60] {
            let output = texture_dir.join(format!("asphalt02_s_bacup_land{source_exponent}.dds"));
            let converted = directxtex_native::read_dds_mips_rgba8(&output).unwrap();
            assert_eq!(converted.mips.len(), 3);
            for ((_, _, mip), red) in converted.mips.iter().zip([56_i32, 72, 88]) {
                for pixel in mip.chunks_exact(4) {
                    assert!((i32::from(pixel[0]) - red).abs() <= 1);
                    let exponent = (10.0 * f32::from(pixel[1]) / 255.0 + 1.0).exp2();
                    assert!((exponent / f32::from(source_exponent) - 1.0).abs() < 0.03);
                }
            }
        }
        assert_eq!(source_vfs::read(&generic).unwrap(), original);
        plugin_handle_save_no_py(handle, path.to_str().unwrap()).unwrap();
        assert!(plugin_handle_close_native(handle));
        let handle =
            plugin_handle_load_no_py(path.to_str().unwrap(), Some("fo4"), None, None, true)
                .unwrap();
        {
            let mut session = open_session(handle, None).unwrap();
            let original = session
                .record_decoded(&key(0x900), &schema, &interner)
                .unwrap();
            assert_eq!(
                texture_path(&original, b"TX07", &interner).as_deref(),
                Some("Landscape/Asphalt02_s.dds")
            );
            assert_eq!(texture_path(&original, b"TX00", &interner).as_deref(), Some("Landscape/Asphalt02.dds"));
            for (local, suffix) in [(0xA00, "_bacup_land30.dds"), (0xA01, "_bacup_land60.dds")] {
                let land = session
                    .record_decoded(&key(local), &schema, &interner)
                    .unwrap();
                let Some(FieldValue::FormKey(key)) = field(&land, b"TNAM") else {
                    panic!("land texture reference")
                };
                let texture = session.record_decoded(key, &schema, &interner).unwrap();
                assert!(
                    texture_path(&texture, b"TX07", &interner)
                        .unwrap()
                        .ends_with(suffix)
                );
                assert_eq!(texture_path(&texture, b"TX00", &interner).as_deref(), Some("landscape/asphalt02_bacup_land.dds"));
            }
        }
        let repeated = run_final(handle, directory.path()).unwrap();
        assert_eq!(
            (
                repeated.assets_written,
                repeated.records_changed,
                repeated.records_added
            ),
            (0, 0, 0)
        );
        let variant = texture_dir.join("asphalt02_s_bacup_land30.dds");
        std::fs::remove_file(&variant).unwrap();
        let missing = run_final(handle, directory.path()).unwrap_err();
        assert!(missing.to_string().contains("asphalt02_s_bacup_land30.dds"));
        std::fs::write(&variant, b"invalid DDS").unwrap();
        let corrupt = run_final(handle, directory.path()).unwrap_err();
        assert!(corrupt.to_string().contains("asphalt02_s_bacup_land30.dds"));
        assert!(plugin_handle_close_native(handle));
    }
}

fn write_copy(copy: &LandCopy) -> Result<(), ConversionError> {
    let mut image = directxtex_native::read_dds_mips_rgba8(&copy.input)
        .map_err(|e| ConversionError::context(format!("landscape texture {}: {e}", copy.input.display()), e))?;
    for (_, _, pixels) in &mut image.mips {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[copy.channel] = copy.value;
        }
    }
    let bytes = directxtex_native::encode_dds_from_owned_rgba8_chain(image.mips, &copy.format, false, None)?;
    std::fs::write(&copy.output, bytes).map_err(|e| ConversionError::context(format!("write {}: {e}", copy.output.display()), e))
}

pub(super) fn convert(ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
    if ctx.run.target != Game::Fo4
        || !matches!(ctx.run.source, Game::Fnv | Game::Fo3 | Game::SkyrimSe)
    {
        return Ok(PhaseReport::default());
    }
    let resolved;
    let (jobs, dangling) = {
        let mut session = open_session(ctx.run.target_handle_id, None)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        if session
            .form_keys_of_sig(SigCode(*b"LTEX"), &ctx.run.interner)
            .map_err(|e| PhaseError::Internal(e.to_string()))?
            .is_empty()
        {
            return Ok(PhaseReport::default());
        }
        let output_plugin = session.target_slot().parsed.plugin_name.to_string();
        let mut state = MapperState::new(std::iter::empty(), MapperOptions { output_plugin_name: output_plugin.clone(), ..Default::default() });
        // The window continues below the run's keys: it takes the run's ids over and hands its own back.
        if let Some(run_ids) = ctx.run.converter_ids_mut() {
            state.next_object_id = run_ids.cursor_start(&output_plugin);
            state.converter_ids = run_ids.clone();
        }
        let mut mapper = FormKeyMapper::from_state(&mut state, &ctx.run.interner);
        mapper.reserve_object_ids(
            session
                .own_record_signatures_in_handle(ctx.run.target_handle_id)
                .map_err(|e| PhaseError::Internal(e.to_string()))?
                .into_keys(),
        );
        let prepared = prepare_jobs(
            &mut session,
            &mut mapper,
            &ctx.run.schema_target,
            &ctx.mod_path.join("data"),
        )
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
        resolved = state.converter_ids.resolved().to_vec();
        prepared
    };
    if let Some(run_ids) = ctx.run.converter_ids_mut() {
        run_ids.absorb(resolved).map_err(PhaseError::Internal)?;
    }
    if !dangling.is_empty() {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "finalize_plugin_records",
            level: LogLevel::Warn,
            message: format!(
                "finalize_plugin_records: {} landscape texture set(s) name source textures the game never shipped; smooth/spec left as is: {}",
                dangling.len(),
                dangling.join(", ")
            ),
        });
    }
    let mut written = HashSet::new();
    for copy in jobs.iter().flat_map(|job| &job.copies) {
        ctx.check_cancel()?;
        if written.insert(copy.output.clone()) {
            write_copy(copy).map_err(|error| PhaseError::Internal(error.to_string()))?;
        }
    }
    let mut session = open_session(ctx.run.target_handle_id, None)
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
    let changed = jobs.len() as u32;
    for job in jobs {
        session
            .add_records(vec![job.texture], &ctx.run.schema_target, &ctx.run.interner)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        session
            .replace_record_contents(job.land, &ctx.run.schema_target, &ctx.run.interner)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
    }
    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
        phase: "finalize_plugin_records",
        level: LogLevel::Info,
        message: format!(
            "finalize_plugin_records: {} landscape texture copies: smooth/spec maps with the source highlight exponent, opaque diffuses",
            written.len()
        ),
    });
    Ok(PhaseReport {
        assets_written: written.len() as u32,
        records_added: changed,
        records_changed: changed,
        ..Default::default()
    })
}
