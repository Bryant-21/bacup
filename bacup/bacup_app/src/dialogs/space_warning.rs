use std::sync::{Arc, Mutex};

use bacup_driver::{Driver, ResumePhase, RunRequest, SpaceCheck, SpaceLevel, SpaceVolume};
use dear_app::imgui::{Condition, Ui};

use crate::actions::Action;
use crate::app::{App, Cx, DialogResult, Modal, Route};
use crate::format::format_gb;
use crate::project;
use ui_kit::widgets::{scaled, semantic_color};

/// Result slot of a background `Driver::space_check`; clones share the slot.
#[derive(Clone, Debug, Default)]
pub struct SpaceScan(Arc<Mutex<Option<Result<SpaceCheck, String>>>>);

impl SpaceScan {
    pub fn finished(result: Result<SpaceCheck, String>) -> Self {
        Self(Arc::new(Mutex::new(Some(result))))
    }

    pub fn start(&self, driver: Arc<dyn Driver>, request: RunRequest) {
        let slot = Arc::clone(&self.0);
        std::thread::spawn(move || {
            let result = driver.space_check(&request).map_err(|error| error.to_string());
            *slot.lock().expect("space scan slot") = Some(result);
        });
    }

    /// The result once, or `None` while the scan is still running.
    pub fn take(&self) -> Option<Result<SpaceCheck, String>> {
        self.0.lock().expect("space scan slot").take()
    }
}

/// Pushes the wait modal; the scan starts when the app applies the action.
pub fn open_wait(cx: &mut Cx, request: RunRequest) {
    cx.actions.push(Action::OpenModal(Modal::SpaceWait { request: Box::new(request), scan: SpaceScan::default() }));
}

const WAIT_POPUP: &str = "Measuring available disk space##appalachia_disk_space_wait";
const WARNING_POPUP: &str = "Not enough free space##appalachia_disk_space";

pub(crate) fn begin_popup<'ui>(ui: &'ui Ui, name: &'static str, size: [f32; 2]) -> Option<dear_app::imgui::ModalPopupToken<'ui>> {
    ui.open_popup(name);
    unsafe {
        dear_app::imgui::sys::igSetNextWindowSize([scaled(ui, size[0]), scaled(ui, size[1])].into(), Condition::Appearing as i32);
    }
    ui.begin_modal_popup_config(name).begin()
}

pub fn draw_wait(ui: &Ui, cx: &mut Cx, request: &RunRequest, scan: &SpaceScan) -> DialogResult {
    if let Some(result) = scan.take() {
        return resolve_scan(cx, request, result);
    }
    let Some(_popup) = begin_popup(ui, WAIT_POPUP, [560.0, 210.0]) else {
        return DialogResult::Closed;
    };
    ui.text_wrapped("Checking the conversion and install drives before starting.");
    ui.text_disabled("This runs in the background.");
    if ui.button("Go back") {
        ui.close_current_popup();
        return DialogResult::Closed;
    }
    DialogResult::Open
}

/// A failed measurement warns with an unmeasurable volume so the user can still choose to continue.
fn resolve_scan(cx: &mut Cx, request: &RunRequest, result: Result<SpaceCheck, String>) -> DialogResult {
    let check = match result {
        Ok(check) if tight_volumes(&check).next().is_none() => {
            start(cx, request);
            return DialogResult::Closed;
        }
        Ok(check) => check,
        Err(error) => {
            eprintln!("cannot measure disk space: {error}");
            SpaceCheck {
                volumes: vec![SpaceVolume {
                    key: "Disk space".into(),
                    path: "".into(),
                    labels: Vec::new(),
                    required_bytes: 0,
                    total_bytes: 0,
                    free_bytes: None,
                    notes: Vec::new(),
                    blocked: false,
                }],
                ..SpaceCheck::default()
            }
        }
    };
    cx.actions.push(Action::OpenModal(Modal::SpaceWarning { request: Box::new(request.clone()), check: Box::new(check) }));
    DialogResult::Closed
}

