//! Phoneme timeline -> the 43 LIP phoneme curves. Each phoneme occurrence is a smoothstep bump that
//! peaks just before the sound starts; a short phoneme next to a dominant one is suppressed, and its
//! neighbours stretch over the time it gives up.

use crate::phoneme::{COUNT, Phoneme};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timed {
    pub phoneme: Phoneme,
    pub start: f32,
    pub end: f32,
}

type Keys = [(f32, f32); 3];

#[derive(Clone, Copy, Debug)]
struct Bump {
    phoneme: Phoneme,
    keys: Keys,
}

#[derive(Clone, Debug)]
pub struct Curves {
    bumps: Vec<Bump>,
    pub start: f32,
    pub end: f32,
}

const LEAD_IN: f32 = 0.25;
const LEAD_OUT: f32 = 0.3;
const SHORT_SILENCE: f32 = 0.27;
const MIN_SPLIT: f32 = 0.05;

fn halves(phoneme: Phoneme) -> Option<(Phoneme, Phoneme)> {
    use Phoneme::*;
    match phoneme {
        EY => Some((EH, IY)),
        AW => Some((AE, UH)),
        AY => Some((AE, IY)),
        OY => Some((AO, IY)),
        OW => Some((AO, UW)),
        _ => None,
    }
}

/// `(phoneme, anchor)` per bump, and the curve end.
fn bump_list(timeline: &[Timed]) -> (Vec<(Phoneme, f32)>, f32) {
    use Phoneme::*;
    let mut list: Vec<(Phoneme, f32)> = Vec::new();
    let mut curve_end = 0.0f32;
    for timed in timeline {
        let (p, s, e) = (timed.phoneme, timed.start, timed.end);
        let split = halves(p).filter(|_| (e - s) >= MIN_SPLIT);
        let first = match split {
            Some((h1, h2)) => {
                list.push((h1, s - h1.anticipation()));
                list.push((h2, (s + ((e - s) * 0.5)) - h2.anticipation()));
                curve_end = e - h2.anticipation();
                h1
            }
            None => {
                list.push((p, s - p.anticipation()));
                curve_end = e - p.anticipation();
                p
            }
        };
        let k = usize::from(split.is_some());
        let n = list.len();
        if n <= 1 + k {
            continue;
        }
        let (prev, this) = (n - 2 - k, n - 1 - k);
        if matches!(list[prev].0, T | D) && n > 2 + k && list[n - 3 - k].0.is_vowel() && list[this].0.is_vowel() {
            list[prev].0 = FLAP;
        }
        if list[prev].0 == HH {
            list[prev].0 = first;
            list.pop();
        } else if list[prev].0 == list[this].0 {
            list.pop();
        }
    }
    (list, curve_end)
}

/// How much a bump of `phoneme` gives way to a neighbour `gap` seconds off: 1 when very close, 0 when far.
fn suppression(phoneme: Phoneme, neighbour: Phoneme, gap: f32) -> f32 {
    let w = (1.0 - phoneme.dominance()) * neighbour.dominance();
    let hi = (0.13 * w) + 0.02;
    let lo = (0.03 * w) + 0.0;
    let clamped = gap.min(hi).max(lo);
    (hi - clamped) / (hi - lo)
}

fn smoothstep(va: f32, vb: f32, u: f32) -> f32 {
    va + ((((vb - va) * u) * u) * (3.0 - (2.0 * u)))
}

fn value(keys: &Keys, t: f32) -> f32 {
    let [k0, k1, k2] = *keys;
    if t <= k0.0 || t >= k2.0 {
        return 0.0;
    }
    let ((ta, va), (tb, vb)) = if t < k1.0 { (k0, k1) } else { (k1, k2) };
    if tb <= ta {
        return vb;
    }
    smoothstep(va, vb, (t - ta) / (tb - ta))
}

