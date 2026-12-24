//! LIGH rules of lane C on the raw `DATA` blob. The decoder hands LIGH `DATA` over as bytes.

use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, World};

use super::fields::{edit, Entry};
use super::lane_c::{eid, raw, raw_mut, text, view};

const RADIUS: usize = 4;
const FLAGS: usize = 12;
const NEAR_CLIP: usize = 24;
const FLICKER_PERIOD: usize = 28;
const FLICKER_INTENSITY_AMP: usize = 32;
const SCALAR: usize = 44;
const EXPONENT: usize = 48;
/// FO4 God Rays near clip; FO76 stores the colour temperature (Kelvin) there, already baked into RGB.
const GOD_RAYS_NEAR_CLIP: usize = 52;
const VALUE: usize = 56;
const WEIGHT: usize = 60;
const DATA_LEN: usize = WEIGHT + 4;
const FO4_LIGH_FLAG_CAN_BE_CARRIED: u32 = 0x0000_0002;
const MIN_RADIUS: u32 = 1;
const CAGE_BULB_GOBO_PATH: &str = "textures/effects/gobos/cagebulbgobo01_d.dds";
const CAGE_BULB_GOBO_NEAR_CLIP_MIN_RADIUS: u32 = 256;
const CAGE_BULB_GOBO_MIN_NEAR_CLIP: f32 = 32.0;
const MAX_FLICKER_INTENSITY_AMP: f32 = 2.0;
const MAX_FLICKER_INTENSITY_AMP_GOBO: f32 = 0.8;
const MAX_FIRE_FLICKER_PERIOD: f32 = 0.363_636_37;
const MAX_FIRE_FLICKER_INTENSITY_AMP: f32 = 0.8;
/// FO4's population median near clip; FO76 leaves 1.0, which wrecks shadow depth precision.
const MIN_NEAR_CLIP: f32 = 7.217;
const FLAGS_NON_SPECULAR: u32 = 0x0000_8000;
const FLAGS_SHADOW_SPOTLIGHT: u32 = 0x0000_0400;
const FLAGS_ATTENUATION_ONLY: u32 = 0x0001_0000;
/// FO4 defines flag bits up to 0x200000; FO76's higher bits survive in `Weight` instead.
const FLAGS_VALID_MASK: u32 = 0x003F_FFFF;
const CONTRACT_BITS: [(u32, u32); 4] = [(0x0040_0000, 1), (0x0080_0000, 2), (0x0100_0000, 4), (0x0200_0000, 8)];

fn contract_weight_from_fo76_flags(flags: u32) -> f32 {
    CONTRACT_BITS.iter().filter(|(flag, _)| flags & flag != 0).map(|(_, v)| *v).sum::<u32>() as f32
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn f32_at(b: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn put(b: &mut [u8], at: usize, v: [u8; 4]) {
    b[at..at + 4].copy_from_slice(&v);
}

fn each_raw_data(c: &mut Cand, mut f: impl FnMut(&mut Vec<u8>)) {
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"DATA")) {
            if let Some(b) = raw_mut(e) {
                f(b);
            }
        }
    });
}

pub fn ensure_light_radius(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"LIGH" {
        each_raw_data(c, |b| {
            if b.len() >= RADIUS + 4 && u32_at(b, RADIUS) == 0 {
                put(b, RADIUS, MIN_RADIUS.to_le_bytes());
            }
        });
    }
    Outcome::KEEP
}

fn has_gobo(f: &[Entry]) -> bool {
    f.iter().filter(|e| e.is(b"NAM0")).any(|e| match text(e) {
        Some(t) => !t.trim().is_empty(),
        None => raw(e).is_some_and(|b| b.iter().rposition(|x| *x != 0).is_some()),
    })
}

fn has_cage_bulb_gobo(f: &[Entry]) -> bool {
    f.iter().filter(|e| e.is(b"NAM0")).any(|e| {
        let path = text(e).or_else(|| raw(e).and_then(|b| std::str::from_utf8(trim_nul(b)).ok().map(str::to_string)));
        path.is_some_and(|p| {
            let n = p.replace('\\', "/").to_ascii_lowercase();
            n.strip_prefix("data/").unwrap_or(&n) == CAGE_BULB_GOBO_PATH
        })
    })
}

