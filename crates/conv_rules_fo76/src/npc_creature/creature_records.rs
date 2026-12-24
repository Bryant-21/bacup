//! Small creature rules (whole-plugin; NPC rules gate each record on [`creature::npc_is_creature`]).
//! - `augment_creature_factions`: FO4 creatures need `WildlifeFaction` (`Fallout4.esm:022B31`) to be treated
//!   as hostile wildlife, so a rank-0 SNAM is appended when none names it.
//! - `fix_creature_weapon_fire_seconds`: creature guns (EditorID heuristic, anim type 9) with a ~0
//!   `animation_fire_seconds` get half their attack seconds.
//! - `strip_creature_subgraph_additive_race`: drops RACE SADD (except `OguaRace`, whose FO76 additive race is
//!   kept).
//! - `bind_creature_scripts`: attaches the scripts FO4 creatures expect (Floater death explosions, the
//!   Liberator race effect) when the record has no VMAD and every object property resolves.
//! - `cleanup_bodypart_data`: a BPTD named by a RACE GNAM takes that race's male skeletal model as its MODL.

use conv_core::error::ConversionError;
use conv_codecs::vmad::{Object, Property, Script, Tail, Value, Vmad};
use conv_codecs::{Codec, Game};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;
use rustc_hash::FxHashMap;

use super::creature::{self, edid, likely_creature_weapon_editor_id, race_rule_applies, reference, zstring};
use super::{NPC_, RACE, u32_at};
use super::{BuildCtx, Outcome, Rules, per_record};
use conv_core::engine::RuleFactory;
use super::support::MemberOrder;

pub const AUGMENT_FACTIONS: RuleFactory = RuleFactory { name: "augment_creature_factions", build: |c| super::rule_set(build(c, Kind::Factions)) };
pub const NULLIFY_DEATH_ITEMS: RuleFactory = RuleFactory { name: "nullify_creature_death_items", build: |c| super::rule_set(build(c, Kind::DeathItems)) };
pub const FIRE_SECONDS: RuleFactory = RuleFactory { name: "fix_creature_weapon_fire_seconds", build: |c| super::rule_set(build(c, Kind::FireSeconds)) };
pub const STRIP_SUBGRAPH_ADDITIVE_RACE: RuleFactory =
    RuleFactory { name: "strip_creature_subgraph_additive_race", build: |c| super::rule_set(build(c, Kind::StripSadd)) };
pub const BIND_SCRIPTS: RuleFactory = RuleFactory { name: "bind_creature_scripts", build: |c| super::rule_set(build(c, Kind::BindScripts)) };
pub const CLEANUP_BODYPART_DATA: RuleFactory = RuleFactory { name: "sweep@41", build: |c| super::rule_set(build(c, Kind::BodypartData)) };

#[derive(Clone, Copy)]
enum Kind {
    Factions,
    DeathItems,
    FireSeconds,
    StripSadd,
    BindScripts,
    BodypartData,
}

struct CreatureRecords {
    kind: Kind,
    order: MemberOrder,
}

fn build(ctx: &BuildCtx<'_>, kind: Kind) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(CreatureRecords { kind, order: MemberOrder::for_game(ctx.target_game)? })))
}

const WILDLIFE_FACTION: u32 = 0x022B31;
const WEAP_ANIM_TYPE: usize = 54;
const WEAP_ATTACK_SECONDS: usize = 106;
const WEAP_DNAM_MIN: usize = 110;
const ANIM_TYPE_GUN: u8 = 9;

impl Rules for CreatureRecords {
    fn needs_mapper(&self) -> bool {
        match self.kind {
            Kind::Factions | Kind::DeathItems | Kind::StripSadd | Kind::FireSeconds | Kind::BindScripts | Kind::BodypartData => false,
        }
    }

