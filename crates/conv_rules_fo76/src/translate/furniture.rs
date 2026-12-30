//! FURN/TERM/ACTI rules of lane C: music instruments as VMAD, marker parameter rename, FO4 scripts and
//! keywords furniture needs, workbench data and marker bits.

use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};
use esp_authoring_core::plugin_runtime::build_vmad_bytes_from_payload;
use serde_json::Value;

use super::fields::{edit, key, take, put, Entry, FO4_MASTER, FO76_MASTER, V};
use super::lane_c::{eid, own_key, plugin_name, raw, raw_mut, set_int, view};

const FURNITURE_INTERACTION_POINT_BITS: u32 = 0x003F_FFFF;
const FURNITURE_HAS_MODEL_BIT: u32 = 0x4000_0000;
const FURNITURE_MARKER_PARAMETERS_ROW_LEN: usize = 24;
const FO4_POWER_ARMOR_FURNITURE_KEYWORD: u32 = 0x03430B;
const FO4_POWER_ARMOR_FIRST_PERSON_KEYWORD: u32 = 0x0A56D7;
const FO4_POWER_ARMOR_BATTERY_INSERT_ANIM_KEYWORD: u32 = 0x05BDA8;
const FO4_PLAYER_PATH_TO_FURNITURE_KEYWORD: u32 = 0x06D5BB;
const FO4_POWER_ARMOR_BATTERY_ITEM_KEYWORD: u32 = 0x05BDAA;
const POWER_ARMOR_BATTERY_INSERT_SCRIPT: &str = "PowerArmorBatteryInsertScript";
const FO4_WORKBENCH_GENERAL_KEYWORD: u32 = 0x091FD4;
const FO4_WORKSHOP_ITEM_KEYWORD: u32 = 0x054BA6;
const WORKBENCH_SCRIPT: &str = "WorkbenchScript";
const POWER_ARMOR_WORKBENCH_SCRIPT: &str = "PowerArmorWorkbench";
/// The properties FO4's script uses, as FO4's own stations set them.
const POWER_ARMOR_WORKBENCH_PROPERTIES: [(&str, u32); 8] = [
    ("powerArmorFurnitureKW", FO4_POWER_ARMOR_FURNITURE_KEYWORD),
    ("workbenchAnimKeyword", 0x15FA1C),
    ("workbenchKeyword", 0x102152),
    ("ignoreWorkbenchDataKeyword", 0x16FF02),
    ("powerArmorKW", 0x04D8A1),
    ("LinkedWorkbenchContainerKeyword", 0x1D1BEF),
    ("AnimFurnWorkbenchPowerArmor", 0x15FA1C),
    ("Tutorial", 0x160147),
];
const MUSIC_INSTRUMENT_SCRIPT: &str = "B21MusicInstrumentScript";
const DEFAULT_ONE_STATE_ACTIVATOR_SCRIPT: &str = "Default1StateActivator";
const FO76_DEFAULT_ONE_STATE_ANIMATION: &str = "Play01";
const DEFAULT_SEND_STORY_EVENT_ON_MENU_ITEM_RUN_SCRIPT: &str = "DefaultSendStoryEventOnMenuItemRun";
const EXPECTED_QUEST_TO_START_MEMBER: &str = "ExpectedQuestToStart";
const UNIQUE_QUEST_TO_ADD_PLAYER_MEMBER: &str = "UniqueQuestToAddPlayer";
const EN05_TERMINAL_MENU_ITEM_TARGET: i64 = 1;
const MTR06_PHYSICAL_EXAM_TERMINAL_FORM_ID: u32 = 0x065BDD;
const MTR06_PHYSICAL_EXAM_TERMINAL_EDITOR_ID: &str = "MTR06_PhysicalExamTerminal_CharlestonHerald";
const MTR06_PHYSICAL_EXAM_TERMINAL_SCRIPT: &str = "PhysicalExamTerminalRefScript";
const MTR06_PHYSICAL_EXAM_MENU_ITEM_TARGET: i64 = 1;
const MTR06_PHYSICAL_EXAM_STORY_EVENT_FORM_ID: u32 = 0x06EFC6;
const FO4_VMAD_VERSION: u16 = 6;
const FO4_VMAD_OBJECT_FORMAT: u16 = 2;
pub const VMAD_PROPERTY_FLAG_EDITED: u8 = 1;
const MUSIC_INSTRUMENT_ROLES: [(&str, usize); 4] = [("Intro", 0), ("Rhythm", 1), ("Lead", 2), ("Outro", 3)];
const EN05_TERMINAL_STORY_QUEST_BINDINGS: &[(u32, &str, u32, u32)] = &[
    (0x1820CF, "EN05_MarksmanshipCourseTerminal", 0x08D23B, 0x1820D3),
    (0x1820DD, "EN05_ObstacleCourseTerminal", 0x09C824, 0x18211C),
    (0x182129, "EN05_PatriotismTerminal", 0x08C881, 0x18212A),
];

