//! translate_v2 phase: the translate stage over the run ([`crate::translate_stage`]).

use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::run::{ConversionRun, TranslateStats};

pub struct TranslateV2Phase;

impl Phase for TranslateV2Phase {
    fn name(&self) -> &'static str {
        "translate_v2"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        log_translate_v2(ctx.run, "translate_v2 phase: run start");
        let stats = ctx.run.translate().map_err(|e| PhaseError::Internal(e.to_string()))?;
        log_translate_v2(ctx.run, "translate_v2 phase: run returned stats");
        let relocation_warnings = surface_relocation_warnings(ctx.run);
        log_translate_v2(ctx.run, "translate_v2 phase: relocation warnings surfaced");
        Ok(report_from_stats(stats, relocation_warnings))
    }
}

fn report_from_stats(stats: TranslateStats, relocation_warnings: u32) -> PhaseReport {
    PhaseReport {
        records_changed: stats.records_translated,
        records_vanilla_remapped: stats.records_vanilla_remapped,
        records_dropped: stats.records_dropped,
        records_deferred: stats.records_deferred,
        warnings: stats.records_failed + stats.warnings + relocation_warnings,
        ..Default::default()
    }
}

fn log_translate_v2(run: &ConversionRun, message: impl Into<String>) {
    let _ = run.event_tx.try_send(PhaseEvent::Log {
        phase: "translate_v2",
        level: LogLevel::Info,
        message: message.into(),
    });
}

/// Mirrors `phase::translate::surface_relocation_warnings`, tagging the events with this phase's name.
fn surface_relocation_warnings(run: &ConversionRun) -> u32 {
    for message in &run.relocation_warnings {
        let _ = run.event_tx.try_send(PhaseEvent::Log {
            phase: "translate_v2",
            level: LogLevel::Warn,
            message: message.clone(),
        });
    }
    run.relocation_warnings.len() as u32
}
