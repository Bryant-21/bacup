//! Starfield legendary mods in FO4's legendary roller (`conv_rules_starfield::legendary`), written by `emit_starfield_runtime_data`: one FLST per
//! distinct allowed-keyword set (`B21_SF_LegendaryKeywords_<n>`) and an override of `Fallout4.esm` `LegendaryItemQuest` whose `LegendaryModRules`
//! gains a row per mod. The rules are a non-const quest property: a save started before the conversion keeps its old array.

use std::collections::BTreeMap;
use std::path::Path;

use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::FormKey;
use conv_rules_starfield::catalogs::CatalogSource;
use conv_rules_starfield::legendary::{append_rules, Rule, LEGENDARY_QUEST};

use crate::phase::{PhaseCtx, PhaseError};
use crate::target_write::{add_placed_raw_records_native, encode_form_key_for_handle, ExistingAuthoringRecordPlacement, PlacedRawRecord};

const FLST_PREFIX: &str = "B21_SF_LegendaryKeywords_";

/// The rules as output keys: (mod, allowed keywords), mods or keyword sets that did not convert left out.
pub(super) fn resolve(src: &dyn CatalogSource, rules: &[Rule]) -> Vec<(String, Vec<String>)> {
    rules
        .iter()
        .filter_map(|r| {
            let keywords: Vec<String> = r.keywords.iter().filter_map(|k| src.key(*k)).collect();
            Some((src.key(r.omod)?, keywords)).filter(|(_, k)| !k.is_empty())
        })
        .collect()
}

fn zstring(text: &str) -> Vec<u8> {
    let mut out = text.as_bytes().to_vec();
    out.push(0);
    out
}

/// Writes the FLSTs and the quest override; returns (lists, rules). Nothing when the run has no
/// `Fallout4.esm` to read the quest from.
pub(super) fn write(ctx: &mut PhaseCtx<'_>, rules: &[(String, Vec<String>)]) -> Result<(usize, usize), PhaseError> {
    let internal = |e: String| PhaseError::Internal(format!("legendary rules: {e}"));
    let Some(master) = ctx.target_data_dir.map(|d| d.join("Fallout4.esm")).filter(|p| source_vfs::is_file(&p)) else { return Ok((0, 0)) };
    if rules.is_empty() {
        return Ok((0, 0));
    }
    let fo4 = conv_core::plugin::Plugin::open(Path::new(&master)).map_err(|e| internal(e.to_string()))?;
    let quest = fo4
        .form_ids(b"QUST")
        .iter()
        .filter_map(|raw| fo4.read(*raw))
        .find(|r| r.first(b"EDID").is_some_and(|e| e.split(|b| *b == 0).next() == Some(LEGENDARY_QUEST.as_bytes())))
        .ok_or_else(|| internal("Fallout4.esm has no LegendaryItemQuest".into()))?;

    let interner = &ctx.run.interner;
    let handle = ctx.run.target_handle_id;
    let key_of = |text: &str| -> Option<FormKey> {
        let (plugin, local) = text.rsplit_once('|')?;
        Some(FormKey { plugin: interner.get(plugin)?, local: u32::from_str_radix(local, 16).ok()? })
    };
    let raw_of = |key: FormKey| encode_form_key_for_handle(handle, key, interner).map_err(|e| internal(e.to_string()));

    let mut lists: BTreeMap<Vec<String>, u32> = BTreeMap::new();
    let mut records = Vec::new();
    let state = ctx.run.mapper_state.as_mut().ok_or_else(|| internal("mapper_state not initialized".into()))?;
    let mut mapper = FormKeyMapper::from_state(state, interner);
    let identities = crate::fixups::SourceIdentities::new(&mut mapper);
    for (_, keywords) in rules {
        if lists.contains_key(keywords) {
            continue;
        }
        let identity = keywords.iter().map(|k| key_of(k).map_or_else(|| k.clone(), |k| identities.of(k))).collect::<Vec<_>>().join(",");
        let key = crate::fixups::allocate_keyed(&mut mapper, "FLST.sf_legendary", identity).map_err(|e| internal(e.to_string()))?;
        let raw = raw_of(key)?;
        let mut subrecords = vec![("EDID".to_string(), zstring(&format!("{FLST_PREFIX}{}", lists.len())))];
        for k in keywords.iter().filter_map(|k| key_of(k)) {
            subrecords.push(("LNAM".to_string(), raw_of(k)?.to_le_bytes().to_vec()));
        }
        records.push(PlacedRawRecord { signature: "FLST".into(), form_id: raw, subrecords, placement: ExistingAuthoringRecordPlacement::TopLevel });
        lists.insert(keywords.clone(), raw);
    }
    let mut rows = Vec::new();
    for (omod, keywords) in rules {
        let Some(omod) = key_of(omod) else { continue };
        rows.push((raw_of(omod)?, lists[keywords]));
    }
    let vmad = quest.first(b"VMAD").and_then(|v| append_rules(v, &rows)).ok_or_else(|| internal("LegendaryItemQuest VMAD has no LegendaryModRules".into()))?;
    let fallout4 = interner.get("Fallout4.esm").ok_or_else(|| internal("Fallout4.esm is not a master".into()))?;
    let subrecords = quest
        .subs
        .iter()
        .map(|s| (String::from_utf8_lossy(&s.sig).into_owned(), if s.sig == *b"VMAD" { vmad.clone() } else { s.data.clone() }))
        .collect();
    records.push(PlacedRawRecord {
        signature: "QUST".into(),
        form_id: raw_of(FormKey { plugin: fallout4, local: quest.form_id & 0xFF_FFFF })?,
        subrecords,
        placement: ExistingAuthoringRecordPlacement::TopLevel,
    });
    add_placed_raw_records_native(handle, records).map_err(|e| internal(e.to_string()))?;
    Ok((lists.len(), rows.len()))
}
