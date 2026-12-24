use conv_core::error::ConversionError;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::script_patches::{self, Patch};
use crate::script_references::{
    self, ScriptRecord, ScriptReferenceInspection, ScriptResolutionEvidence, SubrecordPayload,
};
use crate::game::Game;
use bytes::Bytes;
use conv_rules_starfield::fo4_starfield::scripts::{self, MovedIds, Port};
use esp_authoring_core::plugin_runtime::{self, ParsedItem, ParsedSubrecord};
use indexmap::IndexMap;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use smol_str::SmolStr;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use papyrus_core::ast::LiteralValue;
use papyrus_core::decompiler::{DecompileOptions, FusionNatives, FusionRoute, Lengths, ScriptNamespace, FUSION_FO76_SCRIPT};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

const PHASE: &str = "convert_scripts";
/// What [`converts_scripts`] refuses.
pub const SCRIPT_PAIRS: &str = "Convert Scripts supports only fo76:fo4, starfield:fo4 and fo4:starfield";

/// The pairs whose compiled scripts are ported; the others synthesize theirs.
pub fn converts_scripts(source: Game, target: Game) -> bool {
    matches!((source, target), (Game::Fo76 | Game::Starfield, Game::Fo4) | (Game::Fo4, Game::Starfield))
}
const SKIP: [&str; 4] = [
    "player",
    "creatures:mirelurkqueenracescript",
    "creatures:radscorpionracescript",
    "creatures:smbehemothracescript",
];

/// Fallout 76 types Fallout 4 lacks, and what ported scripts use instead.
const FO76_TYPE_ALIASES: [(&str, &str); 5] = [
    ("player", "Actor"),
    ("questinstance", "Quest"),
    // QMDL slots bind the module's quest (conv_rules_fo76 quests::vmad_refs).
    ("questmodule", "Quest"),
    ("sceneinstance", "Scene"),
    ("region", "Form"),
];

/// A replaced type's own script is left out too: nothing uses it, and Papyrus refuses a variable named like any
/// script it can import, so a mod compiled against the output could not call one `region`.
fn skipped(source: Game, key: &str) -> bool {
    SKIP.contains(&key) || (source == Game::Fo76 && FO76_TYPE_ALIASES.iter().any(|(ty, _)| *ty == key))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Resolution {
    pub script_name: String,
    pub status: String,
    pub pex_path: Option<PathBuf>,
    pub message: String,
}

impl Resolution {
    fn new(name: &str, status: &str, path: Option<PathBuf>, message: impl std::fmt::Display) -> Self {
        Self {
            script_name: name.to_owned(),
            status: status.to_owned(),
            pex_path: path,
            message: message.to_string(),
        }
    }
    fn ok(&self) -> bool {
        // "unsupported" is the deliberate SKIP outcome (VMAD stripped on purpose), not a failure.
        matches!(self.status.as_str(), "compiled" | "target" | "unsupported")
    }
}

#[derive(Clone)]
struct PatchEntry {
    name: String,
    source: String,
    patch: Patch,
}

pub fn relative_path(name: &str, extension: &str) -> PathBuf {
    let normalized = name.replace(['\\', '/'], ":");
    let mut path: PathBuf = normalized
        .split(':')
        .filter(|part| !part.is_empty())
        .collect();
    if path.as_os_str().is_empty() {
        path.push(name);
    }
    path.set_extension(extension.trim_start_matches('.'));
    path
}

fn walk_files(root: &Path, suffix: &str, output: &mut Vec<PathBuf>) {
    let mut directories = Vec::new();
    let mut visit = |path: PathBuf, directory: bool| {
        if directory {
            directories.push(path);
        } else if path
            .extension()
            .is_some_and(|x| x.to_string_lossy().eq_ignore_ascii_case(suffix))
        {
            output.push(path);
        }
    };
    if source_vfs::overlaps_mount(root) {
        let Ok(entries) = source_vfs::read_dir(root) else { return };
        for path in entries {
            let directory = source_vfs::is_dir(&path) && !path.is_symlink();
            visit(path, directory);
        }
    } else if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            let directory = entry.file_type().map_or_else(
                |_| path.is_dir() && !path.is_symlink(),
                |ty| ty.is_dir() && !ty.is_symlink(),
            );
            visit(path, directory);
        }
    }
    for directory in directories {
        walk_files(&directory, suffix, output);
    }
}

fn script_name(path: &Path, root: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path).with_extension("");
    let mut parts = relative
        .iter()
        .map(|x| x.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    if parts
        .first()
        .is_some_and(|x| x.eq_ignore_ascii_case("client") || x.eq_ignore_ascii_case("server"))
    {
        parts.remove(0);
    }
    parts.join(":")
}

fn dedupe_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|p| seen.insert(p.to_string_lossy().replace('\\', "/").to_lowercase()))
        .collect()
}

fn source_roots(root: Option<&Path>, extras: &[PathBuf]) -> Vec<PathBuf> {
    dedupe_paths(
        root.into_iter()
            .chain(extras.iter().map(PathBuf::as_path))
            .flat_map(|root| {
                [
                    root.join("scripts/client"),
                    root.join("Scripts/Client"),
                    root.join("Scripts"),
                    root.join("Data/Scripts"),
                ]
            }),
    )
}

fn pex_index(roots: &[PathBuf]) -> IndexMap<String, (String, PathBuf)> {
    let mut result = IndexMap::new();
    for root in roots {
        let mut paths = Vec::new();
        walk_files(root, "pex", &mut paths);
        for path in paths {
            let name = script_name(&path, root);
            result
                .entry(script_patches::key(&name))
                .or_insert((name, path));
        }
    }
    result
}

fn target_indexes(
    ctx: &PhaseCtx<'_>,
) -> (
    IndexMap<String, Option<PathBuf>>,
    IndexMap<String, Option<PathBuf>>,
) {
    let mut target = IndexMap::new();
    if let Some(root) = ctx.target_data_dir {
        target.extend(
            pex_index(&[root.join("Scripts")])
                .into_iter()
                .map(|(k, (_, p))| (k, Some(p))),
        );
    }
    let mut authoritative = IndexMap::new();
    if let Some(root) = ctx.target_extracted_dir {
        authoritative.extend(
            pex_index(&dedupe_paths([root.join("Scripts"), root.join("scripts")]))
                .into_iter()
                .map(|(k, (_, p))| (k, Some(p))),
        );
    }
    for (key, path) in &authoritative {
        target.entry(key.clone()).or_insert_with(|| path.clone());
    }
    if let Some(store) = ctx.run.target_assets.as_ref() {
        for path in store.list_assets("scripts/", ".pex") {
            let name = script_patches::key(&script_name(Path::new(&path), Path::new("scripts")));
            target.entry(name.clone()).or_insert(None);
            authoritative.entry(name).or_insert(None);
        }
    }
    (target, authoritative)
}

