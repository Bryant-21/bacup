use std::io::Write;

use conversion_native::run::{RunConfig, RunParams, create_run};
use conversion_native::game::Game;
use esp_authoring_core::nvnm::synthetic::{
    SyntheticMeshSpec, synthetic_fo4_payload, synthetic_skyrim_v12_bytes,
};
use esp_authoring_core::nvnm::{NvnmParent, parse_nvnm};
use esp_authoring_core::plugin_runtime::{
    ParsedItem, ParsedRecord, plugin_handle_close_native, plugin_handle_load_no_py,
    plugin_handle_new_no_py, plugin_handle_replace_authoring_record_value, plugin_handle_store_ref,
};

const SKYRIM_CELL: u32 = 0x0001_3A7E;
const SKYRIM_NAVM: u32 = 0x000E_537D;

#[test]
fn skyrim_v2_tail_lowers_v12_navmesh_into_fo4_temporary_topology_and_fresh_navi() {
    let source_nvnm = synthetic_skyrim_v12_bytes(&synthetic_fo4_payload(&SyntheticMeshSpec {
        parent: NvnmParent::Interior { cell: SKYRIM_CELL },
        cols: 8,
        rows: 6,
        door_refs: 1,
        grid_divisor: 3,
        ..Default::default()
    }));
    let bytes = plugin(
        &[interior_cell_tree(
            SKYRIM_CELL,
            record(b"NAVM", SKYRIM_NAVM, &subrecord(b"NVNM", &source_nvnm)),
        )],
        // The merged source keeps one Creation's NAVI, which has no row for this navmesh.
        &[legacy_navi(SKYRIM_NAVM + 1, SKYRIM_CELL, 12)],
    );
    let fixture = write_plugin(&bytes);
    let target = run_v2(Game::SkyrimSe, fixture.path());

    let root = target_root(&target);
    let navm = only_record(&root, "NAVM");
    let nvnm = nvnm(&navm);
    assert_eq!(nvnm.version, 15);
    assert_eq!(nvnm.parent, NvnmParent::Interior { cell: SKYRIM_CELL });
    assert_eq!(nvnm.vertices.len(), 63);
    assert_eq!(nvnm.triangles.len(), 96);
    assert!(record_is_inside_temporary_cell_group(
        &root,
        navm.form_id,
        SKYRIM_CELL
    ));

    let navi = only_record(&root, "NAVI");
    assert_eq!(nver(&navi), 15, "source NVER=12 must not survive into FO4");
    assert_eq!(
        navi.subrecords
            .iter()
            .filter(|sub| sub.signature.as_str() == "NVMI")
            .count(),
        1
    );
    assert_eq!(navi_nvmi_navmesh_ids(&navi), vec![navm.form_id]);
    assert_eq!(
        navi.subrecords
            .iter()
            .find(|sub| sub.signature.as_str() == "NVPP")
            .unwrap()
            .data
            .as_ref(),
        &[0; 8],
        "source NAVI pointers must not be copied into FO4"
    );

    close_run(target);
}

const FNV_CELL: u32 = 0x0000_0801;
const FNV_NAVM: u32 = 0x0000_0900;
const FNV_DELETED_NAVM: u32 = 0x0000_0901;

/// A Gamebryo NVER=11 NAVM (split DATA/NVVX/NVTR rows): one triangle in `cell`.
fn fnv_legacy_navm(form_id: u32, cell: u32) -> Vec<u8> {
    let mut data = Vec::new();
    for value in [cell, 3, 1, 0, 0, 0] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    let mut vertices = Vec::new();
    for component in [0.0_f32, 0.0, 0.0, 128.0, 0.0, 0.0, 0.0, 128.0, 0.0] {
        vertices.extend_from_slice(&component.to_le_bytes());
    }
    let mut triangle = Vec::new();
    for value in [0_u16, 1, 2, 0xFFFF, 0xFFFF, 0xFFFF, 0, 0] {
        triangle.extend_from_slice(&value.to_le_bytes());
    }
    let mut payload = subrecord(b"NVER", &11u32.to_le_bytes());
    payload.extend_from_slice(&subrecord(b"DATA", &data));
    payload.extend_from_slice(&subrecord(b"NVVX", &vertices));
    payload.extend_from_slice(&subrecord(b"NVTR", &triangle));
    record(b"NAVM", form_id, &payload)
}

