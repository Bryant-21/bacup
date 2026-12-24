//! IBL parity. Procedural colours (CPU), LUTs and procedural cubes against `data/parity/u2` goldens,
//! plus a smoke build of the HDR EXR environment (no golden).

#[allow(dead_code)]
mod common;

use std::path::{Path, PathBuf};

use half::f16;
use renderer::Gpu;
use renderer::ibl::{self, IblTexture};

fn golden_dir() -> Option<PathBuf> {
    parity::parity_dir().map(|d| d.join("u2"))
}

fn read_f32_bin(path: &Path) -> Vec<f32> {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// Reads one mip level of one array layer of a 16-bit float texture as f32 values (`channels` per texel).
fn read_f16(gpu: &Gpu, tex: &wgpu::Texture, level: u32, layer: u32, channels: u32) -> Vec<f32> {
    let w = (tex.width() >> level).max(1);
    let h = (tex.height() >> level).max(1);
    let row = w * channels * 2;
    let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(padded * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: level,
            origin: wgpu::Origin3d { x: 0, y: 0, z: layer },
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap();
    let mut out = Vec::new();
    for y in 0..h {
        let start = (y * padded) as usize;
        for c in data[start..start + row as usize].chunks_exact(2) {
            out.push(f16::from_le_bytes([c[0], c[1]]).to_f32());
        }
    }
    out
}

fn max_abs_diff(got: &[f32], want: &[f32]) -> f32 {
    assert_eq!(got.len(), want.len(), "length");
    got.iter().zip(want).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
}

fn cube_layers(gpu: &Gpu, cube: &IblTexture, level: u32) -> Vec<f32> {
    (0..6).flat_map(|face| read_f16(gpu, &cube.texture, level, face, 4)).collect()
}

#[test]
fn procedural_colours_match_baseline() {
    let Some(golden_root) = golden_dir() else { return eprintln!("skipped: MK_PARITY_DIR is not set") };
    let dir = golden_root.join("cpu").join("studio_sky_colours");
    for game in ["fo4", "fo76", "starfield", "skyrimse"] {
        for with_lights in [false, true] {
            let name = format!("studio_{game}_lights{}.bin", u8::from(with_lights));
            let want = read_f32_bin(&dir.join(&name));
            let got: Vec<f32> = (0..6)
                .flat_map(|face| ibl::studio_cubemap_colors(&ibl::cubemap_face_dirs(face, 8), game, with_lights))
                .flat_map(|c| c.map(|v| v as f32))
                .collect();
            let diff = max_abs_diff(&got, &want);
            assert!(diff <= 1e-4, "{name}: max diff {diff}");
        }
    }

    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("colours.json")).unwrap()).unwrap();
    let grid = json["scalar_grid"].as_array().unwrap();
    assert!(!grid.is_empty());
    let triple = |v: &serde_json::Value| -> [f64; 3] { std::array::from_fn(|i| v[i].as_f64().unwrap()) };
    for entry in grid {
        let d = triple(&entry["dir"]);
        for (key, got) in [
            ("studio", ibl::procedural_studio_color(d[0], d[1], d[2])),
            ("sky", ibl::procedural_sky_color(d[0], d[1], d[2])),
        ] {
            let want = triple(&entry[key]);
            for i in 0..3 {
                assert!((got[i] - want[i]).abs() <= 1e-4, "{key} {d:?}: {got:?} vs {want:?}");
            }
        }
    }
}

fn check_lut(gpu: &Gpu, lut: &IblTexture, name: &str, channels: u32) {
    let Some(golden_root) = golden_dir() else { return };
    let want = read_f32_bin(&golden_root.join("img").join("textures").join(format!("{name}.bin")));
    let got = read_f16(gpu, &lut.texture, 0, 0, channels);
    assert_eq!(got.len(), want.len(), "{name}: length");
    // Column 0 is the clamped N.V = 0.001 singularity: the 1024-sample sums are ill-conditioned there, so
    // D3D12/Vulkan f32 differs from NVIDIA GL by up to ~6e-3 (14 of 524288 texels). Everything else is 2e-3.
    let channels = channels as usize;
    for (i, (g, w)) in got.iter().zip(&want).enumerate() {
        let limit = if (i / channels).is_multiple_of(512) { 1e-2 } else { 2e-3 };
        assert!((g - w).abs() <= limit, "{name}: texel {} channel {} is {g}, golden {w}", i / channels, i % channels);
    }
}

#[test]
fn epic_brdf_lut_matches_baseline() {
    let Some(gpu) = common::headless_gpu() else { return };
    if golden_dir().is_none() {
        return eprintln!("skipped: MK_PARITY_DIR is not set");
    }
    let lut = ibl::generate_brdf_lut_epic(&gpu, 512).unwrap();
    check_lut(&gpu, &lut, "brdf_lut_epic_512", 2);
}

#[test]
fn sf_pbr_lut_matches_baseline() {
    let Some(gpu) = common::headless_gpu() else { return };
    if golden_dir().is_none() {
        return eprintln!("skipped: MK_PARITY_DIR is not set");
    }
    let lut = ibl::generate_sf_pbr_lut(&gpu, 512).unwrap();
    check_lut(&gpu, &lut, "sf_pbr_lut_512", 4);
}

