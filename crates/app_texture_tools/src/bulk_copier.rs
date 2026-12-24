//! Port of `ui/tools/materials/bulk_copier.py`.
//!
//! `materials_native::mass_edit::run` has no texture-field toggles, exclude list, grayscale scale or
//! clean-output flag, so only its six arguments are wired here.

use std::path::PathBuf;

use materials_native::mass_edit::{self, RunSummary};
use serde_json::{Value, json};
use tool_window::ToolWindow;
use tool_window::chrome;
use tool_window::job::BackgroundJob;
use ui_kit::dear_app::imgui::Ui;
use ui_kit::dialogs::pick_folder;
use ui_kit::widgets::{begin_form, form_row_label, path_row, scaled};

pub fn parse_csv(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|item| !item.is_empty()).map(str::to_owned).collect()
}

#[derive(Debug, PartialEq)]
struct CopyRequest {
    input: PathBuf,
    folders: Vec<String>,
    out_root: Option<PathBuf>,
    include_bgsm: bool,
    include_bgem: bool,
}

pub struct BulkCopier {
    input_dir: String,
    output_dir: String,
    folders_csv: String,
    include_bgsm: bool,
    include_bgem: bool,
    error: String,
    result: String,
    job: Option<BackgroundJob<(Vec<String>, RunSummary)>>,
}

impl BulkCopier {
    pub fn new(settings: &Value) -> Self {
        Self {
            input_dir: String::new(),
            output_dir: String::new(),
            folders_csv: String::new(),
            include_bgsm: settings["include_bgsm"].as_bool().unwrap_or(true),
            include_bgem: settings["include_bgem"].as_bool().unwrap_or(true),
            error: String::new(),
            result: String::new(),
            job: None,
        }
    }

    fn request(&self) -> Result<CopyRequest, String> {
        let input = PathBuf::from(&self.input_dir);
        if self.input_dir.is_empty() || !input.is_dir() {
            return Err("Please select a valid source directory.".into());
        }
        let folders = parse_csv(&self.folders_csv);
        if folders.is_empty() {
            return Err("Please enter at least one folder name.".into());
        }
        if !self.include_bgsm && !self.include_bgem {
            return Err("Please enable at least one of BGSM or BGEM.".into());
        }
        let out_root = Some(self.output_dir.trim()).filter(|dir| !dir.is_empty()).map(PathBuf::from);
        Ok(CopyRequest { input, folders, out_root, include_bgsm: self.include_bgsm, include_bgem: self.include_bgem })
    }

    fn start(&mut self) {
        self.error.clear();
        let request = match self.request() {
            Ok(request) => request,
            Err(message) => {
                self.error = message;
                return;
            }
        };
        self.result.clear();
        self.job = Some(BackgroundJob::spawn("Material copy", move |_ctx| {
            let summary = mass_edit::run(
                &request.input,
                &request.folders,
                request.out_root.as_deref(),
                request.include_bgsm,
                request.include_bgem,
                &mut |_| {},
            );
            Ok((request.folders, summary))
        }));
    }

    fn poll(&mut self) {
        let Some(job) = self.job.as_mut().filter(|job| !job.is_running()) else { return };
        let outcome = job.take_result();
        self.job = None;
        match outcome {
            Some(Ok((folders, summary))) if summary.errors > 0 => {
                self.error = format!("{} file(s) failed; the copy finished for the rest.", summary.errors);
                self.result = format!("Done. Folders: {}", folders.join(", "));
            }
            Some(Ok((folders, _))) => self.result = format!("Done. Folders: {}", folders.join(", ")),
            Some(Err(message)) => self.error = message,
            None => {}
        }
    }
}

