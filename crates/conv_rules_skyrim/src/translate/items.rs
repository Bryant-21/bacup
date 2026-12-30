//! Item, actor and world rules of the Skyrim → FO4 pair. Only the `Bytes`/scalar branches are handled: the raw
//! decoder never builds `Struct`/`List` values for these subrecords.

use conv_core::error::ConversionError;
use conv_core::plugin::Sig;
use conv_rules_fo76::translate::fields::{bind_struct_links, edit, Entry, V};
use conv_rules_fo76::translate::lane_c::{set_text, text};
use conv_rules_fo76::translate::strings::canonical_model_path;
use conv_rules_legacy::translate::{fields as legacy, skills};
use conv_translate::default::hand::magic_actor_value;
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::ranged;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::World;
use rustc_hash::{FxHashMap, FxHashSet};

use super::creatures::{self, ReservedKind};
use super::named::{fit, Nv};
use super::{fo4, strict_key};

fn pos(es: &[Entry], sig: &[u8; 4]) -> Option<usize> {
    es.iter().position(|e| e.sig == *sig)
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn first_bytes<'a>(es: &'a [Entry], sig: &[u8; 4]) -> Option<&'a [u8]> {
    es.iter().find(|e| e.sig == *sig).and_then(|e| e.kind.is_bytes().then_some(e.data.as_slice()))
}

/// Skyrim `DATA` → FO4 `DATA` (value, weight) and `DNAM`.
pub fn normalize_skyrim_ammo(world: &World, c: &mut Cand) -> Result<(), ConversionError> {
    if c.rec.sig != *b"AMMO" || c.rec.first(b"DNAM").is_some() {
        return Ok(());
    }
    edit(c, |es| {
        let Some(at) = pos(es, b"DATA") else { return Ok(()) };
        if !es[at].kind.is_bytes() {
            return Err(ConversionError::InvalidData("Skyrim AMMO requires source DATA bytes".into()));
        }
        let source = es[at].data.clone();
        if !matches!(source.len(), 16 | 20) {
            return Err(ConversionError::Unsupported(format!("Skyrim AMMO has unsupported DATA length {}", source.len())));
        }
        let raw = u32_at(&source, 0);
        let projectile = if raw == 0 { None } else { Some(strict_key(world, raw).ok_or_else(|| ConversionError::InvalidData(format!("Skyrim AMMO projectile {raw:08X} has no source owner")))?) };
        let flags = u32_at(&source, 4);
        let damage = f32_at(&source, 8);
        let value = u32_at(&source, 12);
        let weight = if source.len() == 20 { f32_at(&source, 16) } else { 0.0 };
        // Skyrim's NonBolt bit shares FO4's unrelated HasCountBased3D position.
        let [data, dnam] = ranged::ammo(world, value, weight, projectile, (flags & 3) as u8, damage);
        es[at] = entry(data);
        es.push(entry(dnam));
        Ok(())
    })
}

const SKYRIM_BOOK_TEACHES_SKILL: u8 = 0x01;
const SKYRIM_BOOK_TEACHES_SPELL: u8 = 0x04;

/// Skyrim BOOK `DATA` (flags, type, 2 pad bytes, teaches, value, weight) → FO4 `DATA` (value, weight) and `DNAM`;
/// FO4 read Skyrim's flags and Teaches as value and weight. Can't Be Taken is the same bit in both games. A spell
/// tome adds its spell: FO4's `TESObjectBOOK::Read` runs `Actor::AddSpell`, which puts it in the known spells
/// Northern Fables lists. A skill book advances the skill's FO4 actor value (0x376..): `Read` raises it by one.
pub fn lower_skyrim_book(world: &World, c: &mut Cand) {
    legacy::edit(c, |es| {
        let Some(at) = es.iter().position(|e| e.is(b"DATA") && e.kind.is_bytes() && e.data.len() == 16) else { return };
        let source = &es[at].data;
        let (flags, teaches) = (source[0], u32_at(source, 4));
        let taught = if flags & SKYRIM_BOOK_TEACHES_SPELL != 0 {
            strict_key(world, teaches).map(|spell| (skills::FO4_BOOK_ADD_SPELL, spell))
        } else if flags & SKYRIM_BOOK_TEACHES_SKILL != 0 {
            magic_actor_value(world, teaches).flatten().map(|skill| (skills::FO4_BOOK_ADVANCE_ACTOR_VALUE, skill))
        } else {
            None
        };
        let flags = (flags & skills::FO4_BOOK_CANT_BE_TAKEN) | taught.map_or(0, |(flag, _)| flag);
        let book = skills::fo4_book(u32_at(source, 8), f32_at(source, 12), flags, taught.map(|(_, form)| form));
        skills::put_fo4_book(es, at, book);
    });
}

/// The ammo a converted bow or crossbow is loaded with: Skyrim's base arrows and bolts. A Skyrim WEAP names
/// none (any arrow fits a bow), but FO4 fires, reloads and counts the weapon instance's ammo, so without it
/// FO4's own fire launches nothing until Northern Fables binds the stack the holder carries.
pub struct RangedAmmo {
    arrow: Option<FormKey>,
    bolt: Option<FormKey>,
}

impl RangedAmmo {
    pub fn of(world: &World) -> Self {
        // shortcut: searches only the source plugin's own AMMO, so a Skyrim mod converted on its own keeps ammo 0;
        // search world.source_masters too once standalone mods convert.
        let find = |editor_id: &str| {
            world
                .source
                .form_ids(b"AMMO")
                .iter()
                .copied()
                .find(|&id| {
                    world.source.read(id).is_some_and(|rec| {
                        rec.first(b"EDID").is_some_and(|edid| edid.strip_suffix(b"\0").unwrap_or(edid).eq_ignore_ascii_case(editor_id.as_bytes()))
                    })
                })
                .and_then(|id| strict_key(world, id))
        };
        Self { arrow: find("IronArrow"), bolt: find("DLC1BoltSteel") }
    }

    fn loaded(&self, animation_type: u8) -> Option<FormKey> {
        match animation_type {
            ranged::BOW => self.arrow,
            ranged::CROSSBOW => self.bolt,
            _ => None,
        }
    }
}

fn entry(part: conv_translate::melee::Part) -> Entry {
    Entry { sig: part.sig, data: part.data, kind: part.kind, sites: part.sites }
}

/// The links a templated weapon (`CNAM`) takes from its template when its own record has none.
/// shortcut: the CK flattens every other template field into the record; decode the template when a plugin needs one.
fn inherit_template_links(world: &World, c: &mut Cand) {
    const LINKS: [&[u8; 4]; 8] = [b"ETYP", b"BIDS", b"BAMT", b"INAM", b"WNAM", b"TNAM", b"NAM9", b"NAM8"];
    let raw = |rec: &conv_core::plugin::Rec, sig: &[u8; 4]| rec.first(sig).filter(|d| d.len() == 4).map(|d| u32_at(d, 0)).filter(|raw| *raw != 0);
    let mut inherited = Vec::new();
    let mut seen = Vec::new();
    let mut template = c.rec.first(b"CNAM").filter(|d| d.len() == 4).map(|d| u32_at(d, 0));
    while let Some(id) = template.filter(|id| *id != 0 && !seen.contains(id)) {
        seen.push(id);
        let Some(rec) = world.source.read(id).filter(|rec| rec.sig == *b"WEAP") else { break };
        for sig in LINKS {
            if c.rec.first(sig).is_none()
                && !inherited.iter().any(|e: &Entry| e.sig == *sig)
                && let Some(key) = raw(&rec, sig).and_then(|raw| strict_key(world, raw))
            {
                inherited.push(Entry::fk(sig, key));
            }
        }
        template = raw(&rec, b"CNAM");
    }
    if !inherited.is_empty() {
        edit(c, |es| es.extend(inherited));
    }
}

/// Skyrim `DATA`/`DNAM`/`CRDT` and the sound subrecords → FO4 `DNAM`, `FNAM`, `CRDT`.
pub fn normalize_skyrim_weapon(world: &World, ammo: &RangedAmmo, c: &mut Cand) -> Result<(), ConversionError> {
    if c.rec.sig != *b"WEAP" || c.rec.first(b"DATA").is_none() {
        return Ok(());
    }
    inherit_template_links(world, c);
    edit(c, |es| {
        let source = first_bytes(es, b"DNAM").ok_or(ConversionError::InvalidData("Skyrim WEAP requires source DNAM bytes".into()))?.to_vec();
        let inventory = first_bytes(es, b"DATA").ok_or(ConversionError::InvalidData("Skyrim WEAP requires source DATA bytes".into()))?.to_vec();
        if source.len() != 100 || inventory.len() != 10 {
            return Err(ConversionError::Unsupported(format!("Skyrim WEAP has unsupported DATA/DNAM lengths {}/{}", inventory.len(), source.len())));
        }
        let animation_type = source[0];
        let melee = animation_type <= 6;
        let damage = u16::from_le_bytes([inventory[8], inventory[9]]);
        if animation_type > 9 {
            return Err(ConversionError::Unsupported(format!("unsupported Skyrim weapon animation type {animation_type}")));
        }
        let source_flags = u16::from_le_bytes([source[12], source[13]]);
        let mut flags = u32_at(&source, 40) & (1 | 2 | 16 | 32 | 64 | 4096 | 8192);
        for (source_bit, target_bit) in [(1, 16384), (8, 131072), (32, 524288), (128, 1048576)] {
            if source_flags & source_bit != 0 {
                flags |= target_bit;
            }
        }
        let mut critical_damage_mult = ranged::BASE_CRITICAL_DAMAGE_MULT;
        let mut critical_effect = None;
        if let Some(critical) = first_bytes(es, b"CRDT") {
            let offset = match critical.len() {
                16 => 12,
                24 => 16,
                length => return Err(ConversionError::Unsupported(format!("unsupported Skyrim WEAP CRDT length {length}"))),
            };
            // Skyrim adds a flat amount on a critical hit; a staff has no base damage to scale.
            if !melee && damage != 0 {
                critical_damage_mult = 1.0 + f32::from(u16::from_le_bytes([critical[0], critical[1]])) / f32::from(damage);
            }
            if critical[8] & 1 != 0 {
                flags |= 256;
            }
            let raw = u32_at(critical, offset);
            if raw != 0 {
                critical_effect = Some(strict_key(world, raw).ok_or_else(|| ConversionError::InvalidData(format!("Skyrim WEAP critical effect {raw:08X} has no source owner")))?);
            }
        }
        // A present sound subrecord (even a null one) takes its slot; a melee TNAM is the attack sound only without SNAM.
        let sound = |sig: &[u8; 4]| es.iter().find(|e| e.sig == *sig).map(|e| Nv::of(e).key());
        let sounds = ranged::Sounds {
            attack: sound(b"SNAM").or_else(|| if melee { sound(b"TNAM") } else { None }).flatten(),
            attack_2d: sound(b"XNAM").flatten(),
            attack_loop: sound(b"NAM7").flatten(),
            attack_fail: if melee { None } else { sound(b"TNAM").flatten() },
            idle: sound(b"UNAM").flatten(),
            equip: sound(b"NAM9").flatten(),
            unequip: sound(b"NAM8").flatten(),
        };
        let weapon = ranged::Weapon {
            ammo: ammo.loaded(animation_type),
            animation_type,
            speed: f32_at(&source, 4),
            reach: f32_at(&source, 8),
            min_range: f32_at(&source, 28),
            max_range: f32_at(&source, 32),
            on_hit: u32_at(&source, 36),
            flags,
            weight: f32_at(&inventory, 4),
            value: u32_at(&inventory, 0),
            damage,
            sound_level: es.iter().find(|e| e.sig == *b"VNAM").and_then(|e| Nv::of(e).u32()).unwrap_or(0),
            sounds,
            rumble: [f32_at(&source, 52), f32_at(&source, 56), f32_at(&source, 60)],
            projectiles: source[26],
            critical_damage_mult,
            critical_effect,
        };
        let fitted = ranged::weapon(world, &weapon);
        es.retain(|e| !matches!(&e.sig, b"DATA" | b"DNAM" | b"CRDT" | b"FNAM" | b"VNAM" | b"SNAM" | b"XNAM" | b"NAM7" | b"TNAM" | b"UNAM" | b"NAM9" | b"NAM8" | b"NNAM"));
        es.extend(fitted.map(entry));
        Ok(())
    })
}

