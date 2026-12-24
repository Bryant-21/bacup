//! `synthesize_weap_data_blocks`: every converted WEAP gets an FO4 `DNAM` (stats, 132 bytes) and `FNAM`
//! (animation, 41 bytes). Runs for every source game.
//! - FO76: the target `DNAM` arrives clamped to FO4's size but still in FO76 layout, so it is relaid from the
//!   untouched source bytes; FormID fields come mapper-resolved. Curve-table damage becomes the curve mean.
//! - FNV/FO3: stats live in `DATA`, ammo in `NAM0` (an ammo list is walked to its first converted AMMO),
//!   sounds in their own subrecords, animation data in `DNAM`; all are rebuilt field by field, and gun
//!   animation keywords and the FO4 baseline critical data are added.
//! - FNV/FO3/Skyrim: the first-person model STAT's `MODL` becomes `MOD4`, and a melee weapon gets the few
//!   values FO4 needs that its source has no field for ([`MeleeClass`]); vanilla melee has no `FNAM`.
//! - Other sources: a missing or non-FO4-sized `DNAM` / missing `FNAM` gets the profile defaults.
//!
//! Creature weapons (root NPC_/LVLN, or a creature-like EditorID in a whole-plugin run) start from creature
//! defaults.

use conv_core::error::ConversionError;
use std::path::Path;

use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use crate::decoded::{Decoder, Shape};
use crate::family::{Ctx, Tally, editor_id, u32_at};
use crate::misc::damage_curves::{mean, source_for_target, target_to_source};
use crate::npc_creature::creature::{likely_creature_weapon_editor_id, likely_ranged_creature_weapon_editor_id};
use crate::omod_weapons::curves::read_json;
use crate::omod_weapons::omod_properties::FO76_TO_FO4_MIN_POWER_PER_SHOT_SCALE;

const MASK: u32 = 0x00FF_FFFF;

const FLAG_CRIT_EFFECT_ON_DEATH: u32 = 256;
const FLAG_CHARGING_ATTACK: u32 = 512;
const FLAG_AUTOMATIC: u32 = 32_768;
const FLAG_CANT_DROP: u32 = 131_072;
const FLAG_NOT_PLAYABLE: u32 = 1_048_576;
const FLAG_HAS_SCOPE: u32 = 1 << 21;
const FLAG_NOT_USED_IN_NORMAL_COMBAT: u32 = 1 << 6;
const LEGACY_FLAGS_2_SCOPE_HAS_NIGHT_VISION: u32 = 1 << 12;
const LEGACY_FLAGS_2_SCOPE_FROM_MOD: u32 = 1 << 13;

/// Every vanilla spin-up automatic (Minigun, GatlingLaser: ChargingAttack|Automatic) carries
/// AnimationFireSeconds = 1.0, the barrel spin-up delay; the instant-fire default would skip it.
const SPIN_UP_ANIMATION_FIRE_SECONDS: f32 = 1.0;

const SOUND_FIELDS: usize = 9;
const FO76_DNAM_SOUNDS: [usize; SOUND_FIELDS] = [83, 87, 91, 95, 99, 103, 107, 111, 115];
const FO4_DNAM_SOUNDS: [usize; SOUND_FIELDS] = [69, 73, 77, 81, 85, 89, 93, 97, 101];
const SOUND_ATTACK: usize = 1;
const SOUND_ATTACK_2D: usize = 2;
const SOUND_ATTACK_LOOP: usize = 3;
const SOUND_ATTACK_FAIL: usize = 4;
const SOUND_IDLE: usize = 5;
const SOUND_EQUIP: usize = 6;
const SOUND_UNEQUIP: usize = 7;

const FO76_DNAM_NPC_RELOAD_DELAY: usize = 12;
const FO76_DNAM_ATTACK_DELAY: usize = 36;
const FO76_DNAM_DAMAGE_SECONDARY: usize = 69;
const FO76_DNAM_ANIMATION_ATTACK_SECONDS: usize = 120;
const FO76_DNAM_FULL_POWER_SECONDS: usize = 130;
const FO76_DNAM_MIN_POWER_PER_SHOT: usize = 134;
const FO76_DNAM_STAGGER: usize = 138;

/// FO76 -> FO4 `DNAM` runs as `(fo4 offset, fo76 offset, len)`, without FO76's `npc_reload_delay` (12),
/// `reach_engagement_mult` (20), an unknown float (32) and `ammo_per_shot` (66). FormID fields (ammo 0, skill
/// 40, resist 44, the nine sounds) are absent on purpose: a raw copy would plant unmapped FO76 FormIDs.
const DNAM_COPY_RUNS: &[(usize, usize, usize)] = &[(4, 4, 8), (12, 16, 4), (16, 24, 8), (24, 36, 16), (48, 60, 6), (54, 68, 15), (105, 119, 27)];

const FO76_RGW3_RUMBLE_LEFT: usize = 8;
const FO76_RGW3_RUMBLE_RIGHT: usize = 12;
const FO76_RGW3_RUMBLE_DURATION: usize = 16;
const FO76_RGW3_RELOAD_SECONDS: usize = 20;
const FO76_RGW3_BOLT_CHARGE_SECONDS: usize = 24;
const FO76_RGW3_PROJECTILES: usize = 52;
const FO76_DAMAGE_TYPE_ROW: usize = 12;

const FNAM_FIRE_SECONDS: usize = 0;
const FNAM_RUMBLE_LEFT: usize = 4;
const FNAM_RUMBLE_RIGHT: usize = 8;
const FNAM_RUMBLE_DURATION: usize = 12;
const FNAM_RELOAD_SECONDS: usize = 16;
/// The player's refire timer on BoltAction weapons; 0 lets third person fire unchecked.
const FNAM_BOLT_CHARGE_SECONDS: usize = 20;
const FNAM_PROJECTILES: usize = 28;
const FNAM_OVERRIDE_PROJECTILE: usize = 29;
const FNAM_PATTERN: usize = 33;
const FNAM_RUMBLE_PERIOD_MS: usize = 37;

const ANIMATION_TYPE_GUN: u8 = 9;
/// A gun bash deals the WEAP's secondary damage (`TESObjectWEAP::CalculateAttackDamage` returns it for type 9)
/// and staggers by the WEAP stagger alone (HumanRace `meleeAttackGun` has stagger offset 0). Legacy weapons
/// carry neither, so they take the value nearly every vanilla playable gun has.
const VANILLA_GUN_BASH_DAMAGE: f32 = 6.0;
const STAGGER_SMALL: u32 = 1;
const LEGACY_DATA_LEN: usize = 15;
const LEGACY_DNAM_PROJECTILE: usize = 36;
const LEGACY_DNAM_MIN_RANGE: usize = 44;
const LEGACY_DNAM_MAX_RANGE: usize = 48;
const LEGACY_DNAM_SIGHT_FOV: usize = 28;
const LEGACY_DNAM_ON_HIT: usize = 52;
const LEGACY_DNAM_FLAGS_2: usize = 56;
const LEGACY_DNAM_RUMBLE_LEFT: usize = 72;
const LEGACY_DNAM_RUMBLE_RIGHT: usize = 76;
const LEGACY_DNAM_RUMBLE_DURATION: usize = 80;
const LEGACY_DNAM_RELOAD_TIME: usize = 92;
const LEGACY_DNAM_RUMBLE_PATTERN: usize = 108;
const LEGACY_DNAM_RUMBLE_WAVELENGTH: usize = 112;

/// Source `DNAM` of a Skyrim weapon: animation type (0 fists, 1..=4 one hand, 5..=6 two hands) and stagger.
const SKYRIM_DNAM_STAGGER: usize = 96;
const STAGGER_MEDIUM: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Fo76,
    LegacyFallout,
    Other,
}

