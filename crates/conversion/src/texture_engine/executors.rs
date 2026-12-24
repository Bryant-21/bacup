//! Per-class executors. PassThrough copies bytes; PerTexel runs a u8 kernel over the source's own mips
//! (no f32, no mip regen); Bundle and SpecGloss use the legacy kernels, mip regen and chain encoder (BC7 via
//! GpuService); SingleResidue runs the legacy converter on a one-pair sub-request.

use conv_core::error::ConversionError;
use std::path::Path;

use materials_native::texture_convert::{
    GamebryoSpecParams, TextureConversionParams, TextureConversionParamsPayload, TexturePathInput,
    TexturePathOutput, TextureSetPathRequest, TextureSetPathResult, convert_texture_set_paths,
    fo76_bundle_to_fo4_pixels_with_diffuse, fo76_reflectivity_lighting_to_fo4_specgloss_pixels,
    gamebryo_normal_envmask_to_fo4_specgloss_pixels, is_named_glow_lighting_path,
    output_format_for_path, starfield_pbr_to_fo4_pixels,
};

use super::gpu_service::GpuService;
use super::triage::TextureTask;
use super::{TriageClass, kernel_normal_zero_b};

/// Where a texture job's outputs go: the run's sink, as the job `by`; paths are absolute under `data_root`.
pub(crate) struct TextureOut<'a> {
    pub(crate) sink: &'a regen_core::Sink,
    pub(crate) by: regen_core::JobRef,
}

impl TextureOut<'_> {
    fn at(&self, path: &Path) -> Result<regen_core::DataPath, ConversionError> {
        let rel = path
            .strip_prefix(self.sink.data_root())
            .map_err(|_| ConversionError::InvalidData(format!("{} is outside {}", path.display(), self.sink.data_root().display())))?;
        regen_core::DataPath::new(&rel.to_string_lossy()).map_err(ConversionError::external)
    }

    pub(crate) fn put(&self, path: &Path, bytes: &[u8]) -> Result<(), ConversionError> {
        let _timer =
            directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Write);
        self.sink.put(&self.at(path)?, bytes, self.by).map(|_| ()).map_err(ConversionError::external)
    }

    pub(crate) fn put_file(&self, source: &Path, path: &Path) -> Result<(), ConversionError> {
        let at = self.at(path)?;
        let by = copy_ref(&at, source, "copy");
        self.attributed(&at, by, self.sink.put_file(&at, source, by))
    }

    /// [`Self::put_file`] for a source the caller already opened: the same ref and the same output.
    fn put_copied(&self, source: &Path, path: &Path, bytes: source_vfs::CopySource) -> Result<(), ConversionError> {
        let at = self.at(path)?;
        let by = copy_ref(&at, source, "copy");
        self.attributed(&at, by, self.sink.put_copy(&at, bytes, by))
    }

    /// `source` repaired as itself (native copy; see [`copy_ref`]).
    fn put_repaired(&self, source: &Path, path: &Path, bytes: &[u8]) -> Result<(), ConversionError> {
        let _timer =
            directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Write);
        let at = self.at(path)?;
        let by = copy_ref(&at, source, "native");
        self.attributed(&at, by, self.sink.put(&at, bytes, by))
    }

    /// A write under the file's own ref still belongs to this job's outputs (the fingerprint cache).
    fn attributed(
        &self,
        at: &regen_core::DataPath,
        by: regen_core::JobRef,
        written: Result<regen_core::Receipt, regen_core::SinkError>,
    ) -> Result<(), ConversionError> {
        self.sink.attribute(self.by, at, by, written.is_ok());
        once(written, by)
    }

    /// An output another writer (the legacy converter, an earlier run) left on disk.
    pub(crate) fn adopt(&self, path: &Path) -> Result<regen_core::Receipt, ConversionError> {
        let _timer =
            directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Write);
        self.sink.adopt(&self.at(path)?, self.by).map_err(ConversionError::external)
    }

    fn rewrite(&self, path: &Path, prev: &regen_core::Receipt, bytes: &[u8]) -> Result<(), ConversionError> {
        let _timer =
            directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Write);
        self.sink.rewrite(&self.at(path)?, prev, bytes, self.by).map(|_| ()).map_err(ConversionError::external)
    }
}

/// A file's own copy is the same output from any group, so its receipt names the file and a repeat copy is a no-op.
fn copy_ref(at: &regen_core::DataPath, source: &Path, how: &str) -> regen_core::JobRef {
    let kind = regen_core::JobKind::TextureGroup;
    let name = source.file_name().map(|name| name.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let params = format!("{how} {at} {name}");
    regen_core::JobRef { kind, key: regen_core::JobKey::new(kind, params.as_bytes(), &[regen_core::jobs::input_fingerprint(source)]) }
}

fn once(written: Result<regen_core::Receipt, regen_core::SinkError>, by: regen_core::JobRef) -> Result<(), ConversionError> {
    match written {
        Ok(_) => Ok(()),
        Err(regen_core::SinkError::Duplicate { first, .. }) if first == by => Ok(()),
        Err(error) => Err((error.to_string()).into()),
    }
}

fn write_output_bytes(output: &TexturePathOutput, bytes: &[u8], out: &TextureOut<'_>) -> Result<(), ConversionError> {
    out.put(&output.path, bytes)
}

pub(crate) fn execute_pass_through(
    input: &TexturePathInput,
    output: &TexturePathOutput,
    out: &TextureOut<'_>,
) -> Result<(), ConversionError> {
    let _timer =
        directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Copy);
    out.put_file(&input.path, &output.path)
}

/// Raw-bank `_r`: FO76's 4x4 and 256x256 F0 maps are resampled to the bank's one `_r` edge; a TXST without `_r` gets the dielectric F0.
pub(crate) fn execute_raw_reflectance(
    input: Option<&TexturePathInput>,
    output: &TexturePathOutput,
    sink: &TextureOut<'_>,
) -> Result<(), ConversionError> {
    use terrain_native::raw_terrain::{REFLECTANCE_FORMAT, REFLECTANCE_SIZE};
    const DIELECTRIC_F0: u8 = 10;
    let size = REFLECTANCE_SIZE as usize;
    let f0 = match input {
        Some(input) => {
            let image = directxtex_native::read_dds_rgba_image(&input.path)
                .map_err(|e| ConversionError::context(format!("read {}: {e}", input.path.display()), e))?;
            let red: Vec<f32> = image.rgba.chunks_exact(4).map(|texel| f32::from(texel[0])).collect();
            resample_wrapped(&red, image.width as usize, image.height as usize, size)
        }
        None => vec![f32::from(DIELECTRIC_F0); size * size],
    };
    let rgba: Vec<u8> = f0
        .iter()
        .flat_map(|&value| {
            let value = value.round().clamp(0.0, 255.0) as u8;
            [value, value, value, 255]
        })
        .collect();
    let chain = directxtex_native::rgba8_box_mip_chain(REFLECTANCE_SIZE, REFLECTANCE_SIZE, &rgba)?;
    let bytes = directxtex_native::encode_dds_from_rgba8_chain(&chain, REFLECTANCE_FORMAT, true, None)?;
    write_output_bytes(output, &bytes, sink)
}

