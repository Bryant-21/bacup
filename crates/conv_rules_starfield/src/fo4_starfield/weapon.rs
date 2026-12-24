//! FO4 weapons as Starfield weapons: every FO4 WEAP, the AMMO they fire and those ammos' PROJ, let past the fo4:starfield
//! fence (`FO4_EXCLUDE_SIGNATURES` keeps WEAP/AMMO/OMOD/PROJ in `skip_records`), with the FO4 weapon OMODs and their
//! workbench recipes ([`super::omod`]); an OMOD or recipe that cannot convert drops with its reason ([`OMOD_SKIP`],
//! [`RECIPE_SKIP`]).
//!
//! `admit` lets the records past `skip_records`; `post` (after the mapper) rebuilds each one from a vanilla Starfield
//! record ([`template_for`], [`projectile_template`], [`SF_AMMO_TEMPLATE`]) the way `creature.rs` rebuilds the radroach:
//! - WEAP: EDID, OBND, FULL and DESC from FO4; MODL = MOD4 = the converted FO4 model (a modular weapon's base or dummy
//!   receiver with its connect points), whose OMOD parts are their own converted NIFs attached by the engine as Starfield
//!   attaches `Beowulf.nif`'s parts ([`WEAPON_BUILD`], [`WEAPON_PART`]). The template's object templates, `QUPA` and `INRD`
//!   drop; the FO4 `APPR` and converted object templates go in before `STOP`. Keywords: the template's minus its
//!   `Anim*`/`WeaponType*`/`ReticleType*` ones, plus the [`CLASS_KEYWORDS`] row of the FO4 weapon class, the FO4 type
//!   keywords both games share and the FO4 `ma_*` association keywords. Stats from FO4 `DNAM`/`FNAM`/`CRDT` go onto
//!   `WDMG`/`DAMA`/`WFIR`/`WRLO`/`WAM2`/`WGEN`/`WMEL`/`WCHG`/`WAIM`; `WAM2` names the converted FO4 ammo and its projectile.
//! - AMMO: `Ammo777mm` with the FO4 EDID, OBND, FULL, DESC, model, value/weight and short name. Starfield ammo has no
//!   projectile or damage: those live on the weapon.
//! - PROJ: a template per FO4 projectile kind, with the FO4 EDID, FULL and gravity, and the FO4 speed (units -> metres)
//!   for physical (missile/lobber) projectiles.
//!
//! Moving parts: Starfield drives weapon NIF nodes from the character's clips (`reload.af`, `Gun_FireSingle.af` in the
//! grip's folder) through `.af` name-hash tracks (CRC-32, zero init, no final xor, case-sensitive node name: `Magazine`,
//! `Magazine01`, `MiscA..`, `Trigger`). The clip set comes from the weapon's grip/`Anim*` keywords, so a converted weapon
//! plays the vanilla grip set's part motion on its same-named nodes; FO4's own `wpn*.hkx` part motion would need its own
//! clip folder.
//!
//! The template bytes keep their raw `Starfield.esm` FormIDs (valid because `Starfield.esm` is master 0, checked by
//! [`template`]) and each record goes out through [`creature::emit`] as a [`creature::Rebuilt`] report.

use conv_core::plugin::{Plugin, Rec, Sig};
use conv_rules_fo76::omod_weapons::omod_data;
use conv_rules_fo76::translate::fields::{Entry, put, take};
use conv_translate::driver::{Cand, Step};
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Decision, Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::relayout::fitted;
use super::{creature, omod};
use crate::translate::util::STARFIELD_METERS_TO_FO4_UNITS;

const STARFIELD_MASTER: &str = "Starfield.esm";

/// `Starfield.esm` weapon templates. Ecliptic, the knife and the thrown ones are whole-mesh weapons; the others are
/// modular, so only their record-level data (audio, impacts, aim, ammo counter graph) is used.
pub const SF_ECLIPTIC: u32 = 0x26_D96E; // OLD_Ecliptic: ballistic pistol/rifle
pub const SF_COACHMAN: u32 = 0x26_D96B; // shotgun
pub const SF_MICROGUN: u32 = 0x05_46CD; // heavy ballistic
pub const SF_ROCKETLAUNCHER: u32 = 0x26_D970; // launcher
pub const SF_SOLSTICE: u32 = 0x26_D961; // energy pistol
pub const SF_EQUINOX: u32 = 0x01_BC4F; // energy rifle / heavy / shotgun
pub const SF_COMBAT_KNIFE: u32 = 0x03_5A48; // one-handed melee, modelled unarmed
pub const SF_RESCUE_AXE: u32 = 0x04_F760; // two-handed melee (Starfield has only one-handed sets)
pub const SF_UNARMED: u32 = 0x00_01F4; // UnarmedHuman: melee/unarmed with no FO4 model (creature/robot attacks)
pub const SF_FRAG_GRENADE: u32 = 0x01_15EF;
pub const SF_FRAG_MINE: u32 = 0x04_A41A;
pub const SF_AMMO_TEMPLATE: u32 = 0x04_AD3E; // Ammo777mm

/// FO4 grenade/mine type keyword → the Starfield thrown weapon with the nearest effect; others are frag.
pub const GRENADE_TEMPLATES: &[(u32, u32)] = &[
    (0x21_A29F, 0x26_F180), // WeaponTypeMolotov → IncendiaryGrenade
    (0x21_968D, 0x26_D89E), // WeaponTypePlasmaGrenade → ParticleGrenade
    (0x21_968E, 0x26_D89E), // WeaponTypePulseGrenade → ParticleGrenade
];
pub const MINE_TEMPLATES: &[(u32, u32)] = &[
    (0x21_9686, 0x38_9F34), // WeaponTypeCryoMine → CryoMine
    (0x21_9687, 0x38_9F37), // WeaponTypePulseMine → TeslaMine
    (0x21_9689, 0x38_9F33), // WeaponTypePlasmaMine → InfernoMine
];

/// FO4 keywords that make a gun an energy weapon (WeaponTypeLaser/Plasma/AlienBlaster/GammaGun/LaserMusket/GatlingLaser,
/// AnimsLaserGripRifle); never on a gun also tagged [`FO4_BALLISTIC_KEYWORD`] (Far Harbor's harpoon gun carries
/// WeaponTypeGatlingLaser).
pub const FO4_ENERGY_KEYWORDS: &[u32] = &[0x09_2A84, 0x09_2A85, 0x16_968B, 0x22_5762, 0x22_6452, 0x22_575E, 0x09_9830];
/// WeaponTypeBallistic.
pub const FO4_BALLISTIC_KEYWORD: u32 = 0x09_2A86;

pub fn is_energy(keywords: &[u32]) -> bool {
    !keywords.contains(&FO4_BALLISTIC_KEYWORD) && FO4_ENERGY_KEYWORDS.iter().any(|k| keywords.contains(k))
}

pub const SF_BULLET_PROJECTILE: u32 = 0x00_481F; // RifleBulletProjectile
pub const SF_LASER_PROJECTILE: u32 = 0x1F_5DA0; // EquinoxLaserBeamProjectile
pub const SF_ROCKET_PROJECTILE: u32 = 0x04_9B54; // RocketlauncherProjectile
pub const SF_LOBBER_PROJECTILE: u32 = 0x0E_574E; // FragGrenadeProjectile

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Pistol,
    Rifle,
    Shotgun,
    Heavy,
    Launcher,
    Melee1H,
    Melee2H,
    Unarmed,
    Grenade,
    Mine,
}

impl Class {
    fn gun(self) -> bool {
        matches!(self, Class::Pistol | Class::Rifle | Class::Shotgun | Class::Heavy | Class::Launcher)
    }

    fn melee(self) -> bool {
        matches!(self, Class::Melee1H | Class::Melee2H | Class::Unarmed)
    }
}

/// FO4 `Fallout4.esm` keyword (on the WEAP or added by a default-build OMOD) → gun class; the first
/// row the weapon carries wins, an unmatched gun is a rifle.
pub const FO4_GUN_KEYWORDS: &[(u32, Class)] = &[
    (0x22_575B, Class::Launcher), // WeaponTypeMissileLauncher
    (0x22_575C, Class::Launcher), // WeaponTypeFatman
    (0x0A_A937, Class::Launcher), // AnimsGripShoulderFired
    (0x22_575D, Class::Heavy),    // WeaponTypeMinigun
    (0x22_575E, Class::Heavy),    // WeaponTypeGatlingLaser
    (0x22_5760, Class::Heavy),    // WeaponTypeFlamer
    (0x04_A0A3, Class::Heavy),    // WeaponTypeHeavyGun
    (0x22_6454, Class::Shotgun),  // WeaponTypeShotgun
    (0x04_A0A0, Class::Pistol),   // WeaponTypePistol
    (0x01_F948, Class::Pistol),   // AnimsGripPistol
    (0x04_A0A1, Class::Rifle),    // WeaponTypeRifle
    (0x01_F947, Class::Rifle),    // AnimsGripRifleAssault
    (0x04_64EF, Class::Rifle),    // AnimsGripRifleStraight
];

