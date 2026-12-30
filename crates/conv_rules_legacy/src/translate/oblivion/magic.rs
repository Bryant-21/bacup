//! Oblivion magic on FO4 (B21_ImperialCity runs what FO4 cannot; FusionFramework owns Magicka consumption).
//!
//! TES4 items name their effects by a 4-character code (`EFID`), and attribute and skill effects take the actor value per use
//! (`EFIT`). FO4 effects are `MGEF` records that bind one actor value, casting type and delivery, so [`seed`] allocates one
//! generated `MGEF` per (code, actor value or effect script, casting type, delivery) the items use, and [`lower`] points each
//! item's `EFID` at it. [`emit`] writes the effects after the driver: the FO4 archetype that matches the TES4 behavior, else a
//! Script-archetype effect the runtime runs.
//!
//! SPEL, ENCH, ALCH and INGR stay themselves. Soul gems, apparatus and sigil stones become MISC (FO4 has no such forms) and keep
//! their data in the runtime catalog [`catalog_json`] writes to `F4SE/Plugins/B21_ImperialCity/Magic/<output plugin>.json`
//! (`version` 1; FormKeys are `"XXXXXX:Plugin.esm"`, actor values TES4 indices, -1 none):
//!
//! - `effects[]`: Script-archetype effects: `mgef`, `code`, `actor_value`, `resist` (TES4 resist actor value),
//!   `flags` (TES4 `MGEF` flags), `assoc` (converted summoned creature / bound item, or null),
//!   `source_script` (source `SCPT` of a script effect, or null). Magnitude, area and duration stay on the item.
//! - `spells[]`: castable spells for the Magicka pool (`spell`, `cost` = the `SPEL` cost, `level` 0-4 mastery).
//! - `ingredients[]`: `ingredient`, `effects` in source order (discovery order; null = unconvertible effect).
//! - `soul_gems[]`: `gem`, `capacity`, `soul` (TES4 soul levels 0-5).
//! - `apparatus[]`: `item`, `kind` (0 mortar and pestle, 1 alembic, 2 calcinator, 3 retort), `quality`.
//! - `sigil_stones[]`: `item`, `uses`, `effects[]` (`mgef`, `magnitude`, `area`, `duration`).

use std::collections::BTreeMap;

use conv_core::error::ConversionError;
use conv_core::plugin::{Sig, Sub};
use conv_translate::default::zstring;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::Cand;
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, LStr, Site, SiteKind};
use conv_translate::world::{Outcome, Warning, World};
use serde::Serialize;

use super::super::fields::{edit, Entry};
use super::progression;

const REGISTRY: &str = "oblivion/magic";
const CATALOG_REGISTRY: &str = "oblivion/magic-catalog";
pub const RUNTIME_DIR: &str = "F4SE/Plugins/B21_ImperialCity/Magic";
const FO4: &str = "Fallout4.esm";
const ITEM_SIGNATURES: [Sig; 5] = [*b"SPEL", *b"ENCH", *b"ALCH", *b"INGR", *b"SGST"];

const USE_WEAPON: u32 = 0x1_0000;
const USE_ARMOR: u32 = 0x2_0000;
const USE_CREATURE: u32 = 0x4_0000;
const USE_SKILL: u32 = 0x8_0000;
const USE_ATTRIBUTE: u32 = 0x10_0000;
const USE_ACTOR_VALUE: u32 = 0x100_0000;
/// TES4 → FO4 MGEF flags: hostile, recover, detrimental, no duration / magnitude / area, FX persist.
const FLAGS: [(u32, u32); 7] = [(1, 1), (2, 2), (4, 4), (0x80, 0x200), (0x100, 0x400), (0x200, 0x800), (0x400, 0x1000)];

const CONSTANT: u8 = 0;
const FIRE_AND_FORGET: u8 = 1;
const SELF: u8 = 0;
const CONTACT: u8 = 1;
/// FO4 Target Actor: the TES4 target range. TES4 names a bolt model and speed, not a projectile record, and an NPC that
/// carries an FO4 Aimed item without a projectile crashes the game when it picks its weapon for a fight.
const TARGET_ACTOR: u8 = 3;

const SCRIPT: u32 = 1;
const BOUND_WEAPON: u32 = 17;
const SUMMON_CREATURE: u32 = 18;
/// TES4 effect code → the FO4 archetype with the same behavior. Every other code is a Script effect.
const NATIVE: &[(&[u8; 4], u32)] = &[
    (b"ABAT", 4), (b"ABFA", 4), (b"ABHE", 4), (b"ABSK", 4), (b"ABSP", 4),
    (b"BRDN", 0), (b"FTHR", 0),
    (b"CALM", 6), (b"DEMO", 7), (b"FRNZ", 8), (b"RALY", 38),
    (b"CUDI", 3), (b"CUPA", 27), (b"CUPO", 29), (b"DSPL", 2), (b"DTCT", 19),
    (b"DGAT", 0), (b"DGFA", 0), (b"DGHE", 0), (b"DGSP", 0),
    (b"DRAT", 0), (b"DRFA", 0), (b"DRHE", 0), (b"DRSK", 0), (b"DRSP", 0),
    (b"FIDG", 0), (b"FRDG", 0), (b"SHDG", 0),
    (b"FOAT", 34), (b"FOFA", 34), (b"FOHE", 34), (b"FOSK", 34), (b"FOSP", 34),
    (b"INVI", 11), (b"LGHT", 12), (b"LOCK", 15), (b"OPEN", 16), (b"NEYE", 14), (b"PARA", 21), (b"REAN", 22),
    (b"REAT", 0), (b"REFA", 0), (b"REHE", 0), (b"RESP", 0),
    (b"RSFI", 0), (b"RSFR", 0), (b"RSPO", 0), (b"RSSH", 0), (b"WABR", 0),
    (b"WKFI", 0), (b"WKFR", 0), (b"WKPO", 0), (b"WKSH", 0),
];

