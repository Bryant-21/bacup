
#[allow(dead_code)]
mod common;

use std::fs;
use std::path::{Path, PathBuf};

use renderer::texture::{
    AssetContext, ResolvedTexture, TextureCache, batch_decode_dds, decode_texture, decode_texture_bytes,
};
use renderer::{GameId, Gpu};

fn assets(dirs: &[&Path], archives: &[&Path]) -> AssetContext {
    AssetContext {
        texture_dirs: dirs.iter().map(|d| d.to_path_buf()).collect(),
        archives: archives.iter().map(|a| a.to_path_buf()).collect(),
        game: GameId::Fo4,
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3))
}

fn write_png(path: &Path, w: u32, h: u32, rgba: [u8; 4]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
    img.save(path).unwrap();
}

fn read_level(gpu: &Gpu, tex: &wgpu::Texture, level: u32) -> Vec<u8> {
    let w = (tex.width() >> level).max(1);
    let h = (tex.height() >> level).max(1);
    let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: level,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([enc.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.unwrap());
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = slice.get_mapped_range().unwrap();
    let mut out = Vec::new();
    for y in 0..h {
        let start = (y * row) as usize;
        out.extend_from_slice(&data[start..start + (w * 4) as usize]);
    }
    out
}

fn fixture_root() -> Option<PathBuf> {
    parity::parity_dir().map(|d| d.join("u2").join("fixture"))
}

#[test]
fn resolved_paths_equal_cpu_goldens() {
    let parity_dir = parity::skip_unless_parity!();
    let golden_root = parity_dir.join("u2");
    let fixture = golden_root.join("fixture");
    let mut cache = TextureCache::default();
    let mut checked = 0;
    for entry in fs::read_dir(golden_root.join("cpu")).unwrap().flatten() {
        let shapes_json = entry.path().join("shapes.json");
        if !shapes_json.is_file() {
            continue;
        }
        let doc: serde_json::Value = serde_json::from_str(&fs::read_to_string(&shapes_json).unwrap()).unwrap();
        let game = doc["game"].as_str().unwrap();
        let ctx = assets(&[&fixture.join(game)], &[]);
        for shape in doc["shapes"].as_array().unwrap() {
            for pair in shape["resolved_texture_paths"].as_array().into_iter().flatten() {
                let requested = pair["requested"].as_str().unwrap();
                let Some(expected) = pair["resolved"].as_str() else { continue };
                let got = cache.resolve_texture_path(&ctx, requested);
                let Some(ResolvedTexture::File(path)) = got else {
                    panic!("{requested} did not resolve to a file (golden {expected})");
                };
                let rel = path.strip_prefix(&fixture).unwrap().to_string_lossy().replace('\\', "/").to_lowercase();
                assert_eq!(rel, expected.to_lowercase(), "case {}", entry.file_name().to_string_lossy());
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "no resolved_texture_paths found in goldens");
}

#[test]
fn decoded_rgba_equals_baseline() {
    let Some(fixture) = fixture_root() else {
        eprintln!("skipped: MK_PARITY_DIR is not set");
        return;
    };
    let base = fixture.join("fo4").join("textures");
    // (path, size, FNV-1a of the decoded RGBA bytes)
    let expected = [
        ("effects/frost_d.dds", 1024, 0x9dde_06b8_45e5_a984u64),
        ("effects/frost_n.dds", 1024, 0x841a_5924_ff3d_9f36),
        ("shared/cubemaps/mipblur_defaultoutside1.dds", 128, 0x593c_0352_aea8_d8f2),
    ];
    for (rel, size, hash) in expected {
        let decoded = decode_texture(&base.join(rel)).unwrap();
        assert_eq!((decoded.width, decoded.height), (size, size), "{rel}");
        assert_eq!(fnv1a(&decoded.rgba), hash, "{rel}");
        let from_bytes = decode_texture_bytes(&fs::read(base.join(rel)).unwrap()).unwrap();
        assert_eq!(from_bytes, decoded, "{rel} bytes path");
    }
    let batch = batch_decode_dds(&expected.iter().map(|e| base.join(e.0)).collect::<Vec<_>>());
    assert_eq!(batch.len(), 3);
    assert!(batch.values().all(Option::is_some));
}

#[test]
fn loose_resolution_is_case_insensitive_with_prefix_candidates() {
    let dir = tempfile::tempdir().unwrap();
    write_png(&dir.path().join("Textures/Armor/Boot_D.png"), 2, 2, [1, 2, 3, 255]);
    let ctx = assets(&[dir.path()], &[]);
    let mut cache = TextureCache::default();
    let expected = dir.path().join("Textures/Armor/Boot_D.png");
    for requested in [
        "armor\\boot_d.png",
        "TEXTURES\\ARMOR\\BOOT_D.PNG",
        "data/Textures/armor/boot_d.png",
        "/armor/boot_d.png\0",
        "C:\\Projects\\Fallout4\\Build\\PC\\Data\\textures\\armor\\boot_d.png",
    ] {
        assert_eq!(cache.resolve_texture_path(&ctx, requested), Some(ResolvedTexture::File(expected.clone())), "{requested}");
    }
    assert_eq!(cache.resolve_texture_path(&ctx, "armor/missing.png"), None);
    assert_eq!(cache.resolve_texture_path(&ctx, ""), None);
}

#[test]
fn archive_member_is_found_after_loose_dirs_miss() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.png");
    write_png(&src, 4, 4, [9, 8, 7, 255]);
    let archive = dir.path().join("test - main.ba2");
    bsarchive::archive_api::pack_archive_entries_impl(
        vec![(src.to_string_lossy().into_owned(), "textures/pack/inbox_d.png".into())],
        &archive,
        "fo4og",
        false,
        0,
        false,
        None,
        Some(1),
    )
    .unwrap();
    let empty = dir.path().join("loose");
    fs::create_dir_all(&empty).unwrap();
    let ctx = assets(&[&empty], &[&archive]);
    let mut cache = TextureCache::default();
    let Some(ResolvedTexture::Bytes(bytes)) = cache.resolve_texture_path(&ctx, "Pack\\InBox_D.png") else {
        panic!("expected archive bytes");
    };
    assert_eq!(decode_texture_bytes(&bytes).unwrap().rgba[..4], [9, 8, 7, 255]);

    let Some(gpu) = common::headless_gpu() else { return };
    let tex = cache.load_texture_path(&gpu, &ctx, "Pack\\InBox_D.png").unwrap();
    assert_eq!(tex.size(), (4, 4));
    assert_eq!(read_level(&gpu, &tex.texture, 0)[..4], [9, 8, 7, 255]);
    let again = cache.load_texture_path(&gpu, &ctx, "pack/inbox_d.png").unwrap();
    assert!(std::sync::Arc::ptr_eq(&tex, &again));
    assert!(cache.loaded_paths().is_empty(), "archive entries are not loose paths");
}

#[test]
fn undecodable_file_becomes_magenta_and_missing_is_an_error() {
    let Some(gpu) = common::headless_gpu() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("textures")).unwrap();
    fs::write(dir.path().join("textures/bad_d.dds"), b"not a dds").unwrap();
    let ctx = assets(&[dir.path()], &[]);
    let mut cache = TextureCache::default();
    let tex = cache.load_texture_path(&gpu, &ctx, "bad_d.dds").unwrap();
    assert_eq!(read_level(&gpu, &tex.texture, 0), [0xff, 0, 0xff, 0xff]);
    assert!(cache.load_texture_path(&gpu, &ctx, "nope_d.dds").is_err());
}

#[test]
fn cache_is_bounded_and_evicts_oldest() {
    let Some(gpu) = common::headless_gpu() else { return };
    let dir = tempfile::tempdir().unwrap();
    for i in 0..258 {
        write_png(&dir.path().join(format!("textures/t{i:03}.png")), 1, 1, [i as u8, 0, 0, 255]);
    }
    let ctx = assets(&[dir.path()], &[]);
    let mut cache = TextureCache::default();
    for i in 0..258 {
        cache.load_texture_path(&gpu, &ctx, &format!("t{i:03}.png")).unwrap();
    }
    let loaded = cache.loaded_paths();
    assert_eq!(loaded.len(), 256);
    assert!(!loaded.iter().any(|p| p.ends_with("t000.png") || p.ends_with("t001.png")));
    assert!(loaded.iter().any(|p| p.ends_with("t002.png")));
    cache.on_nif_unload("x");
    assert_eq!(cache.loaded_paths().len(), 256, "unload keeps shared textures");
}

#[test]
fn reload_inplace_rewrites_pixels_and_evicts_on_size_change() {
    let Some(gpu) = common::headless_gpu() else { return };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("textures/hot_d.png");
    write_png(&file, 4, 4, [10, 20, 30, 255]);
    let ctx = assets(&[dir.path()], &[]);
    let mut cache = TextureCache::default();
    let tex = cache.load_texture_path(&gpu, &ctx, "hot_d.png").unwrap();
    let key = cache.loaded_paths().pop().unwrap();
    assert!(cache.reload_texture_inplace(&gpu, &ctx, "not-cached.png").is_err());

    write_png(&file, 4, 4, [200, 100, 50, 255]);
    cache.reload_texture_inplace(&gpu, &ctx, &key).unwrap();
    assert_eq!(read_level(&gpu, &tex.texture, 0)[..4], [200, 100, 50, 255]);
    assert_eq!(read_level(&gpu, &tex.texture, 2), [200, 100, 50, 255]);
    assert!(cache.get_decoded(&ctx, "hot_d.png").is_some());

    write_png(&file, 8, 8, [1, 1, 1, 255]);
    assert!(cache.reload_texture_inplace(&gpu, &ctx, &key).is_err());
    assert!(cache.loaded_paths().is_empty(), "size change evicts");
}

/// A 4x4 uncompressed DDS with a DX10 header naming `dxgi_format`, every texel `[value, value, value, 255]`.
fn dx10_rgba8_dds(dxgi_format: u32, value: u8) -> Vec<u8> {
    let mut header = [0u32; 31];
    header[0] = 124; // size
    header[1] = 0x100F; // caps, height, width, pitch, pixel format
    header[2] = 4; // height
    header[3] = 4; // width
    header[4] = 16; // pitch
    header[18] = 32; // pixel format size
    header[19] = 0x4; // DDPF_FOURCC
    header[20] = u32::from_le_bytes(*b"DX10");
    header[26] = 0x1000; // DDSCAPS_TEXTURE
    let dx10 = [dxgi_format, 3, 0, 1, 0]; // TEXTURE2D, no misc flags, one element
    let mut out = b"DDS ".to_vec();
    out.extend(header.iter().chain(&dx10).flat_map(|v| v.to_le_bytes()));
    out.extend([value, value, value, 255].repeat(16));
    out
}

const R8G8B8A8_UNORM: u32 = 28;
const R8G8B8A8_UNORM_SRGB: u32 = 29;

#[test]
fn srgb_flagged_dds_is_decoded_to_linear_once_and_flagged() {
    use renderer::shading::srgb_decoded;
    use renderer::texture::dds_decodes_srgb_to_linear;

    let srgb = dx10_rgba8_dds(R8G8B8A8_UNORM_SRGB, 128);
    let unorm = dx10_rgba8_dds(R8G8B8A8_UNORM, 128);
    assert!(dds_decodes_srgb_to_linear(&srgb));
    assert!(!dds_decodes_srgb_to_linear(&unorm));
    // The loader's conversion the flag reports: stored 128 is linear 0.216 (55).
    let decoded = decode_texture_bytes(&srgb).unwrap().rgba[0];
    assert!((53..=57).contains(&decoded), "sRGB 128 decoded to {decoded}");
    assert_eq!(decode_texture_bytes(&unorm).unwrap().rgba[0], 128);

    let Some(gpu) = common::headless_gpu() else { return };
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("textures")).unwrap();
    fs::write(dir.path().join("textures/srgb_d.dds"), &srgb).unwrap();
    fs::write(dir.path().join("textures/unorm_d.dds"), &unorm).unwrap();
    let ctx = assets(&[dir.path()], &[]);
    let mut cache = TextureCache::default();
    let srgb_tex = cache.load_texture_path(&gpu, &ctx, "srgb_d.dds").unwrap();
    let unorm_tex = cache.load_texture_path(&gpu, &ctx, "unorm_d.dds").unwrap();
    assert!(srgb_tex.srgb_decoded);
    assert!(!unorm_tex.srgb_decoded);

    let mut mat = renderer::material::Material::default();
    mat.textures.insert("diffuse".into(), srgb_tex.clone());
    mat.textures.insert("glow".into(), unorm_tex);
    mat.textures.insert("cubemap".into(), srgb_tex.clone());
    mat.textures.insert("normal".into(), srgb_tex);
    assert_eq!(mat.srgb_decoded_mask(), srgb_decoded::DIFFUSE | srgb_decoded::CUBEMAP);
}