pub fn vmad_contains_name(bytes: &[u8], name: &str) -> bool {
    let mut needle = (name.len() as u16).to_le_bytes().to_vec();
    needle.extend_from_slice(name.as_bytes());
    bytes.windows(needle.len()).any(|w| w == needle)
}

fn fo4_keyword(world: &World, e: &Entry, keyword: u32) -> bool {
    match raw(e) {
        Some(b) => b.chunks_exact(4).any(|r| u32::from_le_bytes(r.try_into().unwrap()) & 0x00FF_FFFF == keyword),
        None => e.sites.iter().any(|(_, s)| matches!(s, SiteKind::FormRef(k) if k.local == keyword && plugin_name(world, *k).eq_ignore_ascii_case(FO4_MASTER))),
    }
}

fn has_keyword(world: &World, c: &Cand, keyword: u32) -> bool {
    view(c).iter().any(|e| e.is(b"KWDA") && fo4_keyword(world, e, keyword))
}

fn fo4_vmad_object_property(name: &str, form_id: u32) -> Value {
    serde_json::json!({
        "propertyName": name, "Type": "Object", "Flags": VMAD_PROPERTY_FLAG_EDITED,
        "Value": { "Alias": -1, "FormID": { "reference": { "plugin": FO4_MASTER, "object_id": format!("{form_id:06X}") } } },
    })
}

fn single_script_vmad(script: &str, properties: Vec<Value>) -> Vec<u8> {
    let payload = serde_json::json!({
        "Version": FO4_VMAD_VERSION, "Object Format": FO4_VMAD_OBJECT_FORMAT,
        "Scripts": [{ "ScriptName": script, "Properties": properties }],
    });
    build_vmad_bytes_from_payload(&payload, &[FO4_MASTER.to_string()], FO76_MASTER).expect("fixed FO4 VMAD payload encodes")
}

fn power_armor_furniture_vmad_bytes() -> Vec<u8> {
    single_script_vmad(
        POWER_ARMOR_BATTERY_INSERT_SCRIPT,
        vec![
            fo4_vmad_object_property("firstPersonKW", FO4_POWER_ARMOR_FIRST_PERSON_KEYWORD),
            fo4_vmad_object_property("batteryInsertAnimKW", FO4_POWER_ARMOR_BATTERY_INSERT_ANIM_KEYWORD),
            fo4_vmad_object_property("PlayerPathToFurniture", FO4_PLAYER_PATH_TO_FURNITURE_KEYWORD),
            fo4_vmad_object_property("batteryItemKW", FO4_POWER_ARMOR_BATTERY_ITEM_KEYWORD),
            fo4_vmad_object_property("powerArmorFurnitureKW", FO4_POWER_ARMOR_FURNITURE_KEYWORD),
        ],
    )
}