const HUMAN_RACE_LOCAL_ID: u32 = 0x013746;
const SKYRIM_NORD_RACE_LOCAL_ID: u32 = 0x013746;

/// The add-ons converted creatures wear (draugr beards, saddles, dragon skins), and the races that wear them.
#[derive(Default)]
pub struct CreatureAddons {
    /// Source creature race -> output race.
    races: FxHashMap<FormKey, FormKey>,
    /// Source ARMA -> the output races wearing it, its own (`RNAM`) first. None for a mesh people wear too: it is skinned
    /// to one skeleton, theirs.
    // shortcut: a skeleton's hood or a Soul Cairn Keeper's armor stays off; give creatures their own ARMA and mesh copy to carry it.
    worn_by: FxHashMap<FormKey, Vec<FormKey>>,
    /// The ARMAs that are a creature's own body.
    bodies: FxHashSet<FormKey>,
}

impl CreatureAddons {
    pub fn of(world: &World) -> Self {
        let Some(run) = creatures::run_of(world) else { return Self::default() };
        let of_kind = |kind| run.reservations.iter().filter(move |r| r.kind == kind);
        let mut out = Self {
            races: of_kind(ReservedKind::Race).map(|r| (r.source, r.target)).collect(),
            bodies: of_kind(ReservedKind::ArmorAddon).map(|r| r.source).collect(),
            ..Self::default()
        };
        let people: FxHashSet<FormKey> = super::seed::humanoid_races(world).into_iter().map(|(race, _)| race).collect();
        let mut people_models = FxHashSet::default();
        let mut candidates = Vec::new();
        for &raw in world.source.form_ids(b"ARMA") {
            let (Some(rec), Some(addon)) = (world.source.read(raw), world.source_key(raw)) else { continue };
            let races: Vec<FormKey> = [b"RNAM", b"MODL"]
                .into_iter()
                .flat_map(|sig| rec.subs.iter().filter(move |sub| sub.sig == *sig && sub.data.len() == 4))
                .filter_map(|sub| world.source_key(u32_at(&sub.data, 0)))
                .collect();
            let models: Vec<String> = [b"MOD2", b"MOD3"]
                .into_iter()
                .filter_map(|sig| canonical_model_path(&conv_translate::default::zstring(rec.first(sig)?)))
                .map(|model| model.to_ascii_lowercase())
                .collect();
            let worn_by: Vec<FormKey> = races.iter().filter_map(|race| out.races.get(race).copied()).collect();
            if worn_by.is_empty() || races.iter().any(|race| people.contains(race)) {
                people_models.extend(models);
            } else {
                candidates.push((addon, worn_by, models));
            }
        }
        for (addon, worn_by, models) in candidates {
            if !models.iter().any(|model| people_models.contains(model)) {
                out.worn_by.insert(addon, worn_by);
            }
        }
        out
    }
}

/// Skyrim gives Argonians, Khajiit, Orcs, elves, elders and children their own addon on an armor (the Imperial light
/// helmet is a human, an Argonian and a Khajiit helmet). Every humanoid race is FO4's HumanRace here, so all of them
/// drew at once. The armor keeps the addons a Nord wore; one no Nord wore (child gear) keeps them all. A creature's
/// addon draws on its own race only, so it stays, except another creature's body left on the armor (Skyrim's saddle
/// lists a dog): its body slot would hide the wearer's skin.
pub fn keep_worn_armor_addons(world: &World, creatures: &CreatureAddons, c: &mut Cand) {
    let Some(nord) = world.names.get("Skyrim.esm").map(|plugin| FormKey { plugin, local: SKYRIM_NORD_RACE_LOCAL_ID }) else { return };
    let worn_by_nord = |addon: &[u8]| {
        addon.len() == 4
            && world.source.read(u32_at(addon, 0)).is_some_and(|arma| {
                arma.sig == *b"ARMA"
                    && arma.subs.iter().any(|sub| {
                        matches!(&sub.sig, b"RNAM" | b"MODL") && sub.data.len() == 4 && world.source_key(u32_at(&sub.data, 0)) == Some(nord)
                    })
            })
    };
    let creatures_of = |addon: &[u8]| creatures.worn_by.get(&world.source_key(u32_at(addon.get(..4)?, 0))?);
    let addons: Vec<&[u8]> = c.rec.subs.iter().filter(|sub| sub.sig == *b"MODL").map(|sub| &sub.data[..]).collect();
    let any_nord = addons.iter().any(|addon| worn_by_nord(addon));
    let own = c.rec.first(b"RNAM").filter(|race| race.len() == 4).and_then(|race| creatures.races.get(&world.source_key(u32_at(race, 0))?));
    let own = own.filter(|own| addons.iter().any(|addon| creatures_of(addon).is_some_and(|races| races.contains(own))));
    let kept: Vec<bool> = addons
        .iter()
        .map(|addon| match creatures_of(addon) {
            Some(races) => own.is_none_or(|own| races.contains(own)) || !world.source_key(u32_at(addon, 0)).is_some_and(|key| creatures.bodies.contains(&key)),
            None => !any_nord || worn_by_nord(addon),
        })
        .collect();
    if !kept.contains(&false) {
        return;
    }
    let mut kept = kept.into_iter();
    edit(c, |es| es.retain(|e| e.sig != *b"MODL" || kept.next().unwrap()));
}

/// FO4 human race (a creature's add-on: the converted races wearing it), `BODT` → `BOD2`, biped slots, first-person models.
pub fn normalize_skyrim_armor(world: &World, creatures: &CreatureAddons, c: &mut Cand) {
    if !matches!(&c.rec.sig, b"ARMO" | b"ARMA") {
        return;
    }
    let arma = c.rec.sig == *b"ARMA";
    let races = creatures.worn_by.get(&c.source).filter(|_| arma).cloned().unwrap_or_else(|| vec![fo4(world, HUMAN_RACE_LOCAL_ID)]);
    edit(c, |es| {
        let at = pos(es, b"RNAM").unwrap_or(es.len());
        es.retain(|e| e.sig != *b"RNAM");
        es.insert(at.min(es.len()), Entry::fk(b"RNAM", races[0]));
        if arma {
            for e in es.iter_mut().filter(|e| e.sig == *b"BODT") {
                e.sig = *b"BOD2";
            }
        }
        if let Some(e) = es.iter_mut().find(|e| e.sig == *b"BOD2") {
            if e.kind.is_bytes() && e.data.len() >= 4 {
                *e = Entry::uint(b"BOD2", u32_at(&e.data, 0));
            }
            let mask = match e.v() {
                V::Uint(mask) => Some(mask),
                V::Int(mask) if mask >= 0 => Some(mask as u64),
                _ => None,
            };
            if let Some(mask) = mask {
                *e = Entry::uint(b"BOD2", skyrim_mask_to_fo4(mask) as u32);
            }
        }
        if !arma {
            // FO4 reads an armor's addons as INDX + MODL rows; Skyrim's bare MODL had no row to land in and was dropped.
            let addons: Vec<_> = es.iter().enumerate().filter(|(_, e)| e.sig == *b"MODL").map(|(at, _)| at).collect();
            for at in addons.into_iter().rev() {
                es.insert(at, Entry::uint(b"INDX", 0));
            }
        }
        if arma {
            es.retain(|e| e.sig != *b"MODL");
            es.extend(races[1..].iter().map(|race| Entry::fk(b"MODL", *race)));
            let shield = es.iter().find(|e| e.sig == *b"BOD2").is_some_and(|e| e.data.len() == 4 && u32_at(&e.data, 0) & (1 << 29) != 0);
            if shield {
                let male = es.iter().find(|e| e.sig == *b"MOD2").and_then(text).and_then(|path| canonical_model_path(&path));
                let female = es.iter().find(|e| e.sig == *b"MOD3").and_then(text).and_then(|path| canonical_model_path(&path)).or_else(|| male.clone());
                es.retain(|e| !matches!(&e.sig, b"MOD4" | b"MOD5"));
                for (sig, model) in [(b"MOD4", male), (b"MOD5", female)] {
                    if let Some(path) = model.filter(|path| path.to_ascii_lowercase().ends_with(".nif")) {
                        es.push(Entry::str(sig, &format!("{}_1stPerson.nif", &path[..path.len() - 4])));
                    }
                }
                return;
            }
            for e in es.iter_mut().filter(|e| matches!(&e.sig, b"MOD4" | b"MOD5")) {
                if let Some(relative) = text(e).and_then(|p| canonical_model_path(&p))
                    && relative.to_ascii_lowercase().ends_with(".nif")
                    && !relative.to_ascii_lowercase().starts_with("firstperson\\")
                {
                    set_text(e, &format!("FirstPerson\\{relative}"));
                }
            }
        }
    });
}

fn skyrim_mask_to_fo4(source: u64) -> u64 {
    let mut target = 0;
    for slot in 30u8..=61 {
        if source & (1 << (slot - 30)) != 0 {
            for t in skyrim_slot_targets(slot) {
                target |= 1u64 << (t - 30);
            }
        }
    }
    target
}

fn skyrim_slot_targets(slot: u8) -> &'static [u8] {
    match slot {
        // Skyrim's Head hides the face under a closed helmet; FO4's is FaceGen Head, its slot 30 only the top hair.
        30 => &[30, 32],
        31 | 41 => &[31, 52],
        32 => &[33, 36],
        33 => &[34, 35],
        34 => &[37, 38],
        35 | 45 => &[50],
        36 => &[51],
        37 | 38 => &[39, 40],
        39 => &[59],
        40 | 48 | 60 | 61 => &[61],
        42 | 43 => &[46],
        44 | 55 => &[49],
        46 | 56 => &[41],
        47 => &[54],
        49 | 52 | 53 | 54 => &[44, 45],
        50 | 51 => &[53],
        57 | 58 | 59 => &[42, 43],
        _ => &[],
    }
}

