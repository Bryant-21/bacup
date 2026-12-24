//! Speech gestures for the 17 LIP modifier channels: slow head and eye drift, a nod with brow raise on
//! stressed vowels, and blinks. Seeded from the audio, so one line always gets the same motion.

use audio_native::lip::MODIFIER_CHANNELS;

use crate::coart::Timed;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn draw(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 40) as f32 / 16_777_216.0
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + ((hi - lo) * self.draw())
    }

    fn centred(&mut self, centre: f32, half_width: f32) -> f32 {
        self.range(centre - half_width, centre + half_width)
    }
}

type Keys = [(f32, f32); 3];

fn bump(start: f32, peak: f32, value: f32, end: f32) -> Keys {
    [(start, 0.0), (peak, value), (end, 0.0)]
}

fn smoothstep(va: f32, vb: f32, u: f32) -> f32 {
    va + ((((vb - va) * u) * u) * (3.0 - (2.0 * u)))
}

fn bump_value(keys: &Keys, t: f32) -> f32 {
    let [k0, k1, k2] = *keys;
    if t <= k0.0 || t >= k2.0 {
        return 0.0;
    }
    let ((ta, va), (tb, vb)) = if t < k1.0 { (k0, k1) } else { (k1, k2) };
    let u = ((t - ta) / (tb - ta).max(1e-6)).clamp(0.0, 1.0);
    smoothstep(va, vb, u)
}

fn curve_value(bumps: &[Keys], t: f32) -> f32 {
    bumps.iter().fold(-0.0, |sum, keys| sum + bump_value(keys, t))
}

fn sort_by_peak(bumps: &mut [Keys]) {
    bumps.sort_by(|a, b| a[1].0.total_cmp(&b[1].0));
}

struct Hold {
    points: Vec<(f32, f32)>,
    ramps: Vec<f32>,
}

impl Hold {
    fn new(rng: &mut Rng, amplitude: f32, hold: (f32, f32), ramp: (f32, f32), end: f32) -> Self {
        let mut points = vec![(0.0, 0.0)];
        let mut ramps = Vec::new();
        let mut t = 0.0f32;
        while t < (end + 1.0) {
            t += rng.range(hold.0, hold.1);
            points.push((t, rng.range(-amplitude, amplitude)));
            ramps.push(rng.range(ramp.0, ramp.1));
        }
        Self { points, ramps }
    }

    fn value(&self, t: f32) -> f32 {
        for (pair, &ramp) in self.points.windows(2).zip(&self.ramps) {
            let (from, to) = (pair[0], pair[1]);
            if t < to.0 {
                let ramp_start = to.0 - ramp;
                if t <= ramp_start {
                    return from.1;
                }
                return smoothstep(from.1, to.1, (t - ramp_start) / ramp);
            }
        }
        self.points[self.points.len() - 1].1
    }
}

const BLINK_ONSET: (f32, f32) = (-0.125, 0.015);
const BLINK_RELEASE: (f32, f32) = (0.083, 0.015);
const BLINK_LEAD: f32 = BLINK_ONSET.0 - BLINK_ONSET.1;
const BLINK_LAG: f32 = BLINK_RELEASE.0 + BLINK_RELEASE.1;
const BLINK_MIN_GAP: f32 = 0.5;
const BLINK_MAX_GAP: f32 = 6.0;

fn blinks(rng: &mut Rng, mut candidates: Vec<f32>, end: f32) -> Vec<Keys> {
    candidates.sort_by(f32::total_cmp);
    if (end - 0.75) > candidates.last().copied().unwrap_or(0.0) {
        candidates.push(rng.range((end - 0.75) + BLINK_LAG, (end - 0.25) - BLINK_LAG));
    }
    loop {
        let mut inserted = false;
        let mut prev = 0.0f32;
        let mut i = 0;
        while i < candidates.len() {
            if candidates[i] - prev > BLINK_MAX_GAP {
                let at = rng.range((prev + BLINK_LEAD) + 1.2, (candidates[i] - BLINK_LAG) - 1.2);
                candidates.insert(i, at);
                inserted = true;
            }
            prev = candidates[i];
            i += 1;
        }
        if !inserted {
            break;
        }
    }
    let mut kept: Vec<f32> = Vec::new();
    for b in candidates {
        if kept.last().is_none_or(|&last| (last + BLINK_LAG) <= ((b + BLINK_LEAD) - BLINK_MIN_GAP)) {
            kept.push(b);
        }
    }
    kept.into_iter()
        .map(|k| {
            let onset = rng.centred(BLINK_ONSET.0, BLINK_ONSET.1);
            let release = rng.centred(BLINK_RELEASE.0, BLINK_RELEASE.1);
            bump(k + onset, k, 1.0, k + release)
        })
        .collect()
}

fn energy(loudness: &[f32], start: f32, end: f32) -> f32 {
    let a = (start * 100.0) as usize;
    let b = ((end * 100.0) as usize).min(loudness.len());
    if a < b { loudness[a..b].iter().fold(0.0, |m, &v| m.max(v)) } else { 0.0 }
}

/// `(time, strength)` of the vowels more than 3/4 as loud as the loudest of the line.
fn stress_points(timeline: &[Timed], loudness: &[f32]) -> Vec<(f32, f32)> {
    let vowels: Vec<(f32, f32)> = timeline
        .iter()
        .filter(|t| t.phoneme.is_vowel() && (t.end - t.start) > 0.06)
        .map(|t| (t.start, energy(loudness, t.start, t.end)))
        .collect();
    let loudest = vowels.iter().fold(1e-9f32, |m, &(_, e)| m.max(e));
    vowels.into_iter().map(|(t, e)| (t, e / loudest)).filter(|&(_, strength)| strength > 0.75).collect()
}

