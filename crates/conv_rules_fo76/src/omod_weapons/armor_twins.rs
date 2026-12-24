//! Repoints NPC outfit entries at the playable twin of a `_NONPLAYABLE` armor. FO76 dresses NPCs in
//! `*_NONPLAYABLE` duplicates of ordinary armor. Those carry the `Non-Playable` header flag (`0x04`), which
//! FO4 honours by keeping the item out of the player inventory, so a converted raider never drops his jacket.
//! `LVLI` and `OTFT` entries are repointed at the standard twin (same EditorID minus the suffix), looked up
//! in the output first, then in the base-game masters. When no armor carries the stripped name, the twin is
//! the one playable armor that looks identical (some duplicates shadow an Atomic Shop piece under another
//! name).

use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;

use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use super::twins::{encoded, repoint};
use super::{Ctx, Tally, editor_id, records_of_sig};

/// EditorID suffixes FO76 uses for the NPC-only duplicate.
const NONPLAYABLE_SUFFIXES: [&str; 3] = ["_nonplayable", "_notplayable", "_nonplayalbe"];
const UNUSED_ARMOR_PREFIXES: [&str; 3] = ["zzz", "cut_", "debug"];
const NON_PLAYABLE_RECORD_FLAG: u32 = 0x0000_0004;

fn strip_nonplayable_suffix(editor_id_lower: &str) -> Option<&str> {
    NONPLAYABLE_SUFFIXES.iter().find_map(|suffix| editor_id_lower.strip_suffix(suffix))
}

struct ArmorEntry {
    form_key: FormKey,
    editor_id: String,
    playable: bool,
    look: ArmorLook,
}

#[derive(PartialEq)]
struct ArmorLook {
    addons: Vec<u32>,
    race: Option<u32>,
    object_templates: Vec<Sub>,
}

impl ArmorLook {
    fn of(record: &Rec) -> Self {
        let form_id = |data: &[u8]| data.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        ArmorLook {
            addons: record.subs.iter().filter(|s| s.sig == *b"MODL").filter_map(|s| form_id(&s.data)).collect(),
            race: record.first(b"RNAM").and_then(form_id),
            object_templates: record.subs.iter().skip_while(|s| s.sig != *b"OBTE").cloned().collect(),
        }
    }
}

fn build_same_look_twins(armors: &[ArmorEntry]) -> FxHashMap<FormKey, FormKey> {
    let mut twins = FxHashMap::default();
    for armor in armors {
        if armor.look.addons.is_empty() || strip_nonplayable_suffix(&armor.editor_id).is_none() {
            continue;
        }
        let mut candidates = armors.iter().filter(|candidate| {
            candidate.playable
                && candidate.form_key != armor.form_key
                && !UNUSED_ARMOR_PREFIXES.iter().any(|prefix| candidate.editor_id.starts_with(prefix))
                && candidate.look == armor.look
        });
        if let (Some(twin), None) = (candidates.next(), candidates.next()) {
            twins.insert(armor.form_key, twin.form_key);
        }
    }
    twins
}

pub fn run(world: &mut World<'_>, _ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    let mut armors = Vec::new();
    let armor_records = records_of_sig(world, b"ARMO");
    for record in &armor_records {
        let Some(editor_id) = editor_id(record) else { continue };
        armors.push(ArmorEntry {
            form_key: world.target_key(record.form_id),
            editor_id: editor_id.to_ascii_lowercase(),
            playable: record.flags & NON_PLAYABLE_RECORD_FLAG == 0,
            look: ArmorLook::of(record),
        });
    }
    if armors.is_empty() {
        if !armor_records.is_empty() {
            report.warnings.push("nonplayable_twin_no_editor_ids_for_target_handle".into());
        }
        return Ok(report);
    }
    let armor_by_editor_id: FxHashMap<String, FormKey> = armors.iter().map(|a| (a.editor_id.clone(), a.form_key)).collect();
    let same_look_twins = build_same_look_twins(&armors);
    let mut remap = FxHashMap::default();
    for (editor_id, form_key) in &armor_by_editor_id {
        let Some(stripped) = strip_nonplayable_suffix(editor_id) else { continue };
        let twin = armor_by_editor_id
            .get(stripped)
            .copied()
            .or_else(|| world.find_vanilla(stripped, *b"ARMO"))
            .or_else(|| same_look_twins.get(form_key).copied());
        if let Some(twin) = twin.filter(|t| t != form_key) {
            remap.insert(*form_key, twin);
        }
    }
    if remap.is_empty() {
        return Ok(report);
    }
    let encoded_remap = encoded(world, &remap);
    let mut changed = Vec::new();
    for sig in [*b"LVLI", *b"OTFT"] {
        for mut record in records_of_sig(world, &sig) {
            if repoint(world, &mut record, &remap, &encoded_remap) {
                changed.push(record);
            }
        }
    }
    report.changed = changed.len() as u32;
    report.message = Some(format!(
        "armor={} same_look={} remap={} encoded={} records_repointed={}",
        armor_by_editor_id.len(),
        same_look_twins.len(),
        remap.len(),
        encoded_remap.len(),
        changed.len()
    ));
    report.deletes = changed.iter().map(|r| r.form_id).collect();
    report.upserts = changed;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_same_look_twin_must_be_the_only_playable_match() {
        let look = || ArmorLook { addons: vec![0x0800_0001], race: None, object_templates: vec![] };
        let armor = |local, eid: &str, playable| ArmorEntry {
            form_key: FormKey { plugin: 0, local },
            editor_id: eid.into(),
            playable,
            look: look(),
        };
        let one = [armor(1, "x_outfit_nonplayable", false), armor(2, "atx_scrapper", true), armor(3, "zzz_cut", true)];
        assert_eq!(build_same_look_twins(&one).get(&FormKey { plugin: 0, local: 1 }), Some(&FormKey { plugin: 0, local: 2 }));
        let two = [armor(1, "x_outfit_nonplayable", false), armor(2, "atx_a", true), armor(3, "atx_b", true)];
        assert!(build_same_look_twins(&two).is_empty());
    }
}
