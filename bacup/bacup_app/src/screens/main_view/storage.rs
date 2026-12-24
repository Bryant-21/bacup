use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use bacup_driver::{PairId, RunMode, SpaceCheck, SpaceLevel, SpaceVolume};
use dear_app::imgui::{TableOptions, TableSizingPolicy, Ui};
use ui_kit::widgets::{ring_stat, scaled, semantic_color};

use super::conversion_settings::tooltip;
use super::install_audit::{self, AuditState};
use super::panel_settings::{DeployFormat, PanelSettings};
use crate::actions::Action;
use crate::app::{App, Cx, Modal, Route};
use crate::dialogs::cleanup::CleanupState;
use crate::format::format_gb;

const GIB: u64 = 1 << 30;
const FO76_INSTALL_REFERENCE_BYTES: u64 = 180 * GIB;
const UPGRADE_FO4_MATERIALS_BYTES: u64 = 20 * GIB;
const NATIVE_ASSETS_BYTES: u64 = 40 * GIB;

/// `(loose workspace, packed mod)` peak estimates; a chained run keeps every pair's output, so it needs the sum.
pub fn space_estimates(settings: &PanelSettings) -> (u64, u64) {
    let (loose, packed) = settings.pairs().into_iter().map(pair_estimates).fold((0, 0), |(l, p), (a, b)| (l + a, p + b));
    let mut extra = if settings.upgrade_fo4_materials_effective() { UPGRADE_FO4_MATERIALS_BYTES } else { 0 };
    if settings.native_assets && settings.pair == PairId::Fo76Fo4 {
        extra += NATIVE_ASSETS_BYTES;
    }
    (loose + extra, packed + extra)
}

fn pair_estimates(pair: PairId) -> (u64, u64) {
    match pair {
        PairId::Fo76Fo4 => (160 * GIB, 95 * GIB),
        // Estimates: the combined FNV+FO3 allowance split ~60/40 (matches `real_driver::space`).
        PairId::FnvFo4 => (15 * GIB, 6 * GIB),
        PairId::Fo3Fo4 => (10 * GIB, 4 * GIB),
        PairId::SkyrimSeFo4 => (25 * GIB, 15 * GIB),
        _ => (75 * GIB, 45 * GIB),
    }
}

