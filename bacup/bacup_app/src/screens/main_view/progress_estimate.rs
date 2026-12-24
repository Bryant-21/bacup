use std::collections::BTreeMap;

use bacup_driver::model::source_pairs::get_pair;
use bacup_driver::{LodMode, PairId, PhaseProgress, PhaseStatus, ResumePhase};

/// Rounded phase seconds from a recorded FO76 run: relative work estimates.
pub const PHASE_SECONDS: &[(&str, f64)] = &[
    ("prepare_conversion", 85.0),
    ("translate_records", 203.0),
    ("convert_terrain", 141.0),
    ("emit_projected_navmeshes", 9.0),
    ("convert_interior_cells", 22.0),
    ("rebuild_projected_navi", 11.0),
    ("copy_projected_placed_children", 24.0),
    ("synthesize_worldspace_persistent_cell", 8.0),
    ("sync_projected_cell_locations", 1.0),
    ("synthesize_encounter_zones", 4.0),
    ("synthesize_interior_sky_regions", 2.0),
    ("repair_placed_child_refs", 131.0),
    ("synthesize_vendor_dialogue", 11.0),
    ("scaffold_mod", 1.0),
    ("convert_scripts", 43.0),
    ("inventory_quest_runtime_routes", 50.0),
    ("build_esp", 9.0),
    ("check_runtime_hazards", 1.0),
    ("copy_sounds", 8.0),
    ("convert_nifs", 532.0),
    ("convert_textures", 543.0),
    ("convert_materials", 13.0),
    ("convert_havok", 26.0),
    ("postprocess_havok_assets", 196.0),
    ("synthesize_drivers", 19.0),
    ("copy_materialized_facegen", 8.0),
    ("regenerate_modt", 38.0),
    ("rebuild_cell_offsets", 23.0),
    ("copy_vaultboy_swfs", 1.0),
    ("generate_anim_text_data", 129.0),
    ("lodgen", 240.0),
    ("convert_npc_faces", 120.0),
    ("synthesize_object_lod", 30.0),
    ("build_precombines", 120.0),
    ("generate_previs", 600.0),
    ("pack", 300.0),
    ("deploy", 120.0),
    ("upgrade_fo4_materials", 900.0),
    ("bake_lighting", 600.0),
    ("bake_world", 3600.0),
];

const UNLISTED_PHASE_SECONDS: f64 = 10.0;

const PROJECTED_PHASES: &[&str] = &[
    "emit_projected_navmeshes",
    "convert_interior_cells",
    "rebuild_projected_navi",
    "copy_projected_placed_children",
    "synthesize_worldspace_persistent_cell",
    "sync_projected_cell_locations",
    "synthesize_encounter_zones",
    "synthesize_interior_sky_regions",
    "repair_placed_child_refs",
    "synthesize_vendor_dialogue",
];
const ASSET_PHASES: &[&str] = &[
    "convert_nifs",
    "convert_textures",
    "convert_materials",
    "convert_havok",
    "postprocess_havok_assets",
    "synthesize_drivers",
    "copy_materialized_facegen",
    "copy_sounds",
];
const POST_PHASES: &[&str] = &[
    "regenerate_modt",
    "rebuild_cell_offsets",
    "build_precombines",
    "generate_previs",
    "copy_vaultboy_swfs",
    "generate_anim_text_data",
    "lodgen",
    "upgrade_fo4_materials",
    "pack",
    "deploy",
    "bake_lighting",
    "bake_world",
];

