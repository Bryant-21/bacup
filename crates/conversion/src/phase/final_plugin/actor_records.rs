//! FO4 actor facts no single conversion path owns, applied once to the built plugin. A leveled actor's scripts come from its original
//! base, so a script on the selected list member never binds: FO3/FNV run it on a wrapper with Use Script, which is where a script every
//! member shares belongs. A "spawn nothing" row cannot become a chance-none (FO4 spawns a fallback actor), so an actor whose only script
//! removes it on load carries the RemoveOnLoad ability instead. `TESNPC::InitializeData` starts NPCs at SpeedMult 100 and vanilla NPC_ all
//! write that row; without it the CK warns "bad Speed Mult" and the actor value reads 0.

use rustc_hash::FxHashSet;
use std::collections::{BTreeMap, BTreeSet};

use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use conv_rules_legacy::translate::legacy_perks::REMOVE_ON_LOAD_ABILITY;
use papyrus_core::ast::{Expr, Stmt};

use crate::game::Game;
use crate::phase::{LogLevel, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::session::open_session;
use crate::source_rig::{SPEED_MULT_ACTOR_VALUE, npc_has_property, upsert_npc_properties};

/// `TESActorBaseData` template use-flag `TU_SCRIPT`.
const TEMPLATE_USE_SCRIPT: u64 = 0x200;
const ACBS_TEMPLATE_FLAGS_OFFSET: usize = 14;
const NEUTRAL_SPEED_MULT: f32 = 100.0;

fn field<'a>(record: &'a Record, signature: &str) -> Option<&'a FieldValue> {
    record.fields.iter().find(|entry| entry.sig.as_str() == signature).map(|entry| &entry.value)
}

fn form_key(value: &FieldValue) -> Option<FormKey> {
    match value {
        FieldValue::FormKey(key) => Some(*key),
        _ => None,
    }
}

fn list_entries(record: &Record, interner: &StringInterner) -> Vec<FormKey> {
    record
        .fields
        .iter()
        .filter(|entry| entry.sig.as_str() == "LVLO")
        .filter_map(|entry| match &entry.value {
            FieldValue::Struct(members) => members
                .iter()
                .find(|(name, _)| interner.resolve(*name) == Some("npc"))
                .and_then(|(_, value)| form_key(value)),
            _ => None,
        })
        .collect()
}

fn collect_list_members(
    list: u32,
    lists: &BTreeMap<u32, Vec<FormKey>>,
    visiting: &mut Vec<u32>,
    members: &mut Vec<u32>,
) {
    if visiting.contains(&list) {
        return;
    }
    visiting.push(list);
    for entry in lists.get(&list).into_iter().flatten() {
        if lists.contains_key(&entry.local) {
            collect_list_members(entry.local, lists, visiting, members);
        } else {
            members.push(entry.local);
        }
    }
    visiting.pop();
}

fn uses_template_script(record: &Record, interner: &StringInterner) -> bool {
    match field(record, "ACBS") {
        Some(FieldValue::Struct(members)) => members
            .iter()
            .any(|(name, value)| interner.resolve(*name) == Some("template_flags") && matches!(value, FieldValue::Uint(flags) if flags & TEMPLATE_USE_SCRIPT != 0)),
        // A built plugin's ACBS decodes as raw bytes.
        Some(FieldValue::Bytes(bytes)) => bytes.get(ACBS_TEMPLATE_FLAGS_OFFSET + 1).is_some_and(|high| high & (TEMPLATE_USE_SCRIPT >> 8) as u8 != 0),
        _ => false,
    }
}

/// The script a list member runs: its own, or with Use Script its NPC_ template's
/// (`GameScript::GetScriptedNPCBase`).
fn member_script<'a>(mut member: u32, npcs: &'a BTreeMap<u32, Record>, interner: &StringInterner) -> Option<&'a FieldEntry> {
    let mut visited = Vec::new();
    loop {
        let npc = npcs.get(&member)?;
        match field(npc, "TPLT").and_then(form_key) {
            Some(template)
                if uses_template_script(npc, interner)
                    && template.plugin == npc.form_key.plugin
                    && npcs.contains_key(&template.local)
                    && !visited.contains(&template.local) =>
            {
                visited.push(member);
                member = template.local;
            }
            _ => return npc.fields.iter().find(|entry| entry.sig.as_str() == "VMAD"),
        }
    }
}

