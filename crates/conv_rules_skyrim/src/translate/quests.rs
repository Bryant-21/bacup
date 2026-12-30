//! Skyrim quest-runtime records (QUST, Story Manager nodes, DIAL/INFO, SCEN, PACK) lowered to FO4 shapes
//! in the pre hook: conditions without an FO4 function go, fragment VMADs take FO4's embedded fragment
//! script, the quest type and topic subtype take FO4's numbering, and response data becomes `TRDA`.

use conv_codecs::vmad::{Fragments, Tail, Vmad};
use conv_codecs::{Codec, Game};
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::skyrim_conditions::skyrim_only_value;
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::world::World;

use super::fo4;
use super::named::{fit, Nv};

pub fn is_quest_runtime(sig: &[u8; 4]) -> bool {
    matches!(sig, b"QUST" | b"SMBN" | b"SMEN" | b"SMQN" | b"DLBR" | b"DLVW" | b"DIAL" | b"INFO" | b"SCEN" | b"PACK")
}

pub const SCRIPT_PREFIX: &str = "B21_SkyrimSE_";

/// Non-engine Skyrim SE scripts whose names a base-game FO4 script already has; the port ships them as
/// [`SCRIPT_PREFIX`]`<name>` so neither game's script replaces the other's.
/// shortcut: the vanilla Skyrim SE / FO4 + DLC intersection, regenerate if either corpus changes.
pub const COLLIDING_SCRIPTS: &[&str] = &[
    "AchievementsScript", "ArenaScript", "default2StateActivator", "defaultActivateSelf", "defaultAliasOnUnload",
    "defaultAliasRespawnScript", "defaultBlockFollowerActivation", "defaultCounter", "defaultCounterIncrementOnActivate",
    "defaultCounterIncrementOnDeath", "defaultDisableHavokOnLoad", "defaultDisableOnResetIfLocWasCleared",
    "defaultDisableOnResetOtherCondition", "defaultQuestRespawnScript", "HazardBase", "MQ101PlayerScript", "MQ101QuestScript",
    "MQ105PlayerScript", "MQ201QuestScript", "MQ202QuestScript", "MQ204QuestScript", "MQ206Script", "MQ301Script",
    "MQ302Script", "MS05Script", "MS10QuestScript", "NewScript", "RentRoomScript", "TestJeffLScript", "TIF__0001CE26",
    "TIF__00021258", "TrapBase", "TrapBear", "TrapFlamethrower", "TrapHitBase", "Trigger",
];

pub fn target_script_name(name: &str) -> Option<String> {
    COLLIDING_SCRIPTS.iter().any(|s| s.eq_ignore_ascii_case(name)).then(|| format!("{SCRIPT_PREFIX}{name}"))
}

/// Skyrim quest types: Main (1) and Miscellaneous (6) keep FO4's numbers, every faction / side / DLC type
/// becomes Side Quests (7).
fn fo4_quest_type(skyrim: u32) -> u8 {
    match skyrim {
        0 => 0,
        1 => 1,
        6 => 6,
        _ => 7,
    }
}

/// Skyrim → FO4 `DIAL` `DATA` subtypes by name (schema `DIAL.DATA.subtype`); a subtype FO4 lacks
/// (persuasion, gifts, flying mounts, ...) becomes Custom (0).
const DIAL_SUBTYPES: &[(u16, u16)] = &[
    (0, 0), (1, 1), (2, 2), (3, 0), (12, 5), (13, 13), (15, 18), (16, 19), (17, 20), (18, 21), (19, 22), (26, 7),
    (27, 26), (28, 27), (29, 28), (30, 29), (31, 30), (32, 31), (33, 32), (35, 33), (36, 34), (37, 36), (38, 46),
    (39, 47), (40, 48), (41, 49), (42, 50), (43, 51), (44, 52), (45, 53), (46, 54), (47, 55), (48, 56), (49, 57),
    (51, 59), (52, 60), (53, 61), (54, 62), (55, 63), (56, 64), (57, 65), (58, 69), (59, 66), (60, 68), (61, 70),
    (62, 71), (63, 72), (64, 73), (65, 74), (66, 75), (67, 76), (68, 77), (69, 78), (70, 79), (71, 80), (72, 81),
    (73, 82), (74, 83), (75, 84), (76, 85), (77, 86), (78, 87), (79, 88), (80, 89), (81, 90), (82, 91), (83, 92),
    (84, 93), (85, 94), (86, 95), (87, 96), (88, 97), (89, 98), (90, 99), (91, 101), (92, 102), (93, 103), (94, 104),
    (95, 105), (96, 106), (97, 107), (98, 108), (99, 109), (100, 110), (101, 111), (102, 112),
];

fn fo4_dial_subtype(skyrim: u16) -> u16 {
    DIAL_SUBTYPES.iter().find(|(s, _)| *s == skyrim).map_or(0, |(_, t)| *t)
}

/// Skyrim `TRDT` emotion type (Neutral, Anger, Disgust, Fear, Sad, Happy, Surprise, Puzzled) → the
/// Fallout4.esm face-archetype keyword; FO4 has no fear archetype, so fear reads neutral.
const EMOTIONS: [u32; 8] = [0x0D755D, 0x0FA84A, 0x0C8674, 0x0D755D, 0x0FA848, 0x0FA847, 0x0C8672, 0x0C8673];