#[test]
fn fnv_tail_lowers_split_legacy_navmesh_into_fo4_nvnm_and_fresh_navi() {
    // A DLC deleting a base-game NAVM leaves a deleted, empty record in the merged source.
    let mut deleted = record(b"NAVM", FNV_DELETED_NAVM, &[]);
    deleted[8..12].copy_from_slice(&0x20u32.to_le_bytes());
    let mut temporary = fnv_legacy_navm(FNV_NAVM, FNV_CELL);
    temporary.extend_from_slice(&deleted);
    let cell_record = record(b"CELL", FNV_CELL, &subrecord(b"DATA", &[1]));
    let children = group(&FNV_CELL.to_le_bytes(), 6, &[group(&FNV_CELL.to_le_bytes(), 9, &[temporary])]);
    let bytes = plugin(&[group(b"CELL", 0, &[cell_record, children])], &[]);
    let fixture = write_plugin(&bytes);
    let source_handle = plugin_handle_load_no_py(&fixture.path().to_string_lossy(), Some("fnv"), None, None, false).unwrap();
    let target_handle = plugin_handle_new_no_py("NavmeshProduction.esp", Some("fo4"));
    let cell = serde_json::json!({
        "signature": "CELL",
        "form_id": format!("{FNV_CELL:06X}:NavmeshProduction.esp"),
        "subrecords": [{ "signature": "DATA", "data_hex": "0100" }]
    });
    plugin_handle_replace_authoring_record_value(target_handle, &cell).unwrap();
    let owned = create_run(RunParams {
        source: Game::Fnv,
        target: Game::Fo4,
        source_handle_id: source_handle,
        target_handle_id: target_handle,
        master_handle_ids: Vec::new(),
        config: RunConfig {
            output_plugin_name: "NavmeshProduction.esp".into(),
            is_whole_plugin: true,
            preserve_source_ids: true,
            ..RunConfig::default()
        },
    })
    .unwrap();
    // The translate stage's legacy tail, without the record translate (its PACK preflight needs the real corpus).
    let stats = owned.with(|run| run.emit_projected_navmeshes()).unwrap();
    assert_eq!((stats.records_translated, stats.records_dropped, stats.records_failed), (1, 1, 0));
    let receipts = owned.with(|run| {
        Ok::<_, conversion_native::run::RunError>(run.decisions.iter().filter(|d| run.interner.resolve(d.kind) == Some("legacy_navmesh_deleted")).map(|d| d.message.clone()).collect::<Vec<_>>())
    })
    .unwrap();
    assert_eq!(receipts, vec![format!("legacy_fallout_navmesh:{FNV_DELETED_NAVM:08X}:deleted in the merged source; not written")]);
    owned.with(|run| run.rebuild_projected_navi()).unwrap();
    let link_receipt = owned.with(|run| {
        Ok::<_, conversion_native::run::RunError>(
            run.warnings.iter().filter_map(|w| run.interner.resolve(*w)).find(|w| w.starts_with("legacy_fallout_navmesh_links:")).map(str::to_string),
        )
    });
    assert_eq!(
        link_receipt.unwrap().as_deref(),
        Some("legacy_fallout_navmesh_links: source edge links 0, FO4 edge links 0 (matching boundary edges only); 0 navmeshes keep fewer links than their source")
    );
    let target = TargetRun { owned, source_handle, target_handle };

    let root = target_root(&target);
    let navm = only_record(&root, "NAVM");
    assert_eq!(navm.form_id, FNV_NAVM);
    for legacy in ["NVER", "DATA", "NVVX", "NVTR"] {
        assert!(navm.subrecords.iter().all(|sub| sub.signature.as_str() != legacy), "{legacy} must not survive into FO4");
    }
    let nvnm = nvnm(&navm);
    assert_eq!(nvnm.version, 15);
    assert_eq!(nvnm.parent, NvnmParent::Interior { cell: FNV_CELL });
    assert_eq!(nvnm.vertices.len(), 3);
    assert_eq!(nvnm.triangles.len(), 1);
    assert!(record_is_inside_temporary_cell_group(&root, FNV_NAVM, FNV_CELL));

    let navi = only_record(&root, "NAVI");
    assert_eq!(nver(&navi), 15);
    assert_eq!(navi_nvmi_navmesh_ids(&navi), vec![FNV_NAVM]);

    close_run(target);
}