/// Footprint text and the ring tooltips' first lines; `None` check = still measuring.
pub fn archive_detail(settings: &PanelSettings, check: Option<&SpaceCheck>) -> String {
    let mut text = match check {
        None => "Checking built archives...".to_owned(),
        Some(check) => format!("Built BA2s: {}", format_gb(check.usage.mod_ba2 + check.usage.deployed_ba2)),
    };
    let (loose, packed) = space_estimates(settings);
    if settings.is_default_pair() {
        text += &format!(
            "\nFootprint guide: FO76 ~{} already installed; loose workspace ~{}; packed mod ~{}. \
             Projected use includes the additional conversion reserve.",
            format_gb(FO76_INSTALL_REFERENCE_BYTES),
            format_gb(loose),
            format_gb(packed)
        );
        if settings.upgrade_fo4_materials_effective() {
            text += &format!(" Includes ~{} for Upgrade FO4 Materials.", format_gb(UPGRADE_FO4_MATERIALS_BYTES));
        }
    } else {
        text += &format!(
            "\nFootprint guide: loose workspace ~{}; packed mod ~{}. Based on an existing conversion, with 25% \
             headroom and rounded up. Projected use includes the additional conversion reserve.",
            format_gb(loose),
            format_gb(packed)
        );
    }
    text
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ring {
    pub label: String,
    pub fraction: Option<f32>,
    pub detail: String,
    pub role: &'static str,
    pub tooltip: String,
}

fn free_after(volume: &SpaceVolume, free: u64) -> String {
    if free >= volume.required_bytes {
        format!("{} free after", format_gb(free - volume.required_bytes))
    } else {
        format!("{} short", format_gb(volume.required_bytes - free))
    }
}

fn drive_label(volume: &SpaceVolume) -> String {
    if volume.key.is_empty() {
        volume.path.components().next().map_or_else(String::new, |part| part.as_os_str().to_string_lossy().into_owned())
    } else {
        volume.key.to_uppercase()
    }
}

/// One ring per drive when there are several, else "Current use" and "After conversion".
pub fn rings(detail: &str, check: Option<&SpaceCheck>) -> Vec<Ring> {
    let volumes: Vec<Option<&SpaceVolume>> = match check {
        Some(check) if !check.volumes.is_empty() => check.volumes.iter().map(Some).collect(),
        _ => vec![None],
    };
    let multiple = volumes.len() > 1;
    let mut out = Vec::new();
    for volume in volumes {
        let measured = volume.filter(|v| v.free_bytes.is_some() && v.total_bytes > 0);
        let free = measured.and_then(|v| v.free_bytes).unwrap_or(0);
        let current = measured.map(|v| (v.total_bytes - free.min(v.total_bytes)) as f32 / v.total_bytes as f32);
        let projected = measured.map(|v| {
            let used = (v.total_bytes - free.min(v.total_bytes)) + v.required_bytes;
            (used as f32 / v.total_bytes as f32).clamp(0.0, 1.0)
        });
        let drive = volume.map(drive_label).unwrap_or_default();
        let suffix = if drive.is_empty() { String::new() } else { format!(" · {drive}") };
        let current_detail = if measured.is_some() {
            format!("{} free", format_gb(free))
        } else if check.is_none() {
            "Measuring...".into()
        } else {
            "Space unavailable".into()
        };
        let (projected_detail, role) = match measured {
            Some(v) => (
                format!("{} estimated\n{}", format_gb(v.required_bytes), free_after(v, free)),
                match v.level() {
                    SpaceLevel::Green => "success",
                    SpaceLevel::Yellow => "warning",
                    SpaceLevel::Red => "error",
                },
            ),
            None => (if check.is_none() { "Measuring..." } else { "Estimate unavailable" }.to_owned(), "muted"),
        };
        let mut tip = detail.to_owned();
        if let Some(v) = volume {
            tip += &format!("\n{}\n{}", v.path.display(), v.labels.join(", "));
            if let Some(current) = current {
                tip += &format!("\nTotal capacity: {}\nCurrent use: {:.0}%", format_gb(v.total_bytes), current * 100.0);
            }
            if measured.is_some() {
                tip += &format!("\nAdditional conversion reserve: {}", format_gb(v.required_bytes));
            }
        }
        if multiple {
            let (fraction, detail, role, kind) = match measured {
                Some(v) => (projected, format!("{} free now\n{}", format_gb(free), free_after(v, free)), role, "projected use"),
                None => (current, format!("{current_detail}\nEstimate unavailable"), "muted", "current use"),
            };
            out.push(Ring { label: format!("{}: {kind}", drive.trim_end_matches(':')), fraction, detail, role, tooltip: tip });
        } else {
            out.push(Ring {
                label: format!("Current use{suffix}"),
                fraction: current,
                detail: current_detail,
                role: "accent",
                tooltip: tip.clone(),
            });
            out.push(Ring { label: format!("After conversion{suffix}"), fraction: projected, detail: projected_detail, role, tooltip: tip });
        }
    }
    out
}

/// What the rings measured. The key is everything the measurement depends on.
pub struct StorageState {
    key: Option<String>,
    generation: u64,
    check: Option<SpaceCheck>,
    /// The worker's answer, tagged with the key it measured; a stale key is dropped.
    measured: Arc<Mutex<Option<(String, SpaceCheck)>>>,
    is_admin: bool,
    restart_error: Option<String>,
    /// Fixtures: keep the seeded measurement whatever the settings say.
    pinned: bool,
}

impl StorageState {
    pub fn new(cx: &Cx) -> Self {
        match SEED.with(|seed| seed.borrow().clone()) {
            Some((check, is_admin, restart_error)) => Self { key: None, generation: 0, check: Some(check), measured: Default::default(), is_admin, restart_error, pinned: true },
            None => Self {
                key: None,
                generation: 0,
                check: None,
                measured: Default::default(),
                is_admin: cx.services.is_elevated(),
                restart_error: None,
                pinned: false,
            },
        }
    }

    /// Measures on a worker thread when the paths / format / flags changed or `generation` moved
    /// (a cleanup freed space); the rings say "Measuring..." until the answer arrives.
    pub fn refresh(&mut self, cx: &Cx, settings: &PanelSettings, generation: u64) {
        if self.pinned {
            return;
        }
        if generation != self.generation {
            self.generation = generation;
            self.key = None;
            self.check = None;
        }
        let request = settings.build_request(RunMode::Full);
        let key = format!(
            "{:?}|{}|{}|{}|{}",
            request.install,
            request.deploy_loose,
            settings.native_assets,
            settings.upgrade_fo4_materials_effective(),
            request.delete_while_packing
        );
        if self.key.as_deref() != Some(&key) {
            let (driver, slot, worker_key) = (Arc::clone(cx.driver), Arc::clone(&self.measured), key.clone());
            std::thread::spawn(move || {
                let check = driver.space_check(&request).unwrap_or_default();
                *slot.lock().expect("space measurement slot") = Some((worker_key, check));
            });
            self.key = Some(key);
        }
        let answer = self.measured.lock().expect("space measurement slot").take();
        if let Some((answered, check)) = answer {
            if self.key.as_deref() == Some(&answered) {
                self.check = Some(check);
            }
        }
    }
}

pub struct StorageInputs<'a> {
    pub settings: &'a PanelSettings,
    pub run_active: bool,
}

