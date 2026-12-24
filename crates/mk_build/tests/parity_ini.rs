mod common;

use std::fs;
use std::path::{Path, PathBuf};

use mk_build::ini::{
    IniFlavor, archive_names_for_plugins, cleanup_ck_overrides, reconcile, register_runtime_archives, remove_archives,
};
use mk_build::ini_state::{capture_state, restore_state, write_state};
use mk_build::target::resolve_deploy_and_ini;
use serde_json::Value;

struct Goldens {
    dir: PathBuf,
    index: Value,
}

impl Goldens {
    fn names(&self, group: &str) -> Vec<String> {
        self.index["results"][group].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect()
    }

    fn strings(&self, section: &str, key: &str) -> Vec<String> {
        self.index[section][key].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect()
    }

    fn result(&self, group: &str, name: &str) -> Value {
        serde_json::from_slice(&fs::read(self.dir.join("results").join(group).join(format!("{name}.json"))).unwrap())
            .unwrap()
    }

    fn ini_after(&self, group: &str, result: &Value) -> Option<Vec<u8>> {
        result["ini_after"].as_str().map(|f| fs::read(self.dir.join("results").join(group).join(f)).unwrap())
    }
}

struct Workdir {
    _tmp: tempfile::TempDir,
    ini: PathBuf,
    base: PathBuf,
}

fn workdir(g: &Goldens, custom: &str, base: Option<&str>) -> Workdir {
    let tmp = tempfile::tempdir().unwrap();
    let ini = tmp.path().join("Fallout4Custom.ini");
    let base_path = tmp.path().join("Fallout4.ini");
    copy_input(&g.dir.join("inputs/custom").join(format!("{custom}.ini")), &ini);
    if let Some(base) = base {
        copy_input(&g.dir.join("inputs/base").join(format!("{base}.ini")), &base_path);
    }
    Workdir { _tmp: tmp, ini, base: base_path }
}

fn copy_input(from: &Path, to: &Path) {
    if from.is_file() {
        fs::copy(from, to).unwrap();
    }
}

fn check(group: &str, name: &str, g: &Goldens, expected: &Value, got_return: Value, ini: &Path, failures: &mut Vec<String>) {
    if got_return != expected["return_value"] {
        failures.push(format!("{group}/{name}: return {got_return} != {}", expected["return_value"]));
    }
    // Read-only groups record ini_after = null even though the input file exists.
    if group.contains("names_for") {
        return;
    }
    let want = g.ini_after(group, expected);
    let have = ini.is_file().then(|| fs::read(ini).unwrap());
    if want != have {
        failures.push(format!("{group}/{name}: ini bytes differ"));
    }
}

fn json_strs(v: Vec<String>) -> Value {
    Value::from(v)
}

