//! kNVSE animation paths as converted FNV scripts name them (SetActorAnimationPath, SetWeaponAnimationPath,
//! PlayAnimationPath, ActivateAnim): each KF retargeted to FO4's human skeleton and listed in the table FusionFramework's
//! animation bridge reads (`F4SE/Plugins/FusionFramework/AnimationBridge/kNVSE/<plugin>.json`). The mod's `AnimGroupOverride` folders get the same.

use conv_anims::weapon_events::WeaponClipAction;
use conv_core::error::ConversionError;
use rayon::prelude::*;
use regex::Regex;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use super::legacy_weapons::{LegacyRigs, load_legacy_rigs, neutralize_accum_root, resolve_source, write_asset};
use super::weapon_retarget::{
    FNV_BONES, LEGACY_HANDS, align_hands, fold_pelvis_into_com, humanoid_bone_map, match_source_hands, pair_forearm_twist,
    retarget_weapon_clip, straighten_fingers,
};

/// A KF a script names and the perspective it is for. `source` is meshes-relative, lower case, backslashes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct KnvseClip {
    pub source: String,
    pub first_person: bool,
}

pub(crate) fn normalize(path: &str) -> String {
    let mut out = path.replace('/', "\\").to_ascii_lowercase();
    for prefix in ["data\\", "meshes\\"] {
        if let Some(rest) = out.strip_prefix(prefix) {
            out = rest.to_string();
        }
    }
    out.trim_start_matches('\\').to_string()
}

static OVERRIDE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bSetActorAnimationPath[\s,]+(-?\d+)[\s,]+-?\d+[\s,]+"([^"]+)""#).unwrap());
static WEAPON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bSetWeaponAnimationPath[\s,]+[^\s,]+[\s,]+(-?\d+)[\s,]+-?\d+[\s,]+"([^"]+)""#).unwrap());
static PLAY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\b(?:PlayAnimationPath|ActivateAnim)[\s,]+"([^"]+)"(?:[\s,]+(-?\d+))?"#).unwrap());

/// The literal paths in script sources (SCTX text) with the perspective their call names; a folder stays a folder.
pub(crate) fn script_paths<'a>(sources: impl IntoIterator<Item = &'a str>) -> BTreeSet<KnvseClip> {
    let mut out = BTreeSet::new();
    for text in sources {
        for re in [&*OVERRIDE, &*WEAPON] {
            for cap in re.captures_iter(text) {
                out.insert(KnvseClip { source: normalize(&cap[2]), first_person: &cap[1] == "1" });
            }
        }
        for cap in PLAY.captures_iter(text) {
            out.insert(KnvseClip { source: normalize(&cap[1]), first_person: cap.get(2).is_some_and(|v| v.as_str() == "1") });
        }
    }
    out
}

static RUNTIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b(?:SetActorAnimationPath[\s,]+[^\s,]+[\s,]+[^\s,]+[\s,]+|SetWeaponAnimationPath[\s,]+[^\s,]+[\s,]+[^\s,]+[\s,]+[^\s,]+[\s,]+|(?:PlayAnimationPath|ActivateAnim|GetAnimationAttributes|SetAnimTextKeys|AddAnimTextKey|RemoveAnimTextKey|LoadAnimation|CreateIdleAnimForm)[\s,]+)([^\s,])"#,
    )
    .unwrap()
});

/// Whether a script hands kNVSE a KF path it builds at run time (a string variable or expression, not a literal).
pub(crate) fn scripts_build_paths<'a>(sources: impl IntoIterator<Item = &'a str>) -> bool {
    sources.into_iter().any(|text| RUNTIME.captures_iter(text).any(|cap| &cap[1] != "\""))
}

/// The KFs a path built at run time could name: the mod's own `meshes\characters` tree (the first root), minus any another
/// root ships at the same path (a base-game replacer) and the AnimGroupOverride ones. A KF under `_1stperson` is first person.
pub(crate) fn runtime_candidates(roots: &[PathBuf]) -> BTreeSet<KnvseClip> {
    let Some((own, others)) = roots.split_first() else { return BTreeSet::new() };
    let mut kfs = Vec::new();
    collect_kfs(std::slice::from_ref(own), "characters", &mut kfs);
    kfs.into_iter()
        .filter(|kf| !others.iter().any(|root| source_vfs::is_file(&root.join("meshes").join(kf.replace('\\', "/")))))
        .map(|source| KnvseClip { first_person: source.contains("\\_1stperson\\"), source })
        .collect()
}

/// Folder paths become the KFs in that folder of the first source root that has it (kNVSE loads a folder's KFs as one batch).
pub(crate) fn expand_folders(paths: BTreeSet<KnvseClip>, roots: &[PathBuf]) -> BTreeSet<KnvseClip> {
    let mut out = BTreeSet::new();
    for clip in paths {
        if clip.source.ends_with(".kf") {
            out.insert(clip);
            continue;
        }
        let folder = roots.iter().map(|root| root.join("meshes").join(clip.source.replace('\\', "/"))).find(|dir| source_vfs::is_dir(&dir));
        let Some(entries) = folder.and_then(|dir| source_vfs::read_dir(dir).ok()) else { continue };
        for entry in entries {
            let name = entry.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
            if name.ends_with(".kf") {
                out.insert(KnvseClip { source: format!("{}\\{name}", clip.source), first_person: clip.first_person });
            }
        }
    }
    out
}

/// kNVSE's scope of an AnimGroupOverride registration: everyone, every form of a plugin, or one form (a form list stands for each of its forms).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OverrideScope {
    Everyone,
    Plugin(String),
    Form { plugin: String, local: u32 },
}

/// One registration kNVSE makes from `meshes\AnimGroupOverride`, in kNVSE's load order: the `<mod>.esp|esm` folders and
/// their `<form id>` folders as the folder lists them, then the JSON files' entries, stably sorted by `priority`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FileOverride {
    pub scope: OverrideScope,
    /// A JSON entry's `mod`: kNVSE skips the entry unless that plugin is loaded.
    pub requires: Option<String>,
    /// The folder, relative to AnimGroupOverride (lower case).
    pub origin: String,
    pub condition: Option<String>,
    /// The KFs of the folder's `_male` (3P) and `_1stperson` (1P) subfolders; later ones go on top.
    pub sources: Vec<KnvseClip>,
}

