//! FO4 human NPCs as Starfield humans: every FO4 `NPC_` on a [`HUMAN_RACES`] race, the outfits (`OTFT`) they wear, the
//! leveled item lists (`LVLI`) those outfits reach and every human-worn `ARMO` with its `ARMA`s, let past the
//! fo4:starfield fence and rebuilt from vanilla Starfield records, like [`super::creature`]. Leveled NPC_s (a `TPTA`
//! whose Stats and Factions are one actor) belong to [`super::actor`]; [`plain_humans`] is the split.
//!
//! - NPC_: class, voice, combat style and inventory from the hostile human
//!   `EncSpacer01Template` (children: `EncChild01Template`). The face is the nearest vanilla Starfield preset
//!   ([`pick_face`] over [`face_pool`]): its head parts, tint layers, morphs and colours, plus (adults) its baked FaceGen
//!   NIF, copied to our NPC's FaceGen path through a [`FACEGEN_ALIAS`] decision. Children get the preset's face data and
//!   no alias. Level and health are FO4's ([`super::creature`]), factions, AI data and packages come from
//!   [`super::behaviour`].
//! - Ghouls: Starfield has no ghoul race or head, so a ghoul is a HumanRace (child: ChildRace) NPC with an old-bracket
//!   preset of its sex and FO4 skin tone.
//! - Super mutants ([`MUTANT_RACES`]): the same NPC_ template with no face preset, wearing their FO4 skin
//!   (`Clothes_Miner_Jumpsuit` with the hide-head/hair slots, its head parts as extra ARMAs), FO4 outfit and the FO4
//!   `CNTO` items that convert, at [`MUTANT_HEIGHT`].
//! - OTFT and LVLI: rebuilt on `Outfit_Sarah` and `LL_Clothes_Slayton_BusinessSuit_Any`, keeping the FO4 entries that
//!   convert.
//! - ARMO: from `Clothes_Miner_Jumpsuit` (body) or `Clothes_Matteo_Hat` (anything else), with the FO4 FULL, human addons
//!   and biped slots ([`sf_slots`]); ground model, keywords, value and resistances stay the template's. Object
//!   templates drop: they attach vanilla clothing mods. Power armor (an addon on `PowerArmorRace`) becomes wearable
//!   spacesuit-layer armour through [`power_armor`]; PA frames and effects, and armor with no Starfield biped slot, are
//!   skipped with a reason.
//! - ARMA: from `AA_Clothes_Miner_Jumpsuit_UpperBody`, with the FO4 biped slots and model paths.

use conv_core::plugin::{Plugin, Rec, Sig};
use conv_rules_fo76::translate::fields::{put, take, Entry};
use conv_translate::driver::{Cand, Step};
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Decision, Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::creature::{template, Rebuilt};
use super::power_armor::{self, Piece};

/// FO4 races admitted as humans: (EditorID, child, ghoul). Feral ghouls (own skeleton) and synths
/// (robot heads, no face data) are not humans here; super mutants are [`MUTANT_RACES`].
pub const HUMAN_RACES: &[(&str, bool, bool)] = &[("HumanRace", false, false), ("GhoulRace", false, true), ("HumanChildRace", true, false), ("GhoulChildRace", true, true)];

/// FO4 races rebuilt as faceless Starfield humans so the vanilla human graph draws and fires their guns (a Starfield
/// creature graph has no weapon states): their FO4 skin with its head parts as addons hides the human head, and
/// `starfield_meshes` rebinds `actors/supermutant/` onto the Starfield human rig, scaled back up by [`MUTANT_HEIGHT`].
pub const MUTANT_RACES: &[&str] = &["SuperMutantRace"];
/// FO4 super mutant / human pelvis height (88.9 / 68.9 units in their skeleton.nif): the rebind
/// shrinks the mutant onto human bone lengths, the NPC_ height range scales it back.
pub const MUTANT_HEIGHT: f32 = 1.29;
/// Starfield `Hide Hair` (0) and `Hide Head` (2) slots, taken by a mutant skin over the human head.
const SF_HIDE_HEAD_AND_HAIR: u64 = 1 | 1 << 2;

/// Decision kind the asset planner turns into a `copy_materialized_facegen` alias (JSON message).
pub const FACEGEN_ALIAS: &str = "starfield_facegen_alias";

const STARFIELD_MASTER: &str = "Starfield.esm";
const FO4_POWER_ARMOR_RACE: &str = "PowerArmorRace";
pub const SF_HUMAN_RACE: u32 = 0x00_347D;
pub const SF_CHILD_RACE: u32 = 0x2A_ABCD;
pub const SF_NPC: u32 = 0x27_0255;
pub const SF_CHILD_NPC: u32 = 0x24_CC50;
pub const SF_OUTFIT: u32 = 0x06_6AEE;
pub const SF_ITEM_LIST: u32 = 0x00_1CAB;
pub const SF_BODY_ARMOR: u32 = 0x01_D1D7;
pub const SF_HAT_ARMOR: u32 = 0x03_0B4B;
pub const SF_ADDON: u32 = 0x01_D1D8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Face {
    pub local: u32,
    pub child: bool,
    pub female: bool,
    pub old: bool,
    /// `STON` skin tone, 0 light upwards.
    pub tone: u8,
}

/// The face subrecords copied from the face template (head parts `PNAM` go separately, after `DNAM`).
const FACE_SIGS: &[&Sig] =
    &[b"MNAM", b"TNAM", b"QNAM", b"VNAM", b"NNAM", b"INTV", b"MRSV", b"FMSI", b"FMRS", b"FMRI", b"FMRG", b"BMPN", b"BMPV", b"STON", b"HCOL", b"BCOL", b"ECOL", b"JCOL"];

/// Grey-haired faces read as the old bracket (FO4 `HCLF` EditorID, Starfield `HCOL` name).
fn grey_hair(name: &[u8]) -> bool {
    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
    ["gray", "grey", "silver", "white", "salt"].iter().any(|w| name.contains(w))
}

/// Registry of the `Starfield.esm` NPC_ locals with a baked FaceGen NIF (`u32` rows), installed from the
/// target asset catalog before the run.
pub const FACEGEN_NIFS_REGISTRY: &str = "starfield/facegen-nifs";

/// The Starfield face presets: HumanRace/ChildRace NPC_s with their own face (`STON` + head parts, no
/// `TPLT`); adults also need a baked FaceGen NIF (`baked`; without that registry, no name, which holds
/// for ~90% of the faces a full FO4 run picks).
pub fn face_pool(master: &Plugin, baked: Option<&[u32]>) -> Vec<Face> {
    let baked: Option<FxHashSet<u32>> = baked.map(|b| b.iter().copied().collect());
    let own = master.own_index();
    master
        .form_ids(b"NPC_")
        .iter()
        .filter_map(|raw| {
            let rec = master.read(*raw)?;
            let race = rec.first(b"RNAM").and_then(|d| u32_at(d, 0)).filter(|r| r >> 24 == own)? & 0xFF_FFFF;
            let child = match race {
                SF_HUMAN_RACE => false,
                SF_CHILD_RACE => true,
                _ => return None,
            };
            if rec.has(b"TPLT") || !rec.has(b"PNAM") {
                return None;
            }
            let has_nif = match &baked {
                Some(baked) => baked.contains(&(raw & 0xFF_FFFF)),
                None => !rec.has(b"FULL"),
            };
            if !child && !has_nif {
                return None;
            }
            let tone = *rec.first(b"STON")?.first()?;
            let female = rec.first(b"ACBS").and_then(|d| d.first()).is_some_and(|f| f & 1 == 1);
            Some(Face { local: raw & 0xFF_FFFF, child, female, old: rec.first(b"HCOL").is_some_and(grey_hair), tone })
        })
        .collect()
}

