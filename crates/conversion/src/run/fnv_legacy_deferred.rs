use super::*;
use crate::fnv_legacy_scripting::from_run::collect_deferred_inputs;

impl ConversionRun {
    pub fn run_fnv_legacy_scripting_from_deferred(
        &mut self,
        mod_prefix: &str,
        source_plugin: &str,
        mod_path: &str,
    ) -> Result<FnvLegacyScriptingResult, FnvScriptingError> {
        let deferred = self
            .deferred
            .iter()
            .filter(|(_, kind)| matches!(kind, DeferredKind::FnvLegacyScripting))
            .map(|(fk, _)| *fk)
            .collect::<Vec<_>>();
        let timing = |run: &Self, step: &str, started: std::time::Instant| {
            let parent = ("parent".to_string(), serde_json::json!("fnv_legacy_scripting"));
            run.event_tx.timing(format!("fnv_legacy_scripting:{step}"), started.elapsed().as_secs_f64(), vec![parent]);
        };
        let started = std::time::Instant::now();
        let mut inputs = collect_deferred_inputs(&mut self.legacy_run(), &deferred)?;
        if self.source != Game::Oblivion {
            for payloads in [&mut inputs.script_records, &mut inputs.quest_records, &mut inputs.info_records, &mut inputs.term_records, &mut inputs.pack_records] {
                self.mark_fnv_known_topics(payloads);
            }
        }
        timing(self, "collect_deferred_inputs", started);
        if matches!(self.source, Game::Fnv | Game::Fo3) {
            self.attach_dialogue_starts(&mut inputs.pack_records)?;
        }
        if self.config.frame_power_armor && matches!(self.source, Game::Fnv | Game::Fo3) {
            let is_suit = |key: &str| self.is_frame_suit(key);
            for records in [&mut inputs.script_records, &mut inputs.quest_records, &mut inputs.info_records, &mut inputs.term_records, &mut inputs.pack_records] {
                for (payload, _) in records.iter_mut() {
                    symbols_name_suits_as_lists(payload, &is_suit);
                }
            }
        }
        if self.source == Game::Oblivion {
            for records in [&mut inputs.script_records, &mut inputs.quest_records, &mut inputs.info_records] {
                for (payload, _) in records.iter_mut() {
                    self.name_tes4_owner_classes(mod_prefix, payload);
                }
            }
        }
        if matches!(self.source, Game::Fnv | Game::Fo3 | Game::Oblivion) {
            let started = std::time::Instant::now();
            let (watchers, escorts) = self.fnv_package_watchers(mod_prefix)?;
            for records in [&mut inputs.script_records, &mut inputs.quest_records, &mut inputs.info_records, &mut inputs.term_records, &mut inputs.pack_records] {
                for (payload, key) in records.iter_mut() {
                    super::fnv_package_watchers::attach_package_watchers(payload, key, &watchers);
                    super::fnv_package_watchers::attach_quest_teammates(payload, key, &escorts);
                }
            }
            let summary = format!(
                "fnv_package_watchers: {} script variables read by package conditions re-evaluate their actors when set; quest escorts stay plain teammates: {escorts:?}",
                watchers.len()
            );
            let symbol = self.interner.intern(&summary);
            self.warnings.push(symbol);
            timing(self, "package_watchers", started);
        }
        if matches!(self.source, Game::Fnv | Game::Fo3) {
            let functions = conv_fnv_scripting::function_map::load_native_function_map().map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
            let found = conv_fnv_scripting::form_ref_members::collect(
                [&inputs.script_records, &inputs.quest_records, &inputs.info_records, &inputs.term_records, &inputs.pack_records].into_iter().flatten().map(|(payload, _)| payload),
                &functions,
            );
            for records in [&mut inputs.script_records, &mut inputs.quest_records, &mut inputs.info_records, &mut inputs.term_records, &mut inputs.pack_records] {
                for (payload, key) in records.iter_mut() {
                    conv_fnv_scripting::form_ref_members::attach(payload, key, &found);
                }
            }
        }
        let conversation_replies =matches!(self.source, Game::Fnv | Game::Fo3).then(|| {
            let topic_of: HashMap<String, String> = inputs.identities.iter().filter_map(|identity| match identity.topology {
                LegacyRecordTopology::TopicChild { source_parent, .. } => Some((identity.source_form_key_text.clone(), form_key_to_legacy_str(source_parent, &self.interner)?)),
                _ => None,
            }).collect();
            conv_fnv_scripting::dialogue::attach_conversation_replies(&mut inputs.info_records, &inputs.dial_records, &topic_of)
        });
        let started = std::time::Instant::now();
        let mut scri_links = self
            .legacy
            .fnv_scri_links
            .iter()
            .map(|link| {
                (
                    link.target_form_key.clone(),
                    link.source_scpt_form_key.clone(),
                )
            })
            .collect::<Vec<_>>();
        for link in &inputs.quest_scri_links {
            if !scri_links.iter().any(|known| known.0.eq_ignore_ascii_case(&link.0)) {
                scri_links.push(link.clone());
            }
        }
        let mut result = self.run_fnv_legacy_scripting(
            mod_prefix,
            source_plugin,
            mod_path,
            &inputs.script_records,
            &inputs.quest_records,
            &inputs.scene_records,
            &inputs.info_records,
            &inputs.dial_records,
            &inputs.term_records,
            &inputs.pack_records,
            &inputs.identities,
            &scri_links,
        )?;
        timing(self, "translate_and_write", started);
        if self.config.user_mod && matches!(self.source, Game::Fnv | Game::Fo3) {
            let base_masters: Vec<String> = self.config.user_mod_base_masters.iter()
                .filter_map(|path| Some(path.file_name()?.to_string_lossy().to_ascii_uppercase())).collect();
            let edited: Vec<String> = inputs.script_records.iter()
                .filter(|(_, key)| key.rsplit_once(':').is_some_and(|(_, plugin)| base_masters.contains(&plugin.to_ascii_uppercase())))
                .map(|(_, key)| key.clone()).collect();
            result.warnings.extend(self.override_base_script_users(&edited)?);
        }
        let receipts = conv_fnv_scripting::receipts::receipt_classes(
            result.translated_scripts.iter().map(|script| script.psc_text.as_str())
                .chain(result.translated_quests.iter().map(|quest| quest.fragment_psc_text.as_str()))
                .chain(result.translated_infos.iter().filter_map(|info| info.fragment_psc_text.as_deref())),
        );
        result.warnings.push(conv_fnv_scripting::receipts::receipt_summary(&receipts));
        if let Some(counts) = conversation_replies {
            let symbol = self.interner.intern(&counts.summary(&inputs.info_records, &result.translated_infos));
            self.warnings.push(symbol);
        }
        let mut dropped = BTreeMap::<String, usize>::new();
        for warning in result.translated_quests.iter().flat_map(|quest| &quest.warnings).filter(|warning| !warning.contains("unconverted")) {
            // `QUST <key> <scope> <signature>: <reason>` → `<signature>: <reason>`.
            let class = warning.splitn(4, ' ').nth(3).unwrap_or(warning);
            *dropped.entry(class.to_string()).or_default() += 1;
        }
        result.warnings.push(format!("fnv_quest_dropped_fields: {} by class: {dropped:?}", dropped.values().sum::<usize>()));
        let mut uncompiled = BTreeMap::<&str, usize>::new();
        for (signature, _, count) in &inputs.uncompiled_result_scripts {
            *uncompiled.entry(signature.as_str()).or_default() += count;
        }
        let first = inputs.uncompiled_result_scripts.iter().take(5).map(|(signature, key, _)| format!("{signature} {key}")).collect::<Vec<_>>();
        result.warnings.push(format!(
            "fnv_uncompiled_result_scripts: {} uncompiled scripts and result scripts run nothing, as in the source; by signature {uncompiled:?}; first {first:?}",
            uncompiled.values().sum::<usize>()
        ));
        let decompiled = format!(
            "fnv_decompiled_scripts: {} compiled-only script blocks (SCDA, no SCTX) converted from decompiled source; {} did not decompile and convert to nothing: {:?}",
            inputs.decompiled_scripts,
            inputs.decompile_failures.len(),
            inputs.decompile_failures
        );
        let symbol = self.interner.intern(&decompiled);
        self.warnings.push(symbol);
        result.warnings.push(decompiled);
        result.skipped_records.extend(inputs.skipped_records);
        let started = std::time::Instant::now();
        let mut variable_scripts = self.fnv_variable_scripts(&inputs.script_records, &self.legacy.fnv_pending_vmad_scripts)?;
        if self.source == Game::Oblivion {
            self.add_tes4_condition_values(&mut variable_scripts)?;
        }
        let counts = self.lower_fnv_script_variable_conditions(&variable_scripts)?;
        timing(self, "script_variable_conditions", started);
        let mut condition_lines = Vec::new();
        for (signature, (records, kept)) in &counts.records {
            condition_lines.push(format!("fnv_script_variable_conditions: {signature} {kept} of {records} records read their GetScriptVariable/GetQuestVariable scripts; the rest keep a never-true row"));
        }
        for (reason, rows) in &counts.unlowered {
            condition_lines.push(format!("fnv_script_variable_conditions: {rows} rows stay never-true: {reason}"));
        }
        condition_lines.extend(counts.unreachable_log_lines());
        // `result.warnings` never reaches regen.log; the run's own warnings do.
        for line in condition_lines {
            let symbol = self.interner.intern(&line);
            self.warnings.push(symbol);
            result.warnings.push(line);
        }
        result.condition_findings = counts.report_lines();
        self.deferred
            .retain(|(_, kind)| !matches!(kind, DeferredKind::FnvLegacyScripting));
        self.legacy.fnv_quest_runtime_component_plans = result.quest_runtime_component_plans.clone();
        self.legacy.fnv_quest_runtime_expected_receipts = result.quest_runtime_expected_receipts.clone();
        self.legacy.fnv_quest_runtime_synthetic_targets = result.quest_runtime_synthetic_targets.clone();
        self.legacy.fnv_quest_runtime_compiler_evidence.clear();
        self.legacy.fnv_quest_runtime_receipts_finalized = false;
        Ok(result)
    }

