//! Starfield's `Video/*.bk2` visions. They are Bink 2 revision `j`, which FO4's Bink refuses: a missing or refused video
//! leaves the screen black for good. FO4's library still plays Bink 1 under a `.bk2` name, so each is decoded with
//! Starfield's own library and written again as Bink 1 (`BIKi`) of DCT blocks and copies of the previous frame.

use std::fs;
use std::path::Path;

use rayon::prelude::*;

use super::menu_media::bink_frames;

/// FO4 has its own video of this name.
const MENU_LOOP: &str = "MainMenuLoop.bk2";
const AUDIO_TRACKS_AT: usize = 40;

/// Writes every silent video of Starfield's `Data/Video` folder at half its size to `<mod_path>/data/Video`; returns how many, and
/// why others were left out.
pub fn convert_videos(folder: &Path, mod_path: &Path) -> std::io::Result<(usize, Vec<String>)> {
    let Some(runtime) = folder.ancestors().nth(2).map(|game| game.join("bink2w64.dll")).filter(|dll| dll.is_file()) else {
        return Ok((0, vec!["no bink2w64.dll beside Starfield's Data folder".to_owned()]));
    };
    let target = mod_path.join("data/Video");
    let videos: Vec<_> = source_vfs::walk_files(folder)
        .into_iter()
        .filter(|path| path.extension().is_some_and(|e| e.eq_ignore_ascii_case("bk2")))
        .filter(|path| path.file_name().is_some_and(|name| !name.eq_ignore_ascii_case(MENU_LOOP)))
        .collect();
    if videos.is_empty() {
        return Ok((0, Vec::new()));
    }
    crate::util::named_fs::create_dir_all(&target)?;
    let results: Vec<Result<(), String>> = videos
        .par_iter()
        .map(|video| {
            let bytes = convert(&runtime, video)?;
            fs::write(target.join(video.file_name().unwrap_or_default()), bytes).map_err(|error| error.to_string())
        })
        .collect();
    let skipped = videos.iter().zip(&results).filter_map(|(video, r)| r.as_ref().err().map(|why| format!("{}: {why}", video.display()))).collect();
    Ok((results.iter().filter(|r| r.is_ok()).count(), skipped))
}

fn convert(runtime: &Path, video: &Path) -> Result<Vec<u8>, String> {
    let mut header = [0u8; AUDIO_TRACKS_AT + 4];
    std::io::Read::read_exact(&mut crate::util::named_fs::open(video).map_err(|e| e.to_string())?, &mut header).map_err(|e| e.to_string())?;
    // shortcut: no Bink audio encoder; write one if a video that plays in the converted game has sound.
    if header[AUDIO_TRACKS_AT..] != [0; 4] {
        return Err("has sound".to_owned());
    }
    let mut encoder = None;
    bink_frames(runtime, video, 0, &mut |movie, bgrx| {
        let (width, height) = (movie.width as usize, movie.height as usize);
        let half = |x: usize, y: usize| {
            let at = |dx: usize, dy: usize, c: usize| u32::from(bgrx[((2 * y + dy) * width + 2 * x + dx) * 4 + 2 - c]);
            std::array::from_fn(|c| ((at(0, 0, c) + at(1, 0, c) + at(0, 1, c) + at(1, 1, c) + 2) / 4) as u8)
        };
        encoder.get_or_insert_with(|| Encoder::new(width / 2, height / 2, movie.rate)).push(&half);
        true
    })?;
    encoder.map(Encoder::finish).ok_or_else(|| "has no frames".to_owned())
}

/// Natural position of each scan entry after the DC.
const SCAN: [u8; 63] = [
    1, 8, 9, 2, 3, 10, 11, 4, 5, 12, 13, 6, 7, 14, 15, 20, 21, 28, 29, 22, 23, 30, 31, 16, 17, 24, 25, 32, 33, 40, 41, 34, //
    35, 42, 43, 48, 49, 56, 57, 50, 51, 58, 59, 18, 19, 26, 27, 36, 37, 44, 45, 38, 39, 46, 47, 52, 53, 60, 61, 54, 55, 62, 63,
];
/// Sixteenths of a DCT unit per level at `QUANT` 0, in scan order.
const STEPS: [u8; 63] = [
    16, 22, 22, 16, 19, 26, 24, 16, 19, 26, 22, 22, 22, 22, 27, 26, 29, 34, 34, 29, 29, 34, 29, 27, 27, 27, 27, 29, 29, 32, 29, 27, //
    27, 29, 38, 35, 40, 46, 46, 40, 40, 58, 56, 26, 26, 27, 26, 37, 34, 37, 35, 34, 32, 35, 34, 38, 38, 56, 69, 48, 48, 69, 83,
];
/// The decoder's quantiser index and what it multiplies `STEPS` by.
const QUANT: u32 = 3;
const QUANT_SCALE: f32 = 2.0;
/// A block whose samples all stay this close to the ones last written is copied from the previous frame.
const SAME: u8 = 2;

