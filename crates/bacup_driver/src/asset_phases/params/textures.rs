use mk_core::game_profiles::RemixProfile;
use serde::Serialize;

use crate::asset_phases::namespace::AssetEnv;
use crate::model::models::AssetRef;

/// The profile's remix multipliers, or the defaults for a source profile without one. (`RemixProfile::to_json`
/// also carries `role_formats`; the phase params must not.)
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct TextureRemixParams {
    pub ao_multiplier: f64,
    pub specular_multiplier: f64,
    pub gloss_multiplier: f64,
    pub spec_offset: f64,
}

pub fn texture_remix_params(remix: Option<&RemixProfile>) -> TextureRemixParams {
    match remix {
        Some(remix) => TextureRemixParams {
            ao_multiplier: remix.ao_multiplier,
            specular_multiplier: remix.specular_multiplier,
            gloss_multiplier: remix.gloss_multiplier,
            spec_offset: remix.spec_offset,
        },
        None => TextureRemixParams { ao_multiplier: 0.5, specular_multiplier: 1.0, gloss_multiplier: 1.0, spec_offset: 0.8 },
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum TextureEntry {
    Path(String),
    Routed { source_path: String, output_subpath: String },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TextureParams {
    pub textures: Vec<TextureEntry>,
    pub source_extracted: String,
    pub skip_existing: bool,
    pub target_format_overrides: serde_json::Map<String, serde_json::Value>,
    pub use_gpu: bool,
    pub pbr_carry: bool,
    pub landscape_mip_flooding: bool,
    pub gpu_min_pixels: u64,
    #[serde(flatten)]
    pub remix: Option<TextureRemixParams>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversion_workers: Option<u64>,
}

/// `remix` is `None` only when the orchestrator has no source profile at all.
pub fn build_texture_params(env: &AssetEnv, tex_assets: &[AssetRef], remix: Option<TextureRemixParams>) -> TextureParams {
    let ctx = env.ctx;
    let textures = tex_assets
        .iter()
        .filter_map(|asset| {
            let texture_path = asset.resolved_path.clone().filter(|p| !p.is_empty()).unwrap_or_else(|| asset.source_path.clone());
            if texture_path.is_empty() {
                return None;
            }
            let output_subpath = env.output_subpath_or_scol(asset);
            Some(if output_subpath.is_empty() {
                TextureEntry::Path(texture_path)
            } else {
                TextureEntry::Routed { source_path: texture_path, output_subpath: output_subpath.replace('\\', "/") }
            })
        })
        .collect();
    let source_extracted = [ctx.source_data_dir.as_deref(), ctx.target_extracted_dir.as_deref()]
        .into_iter()
        .flatten()
        .find(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    TextureParams {
        textures,
        source_extracted,
        skip_existing: !ctx.overwrite_existing,
        target_format_overrides: serde_json::Map::new(),
        use_gpu: !ctx.force_cpu_textures,
        pbr_carry: ctx.pbr_carry,
        landscape_mip_flooding: ctx.texture_landscape_mip_flooding,
        gpu_min_pixels: 512 * 512,
        remix,
        conversion_workers: ctx.conversion_workers.map(|n| n as u64),
    }
}
