//! Skyrim script recovery for the FO4 conversion: finds each script's PSC (or PEX), adapts it
//! to FO4 types, and checks that it compiles.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use papyrus_core::ast::ScriptNode;
use papyrus_core::decompiler::{DecompileOptions, decompile, type_names};
use papyrus_core::profile::Game;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::py_repr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimScriptIntent {
    pub class_name: String,
    pub kind: String,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimPscSourceArtifact {
    pub class_name: String,
    pub source: String,
    pub kind: String,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimScriptReceipt {
    pub class_name: String,
    pub origin: String,
    pub container: String,
    pub member: Option<String>,
    pub input_sha256: String,
    pub source_sha256: String,
    pub adapters: Vec<String>,
    pub fo4_validation: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkyrimPapyrusProductionResult {
    pub supported: bool,
    pub artifacts: Vec<SkyrimPscSourceArtifact>,
    pub receipts: Vec<SkyrimScriptReceipt>,
    pub unsupported_reason: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct SourceCandidate {
    origin: String,
    container: PathBuf,
    member: Option<String>,
    pub(crate) path: Option<PathBuf>,
}

const TYPE_FIELDS: [&str; 5] = ["parent", "type", "return_type", "target_type", "element_type"];

pub fn skyrim_type_for_fo4(type_name: &str) -> String {
    let mut base = type_name;
    let mut suffix = String::new();
    while let Some(stripped) = base.strip_suffix("[]") {
        base = stripped;
        suffix.push_str("[]");
    }
    let alias = match base.to_lowercase().as_str() {
        "actorvalueinfo" => "ActorValue",
        "apparatus" | "armoraddon" | "art" | "colorform" | "treeobject" => "Form",
        "sounddescriptor" => "Sound",
        _ => base,
    };
    format!("{alias}{suffix}")
}

/// `Function Name()` header; returns the name. Papyrus is case-insensitive.
fn function_header(line: &str) -> Option<&str> {
    if !line.get(..8)?.eq_ignore_ascii_case("function") {
        return None;
    }
    let rest = &line[8..];
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let paren = rest.find('(')?;
    let name = rest[..paren].trim_end();
    (is_identifier(name) && rest[paren + 1..].trim() == ")").then_some(name)
}

fn is_identifier(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `[self.]Name(args)`; returns `(name, args)`.
fn minimal_quest_call(line: &str) -> Option<(&str, &str)> {
    let mut text = line.trim();
    if text.get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case("self"))
        && let Some(rest) = text[4..].trim_start().strip_prefix('.')
    {
        text = rest.trim_start();
    }
    let open = text.find('(')?;
    let name = text[..open].trim_end();
    let args = text[open + 1..].strip_suffix(')')?;
    is_identifier(name).then_some((name, args))
}

fn minimal_quest_u16(value: &str, function_name: &str) -> Result<u16, String> {
    let parsed: i64 = value.trim().parse().map_err(|_| format!("{function_name} index must be an integer literal"))?;
    u16::try_from(parsed).map_err(|_| format!("{function_name} index is outside u16 bounds"))
}

fn minimal_quest_bool(value: &str, function_name: &str) -> Result<bool, String> {
    match value.to_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("{function_name} bool must be True or False")),
    }
}

/// The statements of a minimal quest fragment function as action objects
/// (`{"kind": "set_stage", "index": 10}` and friends).
pub fn extract_minimal_quest_fragment_actions(source: &str, function_name: &str) -> Result<Vec<Value>, String> {
    let target = function_name.trim().to_lowercase();
    if target.is_empty() {
        return Err("minimal quest fragment function name is empty".into());
    }
    let mut bodies: Vec<Vec<String>> = Vec::new();
    let mut active: Option<Vec<String>> = None;
    for raw_line in source.lines() {
        let line = raw_line.split(';').next().unwrap_or_default().trim();
        match active.as_mut() {
            None => {
                if function_header(line).is_some_and(|name| name.to_lowercase() == target) {
                    active = Some(Vec::new());
                }
            }
            Some(body) => {
                if line.to_lowercase() == "endfunction" {
                    bodies.push(active.take().unwrap());
                } else {
                    body.push(line.to_string());
                }
            }
        }
    }
    if active.is_some() {
        return Err(format!("minimal quest fragment {function_name} is unterminated"));
    }
    if bodies.len() != 1 {
        return Err(format!("minimal quest fragment {function_name} must occur exactly once"));
    }

    let mut actions = Vec::new();
    for line in &bodies[0] {
        if line.is_empty() || line.to_lowercase() == "return" {
            continue;
        }
        let Some((call_name, raw_args)) = minimal_quest_call(line) else {
            return Err(format!("minimal quest fragment {function_name} has unsupported statement: {line}"));
        };
        let args: Vec<&str> = raw_args.split(',').map(str::trim).filter(|item| !item.is_empty()).collect();
        match call_name.to_lowercase().as_str() {
            name @ ("setobjectivedisplayed" | "setobjectivecompleted") => {
                if args.len() != 1 && args.len() != 2 {
                    return Err(format!("{call_name} requires an index and optional bool"));
                }
                let index = minimal_quest_u16(args[0], call_name)?;
                let value = if args.len() == 1 { true } else { minimal_quest_bool(args[1], call_name)? };
                let displayed = name == "setobjectivedisplayed";
                actions.push(serde_json::json!({
                    "kind": if displayed { "set_objective_displayed" } else { "set_objective_completed" },
                    "index": index,
                    if displayed { "displayed" } else { "completed" }: value,
                }));
            }
            "setstage" => {
                if args.len() != 1 {
                    return Err("SetStage requires exactly one index".into());
                }
                actions.push(serde_json::json!({"kind": "set_stage", "index": minimal_quest_u16(args[0], "SetStage")?}));
            }
            name @ ("completequest" | "stop") => {
                if !args.is_empty() {
                    return Err(format!("{call_name} does not accept arguments"));
                }
                actions.push(serde_json::json!({"kind": if name == "completequest" { "complete_quest" } else { "stop" }}));
            }
            _ => return Err(format!("minimal quest fragment {function_name} calls unsupported function {call_name}")),
        }
    }
    if actions.is_empty() {
        return Err(format!("minimal quest fragment {function_name} has no supported actions"));
    }
    Ok(actions)
}

fn script_key(class_name: &str) -> String {
    class_name.replace(['\\', '/'], ":").trim().to_lowercase()
}

fn script_relative_path(class_name: &str, suffix: &str) -> PathBuf {
    let normalized = class_name.replace(['\\', '/'], ":");
    let mut path: PathBuf = normalized.split(':').filter(|part| !part.is_empty()).collect();
    path.set_extension(suffix.trim_start_matches('.'));
    path
}

fn dedupe_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths.into_iter().filter(|path| seen.insert(path.to_string_lossy().replace('\\', "/").to_lowercase())).collect()
}

fn trim_script_prefix<S: AsRef<str>>(parts: &[S]) -> &[S] {
    let mut trimmed = parts;
    while let Some(first) = trimmed.first() {
        if matches!(first.as_ref().to_lowercase().as_str(), "base" | "client" | "server" | "user") {
            trimmed = &trimmed[1..];
        } else {
            break;
        }
    }
    trimmed
}

fn validate_intents(intents: &[SkyrimScriptIntent]) -> Vec<String> {
    let mut errors = Vec::new();
    let mut seen = HashSet::new();
    for intent in intents {
        let name = intent.class_name.trim();
        let key = script_key(name);
        if name.is_empty() {
            errors.push("script class name is empty".to_string());
        } else if name.chars().count() > 38 {
            errors.push(format!("{name}: class name exceeds 38 characters"));
        } else if name.chars().next().is_some_and(|c| c.is_ascii_digit())
            || name.chars().any(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
        {
            errors.push(format!("{name}: invalid script class name"));
        } else if seen.contains(&key) {
            errors.push(format!("{name}: duplicate script class name"));
        }
        if intent.kind.trim().is_empty() {
            errors.push(format!("{}: script kind is empty", if name.is_empty() { "<empty>" } else { name }));
        }
        seen.insert(key);
    }
    errors
}

fn loose_script_roots(roots: &[PathBuf], suffix: &str) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for root in roots {
        let lower_name = root.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if suffix == ".psc" {
            candidates.extend([
                root.join("Scripts").join("Source").join("User"),
                root.join("Scripts").join("Source"),
                root.join("Source").join("Scripts"),
                root.join("Data").join("Scripts").join("Source").join("User"),
                root.join("Data").join("Scripts").join("Source"),
                root.join("Data").join("Source").join("Scripts"),
            ]);
            if lower_name == "scripts" {
                candidates.extend([root.join("Source").join("User"), root.join("Source")]);
            }
            if lower_name == "source" {
                candidates.push(root.clone());
            }
        } else {
            candidates.extend([
                root.join("Scripts").join("Client"),
                root.join("Scripts"),
                root.join("scripts").join("client"),
                root.join("Data").join("Scripts"),
            ]);
            if lower_name == "scripts" {
                candidates.push(root.clone());
            }
        }
    }
    dedupe_paths(candidates)
}

pub(crate) fn build_loose_index(roots: &[PathBuf], suffix: &str) -> HashMap<String, SourceCandidate> {
    let mut index = HashMap::new();
    for root in loose_script_roots(roots, suffix) {
        if !source_vfs::is_dir(&root) {
            continue;
        }
        let mut files = source_vfs::walk_files(&root);
        files.sort();
        for path in &files {
            if !path.to_string_lossy().to_lowercase().ends_with(suffix) {
                continue;
            }
            let relative = path.strip_prefix(&root).unwrap_or(path).with_extension("");
            let parts: Vec<String> = relative.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            let class_name = trim_script_prefix(&parts).join(":");
            if !class_name.is_empty() {
                index.entry(script_key(&class_name)).or_insert_with(|| SourceCandidate {
                    origin: format!("loose-{}", &suffix[1..]),
                    container: path.to_path_buf(),
                    member: None,
                    path: Some(path.to_path_buf()),
                });
            }
        }
    }
    index
}

fn discover_archives(roots: &[PathBuf], explicit: &[PathBuf]) -> Vec<PathBuf> {
    let mut archives: Vec<PathBuf> = explicit.to_vec();
    for root in roots.iter().filter(|root| source_vfs::is_dir(&root)) {
        let mut found: Vec<PathBuf> = std::fs::read_dir(root)
            .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| source_vfs::is_file(&p) && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("bsa"))).collect())
            .unwrap_or_default();
        found.sort_by_key(|path| path.file_name().map(|n| n.to_string_lossy().to_lowercase()));
        archives.extend(found);
    }
    dedupe_paths(archives)
}