struct TargetRun {
    owned: conversion_native::run::OwnedRun,
    source_handle: u64,
    target_handle: u64,
}

fn run_v2(source_game: Game, fixture: &std::path::Path) -> TargetRun {
    let source_handle = plugin_handle_load_no_py(
        &fixture.to_string_lossy(),
        Some(source_game.as_str()),
        None,
        None,
        false,
    )
    .unwrap();
    let target_handle = plugin_handle_new_no_py("NavmeshProduction.esp", Some("fo4"));
    let owned = create_run(RunParams {
        source: source_game,
        target: Game::Fo4,
        source_handle_id: source_handle,
        target_handle_id: target_handle,
        master_handle_ids: Vec::new(),
        config: RunConfig {
            output_plugin_name: "NavmeshProduction.esp".into(),
            is_whole_plugin: true,
            preserve_source_ids: true,
            ..RunConfig::default()
        },
    })
    .unwrap();
    owned.with(|run| run.translate()).unwrap();
    TargetRun {
        owned,
        source_handle,
        target_handle,
    }
}

fn close_run(target: TargetRun) {
    drop(target.owned);
    assert!(plugin_handle_close_native(target.source_handle));
    assert!(plugin_handle_close_native(target.target_handle));
}

fn target_root(target: &TargetRun) -> Vec<ParsedItem> {
    let store = plugin_handle_store_ref().lock().unwrap();
    store
        .get(&target.target_handle)
        .unwrap()
        .parsed
        .root_items
        .clone()
}

fn only_record(items: &[ParsedItem], signature: &str) -> ParsedRecord {
    let mut records = Vec::new();
    collect_records(items, signature, &mut records);
    assert_eq!(
        records.len(),
        1,
        "expected one {signature}, found {}",
        records.len()
    );
    records.pop().unwrap()
}

fn collect_records(items: &[ParsedItem], signature: &str, out: &mut Vec<ParsedRecord>) {
    for item in items {
        match item {
            ParsedItem::Record(record) if record.signature.as_str() == signature => {
                out.push(record.clone())
            }
            ParsedItem::Group(group) => collect_records(&group.children, signature, out),
            _ => {}
        }
    }
}

fn nvnm(record: &ParsedRecord) -> esp_authoring_core::nvnm::NvnmPayload {
    parse_nvnm(
        record
            .subrecords
            .iter()
            .find(|sub| sub.signature.as_str() == "NVNM")
            .unwrap()
            .data
            .as_ref(),
    )
    .unwrap()
}

fn nver(record: &ParsedRecord) -> u32 {
    u32::from_le_bytes(
        record
            .subrecords
            .iter()
            .find(|sub| sub.signature.as_str() == "NVER")
            .unwrap()
            .data[0..4]
            .try_into()
            .unwrap(),
    )
}

fn navi_nvmi_navmesh_ids(record: &ParsedRecord) -> Vec<u32> {
    record
        .subrecords
        .iter()
        .filter(|sub| sub.signature.as_str() == "NVMI")
        .map(|sub| u32::from_le_bytes(sub.data[0..4].try_into().unwrap()))
        .collect()
}