const ANIM_GROUP_OVERRIDE: &str = "animgroupoverride";

/// A meshes-relative folder's entries over all roots (the first root's spelling), in the order NTFS lists them (by
/// upper case name), as kNVSE reads them: `(name, is_dir)`.
fn children(roots: &[PathBuf], folder: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    for root in roots {
        let Ok(entries) = source_vfs::read_dir(root.join("meshes").join(folder.replace('\\', "/"))) else { continue };
        for entry in entries {
            let name = entry.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if !out.iter().any(|(known, _)| known.eq_ignore_ascii_case(&name)) {
                out.push((name, source_vfs::is_dir(&entry)));
            }
        }
    }
    out.sort_by_key(|(name, _)| name.to_ascii_uppercase());
    out
}

fn collect_kfs(roots: &[PathBuf], folder: &str, out: &mut Vec<String>) {
    for (name, dir) in children(roots, folder) {
        let path = format!("{folder}\\{}", name.to_ascii_lowercase());
        if dir {
            collect_kfs(roots, &path, out);
        } else if path.ends_with(".kf") {
            out.push(path);
        }
    }
}

/// A folder's KFs as kNVSE registers them: those under `_male` (3P) and `_1stperson` (1P), each subfolder's files in it
/// before its condition folders' (mod1, hurt, male, ...), which so go on top.
fn folder_files(roots: &[PathBuf], folder: &str) -> Vec<KnvseClip> {
    let mut out = Vec::new();
    for (name, dir) in children(roots, folder) {
        let lower = name.to_ascii_lowercase();
        let first_person = lower == "_1stperson";
        if !dir || !(first_person || lower == "_male") {
            continue;
        }
        let sub = format!("{folder}\\{lower}");
        let mut kfs = Vec::new();
        collect_kfs(roots, &sub, &mut kfs);
        let (direct, nested): (Vec<_>, Vec<_>) = kfs.into_iter().partition(|kf| !kf[sub.len() + 1..].contains('\\'));
        out.extend(direct.into_iter().chain(nested).map(|source| KnvseClip { source, first_person }));
    }
    out
}

fn hex_form_id(text: &str) -> Option<u32> {
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")).unwrap_or(text);
    (!digits.is_empty() && digits.len() <= 8).then(|| u32::from_str_radix(digits, 16).ok()).flatten().map(|id| id & 0x00FF_FFFF)
}

/// The mod's AnimGroupOverride registrations, and what kNVSE would reject or this converter does not read.
pub(crate) fn anim_group_overrides(roots: &[PathBuf]) -> (Vec<FileOverride>, Vec<String>) {
    let mut out = Vec::new();
    let mut entries: Vec<(i64, FileOverride)> = Vec::new();
    let mut problems = Vec::new();
    let override_of = |scope, requires, origin: &str, condition| FileOverride {
        scope,
        requires,
        origin: origin.to_string(),
        condition,
        sources: folder_files(roots, &format!("{ANIM_GROUP_OVERRIDE}\\{origin}")),
    };
    for (name, dir) in children(roots, ANIM_GROUP_OVERRIDE) {
        let lower = name.to_ascii_lowercase();
        if dir && (lower.ends_with(".esp") || lower.ends_with(".esm")) {
            out.push(override_of(OverrideScope::Plugin(name.clone()), None, &lower, None));
            for (child, child_dir) in children(roots, &format!("{ANIM_GROUP_OVERRIDE}\\{lower}")) {
                if !child_dir || child.starts_with('_') {
                    continue;
                }
                match hex_form_id(&child) {
                    Some(local) => out.push(override_of(
                        OverrideScope::Form { plugin: name.clone(), local },
                        None,
                        &format!("{lower}\\{}", child.to_ascii_lowercase()),
                        None,
                    )),
                    None => problems.push(format!("{lower}\\{child}: not a form id")),
                }
            }
        } else if !dir && lower.ends_with(".json") {
            let text = roots
                .iter()
                .find_map(|root| source_vfs::read(root.join("meshes").join(ANIM_GROUP_OVERRIDE).join(&name)).ok())
                .map(|bytes| String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').trim().to_string())
                .unwrap_or_default();
            if text.is_empty() {
                continue;
            }
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(serde_json::Value::Array(items)) => {
                    for item in items {
                        match json_entries(&item, &override_of) {
                            Ok(found) => entries.extend(found),
                            Err(problem) => problems.push(format!("{name}: {problem}")),
                        }
                    }
                }
                Ok(_) => problems.push(format!("{name}: not a JSON array")),
                Err(error) => problems.push(format!("{name}: {error}")),
            }
        } else if !dir && lower.ends_with(".bsa") {
            problems.push(format!("{name}: an archive in AnimGroupOverride is not read"));
        }
    }
    entries.sort_by_key(|(priority, _)| *priority);
    out.extend(entries.into_iter().map(|(_, entry)| entry));
    (out, problems)
}

/// One JSON entry's registrations (kNVSE: a `mod` with `form`s is per form, anything else is everyone's) with its priority.
fn json_entries(
    item: &serde_json::Value,
    override_of: &impl Fn(OverrideScope, Option<String>, &str, Option<String>) -> FileOverride,
) -> Result<Vec<(i64, FileOverride)>, String> {
    let object = item.as_object().ok_or("expected an object with mod, form and folder fields")?;
    let folder = object.get("folder").and_then(|v| v.as_str()).ok_or("an entry has no folder")?;
    let origin = folder.replace('/', "\\").trim_start_matches('\\').to_ascii_lowercase();
    let priority = object.get("priority").and_then(serde_json::Value::as_i64).unwrap_or(0);
    let condition = object.get("condition").and_then(|v| v.as_str()).map(str::to_string);
    let module = object.get("mod").and_then(|v| v.as_str()).filter(|m| !m.is_empty()).map(str::to_string);
    let forms = match object.get("form") {
        None => Some(Vec::new()),
        Some(serde_json::Value::Array(items)) => items.iter().map(|v| v.as_str().and_then(hex_form_id)).collect::<Option<Vec<_>>>(),
        Some(value) => value.as_str().and_then(hex_form_id).map(|id| vec![id]),
    }
    .ok_or_else(|| format!("{origin}: a form is not a hex form id"))?;
    Ok(match (&module, forms.is_empty()) {
        (Some(plugin), false) => forms
            .into_iter()
            .map(|local| (priority, override_of(OverrideScope::Form { plugin: plugin.clone(), local }, None, &origin, condition.clone())))
            .collect(),
        _ => vec![(priority, override_of(OverrideScope::Everyone, module, &origin, condition))],
    })
}

