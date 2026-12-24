use std::collections::BTreeMap;
use std::path::Path;

use esp_authoring_core::plugin_runtime::{
    ParsedItem, ParsedRecord, ParsedSubrecord, insert_parsed_record_in_slot, plugin_handle_close_native, plugin_handle_load_no_py,
    plugin_handle_new_no_py, plugin_handle_store_ref,
};
use regen_taps::bridge::{self, OwnedRecord, StageOutput};
use regen_taps::diff::{DiffOptions, diff_views};
use regen_taps::read::TapFile;
use regen_taps::write::write_handle_snapshot;
use regen_taps::{TapConfig, TapHandles, Taps, When, read_manifest};

fn sub(sig: &str, data: Vec<u8>) -> ParsedSubrecord {
    ParsedSubrecord { signature: sig.into(), data: data.into(), semantic_type: None }
}

fn record(sig: &str, form_id: u32, subs: Vec<ParsedSubrecord>) -> ParsedRecord {
    ParsedRecord {
        signature: sig.into(),
        form_id,
        flags: 0,
        version_control: 7,
        form_version: Some(131),
        version2: Some(0),
        subrecords: subs,
        raw_payload: None,
        parse_error: None,
    }
}

/// Fallout4.esm master, two LVLI, one GLOB and one MISC with a 70 KB (XXXX) subrecord.
fn fixture_handle() -> u64 {
    let handle = plugin_handle_new_no_py("Fixture.esp", Some("fo4"));
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store.get_mut(&handle).unwrap();
    slot.parsed.header.masters = vec!["Fallout4.esm".into()];
    slot.parsed.header.master_sizes = vec![0];
    for (id, level) in [(0x0100_0801u32, 5u16), (0x0100_0802, 9)] {
        let mut lvlo = vec![0u8; 12];
        lvlo[..2].copy_from_slice(&level.to_le_bytes());
        lvlo[4..8].copy_from_slice(&0x0000_0F99u32.to_le_bytes());
        insert_parsed_record_in_slot(
            slot,
            record("LVLI", id, vec![sub("EDID", format!("List{id:X}\0").into_bytes()), sub("LVLO", lvlo)]),
        );
    }
    insert_parsed_record_in_slot(slot, record("GLOB", 0x0100_0803, vec![sub("EDID", b"G\0".to_vec()), sub("FLTV", 2.0f32.to_le_bytes().to_vec())]));
    insert_parsed_record_in_slot(slot, record("MISC", 0x0100_0804, vec![sub("EDID", b"Big\0".to_vec()), sub("DATA", vec![0xAB; 70_000])]));
    handle
}

fn set_glob(handle: u64, value: f32) {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store.get_mut(&handle).unwrap();
    for item in &mut slot.parsed.root_items {
        if let ParsedItem::Group(group) = item {
            for child in &mut group.children {
                if let ParsedItem::Record(r) = child
                    && r.form_id == 0x0100_0803
                {
                    r.subrecords[1] = sub("FLTV", value.to_le_bytes().to_vec());
                }
            }
        }
    }
    slot.invalidate_sections();
}

fn snapshot(handle: u64, dir: &Path) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let stats = write_handle_snapshot(handle, dir, None).unwrap();
    dir.join(stats.plugin_name)
}

