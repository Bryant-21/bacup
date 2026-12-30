//! Starfield quest-runtime records in FO4's layouts (pre hook): QUST general data, stages, aliases and the
//! Starfield-only blocks (rewards, mission board, planet requests); DIAL subtypes; INFO response data with
//! the animation / head-tracking blocks dropped; SCEN flags, phases, actors and actions (a Move becomes a row of the
//! scene's `Fusion:SceneMoves` script; Camera, FX, Animation and Timeline actions go with a counted warning). Conditions are
//! `conditions::lower_conditions`'s; the Story Manager graph is `conv_world::story_manager`'s.

use conv_codecs::vmad::{Member, Object, PROPERTY_EDITED, Property, Script, Tail, Value, Vmad};
use conv_codecs::{Codec, Game};
use conv_rules_fo76::translate::dialogue::{ensure_xdi_scene_keyword, XDI_MASTER_NAME, XDI_SCENE_KEYWORD_FORM_ID};
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_rules_fo76::translate::quests::qust_alias_forced_reference_is_null;
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, Warning, World};

use super::util::{STARFIELD_METERS_TO_FO4_UNITS, warning};
use crate::fo4_starfield::conditions::fo4_story_event;

pub fn lower(world: &World, c: &mut Cand) -> Outcome {
    let mut out = Outcome::KEEP;
    let sig = c.rec.sig;
    if !matches!(&sig, b"QUST" | b"DIAL" | b"INFO" | b"SCEN") {
        return out;
    }
    let info_group = c.rec.flags & INFO_GROUP_FLAG != 0;
    edit(c, |es| {
        let entries = std::mem::take(es);
        *es = match &sig {
            b"QUST" => quest(world, entries, &mut out.warnings),
            b"DIAL" => topic(entries),
            b"INFO" => info(world, entries, info_group),
            _ => scene(world, entries, &mut out.warnings),
        };
    });
    out
}

const INFO_GROUP_FLAG: u32 = 0x40;

fn le(e: &Entry) -> u64 {
    e.data.iter().take(8).rev().fold(0, |acc, &b| acc << 8 | u64::from(b))
}

/// Rewrites an integer field in place at its own width.
fn map_int(e: &mut Entry, f: impl Fn(u64) -> u64) {
    let width = e.data.len().min(8);
    let v = f(le(e));
    e.data[..width].copy_from_slice(&v.to_le_bytes()[..width]);
}

/// Each `(from, to)` bit of `v` moved; bits not listed are cleared.
fn move_bits(v: u64, table: &[(u32, u32)]) -> u64 {
    table.iter().filter(|(from, _)| v >> from & 1 != 0).fold(0, |acc, (_, to)| acc | 1 << to)
}

fn renamed(mut e: Entry, sig: &[u8; 4]) -> Entry {
    e.sig = *sig;
    e
}

fn source_edid(world: &World, e: &Entry) -> Option<String> {
    let key = match e.sites.first() {
        Some((0, SiteKind::FormRef(k))) => *k,
        _ => world.source_key(u32::from_le_bytes(e.data.get(..4)?.try_into().ok()?))?,
    };
    (world.names.name(key.plugin).eq_ignore_ascii_case(&world.source.name)).then_some(())?;
    let rec = world.source.read((world.source.own_index() << 24) | key.local)?;
    rec.first(b"EDID").map(|d| String::from_utf8_lossy(d.split(|&b| b == 0).next().unwrap_or(&[])).to_ascii_lowercase())
}

/// FO4 quest type from the Starfield `QTYP` keyword's EditorID: Main (1), Miscellaneous (6), everything
/// else Side Quests (7).
fn quest_type(edid: &str) -> u8 {
    if edid.contains("main") {
        1
    } else if edid.contains("misc") {
        6
    } else {
        7
    }
}

/// FO4 alias flag bits Starfield keeps with the same meaning (bit 16 is unused on Starfield ref aliases,
/// Allow Explored ≈ Allow Cleared on location aliases; bits 25+ are Starfield-only).
const REF_ALIAS_FLAGS: u64 = 0x01FE_FFFF;
const LOCATION_ALIAS_FLAGS: u64 = 0x01FF_FFFF;
const STAGE_FLAGS: u8 = 0x0F;
const ALIAS_OPTIONAL: u64 = 0x2;
const ALIAS_FILLS: [&[u8; 4]; 9] = [b"ALFR", b"ALUA", b"ALFA", b"ALCO", b"ALEQ", b"ALNA", b"ALFE", b"ALFL", b"CTDA"];

/// FO4 leaves an alias with neither a fill nor conditions empty for a script to fill, and a required one that is empty stops the
/// quest from starting.
fn empty_alias_is_optional(out: &mut [Entry]) {
    let Some(start) = out.iter().rposition(|e| e.is(b"ALST") || e.is(b"ALLS")) else { return };
    let alias = &mut out[start..];
    if !alias.iter().any(|e| ALIAS_FILLS.contains(&&e.sig)) {
        alias.iter_mut().filter(|e| e.is(b"FNAM")).for_each(|e| map_int(e, |v| v | ALIAS_OPTIONAL));
    }
}

/// `SpaceshipLinkedInterior` and `SpaceshipLinkedExterior`: a location alias with one stands for the inside or the deck of
/// the ship in another alias.
const SHIP_LOCATION_KEYWORDS: [u32; 2] = [0x0055E9, 0x00662F];

/// FO4 has no ships, so these location aliases stay empty.
fn ship_location_aliases(world: &World, es: &[Entry]) -> Vec<u64> {
    let mut current = None;
    let mut found = Vec::new();
    for e in es {
        match &e.sig {
            b"ALLS" => current = Some(le(e)),
            b"ALED" => current = None,
            b"KNAM" if world.source_key(le(e) as u32).is_some_and(|k| SHIP_LOCATION_KEYWORDS.contains(&k.local)) => found.extend(current),
            _ => {}
        }
    }
    found
}

