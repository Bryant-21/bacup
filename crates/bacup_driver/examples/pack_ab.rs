//! Pack harness: one producer pass over a loose corpus through the run's sink, then the pack join. `old` = no
//! spill, direct pack from the loose tree; `new` = spill mode (`--plan-order` copies payloads in record order).
//!
//! `pack_ab <old|new> <mod_root> <out_dir> <workers> [--plan-order] [--max-mib N] [--all] [--keep-loose]` prints one JSON line.
//! Producers write every file except `vis/` and `meshes/precombined/` (post-stage outputs that do not go through
//! the sink yet); then every 500th texture is overwritten loose with its neighbour's bytes (a later stage
//! rewriting a file the spill already holds).

use std::fs;
use std::path::Path;
use std::time::Instant;

use bacup_driver::unified::pack::{FinalizeConfig, finalize_sinks, inventory_packable_entries};
use conversion_native::api::sinks::{SinkConfig, create_sink, drop_sink};
use rayon::prelude::*;

/// User + kernel seconds of this process (wall time is noise on a shared machine).
#[cfg(windows)]
fn cpu_secs() -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) as f64 / 1e7;
    unsafe {
        let mut times: [FILETIME; 4] = std::mem::zeroed();
        let [creation, exit, kernel, user] = &mut times;
        GetProcessTimes(GetCurrentProcess(), creation, exit, kernel, user);
        ticks(times[2]) + ticks(times[3])
    }
}

#[cfg(not(windows))]
fn cpu_secs() -> f64 {
    0.0
}

#[cfg(windows)]
fn io_and_peak() -> (u64, u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessIoCounters, IO_COUNTERS};
    unsafe {
        let mut io: IO_COUNTERS = std::mem::zeroed();
        GetProcessIoCounters(GetCurrentProcess(), &mut io);
        let mut memory: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        GetProcessMemoryInfo(GetCurrentProcess(), &mut memory, size_of::<PROCESS_MEMORY_COUNTERS>() as u32);
        (io.ReadTransferCount, io.WriteTransferCount, memory.PeakWorkingSetSize as u64)
    }
}

#[cfg(not(windows))]
fn io_and_peak() -> (u64, u64, u64) {
    (0, 0, 0)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, mode, mod_root, out, workers, ..] = &args[..] else {
        panic!("usage: pack_ab <old|new> <mod_root> <out_dir> <workers> [--plan-order]")
    };
    let spill = mode == "new";
    let plan_order = args.iter().any(|arg| arg == "--plan-order");
    // `--all`: post-stage outputs go through the sink too (the state once those stages write through it).
    let all_produced = args.iter().any(|arg| arg == "--all");
    // `--max-mib N` shrinks the shard cap so one family splits into several archives.
    let max_bytes = args.iter().position(|arg| arg == "--max-mib").map(|at| args[at + 1].parse::<u64>().unwrap() << 20);
    // `--keep-loose`: nothing is written into `mod_root` (a real or hard-linked tree). Producers
    // register the loose files with the spill instead of rewriting them, and no texture is overwritten.
    let keep_loose = args.iter().any(|arg| arg == "--keep-loose");
    let (mod_root, out) = (Path::new(mod_root), Path::new(out));
    let workers: usize = workers.parse().unwrap();
    let _ = fs::remove_dir_all(out);
    fs::create_dir_all(out).unwrap();

    let sink = create_sink(SinkConfig {
        mod_root: mod_root.to_path_buf(),
        emit_loose: true,
        enable_ba2: spill,
        spill_dir: Some(out.join("_sink_spills")),
        stream_archives: None,
        lz4_frames: false,
        asset_cache: regen_core::CacheMode::Off,
    })
    .unwrap();
    let set = conversion_native::sinks::sink_handle(sink).unwrap();
    let entries = inventory_packable_entries(mod_root).unwrap();
    let produced: Vec<_> = entries
        .iter()
        .filter(|entry| {
            let rel = entry.relative_path.replace('\\', "/").to_lowercase();
            all_produced || (!rel.starts_with("vis/") && !rel.starts_with("meshes/precombined/"))
        })
        .collect();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(workers).build().unwrap();

    let started = Instant::now();
    let cpu_started = cpu_secs();
    pool.install(|| {
        produced.par_iter().for_each(|entry| {
            if keep_loose {
                set.add_existing_file(&entry.relative_path, &entry.source_path).unwrap();
                return;
            }
            let bytes = fs::read(&entry.source_path).unwrap();
            set.write_asset(&entry.relative_path, &bytes).unwrap();
        })
    });
    let producer_secs = started.elapsed().as_secs_f64();
    let producer_cpu = cpu_secs() - cpu_started;
    let mut textures: Vec<_> =
        entries.iter().filter(|entry| entry.relative_path.to_lowercase().starts_with("textures/")).collect();
    textures.sort_by_key(|entry| entry.relative_path.to_lowercase());
    let mut rewritten = 0;
    for pair in textures.chunks(500).filter(|_| !keep_loose) {
        if let [target, neighbour, ..] = pair {
            fs::write(&target.source_path, fs::read(&neighbour.source_path).unwrap()).unwrap();
            rewritten += 1;
        }
    }
    let spill_bytes: u64 = ["GNRL.spill", "DX10.spill"]
        .iter()
        .filter_map(|name| fs::metadata(out.join("_sink_spills").join(name)).ok())
        .map(|metadata| metadata.len())
        .sum();

    let cfg = FinalizeConfig {
        archive_output_dir: Some(out.join("archives")),
        direct_pack_textures: !spill,
        direct_pack_all: !spill,
        texture_pack_workers: Some(workers),
        reconcile_workers: Some(workers),
        archive_max_bytes: max_bytes.unwrap_or(FinalizeConfig::default().archive_max_bytes),
        plan_order_payloads: plan_order,
        ..FinalizeConfig::default()
    };
    let (read_before, write_before, _) = io_and_peak();
    let started = Instant::now();
    let cpu_started = cpu_secs();
    let mut events = Vec::new();
    finalize_sinks(sink, mod_root, "SeventySix", &cfg, &mut |event| {
        events.push(format!("{:.1}s {}", started.elapsed().as_secs_f64(), event.message));
        true
    })
    .unwrap();
    let pack_secs = started.elapsed().as_secs_f64();
    let pack_cpu = cpu_secs() - cpu_started;
    let (read_after, write_after, peak) = io_and_peak();
    drop_sink(sink).unwrap();
    println!(
        "{}",
        serde_json::json!({
            "mode": mode, "plan_order": plan_order, "workers": workers, "files": entries.len(),
            "loose_bytes": entries.iter().map(|entry| entry.size).sum::<u64>(),
            "produced": produced.len(), "rewritten": rewritten, "spill_bytes": spill_bytes,
            "producer_secs": producer_secs, "pack_secs": pack_secs, "producer_cpu": producer_cpu, "pack_cpu": pack_cpu,
            "pack_read_bytes": read_after - read_before, "pack_write_bytes": write_after - write_before,
            "peak_working_set": peak, "events": events,
        })
    );
}