fn is_self(expr: &Expr) -> bool {
    match expr {
        Expr::NameExpr { name, .. } => name.eq_ignore_ascii_case("self"),
        Expr::CastExpr { expr, .. } => is_self(expr),
        _ => false,
    }
}

fn self_call(stmt: &Stmt) -> Option<&str> {
    match stmt {
        Stmt::ExprStmt { expr: Expr::CallExpr { function, .. }, .. } => Some(function),
        Stmt::ExprStmt { expr: Expr::DotCallExpr { object, method, .. }, .. } if is_self(object) => Some(method),
        _ => None,
    }
}

/// Empty `If` blocks are what a translated source block with no FO4 effect leaves.
fn inert(body: &[Stmt]) -> bool {
    body.iter().all(|stmt| {
        matches!(stmt, Stmt::IfStmt { body, elseif_clauses, else_body, .. }
            if inert(body) && inert(else_body) && elseif_clauses.iter().all(|clause| inert(&clause.body)))
    })
}

/// A script whose only effect is to kill, disable or delete its own actor in `OnLoad` (besides marking it
/// destroyed and setting its own variables).
fn removes_itself_on_load(psc: &str) -> bool {
    const REMOVALS: [&str; 6] = ["kill", "killessential", "killsilent", "disable", "disablenowait", "delete"];
    let Some(script) = papyrus_core::parser::parse_script(psc).ast else { return false };
    if !script.functions.is_empty() || !script.states.is_empty() {
        return false;
    }
    let mut removes = false;
    for event in &script.events {
        if !event.name.eq_ignore_ascii_case("OnLoad") {
            if !inert(&event.body) {
                return false;
            }
            continue;
        }
        for stmt in &event.body {
            match self_call(stmt).map(str::to_ascii_lowercase) {
                Some(method) if REMOVALS.contains(&method.as_str()) => removes = true,
                Some(method) if method == "setdestroyed" => {}
                Some(_) => return false,
                None if matches!(stmt, Stmt::AssignStmt { target: Expr::NameExpr { .. }, value: Expr::LiteralExpr { .. }, .. }) => {}
                None => return false,
            }
        }
    }
    removes
}

/// The script names of a built `VMAD` (v5/v6: version, object format, count, then each name).
fn vmad_script_names(value: &FieldValue) -> Option<Vec<String>> {
    let FieldValue::Bytes(bytes) = value else { return None };
    let count = u16::from_le_bytes(bytes.get(4..6)?.try_into().ok()?);
    if count != 1 {
        // Only a lone script is a candidate; reading past the first would mean decoding its properties.
        return Some(vec![String::new(); usize::from(count)]);
    }
    let len = usize::from(u16::from_le_bytes(bytes.get(6..8)?.try_into().ok()?));
    Some(vec![String::from_utf8_lossy(bytes.get(8..8 + len)?).into_owned()])
}

/// NPC_ whose only script removes it on load.
fn self_removing_npcs(npcs: &BTreeMap<u32, Record>, removers: &FxHashSet<String>) -> Vec<u32> {
    npcs.iter()
        .filter(|(_, npc)| {
            field(npc, "VMAD")
                .and_then(vmad_script_names)
                .is_some_and(|names| matches!(names.as_slice(), [name] if removers.contains(&name.to_ascii_lowercase())))
        })
        .map(|(local, _)| *local)
        .collect()
}

fn add_spell(npc: &mut Record, spell: FormKey) {
    let count_at = npc.fields.iter().position(|entry| entry.sig.as_str() == "SPCT");
    if let Some(at) = count_at {
        match &mut npc.fields[at].value {
            FieldValue::Uint(count) => *count += 1,
            FieldValue::Bytes(bytes) if bytes.len() == 4 => {
                let count = u32::from_le_bytes(bytes[..4].try_into().unwrap()) + 1;
                bytes.copy_from_slice(&count.to_le_bytes());
            }
            _ => return,
        }
        let last = npc.fields.iter().rposition(|entry| entry.sig.as_str() == "SPLO").unwrap_or(at);
        npc.fields.insert(last + 1, FieldEntry { sig: SubrecordSig::from_str("SPLO").unwrap(), value: FieldValue::FormKey(spell) });
        return;
    }
    // FO4 order: SPCT/SPLO follow RNAM (race).
    let at = ["RNAM", "TPTA", "TPLT", "ACBS"]
        .iter()
        .find_map(|signature| npc.fields.iter().rposition(|entry| entry.sig.as_str() == *signature))
        .map_or(npc.fields.len(), |index| index + 1);
    npc.fields.insert(at, FieldEntry { sig: SubrecordSig::from_str("SPCT").unwrap(), value: FieldValue::Uint(1) });
    npc.fields.insert(at + 1, FieldEntry { sig: SubrecordSig::from_str("SPLO").unwrap(), value: FieldValue::FormKey(spell) });
}

