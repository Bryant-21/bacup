//! Writes each non-empty `psc_text` of the translated SCPT/QUST/INFO/SCEN results to
//! `<mod_path>/Source/User/<class_name>.psc` (UTF-8, overwriting). Translation stays I/O-free so synthesizers can be
//! unit-tested; an empty `mod_path` (tests, handle-only runs) makes emission a no-op. Class names derive from the source
//! record, so reruns write identical files.

use std::path::{Path, PathBuf};

use serde::Serialize;

#[cfg(test)]
use super::dialogue::InfoFragmentPhase;
use super::dialogue::TranslatedInfo;
use super::quest::TranslatedQuest;
use super::scene::TranslatedScene;
use super::script_synthesizer::{PackageDataAliasContract, TranslatedScript};

#[path = "slice_semantics.rs"]
mod slice_semantics;

#[derive(Debug, Default, Clone)]
pub struct PscEmitReport {
    pub files_written: u32,
    /// Expected files skipped because the source was malformed, `psc_text` was empty, or `mod_path` was unset.
    pub files_skipped: u32,
    pub errors: Vec<String>,
    /// Exact generated-source manifest consumed by the FNV compile phase.
    pub generated_psc_classes: Vec<GeneratedPscClass>,
    /// Dynamic QUST data aliases required to preserve source AddScriptPackage calls.
    pub package_data_aliases: Vec<PackageDataAliasContract>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GeneratedPscClass {
    pub class_name: String,
    pub relative_source_path: String,
    pub kind: String,
    pub required: bool,
}

/// I/O failures accumulate in `errors` instead of panicking. An empty `mod_path` skips emission and counts every
/// expected PSC in `files_skipped`.
pub fn emit_psc_files(
    mod_path: &Path,
    scripts: &[TranslatedScript],
    quests: &[TranslatedQuest],
    infos: &[TranslatedInfo],
    scenes: &[TranslatedScene],
) -> PscEmitReport {
    let mut report = PscEmitReport::default();

    if mod_path.as_os_str().is_empty() {
        let total = scripts.len()
            + quests.len()
            + infos
                .iter()
                .filter(|info| info_has_psc_candidate(info))
                .count()
            + scenes.len();
        report.files_skipped = total as u32;
        return report;
    }

    let out_dir = mod_path.join("Scripts").join("Source").join("User");

    for s in scripts {
        write_one(
            &out_dir,
            &s.script_class_name,
            &s.psc_text,
            "scpt",
            &mut report,
        );
    }
    for q in quests {
        write_one(
            &out_dir,
            &q.fragment_class_name,
            &q.fragment_psc_text,
            "quest-fragment",
            &mut report,
        );
    }
    for i in infos {
        match (&i.fragment_class_name, &i.fragment_psc_text) {
            (Some(class_name), Some(text)) => {
                write_one(
                    &out_dir,
                    class_name,
                    text,
                    "topic-info-fragment",
                    &mut report,
                );
            }
            (None, None) => {}
            _ => report.files_skipped += 1,
        }
    }
    for s in scenes {
        write_one(
            &out_dir,
            &s.fragment_class_name,
            &s.fragment_psc_text,
            "scene-fragment",
            &mut report,
        );
    }
    report.package_data_aliases = scripts
        .iter()
        .flat_map(|script| script.package_data_aliases.iter().cloned())
        .collect();
    let compatibility_sources = slice_semantics::compatibility_sources(scripts, quests)
        .into_iter()
        .filter(|(class_name, _)| !class_name.ends_with("_TecMineHostageEscapeAlias"))
        .collect::<Vec<_>>();
    for (class_name, source) in &compatibility_sources {
        write_one(
            &out_dir,
            class_name,
            source,
            "fnv-slice-compatibility",
            &mut report,
        );
    }

    report
        .generated_psc_classes
        .sort_by(|left, right| left.class_name.cmp(&right.class_name));
    if !report.generated_psc_classes.is_empty() {
        write_manifest(&out_dir, &mut report);
    }
    if !compatibility_sources.is_empty() {
        write_slice_integration_manifest(&out_dir, &mut report);
    }
    if !report.package_data_aliases.is_empty() {
        write_package_data_alias_manifest(&out_dir, &mut report);
    }
    let deferred = scripts.iter().filter_map(|script| script.deferred_creature_quest.as_ref()).collect::<Vec<_>>();
    if !deferred.is_empty() {
        let path = out_dir.join("fnv_deferred_creature_quests.json");
        let result = serde_json::to_vec_pretty(&deferred).map_err(|error| error.to_string())
            .and_then(|bytes| std::fs::write(&path, bytes).map_err(|error| error.to_string()));
        if let Err(error) = result {
            report.errors.push(format!("write deferred creature quest audit {}: {error}", path.display()));
        }
    }

    report
}

fn info_has_psc_candidate(info: &TranslatedInfo) -> bool {
    info.fragment_class_name.is_some() || info.fragment_psc_text.is_some()
}

fn write_package_data_alias_manifest(out_dir: &Path, report: &mut PscEmitReport) {
    let path = out_dir.join("fnv_package_data_alias_manifest.json");
    let bytes = match serde_json::to_vec_pretty(&report.package_data_aliases) {
        Ok(bytes) => bytes,
        Err(error) => {
            report.errors.push(format!(
                "psc_emission: serialize package data alias manifest failed: {error}"
            ));
            return;
        }
    };
    if let Err(error) = std::fs::write(&path, bytes) {
        report.errors.push(format!(
            "psc_emission: write {} failed: {error}",
            path.display()
        ));
    }
}

fn write_slice_integration_manifest(out_dir: &Path, report: &mut PscEmitReport) {
    let path = out_dir.join("fnv_slice_integration_manifest.json");
    let mut requirements = match serde_json::to_value(slice_semantics::integration_requirements()) {
        Ok(value) => value,
        Err(error) => {
            report.errors.push(format!(
                "psc_emission: serialize FNV slice integration manifest failed: {error}"
            ));
            return;
        }
    };
    if let Some(rows) = requirements.as_array_mut() {
        for row in rows {
            let source = row.get("source_record").and_then(serde_json::Value::as_str);
            if matches!(
                source,
                Some("PACK 1231B6 TecMineHostageEscape")
                    | Some("PACK 13289E TechaticupNCRRenoldsDialoguePackage")
            ) {
                row["target_record_type"] =
                    serde_json::json!("QUST unfilled data alias + SCPT VMAD");
                row["operation"] = serde_json::json!(
                    "set ALPC to the mapped PACK; bind ReferenceAlias property; ApplyToRef(actor) then EvaluatePackage(true)"
                );
                row["helper_class_suffix"] = serde_json::json!("");
            }
        }
    }
    let bytes = match serde_json::to_vec_pretty(&requirements) {
        Ok(bytes) => bytes,
        Err(error) => {
            report.errors.push(format!(
                "psc_emission: serialize FNV slice integration manifest failed: {error}"
            ));
            return;
        }
    };
    if let Err(error) = std::fs::write(&path, bytes) {
        report.errors.push(format!(
            "psc_emission: write {} failed: {error}",
            path.display()
        ));
    }
}

/// One more generated script beside [`emit_psc_files`]' (same report, manifest rewritten).
pub fn emit_generated_psc(mod_path: &Path, class_name: &str, text: &str, kind: &str, report: &mut PscEmitReport) {
    emit_generated_pscs(mod_path, [(class_name, text)], kind, report);
}

/// [`emit_generated_psc`] for many scripts of one kind, rewriting the manifest once.
pub fn emit_generated_pscs<'a>(mod_path: &Path, scripts: impl IntoIterator<Item = (&'a str, &'a str)>, kind: &str, report: &mut PscEmitReport) {
    let mut scripts = scripts.into_iter().peekable();
    if scripts.peek().is_none() {
        return;
    }
    if mod_path.as_os_str().is_empty() {
        report.files_skipped += scripts.count() as u32;
        return;
    }
    let out_dir = mod_path.join("Scripts").join("Source").join("User");
    for (class_name, text) in scripts {
        write_one(&out_dir, class_name, text, kind, report);
    }
    report.generated_psc_classes.sort_by(|left, right| left.class_name.cmp(&right.class_name));
    write_manifest(&out_dir, report);
}

