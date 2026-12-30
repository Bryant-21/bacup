use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::model::models::ConversionSummary;

const HINT_PATTERNS: [(&str, &str); 14] = [
    ("DeathItem", "inject into NPC_.DeathItem or use as LeveledNpc death loot"),
    ("VendorList", "inject into Merchant container via FactionVendorList or VendorChest NPC_"),
    ("Vendor", "inject into Merchant container via FactionVendorList or VendorChest NPC_"),
    ("MerchantList", "inject into Merchant container via FactionVendorList"),
    ("LootBag", "inject via Container (looting) or NPC_.DeathItem"),
    ("AmmoList", "inject into appropriate ammo LeveledList or vendor chest"),
    ("Ammo", "inject into appropriate ammo LeveledList or vendor chest"),
    ("WeaponList", "inject into weapon leveled list (e.g. LLI_Weapons_Tier*)"),
    ("WeaponPack", "inject into weapon leveled list (e.g. LLI_Weapons_Tier*)"),
    ("ArmorList", "inject into armor leveled list or vendor chest"),
    ("Armor", "inject into armor leveled list or vendor chest"),
    ("EncounterZone", "inject via EncounterZone loot table"),
    ("Spawn", "inject via EncounterZone or leveled NPC spawn list"),
    // Emits proper UTF-8 text where cp1252 would garble it.
    ("SubList", "sub-list \u{2014} injected transitively via parent LeveledList"),
];
const DEFAULT_HINT: &str = "candidate for injection \u{2014} review EditorID and entries to determine target list";

fn now_iso() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.6f").to_string()
}

pub fn lvli_injection_hint(editor_id: &str) -> &'static str {
    let lower = editor_id.to_lowercase();
    HINT_PATTERNS.iter().find(|(kw, _)| lower.contains(&kw.to_lowercase())).map_or(DEFAULT_HINT, |(_, hint)| hint)
}

/// `(form_key, editor_id)` of each emitted LVLI record, mapped keys already substituted.
pub fn build_injection_notes_lines(lvli_entries: &[(String, String)]) -> Vec<String> {
    if lvli_entries.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<String> = [
        "=== Injection Notes ===",
        "The converter does NOT auto-inject leveled lists into the base game.",
        "You must wire these LVLI records into the world yourself using one of:",
        "  - FO4Edit: find the target list and add an entry pointing to the LVLI FormKey",
        "  - A hand-written quest/script that calls AddItem or modifies a Container",
        "  - A patch .esp that edits the target NPC_, Container, or LeveledList record",
        "",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    lines.push(format!("Emitted LVLI records ({}):", lvli_entries.len()));
    let mut sorted: Vec<_> = lvli_entries.iter().collect();
    sorted.sort_by_key(|(_, eid)| eid.to_lowercase());
    for (fk, eid) in sorted {
        lines.push(format!("  {fk}  {eid}"));
        lines.push(format!("      -> {}", lvli_injection_hint(eid)));
    }
    lines.push(String::new());
    lines
}

pub struct LogFileInput<'a> {
    pub diagnostics_dir: &'a Path,
    pub root_editor_id: &'a str,
    pub source_game: &'a str,
    pub target_game: &'a str,
    pub log_lines: &'a [String],
    pub summary: &'a ConversionSummary,
    /// Assets per ancestor record label, in insertion order (from `write_provenance_files`).
    pub ancestor_summary: &'a [(String, u64)],
}

/// Appends a run block to `conversion_log.txt` (creates it when absent).
pub fn write_log_file(input: &LogFileInput) -> std::io::Result<PathBuf> {
    crate::util::named_fs::create_dir_all(input.diagnostics_dir)?;
    let path = input.diagnostics_dir.join("conversion_log.txt");
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    let s = input.summary;
    let bar = "=".repeat(60);
    let mut text = format!(
        "\n{bar}\nConversion: {} ({} -> {})\nDate: {}\n{bar}\n\n",
        input.root_editor_id,
        input.source_game,
        input.target_game,
        now_iso()
    );
    for line in input.log_lines {
        text.push_str(line);
        text.push('\n');
    }
    text.push_str("\nSummary:\n");
    text.push_str(&format!("  Records:  {} translated ({} warnings)\n", s.records_translated, s.records_warnings));
    text.push_str(&format!("  NIFs:     {}/{} converted\n", s.nifs_converted, s.nifs_total));
    text.push_str(&format!("  Textures: {}/{} converted\n", s.textures_converted, s.textures_total));
    text.push_str(&format!("  Materials:{}/{} converted\n", s.materials_converted, s.materials_total));
    text.push_str(&format!("  Havok:    {}/{} converted\n", s.havok_converted, s.havok_total));
    text.push_str(&format!("  Anims:    {}/{} converted\n", s.animations_converted, s.animations_total));
    text.push_str(&format!("  Audio:    {}/{} copied\n", s.audio_copied, s.audio_total));
    text.push_str(&format!("  Scripts:  {} flagged for manual porting\n", s.scripts_flagged));
    text.push_str(&format!("  ESP:      {}\n\n", if s.esp_built { "built" } else { "not built" }));
    if !input.ancestor_summary.is_empty() {
        text.push_str("Asset provenance summary (assets grouped by ancestor record):\n");
        let mut sorted: Vec<_> = input.ancestor_summary.iter().collect();
        sorted.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        for (label, count) in sorted {
            let flag = if *count > 10 { "  [REVIEW]" } else { "" };
            text.push_str(&format!("  {count:4} assets  via {label}{flag}\n"));
        }
        text.push_str(
            "  (Records marked [REVIEW] contributed >10 assets - investigate walker edge policy if unrelated to root weapon)\n\n",
        );
    }
    file.write_all(text.as_bytes())?;
    Ok(path)
}