/// Tiling resample of one channel: box average on integer shrinks, otherwise bilinear with wrap-around at texel centres.
fn resample_wrapped(source: &[f32], width: usize, height: usize, size: usize) -> Vec<f32> {
    if width >= size && height >= size && width % size == 0 && height % size == 0 {
        let (fx, fy) = (width / size, height / size);
        let area = (fx * fy) as f32;
        return (0..size * size)
            .map(|index| {
                let (x, y) = (index % size, index / size);
                let mut sum = 0.0;
                for sy in y * fy..(y + 1) * fy {
                    sum += source[sy * width + x * fx..sy * width + (x + 1) * fx].iter().sum::<f32>();
                }
                sum / area
            })
            .collect();
    }
    let at = |x: isize, y: isize| source[y.rem_euclid(height as isize) as usize * width + x.rem_euclid(width as isize) as usize];
    (0..size * size)
        .map(|index| {
            let u = ((index % size) as f32 + 0.5) * width as f32 / size as f32 - 0.5;
            let v = ((index / size) as f32 + 0.5) * height as f32 / size as f32 - 0.5;
            let (x0, y0) = (u.floor(), v.floor());
            let (tx, ty) = (u - x0, v - y0);
            let (x0, y0) = (x0 as isize, y0 as isize);
            let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1, y0) * tx;
            let bottom = at(x0, y0 + 1) * (1.0 - tx) + at(x0 + 1, y0 + 1) * tx;
            top * (1.0 - ty) + bottom * ty
        })
        .collect()
}

pub(crate) fn execute_native_copy(
    input: &TexturePathInput,
    output: &TexturePathOutput,
    gpu: &GpuService,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
) -> Result<(), ConversionError> {
    let _timer =
        directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Copy);
    let read_error = |error: std::io::Error| ConversionError::context(format!("read {}: {error}", input.path.display()), error);
    // Below 4 MiB the extra temporary-file create and rename cost more than the allocation saves.
    let source = source_vfs::open_copy(&input.path, 148, 4 * 1024 * 1024).map_err(read_error)?;
    if super::native_textures::can_copy_prefix(&source.prefix, source.size) {
        return sink.put_copied(&input.path, &output.path, source);
    }
    let bytes = source.into_bytes().map_err(read_error)?;
    let bc7 = bc7_via_service(gpu, gpu_min_pixels);
    let bytes = super::native_textures::native_texture_bytes(&input.path, bytes, Some(&bc7))?;
    sink.put_repaired(&input.path, &output.path, &bytes)
}

fn bc7_via_service<'a>(
    gpu: &'a GpuService,
    gpu_min_pixels: u32,
) -> impl Fn(std::sync::Arc<directxtex_native::Rgba8MipChain>, bool) -> Result<Vec<Vec<u8>>, regen_core::BoxError>
+ Sync
+ 'a {
    move |images, srgb| gpu.encode_bc7_shared(images, srgb, gpu_min_pixels).map_err(Into::into)
}

#[cfg(test)]
pub(crate) fn execute_per_texel(
    input: &TexturePathInput,
    output: &TexturePathOutput,
    target_format: &str,
    normal_kernel: bool,
    gpu: &GpuService,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
) -> Result<(), ConversionError> {
    let chain = directxtex_native::read_dds_mips_rgba8(&input.path)?.mips;
    encode_per_texel_chain(
        chain,
        output,
        target_format,
        normal_kernel,
        gpu,
        gpu_min_pixels,
        sink,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn encode_per_texel_chain(
    chain: Vec<(u32, u32, Vec<u8>)>,
    output: &TexturePathOutput,
    target_format: &str,
    normal_kernel: bool,
    gpu: &GpuService,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
    mip_flooding: bool,
) -> Result<(), ConversionError> {
    let bytes = per_texel_bytes(chain, target_format, normal_kernel, gpu, gpu_min_pixels, mip_flooding)?;
    write_output_bytes(output, &bytes, sink)
}

fn per_texel_bytes(
    mut chain: Vec<(u32, u32, Vec<u8>)>,
    target_format: &str,
    normal_kernel: bool,
    gpu: &GpuService,
    gpu_min_pixels: u32,
    mip_flooding: bool,
) -> Result<Vec<u8>, ConversionError> {
    let _timer =
        directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Material);
    if normal_kernel {
        for (_, _, px) in chain.iter_mut() {
            kernel_normal_zero_b(px);
        }
    }
    let output_format = if mip_flooding {
        let (width, height, base) = chain
            .first()
            .ok_or_else(|| ConversionError::InvalidData("cannot mip flood an empty texture chain".to_string()))?;
        let output_format =
            directxtex_native::mip_flood_output_format(target_format, base).to_string();
        chain = directxtex_native::rgba8_mip_flood_chain(*width, *height, base)?;
        output_format
    } else {
        target_format.to_string()
    };
    let bc7 = bc7_via_service(gpu, gpu_min_pixels);
    (directxtex_native::encode_dds_from_owned_rgba8_chain(chain, &output_format, false, Some(&bc7))).map_err(ConversionError::external)
}

/// PerTexel keeps the source's own mips, which matches legacy only when they are box-filter-consistent with mip0. Headers cannot
/// detect divergent chains, so the gate runs on the decoded mips (threshold 12, half the corpus gate's RMSE of 24); inconsistent chains
/// demote to the legacy residue path.
const PER_TEXEL_MIP_CONSISTENCY_MAX_RMSE: f64 = 12.0;

fn source_mips_box_consistent(chain: &[(u32, u32, Vec<u8>)]) -> bool {
    let _timer =
        directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Mips);
    let Some((w0, h0, base)) = chain.first() else {
        return false;
    };
    let Ok(regen) = directxtex_native::rgba8_box_mip_chain(*w0, *h0, base) else {
        return false;
    };
    for k in 1..chain.len().min(regen.len()) {
        let a = &chain[k].2;
        let b = &regen[k].2;
        if a.len() != b.len() {
            return false;
        }
        let sum: f64 = a
            .iter()
            .zip(b.iter())
            .map(|(x, y)| {
                let d = f64::from(*x) - f64::from(*y);
                d * d
            })
            .sum();
        if (sum / a.len() as f64).sqrt() > PER_TEXEL_MIP_CONSISTENCY_MAX_RMSE {
            return false;
        }
    }
    true
}

/// Converts to u8 with the exact legacy rounding, then the legacy box mip chain and chain encoder (BC7 via GpuService).
#[allow(clippy::too_many_arguments)]
fn write_f32_as_dds_with_mips(
    rgba_f32: &[f32],
    width: u32,
    height: u32,
    format: &str,
    out_path: &Path,
    gpu: &GpuService,
    gpu_min_pixels: u32,
    use_gpu: bool,
    sink: &TextureOut<'_>,
    mip_flooding: bool,
) -> Result<(), ConversionError> {
    let _timer =
        directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Encode);
    let rgba_u8: Vec<u8> = rgba_f32
        .iter()
        .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();
    let chain = if mip_flooding {
        directxtex_native::rgba8_mip_flood_chain(width, height, &rgba_u8)?
    } else {
        directxtex_native::rgba8_box_mip_chain(width, height, &rgba_u8)?
    };
    let min_pixels = if use_gpu { gpu_min_pixels } else { u32::MAX };
    let bc7 = bc7_via_service(gpu, min_pixels);
    let output_format = if mip_flooding {
        directxtex_native::mip_flood_output_format(format, &rgba_u8)
    } else {
        format
    };
    let bytes = directxtex_native::encode_dds_from_owned_rgba8_chain(
        chain,
        output_format,
        false,
        Some(&bc7),
    )?;
    sink.put(out_path, &bytes)
}

fn is_black_glow(rgba: &[f32]) -> bool {
    // Below half an 8-bit step: quantises to 0 in every format the glow is written in.
    rgba.chunks_exact(4).all(|texel| texel[..3].iter().all(|channel| *channel < 0.5 / 255.0))
}

