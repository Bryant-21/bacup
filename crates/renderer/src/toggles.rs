#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderToggles {
    pub diffuse: bool,
    pub normal: bool,
    pub specular: bool,
    pub env_map: bool,
    pub vertex_colors: bool,
    pub lighting: bool,
    pub show_vertices: bool,
    pub ssao: bool,
    pub shadows: bool,
    /// Global mesh opacity, 0.0 to 1.0.
    pub mesh_alpha: f32,
    pub shading: ShadingTuning,
    /// Draw every mesh as if its material were two-sided: no back-face culling, back faces lit.
    pub double_sided: bool,
}

/// The viewport's only shading control: the linear exposure multiplier of the display transform
/// (`includes/output.glsl`). Materials are shaded with each game's own maths, so there are no boosts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadingTuning {
    pub exposure: f32,
}

impl Default for ShadingTuning {
    fn default() -> Self {
        Self { exposure: 1.0 }
    }
}

impl Default for RenderToggles {
    fn default() -> Self {
        Self {
            diffuse: true,
            normal: true,
            specular: true,
            env_map: true,
            vertex_colors: true,
            lighting: true,
            show_vertices: false,
            ssao: false,
            shadows: false,
            mesh_alpha: 1.0,
            shading: ShadingTuning::default(),
            double_sided: false,
        }
    }
}
