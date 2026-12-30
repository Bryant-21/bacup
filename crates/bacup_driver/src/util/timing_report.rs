//! Ordered timing events for a conversion run, written as `conversion_timing.json`.

use std::io;
use std::path::Path;
use std::time::Instant;

use mk_core::py_json::dumps_indent2_sorted;
use serde_json::{Map, Value, json};

type MemorySink = Box<dyn FnMut(&str, &Value) + Send>;

pub struct TimingReport {
    pub started_at: Instant,
    pub events: Vec<Value>,
    memory_sink: Option<MemorySink>,
}

impl std::fmt::Debug for TimingReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TimingReport").field("events", &self.events.len()).finish_non_exhaustive()
    }
}

impl Default for TimingReport {
    fn default() -> Self {
        Self::new()
    }
}

impl TimingReport {
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            events: Vec::new(),
            memory_sink: None,
        }
    }

    pub fn set_memory_sink(&mut self, sink: impl FnMut(&str, &Value) + Send + 'static) {
        self.memory_sink = Some(Box::new(sink));
    }

    pub fn record(&mut self, name: &str, elapsed_seconds: f64, fields: &[(&str, Value)]) {
        let mut event = Map::new();
        event.insert("name".into(), json!(name));
        event.insert("elapsed_seconds".into(), json!(round6(elapsed_seconds)));
        for (key, value) in fields {
            event.insert((*key).to_string(), value.clone());
        }
        self.events.push(Value::Object(event));
        if let (Some(sink), Some(event)) = (self.memory_sink.as_mut(), self.events.last()) {
            sink(name, event);
        }
    }

    /// [`TimingReport::record`] without the memory-report mirror, for fine-grained sub-step rows
    /// (each mirrored row takes a full process snapshot).
    pub fn record_quiet(&mut self, name: &str, elapsed_seconds: f64, fields: &[(&str, Value)]) {
        let sink = self.memory_sink.take();
        self.record(name, elapsed_seconds, fields);
        self.memory_sink = sink;
    }

    /// `(name, seconds, seconds in sub-rows)` of every top-level row of at least `floor` seconds whose
    /// sub-rows (events naming it as `parent`) cover under 90% of it, largest uncovered time first:
    /// where a slow run has no breakdown. Pipeline spans (`scope: detail`) wrap phases instead of
    /// timing work, and `:budget` and `:sink` rows are summed over workers, so none of them counts.
    pub fn untimed(&self, floor: f64) -> Vec<(String, f64, f64)> {
        let seconds = |event: &Value| event["elapsed_seconds"].as_f64().unwrap_or(0.0);
        let is_wait = |event: &Value| {
            event["name"].as_str().is_some_and(|name| name.ends_with(":budget") || name.ends_with(":sink"))
        };
        // Folded from 0.0: an empty float `sum()` is -0.0, which prints as "-0%".
        let covered = |name: &str| -> f64 {
            self.events.iter().filter(|event| event["parent"] == name && !is_wait(event)).fold(0.0, |total, event| total + seconds(event))
        };
        let mut rows: Vec<(String, f64, f64)> = self
            .events
            .iter()
            .filter(|event| event["scope"] != "detail" && event["parent"].is_null() && !is_wait(event) && seconds(event) >= floor)
            .filter_map(|event| Some((event["name"].as_str()?.to_string(), seconds(event), covered(event["name"].as_str()?))))
            .filter(|(_, elapsed, covered)| *covered < 0.9 * elapsed)
            .collect();
        rows.sort_by(|a, b| (b.1 - b.2).total_cmp(&(a.1 - a.2)));
        rows
    }

    pub fn to_json(&self, total_elapsed_seconds: Option<f64>) -> Value {
        let mut payload = Map::new();
        payload.insert("events".into(), Value::Array(self.events.clone()));
        if let Some(total) = total_elapsed_seconds {
            payload.insert("total_elapsed_seconds".into(), json!(round6(total)));
        }
        Value::Object(payload)
    }

    /// Writes the report as indented JSON with sorted keys, creating parent directories.
    pub fn write_json(&self, path: &Path, total_elapsed_seconds: Option<f64>) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        let text = dumps_indent2_sorted(&self.to_json(total_elapsed_seconds)) + "\n";
        std::fs::write(path, text_mode(&text))
    }
}

/// CPython text-mode write: `\n` becomes `\r\n` on Windows.
pub(crate) fn text_mode(text: &str) -> String {
    if cfg!(windows) { text.replace('\n', "\r\n") } else { text.to_string() }
}

/// Rounds to six decimals the way Python's `round(x, 6)` does: through the exact decimal value.
fn round6(value: f64) -> f64 {
    format!("{value:.6}").parse().unwrap_or(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn writes_json_with_fields_and_total() {
        let dir = std::env::temp_dir().join(format!("b1b_timing_{}", std::process::id()));
        let path = dir.join("conversion_timing.json");
        let mut report = TimingReport::new();
        report.record(
            "apply_fixups",
            1.23456,
            &[("changed", json!(7)), ("path", json!("out"))],
        );
        report.write_json(&path, Some(2.0)).unwrap();

        let text = source_vfs::read_to_string(&path).unwrap();
        let payload: Value = serde_json::from_str(&text).unwrap();
        assert!(text.contains("\"name\": \"apply_fixups\""));
        assert!(text.contains("\"changed\": 7"));
        assert!(text.contains("\"total_elapsed_seconds\": 2.0"));
        assert_eq!(payload["events"][0]["path"], "out");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn top_level_rows_without_a_sub_step_breakdown_are_listed_largest_gap_first() {
        let mut report = TimingReport::new();
        report.record("nifs", 40.0, &[]);
        report.record("nifs:budget", 60.0, &[("parent", json!("nifs"))]);
        report.record("nifs:sink", 90.0, &[("parent", json!("nifs"))]);
        report.record("fixups", 50.0, &[]);
        report.record("fixup:a", 46.0, &[("parent", json!("fixups"))]);
        report.record("previs", 100.0, &[]);
        report.record("previs:solve", 30.0, &[("parent", json!("previs"))]);
        report.record("quick", 5.0, &[]);
        report.record("envelope", 500.0, &[("scope", json!("detail"))]);
        let untimed = report.untimed(30.0);
        assert_eq!(untimed, [("previs".to_string(), 100.0, 30.0), ("nifs".to_string(), 40.0, 0.0)]);
        assert!(untimed[1].2.is_sign_positive(), "an uncovered row reports 0, not -0");
    }

    #[test]
    fn mirrors_events_to_memory_sink() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut report = TimingReport::new();
        let sink_seen = Arc::clone(&seen);
        report.set_memory_sink(move |name, event| {
            sink_seen
                .lock()
                .unwrap()
                .push((name.to_string(), event.clone()));
        });

        report.record("phase", 0.5, &[("phase_name", json!("Build ESP"))]);

        assert_eq!(
            *seen.lock().unwrap(),
            [(
                "phase".to_string(),
                json!({"name": "phase", "elapsed_seconds": 0.5, "phase_name": "Build ESP"}),
            )]
        );
    }
}
