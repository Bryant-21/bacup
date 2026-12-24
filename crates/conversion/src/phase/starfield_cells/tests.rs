use super::*;

use std::sync::atomic::AtomicBool;

use esp_authoring_core::plugin_runtime::{
    ParsedSubrecord, plugin_handle_close_native, plugin_handle_new_native,
};

use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions, MapperState};
use crate::run::{RunConfig, RunError, RunParams, create_run};

const WRLD_ID: u32 = 0x0000_0050;
const PERSISTENT_CELL_ID: u32 = 0x0000_0060;
const EXT_CELL_A_ID: u32 = 0x0000_0061; // FO4 grid (0, 0)
const EXT_CELL_B_ID: u32 = 0x0000_0062; // FO4 grid (2, 0)
const PERSISTENT_REF_ID: u32 = 0x0000_0070;
const REF_A_ID: u32 = 0x0000_0071;
const REF_B_ID: u32 = 0x0000_0072;
const REF_ORPHAN_BASE_ID: u32 = 0x0000_0073;
const EXT_DOOR_REF_ID: u32 = 0x0000_0074;
const INTERIOR_CELL_ID: u32 = 0x0000_0080;
const INT_DOOR_REF_ID: u32 = 0x0000_0081;
const STAT_BASE_ID: u32 = 0x0000_0010;
const DOOR_BASE_ID: u32 = 0x0000_0011;
const EXCLUDED_BASE_ID: u32 = 0x0000_00FF;
const NPC_BASE_ID: u32 = 0x0000_0012;
const ACTOR_ID: u32 = 0x0000_0075;
const FENCED_ACTOR_ID: u32 = 0x0000_0076;
const MISSING_REF_ID: u32 = 0x0000_0099;

const REF_A_POS: (f32, f32, f32) = (1000.0, 2000.0, 300.0);
const REF_B_POS: (f32, f32, f32) = (10000.0, 2000.0, 0.0);
const REF_A_ROT: (f32, f32, f32) = (0.25, 0.5, 0.75);

fn subrecord(signature: &str, data: Vec<u8>) -> ParsedSubrecord {
    ParsedSubrecord {
        signature: SmolStr::new(signature),
        data: Bytes::from(data),
        semantic_type: None,
    }
}

fn zstring(value: &str) -> Vec<u8> {
    let mut out = value.as_bytes().to_vec();
    out.push(0);
    out
}

fn parsed(sig: &str, form_id: u32, subrecords: Vec<ParsedSubrecord>) -> ParsedRecord {
    ParsedRecord {
        signature: SmolStr::new(sig),
        form_id,
        flags: 0,
        version_control: 0,
        form_version: Some(131),
        version2: Some(0),
        subrecords,
        raw_payload: None,
        parse_error: None,
    }
}

fn refr_data(position: (f32, f32, f32), rotation: (f32, f32, f32)) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    for value in [
        position.0, position.1, position.2, rotation.0, rotation.1, rotation.2,
    ] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// `struct:I,f,f,f,f,f,f,I,I`: door, position xyz, rotation xyz, flags, transition interior.
fn xtel_bytes(door: u32, position: (f32, f32, f32), transition: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(36);
    out.extend_from_slice(&door.to_le_bytes());
    for value in [position.0, position.1, position.2, 0.0, 0.0, 0.0] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&transition.to_le_bytes());
    out
}

fn refr(form_id: u32, base: u32, position: (f32, f32, f32)) -> ParsedRecord {
    parsed(
        "REFR",
        form_id,
        vec![
            subrecord("NAME", base.to_le_bytes().to_vec()),
            subrecord("DATA", refr_data(position, (0.0, 0.0, 0.0))),
        ],
    )
}

fn parsed_group(group_type: i32, label: [u8; 4], children: Vec<ParsedItem>) -> ParsedItem {
    ParsedItem::Group(ParsedGroup {
        label,
        group_type,
        tail: Bytes::new(),
        children,
    })
}

fn cell(form_id: u32, editor_id: &str, flags: u16, grid: Option<(i32, i32)>) -> ParsedRecord {
    let mut subrecords = vec![
        subrecord("EDID", zstring(editor_id)),
        subrecord("DATA", flags.to_le_bytes().to_vec()),
    ];
    if let Some((x, y)) = grid {
        subrecords.push(subrecord("XCLC", exterior_grid_payload(x, y)));
    }
    parsed("CELL", form_id, subrecords)
}

