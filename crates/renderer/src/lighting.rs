use glam::Vec3;

use crate::shading::AMBIENT_GROUND_RATIO;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ScenePreset {
    #[default]
    Studio,
    Dramatic,
    Outdoor,
}

impl ScenePreset {
    pub const ALL: [ScenePreset; 3] = [ScenePreset::Studio, ScenePreset::Dramatic, ScenePreset::Outdoor];

    pub fn name(self) -> &'static str {
        match self {
            ScenePreset::Studio => "studio",
            ScenePreset::Dramatic => "dramatic",
            ScenePreset::Outdoor => "outdoor",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.name() == name)
    }

    fn colors(self) -> Colors {
        match self {
            ScenePreset::Studio => Colors {
                ambient: Vec3::new(0.15, 0.15, 0.18),
                fill: Vec3::new(0.15, 0.15, 0.17),
                key: Vec3::new(1.0, 1.0, 1.0),
            },
            ScenePreset::Dramatic => Colors {
                ambient: Vec3::new(0.08, 0.08, 0.10),
                fill: Vec3::new(0.10, 0.10, 0.12),
                key: Vec3::new(1.2, 1.15, 1.1),
            },
            ScenePreset::Outdoor => Colors {
                ambient: Vec3::new(0.20, 0.22, 0.28),
                fill: Vec3::new(0.12, 0.12, 0.14),
                key: Vec3::new(1.1, 1.05, 0.95),
            },
        }
    }
}

struct Colors {
    ambient: Vec3,
    fill: Vec3,
    key: Vec3,
}

struct LightTypeSpec {
    tint: Vec3,
    ambient_tint: Vec3,
    intensity: f32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum LightType {
    #[default]
    Standard,
    SoftWhite,
    WarmWhite,
    CoolWhite,
    Daylight,
    Overcast,
    IndoorFluorescent,
    Tungsten,
    Moonlight,
    Neon,
    Red,
    Green,
}

impl LightType {
    pub const ALL: [LightType; 12] = [
        LightType::Standard,
        LightType::SoftWhite,
        LightType::WarmWhite,
        LightType::CoolWhite,
        LightType::Daylight,
        LightType::Overcast,
        LightType::IndoorFluorescent,
        LightType::Tungsten,
        LightType::Moonlight,
        LightType::Neon,
        LightType::Red,
        LightType::Green,
    ];

    pub fn name(self) -> &'static str {
        match self {
            LightType::Standard => "standard",
            LightType::SoftWhite => "soft_white",
            LightType::WarmWhite => "warm_white",
            LightType::CoolWhite => "cool_white",
            LightType::Daylight => "daylight",
            LightType::Overcast => "overcast",
            LightType::IndoorFluorescent => "indoor_fluorescent",
            LightType::Tungsten => "tungsten",
            LightType::Moonlight => "moonlight",
            LightType::Neon => "neon",
            LightType::Red => "red",
            LightType::Green => "green",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LightType::Standard => "Standard (neutral white)",
            LightType::SoftWhite => "Soft White (2700K)",
            LightType::WarmWhite => "Warm White (3000K)",
            LightType::CoolWhite => "Cool White (4000K)",
            LightType::Daylight => "Daylight (5600K)",
            LightType::Overcast => "Overcast Sky (6500K)",
            LightType::IndoorFluorescent => "Indoor Fluorescent",
            LightType::Tungsten => "Tungsten / Candlelight",
            LightType::Moonlight => "Moonlight",
            LightType::Neon => "Neon (cool cyan)",
            LightType::Red => "Red Light",
            LightType::Green => "Green Light",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|light| light.name() == name)
    }

