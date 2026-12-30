//! Probe-driven triage. Inputs come from the legacy `build_request`, so file selection, role mapping,
//! output naming and format choice are exactly the legacy ones. Triage only decides how each output is
//! produced; any doubt goes to SingleResidue (the unmodified legacy converter on a one-pair sub-request).

use std::collections::HashMap;

use directxtex_native::{full_mip_count, read_dds_probe};
use materials_native::texture_convert::{
    TexturePathInput, TexturePathOutput, TextureSetPathRequest, mapped_fo76_output_role,
    output_format_for_path,
};

use super::TriageClass;

#[derive(Debug)]
pub enum TextureTask {
    Single {
        input: TexturePathInput,
        output: TexturePathOutput,
        /// Final on-disk format string (== source format for PassThrough).
        target_format: String,
        class: TriageClass,
        /// true → apply kernel_normal_zero_b (PerTexel normals only).
        normal_kernel: bool,
    },
    /// Unclassifiable single pair: legacy converter sub-request (BundleRecompile class, residue flavor).
    SingleResidue {
        input: TexturePathInput,
        output: TexturePathOutput,
    },
    /// d+r+l bundle → diffuse+specgloss(+glow) via legacy math.
    Bundle {
        diffuse: TexturePathInput,
        reflectivity: TexturePathInput,
        lighting: TexturePathInput,
        out_diffuse: Option<TexturePathOutput>,
        out_specular: Option<TexturePathOutput>,
        out_glow: Option<TexturePathOutput>,
        force_diffuse_alpha_opaque: bool,
    },
    /// r+l (no d) → specgloss via legacy math.
    SpecGloss {
        reflectivity: TexturePathInput,
        lighting: TexturePathInput,
        out_specular: TexturePathOutput,
    },
    /// Starfield color+metal+rough(+AO) → FO4 diffuse+spec/gloss.
    StarfieldPbr {
        diffuse: TexturePathInput,
        metallic: TexturePathInput,
        roughness: TexturePathInput,
        ao: Option<TexturePathInput>,
        out_diffuse: TexturePathOutput,
        out_specular: TexturePathOutput,
    },
    /// FNV/FO3/Skyrim normal (+ optional env mask) → FO4 normal + spec/gloss.
    LegacySpecGloss {
        normal: TexturePathInput,
        envmask: Option<TexturePathInput>,
        out_normal: Option<TexturePathOutput>,
        out_specular: TexturePathOutput,
        /// Per-game vanilla `Glossiness` default in FO4's 0..1 smoothness domain; triage captures it because the executor lacks the source game.
        gloss_baseline: f32,
    },
    /// Skyrim greyscale `_s` specular → FO4 `_s`: R = specular, G = the 1.0 gloss LegacySpecGloss writes.
    LegacySpecMap {
        input: TexturePathInput,
        output: TexturePathOutput,
    },
    /// Skyrim's star field: Skyrim blends it in gamma space, FO4 in linear light, where its faint opacity shows as squares.
    StarOpacity {
        input: TexturePathInput,
        output: TexturePathOutput,
    },
    CubemapNormalize {
        input: TexturePathInput,
        output: TexturePathOutput,
    },
}

impl TextureTask {
    pub fn class(&self) -> TriageClass {
        match self {
            TextureTask::Single { class, .. } => *class,
            TextureTask::SingleResidue { .. }
            | TextureTask::Bundle { .. }
            | TextureTask::SpecGloss { .. }
            | TextureTask::StarfieldPbr { .. }
            | TextureTask::LegacySpecGloss { .. }
            | TextureTask::LegacySpecMap { .. }
            | TextureTask::StarOpacity { .. }
            | TextureTask::CubemapNormalize { .. } => TriageClass::BundleRecompile,
        }
    }

