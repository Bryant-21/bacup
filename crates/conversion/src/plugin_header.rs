//! TES4 plugin-header normalization for FO4 conversion targets (other targets are no-ops): stamps an author tag (`header.author`,
//! emitted as `CNAM`) and `INTV` = 1 so the output reads as a fresh mod. A plugin loaded from disk keeps its TES4 bytes in
//! `header.raw_subrecords`, emitted instead of the typed fields, so every header edit clears it. Seed-plugin CELL/LAND records
//! skip `encode_record_for_target`'s compression, so COMPRESSED is stamped across the target tree once at run creation.

use bytes::Bytes;
use esp_authoring_core::plugin_runtime::{
    COMPRESSED_RECORD_FLAG, ParsedItem, ParsedRecord, ParsedSubrecord, effective_subrecords_for_record,
    plugin_handle_store_ref,
};
use smol_str::SmolStr;

use crate::run::RunError;

pub const FO4_CONVERSION_AUTHOR: &str = "modkit-fo76-to-fo4";

/// INTV data for FO4 conversion output: a u32 LE with value 1.
pub const FO4_CONVERSION_INTV_BYTES: [u8; 4] = [0x01, 0x00, 0x00, 0x00];

/// Sets the author, upserts one `INTV`, clears `raw_subrecords` and stamps COMPRESSED (0x00040000) on every CELL and
/// LAND so `io::record_bytes_from_parsed` compresses them at emit. No-op for other targets.
pub fn normalize_target_plugin_header(
    target_handle_id: u64,
    target_game: &str,
) -> Result<(), RunError> {
    // A miscased target ("FO4", "Fallout4") would silently skip normalization, so fail in debug builds.
    debug_assert!(
        target_game == target_game.to_ascii_lowercase().trim(),
        "target_game must be canonical-lowercase (got {target_game:?}); upstream caller bug"
    );
    if target_game != "fo4" {
        return Ok(());
    }
    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|_| RunError::LockPoisoned)?;
    // Registry-only unit tests use sentinel handle ids that were never loaded into the store.
    let Some(slot) = store.get_mut(&target_handle_id) else {
        return Ok(());
    };
    let header = &mut slot.parsed.header;
    header.author = FO4_CONVERSION_AUTHOR.to_string();

    let intv_data = Bytes::from_static(&FO4_CONVERSION_INTV_BYTES);
    if let Some(existing) = header
        .extra_subrecords
        .iter_mut()
        .find(|sr| sr.signature.as_str() == "INTV")
    {
        existing.data = intv_data;
    } else {
        header.extra_subrecords.push(ParsedSubrecord {
            signature: SmolStr::new("INTV"),
            data: intv_data,
            semantic_type: None,
        });
    }
    // Non-empty raw_subrecords are emitted instead of the author and INTV edits above.
    header.raw_subrecords.clear();

    stamp_compressed_on_cell_and_land(&mut slot.parsed.root_items);

    slot.invalidate_sections();
    Ok(())
}

fn stamp_compressed_on_cell_and_land(items: &mut [ParsedItem]) {
    for item in items {
        match item {
            ParsedItem::Record(record) => stamp_compressed_if_cell_or_land(record),
            ParsedItem::Group(group) => stamp_compressed_on_cell_and_land(&mut group.children),
        }
    }
}

fn stamp_compressed_if_cell_or_land(record: &mut ParsedRecord) {
    let sig = record.signature.as_str();
    if sig == "CELL" || sig == "LAND" {
        record.flags |= COMPRESSED_RECORD_FLAG;
    }
}

/// Stamps a TES4 `SNAM` (plugin description) with the Appalachia upgrade version string, so a later run can read the installed
/// version back from the deployed ESM. FO4 only. Clears `raw_subrecords` so the typed `header.description` is emitted.
pub fn set_tes4_snam(target_handle_id: u64, target_game: &str, text: &str) -> Result<(), RunError> {
    if target_game != "fo4" {
        return Ok(());
    }
    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|_| RunError::LockPoisoned)?;
    let Some(slot) = store.get_mut(&target_handle_id) else {
        return Ok(());
    };
    let header = &mut slot.parsed.header;
    header.description = text.to_string();
    header.raw_subrecords.clear();
    slot.invalidate_sections();
    Ok(())
}