fn workbench_script_vmad_bytes() -> Vec<u8> {
    single_script_vmad(WORKBENCH_SCRIPT, vec![fo4_vmad_object_property("WorkshopItemKeyword", FO4_WORKSHOP_ITEM_KEYWORD)])
}

fn fill_power_armor_workbench_script(f: &mut [Entry]) {
    let Some(bytes) = f.iter_mut().find(|e| e.is(b"VMAD")).and_then(raw_mut) else { return };
    if single_propertyless_script_count_offset(bytes, POWER_ARMOR_WORKBENCH_SCRIPT).is_some() {
        let properties = POWER_ARMOR_WORKBENCH_PROPERTIES.iter().map(|&(name, id)| fo4_vmad_object_property(name, id)).collect();
        *bytes = single_script_vmad(POWER_ARMOR_WORKBENCH_SCRIPT, properties);
    }
}

fn append_furniture_vmad_script(f: &mut Vec<Entry>, script: Vec<u8>, script_name: &str) {
    let Some(e) = f.iter_mut().find(|e| e.is(b"VMAD")) else {
        f.insert(0, Entry::bytes(b"VMAD", &script));
        return;
    };
    let Some(bytes) = raw_mut(e) else { return };
    if bytes.len() < 6
        || u16::from_le_bytes([bytes[0], bytes[1]]) != FO4_VMAD_VERSION
        || u16::from_le_bytes([bytes[2], bytes[3]]) != FO4_VMAD_OBJECT_FORMAT
        || vmad_contains_name(bytes, script_name)
    {
        return;
    }
    let Some(count) = u16::from_le_bytes([bytes[4], bytes[5]]).checked_add(1) else { return };
    bytes[4..6].copy_from_slice(&count.to_le_bytes());
    bytes.extend_from_slice(&script[6..]);
}

pub fn lower_music_instrument_to_vmad(world: &World, masters: &[String], c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"FURN" {
        return Outcome::KEEP;
    }
    let mut f = take(c);
    if let Some(bytes) = f.iter().find(|e| e.is(b"FNMU")).and_then(|e| music_instrument_keys(c, e)).and_then(|keys| music_instrument_vmad(world, masters, keys)) {
        f.retain(|e| !e.is(b"VMAD"));
        let e = f.iter_mut().find(|e| e.is(b"FNMU")).expect("FNMU survives the VMAD retain");
        *e = Entry::bytes(b"VMAD", &bytes);
    }
    put(c, f);
    Outcome::KEEP
}

fn music_instrument_keys(c: &Cand, e: &Entry) -> Option<[Option<FormKey>; 4]> {
    let b = raw(e).filter(|b| b.len() == 16)?;
    let mut keys = [None; 4];
    for (i, chunk) in b.chunks_exact(4).enumerate() {
        let id = u32::from_le_bytes(chunk.try_into().unwrap());
        if id != 0 {
            keys[i] = Some(own_key(c, id));
        }
    }
    (keys[1].is_some() && keys[2].is_some()).then_some(keys)
}

fn music_instrument_vmad(world: &World, masters: &[String], keys: [Option<FormKey>; 4]) -> Option<Vec<u8>> {
    let properties: Vec<Value> = MUSIC_INSTRUMENT_ROLES
        .iter()
        .filter_map(|(name, i)| {
            let k = keys[*i]?;
            Some(serde_json::json!({
                "propertyName": name, "Type": "Object", "Flags": VMAD_PROPERTY_FLAG_EDITED,
                "Value": { "Alias": -1, "FormID": { "reference": { "plugin": plugin_name(world, k), "object_id": format!("{:06X}", k.local) } } },
            }))
        })
        .collect();
    let payload = serde_json::json!({
        "Version": FO4_VMAD_VERSION, "Object Format": FO4_VMAD_OBJECT_FORMAT,
        "Scripts": [{ "ScriptName": MUSIC_INSTRUMENT_SCRIPT, "Properties": properties }],
    });
    build_vmad_bytes_from_payload(&payload, masters, FO76_MASTER)
}