fn patches(root: &Path) -> Result<IndexMap<String, PatchEntry>, ConversionError> {
    let mut paths = Vec::new();
    walk_files(root, "psc", &mut paths);
    let mut result = IndexMap::new();
    let mut seen_paths = HashMap::new();
    for path in paths {
        let name = path
            .strip_prefix(root)
            .unwrap()
            .with_extension("")
            .iter()
            .map(|x| x.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(":");
        let key = script_patches::key(&name);
        if let Some(previous) = seen_paths.insert(key.clone(), path.clone()) {
            return Err(ConversionError::Conflict(format!(
                "duplicate case-insensitive Papyrus patch path: {} and {}",
                previous.display(),
                path.display()
            )));
        }
        let source = read_text(&path)?;
        let patch = Patch::parse(&source)?;
        result.insert(
            key,
            PatchEntry {
                name,
                source,
                patch,
            },
        );
    }
    Ok(result)
}

fn log(ctx: &PhaseCtx<'_>, level: LogLevel, message: impl std::fmt::Display) {
    let _ = ctx.run.event_tx.send(PhaseEvent::Log {
        phase: PHASE,
        level,
        message: message.to_string(),
    });
}

fn record_candidates(slot: &plugin_runtime::NativePluginSlot, items: &[ParsedItem], output: &mut Vec<u32>) {
    for item in items {
        match item {
            ParsedItem::Group(group) => record_candidates(slot, &group.children, output),
            ParsedItem::Record(record) => {
                if !crate::source_read::placed_target_fields(Some(slot), record)
                    .any(|(sig, _)| matches!(&sig, b"VMAD" | b"CTDA")) {
                    continue;
                }
                output.push(record.form_id);
            }
        }
    }
}

fn read_record(handle: u64, form_id: u32) -> Result<Option<ScriptRecord>, ConversionError> {
    let mut store = plugin_runtime::plugin_handle_store_ref()
        .lock().map_err(|error| ConversionError::Poisoned(error.to_string()))?;
    let slot = store
        .get_mut(&handle)
        .ok_or_else(|| ConversionError::Missing(format!("unknown plugin handle: {handle}")))?;
    let index = plugin_runtime::ensure_records_section(slot);
    let Some(record) = index.record(&slot.parsed, form_id) else { return Ok(None) };
    let fields = if slot.packed_placed_payload(record).is_some() {
        plugin_runtime::effective_subrecords_for_record(record)
    } else {
        std::borrow::Cow::Borrowed(record.subrecords.as_slice())
    };
    Ok(Some(ScriptRecord {
        form_id: record.form_id,
        signature: record.signature.to_string(),
        editor_id: fields.iter().find(|s| s.signature == "EDID").map(|s| {
            let end = s.data.iter().position(|b| *b == 0).unwrap_or(s.data.len());
            encoding_rs::WINDOWS_1252.decode(&s.data[..end]).0.into_owned()
        }).unwrap_or_default(),
        subrecords: fields.iter().map(|s| (s.signature.to_string(), s.data.to_vec(), s.semantic_type.clone())).collect(),
    }))
}

fn set_subrecords(
    handle: u64,
    form_id: u32,
    subrecords: Vec<SubrecordPayload>,
) -> Result<bool, ConversionError> {
    let mut store = plugin_runtime::plugin_handle_store_ref()
        .lock().map_err(|error| ConversionError::Poisoned(error.to_string()))?;
    let slot = store
        .get_mut(&handle)
        .ok_or_else(|| ConversionError::Missing(format!("unknown plugin handle: {handle}")))?;
    fn locate(items: &mut [ParsedItem], form_id: u32) -> Option<&mut plugin_runtime::ParsedRecord> {
        for item in items {
            match item {
                ParsedItem::Record(record) if record.form_id == form_id => return Some(record),
                ParsedItem::Group(group) => {
                    if let Some(record) = locate(&mut group.children, form_id) {
                        return Some(record);
                    }
                }
                _ => {}
            }
        }
        None
    }
    let index = plugin_runtime::ensure_records_section(slot);
    let was_packed = index.record(&slot.parsed, form_id).is_some_and(|r| slot.packed_placed_payload(r).is_some());
    let record = locate(&mut slot.parsed.root_items, form_id)
        .ok_or_else(|| ConversionError::InvalidData(format!("unknown record form_id: {form_id:08X}")))?;
    if was_packed {
        record.raw_payload = None;
    }
    record.subrecords = subrecords
        .into_iter()
        .map(|(signature, data, semantic_type)| ParsedSubrecord {
            signature: SmolStr::new(signature),
            data: Bytes::from(data),
            semantic_type,
        })
        .collect();
    slot.apply_write_effect(&plugin_runtime::WriteEffect::RecordContents {
        form_ids: smallvec::smallvec![form_id],
    });
    Ok(true)
}

fn inspect(ctx: &mut PhaseCtx<'_>) -> Result<ScriptReferenceInspection, ConversionError> {
    ctx.run.script_reference_state = None;
    let handle = ctx.run.target_handle_id;
    let mut candidates = Vec::new();
    {
        let store = plugin_runtime::plugin_handle_store_ref()
            .lock().map_err(|error| ConversionError::Poisoned(error.to_string()))?;
        let slot = store
            .get(&handle)
            .ok_or_else(|| ConversionError::Missing(format!("unknown plugin handle: {handle}")))?;
        record_candidates(slot, &slot.parsed.root_items, &mut candidates);
    }
    script_references::inspect_script_references(
        candidates,
        &ctx.run.config.output_plugin_name,
        ctx.run.source == crate::game::Game::Fo76 && ctx.run.target == crate::game::Game::Fo4,
        |id| read_record(handle, id),
        |id, subrecords| set_subrecords(handle, id, subrecords),
    )
}

#[test]
fn packed_placed_scripts_preserve_inspection_alias_rewrites_and_empty_edits() {
    fn build(packed: bool) -> (Vec<script_references::ScriptReference>, Vec<u8>, Vec<u8>) {
        let handle = plugin_runtime::plugin_handle_new_native("Out.esm", Some("fo4")).unwrap();
        let window = packed.then(|| plugin_runtime::PackedPlacedWindow::open(handle).unwrap());
        let mut candidates = Vec::new();
        {
            let mut store = plugin_runtime::plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle).unwrap();
            let field = |sig: &str, data: Vec<u8>| ParsedSubrecord { signature: sig.into(), data: data.into(), semantic_type: None };
            let name = b"CircuitBreakerScript";
            let mut vmad = vec![6, 0, 2, 0, 1, 0];
            vmad.extend_from_slice(&(name.len() as u16).to_le_bytes());
            vmad.extend_from_slice(name);
            vmad.extend_from_slice(&[0, 0, 0]);
            let record = |form_id, subrecords| plugin_runtime::ParsedRecord {
                signature: "REFR".into(), form_id, flags: 0, version_control: 0, form_version: Some(131), version2: Some(0),
                subrecords, raw_payload: None, parse_error: None,
            };
            let alias = slot.pack_placed_record(record(0x801, vec![field("EDID", b"breaker\0".to_vec()), field("VMAD", vmad)]));
            let condition = slot.pack_placed_record(record(0x802, vec![field("CTDA", vec![0; 28])]));
            let mut original_lazy = record(0x803, Vec::new());
            original_lazy.raw_payload = Some(Bytes::from_static(b"CTDA\x04\0abcd"));
            slot.parsed.root_items = vec![ParsedItem::Record(alias), ParsedItem::Record(condition), ParsedItem::Record(original_lazy)];
            record_candidates(slot, &slot.parsed.root_items, &mut candidates);
        }
        assert_eq!(candidates, [0x801, 0x802]);
        let inspection = script_references::inspect_script_references(candidates, "Out.esm", true,
            |id| read_record(handle, id), |id, subs| set_subrecords(handle, id, subs)).unwrap();
        assert_eq!(inspection.alias_records_changed, 1);
        assert_eq!(inspection.counters.ctda_rows, 1);
        let rewritten = plugin_runtime::plugin_handle_to_bytes_native(handle).unwrap();
        if packed {
            let mut store = plugin_runtime::plugin_handle_store_ref().lock().unwrap();
            let ParsedItem::Record(r) = &mut store.get_mut(&handle).unwrap().parsed.root_items[1] else { unreachable!() };
            r.subrecords = plugin_runtime::effective_subrecords_for_record(r).into_owned();
        }
        set_subrecords(handle, 0x802, Vec::new()).unwrap();
        drop(window);
        assert!(read_record(handle, 0x802).unwrap().unwrap().subrecords.is_empty());
        let cleared = plugin_runtime::plugin_handle_to_bytes_native(handle).unwrap();
        plugin_runtime::plugin_handle_close_native(handle);
        (inspection.references, rewritten, cleared)
    }
    assert_eq!(build(false), build(true));
}

fn remove_outputs(root: &Path, name: &str) -> Vec<String> {
    let mut errors = Vec::new();
    for (sub, extension) in [("Scripts/Source/User", "psc"), ("data/Scripts", "pex")] {
        let path = root.join(sub).join(relative_path(name, extension));
        if source_vfs::is_file(&path) {
            if let Err(error) = fs::remove_file(&path) {
                errors.push(format!("{}: {error}", path.display()));
            }
        }
    }
    errors
}

fn clean(ctx: &PhaseCtx<'_>, name: &str) {
    for error in remove_outputs(ctx.mod_path, name) {
        log(
            ctx,
            LogLevel::Warn,
            format!("[Scripts] failed to remove stale script output {error}"),
        );
    }
}

fn select_dependencies(names: &mut IndexMap<String, String>) {
    for (triggers, addition) in [
        (
            &["Creatures:WendigoColossusRaceScript"][..],
            "B21_PlayerFear",
        ),
        (
            &[
                "DefaultKeypadScript",
                "Nuke_MasterScript",
                "EN07_ExternalKeypadAliasScript",
                "Nuke_CodePageRefScript",
                "Nuke_CodesSolutionPrinterScript",
                "Nuke_CodeSolutionMasterScript",
                "EN07_TargetingComputerAliasScript",
                "Nuke_LaunchCardPatrolTerminalScript",
            ][..],
            "B21:KeypadNative",
        ),
        (
            &[
                "ENz04_BotScript",
                "ENz01_AboveScript",
                "ENs02_BlastQuestScript",
            ][..],
            "B21:EnclaveEventSupport",
        ),
        (
            &[
                "W05_MQ_TheWayward_QuestScript",
                "W05_Wayward_SwapMarkerOnCriteria",
                "W05_Wayward_SetAVOnQuestlineComplete",
                "Fragments:Quests:QF_W05_MQ_004P_Crane_0041C976",
            ][..],
            "B21_WaywardState",
        ),
        (
            &[
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2ADB",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2ADC",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2ADD",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2ADE",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2ADF",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AE0",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AE1",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AE2",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AE3",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AE4",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AE5",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AE6",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AE7",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AE8",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AE9",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AEA",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AEB",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AEC",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AED",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AEE",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AEF",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AF0",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AF1",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AF2",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AF3",
                "Fragments:Terminals:TERM_SCORE_Vending_Terminal__005D2AF4",
            ][..],
            "B21:AmmoConverter",
        ),
    ] {
        if triggers
            .iter()
            .any(|n| names.contains_key(&script_patches::key(n)))
        {
            names.insert(script_patches::key(addition), addition.to_owned());
        }
    }
}

/// Adds every missing source ancestor to `names`; returns each visited script's parent (both `key`s).
fn ancestor_closure(
    ctx: &PhaseCtx<'_>,
    names: &mut IndexMap<String, String>,
    source: &IndexMap<String, (String, PathBuf)>,
    target: &IndexMap<String, Option<PathBuf>>,
) -> HashMap<String, String> {
    let mut parents = HashMap::new();
    let mut queue = names.values().cloned().collect::<Vec<_>>();
    let mut warned = HashSet::new();
    while let Some(name) = queue.pop() {
        let key = script_patches::key(&name);
        if parents.contains_key(&key) {
            continue;
        }
        let path = source
            .get(&key)
            .map(|x| &x.1)
            .or_else(|| target.get(&key).and_then(Option::as_ref));
        let Some(path) = path else {
            continue;
        };
        let Ok(pex) = papyrus_core::pex::parse_pex_file(&path.to_string_lossy()) else {
            continue;
        };
        let Some(parent) = pex
            .objects
            .first()
            .map(|o| &o.parent)
            .filter(|p| !p.is_empty())
        else {
            continue;
        };
        parents.insert(key, script_patches::key(parent));
        let key = script_patches::key(parent);
        if target.contains_key(&key) || names.contains_key(&key) {
            continue;
        }
        if !source.contains_key(&key) {
            if warned.insert(key) {
                log(
                    ctx,
                    LogLevel::Warn,
                    format!(
                        "[Scripts] {name} extends {parent}, which has no PEX in the source tree; leaving unemitted"
                    ),
                );
            }
            continue;
        }
        names.insert(key, parent.clone());
        queue.push(parent.clone());
    }
    parents
}

/// Fusion:FO76's function table: FusionPapyrus's `docs/fo76_functions.tsv`, copied verbatim (a test keeps them equal).
const FUSION_FO76_TSV: &str = include_str!("fusion_fo76_functions.tsv");

/// Converted FO76 calls to these go to Fusion:FO76; `fo4` (use the FO4 function) and `pending` rows stay as written.
pub fn fusion_fo76_functions() -> HashMap<(String, String), usize> {
    let mut lines = FUSION_FO76_TSV.lines();
    let head: Vec<_> = lines.next().unwrap_or_default().split('\t').collect();
    let column = |name: &str| head.iter().position(|h| *h == name).expect("fusion_fo76_functions.tsv column");
    let (script, function, params, implementation) =
        (column("script"), column("function"), column("fo76_params"), column("impl"));
    lines
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .filter(|row| matches!(row.get(implementation), Some(&("native" | "papyrus" | "stub"))))
        .map(|row| {
            let arity = row[params].split(", ").filter(|p| !p.is_empty()).count();
            ((row[script].to_lowercase(), row[function].to_lowercase()), arity)
        })
        .collect()
}

/// Fusion:Starfield's function table: FusionPapyrus's `docs/starfield_functions.tsv`, copied verbatim (a test keeps them equal).
const FUSION_STARFIELD_TSV: &str = include_str!("fusion_starfield_functions.tsv");
pub const FUSION_STARFIELD_SCRIPT: &str = "Fusion:Starfield";

/// Menus FO4 has under another name, as scripts name them in menu events.
const STARFIELD_MENUS: &[(&str, &str)] = &[("\"ChargenMenu\"", "\"LooksMenu\""), ("\"DataMenu\"", "\"PipboyMenu\"")];