    fn run(&self, world: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        let order = &self.order;
        let (name, ids, moved) = match self.kind {
            Kind::Factions => (AUGMENT_FACTIONS.name, per_record(world, &[NPC_], |w, r| augment_factions(order, w, r)), true),
            Kind::DeathItems => (NULLIFY_DEATH_ITEMS.name, per_record(world, &[NPC_], nullify_death_items), true),
            Kind::FireSeconds => (FIRE_SECONDS.name, per_record(world, &[*b"WEAP"], |_, r| fire_seconds(r)), false),
            Kind::StripSadd => (STRIP_SUBGRAPH_ADDITIVE_RACE.name, per_record(world, &[RACE], |_, r| strip_sadd(r)), true),
            Kind::BindScripts => {
                let mut ids = per_record(world, &[NPC_], |w, r| bind_scripts(order, w, r));
                ids.extend(per_record(world, &[*b"MGEF"], |w, r| bind_scripts(order, w, r)));
                (BIND_SCRIPTS.name, ids, true)
            }
            Kind::BodypartData => {
                let skeletons = bodypart_skeletons(world);
                (CLEANUP_BODYPART_DATA.name, per_record(world, &[*b"BPTD"], |_, r| bodypart_model(&skeletons, r)), false)
            }
        };
        out.report.changed(name, ids.len());
        if moved {
            out.moved = ids;
        }
        out
    }
}

fn augment_factions(order: &MemberOrder, w: &World, mut rec: Rec) -> Option<Rec> {
    if !creature::npc_is_creature(w, &rec) {
        return None;
    }
    let present = rec
        .subs
        .iter()
        .any(|s| s.sig == *b"SNAM" && s.data.len() >= 5 && u32_at(&s.data, 0).unwrap() & 0x00FF_FFFF == WILDLIFE_FACTION);
    if present {
        return None;
    }
    let mut data = WILDLIFE_FACTION.to_le_bytes().to_vec();
    data.push(0);
    order.insert(&mut rec, Sub { sig: *b"SNAM", data });
    Some(rec)
}

fn nullify_death_items(w: &World, mut rec: Rec) -> Option<Rec> {
    if !rec.has(b"INAM") || !creature::npc_is_creature(w, &rec) {
        return None;
    }
    let before = rec.subs.len();
    rec.subs.retain(|s| s.sig != *b"INAM" || !death_item_invalid(w, &s.data));
    (rec.subs.len() != before).then_some(rec)
}

/// Null (decodes to nothing), or a target/master FormID with no record behind it.
fn death_item_invalid(w: &World, data: &[u8]) -> bool {
    let Some(raw) = u32_at(data, 0).filter(|r| *r != 0) else { return true };
    let key = w.target_key(raw);
    key.local == 0 || w.exists(key) == Some(false)
}

fn fire_seconds(mut rec: Rec) -> Option<Rec> {
    let eid = edid(&rec).unwrap_or_default().to_ascii_lowercase();
    if !likely_creature_weapon_editor_id(&eid) {
        return None;
    }
    let dnam = rec.first(b"DNAM").filter(|d| d.len() >= WEAP_DNAM_MIN)?;
    let attack = f32::from_le_bytes(dnam[WEAP_ATTACK_SECONDS..WEAP_ATTACK_SECONDS + 4].try_into().unwrap());
    if dnam[WEAP_ANIM_TYPE] != ANIM_TYPE_GUN || attack <= 0.0 {
        return None;
    }
    let fire = (attack * 0.5 * 1_000_000.0).round() / 1_000_000.0;
    let fnam = rec.subs.iter_mut().find(|s| s.sig == *b"FNAM")?;
    let current = f32::from_le_bytes(fnam.data.get(..4)?.try_into().unwrap());
    if current >= 0.001 {
        return None;
    }
    fnam.data[..4].copy_from_slice(&fire.to_le_bytes());
    Some(rec)
}

fn strip_sadd(mut rec: Rec) -> Option<Rec> {
    if !race_rule_applies(&rec) || edid(&rec).is_some_and(|e| e.eq_ignore_ascii_case("OguaRace")) {
        return None;
    }
    rec.remove_all(b"SADD").then_some(rec)
}