/// A Skyrim NPC without a `VTCK` speaks in its race's default voice. The humanoid races become FO4's HumanRace, whose
/// defaults are FO4's own voice types, so the source race's default goes on the NPC. One that takes its traits from
/// a template has the template's voice in both games.
// shortcut: a race in a source master (a mod's NPC on a base-game race) is not read; read `world.source_masters` when mods convert.
pub fn default_skyrim_npc_voice(world: &World, c: &mut Cand) {
    let rec = &c.rec;
    let Some(acbs) = rec.first(b"ACBS").filter(|d| d.len() == 24) else { return };
    let template_traits = u16::from_le_bytes([acbs[18], acbs[19]]) & 1 != 0 && rec.first(b"TPLT").is_some_and(|d| d.len() == 4 && u32_at(d, 0) != 0);
    if template_traits || rec.first(b"VTCK").is_some() {
        return;
    }
    let sex = if u32_at(acbs, 0) & 1 != 0 { 4 } else { 0 };
    let race = rec.first(b"RNAM").filter(|d| d.len() == 4).and_then(|d| world.source.read(u32_at(d, 0))).filter(|race| race.sig == *b"RACE");
    let Some(voice) = race.and_then(|race| race.first(b"VTCK").filter(|d| d.len() == 8).and_then(|d| strict_key(world, u32_at(d, sex)))) else { return };
    edit(c, |es| {
        let at = es.iter().position(|e| matches!(&e.sig, b"TPLT" | b"RNAM")).unwrap_or(es.len());
        es.insert(at, Entry::fk(b"VTCK", voice));
    });
}

const FO4_CITIZEN_CLASS_LOCAL: u32 = 0x0001_326B;
const UNSUPPORTED_SOURCE_NPC_FIELDS: &[[u8; 4]] = &[
    *b"SNAM", *b"TPLT", *b"TPTA", *b"SPCT", *b"SPLO", *b"PRKZ", *b"PRKR", *b"COCT", *b"CNTO", *b"KSIZ", *b"KWDA", *b"PKID", *b"CRIF", *b"DPLT", *b"CS2H", *b"CS2K", *b"CS2D", *b"CS2E", *b"CS2F", *b"CSCR",
    *b"PFRN", *b"ATKR",
];

/// Skyrim-only subrecords dropped, FO4 citizen class. The voice type stays the source's: the NPC's voice files are
/// in that voice type's folder, and Skyrim's lines condition on it.
pub fn normalize_skyrim_npc(world: &World, c: &mut Cand) {
    if c.rec.sig != *b"NPC_" {
        return;
    }
    let class = fo4(world, FO4_CITIZEN_CLASS_LOCAL);
    edit(c, |es| {
        es.retain(|e| !UNSUPPORTED_SOURCE_NPC_FIELDS.contains(&e.sig));
        for e in es.iter_mut().filter(|e| e.sig == *b"CNAM") {
            *e = Entry::fk(b"CNAM", class);
        }
    });
}

/// Skyrim names its sound files relative to `Sound\` (`fx\npc\troll\...`); FO4 SNDRs name them from the game folder
/// (`data\Sound\...`). They move under `data\Sound\B21Skyrim\`, a namespace off FO4's own files that the Animation
/// Bridge catalog stage fills (`bacup_driver::catalogs::bridge_sounds::stage_skyrim_sounds`). Paths that already name
/// `data\` or `sound\` are kept.
pub fn skyrim_sound_file(path: &str) -> Option<String> {
    let relative = path.trim().trim_start_matches(['\\', '/']);
    let lower = relative.to_ascii_lowercase().replace('/', "\\");
    // A few descriptors kept the author's absolute path (`C:\Projects\...\Data\Sound\fx\...`).
    if let Some(at) = lower.find("\\data\\sound\\").filter(|_| lower.contains(':')) {
        return Some(format!("data\\Sound\\B21Skyrim\\{}", relative[at + 12..].replace('/', "\\")));
    }
    if relative.is_empty() || lower.starts_with("data\\") || lower.starts_with("sound\\") {
        return None;
    }
    Some(format!("data\\Sound\\B21Skyrim\\{}", relative.replace('/', "\\")))
}

/// Skyrim keeps an activation prompt in `RNAM`, FO4 in `ATTX`.
pub fn activation_prompt(c: &mut Cand) {
    for sub in c.rec.subs.iter_mut().filter(|sub| sub.sig == *b"RNAM") {
        sub.sig = *b"ATTX";
    }
}

/// Skyrim armor points per FO4 point. A full set stops 5 to 20% of a hit in Skyrim. Copied one to one, FO4's formula stops
/// about 70%, and a shield everything from the front.
const ARMOR_SCALE: u32 = 20;

/// Skyrim's `DNAM` is the armor rating x 100. FO4's `FNAM`: rating u16, base addon index u16, stagger rating u8, padding.
pub fn armor_rating(c: &mut Cand) {
    edit(c, |es| {
        for e in es.iter_mut().filter(|e| e.sig == *b"DNAM" && e.data.len() == 4) {
            let source = u32_at(&e.data, 0);
            let scaled = source.saturating_add(50 * ARMOR_SCALE) / (100 * ARMOR_SCALE);
            let rating = u16::try_from(scaled.max(u32::from(source > 0))).unwrap_or(u16::MAX);
            let mut data = vec![0; 8];
            data[..2].copy_from_slice(&rating.to_le_bytes());
            *e = Entry { sig: *b"FNAM", data, kind: Kind::Fitted, sites: Vec::new() };
        }
    });
}

/// Oakflesh, Fortify Armor and the like add points on the scale of [`armor_rating`].
pub fn armor_rating_effects(world: &World, c: &mut Cand) {
    const ACTOR_VALUE: usize = 68;
    const DAMAGE_RESIST: u32 = 39;
    let mut armor = false;
    for sub in &mut c.rec.subs {
        match &sub.sig {
            b"EFID" if sub.data.len() == 4 => {
                armor = world.source.read(u32_at(&sub.data, 0)).is_some_and(|effect| {
                    effect.sig == *b"MGEF" && effect.first(b"DATA").is_some_and(|data| data.len() >= ACTOR_VALUE + 4 && u32_at(data, ACTOR_VALUE) == DAMAGE_RESIST)
                });
            }
            b"EFIT" if armor && sub.data.len() == 12 => {
                let magnitude = f32_at(&sub.data, 0) / ARMOR_SCALE as f32;
                sub.data[..4].copy_from_slice(&magnitude.to_le_bytes());
            }
            _ => {}
        }
    }
}

pub fn namespace_skyrim_sound_files(c: &mut Cand) {
    edit(c, |es| {
        for e in es.iter_mut().filter(|e| e.sig == *b"ANAM") {
            if let Some(path) = text(e).as_deref().and_then(skyrim_sound_file) {
                set_text(e, &path);
            }
        }
    });
}

