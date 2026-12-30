//! Texture decode, path resolution, GPU upload and the bounded caches. Includes the `create_default_*` helpers.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bsarchive::ArchiveReader;

use crate::error::{RenderError, Result};
use crate::families::GameId;
use crate::gpu::Gpu;

const MAX_TEX_CACHE: usize = 256;
const MAX_DECODE_CACHE: usize = 512;
const MAX_RESOLVE_CACHE: usize = 2048;

const ERROR_PIXEL: [u8; 4] = [0xff, 0x00, 0xff, 0xff];
const FALLBACK_ENVMAP_PIXEL: [u8; 4] = [0x40, 0x40, 0x40, 0xff];
const UV_CHECKER_PNG: &[u8] = include_bytes!("../assets/uv_checker.png");

#[derive(Debug, Clone)]
pub struct AssetContext {
    pub texture_dirs: Vec<PathBuf>,
    pub archives: Vec<PathBuf>,
    pub game: GameId,
}

#[derive(Debug)]
pub struct Texture2d {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    /// The source was an sRGB-flagged DDS (`*_UNORM_SRGB`), which the decoder already converted to linear:
    /// shaders must not decode it again.
    pub srgb_decoded: bool,
}

impl Texture2d {
    pub fn size(&self) -> (u32, u32) {
        (self.texture.width(), self.texture.height())
    }
}

/// CPU-side RGBA8 pixels, ready for upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedTexture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Where a texture path resolved to: a loose file, or the bytes of an archive member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedTexture {
    File(PathBuf),
    Bytes(Vec<u8>),
}

pub fn decode_texture(path: &Path) -> Option<DecodedTexture> {
    if !source_vfs::exists(&path) {
        return None;
    }
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dds")) {
        let img = directxtex::read_dds_rgba_image(path).ok()?;
        return Some(DecodedTexture { width: img.width, height: img.height, rgba: img.rgba });
    }
    let img = image::open(path).ok()?.to_rgba8();
    Some(DecodedTexture { width: img.width(), height: img.height(), rgba: img.into_raw() })
}

pub fn decode_texture_bytes(data: &[u8]) -> Option<DecodedTexture> {
    if data.starts_with(b"DDS ") {
        let img = directxtex::read_dds_rgba_image_bytes(data).ok()?;
        return Some(DecodedTexture { width: img.width, height: img.height, rgba: img.rgba });
    }
    let img = image::load_from_memory(data).ok()?.to_rgba8();
    Some(DecodedTexture { width: img.width(), height: img.height(), rgba: img.into_raw() })
}

/// Decodes many DDS files on worker threads, keyed by the path string.
pub fn batch_decode_dds(paths: &[PathBuf]) -> HashMap<String, Option<DecodedTexture>> {
    if paths.is_empty() {
        return HashMap::new();
    }
    let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
    let workers = paths.len().min((cpus / 2).max(8)).min(16);
    let chunk = paths.len().div_ceil(workers);
    let mut out = HashMap::with_capacity(paths.len());
    std::thread::scope(|scope| {
        let handles: Vec<_> = paths
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter().map(|p| (p.to_string_lossy().into_owned(), decode_texture(p))).collect::<Vec<_>>()
                })
            })
            .collect();
        for handle in handles {
            out.extend(handle.join().expect("decode worker panicked"));
        }
    });
    out
}

/// For each of `dst` texels, the `(source index, overlap)` taps of the source span it covers. Equals a 2x2 box
/// for even sizes. For odd sizes the span is fractional, which matches how GL `glGenerateMipmap` (NVIDIA) filters
/// non-power-of-two textures (a 4080x4080 checker minified here differed by 4% of pixels otherwise).
fn axis_footprints(src: u32, dst: u32) -> Vec<Vec<(u32, f32)>> {
    let scale = src as f32 / dst as f32;
    (0..dst)
        .map(|i| {
            let (lo, hi) = (i as f32 * scale, (i + 1) as f32 * scale);
            (lo.floor() as u32..(hi.ceil() as u32).min(src))
                .map(|k| (k, (hi.min(k as f32 + 1.0) - lo.max(k as f32)).max(0.0)))
                .collect()
        })
        .collect()
}