/// Starfield's Papyrus counts lengths in metres: (script, function, length arguments, length result).
const STARFIELD_LENGTHS: &[(&str, &str, &[usize], bool)] = &[
    ("objectreference", "getdistance", &[], true),
    ("objectreference", "getpositionx", &[], true),
    ("objectreference", "getpositiony", &[], true),
    ("objectreference", "getpositionz", &[], true),
    ("objectreference", "getwidth", &[], true),
    ("objectreference", "getheight", &[], true),
    ("objectreference", "getlength", &[], true),
    ("objectreference", "setposition", &[0, 1, 2], false),
    ("objectreference", "moveto", &[1, 2, 3], false),
    ("objectreference", "translateto", &[0, 1, 2, 6], false),
    ("objectreference", "translatetoref", &[1], false),
    ("objectreference", "splinetranslateto", &[0, 1, 2, 7], false),
    ("objectreference", "splinetranslatetoref", &[2], false),
    ("objectreference", "findallreferencesoftype", &[1], false),
    ("objectreference", "findallreferenceswithkeyword", &[1], false),
    ("scriptobject", "registerfordistancelessthanevent", &[2], false),
    ("scriptobject", "registerfordistancegreaterthanevent", &[2], false),
    ("game", "popplayerto", &[1, 2, 3], false),
    ("game", "findclosestactor", &[0, 1, 2, 3], false),
    ("game", "findclosestlivingactor", &[0, 1, 2, 3], false),
    ("game", "findrandomactor", &[0, 1, 2, 3], false),
    ("game", "findrandomlivingactor", &[0, 1, 2, 3], false),
    ("game", "findrandomactorfromref", &[1], false),
    ("game", "findclosestreferenceoftype", &[1, 2, 3, 4], false),
    ("game", "findrandomreferenceoftype", &[1, 2, 3, 4], false),
    ("game", "findclosestreferenceoftypefromref", &[2], false),
    ("game", "findclosestreferenceofanytypeinlist", &[1, 2, 3, 4], false),
    ("game", "findrandomreferenceofanytypeinlist", &[1, 2, 3, 4], false),
    ("game", "findclosestreferenceofanytypeinlistfromref", &[2], false),
];

fn param_count(params: &str) -> usize {
    params.split(", ").filter(|p| !p.trim().is_empty()).count()
}

fn fusion_fo76_params() -> HashMap<String, Vec<String>> {
    let mut lines = FUSION_FO76_TSV.lines();
    let head: Vec<_> = lines.next().unwrap_or_default().split('\t').collect();
    let column = |name: &str| head.iter().position(|h| *h == name).expect("fusion_fo76_functions.tsv column");
    let (function, params, implementation) = (column("function"), column("fo76_params"), column("impl"));
    lines
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .filter(|row| matches!(row.get(implementation), Some(&("native" | "papyrus" | "stub"))))
        .map(|row| {
            let types = row[params].split(", ").filter(|p| !p.is_empty()).map(|p| p.split(' ').next().unwrap_or_default().to_owned());
            (row[function].to_lowercase(), types.collect())
        })
        .collect()
}

fn neutral_literal(ty: &str) -> LiteralValue {
    match ty.to_lowercase().as_str() {
        "bool" => LiteralValue::Bool(false),
        "int" => LiteralValue::Int(0),
        "float" => LiteralValue::Float(0.0),
        "string" => LiteralValue::Str(String::new()),
        _ => LiteralValue::Null,
    }
}

/// Converted Starfield calls Fusion takes: `native`/`papyrus`/`stub` rows go to Fusion:Starfield, `fusion` rows to the
/// Fusion:FO76 function their note names, `fo4` rows with a changed signature stay FO4 calls minus the extra trailing arguments.
/// Functions nothing implements yet are dropped.
pub fn fusion_starfield_natives(parents: HashMap<String, String>) -> FusionNatives {
    let fo76 = fusion_fo76_params();
    let mut lines = FUSION_STARFIELD_TSV.lines();
    let head: Vec<_> = lines.next().unwrap_or_default().split('\t').collect();
    let column = |name: &str| head.iter().position(|h| *h == name).expect("fusion_starfield_functions.tsv column");
    let (script, function, kind, returns, params, fo4_signature, implementation, notes) = (
        column("script"),
        column("function"),
        column("kind"),
        column("sf_return"),
        column("sf_params"),
        column("fo4_signature"),
        column("impl"),
        column("notes"),
    );
    let mut natives = FusionNatives { parents, script: FUSION_STARFIELD_SCRIPT.to_owned(), ..Default::default() };
    for row in lines.map(|line| line.split('\t').collect::<Vec<_>>()) {
        let cell = |i: usize| row.get(i).copied().unwrap_or_default();
        let key = (cell(script).to_lowercase(), cell(function).to_lowercase());
        let arity = param_count(cell(params));
        // shortcut: a Starfield function nothing implements yet compiles as a no-op returning its type's neutral
        // value; it routes for real once FusionPapyrus gives its row an impl.
        let noop = || FusionRoute { script: None, function: String::new(), arity, pad: Vec::new(), noop: Some(neutral_literal(cell(returns))), ..Default::default() };
        let route = match cell(implementation) {
            "native" | "papyrus" | "stub" => None,
            "fusion" => {
                let Some(name) = cell(notes)
                    .split_once("Fusion:FO76.")
                    .map(|(_, rest)| rest.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or_default())
                else {
                    continue;
                };
                // Pending on the Fusion:FO76 side: no function to call yet.
                let Some(fo76_params) = fo76.get(&name.to_lowercase()) else {
                    natives.routes.insert(key.clone(), noop());
                    natives.functions.insert(key, arity);
                    continue;
                };
                // FO76 parameters past Starfield's get their neutral value.
                let pad = fo76_params.iter().skip(arity).map(|ty| neutral_literal(ty)).collect();
                Some(FusionRoute {
                    script: Some(FUSION_FO76_SCRIPT.to_owned()),
                    function: name.to_owned(),
                    arity: fo76_params.len().min(arity),
                    pad,
                    ..Default::default()
                })
            }
            "fo4" if cell(kind) == "changed" => {
                let signature = cell(fo4_signature);
                let inner = signature.split_once('(').and_then(|(_, rest)| rest.rsplit_once(')')).map_or("", |(p, _)| p);
                Some(FusionRoute { script: None, function: cell(function).to_owned(), arity: param_count(inner), ..Default::default() })
            }
            // FO4 has it unchanged: the call stays, and a dropped row of an aliased source type cannot shadow it.
            "fo4" => Some(FusionRoute { script: None, function: cell(function).to_owned(), arity, ..Default::default() }),
            "" | "pending" if cell(kind) == "missing" => Some(noop()),
            _ => continue,
        };
        if let Some(route) = route {
            natives.routes.insert(key.clone(), route);
        }
        natives.functions.insert(key, arity);
    }
    let scale = f64::from(conv_rules_starfield::translate::util::STARFIELD_METERS_TO_FO4_UNITS);
    natives.lengths = STARFIELD_LENGTHS
        .iter()
        .map(|&(script, function, args, result)| ((script.to_owned(), function.to_owned()), Lengths { args, result, scale }))
        .collect();
    for &(script, function, arity, returns) in STARFIELD_UPDATE_FUNCTIONS {
        let key = (script.to_owned(), function.to_owned());
        natives.routes.insert(key.clone(), FusionRoute { script: None, function: String::new(), arity, pad: Vec::new(), noop: Some(neutral_literal(returns)), ..Default::default() });
        natives.functions.insert(key, arity);
    }
    let reset = ("location".to_owned(), "forceresetwithactors".to_owned());
    natives.routes.insert(reset.clone(), FusionRoute { script: None, function: "Reset".to_owned(), ..Default::default() });
    natives.functions.insert(reset, 0);
    natives
}

/// (script, function, parameters, return type), lowercase: engine functions of Starfield updates newer than Fusion's
/// table that FO4 has nothing for.
const STARFIELD_UPDATE_FUNCTIONS: &[(&str, &str, usize, &str)] = &[
    ("game", "iscruisemodeactive", 0, "bool"),
    ("inputenablelayer", "enablecruisemode", 1, ""),
    ("inputenablelayer", "setcruisemoderequiresfartravel", 1, ""),
    ("objectreference", "isinspaceex", 1, "bool"),
    // shortcut: a workbench menu opened from dialogue stays shut; the bench itself still works.
    ("objectreference", "showcraftingmenu", 0, ""),
    ("objectreference", "onmapmarkerdiscovered", 0, ""),
];

/// The value of a read-only property whose getter only returns a literal.
fn constant_property(property: &papyrus_core::pex::PexPropertyPayload) -> Option<LiteralValue> {
    let getter = property.getter.as_ref().filter(|_| property.setter.is_none() && property.auto_var.is_empty())?;
    let [ret] = getter.instructions.as_slice() else { return None };
    let value = ret.args.first().filter(|_| ret.opcode == 0x1a)?;
    (value.value_type == 3).then(|| value.data.as_i64().map(LiteralValue::Int))?
}

pub use conv_rules_starfield::translate::records::STARFIELD_SCRIPT_NAMESPACE;

/// Starfield sources for the port: user scripts move into [`STARFIELD_SCRIPT_NAMESPACE`]; engine scripts (any native
/// function, or only a declaration) are not ported and resolve to FO4's script of that name or its nearest ancestor.
struct StarfieldSources {
    source: IndexMap<String, (String, PathBuf)>,
    options: DecompileOptions,
}

