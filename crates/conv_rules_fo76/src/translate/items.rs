//! Item, weapon, effect, perk and recipe rules over raw subrecords.

use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};

use super::conditions::{function, parameter_1};
use super::fields::{edit, eid_lower, from_fo76, key, plugin_is, Entry, FO4_MASTER, FO76_MASTER, V};

const ALCH_NO_AUTO_CALC: u32 = 0x1;
const REPAIR_KIT_FIELDS: &[&[u8; 4]] = &[b"EDID", b"OBND", b"PTRN", b"FULL", b"MODL", b"MODT", b"MODS", b"MODC", b"KSIZ", b"KWDA", b"DATA", b"YNAM", b"ZNAM"];
const SCRAP_TO_STASH_FIELDS: &[&[u8; 4]] = &[b"EDID", b"OBND", b"PTRN", b"FULL", b"KSIZ", b"KWDA", b"MODL", b"MODT", b"MODC", b"MODS", b"DESC", b"YNAM", b"ZNAM"];

fn eid(c: &Cand) -> Option<String> {
    let d = c.rec.first(b"EDID")?;
    Some(String::from_utf8_lossy(d.split(|&b| b == 0).next().unwrap_or(&[])).into_owned())
}

/// FO4 has no UTIL: the repair kits become MISC (Tales applies their health targets) and
/// `ATX_Utility_ScrapToStash` an ALCH (the Pip-Boy Aid tab only offers ALCH).
pub fn lower_repair_kits(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"UTIL" {
        return Outcome::KEEP;
    }
    match eid(c).as_deref() {
        Some("ATX_Utility_ScrapToStash") => lower_scrap_to_stash(c),
        Some("ATX_Utility_RepairKit_Basic" | "Utility_RepairKit_Improved") => {
            c.rec.sig = *b"MISC";
            edit(c, |fields| fields.retain(|e| REPAIR_KIT_FIELDS.contains(&&e.sig)));
        }
        _ => {}
    }
    Outcome::KEEP
}

fn lower_scrap_to_stash(c: &mut Cand) {
    c.rec.sig = *b"ALCH";
    edit(c, |fields| {
        let data = fields.iter().filter(|e| e.is(b"DATA")).find_map(|e| e.raw().filter(|b| b.len() >= 8).map(<[u8]>::to_vec));
        let sound = fields.iter().find(|e| e.is(b"UIUS") && e.kind == Kind::FormId).and_then(Entry::fk_key);
        let (value, weight) = data.map_or(([0; 4], [0; 4]), |b| (b[0..4].try_into().unwrap(), b[4..8].try_into().unwrap()));
        fields.retain(|e| SCRAP_TO_STASH_FIELDS.contains(&&e.sig));
        let mut enit = Vec::with_capacity(20);
        enit.extend_from_slice(&value);
        enit.extend_from_slice(&ALCH_NO_AUTO_CALC.to_le_bytes());
        enit.extend_from_slice(&[0; 8]);
        enit.extend_from_slice(&sound.map_or(0, |k| k.local & 0x00FF_FFFF).to_le_bytes());
        let sites = sound.map(|k| vec![(16, SiteKind::FormRef(k))]).unwrap_or_default();
        fields.push(Entry::bytes(b"DATA", &weight));
        fields.push(Entry { sig: *b"ENIT", data: enit, kind: Kind::Fitted, sites });
    });
}

const FO76_WEAPON_CONE_QUERY_LAYER: u32 = 0x5B_74D0;
const PROJ_TYPE_CONE: u16 = 16;

/// A cone projectile on FO76's weapon-cone query layer loses its impact force (the F4SE cone adapter
/// supplies damage and stagger).
pub fn normalize_weapon_cone_force(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"PROJ" {
        return Outcome::KEEP;
    }
    // A master index past the source itself resolves to nothing.
    let query_layer = |raw: u32| {
        raw & 0x00FF_FFFF == FO76_WEAPON_CONE_QUERY_LAYER
            && (raw >> 24) as usize <= world.source.masters.len()
            && world.source_key(raw).is_some_and(|k| plugin_is(world, k, FO76_MASTER))
    };
    edit(c, |fields| {
        for e in fields.iter_mut().filter(|e| e.is(b"DNAM")) {
            if let Some(b) = e.raw_mut().filter(|b| b.len() >= 88)
                && u16::from_le_bytes([b[2], b[3]]) == PROJ_TYPE_CONE
                && query_layer(u32::from_le_bytes(b[84..88].try_into().unwrap()))
            {
                b[48..52].copy_from_slice(&0.0f32.to_le_bytes());
            }
        }
    });
    Outcome::KEEP
}

