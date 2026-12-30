//! FO76-era fixes to RACE records (whole-plugin, every source game). Every race: without source behaviors
//! (see [`build`]), FO76 third-person gun subgraphs become FO4's `Actors\Character\Behaviors\*Weapon*`
//! graphs. A race with no movement defaults links its unique `<Actor>_Default_MT` MOVT as WKMV (also as FLMV
//! when it flies or floats). DATA acceleration/deceleration in (0, 0.2) is raised to FO4's floor 0.2.
//! Creature races ([`race_rule_applies`]) get further repairs in the order the rules run; the last points any
//! behavior-project MODL that falls back to another actor's project at the inferred (or overridden: CatPet,
//! Lesser Devil, Scorched) project.

use conv_core::error::ConversionError;
use std::ops::Range;

use conv_core::plugin::{Rec, Sub, Sig};
use conv_core::world::{FormKey, World};
use rustc_hash::FxHashMap;

use super::creature::{
    ACTOR_TYPE_CREATURE, ACTOR_TYPE_HUMANLIKE, ACTOR_TYPE_SUPER_MUTANT, edid, has_keyword, race_rule_applies, zstring,
};
use super::{RACE, u16_at, u32_at};
use super::{BuildCtx, Outcome, Rules, per_record};
use conv_core::engine::RuleFactory;
use super::support::MemberOrder;

pub const FIX_RACE_RECORDS: RuleFactory = RuleFactory { name: "fix_creature_race_records", build: |c| super::rule_set(build(c)) };

struct RaceRecords {
    source_behaviors: bool,
    order: MemberOrder,
}

/// FO76 -> FO4 runs with a mod folder and the extracted source tree route FO76's own behavior graphs
/// (`fo76_behaviors`), so the gun-subgraph and H2H rewrites stay off there.
fn build(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.target_game != "fo4" {
        return Ok(None);
    }
    let source_behaviors = ctx.source_game.eq_ignore_ascii_case("fo76")
        && ctx.target_game.eq_ignore_ascii_case("fo4")
        && ctx.mod_path.is_some()
        && ctx.source_extracted_dir.is_some();
    Ok(Some(Box::new(RaceRecords { source_behaviors, order: MemberOrder::for_game(ctx.target_game)? })))
}

const SGNM: Sig = *b"SGNM";
const SAPT: Sig = *b"SAPT";
const SAKD: Sig = *b"SAKD";
const STKD: Sig = *b"STKD";
const SRAF: Sig = *b"SRAF";
const MODL: Sig = *b"MODL";
const MNAM: Sig = *b"MNAM";
const FNAM: Sig = *b"FNAM";

const ATKD_MIN: usize = 44;
const ATKD_FLAGS: usize = 12;
const ATKD_ANGLE: usize = 16;
const ATKD_FO76_ONLY_BITS: u32 = 0x40 | 0x100 | 0x200 | 0x400;
const ACTOR_TYPE_ANIMAL: u32 = 0x013798;
const RAGDOLL_ON_DEATH: u32 = 0x24A03C;
const MIDDLE_HAND_EQUIP_SLOT: u32 = 0x01A02F;
const ALT_ATTACK_SLOT_1: u32 = 0x136255;
const VNAM_KEEP: u32 = 0xFFFF_8000 | 512 | 4096 | 8192 | 16384;
const VNAM_ARMED_HUMANOID: u32 = 1 | 2 | 4 | 8 | 16 | 32 | 64 | 128 | 256 | 1024 | 2048;
const PHWT_ROWS: usize = 43;
const INJURED_RIGHT: u32 = 0x030B00;
const INJURED_LEFT: u32 = 0x030B01;
/// RACE.DATA at FO4's form version 131: `flags` then the two movement rates follow 8 floats.
const DATA_FLAGS: usize = 32;
const DATA_RATES: [usize; 2] = [36, 40];
const RACE_FLIES: u32 = 0x80;
const MIN_MOVEMENT_RATE: f32 = 0.2;
const POWER_ARMOR_RACE: u32 = 0x01D31E;
const RAD_ROACH_RACE: u32 = 0x04716C;

const HUMAN_PROJECT: &str = "actors\\Character\\RaiderProject.hkx";
const CAT_PET_PROJECT: &str = "Actors\\Cat_Pet\\Cat_PetProject.hkx";
const POWER_ARMOR_PROJECT: &str = "Actors\\PowerArmor\\PowerArmorProject.hkx";

type Movement = FxHashMap<String, Option<(u32, bool)>>;

impl Rules for RaceRecords {
    fn run(&self, world: &mut World<'_>) -> Outcome {
        let movement = movement_index(world);
        let donor = power_armor_donor(world);
        let ids = per_record(world, &[RACE], |w, rec| self.fix(w, &movement, donor.as_deref(), rec));
        let mut out = Outcome::default();
        out.report.changed(FIX_RACE_RECORDS.name, ids.len());
        out
    }
}