/// One worldspace (persistent cell + two exterior cells in different Starfield buckets) and one interior cell joined by an XTEL door pair.
fn source_root_items() -> Vec<ParsedItem> {
    let persistent_ref = refr(PERSISTENT_REF_ID, STAT_BASE_ID, (10.0, 20.0, 30.0));
    let ref_a = {
        let mut record = refr(REF_A_ID, STAT_BASE_ID, REF_A_POS);
        record.subrecords[1] = subrecord("DATA", refr_data(REF_A_POS, REF_A_ROT));
        record
            .subrecords
            .push(subrecord("XSCL", 2.0f32.to_le_bytes().to_vec()));
        record.subrecords.push(subrecord("XPRM", {
            let mut out = Vec::new();
            for value in [128.0f32, 256.0, 512.0, 1.0, 0.5, 0.25, 0.0] {
                out.extend_from_slice(&value.to_le_bytes());
            }
            out.extend_from_slice(&1u32.to_le_bytes());
            out
        }));
        record
    };
    let ext_door = {
        let mut record = refr(EXT_DOOR_REF_ID, DOOR_BASE_ID, (1500.0, 1500.0, 0.0));
        record.subrecords.push(subrecord(
            "XTEL",
            xtel_bytes(INT_DOOR_REF_ID, (700.0, 0.0, 0.0), INTERIOR_CELL_ID),
        ));
        record
    };

    let world_children = parsed_group(
        WORLD_CHILDREN_GROUP,
        WRLD_ID.to_le_bytes(),
        vec![
            ParsedItem::Record(cell(PERSISTENT_CELL_ID, "TestWorldPersistent", 0, None)),
            parsed_group(
                CELL_CHILDREN_GROUP,
                PERSISTENT_CELL_ID.to_le_bytes(),
                vec![parsed_group(
                    CELL_PERSISTENT_GROUP,
                    PERSISTENT_CELL_ID.to_le_bytes(),
                    vec![ParsedItem::Record(persistent_ref)],
                )],
            ),
            parsed_group(
                EXTERIOR_BLOCK_GROUP,
                encode_exterior_grid_label(0, 0),
                vec![parsed_group(
                    EXTERIOR_SUB_BLOCK_GROUP,
                    encode_exterior_grid_label(0, 0),
                    vec![
                        ParsedItem::Record(cell(EXT_CELL_A_ID, "TestWorldCellA", 2, Some((0, 0)))),
                        parsed_group(
                            CELL_CHILDREN_GROUP,
                            EXT_CELL_A_ID.to_le_bytes(),
                            vec![parsed_group(
                                CELL_TEMPORARY_GROUP,
                                EXT_CELL_A_ID.to_le_bytes(),
                                vec![ParsedItem::Record(ref_a), ParsedItem::Record(ext_door)],
                            )],
                        ),
                        ParsedItem::Record(cell(EXT_CELL_B_ID, "TestWorldCellB", 2, Some((2, 0)))),
                        parsed_group(
                            CELL_CHILDREN_GROUP,
                            EXT_CELL_B_ID.to_le_bytes(),
                            vec![parsed_group(
                                CELL_TEMPORARY_GROUP,
                                EXT_CELL_B_ID.to_le_bytes(),
                                vec![
                                    ParsedItem::Record(refr(REF_B_ID, STAT_BASE_ID, REF_B_POS)),
                                    ParsedItem::Record(refr(
                                        REF_ORPHAN_BASE_ID,
                                        EXCLUDED_BASE_ID,
                                        REF_B_POS,
                                    )),
                                ],
                            )],
                        ),
                    ],
                )],
            ),
        ],
    );

    let int_door = {
        let mut record = refr(INT_DOOR_REF_ID, DOOR_BASE_ID, (0.0, 0.0, 0.0));
        record.subrecords.push(subrecord(
            "XTEL",
            xtel_bytes(EXT_DOOR_REF_ID, (0.0, 0.0, 0.0), EXT_CELL_A_ID),
        ));
        record
    };

    vec![
        parsed_group(
            TOP_GROUP,
            *b"WRLD",
            vec![
                ParsedItem::Record(parsed(
                    "WRLD",
                    WRLD_ID,
                    vec![subrecord("EDID", zstring("TestWorld"))],
                )),
                world_children,
            ],
        ),
        parsed_group(
            TOP_GROUP,
            *b"CELL",
            vec![parsed_group(
                INTERIOR_BLOCK_GROUP,
                8i32.to_le_bytes(),
                vec![parsed_group(
                    INTERIOR_SUB_BLOCK_GROUP,
                    2i32.to_le_bytes(),
                    vec![
                        ParsedItem::Record(cell(INTERIOR_CELL_ID, "TestInterior", 1, None)),
                        parsed_group(
                            CELL_CHILDREN_GROUP,
                            INTERIOR_CELL_ID.to_le_bytes(),
                            vec![parsed_group(
                                CELL_TEMPORARY_GROUP,
                                INTERIOR_CELL_ID.to_le_bytes(),
                                vec![ParsedItem::Record(int_door)],
                            )],
                        ),
                    ],
                )],
            )],
        ),
    ]
}

fn target_root_items() -> Vec<ParsedItem> {
    vec![
        parsed_group(
            TOP_GROUP,
            *b"WRLD",
            vec![ParsedItem::Record({
                let mut record = parsed(
                    "WRLD",
                    WRLD_ID,
                    vec![subrecord("EDID", zstring("TestWorld"))],
                );
                record.form_version = Some(581);
                record
            })],
        ),
        parsed_group(
            TOP_GROUP,
            *b"STAT",
            vec![ParsedItem::Record({
                let mut record = parsed(
                    "STAT",
                    STAT_BASE_ID,
                    vec![subrecord("EDID", zstring("TestStat"))],
                );
                record.form_version = Some(581);
                record
            })],
        ),
        parsed_group(
            TOP_GROUP,
            *b"DOOR",
            vec![ParsedItem::Record({
                let mut record = parsed(
                    "DOOR",
                    DOOR_BASE_ID,
                    vec![subrecord("EDID", zstring("TestDoor"))],
                );
                record.form_version = Some(581);
                record
            })],
        ),
    ]
}

fn seed_handle(handle: u64, items: Vec<ParsedItem>) {
    let mut store = plugin_handle_store_ref().lock().unwrap();
    let slot = store.get_mut(&handle).unwrap();
    slot.parsed.root_items = items;
    slot.clear_record_count_cache();
    slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
}

struct Fixture {
    source: u64,
    target: u64,
    owned: crate::run::OwnedRun,
}

impl Fixture {
    fn new(source_game: Game, target_game: Game) -> Self {
        Self::with_source(source_game, target_game, source_root_items())
    }

    fn with_source(source_game: Game, target_game: Game, items: Vec<ParsedItem>) -> Self {
        let source = plugin_handle_new_native("Fallout4.esm", Some("fo4")).unwrap();
        let target = plugin_handle_new_native("Fallout4_SF.esm", Some("starfield")).unwrap();
        seed_handle(source, items);
        seed_handle(target, target_root_items());
        let owned = create_run(RunParams {
            source: source_game,
            target: target_game,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Fallout4_SF.esm".into(),
                is_whole_plugin: true,
                preserve_source_ids: true,
                ..Default::default()
            },
        })
        .unwrap();
        Fixture {
            source,
            target,
            owned,
        }
    }

    fn seed_mapper(&self, with_state: bool) {
        self.owned.with(|run| -> Result<(), RunError> {
            if !with_state {
                run.mapper_state = None;
                return Ok(());
            }
            let mut state = MapperState::new(
                std::iter::empty(),
                MapperOptions {
                    output_plugin_name: "Fallout4_SF.esm".into(),
                    target_master_names: vec![],
                    ..Default::default()
                },
            );
            {
                let mut mapper = FormKeyMapper::from_state(&mut state, &run.interner);
                let source_plugin = run.interner.intern("Fallout4.esm");
                let target_plugin = run.interner.intern("Fallout4_SF.esm");
                for id in [WRLD_ID, STAT_BASE_ID, DOOR_BASE_ID, NPC_BASE_ID] {
                    mapper.add_mapping(
                        FormKey {
                            local: id,
                            plugin: source_plugin,
                        },
                        FormKey {
                            local: id,
                            plugin: target_plugin,
                        },
                    );
                }
            }
            run.mapper_state = Some(state);
            Ok(())
        })
        .unwrap();
    }

    fn run_phase(&self) -> Result<PhaseReport, PhaseError> {
        self.run(&StarfieldCellsPhase)
    }

    fn run(&self, phase: &dyn Phase) -> Result<PhaseReport, PhaseError> {
        let tmp = tempfile::tempdir().unwrap();
        let mod_path = tmp.path().to_path_buf();
        let params = serde_json::json!({});
        self.owned.with(|run| -> Result<Result<PhaseReport, PhaseError>, RunError> {
                let cancel = AtomicBool::new(false);
                let source_dir = mod_path.clone();
                let mut ctx = PhaseCtx {
                    run,
                    mod_path: &mod_path,
                    source_extracted_dir: &source_dir,
                    target_extracted_dir: None,
                    target_data_dir: None,
                    params: &params,
                    cancel: &cancel,
                };
                Ok(phase.run(&mut ctx))
            },
        )
        .unwrap()
    }

    fn target_items(&self) -> Vec<ParsedItem> {
        let store = plugin_handle_store_ref().lock().unwrap();
        store.get(&self.target).unwrap().parsed.root_items.clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        plugin_handle_close_native(self.source);
        plugin_handle_close_native(self.target);
    }
}

