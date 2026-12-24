//! FO4 interactive and inventory base objects as Starfield records: DOOR, CONT, FURN, MISC, ALCH, BOOK, NOTE, KEYM,
//! FLOR, TERM, IDLM and the LVLI loot lists over them, so the cells' placed refs of them convert too (`starfield_cells`
//! drops a ref whose base never reached the target).
//!
//! The layouts differ enough (Starfield doors/containers carry Wwise sound sets and animation-graph components,
//! furniture markers are metric 28-byte rows, ALCH effects carry flags and numbers) that no YAML field map fits: like
//! [`super::weapon`], `admit` lets each record through and `post` rebuilds it on a vanilla Starfield record of the same
//! kind ([`template_of`]). Every rebuild keeps the template's subrecords (keywords, sounds, effects, marker types) and
//! takes the FO4 EDID, OBND, FULL and model, plus per kind:
//! - DOOR: on `AutoloadDoor` with the FO4 door flags; the template's Wwise open/close sets stand until `audio_rewire`
//!   points them at the FO4 door sounds. A load door (a base some FO4 ref places with `XTEL`, [`seed_load_doors`]) runs
//!   the vanilla load-door graph [`LOAD_DOOR_GRAPH`] and carries `IsLoadDoor`.
//! - CONT: the FO4 `DATA` and the entries ([`CNTO`]) whose item converts ([`converted`]); the rest drop with a count
//!   ([`ENTRIES_DROPPED`]).
//! - FURN: the FO4 active markers (`MNAM`) and marker rows (`SNAM`, rescaled to metres and widened to 28 bytes by
//!   [`starfield_markers`]) on a vanilla piece of the same kind ([`furniture`]). Power armor frames, power armor / robot
//!   benches and creature ambush furniture are skipped with a reason.
//! - MISC, KEYM, BOOK, ALCH, FLOR: the FO4 value/weight (`DATA`), BOOK text, ALCH weight and value (on a medicine, food
//!   or chem template by `ENIT` flags), and FLOR harvest verb, seasons and ingredient when that converts.
//! - NOTE: a holotape becomes a data-slate BOOK that plays its recording or holds the text of its terminal; its game stays
//!   behind.
//! - TERM: on `DefaultBlankComputer` with the FO4 model, active markers and marker rows; its menu (`DNAM`) is a `TMLM`
//!   of its own: [`seed_terminal_menus`] gives every FO4 terminal a generated FormID before the run, `admit` reads the
//!   FO4 menu and [`emit_terminal_menus`] writes it. FO4 conditions, images, holotape slots and return / redraw items do
//!   not convert ([`TERMINAL_ITEMS_DROPPED`]).
//! - IDLM: the template marker. LVLI: rebuilt on `LL_Clothes_Slayton_BusinessSuit_Any` with entries pruned to converted
//!   items; an empty list is skipped, and lists [`super::npc`] claimed stay its own.
//!
//! Template animation-graph components are dropped: they bind the template's own rig and clips. A DOOR or CONT gets its own
//! instead ([`DOOR_GRAPH`] on the rig and clips `starfield_meshes` writes beside its model, [`door_graph_paths`]),
//! announced to the asset plan with a [`DOOR_MODEL`] decision.

