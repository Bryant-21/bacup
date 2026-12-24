//! Shared harness for the `parity_*` tests: recreates the capture world (fixture mod + seeded target),
//! replays a case's steps through the Rust API and reports the first difference from the goldens.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use bsarchive_native::ArchiveReader;
use mk_build::BuildError;
use mk_build::deploy_plan::{PlanOptions, plan_deploy};
use mk_build::deployer::{DeployOptions, deploy_mod};
use mk_build::hooks::BuildHooks;
use mk_build::loose_deploy::{LooseDeployOptions, deploy_loose_assets};
use mk_build::loose_files::{deploy_loose_file, import_loose_assets, undeploy_loose_assets, undeploy_loose_file};
use mk_build::loose_manifest::read_manifest;
use mk_build::undeploy::{UndeployOptions, undeploy_mod};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// `$MK_PARITY_DIR/c2`, or `None` when unset so parity tests skip.
pub fn parity_dir() -> Option<PathBuf> {
    std::env::var_os("MK_PARITY_DIR").map(|dir| PathBuf::from(dir).join("c2"))
}

pub const MOD: &str = "B21_C2Fixture";
/// A rooted always-loose target (`/abs/x.bk2`) escapes Data on Windows (`Path::join` keeps only the drive), so
/// the harness redirects it under this folder of the temp tree and maps it back in the manifest comparison.
const ROOTED_SANDBOX: &str = "_rooted_sandbox";

pub fn baseline_resources() -> PathBuf {
    std::env::var_os("MK_BASELINE_DIR").map_or_else(|| PathBuf::from("MK_BASELINE_DIR-is-not-set"), |dir| PathBuf::from(dir).join("py_creation_lib/python/creation_lib/resources"))
}

/// Mirrors the capture: the only live hook is behavior XML -> HKX, stubbed to a marker plus the XML bytes.
pub struct FakeHooks;

impl BuildHooks for FakeHooks {
    fn validate_authoring(&self, _: &Path) -> Result<Vec<String>, BuildError> {
        Ok(Vec::new())
    }
    fn build_plugin(&self, _: &Path, _: &Path) -> Result<(), BuildError> {
        Ok(())
    }
    fn pack_behavior_xml(&self, xml: &Path, hkx: &Path) -> Result<(), BuildError> {
        let mut bytes = b"HKX-STUB\n".to_vec();
        bytes.extend(fs::read(xml).map_err(|source| BuildError::Io {
            path: xml.to_path_buf(),
            source,
        })?);
        fs::write(hkx, bytes).map_err(|source| BuildError::Io {
            path: hkx.to_path_buf(),
            source,
        })
    }
    fn resize_textures(&self, _: &Path, _: &Path, _: u32, _: &[&str]) -> Result<(), BuildError> {
        Ok(())
    }
    fn list_patches(&self, mod_dir: &Path) -> Result<Vec<String>, BuildError> {
        let mut names: Vec<String> = fs::read_dir(mod_dir.join("patches"))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        Ok(names)
    }
    fn patch_yaml_dir(&self, mod_dir: &Path, patch: &str) -> PathBuf {
        mod_dir.join("patches").join(patch).join("yaml")
    }
    fn patch_plugin_name(&self, mod_dir: &Path, patch: &str) -> String {
        let document = fs::read_to_string(self.patch_yaml_dir(mod_dir, patch).join("plugin.yaml"))
            .unwrap_or_default();
        document
            .lines()
            .find_map(|line| line.strip_prefix("plugin:"))
            .map_or_else(|| format!("{patch}.esp"), |name| name.trim().to_string())
    }
    fn plugin_ext(&self, _: &Path, _: Option<&str>) -> String {
        "esp".to_string()
    }
}