/// d+r+l bundle, as the bundle branch of `convert_fo76_to_fo4_paths` does it. Returns outputs written.
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_bundle(
    diffuse: &TexturePathInput,
    reflectivity: &TexturePathInput,
    lighting: &TexturePathInput,
    out_diffuse: Option<&TexturePathOutput>,
    out_specular: Option<&TexturePathOutput>,
    out_glow: Option<&TexturePathOutput>,
    force_diffuse_alpha_opaque: bool,
    conv_params: TextureConversionParamsPayload,
    gpu: &GpuService,
    use_gpu: bool,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
    mip_flood_diffuse: bool,
) -> Result<u32, ConversionError> {
    let d = directxtex_native::read_dds_float_rgba_image(&diffuse.path)?;
    let r = directxtex_native::read_dds_float_rgba_image(&reflectivity.path)?;
    let l = directxtex_native::read_dds_float_rgba_image(&lighting.path)?;
    let mut params: TextureConversionParams = conv_params.into();
    params.preserve_lighting_rgb_for_glow = is_named_glow_lighting_path(&lighting.path);
    let mut outputs = fo76_bundle_to_fo4_pixels_with_diffuse(
        std::borrow::Cow::Owned(d.rgba),
        &r.rgba,
        &l.rgba,
        d.width as usize,
        d.height as usize,
        r.width as usize,
        r.height as usize,
        l.width as usize,
        l.height as usize,
        params,
        out_glow.is_some(),
    ).map_err(ConversionError::external)?;
    if force_diffuse_alpha_opaque {
        for pixel in outputs.diffuse.chunks_exact_mut(4) {
            pixel[3] = 1.0;
        }
    }

    let mut written = 0u32;
    if let Some(out) = out_diffuse {
        let format = output_format_for_path(&out.role, d.dxgi_format, &out.format, &out.path);
        write_f32_as_dds_with_mips(
            &outputs.diffuse,
            d.width,
            d.height,
            &format,
            &out.path,
            gpu,
            gpu_min_pixels,
            use_gpu,
            sink,
            mip_flood_diffuse,
        )?;
        written += 1;
    }
    if let Some(out) = out_specular {
        let format = output_format_for_path(&out.role, r.dxgi_format, &out.format, &out.path);
        write_f32_as_dds_with_mips(
            &outputs.specgloss,
            d.width,
            d.height,
            &format,
            &out.path,
            gpu,
            gpu_min_pixels,
            use_gpu,
            sink,
            false,
        )?;
        written += 1;
    }
    // An all-black glow emits nothing; writing it would cost one identical file per `_l`.
    if let (Some(out), Some(glow)) = (out_glow, outputs.glow.as_ref().filter(|glow| !is_black_glow(glow))) {
        let format = output_format_for_path(&out.role, l.dxgi_format, &out.format, &out.path);
        write_f32_as_dds_with_mips(
            glow,
            d.width,
            d.height,
            &format,
            &out.path,
            gpu,
            gpu_min_pixels,
            use_gpu,
            sink,
            false,
        )?;
        written += 1;
    }
    Ok(written)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_starfield_pbr(
    diffuse: &TexturePathInput,
    metallic: &TexturePathInput,
    roughness: &TexturePathInput,
    ao: Option<&TexturePathInput>,
    out_diffuse: &TexturePathOutput,
    out_specular: &TexturePathOutput,
    conv_params: TextureConversionParamsPayload,
    gpu: &GpuService,
    use_gpu: bool,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
    mip_flood_diffuse: bool,
) -> Result<u32, ConversionError> {
    let d = directxtex_native::read_dds_float_rgba_image(&diffuse.path)?;
    let m = directxtex_native::read_dds_float_rgba_image(&metallic.path)?;
    let r = directxtex_native::read_dds_float_rgba_image(&roughness.path)?;
    let a = match ao {
        Some(input) => Some(directxtex_native::read_dds_float_rgba_image(&input.path)?),
        None => None,
    };
    let ao_pixels = a.as_ref().map(|image| image.rgba.as_slice());
    let outputs = starfield_pbr_to_fo4_pixels(
        &d.rgba,
        &m.rgba,
        &r.rgba,
        ao_pixels,
        d.width as usize,
        d.height as usize,
        m.width as usize,
        m.height as usize,
        r.width as usize,
        r.height as usize,
        a.as_ref().map_or(0, |image| image.width as usize),
        a.as_ref().map_or(0, |image| image.height as usize),
        conv_params.into(),
    ).map_err(ConversionError::external)?;

    let diffuse_format = output_format_for_path(
        &out_diffuse.role,
        d.dxgi_format,
        &out_diffuse.format,
        &out_diffuse.path,
    );
    write_f32_as_dds_with_mips(
        &outputs.diffuse,
        d.width,
        d.height,
        &diffuse_format,
        &out_diffuse.path,
        gpu,
        gpu_min_pixels,
        use_gpu,
        sink,
        mip_flood_diffuse,
    )?;

    let specular_format = output_format_for_path(
        &out_specular.role,
        r.dxgi_format,
        &out_specular.format,
        &out_specular.path,
    );
    write_f32_as_dds_with_mips(
        &outputs.specgloss,
        d.width,
        d.height,
        &specular_format,
        &out_specular.path,
        gpu,
        gpu_min_pixels,
        use_gpu,
        sink,
        false,
    )?;
    Ok(2)
}

/// r+l (no d), as the legacy converter does it (output at reflectivity dims).
pub(crate) fn execute_specgloss(
    reflectivity: &TexturePathInput,
    lighting: &TexturePathInput,
    out_specular: &TexturePathOutput,
    gpu: &GpuService,
    use_gpu: bool,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
) -> Result<(), ConversionError> {
    let r = directxtex_native::read_dds_float_rgba_image(&reflectivity.path)?;
    let l = directxtex_native::read_dds_float_rgba_image(&lighting.path)?;
    let specgloss = fo76_reflectivity_lighting_to_fo4_specgloss_pixels(
        &r.rgba,
        &l.rgba,
        r.width as usize,
        r.height as usize,
        l.width as usize,
        l.height as usize,
    ).map_err(ConversionError::external)?;
    let format = output_format_for_path(
        &out_specular.role,
        r.dxgi_format,
        &out_specular.format,
        &out_specular.path,
    );
    write_f32_as_dds_with_mips(
        &specgloss,
        r.width,
        r.height,
        &format,
        &out_specular.path,
        gpu,
        gpu_min_pixels,
        use_gpu,
        sink,
        false,
    )
}

/// FO4's normal format, independent of the source's. `output_format_for_path` is right for FO76 (already BC5)
/// but maps a Gamebryo DXT5 normal to BC7, a four-channel normal FO4 never ships (FO4 normals are BC5U).
fn fo4_normal_format(request_fallback: &str) -> String {
    if request_fallback.is_empty() {
        "BC5_UNORM".to_owned()
    } else {
        request_fallback.to_owned()
    }
}

/// FNV/FO3/Skyrim normal (+ optional env mask) → FO4 normal + spec/gloss, at the normal's dimensions (the mask is resized).
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_legacy_specgloss(
    normal: &TexturePathInput,
    envmask: Option<&TexturePathInput>,
    out_normal: Option<&TexturePathOutput>,
    out_specular: &TexturePathOutput,
    gloss_baseline: f32,
    gpu: &GpuService,
    use_gpu: bool,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
) -> Result<u32, ConversionError> {
    let n = directxtex_native::read_dds_float_rgba_image(&normal.path)?;
    let mask = match envmask {
        Some(input) => Some(directxtex_native::read_dds_float_rgba_image(&input.path)?),
        None => None,
    };

    let mask_pixels = mask.as_ref().map(|image| image.rgba.as_slice());
    let params = GamebryoSpecParams {
        gloss_baseline,
        ..GamebryoSpecParams::default()
    };
    let outputs = gamebryo_normal_envmask_to_fo4_specgloss_pixels(
        &n.rgba,
        mask_pixels,
        n.width as usize,
        n.height as usize,
        mask.as_ref().map_or(0, |image| image.width as usize),
        mask.as_ref().map_or(0, |image| image.height as usize),
        params,
    ).map_err(ConversionError::external)?;

    let mut written = 0u32;
    if let Some(out) = out_normal {
        let format = fo4_normal_format(&out.format);
        write_f32_as_dds_with_mips(
            &outputs.normal,
            n.width,
            n.height,
            &format,
            &out.path,
            gpu,
            gpu_min_pixels,
            use_gpu,
            sink,
            false,
        )?;
        written += 1;
    }

    let format = output_format_for_path(
        &out_specular.role,
        n.dxgi_format,
        &out_specular.format,
        &out_specular.path,
    );
    write_f32_as_dds_with_mips(
        &outputs.specgloss,
        n.width,
        n.height,
        &format,
        &out_specular.path,
        gpu,
        gpu_min_pixels,
        use_gpu,
        sink,
        false,
    )?;
    written += 1;

    Ok(written)
}

/// Greyscale specular → FO4 `_s` (R specular, G gloss 1.0 like `execute_legacy_specgloss`; the BGSM smoothness carries the exponent).
fn greyscale_spec_to_fo4_specgloss(rgba: &[f32]) -> Vec<f32> {
    rgba.chunks_exact(4).flat_map(|px| [px[0].clamp(0.0, 1.0), 1.0, 0.0, 1.0]).collect()
}

pub(crate) fn execute_legacy_spec_map(
    input: &TexturePathInput,
    output: &TexturePathOutput,
    gpu: &GpuService,
    use_gpu: bool,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
) -> Result<u32, ConversionError> {
    let image = directxtex_native::read_dds_float_rgba_image(&input.path)?;
    let format = output_format_for_path(&output.role, image.dxgi_format, &output.format, &output.path);
    write_f32_as_dds_with_mips(
        &greyscale_spec_to_fo4_specgloss(&image.rgba),
        image.width,
        image.height,
        &format,
        &output.path,
        gpu,
        gpu_min_pixels,
        use_gpu,
        sink,
        false,
    )?;
    Ok(1)
}

pub(crate) fn execute_star_opacity(
    input: &TexturePathInput,
    output: &TexturePathOutput,
    gpu: &GpuService,
    use_gpu: bool,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
) -> Result<u32, ConversionError> {
    let mut image = directxtex_native::read_dds_float_rgba_image(&input.path)?;
    for px in image.rgba.chunks_exact_mut(4) {
        px[3] = px[3].powf(2.2);
    }
    let format = output_format_for_path(&output.role, image.dxgi_format, &output.format, &output.path);
    write_f32_as_dds_with_mips(&image.rgba, image.width, image.height, &format, &output.path, gpu, gpu_min_pixels, use_gpu, sink, false)?;
    Ok(1)
}

/// Normalizes a source environment map into an FO4 cubemap. Returns `false` without writing when the
/// source is a flat 2D image; the caller substitutes a vanilla FO4 cubemap.
pub(crate) fn execute_cubemap_normalize(
    input: &TexturePathInput,
    output: &TexturePathOutput,
    sink: &TextureOut<'_>,
) -> Result<bool, ConversionError> {
    let _timer =
        directxtex_native::profiling::Timer::new(directxtex_native::profiling::Stage::Decode);
    let source = directxtex_native::profiling::read(&input.path)
        .map_err(|e| ConversionError::context(format!("read {}: {e}", input.path.display()), e))?;
    let Some(bytes) = super::cubemaps::normalize_cubemap_bytes(&source)? else {
        return Ok(false);
    };
    write_output_bytes(output, &bytes, sink)?;
    Ok(true)
}

pub(crate) fn execute_residue(
    input: &TexturePathInput,
    output: &TexturePathOutput,
    conv_params: TextureConversionParamsPayload,
    use_gpu: bool,
    gpu_min_pixels: u32,
) -> Result<TextureSetPathResult, ConversionError> {
    convert_texture_set_paths(TextureSetPathRequest {
        source_game: "fo76".to_string(),
        target_game: "fo4".to_string(),
        inputs: vec![input.clone()],
        outputs: vec![output.clone()],
        params: conv_params,
        use_gpu,
        gpu_min_pixels,
        parallel_compression: false,
    }).map_err(ConversionError::external)
}

fn is_landscape_diffuse_output(output: &TexturePathOutput) -> bool {
    output.role.eq_ignore_ascii_case("diffuse")
        && output
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.to_ascii_lowercase().ends_with("_d.dds"))
        && output.path.components().any(|component| {
            component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case("landscape")
        })
}