use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sig};
use conv_rules_fo76::translate::fields::{edit, put, take, Entry};
use conv_translate::default::Kind as FieldKind;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::{Cand, Step};
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, LStr, SiteKind};
use conv_translate::world::{Decision, Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::creature::{template, Rebuilt};

pub const SIGNATURES: [&Sig; 12] = [b"DOOR", b"CONT", b"FURN", b"MISC", b"ALCH", b"BOOK", b"NOTE", b"KEYM", b"FLOR", b"TERM", b"IDLM", b"LVLI"];

pub const SF_DOOR: u32 = 0x01_ED77; // AutoloadDoor
pub const SF_CONTAINER: u32 = 0x02_D778; // UC07_MechContainer_NoExtra
pub const SF_CHAIR: u32 = 0x06_9171; // _Template_Chair_NoDesk01
pub const SF_BED: u32 = 0x11_2342; // _Template_Bed_Single01
pub const SF_LEAN: u32 = 0x01_9271; // NPCWallLeanElbowRight
pub const SF_STAND: u32 = 0x03_E23B; // NPCStanding_MustExitToTalk
pub const SF_CRAFTING_BENCH: u32 = 0x1F_50AD; // WorkbenchIndustrial
pub const SF_WEAPON_BENCH: u32 = 0x2B_6A63; // WorkbenchWeapon
pub const SF_ARMOR_BENCH: u32 = 0x2B_6A62; // WorkbenchArmor
pub const SF_CHEM_BENCH: u32 = 0x2B_6A61; // WorkbenchChem
pub const SF_MISC: u32 = 0x00_0890; // AntiqueMetalAutoToys01
pub const SF_FOOD: u32 = 0x04_B1D8; // Food_Produce_CocktailStation_Lemon
pub const SF_CHEM: u32 = 0x2C_5880; // Chem_SynapseAlpha
pub const SF_MEDICINE: u32 = 0x00_ABF9; // Aid_MedPack
pub const SF_BOOK: u32 = 0x00_3566; // UCR05_TargetSlate
pub const SF_KEY: u32 = 0x0A_FEA5; // UC05_VaruunEmbassyStoreroomKey
pub const SF_FLORA: u32 = 0x02_42F8; // FloraBloodStoneTall
pub const SF_IDLE_MARKER: u32 = 0x00_2CE2; // PatrolIdleMarker
pub const SF_TERMINAL: u32 = 0x25_5817; // DefaultBlankComputer
pub const SF_TERMINAL_MENU: u32 = 0x15_5D1B; // BQ01_TerminalMenu_Foundry_SubMenu

pub const ENTRIES_DROPPED: &str = "fo4_inventory_entries_dropped";
pub const TERMINAL_ITEMS_DROPPED: &str = "fo4_terminal_items_dropped";
pub const HOLOTAPE_CONTENT_DROPPED: &str = "fo4_holotape_content_dropped";
pub const FLORA_INGREDIENT_KEPT: &str = "fo4_flora_ingredient_template";

/// A DOOR or CONT whose model `starfield_meshes` gives a rig and `Open`/`Close` clips (message: the model path).
pub const DOOR_MODEL: &str = "starfield_door_model";
/// The graph 215 vanilla doors and 309 containers run: plays the `Open` / `Close` tagged clips on activation.
pub const DOOR_GRAPH: &str = r"AnimTextData\Tables\Graphs\SimpleOpenClose01.agx";

/// The graph vanilla load doors run on the same rig and `Open` / `Close` clips as their plain twins
/// (`AK_Ext_Bld_WallA_DoorA_Load_01` vs `AK_Ext_Bld_WallA_DoorA_01`): open, hold open for the teleport.
pub const LOAD_DOOR_GRAPH: &str = r"AnimTextData\Tables\Graphs\SimpleOpenClose01_Load.agx";
pub const SF_IS_LOAD_DOOR: u32 = 0x2C_F614; // IsLoadDoor
/// FO4 DOOR source keys some placed ref teleports through.
const LOAD_DOORS: &str = "fo4_starfield/load-doors";

/// The rig and animations folder of a converted door model, vanilla style (`<model dir>\<stem>\
/// characterassets\skeleton.rig`, `...\<stem>\animations`; lowercase, under `meshes`).
pub fn door_graph_paths(model: &str) -> (String, String) {
    let lower = model.replace('/', r"\").to_ascii_lowercase();
    let lower = lower.trim_start_matches('\\');
    let rel = lower.strip_prefix(r"meshes\").unwrap_or(lower);
    let stem = rel.strip_suffix(".nif").unwrap_or(rel);
    (format!(r"{stem}\characterassets\skeleton.rig"), format!(r"{stem}\animations"))
}

const FO4_TO_SF_SPATIAL: f32 = super::relayout::FO4_TO_SF_SPATIAL;
const ANIMATION_GRAPH: &[u8] = b"BGSAnimationGraph_Component";
const FO4_SNAM_ROW: usize = 24;
const SF_SNAM_ROW: usize = 28;
const FO4_ALCH_FOOD: u32 = 0x2;
const FO4_ALCH_MEDICINE: u32 = 0x1_0000;
const FO4_FURN_SLEEP: u32 = 0x8000_0000;
const FO4_ITEM_SUBMENU: u8 = 4;
const FO4_ITEM_TO_TOP: u8 = 5;
const FO4_ITEM_REDRAW: u8 = 6;
const FO4_ITEM_TEXT: u8 = 8;
/// Starfield `ISET` (type, 3 pad, `8` as in most vanilla items).
const SF_ITEM_TEXT: u8 = 0;
const SF_ITEM_SUBMENU: u8 = 1;
const SF_ITEM_TO_TOP: u8 = 2;
const SF_ITEM_REDRAW: u8 = 4;
const FO4_TAPE_VOICE: u8 = 1;
const FO4_TAPE_TERMINAL: u8 = 3;
/// `DNAM` of the slates that play a scene.
const SF_AUDIO_SLATE: [u8; 17] = [0x20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0];
const EFFECT_SEQUENCE: &[u8] = b"BGSEffectSequenceComponent";
/// FO4 TERM source key -> its generated TMLM.
const MENUS: &str = "fo4_starfield/terminal-menus";
type Menus = FxHashMap<FormKey, FormKey>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Door,
    Container,
    Furniture,
    Item,
    Book,
    Note,
    Alch,
    Flora,
    Terminal,
    IdleMarker,
    List,
}

#[derive(Clone, Debug, PartialEq)]
enum Role {
    Build { kind: Kind, template: u32 },
    Skip(&'static str, String),
}

struct Admitted(Kind, u32);

/// A FO4 terminal's menu, read in `admit` (before the map drops the FO4 menu subrecords).
#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub edid: String,
    pub name: Option<Entry>,
    /// As Starfield `BTXT`s: the FO4 header, welcome and body texts.
    /// Each body with its conditions.
    pub bodies: Vec<(Entry, Vec<Entry>)>,
    pub items: Vec<Item>,
    pub fragments: Option<conv_codecs::vmad::Vmad>,
    /// FO4 conditions and items that do not convert.
    pub dropped: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub text: Entry,
    pub id: u16,
    pub show: Show,
    pub conditions: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Show {
    Text(Entry),
    Submenu(FormKey),
    TopLevel,
    Redraw,
}

/// A converted terminal's menu, written by [`emit_terminal_menus`] under `key`.
pub struct TerminalMenu {
    pub key: FormKey,
    pub menu: Menu,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn edid(rec: &Rec) -> String {
    rec.first(b"EDID").map(|d| String::from_utf8_lossy(d.strip_suffix(&[0]).unwrap_or(d)).to_ascii_lowercase()).unwrap_or_default()
}

/// The vanilla furniture a FO4 FURN is rebuilt on, from its bench type (`WBDT`), active-marker flags
/// (`MNAM`) and the lowercased EditorIDs of itself and its keywords; `Err` is the skip reason.
pub fn furniture(bench: u8, markers: u32, names: &[String]) -> Result<u32, (&'static str, String)> {
    let any = |words: &[&str]| names.iter().any(|n| words.iter().any(|w| n.contains(w)));
    if any(&["powerarmor"]) {
        return Err(("fo4_power_armor_furniture", "FO4 power armor frames have no Starfield counterpart".into()));
    }
    match bench {
        0 => {}
        2 => return Ok(SF_WEAPON_BENCH),
        5 => return Ok(SF_CHEM_BENCH),
        7 => return Ok(SF_ARMOR_BENCH),
        8 | 9 => return Err(("fo4_workbench_unsupported", format!("FO4 bench type {bench} (power armor / robot) has no Starfield bench"))),
        _ => return Ok(SF_CRAFTING_BENCH),
    }
    if names.first().is_some_and(|n| n.starts_with("ambush")) {
        return Err(("fo4_creature_furniture", "creature ambush furniture: no Starfield creature marker".into()));
    }
    Ok(if markers & FO4_FURN_SLEEP != 0 || any(&["bed", "sleep"]) {
        SF_BED
    } else if any(&["lean"]) {
        SF_LEAN
    } else if any(&["sit", "chair", "stool", "bench", "couch", "sofa", "seat", "toilet", "pew"]) {
        SF_CHAIR
    } else {
        SF_STAND
    })
}

/// FO4 `SNAM` marker rows (offset xyz + z rotation, keyword, entry bits + 3 bytes, game units) as
/// Starfield rows (metres; the entry bits fill both the entry and the exit byte). The FO4 keyword
/// (an animation keyword) drops: vanilla Starfield rows leave it null.
pub fn starfield_markers(fo4: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(fo4.len() / FO4_SNAM_ROW * SF_SNAM_ROW);
    for row in fo4.chunks_exact(FO4_SNAM_ROW) {
        for axis in 0..3 {
            let v = f32::from_le_bytes(row[axis * 4..axis * 4 + 4].try_into().unwrap());
            out.extend((v * FO4_TO_SF_SPATIAL).to_le_bytes());
        }
        out.extend(&row[12..16]);
        out.extend([0; 4]);
        for _ in 0..2 {
            out.push(row[20]);
            out.extend([0xFF; 3]);
        }
    }
    out
}

/// FO4 REFR lock data (`XLOC`: level, 3 pad, key, flags, 3 pad, 4 unknown) as Starfield's: same
/// 16-byte layout and level values (25/50/75/100, 251-255 barred..requires key), but Starfield has no
/// level-1 lock (FO4 "novice 1" becomes novice) and sets flag bit 0 on every levelled lock (vanilla:
/// every lock with a level has it, key-only locks do not). The trailing word stays 0 (vanilla 0/7/8).
pub fn starfield_lock(fo4: &[u8], key: Option<u32>) -> Option<Vec<u8>> {
    let level = match *fo4.first()? {
        1 => 25,
        level => level,
    };
    let mut out = vec![0u8; 16];
    out[0] = level;
    out[4..8].copy_from_slice(&key.unwrap_or(0).to_le_bytes());
    out[8] = fo4.get(8).copied().unwrap_or(0) & !1 | u8::from(level != 0);
    Some(out)
}

/// `pre` for placed refs: lays `XLOC` out for Starfield, its key (a raw `struct:` FormID the walk never
/// sees) given a site when it is a KEYM (every KEYM converts); any other key is cleared.
pub fn lock_data(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"REFR" || c.rec.position(b"XLOC").is_none() {
        return Outcome::KEEP;
    }
    let mut entries = take(c);
    for e in entries.iter_mut().filter(|e| e.is(b"XLOC")) {
        let raw = u32_at(&e.data, 4).filter(|raw| world.source.sig(*raw) == Some(*b"KEYM"));
        let key = raw.and_then(|raw| world.source_key(raw));
        // The raw source id: `starfield_cells` remaps it (the emitter writes `Bytes` verbatim).
        let Some(data) = starfield_lock(&e.data, raw.filter(|_| key.is_some())) else { continue };
        *e = Entry { sites: key.map(|k| (4, SiteKind::FormRef(k))).into_iter().collect(), ..Entry::bytes(b"XLOC", &data) };
    }
    put(c, entries);
    Outcome::KEEP
}

fn alch_template(enit: &[u8]) -> u32 {
    let flags = u32_at(enit, 4).unwrap_or(0);
    if flags & FO4_ALCH_MEDICINE != 0 {
        SF_MEDICINE
    } else if flags & FO4_ALCH_FOOD != 0 {
        SF_FOOD
    } else {
        SF_CHEM
    }
}

/// The inventory entries of a CONT (`CNTO` item @0) or LVLI (`LVLO` item @4).
fn entries(rec: &Rec) -> impl Iterator<Item = u32> + '_ {
    rec.subs.iter().filter_map(|s| match &s.sig {
        b"CNTO" => u32_at(&s.data, 0),
        b"LVLO" => u32_at(&s.data, 4),
        _ => None,
    })
}

/// Every FO4 record that reaches the target as an inventory item: the items converted here, the weapons and their ammo
/// ([`super::weapon`]), the human-worn armor ([`super::npc`]) and the leveled lists that reach any of them.
pub fn converted(world: &World) -> FxHashSet<FormKey> {
    let source = &world.source;
    let mut keys: FxHashSet<FormKey> = [b"MISC", b"ALCH", b"BOOK", b"NOTE", b"KEYM"].iter().flat_map(|s| source.form_ids(*s)).filter_map(|raw| world.source_key(*raw)).collect();
    for build in super::weapon::admitted_builds(source) {
        keys.extend(world.source_key(build.raw));
        let ammo = source.read(build.raw).and_then(|w| w.first(b"DNAM").and_then(|d| u32_at(d, 0)));
        keys.extend(ammo.filter(|a| source.sig(*a) == Some(*b"AMMO")).and_then(|a| world.source_key(a)));
    }
    keys.extend(super::npc::converted_armor(world));
    let lists: Vec<(FormKey, Vec<FormKey>)> =
        source.form_ids(b"LVLI").iter().filter_map(|raw| Some((world.source_key(*raw)?, entries(&source.read(*raw)?).filter_map(|e| world.source_key(e)).collect()))).collect();
    loop {
        let before = keys.len();
        for (key, items) in &lists {
            if !keys.contains(key) && items.iter().any(|i| keys.contains(i)) {
                keys.insert(*key);
            }
        }
        if keys.len() == before {
            return keys;
        }
    }
}

fn roles(world: &World, converted: &FxHashSet<FormKey>) -> FxHashMap<FormKey, Role> {
    let source = &world.source;
    let keyword_names = |rec: &Rec| -> Vec<String> {
        let own = std::iter::once(edid(rec));
        let kwda = rec.first(b"KWDA").unwrap_or_default().chunks_exact(4).filter_map(|k| source.read(u32::from_le_bytes(k.try_into().unwrap()))).map(|k| edid(&k));
        own.chain(kwda).collect()
    };
    let mut roles = FxHashMap::default();
    for sig in SIGNATURES {
        for raw in source.form_ids(sig) {
            let (Some(key), Some(rec)) = (world.source_key(*raw), source.read(*raw)) else { continue };
            let build = |kind, template| Role::Build { kind, template };
            let role = match sig {
                b"DOOR" => build(Kind::Door, SF_DOOR),
                b"CONT" => build(Kind::Container, SF_CONTAINER),
                b"FURN" => {
                    let bench = rec.first(b"WBDT").and_then(|d| d.first().copied()).unwrap_or(0);
                    let markers = rec.first(b"MNAM").and_then(|d| u32_at(d, 0)).unwrap_or(0);
                    match furniture(bench, markers, &keyword_names(&rec)) {
                        Ok(template) => build(Kind::Furniture, template),
                        Err((kind, why)) => Role::Skip(kind, why),
                    }
                }
                b"MISC" => build(Kind::Item, SF_MISC),
                b"KEYM" => build(Kind::Item, SF_KEY),
                b"BOOK" => build(Kind::Book, SF_BOOK),
                b"NOTE" => build(Kind::Note, SF_BOOK),
                b"ALCH" => build(Kind::Alch, alch_template(rec.first(b"ENIT").unwrap_or_default())),
                b"FLOR" => build(Kind::Flora, SF_FLORA),
                b"TERM" => build(Kind::Terminal, SF_TERMINAL),
                b"IDLM" => build(Kind::IdleMarker, SF_IDLE_MARKER),
                _ if converted.contains(&key) => build(Kind::List, super::npc::SF_ITEM_LIST),
                _ => Role::Skip("fo4_leveled_list_empty", "no entry converts".into()),
            };
            roles.insert(key, role);
        }
    }
    roles
}

/// The `admit` and `post` steps; none when the source has none of [`SIGNATURES`].
pub fn hooks(world: &World) -> Option<(Step, Step)> {
    let converted = converted(world);
    let roles = roles(world, &converted);
    if roles.is_empty() {
        return None;
    }
    let admit: Step = Box::new(move |w: &World, c: &mut Cand| {
        let Some(role) = roles.get(&c.source) else { return Outcome::KEEP };
        // A list an earlier hook (npc outfits) already admitted stays that hook's.
        if c.source_sig == *b"LVLI" && c.ignore_skip {
            return Outcome::KEEP;
        }
        let (kind, template) = match role {
            Role::Skip(kind, why) => return Outcome::drop(kind, why.clone()),
            Role::Build { kind, template } => (*kind, *template),
        };
        c.ignore_skip = true;
        if kind == Kind::Note {
            c.rec.sig = *b"BOOK";
            holotape_content(w, c);
        }
        // Before the mapper walk, on source keys: `CNTO`/`LVLO` are raw `struct:` bytes the walk never
        // sees, so each kept entry gets its site here.
        let mut fo4 = take(c);
        if kind == Kind::Terminal {
            let mut menu = fo4_menu(w, &mut fo4);
            menu.fragments = c.note::<super::vmad::Scripts>().and_then(|s| s.menu_fragments());
            c.notes.push(Box::new(menu));
        }
        let (mut kept, mut dropped) = (0, 0);
        let converts = |raw: Option<u32>| raw.and_then(|raw| w.source_key(raw)).filter(|k| converted.contains(k));
        let mut ingredient_dropped = false;
        fo4.retain_mut(|e| {
            let at = match &e.sig {
                b"CNTO" => 0,
                b"LVLO" => 4,
                b"COED" => return false,
                b"PFIG" => {
                    ingredient_dropped = converts(u32_at(&e.data, 0)).is_none();
                    return !ingredient_dropped;
                }
                _ => return true,
            };
            let Some(key) = converts(u32_at(&e.data, at)) else {
                dropped += 1;
                return false;
            };
            kept += 1;
            e.sites = vec![(at as u32, SiteKind::FormRef(key))];
            true
        });
        put(c, fo4);
        if dropped > 0 {
            c.decisions.push(Decision { kind: ENTRIES_DROPPED, message: format!("{:06X}: {dropped} of {} entries do not convert", c.source.local, kept + dropped) });
        }
        if ingredient_dropped {
            c.decisions.push(Decision { kind: FLORA_INGREDIENT_KEPT, message: format!("{:06X}: FO4 ingredient does not convert", c.source.local) });
        }
        c.notes.push(Box::new(Admitted(kind, template)));
        Outcome::KEEP
    });
    Some((admit, Box::new(rebuild)))
}

fn template_of(world: &World, local: u32) -> Result<Rec, Outcome> {
    template(world, local).ok_or_else(|| Outcome::drop("object_template_missing", format!("Starfield.esm {local:06X} is not master 0")))
}

/// The template's subrecords in order, each `carry` one taken from FO4 (an all-zero FO4 `OBND` keeps
/// the template's; a carried name or text FO4 lacks drops, any other stays the template's), without
/// animation-graph components, object templates and model material swaps.
fn on_template(fo4: &mut Vec<Entry>, tpl: &Rec, carry: &[&Sig]) -> Vec<Entry> {
    let mut out: Vec<Entry> = fo4.iter().position(|e| e.is(b"EDID")).map(|i| fo4.remove(i)).into_iter().collect();
    let (mut graph, mut component) = (false, false);
    for t in &tpl.subs {
        if t.sig == *b"BFCB" {
            (graph, component) = (t.data.starts_with(ANIMATION_GRAPH), true);
        }
        let end = t.sig == *b"BFCE";
        if graph {
            graph = !end;
            component = !end;
            continue;
        }
        // A component's subrecords reuse record signatures (`MNAM` is an image space there).
        if component {
            component = !end;
            out.push(Entry::bytes(&t.sig, &t.data));
            continue;
        }
        if [b"EDID", b"OBTE", b"OBTF", b"OBTS", b"APPR", b"MOLM", b"XFLG"].contains(&&t.sig) {
            continue;
        }
        if carry.contains(&&t.sig) {
            let zero_bounds = |e: &Entry| e.is(b"OBND") && e.data.iter().all(|b| *b == 0);
            match fo4.iter().position(|e| e.sig == t.sig && !zero_bounds(e)) {
                Some(i) => out.push(fo4.remove(i)),
                // The template's name or text would mislabel the FO4 object.
                None if t.sig == *b"FULL" || t.sig == *b"DESC" => {}
                None => out.push(Entry::bytes(&t.sig, &t.data)),
            }
            continue;
        }
        out.push(Entry::bytes(&t.sig, &t.data));
    }
    out
}

/// Replaces the last `entry.sig` subrecord (components come first) or appends `entry`.
fn set(out: &mut Vec<Entry>, entry: Entry) {
    match out.iter().rposition(|e| e.sig == entry.sig) {
        Some(i) => out[i] = entry,
        None => out.push(entry),
    }
}

/// Removes the `name` component (`BFCB` .. `BFCE`).
fn drop_component(out: &mut Vec<Entry>, name: &[u8]) {
    let Some(start) = out.iter().position(|e| e.is(b"BFCB") && e.data.starts_with(name)) else { return };
    let end = out[start..].iter().position(|e| e.is(b"BFCE")).map_or(out.len(), |i| start + i + 1);
    out.drain(start..end);
}

/// The FO4 menu of a TERM: `NAM0`/`WNAM`/`BTXT` as bodies, then the `ITXT` items (`ANAM` type, `ITID`,
/// `UNAM` page or `TNAM` submenu), each with the conditions that follow it.
fn fo4_menu(world: &World, fo4: &mut Vec<Entry>) -> Menu {
    // The menu leaves the record before the pass that raises its conditions.
    let dropped = super::conditions::raise_entries(world, fo4).len();
    let mut menu = Menu { edid: String::new(), name: None, bodies: Vec::new(), items: Vec::new(), fragments: None, dropped };
    // The open item: text, type, id, page, submenu, conditions.
    type Open = (Entry, u8, u16, Option<Entry>, Option<FormKey>, Vec<Entry>);
    let mut open: Option<Open> = None;
    let flush = |menu: &mut Menu, open: Option<Open>| {
        let Some((text, kind, id, page, submenu, conditions)) = open else { return };
        let show = match (kind, page, submenu) {
            (FO4_ITEM_TEXT, page, _) => Show::Text(page.unwrap_or_else(|| empty_text(b"UNAM"))),
            (FO4_ITEM_SUBMENU, _, Some(submenu)) => Show::Submenu(submenu),
            (FO4_ITEM_TO_TOP, ..) => Show::TopLevel,
            (FO4_ITEM_REDRAW, ..) => Show::Redraw,
            _ => {
                menu.dropped += 1;
                return;
            }
        };
        menu.items.push(Item { text, id, show, conditions });
    };
    for e in fo4.iter() {
        match &e.sig {
            b"EDID" => menu.edid = String::from_utf8_lossy(e.data.strip_suffix(&[0]).unwrap_or(&e.data)).into_owned(),
            b"FULL" => menu.name = Some(e.clone()),
            b"NAM0" | b"WNAM" | b"BTXT" if open.is_none() => menu.bodies.push((Entry { sig: *b"BTXT", ..e.clone() }, Vec::new())),
            b"ITXT" => {
                flush(&mut menu, open.take());
                open = Some((e.clone(), 0, 0, None, None, Vec::new()));
            }
            b"CTDA" | b"CIS1" | b"CIS2" => match (&mut open, menu.bodies.last_mut()) {
                (Some(item), _) => item.5.push(e.clone()),
                (None, Some(body)) => body.1.push(e.clone()),
                _ => {}
            },
            _ => {
                let Some(item) = open.as_mut() else { continue };
                match &e.sig {
                    b"ANAM" => item.1 = e.data.first().copied().unwrap_or(0),
                    b"ITID" => item.2 = e.data.get(..2).map_or(0, |d| u16::from_le_bytes([d[0], d[1]])),
                    b"UNAM" => item.3 = Some(e.clone()),
                    b"TNAM" => item.4 = u32_at(&e.data, 0).filter(|raw| world.source.sig(*raw) == Some(*b"TERM")).and_then(|raw| world.source_key(raw)),
                    _ => {}
                }
            }
        }
    }
    flush(&mut menu, open);
    menu
}

/// `admit`: what a holotape holds. Its recording is a scene, which Starfield's audio slates play too; its terminal becomes
/// the slate's text; its game stays behind.
fn holotape_content(world: &World, c: &mut Cand) {
    let program = c.rec.first(b"DNAM").and_then(|d| d.first()).copied().unwrap_or(0);
    let content = c.rec.first(b"SNAM").and_then(|d| u32_at(d, 0)).unwrap_or(0);
    let entry = match program {
        FO4_TAPE_VOICE => {
            let mut scene = Entry { kind: FieldKind::Fitted, ..Entry::bytes(b"GNAM", &content.to_le_bytes()) };
            super::relayout::link_at(world, &mut scene, 0);
            (world.source.sig(content) == Some(*b"SCEN")).then_some(scene)
        }
        FO4_TAPE_TERMINAL => Some(terminal_text(world, content, &mut Vec::new())).filter(|t| !t.is_empty()).map(|text| Entry { sig: *b"DESC", data: vec![0; 4], kind: FieldKind::LStr, sites: vec![(0, SiteKind::LStr(LStr::Text(text)))] }),
        _ => None,
    };
    if entry.is_none() {
        c.decisions.push(Decision { kind: HOLOTAPE_CONTENT_DROPPED, message: format!("{:06X}: holotape program not converted", c.source.local) });
    }
    edit(c, |entries| {
        entries.retain(|e| !e.is(b"SNAM") && !e.is(b"DNAM"));
        entries.extend(entry);
    });
}

/// A terminal's pages in reading order, each under its menu item, with its submenus.
fn terminal_text(world: &World, terminal: u32, seen: &mut Vec<u32>) -> String {
    let Some(rec) = world.source.read(terminal).filter(|rec| rec.sig == *b"TERM" && !seen.contains(&terminal)) else { return String::new() };
    seen.push(terminal);
    let mut parts = Vec::new();
    for sub in &rec.subs {
        match &sub.sig {
            b"WNAM" | b"BTXT" | b"ITXT" | b"UNAM" => parts.extend(u32_at(&sub.data, 0).filter(|_| sub.data.len() == 4).and_then(|id| world.source_strings.get(&id)).map(|t| t.trim().to_string())),
            b"TNAM" => parts.extend(u32_at(&sub.data, 0).map(|raw| terminal_text(world, raw, seen))),
            _ => {}
        }
    }
    parts.retain(|part| !part.is_empty());
    parts.join("\n\n")
}

/// Every FO4 terminal's TMLM FormID, allocated before the run so terminals and submenu items can
/// point at menus written after it ([`emit_terminal_menus`]); the Oblivion armor-addon seed's way.
pub fn seed_terminal_menus(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    let terminals: Vec<FormKey> = world.source.form_ids(b"TERM").iter().filter_map(|raw| world.source_key(*raw)).collect();
    if terminals.is_empty() {
        return Ok(0);
    }
    // Generated ids must not take a source id the run preserves.
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00FF_FFFF));
    // A source key no record has: a menu's id comes from its key, and its terminal keeps its own mapping.
    let scratch = FormKey { plugin: world.names.intern("__b21_scratch__"), local: 0 };
    let mut mapper = Mapper { state, map: &mut world.mapper };
    let menus = terminals
        .into_iter()
        .map(|t| {
            let id = mapper.allocate_keyed(scratch, &ConverterKey::new("TMLM.terminal", form(world.names.name(t.plugin), t.local)));
            mapper.map.remove(&scratch);
            Ok((t, id?))
        })
        .collect::<Result<Menus, ConversionError>>()?;
    let count = menus.len();
    world.registries.insert(MENUS, vec![menus]);
    Ok(count)
}

/// The FO4 terminal that opens a door, container or activator (`NTRM`).
struct NativeTerminal(FormKey);

/// `admit`: the mapper would turn the link into the terminal; Starfield's names the terminal's menu.
pub fn take_native_terminal(world: &World, c: &mut Cand) -> Outcome {
    if let Some(at) = c.rec.position(b"NTRM") {
        let terminal = u32_at(&c.rec.subs[at].data, 0).and_then(|raw| world.source_key(raw));
        edit(c, |entries| entries.retain(|e| !e.is(b"NTRM")));
        c.notes.extend(terminal.map(|t| Box::new(NativeTerminal(t)) as Box<dyn std::any::Any + Send + Sync>));
    }
    Outcome::KEEP
}

fn native_terminal(world: &World, c: &Cand) -> Option<Entry> {
    let NativeTerminal(terminal) = c.note()?;
    let menus = world.registries.try_get::<Menus>(MENUS)?.first()?;
    Some(Entry::fk(b"NTRM", *menus.get(terminal)?))
}

/// `post`, for the records no rebuild handles.
pub fn activator_terminal(world: &World, c: &mut Cand) -> Outcome {
    if let Some(link) = native_terminal(world, c).filter(|_| c.source_sig == *b"ACTI") {
        edit(c, |entries| entries.push(link));
    }
    Outcome::KEEP
}

/// Every DOOR base a FO4 placed ref with `XTEL` uses, for [`rebuild`] to give the load-door graph.
/// A base FO4 also places as a plain door gets it too: the load graph is a full open/close machine.
pub fn seed_load_doors(world: &mut World) -> usize {
    let source = &world.source;
    let doors: FxHashSet<FormKey> = source
        .form_ids(b"REFR")
        .iter()
        .filter_map(|&raw| source.read(raw))
        .filter(|rec| rec.first(b"XTEL").is_some())
        .filter_map(|rec| rec.first(b"NAME").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap())))
        .filter(|&base| source.sig(base) == Some(*b"DOOR"))
        .filter_map(|base| world.source_key(base))
        .collect();
    let count = doors.len();
    world.registries.insert(LOAD_DOORS, vec![doors]);
    count
}