pub fn copy_dir(src: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dest.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

pub fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

pub fn stream(label: &str, len: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut index = 0;
    while out.len() < len {
        out.extend(Sha256::digest(format!("{label}:{index}").as_bytes()));
        index += 1;
    }
    out.truncate(len);
    out
}

pub fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

pub fn seed_target(data: &Path, mod_name: &str) {
    let seed = |relative: &str, label: &str| {
        write(&data.join(relative), format!("seed:{label}\n").as_bytes())
    };
    seed("Unrelated.esp", "unrelated");
    seed("PrismaUI_F4/views/OtherMod/index.html", "other-prisma");
    seed(
        &format!("F4SE/Plugins/{mod_name}.ini"),
        &format!("existing-ini-{mod_name}"),
    );
    if mod_name == MOD {
        seed(&format!("{MOD} - Old.ba2"), "old-archive");
        seed(&format!("{MOD} - Textures.ba2"), "obsolete-textures");
        seed(&format!("{MOD} - Sounds.ba2"), "obsolete-sounds");
        seed(&format!("Strings/{MOD}_xx.strings"), "stale-strings");
        seed("F4SE/Plugins/B21_C2Fixture_Legacy.dll", "legacy");
    } else {
        seed("F4SE/Plugins/B21_C2NoEsp_Old.dll", "legacy-noesp");
    }
}

pub struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    mod_dir: PathBuf,
    game_dir: PathBuf,
    game_data: PathBuf,
    data: PathBuf,
    deploy_arg: Option<PathBuf>,
}

pub fn build_world(parity: &Path, target: &str, mod_name: &str) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    let root = PathBuf::from(root.to_string_lossy().trim_start_matches(r"\\?\"));
    let project = root.join("project");
    let mod_dir = project.join("mods").join(mod_name);
    copy_dir(
        &parity.join("fixture").join("mods").join(mod_name),
        &mod_dir,
    );
    let game_dir = root.join("Fallout 4");
    let game_data = game_dir.join("Data");
    fs::create_dir_all(&game_data).unwrap();
    let (data, deploy_arg) = match target {
        "game" => (game_data.clone(), None),
        "mo2" => {
            let instance = root.join("MO2");
            fs::create_dir_all(instance.join("profiles").join("Test")).unwrap();
            fs::write(
                instance.join("ModOrganizer.ini"),
                "[General]\nselected_profile=Test\n",
            )
            .unwrap();
            let data = instance.join("mods").join(mod_name);
            (data.clone(), Some(data))
        }
        _ => {
            let data = root.join("Vortex").join(mod_name);
            (data.clone(), Some(data))
        }
    };
    fs::create_dir_all(&data).unwrap();
    seed_target(&data, mod_name);
    World {
        _tmp: tmp,
        root,
        project,
        mod_dir,
        game_dir,
        game_data,
        data,
        deploy_arg,
    }
}

pub fn tokenise(world: &World, text: &str) -> String {
    let mut pairs = vec![
        (world.data.clone(), "<DATA>"),
        (world.mod_dir.clone(), "<MOD>"),
        (world.project.clone(), "<PROJECT>"),
        (world.game_data.clone(), "<GAME>"),
        (world.game_dir.clone(), "<GAMEDIR>"),
        (baseline_resources(), "<RES>"),
        (world.root.clone(), "<TMP>"),
    ];
    pairs.sort_by_key(|(path, _)| std::cmp::Reverse(path.to_string_lossy().len()));
    let mut out = text.to_string();
    for (path, token) in pairs {
        let native = path.to_string_lossy().into_owned();
        out = out
            .replace(&native, token)
            .replace(&native.replace('\\', "/"), token);
    }
    out
}

pub fn apply_fs(world: &World, kwargs: &Value) {
    let base = match kwargs["root"].as_str().unwrap() {
        "DATA" => &world.data,
        "MOD" => &world.mod_dir,
        _ => &world.game_data,
    };
    let path = base.join(kwargs["path"].as_str().unwrap());
    match kwargs["op"].as_str().unwrap() {
        "delete" => {
            if path.is_dir() {
                fs::remove_dir_all(path).unwrap()
            } else {
                fs::remove_file(path).unwrap()
            }
        }
        "write" => {
            let bytes = match (kwargs["text"].as_str(), kwargs["hexdata"].as_str()) {
                (Some(text), _) if path.ends_with("deploy_always_loose.json") => text
                    .replace("\"/", &format!("\"{ROOTED_SANDBOX}/"))
                    .into_bytes(),
                (Some(text), _) => text.as_bytes().to_vec(),
                (None, Some(hex)) => unhex(hex),
                _ => stream(
                    kwargs["seed"].as_str().unwrap_or(""),
                    kwargs["size"].as_u64().unwrap_or(64) as usize,
                ),
            };
            write(&path, &bytes);
            if let Some(secs) = kwargs["mtime"].as_u64() {
                let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
                fs::File::options().write(true).open(&path).unwrap().set_modified(stamp).unwrap();
            }
        }
        "copy" => {
            let to = base.join(kwargs["to"].as_str().unwrap());
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(path, to).unwrap();
        }
        op => panic!("unsupported fs op {op}"),
    }
}

pub fn options(world: &World, kwargs: &Value) -> DeployOptions<'static> {
    let flag = |key: &str| kwargs[key].as_bool().unwrap_or(false);
    let mut opts = DeployOptions {
        game: kwargs["game"].as_str().unwrap_or("fo4").to_string(),
        game_data_dir: world.game_data.clone(),
        deploy_data_dir: world.deploy_arg.clone(),
        project_root: Some(world.project.clone()),
        skip_build: flag("skip_build"),
        skip_pack: flag("skip_pack"),
        esp_only: flag("esp_only"),
        no_esp: flag("no_esp"),
        preserve_xse_inis: flag("preserve_xse_inis"),
        xbox: flag("xbox"),
        ps: flag("ps"),
        skip_papyrus_compile: flag("skip_papyrus_compile"),
        expanded_archives: flag("expanded_archives"),
        pack_archives_to_deploy_target: flag("pack_archives_to_deploy_target"),
        deploy_archives: kwargs["deploy_archives"].as_bool().unwrap_or(true),
        archive_max_bytes: kwargs["archive_max_bytes"].as_u64(),
        fo4_ba2_target: kwargs["fo4_ba2_target"]
            .as_str()
            .unwrap_or("auto")
            .to_string(),
        archive_transfer_mode: kwargs["archive_transfer_mode"]
            .as_str()
            .unwrap_or("copy")
            .to_string(),
        source: kwargs["source"].as_str().map(PathBuf::from),
        patches: kwargs["patches"].as_array().map(|names| {
            names
                .iter()
                .map(|n| n.as_str().unwrap().to_string())
                .collect()
        }),
        ..DeployOptions::default()
    };
    if kwargs["resource_dir"].as_str() == Some("<RES>") {
        opts.resource_dir = Some(baseline_resources());
    }
    opts
}

