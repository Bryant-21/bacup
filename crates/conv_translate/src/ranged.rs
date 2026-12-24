//! A native FO4 bow, crossbow or staff `WEAP` (`DNAM`, `FNAM`, `CRDT`) and its `AMMO` (`DATA`, `DNAM`) from plain
//! source values, shared by the Skyrim item rules and the Oblivion weapon rules; each reads its own source layout.

use crate::melee::{fit_record, Part, N};
use crate::site::FormKey;
use crate::world::World;

pub const BOW: u8 = 7;
pub const STAFF: u8 = 8;
pub const CROSSBOW: u8 = 9;
/// FO4's own `CRDT` multiplier, for a source weapon without usable critical damage.
pub const BASE_CRITICAL_DAMAGE_MULT: f32 = 2.0;
/// `WEAP.DNAM.flags` hold_input_to_power: CalcWeaponPower reads the player's held input only for these bows.
const HOLD_INPUT_TO_POWER: u32 = 0x800;
/// Under the output mod; FusionFramework's bow runtime reads `<plugin>.json` here.
pub const CATALOG_DIR: &str = "F4SE/Plugins/FusionFramework/Weapons";

/// A converted weapon row of the FusionFramework `Weapons` catalog; keys are `XXXXXX:Plugin.esm`.
#[derive(serde::Serialize)]
pub struct CatalogWeapon {
    pub weapon: String,
    pub animation_type: u8,
    pub dwarven_crossbow: bool,
}

/// A converted arrow or bolt row: the bow runtime binds the carried stack whose `non_bolt` fits the weapon.
#[derive(serde::Serialize)]
pub struct CatalogAmmo {
    pub ammo: String,
    pub non_bolt: bool,
    pub damage: f32,
    pub projectile: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Sounds {
    pub attack: Option<FormKey>,
    pub attack_2d: Option<FormKey>,
    pub attack_loop: Option<FormKey>,
    pub attack_fail: Option<FormKey>,
    pub idle: Option<FormKey>,
    pub equip: Option<FormKey>,
    pub unequip: Option<FormKey>,
}

#[derive(Clone, Debug)]
pub struct Weapon {
    /// The ammo FO4 fires, reloads and counts; the bow runtime binds the stack the holder carries.
    pub ammo: Option<FormKey>,
    /// FO4 `WEAP.DNAM.animation_type` (the Skyrim enum): [`BOW`], [`STAFF`], [`CROSSBOW`], or a melee type.
    pub animation_type: u8,
    pub speed: f32,
    pub reach: f32,
    pub min_range: f32,
    pub max_range: f32,
    pub on_hit: u32,
    /// Target `WEAP.DNAM.flags` before the bow's own bit.
    pub flags: u32,
    pub weight: f32,
    pub value: u32,
    pub damage: u16,
    pub sound_level: u32,
    pub sounds: Sounds,
    /// Left motor strength, right motor strength, duration.
    pub rumble: [f32; 3],
    pub projectiles: u8,
    /// FO4 adds `(mult - 1) * hit damage` on a critical hit.
    pub critical_damage_mult: f32,
    pub critical_effect: Option<FormKey>,
}

fn key(key: Option<FormKey>) -> N {
    key.map_or(N::U(0), N::K)
}

pub fn weapon(world: &World, w: &Weapon) -> [Part; 3] {
    let flags = if w.animation_type == BOW { w.flags | HOLD_INPUT_TO_POWER } else { w.flags };
    let s = &w.sounds;
    let mut dnam = vec![
        ("ammo", key(w.ammo)),
        ("speed", N::F(w.speed)),
        ("reload_speed", N::F(1.0)),
        ("reach", N::F(w.reach)),
        ("min_range", N::F(w.min_range)),
        ("max_range", N::F(w.max_range)),
        ("damage_outofrange_mult", N::F(1.0)),
        ("on_hit", N::U(w.on_hit.into())),
        // Source skill/resist are actor-value enum indices; FO4 stores AVIF FormIDs.
        ("skill", N::U(0)),
        ("resist", N::U(0)),
        ("flags", N::U(flags.into())),
        ("capacity", N::U(u64::from(w.animation_type == CROSSBOW))),
        // Crossbow uses FO4's gun slot; source bow/staff graph support remains separate.
        ("animation_type", N::U(w.animation_type.into())),
        ("weight", N::F(w.weight)),
        ("value", N::U(w.value.into())),
        ("damage_base", N::U(w.damage.into())),
        ("sound_level", N::U(w.sound_level.into())),
        ("sound_attack", key(s.attack)),
        ("sound_attack_2d", key(s.attack_2d)),
        ("sound_attack_loop", key(s.attack_loop)),
        ("sound_attack_fail", key(s.attack_fail)),
        ("sound_idle", key(s.idle)),
        ("sound_equip_sound", key(s.equip)),
        ("sound_unequip_sound", key(s.unequip)),
    ];
    for name in ["attack_delay", "unused", "damage_secondary", "animation_attack_seconds", "action_point_cost", "full_power_seconds", "min_power_per_shot"] {
        dnam.push((name, N::F(0.0)));
    }
    for name in ["sound_fast_equip_sound", "accuracy_bonus", "unknown_u8_30", "unknown_u8_31", "stagger", "unknown_u8_36", "unknown_u8_37", "unknown_u8_38", "unknown_u8_39"] {
        dnam.push((name, N::U(0)));
    }
    let fnam = [
        ("animation_fire_seconds", N::F(0.0)),
        ("rumble_left_motor_strength", N::F(w.rumble[0])),
        ("rumble_right_motor_strength", N::F(w.rumble[1])),
        ("rumble_duration", N::F(w.rumble[2])),
        ("projectiles", N::U(w.projectiles.into())),
        ("animation_reload_seconds", N::F(0.0)),
        ("bolt_anim_seconds_byte_1", N::U(0)),
        ("bolt_anim_seconds_byte_2", N::U(0)),
        ("bolt_anim_seconds_byte_3", N::U(0)),
        ("bolt_anim_seconds_byte_4", N::U(0)),
        ("sighted_transition_seconds", N::F(0.0)),
        ("override_projectile", N::U(0)),
        ("pattern", N::U(0)),
        ("rumble_peroid_ms", N::U(0)),
    ];
    // A source critical chance has no FO4 weapon field; the charge bonus stays FO4's.
    let crdt = [("crit_damage_mult", N::F(w.critical_damage_mult)), ("crit_charge_bonus", N::F(1.0)), ("crit_effect", key(w.critical_effect))];
    [fit_record(world, b"WEAP", b"DNAM", &dnam), fit_record(world, b"WEAP", b"FNAM", &fnam), fit_record(world, b"WEAP", b"CRDT", &crdt)]
}

/// The ammo's `DATA` (value, weight) and `DNAM`; `flags` are FO4 `AMMO.DNAM.flags`.
pub fn ammo(world: &World, value: u32, weight: f32, projectile: Option<FormKey>, flags: u8, damage: f32) -> [Part; 2] {
    [
        fit_record(world, b"AMMO", b"DATA", &[("value", N::U(value.into())), ("weight", N::F(weight))]),
        fit_record(
            world,
            b"AMMO",
            b"DNAM",
            &[
                ("projectile", key(projectile)),
                ("flags", N::U(flags.into())),
                ("unknown_u8_2", N::U(0)),
                ("unknown_u8_3", N::U(0)),
                ("unknown_u8_4", N::U(0)),
                ("damage", N::F(damage)),
                ("health", N::U(0)),
            ],
        ),
    ]
}