const LUNCHBOX_REWARD_MGEF: u32 = 0x3D_F248;
const EFFECT_GROUP_CHILD_SIGS: [[u8; 4]; 8] = [*b"EFIT", *b"CTDA", *b"CIS1", *b"CIS2", *b"MAGF", *b"DURG", *b"MAGG", *b"CODV"];

fn efit_area(b: &[u8]) -> Option<u32> {
    let at = match b.len() {
        16 => 8,
        12 => 4,
        _ => return None,
    };
    Some(u32::from_le_bytes(b[at..at + 4].try_into().ok()?))
}

/// The FO76 lunchbox applies its reward twice (self and a team area); FO4 would roll both on the
/// player, so only the self copy stays.
pub fn drop_lunchbox_reward_area_effect(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"ALCH" || !from_fo76(world, c) {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        let is_reward = |e: &Entry| {
            e.is(b"EFID")
                && match e.v() {
                    V::Bytes(b) if b.len() == 4 => u32::from_le_bytes(b.try_into().unwrap()) & 0x00FF_FFFF == LUNCHBOX_REWARD_MGEF,
                    V::Fk(k) => k.local == LUNCHBOX_REWARD_MGEF && plugin_is(world, k, FO76_MASTER),
                    _ => false,
                }
        };
        let group_end = |fields: &[Entry], start: usize| fields[start + 1..].iter().position(|e| !EFFECT_GROUP_CHILD_SIGS.contains(&e.sig)).map_or(fields.len(), |o| start + 1 + o);
        let has_area = |group: &[Entry]| group.iter().any(|e| e.is(b"EFIT") && e.raw().and_then(efit_area).is_some_and(|a| a > 0));
        let groups: Vec<(usize, usize, bool)> = (0..fields.len())
            .filter(|&i| is_reward(&fields[i]))
            .map(|i| {
                let end = group_end(fields, i);
                (i, end, has_area(&fields[i..end]))
            })
            .collect();
        if !groups.iter().any(|g| !g.2) {
            return;
        }
        for &(start, end, area) in groups.iter().rev() {
            if area {
                fields.drain(start..end);
            }
        }
    });
    Outcome::KEEP
}

const FO4_MGEF_DATA_LEN: usize = 152;
const FO76_MGEF_DATA_LEN: usize = 160;
const FO76_MGEF_DATA_WITHOUT_FLAGS2_LEN: usize = 156;
const FO76_MGEF_DATA_FLAGS2: std::ops::Range<usize> = 4..8;
const FO4_MGEF_DATA_ARCHETYPE_OFFSET: usize = 64;
const FO4_MGEF_ARCHETYPE_SCRIPT: u32 = 1;
const FO4_MGEF_ARCHETYPE_STAGGER: u32 = 33;
const FO4_MAX_MGEF_ARCHETYPE: u32 = 49;
const FO76_MGEF_ARCHETYPE_PLAYER_FEAR: u32 = 20;
const FO76_MGEF_ARCHETYPE_TURBO_FERT: u32 = 50;
const FO76_MGEF_ARCHETYPE_CORPSE_HIGHLIGHT: u32 = 51;
const FO76_MGEF_ARCHETYPE_STUN: u32 = 52;

fn normalize_mgef_archetype(b: &mut [u8]) {
    let Some(chunk) = b.get_mut(FO4_MGEF_DATA_ARCHETYPE_OFFSET..FO4_MGEF_DATA_ARCHETYPE_OFFSET + 4) else { return };
    let out = match u32::from_le_bytes(chunk.try_into().unwrap()) {
        // FO4's 20 is Telekinesis; Tales gives player fear through the script effect.
        FO76_MGEF_ARCHETYPE_PLAYER_FEAR => FO4_MGEF_ARCHETYPE_SCRIPT,
        FO76_MGEF_ARCHETYPE_STUN => FO4_MGEF_ARCHETYPE_STAGGER,
        FO76_MGEF_ARCHETYPE_TURBO_FERT | FO76_MGEF_ARCHETYPE_CORPSE_HIGHLIGHT => FO4_MGEF_ARCHETYPE_SCRIPT,
        v if v > FO4_MAX_MGEF_ARCHETYPE => FO4_MGEF_ARCHETYPE_SCRIPT,
        _ => return,
    };
    chunk.copy_from_slice(&out.to_le_bytes());
}

