//! Fallout: London's scripts for its decoupled plugin. Copies of F4SE's scripts and recompiles of unchanged vanilla code drop;
//! a vanilla script London changed moves to `FOLON:<name>` on the records that attach it, with the scripts that name it.
//! Sources are the shipped `.pex` decompiled with the names moved (London's source download lacks some changed fragments).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use bsarchive_native::archive_api::ArchiveReader;
use conv_codecs::vmad::{Fragments, Str, Tail, Vmad, has_fragment_layout};
use conv_codecs::{Codec, Game};
use esp_authoring_core::plugin_api::Plugin;
use esp_authoring_core::plugin_runtime as rt;
use papyrus_core::corpus;
use papyrus_core::decompiler::{DecompileOptions, ScriptNamespace, decompile};
use papyrus_core::pex::{PexFilePayload, PexObjectPayload, parse_pex_bytes};
use regex::Regex;
use serde::Serialize;

use crate::london_pad::PadForms;
use crate::script_conversion::relative_path;

pub const NAMESPACE: &str = "FOLON";

#[derive(Debug, Default, Serialize)]
pub struct ScriptsReport {
    /// London's copies of F4SE's scripts: dropped, F4SE provides them.
    pub f4se: Vec<String>,
    /// Vanilla names London recompiled without a change: dropped.
    pub unchanged: Vec<String>,
    /// Vanilla names London changed that no record of the decoupled plugin attaches. Both versions go to `<work>/Dropped`.
    pub dropped: Vec<String>,
    /// Vanilla script (lowercase) → its new name and the records repointed to it.
    pub moved: BTreeMap<String, Moved>,
    pub recompiled: Vec<String>,
    /// Archive files that never ship from them: every vanilla name and the recompiled scripts.
    pub not_from_archives: Vec<String>,
    pub written: Vec<String>,
    /// `GetFormFromFile(id, "Fallout4.esm")` in the scripts London ships: script, Fallout 4 FormKey.
    pub fallout4_reads: Vec<(String, String)>,
    /// Records with a fragment block that did not parse: their fragment scripts are neither read nor repointed.
    pub unparsed_vmads: Vec<String>,
    /// London's scripts replaced by BACUP's source ([`pipboy_manager_source`], [`pipboy_take_source`], [`QUEST_STOPPERS`]).
    pub replaced: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Moved {
    pub name: String,
    /// London changed it; otherwise it moved because it names a moved script.
    pub changed: bool,
    pub records: Vec<String>,
}

type Index = BTreeMap<String, (usize, String)>;

/// `scripts/Fragments/Quests/QF_X.pex` → `fragments:quests:qf_x`.
fn script_key(file: &str) -> Option<String> {
    let file = file.replace('\\', "/").to_ascii_lowercase();
    Some(file.strip_prefix("scripts/")?.strip_suffix(".pex")?.replace('/', ":"))
}

fn index(archives: &[ArchiveReader]) -> Index {
    let mut found = Index::new();
    for (at, archive) in archives.iter().enumerate() {
        for file in archive.list_files() {
            if let Some(key) = script_key(&file) {
                found.entry(key).or_insert((at, file));
            }
        }
    }
    found
}

fn read(archives: &[ArchiveReader], (at, file): &(usize, String)) -> Result<PexFilePayload, String> {
    parse_pex_bytes(&archives[*at].read_file(file)?).map_err(|e| format!("{file}: {e}"))
}

/// The pex's objects with their members in name order: a recompile of the same source can order them differently.
fn canonical(pex: &PexFilePayload) -> Vec<PexObjectPayload> {
    let mut objects = pex.objects.clone();
    for object in &mut objects {
        object.structs.sort_by_key(|member| member.name.to_ascii_lowercase());
        object.variables.sort_by_key(|member| member.name.to_ascii_lowercase());
        object.properties.sort_by_key(|member| member.name.to_ascii_lowercase());
        object.guards.sort_by_key(|guard| guard.to_ascii_lowercase());
        object.states.sort_by_key(|state| state.name.to_ascii_lowercase());
        for state in &mut object.states {
            state.functions.sort_by_key(|function| function.name.to_ascii_lowercase());
        }
    }
    objects
}

/// The pex's strings, lowercase: every type, parent and static-call script it names is one.
fn strings(pex: &PexFilePayload) -> HashSet<String> {
    pex.string_table.iter().map(|s| s.to_ascii_lowercase()).collect()
}

fn lower(name: &Str) -> String {
    String::from_utf8_lossy(name).to_ascii_lowercase()
}

/// Every script name `vmad` holds: attached scripts, fragment-block scripts and rows, quest alias scripts.
fn names_mut(vmad: &mut Vmad) -> Vec<&mut Str> {
    let mut names: Vec<&mut Str> = vmad.scripts.iter_mut().map(|script| &mut script.name).collect();
    if let Tail::Fragments(fragments) = &mut vmad.tail {
        match fragments {
            Fragments::InfoPack(block) => {
                names.push(&mut block.script.name);
                names.extend(block.fragments.iter_mut().map(|row| &mut row.script_name));
            }
            Fragments::Scen { base, phases } => {
                names.push(&mut base.script.name);
                names.extend(base.fragments.iter_mut().map(|row| &mut row.script_name));
                names.extend(phases.iter_mut().map(|row| &mut row.script_name));
            }
            Fragments::PerkTerm(block) => {
                names.push(&mut block.script.name);
                names.extend(block.fragments.iter_mut().map(|row| &mut row.script_name));
            }
            Fragments::Quest(block) => {
                names.push(&mut block.script.name);
                names.extend(block.fragments.iter_mut().map(|row| &mut row.script_name));
                names.extend(block.aliases.iter_mut().flat_map(|alias| alias.scripts.iter_mut().map(|script| &mut script.name)));
            }
        }
    }
    names
}

/// Repoints script names in `vmad` found in `moved` (lowercase -> new name); property names and values stay. Returns the count.
pub fn repoint(vmad: &mut Vmad, moved: &HashMap<String, String>) -> usize {
    let mut count = 0;
    for name in names_mut(vmad) {
        if let Some(new) = moved.get(&lower(name)) {
            *name = new.clone().into_bytes();
            count += 1;
        }
    }
    count
}

fn host(signature: &str) -> [u8; 4] {
    let mut host = [b' '; 4];
    host.iter_mut().zip(signature.bytes()).for_each(|(slot, byte)| *slot = byte);
    host
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Script (lowercase) → the records whose VMAD names it, and the records whose fragment block did not parse.
fn attached_scripts(plugin: &Plugin) -> Result<(BTreeMap<String, BTreeSet<u32>>, Vec<String>), String> {
    let handle = plugin.handle();
    let ids = rt::plugin_handle_record_form_ids_with_subrecords_native(handle, vec!["VMAD".into()]).map_err(error)?;
    let hosts = rt::plugin_handle_record_signatures_for_raw_ids_native(handle, &ids).map_err(error)?;
    let mut attached: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    let mut unparsed = Vec::new();
    for id in ids {
        let signature = hosts.get(&id).map_or("", String::as_str);
        let subrecords = rt::plugin_handle_record_subrecords_native(handle, id).map_err(error)?.unwrap_or_default();
        for (_, data, _) in subrecords.iter().filter(|(sig, _, _)| sig == "VMAD") {
            let mut parsed = Vmad::parse(data, (Game::Fo4, host(signature)));
            if parsed.as_ref().is_none_or(|vmad| has_fragment_layout(host(signature)) && matches!(vmad.tail, Tail::Opaque(_))) {
                unparsed.push(format!("{signature} {id:08X}"));
            }
            for name in parsed.iter_mut().flat_map(names_mut).filter(|name| !name.is_empty()) {
                attached.entry(lower(name)).or_default().insert(id);
            }
        }
    }
    Ok((attached, unparsed))
}

fn repoint_record(handle: u64, id: u32, moved: &HashMap<String, String>) -> Result<usize, String> {
    let signature = rt::plugin_handle_record_signatures_for_raw_ids_native(handle, &[id]).map_err(error)?.remove(&id).unwrap_or_default();
    let mut subrecords = rt::plugin_handle_record_subrecords_native(handle, id).map_err(error)?.unwrap_or_default();
    let mut count = 0;
    for (_, data, _) in subrecords.iter_mut().filter(|(sig, _, _)| sig == "VMAD") {
        if let Some(mut vmad) = Vmad::parse(data, (Game::Fo4, host(&signature))) {
            let changed = repoint(&mut vmad, moved);
            if changed > 0 {
                *data = vmad.encode();
                count += changed;
            }
        }
    }
    if count > 0 && !rt::plugin_handle_set_record_subrecords_native(handle, id, subrecords).map_err(error)? {
        return Err(format!("{signature} {id:08X}: its VMAD was not written"));
    }
    Ok(count)
}

/// The scripts that move with `seeds`, followed until none is left, then London's own scripts that name a moved one (to
/// recompile). Both maps hold each script's strings.
fn follow(
    seeds: &BTreeSet<String>,
    vanilla_attached: &BTreeMap<String, HashSet<String>>,
    own: &BTreeMap<String, HashSet<String>>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let names_one = |moved: &BTreeSet<String>, strings: &HashSet<String>| moved.iter().any(|name| strings.contains(name));
    let mut moved = seeds.clone();
    loop {
        let more: Vec<String> = vanilla_attached
            .iter()
            .filter(|(name, strings)| !moved.contains(*name) && names_one(&moved, strings))
            .map(|(name, _)| name.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        moved.extend(more);
    }
    let recompiled = own.iter().filter(|(_, strings)| names_one(&moved, strings)).map(|(name, _)| name.clone()).collect();
    (moved, recompiled)
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) -> Result<(), String> {
    std::fs::create_dir_all(path.parent().unwrap_or(path))
        .and_then(|()| std::fs::write(path, bytes))
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn corpus_root(game: &str) -> Result<PathBuf, String> {
    corpus::bundled_corpus_root(game).map_err(error)?.ok_or_else(|| format!("no bundled {game} Papyrus headers"))
}

const PIPBOY_MANAGER: &str = "folon:folon_pipboymanager";

/// London stops Fallout 4's own quests at game start: the player's voice lines, hold-ups, settler and vendor talk,
/// Dogmeat's quest and, through ConsoleUtil, the DLCs' opening quests. In a shared game they belong to the Commonwealth.
const QUEST_STOPPERS: [(&str, &str, &str); 2] = [
    (
        "folon:folon_disableplayerdialoguescript",
        "FOLON:Folon_DisablePlayerDialogueScript",
        "Scriptname FOLON:Folon_DisablePlayerDialogueScript Extends Quest

Quest Property DialogueGenericPlayer Auto Const
Quest Property DialogueGenericPlayerCombatHellos Auto Const
Quest Property DialogueGenericPlayerDrunkLines Auto Const
Quest Property DialogueCommandPlayer Auto Const
Quest Property HoldupQuest Auto Const
Quest Property WorkshopVendorGreetingsGeneric Auto Const
Quest Property DialogueFarmGeneric Auto Const
Quest Property CreatureDialogueProtectron Auto Const
",
    ),
    (
        "folon:folon_dogmeatquestscript",
        "FOLON:FOLON_DogmeatQuestScript",
        "Scriptname FOLON:FOLON_DogmeatQuestScript Extends Quest

Quest Property DogmeatQuest Auto Const
",
    ),
];

const PIPBOY_TAKE: &str = "folon:neeherpipboytakescript";

/// Replaces London's pad pickup: the pickup animation opens the Pip-Boy and hands over to an arm graph that cannot change
/// under it, so the player must already wear the Pip-Boy with the ATTA-Boy model mod and the framework must have switched arms.
fn pipboy_take_source(plugin: &str, pad: &PadForms) -> String {
    include_str!("london_pipboy_take.psc")
        .replace("{MODEL_MOD}", &format!("0x{:06X}", pad.model_mod))
        .replace("{ACTOR_KEYWORD}", &format!("0x{:06X}", pad.actor_keyword))
        .replace("{PLUGIN}", plugin)
}

/// Replaces London's Pip-Boy manager: its armor swap on close runs only while the worn Pip-Boy carries `model_mod` (the
/// ATTA-Boy model mod of `plugin`), so other Pip-Boy models keep Fallout 4's.
pub fn pipboy_manager_source(plugin: &str, model_mod: u32) -> String {
    include_str!("london_pipboy_manager.psc").replace("{MODEL_MOD}", &format!("0x{model_mod:06X}")).replace("{PLUGIN}", plugin)
}

/// Compiles `text` (script `name`) against `imports`, writing the source below `source_root` and the `.pex` below
/// `data/scripts`. Returns the compiler's first diagnostics on failure.
fn compile(name: &str, text: &str, imports: &[String], flags: Option<&str>, source_root: &Path, data: &Path) -> Result<(), String> {
    let psc = source_root.join(relative_path(name, "psc"));
    write(&psc, text)?;
    let compiled = papyrus_core::compiler::compile_source_with_path(text, imports, papyrus_core::profile::Game::Fo4, flags, Some(&psc.to_string_lossy()));
    match compiled.pex_bytes.filter(|_| compiled.ok) {
        Some(bytes) => write(&data.join("scripts").join(relative_path(name, "pex")), bytes),
        None => Err(format!(
            "{name}: {}",
            compiled.diagnostics.iter().take(3).map(|d| format!("{}:{}: {}", d.line, d.col, d.message)).collect::<Vec<_>>().join("; ")
        )),
    }
}

/// Decompiles `sources` with `moved` in the `FOLON:` namespace and compiles them against London's, Fallout 4's and F4SE's headers
/// (written below `work`; the `.pex` go below `data`). Returns each key's compiled script name and source text, or every failure.
fn build(
    sources: &BTreeMap<String, PexFilePayload>,
    moved: &BTreeSet<String>,
    own: &BTreeMap<String, PexFilePayload>,
    work: &Path,
    data: &Path,
) -> Result<BTreeMap<String, (String, String)>, String> {
    let options = DecompileOptions {
        skip_internal_functions: true,
        script_namespace: Some(Arc::new(ScriptNamespace { prefix: NAMESPACE.into(), scripts: moved.iter().cloned().collect() })),
        ..Default::default()
    };
    let (source_root, header_root) = (work.join("Source"), work.join("Headers"));
    let _ = std::fs::remove_dir_all(work);
    let manifest = corpus::default_manifest();
    for pex in own.values() {
        for object in &pex.objects {
            write(&header_root.join(relative_path(&object.name, "psc")), papyrus_core::headers::emit_header(object, &pex.string_table, &manifest))?;
        }
    }
    let fo4 = corpus_root("fo4")?;
    let imports = [source_root.clone(), header_root, corpus_root("fo4_f4se")?, fo4.clone()].map(|root| root.to_string_lossy().into_owned());
    let flags = corpus::bundled_flags_file(&fo4).map(|path| path.to_string_lossy().into_owned());
    let mut decompiled = BTreeMap::new();
    for (key, pex) in sources {
        let script = decompile(pex, &options).map_err(|e| format!("{key}: {e}"))?;
        let text = papyrus_core::emitter::emit_script(&script);
        // every source is in place before the first compile: they import each other
        write(&source_root.join(relative_path(&script.name, "psc")), &text)?;
        decompiled.insert(key.clone(), (script.name, text));
    }
    let mut failures = Vec::new();
    for (name, text) in decompiled.values() {
        if let Err(failure) = compile(name, text, &imports, flags.as_deref(), &source_root, data) {
            failures.push(failure);
        }
    }
    if failures.is_empty() { Ok(decompiled) } else { Err(format!("London scripts failed to compile: {}", failures.join(" | "))) }
}

static FALLOUT4_READ: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)GetFormFromFile\(\s*(0x[0-9a-f]+|\d+)\s*,\s*"Fallout4\.esm"\s*\)"#).unwrap());

/// Moves London's changed vanilla scripts into `FOLON:` on `plugin` (the decoupled plugin, edited in place) and writes the scripts
/// that ship rebuilt below `data/scripts`. `clones` is the decouple's map; `pad` the ATTA-Boy's records that the replacements name.
/// Decompiled sources and headers go to `work`.
pub fn convert(
    plugin: &Plugin,
    london: &[ArchiveReader],
    vanilla: &[ArchiveReader],
    clones: &BTreeMap<String, (String, String)>,
    pad: PadForms,
    data: &Path,
    work: &Path,
) -> Result<ScriptsReport, String> {
    let mut report = ScriptsReport::default();
    let (london_index, vanilla_index) = (index(london), index(vanilla));
    let f4se: HashSet<String> = std::fs::read_dir(corpus_root("fo4_f4se")?)
        .map_err(error)?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.to_ascii_lowercase().strip_suffix(".psc").map(str::to_owned))
        .collect();
    let (attached, unparsed) = attached_scripts(plugin)?;
    report.unparsed_vmads = unparsed;

    let mut sources = BTreeMap::new();
    let mut dropped = Vec::new();
    for (key, entry) in london_index.iter().filter(|(key, _)| vanilla_index.contains_key(*key)) {
        report.not_from_archives.push(entry.1.clone());
        if f4se.contains(key) {
            report.f4se.push(key.clone());
            continue;
        }
        let pex = read(london, entry)?;
        let original = read(vanilla, &vanilla_index[key])?;
        if canonical(&pex) == canonical(&original) {
            report.unchanged.push(key.clone());
        } else if attached.contains_key(key) {
            sources.insert(key.clone(), pex);
        } else {
            report.dropped.push(key.clone());
            dropped.push((key.clone(), pex, original));
        }
    }
    let changed: BTreeSet<String> = sources.keys().cloned().collect();
    let mut vanilla_attached = BTreeMap::new();
    for key in attached.keys().filter(|key| !changed.contains(*key)) {
        if let Some(entry) = vanilla_index.get(key) {
            vanilla_attached.insert(key.clone(), strings(&read(vanilla, entry)?));
        }
    }
    let mut own = BTreeMap::new();
    for (key, entry) in london_index.iter().filter(|(key, _)| !vanilla_index.contains_key(*key)) {
        own.insert(key.clone(), read(london, entry)?);
    }
    let own_strings = own.iter().map(|(key, pex)| (key.clone(), strings(pex))).collect();
    let (moved, recompiled) = follow(&changed, &vanilla_attached, &own_strings);
    // London keeps scripts of its own in FOLON: (perk fragments among them)
    if let Some(taken) = moved.iter().find(|key| london_index.contains_key(&format!("{}:{key}", NAMESPACE.to_ascii_lowercase()))) {
        return Err(format!("London already ships {NAMESPACE}:{taken}"));
    }
    for key in moved.difference(&changed) {
        sources.insert(key.clone(), read(vanilla, &vanilla_index[key])?);
    }
    for key in &recompiled {
        sources.insert(key.clone(), own[key].clone());
        report.not_from_archives.push(london_index[key].1.clone());
    }
    report.recompiled = recompiled.into_iter().collect();

    let built = build(&sources, &moved, &own, work, data)?;
    report.written = built.values().map(|(name, _)| format!("scripts/{}", relative_path(name, "pex").to_string_lossy().replace('\\', "/"))).collect();
    let fo4 = corpus_root("fo4")?;
    let imports = [corpus_root("fo4_f4se")?, fo4.clone()].map(|root| root.to_string_lossy().into_owned());
    let flags = corpus::bundled_flags_file(&fo4).map(|path| path.to_string_lossy().into_owned());
    let stoppers = QUEST_STOPPERS.map(|(key, name, text)| (key, name, text.to_owned()));
    for (key, name, text) in [
        (PIPBOY_MANAGER, "FOLON:FOLON_PipboyManager", pipboy_manager_source(plugin.name(), pad.model_mod)),
        (PIPBOY_TAKE, "FOLON:NeeherPipboyTakeScript", pipboy_take_source(plugin.name(), &pad)),
    ]
    .into_iter()
    .chain(stoppers)
    {
        let (_, shipped) = london_index.get(key).ok_or_else(|| format!("London ships no {name}"))?;
        if built.contains_key(key) {
            return Err(format!("{name} names a moved script: its replacement would need the new name"));
        }
        compile(name, &text, &imports, flags.as_deref(), &work.join("Replaced"), data)?;
        report.not_from_archives.push(shipped.clone());
        report.written.push(format!("scripts/{}", relative_path(name, "pex").to_string_lossy().replace('\\', "/")));
        report.replaced.push(key.into());
    }
    let plain = DecompileOptions::default();
    // London's and Fallout 4's code side by side, for whatever carries London's change at runtime
    for (key, london, fo4) in &dropped {
        for (pex, side) in [(london, "london"), (fo4, "fo4")] {
            let text = papyrus_core::emitter::emit_script(&decompile(pex, &plain).map_err(|e| format!("{key}: {e}"))?);
            write(&work.join("Dropped").join(relative_path(key, &format!("{side}.psc"))), text)?;
        }
    }
    for (key, pex) in &own {
        if built.contains_key(key) || !strings(pex).contains("fallout4.esm") {
            continue;
        }
        let text = papyrus_core::emitter::emit_script(&decompile(pex, &plain).map_err(|e| format!("{key}: {e}"))?);
        report.fallout4_reads.extend(fallout4_reads(key, &text));
    }
    for (key, (_, text)) in &built {
        report.fallout4_reads.extend(fallout4_reads(key, text));
    }
    // shortcut: London 1.x reads one Fallout4.esm form this way (XMarkerHeading, never overridden) and no cloned one;
    // rewrite such calls to the clone when a London update adds one.
    if let Some((script, form)) = report.fallout4_reads.iter().find(|(_, form)| clones.contains_key(form)) {
        return Err(format!("{script} reads {form} by GetFormFromFile, which the decouple cloned: not repointed"));
    }

    let new_names: HashMap<String, String> = moved.iter().map(|key| (key.clone(), built[key].0.clone())).collect();
    for id in moved.iter().flat_map(|key| attached[key].iter().copied()).collect::<BTreeSet<u32>>() {
        repoint_record(plugin.handle(), id, &new_names)?;
    }
    for key in &moved {
        let mut records = Vec::new();
        for &id in &attached[key] {
            let summary = plugin.record_summary(id).map_err(error)?;
            records.push(summary.map_or(format!("{id:08X}"), |s| format!("{} {} {id:08X}", s.signature, s.editor_id.unwrap_or_default())));
        }
        report.moved.insert(key.clone(), Moved { name: built[key].0.clone(), changed: changed.contains(key), records });
    }
    Ok(report)
}

fn fallout4_reads(script: &str, text: &str) -> Vec<(String, String)> {
    FALLOUT4_READ
        .captures_iter(text)
        .filter_map(|capture| {
            let id = &capture[1];
            let id = match id.strip_prefix("0x").or_else(|| id.strip_prefix("0X")) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => id.parse().ok()?,
            };
            Some((script.to_owned(), format!("{:06X}:Fallout4.esm", id & 0x00FF_FFFF)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_codecs::vmad::{Object, Property, QuestAlias, QuestFragment, QuestFragments, Script, Value};

    fn script(name: &str, properties: Vec<Property>) -> Script {
        Script { name: name.into(), flags: 0, properties }
    }

    #[test]
    fn repoint_renames_every_script_slot_and_leaves_properties() {
        const FRAGMENT: &str = "Fragments:Quests:QF_MQ101_0001ED86";
        let row = |stage: u16| QuestFragment {
            stage,
            unknown: 0,
            stage_index: 0,
            unknown1: 1,
            script_name: FRAGMENT.into(),
            fragment_name: format!("Fragment_Stage_{stage:04}_Item_00").into_bytes(),
        };
        let property = Property { name: "MQ101QuestScript".into(), flags: 1, value: Value::String("MQ101PlayerScript".into()) };
        let original = Vmad {
            game: Game::Fo4,
            version: 6,
            object_format: 2,
            scripts: vec![script("mq101questscript", vec![property])],
            tail: Tail::Fragments(Fragments::Quest(QuestFragments {
                version: 3,
                script: script(FRAGMENT, Vec::new()),
                fragments: vec![row(0), row(10)],
                aliases: vec![QuestAlias {
                    object: Object { form_id: 0, alias: 80, unused: 0 },
                    version: 6,
                    object_format: 2,
                    scripts: vec![script("MQ101PlayerScript", Vec::new()), script("DefaultAliasOnActivate", Vec::new())],
                }],
            })),
        };
        let mut vmad = Vmad::parse(&original.encode(), (Game::Fo4, *b"QUST")).unwrap();
        assert_eq!(vmad, original);
        let moved: HashMap<String, String> = ["MQ101QuestScript", FRAGMENT, "MQ101PlayerScript"]
            .map(|name| (name.to_ascii_lowercase(), format!("{NAMESPACE}:{name}")))
            .into();
        assert_eq!(repoint(&mut vmad, &moved), 5);
        let mut reparsed = Vmad::parse(&vmad.encode(), (Game::Fo4, *b"QUST")).unwrap();
        assert_eq!(reparsed.scripts[0].properties, original.scripts[0].properties);
        let mut names: Vec<String> = names_mut(&mut reparsed).into_iter().map(|name| String::from_utf8_lossy(name).into_owned()).collect();
        names.dedup();
        assert_eq!(names, [
            "FOLON:MQ101QuestScript",
            "FOLON:Fragments:Quests:QF_MQ101_0001ED86",
            "FOLON:MQ101PlayerScript",
            "DefaultAliasOnActivate",
        ]);
        assert_eq!(repoint(&mut vmad, &moved), 0, "a second pass finds nothing left to move");
    }

    #[test]
    fn moves_follow_vanilla_users_and_recompile_london_users() {
        let set = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<HashSet<_>>();
        let vanilla = BTreeMap::from([("b".into(), set(&["a"])), ("c".into(), set(&["b", "quest"])), ("d".into(), set(&["x"]))]);
        let own = BTreeMap::from([("e".into(), set(&["c"])), ("f".into(), set(&["y"]))]);
        let (moved, recompiled) = follow(&BTreeSet::from(["a".into()]), &vanilla, &own);
        assert_eq!(moved, BTreeSet::from(["a", "b", "c"].map(String::from)));
        assert_eq!(recompiled, BTreeSet::from(["e".to_string()]));
    }

    #[test]
    fn build_moves_a_script_and_recompiles_its_users_against_the_new_name() {
        let temp = tempfile::tempdir().unwrap();
        let fo4 = corpus_root("fo4").unwrap();
        let src = temp.path().join("src");
        let compile = |text: &str| {
            let imports = [src.clone(), fo4.clone()].map(|root| root.to_string_lossy().into_owned());
            let result = papyrus_core::compiler::compile_source(text, &imports, papyrus_core::profile::Game::Fo4, None);
            assert!(result.ok, "{:?}", result.diagnostics);
            parse_pex_bytes(&result.pex_bytes.unwrap()).unwrap()
        };
        let quest = "Scriptname MQX extends Quest\nInt Property Stage Auto\n";
        write(&src.join("MQX.psc"), quest).unwrap();
        let user = "Scriptname UserX extends ObjectReference\nMQX Property Q Auto Const\nFunction Go()\n  (Q as MQX).Stage = 2\nEndFunction\n";
        let (quest, user) = (compile(quest), compile(user));
        let sources = BTreeMap::from([("mqx".to_string(), quest), ("userx".to_string(), user.clone())]);
        let own = BTreeMap::from([("userx".to_string(), user)]);
        let data = temp.path().join("data");
        let built = build(&sources, &BTreeSet::from(["mqx".to_string()]), &own, &temp.path().join("work"), &data).unwrap();
        assert!(built["mqx"].0.eq_ignore_ascii_case("FOLON:MQX"), "{}", built["mqx"].0);
        assert!(built["userx"].0.eq_ignore_ascii_case("UserX"), "{}", built["userx"].0);
        let read = |name: &str| parse_pex_bytes(&std::fs::read(data.join("scripts").join(relative_path(name, "pex"))).unwrap()).unwrap();
        assert!(read(&built["mqx"].0).objects[0].name.eq_ignore_ascii_case("FOLON:MQX"));
        let user = read(&built["userx"].0);
        assert!(user.objects[0].properties[0].ty.eq_ignore_ascii_case("FOLON:MQX"), "{}", user.objects[0].properties[0].ty);
        assert!(!strings(&user).contains("mqx"), "{:?}", user.string_table);
    }

    #[test]
    fn pipboy_manager_replacement_compiles_and_swaps_only_on_the_pad_model() {
        let text = pipboy_manager_source("LondonWorldSpace.esm", 0x35A1B2);
        assert!(text.contains(r#"Game.GetFormFromFile(0x35A1B2, "LondonWorldSpace.esm") as ObjectMod"#), "{text}");
        assert!(!text.contains("{MODEL_MOD}") && !text.contains("{PLUGIN}"));
        // London removed the Pip-Boy on close, which drops its model mod; the replacement only unequips it
        assert!(!text.contains("RemoveItem(Pipboy,"), "{text}");
        let temp = tempfile::tempdir().unwrap();
        let fo4 = corpus_root("fo4").unwrap();
        let imports = [corpus_root("fo4_f4se").unwrap(), fo4.clone()].map(|root| root.to_string_lossy().into_owned());
        let flags = corpus::bundled_flags_file(&fo4).map(|path| path.to_string_lossy().into_owned());
        let data = temp.path().join("data");
        compile("FOLON:FOLON_PipboyManager", &text, &imports, flags.as_deref(), &temp.path().join("src"), &data).unwrap();
        let pex = parse_pex_bytes(&std::fs::read(data.join("scripts/FOLON/FOLON_PipboyManager.pex")).unwrap()).unwrap();
        let mut properties: Vec<String> = pex.objects[0].properties.iter().map(|p| p.name.to_ascii_lowercase()).collect();
        properties.sort();
        assert_eq!(properties, ["pipboy", "pipboyfake", "unequipdelay", "vaultconsoleanimationduration"]);
    }
}
