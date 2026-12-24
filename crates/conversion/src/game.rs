//! The games a conversion run names.

/// The `as_str()` strings are used as map-file name components; `from_str` parses the same lowercase identifiers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Game {
    Fo3,
    Fnv,
    #[default]
    Fo4,
    Fo76,
    Skyrim,
    SkyrimSe,
    Starfield,
    Oblivion,
}

/// Where a converted mod leaves the runtime catalogs its companion mod's F4SE plugin reads.
pub const LEGENDS_RUNTIME_DIR: &str = "F4SE/Plugins/B21_LegendsOfTheWasteland";
pub const NORTHERN_FABLES_RUNTIME_DIR: &str = "F4SE/Plugins/B21_NorthernFables";
/// FusionFramework's own catalogs (the shared Elder Scrolls bow runtime reads `Weapons/`).
pub const FUSION_FRAMEWORK_RUNTIME_DIR: &str = "F4SE/Plugins/FusionFramework";

impl Game {
    pub fn companion_runtime_dir(self) -> &'static str {
        match self {
            Self::Skyrim | Self::SkyrimSe => NORTHERN_FABLES_RUNTIME_DIR,
            _ => LEGENDS_RUNTIME_DIR,
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "fo3" => Some(Self::Fo3),
            "fnv" => Some(Self::Fnv),
            "fo4" => Some(Self::Fo4),
            "fo76" => Some(Self::Fo76),
            "skyrim" => Some(Self::Skyrim),
            "skyrimse" => Some(Self::SkyrimSe),
            "starfield" => Some(Self::Starfield),
            "oblivion" => Some(Self::Oblivion),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Fo3 => "fo3",
            Self::Fnv => "fnv",
            Self::Fo4 => "fo4",
            Self::Fo76 => "fo76",
            Self::Skyrim => "skyrim",
            Self::SkyrimSe => "skyrimse",
            Self::Starfield => "starfield",
            Self::Oblivion => "oblivion",
        }
    }

    /// True for FNV and FO3: their pairs share every legacy phase, fixup and rule, and per-game differences sit behind `Family`.
    pub fn is_legacy_fallout(self) -> bool {
        matches!(self, Self::Fnv | Self::Fo3)
    }

    /// Root folder segment of converted legacy Fallout assets (`meshes/<root>/`, `textures/<root>/`); `None` for other games.
    pub fn legacy_asset_root(self) -> Option<&'static str> {
        conv_core::legacy_assets::legacy_asset_root(self.as_str())
    }
}

/// A deferred-translation reason: records that need a separate pipeline pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeferredKind {
    FnvLegacyScripting,
    /// The record belongs to a later stage (the creature batch).
    V2Pipeline,
}

/// What a translate pass decided about a dropped or deferred record.
#[derive(Debug)]
pub struct Decision {
    pub kind: conv_legacy_model::sym::Sym,
    pub message: String,
}
