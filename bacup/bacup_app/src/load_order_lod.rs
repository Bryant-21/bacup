//! Tools > Load Order LOD: LOD for worldspaces several mods change, written to one mod folder the player places last.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use bacup_driver::regen::load_order_lod::{self, LoadOrderInputs, LoadOrderWorld, WorldLod};
use dear_app::imgui::Ui;
use serde_json::{Value, json};
use tool_window::ToolWindow;
use ui_kit::widgets::{action_button, begin_form, path_row, scaled};

pub const TOOL_ID: &str = "load_order_lod";
const DEFAULT_FOLDER: &str = "BACUP LOD";

enum Msg {
    Line(String),
    Read(Result<(LoadOrderInputs, Vec<LoadOrderWorld>), String>),
    Generated(Result<Vec<WorldLod>, String>),
}

#[derive(Default)]
pub struct LoadOrderLodTool {
    pub profile_dir: String,
    pub game_root: String,
    pub output_dir: String,
    inputs: Option<LoadOrderInputs>,
    worlds: Vec<(LoadOrderWorld, bool)>,
    log: Vec<String>,
    running: Option<Receiver<Msg>>,
    cancel: Arc<AtomicBool>,
}

/// `<instance>/mods/BACUP LOD` for an MO2 profile folder `<instance>/profiles/<name>`.
fn default_output(profile_dir: &Path) -> Option<PathBuf> {
    Some(profile_dir.parent()?.parent()?.join("mods").join(DEFAULT_FOLDER))
}

impl LoadOrderLodTool {
    fn spawn(&mut self, work: impl FnOnce(&Sender<Msg>) -> Msg + Send + 'static) {
        let (send, receive) = channel();
        self.running = Some(receive);
        std::thread::spawn(move || {
            let done = work(&send);
            let _ = send.send(done);
        });
    }

    fn read_load_order(&mut self) {
        let profile = PathBuf::from(self.profile_dir.trim());
        let game = Some(PathBuf::from(self.game_root.trim())).filter(|p| !p.as_os_str().is_empty());
        if self.output_dir.trim().is_empty() {
            self.output_dir = default_output(&profile).map(|p| p.display().to_string()).unwrap_or_default();
        }
        self.log = vec!["Reading the load order...".into()];
        self.spawn(move |_| {
            Msg::Read(
                load_order_lod::mo2_inputs(&profile, game.as_deref())
                    .and_then(|inputs| load_order_lod::list_worlds(&inputs.plugins).map(|worlds| (inputs, worlds)))
                    .map_err(|e| e.to_string()),
            )
        });
    }

    fn generate(&mut self) {
        let Some(inputs) = self.inputs.clone() else { return };
        let worlds: Vec<String> = self.worlds.iter().filter(|(_, on)| *on).map(|(w, _)| w.editor_id.clone()).collect();
        let output = PathBuf::from(self.output_dir.trim());
        self.cancel = Arc::default();
        let cancel = Arc::clone(&self.cancel);
        let workers = std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).max(1));
        self.log = vec![format!("Generating LOD for {} into {}", worlds.join(", "), output.display())];
        self.spawn(move |send| {
            let lines = send.clone();
            let result = load_order_lod::generate(&inputs, &worlds, None, workers, &output, cancel, &mut |line| {
                let _ = lines.send(Msg::Line(line.to_owned()));
            });
            Msg::Generated(result.map_err(|e| e.to_string()))
        });
    }

    fn poll(&mut self) {
        let Some(receive) = &self.running else { return };
        let mut finished = false;
        while let Ok(msg) = receive.try_recv() {
            match msg {
                Msg::Line(line) => self.log.push(line),
                Msg::Read(Ok((inputs, worlds))) => {
                    let picked = load_order_lod::preselected(&worlds);
                    self.log.push(format!("{} plugins, {} worldspaces.", inputs.plugins.len(), worlds.len()));
                    self.worlds = worlds.into_iter().map(|w| {
                        let on = picked.contains(&w.editor_id);
                        (w, on)
                    }).collect();
                    self.inputs = Some(inputs);
                    finished = true;
                }
                Msg::Generated(Ok(results)) => {
                    for r in results {
                        self.log.push(format!("{}: {} object tiles, {} terrain tiles, {:.0}s", r.world, r.bto, r.btr, r.seconds));
                    }
                    self.log.push(format!("Done. Enable \"{}\" and place it last in MO2's mod list so its LOD wins.", self.output_dir.trim()));
                    finished = true;
                }
                Msg::Read(Err(e)) | Msg::Generated(Err(e)) => {
                    self.log.push(format!("Failed: {e}"));
                    finished = true;
                }
            }
        }
        if finished {
            self.running = None;
        }
    }
}

