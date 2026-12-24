//! Ground-fog placement (`fog`): 512 u texels on the `skyvis` origin, from the LAND, the water and the `skyvis` result.

use crate::skyvis::{METRE, encode_ground, unorm8};
use rayon::prelude::*;

pub const TEXEL: f32 = 512.0;
const NEAR_WATER: f32 = 150.0 * METRE;
const VALLEY_RADIUS: f32 = 500.0 * METRE;
const VALLEY_DEPTH: f32 = 40.0 * METRE;
/// tan 10°: wet ground spreads from water only on gentler slopes.
const FLAT: f32 = 0.176_327;
const COVER_TOP: f32 = 3.0 * METRE;

/// Per fog texel, row-major from the south-west.
pub struct Inputs {
    pub width: usize,
    pub height: usize,
    /// Lowest LAND height in the texel.
    pub ground: Vec<f32>,
    /// LAND height at the texel centre, for the slope.
    pub centre: Vec<f32>,
    /// Wet-class share of the texture weight.
    pub wet: Vec<f32>,
    /// Highest water surface in the texel, `-inf` for none.
    pub water: Vec<f32>,
    /// `skyvis` at mip 1: open fraction and object top (u above ground).
    pub open: Vec<f32>,
    pub top: Vec<f32>,
}

fn smoothstep(edge: f32, x: f32) -> f32 {
    let t = (x / edge).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The place map (RGBA8) and the surface (u16, `skyvis` encoding).
pub fn place(i: &Inputs) -> (Vec<[u8; 4]>, Vec<u16>) {
    let (w, h) = (i.width, i.height);
    let is_water: Vec<bool> = i.water.iter().zip(&i.ground).map(|(&s, &g)| s > g).collect();
    // Offsets within 150 m, nearest first: the first water texel met gives the distance.
    let reach = (NEAR_WATER / TEXEL).ceil() as i32;
    let mut offsets: Vec<(f32, i32, i32)> = (-reach..=reach)
        .flat_map(|dy| (-reach..=reach).map(move |dx| (((dx * dx + dy * dy) as f32).sqrt() * TEXEL, dx, dy)))
        .filter(|o| o.0 <= NEAR_WATER)
        .collect();
    offsets.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.2, a.1).cmp(&(b.2, b.1))));
    let prefix: Vec<f64> = (0..h)
        .flat_map(|y| {
            let row = &i.ground[y * w..(y + 1) * w];
            std::iter::once(0.0).chain(row.iter().scan(0.0f64, |sum, &g| {
                *sum += f64::from(g);
                Some(*sum)
            }))
        })
        .collect();
    let radius = VALLEY_RADIUS / TEXEL;
    let r = radius.floor() as i32;
    let spans: Vec<i32> = (-r..=r).map(|dy| (radius * radius - (dy * dy) as f32).sqrt().floor() as i32).collect();
    let texels: Vec<([u8; 4], u16)> = (0..w * h)
        .into_par_iter()
        .map(|k| {
            let (x, y) = ((k % w) as i32, (k / w) as i32);
            let distance = offsets
                .iter()
                .find(|&&(_, dx, dy)| {
                    let (nx, ny) = (x + dx, y + dy);
                    nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h && is_water[ny as usize * w + nx as usize]
                })
                .map_or(f32::INFINITY, |o| o.0);
            let near = 1.0 - smoothstep(NEAR_WATER, distance);
            let (mut sum, mut count) = (0.0f64, 0usize);
            for (j, &span) in spans.iter().enumerate() {
                let ny = y + j as i32 - r;
                if ny < 0 || ny as usize >= h {
                    continue;
                }
                let (x0, x1) = ((x - span).max(0) as usize, ((x + span) as usize).min(w - 1));
                let row = ny as usize * (w + 1);
                sum += prefix[row + x1 + 1] - prefix[row + x0];
                count += x1 + 1 - x0;
            }
            let g = i.ground[k];
            let valley = ((sum / count as f64) as f32 - g) / VALLEY_DEPTH;
            let at = |nx: i32, ny: i32| i.centre[ny.clamp(0, h as i32 - 1) as usize * w + nx.clamp(0, w as i32 - 1) as usize];
            let (gx, gy) = ((at(x + 1, y) - at(x - 1, y)) / (2.0 * TEXEL), (at(x, y + 1) - at(x, y - 1)) / (2.0 * TEXEL));
            let flat = gx * gx + gy * gy < FLAT * FLAT;
            let wet = if flat { i.wet[k].max(near * 0.5) } else { i.wet[k] };
            let cover = if i.top[k] > COVER_TOP { 1.0 - i.open[k] } else { 0.0 };
            let surface = if is_water[k] { i.water[k] } else { g };
            ([unorm8(near), unorm8(valley), unorm8(wet), unorm8(cover)], encode_ground(surface))
        })
        .collect();
    texels.into_iter().unzip()
}