#[derive(PartialEq)]
enum Alias {
    None,
    Reference,
    Location,
}

fn quest(world: &World, es: Vec<Entry>, warnings: &mut Vec<Warning>) -> Vec<Entry> {
    let ty = es.iter().find(|e| e.is(b"QTYP")).and_then(|e| source_edid(world, e)).map_or(0, |edid| quest_type(&edid));
    let ships = ship_location_aliases(world, &es);
    let mut out: Vec<Entry> = Vec::with_capacity(es.len());
    let (mut alias, mut collection) = (Alias::None, None::<u32>);
    let (mut reward, mut planet, mut matching_create) = (false, false, false);
    let mut warn = |w: &str| warnings.push(warning(w));
    for mut e in es {
        let sig = e.sig;
        if reward && matches!(&sig, b"QSRD" | b"QRXP" | b"QRCR" | b"QRRD" | b"CTDA" | b"CIS1" | b"CIS2") {
            continue;
        }
        reward = false;
        if planet && matches!(&sig, b"CTDA" | b"CIS1" | b"CIS2" | b"LNAM") {
            continue;
        }
        planet = false;
        // A fill from a Starfield-only event reads the Script Event B21_ToTheStars sends in its place (the
        // Story Manager stage gates its branch on `B21_SMEvent_<event>`), with the same R1/R2/L1 members.
        if sig == *b"ALFE" && e.data.len() == 4 && fo4_story_event([e.data[0], e.data[1], e.data[2], e.data[3]]).is_none() {
            e.data.copy_from_slice(b"SCPT");
        }
        match alias {
            Alias::Reference => match &sig {
                b"ALFG" | b"ALLR" | b"ALNR" | b"SCCM" | b"ALTM" => continue,
                // Script-filled: FO4 has no fill subrecord then.
                b"ALFR" if qust_alias_forced_reference_is_null(&e) => continue,
                // A required alias that finds nothing stops the quest.
                b"ALFA" if ships.contains(&le(&e)) => {
                    if let Some(flags) = out.iter_mut().rfind(|e| e.is(b"FNAM")) {
                        map_int(flags, |v| v | ALIAS_OPTIONAL);
                    }
                }
                b"ALUB" => {
                    warn("starfield_alias_unique_base_form_dropped");
                    continue;
                }
                b"ALCM" => {
                    matching_create = true;
                    warn("starfield_alias_create_matching_ref_dropped");
                    continue;
                }
                b"ALCA" if matching_create => {
                    matching_create = false;
                    continue;
                }
                b"ALCS" => {
                    warn("starfield_alias_in_collection_match_dropped");
                    continue;
                }
                // FO4 near-alias types are Linked From / Linked Ref only.
                b"ALNT" if le(&e) > 1 => {
                    if out.last().is_some_and(|l| l.is(b"ALNA")) {
                        out.pop();
                    }
                    warn("starfield_alias_near_alias_type_dropped");
                    continue;
                }
                b"FNAM" => map_int(&mut e, |v| v & REF_ALIAS_FLAGS),
                // FO4 order: ALDN, ALFV, ALDI.
                b"ALFV" if out.last().is_some_and(|l| l.is(b"ALDI")) => {
                    let at = out.len() - 1;
                    out.insert(at, e);
                    continue;
                }
                b"ALED" => {
                    empty_alias_is_optional(&mut out);
                    (alias, collection, matching_create) = (Alias::None, None, false);
                }
                _ => {}
            },
            Alias::Location => match &sig {
                b"ALFG" | b"ALSY" | b"ALPN" | b"ALKF" | b"ALDN" => continue,
                b"ALPS" => {
                    planet = true;
                    continue;
                }
                b"FNAM" => map_int(&mut e, |v| v & LOCATION_ALIAS_FLAGS),
                b"ALED" => {
                    empty_alias_is_optional(&mut out);
                    alias = Alias::None;
                }
                _ => {}
            },
            Alias::None => match &sig {
                b"QTYP" | b"FTYP" | b"QTLM" | b"QSRC" | b"QDUP" | b"NAM3" | b"SCFC" | b"NAM1" | b"SCCM" | b"QMTY" | b"QMSU" | b"QMDT"
                | b"QMDP" | b"QMDS" | b"KSIZ" | b"KWDA" | b"ALAM" => continue,
                // FO4 keeps a quest with a non-dormant location dormant and creates its scenes and topics only
                // after the VM has bound script properties, so scripts naming them (NAT transit) would hold None.
                b"LNAM" => continue,
                b"QSRD" => {
                    reward = true;
                    continue;
                }
                b"DNAM" if e.data.len() >= 5 => e = quest_data(&e, ty),
                b"ENAM" if e.data.len() == 4 && fo4_story_event([e.data[0], e.data[1], e.data[2], e.data[3]]).is_none() => {
                    warn("starfield_quest_story_event_dropped");
                    continue;
                }
                b"INDX" if e.data.len() == 4 => e.data[2] &= STAGE_FLAGS,
                b"ALST" => alias = Alias::Reference,
                b"ALLS" => alias = Alias::Location,
                b"ALCS" => collection = Some(le(&e) as u32),
                // A collection without its reference alias: FO4 reads the alias that follows ALMI.
                b"ALED" if collection.is_some() => {
                    out.extend(collection_alias(collection.take().unwrap()));
                    continue;
                }
                _ => {}
            },
        }
        out.push(e);
    }
    out
}

/// Starfield `DNAM` (flags u32, priority, 7 unused) as FO4's (flags u16, priority, unused, delay, type, 3 unused).
fn quest_data(e: &Entry, ty: u8) -> Entry {
    let mut data = vec![0u8; 12];
    data[..2].copy_from_slice(&e.data[..2]);
    data[2] = e.data[4];
    data[8] = ty;
    Entry { sig: *b"DNAM", data, kind: Kind::Fitted, sites: Vec::new() }
}

