use super::*;
use audio_native::lip::{fuz_audio, fuz_lip};
use audio_native::xwma::Pcm;

fn touch(root: &Path, rel: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"").unwrap();
}

#[test]
fn lines_follow_each_voice_folder_and_the_dlc_origin_plugin() {
    let root = tempfile::tempdir().unwrap();
    touch(root.path(), "sound/voice/starfield.esm/genericmale10/00be6d0d.wem");
    touch(root.path(), "sound/voice/starfield.esm/genericfemale10/00be6d0d.wem");
    touch(root.path(), "sound/voice/starfield.esm/_npc_nolines/00be6d0d.wem");
    touch(root.path(), "sound/voice/starfield.esm/genericmale10/00be6d0d.ffxanim");
    touch(root.path(), "sound/voice/sfbgs004.esm/npcmsamcoe/0060f139.wem");
    let plugins = vec!["starfield.esm".to_string(), "sfbgs004.esm".to_string()];
    let index = VoiceIndex::build(root.path(), &plugins);
    assert_eq!(index.folders.len(), 4);
    let infos = vec![
        InfoVoice { plugins: SmallVec::from_slice(&[0]), target_info: 0x0100_0812, wems: vec![0xBE6D0D, 0, 0x123456] },
        InfoVoice { plugins: SmallVec::from_slice(&[1, 0]), target_info: 0x2A_0001, wems: vec![0x60_F139] },
    ];
    let targets = |folder: &str| match folder {
        "genericmale10" => Some(("GenericMale10".to_string(), false)),
        "genericfemale10" => Some(("GenericFemale10".to_string(), true)),
        "npcmsamcoe" => Some(("NPCMSamCoe".to_string(), false)),
        _ => None,
    };
    let (lines, stats) = plan_lines(&infos, &plugins, &index, "Starfield.esm", &targets);
    assert_eq!(stats, PlanStats { responses: 3, no_audio: 1, unmapped_folder_lines: 1, other_recordings: 0 });
    let got: Vec<(String, String, bool)> = lines
        .iter()
        .map(|l| (l.source_rel.to_string_lossy().replace('\\', "/"), l.target_rel_stem.to_string_lossy().replace('\\', "/"), l.female))
        .collect();
    assert_eq!(
        got,
        vec![
            ("sound/voice/sfbgs004.esm/npcmsamcoe/0060f139.wem".into(), "Sound/Voice/Starfield.esm/NPCMSamCoe/002A0001_1".into(), false),
            ("sound/voice/starfield.esm/genericfemale10/00be6d0d.wem".into(), "Sound/Voice/Starfield.esm/GenericFemale10/00000812_1".into(), true),
            ("sound/voice/starfield.esm/genericmale10/00be6d0d.wem".into(), "Sound/Voice/Starfield.esm/GenericMale10/00000812_1".into(), false),
        ]
    );
}

#[test]
fn voice_folders_sharing_an_output_voice_type_keep_one_recording_a_line() {
    let root = tempfile::tempdir().unwrap();
    for rel in ["genericfemale02/00be6d0d.wem", "genericfemale01/00be6d0d.wem", "genericfemale02/00be6d0e.wem", "npcfsarahmorgan/00be6d0d.wem"] {
        touch(root.path(), &format!("sound/voice/starfield.esm/{rel}"));
    }
    let plugins = vec!["starfield.esm".to_string()];
    let index = VoiceIndex::build(root.path(), &plugins);
    let infos = vec![InfoVoice { plugins: SmallVec::from_slice(&[0]), target_info: 0x812, wems: vec![0xBE6D0D, 0xBE6D0E] }];
    let targets = |folder: &str| Some((if folder.starts_with("generic") { "FemaleEvenToned" } else { "NPCFSarahMorgan" }.to_string(), true));
    let (lines, stats) = plan_lines(&infos, &plugins, &index, "Starfield.esm", &targets);
    assert_eq!(stats.other_recordings, 1);
    let got: Vec<(String, String)> =
        lines.iter().map(|l| (l.source_rel.to_string_lossy().replace('\\', "/"), l.target_rel_stem.to_string_lossy().replace('\\', "/"))).collect();
    assert_eq!(
        got,
        vec![
            ("sound/voice/starfield.esm/genericfemale01/00be6d0d.wem".into(), "Sound/Voice/Starfield.esm/FemaleEvenToned/00000812_1".into()),
            ("sound/voice/starfield.esm/genericfemale02/00be6d0e.wem".into(), "Sound/Voice/Starfield.esm/FemaleEvenToned/00000812_2".into()),
            ("sound/voice/starfield.esm/npcfsarahmorgan/00be6d0d.wem".into(), "Sound/Voice/Starfield.esm/NPCFSarahMorgan/00000812_1".into()),
        ]
    );
}

fn pcm_wem() -> Vec<u8> {
    let samples: Vec<i16> = (0..44_100).map(|i| ((i as f32 * 0.05).sin() * 8000.0) as i16).collect();
    crate::phase::starfield_sounds::pcm_wav_bytes(&Pcm { sample_rate: 44_100, channels: 1, samples })
}

