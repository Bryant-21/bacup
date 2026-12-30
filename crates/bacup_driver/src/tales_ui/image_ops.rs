// Pillow-exact image operations (integer formulas from Pillow libImaging).
use std::path::Path;

use super::TalesUiError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gray {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

pub type BBox = (usize, usize, usize, usize);

impl Rgba {
    pub fn new(width: usize, height: usize, fill: [u8; 4]) -> Self {
        Self { width, height, data: fill.iter().copied().cycle().take(width * height * 4).collect() }
    }

    pub fn channel(&self, index: usize) -> Gray {
        Gray { width: self.width, height: self.height, data: self.data.chunks_exact(4).map(|p| p[index]).collect() }
    }

    pub fn putalpha(&mut self, alpha: &Gray) {
        assert_eq!((self.width, self.height), (alpha.width, alpha.height));
        for (pixel, a) in self.data.chunks_exact_mut(4).zip(&alpha.data) {
            pixel[3] = *a;
        }
    }

    pub fn to_l(&self) -> Gray {
        let data = self.data.chunks_exact(4).map(|p| {
            ((u32::from(p[0]) * 19595 + u32::from(p[1]) * 38470 + u32::from(p[2]) * 7471 + 0x8000) >> 16) as u8
        });
        Gray { width: self.width, height: self.height, data: data.collect() }
    }

    pub fn alpha_bbox(&self) -> Option<BBox> {
        self.channel(3).bbox()
    }

    pub fn paste(&mut self, source: &Rgba, at: (i64, i64)) {
        paste_pixels(&mut self.data, self.width, self.height, &source.data, source.width, source.height, 4, at);
    }
}

impl Gray {
    pub fn new(width: usize, height: usize) -> Self {
        Self { width, height, data: vec![0; width * height] }
    }

    pub fn point(&self, lut: &[u8; 256]) -> Gray {
        Gray { width: self.width, height: self.height, data: self.data.iter().map(|v| lut[usize::from(*v)]).collect() }
    }

    pub fn multiply(&self, other: &Gray) -> Gray {
        assert_eq!((self.width, self.height), (other.width, other.height));
        let data = self.data.iter().zip(&other.data).map(|(a, b)| (u32::from(*a) * u32::from(*b) / 255) as u8);
        Gray { width: self.width, height: self.height, data: data.collect() }
    }

    /// Box of the non-zero pixels, `(left, top, right, bottom)` exclusive, as Pillow `getbbox`.
    pub fn bbox(&self) -> Option<BBox> {
        let (mut left, mut top, mut right, mut bottom) = (self.width, self.height, 0, 0);
        for (y, row) in self.data.chunks_exact(self.width.max(1)).enumerate() {
            if let Some(first) = row.iter().position(|v| *v != 0) {
                let last = row.iter().rposition(|v| *v != 0).unwrap_or(first);
                (left, right) = (left.min(first), right.max(last + 1));
                (top, bottom) = (top.min(y), y + 1);
            }
        }
        (right > 0).then_some((left, top, right, bottom))
    }

    pub fn paste(&mut self, source: &Gray, at: (i64, i64)) {
        paste_pixels(&mut self.data, self.width, self.height, &source.data, source.width, source.height, 1, at);
    }

    /// `thumbnail(size, Image.Resampling.LANCZOS)` (reducing_gap 2.0).
    pub fn thumbnail(&self, max_width: usize, max_height: usize) -> Gray {
        let (w, h) = (self.width, self.height);
        if max_width >= w && max_height >= h {
            return self.clone();
        }
        let aspect = w as f64 / h as f64;
        let round_aspect = |number: f64, key: &dyn Fn(f64) -> f64| {
            let (floor, ceil) = (number.floor(), number.ceil());
            (if key(ceil) < key(floor) { ceil } else { floor }).max(1.0) as usize
        };
        let (mut x, mut y) = (max_width, max_height);
        if x as f64 / y as f64 >= aspect {
            let yf = y as f64;
            x = round_aspect(yf * aspect, &|n| (aspect - n / yf).abs());
        } else {
            let xf = x as f64;
            y = round_aspect(xf / aspect, &|n| if n == 0.0 { 0.0 } else { (aspect - xf / n).abs() });
        }
        if (x, y) == (w, h) {
            return self.clone();
        }
        let factor = |extent: usize, target: usize| ((extent as f64 / target as f64 / 2.0) as usize).max(1);
        let (fx, fy) = (factor(w, x), factor(h, y));
        if fx > 1 || fy > 1 {
            self.reduce(fx, fy).resample(x, y, (w as f64 / fx as f64, h as f64 / fy as f64))
        } else {
            self.resample(x, y, (w as f64, h as f64))
        }
    }

    fn reduce(&self, fx: usize, fy: usize) -> Gray {
        let (ow, oh) = (self.width.div_ceil(fx), self.height.div_ceil(fy));
        let mut out = Gray::new(ow, oh);
        for oy in 0..oh {
            for ox in 0..ow {
                let (x0, y0) = (ox * fx, oy * fy);
                let (x1, y1) = ((x0 + fx).min(self.width), (y0 + fy).min(self.height));
                let count = ((x1 - x0) * (y1 - y0)) as u32;
                let sum: u32 = (y0..y1)
                    .flat_map(|y| &self.data[y * self.width + x0..y * self.width + x1])
                    .map(|v| u32::from(*v))
                    .sum();
                out.data[oy * ow + ox] = (((sum + count / 2) * ((1 << 24) / count)) >> 24) as u8;
            }
        }
        out
    }

    /// Pillow computes coefficients from the float box, so `conversion::image_resize::lanczos_rgba`
    /// (whole-image box only) cannot serve the post-`reduce` thumbnail step.
    fn resample(&self, out_w: usize, out_h: usize, box_size: (f64, f64)) -> Gray {
        // Pillow hands the box to C as float32, which changes the coefficients.
        let box_size = (f64::from(box_size.0 as f32), f64::from(box_size.1 as f32));
        let horizontal = out_w != self.width || box_size.0 != self.width as f64;
        let vertical = out_h != self.height || box_size.1 != self.height as f64;
        // shortcut: pass order is an empirical fit (Pillow 13 picks vertical-first for tall
        // thumbnails; 0 misses on 200 aspect-preserving cases, not a derived rule), revisit
        // if a non-thumbnail caller needs exact Gray resizes.
        let vertical_first = horizontal && vertical && self.height > 2 * self.width;
        let mut image = self.clone();
        if vertical_first {
            image = image.pass_vertical(out_h, box_size.1);
        }
        if horizontal {
            image = image.pass_horizontal(out_w, box_size.0);
        }
        if vertical && !vertical_first {
            image = image.pass_vertical(out_h, box_size.1);
        }
        image
    }

    fn pass_horizontal(&self, out_w: usize, extent: f64) -> Gray {
        let weights = coefficients(self.width, extent, out_w);
        let mut out = Gray::new(out_w, self.height);
        for y in 0..self.height {
            for (x, (start, taps)) in weights.iter().enumerate() {
                out.data[y * out_w + x] = tap_sum(taps.iter().enumerate().map(|(i, w)| (self.data[y * self.width + start + i], *w)));
            }
        }
        out
    }

    fn pass_vertical(&self, out_h: usize, extent: f64) -> Gray {
        let weights = coefficients(self.height, extent, out_h);
        let mut out = Gray::new(self.width, out_h);
        for (y, (start, taps)) in weights.iter().enumerate() {
            for x in 0..self.width {
                out.data[y * self.width + x] = tap_sum(taps.iter().enumerate().map(|(i, w)| (self.data[(start + i) * self.width + x], *w)));
            }
        }
        out
    }
}

fn tap_sum(taps: impl Iterator<Item = (u8, i32)>) -> u8 {
    let sum = taps.fold(1i64 << 21, |acc, (value, weight)| acc + i64::from(value) * i64::from(weight));
    (sum >> 22).clamp(0, 255) as u8
}

fn coefficients(input: usize, box_extent: f64, output: usize) -> Vec<(usize, Vec<i32>)> {
    let scale = box_extent / output as f64;
    let filter_scale = scale.max(1.0);
    let support = 3.0 * filter_scale;
    let sinc = |x: f64| if x == 0.0 { 1.0 } else { (x * std::f64::consts::PI).sin() / (x * std::f64::consts::PI) };
    (0..output)
        .map(|at| {
            let center = (at as f64 + 0.5) * scale;
            let start = ((center - support + 0.5) as isize).max(0) as usize;
            let end = ((center + support + 0.5) as usize).min(input);
            let weights: Vec<f64> = (start..end)
                .map(|x| {
                    let x = (x as f64 - center + 0.5) / filter_scale;
                    if (-3.0..3.0).contains(&x) { sinc(x) * sinc(x / 3.0) } else { 0.0 }
                })
                .collect();
            let sum: f64 = weights.iter().sum();
            let fixed = weights.into_iter().map(|w| {
                let w = if sum != 0.0 { w / sum } else { w };
                (w * (1 << 22) as f64 + if w < 0.0 { -0.5 } else { 0.5 }) as i32
            });
            (start, fixed.collect())
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn paste_pixels(dst: &mut [u8], dw: usize, dh: usize, src: &[u8], sw: usize, sh: usize, bpp: usize, at: (i64, i64)) {
    let first = (-at.0).max(0) as usize;
    let last = sw.min((dw as i64 - at.0).max(0) as usize);
    if first >= last {
        return;
    }
    for sy in 0..sh {
        let y = at.1 + sy as i64;
        if y < 0 || y >= dh as i64 {
            continue;
        }
        let d = (y as usize * dw + (at.0 + first as i64) as usize) * bpp;
        dst[d..d + (last - first) * bpp].copy_from_slice(&src[(sy * sw + first) * bpp..(sy * sw + last) * bpp]);
    }
}

pub fn merge(red: &Gray, green: &Gray, blue: &Gray, alpha: &Gray) -> Rgba {
    let data = (0..red.data.len()).flat_map(|i| [red.data[i], green.data[i], blue.data[i], alpha.data[i]]).collect();
    Rgba { width: red.width, height: red.height, data }
}

/// Lanczos resize with Pillow's premultiplied-alpha handling.
pub fn resize_rgba(image: &Rgba, width: usize, height: usize) -> Rgba {
    let data = conversion_native::image_resize::lanczos_rgba(image.data.clone(), image.width, image.height, width, height);
    Rgba { width, height, data }
}

/// BC7 needs whole 4x4 blocks: pad transparently right/bottom (`pad`) or Lanczos-resize to fill.
pub fn align_to_blocks(image: &Rgba, pad: bool) -> Rgba {
    let (width, height) = (image.width.div_ceil(4) * 4, image.height.div_ceil(4) * 4);
    if (width, height) == (image.width, image.height) {
        return image.clone();
    }
    if !pad {
        return resize_rgba(image, width, height);
    }
    let mut padded = Rgba::new(width, height, [0; 4]);
    padded.paste(image, (0, 0));
    padded
}

/// BC7 DDS with mips (GPU encoder); the suffix is forced to `.dds`.
pub fn write_ui_dds(image: &Rgba, path: &Path, pad: bool) -> Result<std::path::PathBuf, TalesUiError> {
    let path = path.with_extension("dds");
    if let Some(parent) = path.parent() {
        crate::util::named_fs::create_dir_all(parent)?;
    }
    let aligned = align_to_blocks(image, pad);
    directxtex_native::dds_io::save_dds_rgba(
        &path,
        aligned.width as u32,
        aligned.height as u32,
        &aligned.data,
        "BC7_UNORM",
        false,
        true,
        true,
    )
    .map_err(TalesUiError::Invalid)?;
    Ok(path)
}

pub fn load_png(bytes: &[u8]) -> Result<Rgba, TalesUiError> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|error| TalesUiError::Invalid(format!("PNG decode failed: {error}")))?
        .to_rgba8();
    Ok(Rgba { width: image.width() as usize, height: image.height() as usize, data: image.into_raw() })
}

pub fn load_dds(path: &Path) -> Result<Rgba, TalesUiError> {
    let image = directxtex_native::read_dds_rgba_image(path).map_err(TalesUiError::Invalid)?;
    Ok(Rgba { width: image.width as usize, height: image.height as usize, data: image.rgba })
}
