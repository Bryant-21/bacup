//! Opened when `RunState::completion` becomes `Some`; closing calls `RunState::dismiss_completion`.

use std::path::{Path, PathBuf};

use bacup_driver::model::source_pairs::get_pair_by_id;
use bacup_driver::{FinalReport, InstallLocation, RunRequest};
use dear_app::imgui::{Condition, Ui};
use ui_kit::widgets::{heading, scaled, semantic_color};

use crate::actions::Action;
use crate::app::{App, Cx, DialogResult, Modal, Route};

#[derive(Clone, Debug)]
pub struct CompletionState {
    pub request: RunRequest,
    pub mod_path: PathBuf,
    pub summary: FinalReport,
    /// Every output folder: a chained run's (`FinalReport::outputs`), else `mod_path`.
    pub mod_paths: Vec<PathBuf>,
    /// `Fallout4Custom.ini.snippet` of a built-only, non-standard-format mod (every output's, in order).
    pub ini_snippet: Option<String>,
}

impl CompletionState {
    pub fn new(request: RunRequest, mod_path: PathBuf, summary: FinalReport) -> Self {
        let mod_paths = if summary.outputs.is_empty() { vec![mod_path.clone()] } else { summary.outputs.clone() };
        let snippets: Vec<String> = mod_paths
            .iter()
            .filter(|_| !summary.deployed && request.deploy_loose)
            .filter_map(|path| std::fs::read_to_string(path.join("Fallout4Custom.ini.snippet")).ok())
            .collect();
        let ini_snippet = (!snippets.is_empty()).then(|| snippets.join("\n"));
        Self { request, mod_path, summary, mod_paths, ini_snippet }
    }
}

/// `1h 2m 3s`, `2m 3s` or `3s` (seconds rounded half to even).
pub fn format_duration(seconds: f64) -> String {
    let total = seconds.round_ties_even().max(0.0) as u64;
    let (minutes, secs) = (total / 60, total % 60);
    let (hours, minutes) = (minutes / 60, minutes % 60);
    if hours > 0 {
        format!("{hours}h {minutes}m {secs}s")
    } else if minutes > 0 {
        format!("{minutes}m {secs}s")
    } else {
        format!("{secs}s")
    }
}

pub fn title(summary: &FinalReport) -> &'static str {
    if summary.companions_only { "Companion deployment complete" } else { "Conversion complete" }
}