/// FO4 type keywords whose `Starfield.esm` FormID is the same keyword (WeaponTypeBallistic,
/// WeaponTypeLaser, WeaponTypeAutomatic): carried as they are.
const SHARED_KEYWORDS: &[u32] = &[FO4_BALLISTIC_KEYWORD, 0x09_2A84, 0x04_A0A2];

/// Starfield grip/type/reticle/display keywords per class (`Starfield.esm` locals), following the vanilla weapon of the
/// class. Starfield has no two-handed melee animation set: 2H takes the one-handed sword set.
pub const CLASS_KEYWORDS: &[(Class, &[u32])] = &[
    (Class::Pistol, &[0x00_E6C5, 0x04_A0A0, 0x02_B714, 0x02_459D, 0x28_11CA]), // AnimGripPistol WeaponTypePistol WeaponTypeRanged ReticleTypePistol WeaponTypeDisplay_Pistol
    (Class::Rifle, &[0x01_5EAD, 0x04_A0A1, 0x02_B714, 0x02_459E, 0x28_11CC]), // AnimGripExtended WeaponTypeRifle … ReticleTypeRifle WeaponTypeDisplay_Rifle
    (Class::Shotgun, &[0x01_5EAD, 0x22_6454, 0x02_B714, 0x02_459F, 0x28_11CE]), // AnimGripExtended WeaponTypeShotgun … ReticleTypeShotgun WeaponTypeDisplay_Shotgun
    (Class::Heavy, &[0x01_6759, 0x04_A0A3, 0x02_B714, 0x02_459F, 0x28_11CF]), // AnimGripHeavy WeaponTypeHeavyGun … ReticleTypeShotgun WeaponTypeDisplay_Heavy
    (Class::Launcher, &[0x01_EC33, 0x04_C922, 0x02_B714, 0x02_459E, 0x28_11CF]), // AnimGripExtendedVertical WeaponTypeExplosive … ReticleTypeRifle WeaponTypeDisplay_Heavy
    (Class::Melee1H, &[0x00_B0A1, 0x01_43AA, 0x04_A0A4, 0x02_45A3, 0x28_11D0]), // AnimKnife AnimOneHanded WeaponTypeMelee1H ReticleTypeUnarmed WeaponTypeDisplay_Melee
    (Class::Melee2H, &[0x04_0DD3, 0x01_43AA, 0x04_A0A5, 0x02_45A3, 0x28_11D0]), // AnimSword AnimOneHanded WeaponTypeMelee2H ReticleTypeUnarmed WeaponTypeDisplay_Melee
    (Class::Unarmed, &[0x02_405E, 0x05_240E, 0x02_45A3]),                     // AnimUnarmed WeaponTypeUnarmed ReticleTypeUnarmed
    (Class::Grenade, &[0x01_2345, 0x04_C922, 0x04_A0A6]),                     // AnimGrenade WeaponTypeExplosive WeaponTypeThrown
    (Class::Mine, &[0x0E_56C4, 0x04_C922, 0x10_C414]),                        // AnimMine WeaponTypeExplosive WeaponTypeMine
];

/// Starfield / FO4 `(damage, value, weight)` of a weapon class: vanilla median over median. Starfield: player weapons by
/// `WGEN` type and WeaponType keyword, energy = a `dtEnergy` damage row, damage = `WDMG` base + typed amounts. FO4:
/// `Fallout4.esm` + DLC weapons with a model, by [`classify`]. Zero values are left out (FO4 modular bases carry value 0;
/// their OMODs add it). Thrown damage stays: it lives on the explosion.
pub fn stat_scale(class: Class, energy: bool) -> [f32; 3] {
    match class {
        _ if energy => [27.0 / 27.0, 3075.0 / 60.0, 4.0 / 3.0],
        Class::Pistol => [16.0 / 25.0, 2063.0 / 85.0, 0.85 / 3.0],
        Class::Rifle => [20.0 / 32.0, 3724.0 / 100.0, 3.0 / 6.0],
        Class::Shotgun => [65.0 / 50.0, 4590.0 / 65.0, 3.6 / 7.0],
        Class::Heavy | Class::Launcher => [50.0 / 33.0, 12290.0 / 300.0, 11.4 / 19.0],
        Class::Melee1H | Class::Melee2H | Class::Unarmed => [28.0 / 16.0, 1220.0 / 30.0, 1.8 / 3.0],
        Class::Grenade | Class::Mine => [1.0, 510.0 / 50.0, 0.4 / 0.5],
    }
}

/// Starfield / FO4 ammo value: median 32 credits over 2 caps. Weight stays: FO4 ammo weighs 0 or a few
/// hundredths (survival), like Starfield's (`Ammo777mm` 0.003).
pub const AMMO_VALUE_SCALE: f32 = 32.0 / 2.0;

/// FO4 damage type (EditorID) -> the `Starfield.esm` damage type vanilla weapons of that kind carry. No vanilla weapon
/// deals cold or poison, so those take their namesakes `Stim_dt_freezing` and `dtToxic`. FO4 radiation has no Starfield
/// damage type (it is an actor value there) and drops. Keyed by EditorID so the merged DLC masters resolve the same way;
/// the shared mapper takes the same rows ([`damage_type_mappings`]).
pub const DAMAGE_TYPES: &[(&str, u32)] = &[
    ("dtPhysical", 0x20_8DCD),
    ("dtEnergy", 0x06_0A81),
    ("dtElectrical", 0x06_0A81),
    ("dtFire", 0x1E_08EA),
    ("dtCryo", 0x1E_08BC),
    ("dtPoison", 0x00_0B79),
];

/// Ecliptic carries no projectile: pistol/rifle guns without a converted FO4 ammo get a vanilla
/// (ammo, ammo leveled list, projectile); every other template keeps its own `WAM2`.
pub const CLASS_AMMO: &[(Class, [u32; 3])] = &[
    (Class::Pistol, [0x04_AD3E, 0x00_E843, 0x06_218A]), // Ammo777mm, LLW_Ammo_Eon, PistolBulletProjectile
    (Class::Rifle, [0x04_AD3E, 0x00_E844, 0x00_481F]),  // Ammo777mm, Grendel's list, RifleBulletProjectile
];

#[derive(Clone, Debug)]
pub struct WeaponBuild {
    pub edid: String,
    pub raw: u32,
    pub base: String,
    /// Part model paths of the default object template's OMODs, in include order.
    pub parts: Vec<String>,
    /// Keywords the default OMODs add (property 31, add).
    pub keywords: Vec<u32>,
    /// Every OMOD the default build reads (its includes too).
    pub omods: Vec<u32>,
}

impl WeaponBuild {
    /// The converted model the WEAP points at: the FO4 base model (the parts attach in game).
    pub fn model(&self) -> String {
        self.base.clone()
    }
}

pub(super) fn zstr(data: &[u8]) -> String {
    String::from_utf8_lossy(data.strip_suffix(&[0]).unwrap_or(data)).into_owned()
}

pub(super) fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

pub fn u32s(data: &[u8]) -> Vec<u32> {
    data.as_chunks::<4>().0.iter().map(|k| u32::from_le_bytes(*k)).collect()
}

fn f32_at(data: &[u8], at: usize) -> Option<f32> {
    u32_at(data, at).map(f32::from_bits)
}

const OBTS_HEADER: usize = 16;
const OBTS_KEYWORD_COUNT: usize = 15;
const OBTS_DEFAULT: usize = 14;
const OBTS_INCLUDE_ROW: usize = 7;
const PROPERTY_KEYWORDS: u16 = 31;
const FUNCTION_ADD: u8 = 2;

