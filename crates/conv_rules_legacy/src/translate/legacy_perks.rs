//! FO3/FNV perk behaviour FO4 has no direct entry point for, used by [`super::perk`]. [`adapt`] converts a source entry point
//! with no 1:1 FO4 row to an FO4 entry point, an FO4 ability spell or a generated runtime ability ([`Mode`]), or drops it as
//! obsolete or missing. [`whole_perk`] handles perks the source games implement in the engine (no entries); those with nothing
//! left to do leave the perk chart (`Playable` cleared). [`seed_runtime`] writes, per [`Mode`], a Script-archetype constant effect
//! running `B21_LotW_LegacyPerkEffect` and the ability spell carrying it ([`RUNTIME_SCRIPT_SOURCE`]).

use conv_core::plugin::Sub;
use conv_translate::default::Kind;
use conv_core::converter_ids::ConverterKey;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, Site, SiteKind};
use conv_translate::world::World;

use super::seed::Generated;
use super::Family;

/// Synthetic source plugin of the runtime abilities: local = the mode.
pub const RUNTIME_PLUGIN: &str = "B21_LegacyPerkRuntime.esm";
const RUNTIME_EFFECT_PLUGIN: &str = "B21_LegacyPerkRuntimeEffect.esm";
pub const RUNTIME_SCRIPT: &str = "B21_LotW_LegacyPerkEffect";
pub const REMOVE_ON_LOAD_ABILITY: &str = "B21_LegacyPerk_RemoveOnLoad";
pub const RUNTIME_SCRIPT_SOURCE: &str = include_str!("../../resources/papyrus/B21_LotW_LegacyPerkEffect.psc");

const AB_PERK_QUICK_HANDS: u32 = 0x127561;
const AB_PERK_ACTION_BOY_GIRL: u32 = 0x04D871;
const AB_PERK_LEAD_BELLY: u32 = 0x04C47E;
const AB_PERK_STRONG_BACK: u32 = 0x04B252;
const PERK_PARALYZE: u32 = 0x05240D;
const CHEM_TYPE_STIMPACK: u32 = 0x04C948;

pub const EP_MOD_SPELL_MAGNITUDE: u8 = 29;
const EP_MOD_INCOMING_WEAPON_DAMAGE: u8 = 36;
const EP_MOD_TARGET_DAMAGE_RESISTANCE: u8 = 37;
const EP_SET_RADS_TO_HEALTH_MULT: u8 = 101;
const EP_MOD_VATS_PLAYER_AP_ON_KILL_CHANCE: u8 = 107;
const EP_MOD_TERMINAL_LOCKOUT_TIME: u8 = 127;
const EP_MOD_CONE_OF_FIRE_MULT: u8 = 134;
const EP_VATS_APPLY_PARALYZING_PALM_SPELL: u8 = 155;
/// Applied on every hit of the owner's (Commando's stagger): owner, weapon and target tabs.
const EP_APPLY_COMBAT_HIT_SPELL: u8 = 51;
pub const FN_SET_VALUE: u8 = 1;
pub const FN_ADD_VALUE: u8 = 2;
pub const FN_MULTIPLY_VALUE: u8 = 3;
pub const FN_SELECT_SPELL: u8 = 10;
pub const EPFT_FLOAT: u8 = 1;
pub const EPFT_SPELL: u8 = 5;
pub const CF_SPELL_HAS_KEYWORD: u16 = 693;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Deep Sleep, Roughin' It: sleeping anywhere casts FO4's Well Rested.
    WellRestedOnSleep = 1,
    CureRadsOnSleep = 2,
    /// Mysterious Stranger, Miss Fortune: FO4's Mysterious Stranger perk while the perk is held.
    MysteriousStranger = 3,
    /// Long Haul: FO4's Strong Back rank 4 (fast travel while over-encumbered) while the perk is held.
    FastTravelEncumbered = 4,
    SpeedBoost = 5,
    /// Not a perk: an actor whose source script only removes it on load (a leveled list's "spawn nothing" row)
    /// carries this ability instead, since FO4 never binds a list member's script (`final_plugin::actor_records`).
    RemoveOnLoad = 6,
    /// Super Slam, And Stay Back: the spell a lucky hit casts on its target.
    KnockDown = 7,
}

