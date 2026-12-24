//! Starfield weapons, ammo, projectiles, weapon mods and their workbench recipes as FO4's own: the inverse of
//! `fo4_starfield::{weapon, omod}`.
//!
//! - WEAP: rebuilt on a vanilla `Fallout4.esm` weapon of the same class ([`template`]), which supplies the FO4 behaviour
//!   (`DNAM`, `FNAM`, `CRDT`, impact data, aim model, zoom, equip type, sounds, instance naming, class keywords). The
//!   Starfield stats overwrite the numbers, with damage/value/weight divided by the class's
//!   `fo4_starfield::weapon::stat_scale`. Typed damage (`DAMA`, 12-byte rows) becomes FO4's 8-byte rows; the physical
//!   stimulus rows go because FO4 physical damage is the base damage. Model paths, `APPR`, the object templates (rows
//!   through [`properties`]) and the `ma_*` keywords stay, so converted OMODs show at the FO4 weapons workbench.
//! - OMOD: `DATA` re-encoded on FO4's layout, Starfield four-character property codes -> FO4 ids
//!   (`fo4_starfield::omod::PROPERTY_MAP` read backwards), attach points/slots, includes and form values as sites. Armor
//!   OMODs use `translate::armor::properties`; the other OMODs (NPC, flora, ship) drop.
//! - COBJ: a recipe whose created object is a converted weapon or armor OMOD becomes a FO4 mod recipe (no workbench
//!   keyword: FO4 lists mod recipes by OMOD), its research-project condition through [`perk_for_research`]. A cooking,
//!   chem or industrial recipe keeps its bench keyword ([`crafted`]); the converted benches are FO4 Alchemy benches.
//!   Ship, outpost, station, mission-supply and resource-link recipes drop by class ([`dropped_class`]).
//! - AMMO: value rescaled, `DNAM` projectile sited. PROJ: rebuilt on a vanilla FO4 projectile of its kind, with gravity,
//!   range, explosion, impact force, cone spread and lifetime from `PROD`.

use std::sync::Arc;

use conv_codecs::obts::{Include, Obts, OmodData, OmodTarget, Property};
use conv_codecs::{Codec, Game};
use conv_core::plugin::{Plugin, Rec, Sig};
use conv_rules_fo76::translate::fields::{put, take, Entry};
use conv_translate::default::Kind as SubKind;
use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::{Cand, Step};
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Decision, Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::util::STARFIELD_METERS_TO_FO4_UNITS;
use crate::fo4_starfield::omod::{FORM_PROPERTIES, PROPERTY_MAP};
use crate::fo4_starfield::weapon::{stat_scale, Class, AMMO_VALUE_SCALE};

const FO4_MASTER: &str = "Fallout4.esm";
/// The FO4 vanilla model of creature guns (an empty node tree with a `ProjectileNode`).
const CREATURE_GUN_MODEL: &str = "Weapons\\DummyWeapon.nif";
pub const WEAPON_INSTANCE: &[u8] = b"TESObjectWEAP_InstanceData";

pub const OMOD_NOT_WEAPON: &str = "starfield_omod_not_weapon";
pub const RECIPE_SKIPPED: &str = "starfield_recipe_skipped";
pub const WEAPON_UNREADABLE: &str = "starfield_weapon_unreadable";
pub const TEMPLATE_MISSING: &str = "starfield_weapon_template_missing";
/// A converted OMOD or object template dropped Starfield property rows (message: codes).
pub const PROPERTIES_DROPPED: &str = "starfield_omod_properties_dropped";
/// A converted recipe or MISC dropped components with no FO4 counterpart (message: IRES EditorIDs).
pub const COMPONENTS_DROPPED: &str = "starfield_recipe_components_dropped";

/// Energy family of a Starfield weapon (`WeaponType*` keyword, else a `dtEnergy` damage row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Energy {
    None,
    Laser,
    Particle,
    Em,
    Fire,
    Cryo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    pub class: Class,
    pub energy: Energy,
    /// `WGEN` weapon type (FO4's animation type enum).
    pub wgen: u32,
    pub sniper: bool,
}

const RIFLE: Kind = Kind { class: Class::Rifle, energy: Energy::None, wgen: 9, sniper: false };

const KW_PISTOL: u32 = 0x04_A0A0;
const KW_SHOTGUN: u32 = 0x22_6454;
const KW_HEAVY: u32 = 0x04_A0A3;
const KW_MINIGUN: u32 = 0x03_165E;
const KW_EXPLOSIVE: u32 = 0x04_C922;
const KW_SNIPER: u32 = 0x1E_325D;
const KW_LASER: u32 = 0x09_2A84;
const KW_PARTICLE: u32 = 0x27_BAFE;
const KW_EM: u32 = 0x27_DF95;
const KW_FIRE: u32 = 0x26_C4F2;
const KW_CRYO: u32 = 0x11_239C;
const DT_ENERGY: u32 = 0x06_0A81;

pub fn classify(wgen: u32, keywords: &[u32], dama: &[u8]) -> Kind {
    let has = |k: u32| keywords.contains(&k);
    let energy = match () {
        _ if has(KW_FIRE) => Energy::Fire,
        _ if has(KW_CRYO) => Energy::Cryo,
        _ if has(KW_PARTICLE) => Energy::Particle,
        _ if has(KW_EM) => Energy::Em,
        _ if has(KW_LASER) || dama.chunks_exact(12).any(|r| u32_at(r, 0) == Some(DT_ENERGY)) => Energy::Laser,
        _ => Energy::None,
    };
    let class = match wgen {
        0 => Class::Unarmed,
        1..=4 => Class::Melee1H,
        5 | 6 => Class::Melee2H,
        10 => Class::Grenade,
        11 => Class::Mine,
        _ if has(KW_SHOTGUN) => Class::Shotgun,
        _ if has(KW_HEAVY) || has(KW_MINIGUN) => Class::Heavy,
        _ if has(KW_EXPLOSIVE) => Class::Launcher,
        _ if has(KW_PISTOL) => Class::Pistol,
        _ => Class::Rifle,
    };
    let energy = if matches!(class, Class::Pistol | Class::Rifle | Class::Shotgun | Class::Heavy) { energy } else { Energy::None };
    Kind { class, energy, wgen, sniper: has(KW_SNIPER) }
}

pub fn template(kind: Kind) -> &'static str {
    match (kind.class, kind.energy) {
        (Class::Unarmed, _) => "Knuckles",
        (Class::Melee1H, _) => match kind.wgen {
            2 => "Switchblade",
            4 => "LeadPipe",
            _ => "Machete",
        },
        (Class::Melee2H, _) => if kind.wgen == 6 { "SuperSledge" } else { "BaseballBat" },
        (Class::Grenade, _) => "fragGrenade",
        (Class::Mine, _) => "fragMine",
        (Class::Launcher, _) => "MissileLauncher",
        (_, Energy::Fire) => "Flamer",
        (_, Energy::Cryo) => "Cryolator",
        (Class::Heavy, Energy::None) => "Minigun",
        (Class::Heavy, _) => "GatlingLaser",
        (_, Energy::Particle) => "PlasmaGun",
        (_, Energy::Em) => "InstituteLaserGun",
        (_, Energy::Laser) => "LaserGun",
        (Class::Shotgun, _) => "CombatShotgun",
        (Class::Pistol, _) => "10mm",
        (_, _) if kind.sniper => "HuntingRifle",
        _ => "CombatRifle",
    }
}

pub fn projectile_template(kind: Kind) -> &'static str {
    match (kind.class, kind.energy) {
        (Class::Grenade, _) => "fragGrenadeProjectile",
        (Class::Mine, _) => "FragMineProjectile",
        (Class::Launcher, _) => "MissileProjectile",
        (_, Energy::Fire) => "FlamerProjectileStreamLong",
        (_, Energy::Cryo) => "CryolatorStream",
        (_, Energy::Particle) => "PlasmaProjectileSmall",
        (_, Energy::Em) => "LaserRifleBeamLtBlue",
        (_, Energy::Laser) => "LaserRifleBeamRed",
        (Class::Shotgun, _) => "ProjectileShotgun",
        (Class::Heavy, _) => "MiniGunProjectile",
        _ => "Projectile10mm",
    }
}

/// A projectile no converted weapon fires (creature attacks, placed mines): its kind by EditorID.
fn projectile_kind_by_name(edid: &str) -> Kind {
    let e = edid.to_ascii_lowercase();
    let with = |class, energy| Kind { class, energy, ..RIFLE };
    match () {
        _ if e.contains("mine") => with(Class::Mine, Energy::None),
        _ if e.contains("grenade") => with(Class::Grenade, Energy::None),
        _ if e.contains("missile") || e.contains("rocket") => with(Class::Launcher, Energy::None),
        _ if e.contains("flame") || e.contains("fire") => with(Class::Rifle, Energy::Fire),
        _ if e.contains("cryo") => with(Class::Rifle, Energy::Cryo),
        _ if e.contains("particle") || e.contains("plasma") => with(Class::Rifle, Energy::Particle),
        _ if e.contains("laser") || e.contains("beam") => with(Class::Rifle, Energy::Laser),
        _ if e.contains("shotgun") || e.contains("pellet") => with(Class::Shotgun, Energy::None),
        _ => RIFLE,
    }
}

/// Starfield research project (`Weapon_Research_<area>_<tier>`, `Equipment_Research_<area>_<tier>`)
/// → the FO4 perk rank that gates the same mod tier: melee areas Blacksmith, energy weapons Science!,
/// other guns Gun Nut, spacesuits/helmets/packs Armorer.
pub fn perk_for_research(rspj_edid: &str, energy: bool) -> Option<String> {
    let (rest, armor) = match rspj_edid.strip_prefix("Equipment_Research_") {
        Some(rest) => (rest, true),
        None => (rspj_edid.strip_prefix("Weapon_Research_")?, false),
    };
    let (area, tier) = rest.rsplit_once('_')?;
    let tier: u32 = tier.parse().ok().filter(|t| *t >= 1)?;
    let (perk, max) = match area {
        _ if armor => ("Armorer", 4),
        "Blades" | "Handle" => ("Blacksmith", 3),
        _ if energy => ("Science", 4),
        _ => ("GunNut", 4),
    };
    Some(format!("{perk}{:02}", tier.min(max)))
}