pub(super) fn default_template_mods(weap: &Rec) -> Vec<u32> {
    let Some(obts) = weap.subs.iter().find(|s| s.sig == *b"OBTS" && s.data.get(OBTS_DEFAULT) == Some(&1)) else { return Vec::new() };
    let d = &obts.data;
    let (Some(count), Some(&keywords)) = (u32_at(d, 0), d.get(OBTS_KEYWORD_COUNT)) else { return Vec::new() };
    let start = OBTS_HEADER + usize::from(keywords) * 4 + 2;
    (0..count as usize).filter_map(|i| u32_at(d, start + i * OBTS_INCLUDE_ROW)).collect()
}

/// The default build of one WEAP: its default OMODs (and the OMODs they include) in order.
pub fn default_build(source: &Plugin, raw: u32) -> Option<WeaponBuild> {
    let weap = source.read(raw)?;
    let mut build = WeaponBuild {
        edid: zstr(weap.first(b"EDID")?),
        raw,
        base: weap.first(b"MODL").map(zstr).unwrap_or_default(),
        parts: Vec::new(),
        keywords: Vec::new(),
        omods: Vec::new(),
    };
    let mut queue = default_template_mods(&weap);
    let mut seen = FxHashSet::default();
    while let Some(id) = (!queue.is_empty()).then(|| queue.remove(0)) {
        if !seen.insert(id) {
            continue;
        }
        let Some(omod) = source.read(id) else { continue };
        build.omods.push(id);
        if let Some(path) = omod.first(b"MODL").map(zstr).filter(|p| !p.is_empty()) {
            build.parts.push(path);
        }
        let Some(data) = omod.first(b"DATA") else { continue };
        if let Some(layout) = omod_data::layout(data) {
            let rows = &data[layout.includes_start..layout.includes_end];
            queue.extend(rows.as_chunks::<{ omod_data::INCLUDE_ROW_LEN }>().0.iter().filter_map(|row| u32_at(row, 0)));
        }
        build.keywords.extend(omod_data::property_rows(data).into_iter().filter(|r| r.property == PROPERTY_KEYWORDS && r.function == FUNCTION_ADD).map(|r| r.value1));
    }
    Some(build)
}

pub fn admitted_builds(source: &Plugin) -> Vec<WeaponBuild> {
    source.form_ids(b"WEAP").iter().filter_map(|raw| default_build(source, *raw)).collect()
}

/// FO4 `DNAM` animation type (@54) + keywords → class.
pub fn classify(dnam: &[u8], keywords: &[u32]) -> Class {
    match dnam.get(54) {
        Some(0) => Class::Unarmed,
        Some(1..=4) => Class::Melee1H,
        Some(5 | 6) => Class::Melee2H,
        Some(10) => Class::Grenade,
        Some(11) => Class::Mine,
        _ => FO4_GUN_KEYWORDS.iter().find(|(k, _)| keywords.contains(k)).map_or(Class::Rifle, |(_, c)| *c),
    }
}

/// The NIF node the class's grip reload (`CLASS_KEYWORDS` grip) moves as the magazine:
/// `grippistol` `Magazine`, `gripextended` `Magazine01`, `gripheavy` `Magazine02`.
pub fn magazine_node(class: Class) -> &'static str {
    match class {
        Class::Rifle | Class::Shotgun => "Magazine01",
        Class::Heavy => "Magazine02",
        _ => "Magazine",
    }
}

/// The `Starfield.esm` weapon a FO4 weapon is rebuilt on (see the `SF_*` constants).
pub fn template_for(class: Class, energy: bool, keywords: &[u32], has_model: bool) -> u32 {
    let by_keyword = |rows: &[(u32, u32)], default: u32| rows.iter().find(|(k, _)| keywords.contains(k)).map_or(default, |(_, t)| *t);
    match class {
        Class::Grenade => by_keyword(GRENADE_TEMPLATES, SF_FRAG_GRENADE),
        Class::Mine => by_keyword(MINE_TEMPLATES, SF_FRAG_MINE),
        _ if class.melee() && !has_model => SF_UNARMED,
        Class::Melee1H | Class::Unarmed => SF_COMBAT_KNIFE,
        Class::Melee2H => SF_RESCUE_AXE,
        Class::Launcher => SF_ROCKETLAUNCHER,
        Class::Pistol if energy => SF_SOLSTICE,
        _ if energy => SF_EQUINOX,
        Class::Shotgun => SF_COACHMAN,
        Class::Heavy => SF_MICROGUN,
        Class::Pistol | Class::Rifle => SF_ECLIPTIC,
    }
}

const FO4_PROJ_EXPLOSION: u16 = 0x2;
const FO4_PROJ_MISSILE: u16 = 0x1;
const FO4_PROJ_LOBBER: u16 = 0x2;

/// FO4 PROJ `DNAM` (flags u16 @0, type u16 @2, explosion @32) + whether an energy weapon fires it →
/// the `Starfield.esm` projectile it is rebuilt on.
pub fn projectile_template(dnam: &[u8], energy: bool) -> u32 {
    let (flags, kind) = (u16_at(dnam, 0).unwrap_or(0), u16_at(dnam, 2).unwrap_or(0));
    let explodes = flags & FO4_PROJ_EXPLOSION != 0 && u32_at(dnam, 32).is_some_and(|e| e != 0);
    match () {
        _ if explodes && kind == FO4_PROJ_LOBBER => SF_LOBBER_PROJECTILE,
        _ if explodes => SF_ROCKET_PROJECTILE,
        _ if energy => SF_LASER_PROJECTILE,
        _ => SF_BULLET_PROJECTILE,
    }
}

/// Decision kind of a dropped FO4 weapon OMOD (message `<attach point>: <reason>`).
pub const OMOD_SKIP: &str = "fo4_weapon_omod";
pub const OMOD_NO_ATTACH_POINT: &str = "attach point is no keyword";
pub const OMOD_UNREADABLE: &str = "DATA does not parse as a FO4 weapon OMOD";
/// Decision kind of FO4 property ids a converted OMOD or object template dropped (message: ids).
pub const OMOD_PROPERTIES_DROPPED: &str = "fo4_weapon_omod_properties_dropped";
/// Decision kind of a dropped FO4 weapon-mod recipe (message: attach point).
pub const RECIPE_SKIP: &str = "fo4_weapon_mod_recipe";
pub const SF_OMOD_TEMPLATE: u32 = 0x06_A411; // mod_Solstice_Barrel_Standard

/// Decision kind the asset planner turns into a `starfield_meshes` weapon entry (JSON message
/// `{model, base, parts, magazine}`, FO4 paths without the `meshes/` prefix): the base model
/// written at `model`, its default-build `parts` giving it collision and projectile origin.
pub const WEAPON_BUILD: &str = "starfield_weapon_build";
/// Decision kind of a converted OMOD's part NIF (`{model, magazine}`), queued the same way.
pub const WEAPON_PART: &str = "starfield_weapon_part";

struct Plan {
    class: Class,
    template: u32,
    model: String,
    base: String,
    parts: Vec<String>,
    shared: Vec<u32>,
    ammo: Option<FormKey>,
    projectile: Option<FormKey>,
    dnam: Vec<u8>,
    fnam: Vec<u8>,
    crdt: Vec<u8>,
    dama: Vec<u8>,
    /// FO4 `APPR` attach-parent slots as `Starfield.esm` keywords.
    appr: Option<Entry>,
    naming: Option<Entry>,
    /// The FO4 object-template block (`OBTE`, then `OBTF`/`OBTS` rows) converted; `STOP` follows.
    templates: Vec<Entry>,
    /// FO4 `ma_*` keywords: the OMODs' `MNAM` targets, carried so the workbench pairs them.
    mod_keywords: Vec<FormKey>,
    stats: [f32; 3],
}

struct OmodPlan {
    data: Entry,
    target: Option<FormKey>,
    attach_point: String,
    model: Option<String>,
    /// The magazine node of the first weapon whose `ma_*` keyword the OMOD targets.
    magazine: &'static str,
    dropped: Vec<u16>,
    /// FO4 PROJs and AMMOs its rows name: admitted with the energy of the weapons it fits.
    projectiles: Vec<u32>,
    ammo: Vec<u32>,
    energy: bool,
}