fn class_name_from_archive_member(member: &str) -> Option<(String, &'static str)> {
    let normalized = member.replace('\\', "/");
    let parts: Vec<&str> = normalized.trim_matches('/').split('/').filter(|part| !part.is_empty()).collect();
    let lowered: Vec<String> = parts.iter().map(|part| part.to_lowercase()).collect();
    let last = parts.last()?;
    let lower_last = last.to_lowercase();
    let (suffix, relative): (&'static str, &[&str]) = if lower_last.ends_with(".psc") {
        let prefix = [&["scripts", "source", "user"][..], &["scripts", "source"], &["source", "scripts"]]
            .into_iter()
            .find(|prefix| lowered.len() >= prefix.len() && lowered[..prefix.len()].iter().zip(prefix.iter()).all(|(a, b)| a == b))?;
        (".psc", &parts[prefix.len()..])
    } else if lower_last.ends_with(".pex") && lowered.first().map(String::as_str) == Some("scripts") {
        (".pex", &parts[1..])
    } else {
        return None;
    };
    let relative = trim_script_prefix(relative);
    let (last, init) = relative.split_last()?;
    let stem = &last[..last.len() - 4];
    let mut names: Vec<&str> = init.to_vec();
    names.push(stem);
    Some((names.join(":"), suffix))
}

