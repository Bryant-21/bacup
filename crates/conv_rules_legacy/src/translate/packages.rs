//! Generic FNV/FO3 PACK lowering. A package whose shape is proven is rebuilt on its FO4 template procedure; one that
//! only has a location travels there; any other becomes a current-location travel with its omissions as record
//! warnings. Source conditions stay raw after `PSDT` and lower in pass A ([`super::conditions::normalize_record_conditions`]).

use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec, Sub};
use conv_translate::default::{zstring, Kind};
use rustc_hash::{FxHashMap, FxHashSet};
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::Cand;
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, Warning, World};

use super::fields::{edit, Entry};
use super::idle_lists::IdleList;
use super::lane_a::{eid, key, legacy_furniture_use, raw_key, FurnitureUse, FO4_MASTER};
use super::named::{fit, u32v, N, NULL};
use super::pack::{classify_legacy_pack, i32_at, u32_at, Fv, Inventory, LegacyPackType, LocationType, PackView, Payload, TargetType, Union, UnionKind};
use super::Family;

const FO4_SHARED_GENERAL_FLAGS: u32 = 0x0026_06C5;
const FO4_SHARED_INTERRUPT_FLAGS: u16 = 0x00F7;
/// FO4-only interrupts (World Interactions, Off For Important Scene, bits 11-15) have no legacy source bit. They get the
/// most common vanilla mask of the templates these packages use.
const FO4_ONLY_INTERRUPT_FLAGS: u16 = 0xFE00;
const FO4_DEFAULT_INTERRUPT_FLAGS: u16 = 0xFEFF;
/// FNV/FO3 "Skip Fallout Behavior": only with it set are the behaviour flags the package's own. Without it FalloutNV.esm
/// leaves them 0 or the 0xCDCD heap filler.
const LEGACY_OWN_BEHAVIOR_FLAGS: u32 = 0x1000;
const FO4_TRAVEL_TEMPLATE_LOCAL: u32 = 0x002C_B0;
const FO4_PATROL_TEMPLATE_LOCAL: u32 = 0x002C_E0;
const FO4_FOLLOW_TEMPLATE_LOCAL: u32 = 0x023D_36;
const FO4_ESCORT_TEMPLATE_LOCAL: u32 = 0x1E43_AF;
const FO4_SANDBOX_TEMPLATE_LOCAL: u32 = 0x002C_B1;
const FO4_FORCE_GREET_TEMPLATE_LOCAL: u32 = 0x017B_AB;
pub const FO4_FORCE_GREET_FROM_SITTING_TEMPLATE_LOCAL: u32 = 0x0919_D1;
const FO4_ACTIVATE_TEMPLATE_LOCAL: u32 = 0x0797_6C;
const FO4_USE_IDLE_MARKER_TEMPLATE_LOCAL: u32 = 0x004D_F6;
const FO4_SIT_TEMPLATE_LOCAL: u32 = 0x0038_96;
const FO4_SIT_FOUND_REF_TEMPLATE_LOCAL: u32 = 0x08_8A0C;
const FO4_OBJECT_TYPE_SEAT: u32 = 27;
const FO4_SLEEP_TEMPLATE_LOCAL: u32 = 0x002F_75;
const FO4_EAT_TEMPLATE_LOCAL: u32 = 0x0038_74;
const FO4_FLEE_FROM_TEMPLATE_LOCAL: u32 = 0x03_9A34;
const FO4_USE_WEAPON_TEMPLATE_LOCAL: u32 = 0x01_D6B3;
pub const GREET_FROM_LOCATION: &str = "B21_ForceGreetFromLocation";
pub const GREET_IN_AREA: &str = "B21_ForceGreetInArea";
const GREET_TEMPLATES_PLUGIN: &str = "__b21_force_greet_from_location__";
const FOLLOW_PLAYER: &str = "B21_FollowPlayer";
const FOLLOW_TEMPLATE_PLUGIN: &str = "__b21_follow_player__";
const LEGACY_ALWAYS_RUN: u32 = 0x2000;
const ALWAYS_SNEAK: u32 = 0x2_0000;
const LEGACY_AMBUSH_HIDE: u16 = 0x1;
const LEGACY_OBJECT_TYPE_FURNITURE: u32 = 11;
/// TES4's list has Apparatus before it.
const TES4_OBJECT_TYPE_FURNITURE: u32 = 12;
const LEGACY_GREETING_TOPIC: u32 = 0xC8;
const LEGACY_PLAYER_REF: u32 = 0x14;
const LEGACY_PLAYER: u32 = 0x7;
const RUN_ON_TARGET: u32 = 1;
const RUN_ON_REFERENCE: u32 = 2;
const RUN_ON_LINKED_REFERENCE: u32 = 4;
const FO4_LEGACY_SAME_GENERAL_FLAGS: u32 = FO4_SHARED_GENERAL_FLAGS | LEGACY_ALWAYS_RUN | 0x0080_0000 | 0x0800_0000;
/// Eat/Sleep look for a chair or bed around the location; a legacy radius of 0 means "at this reference".
const MIN_FURNITURE_SEARCH_RADIUS: i32 = 256;

const FALLBACK_TYPE_WARNINGS: [&str; 17] = [
    "legacy_pack_type_0_uses_current_location_travel_fallback",
    "legacy_pack_type_1_uses_current_location_travel_fallback",
    "legacy_pack_type_2_uses_current_location_travel_fallback",
    "legacy_pack_type_3_uses_current_location_travel_fallback",
    "legacy_pack_type_4_uses_current_location_travel_fallback",
    "legacy_pack_type_5_uses_current_location_travel_fallback",
    "legacy_pack_type_6_uses_current_location_travel_fallback",
    "legacy_pack_type_7_uses_current_location_travel_fallback",
    "legacy_pack_type_8_uses_current_location_travel_fallback",
    "legacy_pack_type_9_uses_current_location_travel_fallback",
    "legacy_pack_type_10_uses_current_location_travel_fallback",
    "legacy_pack_type_11_uses_current_location_travel_fallback",
    "legacy_pack_type_12_uses_current_location_travel_fallback",
    "legacy_pack_type_13_uses_current_location_travel_fallback",
    "legacy_pack_type_14_uses_current_location_travel_fallback",
    "legacy_pack_type_15_uses_current_location_travel_fallback",
    "legacy_pack_type_16_uses_current_location_travel_fallback",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Travel,
    Patrol,
    DialogueForceGreet,
    GreetFromSeat,
    Follow,
    Escort,
    Sandbox,
    UseLinkedRef,
    Activate,
    UseItem,
    Sit,
    SitFound,
    Eat,
    Sleep,
    FleeFrom,
    UseWeapon,
    FallbackTravel,
}