struct BitWriter {
    bytes: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    fn put(&mut self, value: u32, count: u32) {
        for bit in 0..count {
            if self.bits % 8 == 0 {
                self.bytes.push(0);
            }
            *self.bytes.last_mut().unwrap() |= (((value >> bit) & 1) as u8) << (self.bits % 8);
            self.bits += 1;
        }
    }

    fn align32(&mut self) {
        while self.bits % 32 != 0 {
            self.put(0, 1);
        }
    }
}

enum Block {
    Skip,
    /// DC level, then the 63 AC levels in scan order.
    Intra(u32, [i32; 63]),
}

/// One 8-bit plane, its size a whole number of blocks.
struct Plane {
    across: usize,
    samples: Vec<u8>,
}

impl Plane {
    fn block(&self, index: usize) -> [u8; 64] {
        let stride = self.across * 8;
        let start = index / self.across * 8 * stride + index % self.across * 8;
        std::array::from_fn(|i| self.samples[start + i / 8 * stride + i % 8])
    }
}

const SKIP: u32 = 0;
const INTRA: u32 = 5;

fn bits_for(count: usize) -> u32 {
    (count + 511).ilog2() + 1
}

/// Rows are read when the bundle runs dry, and an empty read ends the bundle for the whole plane: a read therefore
/// always reaches the next row that has values.
fn read_ahead(per_row: &[Vec<u32>], row: usize) -> Vec<u32> {
    let next = (row..per_row.len()).find(|&r| !per_row[r].is_empty());
    next.map_or_else(Vec::new, |r| per_row[r].clone())
}

fn put_dcs(out: &mut BitWriter, values: &[u32], length_bits: u32) {
    out.put(values.len() as u32, length_bits);
    let Some((&first, rest)) = values.split_first() else { return };
    out.put(first, 11);
    let mut last = first as i32;
    for group in rest.chunks(8) {
        let deltas: Vec<i32> = group.iter().map(|&v| { let d = v as i32 - last; last = v as i32; d }).collect();
        let size = deltas.iter().map(|d| 32 - d.unsigned_abs().leading_zeros()).max().unwrap();
        out.put(size, 4);
        if size == 0 {
            continue;
        }
        for d in deltas {
            out.put(d.unsigned_abs(), size);
            if d != 0 {
                out.put((d < 0) as u32, 1);
            }
        }
    }
}

/// `levels[k]` is scan position `k + 1`. Bit planes from the top; each list entry covers a group of coefficients and is
/// opened once one of them reaches the current plane.
fn put_levels(out: &mut BitWriter, levels: &[i32; 63]) {
    let level = |k: usize| levels[k - 1];
    let reaches = |from: usize, count: usize, bits: u32| (from..from + count).any(|k| level(k).unsigned_abs() >> bits != 0);
    let planes = 32 - levels.iter().map(|l| l.unsigned_abs()).max().unwrap().leading_zeros();
    let value = |out: &mut BitWriter, k: usize, bits: u32| {
        out.put(level(k).unsigned_abs() & ((1 << bits) - 1), bits);
        out.put((level(k) < 0) as u32, 1);
    };
    out.put(planes, 4);
    let mut list: std::collections::VecDeque<(usize, u8)> = [(4, 0), (24, 0), (44, 0), (1, 3), (2, 3), (3, 3)].into();
    for bits in (0..planes).rev() {
        let mut at = 0;
        while at < list.len() {
            let (k, mode) = list[at];
            if (k, mode) == (0, 0) {
                at += 1;
                continue;
            }
            let covered = match mode { 0 => 20, 1 => 16, 2 => 4, _ => 1 };
            let open = reaches(k, covered, bits);
            out.put(open as u32, 1);
            if !open {
                at += 1;
                continue;
            }
            match mode {
                0 | 2 => {
                    if mode == 0 {
                        list[at] = (k + 4, 1);
                    } else {
                        list[at] = (0, 0);
                        at += 1;
                    }
                    for c in k..k + 4 {
                        let now = reaches(c, 1, bits);
                        out.put(!now as u32, 1);
                        if now {
                            value(out, c, bits);
                        } else {
                            list.push_front((c, 3));
                            at += 1;
                        }
                    }
                }
                1 => {
                    list[at] = (k, 2);
                    list.extend([(k + 4, 2), (k + 8, 2), (k + 12, 2)]);
                }
                _ => {
                    value(out, k, bits);
                    list[at] = (0, 0);
                    at += 1;
                }
            }
        }
    }
    out.put(QUANT, 4);
}