/// path -> signature, where a BA2 is its member listing (archive bytes are not reproducible).
pub fn snapshot(root: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for entry in walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry.path().strip_prefix(root).unwrap();
        if relative
            .components()
            .any(|part| part.as_os_str() == "_deploy_tmp" || part.as_os_str() == ROOTED_SANDBOX)
        {
            continue;
        }
        let mut bytes = fs::read(entry.path()).unwrap();
        if entry.file_name() == "deploy_always_loose.json" {
            let redirected = format!("\"{ROOTED_SANDBOX}/");
            bytes = String::from_utf8_lossy(&bytes).replace(&redirected, "\"/").into_bytes();
        }
        let signature = if bytes.starts_with(b"BTDX") {
            match ArchiveReader::open(entry.path()) {
                Ok(reader) => {
                    let mut members: Vec<String> = reader
                        .list_files()
                        .into_iter()
                        .map(|name| {
                            let data = reader.read_file(&name).unwrap();
                            format!(
                                "{}:{}:{}",
                                name.replace('\\', "/").to_lowercase(),
                                data.len(),
                                blake3::hash(&data).to_hex()
                            )
                        })
                        .collect();
                    members.sort();
                    format!("ba2[{}]", members.join(","))
                }
                Err(_) => "ba2err".to_string(),
            }
        } else {
            format!("{}:{}", bytes.len(), blake3::hash(&bytes).to_hex())
        };
        found.insert(relative.to_string_lossy().replace('\\', "/"), signature);
    }
    found
}

pub fn golden_snapshot(entries: &Value) -> BTreeMap<String, String> {
    entries
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            let signature = match entry.get("ba2") {
                Some(ba2) if ba2.get("entries").is_some() => {
                    let mut members: Vec<String> = ba2["entries"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|m| {
                            format!(
                                "{}:{}:{}",
                                m["path"].as_str().unwrap(),
                                m["size"],
                                m["blake3"].as_str().unwrap()
                            )
                        })
                        .collect();
                    members.sort();
                    format!("ba2[{}]", members.join(","))
                }
                Some(_) => "ba2err".to_string(),
                None => format!("{}:{}", entry["size"], entry["blake3"].as_str().unwrap()),
            };
            (entry["path"].as_str().unwrap().to_string(), signature)
        })
        .collect()
}

pub fn diff_maps(
    label: &str,
    actual: &BTreeMap<String, String>,
    golden: &BTreeMap<String, String>,
) -> Option<String> {
    for (path, signature) in golden {
        match actual.get(path) {
            None => return Some(format!("{label}: missing {path}")),
            Some(found) if found != signature => return Some(format!("{label}: differs {path}")),
            _ => {}
        }
    }
    actual
        .keys()
        .find(|path| !golden.contains_key(*path))
        .map(|path| format!("{label}: extra {path}"))
}