/// Skyrim `ENAM` response flags FO4 keeps at the same bit (Random, Say Once, Requires Player Activation,
/// Random End, Force Subtitle, Can Move While Greeting, No LIP, Requires Post-Processing, Audio Output
/// Override). Goodbye, Info Refusal, Invisible Continue and the walk-away bits are other FO4 flags (Start
/// Scene on End, End Running Scene, ForceGreet Hello, ...); the dialogue menu reads them from the source.
const FO4_SHARED_INFO_FLAGS: u16 = 0x3E2E;

pub fn lower(world: &World, c: &mut Cand) -> Option<Vec<String>> {
    if !is_quest_runtime(&c.rec.sig) {
        if !c.rec.subs.iter().any(|s| s.sig == *b"CTDA") {
            return None;
        }
        let (sig, mut warnings) = (c.rec.sig, Vec::new());
        edit(c, |es| resolve_conditions(es, &mut warnings, &sig));
        return Some(warnings);
    }
    let sig = c.rec.sig;
    let mut warnings = Vec::new();
    edit(c, |es| {
        lower_vm_script_variables(world, es);
        resolve_conditions(es, &mut warnings, &sig);
        if sig == *b"SCEN" {
            move_dialogue_headtracking_after_emotion(es);
            keep_dialogue_headtracking(es);
        }
        for e in es.iter_mut() {
            match (&sig, &e.sig) {
                (b"QUST", b"DNAM") if e.kind.is_bytes() && e.data.len() == 12 => {
                    let ty = u32::from_le_bytes(e.data[8..12].try_into().unwrap());
                    e.data[8..12].copy_from_slice(&[fo4_quest_type(ty), 0, 0, 0]);
                }
                (b"DIAL", b"DATA") if e.kind.is_bytes() && e.data.len() == 4 => {
                    let subtype = fo4_dial_subtype(u16::from_le_bytes([e.data[2], e.data[3]]));
                    e.data[2..4].copy_from_slice(&subtype.to_le_bytes());
                }
                (b"INFO", b"TRDT") if e.kind.is_bytes() && e.data.len() == 24 => *e = response_data(world, &e.data),
                (b"INFO", b"ENAM") if e.data.len() == 4 => {
                    let flags = u16::from_le_bytes([e.data[0], e.data[1]]) & FO4_SHARED_INFO_FLAGS;
                    e.data[0..2].copy_from_slice(&flags.to_le_bytes());
                }
                (b"INFO", b"DATA") if e.data.len() == 8 => *e = legacy_response_flags(&e.data),
                _ => {}
            }
        }
    });
    Some(warnings)
}

/// A VMAD that does not parse keeps its bytes (with a warning).
pub fn convert_vmads(c: &mut Cand) -> Vec<String> {
    let sig = c.rec.sig;
    let mut warnings = Vec::new();
    for (sub, kind) in c.rec.subs.iter_mut().zip(&c.kinds) {
        if sub.sig != *b"VMAD" || !kind.is_bytes() {
            continue;
        }
        match fragment_vmad_to_fo4(&sig, &sub.data) {
            Some(data) => sub.data = data,
            None => warnings.push("skyrim_vmad_unparsed".to_string()),
        }
    }
    warnings
}

const SKYRIM_GET_VM_SCRIPT_VARIABLE: u16 = 630;
const FO4_GET_VM_SCRIPT_VARIABLE: u16 = 660;

/// Skyrim `GetVMScriptVariable(ref, "::name_var")` as FO4 `GetVMScriptVariable` run on `ref`: FO4 names the
/// script in `CIS1`, so the script is the one on the reference (or its base object) whose VMAD has the
/// `name` property. A condition whose reference is an alias, or whose variable no attached script owns,
/// stays raw (and drops with its receipt).
fn lower_vm_script_variables(world: &World, es: &mut Vec<Entry>) {
    let mut i = 0;
    while i < es.len() {
        if let Some((ctda, script)) = vm_script_variable(world, es, i) {
            es[i] = ctda;
            if let Some(old) = es[i + 1..].iter().take_while(|e| matches!(&e.sig, b"CIS1" | b"CIS2")).position(|e| e.sig == *b"CIS1") {
                es.remove(i + 1 + old);
            }
            es.insert(i + 1, Entry::str(b"CIS1", &script));
        }
        i += 1;
    }
}