/// Entries of a list a single call can name; a power armor suit has five body pieces.
const LISTED_PIECES: usize = 5;

/// No leveled list is ever carried or worn, so a script testing or taking one means its entries: frame power armor makes
/// each legacy suit the list of its body pieces, torso first (`conv_rules_fo76::misc::frame_power_armor`), and the torso
/// stands for the suit.
/// shortcut: a removal takes the first [`LISTED_PIECES`] entries (a longer list keeps the rest); upgrade with a Fusion
/// helper if a script removes a longer list.
pub(crate) fn listed_items(text: &str) -> std::borrow::Cow<'_, str> {
    static LIST: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?m)^LeveledItem Property (\w+)").unwrap());
    let names = LIST.captures_iter(text).map(|list| regex::escape(&list[1])).collect::<Vec<_>>().join("|");
    if names.is_empty() {
        return text.into();
    }
    let tests = regex::Regex::new(&format!(r"(?i)\.(IsEquipped|GetItemCount)\(({names})\)")).unwrap();
    let text = tests.replace_all(text, ".$1(Fusion:SKSE.GetNthForm($2, 0))");
    let removals = regex::Regex::new(&format!(r"(?im)^([ \t]*)(.+)\.RemoveItem\(({names}), ([^,()\r\n]+)\)(\r?)$")).unwrap();
    removals
        .replace_all(&text, |call: &regex::Captures| {
            let line = |entry| format!("{}{}.RemoveItem(Fusion:SKSE.GetNthForm({}, {entry}), {}){}", &call[1], &call[2], &call[3], &call[4], &call[5]);
            (0..LISTED_PIECES).map(line).collect::<Vec<_>>().join("\n")
        })
        .into_owned()
        .into()
}