fn starfield_sources(raw: &IndexMap<String, (String, PathBuf)>, fo4: &IndexMap<String, Option<PathBuf>>) -> StarfieldSources {
    type Constants = Vec<(String, LiteralValue)>;
    let scripts: Vec<(String, String, String, bool, Vec<String>, Vec<(String, String)>, Constants)> = raw
        .iter()
        .collect::<Vec<_>>()
        .into_par_iter()
        .filter_map(|(key, (name, path))| {
            let pex = papyrus_core::pex::parse_pex_file(&path.to_string_lossy()).ok()?;
            let object = pex.objects.first()?;
            let functions = || object.states.iter().flat_map(|s| &s.functions);
            // Engine form types without functions are `Native Hidden` declarations; an empty user script only inherits.
            let hidden = pex.user_flags.iter().any(|f| f.name.eq_ignore_ascii_case("hidden") && f.index < 32 && object.user_flags & (1 << f.index) != 0);
            let engine = functions().any(|f| f.is_native)
                || (hidden && !key.contains(':') && functions().next().is_none() && object.properties.is_empty() && object.variables.is_empty());
            let declared = functions().map(|f| f.name.to_lowercase()).collect();
            let properties = object.properties.iter().map(|p| (p.name.to_lowercase(), p.ty.to_lowercase())).collect();
            let constants = object.properties.iter().filter(|_| engine).filter_map(|p| Some((p.name.to_lowercase(), constant_property(p)?))).collect();
            Some((key.clone(), name.clone(), script_patches::key(&object.parent), engine, declared, properties, constants))
        })
        .collect();
    let user: HashSet<String> = scripts.iter().filter(|s| !s.3).map(|s| s.0.clone()).collect();
    let prefix = STARFIELD_SCRIPT_NAMESPACE.to_lowercase();
    let namespaced = |key: &str| if user.contains(key) { format!("{prefix}:{key}") } else { key.to_owned() };
    let mut parents = HashMap::new();
    for (key, _, parent, ..) in scripts.iter().filter(|s| !s.2.is_empty()) {
        parents.insert(key.clone(), parent.clone());
        parents.insert(namespaced(key), namespaced(parent));
    }
    let names: HashMap<_, _> = scripts.iter().map(|s| (s.0.as_str(), s.1.as_str())).collect();
    let mut type_aliases = HashMap::new();
    for (key, ..) in scripts.iter().filter(|s| s.3 && !fo4.contains_key(&s.0)) {
        let mut ancestor = parents.get(key);
        while let Some(current) = ancestor.filter(|a| !fo4.contains_key(*a)) {
            ancestor = parents.get(current);
        }
        let target = match key.as_str() {
            // SpaceshipReference redeclares the Actor API on top of ObjectReference; as an Actor those calls compile and act on FO4's natives.
            "spaceshipreference" => "Actor",
            _ => ancestor.map_or("Form", |a| names.get(a.as_str()).copied().unwrap_or(a)),
        };
        type_aliases.insert(key.clone(), target.to_owned());
    }
    let declared = scripts
        .iter()
        .filter(|s| user.contains(&s.0))
        .flat_map(|(key, _, _, _, functions, ..)| functions.iter().flat_map(|f| [(key.clone(), f.clone()), (namespaced(key), f.clone())]))
        .collect();
    let properties = scripts
        .iter()
        .filter(|s| user.contains(&s.0))
        .flat_map(|(key, _, _, _, _, properties, _)| {
            properties.iter().flat_map(|(p, ty)| [((key.clone(), p.clone()), ty.clone()), ((namespaced(key), p.clone()), ty.clone())])
        })
        .collect();
    let user_properties: HashSet<&str> = scripts.iter().filter(|s| !s.3).flat_map(|s| s.5.iter().map(|(p, _)| p.as_str())).collect();
    let constants = scripts.iter().flat_map(|s| &s.6).filter(|(p, _)| !user_properties.contains(p.as_str())).cloned().collect();
    let source = raw
        .iter()
        .filter(|(key, _)| user.contains(*key))
        .map(|(key, (name, path))| (namespaced(key), (format!("{STARFIELD_SCRIPT_NAMESPACE}:{name}"), path.clone())))
        .collect();
    let options = DecompileOptions {
        type_aliases,
        drop_script_const: true,
        skip_internal_functions: true,
        fusion_fo76: Some(Arc::new(FusionNatives { declared, properties, constants, ..fusion_starfield_natives(parents) })),
        starfield_events: true,
        script_namespace: Some(Arc::new(ScriptNamespace { prefix: STARFIELD_SCRIPT_NAMESPACE.to_owned(), scripts: user })),
        ..Default::default()
    };
    StarfieldSources { source, options }
}

/// FusionPapyrus's `Scripts/Source/User` (holds `Fusion/FO76.psc`) for the first ancestor of `start` with
/// `mods/fusion-papyrus-fo4[-private]`: converted FO76 scripts call Fusion:FO76, so it is a compile import root.
pub fn fusion_papyrus_import_root(start: &Path) -> Option<PathBuf> {
    start.ancestors().find_map(|parent| {
        ["fusion-papyrus-fo4", "fusion-papyrus-fo4"]
            .into_iter()
            .map(|dir| parent.join("mods").join(dir).join("Scripts/Source/User"))
            .find(|root| source_vfs::is_file(&root.join("Fusion/FO76.psc")))
    })
}

pub fn install_addition(root: &Path, name: &str, path: &Path) -> Result<(), ConversionError> {
    let source = read_text(path)?;
    let declared = script_patches::declaration(&source)
        .ok_or_else(|| ConversionError::InvalidData(format!("{} has no Scriptname declaration", path.display())))?;
    if script_patches::key(&declared) != script_patches::key(name) {
        return Err(ConversionError::InvalidData(format!(
            "{} declares {declared}, expected {name}",
            path.display()
        )));
    }
    write_text(
        &root
            .join("Scripts/Source/User")
            .join(relative_path(name, "psc")),
        &source,
    )
}

fn write_text(path: &Path, source: &str) -> Result<(), ConversionError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(ConversionError::external)?;
    }
    #[cfg(windows)]
    let source = source.replace('\n', "\r\n");
    fs::write(path, source.as_bytes()).map_err(ConversionError::external)
}

fn read_text(path: &Path) -> Result<String, ConversionError> {
    source_vfs::read_to_string(path)
        .map(|s| s.replace("\r\n", "\n").replace('\r', "\n")).map_err(ConversionError::external)
}

fn fo76_options(fusion: &Arc<FusionNatives>) -> DecompileOptions {
    DecompileOptions {
        type_aliases: FO76_TYPE_ALIASES.into_iter().map(|(a, b)| (a.to_owned(), b.to_owned())).collect(),
        drop_script_const: true,
        skip_internal_functions: true,
        fo4_api_compat: true,
        fusion_fo76: Some(fusion.clone()),
        ..Default::default()
    }
}

/// How a pair's scripts are ported.
enum Porter {
    Decompile(DecompileOptions),
    ToStarfield(Box<Port>),
}

impl Porter {
    fn source(&self, name: &str, path: &Path) -> Result<String, ConversionError> {
        match self {
            Porter::Decompile(options) => port_source(name, path, options),
            Porter::ToStarfield(port) => Ok(port.port(&papyrus_core::pex::parse_pex_file(&path.to_string_lossy())?)?.1),
        }
    }
}

/// The ids the DLC merge moved, from its `source_id_map.json`.
pub(crate) fn moved_ids(output_root: &Path) -> Result<MovedIds, ConversionError> {
    let path = output_root.join("debug/source_id_map.json");
    if !source_vfs::is_file(&path) {
        return Ok(MovedIds::new());
    }
    #[derive(Deserialize)]
    struct SourceIdMap {
        plugins: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    }
    let map: SourceIdMap = serde_json::from_str(&read_text(&path)?).map_err(ConversionError::external)?;
    let id = |text: &str| u32::from_str_radix(text, 16).map_err(ConversionError::external);
    map.plugins.into_iter().map(|(plugin, ids)| Ok((plugin, ids.iter().map(|(from, to)| Ok((id(from)?, id(to)?))).collect::<Result<_, ConversionError>>()?))).collect()
}

/// The port of Fallout 4's scripts to Starfield; `source` keeps the user scripts, under their new names.
fn fo4_to_starfield(source: &mut IndexMap<String, (String, PathBuf)>, output_plugin: &str, output_root: &Path) -> Result<Port, ConversionError> {
    let pex: Vec<_> = source.values().collect::<Vec<_>>().into_par_iter().filter_map(|(_, path)| papyrus_core::pex::parse_pex_file(&path.to_string_lossy()).ok()).collect();
    let port = Port::new(&pex, output_plugin, &moved_ids(output_root)?);
    *source = source
        .drain(..)
        .filter(|(key, _)| port.is_user(key))
        .map(|(key, (name, path))| (format!("{}:{key}", scripts::NAMESPACE.to_lowercase()), (format!("{}:{name}", scripts::NAMESPACE), path)))
        .collect();
    Ok(port)
}

fn port_source(name: &str, path: &Path, options: &DecompileOptions) -> Result<String, ConversionError> {
    let pex = papyrus_core::pex::parse_pex_file(&path.to_string_lossy())?;
    let ast = papyrus_core::decompiler::decompile(&pex, options)?;
    let mut source = papyrus_core::emitter::emit_script(&ast);
    if options.starfield_events {
        for (starfield, fo4) in STARFIELD_MENUS {
            source = source.replace(starfield, fo4);
        }
    }
    script_patches::augment(name, &source)
}

fn port_one(
    ctx: &PhaseCtx<'_>,
    name: &str,
    path: &Path,
    patch: Option<&PatchEntry>,
    porter: &Porter,
) -> Option<Resolution> {
    let result = porter.source(name, path);
    let mut source = match result {
        Ok(source) => source,
        Err(error) => {
            clean(ctx, name);
            return Some(Resolution::new(name, "decompile_failed", None, error));
        }
    };
    if let Some(patch) = patch {
        source = match script_patches::merge(&source, &patch.source) {
            Ok(source) => source,
            Err(error) => return Some(Resolution::new(name, "decompile_failed", None, error)),
        };
        log(
            ctx,
            LogLevel::Info,
            format!("[Scripts] merged fix-folder method patch into {name}"),
        );
    } else if !source
        .lines()
        .any(|line| line.trim_start().to_lowercase().starts_with("event "))
    {
        log(
            ctx,
            LogLevel::Warn,
            format!(
                "[Scripts] {name} decompiled with no logic (FO76 server-side stub, or a declaration-only script); add an original {} to conversion/script_patches/ to implement it",
                relative_path(name, "psc").display()
            ),
        );
    }
    write_text(
        &ctx.mod_path
            .join("Scripts/Source/User")
            .join(relative_path(name, "psc")),
        &source,
    )
    .err()
    .map(|error| Resolution::new(name, "decompile_failed", None, error))
}

fn compile_one(root: &Path, name: &str, game: papyrus_core::profile::Game, imports: &[String], flags: Option<&str>) -> Resolution {
    let psc = root
        .join("Scripts/Source/User")
        .join(relative_path(name, "psc"));
    let output = root.join("data/Scripts").join(relative_path(name, "pex"));
    let result = (|| -> Result<_, ConversionError> {
        if source_vfs::is_file(&output) {
            fs::remove_file(&output)
                .map_err(|e| format!("could not remove stale output {}: {e}", output.display()))?;
        }
        if !source_vfs::is_file(&psc) {
            return Err(ConversionError::Missing(format!("missing source {}", psc.display())));
        }
        let source = read_text(&psc)?;
        let compiled = papyrus_core::compiler::compile_source_with_path(
            &source,
            imports,
            game,
            flags,
            Some(&psc.to_string_lossy()),
        );
        let Some(bytes) = compiled.pex_bytes.filter(|_| compiled.ok) else {
            let messages: Vec<_> = compiled
                .diagnostics
                .iter()
                .take(3)
                .map(|d| format!("{}:{}: {}", d.line, d.col, d.message))
                .collect();
            return Err(ConversionError::InvalidData(if messages.is_empty() {
                "native compiler returned no output".to_owned()
            } else {
                messages.join("; ")
            }));
        };
        fs::create_dir_all(output.parent().unwrap()).map_err(|e| e.to_string())?;
        fs::write(&output, bytes).map_err(ConversionError::from)
    })();
    match result {
        Ok(()) => Resolution::new(name, "compiled", Some(output), ""),
        Err(e) => Resolution::new(name, "compile_failed", None, e),
    }
}