impl ToolWindow for BulkCopier {
    fn id(&self) -> &'static str {
        "material_copier"
    }

    fn title(&self) -> &str {
        "Material Copier"
    }

    fn default_size(&self) -> [f32; 2] {
        [750.0, 500.0]
    }

    fn draw_content(&mut self, ui: &Ui) {
        self.poll();
        begin_form(ui, "##bulk_copier", 160.0, || {
            if path_row(ui, "Source", &mut self.input_dir)
                && let Some(path) = pick_folder("Select source directory with BGSM/BGEM files", &self.input_dir)
            {
                self.input_dir = path.display().to_string();
            }
            if path_row(ui, "Output", &mut self.output_dir)
                && let Some(path) = pick_folder("Select output root (optional)", &self.output_dir)
            {
                self.output_dir = path.display().to_string();
            }
            form_row_label(ui, "Folder Names (CSV)");
            ui.set_next_item_width(-1.0);
            ui.input_text("##folders_csv", &mut self.folders_csv).build();
        });
        ui.text_disabled("Leave empty to write next to input");
        ui.text_disabled("e.g. bos, enclave, gold");
        ui.separator();

        ui.checkbox("Include BGSM", &mut self.include_bgsm);
        ui.same_line();
        ui.checkbox("Include BGEM", &mut self.include_bgem);

        ui.spacing();
        ui.separator();
        if self.job.as_ref().is_none_or(|job| !job.is_running()) && ui.button_with_size("Run", [scaled(ui, 120.0), 0.0]) {
            self.start();
        }
    }

    fn draw_footer(&mut self, ui: &Ui) {
        chrome::draw_footer(ui, &mut self.error, &self.result, self.job.as_ref());
    }

    fn settings(&self) -> Value {
        json!({"include_bgsm": self.include_bgsm, "include_bgem": self.include_bgem})
    }

    fn cleanup(&mut self) {
        self.job = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_messages_and_request() {
        let mut tool = BulkCopier::new(&Value::Null);
        assert_eq!(tool.request().unwrap_err(), "Please select a valid source directory.");

        tool.input_dir = env!("CARGO_MANIFEST_DIR").into();
        assert_eq!(tool.request().unwrap_err(), "Please enter at least one folder name.");

        tool.folders_csv = " bos , , enclave".into();
        tool.include_bgsm = false;
        tool.include_bgem = false;
        assert_eq!(tool.request().unwrap_err(), "Please enable at least one of BGSM or BGEM.");

        tool.include_bgem = true;
        assert_eq!(
            tool.request().unwrap(),
            CopyRequest {
                input: PathBuf::from(env!("CARGO_MANIFEST_DIR")),
                folders: vec!["bos".into(), "enclave".into()],
                out_root: None,
                include_bgsm: false,
                include_bgem: true,
            }
        );
    }

}

#[cfg(test)]
mod screenshot {
    use super::*;
    use ui_kit::dear_app::imgui::{Condition, Context};
    use ui_kit::{fonts, screenshot, theme};

    #[test]
    #[ignore = "renders a PNG; needs SCREENSHOT_OUT"]
    fn screenshot() -> Result<(), Box<dyn std::error::Error>> {
        let out = PathBuf::from(std::env::var("SCREENSHOT_OUT")?);
        let mut tool = BulkCopier::new(&Value::Null);
        tool.input_dir = env!("CARGO_MANIFEST_DIR").into();
        tool.folders_csv = "bos, enclave, gold".into();
        tool.result = "Done. Folders: bos, enclave, gold".into();
        let mut ctx = Context::create();
        ctx.set_ini_filename(None::<PathBuf>)?;
        fonts::install(&mut ctx);
        theme::apply(ctx.style_mut(), &theme::get_theme(theme::DEFAULT_THEME_ID), &theme::ColorOverrides::new(), 1.0);
        screenshot::render_png(&out, &mut ctx, (800, 460), 12, theme::tokens().background, |ui| {
            ui.window("Material Copier")
                .position([0.0, 0.0], Condition::Always)
                .size([800.0, 460.0], Condition::Always)
                .build(|| {
                    tool.draw_content(ui);
                    tool.draw_footer(ui);
                });
        })?;
        Ok(())
    }
}
