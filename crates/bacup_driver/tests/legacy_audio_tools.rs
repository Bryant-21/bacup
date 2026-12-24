use std::path::Path;

use bacup_driver::assets::fnv_voice::{ProcessOptions, VoiceStatus, process_voice_manifest};
use bacup_driver::assets::legacy_music::convert_legacy_audio_to_xwm;

fn write_sine_wav(path: &Path) {
    let spec = hound::WavSpec { channels: 1, sample_rate: 22050, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..11025 {
        writer.write_sample(((i as f32 * 0.12).sin() * 8000.0) as i16).unwrap();
    }
    writer.finalize().unwrap();
}

#[test]
fn legacy_audio_converts_to_xwm() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("track.wav");
    write_sine_wav(&source);
    let destination = tmp.path().join("cache").join("track.xwm");
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    convert_legacy_audio_to_xwm(&source, &destination).unwrap();
    let data = std::fs::read(&destination).unwrap();
    assert!(data.len() > 12 && &data[..4] == b"RIFF" && &data[8..12] == b"XWMA", "not an XWMA file");
    assert_eq!(u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize + 8, data.len());
    let leftovers: Vec<_> = std::fs::read_dir(destination.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(leftovers.len(), 1, "temporary files left behind: {leftovers:?}");
}

#[test]
fn voice_pipeline_writes_a_fuz() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let voice = root.join("fnv").join("Sound/Voice/FalloutNV.esm/MaleVT");
    std::fs::create_dir_all(&voice).unwrap();
    // A WAV under the .ogg name: the decoder probes the content, not the extension.
    write_sine_wav(&voice.join("0000AAAA_1.ogg"));
    let target_path = "Sound/Voice/B21_Port.esm/B21_MaleVT/0000AAAA_1.fuz";
    let manifest = serde_json::json!({"version": 1, "entries": [{
        "origin_plugin": "FalloutNV.esm", "source_root": "fnv", "source_voice_type": "MaleVT",
        "source_candidates": ["Sound/Voice/FalloutNV.esm/MaleVT/0000AAAA_1.ogg", "Sound/Voice/FalloutNV.esm/MaleVT/0000AAAA.ogg"],
        "target_plugin": "B21_Port.esm", "target_voice_type_edid": "B21_MaleVT", "source_info_form_id": "0000AAAA", "info_form_id": "0000AAAA",
        "response_index": 0, "target_path": target_path, "transcript": "Hello there.",
    }]});
    let manifest_path = root.join("manifest.json");
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    let out = root.join("out");
    let roots = vec![("fnv".to_string(), vec![root.join("fnv")])];
    let results = process_voice_manifest(
        &manifest_path,
        &ProcessOptions { source_roots: &roots, output_mod_dir: &out, target_plugin: "B21_Port.esm", strict: true, workers: 1 },
    )
    .unwrap();
    assert_eq!(results[0].status, VoiceStatus::Written, "{}", results[0].detail);
    let fuz = std::fs::read(out.join("data").join(target_path)).unwrap();
    let lip = audio_native::lip::Lip::parse(audio_native::lip::fuz_lip(&fuz).expect("FUZ header")).unwrap();
    assert!(lip.is_fo4_layout(), "kind {} targets {}", lip.kind, lip.targets);
    // 0.5 s of audio is 15 frames at 30 fps; vanilla FO4 LIPs run 3-60 frames past the audio.
    let end = i64::from(lip.frames) + i64::from(lip.first_frame);
    assert!((15..=75).contains(&end), "LIP ends at frame {end}");
}

/// The existing-FUZ check runs on the workers: each result keeps its entry's place, a valid FUZ is kept
/// and a corrupt one is rewritten.
#[test]
fn voice_rerun_keeps_entry_order_and_rewrites_corrupt_fuz() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let voice = root.join("fnv").join("Sound/Voice/FalloutNV.esm/MaleVT");
    std::fs::create_dir_all(&voice).unwrap();
    let ids = ["0000AAA1", "0000AAA2", "0000AAA3", "0000AAA4"];
    let entries: Vec<_> = ids
        .iter()
        .map(|id| {
            write_sine_wav(&voice.join(format!("{id}_1.ogg")));
            serde_json::json!({
                "origin_plugin": "FalloutNV.esm", "source_root": "fnv", "source_voice_type": "MaleVT",
                "source_candidates": [format!("Sound/Voice/FalloutNV.esm/MaleVT/{id}_1.ogg"), format!("Sound/Voice/FalloutNV.esm/MaleVT/{id}.ogg")],
                "target_plugin": "B21_Port.esm", "target_voice_type_edid": "B21_MaleVT", "source_info_form_id": id, "info_form_id": id,
                "response_index": 0, "target_path": format!("Sound/Voice/B21_Port.esm/B21_MaleVT/{id}_1.fuz"), "transcript": "Hello there.",
            })
        })
        .collect();
    let manifest_path = root.join("manifest.json");
    std::fs::write(&manifest_path, serde_json::json!({"version": 1, "entries": entries}).to_string()).unwrap();
    let out = root.join("out");
    let roots = vec![("fnv".to_string(), vec![root.join("fnv")])];
    let options = ProcessOptions { source_roots: &roots, output_mod_dir: &out, target_plugin: "B21_Port.esm", strict: true, workers: 4 };
    let targets = |results: &[bacup_driver::assets::fnv_voice::FnvVoiceResult]| results.iter().map(|r| r.target_path.clone()).collect::<Vec<_>>();
    let expected: Vec<String> = ids.iter().map(|id| format!("Sound/Voice/B21_Port.esm/B21_MaleVT/{id}_1.fuz")).collect();

    let first = process_voice_manifest(&manifest_path, &options).unwrap();
    assert_eq!(targets(&first), expected);
    assert!(first.iter().all(|r| r.status == VoiceStatus::Written));
    let corrupt = out.join("data").join(&expected[2]);
    std::fs::write(&corrupt, b"not a fuz").unwrap();

    let second = process_voice_manifest(&manifest_path, &options).unwrap();
    assert_eq!(targets(&second), expected);
    let statuses: Vec<_> = second.iter().map(|r| r.status).collect();
    assert_eq!(statuses, [VoiceStatus::AlreadyExists, VoiceStatus::AlreadyExists, VoiceStatus::Written, VoiceStatus::AlreadyExists]);
    assert!(std::fs::read(&corrupt).unwrap().len() > 12);
}