#[test]
fn ini_goldens_match_baseline() {
    let Some(root) = common::parity_dir() else { return };
    // The goldens come from Python on Windows (os.linesep == "\r\n").
    if !cfg!(windows) {
        return;
    }
    let dir = root.join("ini");
    let g = Goldens { index: serde_json::from_slice(&fs::read(dir.join("index.json")).unwrap()).unwrap(), dir };
    let mut failures = Vec::new();
    let mut pairs = 0;

    for (flavor, group) in [(IniFlavor::Regen, "regen_register"), (IniFlavor::Builder, "builder_register")] {
        for name in g.names(group) {
            let [custom, base, set] = name.split("__").collect::<Vec<_>>()[..] else { panic!("{name}") };
            let w = workdir(&g, custom, Some(base));
            let got = register_runtime_archives(&g.strings("archive_sets", set), &w.ini, &w.base, flavor).unwrap();
            check(group, &name, &g, &g.result(group, &name), json_strs(got), &w.ini, &mut failures);
            pairs += 1;
        }
    }

    for group in ["regen_remove", "builder_remove"] {
        for name in g.names(group) {
            let [custom, set] = name.split("__").collect::<Vec<_>>()[..] else { panic!("{name}") };
            let w = workdir(&g, custom, None);
            let got = remove_archives(&g.strings("archive_sets", set), &w.ini).unwrap();
            check(group, &name, &g, &g.result(group, &name), json_strs(got), &w.ini, &mut failures);
            pairs += 1;
        }
    }

    for name in g.names("regen_reconcile") {
        let [custom, base, set, plugins] = name.split("__").collect::<Vec<_>>()[..] else { panic!("{name}") };
        let w = workdir(&g, custom, Some(base));
        let (removed, added) =
            reconcile(&g.strings("archive_sets", set), &g.strings("plugin_lists", plugins), &w.ini, &w.base).unwrap();
        let got = Value::Array(vec![json_strs(removed), json_strs(added)]);
        check("regen_reconcile", &name, &g, &g.result("regen_reconcile", &name), got, &w.ini, &mut failures);
        pairs += 1;
    }

    for name in g.names("regen_names_for_plugins") {
        let [custom, plugins] = name.split("__").collect::<Vec<_>>()[..] else { panic!("{name}") };
        let w = workdir(&g, custom, None);
        let got = archive_names_for_plugins(&g.strings("plugin_lists", plugins), &w.ini, IniFlavor::Regen).unwrap();
        check("regen_names_for_plugins", &name, &g, &g.result("regen_names_for_plugins", &name), json_strs(got), &w.ini, &mut failures);
        pairs += 1;
    }

    for (group, flavor) in [("builder_names_for_mod", IniFlavor::Builder), ("regen_names_for_plugins_builder_inputs", IniFlavor::Regen)] {
        for name in g.names(group) {
            let [custom, mod_key] = name.split("__").collect::<Vec<_>>()[..] else { panic!("{name}") };
            let w = workdir(&g, custom, None);
            let mod_name = g.index["builder_mod_names"][mod_key].as_str().unwrap();
            let got = archive_names_for_plugins(&[mod_name], &w.ini, flavor).unwrap();
            check(group, &name, &g, &g.result(group, &name), json_strs(got), &w.ini, &mut failures);
            pairs += 1;
        }
    }

    for name in g.names("regen_cleanup_ck_overrides") {
        let w = workdir(&g, &name, None);
        let got = cleanup_ck_overrides(&w.ini).unwrap();
        check("regen_cleanup_ck_overrides", &name, &g, &g.result("regen_cleanup_ck_overrides", &name), Value::Bool(got), &w.ini, &mut failures);
        pairs += 1;
    }

    for name in g.names("regen_state_roundtrip") {
        let [custom, base] = name.split("__").collect::<Vec<_>>()[..] else { panic!("{name}") };
        let w = workdir(&g, custom, Some(base));
        let state = w.ini.with_file_name(".regen_runtime_archive_ini_state.json");
        let want = g.result("regen_state_roundtrip", &name);
        let captured = serde_json::to_value(capture_state(&w.ini).unwrap()).unwrap();
        let write_first = write_state(&state, &w.ini).unwrap();
        let state_text = fs::read_to_string(&state).unwrap().replace("\r\n", "\n");
        let write_second = write_state(&state, &w.ini).unwrap();
        let mut sets = g.strings("archive_sets", "main_textures");
        sets.extend(g.strings("archive_sets", "animations"));
        register_runtime_archives(&sets, &w.ini, &w.base, IniFlavor::Regen).unwrap();
        let registered = w.ini.is_file().then(|| fs::read(&w.ini).unwrap());
        let restored = restore_state(&state, &w.ini).unwrap();
        let exists_after = state.exists();
        let restored_again = restore_state(&state, &w.ini).unwrap();
        let have_hex = registered.map(|b| b.iter().map(|x| format!("{x:02x}")).collect::<String>());
        let got = serde_json::json!({
            "capture_state": captured, "write_first": write_first, "write_second": write_second,
            "state_file_text": state_text, "ini_after_register_hex": have_hex, "restore_returned": restored,
            "state_file_exists_after_restore": exists_after, "restore_again_returned": restored_again,
        });
        for field in got.as_object().unwrap().keys() {
            if got[field] != want[field] {
                failures.push(format!("regen_state_roundtrip/{name}: {field}: {} != {}", got[field], want[field]));
            }
        }
        let have = w.ini.is_file().then(|| fs::read(&w.ini).unwrap());
        if g.ini_after("regen_state_roundtrip", &want) != have {
            failures.push(format!("regen_state_roundtrip/{name}: ini bytes differ"));
        }
        pairs += 1;
    }

    for name in g.names("regen_state_restore_into_deleted_ini") {
        let w = workdir(&g, &name, Some("base_crlf"));
        let state = w.ini.with_file_name(".state.json");
        let want = g.result("regen_state_restore_into_deleted_ini", &name);
        write_state(&state, &w.ini).unwrap();
        let _ = fs::remove_file(&w.ini);
        let restored = restore_state(&state, &w.ini).unwrap();
        if restored != want["restore_returned"] || state.exists() != want["state_file_exists_after"] {
            failures.push(format!("regen_state_restore_into_deleted_ini/{name}: flags differ"));
        }
        let have = w.ini.is_file().then(|| fs::read(&w.ini).unwrap());
        if g.ini_after("regen_state_restore_into_deleted_ini", &want) != have {
            failures.push(format!("regen_state_restore_into_deleted_ini/{name}: ini bytes differ"));
        }
        pairs += 1;
    }

    println!("ini result pairs replayed: {pairs}, failures: {}", failures.len());
    assert!(failures.is_empty(), "{} of {pairs} ini goldens differ:\n{}", failures.len(), failures[..failures.len().min(30)].join("\n"));
}

#[test]
fn install_targets_match_baseline() {
    let Some(root) = common::parity_dir() else { return };
    let cases: Vec<Value> = serde_json::from_slice(&fs::read(root.join("ini/install_targets.json")).unwrap()).unwrap();
    let mut failures = Vec::new();
    for case in &cases {
        let name = case["name"].as_str().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let tmp_text = tmp.path().to_string_lossy().replace('\\', "/");
        let detokenise = |s: &str| s.replace("<TMP>", &tmp_text);
        let input = &case["input"];
        if let Some(text) = input["mo2_ini_text"].as_str() {
            let bytes: Vec<u8> = text.chars().map(|c| c as u32 as u8).collect();
            let ini = tmp.path().join("MO2/ModOrganizer.ini");
            fs::create_dir_all(ini.parent().unwrap()).unwrap();
            fs::write(ini, bytes).unwrap();
        }
        let got = resolve_deploy_and_ini(
            input["install_location"].as_str().unwrap(),
            &detokenise(input["install_path"].as_str().unwrap()),
            Path::new(&detokenise(input["docs_custom_ini"].as_str().unwrap())),
            input["mo2_use_profile_ini"].as_bool().unwrap(),
        );
        let tokenise = |p: &Option<PathBuf>| {
            p.as_ref().map_or(Value::Null, |p| Value::from(p.to_string_lossy().replace('\\', "/").replace(&tmp_text, "<TMP>")))
        };
        let got = serde_json::json!({
            "deploy": got.deploy, "deploy_data_dir": tokenise(&got.deploy_data_dir),
            "runtime_ini_path": tokenise(&got.runtime_ini_path), "warning": got.warning,
        });
        if got != case["output"] {
            failures.push(format!("{name}: {got} != {}", case["output"]));
        }
    }
    println!("install target cases: {}, failures: {}", cases.len(), failures.len());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
