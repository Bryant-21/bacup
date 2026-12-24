//! Port of `ui/tools/materials/v22_upgrader.py`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use material_upgrade_native::classify::MaterialClass;
use material_upgrade_native::execute::REPORT_PATH;
use material_upgrade_native::options::{MetalMode, UpgradeOptions};
use material_upgrade_native::{plan_upgrade_report, run_upgrade};
use serde_json::{Value, json};
use tool_window::chrome;
use tool_window::job::BackgroundJob;
use tool_window::ToolWindow;
use ui_kit::dear_app::imgui::Ui;
use ui_kit::dialogs::{pick_file, pick_folder};
use ui_kit::widgets::{begin_form, combo_field, path_row, scaled};

const METAL_LABELS: [&str; 5] = [
    "Fitted on FO76 remakes (recommended)",
    "Off (all dielectric)",
    "Metal envmap materials",
    "Per-texel mask from _s (low precision)",
    "User masks (<diffuse stem>_metal.dds)",
];
const METAL_MODES: [MetalMode; 5] = [MetalMode::Fitted, MetalMode::Off, MetalMode::Envmap, MetalMode::Mask, MetalMode::UserMask];
const ERROR_LIST_LIMIT: usize = 200;

/// Worldspace EditorIDs from a comma/space separated field; empty means every worldspace with land.
pub fn parse_worldspaces(text: &str) -> Vec<String> {
    text.split(|c: char| c == ',' || c.is_whitespace()).filter(|name| !name.is_empty()).map(str::to_owned).collect()
}

fn workers() -> usize {
    (std::thread::available_parallelism().map_or(4, |n| n.get()) / 2).clamp(1, 8)
}

fn capitalized(name: &str) -> String {
    format!("{}{}", &name[..1].to_uppercase(), &name[1..])
}

pub struct V22Upgrader {
    sources: Vec<String>,
    output_dir: String,
    classes: BTreeSet<MaterialClass>,
    metal_index: usize,
    metal_mask_dir: String,
    smoothness_gain: f32,
    use_knee: bool,
    knee: f32,
    include_materials: bool,
    include_nifs: bool,
    include_terrain: bool,
    terrain_sidecars: bool,
    worldspaces: String,
    plugins: Vec<String>,
    report: Option<Value>,
    error: String,
    result: String,
    job: Option<BackgroundJob<Value>>,
}