/// The nearest preset: same age group (child/adult), same sex when the pool has one, then skin tone
/// distance with a wrong age bracket costing 3 tones; `seed` spreads equally near faces.
pub fn pick_face(pool: &[Face], child: bool, female: bool, old: bool, tone: u8, seed: u32) -> Option<Face> {
    let group: Vec<&Face> = pool.iter().filter(|f| f.child == child).collect();
    let sexed: Vec<&Face> = group.iter().copied().filter(|f| f.female == female).collect();
    let candidates = if sexed.is_empty() { group } else { sexed };
    let cost = |f: &Face| u32::from(f.tone.abs_diff(tone)) + if f.old == old { 0 } else { 3 };
    let best = candidates.iter().map(|f| cost(f)).min()?;
    let nearest: Vec<&&Face> = candidates.iter().filter(|f| cost(f) == best).collect();
    Some(**nearest[seed as usize % nearest.len()])
}

/// FO4 `QNAM` texture lighting (RGBA f32) → Starfield `STON` 0..=7 by luminance.
pub fn fo4_skin_tone(qnam: &[u8]) -> u8 {
    let c = |i: usize| qnam.get(i * 4..i * 4 + 4).map_or(0.9, |b| f32::from_le_bytes(b.try_into().unwrap()));
    let luminance = 0.2126 * c(0) + 0.7152 * c(1) + 0.0722 * c(2);
    ((0.95 - luminance) / 0.06).round().clamp(0.0, 7.0) as u8
}

/// FO4 biped slot bits (bit n = slot 30 + n) → Starfield `BO64` bits (HumanRace `NAME` order).
pub fn sf_slots(fo4: u32) -> u64 {
    (0..32).filter(|n| fo4 >> n & 1 == 1).filter_map(|n| sf_slot(30 + n)).fold(0, |bits, slot| bits | 1 << slot)
}

/// One FO4 slot → one Starfield slot, so two FO4 items that share a slot still share one. Underwear
/// (`[U]`) is the body; the separate armor pieces (`[A]`) take the visual-only slots.
fn sf_slot(fo4_slot: u32) -> Option<u32> {
    Some(match fo4_slot {
        30 => 4,        // Hair Top → Hat
        31 => 0,        // Hair Long → Hide Hair
        32 => 2,        // FaceGen Head → Hide Head
        33 | 36..=40 => 3, // BODY, [U] torso/arms/legs → BODY
        34 | 35 => 6,   // hands → Gloves
        41 => 10,       // [A] Torso → Upper Body 1
        42 => 8,        // [A] L Arm → Sleeves
        43 => 11,       // [A] R Arm → Upper Body 2
        44 => 7,        // [A] L Leg → Lower Body
        45 => 12,       // [A] R Leg → Upper Body 3
        46 => 9,        // Headband → Head (Vis Only)
        47 => 16,       // Eyes
        48 => 17,       // Beard
        49 => 13,       // Mouth → Misc 1
        50 => 14,       // Neck → Misc 2
        51 => 15,       // Ring → Misc 3
        59 => 29,       // Shield
        _ => return None, // Scalp, Decapitation, unnamed, Pipboy, FX
    })
}

/// Vanilla clothing ARMOs that cover the body also take slot 5 (`Clothes_*` carry `BO64` 0x28).
const SF_BODY_ARMOR_EXTRA: u64 = 1 << 5;

#[derive(Clone)]
enum Role {
    Npc { face: u32, alias: bool, female: bool, child: bool },
    Mutant,
    /// A mutant race's skin ARMO and its head parts (HDPT keys, worn as extra addons).
    Skin(Vec<FormKey>),
    HeadPart,
    Outfit(Vec<FormKey>),
    List,
    /// `stats`: the FO4 DATA/FNAM/DAMA of a rated piece (none for 0-rated clothing).
    Armor { child: bool, stats: Vec<(Sig, Vec<u8>)> },
    Addon { child: bool },
    /// A FO4 PA piece ARMO; `addon` is the OMOD rebuilt as its ARMA, `stats` its FO4 DATA/FNAM/DAMA,
    /// `paint` the generated ARMA it wears instead when its default build swaps materials.
    PowerArmor { piece: Piece, addon: FormKey, stats: Vec<(Sig, Vec<u8>)>, paint: Option<Paint> },
    PowerArmorAddon { piece: Piece, model: String },
    Skip(&'static str, String),
}

/// A painted PA piece's generated ARMA ([`power_armor::seed_paints`]): `model` is the FO4 NIF that
/// converts with `swaps` baked in.
#[derive(Clone, Debug)]
struct Paint {
    key: FormKey,
    edid: String,
    /// [`power_armor::Paints`].
    name: String,
    model: String,
    swaps: Vec<(String, String)>,
}

fn converts(role: Option<&Role>) -> bool {
    matches!(role, Some(Role::Armor { .. } | Role::PowerArmor { .. } | Role::List))
}

struct Admitted(Role);

pub(super) fn edid_is(rec: &Rec, edid: &str) -> bool {
    rec.subs.iter().find(|s| s.sig == *b"EDID").is_some_and(|s| s.data.strip_suffix(&[0]).is_some_and(|e| e.eq_ignore_ascii_case(edid.as_bytes())))
}

fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?))
}

fn u32s<'a>(rec: &'a Rec, sig: &'a Sig) -> impl Iterator<Item = u32> + 'a {
    rec.subs.iter().filter(move |s| s.sig == *sig && s.data.len() >= 4).map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap()))
}

/// The FO4 [`HUMAN_RACES`] and [`MUTANT_RACES`] (adult, not ghoul) by source key: (child, ghoul).
fn human_races(world: &World) -> FxHashMap<FormKey, (bool, bool)> {
    let source = &world.source;
    source
        .form_ids(b"RACE")
        .iter()
        .filter_map(|raw| {
            let rec = source.read(*raw)?;
            let kind = match HUMAN_RACES.iter().find(|(edid, ..)| edid_is(&rec, edid)) {
                Some((_, child, ghoul)) => (*child, *ghoul),
                None => MUTANT_RACES.iter().any(|edid| edid_is(&rec, edid)).then_some((false, false))?,
            };
            Some((world.source_key(*raw)?, kind))
        })
        .collect()
}

/// The race kind of a human NPC_ this module rebuilds itself (not a leveled one, not the player).
fn plain_human(world: &World, races: &FxHashMap<FormKey, (bool, bool)>, raw: u32, rec: &Rec) -> Option<(bool, bool)> {
    let race = rec.first(b"RNAM").and_then(|d| u32_at(d, 0)).and_then(|r| world.source_key(r))?;
    let kind = *races.get(&race)?;
    (raw & 0xFF_FFFF != 0x07 && super::actor::leveled_stats(world, rec).is_none()).then_some(kind)
}

pub(super) fn plain_humans(world: &World) -> FxHashSet<FormKey> {
    let races = human_races(world);
    if races.is_empty() {
        return FxHashSet::default();
    }
    let source = &world.source;
    source.form_ids(b"NPC_").iter().filter_map(|raw| plain_human(world, &races, *raw, &source.read(*raw)?).and(world.source_key(*raw))).collect()
}

/// The human-worn ARMO keys that convert (no face pool needed: armor roles do not depend on it).
pub(super) fn converted_armor(world: &World) -> FxHashSet<FormKey> {
    roles(world, &[]).into_iter().filter_map(|(k, r)| matches!(r, Role::Armor { .. } | Role::PowerArmor { .. }).then_some(k)).collect()
}