/// Skips empty `text`; creates `out_dir` lazily.
fn write_one(out_dir: &Path, class_name: &str, text: &str, kind: &str, report: &mut PscEmitReport) {
    if text.is_empty() {
        report.files_skipped += 1;
        return;
    }
    let text = &*listed_items(text);
    if let Err(e) = ensure_dir(out_dir) {
        report.errors.push(format!(
            "psc_emission: create {} failed: {e}",
            out_dir.display()
        ));
        return;
    }
    // A namespaced class (`FNVUDF:Name`) lives in its namespace folder.
    let relative = class_name.replace(':', "/");
    let psc_path: PathBuf = out_dir.join(format!("{relative}.psc"));
    if let Some(parent) = psc_path.parent()
        && let Err(e) = ensure_dir(parent)
    {
        report.errors.push(format!("psc_emission: create {} failed: {e}", parent.display()));
        return;
    }
    match std::fs::write(&psc_path, text) {
        Ok(()) => {
            if let Some(mod_root) = out_dir.ancestors().nth(3)
                && let Err(error) = crate::mcm::write_files(mod_root, text)
            {
                report.errors.push(format!("psc_emission: write MCM files for {class_name} failed: {error}"));
            }
            report.files_written += 1;
            report.generated_psc_classes.push(GeneratedPscClass {
                class_name: class_name.to_string(),
                relative_source_path: format!("Scripts/Source/User/{relative}.psc"),
                kind: kind.to_string(),
                required: true,
            });
        }
        Err(e) => {
            report.errors.push(format!(
                "psc_emission: write {} failed: {e}",
                psc_path.display()
            ));
        }
    }
}

fn write_manifest(out_dir: &Path, report: &mut PscEmitReport) {
    let path = out_dir.join("fnv_generated_psc_manifest.json");
    let bytes = match serde_json::to_vec_pretty(&report.generated_psc_classes) {
        Ok(bytes) => bytes,
        Err(error) => {
            report
                .errors
                .push(format!("psc_emission: serialize manifest failed: {error}"));
            return;
        }
    };
    if let Err(error) = std::fs::write(&path, bytes) {
        report.errors.push(format!(
            "psc_emission: write {} failed: {error}",
            path.display()
        ));
    }
}