    pub fn output_paths(&self) -> Vec<&std::path::Path> {
        match self {
            TextureTask::Single { output, .. } | TextureTask::SingleResidue { output, .. } => {
                vec![output.path.as_path()]
            }
            TextureTask::Bundle {
                out_diffuse,
                out_specular,
                out_glow,
                ..
            } => [out_diffuse, out_specular, out_glow]
                .into_iter()
                .flatten()
                .map(|o| o.path.as_path())
                .collect(),
            TextureTask::SpecGloss { out_specular, .. } => vec![out_specular.path.as_path()],
            TextureTask::StarfieldPbr {
                out_diffuse,
                out_specular,
                ..
            } => vec![out_diffuse.path.as_path(), out_specular.path.as_path()],
            TextureTask::LegacySpecGloss {
                out_normal,
                out_specular,
                ..
            } => out_normal
                .iter()
                .map(|o| o.path.as_path())
                .chain(std::iter::once(out_specular.path.as_path()))
                .collect(),
            TextureTask::LegacySpecMap { output, .. } | TextureTask::StarOpacity { output, .. } | TextureTask::CubemapNormalize { output, .. } => {
                vec![output.path.as_path()]
            }
        }
    }
}

fn is_skyrim_star_texture(input: &TexturePathInput, source_game: &str) -> bool {
    source_game.to_ascii_lowercase().starts_with("skyrim") && input.path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("SkyStars.dds"))
}

fn is_gamebryo_source(source_game: &str) -> bool {
    matches!(
        source_game.to_ascii_lowercase().as_str(),
        "fnv" | "fo3" | "oblivion" | "skyrim" | "skyrimse"
    )
}

/// Role → output-role for Gamebryo sources; `envmask` is absent on purpose: LegacySpecGloss folds it into `_s.R`, so it has no FO4 slot.
fn mapped_legacy_output_role(role: &str) -> Option<&'static str> {
    match role {
        "normal" => Some("normal"),
        "diffuse" => Some("diffuse"),
        "glow" => Some("glow"),
        "subsurface" => Some("subsurface"),
        "cubemap" => Some("cubemap"),
        _ => None,
    }
}

fn find_input<'a>(request: &'a TextureSetPathRequest, role: &str) -> Option<&'a TexturePathInput> {
    request.inputs.iter().find(|i| i.role == role)
}

fn find_output<'a>(
    request: &'a TextureSetPathRequest,
    role: &str,
) -> Option<&'a TexturePathOutput> {
    request.outputs.iter().find(|o| o.role == role)
}

/// A bundle's derived glow, unless the set has an authored `_g`: that one is copied to the same output and
/// always wins, since the sink rejects overwriting the derived file.
fn authored_glow_free_output(request: &TextureSetPathRequest) -> Option<TexturePathOutput> {
    find_input(request, "glow").is_none().then(|| find_output(request, "glow").cloned()).flatten()
}

fn pbr_carry_output(
    input: &TexturePathInput,
    output_dir: &std::path::Path,
) -> Option<TexturePathOutput> {
    Some(TexturePathOutput {
        role: input.role.clone(),
        path: output_dir.join(input.path.file_name()?),
        format: String::new(),
    })
}

/// Formats encode_dds_from_rgba8_chain can produce (mirror its match arms).
fn chain_encodable(format: &str) -> bool {
    matches!(
        format,
        "R8G8B8A8_UNORM"
            | "R8G8B8A8_UNORM_SRGB"
            | "BC1_UNORM"
            | "BC1_UNORM_SRGB"
            | "BC2_UNORM"
            | "BC2_UNORM_SRGB"
            | "BC3_UNORM"
            | "BC3_UNORM_SRGB"
            | "BC4_UNORM"
            | "BC5_UNORM"
            | "BC7_UNORM"
            | "BC7_UNORM_SRGB"
    )
}