fn empty_text(sig: &Sig) -> Entry {
    Entry { sig: *sig, data: vec![0; 4], kind: FieldKind::LStr, sites: vec![(0, SiteKind::LStr(LStr::Text(String::new())))] }
}

/// Conditions taken before the mapper walk, pointed at the converted forms.
fn linked<'a>(world: &'a World, conditions: &'a [Entry]) -> impl Iterator<Item = Entry> + 'a {
    conditions.iter().map(|e| {
        let mut e = e.clone();
        e.sites.retain_mut(|(at, site)| {
            let SiteKind::FormRef(key) = site else { return true };
            let target = world.mapper.get(key).copied();
            match target {
                Some(target) => *key = target,
                None => e.data[*at as usize..*at as usize + 4].fill(0),
            }
            target.is_some()
        });
        e
    })
}

/// A TMLM's subrecords: the template's menu style, then the FO4 name, bodies and items. A submenu
/// whose terminal has no menu drops.
pub fn menu_entries(world: &World, menu: &Menu, tpl: &Rec, menus: &Menus) -> Vec<Entry> {
    let mut out = vec![Entry::str(b"EDID", &format!("{}Menu", menu.edid))];
    out.extend(menu.fragments.clone().map(|f| super::vmad::scripts_entry(world, f, *b"TERM")));
    out.extend(menu.name.clone().map(|e| Entry { sig: *b"FULL", ..e }));
    for sig in [b"TMVT", b"DNAM", b"SNAM"] {
        out.extend(tpl.first(sig).map(|d| Entry::bytes(sig, d)));
    }
    out.push(empty_text(b"INAM"));
    out.push(Entry::uint(b"BSIZ", menu.bodies.len() as u32));
    for (body, conditions) in &menu.bodies {
        out.push(body.clone());
        out.extend(linked(world, conditions));
        out.extend(tpl.first(b"TPLT").map(|d| Entry::bytes(b"TPLT", d)));
    }
    let items: Vec<(&Item, u8, Option<Entry>)> = menu
        .items
        .iter()
        .filter_map(|item| {
            Some(match &item.show {
                Show::Text(page) => (item, SF_ITEM_TEXT, Some(Entry { sig: *b"UNAM", ..page.clone() })),
                Show::Submenu(terminal) => (item, SF_ITEM_SUBMENU, Some(Entry::fk(b"TNAM", *menus.get(terminal)?))),
                Show::TopLevel => (item, SF_ITEM_TO_TOP, None),
                Show::Redraw => (item, SF_ITEM_REDRAW, None),
            })
        })
        .collect();
    out.push(Entry::uint(b"ISIZ", items.len() as u32));
    for (item, kind, target) in items {
        out.push(Entry { sig: *b"ITXT", ..item.text.clone() });
        out.push(empty_text(b"ISTX"));
        out.push(Entry::bytes(b"ISET", &[kind, 0, 0, 0, 8, 0, 0, 0]));
        out.push(Entry::bytes(b"ITID", &item.id.to_le_bytes()));
        out.extend(target);
        out.extend(linked(world, &item.conditions));
    }
    out
}