/// The functions of a kNVSE condition FusionFramework's animation bridge evaluates (its `Clause`, ClipOverridesPure.h).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConditionFn {
    Ammo,
    Random,
    Perk,
    Health,
    ModType,
    Creature,
}

/// One clause of a kNVSE condition: `[Subject.]Function [arg] op value`, before its argument is resolved (a perk EditorID, an FNV weapon mod type).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ConditionClause {
    pub function: ConditionFn,
    pub op: &'static str,
    pub value: f64,
    pub player: bool,
    pub arg: Option<String>,
}

static COMPARISON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*?)\s*(==|!=|<=|>=|<|>)\s*(-?\d+(?:\.\d+)?|-?\.\d+)$").unwrap());

/// An AnimGroupOverride condition (NVSE script text) as clauses that must all hold: `&&` of comparisons, a bare
/// function (`!= 0`) or a negated one (`== 0`). Anything else is not compiled (the set then stays off).
pub(crate) fn parse_condition(text: &str) -> Result<Vec<ConditionClause>, String> {
    if text.contains("||") {
        return Err("`||` is not supported".into());
    }
    text.split("&&")
        .map(|part| {
            let mut part = part.trim();
            let (mut op, mut value) = ("!=", 0.0);
            if let Some(cap) = COMPARISON.captures(part) {
                op = ["==", "!=", "<=", ">=", "<", ">"].into_iter().find(|o| *o == &cap[2]).unwrap();
                value = cap[3].parse().map_err(|_| format!("{part}: not a number"))?;
                part = cap.get(1).unwrap().as_str();
            }
            let mut call = part.trim();
            let mut negated = false;
            loop {
                if let Some(inner) = call.strip_prefix('(').and_then(|rest| rest.strip_suffix(')')) {
                    call = inner.trim();
                } else if let Some(rest) = call.strip_prefix('!') {
                    negated = !negated;
                    call = rest.trim();
                } else {
                    break;
                }
            }
            if negated {
                // `!F` is F == 0, and only as the whole clause
                if op != "!=" || value != 0.0 {
                    return Err(format!("{part}: a negated comparison"));
                }
                op = "==";
            }
            let mut words = call.split_whitespace();
            let head = words.next().ok_or_else(|| format!("{text}: an empty clause"))?;
            let arg = words.next().map(str::to_string);
            if words.next().is_some() {
                return Err(format!("{call}: more than one argument"));
            }
            let (subject, name) = head.rsplit_once('.').map_or((None, head), |(subject, name)| (Some(subject), name));
            let player = match subject {
                None => false,
                Some(s) if s.eq_ignore_ascii_case("player") || s.eq_ignore_ascii_case("playerref") => true,
                Some(s) => return Err(format!("{head}: calling reference {s} is not supported")),
            };
            let function = match name.to_ascii_lowercase().as_str() {
                "getcurrentammorounds" => ConditionFn::Ammo,
                "getrandompercent" => ConditionFn::Random,
                "hasperk" => ConditionFn::Perk,
                "getweaponhealthperc" => ConditionFn::Health,
                "equippedweaponhasmodtype" => ConditionFn::ModType,
                "getiscreature" => ConditionFn::Creature,
                other => return Err(format!("{other}: no bridge evaluator")),
            };
            if matches!(function, ConditionFn::Perk | ConditionFn::ModType) != arg.is_some() {
                return Err(format!("{call}: wrong argument count"));
            }
            Ok(ConditionClause { function, op, value, player, arg })
        })
        .collect()
}

/// The FNV weapon mod slots (0-2) whose `WEAP.DNAM` mod effect is `mod_type` (FNV DNAM: effect per mod slot at 140).
pub(crate) fn mod_type_slots(dnam: &[u8], mod_type: u32) -> Vec<usize> {
    const MOD_EFFECTS_AT: usize = 140;
    (0..3)
        .filter(|slot| {
            dnam.get(MOD_EFFECTS_AT + slot * 4..MOD_EFFECTS_AT + slot * 4 + 4).is_some_and(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()) == mod_type)
        })
        .collect()
}

/// The KFs a user mod ships in the base game's weapon clip folders (`characters\_1stperson`, `characters\_male` and their `locomotion`): loose replacers FNV plays for every weapon whose anim groups name them.
pub(crate) fn loose_character_kfs(mod_roots: &[PathBuf]) -> BTreeSet<String> {
    let mut kfs = BTreeSet::new();
    for folder in ["characters\\_1stperson", "characters\\_male", "characters\\_1stperson\\locomotion", "characters\\_male\\locomotion"] {
        for (name, dir) in children(mod_roots, folder) {
            let path = format!("{folder}\\{}", name.to_ascii_lowercase());
            if !dir && path.ends_with(".kf") {
                kfs.insert(path);
            }
        }
    }
    kfs
}