fn extra_import_roots(ctx: &PhaseCtx<'_>) -> Vec<PathBuf> {
    ctx.params
        .get("extra_import_roots")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(PathBuf::from)
        .collect()
}

/// `extra_import_roots` is the caller's decision (companion headers only for fo76 to fo4).
pub struct ExeCompile<'a> {
    pub mod_path: &'a Path,
    pub target_data_dir: Option<&'a Path>,
    pub target_game: &'a str,
    pub extra_import_roots: &'a [PathBuf],
    pub cancel: &'a AtomicBool,
    pub log: &'a (dyn Fn(LogLevel, String) + Sync),
}

fn compiler_command(ctx: &ExeCompile<'_>, name: Option<&str>) -> Result<Command, ConversionError> {
    let data = ctx
        .target_data_dir
        .ok_or(ConversionError::InvalidData("target data dir not configured".into()))?;
    let profile = mk_core::game_profiles::get_profile(ctx.target_game);
    let dir = profile
        .and_then(|p| p.papyrus_compiler_dir)
        .ok_or(ConversionError::InvalidData("target game has no Papyrus compiler".into()))?;
    let compiler = data
        .parent()
        .unwrap_or(data)
        .join(dir)
        .join("PapyrusCompiler.exe");
    if !source_vfs::is_file(&compiler) {
        return Err((compiler.to_string_lossy().into_owned()).into());
    }
    let source = ctx.mod_path.join("Scripts/Source/User");
    let output = ctx.mod_path.join("data/Scripts");
    let mut imports = vec![source.clone()];
    imports.extend(ctx.extra_import_roots.iter().cloned());
    // F4SE's script classes (Form, ActorBase ...) ship as loose .pex only, so their headers go ahead of Source/Base.
    if let Ok(Some(headers)) = papyrus_core::corpus::install_headers_root(ctx.target_game, &data.join("Scripts")) {
        imports.push(headers);
    }
    for path in [
        data.join("Scripts/Source/User"),
        data.join("Scripts/Source/Base"),
    ] {
        if source_vfs::is_dir(&path) {
            imports.push(path);
        }
    }
    let flags_name = profile.and_then(|p| p.papyrus_flags);
    let mut command = Command::new(compiler);
    command.current_dir(&source);
    if let Some(name) = name {
        command.arg(relative_path(name, "").to_string_lossy().replace('\\', "/"));
    } else {
        command.arg(&source).arg("-all");
    }
    command.arg(format!(
        "-import={}",
        imports
            .iter()
            .map(|p| p.to_string_lossy())
            .collect::<Vec<_>>()
            .join(";")
    ));
    command.arg(format!("-output={}", output.display()));
    command.arg("-quiet");
    if let Some(name) = flags_name {
        let path = data.join("Scripts/Source/Base").join(name);
        let value = if source_vfs::is_file(&path) { path.to_string_lossy().into_owned() } else { name.to_owned() };
        command.arg(format!("-flags={value}"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    Ok(command)
}

fn execute_compiler(
    mut command: Command,
    seconds: u64,
    cancel: &AtomicBool,
) -> Result<(bool, String), ConversionError> {
    let mut output = tempfile::tempfile().map_err(ConversionError::external)?;
    command.stdout(Stdio::from(output.try_clone().map_err(ConversionError::external)?));
    command.stderr(Stdio::from(output.try_clone().map_err(ConversionError::external)?));
    let mut child = command.spawn().map_err(ConversionError::external)?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => return Err(error.into()),
        }
        if cancel.load(Ordering::Relaxed) || started.elapsed().as_secs() >= seconds {
            let _ = child.kill();
            let _ = child.wait();
            return Err(if cancel.load(Ordering::Relaxed) {
                ConversionError::Cancelled
            } else {
                ConversionError::CompileTimeout
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    output.rewind().map_err(ConversionError::external)?;
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes).map_err(ConversionError::external)?;
    Ok((
        status.success(),
        String::from_utf8_lossy(&bytes)
            .replace("\r\n", "\n")
            .trim()
            .to_owned(),
    ))
}

pub fn compile_exe_one(ctx: &ExeCompile<'_>, name: &str) -> Resolution {
    let command = match compiler_command(ctx, Some(name)) {
        Ok(pair) => pair,
        Err(error) => return Resolution::new(name, "compiler_unavailable", None, error),
    };
    let output = ctx
        .mod_path
        .join("data/Scripts")
        .join(relative_path(name, "pex"));
    if let Err(error) = fs::create_dir_all(output.parent().unwrap()) {
        return Resolution::new(name, "compile_failed", None, error.to_string());
    }
    if source_vfs::is_file(&output) {
        if let Err(error) = fs::remove_file(&output) {
            return Resolution::new(
                name,
                "compile_failed",
                None,
                format!(
                    "could not remove stale output {}: {error}",
                    output.display()
                ),
            );
        }
    }
    match execute_compiler(command, 60, ctx.cancel) {
        Ok((true, _)) if source_vfs::is_file(&output) => Resolution::new(name, "compiled", Some(output), ""),
        Ok((_, message)) => Resolution::new(
            name,
            "compile_failed",
            None,
            message.lines().last().unwrap_or("no output").to_owned(),
        ),
        Err(error) if matches!(error, ConversionError::CompileTimeout) => {
            Resolution::new(name, "compile_timeout", None, error)
        }
        Err(error) => Resolution::new(name, "compiler_unavailable", None, error),
    }
}

pub fn compile_exe_batch(ctx: &ExeCompile<'_>, names: &[String]) -> Vec<Resolution> {
    let command = match compiler_command(ctx, None) {
        Ok(pair) => pair,
        Err(error) => {
            return names
                .iter()
                .map(|name| Resolution::new(name, "compiler_unavailable", None, &error))
                .collect();
        }
    };
    let output = ctx.mod_path.join("data/Scripts");
    if let Err(error) = fs::create_dir_all(&output) {
        return names
            .iter()
            .map(|name| Resolution::new(name, "compile_failed", None, error.to_string()))
            .collect();
    }
    let mut errors = HashMap::new();
    for name in names {
        let path = output.join(relative_path(name, "pex"));
        if source_vfs::is_file(&path) {
            if let Err(error) = fs::remove_file(&path) {
                errors.insert(
                    script_patches::key(name),
                    format!("could not remove stale output {}: {error}", path.display()),
                );
            }
        }
    }
    let execution = execute_compiler(command, 1800 + names.len() as u64 * 2, ctx.cancel);
    if let Err(error) = execution {
        return names
            .iter()
            .map(|name| {
                Resolution::new(
                    name,
                    if matches!(error, ConversionError::CompileTimeout) {
                        "compile_timeout"
                    } else {
                        "compiler_unavailable"
                    },
                    None,
                    &error,
                )
            })
            .collect();
    }
    for line in execution
        .unwrap()
        .1
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        (ctx.log)(LogLevel::Info, format!("[compile] {}", line.trim_end()));
    }
    names
        .iter()
        .map(|name| {
            let path = output.join(relative_path(name, "pex"));
            if let Some(error) = errors.get(&script_patches::key(name)) {
                Resolution::new(name, "compile_failed", None, error)
            } else if source_vfs::is_file(&path) {
                Resolution::new(name, "compiled", Some(path), "")
            } else {
                Resolution::new(
                    name,
                    "compile_failed",
                    None,
                    "no output (see batch compile log)",
                )
            }
        })
        .collect()
}

pub fn assert_healthy(resolutions: impl IntoIterator<Item = Resolution>) -> Result<(), ConversionError> {
    let resolutions: Vec<_> = resolutions.into_iter().collect();
    let unavailable: Vec<_> = resolutions
        .iter()
        .filter(|r| r.status == "compiler_unavailable")
        .collect();
    if let Some(first) = unavailable.first() {
        let detail = if first.message.is_empty() {
            &first.status
        } else {
            &first.message
        };
        return Err(ConversionError::InvalidData(format!(
            "Papyrus toolchain unavailable: {detail}. {} script(s) could not be compiled because the compiler itself could not run. Aborting instead of shipping a plugin with its script bindings stripped.",
            unavailable.len()
        )));
    }
    let attempted = resolutions.iter().filter(|r| r.status != "target").count();
    if attempted > 10 && !resolutions.iter().any(|r| r.status == "compiled") {
        return Err(ConversionError::InvalidData(format!(
            "Papyrus compilation produced no output: 0 of {attempted} script(s) compiled. Aborting instead of shipping a plugin with its script bindings stripped."
        )));
    }
    Ok(())
}

fn assert_delivered(
    patches: &IndexMap<String, PatchEntry>,
    resolutions: &IndexMap<String, Resolution>,
) -> Result<(), ConversionError> {
    let mut failures = Vec::new();
    for (key, entry) in patches {
        if !entry.patch.functional() {
            continue;
        }
        match resolutions.get(key) {
            None if entry.patch.pts_only => {}
            None => failures.push(format!(
                "{}: not selected for script conversion",
                entry.name
            )),
            Some(r) if r.status != "compiled" || r.pex_path.is_none() => failures.push(format!(
                "{}: {}{}",
                entry.name,
                r.status,
                if r.message.is_empty() {
                    String::new()
                } else {
                    format!(": {}", r.message)
                }
            )),
            _ => {}
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(ConversionError::InvalidData(format!(
            "functional Papyrus patch delivery failed for {} script(s): {}",
            failures.len(),
            failures.into_iter().take(10).collect::<Vec<_>>().join("; ")
        )))
    }
}

#[derive(Serialize)]
struct Measurements {
    #[serde(skip)]
    started: Instant,
    events: Vec<Value>,
}
impl Measurements {
    fn record(&mut self, name: &str, start: Instant, fields: Value) {
        let mut value = json!({"name":name,"elapsed_seconds":start.elapsed().as_secs_f64(),"offset_seconds":start.saturating_duration_since(self.started).as_secs_f64(),"scope":"detail","parent":"Convert Scripts"});
        value
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        self.events.push(value);
    }
}

pub struct ConvertScriptsPhase;
impl Phase for ConvertScriptsPhase {
    fn name(&self) -> &'static str {
        PHASE
    }
    fn requires_source_plugin(&self) -> bool {
        false
    }
    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        if !converts_scripts(ctx.run.source, ctx.run.target) {
            return Err(PhaseError::BadParams(SCRIPT_PAIRS.to_owned()));
        }
        ctx.check_cancel()?;
        run(ctx).map_err(|error| {
            if matches!(error, ConversionError::Cancelled) {
                PhaseError::Cancelled
            } else {
                PhaseError::Internal(error.to_string())
            }
        })
    }
}

fn run(ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, ConversionError> {
    let started = Instant::now();
    let resources = ctx
        .params
        .get("resources_root")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or(ConversionError::Missing("missing resources_root".into()))?;
    let bundled = ctx
        .params
        .get("bundled_corpus_root")
        .and_then(Value::as_str)
        .map(PathBuf::from);
    let output_root = ctx
        .params
        .get("output_root")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| ctx.mod_path.to_owned());
    let diagnostics = ctx
        .params
        .get("diagnostics_root")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| ctx.mod_path.to_owned());
    let source_root = ctx
        .params
        .get("source_data_dir")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let extras: Vec<PathBuf> = ctx
        .params
        .get("additional_source_asset_roots")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(PathBuf::from)
        .collect();
    let mut measurements = Measurements {
        started,
        events: Vec::new(),
    };
    let begin = Instant::now();
    let inspection = inspect(ctx)?;
    let reference_count = inspection.references.len();
    log(
        ctx,
        LogLevel::Info,
        format!(
            "[Scripts] discovered {reference_count} Papyrus script reference(s) across {} record(s)",
            inspection.state.candidate_count()
        ),
    );
    for warning in &inspection.warnings {
        log(ctx, LogLevel::Warn, warning);
    }
    measurements.record("convert_scripts_collect_references",begin,json!({"references":reference_count,"candidate_records":inspection.state.candidate_count()}));
    let begin = Instant::now();
    let (target, authoritative) = target_indexes(ctx);
    measurements.record(
        "convert_scripts_target_index",
        begin,
        json!({"entries":target.len(),"authoritative_entries":authoritative.len()}),
    );
    let begin = Instant::now();
    let roots = source_roots(source_root.as_deref(), &extras);
    let starfield = ctx.run.source == Game::Starfield;
    let mut source = pex_index(&roots);
    let mut porter = None;
    if starfield {
        let sources = starfield_sources(&source, &authoritative);
        source = sources.source;
        porter = Some(Porter::Decompile(sources.options));
    }
    let to_starfield = ctx.run.target == Game::Starfield;
    if to_starfield {
        let port = fo4_to_starfield(&mut source, &ctx.run.config.output_plugin_name, ctx.mod_path)?;
        porter = Some(Porter::ToStarfield(Box::new(port)));
    }
    measurements.record(
        "convert_scripts_source_index",
        begin,
        json!({"roots":roots.len(),"entries":source.len()}),
    );
    let begin = Instant::now();
    let mut patches = patches(&resources.join("script_patches"))?;
    // One patch tree serves both pairs: Starfield ports are keyed under their namespace folder, everything else is FO76's.
    let starfield_prefix = format!("{}:", STARFIELD_SCRIPT_NAMESPACE.to_lowercase());
    patches.retain(|key, _| !to_starfield && key.starts_with(&starfield_prefix) == starfield);
    let addition_names = script_patches::additions(ctx.run.source.as_str(), ctx.run.target.as_str());
    let additions: HashMap<_, _> = addition_names
        .iter()
        .map(|n| {
            (
                script_patches::key(n),
                (
                    n,
                    resources
                        .join("script_additions/fo76_fo4")
                        .join(relative_path(n, "psc")),
                ),
            )
        })
        .collect();
    measurements.record("convert_scripts_patch_addition_discovery",begin,json!({"additions":additions.values().filter(|x| source_vfs::is_file(&x.1)).count(),"patches":patches.len()}));
    let begin = Instant::now();
    let mut names: IndexMap<_, _> = inspection
        .references
        .iter()
        .map(|r| (script_patches::key(&r.script_name), r.script_name.clone()))
        .collect();
    for (key, (name, _)) in &source {
        if !skipped(ctx.run.source, key) {
            names.entry(key.clone()).or_insert_with(|| name.clone());
        }
    }
    log(
        ctx,
        LogLevel::Info,
        format!(
            "[Scripts] including all {} indexed source script(s)",
            source.len()
        ),
    );
    let porter = match porter {
        Some(porter) => porter,
        None => {
            select_dependencies(&mut names);
            Porter::Decompile(fo76_options(&Arc::new(FusionNatives {
                functions: fusion_fo76_functions(),
                parents: ancestor_closure(ctx, &mut names, &source, &authoritative),
                ..Default::default()
            })))
        }
    };
    let mut ordered = names.values().cloned().collect::<Vec<_>>();
    ordered.sort_by_key(|n| n.to_lowercase());
    let mut resolutions = IndexMap::new();
    let mut port_names = Vec::new();
    let mut compile_names = Vec::new();
    if let Porter::ToStarfield(port) = &porter {
        for (name, source) in port.own() {
            write_text(&ctx.mod_path.join("Scripts/Source/User").join(relative_path(name, "psc")), source)?;
            compile_names.push(name.to_owned());
        }
    }
    for name in ordered {
        let key = script_patches::key(&name);
        if let Some((addition, path)) = additions.get(&key) {
            if !source_vfs::is_file(&path) {
                resolutions.insert(
                    key,
                    Resolution::new(
                        &name,
                        "addition_missing",
                        None,
                        format!(
                            "required pair-scoped source artifact not found: {}",
                            path.display()
                        ),
                    ),
                );
            } else if let Err(error) = install_addition(ctx.mod_path, addition, path) {
                resolutions.insert(
                    key,
                    Resolution::new(
                        addition,
                        "addition_install_failed",
                        None,
                        format!("could not install full-script addition: {error}"),
                    ),
                );
            } else {
                compile_names.push(addition.to_string());
                log(
                    ctx,
                    LogLevel::Info,
                    format!("[Scripts] installed target-only full script {addition}"),
                );
            }
        } else if skipped(ctx.run.source, &key) {
            clean(ctx, &name);
            resolutions.insert(key,Resolution::new(&name,"unsupported",None,"FO76 creature specialization has no target PEX; do not replace the FO4/DLC script layer"));
        } else if let Some(path) = authoritative.get(&key) {
            clean(ctx, &name);
            resolutions.insert(key, Resolution::new(&name, "target", path.clone(), ""));
        } else if source.contains_key(&key) {
            port_names.push(name);
        } else if let Some(path) = target.get(&key) {
            clean(ctx, &name);
            resolutions.insert(key, Resolution::new(&name, "target", path.clone(), ""));
        } else {
            clean(ctx, &name);
            resolutions.insert(key, Resolution::new(&name, "source_missing", None, ""));
        }
    }
    measurements.record("convert_scripts_resolution",begin,json!({"requested":names.len(),"source":port_names.len(),"additions":compile_names.len(),"resolved":resolutions.len()}));
    let requested_workers = ctx
        .params
        .get("workers")
        .and_then(Value::as_u64)
        .unwrap_or(1) as usize;
    let workers = requested_workers.max(1).min(port_names.len().max(1));
    let begin = Instant::now();
    log(
        ctx,
        LogLevel::Info,
        format!(
            "[Scripts] porting {} source script(s) with {workers} worker(s)",
            port_names.len()
        ),
    );
    let results = crate::worker_pool::install(Some(workers), || {
        port_names
            .par_iter()
            .map(|name| {
                if ctx.cancel.load(Ordering::Relaxed) {
                    return Err(ConversionError::Cancelled);
                }
                let key = script_patches::key(name);
                Ok((
                    name.clone(),
                    port_one(ctx, name, &source[&key].1, patches.get(&key), &porter),
                ))
            })
            .collect::<Result<Vec<_>, ConversionError>>()
    }).map_err(ConversionError::external)??;
    for (name, result) in results {
        if let Some(result) = result {
            resolutions.insert(script_patches::key(&name), result);
        } else {
            compile_names.push(name);
        }
    }
    measurements.record(
        "convert_scripts_decompile_port",
        begin,
        json!({"source":port_names.len(),"compile_candidates":compile_names.len()}),
    );
    let begin = Instant::now();
    let selector = ctx
        .params
        .get("compiler")
        .and_then(Value::as_str)
        .filter(|_| !to_starfield)
        .unwrap_or("native");
    let exe_roots = extra_import_roots(ctx);
    let exe_log = |level, message: String| log(ctx, level, message);
    let exe = ExeCompile {
        mod_path: ctx.mod_path,
        target_data_dir: ctx.target_data_dir,
        target_game: "fo4",
        extra_import_roots: &exe_roots,
        cancel: ctx.cancel,
        log: &exe_log,
    };
    let results = if compile_names.is_empty() {
        Vec::new()
    } else if selector == "exe-batch" {
        compile_exe_batch(&exe, &compile_names)
    } else if selector != "native" {
        crate::worker_pool::install(Some(workers), || {
            compile_names
                .par_iter()
                .map(|name| compile_exe_one(&exe, name))
                .collect()
        }).map_err(ConversionError::external)?
    } else {
        let headers = if to_starfield {
            // The bundled declarations are complete, and what the port was checked against.
            let flags_file = bundled.as_deref().and_then(papyrus_core::corpus::bundled_flags_file);
            crate::script_headers::HeaderPreparation { import_roots: bundled.iter().cloned().collect(), flags_file, ..Default::default() }
        } else { crate::script_headers::prepare_headers(
            ctx.target_extracted_dir,
            ctx.target_data_dir,
            &output_root,
            bundled.as_deref(),
            ctx.run.target_assets.as_deref(),
            "fo4",
        )? };
        for (level, message) in &headers.logs {
            log(
                ctx,
                if level == "WARN" {
                    LogLevel::Warn
                } else {
                    LogLevel::Info
                },
                message,
            );
        }
        if headers.import_roots.is_empty() {
            compile_names.iter().map(|name| Resolution::new(name,"compiler_unavailable",None,"no Fallout 4 script corpus found in the game's loose scripts or its archives; the Papyrus type universe is built from those .pex")).collect()
        } else {
            let imports = dedupe_paths(
                std::iter::once(ctx.mod_path.join("Scripts/Source/User"))
                    .chain(headers.import_roots)
                    .chain(extra_import_roots(ctx)),
            )
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
            let flags = headers
                .flags_file
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Institute_Papyrus_Flags.flg".to_owned());
            log(
                ctx,
                LogLevel::Info,
                format!(
                    "[Scripts] native-compiling {} script(s)",
                    compile_names.len()
                ),
            );
            let game = if to_starfield { papyrus_core::profile::Game::Starfield } else { papyrus_core::profile::Game::Fo4 };
            crate::worker_pool::install(Some(workers), || {
                compile_names
                    .par_iter()
                    .map(|name| {
                        if ctx.cancel.load(Ordering::Relaxed) {
                            return Err(ConversionError::Cancelled);
                        }
                        Ok(compile_one(ctx.mod_path, name, game, &imports, Some(&flags)))
                    })
                    .collect::<Result<Vec<_>, ConversionError>>()
            }).map_err(ConversionError::external)??
        }
    };
    if ctx.cancel.load(Ordering::Relaxed) {
        return Err(ConversionError::Cancelled);
    }
    for mut result in results {
        let name = &result.script_name;
        if let Some(entry) = patches
            .get(&script_patches::key(name))
            .filter(|entry| entry.patch.functional())
        {
            if result.status == "compiled" {
                let path = result.pex_path.as_ref().unwrap();
                let validate = papyrus_core::pex::parse_pex_file(&path.to_string_lossy()).map_err(ConversionError::external)
                    .and_then(|pex| script_patches::validate_compiled(&entry.patch, &pex));
                if let Err(error) = validate {
                    result.status = "patch_delivery_failed".to_owned();
                    result.message = error.to_string();
                }
            }
        }
        resolutions.insert(script_patches::key(&result.script_name), result);
    }
    measurements.record(
        "convert_scripts_compile",
        begin,
        json!({"candidates":compile_names.len()}),
    );
    let begin = Instant::now();
    assert_healthy(resolutions.values().cloned())?;
    assert_delivered(&patches, &resolutions)?;
    for result in resolutions.values().filter(|r| {
        matches!(
            r.status.as_str(),
            "compile_failed"
                | "compile_timeout"
                | "compiler_unavailable"
                | "addition_install_failed"
                | "addition_missing"
        )
    }) {
        clean(ctx, &result.script_name);
    }
    let evidence = resolutions
        .iter()
        .map(|(key, r)| ScriptResolutionEvidence {
            script_key: key.clone(),
            script_name: r.script_name.clone(),
            status: r.status.clone(),
            pex_path: r
                .pex_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
        })
        .collect();
    let reconciled = script_references::reconcile_script_references(
        &inspection.state,
        evidence,
        |id, subrecords| set_subrecords(ctx.run.target_handle_id, id, subrecords),
    );
    let reconciled = match reconciled {
        Ok(result) => result,
        Err(error) => {
            ctx.run.script_reference_state = Some(inspection.state);
            return Err((error).into());
        }
    };
    for failure in &reconciled.parse_failures {
        resolutions.insert(
            failure.script_key.clone(),
            Resolution::new(
                &failure.script_name,
                "parse_failed",
                Some(PathBuf::from(&failure.pex_path)),
                &failure.message,
            ),
        );
    }
    for note in &reconciled.unreached_reward_notes {
        log(ctx, LogLevel::Warn, format!("[Scripts] {note}"));
    }
    for note in reconciled.vmad_notes.iter().take(75) {
        log(ctx, LogLevel::Warn, format!("[Scripts] VMAD {note}"));
    }
    if reconciled.vmad_notes.len() > 75 {
        log(
            ctx,
            LogLevel::Warn,
            format!(
                "[Scripts] suppressed {} additional VMAD change logs; the full list is in script_port_report.json",
                reconciled.vmad_notes.len() - 75
            ),
        );
    }
    for note in reconciled.invalid_condition_notes.iter().take(75) {
        log(
            ctx,
            LogLevel::Warn,
            format!("[Scripts] target script variable missing; stripped {note}"),
        );
    }
    if reconciled.invalid_condition_notes.len() > 75 {
        log(
            ctx,
            LogLevel::Warn,
            format!(
                "[Scripts] suppressed {} additional missing-variable logs",
                reconciled.invalid_condition_notes.len() - 75
            ),
        );
    }
    let failed = resolutions.values().filter(|r| !r.ok()).count();
    for r in resolutions.values().filter(|r| !r.ok()).take(75) {
        log(
            ctx,
            LogLevel::Warn,
            format!(
                "[Scripts] {} for {}{}",
                r.status,
                r.script_name,
                if r.message.is_empty() {
                    String::new()
                } else {
                    format!(": {}", r.message)
                }
            ),
        );
    }
    if failed > 75 {
        log(
            ctx,
            LogLevel::Warn,
            format!(
                "[Scripts] suppressed {} additional script failure logs",
                failed - 75
            ),
        );
    }
    let compiled = resolutions
        .values()
        .filter(|r| r.status == "compiled")
        .count();
    let target = resolutions
        .values()
        .filter(|r| r.status == "target")
        .count();
    measurements.record("convert_scripts_reconciliation",begin,json!({"failed":failed,"invalid_conditions":reconciled.invalid_condition_count,"changed_records":reconciled.changed_records,"pex_member_requests":reconciled.pex_member_requests,"pex_member_distinct_paths":reconciled.pex_member_distinct_paths,"pex_member_cache_hits":reconciled.pex_member_cache_hits}));
    let begin = Instant::now();
    let mut ordered: Vec<_> = resolutions.values().collect();
    ordered.sort_by_key(|r| r.script_name.to_lowercase());
    let report = json!({"scripts":ordered,"invalid_conditions":reconciled.invalid_condition_notes,"stripped_conditions":reconciled.stripped_conditions,"stripped_vmad":reconciled.stripped_vmad,"changed_records":reconciled.changed_records,"vmad_changes":reconciled.vmad_notes});
    fs::create_dir_all(&diagnostics).map_err(ConversionError::external)?;
    write_text(
        &diagnostics.join("script_port_report.json"),
        &serde_json::to_string_pretty(&report).map_err(ConversionError::external)?,
    )?;
    measurements.record("convert_scripts_report", begin, json!({}));
    measurements.record("convert_scripts", started, json!({"references":reference_count,"scripts":resolutions.len(),"compiled":compiled,"failed":failed,"stripped_conditions":reconciled.stripped_conditions,"stripped_vmad":reconciled.stripped_vmad}));
    write_text(
        &diagnostics.join("script_port_timing.json"),
        &serde_json::to_string_pretty(&measurements).map_err(ConversionError::external)?,
    )?;
    log(
        ctx,
        LogLevel::Info,
        format!(
            "[Scripts] done: refs={reference_count} scripts={} target={target} compiled={compiled} failed={failed} stripped_conditions={} stripped_vmad={}",
            resolutions.len(),
            reconciled.stripped_conditions,
            reconciled.stripped_vmad
        ),
    );
    Ok(PhaseReport {
        records_changed: reconciled.changed_records as u32,
        assets_written: compiled as u32,
        warnings: (failed + reconciled.invalid_condition_count) as u32,
        items_failed: failed as u32,
        elapsed_ms: started.elapsed().as_millis() as u64,
        ..PhaseReport::default()
    })
}

#[cfg(test)]
mod pex_index_tests {
    use super::*;

    #[test]
    fn loose_roots_keep_first_spelling_and_ignore_linked_directories() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        for (root, name) in [
            (&first, "Client/MySpace/Actor.PEX"),
            (&first, "wOrld.pEx"),
            (&first, "Server/World.Pex"),
            (&first, "Client/MySpace/Ignore.psc"),
            (&second, "Server/myspace/ACTOR.pex"),
            (&second, "CLIENT/Other.pex"),
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, []).unwrap();
        }
        let target = temp.path().join("link-target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("Unexpected.pex"), []).unwrap();
        let link = first.join("linked");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(&target, &link).is_err() {
            let output = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/J", "linked", r"..\link-target"])
                .current_dir(&first)
                .output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        }
        let index = pex_index(&[first.clone(), second.clone()]);
        assert_eq!(index.len(), 3);
        assert_eq!(index["myspace:actor"], ("MySpace:Actor".into(), first.join("Client/MySpace/Actor.PEX")));
        assert_eq!(index["world"], ("wOrld".into(), first.join("wOrld.pEx")));
        assert_eq!(index["other"], ("Other".into(), second.join("CLIENT/Other.pex")));
    }

    #[test]
    fn descendant_mount_exposes_scripts_behind_a_physical_file() {
        let temp = tempfile::tempdir().unwrap();
        let scripts = temp.path().join("Scripts");
        fs::create_dir(&scripts).unwrap();
        let server = scripts.join("Server");
        fs::write(&server, b"loose").unwrap();
        let archive = temp.path().join("scripts.ba2");
        bsarchive_native::archive_api::pack_archive_entries_impl(
            vec![(server.to_string_lossy().into_owned(), "ns/deep.pex".into())],
            &archive, "fo4", false, 0, false, None, Some(1),
        ).unwrap();
        let (_mount, count, _) = bsarchive_native::source_vfs::ArchiveSource::mount(&server, &[archive]).unwrap();
        assert_eq!(count, 1);
        let index = pex_index(&[scripts]);
        assert_eq!(index.len(), 1);
        assert_eq!(index["ns:deep"], ("ns:deep".into(), server.join("ns/deep.pex")));
    }
}