/// Rebuilds the TES4 `TNAM` lists (form type, then FormIDs) of the plugin's scenes and named topics. The game creates
/// quest children only when their quest starts, but binds script properties before that and takes the type of a missing
/// form from these lists: an unlisted scene or topic leaves the property None for good. FO4 only; run it on the final records.
pub fn list_quest_children_for_scripts(target_handle_id: u64, target_game: &str) -> Result<(), RunError> {
    if target_game != "fo4" {
        return Ok(());
    }
    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|_| RunError::LockPoisoned)?;
    let Some(slot) = store.get_mut(&target_handle_id) else {
        return Ok(());
    };
    let mut lists = [(FORM_TYPE_DIAL, Vec::new()), (FORM_TYPE_SCEN, Vec::new())];
    for item in &slot.parsed.root_items {
        if let ParsedItem::Group(group) = item
            && group.label == *b"QUST"
        {
            collect_script_quest_children(&group.children, &mut lists);
        }
    }
    let header = &mut slot.parsed.header;
    header.extra_subrecords.retain(|sr| sr.signature != "TNAM");
    // The game reads any number of lists per type, so none needs to outgrow a 16-bit subrecord size.
    let lists = lists.iter().flat_map(|(form_type, form_ids)| {
        form_ids.chunks(16_000).map(move |chunk| ParsedSubrecord {
            signature: SmolStr::new("TNAM"),
            data: std::iter::once(form_type).chain(chunk).flat_map(|id| id.to_le_bytes()).collect::<Vec<u8>>().into(),
            semantic_type: None,
        })
    });
    header.extra_subrecords.splice(0..0, lists);
    header.raw_subrecords.clear();
    slot.invalidate_sections();
    Ok(())
}

const FORM_TYPE_DIAL: u32 = 78;
const FORM_TYPE_SCEN: u32 = 126;

