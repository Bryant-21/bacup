//! xNVSE script runner files: `nvse/plugins/scripts/gr_*.txt` run at game start and on every load, `ln_*.txt` on every
//! load. Each file is a bare statement list (no `scn`, no `Begin`). They become one start-game quest script whose
//! `OnQuestInit` runs the `gr_` bodies and whose player load-game event runs the `gr_` bodies, then the `ln_` bodies.
//! Within a kind the files run in file-name order (the directory order xNVSE reads them in).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::Value;

use crate::quest::has_script_code;
use crate::script_synthesizer::{translate_fragment_body, PapyrusType, TranslatedProperty};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerKind {
    /// `gr_`: game start and every load.
    Game,
    /// `ln_`: every load.
    Load,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerFile {
    pub name: String,
    pub kind: RunnerKind,
    pub text: String,
}

pub fn runner_kind(file_name: &str) -> Option<RunnerKind> {
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".txt")?;
    if stem.starts_with("gr_") {
        Some(RunnerKind::Game)
    } else if stem.starts_with("ln_") {
        Some(RunnerKind::Load)
    } else {
        None
    }
}

/// The runner files with code under `<root>/nvse/plugins/scripts` of each root (folders match case-insensitively),
/// gr_ files first, each kind in file-name order; the first root holding a file name wins.
pub fn discover(roots: &[PathBuf]) -> Vec<RunnerFile> {
    let mut files: Vec<RunnerFile> = Vec::new();
    for root in roots {
        let Some(folder) = ["nvse", "plugins", "scripts"].iter().try_fold(root.clone(), |dir, name| child_dir(&dir, name)) else { continue };
        let Ok(entries) = source_vfs::read_dir(folder) else { continue };
        for path in entries.into_iter().filter(|path| source_vfs::is_file(path)) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let Some(kind) = runner_kind(&name) else { continue };
            if files.iter().any(|file| file.name.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let text = String::from_utf8_lossy(&source_vfs::read(&path).unwrap_or_default()).into_owned();
            if has_script_code(&text) {
                files.push(RunnerFile { name, kind, text });
            }
        }
    }
    files.sort_by_key(|file| (file.kind == RunnerKind::Load, file.name.to_ascii_lowercase()));
    files
}

fn child_dir(parent: &Path, name: &str) -> Option<PathBuf> {
    source_vfs::read_dir(parent).ok()?.into_iter().find(|path| source_vfs::is_dir(path) && path.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)))
}

/// Lowercased identifiers of the code in `files` (outside comments and string literals): the names that may be forms.
pub fn identifiers(files: &[RunnerFile]) -> BTreeSet<String> {
    identifiers_in(files.iter().map(|file| file.text.as_str()))
}

pub fn identifiers_in<'a>(texts: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    static WORD: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").unwrap());
    static STRING: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r#""[^"\r\n]*""#).unwrap());
    let mut names = BTreeSet::new();
    for text in texts {
        for line in text.lines() {
            let code = STRING.replace_all(line.split(';').next().unwrap_or_default(), "\"\"");
            names.extend(WORD.find_iter(&code).map(|word| word.as_str().to_ascii_lowercase()));
        }
    }
    names
}

/// A script file a script runs through `CompileScript` (`EFOV\EFOV_SC2.txt` below `nvse/plugins/scripts`), as the UDF
/// script `FNVUDF:EFOV_EFOV_SC2` with a Global `Call`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UdfFile {
    pub class_name: String,
    pub text: String,
}

const SCRIPT_FOLDER_PREFIXES: [&str; 4] = ["data\\", "nvse\\", "plugins\\", "scripts\\"];

fn below_scripts_folder(path: &str) -> String {
    let mut path = path.replace('/', "\\");
    for prefix in SCRIPT_FOLDER_PREFIXES {
        if path.to_ascii_lowercase().starts_with(prefix) {
            path.drain(..prefix.len());
        }
    }
    path
}