#[test]
fn sf_brdf_lut_matches_baseline() {
    let Some(golden_root) = golden_dir() else { return eprintln!("skipped: MK_PARITY_DIR is not set") };
    let want = read_f32_bin(&golden_root.join("img").join("textures").join("sf_brdf_lut_512.bin"));
    let got = ibl::sf_brdf_lut_data(512, 1024);
    let diff = max_abs_diff(&got, &want);
    assert!(diff <= 2e-3, "sf_brdf_lut_512: max diff {diff}");

    let Some(gpu) = common::headless_gpu() else { return };
    let lut = ibl::generate_sf_brdf_lut(&gpu, 512, 1024);
    let uploaded = read_f16(&gpu, &lut.texture, 0, 0, 4);
    assert_eq!(uploaded, got, "GPU upload must keep the f16-rounded CPU values");
}

fn check_procedural_cube(gpu: &Gpu, game: &str, with_lights: bool, size: u32, name: &str) {
    let Some(golden_root) = golden_dir() else { return };
    let want = read_f32_bin(&golden_root.join("img").join("textures").join(format!("{name}.bin")));
    let cube = if with_lights {
        ibl::create_default_specular_cubemap(gpu, game, size)
    } else {
        ibl::create_default_irradiance_cubemap(gpu, game, size)
    }
    .unwrap();
    assert_eq!(cube.texture.mip_level_count(), 32 - size.leading_zeros(), "{name}: full mip chain");
    let got = cube_layers(gpu, &cube, 0);
    assert_eq!(got.len(), want.len(), "{name}: length");
    for (i, (g, w)) in got.iter().zip(&want).enumerate() {
        assert!((g - w).abs() <= 0.01 * w.abs() + 1e-6, "{name}[{i}]: {g} vs {w}");
    }
    // The last mip is the box-filtered average of the whole face; it must sit inside the level-0 range.
    let last = cube_layers(gpu, &cube, cube.texture.mip_level_count() - 1);
    assert!(last.iter().all(|v| (0.0..=1.0).contains(v)), "{name}: last mip out of range");
}

#[test]
fn procedural_cubes_match_baseline() {
    let Some(gpu) = common::headless_gpu() else { return };
    if golden_dir().is_none() {
        return eprintln!("skipped: MK_PARITY_DIR is not set");
    }
    for (game, tag) in [("starfield", "starfield"), ("fo76", "fo76")] {
        check_procedural_cube(&gpu, game, true, 256, &format!("procedural_spec_{tag}_256"));
        check_procedural_cube(&gpu, game, false, 32, &format!("procedural_irr_{tag}_32"));
    }
}

#[test]
fn cube_mip_one_is_box_filtered_level_zero() {
    let Some(gpu) = common::headless_gpu() else { return };
    let cube = ibl::create_default_specular_cubemap(&gpu, "starfield", 32).unwrap();
    let base = read_f16(&gpu, &cube.texture, 0, 2, 4);
    let mip1 = read_f16(&gpu, &cube.texture, 1, 2, 4);
    let mut want = Vec::new();
    for y in 0..16usize {
        for x in 0..16usize {
            for c in 0..4usize {
                let at = |xx: usize, yy: usize| base[(yy * 32 + xx) * 4 + c];
                want.push((at(2 * x, 2 * y) + at(2 * x + 1, 2 * y) + at(2 * x, 2 * y + 1) + at(2 * x + 1, 2 * y + 1)) / 4.0);
            }
        }
    }
    let diff = max_abs_diff(&mip1, &want);
    assert!(diff <= 2e-3, "mip 1 differs from the 2x2 box average by {diff}");
}

#[test]
fn exr_environment_builds_finite_cubes() {
    let Some(gpu) = common::headless_gpu() else { return };
    let equirect = ibl::load_exr_equirect(ibl::STARFIELD_ENVIRONMENT_EXR).unwrap();
    assert!(equirect.width >= 512 && equirect.height >= 256);
    assert_eq!(equirect.rgb.len(), (equirect.width * equirect.height * 3) as usize);

    let cubes = ibl::build_environment_cubes(&gpu, ibl::STARFIELD_ENVIRONMENT_EXR).unwrap();
    assert_eq!(cubes.specular.texture.width(), 256);
    assert_eq!(cubes.specular.texture.mip_level_count(), 9);
    assert_eq!(cubes.irradiance.texture.width(), ibl::IRRADIANCE_FACE_SIZE);
    for level in 0..ibl::PREFILTER_ROUGHNESS_LEVELS {
        let texels = cube_layers(&gpu, &cubes.specular, level);
        assert!(texels.iter().all(|v| v.is_finite()), "specular level {level} has non-finite texels");
        assert!(texels.iter().any(|v| *v > 0.0), "specular level {level} is black");
    }
    let irradiance = cube_layers(&gpu, &cubes.irradiance, 0);
    assert!(irradiance.iter().all(|v| v.is_finite()));
    assert!(irradiance.iter().any(|v| *v > 0.0), "irradiance is black");
}
