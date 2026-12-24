//! Winning source snapshot retaining the original FormKey namespaces.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use bytes::Bytes;
use esp_authoring_core::plugin_api::{LoadOptions, Plugin};
use esp_authoring_core::plugin_runtime::{
    LocalizedStringsState, ParsedItem, ParsedPlugin,
    compiled_schema_for_game_str, plugin_handle_close_native, plugin_handle_new_native,
    plugin_handle_save_no_py,
};
use serde::Serialize;

use super::{MergeError, count_records, install_output_state};
use super::repoint::rewrite_merge_formids_in_subrecords;

#[derive(Debug, Clone, Serialize)]
pub struct WinningOrigin {
    pub source_form_key: String,
    pub winning_plugin: String,
    pub source_path: PathBuf,
    pub original_raw_form_id: u32,
    pub deleted: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct WinningReport {
    pub source_plugins: Vec<PathBuf>,
    pub masters: Vec<String>,
    pub records: BTreeMap<u32, WinningOrigin>,
    pub localized_fields: usize,
    pub unlocalized_hidden_factions: BTreeMap<u32, String>,
}

/// The output file keeps the last source's name; its master slots name all earlier sources.
pub fn assemble(
    paths: &[PathBuf],
    output: &Path,
    localization: &HashMap<String, String>,
) -> Result<WinningReport, MergeError> {
    let mut plugins = Vec::new();
    for path in paths {
        let source = Plugin::load(path, &LoadOptions { game: Some("oblivion".into()), ..Default::default() })
            .map_err(|error| MergeError::Load(format!("{}: {error}", path.display())))?;
        let (parsed, _) = super::take_handle_state(source.handle())?;
        plugins.push(parsed);
    }
    let (plugin, report) = assemble_parsed(plugins, paths, localization)?;
    if output.file_name().and_then(|name| name.to_str()) != Some(plugin.plugin_name.as_str()) {
        return Err(MergeError::Load(format!("winning snapshot must retain source name {}", plugin.plugin_name)));
    }
    let handle = plugin_handle_new_native(&plugin.plugin_name, Some("oblivion"))
        .map_err(|error| MergeError::Load(error.to_string()))?;
    let result = (|| {
        install_output_state(handle, plugin, LocalizedStringsState::default())?;
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent).map_err(|error| MergeError::Io(error.to_string()))?;
        }
        plugin_handle_save_no_py(handle, &output.to_string_lossy()).map_err(MergeError::Io)
    })();
    plugin_handle_close_native(handle);
    result?;
    Ok(report)
}