pub fn convert_mgef_data_to_fo4_layout(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"MGEF" {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        for e in fields.iter_mut().filter(|e| e.is(b"DATA")) {
            let Some(b) = e.raw_mut() else { continue };
            match b.len() {
                FO76_MGEF_DATA_LEN => {
                    b.drain(FO76_MGEF_DATA_FLAGS2);
                    b.truncate(FO4_MGEF_DATA_LEN);
                }
                FO76_MGEF_DATA_WITHOUT_FLAGS2_LEN => b.truncate(FO4_MGEF_DATA_LEN),
                _ => {}
            }
            normalize_mgef_archetype(b);
        }
    });
    Outcome::KEEP
}

const BOOK_CANT_BE_TAKEN: u8 = 0x02;

/// FO76 also keeps "Can't be Taken" in `BTOF`, which FO4 lacks. Without the `DNAM` flag a read-in-place note
/// is picked up instead and its `OnRead` stage never fires (BoS02 security note 1E59F3).
pub fn carry_book_cant_be_taken(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"BOOK" {
        return Outcome::KEEP;
    }
    edit(c, carry_cant_be_taken);
    Outcome::KEEP
}

fn carry_cant_be_taken(fields: &mut Vec<Entry>) {
    let btof = fields.iter().find(|e| e.is(b"BTOF")).and_then(|e| e.data.first().copied());
    if btof.is_some_and(|flags| flags & BOOK_CANT_BE_TAKEN != 0)
        && let Some(flags) = fields.iter_mut().find(|e| e.is(b"DNAM")).and_then(|e| e.data.first_mut())
    {
        *flags |= BOOK_CANT_BE_TAKEN;
    }
}

pub fn normalize_perk_entry_layout(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"PERK" {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        let mut entry_data_pending = false;
        for e in fields.iter_mut() {
            match &e.sig {
                b"PRKE" => {
                    entry_data_pending = e.raw().is_some_and(|b| b.first() == Some(&2));
                    if let Some(b) = e.raw_mut().filter(|b| b.len() == 2) {
                        b.push(0);
                    }
                }
                b"DATA" if entry_data_pending => {
                    if let Some(b) = e.raw_mut().filter(|b| b.len() == 4) {
                        b.truncate(3);
                    }
                    entry_data_pending = false;
                }
                b"PRKF" => entry_data_pending = false,
                _ => {}
            }
        }
    });
    Outcome::KEEP
}

const EPFT_LEVELED_ITEM: u32 = 3;
const EPFT_ACTIVATE_SPELL: u32 = 4;
const EPFT_SPELL: u32 = 5;
const EPFT_ACTOR_VALUE: u32 = 8;

fn epfd_with_formid(raw: u32, tail: &[u8], source_key: &impl Fn(u32) -> Option<FormKey>) -> Entry {
    let key = source_key(raw);
    let head = key.map_or(0, |k| k.local & 0x00FF_FFFF).to_le_bytes();
    let sites = key.map(|k| (0, SiteKind::FormRef(k))).into_iter().collect();
    Entry { sig: *b"EPFD", data: [&head[..], tail].concat(), kind: Kind::Fitted, sites }
}