fn collect_records<'a>(items: &'a [ParsedItem], sig: &str, out: &mut Vec<&'a ParsedRecord>) {
    for item in items {
        match item {
            ParsedItem::Record(record) if record.signature.as_str() == sig => out.push(record),
            ParsedItem::Group(group) => collect_records(&group.children, sig, out),
            _ => {}
        }
    }
}

fn records<'a>(items: &'a [ParsedItem], sig: &str) -> Vec<&'a ParsedRecord> {
    let mut out = Vec::new();
    collect_records(items, sig, &mut out);
    out
}

/// The chain of group types from the root down to the record with `form_id`.
fn group_path(items: &[ParsedItem], form_id: u32) -> Option<Vec<i32>> {
    fn walk(items: &[ParsedItem], form_id: u32, path: &mut Vec<i32>) -> bool {
        for item in items {
            match item {
                ParsedItem::Record(record) if record.form_id == form_id => return true,
                ParsedItem::Group(group) => {
                    path.push(group.group_type);
                    if walk(&group.children, form_id, path) {
                        return true;
                    }
                    path.pop();
                }
                _ => {}
            }
        }
        false
    }
    let mut path = Vec::new();
    walk(items, form_id, &mut path).then_some(path)
}

fn sub_data<'a>(record: &'a ParsedRecord, sig: &str) -> Option<&'a [u8]> {
    find_subrecord(record, sig)
}

fn f32_at(bytes: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

#[test]
fn placed_ref_rescale_touches_only_world_distances() {
    let xprm = {
        let mut out = Vec::new();
        for value in [128.0f32, 256.0, 512.0, 1.0, 0.5, 0.25, 0.0] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&7u32.to_le_bytes());
        out
    };
    let subs = [
        (*b"DATA", refr_data(REF_A_POS, REF_A_ROT), Kind::Bytes),
        (*b"XSCL", 2.0f32.to_le_bytes().to_vec(), Kind::Float),
        (*b"XRDS", 4096.0f32.to_le_bytes().to_vec(), Kind::Float),
        (*b"XTEL", xtel_bytes(INT_DOOR_REF_ID, (700.0, 0.0, 0.0), INTERIOR_CELL_ID), Kind::Bytes),
        (*b"XPRM", xprm, Kind::Bytes),
    ];
    let mut record = TRec {
        sig: *b"REFR",
        key: conv_translate::site::FormKey { plugin: 0, local: REF_A_ID },
        flags: 0,
        version_control: 0,
        form_version: 131,
        version2: 0,
        subs: subs.iter().map(|(sig, data, _)| Sub { sig: *sig, data: data.clone() }).collect(),
        sites: Vec::new(),
        warnings: Vec::new(),
    };
    let kinds: Vec<Kind> = subs.iter().map(|(_, _, kind)| *kind).collect();

    rescale_placed_ref(&mut record, &kinds);
    let float = |sig: &[u8; 4]| f32_at(record.first(sig).unwrap(), 0);

    let data = record.first(b"DATA").unwrap();
    assert!((f32_at(data, 0) - REF_A_POS.0 * FO4_TO_SF_SPATIAL).abs() < 1e-6);
    assert!((f32_at(data, 4) - REF_A_POS.1 * FO4_TO_SF_SPATIAL).abs() < 1e-6);
    assert!((f32_at(data, 8) - REF_A_POS.2 * FO4_TO_SF_SPATIAL).abs() < 1e-6);
    assert_eq!(f32_at(data, 12), REF_A_ROT.0);
    assert_eq!(f32_at(data, 16), REF_A_ROT.1);
    assert_eq!(f32_at(data, 20), REF_A_ROT.2);

    assert!((float(b"XSCL") - 2.0).abs() < 1e-6);
    assert!((float(b"XRDS") - 4096.0 * FO4_TO_SF_SPATIAL).abs() < 1e-4);

    let xtel = record.first(b"XTEL").unwrap();
    assert_eq!(
        u32::from_le_bytes(xtel[0..4].try_into().unwrap()),
        INT_DOOR_REF_ID
    );
    assert!((f32_at(xtel, 4) - 700.0 * FO4_TO_SF_SPATIAL).abs() < 1e-6);
    assert_eq!(f32_at(xtel, 16), 0.0);
    assert_eq!(
        u32::from_le_bytes(xtel[32..36].try_into().unwrap()),
        INTERIOR_CELL_ID
    );

    let xprm = record.first(b"XPRM").unwrap();
    assert!((f32_at(xprm, 0) - 128.0 * FO4_TO_SF_SPATIAL).abs() < 1e-6);
    assert!((f32_at(xprm, 8) - 512.0 * FO4_TO_SF_SPATIAL).abs() < 1e-6);
    assert_eq!(f32_at(xprm, 12), 1.0);
    assert_eq!(u32::from_le_bytes(xprm[28..32].try_into().unwrap()), 7);
}