pub fn rename_furniture_marker_parameters(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"FURN" {
        for s in c.rec.subs.iter_mut().filter(|s| s.sig == *b"ZNAM") {
            s.sig = *b"SNAM";
        }
    }
    Outcome::KEEP
}

pub fn ensure_default_one_state_activator_animation(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"ACTI" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let Some(bytes) = f.iter_mut().find(|e| e.is(b"VMAD")).and_then(raw_mut) else { return };
        let Some(at) = single_propertyless_script_count_offset(bytes, DEFAULT_ONE_STATE_ACTIVATOR_SCRIPT) else { return };
        // FO76's one-state graph listens for Play01, FO4's script default is "open".
        bytes[at..at + 2].copy_from_slice(&1u16.to_le_bytes());
        push_vmad_string(bytes, "Anim");
        bytes.push(2);
        bytes.push(VMAD_PROPERTY_FLAG_EDITED);
        push_vmad_string(bytes, FO76_DEFAULT_ONE_STATE_ANIMATION);
    });
    Outcome::KEEP
}

fn push_vmad_string(bytes: &mut Vec<u8>, value: &str) {
    bytes.extend_from_slice(&(value.len() as u16).to_le_bytes());
    bytes.extend_from_slice(value.as_bytes());
}

fn single_propertyless_script_count_offset(bytes: &[u8], script: &str) -> Option<usize> {
    if bytes.len() < 11
        || u16::from_le_bytes([bytes[0], bytes[1]]) != FO4_VMAD_VERSION
        || u16::from_le_bytes([bytes[2], bytes[3]]) != FO4_VMAD_OBJECT_FORMAT
        || u16::from_le_bytes([bytes[4], bytes[5]]) != 1
    {
        return None;
    }
    let name_end = 8 + usize::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let at = name_end + 1;
    if at + 2 != bytes.len() || !bytes.get(8..name_end)?.eq_ignore_ascii_case(script.as_bytes()) || bytes[at..at + 2] != [0, 0] {
        return None;
    }
    Some(at)
}

fn no_bench_type(e: &Entry) -> bool {
    match e.v() {
        V::None => true,
        V::Uint(v) => v & 0xFF == 0,
        V::Int(v) => v & 0xFF == 0,
        // shortcut: a struct value is never decoded for FO76 WBDT.
        _ => raw(e).is_some_and(|b| b.first().is_none_or(|t| *t == 0)),
    }
}

pub fn drop_furniture_workbench_data_without_bench_type(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"FURN" {
        edit(c, |f| f.retain(|e| !e.is(b"WBDT") || !no_bench_type(e)));
    }
    Outcome::KEEP
}

/// FO76 gives CAMP-buildable crafting benches one-hit destruction data so raiders can break CAMPs; FO4
/// benches are never destructible, and the world-placed benches share these bases.
pub fn strip_workbench_destructibles(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"FURN" {
        edit(c, strip_workbench_destruction);
    }
    Outcome::KEEP
}

/// FO4 cannot limit the damage per second an object takes, and the 100 health of the pipe in the raiders'
/// defence event were gone within seconds.
pub fn harden_raider_camp_pipe(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"ACTI" && eid(c).is_some_and(|e| e.eq_ignore_ascii_case("W05_Wl059_Pipe_LDI")) {
        edit(c, |f| set_destructible_health(f, 1000));
    }
    Outcome::KEEP
}

fn set_destructible_health(f: &mut [Entry], health: u32) {
    if let Some(dest) = f.iter_mut().find(|e| e.is(b"DEST")) {
        dest.write_u32(health);
    }
}

fn strip_workbench_destruction(f: &mut Vec<Entry>) {
    if f.iter().any(|e| e.is(b"WBDT") && !no_bench_type(e)) {
        super::actors::strip_destructible_groups(f, |_| true);
    }
}

