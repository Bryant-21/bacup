//! Report-only collision validation over the converted NIFs: every `bhkPhysicsSystem`/`bhkRagdollSystem` blob goes
//! through the havok validator and findings land in `report.jsonl` + `summary.txt`. Nothing here fails the run.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use nif_core_native::model::{NifBlock, NifFile, NifValue};
use serde_json::{Map, Value, json};
use walkdir::WalkDir;

use crate::api::LogLevel;
use crate::unified::events::Runner;

const COLLISION_BLOCK_TYPES: [&str; 2] = ["bhkPhysicsSystem", "bhkRagdollSystem"];
const DEFAULT_INVARIANTS: &str = include_str!("../../../../../creation-lib-rs/crates/nif_core/resources/collision_invariants.json");

type Finding = Map<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollisionSummary {
    pub errors: usize,
    pub warnings: usize,
    /// Rule ids in first-seen order.
    pub by_rule: Vec<(String, usize)>,
    pub nifs: usize,
    pub blobs: usize,
    pub workers: usize,
}

/// `<mod>/data/Meshes`, falling back to `meshes` when only that exists.
pub fn collision_meshes_root(mod_root: &Path) -> PathBuf {
    let upper = mod_root.join("data").join("Meshes");
    let lower = mod_root.join("data").join("meshes");
    if !source_vfs::is_dir(&upper) && source_vfs::is_dir(&lower) { lower } else { upper }
}

pub fn default_worker_count() -> usize {
    (std::thread::available_parallelism().map_or(2, |n| n.get()) / 2).max(1)
}

fn finding(nif: &str, rule_id: &str, message: String, block_index: Option<usize>) -> Finding {
    let mut f = Finding::new();
    f.insert("nif".into(), json!(nif));
    if let Some(index) = block_index {
        f.insert("block_index".into(), json!(index));
    }
    f.insert("rule_id".into(), json!(rule_id));
    f.insert("severity".into(), json!("error"));
    f.insert("message".into(), json!(message));
    f
}

fn blob_from_block(block: &NifBlock) -> Vec<u8> {
    let Some(NifValue::Struct(binary)) = block.get_field("Binary Data") else { return Vec::new() };
    match binary.get("Data") {
        Some(NifValue::Bytes(bytes)) => bytes.clone(),
        Some(NifValue::Array(values)) => values.iter().map(|v| (v.as_i64() & 0xFF) as u8).collect(),
        _ => Vec::new(),
    }
}

fn validate_one_nif(root: &Path, path: &Path, invariants: &str) -> (Vec<Finding>, usize) {
    let rel = path
        .strip_prefix(root)
        .map(|p| p.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
        .unwrap_or_else(|_| path.display().to_string());
    let parsed = source_vfs::read(path)
        .map_err(|e| e.to_string())
        .and_then(|bytes| NifFile::from_bytes_raw_arrays(&bytes, Some(path.to_path_buf())).map_err(|e| e.to_string()));
    let nif = match parsed {
        Ok(nif) => nif,
        Err(message) => return (vec![finding(&rel, "nif_parse_error", message, None)], 0),
    };
    let mut findings = Vec::new();
    let mut blob_count = 0;
    for (block_index, block) in nif.blocks.iter().enumerate() {
        if !COLLISION_BLOCK_TYPES.contains(&block.type_name.as_str()) {
            continue;
        }
        let blob = blob_from_block(block);
        if blob.is_empty() {
            continue;
        }
        blob_count += 1;
        let validated = std::panic::catch_unwind(|| havok_native::api::validate_collision_blob(&blob, invariants))
            .unwrap_or_else(|_| Err(havok_native::error::HavokError::InvalidInput("validator panicked".into())))
            .map_err(|e| e.to_string())
            .and_then(|raw| serde_json::from_str::<Vec<Finding>>(&raw).map_err(|e| e.to_string()));
        match validated {
            Ok(violations) => findings.extend(violations.into_iter().map(|mut violation| {
                violation.insert("nif".into(), json!(rel));
                violation.insert("block_index".into(), json!(block_index));
                violation
            })),
            Err(message) => findings.push(finding(&rel, "validator_error", message, Some(block_index))),
        }
    }
    (findings, blob_count)
}

/// Case-insensitive `*.nif` match, in component-wise case-folded order (Windows path order).
fn nif_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<(Vec<String>, PathBuf)> = WalkDir::new(root)
        .into_iter()
        .flatten()
        .filter(|entry| {
            entry.file_type().is_file() && entry.path().extension().is_some_and(|ext| ext.eq_ignore_ascii_case("nif"))
        })
        .map(|entry| {
            let key = entry
                .path()
                .strip_prefix(root)
                .map(|rel| rel.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect())
                .unwrap_or_default();
            (key, entry.into_path())
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.into_iter().map(|(_, path)| path).collect()
}

fn summarize(findings: &[Finding]) -> (usize, usize, Vec<(String, usize)>) {
    let mut by_rule: Vec<(String, usize)> = Vec::new();
    let (mut errors, mut warnings) = (0, 0);
    for f in findings {
        let rule = match f.get("rule_id") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => "None".to_string(),
            Some(other) => other.to_string(),
        };
        match by_rule.iter_mut().find(|(r, _)| *r == rule) {
            Some((_, n)) => *n += 1,
            None => by_rule.push((rule, 1)),
        }
        match f.get("severity").and_then(Value::as_str) {
            Some("error") => errors += 1,
            Some("warning") => warnings += 1,
            _ => {}
        }
    }
    (errors, warnings, by_rule)
}

pub fn validate_collision_root(
    meshes_root: &Path,
    report_dir: Option<&Path>,
    workers: Option<usize>,
) -> std::io::Result<CollisionSummary> {
    let workers = workers.map_or_else(default_worker_count, |w| w.max(1));
    let files = nif_files(meshes_root);
    let nifs = files.len();
    let mut results: Vec<(Vec<Finding>, usize)> = Vec::with_capacity(nifs);
    if workers == 1 || nifs <= 1 {
        results.extend(files.iter().map(|path| validate_one_nif(meshes_root, path, DEFAULT_INVARIANTS)));
    } else {
        let slots: Vec<Mutex<Option<(Vec<Finding>, usize)>>> = files.iter().map(|_| Mutex::new(None)).collect();
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..workers.min(nifs) {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(path) = files.get(index) else { return };
                        let result = validate_one_nif(meshes_root, path, DEFAULT_INVARIANTS);
                        *slots[index].lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
                    }
                });
            }
        });
        results.extend(slots.into_iter().filter_map(|slot| slot.into_inner().unwrap_or_else(|e| e.into_inner())));
    }
    let blobs = results.iter().map(|(_, blobs)| blobs).sum();
    let findings: Vec<Finding> = results.into_iter().flat_map(|(findings, _)| findings).collect();
    let (errors, warnings, by_rule) = summarize(&findings);
    let summary = CollisionSummary { errors, warnings, by_rule, nifs, blobs, workers };
    if let Some(dir) = report_dir {
        write_report(dir, &findings, &summary)?;
    }
    Ok(summary)
}