type ArchiveIndexes = (HashMap<String, SourceCandidate>, HashMap<String, SourceCandidate>, Vec<String>);

fn build_archive_indexes(archives: &[PathBuf]) -> ArchiveIndexes {
    let (mut psc_index, mut pex_index, mut errors) = (HashMap::new(), HashMap::new(), Vec::new());
    for archive in archives {
        let members = match bsarchive_native::archive_api::list_archive_files(archive) {
            Ok(members) => members,
            Err(error) => {
                errors.push(format!("archive {}: could not list: {error}", archive.display()));
                continue;
            }
        };
        for member in members {
            let Some((class_name, suffix)) = class_name_from_archive_member(&member) else { continue };
            let candidate = SourceCandidate {
                origin: format!("archive-{}", &suffix[1..]),
                container: archive.clone(),
                member: Some(member.clone()),
                path: None,
            };
            let target = if suffix == ".psc" { &mut psc_index } else { &mut pex_index };
            target.entry(script_key(&class_name)).or_insert(candidate);
        }
    }
    (psc_index, pex_index, errors)
}

fn read_candidate(candidate: &SourceCandidate) -> Result<Vec<u8>, String> {
    if let Some(path) = &candidate.path {
        return source_vfs::read(path).map_err(|e| format!("{}: {e}", path.display()));
    }
    let member = candidate.member.as_deref().ok_or("archive candidate has no member")?;
    bsarchive_native::archive_api::extract_one_impl(&candidate.container, member)
        .map_err(|_| format!("could not extract {member} from {}", candidate.container.display()))
}