/// FO4 `DAMA` rows (damage type, amount u32) → Starfield rows (damage type, amount u32, curve 0):
/// each type through `damage_type` (a FO4 type without one drops), amounts times `scale`, rows of
/// the same Starfield type summed.
pub fn starfield_dama(fo4: &[u8], damage_type: impl Fn(u32) -> Option<u32>, scale: f32) -> Vec<u8> {
    let mut rows: Vec<(u32, u32)> = Vec::new();
    for row in fo4.as_chunks::<8>().0 {
        let Some(sf) = damage_type(u32::from_le_bytes(row[..4].try_into().unwrap())) else { continue };
        let amount = (u32::from_le_bytes(row[4..].try_into().unwrap()) as f32 * scale).round() as u32;
        match rows.iter_mut().find(|(t, _)| *t == sf) {
            Some((_, a)) => *a += amount,
            None => rows.push((sf, amount)),
        }
    }
    rows.iter().flat_map(|(t, a)| [t.to_le_bytes(), a.to_le_bytes(), [0; 4]].concat()).collect()
}

enum Role {
    Weapon(Box<Plan>),
    /// The FO4 `DATA` (value u32, weight f32: the Starfield layout too).
    Ammo { data: Vec<u8> },
    /// FO4 gravity, and the speed (units/s) of a physical (missile/lobber) projectile.
    Projectile { template: u32, gravity: Option<f32>, speed: Option<f32> },
    Omod(Box<OmodPlan>),
    OmodSkip(String),
    Recipe { raw: u32, category: u32, omod: FormKey },
    RecipeSkip(String),
}

pub(super) fn keyword_name(source: &Plugin, raw: u32) -> String {
    source.read(raw).and_then(|k| k.first(b"EDID").map(zstr)).unwrap_or_else(|| format!("{raw:08X}"))
}

/// The `Starfield.esm` local of the keyword with the FO4 keyword's EditorID at the same FormID.
fn starfield_keyword(world: &World, raw: u32) -> Option<u32> {
    let local = raw & 0x00FF_FFFF;
    let fo4 = world.source.read(raw).filter(|k| k.sig == *b"KYWD")?.first(b"EDID").map(zstr)?;
    let sf = template(world, local).filter(|k| k.sig == *b"KYWD")?.first(b"EDID").map(zstr)?;
    fo4.eq_ignore_ascii_case(&sf).then_some(local)
}

pub(super) fn source_keyword(world: &World, raw: u32) -> Option<FormKey> {
    world.source.read(raw).filter(|k| k.sig == *b"KYWD").and_then(|_| world.source_key(raw))
}

/// The `Starfield.esm` damage type local a FO4 damage type maps to ([`DAMAGE_TYPES`]).
fn starfield_damage_type(world: &World, raw: u32) -> Option<u32> {
    let edid = world.source.read(raw).filter(|r| r.sig == *b"DMGT")?.first(b"EDID").map(zstr)?;
    let (_, local) = DAMAGE_TYPES.iter().find(|(e, _)| e.eq_ignore_ascii_case(&edid))?;
    template(world, *local).filter(|r| r.sig == *b"DMGT").map(|_| *local)
}

/// Every FO4 damage type with a [`DAMAGE_TYPES`] row → its `Starfield.esm` damage type, for the
/// shared mapper: every record naming a FO4 damage type then points at the vanilla one.
pub fn damage_type_mappings(world: &World) -> Vec<(FormKey, FormKey)> {
    let Some(plugin) = world.masters.first().filter(|m| m.name.eq_ignore_ascii_case(STARFIELD_MASTER)).and_then(|m| world.names.get(&m.name)) else { return Vec::new() };
    world.source.form_ids(b"DMGT").iter().filter_map(|raw| Some((world.source_key(*raw)?, FormKey { plugin, local: starfield_damage_type(world, *raw)? }))).collect()
}

/// A gun's class and whether it is an energy weapon, from its record and default build.
fn kind(source: &Plugin, build: &WeaponBuild) -> Option<(Vec<u32>, Class, bool)> {
    let rec = source.read(build.raw)?;
    let mut keywords: Vec<u32> = u32s(rec.first(b"KWDA").unwrap_or_default());
    keywords.extend(&build.keywords);
    let class = classify(rec.first(b"DNAM").unwrap_or_default(), &keywords);
    let energy = class.gun() && is_energy(&keywords);
    Some((keywords, class, energy))
}

/// FO4 `ma_*` keyword → the class and energy of the first weapon carrying it (the weapons an OMOD
/// targeting it fits).
fn mod_kinds(source: &Plugin, builds: &[WeaponBuild]) -> FxHashMap<u32, (Class, bool)> {
    let mut out = FxHashMap::default();
    for build in builds {
        let (Some(rec), Some((_, class, energy))) = (source.read(build.raw), kind(source, build)) else { continue };
        for k in u32s(rec.first(b"KWDA").unwrap_or_default()) {
            if keyword_name(source, k).starts_with("ma_") {
                out.entry(k).or_insert((class, energy));
            }
        }
    }
    out
}

/// A source record of `sig` → its key: the converted record an OMOD form property points at
/// ([`omod::FORM_PROPERTIES`]; a PROJ named there is admitted by `roles`).
fn source_form(world: &World, raw: u32, sig: [u8; 4]) -> Option<FormKey> {
    world.source.read(raw).filter(|r| r.sig == sig).and_then(|_| world.source_key(raw))
}

/// The FO4 weapon OMODs that convert (attach point known to Starfield) and every other one's skip;
/// each takes the class of the weapons its `MNAM` keyword fits ([`mod_kinds`]), else a rifle's.
fn omod_roles(world: &World, roles: &mut FxHashMap<FormKey, Role>, kinds: &FxHashMap<u32, (Class, bool)>) {
    let source = &world.source;
    let mut convertible: FxHashMap<u32, FormKey> = FxHashMap::default();
    let mut weapon_omods = Vec::new();
    for raw in source.form_ids(b"OMOD") {
        let Some(rec) = source.read(*raw) else { continue };
        let Some(data) = rec.first(b"DATA") else { continue };
        if omod_data::form_type(data) != Some(u32::from_le_bytes(*b"WEAP")) {
            continue;
        }
        let Some(key) = world.source_key(*raw) else { continue };
        let ap = u32_at(data, 16).unwrap_or(0);
        let name = if ap == 0 { "none".to_string() } else { keyword_name(source, ap) };
        if ap == 0 || source_keyword(world, ap).is_some() {
            convertible.insert(*raw, key);
            weapon_omods.push((*raw, key, rec, name));
        } else {
            roles.insert(key, Role::OmodSkip(format!("{name}: {OMOD_NO_ATTACH_POINT}")));
        }
    }
    let omod = |raw: u32| convertible.get(&raw).copied();
    for (_, key, rec, attach_point) in weapon_omods {
        let (class, energy) = rec.first(b"MNAM").and_then(|m| u32_at(m, 0)).and_then(|k| kinds.get(&k)).copied().unwrap_or((Class::Rifle, false));
        let Some(converted) = rec.first(b"DATA").and_then(|d| with_mod_rules(world, &omod::WEAPON, &omod, stat_scale(class, energy), |cx| omod::data(d, cx))) else {
            roles.insert(key, Role::OmodSkip(format!("{attach_point}: {OMOD_UNREADABLE}")));
            continue;
        };
        let mut data = Entry::bytes(b"DATA", &converted.bytes);
        data.sites = converted.sites;
        let target = rec.first(b"MNAM").and_then(|m| u32_at(m, 0)).and_then(|k| world.source_key(k));
        let model = rec.first(b"MODL").map(zstr).filter(|m| !m.is_empty());
        roles.insert(key, Role::Omod(Box::new(OmodPlan { data, target, attach_point, model, magazine: magazine_node(class), dropped: converted.dropped, projectiles: converted.projectiles, ammo: converted.ammo, energy })));
    }
    for raw in source.form_ids(b"COBJ") {
        let Some(rec) = source.read(*raw) else { continue };
        let Some(made) = rec.first(b"CNAM").and_then(|c| u32_at(c, 0)) else { continue };
        let (Some(key), Some(omod)) = (world.source_key(*raw), convertible.get(&made).copied()) else { continue };
        let ap = source.read(made).and_then(|o| o.first(b"DATA").and_then(|d| u32_at(d, 16))).map(|k| keyword_name(source, k)).unwrap_or_default();
        let category = omod::BENCH_CATEGORIES.iter().find(|(name, _)| name.eq_ignore_ascii_case(&ap)).map_or(omod::BENCH_CATEGORY, |(_, category)| *category);
        // A recipe for a mod that drops would point `CNAM` at a record the output never gets.
        let converts = matches!(roles.get(&omod), Some(Role::Omod(_)));
        let role = if converts { Role::Recipe { raw: *raw, category, omod } } else { Role::RecipeSkip(format!("{ap}: its OMOD does not convert")) };
        roles.insert(key, role);
    }
}

