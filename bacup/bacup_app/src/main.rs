#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use bacup_app::app::{App, fixture_install_path};
use bacup_app::fixtures;
use bacup_app::services::RealServices;
use bacup_driver::real_driver::RealDriver;
use dear_app::imgui::Context;
use mk_core::paths::AppPaths;
use dear_app::{
    AppConfig, Application, EventContext, FrameContext, GpuContext, InitContext, InitializedContext, PrepareFrameContext,
    RunError,
};
use ui_kit::{screenshot, theme};

struct Window {
    app: App,
    install_path: String,
    theme_id: Option<String>,
    scale: f32,
}

impl Drop for Window {
    fn drop(&mut self) {
        bacup_app::shutdown::on_exit(&mut self.app);
    }
}

impl Application for Window {
    fn configure_imgui(&mut self, context: &mut InitContext<'_>) -> Result<(), RunError> {
        self.app.attach(context.imgui(), self.install_path.clone(), self.theme_id.as_deref(), self.scale);
        Ok(())
    }

    fn initialized(&mut self, context: &mut InitializedContext<'_>, _gpu: &mut GpuContext<'_>) -> Result<(), RunError> {
        #[cfg(windows)]
        set_window_icon(context.window());
        Ok(())
    }

    fn event(&mut self, context: &mut EventContext<'_>) -> Result<(), RunError> {
        ui_kit::dpi::event(context);
        Ok(())
    }

    fn prepare_frame(&mut self, context: &mut PrepareFrameContext<'_>) -> Result<(), RunError> {
        ui_kit::dpi::prepare_frame(context);
        bacup_app::screens::main_view::intro_video::upload_textures(context);
        Ok(())
    }

    fn frame(&mut self, context: &mut FrameContext<'_>) -> Result<(), RunError> {
        self.app.draw(context.ui());
        if self.app.quit {
            context.request_exit();
        }
        Ok(())
    }
}

struct Args {
    screenshot: Option<PathBuf>,
    fixture: Option<String>,
    width: u32,
    height: u32,
    frames: u32,
    scale: f32,
    settings_scroll: f32,
    theme_id: Option<String>,
    crash_test: bool,
}

fn parse_args() -> Args {
    let mut args = Args {
        screenshot: None,
        fixture: None,
        width: 1280,
        height: 760,
        frames: 12,
        scale: 1.0,
        settings_scroll: 0.0,
        theme_id: None,
        crash_test: false,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(flag) = iter.next() {
        let mut value = || iter.next().unwrap_or_else(|| panic!("{flag} needs a value"));
        match flag.as_str() {
            "--screenshot" => args.screenshot = Some(PathBuf::from(value())),
            "--fixture" => args.fixture = Some(value()),
            "--width" => args.width = value().parse().expect("--width is an integer"),
            "--height" => args.height = value().parse().expect("--height is an integer"),
            "--frames" => args.frames = value().parse().expect("--frames is an integer"),
            "--scale" => args.scale = value().parse().expect("--scale is a number"),
            "--settings-scroll" => args.settings_scroll = value().parse().expect("--settings-scroll is a number"),
            "--theme" => args.theme_id = Some(value()),
            #[cfg(debug_assertions)]
            "--crash-test" => args.crash_test = true,
            other => panic!("unknown argument {other}"),
        }
    }
    args
}

fn build_app(fixture: Option<&str>) -> Result<App, String> {
    match fixture {
        Some(name) => fixtures::build(name),
        None => {
            let (paths, settings) = bacup_driver::services_impl::open_context();
            Ok(App::new(settings, Box::new(RealDriver::new(paths)), Box::new(RealServices)))
        }
    }
}

/// Title bar (`ICON_SMALL`) and taskbar (`ICON_BIG`) icons from resource 1, the icon `build.rs` embeds.
#[cfg(windows)]
fn set_window_icon(window: &winit::window::Window) {
    use winit::platform::windows::{IconExtWindows, WindowExtWindows};
    match winit::window::Icon::from_resource(1, None) {
        Ok(icon) => {
            window.set_taskbar_icon(Some(icon.clone()));
            window.set_window_icon(Some(icon));
        }
        Err(error) => log::warn!("Window icon: resource 1 not loaded: {error}"),
    }
}

/// A release BACUP.exe is a GUI-subsystem exe: started from a terminal it has no stdout, so `--fixture list`
/// and the stderr log echo borrow the terminal's console. Redirected handles are kept.
#[cfg(all(windows, not(debug_assertions)))]
fn attach_parent_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE};
    // SAFETY: plain Win32 calls without pointers; AttachConsole fails harmlessly when there is no parent console.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(all(windows, not(debug_assertions)))]
    attach_parent_console();
    let args = parse_args();
    if args.fixture.as_deref() == Some("list") {
        println!("{}", fixtures::NAMES.join("\n"));
        return Ok(());
    }
    if args.fixture.is_none() && args.screenshot.is_none() {
        match bacup_app::crash::install(&AppPaths::discover().logs_dir()) {
            Some(log) => eprintln!("Log file: {}", log.display()),
            None => eprintln!("Log file unavailable"),
        }
        if args.crash_test {
            panic!("--crash-test");
        }
    }
    let mut app = build_app(args.fixture.as_deref())?;
    let install_path = fixture_install_path(args.screenshot.as_deref());
    match &args.screenshot {
        Some(path) => {
            let mut ctx = Context::create();
            app.attach(&mut ctx, install_path, args.theme_id.as_deref(), args.scale);
            if let Some(main) = &mut app.main {
                main.settings_scroll = args.settings_scroll;
            }
            screenshot::render_png(path, &mut ctx, (args.width, args.height), args.frames, theme::tokens().background, |ui| {
                app.draw(ui)
            })
        }
        None => {
            let config = AppConfig {
                window_title: "B.A.C.U.P. Bethesda Asset Converter Universal Platform".to_owned(),
                window_size: (args.width as f64, args.height as f64),
                clear_color: theme::appearance_tokens(theme::get_theme(&app.theme_id(args.theme_id.as_deref())).light).background,
                ..AppConfig::default()
            };
            let window = Window { app, install_path, theme_id: args.theme_id, scale: args.scale };
            Ok(dear_app::run(config, window)?)
        }
    }
}