pub fn tokenise_value(world: &World, value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(tokenise(world, text)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| tokenise_value(world, item))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), tokenise_value(world, item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

pub fn names(value: &Value) -> Option<Vec<String>> {
    value.as_array().map(|items| {
        items
            .iter()
            .map(|item| item.as_str().unwrap().to_string())
            .collect()
    })
}

pub fn plan_options(kwargs: &Value) -> PlanOptions {
    let flag = |key: &str| kwargs[key].as_bool().unwrap_or(false);
    let mut opts = PlanOptions::new(kwargs["game"].as_str().unwrap_or("fo4"));
    opts.no_esp = flag("no_esp");
    opts.esp_only = flag("esp_only");
    opts.loose = flag("loose");
    opts.skip_build = flag("skip_build");
    opts.skip_pack = flag("skip_pack");
    opts.skip_papyrus_compile = flag("skip_papyrus_compile");
    opts.preserve_xse_inis = flag("preserve_xse_inis");
    opts.source = kwargs["source"].as_str().map(PathBuf::from);
    opts.patches = names(&kwargs["patches"]);
    if let Some(target) = kwargs["fo4_ba2_target"].as_str() {
        opts.fo4_ba2_target = target.to_string();
    }
    opts
}


const MANIFEST: &str = ".loose_manifest.json";

fn detokenise(world: &World, text: &str) -> PathBuf {
    let pairs = [
        ("<DATA>", &world.data),
        ("<GAME>", &world.game_data),
        ("<PROJECT>", &world.project),
        ("<TMP>", &world.root),
    ];
    let mut out = text.to_string();
    for (token, path) in pairs {
        out = out.replace(token, &path.to_string_lossy());
    }
    PathBuf::from(out)
}

fn normalise_manifest(world: &World, manifest: &Value) -> Value {
    let mut manifest = tokenise_value(world, manifest);
    let object = manifest.as_object_mut().unwrap();
    object.remove("deployed_at");
    object.remove("imported_at");
    let mut redirected = false;
    for file in object.get_mut("files").and_then(Value::as_array_mut).into_iter().flatten() {
        let file = file.as_object_mut().unwrap();
        file.remove("mtime");
        if let Some(rel) = file["rel"].as_str().and_then(|rel| rel.strip_prefix(ROOTED_SANDBOX)) {
            file.insert("rel".into(), rel.into());
            redirected = true;
        }
    }
    if redirected && let Some(files) = object.get_mut("files").and_then(Value::as_array_mut) {
        files.sort_by(|a, b| a["rel"].as_str().cmp(&b["rel"].as_str()));
    }
    manifest
}

fn normalise_progress(text: &str) -> String {
    text.lines()
        .map(|line| match line.split_once(" with ") {
            Some((head, tail)) if tail.ends_with("worker(s)...") => format!("{head} with N worker(s)...\n"),
            _ => format!("{line}\n"),
        })
        .collect()
}

fn check_error(world: &World, step_dir: &Path, outcome: &Result<(), String>) -> Option<String> {
    match (outcome, fs::read_to_string(step_dir.join("error.txt")).ok()) {
        (Err(got), Some(golden)) => {
            let want = golden.trim_end().split_once(": ").map_or(golden.trim_end(), |(_, msg)| msg);
            let got = tokenise(world, got);
            (got != want).then(|| format!("error: got {got:?} want {want:?}"))
        }
        (Err(got), None) => Some(format!("unexpected error: {got}")),
        (Ok(()), Some(golden)) => Some(format!("expected error {}", golden.trim_end())),
        (Ok(()), None) => None,
    }
}

fn first_json_difference(file: &str, got: &Value, want: &Value) -> String {
    let (got_ops, want_ops) = (got["operations"].as_array(), want["operations"].as_array());
    let first = got_ops.zip(want_ops).and_then(|(a, b)| a.iter().zip(b).position(|(x, y)| x != y));
    match first {
        Some(i) => format!("{file}: operation {i}: got {} want {}", got_ops.unwrap()[i], want_ops.unwrap()[i]),
        None => format!("{file}: got {got} want {want}"),
    }
}

fn run_step(world: &World, step: &Value, step_dir: &Path) -> Option<String> {
    let kwargs = &step["kwargs"];
    let args = &step["args"];
    let mod_name = args[0].as_str().unwrap_or_default();
    let path_kwarg = |key: &str| kwargs[key].as_str().map(|text| detokenise(world, text));
    let mut lines = Vec::new();
    let mut emit = |line: &str| lines.push(line.to_string());
    let mut returned: Option<Value> = None;
    let outcome: Result<(), String> = match step["api"].as_str().unwrap() {
        "deploy_mod" => deploy_mod(mod_name, &options(world, kwargs), &FakeHooks, &mut emit)
            .map(|_| ())
            .map_err(|err| err.to_string()),
        "undeploy_mod" => {
            let opts = UndeployOptions {
                game: kwargs["game"].as_str().unwrap_or("fo4").to_string(),
                game_data_dir: world.data.clone(),
                no_esp: kwargs["no_esp"].as_bool().unwrap_or(false),
                dry_run: kwargs["dry_run"].as_bool().unwrap_or(false),
                source: kwargs["source"].as_str().map(PathBuf::from),
                patches: names(&kwargs["patches"]),
                project_root: Some(world.project.clone()),
            };
            undeploy_mod(mod_name, &opts, &FakeHooks, &mut emit)
                .map(|removed| returned = Some(serde_json::json!({ "list": removed })))
                .map_err(|err| err.to_string())
        }
        "plan_deploy" => plan_deploy(&world.mod_dir, &world.data, &plan_options(kwargs), &FakeHooks)
            .map(|plan| returned = Some(plan))
            .map_err(|err| err.to_string()),
        "deploy_loose_assets" => {
            let (game_data, deploy_data) = (path_kwarg("game_data_dir").unwrap(), path_kwarg("deploy_data_dir"));
            let game = kwargs["game"].as_str().unwrap_or("fo4");
            let flag = |key: &str| kwargs[key].as_bool().unwrap_or(false);
            let mut opts = LooseDeployOptions::new(game, &game_data, &world.project);
            opts.deploy_data_dir = deploy_data.as_deref();
            opts.skip_build = flag("skip_build");
            opts.skip_papyrus_compile = flag("skip_papyrus_compile");
            opts.preserve_xse_inis = flag("preserve_xse_inis");
            deploy_loose_assets(mod_name, &opts, &FakeHooks, &mut emit)
                .map(|result| returned = Some(serde_json::to_value(result).unwrap()))
                .map_err(|err| err.to_string())
        }
        "deploy_loose_file" => deploy_loose_file(
            mod_name,
            Path::new(args[1].as_str().unwrap()),
            kwargs["game"].as_str().unwrap_or("fo4"),
            &path_kwarg("game_data_dir").unwrap(),
            &world.project,
            &mut emit,
        )
        .map(|path| returned = Some(serde_json::json!({ "path": path.to_string_lossy().replace('/', "\\") })))
        .map_err(|err| err.to_string()),
        "undeploy_loose_assets" => undeploy_loose_assets(
            mod_name,
            path_kwarg("game_data_dir").as_deref(),
            &world.project,
            kwargs["dry_run"].as_bool().unwrap_or(false),
            kwargs["preserve_manifest"].as_bool().unwrap_or(false),
            &mut emit,
        )
        .map(|removed| returned = Some(serde_json::json!({ "list": removed })))
        .map_err(|err| err.to_string()),
        "undeploy_loose_file" => undeploy_loose_file(
            mod_name,
            Path::new(args[1].as_str().unwrap()),
            path_kwarg("game_data_dir").as_deref(),
            &world.project,
            kwargs["dry_run"].as_bool().unwrap_or(false),
            &mut emit,
        )
        .map(|removed| returned = Some(serde_json::json!({ "list": removed })))
        .map_err(|err| err.to_string()),
        "import_loose_assets" => import_loose_assets(
            mod_name,
            path_kwarg("game_data_dir").as_deref(),
            &world.project,
            &mut emit,
        )
        .map(|s| returned = Some(serde_json::json!({ "changed": s.changed, "new": s.new, "missing": s.missing })))
        .map_err(|err| err.to_string()),
        api => panic!("unsupported api {api}"),
    };

    let progress: String = lines.iter().map(|line| format!("{}\n", tokenise(world, line))).collect();
    let golden_progress = fs::read_to_string(step_dir.join("progress.txt")).unwrap_or_default();
    let (progress, golden_progress) = (normalise_progress(&progress), normalise_progress(&golden_progress));
    if progress != golden_progress {
        let first = progress.lines().zip(golden_progress.lines()).position(|(a, b)| a != b);
        let first = first.unwrap_or_else(|| progress.lines().count().min(golden_progress.lines().count()));
        return Some(format!(
            "progress line {first}: got {:?} want {:?}",
            progress.lines().nth(first),
            golden_progress.lines().nth(first)
        ));
    }
    if let Some(why) = check_error(world, step_dir, &outcome) {
        return Some(why);
    }
    if let Some(got) = returned {
        let got = tokenise_value(world, &got);
        for file in ["result.json", "plan.json"] {
            let Ok(bytes) = fs::read(step_dir.join(file)) else { continue };
            let want: Value = serde_json::from_slice(&bytes).unwrap();
            if got != want {
                return Some(first_json_difference(file, &got, &want));
            }
        }
    }
    if let Ok(bytes) = fs::read(step_dir.join("loose_manifest.json")) {
        let want: Value = serde_json::from_slice(&bytes).unwrap();
        let got = read_manifest(&world.mod_dir).map(|m| normalise_manifest(world, &m));
        if got.as_ref() != Some(&normalise_manifest(world, &want)) {
            return Some(format!("loose_manifest.json: got {got:?} want {want}"));
        }
    }
    let tree: Value = serde_json::from_slice(&fs::read(step_dir.join("tree.json")).unwrap()).unwrap();
    let mut mod_actual = snapshot(&world.mod_dir);
    mod_actual.remove(MANIFEST);
    let mut mod_golden = golden_snapshot(&tree["mod"]);
    mod_golden.remove(MANIFEST);
    diff_maps("target", &snapshot(&world.data), &golden_snapshot(&tree["target"]))
        .or_else(|| diff_maps("mod", &mod_actual, &mod_golden))
}

pub enum Kind {
    Deploy,
    Loose,
    Plan,
}

/// `pack_mod` cases are owned by `packer_parity.rs`; every other case belongs to exactly one kind.
pub fn kind_of(meta: &Value) -> Option<Kind> {
    let apis: Vec<&str> = meta["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| step["api"].as_str())
        .collect();
    if apis.contains(&"pack_mod") {
        None
    } else if apis.iter().any(|api| api.contains("loose")) {
        Some(Kind::Loose)
    } else if apis.iter().any(|api| matches!(*api, "plan_deploy" | "undeploy_mod")) {
        Some(Kind::Plan)
    } else {
        Some(Kind::Deploy)
    }
}

fn run_case(parity: &Path, target: &str, case: &str, meta: &Value) -> Result<(), String> {
    let case_dir = parity.join("cases").join(target).join(case);
    let world = build_world(parity, target, meta["mod"].as_str().unwrap());
    for step in meta["steps"].as_array().unwrap() {
        if step["api"] == "fs" {
            apply_fs(&world, &step["kwargs"]);
        } else if let Some(why) = run_step(&world, step, &case_dir.join(step["dir"].as_str().unwrap())) {
            return Err(format!("{}: {why}", step["label"].as_str().unwrap_or("step")));
        }
    }
    Ok(())
}

/// Replays every golden case of the wanted kind for `target`; prints counts and asserts none failed.
pub fn run_target(target: &str, kind_name: &str, wanted: fn(&Kind) -> bool) {
    let Some(parity) = parity_dir() else {
        eprintln!("MK_PARITY_DIR unset; skipping {kind_name} {target}");
        return;
    };
    let mut cases: Vec<String> = fs::read_dir(parity.join("cases").join(target))
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    cases.sort();
    let (mut passed, mut skipped, mut failed) = (0, 0, Vec::new());
    for name in cases {
        let meta_path = parity.join("cases").join(target).join(&name).join("case.json");
        let meta: Value = serde_json::from_slice(&fs::read(meta_path).unwrap()).unwrap();
        if !kind_of(&meta).is_some_and(|kind| wanted(&kind)) {
            skipped += 1;
            continue;
        }
        match run_case(&parity, target, &name, &meta) {
            Ok(()) => passed += 1,
            Err(why) => failed.push(format!("{name}: {why}")),
        }
    }
    eprintln!("{kind_name} parity {target}: {} run, {passed} passed, {skipped} other-kind", passed + failed.len());
    for line in &failed {
        eprintln!("  FAIL {line}");
    }
    assert!(failed.is_empty(), "{target}: {} {kind_name} case(s) differ", failed.len());
}