fn collection_alias(id: u32) -> Vec<Entry> {
    vec![
        Entry::uint(b"ALST", id),
        Entry::str(b"ALID", &format!("RefCollection{id}")),
        Entry::uint(b"FNAM", 0x2),
        Entry { sig: *b"VTCK", data: vec![0; 4], kind: Kind::None, sites: Vec::new() },
        Entry::none(b"ALED"),
    ]
}

/// Starfield → FO4 `DIAL.DATA` subtype by name (xEdit wbDefinitionsSF1 / wbDefinitionsFO4); a Starfield
/// subtype FO4 lacks (ships, EM shock, smuggling, vehicles, ...) becomes Custom (0).
fn fo4_dial_subtype(sf: u16) -> u16 {
    match sf {
        0..=30 => sf,
        32..=36 => sf - 1,
        38 => 36,
        40..=48 => sf - 3,
        75..=86 => sf - 29,
        96..=134 => sf - 37,
        143..=169 => sf - 45,
        _ => 0,
    }
}

fn topic(es: Vec<Entry>) -> Vec<Entry> {
    es.into_iter()
        .filter(|e| !matches!(&e.sig, b"ANAM" | b"TIFL"))
        .map(|mut e| {
            if e.is(b"DATA") && e.data.len() == 4 {
                let subtype = fo4_dial_subtype(u16::from_le_bytes([e.data[2], e.data[3]]));
                e.data[2..4].copy_from_slice(&subtype.to_le_bytes());
            }
            e
        })
        .collect()
}

/// Response flags whose bit FO4 gives another meaning (Needs Review → ForceGreet Hello, bit 9 → Force
/// Subtitle, Don't Gray Out → Requires post-processing).
const STARFIELD_ONLY_INFO_FLAGS: u8 = 0x80;
const STARFIELD_ONLY_INFO_FLAGS_HIGH: u8 = 0x02 | 0x10;
const NO_ALIAS: [u8; 4] = (-1i32).to_le_bytes();

fn info(world: &World, es: Vec<Entry>, group: bool) -> Vec<Entry> {
    let mut out = Vec::with_capacity(es.len());
    let (mut animation, mut head_tracking, mut response) = (false, false, 0u8);
    for mut e in es {
        if animation {
            animation = !e.is(b"XNAM");
            continue;
        }
        match &e.sig {
            // Response animation (with its own conditions) up to its XNAM end marker.
            b"BNAM" => {
                animation = true;
                continue;
            }
            b"HNAM" => {
                head_tracking = !head_tracking;
                continue;
            }
            b"HTID" | b"FNAM" | b"PNAM" if head_tracking => continue,
            b"TROT" | b"TROI" | b"RVSH" | b"WED0" | b"COCT" | b"NAM8" | b"SCSP" | b"PERK" => continue,
            b"ENAM" if !group && e.data.len() == 4 => {
                e.data[0] &= !STARFIELD_ONLY_INFO_FLAGS;
                e.data[1] &= !STARFIELD_ONLY_INFO_FLAGS_HIGH;
            }
            b"TRDA" => {
                response = response.saturating_add(1);
                e = response_data(world, &e, response);
            }
            _ => {}
        }
        out.push(e);
    }
    out
}

/// Starfield `TRDA` (emotion, WEM id, emotion out) as FO4's (emotion, response number, sound, unused,
/// interrupt percentage, camera target / location alias = none).
fn response_data(world: &World, e: &Entry, number: u8) -> Entry {
    let mut data = vec![0u8; 20];
    let mut sites = Vec::new();
    match e.sites.iter().find(|(off, _)| *off == 0) {
        Some((_, site)) => {
            data[..4].copy_from_slice(&e.data[..4]);
            sites.push((0, site.clone()));
        }
        None if e.data.len() >= 4 => {
            let raw = u32::from_le_bytes(e.data[..4].try_into().unwrap());
            match world.source_key(raw).filter(|_| raw != u32::MAX) {
                Some(k) => {
                    data[..4].copy_from_slice(&k.local.to_le_bytes());
                    sites.push((0, SiteKind::FormRef(k)));
                }
                None => data[..4].copy_from_slice(&raw.to_le_bytes()),
            }
        }
        None => {}
    }
    data[4] = number;
    data[12..16].copy_from_slice(&NO_ALIAS);
    data[16..20].copy_from_slice(&NO_ALIAS);
    Entry { sig: *b"TRDA", data, kind: Kind::Fitted, sites }
}

/// Scene flags: Begin on Quest Start, Stop on Quest End, Interruptible, Player Dialogue, Prevent Player
/// Exit, Disable Dialogue Camera, No Follower Idle Chatter.
const SCENE_FLAGS: &[(u32, u32)] = &[(0, 0), (1, 1), (3, 4), (4, 5), (5, 6), (10, 11), (11, 12)];
const HAS_PLAYER_DIALOGUE: u64 = 0x20;
const DISABLE_DIALOGUE_CAMERA: u64 = 0x800;
/// Actor flags: No Player Activation, Optional, Run Only Scene Packages, No Command State.
const ACTOR_FLAGS: &[(u32, u32)] = &[(0, 0), (1, 1), (3, 2), (4, 3)];
const ACTOR_BEHAVIOUR_FLAGS: u64 = 0xFF;
const PHASE_FLAGS: u64 = 0x07;
/// The one scene actor FO4 knows without an alias. Starfield has more (-3 and below, for a voice or a wait that belongs to nobody);
/// FO4 removes those and their actions, and a phase that waits for one never ends.
const PLAYER_ACTOR: i32 = -2;
const FO4_VNAM_SIZE: usize = 16;
const ACTION_NAMES: [&str; 11] = ["Dialogue", "Package", "Timer", "PlayerDialogue", "StartScene", "Radio", "Move", "Camera", "FX", "Animation", "Timeline"];

/// Converted dialogue stays in the player's view. `BGSScene::QAllowDialogueCamera`: a player-dialogue scene
/// allows FO4's dialogue camera unless 0x800, any other scene only with it.
fn without_dialogue_camera(flags: u64) -> u64 {
    if flags & HAS_PLAYER_DIALOGUE != 0 { flags | DISABLE_DIALOGUE_CAMERA } else { flags & !DISABLE_DIALOGUE_CAMERA }
}

