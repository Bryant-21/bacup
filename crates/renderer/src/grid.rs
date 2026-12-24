use std::sync::Arc;

use crate::error::Result;
use crate::frame::{FrameInfo, begin_scene_pass};
use crate::gpu::Gpu;
use crate::overlay::{DrawStyle, LineBatch, LineBuffer, OverlayPrograms};
use crate::scene::SceneRenderer;

pub const GRID_COLOR: [f32; 4] = [0.3, 0.3, 0.3, 0.85];
pub const X_AXIS_COLOR: [f32; 4] = [0.8, 0.15, 0.15, 1.0];
pub const Y_AXIS_COLOR: [f32; 4] = [0.15, 0.75, 0.15, 1.0];

/// Line-list geometry for the ground grid: pairs of vertices are segments.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub lines: Vec<[f32; 3]>,
    pub x_axis: [[f32; 3]; 2],
    pub y_axis: [[f32; 3]; 2],
}

impl Grid {
    pub fn new(size: f32, step: f32) -> Self {
        let n = if step > 0.0 { (size / step) as i32 } else { 50 };
        let mut lines = Vec::new();
        for j in -n..=n {
            let v = j as f32 * step;
            if v.abs() < step * 0.01 {
                continue;
            }
            lines.extend([[v, -size, 0.0], [v, size, 0.0], [-size, v, 0.0], [size, v, 0.0]]);
        }
        Self {
            lines,
            x_axis: [[-size, 0.0, 0.0], [size, 0.0, 0.0]],
            y_axis: [[0.0, -size, 0.0], [0.0, size, 0.0]],
        }
    }
}

/// ~10x the scene radius with ~50 divisions, or 200 / 4 for an empty scene.
pub fn grid_for_scene_radius(scene_radius: f32) -> Grid {
    if scene_radius > 0.0 {
        let size = scene_radius * 10.0;
        Grid::new(size, size / 50.0)
    } else {
        Grid::new(200.0, 4.0)
    }
}

impl Grid {
    /// Lines, then the X axis, then the Y axis: three draws in order, one pixel wide.
    pub fn line_batch(&self) -> LineBatch {
        let mut batch = LineBatch::new(1.0);
        batch.push_pairs(&self.lines, GRID_COLOR);
        batch.push(self.x_axis[0], self.x_axis[1], X_AXIS_COLOR);
        batch.push(self.y_axis[0], self.y_axis[1], Y_AXIS_COLOR);
        batch
    }
}

#[derive(Default, Clone)]
pub(crate) struct GridCache {
    programs: Option<Arc<OverlayPrograms>>,
    uploaded: Option<(Grid, Option<LineBuffer>)>,
}

impl std::fmt::Debug for GridCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GridCache").finish_non_exhaustive()
    }
}

/// Grid pass: blended, depth-tested lines after the opaque pass and before the transparent one.
pub(crate) fn draw(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo) -> Result<()> {
    let SceneRenderer { grid, grid_visible, grid_cache, frame: state, .. } = renderer;
    let (true, Some(grid), Some(targets)) = (*grid_visible, grid.as_ref(), state.targets.as_ref()) else {
        return Ok(());
    };
    let programs = match &grid_cache.programs {
        Some(programs) => programs.clone(),
        None => {
            let programs = Arc::new(OverlayPrograms::new(gpu)?);
            grid_cache.programs = Some(programs.clone());
            programs
        }
    };
    if grid_cache.uploaded.as_ref().is_none_or(|(uploaded, _)| uploaded != grid) {
        grid_cache.uploaded = Some((grid.clone(), programs.upload_lines(gpu, &grid.line_batch())));
    }
    let Some((_, Some(lines))) = &grid_cache.uploaded else { return Ok(()) };
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("grid") });
    {
        let mut pass = begin_scene_pass(&mut encoder, targets, false);
        let style = DrawStyle { depth_test: true, blend: true };
        programs.draw_lines(gpu, &mut pass, lines, frame.proj * frame.view, (frame.width, frame.height), style);
    }
    gpu.queue.submit([encoder.finish()]);
    Ok(())
}