fn assemble_parsed(
    mut plugins: Vec<ParsedPlugin>,
    paths: &[PathBuf],
    localization: &HashMap<String, String>,
) -> Result<(ParsedPlugin, WinningReport), MergeError> {
    let mut output = plugins.last().map(super::header_only).ok_or_else(|| MergeError::Load("source lineage is empty".into()))?;
    let mut indices = HashMap::new();
    for (index, plugin) in plugins.iter().enumerate() {
        if index >= 255 || indices.insert(plugin.plugin_name.to_lowercase(), index as u32).is_some() {
            return Err(MergeError::Load(format!("duplicate source or too many plugins: {}", plugin.plugin_name)));
        }
        for master in &plugin.header.masters {
            if !indices.get(&master.to_lowercase()).is_some_and(|master_index| *master_index < index as u32) {
                return Err(MergeError::UnknownMaster(format!("{} requires earlier selected master {master}", plugin.plugin_name)));
            }
        }
        if plugin.header.flags & 0x80 != 0 {
            return Err(MergeError::Load(format!("{} uses Bethesda localized tables; an inline source snapshot is required", plugin.plugin_name)));
        }
    }
    let masters = plugins[..plugins.len() - 1].iter().map(|p| p.plugin_name.clone()).collect::<Vec<_>>();
    let mut report = WinningReport { source_plugins: paths.to_vec(), masters: masters.clone(), ..Default::default() };
    let schema = compiled_schema_for_game_str("oblivion").map_err(MergeError::Load)?;
    let mut owner_maps = Vec::new();
    for (index, plugin) in plugins.iter_mut().enumerate() {
        let owner_indices = plugin.header.masters.iter().chain(std::iter::once(&plugin.plugin_name))
            .map(|name| indices[&name.to_lowercase()]).collect::<Vec<_>>();
        collect_origins(&plugin.root_items, index, &plugins_names(&masters, &output.plugin_name), paths, &owner_indices, &mut report.records)?;
        rebase_identity(&mut plugin.root_items, &owner_indices)
            .map_err(|error| MergeError::Load(format!("{}: {error}", plugin.plugin_name)))?;
        owner_maps.push(owner_indices);
    }
    let mut tree = Vec::new();
    for (index, plugin) in plugins.into_iter().enumerate() {
        let mut winners = prune(plugin.root_items, index, paths, &report.records);
        rebase_references(&mut winners, &owner_maps[index], schema.as_ref())
            .map_err(|error| MergeError::Load(format!("{}: {error}", plugin.plugin_name)))?;
        merge_groups(&mut tree, winners);
    }
    order_containers(&mut tree);
    let mut unresolved = Vec::new();
    report.localized_fields = localize(&mut tree, localization, &mut unresolved, &mut report.unlocalized_hidden_factions)?;
    if !unresolved.is_empty() {
        return Err(MergeError::Load(format!("{} unresolved source localization fields:\n{}", unresolved.len(), unresolved.join("\n"))));
    }
    output.root_items = tree;
    output.header.masters = masters;
    output.header.master_sizes = vec![0; output.header.masters.len()];
    output.header.overridden_forms.clear();
    output.header.num_records = count_records(&output.root_items) as u32;
    output.header.flags &= !0x80;
    output.header.raw_subrecords.clear();
    output.file_path.clear();
    Ok((output, report))
}

fn plugins_names(masters: &[String], own: &str) -> Vec<String> {
    masters.iter().cloned().chain(std::iter::once(own.to_owned())).collect()
}

fn mapped(raw: u32, owners: &[u32]) -> Result<u32, MergeError> {
    if raw == 0 || raw >= 0xFF00_0000 {
        return Ok(raw);
    }
    // Legacy slots beyond the master list resolve to self (xEdit FileFileIDtoLoadOrderFileID).
    owners.get((raw >> 24) as usize).or_else(|| owners.last())
        .map(|index| (index << 24) | (raw & 0xFFFFFF))
        .ok_or_else(|| MergeError::Load("source has no owner slots".into()))
}

fn rebase_identity(items: &mut [ParsedItem], owners: &[u32]) -> Result<(), MergeError> {
    for item in items {
        match item {
            ParsedItem::Group(group) => {
                if matches!(group.group_type, 1 | 6 | 7 | 8 | 9 | 10) {
                    group.label = mapped(u32::from_le_bytes(group.label), owners)?.to_le_bytes();
                }
                rebase_identity(&mut group.children, owners)?;
            }
            ParsedItem::Record(record) => {
                record.form_id = mapped(record.form_id, owners)
                    .map_err(|error| MergeError::Load(format!("{} {:08X}: {error}", record.signature, record.form_id)))?;
            }
        }
    }
    Ok(())
}

fn rebase_references(items: &mut [ParsedItem], owners: &[u32], schema: &esp_authoring_core::plugin_runtime::CompiledSchema) -> Result<(), MergeError> {
    for item in items {
        match item {
            ParsedItem::Group(group) => rebase_references(&mut group.children, owners, schema)?,
            ParsedItem::Record(record) => {
                if let Some(error) = &record.parse_error {
                    return Err(MergeError::Load(format!("{} {:08X}: {error}", record.signature, record.form_id)));
                }
                let mut error = None;
                if rewrite_merge_formids_in_subrecords(&record.signature, &mut record.subrecords, Some(schema), &mut |subrecord, raw| {
                    match mapped(raw, owners) {
                        Ok(value) => (value != raw).then_some(value),
                        Err(err) => { error = Some(MergeError::Load(format!("{} {:08X}.{subrecord}: {err}", record.signature, record.form_id))); None }
                    }
                }) { record.raw_payload = None; }
                if let Some(error) = error { return Err(error); }
            }
        }
    }
    Ok(())
}