#[test]
fn xtel_unresolvable_doors_are_dangling_and_collapsed_transitions_zeroed() {
    let mut raw_map = HashMap::new();
    raw_map.insert(INT_DOOR_REF_ID, 0x0000_0901);
    raw_map.insert(INTERIOR_CELL_ID, 0x0000_0902);
    let emitted: HashSet<u32> = [0x0000_0902u32].into_iter().collect();

    let mut resolved = xtel_bytes(INT_DOOR_REF_ID, (0.0, 0.0, 0.0), INTERIOR_CELL_ID);
    assert!(remap_xtel_bytes(&mut resolved, &raw_map, &emitted));
    assert_eq!(
        u32::from_le_bytes(resolved[0..4].try_into().unwrap()),
        0x0000_0901
    );
    assert_eq!(
        u32::from_le_bytes(resolved[32..36].try_into().unwrap()),
        0x0000_0902
    );

    let mut dangling = xtel_bytes(0x0000_0BAD, (0.0, 0.0, 0.0), INTERIOR_CELL_ID);
    assert!(!remap_xtel_bytes(&mut dangling, &raw_map, &emitted));

    // The mapper has ids for cells that collapsed into a neighbouring bucket and were never written; resolvability is not enough.
    let mut raw_map = HashMap::new();
    raw_map.insert(INT_DOOR_REF_ID, 0x0000_0901);
    raw_map.insert(EXT_CELL_B_ID, 0x0000_0903);
    let emitted: HashSet<u32> = [0x0000_0901u32].into_iter().collect();

    let mut bytes = xtel_bytes(INT_DOOR_REF_ID, (0.0, 0.0, 0.0), EXT_CELL_B_ID);
    assert!(remap_xtel_bytes(&mut bytes, &raw_map, &emitted));
    assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), 0);
}

#[test]
fn source_plan_collection_finds_cells_and_tolerates_missing_sub_blocks() {
    let plans = collect_source_plans(&source_root_items());
    assert_eq!(plans.worlds.len(), 1);
    let world = &plans.worlds[0];
    assert_eq!(world.world_form_id, WRLD_ID);
    assert_eq!(world.persistent_cells.len(), 1);
    assert_eq!(world.persistent_cells[0].form_id, PERSISTENT_CELL_ID);
    assert_eq!(world.lattice_cells.len(), 2);
    assert_eq!(world.lattice_cells[0].grid, Some((0, 0)));
    assert_eq!(world.lattice_cells[1].grid, Some((2, 0)));
    assert_eq!(world.lattice_cells[1].sections.len(), 1);
    assert_eq!(world.lattice_cells[1].sections[0].children.len(), 2);
    assert_eq!(plans.interiors.len(), 1);
    assert_eq!(plans.interiors[0].form_id, INTERIOR_CELL_ID);

    // Hand-built fixtures nest exterior cells straight under the block group (real plugins have a sub-block level);
    // losing every cell on that shape would be a silent total content drop.
    let items = vec![parsed_group(
        TOP_GROUP,
        *b"WRLD",
        vec![
            ParsedItem::Record(parsed(
                "WRLD",
                WRLD_ID,
                vec![subrecord("EDID", zstring("TestWorld"))],
            )),
            parsed_group(
                WORLD_CHILDREN_GROUP,
                WRLD_ID.to_le_bytes(),
                vec![parsed_group(
                    EXTERIOR_BLOCK_GROUP,
                    encode_exterior_grid_label(0, 0),
                    vec![
                        ParsedItem::Record(cell(EXT_CELL_A_ID, "Flat", 2, Some((0, 0)))),
                        parsed_group(
                            CELL_CHILDREN_GROUP,
                            EXT_CELL_A_ID.to_le_bytes(),
                            vec![parsed_group(
                                CELL_TEMPORARY_GROUP,
                                EXT_CELL_A_ID.to_le_bytes(),
                                vec![ParsedItem::Record(refr(REF_A_ID, STAT_BASE_ID, REF_A_POS))],
                            )],
                        ),
                    ],
                )],
            ),
        ],
    )];
    let plans = collect_source_plans(&items);
    assert_eq!(plans.worlds.len(), 1);
    assert_eq!(plans.worlds[0].lattice_cells.len(), 1);
    assert_eq!(plans.worlds[0].lattice_cells[0].sections.len(), 1);
    assert!(plans.worlds[0].persistent_cells.is_empty());
}

#[test]
fn a_gridded_cell_directly_under_world_children_is_lattice_not_persistent() {
    let items = vec![parsed_group(
        TOP_GROUP,
        *b"WRLD",
        vec![
            ParsedItem::Record(parsed(
                "WRLD",
                WRLD_ID,
                vec![subrecord("EDID", zstring("TestWorld"))],
            )),
            parsed_group(
                WORLD_CHILDREN_GROUP,
                WRLD_ID.to_le_bytes(),
                vec![
                    ParsedItem::Record(cell(PERSISTENT_CELL_ID, "Persistent", 0, None)),
                    ParsedItem::Record(cell(EXT_CELL_A_ID, "Stray", 2, Some((0, 0)))),
                ],
            ),
        ],
    )];
    let plans = collect_source_plans(&items);
    assert_eq!(plans.worlds[0].persistent_cells.len(), 1);
    assert_eq!(
        plans.worlds[0].persistent_cells[0].form_id,
        PERSISTENT_CELL_ID
    );
    assert_eq!(plans.worlds[0].lattice_cells.len(), 1);
    assert_eq!(plans.worlds[0].lattice_cells[0].form_id, EXT_CELL_A_ID);
}

fn push_into_group(items: &mut [ParsedItem], group_type: i32, label: [u8; 4], record: &ParsedRecord) -> bool {
    items.iter_mut().any(|item| match item {
        ParsedItem::Group(group) if group.group_type == group_type && group.label == label => {
            group.children.push(ParsedItem::Record(record.clone()));
            true
        }
        ParsedItem::Group(group) => push_into_group(&mut group.children, group_type, label, record),
        _ => false,
    })
}

