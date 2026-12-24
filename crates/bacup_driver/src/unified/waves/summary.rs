use serde_json::Value;

use crate::model::models::{ConversionSummary, RunResult};
use crate::unified::record::summary::{extend_unique, failed_material_paths, failed_paths};

/// Null, missing and unparsable values count as 0.
pub fn json_int(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

fn count(value: Option<&Value>) -> u64 {
    json_int(value).max(0) as u64
}

pub fn merge_asset_planning_summary(aggregate: &mut ConversionSummary, planning: &ConversionSummary) {
    aggregate.nifs_total += planning.nifs_total;
    aggregate.nifs_base_game_skipped += planning.nifs_base_game_skipped;
    aggregate.nifs_failed += planning.nifs_failed;
    aggregate.missing_nif_sources.extend(planning.missing_nif_sources.iter().cloned());
    aggregate.textures_total += planning.textures_total;
    aggregate.textures_base_game_skipped += planning.textures_base_game_skipped;
    aggregate.textures_failed += planning.textures_failed;
    aggregate.materials_total += planning.materials_total;
    aggregate.materials_base_game_skipped += planning.materials_base_game_skipped;
    aggregate.materials_failed += planning.materials_failed;
    aggregate.havok_total += planning.havok_total;
    aggregate.havok_base_game_skipped += planning.havok_base_game_skipped;
    aggregate.havok_failed += planning.havok_failed;
    aggregate.animations_total += planning.animations_total;
    aggregate.animations_base_game_skipped += planning.animations_base_game_skipped;
    aggregate.animations_failed += planning.animations_failed;
    aggregate.audio_total += planning.audio_total;
    aggregate.audio_base_game_skipped += planning.audio_base_game_skipped;
    aggregate.audio_failed += planning.audio_failed;
}

/// Unknown phases are ignored.
pub fn merge_wave_report_into_summary(summary: &mut ConversionSummary, phase: &str, report: &Value) {
    let written = count(report.get("assets_written"));
    let dropped = count(report.get("records_dropped"));
    let failed = count(report.get("items_failed"));
    match phase {
        "copy_sounds" => {
            summary.audio_copied += written;
            summary.audio_base_game_skipped += dropped;
            summary.audio_failed += failed;
        }
        "convert_havok" => {
            summary.havok_total += written + failed + dropped;
            summary.havok_converted += written;
            summary.havok_base_game_skipped += dropped;
            summary.havok_failed += failed;
        }
        "convert_nifs_v2" | "convert_gamebryo_nifs" => {
            summary.nifs_converted += written;
            summary.nifs_failed += failed;
        }
        "convert_textures_v2" => {
            summary.textures_total += written + failed + dropped;
            summary.textures_converted += written;
            summary.textures_failed += failed;
            summary.textures_base_game_skipped += dropped;
        }
        "convert_materials_v2" => {
            summary.materials_converted += written;
            summary.materials_failed += failed;
        }
        "convert_legacy_weapon_animations" | "convert_legacy_weapon_parts" | "convert_skyrim_weapon_animations" | "convert_oblivion_weapon_animations" | "convert_starfield_weapon_animations" => {
            summary.animations_converted += written;
            summary.animations_failed += failed;
        }
        "postprocess_havok_assets" => summary.havok_failed += failed,
        _ => {}
    }
}

pub fn merge_asset_failure_logs(run_result: &mut RunResult, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    extend_unique(&mut run_result.failed_nifs, failed_paths(lines, "NIF"));
    extend_unique(&mut run_result.failed_textures, failed_paths(lines, "Texture"));
    extend_unique(&mut run_result.failed_bgsms, failed_material_paths(lines));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::models::{CoverageReport, render_coverage_report};
    use crate::unified::record::summary::merge_summary;

    #[test]
    fn report_distinguishes_missing_nif_sources_from_worker_failures() {
        let mut asset_summary = ConversionSummary::default();
        let planning = ConversionSummary {
            nifs_failed: 2,
            missing_nif_sources: ["Missing/Foo.NIF".into(), r"missing\foo.nif".into()].into(),
            ..Default::default()
        };
        merge_asset_planning_summary(&mut asset_summary, &planning);
        merge_wave_report_into_summary(&mut asset_summary, "convert_gamebryo_nifs", &serde_json::json!({ "items_failed": 1 }));
        let mut combined = ConversionSummary::default();
        merge_summary(&mut combined, &asset_summary);
        let mut result = RunResult::default();
        let error = "[ERROR] Gamebryo NIF failed broken.nifs/floor.nif: invalid data: bad header".to_owned();
        merge_asset_failure_logs(&mut result, &[error.clone(), error, "[ERROR] 2 additional Gamebryo NIF failures".into()]);
        let report = render_coverage_report(&CoverageReport {
            decisions: &[],
            translated_counts: &result.translated_counts,
            skipped_counts: &result.skipped_counts,
            failed_nifs: &result.failed_nifs,
            failed_textures: &[],
            failed_bgsms: &[],
            creature_coverages: &[],
            condition_findings: &[],
            asset_summary: Some(&combined),
        });
        assert_eq!(combined.nifs_failed, 3);
        assert!(report.contains("### Missing source files\n\n- Missing/Foo.NIF\n\n### Conversion failures\n\n- broken.nifs/floor.nif\n\n## Failed textures"));
    }
}