#[derive(PartialEq, Clone, Copy)]
enum Section {
    Top,
    Phase,
    Between,
    Action,
    Tail,
}

fn scene_actor(e: &Entry) -> i32 {
    le(e) as i32
}

const MOVE_ACTION: u64 = 6;
/// FusionPapyrus's scene script: moves actors when a phase starts.
const SCENE_MOVES_SCRIPT: &[u8] = b"Fusion:SceneMoves";
const PLAYER_REF: u32 = 0x14;

/// Who a Move action moves or where to: a placed reference or an alias of the scene's quest.
#[derive(Clone, Copy)]
enum Place {
    Ref(u32),
    Alias(i16),
}

struct SceneMove {
    phase: i32,
    mover: Place,
    target: Place,
    /// Right, forward, up of the target, in FO4 units.
    offset: [f32; 3],
}

/// `None` for an action without a target (test scenes have some).
fn scene_move(action: &[Entry]) -> Option<SceneMove> {
    let field = |sig: &[u8; 4]| action.iter().find(|e| e.is(sig)).map_or(0, |e| le(e) as u32);
    let flags = field(b"FLMV").to_le_bytes()[0];
    let alias = |index: i32| match index {
        PLAYER_ACTOR => Some(Place::Ref(PLAYER_REF)),
        index => i16::try_from(index).ok().filter(|index| *index >= 0).map(Place::Alias),
    };
    let target = if flags & 0x20 != 0 { Some(field(b"REPL")).filter(|id| *id != 0).map(Place::Ref) } else { alias(field(b"ALLA") as i32) };
    let offset = |sig, negative: u8| {
        let units = f32::from_bits(field(sig)) * STARFIELD_METERS_TO_FO4_UNITS;
        if flags & negative != 0 { -units } else { units }
    };
    Some(SceneMove {
        phase: field(b"SNAM") as i32,
        mover: alias(field(b"ALID") as i32)?,
        target: target?,
        offset: [offset(b"VCLR", 0x04), offset(b"HNAM", 0x02), offset(b"VNML", 0x80)],
    })
}

/// Adds [`SCENE_MOVES_SCRIPT`] with one struct per move; `quest` owns the aliases.
fn attach_scene_moves(out: &mut Vec<Entry>, moves: &[SceneMove], quest: u32) {
    let member = |name: &str, value| Member { name: name.as_bytes().to_vec(), flags: PROPERTY_EDITED, value };
    let place = |of: &str, place| match place {
        Place::Ref(form_id) => member(&format!("{of}Ref"), Value::Object(Object { form_id, alias: -1, unused: 0 })),
        Place::Alias(alias) => member(&format!("{of}Alias"), Value::Object(Object { form_id: quest, alias, unused: 0 })),
    };
    let rows = moves
        .iter()
        .map(|m| {
            let mut row = vec![member("Phase", Value::Int(m.phase)), place("Mover", m.mover), place("Target", m.target)];
            row.extend(["Right", "Forward", "Up"].iter().zip(m.offset).filter(|(_, v)| *v != 0.0).map(|(name, v)| member(name, Value::Float(v))));
            row
        })
        .collect();
    let script = Script {
        name: SCENE_MOVES_SCRIPT.to_vec(),
        flags: 0,
        properties: vec![Property { name: b"Moves".to_vec(), flags: PROPERTY_EDITED, value: Value::StructArray(rows) }],
    };
    if let Some(entry) = out.iter_mut().find(|e| e.is(b"VMAD")) {
        if let Some(mut vmad) = entry.raw().and_then(|raw| Vmad::parse(raw, (Game::Starfield, *b"SCEN"))) {
            vmad.scripts.push(script);
            entry.data = vmad.encode();
        }
        return;
    }
    let vmad = Vmad { game: Game::Starfield, version: 6, object_format: 2, scripts: vec![script], tail: Tail::None };
    let at = out.iter().position(|e| e.is(b"EDID")).map_or(0, |i| i + 1);
    out.insert(at, Entry::bytes(b"VMAD", &vmad.encode()));
}

