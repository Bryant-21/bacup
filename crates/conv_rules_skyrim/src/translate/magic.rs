//! Magic-record lowering and the VMAD steps of the Skyrim pre hook.
//!
//! On raw records only two lowerings fire: the contact one (SPEL `SPIT` / MGEF `DATA`, which the decoder
//! hand-decodes into named fields) and the fallbacks (every SCRL → ALCH, SHOU and SPEL without a decoded `SPIT` →
//! SPEL). Scroll, spell, cloak and aimed-fire plans would need a named `EFIT` (always raw bytes) or a named MGEF
//! `DATA` that the contact path takes first, so none is implemented.

use conv_core::error::ConversionError;
use conv_rules_fo76::translate::fields::{edit, Entry, V};
use conv_translate::default::hand::{magic_actor_value, FO4_NATIVE_SKYRIM_ARCHETYPES, SKYRIM_ARCHETYPES};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::FormKey;
use conv_translate::world::{Warning, World};

use super::fo4;
use super::named::{canonical, fit, get, replace, view, Named, Nv};
use super::vmad;

pub const NATIVE_MAGIC_LOWERED: &str = "skyrim_native_magic_source_fields_lowered";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    EffectCardinality,
    MissingData,
    CastDelivery,
    Archetype,
    ActorValue,
    EffectFlags,
    SoundLevel,
}

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Unsupported {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cast {
    ConstantEffect,
    Scroll,
    FireAndForget,
    Concentration,
}

impl Cast {
    fn target(self) -> u64 {
        match self {
            Cast::ConstantEffect => 0,
            Cast::Scroll | Cast::FireAndForget => 1,
            Cast::Concentration => 2,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    SelfTarget,
    Aimed,
    Touch,
    TargetActor,
    TargetLocation,
}

impl Delivery {
    fn target(self) -> u64 {
        match self {
            Delivery::SelfTarget => 0,
            Delivery::Aimed => 2,
            Delivery::Touch => 1,
            Delivery::TargetActor => 3,
            Delivery::TargetLocation => 4,
        }
    }
}

fn semantic(v: Option<&Nv>) -> Option<String> {
    v?.semantic()
}

fn parse_cast(v: Option<&Nv>) -> Option<Cast> {
    match semantic(v).as_deref() {
        Some("0") => Some(Cast::ConstantEffect),
        Some("3") => Some(Cast::Scroll),
        Some("1") => Some(Cast::FireAndForget),
        Some("2") => Some(Cast::Concentration),
        _ => None,
    }
}

fn parse_delivery(v: Option<&Nv>) -> Option<Delivery> {
    match semantic(v).as_deref() {
        Some("0") => Some(Delivery::SelfTarget),
        Some("1") => Some(Delivery::Touch),
        Some("2") => Some(Delivery::Aimed),
        Some("3") => Some(Delivery::TargetActor),
        Some("4") => Some(Delivery::TargetLocation),
        _ => None,
    }
}


/// A FormID as is, a Skyrim actor value number as its runtime or FO4 AVIF, "none" as 0.
fn actor_value(world: &World, v: &Nv) -> Option<Nv> {
    let number = match v {
        Nv::K(_) => return Some(v.clone()),
        Nv::U(n) => u32::try_from(*n).ok()?,
        Nv::I(n) => *n as i32 as u32,
        _ => return None,
    };
    Some(match magic_actor_value(world, number)? {
        Some(key) => Nv::K(key),
        None => Nv::U(0),
    })
}

fn spell_type(v: &Nv) -> Option<u64> {
    semantic(Some(v))?.parse::<u64>().ok().filter(|n| matches!(n, 0..=5 | 10 | 11))
}

fn flag_mask(v: &Nv) -> Option<u64> {
    match v {
        Nv::U(n) => Some(*n),
        Nv::I(n) => u32::try_from(*n).ok().map(u64::from),
        _ => None,
    }
}

fn spell_data(cast: Cast, delivery: Delivery) -> Named {
    [
        ("BaseCost", Nv::U(0)),
        ("Flags", Nv::U(0)),
        ("Type", Nv::U(0)),
        ("ChargeTime", Nv::F(0.0)),
        ("CastType", Nv::U(cast.target())),
        ("TargetType", Nv::U(delivery.target())),
        ("CastDuration", Nv::F(0.0)),
        ("Range", Nv::F(0.0)),
        ("CastingPerk", Nv::U(0)),
    ]
    .into_iter()
    .map(|(n, v)| (n.to_string(), v))
    .collect()
}

fn effect_data(cast: Cast, delivery: Delivery) -> Named {
    let u = |n| Nv::U(n);
    let f = |x| Nv::F(x);
    [
        ("Flags", u(0)),
        ("BaseCost", f(0.0)),
        ("AssocItem", u(0)),
        ("AssociatedSkill", u(0)),
        ("ResistValue", u(0)),
        ("CounterEffectCount", Nv::B(vec![0, 0])),
        ("UnknownByte10", Nv::B(vec![0])),
        ("UnknownByte11", Nv::B(vec![0])),
        ("CastingLight", u(0)),
        ("TaperWeight", f(0.0)),
        ("HitShader", u(0)),
        ("EnchantShader", u(0)),
        ("MinimumSkillLevel", u(0)),
        ("SpellmakingArea", u(0)),
        ("SpellmakingCastingTime", f(0.0)),
        ("TaperCurve", f(0.0)),
        ("TaperDuration", f(0.0)),
        ("SecondAVWeight", f(0.0)),
        ("Archetype", u(0)),
        ("ActorValue", u(0)),
        ("Projectile", u(0)),
        ("Explosion", u(0)),
        ("CastingType", u(cast.target())),
        ("Delivery", u(delivery.target())),
        ("ActorValue1", u(0)),
        ("CastingArt", u(0)),
        ("HitEffectArt", u(0)),
        ("ImpactData", u(0)),
        ("SkillUsageMultiplier", f(0.0)),
        ("DualCastingArt", u(0)),
        ("DualCastingScale", f(1.0)),
        ("EnchantArt", u(0)),
        ("HitVisuals", u(0)),
        ("EnchantVisuals", u(0)),
        ("EquipAbility", u(0)),
        ("ImageSpaceModifier", u(0)),
        ("PerkToApply", u(0)),
        ("CastingSoundLevel", u(1)),
        ("ScriptEffectAIScore", f(0.0)),
        ("ScriptEffectAIDelayTime", f(0.0)),
    ]
    .into_iter()
    .map(|(n, v)| (n.to_string(), v))
    .collect()
}

fn fitted(world: &World, c: &Cand, rec: &[u8; 4], sub: &[u8; 4], fields: &Named) -> Entry {
    let view: Vec<(&str, Nv)> = fields.iter().map(|(n, v)| (n.as_str(), v.clone())).collect();
    fit(world, &c.source_sig, rec, sub, &view)
}

fn contact_data(world: &World, c: &Cand, es: &[Entry]) -> Option<(usize, Named)> {
    let sub = match &c.rec.sig {
        b"SPEL" => b"SPIT",
        b"MGEF" => b"DATA",
        _ => return None,
    };
    let mut at = es.iter().enumerate().filter(|(_, e)| e.sig == *sub);
    let (j, e) = at.next()?;
    if at.next().is_some() || !matches!(e.kind, Kind::Hand(_)) {
        return None;
    }
    Some((j, view(world, &c.rec.sig, e)?))
}

/// The record's subrecords with the struct replaced, and the Skyrim archetype name when the MGEF was lowered to a
/// runtime (Script) effect.
fn contact(world: &World, c: &Cand, es: &[Entry], at: usize, data: &Named) -> Result<(Vec<Entry>, Option<&'static str>), Unsupported> {
    let delivery = get(data, "Delivery").or_else(|| get(data, "TargetType"));
    let delivery = match delivery {
        None => Delivery::SelfTarget,
        d => parse_delivery(d).ok_or(Unsupported::CastDelivery)?,
    };
    let mut out = es.to_vec();
    if c.rec.sig == *b"SPEL" {
        let cast = match get(data, "CastType") {
            None => Cast::ConstantEffect,
            v => parse_cast(v).ok_or(Unsupported::CastDelivery)?,
        };
        let (mut awaiting, mut has_parameters, mut linked) = (false, false, 0);
        for e in es {
            match &e.sig {
                b"EFID" => {
                    if awaiting || !matches!(e.v(), V::Fk(_)) {
                        return Err(Unsupported::EffectCardinality);
                    }
                    linked += 1;
                    awaiting = true;
                    has_parameters = false;
                }
                b"EFIT" => {
                    if !awaiting || !e.kind.is_bytes() || e.data.len() != 12 {
                        return Err(Unsupported::EffectCardinality);
                    }
                    awaiting = false;
                    has_parameters = true;
                }
                b"CTDA" | b"CIS1" | b"CIS2" if !has_parameters => return Err(Unsupported::EffectCardinality),
                _ => {}
            }
        }
        if awaiting || linked == 0 {
            return Err(Unsupported::EffectCardinality);
        }
        let mut target = spell_data(cast, delivery);
        for (name, value) in data {
            let name = canonical(name);
            let target_name = match name.as_str() {
                "delivery" => "targettype",
                "halfcostperk" => "castingperk",
                n => n,
            };
            let value = match target_name {
                "casttype" => Nv::U(cast.target()),
                "targettype" => Nv::U(delivery.target()),
                "type" => Nv::U(spell_type(value).ok_or(Unsupported::CastDelivery)?),
                "flags" => Nv::U(flag_mask(value).ok_or(Unsupported::EffectFlags)?),
                _ => value.clone(),
            };
            replace(&mut target, target_name, value);
        }
        out[at] = fitted(world, c, b"SPEL", b"SPIT", &target);
        return Ok((out, None));
    }
    let cast = match get(data, "CastingType") {
        None => Cast::ConstantEffect,
        v => parse_cast(v).ok_or(Unsupported::CastDelivery)?,
    };
    let source_archetype = match semantic(get(data, "Archtype").or_else(|| get(data, "Archetype"))) {
        None => 0,
        Some(n) => n.parse::<u32>().map_err(|_| Unsupported::Archetype)?,
    };
    // An archetype or actor value FO4 lacks: a Script effect here, the behaviour in NorthernFables
    // (the Magic catalog's `effects[]` row).
    let mut runtime = !FO4_NATIVE_SKYRIM_ARCHETYPES.contains(&source_archetype);
    let archetype = if runtime { SCRIPT_ARCHETYPE } else { u64::from(source_archetype) };
    let mut target = effect_data(cast, delivery);
    for (name, value) in data {
        let name = canonical(name);
        let target_name = match name.as_str() {
            "archtype" => "archetype",
            "magicskill" => "associatedskill",
            "secondactorvalue" => "actorvalue1",
            "unknownu86" | "unknownbyte7" => "unknownbyte10",
            "unknownu87" | "unknownbyte8" => "unknownbyte11",
            n => n,
        };
        let value = match target_name {
            "actorvalue" | "actorvalue1" | "resistvalue" | "associatedskill" => {
                match actor_value(world, value) {
                    Some(value) => value,
                    None if matches!(value, Nv::U(_) | Nv::I(_)) => {
                        runtime = true;
                        Nv::U(0)
                    }
                    None => return Err(Unsupported::ActorValue),
                }
            }
            "archetype" => Nv::U(archetype),
            "castingtype" => Nv::U(cast.target()),
            "delivery" => Nv::U(delivery.target()),
            "castingsoundlevel" => Nv::U(match semantic(Some(value)).as_deref() {
                Some(n @ ("0" | "1" | "2" | "3" | "4")) => n.parse().unwrap(),
                _ => return Err(Unsupported::SoundLevel),
            }),
            "flags" => Nv::U(flag_mask(value).ok_or(Unsupported::EffectFlags)?),
            _ => value.clone(),
        };
        replace(&mut target, target_name, value);
    }
    let archetype = if runtime { SCRIPT_ARCHETYPE } else { archetype };
    replace(&mut target, "archetype", Nv::U(archetype));
    if archetype == 35 && get(data, "AssocItem").and_then(Nv::key).is_none() {
        return Err(Unsupported::MissingData);
    }
    out[at] = fitted(world, c, b"MGEF", b"DATA", &target);
    let runtime = runtime.then(|| SKYRIM_ARCHETYPES.get(source_archetype as usize).copied().unwrap_or("unknown"));
    Ok((out, runtime))
}

/// A Skyrim MGEF lowered to a Script effect for NorthernFables (the record warning; detail = the
/// Skyrim archetype).
pub const RUNTIME_ARCHETYPE: &str = "skyrim_mgef_runtime_archetype";
const SCRIPT_ARCHETYPE: u64 = 1;


const CARRIED: [[u8; 4]; 8] = [*b"EDID", *b"VMAD", *b"OBND", *b"FULL", *b"MODL", *b"DESC", *b"EFID", *b"EFIT"];

pub fn lower_magic_record_for_fo4(world: &World, c: &mut Cand) -> Result<(), ConversionError> {
    if c.rec.warnings.iter().any(|w| w.kind == NATIVE_MAGIC_LOWERED) {
        return Ok(());
    }
    let es = conv_rules_fo76::translate::lane_c::view(c);
    if let Some((at, data)) = contact_data(world, c, &es) {
        let (lowered, runtime) = contact(world, c, &es, at, &data).map_err(|reason| ConversionError::context(format!("Skyrim magic {:06X} cannot preserve {reason:?}", c.rec.key.local), reason))?;
        edit(c, |entries| *entries = lowered);
        c.rec.warnings.push(Warning::new(NATIVE_MAGIC_LOWERED, ""));
        if let Some(archetype) = runtime {
            c.rec.warnings.push(Warning::new(RUNTIME_ARCHETYPE, archetype));
        }
        return Ok(());
    }
    let word = (c.rec.sig == *b"SHOU").then(|| first_word_spell(world, c)).flatten();
    match &c.rec.sig {
        b"SCRL" => {
            let item = c.rec.first(b"DATA").and_then(|d| <[u8; 8]>::try_from(d).ok()).unwrap_or_default();
            let value = u32::from_le_bytes(item[..4].try_into().unwrap());
            let weight = f32::from_le_bytes(item[4..].try_into().unwrap());
            c.rec.sig = *b"ALCH";
            let enit = fit(
                world,
                &c.source_sig,
                b"ALCH",
                b"ENIT",
                &[("Value", Nv::I(i64::from(value))), ("Flags", Nv::U(0x0001_0001)), ("Addiction", Nv::U(0)), ("AddictionChance", Nv::F(0.0)), ("SoundConsume", Nv::U(0))],
            );
            edit(c, |es| {
                es.retain(|e| CARRIED.contains(&e.sig) || matches!(&e.sig, b"KSIZ" | b"KWDA" | b"CTDA" | b"CIS1" | b"CIS2"));
                es.push(Entry { sig: *b"DATA", data: weight.to_le_bytes().to_vec(), kind: Kind::Float, sites: Vec::new() });
                es.push(enit);
            });
        }
        b"SHOU" if word.is_some() => {
            let word = word.unwrap_or_default();
            c.rec.sig = *b"SPEL";
            let own = |sig: &[u8; 4]| es.iter().filter(|e| e.sig == *sig).cloned().collect::<Vec<_>>();
            let from_word = |sig: &[u8; 4]| word.iter().filter(|e| e.sig == *sig).cloned().collect::<Vec<_>>();
            let effects: Vec<Entry> = word.iter().skip_while(|e| e.sig != *b"EFID").cloned().collect();
            let lowered: Vec<Entry> = [own(b"EDID"), from_word(b"OBND"), own(b"FULL"), own(b"MDOB"), from_word(b"ETYP"), own(b"DESC"), from_word(b"SPIT"), effects].concat();
            edit(c, |es| *es = lowered);
            c.rec.warnings.push(Warning::new(SHOUT_FROM_FIRST_WORD, ""));
        }
        b"SPEL" | b"SHOU" => {
            c.rec.sig = *b"SPEL";
            let spit = fitted(world, c, b"SPEL", b"SPIT", &spell_data(Cast::FireAndForget, Delivery::SelfTarget));
            edit(c, |es| {
                es.retain(|e| CARRIED.contains(&e.sig));
                es.push(spit);
            });
        }
        _ => {}
    }
    Ok(())
}

/// A SHOU lowered to its first word's spell (cast, delivery, Voice type, effects) under the shout's own
/// name: FO4 has no SHOU, and Northern Fables releases the word spells themselves.
pub const SHOUT_FROM_FIRST_WORD: &str = "skyrim_shout_lowered_to_first_word_spell";

fn first_word_spell(world: &World, c: &Cand) -> Option<Vec<Entry>> {
    let snam = c.rec.position(b"SNAM")?;
    let key = c.rec.sites_in(snam).find_map(|s| match s.kind {
        conv_translate::site::SiteKind::FormRef(k) if s.off == 4 => Some(k),
        _ => None,
    })?;
    // shortcut: word spells in the source plugin only (the merged Skyrim source holds them all).
    world.names.name(key.plugin).eq_ignore_ascii_case(&world.source.name).then_some(())?;
    let rec = world.source.read((world.source.masters.len() as u32) << 24 | key.local).filter(|r| r.sig == *b"SPEL")?;
    let d = conv_translate::default::Decoder::new(world).decode(world, &rec);
    let mut spell = Cand::new(key, d.trec, d.kinds);
    spell.source_sig = rec.sig;
    let es = conv_rules_fo76::translate::lane_c::view(&spell);
    let (at, data) = contact_data(world, &spell, &es)?;
    contact(world, &spell, &es, at, &data).ok().map(|(lowered, _)| lowered)
}

/// Object format 1 or 2 → VMAD version 6.
pub fn normalize_standalone_vmad_for_fo4(c: &mut Cand) {
    for (sub, kind) in c.rec.subs.iter_mut().zip(&c.kinds) {
        if sub.sig == *b"VMAD" && kind.is_bytes() && sub.data.len() >= 4 && matches!(u16::from_le_bytes([sub.data[2], sub.data[3]]), 1 | 2) {
            sub.data[..2].copy_from_slice(&6u16.to_le_bytes());
        }
    }
}

fn each_vmad(c: &mut Cand, what: &str, mut f: impl FnMut(&mut Vec<u8>) -> Result<(), ConversionError>) -> Result<(), ConversionError> {
    for (sub, kind) in c.rec.subs.iter_mut().zip(&c.kinds) {
        if sub.sig != *b"VMAD" {
            continue;
        }
        if !kind.is_bytes() {
            return Err(ConversionError::InvalidData(format!("{what} VMAD is not binary")));
        }
        f(&mut sub.data)?;
    }
    Ok(())
}

/// MGEF/QUST/ACTI scripts renamed to their FO4 ports.
pub fn rewrite_attack_script_bindings(c: &mut Cand) -> Result<(), ConversionError> {
    if !matches!(&c.rec.sig, b"MGEF" | b"QUST" | b"ACTI") {
        return Ok(());
    }
    each_vmad(c, "creature attack", |data| {
        vmad::map_top_level_script_names(data, &mut |name| vmad::target_script_name(name).map(str::to_owned)).ok_or(ConversionError::InvalidData("cannot rewrite creature attack VMAD script bindings".into()))?;
        Ok(())
    })
}

/// Pass A, after the walk: `B21AV_<name>` object properties for the actor values a ported MGEF script reads, as
/// target raw FormIDs.
pub fn bind_attack_script_actor_values(world: &World, mapper: &conv_translate::driver::mapper::Mapper, c: &mut Cand) -> Result<(), ConversionError> {
    if c.rec.sig != *b"MGEF" {
        return Ok(());
    }
    let magicka = FormKey { plugin: world.names.get(conv_translate::world::SKYRIM_MAGIC_RUNTIME).expect("fixed plugin names are interned by World::new"), local: 1 };
    each_vmad(c, "creature script", |data| {
        vmad::add_top_level_object_properties(data, &mut |script| {
            vmad::actor_values(script)
                .iter()
                .map(|name| {
                    let target = match *name {
                        "Health" => fo4(world, 0x2D4),
                        "Aggression" => fo4(world, 0x2BC),
                        "Confidence" => fo4(world, 0x2BD),
                        "Variable06" => fo4(world, 0x306),
                        "Variable07" => fo4(world, 0x307),
                        "Magicka" => mapper.lookup(magicka)?,
                        _ => return None,
                    };
                    Some((format!("B21AV_{name}"), mapper.state.options.target_raw(target)?))
                })
                .collect()
        })
        .ok_or_else(|| ConversionError::InvalidData("cannot bind creature script actor value properties after FormID mapping".to_string()))
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::default::Decoder;
    use conv_translate::site::SiteKind;
    use conv_translate::world::RunConfig;
    use rustc_hash::FxHashMap;

    use super::*;

    fn skyrim_data(archetype: u32, actor_value: i32) -> Vec<u8> {
        let mut data = vec![0u8; 152];
        let mut put = |offset: usize, value: u32| data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        put(0, 1);
        put(12, u32::MAX);
        put(16, u32::MAX);
        put(64, archetype);
        put(68, actor_value as u32);
        put(80, 1);
        put(84, 2);
        put(88, u32::MAX);
        put(140, 1);
        data
    }

    fn lower(archetype: u32, actor_value: i32) -> (u32, Option<FormKey>, Vec<String>) {
        let rec = Rec {
            sig: *b"MGEF",
            form_id: 0x000800,
            flags: 0,
            version_control: 0,
            form_version: 44,
            version2: 0,
            subs: vec![Sub { sig: *b"EDID", data: b"TestEffect\0".to_vec() }, Sub { sig: *b"DATA", data: skyrim_data(archetype, actor_value) }],
        };
        let source = Plugin::from_records("Skyrim.esm", &[], std::slice::from_ref(&rec)).unwrap();
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let world = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &rec);
        let mut c = Cand::new(world.source_key(0x800).unwrap(), decoded.trec, decoded.kinds);
        lower_magic_record_for_fo4(&world, &mut c).unwrap();
        let at = c.rec.subs.iter().position(|s| s.sig == *b"DATA").unwrap();
        let data = &c.rec.subs[at].data;
        assert_eq!(data.len(), 152, "FO4 MGEF DATA size");
        let av = c.rec.sites.iter().find(|s| s.sub as usize == at && s.off == 68).and_then(|s| match s.kind {
            SiteKind::FormRef(k) => Some(k),
            _ => None,
        });
        let warnings = c.rec.warnings.iter().map(ToString::to_string).collect();
        (u32::from_le_bytes(data[64..68].try_into().unwrap()), av, warnings)
    }

    #[test]
    fn magic_effects_fo4_lacks_become_script_effects_and_native_ones_keep_their_values() {
        // Soul Trap (23) on Health (24 -> Fallout4.esm 0x2D4).
        let (archetype, av, warnings) = lower(23, 24);
        assert_eq!(archetype, 1);
        assert_eq!(av.map(|k| k.local), Some(0x2D4));
        assert!(warnings.contains(&format!("{RUNTIME_ARCHETYPE}:soul_trap")), "{warnings:?}");
        for skyrim in [17, 20, 23, 26, 36, 39, 43, 45, 46] {
            assert_eq!(lower(skyrim, -1).0, 1, "Skyrim archetype {skyrim}");
        }
        for native in [3, 6, 8, 19, 24, 25, 29, 37, 38, 41, 42] {
            assert_eq!(lower(native, -1).0, native, "Skyrim archetype {native}");
        }
        // Muffle: MovementNoiseMult (92) is one slot later in FO4.
        assert_eq!(lower(34, 92).1.map(|k| k.local), Some(0x319));
        {
            // Value Modifier (0) on Mood (4), which FO4 has no actor value for.
            let (archetype, av, warnings) = lower(0, 4);
            assert_eq!((archetype, av), (1, None));
            assert!(warnings.contains(&format!("{RUNTIME_ARCHETYPE}:value_modifier")), "{warnings:?}");
        }
        {
            let (archetype, av, warnings) = lower(0, 24);
            assert_eq!((archetype, av.map(|k| k.local)), (0, Some(0x2D4)));
            assert!(!warnings.iter().any(|w| w.starts_with(RUNTIME_ARCHETYPE)));
            assert_eq!(lower(34, 87).0, 34);
            // Skills land on FO4's hardcoded skill actor values (OneHanded 6 -> 0x376).
            assert_eq!(lower(0, 6).1.map(|k| k.local), Some(0x376));
        }
    }

    #[test]
    fn scrolls_become_consumables_with_their_model_value_and_weight() {
        let sub = |sig: &[u8; 4], data: &[u8]| Sub { sig: *sig, data: data.to_vec() };
        let rec = Rec { sig: *b"SCRL", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0,
            subs: vec![sub(b"EDID", b"TestScroll\0"), sub(b"MODL", b"Clutter\\TestScroll.nif\0"), sub(b"DATA", &[50u32.to_le_bytes(), 0.5f32.to_le_bytes()].concat())] };
        let source = Plugin::from_records("Skyrim.esm", &[], std::slice::from_ref(&rec)).unwrap();
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let world = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &rec);
        let mut c = Cand::new(world.source_key(0x800).unwrap(), decoded.trec, decoded.kinds);
        c.source_sig = *b"SCRL";
        lower_magic_record_for_fo4(&world, &mut c).unwrap();
        assert_eq!((c.rec.sig, c.rec.first(b"MODL")), (*b"ALCH", Some(&b"Clutter\\TestScroll.nif\0"[..])));
        assert_eq!(c.rec.first(b"DATA"), Some(&0.5f32.to_le_bytes()[..]));
        assert_eq!(c.rec.first(b"ENIT").unwrap()[..4], 50u32.to_le_bytes());
    }

    #[test]
    fn shouts_lower_to_their_first_word_spell() {
        let le = |v: &[u32]| v.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let rec = |form_id, sig: &[u8; 4], subs| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let shout = rec(0x800, b"SHOU", vec![sub(b"EDID", b"FireBreathShout\0".to_vec()), sub(b"SNAM", le(&[0x801, 0x802, 5.0f32.to_bits()]))]);
        // Voice (11), concentration (2), aimed (2), cast duration 2.4.
        let spit = le(&[5, 0, 11, 0, 2, 2, 2.4f32.to_bits(), 0, 0]);
        let spell = rec(0x802, b"SPEL", vec![sub(b"EDID", b"VoiceFire01\0".to_vec()), sub(b"SPIT", spit), sub(b"EFID", le(&[0x803])), sub(b"EFIT", le(&[20.0f32.to_bits(), 0, 1]))]);
        let source = Plugin::from_records("Skyrim.esm", &[], &[shout.clone(), spell]).unwrap();
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let world = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &shout);
        let mut c = Cand::new(world.source_key(0x800).unwrap(), decoded.trec, decoded.kinds);
        c.source_sig = *b"SHOU";
        lower_magic_record_for_fo4(&world, &mut c).unwrap();
        let sigs: Vec<&[u8; 4]> = c.rec.subs.iter().map(|s| &s.sig).collect();
        assert_eq!((c.rec.sig, sigs), (*b"SPEL", vec![b"EDID", b"SPIT", b"EFID", b"EFIT"]));
        let spit = c.rec.first(b"SPIT").unwrap();
        let u = |o: usize| u32::from_le_bytes(spit[o..o + 4].try_into().unwrap());
        assert_eq!((u(8), u(16), u(20)), (11, 2, 2), "Voice, concentration, aimed");
        let efid = c.rec.position(b"EFID").unwrap();
        assert!(c.rec.sites_in(efid).any(|s| matches!(s.kind, SiteKind::FormRef(k) if k.local == 0x803)));
        assert!(c.rec.warnings.iter().any(|w| w.kind == SHOUT_FROM_FIRST_WORD));
    }
}