fn collect_script_quest_children(items: &[ParsedItem], lists: &mut [(u32, Vec<u32>); 2]) {
    for item in items {
        match item {
            ParsedItem::Group(group) => collect_script_quest_children(&group.children, lists),
            ParsedItem::Record(record) if record.signature == "SCEN" => lists[1].1.push(record.form_id),
            // Fallout4.esm lists exactly the topics that have an editor id.
            ParsedItem::Record(record)
                if record.signature == "DIAL"
                    && effective_subrecords_for_record(record).iter().any(|sr| sr.signature == "EDID") =>
            {
                lists[0].1.push(record.form_id);
            }
            ParsedItem::Record(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use esp_authoring_core::plugin_runtime::{ParsedGroup, plugin_handle_new_native};

    #[test]
    fn non_fo4_target_plugin_header_is_left_untouched() {
        let target = match plugin_handle_new_native("Phase8Hdr.esp", Some("skyrimse")) {
            Ok(id) => id,
            Err(_) => return,
        };

        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&target).unwrap();
            slot.parsed.header.author = "preexisting".to_string();
        }

        normalize_target_plugin_header(target, "skyrimse").expect("noop");

        let store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get(&target).unwrap();
        assert_eq!(slot.parsed.header.author, "preexisting");
        assert!(
            !slot
                .parsed
                .header
                .extra_subrecords
                .iter()
                .any(|sr| sr.signature.as_str() == "INTV"),
            "non-FO4 targets must not gain an INTV subrecord"
        );
    }

    #[test]
    fn normalize_is_idempotent_on_intv() {
        let target = match plugin_handle_new_native("Phase8Hdr.esp", Some("fo4")) {
            Ok(id) => id,
            Err(_) => return,
        };

        normalize_target_plugin_header(target, "fo4").unwrap();
        normalize_target_plugin_header(target, "fo4").unwrap();

        let store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get(&target).unwrap();
        let intv_count = slot
            .parsed
            .header
            .extra_subrecords
            .iter()
            .filter(|sr| sr.signature.as_str() == "INTV")
            .count();
        assert_eq!(intv_count, 1, "INTV should appear exactly once");
    }

    #[test]
    fn normalize_clears_header_raw_subrecords_so_typed_fields_take_effect() {
        let target = match plugin_handle_new_native("Phase8Hdr.esp", Some("fo4")) {
            Ok(id) => id,
            Err(_) => return,
        };

        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&target).unwrap();
            slot.parsed.header.raw_subrecords.push(ParsedSubrecord {
                signature: SmolStr::new("CNAM"),
                data: Bytes::from_static(b"stale-author"),
                semantic_type: None,
            });
        }

        normalize_target_plugin_header(target, "fo4").unwrap();

        let store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get(&target).unwrap();
        assert!(
            slot.parsed.header.raw_subrecords.is_empty(),
            "raw_subrecords must be cleared so author/INTV typed fields are emitted"
        );
    }

    #[test]
    fn normalize_stamps_compressed_on_cell_and_land_records() {
        // Terrain CELLs and LANDs come from the seed plugin and never go through encode_record_for_target.
        let target = match plugin_handle_new_native("Phase8Hdr.esp", Some("fo4")) {
            Ok(id) => id,
            Err(_) => return,
        };

        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&target).unwrap();
            let cell = ParsedRecord {
                signature: SmolStr::new("CELL"),
                form_id: 0x01_000001,
                flags: 0,
                version_control: 0,
                form_version: Some(131),
                version2: Some(0),
                subrecords: Vec::new(),
                raw_payload: None,
                parse_error: None,
            };
            let land = ParsedRecord {
                signature: SmolStr::new("LAND"),
                form_id: 0x01_000002,
                flags: 0,
                version_control: 0,
                form_version: Some(131),
                version2: Some(0),
                subrecords: Vec::new(),
                raw_payload: None,
                parse_error: None,
            };
            let stat = ParsedRecord {
                signature: SmolStr::new("STAT"),
                form_id: 0x01_000003,
                flags: 0,
                version_control: 0,
                form_version: Some(131),
                version2: Some(0),
                subrecords: Vec::new(),
                raw_payload: None,
                parse_error: None,
            };
            let nested_group = ParsedGroup {
                label: *b"WRLD",
                group_type: 0,
                tail: Bytes::new(),
                children: vec![ParsedItem::Record(cell), ParsedItem::Record(land)],
            };
            slot.parsed.root_items.push(ParsedItem::Group(nested_group));
            slot.parsed.root_items.push(ParsedItem::Record(stat));
        }

        normalize_target_plugin_header(target, "fo4").unwrap();

        let store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get(&target).unwrap();
        let mut found_cell = false;
        let mut found_land = false;
        let mut stat_flags = 0_u32;
        for item in &slot.parsed.root_items {
            match item {
                ParsedItem::Group(group) => {
                    for child in &group.children {
                        if let ParsedItem::Record(record) = child {
                            match record.signature.as_str() {
                                "CELL" => {
                                    found_cell = true;
                                    assert!(
                                        record.flags & COMPRESSED_RECORD_FLAG != 0,
                                        "nested CELL must be COMPRESSED-stamped"
                                    );
                                }
                                "LAND" => {
                                    found_land = true;
                                    assert!(
                                        record.flags & COMPRESSED_RECORD_FLAG != 0,
                                        "nested LAND must be COMPRESSED-stamped"
                                    );
                                }
                                _ => {}
                            }
                        }
                    }
                }
                ParsedItem::Record(record) if record.signature.as_str() == "STAT" => {
                    stat_flags = record.flags;
                }
                _ => {}
            }
        }
        assert!(found_cell, "test setup must include a CELL record");
        assert!(found_land, "test setup must include a LAND record");
        assert_eq!(
            stat_flags & COMPRESSED_RECORD_FLAG,
            0,
            "non-CELL/LAND records must not gain COMPRESSED"
        );
    }

    #[test]
    fn saved_header_lists_scenes_and_named_topics_once() {
        use esp_authoring_core::plugin_runtime::plugin_handle_save_no_py;

        let target = plugin_handle_new_native("Tnam.esm", Some("fo4")).unwrap();
        let record = |signature: &str, form_id: u32, editor_id: Option<&'static [u8]>| {
            ParsedItem::Record(ParsedRecord {
                signature: SmolStr::new(signature),
                form_id,
                flags: 0,
                version_control: 0,
                form_version: Some(131),
                version2: Some(0),
                subrecords: editor_id
                    .map(|id| ParsedSubrecord { signature: SmolStr::new("EDID"), data: Bytes::from_static(id), semantic_type: None })
                    .into_iter()
                    .collect(),
                raw_payload: None,
                parse_error: None,
            })
        };
        let group = |label: [u8; 4], group_type: i32, children: Vec<ParsedItem>| {
            ParsedItem::Group(ParsedGroup { label, group_type, tail: Bytes::from_static(&[0; 8]), children })
        };
        let children = vec![
            record("SCEN", 0x802, Some(b"Scene\0")),
            record("DIAL", 0x803, Some(b"Topic\0")),
            group(0x803u32.to_le_bytes(), 7, vec![record("INFO", 0x804, None)]),
            record("DIAL", 0x805, None),
        ];
        let quest = vec![record("QUST", 0x801, Some(b"Quest\0")), group(0x801u32.to_le_bytes(), 10, children)];
        plugin_handle_store_ref().lock().unwrap().get_mut(&target).unwrap().parsed.root_items = vec![group(*b"QUST", 0, quest)];

        normalize_target_plugin_header(target, "fo4").unwrap();
        list_quest_children_for_scripts(target, "fo4").unwrap();
        list_quest_children_for_scripts(target, "fo4").unwrap();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Tnam.esm");
        plugin_handle_save_no_py(target, path.to_str().unwrap()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let header = &bytes[24..24 + u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize];
        let list = |form_type: u32, form_id: u32| [&b"TNAM\x08\0"[..], &form_type.to_le_bytes(), &form_id.to_le_bytes()].concat();
        let expected = [list(78, 0x803), list(126, 0x802), b"INTV\x04\0\x01\0\0\0".to_vec()].concat();
        assert!(header.ends_with(&expected), "{header:02X?}");
        assert_eq!(header.windows(4).filter(|w| w == b"TNAM").count(), 2);
    }
}
