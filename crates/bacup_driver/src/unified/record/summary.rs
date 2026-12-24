use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use crate::model::models::{ConversionDecision, ConversionDecisionKind, ConversionSummary, RunResult};

const V2_SKIP_REASONS: [&str; 2] = ["v2_deferred", "fnv_legacy_scripting_deferred"];

/// Folds a per-plugin summary into the aggregate: counters add, flags OR, lists extend.
pub fn merge_summary(aggregate: &mut ConversionSummary, plugin: &ConversionSummary) {
    macro_rules! add {
        ($($field:ident),* $(,)?) => { $(aggregate.$field += plugin.$field;)* };
    }
    add!(
        records_translated,
        records_warnings,
        records_vanilla_remapped,
        records_new_allocated,
        nifs_base_game_skipped,
        textures_base_game_skipped,
        materials_base_game_skipped,
        havok_base_game_skipped,
        animations_base_game_skipped,
        audio_base_game_skipped,
        nifs_total,
        nifs_converted,
        nifs_failed,
        combo_nifs_skipped,
        textures_total,
        textures_converted,
        textures_failed,
        materials_total,
        materials_converted,
        materials_failed,
        havok_total,
        havok_converted,
        havok_remapped,
        havok_failed,
        animations_total,
        animations_converted,
        animations_failed,
        audio_total,
        audio_copied,
        audio_failed,
        scripts_flagged,
        formkeys_swept,
        formkeys_unresolved,
        validation_errors,
        validation_warnings,
    );
    aggregate.esp_built |= plugin.esp_built;
    aggregate.missing_nif_sources.extend(plugin.missing_nif_sources.iter().cloned());
    aggregate.fnv_translation_gaps.extend(plugin.fnv_translation_gaps.iter().cloned());
    aggregate.lip_regeneration_needed.extend(plugin.lip_regeneration_needed.iter().cloned());
    aggregate.fnv_condition_findings.extend(plugin.fnv_condition_findings.iter().cloned());
}

#[derive(Debug, Default)]
pub struct RunResultInputs<'a> {
    pub decisions: &'a [ConversionDecision],
    pub native_translate_stats: &'a Value,
    pub log_lines: &'a [String],
    pub face_failed_form_keys: &'a [String],
    pub face_degraded_form_keys: &'a [String],
    pub summary: Option<&'a ConversionSummary>,
}

pub fn merge_run_result(run_result: &mut RunResult, inputs: &RunResultInputs<'_>) {
    run_result.decisions.extend(inputs.decisions.iter().cloned());
    merge_counts(&mut run_result.skipped_counts, &count_v2_skips(inputs.decisions));
    merge_counts(&mut run_result.translated_counts, &translated_counts(inputs.native_translate_stats));
    extend_unique(&mut run_result.failed_nifs, failed_paths(inputs.log_lines, "NIF"));
    extend_unique(&mut run_result.failed_textures, failed_paths(inputs.log_lines, "Texture"));
    extend_unique(&mut run_result.failed_bgsms, failed_material_paths(inputs.log_lines));
    extend_unique(&mut run_result.failed_faces, inputs.face_failed_form_keys.to_vec());
    extend_unique(&mut run_result.degraded_faces, inputs.face_degraded_form_keys.to_vec());
    if let Some(summary) = inputs.summary {
        run_result.fnv_translation_gaps.extend(summary.fnv_translation_gaps.iter().cloned());
        extend_unique(&mut run_result.lip_regeneration_needed, summary.lip_regeneration_needed.clone());
        extend_unique(&mut run_result.fnv_condition_findings, summary.fnv_condition_findings.clone());
    }
}

pub fn count_v2_skips(decisions: &[ConversionDecision]) -> BTreeMap<String, u64> {
    let mut counts = BTreeMap::new();
    for decision in decisions {
        if decision.kind == ConversionDecisionKind::ExplicitDrop
            && V2_SKIP_REASONS.contains(&decision.reason.as_str())
            && !decision.record_type.is_empty()
        {
            *counts.entry(decision.record_type.clone()).or_insert(0) += 1;
        }
    }
    counts
}

