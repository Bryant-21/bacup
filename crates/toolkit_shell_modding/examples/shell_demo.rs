// `cargo run -p toolkit_shell_modding --example shell_demo -- --screenshot <png> [--menu Workspace] [--about] [--indexes-rebuilding]`
use std::path::{Path, PathBuf};
use std::sync::Arc;

use app_texture_tools::texture_upgrader::TextureUpgraderTool;
use dear_app::imgui::{Context, FontId, Ui};
use mk_core::settings::ToolkitSettings;
use toolkit_shell_modding::db_builder::{IndexBackend, Progress, VoiceInputs};
use toolkit_shell::dock::{DockSlot, DockWindow};
use toolkit_shell::frame::{ShellFrame, configure_io};
use toolkit_shell::host::ToolkitHost;
use toolkit_shell_modding::index_host::{ToolkitIndexHost, settings_window_with_index_host};
use toolkit_shell::tool_workspace::ToolWorkspace;
use toolkit_shell::user_guide::UserGuide;
use toolkit_shell_modding::variants::get_variant;
use toolkit_shell::view_menu;
use toolkit_shell::workspace::Workspace;
use toolkit_shell_modding::settings::indexes::{IndexHost, IndexKey};
use ui_kit::{fonts, screenshot, theme};

struct Demo;

impl Workspace for Demo {
    fn id(&self) -> &str {
        "nif"
    }
    fn name(&self) -> &str {
        "NIF Editor"
    }
    fn icon(&self) -> &str {
        "\u{f1b2}"
    }
    fn dock_windows(&self) -> Vec<DockWindow> {
        [
            ("Scene##nif", DockSlot::Left),
            ("Blocks##nif", DockSlot::LeftBottom),
            ("Viewport##nif", DockSlot::Main),
            ("Properties##nif", DockSlot::Right),
            ("Output##nif", DockSlot::Bottom),
        ]
        .into_iter()
        .map(|(label, slot)| DockWindow { label: label.into(), slot, visible_by_default: true })
        .collect()
    }
    fn draw_window(&mut self, ui: &Ui, label: &str) -> anyhow::Result<()> {
        ui.text(format!("{label} panel"));
        Ok(())
    }
    fn draw_menu(&mut self, ui: &Ui) {
        view_menu::draw(ui, &["Scene##nif", "Blocks##nif", "Viewport##nif", "Properties##nif", "Output##nif"]);
    }
    fn toolbar(&mut self, ui: &Ui, _icon_font: FontId) -> bool {
        for icon in ["\u{f15b}", "\u{f07c}", "\u{f0c7}"] {
            ui.button(icon);
            ui.same_line();
        }
        true
    }
    fn user_guide(&self) -> Option<UserGuide> {
        UserGuide::from_body("NIF Editor", "nif", "# NIF Editor\n\nOpen a mesh, pick a block, edit its properties.")
    }
}

/// Stalls inside the first index so the Indexes page is captured mid-rebuild.
struct StalledBackend;

impl IndexBackend for StalledBackend {
    fn build_swf(&self, _: &str, _: Option<&Path>, _: &Path, log: &dyn Fn(&str)) -> Result<(), String> {
        log("Indexing 1,234/4,000 files");
        std::thread::sleep(std::time::Duration::from_secs(600));
        Ok(())
    }
    fn voice_cache_path(&self, _: &VoiceInputs) -> Result<Option<PathBuf>, String> {
        Ok(None)
    }
    fn build_voice_reference(&self, _: &VoiceInputs, _: bool, _: Progress) -> Result<usize, String> {
        Ok(0)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (mut out, mut menu, mut about, mut rebuilding) = (None, None, false, false);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--screenshot" => out = args.next().map(PathBuf::from),
            "--menu" => menu = args.next(),
            "--about" => about = true,
            "--indexes-rebuilding" => rebuilding = true,
            other => panic!("unknown argument {other}"),
        }
    }
    let out = out.ok_or("--screenshot <png> is required")?;

    let dir = std::env::temp_dir().join(format!("shell_demo_{}", std::process::id()));
    let settings = ToolkitSettings::from_path(dir.join("toolkit_settings.json"), dir.join("editor.json"));
    let workspaces: Vec<Box<dyn Workspace>> = vec![
        Box::new(Demo),
        Box::new(ToolWorkspace::new("texture_upgrader", "Texture Upgrader", "TU", TextureUpgraderTool::new(None))),
    ];
    let mut host = ToolkitHost::new(settings, workspaces);
    let mut frame = ShellFrame::new(get_variant("full")?, &host, None).with_settings_window(toolkit_shell_modding::settings::settings_window(None, None));
    view_menu::set_visible("Log", true);
    view_menu::set_visible("Help##nif", true);
    if let Some(menu) = &menu {
        frame.open_menu(menu);
    }
    if about {
        frame.open_about();
    }
    if rebuilding {
        let mut index_host = ToolkitIndexHost::new(&dir, dir.join("data"), Arc::new(StalledBackend));
        frame.settings_window = settings_window_with_index_host(index_host.clone(), None);
        index_host.start_rebuild("fo4", host.settings(), None, &[IndexKey::Swf, IndexKey::VoiceReference]);
        frame.settings_window.open("indexes", host.settings());
    }

    let mut ctx = Context::create();
    ctx.set_ini_filename(None::<PathBuf>)?;
    fonts::install(&mut ctx);
    theme::apply(ctx.style_mut(), &theme::get_theme(theme::DEFAULT_THEME_ID), &theme::ColorOverrides::new(), 1.0);
    configure_io(ctx.io_mut());
    log::info!("shell_demo started");
    let result = screenshot::render_png(&out, &mut ctx, (1600, 900), 12, theme::tokens().background, |ui| {
        frame.draw(ui, &mut host, None);
    });
    let _ = std::fs::remove_dir_all(&dir);
    result
}