/// Every admitted record's source key and role; empty when the source has no human race.
fn roles(world: &World, pool: &[Face]) -> FxHashMap<FormKey, Role> {
    let source = &world.source;
    let mut roles = FxHashMap::default();
    let races = human_races(world);
    if races.is_empty() {
        return roles;
    }
    let key = |raw: u32| world.source_key(raw);
    let read = |sig: &Sig| -> Vec<(u32, Rec)> { source.form_ids(sig).iter().filter_map(|raw| Some((*raw, source.read(*raw)?))).collect() };
    let power_armor = source.form_ids(b"RACE").iter().find(|raw| source.read(**raw).is_some_and(|r| edid_is(&r, FO4_POWER_ARMOR_RACE))).and_then(|raw| key(*raw));
    let is_child = |race: Option<FormKey>| race.and_then(|r| races.get(&r)).is_some_and(|k| k.0);

    // ARMA: (primary race, every race it fits).
    let mut addons: FxHashMap<FormKey, (Option<FormKey>, Vec<FormKey>)> = FxHashMap::default();
    for (raw, rec) in read(b"ARMA") {
        let primary = u32s(&rec, b"RNAM").next().and_then(key);
        let fits = primary.into_iter().chain(u32s(&rec, b"MODL").filter_map(key)).collect();
        addons.extend(key(raw).map(|k| (k, (primary, fits))));
    }
    // Skins are worn through RACE/NPC_ `WNAM`, never through an outfit.
    let skins: FxHashSet<FormKey> = [b"RACE", b"NPC_"].iter().flat_map(|sig| read(*sig)).filter_map(|(_, r)| u32s(&r, b"WNAM").next().and_then(key)).collect();
    // A mutant race's skin, with its male default head parts.
    let mut mutants = FxHashSet::default();
    let mut mutant_skins: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
    for (raw, rec) in read(b"RACE").into_iter().filter(|(_, r)| MUTANT_RACES.iter().any(|e| edid_is(r, e))) {
        mutants.extend(key(raw));
        let Some(skin) = u32s(&rec, b"WNAM").next().and_then(key) else { continue };
        let heads: Vec<FormKey> = super::creature::race_heads(&rec).into_iter().filter(|h| source.sig(*h) == Some(*b"HDPT")).filter_map(key).collect();
        roles.extend(heads.iter().map(|h| (*h, Role::HeadPart)));
        mutant_skins.entry(skin).or_default().extend(heads);
    }
    for (raw, rec) in read(b"ARMO") {
        if let Some((skin, heads)) = key(raw).and_then(|k| Some((k, mutant_skins.get(&k)?.clone()))) {
            roles.extend(u32s(&rec, b"MODL").filter_map(key).filter(|a| addons.contains_key(a)).map(|a| (a, Role::Addon { child: false })));
            roles.insert(skin, Role::Skin(heads));
            continue;
        }
        let Some(armor) = key(raw).filter(|k| !skins.contains(k)) else { continue };
        let own: Vec<FormKey> = u32s(&rec, b"MODL").filter_map(key).filter(|a| addons.contains_key(a)).collect();
        let fits = |a: &FormKey, race: &dyn Fn(&FormKey) -> bool| addons[a].1.iter().any(race);
        if power_armor.is_some() && own.iter().any(|a| fits(a, &|r| Some(*r) == power_armor)) {
            let Some((omod, addon, model)) = power_armor::piece_model(source, &rec).and_then(|(omod, model)| Some((omod, key(omod)?, model))) else {
                roles.insert(armor, Role::Skip("power_armor_frame", "FO4 power armor frame or effect: Starfield has no furniture-entered exoskeleton".into()));
                continue;
            };
            let piece = power_armor::piece(rec.first(b"BOD2").and_then(|d| u32_at(d, 0)).unwrap_or(0));
            let swaps = power_armor::piece_swaps(source, &rec);
            let paint = power_armor::paint_addon(world, addon, &swaps).map(|(key, name)| {
                let edid = source.read(omod).and_then(|r| r.first(b"EDID").map(|e| String::from_utf8_lossy(e.strip_suffix(&[0]).unwrap_or(e)).into_owned())).unwrap_or_default();
                Paint { key, edid: format!("{edid}_{name}"), name, model: model.clone(), swaps }
            });
            roles.insert(armor, Role::PowerArmor { piece, addon, stats: piece_stats(&rec), paint });
            // Converts even when every piece wearing it is painted: its NIF stays in the asset graph, so the
            // materials the swaps keep are collected.
            roles.entry(addon).or_insert(Role::PowerArmorAddon { piece, model });
            continue;
        }
        let human: Vec<FormKey> = own.into_iter().filter(|a| fits(a, &|r| races.contains_key(r))).collect();
        if human.is_empty() {
            continue;
        }
        let slots = rec.first(b"BOD2").and_then(|d| u32_at(d, 0)).unwrap_or(0);
        if sf_slots(slots) == 0 {
            roles.insert(armor, Role::Skip("armor_no_starfield_slot", format!("FO4 biped slots {slots:#010X}")));
            continue;
        }
        let rated = rec.first(b"FNAM").and_then(|f| f.get(..2)).is_some_and(|r| r != [0, 0]);
        let stats = if rated { piece_stats(&rec) } else { Vec::new() };
        roles.insert(armor, Role::Armor { child: is_child(u32s(&rec, b"RNAM").next().and_then(key)), stats });
        for a in human {
            roles.insert(a, Role::Addon { child: is_child(addons[&a].0) });
        }
    }

    let mut outfits = FxHashSet::default();
    for (raw, rec) in read(b"NPC_") {
        let (Some(npc), Some((child, ghoul))) = (key(raw), plain_human(world, &races, raw, &rec)) else { continue };
        if u32s(&rec, b"RNAM").next().and_then(key).is_some_and(|race| mutants.contains(&race)) {
            roles.insert(npc, Role::Mutant);
            outfits.extend(u32s(&rec, b"DOFT").next().and_then(key));
            continue;
        }
        let female = u32s(&rec, b"ACBS").next().is_some_and(|flags| flags & 1 == 1);
        let tone = fo4_skin_tone(rec.first(b"QNAM").unwrap_or_default());
        let old = ghoul || u32s(&rec, b"HCLF").next().and_then(|c| source.read(c)).and_then(|c| c.first(b"EDID").map(grey_hair)).unwrap_or(false);
        let Some(face) = pick_face(pool, child, female, old, tone, raw) else {
            roles.insert(npc, Role::Skip("npc_face_pool_empty", format!("{STARFIELD_MASTER} has no face preset")));
            continue;
        };
        roles.insert(npc, Role::Npc { face: face.local, alias: !face.child, female, child });
        outfits.extend(u32s(&rec, b"DOFT").next().and_then(key));
    }

    // Outfits and the item lists they reach, each keeping the entries that convert.
    let entries = |rec: &Rec| -> Vec<FormKey> {
        match &rec.sig {
            b"OTFT" => rec.first(b"INAM").unwrap_or_default().chunks_exact(4).filter_map(|c| key(u32::from_le_bytes(c.try_into().unwrap()))).collect(),
            _ => rec.subs.iter().filter(|s| s.sig == *b"LVLO").filter_map(|s| key(u32_at(&s.data, 4)?)).collect(),
        }
    };
    let containers: FxHashMap<FormKey, Vec<FormKey>> = read(b"OTFT").into_iter().chain(read(b"LVLI")).filter_map(|(raw, rec)| Some((key(raw)?, entries(&rec)))).collect();
    let mut reachable: FxHashSet<FormKey> = FxHashSet::default();
    let mut stack: Vec<FormKey> = outfits.iter().copied().collect();
    while let Some(k) = stack.pop() {
        if reachable.insert(k) {
            stack.extend(containers.get(&k).into_iter().flatten().filter(|e| containers.contains_key(e)));
        }
    }
    // Item lists holding PA pieces (frame furniture loot, vendors) and the item lists above them.
    let item_lists: FxHashSet<FormKey> = read(b"LVLI").into_iter().filter_map(|(raw, _)| key(raw)).collect();
    let holds = |list: &FormKey, item: &dyn Fn(&FormKey) -> bool| containers.get(list).is_some_and(|items| items.iter().any(item));
    let mut stack: Vec<FormKey> = item_lists.iter().filter(|k| holds(k, &|e| matches!(roles.get(e), Some(Role::PowerArmor { .. })))).copied().collect();
    let mut seen = FxHashSet::default();
    while let Some(k) = stack.pop() {
        if seen.insert(k) {
            reachable.insert(k);
            stack.extend(item_lists.iter().filter(|p| holds(p, &|e| *e == k)));
        }
    }
    loop {
        let lists: Vec<FormKey> = reachable.iter().filter(|k| !outfits.contains(*k) && !roles.contains_key(*k) && containers[*k].iter().any(|e| converts(roles.get(e)))).copied().collect();
        if lists.is_empty() {
            break;
        }
        roles.extend(lists.into_iter().map(|k| (k, Role::List)));
    }
    for outfit in outfits {
        let items = containers.get(&outfit).into_iter().flatten().filter(|e| converts(roles.get(e))).copied().collect();
        roles.insert(outfit, Role::Outfit(items));
    }
    roles
}

