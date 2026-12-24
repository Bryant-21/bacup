use super::*;
use crate::fnv_legacy_scripting::vmad::{
    VmadTarget, build_scpt_vmad_intents_with_compiled_evidence, synthesize_vmad,
};
use crate::source_rig::{
    CreatureNpcScriptAttachment, CreatureSourceRecordReference, CreatureTargetRecordReference,
    SourceCreatureIdentity, TargetFormKey,
};

impl ConversionRun {
    pub(crate) fn compiled_fnv_creature_script_attachment(
        &self,
        source_scpt: FormKey,
        target_npc: FormKey,
    ) -> Result<CreatureNpcScriptAttachment, RunError> {
        if !matches!(self.source, Game::Fnv | Game::Fo3 | Game::Oblivion)
            || self.target != Game::Fo4
            || !self.is_admitted_creature_dependency(source_scpt, SigCode(*b"SCPT"))
            || self.legacy.fnv_skipped_creature_scripts.contains(&source_scpt)
        {
            return Err(RunError::InvalidConfig(
                "creature script attachment requires an admitted FNV, FO3 or Oblivion SCPT".into(),
            ));
        }
        let source_text = form_key_to_legacy_str(source_scpt, &self.interner).ok_or_else(|| {
            RunError::InvalidConfig("creature script source plugin is unresolved".into())
        })?;
        let target_text = form_key_to_legacy_str(target_npc, &self.interner).ok_or_else(|| {
            RunError::InvalidConfig("creature script target plugin is unresolved".into())
        })?;
        let intents = build_scpt_vmad_intents_with_compiled_evidence(
            &[VmadTarget {
                target_form_key: target_text,
                source_scpt_form_key: source_text.clone(),
            }],
            &self.legacy.fnv_pending_vmad_scripts,
            &self.legacy.fnv_quest_runtime_compiler_evidence,
        )
        .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        let [intent] = intents.as_slice() else {
            return Err(RunError::InvalidConfig(format!(
                "creature script {source_text} has no compiled binding for its generated NPC"
            )));
        };
        if !self.legacy.fnv_pending_vmad_scripts.iter().any(|script| {
            script.script_class_name.eq_ignore_ascii_case(&intent.script_class_name)
                && matches!(script.papyrus_type, crate::fnv_legacy_scripting::script_synthesizer::PapyrusType::Actor | crate::fnv_legacy_scripting::script_synthesizer::PapyrusType::ObjectReference)
        }) {
            return Err(RunError::InvalidConfig(format!("creature script {source_text} cannot attach to an NPC")));
        }
        let mut dependencies = Vec::new();
        for property in &intent.properties {
            let text = property
                .value
                .as_ref()
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    RunError::InvalidConfig(format!(
                        "creature script property {} lacks its target FormKey",
                        property.name
                    ))
                })?;
            let key = parse_legacy_form_key_text(text, &self.interner)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))?;
            let signature = if let Some(record) = self.read_target_record_if_available(key)? {
                record.sig.as_str().to_string()
            } else if property.prop_type.eq_ignore_ascii_case("ActorValue")
                && crate::fnv_legacy_scripting::actor_value_bindings::native_actor_value_binding(
                    &property.name,
                )
                .is_some_and(|(_, expected)| expected.eq_ignore_ascii_case(text))
            {
                "AVIF".into()
            } else if self.legacy.creature_primary_npc_reservations.iter().any(|creature| creature.target == key) {
                // A creature script that counts its own kind: those actors are written in this script's batch, so the property stays empty instead of failing every creature.
                continue;
            } else {
                return Err(RunError::InvalidConfig(format!(
                    "creature script property {} target {text} is unavailable",
                    property.name
                )));
            };
            let plugin = self.interner.resolve(key.plugin).ok_or_else(|| {
                RunError::InvalidConfig("creature script property plugin is unresolved".into())
            })?;
            dependencies.push(CreatureTargetRecordReference::new(
                signature,
                TargetFormKey::new(key.local, plugin),
            ));
        }
        let (plugin_name, target_masters) = plugin_context_for_handle(self.target_handle_id)?;
        if !self
            .interner
            .resolve(target_npc.plugin)
            .is_some_and(|plugin| plugin.eq_ignore_ascii_case(&plugin_name))
        {
            return Err(RunError::InvalidConfig(
                "generated creature script target must belong to the output plugin".into(),
            ));
        }
        let mut payload =
            synthesize_vmad(intent).map_err(|error| RunError::InvalidConfig(error.to_string()))?;
        payload["Version"] = serde_json::json!(6);
        let target_vmad = esp_authoring_core::plugin_runtime::build_vmad_bytes_from_payload(
            &payload,
            &target_masters,
            &plugin_name,
        )
        .ok_or_else(|| {
            RunError::InvalidConfig(format!(
                "cannot encode creature script {source_text} with the actual target masters"
            ))
        })?;
        Ok(CreatureNpcScriptAttachment {
            source_script: CreatureSourceRecordReference {
                source_identity: SourceCreatureIdentity {
                    namespace: self.source.as_str().into(),
                    plugin: self.interner.resolve(source_scpt.plugin).unwrap().into(),
                    local_form_id: source_scpt.local,
                },
                signature: "SCPT".into(),
            },
            target_vmad,
            dependencies,
            target_masters,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store2::source::test_fixture::{group, plugin, record, subrecord};
    use esp_authoring_core::plugin_runtime::{
        parse_plugin_file, plugin_handle_add_master_native, plugin_handle_close_native,
        plugin_handle_new_native, plugin_handle_store_ref,
    };

    fn load_source_handle(path: &std::path::Path, game: &str) -> u64 {
        let parsed = parse_plugin_file(&path.to_string_lossy(), Some(game.to_string()), true).unwrap();
        let handle = plugin_handle_new_native(&parsed.plugin_name, Some(game)).unwrap();
        let mut store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get_mut(&handle).unwrap();
        slot.parsed = parsed;
        slot.invalidate_sections();
        handle
    }
    fn fresh_target_handle() -> u64 {
        plugin_handle_new_native("Out.esm", Some("fo4")).unwrap()
    }

    #[test]
    fn creature_script_reconciliation_accepts_compiled_scripts_without_current_targets() {
        use crate::fnv_legacy_scripting::script_synthesizer::{
            PapyrusType, ScriptCompileStatus, ScriptTerminalStatus, TranslatedScript,
        };
        use crate::fnv_legacy_scripting::vmad::CompiledScriptEvidence;

        let source = plugin_handle_new_native("FalloutNV.esm", Some("fnv")).unwrap();
        let target = fresh_target_handle();
        let owned = create_run(RunParams {
            source: Game::Fnv,
            target: Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Out.esm".into(),
                ..Default::default()
            },
        })
        .unwrap();
        owned.with(|run| {
            let source_key = FormKey { local: 0x5037A6, plugin: run.interner.intern("FalloutNV.esm") };
            run.install_creature_dependency_admissions(vec![CreatureDependencyAdmission {
                source_form_key: source_key,
                source_signature: SigCode(*b"SCPT"),
                owner_family_ids: vec!["candidate:503ED2@FalloutNV.esm".into()],
                legacy_idle: None,
            }]).unwrap();
            run.legacy.fnv_pending_vmad_scripts.push(TranslatedScript {
                source_editor_id: "DLC04LabProtectronSCRIPT".into(),
                source_form_key: "5037A6:FalloutNV.esm".into(),
                script_class_name: "FNV_FO3_S_5037A6".into(),
                papyrus_type: PapyrusType::ObjectReference,
                psc_text: String::new(),
                properties: vec![],
                package_data_aliases: vec![],
                dedicated_topics: vec![],
                deferred_creature_quest: None,
                compile_status: ScriptCompileStatus::SourceGeneratedPendingCompile,
                terminal_status: ScriptTerminalStatus::SourceGeneratedPendingCompile,
            });
            let mut evidence = CompiledScriptEvidence {
                class_name: "fnv_fo3_s_5037a6".into(),
                relative_pex_path: "data/Scripts/FNV_FO3_S_5037A6.pex".into(),
                compiled_success: false,
            };
            evidence.compiled_success = true;
            let (intents, attached, _, _) = run.reconcile_fnv_compiled_scripts(&[evidence.clone()]).unwrap();
            assert!(intents.is_empty());
            assert!(!attached);
            assert!(run.legacy.creature_dependency_terminals.contains(&source_key));
            assert!(!run.legacy.fnv_skipped_creature_scripts.contains(&source_key));
            assert_eq!(run.legacy.fnv_quest_runtime_compiler_evidence.len(), 1);

            run.legacy.fnv_pending_vmad_targets.push(("002000:Out.esm".into(), "5037A6:FalloutNV.esm".into()));
            let (intents, _, _, _) = run.reconcile_fnv_compiled_scripts(&[evidence.clone()]).unwrap();
            assert!(intents.is_empty());
            assert!(run.warnings.iter().filter_map(|w| run.interner.resolve(*w)).any(|w| w.starts_with("fnv_vmad_target_missing:Out.esm:002000")));
            run.legacy.fnv_pending_vmad_targets.clear();
            run.legacy.creature_dependency_terminals.clear();
            evidence.relative_pex_path = " ".into();
            run.reconcile_fnv_compiled_scripts(&[evidence]).unwrap();
            assert!(run.legacy.fnv_skipped_creature_scripts.contains(&source_key));
            assert!(run.warnings.iter().filter_map(|w| run.interner.resolve(*w)).any(|w| w.starts_with("fnv_creature_script_uncompiled:5037A6")));
            run.validate_creature_dependency_publication().unwrap();
            let temp = tempfile::tempdir().unwrap();
            run.write_fnv_creature_script_publication(temp.path(), &temp.path().join("scripts.json")).unwrap();
            assert!(run.compiled_fnv_creature_script_attachment(source_key, source_key).is_err());
            Ok::<_, RunError>(())
        }).unwrap();
        drop(owned);
        plugin_handle_close_native(source);
        plugin_handle_close_native(target);
    }

    #[test]
    #[ignore = "requires generated Fallout 4 Papyrus headers"]
    fn generated_creature_script_vmad_requires_compilation_and_keeps_exact_master_identities() {
        use crate::fnv_legacy_scripting::script_synthesizer::{
            PapyrusType, ScriptCompileStatus, ScriptTerminalStatus, TranslatedProperty,
            TranslatedScript,
        };
        let temp = tempfile::tempdir().unwrap();
        let source_path = temp.path().join("FalloutNV.esm");
        std::fs::write(&source_path, plugin(&[], &[])).unwrap();
        let source = load_source_handle(&source_path, "fnv");
        let mut masters = Vec::new();
        for name in ["First.esm", "Second.esm"] {
            let path = temp.path().join(name);
            std::fs::write(
                &path,
                plugin(
                    &["Fallout4.esm"],
                    &[group(
                        b"FLST",
                        0,
                        &[record(
                            b"FLST",
                            0x01001000,
                            0,
                            &subrecord(b"EDID", b"B21_ExactList\0"),
                        )],
                    )],
                ),
            )
            .unwrap();
            masters.push(load_source_handle(&path, "fo4"));
        }
        let target = fresh_target_handle();
        for name in ["Fallout4.esm", "Second.esm", "First.esm"] {
            plugin_handle_add_master_native(target, name, None).unwrap();
        }
        let owned = create_run(RunParams {
            source: Game::Fnv,
            target: Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: masters.clone(),
            config: RunConfig {
                output_plugin_name: "Out.esm".into(),
                target_master_names: vec![
                    "Fallout4.esm".into(),
                    "Second.esm".into(),
                    "First.esm".into(),
                ],
                ..Default::default()
            },
        })
        .unwrap();
        owned.with(|run| {
        let source_key = FormKey { local: 0x1001, plugin: run.interner.intern("FalloutNV.esm") };
        let target_key = FormKey { local: 0x2000, plugin: run.interner.intern("Out.esm") };
        run.install_creature_dependency_admissions(vec![CreatureDependencyAdmission {
            source_form_key: source_key, source_signature: SigCode(*b"SCPT"), owner_family_ids: vec!["probe".into()], legacy_idle: None,
        }])?;
        let psc = "ScriptName B21_S_001001 extends Actor\nFormList Property FirstList Auto\nFormList Property SecondList Auto\nEvent OnLoad()\nEndEvent\n";
        run.legacy.fnv_pending_vmad_scripts.push(TranslatedScript {
            source_editor_id: "B21_ScriptProbe".into(), source_form_key: "001001:FalloutNV.esm".into(), script_class_name: "B21_S_001001".into(), papyrus_type: PapyrusType::Actor, psc_text: psc.into(),
            properties: [("FirstList", "First.esm"), ("SecondList", "Second.esm")].into_iter().map(|(name, plugin)| TranslatedProperty {
                source_name: name.into(), papyrus_name: name.into(), papyrus_type: "FormList".into(), source_form_key: format!("001000:{plugin}"), target_form_key: Some(format!("001000:{plugin}")),
            }).collect(),
            package_data_aliases: vec![], dedicated_topics: vec![], deferred_creature_quest: None,
            compile_status: ScriptCompileStatus::SourceGeneratedPendingCompile, terminal_status: ScriptTerminalStatus::SourceGeneratedPendingCompile,
        });
        assert!(run.compiled_fnv_creature_script_attachment(source_key, target_key).is_err());
        let compiled = papyrus_core::compiler::compile_source(psc, &[std::env::var("B21_FO4_PAPYRUS_HEADERS").unwrap()], papyrus_core::profile::Game::Fo4, None);
        assert!(compiled.ok, "{:?}", compiled.diagnostics);
        run.legacy.fnv_quest_runtime_compiler_evidence.push(crate::fnv_legacy_scripting::vmad::CompiledScriptEvidence { class_name: "B21_S_001001".into(), compiled_success: true, relative_pex_path: "Scripts/B21_S_001001.pex".into() });
        let attachment = run.compiled_fnv_creature_script_attachment(source_key, target_key)?;
        assert_eq!(attachment.target_masters, ["Fallout4.esm", "Second.esm", "First.esm"]);
        assert_eq!(attachment.dependencies.len(), 2);
        let decoded = esp_authoring_core::plugin_runtime::authoring::authoring_serialize::compact_vmad_payload_json(&attachment.target_vmad, &attachment.target_masters, "Out.esm", Some("NPC_")).unwrap();
        for (index, plugin) in [(0, "First.esm"), (1, "Second.esm")] {
            let reference = &decoded["Scripts"][0]["Properties"][index]["Value"]["FormID"]["reference"];
            assert_eq!(reference["plugin"], plugin, "{decoded}");
            assert_eq!(reference["object_id"], "001000", "{decoded}");
        }
        assert_eq!(u16::from_le_bytes(attachment.target_vmad[..2].try_into().unwrap()), 6);
        run.source = Game::Oblivion;
        let oblivion = run.compiled_fnv_creature_script_attachment(source_key, target_key)?;
        assert_eq!(oblivion.target_vmad, attachment.target_vmad);
        assert_eq!(oblivion.source_script.source_identity.namespace, "oblivion");
        run.reconcile_fnv_compiled_scripts(&[]).unwrap();
        assert!(run.legacy.fnv_skipped_creature_scripts.contains(&source_key));
        run.validate_creature_dependency_publication()?;
        assert!(run.compiled_fnv_creature_script_attachment(source_key, target_key).is_err());
        run.legacy.fnv_skipped_creature_scripts.clear();
        run.legacy.fnv_quest_runtime_compiler_evidence.push(crate::fnv_legacy_scripting::vmad::CompiledScriptEvidence { class_name: "B21_S_001001".into(), compiled_success: true, relative_pex_path: "Scripts/B21_S_001001.pex".into() });
        run.legacy.fnv_pending_vmad_scripts[0].properties[0].target_form_key = Some("001001:First.esm".into());
        assert!(run.compiled_fnv_creature_script_attachment(source_key, target_key).is_err());
        // A creature not yet written is still bound, and is not a dependency.
        let kin = FormKey { local: 0x1001, plugin: run.interner.intern("First.esm") };
        run.legacy.creature_primary_npc_reservations = vec![CreaturePrimaryNpcReservation { source: source_key, target: kin }];
        assert_eq!(run.compiled_fnv_creature_script_attachment(source_key, target_key)?.dependencies.len(), 1);
        Ok::<_, RunError>(())
    }).unwrap();
        drop(owned);
        for handle in masters.into_iter().chain([source, target]) {
            plugin_handle_close_native(handle);
        }
    }
}