fn record_is_inside_temporary_cell_group(
    items: &[ParsedItem],
    navmesh_form_id: u32,
    cell_form_id: u32,
) -> bool {
    fn walk(items: &[ParsedItem], navmesh_form_id: u32, cell_form_id: u32) -> bool {
        items.iter().any(|item| {
            match item {
            ParsedItem::Group(group)
                if group.group_type == 9 && u32::from_le_bytes(group.label) == cell_form_id =>
            {
                group.children.iter().any(|child| matches!(
                    child,
                    ParsedItem::Record(record)
                        if record.signature.as_str() == "NAVM" && record.form_id == navmesh_form_id
                ))
            }
            ParsedItem::Group(group) => walk(&group.children, navmesh_form_id, cell_form_id),
            _ => false,
        }
        })
    }
    walk(items, navmesh_form_id, cell_form_id)
}

fn write_plugin(bytes: &[u8]) -> tempfile::NamedTempFile {
    let mut file = tempfile::Builder::new().suffix(".esm").tempfile().unwrap();
    file.write_all(bytes).unwrap();
    file.flush().unwrap();
    file
}

fn plugin(groups: &[Vec<u8>], extra_top_level: &[Vec<u8>]) -> Vec<u8> {
    let mut hedr = Vec::new();
    hedr.extend_from_slice(&1.0f32.to_le_bytes());
    hedr.extend_from_slice(&0u32.to_le_bytes());
    hedr.extend_from_slice(&0x800u32.to_le_bytes());
    let mut out = record(b"TES4", 0, &subrecord(b"HEDR", &hedr));
    for group in groups {
        out.extend_from_slice(group);
    }
    for record in extra_top_level {
        out.extend_from_slice(record);
    }
    out
}

fn interior_cell_tree(cell_form_id: u32, navmesh: Vec<u8>) -> Vec<u8> {
    let cell = record(b"CELL", cell_form_id, &subrecord(b"DATA", &[1]));
    let temporary = group(&cell_form_id.to_le_bytes(), 9, &[navmesh]);
    let children = group(&cell_form_id.to_le_bytes(), 6, &[temporary]);
    group(b"CELL", 0, &[cell, children])
}

fn legacy_navi(navmesh_form_id: u32, cell_form_id: u32, version: u32) -> Vec<u8> {
    let mut nvmi = Vec::new();
    nvmi.extend_from_slice(&navmesh_form_id.to_le_bytes());
    nvmi.extend_from_slice(&0u32.to_le_bytes());
    for value in [10.0_f32, 20.0, 30.0, 0.0] {
        nvmi.extend_from_slice(&value.to_le_bytes());
    }
    nvmi.extend_from_slice(&1u32.to_le_bytes());
    nvmi.extend_from_slice(&0x00FF_FFFFu32.to_le_bytes());
    nvmi.extend_from_slice(&0u32.to_le_bytes());
    nvmi.extend_from_slice(&0u32.to_le_bytes());
    nvmi.push(0);
    nvmi.extend_from_slice(&0xAABB_CCDDu32.to_le_bytes());
    nvmi.extend_from_slice(&0u32.to_le_bytes());
    nvmi.extend_from_slice(&cell_form_id.to_le_bytes());

    let mut payload = subrecord(b"NVER", &version.to_le_bytes());
    payload.extend_from_slice(&subrecord(b"NVMI", &nvmi));
    payload.extend_from_slice(&subrecord(b"NVPP", &[0xCC; 8]));
    record(b"NAVI", 0x000F_F1, &payload)
}

fn record(signature: &[u8; 4], form_id: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(signature);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&form_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&44u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn subrecord(signature: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(signature);
    out.extend_from_slice(&(data.len() as u16).to_le_bytes());
    out.extend_from_slice(data);
    out
}

fn group(label: &[u8; 4], group_type: i32, children: &[Vec<u8>]) -> Vec<u8> {
    let children_len: usize = children.iter().map(Vec::len).sum();
    let mut out = Vec::new();
    out.extend_from_slice(b"GRUP");
    out.extend_from_slice(&((children_len + 24) as u32).to_le_bytes());
    out.extend_from_slice(label);
    out.extend_from_slice(&group_type.to_le_bytes());
    out.extend_from_slice(&[0; 8]);
    for child in children {
        out.extend_from_slice(child);
    }
    out
}