/// The `admit` and `post` steps; none when the source has no human race.
pub fn hooks(world: &World) -> Option<(Step, Step)> {
    let pool = world.masters.first().filter(|m| m.name.eq_ignore_ascii_case(STARFIELD_MASTER)).map(|m| face_pool(m, world.registries.try_get::<u32>(FACEGEN_NIFS_REGISTRY))).unwrap_or_default();
    let roles = roles(world, &pool);
    if roles.is_empty() {
        return None;
    }
    let meshes = roles.iter().filter(|(_, r)| matches!(r, Role::PowerArmorAddon { .. })).map(|(k, _)| *k).collect();
    let mods = super::armor_mods::Mods::new(world, &meshes);
    let admitted = mods.clone();
    let items = if roles.values().any(|r| matches!(r, Role::Mutant)) { super::objects::converted(world) } else { FxHashSet::default() };
    let admit: Step = Box::new(move |w: &World, c: &mut Cand| {
        if admitted.admits(c) {
            c.ignore_skip = true;
            return Outcome::KEEP;
        }
        let Some(role) = roles.get(&c.source) else { return Outcome::KEEP };
        // Before allocation: a record dropped after allocation leaves every reference to it pointing at an id the output
        // never gets.
        if let Role::Skip(kind, why) = role {
            return Outcome::drop(kind, why.clone());
        }
        c.ignore_skip = true;
        let converts = |k: &FormKey| converts(roles.get(k));
        // Before the mapper walk, on source keys, so the kept references resolve to converted records.
        let mut entries = take(c);
        match role {
            Role::Outfit(items) => {
                entries.retain(|e| !e.is(b"INAM"));
                if !items.is_empty() {
                    let mut inam = Entry::bytes(b"INAM", &items.iter().flat_map(|k| k.local.to_le_bytes()).collect::<Vec<u8>>());
                    inam.sites = items.iter().enumerate().map(|(i, k)| (4 * i as u32, SiteKind::FormRef(*k))).collect();
                    entries.push(inam);
                }
            }
            // `LVLO` is raw `struct:` bytes the walk never sees, so each kept entry gets its site here.
            Role::List => entries.retain_mut(|e| {
                if !e.is(b"LVLO") {
                    return true;
                }
                let Some(key) = u32_at(&e.data, 4).and_then(|raw| w.source_key(raw)).filter(converts) else { return false };
                e.sites = vec![(4, SiteKind::FormRef(key))];
                true
            }),
            // `CNTO` is raw `struct:` bytes too: the items that convert keep a site, the rest drop.
            Role::Mutant => entries.retain_mut(|e| {
                if !e.is(b"CNTO") {
                    return true;
                }
                let Some(key) = u32_at(&e.data, 0).and_then(|raw| w.source_key(raw)).filter(|k| items.contains(k)) else { return false };
                e.sites = vec![(0, SiteKind::FormRef(key))];
                true
            }),
            // Only the human addons convert: drop each other `MODL` with its `INDX`.
            Role::Armor { .. } | Role::Skin(_) => {
                let mut kept = Vec::with_capacity(entries.len());
                for e in entries.drain(..) {
                    let human = || u32_at(&e.data, 0).and_then(|raw| w.source_key(raw)).is_some_and(|k| matches!(roles.get(&k), Some(Role::Addon { .. })));
                    if e.is(b"MODL") && !human() {
                        if kept.last().is_some_and(|p: &Entry| p.is(b"INDX")) {
                            kept.pop();
                        }
                        continue;
                    }
                    kept.push(e);
                }
                entries = kept;
            }
            // The shared `AA_Power_*` stub goes; the piece wears its model OMOD (rebuilt as an ARMA).
            Role::PowerArmor { addon, .. } => {
                let at = entries.iter().position(|e| e.is(b"INDX") || e.is(b"MODL")).unwrap_or(entries.len());
                let indx = entries.iter().find(|e| e.is(b"INDX")).cloned();
                entries.retain(|e| !(e.is(b"INDX") || e.is(b"MODL")));
                let at = at.min(entries.len());
                entries.splice(at..at, indx.into_iter().chain([Entry::fk(b"MODL", *addon)]));
            }
            _ => {}
        }
        put(c, entries);
        c.notes.push(Box::new(Admitted(role.clone())));
        Outcome::KEEP
    });
    Some((admit, Box::new(move |world, c| if mods.admits(c) { mods.rebuild(world, c) } else { rebuild(world, c, &mods) })))
}