    fn spec(self) -> LightTypeSpec {
        let (tint, ambient_tint, intensity) = match self {
            LightType::Standard => (Vec3::ONE, Vec3::ONE, 1.0),
            LightType::SoftWhite => (Vec3::new(1.0, 0.87, 0.72), Vec3::new(1.0, 0.92, 0.82), 0.95),
            LightType::WarmWhite => (Vec3::new(1.0, 0.90, 0.78), Vec3::new(1.0, 0.94, 0.85), 1.0),
            LightType::CoolWhite => (Vec3::new(0.95, 0.97, 1.0), Vec3::new(0.94, 0.96, 1.0), 1.05),
            LightType::Daylight => (Vec3::new(0.90, 0.94, 1.0), Vec3::new(0.88, 0.93, 1.0), 1.1),
            LightType::Overcast => (Vec3::new(0.85, 0.90, 1.0), Vec3::new(0.82, 0.88, 1.0), 0.9),
            LightType::IndoorFluorescent => (Vec3::new(0.95, 1.0, 0.92), Vec3::new(0.92, 0.97, 0.90), 1.0),
            LightType::Tungsten => (Vec3::new(1.0, 0.78, 0.50), Vec3::new(1.0, 0.85, 0.65), 0.85),
            LightType::Moonlight => (Vec3::new(0.70, 0.78, 1.0), Vec3::new(0.60, 0.68, 0.90), 0.55),
            LightType::Neon => (Vec3::new(0.70, 1.0, 0.95), Vec3::new(0.60, 0.85, 0.82), 1.1),
            LightType::Red => (Vec3::new(1.0, 0.25, 0.20), Vec3::new(0.90, 0.30, 0.25), 0.95),
            LightType::Green => (Vec3::new(0.25, 1.0, 0.30), Vec3::new(0.30, 0.85, 0.35), 0.95),
        };
        LightTypeSpec { tint, ambient_tint, intensity }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct PointLight {
    pub position: Vec3,
    pub color: Vec3,
    pub radius: f32,
    pub const_atten: f32,
    pub linear_atten: f32,
    pub quad_atten: f32,
}

/// Uniform values for one lighting setup, using the GLSL names in the field docs.
/// The shader block mirrors these fields in std140 order.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct LightUniforms {
    /// `ambientCol`
    pub ambient_col: Vec3,
    /// `lightDir0` / `lightCol0`
    pub light_dir0: Vec3,
    pub light_col0: Vec3,
    /// `lightDir1` / `lightCol1`
    pub light_dir1: Vec3,
    pub light_col1: Vec3,
    /// `lightDir2` / `lightCol2` (mirror light, zero when disabled)
    pub light_dir2: Vec3,
    pub light_col2: Vec3,
    /// `mirrorLightEnabled`
    pub mirror_light_enabled: f32,
    /// `numPointLights`
    pub num_point_lights: i32,
    /// `pointLightPos` / `pointLightCol` / `pointLightRadius` and the three attenuation arrays
    pub point_light_pos: [Vec3; 4],
    pub point_light_col: [Vec3; 4],
    pub point_light_radius: [f32; 4],
    pub point_light_const_atten: [f32; 4],
    pub point_light_linear_atten: [f32; 4],
    pub point_light_quad_atten: [f32; 4],
    /// The studio rig (`crate::shading`): `studioFillCol` along `lightDir1`, always on, and the sky/ground
    /// hemisphere `ambientSky` / `ambientGround`. `light_col1` and `ambient_col` above keep the
    /// skylight-gated values for the families that still read them.
    pub studio_fill_col: Vec3,
    pub ambient_sky: Vec3,
    pub ambient_ground: Vec3,
}

#[derive(Debug, Clone)]
pub struct LightingSetup {
    pub key_heading: f32,
    pub key_pitch: f32,
    pub fill_heading: f32,
    pub fill_pitch: f32,
    pub mirror_light: bool,
    pub key_intensity: f32,
    pub skylight: bool,
    pub point_lights: Vec<PointLight>,
    /// Set when the shadow map must be re-rendered (light type or key drag changed).
    pub shadow_dirty: bool,
    preset: ScenePreset,
    light_type: LightType,
}

impl Default for LightingSetup {
    fn default() -> Self {
        Self {
            key_heading: 110.0,
            key_pitch: -21.0,
            fill_heading: -135.0,
            fill_pitch: -15.0,
            mirror_light: false,
            key_intensity: 1.0,
            skylight: false,
            point_lights: Vec::new(),
            shadow_dirty: true,
            preset: ScenePreset::Studio,
            light_type: LightType::Standard,
        }
    }
}

impl LightingSetup {
    pub fn preset(&self) -> ScenePreset {
        self.preset
    }