#[derive(Clone)]
pub struct Effect {
    pub source: FormKey,
    pub flags: u32,
    pub base_cost: f32,
    pub assoc: u32,
    pub school: u32,
    pub resist: i32,
    pub light: u32,
    pub casting_sound: u32,
    pub hit_sound: u32,
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ItemEffect {
    pub code: [u8; 4],
    pub magnitude: u32,
    pub area: u32,
    pub duration: u32,
    pub range: u32,
    pub actor_value: i32,
    pub script: Option<ScriptEffect>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScriptEffect {
    pub script: u32,
    pub school: u32,
    pub hostile: bool,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Variant {
    pub code: [u8; 4],
    pub actor_value: i32,
    pub script: Option<FormKey>,
    pub casting: u8,
    pub delivery: u8,
}

#[derive(Default)]
pub struct Magic {
    pub effects: BTreeMap<[u8; 4], Effect>,
    pub variants: BTreeMap<Variant, (FormKey, Option<ScriptEffect>)>,
}

fn magic(world: &World) -> Option<&Magic> {
    world.registries.try_get::<Magic>(REGISTRY)?.first()
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn f32_at(b: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn source_effect(source: FormKey, rec: &conv_core::plugin::Rec) -> Option<([u8; 4], Effect)> {
    let code: [u8; 4] = rec.first(b"EDID")?.get(..4)?.try_into().ok()?;
    let d = rec.first(b"DATA").filter(|d| d.len() >= 36)?;
    let at = |o: usize| if d.len() >= o + 4 { u32_at(d, o) } else { 0 };
    let text = |sig| rec.first(sig).map(zstring).unwrap_or_default();
    Some((code, Effect {
        source, flags: u32_at(d, 0), base_cost: f32_at(d, 4), assoc: u32_at(d, 8), school: u32_at(d, 12), resist: u32_at(d, 16) as i32,
        light: at(24), casting_sound: at(40), hit_sound: at(48), name: text(b"FULL"), description: text(b"DESC"),
    }))
}

pub fn effects<'a>(subs: impl IntoIterator<Item = (&'a Sig, &'a [u8])>) -> Result<Vec<ItemEffect>, String> {
    let mut out: Vec<ItemEffect> = Vec::new();
    let mut pending: Option<&[u8]> = None;
    for (sig, data) in subs {
        match sig {
            b"EFID" => {
                if data.len() != 4 { return Err("EFID requires 4 bytes".into()); }
                if pending.is_some() { return Err("EFID has no following EFIT".into()); }
                pending = Some(data);
            }
            b"EFIT" => {
                if data.len() != 24 { return Err(format!("EFIT requires 24 bytes, got {}", data.len())); }
                if pending.take() != Some(&data[..4]) { return Err("EFID/EFIT effect codes disagree or EFID is missing".into()); }
                out.push(ItemEffect {
                    code: data[..4].try_into().unwrap(), magnitude: u32_at(data, 4), area: u32_at(data, 8), duration: u32_at(data, 12),
                    range: u32_at(data, 16), actor_value: u32_at(data, 20) as i32, script: None,
                });
            }
            b"SCIT" => {
                let last = out.last_mut().filter(|e| e.script.is_none()).ok_or("SCIT has no effect")?;
                if data.len() < 4 { return Err("SCIT requires a script".into()); }
                last.script = Some(ScriptEffect {
                    script: u32_at(data, 0),
                    school: if data.len() >= 8 { u32_at(data, 4) } else { 0 },
                    hostile: data.len() > 12 && data[12] & 1 != 0,
                    name: String::new(),
                });
            }
            b"FULL" => {
                if let Some(script) = out.last_mut().and_then(|e| e.script.as_mut()) { script.name = zstring(data); }
            }
            _ => {}
        }
    }
    if pending.is_some() { return Err("EFID has no following EFIT".into()); }
    Ok(out)
}

fn casting(sig: &Sig, subs: &[(&Sig, &[u8])]) -> Result<Option<u8>, String> {
    let field = |want: &Sig, len: usize| subs.iter().find(|(s, _)| *s == want).map(|(_, d)| *d).filter(|d| d.len() == len)
        .ok_or_else(|| format!("{} requires a {len}-byte {}", String::from_utf8_lossy(sig), String::from_utf8_lossy(want)));
    Ok(match sig {
        b"SPEL" => Some(if matches!(field(b"SPIT", 16)?[0], 1 | 4) { CONSTANT } else { FIRE_AND_FORGET }),
        b"ENCH" => Some(if field(b"ENIT", 16)?[0] == 3 { CONSTANT } else { FIRE_AND_FORGET }),
        b"SGST" => None,
        _ => Some(FIRE_AND_FORGET),
    })
}

fn variant(world: &World, effects: &BTreeMap<[u8; 4], Effect>, sig: &Sig, casting: Option<u8>, e: &ItemEffect) -> Result<Variant, String> {
    let code = String::from_utf8_lossy(&e.code);
    let mgef = effects.get(&e.code).ok_or_else(|| format!("effect {code} has no MGEF"))?;
    let actor_value = if mgef.flags & (USE_ATTRIBUTE | USE_SKILL) != 0 {
        if actor_value_key(world, e.actor_value).is_none() { return Err(format!("effect {code} names unsupported actor value {}", e.actor_value)); }
        e.actor_value
    } else { -1 };
    // A scriptless script effect is a named marker quest scripts test for; it stays one shared Script effect.
    let script = match e.script.as_ref().filter(|s| &e.code == b"SEFF" && s.script != 0) {
        Some(script) => Some(world.source_key(script.script).ok_or("script effect script is not a source form")?),
        None => None,
    };
    let delivery = match (sig, e.range) {
        (b"ALCH" | b"INGR", _) | (_, 0) => SELF,
        (_, 1) => CONTACT,
        (_, 2) => TARGET_ACTOR,
        (_, range) => return Err(format!("effect {code} has unknown range {range}")),
    };
    let casting = casting.unwrap_or(if e.range == 0 { CONSTANT } else { FIRE_AND_FORGET });
    Ok(Variant { code: e.code, actor_value, script, casting, delivery })
}

fn fo4(world: &World, local: u32) -> Option<FormKey> {
    Some(FormKey { plugin: world.names.get(FO4)?, local })
}

pub fn actor_value_key(world: &World, index: i32) -> Option<FormKey> {
    match index {
        8 => fo4(world, 0x2D4),
        11 => fo4(world, 0x2DC),
        33 => fo4(world, 0x2BC),
        34 => fo4(world, 0x2BD),
        41 => fo4(world, 0x2F4),
        47 => fo4(world, 0x2F3),
        48 => fo4(world, 0x2F2),
        55 => fo4(world, 0x2F6),
        61 => fo4(world, 0x2E5),
        62 => fo4(world, 0x2E7),
        67 => fo4(world, 0x2E4),
        68 => fo4(world, 0x2E6),
        i => progression::actor_value(world, u32::try_from(i).ok()?),
    }
}

fn subs_of(rec: &conv_core::plugin::Rec) -> Vec<(&Sig, &[u8])> {
    rec.subs.iter().map(|s| (&s.sig, s.data.as_slice())).collect()
}

pub fn seed(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    world.names.intern(FO4);
    let mut magic = Magic::default();
    for &raw in world.source.form_ids(b"MGEF") {
        let Some(rec) = world.source.read(raw).filter(|r| r.flags & 0x20 == 0) else { continue };
        let Some(source) = world.source_key(raw) else { continue };
        if let Some((code, effect)) = source_effect(source, &rec) { magic.effects.insert(code, effect); }
    }
    let mut used: BTreeMap<Variant, Option<ScriptEffect>> = BTreeMap::new();
    for sig in &ITEM_SIGNATURES {
        for &raw in world.source.form_ids(sig) {
            let Some(rec) = world.source.read(raw).filter(|r| r.flags & 0x20 == 0) else { continue };
            let subs = subs_of(&rec);
            let (Ok(list), Ok(casting)) = (effects(subs.iter().copied()), casting(sig, &subs)) else { continue };
            for e in &list {
                if let Ok(v) = variant(world, &magic.effects, sig, casting, e) { used.entry(v).or_insert_with(|| e.script.clone()); }
            }
        }
    }
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00ff_ffff));
    let mut mapper = Mapper { state, map: &mut world.mapper };
    for (v, script) in used {
        let identity = format!("{}|{}|{}|{}|{}", String::from_utf8_lossy(&v.code), v.actor_value, v.script.map_or_else(|| "-".to_string(), |script| super::source_form(&world.names, script).to_string()), v.casting, v.delivery);
        let key = super::keyed(&mut world.names, &mut mapper, "MGEF.ob_variant", identity)?;
        if key.local > 0x00ff_ffff { return Err(ConversionError::InvalidData("Oblivion magic effects exhausted output FormIDs".into())); }
        if let Some(effect) = magic.effects.get(&v.code) && mapper.lookup(effect.source).is_none() { mapper.add_mapping(effect.source, key); }
        magic.variants.insert(v, (key, script));
    }
    let count = magic.variants.len();
    world.registries.insert(REGISTRY, vec![magic]);
    Ok(count)
}

fn le(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn require<'a>(entries: &'a [Entry], sig: &[u8; 4], len: usize) -> Result<&'a [u8], String> {
    let mut found = entries.iter().filter(|e| e.is(sig));
    match (found.next(), found.next()) {
        (Some(e), None) if e.data.len() == len => Ok(&e.data),
        (Some(e), None) => Err(format!("{} requires {len} bytes, got {}", String::from_utf8_lossy(sig), e.data.len())),
        _ => Err(format!("requires exactly one {}", String::from_utf8_lossy(sig))),
    }
}

pub fn lower(world: &World, c: &mut Cand) -> Outcome {
    lower_with(world, c, magic(world).ok_or("Oblivion magic effects were not seeded"))
}

/// Whether [`lower`] keeps the record once the run has seeded its effects. The creature planner's world never seeds them, and an
/// unseeded effect only drops that effect, never the item.
pub fn keeps(world: &World, c: &Cand) -> bool {
    let mut probe = Cand::new(c.source, c.rec.clone(), c.kinds.clone());
    matches!(lower_with(world, &mut probe, Ok(&Magic::default())).verdict, conv_translate::world::Verdict::Keep)
}

fn lower_with(world: &World, c: &mut Cand, magic: Result<&Magic, &'static str>) -> Outcome {
    let sig = c.rec.sig;
    if !matches!(&sig, b"SPEL" | b"ENCH" | b"ALCH" | b"INGR" | b"SGST" | b"SLGM" | b"APPA") { return Outcome::KEEP; }
    let result = edit(c, |entries| -> Result<Vec<Warning>, String> {
        let mut warnings = Vec::new();
        // A FULL after the first effect names a script effect, not the item.
        let head = entries.iter().position(|e| e.is(b"EFID")).unwrap_or(entries.len());
        let keep = |want: &[u8; 4]| entries[..head].iter().find(|e| e.is(want)).cloned();
        let mut out: Vec<Entry> = [b"EDID", b"OBND", b"FULL"].into_iter().filter_map(keep).collect();
        if !out.iter().any(|e| e.is(b"OBND")) { out.insert(out.iter().position(|e| e.is(b"EDID")).map_or(0, |i| i + 1), Entry::bytes(b"OBND", &[0; 12])); }
        out.extend([b"MODL", b"ICON"].into_iter().filter_map(keep));
        let float = |b: &[u8], at: usize| -> Result<f32, String> {
            let v = f32_at(b, at);
            if v.is_finite() && v >= 0.0 { Ok(v) } else { Err("weight must be finite and nonnegative".into()) }
        };
        let item = |value: u32, weight: f32| Entry::fitted(b"DATA", [value.to_le_bytes(), weight.to_le_bytes()].concat(), &[]);
        match &sig {
            b"SLGM" => {
                let data = require(entries, b"DATA", 8)?;
                out.push(item(u32_at(data, 0), float(data, 4)?));
                for field in [b"SOUL", b"SLCP"] { require(entries, field, 1)?; }
                *entries = out;
                return Ok(warnings);
            }
            b"APPA" => {
                let data = require(entries, b"DATA", 13)?;
                if data[0] > 3 { return Err(format!("unknown apparatus type {}", data[0])); }
                out.push(item(u32_at(data, 1), float(data, 5)?));
                *entries = out;
                return Ok(warnings);
            }
            b"SGST" => {
                let data = require(entries, b"DATA", 9)?;
                out.push(item(u32_at(data, 1), float(data, 5)?));
            }
            _ => {}
        }
        let magic = magic?;
        let subs: Vec<(&Sig, &[u8])> = entries.iter().map(|e| (&e.sig, e.data.as_slice())).collect();
        let casting = casting(&sig, &subs)?;
        let mut rows = Vec::new();
        for e in effects(subs.iter().copied())? {
            let found = variant(world, &magic.effects, &sig, casting, &e).and_then(|v| magic.variants.get(&v).map(|(key, _)| (v, *key)).ok_or_else(|| "effect was not seeded".into()));
            match found {
                Ok((v, key)) => rows.push((v, key, e)),
                Err(error) => warnings.push(Warning::new("oblivion_effect_dropped", error)),
            }
        }
        if sig == *b"SGST" {
            // The stone's effects are the runtime's (catalog); the MISC carries none.
            *entries = out;
            return Ok(warnings);
        }
        if rows.is_empty() && matches!(&sig, b"SPEL" | b"ENCH") {
            // Like TES4, which ignores unknown codes: the item stays for the scripts that add or test it.
            warnings.push(Warning::new("oblivion_item_without_effects", "no source effect has an Oblivion MGEF"));
        }
        let delivery = rows.first().map_or(SELF, |(v, ..)| v.delivery);
        if rows.iter().any(|(v, ..)| v.delivery != delivery) {
            warnings.push(Warning::new("oblivion_mixed_delivery", "FO4 casts one delivery per item; effects with another range keep their own and may not apply"));
        }
        let casting = casting.unwrap_or(FIRE_AND_FORGET);
        match &sig {
            b"SPEL" => {
                let spit = require(entries, b"SPIT", 16)?;
                if spit[0] > 4 { return Err(format!("unknown spell type {}", spit[0])); }
                let source = spit[12];
                // Always manual: FusionFramework charges the source cost, not FO4's auto-calculation.
                let flags = [(0x08, 0x2_0000), (0x10, 0x8_0000), (0x40, 0x20_0000)].iter().fold(1, |f, (from, to)| if source & from != 0 { f | to } else { f });
                out.push(Entry::fitted(b"SPIT", le(&[u32_at(spit, 4), flags, u32::from(spit[0]), 0, u32::from(casting), u32::from(delivery), 0, 0, 0]), &[]));
            }
            b"ENCH" => {
                let enit = require(entries, b"ENIT", 16)?;
                let kind = u32_at(enit, 0);
                if kind > 3 { return Err(format!("unknown enchantment type {kind}")); }
                let enchant_type = if kind == 1 { 12 } else { 6 };
                // Free per use, as every Fallout4.esm enchantment is (manual cost 0): the items carry no charge to pay from.
                out.push(Entry::fitted(b"ENIT", le(&[0, 1, u32::from(casting), 0, u32::from(delivery), enchant_type, 0, 0, 0]), &[]));
            }
            _ => {
                let enit = require(entries, b"ENIT", 8)?;
                let (value, flags) = (u32_at(enit, 0), u32::from(enit[4] & 3));
                if sig == *b"ALCH" {
                    out.push(Entry::fitted(b"DATA", float(require(entries, b"DATA", 4)?, 0)?.to_le_bytes().to_vec(), &[]));
                    out.push(Entry::fitted(b"ENIT", le(&[value, flags, 0, 0, 0]), &[]));
                } else {
                    out.push(item(value, float(require(entries, b"DATA", 4)?, 0)?));
                    out.push(Entry::fitted(b"ENIT", le(&[value, flags]), &[]));
                }
            }
        }
        for (_, key, e) in rows {
            out.push(Entry::fk(b"EFID", key));
            out.push(Entry::fitted(b"EFIT", [(e.magnitude as f32).to_le_bytes(), e.area.to_le_bytes(), e.duration.to_le_bytes()].concat(), &[]));
        }
        *entries = out;
        Ok(warnings)
    });
    match result {
        Ok(warnings) => Outcome { warnings, ..Outcome::KEEP },
        Err(error) => Outcome::fail(format!("oblivion {} {:06X}: {error}", String::from_utf8_lossy(&sig), c.source.local)),
    }
}

#[derive(Debug, PartialEq)]
pub struct Built {
    pub archetype: u32,
    pub actor_value: Option<FormKey>,
    pub assoc: Option<FormKey>,
    pub tes4_actor_value: i32,
}

pub fn decide(world: &World, effect: &Effect, v: &Variant, mapped: impl Fn(u32) -> Option<FormKey>) -> Built {
    let tes4_actor_value = if v.actor_value >= 0 { v.actor_value } else if effect.flags & USE_ACTOR_VALUE != 0 { effect.assoc as i32 } else { -1 };
    let actor_value = actor_value_key(world, tes4_actor_value);
    let script = |assoc| Built { archetype: SCRIPT, actor_value: None, assoc, tes4_actor_value };
    if effect.assoc != 0 && effect.flags & (USE_WEAPON | USE_CREATURE | USE_ARMOR) != 0 {
        let assoc = mapped(effect.assoc);
        return match (assoc, effect.flags & USE_ARMOR == 0) {
            (Some(item), true) => Built { archetype: if effect.flags & USE_CREATURE != 0 { SUMMON_CREATURE } else { BOUND_WEAPON }, actor_value: None, assoc: Some(item), tes4_actor_value },
            _ => script(assoc),
        };
    }
    match NATIVE.iter().find(|(code, _)| **code == v.code) {
        Some(&(_, archetype)) if !matches!(archetype, 0 | 4 | 34) || actor_value.is_some() => Built { archetype, actor_value, assoc: None, tes4_actor_value },
        _ => script(None),
    }
}

fn display(index: i32) -> &'static str {
    if index == 8 { return "Health"; }
    progression::ACTOR_VALUES.iter().find(|(i, ..)| *i as i32 == index).map_or("", |(.., name)| *name)
}