fn mip_chain(width: u32, height: u32, base: &[u8]) -> Vec<(u32, u32, Vec<u8>)> {
    let mut levels = vec![(width, height, base.to_vec())];
    loop {
        let (w, h, src) = levels.last().expect("non-empty");
        let (w, h) = (*w, *h);
        if w == 1 && h == 1 {
            return levels;
        }
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut dst = Vec::with_capacity((nw * nh * 4) as usize);
        let (xs, ys) = (axis_footprints(w, nw), axis_footprints(h, nh));
        for y_taps in &ys {
            for x_taps in &xs {
                for c in 0..4usize {
                    let (mut sum, mut weight) = (0.0f32, 0.0f32);
                    for &(yy, wy) in y_taps {
                        for &(xx, wx) in x_taps {
                            sum += f32::from(src[((yy * w + xx) * 4) as usize + c]) * wx * wy;
                            weight += wx * wy;
                        }
                    }
                    dst.push((sum / weight + 0.5) as u8);
                }
            }
        }
        levels.push((nw, nh, dst));
    }
}

fn write_levels(gpu: &Gpu, texture: &wgpu::Texture, levels: &[(u32, u32, Vec<u8>)]) {
    for (level, (w, h, data)) in levels.iter().enumerate() {
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(*h) },
            wgpu::Extent3d { width: *w, height: *h, depth_or_array_layers: 1 },
        );
    }
}

/// True when `dds` is a DDS whose DX10 header names an sRGB format that `directxtex::read_dds_rgba_image`
/// converts to linear. The one exception is the BGRA/BGRX cubemap path, which copies the stored bytes.
pub fn dds_decodes_srgb_to_linear(dds: &[u8]) -> bool {
    const DDSCAPS2_CUBEMAP: u32 = 0x200;
    let u32_at = |offset: usize| dds.get(offset..offset + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if !dds.starts_with(b"DDS ") || dds.get(84..88) != Some(b"DX10".as_slice()) {
        return false;
    }
    let Some(format) = u32_at(128) else { return false };
    let bgra_srgb = matches!(format, 91 | 93); // B8G8R8A8_UNORM_SRGB, B8G8R8X8_UNORM_SRGB
    let cubemap = u32_at(112).is_some_and(|caps2| caps2 & DDSCAPS2_CUBEMAP != 0)
        || u32_at(136).is_some_and(|misc| misc & 0x4 != 0);
    directxtex::is_srgb_dxgi_format(format) && !(bgra_srgb && cubemap)
}

/// [`dds_decodes_srgb_to_linear`] for a file, reading only its header.
pub fn file_decodes_srgb_to_linear(path: &Path) -> bool {
    let mut header = [0u8; 148];
    source_vfs::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut header)).is_ok()
        && dds_decodes_srgb_to_linear(&header)
}

fn resolved_decodes_srgb_to_linear(resolved: &ResolvedTexture) -> bool {
    match resolved {
        ResolvedTexture::Bytes(b) => dds_decodes_srgb_to_linear(b),
        ResolvedTexture::File(p) => file_decodes_srgb_to_linear(p),
    }
}

/// Stored sRGB-encoded bytes as linear bytes (alpha untouched): the decode a colour map needs when its
/// shader expects linear input and the loader left it encoded.
pub fn srgb_bytes_to_linear(rgba: &mut [u8]) {
    let lut: [u8; 256] = std::array::from_fn(|i| {
        let c = i as f32 / 255.0;
        let linear = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        (linear * 255.0).round() as u8
    });
    for px in rgba.chunks_exact_mut(4) {
        for c in &mut px[..3] {
            *c = lut[usize::from(*c)];
        }
    }
}

/// Uploads RGBA8 pixels as an `Rgba8Unorm` 2D texture, with a CPU-built mip chain when asked.
pub fn upload_decoded(gpu: &Gpu, decoded: &DecodedTexture, build_mipmaps: bool) -> Arc<Texture2d> {
    upload_pixels(gpu, decoded, build_mipmaps, false)
}