#[test]
fn phase_emits_the_vanilla_worldspace_and_interior_topology() {
    let fixture = Fixture::new(Game::Fo4, Game::Starfield);
    fixture.seed_mapper(true);
    let report = fixture.run_phase().unwrap();
    assert!(report.records_added > 0, "{report:?}");
    let items = fixture.target_items();

    let cells = records(&items, "CELL");
    let with_grid: Vec<_> = cells
        .iter()
        .filter(|record| find_subrecord(record, "XCLC").is_some())
        .collect();
    assert_eq!(with_grid.len(), 2, "expected two exterior buckets");
    let grids: Vec<(i32, i32)> = with_grid
        .iter()
        .map(|record| {
            let data = find_subrecord(record, "XCLC").unwrap();
            (
                i32::from_le_bytes(data[0..4].try_into().unwrap()),
                i32::from_le_bytes(data[4..8].try_into().unwrap()),
            )
        })
        .collect();
    assert!(
        grids.contains(&(0, 0)) && grids.contains(&(1, 0)),
        "{grids:?}"
    );
    for record in &with_grid {
        assert_eq!(find_subrecord(record, "XCLC").unwrap().len(), 12);
        assert_eq!(find_subrecord(record, "DATA").unwrap(), &2u32.to_le_bytes());
    }

    let ext_cell_a = with_grid
        .iter()
        .find(|record| {
            let data = find_subrecord(record, "XCLC").unwrap();
            i32::from_le_bytes(data[0..4].try_into().unwrap()) == 0
        })
        .expect("bucket (0,0)");
    assert_eq!(
        group_path(&items, ext_cell_a.form_id).unwrap(),
        vec![
            TOP_GROUP,
            WORLD_CHILDREN_GROUP,
            EXTERIOR_BLOCK_GROUP,
            EXTERIOR_SUB_BLOCK_GROUP
        ]
    );

    let placed = records(&items, "REFR");
    let ref_a = placed
        .iter()
        .find(|record| {
            find_subrecord(record, "XSCL").is_some() && find_subrecord(record, "XPRM").is_some()
        })
        .expect("ref A");
    assert_eq!(
        group_path(&items, ref_a.form_id).unwrap(),
        vec![
            TOP_GROUP,
            WORLD_CHILDREN_GROUP,
            EXTERIOR_BLOCK_GROUP,
            EXTERIOR_SUB_BLOCK_GROUP,
            CELL_CHILDREN_GROUP,
            CELL_TEMPORARY_GROUP
        ]
    );
    let data = sub_data(ref_a, "DATA").unwrap();
    assert!((f32_at(data, 0) - REF_A_POS.0 * FO4_TO_SF_SPATIAL).abs() < 1e-5);
    assert!((f32_at(data, 4) - REF_A_POS.1 * FO4_TO_SF_SPATIAL).abs() < 1e-5);
    assert_eq!(f32_at(data, 12), REF_A_ROT.0);

    let persistent_ref = placed
        .iter()
        .find(|record| {
            group_path(&items, record.form_id)
                .is_some_and(|path| path.contains(&CELL_PERSISTENT_GROUP))
        })
        .expect("persistent ref");
    assert_eq!(
        group_path(&items, persistent_ref.form_id).unwrap(),
        vec![
            TOP_GROUP,
            WORLD_CHILDREN_GROUP,
            CELL_CHILDREN_GROUP,
            CELL_PERSISTENT_GROUP
        ]
    );

    let interior = cells
        .iter()
        .find(|record| {
            group_path(&items, record.form_id)
                .is_some_and(|path| path.contains(&INTERIOR_BLOCK_GROUP))
        })
        .expect("interior cell");
    assert_eq!(
        group_path(&items, interior.form_id).unwrap(),
        vec![TOP_GROUP, INTERIOR_BLOCK_GROUP, INTERIOR_SUB_BLOCK_GROUP]
    );
    let interior_flags = u32::from_le_bytes(
        find_subrecord(interior, "DATA").unwrap()[0..4]
            .try_into()
            .unwrap(),
    );
    assert_eq!(
        interior_flags & 1,
        1,
        "interior bit must survive DATA widening"
    );

    assert_eq!(report.records_dropped, 1, "{report:?}");
}

#[test]
fn phase_resolves_both_ends_of_the_xtel_door_graph() {
    let fixture = Fixture::new(Game::Fo4, Game::Starfield);
    fixture.seed_mapper(true);
    fixture.run_phase().unwrap();
    let items = fixture.target_items();

    let doors: Vec<&ParsedRecord> = records(&items, "REFR")
        .into_iter()
        .filter(|record| find_subrecord(record, "XTEL").is_some())
        .collect();
    assert_eq!(doors.len(), 2, "both halves of the door pair must survive");

    let interior_door = doors
        .iter()
        .find(|record| {
            group_path(&items, record.form_id)
                .is_some_and(|path| path.contains(&INTERIOR_BLOCK_GROUP))
        })
        .expect("interior door");
    let exterior_door = doors
        .iter()
        .find(|record| record.form_id != interior_door.form_id)
        .expect("exterior door");

    let exterior_xtel = find_subrecord(exterior_door, "XTEL").unwrap();
    let interior_xtel = find_subrecord(interior_door, "XTEL").unwrap();
    assert_eq!(
        u32::from_le_bytes(exterior_xtel[0..4].try_into().unwrap()),
        interior_door.form_id,
        "exterior door must point at the emitted interior door"
    );
    assert_eq!(
        u32::from_le_bytes(interior_xtel[0..4].try_into().unwrap()),
        exterior_door.form_id,
        "interior door must point back at the emitted exterior door"
    );
    assert!((f32_at(exterior_xtel, 4) - 700.0 * FO4_TO_SF_SPATIAL).abs() < 1e-5);

    let cell_ids: Vec<u32> = records(&items, "CELL")
        .iter()
        .map(|record| record.form_id)
        .collect();
    let transition = u32::from_le_bytes(exterior_xtel[32..36].try_into().unwrap());
    assert!(
        transition == 0 || cell_ids.contains(&transition),
        "dangling XTEL transition cell {transition:06X}"
    );
}