/// A line whose anim is missing or does not convert is written as `.xwm`.
#[test]
fn a_line_packs_the_lip_of_its_own_anim() {
    use crate::phase::starfield_lipsync::tests::{actor, anim};
    let lips = LipConverter::from_actors(&actor(1, &["jawOpen"]), &actor(2, &["jawOpen"])).unwrap();
    let source = tempfile::tempdir().unwrap();
    let folder = source.path().join("sound/voice/starfield.esm/npcftest");
    std::fs::create_dir_all(&folder).unwrap();
    let good = anim(1, &[(0.0, 256, 0)]);
    for (stem, anim) in [("00e4a087", Some(&good[..])), ("00e4a088", Some(&b"junk"[..])), ("00e4a089", None)] {
        std::fs::write(folder.join(stem).with_extension("wem"), pcm_wem()).unwrap();
        if let Some(anim) = anim {
            std::fs::write(folder.join(stem).with_extension("ffxanim"), anim).unwrap();
        }
    }
    let lines: Vec<VoiceLine> = ["00e4a087", "00e4a088", "00e4a089"]
        .iter()
        .enumerate()
        .map(|(n, hex)| VoiceLine {
            source_rel: format!("sound/voice/starfield.esm/npcftest/{hex}.wem").into(),
            target_rel_stem: format!("Sound/Voice/Starfield.esm/NPCFTest/0012ABCD_{}", n + 1).into(),
            female: true,
        })
        .collect();
    let data = tempfile::tempdir().unwrap();
    let out = data.path().join("Sound/Voice/Starfield.esm/NPCFTest");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("0012ABCD_1.lip"), b"STALE").unwrap();
    let stats = write_lines(source.path(), data.path(), &lines, None, Some(&lips), &AtomicBool::new(false), &voice_seconds());
    assert_eq!((stats.fuz, stats.xwm, stats.lips, stats.no_anim, stats.lip_failed.len(), stats.failed.len()), (1, 2, 1, 1, 1, 0), "{:?}", stats.failed);
    let mut written: Vec<String> = std::fs::read_dir(&out).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    written.sort();
    assert_eq!(written, ["0012ABCD_1.fuz", "0012ABCD_2.xwm", "0012ABCD_3.xwm"]);
    let fuz = source_vfs::read(out.join("0012ABCD_1.fuz")).unwrap();
    assert_eq!(fuz_lip(&fuz), Some(&lips.convert(&good, true).unwrap().to_bytes()[..]));
    assert_eq!(fuz_audio(&fuz), Some(&source_vfs::read(out.join("0012ABCD_2.xwm")).unwrap()[..]));
}

#[test]
fn a_32_khz_line_is_the_xwm_of_its_own_encode() {
    let pcm = Pcm { sample_rate: 32_000, channels: 1, samples: (0..48_000).map(|i| ((i as f32 * 0.05).sin() * 8000.0) as i16).collect() };
    let source = tempfile::tempdir().unwrap();
    let rel = Path::new("sound/voice/starfield.esm/genericmale10/00be6d0d.wem");
    std::fs::create_dir_all(source.path().join(rel).parent().unwrap()).unwrap();
    std::fs::write(source.path().join(rel), crate::phase::starfield_sounds::pcm_wav_bytes(&pcm)).unwrap();
    let data = tempfile::tempdir().unwrap();
    let stem = Path::new("Sound/Voice/Starfield.esm/GenericMale10/00000812_1");
    let lines = [VoiceLine { source_rel: rel.into(), target_rel_stem: stem.into(), female: false }];
    let stats = write_lines(source.path(), data.path(), &lines, None, None, &AtomicBool::new(false), &voice_seconds());
    assert!(stats.failed.is_empty(), "{:?}", stats.failed);
    assert_eq!(source_vfs::read(data.path().join(stem).with_extension("xwm")).unwrap(), audio_native::xwma::encode(&pcm, None).unwrap());
}

#[test]
fn a_later_lip_pass_is_packed_into_fuz() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("Sound/Voice/Starfield.esm/GenericMale10");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("00000812_1.xwm"), b"XWMA").unwrap();
    std::fs::write(dir.join("00000812_1.lip"), b"LIP").unwrap();
    std::fs::write(dir.join("00000813_1.xwm"), b"ALONE").unwrap();
    assert_eq!(pack_voice_fuz(data.path()), Ok(1));
    assert_eq!(source_vfs::read(dir.join("00000812_1.fuz")).unwrap(), build_fuz(b"LIP", b"XWMA"));
    assert!(!dir.join("00000812_1.xwm").exists() && !dir.join("00000812_1.lip").exists());
    assert!(dir.join("00000813_1.xwm").exists());
}

