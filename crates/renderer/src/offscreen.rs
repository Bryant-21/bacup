use std::path::Path;

use crate::camera::OrbitCamera;
use crate::error::{RenderError, Result};
use crate::gpu::Gpu;
use crate::lighting::LightingSetup;
use crate::scene::SceneRenderer;
use crate::texture::{AssetContext, TextureCache};
use crate::nif::upload::load_nif_to_scene;

/// Reads a 2D `Rgba8Unorm`/`Rgba8UnormSrgb` texture (needs `COPY_SRC`) back as a top-down image.
pub fn read_rgba(gpu: &Gpu, texture: &wgpu::Texture) -> Result<image::RgbaImage> {
    if !matches!(texture.format(), wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb) {
        return Err(RenderError::Asset(format!("read_rgba: unsupported format {:?}", texture.format())));
    }
    let (width, height) = (texture.width(), texture.height());
    let row_bytes = width * 4;
    let padded_row = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("read_rgba"),
        size: u64::from(padded_row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("read_rgba") });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| {
        let _ = tx.send(result);
    });
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| RenderError::Device(e.to_string()))?;
    rx.recv()
        .map_err(|e| RenderError::Device(e.to_string()))?
        .map_err(|e| RenderError::Device(e.to_string()))?;
    let mapped = buffer.slice(..).get_mapped_range().map_err(|e| RenderError::Device(e.to_string()))?;
    let mut pixels = Vec::with_capacity((row_bytes * height) as usize);
    for row in mapped.chunks_exact(padded_row as usize) {
        pixels.extend_from_slice(&row[..row_bytes as usize]);
    }
    drop(mapped);
    image::RgbaImage::from_raw(width, height, pixels)
        .ok_or_else(|| RenderError::Asset("read_rgba: pixel buffer size mismatch".to_owned()))
}

pub fn render_nif_offscreen(
    gpu: &Gpu,
    path: &Path,
    assets: &AssetContext,
    camera: &OrbitCamera,
    lighting: &LightingSetup,
    w: u32,
    h: u32,
) -> Result<image::RgbaImage> {
    let mut renderer = SceneRenderer::new(gpu);
    renderer.ensure_game_backend(gpu, assets.game);
    renderer.update_default_env(gpu, assets);
    renderer.ensure_fbo(gpu, w, h);
    renderer.scene_root = Some(load_nif_to_scene(gpu, &mut TextureCache::default(), path, assets)?);
    renderer.try_render(gpu, camera, lighting)?;
    let texture = renderer
        .color_texture()
        .ok_or_else(|| RenderError::Asset("render_nif_offscreen: no render target".to_owned()))?;
    read_rgba(gpu, texture)
}