fn put_plane(out: &mut BitWriter, blocks: &[Block], across: usize) {
    let padded = across * 8;
    let lengths = [
        bits_for(padded >> 3),
        bits_for(padded >> 4),
        bits_for(across * 64),
        bits_for(across << 3),
        bits_for(padded >> 3),
        bits_for(padded >> 3),
        bits_for(padded >> 3),
        bits_for(padded >> 3),
        bits_for(across * 48),
    ];
    // Plain 4-bit codes for every bundle that carries a tree (the colours carry 17).
    out.put(0, 32);
    out.put(0, 32);
    out.put(0, 28);
    let dcs: Vec<Vec<u32>> = blocks
        .chunks(across)
        .map(|row| row.iter().filter_map(|b| if let Block::Intra(dc, ..) = b { Some(*dc) } else { None }).collect())
        .collect();
    let mut left = 0usize;
    let mut ended = false;
    for (row, chunk) in blocks.chunks(across).enumerate() {
        let kinds: Vec<u32> = chunk.iter().map(|b| if let Block::Skip = b { SKIP } else { INTRA }).collect();
        out.put(kinds.len() as u32, lengths[0]);
        let uniform = kinds.iter().all(|k| *k == kinds[0]);
        out.put(uniform as u32, 1);
        kinds.iter().take(if uniform { 1 } else { kinds.len() }).for_each(|k| out.put(*k, 4));
        if row == 0 {
            lengths[1..6].iter().for_each(|bits| out.put(0, *bits));
        }
        if left == 0 && !ended {
            let values = read_ahead(&dcs, row);
            ended = values.is_empty();
            left = values.len();
            put_dcs(out, &values, lengths[6]);
        }
        if row == 0 {
            lengths[7..9].iter().for_each(|bits| out.put(0, *bits));
        }
        for block in chunk {
            if let Block::Intra(_, levels) = block {
                put_levels(out, levels);
                left -= 1;
            }
        }
    }
    out.align32();
}

fn transform(samples: &[u8; 64]) -> Block {
    let basis = |position: usize, wave: usize| {
        let scale = if wave == 0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
        scale * 0.5 * ((2 * position + 1) as f32 * wave as f32 * std::f32::consts::PI / 16.0).cos()
    };
    static BASIS: std::sync::OnceLock<[[f32; 8]; 8]> = std::sync::OnceLock::new();
    let basis = BASIS.get_or_init(|| std::array::from_fn(|wave| std::array::from_fn(|position| basis(position, wave))));
    let mut rows = [0f32; 64];
    for y in 0..8 {
        for u in 0..8 {
            rows[y * 8 + u] = (0..8).map(|x| basis[u][x] * samples[y * 8 + x] as f32).sum();
        }
    }
    let coefficient = |at: usize| (0..8).map(|y| basis[at / 8][y] * rows[y * 8 + at % 8]).sum::<f32>();
    let level = |at: usize, step: f32| (coefficient(at) / (step * QUANT_SCALE)).round() as i32;
    Block::Intra(level(0, 1.0) as u32, std::array::from_fn(|k| level(SCAN[k] as usize, STEPS[k] as f32 / 16.0)))
}

/// BT.601 video range, 4:2:0, edges repeated out to whole blocks. Planes are Y, U, V.
fn planes(width: usize, height: usize, rgb: &(dyn Fn(usize, usize) -> [u8; 3] + Sync)) -> [Plane; 3] {
    let plane = |shift: usize, sample: &(dyn Fn(usize, usize) -> f32 + Sync)| {
        let (across, down) = (width.div_ceil(8 << shift), height.div_ceil(8 << shift));
        let samples = (0..across * down * 64).into_par_iter().map(|i| sample(i % (across * 8), i / (across * 8)).round() as u8).collect();
        Plane { across, samples }
    };
    let pixel = |x: usize, y: usize| rgb(x.min(width - 1), y.min(height - 1)).map(f32::from);
    let chroma = |x: usize, y: usize, weights: [f32; 3]| {
        let sum: f32 = [(0, 0), (1, 0), (0, 1), (1, 1)]
            .iter()
            .map(|(dx, dy)| pixel(2 * x + dx, 2 * y + dy).iter().zip(weights).map(|(c, w)| c * w).sum::<f32>())
            .sum();
        128.0 + sum / 4.0
    };
    [
        plane(0, &|x, y| { let [r, g, b] = pixel(x, y); 16.0 + 0.2568 * r + 0.5041 * g + 0.0979 * b }),
        plane(1, &|x, y| chroma(x, y, [-0.1482, -0.2910, 0.4392])),
        plane(1, &|x, y| chroma(x, y, [0.4392, -0.3678, -0.0714])),
    ]
}