/// Seeds the two ForceGreet templates. FNV/FO3 run a Dialogue package as Travel, Activate, Wait, Dialogue, so the actor
/// is at its location before it looks for the player. FO4's ForceGreet greets as soon as the player is near, so the
/// first template walks to the location once, and the second (for a Say To at the player) skips that walk. Both keep
/// the trigger area. Returns `false` when there is no Fallout4.esm.
pub fn seed_greet_templates(world: &mut World, state: &mut MapperState, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<bool, ConversionError> {
    let vanilla = conv_core::world::FormKey { plugin: out.intern(FO4_MASTER), local: FO4_FORCE_GREET_TEMPLATE_LOCAL };
    let Some(vanilla) = out.record(vanilla).map(|record| record.subs.clone()) else { return Ok(false) };
    if emitter.raw(&world.names, key(world, FO4_MASTER, LEGACY_PLAYER_REF)) != LEGACY_PLAYER_REF {
        return Err(ConversionError::InvalidData("Fallout4.esm is not the first master".into()));
    }
    let plugin = world.names.intern(GREET_TEMPLATES_PLUGIN);
    for (local, editor_id, from_location) in [(1, GREET_FROM_LOCATION, true), (2, GREET_IN_AREA, false)] {
        let subs = greet_template(&vanilla, editor_id, from_location).ok_or(ConversionError::InvalidData("Fallout4.esm's ForceGreet template has an unknown tree".into()))?;
        add_template(world, state, out, emitter, FormKey { plugin, local }, editor_id, subs)?;
    }
    Ok(true)
}

/// Seeds the template for Follow packages: FO4's FollowNPC does nothing when its target is the player, as it is for every
/// GECK escort quest. Returns `false` when there is no Fallout4.esm.
pub fn seed_follow_template(world: &mut World, state: &mut MapperState, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<bool, ConversionError> {
    let vanilla = conv_core::world::FormKey { plugin: out.intern(FO4_MASTER), local: FO4_FOLLOW_TEMPLATE_LOCAL };
    let Some(vanilla) = out.record(vanilla).map(|record| record.subs.clone()) else { return Ok(false) };
    let subs = follow_template(&vanilla).ok_or(ConversionError::InvalidData("Fallout4.esm's FollowNPC template has an unknown tree".into()))?;
    let plugin = world.names.intern(FOLLOW_TEMPLATE_PLUGIN);
    add_template(world, state, out, emitter, FormKey { plugin, local: 1 }, FOLLOW_PLAYER, subs)?;
    Ok(true)
}

fn add_template(world: &mut World, state: &mut MapperState, out: &mut conv_core::world::World, emitter: &mut Emitter, source: FormKey, editor_id: &str, subs: Vec<Sub>) -> Result<(), ConversionError> {
    let name = editor_id.trim_start_matches("B21_");
    let target = Mapper { state, map: &mut world.mapper }.allocate_keyed(source, &ConverterKey::new("PACK.template", name))?;
    let head = TRec { sig: *b"PACK", key: target, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
    Ok(out.try_add(emitter.bind(&world.names, &head, subs, &[]))?)
}

fn follow_template(vanilla: &[Sub]) -> Option<Vec<Sub>> {
    const GET_IS_ID: u16 = 72;
    let mut subs = vanilla.to_vec();
    let not_player = subs.iter().position(|s| {
        s.sig == *b"CTDA" && s.data.len() >= 16 && u16::from_le_bytes([s.data[8], s.data[9]]) == GET_IS_ID && u32_at(&s.data, 12) == LEGACY_PLAYER
    })?;
    let count = subs[..not_player].iter().rposition(|s| s.sig == *b"CITC")?;
    subs[count].data = u32_at(&subs[count].data, 0).checked_sub(1)?.to_le_bytes().to_vec();
    subs.remove(not_player);
    subs.iter_mut().find(|s| s.sig == *b"EDID")?.data = [FOLLOW_PLAYER.as_bytes(), &[0]].concat();
    Some(subs)
}

fn greet_template(vanilla: &[Sub], editor_id: &str, from_location: bool) -> Option<Vec<Sub>> {
    const GET_WITHIN_PACKAGE_LOCATION: u16 = 325;
    const TRIGGER_AREA: u32 = 2;
    const APPROACH: u32 = 5;
    let within = |location: u32| {
        move |s: &Sub| s.sig == *b"CTDA" && s.data.len() >= 16 && u16::from_le_bytes([s.data[8], s.data[9]]) == GET_WITHIN_PACKAGE_LOCATION && u32_at(&s.data, 12) == location
    };
    let in_area = vanilla.iter().find(|s| within(TRIGGER_AREA)(s))?.clone();
    let approach = vanilla.iter().position(within(APPROACH))?;
    let count = vanilla[..approach].iter().rposition(|s| s.sig == *b"CITC")?;
    let mut subs = vanilla.to_vec();
    subs[count].data = (u32_at(&vanilla[count].data, 0) + 1).to_le_bytes().to_vec();
    subs.insert(approach, in_area);
    if from_location {
        let root = subs.iter().position(|s| s.sig == *b"XNAM")? + 1;
        let end = root + subs[root..].iter().position(|s| s.sig == *b"UNAM")?;
        let travel = root + subs[root..end].iter().rposition(|s| s.sig == *b"ANAM")?;
        subs[travel..end].iter().find(|s| s.sig == *b"PNAM" && s.data == b"Travel\0")?;
        let sub = |sig: &[u8; 4], data: &[u8]| Sub { sig: *sig, data: data.to_vec() };
        let sequence = [sub(b"ANAM", b"Sequence\0"), sub(b"CITC", &[0; 4]), sub(b"PRCB", &[2, 0, 0, 0, 0, 0, 0, 0])];
        subs = [&subs[..root], &sequence, &subs[travel..end], &subs[root..]].concat();
    }
    subs.iter_mut().find(|s| s.sig == *b"EDID")?.data = [editor_id.as_bytes(), &[0]].concat();
    Some(subs)
}

/// FO4 has no equivalent of Must Reach Location, the lock-door flags, Skip Fallout Behavior (0x1000 is FO4's Skip Load
/// Into Furniture), Allow Falls, Head-Tracking Off (0x100000 is FO4's Ignore Combat), Defensive Combat, Pretend In
/// Combat, Continue During Combat, No Idle Anims or No Warn/Attack. Oblivion's bits match FNV/FO3's except Armor
/// Unequipped (0x100000), Use Horse (0x800000, FO4's Weapon Drawn) and No Idle Anims (0x1000000).
fn fo4_general_flags(source: u32, family: Family) -> u32 {
    if family == Family::Oblivion {
        return source & (FO4_SHARED_GENERAL_FLAGS | LEGACY_ALWAYS_RUN);
    }
    source & FO4_LEGACY_SAME_GENERAL_FLAGS
}

/// Oblivion's 8-byte PKDT has no behaviour flags (bytes 6-7 are padding).
fn fo4_interrupt_flags(general_flags: u32, behavior_flags: u16, family: Family) -> u16 {
    if family == Family::Oblivion || general_flags & LEGACY_OWN_BEHAVIOR_FLAGS == 0 {
        return FO4_DEFAULT_INTERRUPT_FLAGS;
    }
    behavior_flags & FO4_SHARED_INTERRUPT_FLAGS | FO4_ONLY_INTERRUPT_FLAGS
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Proof {
    policy: Policy,
    general_flags: u32,
    interrupt_flags: u16,
    schedule: [i8; 4],
    duration_hours: i32,
}

impl Proof {
    fn of(inv: &Inventory, policy: Policy) -> Self {
        let s = &inv.schedule;
        let norm = |v: i8, lo: i8, hi: i8, d: i8| if (lo..=hi).contains(&v) { v } else { d };
        let hour = norm(s.hour, -1, 23, -1);
        Proof {
            policy,
            general_flags: fo4_general_flags(inv.pkdt.general_flags, inv.source),
            interrupt_flags: fo4_interrupt_flags(inv.pkdt.general_flags, inv.pkdt.fallout_behavior_flags, inv.source),
            schedule: [norm(s.month, -1, 11, -1), norm(s.day_of_week, -1, 10, -1), norm(s.date, 0, 31, 0), hour],
            // GECK schedules run in whole hours, so a start hour with duration 0 runs in that hour. FO4's TestHour qualifies a
            // 0-minute window only at the exact start time: never.
            duration_hours: s.duration_hours.max(if hour >= 0 { 1 } else { 0 }),
        }
    }

    fn fallback(inv: &Inventory) -> Self {
        Self::of(inv, Policy::FallbackTravel)
    }

    fn default_fallback() -> Self {
        Proof { policy: Policy::FallbackTravel, general_flags: 0, interrupt_flags: FO4_DEFAULT_INTERRUPT_FLAGS, schedule: [-1, -1, 0, -1], duration_hours: 0 }
    }
}

pub fn lower_generic_legacy_package(world: &World, c: &mut Cand, family: Family, placed: &PlacedRunners, idle_lists: &FxHashMap<FormKey, IdleList>) -> Result<Outcome, ConversionError> {
    if c.rec.sig != *b"PACK" {
        return Ok(Outcome::KEEP);
    }
    let editor_id = eid(c);
    let source = c.source;
    let at_link = if placed.sits.contains(&source) {
        Some(Policy::Sit)
    } else {
        placed.uses.contains(&source).then_some(Policy::UseLinkedRef)
    };
    let silent = placed.runners.contains_key(&source) && !placed.greeted.contains(&source);
    let (warnings, stands) = edit(c, |entries| {
        let fields = decode_unions(world, entries).unwrap_or_default();
        let mut view = PackView::new(world, source, editor_id.clone(), &[]);
        view.fields = fields;
        let (proof, mut warnings, inventory) = match classify_generic(world, &view, family, at_link, silent) {
            Support::Ready(proof, inv, codes) => (proof, codes, Some(inv)),
            Support::Fallback(proof, codes) => (proof, codes, None),
        };
        let mut out = Vec::new();
        if let Some(eid) = &editor_id {
            out.push(Entry::str(b"EDID", eid));
        }
        let mut header = [0_u8; 12];
        header[..4].copy_from_slice(&proof.general_flags.to_le_bytes());
        header[4] = 18;
        header[6] = 2;
        header[8..10].copy_from_slice(&proof.interrupt_flags.to_le_bytes());
        out.push(Entry::bytes(b"PKDT", &header));
        let mut schedule = [0_u8; 12];
        for (k, v) in proof.schedule.iter().enumerate() {
            schedule[k] = *v as u8;
        }
        // FO4 stores the month one higher (0 any, 1-12): TESPackage::Load adds 1 only below form version 122. The source's -1
        // never qualifies, so every actor ran the engine's DefaultPackage and stood at its editor position.
        schedule[0] = schedule[0].wrapping_add(1);
        schedule[4] = u8::MAX;
        // FO4's PSDT duration is minutes (vanilla "...Lunch11x2" stores 120); FNV/FO3/Oblivion store hours.
        schedule[8..12].copy_from_slice(&(proof.duration_hours as u32 * 60).to_le_bytes());
        out.push(Entry::bytes(b"PSDT", &schedule));
        out.extend(entries.iter().filter(|e| is_condition(e)).cloned().map(|e| if e.is(b"CTDT") { Entry { sig: *b"CTDA", ..e } } else { e }));
        // The list's idles are standing clips: they would lift an actor out of its chair or bed.
        let seated = matches!(proof.policy, Policy::Sit | Policy::SitFound | Policy::GreetFromSeat | Policy::Eat | Policy::Sleep);
        if !seated {
            out.extend(idle_lists.get(&source).map(IdleList::entries).into_iter().flatten());
        }
        let begin = idle_lists.get(&source).and_then(|list| list.begin).filter(|_| !seated);
        let target = target_subject(entries);
        let mut p = Out { world, out };
        let header_len = p.out.len();
        let mut stands = proof.policy == Policy::FallbackTravel || inventory.is_none();
        let built = match (proof.policy, &inventory) {
            (Policy::FallbackTravel, _) | (_, None) => {
                p.fallback_travel();
                Ok(())
            }
            (policy, Some(inv)) => match policy {
                Policy::Travel => p.travel(inv),
                Policy::Patrol => p.patrol(inv),
                Policy::DialogueForceGreet => p.force_greet(inv, &view),
                Policy::GreetFromSeat => p.greet_from_seat(inv, &view),
                Policy::Follow => p.follow(inv, &view),
                Policy::Escort => p.escort(inv, &view),
                Policy::Sandbox => p.sandbox(inv),
                Policy::UseLinkedRef => p.use_linked_ref(inv),
                Policy::Activate => p.activate(inv),
                Policy::UseItem => p.use_item(inv),
                Policy::Sit => p.sit(inv),
                Policy::SitFound => p.sit_found(inv),
                Policy::Eat => p.eat(inv),
                Policy::Sleep => p.sleep(inv),
                Policy::FleeFrom => p.flee_from(inv),
                Policy::UseWeapon => p.use_weapon(inv, &view),
                Policy::FallbackTravel => unreachable!(),
            },
        };
        if built.is_err() {
            p.out.truncate(header_len);
            p.fallback_travel();
            warnings.push("legacy_pack_procedure_unbuildable_uses_current_location_travel_fallback");
            stands = true;
        }
        // GECK "Run on Target" in a package means its target. FO4's TESConditionItem::IsTrue fails a Target row with no package
        // target, and vanilla never runs one on Target, so the row names the reference. A Travel has no target at all.
        if let Some((run_on, reference)) = target.filter(|_| !stands) {
            p.run_target_rows_on(run_on, reference, family);
        }
        if let Some(idle) = begin
            && let Some(at) = p.out.iter().position(|e| e.is(b"POBA"))
        {
            p.out[at + 1] = Entry { sig: *b"INAM", data: idle.local.to_le_bytes().to_vec(), kind: Kind::FormIds, sites: [(0, SiteKind::FormRef(idle))].into_iter().collect() };
        }
        *entries = p.out;
        Ok::<_, ConversionError>((warnings, stands))
    })?;
    if let Some((count, first)) = placed.runners.get(&source).filter(|_| stands) {
        let detail = format!("{} ({count} placed, e.g. {first}): {}", editor_id.as_deref().unwrap_or("?"), warnings.join(","));
        c.rec.warnings.push(Warning::new("legacy_pack_placed_actors_stand_in_place", detail));
    }
    for code in warnings {
        if !c.rec.warnings.iter().any(|w| w.kind == code && w.detail.is_empty()) {
            c.rec.warnings.push(Warning::new(code, ""));
        }
    }
    Ok(Outcome::KEEP)
}

fn is_condition(e: &Entry) -> bool {
    e.is(b"CTDA") || e.is(b"CTDT") || e.is(b"CIS1") || e.is(b"CIS2")
}

fn target_subject(entries: &[Entry]) -> Option<(u32, u32)> {
    let target = entries.iter().find(|e| e.is(b"PTDT"))?.raw().filter(|b| b.len() >= 8)?;
    match player_as_reference(u32_at(target, 0), u32_at(target, 4)) {
        (0, reference) if reference != 0 => Some((RUN_ON_REFERENCE, reference)),
        (3, _) => Some((RUN_ON_LINKED_REFERENCE, 0)),
        _ => None,
    }
}

/// A target naming the player's base actor (Oblivion's follow and ambush packages) is the player's reference.
fn player_as_reference(target_type: u32, raw: u32) -> (u32, u32) {
    if (target_type, raw) == (1, LEGACY_PLAYER) { (0, LEGACY_PLAYER_REF) } else { (target_type, raw) }
}

fn decode_unions(world: &World, entries: &[Entry]) -> Result<Vec<([u8; 4], Fv)>, ConversionError> {
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        let (len, is_location) = match &e.sig {
            b"PLDT" | b"PLD2" => (12, true),
            b"PTDT" | b"PTD2" => (16, false),
            _ => {
                out.push((e.sig, Fv::of(e)));
                continue;
            }
        };
        let Some(b) = e.raw() else {
            out.push((e.sig, Fv::of(e)));
            continue;
        };
        let lower = String::from_utf8_lossy(&e.sig).to_ascii_lowercase();
        // Old (form version 1) FO3 packages stop PTDT before the trailing unknown float: 12 bytes.
        let short_target = !is_location && b.len() == 12;
        if b.len() != len && !short_target {
            return Err(ConversionError::InvalidData(format!("legacy_pack_{lower}_shape_unverified")));
        }
        let (type_code, raw) = (u32_at(b, 0), u32_at(b, 4));
        let (type_code, raw) = if is_location { (type_code, raw) } else { player_as_reference(type_code, raw) };
        let reference_typed = if is_location { matches!(type_code, 0 | 1 | 4) } else { matches!(type_code, 0 | 1) };
        let implicit = if is_location { matches!(type_code, 2 | 3 | 6 | 7) } else { type_code == 3 };
        if implicit && raw != 0 {
            return Err(ConversionError::InvalidData(format!("legacy_pack_{lower}_implicit_payload_nonzero")));
        }
        let payload = match (reference_typed && raw != 0).then(|| raw_key(world, raw)).flatten() {
            Some(k) => Fv::Fk(k),
            None => Fv::Uint(u64::from(raw)),
        };
        let unknown = (!is_location).then(|| if short_target { 0 } else { u64::from(u32_at(b, 12)) });
        out.push((e.sig, Fv::Union { type_code, payload: Box::new(payload), radius: i64::from(i32_at(b, 8)), unknown }));
    }
    Ok(out)
}

pub fn classify_generic_legacy_package(world: &World, c: &Cand, family: Family) -> Result<(), Vec<String>> {
    let fields = decode_unions(world, &super::fields::view(c)).map_err(|reason| vec![reason.to_string()])?;
    let mut view = PackView::new(world, c.source, eid(c), &[]);
    view.fields = fields;
    match classify_generic(world, &view, family, None, false) {
        Support::Ready(..) => Ok(()),
        Support::Fallback(_, codes) => Err(codes.into_iter().map(str::to_string).collect()),
    }
}

pub fn generic_legacy_package_lowers(world: &World, c: &Cand) -> Result<(), String> {
    decode_unions(world, &super::fields::view(c)).map(drop).map_err(|reason| reason.to_string())
}

enum Support {
    Ready(Proof, Inventory, Vec<&'static str>),
    Fallback(Proof, Vec<&'static str>),
}

/// `silent`: no placed actor that runs it has a greeting to say then.
fn classify_generic(world: &World, view: &PackView, family: Family, at_link: Option<Policy>, silent: bool) -> Support {
    let Ok(inv) = classify_legacy_pack(view, family) else {
        return Support::Fallback(Proof::default_fallback(), vec!["legacy_pack_classification_rejected"]);
    };
    use LegacyPackType as T;
    if family == Family::Oblivion && inv.unions.iter().any(|u| u.union_kind == UnionKind::Location(LocationType::ObjectType)) {
        return Support::Fallback(Proof::fallback(&inv), fallback_warning_codes(&inv, Vec::new()));
    }
    let at_link = at_link.filter(|_| inv.package_type == T::Travel && travels_to_linked_ref(&inv));
    // A Find of a chair sits in it (FO3 CG02ChristineSit), an Oblivion Use Item At a chair reads or works in it.
    if matches!(inv.package_type, T::Travel | T::UseItemAt | T::Find) && (usable_furniture_target(world, &inv).is_some() || at_link == Some(Policy::Sit)) {
        return Support::Ready(Proof::of(&inv, Policy::Sit), inv.clone(), Vec::new());
    }
    if at_link == Some(Policy::UseLinkedRef) {
        return Support::Ready(Proof::of(&inv, Policy::UseLinkedRef), inv.clone(), Vec::new());
    }
    let mut reasons = common_blockers(&inv);
    let finds_player = inv.package_type == T::Find && specific_target(&inv).is_some_and(|t| is_player_reference(&t.payload));
    // Oblivion also sends hunters this way: no actor that runs one has a greeting to say then.
    let hunts_player = finds_player && inv.source == Family::Oblivion && silent;
    let proof = match inv.package_type {
        T::Travel => classify_travel(&inv, &mut reasons),
        T::Patrol => classify_patrol(&inv, &mut reasons),
        T::Dialogue => classify_force_greet(world, &inv, view, &mut reasons),
        // A GECK Find of a non-hostile NPC talks to it, so one aimed at the player greets them.
        T::Find if finds_player && !hunts_player => classify_force_greet(world, &inv, view, &mut reasons),
        // A hunter only has to reach the player, where its combat takes over: FO4's Travel to them ends on arrival, as the Find does.
        T::Find if hunts_player && !has_destination(&inv) => Some(Proof::of(&inv, Policy::Travel)),
        T::Follow | T::Accompany => classify_follow(&inv, view, &mut reasons),
        T::Escort => classify_escort(world, &inv, view, &mut reasons),
        T::Find if finds_a_seat(&inv) => at_location(&inv, Policy::SitFound, &mut reasons),
        T::Sandbox | T::Wander | T::Find => classify_sandbox(&inv, &mut reasons),
        T::UseItemAt if sits_at_location(world, &inv) => classify_sandbox_sit(&inv, &mut reasons),
        T::UseItemAt => classify_activate_or_use_item(world, &inv, &mut reasons),
        T::Eat => at_location(&inv, Policy::Eat, &mut reasons),
        T::Sleep => at_location(&inv, Policy::Sleep, &mut reasons),
        T::Guard | T::Ambush => classify_post(&inv, &mut reasons),
        T::FleeNotCombat => classify_flee(&inv, &mut reasons),
        T::UseWeapon => classify_use_weapon(&inv, view, &mut reasons),
        T::PackageType11 => {
            reasons.push("legacy_pack_family_not_semantically_lowered");
            None
        }
    };
    reasons.sort_unstable();
    reasons.dedup();
    match (proof, reasons.is_empty()) {
        (Some(proof), true) => Support::Ready(proof, inv.clone(), Vec::new()),
        _ if has_destination(&inv) => {
            reasons.push("legacy_pack_lowered_as_travel_to_its_location");
            Support::Ready(Proof::of(&inv, Policy::Travel), inv, reasons)
        }
        _ if walks_to_target(&inv) => {
            reasons.push("legacy_pack_lowered_as_travel_to_its_target");
            Support::Ready(Proof::of(&inv, Policy::Travel), inv, reasons)
        }
        _ => {
            let proof = Proof::fallback(&inv);
            Support::Fallback(proof, fallback_warning_codes(&inv, reasons))
        }
    }
}

/// A legacy Travel, Use Item At or Find whose destination is placed furniture FO4 can use makes the actor use it on
/// arrival. FO4's Travel only walks there, so this needs the Sit procedure.
fn usable_furniture_target(world: &World, inv: &Inventory) -> Option<FormKey> {
    inv.unions.iter().find_map(|u| {
        let Payload::Reference { source_form_key: Some(target), .. } = u.payload else { return None };
        let reference = u.union_kind == UnionKind::Location(LocationType::NearReference) || u.union_kind == UnionKind::Target(TargetType::SpecificReference);
        (reference && matches!(&u.sig, b"PLDT" | b"PTDT") && placed_base_furniture_use(world, target).is_some()).then_some(target)
    })
}

fn travels_to_linked_ref(inv: &Inventory) -> bool {
    destination(inv).is_some_and(|u| u.union_kind == UnionKind::Location(LocationType::NearLinkedReference))
}

fn placed_base_furniture_use(world: &World, target: FormKey) -> Option<FurnitureUse> {
    let (plugin, placed) = read_source(world, target)?;
    placed_furniture_use(world, plugin, placed)
}

/// FO4 also wants an arriving actor within its radius (at least 100) of the target's height, and a wall intercom hangs
/// higher than that above the floor (111 units in FO3, 116 in FNV).
const TALKING_ACTIVATOR_RADIUS: i32 = 128;

fn is_placed_talking_activator(world: &World, target: FormKey) -> bool {
    read_source(world, target).is_some_and(|(plugin, placed)| {
        placed.sig == *b"REFR" && placed.first(b"NAME").filter(|b| b.len() == 4).and_then(|b| read_raw(world, plugin, u32_at(b, 0))).is_some_and(|(_, base)| base.sig == *b"TACT")
    })
}

fn read_source(world: &World, key: FormKey) -> Option<(&Plugin, Rec)> {
    let name = world.names.name(key.plugin);
    let plugin = source_plugins(world).find(|p| p.name.eq_ignore_ascii_case(name))?;
    Some((plugin, plugin.read((plugin.own_index() << 24) | key.local)?))
}

fn placed_furniture_use(world: &World, plugin: &Plugin, placed: Rec) -> Option<FurnitureUse> {
    if placed.sig != *b"REFR" {
        return None;
    }
    let (_, base) = read_raw(world, plugin, u32_at(placed.first(b"NAME").filter(|b| b.len() == 4)?, 0))?;
    if base.sig != *b"FURN" {
        return None;
    }
    let text = |sig: &[u8; 4]| base.first(sig).map_or(String::new(), zstring);
    legacy_furniture_use(world, &text(b"EDID"), base.first(b"MNAM").filter(|b| b.len() == 4).map_or(0, |b| u32_at(b, 0)), &text(b"MODL"))
}

fn source_plugins(world: &World) -> impl Iterator<Item = &Plugin> {
    std::iter::once(&*world.source).chain(world.source_masters.iter().map(|p| &**p))
}

/// A raw FormID stored in `plugin`, read from the source plugin that owns it (a DLC or merged form can live in a master).
fn read_raw<'w>(world: &'w World, plugin: &'w Plugin, raw: u32) -> Option<(&'w Plugin, Rec)> {
    let Some(master) = plugin.masters.get((raw >> 24) as usize) else { return plugin.read(raw).map(|r| (plugin, r)) };
    let owner = source_plugins(world).find(|p| p.name.eq_ignore_ascii_case(master))?;
    owner.read((owner.own_index() << 24) | (raw & 0x00FF_FFFF)).map(|r| (owner, r))
}

fn raw_key_in(world: &World, plugin: &Plugin, raw: u32) -> Option<FormKey> {
    let local = raw & 0x00FF_FFFF;
    let name = plugin.masters.get((raw >> 24) as usize).unwrap_or(&plugin.name);
    (local != 0).then_some(FormKey { plugin: world.names.get(name)?, local })
}

/// The packages' placed runners. `sits`: Travels to a linked reference where every runner links furniture FO4 can use;
/// `uses`: where only some do. `runners` counts each package's placed actors and names the first. `greeted` (Oblivion):
/// packages a placed runner with a greeting of its own runs while it has one to say.
#[derive(Debug, Default)]
pub struct PlacedRunners {
    sits: FxHashSet<FormKey>,
    uses: FxHashSet<FormKey>,
    runners: FxHashMap<FormKey, (usize, String)>,
    greeted: FxHashSet<FormKey>,
}

pub fn placed_runners(world: &World) -> PlacedRunners {
    const DELETED: u32 = 0x20;
    let mut packages_of: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
    let (mut furniture, mut idle_marker, mut other) = (FxHashSet::default(), FxHashSet::default(), FxHashSet::default());
    let mut runners: FxHashMap<FormKey, (usize, String)> = FxHashMap::default();
    let greetings = if Family::of(world) == Some(Family::Oblivion) { own_greetings(world) } else { FxHashMap::default() };
    let mut package_stages: FxHashMap<FormKey, Stages> = FxHashMap::default();
    let mut greeted = FxHashSet::default();
    for plugin in source_plugins(world) {
        for sig in [b"ACHR", b"ACRE"] {
            for &id in plugin.form_ids(sig) {
                let Some(actor) = plugin.read(id) else { continue };
                let Some(raw_base) = actor.first(b"NAME").filter(|b| b.len() == 4).map(|b| u32_at(b, 0)) else { continue };
                let Some(base) = raw_key_in(world, plugin, raw_base) else { continue };
                let packages = packages_of.entry(base).or_insert_with(|| {
                    let mut out = Vec::new();
                    actor_packages(world, plugin, raw_base, 0, &mut out);
                    out.sort_unstable();
                    out.dedup();
                    out
                });
                if actor.flags & DELETED == 0 {
                    for &package in packages.iter() {
                        runners.entry(package).or_insert_with(|| (0, actor.first(b"EDID").map_or_else(|| format!("{id:08X}"), zstring))).0 += 1;
                    }
                    if let Some(said) = greetings.get(&base) {
                        for &package in packages.iter() {
                            let during = package_stages.entry(package).or_insert_with(|| {
                                read_source(world, package).map_or_else(Stages::default, |(owner, pack)| stages(world, owner, &condition_rows(&pack)))
                            });
                            if greets_during(said, during) {
                                greeted.insert(package);
                            }
                        }
                    }
                }
                if sig == b"ACRE" {
                    continue;
                }
                // FNV/FO3 XLKR is the reference alone; a keyworded link ends with it too.
                let link = actor.first(b"XLKR").filter(|b| b.len() >= 4).and_then(|b| read_raw(world, plugin, u32_at(b, b.len() - 4)));
                let found = match link {
                    Some((owner, placed)) if placed_furniture_use(world, owner, placed.clone()).is_some() => &mut furniture,
                    Some((owner, placed)) if placed_base_sig(world, owner, &placed) == Some(*b"IDLM") => &mut idle_marker,
                    _ => &mut other,
                };
                found.extend(packages.iter().copied());
            }
        }
    }
    let sits: FxHashSet<FormKey> = furniture.iter().filter(|p| !idle_marker.contains(p) && !other.contains(p)).copied().collect();
    let uses = furniture.union(&idle_marker).filter(|p| !sits.contains(p)).copied().collect();
    PlacedRunners { sits, uses, runners, greeted }
}

fn own_greetings(world: &World) -> FxHashMap<FormKey, Vec<Greeting>> {
    const GET_IS_ID: u32 = 72;
    let mut out: FxHashMap<FormKey, Vec<Greeting>> = FxHashMap::default();
    for plugin in source_plugins(world) {
        for &id in plugin.form_ids(b"INFO") {
            let topic = plugin.group_path(id).iter().rev().find(|g| g.kind == 7).map(|g| u32::from_le_bytes(g.label));
            if topic.is_none_or(|t| t & 0x00FF_FFFF != LEGACY_GREETING_TOPIC) {
                continue;
            }
            let Some(info) = plugin.read(id) else { continue };
            let rows = condition_rows(&info);
            for row in &rows {
                // Equal (top bits 0) and on the speaker; a greeting may also ask `GetIsID Player` of its target (0x02).
                let on_speaker = row[0] & 0xE2 == 0 && f32::from_le_bytes(row[4..8].try_into().unwrap()) == 1.0;
                if let Some(speaker) = raw_key_in(world, plugin, u32_at(row, 12)).filter(|_| on_speaker && u32_at(row, 8) == GET_IS_ID) {
                    let quest = info.first(b"QSTI").filter(|q| q.len() == 4).and_then(|q| raw_key_in(world, plugin, u32_at(q, 0)));
                    out.entry(speaker).or_default().push((quest, stages(world, plugin, &rows).windows));
                }
            }
        }
    }
    out
}

fn condition_rows(rec: &Rec) -> Vec<&[u8]> {
    rec.subs.iter().filter(|s| s.sig == *b"CTDA" && s.data.len() >= 16).map(|s| s.data.as_slice()).collect()
}

type StageWindows = Vec<(FormKey, i32, i32)>;
type Greeting = (Option<FormKey>, StageWindows);

#[derive(Default)]
struct Stages {
    quests: Vec<FormKey>,
    windows: StageWindows,
}

fn stages(world: &World, plugin: &Plugin, rows: &[&[u8]]) -> Stages {
    const GET_STAGE: u32 = 58;
    let mut out = Stages::default();
    for (i, row) in rows.iter().enumerate() {
        let function = u32_at(row, 8);
        let Some(quest) = raw_key_in(world, plugin, u32_at(row, 12)).filter(|_| matches!(function, 56 | GET_STAGE | 59 | 79)) else { continue };
        if !out.quests.contains(&quest) {
            out.quests.push(quest);
        }
        // An OR-ed pair (0x01 on its first row) or a global comparand (0x04) bounds nothing for certain.
        let or = row[0] & 1 != 0 || i > 0 && rows[i - 1][0] & 1 != 0;
        if or || row[0] & 4 != 0 || function != GET_STAGE {
            continue;
        }
        let v = f32::from_le_bytes(row[4..8].try_into().unwrap());
        let (lo, hi) = match row[0] >> 5 {
            0 => (v.ceil() as i32, v.floor() as i32),
            2 => ((v.floor() as i32).saturating_add(1), i32::MAX),
            3 => (v.ceil() as i32, i32::MAX),
            4 => (i32::MIN, (v.ceil() as i32).saturating_sub(1)),
            5 => (i32::MIN, v.floor() as i32),
            _ => continue,
        };
        match out.windows.iter_mut().find(|w| w.0 == quest) {
            Some(w) => (w.1, w.2) = (w.1.max(lo), w.2.min(hi)),
            None => out.windows.push((quest, lo, hi)),
        }
    }
    out
}

fn greets_during(greetings: &[Greeting], package: &Stages) -> bool {
    let fits = |(_, g): &&Greeting| g.iter().all(|w| package.windows.iter().filter(|p| p.0 == w.0).all(|p| w.1.max(p.1) <= w.2.min(p.2)));
    let mut own = greetings.iter().filter(|(quest, _)| quest.is_some_and(|q| package.quests.contains(&q))).peekable();
    if own.peek().is_none() {
        return greetings.iter().any(|g| fits(&g));
    }
    own.any(|g| fits(&g))
}

fn actor_packages(world: &World, plugin: &Plugin, raw: u32, depth: u8, out: &mut Vec<FormKey>) {
    let Some((owner, base)) = read_raw(world, plugin, raw).filter(|_| depth < 8) else { return };
    match &base.sig {
        b"NPC_" | b"CREA" => {
            let inherits = base.first(b"ACBS").filter(|b| b.len() >= 24).is_some_and(|b| u16::from_le_bytes([b[22], b[23]]) & 0x20 != 0);
            match base.first(b"TPLT").filter(|b| b.len() == 4 && inherits) {
                Some(template) => actor_packages(world, owner, u32_at(template, 0), depth + 1, out),
                None => out.extend(base.subs.iter().filter(|s| s.sig == *b"PKID" && s.data.len() == 4).filter_map(|s| raw_key_in(world, owner, u32_at(&s.data, 0)))),
            }
        }
        b"LVLN" | b"LVLC" => {
            for entry in base.subs.iter().filter(|s| s.sig == *b"LVLO" && s.data.len() >= 8) {
                actor_packages(world, owner, u32_at(&entry.data, 4), depth + 1, out);
            }
        }
        _ => {}
    }
}

fn placed_base_sig(world: &World, plugin: &Plugin, placed: &Rec) -> Option<[u8; 4]> {
    let raw = u32_at(placed.first(b"NAME").filter(|b| b.len() == 4)?, 0);
    read_raw(world, plugin, raw).map(|(_, base)| base.sig)
}

fn common_blockers(inv: &Inventory) -> Vec<&'static str> {
    let mut r = Vec::new();
    if !valid_schedule(inv) {
        r.push("legacy_pack_schedule_not_target_valid");
    }
    r
}

fn valid_schedule(inv: &Inventory) -> bool {
    let s = &inv.schedule;
    (-1..=11).contains(&s.month) && (-1..=10).contains(&s.day_of_week) && (0..=31).contains(&s.date) && (-1..=23).contains(&s.hour) && s.duration_hours >= 0
}

fn fallback_warning_codes(inv: &Inventory, mut w: Vec<&'static str>) -> Vec<&'static str> {
    w.push(FALLBACK_TYPE_WARNINGS[usize::from(inv.package_type_code)]);
    if !inv.unions.is_empty() {
        w.push("legacy_pack_location_or_target_input_omitted");
    }
    if inv.unions.iter().any(|u| u.payload == Payload::Reference { present: true, source_form_key: None }) {
        w.push("legacy_pack_unresolved_location_or_target_omitted");
    }
    if !valid_schedule(inv) {
        w.push("legacy_pack_invalid_schedule_normalized");
    }
    w.sort_unstable();
    w.dedup();
    w
}

fn location_payload_is_exact(t: LocationType, payload: &Payload) -> bool {
    use LocationType::*;
    match t {
        NearReference | InCell | ObjectId => resolved_reference(payload),
        ObjectType => matches!(payload, Payload::ObjectType { .. }),
        _ => matches!(payload, Payload::Implicit),
    }
}

fn resolved_reference(payload: &Payload) -> bool {
    matches!(payload, Payload::Reference { present: true, source_form_key: Some(_) })
}

fn is_player_reference(payload: &Payload) -> bool {
    matches!(payload, Payload::Reference { present: true, source_form_key: Some(k) } if k.local == LEGACY_PLAYER_REF)
}

fn unique_union<'a>(inv: &'a Inventory, sig: &[u8; 4]) -> Option<&'a Union> {
    let mut all = inv.unions.iter().filter(|u| u.sig == *sig);
    let first = all.next()?;
    all.next().is_none().then_some(first)
}

fn has_exact_type_specific(inv: &Inventory, sig: &[u8; 4], size: usize) -> bool {
    inv.type_specific.iter().any(|t| t.sig == *sig && t.count == 1 && t.observed_sizes == [size])
}

fn unique_bytes<'a>(view: &'a PackView, sig: &[u8; 4]) -> Option<&'a [u8]> {
    let mut all = view.fields.iter().filter(|(s, _)| s == sig);
    let (_, v) = all.next()?;
    if all.next().is_some() {
        return None;
    }
    v.bytes()
}

