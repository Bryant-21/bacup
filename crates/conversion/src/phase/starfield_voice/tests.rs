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
    let index = VoiceIndex::build(&[root.path().into()], &plugins);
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
    let index = VoiceIndex::build(&[root.path().into()], &plugins);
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

/// The mod's own recording replaces the game's, and its folder may spell the voice type in any case.
#[test]
fn a_mods_voice_folders_join_the_games_and_win() {
    let (own, game) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    touch(own.path(), "sound/voice/mod.esm/NPCMNew/00000801.wem");
    touch(own.path(), "sound/voice/mod.esm/NPCMNew/00000802.wem");
    touch(game.path(), "sound/voice/mod.esm/npcmnew/00000802.wem");
    touch(game.path(), "sound/voice/mod.esm/npcmnew/00000803.wem");
    let roots = [own.path().to_path_buf(), game.path().to_path_buf()];
    let plugins = vec!["mod.esm".to_string()];
    let index = VoiceIndex::build(&roots, &plugins);
    let infos = vec![InfoVoice { plugins: SmallVec::from_slice(&[0]), target_info: 0x900, wems: vec![0x801, 0x802, 0x803] }];
    let (lines, stats) = plan_lines(&infos, &plugins, &index, "Mod.esm", &|folder| (folder == "npcmnew").then(|| ("NPCMNew".to_string(), false)));
    assert_eq!((lines.len(), stats), (3, PlanStats { responses: 3, ..PlanStats::default() }));
    let from_mod: Vec<bool> = lines.iter().map(|line| file_in_roots(&roots, &line.source_rel).starts_with(own.path())).collect();
    assert_eq!(from_mod, [true, true, false]);
}

/// A mod run on a converted base: Starfield.esm with two lines and a voice type, and an update that takes one of the lines over
/// and adds one. `check` gets the run and the folder holding `game/` and `mod/`.
fn on_a_converted_base(check: impl FnOnce(&ConversionRun, &Path)) {
    use crate::game::Game;
    use crate::run::{create_run, OwnedPluginHandle, RunConfig, RunError, RunParams};
    use conv_core::plugin::Sub;
    use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};

    let temp = tempfile::tempdir().unwrap();
    let record = |sig: &[u8; 4], form_id, subs: Vec<(&[u8; 4], Vec<u8>)>| Rec {
        sig: *sig,
        form_id,
        flags: 0,
        version_control: 0,
        form_version: 0,
        version2: 0,
        subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
    };
    let vtyp = |id, name: &str| record(b"VTYP", id, vec![(b"EDID", format!("{name}\0").into_bytes()), (b"DNAM", vec![VTYP_FEMALE])]);
    let info = |id, wems: &[u32]| record(b"INFO", id, wems.iter().map(|wem| (b"TRDA", [[0; 4], wem.to_le_bytes()].concat())).collect());
    let write = |path: &str, masters: &[&str], records: &[Rec]| {
        let path = temp.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, Plugin::from_records(path.file_name().unwrap().to_str().unwrap(), masters, records).unwrap().bytes()).unwrap();
        path
    };
    let game = write("game/Starfield.esm", &[], &[vtyp(0x0A_0001, "GenericFemale01"), info(0x812, &[0xBE_6D0D, 0xBE_6D0E]), info(0x813, &[0xBE_6D0F])]);
    let update = write("game/SFBGS00D.esm", &["Starfield.esm"], &[info(0x813, &[0x60_F139]), info(0x0100_0900, &[0x60_F140])]);
    let converted = write("converted/Starfield.esm", &["Fallout4.esm"], &[vtyp(0x010A_0001, "SF_GenericFemale01")]);
    let converted = OwnedPluginHandle::load(&converted, "fo4", None).unwrap();
    let target = OwnedPluginHandle::new("Mod.esm", "fo4");
    let row = |plugin: &str, from, to| ((plugin.to_string(), from), ("Starfield.esm".to_string(), to));
    let config = RunConfig {
        output_plugin_name: "Mod.esm".into(),
        user_mod: true,
        user_mod_base_masters: vec![game, update],
        converted_masters: vec!["Starfield.esm".into()],
        mapper_seed: vec![
            row("starfield.esm", 0x812, 0x812),
            row("starfield.esm", 0x813, 0x700),
            row("starfield.esm", 0x0A_0001, 0x0A_0001),
            row("sfbgs00d.esm", 0x900, 0x60_0900),
        ],
        ..Default::default()
    };
    let (source, target_game) = (Game::Starfield, Game::Fo4);
    let run = create_run(RunParams { source, target: target_game, source_handle_id: 9999, target_handle_id: target.id(), master_handle_ids: vec![converted.id()], config }).unwrap();
    run.with(|run| {
        let mut state = MapperState::new([], MapperOptions::default());
        for ((plugin, local), (target_plugin, target_local)) in &run.config.mapper_seed {
            let key = |plugin: &str, local: u32| FormKey { local, plugin: run.interner.intern(plugin) };
            state.source_to_target.insert(key(plugin, *local), key(target_plugin, *target_local));
        }
        run.mapper_state = Some(state);
        check(run, temp.path());
        Ok::<_, RunError>(())
    })
    .unwrap();
}

