use conv_core::error::ConversionError;
use super::*;
use conv_rigs::{CreatureLeveledNpcEntry, CreatureLeveledNpcProjection};
use super::super::templates::{
    LegacyTemplatePlan, resolve_template_plan,
};

/// The Ready families [`prepare`] would reach for a template candidate: one per branch whose visual owner has
/// a physical body recipe. It may name a family `prepare` then never reaches (an earlier branch fails); the
/// caller treats these as speculative.
pub fn branch_families<'e>(
    candidate: &CreatureDependencyCandidateReceipt,
    source_recipe: &super::super::recipe::CreatureRecordRecipeEntry,
    evidence: &'e FnvFo3LiveRecipeEvidence,
    records: &BTreeMap<StableFormKey, &Record>,
    raw_templates: &RawTemplates<'_>,
    interner: &StringInterner,
) -> Vec<&'e CreatureFamilyRecipeJob> {
    let game = source_recipe.provenance.game;
    let Some((_, source)) = stable_map_entry(records, &candidate.source) else {
        return Vec::new();
    };
    if !matches!(legacy_template_target(source, interner), Ok(Some(_))) {
        return Vec::new();
    }
    let Ok(plan) = resolve_template_plan(raw_templates.world, &candidate.source, game, &raw_templates.by_game[&game]) else {
        return Vec::new();
    };
    if matches!(plan, LegacyTemplatePlan::Creature(_)) {
        return Vec::new();
    }
    plan.branch_paths()
        .iter()
        .filter_map(|path| {
            let profile = plan.profile_at(path).ok()?;
            let visual_key = canonical_recipe_source_key(&profile.owners[6]);
            let visual = evidence
                .recipe_registry
                .records
                .iter()
                .find(|record| canonical_recipe_source_key(&record.source) == visual_key)?;
            let CreatureRecordRecipeDisposition::VisualOwner { rig, .. } = &visual.disposition else {
                return None;
            };
            evidence
                .recipe_registry
                .families
                .iter()
                .find(|family| &family.rig == rig)
                .filter(|family| matches!(family.disposition, FamilyRecipeDisposition::Ready))
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn prepare(
    input: FnvFo3LivePreparationBuildInput<'_>,
    candidate: &CreatureDependencyCandidateReceipt,
    source_recipe: &super::super::recipe::CreatureRecordRecipeEntry,
    evidence: &FnvFo3LiveRecipeEvidence,
    shared_recipe_registry: &Arc<CreatureFamilyRecipeRegistry>,
    winning_creatures: &BTreeMap<StableFormKey, &Record>,
    runtime_records: &BTreeMap<(LegacyCreatureGame, StableFormKey), &Record>,
    records: &BTreeMap<StableFormKey, &Record>,
    raw_templates: &RawTemplates<'_>,
    dependency_records: &BTreeMap<StableFormKey, &RuntimeDependencyRecordReceipt>,
    debris_records: &[&RuntimeDependencyRecordReceipt],
    settings: Option<ActionPointSettings>,
    prepared_action_families: &mut BTreeSet<String>,
    actor_action_plans: &BTreeMap<String, Vec<CreatureActorActionRecordPlan>>,
    family_cache: &mut PreparedFamilies,
    pooled: &mut PreparedFamilies,
    model_cache: &mut RuntimeModelCache,
    allocator: &mut FormKeyMapper<'_>,
    interner: &StringInterner,
) -> Result<
    Option<Vec<super::super::candidate_adapter::PendingCandidate>>,
    ConversionError,
> {
    let game = source_recipe.provenance.game;
    let source = stable_map_entry(records, &candidate.source)
        .map(|(_, record)| *record)
        .ok_or(ConversionError::InvalidData("template source CREA is unavailable".into()))?;
    if legacy_template_target(source, interner)?.is_none() {
        return Ok(None);
    }
    let plan = resolve_template_plan(raw_templates.world, &candidate.source, game, &raw_templates.by_game[&game])?;
    if matches!(plan, LegacyTemplatePlan::Creature(_)) {
        return Ok(None);
    }
    let settings = settings.ok_or(ConversionError::Missing("template source action point GMST winners are missing".into()))?;
    let wrapper = primary_reservation(&candidate.source, input.mapper_state, interner)
        .map_err(|error| ConversionError::context(format!("template wrapper reservation: {error:?}"), error))?;
    let plugin = &input.mapper_state.options.output_plugin_name;
    let paths = plan.branch_paths();
    let template_id = format!("{}|{}", legacy_game_name(game), super::super::stable_form(&candidate.source));
    let template_name = format!("{}_{:06X}", legacy_game_name(game), candidate.source.local);
    let leaf_keys = paths
        .iter()
        .map(|path| {
            let key = super::super::keyed_form_key(allocator, interner, "NPC_.creature_leaf", format_args!("{template_id}|{}", path_id(path)))?;
            Ok((path.clone(), TargetFormKey::new(key.local, plugin)))
        })
        .collect::<Result<BTreeMap<_, _>, ConversionError>>()?;
    let mut lists = Vec::new();
    let target = clone_lists(
        &plan,
        &mut Vec::new(),
        &leaf_keys,
        records,
        dependency_records,
        input.mapper_state,
        allocator,
        &mut lists,
        input.editor_id_prefix,
        (&template_id, &template_name),
        interner,
    )?;
    let templates = CreatureTemplateProjection {
        wrapper: TargetFormKey::new(wrapper.local, plugin),
        template: target,
        template_flags: 0x1fbf,
        leveled_lists: lists,
    };
    let mut results = Vec::new();
    let mut emitted_action_families = BTreeSet::new();
    for (ordinal, path) in paths.into_iter().enumerate() {
        let profile = plan.profile_at(&path)?;
        let visual_key = canonical_recipe_source_key(&profile.owners[6]);
        let visual = evidence
            .recipe_registry
            .records
            .iter()
            .find(|record| canonical_recipe_source_key(&record.source) == visual_key)
            .ok_or_else(|| ConversionError::InvalidData(format!("template visual owner {} has no recipe", profile.owners[6])))?;
        let rig = match &visual.disposition {
            CreatureRecordRecipeDisposition::VisualOwner { rig, .. } => rig,
            _ => {
                return Err(ConversionError::InvalidData(format!(
                    "template visual owner {} has no physical body recipe",
                    profile.owners[6]
                )));
            }
        };
        let family = evidence
            .recipe_registry
            .families
            .iter()
            .find(|family| &family.rig == rig)
            .filter(|family| matches!(family.disposition, FamilyRecipeDisposition::Ready))
            .ok_or_else(|| ConversionError::InvalidData(format!("template visual family {rig:?} is not ready")))?;
        let family_assets = family_cache
            .entry(rig.clone())
            .or_insert_with(|| {
                pooled.remove(rig).unwrap_or_else(|| prepare_live_family(
                    family,
                    evidence,
                    input.source_data_root,
                    input.mod_data_roots,
                    input.private_staging_root,
                    runtime_records,
                    interner,
                ))
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let (_, stats_record) = stable_map_entry(winning_creatures, &profile.owners[1])
            .ok_or(ConversionError::Missing("template Stats owner is missing".into()))?;
        let stats = legacy_creature_stats(stats_record, settings, interner)?;
        let is_wrapper = ordinal == 0;
        let leaf = leaf_keys
            .get(&path)
            .expect("every source branch was reserved")
            .clone();
        let reservation = if is_wrapper {
            wrapper
        } else {
            FormKey {
                local: leaf.local,
                plugin: interner.intern(plugin),
            }
        };
        let receipt = LegacyTemplateBranchReceipt::new(&plan, path, game, is_wrapper)?;
        let family_id = canonical_fnv_fo3_family_id(rig);
        let actor_actions = if !prepared_action_families.contains(&family_id)
            && emitted_action_families.insert(family_id.clone())
        {
            actor_action_plans
                .get(&family_id)
                .cloned()
                .ok_or(ConversionError::Missing("template family actor actions are missing".into()))?
        } else {
            Vec::new()
        };
        results.push(prepare_live_candidate(
            candidate,
            visual,
            family,
            source,
            stats,
            reservation,
            family_assets,
            evidence,
            shared_recipe_registry,
            winning_creatures,
            dependency_records,
            debris_records,
            runtime_records,
            model_cache,
            input.source_data_root,
            input.mod_data_roots,
            input.private_staging_root,
            input.mapper_state,
            allocator,
            plugin,
            input.editor_id_prefix,
            input.converted_masters,
            input.retargeted_records,
            actor_actions,
            input.compiled_script,
            Some(receipt),
            is_wrapper.then(|| templates.clone()),
            is_wrapper.then_some(leaf),
            raw_templates,
            interner,
        )?);
    }
    // Only a template that prepared every branch claims its families' actions; a failed one leaves them to the next candidate.
    prepared_action_families.extend(emitted_action_families);
    Ok(Some(results))
}

#[allow(clippy::too_many_arguments)]
fn clone_lists(
    plan: &LegacyTemplatePlan,
    path: &mut Vec<usize>,
    leaves: &BTreeMap<Vec<usize>, TargetFormKey>,
    records: &BTreeMap<StableFormKey, &Record>,
    dependency_records: &BTreeMap<StableFormKey, &RuntimeDependencyRecordReceipt>,
    mapper: &MapperState,
    allocator: &mut FormKeyMapper<'_>,
    lists: &mut Vec<CreatureLeveledNpcProjection>,
    prefix: &str,
    (template_id, template_name): (&str, &str),
    interner: &StringInterner,
) -> Result<CreatureTargetRecordReference, ConversionError> {
    if let LegacyTemplatePlan::Base(source) = plan {
        // shortcut: the run does not read whether the base holds an NPC_ or an LVLN here; the LVLO needs only the
        // FormKey and a master dependency is checked by plugin. Read the converted master once a check needs the type.
        return mapped_target_reference(source, "NPC_", mapper, interner);
    }
    let LegacyTemplatePlan::Leveled { source, entries } = plan else {
        return Ok(CreatureTargetRecordReference::new(
            "NPC_",
            leaves
                .get(path)
                .ok_or(ConversionError::Missing("template leaf reservation is missing".into()))?
                .clone(),
        ));
    };
    let (_, record) = stable_map_entry(records, source).ok_or(ConversionError::Missing("template LVLC source is missing".into()))?;
    let chance_none = list_byte(record, "LVLD")?;
    let flags = list_byte(record, "LVLF")?;
    let global = exact_optional_record_form_key(record, "LVLG", interner)?;
    if chance_none != 0 || global.is_some() {
        return Err(ConversionError::InvalidData(format!(
            "template {source} requires the source default-CREA no-selection overlay"
        )));
    }
    if flags & !1 != 0 {
        return Err(ConversionError::InvalidData(format!(
            "template {source} has unproved list selection flags {flags:#x}"
        )));
    }
    let source_entries = record
        .fields
        .iter()
        .enumerate()
        .filter(|(_, field)| field.sig.as_str() == "LVLO")
        .collect::<Vec<_>>();
    if source_entries.len() != entries.len() {
        return Err(ConversionError::InvalidData("template plan changed source LVLO cardinality".to_string()));
    }
    let target = super::super::keyed_form_key(allocator, interner, "LVLN.creature_template", format_args!("{template_id}|{}", path_id(path)))?;
    let target = TargetFormKey::new(target.local, &mapper.options.output_plugin_name);
    let mut target_entries = Vec::new();
    for (index, ((field_index, field), child)) in
        source_entries.into_iter().zip(entries).enumerate()
    {
        let FieldValue::Struct(fields) = &field.value else {
            return Err(ConversionError::InvalidData("template LVLO has not been source-master decoded".to_string()));
        };
        let scalar = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| interner.resolve(*key) == Some(name))
                .and_then(|(_, value)| match value {
                    FieldValue::Bytes(bytes) if bytes.len() == 2 => {
                        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
                    }
                    value => integer_value(value).and_then(|value| u16::try_from(value).ok()),
                })
                .ok_or_else(|| ConversionError::InvalidData(format!("template {source} LVLO[{index}] lacks {name}")))
        };
        path.push(index);
        let reference = clone_lists(
            child,
            path,
            leaves,
            records,
            dependency_records,
            mapper,
            allocator,
            lists,
            prefix,
            (template_id, template_name),
            interner,
        )?;
        path.pop();
        let ownership = record
            .fields
            .get(field_index + 1)
            .filter(|field| field.sig.as_str() == "COED")
            .map(|field| {
                let coed_index = record.fields[..field_index + 1]
                    .iter()
                    .filter(|field| field.sig.as_str() == "COED")
                    .count();
                let dependency = stable_map_entry(dependency_records, source)
                    .map(|(_, record)| *record)
                    .ok_or(ConversionError::Missing("template COED dependency receipt missing".into()))?;
                exact_inventory_ownership(&field.value, coed_index, dependency, mapper, interner)
            })
            .transpose()?;
        target_entries.push(CreatureLeveledNpcEntry {
            level: scalar("level")?,
            count: scalar("count")?,
            reference,
            ownership,
        });
    }
    lists.push(CreatureLeveledNpcProjection {
        form_key: target.clone(),
        editor_id: format!("{prefix}_CreatureTemplateList_{template_name}{}", path.iter().map(|index| format!("_{index}")).collect::<String>()),
        chance_none: 0,
        flags,
        global: None,
        entries: target_entries,
    });
    Ok(CreatureTargetRecordReference::new("LVLN", target))
}

pub(super) fn path_id(path: &[usize]) -> String {
    path.iter().map(usize::to_string).collect::<Vec<_>>().join(".")
}

fn list_byte(record: &Record, signature: &str) -> Result<u8, ConversionError> {
    let Some(field) = record
        .fields
        .iter()
        .find(|field| field.sig.as_str() == signature)
    else {
        return Ok(0);
    };
    match &field.value {
        FieldValue::Bytes(bytes) if bytes.len() == 1 => Ok(bytes[0]),
        value => integer_value(value)
            .and_then(|value| u8::try_from(value).ok())
            .ok_or_else(|| ConversionError::InvalidData(format!("template {signature} is not a source byte"))),
    }
}