/// Short drives and tight ones (yellow ring): the estimate is a guess, so a near miss warns too.
fn tight_volumes(check: &SpaceCheck) -> impl Iterator<Item = &SpaceVolume> {
    check.volumes.iter().filter(|volume| volume.level() != SpaceLevel::Green)
}

fn start(cx: &mut Cx, request: &RunRequest) {
    cx.actions.push(Action::StartRun(cx.project, Box::new(request.clone()), ResumePhase::Prepare));
}

fn volume_line(volume: &SpaceVolume) -> String {
    let drive = if volume.key.is_empty() { volume.path.display().to_string() } else { volume.key.clone() };
    match volume.free_bytes {
        None => format!("{drive}: available space could not be measured"),
        Some(free) => format!("{drive}: {} needed, {} free", format_gb(volume.required_bytes), format_gb(free)),
    }
}

pub fn draw_warning(ui: &Ui, cx: &mut Cx, request: &RunRequest, check: &SpaceCheck) -> DialogResult {
    let Some(_popup) = begin_popup(ui, WARNING_POPUP, [640.0, 380.0]) else {
        return DialogResult::Closed;
    };
    let blocked = check.volumes.iter().any(|volume| volume.blocked);
    ui.text_wrapped(if blocked {
        "There is not enough disk space for this conversion, so it cannot start. Free up space, or put BACUP or the \
         install folder on a drive with more. The need includes the loose conversion workspace and the packed BA2 output."
    } else {
        "The conversion may run out of disk space. The estimate includes the loose conversion workspace and the \
         packed BA2 output. Fallout 76's existing install is not counted again."
    });
    ui.separator();
    for volume in tight_volumes(check) {
        let role = if volume.level() == SpaceLevel::Red { "error" } else { "warning" };
        ui.text_colored(semantic_color(ui, role), volume_line(volume));
        ui.text_disabled(volume.labels.join(" + "));
        ui.text_wrapped(volume.path.display().to_string());
        for note in &volume.notes {
            ui.text_wrapped(note);
        }
        ui.separator();
    }
    if ui.button("Go back") {
        ui.close_current_popup();
        return DialogResult::Closed;
    }
    if blocked {
        return DialogResult::Open;
    }
    ui.same_line();
    if ui.button("Continue anyway") {
        ui.close_current_popup();
        start(cx, request);
        return DialogResult::Closed;
    }
    DialogResult::Open
}

fn volume(key: &str, path: &str, labels: &[&str], required_gb: u64, free_gb: Option<u64>) -> SpaceVolume {
    SpaceVolume {
        key: key.into(),
        path: path.into(),
        labels: labels.iter().map(|label| (*label).to_owned()).collect(),
        required_bytes: required_gb << 30,
        total_bytes: 1000 << 30,
        free_bytes: free_gb.map(|gb| gb << 30),
        notes: Vec::new(),
        blocked: false,
    }
}

pub fn fixture(name: &str) -> Option<App> {
    let modal = match name {
        "space-wait" => Modal::SpaceWait { request: Box::default(), scan: SpaceScan::default() },
        "space-warning-red" => warning(vec![
            volume("C:", r"C:\BACUP\SeventySix", &["loose workspace", "packed BA2s"], 180, Some(120)),
            volume("D:", r"D:\Games\Fallout4\Data", &["packed BA2s"], 40, Some(25)),
        ]),
        "space-warning-yellow" => warning(vec![
            volume("C:", r"C:\BACUP\SeventySix", &["loose workspace"], 150, Some(140)),
            volume("D:", r"D:\Games\Fallout4\Data", &["packed BA2s"], 40, None),
        ]),
        "space-warning-blocked" => {
            let mut short = volume("E:", r"E:\BACUP\mods\SeventySix", &["loose workspace", "packed BA2s"], 980, Some(420));
            short.notes = vec![
                "This drive uses blocks of 512 KB, and every file takes at least one. A conversion writes about 1650000 files, \
                 so it needs about 719 GB more here than on a drive with the usual 4 KB blocks (NTFS)."
                    .into(),
            ];
            short.blocked = true;
            warning(vec![short])
        }
        "space-warning-unmeasurable" => {
            warning(vec![volume("E:", r"E:\BACUP\SeventySix", &["loose workspace", "packed BA2s"], 180, None)])
        }
        _ => return None,
    };
    let mut app = App::for_fixture(Route::Main);
    let panel = project::PROFILES.iter().position(|p| p.id == app.active_project).unwrap_or(0);
    app.panels[panel].modals.push(modal);
    Some(app)
}

