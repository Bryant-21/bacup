//! On `Application::gpu_lost` drop the `Viewport3d`; in `gpu_recreated` build a new one and reload the file.
use dear_app::imgui::{MouseButton, Ui};
use dear_app::wgpu;
use dear_app::{ExternalTextureError, ExternalTextureHandle, GpuApi};
use glam::{Vec2, Vec3};
use renderer::camera::NavInput;
use renderer::scene::SceneNode;
use renderer::{Gpu, LightingSetup, OrbitCamera, SceneRenderer};

pub struct Viewport3d {
    pub renderer: SceneRenderer,
    pub camera: OrbitCamera,
    pub lighting: LightingSetup,
    gpu: Gpu,
    texture: Option<ExternalTextureHandle>,
    shown: Option<wgpu::Texture>,
    registrations: u32,
}

impl Viewport3d {
    pub fn new(gpu: &GpuApi<'_>) -> Self {
        let gpu = Gpu::from_app(gpu.device(), gpu.queue());
        Self {
            renderer: SceneRenderer::new(&gpu),
            camera: OrbitCamera::default(),
            lighting: LightingSetup::default(),
            gpu,
            texture: None,
            shown: None,
            registrations: 0,
        }
    }

    pub fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    /// Counts (re)registrations of the colour target with ImGui, one per FBO reallocation.
    pub fn registrations(&self) -> u32 {
        self.registrations
    }

    pub fn frame_scene(&mut self) {
        let Some(root) = &self.renderer.scene_root else { return };
        let (mut lo, mut hi) = (Vec3::splat(1e30), Vec3::splat(-1e30));
        union_bounds(root, &mut lo, &mut hi);
        if lo.x > hi.x {
            (lo, hi) = (Vec3::splat(-0.5), Vec3::splat(0.5));
        }
        self.camera.frame_on_bounds((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));
    }

    /// Returns the screen-space top-left of the image for overlays.
    pub fn draw(&mut self, ui: &Ui, gpu: &mut GpuApi<'_>, size: [f32; 2]) -> Result<[f32; 2], ExternalTextureError> {
        self.renderer.ensure_fbo(&self.gpu, size[0].max(1.0) as u32, size[1].max(1.0) as u32);
        self.renderer.render(&self.gpu, &self.camera, &self.lighting);
        self.sync_texture(gpu)?;
        let origin = ui.cursor_screen_pos();
        if let Some(handle) = self.texture {
            ui.image(gpu.resolve_external_texture(handle)?, size);
            if ui.is_item_hovered() {
                self.camera.handle_input(nav_input(ui));
            }
        }
        Ok(origin)
    }

    pub fn release(&mut self, gpu: &mut GpuApi<'_>) {
        if let Some(handle) = self.texture.take() {
            let _ = gpu.unregister_external_texture(handle);
        }
    }

    fn sync_texture(&mut self, gpu: &mut GpuApi<'_>) -> Result<(), ExternalTextureError> {
        let Some(texture) = self.renderer.color_texture() else { return Ok(()) };
        if self.shown.as_ref() == Some(texture) {
            return Ok(());
        }
        let view = self.renderer.color_view();
        match self.texture {
            Some(handle) => gpu.update_external_texture(handle, view)?,
            None => self.texture = Some(gpu.register_external_texture(view)?),
        }
        self.registrations += 1;
        self.shown = Some(texture.clone());
        Ok(())
    }
}

fn union_bounds(node: &SceneNode, lo: &mut Vec3, hi: &mut Vec3) {
    if !node.visible {
        return;
    }
    if !node.meshes.is_empty() && node.bound_radius > 0.0 {
        *lo = lo.min(node.bound_center - Vec3::splat(node.bound_radius));
        *hi = hi.max(node.bound_center + Vec3::splat(node.bound_radius));
    }
    for child in &node.children {
        union_bounds(child, lo, hi);
    }
}

fn nav_input(ui: &Ui) -> NavInput {
    let io = ui.io();
    let [dx, dy] = io.mouse_delta();
    NavInput {
        wheel: io.mouse_wheel(),
        mouse_delta: Vec2::new(dx, dy),
        lmb: io.mouse_down(MouseButton::Left),
        rmb: io.mouse_down(MouseButton::Right),
        mmb: io.mouse_down(MouseButton::Middle),
        ctrl: io.key_ctrl(),
        shift: io.key_shift(),
        alt: io.key_alt(),
    }
}