impl Family {
    fn of(game: &str) -> Self {
        match game {
            "fnv" | "fo3" => Family::LegacyFallout,
            "fo76" => Family::Fo76,
            _ => Family::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LegacyAim {
    aim_model: Option<u32>,
    zoom: LegacyZoom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LegacyZoom {
    #[default]
    None,
    Vanilla(u32),
    Tool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DnamDefault {
    Fo4,
    CreatureUnarmed,
    CreatureRanged,
}

fn f32_to(buf: &mut [u8], at: usize, v: f32) {
    buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn u32_to(buf: &mut [u8], at: usize, v: u32) {
    buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn u16_to(buf: &mut [u8], at: usize, v: u16) {
    buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn f32_at(data: &[u8], at: usize) -> Option<f32> {
    u32_at(data, at).map(f32::from_bits)
}

pub fn fo4_default_dnam() -> [u8; 132] {
    let mut buf = [0u8; 132];
    f32_to(&mut buf, 4, 1.0); // speed
    f32_to(&mut buf, 8, 1.0); // reload_speed
    f32_to(&mut buf, 12, 1.0); // reach
    f32_to(&mut buf, 16, 256.0); // min_range
    f32_to(&mut buf, 20, 3072.0); // max_range
    f32_to(&mut buf, 32, 0.5); // damage_outofrange_mult
    u16_to(&mut buf, 52, 1); // capacity
    buf[54] = 9; // animation_type
    f32_to(&mut buf, 59, 1.0); // weight
    u32_to(&mut buf, 63, 1); // value
    u16_to(&mut buf, 67, 1); // damage_base
    f32_to(&mut buf, 112, 30.0); // action_point_cost
    buf
}

fn creature_unarmed_dnam() -> [u8; 132] {
    let mut buf = [0u8; 132];
    f32_to(&mut buf, 4, 1.0);
    f32_to(&mut buf, 8, 1.0);
    f32_to(&mut buf, 12, 1.0);
    f32_to(&mut buf, 16, 500.0);
    f32_to(&mut buf, 20, 2000.0);
    f32_to(&mut buf, 32, 0.5);
    u32_to(&mut buf, 48, FLAG_CRIT_EFFECT_ON_DEATH | FLAG_CANT_DROP | FLAG_NOT_PLAYABLE);
    u32_to(&mut buf, 69, 1); // sound_level = Normal
    f32_to(&mut buf, 106, 1.541_666_7); // animation_attack_seconds
    f32_to(&mut buf, 112, 20.0);
    u32_to(&mut buf, 124, 1); // stagger = Small
    buf
}

fn creature_ranged_dnam() -> [u8; 132] {
    let mut buf = [0u8; 132];
    f32_to(&mut buf, 4, 1.0);
    f32_to(&mut buf, 8, 1.0);
    f32_to(&mut buf, 12, 1.0);
    f32_to(&mut buf, 16, 500.0);
    f32_to(&mut buf, 20, 1500.0);
    f32_to(&mut buf, 24, 3.5); // attack_delay
    u32_to(&mut buf, 48, FLAG_CANT_DROP | FLAG_NOT_PLAYABLE);
    buf[54] = 9;
    f32_to(&mut buf, 59, 3.0);
    u16_to(&mut buf, 67, 10);
    u32_to(&mut buf, 69, 1);
    buf[105] = 100; // accuracy_bonus
    f32_to(&mut buf, 106, 1.833_333_4);
    f32_to(&mut buf, 112, 20.0);
    buf
}

pub fn default_fnam() -> [u8; 41] {
    let mut buf = [0u8; 41];
    f32_to(&mut buf, 0, 1e-5); // animation_fire_seconds
    f32_to(&mut buf, 4, 0.5);
    f32_to(&mut buf, 8, 0.5);
    f32_to(&mut buf, 12, 0.2);
    f32_to(&mut buf, 16, 2.0); // animation_reload_seconds
    f32_to(&mut buf, 24, 0.15); // sighted_transition_seconds
    buf[28] = 1; // projectiles
    buf
}

fn default_dnam(default: DnamDefault) -> [u8; 132] {
    match default {
        DnamDefault::Fo4 => fo4_default_dnam(),
        DnamDefault::CreatureUnarmed => creature_unarmed_dnam(),
        DnamDefault::CreatureRanged => creature_ranged_dnam(),
    }
}

fn choose_dnam_default(creature: bool, eid_lower: &str) -> DnamDefault {
    if !creature {
        DnamDefault::Fo4
    } else if eid_lower.contains("unarmed") {
        DnamDefault::CreatureUnarmed
    } else if likely_ranged_creature_weapon_editor_id(eid_lower) {
        DnamDefault::CreatureRanged
    } else {
        DnamDefault::CreatureUnarmed
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Fields {
    ammo: Option<u32>,
    speed: Option<f32>,
    reach: Option<f32>,
    min_range: Option<f32>,
    max_range: Option<f32>,
    attack_delay: Option<f32>,
    npc_reload_delay: Option<f32>,
    on_hit: Option<u32>,
    flags: Option<u32>,
    capacity: Option<u16>,
    animation_type: Option<u8>,
    damage_secondary: Option<f32>,
    weight: Option<f32>,
    value: Option<u32>,
    damage_base: Option<u16>,
    sound_level: Option<u32>,
    accuracy_bonus: Option<u8>,
    animation_attack_seconds: Option<f32>,
    action_point_cost: Option<f32>,
    full_power_seconds: Option<f32>,
    min_power_per_shot: Option<f32>,
    stagger: Option<u32>,
    override_projectile: Option<u32>,
    aim: LegacyAim,
    rumble_left: Option<f32>,
    rumble_right: Option<f32>,
    rumble_duration: Option<f32>,
    reload_seconds: Option<f32>,
    bolt_charge_seconds: Option<f32>,
    projectiles: Option<u8>,
    rumble_pattern: Option<u32>,
    rumble_period_ms: Option<u32>,
    sounds: [Option<u32>; SOUND_FIELDS],
    curve_damage_base: Option<u16>,
    block_bash_impact: Option<u32>,
}

fn apply_dnam_fields(dnam: &mut [u8; 132], f: &Fields) {
    let set_f32 = |dnam: &mut [u8; 132], at, v: Option<f32>| v.inspect(|v| f32_to(dnam, at, *v));
    let set_u32 = |dnam: &mut [u8; 132], at, v: Option<u32>| v.inspect(|v| u32_to(dnam, at, *v));
    set_u32(dnam, 0, f.ammo);
    set_f32(dnam, 4, f.speed);
    set_f32(dnam, 12, f.reach);
    set_f32(dnam, 16, f.min_range);
    set_f32(dnam, 20, f.max_range);
    set_f32(dnam, 24, f.attack_delay);
    set_u32(dnam, 36, f.on_hit);
    set_u32(dnam, 48, f.flags);
    if let Some(v) = f.capacity {
        u16_to(dnam, 52, v);
    }
    if let Some(v) = f.animation_type {
        dnam[54] = v;
    }
    set_f32(dnam, 55, f.damage_secondary);
    set_f32(dnam, 59, f.weight);
    set_u32(dnam, 63, f.value);
    if let Some(v) = f.damage_base {
        u16_to(dnam, 67, v);
    }
    set_u32(dnam, 69, f.sound_level);
    if let Some(v) = f.accuracy_bonus {
        dnam[105] = v;
    }
    set_f32(dnam, 106, f.animation_attack_seconds);
    set_f32(dnam, 112, f.action_point_cost);
    set_f32(dnam, 116, f.full_power_seconds);
    set_f32(dnam, 120, f.min_power_per_shot.map(|v| v * FO76_TO_FO4_MIN_POWER_PER_SHOT_SCALE));
    set_u32(dnam, 124, f.stagger);
    for (sound, at) in f.sounds.into_iter().zip(FO4_DNAM_SOUNDS) {
        set_u32(dnam, at, sound);
    }
}

fn fo4_dnam_from_fo76(raw: &[u8], default: DnamDefault, fields: Option<&Fields>) -> [u8; 132] {
    let mut buf = default_dnam(default);
    if raw.len() < 124 {
        return buf;
    }
    if let Some(ammo) = fields.and_then(|f| f.ammo) {
        u32_to(&mut buf, 0, ammo);
    }
    // The whole struct for every profile: a per-profile subset would give creature ranged weapons default
    // flags (no ChargingAttack|Automatic) and standard weapons default speed/reload/reach.
    for &(fo4, fo76, len) in DNAM_COPY_RUNS {
        if fo4 + len <= buf.len() && fo76 + len <= raw.len() {
            buf[fo4..fo4 + len].copy_from_slice(&raw[fo76..fo76 + len]);
        }
    }
    if let Some(v) = f32_at(raw, FO76_DNAM_MIN_POWER_PER_SHOT) {
        f32_to(&mut buf, 120, v * FO76_TO_FO4_MIN_POWER_PER_SHOT_SCALE);
    }
    if let Some(f) = fields {
        apply_dnam_fields(&mut buf, f);
    }
    buf
}

fn apply_fnam_fields(fnam: &mut [u8; 41], f: &Fields) {
    for (at, v) in [(FNAM_RUMBLE_LEFT, f.rumble_left), (FNAM_RUMBLE_RIGHT, f.rumble_right), (FNAM_RUMBLE_DURATION, f.rumble_duration), (FNAM_RELOAD_SECONDS, f.reload_seconds), (FNAM_BOLT_CHARGE_SECONDS, f.bolt_charge_seconds)] {
        if let Some(v) = v {
            f32_to(fnam, at, v);
        }
    }
    if let Some(v) = f.projectiles {
        fnam[FNAM_PROJECTILES] = v;
    }
    for (at, v) in [(FNAM_OVERRIDE_PROJECTILE, f.override_projectile), (FNAM_PATTERN, f.rumble_pattern), (FNAM_RUMBLE_PERIOD_MS, f.rumble_period_ms)] {
        if let Some(v) = v {
            u32_to(fnam, at, v);
        }
    }
}

/// Writes the FO4 `DNAM`/`FNAM`; returns whether the record changed.
/// - `DNAM` absent -> profile default; FO76 -> relaid from the source bytes; FNV/FO3 -> rebuilt from the
///   source fields; another source's 132-byte `DNAM` is kept.
/// - `FNAM` absent -> default + source fields; present -> kept, carrying the source reload time and an
///   override projectile into an empty slot.
fn apply(rec: &mut Rec, shapes: &[Shape], default: DnamDefault, mut fields: Option<Fields>, family: Family, source_dnam: Option<&[u8]>) -> bool {
    if family == Family::Fo76
        && default == DnamDefault::CreatureRanged
        && let Some(f) = fields.as_mut()
        && !f.reload_seconds.is_some_and(|v| v.is_finite() && v > 0.0)
    {
        f.reload_seconds = sane_positive(f.npc_reload_delay);
    }
    let raw_dnam = rec.subs.iter().zip(shapes).find(|(s, shape)| s.sig == *b"DNAM" && **shape == Shape::Bytes).map(|(s, _)| s.data.clone());
    let dnam_structured = rec.subs.iter().zip(shapes).any(|(s, shape)| s.sig == *b"DNAM" && *shape != Shape::Bytes);
    let has_fnam = rec.has(b"FNAM");
    // shortcut: FO4 FNAM is a struct the decoder keeps as bytes, so there is no structured branch.
    let fnam_bytes = rec.subs.iter().zip(shapes).find(|(s, _)| s.sig == *b"FNAM").is_some_and(|(_, shape)| *shape == Shape::Bytes);
    let rebuild_legacy = family == Family::LegacyFallout && fields.is_some() && (raw_dnam.is_some() || dnam_structured);
    let keep_target = family == Family::Other && raw_dnam.as_ref().is_some_and(|d| d.len() == 132);
    let mut changed = false;
    let mut dnam_flags = None;
    if rebuild_legacy || (!dnam_structured && !keep_target) {
        if raw_dnam.is_some() || rebuild_legacy {
            rec.remove_all(b"DNAM");
        }
        let mut blob = match family {
            Family::LegacyFallout => {
                let mut buf = default_dnam(default);
                if let Some(f) = &fields {
                    apply_dnam_fields(&mut buf, f);
                }
                buf
            }
            // Earlier passes wrote FO4-offset FormIDs into the clamped FO76 bytes; relayout from the
            // untouched source bytes when the source record is there.
            Family::Fo76 => match source_dnam.or(raw_dnam.as_deref()) {
                Some(raw) => fo4_dnam_from_fo76(raw, default, fields.as_ref()),
                None => default_dnam(default),
            },
            Family::Other => default_dnam(default),
        };
        if let Some(damage) = fields.and_then(|f| f.curve_damage_base) {
            u16_to(&mut blob, 67, damage);
        }
        dnam_flags = u32_at(&blob, 48);
        rec.subs.push(Sub { sig: *b"DNAM", data: blob.to_vec() });
        changed = true;
    }
    if !has_fnam {
        let mut fnam = default_fnam();
        if dnam_flags.is_some_and(|flags| flags & (FLAG_CHARGING_ATTACK | FLAG_AUTOMATIC) == FLAG_CHARGING_ATTACK | FLAG_AUTOMATIC) {
            f32_to(&mut fnam, FNAM_FIRE_SECONDS, SPIN_UP_ANIMATION_FIRE_SECONDS);
        }
        if let Some(f) = &fields {
            apply_fnam_fields(&mut fnam, f);
        }
        rec.subs.push(Sub { sig: *b"FNAM", data: fnam.to_vec() });
        changed = true;
    } else if let Some(f) = fields {
        let data = &mut rec.subs.iter_mut().find(|s| s.sig == *b"FNAM").unwrap().data;
        if fnam_bytes {
            if let Some(reload) = f.reload_seconds
                && data.len() >= 20
                && f32_at(data, FNAM_RELOAD_SECONDS).map(f32::to_bits) != Some(reload.to_bits())
            {
                f32_to(data, FNAM_RELOAD_SECONDS, reload);
                changed = true;
            }
            if let Some(raw) = f.override_projectile
                && data.len() >= 33
                && u32_at(data, FNAM_OVERRIDE_PROJECTILE) == Some(0)
            {
                u32_to(data, FNAM_OVERRIDE_PROJECTILE, raw);
                changed = true;
            }
        }
    }
    changed
}

fn sane_positive(v: Option<f32>) -> Option<f32> {
    v.filter(|v| v.is_finite() && *v > 0.0)
}

fn sane_nonnegative(v: Option<f32>) -> Option<f32> {
    v.filter(|v| v.is_finite() && *v >= 0.0)
}

fn rumble_period_ms(seconds: f32) -> Option<u32> {
    (seconds.is_finite() && seconds >= 0.0).then(|| (seconds * 1_000.0).round().clamp(0.0, u32::MAX as f32) as u32)
}

pub fn legacy_animation_type(value: u32) -> u8 {
    match value {
        0 => 0,
        1 => 1,
        2 => 5,
        10 | 13 => 10,
        11 | 12 => 11,
        _ => 9,
    }
}

/// `HasScope` from FNV's `ScopeFromMod` is a promise about an unattached mod; FO4 would scope the bare weapon.
fn legacy_fo4_flags(flags_1: u8, flags_2: u32) -> u32 {
    const FLAGS_1: [(u8, u32); 7] = [(0, 14), (1, 15), (2, 21), (3, 17), (4, 18), (5, 19), (7, 20)];
    const FLAGS_2: [(u32, u32); 6] = [(0, 0), (1, 1), (2, 2), (4, 4), (5, 5), (6, 6)];
    let mut target = 0;
    for (source, bit) in FLAGS_1 {
        if flags_1 & (1 << source) != 0 {
            target |= 1 << bit;
        }
    }
    for (source, bit) in FLAGS_2 {
        if flags_2 & (1 << source) != 0 {
            target |= 1 << bit;
        }
    }
    if flags_2 & LEGACY_FLAGS_2_SCOPE_FROM_MOD != 0 {
        target &= !FLAG_HAS_SCOPE;
    }
    target
}

const ZOOM_DEFAULT: u32 = 0x04_B246;
const ZOOM_HUNTING_RIFLE: u32 = 0x1E_C01E;
const ZOOM_SCOPE_X2: u32 = 0x19_E105;
const ZOOM_SCOPE_X4: u32 = 0x0A_F2A9;
const ZOOM_SCOPE_X4_NIGHT_VISION: u32 = 0x19_DF76;

fn legacy_aim_model(animation_type: u32, automatic: bool, projectiles: u8) -> u32 {
    const AM_10MM: u32 = 0x03_A75D;
    const AM_SMG: u32 = 0x1A_7604;
    const AM_LASER: u32 = 0x01_3AEA;
    const AM_HUNTING_RIFLE: u32 = 0x05_D4D4;
    const AM_ASSAULT_RIFLE: u32 = 0x01_F63A;
    const AM_COMBAT_SHOTGUN: u32 = 0x19_967C;
    const AM_MINIGUN: u32 = 0x01_F641;
    const AM_MISSILE_LAUNCHER: u32 = 0x19_E152;
    match animation_type {
        3 if automatic => AM_SMG,
        3 => AM_10MM,
        5 | 6 if projectiles > 1 => AM_COMBAT_SHOTGUN,
        5 | 6 if automatic => AM_ASSAULT_RIFLE,
        5 | 6 => AM_HUNTING_RIFLE,
        8 => AM_MINIGUN,
        9 => AM_MISSILE_LAUNCHER,
        _ => AM_LASER,
    }
}

fn legacy_block_bash_impact(animation_type: u32) -> Option<u32> {
    const WPN_MELEE_IMPACT_GUN_SMALL: u32 = 0x01_83FF;
    const WPN_MELEE_IMPACT_GUN_MEDIUM: u32 = 0x12_3EE5;
    const WPN_MELEE_IMPACT_GUN_LARGE: u32 = 0x12_3EE1;
    match animation_type {
        3 | 4 => Some(WPN_MELEE_IMPACT_GUN_SMALL),
        5..=7 => Some(WPN_MELEE_IMPACT_GUN_MEDIUM),
        8 | 9 => Some(WPN_MELEE_IMPACT_GUN_LARGE),
        _ => None,
    }
}

fn legacy_scope_zoom(sight_fov: Option<f32>, night_vision: bool) -> u32 {
    // FNV sights magnify 75 / fov; the nearest FO4 step keeps its reticle (vanilla has no x2 night vision).
    let magnification = sight_fov.filter(|f| *f > 0.0).map_or(4.0, |f| 75.0 / f);
    match (magnification >= 3.0, night_vision) {
        (_, true) => ZOOM_SCOPE_X4_NIGHT_VISION,
        (true, false) => ZOOM_SCOPE_X4,
        (false, false) => ZOOM_SCOPE_X2,
    }
}

fn legacy_aim(animation_type: u32, data: &[u8], flags: u32, no_launch: bool, projectiles: u8) -> LegacyAim {
    match animation_type {
        10..=13 => return LegacyAim { aim_model: None, zoom: LegacyZoom::Vanilla(ZOOM_DEFAULT) },
        3..=9 => {}
        _ => return LegacyAim::default(),
    }
    let automatic = flags & FLAG_AUTOMATIC != 0;
    let aim_model = Some(legacy_aim_model(animation_type, automatic, projectiles));
    let scoped = flags & FLAG_HAS_SCOPE != 0;
    let flags_2 = u32_at(data, LEGACY_DNAM_FLAGS_2).unwrap_or(0);
    let zoom = if scoped && no_launch {
        LegacyZoom::Tool
    } else if scoped {
        LegacyZoom::Vanilla(legacy_scope_zoom(f32_at(data, LEGACY_DNAM_SIGHT_FOV), flags_2 & LEGACY_FLAGS_2_SCOPE_HAS_NIGHT_VISION != 0))
    } else if matches!(animation_type, 5 | 6) && !automatic && projectiles <= 1 {
        LegacyZoom::Vanilla(ZOOM_HUNTING_RIFLE)
    } else {
        LegacyZoom::Vanilla(ZOOM_DEFAULT)
    };
    LegacyAim { aim_model, zoom }
}

fn fo76_dnam_fields(f: &mut Fields, data: &[u8]) {
    f.attack_delay = f32_at(data, FO76_DNAM_ATTACK_DELAY);
    f.npc_reload_delay = f32_at(data, FO76_DNAM_NPC_RELOAD_DELAY);
    f.damage_secondary = f32_at(data, FO76_DNAM_DAMAGE_SECONDARY);
    f.animation_attack_seconds = sane_positive(f32_at(data, FO76_DNAM_ANIMATION_ATTACK_SECONDS));
    f.full_power_seconds = f32_at(data, FO76_DNAM_FULL_POWER_SECONDS);
    f.min_power_per_shot = f32_at(data, FO76_DNAM_MIN_POWER_PER_SHOT);
    f.stagger = u32_at(data, FO76_DNAM_STAGGER);
}

fn legacy_dnam_fields(f: &mut Fields, data: &[u8]) {
    if data.len() < 36 {
        return;
    }
    f.speed = sane_positive(f32_at(data, 4));
    f.reach = sane_positive(f32_at(data, 8));
    f.animation_type = u32_at(data, 0).map(legacy_animation_type);
    if f.animation_type == Some(ANIMATION_TYPE_GUN) {
        f.damage_secondary = Some(VANILLA_GUN_BASH_DAMAGE);
        f.stagger = Some(STAGGER_SMALL);
    }
    f.block_bash_impact = u32_at(data, 0).and_then(legacy_block_bash_impact);
    f.min_range = sane_nonnegative(f32_at(data, LEGACY_DNAM_MIN_RANGE));
    f.max_range = sane_nonnegative(f32_at(data, LEGACY_DNAM_MAX_RANGE));
    f.on_hit = u32_at(data, LEGACY_DNAM_ON_HIT).filter(|v| *v <= 3);
    let flags_2 = u32_at(data, LEGACY_DNAM_FLAGS_2).unwrap_or(0);
    f.flags = Some(legacy_fo4_flags(data[12], flags_2));
    f.accuracy_bonus = data.get(40).copied();
    f.projectiles = data.get(42).copied().filter(|v| *v != 0);
    f.rumble_left = sane_nonnegative(f32_at(data, LEGACY_DNAM_RUMBLE_LEFT));
    f.rumble_right = sane_nonnegative(f32_at(data, LEGACY_DNAM_RUMBLE_RIGHT));
    f.rumble_duration = sane_nonnegative(f32_at(data, LEGACY_DNAM_RUMBLE_DURATION));
    f.reload_seconds = sane_positive(f32_at(data, LEGACY_DNAM_RELOAD_TIME));
    if flags_2 & (1 << 3) != 0 {
        f.action_point_cost = sane_nonnegative(f32_at(data, 68));
    }
    f.rumble_pattern = u32_at(data, LEGACY_DNAM_RUMBLE_PATTERN).filter(|v| *v <= 3);
    f.rumble_period_ms = f32_at(data, LEGACY_DNAM_RUMBLE_WAVELENGTH).and_then(rumble_period_ms);
}

fn legacy_data_fields(f: &mut Fields, data: &[u8]) {
    if data.len() < LEGACY_DATA_LEN {
        (f.value, f.weight, f.damage_base, f.capacity) = (None, None, None, None);
        return;
    }
    f.value = Some(i32::from_le_bytes(data[0..4].try_into().unwrap()).max(0) as u32);
    if let Some(weight) = sane_nonnegative(f32_at(data, 8)) {
        f.weight = Some(weight);
    }
    f.damage_base = Some(i16::from_le_bytes(data[12..14].try_into().unwrap()).max(0) as u16);
    f.capacity = Some(u16::from(data[14]));
}

struct Refs<'a, 'w> {
    world: &'a World<'w>,
    n: usize,
}

impl Refs<'_, '_> {
    fn encode(&self, fk: FormKey) -> Option<u32> {
        let name = self.world.name(fk);
        let index = self.world.target.masters.iter().position(|m| m.eq_ignore_ascii_case(name)).unwrap_or(self.n);
        (index <= 0xFF).then(|| ((index as u32) << 24) | (fk.local & MASK))
    }

    fn source_key(&self, raw: u32) -> Option<FormKey> {
        (raw != 0).then(|| self.world.source_key(raw))
    }

    fn is_source_plugin(&self, fk: FormKey) -> bool {
        self.world.source.as_ref().is_some_and(|s| self.world.name(fk).eq_ignore_ascii_case(&s.name))
    }

    /// Mapped target, else the same object id when the source record is the plugin's own and the first
    /// target master is `Fallout4.esm`.
    fn resolve(&self, fk: FormKey) -> Option<u32> {
        if let Some(target) = self.world.map_source(fk) {
            return self.encode(target);
        }
        let first = self.world.target.masters.first()?;
        (self.is_source_plugin(fk) && first.eq_ignore_ascii_case("Fallout4.esm")).then_some(fk.local & MASK)
    }

    fn resolve_raw(&self, raw: u32) -> Option<u32> {
        self.source_key(raw).and_then(|fk| self.resolve(fk))
    }

    fn mapped(&self, fk: FormKey) -> Option<u32> {
        self.world.map_source(fk).and_then(|target| self.encode(target))
    }

    fn legacy(&self, fk: Option<FormKey>, kind: &str, out: &mut Option<u32>, warnings: &mut Vec<String>) {
        let Some(fk) = fk else { return };
        match self.mapped(fk) {
            Some(raw) => *out = Some(raw),
            None => warnings.push(format!("unmapped_{kind}:{:06X}@{}", fk.local, self.world.name(fk))),
        }
    }
}

fn formid_key(refs: &Refs<'_, '_>, sub: &Sub, shape: Shape) -> Option<FormKey> {
    match shape {
        Shape::Bytes | Shape::Scalar => refs.source_key(u32_at(&sub.data, 0)?),
        Shape::Leaves => None,
    }
}

/// What FO4 reads off a melee weapon and FNV, FO3 and Skyrim have no field for. Everything else is the source's.
#[derive(Clone, Copy, Debug, PartialEq)]
struct MeleeClass {
    keywords: &'static [u32],
    /// `BIDS`, `BAMT` and `INAM` of a weapon that names none.
    links: [Option<u32>; 3],
    /// The TRNS the Pip-Boy and inspect views frame it with; without one they show nothing.
    preview: Option<u32>,
    /// The swing of a weapon that names none: most of FNV's play it from the animation.
    swing: Option<u32>,
    attack_seconds: f32,
    action_points: f32,
    stagger: u32,
}

const ANIMS_1HM: u32 = 0x02_3465;
const ANIMS_1HM_SHORT: u32 = 0x0D_20A6;
const ANIMS_2HM_WIDE: u32 = 0x0E_B4A2;
const ANIMS_STAB: u32 = 0x0C_F6B7;
const ANIMS_RIPPER: u32 = 0x11_FB88;
const ANIMS_UNARMED: u32 = 0x02_405E;
const ANIMS_POWER_FIST: u32 = 0x12_3880;
const TYPE_MELEE_1H: u32 = 0x04_A0A4;
const TYPE_MELEE_2H: u32 = 0x04_A0A5;
const TYPE_RIPPER: u32 = 0x22_5767;
const TYPE_UNARMED: u32 = 0x05_240E;
const TYPE_HAND_TO_HAND: u32 = 0x22_6453;
const CAN_UNARMED_BLOCK: u32 = 0x23_0326;
const QUICKKEY_MELEE: u32 = 0x10_C89B;
const OBJECT_TYPE_WEAPON: u32 = 0x0F_4AEA;

const ONE_HAND: MeleeClass = MeleeClass {
    keywords: &[ANIMS_1HM, TYPE_MELEE_1H, QUICKKEY_MELEE, OBJECT_TYPE_WEAPON],
    links: [Some(0x0A_726B), Some(0x0A_726C), Some(0x01_3CAC)],
    preview: Some(0x02_0D51),
    swing: Some(0x03_C730),
    attack_seconds: 1.117_955,
    action_points: 30.0,
    stagger: STAGGER_SMALL,
};
const ONE_HAND_BLADE: MeleeClass = MeleeClass { keywords: &[ANIMS_1HM, TYPE_MELEE_1H, QUICKKEY_MELEE, OBJECT_TYPE_WEAPON, ANIMS_STAB], ..ONE_HAND };
const TWO_HAND: MeleeClass = MeleeClass {
    keywords: &[ANIMS_2HM_WIDE, TYPE_MELEE_2H, QUICKKEY_MELEE, OBJECT_TYPE_WEAPON],
    links: [Some(0x0D_398C), Some(0x07_74C1), Some(0x23_13F3)],
    preview: Some(0x02_0D51),
    swing: Some(0x09_4307),
    attack_seconds: 1.764_111_9,
    action_points: 20.0,
    stagger: STAGGER_MEDIUM,
};
/// Rippers and chainsaws: FNV/FO3 melee with the Automatic flag.
const CONTINUOUS: MeleeClass = MeleeClass {
    keywords: &[ANIMS_1HM, ANIMS_1HM_SHORT, ANIMS_RIPPER, TYPE_MELEE_1H, TYPE_RIPPER, QUICKKEY_MELEE, OBJECT_TYPE_WEAPON, ANIMS_STAB],
    links: [Some(0x0A_726B), Some(0x0D_525E), Some(0x17_E5EF)],
    preview: Some(0x10_A2C3),
    swing: Some(0x17_E5EE),
    attack_seconds: 1.102_227_6,
    action_points: 40.0,
    stagger: STAGGER_SMALL,
};
const CONTINUOUS_TWO_HAND: MeleeClass =
    MeleeClass { keywords: &[ANIMS_1HM, ANIMS_1HM_SHORT, ANIMS_RIPPER, TYPE_MELEE_2H, TYPE_RIPPER, QUICKKEY_MELEE, OBJECT_TYPE_WEAPON, ANIMS_STAB], ..CONTINUOUS };
const GAUNTLET: MeleeClass = MeleeClass {
    keywords: &[ANIMS_UNARMED, ANIMS_POWER_FIST, TYPE_UNARMED, TYPE_HAND_TO_HAND, CAN_UNARMED_BLOCK, QUICKKEY_MELEE, OBJECT_TYPE_WEAPON],
    links: [Some(0x0A_726B), Some(0x07_74C1), Some(0x21_DDD2)],
    preview: Some(0x24_8AB2),
    swing: Some(0x0C_06D1),
    attack_seconds: 1.117_951_2,
    action_points: 35.0,
    stagger: STAGGER_SMALL,
};
/// Fists and creature limbs: no model to hold, drop or list.
const FISTS: MeleeClass = MeleeClass {
    keywords: &[ANIMS_UNARMED, TYPE_UNARMED, CAN_UNARMED_BLOCK],
    links: [None, None, Some(0x0C_190F)],
    preview: None,
    swing: None,
    attack_seconds: 1.117_955,
    action_points: 20.0,
    stagger: STAGGER_SMALL,
};

fn melee_class(family: Family, source_dnam: &[u8], has_model: bool) -> Option<MeleeClass> {
    let unarmed = if has_model { GAUNTLET } else { FISTS };
    if family == Family::LegacyFallout {
        let automatic = source_dnam.get(12)? & LEGACY_FLAGS_1_AUTOMATIC != 0;
        return Some(match (u32_at(source_dnam, 0)?, automatic) {
            (0, _) => unarmed,
            (1, false) => ONE_HAND_BLADE,
            (1, true) => CONTINUOUS,
            (2, false) => TWO_HAND,
            (2, true) => CONTINUOUS_TWO_HAND,
            _ => return None,
        });
    }
    let class = match source_dnam.first()? {
        0 => unarmed,
        1 | 2 => ONE_HAND_BLADE,
        3 | 4 => ONE_HAND,
        5 | 6 => TWO_HAND,
        _ => return None,
    };
    // Skyrim's stagger is a strength (daggers 0, swords 0.75, maces 1, two-handers 1.1 and up); FO4's is a size.
    Some(match f32_at(source_dnam, SKYRIM_DNAM_STAGGER) {
        Some(stagger) => MeleeClass { stagger: if stagger <= 0.0 { 0 } else if stagger <= 1.0 { STAGGER_SMALL } else { STAGGER_MEDIUM }, ..class },
        None => class,
    })
}

fn apply_melee_class(rec: &mut Rec, class: MeleeClass, action_points: Option<f32>, fo4: u32) {
    // FO4's melee weapons carry no FNAM: its reload, projectile and rumble fields are a gun's.
    rec.remove_all(b"FNAM");
    add_fo4_keywords(rec, class.keywords, fo4);
    for (sig, local) in [*b"BIDS", *b"BAMT", *b"INAM"].into_iter().zip(class.links) {
        if let Some(local) = local.filter(|_| !rec.has(&sig)) {
            rec.subs.push(Sub { sig, data: (fo4 | local).to_le_bytes().to_vec() });
        }
    }
    if let Some(local) = class.preview {
        rec.set_or_insert_before(*b"PTRN", &(fo4 | local).to_le_bytes(), &[]);
    }
    let model = rec.first(b"MODL").filter(|path| path.first().is_some_and(|b| *b != 0)).map(<[u8]>::to_vec);
    let fists = class.keywords == FISTS.keywords;
    if let Some(data) = model.filter(|_| !rec.has(b"MOD4")) {
        rec.subs.push(Sub { sig: *b"MOD4", data });
    }
    let Some(dnam) = rec.subs.iter_mut().find(|s| s.sig == *b"DNAM" && s.data.len() == 132).map(|s| &mut s.data) else { return };
    if f32_at(dnam, 106) == Some(0.0) {
        f32_to(dnam, 106, class.attack_seconds);
    }
    let named = |slot: usize| u32_at(dnam, FO4_DNAM_SOUNDS[slot]).is_some_and(|sound| sound != 0);
    if let Some(local) = class.swing.filter(|_| !named(SOUND_ATTACK) && !named(SOUND_ATTACK_LOOP)) {
        u32_to(dnam, FO4_DNAM_SOUNDS[SOUND_ATTACK], fo4 | local);
    }
    f32_to(dnam, 112, action_points.unwrap_or(class.action_points));
    u32_to(dnam, 124, class.stagger);
    if fists {
        let flags = u32_at(dnam, 48).unwrap_or(0);
        u32_to(dnam, 48, flags | FLAG_CANT_DROP | FLAG_NOT_PLAYABLE);
    }
}

fn source_fields(refs: &Refs<'_, '_>, src: &Rec, shapes: &[Shape], family: Family, ammo: Option<Option<FormKey>>, warnings: &mut Vec<String>) -> Fields {
    let mut f = Fields::default();
    for (sub, shape) in src.subs.iter().zip(shapes.iter().copied()) {
        let bytes = shape == Shape::Bytes;
        match (&sub.sig, family) {
            (b"DATA", Family::LegacyFallout) => {
                if bytes {
                    legacy_data_fields(&mut f, &sub.data);
                } else {
                    (f.value, f.weight, f.damage_base, f.capacity) = (None, None, None, None);
                }
            }
            (b"NAM0", Family::LegacyFallout) => {
                let fk = ammo.unwrap_or_else(|| formid_key(refs, sub, shape));
                refs.legacy(fk, "ammo", &mut f.ammo, warnings);
            }
            (b"VNAM", Family::LegacyFallout) => f.sound_level = u32_at(&sub.data, 0),
            (b"DNAM", _) if bytes => {
                let data = &sub.data;
                if family == Family::LegacyFallout {
                    legacy_dnam_fields(&mut f, data);
                    if let Some(raw) = u32_at(data, LEGACY_DNAM_PROJECTILE) {
                        refs.legacy(refs.source_key(raw), "projectile", &mut f.override_projectile, warnings);
                    }
                } else {
                    fo76_dnam_fields(&mut f, data);
                }
                if family == Family::Fo76 {
                    if let Some(raw) = u32_at(data, 0) {
                        f.ammo = refs.resolve_raw(raw);
                    }
                    for (index, at) in FO76_DNAM_SOUNDS.into_iter().enumerate() {
                        if let Some(raw) = u32_at(data, at) {
                            f.sounds[index] = if index == 0 { Some(raw) } else { refs.resolve_raw(raw) };
                        }
                    }
                }
            }
            // shortcut: a decoded (non-byte) DNAM only occurs for Starfield, whose DNAM is a string, so
            // nothing is read from it. Legacy DNAM is always bytes.
            (b"DNAM", Family::Fo76 | Family::Other) => {
                (f.attack_delay, f.npc_reload_delay, f.damage_secondary, f.animation_attack_seconds) = (None, None, None, None);
                (f.full_power_seconds, f.min_power_per_shot, f.stagger) = (None, None, None);
            }
            (b"RGW3", Family::Fo76) => {
                if bytes && sub.data.len() >= 4 {
                    let data = &sub.data;
                    f.rumble_left = f32_at(data, FO76_RGW3_RUMBLE_LEFT);
                    f.rumble_right = f32_at(data, FO76_RGW3_RUMBLE_RIGHT);
                    f.rumble_duration = f32_at(data, FO76_RGW3_RUMBLE_DURATION);
                    f.reload_seconds = f32_at(data, FO76_RGW3_RELOAD_SECONDS);
                    f.bolt_charge_seconds = f32_at(data, FO76_RGW3_BOLT_CHARGE_SECONDS);
                    f.projectiles = data.get(FO76_RGW3_PROJECTILES).copied();
                    f.override_projectile = refs.resolve_raw(u32_at(data, 0).unwrap());
                } else {
                    (f.rumble_left, f.rumble_right, f.rumble_duration, f.reload_seconds) = (None, None, None, None);
                    (f.bolt_charge_seconds, f.projectiles, f.override_projectile) = (None, None, None);
                }
            }
            _ => {}
        }
    }
    let source_name = refs.world.source.as_ref().map(|s| s.name.as_str()).unwrap_or("");
    if family == Family::Fo76 && matches!(src.form_id & MASK, 0x013CE9 | 0x55C152) && source_name.eq_ignore_ascii_case("SeventySix.esm") {
        // The bow adapter follows graph draw completion; FO4's ordinary reload timer drops taps.
        f.reload_seconds = Some(0.0);
    }
    if family == Family::LegacyFallout {
        legacy_sounds(refs, src, shapes, &mut f, warnings);
        // Binoculars, detonators: TESObjectWEAP::Fire pushes a null Projectile when there is no projectile
        // base, then reads it; a zero count skips launch and that read.
        let no_launch = f.animation_type == Some(ANIMATION_TYPE_GUN) && f.ammo.is_none() && f.override_projectile.is_none();
        if no_launch {
            f.projectiles = Some(0);
        }
        if let Some((dnam, _)) = src.subs.iter().zip(shapes).find(|(s, shape)| s.sig == *b"DNAM" && **shape == Shape::Bytes)
            && let (Some(animation_type), Some(flags)) = (u32_at(&dnam.data, 0), f.flags)
        {
            f.aim = legacy_aim(animation_type, &dnam.data, flags, no_launch, f.projectiles.unwrap_or(1));
            if f.aim.zoom == LegacyZoom::Tool {
                f.flags = Some((flags & !FLAG_AUTOMATIC) | FLAG_NOT_USED_IN_NORMAL_COMBAT);
            }
        }
    }
    f
}

fn legacy_is_melee(src: &Rec, shapes: &[Shape]) -> Option<bool> {
    let (dnam, shape) = src.subs.iter().zip(shapes).find(|(s, _)| s.sig == *b"DNAM")?;
    (*shape == Shape::Bytes).then(|| u32_at(&dnam.data, 0)).flatten().map(|t| t <= 2)
}

fn legacy_sounds(refs: &Refs<'_, '_>, src: &Rec, shapes: &[Shape], f: &mut Fields, warnings: &mut Vec<String>) {
    let melee = legacy_is_melee(src, shapes);
    let mut snam_index = 0;
    for (sub, shape) in src.subs.iter().zip(shapes.iter().copied()) {
        if sub.sig == *b"SNAM" {
            snam_index += 1;
        }
        let Some((slot, kind)) = legacy_sound_slot(&sub.sig, melee, snam_index == 1) else { continue };
        refs.legacy(formid_key(refs, sub, shape), kind, &mut f.sounds[slot], warnings);
    }
}

/// The FO4 WEAP DNAM sound slot a legacy sound subrecord fills. A gun's idle loop (`UNAM`, the FNV flamer's
/// pilot light) is dropped: FO4 plays a WEAP idle sound the whole time the weapon is equipped, holstered too,
/// and no vanilla FO4 gun has one. Melee keeps it, as FO4's Ripper and Shishkebab do.
fn legacy_sound_slot(sig: &[u8; 4], melee: Option<bool>, first_snam: bool) -> Option<(usize, &'static str)> {
    Some(match (sig, melee) {
        // A melee SNAM/XNAM is the blast of a hit (ballistic fist); FO4's attack sound plays on every swing.
        (b"SNAM", Some(false)) if first_snam => (SOUND_ATTACK, "shoot_3d"),
        (b"XNAM", Some(false)) => (SOUND_ATTACK_2D, "sound_gun_shoot_2d"),
        (b"NAM7", Some(_)) => (SOUND_ATTACK_LOOP, "sound_gun_shoot_3d_looping"),
        (b"TNAM", Some(true)) => (SOUND_ATTACK, "sound_melee_swing_gun_no_ammo"),
        (b"TNAM", Some(false)) => (SOUND_ATTACK_FAIL, "sound_melee_swing_gun_no_ammo"),
        (b"UNAM", Some(true)) => (SOUND_IDLE, "sound_idle"),
        (b"NAM9", _) => (SOUND_EQUIP, "sound_equip"),
        (b"NAM8", _) => (SOUND_UNEQUIP, "sound_unequip"),
        _ => return None,
    })
}

fn legacy_ammo(refs: &Refs<'_, '_>, src: &Rec, shapes: &[Shape], source_decoder: &Decoder) -> Option<Option<FormKey>> {
    let (sub, shape) = src.subs.iter().zip(shapes.iter().copied()).find(|(s, _)| s.sig == *b"NAM0")?;
    let start = formid_key(refs, sub, shape)?;
    let mut pending = vec![start];
    let mut visited = FxHashSet::default();
    while let Some(candidate) = pending.pop() {
        if !visited.insert(candidate) {
            continue;
        }
        let Some(rec) = refs.world.source_record(candidate) else { continue };
        if rec.sig == *b"AMMO" {
            if refs.mapped(candidate).is_some() {
                return Some(Some(candidate));
            }
        } else if rec.sig == *b"FLST" {
            let shapes = source_decoder.shapes(&rec);
            let entries: Vec<FormKey> =
                rec.subs.iter().zip(shapes).filter(|(s, _)| s.sig == *b"LNAM").filter_map(|(s, shape)| formid_key(refs, s, shape)).collect();
            pending.extend(entries.into_iter().rev());
        }
    }
    Some(None)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct LegacyProjectile {
    kind: u16,
    explodes: bool,
    plasma: bool,
}

const LEGACY_DNAM_SKILL: usize = 104;
const LEGACY_FLAGS_1_AUTOMATIC: u8 = 1 << 1;
const LEGACY_SKILL_BIG_GUNS: i32 = 33;
const LEGACY_SKILL_EXPLOSIVES: i32 = 35;
const LEGACY_SKILL_GUNS: i32 = 41;
const LEGACY_PROJECTILE_MISSILE: u16 = 1;
const LEGACY_PROJECTILE_BEAM: u16 = 4;
const LEGACY_PROJECTILE_FLAME: u16 = 8;

fn legacy_projectile_class(data: &[u8], editor_id: Option<&str>) -> LegacyProjectile {
    const FLAG_EXPLOSION: u8 = 1 << 1;
    LegacyProjectile {
        kind: data.get(2..4).map_or(0, |kind| u16::from_le_bytes([kind[0], kind[1]])),
        explodes: data.first().is_some_and(|flags| flags & FLAG_EXPLOSION != 0) && u32_at(data, 36).is_some_and(|explosion| explosion != 0),
        plasma: editor_id.is_some_and(|eid| eid.to_ascii_lowercase().contains("plasma")),
    }
}

fn legacy_projectile(refs: &Refs<'_, '_>, dnam: &[u8]) -> LegacyProjectile {
    let projectile = u32_at(dnam, LEGACY_DNAM_PROJECTILE).and_then(|raw| refs.source_key(raw)).and_then(|fk| refs.world.source_record(fk));
    let Some(rec) = projectile.filter(|rec| rec.sig == *b"PROJ") else { return LegacyProjectile::default() };
    legacy_projectile_class(rec.first(b"DATA").unwrap_or_default(), editor_id(&rec).as_deref())
}

/// FO4 keywords for a legacy weapon. FO4 picks its animation subgraphs by grip keyword and its perks by class
/// keyword (Rifleman: rifle, not automatic, not heavy; Commando: automatic, not heavy; Gunslinger: pistol,
/// not automatic, not heavy; Heavy Gunner: heavy). Its own guns take automatic and the like from receiver
/// mods a converted gun lacks, so the base record carries them. Heavy guns (minigun, flamer, launchers) get
/// no `WeaponTypeAutomatic`. Thrown and placed weapons take vanilla's grenade and mine sets.
fn legacy_class_keywords(animation_type: u32, flags_1: u8, projectiles: u8, skill: i32, fired: LegacyProjectile) -> Vec<u32> {
    const ANIMS_GRIP_PISTOL: u32 = 0x01_F948;
    const ANIMS_FP_10MM: u32 = 0x04_C7EA;
    const ANIMS_GRIP_RIFLE_STRAIGHT: u32 = 0x04_64EF;
    const ANIMS_COMBAT_RIFLE: u32 = 0x1B_4687;
    const ANIMS_MINE: u32 = 0x0E_56C4;
    const S_IRON_SIGHTS_PISTOL: u32 = 0x03_ADB3;
    const S_IRON_SIGHTS_RIFLE: u32 = 0x03_ADB4;
    const OBJECT_TYPE_WEAPON: u32 = 0x0F_4AEA;
    const QUICKKEY_GUN: u32 = 0x10_C485;
    const UNSCRAPPABLE_OBJECT: u32 = 0x1C_C46A;
    const PISTOL: u32 = 0x04_A0A0;
    const RIFLE: u32 = 0x04_A0A1;
    const AUTOMATIC: u32 = 0x04_A0A2;
    const HEAVY_GUN: u32 = 0x04_A0A3;
    const THROWN: u32 = 0x04_A0A6;
    const EXPLOSIVE: u32 = 0x04_C922;
    const SHOTGUN: u32 = 0x22_6454;
    const BALLISTIC: u32 = 0x09_2A86;
    const PLASMA: u32 = 0x09_2A85;
    const LASER: u32 = 0x09_2A84;
    const FLAMER: u32 = 0x22_5760;
    const GRENADE: u32 = 0x10_C415;
    const MINE: u32 = 0x10_C414;
    let mut keywords = match animation_type {
        3 | 4 => vec![ANIMS_GRIP_PISTOL, ANIMS_FP_10MM, S_IRON_SIGHTS_PISTOL, PISTOL, OBJECT_TYPE_WEAPON, QUICKKEY_GUN],
        5..=7 => vec![ANIMS_GRIP_RIFLE_STRAIGHT, ANIMS_COMBAT_RIFLE, S_IRON_SIGHTS_RIFLE, RIFLE, OBJECT_TYPE_WEAPON, QUICKKEY_GUN],
        8 | 9 => vec![OBJECT_TYPE_WEAPON, QUICKKEY_GUN],
        10 => vec![OBJECT_TYPE_WEAPON, UNSCRAPPABLE_OBJECT, GRENADE],
        11 | 12 => vec![ANIMS_MINE, UNSCRAPPABLE_OBJECT, GRENADE, MINE, THROWN],
        13 => vec![OBJECT_TYPE_WEAPON, THROWN],
        _ => return Vec::new(),
    };
    let gun = (3..=9).contains(&animation_type);
    let heavy = matches!(animation_type, 8 | 9) || (gun && skill == LEGACY_SKILL_BIG_GUNS);
    if heavy {
        keywords.push(HEAVY_GUN);
    } else if gun {
        if flags_1 & LEGACY_FLAGS_1_AUTOMATIC != 0 {
            keywords.push(AUTOMATIC);
        }
        if projectiles > 1 {
            keywords.push(SHOTGUN);
        }
    }
    if gun {
        let bullet = fired.kind == LEGACY_PROJECTILE_MISSILE && !fired.explodes && matches!(skill, LEGACY_SKILL_GUNS | LEGACY_SKILL_BIG_GUNS);
        if fired.kind == LEGACY_PROJECTILE_FLAME {
            keywords.push(FLAMER);
        } else if fired.plasma {
            keywords.push(PLASMA);
        } else if fired.kind == LEGACY_PROJECTILE_BEAM && !fired.explodes {
            keywords.push(LASER);
        } else if bullet {
            keywords.push(BALLISTIC);
        }
    }
    if skill == LEGACY_SKILL_EXPLOSIVES || (fired.explodes && (heavy || animation_type >= 10)) {
        keywords.push(EXPLOSIVE);
    }
    keywords
}

fn add_fo4_keywords(rec: &mut Rec, keywords: &[u32], fo4: u32) -> bool {
    let existing = rec.subs.iter().position(|s| s.sig == *b"KWDA");
    let mut values: Vec<u32> = existing.map(|i| rec.subs[i].data.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()).unwrap_or_default();
    let initial = values.len();
    for raw in keywords.iter().map(|local| fo4 | local) {
        if !values.contains(&raw) {
            values.push(raw);
        }
    }
    if values.len() == initial {
        return false;
    }
    let data: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    match existing {
        Some(i) => rec.subs[i].data = data,
        None => rec.subs.push(Sub { sig: *b"KWDA", data }),
    }
    let count = (values.len() as u32).to_le_bytes().to_vec();
    match rec.subs.iter_mut().find(|s| s.sig == *b"KSIZ") {
        Some(s) => s.data = count,
        None => rec.subs.push(Sub { sig: *b"KSIZ", data: count }),
    }
    true
}

fn legacy_gun_keywords(refs: &Refs<'_, '_>, rec: &mut Rec, src: &Rec, src_shapes: &[Shape], fo4: u32) -> bool {
    let Some((dnam, shape)) = src.subs.iter().zip(src_shapes).find(|(s, _)| s.sig == *b"DNAM") else { return false };
    let data = &dnam.data;
    let Some(animation_type) = (*shape == Shape::Bytes).then(|| u32_at(data, 0)).flatten() else { return false };
    let skill = u32_at(data, LEGACY_DNAM_SKILL).map_or(-1, |skill| skill as i32);
    let projectiles = data.get(42).copied().unwrap_or(1);
    let keywords = legacy_class_keywords(animation_type, data.get(12).copied().unwrap_or(0), projectiles, skill, legacy_projectile(refs, data));
    if keywords.is_empty() {
        return false;
    }
    if !add_fo4_keywords(rec, &keywords, fo4) {
        return false;
    }
    if matches!(animation_type, 3 | 4) {
        for s in rec.subs.iter_mut().filter(|s| s.sig == *b"ETYP") {
            s.data = (fo4 | 0x04334D).to_le_bytes().to_vec();
        }
    }
    true
}

fn apply_legacy_aim(rec: &mut Rec, aim: LegacyAim, fo4: u32) -> bool {
    let mut changed = false;
    if let Some(aim_model) = aim.aim_model
        && !rec.has(b"WAMD")
    {
        rec.subs.push(Sub { sig: *b"WAMD", data: (fo4 | aim_model).to_le_bytes().to_vec() });
        changed = true;
    }
    if let LegacyZoom::Vanilla(zoom) = aim.zoom
        && !rec.has(b"WZMD")
    {
        rec.subs.push(Sub { sig: *b"WZMD", data: (fo4 | zoom).to_le_bytes().to_vec() });
        changed = true;
    }
    changed
}

fn apply_legacy_bash_impact(rec: &mut Rec, impact: Option<u32>, fo4: u32) -> bool {
    let Some(impact) = impact.filter(|_| !rec.has(b"BIDS")) else { return false };
    rec.subs.push(Sub { sig: *b"BIDS", data: (fo4 | impact).to_le_bytes().to_vec() });
    true
}

/// FO76 `ZM_Binoculars` minus its imagespace (FO4 ships no binocular IMAD): x6 with the Binoculars reticle.
fn legacy_tool_zoom(world: &mut World<'_>) -> Result<u32, ConversionError> {
    const OVERLAY_BINOCULARS: u32 = 11;
    const EDITOR_ID: &str = "B21_ZM_LegacyBinoculars";
    let synthetic = FormKey { plugin: world.intern(&format!("__legacy_tool_zoom__:{EDITOR_ID}")), local: 1 };
    let key = world.allocate_keyed(synthetic, &conv_core::converter_ids::ConverterKey::new("ZOOM.singleton", EDITOR_ID))?;
    let form_id = world.target_raw(key).ok_or_else(|| ConversionError::InvalidData("legacy binoculars zoom is outside the target".into()))?;
    let mut gnam = Vec::with_capacity(24);
    gnam.extend_from_slice(&6.0_f32.to_le_bytes());
    gnam.extend_from_slice(&OVERLAY_BINOCULARS.to_le_bytes());
    gnam.extend_from_slice(&[0; 16]);
    world.add(Rec {
        sig: *b"ZOOM",
        form_id,
        flags: 0,
        version_control: 0,
        form_version: 131,
        version2: 0,
        subs: vec![Sub { sig: *b"EDID", data: b"B21_ZM_LegacyBinoculars\0".to_vec() }, Sub { sig: *b"GNAM", data: gnam }],
    });
    Ok(form_id)
}

fn legacy_critical(refs: &Refs<'_, '_>, rec: &mut Rec, src: &Rec, src_shapes: &[Shape], f: &mut Fields, warnings: &mut Vec<String>) -> bool {
    let Some((crdt, shape)) = src.subs.iter().zip(src_shapes).find(|(s, _)| s.sig == *b"CRDT") else { return false };
    if *shape != Shape::Bytes || crdt.data.len() != 16 {
        return false;
    }
    let d = &crdt.data;
    let damage = u16::from_le_bytes([d[0], d[1]]);
    let chance = f32_at(d, 4).unwrap();
    let mut effect = None;
    refs.legacy(refs.source_key(u32_at(d, 12).unwrap()), "critical_effect", &mut effect, warnings);
    if d[8] & 1 != 0 {
        f.flags = Some(f.flags.unwrap_or(0) | FLAG_CRIT_EFFECT_ON_DEATH);
    }
    if damage != 0 {
        warnings.push("legacy_absolute_critical_damage_uses_fo4_baseline".into());
    }
    if chance != 0.0 && chance != 1.0 {
        warnings.push("legacy_random_critical_chance_not_ported".into());
    }
    let mut data = Vec::with_capacity(12);
    data.extend_from_slice(&2.0_f32.to_le_bytes());
    data.extend_from_slice(&1.0_f32.to_le_bytes());
    data.extend_from_slice(&effect.unwrap_or(0).to_le_bytes());
    match rec.subs.iter_mut().find(|s| s.sig == *b"CRDT") {
        Some(s) if s.data == data => false,
        Some(s) => {
            s.data = data;
            true
        }
        None => {
            rec.subs.push(Sub { sig: *b"CRDT", data });
            true
        }
    }
}

/// The first-person model STAT's `MODL` as the weapon's `MOD4` (when it has none).
fn first_person_model(refs: &Refs<'_, '_>, src: &Rec, src_shapes: &[Shape], source_decoder: &Decoder) -> Option<Vec<u8>> {
    let (wnam, shape) = src.subs.iter().zip(src_shapes.iter().copied()).find(|(s, _)| s.sig == *b"WNAM")?;
    let stat = formid_key(refs, wnam, shape)?;
    let converted = refs.world.map_source(stat).and_then(|target| refs.world.record(target)).filter(|model| model.sig == *b"STAT");
    if let Some(modl) = converted.as_ref().and_then(|model| model.subs.iter().find(|s| s.sig == *b"MODL" && s.data.first().is_some_and(|b| *b != 0))) {
        return Some(nul_terminated_text(&modl.data));
    }
    let model = refs.world.source_record(stat)?;
    if model.sig != *b"STAT" {
        return None;
    }
    let shapes = source_decoder.shapes(&model);
    let codecs = source_decoder.codecs(&model);
    let (modl, _) = model.subs.iter().zip(shapes).zip(codecs).find(|((s, shape), codec)| s.sig == *b"MODL" && *shape == Shape::Scalar && *codec == Some("zstring"))?;
    Some(nul_terminated_text(&modl.0.data))
}

fn nul_terminated_text(data: &[u8]) -> Vec<u8> {
    let mut text = data[..data.iter().position(|b| *b == 0).unwrap_or(data.len())].to_vec();
    text.push(0);
    text
}

struct DamageType {
    target: u32,
    damage: u32,
}

fn curve_damage(
    refs: &Refs<'_, '_>,
    src: &Rec,
    src_shapes: &[Shape],
    extracted: &Path,
    means: &mut FxHashMap<u32, Result<u32, ConversionError>>,
    warnings: &mut Vec<String>,
) -> (Option<u16>, Vec<DamageType>) {
    let source = refs.world.source.clone().expect("source plugin");
    let mut curve_mean = |raw: u32| {
        means.entry(raw).or_insert_with(|| read_json(&source, extracted, raw).and_then(|(json, label)| mean(&json).map_err(|e| ConversionError::context(format!("{label}:{e}"), e)))).clone()
    };
    let mut base = None;
    if let Some((cvt0, shape)) = src.subs.iter().zip(src_shapes.iter().copied()).find(|(s, _)| s.sig == *b"CVT0")
        && shape != Shape::Leaves
        && let Some(raw) = u32_at(&cvt0.data, 0).filter(|r| *r != 0)
    {
        match curve_mean(raw) {
            Ok(mean) => base = Some(mean.min(u32::from(u16::MAX)) as u16),
            Err(error) => warnings.push(format!("primary:{error}")),
        }
    }
    let mut types = Vec::new();
    if let Some((dama, shape)) = src.subs.iter().zip(src_shapes).find(|(s, _)| s.sig == *b"DAMA")
        && *shape == Shape::Bytes
    {
        let mut flattened = false;
        for row in dama.data.chunks_exact(FO76_DAMAGE_TYPE_ROW) {
            let Some(kind) = refs.source_key(u32_at(row, 0).unwrap()) else { continue };
            let Some(target) = refs.resolve(kind) else { continue };
            let amount = u32_at(row, 4).unwrap();
            let curve = u32_at(row, 8).unwrap();
            let damage = if curve == 0 {
                amount
            } else {
                match curve_mean(curve) {
                    Ok(mean) => {
                        flattened = true;
                        mean
                    }
                    Err(error) => {
                        warnings.push(format!("typed:{error}"));
                        amount
                    }
                }
            };
            types.push(DamageType { target, damage });
        }
        if !flattened {
            types.clear();
        }
    }
    (base, types)
}

fn apply_damage_types(rec: &mut Rec, types: &[DamageType]) -> bool {
    if types.is_empty() {
        return false;
    }
    let data: Vec<u8> = types.iter().flat_map(|t| t.target.to_le_bytes().into_iter().chain(t.damage.to_le_bytes())).collect();
    match rec.subs.iter_mut().find(|s| s.sig == *b"DAMA") {
        Some(s) => {
            let changed = s.data != data;
            s.data = data;
            changed
        }
        None => {
            rec.subs.push(Sub { sig: *b"DAMA", data });
            true
        }
    }
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let family = if world.source.is_some() { Family::of(&ctx.source_game) } else { Family::Other };
    let stat_models = family == Family::LegacyFallout || ctx.source_game == "skyrimse";
    let creature_root = ctx.root_sig.is_some_and(|sig| matches!(&sig, b"NPC_" | b"LVLN"));
    let target_decoder = Decoder::for_game(&ctx.target_game)?;
    let source_decoder = world.source.is_some().then(|| Decoder::for_game(&ctx.source_game).ok()).flatten();
    let t2s = target_to_source(world);
    let n = world.target.masters.len();
    let fo4_index = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")).unwrap_or(n) as u32;
    let mut means = FxHashMap::default();
    let mut changed_recs = Vec::new();
    let mut tool_zoom_recs = Vec::new();
    for raw in world.target_form_ids(b"WEAP") {
        // Template bridges create master overrides whose weapon data is already FO4-native.
        if !world.is_target_plugin(world.target_key(raw)) {
            continue;
        }
        let Some(mut rec) = world.target_record(raw) else { continue };
        let eid = editor_id(&rec).unwrap_or_default().to_ascii_lowercase();
        let creature = creature_root || (ctx.whole_plugin && likely_creature_weapon_editor_id(&eid));
        let default = choose_dnam_default(creature, &eid);
        let shapes = target_decoder.shapes(&rec);
        let refs = Refs { world, n };
        let mut fields = None;
        let mut source_dnam = None;
        let mut links_changed = false;
        let mut uses_tool_zoom = false;
        let mut damage_types = Vec::new();
        let mut melee = None;
        let src = source_decoder.as_ref().and_then(|d| source_for_target(world, &t2s, raw).map(|src| (d, src)));
        if let Some((source_decoder, src)) = src {
            let src_shapes = source_decoder.shapes(&src);
            if family == Family::LegacyFallout {
                links_changed |= legacy_gun_keywords(&refs, &mut rec, &src, &src_shapes, fo4_index << 24);
            }
            // FNV/FO3 MOD4 is the ground model (`_GO.nif`): no backpack and none of the `##` parts the clips drive.
            if stat_models
                && (family == Family::LegacyFallout || !rec.has(b"MOD4"))
                && let Some(model) = first_person_model(&refs, &src, &src_shapes, source_decoder)
            {
                rec.subs.retain(|s| !matches!(&s.sig, b"MOD4" | b"MO4T" | b"MO4S" | b"MO4C" | b"MO4F"));
                rec.subs.push(Sub { sig: *b"MOD4", data: model });
                links_changed = true;
            } else if family == Family::LegacyFallout && legacy_is_melee(&src, &src_shapes) == Some(true) {
                rec.subs.retain(|s| !matches!(&s.sig, b"MOD4" | b"MO4T" | b"MO4S" | b"MO4C" | b"MO4F"));
            }
            let ammo = (family == Family::LegacyFallout).then(|| legacy_ammo(&refs, &src, &src_shapes, source_decoder)).flatten();
            let mut warnings = Vec::new();
            let mut f = source_fields(&refs, &src, &src_shapes, family, ammo, &mut warnings);
            if family == Family::LegacyFallout {
                links_changed |= legacy_critical(&refs, &mut rec, &src, &src_shapes, &mut f, &mut warnings);
            }
            tally.warnings.extend(warnings.into_iter().map(|w| format!("synth_weap_ref:{eid}:{w}")));
            if let Some(extracted) = ctx.source_extracted_dir.as_deref() {
                let mut warnings = Vec::new();
                let (base, types) = curve_damage(&refs, &src, &src_shapes, extracted, &mut means, &mut warnings);
                f.curve_damage_base = base;
                damage_types = types;
                tally.warnings.extend(warnings.into_iter().map(|w| format!("synth_weap_curve:{eid}:{w}")));
            }
            if family == Family::LegacyFallout {
                links_changed |= apply_legacy_aim(&mut rec, f.aim, fo4_index << 24);
                links_changed |= apply_legacy_bash_impact(&mut rec, f.block_bash_impact, fo4_index << 24);
                uses_tool_zoom = f.aim.zoom == LegacyZoom::Tool;
            }
            fields = Some(f);
            if stat_models {
                let has_model = rec.first(b"MODL").is_some_and(|path| path.first().is_some_and(|b| *b != 0));
                melee = src.first(b"DNAM").and_then(|dnam| melee_class(family, dnam, has_model)).map(|class| (class, f.action_point_cost));
            }
            source_dnam = src.subs.iter().zip(&src_shapes).find(|(s, _)| s.sig == *b"DNAM").filter(|(_, shape)| **shape == Shape::Bytes).map(|(s, _)| s.data.clone());
        }
        let mut changed = apply(&mut rec, &shapes, default, fields, family, source_dnam.as_deref());
        changed |= links_changed;
        changed |= apply_damage_types(&mut rec, &damage_types);
        if let Some((class, action_points)) = melee {
            apply_melee_class(&mut rec, class, action_points, fo4_index << 24);
            changed = true;
        }
        if changed {
            if uses_tool_zoom {
                tool_zoom_recs.push(changed_recs.len());
            }
            changed_recs.push(rec);
        }
    }
    if !tool_zoom_recs.is_empty() {
        let zoom = legacy_tool_zoom(world)?;
        for index in tool_zoom_recs {
            changed_recs[index].subs.push(Sub { sig: *b"WZMD", data: zoom.to_le_bytes().to_vec() });
        }
    }
    tally.changed = changed_recs.len() as u32;
    for rec in changed_recs {
        tally.upserts.push(world.encode_target_record(rec)?);
    }
    Ok(tally)
}

crate::family::rule!(SYNTHESIZE_WEAP_DATA_BLOCKS, "synthesize_weap_data_blocks", run, crate::family::targets_fo4);

pub const FACTORIES: &[conv_core::engine::RuleFactory] = &[SYNTHESIZE_WEAP_DATA_BLOCKS];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_legacy_gun_drops_its_idle_loop_and_melee_keeps_it() {
        assert_eq!(legacy_sound_slot(b"UNAM", Some(false), false), None);
        assert_eq!(legacy_sound_slot(b"UNAM", Some(true), false), Some((SOUND_IDLE, "sound_idle")));
        assert_eq!(legacy_sound_slot(b"NAM7", Some(false), false), Some((SOUND_ATTACK_LOOP, "sound_gun_shoot_3d_looping")));
        assert_eq!(legacy_sound_slot(b"SNAM", Some(false), true), Some((SOUND_ATTACK, "shoot_3d")));
        assert_eq!(legacy_sound_slot(b"SNAM", Some(false), false), None);
        assert_eq!(legacy_sound_slot(b"SNAM", Some(true), true), None);
        assert_eq!(legacy_sound_slot(b"NAM7", Some(true), false), Some((SOUND_ATTACK_LOOP, "sound_gun_shoot_3d_looping")));
    }

    const BULLET: LegacyProjectile = LegacyProjectile { kind: LEGACY_PROJECTILE_MISSILE, explodes: false, plasma: false };
    const BEAM: LegacyProjectile = LegacyProjectile { kind: LEGACY_PROJECTILE_BEAM, explodes: false, plasma: false };
    const ROCKET: LegacyProjectile = LegacyProjectile { kind: LEGACY_PROJECTILE_MISSILE, explodes: true, plasma: false };
    const LOBBED_BOMB: LegacyProjectile = LegacyProjectile { kind: 2, explodes: true, plasma: false };
    const ENERGY: i32 = 34;
    const AUTO: u8 = LEGACY_FLAGS_1_AUTOMATIC;

    fn named(keywords: Vec<u32>) -> Vec<&'static str> {
        const NAMES: [(u32, &str); 23] = [
            (0x01_F948, "AnimsGripPistol"),
            (0x04_C7EA, "AnimsFP10mm"),
            (0x04_64EF, "AnimsGripRifleStraight"),
            (0x1B_4687, "AnimsCombatRifle"),
            (0x0E_56C4, "AnimsMine"),
            (0x03_ADB3, "s_IronSightsPistol"),
            (0x03_ADB4, "s_IronSightsRifle"),
            (0x0F_4AEA, "ObjectTypeWeapon"),
            (0x10_C485, "QuickkeyGun"),
            (0x1C_C46A, "UnscrappableObject"),
            (0x04_A0A0, "WeaponTypePistol"),
            (0x04_A0A1, "WeaponTypeRifle"),
            (0x04_A0A2, "WeaponTypeAutomatic"),
            (0x04_A0A3, "WeaponTypeHeavyGun"),
            (0x04_A0A6, "WeaponTypeThrown"),
            (0x04_C922, "WeaponTypeExplosive"),
            (0x22_6454, "WeaponTypeShotgun"),
            (0x09_2A86, "WeaponTypeBallistic"),
            (0x09_2A85, "WeaponTypePlasma"),
            (0x09_2A84, "WeaponTypeLaser"),
            (0x22_5760, "WeaponTypeFlamer"),
            (0x10_C415, "WeaponTypeGrenade"),
            (0x10_C414, "WeaponTypeMine"),
        ];
        let mut names: Vec<_> = keywords.iter().map(|k| NAMES.iter().find(|(id, _)| id == k).map_or("?", |(_, name)| *name)).collect();
        names.sort_unstable();
        names
    }

    fn sorted<'a>(mut names: Vec<&'a str>) -> Vec<&'a str> {
        names.sort_unstable();
        names
    }

    const PISTOL_SET: [&str; 6] = ["AnimsGripPistol", "AnimsFP10mm", "s_IronSightsPistol", "WeaponTypePistol", "ObjectTypeWeapon", "QuickkeyGun"];
    const RIFLE_SET: [&str; 6] = ["AnimsGripRifleStraight", "AnimsCombatRifle", "s_IronSightsRifle", "WeaponTypeRifle", "ObjectTypeWeapon", "QuickkeyGun"];

    #[test]
    fn legacy_ballistic_guns_take_fo4s_automatic_shotgun_and_ballistic_keywords() {
        let rows = [
            ("10mm pistol (Gunslinger)", legacy_class_keywords(3, 0, 1, LEGACY_SKILL_GUNS, BULLET), vec!["WeaponTypeBallistic"]),
            ("10mm SMG (Commando)", legacy_class_keywords(3, AUTO, 1, LEGACY_SKILL_GUNS, BULLET), vec!["WeaponTypeAutomatic", "WeaponTypeBallistic"]),
            ("hunting rifle (Rifleman)", legacy_class_keywords(5, 0, 1, LEGACY_SKILL_GUNS, BULLET), vec!["WeaponTypeBallistic"]),
            ("assault carbine (Commando)", legacy_class_keywords(6, AUTO, 1, LEGACY_SKILL_GUNS, BULLET), vec!["WeaponTypeAutomatic", "WeaponTypeBallistic"]),
            ("caravan shotgun", legacy_class_keywords(5, 0, 7, LEGACY_SKILL_GUNS, BULLET), vec!["WeaponTypeShotgun", "WeaponTypeBallistic"]),
        ];
        for (what, keywords, extra) in rows {
            let base = if what.starts_with("10mm") { PISTOL_SET } else { RIFLE_SET };
            assert_eq!(named(keywords), sorted([base.to_vec(), extra].concat()), "{what}");
        }
    }

    #[test]
    fn legacy_heavy_weapons_are_heavy_guns_and_never_automatic() {
        let flame = LegacyProjectile { kind: LEGACY_PROJECTILE_FLAME, ..BULLET };
        let heavy = |extra: &[&'static str]| sorted([vec!["ObjectTypeWeapon", "QuickkeyGun", "WeaponTypeHeavyGun"], extra.to_vec()].concat());
        assert_eq!(named(legacy_class_keywords(8, AUTO, 1, LEGACY_SKILL_GUNS, BULLET)), heavy(&["WeaponTypeBallistic"]), "minigun");
        assert_eq!(named(legacy_class_keywords(8, AUTO, 1, ENERGY, flame)), heavy(&["WeaponTypeFlamer"]), "FNV flamer");
        assert_eq!(named(legacy_class_keywords(8, AUTO, 1, ENERGY, BEAM)), heavy(&["WeaponTypeLaser"]), "gatling laser");
        assert_eq!(named(legacy_class_keywords(9, 0, 1, LEGACY_SKILL_EXPLOSIVES, ROCKET)), heavy(&["WeaponTypeExplosive"]), "FNV missile launcher");
        assert_eq!(named(legacy_class_keywords(9, 0, 1, LEGACY_SKILL_BIG_GUNS, ROCKET)), heavy(&["WeaponTypeExplosive"]), "FO3 missile launcher");
        assert_eq!(
            named(legacy_class_keywords(5, AUTO, 1, LEGACY_SKILL_BIG_GUNS, BULLET)),
            sorted([RIFLE_SET.to_vec(), vec!["WeaponTypeHeavyGun", "WeaponTypeBallistic"]].concat()),
            "FO3 sentry-bot minigun"
        );
    }

    #[test]
    fn a_legacy_projectile_reads_its_type_explosion_and_plasma_name() {
        let data = |flags: u16, kind: u16, explosion: u32| {
            let mut data = vec![0; 84];
            data[0..2].copy_from_slice(&flags.to_le_bytes());
            data[2..4].copy_from_slice(&kind.to_le_bytes());
            data[36..40].copy_from_slice(&explosion.to_le_bytes());
            data
        };
        assert_eq!(legacy_projectile_class(&data(0x2, 2, 0x0001_2345), Some("GrenadeFragProjectile")), LOBBED_BOMB);
        assert_eq!(legacy_projectile_class(&data(0x2, 1, 0), Some("BulletProjectile")), BULLET, "the flag without an explosion");
        assert_eq!(legacy_projectile_class(&data(0x8, 4, 0x0001_2345), None), BEAM, "a muzzle flash is no explosion");
        assert!(legacy_projectile_class(&data(0, 1, 0), Some("PlasmaProjectile02")).plasma);
        assert_eq!(legacy_projectile_class(&[], None), LegacyProjectile::default());
    }
}