pub fn emit_terminal_menus(world: &World, out: &mut conv_core::world::World, emitter: &mut Emitter, reports: &[Box<dyn std::any::Any + Send + Sync>]) -> Result<usize, ConversionError> {
    let menus: Vec<&TerminalMenu> = reports.iter().filter_map(|r| r.downcast_ref::<TerminalMenu>()).collect();
    if menus.is_empty() {
        return Ok(0);
    }
    let tpl = template(world, SF_TERMINAL_MENU).ok_or_else(|| ConversionError::Missing(format!("Starfield.esm TMLM {SF_TERMINAL_MENU:06X}")))?;
    let keys = world.registries.try_get::<Menus>(MENUS).and_then(|m| m.first()).cloned().unwrap_or_default();
    for TerminalMenu { key, menu } in &menus {
        let head = TRec { sig: *b"TMLM", key: *key, flags: 0, version_control: 0, form_version: tpl.form_version, version2: tpl.version2, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        let mut c = Cand::new(*key, head, Vec::new());
        put(&mut c, menu_entries(world, menu, &tpl, &keys));
        out.try_add(emitter.bind(&world.names, &c.rec, c.rec.subs.clone(), &c.rec.sites))?;
    }
    Ok(menus.len())
}

/// `out`'s run of `sig` subrecords (with its `count` subrecord in front, if any) replaced by `rows`.
fn splice_rows(out: &mut Vec<Entry>, count: Option<&Sig>, sig: &Sig, rows: Vec<Entry>) {
    let at = out.iter().position(|e| e.is(sig) || count.is_some_and(|c| e.is(c))).unwrap_or(out.len());
    out.retain(|e| !e.is(sig) && !count.is_some_and(|c| e.is(c)));
    let at = at.min(out.len());
    let mut block: Vec<Entry> = count.filter(|_| !rows.is_empty()).map(|c| Entry::bytes(c, &(rows.len() as u32).to_le_bytes())).into_iter().collect();
    block.extend(rows);
    out.splice(at..at, block);
}

fn rebuild(world: &World, c: &mut Cand) -> Outcome {
    let Some(Admitted(kind, local)) = c.note::<Admitted>() else { return Outcome::KEEP };
    let (kind, local) = (*kind, *local);
    let tpl = match template_of(world, local) {
        Ok(tpl) => tpl,
        Err(outcome) => return outcome,
    };
    let link = native_terminal(world, c);
    let mut fo4 = take(c);
    let common: &[&Sig] = &[b"OBND", b"FULL", b"MODL"];
    let mut out = match kind {
        Kind::List => super::actor::list(&fo4, &tpl),
        Kind::IdleMarker => on_template(&mut fo4, &tpl, &[b"OBND"]),
        Kind::Door => {
            let mut out = on_template(&mut fo4, &tpl, &[common, &[b"FNAM"]].concat());
            let load = world.registries.try_get::<FxHashSet<FormKey>>(LOAD_DOORS).and_then(|d| d.first()).is_some_and(|d| d.contains(&c.source));
            if open_close(c, &mut out, if load { LOAD_DOOR_GRAPH } else { DOOR_GRAPH }) && load && !out.iter().any(|e| e.is(b"KWDA")) {
                // Vanilla order: after the model, before the Wwise sound sets.
                let at = out.iter().position(|e| e.is(b"DOSH") || e.is(b"DCSH") || e.is(b"FNAM")).unwrap_or(out.len());
                let keywords = [Entry::bytes(b"KSIZ", &1u32.to_le_bytes()), Entry::bytes(b"KWDA", &SF_IS_LOAD_DOOR.to_le_bytes())];
                out.splice(at..at, keywords);
            }
            out
        }
        Kind::Item | Kind::Note => {
            let mut out = on_template(&mut fo4, &tpl, &[common, &[b"DATA", b"DESC"]].concat());
            if let Some(scene) = fo4.iter().position(|e| e.is(b"GNAM")).filter(|_| kind == Kind::Note) {
                set(&mut out, Entry::bytes(b"DNAM", &SF_AUDIO_SLATE));
                out.push(fo4.remove(scene));
            }
            out
        }
        Kind::Book => on_template(&mut fo4, &tpl, &[common, &[b"DATA", b"DESC"]].concat()),
        Kind::Terminal => {
            // FO4 TERM has two `SNAM`s: the looping sound (4 bytes) and the marker rows.
            let markers = fo4.iter().find(|e| e.is(b"SNAM") && e.data.len() >= FO4_SNAM_ROW && e.data.len() % FO4_SNAM_ROW == 0).map(|e| starfield_markers(&e.data));
            let mut out = on_template(&mut fo4, &tpl, &[common, &[b"MNAM"]].concat());
            drop_component(&mut out, EFFECT_SEQUENCE);
            if let Some(markers) = markers {
                set(&mut out, Entry::bytes(b"SNAM", &markers));
            }
            let menu = c.note::<Menu>().cloned();
            let key = world.registries.try_get::<Menus>(MENUS).and_then(|m| m.first()).and_then(|m| m.get(&c.source)).copied();
            if let (Some(menu), Some(key)) = (menu, key) {
                if menu.dropped > 0 {
                    c.decisions.push(Decision { kind: TERMINAL_ITEMS_DROPPED, message: format!("{:06X}: {} FO4 conditions / items not converted", c.source.local, menu.dropped) });
                }
                set(&mut out, Entry::fk(b"DNAM", key));
                c.reports.push(Box::new(TerminalMenu { key, menu }));
            }
            out
        }
        Kind::Container => {
            let rows: Vec<Entry> = fo4.iter().filter(|e| e.is(b"CNTO")).cloned().collect();
            let mut out = on_template(&mut fo4, &tpl, &[common, &[b"DATA"]].concat());
            splice_rows(&mut out, Some(b"COCT"), b"CNTO", rows);
            open_close(c, &mut out, DOOR_GRAPH);
            out
        }
        Kind::Furniture => {
            let markers = fo4.iter().find(|e| e.is(b"SNAM")).map(|e| starfield_markers(&e.data)).filter(|m| !m.is_empty());
            let mut out = on_template(&mut fo4, &tpl, &[common, &[b"MNAM"]].concat());
            if let Some(markers) = markers {
                set(&mut out, Entry::bytes(b"SNAM", &markers));
            }
            out
        }
        Kind::Alch => {
            let value = fo4.iter().find(|e| e.is(b"ENIT")).and_then(|e| e.data.get(..4)).map(<[u8]>::to_vec);
            let mut out = on_template(&mut fo4, &tpl, &[common, &[b"DATA"]].concat());
            if let (Some(value), Some(enit)) = (value, out.iter_mut().find(|e| e.is(b"ENIT")).filter(|e| e.data.len() >= 4)) {
                enit.data[..4].copy_from_slice(&value);
            }
            let own: Vec<Entry> = fo4.iter().filter(|e| super::magic::of_effect(e)).cloned().collect();
            if own.iter().any(|e| e.is(b"EFID")) {
                let at = out.iter().position(|e| e.is(b"EFID")).unwrap_or(out.len());
                let mut index = 0;
                out.retain(|e| { index += 1; index <= at || !super::magic::of_effect(e) });
                out.splice(at..at, super::magic::effects(own));
            }
            out
        }
        Kind::Flora => {
            // A FO4 ingredient that does not convert was dropped in `admit`: the template's stays.
            let ingredient = fo4.iter().position(|e| e.is(b"PFIG")).map(|i| fo4.remove(i));
            let mut out = on_template(&mut fo4, &tpl, &[common, &[b"ATTX", b"PFPC"]].concat());
            out.retain(|e| !e.is(b"STOP"));
            if let Some(pfig) = ingredient {
                set(&mut out, pfig);
            }
            out
        }
    };
    if matches!(kind, Kind::Door | Kind::Container) {
        out.retain(|e| !e.is(b"NTRM"));
        if let Some(link) = link {
            let at = out.iter().rposition(|e| [b"MODL", b"FLLD", b"KWDA", b"DATA", b"FTYP"].contains(&&e.sig)).map_or(out.len(), |at| at + 1);
            out.insert(at, link);
        }
    }
    c.rec.flags = tpl.flags;
    c.rec.form_version = tpl.form_version;
    c.rec.version2 = tpl.version2;
    c.unresolved.clear();
    put(c, out);
    c.reports.push(Box::new(Rebuilt(c.rec.clone())));
    Outcome::KEEP
}

/// Puts `graph` on the record, with the rig and clips of its own model; false without a model.
fn open_close(c: &mut Cand, out: &mut Vec<Entry>, graph: &str) -> bool {
    let model = out.iter().find(|e| e.is(b"MODL")).map(|e| String::from_utf8_lossy(e.data.strip_suffix(&[0]).unwrap_or(&e.data)).into_owned());
    let Some(model) = model.filter(|m| !m.is_empty()) else { return false };
    let (rig, animations) = door_graph_paths(&model);
    let at = out.iter().position(|e| !e.is(b"EDID") && !e.is(b"OBND") && !e.is(b"ODTY")).unwrap_or(out.len());
    let z = |s: &[u8]| [s, &[0]].concat();
    let component = [(b"BFCB", z(ANIMATION_GRAPH)), (b"ANAM", z(graph.as_bytes())), (b"BNAM", z(rig.as_bytes())), (b"CNAM", z(animations.as_bytes())), (b"BFCE", Vec::new())];
    out.splice(at..at, component.iter().map(|(sig, data)| Entry::bytes(sig, data)));
    c.decisions.push(Decision { kind: DOOR_MODEL, message: model });
    true
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Sub};
    use conv_translate::world::RunConfig;

    use super::*;

    fn rec(sig: &Sig, form_id: u32, subs: &[(&Sig, &[u8])]) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.to_vec() }).collect() }
    }

    fn tpl(local: u32, sig: &Sig, subs: &[(&Sig, &[u8])]) -> Rec {
        Rec { form_version: 581, ..rec(sig, local, subs) }
    }

    fn world(source: Vec<Rec>, templates: Vec<Rec>) -> World {
        let source = Plugin::from_records("Fallout4.esm", &[], &source).unwrap();
        let starfield = Plugin::from_records("Starfield.esm", &[], &templates).unwrap();
        let config = RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Mod.esm".into(), target_localized: true };
        World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(starfield)]).unwrap()
    }

    #[test]
    fn a_terminal_holotape_holds_the_text_of_its_pages() {
        let id = |n: u32| n.to_le_bytes();
        let source = vec![
            rec(b"NOTE", 0x801, &[(b"EDID", b"Tape\0"), (b"DNAM", &[FO4_TAPE_TERMINAL]), (b"SNAM", &id(0x802))]),
            rec(b"TERM", 0x802, &[(b"EDID", b"Menu\0"), (b"WNAM", &id(1)), (b"ITXT", &id(2)), (b"UNAM", &id(3)), (b"ITXT", &id(2)), (b"TNAM", &id(0x803))]),
            rec(b"TERM", 0x803, &[(b"EDID", b"Sub\0"), (b"BTXT", &id(4)), (b"TNAM", &id(0x802))]),
        ];
        let mut w = world(source, vec![]);
        w.source_strings = [(1, "Welcome"), (2, "Log"), (3, "Page"), (4, "Deep")].into_iter().map(|(id, t)| (id, t.to_string())).collect();
        assert_eq!(terminal_text(&w, 0x802, &mut Vec::new()), "Welcome\n\nLog\n\nPage\n\nLog\n\nDeep");
    }

    /// `admit` then `post` on the source record `raw`, as the driver runs them (no map in between).
    fn convert(w: &World, raw: u32) -> Cand {
        let (admit, post) = hooks(w).unwrap();
        let source = w.source.read(raw).unwrap();
        let mut c = crate::translate::records::tests::cand(&source.sig, source.subs.iter().map(|s| Entry::bytes(&s.sig, &s.data)).collect());
        c.source = w.source_key(raw).unwrap();
        let outcome = admit(w, &mut c);
        if c.apply(outcome) {
            let outcome = post(w, &mut c);
            c.apply(outcome);
        }
        c
    }

    fn sigs(c: &Cand) -> Vec<String> {
        c.rec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect()
    }

    #[test]
    fn furniture_follows_bench_type_then_markers_then_names() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(furniture(2, 0, &names(&["workbenchweapons"])), Ok(SF_WEAPON_BENCH));
        assert_eq!(furniture(7, 0, &[]), Ok(SF_ARMOR_BENCH));
        assert_eq!(furniture(5, 0, &[]), Ok(SF_CHEM_BENCH));
        assert_eq!(furniture(1, 0, &names(&["workbenchcooking"])), Ok(SF_CRAFTING_BENCH), "create-object benches use the generic bench");
        assert_eq!(furniture(8, 0, &[]).unwrap_err().0, "fo4_workbench_unsupported");
        assert_eq!(furniture(9, 0, &[]).unwrap_err().0, "fo4_workbench_unsupported");
        assert_eq!(furniture(0, 0, &names(&["powerarmorfurnituret51"])).unwrap_err().0, "fo4_power_armor_furniture");
        assert_eq!(furniture(0, 0, &names(&["ambushradroachwall"])).unwrap_err().0, "fo4_creature_furniture");
        assert_eq!(furniture(0, FO4_FURN_SLEEP, &names(&["workshopnpcbedplayerhouselay01"])), Ok(SF_BED));
        assert_eq!(furniture(0, 1, &names(&["npcbenchhightechmetalbenchsit01"])), Ok(SF_CHAIR));
        assert_eq!(furniture(0, 1, &names(&["npcwallleanmarker", "animfurnlean"])), Ok(SF_LEAN));
        assert_eq!(furniture(0, 1, &names(&["npcushermarker"])), Ok(SF_STAND));
    }

    #[test]
    fn locks_keep_level_and_converted_key() {
        let xloc = |level: u8, key: u32| [&[level, 0, 0, 0][..], &key.to_le_bytes(), &[0; 8]].concat();
        let w = world(vec![rec(b"KEYM", 0x000810, &[(b"EDID", b"CellarKey\0")]), rec(b"STAT", 0x000811, &[(b"EDID", b"Rock\0")])], Vec::new());
        let run = |data: Vec<u8>| {
            let mut c = crate::translate::records::tests::cand(b"REFR", vec![Entry::bytes(b"XLOC", &data)]);
            let outcome = lock_data(&w, &mut c);
            assert!(c.apply(outcome));
            c
        };
        let c = run(xloc(50, 0));
        assert_eq!(c.rec.subs[0].data, [50, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0], "advanced, flag bit 0 set");
        assert!(c.rec.sites.is_empty());
        let c = run(xloc(255, 0x000810));
        assert_eq!(c.rec.subs[0].data[..9], [255, 0, 0, 0, 0x10, 0x08, 0, 0, 1]);
        assert_eq!(c.rec.sites[0].kind, SiteKind::FormRef(w.source_key(0x000810).unwrap()), "the key remaps to the converted KEYM");
        let c = run(xloc(0, 0x000811));
        assert_eq!(c.rec.subs[0].data, [0; 16], "a non-key FormID is cleared; no level, no flag");
        assert_eq!(run(xloc(1, 0)).rec.subs[0].data[0], 25, "FO4 novice 1 is novice");
    }

    #[test]
    fn markers_become_metric_starfield_rows() {
        let mut row = Vec::new();
        for v in [-69.99125f32, 0.0, 139.9825, std::f32::consts::FRAC_PI_2] {
            row.extend(v.to_le_bytes());
        }
        row.extend(0x0012_3456u32.to_le_bytes());
        row.extend([0x0D, 0xFF, 0xFF, 0xFF]);
        let out = starfield_markers(&[row.clone(), row].concat());
        assert_eq!(out.len(), 2 * SF_SNAM_ROW);
        let f = |at: usize| f32::from_le_bytes(out[at..at + 4].try_into().unwrap());
        assert!((f(0) + 1.0).abs() < 1e-5 && f(4) == 0.0 && (f(8) - 2.0).abs() < 1e-5, "offsets in metres");
        assert_eq!(f(12), std::f32::consts::FRAC_PI_2, "rotation carried");
        assert_eq!(&out[16..28], &[0, 0, 0, 0, 0x0D, 0xFF, 0xFF, 0xFF, 0x0D, 0xFF, 0xFF, 0xFF], "null keyword, entry bits as entry and exit");
    }

    #[test]
    fn records_rebuild_on_their_templates() {
        let misc = 0x000801;
        let unconverted = 0x000802;
        let cnto = |item: u32| [item.to_le_bytes(), 1u32.to_le_bytes()].concat();
        let lvlo = |item: u32| [&[1, 0, 0, 0][..], &item.to_le_bytes(), &[1, 0, 0, 0]].concat();
        let mut snam = vec![0u8; FO4_SNAM_ROW];
        snam[20] = 0x01;
        let mut get_global_value = [0u8; 32];
        get_global_value[8] = 74;
        let source = vec![
            rec(b"MISC", misc, &[(b"EDID", b"Wrench\0"), (b"OBND", &[1; 24]), (b"FULL", b"Wrench\0"), (b"MODL", b"Props\\Wrench.nif\0"), (b"DATA", &[5, 0, 0, 0, 0, 0, 128, 63])]),
            rec(b"STAT", unconverted, &[(b"EDID", b"Rock\0")]),
            rec(b"CONT", 0x000803, &[(b"EDID", b"Desk\0"), (b"MODL", b"Desk.nif\0"), (b"COCT", &2u32.to_le_bytes()), (b"CNTO", &cnto(misc)), (b"CNTO", &cnto(unconverted)), (b"DATA", &[2, 0, 0, 0, 0])]),
            rec(b"LVLI", 0x000804, &[(b"EDID", b"LLJunk\0"), (b"LLCT", &[2]), (b"LVLO", &lvlo(misc)), (b"LVLO", &lvlo(unconverted))]),
            rec(b"LVLI", 0x000805, &[(b"EDID", b"LLRocks\0"), (b"LVLO", &lvlo(unconverted))]),
            rec(b"FURN", 0x000806, &[(b"EDID", b"NpcChairSit\0"), (b"MODL", b"Chair.nif\0"), (b"MNAM", &1u32.to_le_bytes()), (b"WBDT", &[0]), (b"SNAM", &snam)]),
            rec(b"TERM", 0x000807, &[
                (b"EDID", b"Terminal\0"), (b"WNAM", b"Welcome\0"), (b"FULL", b"Terminal\0"), (b"MODL", b"Terminal.nif\0"), (b"SNAM", &[0; 4]), (b"MNAM", &1u32.to_le_bytes()), (b"SNAM", &snam),
                (b"BSIZ", &1u32.to_le_bytes()), (b"BTXT", b"Body\0"), (b"CTDA", &get_global_value), (b"ISIZ", &3u32.to_le_bytes()),
                (b"ITXT", b"Log\0"), (b"ANAM", &[FO4_ITEM_TEXT]), (b"ITID", &[1, 0]), (b"UNAM", b"Page\0"),
                (b"ITXT", b"More\0"), (b"ANAM", &[FO4_ITEM_SUBMENU]), (b"ITID", &[2, 0]), (b"TNAM", &0x00080Au32.to_le_bytes()),
                (b"ITXT", b"Top\0"), (b"ANAM", &[5]), (b"ITID", &[3, 0]),
            ]),
            rec(b"TERM", 0x00080A, &[(b"EDID", b"SubTerminal\0")]),
            rec(b"NOTE", 0x000808, &[(b"EDID", b"Holotape\0"), (b"MODL", b"Holotape.nif\0"), (b"DNAM", &[1])]),
            rec(b"DOOR", 0x000809, &[(b"EDID", b"Door\0"), (b"MODL", b"Door.nif\0"), (b"SNAM", &[0; 4]), (b"FNAM", &[0x10])]),
            rec(b"DOOR", 0x00080B, &[(b"EDID", b"LoadDoor\0"), (b"MODL", b"LoadDoor.nif\0"), (b"FNAM", &[0])]),
            rec(b"REFR", 0x00080C, &[(b"NAME", &0x00080Bu32.to_le_bytes()), (b"XTEL", &[0; 32]), (b"DATA", &[0; 24])]),
            rec(b"REFR", 0x00080D, &[(b"NAME", &0x000809u32.to_le_bytes()), (b"DATA", &[0; 24])]),
        ];
        let graph: &[u8] = b"BGSAnimationGraph_Component\0";
        let templates = vec![
            tpl(SF_MISC, b"MISC", &[(b"OBND", &[0; 24]), (b"FULL", &[0; 4]), (b"MODL", b"tpl.nif\0"), (b"KSIZ", &[1, 0, 0, 0]), (b"KWDA", &[9; 4]), (b"DATA", &[0; 8])]),
            tpl(SF_CONTAINER, b"CONT", &[(b"OBND", &[0; 24]), (b"MODL", b"tpl.nif\0"), (b"COCT", &[1, 0, 0, 0]), (b"CNTO", &[7; 8]), (b"DATA", &[0; 5]), (b"STOP", &[])]),
            tpl(super::super::npc::SF_ITEM_LIST, b"LVLI", &[(b"OBND", &[0; 24]), (b"LVLD", &[0; 4]), (b"LLCT", &[1]), (b"LVLO", &[7; 12])]),
            tpl(SF_CHAIR, b"FURN", &[(b"OBND", &[0; 24]), (b"BFCB", graph), (b"BNAM", b"tpl.rig\0"), (b"BFCE", &[]), (b"BFCB", b"TESImageSpaceModifiableForm_Component\0"), (b"MNAM", &[5; 4]), (b"BFCE", &[]), (b"MODL", b"tpl.nif\0"), (b"MNAM", &[0; 4]), (b"WBDT", &[0]), (b"FNPR", &[0; 4]), (b"SNAM", &[0; 28]), (b"STOP", &[])]),
            tpl(SF_TERMINAL, b"TERM", &[(b"OBND", &[0; 24]), (b"BFCB", graph), (b"ANAM", b"tpl.agx\0"), (b"BFCE", &[]), (b"BFCB", b"BGSEffectSequenceComponent\0"), (b"REFL", &[1; 8]), (b"BFCE", &[]), (b"DNAM", &[9; 4]), (b"FULL", &[0; 4]), (b"MODL", b"tpl.nif\0"), (b"MNAM", &[0; 4]), (b"SNAM", &[0; 28]), (b"STOP", &[])]),
            tpl(SF_BOOK, b"BOOK", &[(b"OBND", &[0; 24]), (b"MODL", b"tpl.nif\0"), (b"DESC", &[1; 4]), (b"DATA", &[0; 8]), (b"DNAM", &[0; 13])]),
            tpl(SF_DOOR, b"DOOR", &[(b"OBND", &[0; 24]), (b"MODL", b"tpl.nif\0"), (b"DOSH", &[3; 40]), (b"FNAM", &[0])]),
        ];
        let mut w = world(source, templates);
        let plugin = w.names.get("Fallout4.esm").unwrap();
        let menu_of = move |local: u32| FormKey { plugin, local: 0xF00 + local };
        let menus: Menus = [0x000807, 0x00080A].into_iter().map(|local| (w.source_key(local).unwrap(), menu_of(local))).collect();
        w.registries.insert(MENUS, vec![menus.clone()]);
        assert_eq!(seed_load_doors(&mut w), 1, "only the door a ref teleports through");
        let w = w;
        let key = |local: u32| w.source_key(local).unwrap();

        let c = convert(&w, misc);
        assert_eq!(sigs(&c), ["EDID", "OBND", "FULL", "MODL", "KSIZ", "KWDA", "DATA"]);
        assert_eq!(c.rec.subs[3].data, b"Props\\Wrench.nif\0", "FO4 model");
        assert_eq!(c.rec.subs[1].data, [1; 24], "FO4 bounds");
        assert_eq!(c.rec.subs[6].data, [5, 0, 0, 0, 0, 0, 128, 63], "FO4 value and weight");

        let c = convert(&w, 0x000803);
        assert_eq!(sigs(&c), ["EDID", "OBND", "BFCB", "ANAM", "BNAM", "CNAM", "BFCE", "MODL", "COCT", "CNTO", "DATA", "STOP"], "opens and closes");
        assert!(c.decisions.iter().any(|d| d.kind == DOOR_MODEL && d.message == "Desk.nif"));
        assert_eq!(c.rec.subs[8].data, 1u32.to_le_bytes());
        assert!(c.rec.sites.iter().any(|s| s.sub == 9 && s.kind == SiteKind::FormRef(key(misc))));
        assert!(c.decisions.iter().any(|d| d.kind == ENTRIES_DROPPED && d.message.contains("1 of 2")));

        let c = convert(&w, 0x000804);
        assert!(c.live());
        assert_eq!(c.rec.subs.iter().filter(|s| s.sig == *b"LVLO").count(), 1, "the list keeps its converted entry");
        let c = convert(&w, 0x000805);
        assert!(!c.live(), "a list with nothing that converts is skipped");

        let c = convert(&w, 0x000806);
        assert_eq!(sigs(&c), ["EDID", "OBND", "BFCB", "MNAM", "BFCE", "MODL", "MNAM", "WBDT", "FNPR", "SNAM", "STOP"], "no template animation graph");
        assert_eq!(c.rec.subs[3].data, [5; 4], "a component's MNAM stays the template's");
        assert_eq!(c.rec.subs[6].data, 1u32.to_le_bytes(), "FO4 active markers");
        assert_eq!(c.rec.subs[9].data.len(), SF_SNAM_ROW);

        let c = convert(&w, 0x000807);
        assert_eq!((c.rec.sig, sigs(&c)), (*b"TERM", ["EDID", "OBND", "DNAM", "FULL", "MODL", "MNAM", "SNAM", "STOP"].map(String::from).to_vec()), "no template graph or effect sequence");
        assert!(c.rec.sites.iter().any(|s| s.sub == 2 && s.kind == SiteKind::FormRef(menu_of(0x000807))), "DNAM opens its own menu");
        assert_eq!((c.rec.subs[5].data.as_slice(), c.rec.subs[6].data.len()), (&1u32.to_le_bytes()[..], SF_SNAM_ROW), "FO4 markers");
        assert!(!c.decisions.iter().any(|d| d.kind == TERMINAL_ITEMS_DROPPED));
        let menu = c.reports.iter().find_map(|r| r.downcast_ref::<TerminalMenu>()).expect("menu report");
        assert_eq!(menu.key, menu_of(0x000807));
        let tmlm = tpl(SF_TERMINAL_MENU, b"TMLM", &[(b"FULL", &[0; 4]), (b"TMVT", &[1, 0, 0, 0]), (b"DNAM", &[1]), (b"SNAM", &[2, 0, 0, 0]), (b"INAM", &[0; 4]), (b"BSIZ", &[0; 4]), (b"TPLT", &[0])]);
        let entries = menu_entries(&w, &menu.menu, &tmlm, &menus);
        let names: Vec<String> = entries.iter().map(|e| String::from_utf8_lossy(&e.sig).into_owned()).collect();
        assert_eq!(names, ["EDID", "FULL", "TMVT", "DNAM", "SNAM", "INAM", "BSIZ", "BTXT", "TPLT", "BTXT", "CTDA", "TPLT", "ISIZ", "ITXT", "ISTX", "ISET", "ITID", "UNAM", "ITXT", "ISTX", "ISET", "ITID", "TNAM", "ITXT", "ISTX", "ISET", "ITID"]);
        assert_eq!(entries[0].data, b"TerminalMenu\0");
        assert_eq!((entries[6].data.as_slice(), entries[7].data.as_slice(), entries[9].data.as_slice()), (&2u32.to_le_bytes()[..], &b"Welcome\0"[..], &b"Body\0"[..]), "welcome then body");
        assert_eq!(entries[15].data, [SF_ITEM_TEXT, 0, 0, 0, 8, 0, 0, 0]);
        assert_eq!((entries[17].data.as_slice(), entries[20].data[0], entries[25].data[0]), (&b"Page\0"[..], SF_ITEM_SUBMENU, SF_ITEM_TO_TOP));
        assert_eq!(entries[22].sites, vec![(0, SiteKind::FormRef(menu_of(0x00080A)))], "the submenu terminal's own menu");
        let c = convert(&w, 0x000808);
        assert_eq!((c.rec.sig, sigs(&c)), (*b"BOOK", ["EDID", "OBND", "MODL", "DATA", "DNAM"].map(String::from).to_vec()), "no FO4 text: no DESC");

        let c = convert(&w, 0x000809);
        assert_eq!(sigs(&c), ["EDID", "OBND", "BFCB", "ANAM", "BNAM", "CNAM", "BFCE", "MODL", "DOSH", "FNAM"]);
        assert_eq!(c.rec.subs[4].data, b"door\\characterassets\\skeleton.rig\0", "the rig starfield_meshes writes");
        assert_eq!(c.rec.subs[9].data, [0x10], "FO4 door flags");
        assert!(c.decisions.iter().any(|d| d.kind == DOOR_MODEL && d.message == "Door.nif"));
        assert_eq!(c.rec.subs[3].data, [DOOR_GRAPH.as_bytes(), &[0]].concat());

        let c = convert(&w, 0x00080B);
        assert_eq!(sigs(&c), ["EDID", "OBND", "BFCB", "ANAM", "BNAM", "CNAM", "BFCE", "MODL", "KSIZ", "KWDA", "DOSH", "FNAM"]);
        assert_eq!(c.rec.subs[3].data, [LOAD_DOOR_GRAPH.as_bytes(), &[0]].concat(), "the vanilla load-door graph");
        assert_eq!(c.rec.subs[9].data, SF_IS_LOAD_DOOR.to_le_bytes(), "IsLoadDoor");
        assert_eq!(door_graph_paths(r"Meshes\SetDressing\Doors\PaintedWoodDoor01.nif").1, r"setdressing\doors\paintedwooddoor01\animations");
    }
}