fn vm_script_variable(world: &World, es: &[Entry], at: usize) -> Option<(Entry, String)> {
    let e = &es[at];
    if e.sig != *b"CTDA" || matches!(e.kind, Kind::Hand(_)) || e.data.len() != 32 {
        return None;
    }
    let d = &e.data;
    let (flags, function) = (d[0], u16::from_le_bytes([d[8], d[9]]));
    // 0x02 / 0x08: the reference is an alias or package-data index, which FO4's run-on slot cannot take.
    if function != SKYRIM_GET_VM_SCRIPT_VARIABLE || flags & (0x02 | 0x08) != 0 {
        return None;
    }
    let reference_raw = u32::from_le_bytes(d[12..16].try_into().unwrap());
    let reference = super::strict_key(world, reference_raw)?;
    let variable = es[at + 1..].iter().take_while(|s| matches!(&s.sig, b"CIS1" | b"CIS2")).find(|s| s.sig == *b"CIS2")?;
    let variable = std::str::from_utf8(variable.data.split(|&b| b == 0).next()?).ok()?;
    let property = variable.strip_prefix("::")?.strip_suffix("_var")?;
    let script = owning_script(world, reference_raw, property)?;
    let mut data = d.clone();
    let mut sites = Vec::new();
    if flags & 0x04 != 0 {
        let global = super::strict_key(world, u32::from_le_bytes(d[4..8].try_into().unwrap()))?;
        data[4..8].copy_from_slice(&global.local.to_le_bytes());
        sites.push((4, conv_translate::site::SiteKind::FormRef(global)));
    }
    data[8..10].copy_from_slice(&FO4_GET_VM_SCRIPT_VARIABLE.to_le_bytes());
    data[12..20].fill(0);
    data[20..24].copy_from_slice(&2u32.to_le_bytes());
    data[24..28].copy_from_slice(&reference.local.to_le_bytes());
    sites.push((24, conv_translate::site::SiteKind::FormRef(reference)));
    let script = target_script_name(&script).unwrap_or(script);
    Some((Entry { sig: *b"CTDA", data, kind: Kind::Fitted, sites }, script))
}

/// The script on source record `raw` (a placed reference, with its base object's scripts) that owns
/// `property`: the one whose VMAD sets it, else the only script attached (an unset auto property, often
/// `Hidden`, has no VMAD entry).
fn owning_script(world: &World, raw: u32, property: &str) -> Option<String> {
    let rec = world.source.read(raw)?;
    let base = rec.first(b"NAME").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap())).and_then(|base| world.source.read(base));
    let scripts: Vec<_> = [Some(rec), base]
        .into_iter()
        .flatten()
        .filter_map(|rec| Vmad::parse(rec.first(b"VMAD")?, (Game::SkyrimSe, rec.sig)))
        .flat_map(|vmad| vmad.scripts)
        .collect();
    let script = scripts
        .iter()
        .find(|s| s.properties.iter().any(|p| p.name.eq_ignore_ascii_case(property.as_bytes())))
        .or_else(|| scripts.iter().all(|s| s.name.eq_ignore_ascii_case(&scripts[0].name)).then(|| scripts.first()).flatten())?;
    String::from_utf8(script.name.clone()).ok()
}

const CTDA_OR: u8 = 0x01;
const CTDA_USE_GLOBAL: u8 = 0x04;

#[derive(Clone, Copy, PartialEq)]
enum Resolved {
    Keep,
    Holds,
    Fails,
}

/// A `CTDA` the decoder could not lower (no FO4 function, or an actor value FO4 lacks) stays raw and
/// counts as satisfied; a [`skyrim_only_value`] function reads its FO4-world value through the condition's
/// own comparison, whatever the decoder made of it (IDLE's hand decoder keeps `GetEquippedShout`). A
/// pre-hook lowering ([`lower_vm_script_variables`]) leaves a lowered one `Fitted`.
fn resolve_condition(e: &Entry) -> Resolved {
    let d = &e.data;
    let Some(function) = d.get(8..10).map(|b| u16::from_le_bytes([b[0], b[1]])) else { return Resolved::Holds };
    let lowered = matches!(e.kind, Kind::Hand(_) | Kind::Fitted);
    match skyrim_only_value(function) {
        Some(value) if d[0] & CTDA_USE_GLOBAL == 0 && d.len() == 32 => {
            let compared = f32::from_le_bytes(d[4..8].try_into().unwrap());
            let holds = match d[0] >> 5 {
                0 => value == compared,
                1 => value != compared,
                2 => value > compared,
                3 => value >= compared,
                4 => value < compared,
                _ => value <= compared,
            };
            if holds { Resolved::Holds } else { Resolved::Fails }
        }
        None if lowered => Resolved::Keep,
        _ => Resolved::Holds,
    }
}