fn full_width_button(ui: &Ui, label: &str, enabled: bool) -> bool {
    let _disabled = ui.begin_disabled_with_cond(!enabled);
    ui.button_with_size(label, [-1.0, 0.0]) && enabled
}

pub fn draw(ui: &Ui, cx: &mut Cx, state: &mut StorageState, audit: &mut AuditState, inputs: &StorageInputs) {
    let StorageInputs { settings, run_active } = *inputs;
    let detail = archive_detail(settings, state.check.as_ref());
    let rings = rings(&detail, state.check.as_ref());
    let show_ini = settings.deploy_format != DeployFormat::Standard;
    let columns = if ui.content_region_avail()[0] >= scaled(ui, 480.0) { rings.len() + 1 } else { 1 };
    if let Some(_table) = ui.begin_table_with_flags(
        "##appalachia_storage",
        columns,
        TableOptions::new().sizing_policy(TableSizingPolicy::StretchSame),
    ) {
        for (index, ring) in rings.iter().enumerate() {
            ui.table_next_column();
            ring_stat(ui, &format!("ring{index}"), &ring.label, ring.fraction, &ring.detail, ring.role);
            tooltip(ui, &ring.tooltip);
        }
        ui.table_next_column();
        if state.is_admin {
            let _disabled = ui.begin_disabled_with_cond(true);
            ui.button_with_size("Running as administrator##appalachia", [-1.0, 0.0]);
        } else if full_width_button(ui, "Restart as administrator##appalachia", !run_active) {
            match cx.services.restart_elevated() {
                Ok(()) => cx.actions.push(Action::Quit),
                Err(error) => state.restart_error = Some(error.to_string()),
            }
        }
        if show_ini && full_width_button(ui, "Check / repair INI##appalachia_audit", !run_active) {
            audit.run(cx, settings);
        }
        if full_width_button(ui, "Free up space…##appalachia", !run_active) {
            open_cleanup(cx, settings);
        }
    }
    if let Some(error) = &state.restart_error {
        ui.text_colored(semantic_color(ui, "error"), error);
    }
    if show_ini {
        install_audit::draw(ui, cx, audit, settings);
    }
}