pub(crate) fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn f32_at(b: &[u8], at: usize) -> Option<f32> {
    u32_at(b, at).map(f32::from_bits).filter(|v| v.is_finite())
}

pub(super) fn put_u32(b: &mut [u8], at: usize, v: u32) {
    if let Some(slot) = b.get_mut(at..at + 4) {
        slot.copy_from_slice(&v.to_le_bytes());
    }
}

fn put_f32(b: &mut [u8], at: usize, v: Option<f32>) {
    if let Some(v) = v {
        put_u32(b, at, v.to_bits());
    }
}

pub(super) fn u32s(data: &[u8]) -> Vec<u32> {
    data.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
}

fn zstr(data: &[u8]) -> String {
    String::from_utf8_lossy(data.split(|&b| b == 0).next().unwrap_or(&[])).into_owned()
}

pub(super) fn edid(rec: &Rec) -> String {
    rec.first(b"EDID").map(zstr).unwrap_or_default()
}

pub struct Tables {
    fo4: Option<(u16, Arc<Plugin>)>,
    by_edid: FxHashMap<(Sig, String), u32>,
    /// Starfield WEAP local → kind.
    weapons: FxHashMap<u32, Kind>,
    /// Starfield `ma_*` keyword local → kind of the first weapon carrying it.
    mod_kinds: FxHashMap<u32, Kind>,
    /// Starfield PROJ local → kind of the first weapon firing it.
    projectiles: FxHashMap<u32, Kind>,
    /// Starfield DMGT locals FO4 folds into physical (base) damage.
    pub(super) physical: FxHashSet<u32>,
    /// Starfield ARMO/ARMA locals worn as a race or actor skin (`WNAM`) and their addons.
    pub(super) skins: FxHashSet<u32>,
    /// FO4 template EditorID → its class keywords (FO4 locals).
    class_keywords: FxHashMap<&'static str, Vec<u32>>,
}

const TEMPLATE_SIGS: [&Sig; 10] = [b"WEAP", b"PROJ", b"KYWD", b"CMPO", b"PERK", b"AMMO", b"ZOOM", b"ARMO", b"DMGT", b"AVIF"];
const CLASS_KEYWORD_PREFIXES: [&str; 3] = ["anims", "weapontype", "hasscope"];

impl Tables {
    pub fn new(world: &World) -> Self {
        // Template bytes keep their raw FormIDs: valid only while Fallout4.esm is master 0.
        let fo4 = world.masters.first().filter(|m| m.name.eq_ignore_ascii_case(FO4_MASTER)).and_then(|m| Some((world.names.get(&m.name)?, m.clone())));
        let mut by_edid = FxHashMap::default();
        if let Some((_, p)) = &fo4 {
            for sig in TEMPLATE_SIGS {
                for &raw in p.form_ids(sig) {
                    if let Some(rec) = p.read(raw) {
                        by_edid.entry((*sig, edid(&rec).to_ascii_lowercase())).or_insert(raw);
                    }
                }
            }
        }
        let source = &world.source;
        let mut weapons = FxHashMap::default();
        let mut mod_kinds = FxHashMap::default();
        let mut projectiles = FxHashMap::default();
        for &raw in source.form_ids(b"WEAP") {
            let Some(rec) = source.read(raw) else { continue };
            let keywords = u32s(rec.first(b"KWDA").unwrap_or_default());
            let wgen = rec.first(b"WGEN").and_then(|d| u32_at(d, 0)).unwrap_or(9);
            let kind = classify(wgen, &keywords, rec.first(b"DAMA").unwrap_or_default());
            weapons.insert(raw & 0xFF_FFFF, kind);
            for k in keywords {
                if source.read(k).is_some_and(|r| edid(&r).starts_with("ma_")) {
                    mod_kinds.entry(k & 0xFF_FFFF).or_insert(kind);
                }
            }
            if let Some(p) = rec.first(b"WAM2").and_then(|d| u32_at(d, 12)).filter(|p| *p != 0) {
                projectiles.entry(p & 0xFF_FFFF).or_insert(kind);
            }
        }
        let physical = source
            .form_ids(b"DMGT")
            .iter()
            .filter_map(|&raw| source.read(raw).map(|r| (raw, edid(&r))))
            .filter(|(_, e)| super::seed::VANILLA_EQUIVALENTS.iter().any(|(s, sf, fo4)| *s == b"DMGT" && sf.eq_ignore_ascii_case(e) && *fo4 == "dtPhysical"))
            .map(|(raw, _)| raw & 0xFF_FFFF)
            .collect();
        let skins = super::armor::skins(source);
        let mut t = Tables { fo4, by_edid, weapons, mod_kinds, projectiles, physical, skins, class_keywords: FxHashMap::default() };
        t.class_keywords = t.template_keywords();
        t
    }

    fn fo4_local(&self, sig: &Sig, editor_id: &str) -> Option<u32> {
        self.by_edid.get(&(*sig, editor_id.to_ascii_lowercase())).copied()
    }

    pub(super) fn fo4_key(&self, sig: &Sig, editor_id: &str) -> Option<FormKey> {
        Some(FormKey { plugin: self.fo4.as_ref()?.0, local: self.fo4_local(sig, editor_id)? })
    }

    pub(super) fn fo4_rec(&self, sig: &Sig, editor_id: &str) -> Option<Rec> {
        self.fo4.as_ref()?.1.read(self.fo4_local(sig, editor_id)?)
    }

    pub(super) fn fo4_edid(&self, local: u32) -> String {
        self.fo4.as_ref().and_then(|(_, p)| p.read(local)).map(|r| edid(&r)).unwrap_or_default()
    }

    /// Each weapon template's grip/animation/type keywords: its own `KWDA` and the keywords its
    /// default build's OMODs add (FO4 modular guns take their grip from the receiver/grip mods).
    fn template_keywords(&self) -> FxHashMap<&'static str, Vec<u32>> {
        let mut out = FxHashMap::default();
        let Some((_, fo4)) = &self.fo4 else { return out };
        let kinds = [Class::Pistol, Class::Rifle, Class::Shotgun, Class::Heavy, Class::Launcher, Class::Melee1H, Class::Melee2H, Class::Unarmed, Class::Grenade, Class::Mine];
        let energies = [Energy::None, Energy::Laser, Energy::Particle, Energy::Em, Energy::Fire, Energy::Cryo];
        for class in kinds {
            for energy in energies {
                for (wgen, sniper) in [(9, false), (9, true), (1, false), (2, false), (4, false), (5, false), (6, false)] {
                    let name = template(Kind { class, energy, wgen, sniper });
                    if out.contains_key(name) {
                        continue;
                    }
                    let Some(raw) = self.fo4_local(b"WEAP", name) else { continue };
                    let Some(rec) = fo4.read(raw) else { continue };
                    let mut keywords: Vec<u32> = u32s(rec.first(b"KWDA").unwrap_or_default());
                    if let Some(build) = crate::fo4_starfield::weapon::default_build(fo4, raw) {
                        keywords.extend(build.keywords);
                    }
                    let mut kept: Vec<u32> = Vec::new();
                    for k in keywords {
                        let e = self.fo4_edid(k).to_ascii_lowercase();
                        if CLASS_KEYWORD_PREFIXES.iter().any(|p| e.starts_with(p)) && !kept.contains(&k) {
                            kept.push(k);
                        }
                    }
                    out.insert(name, kept);
                }
            }
        }
        out
    }

    fn kind_of_mod(&self, omod: &Rec) -> Kind {
        omod.first(b"MNAM").map(u32s).unwrap_or_default().iter().find_map(|k| self.mod_kinds.get(&(k & 0xFF_FFFF)).copied()).unwrap_or(RIFLE)
    }
}

fn source_rec(world: &World, c: &Cand) -> Option<Rec> {
    (world.names.get(&world.source.name) == Some(c.source.plugin)).then_some(())?;
    world.source.read(world.source.own_index() << 24 | c.source.local)
}

fn key(world: &World, raw: u32) -> Option<FormKey> {
    world.source_key(raw).filter(|_| world.source.read(raw).is_some())
}

pub(super) fn key_of_sig(world: &World, raw: u32, sig: &Sig) -> Option<FormKey> {
    world.source.read(raw).filter(|r| r.sig == *sig).and_then(|_| world.source_key(raw))
}

fn fk_at(e: &mut Entry, at: usize, k: FormKey) {
    put_u32(&mut e.data, at, k.local);
    e.sites.retain(|(off, _)| *off as usize != at);
    e.sites.push((at as u32, SiteKind::FormRef(k)));
}

/// Runs after allocation: turns the FormRef sites the pre step put inside raw struct subrecords (`DNAM`, `FNAM`, `CRDT`,
/// `DAMA`, OMOD `DATA`, `OBTS`, `FVPA`, `CTDA`) into target raw FormIDs, since the encode pass writes raw bytes as they
/// are. A reference that resolves nowhere is written null with a warning.
pub fn bake_sites(_world: &World, mapper: &mut Mapper, c: &mut Cand) -> Outcome {
    if !matches!(&c.rec.sig, b"WEAP" | b"AMMO" | b"PROJ" | b"OMOD" | b"COBJ" | b"ARMO") {
        return Outcome::KEEP;
    }
    let raw_kind = |sub: u32| c.kinds.get(sub as usize).is_some_and(|k| k.is_bytes() || *k == SubKind::Fitted);
    let (baked, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut c.rec.sites).into_iter().partition(|s| raw_kind(s.sub) && matches!(s.kind, SiteKind::FormRef(_)));
    c.rec.sites = kept;
    let o = &mapper.state.options;
    let mut missing = Vec::new();
    for site in baked {
        let SiteKind::FormRef(key) = site.kind else { continue };
        let target = mapper.lookup(key).or_else(|| o.target_masters.contains(&key.plugin).then_some(key));
        let raw = target.and_then(|t| o.target_raw(t)).unwrap_or_else(|| {
            missing.push(format!("{}:{:06X}", String::from_utf8_lossy(&c.rec.subs[site.sub as usize].sig), key.local));
            0
        });
        put_u32(&mut c.rec.subs[site.sub as usize].data, site.off as usize, raw);
    }
    let mut out = Outcome::KEEP;
    if !missing.is_empty() {
        out.warnings.push(super::util::warning(&format!("starfield_weapon_unresolved:{}", missing.join(","))));
    }
    out
}