/// Conditions FO4 cannot run go, group by group, as `TESCondition::IsTrue` reads them: the OR flag ties a
/// row to the next and groups AND together. A satisfied row satisfies its whole group, so the group goes;
/// a failed row leaves its group, and the row before it may become the group's last, so its OR flag clears.
/// A group left with no row can never pass, and an always-false row keeps the record unmatchable rather
/// than letting it pass on its other groups. Each `CITC` then recounts its block.
fn resolve_conditions(es: &mut Vec<Entry>, warnings: &mut Vec<String>, sig: &[u8; 4]) {
    let mut out = Vec::with_capacity(es.len());
    let mut group: Vec<(Vec<Entry>, Resolved)> = Vec::new();
    let mut changed = false;
    for e in std::mem::take(es) {
        match &e.sig {
            b"CIS1" | b"CIS2" if !group.is_empty() => group.last_mut().unwrap().0.push(e),
            b"CTDA" => {
                let continues = group.last().is_some_and(|(row, _)| row[0].data[0] & CTDA_OR != 0);
                if !continues {
                    changed |= close_condition_group(&mut group, &mut out, warnings);
                }
                let resolved = match resolve_condition(&e) {
                    // A scene waiting on a condition that can never come true stalls its quest (MQ105's
                    // shout lesson), so a scene condition FO4 cannot run never fails.
                    Resolved::Fails if sig == b"SCEN" => Resolved::Holds,
                    resolved => resolved,
                };
                group.push((vec![e], resolved));
            }
            _ => {
                changed |= close_condition_group(&mut group, &mut out, warnings);
                out.push(e);
            }
        }
    }
    changed |= close_condition_group(&mut group, &mut out, warnings);
    if changed {
        for i in 0..out.len() {
            if out[i].sig == *b"CITC" && out[i].data.len() >= 4 {
                let count = out[i + 1..].iter().take_while(|e| matches!(&e.sig, b"CTDA" | b"CIS1" | b"CIS2")).filter(|e| e.sig == *b"CTDA").count() as u32;
                out[i].data[..4].copy_from_slice(&count.to_le_bytes());
            }
        }
    }
    *es = out;
}

fn close_condition_group(group: &mut Vec<(Vec<Entry>, Resolved)>, out: &mut Vec<Entry>, warnings: &mut Vec<String>) -> bool {
    let rows = std::mem::take(group);
    if rows.iter().all(|(_, r)| *r == Resolved::Keep) {
        out.extend(rows.into_iter().flat_map(|(row, _)| row));
        return false;
    }
    for (row, r) in &rows {
        if *r != Resolved::Keep {
            let function = row[0].data.get(8..10).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
            warnings.push(format!("skyrim_condition_unlowered:function={function}"));
        }
    }
    if rows.iter().any(|(_, r)| *r == Resolved::Holds) {
        return true;
    }
    let mut kept: Vec<Vec<Entry>> = rows.into_iter().filter(|(_, r)| *r == Resolved::Keep).map(|(row, _)| row).collect();
    match kept.last_mut() {
        Some(last) => last[0].data[0] &= !CTDA_OR,
        None => kept.push(vec![always_false_condition()]),
    }
    out.extend(kept.into_iter().flatten());
    true
}

/// `GetRandomPercent < 0`: the engine's function is `BSRandom::UnsignedInt(100)` and takes no subject.
fn always_false_condition() -> Entry {
    let mut data = vec![0u8; 32];
    data[0] = 4 << 5;
    data[8..10].copy_from_slice(&77u16.to_le_bytes());
    data[28..32].copy_from_slice(&(-1i32).to_le_bytes());
    Entry { sig: *b"CTDA", data, kind: Kind::Fitted, sites: Vec::new() }
}

/// Skyrim writes a dialogue action's `HTID` right after its topic (`DATA HTID DMAX DMIN DEMO DEVA`); FO4
/// puts it after the emotion (`DATA DMAX DMIN DEMO DEVA HTID`), and xEdit rejects the rest of the scene
/// otherwise. Normalization keeps action bodies in source order, so the move happens here.
fn move_dialogue_headtracking_after_emotion(es: &mut Vec<Entry>) {
    let mut i = 0;
    while i < es.len() {
        if es[i].sig == *b"HTID" {
            let end = es[i + 1..].iter().position(|e| e.sig == *b"ANAM").map_or(es.len(), |p| i + 1 + p);
            if let Some(last) = es[i + 1..end].iter().rposition(|e| matches!(&e.sig, b"DMAX" | b"DMIN" | b"DEMO" | b"DEVA")) {
                let htid = es.remove(i);
                es.insert(i + last + 1, htid);
                continue;
            }
        }
        i += 1;
    }
}

/// A Skyrim actor watches, and with Face Target turns to, a dialogue action's target until it gets another one or the
/// scene ends. FO4 forgets the target with the action unless the action says to keep it, and an action without a
/// line ends at once: Ulfric never turned to Tullius in Helgen.
fn keep_dialogue_headtracking(es: &mut Vec<Entry>) {
    const KEEP_TARGET_ON_ACTION_END: u32 = 0x1000;
    const DIALOGUE_ACTION: [u8; 2] = [0, 0];
    let mut i = 0;
    while i < es.len() {
        let is_dialogue = es[i].sig == *b"ANAM" && es[i].data == DIALOGUE_ACTION;
        i += 1;
        if !is_dialogue {
            continue;
        }
        let end = es[i..].iter().position(|e| e.sig == *b"ANAM").map_or(es.len(), |p| i + p);
        if let Some(flags) = es[i..end].iter_mut().find(|e| e.sig == *b"FNAM" && e.data.len() == 4) {
            let value = u32::from_le_bytes(flags.data[..].try_into().unwrap()) | KEEP_TARGET_ON_ACTION_END;
            flags.data = value.to_le_bytes().to_vec();
        } else if let Some(index) = es[i..end].iter().position(|e| e.sig == *b"INAM") {
            es.insert(i + index + 1, Entry::bytes(b"FNAM", &KEEP_TARGET_ON_ACTION_END.to_le_bytes()));
        }
    }
}