/// Per-signature `translated` counts from the native stats' `by_signature` map; zero and malformed entries are skipped.
pub fn translated_counts(native_stats: &Value) -> BTreeMap<String, u64> {
    let Some(by_signature) = native_stats.get("by_signature").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    by_signature
        .iter()
        .filter_map(|(record_type, stats)| {
            let translated = stats.as_object()?.get("translated").map_or(Some(0), as_count)?;
            (translated > 0).then(|| (record_type.clone(), translated))
        })
        .collect()
}

fn as_count(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_f64().map(|f| f.max(0.0) as u64))
}

fn path_before_error(text: &str) -> &str {
    text.split(" -> ").next().unwrap_or(text)
}

fn path_through_extension<'a>(text: &'a str, extension: &str) -> &'a str {
    match text.to_ascii_lowercase().find(&extension.to_ascii_lowercase()) {
        Some(start) => &text[..start + extension.len()],
        None => path_before_error(text),
    }
}

fn is_bgsm_path(path: &str) -> bool {
    path.to_lowercase().contains(".bgsm")
}

/// Asset paths the log reports as missing or failed for `label` ("NIF" or "Texture").
pub fn failed_paths(log_lines: &[String], label: &str) -> Vec<String> {
    let not_found = [format!("[WARN] {label} not found: "), format!("[ERROR] {label} not found: ")];
    let failed_prefix = format!("[ERROR] {label} failed: ");
    let extension = if label == "NIF" { ".nif" } else { ".dds" };
    let mut failed = Vec::new();
    for line in log_lines {
        if let Some(rest) = not_found.iter().find_map(|p| line.strip_prefix(p.as_str())) {
            failed.push(path_through_extension(rest, extension).to_owned());
        } else if let Some(rest) = line.strip_prefix(failed_prefix.as_str()) {
            failed.push(path_before_error(rest).to_owned());
        } else if label == "NIF" {
            if let Some(rest) = line.strip_prefix("[ERROR] Gamebryo NIF failed ")
                && let Some((path, _)) = rest.split_once(": ")
            {
                failed.push(path.to_owned());
            } else if let Some(rest) = line.strip_prefix("[ERROR] convert_nifs failed ") {
                failed.push(path_through_extension(rest, ".nif").to_owned());
            }
        } else if label == "Texture" {
            const PREFIXES: [&str; 3] =
                ["[ERROR] texture task failed ", "[ERROR] texture job failed ", "[ERROR] texture group failed "];
            if let Some(rest) = PREFIXES.iter().find_map(|p| line.strip_prefix(p)) {
                failed.push(rest.to_owned());
            }
        }
    }
    failed
}

pub fn failed_material_paths(log_lines: &[String]) -> Vec<String> {
    const NOT_FOUND: [&str; 2] = ["[WARN] Material not found: ", "[ERROR] Material not found: "];
    let mut failed = Vec::new();
    for line in log_lines {
        if let Some(rest) = NOT_FOUND.iter().find_map(|p| line.strip_prefix(p)) {
            if is_bgsm_path(rest) {
                failed.push(rest.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("[ERROR] Material failed: ") {
            let path = path_before_error(rest);
            if is_bgsm_path(path) {
                failed.push(path.to_owned());
            }
        }
    }
    failed
}

pub fn merge_counts(target: &mut BTreeMap<String, u64>, counts: &BTreeMap<String, u64>) {
    for (key, count) in counts {
        *target.entry(key.clone()).or_insert(0) += count;
    }
}

pub fn extend_unique(target: &mut Vec<String>, paths: Vec<String>) {
    let mut seen: HashSet<String> = target.iter().cloned().collect();
    for path in paths {
        if seen.insert(path.clone()) {
            target.push(path);
        }
    }
}
