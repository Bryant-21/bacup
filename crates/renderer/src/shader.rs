//! Shader loading and GLSL preprocessing.
//!
//! Sources are read from a shaders directory at runtime, `#include`s are resolved and `#define`s injected
//! by GLSL preprocessor rules, then the text goes to naga's GLSL front end (GLSL 450).

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use encase::ShaderType;
use mk_core::paths::AppPaths;
use regex::{Captures, Regex};

use crate::error::{RenderError, Result};

static INCLUDE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?m)^\s*#include\s+"([^"]+)"\s*$"#).expect("include regex"));

/// Default shaders directory: the crate's own `shaders/` folder.
pub fn default_shader_dir() -> PathBuf {
    AppPaths::discover().crate_resource_dir("renderer", mk_core::dev_manifest_dir!(), "shaders")
}

/// Recursively inlines `#include "path"` directives from `include_map` (path -> content).
pub fn resolve_includes(source: &str, include_map: &HashMap<String, String>) -> Result<String> {
    resolve_inner(source, include_map, &mut Vec::new())
}

fn resolve_inner(source: &str, include_map: &HashMap<String, String>, seen: &mut Vec<String>) -> Result<String> {
    let mut failure = None;
    let out = INCLUDE_RE.replace_all(source, |caps: &Captures| {
        let path = &caps[1];
        if seen.iter().any(|p| p == path) {
            failure.get_or_insert_with(|| RenderError::Asset(format!("Circular include detected: {path}")));
            return String::new();
        }
        let Some(content) = include_map.get(path) else {
            failure.get_or_insert_with(|| RenderError::Asset(format!("Include not found: {path}")));
            return String::new();
        };
        seen.push(path.to_owned());
        let resolved = resolve_inner(content, include_map, seen);
        seen.pop();
        match resolved {
            Ok(text) => text,
            Err(err) => {
                failure.get_or_insert(err);
                String::new()
            }
        }
    });
    match failure {
        Some(err) => Err(err),
        None => Ok(out.into_owned()),
    }
}

/// Inserts `#define` lines (sorted by name) right after the `#version` line, or prepends them.
pub fn inject_defines(source: &str, defines: &BTreeMap<String, Option<String>>) -> String {
    if defines.is_empty() {
        return source.to_owned();
    }
    let block = defines
        .iter()
        .map(|(name, value)| match value {
            Some(value) => format!("#define {name} {value}"),
            None => format!("#define {name}"),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut lines: Vec<&str> = source.split('\n').collect();
    match lines.iter().position(|line| line.trim().starts_with("#version")) {
        Some(index) => {
            lines.insert(index + 1, &block);
            lines.join("\n")
        }
        None => format!("{block}\n{source}"),
    }
}

/// Reads a shader source file with LF line endings: `inject_defines` splits on `\n`, and a CRLF checkout
/// (`core.autocrlf=true`) would otherwise leave `\r` at the end of every line.
fn read_shader_text(path: &Path) -> std::io::Result<String> {
    Ok(source_vfs::read_to_string(path)?.replace("\r\n", "\n"))
}

/// Reads every `.glsl` under `includes/` and `materials/` into `"subdir/name.glsl" -> text`.
pub fn load_include_map(shaders_dir: &Path) -> Result<HashMap<String, String>> {
    let mut map = HashMap::new();
    for subdir in ["includes", "materials"] {
        let Ok(entries) = std::fs::read_dir(shaders_dir.join(subdir)) else { continue };
        for entry in entries {
            let path = entry.map_err(|e| RenderError::Asset(e.to_string()))?.path();
            if path.extension().is_some_and(|ext| ext == "glsl") {
                let name = path.file_name().expect("file name").to_string_lossy();
                let text = read_shader_text(&path).map_err(|e| RenderError::Asset(format!("{}: {e}", path.display())))?;
                map.insert(format!("{subdir}/{name}"), text);
            }
        }
    }
    Ok(map)
}

/// A composed program's GLSL text, ready for [`glsl_module`].
#[derive(Debug, Clone)]
pub struct ComposedSource {
    pub vertex: String,
    pub fragment: String,
}

/// Picks the `compose/` pair for `role` ("default" or "effect") and `game_id`, resolves includes, and injects
/// `defines` into the fragment shader only.
pub fn compose_source(
    shaders_dir: &Path,
    role: &str,
    game_id: &str,
    defines: &BTreeMap<String, Option<String>>,
) -> Result<ComposedSource> {
    let compose = shaders_dir.join("compose");
    let frag_name = if role == "default" {
        if matches!(game_id, "gamebryo" | "ob_default") {
            "ob_default.frag".to_owned()
        } else {
            format!("{game_id}_default.frag")
        }
    } else {
        format!("shared_{role}.frag")
    };
    let game_vert = compose.join(format!("{game_id}_{role}.vert"));
    let vert_path = if source_vfs::exists(&game_vert) { game_vert } else { compose.join(format!("shared_{role}.vert")) };
    let read = |path: &Path| {
        read_shader_text(path)
            .map_err(|e| RenderError::Asset(format!("Composed shader not found: {}: {e}", path.display())))
    };
    let frag_src = read(&compose.join(frag_name))?;
    let vert_src = read(&vert_path)?;
    let include_map = load_include_map(shaders_dir)?;
    let fragment = inject_defines(&resolve_includes(&frag_src, &include_map)?, defines);
    let vertex = resolve_includes(&vert_src, &include_map)?;
    Ok(ComposedSource { vertex, fragment })
}

/// Compiles GLSL 450 through naga. Errors surface through the device's error scopes, so callers that want
/// them as values wrap the call and the pipeline build in `push_error_scope(Validation)`.
pub fn glsl_module(device: &wgpu::Device, label: &str, source: &str, stage: wgpu::naga::ShaderStage) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Glsl { shader: Cow::Owned(source.to_owned()), stage, defines: &[] },
    })
}

