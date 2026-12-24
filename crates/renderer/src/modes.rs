use std::collections::BTreeSet;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RenderMode {
    #[default]
    Textured,
    Wireframe,
    Normals,
    UvChecker,
    Unlit,
}

impl RenderMode {
    pub const ALL: [RenderMode; 5] = [
        RenderMode::Textured,
        RenderMode::Wireframe,
        RenderMode::Normals,
        RenderMode::UvChecker,
        RenderMode::Unlit,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RenderMode::Textured => "Textured",
            RenderMode::Wireframe => "Wireframe",
            RenderMode::Normals => "Normals",
            RenderMode::UvChecker => "UV Checker",
            RenderMode::Unlit => "Unlit",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderModeManager {
    enabled: BTreeSet<RenderMode>,
    mode: RenderMode,
}

impl Default for RenderModeManager {
    fn default() -> Self {
        Self {
            enabled: BTreeSet::from([RenderMode::Textured]),
            mode: RenderMode::Textured,
        }
    }
}

impl RenderModeManager {
    pub fn mode(&self) -> RenderMode {
        self.mode
    }

    /// Exclusive selection: only `mode` stays enabled.
    pub fn set_mode(&mut self, mode: RenderMode) {
        self.enabled = BTreeSet::from([mode]);
        self.mode = mode;
    }

    pub fn set_enabled(&mut self, mode: RenderMode, enabled: bool) {
        if enabled {
            self.enabled.insert(mode);
            self.mode = mode;
        } else {
            self.enabled.remove(&mode);
            if self.mode == mode {
                self.mode = self.enabled.first().copied().unwrap_or(RenderMode::Textured);
            }
        }
    }

    pub fn toggle_mode(&mut self, mode: RenderMode) {
        self.set_enabled(mode, !self.is_enabled(mode));
    }

    pub fn is_enabled(&self, mode: RenderMode) -> bool {
        self.enabled.contains(&mode)
    }

    pub fn active_modes(&self) -> Vec<RenderMode> {
        self.enabled.iter().copied().collect()
    }

    pub fn should_draw_textured_base(&self) -> bool {
        !self.is_enabled(RenderMode::UvChecker) && self.is_enabled(RenderMode::Textured)
    }

    /// Value for the `toggle_lighting` shader uniform; only UNLIT forces it off.
    pub fn toggle_lighting_override(&self) -> Option<f32> {
        self.is_enabled(RenderMode::Unlit).then_some(0.0)
    }

    /// Value for the `u_normal_length` shader uniform while NORMALS is on.
    pub fn normal_length_override(&self) -> Option<f32> {
        self.is_enabled(RenderMode::Normals).then_some(0.5)
    }

    pub fn label(&self) -> String {
        if self.enabled.is_empty() {
            return "None".to_owned();
        }
        self.enabled.iter().map(|mode| mode.label()).collect::<Vec<_>>().join(", ")
    }
}