fn collect_origins(items: &[ParsedItem], source_index: usize, names: &[String], paths: &[PathBuf], owners: &[u32], records: &mut BTreeMap<u32, WinningOrigin>) -> Result<(), MergeError> {
    for item in items {
        match item {
            ParsedItem::Group(group) => collect_origins(&group.children, source_index, names, paths, owners, records)?,
            ParsedItem::Record(record) => {
                let canonical = mapped(record.form_id, owners)?;
                let owner = names.get((canonical >> 24) as usize)
                    .ok_or_else(|| MergeError::Load(format!("record has no file owner: {:08X}", record.form_id)))?;
                if records.get(&canonical).is_some_and(|origin| origin.source_path == paths[source_index]) {
                    return Err(MergeError::Load(format!("duplicate source identity {canonical:08X} in {}", paths[source_index].display())));
                }
                records.insert(canonical, WinningOrigin {
                    source_form_key: format!("{:06X}:{owner}", record.form_id & 0xFFFFFF),
                    winning_plugin: names[source_index].clone(),
                    source_path: paths[source_index].clone(),
                    original_raw_form_id: record.form_id,
                    deleted: record.flags & 0x20 != 0,
                });
            }
        }
    }
    Ok(())
}

fn prune(items: Vec<ParsedItem>, source_index: usize, paths: &[PathBuf], records: &BTreeMap<u32, WinningOrigin>) -> Vec<ParsedItem> {
    items.into_iter().filter_map(|item| match item {
        ParsedItem::Record(record) => (records[&record.form_id].source_path == paths[source_index]).then_some(ParsedItem::Record(record)),
        ParsedItem::Group(mut group) => {
            group.children = prune(group.children, source_index, paths, records);
            (!group.children.is_empty()).then_some(ParsedItem::Group(group))
        }
    }).collect()
}

fn merge_groups(output: &mut Vec<ParsedItem>, incoming: Vec<ParsedItem>) {
    for item in incoming {
        match item {
            ParsedItem::Group(group) => {
                if let Some(ParsedItem::Group(existing)) = output.iter_mut().find(|item| matches!(item, ParsedItem::Group(existing) if existing.group_type == group.group_type && existing.label == group.label)) {
                    merge_groups(&mut existing.children, group.children);
                } else { output.push(ParsedItem::Group(group)); }
            }
            record => output.push(record),
        }
    }
}

fn order_containers(items: &mut Vec<ParsedItem>) {
    let mut index = 0;
    while index < items.len() {
        if let ParsedItem::Group(group) = &items[index] {
            if matches!(group.group_type, 1 | 6 | 7 | 10) {
                let id = u32::from_le_bytes(group.label);
                if let Some(record_index) = items.iter().position(|item| matches!(item, ParsedItem::Record(record) if record.form_id == id)) {
                    if record_index + 1 != index {
                        let record = items.remove(record_index);
                        if record_index < index { index -= 1; }
                        items.insert(index, record);
                        index += 1;
                    }
                }
            }
        }
        if let ParsedItem::Group(group) = &mut items[index] { order_containers(&mut group.children); }
        index += 1;
    }
}

/// A script source with the `LOC_` tokens inside its string literals replaced by their text, and how many were; None when
/// there are none. A token the localization lacks stays: only the remaster's own debug scripts name one.
fn localize_script(script: &[u8], text: &HashMap<String, String>) -> Option<(Vec<u8>, usize)> {
    let mut out = Vec::with_capacity(script.len());
    let mut count = 0;
    let mut at = 0;
    while at < script.len() {
        if script[at..].starts_with(b"\"LOC_") {
            let end = script[at + 1..].iter().position(|c| !c.is_ascii_alphanumeric() && *c != b'_').map_or(script.len(), |len| at + 1 + len);
            if let Some(value) = std::str::from_utf8(&script[at + 1..end]).ok().and_then(|token| text.get(token)) {
                out.push(b'"');
                out.extend_from_slice(script_text(value).as_bytes());
                count += 1;
                at = end;
                continue;
            }
        }
        out.push(script[at]);
        at += 1;
    }
    (count > 0).then_some((out, count))
}