/// FO76 PERK function parameters in FO4's layout: a form `EPFD` gets its FormID site; FO76 keeps the
/// actor value of `EPFT` 8 in a trailing `EPF3` (FO4: `EPFD` = actor value + float) and an unknown
/// spell value in a trailing `EPF2`, both after `EPFD` where FO4 reads them out of order.
fn fo4_perk_function_parameters(fields: &mut Vec<Entry>, source_key: impl Fn(u32) -> Option<FormKey>) {
    let mut out = Vec::with_capacity(fields.len());
    let mut i = 0;
    while i < fields.len() {
        let Some(len) = fields[i..].iter().position(|e| e.is(b"PRKF")).filter(|_| fields[i].is(b"PRKE")) else {
            out.push(fields[i].clone());
            i += 1;
            continue;
        };
        let effect = &fields[i..=i + len];
        i += len + 1;
        let epft = effect.iter().find(|e| e.is(b"EPFT")).and_then(Entry::u32);
        let float_epfd = effect.iter().any(|e| e.is(b"EPFD") && e.raw().is_some_and(|b| b.len() == 4));
        let actor_value = effect
            .iter()
            .find(|e| e.is(b"EPF3"))
            .and_then(Entry::raw)
            .filter(|b| float_epfd && b.len() == 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        for e in effect {
            let raw = e.raw().filter(|b| matches!(b.len(), 4 | 8)).map(|b| u32::from_le_bytes(b[..4].try_into().unwrap()));
            match (epft, &e.sig, raw) {
                (Some(EPFT_SPELL), b"EPF2", _) => {}
                (Some(EPFT_ACTOR_VALUE), b"EPF3", _) if actor_value.is_some() => {}
                (Some(EPFT_ACTOR_VALUE), b"EPFD", Some(_)) if e.data.len() == 4 && actor_value.is_some() => {
                    out.push(epfd_with_formid(actor_value.unwrap(), &e.data, &source_key));
                }
                (Some(EPFT_ACTOR_VALUE), b"EPFD", Some(av)) if e.data.len() == 8 => out.push(epfd_with_formid(av, &e.data[4..], &source_key)),
                (Some(EPFT_LEVELED_ITEM | EPFT_ACTIVATE_SPELL | EPFT_SPELL), b"EPFD", Some(form)) if e.data.len() == 4 => {
                    out.push(epfd_with_formid(form, &[], &source_key));
                }
                _ => out.push(e.clone()),
            }
        }
    }
    *fields = out;
}

const GET_DISTANCE: u16 = 1;
const GET_LINE_OF_SIGHT: u16 = 27;

/// FO76 takes the perk's target when these name no reference; in FO4 the row is then never true and the entry's button
/// never shows.
fn asks_about_nothing(row: &[u8]) -> bool {
    matches!(function(row), Some(GET_DISTANCE | GET_LINE_OF_SIGHT)) && parameter_1(row) == Some(0)
}

pub fn normalize_perk_function_parameters(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"PERK" {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        fo4_perk_function_parameters(fields, |raw| world.source_key(raw));
        fields.retain(|e| !(e.is(b"CTDA") && e.raw().is_some_and(asks_about_nothing)));
    });
    Outcome::KEEP
}

fn fo4_innr_target(filter: &[u8]) -> Option<u32> {
    match filter {
        b"ARMO" => Some(29),
        b"FURN" => Some(42),
        b"WEAP" => Some(43),
        b"NPC_" => Some(45),
        _ => None,
    }
}

pub fn convert_innr_filter_to_fo4_target(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"INNR" {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        let Some(e) = fields.iter_mut().find(|e| e.is(b"INRF")) else { return };
        let filter = match e.v() {
            V::Str(s) => Some(s.to_vec()),
            V::Bytes(b) => {
                let text = b.split(|&x| x == 0).next().unwrap_or(&[]);
                std::str::from_utf8(text).ok().map(|t| t.as_bytes().to_vec())
            }
            _ => None,
        };
        if let Some(target) = filter.as_deref().and_then(fo4_innr_target) {
            *e = Entry::uint(b"UNAM", target);
        }
    });
    Outcome::KEEP
}

const FO4_DEFAULT_FLORA_INGREDIENT_PRODUCTION: [u8; 4] = [100; 4];

fn usable_form_id(e: &Entry) -> bool {
    match e.v() {
        V::Fk(k) => k.local & 0x00FF_FFFF != 0,
        V::Bytes(b) if b.len() >= 4 => u32::from_le_bytes(b[..4].try_into().unwrap()) & 0x00FF_FFFF != 0,
        V::Uint(v) => v & 0x00FF_FFFF != 0,
        V::Int(v) => v > 0 && (v as u64) & 0x00FF_FFFF != 0,
        _ => false,
    }
}

pub fn ensure_flora_ingredient_production(_world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"FLOR" {
        return Outcome::KEEP;
    }
    edit(c, |fields| {
        if !fields.iter().any(|e| e.is(b"PFPC")) && fields.iter().any(|e| e.is(b"PFIG") && usable_form_id(e)) {
            fields.push(Entry::bytes(b"PFPC", &FO4_DEFAULT_FLORA_INGREDIENT_PRODUCTION));
        }
    });
    Outcome::KEEP
}