pub struct Gestures {
    brow: Vec<Keys>,
    emphasis_pitch: Vec<Keys>,
    emphasis_roll: Vec<Keys>,
    emphasis_yaw: Vec<Keys>,
    blink: Vec<Keys>,
    head_pitch: Hold,
    head_roll: Hold,
    head_yaw: Hold,
    eye_pitch: Hold,
    eye_yaw: Hold,
}

impl Gestures {
    /// `loudness` holds one value per 10 ms frame.
    pub fn new(timeline: &[Timed], loudness: &[f32], seed: u64) -> Self {
        let mut rng = Rng::new(seed);
        let end = timeline.last().map_or(0.0, |t| t.end);
        let (mut brow, mut emphasis_pitch, mut emphasis_roll, mut emphasis_yaw) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut blink_candidates = Vec::new();
        let mut last = f32::MIN;
        for (t, strength) in stress_points(timeline, loudness) {
            if (t - last) < 0.6 || rng.draw() > 0.6 {
                continue;
            }
            last = t;
            let rise = rng.range(0.12, 0.25);
            let fall = rng.range(0.35, 0.7);
            if rng.draw() < 0.85 {
                brow.push(bump(t - rise, t, strength * rng.range(0.3, 0.7), t + fall));
            }
            let nod = strength * rng.range(1.0, 3.0);
            emphasis_pitch.push(bump(t - rise, t, nod, t + fall));
            emphasis_roll.push(bump(t - rise, t, rng.range(-1.0, 1.0), t + fall));
            emphasis_yaw.push(bump(t - rise, t, rng.range(-1.5, 1.5), t + fall));
            if rng.draw() < 0.1 {
                blink_candidates.push(t);
            }
        }
        for curve in [&mut brow, &mut emphasis_pitch, &mut emphasis_roll, &mut emphasis_yaw] {
            sort_by_peak(curve);
        }
        let blink = blinks(&mut rng, blink_candidates, end);
        let head_pitch = Hold::new(&mut rng, 2.0, (1.1, 2.25), (0.4, 0.9), end);
        let head_roll = Hold::new(&mut rng, 1.0, (1.1, 2.25), (0.4, 0.9), end);
        let head_yaw = Hold::new(&mut rng, 2.5, (1.5, 3.0), (0.4, 0.9), end);
        let eye_pitch = Hold::new(&mut rng, 2.0, (0.75, 3.0), (0.04, 0.12), end);
        let eye_yaw = Hold::new(&mut rng, 4.0, (0.9, 6.0), (0.04, 0.12), end);
        Self { brow, emphasis_pitch, emphasis_roll, emphasis_yaw, blink, head_pitch, head_roll, head_yaw, eye_pitch, eye_yaw }
    }

    /// The modifier channels at `t`; angles are degrees scaled by `exaggeration` into radians.
    pub fn channels(&self, t: f32, exaggeration: f32) -> [f32; MODIFIER_CHANNELS] {
        let rad = (std::f32::consts::PI / 180.0) * exaggeration;
        let pitch = self.head_pitch.value(t) + curve_value(&self.emphasis_pitch, t);
        let roll = self.head_roll.value(t) + curve_value(&self.emphasis_roll, t);
        let yaw = self.head_yaw.value(t) + curve_value(&self.emphasis_yaw, t);
        let brow = curve_value(&self.brow, t).clamp(0.0, 1.0);
        let blink = curve_value(&self.blink, t).clamp(0.0, 1.0);

        let mut out = [0.0f32; MODIFIER_CHANNELS];
        out[0] = blink;
        out[1] = blink;
        out[6] = brow;
        out[7] = brow;
        // The eyes are expressed against the head, so they hold their own gaze while it turns.
        let eye_yaw = self.eye_yaw.value(t) - yaw;
        if eye_yaw > 0.0 {
            out[10] = eye_yaw * rad;
        } else if eye_yaw < 0.0 {
            out[9] = (-eye_yaw) * rad;
        }
        let eye_pitch = self.eye_pitch.value(t) - pitch;
        if eye_pitch > 0.0 {
            out[8] = eye_pitch * rad;
        } else if eye_pitch < 0.0 {
            out[11] = (-eye_pitch) * rad;
        }
        out[14] = pitch * rad;
        out[15] = roll * rad;
        out[16] = yaw * rad;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_keeps_its_target_until_the_ramp_into_the_next() {
        let hold = Hold { points: vec![(0.0, 0.0), (2.0, 4.0), (3.0, -1.0)], ramps: vec![0.5, 0.2] };
        assert_eq!(hold.value(-1.0), 0.0);
        assert_eq!(hold.value(1.5), 0.0);
        assert_eq!(hold.value(1.75), 2.0);
        assert_eq!(hold.value(2.5), 4.0);
        assert_eq!(hold.value(9.0), -1.0);
    }

    #[test]
    fn blinks_fill_long_gaps_and_keep_their_distance() {
        let mut rng = Rng::new(7);
        let kept = blinks(&mut rng, vec![0.3, 0.35, 14.0], 20.0);
        let peaks: Vec<f32> = kept.iter().map(|k| k[1].0).collect();
        assert!(peaks.windows(2).all(|w| w[1] - w[0] <= BLINK_MAX_GAP && (w[0] + BLINK_LAG) <= (w[1] + BLINK_LEAD) - BLINK_MIN_GAP), "{peaks:?}");
        assert!(*peaks.last().unwrap() >= (20.0 - 0.75) + BLINK_LAG);
    }

    #[test]
    fn empty_curve_is_negative_zero() {
        assert_eq!(curve_value(&[], 1.0).to_bits(), (-0.0f32).to_bits());
    }
}