/// The SCEN in FO4's layout; a scene with a player choice gains the XDI scene keyword (when XDI.esm is a
/// master), whose menu lists the choices merged onto the fourth slot (`conv_translate::tail::xdi`).
fn scene(world: &World, es: Vec<Entry>, warnings: &mut Vec<Warning>) -> Vec<Entry> {
    let mut out = Vec::with_capacity(es.len());
    let mut section = Section::Top;
    let mut action: Vec<Entry> = Vec::new();
    let mut has_actor = es.iter().take_while(|e| !e.is(b"ANAM")).any(|e| e.is(b"ALID") && scene_actor(e) >= PLAYER_ACTOR);
    let mut dropping_actor = false;
    let mut moves = Vec::new();
    for mut e in es {
        let sig = e.sig;
        if section == Section::Action {
            let end = e.is(b"ANAM") && e.data.is_empty();
            action.push(e);
            if end {
                let action = std::mem::take(&mut action);
                if le(&action[0]) == MOVE_ACTION {
                    moves.extend(scene_move(&action));
                } else {
                    out.extend(lower_action(action, warnings));
                }
                section = Section::Between;
            }
            continue;
        }
        match (section, &sig) {
            (Section::Top, b"FNAM") => map_int(&mut e, |v| without_dialogue_camera(move_bits(v, SCENE_FLAGS))),
            (Section::Top | Section::Between, b"HNAM") => section = Section::Phase,
            (Section::Phase, b"HNAM") => section = Section::Between,
            (Section::Phase, b"FNAM") => map_int(&mut e, |v| v & PHASE_FLAGS),
            (Section::Phase, b"SPMV") => continue,
            (Section::Top | Section::Between, b"ALID") => {
                let nobody = scene_actor(&e) < PLAYER_ACTOR;
                dropping_actor = nobody && has_actor;
                if dropping_actor {
                    continue;
                }
                if nobody {
                    map_int(&mut e, |_| PLAYER_ACTOR as u32 as u64);
                    has_actor = true;
                }
            }
            (Section::Top | Section::Between, b"LNAM" | b"DNAM") if dropping_actor => continue,
            (Section::Top | Section::Between, b"LNAM") => map_int(&mut e, |v| move_bits(v, ACTOR_FLAGS)),
            (Section::Top | Section::Between, b"DNAM") => map_int(&mut e, |v| v & ACTOR_BEHAVIOUR_FLAGS),
            (Section::Top | Section::Between, b"ANAM") => {
                section = Section::Action;
                action.push(e);
                continue;
            }
            (Section::Top | Section::Between, b"PNAM") => section = Section::Tail,
            (Section::Tail, b"VNAM") if e.data.len() > FO4_VNAM_SIZE => {
                e.data.truncate(FO4_VNAM_SIZE);
                e.kind = Kind::Bytes;
            }
            (Section::Tail, b"BOLV" | b"SCPI" | b"JNAM" | b"SCPP" | b"SCSP" | b"SPMA" | b"SPEX" | b"SPRK" | b"SPRW" | b"SPRP" | b"SPDF" | b"SPPQ" | b"SPKW" | b"SPKY" | b"SPPK" | b"DEVT") => continue,
            _ => {}
        }
        out.push(e);
    }
    if !action.is_empty() {
        warnings.push(warning("starfield_scene_action_unterminated"));
    }
    if !moves.is_empty() {
        let quest = out.iter().rfind(|e| e.is(b"PNAM")).map_or(0, |e| le(e) as u32);
        attach_scene_moves(&mut out, &moves, quest);
    }
    if let Some(plugin) = world.names.get(XDI_MASTER_NAME).filter(|_| out.iter().any(|e| [b"PTOP", b"NTOP", b"NETO", b"QTOP"].contains(&&e.sig))) {
        ensure_xdi_scene_keyword(FormKey { plugin, local: XDI_SCENE_KEYWORD_FORM_ID }, &mut out);
    }
    out
}

/// One Starfield action (type `ANAM` … end `ANAM`) as an FO4 action, or nothing (a counted warning).
fn lower_action(mut es: Vec<Entry>, warnings: &mut Vec<Warning>) -> Vec<Entry> {
    let end = es.pop().expect("an action ends with its ANAM marker");
    let ty = es.first().map_or(u64::MAX, le);
    let header_end = es.iter().position(|e| e.is(b"ENAM")).map_or(es.len(), |i| i + 1);
    let body = es.split_off(header_end);
    let mut out: Vec<Entry> = es.into_iter().filter(|e| !e.is(b"SNOT")).collect();
    for e in out.iter_mut().filter(|e| e.is(b"ALID") && scene_actor(e) < PLAYER_ACTOR) {
        map_int(e, |_| PLAYER_ACTOR as u32 as u64);
    }
    let keep = |body: Vec<Entry>, sigs: &[&[u8; 4]]| body.into_iter().filter(|e| sigs.contains(&&e.sig)).collect::<Vec<_>>();
    match ty {
        0 => out.extend(keep(body, &[b"DATA", b"DMAX", b"DMIN", b"HTID", b"VENC"])),
        1 => out.extend(keep(body, &[b"PNAM"])),
        2 => out.extend(keep(body, &[b"SNAM", b"SCQS", b"TNAM"])),
        3 => {
            let (entries, subtype_flags) = player_dialogue(body);
            if let Some(flags) = out.iter_mut().find(|e| e.is(b"FNAM")) {
                map_int(flags, |v| v | subtype_flags);
            }
            out.extend(entries);
        }
        4 => out.extend(body.into_iter().filter_map(|e| match &e.sig {
            b"STSC" => Some(renamed(e, b"LCEP")),
            b"ACTV" => Some(renamed(e, b"INTT")),
            b"LCEP" | b"INTT" | b"SSPN" | b"CITC" | b"CTDA" | b"CIS1" | b"CIS2" | b"HTID" => Some(e),
            _ => None,
        })),
        5 => {
            map_int(&mut out[0], |_| 6);
            out.extend(keep(body, &[b"DATA", b"VENC"]));
        }
        _ => {
            let name = ACTION_NAMES.get(ty as usize).copied().unwrap_or("Unknown");
            warnings.push(warning(&format!("starfield_scene_action_dropped:{name}")));
            return Vec::new();
        }
    }
    out.push(end);
    out
}

#[derive(Default)]
struct Choice {
    player: Option<Entry>,
    player_subtype: Option<Entry>,
    npc_subtype: Option<Entry>,
    npc: Option<Entry>,
}

/// Action flags that make FO4 read a slot's dialogue subtype: player positive, negative, neutral, question
/// (bits 7, 8, 9, 11), then NPC (27 … 30).
const PLAYER_SUBTYPE_FLAGS: [u64; 4] = [1 << 7, 1 << 8, 1 << 9, 1 << 11];
const NPC_SUBTYPE_FLAGS: [u64; 4] = [1 << 27, 1 << 28, 1 << 29, 1 << 30];