fn write_report(dir: &Path, findings: &[Finding], summary: &CollisionSummary) -> std::io::Result<()> {
    crate::util::named_fs::create_dir_all(dir)?;
    let newline = if cfg!(windows) { "\r\n" } else { "\n" };
    let mut report = String::new();
    for f in findings {
        report.push_str(&python_json(&Value::Object(f.clone()), true, None));
        report.push_str(newline);
    }
    crate::util::named_fs::write(dir.join("report.jsonl"), report)?;
    let by_rule: Map<String, Value> = summary.by_rule.iter().map(|(rule, n)| (rule.clone(), json!(n))).collect();
    let value = json!({
        "errors": summary.errors,
        "warnings": summary.warnings,
        "by_rule": by_rule,
        "nifs": summary.nifs,
        "blobs": summary.blobs,
        "workers": summary.workers,
    });
    let text = python_json(&value, false, Some(2)).replace('\n', newline);
    std::fs::write(dir.join("summary.txt"), text)
}

fn python_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7f => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `json.dumps(value, sort_keys=..., indent=...)` for the value kinds the validator produces (ensure_ascii, `", "` / `": "`).
pub fn python_json(value: &Value, sort_keys: bool, indent: Option<usize>) -> String {
    fn go(out: &mut String, value: &Value, sort_keys: bool, indent: Option<usize>, depth: usize) {
        let newline = |out: &mut String, depth: usize| {
            out.push('\n');
            out.push_str(&" ".repeat(indent.unwrap_or(0) * depth));
        };
        let separator = if indent.is_some() { "," } else { ", " };
        match value {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) => out.push_str(&n.to_string()),
            Value::String(s) => python_string(out, s),
            Value::Array(items) if items.is_empty() => out.push_str("[]"),
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(separator);
                    }
                    if indent.is_some() {
                        newline(out, depth + 1);
                    }
                    go(out, item, sort_keys, indent, depth + 1);
                }
                if indent.is_some() {
                    newline(out, depth);
                }
                out.push(']');
            }
            Value::Object(map) if map.is_empty() => out.push_str("{}"),
            Value::Object(map) => {
                let mut entries: Vec<_> = map.iter().collect();
                if sort_keys {
                    entries.sort_by(|a, b| a.0.cmp(b.0));
                }
                out.push('{');
                for (i, (key, item)) in entries.into_iter().enumerate() {
                    if i > 0 {
                        out.push_str(separator);
                    }
                    if indent.is_some() {
                        newline(out, depth + 1);
                    }
                    python_string(out, key);
                    out.push_str(": ");
                    go(out, item, sort_keys, indent, depth + 1);
                }
                if indent.is_some() {
                    newline(out, depth);
                }
                out.push('}');
            }
        }
    }
    let mut out = String::new();
    go(&mut out, value, sort_keys, indent, 0);
    out
}

/// Logs the outcome and never fails the run.
pub fn run_collision_validation(meshes_root: &Path, report_dir: &Path, runner: &Runner, workers: Option<usize>) {
    match validate_collision_root(meshes_root, Some(report_dir), workers) {
        Ok(s) => runner.emit_log(
            LogLevel::Info,
            &format!(
                "collision validation: {} NIFs / {} blobs / {} errors / {} warnings ({} workers, report: {})",
                s.nifs,
                s.blobs,
                s.errors,
                s.warnings,
                s.workers,
                report_dir.display()
            ),
        ),
        Err(error) => runner.emit_log(LogLevel::Warn, &format!("collision validation skipped: {error}")),
    }
}