/// Runs `convert` with how `world` resolves what an OMOD names.
pub(super) fn with_mod_rules<R>(world: &World, target: &omod::Target, convertible: &dyn Fn(u32) -> Option<FormKey>, stats: [f32; 3], convert: impl FnOnce(&omod::Ctx) -> R) -> R {
    convert(&omod::Ctx {
        target,
        keyword: &|k| starfield_keyword(world, k),
        damage_type: &|t| starfield_damage_type(world, t),
        omod: convertible,
        source_keyword: &|k| source_keyword(world, k),
        form: &|raw, sig| source_form(world, raw, sig),
        units_per_metre: STARFIELD_METERS_TO_FO4_UNITS,
        stats,
    })
}

/// The record's `INRD`: the rules that name it after the mods it carries.
pub(super) fn naming_rules(world: &World, rec: &Rec) -> Option<Entry> {
    Some(Entry::fk(b"INRD", world.source_key(u32_at(rec.first(b"INRD")?, 0)?)?))
}

/// `pre`: an INNR's `UNAM` is a form type, numbered five higher in Starfield (weapon 43 → 48, armor 29 → 34). Its counts
/// (`VNAM`) and priorities (`YNAM`) are wider than the schema says.
pub fn naming_target(_: &World, c: &mut Cand) -> Outcome {
    if c.source_sig == *b"INNR" {
        let mut entries = take(c);
        for e in &mut entries {
            match (&e.sig, u32_at(&e.data, 0)) {
                (b"UNAM", Some(kind)) => e.data = (kind + 5).to_le_bytes().to_vec(),
                (b"VNAM" | b"YNAM", _) => *e = fitted(&e.sig, std::mem::take(&mut e.data)),
                _ => {}
            }
        }
        put(c, entries);
    }
    Outcome::KEEP
}

/// The record's `APPR`.
pub(super) fn attach_points(world: &World, rec: &Rec) -> Option<Entry> {
    let slots = u32s(rec.first(b"APPR")?);
    let (rows, sites) = with_mod_rules(world, &omod::WEAPON, &|_| None, [1.0; 3], |cx| omod::attach_rows(slots.into_iter(), cx, 0));
    let mut e = Entry::bytes(b"APPR", &rows.iter().flat_map(|k| k.to_le_bytes()).collect::<Vec<u8>>());
    e.sites = sites;
    (!rows.is_empty()).then_some(e)
}

/// The FO4 object-template block of a WEAP or ARMO (`OBTE` .. before `STOP`) converted at the weapon's stat
/// scale, and the projectiles and ammo it names. Template names (`FULL` after `OBTF`) drop: their FO4
/// string ids mean nothing in the output.
pub(super) fn object_templates(world: &World, target: &omod::Target, weap: &Rec, convertible: &dyn Fn(u32) -> Option<FormKey>, stats: [f32; 3]) -> (Vec<Entry>, Vec<u32>, Vec<u32>) {
    let mut out = Vec::new();
    let mut projectiles = Vec::new();
    let mut ammo = Vec::new();
    for sub in weap.subs.iter().skip_while(|s| s.sig != *b"OBTE").take_while(|s| s.sig != *b"STOP") {
        match &sub.sig {
            b"OBTE" | b"OBTF" => out.push(Entry::bytes(&sub.sig, &sub.data)),
            b"OBTS" => {
                let Some((bytes, sites, fired, loaded)) = with_mod_rules(world, target, convertible, stats, |cx| omod::obts(&sub.data, cx)) else { continue };
                projectiles.extend(fired);
                ammo.extend(loaded);
                let mut e = Entry::bytes(b"OBTS", &bytes);
                e.sites = sites;
                out.push(e);
            }
            _ => {}
        }
    }
    let count = out.iter().filter(|e| e.is(b"OBTS")).count() as u32;
    if let Some(e) = out.iter_mut().find(|e| e.is(b"OBTE")) {
        *e = Entry::bytes(b"OBTE", &count.to_le_bytes());
    }
    (out, projectiles, ammo)
}

/// Admitted weapons, ammo, projectiles, OMODs and recipes, and every skipped OMOD's reason.
fn roles(world: &World) -> FxHashMap<FormKey, Role> {
    let source = &world.source;
    let mut roles: FxHashMap<FormKey, Role> = FxHashMap::default();
    let builds = admitted_builds(source);
    omod_roles(world, &mut roles, &mod_kinds(source, &builds));
    let converted: FxHashMap<u32, FormKey> = source
        .form_ids(b"OMOD")
        .iter()
        .filter_map(|raw| Some((*raw, world.source_key(*raw)?)))
        .filter(|(_, k)| matches!(roles.get(k), Some(Role::Omod(_))))
        .collect();
    let convertible = |raw: u32| converted.get(&raw).copied();
    let mut fired: Vec<(u32, bool)> = Vec::new();
    let mut loaded: Vec<(u32, bool)> = Vec::new();
    for build in &builds {
        let (Some(rec), Some((keywords, class, energy))) = (source.read(build.raw), kind(source, build)) else { continue };
        let raw_of = |sig: &Sig| rec.first(sig).unwrap_or_default().to_vec();
        let dnam = raw_of(b"DNAM");
        let ammo_raw = u32_at(&dnam, 0).filter(|r| *r != 0 && class.gun());
        let ammo = ammo_raw.filter(|r| source.read(*r).is_some_and(|a| a.sig == *b"AMMO"));
        let projectile = ammo.and_then(|a| ammo_projectile(source, a));
        loaded.extend(ammo.map(|a| (a, energy)));
        let model = build.model();
        let stats = stat_scale(class, energy);
        let (templates, overrides, swaps) = object_templates(world, &omod::WEAPON, &rec, &convertible, stats);
        fired.extend(overrides.into_iter().map(|p| (p, energy)));
        loaded.extend(swaps.into_iter().map(|a| (a, energy)));
        let fo4_keywords = u32s(rec.first(b"KWDA").unwrap_or_default());
        let plan = Plan {
            appr: attach_points(world, &rec),
            naming: naming_rules(world, &rec),
            templates,
            mod_keywords: fo4_keywords.iter().filter(|k| keyword_name(source, **k).starts_with("ma_")).filter_map(|k| world.source_key(*k)).collect(),
            class,
            template: template_for(class, energy, &keywords, !model.is_empty()),
            model,
            base: build.base.clone(),
            parts: build.parts.clone(),
            shared: SHARED_KEYWORDS.iter().copied().filter(|k| keywords.contains(k)).collect(),
            ammo: ammo.and_then(|a| world.source_key(a)),
            projectile: projectile.and_then(|p| world.source_key(p)),
            dnam,
            fnam: raw_of(b"FNAM"),
            crdt: raw_of(b"CRDT"),
            dama: raw_of(b"DAMA"),
            stats,
        };
        roles.extend(world.source_key(build.raw).map(|key| (key, Role::Weapon(Box::new(plan)))));
    }
    for role in roles.values() {
        let Role::Omod(plan) = role else { continue };
        fired.extend(plan.projectiles.iter().map(|p| (*p, plan.energy)));
        loaded.extend(plan.ammo.iter().map(|a| (*a, plan.energy)));
    }
    // Ammo a weapon loads or an OMOD swaps in converts, and fires its FO4 projectile.
    for (raw, energy) in loaded {
        let Some(key) = world.source_key(raw) else { continue };
        let data = source.read(raw).and_then(|r| r.first(b"DATA").map(<[u8]>::to_vec)).unwrap_or_default();
        roles.entry(key).or_insert(Role::Ammo { data });
        fired.extend(ammo_projectile(source, raw).map(|p| (p, energy)));
    }
    fired.extend(placed_projectiles(source));
    for (raw, energy) in fired {
        let Some(key) = world.source_key(raw) else { continue };
        if roles.contains_key(&key) {
            continue;
        }
        let dnam = source.read(raw).and_then(|p| p.first(b"DNAM").map(<[u8]>::to_vec)).unwrap_or_default();
        let kind = u16_at(&dnam, 2).unwrap_or(0);
        let speed = f32_at(&dnam, 8).filter(|_| matches!(kind, FO4_PROJ_MISSILE | FO4_PROJ_LOBBER));
        roles.insert(key, Role::Projectile { template: projectile_template(&dnam, energy), gravity: f32_at(&dnam, 4), speed });
    }
    roles
}