impl RaceRecords {
    fn fix(&self, w: &World, movement: &Movement, donor: Option<&[Sub]>, mut rec: Rec) -> Option<Rec> {
        let original = rec.clone();
        if !self.source_behaviors {
            normalize_weapon_subgraphs(&mut rec);
        }
        link_movement(&self.order, movement, &mut rec);
        raise_movement_rates(&mut rec);
        let project = if race_rule_applies(&rec) {
            let inferred = infer_project(&rec);
            fix_creature_race(w, &mut rec, self.source_behaviors);
            if self.source_behaviors && race_key(&rec).as_deref() == Some("mirelurkspawn") {
                borrow_radroach_graphs(&self.order, &mut rec);
            }
            if let Some(donor) = donor {
                seed_power_armor(&mut rec, donor);
            }
            inferred
        } else {
            // Scorched carry ActorTypeNPC, so only the explicit override reaches humanoid races.
            project_override(&rec).map(str::to_string)
        };
        if let Some(project) = project {
            for sub in rec.subs.iter_mut().filter(|s| s.sig == MODL) {
                let end = sub.data.iter().position(|b| *b == 0).unwrap_or(sub.data.len());
                if std::str::from_utf8(&sub.data[..end]).is_ok_and(|path| is_fallback_project(path, &project)) {
                    sub.data = zdata(&project);
                }
            }
        }
        (rec != original).then_some(rec)
    }
}

fn fix_creature_race(w: &World, rec: &mut Rec, source_behaviors: bool) {
    fix_attack_data(rec);
    if !has_keyword(rec, ACTOR_TYPE_HUMANLIKE) && !has_keyword(rec, ACTOR_TYPE_SUPER_MUTANT) && has_keyword(rec, ACTOR_TYPE_CREATURE) {
        append_keyword(rec, ACTOR_TYPE_ANIMAL);
    }
    // FO4 gives RagdollOnDeath to the rad ant alone: it borrows the roach project's death clips.
    if race_key(rec).as_deref() == Some("radant") {
        append_keyword(rec, RAGDOLL_ON_DEATH);
    }
    mask_equipment_flags(rec);
    fix_floater_nodes(rec);
    pad_phoneme_weights(rec);
    if let Some((male, female)) = male_female_pair(&rec.subs, 0, b"ANAM") {
        copy_path(rec, male, female);
    }
    if let Some((male, female)) = second_pair_start(&rec.subs).and_then(|start| male_female_pair(&rec.subs, start, &MODL)) {
        copy_path(rec, male, female);
    }
    strip_target_keyword_blocks(rec);
    normalize_ambushhole_path(rec);
    normalize_snallygaster_keywords(rec);
    collapse_duplicate_blocks(w, rec);
    if !source_behaviors {
        add_h2h_paths(rec);
    }
}

/// FO4's mirelurk hatchling is a RadRoachRace actor. FO76 gave it a copy of that race, and the private copy of the roach's
/// nested graph never starts in FO4: the hatchling hangs in the air. Like the rad ant, it borrows the roach's graphs.
fn borrow_radroach_graphs(order: &MemberOrder, rec: &mut Rec) {
    rec.subs.retain(|s| !is_subgraph_sig(&s.sig) && s.sig != *b"SRAC");
    order.insert(rec, Sub { sig: *b"SRAC", data: RAD_ROACH_RACE.to_le_bytes().to_vec() });
}

fn zdata(text: &str) -> Vec<u8> {
    let mut data = text.as_bytes().to_vec();
    data.push(0);
    data
}

fn path(sub: &Sub) -> String {
    zstring(&sub.data)
}

fn engine_lower(path: &str) -> String {
    path.replace('/', "\\").to_ascii_lowercase()
}

fn low24(data: &[u8]) -> Option<u32> {
    u32_at(data, 0).filter(|raw| *raw != 0).map(|raw| raw & 0x00FF_FFFF)
}

fn f32_at(data: &[u8], at: usize) -> Option<f32> {
    data.get(at..at + 4).map(|b| f32::from_le_bytes(b.try_into().unwrap()))
}

fn actor_key(eid: &str, suffix: &str) -> Option<String> {
    let key: String = eid.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect();
    key.strip_suffix(suffix).filter(|k| !k.is_empty()).map(str::to_string)
}

fn race_key(rec: &Rec) -> Option<String> {
    actor_key(&edid(rec)?, "race")
}

fn segments(path: &str) -> Vec<&str> {
    path.split(['\\', '/']).filter(|s| !s.is_empty()).collect()
}

fn leaf_is(path: &str, leaf: &str) -> bool {
    path.rsplit(['\\', '/']).next().is_some_and(|last| last.eq_ignore_ascii_case(leaf))
}

fn not_shared(dir: &str) -> bool {
    !dir.eq_ignore_ascii_case("Shared") && !dir.eq_ignore_ascii_case("Character")
}

fn actor_of_graph(path: &str) -> Option<&str> {
    let s = segments(path);
    (s.len() >= 4 && s[0].eq_ignore_ascii_case("Actors") && s[2].eq_ignore_ascii_case("Behaviors") && not_shared(s[1]))
        .then(|| s[1])
}