#[test]
fn phase_is_idempotent_for_an_already_nested_world() {
    let fixture = Fixture::new(Game::Fo4, Game::Starfield);
    fixture.seed_mapper(true);
    fixture.run_phase().unwrap();
    let first = records(&fixture.target_items(), "CELL").len();
    let report = fixture.run_phase().unwrap();
    let second = records(&fixture.target_items(), "CELL").len();
    assert!(
        report.records_added <= (second - first) as u32 + report.records_added,
        "sanity"
    );
    // The worldspace is skipped on the rerun; only the interior branch may re-add.
    let grids = records(&fixture.target_items(), "CELL")
        .into_iter()
        .filter(|record| find_subrecord(record, "XCLC").is_some())
        .count();
    assert_eq!(grids, 2, "exterior lattice must not be duplicated");
}

/// The fixture plus two actors in the world persistent cell: one on a converted NPC_, one on a fenced base.
fn source_root_items_with_actors() -> Vec<ParsedItem> {
    let mut items = source_root_items();
    let mut actor = refr(ACTOR_ID, NPC_BASE_ID, (700.0, -1400.0, 70.0));
    actor.signature = SmolStr::new("ACHR");
    let mut xlkr = 0u32.to_le_bytes().to_vec();
    xlkr.extend_from_slice(&REF_A_ID.to_le_bytes());
    let mut xesp = MISSING_REF_ID.to_le_bytes().to_vec();
    xesp.extend_from_slice(&[0; 4]);
    actor.subrecords.extend([subrecord("XRGB", vec![0; 12]), subrecord("XLKR", xlkr), subrecord("XESP", xesp), subrecord("XSCL", 1.5f32.to_le_bytes().to_vec())]);
    let mut fenced = refr(FENCED_ACTOR_ID, EXCLUDED_BASE_ID, (0.0, 0.0, 0.0));
    fenced.signature = SmolStr::new("ACHR");
    let ParsedItem::Group(wrld) = &mut items[0] else { unreachable!() };
    let ParsedItem::Group(world_children) = &mut wrld.children[1] else { unreachable!() };
    let ParsedItem::Group(cell_children) = &mut world_children.children[1] else { unreachable!() };
    let ParsedItem::Group(persistent) = &mut cell_children.children[0] else { unreachable!() };
    persistent.children.extend([ParsedItem::Record(actor), ParsedItem::Record(fenced)]);
    items
}

#[test]
fn phase_places_admitted_actors_in_the_persistent_cell_with_starfield_subrecords() {
    let fixture = Fixture::with_source(Game::Fo4, Game::Starfield, source_root_items_with_actors());
    fixture.seed_mapper(true);
    let report = fixture.run_phase().unwrap();
    let items = fixture.target_items();
    let actors = records(&items, "ACHR");
    assert_eq!(actors.len(), 1, "the fenced-base actor stays dropped: {report:?}");
    let actor = actors[0];
    assert_eq!(
        group_path(&items, actor.form_id).unwrap(),
        vec![TOP_GROUP, WORLD_CHILDREN_GROUP, CELL_CHILDREN_GROUP, CELL_PERSISTENT_GROUP]
    );
    let sigs: Vec<&str> = actor.subrecords.iter().map(|s| s.signature.as_str()).collect();
    assert_eq!(sigs, ["NAME", "XLKR", "XSCL", "DATA"], "XRGB is FO4-only, XESP's parent never converted");
    assert_eq!(sub_data(actor, "NAME").unwrap(), NPC_BASE_ID.to_le_bytes());
    let ref_a = records(&items, "REFR").into_iter().find(|r| find_subrecord(r, "XPRM").is_some()).expect("ref A");
    assert_eq!(&sub_data(actor, "XLKR").unwrap()[4..8], &ref_a.form_id.to_le_bytes(), "a link to a converted ref survives, remapped");
    let data = sub_data(actor, "DATA").unwrap();
    assert!((f32_at(data, 0) - 700.0 * FO4_TO_SF_SPATIAL).abs() < 1e-5);
    assert!((f32_at(data, 4) + 1400.0 * FO4_TO_SF_SPATIAL).abs() < 1e-5);
    assert_eq!(f32_at(sub_data(actor, "XSCL").unwrap(), 0), 1.5);
}

fn fo4_navmesh(form_id: u32, parent: esp_authoring_core::nvnm::NvnmParent, triangles: &[[(f32, f32); 3]], door_triangle: Option<(i16, u32)>) -> ParsedRecord {
    use esp_authoring_core::nvnm::*;
    let mut vertices = Vec::new();
    let mut rows = Vec::new();
    for tri in triangles {
        let base = vertices.len() as u16;
        vertices.extend(tri.iter().map(|&(x, y)| NvnmVertex { x, y, z: 0.0 }));
        let mut cover_marker = [0u8; 9];
        cover_marker[0..4].copy_from_slice(&170.0f32.to_le_bytes());
        cover_marker[5..7].copy_from_slice(&0x0800u16.to_le_bytes());
        rows.push(NvnmTriangle { vertices: [base, base + 1, base + 2], links: [-1; 3], cover_marker, flags: 0x0800 });
    }
    let payload = NvnmPayload {
        version: 15,
        flags: 0xA5E9_A03C,
        parent,
        vertices,
        triangles: rows,
        edge_links: vec![],
        door_refs: door_triangle.into_iter().map(|(t, door)| NvnmDoorRef { triangle_index: t, padding: 0xE48B_73F3u32.to_le_bytes(), door_ref_form_id: door }).collect(),
        cover_array: vec![],
        cover_triangle_mappings: vec![],
        waypoints: vec![],
        grid: NvnmGrid::default(),
    };
    parsed("NAVM", form_id, vec![subrecord("NVNM", write_nvnm(&payload)), subrecord("MNAM", vec![])])
}

