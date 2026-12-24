//! The shore distance: how far each wet texel is from land and each dry texel from water, on the full level-0 grid.

use rayon::prelude::*;

/// `distances` counts in this many parts of a texel.
pub(super) const PER_TEXEL: f64 = 16.0;
/// No shore in the column yet, and the longest distance stored.
const FAR: u16 = 60000;

/// The exact Euclidean distance to the nearest texel of the other side, in two passes (Felzenszwalb and Huttenlocher
/// 2012). Another body's water is still water, so a seam between two bodies is no shore.
pub(super) fn distances(grid: &[u16], gw: usize) -> Vec<u16> {
    let wet = |at: usize| grid[at] != 0;
    let mut shore = vec![FAR; grid.len()];
    // whole texels along the column first, a row at a time to stay in cache
    for at in gw..grid.len() {
        shore[at] = if wet(at) == wet(at - gw) { (shore[at - gw] + 1).min(FAR) } else { 1 };
    }
    for at in (0..grid.len().saturating_sub(gw)).rev() {
        shore[at] = if wet(at) == wet(at + gw) { shore[at].min(shore[at + gw] + 1) } else { 1 };
    }
    shore.par_chunks_mut(gw).zip(grid.par_chunks(gw)).for_each_init(Vec::new, |hull, (row, grid)| {
        for side in [true, false] {
            across(row, grid, side, hull);
        }
    });
    shore
}

/// One row's lower envelope of the parabolas (x - q)^2 + column^2, written to the texels of one side only: the other
/// side's are zero there, so both sides share the row.
fn across(row: &mut [u16], grid: &[u16], side: bool, hull: &mut Vec<(f64, f64, f64)>) {
    hull.clear();
    for (x, (&column, &body)) in row.iter().zip(grid).enumerate() {
        let height = match ((body != 0) == side, column) {
            (false, _) => 0.0,
            (true, FAR) => continue,
            (true, column) => f64::from(column).powi(2),
        };
        let q = x as f64;
        let mut from = f64::NEG_INFINITY;
        while let Some(&(r, other, start)) = hull.last() {
            from = ((height + q * q) - (other + r * r)) / (2.0 * (q - r));
            if from > start {
                break;
            }
            hull.pop();
            from = f64::NEG_INFINITY;
        }
        hull.push((q, height, from));
    }
    if hull.is_empty() {
        return;
    }
    let mut k = 0;
    for (x, (out, &body)) in row.iter_mut().zip(grid).enumerate() {
        let x = x as f64;
        while hull.get(k + 1).is_some_and(|next| next.2 < x) {
            k += 1;
        }
        if (body != 0) == side {
            let (q, height, _) = hull[k];
            *out = (((x - q).powi(2) + height).sqrt() * PER_TEXEL + 0.5).min(f64::from(FAR)) as u16;
        }
    }
}

/// The edges between two different bodies, which are not shore.
pub(super) fn body_seams(grid: &[u16], gw: usize) -> i64 {
    let seam = |a: u16, b: u16| i64::from(a != 0 && b != 0 && a != b);
    let along: i64 = grid.chunks(gw).flat_map(|row| row.windows(2)).map(|w| seam(w[0], w[1])).sum();
    along + grid.iter().zip(grid.iter().skip(gw)).map(|(&a, &b)| seam(a, b)).sum::<i64>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_match_a_search_of_every_texel_of_the_other_side() {
        let (gw, gh) = (23usize, 17usize);
        let mut seed = 7u32;
        for one_in in [2, 9, 60, u32::MAX] {
            let grid: Vec<u16> = (0..gw * gh)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    if (seed >> 8) % one_in == 0 { 0 } else { 1 + (seed >> 28) as u16 % 2 }
                })
                .collect();
            let got = distances(&grid, gw);
            for at in 0..grid.len() {
                let nearest = (0..grid.len())
                    .filter(|&o| (grid[o] != 0) != (grid[at] != 0))
                    .map(|o| ((o % gw).abs_diff(at % gw).pow(2) + (o / gw).abs_diff(at / gw).pow(2)) as f64)
                    .fold(f64::INFINITY, f64::min);
                let want = (nearest.sqrt() * PER_TEXEL + 0.5).min(f64::from(FAR)) as u16;
                assert_eq!(got[at], want, "texel {at}, one dry in {one_in}");
            }
        }
    }
}