fn clear_template_use_script(record: &mut Record, interner: &StringInterner) -> bool {
    let Some(entry) = record.fields.iter_mut().find(|entry| entry.sig.as_str() == "ACBS") else { return false };
    match &mut entry.value {
        FieldValue::Struct(members) => {
            let Some((_, FieldValue::Uint(flags))) = members.iter_mut().find(|(name, _)| interner.resolve(*name) == Some("template_flags")) else {
                return false;
            };
            let was_set = *flags & TEMPLATE_USE_SCRIPT != 0;
            *flags &= !TEMPLATE_USE_SCRIPT;
            was_set
        }
        FieldValue::Bytes(bytes) if bytes.len() >= ACBS_TEMPLATE_FLAGS_OFFSET + 2 => {
            let high_bit = (TEMPLATE_USE_SCRIPT >> 8) as u8;
            let was_set = bytes[ACBS_TEMPLATE_FLAGS_OFFSET + 1] & high_bit != 0;
            bytes[ACBS_TEMPLATE_FLAGS_OFFSET + 1] &= !high_bit;
            was_set
        }
        _ => false,
    }
}

#[derive(Default)]
struct ScriptMoves {
    changed: BTreeSet<u32>,
    ambiguous_wrappers: Vec<u32>,
}

/// Lifts list-member scripts onto the wrappers that ran them in the source: those with Use Script whose every
/// member runs the same script. A member keeps its script when it is placed directly (there it is its own
/// original base), when it templates another NPC_, or when a wrapper listing it did not take that script.
fn move_list_scripts_to_wrappers(
    npcs: &mut BTreeMap<u32, Record>,
    lists: &BTreeMap<u32, Vec<FormKey>>,
    placed: &FxHashSet<u32>,
    interner: &StringInterner,
) -> ScriptMoves {
    let mut moves = ScriptMoves::default();
    let wrappers = npcs
        .iter()
        .filter_map(|(local, npc)| {
            let template = field(npc, "TPLT").and_then(form_key)?;
            lists.contains_key(&template.local).then_some((*local, template.local))
        })
        .collect::<Vec<_>>();
    let mut wrapped_members = FxHashSet::default();
    let mut uncovered_members = FxHashSet::default();
    for (wrapper, list) in wrappers {
        let mut members = Vec::new();
        collect_list_members(list, lists, &mut Vec::new(), &mut members);
        let mut scripts: Vec<FieldEntry> = Vec::new();
        let mut every_member_scripted = true;
        for member in &members {
            let Some(script) = member_script(*member, npcs, interner) else {
                every_member_scripted = false;
                continue;
            };
            if !scripts.iter().any(|known| known.value == script.value) {
                scripts.push(script.clone());
            }
            if npcs.get(member).is_some_and(|npc| field(npc, "VMAD").is_some()) {
                wrapped_members.insert(*member);
            }
        }
        let npc = npcs.get_mut(&wrapper).expect("wrapper came from this map");
        if field(npc, "VMAD").is_none() && uses_template_script(npc, interner) && !scripts.is_empty() {
            if every_member_scripted && scripts.len() == 1 {
                let at = npc.fields.iter().position(|entry| entry.sig.as_str() == "EDID").map_or(0, |index| index + 1);
                npc.fields.insert(at, scripts.remove(0));
                moves.changed.insert(wrapper);
            } else {
                moves.ambiguous_wrappers.push(wrapper);
            }
        }
        if field(npc, "VMAD").is_some() && clear_template_use_script(npc, interner) {
            moves.changed.insert(wrapper);
        }
        let wrapper_script = field(npc, "VMAD").cloned();
        for member in &members {
            if npcs.get(member).and_then(|npc| field(npc, "VMAD")).is_some_and(|script| wrapper_script.as_ref() != Some(script)) {
                uncovered_members.insert(*member);
            }
        }
    }
    // An NPC_ templated on a member inherits its script through the template chain, not through a list.
    let template_roots = npcs.values().filter_map(|npc| field(npc, "TPLT").and_then(form_key)).map(|key| key.local).collect::<FxHashSet<_>>();
    for member in wrapped_members {
        if !placed.contains(&member)
            && !uncovered_members.contains(&member)
            && !template_roots.contains(&member)
            && let Some(npc) = npcs.get_mut(&member)
        {
            npc.fields.retain(|entry| entry.sig.as_str() != "VMAD");
            moves.changed.insert(member);
        }
    }
    moves
}