    /// Inserts translated legacy records in write-rank order and places each under its quest or topic; one outcome per
    /// payload. A record whose placement fails is removed and its children fail too.
    pub(super) fn write_fnv_legacy_records(&mut self, payloads: &[PreparedLegacyRecordPayload]) -> Result<Vec<Result<(), FnvScriptingError>>, FnvScriptingError> {
        let mut outcomes = Vec::with_capacity(payloads.len());
        let (mut placements, mut placed_payloads) = (Vec::new(), Vec::new());
        for payload in payloads {
            let identity = &payload.identity;
            outcomes.push(esp_authoring_core::plugin_runtime::insert_authoring_record_value(self.target_handle_id, &payload.translated_record)
                .map(drop).map_err(|error| FnvScriptingError::Setup(format!(
                    "insert {} {} as {}: {error}", identity.signature, identity.source_form_key_text, identity.target_form_key_text
                ))));
        }
        // FormIDs are encoded only after every insert: an insert that adds a master shifts the output's own
        // index, so an id encoded before it names a record that is no longer there.
        for (position, payload) in payloads.iter().enumerate() {
            if outcomes[position].is_err() {
                continue;
            }
            let identity = &payload.identity;
            let encode = |key| encode_form_key_for_handle(self.target_handle_id, key, &self.interner).map_err(|error| FnvScriptingError::Setup(error.to_string()));
            let target_form_id = encode(identity.target_form_key)?;
            let placement = match identity.topology {
                LegacyRecordTopology::TopLevel => Ok(ExistingAuthoringRecordPlacement::TopLevel),
                LegacyRecordTopology::QuestChild { target_parent, .. } => encode(target_parent).map(|parent_quest_form_id| ExistingAuthoringRecordPlacement::QuestChild { parent_quest_form_id }),
                LegacyRecordTopology::TopicChild { target_parent, .. } => encode(target_parent).map(|parent_dialogue_form_id| ExistingAuthoringRecordPlacement::TopicChild { parent_dialogue_form_id }),
            };
            match placement {
                Ok(placement) => {
                    placements.push((target_form_id, placement));
                    placed_payloads.push(position);
                }
                Err(error) => {
                    let _ = esp_authoring_core::plugin_runtime::plugin_handle_remove_record_native(self.target_handle_id, target_form_id);
                    outcomes[position] = Err(error);
                }
            }
        }
        let placed = crate::target_write::place_inserted_records_native(self.target_handle_id, &placements)
            .map_err(|error| FnvScriptingError::Setup(format!("place legacy records: {error}")))?;
        for (position, placed) in placed_payloads.into_iter().zip(placed) {
            if !placed {
                let identity = &payloads[position].identity;
                outcomes[position] = Err(FnvScriptingError::Setup(format!("place {} {} failed: the record or its target parent is absent", identity.signature, identity.target_form_key_text)));
            }
        }
        Ok(outcomes)
    }

    /// Lowers FNV/FO3 quests; stage result scripts become one fragment script per quest. A quest that cannot be lowered is a receipt.
    pub(super) fn lower_fnv_quests(
        &mut self,
        ctx: &mut FnvLegacyScriptingContext,
        records: &[(serde_json::Value, String)],
        identities: &[LegacyRecordIdentity],
    ) {
        self.legacy.fnv_pending_quest_fragments.clear();
        let placed = self.fnv_quest_target_resolver(records);
        let Some(state) = self.mapper_state.as_mut() else {
            for (record, _) in records {
                ctx.skipped_records.push(("QUST".into(), editor_id(record), "quest conversion requires mapper state".into()));
            }
            return;
        };
        let options = state.options.clone();
        let mut mapper = FormKeyMapper::from_state(state, &self.interner);
        let interner = &self.interner;
        let raw_formids = |raw: u32| options.source_form_key_for_raw_formid(raw, interner);
        let identities = identities_by_source(identities);
        let family = crate::fnv_legacy_scripting::fnv_conditions::LegacyConditionFamily::for_source_game(self.source.as_str());
        for (record, source_key) in records {
            let Some(identity) = identities.get(source_key.as_str()) else {
                ctx.skipped_records.push(("QUST".into(), editor_id(record), "quest has no deferred identity".into()));
                continue;
            };
            let quest = match crate::fnv_legacy_scripting::quest::translate_fnv_quest(
                record, &ctx.mod_prefix, source_key, &identity.target_form_key_text, family, &mut mapper, &raw_formids, &placed,
            ) {
                Ok(quest) => quest,
                Err(error) => {
                    ctx.skipped_records.push(("QUST".into(), editor_id(record), error.to_string()));
                    continue;
                }
            };
            let Some(translated_record) = quest.authoring_record_payload.clone() else { continue };
            ctx.translated_record_payloads.push(crate::fnv_legacy_scripting::TranslatedRecordPayload {
                source_form_key: source_key.clone(),
                signature: "QUST".into(),
                translated_record,
                warnings: quest.warnings.clone(),
            });
            if !quest.stage_fragments.is_empty() {
                let properties = quest.fragment_properties.iter().map(|property| (property.name.as_str(), property.papyrus_type.as_str(), property.source_form_key.as_str()));
                let fragment_properties = fragment_script_properties(properties, &mapper, interner, &mut ctx.warnings, &quest.fragment_class_name);
                self.legacy.fnv_pending_quest_fragments.push(crate::fnv_legacy_scripting::vmad::PendingQuestFragmentBinding {
                    target_form_key: identity.target_form_key_text.clone(),
                    script_class_name: quest.fragment_class_name.clone(),
                    fragments: quest.stage_fragments.iter().map(|fragment| crate::fnv_legacy_scripting::vmad::QuestStageFragment {
                        stage_index: fragment.stage_index,
                        stage_item_index: fragment.stage_item_index,
                        psc_function_name: fragment.psc_function_name.clone(),
                    }).collect(),
                    fragment_properties,
                    aliases: Vec::new(),
                });
            }
            ctx.translated_quests.push(quest);
        }
    }

    /// TopicInfo fragment bindings for every translated INFO with result-script code; the write loop keeps those whose INFO was written.
    pub(super) fn queue_fnv_info_fragments(&mut self, ctx: &FnvLegacyScriptingContext, identities: &[LegacyRecordIdentity]) {
        self.legacy.fnv_pending_info_fragments.clear();
        let Some(state) = self.mapper_state.as_mut() else { return };
        let mapper = FormKeyMapper::from_state(state, &self.interner);
        let mut warnings = Vec::new();
        let identities = identities_by_source(identities);
        for info in &ctx.translated_infos {
            let Some(class_name) = &info.fragment_class_name else { continue };
            let Some(identity) = identities.get(info.source_form_key.as_str()) else { continue };
            let properties = info.fragment_properties.iter().map(|property| (property.name.as_str(), property.papyrus_type.as_str(), property.source_form_key.as_str()));
            let fragment_properties = fragment_script_properties(properties, &mapper, &self.interner, &mut warnings, class_name);
            self.legacy.fnv_pending_info_fragments.push(crate::fnv_legacy_scripting::vmad::PendingInfoFragmentBinding {
                target_form_key: identity.target_form_key_text.clone(),
                script_class_name: class_name.clone(),
                phases: info.fragment_phases.clone(),
                fragment_properties,
                barter: info.barter,
            });
        }
        for warning in warnings {
            let symbol = self.interner.intern(&warning);
            self.warnings.push(symbol);
        }
    }