/// The `ENAM` of a Skyrim INFO an older Creation Kit saved with `DATA` (dialogue tab, flags, reset days) instead
/// (920 Skyrim.esm responses); FO4 reads only `ENAM` (flags, reset hours with 65535 = a day).
pub(crate) fn legacy_response_flags(d: &[u8]) -> Entry {
    let flags = u16::from_le_bytes([d[2], d[3]]) & FO4_SHARED_INFO_FLAGS;
    let reset = (f32::from_le_bytes(d[4..8].try_into().unwrap()) * 65535.0).round().clamp(0.0, 65535.0) as u16;
    Entry::bytes(b"ENAM", &[flags.to_le_bytes(), reset.to_le_bytes()].concat())
}

fn response_data(world: &World, d: &[u8]) -> Entry {
    let emotion = u32::from_le_bytes(d[0..4].try_into().unwrap());
    let sound = u32::from_le_bytes(d[16..20].try_into().unwrap());
    let sound = if sound == 0 { None } else { world.source_key(sound) };
    let fields = [
        ("emotion", Nv::K(fo4(world, EMOTIONS.get(emotion as usize).copied().unwrap_or(EMOTIONS[0])))),
        ("response_number", Nv::U(u64::from(d[12]))),
        ("sound_file", sound.map_or(Nv::Null, Nv::K)),
        ("unknown_u8_3", Nv::U(0)),
        ("interrupt_percentage", Nv::U(0)),
        ("camera_target_alias", Nv::I(-1)),
        ("camera_location_alias", Nv::I(-1)),
    ];
    fit(world, b"INFO", b"INFO", b"TRDA", &fields)
}

/// A Skyrim VMAD in FO4's layout: version 6, object format 2, the fragment block's script entry carrying
/// the fragment script's flags and properties (Skyrim lists that script with the record's scripts and
/// names only its file in the block), every script renamed to its FO4 name. `None` when the bytes do
/// not parse.
pub fn fragment_vmad_to_fo4(host: &[u8; 4], data: &[u8]) -> Option<Vec<u8>> {
    let mut vmad = Vmad::parse(data, (Game::SkyrimSe, *host))?;
    if matches!(vmad.tail, Tail::Opaque(_)) {
        return None;
    }
    if let Tail::Fragments(fragments) = &mut vmad.tail {
        let (version, block) = match fragments {
            Fragments::InfoPack(block) | Fragments::Scen { base: block, .. } => (&mut block.version, &mut block.script),
            Fragments::Quest(block) => (&mut block.version, &mut block.script),
            Fragments::PerkTerm(block) => (&mut block.version, &mut block.script),
        };
        // FO4 reads the block's inline script entry only from version 3 on; below that it reads the name
        // alone and desyncs on the flags and properties written below, which crashed the VM at load.
        *version = 3;
        if !block.name.is_empty()
            && let Some(at) = vmad.scripts.iter().position(|s| s.name.eq_ignore_ascii_case(&block.name))
        {
            let attached = vmad.scripts.remove(at);
            block.flags = attached.flags;
            block.properties = attached.properties;
        }
        if let Fragments::Quest(block) = fragments {
            for alias in &mut block.aliases {
                alias.version = 6;
                alias.object_format = 2;
            }
        }
    }
    vmad.game = Game::Fo4;
    vmad.version = 6;
    vmad.object_format = 2;
    rename_scripts(&mut vmad);
    Some(vmad.encode())
}