pub(super) fn repair(ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
    if ctx.run.target != Game::Fo4 {
        return Ok(PhaseReport::default());
    }
    let internal = |error: crate::session::SessionError| PhaseError::Internal(error.to_string());
    let mut session = open_session(ctx.run.target_handle_id, None).map_err(|e| PhaseError::Internal(e.to_string()))?;
    let output_plugin = ctx.run.interner.intern(&session.target_slot().parsed.plugin_name);
    let interner = &ctx.run.interner;
    let schema = &ctx.run.schema_target;
    let own = |keys: Vec<FormKey>| keys.into_iter().filter(|key| key.plugin == output_plugin).collect::<Vec<_>>();

    let mut npcs = BTreeMap::new();
    for key in own(session.form_keys_of_sig(SigCode(*b"NPC_"), interner).map_err(internal)?) {
        npcs.insert(key.local, session.record_decoded(&key, schema, interner).map_err(internal)?);
    }
    let mut lists = BTreeMap::new();
    for key in own(session.form_keys_of_sig(SigCode(*b"LVLN"), interner).map_err(internal)?) {
        let list = session.record_decoded(&key, schema, interner).map_err(internal)?;
        lists.insert(key.local, list_entries(&list, interner));
    }
    let mut placed = FxHashSet::default();
    for key in own(session.form_keys_of_sig(SigCode(*b"ACHR"), interner).map_err(internal)?) {
        let reference = session.record_decoded(&key, schema, interner).map_err(internal)?;
        placed.extend(field(&reference, "NAME").and_then(form_key).map(|base| base.local));
    }

    let mut ability = None;
    for key in own(session.form_keys_of_sig(SigCode(*b"SPEL"), interner).map_err(internal)?) {
        let spell = session.record_decoded(&key, schema, interner).map_err(internal)?;
        if spell.eid.and_then(|eid| interner.resolve(eid)) == Some(REMOVE_ON_LOAD_ABILITY) {
            ability = Some(key);
            break;
        }
    }
    // This pass opens the built plugin in a run of its own, so the scripts are read from the mod's sources.
    // Only the scripts an NPC_ carries alone: parsing every translated script costs minutes.
    let removers = npcs
        .values()
        .filter(|_| ability.is_some())
        .filter_map(|npc| field(npc, "VMAD").and_then(vmad_script_names))
        .filter_map(|names| <[String; 1]>::try_from(names).ok())
        .map(|[name]| name)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|name| {
            std::fs::read_to_string(ctx.mod_path.join("Scripts").join("Source").join("User").join(format!("{name}.psc")))
                .is_ok_and(|psc| psc.to_ascii_lowercase().contains("event onload") && removes_itself_on_load(&psc))
        })
        .map(|name| name.to_ascii_lowercase())
        .collect::<FxHashSet<_>>();
    let self_removing = self_removing_npcs(&npcs, &removers);
    let mut swapped = BTreeSet::new();
    if let Some(ability) = ability {
        for local in &self_removing {
            let npc = npcs.get_mut(local).expect("self-removing actors come from this map");
            npc.fields.retain(|entry| entry.sig.as_str() != "VMAD");
            add_spell(npc, ability);
            swapped.insert(*local);
        }
    }

    let moves = move_list_scripts_to_wrappers(&mut npcs, &lists, &placed, interner);
    let scripts_moved = moves.changed.len();
    let mut changed = moves.changed;
    changed.extend(&swapped);
    let fallout4 = interner.intern("Fallout4.esm");
    for (local, npc) in &mut npcs {
        if !npc_has_property(npc, SPEED_MULT_ACTOR_VALUE, interner) {
            upsert_npc_properties(npc, [(SPEED_MULT_ACTOR_VALUE, NEUTRAL_SPEED_MULT)], fallout4, interner);
            changed.insert(*local);
        }
    }

    let mut report = PhaseReport::default();
    for local in &changed {
        ctx.check_cancel()?;
        let npc = npcs.remove(local).expect("changed records come from this map");
        if session.replace_record_contents(npc, schema, interner).map_err(internal)? {
            report.records_changed += 1;
        }
    }
    report.warnings = moves.ambiguous_wrappers.len() as u32;
    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
        phase: "finalize_plugin_records",
        level: if moves.ambiguous_wrappers.is_empty() { LogLevel::Info } else { LogLevel::Warn },
        message: format!(
            "actor records: {} NPC_ updated, {scripts_moved} by leveled script moves, {} self-removing actors given {REMOVE_ON_LOAD_ABILITY}; {} wrappers skipped whose list members do not share one script {:06X?}",
            report.records_changed,
            swapped.len(),
            moves.ambiguous_wrappers.len(),
            &moves.ambiguous_wrappers[..moves.ambiguous_wrappers.len().min(8)],
        ),
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::SubrecordSig;

    fn entry(signature: &str, value: FieldValue) -> FieldEntry {
        FieldEntry { sig: SubrecordSig::from_str(signature).unwrap(), value }
    }

    fn key(interner: &StringInterner, local: u32) -> FormKey {
        FormKey { local, plugin: interner.intern("Out.esm") }
    }

    fn npc(interner: &StringInterner, local: u32, fields: Vec<FieldEntry>) -> Record {
        let mut all = vec![entry("EDID", FieldValue::String(interner.intern("Actor")))];
        all.extend(fields);
        let mut record = Record::new(SigCode(*b"NPC_"), key(interner, local));
        record.fields = all.into_iter().collect();
        record
    }

    fn acbs(interner: &StringInterner, template_flags: u64) -> FieldEntry {
        entry("ACBS", FieldValue::Struct(vec![(interner.intern("template_flags"), FieldValue::Uint(template_flags))]))
    }

    fn template_flags(record: &Record, interner: &StringInterner) -> u64 {
        match field(record, "ACBS") {
            Some(FieldValue::Bytes(bytes)) => u64::from(u16::from_le_bytes([bytes[14], bytes[15]])),
            Some(FieldValue::Struct(members)) => match members.iter().find(|(name, _)| interner.resolve(*name) == Some("template_flags")) {
                Some((_, FieldValue::Uint(flags))) => *flags,
                other => panic!("template_flags {other:?}"),
            },
            other => panic!("ACBS {other:?}"),
        }
    }

    fn vmad(tag: u32) -> FieldEntry {
        entry("VMAD", FieldValue::Uint(u64::from(tag)))
    }

    fn fixture() -> (StringInterner, BTreeMap<u32, Record>, BTreeMap<u32, Vec<FormKey>>) {
        let interner = StringInterner::new();
        let mut npcs = BTreeMap::new();
        let wrapper = npc(&interner, 0x10, vec![entry("TPLT", FieldValue::FormKey(key(&interner, 0x20))), acbs(&interner, 0x1fbf)]);
        npcs.insert(0x10, wrapper);
        npcs.insert(0x11, npc(&interner, 0x11, vec![acbs(&interner, 0), vmad(1)]));
        npcs.insert(0x12, npc(&interner, 0x12, vec![acbs(&interner, 0), vmad(1)]));
        let lists = BTreeMap::from([(0x20, vec![key(&interner, 0x21), key(&interner, 0x11)]), (0x21, vec![key(&interner, 0x12)])]);
        (interner, npcs, lists)
    }

    #[test]
    fn a_list_script_moves_to_its_wrapper_and_the_wrapper_owns_it() {
        let (interner, mut npcs, lists) = fixture();
        let moves = move_list_scripts_to_wrappers(&mut npcs, &lists, &FxHashSet::default(), &interner);
        assert!(moves.ambiguous_wrappers.is_empty());
        assert_eq!(field(&npcs[&0x10], "VMAD"), Some(&FieldValue::Uint(1)));
        assert_eq!(npcs[&0x10].fields[1].sig.as_str(), "VMAD");
        assert_eq!(template_flags(&npcs[&0x10], &interner), 0x1dbf);
        assert!(field(&npcs[&0x11], "VMAD").is_none());
    }

    #[test]
    fn built_plugin_records_decode_into_the_shapes_this_pass_reads() {
        use conv_legacy_model::schema::AuthoringSchema;
        use esp_authoring_core::plugin_runtime::{plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_new_no_py};

        let interner = StringInterner::new();
        let plugin = "ActorRoundTrip.esm";
        let own = |local| FormKey { local, plugin: interner.intern(plugin) };
        let handle = plugin_handle_new_no_py(plugin, Some("fo4"));
        plugin_handle_add_master_native(handle, "Fallout4.esm", None).unwrap();
        let schema = AuthoringSchema::for_game("fo4").unwrap();
        let mut acbs = vec![0u8; 20];
        acbs[14..16].copy_from_slice(&0x1fbf_u16.to_le_bytes());
        let bytes = |signature: &str, data: Vec<u8>| entry(signature, FieldValue::Bytes(data.into_iter().collect()));
        let mut wrapper = Record::new(SigCode(*b"NPC_"), own(0xA00));
        wrapper.fields.extend([bytes("ACBS", acbs.clone()), entry("TPLT", FieldValue::FormKey(own(0xA02)))]);
        let mut member = Record::new(SigCode(*b"NPC_"), own(0xA01));
        let script = vec![6, 0, 2, 0, 0, 0];
        member.fields.extend([bytes("VMAD", script.clone()), bytes("ACBS", vec![0; 20])]);
        let mut list = Record::new(SigCode(*b"LVLN"), own(0xA02));
        let mut lvlo = vec![1, 0, 0, 0];
        lvlo.extend(0x0100_0A01_u32.to_le_bytes());
        lvlo.extend([1, 0, 0, 0]);
        list.fields.push(bytes("LVLO", lvlo));
        let mut session = open_session(handle, None).unwrap();
        session.add_records(vec![wrapper, member, list], &schema, &interner).unwrap();

        let list = session.record_decoded(&own(0xA02), &schema, &interner).unwrap();
        let lists = BTreeMap::from([(0xA02, list_entries(&list, &interner))]);
        assert_eq!(lists[&0xA02].iter().map(|key| key.local).collect::<Vec<_>>(), vec![0xA01]);
        let mut npcs = BTreeMap::new();
        for local in [0xA00, 0xA01] {
            npcs.insert(local, session.record_decoded(&own(local), &schema, &interner).unwrap());
        }
        assert!(matches!(field(&npcs[&0xA01], "VMAD"), Some(FieldValue::Bytes(_))), "vmad_script_names reads raw VMAD bytes");
        move_list_scripts_to_wrappers(&mut npcs, &lists, &FxHashSet::default(), &interner);
        assert!(field(&npcs[&0xA00], "VMAD").is_some());
        assert!(field(&npcs[&0xA01], "VMAD").is_none());
        session.replace_record_contents(npcs.remove(&0xA00).unwrap(), &schema, &interner).unwrap();
        let wrapper = session.record_decoded(&own(0xA00), &schema, &interner).unwrap();
        assert_eq!(template_flags(&wrapper, &interner), 0x1dbf);
        drop(session);
        assert!(plugin_handle_close_native(handle));
    }

    #[test]
    fn a_member_placed_directly_keeps_its_script() {
        let (interner, mut npcs, lists) = fixture();
        let placed = FxHashSet::from_iter([0x11]);
        move_list_scripts_to_wrappers(&mut npcs, &lists, &placed, &interner);
        assert!(field(&npcs[&0x11], "VMAD").is_some());
        assert!(field(&npcs[&0x10], "VMAD").is_some());
    }

    #[test]
    fn distinct_list_scripts_do_not_guess_a_wrapper_script() {
        let (interner, mut npcs, lists) = fixture();
        npcs.insert(0x12, npc(&interner, 0x12, vec![acbs(&interner, 0), vmad(2)]));
        let moves = move_list_scripts_to_wrappers(&mut npcs, &lists, &FxHashSet::default(), &interner);
        assert_eq!(moves.ambiguous_wrappers, vec![0x10]);
        assert!(field(&npcs[&0x10], "VMAD").is_none());
        assert_eq!(template_flags(&npcs[&0x10], &interner), 0x1fbf);
        assert!(field(&npcs[&0x11], "VMAD").is_some());
        assert!(field(&npcs[&0x12], "VMAD").is_some());
    }

    #[test]
    fn a_member_that_templates_other_actors_keeps_its_script() {
        let interner = StringInterner::new();
        let (root, wrapper, list, child) = (0x08F115, 0x1543F4, 0x1543F0, 0x08F116);
        let mut npcs = BTreeMap::from([
            (wrapper, npc(&interner, wrapper, vec![entry("TPLT", FieldValue::FormKey(key(&interner, list))), acbs(&interner, 0x1fbf)])),
            (root, npc(&interner, root, vec![acbs(&interner, 0), vmad(1)])),
            (child, npc(&interner, child, vec![entry("TPLT", FieldValue::FormKey(key(&interner, root))), acbs(&interner, TEMPLATE_USE_SCRIPT)])),
        ]);
        let lists = BTreeMap::from([(list, vec![key(&interner, root)])]);
        move_list_scripts_to_wrappers(&mut npcs, &lists, &FxHashSet::default(), &interner);
        assert_eq!(field(&npcs[&wrapper], "VMAD"), Some(&FieldValue::Uint(1)));
        assert_eq!(field(&npcs[&root], "VMAD"), Some(&FieldValue::Uint(1)));
    }

    #[test]
    fn a_member_scripted_through_its_template_counts_as_scripted() {
        let (interner, mut npcs, lists) = fixture();
        npcs.insert(0x12, npc(&interner, 0x12, vec![entry("TPLT", FieldValue::FormKey(key(&interner, 0x11))), acbs(&interner, TEMPLATE_USE_SCRIPT)]));
        move_list_scripts_to_wrappers(&mut npcs, &lists, &FxHashSet::default(), &interner);
        assert_eq!(field(&npcs[&0x10], "VMAD"), Some(&FieldValue::Uint(1)));
    }

    const SPAWN_NOTHING_PSC: &str = "ScriptName FNV_S_159603 extends Actor Conditional\n\nInt Property bDead Auto Conditional\n\n\
        Event OnDeath(Actor akKiller)\nEndEvent\n\nEvent OnCombatStateChanged(Actor akTarget, Int aeCombatState)\n    If (aeCombatState == 1)\n    EndIf\nEndEvent\n\n\
        Event OnLoad()\n    (Self as Actor).Kill()\n    Self.SetDestroyed(1 != 0)\n    bDead = 1\nEndEvent\n";

    #[test]
    fn only_a_script_that_just_removes_its_actor_on_load_is_recognised() {
        assert!(removes_itself_on_load(SPAWN_NOTHING_PSC));
        let with_death_effect = SPAWN_NOTHING_PSC.replace("Event OnDeath(Actor akKiller)\n", "Event OnDeath(Actor akKiller)\n    Self.AddItem(None, 1)\n");
        assert!(!removes_itself_on_load(&with_death_effect));
        assert!(!removes_itself_on_load(&SPAWN_NOTHING_PSC.replace("(Self as Actor).Kill()", "akOther.Kill()")));
        assert!(!removes_itself_on_load(&SPAWN_NOTHING_PSC.replace("(Self as Actor).Kill()", "Self.SetAlert()")));
    }

    #[test]
    fn a_self_removing_actor_trades_its_script_for_the_ability_after_its_race() {
        let interner = StringInterner::new();
        let mut script = vec![6, 0, 2, 0, 1, 0];
        script.extend((b"FNV_S_159603".len() as u16).to_le_bytes());
        script.extend(b"FNV_S_159603");
        let bytes = |data: Vec<u8>| FieldValue::Bytes(data.into_iter().collect());
        let race = entry("RNAM", FieldValue::FormKey(key(&interner, 0x30)));
        let npcs = BTreeMap::from([
            (0x11, npc(&interner, 0x11, vec![entry("VMAD", bytes(script)), race.clone(), entry("DATA", bytes(vec![]))])),
            (0x12, npc(&interner, 0x12, vec![entry("VMAD", bytes(vec![6, 0, 2, 0, 0, 0])), race])),
        ]);
        let removers = FxHashSet::from_iter(["fnv_s_159603".to_string()]);
        assert_eq!(self_removing_npcs(&npcs, &removers), vec![0x11]);
        let mut dummy = npcs[&0x11].clone();
        dummy.fields.retain(|entry| entry.sig.as_str() != "VMAD");
        add_spell(&mut dummy, key(&interner, 0x40));
        let order = dummy.fields.iter().map(|entry| entry.sig.as_str().to_string()).collect::<Vec<_>>();
        assert_eq!(order, ["EDID", "RNAM", "SPCT", "SPLO", "DATA"]);
        add_spell(&mut dummy, key(&interner, 0x41));
        assert_eq!(field(&dummy, "SPCT"), Some(&FieldValue::Uint(2)));
        assert_eq!(dummy.fields[4].value, FieldValue::FormKey(key(&interner, 0x41)));
    }
}