const FO76_WORKSHOP_WORKBENCH_ALL_TYPE: u32 = 0x89383D;
const FO4_WORKBENCH_EXTERIOR: u32 = 0x05A0C8;
const FO4_WORKBENCH_FURNITURE: u32 = 0x05B5E3;
const FO4_WORKBENCH_DECORATIONS: u32 = 0x08280B;
const FO4_WORKBENCH_POWER: u32 = 0x05A0CA;
const FO4_WORKBENCH_CRAFTING: u32 = 0x12E2C8;
const FO4_WORKBENCH_SETTLEMENT: u32 = 0x246F85;

mod cat {
    pub const APPLIANCES: u32 = 0x04422C;
    pub const BEDS: u32 = 0x04640E;
    pub const BLUEPRINTS: u32 = 0x046411;
    pub const CEILING_DECOR: u32 = 0x4249B6;
    pub const CHAIRS: u32 = 0x04642D;
    pub const CONTAINERS: u32 = 0x046433;
    pub const CRAFTING: u32 = 0x046471;
    pub const DEFENSE: u32 = 0x386054;
    pub const DISPLAYS: u32 = 0x060B21;
    pub const DOORS: u32 = 0x061FA1;
    pub const FLOOR_DECOR: u32 = 0x062011;
    pub const FLOORS: u32 = 0x06201B;
    pub const FOOD: u32 = 0x06201D;
    pub const GENERATORS: u32 = 0x06201E;
    pub const LIGHTS: u32 = 0x06201F;
    pub const MISC_STRUCTURES: u32 = 0x11C420;
    pub const POWER_CONNECTORS: u32 = 0x08032C;
    pub const RESOURCES: u32 = 0x095A38;
    pub const ROOFS: u32 = 0x12882C;
    pub const SHELTERS: u32 = 0x5A60A0;
    pub const SHELVES: u32 = 0x12882D;
    pub const STAIRS: u32 = 0x12882E;
    pub const TABLES: u32 = 0x1573C7;
    pub const TURRETS_TRAPS: u32 = 0x05294F;
    pub const VENDORS: u32 = 0x12882F;
    pub const WALL_DECOR: u32 = 0x1573EE;
    pub const WALLS: u32 = 0x1573F0;
    pub const WATER: u32 = 0x1573F7;
    pub const DWELLERS: u32 = 0x54EB71;
    pub const PETS: u32 = 0x411B84;
    pub const QUEST: u32 = 0x5895EE;
    pub const MAIN_STRUCTURE: u32 = 0x8229E6;
    pub const MAIN_FURNITURE: u32 = 0x8229E2;
    pub const MAIN_DECORATIONS: u32 = 0x8229E3;
    pub const MAIN_DEFENSE: u32 = 0x8229DF;
    pub const MAIN_POWER: u32 = 0x8229E0;
    pub const MAIN_RESOURCES: u32 = 0x8229E1;
    pub const MAIN_STORAGE: u32 = 0x8229E5;
    pub const MAIN_UTILITY: u32 = 0x822A19;
    pub const MAIN_DWELLERS: u32 = 0x8229E7;
    pub const MAIN_QUEST: u32 = 0x8229DD;
}

fn is_convertible_workshop_cobj(eid: &str) -> bool {
    let has_workshop_token = eid.starts_with("workshop_") || eid.contains("_workshop_");
    let excluded = ["co_mod", "co_clothes", "co_cloths"].iter().any(|f| eid.starts_with(f) || eid.contains(&format!("_{f}")));
    has_workshop_token && !eid.starts_with("zzz") && !excluded
}

fn workshop_category_workbench(category: u32) -> Option<u32> {
    use cat::*;
    Some(match category {
        APPLIANCES | BEDS | CHAIRS | CONTAINERS | DISPLAYS | SHELVES | TABLES | MAIN_FURNITURE | MAIN_STORAGE => FO4_WORKBENCH_FURNITURE,
        CEILING_DECOR | FLOOR_DECOR | WALL_DECOR | MAIN_DECORATIONS => FO4_WORKBENCH_DECORATIONS,
        GENERATORS | LIGHTS | POWER_CONNECTORS | MAIN_POWER => FO4_WORKBENCH_POWER,
        CRAFTING | MAIN_UTILITY => FO4_WORKBENCH_CRAFTING,
        RESOURCES | VENDORS | DWELLERS | PETS | MAIN_DWELLERS => FO4_WORKBENCH_SETTLEMENT,
        BLUEPRINTS | DEFENSE | DOORS | FLOORS | FOOD | MISC_STRUCTURES | ROOFS | SHELTERS | STAIRS | TURRETS_TRAPS | WALLS | WATER | QUEST | MAIN_STRUCTURE | MAIN_DEFENSE | MAIN_RESOURCES
        | MAIN_QUEST => FO4_WORKBENCH_EXTERIOR,
        _ => return None,
    })
}