pub fn ensure_power_armor_furniture_vmad(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"FURN" && has_keyword(world, c, FO4_POWER_ARMOR_FURNITURE_KEYWORD) {
        edit(c, |f| append_furniture_vmad_script(f, power_armor_furniture_vmad_bytes(), POWER_ARMOR_BATTERY_INSERT_SCRIPT));
    }
    Outcome::KEEP
}

/// Every FO4 crafting bench carries `WorkbenchScript` (claims an unowned linked workshop); FO76 benches carry
/// their own scripts, so the FO4 one is appended. FO76's power armor stations name FO4's station script without
/// any property, and FO4 has no defaults for them: such a station would do nothing.
pub fn ensure_workbench_script_vmad(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"FURN" && has_keyword(world, c, FO4_WORKBENCH_GENERAL_KEYWORD) {
        edit(c, |f| {
            fill_power_armor_workbench_script(f);
            append_furniture_vmad_script(f, workbench_script_vmad_bytes(), WORKBENCH_SCRIPT);
        });
    }
    Outcome::KEEP
}

/// FO76 TERM reuses `SNAM` for a looping sound; FO4 only reads whole marker-parameter rows there.
pub fn strip_term_looping_sound_snam(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"TERM" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        f.retain(|e| {
            !e.is(b"SNAM")
                || match e.kind {
                    Kind::FormIds => !e.data.is_empty(),
                    Kind::Fitted | Kind::Hand(_) => true,
                    _ => raw(e).is_some_and(|b| !b.is_empty() && b.len() % FURNITURE_MARKER_PARAMETERS_ROW_LEN == 0),
                }
        });
    });
    Outcome::KEEP
}

fn marker_count(e: &Entry, rows: bool) -> usize {
    match e.kind {
        Kind::None => 0,
        Kind::FormIds => e.data.len() / 4,
        Kind::Bytes | Kind::Relaid if rows => e.data.len() / FURNITURE_MARKER_PARAMETERS_ROW_LEN,
        _ => 1,
    }
}

fn u32_value(e: &Entry) -> Option<u32> {
    match e.v() {
        V::Uint(n) => Some(n as u32),
        V::Int(n) => Some(n as u32),
        _ => raw(e).filter(|b| b.len() >= 4).map(|b| u32::from_le_bytes(b[..4].try_into().unwrap())),
    }
}

pub fn clear_invalid_furniture_active_marker_bits(_: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.rec.sig, b"FURN" | b"TERM") {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let markers = f
            .iter()
            .map(|e| match &e.sig {
                b"SNAM" => marker_count(e, true),
                b"FNPR" | b"ENAM" | b"NAM0" => marker_count(e, false),
                _ => 0,
            })
            .max()
            .unwrap_or(0)
            .min(22);
        for e in f.iter_mut().filter(|e| e.is(b"MNAM")) {
            let Some(raw_bits) = u32_value(e) else { continue };
            let active = raw_bits & FURNITURE_INTERACTION_POINT_BITS;
            let mut valid = 0u32;
            if raw_bits & FURNITURE_HAS_MODEL_BIT != 0 && active & 1 != 0 {
                valid |= 1;
            }
            let mut remaining = markers;
            for i in 0..22 {
                let bit = 1u32 << i;
                if active & bit == 0 || valid & bit != 0 {
                    continue;
                }
                if remaining == 0 {
                    break;
                }
                valid |= bit;
                remaining -= 1;
            }
            let mask = active & !valid;
            match e.v() {
                V::Uint(n) => set_int(e, n & !u64::from(mask)),
                V::Int(n) => set_int(e, ((n as u32) & !mask) as u64),
                _ => {
                    if let Some(b) = raw_mut(e).filter(|b| b.len() >= 4) {
                        let v = u32::from_le_bytes(b[..4].try_into().unwrap()) & !mask;
                        b[..4].copy_from_slice(&v.to_le_bytes());
                    }
                }
            }
        }
    });
    Outcome::KEEP
}