pub(crate) fn decode_psc(raw: &[u8]) -> String {
    let raw = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    match std::str::from_utf8(raw) {
        Ok(text) => text.to_string(),
        Err(_) => raw.iter().map(|b| cp1252_char(*b)).collect(),
    }
}

pub(crate) fn cp1252_char(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '\u{20AC}', '\u{81}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{8D}', '\u{017D}', '\u{8F}',
        '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{9D}', '\u{017E}', '\u{0178}',
    ];
    match byte {
        0x80..=0x9F => HIGH[usize::from(byte - 0x80)],
        other => char::from(other),
    }
}

fn parse_failure(label: &str, parsed: &papyrus_core::parser::ParseResult) -> String {
    let detail = parsed.errors.iter().map(|e| format!("line {}: {}", e.line, e.message)).collect::<Vec<_>>().join(", ");
    format!("{label}: {}", if detail.is_empty() { "no syntax tree" } else { &detail })
}

fn adapt_type_fields(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                match child {
                    Value::String(text) if TYPE_FIELDS.contains(&key.as_str()) => *text = skyrim_type_for_fo4(text),
                    other => adapt_type_fields(other),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(adapt_type_fields),
        _ => {}
    }
}

fn adapt_psc_source_for_fo4(source: &str) -> Result<String, String> {
    let parsed = papyrus_core::parser::parse_script(source);
    if parsed.ast.is_none() || !parsed.errors.is_empty() {
        return Err(parse_failure("PSC parse failed", &parsed));
    }
    let mut tree = serde_json::to_value(parsed.ast.as_ref().unwrap()).map_err(|e| e.to_string())?;
    adapt_type_fields(&mut tree);
    let adapted: ScriptNode = serde_json::from_value(tree).map_err(|e| e.to_string())?;
    Ok(papyrus_core::emitter::emit_script(&adapted))
}

