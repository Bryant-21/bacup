use conv_core::error::ConversionError;
use std::io::Write;
use std::path::{Path, PathBuf};

use bsarchive_native::{extract_one_impl, list_archive_files};
use havok_native::hkx::HkxFile;

use crate::phase::{LogLevel, PhaseCtx, PhaseError, PhaseEvent};

use super::MIN_HKX_LEN;

fn archive_order(path: &Path) -> (u32, String) {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let phase = name
        .strip_prefix("seventysix - ")
        .and_then(|rest| rest.split_once("update"))
        .and_then(|(number, _)| number.parse::<u32>().ok())
        .map_or(0, |number| number + 1);
    (phase, name)
}

fn restore(
    path: &Path,
    source_root: &Path,
    archive_dirs: &[PathBuf],
    mut check_cancel: impl FnMut() -> Result<(), ConversionError>,
) -> Result<(PathBuf, usize), ConversionError> {
    let source = source_root.canonicalize().map_err(ConversionError::external)?;
    let path = path.canonicalize().map_err(ConversionError::external)?;
    let relative = path
        .strip_prefix(&source)
        .map_err(|_| ConversionError::InvalidData("The damaged file is outside the selected FO76 extraction.".to_string()))?;
    let mut member = relative.to_string_lossy().replace('\\', "/").to_lowercase();
    if source
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("meshes"))
    {
        member = format!("meshes/{member}");
    }
    if !member.starts_with("meshes/") || !member.ends_with(".hkx") {
        return Err(ConversionError::InvalidData("The damaged file is not an extracted Havok mesh asset.".into()));
    }
    let mut archives = Vec::new();
    for dir in archive_dirs {
        for entry in std::fs::read_dir(dir).map_err(|e| ConversionError::context(format!("{}: {e}", dir.display()), e))? {
            let candidate = entry.map_err(ConversionError::external)?.path();
            let name = candidate
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase();
            if source_vfs::is_file(&candidate) && name.starts_with("seventysix - ") && name.ends_with(".ba2") {
                archives.push(candidate);
            }
        }
    }
    archives.sort_by_key(|path| archive_order(path));
    archives.dedup();
    for archive in archives.into_iter().rev() {
        check_cancel()?;
        let members = list_archive_files(&archive)
            .map_err(|e| ConversionError::context(format!("Cannot read {}: {e}", archive.display()), e))?;
        let Some(member) = members
            .iter()
            .find(|name| name.replace('\\', "/").eq_ignore_ascii_case(&member))
        else {
            continue;
        };
        // A broken newest entry must not silently fall back to an older game version.
        let bytes = extract_one_impl(&archive, member)
            .map_err(|e| ConversionError::context(format!("Cannot extract from {}: {e}", archive.display()), e))?;
        HkxFile::read(&bytes)
            .map_err(|e| ConversionError::context(format!("The copy in {} is also invalid: {e}", archive.display()), e))?;
        check_cancel()?;
        if std::fs::metadata(&path).map_err(ConversionError::external)?.len() >= MIN_HKX_LEN as u64 {
            return Err(ConversionError::InvalidData("The file changed during recovery; it was not overwritten.".into()));
        }
        let mut staged =
            tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(ConversionError::external)?;
        staged.write_all(&bytes).map_err(ConversionError::external)?;
        staged.persist(&path).map_err(ConversionError::external)?;
        return Ok((archive, bytes.len()));
    }
    Err(ConversionError::InvalidData("No installed FO76 archive contains this file. Verify the Fallout 76 installation.".into()))
}

