//! London adds its random encounters and trading post caravans to Fallout 4's Story Manager nodes, whose overrides the
//! decouple drops. Each node's London quests move to a node of London's own below the same event. That node asks for what
//! every branch above the vanilla one asked for in London's version, so Fallout 4's tree stays as it is.
//! The companion mod starts these quests only while the player is in London.

use std::collections::{BTreeMap, HashSet};

use conv_core::converter_ids::{ConverterIds, ConverterKey, form};
use esp_authoring_core::plugin_api::{NewRecord, Plugin};
use esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_native;

use crate::decouple::{MASTER, clone_editor_id};
use crate::window_ids::WindowIds;

type Subrecords = Vec<(String, Vec<u8>, Option<String>)>;
const CONDITION_OR: u8 = 0x01;
/// The Story Manager's root, which only the engine has: every event node names it as its parent.
const ROOT: u32 = 0x5B;

struct Node {
    raw: u32,
    event: u32,
    conditions: Subrecords,
    /// `DNAM`, `XNAM` and the like, before the quests.
    settings: Subrecords,
    /// London's quests, each `NNAM` with the fields that follow it.
    quests: Subrecords,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn field(subrecords: &Subrecords, signature: &str) -> Option<u32> {
    subrecords.iter().find(|(sig, ..)| sig == signature).and_then(|(_, data, _)| u32_at(data, 0)).filter(|raw| *raw != 0)
}

fn subrecords(plugin: &Plugin, raw: u32) -> Result<Option<Subrecords>, String> {
    plugin_handle_record_subrecords_native(plugin.handle(), raw).map_err(|e| e.to_string())
}

/// The record's conditions, closed so that the next record's join them with AND.
fn conditions(record: &Subrecords) -> Subrecords {
    let mut found: Subrecords = record.iter().filter(|(sig, ..)| matches!(sig.as_str(), "CTDA" | "CIS1" | "CIS2")).cloned().collect();
    if let Some((_, last, _)) = found.iter_mut().rev().find(|(sig, ..)| sig == "CTDA") {
        last[0] &= !CONDITION_OR;
    }
    found
}

/// The entries of `node` whose quest is London's own.
fn own_quests(node: &Subrecords) -> Subrecords {
    let mut own = false;
    node.iter()
        .skip_while(|(sig, ..)| sig != "NNAM")
        .filter(|(sig, data, _)| {
            if sig == "NNAM" {
                own = u32_at(data, 0).is_some_and(|raw| raw >> 24 != 0);
            }
            own
        })
        .cloned()
        .collect()
}

/// Adds the nodes to `plugin` (fully loaded, before the decouple drops the overrides). Returns each node's quest count by EditorID.
pub fn add_nodes(plugin: &Plugin, fallout4: &Plugin, own_name: &str, eid_prefix: &str, converter_ids: &mut ConverterIds) -> Result<BTreeMap<String, usize>, String> {
    let mut nodes = Vec::new();
    let (overrides, own): (Vec<_>, Vec<_>) = plugin.records().map_err(|e| e.to_string())?.into_iter().partition(|record| record.form_id >> 24 == 0);
    let own_eids: HashSet<String> = own.into_iter().filter_map(|record| Some(record.editor_id?.to_ascii_lowercase())).collect();
    // a lookup by the FormID of a branch London does not override can answer with London's own record of that object id
    let overridden: HashSet<u32> = overrides.iter().map(|record| record.form_id).collect();
    for record in overrides {
        if record.signature != "SMQN" {
            continue;
        }
        let node = subrecords(plugin, record.form_id)?.unwrap_or_default();
        let quests = own_quests(&node);
        if quests.is_empty() {
            continue;
        }
        let settings = node.iter().filter(|(sig, ..)| matches!(sig.as_str(), "DNAM" | "XNAM" | "MNAM" | "HNAM")).cloned().collect();
        let mut asked = Vec::new();
        let (mut event, mut above) = (record.form_id, Some(node));
        // an event node is the root: it names no parent
        while let Some(current) = above.take() {
            asked.push(conditions(&current));
            if let Some(parent) = field(&current, "PNAM").filter(|parent| *parent != ROOT) {
                event = parent;
                above = subrecords(if overridden.contains(&parent) { plugin } else { fallout4 }, parent)?;
                if above.is_none() || asked.len() > 64 {
                    return Err(format!("Story Manager node {:06X}: its branch does not reach an event", record.form_id));
                }
            }
        }
        let conditions = asked.into_iter().rev().flatten().collect();
        nodes.push((record.editor_id.unwrap_or_default(), Node { raw: record.form_id, event, conditions, settings, quests }));
    }
    // the night nodes ask for more than the day ones, and the first match wins
    nodes.sort_by_key(|(_, node)| (node.event, std::cmp::Reverse(node.conditions.len()), node.raw));

    let mut ids = WindowIds::after_run(plugin.handle(), converter_ids, own_name)?;
    let mut added = BTreeMap::new();
    let mut previous = (0, 0);
    for (eid, node) in nodes {
        let form_id = (1 << 24) | ids.take_keyed(converter_ids, &ConverterKey::new("SMQN.folon_node", form(MASTER, node.raw)))?;
        let name = clone_editor_id(eid_prefix, &eid, &own_eids);
        let count = |sig: &str, list: &Subrecords| list.iter().filter(|(found, ..)| found == sig).count() as u32;
        let raw = |sig: &str, value: u32| (sig.to_owned(), value.to_le_bytes().to_vec(), None);
        let sibling = if previous.0 == node.event { previous.1 } else { 0 };
        let mut record: Subrecords = vec![
            ("EDID".to_owned(), [name.as_bytes(), b"\0"].concat(), None),
            raw("PNAM", node.event),
            raw("SNAM", sibling),
            raw("CITC", count("CTDA", &node.conditions)),
        ];
        let quests = count("NNAM", &node.quests);
        record.extend(node.conditions);
        record.extend(node.settings);
        record.push(raw("QNAM", quests));
        record.extend(node.quests);
        plugin
            .add_record(NewRecord {
                signature: "SMQN".into(),
                form_id,
                flags: 0,
                version_control: 0,
                form_version: Some(131),
                version2: Some(0),
                subrecords: record,
            })
            .map_err(|e| e.to_string())?;
        previous = (node.event, form_id);
        added.insert(name, quests as usize);
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn condition(flags: u8, parameter: u8) -> Vec<u8> {
        let mut data = vec![0; 32];
        (data[0], data[12]) = (flags, parameter);
        data
    }

    fn add(plugin: &Plugin, signature: &str, form_id: u32, subrecords: &[(&str, Vec<u8>)]) {
        let subrecords = subrecords.iter().map(|(sig, data)| (sig.to_string(), data.clone(), None)).collect();
        plugin
            .add_record(NewRecord { signature: signature.into(), form_id, flags: 0, version_control: 0, form_version: Some(131), version2: Some(0), subrecords })
            .unwrap();
    }

    #[test]
    fn londons_quests_get_a_node_that_asks_for_all_its_branch_did() {
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let fallout4 = Plugin::new(MASTER, "fo4").unwrap();
        add(&fallout4, "SMEN", 0x0900, &[("PNAM", id(ROOT)), ("ENAM", b"SCPT".to_vec())]);
        add(&fallout4, "SMBN", 0x0901, &[("EDID", b"Branch\0".to_vec()), ("PNAM", id(0x0900)), ("CITC", id(1)), ("CTDA", condition(1, 7))]);
        let london = Plugin::new("LondonWorldSpace.esm", "fo4").unwrap();
        london.add_master(MASTER, 0).unwrap();
        add(&london, "KYWD", 0x0100_0901, &[("EDID", b"SameObjectId\0".to_vec())]);
        let node = [
            ("EDID", b"Camps\0".to_vec()), ("PNAM", id(0x0901)), ("SNAM", id(0)), ("CITC", id(1)), ("CTDA", condition(0, 9)),
            ("DNAM", id(0x0001_0001)), ("XNAM", id(0)), ("QNAM", id(2)),
            ("NNAM", id(0x0777)), ("RNAM", id(3)), ("NNAM", id(0x0100_0801)), ("RNAM", id(5)),
        ];
        add(&london, "SMQN", 0x0902, &node);
        let mut ids = ConverterIds::default();
        let added = add_nodes(&london, &fallout4, "LondonWorldSpace.esm", "FOLON_", &mut ids).unwrap();
        assert_eq!(added, BTreeMap::from([("FOLON_Camps".to_string(), 1)]));
        let made = subrecords(&london, 0x0100_0000 | ids.resolved()[0].object_id).unwrap().unwrap();
        let made: Vec<_> = made.into_iter().map(|(sig, data, _)| (sig, data)).collect();
        let expected = [
            ("EDID", b"FOLON_Camps\0".to_vec()), ("PNAM", id(0x0900)), ("SNAM", id(0)), ("CITC", id(2)), ("CTDA", condition(0, 7)), ("CTDA", condition(0, 9)),
            ("DNAM", id(0x0001_0001)), ("XNAM", id(0)), ("QNAM", id(1)), ("NNAM", id(0x0100_0801)), ("RNAM", id(5)),
        ];
        assert_eq!(made, expected.map(|(sig, data)| (sig.to_string(), data)));
    }
}