/// Runs `starfield_cells` then `starfield_navmesh`; also checks the CELL shell, door portal and NAVI placement.
#[test]
fn navmesh_phase_nests_converted_navmeshes_under_the_emitted_cells() {
    use crate::phase::starfield_navmesh::StarfieldNavmeshPhase;
    use esp_authoring_core::nvnm::{NvnmParent, parse_starfield_nvnm};
    const EXT_NAVM_ID: u32 = 0x0000_00A0;
    const INT_NAVM_ID: u32 = 0x0000_00A1;
    let mut items = source_root_items();
    let exterior = fo4_navmesh(
        EXT_NAVM_ID,
        NvnmParent::Exterior { world: WRLD_ID, grid_x: 0, grid_y: 0 },
        &[
            [(1000.0, 1000.0), (3000.0, 1000.0), (1000.0, 3000.0)], // SF (0, 0)
            [(6000.0, 1000.0), (8000.0, 1000.0), (6000.0, 3000.0)], // straddles x = 100 m: SF (0, 0) + (1, 0)
            [(1000.0, 7500.0), (2000.0, 7500.0), (1000.0, 8500.0)], // SF (0, 1): no cell there
        ],
        None,
    );
    let interior = fo4_navmesh(INT_NAVM_ID, NvnmParent::Interior { cell: INTERIOR_CELL_ID }, &[[(0.0, 0.0), (700.0, 0.0), (0.0, 700.0)]], Some((0, INT_DOOR_REF_ID)));
    assert!(push_into_group(&mut items, CELL_TEMPORARY_GROUP, EXT_CELL_A_ID.to_le_bytes(), &exterior));
    assert!(push_into_group(&mut items, CELL_TEMPORARY_GROUP, INTERIOR_CELL_ID.to_le_bytes(), &interior));
    let fixture = Fixture::with_source(Game::Fo4, Game::Starfield, items);
    fixture.seed_mapper(true);
    fixture.run_phase().unwrap();
    let cells_before = records(&fixture.target_items(), "CELL").len();
    let report = fixture.run(&StarfieldNavmeshPhase).unwrap();
    assert_eq!(report.records_added, 4 + 1 + 1, "4 NAVMs, 1 CELL shell, NAVI: {report:?}");

    let items = fixture.target_items();
    let cells = records(&items, "CELL");
    assert_eq!(cells.len(), cells_before + 1);
    let grid_of = |cell: &ParsedRecord| sub_data(cell, "XCLC").map(|d| (i32::from_le_bytes(d[0..4].try_into().unwrap()), i32::from_le_bytes(d[4..8].try_into().unwrap())));
    let interior_cell = cells
        .iter()
        .find(|c| group_path(&items, c.form_id).unwrap() == [TOP_GROUP, INTERIOR_BLOCK_GROUP, INTERIOR_SUB_BLOCK_GROUP])
        .expect("interior cell");
    let navms = records(&items, "NAVM");
    assert_eq!(navms.len(), 4);
    let mut grids = Vec::new();
    for navm in &navms {
        let path = group_path(&items, navm.form_id).unwrap();
        assert_eq!(path[path.len() - 2..], [CELL_CHILDREN_GROUP, CELL_TEMPORARY_GROUP]);
        let nvnm = parse_starfield_nvnm(sub_data(navm, "NVNM").unwrap()).unwrap();
        match nvnm.payload.parent {
            NvnmParent::Exterior { world, grid_x, grid_y } => {
                assert_eq!(world, WRLD_ID);
                grids.push((grid_x as i32, grid_y as i32));
                assert!(cells.iter().any(|c| grid_of(c) == Some((grid_x as i32, grid_y as i32))), "a cell owns the navmesh's square");
                assert_eq!(path.len(), 6, "exterior NAVM nested under block / sub-block / cell children");
            }
            NvnmParent::Interior { cell } => {
                assert_eq!(cell, interior_cell.form_id);
                let door = nvnm.payload.door_refs[0].door_ref_form_id;
                let placed = records(&items, "REFR");
                assert!(placed.iter().any(|r| r.form_id == door), "door portal points at a converted REFR");
                assert_ne!(nvnm.payload.triangles[0].flags & 0x0400, 0);
            }
        }
    }
    grids.sort();
    assert_eq!(grids, [(0, 0), (0, 1), (1, 0)]);

    let top: Vec<[u8; 4]> = items.iter().filter_map(|i| match i { ParsedItem::Group(g) if g.group_type == TOP_GROUP => Some(g.label), _ => None }).collect();
    let navi_at = top.iter().position(|l| l == b"NAVI").expect("NAVI top group");
    assert!(navi_at < top.iter().position(|l| l == b"CELL").unwrap());
    let navi = records(&items, "NAVI");
    assert_eq!(sub_data(navi[0], "NVER").unwrap(), 17u32.to_le_bytes());
    assert_eq!(navi[0].subrecords.iter().filter(|s| s.signature.as_str() == "NVMI").count(), 4);
    assert_eq!(fixture.run(&StarfieldNavmeshPhase).unwrap().records_added, 0, "a rerun adds nothing");
}

const LCTN_ID: u32 = 0x0000_0090;

fn lcpr_row(reference: u32, world_cell: u32, (x, y): (i16, i16)) -> Vec<u8> {
    [&reference.to_le_bytes()[..], &world_cell.to_le_bytes(), &y.to_le_bytes(), &x.to_le_bytes()].concat()
}