/// Starfield's choice list (`ESCE` player topic … `ESCS` NPC response) in FO4's four fixed slots
/// (positive, negative, neutral, question), in order, with the action flags for the slots' subtypes.
/// Choices past the fourth keep playing: the XDI plan moves their topics' INFOs onto the fourth topics.
fn player_dialogue(body: Vec<Entry>) -> (Vec<Entry>, u64) {
    let (mut choices, mut current, mut target, mut head_tracking) = (Vec::<Choice>::new(), None::<Choice>, None, None);
    for e in body {
        match &e.sig {
            b"ESCE" => {
                choices.extend(current.take());
                current = Some(Choice { player: Some(e), ..Choice::default() });
            }
            b"PPST" => current.get_or_insert_with(Choice::default).player_subtype = Some(e),
            b"PNST" => current.get_or_insert_with(Choice::default).npc_subtype = Some(e),
            b"ESCS" => {
                let mut c = current.take().unwrap_or_default();
                c.npc = Some(e);
                choices.push(c);
            }
            b"DTGT" => target = Some(e),
            b"HTID" => head_tracking = Some(renamed(e, b"DTID")),
            _ => {}
        }
    }
    choices.extend(current);
    choices.truncate(4);
    let slot = |pick: fn(&Choice) -> Option<&Entry>, sigs: [&[u8; 4]; 4]| -> Vec<Entry> {
        choices.iter().zip(sigs).filter_map(|(c, sig)| pick(c).cloned().map(|e| renamed(e, sig))).collect()
    };
    let mut out = slot(|c| c.player.as_ref(), [b"PTOP", b"NTOP", b"NETO", b"QTOP"]);
    out.extend(slot(|c| c.player_subtype.as_ref(), [b"VENC", b"PLVD", b"JOUT", b"DALC"]));
    out.extend(head_tracking);
    out.extend(slot(|c| c.npc.as_ref(), [b"NPOT", b"NNGT", b"NNUT", b"NQUT"]));
    out.extend(slot(|c| c.npc_subtype.as_ref(), [b"NPOS", b"NNGS", b"NNUS", b"NQUS"]));
    out.extend(target);
    let flags = choices.iter().enumerate().fold(0, |acc, (i, c)| {
        acc | if c.player_subtype.is_some() { PLAYER_SUBTYPE_FLAGS[i] } else { 0 } | if c.npc_subtype.is_some() { NPC_SUBTYPE_FLAGS[i] } else { 0 }
    });
    (out, flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;
    use conv_rules_fo76::translate::fields::take;

    fn sigs(es: &[Entry]) -> Vec<String> {
        es.iter().map(|e| String::from_utf8_lossy(&e.sig).into_owned()).collect()
    }

    fn u16e(sig: &[u8; 4], v: u16) -> Entry {
        Entry { sig: *sig, data: v.to_le_bytes().to_vec(), kind: Kind::Uint(2), sites: vec![] }
    }

    #[test]
    fn dial_subtypes_follow_names() {
        assert_eq!(fo4_dial_subtype(30), 30); // Bleed Out
        assert_eq!(fo4_dial_subtype(31), 0); // ElectromagneticShocked
        assert_eq!(fo4_dial_subtype(33), 32); // Death
        assert_eq!(fo4_dial_subtype(44), 41); // Fallback → Retreat
        assert_eq!(fo4_dial_subtype(75), 46); // Steal
        assert_eq!(fo4_dial_subtype(86), 57); // Trespass
        assert_eq!(fo4_dial_subtype(124), 87); // Goodbye
        assert_eq!(fo4_dial_subtype(125), 88); // Hello
        assert_eq!(fo4_dial_subtype(163), 118); // Greeting
        assert_eq!(fo4_dial_subtype(169), 124); // Player Aquire Featured Item
        assert_eq!(fo4_dial_subtype(135), 0); // ship crew
    }

    #[test]
    fn quest_blocks_and_aliases_take_fo4_layout() {
        let w = crate::translate::tests::world();
        let mut dnam = vec![0u8; 12];
        dnam[..4].copy_from_slice(&0x0004_0111u32.to_le_bytes());
        dnam[4] = 50;
        let es = vec![
            Entry::bytes(b"DNAM", &dnam),
            Entry::uint(b"LNAM", 0x01_295A),
            Entry::bytes(b"ENAM", b"DOCK"),
            Entry::str(b"NAM3", "summary"),
            Entry::bytes(b"INDX", &[10, 0, 0x72, 0]),
            Entry::bytes(b"QSDT", &[0]),
            Entry::bytes(b"QSRD", &[0; 4]),
            Entry::bytes(b"CTDA", &[0; 32]),
            Entry::none(b"QSRD"),
            Entry::uint(b"ANAM", 3),
            Entry::uint(b"ALST", 0),
            Entry::str(b"ALID", "Ref"),
            Entry::uint(b"FNAM", 0x8401_0002),
            Entry::none(b"ALFR"),
            Entry::bytes(b"ALFG", &[0; 4]),
            Entry::uint(b"ALCS", 0),
            Entry::uint(b"ALDI", 0),
            Entry::uint(b"ALFV", 0),
            Entry::uint(b"VTCK", 0),
            Entry::none(b"ALED"),
            Entry::uint(b"ALLS", 1),
            Entry::str(b"ALID", "Loc"),
            Entry::uint(b"FNAM", 0),
            Entry::none(b"ALPS"),
            Entry::bytes(b"CTDA", &[0; 32]),
            Entry::uint(b"LNAM", 0),
            Entry::uint(b"ALKF", 0),
            Entry::none(b"ALED"),
            Entry::uint(b"ALCS", 2),
            Entry::bytes(b"ALMI", &[1]),
            Entry::uint(b"ALAM", 0),
            Entry::none(b"ALED"),
            Entry::uint(b"QMTY", 0),
            Entry::uint(b"KSIZ", 1),
            Entry::uint(b"KWDA", 0),
        ];
        let mut c = cand(b"QUST", es);
        let o = lower(&w, &mut c);
        assert_eq!(o.warnings.len(), 2, "{:?}", o.warnings);
        let e = take(&mut c);
        assert_eq!(
            sigs(&e),
            ["DNAM", "INDX", "QSDT", "ANAM", "ALST", "ALID", "FNAM", "ALFV", "ALDI", "VTCK", "ALED", "ALLS", "ALID", "FNAM", "ALED", "ALCS", "ALMI", "ALST", "ALID", "FNAM", "VTCK", "ALED"]
        );
        assert_eq!(e[0].data, [0x11, 0x01, 50, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(e[1].data[2], 0x02);
        assert_eq!(le(&e[6]), 0x0000_0002);
    }

    #[test]
    fn aliases_fo4_cannot_fill_are_optional() {
        let w = crate::translate::tests::world();
        let inside = |location: u32| vec![Entry::uint(b"ALST", location + 10), Entry::uint(b"FNAM", 0), Entry::uint(b"ALFA", location), Entry::none(b"ALED")];
        let location = |id: u32, keyword: u32| vec![Entry::uint(b"ALLS", id), Entry::uint(b"FNAM", 0), Entry::uint(b"ALFA", 5), Entry::uint(b"KNAM", keyword), Entry::none(b"ALED")];
        let empty = vec![Entry::uint(b"ALST", 20), Entry::uint(b"FNAM", 0), Entry::uint(b"ALFR", 0), Entry::none(b"ALED")];
        let es = [inside(1), location(1, 0x00662F), location(2, 0x070A54), inside(2), empty].concat();
        let mut c = cand(b"QUST", es);
        lower(&w, &mut c);
        let flags: Vec<u64> = take(&mut c).iter().filter(|e| e.is(b"FNAM")).map(le).collect();
        assert_eq!(flags, [2, 0, 0, 0, 2]);
    }

    #[test]
    fn info_responses_take_fo4_data_and_lose_animation_blocks() {
        let w = crate::translate::tests::world();
        let mut trda = 0x0012_3456u32.to_le_bytes().to_vec();
        trda.extend([0; 8]);
        let es = vec![
            Entry::bytes(b"ENAM", &[0x82, 0x12, 0, 0]),
            Entry::bytes(b"TRDA", &trda),
            Entry::bytes(b"TROT", &[0; 8]),
            Entry::str(b"NAM1", "hi"),
            Entry::uint(b"BNAM", 0),
            Entry::bytes(b"CTDA", &[0; 32]),
            Entry::none(b"XNAM"),
            Entry::none(b"HNAM"),
            Entry::bytes(b"HTID", &[0; 4]),
            Entry::none(b"PNAM"),
            Entry::none(b"HNAM"),
            Entry::bytes(b"TRDA", &trda),
            Entry::bytes(b"CTDA", &[0; 32]),
            Entry::uint(b"PERK", 0),
        ];
        let mut c = cand(b"INFO", es);
        lower(&w, &mut c);
        let e = take(&mut c);
        assert_eq!(sigs(&e), ["ENAM", "TRDA", "NAM1", "TRDA", "CTDA"]);
        assert_eq!(e[0].data[..2], [0x02, 0x00]);
        assert_eq!((e[1].data.len(), e[1].data[4], e[3].data[4]), (20, 1, 2));
        assert_eq!(e[1].sites.len(), 1);
        assert_eq!(e[1].data[12..20], [0xFF; 8]);
    }

    #[test]
    fn no_scene_allows_the_dialogue_camera() {
        for (flags, expected) in [(0x20, 0x820), (0x820, 0x820), (0x800, 0), (0x1004, 0x1004)] {
            assert_eq!(without_dialogue_camera(flags), expected);
        }
    }

    #[test]
    fn actors_fo4_does_not_know_become_the_player() {
        let timer = |actor: i32| [u16e(b"ANAM", 2), Entry::uint(b"ALID", actor as u32), Entry::uint(b"INAM", 147), Entry::uint(b"ENAM", 7), Entry::none(b"ANAM")];
        let actors = |listed: &[i32]| {
            let mut es: Vec<Entry> = listed.iter().flat_map(|a| [Entry::uint(b"ALID", *a as u32), Entry::uint(b"LNAM", 0), Entry::uint(b"DNAM", 0)]).collect();
            es.extend(timer(*listed.last().unwrap()));
            let mut c = cand(b"SCEN", es);
            lower(&crate::translate::tests::world(), &mut c);
            let e = take(&mut c);
            let ids = e.iter().filter(|e| e.is(b"ALID")).map(scene_actor).collect::<Vec<_>>();
            (ids, e.iter().filter(|e| e.is(b"LNAM") || e.is(b"DNAM")).count())
        };
        assert_eq!(actors(&[1, 0, -3]), (vec![1, 0, -2], 4), "listed 1 and 0, the timer's own actor last");
        assert_eq!(actors(&[-4, -3]), (vec![-2, -2], 2), "one player in the list, one on the timer");
    }

    #[test]
    fn move_actions_become_the_scene_moves_script() {
        let action = |actor: i32, phase: u32, alias: i32, reference: u32, forward: f32, flags: u8| {
            vec![
                u16e(b"ANAM", 6),
                Entry::uint(b"ALID", actor as u32),
                Entry::uint(b"SNAM", phase),
                Entry::uint(b"ENAM", phase),
                Entry::uint(b"ALLA", alias as u32),
                Entry::uint(b"REPL", reference),
                Entry::bytes(b"HNAM", &forward.to_le_bytes()),
                Entry::bytes(b"FLMV", &[flags, 0, 0, 0]),
                Entry::none(b"ANAM"),
            ]
        };
        let mut es = vec![Entry::str(b"EDID", "Scene")];
        es.extend(action(1, 5, -1, 0x1ED1BC, 0.0, 0x20));
        es.extend(action(-2, 0, 7, 0, 2.0, 0x12));
        es.extend(action(0, 0, -1, 0, 0.0, 0));
        es.push(Entry::uint(b"PNAM", 0x3448));
        let mut c = cand(b"SCEN", es);
        assert!(lower(&crate::translate::tests::world(), &mut c).warnings.is_empty());
        let e = take(&mut c);
        assert_eq!(sigs(&e), ["EDID", "VMAD", "PNAM"]);
        let vmad = Vmad::parse(&e[1].data, (Game::Starfield, *b"SCEN")).unwrap();
        assert_eq!(vmad.scripts[0].name, SCENE_MOVES_SCRIPT);
        let Value::StructArray(rows) = &vmad.scripts[0].properties[0].value else { panic!("{vmad:?}") };
        let object = |form_id, alias| Value::Object(Object { form_id, alias, unused: 0 });
        let row = |row: &[Member]| row.iter().map(|m| (String::from_utf8_lossy(&m.name).into_owned(), m.value.clone())).collect::<Vec<_>>();
        let named = |fields: Vec<(&str, Value)>| fields.into_iter().map(|(n, v)| (n.to_owned(), v)).collect::<Vec<_>>();
        assert_eq!(row(&rows[0]), named(vec![("Phase", Value::Int(5)), ("MoverAlias", object(0x3448, 1)), ("TargetRef", object(0x1ED1BC, -1))]));
        assert_eq!(
            row(&rows[1]),
            named(vec![
                ("Phase", Value::Int(0)),
                ("MoverRef", object(PLAYER_REF, -1)),
                ("TargetAlias", object(0x3448, 7)),
                ("Forward", Value::Float(-2.0 * STARFIELD_METERS_TO_FO4_UNITS)),
            ])
        );
        assert_eq!(rows.len(), 2, "a move without a target is left out");
    }

    #[test]
    fn scene_actions_lower_or_drop() {
        let es = vec![
            Entry::uint(b"FNAM", 1 << 3 | 1 << 4),
            Entry::none(b"HNAM"),
            Entry::str(b"NAM0", ""),
            Entry::none(b"NEXT"),
            Entry::none(b"NEXT"),
            Entry::uint(b"WNAM", 350),
            u16e(b"FNAM", 0xFF),
            Entry::none(b"SPMV"),
            Entry::none(b"HNAM"),
            Entry::uint(b"ALID", 0),
            Entry::uint(b"LNAM", 1 << 4),
            Entry::uint(b"DNAM", 0x30A),
            // Camera: dropped.
            u16e(b"ANAM", 7),
            Entry::uint(b"ALID", 0),
            Entry::uint(b"INAM", 1),
            Entry::uint(b"FNAM", 0),
            Entry::uint(b"SNAM", 0),
            Entry::uint(b"ENAM", 0),
            Entry::bytes(b"HNAM", &[0xFF; 4]),
            Entry::none(b"XNAM"),
            Entry::none(b"ANAM"),
            // Player dialogue with five choices: the fifth stays on its topic for the XDI plan.
            u16e(b"ANAM", 3),
            Entry::str(b"NAM0", ""),
            Entry::str(b"SNOT", "n"),
            Entry::uint(b"ALID", 0),
            Entry::uint(b"INAM", 2),
            Entry::uint(b"FNAM", 0),
            Entry::uint(b"SNAM", 0),
            Entry::uint(b"ENAM", 0),
            Entry::bytes(b"WED0", &[0; 40]),
            Entry::none(b"HNAM"),
            Entry::bytes(b"HTID", &[0; 4]),
            Entry::none(b"HNAM"),
            Entry::uint(b"DTGT", 0),
            Entry::uint(b"ESCE", 0xA),
            Entry::uint(b"PPST", 0xB),
            Entry::uint(b"PAPI", 0),
            Entry::uint(b"ESCS", 0xC),
            Entry::uint(b"ESCE", 0xD),
            Entry::uint(b"ESCS", 0xE),
            Entry::uint(b"ESCE", 0x10),
            Entry::uint(b"ESCS", 0x11),
            Entry::uint(b"ESCE", 0x12),
            Entry::uint(b"ESCS", 0x13),
            Entry::uint(b"ESCE", 0x14),
            Entry::uint(b"ESCS", 0x15),
            Entry::none(b"ANAM"),
            // Radio → FO4 Radio (6).
            u16e(b"ANAM", 5),
            Entry::uint(b"ALID", 0),
            Entry::uint(b"INAM", 3),
            Entry::uint(b"FNAM", 0),
            Entry::uint(b"SNAM", 0),
            Entry::uint(b"ENAM", 0),
            Entry::uint(b"DATA", 0),
            Entry::bytes(b"WED1", &[0; 40]),
            Entry::none(b"ANAM"),
            Entry::uint(b"PNAM", 0),
            Entry::uint(b"INAM", 3),
            Entry::bytes(b"VNAM", &[3; 20]),
            Entry::none(b"BOLV"),
            Entry::uint(b"XNAM", 0),
        ];
        let mut w = crate::translate::tests::world();
        let xdi = w.names.intern(XDI_MASTER_NAME);
        let mut c = cand(b"SCEN", es);
        let o = lower(&w, &mut c);
        assert_eq!(o.warnings.iter().map(|w| w.kind).collect::<Vec<_>>(), ["starfield_scene_action_dropped:Camera"]);
        let e = take(&mut c);
        assert_eq!(
            sigs(&e),
            [
                "FNAM", "HNAM", "NAM0", "NEXT", "NEXT", "WNAM", "FNAM", "HNAM", "ALID", "LNAM", "DNAM", //
                "ANAM", "NAM0", "ALID", "INAM", "FNAM", "SNAM", "ENAM", "PTOP", "NTOP", "NETO", "QTOP", "VENC", "DTID", "NPOT", "NNGT", "NNUT", "NQUT", "DTGT", "ANAM", //
                "ANAM", "ALID", "INAM", "FNAM", "SNAM", "ENAM", "DATA", "ANAM", //
                "PNAM", "INAM", "VNAM", "XNAM", "KSIZ", "KWDA"
            ]
        );
        assert_eq!((le(&e[21]), le(&e[27])), (0x12, 0x13), "the fourth player and NPC topics");
        assert_eq!(e.last().unwrap().fk_key(), Some(FormKey { plugin: xdi, local: XDI_SCENE_KEYWORD_FORM_ID }));
        assert_eq!((le(&e[0]), le(&e[6]), le(&e[9]), le(&e[10])), (1 << 4 | 1 << 5 | 1 << 11, 0x07, 1 << 3, 0x0A));
        assert_eq!(le(&e[15]), 1 << 7, "the first choice's player subtype");
        assert_eq!(le(&e[30]), 6);
        assert_eq!(e[40].data.len(), 16);
    }
}