impl V22Upgrader {
    pub fn new(settings: &Value) -> Self {
        let strings = |key: &str| -> Vec<String> {
            settings[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
        };
        Self {
            sources: strings("sources"),
            output_dir: settings["output_dir"].as_str().unwrap_or_default().to_owned(),
            classes: MaterialClass::DEFAULT_ENABLED.into_iter().collect(),
            metal_index: 0,
            metal_mask_dir: String::new(),
            smoothness_gain: 1.0,
            use_knee: false,
            knee: 0.5,
            include_materials: true,
            include_nifs: false,
            include_terrain: false,
            terrain_sidecars: true,
            worldspaces: String::new(),
            plugins: Vec::new(),
            report: None,
            error: String::new(),
            result: String::new(),
            job: None,
        }
    }

    fn options(&self) -> UpgradeOptions {
        UpgradeOptions {
            sources: self.sources.iter().map(PathBuf::from).collect(),
            output: PathBuf::from(&self.output_dir),
            classes: self.classes.iter().copied().collect(),
            metal_mode: METAL_MODES[self.metal_index],
            metal_mask_dir: (!self.metal_mask_dir.is_empty()).then(|| PathBuf::from(&self.metal_mask_dir)),
            smoothness_gain: self.smoothness_gain,
            knee: self.use_knee.then_some(self.knee),
            include_materials: self.include_materials,
            include_nifs: self.include_nifs,
            include_terrain: self.include_terrain,
            plugins: self.plugins.iter().map(PathBuf::from).collect(),
            terrain_sidecars: self.terrain_sidecars,
            terrain_worldspaces: parse_worldspaces(&self.worldspaces),
            workers: workers(),
            ..Default::default()
        }
    }

    fn is_running(&self) -> bool {
        self.job.as_ref().is_some_and(|job| job.is_running())
    }

    fn start(&mut self, dry_run: bool) {
        if self.sources.is_empty() {
            self.error = "Add at least one source folder or BA2.".into();
            return;
        }
        if !dry_run && self.output_dir.is_empty() {
            self.error = "Select an output mod folder.".into();
            return;
        }
        let options = self.options();
        self.report = None;
        self.result.clear();
        self.job = Some(BackgroundJob::spawn("BGSM v22+ upgrade", move |ctx| {
            let text = if dry_run {
                ctx.report(0, 0, "Planning...");
                plan_upgrade_report(&options)?
            } else {
                run_upgrade(&options, &mut |done, total, message| {
                    ctx.report(done as u64, total as u64, message);
                    !ctx.is_cancelled()
                })?
            };
            serde_json::from_str(&text).map_err(|err| err.to_string())
        }));
    }

    fn poll(&mut self) {
        let Some(job) = self.job.as_mut().filter(|job| !job.is_running()) else { return };
        let outcome = job.take_result();
        self.job = None;
        match outcome {
            Some(Ok(report)) => {
                self.result = self.result_text(&report);
                self.report = Some(report);
            }
            Some(Err(message)) => self.error = message,
            None => {}
        }
    }

    fn result_text(&self, report: &Value) -> String {
        let upgraded = report["summary"]["upgrade"].as_u64().unwrap_or(0);
        let skipped = report["summary"]["skipped"].as_u64().unwrap_or(0);
        if report["result"]["cancelled"].as_bool().unwrap_or(false) {
            "Cancelled.".into()
        } else if report["dry_run"].as_bool().unwrap_or(false) {
            format!("Dry run: {upgraded} would be upgraded, {skipped} skipped.")
        } else {
            format!(
                "Upgraded {upgraded} into {} (report: {REPORT_PATH}).",
                report["output"].as_str().unwrap_or_default()
            )
        }
    }

    fn draw_sources(&mut self, ui: &Ui) {
        ui.text("Sources (Data folder, mod folders or .ba2; later ones override earlier ones):");
        let mut remove = None;
        for (index, source) in self.sources.iter().enumerate() {
            if ui.small_button(format!("x##src_{index}")) {
                remove = Some(index);
            }
            ui.same_line();
            ui.text(source);
        }
        if let Some(index) = remove {
            self.sources.remove(index);
        }
        if ui.button("Add Folder")
            && let Some(path) = pick_folder("Select a Data or mod folder", "")
        {
            self.sources.push(path.display().to_string());
        }
        ui.same_line();
        if ui.button("Add BA2")
            && let Some(path) = pick_file("Select a BA2 archive", &[("BA2 archives", "*.ba2")], "")
        {
            self.sources.push(path.display().to_string());
        }
    }

    fn draw_plugins(&mut self, ui: &Ui) {
        ui.text_disabled("Plugins whose LTEX/TXST records name the terrain layers (load order):");
        let mut remove = None;
        for (index, plugin) in self.plugins.iter().enumerate() {
            if ui.small_button(format!("x##plg_{index}")) {
                remove = Some(index);
            }
            ui.same_line();
            ui.text(plugin);
        }
        if let Some(index) = remove {
            self.plugins.remove(index);
        }
        if ui.button("Add Plugin")
            && let Some(path) = pick_file("Select a plugin", &[("Plugins", "*.esm *.esp *.esl")], "")
        {
            self.plugins.push(path.display().to_string());
        }
    }

    fn draw_classes(&mut self, ui: &Ui) {
        ui.text("Classes:");
        for (index, class) in MaterialClass::ALL.into_iter().enumerate() {
            if index % 5 != 0 {
                ui.same_line();
            }
            let mut on = self.classes.contains(&class);
            if ui.checkbox(format!("{}##cls_{}", capitalized(class.name()), class.name()), &mut on) {
                if on {
                    self.classes.insert(class);
                } else {
                    self.classes.remove(&class);
                }
            }
        }
    }

    fn draw_report(&self, ui: &Ui) {
        let Some(report) = &self.report else { return };
        let summary = &report["summary"];
        ui.spacing();
        let heading = if report["dry_run"].as_bool().unwrap_or(false) { "Dry run" } else { "Upgrade" };
        ui.text(format!(
            "{heading}: {} upgraded, {} skipped, {} textures, {} warnings",
            summary["upgrade"], summary["skipped"], summary["texture_outputs"], summary["warnings"]
        ));
        for (title, key) in [("By class", "by_class"), ("By kind", "by_kind"), ("Skip reasons", "skip_reasons")] {
            let Some(counts) = summary[key].as_object().filter(|counts| !counts.is_empty()) else { continue };
            if let Some(_node) = ui.tree_node(format!("{title}##{key}")) {
                for (name, count) in counts {
                    ui.text(format!("{name}: {count}"));
                }
            }
        }
        let errors = report["result"]["errors"].as_array().map(Vec::as_slice).unwrap_or_default();
        if !errors.is_empty()
            && let Some(_node) = ui.tree_node(format!("Errors ({})##errors", errors.len()))
        {
            for pair in errors.iter().take(ERROR_LIST_LIMIT) {
                ui.text_wrapped(format!("{}: {}", pair[0].as_str().unwrap_or_default(), pair[1].as_str().unwrap_or_default()));
            }
        }
    }
}

impl ToolWindow for V22Upgrader {
    fn id(&self) -> &'static str {
        "material_v22_upgrader"
    }