/// The pre step for WEAP, AMMO, PROJ, OMOD, COBJ and (through [`super::armor::armor`]) ARMO.
pub fn step(world: &World) -> Step {
    let t = Arc::new(Tables::new(world));
    Box::new(move |world, c| {
        if !matches!(&c.rec.sig, b"WEAP" | b"AMMO" | b"PROJ" | b"OMOD" | b"COBJ" | b"ARMO") {
            return Outcome::KEEP;
        }
        let Some(src) = source_rec(world, c) else { return Outcome::KEEP };
        if t.fo4.is_none() {
            return Outcome::drop(TEMPLATE_MISSING, format!("{FO4_MASTER} is not master 0"));
        }
        match &c.rec.sig {
            b"WEAP" => weapon(&t, world, c, &src),
            b"AMMO" => ammo(&t, world, c, &src),
            b"PROJ" => projectile(&t, world, c, &src),
            b"OMOD" => omod(&t, world, c, &src),
            b"ARMO" => super::armor::armor(&t, world, c, &src),
            _ => recipe(&t, world, c, &src),
        }
    })
}

pub(super) fn keep(c: &mut Cand, keep: &[&Sig]) -> Vec<Entry> {
    take(c).into_iter().filter(|x| keep.contains(&&x.sig)).collect()
}

pub(super) fn finish(c: &mut Cand, out: Vec<Entry>) -> Outcome {
    put(c, out);
    Outcome::KEEP
}

/// Bytes already in the FO4 layout: the encode pass writes them as they are (a `Bytes` entry would be re-laid from the
/// Starfield definition of the same subrecord).
pub(super) fn fitted(sig: &Sig, data: &[u8]) -> Entry {
    Entry { kind: SubKind::Fitted, ..Entry::bytes(sig, data) }
}

/// A FO4 template subrecord as raw bytes (its FormIDs are `Fallout4.esm`'s, master 0).
pub(super) fn tpl(rec: &Rec, sig: &Sig) -> Option<Entry> {
    rec.first(sig).map(|d| fitted(sig, d))
}

pub(super) fn keywords(t: &Tables, source: &[FormKey], fo4: &[u32]) -> [Entry; 2] {
    let fo4_plugin = t.fo4.as_ref().map(|(p, _)| *p).unwrap_or_default();
    let keys: Vec<FormKey> = source.iter().copied().chain(fo4.iter().map(|&local| FormKey { plugin: fo4_plugin, local })).collect();
    let mut kwda = Entry::bytes(b"KWDA", &keys.iter().flat_map(|k| k.local.to_le_bytes()).collect::<Vec<u8>>());
    kwda.kind = SubKind::FormIds;
    kwda.sites = keys.iter().enumerate().map(|(i, k)| ((i * 4) as u32, SiteKind::FormRef(*k))).collect();
    [fitted(b"KSIZ", &(keys.len() as u32).to_le_bytes()), kwda]
}

pub(super) fn site_keys(e: &Entry) -> Vec<FormKey> {
    let mut sites: Vec<(u32, FormKey)> = e.sites.iter().filter_map(|(off, s)| match s {
        SiteKind::FormRef(k) => Some((*off, *k)),
        _ => None,
    }).collect();
    sites.sort_by_key(|(off, _)| *off);
    sites.into_iter().map(|(_, k)| k).collect()
}

pub(super) fn source_edid(world: &World, k: FormKey) -> String {
    if world.names.get(&world.source.name) != Some(k.plugin) {
        return String::new();
    }
    world.source.read(world.source.own_index() << 24 | k.local).map(|r| edid(&r)).unwrap_or_default()
}

/// Starfield keywords that only drive Starfield's animation/reticle/UI and would shadow the FO4
/// template's grip set.
fn starfield_class_keyword(world: &World, k: FormKey) -> bool {
    let e = source_edid(world, k);
    e.starts_with("Anim") || e.starts_with("ReticleType") || e.starts_with("WeaponTypeDisplay")
}

fn weapon(t: &Tables, world: &World, c: &mut Cand, src: &Rec) -> Outcome {
    let kind = t.weapons.get(&c.source.local).copied().unwrap_or(RIFLE);
    let name = template(kind);
    let Some(fo4) = t.fo4_rec(b"WEAP", name) else { return Outcome::drop(TEMPLATE_MISSING, format!("{FO4_MASTER} {name}")) };
    let (Some(wgen), Some(wam2), Some(wdmg), Some(wfir)) = (src.first(b"WGEN"), src.first(b"WAM2"), src.first(b"WDMG"), src.first(b"WFIR")) else {
        return Outcome::drop(WEAPON_UNREADABLE, "no top-level WGEN/WAM2/WDMG/WFIR");
    };
    let (wrlo, waim, wmel, wchg, wflg, waud) = (src.first(b"WRLO").unwrap_or_default(), src.first(b"WAIM").unwrap_or_default(), src.first(b"WMEL").unwrap_or_default(), src.first(b"WCHG").unwrap_or_default(), src.first(b"WFLG").unwrap_or_default(), src.first(b"WAUD").unwrap_or_default());
    let energy = kind.energy != Energy::None;
    let [damage_scale, value_scale, weight_scale] = stat_scale(kind.class, energy);
    let gun = matches!(kind.class, Class::Pistol | Class::Rifle | Class::Shotgun | Class::Heavy | Class::Launcher);

    let mut out = keep(c, &[b"EDID", b"VMAD", b"OBND", b"FULL", b"MODL", b"KWDA", b"DESC", b"APPR", b"OBTE", b"OBTF", b"OBTS", b"STOP", b"MOD4"]);
    // Object-template names (`FULL` after `OBTF`) stay; the record name is the first `FULL`.
    let mut dropped: Vec<String> = Vec::new();
    for e in out.iter_mut().filter(|e| e.is(b"OBTS")) {
        match obts(world, &e.data, &|p| properties(t, world, p, [damage_scale, value_scale, weight_scale])) {
            Some((bytes, sites, lost)) => {
                *e = fitted(b"OBTS", &bytes);
                e.sites = sites;
                dropped.extend(lost);
            }
            None => e.data.clear(),
        }
    }
    out.retain(|e| !(e.is(b"OBTS") && e.data.is_empty()));
    if gun {
        model_creature_gun(&mut out);
    }
    let obts_count = out.iter().filter(|e| e.is(b"OBTS")).count() as u32;
    if let Some(e) = out.iter_mut().find(|e| e.is(b"OBTE")) {
        *e = fitted(b"OBTE", &obts_count.to_le_bytes());
    }

    let class_keywords = t.class_keywords.get(name).cloned().unwrap_or_default();
    // Shared names (`WeaponTypeBallistic`) remap onto the template's own keyword: listed once.
    let class_names: Vec<String> = class_keywords.iter().map(|k| t.fo4_edid(*k).to_ascii_lowercase()).collect();
    let source_keywords: Vec<FormKey> = out
        .iter()
        .find(|e| e.is(b"KWDA"))
        .map(site_keys)
        .unwrap_or_default()
        .into_iter()
        .filter(|k| !starfield_class_keyword(world, *k) && !class_names.contains(&source_edid(world, *k).to_ascii_lowercase()))
        .collect();
    // A weapon with its own Starfield animation set plays it as converted FO4 clips: the
    // `convert_starfield_weapon_animations` phase gives it its own `B21_SF_<Set>WeaponAnimationKeyword`
    // and subgraph blocks, so the template's `Anims*` grip/weapon keywords (vanilla FO4 sets) stay off.
    let source_edids: Vec<String> =
        out.iter().find(|e| e.is(b"KWDA")).map(site_keys).unwrap_or_default().into_iter().map(|k| source_edid(world, k)).collect();
    let class_keywords: Vec<u32> =
        class_keywords.into_iter().filter(|k| keeps_template_anim_keyword(&source_edids, &t.fo4_edid(*k))).collect();
    let kw = keywords(t, &source_keywords, &class_keywords);
    let at = out.iter().position(|e| e.is(b"KWDA")).unwrap_or_else(|| out.iter().position(|e| e.is(b"DESC")).unwrap_or(out.len()));
    out.retain(|e| !e.is(b"KWDA"));
    out.splice(at.min(out.len())..at.min(out.len()), kw);
    let after_bounds = out.iter().position(|e| e.is(b"MODL")).map_or(out.len(), |p| p + 1);
    let block: Vec<Entry> = [b"ETYP", b"BIDS", b"BAMT", b"YNAM", b"ZNAM"].iter().filter_map(|s| tpl(&fo4, s)).collect();
    out.splice(after_bounds..after_bounds, block);
    let at = out.iter().position(|e| e.is(b"APPR") || e.is(b"OBTE")).unwrap_or(out.len());
    out.splice(at..at, tpl(&fo4, b"INRD"));

    // DNAM (offsets: fo4 schema struct): Starfield numbers over the template's.
    let mut dnam = tpl(&fo4, b"DNAM").unwrap_or_else(|| fitted(b"DNAM", &[0; 132]));
    let d = &mut dnam.data;
    put_u32(d, 0, 0);
    put_f32(d, 4, f32_at(wgen, 12).filter(|s| *s > 0.0));
    put_f32(d, 8, f32_at(wrlo, 4).filter(|s| *s > 0.0));
    // WMEL (guns bash with it too): attack speed u8, bash damage f32 @1, reach f32 @5, stagger u32 @9.
    put_f32(d, 12, f32_at(wmel, 5).filter(|r| *r > 0.0));
    put_f32(d, 55, f32_at(wmel, 1).filter(|b| *b >= 0.0).map(|b| b / damage_scale));
    if gun {
        put_f32(d, 16, f32_at(wdmg, 4).filter(|r| *r > 0.0).map(|r| r * STARFIELD_METERS_TO_FO4_UNITS));
        put_f32(d, 20, f32_at(wdmg, 8).filter(|r| *r > 0.0).map(|r| r * STARFIELD_METERS_TO_FO4_UNITS));
        put_f32(d, 24, f32_at(wfir, 11));
    }
    put_f32(d, 32, f32_at(wdmg, 12));
    if let Some(&hit) = wdmg.get(25) {
        put_u32(d, 36, u32::from(hit));
    }
    let flags = weapon_flags(wflg, wam2, wrlo, wdmg, wfir, u32_at(d, 48).unwrap_or(0));
    put_u32(d, 48, flags);
    if gun && let Some(capacity) = u32_at(wam2, 4) {
        d[52..54].copy_from_slice(&(capacity.min(u32::from(u16::MAX)) as u16).to_le_bytes());
    }
    put_f32(d, 59, f32_at(wgen, 4).map(|w| w / weight_scale));
    put_u32(d, 63, u32_at(wgen, 8).map_or(0, |v| (v as f32 / value_scale).round() as u32));
    let base = f32_at(wdmg, 0).unwrap_or(0.0) / damage_scale;
    d[67..69].copy_from_slice(&(base.round().clamp(0.0, f32::from(u16::MAX)) as u16).to_le_bytes());
    if let Some(level) = u32_at(waud, 280).filter(|l| *l <= 5) {
        put_u32(d, 69, super::serial::translate_sound_level(level));
    }
    if let Some(&bonus) = waim.get(12) {
        d[105] = bonus;
    }
    put_f32(d, 106, f32_at(wfir, 3).filter(|s| *s > 0.0));
    put_f32(d, 116, f32_at(wchg, 0));
    put_f32(d, 120, f32_at(wchg, 4));
    if let Some(stagger) = u32_at(wmel, 9).filter(|s| *s <= 4) {
        put_u32(d, 124, stagger);
    }
    if gun && let Some(ammo) = u32_at(wam2, 0).and_then(|a| key_of_sig(world, a, b"AMMO")) {
        fk_at(&mut dnam, 0, ammo);
    }

    // FNAM: fire/reload seconds, bolt, sighted transition, projectile count/override.
    let mut fnam = tpl(&fo4, b"FNAM").unwrap_or_else(|| fitted(b"FNAM", &[0; 41]));
    let f = &mut fnam.data;
    put_f32(f, 0, f32_at(wfir, 7).filter(|s| *s > 0.0));
    put_f32(f, 16, f32_at(wrlo, 0).filter(|s| *s > 0.0));
    put_f32(f, 20, f32_at(wfir, 15));
    put_f32(f, 24, f32_at(waim, 0).filter(|s| *s > 0.0));
    if gun {
        if let Some(&n) = wam2.get(20) {
            f[28] = n.max(1);
        }
    }
    // Guns fire, and grenades/mines throw, the converted Starfield projectile; a gun without one fires its ammo's.
    match u32_at(wam2, 12).and_then(|p| key_of_sig(world, p, b"PROJ")) {
        Some(p) if gun || matches!(kind.class, Class::Grenade | Class::Mine) => fk_at(&mut fnam, 29, p),
        _ if gun => put_u32(&mut fnam.data, 29, 0),
        _ => {}
    }

    let mut crdt = tpl(&fo4, b"CRDT").unwrap_or_else(|| fitted(b"CRDT", &[0; 12]));
    put_f32(&mut crdt.data, 0, f32_at(wdmg, 16).filter(|m| *m > 0.0));
    put_f32(&mut crdt.data, 4, f32_at(wchg, 8));
    if let Some(spell) = u32_at(wdmg, 20).and_then(|s| key_of_sig(world, s, b"SPEL")) {
        fk_at(&mut crdt, 8, spell);
    }
    out.extend([dnam, fnam, crdt]);
    out.extend([b"INAM"].iter().filter_map(|s| tpl(&fo4, s)));
    if let Some(list) = u32_at(wam2, 8).and_then(|l| key_of_sig(world, l, b"LVLI")).filter(|_| gun) {
        out.push(Entry::fk(b"LNAM", list));
    }
    out.extend([b"WAMD", b"WZMD"].iter().filter_map(|s| tpl(&fo4, s)));
    let dama = damage_rows(t, world, src.first(b"DAMA").unwrap_or_default(), damage_scale);
    if !dama.data.is_empty() {
        out.push(dama);
    }
    if !dropped.is_empty() {
        dropped.sort();
        dropped.dedup();
        c.decisions.push(Decision { kind: PROPERTIES_DROPPED, message: dropped.join(", ") });
    }
    if let Some((animation, receiver)) = weapon_receiver(&world.source, src) {
        c.decisions.push(Decision { kind: WEAPON_RECEIVER, message: serde_json::json!({"animation": animation, "receiver": receiver}).to_string() });
    }
    finish(c, out)
}