fn actor_of_animations(path: &str) -> Option<&str> {
    let s = segments(path);
    (s.len() >= 3 && s[0].eq_ignore_ascii_case("Actors") && s[2].eq_ignore_ascii_case("Animations") && not_shared(s[1]))
        .then(|| s[1])
}

fn actor_of_project(path: &str) -> Option<&str> {
    let s = segments(path);
    (is_project_path(path) && not_shared(s[1])).then(|| s[1])
}

fn is_project_path(path: &str) -> bool {
    let s = segments(path);
    s.len() == 3 && s[0].eq_ignore_ascii_case("Actors") && s[2].to_ascii_lowercase().ends_with(".hkx")
}

fn same_runtime_path(a: &str, b: &str) -> bool {
    a.replace('\\', "/").eq_ignore_ascii_case(&b.replace('\\', "/"))
}

/// FO76 GunBehavior-family subgraphs -> FO4's WeaponBehavior contract.
fn normalize_weapon_subgraphs(rec: &mut Rec) {
    let mut blocks: Vec<(usize, Vec<u32>)> = Vec::new();
    let mut pending = Vec::new();
    let mut flagged = false;
    for (i, sub) in rec.subs.iter().enumerate() {
        match sub.sig {
            SGNM => {
                blocks.push((i, std::mem::take(&mut pending)));
                flagged = false;
            }
            SAKD => {
                let Some(kw) = low24(&sub.data) else { continue };
                match blocks.last_mut().filter(|_| !flagged) {
                    Some(block) => block.1.push(kw),
                    None => pending.push(kw),
                }
            }
            SRAF if !blocks.is_empty() => flagged = true,
            _ => {}
        }
    }
    for (at, keywords) in blocks {
        if let Some(graph) = fo4_weapon_graph(&path(&rec.subs[at]), &keywords) {
            rec.subs[at].data = zdata(&graph);
        }
    }
}

fn fo4_weapon_graph(path: &str, keywords: &[u32]) -> Option<String> {
    let path = path.replace('/', "\\");
    if path.to_ascii_lowercase().contains("\\_1stperson\\") {
        return None;
    }
    let file = match path.rsplit_once('\\')?.1.to_ascii_lowercase().as_str() {
        "gunbehavior.hkx"
        | "biggunwrappingbehavior.hkx"
        | "shouldermountedgunwrappingbehavior.hkx"
        | "boslauncherwrappingbehavior.hkx"
        | "binocularbehavior.hkx"
        | "binocularinjuredwrappingbehavior.hkx" => "WeaponBehavior.hkx",
        "nohandikgunwrappingbehavior.hkx" => "NoHandIKWeaponWrappingBehavior.hkx",
        "nohandikrelaxedgunwrappingbehavior.hkx" => "NoHandIKRelaxedWeaponWrappingBehavior.hkx",
        "chargeupwrappinggunbehavior.hkx" => "ChargeUpWrappingWeaponBehavior.hkx",
        "leginjuredgunwrappingbehavior.hkx" => {
            match (keywords.contains(&INJURED_RIGHT), keywords.contains(&INJURED_LEFT)) {
                (true, true) => "BothArmInjuredWeaponWrappingBehavior.hkx",
                (true, false) => "RightArmInjuredWeaponWrappingBehavior.hkx",
                (false, true) => "LeftArmInjuredWeaponWrappingBehavior.hkx",
                (false, false) => "WeaponBehavior.hkx",
            }
        }
        _ => return None,
    };
    Some(format!("Actors\\Character\\Behaviors\\{file}"))
}

fn movement_index(w: &World) -> Movement {
    let mut index = Movement::default();
    for id in w.target_form_ids(b"MOVT") {
        let Some(movt) = w.target_record(id) else { continue };
        let Some(key) = edid(&movt).and_then(|eid| actor_key(&eid, "defaultmt")) else { continue };
        let floats = movt.subs.iter().any(|s| s.sig == *b"JNAM" && f32_at(&s.data, 0).is_some_and(|h| h != 0.0));
        index.entry(key).and_modify(|e| *e = None).or_insert(Some((id, floats)));
    }
    index
}

fn link_movement(order: &MemberOrder, movement: &Movement, rec: &mut Rec) {
    let Some(Some((movt, floats))) = race_key(rec).and_then(|key| movement.get(&key).copied()) else { return };
    let (has_default, has_fly) = (rec.has(b"WKMV"), rec.has(b"FLMV"));
    let flies = rec.subs.iter().any(|s| s.sig == *b"DATA" && u32_at(&s.data, DATA_FLAGS).is_some_and(|f| f & RACE_FLIES != 0));
    let needs_fly = floats || flies;
    if has_default && (has_fly || !needs_fly) {
        return;
    }
    if !has_default {
        order.insert(rec, Sub { sig: *b"WKMV", data: movt.to_le_bytes().to_vec() });
    }
    if needs_fly && !has_fly {
        order.insert(rec, Sub { sig: *b"FLMV", data: movt.to_le_bytes().to_vec() });
    }
}