/// The PROJ a FO4 AMMO fires (`DNAM` @0), when the source has it.
fn ammo_projectile(source: &Plugin, ammo: u32) -> Option<u32> {
    source.read(ammo)?.first(b"DNAM").and_then(|d| u32_at(d, 0)).filter(|p| *p != 0 && source.read(*p).is_some())
}

/// The projectiles FO4 places as `PGRE` (armed mines): `starfield_cells` drops a placed ref whose
/// base never converted, and no converted weapon fires these.
fn placed_projectiles(source: &Plugin) -> impl Iterator<Item = (u32, bool)> + '_ {
    source
        .form_ids(b"PGRE")
        .iter()
        .filter_map(|&raw| source.read(raw)?.first(b"NAME").and_then(|d| u32_at(d, 0)))
        .filter(|&base| source.sig(base) == Some(*b"PROJ"))
        .map(|base| (base, false))
}

/// The `admit` and `post` steps; none when the source has no weapon.
pub fn hooks(world: &World) -> Option<(Step, Step)> {
    let roles = roles(world);
    if !roles.values().any(|r| matches!(r, Role::Weapon(_))) {
        return None;
    }
    let roles = std::sync::Arc::new(roles);
    let admitted = roles.clone();
    let admit: Step = Box::new(move |_: &World, c: &mut Cand| match (admitted.get(&c.source), &c.source_sig) {
        (Some(Role::OmodSkip(message)), b"OMOD") => Outcome::drop(OMOD_SKIP, message.clone()),
        (Some(Role::RecipeSkip(message)), b"COBJ") => Outcome::drop(RECIPE_SKIP, message.clone()),
        (Some(Role::Weapon(_)), b"WEAP") | (Some(Role::Ammo { .. }), b"AMMO") | (Some(Role::Projectile { .. }), b"PROJ") | (Some(Role::Omod(_)), b"OMOD") | (Some(Role::Recipe { .. }), b"COBJ") => {
            c.ignore_skip = true;
            Outcome::KEEP
        }
        _ => Outcome::KEEP,
    });
    let rebuild: Step = Box::new(move |world: &World, c: &mut Cand| match (roles.get(&c.source), &c.source_sig) {
        (Some(Role::Weapon(plan)), b"WEAP") => weapon(world, c, plan),
        (Some(Role::Ammo { data }), b"AMMO") => ammo(world, c, data),
        (Some(Role::Projectile { template, gravity, speed }), b"PROJ") => projectile(world, c, *template, *gravity, *speed),
        (Some(Role::Omod(plan)), b"OMOD") => omod_record(world, c, plan),
        (Some(Role::Recipe { raw, category, omod }), b"COBJ") => super::crafting::recipe(world, c, *raw, (None, *category), *omod),
        _ => Outcome::KEEP,
    });
    Some((admit, rebuild))
}

/// FO4 EDID/FULL/DESC + the converted `DATA` + `MNAM` (the FO4 `ma_*` target keyword); no model.
fn omod_record(world: &World, c: &mut Cand, plan: &OmodPlan) -> Outcome {
    let Some(tpl) = template(world, SF_OMOD_TEMPLATE) else { return missing(SF_OMOD_TEMPLATE) };
    let fo4 = take(c);
    let mut out: Vec<Entry> = ["EDID", "FULL", "DESC"].iter().filter_map(|s| fo4.iter().find(|e| e.sig == *s.as_bytes()).cloned()).collect();
    if let Some(model) = &plan.model {
        out.push(Entry::bytes(b"MODL", &[model.as_bytes(), &[0]].concat()));
        out.extend(tpl.first(b"FLLD").map(|f| Entry::bytes(b"FLLD", f)));
        let message = serde_json::json!({ "model": model, "magazine": plan.magazine });
        c.decisions.push(Decision { kind: WEAPON_PART, message: message.to_string() });
    }
    out.push(plan.data.clone());
    out.extend(plan.target.map(|k| Entry::fk(b"MNAM", k)));
    if !plan.dropped.is_empty() {
        let names: Vec<String> = plan.dropped.iter().map(|id| omod::property_name(*id)).collect();
        c.decisions.push(Decision { kind: OMOD_PROPERTIES_DROPPED, message: format!("{}: {}", plan.attach_point, names.join(", ")) });
    }
    finish(world, c, &tpl, out)
}

pub(super) fn template(world: &World, local: u32) -> Option<Rec> {
    let master = world.masters.first().filter(|m| m.name.eq_ignore_ascii_case(STARFIELD_MASTER))?;
    master.read(master.own_index() << 24 | local)
}

fn is_class_keyword(world: &World, local: u32) -> bool {
    let Some(edid) = template(world, local).and_then(|k| k.first(b"EDID").map(zstr)) else { return false };
    ["Anim", "WeaponType", "ReticleType"].iter().any(|p| edid.starts_with(p))
}

fn patch_f32(out: &mut [Entry], sig: &Sig, at: usize, value: Option<f32>) {
    if let (Some(e), Some(v)) = (out.iter_mut().find(|e| e.is(sig)), value)
        && let Some(slot) = e.data.get_mut(at..at + 4)
    {
        slot.copy_from_slice(&v.to_le_bytes());
    }
}

fn patch_u32(out: &mut [Entry], sig: &Sig, at: usize, value: Option<u32>) {
    patch_f32(out, sig, at, value.map(f32::from_bits));
}

fn patch_ref(out: &mut [Entry], sig: &Sig, at: usize, key: FormKey) {
    if let Some(e) = out.iter_mut().find(|e| e.is(sig))
        && let Some(slot) = e.data.get_mut(at..at + 4)
    {
        slot.copy_from_slice(&key.local.to_le_bytes());
        e.sites.retain(|(off, _)| *off as usize != at);
        e.sites.push((at as u32, SiteKind::FormRef(key)));
    }
}

/// The FO4 EDID + the template's subrecords, with each `carry` subrecord taken from FO4 when it has
/// one (an all-zero FO4 OBND keeps the template's) and object-template blocks dropped.
pub(super) fn on_template(c: &mut Cand, tpl: &Rec, carry: &[&Sig]) -> Vec<Entry> {
    let mut fo4 = take(c);
    let mut out: Vec<Entry> = fo4.iter().position(|e| e.is(b"EDID")).map(|i| fo4.remove(i)).into_iter().collect();
    let mut previous: Sig = *b"EDID";
    for t in &tpl.subs {
        let (sig, after) = (t.sig, std::mem::replace(&mut previous, t.sig));
        let template_name = sig == *b"FULL" && after == *b"OBTF";
        if [b"EDID", b"OBTE", b"OBTF", b"OBTS", b"QUPA", b"INRD"].contains(&&sig) || template_name {
            continue;
        }
        // FO4 modular guns (PipeGun, 10mm) carry an all-zero OBND; keep the template's then.
        let zero_bounds = |e: &Entry| e.sig == *b"OBND" && e.data.iter().all(|b| *b == 0);
        if carry.contains(&&sig) && let Some(i) = fo4.iter().position(|e| e.sig == sig && !zero_bounds(e)) {
            out.push(fo4.remove(i));
            continue;
        }
        if carry.contains(&&sig) && sig != *b"OBND" {
            continue;
        }
        out.push(Entry::bytes(&sig, &t.data));
    }
    out
}

/// Points links set on FO4's keys at the records they became, which can be Starfield's own.
pub(super) fn to_output(world: &World, entries: &mut [Entry]) {
    for e in entries {
        for (at, site) in &mut e.sites {
            if let SiteKind::FormRef(key) = site
                && let Some(target) = world.mapper.get(key)
            {
                *key = *target;
                if let Some(slot) = e.data.get_mut(*at as usize..*at as usize + 4) {
                    slot.copy_from_slice(&target.local.to_le_bytes());
                }
            }
        }
    }
}

pub(super) fn finish(world: &World, c: &mut Cand, tpl: &Rec, mut out: Vec<Entry>) -> Outcome {
    c.rec.flags = tpl.flags;
    c.rec.form_version = tpl.form_version;
    c.rec.version2 = tpl.version2;
    c.unresolved.clear();
    to_output(world, &mut out);
    put(c, out);
    c.reports.push(Box::new(creature::Rebuilt(c.rec.clone())));
    Outcome::KEEP
}

pub(super) fn missing(local: u32) -> Outcome {
    Outcome::drop("weapon_template_missing", format!("{STARFIELD_MASTER} {local:06X} is not master 0"))
}