fn ensure_dir(path: &Path) -> std::io::Result<()> {
    if source_vfs::is_dir(&path) {
        Ok(())
    } else {
        std::fs::create_dir_all(path)
    }
}

#[cfg(test)]
mod tests {
    use super::super::script_synthesizer::{PapyrusType, TranslatedScript};
    use super::*;
    use std::path::PathBuf;

    fn make_scpt(class_name: &str, psc_text: &str) -> TranslatedScript {
        TranslatedScript {
            source_editor_id: "TestScript".into(),
            source_form_key: "001234:FNV.esm".into(),
            script_class_name: class_name.into(),
            papyrus_type: PapyrusType::ObjectReference,
            psc_text: psc_text.into(),
            properties: Vec::new(),
            package_data_aliases: Vec::new(),
            dedicated_topics: Vec::new(),
            deferred_creature_quest: None,
            compile_status: super::super::script_synthesizer::ScriptCompileStatus::SourceGeneratedPendingCompile,
            terminal_status: super::super::script_synthesizer::ScriptTerminalStatus::SourceGeneratedPendingCompile,
        }
    }

    fn make_slice_scpt(source_form_key: &str) -> TranslatedScript {
        let mut script = make_scpt("B21_S_123191", "ScriptName B21_S_123191 extends Actor\n");
        script.source_form_key = source_form_key.into();
        script
    }

    fn make_quest(source_form_key: &str, class_name: &str) -> TranslatedQuest {
        TranslatedQuest {
            source_editor_id: "SourceQuestEidMetadata".into(),
            source_form_key: source_form_key.into(),
            fragment_class_name: class_name.into(),
            fragment_psc_text: format!("ScriptName {class_name} extends Quest\n"),
            aliases: Vec::new(),
            stage_fragments: Vec::new(),
            fragment_properties: Vec::new(),
            fragment_adaptations: Vec::new(),
            unresolved_reference_names: Vec::new(),
            authoring_record_payload: None,
            warnings: Vec::new(),
        }
    }

    fn make_info(
        source_form_key: &str,
        fragment_class_name: Option<&str>,
        fragment_psc_text: Option<&str>,
    ) -> TranslatedInfo {
        TranslatedInfo {
            source_form_key: source_form_key.into(),
            fragment_class_name: fragment_class_name.map(str::to_string),
            fragment_psc_text: fragment_psc_text.map(str::to_string),
            fragment_phases: Vec::new(),
            fragment_properties: Vec::new(),
            voice_target_path: String::new(),
            voice_source_path: String::new(),
            authoring_record_payload: None,
            warnings: Vec::new(),
            barter: false,
        }
    }