#[cfg(test)]
mod fusion_fo76_tests {
    use super::*;

    #[test]
    fn embedded_fusion_fo76_table_matches_the_library() {
        let Some(root) = fusion_papyrus_import_root(Path::new(env!("CARGO_MANIFEST_DIR"))) else {
            eprintln!("skipped: no mods/fusion-papyrus-fo4[-private] checkout above this crate");
            return;
        };
        let library = root.join("../../../docs/fo76_functions.tsv");
        let library = source_vfs::read_to_string(&library).unwrap().replace("\r\n", "\n");
        assert!(
            library == FUSION_FO76_TSV.replace("\r\n", "\n"),
            "crates/conversion/src/fusion_fo76_functions.tsv is stale: copy FusionPapyrus docs/fo76_functions.tsv over it"
        );
    }
}

#[cfg(test)]
mod fusion_starfield_tests {
    use super::*;

    #[test]
    fn fusion_starfield_table_routes_by_impl() {
        let natives = fusion_starfield_natives(HashMap::new());
        let key = |s: &str, f: &str| (s.to_owned(), f.to_owned());
        assert_eq!(natives.functions.get(&key("actor", "startcombat")), Some(&2));
        assert!(!natives.routes.contains_key(&key("actor", "startcombat")));
        assert_eq!(natives.functions.get(&key("actor", "copyappearance")), Some(&1));
        let route = &natives.routes[&key("actor", "getfurnitureusing")];
        assert_eq!((route.script.as_deref(), route.function.as_str()), (Some(FUSION_FO76_SCRIPT), "GetCurrentUsedFurniture"));
        let route = &natives.routes[&key("scriptobject", "registerfordistancelessthanevent")];
        assert_eq!((route.script.as_deref(), route.arity), (None, 3));
        assert_eq!(natives.functions.get(&key("scriptobject", "registerfordistancelessthanevent")), Some(&4));
        let route = &natives.routes[&key("actor", "addperk")];
        assert!(route.script.is_none() && route.noop.is_none() && route.function == "AddPerk");
        let noop = |s, f| natives.routes[&key(s, f)].noop.clone();
        assert!(matches!(noop("scriptobject", "pausetimergametime"), Some(LiteralValue::Null)));
        assert!(matches!(noop("spaceshipreference", "disablewithgravjump"), Some(LiteralValue::Null)));
        assert!(matches!(noop("curve", "hasvalueat"), Some(LiteralValue::Bool(false))));
        assert!(matches!(noop("actor", "attackoutpostobjects"), Some(LiteralValue::Int(0))));
        for (s, f, arity) in [("scriptobject", "pausetimer", 2), ("conditionform", "istrue", 2), ("actorbase", "getpronoun", 0), ("affinityevent", "send", 1), ("game", "showmissionboardmenu", 2)] {
            assert!(!natives.routes.contains_key(&key(s, f)), "{s}.{f}");
            assert_eq!(natives.functions.get(&key(s, f)), Some(&arity), "{s}.{f}");
        }
    }