pub fn ensure_terminal_player_path_keyword(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"TERM" {
        return Outcome::KEEP;
    }
    let fo76 = plugin_name(world, c.rec.key) == FO76_MASTER;
    let (local, editor_id) = (c.rec.key.local, eid(c));
    let player_path = key(world, FO4_MASTER, FO4_PLAYER_PATH_TO_FURNITURE_KEYWORD);
    edit(c, |f| {
        if fo76 && local == MTR06_PHYSICAL_EXAM_TERMINAL_FORM_ID && editor_id.as_deref() == Some(MTR06_PHYSICAL_EXAM_TERMINAL_EDITOR_ID) {
            edit_single_vmad(f, suppress_mtr06_generic_story_event);
        }
        if let Some((_, _, quest, self_ref)) = EN05_TERMINAL_STORY_QUEST_BINDINGS.iter().find(|(id, e, _, _)| local == *id && editor_id.as_deref() == Some(*e)) {
            edit_single_vmad(f, |p| ensure_en05_story_quest_binding(p, *quest, *self_ref));
        }
        if !f.iter().any(|e| e.is(b"MNAM") && u32_value(e).is_some_and(|v| v & FURNITURE_INTERACTION_POINT_BITS != 0))
            || f.iter().any(|e| e.is(b"KWDA") && fo4_keyword(world, e, FO4_PLAYER_PATH_TO_FURNITURE_KEYWORD))
        {
            return;
        }
        let placeholder = (FO4_PLAYER_PATH_TO_FURNITURE_KEYWORD).to_le_bytes();
        match f.iter_mut().find(|e| e.is(b"KWDA")) {
            Some(e) => match e.kind {
                Kind::FormIds => {
                    e.sites.push((e.data.len() as u32, SiteKind::FormRef(player_path)));
                    e.data.extend_from_slice(&placeholder);
                }
                Kind::Bytes | Kind::Relaid => e.data.extend_from_slice(&placeholder),
                Kind::FormId => {
                    e.kind = Kind::FormIds;
                    e.sites.push((4, SiteKind::FormRef(player_path)));
                    e.data.extend_from_slice(&placeholder);
                }
                _ => return,
            },
            None => f.push(Entry { sig: *b"KWDA", data: placeholder.to_vec(), kind: Kind::FormIds, sites: vec![(0, SiteKind::FormRef(player_path))] }),
        }
        sync_keyword_count(f);
    });
    Outcome::KEEP
}

fn sync_keyword_count(f: &mut Vec<Entry>) {
    let count: u32 = f
        .iter()
        .filter(|e| e.is(b"KWDA"))
        .map(|e| match e.kind {
            Kind::FormIds | Kind::Bytes | Kind::Relaid => (e.data.len() / 4) as u32,
            Kind::FormId => 1,
            _ => 0,
        })
        .sum();
    if let Some(e) = f.iter_mut().find(|e| e.is(b"KSIZ")) {
        e.set_u32_count(count);
        return;
    }
    let at = f.iter().position(|e| e.is(b"KWDA")).unwrap_or(f.len());
    f.insert(at, Entry::uint(b"KSIZ", count));
}

/// Runs `edit` on the record's only VMAD as a compact payload (masters `Fallout4.esm`), keeping the rewrite
/// only when the payload round-trips and `edit` changed it.
fn edit_single_vmad(f: &mut [Entry], edit: impl FnOnce(&mut Value) -> Option<()>) {
    let masters = [FO4_MASTER.to_string()];
    let mut vmads = f.iter_mut().filter(|e| e.is(b"VMAD"));
    let (Some(e), None) = (vmads.next(), vmads.next()) else { return };
    let Some(bytes) = raw_mut(e) else { return };
    let Some(mut payload) = esp_authoring_core::plugin_runtime::authoring::authoring_serialize::compact_vmad_payload_json(bytes, &masters, FO76_MASTER, Some("TERM")) else { return };
    if build_vmad_bytes_from_payload(&payload, &masters, FO76_MASTER).as_deref() != Some(bytes.as_slice()) {
        return;
    }
    if edit(&mut payload).is_none() {
        return;
    }
    if let Some(encoded) = build_vmad_bytes_from_payload(&payload, &masters, FO76_MASTER) {
        *bytes = encoded;
    }
}

