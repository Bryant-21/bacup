mod unified_common;

use std::fs;
use std::path::Path;

use unified_common::RecordingSink;
use bacup_driver::api::PapyrusCompiler;
use bacup_driver::unified::record::script_compile::{
    ScriptCompileEnv, ScriptCompiler, assert_script_toolchain_healthy, remove_generated_script_outputs,
};
use conversion_native::script_conversion::Resolution;

fn res(name: &str, status: &str, message: &str) -> Resolution {
    Resolution { script_name: name.into(), status: status.into(), pex_path: None, message: message.into() }
}

#[test]
fn broken_toolchain_aborts_before_anything_is_stripped() {
    let unavailable = [
        res("A", "compiler_unavailable", "target script source dir not configured"),
        res("B", "compiler_unavailable", "target script source dir not configured"),
    ];
    let message = assert_script_toolchain_healthy(&unavailable).unwrap_err().message();
    assert!(message.contains("toolchain unavailable"), "{message}");
    assert!(message.contains("target script source dir not configured"), "{message}");
    assert!(message.contains("2 script(s)"), "{message}");

    let silent: Vec<_> = (0..50).map(|i| res(&format!("S{i}"), "compile_failed", "")).collect();
    let message = assert_script_toolchain_healthy(&silent).unwrap_err().message();
    assert!(message.contains("0 of 50 script"), "{message}");
}

#[test]
fn per_script_failures_pass_through_to_stripping() {
    for resolutions in [
        vec![res("OnlyOne", "addition_missing", "")],
        vec![
            res("Good", "compiled", ""),
            res("Bad", "compile_failed", "17:2: cannot assign None to Bool"),
            res("Gone", "source_missing", ""),
        ],
        (0..3).map(|i| res(&format!("T{i}"), "target", "")).collect(),
        Vec::new(),
    ] {
        assert_script_toolchain_healthy(&resolutions).unwrap();
    }
}

fn env<'a>(mod_path: &'a Path, data: Option<&'a Path>, selector: PapyrusCompiler) -> ScriptCompileEnv<'a> {
    ScriptCompileEnv {
        mod_path,
        source_game: "skyrimse",
        target_game: "fo4",
        target_data_dir: data,
        target_extracted_dir: None,
        output_root: mod_path,
        target_store: None,
        companion_search_start: mod_path,
        selector,
        base_script_roots: Vec::new(),
    }
}

fn write_source(mod_path: &Path, name: &str, body: &str) {
    let path = mod_path.join("Scripts/Source/User").join(format!("{name}.psc"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn companion_headers_fall_back_to_the_output_mods_checkout() {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join("mods/B21_LegendsOfTheWasteland/data/Scripts")).unwrap();
    fs::create_dir_all(temp.path().join("mods/fusion-framework-fo4/data/Scripts")).unwrap();
    fs::create_dir_all(temp.path().join("mods/fusion-papyrus-fo4/data/Scripts")).unwrap();
    let mod_path = temp.path().join("mods/FNV");
    let elsewhere = tempfile::tempdir().unwrap();
    let sink = RecordingSink::default();
    let compiler = ScriptCompiler::new(
        ScriptCompileEnv {
            source_game: "fnv",
            companion_search_start: elsewhere.path(),
            ..env(&mod_path, None, PapyrusCompiler::Native)
        },
        &sink,
    );
    let roots = compiler.companion_type_headers().unwrap();
    assert_eq!(
        roots,
        [
            mod_path.join("Scripts/CompanionHeaders/B21_LegendsOfTheWasteland"),
            mod_path.join("Scripts/CompanionHeaders/fusion-framework-fo4"),
            mod_path.join("Scripts/CompanionHeaders/fusion-papyrus-fo4"),
        ]
    );
}

#[test]
fn missing_compiler_exe_is_an_infrastructure_failure() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("Fallout 4/Data");
    fs::create_dir_all(&data).unwrap();
    let mod_path = temp.path().join("mod");
    write_source(&mod_path, "Probe", "Scriptname Probe extends Form\n");
    let sink = RecordingSink::default();
    let names = vec!["Probe".to_owned()];
    for selector in [PapyrusCompiler::Exe, PapyrusCompiler::ExeBatch] {
        let compiler = ScriptCompiler::new(env(&mod_path, Some(&data), selector), &sink);
        let out = compiler.compile_decompiled_scripts(&names, 1, None).unwrap();
        assert_eq!(out[0].1.status, "compiler_unavailable", "{selector:?}");
        assert!(out[0].1.message.ends_with("PapyrusCompiler.exe"), "{}", out[0].1.message);
    }
    let compiler = ScriptCompiler::new(env(&mod_path, None, PapyrusCompiler::Exe), &sink);
    let out = compiler.compile_decompiled_scripts(&names, 1, None).unwrap();
    assert_eq!(out[0].1.message, "target data dir not configured");
}

#[test]
fn native_compile_writes_a_deterministic_pex_and_reports_diagnostics() {
    let Ok(Some(_)) = papyrus_core::corpus::bundled_corpus_root("fo4") else {
        eprintln!("skipped: the bundled fo4 Papyrus corpus (native Papyrus toolchain) is unavailable");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let mod_path = temp.path().join("mod");
    write_source(
        &mod_path,
        "T12Good",
        "Scriptname T12Good extends Form\r\n\r\nInt Function Add(Int a, Int b)\r\n  return a + b\r\nEndFunction\r\n",
    );
    write_source(&mod_path, "T12Bad", "Scriptname T12Bad extends Form\n\nFunction Broken()\n  Int x = NoSuchSymbol\nEndFunction\n");
    let sink = RecordingSink::default();
    let names = vec!["T12Good".to_owned(), "T12Bad".to_owned()];
    let compiler = ScriptCompiler::new(env(&mod_path, None, PapyrusCompiler::Native), &sink);

    let first = compiler.compile_decompiled_scripts(&names, 2, None).unwrap();
    assert_eq!(first[0].0, "T12Good");
    assert_eq!(first[0].1.status, "compiled", "{}", first[0].1.message);
    let pex = mod_path.join("data/Scripts/T12Good.pex");
    assert_eq!(first[0].1.pex_path.as_deref(), Some(pex.as_path()));
    let bytes = fs::read(&pex).unwrap();
    assert_eq!(&bytes[..4], &[0xDE, 0xC0, 0x57, 0xFA]);
    assert_eq!(first[1].1.status, "compile_failed");
    assert!(first[1].1.message.contains(':'), "{}", first[1].1.message);
    assert!(!mod_path.join("data/Scripts/T12Bad.pex").exists());

    let second = compiler.compile_decompiled_scripts(&names[..1], 1, None).unwrap();
    assert_eq!(second[0].1.status, "compiled");
    assert_eq!(fs::read(&pex).unwrap(), bytes, "recompile must be byte-identical");

    assert!(remove_generated_script_outputs(&mod_path, "T12Good").is_empty());
    assert!(!pex.exists());
    assert!(!mod_path.join("Scripts/Source/User/T12Good.psc").exists());
    assert!(sink.events().iter().any(|e| e["message"] == "[Scripts] native-compiling 2 script(s)"));
}