/// The script name Fusion:NVSE.CompileScript returns for `path`: the path below `nvse\plugins\scripts`, its folders
/// joined by `_`, the extension dropped, anything but letters and digits an `_`. Empty for an empty path.
pub fn udf_script_name(path: &str) -> String {
    let mut path = below_scripts_folder(path);
    if let Some(dot) = path.rfind('.').filter(|dot| !path[*dot..].contains('\\')) {
        path.truncate(dot);
    }
    if path.is_empty() {
        return String::new();
    }
    format!("FNVUDF:{}", path.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect::<String>())
}

/// The file paths the scripts pass to `CompileScript` as string literals, as written.
pub fn compiled_script_paths<'a>(scripts: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    static CALL: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r#"(?i)\bCompileScript\b\s*\(?\s*"([^"\r\n]+)""#).unwrap());
    scripts.into_iter().flat_map(|text| CALL.captures_iter(text).map(|found| found[1].to_owned()).collect::<Vec<_>>()).collect()
}

/// The UDF files for `paths` (as [`compiled_script_paths`] gives them) that a root ships under `nvse/plugins/scripts`
/// (folders and file names match case-insensitively). A `gr_`/`ln_` file at the top is a runner file, not a UDF.
pub fn discover_udfs(roots: &[PathBuf], paths: &BTreeSet<String>) -> Vec<UdfFile> {
    let mut files: Vec<UdfFile> = Vec::new();
    for path in paths {
        let class_name = udf_script_name(path);
        if class_name.is_empty() || files.iter().any(|file| file.class_name == class_name) {
            continue;
        }
        let relative = below_scripts_folder(path);
        let parts: Vec<&str> = relative.split('\\').filter(|part| !part.is_empty()).collect();
        if parts.len() == 1 && runner_kind(parts[0]).is_some() {
            continue;
        }
        for root in roots {
            let Some(folder) = ["nvse", "plugins", "scripts"].iter().try_fold(root.clone(), |dir, name| child_dir(&dir, name)) else { continue };
            let Some(file) = parts.iter().try_fold(folder, |dir, part| child_entry(&dir, part)) else { continue };
            if let Ok(bytes) = source_vfs::read(&file) {
                files.push(UdfFile { class_name, text: String::from_utf8_lossy(&bytes).into_owned() });
                break;
            }
        }
    }
    files
}

fn child_entry(parent: &Path, name: &str) -> Option<PathBuf> {
    source_vfs::read_dir(parent).ok()?.into_iter().find(|path| path.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScriptMeshKind {
    /// `SetBipedModelPathAlt`: a worn or ground armor model.
    Armor,
    /// `SetWeaponModel`, `SetScopeModelPath`: a weapon model.
    Weapon,
}

/// The mesh paths (relative to `Meshes`, backslashes, as written) that scripts hand to the model-swap commands as string
/// literals: no record names them, so the converter would never ship them. A path a script builds at run time is not here.
pub fn script_mesh_paths<'a>(scripts: impl IntoIterator<Item = &'a str>) -> BTreeSet<(ScriptMeshKind, String)> {
    static CALL: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r#"(?i)\b(SetBipedModelPathAlt|SetWeaponModel|SetScopeModelPath)\b[^;\r\n]*?"([^"\r\n]+\.nif)""#).unwrap()
    });
    let mut meshes = BTreeSet::new();
    for text in scripts {
        for found in CALL.captures_iter(text) {
            let kind = if found[1].eq_ignore_ascii_case("SetBipedModelPathAlt") { ScriptMeshKind::Armor } else { ScriptMeshKind::Weapon };
            let mut path = found[2].replace('/', "\\");
            for prefix in ["data\\", "meshes\\"] {
                if path.to_ascii_lowercase().starts_with(prefix) {
                    path.drain(..prefix.len());
                }
            }
            meshes.insert((kind, path));
        }
    }
    meshes
}

/// A `SetWorldspaceMapBounds <world> nwX nwY seX seY` (hNVSE) whose arguments are all constants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapBounds {
    pub world: String,
    pub nw: (i16, i16),
    pub se: (i16, i16),
}