fn script_named<'a>(payload: &'a mut Value, name: &str) -> Option<&'a mut Value> {
    let scripts = payload.get_mut("Scripts")?.as_array_mut()?;
    let mut matching = scripts.iter_mut().filter(|s| s.get("ScriptName").and_then(Value::as_str) == Some(name));
    let (Some(script), None) = (matching.next(), matching.next()) else { return None };
    Some(script)
}

fn menu_data_rows(script: &mut Value) -> Option<&mut Vec<Value>> {
    let properties = script.get_mut("Properties")?.as_array_mut()?;
    let mut menu = properties
        .iter_mut()
        .filter(|p| p.get("propertyName").and_then(Value::as_str) == Some("MenuData") && p.get("Type").and_then(Value::as_str) == Some("Array of Struct"));
    let (Some(menu), None) = (menu.next(), menu.next()) else { return None };
    menu.get_mut("Value")?.as_array_mut()
}

fn struct_entry_i32(row: &Value, name: &str) -> Option<i64> {
    row.as_array()?.iter().find_map(|m| (m.get("memberName").and_then(Value::as_str) == Some(name)).then(|| m.get("Value").and_then(Value::as_i64)).flatten())
}

fn raw_form_id_for_object_id(value: &Value, object_id: u32) -> Option<u32> {
    match value {
        Value::Array(values) => values.iter().find_map(|v| raw_form_id_for_object_id(v, object_id)),
        Value::Object(fields) => {
            let reference = fields.get("reference").and_then(Value::as_object);
            if reference.and_then(|r| r.get("object_id")).and_then(Value::as_str).and_then(|v| u32::from_str_radix(v, 16).ok()) == Some(object_id) {
                if let Some(raw) = fields.get("raw").and_then(Value::as_str).and_then(|v| u32::from_str_radix(v, 16).ok()) {
                    return Some(raw);
                }
                if reference.and_then(|r| r.get("plugin")).and_then(Value::as_str) == Some(FO76_MASTER) {
                    return Some((1 << 24) | object_id);
                }
            }
            fields.values().find_map(|v| raw_form_id_for_object_id(v, object_id))
        }
        _ => None,
    }
}

fn suppress_mtr06_generic_story_event(payload: &mut Value) -> Option<()> {
    let scripts = payload.get("Scripts")?.as_array()?;
    if scripts.iter().filter(|s| s.get("ScriptName").and_then(Value::as_str) == Some(MTR06_PHYSICAL_EXAM_TERMINAL_SCRIPT)).count() != 1 {
        return None;
    }
    let rows = menu_data_rows(script_named(payload, DEFAULT_SEND_STORY_EVENT_ON_MENU_ITEM_RUN_SCRIPT)?)?;
    let matching: Vec<usize> = (0..rows.len())
        .filter(|&i| {
            struct_entry_i32(&rows[i], "iMenuItemTarget") == Some(MTR06_PHYSICAL_EXAM_MENU_ITEM_TARGET)
                && rows[i].as_array().is_some_and(|members| {
                    members.iter().any(|m| m.get("memberName").and_then(Value::as_str) == Some("StoryEventToSend") && raw_form_id_for_object_id(m, MTR06_PHYSICAL_EXAM_STORY_EVENT_FORM_ID).is_some())
                })
        })
        .collect();
    let [index] = matching[..] else { return None };
    rows.remove(index);
    Some(())
}