    const ENGINE: [(&str, &str); 4] = [
        ("ScriptObject", "Scriptname ScriptObject Native Hidden\n"),
        ("Form", "Scriptname Form extends ScriptObject Native Hidden\nInt Function GetFormID() Native\n"),
        ("ObjectReference", "Scriptname ObjectReference extends Form Native Hidden\nFunction Disable(Bool abFade = False) Native\n"),
        ("Actor", "Scriptname Actor extends ObjectReference Native Hidden\nFunction Kill(Actor akKiller = None) Native\n"),
    ];

    fn pex_tree(dir: &Path, scripts: &[(&str, &str)]) {
        for (name, text) in scripts {
            fs::write(dir.join(format!("{name}.psc")), text).unwrap();
        }
        for (name, text) in scripts {
            let compiled = papyrus_core::compiler::compile_source(text, &[dir.to_string_lossy().into_owned()], papyrus_core::profile::Game::Fo4, None);
            assert!(compiled.ok, "{name}: {:?}", compiled.diagnostics);
            fs::write(dir.join(format!("{name}.pex")), compiled.pex_bytes.unwrap()).unwrap();
        }
    }

    #[test]
    fn engine_constants_and_newer_engine_functions_port_to_fo4() {
        let fo4 = tempfile::tempdir().unwrap();
        let sf = tempfile::tempdir().unwrap();
        let mut fo4_scripts = ENGINE.to_vec();
        fo4_scripts.push(("Location", "Scriptname Location extends Form Native Hidden\nFunction Reset() Native\n"));
        pex_tree(fo4.path(), &fo4_scripts);
        let mut sf_scripts = ENGINE.to_vec();
        sf_scripts[2].1 = "Scriptname ObjectReference extends Form Native Hidden\nInt Property CONST_Behind = 2 AutoReadOnly\n\
                           Function Disable(Bool abFade = False) Native\nBool Function IsInSpaceEx(Bool abAny) Native\n";
        sf_scripts.extend([
            ("Location", "Scriptname Location extends Form Native Hidden\nFunction ForceResetWithActors() Native\n"),
            (
                "PlaceScript",
                "Scriptname PlaceScript extends ObjectReference\nInt Property Where Auto\nLocation Property Home Auto\n\
                 Function Run(Actor akActor)\n    Where = akActor.CONST_Behind\n    If akActor.IsInSpaceEx(True)\n        Home.ForceResetWithActors()\n    EndIf\nEndFunction\n",
            ),
        ]);
        pex_tree(sf.path(), &sf_scripts);
        let fo4_index = pex_index(&[fo4.path().to_owned()]).into_iter().map(|(k, (_, p))| (k, Some(p))).collect();
        let sources = starfield_sources(&pex_index(&[sf.path().to_owned()]), &fo4_index);
        let pex = papyrus_core::pex::parse_pex_file(&sf.path().join("PlaceScript.pex").to_string_lossy()).unwrap();
        let text = papyrus_core::emitter::emit_script(&papyrus_core::decompiler::decompile(&pex, &sources.options).unwrap());
        let compiled = papyrus_core::compiler::compile_source(&text, &[fo4.path().to_string_lossy().into_owned()], papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}\n{text}", compiled.diagnostics);
        let text = text.to_lowercase();
        assert!(!text.contains("const_behind") && text.contains("= 2") && text.contains("home.reset()"), "{text}");
    }

