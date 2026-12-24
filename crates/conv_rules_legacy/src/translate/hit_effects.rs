//! FNV/FO3 `CREA.EITM`: the actor effect a creature's natural attack applies on hit. FO4 casts an attack's `ATKD` spell with
//! the victim as its target whatever the spell's own delivery says, and only a fire-and-forget spell lasts for its effect's
//! duration, so [`delivery`] gives these spells the `SPIT` of a hit spell. A Self effect (a glowing one's burst, a deathclaw's
//! knockback) belongs on the attacker instead: its attacks carry a generated Touch spell whose script casts it there.

use std::collections::BTreeMap;

use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, Site, SiteKind};
use conv_translate::world::World;

use super::magic::{FO4_CAST_FIRE_AND_FORGET, FO4_SPEL_SPIT_LEN, FO4_TARGET_TOUCH, LEGACY_EFIT_LEN};
use super::mgef::u32_at;

const REGISTRY: &str = "legacy/hit-effects";
const FO4_TARGET_SELF: u32 = 0;
const LEGACY_RANGE_SELF: u32 = 0;
const SPELL_TYPE_ABILITY: u32 = 4;

pub const ON_ATTACKER_SCRIPT: &str = "B21_LegacyHitEffectOnAttacker";
const ON_ATTACKER_PROPERTY: &str = "AttackerEffect";
pub const ON_ATTACKER_SOURCE: &str = "ScriptName B21_LegacyHitEffectOnAttacker extends ActiveMagicEffect

Spell Property AttackerEffect Auto Const Mandatory

Event OnEffectStart(Actor akTarget, Actor akCaster)
    AttackerEffect.Cast(akCaster, akCaster)
EndEvent
";

struct HitEffect {
    on_attacker: Option<OnAttacker>,
}

struct OnAttacker {
    editor_id: String,
    effect: FormKey,
    spell: FormKey,
}

type HitEffects = BTreeMap<FormKey, HitEffect>;

fn hit_effects(world: &World) -> Option<&HitEffects> {
    world.registries.try_get::<HitEffects>(REGISTRY).and_then(|rows| rows.first())
}

/// Synthetic source plugin of the on-attacker spells; the local id is the source spell's.
pub fn on_attacker_plugin(spell_plugin: &str) -> String {
    format!("__b21_hit_effect_on_attacker__:{spell_plugin}")
}

/// FO4 `SPIT` delivery of a source spell some creature applies on hit.
pub fn delivery(world: &World, spell: FormKey) -> Option<u32> {
    let effect = hit_effects(world)?.get(&spell)?;
    Some(if effect.on_attacker.is_some() { FO4_TARGET_SELF } else { FO4_TARGET_TOUCH })
}

fn source_spell(world: &World, key: FormKey) -> Option<Rec> {
    let name = world.names.name(key.plugin);
    let plugin = std::iter::once(&world.source).chain(&world.source_masters).find(|plugin| plugin.name.eq_ignore_ascii_case(name))?;
    plugin.read((plugin.own_index() << 24) | key.local).filter(|record| record.sig == *b"SPEL")
}

pub fn seed(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    let mut spells = BTreeMap::new();
    for &raw in world.source.form_ids(b"CREA") {
        let Some(creature) = world.source.read(raw) else { continue };
        let Some(key) = creature.first(b"EITM").filter(|bytes| bytes.len() == 4).and_then(|bytes| world.source_key(u32_at(bytes, 0))) else { continue };
        if let Some(spell) = source_spell(world, key) {
            spells.entry(key).or_insert(spell);
        }
    }
    let mut out = HitEffects::new();
    let mut mapper = Mapper { state, map: &mut world.mapper };
    for (key, spell) in spells {
        // An ability is constant by nature; a creature that names one lists it among its own effects too.
        if spell.first(b"SPIT").is_some_and(|data| data.len() >= 4 && u32_at(data, 0) == SPELL_TYPE_ABILITY) {
            continue;
        }
        let mut ranges = spell.subs.iter().filter(|sub| sub.sig == *b"EFIT" && sub.data.len() == LEGACY_EFIT_LEN).map(|sub| u32_at(&sub.data, 12)).peekable();
        let on_self = ranges.peek().is_some() && ranges.all(|range| range == LEGACY_RANGE_SELF);
        let on_attacker = if on_self {
            let plugin = world.names.name(key.plugin).to_string();
            let identity = form(&plugin, key.local);
            let synthetic = FormKey { plugin: world.names.intern(&on_attacker_plugin(&plugin)), local: key.local };
            Some(OnAttacker {
                editor_id: format!("B21_HitEffectOnAttacker_{}", spell.first(b"EDID").map(conv_translate::default::zstring).unwrap_or_else(|| format!("{:06X}", key.local))),
                effect: mapper.allocate_keyed_unmapped(&ConverterKey::new("MGEF.hit_effect_on_attacker", &identity))?,
                spell: mapper.allocate_keyed(synthetic, &ConverterKey::new("SPEL.hit_effect_on_attacker", &identity))?,
            })
        } else {
            None
        };
        out.insert(key, HitEffect { on_attacker });
    }
    let count = out.len();
    world.registries.insert(REGISTRY, vec![out]);
    Ok(count)
}