pub fn phase_seconds(key: &str) -> f64 {
    PHASE_SECONDS
        .iter()
        .find(|(name, _)| *name == key)
        .map_or(UNLISTED_PHASE_SECONDS, |(_, seconds)| *seconds)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WeightOptions {
    pub pair: PairId,
    pub lod_mode: LodMode,
    pub packed: bool,
    pub deploy: bool,
    pub build_precombines: bool,
    pub previs: bool,
    pub upgrade_fo4_materials: bool,
    pub bake_lighting: bool,
    pub bake_world: bool,
    pub start_phase: ResumePhase,
}

impl WeightOptions {
    pub fn new(pair: PairId) -> Self {
        Self {
            pair,
            lod_mode: LodMode::HybridAtlas,
            packed: true,
            deploy: true,
            build_precombines: false,
            previs: false,
            upgrade_fo4_materials: false,
            bake_lighting: false,
            bake_world: false,
            start_phase: ResumePhase::Prepare,
        }
    }
}

pub fn estimated_phase_weights(options: &WeightOptions) -> BTreeMap<String, f64> {
    let pair = options.pair;
    let mut keys: Vec<&str> = [
        "prepare_conversion",
        "translate_records",
        "convert_terrain",
        "scaffold_mod",
        "convert_scripts",
        "build_esp",
        "check_runtime_hazards",
    ]
    .into_iter()
    .chain(ASSET_PHASES.iter().copied())
    .chain(POST_PHASES.iter().copied())
    .collect();
    let remove = |keys: &mut Vec<&str>, names: &[&str]| keys.retain(|key| !names.contains(key));

    if pair == PairId::Fo76Fo4 {
        keys.extend(PROJECTED_PHASES);
        keys.push("inventory_quest_runtime_routes");
    } else {
        remove(
            &mut keys,
            &["convert_havok", "postprocess_havok_assets", "synthesize_drivers", "copy_materialized_facegen"],
        );
        if matches!(pair, PairId::FnvFo4 | PairId::Fo3Fo4 | PairId::SkyrimSeFo4) {
            remove(&mut keys, &["convert_materials"]);
            keys.push("convert_npc_faces");
        }
    }
    let hybrid = matches!(options.lod_mode, LodMode::Hybrid | LodMode::HybridAtlas | LodMode::HybridInstanced);
    if options.lod_mode == LodMode::Generate || (matches!(pair, PairId::FnvFo4 | PairId::Fo3Fo4 | PairId::SkyrimSeFo4) && hybrid) {
        keys.push("synthesize_object_lod");
    }
    if !(options.lod_mode == LodMode::Generate || hybrid) {
        remove(&mut keys, &["lodgen"]);
    }
    for (keep, key) in [
        (options.packed, "pack"),
        (options.deploy, "deploy"),
        (options.build_precombines, "build_precombines"),
        (options.previs, "generate_previs"),
        (options.upgrade_fo4_materials, "upgrade_fo4_materials"),
        (options.bake_lighting, "bake_lighting"),
        (options.bake_world, "bake_world"),
    ] {
        if !keep {
            remove(&mut keys, &[key]);
        }
    }

    use ResumePhase::*;
    let asset_start = match options.start_phase {
        Nifs => Some("convert_nifs"),
        Textures => Some("convert_textures"),
        Materials => Some("convert_materials"),
        Havok | Drivers => Some("convert_havok"),
        Animations => Some("copy_materialized_facegen"),
        Sounds => Some("copy_sounds"),
        _ => None,
    };
    let post_start = match options.start_phase {
        Modt => Some("regenerate_modt"),
        Offsets => Some("rebuild_cell_offsets"),
        Precombine => Some("build_precombines"),
        Previs => Some("generate_previs"),
        Animtext => Some("generate_anim_text_data"),
        Lodgen => Some("lodgen"),
        Pack => Some("pack"),
        _ => None,
    };
    let index_of = |phases: &[&str], name: &str| phases.iter().position(|phase| *phase == name).unwrap_or(0);
    if let Some(start) = asset_start {
        let allowed: Vec<&str> =
            ASSET_PHASES[index_of(ASSET_PHASES, start)..].iter().chain(POST_PHASES).copied().collect();
        keys.retain(|key| allowed.contains(key));
    } else if let Some(start) = post_start {
        let allowed = &POST_PHASES[index_of(POST_PHASES, start)..];
        keys.retain(|key| allowed.contains(key));
    } else if options.start_phase == Deploy {
        keys.retain(|key| matches!(*key, "pack" | "deploy"));
    }
    keys.into_iter().map(|key| (key.to_owned(), phase_seconds(key))).collect()
}

/// A chained run's row and budget key for one pair's phase (`FNV/translate_records`).
pub fn chain_phase_key(pair: PairId, key: &str) -> String {
    format!("{}/{key}", get_pair(pair).output_mod_name)
}

/// A chained run (`RunRequest::chain`) keys every pair's phases under [`chain_phase_key`], so the whole run sums both.
pub fn run_phase_weights(options: &WeightOptions, pairs: &[PairId]) -> BTreeMap<String, f64> {
    match pairs {
        [] => estimated_phase_weights(options),
        [pair] => estimated_phase_weights(&WeightOptions { pair: *pair, ..*options }),
        _ => pairs
            .iter()
            .flat_map(|pair| {
                estimated_phase_weights(&WeightOptions { pair: *pair, ..*options })
                    .into_iter()
                    .map(|(key, weight)| (chain_phase_key(*pair, &key), weight))
            })
            .collect(),
    }
}

pub fn phase_fraction(phase: &PhaseProgress) -> f64 {
    match phase.status {
        PhaseStatus::Completed => 1.0,
        PhaseStatus::Skipped => 0.0,
        _ if phase.total_items > 0 => (phase.completed_items as f64 / phase.total_items as f64).clamp(0.0, 1.0),
        _ => 0.0,
    }
}

/// Wall-clock time as shown in ETA lines; the caller supplies local "now" (the app has no time-zone source).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl LocalTime {
    fn days_since_epoch(&self) -> i64 {
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let era = year.div_euclid(400);
        let year_of_era = year - era * 400;
        let shifted_month = (i64::from(self.month) + 9) % 12;
        let day_of_year = (153 * shifted_month + 2) / 5 + i64::from(self.day) - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146_097 + day_of_era - 719_468
    }

    fn from_epoch_seconds(seconds: i64) -> Self {
        let days = seconds.div_euclid(86_400);
        let second_of_day = seconds.rem_euclid(86_400);
        let shifted = days + 719_468;
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted - era * 146_097;
        let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted_month = (5 * day_of_year + 2) / 153;
        let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
        let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 } as u32;
        let year = (year_of_era + era * 400 + i64::from(month <= 2)) as i32;
        Self {
            year,
            month,
            day,
            hour: (second_of_day / 3600) as u32,
            minute: (second_of_day % 3600 / 60) as u32,
            second: (second_of_day % 60) as u32,
        }
    }

    fn add_seconds(&self, seconds: f64) -> Self {
        let own = self.days_since_epoch() * 86_400
            + i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second);
        Self::from_epoch_seconds(own + seconds.floor() as i64)
    }

    fn same_day(&self, other: &Self) -> bool {
        (self.year, self.month, self.day) == (other.year, other.month, other.day)
    }

    fn clock_text(&self) -> String {
        let hour12 = match self.hour % 12 {
            0 => 12,
            hour => hour,
        };
        format!("{hour12}:{:02} {}", self.minute, if self.hour < 12 { "AM" } else { "PM" })
    }

    fn date_text(&self) -> String {
        const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
        const MONTHS: [&str; 12] =
            ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        let weekday = WEEKDAYS[self.days_since_epoch().rem_euclid(7) as usize];
        format!("{weekday} {} {:02}", MONTHS[self.month as usize - 1], self.day)
    }
}