fn weapon(world: &World, c: &mut Cand, plan: &Plan) -> Outcome {
    let Some(tpl) = template(world, plan.template) else { return missing(plan.template) };
    let mut out = on_template(c, &tpl, &[b"OBND", b"FULL", b"DESC"]);

    if !plan.model.is_empty() {
        let message = serde_json::json!({ "model": plan.model, "base": plan.base, "parts": plan.parts, "magazine": magazine_node(plan.class) });
        c.decisions.push(Decision { kind: WEAPON_BUILD, message: message.to_string() });
    }
    // shortcut: a FO4 weapon with no model (turret, robot arm) keeps the template's model; give those their own when their actors convert.
    if !plan.model.is_empty() {
        let model = [plan.model.as_bytes(), &[0]].concat();
        for e in out.iter_mut().filter(|e| e.is(b"MODL") || e.is(b"MOD4")) {
            *e = Entry::bytes(&e.sig, &model);
        }
    }

    let mut keywords: Vec<u32> = out.iter().find(|e| e.is(b"KWDA")).map(|e| u32s(&e.data)).unwrap_or_default();
    keywords.retain(|k| !is_class_keyword(world, *k));
    let class_keywords = CLASS_KEYWORDS.iter().find(|(c, _)| *c == plan.class).map_or(&[][..], |(_, k)| *k);
    for k in class_keywords.iter().chain(&plan.shared) {
        if !keywords.contains(k) {
            keywords.push(*k);
        }
    }
    let mut kwda = Entry::bytes(b"KWDA", &keywords.iter().chain(plan.mod_keywords.iter().map(|k| &k.local)).flat_map(|k| k.to_le_bytes()).collect::<Vec<u8>>());
    kwda.sites = plan.mod_keywords.iter().enumerate().map(|(i, k)| (((keywords.len() + i) * 4) as u32, SiteKind::FormRef(*k))).collect();
    let count = (keywords.len() + plan.mod_keywords.len()) as u32;
    for e in out.iter_mut() {
        if e.is(b"KWDA") {
            *e = kwda.clone();
        } else if e.is(b"KSIZ") {
            *e = Entry::bytes(b"KSIZ", &count.to_le_bytes());
        }
    }

    // FO4 attach-parent slots and object templates, before the template's STOP, so the converted
    // OMODs (the default build's included) apply to the weapon instance.
    out.retain(|e| !e.is(b"APPR"));
    if let Some(stop) = out.iter().position(|e| e.is(b"STOP")) {
        let block: Vec<Entry> = plan.naming.iter().chain(&plan.appr).cloned().chain(plan.templates.iter().cloned()).collect();
        out.splice(stop..stop, block);
    }

    // FO4 DNAM: ammo @0, speed @4, reach @12, attack delay @24, out-of-range mult @32, capacity u16
    // @52, animation type u8 @54, weight @59, value @63, damage u16 @67, attack seconds @106. FNAM:
    // reload seconds @16, sighted transition @24, projectiles u8 @28. CRDT: crit mult @0, crit charge
    // bonus @4. FO4 min/max range stay the template's: FO4 keeps the real range on its OMOD range
    // multipliers. Starfield WGEN type @0 is the same weapon-type enum as FO4's animation type.
    let (d, f, cr) = (&plan.dnam, &plan.fnam, &plan.crdt);
    let [damage_scale, value_scale, weight_scale] = plan.stats;
    let damage = d.get(67..69).map(|b| f32::from(u16::from_le_bytes([b[0], b[1]])) * damage_scale);
    patch_f32(&mut out, b"WDMG", 0, damage);
    // The FO4 typed damage (lasers: all of it) replaces the template's; none drops the template's.
    let dama = starfield_dama(&plan.dama, |t| starfield_damage_type(world, t), damage_scale);
    out.retain(|e| !e.is(b"DAMA"));
    if !dama.is_empty() {
        let at = out.iter().position(|e| e.is(b"WDMG")).map_or(out.len(), |p| p + 1);
        out.insert(at, Entry::bytes(b"DAMA", &dama));
    }
    patch_f32(&mut out, b"WDMG", 12, f32_at(d, 32));
    patch_f32(&mut out, b"WDMG", 16, f32_at(cr, 0));
    patch_f32(&mut out, b"WCHG", 8, f32_at(cr, 4));
    // Only on the knife: FO4 swords/axes/maces/unarmed become those types; the other templates already
    // carry their class's type (Gun, Grenade, Mine, OneHandAxe for 2H, which Starfield has no set for).
    if plan.template == SF_COMBAT_KNIFE {
        patch_u32(&mut out, b"WGEN", 0, d.get(54).map(|t| u32::from(*t)));
    }
    patch_f32(&mut out, b"WGEN", 4, f32_at(d, 59).map(|w| w * weight_scale));
    patch_u32(&mut out, b"WGEN", 8, u32_at(d, 63).map(|v| (v as f32 * value_scale).round() as u32));
    patch_f32(&mut out, b"WGEN", 12, f32_at(d, 4));
    if plan.class.gun() {
        if let (Some(ammo), Some(projectile)) = (plan.ammo, plan.projectile) {
            patch_ref(&mut out, b"WAM2", 0, ammo);
            patch_u32(&mut out, b"WAM2", 8, Some(0));
            patch_ref(&mut out, b"WAM2", 12, projectile);
        } else if let Some((_, [ammo, list, projectile])) = CLASS_AMMO.iter().find(|(c, _)| *c == plan.class && plan.template == SF_ECLIPTIC) {
            patch_u32(&mut out, b"WAM2", 0, Some(*ammo));
            patch_u32(&mut out, b"WAM2", 8, Some(*list));
            patch_u32(&mut out, b"WAM2", 12, Some(*projectile));
        }
        // Modular FO4 guns set capacity on their magazine OMOD (DNAM 0): keep the template's then.
        let capacity = d.get(52..54).map(|b| u32::from(u16::from_le_bytes([b[0], b[1]]))).filter(|n| *n > 0);
        patch_u32(&mut out, b"WAM2", 4, capacity);
        if let (Some(e), Some(&count)) = (out.iter_mut().find(|e| e.is(b"WAM2")), f.get(28)) {
            e.data[20] = count.max(1);
        }
        let attack = f32_at(d, 106).filter(|s| *s > 0.0);
        patch_f32(&mut out, b"WFIR", 3, attack);
        patch_f32(&mut out, b"WFIR", 11, f32_at(d, 24));
        patch_f32(&mut out, b"WFIR", 21, attack.map(|s| 1.0 / s));
        // shortcut: FO4 placeholder reload times (PipeGun's 10 s, set by its OMODs) keep the template's; read the receiver OMOD when that matters.
        patch_f32(&mut out, b"WRLO", 0, f32_at(f, 16).filter(|s| *s > 0.0 && *s <= 6.0));
        patch_f32(&mut out, b"WAIM", 0, f32_at(f, 24));
    } else if plan.class.melee() {
        patch_f32(&mut out, b"WMEL", 5, f32_at(d, 12));
    }
    finish(world, c, &tpl, out)
}

fn ammo(world: &World, c: &mut Cand, data: &[u8]) -> Outcome {
    let Some(tpl) = template(world, SF_AMMO_TEMPLATE) else { return missing(SF_AMMO_TEMPLATE) };
    // A FO4 ammo without a short name or model drops the template's (a "7.77mm" label would lie).
    let mut out = on_template(c, &tpl, &[b"OBND", b"FULL", b"MODL", b"DESC", b"ONAM"]);
    if data.len() == 8 {
        let value = (u32_at(data, 0).unwrap_or(0) as f32 * AMMO_VALUE_SCALE).round() as u32;
        let data = [value.to_le_bytes(), data[4..8].try_into().unwrap()].concat();
        for e in out.iter_mut().filter(|e| e.is(b"DATA")) {
            *e = Entry::bytes(b"DATA", &data);
        }
    }
    finish(world, c, &tpl, out)
}