    /// Fragment bindings for every translated TERM and PACK; the VMAD pass receipts a record that was not written.
    pub(super) fn queue_fnv_terminal_fragments(&mut self, ctx: &FnvLegacyScriptingContext) {
        self.legacy.fnv_pending_term_fragments.clear();
        let Some(state) = self.mapper_state.as_mut() else { return };
        let mapper = FormKeyMapper::from_state(state, &self.interner);
        let mut warnings = Vec::new();
        for terminal in &ctx.translated_terminals {
            let target = parse_legacy_form_key_text(&terminal.source_form_key, &self.interner)
                .ok()
                .and_then(|source| mapper.lookup(source))
                .filter(|target| target.local != 0)
                .and_then(|target| form_key_to_legacy_str(target, &self.interner));
            let Some(target_form_key) = target else {
                warnings.push(format!("TERM {}: no emitted target; row scripts dropped", terminal.source_form_key));
                continue;
            };
            let properties = terminal.fragment_properties.iter().map(|property| (property.name.as_str(), property.papyrus_type.as_str(), property.source_form_key.as_str()));
            let fragment_properties = fragment_script_properties(properties, &mapper, &self.interner, &mut warnings, &terminal.fragment_class_name);
            self.legacy.fnv_pending_term_fragments.push(crate::fnv_legacy_scripting::vmad::PendingTerminalFragmentBinding {
                target_form_key,
                script_class_name: terminal.fragment_class_name.clone(),
                fragments: terminal.fragments.clone(),
                fragment_properties,
            });
        }
        self.legacy.fnv_pending_pack_fragments.clear();
        for package in &ctx.translated_packages {
            let target = parse_legacy_form_key_text(&package.source_form_key, &self.interner)
                .ok()
                .and_then(|source| mapper.lookup(source))
                .filter(|target| target.local != 0)
                .and_then(|target| form_key_to_legacy_str(target, &self.interner));
            let Some(target_form_key) = target else {
                warnings.push(format!("PACK {}: no emitted target; event scripts dropped", package.source_form_key));
                continue;
            };
            let properties = package.fragment_properties.iter().map(|property| (property.name.as_str(), property.papyrus_type.as_str(), property.source_form_key.as_str()));
            let fragment_properties = fragment_script_properties(properties, &mapper, &self.interner, &mut warnings, &package.fragment_class_name);
            self.legacy.fnv_pending_pack_fragments.push(crate::fnv_legacy_scripting::vmad::PendingPackageFragmentBinding {
                target_form_key,
                script_class_name: package.fragment_class_name.clone(),
                events: package.events.clone(),
                fragment_properties,
            });
        }
        for warning in warnings {
            let symbol = self.interner.intern(&warning);
            self.warnings.push(symbol);
        }
    }

    fn is_frame_suit(&self, key: &str) -> bool {
        let Some(options) = self.mapper_state.as_ref().map(|state| &state.options) else { return false };
        let first = |key: FormKey, signature: &str| self.raw_source(key, signature).into_iter().next();
        let biped = |key: FormKey| first(key, "BMDT").and_then(|data| Some((u32::from_le_bytes(data.get(0..4)?.try_into().ok()?), *data.get(4)?)));
        let template_of = |key: FormKey| {
            let raw = first(key, "TNAM").and_then(|data| Some(u32::from_le_bytes(data.get(0..4)?.try_into().ok()?))).filter(|raw| *raw != 0)?;
            options.source_form_key_for_raw_formid(raw, &self.interner)
        };
        parse_legacy_form_key_text(key, &self.interner).is_ok_and(|key| conv_rules_fo76::misc::is_frame_suit(key, &biped, &template_of))
    }

    fn fnv_quest_target_resolver(&self, records: &[(serde_json::Value, String)]) -> conv_fnv_scripting::acre::PlacedActorAliasResolver {
        let Some(state) = self.mapper_state.as_ref() else { return Default::default() };
        placed_quest_target_resolver(
            records.iter().map(|(record, _)| record), self.source_handle_id, &self.schema_source, &self.interner,
            &state.options, &|source| state.source_to_target.get(&source).copied(),
        )
    }
}

/// Objective targets of FNV quests are placed references; one with an emitted target and mapped base becomes a direct alias target.
pub(crate) fn placed_quest_target_resolver<'r>(
    records: impl Iterator<Item = &'r serde_json::Value>,
    source_handle_id: u64,
    schema: &conv_legacy_model::schema::AuthoringSchema,
    interner: &StringInterner,
    options: &conv_legacy_model::formkey_mapper::MapperOptions,
    target_of: &dyn Fn(FormKey) -> Option<FormKey>,
) -> conv_fnv_scripting::acre::PlacedActorAliasResolver {
    let mut resolver = conv_fnv_scripting::acre::PlacedActorAliasResolver::default();
    let mut seen = FxHashSet::default();
    for record in records {
        for target in record["fields"].as_array().into_iter().flatten().filter_map(|field| field.get("QSTA")) {
            let source = match conv_fnv_scripting::quest_ir::raw_bytes(target) {
                Some(bytes) if bytes.len() >= 4 => options.source_form_key_for_raw_formid(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), interner),
                _ => target.get("Target").unwrap_or(target).as_str().and_then(|text| parse_legacy_form_key_text(text, interner).ok()),
            };
            let Some(source) = source.filter(|source| seen.insert(*source)) else { continue };
            let Some(target_placed) = target_of(source) else { continue };
            let Ok(placed) = crate::source_read::read_record_relayout_by_form_key(source_handle_id, &source, schema, interner, None) else { continue };
            let Some(source_base) = placed.fields.iter().find(|field| field.sig.as_str() == "NAME").and_then(|field| match &field.value {
                conv_legacy_model::record::FieldValue::FormKey(key) => Some(*key),
                _ => None,
            }) else {
                continue;
            };
            let Some(target_base) = target_of(source_base) else { continue };
            let _ = resolver.register(conv_fnv_scripting::acre::PlacedActorAliasTarget { source_placed: source, target_placed, source_base, target_base });
        }
    }
    resolver
}

/// With frame power armor on, a legacy suit's FormID is a list of its body pieces, so a script symbol naming one is a `LeveledItem`.
fn symbols_name_suits_as_lists(payload: &mut serde_json::Value, is_suit: &impl Fn(&str) -> bool) {
    let Some(symbols) = payload.get_mut("__source_form_symbols").and_then(serde_json::Value::as_object_mut) else { return };
    for symbol in symbols.values_mut() {
        if symbol["signature"] == "ARMO" && symbol["form_key"].as_str().is_some_and(is_suit) {
            symbol["signature"] = "LVLI".into();
        }
    }
}

fn identities_by_source(identities: &[LegacyRecordIdentity]) -> FxHashMap<&str, &LegacyRecordIdentity> {
    let mut by_source = FxHashMap::default();
    for identity in identities {
        by_source.entry(identity.source_form_key_text.as_str()).or_insert(identity);
    }
    by_source
}

fn editor_id(record: &serde_json::Value) -> String {
    record.get("eid").and_then(serde_json::Value::as_str).unwrap_or("<unknown>").to_string()
}