fn unique_number(view: &PackView, sig: &[u8; 4]) -> Option<f32> {
    let mut all = view.fields.iter().filter(|(s, _)| s == sig);
    let (_, value) = all.next()?;
    if all.next().is_some() {
        return None;
    }
    match value {
        Fv::Float(v) => Some(*v).filter(|v| v.is_finite()),
        Fv::Uint(v) => Some(*v as f32),
        Fv::Int(v) => Some(*v as f32),
        Fv::Bytes(b) if b.len() == 4 => Some(f32::from_le_bytes(b.as_slice().try_into().ok()?)).filter(|v| v.is_finite()),
        _ => None,
    }
}

fn destination(inv: &Inventory) -> Option<&Union> {
    let location = unique_union(inv, b"PLDT")?;
    let UnionKind::Location(t) = location.union_kind else { return None };
    (location_payload_is_exact(t, &location.payload) && location.radius_or_distance >= 0).then_some(location)
}

fn has_destination(inv: &Inventory) -> bool {
    destination(inv).is_some()
}

/// A Dialogue's Location 2 (`PLD2`, which FNV/FO3 store twice): where its target must be before the actor starts the
/// dialogue. A radius-0 area around a reference is left out: nothing says how big the engine makes it.
fn trigger_area(inv: &Inventory) -> Option<&Union> {
    let mut all = inv.unions.iter().filter(|u| u.sig == *b"PLD2");
    let first = all.next()?;
    let UnionKind::Location(t) = first.union_kind else { return None };
    let sized = t == LocationType::InCell || first.radius_or_distance > 0;
    (sized && location_payload_is_exact(t, &first.payload) && all.all(|u| u == first)).then_some(first)
}

fn specific_target(inv: &Inventory) -> Option<&Union> {
    unique_union(inv, b"PTDT").filter(|t| t.union_kind == UnionKind::Target(TargetType::SpecificReference) && resolved_reference(&t.payload))
}

fn travel_target(inv: &Inventory) -> Option<&Union> {
    specific_target(inv).or_else(|| unique_union(inv, b"PTDT").filter(|t| t.union_kind == UnionKind::Target(TargetType::LinkedReference)))
}

/// The player is left out: a Travel can only tail them, and the packages that would get one here are greetings it
/// cannot start.
fn walks_to_target(inv: &Inventory) -> bool {
    travel_target(inv).is_some_and(|t| !is_player_reference(&t.payload))
}

/// A location package with no legacy target of its own; one with no location keeps to the actor's editor location.
fn at_location(inv: &Inventory, policy: Policy, r: &mut Vec<&'static str>) -> Option<Proof> {
    if has_destination(inv) || !inv.unions.iter().any(|u| u.sig == *b"PLDT") {
        return Some(Proof::of(inv, policy));
    }
    r.push("legacy_pack_requires_a_location");
    None
}

/// Guard and Ambush travel to their location, or to their target when they have none. FO4's HoldPosition templates do
/// nothing out of combat, so they cannot be a post.
fn classify_post(inv: &Inventory, r: &mut Vec<&'static str>) -> Option<Proof> {
    let ambush = inv.package_type == LegacyPackType::Ambush;
    if has_destination(inv) || if ambush { walks_to_target(inv) } else { travel_target(inv).is_some() } {
        let mut proof = Proof::of(inv, Policy::Travel);
        if ambush && inv.pkdt.type_specific_flags & LEGACY_AMBUSH_HIDE != 0 {
            proof.general_flags |= ALWAYS_SNEAK;
        }
        return Some(proof);
    }
    r.push("legacy_pack_requires_a_location");
    None
}

fn classify_flee(inv: &Inventory, r: &mut Vec<&'static str>) -> Option<Proof> {
    if has_destination(inv) {
        let mut proof = Proof::of(inv, Policy::Travel);
        proof.general_flags |= LEGACY_ALWAYS_RUN;
        return Some(proof);
    }
    if specific_target(inv).is_some() {
        return Some(Proof::of(inv, Policy::FleeFrom));
    }
    r.push("legacy_pack_flee_requires_location_or_target");
    None
}

fn classify_use_weapon(inv: &Inventory, view: &PackView, r: &mut Vec<&'static str>) -> Option<Proof> {
    let target = unique_union(inv, b"PTD2").filter(|t| matches!(t.union_kind, UnionKind::Target(TargetType::SpecificReference | TargetType::LinkedReference)));
    if target.is_none() || unique_union(inv, b"PTDT").is_none() || unique_bytes(view, b"PKW3").is_none_or(|b| b.len() != 24) {
        r.push("legacy_pack_use_weapon_requires_weapon_target_and_pkw3");
        return None;
    }
    Some(Proof::of(inv, Policy::UseWeapon))
}

/// Use Item At aimed at furniture by type or base form: FO4 Sandbox limited to sitting at that location. Most of Oblivion's
/// base forms are the tools an idle holds (a rake, a book): those travel to the spot.
fn sits_at_location(world: &World, inv: &Inventory) -> bool {
    let tes4 = inv.source == Family::Oblivion;
    has_destination(inv) && unique_union(inv, b"PTDT").is_some_and(|t| match t.payload {
        Payload::ObjectType { value } => value == if tes4 { TES4_OBJECT_TYPE_FURNITURE } else { LEGACY_OBJECT_TYPE_FURNITURE },
        Payload::Reference { source_form_key, .. } if t.union_kind == UnionKind::Target(TargetType::ObjectId) => !tes4 || source_form_key.and_then(|k| read_source(world, k)).is_some_and(|(_, base)| base.sig == *b"FURN"),
        _ => false,
    })
}

fn finds_a_seat(inv: &Inventory) -> bool {
    has_destination(inv) && unique_union(inv, b"PTDT").is_some_and(|t| matches!(t.payload, Payload::ObjectType { value: LEGACY_OBJECT_TYPE_FURNITURE }))
}

fn classify_travel(inv: &Inventory, r: &mut Vec<&'static str>) -> Option<Proof> {
    let [location] = inv.unions.as_slice() else {
        r.push("legacy_pack_travel_requires_one_location");
        return None;
    };
    if location.sig != *b"PLDT" || !inv.type_specific.is_empty() {
        r.push("legacy_pack_travel_shape_unverified");
    }
    if location.radius_or_distance < 0 || location.trailing_unknown_nonzero {
        r.push("legacy_pack_travel_location_not_target_valid");
    }
    let UnionKind::Location(t) = location.union_kind else {
        r.push("legacy_pack_travel_requires_location_union");
        return None;
    };
    if !location_payload_is_exact(t, &location.payload) {
        r.push("legacy_pack_travel_location_payload_unverified");
    }
    Some(Proof::of(inv, Policy::Travel))
}

fn classify_patrol(inv: &Inventory, r: &mut Vec<&'static str>) -> Option<Proof> {
    let [location] = inv.unions.as_slice() else {
        r.push("legacy_pack_patrol_requires_one_path_start");
        return None;
    };
    let near_reference = location.union_kind == UnionKind::Location(LocationType::NearReference) && resolved_reference(&location.payload);
    let exact_path = location.sig == *b"PLDT"
        && (near_reference || patrol_starts_at_linked_ref(location))
        && location.radius_or_distance >= 0
        && !location.trailing_unknown_nonzero;
    if !exact_path {
        r.push("legacy_pack_patrol_path_start_unverified");
    }
    let exact_type_specific = inv.type_specific.len() == 1 && inv.type_specific[0].sig == *b"PKPT" && inv.type_specific[0].count == 1 && matches!(inv.type_specific[0].observed_sizes.as_slice(), [1 | 2]);
    let Some(patrol) = inv.patrol_data.as_ref() else {
        r.push("legacy_pack_patrol_data_missing");
        return None;
    };
    if !exact_type_specific || patrol.unused_byte_nonzero {
        r.push("legacy_pack_patrol_data_unverified");
    }
    Some(Proof::of(inv, Policy::Patrol))
}

fn classify_force_greet(world: &World, inv: &Inventory, view: &PackView, r: &mut Vec<&'static str>) -> Option<Proof> {
    let Some(target) = unique_union(inv, b"PTDT") else {
        r.push("legacy_pack_force_greet_requires_one_target");
        return None;
    };
    if target.union_kind != UnionKind::Target(TargetType::SpecificReference) || !is_player_reference(&target.payload) || target.radius_or_distance < 0 || target.trailing_unknown_nonzero {
        r.push("legacy_pack_force_greet_target_not_exact_player_reference");
    }
    let Some(raw_topic) = greet_topic(inv, view) else {
        r.push("legacy_pack_force_greet_pkdd_not_bytes");
        return None;
    };
    if raw_topic != 0 && raw_key(world, raw_topic).is_none() {
        r.push("legacy_pack_force_greet_topic_unresolved");
    }
    // Without a trigger area the actor leaves the seat for the player anyway.
    let seated = !says_to(inv, view) && trigger_area(inv).is_some() && usable_furniture_target(world, inv).is_some();
    Some(Proof::of(inv, if seated { Policy::GreetFromSeat } else { Policy::DialogueForceGreet }))
}

/// Say To is the dialogue type at +16: FO3's 12- and 16-byte PKDDs stop before it, and a Find's PKDD is a leftover.
fn says_to(inv: &Inventory, view: &PackView) -> bool {
    inv.package_type != LegacyPackType::Find && unique_bytes(view, b"PKDD").is_some_and(|pkdd| pkdd.len() >= 20 && u32_at(pkdd, 16) == 1)
}

/// FO3 writes PKDD in 12, 16, 20 or 24 bytes, the topic always at +4. A Find says the greeting: a PKDD it carries is
/// left over from a Dialogue.
fn greet_topic(inv: &Inventory, view: &PackView) -> Option<u32> {
    if inv.package_type == LegacyPackType::Find {
        return Some(0);
    }
    unique_bytes(view, b"PKDD").map(|pkdd| u32_at(pkdd, 4))
}

fn classify_follow(inv: &Inventory, view: &PackView, r: &mut Vec<&'static str>) -> Option<Proof> {
    let Some(target) = unique_union(inv, b"PTDT") else {
        r.push("legacy_pack_follow_requires_one_target");
        return None;
    };
    if !follows_a_reference(target) || target.radius_or_distance < 0 || target.trailing_unknown_nonzero {
        r.push("legacy_pack_follow_target_shape_unverified");
    }
    // Accompany and Oblivion's Follow carry no PKFD: their Target distance is all there is.
    if inv.package_type == LegacyPackType::Follow && inv.source != Family::Oblivion && unique_number(view, b"PKFD").is_none_or(|end| end < 0.0) {
        r.push("legacy_pack_follow_pkfd_not_finite");
    }
    Some(Proof::of(inv, Policy::Follow))
}

fn follows_a_reference(target: &Union) -> bool {
    match target.union_kind {
        UnionKind::Target(TargetType::SpecificReference | TargetType::ObjectId) => resolved_reference(&target.payload),
        UnionKind::Target(TargetType::LinkedReference) => true,
        _ => false,
    }
}

fn patrol_starts_at_linked_ref(location: &Union) -> bool {
    matches!(location.union_kind, UnionKind::Location(LocationType::NearLinkedReference | LocationType::NearEditorLocation | LocationType::NearCurrentLocation))
}

fn classify_escort(world: &World, inv: &Inventory, view: &PackView, r: &mut Vec<&'static str>) -> Option<Proof> {
    let Some(location) = unique_union(inv, b"PLDT") else {
        r.push("legacy_pack_escort_requires_one_destination");
        return None;
    };
    let Some(target) = unique_union(inv, b"PTDT") else {
        r.push("legacy_pack_escort_requires_one_target");
        return None;
    };
    let exact_destination = match location.union_kind {
        UnionKind::Location(t) => location_payload_is_exact(t, &location.payload),
        UnionKind::Target(_) => false,
    };
    if inv.unions.len() != 2 || !exact_destination || location.radius_or_distance < 0 || location.trailing_unknown_nonzero {
        r.push("legacy_pack_escort_destination_shape_unverified");
    }
    if target.union_kind != UnionKind::Target(TargetType::SpecificReference) || !resolved_reference(&target.payload) || target.trailing_unknown_nonzero {
        r.push("legacy_pack_escort_target_shape_unverified");
    }
    // Oblivion's Escort also carries an item to a place, which stays a Travel, and keeps its distance in the target.
    if inv.source == Family::Oblivion {
        let actor = target_reference(&target.payload, "escort_target").ok().and_then(|k| read_source(world, k)).is_some_and(|(_, placed)| placed.sig != *b"REFR");
        if !actor && !is_player_reference(&target.payload) {
            r.push("legacy_pack_escort_target_shape_unverified");
        }
        return Some(Proof::of(inv, Policy::Escort));
    }
    if !has_exact_type_specific(inv, b"PKE2", 4) {
        r.push("legacy_pack_escort_requires_one_pke2_4");
        return None;
    }
    let Some(distance) = unique_number(view, b"PKE2") else {
        r.push("legacy_pack_escort_distance_not_a_number");
        return None;
    };
    if distance < 0.0 || distance > i32::MAX as f32 {
        r.push("legacy_pack_escort_distance_not_target_valid");
    }
    Some(Proof::of(inv, Policy::Escort))
}