/// The `replacers` a weapon with these fields plays in each perspective: the FNV clips its anim groups pick
/// (`source_weapon_clip_candidates`, as its converted set was built from) that FO4 has a clip for.
pub(crate) fn weapon_replacers(fields: &conv_anims::weapon_events::WeaponAnimationFields, replacers: &BTreeSet<String>) -> Vec<KnvseClip> {
    use conv_anims::weapon_events::{WeaponPerspective, source_weapon_clip_candidates};
    let mut out = Vec::new();
    for (perspective, first_person) in [(WeaponPerspective::Third, false), (WeaponPerspective::First, true)] {
        for candidate in source_weapon_clip_candidates(fields, perspective).unwrap_or_default() {
            let clip = KnvseClip { source: normalize(&candidate.source_path), first_person };
            if replacers.contains(&clip.source) && unsupported(&clip).is_none() && !out.contains(&clip) {
                out.push(clip);
            }
        }
    }
    out
}

/// Why a KF is left out (FO4 has nothing it could stand in for), or None.
pub(crate) fn unsupported(clip: &KnvseClip) -> Option<String> {
    replaces(&clip.source, clip.first_person).is_empty().then(|| {
        let stem = clip.source.rsplit('\\').next().unwrap_or(&clip.source).trim_end_matches(".kf");
        format!("no FO4 clip for anim group {stem}")
    })
}

/// The FO4 clip names a KF of this FNV anim group stands in for (empty: no FO4 clip plays that group).
pub(crate) fn replaces(source: &str, first: bool) -> Vec<&'static str> {
    by_group_stem(source, |stem| group_replaces(stem, first))
}

/// The weapon actions a KF's FNV anim group plays (none for locomotion and groups FO4 has no clip for).
pub(crate) fn clip_actions(source: &str) -> Vec<WeaponClipAction> {
    by_group_stem(source, |stem| split_group(stem).map(|(sneak, prefix, group)| group_actions(sneak, prefix, group)).unwrap_or_default())
}

fn by_group_stem<T>(source: &str, find: impl Fn(&str) -> Vec<T>) -> Vec<T> {
    static ORDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_order_\d+$").unwrap());
    static VARIANT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_[a-z]$").unwrap());
    let stem = source.rsplit('\\').next().unwrap_or(source).trim_end_matches(".kf");
    // kNVSE file names carry text after the anim group: a note after a space, an `_order_N` step, `_partial` (the bridge plays it
    // only with rounds left in the clip) and a variant letter (`_a`), which a melee group's own `_a` / `_b` keeps when it names a group.
    let stem = stem.split(' ').next().unwrap_or(stem);
    let stem = ORDER.replace(stem, "");
    let found = find(&stem);
    if !found.is_empty() {
        return found;
    }
    let stem = VARIANT.replace(&stem, "");
    let stem = stem.strip_suffix("_partial").unwrap_or(&stem);
    find(stem)
}

/// An FNV anim group name as (sneak, weapon prefix, group): `sneak2hareloadi` -> (true, "2ha", "reloadi").
fn split_group(stem: &str) -> Option<(bool, &'static str, &str)> {
    let (sneak, stem) = stem.strip_prefix("sneak").map_or((false, stem), |rest| (true, rest));
    const PREFIXES: [&str; 10] = ["mt", "h2h", "1hp", "1hm", "1gt", "2ha", "2hh", "2hl", "2hm", "2hr"];
    let prefixed = |stem: &str| PREFIXES.iter().copied().find(|prefix| stem.starts_with(prefix));
    // FNV power armor sets prefix the group with "pa"; FO4's power armor graph uses the same clip names.
    let stem = match stem.strip_prefix("pa") {
        Some(rest) if prefixed(rest).is_some() => rest,
        _ => stem,
    };
    let prefix = prefixed(stem)?;
    Some((sneak, prefix, &stem[prefix.len()..]))
}