fn trim_nul(mut b: &[u8]) -> &[u8] {
    while let [rest @ .., 0] = b {
        b = rest;
    }
    b
}

fn raise(b: &mut [u8], at: usize, minimum: f32) {
    if b.len() < at + 4 {
        return;
    }
    let v = f32_at(b, at);
    if !(v.is_finite() && v >= minimum) {
        put(b, at, minimum.to_le_bytes());
    }
}

fn clamp(b: &mut [u8], at: usize, maximum: f32) {
    if b.len() < at + 4 {
        return;
    }
    let v = f32_at(b, at);
    if !(v.is_finite() && v <= maximum) {
        put(b, at, maximum.to_le_bytes());
    }
}

pub fn normalize_light_data_for_fo4(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"LIGH" {
        return Outcome::KEEP;
    }
    let fire = eid(c).is_some_and(|e| {
        let e = e.to_ascii_lowercase();
        e.contains("fire") && e.contains("flicker")
    });
    let gobo = has_gobo(&view(c));
    let max_amp = if gobo {
        MAX_FLICKER_INTENSITY_AMP_GOBO
    } else if fire {
        MAX_FIRE_FLICKER_INTENSITY_AMP
    } else {
        MAX_FLICKER_INTENSITY_AMP
    };
    each_raw_data(c, |b| {
        // Photometric contract: lumens stay in Value, FO76 flags above FO4's range move into Weight; a
        // carryable light's Value/Weight are item stats and reset.
        if b.len() >= WEIGHT + 4 {
            let flags = u32_at(b, FLAGS);
            let weight = if flags & FO4_LIGH_FLAG_CAN_BE_CARRIED != 0 {
                put(b, VALUE, 0u32.to_le_bytes());
                0.0
            } else {
                contract_weight_from_fo76_flags(flags)
            };
            put(b, WEIGHT, weight.to_le_bytes());
        }
        if b.len() >= FLAGS + 4 {
            let mut flags = (u32_at(b, FLAGS) & FLAGS_VALID_MASK) & !FLAGS_NON_SPECULAR;
            if flags & FLAGS_SHADOW_SPOTLIGHT != 0 {
                flags &= !FLAGS_ATTENUATION_ONLY;
            }
            put(b, FLAGS, flags.to_le_bytes());
        }
        raise(b, NEAR_CLIP, MIN_NEAR_CLIP);
        if fire {
            clamp(b, FLICKER_PERIOD, MAX_FIRE_FLICKER_PERIOD);
        }
        clamp(b, FLICKER_INTENSITY_AMP, max_amp);
        for (at, v) in [(SCALAR, 1.0f32), (EXPONENT, 2.0), (GOD_RAYS_NEAR_CLIP, 0.0)] {
            if b.len() >= at + 4 {
                put(b, at, v.to_le_bytes());
            }
        }
        b.truncate(DATA_LEN);
    });
    Outcome::KEEP
}

pub fn normalize_cage_bulb_gobo_light_for_fo4(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"LIGH" || !has_cage_bulb_gobo(&view(c)) {
        return Outcome::KEEP;
    }
    each_raw_data(c, |b| {
        if b.len() >= RADIUS + 4 && u32_at(b, RADIUS) > CAGE_BULB_GOBO_NEAR_CLIP_MIN_RADIUS {
            raise(b, NEAR_CLIP, CAGE_BULB_GOBO_MIN_NEAR_CLIP);
        }
    });
    Outcome::KEEP
}

pub fn ensure_light_fade_value(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"LIGH" || c.rec.subs.iter().any(|s| s.sig == *b"FNAM") {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let fade = Entry { sig: *b"FNAM", data: 1.0f32.to_le_bytes().to_vec(), kind: Kind::Float, sites: Vec::new() };
        match f.iter().position(|e| e.is(b"DATA")) {
            Some(i) => f.insert(i + 1, fade),
            None => f.push(fade),
        }
    });
    Outcome::KEEP
}