/// [`upload_decoded`] recording whether the pixels are an sRGB-flagged source already decoded to linear.
pub fn upload_pixels(gpu: &Gpu, decoded: &DecodedTexture, build_mipmaps: bool, srgb_decoded: bool) -> Arc<Texture2d> {
    let levels = if build_mipmaps {
        mip_chain(decoded.width, decoded.height, &decoded.rgba)
    } else {
        vec![(decoded.width, decoded.height, decoded.rgba.clone())]
    };
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("renderer texture"),
        size: wgpu::Extent3d { width: decoded.width, height: decoded.height, depth_or_array_layers: 1 },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    write_levels(gpu, &texture, &levels);
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    Arc::new(Texture2d { texture, view, srgb_decoded })
}

fn solid(gpu: &Gpu, width: u32, height: u32, rgba: Vec<u8>) -> Arc<Texture2d> {
    upload_decoded(gpu, &DecodedTexture { width, height, rgba }, false)
}

/// Bounded map that evicts the oldest insertion first (reads do not refresh).
#[derive(Debug)]
struct Lru<V> {
    map: HashMap<String, V>,
    order: VecDeque<String>,
    max: usize,
}

impl<V> Lru<V> {
    fn new(max: usize) -> Self {
        Self { map: HashMap::new(), order: VecDeque::new(), max }
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.map.get(key)
    }

    fn put(&mut self, key: String, value: V) {
        if self.map.insert(key.clone(), value).is_some() {
            self.order.retain(|k| *k != key);
        }
        self.order.push_back(key);
        while self.map.len() > self.max {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            }
        }
    }

    fn remove(&mut self, key: &str) -> Option<V> {
        let value = self.map.remove(key)?;
        self.order.retain(|k| k != key);
        Some(value)
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

type ResolveKey = (String, Vec<PathBuf>);
type DirListing = Option<HashMap<String, OsString>>;
/// With the names of its members in lower case: the reader scans the whole archive for a name it does not have.
type OpenArchive = (Arc<ArchiveReader>, HashSet<String>);

pub struct TextureCache {
    textures: Lru<Arc<Texture2d>>,
    decoded: Lru<Option<Arc<DecodedTexture>>>,
    resolved: HashMap<ResolveKey, PathBuf>,
    resolved_order: VecDeque<ResolveKey>,
    dir_listings: HashMap<PathBuf, DirListing>,
    archives: HashMap<PathBuf, Option<OpenArchive>>,
    material_sources: HashMap<String, String>,
    default_diffuse: Option<Arc<Texture2d>>,
    default_normal: Option<Arc<Texture2d>>,
    default_spec: Option<Arc<Texture2d>>,
    uv_checker: Option<Arc<Texture2d>>,
}

impl std::fmt::Debug for TextureCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextureCache").field("textures", &self.textures.map.len()).finish_non_exhaustive()
    }
}

impl Default for TextureCache {
    fn default() -> Self {
        Self {
            textures: Lru::new(MAX_TEX_CACHE),
            decoded: Lru::new(MAX_DECODE_CACHE),
            resolved: HashMap::new(),
            resolved_order: VecDeque::new(),
            dir_listings: HashMap::new(),
            archives: HashMap::new(),
            material_sources: HashMap::new(),
            default_diffuse: None,
            default_normal: None,
            default_spec: None,
            uv_checker: None,
        }
    }
}

pub fn texture_path_candidates(tex_path: &str) -> Vec<String> {
    fn add(out: &mut Vec<String>, candidate: &str) {
        let candidate = candidate.trim_start_matches('/');
        if !candidate.is_empty() && !out.iter().any(|c| c == candidate) {
            out.push(candidate.to_string());
        }
    }
    let mut out: Vec<String> = Vec::new();
    add(&mut out, tex_path);
    if tex_path.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data/")) {
        add(&mut out, &tex_path[5..]);
    }
    // Vanilla FO4 shapes name their BGSM by the build machine's path (`C:/Projects/Fallout4/Build/PC/Data/materials/..`).
    if let Some(i) = tex_path.to_ascii_lowercase().rfind("/data/") {
        add(&mut out, &tex_path[i + 6..]);
    }
    for candidate in out.clone() {
        if !candidate.get(..9).is_some_and(|p| p.eq_ignore_ascii_case("textures/")) {
            add(&mut out, &format!("Textures/{candidate}"));
        }
    }
    out
}