/// After the records, once every source spell has its target id.
pub fn emit(world: &mut World, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<usize, ConversionError> {
    let (mut count, mut lost) = (0, Vec::new());
    for (source, effect) in hit_effects(world).into_iter().flatten() {
        let Some(on_attacker) = &effect.on_attacker else { continue };
        let Some(&target) = world.mapper.get(source) else {
            lost.push(on_attacker.spell);
            continue;
        };
        for (head, subs, sites) in on_attacker_records(on_attacker, target) {
            out.try_add(emitter.bind(&world.names, &head, subs, &sites))?;
        }
        count += 1;
    }
    // A creature whose effect did not convert then finds no spell and reports it.
    world.mapper.retain(|_, target| !lost.contains(target));
    Ok(count)
}

fn on_attacker_records(on_attacker: &OnAttacker, source_target: FormKey) -> [(TRec, Vec<Sub>, Vec<Site>); 2] {
    let head = |sig: [u8; 4], key| TRec { sig, key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
    let zstring = |text: String| [text.into_bytes(), vec![0]].concat();
    let vmad = object_property_vmad(ON_ATTACKER_SCRIPT, ON_ATTACKER_PROPERTY);
    let property_at = vmad.len() as u32 - 4;
    let effect = vec![
        Sub { sig: *b"EDID", data: zstring(format!("{}Effect", on_attacker.editor_id)) },
        Sub { sig: *b"VMAD", data: vmad },
        Sub { sig: *b"DATA", data: script_effect_data() },
    ];
    let mut spit = vec![0; FO4_SPEL_SPIT_LEN];
    const MANUAL_COST: u32 = 1;
    for (at, value) in [(4, MANUAL_COST), (16, FO4_CAST_FIRE_AND_FORGET), (20, FO4_TARGET_TOUCH)] {
        spit[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    let spell = vec![
        Sub { sig: *b"EDID", data: zstring(on_attacker.editor_id.clone()) },
        Sub { sig: *b"OBND", data: vec![0; 12] },
        Sub { sig: *b"SPIT", data: spit },
        Sub { sig: *b"EFID", data: vec![0; 4] },
        Sub { sig: *b"EFIT", data: vec![0; 12] },
    ];
    [
        (head(*b"MGEF", on_attacker.effect), effect, vec![Site { sub: 1, off: property_at, kind: SiteKind::FormRef(source_target) }]),
        (head(*b"SPEL", on_attacker.spell), spell, vec![Site { sub: 3, off: 0, kind: SiteKind::FormRef(on_attacker.effect) }]),
    ]
}

/// One script with one object property, whose FormID is the last four bytes.
fn object_property_vmad(script: &str, property: &str) -> Vec<u8> {
    const PROPERTY_OBJECT: u8 = 1;
    const PROPERTY_EDITED: u8 = 1;
    const NO_ALIAS: i16 = -1;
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
    d.extend_from_slice(&[PROPERTY_OBJECT, PROPERTY_EDITED]);
    d.extend_from_slice(&0u16.to_le_bytes());
    d.extend_from_slice(&NO_ALIAS.to_le_bytes());
    d.extend_from_slice(&[0; 4]);
    d
}

/// FO4 MGEF `DATA`: a hidden Script effect with the flags of FO4's own scripted hit effects (`PerkSniperPushEffect`).
fn script_effect_data() -> Vec<u8> {
    const RECOVER_NO_DURATION_NO_MAGNITUDE: u32 = 0x2 | 0x200 | 0x400;
    const HIDE_IN_UI: u32 = 0x8000;
    const ARCHETYPE_SCRIPT: u32 = 1;
    const SOUND_LEVEL_NORMAL: u32 = 1;
    let mut d = vec![0; 152];
    for (at, value) in [
        (0, RECOVER_NO_DURATION_NO_MAGNITUDE | HIDE_IN_UI),
        (64, ARCHETYPE_SCRIPT),
        (80, FO4_CAST_FIRE_AND_FORGET),
        (84, FO4_TARGET_TOUCH),
        (112, 1f32.to_bits()),
        (140, SOUND_LEVEL_NORMAL),
    ] {
        d[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    d
}