fn projectile(world: &World, c: &mut Cand, local: u32, gravity: Option<f32>, speed: Option<f32>) -> Outcome {
    let Some(tpl) = template(world, local) else { return missing(local) };
    let mut out = on_template(c, &tpl, &[b"FULL"]);
    // FO4 PROJ DNAM: gravity @4, speed @8 (units/s). Starfield PROD: gravity @4, speed @8 (m/s).
    // Beam (bullet/laser) speeds stay the template's: both games resolve those as near-hitscan.
    patch_f32(&mut out, b"PROD", 4, gravity);
    patch_f32(&mut out, b"PROD", 8, speed.map(|s| s / STARFIELD_METERS_TO_FO4_UNITS));
    finish(world, c, &tpl, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dnam(anim: u8) -> Vec<u8> {
        let mut d = vec![0u8; 132];
        d[54] = anim;
        d
    }

    #[test]
    fn classes_follow_animation_type_then_keywords_and_ballistic_guns_are_never_energy() {
        assert_eq!(classify(&dnam(9), &[0x01_F948]), Class::Pistol, "pipe gun: pistol grip from its default grip OMOD");
        assert_eq!(classify(&dnam(9), &[0x04_A0A0, 0x09_2A86]), Class::Pistol);
        assert_eq!(classify(&dnam(9), &[0x01_F947, 0x22_6454]), Class::Shotgun, "shotgun outranks its rifle grip");
        assert_eq!(classify(&dnam(9), &[]), Class::Rifle);
        assert_eq!(classify(&dnam(1), &[0x04_A0A0]), Class::Melee1H);
        assert_eq!(classify(&dnam(6), &[]), Class::Melee2H);
        assert_eq!(classify(&dnam(0), &[]), Class::Unarmed);
        assert_eq!(classify(&dnam(10), &[]), Class::Grenade);
        assert_eq!(classify(&dnam(11), &[]), Class::Mine);
        for (class, keywords) in CLASS_KEYWORDS {
            assert!(!keywords.is_empty(), "{class:?}");
        }
        {
            assert!(is_energy(&[0x09_2A84]), "WeaponTypeLaser");
            assert!(!is_energy(&[0x22_575E, FO4_BALLISTIC_KEYWORD, 0x04_A0A3]), "DLC03_HarpoonGun: WeaponTypeGatlingLaser + Ballistic");
            assert!(!is_energy(&[FO4_BALLISTIC_KEYWORD]));
        }
    }

    #[test]
    fn damage_types_map_to_the_vanilla_weapon_types_and_rows_gain_a_curve() {
        use conv_core::plugin::Sub;
        use conv_translate::world::RunConfig;
        let dmgt = |form_id: u32, edid: &str| Rec { sig: *b"DMGT", form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"EDID", data: format!("{edid} ").into_bytes() }] };
        let source = Plugin::from_records("Fallout4.esm", &[], &[dmgt(0x06_0A87, "dtPhysical"), dmgt(0x06_0A80, "dtElectrical"), dmgt(0x06_0A85, "dtRadiationExposure")]).unwrap();
        let starfield = Plugin::from_records("Starfield.esm", &[], &[dmgt(0x06_0A87, "Stim_dt_Physical"), dmgt(0x20_8DCD, "Stim_dt_piercing"), dmgt(0x06_0A81, "dtEnergy")]).unwrap();
        let config = RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Mod.esm".into(), target_localized: true };
        let w = World::new(config, std::sync::Arc::new(source), false, Default::default(), Vec::new(), vec![std::sync::Arc::new(starfield)]).unwrap();
        assert_eq!(starfield_damage_type(&w, 0x06_0A87), Some(0x20_8DCD), "physical → piercing, not the stim at the same FormID");
        assert_eq!(starfield_damage_type(&w, 0x06_0A80), Some(0x06_0A81), "electrical → energy");
        assert_eq!(starfield_damage_type(&w, 0x06_0A85), None);
        let sf = w.names.get("Starfield.esm").unwrap();
        let mut maps: Vec<(u32, (u16, u32))> = damage_type_mappings(&w).into_iter().map(|(s, t)| (s.local, (t.plugin, t.local))).collect();
        maps.sort();
        assert_eq!(maps, [(0x06_0A80, (sf, 0x06_0A81)), (0x06_0A87, (sf, 0x20_8DCD))]);
        for (_, local) in DAMAGE_TYPES {
            assert_ne!(*local, 0x06_0A87, "Stim_dt_Physical is a stim, never a weapon damage type");
        }
        {
            let fo4: Vec<u8> = [(0x06_0A81u32, 24u32), (0x06_0A85, 5)].iter().flat_map(|(t, a)| [t.to_le_bytes(), a.to_le_bytes()].concat()).collect();
            let sf = starfield_dama(&fo4, |t| (t == 0x06_0A81).then_some(t), 1.0);
            assert_eq!(sf, [0x06_0A81u32, 24, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
            assert!(starfield_dama(&[], Some, 1.0).is_empty());
            // dtEnergy + dtElectrical (both Starfield dtEnergy) sum, then scale.
            let both = starfield_dama(&fo4, |_| Some(0x06_0A81), 0.5);
            assert_eq!(both, [0x06_0A81u32, 15, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        }
    }

    #[test]
    fn templates_follow_class_energy_and_model() {
        assert_eq!(template_for(Class::Pistol, false, &[], true), SF_ECLIPTIC);
        assert_eq!(template_for(Class::Rifle, false, &[], true), SF_ECLIPTIC);
        assert_eq!(template_for(Class::Pistol, true, &[], true), SF_SOLSTICE);
        assert_eq!(template_for(Class::Heavy, true, &[], true), SF_EQUINOX, "gatling laser");
        assert_eq!(template_for(Class::Shotgun, false, &[], true), SF_COACHMAN);
        assert_eq!(template_for(Class::Heavy, false, &[], true), SF_MICROGUN);
        assert_eq!(template_for(Class::Launcher, false, &[], true), SF_ROCKETLAUNCHER);
        assert_eq!(template_for(Class::Melee1H, false, &[], true), SF_COMBAT_KNIFE);
        assert_eq!(template_for(Class::Melee2H, false, &[], true), SF_RESCUE_AXE);
        assert_eq!(template_for(Class::Melee1H, false, &[], false), SF_UNARMED, "robot saw arm");
        assert_eq!(template_for(Class::Unarmed, false, &[], true), SF_COMBAT_KNIFE, "power fist keeps its model");
        assert_eq!(template_for(Class::Grenade, false, &[0x21_A29F], true), 0x26_F180, "molotov → incendiary");
        assert_eq!(template_for(Class::Grenade, false, &[], true), SF_FRAG_GRENADE);
        assert_eq!(template_for(Class::Mine, false, &[0x21_9686], true), 0x38_9F34);
        assert_eq!(template_for(Class::Mine, false, &[], true), SF_FRAG_MINE);
    }

    #[test]
    fn placed_mines_are_projectiles_to_convert() {
        let rec = |sig: &Sig, form_id: u32, subs: &[(&Sig, &[u8])]| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| conv_core::plugin::Sub { sig: **s, data: d.to_vec() }).collect() };
        let source = Plugin::from_records("Fallout4.esm", &[], &[
            rec(b"PROJ", 0x800, &[(b"EDID", b"BottlecapMineProjectile\0")]),
            rec(b"STAT", 0x801, &[(b"EDID", b"Rock\0")]),
            rec(b"PGRE", 0x802, &[(b"NAME", &0x800u32.to_le_bytes())]),
            rec(b"PGRE", 0x803, &[(b"NAME", &0x801u32.to_le_bytes())]),
        ]).unwrap();
        assert_eq!(placed_projectiles(&source).collect::<Vec<_>>(), [(0x800, false)]);
    }

    #[test]
    fn projectiles_follow_explosion_kind_and_energy() {
        let proj = |flags: u16, kind: u16, explosion: u32| {
            let mut d = vec![0u8; 93];
            d[0..2].copy_from_slice(&flags.to_le_bytes());
            d[2..4].copy_from_slice(&kind.to_le_bytes());
            d[32..36].copy_from_slice(&explosion.to_le_bytes());
            d
        };
        assert_eq!(projectile_template(&proj(0x2 | 0x8, 1, 0x0F_D3AA), false), SF_ROCKET_PROJECTILE, "MissileProjectile");
        assert_eq!(projectile_template(&proj(0x2, 2, 0x12_3456), false), SF_LOBBER_PROJECTILE);
        assert_eq!(projectile_template(&proj(0x2, 1, 0), false), SF_BULLET_PROJECTILE, "explosion flag without an explosion");
        assert_eq!(projectile_template(&proj(0x8, 4, 0), true), SF_LASER_PROJECTILE);
        assert_eq!(projectile_template(&proj(0x4 | 0x8, 4, 0), false), SF_BULLET_PROJECTILE, "Projectile10mm");
    }

}