fn warning(volumes: Vec<SpaceVolume>) -> Modal {
    Modal::SpaceWarning { request: Box::default(), check: Box::new(SpaceCheck { volumes, ..SpaceCheck::default() }) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_boundary_is_the_larger_of_20_gib_and_a_quarter_of_the_need() {
        let level = |required_gb: u64, free_mib: u64| {
            let mut v = volume("C:", "C:", &[], required_gb, None);
            v.free_bytes = Some(free_mib << 20);
            v.level()
        };
        assert_eq!(level(40, 40 * 1024 - 1), SpaceLevel::Red);
        assert_eq!(level(40, 40 * 1024), SpaceLevel::Yellow);
        assert_eq!(level(40, 60 * 1024 - 1), SpaceLevel::Yellow);
        assert_eq!(level(40, 60 * 1024), SpaceLevel::Green);
        // a quarter of 200 GiB (50) exceeds the 20 GiB floor
        assert_eq!(level(200, 250 * 1024 - 1), SpaceLevel::Yellow);
        assert_eq!(level(200, 250 * 1024), SpaceLevel::Green);
        assert_eq!(volume("C:", "C:", &[], 1, None).level(), SpaceLevel::Yellow);
    }

    #[test]
    fn scan_result_starts_the_run_or_swaps_in_the_warning() {
        use crate::screens::setup::test_support::Rig;
        let mut rig = Rig::new();
        let request = RunRequest::default();
        let roomy = SpaceCheck { volumes: vec![volume("C:", "C:", &[], 10, Some(100))], ..SpaceCheck::default() };
        assert_eq!(resolve_scan(&mut rig.cx("appalachia"), &request, Ok(roomy)), DialogResult::Closed);
        assert!(matches!(rig.actions.drain().as_slice(), [Action::StartRun(_, _, ResumePhase::Prepare)]));
        let short = SpaceCheck { volumes: vec![volume("C:", "C:", &[], 10, Some(5))], ..SpaceCheck::default() };
        assert_eq!(resolve_scan(&mut rig.cx("appalachia"), &request, Ok(short)), DialogResult::Closed);
        assert!(matches!(rig.actions.drain().as_slice(), [Action::OpenModal(Modal::SpaceWarning { .. })]));
        let tight = SpaceCheck { volumes: vec![volume("C:", "C:", &[], 255, Some(270))], ..SpaceCheck::default() };
        assert_eq!(resolve_scan(&mut rig.cx("appalachia"), &request, Ok(tight)), DialogResult::Closed);
        assert!(matches!(rig.actions.drain().as_slice(), [Action::OpenModal(Modal::SpaceWarning { .. })]));
    }

    #[test]
    fn failed_scan_warns_with_an_unmeasurable_volume() {
        use crate::screens::setup::test_support::Rig;
        let mut rig = Rig::new();
        assert_eq!(resolve_scan(&mut rig.cx("appalachia"), &RunRequest::default(), Err("disk gone".into())), DialogResult::Closed);
        let actions = rig.actions.drain();
        let [Action::OpenModal(Modal::SpaceWarning { check, .. })] = actions.as_slice() else {
            panic!("expected only the warning");
        };
        assert!(matches!(check.volumes.as_slice(), [v] if v.free_bytes.is_none() && v.insufficient()));
    }
}