impl Curves {
    pub fn new(timeline: &[Timed]) -> Curves {
        use Phoneme::SIL;
        let (list, curve_end) = bump_list(timeline);
        let n = list.len();
        let p = |i: usize| list[i].0;
        let a = |i: usize| list[i].1;
        let gap = |i: usize| if i + 1 < n { a(i + 1) - a(i) } else { curve_end - a(i) };

        let mut bumps = Vec::with_capacity(n);
        let mut suppressed = Vec::with_capacity(n);
        let (mut start, mut end) = (f32::MAX, f32::MIN);
        let (mut prev_suppression, mut from_prev) = (0.0f32, 0.0f32);
        for i in 0..n {
            let k0 = if i == 0 {
                a(0) - LEAD_IN
            } else {
                from_prev = suppression(p(i), p(i - 1), gap(i - 1)) * (1.0 - prev_suppression);
                if p(i - 1) != SIL {
                    a(i - 1)
                } else if gap(i - 1) <= SHORT_SILENCE && i >= 2 {
                    a(i - 2)
                } else {
                    a(i) - LEAD_IN
                }
            };
            let (k2, from_next) = if i == n - 1 {
                (curve_end + LEAD_OUT, 0.0)
            } else {
                let k2 = if p(i + 1) != SIL {
                    a(i + 1)
                } else if gap(i + 1) > SHORT_SILENCE {
                    a(i) + LEAD_OUT
                } else if i + 2 < n {
                    a(i + 2)
                } else {
                    curve_end
                };
                (k2, suppression(p(i), p(i + 1), gap(i)))
            };
            let s = from_prev.max(from_next);
            bumps.push(Bump { phoneme: p(i), keys: [(k0, 0.0), (a(i), 1.0 - s), (k2, 0.0)] });
            suppressed.push(s);
            start = start.min(k0);
            end = end.max(k2);
            prev_suppression = s;
        }

        // The frame range stays where the unstretched keys put it.
        for i in 0..n {
            let s = suppressed[i];
            if p(i) == SIL || s == 0.0 {
                continue;
            }
            if i > 0 {
                bumps[i - 1].keys[2].0 += s * gap(i);
            }
            if i < n - 1 {
                let mut span = gap(i);
                if i > 0 {
                    span += if p(i - 1) == SIL && gap(i - 1) > SHORT_SILENCE { LEAD_IN } else { gap(i - 1) };
                }
                bumps[i + 1].keys[0].0 -= s * span;
            }
        }
        Curves { bumps, start, end }
    }

    pub fn sample(&self, time: f32) -> [f32; COUNT] {
        let mut out = [0.0f32; COUNT];
        for bump in &self.bumps {
            out[bump.phoneme.index()] += value(&bump.keys, time);
        }
        out.map(|v| v.clamp(0.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phoneme::Phoneme::*;

    fn timed(phoneme: Phoneme, start: f32, end: f32) -> Timed {
        Timed { phoneme, start, end }
    }

    #[test]
    fn lone_vowel_peaks_at_its_anchor() {
        let curves = Curves::new(&[timed(AA, 0.5, 0.8)]);
        let anchor = 0.5 - AA.anticipation();
        assert_eq!(curves.start, anchor - LEAD_IN);
        assert_eq!(curves.end, (0.8 - AA.anticipation()) + LEAD_OUT);
        assert_eq!(curves.sample(anchor)[AA.index()], 1.0);
        assert_eq!(curves.sample(curves.start)[AA.index()], 0.0);
        assert!(curves.sample(anchor - 0.1)[AA.index()] > 0.0);
    }

    #[test]
    fn long_diphthong_splits_and_short_one_stays_whole() {
        let (long, _) = bump_list(&[timed(AY, 0.0, 0.2)]);
        assert_eq!(long.iter().map(|b| b.0).collect::<Vec<_>>(), [AE, IY]);
        let (short, _) = bump_list(&[timed(AY, 0.0, 0.04)]);
        assert_eq!(short.iter().map(|b| b.0).collect::<Vec<_>>(), [AY]);
    }

    #[test]
    fn hh_takes_the_next_shape_and_repeats_merge() {
        let (list, _) = bump_list(&[timed(HH, 0.0, 0.1), timed(AY, 0.1, 0.3), timed(IY, 0.3, 0.4)]);
        assert_eq!(list.iter().map(|b| b.0).collect::<Vec<_>>(), [AE, AE, IY]);
        assert_eq!(list[0].1, 0.0 - HH.anticipation());
    }

    #[test]
    fn t_between_vowels_becomes_flap() {
        let (list, _) = bump_list(&[timed(AA, 0.0, 0.1), timed(T, 0.1, 0.13), timed(AH, 0.13, 0.3)]);
        assert_eq!(list.iter().map(|b| b.0).collect::<Vec<_>>(), [AA, FLAP, AH]);
    }
}