fn archive_texture_key(path: &str, cubemap: bool) -> String {
    format!("ba2:{}{path}", if cubemap { "cube:" } else { "" })
}

fn normalize_tex_path(tex_path: &str) -> String {
    tex_path.replace('\\', "/").trim().trim_end_matches('\0').to_string()
}

impl TextureCache {
    fn listing(&mut self, dir: &Path) -> Option<&HashMap<String, OsString>> {
        self.dir_listings
            .entry(dir.to_path_buf())
            .or_insert_with(|| {
                let entries = std::fs::read_dir(dir).ok()?;
                Some(
                    entries
                        .flatten()
                        .map(|e| (e.file_name().to_string_lossy().to_lowercase(), e.file_name()))
                        .collect(),
                )
            })
            .as_ref()
    }

    fn case_insensitive_resolve(&mut self, base: &Path, rel_path: &str) -> Option<PathBuf> {
        let mut current = base.to_path_buf();
        for segment in rel_path.split('/').filter(|s| !s.is_empty()) {
            let name = self.listing(&current)?.get(&segment.to_lowercase())?.clone();
            current.push(name);
        }
        source_vfs::is_file(&current).then_some(current)
    }

    fn archive(&mut self, path: &Path) -> Option<&OpenArchive> {
        self.archives
            .entry(path.to_path_buf())
            .or_insert_with(|| {
                let reader = ArchiveReader::open(path).ok()?;
                let names = reader.list_files().iter().map(|name| normalize_tex_path(name).to_ascii_lowercase()).collect();
                Some((Arc::new(reader), names))
            })
            .as_ref()
    }

    /// Loose files first (case-insensitive, through every texture dir), then archive members.
    pub fn resolve_texture_path(&mut self, assets: &AssetContext, tex_path: &str) -> Option<ResolvedTexture> {
        self.resolve_in_dirs(assets, tex_path).or_else(|| self.read_from_archives(assets, tex_path))
    }

    fn resolve_in_dirs(&mut self, assets: &AssetContext, tex_path: &str) -> Option<ResolvedTexture> {
        if tex_path.is_empty() {
            return None;
        }
        let tex_path = normalize_tex_path(tex_path);
        let key: ResolveKey = (tex_path.clone(), assets.texture_dirs.clone());
        if let Some(hit) = self.resolved.get(&key) {
            return Some(ResolvedTexture::File(hit.clone()));
        }
        let candidates = texture_path_candidates(&tex_path);
        for base in &assets.texture_dirs {
            for candidate in &candidates {
                if let Some(found) = self.case_insensitive_resolve(base, candidate) {
                    self.resolved.insert(key.clone(), found.clone());
                    self.resolved_order.retain(|k| *k != key);
                    self.resolved_order.push_back(key);
                    while self.resolved.len() > MAX_RESOLVE_CACHE {
                        if let Some(oldest) = self.resolved_order.pop_front() {
                            self.resolved.remove(&oldest);
                        }
                    }
                    return Some(ResolvedTexture::File(found));
                }
            }
            // A dir mounted over game archives (--source-archives) answers in its place in the order.
            if source_vfs::is_mounted(base) {
                for candidate in &candidates {
                    if let Ok(bytes) = source_vfs::read(base.join(candidate)) {
                        return Some(ResolvedTexture::Bytes(bytes));
                    }
                }
            }
        }
        None
    }

    fn read_from_archives(&mut self, assets: &AssetContext, tex_path: &str) -> Option<ResolvedTexture> {
        for candidate in texture_path_candidates(&normalize_tex_path(tex_path)) {
            let name = candidate.trim_start_matches("./").to_ascii_lowercase();
            for archive in &assets.archives {
                let member = self.archive(archive).filter(|(_, names)| names.contains(&name));
                if let Some(bytes) = member.and_then(|(reader, _)| reader.read_file(&candidate).ok()) {
                    return Some(ResolvedTexture::Bytes(bytes));
                }
            }
        }
        None
    }

