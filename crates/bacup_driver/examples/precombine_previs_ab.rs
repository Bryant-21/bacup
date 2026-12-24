//! Harness: Build Precombines + Generate Previs through the driver on a copy of a plugin.
//! `precombine_previs_ab <mod_root> <plugin name> <fo4 data> <extra loose root> <workers> <source game>`
//! env: PRECOMBINE_PREVIS_CELLS=<comma-separated hex FormIDs> (subset), GPU=1. Runs Write ESM at the end.
use std::path::PathBuf;
use std::time::Instant;

use bacup_driver::model::models::{ConversionContext, PluginPortRequest};
use bacup_driver::system::run_diagnostics::RunnerSink;
use bacup_driver::unified::context::UnifiedCtx;
use bacup_driver::unified::post::plugin_finalize::{FinalizeEnv, write_esm};
use bacup_driver::unified::post::precombine_previs::{build_precombines_with, generate_previs_with};
use bacup_driver::{FinalReport, LogLevel, PhaseProgress};
use conversion_native::run::RunConfig;
use conversion_native::game::Game;

struct Print;
impl RunnerSink for Print {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn emit_log(&self, level: LogLevel, message: &str) {
        println!("[{level:?}] {message}");
    }
    fn emit_status(&self, _: &str) {}
    fn emit_phase_start(&self, _: &PhaseProgress) {}
    fn emit_item_progress(&self, _: &PhaseProgress) {}
    fn emit_phase_complete(&self, _: &PhaseProgress) {}
    fn emit_complete(&self, _: &str, _: &FinalReport) {}
}

fn peak_working_set() -> usize {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    c.PeakWorkingSetSize
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mod_root = PathBuf::from(&a[0]);
    let source = Game::from_str(&a[5]).unwrap();
    let mut request = PluginPortRequest::new(source, Game::Fo4, Vec::new(), PathBuf::new());
    request.options.build_esp = true;
    request.options.build_precombines = true;
    request.options.generate_previs = true;
    request.options.conversion_workers = Some(a[4].parse().unwrap());
    request.options.previs_gpu = std::env::var_os("GPU").is_some();
    let cells = || -> Option<Vec<u32>> {
        let list = std::env::var("PRECOMBINE_PREVIS_CELLS").ok().filter(|v| !v.is_empty())?;
        Some(list.split(',').map(|id| u32::from_str_radix(id.trim(), 16).unwrap()).collect())
    };
    let conversion = ConversionContext {
        output_plugin_name: a[1].clone(),
        target_data_dir: Some(PathBuf::from(&a[2])),
        target_extracted_dir: Some(PathBuf::from(&a[3])),
        diagnostics_root: Some(mod_root.join("diag")),
        ..Default::default()
    };
    let ctx = UnifiedCtx::new(conversion, PathBuf::from("Source.esm"));
    let config = RunConfig::default();
    let env = FinalizeEnv { request: &request, ctx: &ctx, run_config: &config, nif_run: None, progress_label: None, sink_id: None, keep_lod_records: false };
    let runner = Print;
    let started = Instant::now();
    let state = build_precombines_with(&env, &runner, &mod_root, cells()).unwrap();
    let precombine_s = started.elapsed().as_secs_f64();
    let previs_started = Instant::now();
    generate_previs_with(&env, &runner, &mod_root, state, cells()).unwrap();
    let previs_s = previs_started.elapsed().as_secs_f64();
    let write_started = Instant::now();
    write_esm(&env, &runner, &mod_root).unwrap();
    let write_s = write_started.elapsed().as_secs_f64();
    println!(
        "PRECOMBINE_PREVIS precombine_s={precombine_s:.1} previs_s={previs_s:.1} write_s={write_s:.1} total_s={:.1} peak_ws_mb={}",
        started.elapsed().as_secs_f64(),
        peak_working_set() >> 20
    );
    for event in &ctx.timing.lock().unwrap().events {
        println!("PRECOMBINE_PREVIS_TIMING {} {}", event["name"].as_str().unwrap_or(""), event["elapsed_seconds"]);
    }
}