#[derive(Clone, Debug)]
struct TrackedPhase {
    key: String,
    phase: PhaseProgress,
    started: f64,
}

/// `now` everywhere is seconds on a monotonic clock chosen by the caller.
#[derive(Clone, Debug, Default)]
pub struct ProgressEstimate {
    weights: BTreeMap<String, f64>,
    phases: Vec<TrackedPhase>,
    fractions: BTreeMap<String, f64>,
    high_water: f64,
}

impl ProgressEstimate {
    pub fn new(weights: BTreeMap<String, f64>) -> Self {
        Self { weights, ..Self::default() }
    }

    pub fn phases(&self) -> impl Iterator<Item = (&str, &PhaseProgress)> {
        self.phases.iter().map(|tracked| (tracked.key.as_str(), &tracked.phase))
    }

    pub fn update(&mut self, key: &str, phase: &PhaseProgress, now: f64) {
        self.weights.entry(key.to_owned()).or_insert_with(|| phase_seconds(key));
        match self.phases.iter_mut().find(|tracked| tracked.key == key) {
            Some(tracked) => tracked.phase = phase.clone(),
            None => self.phases.push(TrackedPhase { key: key.to_owned(), phase: phase.clone(), started: now }),
        }
    }

    pub fn phase_eta(&self, key: &str, now: f64, wall: LocalTime) -> String {
        let Some(tracked) = self.phases.iter().find(|tracked| tracked.key == key) else {
            return String::new();
        };
        if tracked.phase.status != PhaseStatus::Running {
            return String::new();
        }
        let fraction = phase_fraction(&tracked.phase);
        if fraction >= 1.0 {
            return "Finalizing...".into();
        }
        let elapsed = now - tracked.started;
        if fraction <= 0.0 || elapsed < 5.0 {
            return "Estimating...".into();
        }
        let remaining = elapsed * (1.0 - fraction) / fraction;
        let minutes = (remaining / 60.0).ceil() as u64;
        let duration = if remaining < 60.0 {
            "Less than 1 min".to_owned()
        } else if minutes < 60 {
            format!("About {minutes} min")
        } else {
            format!("About {} hr {} min", minutes / 60, minutes % 60)
        };
        let finish = wall.add_seconds(remaining);
        let finish_text = if finish.same_day(&wall) {
            finish.clock_text()
        } else {
            format!("{} {}", finish.date_text(), finish.clock_text())
        };
        format!("{duration} left \u{b7} finishes ~{finish_text}")
    }