/// The 48-byte Skyrim `DATA` → FO4's 64 bytes.
pub fn lower_skyrim_light(c: &mut Cand) {
    if c.rec.sig != *b"LIGH" {
        return;
    }
    edit(c, |es| {
        for e in es.iter_mut().filter(|e| e.sig == *b"DATA" && e.kind.is_bytes() && e.data.len() == 48) {
            let source = &e.data;
            let mut target = vec![0u8; 64];
            target[..40].copy_from_slice(&source[..40]);
            let flags = u32_at(source, 12);
            if flags & 0x200 != 0 {
                target[12..16].copy_from_slice(&((flags & !0x200) | 0x4000).to_le_bytes());
            }
            // Skyrim's value/weight occupy FO4's attenuation slots. Zero-padding
            // also bypasses TESObjectLIGH::Load's legacy attenuation defaults.
            for (offset, value) in [(44, 1.0f32), (48, 2.0), (52, 10.0)] {
                target[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            target[56..64].copy_from_slice(&source[40..48]);
            e.data = target;
            e.kind = conv_translate::default::Kind::Bytes;
        }
    });
}

fn set_bytes(es: &mut Vec<Entry>, sig: &Sig, data: Vec<u8>) {
    es.retain(|e| e.sig != *sig);
    es.push(Entry::bytes(sig, &data));
}

/// Skyrim `HNAM`/legacy `ENAM` → FO4 `HNAM`, `CNAM`, `TNAM`, `DNAM`.
pub fn lower_skyrim_imagespace(c: &mut Cand) {
    if c.rec.sig != *b"IMGS" {
        return;
    }
    edit(c, |es| {
        let bytes = |es: &[Entry], sig: &[u8; 4]| es.iter().find(|e| e.sig == *sig && e.kind.is_bytes()).map(|e| e.data.clone());
        if bytes(es, b"DNAM").is_some_and(|d| d.len() == 24) {
            return;
        }
        let legacy = bytes(es, b"ENAM").filter(|d| d.len() == 56);
        let (source, sunlight, sky) = if let Some(d) = bytes(es, b"HNAM").filter(|d| d.len() == 36) {
            (d, 24, 28)
        } else if let Some(d) = legacy.as_ref() {
            (d[..28].to_vec(), 20, 24)
        } else {
            return;
        };
        // Only sunlight and sky scale carry over. Blur radius, receive-bloom threshold, white, adaptation and bloom do not
        // mean FO4's tonemap values: Skyrim adds bloom after the tonemap, only below the receive threshold, while FO4 adds
        // bloom x scale to every pixel ahead of it. Kept, a clear day's 4.0 bloom (vanilla FO4 exteriors: 0.2) hazed the view.
        let mut hdr: Vec<u8> = [10.0f32, 0.02, 0.33, 0.1, 10.0, 0.5, 1.0, 1.0, 0.18].into_iter().flat_map(f32::to_le_bytes).collect();
        for (from, to) in [(sunlight, 24), (sky, 28)] {
            hdr[to..to + 4].copy_from_slice(&source[from..from + 4]);
        }
        set_bytes(es, b"HNAM", hdr);
        if let Some(legacy) = legacy {
            if bytes(es, b"CNAM").is_none() {
                set_bytes(es, b"CNAM", legacy[28..40].to_vec());
            }
            if bytes(es, b"TNAM").is_none() {
                set_bytes(es, b"TNAM", legacy[40..56].to_vec());
            }
            es.retain(|e| e.sig != *b"ENAM");
        }
        // Skyrim grades gamma-space colour; FO4's HDR shader runs the same formula on linear colour and pivots the contrast on
        // the metered linear average, so a bright sky in view crushed the shadows to black. Contrast has no linear
        // equivalent and stays neutral, as in vanilla FO4 exteriors; the brightness gain is b^2.2 in linear colour.
        if let Some(mut cinematic) = bytes(es, b"CNAM").filter(|d| d.len() == 12) {
            let brightness = f32::from_le_bytes(cinematic[4..8].try_into().unwrap()).powf(2.2);
            cinematic[4..8].copy_from_slice(&brightness.to_le_bytes());
            cinematic[8..12].copy_from_slice(&1.0f32.to_le_bytes());
            set_bytes(es, b"CNAM", cinematic);
        }
        let mut dof = vec![0u8; 24];
        dof[12..16].copy_from_slice(&2.0f32.to_le_bytes());
        if let Some(source) = bytes(es, b"DNAM").filter(|d| matches!(d.len(), 12 | 16)) {
            dof[..source.len()].copy_from_slice(&source);
        }
        set_bytes(es, b"DNAM", dof);
    });
}

pub fn drop_incompatible_debr_modt(c: &mut Cand) {
    if c.rec.sig == *b"DEBR" {
        edit(c, |es| es.retain(|e| e.sig != *b"MODT"));
    }
}

fn map_marker_type(e: &Entry) -> Option<u8> {
    match e.v() {
        V::Uint(v) => u8::try_from(v).ok(),
        V::Int(v) => u8::try_from(v).ok(),
        V::Bytes(b) => b.first().copied(),
        _ => None,
    }
}

/// Skyrim map-marker types → FO4's.
pub fn normalize_refr_map_marker_tnam(c: &mut Cand) {
    if c.rec.sig != *b"REFR" || c.rec.first(b"XMRK").is_none() {
        return;
    }
    edit(c, |es| {
        for e in es.iter_mut().filter(|e| e.sig == *b"TNAM") {
            let Some(source) = map_marker_type(e) else { continue };
            let target = skyrim_map_marker_type_to_fo4(source);
            match e.v() {
                V::Uint(_) | V::Int(_) => {
                    let w = e.data.len().min(8);
                    e.data = u64::from(target).to_le_bytes()[..w].to_vec();
                }
                V::Bytes(b) if !b.is_empty() => e.data[0] = target,
                _ => {}
            }
        }
    });
}

/// Every placed-ref `struct:` FormID slot of the Skyrim schema, laid out alike in FO4: enable parent, linked
/// keyword and ref, activate parent, water reflection, portal rooms, teleport door, navmesh door, lock key
/// (at FO4's offset: `normalize_refr_xloc` runs first).
const PLACED_STRUCT_LINKS: &[(&[u8; 4], &[usize])] =
    &[(b"XESP", &[0]), (b"XLKR", &[0, 4]), (b"XAPR", &[0]), (b"XPWR", &[0]), (b"XPOD", &[0, 4]), (b"XTEL", &[0]), (b"XNDP", &[0]), (b"XLOC", &[4])];

/// Left as bytes, the struct sweep kept an index-00 link wherever Fallout4.esm owns a ref at that object id:
/// Fort Greymoor's Imperial and Stormcloak garrisons both stood, gated by Fallout4.esm refs.
pub fn bind_placed_struct_links(world: &World, c: &mut Cand) {
    if !matches!(&c.rec.sig, b"REFR" | b"ACHR" | b"PGRE" | b"PHZD" | b"PMIS" | b"PARW" | b"PBEA" | b"PFLA" | b"PCON" | b"PBAR") {
        return;
    }
    edit(c, |es| {
        for e in es.iter_mut() {
            if e.is(b"XTEL") && e.kind.is_bytes() && e.data.len() == 32 {
                // FO4 appends the transition cell; a bound struct is written as it is.
                e.data.resize(36, 0);
            }
            bind_struct_links(world, e, PLACED_STRUCT_LINKS);
        }
    });
}

/// FO4's Papyrus `Sound` is a SNDR, Skyrim's a SOUN: a script property naming a SOUN takes the SOUN's descriptor.
/// Left alone it cannot bind ("not the right type") and the script's Play calls hit None.
pub fn sound_properties_to_descriptors(world: &World, c: &mut Cand) {
    let host = c.rec.sig;
    for (sub, kind) in c.rec.subs.iter_mut().zip(&c.kinds) {
        if sub.sig != *b"VMAD" || !kind.is_bytes() { continue; }
        for at in conv_translate::driver::mapper::vmad_object_offsets(&sub.data, &host) {
            let raw = u32::from_le_bytes(sub.data[at..at + 4].try_into().unwrap());
            let Some(sound) = world.source.read(raw).filter(|r| r.sig == *b"SOUN") else { continue };
            let Some(descriptor) = sound.first(b"SDSC").filter(|d| d.len() == 4 && **d != [0; 4]) else { continue };
            sub.data[at..at + 4].copy_from_slice(descriptor);
        }
    }
}

/// FO4's VehicleLinkedRefKeyword_DO keyword, LinkVehicle.
const LINK_VEHICLE: u32 = 0x0F_8FDF;

/// A Skyrim rider's horse (ACHR `XHOR`) as FO4's vehicle link (an `XLKR` keyed LinkVehicle): FO4 loads no `XHOR`, and
/// `Actor::InitiateMountPackage` finds a ride-horse package's horse through that link. Without it General Tullius never
/// mounted at Helgen and his horse stood in the carts' road.
pub fn horse_to_vehicle_link(world: &World, c: &mut Cand) {
    if c.rec.sig != *b"ACHR" {
        return;
    }
    edit(c, |es| {
        let Some(at) = es.iter().position(|e| e.is(b"XHOR")) else { return };
        let horse = es.remove(at);
        let raw = horse.raw().filter(|b| b.len() == 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let Some(horse) = horse.fk_key().or_else(|| raw.and_then(|r| strict_key(world, r))) else { return };
        let keyword = fo4(world, LINK_VEHICLE);
        let data = [keyword.local.to_le_bytes(), horse.local.to_le_bytes()].concat();
        let link = Entry { sig: *b"XLKR", data, kind: Kind::Fitted, sites: vec![(0, SiteKind::FormRef(keyword)), (4, SiteKind::FormRef(horse))] };
        let after_links = es.iter().rposition(|e| e.is(b"XLKR")).map_or(at, |i| i + 1);
        es.insert(after_links, link);
    });
}

/// The other records' `struct:` FormID slots, laid out alike in FO4, as (record, subrecord, row length, FormID
/// offsets in a row; rows repeat to the payload's end, 0 = one row): container, quest-alias and recipe items, leveled-list
/// items, a location's added enable parents and unique actors, the removed cells' world.
const RECORD_STRUCT_LINKS: &[(&[u8; 4], &[u8; 4], usize, &[usize])] = &[
    (b"CONT", b"CNTO", 0, &[0]),
    (b"QUST", b"CNTO", 0, &[0]),
    (b"COBJ", b"CNTO", 0, &[0]),
    (b"LVLI", b"LVLO", 0, &[4]),
    (b"LCTN", b"ACEP", 12, &[0, 4]),
    (b"LCTN", b"ACUN", 12, &[0, 4, 8]),
    (b"LCTN", b"RCEC", 0, &[0]),
];

/// Left as bytes, the struct sweep kept an index-00 id wherever Fallout4.esm owns a record at that object id:
/// Falmer chests held Fallout4.esm statics, leveled lists rolled FO4 NPCs and weapon mods, and the holds' Civil
/// War garrisons were gated by Fallout4.esm refs.
pub fn bind_record_struct_links(world: &World, c: &mut Cand) {
    let rec = c.rec.sig;
    if !RECORD_STRUCT_LINKS.iter().any(|(sig, ..)| **sig == rec) {
        return;
    }
    edit(c, |es| {
        for e in es.iter_mut().filter(|e| e.kind.is_bytes()) {
            let Some(&(_, sub, row, at)) = RECORD_STRUCT_LINKS.iter().find(|(sig, sub, ..)| **sig == rec && e.is(sub)) else { continue };
            let rows = if row == 0 { 1 } else { e.data.len() / row };
            let offsets: Vec<usize> = (0..rows).flat_map(|r| at.iter().map(move |o| r * row + o)).collect();
            bind_struct_links(world, e, &[(sub, &offsets)]);
        }
    });
}

fn skyrim_map_marker_type_to_fo4(source: u8) -> u8 {
    match source {
        0 => 77,
        1 => 1,
        2 => 49,
        3 => 13,
        4 => 0,
        5 => 3,
        6 => 53,
        7 => 10,
        8 => 11,
        9 => 45,
        10 => 28,
        11 => 8,
        12 => 0,
        13 => 26,
        14 => 4,
        15 => 40,
        16 | 17 => 3,
        18 => 8,
        19 | 20 => 4,
        21 => 26,
        22 => 7,
        23 => 28,
        24 => 8,
        25 => 12,
        26 => 8,
        27 => 38,
        28 => 13,
        29 => 3,
        30 => 56,
        31 => 10,
        32 => 13,
        33 => 38,
        34 => 12,
        35 | 37 | 39 | 41 | 43 | 45 | 47 | 49 | 51 => 53,
        36 | 38 | 40 | 42 | 44 | 46 | 48 | 50 | 52 => 1,
        53 => 12,
        54 => 49,
        55 => 8,
        56 => 13,
        57 | 58 => 77,
        59 => 53,
        _ => 77,
    }
}

/// Skyrim's 20-byte `ANAM` → FO4 `ATTN`.
fn fo4_attenuation(e: &Entry) -> Option<Vec<u8>> {
    let source = e.kind.is_bytes().then_some(&e.data)?;
    if source.len() != 20 {
        return None;
    }
    let (min, max) = (f32_at(source, 4), f32_at(source, 8));
    if !min.is_finite() || !max.is_finite() || min < 0.0 || max <= min {
        return None;
    }
    let mut out = Vec::with_capacity(24);
    out.extend_from_slice(&0f32.to_le_bytes());
    out.extend_from_slice(&0f32.to_le_bytes());
    out.extend_from_slice(&min.to_le_bytes());
    out.extend_from_slice(&max.to_le_bytes());
    out.extend_from_slice(&[0, 50, 80, 95]);
    out.extend_from_slice(&source[13..17]);
    Some(out)
}

fn field_u32(e: &Entry) -> Option<u32> {
    match e.v() {
        V::Uint(v) => u32::try_from(v).ok(),
        V::Int(v) => u32::try_from(v).ok(),
        V::Bytes(b) if b.len() == 4 => Some(u32_at(b, 0)),
        _ => None,
    }
}

pub fn normalize_sopm_attenuation(c: &mut Cand) {
    if c.rec.sig != *b"SOPM" {
        return;
    }
    edit(c, |es| {
        if normalize_legacy_sopm(es) {
            return;
        }
        if !es.iter().find(|e| e.sig == *b"NAM1").and_then(map_marker_type).is_some_and(|flags| flags & 1 != 0) {
            return;
        }
        let Some(attenuation) = es.iter().find(|e| e.sig == *b"ANAM").and_then(fo4_attenuation) else { return };
        es.retain(|e| !matches!(&e.sig, b"ANAM" | b"VNAM" | b"ATTN"));
        let vnam = pos(es, b"ONAM").or_else(|| pos(es, b"MNAM").map(|i| i + 1)).unwrap_or(es.len());
        es.insert(vnam, Entry::bytes(b"VNAM", &[0, 0]));
        let attn = pos(es, b"ONAM").map(|i| i + 1).unwrap_or(vnam + 1);
        es.insert(attn, Entry::bytes(b"ATTN", &attenuation));
    });
}

/// Skyrim MOVT `SPED` (walk/run per direction, then rotate-in-place walk/run and, from form version 28,
/// rotate-while-moving run) as FO4's 28 floats: standing/walk/run/sprint per direction, then pitch, roll and yaw by
/// the same four speeds. Standing is 0 and only forward sprints, as in Fallout4.esm; Skyrim has no separate sprint
/// speed, so forward sprint keeps the run speed. Rotation (radians/s in both games): standing and walk take
/// rotate-in-place walk, run and sprint rotate-while-moving run (rotate-in-place run before form version 28).
pub fn widen_skyrim_movt_sped(c: &mut Cand) {
    if c.rec.sig != *b"MOVT" {
        return;
    }
    edit(c, |es| {
        let Some(sped) = es.iter_mut().find(|e| e.sig == *b"SPED" && e.kind.is_bytes() && matches!(e.data.len(), 40 | 44)) else { return };
        let f = |i: usize| f32_at(&sped.data, i * 4);
        let rotate_run = if sped.data.len() == 44 { f(10) } else { f(9) };
        let mut out = Vec::with_capacity(28);
        for direction in 0..4 {
            let (walk, run) = (f(direction * 2), f(direction * 2 + 1));
            out.extend([0.0, walk, run, if direction == 2 { run } else { 0.0 }]);
        }
        for _ in 0..3 {
            out.extend([f(8), f(8), rotate_run, rotate_run]);
        }
        sped.data = out.iter().flat_map(|v: &f32| v.to_le_bytes()).collect();
    });
}

/// Skyrim `MODS`/`MO2S`..`MO5S`/`DMDS` are alternate-texture rows (node name, TXST, 3D index); FO4 reads the
/// same 4CCs as one material swap FormID, so the raw rows drop here. The `sync_armo_hand_slots_from_addons`
/// fixup rebuilds them from the source record as MSWPs (all but `DMDS`), whose BGSMs the NIF stage writes.
pub fn drop_alternate_textures(c: &mut Cand) {
    edit(c, |es| es.retain(|e| !matches!(&e.sig, b"MODS" | b"MO2S" | b"MO3S" | b"MO4S" | b"MO5S" | b"DMDS")));
}

/// FO4 has no base-object Never Fades; its per-reference equivalent is the REFR Is Full LOD flag (16), so a
/// reference to a Never Fades STAT carries it instead of fading out.
pub fn never_fades_base_to_full_lod_ref(world: &World, c: &mut Cand) {
    let Some(base) = c.rec.first(b"NAME").and_then(|d| d.get(..4)).map(|d| u32_at(d, 0)) else { return };
    if world.source.read(base).is_some_and(|b| b.sig == *b"STAT" && b.flags & 1 << 2 != 0) {
        c.rec.flags |= 1 << 16;
    }
}

/// Skyrim `ACBS` actor flags FO4 tests at the same bit with the same meaning (`TESActorBaseData` accessors; 0x100
/// marks the AudioTemplate NPCs in both games). Skyrim leaves its other set bits unnamed, but FO4 reads them as
/// Very Simple Actor (0x20000), Spawns Dead (0x4000000) and Do Not Use Load Doors (0x10000000).
pub const SKYRIM_ACTOR_FLAGS_SHARED_WITH_FO4: u32 = 0xA01D_49FF;

/// Skyrim enum and flag values FO4 does not define, or defines with another meaning, mapped to FO4's:
/// - STAT header flags: Never Fades (2, moved to its references by [`never_fades_base_to_full_lod_ref`]),
///   CK-internal 11 and 16 have no FO4 meaning, and FO4 reads 2 as Heading Marker and 11 as Used as
///   Platform; MISC Non-Playable (2) has no FO4 flag.
/// - MSTT `DATA`: Skyrim flags (On Local Map 1, Static 4) where FO4 keeps the On Local Map bool.
/// - LVLI `LVLF` Special Loot (8) and decal `DODT` flags above No Subtextures (8): no FO4 flag.
/// - NPC_ `AIDT` mood: Fallout4.esm never sets one (all 3015 NPCs are Neutral).
/// - PACK `Bool` data inputs: Skyrim stores any non-zero byte as true; FO4 reads 0/1.
/// - PACK `PSDT` month: FO4 numbers it one higher (0 any, 1-12) at form version 122+, so Skyrim's -1 never qualifies.
/// - PACK `PKDT` general flag 0x10: unnamed in Skyrim and set on 33 stay/sandbox/eat/sleep packages (none of its
///   follower packages), but FO4 reads it as Treat As Player Follower and warps those actors to the player across worlds.
/// - NPC_ `ACBS` actor flags outside [`SKYRIM_ACTOR_FLAGS_SHARED_WITH_FO4`].
pub fn lower_skyrim_enum_values(c: &mut Cand) {
    match &c.rec.sig {
        b"STAT" => c.rec.flags &= !(1 << 2 | 1 << 11 | 1 << 16),
        b"MISC" => c.rec.flags &= !(1 << 2),
        _ => {}
    }
    let sig = c.rec.sig;
    edit(c, |es| {
        let mut bool_input = false;
        for e in es.iter_mut() {
            match (&sig, &e.sig, e.data.len()) {
                (b"MSTT", b"DATA", 1) => e.data[0] &= 1,
                (b"LVLI", b"LVLF", 1) => e.data[0] &= 0x7,
                (b"TXST" | b"IPCT", b"DODT", 36) => e.data[29] &= 0xF,
                (b"NPC_", b"AIDT", 5..) => e.data[4] = 0,
                (b"PACK", b"CNAM", 1) if bool_input => e.data[0] = u8::from(e.data[0] != 0),
                (b"PACK", b"PSDT", 12) => e.data[0] = e.data[0].wrapping_add(1),
                (b"PACK", b"PKDT", 12) => e.data[0] &= !0x10,
                (b"NPC_", b"ACBS", 4..) => {
                    let flags = u32_at(&e.data, 0) & SKYRIM_ACTOR_FLAGS_SHARED_WITH_FO4;
                    e.data[..4].copy_from_slice(&flags.to_le_bytes());
                }
                _ => {}
            }
            if sig == *b"PACK" && e.sig == *b"ANAM" {
                bool_input = e.data.strip_suffix(&[0]).unwrap_or(&e.data) == b"Bool";
            }
        }
    });
}

/// Skyrim stores a PACK `Topic` data input as a bare `TPIC` FormID; FO4 reads only `PDTO` (type 0 = topic
/// reference) and leaves a `TPIC` unresolved, so the engine dereferences the raw FormID and crashes at load.
pub fn skyrim_pack_topic_to_pdto(world: &World, c: &mut Cand) {
    if c.rec.sig != *b"PACK" {
        return;
    }
    edit(c, |es| {
        for e in es.iter_mut().filter(|e| e.sig == *b"TPIC") {
            let topic = e.fk_key().map_or(Nv::Null, Nv::K);
            *e = fit(world, b"PACK", b"PACK", b"PDTO", &[("type", Nv::U(0)), ("data", topic)]);
        }
    });
}

/// FO4 has no `Shout` procedure and crashes on a package that reaches one (Alduin over Helgen). `Done` takes no inputs and
/// ends at once, so the rest of the package goes on.
pub fn skyrim_shout_procedure_to_done(c: &mut Cand) {
    edit(c, |es| {
        let mut shout = false;
        es.retain_mut(|e| {
            if e.is(b"PNAM") {
                shout = e.data == b"Shout\0";
                if shout {
                    e.data = b"Done\0".to_vec();
                }
            }
            !(shout && e.is(b"PKC2"))
        });
    });
}

/// Skyrim CSTY `CSLR` is the strafe multiplier alone; FO4 adds adjust-range, crouch, wait and range
/// multipliers, which the Creation Kit defaults to 0.5 (most Fallout4.esm combat styles keep them).
pub fn widen_skyrim_csty_long_range(c: &mut Cand) {
    if c.rec.sig != *b"CSTY" {
        return;
    }
    edit(c, |es| {
        if let Some(cslr) = es.iter_mut().find(|e| e.sig == *b"CSLR" && e.data.len() == 4) {
            let strafe = f32_at(&cslr.data, 0);
            *cslr = Entry::bytes(b"CSLR", &[strafe, 0.5, 0.5, 0.5, 0.5].iter().flat_map(|v: &f32| v.to_le_bytes()).collect::<Vec<_>>());
        }
    });
}

fn normalize_legacy_sopm(es: &mut Vec<Entry>) -> bool {
    const LEGACY_ORDER: [[u8; 4]; 5] = [*b"FNAM", *b"MNAM", *b"CNAM", *b"SNAM", *b"ANAM"];
    const ROWS_WITH_LFE: [u8; 16] = [100, 0, 0, 40, 100, 0, 100, 0, 0, 100, 0, 40, 0, 100, 0, 100];
    const ROWS_DRY: [u8; 16] = [100, 0, 0, 0, 100, 0, 100, 0, 0, 100, 0, 0, 0, 100, 0, 100];
    let start = usize::from(es.first().is_some_and(|e| e.sig == *b"EDID"));
    let legacy = &es[start..];
    if !legacy.iter().map(|e| e.sig).eq(LEGACY_ORDER) {
        return false;
    }
    let Some(data) = legacy[0].kind.is_bytes().then(|| legacy[0].data.clone()) else { return false };
    if data != [1, 0, 0, 0] || field_u32(&legacy[1]) != Some(1) {
        return false;
    }
    let (Some(channels), Some(rows)) = (legacy[2].kind.is_bytes().then_some(&legacy[2].data), legacy[3].kind.is_bytes().then_some(&legacy[3].data)) else { return false };
    if channels.as_slice() != [2, 0, 0, 0] || !(rows.as_slice() == ROWS_WITH_LFE || rows.as_slice() == ROWS_DRY) {
        return false;
    }
    let Some(attenuation) = fo4_attenuation(&legacy[4]) else { return false };
    let mut output = vec![100, 100, 0, rows[3], 50, 50, 50, 50];
    output.extend_from_slice(rows);
    let output_type = legacy[1].clone();
    let editor_id = (start == 1).then(|| es[0].clone());
    let mut out: Vec<Entry> = editor_id.into_iter().collect();
    out.extend([Entry::bytes(b"NAM1", &data), output_type, Entry::bytes(b"VNAM", &[0, 0]), Entry::bytes(b"ONAM", &output), Entry::bytes(b"ATTN", &attenuation)]);
    *es = out;
    true
}

#[cfg(test)]
mod sound_file_tests {
    use super::skyrim_sound_file;

    #[test]
    fn skyrim_sound_files_move_under_the_namespace() {
        assert_eq!(skyrim_sound_file("fx\\npc\\troll\\foot\\NPC_Troll_Foot_Front_01.wav").as_deref(), Some("data\\Sound\\B21Skyrim\\fx\\npc\\troll\\foot\\NPC_Troll_Foot_Front_01.wav"));
        assert_eq!(skyrim_sound_file("Data\\Sound\\FX\\DLC01\\x.wav"), None);
        assert_eq!(skyrim_sound_file("Sound\\fx\\x.wav"), None);
        assert_eq!(skyrim_sound_file("C:\\Projects\\Current\\Data\\Sound\\fx\\x.wav").as_deref(), Some("data\\Sound\\B21Skyrim\\fx\\x.wav"));
    }
}

#[cfg(test)]
mod npc_script_tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::{default::Decoder, world::RunConfig};
    use std::sync::Arc;

    /// A base-record NPC script is what a dialogue line casts its speaker to.
    #[test]
    fn npc_scripts_survive() {
        let vmad = npc_vmad("InnkeeperRentScript", &[("Host", 0x0801), ("Cot", 0x0802)]);
        let record = Rec { sig: *b"NPC_", form_id: 0x0800, flags: 0, version_control: 0, form_version: 44, version2: 0,
            subs: vec![Sub { sig: *b"EDID", data: b"Innkeeper\0".to_vec() }, Sub { sig: *b"VMAD", data: vmad }] };
        let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &record);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        normalize_skyrim_npc(&world, &mut cand);
        assert!(cand.rec.subs.iter().any(|sub| sub.sig == *b"VMAD"));
    }

    #[test]
    fn npcs_keep_their_sleep_outfit_and_gift_list() {
        let link = |sig: &[u8; 4], form: u32| Sub { sig: *sig, data: form.to_le_bytes().to_vec() };
        let record = Rec { sig: *b"NPC_", form_id: 0x0800, flags: 0, version_control: 0, form_version: 44, version2: 0,
            subs: vec![link(b"GNAM", 0x0801), link(b"DOFT", 0x0802), link(b"SOFT", 0x0803)] };
        let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &record);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        normalize_skyrim_npc(&world, &mut cand);
        for (sig, form) in [(b"GNAM", 0x0801), (b"DOFT", 0x0802), (b"SOFT", 0x0803)] {
            let at = cand.rec.position(sig).unwrap() as u32;
            assert!(cand.rec.sites.iter().any(|site| site.sub == at && site.kind == SiteKind::FormRef(world.source_key(form).unwrap())), "{}", String::from_utf8_lossy(sig));
        }
    }

    fn npc_vmad(script: &str, objects: &[(&str, u32)]) -> Vec<u8> {
        let text = |s: &str| [&(s.len() as u16).to_le_bytes()[..], s.as_bytes()].concat();
        let mut out = [5u16, 2, 1].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        out.extend(text(script));
        out.push(0); // script status
        out.extend((objects.len() as u16).to_le_bytes());
        for (name, form) in objects {
            out.extend(text(name));
            out.extend([1, 1]); // property type object, status edited
            out.extend([0, 0, 0xff, 0xff]); // unused, no alias
            out.extend(form.to_le_bytes());
        }
        out
    }
}

