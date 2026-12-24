// `cargo run -p toolkit_shell_modding --example viewport3d_demo -- --screenshot <png> [--nif <path>] [--assets <dir>]`
use std::path::PathBuf;

use dear_app::imgui::Condition;
use dear_app::{AppConfig, Application, FrameContext, GpuContext, RunError, run};
use renderer::{AssetContext, GameId, TextureCache, load_nif_to_scene, read_rgba};
use toolkit_shell_modding::viewport3d::Viewport3d;

const ORBIT_FRAME: u32 = 3;
const RESIZE_FRAME: u32 = 6;
const CAPTURE_FRAME: u32 = 12;

struct Demo {
    nif: PathBuf,
    assets: AssetContext,
    screenshot: Option<PathBuf>,
    viewport: Option<Viewport3d>,
    frame: u32,
}

impl Demo {
    fn load(&self, viewport: &mut Viewport3d) -> Result<(), Box<dyn std::error::Error>> {
        let gpu = viewport.gpu().clone();
        viewport.renderer.ensure_game_backend(&gpu, self.assets.game);
        viewport.renderer.update_default_env(&gpu, &self.assets);
        viewport.renderer.scene_root = Some(load_nif_to_scene(&gpu, &mut TextureCache::default(), &self.nif, &self.assets)?);
        viewport.frame_scene();
        Ok(())
    }
}

impl Application for Demo {
    fn gpu_lost(&mut self, _: &mut GpuContext<'_>) -> Result<(), RunError> {
        self.viewport = None;
        Ok(())
    }

    fn frame(&mut self, context: &mut FrameContext<'_>) -> Result<(), RunError> {
        let ui = context.ui();
        if self.viewport.is_none() {
            let mut viewport = Viewport3d::new(context.gpu());
            self.load(&mut viewport).map_err(|e| RunError::Recovery { message: format!("load {}: {e}", self.nif.display()) })?;
            self.viewport = Some(viewport);
        }
        let viewport = self.viewport.as_mut().expect("created above");
        if self.frame == ORBIT_FRAME {
            viewport.camera.azimuth += 40.0;
            viewport.camera.elevation += 10.0;
        }
        let window_size = if self.frame < RESIZE_FRAME { [640.0, 480.0] } else { [800.0, 600.0] };
        let mut result = Ok(());
        ui.window("Viewport").position([20.0, 20.0], Condition::Always).size(window_size, Condition::Always).build(|| {
            let avail = ui.content_region_avail();
            result = viewport.draw(ui, context.gpu(), avail).map(|_| ());
        });
        result.map_err(|e| RunError::Recovery { message: e.to_string() })?;

        self.frame += 1;
        if let Some(path) = &self.screenshot
            && self.frame == CAPTURE_FRAME
        {
            let texture = viewport.renderer.color_texture().ok_or_else(|| RunError::Recovery { message: "no render target".into() })?;
            let image = read_rgba(viewport.gpu(), texture).map_err(|e| RunError::Recovery { message: e.to_string() })?;
            image.save(path).map_err(|e| RunError::Recovery { message: e.to_string() })?;
            println!(
                "viewport3d_demo: fbo {}x{} registrations {} azimuth {:.1} saved {}",
                image.width(),
                image.height(),
                viewport.registrations(),
                viewport.camera.azimuth,
                path.display()
            );
            context.request_exit();
        }
        Ok(())
    }
}

fn main() -> Result<(), RunError> {
    let parity = PathBuf::from(std::env::var("MK_PARITY_DIR").expect("MK_PARITY_DIR is not set")).join("u2/fixture/fo4");
    let mut args = std::env::args().skip(1);
    let (mut nif, mut assets_dir, mut screenshot) = (parity.join("meshes/weapons/10mmpistol/10mmpistol.nif"), parity.clone(), None);
    while let Some(flag) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| panic!("{flag} needs a value"));
        match flag.as_str() {
            "--nif" => nif = value().into(),
            "--assets" => assets_dir = value().into(),
            "--screenshot" => screenshot = Some(PathBuf::from(value())),
            other => panic!("unknown argument {other}"),
        }
    }
    let assets = AssetContext { texture_dirs: vec![assets_dir], archives: Vec::new(), game: GameId::Fo4 };
    let config = AppConfig { window_title: "viewport3d demo".into(), window_size: (900.0, 700.0), ..AppConfig::default() };
    run(config, Demo { nif, assets, screenshot, viewport: None, frame: 0 })
}
