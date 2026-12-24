use glam::Mat4;

use crate::backend::GameIbl;
use crate::backend::fo4::Fo4Resources;
use crate::error::Result;
use crate::gpu::Gpu;
use crate::lighting::LightUniforms;
use crate::scene::SceneRenderer;

pub const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub const NORMAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

const BACKGROUND: wgpu::Color = wgpu::Color { r: 0.18, g: 0.18, b: 0.20, a: 1.0 };
const FBO_DEBOUNCE_PX: u32 = 8;

#[derive(Debug, Default, Clone, Copy)]
pub struct FrameInfo {
    pub view: Mat4,
    pub proj: Mat4,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Fo4,
    Sf,
}

/// Colour, view-space normals and sampled depth, plus the composite target the SSAO pass writes.
pub(crate) struct Targets {
    pub size: (u32, u32),
    /// Clear colour of the scene pass, copied from `SceneRenderer::bg_color` each frame.
    pub background: wgpu::Color,
    pub color: wgpu::Texture,
    pub color_view: wgpu::TextureView,
    pub normal_view: wgpu::TextureView,
    pub depth_view: wgpu::TextureView,
    pub composite: wgpu::Texture,
    pub composite_view: wgpu::TextureView,
}

/// Shadow-map inputs of the FO4 program. `map` is bound as a filterable float `texture2D`; without it shadows are off.
pub(crate) struct ShadowInputs {
    pub map: Option<wgpu::TextureView>,
    pub light_space: Mat4,
}

impl Default for ShadowInputs {
    fn default() -> Self {
        Self { map: None, light_space: Mat4::IDENTITY }
    }
}

#[derive(Default)]
pub(crate) struct FrameState {
    pub targets: Option<Targets>,
    /// Set by the composite pass when SSAO produced the image to show.
    pub composited: bool,
    pub lighting: LightUniforms,
    pub shadow: ShadowInputs,
    pub ibl: GameIbl,
    pub fo4: Option<Fo4Resources>,
    pub post: Option<crate::post::PostResources>,
    pub sf: crate::backend::sf::SfBackend,
}

fn target_texture(
    gpu: &Gpu,
    label: &str,
    (w, h): (u32, u32),
    format: wgpu::TextureFormat,
    extra: wgpu::TextureUsages,
) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | extra,
        view_formats: &[],
    })
}

impl FrameState {
    /// Create or resize the targets; resizes smaller than 8 px on both axes are ignored.
    pub fn ensure_fbo(&mut self, gpu: &Gpu, w: u32, h: u32) {
        let size = (w.max(1), h.max(1));
        if let Some(t) = &self.targets
            && t.size.0.abs_diff(size.0) < FBO_DEBOUNCE_PX
            && t.size.1.abs_diff(size.1) < FBO_DEBOUNCE_PX
        {
            return;
        }
        let copy_src = wgpu::TextureUsages::COPY_SRC;
        let color = target_texture(gpu, "renderer colour", size, COLOR_FORMAT, copy_src);
        let normal = target_texture(gpu, "renderer normals", size, NORMAL_FORMAT, wgpu::TextureUsages::empty());
        let depth = target_texture(gpu, "renderer depth", size, DEPTH_FORMAT, wgpu::TextureUsages::empty());
        let composite = target_texture(gpu, "renderer composite", size, COLOR_FORMAT, copy_src);
        let view = |t: &wgpu::Texture| t.create_view(&wgpu::TextureViewDescriptor::default());
        self.targets = Some(Targets {
            size,
            background: BACKGROUND,
            color_view: view(&color),
            normal_view: view(&normal),
            depth_view: view(&depth),
            composite_view: view(&composite),
            color,
            composite,
        });
    }

    pub fn shown(&self) -> Option<(&wgpu::Texture, &wgpu::TextureView)> {
        let t = self.targets.as_ref()?;
        Some(if self.composited { (&t.composite, &t.composite_view) } else { (&t.color, &t.color_view) })
    }
}

/// Opens a pass over the scene targets. `clear` clears colour and normals to the background and depth to 1;
/// otherwise the pass loads what earlier passes drew.
pub(crate) fn begin_scene_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    targets: &Targets,
    clear: bool,
) -> wgpu::RenderPass<'e> {
    let color_op = if clear { wgpu::LoadOp::Clear(targets.background) } else { wgpu::LoadOp::Load };
    let attachment = |view| {
        Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load: color_op, store: wgpu::StoreOp::Store },
        })
    };
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("scene"),
        color_attachments: &[attachment(&targets.color_view), attachment(&targets.normal_view)],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &targets.depth_view,
            depth_ops: Some(wgpu::Operations {
                load: if clear { wgpu::LoadOp::Clear(1.0) } else { wgpu::LoadOp::Load },
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

pub(crate) fn render_frame(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo) -> Result<()> {
    renderer.frame.composited = false;
    if let Some(targets) = &mut renderer.frame.targets {
        let [r, g, b] = renderer.bg_color.map(f64::from);
        targets.background = wgpu::Color { r, g, b, a: 1.0 };
    }
    crate::post::render_shadows(renderer, gpu, frame)?;
    if renderer.frame.sf.has_scene() {
        return crate::backend::sf::render_frame(renderer, gpu, frame);
    }
    crate::backend::fo4::draw_opaque(renderer, gpu, frame)?;
    crate::grid::draw(renderer, gpu, frame)?;
    crate::particles::draw(renderer, gpu, frame)?;
    crate::backend::fo4::draw_transparent(renderer, gpu, frame)?;
    crate::debug_modes::draw(renderer, gpu, frame)?;
    crate::overlay::draw_all(renderer, gpu, frame)?;
    crate::post::render_ssao(renderer, gpu, frame)?;
    crate::post::composite(renderer, gpu, frame)?;
    Ok(())
}