#[test]
fn a_mods_line_finds_the_voice_type_of_its_master() {
    on_a_converted_base(|run, _| {
        let mut folders = FxHashMap::default();
        add_base_voice_types(run, &base_games(run).unwrap(), &mut folders);
        assert_eq!(folders.into_iter().collect::<Vec<_>>(), [("genericfemale01".to_string(), ("SF_GenericFemale01".to_string(), true))]);
    });
}

#[test]
fn a_replaced_game_line_ships_under_its_converted_name_and_the_others_do_not() {
    on_a_converted_base(|run, dir| {
        let (own, game) = (dir.join("mod"), dir.join("game"));
        for wem in ["starfield.esm/genericfemale01/00be6d0d", "starfield.esm/genericfemale01/00be6d0e", "starfield.esm/genericfemale01/00be6d0f"] {
            touch(&game, &format!("sound/voice/{wem}.wem"));
        }
        for wem in ["sfbgs00d.esm/genericfemale01/0060f139", "sfbgs00d.esm/genericfemale01/0060f140"] {
            touch(&game, &format!("sound/voice/{wem}.wem"));
        }
        touch(&own, "sound/voice/Starfield.esm/GenericFemale01/00be6d0e.wem");
        // The update took this line over with a recording of its own.
        touch(&own, "sound/voice/Starfield.esm/GenericFemale01/00be6d0f.wem");
        touch(&own, "sound/voice/sfbgs00d.esm/genericfemale01/0060f139.ffxanim");
        touch(&own, "sound/voice/sfbgs00d.esm/genericfemale01/0060f140.wem");
        let (lines, unplayed) = replaced_lines(run, &base_games(run).unwrap(), &[own.clone()], &[own.clone(), game], "Starfield.esm");
        let slashes = |path: &Path| path.to_string_lossy().replace('\\', "/");
        let got: Vec<(String, String)> = lines.iter().map(|line| (slashes(&line.source_rel), slashes(&line.target_rel_stem))).collect();
        let expected = [
            ("sfbgs00d.esm/genericfemale01/0060f139.wem", "00000700_1"),
            ("sfbgs00d.esm/genericfemale01/0060f140.wem", "00600900_1"),
            ("starfield.esm/genericfemale01/00be6d0e.wem", "00000812_2"),
        ];
        assert_eq!(got, expected.map(|(from, to)| (format!("sound/voice/{from}"), format!("Sound/Voice/Starfield.esm/SF_GenericFemale01/{to}"))));
        assert_eq!(unplayed.iter().map(|rel| slashes(rel)).collect::<Vec<_>>(), ["sound/voice/starfield.esm/genericfemale01/00be6d0f.wem"]);
    });
}

#[test]
fn a_new_recording_keeps_the_games_lip_anim() {
    use crate::phase::starfield_lipsync::tests::{actor, anim};
    let lips = LipConverter::from_actors(&actor(1, &["jawOpen"]), &actor(2, &["jawOpen"])).unwrap();
    let (own, game, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let rel = Path::new("sound/voice/starfield.esm/npcftest/00e4a087.wem");
    for (root, file, bytes) in [(&own, rel.to_path_buf(), pcm_wem()), (&game, rel.with_extension("ffxanim"), anim(1, &[(0.0, 256, 0)]))] {
        touch(root.path(), file.to_str().unwrap());
        std::fs::write(root.path().join(file), bytes).unwrap();
    }
    let lines = [VoiceLine { source_rel: rel.into(), target_rel_stem: "Sound/Voice/Starfield.esm/NPCFTest/0012ABCD_1".into(), female: true }];
    let roots = [own.path().to_path_buf(), game.path().to_path_buf()];
    let stats = write_lines(&roots, data.path(), &lines, None, Some(&lips), &AtomicBool::new(false), &voice_seconds());
    assert_eq!((stats.fuz, stats.lips, stats.no_anim, stats.failed.len()), (1, 1, 0, 0), "{:?}", stats.failed);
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
    let stats = write_lines(&[source.path().into()], data.path(), &lines, None, Some(&lips), &AtomicBool::new(false), &voice_seconds());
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
    let stats = write_lines(&[source.path().into()], data.path(), &lines, None, None, &AtomicBool::new(false), &voice_seconds());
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
    pool(&mut || index = VoiceIndex::build(std::slice::from_ref(&extracted), &plugins));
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
        let written = write_lines(std::slice::from_ref(&extracted), out.path(), &lines, Some(&codebooks), Some(&lips), &AtomicBool::new(false), &seconds);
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