/// FO76 drove some creatures server-side, so their rates are inert (ScorchBeast 0.01) and FO4's
/// controller never gets them walking. An explicit 0.0 is left alone.
fn raise_movement_rates(rec: &mut Rec) {
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"DATA") {
        for at in DATA_RATES {
            if f32_at(&sub.data, at).is_some_and(|rate| rate > 0.0 && rate < MIN_MOVEMENT_RATE) {
                sub.data[at..at + 4].copy_from_slice(&MIN_MOVEMENT_RATE.to_le_bytes());
            }
        }
    }
}

fn project_override(rec: &Rec) -> Option<&'static str> {
    let eid = edid(rec)?;
    if eid.eq_ignore_ascii_case("CatPetRace") {
        Some(CAT_PET_PROJECT)
    } else if eid.eq_ignore_ascii_case("XPD_LesserDevilRace") {
        // The Lesser Devil inherits the Jersey Devil's blocks and rig (all 125 bones); its FO76
        // female row names the Deathclaw project, which binds 5.
        Some("Actors\\JerseyDevil\\JerseyDevil.hkx")
    } else if eid.eq_ignore_ascii_case("ScorchedRace") {
        // The converted ScorchedProject aims ~90 degrees up; FO4's human project works because the
        // Scorched rig has all 128 Character bones (MoleMiner shares 5: never extend this to it).
        Some(HUMAN_PROJECT)
    } else {
        None
    }
}

fn infer_project(rec: &Rec) -> Option<String> {
    if let Some(project) = project_override(rec) {
        return Some(project.to_string());
    }
    let mut actors: Vec<String> = Vec::new();
    for sub in &rec.subs {
        let path = match sub.sig {
            SGNM | SAPT => path(sub),
            _ => continue,
        };
        let actor = if sub.sig == SGNM { actor_of_graph(&path) } else { actor_of_animations(&path) };
        if let Some(actor) = actor.filter(|a| !actors.iter().any(|seen| seen.eq_ignore_ascii_case(a))) {
            actors.push(actor.to_string());
        }
    }
    let actor = match actors.len() {
        1 => actors.remove(0),
        0 if has_subgraph_template_race(rec) => skeleton_actor(rec)?,
        _ => return None,
    };
    let existing = rec.subs.iter().filter(|s| s.sig == MODL).map(path).find(|p| {
        actor_of_project(p).is_some_and(|found| found.eq_ignore_ascii_case(&actor))
    });
    Some(existing.map(|p| p.replace('/', "\\")).unwrap_or_else(|| {
        let file = if actor.eq_ignore_ascii_case("RadHog") { format!("{actor}.hkx") } else { format!("{actor}Project.hkx") };
        format!("Actors\\{actor}\\{file}")
    }))
}

fn has_subgraph_template_race(rec: &Rec) -> bool {
    rec.subs.iter().any(|s| s.sig == *b"SRAC" && low24(&s.data).is_some_and(|l| l != 0))
}

fn skeleton_actor(rec: &Rec) -> Option<String> {
    let (male, _) = male_female_pair(&rec.subs, 0, b"ANAM")?;
    let path = path(&rec.subs[male]);
    let s = segments(&path);
    let ok = s.len() >= 4
        && s[0].eq_ignore_ascii_case("Actors")
        && s[2].eq_ignore_ascii_case("CharacterAssets")
        && s.last()?.to_ascii_lowercase().ends_with(".nif")
        && not_shared(s[1]);
    ok.then(|| s[1].to_string())
}

/// A behavior-project path that is not `project` but stands in for it: another actor's project, or (for the
/// human override) any project; CatPet's own `CatPet.hkx` counts as a fallback too.
fn is_fallback_project(path: &str, project: &str) -> bool {
    if same_runtime_path(path, project) {
        return false;
    }
    if same_runtime_path(project, HUMAN_PROJECT) {
        return is_project_path(path);
    }
    let (Some(actor), Some(inferred)) = (actor_of_project(path), actor_of_project(project)) else { return false };
    if actor.eq_ignore_ascii_case("Cat_Pet")
        && same_runtime_path(project, CAT_PET_PROJECT)
        && segments(path).last().is_some_and(|f| f.eq_ignore_ascii_case("CatPet.hkx"))
    {
        return true;
    }
    !actor.eq_ignore_ascii_case(inferred)
}

/// FO76 keeps base locomotion in the project chain and FO4 in RACE subgraph blocks, so a converted race on
/// FO4's power-armor project T-poses. Donor rows go in front of the race's own blocks, copied verbatim; with
/// no block to anchor on, nothing is inserted.
fn seed_power_armor(rec: &mut Rec, donor: &[Sub]) {
    if has_subgraph_template_race(rec)
        || !rec.subs.iter().any(|s| s.sig == MODL && same_runtime_path(&path(s), POWER_ARMOR_PROJECT))
        || rec.subs.iter().any(|s| s.sig == SGNM && path(s).to_ascii_lowercase().contains("mtbehavior"))
    {
        return;
    }
    let Some(at) = rec.subs.iter().position(|s| is_subgraph_sig(&s.sig)) else { return };
    rec.subs.splice(at..at, donor.iter().cloned());
}