#[cfg(test)]
mod shield_tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::{default::Decoder, world::RunConfig};
    use std::sync::Arc;

    #[test]
    fn closed_helmets_hide_the_face_and_open_ones_do_not() {
        let mask = |slots: &[u8]| slots.iter().fold(0u64, |mask, slot| mask | 1 << (slot - 30));
        assert_eq!(skyrim_mask_to_fo4(mask(&[30, 31, 42, 43])), mask(&[30, 31, 32, 46, 52]), "Dwarven helmet");
        assert_eq!(skyrim_mask_to_fo4(mask(&[31, 42])), mask(&[31, 46, 52]), "iron helmet");
    }

    #[test]
    fn shields_get_both_first_person_models_without_changing_other_armor() {
        for (slot, expected) in [(39, "Armor\\Iron\\Shield_1stPerson.nif"), (33, "FirstPerson\\Armor\\Iron\\Hands.nif")] {
            let record = Rec { sig: *b"ARMA", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0,
                subs: vec![Sub { sig: *b"BOD2", data: (1u32 << (slot - 30)).to_le_bytes().to_vec() },
                    Sub { sig: *b"MOD2", data: b"Armor\\Iron\\Shield.nif\0".to_vec() },
                    Sub { sig: *b"MOD4", data: b"Armor\\Iron\\Hands.nif\0".to_vec() }] };
            let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
            let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
                Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
            let decoded = Decoder::new(&world).decode(&world, &record);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            normalize_skyrim_armor(&world, &CreatureAddons::default(), &mut cand);
            let first = cand.rec.subs.iter().find(|sub| sub.sig == *b"MOD4").unwrap();
            assert_eq!(conv_translate::default::zstring(&first.data), expected);
            if slot == 39 {
                assert_eq!(cand.rec.subs.iter().find(|sub| sub.sig == *b"MOD5").unwrap().data, first.data);
                assert_eq!(cand.rec.subs.iter().find(|sub| sub.sig == *b"BOD2").unwrap().data, (1u32 << 29).to_le_bytes());
            }
        }
    }

    #[test]
    fn carried_items_get_a_preview_transform() {
        let world = |record: &Rec| World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap()), false, Default::default(), vec![], vec![]).unwrap();
        let bounds: Vec<u8> = [-9i16, -11, -1, 9, 11, 2].iter().flat_map(|v| v.to_le_bytes()).collect();
        for (sig, model, local) in [(b"BOOK", b"MODL", 0x23_C175u32), (b"MISC", b"MODL", 0x24_8C96), (b"ALCH", b"MODL", 0x24_8C96), (b"INGR", b"MODL", 0x24_8C96), (b"ARMO", b"MOD2", 0x24_8C96)] {
            let record = Rec { sig: *sig, form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0,
                subs: vec![Sub { sig: *b"EDID", data: b"x\0".to_vec() }, Sub { sig: *b"OBND", data: bounds.clone() }, Sub { sig: *model, data: b"m.nif\0".to_vec() }] };
            let world = world(&record);
            let decoded = Decoder::new(&world).decode(&world, &record);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            super::super::post_translate(&world, &CreatureAddons::default(), &mut cand);
            conv_translate::order::Kernel::new(world.target_defs.clone(), Some(world.source_defs.clone()), &world.names)
                .normalize(Some(sig), &mut cand.rec, &mut cand.kinds);
            let order: Vec<_> = cand.rec.subs.iter().map(|sub| sub.sig).filter(|sig| matches!(sig, b"OBND" | b"PTRN" | b"MODL" | b"MOD2")).collect();
            assert_eq!(order, [*b"OBND", *b"PTRN", *model], "{}", String::from_utf8_lossy(sig));
            let at = cand.rec.subs.iter().position(|sub| sub.sig == *b"PTRN").unwrap();
            assert_eq!(cand.rec.subs[at].data[..3], local.to_le_bytes()[..3], "{}", String::from_utf8_lossy(sig));
        }
    }

    #[test]
    fn armor_and_the_effects_that_add_to_it_share_one_scale() {
        let record = |sig: &[u8; 4], form_id, subs: Vec<(&[u8; 4], Vec<u8>)>| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 44, version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() };
        let effect = |form_id, actor_value: u32| {
            let mut data = vec![0; 152];
            data[68..72].copy_from_slice(&actor_value.to_le_bytes());
            record(b"MGEF", form_id, vec![(b"DATA", data)])
        };
        let magnitude = |points: f32| [points.to_le_bytes(), [0; 4], 60u32.to_le_bytes()].concat();
        let armor = |rating: u32| record(b"ARMO", 0x800, vec![(b"DNAM", rating.to_le_bytes().to_vec())]);
        let spell = record(b"SPEL", 0x801, vec![
            (b"EFID", 0x802u32.to_le_bytes().to_vec()), (b"EFIT", magnitude(40.0)),
            (b"EFID", 0x803u32.to_le_bytes().to_vec()), (b"EFIT", magnitude(40.0)),
        ]);
        let source = Plugin::from_records("Skyrim.esm", &[], &[spell.clone(), effect(0x802, 39), effect(0x803, 24)]).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let cand = |record: &Rec| {
            let decoded = Decoder::new(&world).decode(&world, record);
            Cand::new(decoded.trec.key, decoded.trec, decoded.kinds)
        };
        let ratings = [0, 500, 2100, 4900].map(|rating| {
            let mut cand = cand(&armor(rating));
            armor_rating(&mut cand);
            u16::from_le_bytes(cand.rec.first(b"FNAM").unwrap()[..2].try_into().unwrap())
        });
        assert_eq!(ratings, [0, 1, 1, 2]);

        let mut cand = cand(&spell);
        armor_rating_effects(&world, &mut cand);
        let points: Vec<_> = cand.rec.subs.iter().filter(|sub| sub.sig == *b"EFIT").map(|sub| f32_at(&sub.data, 0)).collect();
        assert_eq!(points, [2.0, 40.0]);
    }

    #[test]
    fn armor_addons_reach_fo4_as_indx_modl_rows() {
        let record = Rec { sig: *b"ARMO", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0,
            subs: vec![Sub { sig: *b"MODL", data: 0x801u32.to_le_bytes().to_vec() }, Sub { sig: *b"MODL", data: 0x802u32.to_le_bytes().to_vec() }] };
        let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &record);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        normalize_skyrim_armor(&world, &CreatureAddons::default(), &mut cand);
        conv_translate::order::Kernel::new(world.target_defs.clone(), Some(world.source_defs.clone()), &world.names)
            .normalize(Some(b"ARMO"), &mut cand.rec, &mut cand.kinds);
        let rows: Vec<_> = cand.rec.subs.iter().filter(|sub| matches!(&sub.sig, b"INDX" | b"MODL")).map(|sub| (sub.sig, sub.data.len())).collect();
        assert_eq!(rows, [(*b"INDX", 2), (*b"MODL", 4), (*b"INDX", 2), (*b"MODL", 4)]);
    }

    #[test]
    fn armor_keeps_only_the_addons_a_nord_wore() {
        let rec = |sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], u32)]| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 44, version2: 0,
            subs: subs.iter().map(|(sig, id)| Sub { sig: **sig, data: id.to_le_bytes().to_vec() }).collect() };
        // ArmorImperialLightHelmet: the human addon lists Nord among its additional races; the Argonian and Khajiit ones do not.
        let human = rec(b"ARMA", 0x801, &[(b"RNAM", 0x19), (b"MODL", 0x013741), (b"MODL", SKYRIM_NORD_RACE_LOCAL_ID)]);
        let argonian = rec(b"ARMA", 0x802, &[(b"RNAM", 0x013740), (b"MODL", 0x08883A)]);
        let khajiit = rec(b"ARMA", 0x803, &[(b"RNAM", 0x013745)]);
        let helmet = rec(b"ARMO", 0x800, &[(b"MODL", 0x801), (b"MODL", 0x802), (b"MODL", 0x803)]);
        let beast_only = rec(b"ARMO", 0x804, &[(b"MODL", 0x802), (b"MODL", 0x803)]);
        let records = [human, argonian, khajiit, helmet.clone(), beast_only.clone()];
        let source = Plugin::from_records("Skyrim.esm", &[], &records).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let addons = |record: &Rec| {
            let decoded = Decoder::new(&world).decode(&world, record);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            keep_worn_armor_addons(&world, &CreatureAddons::default(), &mut cand);
            cand.rec.subs.iter().filter(|sub| sub.sig == *b"MODL").map(|sub| u32_at(&sub.data, 0)).collect::<Vec<_>>()
        };
        assert_eq!(addons(&helmet), [0x801]);
        assert_eq!(addons(&beast_only), [0x802, 0x803], "gear no Nord wore keeps its addons");
    }

    #[test]
    fn creature_addons_go_to_the_converted_races_that_wear_them() {
        let rec = |sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 44, version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() };
        let id = |id: u32| id.to_le_bytes().to_vec();
        let text = |text: &str| format!("{text}\0").into_bytes();
        let addon = |form_id, races: &[u32], model: &str| {
            let mut subs = vec![(b"RNAM", id(races[0])), (b"MOD2", text(model))];
            subs.extend(races[1..].iter().map(|race| (b"MODL", id(*race))));
            rec(b"ARMA", form_id, subs)
        };
        let armor = |form_id, race: u32, addons: &[u32]| {
            let mut subs = vec![(b"RNAM", id(race))];
            subs.extend(addons.iter().map(|addon| (b"MODL", id(*addon))));
            rec(b"ARMO", form_id, subs)
        };
        let (falmer, frozen_falmer, horse, dog, nord) = (0x901, 0x902, 0x903, 0x904, SKYRIM_NORD_RACE_LOCAL_ID);
        let records = [
            rec(b"RACE", nord, vec![(b"EDID", text("NordRace"))]),
            addon(0x801, &[nord], "Armor\\Falmer\\HelmetNord.nif"),
            addon(0x802, &[falmer, frozen_falmer], "Armor\\Falmer\\Helmet.nif"),
            addon(0x803, &[horse], "Actors\\Horse\\Saddle.nif"),
            addon(0x804, &[dog], "Actors\\Dog\\Dog.nif"),
            addon(0x805, &[nord], "Clothes\\Hood.nif"),
            addon(0x806, &[falmer], "clothes\\hood.nif"),
            armor(0x811, nord, &[0x801, 0x802]),
            armor(0x812, horse, &[0x804, 0x803]),
        ];
        let source = Plugin::from_records("Skyrim.esm", &[], &records).unwrap();
        let mut world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let out = world.names.get("Out.esm").unwrap();
        let reserved = |local, kind| creatures::Reservation { source: world.source_key(local).unwrap(), target: FormKey { plugin: out, local: local + 0x1000 }, kind, owners: vec![] };
        let mut reservations: Vec<_> = [falmer, frozen_falmer, horse, dog].map(|race| reserved(race, ReservedKind::Race)).into();
        reservations.push(reserved(0x804, ReservedKind::ArmorAddon));
        creatures::install(&mut world, creatures::CreatureRun::new(vec![], reservations).unwrap());

        let addons = CreatureAddons::of(&world);
        let cand = |local: u32| {
            let decoded = Decoder::new(&world).decode(&world, &world.source.read(local).unwrap());
            Cand::new(decoded.trec.key, decoded.trec, decoded.kinds)
        };
        let races = |local| {
            let mut cand = cand(local);
            normalize_skyrim_armor(&world, &addons, &mut cand);
            cand.rec.subs.iter().filter(|sub| matches!(&sub.sig, b"RNAM" | b"MODL")).map(|sub| (sub.sig, u32_at(&sub.data, 0) & 0xFF_FFFF)).collect::<Vec<_>>()
        };
        assert_eq!(races(0x802), [(*b"RNAM", falmer + 0x1000), (*b"MODL", frozen_falmer + 0x1000)]);
        assert_eq!(races(0x803), [(*b"RNAM", horse + 0x1000)]);
        assert_eq!(races(0x801), [(*b"RNAM", HUMAN_RACE_LOCAL_ID)]);
        assert_eq!(races(0x806), [(*b"RNAM", HUMAN_RACE_LOCAL_ID)], "people wear this mesh");

        let kept = |local| {
            let mut cand = cand(local);
            keep_worn_armor_addons(&world, &addons, &mut cand);
            cand.rec.subs.iter().filter(|sub| sub.sig == *b"MODL").map(|sub| u32_at(&sub.data, 0)).collect::<Vec<_>>()
        };
        assert_eq!(kept(0x811), [0x801, 0x802], "one helmet for people and Falmer");
        assert_eq!(kept(0x812), [0x803], "the saddle without the dog's body");
    }

    #[test]
    fn skyrim_movement_speeds_take_the_fo4_28_float_layout() {
        let sped: Vec<u8> = [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 0.5, 1.5, 2.5].iter().flat_map(|v| v.to_le_bytes()).collect();
        let record = Rec { sig: *b"MOVT", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0, subs: vec![Sub { sig: *b"SPED", data: sped }] };
        let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &record);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        widen_skyrim_movt_sped(&mut cand);
        let data = &cand.rec.subs.iter().find(|sub| sub.sig == *b"SPED").unwrap().data;
        let floats: Vec<f32> = data.chunks(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        assert_eq!(floats, [
            0.0, 1.0, 2.0, 0.0, 0.0, 3.0, 4.0, 0.0, 0.0, 5.0, 6.0, 6.0, 0.0, 7.0, 8.0, 0.0,
            0.5, 0.5, 2.5, 2.5, 0.5, 0.5, 2.5, 2.5, 0.5, 0.5, 2.5, 2.5,
        ]);
    }

    #[test]
    fn skyrim_enum_values_take_fo4_values() {
        let cand = |sig: &[u8; 4], flags: u32, subs: Vec<Sub>| {
            let record = Rec { sig: *sig, form_id: 0x800, flags, version_control: 0, form_version: 44, version2: 0, subs };
            let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
            let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
                Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
            let decoded = Decoder::new(&world).decode(&world, &record);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            lower_skyrim_enum_values(&mut cand);
            cand
        };
        let first = |c: &Cand, sig: &[u8; 4]| c.rec.subs.iter().find(|s| s.sig == *sig).unwrap().data.clone();
        assert_eq!(cand(b"STAT", 0x0001_8804, vec![]).rec.flags, 0x8000);
        assert_eq!(first(&cand(b"MSTT", 0, vec![Sub { sig: *b"DATA", data: vec![5] }]), b"DATA"), [1]);
        assert_eq!(first(&cand(b"LVLI", 0, vec![Sub { sig: *b"LVLF", data: vec![9] }]), b"LVLF"), [1]);
        let mut aidt = vec![1, 4, 50, 0, 7, 1, 0, 0];
        aidt.extend([0; 12]);
        assert_eq!(first(&cand(b"NPC_", 0, vec![Sub { sig: *b"AIDT", data: aidt }]), b"AIDT")[4], 0);
        // Orgnar (013479): Skyrim's unnamed 0x20000 is FO4 Very Simple Actor.
        let orgnar = vec![0x30, 0, 0x02, 0, 0, 0, 0, 0, 0x04, 0, 0, 0, 0x64, 0, 0x64, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(first(&cand(b"NPC_", 0, vec![Sub { sig: *b"ACBS", data: orgnar }]), b"ACBS")[..4], [0x30, 0, 0, 0]);
        let mut psdt = vec![0xFF, 0xFF, 0, 8, 0xFF];
        psdt.extend([0; 7]);
        // Skyrim.esm 0CA348 DefaultStayAtCurrentLocationSceneIgnoreCombat, the Valthume ghosts' package.
        let pkdt = vec![0x10, 0x10, 0x10, 0x08, 0x12, 0, 2, 0, 0, 0xFC, 0, 0];
        let pack = cand(b"PACK", 0, vec![
            Sub { sig: *b"PKDT", data: pkdt }, Sub { sig: *b"PSDT", data: psdt }, Sub { sig: *b"PKCU", data: vec![0; 12] },
            Sub { sig: *b"ANAM", data: b"Bool\0".to_vec() }, Sub { sig: *b"CNAM", data: vec![0x62] },
        ]);
        assert_eq!(first(&pack, b"CNAM"), [1]);
        assert_eq!(first(&pack, b"PSDT")[0], 0, "any month is 0 in FO4");
        assert_eq!(first(&pack, b"PKDT"), [0x00, 0x10, 0x10, 0x08, 0x12, 0, 2, 0, 0, 0xFC, 0, 0], "no Treat As Player Follower");
    }

    #[test]
    fn skyrim_pack_topic_input_becomes_fo4_pdto() {
        let rec = |sig: &[u8; 4], form_id: u32, subs: Vec<Sub>| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let pack = rec(b"PACK", 0x800, vec![
            Sub { sig: *b"PKDT", data: vec![0; 12] }, Sub { sig: *b"PSDT", data: vec![0; 12] }, Sub { sig: *b"PKCU", data: vec![0; 12] },
            Sub { sig: *b"ANAM", data: b"Topic\0".to_vec() }, Sub { sig: *b"TPIC", data: 0x801u32.to_le_bytes().to_vec() },
        ]);
        let source = Plugin::from_records("Skyrim.esm", &[], &[pack.clone(), rec(b"DIAL", 0x801, vec![])]).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &pack);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        skyrim_pack_topic_to_pdto(&world, &mut cand);
        assert!(cand.rec.subs.iter().all(|s| s.sig != *b"TPIC"));
        let at = cand.rec.subs.iter().position(|s| s.sig == *b"PDTO").unwrap();
        assert_eq!(cand.rec.subs[at].data[..4], [0, 0, 0, 0], "type 0 = topic reference");
        assert!(cand.rec.sites.iter().any(|s| s.sub == at as u32 && s.off == 4), "the topic stays a remapped FormID");
    }

    #[test]
    fn a_shout_step_ends_at_once() {
        // The tree of ShoutFromPerch (08F6D7), Skyrim.esm.
        let step = |name: &[u8], inputs: &[u8]| {
            let mut subs = vec![Sub { sig: *b"ANAM", data: b"Procedure\0".to_vec() }, Sub { sig: *b"PNAM", data: name.to_vec() }, Sub { sig: *b"FNAM", data: vec![0; 4] }];
            subs.extend(inputs.iter().map(|&i| Sub { sig: *b"PKC2", data: vec![i] }));
            subs
        };
        let record = Rec { sig: *b"PACK", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0, subs: [step(b"Shout\0", &[1, 2, 3, 4, 5]), step(b"Sit\0", &[0])].concat() };
        let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &record);
        let mut pack = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        skyrim_shout_procedure_to_done(&mut pack);
        let expected = [step(b"Done\0", &[]), step(b"Sit\0", &[0])].concat();
        assert_eq!(pack.rec.subs.iter().map(|s| (s.sig, s.data.clone())).collect::<Vec<_>>(), expected.iter().map(|s| (s.sig, s.data.clone())).collect::<Vec<_>>());
    }

    #[test]
    fn references_to_never_fades_statics_become_full_lod() {
        let rec = |sig: &[u8; 4], form_id: u32, flags: u32, subs: Vec<Sub>| Rec { sig: *sig, form_id, flags, version_control: 0, form_version: 44, version2: 0, subs };
        let refr = |id: u32, base: u32| rec(b"REFR", id, 0, vec![Sub { sig: *b"NAME", data: base.to_le_bytes().to_vec() }]);
        let records = [rec(b"STAT", 0x800, 1 << 2, vec![]), rec(b"STAT", 0x801, 0, vec![]), refr(0x900, 0x800), refr(0x901, 0x801)];
        let source = Plugin::from_records("Skyrim.esm", &[], &records).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let flags = |record: &Rec| {
            let decoded = Decoder::new(&world).decode(&world, record);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            never_fades_base_to_full_lod_ref(&world, &mut cand);
            cand.rec.flags
        };
        assert_eq!(flags(&records[2]), 1 << 16);
        assert_eq!(flags(&records[3]), 0);
    }

    #[test]
    fn skyrim_books_take_fo4_data_and_dnam_and_spell_tomes_add_their_spell() {
        let hex = |s: &str| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect::<Vec<u8>>();
        let book = |form_id: u32, data: &str| Rec { sig: *b"BOOK", form_id, flags: 0, version_control: 0, form_version: 44, version2: 0, subs: vec![Sub { sig: *b"DATA", data: hex(data) }] };
        // Skyrim.esm DATA: SpellTomeFlames (teaches spell Flames 012FCD), SkillOneHanded1 (teaches skill 6),
        // DB07Journal (Teaches 0xFFFFFFFF, which FO4 read as a NaN weight) with Can't Be Taken set.
        let records = [book(0x09CD51, "04000000CD2F0100320000000000803F"), book(0x800, "0100000006000000320000000000803F"), book(0x801, "02000000FFFFFFFF640000000000803F")];
        let source = Plugin::from_records("Skyrim.esm", &[], &records).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Skyrim.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let lowered = |record: &Rec| {
            let decoded = Decoder::new(&world).decode(&world, record);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            lower_skyrim_book(&world, &mut cand);
            let data = cand.rec.subs.iter().find(|sub| sub.sig == *b"DATA").unwrap().data.clone();
            let dnam = cand.rec.subs.iter().position(|sub| sub.sig == *b"DNAM").unwrap();
            let teaches = cand.rec.sites.iter().find(|site| site.sub == dnam as u32 && site.off == 1).map(|site| site.kind.clone());
            (data, cand.rec.subs[dnam].data.clone(), teaches)
        };
        let value_weight = |value: u32, weight: f32| [value.to_le_bytes(), weight.to_le_bytes()].concat();

        let (data, dnam, teaches) = lowered(&records[0]);
        assert_eq!(data, value_weight(50, 1.0));
        assert_eq!(dnam[0], skills::FO4_BOOK_ADD_SPELL);
        assert_eq!(teaches, world.source_key(0x012FCD).map(SiteKind::FormRef), "the Flames SPEL, remapped by the mapper");

        let (data, dnam, teaches) = lowered(&records[1]);
        assert_eq!(data, value_weight(50, 1.0));
        assert_eq!(dnam[0], skills::FO4_BOOK_ADVANCE_ACTOR_VALUE);
        assert_eq!(teaches, Some(SiteKind::FormRef(fo4(&world, 0x376))), "FO4's OneHanded actor value");

        let (data, dnam, teaches) = lowered(&records[2]);
        assert_eq!(data, value_weight(100, 1.0));
        assert_eq!(dnam, [skills::FO4_BOOK_CANT_BE_TAKEN, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(teaches, None);
    }

    #[test]
    fn skyrim_combat_style_long_range_gets_fo4_default_multipliers() {
        let record = Rec { sig: *b"CSTY", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0, subs: vec![Sub { sig: *b"CSLR", data: 0.2f32.to_le_bytes().to_vec() }] };
        let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &record);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        widen_skyrim_csty_long_range(&mut cand);
        let data = &cand.rec.subs.iter().find(|sub| sub.sig == *b"CSLR").unwrap().data;
        let floats: Vec<f32> = data.chunks(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
        assert_eq!(floats, [0.2, 0.5, 0.5, 0.5, 0.5]);
    }

    #[test]
    fn bows_and_crossbows_load_skyrims_base_arrows_and_bolts() {
        let rec = |sig: &[u8; 4], form_id: u32, subs: Vec<Sub>| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let ammo = |form_id: u32, editor_id: &str| rec(b"AMMO", form_id, vec![Sub { sig: *b"EDID", data: format!("{editor_id}\0").into_bytes() }]);
        let weapon = |form_id: u32, animation_type: u8| {
            let mut dnam = vec![0; 100];
            dnam[0] = animation_type;
            rec(b"WEAP", form_id, vec![Sub { sig: *b"DATA", data: vec![0; 10] }, Sub { sig: *b"DNAM", data: dnam }])
        };
        let records = [ammo(0x801, "SteelArrow"), ammo(0x802, "IronArrow"), ammo(0x803, "DLC1BoltSteel"), weapon(0x900, 7), weapon(0x901, 9), weapon(0x902, 1)];
        let source = Plugin::from_records("Skyrim.esm", &[], &records).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let loaded = RangedAmmo::of(&world);
        let ammo_ref = |record: &Rec| {
            let decoded = Decoder::new(&world).decode(&world, record);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            normalize_skyrim_weapon(&world, &loaded, &mut cand).unwrap();
            let dnam = cand.rec.subs.iter().position(|sub| sub.sig == *b"DNAM").unwrap() as u32;
            cand.rec.sites.iter().find(|site| site.sub == dnam && site.off == 0).map(|site| site.kind.clone())
        };
        let source_ref = |raw: u32| world.source_key(raw).map(conv_translate::site::SiteKind::FormRef);
        assert_eq!(ammo_ref(&records[3]), source_ref(0x802), "bow");
        assert_eq!(ammo_ref(&records[4]), source_ref(0x803), "crossbow");
        assert_eq!(ammo_ref(&records[5]), None, "sword");
    }

    #[test]
    fn a_ranged_critical_hit_adds_its_skyrim_damage() {
        let weapon = |form_id: u32, animation_type: u8, damage: u16, critical: u16| {
            let mut data = vec![0; 10];
            data[8..].copy_from_slice(&damage.to_le_bytes());
            let mut dnam = vec![0; 100];
            dnam[0] = animation_type;
            let mut crdt = vec![0; 24];
            crdt[..2].copy_from_slice(&critical.to_le_bytes());
            Rec { sig: *b"WEAP", form_id, flags: 0, version_control: 0, form_version: 44, version2: 0,
                subs: vec![Sub { sig: *b"DATA", data }, Sub { sig: *b"DNAM", data: dnam }, Sub { sig: *b"CRDT", data: crdt }] }
        };
        let records = [weapon(0x900, 7, 12, 6), weapon(0x901, 9, 20, 0), weapon(0x902, 8, 0, 0), weapon(0x903, 1, 8, 4)];
        let source = Plugin::from_records("Skyrim.esm", &[], &records).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let loaded = RangedAmmo::of(&world);
        let multiplier = |record: &Rec| {
            let decoded = Decoder::new(&world).decode(&world, record);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            normalize_skyrim_weapon(&world, &loaded, &mut cand).unwrap();
            f32_at(cand.rec.first(b"CRDT").unwrap(), 0)
        };
        assert_eq!(records.each_ref().map(multiplier), [1.5, 1.0, 2.0, 2.0], "bow, crossbow without a bonus, damageless staff, sword");
    }
}

#[cfg(test)]
mod imagespace_tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::{default::Decoder, world::RunConfig};
    use std::sync::Arc;

    /// Update.esm's ISSkyrimClearDAY (012F88): adaptation speed 45 and bloom 0.8/4.0 are Skyrim ISHDR units.
    #[test]
    fn skyrim_imagespace_keeps_sunlight_sky_scale_and_linear_brightness() {
        let hnam: Vec<u8> = [45.0f32, 7.0, 0.8, 4.0, 0.8, 1.0, 2.8, 0.05, 5.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let record = Rec { sig: *b"IMGS", form_id: 0x012F88, flags: 0, version_control: 0, form_version: 44, version2: 0,
            subs: vec![Sub { sig: *b"EDID", data: b"ISSkyrimClearDAY\0".to_vec() }, Sub { sig: *b"HNAM", data: hnam }] };
        let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &record);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        lower_skyrim_imagespace(&mut cand);
        let hnam = &cand.rec.subs.iter().find(|sub| sub.sig == *b"HNAM").unwrap().data;
        let hdr: Vec<f32> = hnam.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(hdr, [10.0, 0.02, 0.33, 0.1, 10.0, 0.5, 2.8, 0.05, 0.18]);
        {
            let floats = |values: &[f32]| values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
            let record = Rec { sig: *b"IMGS", form_id: 0x10A202, flags: 0, version_control: 0, form_version: 44, version2: 0,
                subs: vec![Sub { sig: *b"EDID", data: b"ISSkyrimClearDAY_TU\0".to_vec() },
                    Sub { sig: *b"HNAM", data: floats(&[45.0, 7.0, 0.75, 3.25, 0.615, 0.975, 3.0, 0.1, 5.0]) },
                    Sub { sig: *b"CNAM", data: floats(&[2.0, 1.18, 1.5]) }] };
            let source = Plugin::from_records("Skyrim.esm", &[], &[record.clone()]).unwrap();
            let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
                Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
            let decoded = Decoder::new(&world).decode(&world, &record);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            lower_skyrim_imagespace(&mut cand);
            let cnam = &cand.rec.subs.iter().find(|sub| sub.sig == *b"CNAM").unwrap().data;
            let cinematic: Vec<f32> = cnam.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
            assert_eq!(cinematic, [2.0, 1.18f32.powf(2.2), 1.0]);
        }
    }
}