/// Probe dxgi → the same format-name strings output_format_for_source emits.
fn probe_format_name(dxgi: u32) -> Option<&'static str> {
    Some(match dxgi {
        71 => "BC1_UNORM",
        72 => "BC1_UNORM_SRGB",
        74 => "BC2_UNORM",
        77 => "BC3_UNORM",
        78 => "BC3_UNORM_SRGB",
        80 => "BC4_UNORM",
        83 => "BC5_UNORM",
        98 => "BC7_UNORM",
        99 => "BC7_UNORM_SRGB",
        28 => "R8G8B8A8_UNORM",
        29 => "R8G8B8A8_UNORM_SRGB",
        61 => "R8_UNORM",
        49 => "R8G8_UNORM",
        _ => return None,
    })
}

/// The engine reads these as-is (volume noise, short legacy files), but DirectXTex cannot convert them.
fn pass_through_single(input: &TexturePathInput, output: &TexturePathOutput, why: &str) -> TextureTask {
    eprintln!("texture pass-through ({why}): {}", input.path.display());
    TextureTask::Single {
        input: input.clone(),
        output: output.clone(),
        target_format: String::new(),
        class: TriageClass::PassThrough,
        normal_kernel: false,
    }
}

/// Mirrors the size the legacy 32-bit RGB decoder in directxtex needs for the base level.
fn legacy_rgba8_data_truncated(probe: &directxtex_native::DdsProbe, path: &std::path::Path) -> bool {
    if &probe.four_cc == b"DX10" || probe.pixel_format_flags & 0x40 == 0 || probe.rgb_bit_count != 32 {
        return false;
    }
    let Ok(len) = source_vfs::len(path) else {
        return false;
    };
    let needed = u64::from(probe.width) * 4 * u64::from(probe.height) + 128;
    len < needed
}

fn classify_single(
    input: &TexturePathInput,
    output: &TexturePathOutput,
    format_overrides: &HashMap<String, String>,
) -> TextureTask {
    let residue = || TextureTask::SingleResidue {
        input: input.clone(),
        output: output.clone(),
    };

    // Per-file overrides keep exact legacy behavior (rare; not worth proving).
    let filename = input
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if format_overrides.contains_key(filename) {
        return residue();
    }

    let Ok(probe) = read_dds_probe(&input.path) else {
        return residue();
    };
    if probe.depth > 1 {
        return pass_through_single(input, output, "volume texture");
    }
    if legacy_rgba8_data_truncated(&probe, &input.path) {
        return pass_through_single(input, output, "truncated legacy DDS pixel data");
    }
    if probe.is_cubemap {
        // The residue path writes a single image: a cube would keep one side and reflect black.
        return pass_through_single(input, output, "cube map");
    }
    if probe.array_size > 1 || probe.dxgi_format == 0 {
        return residue();
    }
    let Some(source_format) = probe_format_name(probe.dxgi_format) else {
        return residue();
    };
    // Same format decision as the legacy writer: specular outputs keep the request fallback (BC5), the rest map from the source format.
    let target_format = output_format_for_path(
        &output.role,
        probe.dxgi_format,
        &output.format,
        &output.path,
    );

    if probe.mip_levels != full_mip_count(probe.width, probe.height) {
        // Outputs must carry full chains; only the legacy recompile path regenerates one.
        return residue();
    }

    // Identity unless the zero-B kernel applies; BC5 sources already decode with B = 0.
    let is_normal = input.role == "normal";
    let identity = !is_normal || probe.dxgi_format == 83;

    if identity && target_format == source_format {
        return TextureTask::Single {
            input: input.clone(),
            output: output.clone(),
            target_format,
            class: TriageClass::PassThrough,
            normal_kernel: false,
        };
    }
    if chain_encodable(&target_format) {
        return TextureTask::Single {
            input: input.clone(),
            output: output.clone(),
            target_format,
            class: TriageClass::PerTexel,
            normal_kernel: is_normal && probe.dxgi_format != 83,
        };
    }
    residue()
}