#[test]
fn packed_placed_views_match_eager_bytes_in_nested_groups() {
    use esp_authoring_core::plugin_runtime::{PackedPlacedWindow, ParsedGroup, compress_subrecords_payload};
    use regen_taps::write::{encode_handle, encode_handle_indexed_view, encode_handle_record_ids_with_groups, encode_handle_sigs};
    let views = |handle| [
        encode_handle(handle).unwrap().1,
        encode_handle_sigs(handle, Some(&[*b"REFR"])).unwrap().1,
        encode_handle_record_ids_with_groups(handle, |id| id == 0x0100_0801).unwrap().1,
        encode_handle_indexed_view(handle, &["REFR"], &["VMAD"], &["NAME"]).unwrap().1,
        encode_handle_indexed_view(handle, &[], &["VMAD"], &[]).unwrap().1,
        encode_handle_indexed_view(handle, &[], &[], &["NAME", "VMAD"]).unwrap().1,
    ];
    let group = |kind, label, children| ParsedItem::Group(ParsedGroup {
        group_type: kind, label, children, tail: vec![7; 8].into(),
    });
    let handle = fixture_handle();
    let mut lazy = record("REFR", 0x0100_0802, vec![sub("VMAD", vec![8; 128])]);
    lazy.flags = regen_taps::write::COMPRESSED_FLAG;
    lazy.raw_payload = Some(compress_subrecords_payload(&lazy.subrecords).unwrap().into());
    lazy.subrecords.clear();
    let mut malformed = record("REFR", 0x0100_0803, vec![]);
    malformed.raw_payload = Some(vec![1, 2, 3].into());
    malformed.parse_error = Some("bad record".into());
    let rows = vec![
        record("REFR", 0x0100_0801, vec![sub("NAME", vec![3; 4]), sub("VMAD", vec![9; 70_000]), sub("NAME", vec![])]),
        record("ACHR", 0x0100_0801, vec![sub("NAME", vec![5; 4])]),
        lazy, malformed,
    ];
    let fill = |packed| {
        let mut store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get_mut(&handle).unwrap();
        let mut children: Vec<_> = rows.iter().cloned().map(|r| ParsedItem::Record(if packed {slot.pack_placed_record(r)} else {r})).collect();
        let ParsedItem::Record(first) = &children[0] else { unreachable!() };
        assert_eq!(slot.packed_placed_payload(first).is_some(), packed);
        // A direct edit can take precedence while the packed slab is still pinned.
        let ParsedItem::Record(second) = &mut children[1] else { unreachable!() };
        second.subrecords = vec![sub("NAME", vec![6; 4])];
        children.push(group(9, [0; 4], vec![]));
        slot.parsed.root_items = vec![group(0, *b"CELL", vec![group(6, [0; 4], vec![group(8, [0; 4], children)])])];
    };
    fill(false);
    let tmp = tempfile::tempdir().unwrap();
    for (sigs, counts) in [
        (None, BTreeMap::from([("ACHR".into(), 1), ("REFR".into(), 3)])),
        (Some(&[*b"REFR"][..]), BTreeMap::from([("REFR".into(), 3)])),
        (Some(&[][..]), BTreeMap::new()),
    ] {
        let stats = write_handle_snapshot(handle, tmp.path(), sigs).unwrap();
        let (name, bytes) = encode_handle_sigs(handle, sigs).unwrap();
        assert_eq!(stats.plugin_name, name);
        assert_eq!(stats.masters, ["Fallout4.esm"]);
        assert_eq!(stats.bytes, bytes.len() as u64);
        assert_eq!(stats.records, counts.values().sum::<u64>());
        assert_eq!(stats.sig_counts, counts);
        assert_eq!(std::fs::read(tmp.path().join(name)).unwrap(), bytes);
    }
    let expected = views(handle);
    let window = PackedPlacedWindow::open(handle).unwrap();
    fill(true);
    assert_eq!(views(handle), expected);
    drop(window);
    assert_eq!(views(handle), expected);
    assert!(plugin_handle_close_native(handle));
}

#[test]
fn tap_round_trips_through_esp_and_reads_back_raw() {
    let tmp = tempfile::tempdir().unwrap();
    let handle = fixture_handle();
    let first = snapshot(handle, &tmp.path().join("a"));

    let tap = TapFile::open(&first).unwrap();
    let view = tap.view().unwrap();
    assert_eq!(view.masters, vec!["Fallout4.esm".to_string()]);
    let sigs: Vec<String> = view.entries.iter().map(|e| String::from_utf8_lossy(&e.head.sig).into_owned()).collect();
    assert_eq!(sigs.len(), 4, "{sigs:?}");
    let misc = view.entries.iter().find(|e| &e.head.sig == b"MISC").unwrap();
    let subs = regen_taps::read::split_subrecords(&misc.payload.bytes().unwrap()).into_iter().map(|(s, d)| (s, d.len())).collect::<Vec<_>>();
    assert_eq!(subs, vec![(*b"EDID", 4), (*b"DATA", 70_000)]);
    assert_eq!(view.groups[misc.group as usize][0].label, *b"MISC");
    assert_eq!(view.form_key(0x0100_0804), "000804:Fixture.esp");
    assert_eq!(view.form_key(0x0000_0F99), "000F99:Fallout4.esm");

    // esp loads the tap; tapping the reloaded handle gives the same bytes (fixed point).
    let reloaded = plugin_handle_load_no_py(first.to_str().unwrap(), Some("fo4"), None, None, false).unwrap();
    let second = snapshot(reloaded, &tmp.path().join("b"));
    assert_eq!(std::fs::read(&first).unwrap(), std::fs::read(&second).unwrap());
    assert!(plugin_handle_close_native(reloaded));

    let report = diff_views(&view, &TapFile::open(&second).unwrap().view().unwrap(), &DiffOptions::default()).unwrap();
    assert!(report.is_clean(), "{}", report.render());
    assert!(plugin_handle_close_native(handle));
}