    fn load_resolved(
        &mut self,
        gpu: &Gpu,
        resolved: ResolvedTexture,
        archive_key: &str,
        cubemap: bool,
    ) -> Arc<Texture2d> {
        let (key, decode_key) = match &resolved {
            ResolvedTexture::File(p) => {
                let s = p.to_string_lossy().into_owned();
                (if cubemap { format!("cube:{s}") } else { s.clone() }, s)
            }
            ResolvedTexture::Bytes(_) => {
                (archive_texture_key(archive_key, cubemap), format!("ba2:{archive_key}"))
            }
        };
        if let Some(hit) = self.textures.get(&key) {
            return hit.clone();
        }
        let decoded = match self.decoded.get(&decode_key) {
            Some(cached) => cached.clone(),
            None => match &resolved {
                ResolvedTexture::File(p) => decode_texture(p).map(Arc::new),
                ResolvedTexture::Bytes(b) => decode_texture_bytes(b).map(Arc::new),
            },
        };
        let tex = match decoded {
            Some(d) => upload_pixels(gpu, &d, !cubemap, resolved_decodes_srgb_to_linear(&resolved)),
            None => {
                let pixel = if cubemap { FALLBACK_ENVMAP_PIXEL } else { ERROR_PIXEL };
                solid(gpu, 1, 1, pixel.to_vec())
            }
        };
        self.textures.put(key, tex.clone());
        tex
    }

    fn load_path(&mut self, gpu: &Gpu, assets: &AssetContext, path: &str, cubemap: bool) -> Result<Arc<Texture2d>> {
        let archive_key = normalize_tex_path(path).to_lowercase();
        let mut resolved = self.resolve_in_dirs(assets, path);
        if resolved.is_none() {
            // Before the archives are asked, which would unpack the whole texture again.
            if let Some(hit) = self.textures.get(&archive_texture_key(&archive_key, cubemap)) {
                return Ok(hit.clone());
            }
            resolved = self.read_from_archives(assets, path);
        }
        let resolved = resolved.ok_or_else(|| RenderError::Asset(format!("texture not found: {path}")))?;
        Ok(self.load_resolved(gpu, resolved, &archive_key, cubemap))
    }

    pub fn load_texture_path(&mut self, gpu: &Gpu, assets: &AssetContext, path: &str) -> Result<Arc<Texture2d>> {
        self.load_path(gpu, assets, path, false)
    }

    /// FO4 env maps are single 2D latlong images: no mip chain, 1x1 grey on decode failure.
    pub fn load_cubemap_path(&mut self, gpu: &Gpu, assets: &AssetContext, path: &str) -> Result<Arc<Texture2d>> {
        self.load_path(gpu, assets, path, true)
    }

    /// Whether the texture at `path` is an sRGB-flagged DDS the decoder converts to linear.
    pub fn decodes_srgb_to_linear(&mut self, assets: &AssetContext, path: &str) -> bool {
        self.resolve_texture_path(assets, path).is_some_and(|r| resolved_decodes_srgb_to_linear(&r))
    }

    /// Cached CPU pixels for a path (no GPU upload). An uncached texture is decoded fresh and not cached.
    pub fn get_decoded(&mut self, assets: &AssetContext, path: &str) -> Option<Arc<DecodedTexture>> {
        let resolved = self.resolve_texture_path(assets, path)?;
        let key = match &resolved {
            ResolvedTexture::File(p) => p.to_string_lossy().into_owned(),
            ResolvedTexture::Bytes(_) => format!("ba2:{}", normalize_tex_path(path).to_lowercase()),
        };
        if let Some(cached) = self.decoded.get(&key) {
            return cached.clone();
        }
        match resolved {
            ResolvedTexture::File(p) => decode_texture(&p).map(Arc::new),
            ResolvedTexture::Bytes(b) => decode_texture_bytes(&b).map(Arc::new),
        }
    }

    pub fn insert_decoded(&mut self, key: &str, decoded: Option<DecodedTexture>) {
        self.decoded.put(key.to_string(), decoded.map(Arc::new));
    }