    fn title(&self) -> &str {
        "BGSM v22+ Upgrader"
    }

    fn default_size(&self) -> [f32; 2] {
        [750.0, 500.0]
    }

    fn draw_content(&mut self, ui: &Ui) {
        self.poll();
        self.draw_sources(ui);
        ui.separator();
        begin_form(ui, "##v22_upgrader", 160.0, || {
            if path_row(ui, "Output mod", &mut self.output_dir)
                && let Some(path) = pick_folder("Select output mod folder", &self.output_dir)
            {
                self.output_dir = path.display().to_string();
            }
            combo_field(ui, "Metal", &METAL_LABELS, &mut self.metal_index);
            if METAL_MODES[self.metal_index] == MetalMode::UserMask
                && path_row(ui, "Metal masks", &mut self.metal_mask_dir)
                && let Some(path) = pick_folder("Select metal mask folder", &self.metal_mask_dir)
            {
                self.metal_mask_dir = path.display().to_string();
            }
        });

        self.draw_classes(ui);
        ui.slider_config("Smoothness gain", 0.25, 2.0).build(&mut self.smoothness_gain);
        ui.checkbox("Compress highlights above knee", &mut self.use_knee);
        if self.use_knee {
            ui.same_line();
            ui.set_next_item_width(scaled(ui, 200.0));
            ui.slider_config("##knee", 0.2, 0.9).build(&mut self.knee);
        }

        ui.checkbox("Materials (.bgsm)", &mut self.include_materials);
        ui.same_line();
        ui.checkbox("NIF texture sets", &mut self.include_nifs);
        ui.same_line();
        ui.checkbox("Terrain layers (LTEX)", &mut self.include_terrain);
        if self.include_terrain {
            ui.checkbox("Write worldspace terrain files (terrain/f4fs/<worldspace>.btd4)", &mut self.terrain_sidecars);
            if self.terrain_sidecars {
                ui.set_next_item_width(scaled(ui, 320.0));
                ui.input_text("Worldspaces (EditorIDs, blank = all)", &mut self.worldspaces).build();
            }
            self.draw_plugins(ui);
        }

        ui.spacing();
        ui.separator();
        if !self.is_running() {
            if ui.button_with_size("Dry Run", [scaled(ui, 120.0), 0.0]) {
                self.start(true);
            }
            ui.same_line();
            if ui.button_with_size("Upgrade", [scaled(ui, 120.0), 0.0]) {
                self.start(false);
            }
        }
        self.draw_report(ui);
    }

    fn draw_footer(&mut self, ui: &Ui) {
        chrome::draw_footer(ui, &mut self.error, &self.result, self.job.as_ref());
    }

    fn settings(&self) -> Value {
        json!({"sources": self.sources, "output_dir": self.output_dir})
    }

    fn cleanup(&mut self) {
        self.job = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_worldspaces_splits_commas_and_spaces() {
        assert_eq!(parse_worldspaces(""), Vec::<String>::new());
        assert_eq!(
            parse_worldspaces(" Commonwealth, DLC03FarHarbor  NukaWorld,,"),
            ["Commonwealth", "DLC03FarHarbor", "NukaWorld"]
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
        let mut tool = V22Upgrader::new(&json!({
            "sources": ["/fixture/SeventySix - Textures01.ba2", "/fixture/Data"],
            "output_dir": "/fixture/out-mod",
        }));
        tool.report = Some(json!({
            "dry_run": false,
            "output": "/fixture/out-mod",
            "summary": {
                "units": 40, "upgrade": 12, "skipped": 3, "texture_outputs": 30, "warnings": 1,
                "by_kind": {"bgsm": 9, "nif": 3},
                "by_class": {"metal": 4, "wood": 5, "stone": 3},
                "skip_reasons": {"already v22": 2, "class off": 1}
            },
            "result": {"written": [], "errors": [["textures/a/b.dds", "unreadable BC7 block"]], "cancelled": false}
        }));
        tool.result = "Upgraded 12 into /fixture/out-mod (report: materialupgrade/upgrade_report.json).".into();
        let mut ctx = Context::create();
        ctx.set_ini_filename(None::<PathBuf>)?;
        fonts::install(&mut ctx);
        theme::apply(ctx.style_mut(), &theme::get_theme(theme::DEFAULT_THEME_ID), &theme::ColorOverrides::new(), 1.0);
        screenshot::render_png(&out, &mut ctx, (800, 760), 12, theme::tokens().background, |ui| {
            ui.window("BGSM v22+ Upgrader")
                .position([0.0, 0.0], Condition::Always)
                .size([800.0, 760.0], Condition::Always)
                .build(|| {
                    tool.draw_content(ui);
                    tool.draw_footer(ui);
                });
        })?;
        Ok(())
    }
}
