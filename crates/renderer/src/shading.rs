//! Game-accurate material shading under a fixed studio rig: the contract every shader family follows.
//!
//! # Clean-room rule
//! The shading maths of each game is written fresh in our own GLSL from notes that describe it as formulas and
//! constants (FO4: fo4-lightbox `docs/engine-notes.md`; F4FS docs; public Skyrim knowledge). Game shader files,
//! bytecode, disassembly or text transcribed from them (`.fxp`, DXBC, decompiled HLSL, the F4FS
//! `bsdf_vanilla_brdf.hlsli`-style transcriptions) are never copied into this crate. Read them to learn the maths;
//! write the code yourself, in this crate's structure.
//!
//! # What the viewport models
//! The game's own surface maths (BRDF, colour spaces, material inputs) under a neutral studio rig. It does not
//! model weather, imagespace, bloom, eye adaptation or the game's tonemap.
//!
//! # Interface for a family (FO4, Skyrim SE, FO76, Starfield, Gamebryo)
//! * Inputs: the default program's uniform block is `includes/fo4_params.glsl` (`Fo4Params` here), shared by
//!   every family. A family may add its own block at set 0 binding 1 (FO76 does). Texture slots follow
//!   `backend::fo4::Fo4Resources::default_slots`.
//! * Colour spaces: textures are bound as UNORM. Decode colour maps with `srgbToLinear` and colour constants as
//!   the game does (`includes/color_space.glsl`); normal, specular and mask maps are raw data.
//! * Light: read the rig from the block. Key `lightDir0/lightCol0` (receives the shadow), fill
//!   `lightDir1/studioFillCol`, mirror `lightDir2/lightCol2` when `mirrorLightEnabled`, NIF point lights, and the
//!   hemisphere `ambientSky/ambientGround` through `studioAmbient` (`includes/studio_rig.glsl`). Colours are linear
//!   irradiance-style values (a white key on a white Lambert surface facing it gives 1.0). Directions are world
//!   space, Z up, towards the light. Reflections sample the material's own environment map, else the studio
//!   default (slot 3). `lightCol1` and `ambientCol` are skylight-gated values kept for families not yet on this
//!   contract.
//! * Output: write `outputTransform(linearHdr, exposure)` (`includes/output.glsl`) to `fragColor.rgb`. That is the
//!   only display transform; `exposure` is [`crate::ShadingTuning::exposure`].
//! * Selection: `families::shader_family` maps a [`crate::GameId`] to its [`crate::ShaderFamily`] and
//!   `families::fragment_path` to its `compose/*.frag`. A new family adds a variant and a path there.
//!
//! Families on the contract: FO4, Skyrim SE, FO76 (studio cubes normalised to the rig's ambient level), FO3/FNV
//! (`fo3_default.frag`) and Starfield (SFScene and the FO4 backend's Starfield path both draw with
//! `sf_scene/sf_scene.frag`, which reads the rig and exposure from its own block). The legacy Gamebryo family
//! (`ob_default.frag`, which no game maps to any more) still lights in gamma space with the legacy values.

/// The hemisphere's ground colour as a fraction of its sky colour (a neutral grey floor bounce).
pub const AMBIENT_GROUND_RATIO: f32 = 0.45;

/// `shadingModel` in the params block: which lit variant of the family's fragment shader runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ShadingModel {
    #[default]
    Default = 0,
    /// FO4 skin tint / face; Skyrim skin tint and facegen.
    Skin = 1,
    Hair = 2,
    /// Skyrim eye environment map.
    Eye = 3,
    /// Skyrim multilayer parallax (inner layer under a refracting outer layer).
    MultiLayerParallax = 4,
}

/// `srgbDecodedMask` bits in the params blocks: colour slots whose texture came from an sRGB-flagged DDS, which the
/// loader already decoded to linear ([`crate::texture::Texture2d::srgb_decoded`]). FO4, Skyrim SE and effect shaders
/// decode every other colour texture themselves, so each sample is decoded once. FO76 reads its textures as the
/// game's views do (flagged decoded, unflagged raw), which is what the loader already gives it.
///
/// Deliberate difference: the FO4/SSE engine probably decodes an sRGB-flagged mod texture twice (the view and the
/// shader), so it looks darker in game than here. The viewport shows the colour the texture states.
pub mod srgb_decoded {
    pub const DIFFUSE: i32 = 1;
    pub const GLOW: i32 = 2;
    pub const GREYSCALE: i32 = 4;
    pub const CUBEMAP: i32 = 8;
    pub const INNER_LAYER: i32 = 16;
}

/// `lightFlags` bits in the params block.
pub mod light_flags {
    pub const BACK_LIGHTING: i32 = 1;
    pub const RIM_LIGHTING: i32 = 2;
    pub const SOFT_LIGHTING: i32 = 4;
    pub const MODEL_SPACE_NORMALS: i32 = 8;
    /// FO4 subsurface wrap (`SubsurfaceLightingRolloff`).
    pub const WRAP: i32 = 16;
    pub const ENV_MAP: i32 = 32;
    pub const TWO_SIDED: i32 = 64;
    /// Skyrim: the glow slot holds an emissive map (shader type Glow); otherwise a skin/rim/soft mask.
    pub const GLOW_MAP: i32 = 128;
    /// FO3/FNV parallax: a height map in the inner-layer slot.
    pub const PARALLAX: i32 = 256;
    /// FO3/FNV Envmap_Light_Fade.
    pub const ENV_LIGHT_FADE: i32 = 512;
    /// FO3/FNV without Shader Flags 2 Vertex_Colors: the mesh's colour stream is not a colour (hair stores data).
    pub const NO_VERTEX_COLORS: i32 = 1024;
    /// FO3/FNV WaterShaderProperty.
    pub const WATER: i32 = 2048;
    /// FO4/Skyrim Tree_Anim (NIF Shader Flags 2 bit 29, BGSM `Tree`): vertex alpha is a wind weight, not opacity.
    pub const TREE_ANIM: i32 = 4096;
}