/// FO76's object LOD cutouts (`lod\generated\texturearrays\translucent|alphatested`): their shipped mips are box-filtered 1-bit
/// alpha that fills in solid, so FO4's alpha test at the shape's threshold turns a distant card into a dark slab.
fn is_lod_cutout_array_output(output: &TexturePathOutput) -> bool {
    let path = output.path.to_string_lossy().to_ascii_lowercase().replace('\\', "/");
    output.role.eq_ignore_ascii_case("diffuse")
        && (path.contains("lod/generated/texturearrays/translucent/")
            || path.contains("lod/generated/texturearrays/alphatested/"))
}

/// The LOD shapes' default alpha-test threshold (lodgen's `alpha_threshold` fallback).
const LOD_CUTOUT_ALPHA_REFERENCE: u8 = 128;

fn execute_lod_cutout_single(
    input: &TexturePathInput,
    output: &TexturePathOutput,
    target_format: &str,
    gpu: &GpuService,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
) -> Result<(), ConversionError> {
    let decoded = directxtex_native::read_dds_mips_rgba8(&input.path)?;
    let format = if target_format.is_empty() {
        output_format_for_path(&output.role, decoded.dxgi_format, &output.format, &output.path)
    } else {
        target_format.to_string()
    };
    let (width, height, base) = decoded
        .mips
        .into_iter()
        .next()
        .ok_or_else(|| ConversionError::InvalidData(format!("{}: no mips", input.path.display())))?;
    let output_format = directxtex_native::mip_flood_output_format(&format, &base).to_string();
    let chain =
        directxtex_native::rgba8_cutout_mip_chain(width, height, &base, LOD_CUTOUT_ALPHA_REFERENCE)?;
    let bc7 = bc7_via_service(gpu, gpu_min_pixels);
    let bytes =
        directxtex_native::encode_dds_from_owned_rgba8_chain(chain, &output_format, false, Some(&bc7))?;
    write_output_bytes(output, &bytes, sink)
}

fn execute_mip_flooded_single(
    input: &TexturePathInput,
    output: &TexturePathOutput,
    target_format: &str,
    gpu: &GpuService,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
) -> Result<(), ConversionError> {
    let decoded = directxtex_native::read_dds_mips_rgba8(&input.path)?;
    let format = if target_format.is_empty() {
        output_format_for_path(
            &output.role,
            decoded.dxgi_format,
            &output.format,
            &output.path,
        )
    } else {
        target_format.to_string()
    };
    encode_per_texel_chain(
        decoded.mips,
        output,
        &format,
        false,
        gpu,
        gpu_min_pixels,
        sink,
        true,
    )
}

/// An output the legacy converter wrote straight to disk becomes the job's (`adopt`); with
/// `flood`, it is then replaced by its mip-flooded re-encode (a declared rewrite).
fn adopt_converter_output(
    output: &TexturePathOutput,
    flood: Option<(&GpuService, u32)>,
    sink: &TextureOut<'_>,
) -> Result<(), ConversionError> {
    let flooded = match flood {
        Some((gpu, gpu_min_pixels)) => {
            let decoded = directxtex_native::read_dds_mips_rgba8(&output.path)?;
            let format = output_format_for_path(&output.role, decoded.dxgi_format, &output.format, &output.path);
            Some(per_texel_bytes(decoded.mips, &format, false, gpu, gpu_min_pixels, true)?)
        }
        None => None,
    };
    let adopted = sink.adopt(&output.path)?;
    match flooded {
        Some(bytes) => sink.rewrite(&output.path, &adopted, &bytes),
        None => Ok(()),
    }
}