struct Encoder {
    size: (usize, usize),
    rate: (u32, u32),
    /// Per plane, the samples each block had when it was last written.
    written: Option<[Plane; 3]>,
    frames: Vec<Vec<u8>>,
}

impl Encoder {
    fn new(width: usize, height: usize, rate: (u32, u32)) -> Self {
        Self { size: (width, height), rate, written: None, frames: Vec::new() }
    }

    fn push(&mut self, rgb: &(dyn Fn(usize, usize) -> [u8; 3] + Sync)) {
        let planes = planes(self.size.0, self.size.1, rgb);
        let first = self.written.is_none();
        let written = self.written.get_or_insert_with(|| {
            planes.each_ref().map(|plane| Plane { across: plane.across, samples: vec![0; plane.samples.len()] })
        });
        let mut out = BitWriter { bytes: Vec::new(), bits: 0 };
        out.put(0, 32);
        for index in [0, 2, 1] {
            let (plane, old) = (&planes[index], &mut written[index]);
            let blocks: Vec<Block> = (0..plane.samples.len() / 64)
                .into_par_iter()
                .map(|at| {
                    let samples = plane.block(at);
                    let same = !first && samples.iter().zip(old.block(at)).all(|(new, old)| new.abs_diff(old) <= SAME);
                    if same { Block::Skip } else { transform(&samples) }
                })
                .collect();
            let stride = plane.across * 8;
            for (at, _) in blocks.iter().enumerate().filter(|(_, block)| matches!(block, Block::Intra(..))) {
                let start = at / plane.across * 8 * stride + at % plane.across * 8;
                for row in (0..8).map(|y| start + y * stride) {
                    old.samples[row..row + 8].copy_from_slice(&plane.samples[row..row + 8]);
                }
            }
            put_plane(&mut out, &blocks, plane.across);
            if index == 0 {
                let chroma = (out.bytes.len() as u32).to_le_bytes();
                out.bytes[..4].copy_from_slice(&chroma);
            }
        }
        self.frames.push(out.bytes);
    }

    fn finish(self) -> Vec<u8> {
        let table = 44 + 4 * (self.frames.len() + 1);
        let size = table + self.frames.iter().map(Vec::len).sum::<usize>();
        let largest = self.frames.iter().map(Vec::len).max().unwrap_or(0);
        let mut out = b"BIKi".to_vec();
        let count = self.frames.len() as u32;
        let (width, height) = (self.size.0 as u32, self.size.1 as u32);
        for word in [size as u32 - 8, count, largest as u32, count, width, height, self.rate.0, self.rate.1, 0, 0] {
            out.extend(word.to_le_bytes());
        }
        let mut at = table as u32;
        for (index, frame) in self.frames.iter().enumerate() {
            // The low bit marks a frame that needs no earlier one.
            out.extend((at | (index == 0) as u32).to_le_bytes());
            at += frame.len() as u32;
        }
        out.extend(at.to_le_bytes());
        self.frames.iter().for_each(|frame| out.extend(frame));
        out
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Needs both games: the only decoder of what this writes is Fallout 4's own library.
    #[test]
    fn fallout_4_decodes_what_the_encoder_writes() {
        let runtime = std::env::var("FO4_DIR").ok().or_else(|| mk_core::path_detector::detect_game_path("fo4"));
        let Some(runtime) = runtime.map(|dir| Path::new(&dir).join("bink2w64.dll")).filter(|dll| dll.is_file()) else {
            eprintln!("skipped: no Fallout 4 install");
            return;
        };
        let picture = |frame: usize| {
            move |x: usize, y: usize| {
                let ball = (x as i32 - 40 - 8 * frame as i32).pow(2) + (y as i32 - 40).pow(2) < 400;
                if ball { [230, 120, 40] } else { [(x * 2) as u8, (y * 3) as u8, 60] }
            }
        };
        let (width, height) = (120, 72);
        let mut encoder = Encoder::new(width, height, (30000, 1001));
        (0..4).for_each(|frame| encoder.push(&picture(frame)));
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("test.bk2");
        fs::write(&video, encoder.finish()).unwrap();

        let mut frames = 0;
        bink_frames(&runtime, &video, 0, &mut |movie, bgrx| {
            assert_eq!((movie.width, movie.height, movie.rate), (width as u32, height as u32, (30000, 1001)));
            let error: u64 = bgrx
                .chunks_exact(4)
                .enumerate()
                .map(|(i, p)| picture(frames)(i % width, i / width).iter().zip([p[2], p[1], p[0]]).map(|(a, b)| u64::from(a.abs_diff(b))).sum::<u64>())
                .sum();
            let mean = error as f64 / (width * height * 3) as f64;
            assert!(mean < 6.0, "frame {frames}: mean error {mean:.1}");
            frames += 1;
            true
        })
        .unwrap();
        assert_eq!(frames, 4);
    }
}