/// Classifies one legacy request into engine tasks, in the dispatch order of convert_fo76_to_fo4_paths: bundle, specgloss fallback, pairs.
pub fn triage_request(
    request: &TextureSetPathRequest,
    format_overrides: &HashMap<String, String>,
    pbr_carry: bool,
) -> Vec<TextureTask> {
    triage_request_impl(request, format_overrides, pbr_carry, false)
}

pub fn triage_terrain_request(
    request: &TextureSetPathRequest,
    format_overrides: &HashMap<String, String>,
) -> Vec<TextureTask> {
    triage_request_impl(request, format_overrides, false, true)
}

fn triage_request_impl(
    request: &TextureSetPathRequest,
    format_overrides: &HashMap<String, String>,
    pbr_carry: bool,
    force_diffuse_alpha_opaque: bool,
) -> Vec<TextureTask> {
    let mut tasks = Vec::new();
    let diffuse = find_input(request, "diffuse");
    let reflectivity = find_input(request, "reflectivity");
    let lighting = find_input(request, "lighting");

    let mut bundled_roles: &[&str] = &[];

    if request.source_game.eq_ignore_ascii_case("starfield") {
        let diffuse = find_input(request, "diffuse");
        let metallic = find_input(request, "metallic");
        let roughness = find_input(request, "roughness");
        let out_diffuse = find_output(request, "diffuse");
        let out_specular = find_output(request, "specular");
        let has_pbr_bundle = diffuse.is_some()
            && metallic.is_some()
            && roughness.is_some()
            && out_diffuse.is_some()
            && out_specular.is_some();
        if let (
            Some(diffuse),
            Some(metallic),
            Some(roughness),
            Some(out_diffuse),
            Some(out_specular),
        ) = (diffuse, metallic, roughness, out_diffuse, out_specular)
        {
            tasks.push(TextureTask::StarfieldPbr {
                diffuse: diffuse.clone(),
                metallic: metallic.clone(),
                roughness: roughness.clone(),
                ao: find_input(request, "ao").cloned(),
                out_diffuse: out_diffuse.clone(),
                out_specular: out_specular.clone(),
            });
        }
        let has_specgloss_bundle =
            !has_pbr_bundle && diffuse.is_some() && reflectivity.is_some() && lighting.is_some();
        if let (Some(diffuse), Some(reflectivity), Some(lighting)) =
            (diffuse, reflectivity, lighting)
            && has_specgloss_bundle
        {
            tasks.push(TextureTask::Bundle {
                diffuse: diffuse.clone(),
                reflectivity: reflectivity.clone(),
                lighting: lighting.clone(),
                out_diffuse: find_output(request, "diffuse").cloned(),
                out_specular: find_output(request, "specular").cloned(),
                out_glow: authored_glow_free_output(request),
                force_diffuse_alpha_opaque,
            });
        }
        for input in &request.inputs {
            if has_pbr_bundle
                && matches!(
                    input.role.as_str(),
                    "diffuse" | "metallic" | "roughness" | "ao"
                )
            {
                continue;
            }
            if has_specgloss_bundle
                && matches!(input.role.as_str(), "diffuse" | "reflectivity" | "lighting")
            {
                continue;
            }
            if !matches!(input.role.as_str(), "diffuse" | "normal" | "glow") {
                continue;
            }
            let Some(output) = find_output(request, &input.role) else {
                continue;
            };
            tasks.push(classify_single(input, output, format_overrides));
        }
        return tasks;
    }

    // FNV/FO3/Skyrim → FO4 dispatch; returns early so the FO76 chain below is untouched.
    if is_gamebryo_source(&request.source_game) {
        let has_legacy_spec =
            find_input(request, "normal").is_some() && find_output(request, "specular").is_some();
        if let (Some(normal), Some(out_specular)) = (
            find_input(request, "normal"),
            find_output(request, "specular"),
        ) {
            tasks.push(TextureTask::LegacySpecGloss {
                normal: normal.clone(),
                // An authored specular map is the better mask for the normal's alpha.
                envmask: find_input(request, "specular").or_else(|| find_input(request, "envmask")).cloned(),
                out_normal: find_output(request, "normal").cloned(),
                out_specular: out_specular.clone(),
                // BGSM carries the converted exponent. A second gloss factor
                // here would change it again; terrain gets dedicated maps.
                gloss_baseline: 1.0,
            });
        }
        if !has_legacy_spec
            && let (Some(input), Some(output)) = (find_input(request, "specular"), find_output(request, "specular"))
        {
            tasks.push(TextureTask::LegacySpecMap { input: input.clone(), output: output.clone() });
        }
        for input in &request.inputs {
            if has_legacy_spec && matches!(input.role.as_str(), "normal" | "envmask") {
                continue;
            }
            let Some(out_role) = mapped_legacy_output_role(&input.role) else {
                continue;
            };
            let Some(output) = find_output(request, out_role) else {
                continue;
            };
            if input.role == "cubemap" {
                tasks.push(TextureTask::CubemapNormalize {
                    input: input.clone(),
                    output: output.clone(),
                });
                continue;
            }
            if is_skyrim_star_texture(input, &request.source_game) {
                tasks.push(TextureTask::StarOpacity { input: input.clone(), output: output.clone() });
                continue;
            }
            tasks.push(classify_single(input, output, format_overrides));
        }
        return tasks;
    }

    if let (Some(d), Some(r), Some(l)) = (diffuse, reflectivity, lighting) {
        let out_diffuse = find_output(request, "diffuse").cloned();
        tasks.push(TextureTask::Bundle {
            diffuse: d.clone(),
            reflectivity: r.clone(),
            lighting: l.clone(),
            out_diffuse: if pbr_carry { None } else { out_diffuse.clone() },
            out_specular: if pbr_carry { None } else { find_output(request, "specular").cloned() },
            out_glow: if pbr_carry { None } else { authored_glow_free_output(request) },
            force_diffuse_alpha_opaque,
        });
        if pbr_carry
            && let Some(diffuse_output) = out_diffuse
            && let Some(output_dir) = diffuse_output
                .path
                .parent()
                .map(std::path::Path::to_path_buf)
        {
            let carry_outputs = [
                Some(diffuse_output),
                pbr_carry_output(r, &output_dir),
                pbr_carry_output(l, &output_dir),
            ];
            for (input, output) in [d, r, l]
                .into_iter()
                .zip(carry_outputs)
                .filter_map(|(input, output)| output.map(|output| (input, output)))
            {
                tasks.push(TextureTask::Single {
                    input: input.clone(),
                    output,
                    target_format: String::new(),
                    class: TriageClass::PassThrough,
                    normal_kernel: false,
                });
            }
        }
        bundled_roles = &["diffuse", "reflectivity", "lighting"];
    } else if let (Some(r), Some(l), Some(out)) =
        (reflectivity, lighting, find_output(request, "specular"))
    {
        if !pbr_carry {
            tasks.push(TextureTask::SpecGloss {
                reflectivity: r.clone(),
                lighting: l.clone(),
                out_specular: out.clone(),
            });
        }
        bundled_roles = &["reflectivity", "lighting"];
    }

    for input in &request.inputs {
        if bundled_roles.contains(&input.role.as_str()) {
            continue;
        }
        // The emissive mask lives in `_l` alpha; only the legacy converter derives a lone `_l`'s glow from it, not from gloss/AO RGB.
        if input.role == "lighting"
            && reflectivity.is_none()
            && find_input(request, "glow").is_none()
            && let Some(output) = find_output(request, "glow")
        {
            tasks.push(TextureTask::SingleResidue {
                input: input.clone(),
                output: output.clone(),
            });
            continue;
        }
        let Some(out_role) = mapped_fo76_output_role(&input.role) else {
            continue; // unsupported role: legacy skips it too
        };
        let Some(output) = find_output(request, out_role) else {
            continue; // no matching output: legacy skips it too
        };
        tasks.push(classify_single(input, output, format_overrides));
    }
    tasks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phase::textures::{build_request, game_texture_suffixes, group_textures};
    use materials_native::texture_convert::TextureConversionParamsPayload;
    use std::collections::HashMap;
    use std::path::Path;

    fn write_tex(dir: &Path, name: &str, w: u32, h: u32, format: &str, mips: bool) {
        let rgba: Vec<u8> = (0..(w as usize) * (h as usize) * 4)
            .map(|i| (i % 256) as u8)
            .collect();
        directxtex_native::write_dds_rgba_image(&dir.join(name), w, h, &rgba, format, mips)
            .unwrap();
    }

    fn raw_dds(width: u32, height: u32, depth: u32, caps2: u32, body: usize) -> Vec<u8> {
        let mut h = vec![0u8; 128];
        h[0..4].copy_from_slice(b"DDS ");
        for (off, v) in [(4, 124), (12, height), (16, width), (24, depth), (28, 1), (76, 32), (80, 0x41), (88, 32), (112, caps2)] {
            h[off..off + 4].copy_from_slice(&(v as u32).to_le_bytes());
        }
        h.extend(std::iter::repeat(0u8).take(body));
        h
    }

    #[test]
    fn volume_and_truncated_legacy_dds_pass_through() {
        let dir = tempfile::tempdir().unwrap();
        let classify = |name: &str, bytes: Vec<u8>| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let input = TexturePathInput { role: "diffuse".into(), path: path.clone() };
            let output = TexturePathOutput { role: "diffuse".into(), path: dir.path().join("out").join(name), format: String::new() };
            classify_single(&input, &output, &HashMap::new())
        };
        let volume = classify("vol.dds", raw_dds(4, 4, 4, 0x200000, 4 * 4 * 4 * 4));
        assert_eq!(volume.class(), TriageClass::PassThrough);
        let truncated = classify("short.dds", raw_dds(8, 8, 1, 0, 16));
        assert!(matches!(truncated, TextureTask::Single { class: TriageClass::PassThrough, .. }));
        let complete = classify("full.dds", raw_dds(8, 8, 1, 0, 8 * 8 * 4));
        assert!(matches!(complete, TextureTask::SingleResidue { .. }));
    }

    fn tasks_for(dir: &Path, names: &[&str]) -> Vec<TextureTask> {
        let paths: Vec<String> = names
            .iter()
            .map(|n| dir.join(n).to_string_lossy().to_string())
            .collect();
        let groups = group_textures(&paths, dir, game_texture_suffixes("fo76"), "fo76");
        let mut tasks = Vec::new();
        for group in groups {
            let request = build_request(
                &group,
                &dir.join("out"),
                "fo76",
                "fo4",
                game_texture_suffixes("fo76"),
                game_texture_suffixes("fo4"),
                &HashMap::new(),
                TextureConversionParamsPayload::default(),
                false,
                0,
            )
            .expect("request");
            tasks.extend(triage_request(&request, &HashMap::new(), false));
        }
        tasks
    }

    #[test]
    fn pass_through_requires_full_mips_and_no_format_override() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "rock_d.dds", 16, 16, "BC7_UNORM", true);
            let tasks = tasks_for(&tmp, &["rock_d.dds"]);
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].class(), TriageClass::PassThrough);
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            // A mipless source cannot be byte-copied; it takes the legacy path, which regenerates mips.
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "rock_d.dds", 16, 16, "BC7_UNORM", false);
            let tasks = tasks_for(&tmp, &["rock_d.dds"]);
            assert_eq!(tasks[0].class(), TriageClass::BundleRecompile);
            assert!(matches!(tasks[0], TextureTask::SingleResidue { .. }));
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "o_d.dds", 16, 16, "BC7_UNORM", true);
            let paths = vec![tmp.join("o_d.dds").to_string_lossy().to_string()];
            let groups = group_textures(&paths, &tmp, game_texture_suffixes("fo76"), "fo76");
            let mut overrides = HashMap::new();
            overrides.insert("o_d.dds".to_string(), "BC1_UNORM".to_string());
            let request = build_request(
                &groups[0],
                &tmp.join("out"),
                "fo76",
                "fo4",
                game_texture_suffixes("fo76"),
                game_texture_suffixes("fo4"),
                &overrides,
                TextureConversionParamsPayload::default(),
                false,
                0,
            )
            .unwrap();
            let tasks = triage_request(&request, &overrides, false);
            assert_ne!(tasks[0].class(), TriageClass::PassThrough);
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    #[test]
    fn normal_and_diffuse_formats_choose_pass_through_or_per_texel() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "a_n.dds", 16, 16, "BC5_UNORM", true);
            write_tex(&tmp, "b_n.dds", 16, 16, "BC7_UNORM", true);
            let a = tasks_for(&tmp, &["a_n.dds"]);
            let b = tasks_for(&tmp, &["b_n.dds"]);
            assert_eq!(a[0].class(), TriageClass::PassThrough);
            assert_eq!(b[0].class(), TriageClass::PerTexel);
            match &b[0] {
                TextureTask::Single { normal_kernel, .. } => assert!(*normal_kernel),
                other => panic!("expected Single, got {other:?}"),
            }
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "c_d.dds", 16, 16, "BC3_UNORM", true);
            let tasks = tasks_for(&tmp, &["c_d.dds"]);
            assert_eq!(tasks[0].class(), TriageClass::PerTexel);
            match &tasks[0] {
                TextureTask::Single { target_format, .. } => assert_eq!(target_format, "BC7_UNORM"),
                other => panic!("expected Single, got {other:?}"),
            }
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp = std::env::temp_dir()
                .join("triage_effect_bc3")
                .join("Effects");
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(
                &tmp,
                "SmokeNuke76PuffsTile_d.dds",
                16,
                16,
                "BC3_UNORM_SRGB",
                true,
            );
            let tasks = tasks_for(&tmp, &["SmokeNuke76PuffsTile_d.dds"]);
            assert_eq!(tasks[0].class(), TriageClass::PassThrough);
            match &tasks[0] {
                TextureTask::Single { target_format, .. } => {
                    assert_eq!(target_format, "BC3_UNORM_SRGB")
                }
                other => panic!("expected Single, got {other:?}"),
            }
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    #[test]
    fn d_r_l_trio_is_bundle_and_extra_normal_stays_single() {
        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        std::fs::create_dir_all(&tmp).unwrap();
        for n in ["set_d.dds", "set_r.dds", "set_l.dds"] {
            write_tex(&tmp, n, 16, 16, "BC7_UNORM", true);
        }
        write_tex(&tmp, "set_n.dds", 16, 16, "BC5_UNORM", true);
        let tasks = tasks_for(&tmp, &["set_d.dds", "set_r.dds", "set_l.dds", "set_n.dds"]);
        let bundles: Vec<_> = tasks
            .iter()
            .filter(|t| matches!(t, TextureTask::Bundle { .. }))
            .collect();
        let singles: Vec<_> = tasks
            .iter()
            .filter(|t| !matches!(t, TextureTask::Bundle { .. }))
            .collect();
        assert_eq!(bundles.len(), 1);
        assert_eq!(bundles[0].class(), TriageClass::BundleRecompile);
        assert_eq!(
            singles.len(),
            1,
            "the _n input must remain an independent single"
        );
        assert_eq!(singles[0].class(), TriageClass::PassThrough);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lone_lighting_is_glow_unless_an_authored_glow_exists() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "panel_l.dds", 16, 16, "BC3_UNORM", true);
            let tasks = tasks_for(&tmp, &["panel_l.dds"]);
            assert_eq!(tasks.len(), 1);
            match &tasks[0] {
                TextureTask::SingleResidue { input, output } => {
                    assert_eq!(input.role, "lighting");
                    assert_eq!(output.role, "glow");
                    assert!(output.path.ends_with("panel_g.dds"));
                }
                other => panic!("expected SingleResidue, got {other:?}"),
            }
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "sign_l.dds", 16, 16, "BC3_UNORM", true);
            write_tex(&tmp, "sign_g.dds", 16, 16, "BC7_UNORM", true);
            let tasks = tasks_for(&tmp, &["sign_l.dds", "sign_g.dds"]);
            assert!(!tasks.iter().any(|task| matches!(
                task,
                TextureTask::SingleResidue { input, .. } if input.role == "lighting"
            )));
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    #[test]
    fn only_the_skyrim_star_field_gets_its_opacity_corrected() {
        let tmp = tempfile::tempdir().unwrap();
        let names = ["SkyStars.dds", "SkyrimGalaxy.dds"];
        for name in names {
            write_tex(tmp.path(), name, 16, 16, "BC3_UNORM", true);
        }
        let paths: Vec<String> = names.iter().map(|n| tmp.path().join(n).to_string_lossy().to_string()).collect();
        let suffixes = game_texture_suffixes("skyrimse");
        let mut corrected = Vec::new();
        for group in group_textures(&paths, tmp.path(), suffixes, "skyrimse") {
            let request = build_request(&group, &tmp.path().join("out"), "skyrimse", "fo4", suffixes, game_texture_suffixes("fo4"), &HashMap::new(), TextureConversionParamsPayload::default(), false, 0).unwrap();
            for task in triage_request(&request, &HashMap::new(), false) {
                if let TextureTask::StarOpacity { input, .. } = task {
                    corrected.push(input.path.file_name().unwrap().to_string_lossy().to_ascii_lowercase());
                }
            }
        }
        assert_eq!(corrected, ["skystars.dds"]);
    }

    #[test]
    fn skyrim_skin_specular_and_subsurface_get_separate_outputs() {
        let tmp = tempfile::tempdir().unwrap();
        let names = ["MaleBody_1.dds", "MaleBody_1_msn.dds", "MaleBody_1_S.dds", "MaleBody_1_sk.dds"];
        for name in names {
            write_tex(tmp.path(), name, 16, 16, "BC1_UNORM", true);
        }
        let paths: Vec<String> = names.iter().map(|n| tmp.path().join(n).to_string_lossy().to_string()).collect();
        let suffixes = game_texture_suffixes("skyrimse");
        let mut outputs = Vec::new();
        let mut tasks = Vec::new();
        for group in group_textures(&paths, tmp.path(), suffixes, "skyrimse") {
            let Some(request) = build_request(&group, &tmp.path().join("out"), "skyrimse", "fo4", suffixes, game_texture_suffixes("fo4"), &HashMap::new(), TextureConversionParamsPayload::default(), false, 0) else { continue };
            for task in triage_request(&request, &HashMap::new(), false) {
                outputs.extend(task.output_paths().iter().map(|p| p.file_name().unwrap().to_string_lossy().to_ascii_lowercase()));
                tasks.push(task);
            }
        }
        let unique: std::collections::HashSet<_> = outputs.iter().collect();
        assert_eq!(unique.len(), outputs.len(), "{outputs:?}");
        assert!(unique.contains(&"malebody_1_sk.dds".to_string()), "{outputs:?}");
        assert!(tasks.iter().any(|t| matches!(t, TextureTask::LegacySpecMap { output, .. }
            if output.path.file_name().unwrap().to_string_lossy().eq_ignore_ascii_case("malebody_1_s.dds"))), "{tasks:?}");
    }
}