/// Dispatch one triaged task. Returns
/// (outputs_written, outputs_skipped, per_texel_demoted_to_residue, mip_flooded_outputs).
pub(crate) fn execute_task_with_landscape_mip_flooding(
    task: &TextureTask,
    conv_params: TextureConversionParamsPayload,
    gpu: &GpuService,
    use_gpu: bool,
    gpu_min_pixels: u32,
    landscape_mip_flooding: bool,
    sink: &TextureOut<'_>,
) -> Result<(u32, u32, bool, u32), ConversionError> {
    match task {
        TextureTask::Single {
            input,
            output,
            target_format,
            class,
            normal_kernel,
        } => {
            let mip_flooding = landscape_mip_flooding && is_landscape_diffuse_output(output);
            if is_lod_cutout_array_output(output) {
                let min_pixels = if use_gpu { gpu_min_pixels } else { u32::MAX };
                return execute_lod_cutout_single(input, output, target_format, gpu, min_pixels, sink)
                    .map(|()| (1, 0, false, 1));
            }
            match class {
                TriageClass::PassThrough if mip_flooding => {
                    let min_pixels = if use_gpu { gpu_min_pixels } else { u32::MAX };
                    execute_mip_flooded_single(input, output, target_format, gpu, min_pixels, sink)
                        .map(|()| (1, 0, false, 1))
                }
                TriageClass::PassThrough => {
                    execute_pass_through(input, output, sink).map(|()| (1, 0, false, 0))
                }
                TriageClass::PerTexel => {
                    let min_pixels = if use_gpu { gpu_min_pixels } else { u32::MAX };
                    let decoded = directxtex_native::read_dds_mips_rgba8(&input.path)?;
                    if source_mips_box_consistent(&decoded.mips) {
                        encode_per_texel_chain(
                            decoded.mips,
                            output,
                            target_format,
                            *normal_kernel,
                            gpu,
                            min_pixels,
                            sink,
                            mip_flooding,
                        )
                        .map(|()| (1, 0, false, u32::from(mip_flooding)))
                    } else {
                        materials_native::texture_convert::convert_fo76_individual_image(
                            &input.role,
                            output,
                            decoded.into_base_float_image()?,
                            use_gpu,
                            gpu_min_pixels,
                            false,
                        ).map_err(ConversionError::external)?;
                        adopt_converter_output(output, mip_flooding.then_some((gpu, min_pixels)), sink)?;
                        Ok((1, 0, true, u32::from(mip_flooding)))
                    }
                }
                TriageClass::BundleRecompile => {
                    unreachable!("triage never emits Single with BundleRecompile")
                }
            }
        }
        TextureTask::SingleResidue { input, output } => {
            let result = execute_residue(input, output, conv_params, use_gpu, gpu_min_pixels)?;
            let flood = landscape_mip_flooding
                && is_landscape_diffuse_output(output)
                && !result.converted.is_empty();
            if source_vfs::is_file(&output.path) {
                let min_pixels = if use_gpu { gpu_min_pixels } else { u32::MAX };
                adopt_converter_output(output, flood.then_some((gpu, min_pixels)), sink)?;
            }
            Ok((
                result.converted.len() as u32,
                result.skipped.len() as u32,
                false,
                u32::from(
                    landscape_mip_flooding
                        && is_landscape_diffuse_output(output)
                        && !result.converted.is_empty(),
                ),
            ))
        }
        TextureTask::Bundle {
            diffuse,
            reflectivity,
            lighting,
            out_diffuse,
            out_specular,
            out_glow,
            force_diffuse_alpha_opaque,
        } => {
            let mip_flood_diffuse = landscape_mip_flooding
                && out_diffuse
                    .as_ref()
                    .is_some_and(is_landscape_diffuse_output);
            execute_bundle(
                diffuse,
                reflectivity,
                lighting,
                out_diffuse.as_ref(),
                out_specular.as_ref(),
                out_glow.as_ref(),
                *force_diffuse_alpha_opaque,
                conv_params,
                gpu,
                use_gpu,
                gpu_min_pixels,
                sink,
                mip_flood_diffuse,
            )
            .map(|written| (written, 0, false, u32::from(mip_flood_diffuse)))
        }
        TextureTask::SpecGloss {
            reflectivity,
            lighting,
            out_specular,
        } => execute_specgloss(
            reflectivity,
            lighting,
            out_specular,
            gpu,
            use_gpu,
            gpu_min_pixels,
            sink,
        )
        .map(|()| (1, 0, false, 0)),
        TextureTask::StarfieldPbr {
            diffuse,
            metallic,
            roughness,
            ao,
            out_diffuse,
            out_specular,
        } => {
            let mip_flood_diffuse =
                landscape_mip_flooding && is_landscape_diffuse_output(out_diffuse);
            execute_starfield_pbr(
                diffuse,
                metallic,
                roughness,
                ao.as_ref(),
                out_diffuse,
                out_specular,
                conv_params,
                gpu,
                use_gpu,
                gpu_min_pixels,
                sink,
                mip_flood_diffuse,
            )
            .map(|written| (written, 0, false, u32::from(mip_flood_diffuse)))
        }
        TextureTask::LegacySpecGloss {
            normal,
            envmask,
            out_normal,
            out_specular,
            gloss_baseline,
        } => execute_legacy_specgloss(
            normal,
            envmask.as_ref(),
            out_normal.as_ref(),
            out_specular,
            *gloss_baseline,
            gpu,
            use_gpu,
            gpu_min_pixels,
            sink,
        )
        .map(|written| (written, 0, false, 0)),
        TextureTask::LegacySpecMap { input, output } => {
            execute_legacy_spec_map(input, output, gpu, use_gpu, gpu_min_pixels, sink).map(|written| (written, 0, false, 0))
        }
        TextureTask::StarOpacity { input, output } => {
            execute_star_opacity(input, output, gpu, use_gpu, gpu_min_pixels, sink).map(|written| (written, 0, false, 0))
        }
        TextureTask::CubemapNormalize { input, output } => {
            execute_cubemap_normalize(input, output, sink)
                .map(|written| (u32::from(written), 0, false, 0))
        }
    }
}

#[cfg(test)]
pub(crate) fn execute_task(
    task: &TextureTask,
    conv_params: TextureConversionParamsPayload,
    gpu: &GpuService,
    use_gpu: bool,
    gpu_min_pixels: u32,
    sink: &TextureOut<'_>,
) -> Result<(u32, u32, bool), ConversionError> {
    execute_task_with_landscape_mip_flooding(
        task,
        conv_params,
        gpu,
        use_gpu,
        gpu_min_pixels,
        false,
        sink,
    )
    .map(|(written, skipped, demoted, _)| (written, skipped, demoted))
}

#[cfg(test)]
pub(crate) fn test_by() -> regen_core::JobRef {
    let kind = regen_core::JobKind::TextureGroup;
    regen_core::JobRef { kind, key: regen_core::JobKey::new(kind, b"test", &[]) }
}