    #[test]
    fn a_script_testing_or_taking_a_list_means_its_pieces() {
        let psc = "LeveledItem Property ArmorPowerT51b Auto Const\nArmor Property ArmorLeather Auto Const\n\nEvent OnLoad()\n    If (Self.GetItemCount(armorpowert51b) >= 1) && (Self as Actor).IsEquipped(ArmorPowerT51b)\n        Game.GetPlayer().RemoveItem(ArmorPowerT51b, 1)\n        Game.GetPlayer().RemoveItem(ArmorLeather, 1)\n    EndIf\n    Self.AddItem(ArmorPowerT51b, 1)\nEndEvent\n";
        let out = listed_items(psc);
        assert!(out.contains("If (Self.GetItemCount(Fusion:SKSE.GetNthForm(armorpowert51b, 0)) >= 1) && (Self as Actor).IsEquipped(Fusion:SKSE.GetNthForm(ArmorPowerT51b, 0))"), "{out}");
        assert!(out.contains("        Game.GetPlayer().RemoveItem(Fusion:SKSE.GetNthForm(ArmorPowerT51b, 0), 1)\n        Game.GetPlayer().RemoveItem(Fusion:SKSE.GetNthForm(ArmorPowerT51b, 1), 1)"), "{out}");
        assert_eq!(out.matches("RemoveItem(Fusion:SKSE.GetNthForm(ArmorPowerT51b").count(), LISTED_PIECES, "{out}");
        assert!(out.contains("Game.GetPlayer().RemoveItem(ArmorLeather, 1)") && out.contains("Self.AddItem(ArmorPowerT51b, 1)"), "{out}");
        assert!(matches!(listed_items("Armor Property ArmorLeather Auto Const\n"), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn emits_psc_files_for_every_kind_under_source_user() {
        {
            let dir = tempfile::tempdir().unwrap();
            let scripts = vec![
                make_scpt(
                    "B21_S_001234",
                    "ScriptName B21_S_001234 extends ObjectReference\n",
                ),
                make_scpt(
                    "B21_S_001235",
                    "ScriptName B21_S_001235 extends ObjectReference\n",
                ),
            ];
            let report = emit_psc_files(dir.path(), &scripts, &[], &[], &[]);
            assert_eq!(report.files_written, 2);
            assert_eq!(report.files_skipped, 0);
            assert!(report.errors.is_empty());

            let out_dir = dir.path().join("Scripts").join("Source").join("User");
            assert!(out_dir.join("B21_S_001234.psc").is_file());
            assert!(out_dir.join("B21_S_001235.psc").is_file());

            let content = source_vfs::read_to_string(out_dir.join("B21_S_001234.psc")).unwrap();
            assert!(content.contains("ScriptName B21_S_001234"));
        }
        {
            let dir = tempfile::tempdir().unwrap();
            let info = TranslatedInfo {
                source_form_key: "001234:FNV.esm".into(),
                fragment_class_name: Some("TIF__001234".into()),
                fragment_psc_text: Some("ScriptName TIF__001234 extends TopicInfo\n".into()),
                fragment_phases: vec![InfoFragmentPhase::Begin],
                fragment_properties: Vec::new(),
                voice_target_path: String::new(),
                voice_source_path: String::new(),
                authoring_record_payload: None,
                warnings: Vec::new(),
                barter: false,
            };
            let report = emit_psc_files(dir.path(), &[], &[], &[info], &[]);
            assert_eq!(report.files_written, 1);
            assert_eq!(report.files_skipped, 0);
            let out = dir
                .path()
                .join("Scripts")
                .join("Source")
                .join("User")
                .join("TIF__001234.psc");
            assert!(out.is_file());
        }
        {
            let dir = tempfile::tempdir().unwrap();
            let scripts = vec![make_scpt("Script1", "body1")];
            let infos = vec![TranslatedInfo {
                source_form_key: "002:FNV.esm".into(),
                fragment_class_name: Some("Info1".into()),
                fragment_psc_text: Some("body-info".into()),
                fragment_phases: vec![InfoFragmentPhase::Begin],
                fragment_properties: Vec::new(),
                voice_target_path: String::new(),
                voice_source_path: String::new(),
                authoring_record_payload: None,
                warnings: Vec::new(),
                barter: false,
            }];
            let report = emit_psc_files(dir.path(), &scripts, &[], &infos, &[]);
            assert_eq!(report.files_written, 2);
            assert_eq!(report.files_skipped, 0);
        }
        {
            let dir = tempfile::tempdir().unwrap();
            let nested = dir.path().join("a").join("b").join("c");
            assert!(!nested.exists());
            ensure_dir(&nested).unwrap();
            assert!(nested.is_dir());
            ensure_dir(&nested).unwrap();
        }
    }

    #[test]
    fn psc_emission_skips_empty_or_fragmentless_inputs() {
        {
            let scripts = vec![make_scpt("B21_S_001234", "body")];
            let empty: PathBuf = PathBuf::new();
            let report = emit_psc_files(&empty, &scripts, &[], &[], &[]);
            assert_eq!(report.files_written, 0);
            assert_eq!(report.files_skipped, 1);
            assert!(report.errors.is_empty());
        }
        {
            let dir = tempfile::tempdir().unwrap();
            let scripts = vec![make_scpt("B21_S_001234", "")];
            let report = emit_psc_files(dir.path(), &scripts, &[], &[], &[]);
            assert_eq!(report.files_written, 0);
            assert_eq!(report.files_skipped, 1);
            // Out dir not necessarily created when no real writes happen.
            assert!(
                !dir.path()
                    .join("Scripts")
                    .join("Source")
                    .join("User")
                    .join("B21_S_001234.psc")
                    .exists()
            );
        }
        {
            let dir = tempfile::tempdir().unwrap();
            let info = make_info("001234:FNV.esm", None, None);
            let report = emit_psc_files(dir.path(), &[], &[], &[info], &[]);
            assert_eq!(report.files_written, 0);
            assert_eq!(report.files_skipped, 0);
            assert!(report.generated_psc_classes.is_empty());
        }
        {
            let dir = tempfile::tempdir().unwrap();
            let infos = vec![
                make_info("001234:FNV.esm", Some("TIF__001234"), None),
                make_info(
                    "001235:FNV.esm",
                    None,
                    Some("ScriptName TIF__001235 extends TopicInfo\n"),
                ),
                make_info("001236:FNV.esm", Some("TIF__001236"), Some("")),
            ];
            let report = emit_psc_files(dir.path(), &[], &[], &infos, &[]);
            assert_eq!(report.files_written, 0);
            assert_eq!(report.files_skipped, 3);
            assert!(report.generated_psc_classes.is_empty());
        }

        {
            let dir = tempfile::tempdir().unwrap();
            let infos = vec![
                make_info(
                    "130161:FalloutNV.esm",
                    Some("TIF__130161"),
                    Some("ScriptName TIF__130161 extends TopicInfo\n"),
                ),
                make_info(
                    "134B9B:FalloutNV.esm",
                    Some("TIF__134B9B"),
                    Some("ScriptName TIF__134B9B extends TopicInfo\n"),
                ),
                make_info("15734B:FalloutNV.esm", None, None),
                make_info("15734C:FalloutNV.esm", None, None),
                make_info("15734D:FalloutNV.esm", None, None),
            ];
            let report = emit_psc_files(dir.path(), &[], &[], &infos, &[]);
            assert_eq!(report.files_written, 2);
            assert_eq!(report.files_skipped, 0);
            assert_eq!(
                report
                    .generated_psc_classes
                    .iter()
                    .map(|entry| entry.class_name.as_str())
                    .collect::<Vec<_>>(),
                ["TIF__130161", "TIF__134B9B"]
            );
        }
    }

    #[test]
    fn exact_slice_manifest_filenames_and_script_names_use_the_same_compact_classes() {
        let dir = tempfile::tempdir().unwrap();
        let scripts = [
            (0x11FC64, "FNV_FO3_S_11FC64"),
            (0x123191, "FNV_FO3_S_123191"),
            (0x134491, "FNV_FO3_S_134491"),
            (0x166305, "FNV_FO3_S_166305"),
        ]
        .map(|(local, class_name)| {
            let mut script = make_scpt(
                class_name,
                &format!("ScriptName {class_name} extends Quest\n"),
            );
            script.source_form_key = format!("{local:06X}:FalloutNV.esm");
            script
        });
        let quests = [
            make_quest("06136D:FalloutNV.esm", "QF_FNV_FO3_06136D"),
            make_quest("11F935:FalloutNV.esm", "QF_FNV_FO3_11F935"),
        ];
        let infos = [
            make_info(
                "130161:FalloutNV.esm",
                Some("TIF__130161"),
                Some("ScriptName TIF__130161 extends TopicInfo\n"),
            ),
            make_info(
                "134B9B:FalloutNV.esm",
                Some("TIF__134B9B"),
                Some("ScriptName TIF__134B9B extends TopicInfo\n"),
            ),
        ];
        let report = emit_psc_files(dir.path(), &scripts, &quests, &infos, &[]);
        assert_eq!(report.files_written, 9);
        assert_eq!(report.files_skipped, 0);
        assert!(report.errors.is_empty());

        let expected = [
            "FNV_FO3_FnvSliceCompat",
            "FNV_FO3_S_11FC64",
            "FNV_FO3_S_123191",
            "FNV_FO3_S_134491",
            "FNV_FO3_S_166305",
            "QF_FNV_FO3_06136D",
            "QF_FNV_FO3_11F935",
            "TIF__130161",
            "TIF__134B9B",
        ];
        assert_eq!(
            report
                .generated_psc_classes
                .iter()
                .map(|entry| entry.class_name.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        for entry in &report.generated_psc_classes {
            assert!(entry.class_name.len() <= 38);
            assert_eq!(
                entry.relative_source_path,
                format!("Scripts/Source/User/{}.psc", entry.class_name)
            );
            let source =
                source_vfs::read_to_string(dir.path().join(&entry.relative_source_path)).unwrap();
            assert!(source.starts_with(&format!("ScriptName {} ", entry.class_name)));
        }

        {
            let dir = tempfile::tempdir().unwrap();
            let report = emit_psc_files(
                dir.path(),
                &[make_scpt(
                    "B21_S_001234",
                    "ScriptName B21_S_001234 extends Quest\n",
                )],
                &[],
                &[],
                &[],
            );
            assert_eq!(
                report.generated_psc_classes,
                vec![GeneratedPscClass {
                    class_name: "B21_S_001234".into(),
                    relative_source_path: "Scripts/Source/User/B21_S_001234.psc".into(),
                    kind: "scpt".into(),
                    required: true,
                }]
            );
            let manifest = dir
                .path()
                .join("Scripts/Source/User/fnv_generated_psc_manifest.json");
            assert!(manifest.is_file());
            let payload: serde_json::Value =
                serde_json::from_slice(&source_vfs::read(manifest).unwrap()).unwrap();
            assert_eq!(payload[0]["class_name"], "B21_S_001234");
            assert_eq!(payload[0]["required"], true);
        }
    }

    #[test]
    fn exact_hostage_slice_emits_compilable_helpers_and_runtime_contract() {
        let dir = tempfile::tempdir().unwrap();
        let mut script = make_slice_scpt("123191:FalloutNV.esm");
        script.package_data_aliases = vec![PackageDataAliasContract {
            source_script_form_key: "123191:FalloutNV.esm".into(),
            owner_quest_property: "VTechatticup".into(),
            source_quest_form_key: "11F935:FalloutNV.esm".into(),
            target_quest_form_key: "21F935:Target.esp".into(),
            actor_expression: "Self".into(),
            property_name: "TecMineHostageEscapeData".into(),
            requested_package_property: "TecMineHostageEscape".into(),
            source_package_form_key: "1231B6:FalloutNV.esm".into(),
            target_package_form_key: "2231B6:Target.esp".into(),
            alias_package_subrecord: "ALPC".into(),
            operation: "TecMineHostageEscapeData.ApplyToRef(Self); Self.EvaluatePackage(true)"
                .into(),
        }];
        let report = emit_psc_files(dir.path(), &[script], &[], &[], &[]);
        assert!(report.errors.is_empty());
        let source_root = dir.path().join("Scripts/Source/User");
        assert!(
            !source_root
                .join("B21_TecMineHostageEscapeAlias.psc")
                .exists()
        );
        let compatibility =
            source_vfs::read_to_string(source_root.join("B21_FnvSliceCompat.psc")).unwrap();
        // RepNVNCR lives in B21_LegendsOfTheWasteland, not in the slice's compat quest.
        assert!(!compatibility.contains("RepNVNCR"));
        assert!(compatibility.contains("PCCanUsePowerArmor = abAllowed"));
        let manifest: serde_json::Value = serde_json::from_slice(
            &source_vfs::read(source_root.join("fnv_slice_integration_manifest.json")).unwrap(),
        )
        .unwrap();
        assert!(manifest.as_array().unwrap().iter().any(|row| {
            row["source_record"] == "PACK 13289E TechaticupNCRRenoldsDialoguePackage"
                && row["operation"]
                    == "set ALPC to the mapped PACK; bind ReferenceAlias property; ApplyToRef(actor) then EvaluatePackage(true)"
        }));
        let package_manifest: serde_json::Value = serde_json::from_slice(
            &source_vfs::read(source_root.join("fnv_package_data_alias_manifest.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(package_manifest[0]["alias_package_subrecord"], "ALPC");
        assert_eq!(
            package_manifest[0]["source_package_form_key"],
            "1231B6:FalloutNV.esm"
        );
        assert_eq!(
            package_manifest[0]["target_package_form_key"],
            "2231B6:Target.esp"
        );
    }
}
