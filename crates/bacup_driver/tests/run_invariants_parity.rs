//! Against recorded goldens (`data/parity/b1/c/*.json`); skipped unless `MK_PARITY_DIR` names `data/parity`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bacup_driver::system::invariants::{BgsmCastShadows, check_run_invariants};
use bacup_driver::system::memory_report::{Clock, Fields, MemoryReport, SnapshotProvider};
use serde_json::{Value, json};

fn golden(name: &str) -> Option<Value> {
    let Some(dir) = std::env::var_os("MK_PARITY_DIR") else {
        eprintln!("skipped {name}: MK_PARITY_DIR is not set");
        return None;
    };
    let path = PathBuf::from(dir).join("b1").join("c").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    Some(serde_json::from_str(&text).expect("golden is JSON"))
}

#[test]
fn memory_report_json_and_markdown_match_baseline() {
    let Some(g) = golden("memory_report.json") else { return };
    let script: Vec<(u64, u64)> = g["script"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row[0].as_f64().unwrap() as u64, row[1].as_f64().unwrap() as u64))
        .collect();
    let rows = Mutex::new(script.into_iter());
    let provider: SnapshotProvider = Arc::new(move || {
        let (proc, child) = rows.lock().unwrap().next().expect("script exhausted");
        let mut f = Fields::new();
        f.insert("available".into(), json!(true));
        f.insert("process_rss_bytes".into(), json!(proc));
        f.insert("process_vms_bytes".into(), json!(proc * 2));
        f.insert("child_rss_bytes".into(), json!(child));
        f.insert("child_vms_bytes".into(), json!(child * 2));
        f.insert("child_count".into(), json!(u64::from(child != 0)));
        f.insert("total_rss_bytes".into(), json!(proc + child));
        f.insert("total_vms_bytes".into(), json!((proc + child) * 2));
        f.insert("system_available_bytes".into(), json!(8u64 << 30));
        f.insert("system_used_percent".into(), json!(50.5));
        Ok(f)
    });
    let now = Arc::new(Mutex::new(0.0f64));
    let clock_now = Arc::clone(&now);
    let clock: Clock = Arc::new(move || *clock_now.lock().unwrap());
    let set = |v: f64| *now.lock().unwrap() = v;

    let report = MemoryReport::with(2.0, Some(provider), clock);
    report.record_event("before", Fields::new());
    set(0.1234567);
    let mut stage_fields = Fields::new();
    stage_fields.insert("phase".into(), json!(2));
    report.scoped_stage("phase:A | pipe", stage_fields, || {
        set(1.5);
        let mut fields = Fields::new();
        fields.insert("note".into(), json!("x"));
        report.record_event("during", fields);
    });
    set(2.0);
    report.record_timing_event("tim", &json!({"name": "tim", "elapsed_seconds": 0.5, "n": 3}));
    set(2.5);
    report.mark("after repair");
    set(3.0);
    report.record_sample();

    let dir = tempfile::tempdir().unwrap();
    let (jp, mp) = (dir.path().join("m.json"), dir.path().join("m.md"));
    report.write_json(&jp, Some(3.0)).unwrap();
    report.write_markdown(&mp, Some(3.0)).unwrap();
    let text_mode = |golden: &str| golden.replace("\r\n", "\n").replace('\n', if cfg!(windows) { "\r\n" } else { "\n" });
    assert_eq!(std::fs::read(&jp).unwrap(), text_mode(g["json"].as_str().unwrap()).into_bytes());
    assert_eq!(std::fs::read(&mp).unwrap(), text_mode(g["md"].as_str().unwrap()).into_bytes());
}

struct Never;
impl BgsmCastShadows for Never {
    fn cast_shadows(&self, _: &[u8]) -> Result<bool, String> {
        Ok(true)
    }
}

#[test]
fn invariant_failures_match_baseline() {
    let Some(g) = golden("invariants.json") else { return };
    let dir = tempfile::tempdir().unwrap();
    for rel in [
        "Other.esp",
        ".hidden.esm",
        "SeventySix.esm",
        "data/Meshes/seventysix/a.nif",
        "data/Meshes/Allowed/b.nif",
        "data/Textures/SEVENTYSIX/t.dds",
        "data/Sound/ok/s.wav",
    ] {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }
    let result = check_run_invariants(
        dir.path(),
        &["SeventySix.esm".into(), "Missing.esm".into()],
        "SeventySix",
        &["Allowed".into()],
        1,
        &Never,
    );
    let root = dir.path().to_string_lossy().replace('\\', "/");
    let mut failures: Vec<String> = result.failures.iter().map(|f| f.replace('\\', "/").replace(&root, "<root>")).collect();
    failures.sort();
    assert_eq!(result.ok, g["ok"].as_bool().unwrap());
    let want: Vec<String> = g["failures"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    assert_eq!(failures, want);
}