pub fn build(
    ctx: &PhaseCtx<'_>,
    target: &Path,
) -> Result<super::assets::BehaviorGenerationReport, PhaseError> {
    let generate = || super::assets::build_profiled(ctx.mod_path, ctx.source_extracted_dir, target);
    let error = match generate() {
        Ok(report) => return Ok(report),
        Err(error) => error,
    };
    let ConversionError::ShortHavokInput { ref path } = error else {
        return Err(PhaseError::Internal(error.to_string()));
    };
    let size = std::fs::metadata(&path)
        .map(|m| format!("{} bytes", m.len()))
        .unwrap_or_else(|_| "unavailable".into());
    let log = |level, message| {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "postprocess_havok_assets",
            level,
            message,
        });
    };
    log(
        LogLevel::Warn,
        format!(
            "Damaged FO76 HKX: {} (size: {size}; minimum header: 64 bytes). Attempting archive recovery once. Original error: {error}",
            path.display()
        ),
    );
    let dirs: Vec<_> = ctx
        .params
        .get("source_archive_dirs")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .map(PathBuf::from)
        .collect();
    let recovery = restore(&path, ctx.source_extracted_dir, &dirs, || {
        ctx.check_cancel().map_err(ConversionError::external)
    });
    ctx.check_cancel()?;
    let (archive, bytes) = recovery.map_err(|reason| PhaseError::Internal(format!(
        "Damaged animation file\nFile: {}\nSize: {size}; a Havok header needs at least 64 bytes.\nAutomatic repair failed: {reason}\nRe-extract the affected FO76 file and overwrite the damaged copy, then run conversion again. If re-extraction fails, verify Fallout 76's installed files first.", path.display()
    )))?;
    log(
        LogLevel::Info,
        format!(
            "Recovered {} from {}: {size} -> {bytes} bytes; validated HKX. Retrying Havok postprocessing once.",
            path.display(),
            archive.display()
        ),
    );
    generate().map_err(|retry| PhaseError::Internal(format!(
        "Animation recovery could not complete conversion\nRepaired file: {}\nArchive: {}\nHavok postprocessing failed again after one retry: {retry}\nVerify Fallout 76's installed files and re-extract the affected source assets before running conversion again.", path.display(), archive.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phase::{run_phase, DispatchParams, PhaseReport};
    use crate::run::{create_run, RunConfig, RunParams};
    use crate::game::Game;
    use bsarchive_native::fo4::{Archive, ArchiveKey, ArchiveOptions, Chunk, File};
    use bsarchive_native::prelude::*;

    const CLIP: &str = "actors/_1stperson/animations/a.hkx";

    struct Fixture {
        _temp: tempfile::TempDir,
        source: PathBuf,
        target: PathBuf,
        output: PathBuf,
        archives: PathBuf,
        valid: Vec<u8>,
    }

    impl Fixture {
        fn new(clips: &[&str]) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let source = temp.path().join("source");
            let target = temp.path().join("target");
            let output = temp.path().join("output");
            let archives = temp.path().join("Data");
            std::fs::create_dir_all(&archives).unwrap();
            let valid = havok_native::test_support::fo76_character_tag0();
            let target_file = target.join("Meshes/actors/character/behaviors/weaponbehavior.hkx");
            std::fs::create_dir_all(target_file.parent().unwrap()).unwrap();
            std::fs::write(target_file, &valid).unwrap();
            for clip in clips {
                let path = source.join("Meshes").join(clip);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, []).unwrap();
            }
            let animations: std::collections::BTreeMap<_, _> =
                clips.iter().map(|clip| (*clip, *clip)).collect();
            let plan = serde_json::json!({
                "projects": {"actors/_1stperson": {
                    "source": "actors/_1stperson", "destination": "actors/_1stperson", "vanilla": true
                }},
                "routes": [{
                    "source": "actors/_1stperson/behaviors/furniture_audit.hkx",
                    "destination": "actors/_1stperson/behaviors/furniture_audit.hkx",
                    "project": "actors/_1stperson", "dependencies": {}, "animations": animations,
                    "draw_event": null
                }]
            });
            let plan_path = output.join(super::super::PLAN_PATH);
            std::fs::create_dir_all(plan_path.parent().unwrap()).unwrap();
            std::fs::write(plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();
            Self {
                _temp: temp,
                source,
                target,
                output,
                archives,
                valid,
            }
        }

        fn archive(&self, name: &str, clips: &[&str], bytes: &[u8]) -> PathBuf {
            let archive: Archive = clips
                .iter()
                .map(|clip| {
                    let member = format!("meshes/{}", clip.replace('/', "\\").to_uppercase());
                    let key: ArchiveKey = member.as_bytes().into();
                    let file: File = [Chunk::from_decompressed(bytes)].into_iter().collect();
                    (key, file)
                })
                .collect();
            let path = self.archives.join(name);
            archive
                .write(
                    &mut std::fs::File::create(&path).unwrap(),
                    &ArchiveOptions::builder().strings(true).build(),
                )
                .unwrap();
            path
        }

        fn run(&self) -> (Result<PhaseReport, PhaseError>, Vec<PhaseEvent>) {
            let owned = create_run(RunParams {
                source: Game::Fo76,
                target: Game::Fo4,
                source_handle_id: 9999,
                target_handle_id: 9998,
                master_handle_ids: vec![],
                config: RunConfig {
                    output_plugin_name: "Output.esp".into(),
                    ..Default::default()
                },
            })
            .unwrap();
            let result = run_phase(
                &owned,
                crate::phase::PhaseId::PostprocessHavokAssets,
                DispatchParams {
                    mod_path: self.output.clone(),
                    source_extracted_dir: self.source.clone(),
                    target_extracted_dir: Some(self.target.clone()),
                    target_data_dir: None,
                    params: serde_json::json!({"source_archive_dirs": [self.archives]}),
                },
            );
            let events = owned.events.try_iter().collect();
            drop(owned);
            (result, events)
        }
    }

    #[test]
    fn every_source_reader_reports_short_input_below_a_packfile_header() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("clip.hkx");
        for size in [0usize, 1, 4, 8, 63] {
            std::fs::write(&path, vec![0; size]).unwrap();
            let guarded = super::super::source_bytes(&path).unwrap_err();
            assert!(matches!(&guarded, ConversionError::ShortHavokInput { path: source } if source == &path));
            assert_eq!(guarded.to_string(), format!("{}: invalid input: Havok data must contain at least 64 bytes", path.display()));
            // `read()` reaches the packfile decoder, whose truncation error does not qualify for archive recovery, so it must
            // report the short-input error.
            let via_read = super::super::read(&path).unwrap_err();
            assert!(matches!(&via_read, ConversionError::ShortHavokInput { path: source } if source == &path));
        }
        std::fs::write(&path, vec![0; MIN_HKX_LEN]).unwrap();
        assert!(super::super::source_bytes(&path).is_ok());
    }

    #[test]
    fn phase_recovers_short_inputs_from_newest_archive_and_finishes() {
        let fixture = Fixture::new(&[CLIP]);
        fixture.archive("SeventySix - Animations.ba2", &[CLIP], b"bad");
        fixture.archive("SeventySix - 2UpdateMain.ba2", &[CLIP], b"bad");
        fixture.archive("SeventySix - 11UpdateMain.ba2", &[CLIP], &fixture.valid);
        let clip = fixture.source.join("Meshes").join(CLIP);
        for size in [0usize, 1, 4, 63] {
            std::fs::write(&clip, vec![0; size]).unwrap();
            let original = super::super::assets::build_profiled(
                &fixture.output,
                &fixture.source,
                &fixture.target,
            )
            .err()
            .unwrap();
            assert!(matches!(original, ConversionError::ShortHavokInput { .. }));
            let (report, events) = fixture.run();
            assert_eq!(report.unwrap().assets_written, 1);
            assert_eq!(source_vfs::read(&clip).unwrap(), fixture.valid);
            HkxFile::read(
                &source_vfs::read(fixture
                    .output
                    .join("data/Meshes/actors/B21_FO76/Source/fo4rig")
                    .join(CLIP))
                .unwrap(),
            )
            .unwrap();
            assert!(events.iter().any(|event| matches!(event, PhaseEvent::Log { level: LogLevel::Warn, message, .. }
                if message.contains(&format!("size: {size} bytes")) && message.contains("Attempting archive recovery once"))));
            assert!(events.iter().any(|event| matches!(event, PhaseEvent::Log { level: LogLevel::Info, message, .. }
                if message.contains("11UpdateMain.ba2") && message.contains("Retrying Havok postprocessing once"))));
        }
    }

    #[test]
    fn phase_retries_once_and_leaves_a_second_damaged_file_untouched() {
        let second = "actors/_1stperson/animations/z.hkx";
        let fixture = Fixture::new(&[CLIP, second]);
        fixture.archive(
            "SeventySix - 11UpdateMain.ba2",
            &[CLIP, second],
            &fixture.valid,
        );
        let (result, events) = fixture.run();
        let error = result.unwrap_err().to_string();
        assert!(error.contains("failed again after one retry"), "{error}");
        assert!(error.contains("z.hkx"), "{error}");
        assert_eq!(
            source_vfs::read(fixture.source.join("Meshes").join(CLIP)).unwrap(),
            fixture.valid
        );
        assert_eq!(
            std::fs::metadata(fixture.source.join("Meshes").join(second))
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, PhaseEvent::Log { message, .. }
            if message.contains("Attempting archive recovery once")))
                .count(),
            1
        );
    }

    #[test]
    fn broken_archive_and_cancellation_keep_source_untouched() {
        {
            let fixture = Fixture::new(&[CLIP]);
            fixture.archive("SeventySix - Animations.ba2", &[CLIP], &fixture.valid);
            fixture.archive("SeventySix - 11UpdateMain.ba2", &[CLIP], b"bad");
            let error = fixture.run().0.unwrap_err().to_string();
            assert!(error.contains("Damaged animation file"), "{error}");
            assert!(
                error.contains("11UpdateMain.ba2 is also invalid"),
                "{error}"
            );
            assert!(error.contains("Size: 0 bytes"), "{error}");
            assert_eq!(
                std::fs::metadata(fixture.source.join("Meshes").join(CLIP))
                    .unwrap()
                    .len(),
                0
            );
        }
        {
            let fixture = Fixture::new(&[CLIP]);
            fixture.archive("SeventySix - Animations.ba2", &[CLIP], &fixture.valid);
            let clip = fixture.source.join("Meshes").join(CLIP);
            let mut checks = 0;
            let error = restore(&clip, &fixture.source, &[fixture.archives.clone()], || {
                checks += 1;
                if checks == 2 {
                    Err("cancelled".into())
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
            assert_eq!((error).to_string(), "cancelled");
            assert_eq!(std::fs::metadata(clip).unwrap().len(), 0);
        }
    }

    #[test]
    fn missing_owner_and_outside_source_errors_never_modify_sources() {
        {
            let fixture = Fixture::new(&[CLIP]);
            fixture.archive(
                "SeventySix - Animations.ba2",
                &["unrelated.hkx"],
                &fixture.valid,
            );
            let error = fixture.run().0.unwrap_err().to_string();
            assert!(
                error.contains("No installed FO76 archive contains this file"),
                "{error}"
            );
            assert!(
                error.contains("Re-extract the affected FO76 file"),
                "{error}"
            );
        }
        {
            let temp = tempfile::tempdir().unwrap();
            let source = temp.path().join("source");
            std::fs::create_dir(&source).unwrap();
            let external = temp.path().join("outside.hkx");
            std::fs::write(&external, []).unwrap();
            let error = restore(&external, &source, &[], || Ok(())).unwrap_err();
            assert!(error.to_string().contains("outside the selected"));
            assert_eq!(std::fs::metadata(external).unwrap().len(), 0);
        }
    }
}