/// Localized text as a TES4 string literal, which holds no quote or line break: the remaster's `{Arg01}|obvArgDecimals(2)`
/// value slots are the script's `%.0f` again.
fn script_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("{Arg") {
        let Some(end) = rest[start..].find('}').map(|len| start + len + 1) else { break };
        out.push_str(&rest[..start]);
        out.push_str("%.0f");
        rest = &rest[end..];
        if rest.starts_with("|obvArgDecimals(") && let Some(end) = rest.find(')') { rest = &rest[end + 1..]; }
    }
    out.push_str(rest);
    out.replace('"', "'").replace("\r\n", " ").replace(['\r', '\n'], " ")
}

fn localize(items: &mut [ParsedItem], text: &HashMap<String, String>, unresolved: &mut Vec<String>, hidden_factions: &mut BTreeMap<u32, String>) -> Result<usize, MergeError> {
    let mut resolved = 0;
    for item in items {
        match item {
            ParsedItem::Group(group) => resolved += localize(&mut group.children, text, unresolved, hidden_factions)?,
            ParsedItem::Record(record) => {
                let hidden_faction = record.signature == "FACT" && record.subrecords.iter()
                    .any(|sub| sub.signature == "DATA" && sub.data.len() == 1 && sub.data[0] & 1 != 0);
                for sub in &mut record.subrecords {
                    if sub.signature == "SCTX" {
                        if let Some((script, count)) = localize_script(&sub.data, text) {
                            sub.data = Bytes::from(script);
                            record.raw_payload = None;
                            resolved += count;
                        }
                        continue;
                    }
                    if !sub.data.starts_with(b"LOC_") { continue; }
                    let token = std::str::from_utf8(sub.data.strip_suffix(&[0]).unwrap_or(&sub.data))
                        .map_err(|error| MergeError::Load(error.to_string()))?;
                    let Some(value) = text.get(token).filter(|value| !value.is_empty() && !value.starts_with("LOC_") && !value.contains('\0')) else {
                        // Hidden faction labels are not displayed; retain the source token and report it.
                        if hidden_faction && sub.signature == "FULL" && !text.contains_key(token) {
                            hidden_factions.insert(record.form_id, token.to_owned());
                            continue;
                        }
                        unresolved.push(format!("{} {:08X}.{}: {token}", record.signature, record.form_id, sub.signature));
                        continue;
                    };
                    sub.data = Bytes::from(format!("{value}\0"));
                    record.raw_payload = None;
                    resolved += 1;
                }
            }
        }
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::test_util::{formid_sub, rec, write_test_plugin_items, write_test_plugin_with_masters};
    use esp_authoring_core::plugin_runtime::{ParsedGroup, ParsedSubrecord};

    fn group(kind: i32, label: [u8; 4], children: Vec<ParsedItem>) -> ParsedItem {
        ParsedItem::Group(ParsedGroup { group_type: kind, label, tail: Bytes::from(vec![0; 4]), children })
    }

    #[test]
    fn script_literals_take_their_localized_text_and_value_slots() {
        let text = HashMap::from([
            ("LOC_SC_Gate_LINE17".to_string(), "This \"gate\" requires\na key.".to_string()),
            ("LOC_AD_Bounty".into(), "Current Bounty: {Arg01}|obvArgDecimals(2) gold".into()),
        ]);
        let script = b"MessageBox \"LOC_SC_Gate_LINE17\", \"LOC_Unknown\"\r\nMessage \"LOC_AD_Bounty\", Crime.PCBounty\r\nset LOC_AD_Bounty to 1";
        let (script, count) = localize_script(script, &text).unwrap();
        assert_eq!((String::from_utf8(script).unwrap().as_str(), count),
            ("MessageBox \"This 'gate' requires a key.\", \"LOC_Unknown\"\r\nMessage \"Current Bounty: %.0f gold\", Crime.PCBounty\r\nset LOC_AD_Bounty to 1", 2));
        assert!(localize_script(b"set x to 1", &text).is_none());
    }

    #[test]
    fn legacy_extra_slots_resolve_to_self_and_preserve_original_identity() {
        let dir = tempfile::tempdir().unwrap();
        let mut record = rec("CONT", 0x0100110B, "LegacySelf");
        record.subrecords.push(formid_sub("SCRI", 0x0100C079));
        let base = write_test_plugin_with_masters(dir.path(), "Oblivion.esm", "oblivion", vec![], vec![record]);
        let altar = write_test_plugin_with_masters(dir.path(), "AltarESPMain.esp", "oblivion", vec!["Oblivion.esm".into()], vec![rec("STAT", 0x0100110B, "AltarOwn")]);
        let output = dir.path().join("snapshot/AltarESPMain.esp");
        let report = assemble(&[base, altar], &output, &HashMap::new()).unwrap();
        let plugin = conv_core::plugin::Plugin::open(&output).unwrap();
        assert_eq!(plugin.read(0x110B).unwrap().first(b"SCRI"), Some(0xC079u32.to_le_bytes().as_slice()));
        assert!(plugin.read(0x0100110B).is_some());
        assert_eq!(report.records[&0x110B].original_raw_form_id, 0x0100110B);
        assert_eq!(report.records[&0x110B].source_form_key, "00110B:Oblivion.esm");
    }

    #[test]
    fn losing_reference_does_not_replace_corrected_winner() {
        let dir = tempfile::tempdir().unwrap();
        let mut broken = rec("CONT", 0x900, "CorrectedContainer");
        broken.subrecords.push(formid_sub("SCRI", 0x0100C079));
        let base = write_test_plugin_with_masters(dir.path(), "Oblivion.esm", "oblivion", vec![], vec![broken]);
        let mut fixed = rec("CONT", 0x900, "CorrectedContainer");
        fixed.subrecords.push(formid_sub("SCRI", 0));
        let altar = write_test_plugin_with_masters(dir.path(), "AltarESPMain.esp", "oblivion", vec!["Oblivion.esm".into()], vec![fixed]);
        let output = dir.path().join("snapshot/AltarESPMain.esp");
        assemble(&[base, altar], &output, &HashMap::new()).unwrap();
        let plugin = conv_core::plugin::Plugin::open(&output).unwrap();
        assert_eq!(plugin.read(0x900).unwrap().first(b"SCRI"), Some([0; 4].as_slice()));
    }

    #[test]
    fn winning_source_preserves_master_identity_deletions_and_nested_refs() {
        let dir = tempfile::tempdir().unwrap();
        let base = write_test_plugin_with_masters(dir.path(), "Oblivion.esm", "oblivion", vec![], vec![rec("STAT", 0x800, "Base"), rec("STAT", 0x801, "Deleted")]);
        let a = write_test_plugin_with_masters(dir.path(), "A.esp", "oblivion", vec!["Oblivion.esm".into()], vec![rec("STAT", 0x01000800, "A")]);
        // GetStageDone 01000800 20, and GetIsID 01000800 in the older row without the unused tail.
        let condition = |function: u32, parameter_2: u32| [0, 0, function, 0x01000800, parameter_2].map(u32::to_le_bytes).concat();
        let mut package = rec("PACK", 0x01000801, "Patrol");
        package.subrecords.push(ParsedSubrecord { signature: "CTDA".into(), data: [condition(59, 20), vec![0; 4]].concat().into(), semantic_type: None });
        package.subrecords.push(ParsedSubrecord { signature: "CTDT".into(), data: condition(72, 0).into(), semantic_type: None });
        let b = write_test_plugin_with_masters(dir.path(), "B.esp", "oblivion", vec!["Oblivion.esm".into()], vec![rec("STAT", 0x01000800, "B"), package]);
        let mut reference = rec("REFR", 0x03000900, "Placed");
        reference.subrecords.push(formid_sub("NAME", 0x01000800));
        let guid = [0x01000800u32, 0x02000800, 0x03000800, 0xAABBCCDD].into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>();
        let map = b"L_Tamriel\0\xCC\xCC".to_vec();
        reference.subrecords.push(ParsedSubrecord { signature:"XAAG".into(), data:guid.clone().into(), semantic_type:None });
        reference.subrecords.push(ParsedSubrecord { signature:"XACN".into(), data:map.clone().into(), semantic_type:None });
        let mut deleted = rec("STAT", 0x801, "Deleted");
        deleted.flags = 0x20;
        let mut container = rec("CONT", 0x03000901, "Container");
        container.subrecords.push(ParsedSubrecord { signature: "CNTO".into(), data: [0x01000800_u32.to_le_bytes(), 3_u32.to_le_bytes()].concat().into(), semantic_type: None });
        let altar = write_test_plugin_with_masters(dir.path(), "AltarESPMain.esp", "oblivion", vec!["Oblivion.esm".into(), "B.esp".into(), "A.esp".into()], vec![rec("STAT", 0x800, "Override"), deleted, reference, container]);
        let output = dir.path().join("snapshot/AltarESPMain.esp");
        let report = assemble(&[base, a, b, altar], &output, &HashMap::new()).unwrap();
        let plugin = conv_core::plugin::Plugin::open(&output).unwrap();
        assert_eq!(plugin.masters, ["Oblivion.esm", "A.esp", "B.esp"]);
        assert_eq!(plugin.read(0x800).unwrap().first(b"EDID"), Some(b"Override\0".as_slice()));
        assert_eq!(plugin.read(0x801).unwrap().flags & 0x20, 0x20);
        assert_eq!(plugin.read(0x03000900).unwrap().first(b"NAME"), Some(0x02000800_u32.to_le_bytes().as_slice()));
        assert_eq!(plugin.read(0x03000900).unwrap().first(b"XAAG"), Some(guid.as_slice()));
        assert_eq!(plugin.read(0x03000900).unwrap().first(b"XACN"), Some(map.as_slice()));
        assert_eq!(&plugin.read(0x03000901).unwrap().first(b"CNTO").unwrap()[..4], &0x02000800_u32.to_le_bytes());
        let package = plugin.read(0x02000801).unwrap();
        for (sig, parameter_2) in [(b"CTDA", 20u32), (b"CTDT", 0)] {
            assert_eq!(package.first(sig).unwrap()[12..20], [0x02000800, parameter_2].map(u32::to_le_bytes).concat(), "the package waits on its own plugin's record");
        }
        assert_eq!(report.records[&0x800].source_form_key, "000800:Oblivion.esm");
        assert_eq!(report.records[&0x800].winning_plugin, "AltarESPMain.esp");
        assert_eq!(report.records[&0x02000800].source_form_key, "000800:B.esp");
        assert_eq!(plugin.all_form_ids().count(), 7);
    }

    #[test]
    fn winning_source_moves_reference_to_winner_cell_and_merges_world_children() {
        let dir = tempfile::tempdir().unwrap();
        let reference = |id| { let mut r = rec("REFR", id, "Placed"); r.subrecords.push(formid_sub("NAME", 0x800)); ParsedItem::Record(r) };
        let cell = |id, refs| vec![ParsedItem::Record(rec("CELL", id, "Cell")), group(6, id.to_le_bytes(), vec![group(9, id.to_le_bytes(), refs)])];
        let mut base_children = cell(0x1000, vec![reference(0x900)]);
        base_children.extend(cell(0x1001, vec![reference(0x901)]));
        let base = write_test_plugin_items(dir.path(), "Oblivion.esm", "oblivion", vec![], vec![group(0, *b"WRLD", vec![ParsedItem::Record(rec("WRLD", 0x2000, "World")), group(1, 0x2000_u32.to_le_bytes(), base_children)])]);
        let altar = write_test_plugin_items(dir.path(), "AltarESPMain.esp", "oblivion", vec!["Oblivion.esm".into()], vec![group(0, *b"WRLD", vec![ParsedItem::Record(rec("WRLD", 0x2000, "WinningWorld")), group(1, 0x2000_u32.to_le_bytes(), cell(0x1001, vec![reference(0x900)]))])]);
        let output = dir.path().join("snapshot/AltarESPMain.esp");
        assemble(&[base, altar], &output, &HashMap::new()).unwrap();
        let plugin = conv_core::plugin::Plugin::open(&output).unwrap();
        assert_eq!(plugin.group_path(0x900).iter().filter(|g| g.kind == 6).map(|g| u32::from_le_bytes(g.label)).collect::<Vec<_>>(), [0x1001]);
        assert_eq!(plugin.group_path(0x901), plugin.group_path(0x900));
        assert_eq!(plugin.all_form_ids().count(), 5);
        let order = plugin.file_order().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(order[0], 0x2000);
        assert!(order.iter().position(|id| *id == 0x1001).unwrap() < order.iter().position(|id| *id == 0x900).unwrap());
    }

    #[test]
    fn winning_source_requires_localization_and_never_uses_losing_text() {
        let dir = tempfile::tempdir().unwrap();
        let book = |text: &str| { let mut r = rec("BOOK", 0x800, "Book"); r.subrecords.push(ParsedSubrecord { signature: "FULL".into(), data: Bytes::from(format!("{text}\0")), semantic_type: None }); r };
        let base = write_test_plugin_with_masters(dir.path(), "Oblivion.esm", "oblivion", vec![], vec![book("Original title")]);
        let altar = write_test_plugin_with_masters(dir.path(), "AltarESPMain.esp", "oblivion", vec!["Oblivion.esm".into()], vec![book("LOC_BOOK_TITLE")]);
        let output = dir.path().join("snapshot/AltarESPMain.esp");
        let paths = [base, altar];
        assert!(assemble(&paths, &output, &HashMap::new()).unwrap_err().to_string().contains("LOC_BOOK_TITLE"));
        assert!(!output.exists());
        let mut text = HashMap::from([("LOC_BOOK_TITLE".into(), "LOC_OTHER".into())]);
        assert!(assemble(&paths, &output, &text).is_err());
        text.insert("LOC_BOOK_TITLE".into(), "Remastered title".into());
        let report = assemble(&paths, &output, &text).unwrap();
        assert_eq!(report.localized_fields, 1);
        let plugin = conv_core::plugin::Plugin::open(&output).unwrap();
        assert_eq!(plugin.read(0x800).unwrap().first(b"FULL"), Some(b"Remastered title\0".as_slice()));
    }

    #[test]
    fn unresolved_hidden_faction_label_is_preserved_but_visible_text_is_required() {
        let mut faction = rec("FACT", 0x800, "Hidden");
        faction.subrecords.push(ParsedSubrecord { signature:"DATA".into(), data:Bytes::from_static(&[1]), semantic_type:None });
        faction.subrecords.push(ParsedSubrecord { signature:"FULL".into(), data:Bytes::from_static(b"LOC_HIDDEN\0"), semantic_type:None });
        let mut items = vec![ParsedItem::Record(faction)];
        let mut unresolved = Vec::new();
        let mut hidden = BTreeMap::new();
        assert_eq!(localize(&mut items, &HashMap::new(), &mut unresolved, &mut hidden).unwrap(), 0);
        assert!(unresolved.is_empty());
        assert_eq!(hidden[&0x800], "LOC_HIDDEN");
        if let ParsedItem::Record(record) = &mut items[0] {
            assert_eq!(record.subrecords.last().unwrap().data.as_ref(), b"LOC_HIDDEN\0");
            record.subrecords.iter_mut().find(|sub| sub.signature == "DATA").unwrap().data = Bytes::from_static(&[0]);
        }
        localize(&mut items, &HashMap::new(), &mut unresolved, &mut hidden).unwrap();
        assert_eq!(unresolved, ["FACT 00000800.FULL: LOC_HIDDEN"]);
    }

    #[test]
    fn winning_source_rejects_missing_masters() {
        let dir = tempfile::tempdir().unwrap();
        let source = write_test_plugin_with_masters(dir.path(), "AltarESPMain.esp", "oblivion", vec!["Missing.esm".into()], vec![rec("STAT", 0x01000800, "Model")]);
        let output = dir.path().join("snapshot/AltarESPMain.esp");
        assert!(matches!(assemble(&[source], &output, &HashMap::new()), Err(MergeError::UnknownMaster(_))));
    }
}