fn infer_workshop_workbench(eid: &str) -> u32 {
    use cat::*;
    let has = |t: &str| eid.contains(t);
    if has("campfire") || has("camp_fire") || has("firebarrel") || has("fire_barrel") {
        return FO4_WORKBENCH_FURNITURE;
    }
    let category = if has("walldecor") || has("wall_decor") {
        WALL_DECOR
    } else if has("floordecor") || has("floor_decor") {
        FLOOR_DECOR
    } else if has("ceilingdecor") || has("ceiling_decor") {
        CEILING_DECOR
    } else if has("generator") {
        GENERATORS
    } else if has("powerconnector") || has("power_connector") {
        POWER_CONNECTORS
    } else if has("light") || has("lamp") {
        LIGHTS
    } else if has("crafting") || has("workbench") {
        CRAFTING
    } else if has("vendor") || has("vending") {
        VENDORS
    } else if has("display") {
        DISPLAYS
    } else if has("container") || has("stash") {
        CONTAINERS
    } else if has("shelf") {
        SHELVES
    } else if has("table") {
        TABLES
    } else if has("chair") || has("seating") {
        CHAIRS
    } else if has("bed") {
        BEDS
    } else if has("appliance") || has("utility") {
        APPLIANCES
    } else if has("turret") || has("trap") || has("defense") {
        TURRETS_TRAPS
    } else if has("water") {
        WATER
    } else if has("food") || has("crop") || has("plant") {
        FOOD
    } else if has("resource") || has("collector") || has("producer") {
        RESOURCES
    } else if has("door") {
        DOORS
    } else if has("roof") {
        ROOFS
    } else if has("stair") {
        STAIRS
    } else if has("floor") || has("foundation") {
        FLOORS
    } else if has("wall") {
        WALLS
    } else if has("shelter") {
        SHELTERS
    } else if has("pet") {
        PETS
    } else if has("dweller") || has("ally") {
        DWELLERS
    } else if has("quest") {
        QUEST
    } else if has("decor") || has("rug") || has("statue") {
        FLOOR_DECOR
    } else {
        MISC_STRUCTURES
    };
    workshop_category_workbench(category).unwrap_or(FO4_WORKBENCH_EXTERIOR)
}

pub fn normalize_workshop_cobj(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"COBJ" {
        return Outcome::KEEP;
    }
    let Some(eid) = eid_lower(c).filter(|e| is_convertible_workshop_cobj(e)) else { return Outcome::KEEP };
    let workbench_key = |local| key(world, FO4_MASTER, local);
    edit(c, |fields| {
        if !fields.iter().any(|e| e.is(b"CNAM") && e.fk_key().is_some_and(|k| k.local != 0)) {
            return;
        }
        let Some(bench) = fields.iter().position(|e| e.is(b"BNAM")) else { return };
        let Some(source) = fields[bench].fk_key() else { return };
        if !plugin_is(world, source, FO76_MASTER) {
            return;
        }
        let workbench = if source.local == FO76_WORKSHOP_WORKBENCH_ALL_TYPE {
            infer_workshop_workbench(&eid)
        } else {
            let Some(w) = workshop_category_workbench(source.local) else { return };
            w
        };
        fields[bench] = Entry::fk(b"BNAM", workbench_key(workbench));
        fields.retain(|e| !e.is(b"FNAM"));
    });
    Outcome::KEEP
}

const RADSHIELD_RECIPE: u32 = 0x081FDD;