/// What the phase writes for `lines`, each worked out on its own, without the batch's shared taps.
fn reference_outputs(extracted: &Path, lines: &[VoiceLine], codebooks: &CodebookTable) -> std::collections::BTreeMap<String, Vec<u8>> {
    let converter = LipConverter::load(extracted).unwrap();
    lines
        .par_iter()
        .filter_map(|line| {
            let wem = source_vfs::read(extracted.join(&line.source_rel)).ok()?;
            let xwm = audio_native::xwma::encode(&wem_to_pcm(&wem, Some(codebooks)).ok()?, None).ok()?;
            let stem = line.target_rel_stem.to_string_lossy().replace('\\', "/");
            let lip = source_vfs::read(extracted.join(line.source_rel.with_extension("ffxanim"))).ok().and_then(|anim| converter.convert(&anim, line.female).ok());
            Some(match lip {
                Some(lip) => (format!("{stem}.fuz"), build_fuz(&lip.to_bytes(), &xwm)),
                None => (format!("{stem}.xwm"), xwm),
            })
        })
        .collect()
}

/// Real data (`MK_SF_DATA`, `MK_SF_EXTRACTED`): the phase's line pass over `MK_SF_VOICE_SAMPLE` (default 2000) voice files on
/// `MK_SF_VOICE_THREADS` (default 8) threads, written under `MK_SF_VOICE_OUT`. Prints each step's seconds and the SHA-256 of the
/// output, which must match [`reference_outputs`] and `MK_SF_VOICE_SHA256` when set.
#[test]
#[ignore = "reads Starfield.exe and extracted voice"]
fn real_voice_timing() {
    use sha2::Digest;
    let data = PathBuf::from(std::env::var("MK_SF_DATA").expect("MK_SF_DATA"));
    let extracted = PathBuf::from(std::env::var("MK_SF_EXTRACTED").expect("MK_SF_EXTRACTED"));
    let number = |name: &str, default: usize| std::env::var(name).ok().and_then(|n| n.parse().ok()).unwrap_or(default);
    let (sample, threads) = (number("MK_SF_VOICE_SAMPLE", 2000), number("MK_SF_VOICE_THREADS", 8));
    let pool = |work: &mut (dyn FnMut() + Send)| crate::worker_pool::install(Some(threads), work).unwrap();

    let plugins = vec!["starfield.esm".to_string()];
    let mut index = VoiceIndex::default();
    pool(&mut || index = VoiceIndex::build(&extracted, &plugins));
    let mut all: Vec<VoiceLine> = index
        .by_wem
        .iter()
        .flat_map(|(&(_, wem), folders)| folders.iter().map(move |&folder| (wem, folder)))
        .map(|(wem, folder)| {
            let name = &index.folders[folder as usize].1;
            VoiceLine {
                source_rel: Path::new("sound").join("voice").join(&plugins[0]).join(name).join(format!("{}.wem", wem_stem(wem))),
                target_rel_stem: Path::new("Sound").join("Voice").join("Starfield.esm").join(name).join(format!("{wem:08X}_1")),
                female: name.contains("female"),
            }
        })
        .collect();
    all.sort();
    let lines: Vec<VoiceLine> = all.iter().step_by((all.len() / sample).max(1)).cloned().collect();
    let codebooks = codebooks_in(&data.parent().unwrap().join("Starfield.exe")).unwrap();
    let out = tempfile::tempdir_in(std::env::var_os("MK_SF_VOICE_OUT").map_or_else(std::env::temp_dir, PathBuf::from)).unwrap();

    let seconds = voice_seconds();
    let lips = LipConverter::load(&extracted).unwrap();
    let started = std::time::Instant::now();
    let mut failed = 0;
    pool(&mut || {
        let written = write_lines(&extracted, out.path(), &lines, Some(&codebooks), Some(&lips), &AtomicBool::new(false), &seconds);
        failed = written.lip_failed.len() + written.failed.len();
    });
    let wall = started.elapsed().as_secs_f64();
    println!("{} of {} lines on {threads} threads: {wall:.2} s wall, {failed} failed", lines.len(), all.len());
    let worker_total: f64 = seconds.seconds().map(|(_, spent)| spent).sum();
    for (step, spent) in seconds.seconds() {
        println!("  {step:<12} {spent:>9.2} worker s  {:>5.1}%  {:>7.3} ms/line", 100.0 * spent / worker_total, 1000.0 * spent / lines.len() as f64);
    }
    println!("  {:<12} {worker_total:>9.2} worker s", "all steps");

    let written: std::collections::BTreeMap<String, Vec<u8>> = walkdir::WalkDir::new(out.path())
        .into_iter()
        .flatten()
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| (entry.path().strip_prefix(out.path()).unwrap().to_string_lossy().replace('\\', "/"), source_vfs::read(entry.path()).unwrap()))
        .collect();
    let mut hash = sha2::Sha256::new();
    for (path, bytes) in &written {
        hash.update(path.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    let sha256: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    println!("{} files, {} bytes, sha256 {sha256}", written.len(), written.values().map(Vec::len).sum::<usize>());
    if let Ok(expected) = std::env::var("MK_SF_VOICE_SHA256") {
        assert_eq!(sha256, expected);
    }
    let mut reference = Default::default();
    pool(&mut || reference = reference_outputs(&extracted, &lines, &codebooks));
    assert_eq!(written.keys().collect::<Vec<_>>(), reference.keys().collect::<Vec<_>>());
    assert!(written == reference, "a written file differs from its line worked out on its own");
    assert_eq!(failed, 0);
}