#[cfg(test)]
pub(crate) fn sink_in(root: &Path) -> TextureOut<'static> {
    let sink = Box::leak(Box::new(regen_core::Sink::loose(root.to_path_buf())));
    TextureOut { sink, by: test_by() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use materials_native::texture_convert::{TexturePathInput, TexturePathOutput};
    use std::path::Path;

    pub(super) fn write_tex(dir: &Path, name: &str, w: u32, h: u32, format: &str, mips: bool) {
        let rgba: Vec<u8> = (0..(w as usize) * (h as usize) * 4)
            .map(|i| (i * 31 % 256) as u8)
            .collect();
        directxtex_native::write_dds_rgba_image(&dir.join(name), w, h, &rgba, format, mips)
            .unwrap();
    }

    #[test]
    fn faint_star_opacity_nearly_goes_and_full_opacity_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let rgba: Vec<u8> = (0..16).flat_map(|i| [200, 180, 160, if i < 8 { 51 } else { 255 }]).collect();
        let input = TexturePathInput { role: "diffuse".into(), path: tmp.path().join("SkyStars.dds") };
        let output = TexturePathOutput { role: "diffuse".into(), path: tmp.path().join("out/SkyStars.dds"), format: "R8G8B8A8_UNORM".into() };
        directxtex_native::write_dds_rgba_image(&input.path, 4, 4, &rgba, "R8G8B8A8_UNORM", false).unwrap();
        execute_star_opacity(&input, &output, &GpuService::start_cpu_only(), false, u32::MAX, &sink_in(tmp.path())).unwrap();
        let written = directxtex_native::read_dds_float_rgba_image(&output.path).unwrap().rgba;
        assert!(written[3] < 0.05, "{}", written[3]);
        assert!(written[15 * 4 + 3] > 0.95, "{}", written[15 * 4 + 3]);
    }

    #[test]
    fn legacy_specgloss_and_residue_report_shared_stages() {
        {
            // A source-mapped format would land on BC7 and keep the source's blue channel.
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "crate01_n.dds", 16, 16, "BC3_UNORM", true);

            let normal = TexturePathInput {
                role: "normal".to_string(),
                path: tmp.join("crate01_n.dds"),
            };
            let out_normal = TexturePathOutput {
                role: "normal".to_string(),
                path: tmp.join("out").join("crate01_n.dds"),
                format: "BC5_UNORM".to_string(),
            };
            let out_specular = TexturePathOutput {
                role: "specular".to_string(),
                path: tmp.join("out").join("crate01_s.dds"),
                format: "BC5_UNORM".to_string(),
            };

            let gpu = GpuService::start_cpu_only();
            execute_legacy_specgloss(
                &normal,
                None,
                Some(&out_normal),
                &out_specular,
                0.8,
                &gpu,
                false,
                u32::MAX,
                &sink_in(&tmp),
            )
            .unwrap();

            let probe = directxtex_native::read_dds_probe(&out_normal.path).unwrap();
            assert_eq!(probe.dxgi_format, 83, "FO4 normals are BC5_UNORM");

            let decoded = directxtex_native::read_dds_float_rgba_image(&out_normal.path).unwrap();
            let max_blue = decoded
                .rgba
                .chunks_exact(4)
                .map(|texel| texel[2])
                .fold(0.0f32, f32::max);
            assert_eq!(max_blue, 0.0, "BC5 leaves no blue for FO4 to misread");
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp = tempfile::tempdir().unwrap();
            write_tex(tmp.path(), "normal_n.dds", 16, 16, "BC7_UNORM", true);
            let input = TexturePathInput {
                role: "normal".into(),
                path: tmp.path().join("normal_n.dds"),
            };
            let output = TexturePathOutput {
                role: "normal".into(),
                path: tmp.path().join("out.dds"),
                format: "BC7_UNORM".into(),
            };
            let (result, timings) = directxtex_native::profiling::capture(|| {
                execute_residue(
                    &input,
                    &output,
                    TextureConversionParamsPayload::default(),
                    false,
                    u32::MAX,
                )
            });
            assert_eq!(result.unwrap().converted.len(), 1);
            assert!(timings.read_ns > 0);
            assert!(timings.decode_ns > 0);
            assert!(timings.material_ns > 0);
            assert!(timings.encode_ns > 0);
            assert!(timings.write_ns > 0);
            assert_eq!(timings.gpu_wait_ns, 0);
        }
    }

    #[test]
    fn native_copy_matches_buffered_receipts_on_loose_and_compressed_mounted_inputs() {
        use bsarchive_native::{archive_api::pack_archive_impl, source_vfs::ArchiveSource};

        let dir = tempfile::tempdir().unwrap();
        let loose = dir.path().join("loose");
        let mounted = dir.path().join("mounted");
        std::fs::create_dir(&loose).unwrap();
        write_tex(&loose, "copy.dds", 16, 16, "BC1_UNORM", true);
        let mut large = std::fs::read(loose.join("copy.dds")).unwrap();
        large[12..16].copy_from_slice(&4096u32.to_le_bytes());
        large[16..20].copy_from_slice(&4096u32.to_le_bytes());
        large[20..24].copy_from_slice(&(4096u32 * 4096 / 2).to_le_bytes());
        large[28..32].copy_from_slice(&2u32.to_le_bytes());
        let header_len = directxtex_native::read_dds_probe_bytes(&large).unwrap().data_offset;
        large.resize(header_len + (4096 * 4096 + 2048 * 2048) / 2, 0x75);
        std::fs::write(loose.join("large.dds"), large).unwrap();
        write_tex(&loose, "mips.dds", 16, 16, "BC1_UNORM", false);
        write_tex(&loose, "signed.dds", 16, 16, "BC5_UNORM", true);
        let mut signed = std::fs::read(loose.join("signed.dds")).unwrap();
        signed[84..88].copy_from_slice(b"DX10");
        signed.splice(128..128, [84u32, 3, 0, 1, 0].into_iter().flat_map(u32::to_le_bytes));
        std::fs::write(loose.join("signed.dds"), signed).unwrap();
        let archive = dir.path().join("Textures.ba2");
        pack_archive_impl(&loose, &archive, "fo76dds", true, 4, false, None, Some(1), vec![], vec![]).unwrap();
        let (_mount, count, skipped) = ArchiveSource::mount(&mounted, &[archive]).unwrap();
        assert_eq!((count, skipped.len()), (4, 0));
        let gpu = GpuService::start_cpu_only();
        for root in [&mounted, &loose] {
            for name in ["copy.dds", "large.dds", "mips.dds", "signed.dds"] {
                let path = root.join(name);
                let expected_sink = sink_in(&dir.path().join("old").join(root.file_name().unwrap()));
                let actual_sink = sink_in(&dir.path().join("new").join(root.file_name().unwrap()));
                let at = regen_core::DataPath::new(name).unwrap();
                let bytes = source_vfs::read(&path).unwrap();
                let eligible = bytes.get(..148).is_some_and(|header| super::super::native_textures::can_copy_as_authored(header));
                assert_eq!(eligible, matches!(name, "copy.dds" | "large.dds"));
                let by = copy_ref(&at, &path, if eligible { "copy" } else { "native" });
                let expected = if eligible { bytes } else {
                    super::super::native_textures::native_texture_bytes(&path, bytes, None).unwrap()
                };
                let receipt = expected_sink.sink.put(&at, &expected, by).unwrap();
                let input = TexturePathInput { path, role: "diffuse".into() };
                let output = TexturePathOutput { path: actual_sink.sink.data_root().join(name), role: "diffuse".into(), format: String::new() };
                execute_native_copy(&input, &output, &gpu, u32::MAX, &actual_sink).unwrap();
                assert_eq!(std::fs::read(&output.path).unwrap(), expected);
                assert_eq!(actual_sink.sink.receipt(&at).unwrap(), receipt);
            }
        }
    }

    #[test]
    fn native_copy_still_repairs_signed_normals_and_missing_mips() {
        let tmp = tempfile::tempdir().unwrap();
        let gpu = GpuService::start_cpu_only();
        for (name, format, signed) in [
            ("normal.dds", "BC5_UNORM", true),
            ("diffuse.dds", "BC7_UNORM", false),
        ] {
            write_tex(tmp.path(), name, 16, 16, format, signed);
            let input = TexturePathInput {
                role: if signed { "normal" } else { "diffuse" }.into(),
                path: tmp.path().join(name),
            };
            if signed {
                let mut source = source_vfs::read(&input.path).unwrap();
                assert_eq!(&source[84..88], b"ATI2");
                source[84..88].copy_from_slice(b"DX10");
                source.splice(128..128, [84u32, 3, 0, 1, 0].into_iter().flat_map(u32::to_le_bytes));
                std::fs::write(&input.path, source).unwrap();
                assert_eq!(directxtex_native::read_dds_probe(&input.path).unwrap().dxgi_format, 84);
            }
            let output = TexturePathOutput {
                role: input.role.clone(),
                path: tmp.path().join("out").join(name),
                format: String::new(),
            };
            execute_native_copy(&input, &output, &gpu, u32::MAX, &sink_in(tmp.path())).unwrap();
            let probe = directxtex_native::read_dds_probe(&output.path).unwrap();
            assert_eq!(probe.mip_levels, directxtex_native::full_mip_count(16, 16));
            assert_eq!(probe.dxgi_format, if signed { 83 } else { 98 });
            assert_ne!(
                source_vfs::read(&input.path).unwrap(),
                source_vfs::read(&output.path).unwrap(),
            );
        }
    }

    #[test]
    fn pass_through_output_and_sink_stream_source_bytes() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "rock_d.dds", 16, 16, "BC7_UNORM", true);
            let input = TexturePathInput {
                role: "diffuse".to_string(),
                path: tmp.join("rock_d.dds"),
            };
            let output = TexturePathOutput {
                role: "diffuse".to_string(),
                path: tmp.join("out").join("sub").join("rock_d.dds"),
                format: "BC7_UNORM".to_string(),
            };

            execute_pass_through(&input, &output, &sink_in(&tmp)).unwrap();

            let src = source_vfs::read(&input.path).unwrap();
            let out = source_vfs::read(&output.path).unwrap();
            assert_eq!(out, src, "PassThrough must be a byte copy");
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "crate_d.dds", 16, 16, "BC7_UNORM", true);
            let mod_root = tmp.join("mod");
            let data_root = mod_root.join("data");
            let input = TexturePathInput {
                role: "diffuse".to_string(),
                path: tmp.join("crate_d.dds"),
            };
            let output = TexturePathOutput {
                role: "diffuse".to_string(),
                path: data_root.join("Textures").join("Props").join("crate_d.dds"),
                format: "BC7_UNORM".to_string(),
            };
            let sink = std::sync::Arc::new(crate::sinks::SinkSet {
                ba2: Some(
                    crate::sinks::Ba2ShardWriter::new_in_place(
                        tmp.join("Out - Main.ba2"),
                        tmp.join("Out - Textures.ba2"),
                        0,
                        vec!["textures/".into()],
                        Vec::new(),
                        false,
                    )
                    .unwrap(),
                ),
                loose: crate::sinks::LooseSink { enabled: false, mod_root },
                terrain: crate::sinks::TerrainSidecarSink::default(),
            });
            let jobs_sink = regen_core::Sink::new(data_root.clone(), Some(sink.clone() as std::sync::Arc<dyn regen_core::ArchiveSink>));
            let writer = TextureOut { sink: &jobs_sink, by: test_by() };

            execute_pass_through(&input, &output, &writer).unwrap();

            assert!(
                !output.path.exists(),
                "stream mode should not write {}",
                output.path.display()
            );
            assert_eq!(
                sink.ba2.as_ref().unwrap().streamed_rel_paths(),
                vec!["textures/props/crate_d.dds".to_string()]
            );
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    fn read_mips(p: &Path) -> directxtex_native::DdsMipsRgba8 {
        directxtex_native::read_dds_mips_rgba8(p).unwrap()
    }

    pub(super) fn rmse(a: &[u8], b: &[u8]) -> f64 {
        assert_eq!(a.len(), b.len());
        let sum: f64 = a
            .iter()
            .zip(b.iter())
            .map(|(x, y)| {
                let d = f64::from(*x) - f64::from(*y);
                d * d
            })
            .sum();
        (sum / a.len() as f64).sqrt()
    }

    #[test]
    fn per_texel_mips_match_legacy_or_demote_divergent_sources() {
        {
            // Mip 0 is exact (same inputs, same encoder); deeper mips differ (source mips vs box regen), so compare by RMSE.
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "armor_n.dds", 32, 32, "BC7_UNORM", true);
            let input = TexturePathInput {
                role: "normal".to_string(),
                path: tmp.join("armor_n.dds"),
            };

            let legacy_out = TexturePathOutput {
                role: "normal".to_string(),
                path: tmp.join("legacy").join("armor_n.dds"),
                format: "BC5_UNORM".to_string(),
            };
            convert_texture_set_paths(TextureSetPathRequest {
                source_game: "fo76".to_string(),
                target_game: "fo4".to_string(),
                inputs: vec![input.clone()],
                outputs: vec![legacy_out.clone()],
                params: TextureConversionParamsPayload::default(),
                use_gpu: false,
                gpu_min_pixels: 0,
                parallel_compression: false,
            })
            .unwrap();

            let engine_out = TexturePathOutput {
                role: "normal".to_string(),
                path: tmp.join("new").join("armor_n.dds"),
                format: "BC5_UNORM".to_string(),
            };
            let svc = GpuService::start_cpu_only();
            execute_per_texel(
                &input,
                &engine_out,
                "BC7_UNORM",
                true,
                &svc,
                512 * 512,
                &sink_in(&tmp),
            )
            .unwrap();
            svc.shutdown();

            let legacy = read_mips(&legacy_out.path);
            let ours = read_mips(&engine_out.path);
            assert_eq!(ours.mips.len(), legacy.mips.len());
            assert_eq!(
                ours.mips[0].2, legacy.mips[0].2,
                "mip 0 must decode identically"
            );
            for k in 1..ours.mips.len() {
                let e = rmse(&ours.mips[k].2, &legacy.mips[k].2);
                assert!(e <= 24.0, "mip {k} RMSE {e} exceeds tolerance");
            }
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            // Deep mips that are not box-downscales of mip0 (authored chains) make the executor fall back to the legacy path.
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            let mip0: Vec<u8> = (0..32usize * 32 * 4)
                .map(|i| (i * 31 % 256) as u8)
                .collect();
            let mut chain = vec![(32u32, 32u32, mip0)];
            let (mut w, mut h) = (16u32, 16u32);
            loop {
                chain.push((w, h, vec![255u8; (w as usize) * (h as usize) * 4]));
                if w == 1 && h == 1 {
                    break;
                }
                w = (w / 2).max(1);
                h = (h / 2).max(1);
            }
            let bytes =
                directxtex_native::encode_dds_from_rgba8_chain(&chain, "BC3_UNORM", false, None)
                    .unwrap();
            std::fs::write(tmp.join("weird_d.dds"), bytes).unwrap();
            let names = ["weird_d.dds"];

            let legacy_req = fo76_request(&tmp, &names, &tmp.join("legacy"));
            convert_texture_set_paths(legacy_req.clone()).unwrap();

            let ours_req = fo76_request(&tmp, &names, &tmp.join("new"));
            let tasks = crate::texture_engine::triage_request(&ours_req, &HashMap::new(), false);
            assert!(
                matches!(
                    tasks[0],
                    TextureTask::Single {
                        class: TriageClass::PerTexel,
                        ..
                    }
                ),
                "header looks fine — triage must still classify PerTexel"
            );
            let svc = GpuService::start_cpu_only();
            let mut demoted_count = 0u32;
            for task in &tasks {
                let (_, _, demoted) = execute_task(
                    task,
                    TextureConversionParamsPayload::default(),
                    &svc,
                    false,
                    0,
                    &sink_in(&tmp),
                )
                .unwrap();
                if demoted {
                    demoted_count += 1;
                }
            }
            svc.shutdown();
            assert_eq!(
                demoted_count, 1,
                "divergent-mip PerTexel must demote to residue"
            );
            assert_outputs_byte_equal(&legacy_req, &ours_req);
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    use crate::phase::textures::{build_request, game_texture_suffixes, group_textures};
    use std::collections::HashMap;

    fn fo76_request(dir: &Path, names: &[&str], out_dir: &Path) -> TextureSetPathRequest {
        let paths: Vec<String> = names
            .iter()
            .map(|n| dir.join(n).to_string_lossy().to_string())
            .collect();
        let groups = group_textures(&paths, dir, game_texture_suffixes("fo76"), "fo76");
        assert_eq!(groups.len(), 1);
        build_request(
            &groups[0],
            out_dir,
            "fo76",
            "fo4",
            game_texture_suffixes("fo76"),
            game_texture_suffixes("fo4"),
            &HashMap::new(),
            TextureConversionParamsPayload::default(),
            false,
            0,
        )
        .unwrap()
    }

    fn assert_outputs_byte_equal(legacy: &TextureSetPathRequest, ours: &TextureSetPathRequest) {
        let mut compared = 0usize;
        for (l, n) in legacy.outputs.iter().zip(ours.outputs.iter()) {
            assert_eq!(l.role, n.role);
            // build_request can list phantom outputs that neither converter writes; if the legacy converter skipped one, the engine skips it too.
            match source_vfs::read(&l.path) {
                Ok(lb) => {
                    let nb = source_vfs::read(&n.path)
                        .unwrap_or_else(|_| panic!("engine {} missing", n.path.display()));
                    assert_eq!(nb, lb, "role {}: engine bytes must equal legacy", l.role);
                    compared += 1;
                }
                Err(_) => assert!(
                    !n.path.is_file(),
                    "engine wrote {} but legacy did not — divergence",
                    n.path.display()
                ),
            }
        }
        assert!(compared >= 1, "no outputs were actually compared");
    }

    #[test]
    fn lone_lighting_glow_is_the_alpha_mask_not_the_packed_rgb() {
        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        std::fs::create_dir_all(&tmp).unwrap();
        let lighting = [128u8, 240, 0, 64].repeat(16 * 16);
        directxtex_native::write_dds_rgba_image(
            &tmp.join("panel_l.dds"),
            16,
            16,
            &lighting,
            "R8G8B8A8_UNORM",
            true,
        )
        .unwrap();

        let request = fo76_request(&tmp, &["panel_l.dds"], &tmp.join("out"));
        let tasks = crate::texture_engine::triage_request(&request, &HashMap::new(), false);
        assert_eq!(tasks.len(), 1);
        let svc = GpuService::start_cpu_only();
        execute_task(
            &tasks[0],
            TextureConversionParamsPayload::default(),
            &svc,
            false,
            0,
            &sink_in(&tmp),
        )
        .unwrap();
        svc.shutdown();

        let glow =
            directxtex_native::read_dds_rgba_image(&tmp.join("out").join("panel_g.dds")).unwrap();
        for texel in glow.rgba.chunks_exact(4) {
            assert!(
                texel[..3].iter().all(|channel| channel.abs_diff(64) <= 2),
                "glow texel {texel:?} must be the `_l` alpha mask"
            );
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bundle_specgloss_and_residue_outputs_byte_match_legacy_converter() {
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "kit_d.dds", 16, 16, "BC7_UNORM", true);
            write_tex(&tmp, "kit_r.dds", 8, 8, "R8G8B8A8_UNORM", true);
            write_tex(&tmp, "kit_l.dds", 16, 16, "BC7_UNORM", true);
            let names = ["kit_d.dds", "kit_r.dds", "kit_l.dds"];

            let legacy_req = fo76_request(&tmp, &names, &tmp.join("legacy"));
            convert_texture_set_paths(legacy_req.clone()).unwrap();

            let ours_req = fo76_request(&tmp, &names, &tmp.join("new"));
            let tasks = crate::texture_engine::triage_request(&ours_req, &HashMap::new(), false);
            let svc = GpuService::start_cpu_only();
            for task in &tasks {
                execute_task(
                    task,
                    TextureConversionParamsPayload::default(),
                    &svc,
                    false,
                    0,
                    &sink_in(&tmp),
                )
                .unwrap();
            }
            svc.shutdown();

            assert_outputs_byte_equal(&legacy_req, &ours_req);
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "pipe_r.dds", 16, 16, "BC7_UNORM", true);
            write_tex(&tmp, "pipe_l.dds", 8, 8, "BC7_UNORM", true);
            let names = ["pipe_r.dds", "pipe_l.dds"];

            let legacy_req = fo76_request(&tmp, &names, &tmp.join("legacy"));
            convert_texture_set_paths(legacy_req.clone()).unwrap();

            let ours_req = fo76_request(&tmp, &names, &tmp.join("new"));
            let tasks = crate::texture_engine::triage_request(&ours_req, &HashMap::new(), false);
            assert!(
                tasks
                    .iter()
                    .any(|t| matches!(t, TextureTask::SpecGloss { .. }))
            );
            let svc = GpuService::start_cpu_only();
            for task in &tasks {
                execute_task(
                    task,
                    TextureConversionParamsPayload::default(),
                    &svc,
                    false,
                    0,
                    &sink_in(&tmp),
                )
                .unwrap();
            }
            svc.shutdown();

            assert_outputs_byte_equal(&legacy_req, &ours_req);
            let _ = std::fs::remove_dir_all(&tmp);
        }
        {
            let tmp_guard = tempfile::tempdir().unwrap();
            let tmp = tmp_guard.path().to_path_buf();
            std::fs::create_dir_all(&tmp).unwrap();
            write_tex(&tmp, "odd_d.dds", 16, 16, "BC7_UNORM", false);
            let names = ["odd_d.dds"];

            let legacy_req = fo76_request(&tmp, &names, &tmp.join("legacy"));
            convert_texture_set_paths(legacy_req.clone()).unwrap();

            let ours_req = fo76_request(&tmp, &names, &tmp.join("new"));
            let tasks = crate::texture_engine::triage_request(&ours_req, &HashMap::new(), false);
            assert!(matches!(tasks[0], TextureTask::SingleResidue { .. }));
            let svc = GpuService::start_cpu_only();
            for task in &tasks {
                execute_task(
                    task,
                    TextureConversionParamsPayload::default(),
                    &svc,
                    false,
                    0,
                    &sink_in(&tmp),
                )
                .unwrap();
            }
            svc.shutdown();

            assert_outputs_byte_equal(&legacy_req, &ours_req);
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    #[test]
    fn pbr_carry_bundle_keeps_raw_sources_and_drops_specular_and_glow() {
        let tmp_guard = tempfile::tempdir().unwrap();
        let tmp = tmp_guard.path().to_path_buf();
        std::fs::create_dir_all(&tmp).unwrap();
        write_tex(&tmp, "kit_d.dds", 16, 16, "BC7_UNORM", true);
        write_tex(&tmp, "kit_r.dds", 8, 8, "R8G8B8A8_UNORM", true);
        write_tex(&tmp, "kit_l.dds", 16, 16, "BC7_UNORM", true);
        write_tex(&tmp, "kit_n.dds", 16, 16, "BC5_UNORM", true);
        let names = ["kit_d.dds", "kit_r.dds", "kit_l.dds", "kit_n.dds"];

        let legacy_req = fo76_request(&tmp, &names, &tmp.join("legacy"));
        convert_texture_set_paths(legacy_req.clone()).unwrap();

        let ours_req = fo76_request(&tmp, &names, &tmp.join("new"));
        let tasks = crate::texture_engine::triage_request(&ours_req, &HashMap::new(), true);
        let svc = GpuService::start_cpu_only();
        for task in &tasks {
            execute_task(
                task,
                TextureConversionParamsPayload::default(),
                &svc,
                false,
                0,
                &sink_in(&tmp),
            )
            .unwrap();
        }
        svc.shutdown();

        for suffix in ["d", "r", "l", "n"] {
            assert_eq!(
                source_vfs::read(tmp.join("new").join(format!("kit_{suffix}.dds"))).unwrap(),
                source_vfs::read(tmp.join(format!("kit_{suffix}.dds"))).unwrap(),
                "carried _{suffix} must be byte-identical to its source"
            );
        }
        for role in ["specular", "glow"] {
            let ours = ours_req
                .outputs
                .iter()
                .find(|output| output.role == role)
                .unwrap();
            assert!(!ours.path.exists(), "pbr_carry must not write the {role} map");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