/// VMAD properties for a fragment script: each source form bound to its emitted target. A property whose
/// form has no target, or whose type VMAD cannot carry, is left unfilled (None in game) with a warning.
fn fragment_script_properties<'p>(
    properties: impl Iterator<Item = (&'p str, &'p str, &'p str)>,
    mapper: &FormKeyMapper<'_>,
    interner: &StringInterner,
    warnings: &mut Vec<String>,
    class_name: &str,
) -> Vec<crate::fnv_legacy_scripting::vmad::ScriptProperty> {
    let mut out = Vec::new();
    for (name, papyrus_type, source) in properties {
        let target = parse_legacy_form_key_text(source, interner)
            .ok()
            .and_then(|source| mapper.lookup(source))
            // A user mod's base-master record the converted base dropped maps to null; its plugin is not a master.
            .filter(|target| target.local != 0)
            .and_then(|target| form_key_to_legacy_str(target, interner))
            // FO4's engine registers Aggression, Variable01 and others itself: no master record, so no mapping.
            .or_else(|| {
                crate::fnv_legacy_scripting::actor_value_bindings::native_actor_value_binding(name)
                    .filter(|(_, native)| papyrus_type == "ActorValue" && *native == source)
                    .map(|(_, native)| native.to_string())
            });
        let Some(target) = target else {
            warnings.push(format!("{class_name}.{name}: source {source} has no emitted target; property left unfilled"));
            continue;
        };
        let property = crate::fnv_legacy_scripting::vmad::ScriptProperty {
            name: name.to_string(),
            prop_type: papyrus_type.to_string(),
            value: Some(serde_json::Value::String(target)),
        };
        if let Err(error) = crate::fnv_legacy_scripting::vmad::property_payload(&property) {
            warnings.push(format!("{class_name}.{name}: {error}; property left unfilled"));
            continue;
        }
        out.push(property);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    type Subrecord = (String, Vec<u8>, Option<String>);

    /// The INFOs that say the `raw` INFO as a shared response (`DNAM`).
    fn shared_copies(handle: u64, raw: u32) -> Vec<Vec<Subrecord>> {
        use esp_authoring_core::plugin_runtime as runtime;
        let shared = raw.to_le_bytes();
        runtime::plugin_handle_record_form_ids_native(handle, Some(vec!["INFO".into()])).unwrap().into_iter()
            .filter_map(|raw| runtime::plugin_handle_record_subrecords_no_py(handle, raw).unwrap())
            .filter(|subs| subs.iter().any(|(sig, data, _)| sig == "DNAM" && data[..] == shared))
            .collect()
    }

    fn enam(subs: &[Subrecord]) -> u8 {
        subs.iter().find(|(sig, ..)| sig == "ENAM").unwrap().1[0]
    }

    #[test]
    fn a_script_giving_a_suit_names_its_pieces_list() {
        use serde_json::json;
        let (suit, leather) = ("0A7E1B:FalloutNV.esm", "0A6F79:FalloutNV.esm");
        let source = "scn RemnantsReward\nBegin OnActivate\nplayer.additem ArmorPowerRemnants 1\nplayer.additem ArmorLeather 1\nEnd";
        let mut record = json!({"eid": "RemnantsReward", "fields": [{"SCTX": source}, {"SCRO": suit}, {"SCRO": leather}], "__source_form_symbols": {
            "armorpowerremnants": {"form_key": suit, "signature": "ARMO"}, "armorleather": {"form_key": leather, "signature": "ARMO"},
        }, "__mapped_form_keys": {suit: suit, leather: leather}});
        symbols_name_suits_as_lists(&mut record, &|key| key == suit);
        let psc = conv_fnv_scripting::script_synthesizer::translate_scpt_record(&record, "B21", "000900:FalloutNV.esm").unwrap().psc_text;
        assert!(psc.contains("LeveledItem Property ArmorPowerRemnants Auto Const") && psc.contains("Armor Property ArmorLeather Auto Const"), "{psc}");
    }

    #[test]
    fn identity_index_matches_the_linear_search() {
        let interner = StringInterner::new();
        let plugin = interner.intern("FalloutNV.esm");
        let identity = |local: u32, text: &str| LegacyRecordIdentity {
            signature: "INFO".into(), source_form_key: FormKey { plugin, local }, target_form_key: FormKey { plugin, local: local + 0x100 },
            source_form_key_text: text.into(), target_form_key_text: format!("{:06X}:FalloutNV.esm", local + 0x100), topology: LegacyRecordTopology::TopLevel,
        };
        let identities = vec![identity(1, "000001:FalloutNV.esm"), identity(2, "000002:FalloutNV.esm"), identity(3, "000001:FalloutNV.esm"), identity(4, "000001:falloutnv.esm")];
        let index = identities_by_source(&identities);
        for key in ["000001:FalloutNV.esm", "000002:FalloutNV.esm", "000001:falloutnv.esm", "000009:FalloutNV.esm", ""] {
            let linear = identities.iter().find(|identity| identity.source_form_key_text == key);
            assert_eq!(index.get(key).map(|identity| identity.target_form_key), linear.map(|identity| identity.target_form_key), "{key}");
        }
    }

    #[test]
    fn a_master_added_mid_batch_does_not_lose_earlier_records() {
        use serde_json::{Value, json};
        let target = OwnedPluginHandle::new("Out.esm", "fo4");
        let source = OwnedPluginHandle::new("FalloutNV.esm", "fnv");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id()], config: RunConfig {
                output_plugin_name: "Out.esm".into(), target_master_names: vec!["Fallout4.esm".into()], ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            let out = run.interner.intern("Out.esm");
            let key = |local: u32| FormKey { plugin: out, local };
            let payload = |signature: &str, local: u32, topology, fields: Value| PreparedLegacyRecordPayload {
                identity: LegacyRecordIdentity { signature: signature.into(), source_form_key: key(local), target_form_key: key(local),
                    source_form_key_text: format!("{local:06X}:Out.esm"), target_form_key_text: format!("{local:06X}:Out.esm"), topology },
                translated_record: json!({"signature": signature, "form_id": format!("{local:06X}:Out.esm"), "fields": fields}),
                warnings: vec![],
            };
            let payloads = [
                payload("QUST", 0x800, LegacyRecordTopology::TopLevel, json!([{"EDID": "TestQuest"}])),
                payload("DIAL", 0x801, LegacyRecordTopology::QuestChild { source_parent: key(0x800), target_parent: key(0x800) }, json!([{"EDID": "TestTopic"}])),
                payload("DIAL", 0x802, LegacyRecordTopology::QuestChild { source_parent: key(0x800), target_parent: key(0x800) },
                    json!([{"EDID": "OtherTopic"}, {"QNAM": {"reference": {"plugin": "Extra.esm", "object_id": "000123"}}}])),
            ];
            let outcomes = run.write_fnv_legacy_records(&payloads).unwrap();
            assert!(outcomes.iter().all(Result::is_ok), "{outcomes:?}");
            assert_eq!(crate::source_read::plugin_context_for_handle(target.id()).unwrap().1, ["Fallout4.esm", "Extra.esm"]);
            let placements = crate::target_write::existing_authoring_record_placements_native(target.id(), &[0x0200_0801].into_iter().collect()).unwrap();
            assert!(matches!(placements.get(&0x0200_0801), Some(ExistingAuthoringRecordPlacement::QuestChild { parent_quest_form_id: 0x0200_0800 })), "{placements:?}");
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn fnv_topics_and_choices_become_a_player_dialogue_menu() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let rec = |sig: [u8; 4], id: u32, fields: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let trdt = || { let mut data = vec![0u8; 24]; data[12] = 1; data };
        let info = |form_id: u32, flags: u8, extra: Vec<(&'static [u8; 4], Vec<u8>)>| {
            let mut fields = vec![(b"DATA", vec![0, 0, flags, 0]), (b"QSTI", id(0x901)), (b"TRDT", trdt()), (b"NAM1", z("Line.")), (b"NAM2", z("")), (b"NAM3", z(""))];
            fields.extend(extra);
            rec(*b"INFO", form_id, fields)
        };
        let topics = [
            (rec(*b"DIAL", 0x920, vec![(b"EDID", z("GREETING")), (b"QSTI", id(0x901)), (b"DATA", vec![0, 0])]), info(0x921, 0, vec![(b"TCLT", id(0x930))])),
            (rec(*b"DIAL", 0x930, vec![(b"EDID", z("TestChoice")), (b"QSTI", id(0x901)), (b"FULL", z("Ask about it")), (b"DATA", vec![0, 0])]), info(0x931, 0, vec![(b"RNAM", z("Tell me about it."))])),
            (rec(*b"DIAL", 0x940, vec![(b"EDID", z("TestTop")), (b"QSTI", id(0x901)), (b"FULL", z("Who are you?")), (b"DATA", vec![0, 2])]), info(0x941, 1, vec![])),
        ];
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            rec(*b"QUST", 0x901, vec![(b"EDID", z("TestQuest")), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
        ]).unwrap();
        // DIAL with its topic-children group, which `Plugin::from_records` does not build.
        let record_bytes = |rec: &Rec| {
            let payload = rec.subs.iter().flat_map(|sub| [&sub.sig[..], &(sub.data.len() as u16).to_le_bytes(), &sub.data].concat()).collect::<Vec<_>>();
            [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat();
        let dials = topics.iter().flat_map(|(dial, info)| [record_bytes(dial), group(dial.form_id.to_le_bytes(), 7, record_bytes(info))].concat()).collect::<Vec<_>>();
        let bytes = [plugin.bytes().to_vec(), group(*b"DIAL", 0, dials)].concat();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, bytes).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "XDI.esm", None).unwrap();
        let xdi = OwnedPluginHandle::new("XDI.esm", "fo4");
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id(), xdi.id()], config: RunConfig {
                output_plugin_name: "FalloutNV.esm".into(), target_master_names: vec!["Fallout4.esm".into(), "XDI.esm".into()],
                preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "FalloutNV.esm", temp.path().to_str().unwrap()).unwrap();
            let warnings = run.warnings.iter().filter_map(|warning| run.interner.resolve(*warning)).collect::<Vec<_>>();
            assert!(warnings.iter().any(|warning| warning.starts_with("fnv_talk_scenes:talk_quests=0 scenes=1")), "{warnings:?} {:?}", result.skipped_records);
            let copy = |local: u32| shared_copies(target.id(), 0x0200_0000 | local).pop().unwrap_or_else(|| panic!("{local:06X} has a copy"));
            let has = |subs: &[Subrecord], wanted: &str| subs.iter().any(|(sig, ..)| sig == wanted);
            assert!(has(&copy(0x921), "TSCE") && has(&copy(0x921), "ALFA"), "the greeting opens its choices with the speaker forced in");
            assert!(has(&copy(0x931), "TSCE"), "a choice answer returns to the menu");
            assert!(!has(&copy(0x941), "TSCE") && enam(&copy(0x941)) & 0x40 != 0, "a goodbye ends the conversation");
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn runner_files_on_an_empty_source_produce_the_start_game_quest() {
        use conv_core::plugin::Plugin;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Mod.esp");
        std::fs::write(&path, Plugin::from_records("Mod.esp", &[], &[]).unwrap().bytes()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("Mod.esp", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        let files = vec![
            crate::fnv_legacy_scripting::runner::RunnerFile { name: "gr_a.txt".into(), kind: crate::fnv_legacy_scripting::runner::RunnerKind::Game, text: "short iDone
set iDone to 1".into() },
            crate::fnv_legacy_scripting::runner::RunnerFile { name: "ln_b.txt".into(), kind: crate::fnv_legacy_scripting::runner::RunnerKind::Load, text: "short iLoaded
set iLoaded to 1".into() },
        ];
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id()], config: RunConfig {
                output_plugin_name: "Mod.esp".into(), target_master_names: vec!["Fallout4.esm".into()], user_mod: true,
                fnv_runner_files: files, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            run.run_fnv_legacy_scripting_from_deferred("B21", "Mod.esp", temp.path().to_str().unwrap()).unwrap();
            let quest = esp_authoring_core::plugin_runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(target.id(), "QUST", "B21_Mod_Runner").unwrap();
            assert!(quest.is_some(), "the runner quest is in the output plugin");
            let key = conv_core::converter_ids::ConverterKey::new("QUST.singleton", "runner");
            assert_eq!(run.mapper_state.as_ref().unwrap().converter_ids.get(&key).map(|entry| entry.object_id), quest, "the runner quest is keyed");
            let psc = source_vfs::read_to_string(temp.path().join("Scripts/Source/User/B21_Mod_Runner.psc")).unwrap();
            assert!(psc.contains("Event OnQuestInit()") && psc.contains("Function Run_ln_b()"), "{psc}");
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn a_link_from_greeting_stays_in_its_quest_and_goodsprings_greeting_opens_nothing() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let rec = |sig: [u8; 4], id: u32, fields: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let trdt = || { let mut data = vec![0u8; 24]; data[12] = 1; data };
        let info = |form_id: u32, quest: u32, flags: u8, extra: Vec<(&'static [u8; 4], Vec<u8>)>| {
            let mut fields = vec![(b"DATA", vec![0, 0, flags, 0]), (b"QSTI", id(quest)), (b"TRDT", trdt()), (b"NAM1", z("Line.")), (b"NAM2", z("")), (b"NAM3", z(""))];
            fields.extend(extra);
            rec(*b"INFO", form_id, fields)
        };
        let (vms22, goodsprings, haversam) = (0x112577, 0x105BD0, 0x08D243);
        let greeting = rec(*b"DIAL", 0xC8, vec![(b"EDID", z("GREETING")), (b"QSTI", id(vms22)), (b"QSTI", id(goodsprings)), (b"QSTI", id(haversam)), (b"DATA", vec![0, 0])]);
        let greeting_infos = vec![info(0x1136A9, vms22, 0, vec![]), info(0x15D8AA, goodsprings, 0x03, vec![]), info(0x080838, haversam, 0, vec![])];
        let choice = rec(*b"DIAL", 0x1136A0, vec![(b"EDID", z("VMS22MichaelAngeloTopic003")), (b"QSTI", id(vms22)), (b"FULL", z("Why are you so jittery about Mr. House?")), (b"DATA", vec![0, 0])]);
        let choice_infos = vec![info(0x1136AC, vms22, 0, vec![(b"TCLF", id(0xC8))])];
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            rec(*b"QUST", vms22, vec![(b"EDID", z("VMS22")), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
            rec(*b"QUST", goodsprings, vec![(b"EDID", z("VDialogueGoodspringsGeneric")), (b"DATA", vec![0x11, 45, 0, 0, 0, 0, 0, 0])]),
            rec(*b"QUST", haversam, vec![(b"EDID", z("VDialogueChrisHaversam")), (b"DATA", vec![0x11, 45, 0, 0, 0, 0, 0, 0])]),
        ]).unwrap();
        let record_bytes = |rec: &Rec| {
            let payload = rec.subs.iter().flat_map(|sub| [&sub.sig[..], &(sub.data.len() as u16).to_le_bytes(), &sub.data].concat()).collect::<Vec<_>>();
            [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat();
        let dials = [(&greeting, &greeting_infos), (&choice, &choice_infos)].iter()
            .flat_map(|(dial, infos)| [record_bytes(dial), group(dial.form_id.to_le_bytes(), 7, infos.iter().flat_map(|info| record_bytes(info)).collect())].concat())
            .collect::<Vec<_>>();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, [plugin.bytes().to_vec(), group(*b"DIAL", 0, dials)].concat()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "XDI.esm", None).unwrap();
        let xdi = OwnedPluginHandle::new("XDI.esm", "fo4");
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id(), xdi.id()], config: RunConfig {
                output_plugin_name: "FalloutNV.esm".into(), target_master_names: vec!["Fallout4.esm".into(), "XDI.esm".into()],
                preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "FalloutNV.esm", temp.path().to_str().unwrap()).unwrap();
            let copies = |local: u32| { let copies = shared_copies(target.id(), 0x0200_0000 | local); assert!(!copies.is_empty(), "{local:06X} has a copy: {:?}", result.skipped_records); copies };
            let phase = |subs: &[Subrecord]| subs.iter().find(|(sig, ..)| sig == "NAM0").map(|(_, data, _)| String::from_utf8_lossy(data).into_owned());
            for copy in copies(0x15D8AA) {
                assert!(!copy.iter().any(|(sig, ..)| sig == "TSCE"), "Goodsprings' greeting plays and opens nothing");
                assert_ne!(enam(&copy) & 0x08, 0, "only the player's activation says it");
            }
            let menu = copies(0x1136A9).iter().find_map(|copy| phase(copy)).expect("VMS22's greeting opens its Link From menu");
            assert!(menu.contains("1136A0"), "{menu}");
            for copy in copies(0x080838) {
                assert!(!phase(&copy).is_some_and(|phase| phase.contains("1136A0")), "another quest's greeting does not get VMS22's link");
            }
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn fnv_add_topics_are_offered_once_learned() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let rec = |sig: [u8; 4], id: u32, fields: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let trdt = || { let mut data = vec![0u8; 24]; data[12] = 1; data };
        let info = |form_id: u32, extra: Vec<(&'static [u8; 4], Vec<u8>)>| {
            let mut fields = vec![(b"DATA", vec![0, 0, 0, 0]), (b"QSTI", id(0x104C66)), (b"TRDT", trdt()), (b"NAM1", z("Line.")), (b"NAM2", z("")), (b"NAM3", z(""))];
            fields.extend(extra);
            rec(*b"INFO", form_id, fields)
        };
        let dial = |form_id: u32, eid: &str, prompt: &str, flags: u8| rec(*b"DIAL", form_id, vec![(b"EDID", z(eid)), (b"QSTI", id(0x104C66)), (b"FULL", z(prompt)), (b"DATA", vec![0, flags])]);
        // Compiled: the game runs no uncompiled result script.
        let schr = [&[0u8; 8][..], &1u32.to_le_bytes(), &1u32.to_le_bytes(), &0u16.to_le_bytes(), &1u16.to_le_bytes()].concat();
        let topics = [
            (dial(0x900, "TestDocAbout", "Tell me about yourself, Doc.", 2), info(0x107491, vec![(b"NAME", id(0x161F11))])),
            (dial(0x161F11, "VFreeformGoodspringsDocMitchellTopic000", "You said before you had something taken from you.", 0), info(0x161F14, vec![(b"NAME", id(0x161F10))])),
            (dial(0x161F10, "VFreeformGoodspringsDocMitchellTopic001", "I saw your old vault on the Strip. Vault 21, right? Mr. House filled it with concrete?", 0), info(0x901, vec![])),
            (dial(0x910, "TestTrudyAttack", "About the attack.", 2), info(0x10907C, vec![(b"NAME", id(0x10B3CE)), (b"TCLT", id(0x10B3CE))])),
            (dial(0x10B3CE, "VFreeformGoodspringsGSTrudyTopic004", "Did my attackers say where they were going?", 0), info(0x911, vec![])),
            (dial(0x920, "TestBooneSprings", "About Bitter Springs.", 2), info(0x0FC9A8, vec![
                (b"SCHR", schr.clone()), (b"SCDA", vec![0]), (b"SCTX", b"AddTopic VDialogueCraigBooneCraigBooneTopic018".to_vec()), (b"SCRO", id(0x1327EF))])),
            (dial(0x1327EF, "VDialogueCraigBooneCraigBooneTopic018", "Were you at Bitter Springs with First Recon?", 0), info(0x921, vec![])),
        ];
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            rec(*b"QUST", 0x104C66, vec![(b"EDID", z("VFreeformGoodsprings")), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
        ]).unwrap();
        let record_bytes = |rec: &Rec| {
            let payload = rec.subs.iter().flat_map(|sub| [&sub.sig[..], &(sub.data.len() as u16).to_le_bytes(), &sub.data].concat()).collect::<Vec<_>>();
            [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat();
        let dials = topics.iter().flat_map(|(dial, info)| [record_bytes(dial), group(dial.form_id.to_le_bytes(), 7, record_bytes(info))].concat()).collect::<Vec<_>>();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, [plugin.bytes().to_vec(), group(*b"DIAL", 0, dials)].concat()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "XDI.esm", None).unwrap();
        let xdi = OwnedPluginHandle::new("XDI.esm", "fo4");
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id(), xdi.id()], config: RunConfig {
                output_plugin_name: "FalloutNV.esm".into(), target_master_names: vec!["Fallout4.esm".into(), "XDI.esm".into()],
                preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "FalloutNV.esm", temp.path().to_str().unwrap()).unwrap();
            let find = |sig: &str, eid: &str| esp_authoring_core::plugin_runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(target.id(), sig, eid).unwrap();
            let global = |topic: &str| find("GLOB", &format!("B21_FalloutNV_Known_{topic}")).unwrap_or_else(|| panic!("{topic} has no known flag"));
            assert!(find("GLOB", "B21_FalloutNV_Known_TestDocAbout").is_none(), "a top-level topic is known from the start");
            let headers = papyrus_core::corpus::bundled_corpus_root("fo4").unwrap().unwrap().to_string_lossy().into_owned();
            for (info, topic) in [(0x107491, "VFreeformGoodspringsDocMitchellTopic000"), (0x161F14, "VFreeformGoodspringsDocMitchellTopic001"),
                (0x10907C, "VFreeformGoodspringsGSTrudyTopic004"), (0x0FC9A8, "VDialogueCraigBooneCraigBooneTopic018")] {
                let translated = result.translated_infos.iter().find(|translated| translated.source_form_key == format!("{info:06X}:FalloutNV.esm"))
                    .unwrap_or_else(|| panic!("INFO {info:06X} not translated: {:?}", result.skipped_records));
                let psc = translated.fragment_psc_text.as_deref().unwrap_or_else(|| panic!("INFO {info:06X} has no fragment"));
                let flag = format!("B21_FalloutNV_Known_{topic}");
                assert!(psc.contains(&format!("GlobalVariable Property {flag}")) && psc.contains(&format!("{flag}.SetValue(1")), "{psc}");
                assert!(!psc.contains("GetFormFromFile") && !psc.contains("AddTopic"), "{psc}");
                let property = translated.fragment_properties.iter().find(|property| property.name == flag).unwrap_or_else(|| panic!("{flag}: {:?}", translated.fragment_properties));
                let source = parse_legacy_form_key_text(&property.source_form_key, &run.interner).unwrap();
                assert_eq!(run.mapper_state.as_ref().unwrap().source_to_target.get(&source).map(|target| target.local), Some(global(topic) & 0x00FF_FFFF), "{flag}");
                let compiled = papyrus_core::compiler::compile_source(psc, std::slice::from_ref(&headers), papyrus_core::profile::Game::Fo4, None);
                assert!(compiled.ok, "{:?}\n{psc}", compiled.diagnostics);
            }
            // At TOP the learned topic's player line and greeting opener wait for the flag; the other answer offers it unconditioned.
            let referencing = |raw: u32| esp_authoring_core::plugin_runtime::plugin_handle_get_referencing_form_ids_native(target.id(), raw).unwrap();
            for topic in ["VFreeformGoodspringsDocMitchellTopic000", "VFreeformGoodspringsDocMitchellTopic001", "VFreeformGoodspringsGSTrudyTopic004", "VDialogueCraigBooneCraigBooneTopic018"] {
                assert_eq!(referencing(global(topic)).len(), 2, "{topic}: the TOP player line and the generic opener wait for the flag");
            }
            let phase = |subs: &[Subrecord]| subs.iter().find(|(sig, ..)| sig == "NAM0").map(|(_, data, _)| String::from_utf8_lossy(data).into_owned());
            let trudy = shared_copies(target.id(), 0x0200_0000 | 0x10907C);
            assert!(trudy.iter().any(|copy| phase(copy).is_some_and(|phase| phase.contains("N1_10B3CE"))), "Trudy's answer opens its choice node");
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn compiled_only_result_scripts_convert_from_decompiled_source() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let rec = |sig: [u8; 4], id: u32, fields: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let mut trdt = vec![0u8; 24];
        trdt[12] = 1;
        let scda = vec![0x39, 0x10, 0x0A, 0x00, 0x02, 0x00, b'r', 0x01, 0x00, b'n', 0x0A, 0x00, 0x00, 0x00];
        let schr = [&[0u8; 8][..], &(scda.len() as u32).to_le_bytes(), &1u32.to_le_bytes(), &0u16.to_le_bytes(), &1u16.to_le_bytes()].concat();
        let dial = rec(*b"DIAL", 0x900, vec![(b"EDID", z("TestTopic")), (b"QSTI", id(0x104C66)), (b"FULL", z("Hello.")), (b"DATA", vec![0, 2])]);
        let info = rec(*b"INFO", 0x901, vec![(b"DATA", vec![0, 0, 0, 0]), (b"QSTI", id(0x104C66)), (b"TRDT", trdt), (b"NAM1", z("Line.")),
            (b"NAM2", z("")), (b"NAM3", z("")), (b"SCHR", schr), (b"SCDA", scda), (b"SCRO", id(0x104C66))]);
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            rec(*b"QUST", 0x104C66, vec![(b"EDID", z("VFreeformGoodsprings")), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
        ]).unwrap();
        let record_bytes = |rec: &Rec| {
            let payload = rec.subs.iter().flat_map(|sub| [&sub.sig[..], &(sub.data.len() as u16).to_le_bytes(), &sub.data].concat()).collect::<Vec<_>>();
            [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat();
        let dials = [record_bytes(&dial), group(dial.form_id.to_le_bytes(), 7, record_bytes(&info))].concat();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, [plugin.bytes().to_vec(), group(*b"DIAL", 0, dials)].concat()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "XDI.esm", None).unwrap();
        let xdi = OwnedPluginHandle::new("XDI.esm", "fo4");
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id(), xdi.id()], config: RunConfig {
                output_plugin_name: "FalloutNV.esm".into(), target_master_names: vec!["Fallout4.esm".into(), "XDI.esm".into()],
                preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "FalloutNV.esm", temp.path().to_str().unwrap()).unwrap();
            assert!(result.warnings.iter().any(|line| line.starts_with("fnv_decompiled_scripts: 1 compiled-only") && line.contains("0 did not")), "{:?}", result.warnings);
            let translated = result.translated_infos.iter().find(|translated| translated.source_form_key == "000901:FalloutNV.esm")
                .unwrap_or_else(|| panic!("INFO 000901 not translated: {:?}", result.skipped_records));
            let psc = translated.fragment_psc_text.as_deref().expect("the decompiled result script is a fragment");
            assert!(psc.contains("SetStage(10)") && !psc.contains("unconverted"), "{psc}");
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn a_conversation_line_hands_its_choice_to_the_partner() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let rec = |sig: [u8; 4], id: u32, fields: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let trdt = || { let mut data = vec![0u8; 24]; data[12] = 1; data };
        let info = |form_id: u32, extra: Vec<(&'static [u8; 4], Vec<u8>)>| {
            let mut fields = vec![(b"DATA", vec![1, 0, 0, 0]), (b"QSTI", id(0x104C66)), (b"TRDT", trdt()), (b"NAM1", z("Line.")), (b"NAM2", z("")), (b"NAM3", z(""))];
            fields.extend(extra);
            rec(*b"INFO", form_id, fields)
        };
        let dial = |form_id: u32, eid: &str| rec(*b"DIAL", form_id, vec![(b"EDID", z(eid)), (b"QSTI", id(0x104C66)), (b"DATA", vec![1, 0])]);
        let schr = [&[0u8; 12][..], &1u32.to_le_bytes(), &0u16.to_le_bytes(), &1u16.to_le_bytes()].concat();
        let topics = [
            (dial(0x104DE7, "GSJoeCobbIntro"), info(0x105219, vec![(b"TCLT", id(0x105216))])),
            (dial(0x105216, "GSTrudyToJoe"), info(0x105218, vec![(b"SCHR", schr), (b"SCTX", b"set bIsTalking to 0".to_vec())])),
        ];
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            rec(*b"QUST", 0x104C66, vec![(b"EDID", z("VFreeformGoodsprings")), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
        ]).unwrap();
        let record_bytes = |rec: &Rec| {
            let payload = rec.subs.iter().flat_map(|sub| [&sub.sig[..], &(sub.data.len() as u16).to_le_bytes(), &sub.data].concat()).collect::<Vec<_>>();
            [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat();
        let dials = topics.iter().flat_map(|(dial, info)| [record_bytes(dial), group(dial.form_id.to_le_bytes(), 7, record_bytes(info))].concat()).collect::<Vec<_>>();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, [plugin.bytes().to_vec(), group(*b"DIAL", 0, dials)].concat()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "XDI.esm", None).unwrap();
        let xdi = OwnedPluginHandle::new("XDI.esm", "fo4");
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id(), xdi.id()], config: RunConfig {
                output_plugin_name: "FalloutNV.esm".into(), target_master_names: vec!["Fallout4.esm".into(), "XDI.esm".into()],
                preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "FalloutNV.esm", temp.path().to_str().unwrap()).unwrap();
            let warnings = run.warnings.iter().filter_map(|warning| run.interner.resolve(*warning)).collect::<Vec<_>>();
            let summary = warnings.iter().find(|warning| warning.starts_with("fnv_conversation_replies:")).unwrap_or_else(|| panic!("{warnings:?}"));
            assert!(summary.contains(" 1 conversation INFOs lead on ") && summary.contains("(1 with a fallback INFO, ")
                && summary.ends_with("; 1 fragments call SayReply, 0 translated without it"), "{summary}");
            let binding = |info: &str| run.legacy.fnv_pending_info_fragments.iter().find(|binding| binding.target_form_key.eq_ignore_ascii_case(info))
                .unwrap_or_else(|| panic!("{info} has no fragment: {:?}", result.skipped_records));
            let trudy = binding("105218:FalloutNV.esm").target_form_key.clone();
            let properties: Vec<_> = binding("105219:FalloutNV.esm").fragment_properties.iter()
                .map(|property| (property.name.as_str(), property.prop_type.as_str(), property.value.as_ref().and_then(|value| value.as_str())))
                .collect();
            assert_eq!(properties, [("B21Reply", "TopicInfo", Some(trudy.as_str())), ("B21ReplyFallback", "TopicInfo", Some(trudy.as_str()))]);
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn ownerless_topic_takes_its_info_quest_and_every_voice_type_gets_audio() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let rec = |sig: [u8; 4], id: u32, fields: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let trdt = || { let mut data = vec![0u8; 24]; data[12] = 1; data };
        let info = |form_id: u32, quest: Option<u32>| {
            let mut fields = vec![(b"DATA", vec![0, 0, 0, 0])];
            fields.extend(quest.map(|quest| (b"QSTI", id(quest))));
            fields.extend([(b"TRDT", trdt()), (b"NAM1", z("Line.")), (b"NAM2", z("")), (b"NAM3", z(""))]);
            rec(*b"INFO", form_id, fields)
        };
        let topics = [
            (rec(*b"DIAL", 0x950, vec![(b"EDID", z("RCGoodbye")), (b"DATA", vec![0, 0])]), info(0x951, Some(0x901))),
            (rec(*b"DIAL", 0x960, vec![(b"EDID", z("NoOwner")), (b"DATA", vec![0, 0])]), info(0x961, None)),
        ];
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            rec(*b"VTYP", 0x970, vec![(b"EDID", z("MaleAdult01")), (b"DNAM", vec![0])]),
            rec(*b"VTYP", 0x971, vec![(b"EDID", z("FemaleAdult01")), (b"DNAM", vec![2])]),
            rec(*b"QUST", 0x901, vec![(b"EDID", z("TestQuest")), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
        ]).unwrap();
        let record_bytes = |rec: &Rec| {
            let payload = rec.subs.iter().flat_map(|sub| [&sub.sig[..], &(sub.data.len() as u16).to_le_bytes(), &sub.data].concat()).collect::<Vec<_>>();
            [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat();
        let dials = topics.iter().flat_map(|(dial, info)| [record_bytes(dial), group(dial.form_id.to_le_bytes(), 7, record_bytes(info))].concat()).collect::<Vec<_>>();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, [plugin.bytes().to_vec(), group(*b"DIAL", 0, dials)].concat()).unwrap();
        let extracted = temp.path().join("extracted");
        for (folder, info) in [("maleadult01", 0x951), ("femaleadult01", 0x951), ("maleadult01", 0x961)] {
            let dir = extracted.join("sound/voice/falloutnv.esm").join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("q_topic_{info:08x}_1.ogg")), b"").unwrap();
        }
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        // Every FNV/FO3 output masters XDI.esm, which the talk scenes require.
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "XDI.esm", None).unwrap();
        let xdi = OwnedPluginHandle::new("XDI.esm", "fo4");
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id(), xdi.id()], config: RunConfig {
                output_plugin_name: "FalloutNV.esm".into(), target_master_names: vec!["Fallout4.esm".into(), "XDI.esm".into()],
                preserve_source_ids: true, source_extracted_dir: Some(extracted), ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "FalloutNV.esm", temp.path().to_str().unwrap()).unwrap();
            let subs = |local: u32| esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(target.id(), 0x0100_0000 | local).unwrap();
            assert!(subs(0x950).is_some() && subs(0x951).is_some(), "{:?}", result.skipped_records);
            assert!(result.skipped_records.iter().any(|(sig, key, reason)| sig == "DIAL" && key.contains("000960") && reason.contains("no QSTI")), "{:?}", result.skipped_records);
            let targets: Vec<_> = result.voice_manifest.entries.iter().map(|entry| (entry.source_voice_type.as_str(), entry.info_form_id.as_str())).collect();
            assert_eq!(targets, [("femaleadult01", "00000951"), ("maleadult01", "00000951")]);
            let gap = result.voice_manifest.gaps.iter().find(|gap| gap.source_info_form_id.as_deref() == Some("00000961")).expect("unwritten voiced INFO is a gap");
            assert!(gap.reason.starts_with("INFO not written"), "{gap:?}");
            Ok::<_, RunError>(())
        }).unwrap();
    }

    /// The seed maps a base record the converted base lacks to `__null__:000000`: the mod's edit of it is dropped, its own records convert.
    #[test]
    fn a_user_mods_edits_of_base_records_without_a_converted_record_are_dropped() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let rec = |sig: [u8; 4], id: u32, fields: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let quest = |id: u32, name: &str| rec(*b"QUST", id, vec![(b"EDID", z(name)), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]);
        let info = |id: u32| {
            let mut trdt = vec![0u8; 24];
            trdt[12] = 1;
            rec(*b"INFO", id, vec![(b"DATA", vec![0; 4]), (b"QSTI", 0x0100_0901u32.to_le_bytes().to_vec()), (b"TRDT", trdt), (b"NAM1", z("Line.")), (b"NAM2", z("")), (b"NAM3", z(""))])
        };
        let mut pkdt = vec![0u8; 12];
        pkdt[4] = 1;
        let mut condition = vec![0u8; 28];
        condition[8] = 79;
        condition[16] = 1;
        let plugin = Plugin::from_records("Mod.esm", &["FalloutNV.esm"], &[
            quest(0x900, "BaseQuest"),
            quest(0x0100_0901, "OwnQuest"),
            rec(*b"PACK", 0x902, vec![(b"EDID", z("BasePackage")), (b"PKDT", pkdt), (b"CTDA", condition)]),
        ]).unwrap();
        let record_bytes = |rec: &Rec| {
            let payload = rec.subs.iter().flat_map(|sub| [&sub.sig[..], &(sub.data.len() as u16).to_le_bytes(), &sub.data].concat()).collect::<Vec<_>>();
            [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat();
        let dial = rec(*b"DIAL", 0x0100_0950, vec![(b"EDID", z("OwnTopic")), (b"QSTI", 0x0100_0901u32.to_le_bytes().to_vec()), (b"DATA", vec![0, 0])]);
        let infos = [record_bytes(&info(0x951)), record_bytes(&info(0x0100_0952))].concat();
        let dials = [record_bytes(&dial), group(dial.form_id.to_le_bytes(), 7, infos)].concat();
        let path = temp.path().join("Mod.esm");
        std::fs::write(&path, [plugin.bytes().to_vec(), group(*b"DIAL", 0, dials)].concat()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("Mod.esm", "fo4");
        let masters = ["Fallout4.esm", "XDI.esm"].map(|name| OwnedPluginHandle::new(name, "fo4"));
        for name in ["Fallout4.esm", "XDI.esm"] {
            esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), name, None).unwrap();
        }
        let null = |local: u32| (("FalloutNV.esm".to_string(), local), ("__null__".to_string(), 0));
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: masters.iter().map(OwnedPluginHandle::id).collect(), config: RunConfig {
                output_plugin_name: "Mod.esm".into(), target_master_names: vec!["Fallout4.esm".into(), "XDI.esm".into()],
                preserve_source_ids: true, user_mod: true, mapper_seed: vec![null(0x900), null(0x902), null(0x951)], ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "Mod.esm", temp.path().to_str().unwrap()).unwrap();
            let infos = crate::source_read::iter_form_keys_of_sig(target.id(), SigCode::from_str("INFO").unwrap(), &run.interner).unwrap();
            assert_eq!(infos.iter().map(|key| key.local).collect::<Vec<_>>(), [0x952], "the dropped line leaves no record under a fresh id");
            let has = |local: u32| esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(target.id(), 0x0200_0000 | local).unwrap().is_some();
            assert!(has(0x901) && has(0x950) && has(0x952), "{:?}", result.skipped_records);
            for (signature, local) in [("QUST", "000900"), ("INFO", "000951")] {
                assert!(result.skipped_records.iter().any(|(sig, key, reason)| sig == signature && key.starts_with(local) && reason.contains("no converted record")), "{:?}", result.skipped_records);
            }
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn fnv_quest_stages_objectives_and_scripts_reach_fo4_with_fragment_bindings() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let schr = |kind: u16, compiled: u32| [&[0u8; 8][..], &compiled.to_le_bytes(), &1u32.to_le_bytes(), &kind.to_le_bytes(), &0u16.to_le_bytes()].concat();
        let mut data = vec![0x11, 50, 0, 0];
        data.extend(5.0f32.to_le_bytes());
        let mut slsd = 1u32.to_le_bytes().to_vec();
        slsd.extend([0u8; 20]);
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            record(*b"SCPT", 0x900, vec![(*b"EDID", z("TestQuestScript")), (*b"SCHR", schr(1, 0)),
                (*b"SCTX", b"scn TestQuestScript\nshort Count\nbegin GameMode\nend".to_vec()), (*b"SLSD", slsd), (*b"SCVR", z("Count"))]),
            record(*b"QUST", 0x901, vec![
                (*b"EDID", z("TestQuest")), (*b"SCRI", 0x900u32.to_le_bytes().to_vec()), (*b"FULL", z("Test Quest")), (*b"DATA", data),
                (*b"INDX", 10i16.to_le_bytes().to_vec()), (*b"QSDT", vec![0]), (*b"CNAM", z("Started.")),
                (*b"SCHR", schr(0, 1)), (*b"SCDA", vec![0]), (*b"SCTX", b"; start\r\nset TestQuest.Count to 1\r\nSetObjectiveDisplayed TestQuest 10 1".to_vec()),
                (*b"SCRO", 0x901u32.to_le_bytes().to_vec()),
                (*b"INDX", 20i16.to_le_bytes().to_vec()),
                (*b"QOBJ", 10i32.to_le_bytes().to_vec()), (*b"NNAM", z("Do the thing")),
            ]),
        ]).unwrap();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, plugin.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id()], config: RunConfig {
                output_plugin_name: "FalloutNV.esm".into(), target_master_names: vec!["Fallout4.esm".into()],
                preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "FalloutNV.esm", temp.path().to_str().unwrap()).unwrap();
            assert_eq!(result.translated_quests.len(), 1, "{:?}", result.skipped_records);
            assert_eq!(result.translated_scripts.len(), 1, "{:?}", result.skipped_records);
            let quest = &result.translated_quests[0];
            let fields = quest.authoring_record_payload.as_ref().unwrap()["fields"].as_array().unwrap();
            assert_eq!(fields.iter().filter(|field| field.get("INDX").is_some()).count(), 2, "{fields:?}");
            assert!(fields.iter().any(|field| field.get("QOBJ").is_some()), "{fields:?}");
            assert_eq!(quest.stage_fragments.len(), 1);
            assert!(quest.fragment_psc_text.contains("TestQuest.Count = 1"), "{}", quest.fragment_psc_text);
            assert!(quest.fragment_psc_text.contains("TestQuest.SetObjectiveDisplayed(10"), "{}", quest.fragment_psc_text);
            assert_eq!(run.legacy.fnv_pending_quest_fragments.len(), 1);
            assert_eq!(run.legacy.fnv_pending_quest_fragments[0].fragment_properties.len(), 1);
            assert_eq!(run.legacy.fnv_pending_vmad_targets.len(), 1, "quest SCRI attaches the quest script");
            let evidence = [&result.translated_scripts[0].script_class_name, &quest.fragment_class_name]
                .into_iter().map(|name| crate::fnv_legacy_scripting::vmad::CompiledScriptEvidence {
                    class_name: name.clone(), relative_pex_path: format!("Scripts/{name}.pex"), compiled_success: true,
                }).collect::<Vec<_>>();
            let (intents, attached, fragments, expected) = run.reconcile_fnv_compiled_scripts(&evidence).unwrap();
            assert!(attached);
            assert_eq!(intents.len(), 1);
            assert_eq!((fragments, expected), (1, 1));
            Ok::<_, RunError>(())
        }).unwrap();
    }

    /// A creature's SCRI is attachment evidence although its NPC is generated after scripting; a required creature script that fails to compile is a receipt.
    #[test]
    fn fnv_reserved_creature_types_its_script_actor_and_uncompiled_script_is_a_receipt() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let schr = [&[0u8; 12][..], &0u32.to_le_bytes(), &0u16.to_le_bytes(), &0u16.to_le_bytes()].concat();
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            record(*b"SCPT", 0x900, vec![(*b"EDID", z("TestTrogScript")), (*b"SCHR", schr),
                (*b"SCTX", b"scn TestTrogScript\r\nbegin OnLoad\r\nend".to_vec())]),
            record(*b"CREA", 0x901, vec![(*b"EDID", z("TestTrog")), (*b"SCRI", 0x900u32.to_le_bytes().to_vec())]),
        ]).unwrap();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, plugin.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id()], config: RunConfig {
                output_plugin_name: "FalloutNV.esm".into(), target_master_names: vec!["Fallout4.esm".into()],
                preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            let key = |text: &str| parse_legacy_form_key_text(text, &run.interner).unwrap();
            let (script, creature, npc) = (key("000900:FalloutNV.esm"), key("000901:FalloutNV.esm"), key("000A01:FalloutNV.esm"));
            run.install_creature_dependency_admissions(vec![CreatureDependencyAdmission {
                source_form_key: script, source_signature: SigCode(*b"SCPT"), owner_family_ids: vec!["trog".into()], legacy_idle: None,
            }])?;
            run.legacy.creature_primary_npc_reservations = vec![CreaturePrimaryNpcReservation { source: creature, target: npc }];
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "FalloutNV.esm", temp.path().to_str().unwrap()).unwrap();
            assert_eq!(result.translated_scripts.len(), 1, "{:?}", result.skipped_records);
            assert_eq!(result.translated_scripts[0].papyrus_type, crate::fnv_legacy_scripting::script_synthesizer::PapyrusType::Actor);
            let failed = [crate::fnv_legacy_scripting::vmad::CompiledScriptEvidence {
                class_name: result.translated_scripts[0].script_class_name.clone(), relative_pex_path: String::new(), compiled_success: false,
            }];
            run.reconcile_fnv_compiled_scripts(&failed).unwrap();
            assert!(run.legacy.fnv_skipped_creature_scripts.contains(&script));
            assert!(run.legacy.creature_dependency_terminals.contains(&script));
            Ok::<_, RunError>(())
        }).unwrap();
    }
}
