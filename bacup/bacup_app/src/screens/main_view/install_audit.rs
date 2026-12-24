use std::cell::RefCell;

use bacup_driver::RunMode;
use bacup_driver::services::{ArchiveEntry, AuditReport};
use dear_app::imgui::Ui;
use ui_kit::widgets::semantic_color;

use super::panel_settings::{DeployFormat, PanelSettings};
use super::storage::fixture_app;
use crate::app::{App, Cx};

#[derive(Default)]
pub struct AuditState {
    result: Option<Result<AuditReport, String>>,
}

impl AuditState {
    pub fn new() -> Self {
        Self { result: SEED.with(|seed| seed.borrow().clone()) }
    }

    pub fn run(&mut self, cx: &Cx, settings: &PanelSettings) {
        let request = settings.build_request(RunMode::Full);
        self.result = Some(match cx.services.install_audit(&request) {
            Ok(report) => match report.error.clone() {
                Some(error) => Err(error),
                None => Ok(report),
            },
            Err(error) => Err(error.to_string()),
        });
    }

    fn repair(&mut self, cx: &Cx, settings: &PanelSettings) {
        if settings.install_folder_missing() {
            self.result = Some(Err("Choose an install folder before deploying.".into()));
            return;
        }
        match cx.services.install_repair(&settings.build_request(RunMode::Full)) {
            Ok(_) => self.run(cx, settings),
            Err(error) => self.result = Some(Err(error.to_string())),
        }
    }
}

pub fn archive_line(entry: &ArchiveEntry) -> (&'static str, String) {
    if entry.present { ("success", format!("OK  {}", entry.name)) } else { ("error", format!("MISSING  {}", entry.name)) }
}

pub fn stale_line(name: &str) -> String {
    format!("STALE  {name}  (no matching deployed archive)")
}

/// The repair is offered for unregistered archives or stale entries only; the plugin row never counts.
pub fn needs_repair(report: &AuditReport) -> bool {
    !report.stale.is_empty() || report.archives.iter().any(|entry| !entry.present)
}

pub fn draw(ui: &Ui, cx: &mut Cx, state: &mut AuditState, settings: &PanelSettings) {
    let report = match &state.result {
        None => return,
        Some(Err(error)) => {
            ui.text_colored(semantic_color(ui, "error"), error);
            return;
        }
        Some(Ok(report)) => report,
    };
    if let Some(note) = &report.note {
        ui.text_colored(semantic_color(ui, "warning"), note);
    }
    for entry in report.plugin.iter().chain(&report.archives) {
        let (role, text) = archive_line(entry);
        ui.text_colored(semantic_color(ui, role), text);
    }
    for name in &report.stale {
        ui.text_colored(semantic_color(ui, "warning"), stale_line(name));
    }
    if needs_repair(report) && ui.button("Update archive entries##appalachia_repair") {
        state.repair(cx, settings);
    }
}

thread_local! {
    static SEED: RefCell<Option<Result<AuditReport, String>>> = const { RefCell::new(None) };
}

fn entry(name: &str, present: bool) -> ArchiveEntry {
    ArchiveEntry { name: name.into(), present }
}

pub fn fixture(name: &str) -> Option<App> {
    let report = match name {
        "main-audit-error" => Err("Could not read Fallout4Custom.ini: access is denied.".to_owned()),
        "main-audit-ok" => Ok(AuditReport {
            error: None,
            plugin: None,
            note: None,
            archives: vec![entry("SeventySix - Main.ba2", true), entry("SeventySix - Textures.ba2", true)],
            stale: Vec::new(),
        }),
        "main-audit-stale" => Ok(AuditReport {
            error: None,
            plugin: None,
            note: None,
            archives: vec![entry("SeventySix - Main.ba2", true), entry("SeventySix - Textures.ba2", false)],
            stale: vec!["SeventySix - Old.ba2".into()],
        }),
        _ => return None,
    };
    SEED.with(|seed| *seed.borrow_mut() = Some(report));
    Some(fixture_app(|s| s.deploy_format = DeployFormat::Loose))
}

#[cfg(test)]
mod tests {
    use super::super::panel_settings::LoadContext;
    use super::*;

    #[test]
    fn lines_and_repair_gate() {
        assert_eq!(archive_line(&entry("A.ba2", true)), ("success", "OK  A.ba2".into()));
        assert_eq!(archive_line(&entry("A.ba2", false)), ("error", "MISSING  A.ba2".into()));
        assert_eq!(stale_line("B.ba2"), "STALE  B.ba2  (no matching deployed archive)");
        let ok = AuditReport { archives: vec![entry("A", true)], ..Default::default() };
        assert!(!needs_repair(&ok));
        assert!(needs_repair(&AuditReport { stale: vec!["B".into()], ..ok.clone() }));
        assert!(needs_repair(&AuditReport { archives: vec![entry("A", false)], ..Default::default() }));
    }

    #[test]
    fn run_stores_report_and_repair_reruns_it() {
        let context = LoadContext { has_playtest_root: false, recommended_workers: 4, max_workers: 7 };
        let mut settings = PanelSettings::defaults("appalachia", bacup_driver::PairId::Fo76Fo4, context);
        settings.install_path = r"C:\mods\X".into();
        super::super::action_bar::with_cx(|cx| {
            let mut state = AuditState::default();
            state.run(cx, &settings);
            assert_eq!(state.result.as_ref().unwrap().as_ref().unwrap().archives.len(), 2);
            state.result = None;
            state.repair(cx, &settings);
            assert!(state.result.as_ref().unwrap().is_ok());
            settings.install_path.clear();
            state.repair(cx, &settings);
            assert_eq!(state.result, Some(Err("Choose an install folder before deploying.".into())));
        });
    }
}