fn group_replaces(stem: &str, first: bool) -> Vec<&'static str> {
    use WeaponClipAction::*;
    let Some((sneak, prefix, group)) = split_group(stem) else { return Vec::new() };
    let locomotion: Option<(&[&'static str], &[&'static str])> = match group {
        "forward" => Some((&["WalkForward"], &["WPNWalkForwardReady"])),
        "backward" => Some((&["WalkBackward"], &["WPNWalkBackwardReady"])),
        "left" => Some((&["WalkLeft"], &["WPNWalkLeftReady"])),
        "right" => Some((&["WalkRight"], &["WPNWalkRightReady"])),
        "fastforward" => Some((&["RunForward", "JogForward"], &["WPNRunForwardReady"])),
        "fastbackward" => Some((&[], &["WPNRunBackpedalReady"])),
        "fastleft" => Some((&["RunLeft"], &["WPNRunLeftReady"])),
        "fastright" => Some((&["RunRight"], &["WPNRunRightReady"])),
        _ => None,
    };
    if let Some((holstered, ready)) = locomotion {
        if sneak {
            return Vec::new();
        }
        if first {
            // FO4's 1P graphs move the arms only with the weapon out (`legacy_weapons::movement_clips`).
            let action = match group {
                "forward" => Walk,
                "fastforward" => Run,
                "fastleft" => RunLeft,
                "fastright" => RunRight,
                _ => return Vec::new(),
            };
            return super::legacy_weapons::movement_clips(false).iter().filter(|(_, a, _)| *a == Some(action)).map(|(name, _, _)| *name).collect();
        }
        // The mt set is FNV's base locomotion, the one a weapon set without its own falls back to.
        return if prefix == "mt" { holstered.iter().chain(ready).copied().collect() } else { ready.to_vec() };
    }
    let melee = matches!(prefix, "1hm" | "2hm" | "h2h");
    let mut out = Vec::new();
    for action in group_actions(sneak, prefix, group) {
        let names = if melee { super::legacy_weapons::melee_aliases(action, first) } else { super::legacy_weapons::action_aliases(action, first) };
        for name in names {
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

fn group_actions(sneak: bool, prefix: &str, group: &str) -> Vec<WeaponClipAction> {
    use WeaponClipAction::*;
    let melee = matches!(prefix, "1hm" | "2hm" | "h2h");
    static ATTACK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^attack(left|right|\d+|spin\d*)?(is)?$").unwrap());
    match (group, sneak) {
        ("aim", false) => vec![Aim],
        ("aim", true) => vec![SneakAim],
        ("aimis", false) => vec![AimIronSights],
        ("aimis", true) => vec![SneakAimIronSights],
        ("equip", false) => vec![Equip],
        ("equip", true) => vec![SneakEquip],
        ("unequip", false) => vec![Unequip],
        ("unequip", true) => vec![SneakUnequip],
        ("attackloop", false) => vec![AttackLoop],
        ("attackloop", true) => vec![SneakAttackLoop],
        ("attackloopis", false) => vec![AttackLoopIronSights],
        ("attackloopis", true) => vec![SneakAttackLoopIronSights],
        ("attackright_a", false) if melee => vec![MeleeAttackRightA],
        ("attackleft_a", false) if melee => vec![MeleeAttackLeftA],
        ("attackright_b", false) if melee => vec![MeleeAttackRightB],
        ("attackleft_b", false) if melee => vec![MeleeAttackLeftB],
        ("attackpower", false) if melee => vec![MeleePowerAttack],
        ("blockidle", false) if melee => vec![MeleeBlock],
        ("recoil", false) if melee => vec![MeleeRecoil],
        (g, s) if !melee && g.starts_with("reload") && !g.ends_with("is") => vec![if s { SneakReload } else { Reload }],
        (g, s) if !melee => match ATTACK.captures(g) {
            // A weapon's attack animation picks which group is its shot; an automatic one fires through the loop clips, so a spin plays for both.
            Some(cap) => {
                let sighted = cap.get(2).is_some();
                let spin = cap.get(1).is_some_and(|m| m.as_str().starts_with("spin"));
                let mut out = vec![match (s, sighted) {
                    (false, false) => Attack,
                    (false, true) => AttackIronSights,
                    (true, false) => SneakAttack,
                    (true, true) => SneakAttackIronSights,
                }];
                if spin {
                    out.push(match (s, sighted) {
                        (false, false) => AttackLoop,
                        (false, true) => AttackLoopIronSights,
                        (true, false) => SneakAttackLoop,
                        (true, true) => SneakAttackLoopIronSights,
                    });
                }
                out
            }
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

pub(crate) fn clip_path(namespace: &str, clip: &KnvseClip) -> String {
    format!(
        "Actors\\Character\\Animations\\{namespace}\\kNVSE\\{}\\{}.hkx",
        if clip.first_person { "1p" } else { "3p" },
        clip.source.trim_end_matches(".kf")
    )
}

/// One staged clip: its table row, or why it was not written.
pub(crate) fn stage_knvse_clips(
    clips: &[KnvseClip],
    namespace: &str,
    source_roots: &[PathBuf],
    target_root: &Path,
    meshes_root: &Path,
) -> Result<Vec<Result<serde_json::Value, ConversionError>>, ConversionError> {
    if clips.is_empty() {
        return Ok(Vec::new());
    }
    let mut rigs: [Option<LegacyRigs>; 2] = [None, None];
    for first in [false, true] {
        if clips.iter().any(|clip| clip.first_person == first) {
            rigs[usize::from(first)] = Some(load_legacy_rigs(source_roots, target_root, first)?);
        }
    }
    Ok(clips
        .par_iter()
        .map(|clip| {
            let rig = rigs[usize::from(clip.first_person)].as_ref().expect("rig loaded for every perspective in use");
            let path = clip_path(namespace, clip);
            let (packed, text_keys) = knvse_hkx(clip, source_roots, rig)?;
            write_asset(&meshes_root.join(path.replace('\\', "/")), &packed)?;
            Ok(json!({
                "source": clip.source,
                "first_person": clip.first_person,
                "clip": path,
                "replaces": replaces(&clip.source, clip.first_person),
                "text_keys": text_keys,
            }))
        })
        .collect())
}

fn knvse_hkx(clip: &KnvseClip, source_roots: &[PathBuf], rigs: &LegacyRigs) -> Result<(Vec<u8>, Vec<(f64, String)>), ConversionError> {
    let (source_pose, target_record, target_pose) = rigs;
    let source_path = format!("meshes\\{}", clip.source);
    let bytes = source_vfs::read(resolve_source(source_roots, &source_path)?).map_err(ConversionError::external)?;
    let mut parsed = super::parse_kf_bytes(&bytes, &source_path).map_err(ConversionError::external)?;
    neutralize_accum_root(&mut parsed);
    // The table keeps the FNV text keys for GetAnimationAttributes; the clip carries the FO4 annotations they stand for.
    let text_keys = parsed.events.drain(..).map(|event| (event.time, event.text)).collect();
    let evidence = super::parse_fnv_creature_kf(&bytes, &source_path, None, None).map_err(ConversionError::external)?;
    parsed.events = fo4_annotations(&clip.source, &evidence);
    let map = humanoid_bone_map()?;
    let reference = straighten_fingers(&align_hands(target_pose, source_pose, &LEGACY_HANDS), source_pose, &map);
    let mut clip_map = map.clone();
    clip_map.retain(|source, _| !source.eq_ignore_ascii_case(&parsed.accum_root));
    let (mut converted, _) = retarget_weapon_clip(&parsed, source_pose, &reference, &clip_map, 30.0, 1.0)?;
    fold_pelvis_into_com(&mut converted, target_pose)?;
    pair_forearm_twist(&mut converted, target_pose)?;
    let scale = super::legacy_weapons::legacy_weapon_scale(source_pose, target_pose, clip.first_person, &FNV_BONES)?;
    match_source_hands(&parsed, &mut converted, source_pose, target_pose, &FNV_BONES, clip.first_person, None, scale, 1.0)?;
    let skeleton = if clip.first_person { "Actors/Character/_1stPerson/CharacterAssets/Skeleton.hkx" } else { "Actors/Character/CharacterAssets/Skeleton.hkx" };
    let packed = super::legacy_weapons::encode_weapon_clip(&converted, target_record, target_pose, skeleton, &clip_path("", clip).replace('\\', "/"))?;
    Ok((packed, text_keys))
}

/// A kNVSE KF's text keys as FO4 annotations, by the weapon event contract of the converted weapon sets, for the action its
/// anim group plays. A clip with no action, or keys that do not satisfy the contract, keeps the sounds and footsteps.
fn fo4_annotations(source: &str, kf: &conv_anims::ParsedFnvCreatureKf) -> Vec<super::AnimationEvent> {
    use conv_anims::weapon_events::{WeaponAnimationFields, build_weapon_event_contract};
    // shortcut: a `Sound:` key plays the SNDR of the same EditorID (the SOUN rule keeps EditorIDs, as the bridge's
    // creature sounds assume); a key naming no converted SOUN plays nothing.
    let sounds: std::collections::HashMap<String, String> = kf
        .text_keys
        .iter()
        .flat_map(|key| key.text.lines())
        .filter_map(|line| {
            let line = line.trim();
            line.get(..6).filter(|prefix| prefix.eq_ignore_ascii_case("sound:")).map(|_| line[6..].trim())
        })
        .map(|eid| (eid.to_string(), eid.to_string()))
        .collect();
    // One clip stands in for every weapon of its scope: no weapon's speed, cadence or per-round reload is baked in.
    let fields = WeaponAnimationFields {
        animation_type: 0,
        grip_animation: 255,
        attack_animation: 255,
        reload_animation: 0,
        ammo_use: 1,
        automatic: false,
        per_round_reload: false,
        clip_size: 0,
        animation_multiplier: 1.0,
        attack_multiplier: 1.0,
        fire_rate: 0.0,
        attack_shots_sec: 0.0,
        reload_time: 0.0,
        non_firing: false,
    };
    clip_actions(source)
        .into_iter()
        .take(1)
        .chain([WeaponClipAction::Aim])
        .find_map(|action| build_weapon_event_contract(&fields, action, kf, &sounds).ok())
        .map(|contract| {
            contract.annotations.into_iter().map(|event| super::AnimationEvent { time: event.time, source_time: event.time, text: event.text }).collect()
        })
        .unwrap_or_default()
}

pub(crate) fn table_json(plugin: &str, rows: Vec<serde_json::Value>, overrides: Vec<serde_json::Value>) -> String {
    serde_json::to_string_pretty(&json!({ "plugin": plugin, "clips": rows, "overrides": overrides })).expect("table serializes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_paths_take_literal_paths_and_their_view() {
        let script = r#"Player.SetActorAnimationPath 0 1 "characters\_male\TNW_360_Move\mtforward.kf" 1 ({} => Player.IsMoving)
            Player.SetActorAnimationPath 1, 1, "Characters/_Male/TNW_1P_1H_2HL"
            SetWeaponAnimationPath SomeGun 1 0 "characters\_1stperson\x\2hhattackspin.kf"
            rActor.PlayAnimationPath "TNW0S.kf" 0
            Player.ActivateAnim "TNW3S.kf"
            Player.SetActorAnimationPath 0 1 sPath"#;
        let paths = script_paths([script]);
        let expected = [
            ("characters\\_1stperson\\x\\2hhattackspin.kf", true),
            ("characters\\_male\\tnw_1p_1h_2hl", true),
            ("characters\\_male\\tnw_360_move\\mtforward.kf", false),
            ("tnw0s.kf", false),
            ("tnw3s.kf", false),
        ];
        assert_eq!(paths.iter().map(|c| (c.source.as_str(), c.first_person)).collect::<Vec<_>>(), expected);
    }

    #[test]
    fn fnv_groups_map_to_the_fo4_clips_they_stand_in_for() {
        assert_eq!(replaces("characters\\_male\\tnw_360_move\\mtforward.kf", false), ["WalkForward", "WPNWalkForwardReady"]);
        assert_eq!(replaces("characters\\_male\\x\\mtfastforward_hurt.kf", false), Vec::<&str>::new());
        assert_eq!(replaces("characters\\_male\\x\\mtturnleft.kf", false), Vec::<&str>::new());
        assert_eq!(replaces("characters\\_male\\x\\2hhfastleft.kf", false), ["WPNRunLeftReady"]);
        assert_eq!(replaces("characters\\_male\\x\\mtfastforward.kf", true), ["WPNRunForwardReady"]);
        assert_eq!(replaces("characters\\_male\\attt\\lh\\pa1hpequip.kf", false), ["WPNEquip", "WPNEquipFast"]);
        assert_eq!(replaces("characters\\_male\\attt\\lh\\pasneak1hpequip.kf", false), Vec::<&str>::new());
        assert_eq!(replaces("characters\\_male\\attt\\lh\\sneakpa1hpequip.kf", false), ["SneakWPNEquip"]);
        assert_eq!(
            replaces("characters\\_male\\tnw_minigunfire_nv\\_1stperson\\2hhattackspin.kf", true),
            ["WPNFireSingleReady", "WPNFireSingleReadyA", "WPNFireSingleReadyB", "WPNFireAutoReady", "WPNFireAutoReadyBack", "WPNFireAutoReadyForward"]
        );
        assert_eq!(replaces("characters\\_male\\x\\2hlaimis.kf", false), ["WPNIdleSighted"]);
        assert_eq!(replaces("characters\\_male\\x\\1hmattackright_a.kf", false), ["AttackStandingA", "AttackForwardA", "AttackRightA", "AttackSprinting"]);
        assert_eq!(replaces("tnw0s.kf", false), Vec::<&str>::new());
        assert_eq!(replaces("x\\_1stperson\\2haaim v1.13.kf", true), replaces("x\\_1stperson\\2haaim.kf", true));
        assert_eq!(replaces("x\\_1stperson\\2haequip combat v1.15.kf", true), ["WPNEquip", "WPNEquipFast"]);
        assert_eq!(replaces("x\\_1stperson\\1hpattackright_order_2.kf", true), ["WPNFireSingleReady", "WPNFireSingleReadyA", "WPNFireSingleReadyB"]);
        assert_eq!(replaces("x\\_1stperson\\2haattackloop_b v1.16.kf", true), replaces("x\\_1stperson\\2haattackloop.kf", true));
        assert_eq!(replaces("x\\_1stperson\\1hpreloadl_partial.kf", true), ["WPNReload"]);
        assert_eq!(replaces("x\\_male\\1hmattackleft_a_a.kf", false), ["AttackStandingB", "AttackForwardB", "AttackLeftA"]);
        assert_eq!(replaces("x\\_1stperson\\2hajaml.kf", true), Vec::<&str>::new());
    }

    fn write(root: &Path, relative: &str, text: &str) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn anim_group_override_folders_decode_to_knvse_scopes() {
        let root = tempfile::tempdir().unwrap();
        let ago = "meshes/AnimGroupOverride";
        for kf in [
            "Titans.esp/_male/mtidle.kf",
            "Titans.esp/_1stperson/1hpequip.kf",
            "Titans.esp/00ABCD/_male/hurt/mtforward.kf",
            "Titans.esp/00ABCD/_male/mtforward.kf",
            "Titans.esp/00ABCD/_male/Locomotion/Male/mtleft.kf",
            "Titans.esp/notes/_male/mtidle.kf",
            "Titans.esp/_male/readme.txt",
            "TNW/_male/2hhaim.kf",
            "TNW/_1stperson/2hhaim.kf",
            "TNW/other/2hhaim.kf",
            "Low/_male/mtforward.kf",
        ] {
            write(root.path(), &format!("{ago}/{kf}"), "");
        }
        write(
            root.path(),
            &format!("{ago}/Titans.json"),
            "\u{feff}[{\"folder\": \"TNW\", \"condition\": \"IsPlayerSwimming\"},\
             {\"mod\": \"FalloutNV.esm\", \"form\": [\"14\", \"0x1F\"], \"folder\": \"/TNW\", \"priority\": 10},\
             {\"mod\": \"FalloutNV.esm\", \"folder\": \"Low\", \"priority\": -1},\
             {\"form\": \"zz\", \"folder\": \"TNW\"}]",
        );
        write(root.path(), &format!("{ago}/Empty.json"), "");
        write(root.path(), &format!("{ago}/Packed.bsa"), "");
        let (overrides, problems) = anim_group_overrides(&[root.path().to_path_buf()]);
        let summary: Vec<_> = overrides
            .iter()
            .map(|o| (o.scope.clone(), o.requires.clone(), o.origin.as_str(), o.condition.is_some(), o.sources.iter().map(|c| (c.source.as_str(), c.first_person)).collect::<Vec<_>>()))
            .collect();
        let tnw = vec![("animgroupoverride\\tnw\\_1stperson\\2hhaim.kf", true), ("animgroupoverride\\tnw\\_male\\2hhaim.kf", false)];
        let nv = |local| OverrideScope::Form { plugin: "FalloutNV.esm".into(), local };
        assert_eq!(
            summary,
            vec![
                (
                    OverrideScope::Plugin("Titans.esp".into()),
                    None,
                    "titans.esp",
                    false,
                    vec![("animgroupoverride\\titans.esp\\_1stperson\\1hpequip.kf", true), ("animgroupoverride\\titans.esp\\_male\\mtidle.kf", false)]
                ),
                (
                    OverrideScope::Form { plugin: "Titans.esp".into(), local: 0xABCD },
                    None,
                    "titans.esp\\00abcd",
                    false,
                    vec![
                        ("animgroupoverride\\titans.esp\\00abcd\\_male\\mtforward.kf", false),
                        ("animgroupoverride\\titans.esp\\00abcd\\_male\\hurt\\mtforward.kf", false),
                        ("animgroupoverride\\titans.esp\\00abcd\\_male\\locomotion\\male\\mtleft.kf", false),
                    ]
                ),
                (OverrideScope::Everyone, Some("FalloutNV.esm".into()), "low", false, vec![("animgroupoverride\\low\\_male\\mtforward.kf", false)]),
                (OverrideScope::Everyone, None, "tnw", true, tnw.clone()),
                (nv(0x14), None, "tnw", false, tnw.clone()),
                (nv(0x1F), None, "tnw", false, tnw),
            ]
        );
        assert_eq!(problems, ["Packed.bsa: an archive in AnimGroupOverride is not read", "titans.esp\\notes: not a form id", "Titans.json: tnw: a form is not a hex form id"]);
    }

    #[test]
    fn runtime_paths_take_the_mods_own_character_kfs() {
        assert!(!scripts_build_paths([r#"Player.SetActorAnimationPath 0 1 "characters\_male\x\mtforward.kf" 1"#, r#"rActor.PlayAnimationPath "TNW0S.kf" 0"#]));
        assert!(scripts_build_paths([r#"Let aAttributes := GetAnimationAttributes ($sFile)"#]));
        assert!(scripts_build_paths([r#"Player.SetActorAnimationPath 0 iOn sPath"#]));
        let own = tempfile::tempdir().unwrap();
        let base = tempfile::tempdir().unwrap();
        for kf in ["characters/_male/TNW/MTForward.kf", "characters/_male/mtidle.kf", "characters/_1stperson/tnw/2hhaim.kf", "creatures/x/walk.kf"] {
            write(own.path(), &format!("meshes/{kf}"), "");
        }
        write(base.path(), "meshes/characters/_male/mtidle.kf", "");
        let found = runtime_candidates(&[own.path().to_path_buf(), base.path().to_path_buf()]);
        assert_eq!(
            found.iter().map(|c| (c.source.as_str(), c.first_person)).collect::<Vec<_>>(),
            [("characters\\_1stperson\\tnw\\2hhaim.kf", true), ("characters\\_male\\tnw\\mtforward.kf", false)]
        );
    }

    #[test]
    fn knvse_conditions_compile_to_bridge_clauses() {
        use ConditionFn::*;
        let clause = |function, op, value: f64, player, arg: Option<&str>| ConditionClause { function, op, value, player, arg: arg.map(str::to_string) };
        assert_eq!(parse_condition("GetCurrentAmmoRounds == 1").unwrap(), [clause(Ammo, "==", 1.0, false, None)]);
        assert_eq!(parse_condition("GetRandomPercent < 0.01").unwrap(), [clause(Random, "<", 0.01, false, None)]);
        assert_eq!(parse_condition("Player.HasPerk RapidReload == 1").unwrap(), [clause(Perk, "==", 1.0, true, Some("RapidReload"))]);
        assert_eq!(parse_condition("GetWeaponHealthPerc < 50").unwrap(), [clause(Health, "<", 50.0, false, None)]);
        assert_eq!(
            parse_condition("GetCurrentAmmoRounds == 2 && (EquippedWeaponHasModType 2) == 1").unwrap(),
            [clause(Ammo, "==", 2.0, false, None), clause(ModType, "==", 1.0, false, Some("2"))]
        );
        assert_eq!(parse_condition("!GetIsCreature").unwrap(), [clause(Creature, "==", 0.0, false, None)]);
        assert_eq!(parse_condition("GetIsCreature").unwrap(), [clause(Creature, "!=", 0.0, false, None)]);
        for text in ["IsPlayerSwimming", "GetCurrentAmmoRounds == 1 || GetRandomPercent < 5", "rActor.GetCurrentAmmoRounds == 1", "HasPerk == 1"] {
            assert!(parse_condition(text).is_err(), "{text}");
        }
        let mut dnam = vec![0u8; 204];
        dnam[144..148].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(mod_type_slots(&dnam, 2), [1]);
        assert_eq!(mod_type_slots(&dnam[..100], 2), Vec::<usize>::new());
    }

    fn kf(duration: f64, keys: &[(f64, &str)]) -> conv_anims::ParsedFnvCreatureKf {
        use conv_anims::{FnvKfBindingCompatibility, FnvKfBindingEvidence, FnvKfCycle, FnvKfRootMotionEvidence, FnvKfTextKeyEvidence};
        conv_anims::ParsedFnvCreatureKf {
            source_kf: "test.kf".into(),
            sequence_index: 0,
            sequence_name: "test".into(),
            cycle: FnvKfCycle::Clamp,
            start_time: 0.0,
            stop_time: duration,
            frequency: 1.0,
            text_keys: keys.iter().map(|(time, text)| FnvKfTextKeyEvidence { time: *time, text: text.to_string() }).collect(),
            binding: FnvKfBindingEvidence {
                skeleton_path: None,
                transform_track_count: 0,
                float_track_count: 0,
                controller_types: vec![],
                interpolator_types: vec![],
                target_names: vec![],
                transform_priorities: Default::default(),
                transform_components: Default::default(),
                required_float_slots: vec![],
                compatibility: FnvKfBindingCompatibility::Unverified { detail: "test".into() },
            },
            root_motion: FnvKfRootMotionEvidence::None,
        }
    }

    #[test]
    fn knvse_clips_carry_fo4_annotations() {
        let texts = |source: &str, keys: &[(f64, &str)]| {
            fo4_annotations(source, &kf(2.0, keys)).into_iter().map(|event| event.text).collect::<Vec<_>>()
        };
        let reload = [(0.0, "start"), (0.4, "Sound: WPNPistol44MagReloadPt1\r\nBlend:3"), (2.0, "end")];
        assert_eq!(
            texts("characters\\_1stperson\\1hpreloadl.kf", &reload),
            ["SoundPlay.WPNPistol44MagReloadPt1", "reloadComplete", "initiateStart", "reloadEnd"]
        );
        assert_eq!(texts("characters\\_1stperson\\1hpjamf.kf", &reload), ["SoundPlay.WPNPistol44MagReloadPt1"]);
        // an attack without a Hit key fails its contract: sounds only
        assert_eq!(texts("characters\\_1stperson\\1hpattackright.kf", &[(0.5, "sound: X")]), ["SoundPlay.X"]);
        assert_eq!(clip_actions("x\\2hareloade_partial.kf"), [WeaponClipAction::Reload]);
    }

    #[test]
    fn loose_replacers_follow_each_weapons_anim_groups() {
        let root = tempfile::tempdir().unwrap();
        for kf in [
            "_1stperson/2haReloadI.kf",
            "_1stperson/2haJamI.kf",
            "_1stperson/1hpUnequip.kf",
            "_1stperson/locomotion/2haforward.kf",
            "_1stperson/2haReloadE_partial.kf",
            "_male/2haReloadI.kf",
            "_male/TNW/2haaim.kf",
        ] {
            write(root.path(), &format!("meshes/characters/{kf}"), "");
        }
        let replacers = loose_character_kfs(&[root.path().to_path_buf()]);
        assert_eq!(
            replacers.iter().map(String::as_str).collect::<Vec<_>>(),
            [
                "characters\\_1stperson\\1hpunequip.kf",
                "characters\\_1stperson\\2hajami.kf",
                "characters\\_1stperson\\2hareloade_partial.kf",
                "characters\\_1stperson\\2hareloadi.kf",
                "characters\\_1stperson\\locomotion\\2haforward.kf",
                "characters\\_male\\2hareloadi.kf",
            ]
        );
        let fields = |animation_type, reload_animation| conv_anims::weapon_events::WeaponAnimationFields {
            animation_type,
            grip_animation: 255,
            attack_animation: 32,
            reload_animation,
            ammo_use: 1,
            automatic: false,
            per_round_reload: false,
            clip_size: 0,
            animation_multiplier: 1.0,
            attack_multiplier: 1.0,
            fire_rate: 0.0,
            attack_shots_sec: 0.0,
            reload_time: 0.0,
            non_firing: false,
        };
        let found = |fields| weapon_replacers(&fields, &replacers).into_iter().map(|c| (c.source, c.first_person)).collect::<Vec<_>>();
        assert_eq!(
            found(fields(6, 8)),
            [
                ("characters\\_male\\2hareloadi.kf".to_string(), false),
                ("characters\\_1stperson\\locomotion\\2haforward.kf".to_string(), true),
                ("characters\\_1stperson\\2hareloadi.kf".to_string(), true),
            ]
        );
        assert_eq!(found(fields(6, 4)), [("characters\\_1stperson\\locomotion\\2haforward.kf".to_string(), true)]);
        assert_eq!(found(fields(3, 8)), [("characters\\_1stperson\\1hpunequip.kf".to_string(), true)]);
    }
}