enum Prop {
    Object { name: &'static str, sig: [u8; 4], local: u32, editor_id: &'static str },
    Int { name: &'static str, value: i32 },
}

struct Binding {
    sig: [u8; 4],
    editor_id: &'static str,
    script: &'static str,
    properties: &'static [Prop],
}

const BINDINGS: &[Binding] = &[
    Binding {
        sig: NPC_,
        editor_id: "EncFloaterFlamer01Template",
        script: "Creatures:FloaterScript",
        properties: &[Prop::Object { name: "DeathExplosion", sig: *b"EXPL", local: 0x55DA71, editor_id: "crExplosionFloaterFlamerDeath" }],
    },
    Binding {
        sig: NPC_,
        editor_id: "EncFloaterFreezer01Template",
        script: "Creatures:FloaterScript",
        properties: &[Prop::Object { name: "DeathExplosion", sig: *b"EXPL", local: 0x55DA6F, editor_id: "crExplosionFloaterFreezerDeath" }],
    },
    Binding {
        sig: NPC_,
        editor_id: "EncFloaterGnasher01Template",
        script: "Creatures:FloaterScript",
        properties: &[Prop::Object { name: "DeathExplosion", sig: *b"EXPL", local: 0x55DA72, editor_id: "crExplosionFloaterGnasherDeath" }],
    },
    Binding {
        sig: *b"MGEF",
        editor_id: "abLiberatorRaceEffect",
        script: "Creatures:LiberatorRaceScript",
        properties: &[
            Prop::Object { name: "LiberatorRangedWeapon", sig: *b"WEAP", local: 0x10D80A, editor_id: "crLiberatorLaserGun" },
            Prop::Int { name: "WeaponFireMaxShots", value: 3 },
            Prop::Int { name: "WeaponFireRestTime", value: 3 },
        ],
    },
];

fn bind_scripts(order: &MemberOrder, w: &World, mut rec: Rec) -> Option<Rec> {
    let eid = edid(&rec)?;
    let binding = BINDINGS.iter().find(|b| b.sig == rec.sig && b.editor_id.eq_ignore_ascii_case(&eid))?;
    if rec.has(b"VMAD") {
        return None;
    }
    let mut properties = Vec::with_capacity(binding.properties.len());
    for prop in binding.properties {
        let (name, value) = match prop {
            Prop::Object { name, sig, local, editor_id } => {
                let target = (rec.form_id & 0xFF00_0000) | local;
                let found = w.target_record(target)?;
                if found.sig != *sig || !edid(&found).is_some_and(|e| e.eq_ignore_ascii_case(editor_id)) {
                    return None;
                }
                (*name, Value::Object(Object { form_id: target, alias: -1, unused: 0 }))
            }
            Prop::Int { name, value } => (*name, Value::Int(*value)),
        };
        properties.push(Property { name: name.as_bytes().to_vec(), flags: 1, value });
    }
    let vmad = Vmad {
        game: Game::Fo4,
        version: 6,
        object_format: 2,
        scripts: vec![Script { name: binding.script.as_bytes().to_vec(), flags: 0, properties }],
        tail: Tail::None,
    };
    order.insert(&mut rec, Sub { sig: *b"VMAD", data: vmad.encode() });
    Some(rec)
}

fn bodypart_skeletons(w: &World) -> FxHashMap<u32, Vec<u8>> {
    let mut map = FxHashMap::default();
    for id in w.target_form_ids(&RACE) {
        let Some(race) = w.target_record(id) else { continue };
        let Some(bptd) = race.first(b"GNAM").and_then(|d| u32_at(d, 0)).and_then(|raw| reference(w, raw)) else {
            continue;
        };
        let Some(model) = male_skeletal_model(&race) else { continue };
        if !model.is_empty() {
            map.insert(bptd, model);
        }
    }
    map
}

fn male_skeletal_model(race: &Rec) -> Option<Vec<u8>> {
    let mnam = race.subs.iter().position(|s| s.sig == *b"MNAM")?;
    let anam = race.subs[mnam + 1..].iter().find(|s| s.sig == *b"ANAM")?;
    Some(zstring(&anam.data).into_bytes())
}

fn bodypart_model(skeletons: &FxHashMap<u32, Vec<u8>>, mut rec: Rec) -> Option<Rec> {
    let model = skeletons.get(&rec.form_id)?;
    let modl = rec.subs.iter_mut().find(|s| s.sig == *b"MODL")?;
    if zstring(&modl.data).as_bytes() == model.as_slice() {
        return None;
    }
    modl.data = model.clone();
    modl.data.push(0);
    Some(rec)
}