/// A Starfield weapon's animation subfolder and receiver model, for the NIF stage: the receiver's part
/// nodes take that folder's clips (Grendel's receiver lives in `Weapons\Bullpup`).
pub const WEAPON_RECEIVER: &str = "starfield_weapon_receiver";
const RECEIVER_ATTACH_POINT: &str = "ap_gun_receiver";

/// `(animation subfolder, receiver MODL)` of a Starfield WEAP: the `Anim<Weapon>` keyword (lowercased,
/// grips left out, as the animation conversion's `anim_set` reads it) and the `MODL` of the default
/// object template's `ap_gun_receiver` mod.
pub fn weapon_receiver(source: &Plugin, weap: &Rec) -> Option<(String, String)> {
    let animation = weap.first(b"KWDA")?.chunks_exact(4).find_map(|id| {
        let keyword = source.read(u32::from_le_bytes(id.try_into().ok()?)).map(|r| edid(&r).to_ascii_lowercase())?;
        let rest = keyword.strip_prefix("anim")?;
        (!rest.is_empty() && !rest.starts_with("grip") && rest != "onehanded").then(|| rest.to_string())
    })?;
    let default = weap.subs.iter().filter(|s| s.sig == *b"OBTS").filter_map(|s| Obts::parse(&s.data, ())).find(|o| o.default != 0)?;
    Some((animation, receiver_model(source, &default.includes, 0)?))
}

/// The `ap_gun_receiver` mod's model among `includes`, through mod collections.
fn receiver_model(source: &Plugin, includes: &[Include], depth: u8) -> Option<String> {
    includes.iter().find_map(|include| {
        let omod = source.read(include.omod)?;
        let data = OmodData::parse(omod.first(b"DATA")?, Game::Starfield)?;
        if source.read(data.attach_point).is_some_and(|k| edid(&k).eq_ignore_ascii_case(RECEIVER_ATTACH_POINT)) {
            return omod.first(b"MODL").map(zstr).filter(|m| !m.is_empty());
        }
        (depth < 2).then(|| receiver_model(source, &data.includes, depth + 1)).flatten()
    })
}

/// Model-less guns are creature natural attacks (`CreatureRangedAttack_*`, fired from a race node in Starfield). FO4
/// fires a weapon from its 3D's `ProjectileNode`, so they get the empty `DummyWeapon.nif` that vanilla creature guns
/// (`WeapBloatfly`) carry.
fn model_creature_gun(out: &mut Vec<Entry>) {
    if !out.iter().any(|e| e.is(b"MODL")) {
        let at = out.iter().position(|e| e.is(b"FULL")).or_else(|| out.iter().position(|e| e.is(b"OBND"))).map_or(0, |i| i + 1);
        out.insert(at, Entry::str(b"MODL", CREATURE_GUN_MODEL));
    }
}

/// FO4 `DNAM` flags from Starfield's twelve `WFLG` booleans and the firing/ammo/reload ones; the
/// template's other bits stay.
fn weapon_flags(wflg: &[u8], wam2: &[u8], wrlo: &[u8], wdmg: &[u8], wfir: &[u8], template: u32) -> u32 {
    const MAPPED: u32 = 0x10_0000 | 1 | 64 | 0x80_0000 | 0x2_0000 | 16 | 0x1000 | 0x2000 | 2 | 8 | 256 | 0x8000 | 0x1_0000 | 0x40_0000 | 0x100_0000;
    let on = |b: &[u8], at: usize| b.get(at) == Some(&1);
    let mut flags = template & !MAPPED;
    for (index, bit) in [(0, 0x10_0000), (1, 1), (2, 64), (3, 0x80_0000), (4, 0x2_0000), (5, 16), (6, 0x1000), (7, 0x2000)] {
        if on(wflg, index) {
            flags |= bit;
        }
    }
    for (set, bit) in [(on(wam2, 21), 2), (on(wrlo, 8), 8), (on(wdmg, 24), 256), (wfir.first() == Some(&2), 0x8000), (on(wfir, 2), 0x1_0000), (on(wfir, 19), 0x40_0000), (on(wfir, 20), 0x100_0000)] {
        if set {
            flags |= bit;
        }
    }
    flags
}

/// Starfield `DAMA` (type, amount u32, curve) → FO4 (type, amount u32); physical stimulus rows drop.
pub(super) fn damage_rows(t: &Tables, world: &World, sf: &[u8], damage_scale: f32) -> Entry {
    let mut e = fitted(b"DAMA", &[]);
    for row in sf.chunks_exact(12) {
        let (Some(dt), Some(amount)) = (u32_at(row, 0), u32_at(row, 4)) else { continue };
        if t.physical.contains(&(dt & 0xFF_FFFF)) {
            continue;
        }
        let Some(k) = key_of_sig(world, dt, b"DMGT") else { continue };
        let at = e.data.len();
        e.data.extend_from_slice(&k.local.to_le_bytes());
        e.data.extend_from_slice(&((amount as f32 / damage_scale).round() as u32).to_le_bytes());
        e.sites.push((at as u32, SiteKind::FormRef(k)));
    }
    e
}