fn editor_id(v: &Variant) -> String {
    let code: String = v.code.iter().map(|b| *b as char).filter(char::is_ascii_alphanumeric).collect();
    let param = match (v.actor_value, v.script) {
        (_, Some(script)) => format!("_{:06X}", script.local),
        (-1, None) => String::new(),
        (i, None) => format!("_{}", progression::name(i as u32).unwrap_or(if i == 8 { "Health" } else { "AV" })),
    };
    let casting = if v.casting == CONSTANT { 'C' } else { 'F' };
    let delivery = ['S', 'T', 'A'][usize::from(v.delivery.min(2))];
    format!("{}{code}{param}_{casting}{delivery}", progression::EDITOR_ID_PREFIX)
}

#[derive(Serialize, Default)]
pub struct Catalog {
    version: u32,
    effects: Vec<EffectRow>,
    spells: Vec<SpellRow>,
    ingredients: Vec<IngredientRow>,
    soul_gems: Vec<SoulGemRow>,
    apparatus: Vec<ApparatusRow>,
    sigil_stones: Vec<SigilRow>,
}

#[derive(Serialize)]
struct EffectRow { mgef: String, code: String, actor_value: i32, resist: i32, flags: u32, assoc: Option<String>, source_script: Option<String> }
#[derive(Serialize)]
struct SpellRow { spell: String, cost: u32, level: u8 }
#[derive(Serialize)]
struct IngredientRow { ingredient: String, effects: Vec<Option<String>> }
#[derive(Serialize)]
struct SoulGemRow { gem: String, capacity: u8, soul: u8 }
#[derive(Serialize)]
struct ApparatusRow { item: String, kind: u8, quality: f32 }
#[derive(Serialize)]
struct SigilRow { item: String, uses: u8, effects: Vec<SigilEffect> }
#[derive(Serialize)]
struct SigilEffect { mgef: String, magnitude: u32, area: u32, duration: u32 }