pub fn open_cleanup(cx: &mut Cx, settings: &PanelSettings) {
    let state = CleanupState::new(settings.build_request(RunMode::Full), cx.project);
    cx.actions.push(Action::OpenModal(Modal::Cleanup(Box::new(state))));
}

thread_local! {
    static SEED: RefCell<Option<(SpaceCheck, bool, Option<String>)>> = const { RefCell::new(None) };
}

fn volume(key: &str, free_gb: u64, total_gb: u64, required_gb: u64, labels: &[&str]) -> SpaceVolume {
    SpaceVolume {
        key: key.into(),
        path: format!(r"{key}:\Modding").into(),
        labels: labels.iter().map(|label| (*label).to_owned()).collect(),
        required_bytes: required_gb * GIB,
        total_bytes: total_gb * GIB,
        free_bytes: Some(free_gb * GIB),
    }
}

pub(super) fn fixture_app(edit: impl FnOnce(&mut PanelSettings)) -> App {
    let context = super::panel_settings::LoadContext { has_playtest_root: false, recommended_workers: 16, max_workers: 31 };
    let mut settings = PanelSettings::defaults("appalachia", PairId::Fo76Fo4, context);
    settings.install_path = r"C:\Modding\MO2\mods\SeventySix".into();
    edit(&mut settings);
    let mut app = App::for_fixture(Route::Main);
    app.active_project = "appalachia";
    settings.persist_all(&app.store, &mut app.settings).expect("fixture settings save");
    app
}

pub fn fixture(name: &str) -> Option<App> {
    let usage = bacup_driver::DiskUsage { mod_ba2: 31 * GIB, deployed_ba2: 29 * GIB, ..Default::default() };
    let (volumes, admin, restart_error) = match name {
        "main-storage-single-drive" => (vec![volume("c", 310, 931, 120, &["loose workspace", "packed BA2s"])], false, None),
        "main-storage-two-drives" => (
            vec![volume("c", 310, 931, 60, &["packed BA2s"]), volume("d", 80, 1863, 120, &["loose workspace"])],
            false,
            None,
        ),
        "main-storage-admin" => (vec![volume("c", 310, 931, 120, &["loose workspace", "packed BA2s"])], true, None),
        "main-storage-admin-error" => (
            vec![volume("c", 310, 931, 120, &["loose workspace", "packed BA2s"])],
            false,
            Some("The operation was canceled by the user. (os error 1223)".into()),
        ),
        _ => return None,
    };
    SEED.with(|seed| *seed.borrow_mut() = Some((SpaceCheck { volumes, usage }, admin, restart_error)));
    Some(fixture_app(|_| {}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_drive_gives_current_and_after_rings_two_drives_one_each() {
        let one = SpaceCheck { volumes: vec![volume("c", 300, 1000, 100, &["x"])], ..Default::default() };
        let rings_one = rings("d", Some(&one));
        assert_eq!(
            rings_one.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
            ["Current use · C", "After conversion · C"]
        );
        assert!((rings_one[0].fraction.unwrap() - 0.7).abs() < 1e-6);
        assert!((rings_one[1].fraction.unwrap() - 0.8).abs() < 1e-6);
        assert_eq!(rings_one[1].detail, "100.0 GB estimated\n200.0 GB free after");
        assert_eq!(rings_one[1].role, "success");

        let two = SpaceCheck {
            volumes: vec![volume("c", 300, 1000, 100, &["x"]), volume("d", 50, 1000, 100, &["y"])],
            ..Default::default()
        };
        let rings_two = rings("d", Some(&two));
        assert_eq!(rings_two.len(), 2);
        assert_eq!(rings_two[1].label, "D: projected use");
        assert_eq!(rings_two[1].detail, "50.0 GB free now\n50.0 GB short");
        assert_eq!(rings_two[1].role, "error");
    }
}