#[cfg(test)]
mod horse_link_tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::{default::Decoder, world::RunConfig};
    use std::sync::Arc;

    /// MQ101's General Tullius (0198BA) rides MQ101TulliusHorse (0A9DE7) through XHOR.
    #[test]
    fn a_riders_horse_becomes_its_link_vehicle_ref() {
        let actor = |form_id: u32, subs: Vec<Sub>| Rec { sig: *b"ACHR", form_id, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let horse = actor(0x0A9DE7, vec![Sub { sig: *b"NAME", data: 0x0654E5u32.to_le_bytes().to_vec() }]);
        let rider = actor(0x0198BA, vec![Sub { sig: *b"NAME", data: 0x01327Eu32.to_le_bytes().to_vec() },
            Sub { sig: *b"XHOR", data: 0x0A9DE7u32.to_le_bytes().to_vec() }]);
        let source = Plugin::from_records("Skyrim.esm", &[], &[horse, rider.clone()]).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &rider);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        horse_to_vehicle_link(&world, &mut cand);
        assert!(cand.rec.subs.iter().all(|s| s.sig != *b"XHOR"));
        let link = cand.rec.subs.iter().position(|s| s.sig == *b"XLKR").expect("the vehicle link");
        let sites: Vec<(u32, FormKey)> = cand.rec.sites.iter().filter(|s| s.sub as usize == link)
            .filter_map(|s| match s.kind { SiteKind::FormRef(k) => Some((s.off, k)), _ => None }).collect();
        assert_eq!(sites, [(0, fo4(&world, LINK_VEHICLE)), (4, world.source_key(0x0A9DE7).unwrap())]);
    }

    /// MQ101's CartSound (SOUN 056B18) becomes its descriptor; its other object property stays.
    #[test]
    fn a_sound_property_names_the_sounds_descriptor() {
        let rec = |sig: &[u8; 4], form_id: u32, subs: Vec<Sub>| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let sound = rec(b"SOUN", 0x056B18, vec![Sub { sig: *b"SDSC", data: 0x056B17u32.to_le_bytes().to_vec() }]);
        let property = |name: &str, raw: u32| [&(name.len() as u16).to_le_bytes()[..], name.as_bytes(), &[1, 1, 0, 0, 0xFF, 0xFF], &raw.to_le_bytes()].concat();
        let vmad = [&[5, 0, 2, 0, 1, 0, 1, 0, b'S', 0, 2, 0][..], &property("CartSound", 0x056B18), &property("Cart", 0x0B9DF3)].concat();
        let quest = rec(b"ACTI", 0x03372B, vec![Sub { sig: *b"VMAD", data: vmad.clone() }]);
        let source = Plugin::from_records("Skyrim.esm", &[], &[sound, quest.clone()]).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &quest);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        sound_properties_to_descriptors(&world, &mut cand);
        let mut expected = vmad;
        let at = expected.windows(4).position(|w| w == 0x056B18u32.to_le_bytes()).unwrap();
        expected[at..at + 4].copy_from_slice(&0x056B17u32.to_le_bytes());
        assert_eq!(cand.rec.subs.iter().find(|s| s.sig == *b"VMAD").unwrap().data, expected);
    }
}