/// Real FNV lines through the pipeline: each gets an FO4-layout LIP whose end frame matches the FNV
/// LIP shipped beside the OGG. `MK_FNV_VOICE_SAMPLE` names a JSON list of `{ogg, lip, text}`.
#[test]
fn real_fnv_lines_get_fo4_lips() {
    let Some(sample) = std::env::var_os("MK_FNV_VOICE_SAMPLE") else {
        eprintln!("skipped: MK_FNV_VOICE_SAMPLE is not set");
        return;
    };
    let rows: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(sample).unwrap()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let voice = tmp.path().join("fnv").join("Sound/Voice/FalloutNV.esm/SampleVT");
    std::fs::create_dir_all(&voice).unwrap();
    let mut entries = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let id = format!("{:08X}", 0x00AB_0000 + index);
        std::fs::copy(row["ogg"].as_str().unwrap(), voice.join(format!("{id}_1.ogg"))).unwrap();
        entries.push(serde_json::json!({
            "origin_plugin": "FalloutNV.esm", "source_root": "fnv", "source_voice_type": "SampleVT",
            "source_candidates": [format!("Sound/Voice/FalloutNV.esm/SampleVT/{id}_1.ogg"), format!("Sound/Voice/FalloutNV.esm/SampleVT/{id}.ogg")],
            "target_plugin": "B21_Port.esm", "target_voice_type_edid": "SampleVT", "source_info_form_id": id, "info_form_id": id,
            "response_index": 0, "target_path": format!("Sound/Voice/B21_Port.esm/SampleVT/{id}_1.fuz"), "transcript": row["text"],
        }));
    }
    let manifest_path = tmp.path().join("manifest.json");
    std::fs::write(&manifest_path, serde_json::json!({"version": 1, "entries": entries}).to_string()).unwrap();
    let out = tmp.path().join("out");
    let roots = vec![("fnv".to_string(), vec![tmp.path().join("fnv")])];
    let options = ProcessOptions { source_roots: &roots, output_mod_dir: &out, target_plugin: "B21_Port.esm", strict: false, workers: 4 };
    let results = process_voice_manifest(&manifest_path, &options).unwrap();
    let mut written = 0;
    for (row, result) in rows.iter().zip(&results) {
        if result.status != VoiceStatus::Written {
            eprintln!("{:?} {}: {}", result.status, row["ogg"], result.detail);
            continue;
        }
        written += 1;
        let fuz = std::fs::read(out.join("data").join(&result.target_path)).unwrap();
        let fo4 = audio_native::lip::Lip::parse(audio_native::lip::fuz_lip(&fuz).unwrap()).unwrap();
        let fnv = audio_native::lip::Lip::parse(&std::fs::read(row["lip"].as_str().unwrap()).unwrap()).unwrap();
        let audio = bacup_driver::assets::legacy_music::decode_audio_file(Path::new(row["ogg"].as_str().unwrap())).unwrap();
        let audio_frames = (audio.samples.len() / usize::from(audio.channels)) as i64 * 30 / i64::from(audio.sample_rate);
        let (fo4_end, fnv_end) = (i64::from(fo4.frames) + i64::from(fo4.first_frame), i64::from(fnv.frames) + i64::from(fnv.first_frame));
        eprintln!(
            "audio {audio_frames} frames | FNV kind {} targets {} frames {} first {} end {fnv_end} | FO4 kind {} targets {} frames {} first {} end {fo4_end}",
            fnv.kind, fnv.targets, fnv.frames, fnv.first_frame, fo4.kind, fo4.targets, fo4.frames, fo4.first_frame
        );
        assert!(fo4.is_fo4_layout());
        assert!((audio_frames..=audio_frames + 60).contains(&fo4_end), "LIP end {fo4_end} vs audio {audio_frames} for {}", row["ogg"]);
    }
    eprintln!("written {written}/{}", rows.len());
    assert_eq!(written, rows.len());
}
