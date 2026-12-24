//! RAM-aware worker-count recommendation: capped by half the logical CPUs and by estimated RAM headroom.

use std::sync::OnceLock;

use sysinfo::System;

/// Resident pipeline base before any asset workers.
const BASE_RESERVE_GB: f64 = 8.0;
const PER_WORKER_GB: f64 = 2.0;

#[derive(Clone, Debug, PartialEq)]
pub struct WorkerRecommendation {
    pub recommended: usize,
    pub total_ram_gb: f64,
    pub cpu_count: usize,
    pub note: String,
}

pub fn system_worker_recommendation() -> &'static WorkerRecommendation {
    static RECOMMENDATION: OnceLock<WorkerRecommendation> = OnceLock::new();
    RECOMMENDATION.get_or_init(|| {
        let cpus = std::thread::available_parallelism().map_or(2, |count| count.get());
        recommend_workers(detect_system_ram_gb(), cpus)
    })
}

pub fn recommend_workers(total_ram_gb: f64, cpu_count: usize) -> WorkerRecommendation {
    let cpu = cpu_count.max(1);
    let cpu_default = (cpu / 2).max(1);
    let ram_gb = total_ram_gb.max(0.0);

    if ram_gb <= 0.0 {
        return WorkerRecommendation {
            recommended: cpu_default,
            total_ram_gb: ram_gb,
            cpu_count: cpu,
            note: format!("{cpu_default} workers (CPU/2; RAM unknown)."),
        };
    }

    let ram_limited = if ram_gb > BASE_RESERVE_GB {
        (((ram_gb - BASE_RESERVE_GB) / PER_WORKER_GB).floor() as usize).max(1)
    } else {
        1
    };

    let recommended = ram_limited.min(cpu_default).max(1);
    let note = if recommended < cpu_default {
        format!("{ram_gb:.0} GB RAM limits workers to {recommended} (CPU could run {cpu_default}).")
    } else {
        format!("{recommended} workers (CPU/2); {ram_gb:.0} GB RAM is ample.")
    };
    WorkerRecommendation {
        recommended,
        total_ram_gb: ram_gb,
        cpu_count: cpu,
        note,
    }
}

/// Total system RAM in GB, or 0.0 when it cannot be read (treated as unknown).
pub fn detect_system_ram_gb() -> f64 {
    let mut system = System::new();
    system.refresh_memory();
    system.total_memory() as f64 / (1024.0 * 1024.0 * 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workers_follow_the_ram_and_cpu_limits() {
        for (ram_gb, cpus, expected) in [(64.0, 16, 8), (16.0, 16, 4), (12.0, 16, 2), (6.0, 8, 1), (256.0, 4, 2), (256.0, 1, 1), (0.0, 0, 1), (0.0, 16, 8)] {
            assert_eq!(recommend_workers(ram_gb, cpus).recommended, expected, "{ram_gb} GB, {cpus} CPUs");
        }
        assert!(recommend_workers(12.0, 16).note.contains("RAM"));
        assert_eq!(recommend_workers(64.0, 16).cpu_count, 16);
    }
}