/// `SFM04_Organic_co_chem_RadShield` names FO4's chemistry workbench and keyword, which the mapper
/// left under SeventySix.esm.
pub fn repair_radshield_recipe_workbench(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"COBJ" || c.rec.key.local != RADSHIELD_RECIPE || !from_fo76(world, c) || eid_lower(c).as_deref() != Some("sfm04_organic_co_chem_radshield") {
        return Outcome::KEEP;
    }
    let fo4 = key(world, FO4_MASTER, 0).plugin;
    edit(c, |fields| {
        for e in fields.iter_mut() {
            let expected = match &e.sig {
                b"BNAM" => 0x102158,
                b"FNAM" => 0x102150,
                _ => continue,
            };
            if !matches!(e.kind, Kind::FormId | Kind::FormIds) {
                continue;
            }
            for (_, site) in e.sites.iter_mut() {
                if let SiteKind::FormRef(k) = site
                    && k.local == expected
                    && plugin_is(world, *k, FO76_MASTER)
                {
                    *k = FormKey { plugin: fo4, local: k.local };
                }
            }
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn book_btof_cant_be_taken_reaches_dnam_flags() {
        let book = |btof: u32| vec![Entry::bytes(b"DNAM", &[0x20, 0, 0, 0, 0]), Entry::uint(b"BTOF", btof)];
        let mut taken = book(0x02);
        carry_cant_be_taken(&mut taken);
        assert_eq!(taken[0].data[0], 0x22);
        let mut kept = book(0x01);
        carry_cant_be_taken(&mut kept);
        assert_eq!(kept[0].data[0], 0x20);
    }

    #[test]
    fn mgef_data_drops_the_second_flags_word_and_maps_archetypes() {
        let mut b: Vec<u8> = (0..160u32).map(|i| i as u8).collect();
        b[68..72].copy_from_slice(&52u32.to_le_bytes()); // archetype at 64 after the drain
        b.drain(FO76_MGEF_DATA_FLAGS2);
        b.truncate(FO4_MGEF_DATA_LEN);
        normalize_mgef_archetype(&mut b);
        assert_eq!(b.len(), 152);
        assert_eq!(&b[..4], &[0, 1, 2, 3]);
        assert_eq!(u32::from_le_bytes(b[64..68].try_into().unwrap()), FO4_MGEF_ARCHETYPE_STAGGER);
    }

    #[test]
    fn perk_rows_without_a_reference_are_recognised() {
        let row = |function: u16, reference: u32| {
            let mut b = [0u8; 32];
            b[8..10].copy_from_slice(&function.to_le_bytes());
            b[12..16].copy_from_slice(&reference.to_le_bytes());
            b
        };
        assert!(asks_about_nothing(&row(GET_DISTANCE, 0)) && asks_about_nothing(&row(GET_LINE_OF_SIGHT, 0)));
        assert!(!asks_about_nothing(&row(GET_DISTANCE, 0x14)) && !asks_about_nothing(&row(46, 0)));
    }

    #[test]
    fn perk_function_parameters_take_fo4_layout() {
        let key = |raw: u32| (raw != 0).then_some(FormKey { plugin: 7, local: raw & 0xFF_FFFF });
        let u8e = |sig: &[u8; 4], v: u8| Entry { sig: *sig, data: vec![v], kind: Kind::Uint(1), sites: vec![] };
        let float = 0.5f32.to_le_bytes();
        let mut fields = vec![
            Entry::bytes(b"PRKE", &[2, 0]),
            u8e(b"EPFT", 5),
            Entry::bytes(b"EPFD", &0x0092_8017u32.to_le_bytes()),
            Entry::uint(b"EPF2", 4),
            Entry::none(b"PRKF"),
            Entry::bytes(b"PRKE", &[2, 0]),
            u8e(b"EPFT", 8),
            Entry::bytes(b"EPFD", &float),
            Entry::bytes(b"EPF3", &0x400Bu32.to_le_bytes()),
            Entry::none(b"PRKF"),
            Entry::bytes(b"PRKE", &[2, 0]),
            u8e(b"EPFT", 1),
            Entry::bytes(b"EPFD", &float),
            Entry::none(b"PRKF"),
        ];
        fo4_perk_function_parameters(&mut fields, key);
        let sigs: Vec<&[u8; 4]> = fields.iter().map(|e| &e.sig).collect();
        assert_eq!(sigs, [b"PRKE", b"EPFT", b"EPFD", b"PRKF", b"PRKE", b"EPFT", b"EPFD", b"PRKF", b"PRKE", b"EPFT", b"EPFD", b"PRKF"]);
        assert_eq!(fields[2].sites, [(0, SiteKind::FormRef(key(0x928017).unwrap()))]);
        assert_eq!((fields[6].kind, &fields[6].data[4..]), (Kind::Fitted, &float[..]));
        assert_eq!(fields[6].sites, [(0, SiteKind::FormRef(key(0x400B).unwrap()))]);
        assert_eq!((fields[10].kind, fields[10].sites.len()), (Kind::Bytes, 0));
    }
}
