use glam::camera::rh::{proj::directx, view};
use glam::{Mat4, Vec2, Vec3};

const ORBIT_SENSITIVITY: f32 = 0.3;
const PAN_SENSITIVITY: f32 = 0.003;
const ZOOM_SENSITIVITY: f32 = 0.08;
const ZOOM_SCROLL_FACTOR: f32 = 1.1;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum NavStyle {
    Default,
    Blender,
    #[default]
    ThreeDsMax,
}

/// Mouse and keyboard state for one frame, mapped from the app's input layer.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct NavInput {
    pub wheel: f32,
    pub mouse_delta: Vec2,
    pub lmb: bool,
    pub rmb: bool,
    pub mmb: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Debug, Clone)]
pub struct OrbitCamera {
    pub azimuth: f32,
    pub elevation: f32,
    pub distance: f32,
    pub target: Vec3,
    pub fov: f32,
    pub near: f32,
    pub far: f32,
    pub nav_style: NavStyle,
    framed_radius: f32,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            azimuth: 45.0,
            elevation: 25.0,
            distance: 50.0,
            target: Vec3::ZERO,
            fov: 45.0,
            near: 0.1,
            far: 10000.0,
            nav_style: NavStyle::default(),
            framed_radius: 0.0,
        }
    }
}

impl OrbitCamera {
    pub fn eye_position(&self) -> Vec3 {
        let az = self.azimuth.to_radians();
        let el = self.elevation.to_radians();
        self.target
            + self.distance * Vec3::new(el.cos() * az.cos(), el.cos() * az.sin(), el.sin())
    }

    pub fn view_matrix(&self) -> Mat4 {
        view::look_at_mat4(self.eye_position(), self.target, Vec3::Z)
    }

    /// Depth 0..1 (wgpu). The GL matrix is this one with z remapped from -1..1.
    pub fn projection_matrix(&self, aspect: f32) -> Mat4 {
        directx::perspective(self.fov.to_radians(), aspect, self.near, self.far)
    }

    pub fn clamp_elevation(&mut self) {
        self.elevation = self.elevation.clamp(-89.0, 89.0);
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.azimuth -= dx * ORBIT_SENSITIVITY;
        self.elevation += dy * ORBIT_SENSITIVITY;
        self.clamp_elevation();
    }

    pub fn pan(&mut self, dx: f32, dy: f32) {
        let view = self.view_matrix();
        let right = view.row(0).truncate();
        let up = view.row(1).truncate();
        let scale = self.distance * PAN_SENSITIVITY;
        self.target -= right * dx * scale;
        self.target += up * dy * scale;
    }

    pub fn zoom(&mut self, delta: f32) {
        if delta > 0.0 {
            self.distance /= ZOOM_SCROLL_FACTOR;
        } else if delta < 0.0 {
            self.distance *= ZOOM_SCROLL_FACTOR;
        }
        self.distance = self.distance.max(0.1);
        self.sync_far_plane();
    }

    pub fn zoom_drag(&mut self, dy: f32) {
        self.distance *= 1.0 + dy * ZOOM_SENSITIVITY;
        self.distance = self.distance.max(0.1);
        self.sync_far_plane();
    }

    fn sync_far_plane(&mut self) {
        if self.framed_radius <= 0.0 {
            return;
        }
        let margin = (self.framed_radius * 0.1).max(1.0);
        self.far = self.far.max(self.distance + self.framed_radius + margin);
    }

    pub fn frame_on_bounds(&mut self, center: Vec3, radius: f32) {
        self.target = center;
        self.distance = radius * 2.5;
        self.framed_radius = radius.max(0.0);
        let margin = (self.framed_radius * 0.1).max(1.0);
        self.far = 10000.0_f32.max(self.distance + self.framed_radius + margin);
    }

    pub fn set_front(&mut self) {
        self.set_angles(90.0, 0.0);
    }

    pub fn set_back(&mut self) {
        self.set_angles(-90.0, 0.0);
    }

    pub fn set_side(&mut self) {
        self.set_angles(0.0, 0.0);
    }

    pub fn set_right(&mut self) {
        self.set_side();
    }

    pub fn set_left(&mut self) {
        self.set_angles(180.0, 0.0);
    }

    pub fn set_top(&mut self) {
        self.set_angles(90.0, 89.0);
    }

    fn set_angles(&mut self, azimuth: f32, elevation: f32) {
        self.azimuth = azimuth;
        self.elevation = elevation;
    }

    pub fn handle_input(&mut self, input: NavInput) {
        if input.wheel != 0.0 {
            self.zoom(input.wheel);
        }
        let d = input.mouse_delta;
        if d == Vec2::ZERO {
            return;
        }
        match self.nav_style {
            NavStyle::ThreeDsMax => {
                if input.alt && input.mmb {
                    self.orbit(d.x, d.y);
                } else if input.mmb {
                    self.pan(d.x, d.y);
                } else if input.alt && input.rmb {
                    self.zoom_drag(d.y);
                }
            }
            NavStyle::Blender => {
                if input.shift && input.mmb {
                    self.pan(d.x, d.y);
                } else if input.mmb {
                    self.orbit(d.x, d.y);
                }
            }
            NavStyle::Default => {
                if input.ctrl && input.shift && input.lmb {
                    self.pan(d.x, d.y);
                } else if input.ctrl && input.lmb {
                    self.orbit(d.x, d.y);
                } else if input.mmb {
                    self.pan(d.x, d.y);
                }
            }
        }
    }
}