const VALUE_INT: u8 = 0;
const VALUE_FLOAT: u8 = 1;
const VALUE_BOOL: u8 = 2;
const VALUE_FORM_INT: u8 = 4;
const VALUE_FORM_FLOAT: u8 = 6;
const FUNCTION_SET: u8 = 0;
const FUNCTION_MUL_ADD: u8 = 1;
const FO4_MIN_RANGE: u16 = 2;
const FO4_MAX_RANGE: u16 = 3;
const FO4_IS_AUTOMATIC: u16 = 25;
const FO4_DAMAGE_TYPE_VALUES: u16 = 77;
/// `WSLV`: Starfield's sound-level enum, numbered differently from FO4's.
const FO4_SOUND_LEVEL: u16 = 59;
/// FO4 form properties whose Starfield records keep a Starfield layout FO4 cannot read: aim model and
/// impact data sets (the weapon keeps its FO4 template's). Zoom maps by name ([`fo4_zoom`]).
const FORM_PROPERTIES_DROPPED: &[u16] = &[32, 60, 63];
const FO4_ZOOM: u16 = 67;
/// Starfield codes `fo4_starfield::omod::PROPERTY_MAP` leaves out: FO4 65 Enchantments (`ENCH` converts; legendary
/// effects ride it in both games).
const EXTRA_PROPERTIES: &[(u16, [u8; 4])] = &[(65, *b"WENC")];

/// Starfield `ZM_<weapon>_<sight>` -> the vanilla FO4 zoom of that magnification (scopes 2x/4x/6x, recon 4x, sniper 10x;
/// sights and irons take FO4's default).
pub fn fo4_zoom(sf_edid: &str) -> &'static str {
    let e = sf_edid.to_ascii_lowercase();
    match () {
        _ if e.contains("recon") => "ZM_Recon_Scope_x4",
        _ if e.contains("sniper") || e.contains("highpower") || e.contains("marksman") => "ZM_Standard_Scope_x10",
        _ if e.contains("longscope") || e.contains("long_scope") => "ZM_Standard_Scope_x6",
        _ if e.contains("mediumscope") || e.contains("medium_scope") => "ZM_Standard_Scope_x4",
        _ if e.contains("scope") => "ZM_Standard_Scope_x2",
        _ => "ZM_Default",
    }
}

const PROPERTY_ROW: usize = 24;
const PROPERTY_VALUE1: usize = 12;
const INCLUDE_ROW: usize = 7;

/// A Starfield property id → FO4's: four-character codes through [`PROPERTY_MAP`] backwards (and
/// [`EXTRA_PROPERTIES`]); a numeric id (`<= 0xFFFF`, FO4's own) when FO4 knows it.
pub fn fo4_property_id(code: u32) -> Option<u16> {
    let rows = || PROPERTY_MAP.iter().chain(EXTRA_PROPERTIES);
    match code {
        0..=0xFFFF => rows().map(|(id, _)| *id).find(|id| u32::from(*id) == code),
        _ => rows().find(|(_, c)| u32::from_le_bytes(*c) == code).map(|(id, _)| *id),
    }
}

/// Starfield property rows → FO4: the rows, `(row, key)` for form values, and the dropped codes.
pub fn properties(t: &Tables, world: &World, sf: &[Property], scale: [f32; 3]) -> (Vec<Property>, Vec<(usize, FormKey)>, Vec<String>) {
    let mut rows = Vec::new();
    let mut forms = Vec::new();
    let mut dropped = Vec::new();
    for p in sf {
        let code = p.property_code().to_le_bytes();
        let name = String::from_utf8_lossy(&code).into_owned();
        // A few Starfield OMODs still carry FO4's numeric ids (`unused3` zero): FO4 semantics already.
        let legacy = p.property_code() <= 0xFFFF;
        let Some(id) = fo4_property_id(p.property_code()) else {
            dropped.push(if legacy { format!("fo4 id {}", p.property_code()) } else { name });
            continue;
        };
        let id = &id;
        let mut row = Property { property: *id, unused3: [0; 2], step: 0, ..*p };
        match (*id, p.value_type) {
            _ if legacy && matches!(*id, FO4_IS_AUTOMATIC | FO4_MIN_RANGE | FO4_MAX_RANGE) => {}
            (FO4_ZOOM, VALUE_FORM_INT) => {
                let zoom = world.source.read(p.value1).filter(|r| r.sig == *b"ZOOM").map(|r| edid(&r)).unwrap_or_default();
                let Some(k) = t.fo4_key(b"ZOOM", fo4_zoom(&zoom)) else {
                    dropped.push(name);
                    continue;
                };
                row.value1 = k.local;
                forms.push((rows.len(), k));
            }
            (FO4_IS_AUTOMATIC, _) => {
                row.value_type = VALUE_BOOL;
                row.function_type = FUNCTION_SET;
                row.value1 = u32::from(p.value1 == 2);
                row.value2 = 0;
            }
            (FO4_MIN_RANGE | FO4_MAX_RANGE, VALUE_FLOAT) if p.function_type != FUNCTION_MUL_ADD => {
                row.value1 = (f32::from_bits(p.value1) * STARFIELD_METERS_TO_FO4_UNITS).to_bits();
            }
            (id, VALUE_FORM_INT | VALUE_FORM_FLOAT) => {
                let expected = FORM_PROPERTIES.iter().find(|(f, _)| *f == id).map(|(_, s)| *s);
                let physical = id == FO4_DAMAGE_TYPE_VALUES && t.physical.contains(&(p.value1 & 0xFF_FFFF));
                let k = match expected {
                    Some(sig) => key_of_sig(world, p.value1, &sig),
                    None => key(world, p.value1),
                };
                let (Some(k), false, false) = (k, FORM_PROPERTIES_DROPPED.contains(&id), physical) else {
                    dropped.push(name);
                    continue;
                };
                row.value1 = k.local;
                forms.push((rows.len(), k));
                if id == FO4_DAMAGE_TYPE_VALUES && p.function_type != FUNCTION_MUL_ADD {
                    row.value2 = (f32::from_bits(p.value2) / scale[0]).to_bits();
                }
            }
            (FO4_SOUND_LEVEL, _) if p.value_type != VALUE_FLOAT => {
                row.value1 = super::serial::translate_sound_level(p.value1);
            }
            (28..=30, _) if p.function_type != FUNCTION_MUL_ADD => {
                let s = scale[usize::from(*id - 28)];
                row.value1 = match p.value_type {
                    VALUE_INT => (p.value1 as f32 / s).round() as u32,
                    _ => (f32::from_bits(p.value1) / s).to_bits(),
                };
            }
            _ => {}
        }
        rows.push(row);
    }
    (rows, forms, dropped)
}

fn include_rows(world: &World, sf: &[Include]) -> Vec<(Include, FormKey)> {
    sf.iter().filter(|i| is_converted_mod(&world.source, i.omod)).filter_map(|i| Some((*i, key_of_sig(world, i.omod, b"OMOD")?))).collect()
}

fn row_sites(includes: &[(Include, FormKey)], include_start: usize, forms: &[(usize, FormKey)], property_start: usize) -> Vec<(u32, SiteKind)> {
    let inc = includes.iter().enumerate().map(|(i, (_, k))| ((include_start + i * INCLUDE_ROW) as u32, SiteKind::FormRef(*k)));
    let props = forms.iter().map(|(i, k)| ((property_start + i * PROPERTY_ROW + PROPERTY_VALUE1) as u32, SiteKind::FormRef(*k)));
    inc.chain(props).collect()
}

pub(super) type Rows = (Vec<Property>, Vec<(usize, FormKey)>, Vec<String>);

/// A Starfield WEAP/ARMO `OBTS` → FO4 (no filter keywords), its rows through `props`: bytes, sites,
/// dropped property codes.
pub(super) fn obts(world: &World, sf: &[u8], props: &dyn Fn(&[Property]) -> Rows) -> Option<(Vec<u8>, Vec<(u32, SiteKind)>, Vec<String>)> {
    let o = Obts::parse(sf, ())?;
    let includes = include_rows(world, &o.includes);
    let (props, forms, dropped) = props(&o.properties);
    let out = Obts { keywords: Vec::new(), includes: includes.iter().map(|(i, k)| Include { omod: k.local, ..*i }).collect(), properties: props, ..o };
    let bytes = out.encode();
    let property_start = bytes.len() - out.properties.len() * PROPERTY_ROW;
    let include_start = property_start - out.includes.len() * INCLUDE_ROW;
    Some((bytes, row_sites(&includes, include_start, &forms, property_start), dropped))
}