impl ToolWindow for LoadOrderLodTool {
    fn id(&self) -> &'static str {
        TOOL_ID
    }

    fn title(&self) -> &str {
        "Load Order LOD"
    }

    fn default_size(&self) -> [f32; 2] {
        [720.0, 560.0]
    }

    fn description(&self) -> &str {
        "Builds distant LOD for worldspaces several mods change, with every plugin of an MO2 profile applied in load order."
    }

    fn draw_content(&mut self, ui: &Ui) {
        self.poll();
        let busy = self.running.is_some();
        ui.text_wrapped(
            "Each converted mod ships LOD only for its own worldspaces. When mods add to a shared world (FNV's \
             WastelandNV, say), build that world's LOD here from your whole load order. MO2 files are only read.",
        );
        begin_form(ui, "##lo_lod_form", scaled(ui, 150.0), || {
            if path_row(ui, "MO2 profile", &mut self.profile_dir)
                && let Some(picked) = ui_kit::dialogs::pick_folder("Select the MO2 profile folder (profiles/<name>)", &self.profile_dir)
            {
                self.profile_dir = picked.display().to_string();
            }
            if path_row(ui, "Fallout 4 folder", &mut self.game_root)
                && let Some(picked) = ui_kit::dialogs::pick_folder("Select the Fallout 4 folder", &self.game_root)
            {
                self.game_root = picked.display().to_string();
            }
            if path_row(ui, "Output mod folder", &mut self.output_dir)
                && let Some(picked) = ui_kit::dialogs::pick_folder("Select the output mod folder", &self.output_dir)
            {
                self.output_dir = picked.display().to_string();
            }
        });
        ui.text_disabled("Fallout 4 folder: leave empty to use the instance's ModOrganizer.ini.");
        if action_button(ui, "Read load order##lo_lod_read", false, 0.0, 0.0, "", !busy && !self.profile_dir.trim().is_empty()) {
            self.read_load_order();
        }
        if !self.worlds.is_empty() {
            ui.separator();
            ui.text("Worldspaces (preselected: changed by more than one plugin)");
            ui.child_window("##lo_lod_worlds").size([0.0, scaled(ui, 180.0)]).border(true).build(ui, || {
                for (world, on) in &mut self.worlds {
                    ui.checkbox(format!("{}##lo_lod_{}", world.editor_id, world.editor_id), on);
                    ui.same_line();
                    ui.text_disabled(world.plugins.join(", "));
                }
            });
            let any = self.worlds.iter().any(|(_, on)| *on);
            if action_button(ui, "Generate LOD##lo_lod_generate", true, 0.0, 0.0, "", !busy && any && !self.output_dir.trim().is_empty()) {
                self.generate();
            }
        }
        if busy && action_button(ui, "Cancel##lo_lod_cancel", false, 0.0, 0.0, "", true) {
            self.cancel.store(true, Ordering::Relaxed);
        }
        ui.separator();
        ui.child_window("##lo_lod_log").size([0.0, 0.0]).build(ui, || {
            for line in &self.log {
                ui.text_wrapped(line);
            }
            if busy {
                ui.set_scroll_here_y(1.0);
            }
        });
    }

    fn settings(&self) -> Value {
        json!({"profile_dir": self.profile_dir, "game_root": self.game_root, "output_dir": self.output_dir})
    }

    fn apply_settings(&mut self, saved: &Value) {
        let text = |key: &str| saved.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        self.profile_dir = text("profile_dir");
        self.game_root = text("game_root");
        self.output_dir = text("output_dir");
    }

    fn cleanup(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_output_is_a_mod_folder_of_the_profiles_instance() {
        assert_eq!(default_output(Path::new("C:/MO2/profiles/Default")), Some(PathBuf::from("C:/MO2/mods/BACUP LOD")));
    }
}
