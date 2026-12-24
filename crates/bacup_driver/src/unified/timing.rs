use serde_json::{Value, json};

use crate::system::memory_report::Fields;
use crate::unified::context::UnifiedCtx;

// mimalloc keeps freed pages cached, so boundaries that free gigabytes only show in RSS once trimmed.
const TRIM_AFTER_MARKS: &[&str] = &[
    "after:masters_open",
    "after:collect_assets",
    "after:translate",
    "after:early_source_close",
    "after:repair",
    "after:masters_early_close",
    "after:masters_close",
];

pub fn record_timing(ctx: &UnifiedCtx, name: &str, elapsed_seconds: f64, fields: &[(&str, Value)]) {
    let mut timing = ctx.timing.lock().unwrap_or_else(|e| e.into_inner());
    let is_detail = fields.iter().any(|(key, value)| *key == "scope" && value == "detail");
    let has_offset = fields.iter().any(|(key, _)| *key == "offset_seconds");
    if is_detail && !has_offset {
        let offset = (timing.started_at.elapsed().as_secs_f64() - elapsed_seconds).max(0.0);
        let mut all = fields.to_vec();
        all.push(("offset_seconds", json!(offset)));
        timing.record(name, elapsed_seconds, &all);
    } else {
        timing.record(name, elapsed_seconds, fields);
    }
}

/// Recorded without the memory mirror: the rows are many and small.
pub fn record_timing_rows(ctx: &UnifiedCtx, rows: Vec<conversion_native::phase::TimingRow>) {
    if rows.is_empty() {
        return;
    }
    let mut timing = ctx.timing.lock().unwrap_or_else(|e| e.into_inner());
    for row in rows {
        let fields: Vec<(&str, Value)> = row.fields.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        timing.record_quiet(&row.name, row.elapsed_seconds, &fields);
    }
}

pub fn memory_stage<T>(ctx: &UnifiedCtx, stage: &str, body: impl FnOnce() -> T) -> T {
    match &ctx.memory {
        Some(memory) => memory.scoped_stage(stage, Fields::new(), body),
        None => body(),
    }
}

pub fn memory_mark(ctx: &UnifiedCtx, label: &str) {
    if let Some(memory) = &ctx.memory {
        memory.mark(label);
    }
    if TRIM_AFTER_MARKS.contains(&label) {
        esp_authoring_core::trim_allocator();
    }
}