fn rebuild(world: &World, c: &mut Cand, mods: &super::armor_mods::Mods) -> Outcome {
    let Some(Admitted(role)) = c.note::<Admitted>() else { return Outcome::KEEP };
    let role = role.clone();
    match role {
        Role::Skip(..) => unreachable!("Skip drops at admit"),
        Role::HeadPart => return super::creature::head_part_addon(world, c, Entry::bytes(b"RNAM", &SF_HUMAN_RACE.to_le_bytes()), &[]),
        _ => {}
    }
    let health = super::creature::form_ref(c, b"RNAM").and_then(|race| super::creature::race_health(world, race));
    let mut fo4 = take(c);
    let fo4_slots = fo4.iter().find(|e| e.is(b"BOD2")).and_then(|e| e.data.get(..4)).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    let local = match &role {
        Role::Npc { child: true, .. } => SF_CHILD_NPC,
        Role::Npc { .. } | Role::Mutant => SF_NPC,
        Role::Skin(_) => SF_BODY_ARMOR,
        Role::Outfit(_) => SF_OUTFIT,
        Role::List => SF_ITEM_LIST,
        Role::Armor { .. } if sf_slots(fo4_slots) & 1 << 3 != 0 => SF_BODY_ARMOR,
        Role::Armor { .. } => SF_HAT_ARMOR,
        Role::Addon { .. } => SF_ADDON,
        Role::PowerArmor { piece, .. } => power_armor::armor_template(*piece),
        Role::PowerArmorAddon { .. } => power_armor::SF_PA_ADDON,
        Role::Skip(..) | Role::HeadPart => unreachable!(),
    };
    let Some(tpl) = template(world, local) else {
        return Outcome::drop("npc_template_missing", format!("{STARFIELD_MASTER} {local:06X} is not master 0"));
    };
    if let Role::List = role {
        let out = super::actor::list(&fo4, &tpl);
        return finish(world, c, &tpl, out);
    }
    let mut out: Vec<Entry> = fo4.iter().position(|e| e.is(b"EDID")).map(|i| fo4.remove(i)).into_iter().collect();
    out.extend(tpl.subs.iter().filter(|s| s.sig != *b"EDID").map(|s| Entry::bytes(&s.sig, &s.data)));
    if !matches!(role, Role::PowerArmorAddon { .. }) {
        carry(&mut fo4, &mut out, b"FULL");
    }
    let child_race = |out: &mut Vec<Entry>, child: bool| {
        if child {
            set(out, b"RNAM", SF_CHILD_RACE.to_le_bytes().to_vec());
        }
    };
    if matches!(role, Role::Npc { .. } | Role::Mutant) {
        super::creature::npc_stats(&mut out, &fo4, health);
    }
    match role {
        Role::Npc { face, alias, female, .. } => {
            if !npc(world, &mut out, &mut fo4, face, female) {
                return Outcome::drop("npc_face_template_missing", format!("{STARFIELD_MASTER} {face:06X}"));
            }
            if alias {
                let message = serde_json::json!({
                    "source_plugin": STARFIELD_MASTER, "source_local": face,
                    "target_plugin": world.names.name(c.rec.key.plugin), "target_local": c.rec.key.local,
                });
                c.decisions.push(Decision { kind: FACEGEN_ALIAS, message: message.to_string() });
            }
        }
        Role::Mutant => mutant(&mut out, &mut fo4),
        Role::Skin(heads) => {
            set(&mut out, b"BO64", (sf_slots(fo4_slots) | SF_BODY_ARMOR_EXTRA | SF_HIDE_HEAD_AND_HAIR).to_le_bytes().to_vec());
            out.retain(|e| ![b"OBTE", b"OBTF", b"OBTS", b"STOP"].iter().any(|s| e.is(s)));
            let addons = fo4.drain(..).filter(|e| e.is(b"MODL")).chain(heads.into_iter().map(|k| Entry::fk(b"MODL", k))).collect();
            super::creature::set_addons(&mut out, addons);
        }
        Role::Outfit(_) => {
            let at = out.iter().position(|e| e.is(b"INAM")).unwrap_or(out.len());
            out.retain(|e| !e.is(b"INAM"));
            out.splice(at.min(out.len())..at.min(out.len()), fo4.iter().filter(|e| e.is(b"INAM")).cloned());
        }
        Role::Armor { .. } | Role::PowerArmor { .. } => {
            match &role {
                Role::PowerArmor { piece, stats, .. } => {
                    set(&mut out, b"BO64", power_armor::sf_slots(*piece).to_le_bytes().to_vec());
                    carry_stats(&mut out, stats, &power_armor::FO4_PA_SET);
                }
                Role::Armor { child, stats } => {
                    carry_stats(&mut out, stats, &power_armor::FO4_ARMOR_SET);
                    let mut slots = sf_slots(fo4_slots);
                    if slots & 1 << 3 != 0 {
                        slots |= SF_BODY_ARMOR_EXTRA;
                    }
                    set(&mut out, b"BO64", slots.to_le_bytes().to_vec());
                    child_race(&mut out, *child);
                }
                _ => unreachable!(),
            }
            out.retain(|e| ![b"OBTE", b"OBTF", b"OBTS", b"STOP"].iter().any(|s| e.is(s)));
            let addons: Vec<Entry> = fo4.drain(..).filter(|e| e.is(b"INDX") || e.is(b"MODL")).collect();
            if let Some(first) = out.iter().position(|e| e.is(b"INDX")) {
                out.retain(|e| !(e.is(b"INDX") || e.is(b"MODL")));
                out.splice(first..first, addons);
            }
            if let Role::PowerArmor { piece, paint: Some(paint), .. } = &role {
                let Some(addon_tpl) = template(world, power_armor::SF_PA_ADDON) else {
                    return Outcome::drop("npc_template_missing", format!("{STARFIELD_MASTER} {:06X} is not master 0", power_armor::SF_PA_ADDON));
                };
                paint_addon(c, &addon_tpl, *piece, paint, &mut out);
            }
            let (slots, keywords) = mods.slots(world, c.source, matches!(role, Role::PowerArmor { .. }));
            out.retain(|e| !e.is(b"APPR"));
            let at = out.iter().position(|e| e.is(b"AFSG")).unwrap_or(out.len());
            out.splice(at..at, slots.into_iter().chain([Entry::bytes(b"STOP", &[])]));
            add_keywords(&mut out, &keywords);
            out.retain(|e| !e.is(b"INRD"));
            let at = out.iter().position(|e| e.is(b"INDX")).unwrap_or(out.len());
            out.splice(at..at, mods.naming(world, c.source));
        }
        Role::PowerArmorAddon { piece, model } => {
            pa_addon(&mut out, piece, &model);
            c.rec.sig = *b"ARMA";
        }
        Role::Addon { child } => {
            set(&mut out, b"BO64", sf_slots(fo4_slots).to_le_bytes().to_vec());
            child_race(&mut out, child);
            set_models(&mut out, |sig| fo4.iter().find(|e| e.is(sig)).map(|e| e.data.clone()));
        }
        Role::List | Role::Skip(..) | Role::HeadPart => unreachable!(),
    }
    finish(world, c, &tpl, out)
}

/// Adds converted keywords to the template's.
fn add_keywords(out: &mut Vec<Entry>, keywords: &[FormKey]) {
    let Some(kwda) = out.iter_mut().find(|e| e.is(b"KWDA")) else { return };
    let start = kwda.data.len();
    kwda.data.extend(keywords.iter().flat_map(|k| k.local.to_le_bytes()));
    kwda.sites.extend(keywords.iter().enumerate().map(|(i, k)| ((start + 4 * i) as u32, SiteKind::FormRef(*k))));
    let count = (kwda.data.len() / 4) as u32;
    set(out, b"KSIZ", count.to_le_bytes().to_vec());
}

/// A PA ARMA: one model for both sexes; the torso also carries the frame's first-person arms.
fn pa_addon(out: &mut Vec<Entry>, piece: Piece, model: &str) {
    set(out, b"BO64", power_armor::sf_slots(piece).to_le_bytes().to_vec());
    set_models(out, |sig| match sig {
        b"MOD2" | b"MOD3" => Some([model.as_bytes(), &[0]].concat()),
        b"MOD4" | b"MOD5" if piece == Piece::Torso => Some([power_armor::FIRST_PERSON_MODEL.as_bytes(), &[0]].concat()),
        _ => None,
    });
}

/// Each template MODn (+ its FLLD) takes `path_of`'s path, or goes when that has none.
fn set_models(out: &mut Vec<Entry>, path_of: impl Fn(&Sig) -> Option<Vec<u8>>) {
    let mut i = 0;
    while i < out.len() {
        let sig = out[i].sig;
        if matches!(&sig, b"MOD2" | b"MOD3" | b"MOD4" | b"MOD5") {
            if let Some(path) = path_of(&sig) {
                out[i] = Entry::bytes(&sig, &path);
            } else {
                let flld = out.get(i + 1).is_some_and(|e| e.is(b"FLLD")) as usize;
                out.drain(i..=i + flld);
                continue;
            }
        }
        i += 1;
    }
}