fn omod(t: &Tables, world: &World, c: &mut Cand, src: &Rec) -> Outcome {
    let Some(data) = src.first(b"DATA").and_then(|d| OmodData::parse(d, Game::Starfield)) else {
        return Outcome::drop(OMOD_NOT_WEAPON, "DATA does not parse");
    };
    let (form_type, (props, forms, dropped)) = match (&data.target, mod_form_type(&data)) {
        (_, Some(b"WEAP")) => {
            let kind = t.kind_of_mod(src);
            (b"WEAP", properties(t, world, &data.properties, stat_scale(kind.class, kind.energy != Energy::None)))
        }
        (_, Some(_)) => (b"ARMO", super::armor::properties(t, world, &data.properties)),
        (OmodTarget::InstanceData(name), None) => return Outcome::drop(OMOD_NOT_WEAPON, String::from_utf8_lossy(name).into_owned()),
        (OmodTarget::FormType(_), None) => return Outcome::drop(OMOD_NOT_WEAPON, "form type target"),
    };
    let includes = include_rows(world, &data.includes);
    let attach_point = key_of_sig(world, data.attach_point, b"KYWD");
    let slots: Vec<FormKey> = data.attach_parent_slots.iter().filter_map(|k| key_of_sig(world, *k, b"KYWD")).collect();
    let fo4 = OmodData {
        target: OmodTarget::FormType(u32::from_le_bytes(*form_type)),
        attach_point: attach_point.map_or(0, |k| k.local),
        attach_parent_slots: slots.iter().map(|k| k.local).collect(),
        items: Vec::new(),
        includes: includes.iter().map(|(i, k)| Include { omod: k.local, ..*i }).collect(),
        properties: props,
        ..data
    };
    let bytes = fo4.encode();
    let property_start = bytes.len() - fo4.properties.len() * PROPERTY_ROW;
    let include_start = property_start - fo4.includes.len() * INCLUDE_ROW;
    let mut entry = fitted(b"DATA", &bytes);
    entry.sites = row_sites(&includes, include_start, &forms, property_start);
    entry.sites.extend(attach_point.map(|k| (16, SiteKind::FormRef(k))));
    entry.sites.extend(slots.iter().enumerate().map(|(i, k)| ((24 + i * 4) as u32, SiteKind::FormRef(*k))));

    // Starfield's header bit 8 on OMODs is no FO4 OMOD flag.
    c.rec.flags &= !0x100;
    if is_empty_legendary_slot(c.rec.flags, &data.properties) {
        c.rec.flags &= !LEGENDARY_MOD_FLAG;
    }
    let mut out = keep(c, &[b"EDID", b"FULL", b"DESC", b"MODL", b"MNAM", b"LNAM", b"NAM1"]);
    let at = out.iter().position(|e| e.is(b"MNAM")).unwrap_or(out.len());
    out.insert(at, entry);
    if !dropped.is_empty() {
        let mut dropped = dropped;
        dropped.sort();
        dropped.dedup();
        c.decisions.push(Decision { kind: PROPERTIES_DROPPED, message: dropped.join(", ") });
    }
    finish(c, out)
}

/// The FO4 form type a Starfield OMOD converts for: weapon and armor instance-data mods.
fn mod_form_type(data: &OmodData) -> Option<&'static Sig> {
    match &data.target {
        OmodTarget::InstanceData(name) if name == WEAPON_INSTANCE => Some(b"WEAP"),
        OmodTarget::InstanceData(name) if name == super::armor::ARMOR_INSTANCE => Some(b"ARMO"),
        _ => None,
    }
}

fn is_converted_mod(source: &Plugin, raw: u32) -> bool {
    source.read(raw).filter(|r| r.sig == *b"OMOD").and_then(|r| r.first(b"DATA").and_then(|d| OmodData::parse(d, Game::Starfield))).is_some_and(|d| mod_form_type(&d).is_some())
}

const HAS_PERK: u16 = 448;
const IS_RESEARCH_COMPLETE: u16 = 874;
/// Starfield.esm `WorkbenchIndustrialKeyword`: the bench of the `co_mfg*` recipes that name none.
const SF_WORKBENCH_INDUSTRIAL_KEYWORD: u32 = 0x0A_A209;
/// Bench keyword words of the Alchemy-type benches FO4 crafts at (cooking, chem lab, industrial).
const CRAFT_BENCHES: [&str; 3] = ["Cooking", "Chem", "Industrial"];
/// Direct (non-resource) component rows FO4 keeps as items.
const ITEM_SIGS: [&Sig; 7] = [b"ALCH", b"MISC", b"AMMO", b"BOOK", b"WEAP", b"ARMO", b"KEYM"];

/// FO4 `FVPA` rows (form, count) summed per form: an IRES row names its seeded CMPO, a direct item row the item. The
/// sites hold the source keys for [`bake_sites`]; the unmatched rows' EditorIDs come back.
fn components(world: &World, src: &Rec) -> (Entry, Vec<String>) {
    let source = &world.source;
    let mut rows: Vec<(FormKey, u32)> = Vec::new();
    let mut unmatched = Vec::new();
    for row in src.first(b"FVPA").unwrap_or_default().chunks_exact(12) {
        let (Some(form), Some(count)) = (u32_at(row, 0), u32_at(row, 4)) else { continue };
        let kept = world.source_key(form).filter(|k| match source.sig(form) {
            Some(s) if s == *b"IRES" => world.mapper.contains_key(k),
            Some(s) => ITEM_SIGS.contains(&&s),
            None => false,
        });
        match kept {
            Some(k) => match rows.iter_mut().find(|(r, _)| *r == k) {
                Some((_, n)) => *n += count,
                None => rows.push((k, count)),
            },
            None => unmatched.push(source.read(form).map(|r| edid(&r)).unwrap_or_else(|| format!("{form:06X}"))),
        }
    }
    let mut fvpa = fitted(b"FVPA", &rows.iter().flat_map(|(k, n)| [k.local.to_le_bytes(), n.to_le_bytes()].concat()).collect::<Vec<u8>>());
    fvpa.sites = rows.iter().enumerate().map(|(i, (k, _))| ((i * 8) as u32, SiteKind::FormRef(*k))).collect();
    (fvpa, unmatched)
}

fn bench_edid(source: &Plugin, src: &Rec) -> String {
    src.first(b"BNAM").and_then(|d| u32_at(d, 0)).and_then(|b| source.read(b)).map(|r| edid(&r)).unwrap_or_default()
}

fn craft_bench(bench: &str) -> bool {
    bench.starts_with("Workbench") && CRAFT_BENCHES.iter().any(|w| bench.contains(w))
}

/// Why a recipe that makes no converted OMOD stays out (its class), or `None` for a cooking, chem or
/// industrial recipe of an ALCH, MISC or AMMO.
pub fn dropped_class(source: &Plugin, src: &Rec) -> Option<String> {
    let e = edid(src);
    let bench = bench_edid(source, src);
    let made = src.first(b"CNAM").and_then(|d| u32_at(d, 0)).and_then(|m| source.sig(m));
    let made_name = made.map_or("nothing".to_string(), |s| String::from_utf8_lossy(&s).into_owned());
    let class = match () {
        _ if e.starts_with("co_Resource_") => "resource_link",
        _ if e.starts_with("co_MissionSupplyNeed") => "mission_supply",
        _ if e.starts_with("co_StnMod") => "station",
        _ if bench == "WorkbenchShipBuildingKeyword" || e.starts_with("co_SM") || e.starts_with("xco_SMS") => "ship",
        _ if bench.starts_with("OutpostCategory") || e.starts_with("co_OPPod") => "outpost",
        _ if craft_bench(&bench) || e.starts_with("co_mfg") => {
            return (!made.is_some_and(|s| matches!(&s, b"ALCH" | b"MISC" | b"AMMO"))).then(|| format!("craft_{made_name}"));
        }
        _ => return Some(format!("other_{made_name}")),
    };
    Some(class.to_string())
}