fn rename_scripts(vmad: &mut Vmad) {
    // A script the creature ports replace keeps its name for `rewrite_attack_script_bindings`.
    let rename = |name: &mut Vec<u8>| {
        let source = std::str::from_utf8(name).ok().filter(|n| super::vmad::target_script_name(n).is_none());
        if let Some(target) = source.and_then(target_script_name) {
            *name = target.into_bytes();
        }
    };
    for script in vmad.scripts_mut() {
        rename(&mut script.name);
    }
    if let Tail::Fragments(fragments) = &mut vmad.tail {
        match fragments {
            Fragments::InfoPack(block) => block.fragments.iter_mut().for_each(|f| rename(&mut f.script_name)),
            Fragments::Scen { base, phases } => {
                base.fragments.iter_mut().for_each(|f| rename(&mut f.script_name));
                phases.iter_mut().for_each(|f| rename(&mut f.script_name));
            }
            Fragments::Quest(block) => block.fragments.iter_mut().for_each(|f| rename(&mut f.script_name)),
            Fragments::PerkTerm(block) => block.fragments.iter_mut().for_each(|f| rename(&mut f.script_name)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MQ201 Delphine's outro line 03BCA4 keeps Say Once (Invisible Continue is another FO4 bit) and its
    /// half-hour reset from `DATA`.
    #[test]
    fn legacy_info_data_becomes_enam() {
        let data = [0x00, 0x00, 0x44, 0x00, 0xAB, 0xAA, 0xAA, 0x3C];
        let enam = legacy_response_flags(&data);
        assert_eq!(enam.sig, *b"ENAM");
        assert_eq!(enam.data, [0x04, 0x00, 0x55, 0x05]);
    }

    fn s(out: &mut Vec<u8>, text: &str) {
        out.extend((text.len() as u16).to_le_bytes());
        out.extend(text.as_bytes());
    }

    fn skyrim_quest_vmad() -> Vec<u8> {
        let mut d = Vec::new();
        d.extend(5u16.to_le_bytes());
        d.extend(2u16.to_le_bytes());
        d.extend(1u16.to_le_bytes());
        s(&mut d, "QF_X");
        d.push(1);
        d.extend(1u16.to_le_bytes());
        s(&mut d, "Alias_Player");
        d.push(1);
        d.push(1);
        d.extend(0u16.to_le_bytes());
        d.extend(0i16.to_le_bytes());
        d.extend(0x0003_372Bu32.to_le_bytes());
        d.push(2);
        d.extend(1u16.to_le_bytes());
        s(&mut d, "QF_X");
        d.extend(10u16.to_le_bytes());
        d.extend(0i16.to_le_bytes());
        d.extend(0i32.to_le_bytes());
        d.push(1);
        s(&mut d, "QF_X");
        s(&mut d, "Fragment_0");
        d.extend(1u16.to_le_bytes());
        d.extend(0u16.to_le_bytes());
        d.extend(3i16.to_le_bytes());
        d.extend(0x0003_372Bu32.to_le_bytes());
        d.extend(5i16.to_le_bytes());
        d.extend(2i16.to_le_bytes());
        d.extend(1u16.to_le_bytes());
        s(&mut d, "MQ101QuestScript");
        d.push(1);
        d.extend(0u16.to_le_bytes());
        d
    }

    #[test]
    fn quest_fragment_script_moves_into_the_fo4_block_and_colliding_names_are_prefixed() {
        let fo4 = fragment_vmad_to_fo4(b"QUST", &skyrim_quest_vmad()).unwrap();
        let vmad = Vmad::parse(&fo4, (Game::Fo4, *b"QUST")).unwrap();
        assert_eq!((vmad.version, vmad.object_format, vmad.scripts.len()), (6, 2, 0));
        let Tail::Fragments(Fragments::Quest(block)) = &vmad.tail else { panic!("{:?}", vmad.tail) };
        assert_eq!(block.version, 3);
        assert_eq!((block.script.name.as_slice(), block.script.flags, block.script.properties.len()), (&b"QF_X"[..], 1, 1));
        assert_eq!((block.fragments[0].stage, block.fragments[0].fragment_name.as_slice()), (10, &b"Fragment_0"[..]));
        assert_eq!((block.aliases[0].object.alias, block.aliases[0].version), (3, 6));
        assert_eq!(block.aliases[0].scripts[0].name, b"B21_SkyrimSE_MQ101QuestScript".to_vec());
    }

    #[test]
    fn trap_scripts_bind_the_names_their_ported_scripts_cast_to_on_bases_and_placed_references() {
        for host in [b"ACTI", b"REFR"] {
            let mut d = Vec::new();
            d.extend(5u16.to_le_bytes());
            d.extend(2u16.to_le_bytes());
            d.extend(3u16.to_le_bytes());
            for script in ["TrapHitBase", "TrapBear", "PressurePlate"] {
                s(&mut d, script);
                d.push(0);
                d.extend(0u16.to_le_bytes());
            }
            let vmad = Vmad::parse(&fragment_vmad_to_fo4(host, &d).unwrap(), (Game::Fo4, *host)).unwrap();
            let names: Vec<_> = vmad.scripts.iter().map(|script| String::from_utf8_lossy(&script.name).into_owned()).collect();
            assert_eq!(names, ["B21_SkyrimSE_TrapHitBase", "B21_SkyrimSE_TrapBear", "PressurePlate"]);
            assert!(names.iter().all(|name| crate::translate::vmad::target_script_name(name).is_none()));
        }
    }

    #[test]
    fn info_fragment_block_takes_the_version_fo4_reads_an_inline_script_from() {
        let mut d = Vec::new();
        d.extend(5u16.to_le_bytes());
        d.extend(2u16.to_le_bytes());
        d.extend(0u16.to_le_bytes());
        d.push(2);
        d.push(1);
        s(&mut d, "TIF_X");
        d.push(1);
        s(&mut d, "TIF_X");
        s(&mut d, "Fragment_0");
        let fo4 = fragment_vmad_to_fo4(b"INFO", &d).unwrap();
        let vmad = Vmad::parse(&fo4, (Game::Fo4, *b"INFO")).unwrap();
        let Tail::Fragments(Fragments::InfoPack(block)) = &vmad.tail else { panic!("{:?}", vmad.tail) };
        assert_eq!(block.version, 3);
    }

    #[test]
    fn quest_types_and_topic_subtypes_take_fo4_numbers() {
        assert_eq!([0, 1, 2, 6, 8, 11].map(fo4_quest_type), [0, 1, 7, 6, 7, 7]);
        // StandOnFurniture (Skyrim 86) is FO4 95; Bribe has no FO4 subtype.
        assert_eq!((fo4_dial_subtype(86), fo4_dial_subtype(6), fo4_dial_subtype(1)), (95, 0, 1));
    }

    #[test]
    fn vm_script_variables_lower_to_fo4_with_the_owning_script() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        // A REFR whose base (ACTI 0x900) carries `TrapScript` (a bool property `bArmed`) and `OtherScript`.
        let mut vmad = Vec::new();
        vmad.extend(5u16.to_le_bytes());
        vmad.extend(2u16.to_le_bytes());
        vmad.extend(2u16.to_le_bytes());
        s(&mut vmad, "TrapScript");
        vmad.push(0);
        vmad.extend(1u16.to_le_bytes());
        s(&mut vmad, "bArmed");
        vmad.extend([5, 1, 1]);
        s(&mut vmad, "OtherScript");
        vmad.push(0);
        vmad.extend(0u16.to_le_bytes());
        let rec = |sig: &[u8; 4], form_id, subs| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let acti = rec(b"ACTI", 0x900, vec![Sub { sig: *b"VMAD", data: vmad }]);
        let refr = rec(b"REFR", 0x901, vec![Sub { sig: *b"NAME", data: 0x900u32.to_le_bytes().to_vec() }]);
        let source = Plugin::from_records("Skyrim.esm", &[], &[acti, refr]).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let world = World::new(config, std::sync::Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let ctda = |function: u16, flags: u8| {
            let mut d = vec![flags, 0, 0, 0];
            d.extend(1.0f32.to_le_bytes());
            d.extend(function.to_le_bytes());
            d.extend([0, 0]);
            d.extend(0x901u32.to_le_bytes());
            d.extend(0x7333_C1C0u32.to_le_bytes());
            d.extend([0; 8]);
            d.extend((-1i32).to_le_bytes());
            Entry::bytes(b"CTDA", &d)
        };
        let mut es = vec![ctda(630, 0), Entry::bytes(b"CIS2", b"::bArmed_var\0"), ctda(630, 0x02), Entry::bytes(b"CIS2", b"::bArmed_var\0"), ctda(630, 0), Entry::bytes(b"CIS2", b"::bMissing_var\0")];
        lower_vm_script_variables(&world, &mut es);
        let mut warnings = Vec::new();
        resolve_conditions(&mut es, &mut warnings, b"QUST");
        // Only the first lowers; the alias-flagged one and the unset variable two scripts could own drop with
        // their receipts.
        assert_eq!(es.iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"CTDA", *b"CIS1", *b"CIS2"]);
        assert_eq!(warnings.len(), 2);
        let d = &es[0].data;
        assert_eq!((u16::from_le_bytes([d[8], d[9]]), u32::from_le_bytes(d[12..16].try_into().unwrap()), u32::from_le_bytes(d[20..24].try_into().unwrap())), (660, 0, 2));
        assert!(matches!(es[0].sites[..], [(24, conv_translate::site::SiteKind::FormRef(k))] if k.local == 0x901));
        assert_eq!(es[1].data, b"TrapScript\0");
    }

    #[test]
    fn scene_dialogue_headtracking_moves_after_the_emotion() {
        let sigs: [&[u8; 4]; 12] = [b"ANAM", b"DATA", b"HTID", b"DMAX", b"DMIN", b"DEMO", b"DEVA", b"ANAM", b"ANAM", b"PNAM", b"ANAM", b"INAM"];
        let mut es = sigs.iter().map(|sig| Entry::bytes(sig, &[0; 4])).collect::<Vec<_>>();
        move_dialogue_headtracking_after_emotion(&mut es);
        let order = es.iter().map(|e| String::from_utf8_lossy(&e.sig).into_owned()).collect::<Vec<_>>();
        assert_eq!(order, ["ANAM", "DATA", "DMAX", "DMIN", "DEMO", "DEVA", "HTID", "ANAM", "ANAM", "PNAM", "ANAM", "INAM"]);
    }

    #[test]
    fn scene_dialogue_actions_keep_their_headtrack_target() {
        let e = |sig: &[u8; 4], data: &[u8]| Entry::bytes(sig, data);
        let mut es = vec![
            e(b"FNAM", &[1, 0, 0, 0]),
            e(b"ANAM", &[0, 0]), e(b"INAM", &[1, 0, 0, 0]), e(b"FNAM", &[0, 0x80, 0, 0]), e(b"SNAM", &[0; 4]), e(b"ANAM", &[]),
            e(b"ANAM", &[0, 0]), e(b"INAM", &[2, 0, 0, 0]), e(b"SNAM", &[0; 4]), e(b"ANAM", &[]),
            e(b"ANAM", &[1, 0]), e(b"INAM", &[3, 0, 0, 0]), e(b"FNAM", &[0, 0, 8, 0]), e(b"ANAM", &[]),
            e(b"INAM", &[3, 0, 0, 0]),
        ];
        keep_dialogue_headtracking(&mut es);
        let flags = es.iter().filter(|e| e.sig == *b"FNAM").map(|e| u32::from_le_bytes(e.data[..].try_into().unwrap())).collect::<Vec<_>>();
        assert_eq!(flags, [1, 0x9000, 0x1000, 0x8_0000], "scene flags and package actions stay");
        assert_eq!((es[7].sig, es[8].sig, es[9].sig), (*b"INAM", *b"FNAM", *b"SNAM"));
    }

    #[test]
    fn unlowered_conditions_drop_with_their_strings() {
        let hand = |sig: &[u8; 4]| Entry { sig: *sig, data: vec![0; 32], kind: Kind::Hand(conv_translate::slots::Hand::SkyrimCtda), sites: Vec::new() };
        let mut es = vec![hand(b"CTDA"), Entry::bytes(b"CTDA", &[0; 32]), Entry::bytes(b"CIS2", b"x\0"), hand(b"CTDA"), Entry::bytes(b"CIS1", b"y\0"), Entry::bytes(b"NEXT", &[])];
        let mut warnings = Vec::new();
        resolve_conditions(&mut es, &mut warnings, b"QUST");
        assert_eq!(es.iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"CTDA", *b"CTDA", *b"CIS1", *b"NEXT"]);
        assert_eq!(warnings.len(), 1);
    }

    fn raw_ctda(flags: u8, compared: f32, function: u16) -> Entry {
        let mut d = vec![flags, 0, 0, 0];
        d.extend(compared.to_le_bytes());
        d.extend(function.to_le_bytes());
        d.resize(32, 0);
        Entry::bytes(b"CTDA", &d)
    }

    fn lowered_ctda(flags: u8, function: u16) -> Entry {
        Entry { kind: Kind::Fitted, ..raw_ctda(flags, 1.0, function) }
    }

    fn functions_and_or_flags(es: &[Entry]) -> Vec<(u16, u8)> {
        es.iter().filter(|e| e.sig == *b"CTDA").map(|e| (u16::from_le_bytes([e.data[8], e.data[9]]), e.data[0] & CTDA_OR)).collect()
    }

    fn resolved(mut es: Vec<Entry>) -> Vec<Entry> {
        resolve_conditions(&mut es, &mut Vec::new(), b"IDLE");
        es
    }

    #[test]
    fn condition_resolution_keeps_groups_scenes_and_counts_in_step() {
        // (72 OR 613==1) AND 59: the failed row was the group's last, so 72 stops chaining into 59.
        let es = resolved(vec![lowered_ctda(CTDA_OR, 72), raw_ctda(0, 1.0, 613), lowered_ctda(0, 59)]);
        assert_eq!(functions_and_or_flags(&es), [(72, 0), (59, 0)]);
        // (613==1 OR 72 OR 59) AND 60: the first row goes and the rest stay chained.
        let es = resolved(vec![raw_ctda(CTDA_OR, 1.0, 613), lowered_ctda(CTDA_OR, 72), lowered_ctda(0, 59), lowered_ctda(0, 60)]);
        assert_eq!(functions_and_or_flags(&es), [(72, 1), (59, 0), (60, 0)]);
        {
            // Skyrim tempering: (EPTemperingItemIsEnchanted != 1 OR HasPerk ArcaneBlacksmith) AND 47.
            let es = resolved(vec![raw_ctda(CTDA_OR | (1 << 5), 1.0, 659), lowered_ctda(0, 448), lowered_ctda(0, 47)]);
            assert_eq!(functions_and_or_flags(&es), [(47, 0)]);
        }
        {
            let mut es = vec![raw_ctda(0, 1.0, 579)];
            resolve_conditions(&mut es, &mut Vec::new(), b"SCEN");
            assert!(es.is_empty());
        }
        {
            let citc = |n: u32| Entry::uint(b"CITC", n);
            let es = resolved(vec![citc(2), raw_ctda(CTDA_OR, 1.0, 730), Entry::bytes(b"CIS1", b"a\0"), lowered_ctda(0, 59), Entry::bytes(b"CIS2", b"b\0"), Entry::uint(b"NEXT", 0)]);
            assert_eq!(es.iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"CITC", *b"CTDA", *b"CIS2", *b"NEXT"]);
            assert_eq!(es[0].data[..4], 1u32.to_le_bytes());
        }
    }

    #[test]
    fn an_unsupported_idle_function_decides_by_its_comparison() {
        let furniture = |compared: f32| raw_ctda(0, compared, 613);
        // IsFurnitureAnimType(Lay) == 1 never holds: the idle stays in the tree but cannot match, so it
        // cannot shadow the siblings after it.
        let es = resolved(vec![Entry::bytes(b"ENAM", b"x\0"), furniture(1.0)]);
        assert_eq!(functions_and_or_flags(&es), [(77, 0)]);
        assert_eq!(es[1].data[0] >> 5, 4);
        // IsFurnitureAnimType(Lay) == 0 always holds: the idle stays reachable, with no condition left.
        assert!(functions_and_or_flags(&resolved(vec![furniture(0.0)])).is_empty());
        // GetEquippedShout on IDLE arrives through the hand decoder, not raw.
        let shout = Entry { kind: Kind::Hand(conv_translate::slots::Hand::IdleCtda), ..raw_ctda(0, 1.0, 579) };
        assert_eq!(functions_and_or_flags(&resolved(vec![shout])), [(77, 0)]);
    }
}