fn decompile_for_fo4(pex_path: &Path) -> Result<String, String> {
    let pex = papyrus_core::pex::parse_pex_file(&pex_path.to_string_lossy())?;
    let type_aliases = type_names(&pex).into_iter().map(|name| (name.to_lowercase(), skyrim_type_for_fo4(&name))).collect();
    let options = DecompileOptions { type_aliases, drop_script_const: false, skip_internal_functions: true, fo4_api_compat: true, ..Default::default() };
    Ok(papyrus_core::emitter::emit_script(&decompile(&pex, &options)?))
}

fn validate_script_identity(class_name: &str, source: &str) -> Result<(), String> {
    let parsed = papyrus_core::parser::parse_script(source);
    let Some(ast) = parsed.ast.as_ref().filter(|_| parsed.errors.is_empty()) else {
        return Err(parse_failure("recovered PSC parse failed", &parsed));
    };
    if script_key(&ast.name) != script_key(class_name) {
        return Err(format!("recovered ScriptName {} does not match {}", py_repr(&ast.name), py_repr(class_name)));
    }
    Ok(())
}

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn recover_candidate(intent: &SkyrimScriptIntent, candidate: &SourceCandidate, work_dir: &Path) -> Result<(SkyrimPscSourceArtifact, SkyrimScriptReceipt), String> {
    let raw = read_candidate(candidate)?;
    let (source, adapters): (String, &[&str]) = if candidate.origin.ends_with("psc") {
        (adapt_psc_source_for_fo4(&decode_psc(&raw))?, &["skyrim-type-ast-v1"])
    } else {
        let pex_path = match &candidate.path {
            Some(path) => path.clone(),
            None => {
                let path = work_dir.join("pex").join(script_relative_path(&intent.class_name, ".pex"));
                crate::util::named_fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
                crate::util::named_fs::write(&path, &raw).map_err(|e| e.to_string())?;
                path
            }
        };
        (decompile_for_fo4(&pex_path)?, &["skyrim-type-map-v1", "fo4-api-compat-v1", "skip-internal-functions-v1"])
    };
    validate_script_identity(&intent.class_name, &source)?;
    let receipt = SkyrimScriptReceipt {
        class_name: intent.class_name.clone(),
        origin: candidate.origin.clone(),
        container: candidate.container.display().to_string(),
        member: candidate.member.clone(),
        input_sha256: sha256_hex(&raw),
        source_sha256: sha256_hex(source.as_bytes()),
        adapters: adapters.iter().map(|a| a.to_string()).collect(),
        fo4_validation: "compiled".into(),
    };
    let artifact = SkyrimPscSourceArtifact { class_name: intent.class_name.clone(), source, kind: intent.kind.clone(), required: intent.required };
    Ok((artifact, receipt))
}

fn validate_for_fo4(recovered: &[(SkyrimPscSourceArtifact, SkyrimScriptReceipt)], imports: &[PathBuf], flags: Option<&str>, work_dir: &Path) -> Vec<(SkyrimPscSourceArtifact, String)> {
    let source_root = work_dir.join("fo4-source");
    for (artifact, _) in recovered {
        let path = source_root.join(script_relative_path(&artifact.class_name, ".psc"));
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, &artifact.source);
    }
    let import_args: Vec<String> = dedupe_paths(std::iter::once(source_root.clone()).chain(imports.iter().cloned())).iter().map(|p| p.display().to_string()).collect();
    let mut failures = Vec::new();
    for (artifact, _) in recovered {
        let source_path = source_root.join(script_relative_path(&artifact.class_name, ".psc"));
        let result = papyrus_core::compiler::compile_source_with_path(&artifact.source, &import_args, Game::Fo4, flags, Some(&source_path.to_string_lossy()));
        if !result.ok || result.pex_bytes.is_none() {
            let diagnostics = result.diagnostics.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join(", ");
            failures.push((artifact.clone(), format!("FO4 validation failed: {}", if diagnostics.is_empty() { "compile failed" } else { &diagnostics })));
        }
    }
    failures
}