/// Removes from `files` each line `call` matches and `parse` reads that `accept` takes, and returns them in file order;
/// the rest, and a line `accept` refuses, stays for the run-time native.
fn take_calls<T>(files: &mut [RunnerFile], call: &Regex, parse: impl Fn(&regex::Captures) -> Option<T>, mut accept: impl FnMut(&T) -> bool) -> Vec<T> {
    let mut taken = Vec::new();
    for file in files {
        let mut kept = String::with_capacity(file.text.len());
        for line in file.text.split_inclusive('\n') {
            let parsed = call.captures(line.trim_end_matches(['\r', '\n'])).and_then(|found| parse(&found));
            match parsed {
                Some(parsed) if accept(&parsed) => taken.push(parsed),
                _ => kept.push_str(line),
            }
        }
        file.text = kept;
    }
    taken
}

/// Removes from `files` every all-constant `SetWorldspaceMapBounds` line `accept` takes (the caller bakes it into the
/// worldspace) and returns them in file order; the rest, and a line `accept` refuses, stays for the run-time native.
pub fn take_map_bounds(files: &mut [RunnerFile], accept: impl FnMut(&MapBounds) -> bool) -> Vec<MapBounds> {
    static CALL: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)^\s*SetWorldspaceMapBounds\s+(\w+)\s+(-?\d+)\s+(-?\d+)\s+(-?\d+)\s+(-?\d+)\s*(;.*)?$").unwrap()
    });
    let parse = |found: &regex::Captures| {
        let number = |at: usize| found[at].parse::<i16>().ok();
        Some(MapBounds { world: found[1].to_owned(), nw: (number(2)?, number(3)?), se: (number(4)?, number(5)?) })
    };
    take_calls(files, &CALL, parse, accept)
}

/// A `GenericAddForm 1 <race> <eyes> <index>` (xNVSE list 1, `eWhichListForm_RaceEyes`) whose arguments are all constants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaceEyes {
    pub race: String,
    pub eyes: String,
}

/// Removes from `files` every constant `GenericAddForm 1 <race> <eyes> <index>` line `accept` takes (the caller bakes the
/// eyes into the race's selectable head parts); the rest, and every other list kind, stays for the run time.
pub fn take_race_eyes(files: &mut [RunnerFile], accept: impl FnMut(&RaceEyes) -> bool) -> Vec<RaceEyes> {
    static CALL: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r"(?i)^\s*GenericAddForm\s+1\s+(\w+)\s+(\w+)\s+-?\d+\s*(;.*)?$").unwrap());
    take_calls(files, &CALL, |found| Some(RaceEyes { race: found[1].to_owned(), eyes: found[2].to_owned() }), accept)
}

#[derive(Debug, Clone)]
pub struct RunnerScript {
    pub class_name: String,
    pub psc: String,
    /// Forms the bodies bind, declared as properties of the script (deduplicated by name).
    pub properties: Vec<TranslatedProperty>,
    pub losses: usize,
}

fn function_name(file_name: &str, taken: &[String]) -> String {
    let stem = file_name.rsplit_once('.').map_or(file_name, |(stem, _)| stem);
    let base: String = format!("Run_{}", stem.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect::<String>());
    (0..).map(|n| if n == 0 { base.clone() } else { format!("{base}_{n}") }).find(|name| !taken.iter().any(|known| known.eq_ignore_ascii_case(name))).unwrap()
}