fn recipe(t: &Tables, world: &World, c: &mut Cand, src: &Rec) -> Outcome {
    let source = &world.source;
    let made = src.first(b"CNAM").and_then(|d| u32_at(d, 0)).unwrap_or(0);
    if !is_converted_mod(source, made) {
        return match dropped_class(source, src) {
            Some(class) => Outcome::drop(RECIPE_SKIPPED, class),
            None => crafted(world, c, src),
        };
    }
    let Some(omod_key) = key(world, made) else { return Outcome::drop(RECIPE_SKIPPED, "OMOD") };
    let energy = source.read(made).map(|o| t.kind_of_mod(&o)).is_some_and(|k| k.energy != Energy::None);
    let (fvpa, unmatched) = components(world, src);

    let perks: Vec<FormKey> = src
        .subs
        .iter()
        .filter(|s| s.sig == *b"CTDA" && u16::from_le_bytes([s.data[8], s.data[9]]) == IS_RESEARCH_COMPLETE)
        .filter_map(|s| u32_at(&s.data, 12))
        .filter_map(|p| source.read(p).map(|r| edid(&r)))
        .filter_map(|e| perk_for_research(&e, energy))
        .filter_map(|p| t.fo4_key(b"PERK", &p))
        .collect();

    let mut out = keep(c, &[b"EDID", b"DESC", b"CNAM"]);
    let desc_at = out.iter().position(|e| e.is(b"DESC")).unwrap_or(1.min(out.len()));
    out.insert(desc_at, fvpa);
    let cnam_at = out.iter().position(|e| e.is(b"CNAM")).unwrap_or(out.len());
    for perk in perks.iter().take(1) {
        let mut ctda = [0u8; 32];
        ctda[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        ctda[8..10].copy_from_slice(&HAS_PERK.to_le_bytes());
        ctda[28..32].copy_from_slice(&(-1i32).to_le_bytes());
        let mut e = fitted(b"CTDA", &ctda);
        fk_at(&mut e, 12, *perk);
        out.insert(cnam_at, e);
    }
    if !out.iter().any(|e| e.is(b"CNAM")) {
        out.push(Entry::fk(b"CNAM", omod_key));
    }
    out.push(fitted(b"INTV", &[1, 0, 0, 0]));
    if !unmatched.is_empty() {
        c.decisions.push(Decision { kind: COMPONENTS_DROPPED, message: unmatched.join(", ") });
    }
    finish(c, out)
}

/// A cooking, chem or industrial recipe at its converted Alchemy-type bench: the bench keyword (the
/// industrial one for a `co_mfg*` at another bench or none), components, the lowered conditions (research rows ride
/// the condition carrier), the created object and `INTV` = Amount Produced, the filter keywords.
fn crafted(world: &World, c: &mut Cand, src: &Rec) -> Outcome {
    let (fvpa, unmatched) = components(world, src);
    let amount = src.first(b"NNAM").and_then(|d| d.get(..2)).map_or(1, |d| u16::from_le_bytes([d[0], d[1]]).max(1));
    let entries = take(c);
    let pick = |sigs: &[&Sig]| entries.iter().filter(|e| sigs.contains(&&e.sig)).cloned().collect::<Vec<Entry>>();
    let mut out = pick(&[b"EDID"]);
    out.push(fvpa);
    out.extend(pick(&[b"DESC"]));
    out.extend(pick(&[b"CTDA", b"CIS1", b"CIS2"]));
    out.extend(pick(&[b"CNAM"]).into_iter().take(1));
    match pick(&[b"BNAM"]).into_iter().next().filter(|_| craft_bench(&bench_edid(&world.source, src))) {
        Some(bench) => out.push(bench),
        None => out.extend(key_of_sig(world, SF_WORKBENCH_INDUSTRIAL_KEYWORD, b"KYWD").map(|k| Entry::fk(b"BNAM", k))),
    }
    out.extend(pick(&[b"FNAM"]));
    out.push(fitted(b"INTV", &[amount.to_le_bytes(), [0, 0]].concat()));
    if !unmatched.is_empty() {
        c.decisions.push(Decision { kind: COMPONENTS_DROPPED, message: unmatched.join(", ") });
    }
    finish(c, out)
}

fn ammo(t: &Tables, world: &World, c: &mut Cand, src: &Rec) -> Outcome {
    let fo4 = t.fo4_rec(b"AMMO", "Ammo10mm");
    let mut out = keep(c, &[b"EDID", b"OBND", b"FULL", b"MODL", b"DESC", b"KSIZ", b"KWDA", b"ONAM", b"NAM1"]);
    let at = out.iter().position(|e| e.is(b"DESC")).unwrap_or(out.len());
    if let Some(fo4) = &fo4 {
        out.splice(at..at, [b"YNAM", b"ZNAM"].iter().filter_map(|s| tpl(fo4, s)));
    }
    if let Some(data) = src.first(b"DATA").filter(|d| d.len() == 8) {
        let value = (u32_at(data, 0).unwrap_or(0) as f32 / AMMO_VALUE_SCALE).round() as u32;
        let at = out.iter().position(|e| e.is(b"ONAM")).unwrap_or(out.len());
        out.insert(at, fitted(b"DATA", &[value.to_le_bytes(), data[4..8].try_into().unwrap()].concat()));
    }
    if let Some(dnam) = src.first(b"DNAM").filter(|d| d.len() == 16) {
        let mut e = fitted(b"DNAM", dnam);
        match u32_at(dnam, 0).and_then(|p| key_of_sig(world, p, b"PROJ")) {
            Some(p) => fk_at(&mut e, 0, p),
            None => put_u32(&mut e.data, 0, 0),
        }
        let at = out.iter().position(|e| e.is(b"ONAM")).unwrap_or(out.len());
        out.insert(at, e);
    }
    finish(c, out)
}

fn projectile(t: &Tables, world: &World, c: &mut Cand, src: &Rec) -> Outcome {
    let kind = t.projectiles.get(&c.source.local).copied().unwrap_or_else(|| projectile_kind_by_name(&edid(src)));
    let name = projectile_template(kind);
    let Some(fo4) = t.fo4_rec(b"PROJ", name) else { return Outcome::drop(TEMPLATE_MISSING, format!("{FO4_MASTER} {name}")) };
    let prod = src.first(b"PROD").unwrap_or_default();
    let mut out = keep(c, &[b"EDID", b"OBND", b"FULL"]);
    // MODT/NAM2 model info stay behind: older vanilla records keep a pre-v131 layout FO4 rejects at v131.
    out.extend([b"MODL", b"DATA"].iter().filter_map(|s| tpl(&fo4, s)));
    let mut dnam = tpl(&fo4, b"DNAM").unwrap_or_else(|| fitted(b"DNAM", &[0; 93]));
    let kind_u16 = dnam.data.get(2..4).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    let d = &mut dnam.data;
    put_f32(d, 4, f32_at(prod, 4));
    // FO4 missile (1) and lobber (2) projectiles fly at their speed; beams stay the template's hitscan.
    if matches!(kind_u16, 1 | 2) {
        put_f32(d, 8, f32_at(prod, 8).filter(|s| *s > 0.0).map(|s| s * STARFIELD_METERS_TO_FO4_UNITS));
    }
    put_f32(d, 12, f32_at(prod, 12).filter(|r| *r > 0.0).map(|r| r * STARFIELD_METERS_TO_FO4_UNITS));
    put_f32(d, 48, f32_at(prod, 44));
    put_f32(d, 64, f32_at(prod, 52));
    put_f32(d, 72, f32_at(prod, 60).filter(|l| *l > 0.0));
    if let Some(expl) = u32_at(prod, 32).and_then(|e| key_of_sig(world, e, b"EXPL")) {
        let flags = u16::from_le_bytes([d[0], d[1]]) | 0x2;
        d[0..2].copy_from_slice(&flags.to_le_bytes());
        fk_at(&mut dnam, 32, expl);
    }
    out.push(dnam);
    out.extend(tpl(&fo4, b"NAM1"));
    let level = src.first(b"VNAM").and_then(|v| u32_at(v, 0)).filter(|l| *l <= 5).map(super::serial::translate_sound_level);
    out.extend(level.map(|l| fitted(b"VNAM", &l.to_le_bytes())).or_else(|| tpl(&fo4, b"VNAM")));
    finish(c, out)
}

/// OMOD header 0x10: FO4's `ExtraDataList::GetLegendaryMod` reads any attached mod with it as the
/// item's legendary effect (Pip-Boy star, B21_Legendary, FusionHUD).
const LEGENDARY_MOD_FLAG: u32 = 0x10;
const FUNCTION_REMOVE: u8 = 2;

/// Starfield's `mod_Legendary_*_4_None` slot fillers sit in every weapon/armor default template with
/// the legendary flag and only remove a keyword (`DontShowInUI`): no effect, so not legendary in FO4.
fn is_empty_legendary_slot(flags: u32, properties: &[Property]) -> bool {
    flags & LEGENDARY_MOD_FLAG != 0 && properties.iter().all(|p| p.function_type == FUNCTION_REMOVE)
}

fn keeps_template_anim_keyword<S: AsRef<str>>(source_edids: &[S], fo4_edid: &str) -> bool {
    let own_animations = source_edids.iter().any(|e| e.as_ref().starts_with("AnimGrip") || e.as_ref() == "AnimOneHanded");
    !(own_animations && fo4_edid.to_ascii_lowercase().starts_with("anims"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RescueAxe's include 2C0FAB (`mod_RescueAxe_Quality_TiersAny`, target `NONE`) never converts.
    #[test]
    fn includes_of_mods_that_do_not_convert_drop() {
        use conv_codecs::Codec;
        use conv_translate::world::RunConfig;
        use std::sync::Arc;
        let omod = |form_id, class: &[u8]| {
            let data = OmodData { unknown_bool1: 0, unknown_bool2: 0, target: OmodTarget::InstanceData(class.to_vec()), max_rank: 0, level_tier_scaled_offset: 0, attach_point: 0, attach_parent_slots: vec![], items: vec![], includes: vec![], properties: vec![] }.encode();
            Rec { sig: *b"OMOD", form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![conv_core::plugin::Sub { sig: *b"DATA", data }] }
        };
        let source = Plugin::from_records("Starfield.esm", &[], &[omod(0x2C_0FAB, b"NONE"), omod(0x2F_B3F8, WEAPON_INSTANCE)]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Starfield.esm".into(), target_localized: true };
        let w = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let include = |omod| Include { omod, attach_point_index: 0, optional: 0, dont_use_all: 0 };
        let rows = include_rows(&w, &[include(0x2C_0FAB), include(0x2F_B3F8)]);
        assert_eq!(rows.iter().map(|(i, _)| i.omod).collect::<Vec<_>>(), [0x2F_B3F8]);
    }

    /// Grendel: `AnimGripExtended` + `AnimGrendel`, default template -> a collection -> the receiver mod in `Weapons\Bullpup`.
    #[test]
    fn weapon_receiver_is_the_default_templates_receiver_mod_model() {
        let rec = |sig: &[u8; 4], form_id, subs: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig: *sig,
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: subs.into_iter().map(|(sig, data)| conv_core::plugin::Sub { sig: *sig, data }).collect(),
        };
        let z = |s: &str| [s.as_bytes(), &[0]].concat();
        let keyword = |id, name: &str| rec(b"KYWD", id, vec![(b"EDID", z(name))]);
        let include = |omod| Include { omod, attach_point_index: 0, optional: 0, dont_use_all: 0 };
        let omod = |id, attach_point, includes: Vec<Include>, model: Option<&str>| {
            let data = OmodData { unknown_bool1: 0, unknown_bool2: 0, target: OmodTarget::InstanceData(WEAPON_INSTANCE.to_vec()), max_rank: 0, level_tier_scaled_offset: 0, attach_point, attach_parent_slots: vec![], items: vec![], includes, properties: vec![] };
            let mut subs = vec![(b"DATA", data.encode())];
            subs.extend(model.map(|m| (b"MODL", z(m))));
            rec(b"OMOD", id, subs)
        };
        let obts = |default, includes| Obts { level_min: 0, unknown1: 0, level_max: 0, unknown2: 0, parent_combination_index: -1, default, keywords: vec![], min_level_for_ranks: 0, alt_levels_per_tier: 0, includes, properties: vec![] }.encode();
        let kwda = [0x10u32, 0x11].iter().flat_map(|k| k.to_le_bytes()).collect();
        let weap = rec(b"WEAP", 0x40, vec![(b"KWDA", kwda), (b"OBTS", obts(0, vec![include(0x31)])), (b"OBTS", obts(1, vec![include(0x30), include(0x32)]))]);
        let records = [
            keyword(0x10, "AnimGripExtended"),
            keyword(0x11, "AnimGrendel"),
            keyword(0x20, "ap_gun_receiver"),
            keyword(0x21, "ap_gun_Mag"),
            omod(0x30, 0x21, vec![], Some("Weapons\\Bullpup\\Bullpup_Mag.nif")),
            omod(0x31, 0x20, vec![], Some("Weapons\\Bullpup\\Old_Receiver.nif")),
            omod(0x32, 0, vec![include(0x33)], None),
            omod(0x33, 0x20, vec![], Some("Weapons\\Bullpup\\Bullpup_Receiver.nif")),
            weap.clone(),
        ];
        let source = Plugin::from_records("Starfield.esm", &[], &records).unwrap();
        assert_eq!(weapon_receiver(&source, &weap), Some(("grendel".into(), "Weapons\\Bullpup\\Bullpup_Receiver.nif".into())));
    }

    #[test]
    fn legendary_none_slot_fillers_are_not_legendary() {
        let prop = |function_type, property| Property { value_type: VALUE_FORM_INT, unused1: [0; 3], function_type, unused2: [0; 3], property, unused3: [0; 2], value1: 0x37_4EFA, value2: 0, step: 0 };
        // mod_Legendary_Wep_4_None: removes DontShowInUI and nothing else.
        assert!(is_empty_legendary_slot(0x10, &[prop(FUNCTION_REMOVE, 31)]));
        // mod_Legendary_Wep_1_ExtendedMag: adds an enchantment/keyword besides.
        assert!(!is_empty_legendary_slot(0x10, &[prop(FUNCTION_REMOVE, 31), prop(FUNCTION_MUL_ADD, 31)]));
        assert!(!is_empty_legendary_slot(0, &[prop(FUNCTION_REMOVE, 31)]), "not a legendary mod");
    }

    #[test]
    fn modelless_guns_take_the_fo4_creature_gun_model() {
        let sigs = |out: &[Entry]| out.iter().map(|e| String::from_utf8_lossy(&e.sig).into_owned()).collect::<Vec<_>>().join(" ");
        let mut natural = vec![Entry::str(b"EDID", "CreatureRangedAttack_Mouth1_Base"), Entry::bytes(b"OBND", &[0; 12]), Entry::str(b"FULL", "Spit"), Entry::bytes(b"KWDA", &[0; 4])];
        model_creature_gun(&mut natural);
        assert_eq!(sigs(&natural), "EDID OBND FULL MODL KWDA");
        assert_eq!(natural[3].data, b"Weapons\\DummyWeapon.nif\0");
        let mut rifle = vec![Entry::str(b"EDID", "Grendel"), Entry::str(b"MODL", "Weapons\\Grendel.nif")];
        model_creature_gun(&mut rifle);
        assert_eq!(sigs(&rifle), "EDID MODL", "a modelled gun keeps its own");
    }

    #[test]
    fn weapons_with_a_starfield_anim_set_drop_the_template_anims_keywords() {
        let own = ["AnimGripPistol", "AnimUrbanEagle"];
        assert!(!keeps_template_anim_keyword(&own, "AnimsCombatRifle"));
        assert!(!keeps_template_anim_keyword(&["AnimOneHanded", "AnimKnife"], "AnimsGripRifleStraight"));
        assert!(keeps_template_anim_keyword(&own, "WeaponTypeRifle"));
        assert!(keeps_template_anim_keyword(&["WeaponTypeBallistic"], "AnimsCombatRifle"), "no set: template animations stay");
    }

    #[test]
    fn kinds_follow_type_keywords_and_energy_rows() {
        let energy_row: Vec<u8> = [DT_ENERGY, 10, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(classify(9, &[KW_PISTOL], &[]).class, Class::Pistol);
        assert_eq!(classify(9, &[KW_PISTOL, KW_SHOTGUN], &[]).class, Class::Shotgun);
        assert_eq!(classify(9, &[KW_MINIGUN], &[]).class, Class::Heavy);
        assert_eq!(classify(9, &[KW_EXPLOSIVE], &[]).class, Class::Launcher);
        assert_eq!(classify(9, &[], &energy_row).energy, Energy::Laser, "Solstice: a dtEnergy row");
        assert_eq!(classify(9, &[KW_PARTICLE], &energy_row).energy, Energy::Particle);
        assert_eq!(classify(2, &[], &energy_row).energy, Energy::None, "melee is never an energy gun");
        assert_eq!(classify(10, &[], &[]).class, Class::Grenade);
        assert_eq!(classify(11, &[], &[]).class, Class::Mine);
        assert_eq!(classify(0, &[], &[]).class, Class::Unarmed);
    }

    #[test]
    fn research_property_codes_and_flags_map_to_fo4() {
        assert_eq!(perk_for_research("Weapon_Research_OpticsSights_01", false).as_deref(), Some("GunNut01"));
        assert_eq!(perk_for_research("Weapon_Research_Internal_03", true).as_deref(), Some("Science03"));
        assert_eq!(perk_for_research("Weapon_Research_Blades_02", false).as_deref(), Some("Blacksmith02"));
        assert_eq!(perk_for_research("Armor_Research_01", false), None);
        assert_eq!(perk_for_research("Equipment_Research_Spacesuit_02", false).as_deref(), Some("Armorer02"));
        {
            let code = |c: &[u8; 4]| u32::from_le_bytes(*c);
            assert_eq!(fo4_property_id(code(b"WDMG")), Some(28));
            assert_eq!(fo4_property_id(code(b"FTYP")), Some(25));
            assert_eq!(fo4_property_id(code(b"ZDTA")), Some(67));
            assert_eq!(fo4_property_id(code(b"WENC")), Some(65), "enchantments convert now");
            assert_eq!(fo4_property_id(29), Some(29), "a legacy FO4 numeric id");
            assert_eq!(fo4_property_id(code(b"WSPS")), None, "no FO4 counterpart");
            assert_eq!(fo4_zoom("ZM_Grendel_ShortScope"), "ZM_Standard_Scope_x2");
            assert_eq!(fo4_zoom("ZM_Orion_ReconScope"), "ZM_Recon_Scope_x4");
            assert_eq!(fo4_zoom("ZM_Orion_MediumScope"), "ZM_Standard_Scope_x4");
            assert_eq!(fo4_zoom("ZM_Eon_ReflexSight"), "ZM_Default");
        }
        {
            let mut wflg = [0u8; 12];
            wflg[0] = 1; // non-playable
            let wfir = [2u8; 1]; // full auto
            let flags = weapon_flags(&wflg, &[0; 23], &[0; 10], &[0; 62], &wfir, 0x4 | 0x8000);
            assert_eq!(flags, 0x10_0000 | 0x8000 | 0x4, "template's unmapped bit stays, automatic from WFIR");
            assert_eq!(weapon_flags(&[0; 12], &[0; 23], &[0; 10], &[0; 62], &[0; 45], 0x8000), 0, "semi-auto clears the template's automatic bit");
        }
    }

    #[test]
    fn crafting_recipes_keep_their_bench_and_the_rest_drop_by_class() {
        use crate::translate::resources::tests::{rec, row, world_with, z};
        let id = |v: u32| v.to_le_bytes().to_vec();
        let cobj = |form: u32, e: &str, bench: Option<u32>, made: u32| {
            let mut subs = vec![(b"EDID", z(e))];
            subs.extend(bench.map(|b| (b"BNAM", id(b))));
            subs.push((b"FVPA", [row(0x0057C1, 2), row(0x0057C7, 1), row(0x000600, 1), row(0x0057C1, 1)].concat()));
            subs.push((b"CNAM", id(made)));
            subs.push((b"NNAM", vec![11, 0]));
            rec(b"COBJ", form, &subs.iter().map(|(s, d)| (*s, d.clone())).collect::<Vec<_>>())
        };
        let w = world_with(vec![
            rec(b"KYWD", 0x102152, &[(b"EDID", z("WorkbenchCookingKeyword"))]),
            rec(b"KYWD", SF_WORKBENCH_INDUSTRIAL_KEYWORD, &[(b"EDID", z("WorkbenchIndustrialKeyword"))]),
            rec(b"KYWD", 0x000500, &[(b"EDID", z("WorkbenchShipBuildingKeyword"))]),
            rec(b"ALCH", 0x000600, &[(b"EDID", z("Food"))]),
            rec(b"STAT", 0x000601, &[(b"EDID", z("ShipPart"))]),
            cobj(0x000700, "co_Food", Some(0x102152), 0x000600),
            cobj(0x000701, "co_mfg_Tier01_Magnet", None, 0x005568),
            cobj(0x000702, "co_SM_Hab", Some(0x000500), 0x000601),
            cobj(0x000703, "co_Odd", Some(0x102152), 0x000601),
        ]);
        let class = |raw| dropped_class(&w.source, &w.source.read(raw).unwrap());
        assert_eq!([class(0x000700), class(0x000701), class(0x000702), class(0x000703), class(0x05EF54)], [None, None, Some("ship".into()), Some("craft_STAT".into()), Some("resource_link".into())]);

        let mut w = w;
        let mut state = conv_translate::driver::mapper::MapperState::new(conv_translate::driver::mapper_options(&w), Arc::new(Default::default()));
        crate::translate::resources::seed(&mut w, &mut state).unwrap();
        let src = w.source.read(0x000701).unwrap();
        let mut c = crate::translate::records::tests::cand(b"COBJ", vec![Entry::str(b"EDID", "co_mfg_Tier01_Magnet"), Entry::bytes(b"CTDA", &[0; 32]), Entry::fk(b"CNAM", w.source_key(0x005568).unwrap())]);
        crafted(&w, &mut c, &src);
        let sigs: Vec<Sig> = c.rec.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, [*b"EDID", *b"FVPA", *b"CTDA", *b"CNAM", *b"BNAM", *b"INTV"]);
        let fvpa_sites: Vec<FormKey> = c.rec.sites.iter().filter(|s| s.sub == 1).filter_map(|s| match s.kind { SiteKind::FormRef(k) => Some(k), _ => None }).collect();
        assert_eq!(fvpa_sites, [w.source_key(0x0057C1).unwrap(), w.source_key(0x000600).unwrap()], "lead summed, the unseeded IRES gone, the ALCH kept");
        assert_eq!(c.rec.subs[1].data[4..8], 3u32.to_le_bytes());
        assert_eq!(c.rec.sites.iter().find(|s| s.sub == 4).map(|s| s.kind.clone()), Some(SiteKind::FormRef(w.source_key(SF_WORKBENCH_INDUSTRIAL_KEYWORD).unwrap())), "the industrial bench");
        assert_eq!(c.rec.subs[5].data, [11, 0, 0, 0]);
        assert_eq!(c.decisions.iter().map(|d| (d.kind, d.message.as_str())).collect::<Vec<_>>(), [(COMPONENTS_DROPPED, "ResTest")]);
    }
}