fn ensure_en05_story_quest_binding(payload: &mut Value, quest: u32, self_ref: u32) -> Option<()> {
    let rows = menu_data_rows(script_named(payload, DEFAULT_SEND_STORY_EVENT_ON_MENU_ITEM_RUN_SCRIPT)?)?;
    let mut matching = rows.iter_mut().filter(|r| struct_entry_i32(r, "iMenuItemTarget") == Some(EN05_TERMINAL_MENU_ITEM_TARGET));
    let (Some(row), None) = (matching.next(), matching.next()) else { return None };
    let row = row.as_array_mut()?;
    let members = [EXPECTED_QUEST_TO_START_MEMBER, UNIQUE_QUEST_TO_ADD_PLAYER_MEMBER];
    let named = |row: &[Value], name: &str| row.iter().find(|m| m.get("memberName").and_then(Value::as_str) == Some(name)).cloned();
    for name in members {
        if let Some(m) = named(row, name)
            && raw_form_id_for_object_id(&m, quest).is_none()
        {
            return None;
        }
    }
    if members.iter().all(|name| named(row, name).is_some()) {
        return None;
    }
    let self_raw = row.iter().find_map(|m| raw_form_id_for_object_id(m, self_ref))?;
    let raw_quest = (self_raw & 0xFF00_0000) | quest;
    for name in members {
        if named(row, name).is_none() {
            row.push(serde_json::json!({
                "memberName": name, "Type": "Object", "Flags": VMAD_PROPERTY_FLAG_EDITED,
                "Value": { "Alias": -1, "FormID": { "raw": format!("{raw_quest:08X}") } },
            }));
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sigs(f: &[Entry]) -> Vec<&[u8]> {
        f.iter().map(|e| &e.sig[..]).collect()
    }

    fn bench(bench_type: u8) -> Vec<Entry> {
        vec![
            Entry::bytes(b"MODL", b"a.nif\0"),
            Entry::bytes(b"DEST", &[1, 0, 0, 0, 1, 0, 0, 0]),
            Entry::bytes(b"DSTD", &[0; 28]),
            Entry::none(b"DSTF"),
            Entry::bytes(b"KSIZ", &[0; 4]),
            Entry::bytes(b"WBDT", &[bench_type, 0]),
        ]
    }

    #[test]
    fn a_power_armor_station_script_without_properties_gets_fo4s() {
        let vmad = |script: &str, properties: Vec<Value>| vec![Entry::bytes(b"VMAD", &single_script_vmad(script, properties))];
        let mut station = vmad(POWER_ARMOR_WORKBENCH_SCRIPT, vec![]);
        fill_power_armor_workbench_script(&mut station);
        let filled = raw(&station[0]).unwrap().to_vec();
        for (name, _) in POWER_ARMOR_WORKBENCH_PROPERTIES {
            assert!(vmad_contains_name(&filled, name), "{name}");
        }

        let own = fo4_vmad_object_property("powerArmorFurnitureKW", 0x800);
        for mut other in [vmad(POWER_ARMOR_WORKBENCH_SCRIPT, vec![own]), vmad("OtherScript", vec![])] {
            let before = raw(&other[0]).unwrap().to_vec();
            fill_power_armor_workbench_script(&mut other);
            assert_eq!(raw(&other[0]).unwrap(), before);
        }
    }

    #[test]
    fn destructible_health_changes_alone() {
        let mut f = bench(2);
        set_destructible_health(&mut f, 1000);
        assert_eq!(raw(&f[1]).unwrap(), &[0xE8, 0x03, 0, 0, 1, 0, 0, 0]);
        assert_eq!(sigs(&f), sigs(&bench(2)));
    }

    #[test]
    fn workbench_destruction_data_is_stripped() {
        let mut f = bench(2);
        strip_workbench_destruction(&mut f);
        assert_eq!(sigs(&f), [b"MODL", b"KSIZ", b"WBDT"]);
    }
}