#[test]
fn diff_reports_changes_and_bridge_output_closes_them() {
    let tmp = tempfile::tempdir().unwrap();
    let handle = fixture_handle();
    let before = snapshot(handle, &tmp.path().join("before"));
    set_glob(handle, 3.0);
    let after = snapshot(handle, &tmp.path().join("after"));

    let before_tap = TapFile::open(&before).unwrap();
    let after_tap = TapFile::open(&after).unwrap();
    let after_view = after_tap.view().unwrap();
    let report = diff_views(&before_tap.view().unwrap(), &after_view, &DiffOptions::default()).unwrap();
    assert_eq!(report.per_sig["GLOB"].changed, 1, "{}", report.render());
    assert_eq!(report.diff_count(), 1);
    assert!(report.samples[0].detail.contains("FLTV"), "{}", report.samples[0].detail);

    // A "new implementation" that sets the GLOB and adds a record: closing the GLOB diff leaves one add.
    let mut applied = before_tap.view().unwrap();
    let mut glob = bridge::to_owned_record(applied.entries.iter().find(|e| &e.head.sig == b"GLOB").unwrap()).unwrap();
    glob.subrecords[1].1 = 3.0f32.to_le_bytes().to_vec();
    let added = OwnedRecord { form_id: 0x0100_0900, subrecords: vec![(*b"EDID", b"New\0".to_vec())], ..glob.clone() };
    bridge::apply(&mut applied, StageOutput { upserts: vec![glob, added], deletes: vec![] });
    let report = diff_views(&applied, &after_view, &DiffOptions::default()).unwrap();
    assert_eq!(report.diff_count(), 1, "{}", report.render());
    assert_eq!(report.per_sig["GLOB"].removed, 1);

    let mut deleted = before_tap.view().unwrap();
    bridge::apply(&mut deleted, StageOutput { upserts: vec![], deletes: vec![0x0100_0804] });
    let report = diff_views(&before_tap.view().unwrap(), &deleted, &DiffOptions::default()).unwrap();
    assert_eq!(report.per_sig["MISC"].removed, 1);
    assert!(plugin_handle_close_native(handle));
}

#[test]
fn boundaries_write_manifest_filter_sigs_and_alias_contiguous_stages() {
    let tmp = tempfile::tempdir().unwrap();
    let handle = fixture_handle();
    let mut config = TapConfig::new(tmp.path());
    config.stages = vec!["fixup:*".into()];
    config.sigs = Some(vec![*b"LVLI"]);
    let taps = Taps::new(config);
    let handles = TapHandles { target: handle, source: None, masters: &[], mod_path: None, source_game: "fo76", target_game: "fo4" };

    taps.boundary("phase:translate_v2", When::After, &handles, None);
    taps.boundary("fixup:a", When::Before, &handles, None);
    taps.boundary("fixup:a", When::After, &handles, None);
    taps.boundary("fixup:b", When::Before, &handles, Some("fixup:a"));
    taps.boundary("fixup:b", When::After, &handles, None);

    let rows = read_manifest(tmp.path()).unwrap();
    let names: Vec<(String, When)> = rows.iter().map(|r| (r.stage.clone(), r.when)).collect();
    assert_eq!(names.len(), 4, "phase stage filtered out: {names:?}");
    assert_eq!(rows[2].raw["same_as"], rows[1].raw["dir"], "b before aliases a after");
    assert!(rows[2].raw.get("file").is_none());
    let path = rows[2].plugin_path(tmp.path(), &rows).unwrap();
    let tap = TapFile::open(&path).unwrap();
    let view = tap.view().unwrap();
    assert!(view.entries.iter().all(|e| &e.head.sig == b"LVLI"));
    assert_eq!(view.entries.len(), 2);
    assert_eq!(rows[0].raw["sigs"]["LVLI"], 2);
    assert!(plugin_handle_close_native(handle));
}