pub struct DiscoverOptions<'a> {
    pub source_data_dir: Option<&'a Path>,
    pub additional_source_asset_roots: &'a [PathBuf],
    pub source_archives: &'a [PathBuf],
    pub fo4_import_dirs: &'a [PathBuf],
    pub fo4_flags: Option<&'a str>,
    pub temp_root: Option<&'a Path>,
}

pub fn discover_skyrim_psc_artifacts(intents: &[SkyrimScriptIntent], options: &DiscoverOptions<'_>) -> SkyrimPapyrusProductionResult {
    let intent_errors = validate_intents(intents);
    if !intent_errors.is_empty() {
        return SkyrimPapyrusProductionResult { supported: false, artifacts: vec![], receipts: vec![], unsupported_reason: Some(intent_errors.join("; ")) };
    }

    let roots = dedupe_paths(options.source_data_dir.map(Path::to_path_buf).into_iter().chain(options.additional_source_asset_roots.iter().cloned()));
    let archives = discover_archives(&roots, options.source_archives);
    let loose_psc = build_loose_index(&roots, ".psc");
    let loose_pex = build_loose_index(&roots, ".pex");
    let (archive_psc, archive_pex, archive_errors) = build_archive_indexes(&archives);
    let mut recovered = Vec::new();
    let mut required_failures: Vec<String> = Vec::new();
    let mut optional_failure_keys: HashSet<String> = HashSet::new();

    if let Some(parent) = options.temp_root {
        let _ = std::fs::create_dir_all(parent);
    }
    let temp = match options.temp_root {
        Some(parent) => tempfile::Builder::new().prefix("skyrim-papyrus-").tempdir_in(parent),
        None => tempfile::Builder::new().prefix("skyrim-papyrus-").tempdir(),
    };
    let temp = match temp {
        Ok(temp) => temp,
        Err(error) => {
            return SkyrimPapyrusProductionResult { supported: false, artifacts: vec![], receipts: vec![], unsupported_reason: Some(error.to_string()) };
        }
    };
    let work_dir = temp.path();
    for intent in intents {
        let key = script_key(&intent.class_name);
        let candidate = loose_psc.get(&key).or_else(|| archive_psc.get(&key)).or_else(|| loose_pex.get(&key)).or_else(|| archive_pex.get(&key));
        let Some(candidate) = candidate else {
            let mut reason = "source PSC/PEX not found".to_string();
            if !archive_errors.is_empty() {
                reason += &format!(" ({})", archive_errors.join("; "));
            }
            if intent.required {
                required_failures.push(format!("{}: {reason}", intent.class_name));
            } else {
                optional_failure_keys.insert(key);
            }
            continue;
        };
        match recover_candidate(intent, candidate, work_dir) {
            Ok(pair) => recovered.push(pair),
            Err(error) => {
                if intent.required {
                    required_failures.push(format!("{}: {error}", intent.class_name));
                } else {
                    optional_failure_keys.insert(key);
                }
            }
        }
    }
    for (artifact, reason) in validate_for_fo4(&recovered, options.fo4_import_dirs, options.fo4_flags, work_dir) {
        if artifact.required {
            required_failures.push(format!("{}: {reason}", artifact.class_name));
        } else {
            optional_failure_keys.insert(script_key(&artifact.class_name));
        }
    }

    let successful: Vec<_> = recovered
        .into_iter()
        .filter(|(artifact, _)| {
            let lowered = artifact.class_name.to_lowercase();
            !optional_failure_keys.contains(&script_key(&artifact.class_name))
                && !required_failures.iter().any(|failure| failure.to_lowercase().starts_with(&format!("{lowered}:")))
        })
        .collect();
    let receipts: Vec<_> = successful.iter().map(|(_, receipt)| receipt.clone()).collect();
    if !required_failures.is_empty() {
        return SkyrimPapyrusProductionResult { supported: false, artifacts: vec![], receipts, unsupported_reason: Some(required_failures.join("; ")) };
    }
    SkyrimPapyrusProductionResult { supported: true, artifacts: successful.into_iter().map(|(artifact, _)| artifact).collect(), receipts, unsupported_reason: None }
}