/// The painted piece wears its generated ARMA, written by [`super::creature::emit`] from the
/// [`Rebuilt`] report, on the baked model the [`power_armor::MATERIAL_BAKE`] decision asks for.
fn paint_addon(c: &mut Cand, tpl: &Rec, piece: Piece, paint: &Paint, armo: &mut [Entry]) {
    if let Some(modl) = armo.iter_mut().find(|e| e.is(b"MODL")) {
        *modl = Entry::fk(b"MODL", paint.key);
    }
    let baked = power_armor::baked_model(&paint.model, &paint.name);
    let mut out = vec![Entry::str(b"EDID", &paint.edid)];
    out.extend(tpl.subs.iter().filter(|s| s.sig != *b"EDID").map(|s| Entry::bytes(&s.sig, &s.data)));
    pa_addon(&mut out, piece, &baked);
    let head = TRec { sig: *b"ARMA", key: paint.key, flags: tpl.flags, version_control: 0, form_version: tpl.form_version, version2: tpl.version2, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
    let mut addon = Cand::new(paint.key, head, Vec::new());
    put(&mut addon, out);
    c.reports.push(Box::new(Rebuilt(addon.rec)));
    let message = serde_json::json!({ "model": baked, "base": paint.model, "swaps": paint.swaps });
    c.decisions.push(Decision { kind: power_armor::MATERIAL_BAKE, message: message.to_string() });
}

fn finish(world: &World, c: &mut Cand, tpl: &Rec, mut out: Vec<Entry>) -> Outcome {
    c.rec.flags = tpl.flags;
    c.rec.form_version = tpl.form_version;
    c.rec.version2 = tpl.version2;
    c.unresolved.clear();
    super::weapon::to_output(world, &mut out);
    put(c, out);
    c.reports.push(Box::new(Rebuilt(c.rec.clone())));
    Outcome::KEEP
}

/// Template NPC_ + the face template's face + the FO4 outfit; false when the face template is missing.
fn npc(world: &World, out: &mut Vec<Entry>, fo4: &mut Vec<Entry>, face: u32, female: bool) -> bool {
    let Some(face) = template(world, face) else { return false };
    let face_at = out.iter().position(|e| FACE_SIGS.iter().any(|s| e.is(s))).or_else(|| out.iter().position(|e| e.is(b"PRON"))).unwrap_or(out.len());
    out.retain(|e| !FACE_SIGS.iter().any(|s| e.is(s)) && !e.is(b"PNAM"));
    let face_at = face_at.min(out.len());
    out.splice(face_at..face_at, face.subs.iter().filter(|s| FACE_SIGS.contains(&&s.sig)).map(|s| Entry::bytes(&s.sig, &s.data)));
    let after_dnam = out.iter().position(|e| e.is(b"DNAM")).map_or(out.len(), |p| p + 1);
    out.splice(after_dnam..after_dnam, face.subs.iter().filter(|s| s.sig == *b"PNAM").map(|s| Entry::bytes(&s.sig, &s.data)));
    outfit_and_sex(out, fo4, female);
    true
}

/// Template NPC_ (its human face stays, hidden by the skin) + the FO4 skin, outfit, converted
/// inventory and the [`MUTANT_HEIGHT`] height range.
fn mutant(out: &mut Vec<Entry>, fo4: &mut Vec<Entry>) {
    if let Some(wnam) = fo4.iter().position(|e| e.is(b"WNAM")).map(|i| fo4.remove(i)) {
        out.retain(|e| !e.is(b"WNAM"));
        let at = out.iter().position(|e| e.is(b"RNAM")).map_or(out.len(), |p| p + 1);
        out.insert(at, wnam);
    }
    let items: Vec<Entry> = fo4.iter().filter(|e| e.is(b"CNTO")).cloned().collect();
    let at = out.iter().position(|e| e.is(b"COCT") || e.is(b"CNTO")).unwrap_or(out.len());
    out.retain(|e| !(e.is(b"COCT") || e.is(b"CNTO")));
    if !items.is_empty() {
        let count = Entry::bytes(b"COCT", &(items.len() as u32).to_le_bytes());
        out.splice(at..at, std::iter::once(count).chain(items));
    }
    for sig in [b"NAM6", b"NAM4"] {
        set(out, sig, MUTANT_HEIGHT.to_le_bytes().to_vec());
    }
    outfit_and_sex(out, fo4, false);
}

/// The FO4 outfit over the template's, and the sex flag.
fn outfit_and_sex(out: &mut Vec<Entry>, fo4: &mut Vec<Entry>, female: bool) {
    if let Some(doft) = fo4.iter().position(|e| e.is(b"DOFT")).map(|i| fo4.remove(i)) {
        out.retain(|e| !e.is(b"DOFT"));
        let at = out.iter().position(|e| e.is(b"SOFT")).unwrap_or(out.len());
        out.insert(at, doft);
    }
    if let Some(acbs) = out.iter_mut().find(|e| e.is(b"ACBS")).filter(|e| !e.data.is_empty()) {
        acbs.data[0] = acbs.data[0] & !1 | female as u8;
    }
}

/// Moves the FO4 `sig` over the template's (or in after EDID when the template has none).
fn carry(fo4: &mut Vec<Entry>, out: &mut Vec<Entry>, sig: &Sig) {
    let Some(i) = fo4.iter().position(|e| e.is(sig)) else { return };
    let e = fo4.remove(i);
    match out.iter().position(|t| t.is(sig)) {
        Some(at) => out[at] = e,
        None => out.insert(1.min(out.len()), e),
    }
}

/// The template's `DATA`, `FNAM` and `DAMA` with the FO4 piece's stats rescaled in
/// ([`power_armor::rescaled`] against the median FO4 `set`). Component `DATA` (inside `BFCB`..`BFCE`)
/// stays; no `stats` keeps the template's.
fn carry_stats(out: &mut [Entry], stats: &[(Sig, Vec<u8>)], set: &[f32; 3]) {
    if stats.is_empty() {
        return;
    }
    let mut in_component = false;
    for e in out.iter_mut() {
        in_component = (in_component || e.is(b"BFCB")) && !e.is(b"BFCE");
        if in_component {
            continue;
        }
        let sig = e.sig;
        if let Some(data) = power_armor::rescaled(&sig, &e.data, stats, set) {
            *e = Entry::bytes(&sig, &data);
        }
    }
}

fn piece_stats(rec: &Rec) -> Vec<(Sig, Vec<u8>)> {
    [b"DATA", b"FNAM", b"DAMA"].iter().filter_map(|sig| Some((**sig, rec.first(*sig)?.to_vec()))).collect()
}

fn set(out: &mut [Entry], sig: &Sig, data: Vec<u8>) {
    if let Some(e) = out.iter_mut().find(|e| e.is(sig)) {
        *e = Entry::bytes(sig, &data);
    }
}

/// `meshes/actors/character/facegendata/facegeom/<plugin>/<local:08x>.nif`, the path the engine reads.
pub fn facegen_path(plugin: &str, local: u32) -> String {
    format!("meshes/actors/character/facegendata/facegeom/{}/{local:08x}.nif", plugin.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(local: u32, child: bool, female: bool, old: bool, tone: u8) -> Face {
        Face { local, child, female, old, tone }
    }

    #[test]
    fn picks_by_age_group_sex_bracket_and_tone() {
        let pool = [face(1, false, false, false, 1), face(2, false, false, false, 6), face(3, false, false, true, 1), face(4, false, true, false, 2), face(5, true, true, false, 3), face(6, false, false, false, 1)];
        let pick = |child, female, old, tone, seed| pick_face(&pool, child, female, old, tone, seed).map(|f| f.local);
        assert_eq!(pick(false, false, false, 7, 0), Some(2));
        assert_eq!(pick(false, false, true, 6, 0), Some(2), "a 5-tone gap costs more than the wrong age bracket");
        assert_eq!(pick(false, false, true, 1, 0), Some(3));
        assert_eq!(pick(false, true, true, 2, 0), Some(4), "no old woman: nearest of her sex wins");
        assert_eq!(pick(true, false, false, 0, 0), Some(5), "a boy takes the only child face over any adult");
        assert_eq!([pick(false, false, false, 1, 0), pick(false, false, false, 1, 1)], [Some(1), Some(6)], "the seed spreads equally near faces");
        assert_eq!(pick_face(&[], false, false, false, 0, 0), None);
        let rgba = |v: [f32; 4]| v.iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!(fo4_skin_tone(&rgba([0.906, 0.827, 0.796, 1.0])), 2, "EncRaider01Template");
        assert_eq!(fo4_skin_tone(&rgba([0.545, 0.561, 0.627, 1.0])), 6, "PrestonGarvey");
        assert!(grey_hair(b"HairColor05Graying") && grey_hair(b"Salt and Pepper") && !grey_hair(b"HairColor13JetBlack"));
    }

    /// `Armor_Combat_Torso`-like stats rescale against the median FO4 armor set; 0-rated clothing
    /// (no stats) keeps the template's.
    #[test]
    fn regular_armor_rescales_against_the_fo4_armor_set() {
        let le = |v: u32| v.to_le_bytes().to_vec();
        let template = || vec![Entry::bytes(b"DATA", &[le(500), 2.0f32.to_le_bytes().to_vec(), le(0)].concat()), Entry::bytes(b"FNAM", &[0; 8]), Entry::bytes(b"DAMA", &[le(0x02_3190), le(0), le(0)].concat())];
        let stats = vec![(*b"DATA", [le(40), 6.0f32.to_le_bytes().to_vec(), le(100)].concat()), (*b"FNAM", [&20u16.to_le_bytes()[..], &[0; 6]].concat()), (*b"DAMA", Vec::new())];
        let mut out = template();
        carry_stats(&mut out, &stats, &power_armor::FO4_ARMOR_SET);
        let [value, rating] = [(40.0, 1), (20.0, 0)].map(|(fo4, stat)| (fo4 * power_armor::SF_SUIT[stat] / power_armor::FO4_ARMOR_SET[stat]).round() as u32);
        assert_eq!(u32::from_le_bytes(out[0].data[..4].try_into().unwrap()), value);
        assert_eq!(f32::from_le_bytes(out[0].data[4..8].try_into().unwrap()), 6.0 * power_armor::SF_SUIT[2] / power_armor::FO4_ARMOR_SET[2]);
        assert_eq!(u32::from(u16::from_le_bytes(out[1].data[..2].try_into().unwrap())), rating);
        assert_eq!(out[2].data[4..8], rating.to_le_bytes());
        let mut clothing = template();
        carry_stats(&mut clothing, &[], &power_armor::FO4_ARMOR_SET);
        assert_eq!(clothing.iter().map(|e| e.data.clone()).collect::<Vec<_>>(), template().iter().map(|e| e.data.clone()).collect::<Vec<_>>());
    }

    #[test]
    fn fo4_biped_slots_map_one_to_one_onto_starfield_slots() {
        let bits = |slots: &[u32]| slots.iter().fold(0u32, |b, s| b | 1 << (s - 30));
        assert_eq!(sf_slots(bits(&[33, 36, 37, 38, 39, 40])), 1 << 3, "underwear is the body");
        assert_eq!(sf_slots(bits(&[34, 35])), 1 << 6);
        assert_eq!(sf_slots(bits(&[41, 42, 43, 44, 45])), 1 << 10 | 1 << 8 | 1 << 11 | 1 << 7 | 1 << 12, "armor pieces keep apart");
        assert_eq!(sf_slots(bits(&[30, 46])), 1 << 4 | 1 << 9);
        assert_eq!(sf_slots(bits(&[31, 32, 47, 48, 49, 50, 51, 59])), 1 | 1 << 2 | 1 << 16 | 1 << 17 | 1 << 13 | 1 << 14 | 1 << 15 | 1 << 29);
        assert_eq!(sf_slots(bits(&[52, 53, 60, 61])), 0);
        let mut seen = FxHashMap::default();
        for slot in 30..62 {
            if let Some(sf) = sf_slot(slot) {
                let shared = matches!(sf, 3 | 6);
                assert!(seen.insert(sf, slot).is_none() || shared, "FO4 {slot} shares Starfield {sf}");
            }
        }
        assert_eq!(facegen_path("Mod.esm", 0x80A), "meshes/actors/character/facegendata/facegeom/mod.esm/0000080a.nif");
    }

    /// A Nuka-World-style PA torso (`DLC04_Armor_Power_T51_Torso_RaiderOverboss`) converts with rescaled stats, and its ARMA
    /// carries the frame's first-person arms (a limb's carries none). Its model OMOD sets a material swap, so it wears a
    /// generated ARMA on a baked copy of its model.
    #[test]
    fn power_armor_piece_rescales_and_the_torso_takes_first_person_arms() {
        use std::sync::Arc;

        use conv_core::plugin::{Plugin, Sub};
        use conv_translate::world::RunConfig;

        let rec = |sig: &Sig, form_id: u32, form_version: u16, subs: &[(&Sig, Vec<u8>)]| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect() };
        let z = |s: &str| [s.as_bytes(), &[0]].concat();
        let le = |v: u32| v.to_le_bytes().to_vec();
        let obts = |mods: &[u32]| {
            let mut d = [le(mods.len() as u32), vec![0; 10], vec![1, 0], vec![0; 2]].concat();
            for m in mods {
                d.extend([le(*m), vec![0; 3]].concat());
            }
            d
        };
        let (human, pa_race, stub) = (0x01_3746, 0x01_D31E, 0x14_0C41);
        let piece = |id: u32, slot: u32, omod: u32, data: Vec<u8>, fnam: u16, energy: u32| {
            let dama = [le(0x06_0A81), le(energy), le(0x06_0A85), le(300)].concat();
            rec(b"ARMO", id, 131, &[(b"EDID", z(&format!("Piece{id:X}"))), (b"OBTS", obts(&[0x900, omod])), (b"BOD2", le(1 << (slot - 30))), (b"RNAM", le(human)), (b"INDX", vec![0, 0]), (b"MODL", le(stub)), (b"DATA", data), (b"FNAM", [&fnam.to_le_bytes()[..], &[0; 6]].concat()), (b"DAMA", dama)])
        };
        let data = |value: u32, weight: f32, health: u32| [le(value), weight.to_le_bytes().to_vec(), le(health)].concat();
        let swap = |function_type: u8, mswp: u32| {
            use conv_codecs::Codec;
            use conv_codecs::obts::{OmodData, OmodTarget, Property};
            let p = Property { value_type: 4, unused1: [0; 3], function_type, unused2: [0; 3], property: 13, unused3: [0; 2], value1: mswp, value2: 0, step: 0 };
            let d = OmodData { unknown_bool1: 0, unknown_bool2: 0, target: OmodTarget::FormType(u32::from_le_bytes(*b"ARMO")), max_rank: 0, level_tier_scaled_offset: 0, attach_point: 0, attach_parent_slots: Vec::new(), items: Vec::new(), includes: Vec::new(), properties: vec![p] };
            d.encode()
        };
        let source = vec![
            rec(b"MSWP", 0x920, 131, &[(b"EDID", z("mat_PA_Overboss_Raw")), (b"BNAM", z("Actors\\DLC04\\Overboss_Body.BGSM")), (b"SNAM", z("Actors\\DLC04\\Overboss_Raw.BGSM"))]),
            rec(b"RACE", human, 131, &[(b"EDID", z("HumanRace"))]),
            rec(b"RACE", pa_race, 131, &[(b"EDID", z("PowerArmorRace"))]),
            rec(b"ARMA", stub, 131, &[(b"EDID", z("AA_Power_Torso")), (b"RNAM", le(pa_race)), (b"MOD2", z("Armor\\PowerArmor\\ArmorPABody.nif"))]),
            rec(b"OMOD", 0x900, 131, &[(b"EDID", z("PA_Raider_Torso_Lining_A")), (b"DATA", swap(1, 0x920))]),
            rec(b"OMOD", 0x901, 131, &[(b"EDID", z("DLC04_PA_Overboss_Torso")), (b"MODL", z("Actors\\DLC04\\OverbossPowerArmor\\Overboss_Body.nif")), (b"DATA", swap(0, 0x920))]),
            rec(b"OMOD", 0x902, 131, &[(b"EDID", z("DLC04_PA_Overboss_ArmLeft")), (b"MODL", z("Actors\\DLC04\\OverbossPowerArmor\\Overboss_LArm.nif"))]),
            piece(0x910, 41, 0x901, data(180, 22.0, 320), 320, 320),
            piece(0x911, 42, 0x902, data(130, 16.0, 80), 170, 170),
        ];
        let sf_dama = [le(0x02_3190), le(128), le(0), le(0x06_0A81), le(128), le(0)].concat();
        let templates = vec![
            rec(b"ARMO", power_armor::SF_PA_BODY_ARMOR, 581, &[(b"EDID", z("Spacesuit_Mark1_Body")), (b"BO64", 0u64.to_le_bytes().to_vec()), (b"INDX", vec![0, 0]), (b"MODL", le(power_armor::SF_PA_ADDON)), (b"DATA", data(35410, 7.5, 0)), (b"FNAM", [&128u16.to_le_bytes()[..], &[0; 6]].concat()), (b"DAMA", sf_dama)]),
            rec(b"ARMA", power_armor::SF_PA_ADDON, 581, &[(b"EDID", z("AA_Spacesuit_Mark1_Body_01")), (b"BO64", 0u64.to_le_bytes().to_vec()), (b"MOD2", z("m.nif")), (b"MOD3", z("f.nif")), (b"MOD4", z("m_1st.nif")), (b"FLLD", le(0)), (b"MOD5", z("f_1st.nif")), (b"FLLD", le(0))]),
        ];
        let source = Plugin::from_records("Fallout4.esm", &[], &source).unwrap();
        let starfield = Plugin::from_records("Starfield.esm", &[], &templates).unwrap();
        let config = RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Mod.esm".into(), target_localized: true };
        let mut w = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(starfield)]).unwrap();
        let mut state = conv_translate::driver::mapper::MapperState::new(conv_translate::driver::mapper_options(&w), Arc::new(Default::default()));
        assert_eq!(power_armor::seed_paints(&mut w, &mut state).unwrap(), 1, "only the torso swaps");
        let (admit, post) = hooks(&w).unwrap();
        let convert = |raw: u32| {
            let source = w.source.read(raw).unwrap();
            let mut c = crate::translate::records::tests::cand(&source.sig, source.subs.iter().map(|s| Entry::bytes(&s.sig, &s.data)).collect());
            c.source = w.source_key(raw).unwrap();
            let outcome = admit(&w, &mut c);
            assert!(c.apply(outcome));
            let outcome = post(&w, &mut c);
            assert!(c.apply(outcome), "{raw:X} dropped");
            c
        };
        let sub = |c: &Cand, sig: &Sig| c.rec.subs.iter().find(|s| s.sig == *sig).map(|s| s.data.clone());

        let torso = convert(0x910);
        let d = sub(&torso, b"DATA").unwrap();
        assert_eq!(u32::from_le_bytes(d[..4].try_into().unwrap()), (180.0 * power_armor::SF_SUIT[1] / power_armor::FO4_PA_SET[1]).round() as u32);
        assert_eq!(d[8..], [0; 4], "no condition");
        let rating = (320.0 * power_armor::SF_SUIT[0] / power_armor::FO4_PA_SET[0]).round() as u32;
        assert_eq!(u32::from(u16::from_le_bytes(sub(&torso, b"FNAM").unwrap()[..2].try_into().unwrap())), rating);
        assert_eq!(sub(&torso, b"DAMA").unwrap(), [le(0x02_3190), le(rating), le(0), le(0x06_0A81), le(rating), le(0)].concat());
        assert_eq!(sub(&torso, b"BO64").unwrap(), power_armor::sf_slots(Piece::Torso).to_le_bytes());
        let swaps = vec![("actors\\dlc04\\overboss_body.mat".to_string(), "actors\\dlc04\\overboss_raw.mat".to_string())];
        assert_eq!(power_armor::piece_swaps(&w.source, &w.source.read(0x910).unwrap()), swaps, "the lining's REM came before the model's SET");
        let (paint, _) = power_armor::paint_addon(&w, w.source_key(0x901).unwrap(), &swaps).unwrap();
        let key = conv_core::converter_ids::ConverterKey::new("ARMA.sf_paint", "fallout4.esm:000901|actors\\dlc04\\overboss_body.mat>actors\\dlc04\\overboss_raw.mat");
        assert_eq!(state.keyed(&key), Some(paint), "the paint's key: its OMOD and swaps");
        let modl = torso.rec.subs.iter().position(|s| s.sig == *b"MODL").unwrap();
        assert!(torso.rec.sites_in(modl).any(|site| site.kind == SiteKind::FormRef(paint)), "the torso wears its paint ARMA");
        let baked = "Actors\\DLC04\\OverbossPowerArmor\\Overboss_Body_Piece910.nif";
        let Rebuilt(addon) = torso.reports.iter().filter_map(|r| r.downcast_ref::<Rebuilt>()).find(|Rebuilt(r)| r.key == paint).expect("the paint ARMA is reported for emit");
        assert_eq!(&addon.sig, b"ARMA");
        let addon_sub = |sig: &Sig| addon.subs.iter().find(|s| s.sig == *sig).map(|s| s.data.clone());
        assert_eq!(addon_sub(b"MOD2").unwrap(), z(&baked));
        assert_eq!(addon_sub(b"MOD4").unwrap(), z(power_armor::FIRST_PERSON_MODEL));
        let bake = torso.decisions.iter().find(|d| d.kind == power_armor::MATERIAL_BAKE).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&bake.message).unwrap(), serde_json::json!({"model": baked, "base": "Actors\\DLC04\\OverbossPowerArmor\\Overboss_Body.nif", "swaps": swaps}));

        let addon = convert(0x901);
        assert_eq!(&addon.rec.sig, b"ARMA");
        assert_eq!(sub(&addon, b"MOD2").unwrap(), z("Actors\\DLC04\\OverbossPowerArmor\\Overboss_Body.nif"), "the first default OMOD with a model");
        assert_eq!(sub(&addon, b"MOD4").unwrap(), z(power_armor::FIRST_PERSON_MODEL));
        assert_eq!(sub(&addon, b"MOD5").unwrap(), z(power_armor::FIRST_PERSON_MODEL));
        assert_eq!(addon.rec.subs.iter().filter(|s| s.sig == *b"FLLD").count(), 2);

        assert!(convert(0x911).decisions.is_empty(), "an unswapped piece wears its model OMOD's ARMA");
        let arm = convert(0x902);
        assert!(sub(&arm, b"MOD4").is_none() && sub(&arm, b"MOD5").is_none(), "limbs have no first-person model");
        assert!(arm.rec.subs.iter().all(|s| s.sig != *b"FLLD"), "the 1st-person FLLDs go with their models");
    }
}