fn classify_sandbox(inv: &Inventory, r: &mut Vec<&'static str>) -> Option<Proof> {
    let Some(location) = unique_union(inv, b"PLDT") else {
        r.push("legacy_pack_sandbox_requires_one_location");
        return None;
    };
    let UnionKind::Location(t) = location.union_kind else {
        r.push("legacy_pack_sandbox_requires_location_union");
        return None;
    };
    // Type-specific data here is another type's leftover (a Sandbox keeping a Dialogue's PKDD): the procedure reads none.
    if !location_payload_is_exact(t, &location.payload) || location.radius_or_distance < 0 || location.trailing_unknown_nonzero {
        r.push("legacy_pack_sandbox_shape_unverified");
    }
    Some(Proof::of(inv, Policy::Sandbox))
}

fn classify_sandbox_sit(inv: &Inventory, r: &mut Vec<&'static str>) -> Option<Proof> {
    let Some(location) = destination(inv) else {
        r.push("legacy_pack_sandbox_requires_one_location");
        return None;
    };
    if location.trailing_unknown_nonzero {
        r.push("legacy_pack_sandbox_shape_unverified");
    }
    Some(Proof::of(inv, Policy::Sandbox))
}

fn classify_activate_or_use_item(world: &World, inv: &Inventory, r: &mut Vec<&'static str>) -> Option<Proof> {
    let Some(target) = unique_union(inv, b"PTDT") else {
        r.push("legacy_pack_activate_use_item_requires_one_target");
        return None;
    };
    // Oblivion's Use Item At uses its target once at count 0.
    let least = i32::from(inv.source != Family::Oblivion);
    if target.union_kind != UnionKind::Target(TargetType::SpecificReference) || !resolved_reference(&target.payload) || target.radius_or_distance < least || target.trailing_unknown_nonzero {
        r.push("legacy_pack_activate_use_item_target_shape_unverified");
    }
    // A book or a marker cannot be activated from where it lies: the actor goes there.
    let usable = |k: FormKey| read_source(world, k).and_then(|(plugin, placed)| placed_base_sig(world, plugin, &placed)).is_some_and(|sig| matches!(&sig, b"ACTI" | b"DOOR" | b"CONT" | b"FURN"));
    if inv.source == Family::Oblivion && !target_reference(&target.payload, "activate_target").is_ok_and(usable) {
        r.push("legacy_pack_activate_target_not_usable");
    }
    let use_item = has_exact_type_specific(inv, b"PUID", 0);
    let exact = if use_item { inv.type_specific.len() == 1 } else { inv.type_specific.is_empty() };
    if !exact {
        r.push("legacy_pack_activate_use_item_type_specific_shape_unverified");
    }
    if use_item && target.radius_or_distance != 1 {
        r.push("legacy_pack_use_item_requires_single_activation");
    }
    Some(Proof::of(inv, if use_item { Policy::UseItem } else { Policy::Activate }))
}

struct Out<'w> {
    world: &'w World,
    out: Vec<Entry>,
}

impl Out<'_> {
    fn s(&mut self, sig: &[u8; 4], text: &str) {
        self.out.push(Entry::str(sig, text));
    }

    fn b(&mut self, sig: &[u8; 4], bytes: &[u8]) {
        self.out.push(Entry::bytes(sig, bytes));
    }

    fn bool(&mut self, v: bool) {
        self.s(b"ANAM", "Bool");
        self.out.push(Entry { sig: *b"CNAM", data: vec![u8::from(v)], kind: Kind::Bool, sites: Vec::new() });
    }

    fn float(&mut self, v: f32) {
        self.s(b"ANAM", "Float");
        self.cnam_float(v);
    }

    fn cnam_float(&mut self, v: f32) {
        self.out.push(Entry { sig: *b"CNAM", data: v.to_le_bytes().to_vec(), kind: Kind::Float, sites: Vec::new() });
    }

    fn int(&mut self, v: i32) {
        self.s(b"ANAM", "Int");
        self.out.push(Entry { sig: *b"CNAM", data: v.to_le_bytes().to_vec(), kind: Kind::Int(4), sites: Vec::new() });
    }

    fn fit(&mut self, sig: &[u8; 4], row: &[(&str, N)]) {
        self.out.push(fit(self.world, b"PACK", sig, row));
    }

    fn counter(&mut self, count: u32, template: u32, version: u32) {
        self.counter_of(count, key(self.world, FO4_MASTER, template), version);
    }

    fn counter_of(&mut self, count: u32, template: FormKey, version: u32) {
        self.fit(b"PKCU", &[("data_input_count", u32v(count)), ("package_template", N::Fk(template)), ("version_counter_autoincremented", u32v(version))]);
    }

    fn engine_ref(&self, target: FormKey) -> FormKey {
        if target.local == 0x14 { key(self.world, FO4_MASTER, 0x14) } else { target }
    }

    fn location(&mut self, location_type: i64, payload: N, radius: i32) {
        let payload = match payload {
            N::Fk(k) => N::Fk(self.engine_ref(k)),
            other => other,
        };
        self.fit(b"PLDT", &[("type", N::Int(location_type)), ("location_value", payload), ("radius", N::Int(i64::from(radius))), ("collection_index", u32v(0))]);
    }

    fn single_ref(&mut self, target: FormKey, distance: i32) {
        let target = self.engine_ref(target);
        self.fit(b"PTDA", &[("target_data_type", N::Int(0)), ("target_data_target", N::Fk(target)), ("target_data_count_distance", N::Int(i64::from(distance)))]);
    }

    fn linked_ref(&mut self) {
        self.fit(b"PTDA", &[("target_data_type", N::Int(3)), ("target_data_target", u32v(0)), ("target_data_count_distance", N::Int(0))]);
    }

    fn actor_target(&mut self, target: &Union) -> Result<(), ConversionError> {
        match target.union_kind {
            UnionKind::Target(TargetType::LinkedReference) => self.linked_ref(),
            UnionKind::Target(TargetType::ObjectId) => {
                let base = target_reference(&target.payload, "actor_target")?;
                self.fit(b"PTDA", &[("target_data_type", N::Int(1)), ("target_data_target", N::Fk(base)), ("target_data_count_distance", N::Int(0))]);
            }
            _ => self.single_ref(target_reference(&target.payload, "actor_target")?, 0),
        }
        Ok(())
    }

    fn selector(&mut self, object_type: u32) {
        self.fit(b"PTDA", &[("target_data_type", N::Int(2)), ("target_data_target", u32v(object_type)), ("target_data_count_distance", N::Int(0))]);
    }

    fn unam(&mut self, indices: &[u8], xnam: u8) {
        for &i in indices {
            self.b(b"UNAM", &[i]);
        }
        self.b(b"XNAM", &[xnam]);
        for marker in [b"POBA", b"POEA", b"POCA"] {
            self.out.push(Entry { sig: *marker, data: Vec::new(), kind: Kind::None, sites: Vec::new() });
            self.b(b"INAM", &[0; 4]);
            self.b(b"PDTO", &[0; 8]);
        }
    }

    fn run_target_rows_on(&mut self, run_on: u32, reference: u32, family: Family) {
        if family == Family::Oblivion {
            // A TES4 row has no run-on slot: the widened row holds it for `conditions::tes4_as_fnv_row`.
            for row in self.out.iter_mut().filter(|e| e.is(b"CTDA") && e.raw().is_some_and(|b| b[0] & super::conditions::TES4_RUN_ON_TARGET != 0)) {
                row.data.resize(super::conditions::LEGACY_CTDA_LEN, 0);
                row.data[20..24].copy_from_slice(&run_on.to_le_bytes());
                row.data[24..28].copy_from_slice(&reference.to_le_bytes());
            }
            return;
        }
        for row in self.out.iter_mut().filter(|e| e.is(b"CTDA") && e.raw().is_some_and(|b| b.len() >= 28 && u32_at(b, 20) == RUN_ON_TARGET)) {
            row.data[20..24].copy_from_slice(&run_on.to_le_bytes());
            row.data[24..28].copy_from_slice(&reference.to_le_bytes());
        }
    }

    fn fallback_travel(&mut self) {
        self.counter(4, FO4_TRAVEL_TEMPLATE_LOCAL, 1);
        self.s(b"ANAM", "Location");
        self.fit(b"PLDT", &[("type", N::Int(2)), ("location_value", u32v(0)), ("radius", N::Int(0)), ("collection_index", u32v(0))]);
        for _ in 0..3 {
            self.bool(false);
        }
        self.unam(&[1, 3, 5, 7], 0x08);
    }

    fn travel(&mut self, inv: &Inventory) -> Result<(), ConversionError> {
        self.counter(4, FO4_TRAVEL_TEMPLATE_LOCAL, 1);
        self.s(b"ANAM", "Location");
        let radius = match (destination(inv), travel_target(inv)) {
            (Some(location), _) => {
                self.location_union(location)?;
                location.radius_or_distance
            }
            (None, Some(target)) => {
                let mut radius = target.radius_or_distance.max(0);
                if let Payload::Reference { source_form_key: Some(reference), .. } = target.payload {
                    if is_placed_talking_activator(self.world, reference) {
                        radius = radius.max(TALKING_ACTIVATOR_RADIUS);
                    }
                }
                match target.union_kind {
                    UnionKind::Target(TargetType::LinkedReference) => self.location(i64::from(LocationType::NearLinkedReference.code()), NULL, radius),
                    _ => self.location(0, N::Fk(target_reference(&target.payload, "travel_target")?), radius),
                }
                radius
            }
            (None, None) => return Err(ConversionError::InvalidData("legacy_pack_travel_requires_one_location".into())),
        };
        // Prefer Preferred Path, Use Soft Radius, Ignore Marker Orientation. FNV/FO3 count a Travel done anywhere inside its
        // radius; without the soft radius FO4 wants the exact spot. The marker's heading counts: Andy cuts FO3's birthday cake
        // from an end script, facing whatever way his walk left him.
        for v in [false, radius > 0, false] {
            self.bool(v);
        }
        self.unam(&[1, 3, 5, 7], 0x08);
        Ok(())
    }

    fn patrol(&mut self, inv: &Inventory) -> Result<(), ConversionError> {
        let location = &inv.unions[0];
        let repeatable = inv.patrol_data.as_ref().ok_or(ConversionError::Missing("legacy_pack_patrol_data_missing".into()))?.repeatable;
        self.counter(7, FO4_PATROL_TEMPLATE_LOCAL, 2);
        self.s(b"ANAM", "SingleRef");
        match location.payload {
            Payload::Reference { source_form_key: Some(path_start), .. } => self.single_ref(path_start, 0),
            _ if patrol_starts_at_linked_ref(location) => self.linked_ref(),
            _ => return Err(ConversionError::InvalidData("legacy_pack_patrol_path_start_unverified".into())),
        }
        self.float(location.radius_or_distance as f32);
        // Start At Nearest, repeatable patrols only: FO4 otherwise starts every run at the path start (PatrolActorPackageData::Init).
        // A one-shot patrol must restart from its path start, or an actor that ends at the nearest point never leaves it.
        for v in [repeatable, repeatable, false, false] {
            self.bool(v);
        }
        self.float(0.0);
        self.unam(&[0, 1, 2, 4, 6, 8, 10], 0x0B);
        Ok(())
    }

    fn force_greet(&mut self, inv: &Inventory, view: &PackView) -> Result<(), ConversionError> {
        let target = unique_union(inv, b"PTDT").ok_or(ConversionError::InvalidData("legacy_pack_force_greet_requires_one_target".into()))?;
        let distance = target.radius_or_distance;
        let target = target_reference(&target.payload, "force_greet_target")?;
        let wait_at = unique_union(inv, b"PLDT");
        let own_template = match (wait_at, trigger_area(inv)) {
            (Some(_), _) if !says_to(inv, view) => Some(1),
            (_, Some(_)) => Some(2),
            _ => None,
        };
        let own_template = own_template.and_then(|local| Some(FormKey { plugin: self.world.names.get(GREET_TEMPLATES_PLUGIN)?, local }));
        self.counter_of(24, own_template.unwrap_or_else(|| key(self.world, FO4_MASTER, FO4_FORCE_GREET_TEMPLATE_LOCAL)), 11);
        self.greeting_topic(inv, view)?;
        self.s(b"ANAM", "Location");
        match wait_at {
            Some(wait_at) => self.location_union(wait_at)?,
            None => self.location(3, NULL, 0),
        }
        self.s(b"ANAM", "Location");
        // UNAM 2, "Target Trigger Location": the source's trigger area, else Near Self, so the package seeks the player within
        // 5000 units of the NPC. Until the target is inside it the template travels to the wait location (UNAM 1).
        match trigger_area(inv) {
            Some(trigger) => self.location_union(trigger)?,
            None => self.location(12, NULL, 5000),
        }
        self.s(b"ANAM", "Location");
        self.location(0, N::Fk(target), distance);
        for v in [false, true] {
            self.bool(v);
        }
        self.s(b"ANAM", "SingleRef");
        self.single_ref(target, 0);
        self.s(b"ANAM", "Location");
        self.location(0, N::Fk(target), 5000);
        // The template's own input order (Fallout4.esm 017BAB), so each value lines up with its UNAM.
        for v in [false, false, false, false, false, true, true, false, true, false] {
            self.bool(v);
        }
        self.s(b"ANAM", "TargetSelector");
        self.selector(0);
        for v in [false, true] {
            self.bool(v);
        }
        self.s(b"ANAM", "TargetSelector");
        self.selector(20);
        self.float(0.0);
        self.int(0);
        self.unam(&[0, 1, 2, 5, 28, 7, 4, 9, 31, 13, 15, 16, 17, 18, 19, 20, 26, 29, 36, 22, 24, 32, 33, 34], 0x25);
        Ok(())
    }

    fn greeting_topic(&mut self, inv: &Inventory, view: &PackView) -> Result<(), ConversionError> {
        let raw_topic = greet_topic(inv, view).ok_or(ConversionError::InvalidData("legacy_pack_force_greet_pkdd_not_bytes".into()))?;
        self.s(b"ANAM", "Topic");
        let topic = (raw_topic != 0).then(|| raw_key(self.world, raw_topic).ok_or(ConversionError::InvalidData("legacy_pack_force_greet_topic_unresolved".into()))).transpose()?;
        match topic {
            // No topic or the shared GREETING (C8 in both games) is the speaker's greeting. FO4 splits GREETING per quest, so only
            // the Greeting subtype reaches the owning quest's copy.
            None => self.fit(b"PDTO", &[("type", u32v(1)), ("data", N::Bytes(b"GREE".to_vec()))]),
            Some(topic) if topic.local == LEGACY_GREETING_TOPIC => self.fit(b"PDTO", &[("type", u32v(1)), ("data", N::Bytes(b"GREE".to_vec()))]),
            Some(topic) => self.fit(b"PDTO", &[("type", u32v(0)), ("data", N::Fk(topic))]),
        }
        Ok(())
    }

    /// FNV/FO3's walk to the wait location ends in the seat there. FO4's Travel stops in front of it, so the actor greets
    /// on vanilla's `ForceGreetFromSitting`, laid out as `MS13MarowskiForcegreetOfferPlayerJobSitting` (0919D3).
    fn greet_from_seat(&mut self, inv: &Inventory, view: &PackView) -> Result<(), ConversionError> {
        let unresolved = || ConversionError::InvalidData("legacy_pack_greeting_seat_unresolved".into());
        let seat = usable_furniture_target(self.world, inv).ok_or_else(unresolved)?;
        self.counter(4, FO4_FORCE_GREET_FROM_SITTING_TEMPLATE_LOCAL, 0);
        self.greeting_topic(inv, view)?;
        self.s(b"ANAM", "Location");
        self.location_union(trigger_area(inv).ok_or_else(unresolved)?)?;
        self.s(b"ANAM", "SingleRef");
        self.single_ref(seat, 0);
        self.bool(false);
        self.unam(&[0, 1, 2, 4], 0x05);
        Ok(())
    }

    fn follow(&mut self, inv: &Inventory, view: &PackView) -> Result<(), ConversionError> {
        let target = unique_union(inv, b"PTDT").ok_or(ConversionError::InvalidData("legacy_pack_follow_requires_one_target".into()))?;
        let end_distance = unique_number(view, b"PKFD").unwrap_or(0.0);
        let distance = target.radius_or_distance as f32;
        // The GECK pair is a trigger and a stop distance in either order; FO4 wants Min Radius, Max Radius, a band.
        let (min_radius, max_radius) = (end_distance.min(distance), end_distance.max(distance));
        let own_template = self.world.names.get(FOLLOW_TEMPLATE_PLUGIN).map(|plugin| FormKey { plugin, local: 1 });
        self.counter_of(5, own_template.unwrap_or_else(|| key(self.world, FO4_MASTER, FO4_FOLLOW_TEMPLATE_LOCAL)), 0);
        self.s(b"ANAM", "SingleRef");
        self.actor_target(target)?;
        for radius in [min_radius, if max_radius > 0.0 { max_radius } else { 256.0 }] {
            self.float(radius);
        }
        for v in [true, false] {
            self.bool(v);
        }
        self.unam(&[0, 1, 2, 4, 6], 0x07);
        Ok(())
    }

    fn escort(&mut self, inv: &Inventory, view: &PackView) -> Result<(), ConversionError> {
        let location = unique_union(inv, b"PLDT").ok_or(ConversionError::InvalidData("legacy_pack_escort_requires_one_destination".into()))?;
        let target = unique_union(inv, b"PTDT").ok_or(ConversionError::InvalidData("legacy_pack_escort_requires_one_target".into()))?;
        let reference = target_reference(&target.payload, "escort_target")?;
        let distance = match inv.source {
            Family::Oblivion if target.radius_or_distance > 0 => target.radius_or_distance as f32,
            Family::Oblivion => 512.0,
            _ => unique_number(view, b"PKE2").ok_or(ConversionError::InvalidData("legacy_pack_escort_distance_not_a_number".into()))?,
        };
        self.counter(10, FO4_ESCORT_TEMPLATE_LOCAL, 11);
        self.s(b"ANAM", "ObjectList");
        self.cnam_float(0.0);
        self.int(1);
        self.s(b"ANAM", "Location");
        self.location_union(location)?;
        for radius in [distance, 0.0, target.radius_or_distance.max(0) as f32] {
            self.float(radius);
        }
        self.s(b"ANAM", "SingleRef");
        self.single_ref(reference, 0);
        for v in [true, false] {
            self.bool(v);
        }
        self.float(0.0);
        self.unam(&[17, 18, 19, 20, 21, 22, 23, 25, 27, 29], 0x1E);
        Ok(())
    }

    fn sandbox(&mut self, inv: &Inventory) -> Result<(), ConversionError> {
        let location = unique_union(inv, b"PLDT").ok_or(ConversionError::InvalidData("legacy_pack_sandbox_requires_one_location".into()))?;
        // Legacy Sandbox/Wander flags are No Eating, No Sleeping, No Conversation, No Idle Markers, No Furniture, No Wandering.
        // Oblivion has no flags: its wanderers use chairs but eat and sleep only in packages of their own.
        let bans = match inv.package_type {
            LegacyPackType::Wander if inv.source == Family::Oblivion => 0x3,
            LegacyPackType::Sandbox | LegacyPackType::Wander => inv.pkdt.type_specific_flags,
            LegacyPackType::UseItemAt => !0x10,
            _ => 0,
        };
        let allow = |bit: u16| bans & bit == 0;
        self.counter(15, FO4_SANDBOX_TEMPLATE_LOCAL, 7);
        self.s(b"ANAM", "Location");
        self.location_union(location)?;
        // Unlock on Arrival, Eating, Sleeping, Conversation, Idle Markers, Sitting, Special Furniture, Wandering, Wander Preferred Path.
        for v in [false, allow(1), allow(2), allow(4), allow(8), allow(16), allow(16), allow(32), false] {
            self.bool(v);
        }
        self.float(50.0);
        for v in [false, false] {
            self.bool(v);
        }
        self.s(b"ANAM", "TargetSelector");
        self.selector(0);
        self.float(150.0);
        self.unam(&[2, 12, 5, 6, 7, 8, 9, 14, 10, 22, 18, 20, 16, 24, 26], 0x1B);
        Ok(())
    }

    /// Vanilla `MS11DaviesStartPackage` (Fallout4.esm 1DE6F4): a Sandbox whose Restrict Sandbox Targets is the actor's linked
    /// reference. It uses the link when it is furniture, a bed or an idle marker, and otherwise holds inside the location.
    fn use_linked_ref(&mut self, inv: &Inventory) -> Result<(), ConversionError> {
        let location = destination(inv).ok_or(ConversionError::InvalidData("legacy_pack_travel_requires_one_location".into()))?;
        self.counter(15, FO4_SANDBOX_TEMPLATE_LOCAL, 7);
        self.s(b"ANAM", "Location");
        self.location_union(location)?;
        // Unlock on Arrival, Eating, Sleeping, Conversation, Idle Markers, Sitting, Special Furniture, Wandering, Wander Preferred Path.
        for v in [false, false, true, false, true, true, true, false, false] {
            self.bool(v);
        }
        self.float(50.0);
        for v in [false, false] {
            self.bool(v);
        }
        self.s(b"ANAM", "TargetSelector");
        self.linked_ref();
        self.float(150.0);
        self.unam(&[2, 12, 5, 6, 7, 8, 9, 14, 10, 22, 18, 20, 16, 24, 26], 0x1B);
        Ok(())
    }

    fn activate(&mut self, inv: &Inventory) -> Result<(), ConversionError> {
        let target = unique_union(inv, b"PTDT").ok_or(ConversionError::InvalidData("legacy_pack_activate_requires_one_target".into()))?;
        let reference = target_reference(&target.payload, "activate_target")?;
        self.counter(2, FO4_ACTIVATE_TEMPLATE_LOCAL, 0);
        self.s(b"ANAM", "SingleRef");
        self.single_ref(reference, 0);
        self.int(target.radius_or_distance.max(1));
        self.unam(&[0, 1], 0x02);
        Ok(())
    }

    fn use_item(&mut self, inv: &Inventory) -> Result<(), ConversionError> {
        let target = unique_union(inv, b"PTDT").ok_or(ConversionError::InvalidData("legacy_pack_use_item_requires_one_target".into()))?;
        if target.radius_or_distance != 1 {
            return Err(ConversionError::InvalidData("legacy_pack_use_item_requires_single_activation".into()));
        }
        let reference = target_reference(&target.payload, "use_item_target")?;
        self.counter(1, FO4_USE_IDLE_MARKER_TEMPLATE_LOCAL, 0);
        self.s(b"ANAM", "SingleRef");
        self.single_ref(reference, 0);
        self.unam(&[0], 0x01);
        Ok(())
    }

    /// Input order and values of vanilla `DiamondPeteSchoolhouseSit7x13` (Fallout4.esm 004E31); a linked furniture target is
    /// `SitLinkedRef` (056619). The values are the template's, but for Randomized Find: FO3 takes the nearest.
    fn sit_found(&mut self, inv: &Inventory) -> Result<(), ConversionError> {
        let location = destination(inv).ok_or(ConversionError::InvalidData("legacy_pack_sit_found_requires_one_location".into()))?;
        self.counter(16, FO4_SIT_FOUND_REF_TEMPLATE_LOCAL, 4);
        self.s(b"ANAM", "Location");
        self.location_union(location)?;
        self.bool(false);
        self.float(0.0);
        self.bool(false);
        self.s(b"ANAM", "TargetSelector");
        self.selector(FO4_OBJECT_TYPE_SEAT);
        self.s(b"ANAM", "ObjectList");
        self.cnam_float(0.0);
        // Sandbox if No Chair, Eating, Sleeping, Conversation, Idle Markers, Sitting, Wandering, Special Furniture, False.
        for v in [true, false, false, false, false, false, true, false, false] {
            self.bool(v);
        }
        self.float(0.0);
        self.unam(&[3, 20, 1, 2, 4, 6, 18, 8, 9, 10, 11, 12, 13, 16, 22, 24], 0x19);
        Ok(())
    }

    fn sit(&mut self, inv: &Inventory) -> Result<(), ConversionError> {
        let furniture = usable_furniture_target(self.world, inv);
        if furniture.is_none() && !travels_to_linked_ref(inv) {
            return Err(ConversionError::InvalidData("legacy_pack_sit_target_unresolved".into()));
        }
        self.counter(6, FO4_SIT_TEMPLATE_LOCAL, 3);
        self.s(b"ANAM", "SingleRef");
        match furniture {
            Some(furniture) => self.single_ref(furniture, 0),
            None => self.linked_ref(),
        }
        self.float(0.0);
        for _ in 0..2 {
            self.bool(false);
        }
        self.s(b"ANAM", "TargetSelector");
        self.selector(15);
        self.bool(true);
        self.unam(&[0, 1, 2, 4, 6, 8], 0x03);
        Ok(())
    }

    fn eat(&mut self, inv: &Inventory) -> Result<(), ConversionError> {
        self.counter(19, FO4_EAT_TEMPLATE_LOCAL, 5);
        self.s(b"ANAM", "Location");
        self.furniture_search_location(destination(inv))?;
        for v in [true, false, false] {
            self.bool(v);
        }
        self.s(b"ANAM", "TargetSelector");
        self.selector(0x1B);
        self.s(b"ANAM", "ObjectList");
        self.cnam_float(0.0);
        for v in [false, false, true, false, true, true, true, true, true] {
            self.bool(v);
        }
        self.float(50.0);
        self.float(300.0);
        self.s(b"ANAM", "TargetSelector");
        self.selector(0x0F);
        self.bool(true);
        self.unam(&[0, 17, 19, 21, 4, 23, 25, 27, 6, 7, 8, 9, 10, 31, 11, 29, 33, 38, 35], 0x27);
        Ok(())
    }

    fn sleep(&mut self, inv: &Inventory) -> Result<(), ConversionError> {
        self.counter(17, FO4_SLEEP_TEMPLATE_LOCAL, 2);
        self.s(b"ANAM", "Location");
        self.furniture_search_location(destination(inv))?;
        self.s(b"ANAM", "TargetSelector");
        self.selector(0x1A);
        for v in [false, true] {
            self.bool(v);
        }
        self.s(b"ANAM", "ObjectList");
        self.cnam_float(0.0);
        for v in [false, true, true, true, true, true, true, false, false, false] {
            self.bool(v);
        }
        self.float(300.0);
        self.float(50.0);
        self.unam(&[0, 3, 13, 17, 15, 19, 5, 6, 7, 8, 9, 27, 10, 21, 23, 25, 29], 0x1E);
        Ok(())
    }

    fn flee_from(&mut self, inv: &Inventory) -> Result<(), ConversionError> {
        let target = specific_target(inv).ok_or(ConversionError::InvalidData("legacy_pack_flee_requires_location_or_target".into()))?;
        let reference = target_reference(&target.payload, "flee_target")?;
        self.counter(8, FO4_FLEE_FROM_TEMPLATE_LOCAL, 1);
        self.s(b"ANAM", "SingleRef");
        self.single_ref(reference, 0);
        self.float(if target.radius_or_distance > 0 { target.radius_or_distance as f32 } else { 1000.0 });
        self.float(200.0);
        for v in [false, true, true, true, true] {
            self.bool(v);
        }
        self.unam(&[14, 10, 3, 7, 8, 11, 12, 13], 0x0F);
        Ok(())
    }

    /// PKW3 is flags, fire rate, fire count, bursts, shots min/max, pause min/max.
    fn use_weapon(&mut self, inv: &Inventory, view: &PackView) -> Result<(), ConversionError> {
        let pkw3 = unique_bytes(view, b"PKW3").ok_or(ConversionError::InvalidData("legacy_pack_use_weapon_requires_weapon_target_and_pkw3".into()))?;
        let weapon = unique_union(inv, b"PTDT").ok_or(ConversionError::InvalidData("legacy_pack_use_weapon_requires_weapon_target_and_pkw3".into()))?;
        let target = unique_union(inv, b"PTD2").ok_or(ConversionError::InvalidData("legacy_pack_use_weapon_requires_weapon_target_and_pkw3".into()))?;
        let flags = u32_at(pkw3, 0);
        let (bursts, shots_min, shots_max) = (i32::from(u16::from_le_bytes([pkw3[6], pkw3[7]])), i32::from(u16::from_le_bytes([pkw3[8], pkw3[9]])), i32::from(u16::from_le_bytes([pkw3[10], pkw3[11]])));
        let pause = |at: usize| f32::from_le_bytes(pkw3[at..at + 4].try_into().unwrap());
        self.counter(20, FO4_USE_WEAPON_TEMPLATE_LOCAL, 3);
        self.s(b"ANAM", "Location");
        match destination(inv) {
            Some(location) => self.location_union(location)?,
            None => self.location(3, NULL, 0),
        }
        self.s(b"ANAM", "TargetSelector");
        if weapon.union_kind == UnionKind::Target(TargetType::ObjectId) {
            let base = target_reference(&weapon.payload, "use_weapon_weapon")?;
            self.fit(b"PTDA", &[("target_data_type", N::Int(1)), ("target_data_target", N::Fk(base)), ("target_data_count_distance", N::Int(0))]);
        } else {
            self.selector(0x14);
        }
        self.s(b"ANAM", "SingleRef");
        self.actor_target(target)?;
        // Always Hit, Head-track, Volley Fire, Crouch Reload, Do No Damage, Hold When Blocked, Allow Combat, Aim Without Firing.
        for v in [flags & 0x1 != 0, true, pkw3[4] != 0, flags & 0x1_0000 != 0, flags & 0x100 != 0, flags & 0x100_0000 != 0, false, false] {
            self.bool(v);
        }
        self.float(pause(12));
        self.float(pause(16));
        self.float(0.0);
        self.bool(false);
        // A legacy "repeat fire" has no burst count; vanilla's looping packages use 100 volleys.
        self.int(if pkw3[5] != 0 || bursts == 0 { 100 } else { bursts });
        self.int(shots_min);
        self.int(shots_max);
        self.float(0.0);
        self.int(3);
        self.unam(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 15, 16, 9, 10, 20, 17, 11, 12, 13, 19, 23], 0x15);
        Ok(())
    }

    fn furniture_search_location(&mut self, location: Option<&Union>) -> Result<(), ConversionError> {
        let Some(location) = location else {
            self.location(i64::from(LocationType::NearEditorLocation.code()), NULL, MIN_FURNITURE_SEARCH_RADIUS);
            return Ok(());
        };
        let radius = location.radius_or_distance.max(if location.union_kind == UnionKind::Location(LocationType::InCell) { 0 } else { MIN_FURNITURE_SEARCH_RADIUS });
        let UnionKind::Location(t) = location.union_kind else {
            return Err(ConversionError::InvalidData("legacy_pack_location_union_required".into()));
        };
        let payload = location_payload(&location.payload)?;
        self.location(i64::from(t.code()), payload, radius);
        Ok(())
    }

    fn location_union(&mut self, location: &Union) -> Result<(), ConversionError> {
        let UnionKind::Location(t) = location.union_kind else {
            return Err(ConversionError::InvalidData("legacy_pack_location_union_required".into()));
        };
        let payload = location_payload(&location.payload)?;
        self.location(i64::from(t.code()), payload, location.radius_or_distance);
        Ok(())
    }
}