pub fn operation(summary: &FinalReport) -> &'static str {
    if summary.undeployed {
        "undeploy"
    } else if summary.companions_only {
        "companion deployment"
    } else if summary.deploy_existing {
        "deployment"
    } else if summary.resume_from.is_some() {
        "recovery"
    } else {
        "conversion"
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Undeployed,
    Deployed(&'static str),
    BuiltOnly,
}

pub fn outcome(summary: &FinalReport) -> Outcome {
    if summary.undeployed {
        Outcome::Undeployed
    } else if summary.deployed {
        Outcome::Deployed(if summary.companions_only {
            "Companion mods deployed. Existing conversion kept."
        } else if summary.deploy_existing {
            "Existing mod deployed."
        } else if summary.resume_from.is_some() {
            "Resumed conversion deployed."
        } else {
            "Deployed to Fallout 4 - launch the game to play."
        })
    } else {
        Outcome::BuiltOnly
    }
}

fn plugin_names(request: &RunRequest) -> String {
    let names: Vec<&str> = request
        .pairs()
        .into_iter()
        .map(|pair| get_pair_by_id(pair.as_str()).map_or("The plugin", |pair| pair.output_plugin_name()))
        .collect();
    names.join(" and ")
}

/// Vortex puts nothing into the game, and turns no plugin on, by itself.
fn vortex_steps(request: &RunRequest) -> [String; 3] {
    [
        "1. In Vortex, open Mods and press Deploy Mods. If Vortex says files changed outside of it, keep the newer ones.".into(),
        format!("2. In Vortex, open Plugins and turn on {} and the plugins of the mods it needs.", plugin_names(request)),
        "3. In BACUP, press Check Vortex: it shows what is still missing.".into(),
    ]
}

fn copy_to_clipboard(text: &str) {
    let Ok(text) = std::ffi::CString::new(text.replace('\0', "?")) else { return };
    // SAFETY: called during a frame, so an ImGui context is current; ImGui copies the string.
    unsafe { dear_app::imgui::sys::igSetClipboardText(text.as_ptr()) }
}

fn open_folder(path: &Path) {
    if let Err(error) = std::process::Command::new("explorer").arg(path).spawn() {
        eprintln!("cannot open {}: {error}", path.display());
    }
}

pub fn draw(ui: &Ui, _cx: &mut Cx, state: &mut CompletionState) -> DialogResult {
    let popup = format!("{}##appalachia_done", title(&state.summary));
    ui.open_popup(&popup);
    unsafe {
        dear_app::imgui::sys::igSetNextWindowSize(
            [scaled(ui, 600.0), scaled(ui, 360.0)].into(),
            Condition::Appearing as i32,
        );
    }
    let Some(_popup) = ui.begin_modal_popup_config(&popup).begin() else {
        return DialogResult::Closed;
    };
    let summary = &state.summary;
    if let Some(elapsed) = summary.elapsed_seconds {
        heading(ui, &format!("Total {} time: {}", operation(summary), format_duration(elapsed)), 17.0);
        ui.separator();
    }
    if !summary.failures.is_empty() {
        ui.text_colored(
            semantic_color(ui, "error"),
            format!("Finished with {} error(s); these parts were skipped:", summary.failures.len()),
        );
        ui.child_window("##failures").size([0.0, scaled(ui, 110.0)]).build(ui, || {
            for failure in &summary.failures {
                ui.text_wrapped(failure);
            }
        });
        if ui.button("Copy errors") {
            copy_to_clipboard(&summary.failures.join("\n"));
        }
        ui.separator();
    }
    match outcome(summary) {
        Outcome::Undeployed => {
            ui.text(format!("{} removed from the install folder.", plugin_names(&state.request)));
            if !summary.bundled_removed.is_empty() {
                ui.text(format!("Bundled mods removed: {} file(s)", summary.bundled_removed.len()));
            }
        }
        Outcome::Deployed(wording) => {
            if state.request.install.location == InstallLocation::Vortex {
                ui.text("Converted into the Vortex mod. Before you play:");
                for step in vortex_steps(&state.request) {
                    ui.text_wrapped(step);
                }
                ui.separator();
            } else {
                ui.text(wording);
            }
            if !state.request.chain.is_empty() {
                ui.text(format!("Deployed {}.", plugin_names(&state.request)));
            }
            if !summary.companion_deployed.is_empty() {
                ui.text(format!("Companion mod deployed: {} file(s)", summary.companion_deployed.len()));
            }
            if !summary.cleanup_removed.is_empty() {
                ui.text("Cleanup removed:");
                for path in &summary.cleanup_removed {
                    ui.text_wrapped(path);
                }
            }
            for warning in &summary.warnings {
                ui.text_wrapped(warning);
            }
        }
        Outcome::BuiltOnly => {
            ui.text(if state.mod_paths.len() > 1 { "Mods built at:" } else { "Mod built at:" });
            for (index, path) in state.mod_paths.iter().enumerate() {
                ui.text_wrapped(path.display().to_string());
                if ui.button(format!("Open folder##completion_output_{index}")) {
                    open_folder(path);
                }
            }
            if let Some(snippet) = &state.ini_snippet {
                ui.separator();
                ui.text("Add these lines to Fallout4Custom.ini:");
                ui.text_wrapped(snippet);
            }
        }
    }
    if ui.button("Close") {
        ui.close_current_popup();
        return DialogResult::Closed;
    }
    DialogResult::Open
}

pub fn fixture(name: &str) -> Option<App> {
    let mut report = FinalReport { exit_code: 0, elapsed_seconds: Some(3725.0), ..Default::default() };
    let mut request = RunRequest::default();
    let mut mod_path = PathBuf::from(r"C:\BACUP\mods\SeventySix");
    match name {
        "completion-deployed" => {
            report.deployed = true;
            report.cleanup_removed = vec![r"C:\BACUP\mods\SeventySix".into(), r"C:\BACUP\extracted\fo76".into()];
        }
        "completion-built-only" => {}
        "completion-vortex" => {
            report.deployed = true;
            request.install.location = InstallLocation::Vortex;
        }
        "completion-built-only-ini" => {
            request.deploy_loose = true;
            let dir = std::env::temp_dir().join(format!("bacup_completion_fixture_{}", std::process::id()));
            std::fs::create_dir_all(&dir).ok()?;
            std::fs::write(
                dir.join("Fallout4Custom.ini.snippet"),
                "[Archive]\nsResourceDataDirsFinal=\nsResourceArchive2List=SeventySix - Main.ba2",
            )
            .ok()?;
            mod_path = dir;
        }
        "completion-with-failures" => {
            report.failures = vec![
                "Textures: 3 files could not be converted".into(),
                "Sounds: Sound/Voice/SeventySix.esm/maleeventnpc/00123456.fuz is missing".into(),
            ];
        }
        "completion-undeployed" => {
            report.undeployed = true;
            report.elapsed_seconds = Some(12.0);
            report.bundled_removed = vec!["a".into(), "b".into(), "c".into()];
        }
        "completion-companions" => {
            report.deployed = true;
            report.companions_only = true;
            report.elapsed_seconds = Some(95.0);
            report.companion_deployed = (0..14).map(|i| format!("file{i}")).collect();
        }
        "completion-resumed" => {
            report.deployed = true;
            report.resume_from = Some(bacup_driver::ResumePhase::Nifs);
        }
        "completion-existing-deployed" => {
            report.deployed = true;
            report.deploy_existing = true;
            report.elapsed_seconds = Some(41.0);
        }
        _ => return None,
    }
    let mut app = App::for_fixture(Route::Main);
    app.actions.push(Action::OpenModal(Modal::Completion(Box::new(CompletionState::new(request, mod_path, report)))));
    Some(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bacup_driver::ResumePhase;

    fn report(edit: impl FnOnce(&mut FinalReport)) -> FinalReport {
        let mut report = FinalReport::default();
        edit(&mut report);
        report
    }

    #[test]
    fn branch_table() {
        let deployed = Outcome::Deployed;
        let cases = [
            (report(|_| {}), "Conversion complete", "conversion", Outcome::BuiltOnly),
            (
                report(|s| s.deployed = true),
                "Conversion complete",
                "conversion",
                deployed("Deployed to Fallout 4 - launch the game to play."),
            ),
            (
                report(|s| {
                    s.deployed = true;
                    s.deploy_existing = true;
                }),
                "Conversion complete",
                "deployment",
                deployed("Existing mod deployed."),
            ),
            (
                report(|s| {
                    s.deployed = true;
                    s.resume_from = Some(ResumePhase::Nifs);
                }),
                "Conversion complete",
                "recovery",
                deployed("Resumed conversion deployed."),
            ),
            (
                report(|s| {
                    s.deployed = true;
                    s.companions_only = true;
                }),
                "Companion deployment complete",
                "companion deployment",
                deployed("Companion mods deployed. Existing conversion kept."),
            ),
            (
                report(|s| {
                    s.undeployed = true;
                    s.deployed = true;
                }),
                "Conversion complete",
                "undeploy",
                Outcome::Undeployed,
            ),
        ];
        for (report, want_title, want_op, want_outcome) in cases {
            assert_eq!((title(&report), operation(&report), outcome(&report)), (want_title, want_op, want_outcome));
        }
    }

    #[test]
    fn snippet_read_only_when_built_only_and_non_standard() {
        let dir = std::env::temp_dir().join(format!("bacup_completion_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Fallout4Custom.ini.snippet"), "x=1").unwrap();
        let loose = RunRequest { deploy_loose: true, ..Default::default() };
        let built = FinalReport::default();
        assert_eq!(CompletionState::new(loose.clone(), dir.clone(), built.clone()).ini_snippet.as_deref(), Some("x=1"));
        assert!(CompletionState::new(RunRequest::default(), dir.clone(), built).ini_snippet.is_none());
        let deployed = FinalReport { deployed: true, ..Default::default() };
        assert!(CompletionState::new(loose, dir, deployed).ini_snippet.is_none());
    }

    #[test]
    fn a_chained_run_lists_every_output_and_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let (fnv, fo3) = (dir.path().join("FNV"), dir.path().join("FO3"));
        for (path, line) in [(&fnv, "a=1"), (&fo3, "b=2")] {
            std::fs::create_dir_all(path).unwrap();
            std::fs::write(path.join("Fallout4Custom.ini.snippet"), line).unwrap();
        }
        let request = RunRequest {
            pair: bacup_driver::PairId::FnvFo4,
            chain: vec![bacup_driver::PairId::Fo3Fo4],
            deploy_loose: true,
            ..Default::default()
        };
        let report = FinalReport { outputs: vec![fnv.clone(), fo3.clone()], ..Default::default() };
        let state = CompletionState::new(request.clone(), fo3.clone(), report);
        assert_eq!(state.mod_paths, [fnv, fo3]);
        assert_eq!(state.ini_snippet.as_deref(), Some("a=1\nb=2"));
        assert_eq!(plugin_names(&request), "FNV.esm and FO3.esm");
    }
}