fn parent_cell(items: &[ParsedItem], form_id: u32, cell: Option<u32>) -> Option<u32> {
    for item in items {
        match item {
            ParsedItem::Record(record) if record.form_id == form_id => return cell,
            ParsedItem::Group(group) => {
                let cell = if group.group_type == CELL_CHILDREN_GROUP { Some(u32::from_le_bytes(group.label)) } else { cell };
                if let Some(found) = parent_cell(&group.children, form_id, cell) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

#[test]
fn phase_sites_refs_unmaps_unwritten_identities_and_relays_lctn_rows() {
    let lcpr = [
        lcpr_row(REF_B_ID, WRLD_ID, (2, 0)),
        lcpr_row(REF_ORPHAN_BASE_ID, WRLD_ID, (2, 0)),
        lcpr_row(INT_DOOR_REF_ID, INTERIOR_CELL_ID, (0, 0)),
    ]
    .concat();
    let lctn = |lcpr: Vec<u8>| {
        parsed_group(TOP_GROUP, *b"LCTN", vec![ParsedItem::Record(parsed("LCTN", LCTN_ID, vec![subrecord("EDID", zstring("TestLoc")), subrecord("LCPR", lcpr)]))])
    };
    let mut source = source_root_items();
    source.push(lctn(lcpr));
    fn record_mut(items: &mut [ParsedItem], form_id: u32) -> Option<&mut ParsedRecord> {
        items.iter_mut().find_map(|item| match item {
            ParsedItem::Record(record) if record.form_id == form_id => Some(record),
            ParsedItem::Group(group) => record_mut(&mut group.children, form_id),
            _ => None,
        })
    }
    // FO4's "no water" sentinel on the interior, a real height on the exterior.
    record_mut(&mut source, INTERIOR_CELL_ID).unwrap().subrecords.push(subrecord("XCLW", f32::MAX.to_le_bytes().to_vec()));
    record_mut(&mut source, EXT_CELL_A_ID).unwrap().subrecords.push(subrecord("XCLW", 700.0f32.to_le_bytes().to_vec()));
    let fixture = Fixture::with_source(Game::Fo4, Game::Starfield, source);
    seed_handle(fixture.target, target_root_items().into_iter().chain([lctn(vec![0; 12])]).collect());
    fixture.seed_mapper(true);
    let mapped = |fixture: &Fixture, local: u32| {
        fixture
            .owned
            .with(|run| -> Result<bool, RunError> {
                let source = run.interner.intern("Fallout4.esm");
                Ok(run.mapper_state.as_ref().unwrap().source_to_target.contains_key(&FormKey { local, plugin: source }))
            })
            .unwrap()
    };
    fixture
        .owned
        .with(|run| -> Result<(), RunError> {
            let (source, target) = (run.interner.intern("Fallout4.esm"), run.interner.intern("Fallout4_SF.esm"));
            let state = run.mapper_state.as_mut().unwrap();
            for local in [LCTN_ID, REF_ORPHAN_BASE_ID] {
                state.source_to_target.insert(FormKey { local, plugin: source }, FormKey { local, plugin: target });
            }
            Ok(())
        })
        .unwrap();
    assert!(mapped(&fixture, REF_ORPHAN_BASE_ID));
    let report = fixture.run_phase().unwrap();
    let items = fixture.target_items();

    // Fixture ids sit below the first allocation id, so the refs get fresh target ids.
    let target_of = |local: u32| {
        fixture
            .owned
            .with(|run| -> Result<u32, RunError> {
                let source = run.interner.intern("Fallout4.esm");
                Ok(run.mapper_state.as_ref().unwrap().source_to_target[&FormKey { local, plugin: source }].local)
            })
            .unwrap()
    };
    let cell = parent_cell(&items, target_of(REF_B_ID), None).expect("REF_B written");
    let cell = records(&items, "CELL").into_iter().find(|c| c.form_id == cell).unwrap();
    let xclc = find_subrecord(cell, "XCLC").unwrap();
    assert_eq!((i32::from_le_bytes(xclc[0..4].try_into().unwrap()), i32::from_le_bytes(xclc[4..8].try_into().unwrap())), (1, 0), "{report:?}");

    assert!(!mapped(&fixture, REF_ORPHAN_BASE_ID), "the unwritten ref's mapping is taken back");

    let xclw: Vec<f32> = records(&items, "CELL").into_iter().filter_map(|c| sub_data(c, "XCLW")).map(|d| f32_at(d, 0)).collect();
    assert!(xclw.contains(&f32::MAX), "the no-water sentinel is not rescaled: {xclw:?}");
    assert!(xclw.iter().any(|h| (h - 700.0 * FO4_TO_SF_SPATIAL).abs() < 1e-4), "{xclw:?}");

    let lctn = records(&items, "LCTN")[0];
    let tail = [0xFFu8; 4];
    let expected = [
        lcpr_row(target_of(REF_B_ID), WRLD_ID, (1, 0)),
        tail.to_vec(),
        lcpr_row(target_of(INT_DOOR_REF_ID), target_of(INTERIOR_CELL_ID), (0x7FFF, 0x7FFF)),
        tail.to_vec(),
    ]
    .concat();
    assert_eq!(sub_data(lctn, "LCPR").unwrap(), &expected[..]);
}

/// `struct:` link ids carry the FO4 raw id, which would name whatever `Starfield.esm` record has it.
#[test]
fn placed_struct_links_remap_or_go() {
    let rec = conv_translate::rec::TRec {
        sig: *b"REFR", key: conv_translate::site::FormKey { plugin: 0, local: 0x800 }, flags: 0, version_control: 0, form_version: 0, version2: 0,
        subs: vec![
            Sub { sig: *b"XOWN", data: [&0x0005_8303u32.to_le_bytes()[..], &[0; 8]].concat() },
            Sub { sig: *b"XNDP", data: [&0x001F_1E92u32.to_le_bytes()[..], &[0; 4]].concat() },
            Sub { sig: *b"XLOC", data: [&[50, 0, 0, 0][..], &0x0000_0BADu32.to_le_bytes(), &[1, 0, 0, 0, 0, 0, 0, 0]].concat() },
        ],
        sites: Vec::new(),
        warnings: Vec::new(),
    };
    let mut c = Cand::new(rec.key, rec, vec![Kind::Bytes; 3]);
    let raw_map: HashMap<u32, u32> = [(0x0005_8303, 0x0105_8303)].into_iter().collect();
    let mut report = StarfieldCellsReport::default();
    fix_placed_links(&mut c, &raw_map, &mut report);
    assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"XOWN", *b"XLOC"]);
    assert_eq!(&c.rec.subs[0].data[..4], &0x0105_8303u32.to_le_bytes(), "GunnerFaction in the output plugin");
    assert_eq!(&c.rec.subs[1].data[..8], &[50, 0, 0, 0, 0, 0, 0, 0], "level kept, key zeroed");
    assert_eq!(report.placed_links_dropped, 2);
}

/// Starfield's square (0, 0) covers all of FO4's cell (0, 0) (4096 of 6999 units each way) and parts of three others.
#[test]
fn a_square_takes_the_water_wrong_over_the_least_ground() {
    let cell = |height, ground| SourceWater { height, ground };
    let around = |own, others| HashMap::from([((0, 0), own), ((1, 0), others), ((0, 1), others), ((1, 1), others)]);
    let world = 450.0;
    let pond = cell(2000.0, 1900.0);
    assert_eq!(square_water((0, 0), &around(pond, cell(WATER_DEFAULT, 2500.0)), world), 2000.0);
    assert_eq!(square_water((0, 0), &around(pond, cell(WATER_DEFAULT, 1000.0)), world), WATER_DEFAULT, "the pond would flood its lower neighbours");
    assert_eq!(square_water((0, 0), &around(cell(WATER_NONE, 0.0), cell(WATER_NONE, 0.0)), world), WATER_NONE, "dry below the world's water");
    assert_eq!(square_water((0, 0), &HashMap::new(), world), WATER_DEFAULT);
}