pub struct FormKeyMapping<'a> {
    pub editor_id: &'a str,
    pub record_type: &'a str,
    pub new_formkey: &'a str,
    pub strategy: &'a str,
}

pub struct ConversionReportInput<'a> {
    pub diagnostics_dir: &'a Path,
    pub mod_name: &'a str,
    pub source_game: &'a str,
    pub target_game: &'a str,
    pub summary: &'a ConversionSummary,
    pub output_plugin_name: &'a str,
    pub mappings: &'a [FormKeyMapping<'a>],
    /// `ConversionDecision.kind.value` of every decision.
    pub decision_kinds: &'a [String],
    pub lvli_entries: &'a [(String, String)],
}

/// Writes `conversion_report.txt` (overwrites); the caller emits the "report written" log line.
pub fn write_conversion_report(input: &ConversionReportInput) -> std::io::Result<PathBuf> {
    let s = input.summary;
    let mut lines: Vec<String> = vec![
        format!("Conversion Report: {} ({} -> {})", input.mod_name, input.source_game, input.target_game),
        format!("Date: {}", now_iso()),
        String::new(),
        "=== Records ===".into(),
        format!("Vanilla remapped:  {}  (matched by EditorID + type in base game)", s.records_vanilla_remapped),
        format!("New allocations:   {}  (assigned to {})", s.records_new_allocated, input.output_plugin_name),
        format!("Total:             {}", s.records_translated),
        String::new(),
    ];
    for m in input.mappings {
        let tag = if m.strategy == "vanilla_remap" { "REMAP" } else { "NEW" };
        lines.push(format!("  [{tag}] {} ({}) -> {}", m.editor_id, m.record_type, m.new_formkey));
    }
    lines.push(String::new());
    lines.extend([
        "=== Assets ===".to_string(),
        format!("NIFs:       {} converted, {} skipped (base game), {} failed", s.nifs_converted, s.nifs_base_game_skipped, s.nifs_failed),
        format!("Textures:   {} converted, {} skipped, {} failed", s.textures_converted, s.textures_base_game_skipped, s.textures_failed),
        format!("Materials:  {} converted, {} skipped, {} failed", s.materials_converted, s.materials_base_game_skipped, s.materials_failed),
        format!("Animations: {} converted, {} skipped, {} failed", s.animations_converted, s.animations_base_game_skipped, s.animations_failed),
        format!("Havok:      {} converted, {} skipped, {} failed", s.havok_converted, s.havok_base_game_skipped, s.havok_failed),
        format!("Audio:      {} copied, {} skipped, {} failed", s.audio_copied, s.audio_base_game_skipped, s.audio_failed),
        String::new(),
        "FormKey map: formkey_map.json".into(),
        "Asset map:   asset_map.json".into(),
        String::new(),
        "=== Conversion Decisions ===".into(),
    ]);
    let mut by_kind = BTreeMap::<&str, u64>::new();
    for kind in input.decision_kinds {
        *by_kind.entry(kind).or_default() += 1;
    }
    lines.extend(by_kind.into_iter().map(|(kind, count)| format!("{kind}: {count}")));
    lines.push(String::new());
    lines.extend(build_injection_notes_lines(input.lvli_entries));

    crate::util::named_fs::create_dir_all(input.diagnostics_dir)?;
    let path = input.diagnostics_dir.join("conversion_report.txt");
    crate::util::named_fs::write(&path, lines.join("\n"))?;
    Ok(path)
}

/// Writes `asset_map.json` (indent 2, non-ASCII kept); `None` when the map is empty.
pub fn write_asset_map(diagnostics_dir: &Path, asset_map: &Map<String, Value>) -> std::io::Result<Option<PathBuf>> {
    if asset_map.is_empty() {
        return Ok(None);
    }
    crate::util::named_fs::create_dir_all(diagnostics_dir)?;
    let path = diagnostics_dir.join("asset_map.json");
    crate::util::named_fs::write(&path, serde_json::to_string_pretty(asset_map).map_err(std::io::Error::other)?)?;
    Ok(Some(path))
}