/// FO4 `PowerArmorRace`'s subgraph rows from the first master that has it (when it has an SGNM).
/// shortcut: rows are copied without renumbering, right while every master lists Fallout4.esm first.
fn power_armor_donor(w: &World) -> Option<Vec<Sub>> {
    let rec = w.masters.iter().find_map(|m| {
        let index = m.masters.iter().chain([&m.name]).position(|n| n.eq_ignore_ascii_case("Fallout4.esm"))?;
        m.read(((index as u32) << 24) | POWER_ARMOR_RACE)
    })?;
    let rows: Vec<Sub> = rec.subs.into_iter().filter(|s| is_subgraph_sig(&s.sig)).collect();
    rows.iter().any(|s| s.sig == SGNM).then_some(rows)
}

fn fix_attack_data(rec: &mut Rec) {
    let mut pending: Option<usize> = None;
    for i in 0..rec.subs.len() {
        let sub = &mut rec.subs[i];
        if sub.sig == *b"ATKD" {
            if sub.data.len() >= ATKD_MIN {
                let flags = u32_at(&sub.data, ATKD_FLAGS).unwrap();
                sub.data[ATKD_FLAGS..ATKD_FLAGS + 4].copy_from_slice(&(flags & !ATKD_FO76_ONLY_BITS).to_le_bytes());
            }
            pending = Some(i);
        } else if sub.sig == *b"ATKE" {
            let event = path(sub).to_ascii_lowercase();
            let angle = [("backward", 180.0f32), ("left", -90.0), ("right", 90.0)]
                .into_iter()
                .find(|(dir, _)| event.contains(dir))
                .map(|(_, a)| a);
            if let (Some(at), Some(angle)) = (pending.take(), angle) {
                let atkd = &mut rec.subs[at].data;
                if atkd.len() >= ATKD_MIN && f32_at(atkd, ATKD_ANGLE) == Some(0.0) {
                    atkd[ATKD_ANGLE..ATKD_ANGLE + 4].copy_from_slice(&angle.to_le_bytes());
                }
            }
        }
    }
}

fn append_keyword(rec: &mut Rec, low: u32) {
    if has_keyword(rec, low) {
        return;
    }
    let Some(kwda) = rec.subs.iter().position(|s| s.sig == *b"KWDA") else { return };
    rec.subs[kwda].data.extend_from_slice(&low.to_le_bytes());
    let count = (rec.subs[kwda].data.len() / 4) as u32;
    match rec.subs.iter_mut().find(|s| s.sig == *b"KSIZ") {
        Some(ksiz) if ksiz.data.len() >= 4 => ksiz.data[..4].copy_from_slice(&count.to_le_bytes()),
        Some(ksiz) => ksiz.data = count.to_le_bytes().to_vec(),
        None => rec.subs.insert(kwda, Sub { sig: *b"KSIZ", data: count.to_le_bytes().to_vec() }),
    }
}

fn mask_equipment_flags(rec: &mut Rec) {
    let keep = if has_keyword(rec, ACTOR_TYPE_HUMANLIKE) || has_keyword(rec, ACTOR_TYPE_SUPER_MUTANT) {
        VNAM_KEEP | VNAM_ARMED_HUMANOID
    } else {
        VNAM_KEEP
    };
    let Some(vnam) = rec.subs.iter_mut().find(|s| s.sig == *b"VNAM") else { return };
    if let Some(flags) = u32_at(&vnam.data, 0) {
        vnam.data[..4].copy_from_slice(&(flags & keep).to_le_bytes());
    }
}

fn fix_floater_nodes(rec: &mut Rec) {
    if race_key(rec).as_deref() != Some("floater") {
        return;
    }
    let mut repair = false;
    for sub in &mut rec.subs {
        if sub.sig == *b"QNAM" {
            repair = low24(&sub.data).is_some_and(|l| l == MIDDLE_HAND_EQUIP_SLOT || l == ALT_ATTACK_SLOT_1);
        } else if sub.sig == *b"ZNAM" {
            if repair && zstring(&sub.data) != "ProjectileNode" {
                sub.data = zdata("ProjectileNode");
            }
            repair = false;
        }
    }
}

fn pad_phoneme_weights(rec: &mut Rec) {
    if !rec.has(b"PHTN") {
        return;
    }
    let existing = rec.subs.iter().filter(|s| s.sig == *b"PHWT").count();
    if existing >= PHWT_ROWS {
        return;
    }
    let Some(last) = rec.subs.iter().rposition(|s| s.sig == *b"PHWT").or_else(|| rec.subs.iter().rposition(|s| s.sig == *b"PHTN"))
    else {
        return;
    };
    let zero = Sub { sig: *b"PHWT", data: vec![0; 64] };
    rec.subs.splice(last + 1..last + 1, std::iter::repeat_n(zero, PHWT_ROWS - existing));
}