pub struct Fog {
    pub width: u32,
    pub height: u32,
    pub origin: [f32; 2],
    pub z_min: f32,
    pub z_range: f32,
    pub place: Vec<[u8; 4]>,
    pub surface: Vec<u16>,
    /// EditorIDs of the wet-class LTEX used, sorted.
    pub wet_names: Vec<String>,
}

impl Fog {
    pub fn payload(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + self.place.len() * 6);
        out.extend(self.width.to_le_bytes());
        out.extend(self.height.to_le_bytes());
        for v in [self.origin[0], self.origin[1], TEXEL, self.z_min, self.z_range] {
            out.extend(v.to_le_bytes());
        }
        out.extend(0u32.to_le_bytes());
        out.extend(self.place.iter().flatten());
        out.extend(self.surface.iter().flat_map(|s| s.to_le_bytes()));
        out.extend((self.wet_names.len() as u16).to_le_bytes());
        for name in &self.wet_names {
            out.extend((name.len() as u16).to_le_bytes());
            out.extend(name.as_bytes());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 40 x 40 texels of flat ground at 0 with a pit in the west and a lake in the east column 35+.
    fn inputs() -> Inputs {
        let (w, h) = (40, 40);
        let mut ground = vec![0.0f32; w * h];
        ground[20 * w + 5] = -60.0 * METRE;
        let water = (0..w * h).map(|k| if k % w >= 35 { 2.0 * METRE } else { f32::NEG_INFINITY }).collect();
        let (mut open, mut top) = (vec![1.0f32; w * h], vec![0.0f32; w * h]);
        open[10 * w + 10] = 0.2;
        top[10 * w + 10] = 6.0 * METRE;
        open[10 * w + 11] = 0.2;
        top[10 * w + 11] = 1.0 * METRE;
        Inputs { width: w, height: h, centre: ground.clone(), ground, wet: vec![0.1; w * h], water, open, top }
    }

    #[test]
    fn channels_follow_water_valleys_and_cover() {
        let i = inputs();
        let (map, surface) = place(&i);
        let w = i.width;
        let lake = map[20 * w + 37];
        assert_eq!(lake[0], 255, "over water");
        assert_eq!(surface[20 * w + 37], encode_ground(2.0 * METRE), "the fog lies on the water");
        let bank = map[20 * w + 34][0];
        let far = map[20 * w + 10][0];
        assert!(bank > 240 && far == 0, "near water falls off over 150 m: {bank} {far}");
        assert_eq!(map[20 * w + 34][2], unorm8(f32::from(bank) / 255.0 * 0.5), "flat ground near water reads half wet");
        assert_eq!(map[20 * w + 10][2], unorm8(0.1));
        assert_eq!(map[20 * w + 5][1], 255, "a 60 m pit is a full valley");
        assert_eq!(map[20 * w + 15][1], 0);
        assert_eq!(map[10 * w + 10][3], unorm8(0.8), "a roof above 3 m is dry cover");
        assert_eq!(map[10 * w + 11][3], 0, "a 1 m object is not");
        assert_eq!(place(&i).0, map, "deterministic");
    }
}