fn location_payload(payload: &Payload) -> Result<N, ConversionError> {
    match payload {
        Payload::Reference { source_form_key: Some(k), .. } => Ok(N::Fk(*k)),
        Payload::ObjectType { value } => Ok(u32v(*value)),
        Payload::Implicit => Ok(NULL),
        Payload::Reference { .. } => Err(ConversionError::InvalidData("legacy_pack_travel_location_payload_unverified".into())),
    }
}

fn target_reference(payload: &Payload, family: &str) -> Result<FormKey, ConversionError> {
    match payload {
        Payload::Reference { present: true, source_form_key: Some(k) } => Ok(*k),
        _ => Err(ConversionError::InvalidData(format!("legacy_pack_{family}_reference_unresolved"))),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_translate::world::RunConfig;

    use super::*;
    use crate::translate::fields::put;

    const CHAIR_REF: u32 = 0x10_634A;
    const CHAIR: u32 = 0x08_B5DE;
    const STATIC_REF: u32 = 0x10_7D4A;
    const BAR_KEEP: u32 = 0x0B_24DB;
    const BAR_KEEP_REF: u32 = 0x10_663F;
    const BED: u32 = 0x01_57FA;
    const BED_REF: u32 = 0x10_E002;

    fn rec(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], &[u8])]) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 15, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.to_vec() }).collect() }
    }

    fn world() -> World {
        world_with(&[])
    }

    fn world_with(extra: &[Rec]) -> World {
        let records = [
            rec(b"FURN", CHAIR, &[(b"EDID", b"HotelChair01F\0")]),
            rec(b"STAT", 0x08_0001, &[(b"EDID", b"Rock\0")]),
            rec(b"FURN", 0x08_0002, &[(b"EDID", b"WorkBenchMarker\0"), (b"MNAM", &1u32.to_le_bytes())]),
            rec(b"FURN", BAR_KEEP, &[(b"EDID", b"BarKeep\0"), (b"MNAM", &1u32.to_le_bytes())]),
            rec(b"FURN", BED, &[(b"EDID", b"BedTwin01R\0"), (b"MNAM", &0x8000_0001u32.to_le_bytes())]),
            rec(b"REFR", CHAIR_REF, &[(b"NAME", &CHAIR.to_le_bytes())]),
            rec(b"REFR", STATIC_REF, &[(b"NAME", &0x08_0001u32.to_le_bytes())]),
            rec(b"REFR", 0x10_E001, &[(b"NAME", &0x08_0002u32.to_le_bytes())]),
            rec(b"REFR", BAR_KEEP_REF, &[(b"NAME", &BAR_KEEP.to_le_bytes())]),
            rec(b"REFR", BED_REF, &[(b"NAME", &BED.to_le_bytes())]),
        ];
        let records: Vec<Rec> = records.into_iter().chain(extra.iter().cloned()).collect();
        let source = Plugin::from_records("FalloutNV.esm", &[], &records).unwrap();
        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "FalloutNV.esm".into(), target_localized: false };
        World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap()
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
    }

    fn lower(world: &World, pkdt: &str, pldt: &str, psdt: &str) -> Cand {
        let key = FormKey { plugin: world.names.get("FalloutNV.esm").unwrap(), local: 0x10_655E };
        let mut c = Cand::new(key, TRec { sig: *b"PACK", key, flags: 0, version_control: 0, form_version: 15, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
        put(&mut c, vec![Entry::bytes(b"PKDT", &hex(pkdt)), Entry::bytes(b"PLDT", &hex(pldt)), Entry::bytes(b"PSDT", &hex(psdt))]);
        lower_generic_legacy_package(world, &mut c, Family::Fnv, &placed_runners(world), &Default::default()).unwrap();
        c
    }

    fn sigs(c: &Cand, sig: &[u8; 4]) -> Vec<Vec<u8>> {
        c.rec.subs.iter().filter(|s| s.sig == *sig).map(|s| s.data.clone()).collect()
    }

    fn template(c: &Cand) -> u32 {
        c.rec.sites.iter().find_map(|s| match s.kind {
            SiteKind::FormRef(k) if c.rec.subs[s.sub as usize].sig == *b"PKCU" => Some(k.local),
            _ => None,
        }).expect("PKCU names its template")
    }

    fn assert_vanilla_sit_layout(c: &Cand) {
        assert_eq!(template(c), FO4_SIT_TEMPLATE_LOCAL);
        let pkcu = &sigs(c, b"PKCU")[0];
        assert_eq!((u32_at(pkcu, 0), u32_at(pkcu, 8)), (6, 3), "input count and version");
        let anam: Vec<String> = sigs(c, b"ANAM").iter().map(|d| String::from_utf8_lossy(&d[..d.len() - 1]).into_owned()).collect();
        assert_eq!(anam, ["SingleRef", "Float", "Bool", "Bool", "TargetSelector", "Bool"]);
        let ptda = sigs(c, b"PTDA");
        assert_eq!((u32_at(&ptda[0], 0), u32_at(&ptda[1], 0), u32_at(&ptda[1], 4)), (0, 2, 15), "sit target is a specific ref, the food selector stays vanilla");
        let unam: Vec<u8> = sigs(c, b"UNAM").iter().map(|d| d[0]).collect();
        assert_eq!(unam, [0, 1, 2, 4, 6, 8]);
        assert_eq!(sigs(c, b"XNAM"), [vec![0x03]]);
        assert!(c.rec.subs.iter().all(|s| s.sig != *b"PLDT"), "Sit has no Travel destination");
        assert!(c.rec.sites.iter().any(|s| matches!(s.kind, SiteKind::FormRef(k) if k.local == CHAIR_REF)), "the chair ref is the sit target");
    }

    #[test]
    fn travel_to_a_placed_chair_becomes_a_vanilla_sit_package() {
        let w = world();
        assert_vanilla_sit_layout(&lower(&w, "000000000600000000000000", "000000004A63100000000000", "FFFF000E08000000"));
        // EasyPeteChairPackage8x4: PKDT carries a nonzero padding word and flags outside the shared mask.
        let c = lower(&w, "001000000600F60100000300", "000000004A63100000000000", "FFFF000804000000");
        assert_vanilla_sit_layout(&c);
        assert!(c.rec.warnings.is_empty());
        let psdt = &sigs(&c, b"PSDT")[0];
        assert_eq!((psdt[3], u32_at(psdt, 8)), (8, 240), "starts at 8 for 4 hours, in FO4's minutes");
    }

    #[test]
    fn the_schedule_month_is_written_in_fo4s_numbering() {
        let w = world();
        let any = lower(&w, "000000000600000000000000", "000000004A63100000000000", "FFFF000E08000000");
        assert_eq!(sigs(&any, b"PSDT")[0][0], 0, "any month is 0 in FO4; -1 never qualifies");
        let march = lower(&w, "000000000600000000000000", "000000004A63100000000000", "02FF000E08000000");
        assert_eq!(sigs(&march, b"PSDT")[0][0], 3, "the source's third month");
        {
            let w = world();
            let at = |schedule: &str| psdt(&lower(&w, "040000000600000000000000", "000000004A7D100000000000", schedule));
            assert_eq!(at("FFFF000B00000000"), (11, 60));
            assert_eq!(at("FFFF000000000000"), (0, 60));
            assert_eq!(at("FFFF00FF00000000"), (0xFF, 0), "any hour keeps no duration");
            assert_eq!(at("FFFF000B02000000"), (11, 120));
        }
    }

    #[test]
    fn travel_to_anything_but_a_seat_stays_travel() {
        let w = world();
        for pldt in ["000000004A7D100000000000", "0000000001E0100000000000"] {
            let c = lower(&w, "000000000600000000000000", pldt, "FFFF000C02000000");
            assert_eq!(template(&c), FO4_TRAVEL_TEMPLATE_LOCAL, "{pldt}");
            assert_eq!(u32_at(&sigs(&c, b"PLDT")[0], 0), 0, "the source destination is kept");
            assert_eq!(bools(&c), [0, 0, 0], "no radius: the exact spot, facing as the marker does");
        }
        let near = lower(&w, "000000000600000000000000", "000000004A7D100019000000", "FFFF000C02000000");
        assert_eq!(bools(&near), [0, 1, 0], "arrives anywhere inside its 25 units");
    }

    fn lower_subs(world: &World, subs: &[(&[u8; 4], &str)]) -> Cand {
        let c = lower_subs_allowing_fallback(world, subs);
        assert!(!c.rec.warnings.iter().any(|w| w.kind.contains("uses_current_location_travel_fallback")), "{:?}", c.rec.warnings);
        c
    }

    fn lower_subs_allowing_fallback(world: &World, subs: &[(&[u8; 4], &str)]) -> Cand {
        lower_subs_as(world, 0x10_655E, subs)
    }

    fn lower_subs_as(world: &World, local: u32, subs: &[(&[u8; 4], &str)]) -> Cand {
        lower_subs_of(world, local, Family::Fnv, subs)
    }

    fn lower_subs_of(world: &World, local: u32, family: Family, subs: &[(&[u8; 4], &str)]) -> Cand {
        let key = FormKey { plugin: world.names.get(&world.source.name).unwrap(), local };
        let mut c = Cand::new(key, TRec { sig: *b"PACK", key, flags: 0, version_control: 0, form_version: 15, version2: 0, subs: vec![], sites: vec![], warnings: vec![] }, vec![]);
        put(&mut c, subs.iter().map(|(sig, h)| if h.is_empty() { Entry { sig: **sig, data: Vec::new(), kind: Kind::None, sites: Vec::new() } } else { Entry::bytes(sig, &hex(h)) }).collect());
        lower_generic_legacy_package(world, &mut c, family, &placed_runners(world), &Default::default()).unwrap();
        c
    }

    fn bools(c: &Cand) -> Vec<u8> {
        sigs(c, b"CNAM").iter().filter(|d| d.len() == 1).map(|d| d[0]).collect()
    }

    fn pldt(c: &Cand, index: usize) -> (u32, i32) {
        let row = &sigs(c, b"PLDT")[index];
        (u32_at(row, 0), i32_at(row, 8))
    }

    fn input_types(c: &Cand) -> Vec<String> {
        sigs(c, b"ANAM").iter().map(|d| String::from_utf8_lossy(&d[..d.len() - 1]).into_owned()).collect()
    }

    fn psdt(c: &Cand) -> (u8, u32) {
        let row = &sigs(c, b"PSDT")[0];
        (row[3], u32_at(row, 8))
    }

    fn pkdt(c: &Cand) -> u32 {
        u32_at(&sigs(c, b"PKDT")[0], 0)
    }

    fn targets(c: &Cand, world: &World) -> Vec<(String, u32)> {
        c.rec.sites.iter().filter(|s| matches!(&c.rec.subs[s.sub as usize].sig, b"PTDA" | b"PLDT")).filter_map(|s| match s.kind {
            SiteKind::FormRef(k) => Some((world.names.name(k.plugin).to_string(), k.local)),
            _ => None,
        }).collect()
    }

    const TARGET_NONE: &str = "02000000000000000000000000000000";

    #[test]
    fn eat_packages_become_vanilla_fo4_eat_at_the_source_location() {
        let w = world();
        let pete = lower_subs(&w, &[(b"PKDT", "000000000300000000000000"), (b"PLDT", "000000004A7D100000000000"), (b"PSDT", "FFFF000C02000000"), (b"PTDT", TARGET_NONE), (b"PKED", "")]);
        assert_eq!(template(&pete), 0x00_3874);
        assert_eq!(psdt(&pete), (12, 120), "12:00 for two hours");
        assert_eq!(pldt(&pete, 0), (0, MIN_FURNITURE_SEARCH_RADIUS), "near the table, wide enough to find its chairs");
        assert_eq!(input_types(&pete), ["Location", "Bool", "Bool", "Bool", "TargetSelector", "ObjectList", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Float", "Float", "TargetSelector", "Bool"]);
        assert_eq!(sigs(&pete, b"UNAM").iter().map(|d| d[0]).collect::<Vec<_>>(), [0, 17, 19, 21, 4, 23, 25, 27, 6, 7, 8, 9, 10, 31, 11, 29, 33, 38, 35]);
        assert_eq!(sigs(&pete, b"XNAM"), [vec![0x27]]);
        let paulie = lower_subs(&w, &[(b"PKDT", "0100000003CD00000001CDCD"), (b"PLDT", "000000002FDB0A0000010000"), (b"PSDT", "FFFF001302000000"), (b"PTDT", TARGET_NONE), (b"PKED", "")]);
        assert_eq!((template(&paulie), psdt(&paulie), pkdt(&paulie)), (0x00_3874, (19, 120), 0x1), "padding ignored, Offers Services kept");
        {
            let w = world();
            let pete = lower_subs(&w, &[(b"PKDT", "000000000400000000000300"), (b"PLDT", "010000001956100000000000"), (b"PSDT", "FFFF00FF00000000")]);
            assert_eq!(template(&pete), 0x00_2F75);
            assert_eq!(pldt(&pete, 0), (1, 0), "in the source cell");
            assert!(targets(&pete, &w).contains(&("FalloutNV.esm".to_string(), 0x10_5619)));
            assert_eq!(input_types(&pete), ["Location", "TargetSelector", "Bool", "Bool", "ObjectList", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Float", "Float"]);
            assert_eq!(sigs(&pete, b"XNAM"), [vec![0x1E]]);
            let linked = lower_subs(&w, &[(b"PKDT", "0000000004B2000000000C15"), (b"PLDT", "060000000000000000000000"), (b"PSDT", "FFFF00FF00000000")]);
            assert_eq!((template(&linked), pldt(&linked, 0)), (0x00_2F75, (6, MIN_FURNITURE_SEARCH_RADIUS)));
        }
    }

    #[test]
    fn sandbox_wander_and_find_keep_their_location_and_allow_flags() {
        let w = world();
        let sandbox = lower_subs(&w, &[(b"PKDT", "001000000C9DF50126003D0E"), (b"PLDT", "060000000000000000040000"), (b"PSDT", "FFFF00FF00000000")]);
        assert_eq!(template(&sandbox), 0x00_2CB1);
        assert_eq!(pldt(&sandbox, 0), (6, 1024));
        assert_eq!(&bools(&sandbox)[..9], [0, 1, 0, 0, 1, 1, 1, 0, 0], "no sleep, conversation or wandering");
        let wander = lower_subs(&w, &[(b"PKDT", "0000400005F0000007004C1B"), (b"PLDT", "020000000000000080000000"), (b"PSDT", "FFFF00FF00000000")]);
        assert_eq!((template(&wander), pldt(&wander, 0)), (0x00_2CB1, (2, 128)));
        assert_eq!(&bools(&wander)[..9], [0, 0, 0, 0, 1, 1, 1, 1, 0]);
        let find = lower_subs(&w, &[(b"PKDT", "06200800006F000000002053"), (b"PLDT", "000000001B8D160000040000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "000000001A8D16000000000000000000")]);
        assert_eq!((template(&find), pldt(&find, 0)), (0x00_2CB1, (0, 1024)));
        assert_eq!(pkdt(&find), 0x6 & FO4_LEGACY_SAME_GENERAL_FLAGS | LEGACY_ALWAYS_RUN | 0x8_0000 & FO4_LEGACY_SAME_GENERAL_FLAGS, "Always Run is FO4's Preferred Speed");
    }

    #[test]
    fn a_find_of_any_furniture_sits_down_and_stays() {
        let w = world();
        let butch = lower_subs(&w, &[(b"PKDT", "0610000000FF000000000000"), (b"PLDT", "000000001B8D16005E010000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "020000000B0000000000000000000000")]);
        assert_eq!((template(&butch), pldt(&butch, 0)), (FO4_SIT_FOUND_REF_TEMPLATE_LOCAL, (0, 350)));
        assert_eq!(input_types(&butch), ["Location", "Bool", "Float", "Bool", "TargetSelector", "ObjectList", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Float"]);
        assert_eq!(sigs(&butch, b"PTDA"), [hex("020000001B00000000000000")]);
        assert_eq!(sigs(&butch, b"UNAM").concat(), [3, 20, 1, 2, 4, 6, 18, 8, 9, 10, 11, 12, 13, 16, 22, 24]);
    }

    #[test]
    fn follow_accompany_and_escort_reach_their_targets() {
        let w = world();
        let follow = lower_subs(&w, &[(b"PKDT", "06106800011324000000B31B"), (b"PLDT", "00000000442F130000020000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "000000005BBF13000000000000000000"), (b"PKFD", "00000000")]);
        assert_eq!(template(&follow), 0x02_3D36);
        assert_eq!(pkdt(&follow), 0x4 | 0x20_0000, "must complete and weapons unequipped; no skip-load bit");
        assert_eq!(targets(&follow, &w), [("FalloutNV.esm".to_string(), 0x13_BF5B)]);
        let accompany = lower_subs(&w, &[(b"PKDT", "00004800075600000000781A"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "00000000AC4B17000003000000000000")]);
        assert_eq!(template(&accompany), 0x02_3D36);
        let floats: Vec<f32> = sigs(&accompany, b"CNAM").iter().filter(|d| d.len() == 4).map(|d| f32::from_le_bytes(d.as_slice().try_into().unwrap())).collect();
        assert_eq!(floats, [0.0, 768.0], "Target distance is the follow band");
        let escort = lower_subs(&w, &[(b"PKDT", "003040000200000000000300"), (b"PLDT", "00000000958A110000000000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "00000000140000000001000000000000"), (b"PKE2", "58020000")]);
        assert_eq!(template(&escort), 0x1E_43AF);
        assert!(targets(&escort, &w).contains(&("Fallout4.esm".to_string(), 0x14)), "the player target is FO4's PlayerRef");
    }

    /// CheyenneAccompany (FNV 152AFA, flags 0x04501000): Continue During Combat keeps FNV actors fighting, while FO4's Ignore
    /// Combat (0x100000) pauses the combat controller. Head-Tracking Off shares that bit and is dropped too.
    #[test]
    fn continue_during_combat_does_not_become_ignore_combat() {
        let w = world();
        let cheyenne = lower_subs(&w, &[(b"PKDT", "001050040700000000000000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "00000000854E10008000000000000000")]);
        assert_eq!(template(&cheyenne), FO4_FOLLOW_TEMPLATE_LOCAL);
        assert_eq!(pkdt(&cheyenne), 0, "no FO4 meaning for Skip Fallout Behavior, Head-Tracking Off, Defensive or Continue During Combat");
    }

    #[test]
    fn patrol_starts_from_its_reference_or_linked_reference() {
        let w = world();
        let near = lower_subs(&w, &[(b"PKDT", "000000000D8E0000000076BF"), (b"PLDT", "00000000DEE6070000000000"), (b"PSDT", "FFFF00FF00000000"), (b"PKPT", "0000")]);
        assert_eq!((template(&near), targets(&near, &w)), (0x00_2CE0, vec![("FalloutNV.esm".to_string(), 0x07_E6DE)]));
        let linked = lower_subs(&w, &[(b"PKDT", "041020000D6C540000000043"), (b"PLDT", "060000000000000000000000"), (b"PSDT", "FFFF00FF00000000"), (b"PKPT", "0100")]);
        assert_eq!((template(&linked), u32_at(&sigs(&linked, b"PTDA")[0], 0)), (0x00_2CE0, 3));
        assert_eq!(bools(&linked)[0], 1, "repeatable");
        assert_eq!(bools(&linked)[1], 1, "start at nearest: a caravan resumes its loop where it is");
        assert_eq!((bools(&near)[0], bools(&near)[1]), (0, 0), "a one-shot patrol restarts from its path start, not from the end it stopped at");
    }

    #[test]
    fn guard_ambush_and_flee_map_to_the_closest_fo4_procedures() {
        let w = world();
        let guard = lower_subs(&w, &[(b"PKDT", "001000140E00000000000300"), (b"PLDT", "030000000000000000000000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "00000000605C11000000000000000000")]);
        assert_eq!((template(&guard), pldt(&guard, 0)), (0x00_2CB0, (3, 0)));
        let ambush = lower_subs(&w, &[(b"PKDT", "000080180900000000000300"), (b"PLDT", "030000000000000000000000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "00000000140000000000000000000000"), (b"PKAM", "")]);
        assert_eq!((template(&ambush), pkdt(&ambush) & ALWAYS_SNEAK), (0x00_2CB0, 0));
        let hiding = lower_subs(&w, &[(b"PKDT", "000080180900000001000300"), (b"PLDT", "030000000000000000000000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "00000000140000000000000000000000"), (b"PKAM", "")]);
        assert_eq!((template(&hiding), pkdt(&hiding) & ALWAYS_SNEAK), (0x00_2CB0, ALWAYS_SNEAK), "Hide While Ambushing sneaks");
        let flee_from = lower_subs(&w, &[(b"PKDT", "000000000A1E000000003804"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "00000000140000000002000000000000")]);
        assert_eq!(template(&flee_from), 0x03_9A34);
        assert!(targets(&flee_from, &w).contains(&("Fallout4.esm".to_string(), 0x14)));
        let flee_to = lower_subs(&w, &[(b"PKDT", "000000000A00000000000000"), (b"PLDT", "0000000011F7130000020000"), (b"PSDT", "FFFF00FF00000000")]);
        assert_eq!((template(&flee_to), pkdt(&flee_to) & LEGACY_ALWAYS_RUN), (0x00_2CB0, LEGACY_ALWAYS_RUN), "fleeing is a run");
    }

    #[test]
    fn force_greet_and_use_weapon_lower_on_vanilla_templates() {
        let w = world();
        let greet = lower_subs(&w, &[(b"PKDT", "001000000FB7000000006BBF"), (b"PLDT", "020000000000000000000000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "00000000140000000002000000000000"), (b"PKDD", "0000C8420000000000000000000000000000000000000000")]);
        assert_eq!(template(&greet), 0x01_7BAB);
        assert_eq!(pldt(&greet, 0), (2, 0), "the NPC waits at the source location");
        assert!(targets(&greet, &w).contains(&("Fallout4.esm".to_string(), 0x14)));
        let weapon = lower_subs(&w, &[(b"PKDT", "000080041098000000007EBF"), (b"PLDT", "020000000000000000000000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "010000000AA710000000000000000000"), (b"PKW3", "0000000000010100010001000000803F0000004000000000"), (b"PTD2", "00000000780A14000000000000000000")]);
        assert_eq!(template(&weapon), 0x01_D6B3);
        assert_eq!(input_types(&weapon), ["Location", "TargetSelector", "SingleRef", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Float", "Float", "Float", "Bool", "Int", "Int", "Int", "Float", "Int"]);
        assert!(targets(&weapon, &w).contains(&("FalloutNV.esm".to_string(), 0x14_0A78)), "the source's shooting target");
        assert_eq!(sigs(&weapon, b"XNAM"), [vec![0x15]]);
    }

    const MICKY_PACKAGE: u32 = 0x0C_6E8E;
    const MICKY_MARKER_REF: u32 = 0x0C_6E92;

    fn micky_records() -> Vec<Rec> {
        vec![
            rec(b"FURN", 0x06_D086, &[(b"EDID", b"FloorSitMarker\0"), (b"MODL", b"Furniture\\FloorSitMarker.NIF\0"), (b"MNAM", &0x4000_0001u32.to_le_bytes())]),
            rec(b"REFR", MICKY_MARKER_REF, &[(b"NAME", &0x06_D086u32.to_le_bytes())]),
            rec(b"NPC_", 0x0C_6E90, &[(b"EDID", b"WaterBeggar01\0"), (b"PKID", &MICKY_PACKAGE.to_le_bytes())]),
            rec(b"ACHR", 0x0C_6E91, &[(b"NAME", &0x0C_6E90u32.to_le_bytes()), (b"XLKR", &MICKY_MARKER_REF.to_le_bytes())]),
        ]
    }

    fn lower_micky_package(world: &World) -> Cand {
        let script = [(b"INAM", "00000000"), (b"SCHR", "0000000000000000000000000000000000000100"), (b"TNAM", "00000000")];
        let mut subs: Vec<(&[u8; 4], &str)> = vec![(b"PKDT", "0010000006FFA50000007F3F"), (b"PLDT", "060000000000000000000000"), (b"PSDT", "FFFF00FF00000000")];
        for marker in [b"POBA", b"POEA", b"POCA"] {
            subs.push((marker, ""));
            subs.extend(script.iter().map(|(s, h)| (*s, *h)));
        }
        lower_subs_as(world, MICKY_PACKAGE, &subs)
    }

    /// Micky's Travel ends at his linked FloorSitMarker, which the FO3 actor sits on. FO4's Travel only walks there, so the
    /// package must be vanilla `SitLinkedRef`.
    #[test]
    fn travel_to_a_linked_floor_sit_marker_becomes_vanilla_sit_linked_ref() {
        let w = world_with(&micky_records());
        let micky = lower_micky_package(&w);
        assert_eq!(template(&micky), FO4_SIT_TEMPLATE_LOCAL, "{:?}", micky.rec.warnings);
        assert_eq!(u32_at(&sigs(&micky, b"PKCU")[0], 0), 6);
        assert_eq!(input_types(&micky), ["SingleRef", "Float", "Bool", "Bool", "TargetSelector", "Bool"]);
        let ptda = sigs(&micky, b"PTDA");
        assert_eq!((u32_at(&ptda[0], 0), u32_at(&ptda[0], 4), u32_at(&ptda[0], 8)), (3, 0, 0), "his linked reference, no keyword");
        assert_eq!((u32_at(&ptda[1], 0), u32_at(&ptda[1], 4)), (2, 15));
        assert_eq!(bools(&micky), [0, 0, 1]);
        assert_eq!(sigs(&micky, b"UNAM").iter().map(|d| d[0]).collect::<Vec<_>>(), [0, 1, 2, 4, 6, 8]);
        assert_eq!(sigs(&micky, b"XNAM"), [vec![0x03]]);
        assert!(sigs(&micky, b"PLDT").is_empty());
        assert_eq!(psdt(&micky), (u8::MAX, 0), "all day, as SitLinkedRef");
    }

    const DEFAULT_TRAVEL_TO_LINKED: u32 = 0x11_AFD7;
    const KIMBALL_TROOPER_TEMPLATE: u32 = 0x13_D480;
    const KIMBALL_ROOF_GUARD_ACBS: &str = "10000000320000000A000100000064000000000023003E01";

    fn default_travel_runners(roof_guard_pkid: bool) -> Vec<Rec> {
        let package = DEFAULT_TRAVEL_TO_LINKED.to_le_bytes();
        let (acbs, tplt) = (hex(KIMBALL_ROOF_GUARD_ACBS), KIMBALL_TROOPER_TEMPLATE.to_le_bytes());
        let mut roof_guard: Vec<(&[u8; 4], &[u8])> = vec![(b"EDID", b"VHDKimballRoofGuard\0"), (b"ACBS", &acbs), (b"TPLT", &tplt)];
        if roof_guard_pkid {
            roof_guard.push((b"PKID", &package));
        }
        vec![
            rec(b"FURN", 0x06_F8C8, &[(b"EDID", b"OfficeChairRuined01TableL\0"), (b"MNAM", &0x4000_0001u32.to_le_bytes())]),
            rec(b"REFR", 0x15_A82D, &[(b"NAME", &0x06_F8C8u32.to_le_bytes())]),
            rec(b"NPC_", 0x15_A359, &[(b"EDID", b"VMS49DoctorAlvarez\0"), (b"PKID", &package)]),
            rec(b"ACHR", 0x15_A82C, &[(b"NAME", &0x15_A359u32.to_le_bytes()), (b"XLKR", &0x15_A82Du32.to_le_bytes())]),
            rec(b"STAT", 0x00_0034, &[(b"EDID", b"XMarkerHeading\0")]),
            rec(b"REFR", 0x16_4F85, &[(b"NAME", &0x00_0034u32.to_le_bytes())]),
            rec(b"NPC_", KIMBALL_TROOPER_TEMPLATE, &[(b"EDID", b"VHDKimballTrooperTemplate\0"), (b"PKID", &package)]),
            rec(b"NPC_", 0x13_D489, &roof_guard),
            rec(b"ACHR", 0x13_D482, &[(b"NAME", &0x13_D489u32.to_le_bytes()), (b"XLKR", &0x16_4F85u32.to_le_bytes())]),
        ]
    }

    fn lower_default_travel(world: &World) -> Cand {
        let script = [(b"INAM", "00000000"), (b"SCHR", "0000000000000000000000000000000000000100"), (b"TNAM", "00000000")];
        let mut subs: Vec<(&[u8; 4], &str)> = vec![(b"PKDT", "06320800063A00000000F521"), (b"PLDT", "060000000000000000000000"), (b"PSDT", "FFFF00FF49000000")];
        for marker in [b"POBA", b"POEA", b"POCA"] {
            subs.push((marker, ""));
            subs.extend(script.iter().map(|(s, h)| (*s, *h)));
        }
        lower_subs_as(world, DEFAULT_TRAVEL_TO_LINKED, &subs)
    }

    /// One runner sits at his chair, the other holds his marker: one FO4 package must do both.
    #[test]
    fn a_linked_ref_travel_some_runners_sit_at_uses_the_link_or_holds_there() {
        let c = lower_default_travel(&world_with(&default_travel_runners(true)));
        assert_eq!(template(&c), FO4_SANDBOX_TEMPLATE_LOCAL, "{:?}", c.rec.warnings);
        assert_eq!(u32_at(&sigs(&c, b"PKCU")[0], 0), 15);
        assert_eq!(input_types(&c), ["Location", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Float", "Bool", "Bool", "TargetSelector", "Float"]);
        assert_eq!(pldt(&c, 0), (6, 0), "near the linked reference; the engine sizes radius 0 per reference kind");
        assert_eq!(bools(&c), [0, 0, 1, 0, 1, 1, 1, 0, 0, 0, 0], "beds, idle markers, seats and special furniture; no wandering or chat");
        let ptda = &sigs(&c, b"PTDA")[0];
        assert_eq!((u32_at(ptda, 0), u32_at(ptda, 4), u32_at(ptda, 8)), (3, 0, 0), "only the linked reference may be used");
        let floats: Vec<f32> = sigs(&c, b"CNAM").iter().filter(|d| d.len() == 4).map(|d| f32::from_le_bytes(d[..4].try_into().unwrap())).collect();
        assert_eq!(floats, [50.0, 150.0], "Energy and Allowed Height Difference as vanilla");
        assert_eq!(sigs(&c, b"UNAM").iter().map(|d| d[0]).collect::<Vec<_>>(), [2, 12, 5, 6, 7, 8, 9, 14, 10, 22, 18, 20, 16, 24, 26]);
        assert_eq!(sigs(&c, b"XNAM"), [vec![0x1B]]);
        assert_eq!(psdt(&c), (u8::MAX, 73 * 60), "the source schedule, hours in FO4's minutes");
        assert!(c.rec.warnings.is_empty(), "{:?}", c.rec.warnings);
    }

    /// The roof guard runs the package only through his template (Use AI Packages): he still keeps it off the Sit.
    #[test]
    fn a_template_runner_counts_as_a_runner_of_the_package() {
        let c = lower_default_travel(&world_with(&default_travel_runners(false)));
        assert_eq!(template(&c), FO4_SANDBOX_TEMPLATE_LOCAL);
        let mut records = default_travel_runners(false);
        records.truncate(4);
        assert_eq!(template(&lower_default_travel(&world_with(&records))), FO4_SIT_TEMPLATE_LOCAL, "the doctor alone sits");
        let mut leveled = default_travel_runners(false);
        leveled.truncate(4);
        leveled.extend([
            rec(b"STAT", 0x00_0034, &[(b"EDID", b"XMarkerHeading\0")]),
            rec(b"REFR", 0x16_4F85, &[(b"NAME", &0x00_0034u32.to_le_bytes())]),
            rec(b"NPC_", 0x15_A35A, &[(b"EDID", b"Runner\0"), (b"PKID", &DEFAULT_TRAVEL_TO_LINKED.to_le_bytes())]),
            rec(b"LVLN", 0x15_A35B, &[(b"EDID", b"VarRunner\0"), (b"LVLO", &[1, 0, 0, 0, 0x5A, 0xA3, 0x15, 0, 1, 0, 0, 0])]),
            rec(b"ACHR", 0x15_A35C, &[(b"NAME", &0x15_A35Bu32.to_le_bytes()), (b"XLKR", &0x16_4F85u32.to_le_bytes())]),
        ]);
        assert_eq!(template(&lower_default_travel(&world_with(&leveled))), FO4_SANDBOX_TEMPLATE_LOCAL, "a leveled base's entries count");
        assert_eq!(template(&lower_micky_package(&world())), FO4_TRAVEL_TEMPLATE_LOCAL, "no placed runner at all");
    }

    #[test]
    fn lucas_force_greet_matches_the_vanilla_force_greet_layout() {
        let w = world();
        let lucas = lower_subs(&w, &[
            (b"PKDT", "001000000FCD04CD00000000"),
            (b"PSDT", "FFFF00FF00000000"),
            (b"PTDT", "00000000140000009600000000000000"),
            (b"CTDA", "000000000000004035000000231B1A00020000000000000000000000"),
            (b"CTDA", "000000000000803F360100000D1B1A00000000000100000000000000"),
            (b"PKDD", "0000C842C800000000000000000000000000000002000000"),
        ]);
        assert_eq!(template(&lucas), FO4_FORCE_GREET_TEMPLATE_LOCAL);
        assert_eq!(sigs(&lucas, b"PDTO")[0], [1, 0, 0, 0, b'G', b'R', b'E', b'E'], "GREETING is the Greeting subtype");
        assert_eq!(input_types(&lucas), [
            "Topic", "Location", "Location", "Location", "Bool", "Bool", "SingleRef", "Location",
            "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool", "Bool",
            "TargetSelector", "Bool", "Bool", "TargetSelector", "Float", "Int",
        ]);
        let pkcu = &sigs(&lucas, b"PKCU")[0];
        assert_eq!(u32_at(pkcu, 0) as usize, sigs(&lucas, b"UNAM").len(), "one UNAM per input");
        assert_eq!(u32_at(pkcu, 0), 24);
        assert_eq!(bools(&lucas), [0, 1, 0, 0, 0, 0, 0, 1, 1, 0, 1, 0, 0, 1]);
        let ptda = sigs(&lucas, b"PTDA");
        assert_eq!((u32_at(&ptda[0], 0), u32_at(&ptda[1], 4), u32_at(&ptda[2], 4)), (0, 0, 20), "player target, then the template's two selectors");
        assert_eq!(pldt(&lucas, 1), (12, 5000), "Target Trigger Location is Near Self");
        assert_eq!((pldt(&lucas, 2), pldt(&lucas, 3)), ((0, 150), (0, 5000)), "approach and give-up radii around the player");
        assert_eq!(targets(&lucas, &w).iter().filter(|t| **t == ("Fallout4.esm".to_string(), 0x14)).count(), 3);
        let rows = sigs(&lucas, b"CTDA");
        assert_eq!((u32_at(&rows[0], 12), u32_at(&rows[0], 20)), (0x1A_1B23, 0), "a Subject row is untouched");
        assert_eq!((u32_at(&rows[1], 20), u32_at(&rows[1], 24)), (RUN_ON_REFERENCE, LEGACY_PLAYER_REF), "Target is the player");
    }

    #[test]
    fn the_greet_templates_ask_for_the_trigger_area_and_travel_once() {
        let sub = |sig: &[u8; 4], data: &[u8]| Sub { sig: *sig, data: data.to_vec() };
        let node = |kind: &[u8], rows: &[&str], rest: &[(&[u8; 4], &[u8])]| {
            let rows = rows.iter().map(|row| sub(b"CTDA", &hex(row)));
            let head = [sub(b"ANAM", kind), sub(b"CITC", &(rows.len() as u32).to_le_bytes())];
            head.into_iter().chain(rows).chain(rest.iter().map(|(sig, data)| sub(sig, data))).collect::<Vec<_>>()
        };
        const IN_AREA: &str = "000300000000803f450100000200000000000000060000000000000004000000";
        const NEAR: &str = "000a00000000803f450100000500000000000000000000000000000004000000";
        const DETECTED: &str = "010a00000000803f2d00000014000000000000000000000000000000ffffffff";
        let head = |eid: &[u8]| vec![sub(b"EDID", eid), sub(b"ANAM", b"Topic\0"), sub(b"UNAM", &[0]), sub(b"XNAM", &[0x25])];
        let root = node(b"Stacked\0", &[], &[(b"PRCB", &[3, 0, 0, 0, 0, 0, 0, 0])]);
        let seek = node(b"Sequence\0", &[IN_AREA], &[(b"PRCB", &[0; 8])]);
        let greet = |rows: &[&str]| node(b"Simultaneous\0", rows, &[(b"PNAM", b"ForceGreet\0"), (b"PKC2", &[0])]);
        let travel = node(b"Procedure\0", &[], &[(b"PNAM", b"Travel\0"), (b"PKC2", &[1]), (b"PKC2", &[0xFF])]);
        let inputs = vec![sub(b"UNAM", &[0]), sub(b"BNAM", b"Topic\0")];
        let vanilla = [head(b"ForceGreet\0"), root.clone(), seek.clone(), greet(&[NEAR, DETECTED]), travel.clone(), inputs.clone()].concat();
        let tree = [root.clone(), seek, greet(&[IN_AREA, NEAR, DETECTED]), travel.clone()].concat();
        assert_eq!(greet_template(&vanilla, GREET_IN_AREA, false).unwrap(), [head(b"B21_ForceGreetInArea\0"), tree.clone(), inputs.clone()].concat());
        let sequence = node(b"Sequence\0", &[], &[(b"PRCB", &[2, 0, 0, 0, 0, 0, 0, 0])]);
        assert_eq!(greet_template(&vanilla, GREET_FROM_LOCATION, true).unwrap(), [head(b"B21_ForceGreetFromLocation\0"), sequence, travel, tree, inputs.clone()].concat());
        assert!(greet_template(&[root, greet(&[DETECTED]), inputs].concat(), GREET_IN_AREA, false).is_none());
    }

    #[test]
    fn the_follow_template_drops_the_refusal_to_follow_the_player() {
        let sub = |sig: &[u8; 4], data: &[u8]| Sub { sig: *sig, data: data.to_vec() };
        let not_player = sub(b"CTDA", &hex("00000000000000004800000007000000000000000600000000000000ffffffff"));
        let pack = |eid: &[u8], rows: &[Sub]| [&[sub(b"EDID", eid), sub(b"ANAM", b"Procedure\0"), sub(b"CITC", &(rows.len() as u32).to_le_bytes())], rows, &[sub(b"PNAM", b"Follow\0")]].concat();
        let vanilla = pack(b"FollowNPC\0", &[not_player]);
        assert_eq!(follow_template(&vanilla).unwrap(), pack(b"B21_FollowPlayer\0", &[]));
        assert!(follow_template(&pack(b"FollowNPC\0", &[])).is_none());
        let mut seeded = world();
        seeded.names.intern(FOLLOW_TEMPLATE_PLUGIN);
        let follow = lower_subs(&seeded, &[(b"PKDT", "001040140100000000100000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "00000000140000000001000000000000"), (b"PKFD", "00000000")]);
        assert_eq!((template(&follow), targets(&follow, &seeded)), (1, vec![("Fallout4.esm".to_string(), 0x14)]));
    }

    const EMPTY_SCRIPT: [(&[u8; 4], &str); 3] = [(b"INAM", "00000000"), (b"SCHR", "0000000000000000000000000000000000000100"), (b"TNAM", "00000000")];

    #[test]
    fn a_force_greet_triggers_in_its_source_trigger_area() {
        let w = world();
        let mut subs: Vec<(&[u8; 4], &str)> = vec![
            (b"PKDT", "001000000F00000000000000"),
            (b"PLDT", "000000006B3B000000000000"),
            (b"PLD2", "000000006B3B000096000000"),
            (b"PSDT", "FFFF00FF00000000"),
            (b"PTDT", "0000000014000000C800000000000000"),
            (b"CTDA", "000000000000000035000000774F0100010000000000000000000000"),
            (b"IDLF", "01"),
            (b"IDLC", "01"),
            (b"IDLT", "00000000"),
            (b"IDLA", "FCB80600"),
            (b"PKDD", "0000C8420000000000000000000000000000000002000000"),
            (b"PLD2", "000000006B3B000096000000"),
            (b"POBA", ""),
        ];
        subs.extend(EMPTY_SCRIPT);
        subs.extend([(b"POEA", ""), (b"INAM", "00000000"), (b"SCHR", "00000000010000000E0000000000000000000100"), (b"SCDA", "15000A0072010073010002002031")]);
        subs.extend([(b"SCTX", "736574204D69737465724275726B655265662E477265657420746F2031"), (b"SCRO", "774F0100"), (b"TNAM", "00000000"), (b"POCA", "")]);
        subs.extend(EMPTY_SCRIPT);
        let burke = lower_subs(&w, &subs);
        assert_eq!(template(&burke), FO4_FORCE_GREET_TEMPLATE_LOCAL);
        assert_eq!((pldt(&burke, 0), pldt(&burke, 1)), ((0, 0), (0, 150)), "wait at the spot; trigger within 150 of it");
        assert_eq!(targets(&burke, &w)[..2], [("FalloutNV.esm".to_string(), 0x3B6B), ("FalloutNV.esm".to_string(), 0x3B6B)]);
        let mut seeded = world();
        seeded.names.intern(GREET_TEMPLATES_PLUGIN);
        assert_eq!(template(&lower_subs(&seeded, &subs)), 1);
        let mut say_to = subs.to_vec();
        say_to.iter_mut().find(|(sig, _)| *sig == b"PKDD").unwrap().1 = "0000C8420000000000000000000000000100000002000000";
        assert_eq!(template(&lower_subs(&seeded, &say_to)), 2, "from where he stands, and still only in the area");
        say_to.retain(|(sig, _)| *sig != b"PLD2");
        assert_eq!(template(&lower_subs(&seeded, &say_to)), FO4_FORCE_GREET_TEMPLATE_LOCAL);
        // MS11MisterBurkeForceGreet waits in his chair (FO3 003B6B).
        let mut at_chair = world_with(&[rec(b"REFR", 0x3B6B, &[(b"NAME", &CHAIR.to_le_bytes())])]);
        at_chair.names.intern(GREET_TEMPLATES_PLUGIN);
        let seated = lower_subs(&at_chair, &subs);
        assert_eq!(template(&seated), 0x09_19D1, "vanilla ForceGreetFromSitting");
        assert_eq!(input_types(&seated), ["Topic", "Location", "SingleRef", "Bool"]);
        assert_eq!(sigs(&seated, b"UNAM").iter().map(|d| d[0]).collect::<Vec<_>>(), [0, 1, 2, 4]);
        assert_eq!(pldt(&seated, 0), (0, 150), "greets within 150 of the chair");
        assert_eq!(targets(&seated, &at_chair)[..2], [("FalloutNV.esm".to_string(), 0x3B6B), ("FalloutNV.esm".to_string(), 0x3B6B)], "the area, then the chair");
        assert_eq!(template(&lower_subs(&at_chair, &subs.iter().filter(|(sig, _)| *sig != b"PLD2").copied().collect::<Vec<_>>())), 1, "no area: he walks to the player");
        // V22WilliamsTalkToPlayerPackage (FNV 17AF93): a radius-0 area around a reference keeps Near Self.
        let williams = lower_subs(&w, &[
            (b"PKDT", "043000010F00000000000000"),
            (b"PLDT", "0000000001B8170000000000"),
            (b"PLD2", "000000007BAF170000000000"),
            (b"PSDT", "FFFF00FF00000000"),
            (b"PTDT", "0000000014000000B004000000000000"),
            (b"PKDD", "0000C842C800000000000000000000000000000000000000"),
            (b"PLD2", "000000007BAF170000000000"),
        ]);
        assert_eq!((template(&williams), pldt(&williams, 1)), (FO4_FORCE_GREET_TEMPLATE_LOCAL, (12, 5000)));
    }

    #[test]
    fn a_find_or_dialogue_aimed_at_an_npc_walks_to_it() {
        let w = world();
        let relief = lower_subs(&w, &[(b"PKDT", "0400000000CD000000000000"), (b"PSDT", "FFFF000000000000"), (b"PTDT", "00000000D63902000000000000000000"), (b"CTDA", "00000000000000004F00000072D50100090000000000000000000000")]);
        assert_eq!((template(&relief), pldt(&relief, 0)), (FO4_TRAVEL_TEMPLATE_LOCAL, (0, 0)));
        assert_eq!(targets(&relief, &w), [("FalloutNV.esm".to_string(), 0x02_39D6)]);
        assert!(relief.rec.warnings.iter().any(|w| w.kind == "legacy_pack_lowered_as_travel_to_its_target"));
        let mabel = lower_subs(&w, &[
            (b"PKDT", "040000000F00000000000000"),
            (b"PSDT", "FFFF00FF00000000"),
            (b"PTDT", "00000000975002009600000000000000"),
            (b"CTDA", "600000000000B4424D00000000000000000000000000000000000000"),
            (b"CTDA", "2000000000000C423A0000008A4E0100000000000000000000000000"),
            (b"PKDD", "000000000000000000000000000000000000000000000000"),
        ]);
        assert_eq!((template(&mabel), pldt(&mabel, 0)), (FO4_TRAVEL_TEMPLATE_LOCAL, (0, 150)));
        assert_eq!(targets(&mabel, &w), [("FalloutNV.esm".to_string(), 0x02_5097)]);
    }

    #[test]
    fn short_pkdd_dialogues_and_finds_of_the_player_force_greet() {
        let w = world();
        let greets = [
            ("000400000FCDCDCD", Some("000000004A7D1000E8030000"), "FFFF00FF00000000", "0000000014000000C8000000", "0000C8420000000000000000"),
            ("001080000F000000", Some("000000004A7D100000000000"), "FFFF00FF00000000", "0000000014000000C800000000000000", "0000C842000000000000000000000000"),
            ("000400000F000000", Some("000000004A7D100000000000"), "FFFF001206000000", "00000000140000000001000000000000", "0000C84200000000000000000000000000000000"),
            ("0004000400CD00000000CDCD", None, "FFFF00FF00000000", "00000000140000009600000000000000", "0000C8420000000000000000000000000000000002000000"),
        ];
        for (pkdt, location, schedule, target, pkdd) in greets {
            let mut subs: Vec<(&[u8; 4], &str)> = vec![(b"PKDT", pkdt), (b"PSDT", schedule), (b"PTDT", target), (b"PKDD", pkdd)];
            subs.extend(location.map(|l| (b"PLDT", l)));
            let greet = lower_subs(&w, &subs);
            assert_eq!(template(&greet), FO4_FORCE_GREET_TEMPLATE_LOCAL, "{pkdt} {pkdd}");
            assert_eq!(sigs(&greet, b"PDTO")[0], [1, 0, 0, 0, b'G', b'R', b'E', b'E'], "{pkdd}");
            assert!(targets(&greet, &w).contains(&("Fallout4.esm".to_string(), 0x14)), "{pkdd}");
        }
    }

    #[test]
    fn oblivion_finds_of_the_player_greet_when_a_runner_has_a_greeting_then() {
        let rec = |sig: &[u8; 4], id: u32, subs: &[(&[u8; 4], Vec<u8>)]| -> Vec<u8> {
            let payload: Vec<u8> = subs.iter().flat_map(|(s, d)| [s.as_slice(), &(d.len() as u16).to_le_bytes(), d].concat()).collect();
            [sig.as_slice(), &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| -> Vec<u8> {
            [b"GRUP".as_slice(), &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat()
        };
        let id = |v: u32| v.to_le_bytes().to_vec();
        let greeting = |info: u32, quest: &str, row: &str, speaker: &str| {
            rec(b"INFO", info, &[(b"QSTI", hex(quest)), (b"CTDA", hex(row)), (b"CTDA", hex(&format!("000000000000803F48000000{speaker}0000000000000000")))])
        };
        let greetings = [
            greeting(0x01_52ED, "8FA30200", "000000000000F0413A0000008FA302000000000000000000", "07390300"),
            greeting(0x07_3479, "A85C0300", "000000000000B6423A000000A85C03000000000000000000", "9A6D0200"),
            greeting(0x07_347A, "A85C0300", "000000000000BE423A000000A85C03000000000000000000", "9A6D0200"),
            greeting(0x04_7632, "1CB11800", "000000000000000032000000000000000000000000000000", "9A6D0200"),
        ];
        let packages = [
            (0x01_52EC, "0034400000000000", "0000000014000000C8000000", "000000000000F0413A0000008FA302000000000000000000"),
            (0x09_7CCB, "0000000000000000", "000000001400000000000000", "000000000000803FE60000000DC802001400000000000000"),
            (0x03_63DA, "0420000000000000", "000000001400000000020000", "000000000000C8423A000000A85C03000000000000000000"),
            (0x07_1F71, "0000000000000000", "000000001400000000000000", "800000000000004401000000A93400000000000000000000"),
        ];
        let subs = |(_, pkdt, ptdt, ctda): (u32, &'static str, &'static str, &'static str)| -> [(&'static [u8; 4], &'static str); 4] { [(b"PKDT", pkdt), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", ptdt), (b"CTDA", ctda)] };
        let bytes = [
            rec(b"TES4", 0, &[(b"HEDR", vec![0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0])]),
            group(*b"PACK", 0, packages.map(|p| rec(b"PACK", p.0, &subs(p).map(|(sig, h)| (sig, hex(h))))).concat()),
            group(*b"NPC_", 0, [(0x03_3907, 0x01_52EC), (0x03_3900, 0x09_7CCB), (0x02_6D9A, 0x03_63DA)].map(|(npc, package)| rec(b"NPC_", npc, &[(b"PKID", id(package))])).concat()),
            group(*b"ACHR", 0, [(0x01_E745, 0x03_3907), (0x01_D5B5, 0x03_3900), (0x02_6D9E, 0x02_6D9A)].map(|(placed, npc)| rec(b"ACHR", placed, &[(b"NAME", id(npc))])).concat()),
            group(*b"DIAL", 0, [rec(b"DIAL", LEGACY_GREETING_TOPIC, &[]), group(LEGACY_GREETING_TOPIC.to_le_bytes(), 7, greetings.concat())].concat()),
        ]
        .concat();
        let config = RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "Oblivion.esm".into(), target_localized: false };
        let w = World::new(config, Arc::new(Plugin::from_bytes("Oblivion.esm", bytes).unwrap()), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let [martin, dawn, audens, armand] = packages.map(|p| lower_subs_of(&w, p.0, Family::Oblivion, &subs(p)));
        assert_eq!((template(&martin), &sigs(&martin, b"PDTO")[0][4..]), (FO4_FORCE_GREET_TEMPLATE_LOCAL, &b"GREE"[..]));
        assert_eq!((template(&dawn), pldt(&dawn, 0)), (FO4_TRAVEL_TEMPLATE_LOCAL, (0, 0)));
        assert_eq!(targets(&dawn, &w), [("Fallout4.esm".to_string(), 0x14)]);
        assert_eq!((template(&audens), pldt(&audens, 0)), (FO4_TRAVEL_TEMPLATE_LOCAL, (0, 512)));
        assert_eq!(template(&armand), FO4_FORCE_GREET_TEMPLATE_LOCAL);
    }

    #[test]
    fn rows_run_on_the_package_target_name_it() {
        let w = world();
        let nova = lower_subs(&w, &[
            (b"PKDT", "000400000F00000000000000"),
            (b"PSDT", "FFFF00FF00000000"),
            (b"PTDT", "000000003C3B00000000000000000000"),
            (b"CTDA", "A00000000000C8414D00000000000000000000000000000000000000"),
            (b"CTDA", "000000000000803F43000000353A0000000000000100000000000000"),
            (b"CTDA", "00000000000000002E00000000000000000000000100000000000000"),
            (b"PKDD", "0000C8420000000000000000000000000000000000000000"),
        ]);
        assert_eq!(template(&nova), FO4_TRAVEL_TEMPLATE_LOCAL);
        let run_on: Vec<(u32, u32)> = sigs(&nova, b"CTDA").iter().map(|row| (u32_at(row, 20), u32_at(row, 24))).collect();
        assert_eq!(run_on, [(0, 0), (RUN_ON_REFERENCE, 0x3B3C), (RUN_ON_REFERENCE, 0x3B3C)]);
    }

    #[test]
    fn a_package_that_holds_placed_actors_in_place_is_named_with_its_runners() {
        let package = 0x01_F08E_u32.to_le_bytes();
        let mut deleted = rec(b"ACHR", 0x01_9FC7, &[(b"NAME", &0x01_56CBu32.to_le_bytes())]);
        deleted.flags = 0x20;
        let w = world_with(&[
            rec(b"NPC_", 0x01_56CB, &[(b"EDID", b"JaniceKaplinski\0"), (b"PKID", &package)]),
            rec(b"ACHR", 0x01_9FC6, &[(b"EDID", b"JaniceKaplinskiRef\0"), (b"NAME", &0x01_56CBu32.to_le_bytes())]),
            deleted,
            rec(b"CREA", 0x0A_0001, &[(b"EDID", b"Runner\0"), (b"PKID", &package)]),
            rec(b"ACRE", 0x0A_0002, &[(b"NAME", &0x0A_0001u32.to_le_bytes())]),
        ]);
        let subs: [(&[u8; 4], &str); 6] = [
            (b"EDID", "4A616E6963654B61706C696E736B6946696E644E5043313100"),
            (b"PKDT", "0400000000CDCDCD"),
            (b"PSDT", "FFFF000B00000000"),
            (b"PTDT", "020000000E00000001000000"),
            (b"CTDA", "020000000000803F43000000ABD6010000000000"),
            (b"CTDA", "02000000000000002E0000000000000000000000"),
        ];
        let janice = lower_subs_as(&w, 0x01_F08E, &subs);
        let stand: Vec<String> = janice.rec.warnings.iter().filter(|w| w.kind == "legacy_pack_placed_actors_stand_in_place").map(ToString::to_string).collect();
        assert_eq!(stand, ["legacy_pack_placed_actors_stand_in_place:JaniceKaplinskiFindNPC11 (2 placed, e.g. JaniceKaplinskiRef): legacy_pack_location_or_target_input_omitted,legacy_pack_sandbox_requires_one_location,legacy_pack_type_0_uses_current_location_travel_fallback"]);
        let unplaced = lower_subs_as(&world(), 0x01_F08E, &subs);
        assert!(unplaced.rec.warnings.iter().all(|w| w.kind != "legacy_pack_placed_actors_stand_in_place"), "no placed runner, nothing to name");
    }

    #[test]
    fn behaviour_flags_apply_only_under_skip_fallout_behavior() {
        let w = world();
        let interrupts = |pkdt: &str| {
            let c = lower_subs_allowing_fallback(&w, &[(b"PKDT", pkdt), (b"PSDT", "FFFF00FF00000000")]);
            u16::from_le_bytes(sigs(&c, b"PKDT")[0][8..10].try_into().unwrap())
        };
        assert_eq!(interrupts("0000000004CD00000000CDCD"), FO4_DEFAULT_INTERRUPT_FLAGS);
        assert_eq!(interrupts("000000000C3D00000200FFFF"), FO4_DEFAULT_INTERRUPT_FLAGS);
        assert_eq!(interrupts("0000000008000000CDCDCDCD"), FO4_DEFAULT_INTERRUPT_FLAGS);
        assert_eq!(interrupts("0230801C0E08340004000001"), 0xFE34);
        assert_eq!(interrupts("001000000FCD04CD00000000"), 0xFE04);
    }

    /// A Dialogue aimed at the player whose location names a form no plugin of the run holds: a failed lowering would ship the
    /// raw FNV record.
    #[test]
    fn a_package_whose_procedure_cannot_be_built_still_gets_the_fo4_layout() {
        let w = world();
        let dean = lower_subs_allowing_fallback(&w, &[(b"PKDT", "000000000F00000000000000"), (b"PLDT", "0000000050ED000180000000"), (b"PSDT", "FFFF00FF01000000"), (b"PTDT", "0000000014000000A00F000000000000"), (b"PKDD", "0000C8420000000000000000000000000000000000000000")]);
        assert_eq!(sigs(&dean, b"PKDT")[0][4], 18, "FO4 package type");
        assert_eq!((template(&dean), pldt(&dean, 0)), (FO4_TRAVEL_TEMPLATE_LOCAL, (2, 0)), "travel at the current location");
        assert_eq!(sigs(&dean, b"PLDT").len(), 1);
        assert_eq!(u32_at(&sigs(&dean, b"PKCU")[0], 0), 4, "the Travel template's input count");
        assert_eq!(sigs(&dean, b"XNAM"), [vec![0x08]]);
        assert!(dean.rec.warnings.iter().any(|w| w.kind == "legacy_pack_procedure_unbuildable_uses_current_location_travel_fallback"));
        let undecodable = lower_subs_allowing_fallback(&w, &[(b"PKDT", "000000001000000000000000"), (b"PLDT", "02000000DEAD000000000000"), (b"PSDT", "FFFF00FF00000000")]);
        assert_eq!((sigs(&undecodable, b"PKDT")[0][4], template(&undecodable)), (18, FO4_TRAVEL_TEMPLATE_LOCAL));
    }

    #[test]
    fn oblivion_packages_lower_like_fnvs() {
        let w = world_with(&[rec(b"ACTI", 0x08_0003, &[(b"EDID", b"Switch\0")]), rec(b"REFR", 0x10_E003, &[(b"NAME", &0x08_0003u32.to_le_bytes())]), rec(b"ACHR", 0x10_E004, &[(b"NAME", &0x7u32.to_le_bytes())])]);
        let lower = |subs: &[(&[u8; 4], &str)]| {
            let mut all = vec![(b"PSDT", "FFFF00FF00000000")];
            all.extend_from_slice(subs);
            lower_subs_of(&w, 0x10_655E, Family::Oblivion, &all)
        };
        const MARKER: &str = "000000004A7D100000020000";
        // Must complete, always run, armor unequipped, use horse; padding bytes are the heap's.
        let wander = lower(&[(b"PKDT", "0420900005CDCDCD"), (b"PLDT", MARKER)]);
        assert_eq!((template(&wander), pkdt(&wander), pldt(&wander, 0)), (FO4_SANDBOX_TEMPLATE_LOCAL, 0x2004, (0, 512)));
        assert_eq!(bools(&wander)[1..6], [0, 0, 1, 1, 1], "no eating or sleeping; chairs are used");
        for (code, at, expected) in [("03", MARKER, FO4_EAT_TEMPLATE_LOCAL), ("04", MARKER, FO4_SLEEP_TEMPLATE_LOCAL), ("00", MARKER, FO4_SANDBOX_TEMPLATE_LOCAL), ("09", MARKER, FO4_TRAVEL_TEMPLATE_LOCAL), ("06", "000000004A63100000000000", FO4_SIT_TEMPLATE_LOCAL)] {
            let c = lower(&[(b"PKDT", &format!("00000000{code}000000")), (b"PLDT", at)]);
            assert_eq!((template(&c), pldt_or_target(&c)), (expected, 0), "type {code}");
        }
        let old = lower(&[(b"PKDT", "042006CD"), (b"PLDT", MARKER), (b"CTDT", "000000000000803F2E0000000000000000000000")]);
        assert_eq!((template(&old), pkdt(&old), sigs(&old, b"CTDA").len(), sigs(&old, b"CTDT").len()), (FO4_TRAVEL_TEMPLATE_LOCAL, 0x2004, 1, 0));
        // A target that is the player's base actor is the player; the target distance is the follow distance.
        let follow = lower(&[(b"PKDT", "0000000001000000"), (b"PTDT", "01000000070000002C010000")]);
        assert_eq!((template(&follow), targets(&follow, &w)), (FO4_FOLLOW_TEMPLATE_LOCAL, vec![("Fallout4.esm".to_string(), 0x14)]));
        let escort = |target: &str| template(&lower(&[(b"PKDT", "0000000002000000"), (b"PLDT", MARKER), (b"PTDT", target)]));
        assert_eq!([escort("0000000004E01000F4010000"), escort("0000000003E0100001000000")], [FO4_ESCORT_TEMPLATE_LOCAL, FO4_TRAVEL_TEMPLATE_LOCAL], "an actor is escorted, an item carried there");
        let use_at = |target: &str| template(&lower(&[(b"PKDT", "0000000008000000"), (b"PLDT", MARKER), (b"PTDT", target)]));
        assert_eq!(use_at("0000000003E0100000000000"), FO4_ACTIVATE_TEMPLATE_LOCAL, "count 0 uses it once");
        assert_eq!([use_at("000000004A7D100001000000"), use_at("020000000C00000000000000"), use_at("020000000B00000000000000")], [FO4_TRAVEL_TEMPLATE_LOCAL, FO4_SANDBOX_TEMPLATE_LOCAL, FO4_TRAVEL_TEMPLATE_LOCAL], "a static, TES4 furniture, TES4 flora");
        let ambush = lower(&[(b"PKDT", "0000000009000000"), (b"PTDT", "000000001400000000000000")]);
        assert_eq!(pldt(&ambush, 0).0, 2, "waits where it is");
    }

    fn pldt_or_target(c: &Cand) -> u32 {
        u32_at(sigs(c, b"PLDT").first().or(sigs(c, b"PTDA").first()).unwrap(), 0)
    }

    #[test]
    fn oblivion_rows_run_on_the_package_target_name_it() {
        use conv_translate::driver::mapper::{EidIndex, Mapper, MapperOptions, MapperState};
        let w = world();
        let get_dead_on_target = "020000000000803F2E000000000000000000000000000000";
        let script_variable = "010000000000803F35000000000000000000000000000000";
        let mut c = lower_subs_of(&w, 0x10_655E, Family::Oblivion, &[(b"PKDT", "0000000000000000"), (b"PSDT", "FFFF00FF00000000"), (b"PTDT", "000000004A7D100000000000"), (b"CTDA", get_dead_on_target), (b"CTDA", script_variable)]);
        let (source, output, fo4) = (c.source.plugin, 100, 101);
        let mut state = MapperState::new(MapperOptions { source, output, target_masters: vec![fo4], plugin_names: w.names.names().into(), ..MapperOptions::default() }, Arc::new(EidIndex::default()));
        let mut map = rustc_hash::FxHashMap::default();
        map.insert(FormKey { plugin: source, local: STATIC_REF }, FormKey { plugin: output, local: STATIC_REF });
        crate::translate::conditions::normalize_record_conditions(&Mapper { state: &mut state, map: &mut map }, &mut c, Family::Oblivion, "");
        let rows = sigs(&c, b"CTDA");
        assert_eq!((rows[0][0], u32_at(&rows[0], 20), u32_at(&rows[0], 24)), (0, RUN_ON_REFERENCE, 0x0100_0000 | STATIC_REF));
        assert_eq!(rows[1], crate::translate::conditions::never_condition(1));
    }
}

