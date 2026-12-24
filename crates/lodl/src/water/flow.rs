//! The flow plane. WWE solves each river by potential flow (`WaterFlowGrid`); this port takes
//! the SOURCE game's own flowmaps instead (`WaterInput::source_flow`), scaled exactly as WWE scales its solve.

use std::f64::consts::TAU;

use super::classify::Classified;
use super::WaterInput;
use crate::format::FLOW_SOLVED_CONFIDENCE;

/// The `flow source` byte of a body whose mean direction and per-texel words come from the source game's flowmaps.
pub const FLOW_SOURCE_FLOWMAP: u8 = 5;

pub(super) struct FlowField {
    /// (level-0 sample index, word) of every texel that writes its own word, sorted by sample.
    words: Vec<(i64, u16)>,
    pub bodies: usize,
    pub texels: i64,
    pub dead: i64,
    pub lifted: i64,
    pub saturated: i64,
    /// Bodies with flowmap texels whose mean vector is zero: they keep WWE's rules.
    pub cancelled: usize,
}

fn dir_code(x: f64, y: f64) -> u16 {
    let mut a = y.atan2(x);
    if a < 0.0 {
        a += TAU;
    }
    ((a / TAU * 256.0 + 0.5) as i32 & 0xFF) as u16
}

/// `lodtFlowSpeedReference`: the upper median of the moving speeds.
fn speed_reference(mut sp: Vec<f64>) -> f64 {
    sp.retain(|&s| s > 0.0);
    if sp.is_empty() {
        return 0.0;
    }
    let k = sp.len() / 2;
    *sp.select_nth_unstable_by(k, f64::total_cmp).1
}

/// Reads the source flow over every flow-plane sample of every body, overrides the mean flow of the bodies that
/// carry it (direction = the mean source vector, magnitude = NAM0, else the mean source speed) and builds their
/// per-texel words.
pub(super) fn source_field(input: &WaterInput<'_>, c: &mut Classified, flow_s: i32) -> FlowField {
    let mut field = FlowField { words: Vec::new(), bodies: 0, texels: 0, dead: 0, lifted: 0, saturated: 0, cancelled: 0 };
    let Some(sf) = input.source_flow else { return field };
    let gw = i64::from(input.cells_x) * i64::from(input.spc);
    let gh = i64::from(input.cells_y) * i64::from(input.spc);
    let step = i64::from(input.spc / flow_s);
    let n = c.bodies.len();
    let mut texels: Vec<(i64, u16, f32, f32)> = Vec::new();
    let mut sum = vec![(0.0f64, 0.0f64, 0.0f64, 0usize); n];
    let mut speeds: Vec<Vec<f64>> = vec![Vec::new(); n];
    for gy in (0..gh).step_by(step as usize) {
        for gx in (0..gw).step_by(step as usize) {
            let at = gy * gw + gx;
            let b = c.grid[at as usize];
            if b == 0 {
                continue;
            }
            let Some((vx, vy)) = sf(gx, gy) else { continue };
            if !vx.is_finite() || !vy.is_finite() {
                continue;
            }
            let s = (f64::from(vx) * f64::from(vx) + f64::from(vy) * f64::from(vy)).sqrt();
            let a = &mut sum[b as usize - 1];
            a.0 += f64::from(vx);
            a.1 += f64::from(vy);
            a.2 += s;
            a.3 += 1;
            speeds[b as usize - 1].push(s);
            texels.push((at, b, vx, vy));
        }
    }
    let mut median = vec![0.0f64; n];
    for (i, w) in c.bodies.iter_mut().enumerate() {
        let (sx, sy, ss, cnt) = sum[i];
        if cnt == 0 {
            continue;
        }
        let (mx, my) = (sx / cnt as f64, sy / cnt as f64);
        let m = (mx * mx + my * my).sqrt();
        if m == 0.0 {
            field.cancelled += 1;
            continue;
        }
        let nam0 = (w.nam0_x * w.nam0_x + w.nam0_y * w.nam0_y).sqrt();
        let speed = if w.has_nam0 && nam0 > 0.0 { nam0 } else { ss / cnt as f64 };
        w.flow_x = mx / m * speed;
        w.flow_y = my / m * speed;
        w.flow_source = FLOW_SOURCE_FLOWMAP;
        median[i] = speed_reference(std::mem::take(&mut speeds[i]));
        field.bodies += 1;
    }
    for (at, b, vx, vy) in texels {
        let med = median[b as usize - 1];
        if med <= 0.0 {
            continue;
        }
        let (vx, vy) = (f64::from(vx), f64::from(vy));
        let s = (vx * vx + vy * vy).sqrt();
        let raw = (8.0 * s / med + 0.5).floor().clamp(0.0, 15.0) as u16;
        // water that moves never reads 0 (WWE's waterSpeedFloor)
        let spd = if s > 0.0 { raw.max(1) } else { 0 };
        field.lifted += i64::from(spd != raw);
        field.dead += i64::from(spd == 0);
        field.saturated += i64::from(spd == 15);
        field.texels += 1;
        field.words.push((at, dir_code(vx, vy) | spd << 8 | FLOW_SOLVED_CONFIDENCE << 12));
    }
    field
}

impl FlowField {
    pub fn note(&self) -> String {
        format!(
            "flow field: source flowmaps on {} body(ies), {} texel word(s) (speed 0 on {}, {} moving texel(s) lifted to \
             1, speed 15 on {}; linear nibble, flow encoding 0); {} body(ies) whose flowmap mean is zero keep the \
             constant word; no potential solve (every other body carries its constant word)",
            self.bodies, self.texels, self.dead, self.lifted, self.saturated, self.cancelled
        )
    }

    /// The word of level-0 sample `at` in body `b` (0 = dry).
    pub fn word(&self, c: &Classified, at: i64, b: u16) -> u16 {
        if b == 0 {
            return 0;
        }
        if let Ok(k) = self.words.binary_search_by_key(&at, |w| w.0) {
            return self.words[k].1;
        }
        let w = &c.bodies[b as usize - 1];
        if (w.flow_x * w.flow_x + w.flow_y * w.flow_y).sqrt() > 0.0 {
            // a constant field equals its mean: speed 8, confidence 0 (cross-fade to `meanFlow`)
            dir_code(w.flow_x, w.flow_y) | 8 << 8
        } else {
            0
        }
    }
}