    #[test]
    fn starfield_sources_namespace_user_scripts_and_alias_engine_types() {
        let fo4 = tempfile::tempdir().unwrap();
        let sf = tempfile::tempdir().unwrap();
        let mut fo4_scripts = ENGINE.to_vec();
        fo4_scripts.push(("DefaultRef", "Scriptname DefaultRef extends ObjectReference\nFunction Other()\nEndFunction\n"));
        pex_tree(fo4.path(), &fo4_scripts);
        let mut sf_scripts = ENGINE.to_vec();
        sf_scripts.extend([
            ("SpaceshipReference", "Scriptname SpaceshipReference extends Actor Native Hidden\nFunction DisableWithGravJump() Native\n"),
            ("DefaultRef", "Scriptname DefaultRef extends ObjectReference\nFunction Go()\nEndFunction\n"),
            (
                "ShipScript",
                "Scriptname ShipScript extends ObjectReference\nSpaceshipReference Property Ship Auto\nDefaultRef Property Other Auto\n\
                 Function Run()\n    Other.Go()\n    Ship.Kill()\nEndFunction\n",
            ),
        ]);
        pex_tree(sf.path(), &sf_scripts);
        let fo4_index = pex_index(&[fo4.path().to_owned()]).into_iter().map(|(k, (_, p))| (k, Some(p))).collect();
        let sources = starfield_sources(&pex_index(&[sf.path().to_owned()]), &fo4_index);
        let mut keys: Vec<_> = sources.source.keys().cloned().collect();
        keys.sort();
        assert_eq!(keys, ["starfield:defaultref", "starfield:shipscript"]);
        assert_eq!(sources.options.type_aliases.get("spaceshipreference").map(String::as_str), Some("Actor"));
        let (name, path) = &sources.source["starfield:shipscript"];
        assert_eq!(name, "Starfield:ShipScript");
        let text = port_source(name, path, &sources.options).unwrap();
        assert!(text.contains("Scriptname Starfield:ShipScript Extends ObjectReference"), "{text}");
        assert!(text.contains("Actor Property Ship Auto"), "{text}");
        assert!(text.to_lowercase().contains("starfield:defaultref property other auto"), "{text}");
    }

    #[test]
    fn starfield_companion_scripts_compile() {
        // A secondary checkout has no extracted data or FusionPapyrus: point SF_PROBE_ROOT at the main checkout.
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo = std::env::var("SF_PROBE_ROOT").map(PathBuf::from).unwrap_or_else(|_| crate_dir.join("../.."));
        let (sf_root, fo4_root) = (repo.join("extracted/starfield/scripts"), repo.join("extracted/fo4/scripts"));
        let Some(fusion) = fusion_papyrus_import_root(&repo.join("crates")) else {
            eprintln!("skipped: no mods/fusion-papyrus-fo4[-private] checkout");
            return;
        };
        if !source_vfs::is_file(&sf_root.join("sq_companionsscript.pex")) || !source_vfs::is_dir(&fo4_root) {
            eprintln!("skipped: no extracted/starfield and extracted/fo4 scripts");
            return;
        }
        // The mission scripts call F4SE's Form.GetWeight: like prepare_headers, the install's loose F4SE headers go first.
        let fo4_install = std::env::var("FO4_DIR").ok().or_else(|| mk_core::path_detector::detect_game_path("fo4"));
        let Some(f4se) = fo4_install
            .and_then(|dir| papyrus_core::corpus::install_headers_root("fo4", &Path::new(&dir).join("Data/Scripts")).ok().flatten())
            .filter(|root| source_vfs::is_file(&root.join("F4SE.psc")))
        else {
            eprintln!("skipped: no Fallout 4 install with F4SE's loose scripts (set FO4_DIR)");
            return;
        };
        let out = tempfile::tempdir().unwrap();
        let user_root = out.path().join("User");
        let fo4 = pex_index(&[fo4_root.clone()]).into_iter().map(|(k, (_, p))| (k, Some(p))).collect();
        let sources = starfield_sources(&pex_index(&[sf_root]), &fo4);
        sources.source.values().collect::<Vec<_>>().into_par_iter().for_each(|(name, path)| {
            if let Ok(text) = port_source(name, path, &sources.options) {
                let psc = user_root.join(relative_path(name, "psc"));
                fs::create_dir_all(psc.parent().unwrap()).unwrap();
                fs::write(psc, text).unwrap();
            }
        });
        let headers = out.path().join("FO4Headers");
        crate::script_headers::ensure_headers(&fo4_root, &headers).unwrap();
        let flags = headers.join(papyrus_core::headers::FLAGS_FILE_NAME).to_string_lossy().into_owned();
        let imports = [user_root.clone(), f4se, headers, fusion].map(|p| p.to_string_lossy().into_owned());
        let board = source_vfs::read_to_string(user_root.join(relative_path(&format!("{STARFIELD_SCRIPT_NAMESPACE}:MissionBoardActivatorScript"), "psc"))).unwrap();
        assert!(board.to_lowercase().contains("fusion:starfield.showmissionboardmenu("), "{board}");
        let scripts = ["SQ_CompanionsScript", "CompanionActorScript", "COM_CompanionQuestScript", "CompanionAffinityScript", "MissionBoardActivatorScript", "missioncargoquestscript", "missionpiracyquestscript", "MissionStealQuestScript", "GuardShipQuestScript", "LC165SpaceQuestScript", "NeonCityEnableMapMarkerScript", "SE_AF07Script"];
        let failed: Vec<_> = scripts
            .into_iter()
            .filter_map(|name| {
                let psc = user_root.join(relative_path(&format!("{STARFIELD_SCRIPT_NAMESPACE}:{name}"), "psc"));
                let text = source_vfs::read_to_string(&psc).unwrap_or_else(|_| panic!("{name} was not ported"));
                let compiled = papyrus_core::compiler::compile_source_with_path(
                    &text,
                    &imports,
                    papyrus_core::profile::Game::Fo4,
                    Some(&flags),
                    Some(&psc.to_string_lossy()),
                );
                (!compiled.ok).then(|| format!("{name}: {:?}", compiled.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>()))
            })
            .collect();
        assert!(failed.is_empty(), "{failed:#?}");
    }
}