fn male_female_pair(subs: &[Sub], start: usize, payload: &Sig) -> Option<(usize, usize)> {
    let mut male = None;
    let mut state = 0;
    for (i, sub) in subs.iter().enumerate().skip(start) {
        match state {
            0 if sub.sig == MNAM => state = 1,
            1 if sub.sig == *payload => {
                male = Some(i);
                state = 2;
            }
            1 if sub.sig == FNAM => return None,
            2 if sub.sig == FNAM => state = 3,
            3 if sub.sig == *payload => return male.map(|m| (m, i)),
            _ => {}
        }
    }
    None
}

fn second_pair_start(subs: &[Sub]) -> Option<usize> {
    let male = subs.iter().position(|s| s.sig == MNAM)?;
    let female = male + 1 + subs[male + 1..].iter().position(|s| s.sig == FNAM)?;
    (female + 1 < subs.len()).then_some(female + 1)
}

fn copy_path(rec: &mut Rec, from: usize, to: usize) {
    let (male, female) = (path(&rec.subs[from]), path(&rec.subs[to]));
    if male != female && !male.is_empty() && !female.is_empty() {
        rec.subs[to].data = zdata(&male);
    }
}

fn is_subgraph_sig(sig: &Sig) -> bool {
    [SGNM, SAKD, SAPT, STKD, SRAF].contains(sig)
}

fn blocks(rec: &Rec, through_sraf: bool) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, sub) in rec.subs.iter().enumerate() {
        if sub.sig == SGNM {
            if let Some(s) = start {
                out.push(s..i);
            }
            start = Some(i);
        } else if let Some(s) = start {
            if through_sraf && sub.sig == SRAF {
                out.push(s..i + 1);
                start = None;
            } else if !is_subgraph_sig(&sub.sig) {
                out.push(s..i);
                start = None;
            }
        }
    }
    out.extend(start.map(|s| s..rec.subs.len()));
    out
}

fn block_paths<'a>(rec: &'a Rec, block: &Range<usize>, sig: Sig) -> impl Iterator<Item = String> + 'a {
    rec.subs[block.clone()].iter().filter(move |s| s.sig == sig).map(path)
}

fn is_snallygaster_graph(rec: &Rec, block: &Range<usize>) -> bool {
    block_paths(rec, block, SGNM).any(|p| actor_of_graph(&p).is_some_and(|a| a.eq_ignore_ascii_case("Snallygaster")))
}

fn has_animation_path(rec: &Rec, block: &Range<usize>, lower: &str) -> bool {
    block_paths(rec, block, SAPT).any(|p| engine_lower(&p) == lower)
}

fn is_snallygaster_base(rec: &Rec, block: &Range<usize>) -> bool {
    is_snallygaster_graph(rec, block) && has_animation_path(rec, block, "actors\\snallygaster\\animations")
}

fn is_core_base_block(rec: &Rec, block: &Range<usize>) -> bool {
    let mut graph_actor: Option<String> = None;
    let mut has_base = false;
    for sub in &rec.subs[block.clone()] {
        let p = path(sub);
        if sub.sig == SGNM {
            let Some(actor) = actor_of_graph(&p) else { continue };
            let file = segments(&p).last().map(|f| f.to_ascii_lowercase()).unwrap_or_default();
            if file.contains("core") || file == "deathclaweverything.hkx" {
                graph_actor = Some(actor.to_ascii_lowercase());
            }
        } else if sub.sig == SAPT {
            let s = segments(&p);
            let base = (s.len() == 3 && s[0].eq_ignore_ascii_case("Actors") && s[2].eq_ignore_ascii_case("Animations"))
                .then(|| s[1].to_ascii_lowercase());
            has_base |= base.is_some() && base == graph_actor;
        }
    }
    graph_actor.is_some() && has_base
}

fn is_shared_ambush_block(rec: &Rec, block: &Range<usize>) -> bool {
    block_paths(rec, block, SGNM).any(|p| engine_lower(&p) == "actors\\shared\\behaviors\\ambushbehavior.hkx")
        && block_paths(rec, block, SAPT).any(|p| actor_of_animations(&p).is_some())
}

/// STKD-gated blocks target furniture keywords FO4 cannot satisfy after conversion: drop them with their
/// preceding SAKD/STKD gate, except core blocks (keep, lose the gate) and shared ambush blocks.
fn strip_target_keyword_blocks(rec: &mut Rec) {
    let blocks = blocks(rec, true);
    let snallygaster_base = blocks.iter().any(|b| is_snallygaster_base(rec, b));
    let mut drop = vec![false; rec.subs.len()];
    for block in &blocks {
        let ambush_hole = snallygaster_base
            && is_snallygaster_graph(rec, block)
            && has_animation_path(rec, block, "actors\\snallygaster\\animations\\ambushhole");
        if !ambush_hole && !rec.subs[block.clone()].iter().any(|s| s.sig == STKD) {
            continue;
        }
        if !ambush_hole && is_core_base_block(rec, block) {
            block.clone().filter(|&i| rec.subs[i].sig == STKD).for_each(|i| drop[i] = true);
        } else if ambush_hole || !is_shared_ambush_block(rec, block) {
            drop[block.clone()].fill(true);
            for i in (0..block.start).rev() {
                if rec.subs[i].sig != SAKD && rec.subs[i].sig != STKD {
                    break;
                }
                drop[i] = true;
            }
        }
    }
    let mut i = 0;
    rec.subs.retain(|_| (!drop[i], i += 1).0);
}