pub const MODES: [Mode; 7] =
    [Mode::WellRestedOnSleep, Mode::CureRadsOnSleep, Mode::MysteriousStranger, Mode::FastTravelEncumbered, Mode::SpeedBoost, Mode::RemoveOnLoad, Mode::KnockDown];

impl Mode {
    fn editor_id(self) -> &'static str {
        match self {
            Mode::WellRestedOnSleep => "B21_LegacyPerk_WellRestedOnSleep",
            Mode::CureRadsOnSleep => "B21_LegacyPerk_CureRadsOnSleep",
            Mode::MysteriousStranger => "B21_LegacyPerk_MysteriousStranger",
            Mode::FastTravelEncumbered => "B21_LegacyPerk_FastTravelEncumbered",
            Mode::SpeedBoost => "B21_LegacyPerk_SpeedBoost",
            Mode::RemoveOnLoad => REMOVE_ON_LOAD_ABILITY,
            Mode::KnockDown => "B21_LegacyPerk_KnockDown",
        }
    }

    /// Cast on a hit's target, as Fallout4.esm `PerkFortuneFinderSpell`; the others are constant abilities.
    fn on_hit(self) -> bool {
        self == Mode::KnockDown
    }

    pub fn key(self, world: &World) -> Option<FormKey> {
        Some(FormKey { plugin: world.names.get(RUNTIME_PLUGIN)?, local: self as u32 })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Adapt {
    Rewrite { entry_point: u8, tabs: u8, function: u8, value: f32 },
    /// FNV damage threshold on the defender (an added DT) → FO4 incoming weapon damage × (1 - DT × 2%).
    IncomingDamageFromThreshold,
    Spell { entry_point: u8, tabs: u8, spell: u32 },
    Ability(u32),
    Runtime(Mode),
    /// The entry's chance (0 to 1) per hit of casting the mode's spell on the target.
    ChanceOnHit { entry_point: u8, tabs: u8, mode: Mode },
    /// Runs in B21_LegendsOfTheWasteland, which knows the perk by FormID: the perk stays, the entry goes.
    Companion,
    Obsolete(&'static str),
    Missing(&'static str),
}

pub const fn adapt(family: Family, source: u8) -> Option<Adapt> {
    let fnv = matches!(family, Family::Fnv);
    Some(match source {
        5 => Adapt::Missing("Adjust Range Penalty"),
        13 => Adapt::Obsolete("FO4 inventory use costs no AP"),
        14 | 16 => Adapt::Missing("FO4 has no disposition / assist entry point"),
        18 | 19 => Adapt::Missing("karma entry points (Fusion Framework owns karma)"),
        // Computer Whiz: FO4 Hacker rank 4's lockout removal.
        20 => Adapt::Rewrite { entry_point: EP_MOD_TERMINAL_LOCKOUT_TIME, tabs: 1, function: FN_SET_VALUE, value: 0.0 },
        // FO3 Lead Belly (drinking radiation).
        26 => Adapt::Ability(AB_PERK_LEAD_BELLY),
        28 => Adapt::Runtime(Mode::MysteriousStranger),
        // Paralyzing Palm: FO4 Iron Fist rank 5's VATS paralysis spell.
        29 => Adapt::Spell { entry_point: EP_VATS_APPLY_PARALYZING_PALM_SPELL, tabs: 3, spell: PERK_PARALYZE },
        30 => Adapt::Missing("Hacking Science Bonus (FO4 gates terminals by its own perks)"),
        // FO4 ignores broken locks already: its locks never break.
        32 => Adapt::Obsolete("FO4 locks never break"),
        // Grim Reaper's Sprint: FO4's own perk restores AP on a VATS kill with this entry point.
        35 => Adapt::Rewrite { entry_point: EP_MOD_VATS_PLAYER_AP_ON_KILL_CHANCE, tabs: 3, function: FN_ADD_VALUE, value: 999.0 },
        37 if fnv => Adapt::Ability(AB_PERK_QUICK_HANDS),
        38 | 46 | 69..=71 if fnv => Adapt::Companion,
        39 if fnv => Adapt::Ability(AB_PERK_ACTION_BOY_GIRL),
        41 if fnv => Adapt::Runtime(Mode::MysteriousStranger),
        42 if fnv => Adapt::Runtime(Mode::SpeedBoost),
        44 if fnv => Adapt::Ability(AB_PERK_LEAD_BELLY),
        45 if fnv => Adapt::Missing("Pip-Hacker"),
        47 if fnv => Adapt::Obsolete("FO4 always shows enemy health"),
        48 if fnv => Adapt::Obsolete("FO4 items have no condition to repair"),
        49 | 50 if fnv => Adapt::Missing("threat range"),
        51 if fnv => Adapt::Runtime(Mode::FastTravelEncumbered),
        52 if fnv => Adapt::ChanceOnHit { entry_point: EP_APPLY_COMBAT_HIT_SPELL, tabs: 3, mode: Mode::KnockDown },
        53 if fnv => Adapt::Obsolete("FO4 weapons have no Strength requirement and LotW applies none"),
        // Run 'n Gun: the moving-fire penalty is FO4's cone of fire.
        54 if fnv => Adapt::Rewrite { entry_point: EP_MOD_CONE_OF_FIRE_MULT, tabs: 2, function: FN_MULTIPLY_VALUE, value: 0.5 },
        // Pack Rat: FO4 weighs every item; Strong Back rank 1's carry weight instead.
        55 if fnv => Adapt::Ability(AB_PERK_STRONG_BACK),
        56 if fnv => Adapt::IncomingDamageFromThreshold,
        // Ignoring target DT (Piercing Strike, Shotgun Surgeon): FO4 Rifleman's target damage resistance cut.
        58 if fnv => Adapt::Rewrite { entry_point: EP_MOD_TARGET_DAMAGE_RESISTANCE, tabs: 3, function: FN_MULTIPLY_VALUE, value: 0.75 },
        60 if fnv => Adapt::Missing("chance for item on fire"),
        61..=66 if fnv => Adapt::Obsolete("FO4 has no unarmed special moves"),
        67 if fnv => Adapt::Missing("VATS helper chance"),
        68 if fnv => Adapt::Obsolete("FO4 items have no condition"),
        _ => return None,
    })
}

/// The script (B21_LegendsOfTheWasteland ships it) and its function that run a perk's activate choice, by EditorID.
pub const CHOICE_SCRIPT: &str = "B21_LotW_PerkChoices";

pub fn choice_function(editor_id: &str) -> Option<&'static str> {
    Some(match editor_id.to_ascii_lowercase().as_str() {
        "cannibal" => "Cannibal",
        "ghastlyscavenger" => "GhastlyScavenger",
        "cannibalchallengeperk" => "DineAndDash",
        "nvdlc02tribalwisdom" => "TribalWisdom",
        "mistersandman" => "MisterSandman",
        "roboticsexpert" | "nvdlc03x13robotcompliance" => "Deactivate",
        _ => return None,
    })
}

/// FO4 PERK `VMAD`: no scripts, and one [`CHOICE_SCRIPT`] fragment for the entries' `EPFB` 0.
pub fn choice_vmad(function: &str) -> Vec<u8> {
    let text = |s: &str| [&(s.len() as u16).to_le_bytes()[..], s.as_bytes()].concat();
    const FRAGMENTS_VERSION: u8 = 3;
    let script = text(CHOICE_SCRIPT);
    [
        &[6, 0, 2, 0, 0, 0, FRAGMENTS_VERSION][..],
        &script,
        &[0, 0, 0], // script flags, property count
        &[1, 0],    // fragments
        &[0, 0, 0, 0, 1],
        &script,
        &text(function),
    ]
    .concat()
}

/// FO4 incoming-damage multiplier for an added FNV damage threshold (`dt`): 2% per point, between 0.5 and 1.5.
pub fn incoming_damage_mult(dt: f32) -> f32 {
    (1.0 - dt * 0.02).clamp(0.5, 1.5)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WholePerk {
    /// Fast Metabolism: FO4 Medic's stimpak entry point at +20%.
    StimpakHealing,
    /// Rad Child: FO4 Ghoulish's radiation-to-health.
    RadsToHealth,
    Runtime(Mode),
    /// Leaves the perk chart: nothing FO4 or LotW can run.
    Unplayable(&'static str),
}

pub fn whole_perk(editor_id: &str) -> Option<WholePerk> {
    let is = |name: &str| editor_id.eq_ignore_ascii_case(name);
    Some(if is("FastMetabolism") {
        WholePerk::StimpakHealing
    } else if is("RadChild") {
        WholePerk::RadsToHealth
    } else if is("DLC03DeepSleep") || is("NVDLC04RoughinItPerk") {
        WholePerk::Runtime(Mode::WellRestedOnSleep)
    } else if is("NVDLC04IrradiatedBeautyPerk") {
        WholePerk::Runtime(Mode::CureRadsOnSleep)
    } else if is("Tag") {
        WholePerk::Unplayable("Tag! needs a fourth tag skill, which LotW's character API does not offer")
    } else {
        return None;
    })
}

pub fn fo4_condition(function: u16, param1: u32, value: f32) -> Vec<u8> {
    let mut d = Vec::with_capacity(32);
    d.extend_from_slice(&[0, 0, 0, 0]);
    d.extend_from_slice(&value.to_le_bytes());
    d.extend_from_slice(&function.to_le_bytes());
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(&param1.to_le_bytes());
    d.extend_from_slice(&0u32.to_le_bytes());
    d.extend_from_slice(&0u32.to_le_bytes()); // run on subject
    d.extend_from_slice(&0u32.to_le_bytes());
    d.extend_from_slice(&(-1i32).to_le_bytes());
    d
}

/// `GetRandomPercent <= percent`, a fresh roll each time the entry runs.
pub fn percent_chance(percent: f32) -> Vec<u8> {
    const GET_RANDOM_PERCENT: u16 = 77;
    const LESS_OR_EQUAL: u8 = 5 << 5;
    let mut row = fo4_condition(GET_RANDOM_PERCENT, 0, percent);
    row[0] = LESS_OR_EQUAL;
    row
}

pub fn stimpak_condition() -> (u8, Vec<u8>, u32) {
    (1, fo4_condition(CF_SPELL_HAS_KEYWORD, CHEM_TYPE_STIMPACK, 1.0), CHEM_TYPE_STIMPACK)
}

pub const STIMPAK_ENTRY: (u8, u8, u8, f32) = (EP_MOD_SPELL_MAGNITUDE, FN_MULTIPLY_VALUE, 3, 1.2);
pub const RADS_TO_HEALTH_ENTRY: (u8, u8, u8, f32) = (EP_SET_RADS_TO_HEALTH_MULT, FN_SET_VALUE, 1, 0.5);
pub const INCOMING_DAMAGE_ENTRY: (u8, u8) = (EP_MOD_INCOMING_WEAPON_DAMAGE, 3);

pub fn seed_runtime(world: &mut World, state: &mut MapperState) -> Vec<Generated> {
    let plugin = world.names.intern(RUNTIME_PLUGIN);
    let effect_plugin = world.names.intern(RUNTIME_EFFECT_PLUGIN);
    let mut mapper = Mapper { state, map: &mut world.mapper };
    let mut records = Vec::with_capacity(2 * MODES.len());
    for mode in MODES {
        let (effect_key, spell_key) = (ConverterKey::new("MGEF.legacy_perk", format_args!("{mode:?}")), ConverterKey::new("SPEL.legacy_perk", format_args!("{mode:?}")));
        let effect = mapper.allocate_keyed(FormKey { plugin: effect_plugin, local: mode as u32 }, &effect_key).unwrap_or_else(|error| panic!("converter id for {effect_key}: {error}"));
        let spell = mapper.allocate_keyed(FormKey { plugin, local: mode as u32 }, &spell_key).unwrap_or_else(|error| panic!("converter id for {spell_key}: {error}"));
        records.push(runtime_effect(effect, mode));
        records.push(runtime_ability(spell, mode, effect));
    }
    records
}

fn zstring(text: &str) -> Vec<u8> {
    let mut data = text.as_bytes().to_vec();
    data.push(0);
    data
}

pub fn script_vmad(script: &str, property: &str, value: i32) -> Vec<u8> {
    const PROPERTY_INT: u8 = 3;
    const PROPERTY_EDITED: u8 = 1;
    let mut d = Vec::new();
    d.extend_from_slice(&6i16.to_le_bytes());
    d.extend_from_slice(&2i16.to_le_bytes());
    d.extend_from_slice(&1u16.to_le_bytes());
    d.extend_from_slice(&(script.len() as u16).to_le_bytes());
    d.extend_from_slice(script.as_bytes());
    d.push(0);
    d.extend_from_slice(&1u16.to_le_bytes());
    d.extend_from_slice(&(property.len() as u16).to_le_bytes());
    d.extend_from_slice(property.as_bytes());
    d.extend_from_slice(&[PROPERTY_INT, PROPERTY_EDITED]);
    d.extend_from_slice(&value.to_le_bytes());
    d
}

/// FO4 MGEF `DATA` (152 bytes): Script archetype, hidden; a constant effect on self, or fire and forget on contact.
fn runtime_effect_data(on_hit: bool) -> Vec<u8> {
    const HIDE_IN_UI: u32 = 0x8000;
    const NO_DURATION: u32 = 0x200;
    const NO_AREA: u32 = 0x800;
    const ARCHETYPE_SCRIPT: u32 = 1;
    const SOUND_LEVEL_NORMAL: u32 = 1;
    let mut d = vec![0u8; 152];
    d[0..4].copy_from_slice(&(HIDE_IN_UI | NO_AREA | if on_hit { 0 } else { NO_DURATION }).to_le_bytes());
    d[80..84].copy_from_slice(&u32::from(on_hit).to_le_bytes());
    d[84..88].copy_from_slice(&u32::from(on_hit).to_le_bytes());
    d[64..68].copy_from_slice(&ARCHETYPE_SCRIPT.to_le_bytes());
    d[112..116].copy_from_slice(&1.0f32.to_le_bytes());
    d[140..144].copy_from_slice(&SOUND_LEVEL_NORMAL.to_le_bytes());
    d
}

fn runtime_effect(key: FormKey, mode: Mode) -> Generated {
    let subs = vec![
        Sub { sig: *b"EDID", data: zstring(&format!("{}Effect", mode.editor_id())) },
        Sub { sig: *b"VMAD", data: script_vmad(RUNTIME_SCRIPT, "Mode", mode as i32) },
        Sub { sig: *b"DATA", data: runtime_effect_data(mode.on_hit()) },
    ];
    Generated {
        trec: TRec { sig: *b"MGEF", key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites: Vec::new(), warnings: Vec::new() },
        kinds: vec![Kind::Str, Kind::Bytes, Kind::Bytes],
    }
}

fn runtime_ability(key: FormKey, mode: Mode, effect: FormKey) -> Generated {
    const SPELL_TYPE_ABILITY: u32 = 4;
    const MANUAL_COST: u32 = 1;
    let mut spit = Vec::with_capacity(36);
    let cast = u32::from(mode.on_hit());
    for v in if mode.on_hit() { [0; 3] } else { [0u32, MANUAL_COST, SPELL_TYPE_ABILITY] } {
        spit.extend_from_slice(&v.to_le_bytes());
    }
    spit.extend_from_slice(&0f32.to_le_bytes());
    spit.extend_from_slice(&cast.to_le_bytes());
    spit.extend_from_slice(&cast.to_le_bytes());
    spit.extend_from_slice(&0f32.to_le_bytes());
    spit.extend_from_slice(&0f32.to_le_bytes());
    spit.extend_from_slice(&0u32.to_le_bytes());
    let mut efit = Vec::with_capacity(12);
    efit.extend_from_slice(&1f32.to_le_bytes());
    efit.extend_from_slice(&0u32.to_le_bytes());
    // An effect over at once could end before its script starts.
    efit.extend_from_slice(&u32::from(mode.on_hit()).to_le_bytes());
    let subs = vec![
        Sub { sig: *b"EDID", data: zstring(mode.editor_id()) },
        Sub { sig: *b"OBND", data: vec![0; 12] },
        Sub { sig: *b"SPIT", data: spit },
        Sub { sig: *b"EFID", data: effect.local.to_le_bytes().to_vec() },
        Sub { sig: *b"EFIT", data: efit },
    ];
    let sites = vec![Site { sub: 3, off: 0, kind: SiteKind::FormRef(effect) }];
    Generated {
        trec: TRec { sig: *b"SPEL", key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites, warnings: Vec::new() },
        kinds: vec![Kind::Str, Kind::Bytes, Kind::Bytes, Kind::FormId, Kind::Bytes],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_points_without_a_row_adapt() {
        for family in [Family::Fnv, Family::Fo3] {
            assert_eq!(adapt(family, 20), Some(Adapt::Rewrite { entry_point: 127, tabs: 1, function: FN_SET_VALUE, value: 0.0 }));
            assert_eq!(adapt(family, 29), Some(Adapt::Spell { entry_point: 155, tabs: 3, spell: PERK_PARALYZE }));
            assert_eq!(adapt(family, 0), None);
        }
        assert_eq!(adapt(Family::Fnv, 55), Some(Adapt::Ability(AB_PERK_STRONG_BACK)));
        assert_eq!(adapt(Family::Fnv, 51), Some(Adapt::Runtime(Mode::FastTravelEncumbered)));
        assert_eq!(adapt(Family::Fo3, 55), None);
        assert!((incoming_damage_mult(3.0) - 0.94).abs() < 1e-6);
        assert!((incoming_damage_mult(-2.0) - 1.04).abs() < 1e-6);
        assert_eq!(incoming_damage_mult(40.0), 0.5);
        {
            assert_eq!(runtime_effect_data(false).len(), 152);
            assert_eq!(runtime_effect_data(true)[80..88], [1, 0, 0, 0, 1, 0, 0, 0]);
            let vmad = script_vmad(RUNTIME_SCRIPT, "Mode", 2);
            assert_eq!(&vmad[..6], &[6, 0, 2, 0, 1, 0]);
            assert_eq!(vmad.len(), 6 + 2 + RUNTIME_SCRIPT.len() + 1 + 2 + 2 + 4 + 2 + 4);
            assert_eq!(vmad[vmad.len() - 6..], [3, 1, 2, 0, 0, 0]);
            let g = runtime_ability(FormKey { plugin: 0, local: 0x900 }, Mode::CureRadsOnSleep, FormKey { plugin: 0, local: 0x800 });
            assert_eq!(g.trec.subs[2].data.len(), 36);
            assert_eq!(g.trec.sites[0].kind, SiteKind::FormRef(FormKey { plugin: 0, local: 0x800 }));
            for mode in MODES {
                assert!(RUNTIME_SCRIPT_SOURCE.contains(&format!("= {} AutoReadOnly", mode as i32)));
            }
            assert!(RUNTIME_SCRIPT_SOURCE.contains("Int Property Mode Auto Const"));
            assert_eq!(fo4_condition(693, CHEM_TYPE_STIMPACK, 1.0).len(), 32);
        }
    }

}
