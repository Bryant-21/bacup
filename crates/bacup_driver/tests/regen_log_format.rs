//! bacup-regen's console and regen.log lines, pinned to lines of a recorded regen log.
//!
//! Deliberate differences from the recording: phase lines carry a run-wide `phase` index and a `phase_total` (the
//! recording has per-track numbers, 0 for asset and post phases), and phases that did work report real item counts
//! instead of 0/0. Everything else is verbatim.

use bacup_driver::api::{FinalReport, PhaseProgress, PhaseStatus};
use bacup_driver::cli::runner_line;
use bacup_driver::model::models::ConversionSummary;

fn progress(phase: i32, phase_total: i32, name: &str, done: u64, current: &str, status: PhaseStatus, elapsed: Option<f64>) -> PhaseProgress {
    PhaseProgress {
        phase,
        phase_total,
        phase_name: name.into(),
        total_items: done,
        completed_items: done,
        current_item: current.into(),
        status,
        error: None,
        elapsed_seconds: elapsed,
    }
}

#[test]
fn phase_lines_match_g2() {
    let cases = [
        (
            "09:57:15",
            "phase_start",
            progress(1, 77, "Translate Records", 0, "", PhaseStatus::Running, None),
            "  [09:57:15] [phase_start] PhaseProgress(phase=1, phase_total=77, phase_name='Translate Records', total_items=0, completed_items=0, current_item='', status='running', error=None, elapsed_seconds=None)",
        ),
        (
            "10:25:10",
            "phase_complete",
            progress(41, 77, "Finalize Plugin Records", 3, "", PhaseStatus::Completed, Some(87.36381689999689)),
            "  [10:25:10] [phase_complete] PhaseProgress(phase=41, phase_total=77, phase_name='Finalize Plugin Records', total_items=3, completed_items=3, current_item='', status='completed', error=None, elapsed_seconds=87.36381689999689)",
        ),
        (
            "10:55:59",
            "phase_complete",
            progress(43, 77, "Generate Previs", 1, "Stamping previs cells", PhaseStatus::Completed, Some(1426.511677100003)),
            "  [10:55:59] [phase_complete] PhaseProgress(phase=43, phase_total=77, phase_name='Generate Previs', total_items=1, completed_items=1, current_item='Stamping previs cells', status='completed', error=None, elapsed_seconds=1426.511677100003)",
        ),
        (
            "11:03:38",
            "phase_complete",
            progress(
                70,
                77,
                "Generate AnimTextData",
                1,
                "complete: wrote 6520 AnimTextData bucket file(s) in 209.6s",
                PhaseStatus::Completed,
                Some(215.45214609999675),
            ),
            "  [11:03:38] [phase_complete] PhaseProgress(phase=70, phase_total=77, phase_name='Generate AnimTextData', total_items=1, completed_items=1, current_item='complete: wrote 6520 AnimTextData bucket file(s) in 209.6s', status='completed', error=None, elapsed_seconds=215.45214609999675)",
        ),
        (
            "11:03:39",
            "phase_complete",
            progress(72, 77, "Emit Animation Bridge Catalog", 1, "", PhaseStatus::Completed, Some(0.0001565000056871213)),
            "  [11:03:39] [phase_complete] PhaseProgress(phase=72, phase_total=77, phase_name='Emit Animation Bridge Catalog', total_items=1, completed_items=1, current_item='', status='completed', error=None, elapsed_seconds=0.0001565000056871213)",
        ),
    ];
    for (stamp, kind, progress, expected) in cases {
        assert_eq!(runner_line(stamp, kind, &progress), expected);
    }
    // A whole float prints with ".0" and tiny ones in exponent form.
    let edge = progress(0, 0, "x", 0, "it's", PhaseStatus::Error, Some(2.0));
    assert!(edge.to_string().starts_with("PhaseProgress(phase=0, phase_total=0, phase_name='x'"));
    assert!(edge.to_string().ends_with("current_item=\"it's\", status='error', error=None, elapsed_seconds=2.0)"));
    let tiny = PhaseProgress { elapsed_seconds: Some(1.5e-5), error: Some("bad".into()), ..edge };
    assert!(tiny.to_string().ends_with("error='bad', elapsed_seconds=1.5e-05)"));
}

#[test]
fn complete_line_matches_g2() {
    let summary = ConversionSummary {
        records_translated: 1988979,
        records_warnings: 2210607,
        records_vanilla_remapped: 34217,
        nifs_base_game_skipped: 30614,
        textures_base_game_skipped: 602,
        havok_base_game_skipped: 9935,
        audio_base_game_skipped: 10553,
        nifs_total: 83510,
        nifs_converted: 54807,
        nifs_failed: 702,
        textures_total: 246959,
        textures_converted: 246357,
        materials_converted: 29727,
        materials_failed: 1,
        havok_total: 24279,
        havok_converted: 14344,
        audio_total: 169953,
        audio_copied: 146962,
        audio_failed: 1347,
        scripts_flagged: 86,
        esp_built: true,
        mod_path: r"D:\Mods".into(),
        ..Default::default()
    };
    let report = FinalReport { conversion_summary: Some(summary), ..Default::default() };
    assert_eq!(
        runner_line("11:06:27", "complete", format_args!(r"D:\Mods {report}")),
        r"  [11:06:27] [complete] D:\Mods ConversionSummary(records_translated=1988979, records_warnings=2210607, records_vanilla_remapped=34217, records_new_allocated=0, nifs_base_game_skipped=30614, textures_base_game_skipped=602, materials_base_game_skipped=0, havok_base_game_skipped=9935, animations_base_game_skipped=0, audio_base_game_skipped=10553, nifs_total=83510, nifs_converted=54807, nifs_failed=702, combo_nifs_skipped=0, textures_total=246959, textures_converted=246357, textures_failed=0, materials_total=0, materials_converted=29727, materials_failed=1, havok_total=24279, havok_converted=14344, havok_remapped=0, havok_failed=0, animations_total=0, animations_converted=0, animations_failed=0, audio_total=169953, audio_copied=146962, audio_failed=1347, scripts_flagged=86, formkeys_swept=0, formkeys_unresolved=0, validation_errors=0, validation_warnings=0, esp_built=True, mod_path='D:\\Mods', weapon_slot_records={}, fnv_translation_gaps=[], lip_regeneration_needed=[])"
    );
    let mut slots = ConversionSummary::default();
    slots.weapon_slot_records.insert(("Pistol".into(), 2), vec!["A".into(), "B".into()]);
    assert!(slots.to_string().contains("weapon_slot_records={('Pistol', 2): ['A', 'B']}"));
}