    /// Writes new pixels into the cached GPU texture for `path`. Errors when the path is not cached, undecodable,
    /// or the size changed (evicted: a full NIF reload picks it up).
    pub fn reload_texture_inplace(&mut self, gpu: &Gpu, _assets: &AssetContext, path: &str) -> Result<()> {
        let tex = self
            .textures
            .get(path)
            .cloned()
            .ok_or_else(|| RenderError::Asset(format!("texture not cached: {path}")))?;
        let decoded = decode_texture(Path::new(path))
            .ok_or_else(|| RenderError::Asset(format!("could not decode {path}")))?;
        if tex.size() != (decoded.width, decoded.height) {
            self.textures.remove(path);
            self.decoded.remove(path);
            return Err(RenderError::Asset(format!("texture size changed for {path}; reload the NIF")));
        }
        let levels = if tex.texture.mip_level_count() > 1 {
            mip_chain(decoded.width, decoded.height, &decoded.rgba)
        } else {
            vec![(decoded.width, decoded.height, decoded.rgba.clone())]
        };
        write_levels(gpu, &tex.texture, &levels);
        self.decoded.put(path.to_string(), Some(Arc::new(decoded)));
        Ok(())
    }

    /// Records which loose material file a cached parsed-material key came from.
    pub fn remember_material_source(&mut self, cache_key: &str, abs_path: &str) {
        self.material_sources.insert(cache_key.to_string(), abs_path.to_string());
    }

    /// Forgets the cache keys sourced from `abs_path` and returns them so the owner of the parsed
    /// material cache can drop the same keys.
    pub fn invalidate_material_source(&mut self, abs_path: &str) -> Vec<String> {
        let norm = |p: &str| p.replace('\\', "/").to_lowercase();
        let target = norm(abs_path);
        let keys: Vec<String> =
            self.material_sources.iter().filter(|(_, src)| norm(src) == target).map(|(k, _)| k.clone()).collect();
        for key in &keys {
            self.material_sources.remove(key);
        }
        keys
    }

    pub fn invalidate_material_cache(&mut self) {
        self.material_sources.clear();
    }

    /// Absolute loose-file paths of cached GPU textures (skips cubemaps and archive entries).
    pub fn loaded_paths(&self) -> Vec<String> {
        self.textures
            .order
            .iter()
            .filter(|k| {
                let p = Path::new(k.as_str());
                !k.starts_with("cube:") && p.is_absolute() && source_vfs::is_file(&p)
            })
            .cloned()
            .collect()
    }

    pub fn on_nif_unload(&mut self, _nif_id: &str) {}

    /// Full wipe, for switching game profiles.
    pub fn clear(&mut self) {
        self.textures.clear();
        self.decoded.clear();
        self.resolved.clear();
        self.resolved_order.clear();
        self.dir_listings.clear();
        self.archives.clear();
        self.material_sources.clear();
    }

    /// 2x2 amber checkerboard: the "no texture" diffuse.
    pub fn default_diffuse(&mut self, gpu: &Gpu) -> Arc<Texture2d> {
        self.default_diffuse
            .get_or_insert_with(|| {
                let y = [0xff, 0xbf, 0x00, 0xff];
                let d = [0xbf, 0x8f, 0x00, 0xff];
                solid(gpu, 2, 2, [y, d, d, y].concat())
            })
            .clone()
    }

    /// 1x1 flat normal (0.5, 0.5, 1.0).
    pub fn default_normal(&mut self, gpu: &Gpu) -> Arc<Texture2d> {
        self.default_normal.get_or_insert_with(|| solid(gpu, 1, 1, vec![0x80, 0x80, 0xff, 0xff])).clone()
    }

    /// 1x1 black specular.
    pub fn default_spec(&mut self, gpu: &Gpu) -> Arc<Texture2d> {
        self.default_spec.get_or_insert_with(|| solid(gpu, 1, 1, vec![0, 0, 0, 0xff])).clone()
    }

    /// The UV checker, flipped top-to-bottom exactly as uploaded.
    pub fn uv_checker(&mut self, gpu: &Gpu) -> Arc<Texture2d> {
        self.uv_checker
            .get_or_insert_with(|| {
                let img = image::load_from_memory(UV_CHECKER_PNG).expect("embedded uv_checker.png").to_rgba8();
                let img = image::imageops::flip_vertical(&img);
                let decoded = DecodedTexture { width: img.width(), height: img.height(), rgba: img.into_raw() };
                upload_decoded(gpu, &decoded, true)
            })
            .clone()
    }
}