    pub fn set_preset(&mut self, preset: ScenePreset) {
        self.preset = preset;
    }

    pub fn light_type(&self) -> LightType {
        self.light_type
    }

    pub fn set_light_type(&mut self, light_type: LightType) {
        self.light_type = light_type;
        self.shadow_dirty = true;
    }

    pub fn key_color(&self) -> Vec3 {
        let spec = self.light_type.spec();
        self.preset.colors().key * spec.tint * spec.intensity
    }

    pub fn fill_color(&self) -> Vec3 {
        self.preset.colors().fill * self.light_type.spec().tint
    }

    pub fn ambient_color(&self) -> Vec3 {
        self.preset.colors().ambient * self.light_type.spec().ambient_tint
    }

    pub fn key_dir(&self) -> Vec3 {
        heading_pitch_to_dir(self.key_heading, self.key_pitch)
    }

    pub fn fill_dir(&self) -> Vec3 {
        heading_pitch_to_dir(self.fill_heading, self.fill_pitch)
    }

    /// The key light reflected across the vertical axis (heading negated).
    pub fn mirror_dir(&self) -> Vec3 {
        heading_pitch_to_dir(-self.key_heading, self.key_pitch)
    }

    pub fn uniforms(&self) -> LightUniforms {
        let key = self.key_color() * self.key_intensity;
        let (fill, ambient) = if self.skylight {
            (self.fill_color(), self.ambient_color())
        } else {
            (Vec3::ZERO, Vec3::splat(0.05))
        };
        let sky = self.ambient_color();
        let mut uniforms = LightUniforms {
            ambient_col: ambient,
            studio_fill_col: self.fill_color(),
            ambient_sky: sky,
            ambient_ground: sky * AMBIENT_GROUND_RATIO,
            light_dir0: self.key_dir().normalize(),
            light_col0: key,
            light_dir1: self.fill_dir().normalize(),
            light_col1: fill,
            mirror_light_enabled: if self.mirror_light { 1.0 } else { 0.0 },
            ..LightUniforms::default()
        };
        if self.mirror_light {
            uniforms.light_dir2 = self.mirror_dir().normalize();
            uniforms.light_col2 = key;
        }
        let n = self.point_lights.len().min(4);
        uniforms.num_point_lights = n as i32;
        for (i, light) in self.point_lights.iter().take(4).enumerate() {
            uniforms.point_light_pos[i] = light.position;
            uniforms.point_light_col[i] = light.color;
            uniforms.point_light_radius[i] = light.radius;
            uniforms.point_light_const_atten[i] = light.const_atten;
            uniforms.point_light_linear_atten[i] = light.linear_atten;
            uniforms.point_light_quad_atten[i] = light.quad_atten;
        }
        uniforms
    }

    pub fn update_key_light_drag(&mut self, dx: f32, dy: f32) {
        self.key_heading -= dx * 200.0;
        self.key_pitch = (self.key_pitch + dy * 200.0).clamp(-89.0, 89.0);
        self.shadow_dirty = true;
    }
}

fn heading_pitch_to_dir(heading: f32, pitch: f32) -> Vec3 {
    let h = heading.to_radians();
    let p = pitch.to_radians();
    Vec3::new(p.cos() * h.sin(), p.cos() * h.cos(), -p.sin())
}