/// The runner quest script for `files` (as ordered by [`discover`]); `context` is the SCRO-style payload that binds the
/// form names the bodies use (`__source_form_symbols`, `__mapped_form_keys`). None when there are no files.
pub fn translate(files: &[RunnerFile], context: &Value, mod_prefix: &str, class_name: &str, owner_form_key: &str) -> Option<RunnerScript> {
    if files.is_empty() {
        return None;
    }
    // The lowering binds a name only when its form is among the record's SCRO references.
    let mut context = context.clone();
    let scro: Vec<Value> = context["__source_form_symbols"].as_object().into_iter().flatten().filter_map(|(_, symbol)| symbol["form_key"].as_str()).map(|key| serde_json::json!({"SCRO": key})).collect();
    context["fields"] = Value::Array(scro);
    let context = &context;
    let mut properties: Vec<TranslatedProperty> = Vec::new();
    let mut losses = 0;
    let mut functions: Vec<(RunnerKind, String, String)> = Vec::new();
    for file in files {
        let body = translate_fragment_body(&file.text, context, mod_prefix, owner_form_key, PapyrusType::Quest);
        losses += body.losses;
        for property in body.properties {
            if !properties.iter().any(|known| known.papyrus_name.eq_ignore_ascii_case(&property.papyrus_name)) {
                properties.push(property);
            }
        }
        let taken: Vec<String> = functions.iter().map(|(_, name, _)| name.clone()).collect();
        functions.push((file.kind, function_name(&file.name, &taken), body.body));
    }
    let mut psc = format!("ScriptName {class_name} extends Quest Hidden\n\n");
    for property in &properties {
        psc.push_str(&format!("{} Property {} Auto Const\n", property.papyrus_type, property.papyrus_name));
    }
    let calls = |kind: RunnerKind| functions.iter().filter(move |(known, ..)| *known == kind).map(|(_, name, _)| format!("    {name}()\n")).collect::<String>();
    psc.push_str("\nEvent OnQuestInit()\n    RegisterForRemoteEvent(Game.GetPlayer(), \"OnPlayerLoadGame\")\n");
    psc.push_str(&calls(RunnerKind::Game));
    psc.push_str("EndEvent\n\nEvent Actor.OnPlayerLoadGame(Actor akSender)\n");
    psc.push_str(&calls(RunnerKind::Game));
    psc.push_str(&calls(RunnerKind::Load));
    psc.push_str("EndEvent\n");
    for (_, name, body) in &functions {
        psc.push_str(&format!("\nFunction {name}()\n"));
        for line in body.lines().filter(|line| !line.trim().is_empty()) {
            psc.push_str(&format!("    {line}\n"));
        }
        psc.push_str("EndFunction\n");
    }
    Some(RunnerScript { class_name: class_name.to_owned(), psc, properties, losses })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn file(name: &str, text: &str) -> RunnerFile {
        RunnerFile { name: name.into(), kind: runner_kind(name).unwrap(), text: text.into() }
    }

    #[test]
    fn discovery_orders_runner_files_and_reads_only_the_named_udf_files() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = dir.path().join("NVSE/Plugins/Scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        for (name, text) in [("ln_b.txt", "set x to 1"), ("gr_b.txt", "set x to 2"), ("GR_a.txt", "set x to 3"), ("gr_empty.txt", ""), ("gr_comment.txt", "; only a comment"), ("other.txt", "set x to 4"), ("gr_note.md", "set x to 5")] {
            std::fs::write(scripts.join(name), text).unwrap();
        }
        let names: Vec<String> = discover(&[dir.path().to_path_buf()]).into_iter().map(|file| file.name).collect();
        assert_eq!(names, ["GR_a.txt", "gr_b.txt", "ln_b.txt"]);

        {
            let root = tempfile::tempdir().unwrap();
            let scripts = root.path().join("NVSE/Plugins/Scripts");
            std::fs::create_dir_all(scripts.join("EFOV")).unwrap();
            std::fs::write(scripts.join("EFOV/EFOV_SC2.TXT"), "Begin Function {a}\nEnd\n").unwrap();
            std::fs::write(scripts.join("gr_x.txt"), "short a\n").unwrap();
            std::fs::write(scripts.join("unused.txt"), "short a\n").unwrap();
            let paths: BTreeSet<String> = ["efov\\EFOV_sc2.txt", "gr_x.txt", "missing.txt"].map(String::from).into();
            let files = discover_udfs(&[root.path().to_path_buf()], &paths);
            assert_eq!(files, [UdfFile { class_name: "FNVUDF:efov_EFOV_sc2".into(), text: "Begin Function {a}\nEnd\n".into() }]);
        }
    }

    #[test]
    fn compile_script_paths_become_the_udf_script_names_lib_t_returns() {
        assert_eq!(udf_script_name("EFOV\\EFOV_SC2.txt"), "FNVUDF:EFOV_EFOV_SC2");
        assert_eq!(udf_script_name("Data\\nvse\\plugins\\scripts\\a/b c.d.txt"), "FNVUDF:a_b_c_d");
        assert_eq!(udf_script_name(""), "");
        let scripts = ["int f = Call (CompileScript \"EFOV\\EFOV_SC2.txt\") 1 2\nlet s := CompileScript \"Other.txt\"", "set x to 1"];
        let paths = compiled_script_paths(scripts);
        assert_eq!(paths.iter().map(String::as_str).collect::<Vec<_>>(), ["EFOV\\EFOV_SC2.txt", "Other.txt"]);
    }

    #[test]
    fn model_swap_calls_name_their_literal_meshes() {
        let scripts = [
            "SetBipedModelPathAlt ArmorPowerNCRSalvaged 0 \"armor\\NCR_Powerarmor\\TNW_NCR_Powerarmor.NIF\"\n\
             SetBipedModelPathAlt (EditorIDToFormID \"Cross\") 2 \"Meshes\\armor\\x_go.nif\" ; \"comment.nif\"\n\
             SetWeaponModel Rifle 1 \"weapons/r/rifle_m1.nif\"\n\
             SetScopeModelPath \"Weapons\\Scope.nif\" Rifle\n\
             SetBipedModelPathAlt Armor 0 sPath\n\
             SetWeaponModel Rifle 0 (sBase + \"x\")",
        ];
        let meshes: Vec<(ScriptMeshKind, String)> = script_mesh_paths(scripts).into_iter().collect();
        assert_eq!(
            meshes,
            [
                (ScriptMeshKind::Armor, r"armor\NCR_Powerarmor\TNW_NCR_Powerarmor.NIF".to_owned()),
                (ScriptMeshKind::Armor, r"armor\x_go.nif".to_owned()),
                (ScriptMeshKind::Weapon, r"Weapons\Scope.nif".to_owned()),
                (ScriptMeshKind::Weapon, r"weapons\r\rifle_m1.nif".to_owned()),
            ]
        );
    }

    #[test]
    fn constant_map_bounds_race_eyes_and_identifiers_come_out_of_the_runner_text() {
        let mut files = [file("ln_NovaArizona.txt", "SetWorldspaceMapBounds WastelandNV -34 41 38 -31 ; map\r\nSetWorldspaceMapBounds Other 1 2 3 iVar\r\nSetWorldspaceMapBounds Keep 1 2 3 4\r\nset x to 1\r\n")];
        let taken = take_map_bounds(&mut files, |bounds| bounds.world != "Keep");
        assert_eq!(taken, [MapBounds { world: "WastelandNV".into(), nw: (-34, 41), se: (38, -31) }]);
        assert_eq!(files[0].text, "SetWorldspaceMapBounds Other 1 2 3 iVar\r\nSetWorldspaceMapBounds Keep 1 2 3 4\r\nset x to 1\r\n");

        {
            let mut files = [file("ln_x.txt", "GenericAddForm 1 Ghoul AZEye -2 ; eyes\r\nGenericAddForm 0 Ghoul AZHair -2\r\nGenericAddForm 1 Skip AZEye 0\r\n")];
            let taken = take_race_eyes(&mut files, |call| call.race != "Skip");
            assert_eq!(taken, [RaceEyes { race: "Ghoul".into(), eyes: "AZEye".into() }]);
            assert_eq!(files[0].text, "GenericAddForm 0 Ghoul AZHair -2\r\nGenericAddForm 1 Skip AZEye 0\r\n");
        }

        {
            let names = identifiers(&[file("gr_x.txt", "SetWeaponModel WeapOne 0 \"Not_A_Form\\x.nif\" ; WeapTwo\n")]);
            assert!(names.contains("weapone") && !names.contains("weaptwo") && !names.contains("not_a_form"));
        }
    }

    #[test]
    fn the_quest_script_runs_gr_on_init_and_load_and_ln_on_load_only() {
        let files = [file("gr_one.txt", "set iCount to 1"), file("ln_two.txt", "set iCount to 2"), file("gr_three.txt", "set iCount to 3")];
        let context = json!({"eid": "B21_FNV_Runner", "fields": [], "__source_form_symbols": {}, "__mapped_form_keys": {}});
        let script = translate(&files, &context, "B21", "B21_FNV_Runner", "000800:FNV.esm").unwrap();
        let psc = script.psc;
        assert!(psc.starts_with("ScriptName B21_FNV_Runner extends Quest Hidden"), "{psc}");
        let init = psc.split("Event Actor.OnPlayerLoadGame").next().unwrap();
        assert!(init.contains("    Run_gr_one()\n    Run_gr_three()\nEndEvent"), "{psc}");
        assert!(!init.contains("Run_ln_two"), "{psc}");
        assert!(psc.contains("Event Actor.OnPlayerLoadGame(Actor akSender)\n    Run_gr_one()\n    Run_gr_three()\n    Run_ln_two()\nEndEvent"), "{psc}");
        assert!(psc.contains("Function Run_ln_two()\n"), "{psc}");
        assert!(translate(&[], &context, "B21", "X", "000800:FNV.esm").is_none());
    }

    #[test]
    fn wap_runner_file_compiles_against_the_fo4_corpus() {
        const WAP: &str = r#";pistol
SetWeaponModel WeapNVRechargerPistol 0 "tigerx87\weapons\recharger\rechargerpistol.nif"

SetWeapon1stPersonModel WeapNVRechargerPistol 0

;rifle
SetWeaponModel WeapNVRechargerRifle 0 "tigerx87\weapons\recharger\rechargerrifle.nif"

SetWeapon1stPersonModel WeapNVRechargerRifle 0

;MF
SetWeaponModel NVDLC05WeapNVRechargerPistolUnique 0 "tigerx87\weapons\recharger\mf_hypercharger.nif"

SetWeapon1stPersonModel NVDLC05WeapNVRechargerPistolUnique 0
"#;
        let mut symbols = serde_json::Map::new();
        let mut mapped = serde_json::Map::new();
        for (at, name) in ["weapnvrechargerpistol", "weapnvrechargerrifle", "nvdlc05weapnvrechargerpistolunique"].into_iter().enumerate() {
            let key = format!("{:06X}:FNV.esm", 0x800 + at);
            symbols.insert(name.into(), json!({"form_key": key, "signature": "WEAP"}));
            mapped.insert(key.clone(), json!(key));
        }
        let context = json!({"eid": "B21_FNV_Runner", "fields": [], "__source_form_symbols": symbols, "__mapped_form_keys": mapped});
        let script = translate(&[file("gr_WAPF4NVRecharger.txt", WAP)], &context, "B21", "B21_FNV_Runner", "000800:FNV.esm").unwrap();
        assert_eq!(script.losses, 0, "{}", script.psc);
        assert!(script.psc.contains("Fusion:JIP.SetWeaponModel(WeapNVRechargerPistol, 0, \"tigerx87"), "{}", script.psc);
        assert!(script.psc.contains("Fusion:JohnnyGuitar.SetWeapon1stPersonModel(WeapNVRechargerPistol, 0)"), "{}", script.psc);
        let natives = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let imports = [natives.to_string(), headers.to_string_lossy().into_owned()];
        let compiled = papyrus_core::compiler::compile_source(&script.psc, &imports, papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{}", compiled.diagnostics, script.psc);
    }

    /// The KEYWORDS framework mod's `gr_0KEYWORDS.txt` with the gate messages shortened.
    #[test]
    fn keywords_runner_file_lowers_without_losses() {
        const KEYWORDS: &str = r#"; "Gotcha" section
int ioofu
if GetNVSEVersionFull < 6.33
	MessageBoxEx "Update the plugin."
	ioofu = 1
endif
if GetPluginVersion "JIP LN NVSE" < 57.21
	MessageBoxEx "Update the plugin."
	ioofu = 1
endif
if GetPluginVersion "JohnnyGuitarNVSE" < 493
	MessageBoxEx "Update the plugin."
	ioofu = 1
endif
if ioofu
	return
endif


array_var aKWDFiles = GetFilesInFolder "KEYWORDS" "*.ini"
int iKWDKey = -1
int iKWDSize = ar_size aKWDFiles
while (iKWDKey += 1) < iKWDSize
	
	string_var sKWDFile = "..\KEYWORDS\" + $aKWDFiles[iKWDKey]

	array_var aKWDLooper = GetINISection "0" (sKWDFile)
	foreach array_var aKWDEntry <- aKWDLooper
		string_var sKWDList = aKWDEntry["key"]
		ref rKWDObj = EditorIDToFormID (sKWDList)
		if eval IsFormValid rKWDObj
			sKWDList = *aKWDEntry
			if sv_Length sKWDList > 0
				array_var aKWDSplit = Sv_Split sKWDList ", "
				foreach array_var aKWD <- aKWDSplit
					string_var skwdWRD = *aKWD
					AssignKeyword rKWDObj (skwdWRD)
				loop
			endif
		endif
	loop

	aKWDLooper = GetINISection "1" (sKWDFile)
	foreach aKWDEntry <- aKWDLooper
		skwdWRD = aKWDEntry["key"]
		sKWDList = *aKWDEntry
		if sv_Length sKWDList > 0
			aKWDSplit = Sv_Split sKWDList ", "
			foreach aKWD <- aKWDSplit
				sKWDList = *aKWD
				rKWDObj = EditorIDToFormID (sKWDList)
				if eval IsFormValid rKWDObj
					AssignKeyword rKWDObj (skwdWRD)
				endif
			loop
		endif
	loop

	aKWDLooper = GetINISectionNames (sKWDFile)
	foreach aKWDEntry <- aKWDLooper
		skwdWRD = *aKWDEntry
		if sv_Length skwdWRD < 2
			continue
		else
			aKWDSplit = GetINISection (skwdWRD) (sKWDFile)
			foreach aKWD <- aKWDSplit
				sKWDList = *aKWD
				rKWDObj = EditorIDToFormID (sKWDList)
				if eval IsFormValid rKWDObj
					AssignKeyword rKWDObj (skwdWRD)
				endif
			loop
		endif
	loop

loop

aKWDFiles = ar_null
aKWDLooper = ar_null
aKWDEntry = ar_null
aKWDSplit = ar_null
aKWD = ar_null
sv_Destruct sKWDList, skwdWRD, sKWDFile
Print "KEYWORDS v1.0 loaded"
"#;
        let context = json!({"eid": "B21_FNV_Runner", "fields": [], "__source_form_symbols": {}, "__mapped_form_keys": {}});
        let script = translate(&[file("gr_0KEYWORDS.txt", KEYWORDS)], &context, "B21", "B21_FNV_Runner", "000800:FNV.esm").unwrap();
        assert_eq!(script.losses, 0, "{}", script.psc);
        assert!(script.psc.contains("Int iKWDKey = -1"), "{}", script.psc);
        assert!(script.psc.contains("Fusion:JIP.GetFilesInFolder(\"KEYWORDS\", \"*.ini\")"), "{}", script.psc);
        let natives = concat!(env!("CARGO_MANIFEST_DIR"), "/../conversion/src/test_fixtures/legends_natives");
        let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap();
        let imports = [natives.to_string(), headers.to_string_lossy().into_owned()];
        let compiled = papyrus_core::compiler::compile_source(&script.psc, &imports, papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}", compiled.diagnostics);
    }
}