    /// Weighted share of finished work, never decreasing, held below 1.0 (completion is reserved for the run's final
    /// result). `advance` lets running phases without item counts creep forward by elapsed time.
    pub fn fraction(&mut self, now: f64, advance: bool) -> f64 {
        for tracked in &self.phases {
            if tracked.phase.status == PhaseStatus::Skipped {
                continue;
            }
            let mut fraction = phase_fraction(&tracked.phase);
            if tracked.phase.status == PhaseStatus::Running {
                if advance && tracked.phase.total_items == 0 {
                    let weight = self.weights.get(&tracked.key).copied().unwrap_or(UNLISTED_PHASE_SECONDS);
                    fraction = ((now - tracked.started) / weight).max(0.0);
                }
                fraction = fraction.min(0.95);
            }
            let best = self.fractions.entry(tracked.key.clone()).or_insert(0.0);
            *best = best.max(fraction);
        }
        let skipped = |key: &str| {
            self.phases.iter().any(|tracked| tracked.key == key && tracked.phase.status == PhaseStatus::Skipped)
        };
        let (mut total, mut done) = (0.0, 0.0);
        for (key, weight) in &self.weights {
            if skipped(key) {
                continue;
            }
            total += weight;
            done += weight * self.fractions.get(key).copied().unwrap_or(0.0);
        }
        let fraction = if total > 0.0 { done / total } else { 0.0 };
        self.high_water = self.high_water.max(fraction.min(0.99));
        self.high_water
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phase(status: PhaseStatus, total: u64, completed: u64) -> PhaseProgress {
        PhaseProgress { status, total_items: total, completed_items: completed, ..Default::default() }
    }

    fn weights(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
        pairs.iter().map(|(key, weight)| (key.to_string(), *weight)).collect()
    }

    #[test]
    fn progress_credits_only_finished_work() {
        let mut estimate =
            ProgressEstimate::new(weights(&[("nifs", 900.0), ("records", 100.0), ("pack", 100.0), ("lodgen", 100.0)]));
        estimate.update("nifs", &phase(PhaseStatus::Running, 10, 5), 0.0);
        estimate.update("records", &phase(PhaseStatus::Completed, 0, 0), 0.0);
        estimate.update("lodgen", &phase(PhaseStatus::Skipped, 0, 0), 0.0);
        assert_eq!(estimate.fraction(0.0, true), 550.0 / 1100.0);
    }

    #[test]
    fn running_phase_without_counts_advances_by_time_but_stays_below_complete() {
        let mut estimate = ProgressEstimate::new(weights(&[("pack", 100.0)]));
        estimate.update("pack", &phase(PhaseStatus::Running, 0, 0), 0.0);
        assert_eq!(estimate.fraction(50.0, true), 0.5);
        assert_eq!(estimate.fraction(500.0, true), 0.95);
        assert_eq!(estimate.fraction(0.0, true), 0.95, "never decreases");
        let mut frozen = ProgressEstimate::new(weights(&[("pack", 100.0)]));
        frozen.update("pack", &phase(PhaseStatus::Running, 0, 0), 0.0);
        assert_eq!(frozen.fraction(50.0, false), 0.0);
    }

    #[test]
    fn recovery_only_budgets_remaining_phases() {
        for (start, expected) in [
            (ResumePhase::Lodgen, &[("lodgen", 240.0), ("pack", 300.0), ("deploy", 120.0)][..]),
            (ResumePhase::Deploy, &[("pack", 300.0), ("deploy", 120.0)][..]),
        ] {
            let options = WeightOptions { start_phase: start, ..WeightOptions::new(PairId::Fo76Fo4) };
            assert_eq!(estimated_phase_weights(&options), weights(expected));
        }
    }

    #[test]
    fn other_pairs_drop_and_add_phases() {
        let skyrim = estimated_phase_weights(&WeightOptions::new(PairId::SkyrimSeFo4));
        assert!(!skyrim.contains_key("convert_havok") && !skyrim.contains_key("convert_materials"));
        assert!(skyrim.contains_key("convert_npc_faces") && skyrim.contains_key("synthesize_object_lod"));
        let stars = estimated_phase_weights(&WeightOptions::new(PairId::StarfieldFo4));
        assert!(!stars.contains_key("convert_npc_faces"));
        let no_lod =
            estimated_phase_weights(&WeightOptions { lod_mode: LodMode::None, ..WeightOptions::new(PairId::Fo76Fo4) });
        assert!(!no_lod.contains_key("lodgen"));
    }

    #[test]
    fn a_chained_run_budgets_every_pair() {
        let options = WeightOptions::new(PairId::FnvFo4);
        let fnv = estimated_phase_weights(&options);
        let fo3 = estimated_phase_weights(&WeightOptions::new(PairId::Fo3Fo4));
        assert_eq!(run_phase_weights(&options, &[PairId::FnvFo4]), fnv);
        let chained = run_phase_weights(&options, &[PairId::FnvFo4, PairId::Fo3Fo4]);
        assert_eq!(chained.len(), fnv.len() + fo3.len());
        assert_eq!(chained.values().sum::<f64>(), fnv.values().sum::<f64>() + fo3.values().sum::<f64>());
        assert_eq!(chained["FO3/translate_records"], fo3["translate_records"]);
    }

    #[test]
    fn toggles_remove_and_add_their_phases() {
        let options = WeightOptions {
            packed: false,
            deploy: false,
            build_precombines: true,
            previs: true,
            upgrade_fo4_materials: true,
            bake_lighting: true,
            bake_world: true,
            ..WeightOptions::new(PairId::Fo76Fo4)
        };
        let weights = estimated_phase_weights(&options);
        assert!(!weights.contains_key("pack") && !weights.contains_key("deploy"));
        assert_eq!(weights["build_precombines"], 120.0);
        assert_eq!(weights["generate_previs"], 600.0);
        assert_eq!(weights["upgrade_fo4_materials"], 900.0);
        assert_eq!(weights["bake_lighting"], 600.0);
        assert_eq!(weights["bake_world"], 3600.0);
        let defaults = estimated_phase_weights(&WeightOptions::new(PairId::Fo76Fo4));
        assert!(!defaults.contains_key("bake_lighting") && !defaults.contains_key("bake_world"));
    }

    #[test]
    fn asset_recovery_keeps_later_assets_and_all_post_phases() {
        let options = WeightOptions { start_phase: ResumePhase::Materials, ..WeightOptions::new(PairId::Fo76Fo4) };
        let weights = estimated_phase_weights(&options);
        assert!(weights.contains_key("convert_materials") && weights.contains_key("copy_sounds"));
        assert!(weights.contains_key("pack"));
        assert!(!weights.contains_key("convert_nifs") && !weights.contains_key("convert_scripts"));
    }

    fn at(hour: u32, minute: u32, second: u32, day: u32) -> LocalTime {
        LocalTime { year: 2026, month: 10, day, hour, minute, second }
    }

    #[test]
    fn phase_eta_uses_cell_counts_and_elapsed_time() {
        let mut estimate = ProgressEstimate::new(weights(&[("build_precombines", 120.0)]));
        let key = "build_precombines";
        let wall = at(14, 38, 0, 13);
        estimate.update(key, &phase(PhaseStatus::Running, 45_564, 0), 0.0);
        assert_eq!(estimate.phase_eta(key, 60.0, wall), "Estimating...");
        estimate.update(key, &phase(PhaseStatus::Running, 45_564, 22_782), 600.0);
        assert_eq!(estimate.phase_eta(key, 600.0, wall), "About 10 min left \u{b7} finishes ~2:48 PM");
        estimate.update(key, &phase(PhaseStatus::Running, 45_564, 45_564), 1200.0);
        assert_eq!(estimate.phase_eta(key, 1200.0, wall), "Finalizing...");
        estimate.update(key, &phase(PhaseStatus::Completed, 45_564, 45_564), 1210.0);
        assert_eq!(estimate.phase_eta(key, 1210.0, wall), "");
    }

    #[test]
    fn phase_eta_waits_for_samples_and_includes_next_day() {
        let mut estimate = ProgressEstimate::new(weights(&[("pack", 300.0)]));
        let wall = at(23, 59, 45, 13);
        estimate.update("pack", &phase(PhaseStatus::Running, 10, 5), 0.0);
        assert_eq!(estimate.phase_eta("pack", 1.0, wall), "Estimating...");
        assert_eq!(
            estimate.phase_eta("pack", 30.0, wall),
            "Less than 1 min left \u{b7} finishes ~Wed Oct 14 12:00 AM"
        );
        assert_eq!(estimate.phase_eta("pending", 30.0, wall), "");
    }

    #[test]
    fn local_time_calendar_math() {
        let end_of_year = LocalTime { year: 2026, month: 12, day: 31, hour: 23, minute: 59, second: 30 };
        assert_eq!(
            end_of_year.add_seconds(45.0),
            LocalTime { year: 2027, month: 1, day: 1, hour: 0, minute: 0, second: 15 }
        );
        let leap = LocalTime { year: 2028, month: 2, day: 28, hour: 12, minute: 0, second: 0 };
        assert_eq!(leap.add_seconds(86_400.0).day, 29);
        assert_eq!(at(0, 5, 0, 14).clock_text(), "12:05 AM");
        assert_eq!(at(12, 0, 0, 14).clock_text(), "12:00 PM");
        assert_eq!(at(0, 0, 0, 14).date_text(), "Wed Oct 14");
    }
}
