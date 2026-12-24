//! `cargo run -p app_texture_tools --example screenshot -- <out.png>`: the tool with a fixture report.

use std::path::PathBuf;

use app_texture_tools::texture_upgrader::{TextureUpgraderTool, fixture_report};
use tool_window::{ToolWindow, chrome};
use ui_kit::dear_app::imgui::Context;
use ui_kit::{fonts, screenshot, theme};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = PathBuf::from(std::env::args().nth(1).expect("output png path"));
    let scale: f32 = std::env::args().skip_while(|a| a != "--scale").nth(1).map_or(1.0, |s| s.parse().expect("--scale <f32>"));
    let mut ctx = Context::create();
    ctx.set_ini_filename(None::<PathBuf>)?;
    fonts::install(&mut ctx);
    theme::apply(ctx.style_mut(), &theme::get_theme("fo4"), &theme::ColorOverrides::new(), scale);
    ctx.style_mut().set_font_scale_main(scale);
    let mut tool = TextureUpgraderTool::new(None);
    tool.mod_dir = "C:/Mods/Cool".into();
    tool.data_dir = "C:/Games/Fallout 4/Data".into();
    tool.show_report(fixture_report());
    let mut visible = true;
    screenshot::render_png(&out, &mut ctx, ((860.0 * scale) as u32, (580.0 * scale) as u32), 12, theme::tokens().background, |ui| {
        chrome::draw_window(ui, "Texture Upgrader", "texture_upgrader", [750.0 * scale, 500.0 * scale], &mut visible, || {
            tool.draw_content(ui);
            tool.draw_footer(ui);
        });
    })
}
