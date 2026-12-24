// Renders the condition editor offscreen: `cargo run -p app_catalog_editor --example condition_editor -- --out <png>`.
use std::path::PathBuf;

use app_catalog_editor::widgets::conditions::{ConditionHost, ConditionState, draw as draw_conditions, new_condition};
use app_catalog_editor::widgets::templates::{build, by_template_id, set_chain_mode, set_form};
use serde_json::Value;
use ui_kit::dear_app::imgui::{Condition, Context};
use ui_kit::{fonts, screenshot, theme};

struct Names;

impl ConditionHost for Names {
    fn describe(&self, key: &str) -> Option<String> {
        (key == "MyMod.esp:000810").then(|| "Scrounger [PERK] MyMod.esp:000810".to_string())
    }
    fn request_pick(&mut self, _: &str, _: &[&str], _: &str) {}
    fn take_landed(&mut self, _: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn section_keys(&self, _: &str) -> Vec<String> {
        Vec::new()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut scale = 1.0f32;
    let mut out = PathBuf::from("condition_editor.png");
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--scale" => scale = args.next().expect("--scale needs a value").parse().expect("--scale <f32>"),
            "--out" => out = PathBuf::from(args.next().expect("--out needs a value")),
            other => panic!("unknown argument {other}"),
        }
    }
    let mut perk = build(by_template_id("perk").unwrap(), None);
    set_form(&mut perk, "MyMod.esp:000810");
    let mut rows = vec![perk, build(by_template_id("level").unwrap(), None), build(by_template_id("night").unwrap(), None), new_condition(105)];
    set_chain_mode(&mut rows[..3], "any");
    let value = Value::Array(rows);
    let mut state = ConditionState { editing: Some(1), filter: String::new() };
    let mut ctx = Context::create();
    ctx.set_ini_filename(None::<PathBuf>)?;
    fonts::install(&mut ctx);
    theme::apply(ctx.style_mut(), &theme::get_theme(theme::DEFAULT_THEME_ID), &theme::ColorOverrides::new(), scale);
    ctx.style_mut().set_font_scale_main(scale);
    screenshot::render_png(&out, &mut ctx, ((760.0 * scale) as u32, (900.0 * scale) as u32), 12, theme::tokens().background, |ui| {
        let viewport = ui.main_viewport();
        ui.window("Conditions").position(viewport.work_pos(), Condition::Always).size(viewport.work_size(), Condition::Always).build(|| {
            draw_conditions(ui, "Conditions", &value, &mut Names, &mut state, "demo");
        });
    })
}