fn normalize_ambushhole_path(rec: &mut Rec) {
    if rec.subs.iter().any(|s| s.sig == SAPT && engine_lower(&path(s)).ends_with("\\animations")) {
        return;
    }
    let found = rec.subs.iter().enumerate().filter(|(_, s)| s.sig == SAPT).find_map(|(i, s)| {
        let p = path(s);
        engine_lower(&p).rfind("\\ambushhole").map(|pos| (i, p[..pos].to_string()))
    });
    if let Some((i, parent)) = found {
        rec.subs[i].data = zdata(&parent);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Snallygaster {
    Base,
    InjuredRight,
    InjuredLeft,
    InjuredBoth,
}

fn snallygaster_kind(rec: &Rec, block: &Range<usize>) -> Option<Snallygaster> {
    if !is_snallygaster_graph(rec, block) {
        return None;
    }
    let mut base = false;
    let mut injured = None;
    for p in block_paths(rec, block, SAPT).map(|p| engine_lower(&p)) {
        match p.strip_prefix("actors\\snallygaster\\animations") {
            Some("") => base = true,
            Some("\\injured\\rightleg") => injured = Some(Snallygaster::InjuredRight),
            Some("\\injured\\leftleg") => injured = Some(Snallygaster::InjuredLeft),
            Some("\\injured\\bothlegs" | "\\injured\\boothlegs") => injured = Some(Snallygaster::InjuredBoth),
            _ => {}
        }
    }
    injured.or(base.then_some(Snallygaster::Base))
}

fn normalize_snallygaster_keywords(rec: &mut Rec) {
    let blocks = blocks(rec, false);
    if !blocks.iter().any(|b| is_snallygaster_base(rec, b)) {
        return;
    }
    let mut classified: Vec<(Snallygaster, Range<usize>)> = Vec::new();
    for block in blocks {
        if let Some(kind) = snallygaster_kind(rec, &block).filter(|k| !classified.iter().any(|(seen, _)| seen == k)) {
            classified.push((kind, block));
        }
    }
    classified.sort_by_key(|(_, b)| b.start);
    if classified.len() < 2 || classified.windows(2).any(|p| p[0].1.end != p[1].1.start) {
        return;
    }
    let mut rows = Vec::new();
    let mut changed = false;
    use Snallygaster::*;
    for (kind, keywords) in [
        (Base, &[INJURED_RIGHT][..]),
        (InjuredRight, &[INJURED_LEFT][..]),
        (InjuredLeft, &[INJURED_LEFT, INJURED_RIGHT][..]),
        (InjuredBoth, &[][..]),
    ] {
        let Some((_, block)) = classified.iter().find(|(k, _)| *k == kind) else { continue };
        let original = &rec.subs[block.clone()];
        let mut normalized: Vec<Sub> = original.iter().filter(|s| s.sig != SAKD).cloned().collect();
        normalized.extend(keywords.iter().map(|k| Sub { sig: SAKD, data: k.to_le_bytes().to_vec() }));
        changed |= normalized != original;
        rows.extend(normalized);
    }
    if changed {
        let range = classified[0].1.start..classified.last().unwrap().1.end;
        rec.subs.splice(range, rows);
    }
}

#[derive(PartialEq)]
enum KeyValue {
    Path(String),
    Form(Option<FormKey>),
    Bytes(Vec<u8>),
}

fn collapse_duplicate_blocks(w: &World, rec: &mut Rec) {
    let blocks = blocks(rec, false);
    if blocks.len() < 2 {
        return;
    }
    let key = |block: &Range<usize>| -> Vec<(Sig, KeyValue)> {
        rec.subs[block.clone()]
            .iter()
            .map(|s| {
                let value = match s.sig {
                    SGNM | SAPT => KeyValue::Path(engine_lower(&path(s))),
                    SAKD | STKD => KeyValue::Form(u32_at(&s.data, 0).filter(|r| *r != 0).map(|r| w.target_key(r))),
                    _ => KeyValue::Bytes(s.data.clone()),
                };
                (s.sig, value)
            })
            .collect()
    };
    let mut drop = vec![false; rec.subs.len()];
    let mut last: Option<Vec<(Sig, KeyValue)>> = None;
    for block in &blocks {
        let current = key(block);
        if last.as_ref() == Some(&current) {
            drop[block.clone()].fill(true);
        } else {
            last = Some(current);
        }
    }
    let mut i = 0;
    rec.subs.retain(|_| (!drop[i], i += 1).0);
}

/// FO4's shared MTBehavior takes unarmed locomotion from the creature's `H2H` folder; FO76 role-0 blocks do
/// not list it, so unarmed creatures never move. Reuse the race's own H2H path (never invent one), before a
/// trailing `Shared` row, unless some locomotion block already lists it.
fn add_h2h_paths(rec: &mut Rec) {
    let Some(h2h) = rec.subs.iter().filter(|s| s.sig == SAPT).map(path).find(|p| leaf_is(p, "H2H")) else { return };
    let locomotion: Vec<Range<usize>> = blocks(rec, true)
        .into_iter()
        .filter(|b| {
            rec.subs[b.clone()].iter().find(|s| s.sig == SRAF).is_none_or(|s| u16_at(&s.data, 0).is_none_or(|role| role == 0))
        })
        .collect();
    if locomotion.iter().any(|b| block_paths(rec, b, SAPT).any(|p| p.eq_ignore_ascii_case(&h2h))) {
        return;
    }
    let mut at: Vec<usize> = locomotion
        .iter()
        .filter_map(|b| {
            let last = b.clone().filter(|&i| rec.subs[i].sig == SAPT).last()?;
            Some(if leaf_is(&path(&rec.subs[last]), "Shared") { last } else { last + 1 })
        })
        .collect();
    at.sort_unstable();
    for i in at.into_iter().rev() {
        rec.subs.insert(i, Sub { sig: SAPT, data: zdata(&h2h) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(sig: &[u8; 4], text: &str) -> Sub {
        Sub { sig: *sig, data: zdata(text) }
    }

    fn u(sig: &[u8; 4], value: u32) -> Sub {
        Sub { sig: *sig, data: value.to_le_bytes().to_vec() }
    }

    fn race(subs: Vec<Sub>) -> Rec {
        Rec { sig: RACE, form_id: 0x0700_0800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn sgnm_paths(rec: &Rec) -> Vec<String> {
        rec.subs.iter().filter(|s| s.sig == SGNM).map(path).collect()
    }

    #[test]
    fn gun_subgraphs_take_fo4_weapon_graphs_keyed_by_injury_keywords() {
        let mut rec = race(vec![
            z(b"SGNM", "Actors\\Character\\Behaviors\\GunBehavior.hkx"),
            u(b"SRAF", 0),
            u(b"SAKD", INJURED_RIGHT),
            z(b"SGNM", "Actors/Character/Behaviors/LegInjuredGunWrappingBehavior.hkx"),
            u(b"SAKD", INJURED_LEFT),
            u(b"SRAF", 0),
            z(b"SGNM", "Actors\\Character\\_1stPerson\\Behaviors\\GunBehavior.hkx"),
            z(b"SGNM", "Actors\\Character\\Behaviors\\MTBehavior.hkx"),
        ]);
        normalize_weapon_subgraphs(&mut rec);
        assert_eq!(
            sgnm_paths(&rec),
            [
                "Actors\\Character\\Behaviors\\WeaponBehavior.hkx",
                "Actors\\Character\\Behaviors\\BothArmInjuredWeaponWrappingBehavior.hkx",
                "Actors\\Character\\_1stPerson\\Behaviors\\GunBehavior.hkx",
                "Actors\\Character\\Behaviors\\MTBehavior.hkx",
            ]
        );
    }

    #[test]
    fn the_mirelurk_hatchling_borrows_the_radroach_graphs() {
        let mut rec = race(vec![
            z(b"SGNM", "Actors\\Shared\\Behaviors\\RadroachSharedCoreWrappingBehavior.hkx"),
            z(b"SAPT", "Actors\\RadRoach\\Animations"),
            Sub { sig: SRAF, data: vec![1, 0, 0, 0] },
            Sub { sig: *b"PTOP", data: vec![0; 4] },
        ]);
        borrow_radroach_graphs(&MemberOrder::for_game("fo4").unwrap(), &mut rec);
        let sigs: Vec<Sig> = rec.subs.iter().map(|s| s.sig).filter(|s| s != b"EDID").collect();
        assert_eq!(sigs, [*b"SRAC", *b"PTOP"]);
        assert!(has_subgraph_template_race(&rec));
    }

    #[test]
    fn h2h_path_goes_before_trailing_shared_in_locomotion_blocks_only() {
        let mut rec = race(vec![
            z(b"SGNM", "Actors\\Character\\Behaviors\\MTBehavior.hkx"),
            z(b"SAPT", "Actors\\MoleMiner\\Animations\\MT"),
            z(b"SAPT", "Actors\\MoleMiner\\Animations\\Shared"),
            u(b"SRAF", 0),
            z(b"SGNM", "Actors\\Character\\Behaviors\\MeleeBehavior.hkx"),
            z(b"SAPT", "Actors\\MoleMiner\\Animations\\H2H"),
            u(b"SRAF", 3),
        ]);
        add_h2h_paths(&mut rec);
        let paths: Vec<String> = rec.subs[..4].iter().filter(|s| s.sig == SAPT).map(path).collect();
        assert_eq!(paths, ["Actors\\MoleMiner\\Animations\\MT", "Actors\\MoleMiner\\Animations\\H2H", "Actors\\MoleMiner\\Animations\\Shared"]);
        assert_eq!(rec.subs.len(), 8);
        add_h2h_paths(&mut rec);
        assert_eq!(rec.subs.len(), 8);
    }
}