// encase 0.13 ships no glam impls, and the orphan rule bars adding them here, so the block uses array newtypes.
macro_rules! std140_wrapper {
    ($name:ident, $glam:ty, $inner:ty, $to_inner:ident, $impl_macro:ident!($($dims:tt)*)) => {
        #[derive(Debug, Clone, Copy, Default)]
        pub struct $name(pub $inner);
        impl AsRef<$inner> for $name {
            fn as_ref(&self) -> &$inner {
                &self.0
            }
        }
        impl AsMut<$inner> for $name {
            fn as_mut(&mut self) -> &mut $inner {
                &mut self.0
            }
        }
        impl From<$inner> for $name {
            fn from(value: $inner) -> Self {
                Self(value)
            }
        }
        impl From<$glam> for $name {
            fn from(value: $glam) -> Self {
                Self(value.$to_inner())
            }
        }
        encase::$impl_macro!($($dims)*, $name, f32; using AsRef AsMut From);
    };
}

std140_wrapper!(V3, glam::Vec3, [f32; 3], to_array, impl_vector!(3));
std140_wrapper!(V4, glam::Vec4, [f32; 4], to_array, impl_vector!(4));
std140_wrapper!(M4, glam::Mat4, [[f32; 4]; 4], to_cols_array_2d, impl_matrix!(4, 4));

/// One element of a std140 `float[N]`: uniform arrays need a 16-byte stride, which encase asserts.
#[derive(Debug, Clone, Copy, Default, ShaderType)]
pub struct Std140F32 {
    #[shader(size(16))]
    pub value: f32,
}

/// Mirror of the `Params` block in `shaders/includes/fo4_params.glsl` (member order is the layout).
#[derive(Debug, Clone, Default, ShaderType)]
pub struct Fo4Params {
    pub u_mvp: M4,
    pub u_model: M4,
    pub u_view: M4,
    pub uv_scale_offset: V4,
    pub light_space_matrix: M4,

    pub spec_color: V3,
    pub glow_color: V3,
    pub light_dir0: V3,
    pub light_col0: V3,
    pub light_dir1: V3,
    pub light_col1: V3,
    pub ambient_col: V3,
    pub light_dir2: V3,
    pub light_col2: V3,
    pub camera_pos: V3,
    pub point_light_pos: [V3; 4],
    pub point_light_col: [V3; 4],

    pub point_light_radius: [Std140F32; 4],
    pub point_light_const_atten: [Std140F32; 4],
    pub point_light_linear_atten: [Std140F32; 4],
    pub point_light_quad_atten: [Std140F32; 4],

    pub num_point_lights: i32,
    pub alpha_flags: i32,

    pub has_specular_map: f32,
    pub has_normal_map: f32,
    pub has_env_map: f32,
    pub has_env_mask: f32,
    pub has_emit: f32,
    pub has_glow_map: f32,
    pub greyscale_color: f32,
    pub palette_scale: f32,
    pub env_map_scale: f32,
    pub normal_scale: f32,
    pub toggle_diffuse: f32,
    pub toggle_normal: f32,
    pub toggle_spec: f32,
    pub toggle_lighting: f32,
    pub toggle_vertex_color: f32,
    pub toggle_env_map: f32,
    pub spec_strength: f32,
    pub spec_glossiness: f32,
    pub fresnel_power: f32,
    pub glow_mult: f32,
    pub mirror_light_enabled: f32,
    pub alpha_threshold: f32,
    pub shadow_enabled: f32,
    pub mrt_enabled: f32,
    pub u_mesh_alpha: f32,

    pub studio_fill_col: V3,
    pub ambient_sky: V3,
    pub ambient_ground: V3,
    pub tint_color: V4,
    pub inner_layer: V4,
    pub exposure: f32,
    pub shading_model: i32,
    pub light_flags: i32,
    pub backlight_power: f32,
    pub rim_power: f32,
    pub soft_lighting: f32,
    pub wrap_rolloff: f32,
    pub material_alpha: f32,
    pub spec_enabled: f32,
    pub inner_layer_env: f32,
    /// `shading::srgb_decoded` bits: colour slots the loader already decoded to linear.
    pub srgb_decoded_mask: i32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_shader_tree_composes_like_lf() {
        let files = [
            ("compose/fo4_default.frag", "#version 450\n#include \"includes/common.glsl\"\nvoid main() {}\n"),
            ("compose/shared_default.vert", "#version 450\nvoid main() {}\n"),
            ("includes/common.glsl", "// common\n"),
        ];
        let defines = BTreeMap::from([("HAS_PALETTE".to_owned(), None)]);
        let compose = |eol: &str| {
            let dir = tempfile::tempdir().unwrap();
            for (name, text) in files {
                let path = dir.path().join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, text.replace('\n', eol)).unwrap();
            }
            compose_source(dir.path(), "default", "fo4", &defines).unwrap()
        };
        let lf = compose("\n");
        let crlf = compose("\r\n");
        assert_eq!(crlf.fragment, lf.fragment);
        assert_eq!(crlf.vertex, lf.vertex);
        assert!(crlf.fragment.starts_with("#version 450\n#define HAS_PALETTE\n"));
    }
}