pub(super) fn form_key(world: &World, key: FormKey) -> String {
    format!("{:06X}:{}", key.local & 0x00ff_ffff, world.names.name(key.plugin))
}

pub fn emit(world: &mut World, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<(usize, usize), ConversionError> {
    let Some(magic) = magic(world) else { return Ok((0, 0)) };
    let mapped = |raw: u32| (raw != 0).then(|| world.source_key(raw)).flatten().and_then(|key| world.mapper.get(&key).copied());
    let mut catalog = Catalog { version: 1, ..Catalog::default() };
    let mut scripts = 0;
    for (v, (key, script)) in &magic.variants {
        let effect = &magic.effects[&v.code];
        let built = decide(world, effect, v, mapped);
        let mut flags = FLAGS.iter().fold(0, |f, (from, to)| if effect.flags & from != 0 { f | to } else { f });
        // TES4 hard-codes Burden and Feather on Encumbrance (both flagged detrimental); FO4 carries weight.
        if &v.code == b"FTHR" { flags &= !4; }
        if let Some(script) = script.as_ref().filter(|_| v.script.is_some()) { flags = flags & !1 | u32::from(script.hostile); }
        let school = script.as_ref().filter(|_| v.script.is_some()).map_or(effect.school, |s| s.school);
        let resist = if matches!(effect.resist, 61 | 62 | 67 | 68) { actor_value_key(world, effect.resist) } else { None };
        let mut data = vec![0u8; 152];
        let mut sites = Vec::new();
        let mut put = |at: usize, value: u32| data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        put(0, flags);
        put(4, effect.base_cost.to_bits());
        put(64, built.archetype);
        put(80, u32::from(v.casting));
        put(84, u32::from(v.delivery));
        put(112, 1f32.to_bits());
        put(140, 1);
        let refs = [(8, built.assoc), (12, progression::actor_value(world, 20 + school)), (16, resist), (24, mapped(effect.light)), (68, built.actor_value)];
        for (at, target) in refs {
            if let Some(target) = target { sites.push((at, target)); }
        }
        let name = match script.as_ref().filter(|_| v.script.is_some()) {
            Some(s) if !s.name.is_empty() => s.name.clone(),
            _ if v.actor_value >= 0 => effect.name.replace("Attribute", display(v.actor_value)).replace("Skill", display(v.actor_value)),
            _ => effect.name.clone(),
        };
        let mut subs = vec![Sub { sig: *b"EDID", data: [editor_id(v).into_bytes(), vec![0]].concat() }, Sub { sig: *b"FULL", data: vec![0; 4] }, Sub { sig: *b"DATA", data }];
        let mut all_sites = vec![Site { sub: 1, off: 0, kind: SiteKind::LStr(LStr::Text(name)) }];
        all_sites.extend(sites.into_iter().map(|(off, key)| Site { sub: 2, off, kind: SiteKind::FormRef(key) }));
        let sounds: Vec<(u32, FormKey)> = [(3, effect.casting_sound), (5, effect.hit_sound)].into_iter().filter_map(|(kind, raw)| Some((kind, mapped(raw)?))).collect();
        if !sounds.is_empty() {
            all_sites.extend(sounds.iter().enumerate().map(|(i, (_, key))| Site { sub: 3, off: i as u32 * 8 + 4, kind: SiteKind::FormRef(*key) }));
            subs.push(Sub { sig: *b"SNDD", data: sounds.iter().flat_map(|(kind, _)| [kind.to_le_bytes(), [0; 4]].concat()).collect() });
        }
        if !effect.description.is_empty() && v.script.is_none() {
            all_sites.push(Site { sub: subs.len() as u32, off: 0, kind: SiteKind::LStr(LStr::Text(effect.description.clone())) });
            subs.push(Sub { sig: *b"DNAM", data: vec![0; 4] });
        }
        let head = TRec { sig: *b"MGEF", key: *key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        out.try_add(emitter.bind(&world.names, &head, subs, &all_sites))?;
        if built.archetype == SCRIPT {
            scripts += 1;
            catalog.effects.push(EffectRow {
                mgef: form_key(world, *key), code: String::from_utf8_lossy(&v.code).into_owned(), actor_value: built.tes4_actor_value,
                resist: effect.resist, flags: effect.flags, assoc: built.assoc.map(|k| form_key(world, k)), source_script: v.script.map(|k| form_key(world, k)),
            });
        }
    }
    let count = magic.variants.len();
    items(world, magic, out, &mut catalog);
    world.registries.insert(CATALOG_REGISTRY, vec![catalog]);
    Ok((count, scripts))
}

fn items(world: &World, magic: &Magic, out: &mut conv_core::world::World, catalog: &mut Catalog) {
    let mut converted = |raw: u32, sig: &Sig| -> Option<String> {
        let target = *world.mapper.get(&world.source_key(raw)?)?;
        let key = out.from_named(&(world.names.name(target.plugin).into(), target.local));
        out.record(key).is_some_and(|r| r.sig == *sig).then(|| form_key(world, target))
    };
    for (source, target) in [(*b"SPEL", *b"SPEL"), (*b"INGR", *b"INGR"), (*b"SGST", *b"MISC"), (*b"SLGM", *b"MISC"), (*b"APPA", *b"MISC")] {
        for &raw in world.source.form_ids(&source) {
            let Some(rec) = world.source.read(raw) else { continue };
            let Some(item) = converted(raw, &target) else { continue };
            let subs = subs_of(&rec);
            let byte = |sig: &Sig, at: usize| rec.first(sig).and_then(|d| d.get(at).copied()).unwrap_or(0);
            let list = || effects(subs.iter().copied()).unwrap_or_default();
            let mgef = |e: &ItemEffect| {
                let casting = casting(&source, &subs).ok()?;
                let v = variant(world, &magic.effects, &source, casting, e).ok()?;
                magic.variants.get(&v).map(|(key, _)| form_key(world, *key))
            };
            match &source {
                b"SPEL" if !matches!(byte(b"SPIT", 0), 1 | 4) => {
                    let spit = rec.first(b"SPIT").unwrap_or_default();
                    catalog.spells.push(SpellRow { spell: item, cost: u32_at(spit, 4), level: spit[8] });
                }
                b"INGR" => catalog.ingredients.push(IngredientRow { ingredient: item, effects: list().iter().map(mgef).collect() }),
                b"SGST" => {
                    let effects = list().iter().filter_map(|e| Some(SigilEffect { mgef: mgef(e)?, magnitude: e.magnitude, area: e.area, duration: e.duration })).collect();
                    catalog.sigil_stones.push(SigilRow { item, uses: byte(b"DATA", 0), effects });
                }
                b"SLGM" => catalog.soul_gems.push(SoulGemRow { gem: item, capacity: byte(b"SLCP", 0), soul: byte(b"SOUL", 0) }),
                b"APPA" => {
                    let quality = rec.first(b"DATA").filter(|d| d.len() == 13).map_or(0.0, |d| f32_at(d, 9));
                    catalog.apparatus.push(ApparatusRow { item, kind: byte(b"DATA", 0), quality });
                }
                _ => {}
            }
        }
    }
}

pub fn catalog_json(world: &World) -> Result<Option<Vec<u8>>, ConversionError> {
    let Some(catalog) = world.registries.try_get::<Catalog>(CATALOG_REGISTRY).and_then(|rows| rows.first()) else { return Ok(None) };
    serde_json::to_vec_pretty(catalog).map(Some).map_err(ConversionError::external)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use conv_core::plugin::{Plugin, Rec};
    use conv_translate::default::Decoder;
    use conv_translate::driver::mapper::EidIndex;
    use conv_translate::world::{RunConfig, Verdict};
    use rustc_hash::FxHashMap;

    fn rec(sig: &[u8; 4], id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() }
    }

    fn mgef(id: u32, code: &[u8; 4], name: &str, flags: u32, assoc: u32, school: u32, resist: i32) -> Rec {
        let mut data = le(&[flags, 2f32.to_bits(), assoc, school, resist as u32]);
        data.resize(64, 0);
        rec(b"MGEF", id, vec![(b"EDID", [code.to_vec(), vec![0]].concat()), (b"FULL", format!("{name}\0").into_bytes()), (b"DATA", data)])
    }

    fn efit(code: &[u8; 4], magnitude: u32, range: u32, av: i32) -> Vec<(&'static [u8; 4], Vec<u8>)> {
        vec![(b"EFID", code.to_vec()), (b"EFIT", [code.to_vec(), le(&[magnitude, 0, 30, range, av as u32])].concat())]
    }

    fn world(records: &[Rec]) -> World {
        let source = Arc::new(Plugin::from_records("Oblivion.esm", &[], records).unwrap());
        let mut world = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "ImperialCity.esm".into(), target_localized: false }, source, false, FxHashMap::default(), vec![], vec![]).unwrap();
        let mut state = MapperState::new(conv_translate::driver::mapper_options(&world), Arc::new(EidIndex::default()));
        progression::seed(&mut world, &mut state);
        seed(&mut world, &mut state).unwrap();
        world
    }

    fn lowered(world: &World, raw: u32) -> (Cand, Outcome) {
        let decoded = Decoder::new(world).decode(world, &world.source.read(raw).unwrap());
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        let outcome = lower(world, &mut cand);
        (cand, outcome)
    }

    fn spell(id: u32, kind: u8, effects: &[(&[u8; 4], u32, i32)]) -> Rec {
        let mut subs = vec![(b"EDID", b"Spell\0".to_vec()), (b"FULL", b"Spell\0".to_vec()), (b"SPIT", [vec![kind, 0, 0, 0], le(&[25, 2]), vec![0x08, 0, 0, 0]].concat())];
        for (code, range, av) in effects { subs.extend(efit(code, 10, *range, *av)); }
        rec(b"SPEL", id, subs)
    }

    fn sources() -> Vec<Rec> {
        vec![
            rec(b"SKIL", 0x3D, vec![(b"EDID", b"SkillArmorer\0".to_vec())]),
            mgef(0x10, b"FOAT", "Fortify Attribute", USE_ATTRIBUTE | 2, 0, 5, -1),
            mgef(0x11, b"FIDG", "Fire Damage", USE_ACTOR_VALUE | 5, 8, 2, 61),
            mgef(0x12, b"SEFF", "Script Effect", 0x100, 0, 0, -1),
            mgef(0x13, b"ZSKE", "Summon Skeleton", USE_CREATURE, 0x900, 1, -1),
            mgef(0x14, b"FOMM", "Fortify Magicka Multiplier", USE_ACTOR_VALUE, 40, 5, -1),
            spell(0x800, 0, &[(b"FOAT", 0, 1), (b"FIDG", 2, 69), (b"ZSKE", 0, 8), (b"FOMM", 0, 0), (b"DUMY", 0, 8)]),
            spell(0x801, 4, &[(b"FOAT", 0, 1)]),
        ]
    }

    #[test]
    fn effect_variants_split_by_actor_value_and_casting_and_items_point_at_them() {
        let w = world(&sources());
        let magic = magic(&w).unwrap();
        assert_eq!(magic.variants.len(), 5);
        let (cand, outcome) = lowered(&w, 0x800);
        assert_eq!(outcome.verdict, Verdict::Keep);
        assert_eq!(outcome.warnings.iter().filter(|w| w.kind == "oblivion_effect_dropped").count(), 1);
        assert!(outcome.warnings.iter().any(|w| w.kind == "oblivion_mixed_delivery"));
        let sigs: Vec<_> = cand.rec.subs.iter().map(|s| s.sig).collect();
        assert_eq!(&sigs[..4], [*b"EDID", *b"OBND", *b"FULL", *b"SPIT"]);
        let spit = &cand.rec.subs[3].data;
        assert_eq!((u32_at(spit, 0), u32_at(spit, 4), u32_at(spit, 8), u32_at(spit, 16), u32_at(spit, 20)), (25, 0x2_0001, 0, 1, 0));
        let fortify = magic.variants[&Variant { code: *b"FOAT", actor_value: 1, script: None, casting: FIRE_AND_FORGET, delivery: SELF }].0;
        let efid = cand.rec.subs.iter().position(|s| s.sig == *b"EFID").unwrap() as u32;
        assert!(cand.rec.sites.iter().any(|s| s.sub == efid && s.kind == SiteKind::FormRef(fortify)));
        assert_eq!(cand.rec.subs[efid as usize + 1].data, [10f32.to_le_bytes(), 0u32.to_le_bytes(), 30u32.to_le_bytes()].concat());
        let (cand, _) = lowered(&w, 0x801);
        let ability = magic.variants[&Variant { code: *b"FOAT", actor_value: 1, script: None, casting: CONSTANT, delivery: SELF }].0;
        assert!(cand.rec.sites.iter().any(|s| s.kind == SiteKind::FormRef(ability)));
        assert_eq!(editor_id(&Variant { code: *b"FOAT", actor_value: 1, script: None, casting: CONSTANT, delivery: SELF }), "B21_OB_FOAT_Intelligence_CS");
    }

    #[test]
    fn archetypes_follow_behavior_and_unexpressible_effects_become_script() {
        let w = world(&sources());
        let magic = magic(&w).unwrap();
        let built = |code: &[u8; 4], av: i32, mapped: Option<FormKey>| {
            let v = magic.variants.keys().find(|v| v.code == *code && v.actor_value == av).unwrap();
            decide(&w, &magic.effects[code], v, |_| mapped)
        };
        let fortify = built(b"FOAT", 1, None);
        assert_eq!((fortify.archetype, fortify.actor_value), (34, progression::actor_value(&w, 1)));
        assert!(fortify.actor_value.is_some(), "Fortify Intelligence binds B21_OB_Intelligence");
        let fire = built(b"FIDG", -1, None);
        assert_eq!((fire.archetype, fire.actor_value.map(|k| k.local)), (0, Some(0x2D4)));
        assert_eq!(built(b"FOMM", -1, None).archetype, SCRIPT);
        let npc = FormKey { plugin: 0, local: 0x900 };
        assert_eq!(built(b"ZSKE", -1, Some(npc)), Built { archetype: SUMMON_CREATURE, actor_value: None, assoc: Some(npc), tes4_actor_value: -1 });
        assert_eq!(built(b"ZSKE", -1, None).archetype, SCRIPT);
    }

    #[test]
    fn items_keep_value_weight_and_effects_and_containers_of_magic_become_misc() {
        let mut records = sources();
        let mut potion = vec![(b"EDID", b"Potion\0".to_vec()), (b"MODL", b"Clutter\\Potion.nif\0".to_vec()), (b"DATA", 0.5f32.to_le_bytes().to_vec()), (b"ENIT", [le(&[40]), vec![2, 0, 0, 0]].concat())];
        potion.extend(efit(b"FOAT", 5, 0, 3));
        records.push(rec(b"ALCH", 0x802, potion.clone()));
        let mut ingredient = potion.clone();
        ingredient[0].1 = b"Root\0".to_vec();
        records.push(rec(b"INGR", 0x803, ingredient));
        records.push(rec(b"SLGM", 0x804, vec![(b"EDID", b"Gem\0".to_vec()), (b"DATA", le(&[30, 0.25f32.to_bits()])), (b"SOUL", vec![3]), (b"SLCP", vec![4])]));
        records.push(rec(b"APPA", 0x805, vec![(b"EDID", b"Mortar\0".to_vec()), (b"DATA", [vec![0], le(&[20, 1f32.to_bits(), 0.5f32.to_bits()])].concat())]));
        let mut sigil = vec![(b"EDID", b"Sigil\0".to_vec()), (b"DATA", [vec![1], le(&[100, 0.5f32.to_bits()])].concat())];
        sigil.extend(efit(b"FIDG", 10, 1, 0));
        records.push(rec(b"SGST", 0x806, sigil));
        let w = world(&records);
        let first = |c: &Cand, sig: &[u8; 4]| c.rec.subs.iter().find(|s| s.sig == *sig).map(|s| s.data.clone());
        let (c, o) = lowered(&w, 0x802);
        assert_eq!(o.verdict, Verdict::Keep);
        assert_eq!(first(&c, b"DATA").unwrap(), 0.5f32.to_le_bytes());
        assert_eq!(first(&c, b"ENIT").unwrap(), le(&[40, 2, 0, 0, 0]));
        assert!(first(&c, b"MODL").is_some() && first(&c, b"EFID").is_some());
        let (c, _) = lowered(&w, 0x803);
        assert_eq!(first(&c, b"DATA").unwrap(), le(&[40, 0.5f32.to_bits()]));
        assert_eq!(first(&c, b"ENIT").unwrap(), le(&[40, 2]));
        for (raw, data) in [(0x804, le(&[30, 0.25f32.to_bits()])), (0x805, le(&[20, 1f32.to_bits()])), (0x806, le(&[100, 0.5f32.to_bits()]))] {
            let (c, o) = lowered(&w, raw);
            assert_eq!(o.verdict, Verdict::Keep, "{raw:X}");
            assert_eq!(first(&c, b"DATA").unwrap(), data);
            assert!(c.rec.subs.iter().all(|s| !matches!(&s.sig, b"SOUL" | b"SLCP" | b"EFID")));
        }
        assert!(magic(&w).unwrap().variants.keys().any(|v| v.code == *b"FIDG" && (v.casting, v.delivery) == (FIRE_AND_FORGET, CONTACT)));
    }

    #[test]
    fn script_effects_carry_their_script_and_malformed_items_fail() {
        let mut subs = efit(b"SEFF", 0, 2, 0);
        subs.push((b"SCIT", [le(&[0x20, 3, 0]), vec![1, 0, 0, 0]].concat()));
        subs.push((b"FULL", b"Wabbajack\0".to_vec()));
        let parsed = effects(subs.iter().map(|(s, d)| (*s, d.as_slice()))).unwrap();
        assert_eq!(parsed[0].script, Some(ScriptEffect { script: 0x20, school: 3, hostile: true, name: "Wabbajack".into() }));
        let mut records = sources();
        records.push(rec(b"SCPT", 0x20, vec![]));
        let mut staff = vec![(b"EDID", b"Staff\0".to_vec()), (b"ENIT", [le(&[1, 50, 10]), vec![0, 0, 0, 0]].concat())];
        staff.extend(subs);
        records.push(rec(b"ENCH", 0x807, staff));
        records.push(rec(b"ENCH", 0x808, vec![(b"EDID", b"Bad\0".to_vec()), (b"ENIT", vec![0; 15])]));
        let w = world(&records);
        let (c, o) = lowered(&w, 0x807);
        assert_eq!(o.verdict, Verdict::Keep);
        let enit = c.rec.subs.iter().find(|s| s.sig == *b"ENIT").unwrap();
        assert_eq!((u32_at(&enit.data, 16), u32_at(&enit.data, 20)), (u32::from(TARGET_ACTOR), 12), "a staff enchantment that needs no projectile");
        assert!(c.rec.subs.iter().all(|s| s.sig != *b"SCIT") && c.rec.subs.iter().filter(|s| s.sig == *b"FULL").count() == 0);
        let script = magic(&w).unwrap().variants.iter().find(|(v, _)| v.code == *b"SEFF").unwrap();
        assert_eq!(script.0.script.map(|k| k.local), Some(0x20));
        assert!(matches!(lowered(&w, 0x808).1.verdict, Verdict::Fail(_)));
        let marker = effects(efit(b"SEFF", 0, 0, 0).iter().map(|(s, d)| (*s, d.as_slice()))).unwrap().remove(0);
        assert_eq!(variant(&w, &magic(&w).unwrap().effects, b"SPEL", Some(CONSTANT), &marker).unwrap().script, None);
    }

    #[test]
    fn keeps_judges_items_without_seeded_effects() {
        let mut potion = vec![(b"EDID", b"PotionBurdenW\0".to_vec()), (b"DATA", 0.5f32.to_le_bytes().to_vec()), (b"ENIT", [le(&[40]), vec![2, 0, 0, 0]].concat())];
        potion.extend(efit(b"FOAT", 5, 0, 3));
        let records = vec![rec(b"ALCH", 0x802, potion), rec(b"ENCH", 0x808, vec![(b"EDID", b"Bad\0".to_vec()), (b"ENIT", vec![0; 15])])];
        let source = Arc::new(Plugin::from_records("Oblivion.esm", &[], &records).unwrap());
        let w = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "Oblivion.esm".into(), target_localized: false }, source, false, FxHashMap::default(), vec![], vec![]).unwrap();
        let cand = |raw: u32| {
            let decoded = Decoder::new(&w).decode(&w, &w.source.read(raw).unwrap());
            Cand::new(decoded.trec.key, decoded.trec, decoded.kinds)
        };
        assert!(matches!(lower(&w, &mut cand(0x802)).verdict, Verdict::Fail(_)), "translate still requires seeding");
        assert!(keeps(&w, &cand(0x802)));
        assert!(!keeps(&w, &cand(0x808)));
    }
}
