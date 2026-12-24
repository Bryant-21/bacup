//! Phase: convert_interior_cells. Gated FO76 -> FO4 interior-cell conversion: translates each interior CELL into the FO4 Interior-Block/Sub-Block
//! topology, normalizes its Persistent/Temporary children, and emits interior NAVM with an `Interior` NVNM parent.
//! Inert unless source=FO76 and target=FO4. Reads `ctx.params["carry_previs"]` (bool, default false).

use crate::phase::{Phase, PhaseCtx, PhaseError, PhaseReport};

pub struct ConvertInteriorCellsPhase;

impl Phase for ConvertInteriorCellsPhase {
    fn name(&self) -> &'static str {
        "convert_interior_cells"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let carry_previs = ctx
            .params
            .get("carry_previs")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let stats = ctx
            .run
            .emit_interior_cells(carry_previs)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        Ok(PhaseReport {
            records_added: stats.records_translated,
            records_dropped: stats.records_dropped,
            warnings: stats.records_failed,
            ..PhaseReport::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::run::{RunConfig, RunError, RunParams, create_run};
    use crate::game::Game;
    use bytes::Bytes;
    use esp_authoring_core::nvnm::{NvnmParent, NvnmPayload, NvnmVertex, write_nvnm};
    use esp_authoring_core::plugin_runtime::{
        ParsedGroup, ParsedItem, ParsedRecord, ParsedSubrecord, clone_plugin_handle_state_no_py,
        ensure_interior_cell_and_child_group, insert_placed_child_into_cell_group,
        plugin_handle_add_master_native, plugin_handle_new_native,
    };
    use smol_str::SmolStr;

    const PERSISTENT_GROUP: i32 = 8;
    const TEMPORARY_GROUP: i32 = 9;
    const CELL_INTERIOR_FLAG: u8 = 0x01;

    fn sub(sig: &str, data: Vec<u8>) -> ParsedSubrecord {
        ParsedSubrecord {
            signature: SmolStr::new(sig),
            data: Bytes::from(data),
            semantic_type: None,
        }
    }

    fn parsed_record(sig: &str, form_id: u32, subrecords: Vec<ParsedSubrecord>) -> ParsedRecord {
        ParsedRecord {
            signature: SmolStr::new(sig),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: None,
            subrecords,
            raw_payload: None,
            parse_error: None,
        }
    }

    fn edid(name: &str) -> ParsedSubrecord {
        let mut bytes = name.as_bytes().to_vec();
        bytes.push(0);
        sub("EDID", bytes)
    }

    /// An interior CELL whose XCLL/XCLW/previs bodies are opaque placeholder bytes; the FO76 schema round-trips them via `parsed_with_raw_fallback`.
    fn interior_cell_record(form_id: u32, eid_name: &str) -> ParsedRecord {
        parsed_record(
            "CELL",
            form_id,
            vec![
                edid(eid_name),
                sub("DATA", vec![CELL_INTERIOR_FLAG, 0x00]),
                sub("XCLL", vec![0u8; 92]),
                sub("XCLW", 3.0_f32.to_le_bytes().to_vec()),
                sub("PCMB", vec![0xEF, 0xBE, 0xAD, 0xDE]),
                sub("VISI", vec![0u8; 8]),
            ],
        )
    }

    fn refr_record(form_id: u32, base_raw: u32) -> ParsedRecord {
        parsed_record(
            "REFR",
            form_id,
            vec![sub("NAME", base_raw.to_le_bytes().to_vec())],
        )
    }

    fn refr_at(form_id: u32, base_raw: u32, position: [f32; 3]) -> ParsedRecord {
        let data = position
            .into_iter()
            .chain([0.0; 3])
            .flat_map(f32::to_le_bytes)
            .collect();
        parsed_record(
            "REFR",
            form_id,
            vec![
                sub("NAME", base_raw.to_le_bytes().to_vec()),
                sub("DATA", data),
            ],
        )
    }

    /// A REFR whose XEZN points at `xezn_raw` (a FO76 LCTN); the placed normalizer strips an XEZN that does not resolve to an ECZN.
    fn refr_with_xezn(form_id: u32, base_raw: u32, xezn_raw: u32) -> ParsedRecord {
        parsed_record(
            "REFR",
            form_id,
            vec![
                sub("NAME", base_raw.to_le_bytes().to_vec()),
                sub("XEZN", xezn_raw.to_le_bytes().to_vec()),
            ],
        )
    }

    fn interior_navm_record(form_id: u32, cell_local: u32) -> ParsedRecord {
        interior_navm_with_vertices(form_id, cell_local, &[])
    }

    fn interior_navm_with_vertices(
        form_id: u32,
        cell_local: u32,
        vertices: &[[f32; 3]],
    ) -> ParsedRecord {
        let payload = NvnmPayload {
            version: 15,
            flags: 0,
            parent: NvnmParent::Interior { cell: cell_local },
            vertices: vertices
                .iter()
                .map(|&[x, y, z]| NvnmVertex { x, y, z })
                .collect(),
            triangles: vec![],
            edge_links: vec![],
            door_refs: vec![],
            cover_array: vec![],
            cover_triangle_mappings: vec![],
            waypoints: vec![],
            grid: Default::default(),
        };
        parsed_record("NAVM", form_id, vec![sub("NVNM", write_nvnm(&payload))])
    }

    fn new_fo76_source() -> u64 {
        plugin_handle_new_native("SeventySix.esm", Some("fo76")).expect("source handle")
    }

    fn new_fo4_target() -> u64 {
        plugin_handle_new_native("SeventySix.esm", Some("fo4")).expect("target handle")
    }

    fn make_run(source: u64, target: u64) -> crate::run::OwnedRun {
        create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "SeventySix.esm".into(),
                use_base_game_assets: true,
                preserve_source_ids: true,
                ..RunConfig::default()
            },
        })
        .expect("conversion run")
    }

    fn run_emit(owned: &crate::run::OwnedRun, carry_previs: bool) {
        owned.with(|run| -> Result<(), RunError> {
            run.emit_interior_cells(carry_previs)?;
            Ok(())
        })
        .expect("emit_interior_cells");
    }

    #[test]
    fn batched_interiors_match_the_corpus_writer() {
        use esp_authoring_core::plugin_runtime::{insert_interior_cell_with_children, plugin_handle_store_ref};

        let verify = |alias, expected_plugin| {
            let source = new_fo76_source();
            let target = new_fo4_target();
            let mut next = 0x10000;
            for index in 0..17 {
                let id = 0x900 + index;
                let label = format!("Interior{index}");
                let mut cell = interior_cell_record(id, &label);
                cell.subrecords.push(sub("FULL", format!("Interior {index}\0").into_bytes()));
                let mut children: Vec<_> = (0..513).map(|_| {
                    next += 1;
                    refr_at(next, 0x812, [0.0, -37_000.0, 0.0])
                }).collect();
                let mut temporary = children.split_off(256);
                if index == 8 {
                    temporary.push(refr_record(next, 0x812));
                    temporary.push(interior_navm_record(0x890, id));
                    temporary.push(parsed_record("ZZZZ", 0x881, vec![]));
                }
                insert_interior_cell_with_children(source, cell, children, temporary).unwrap();
            }
            if alias {
                let alias = interior_cell_record(0xFF00_0900, "Alias");
                insert_interior_cell_with_children(source, alias, vec![refr_record(0x880, 0x812)], vec![]).unwrap();
            }
            insert_interior_cell_with_children(target, interior_cell_record(0x900, "Stub"), vec![], vec![refr_record(0x899, 0x812)]).unwrap();
            {
                let mut store = plugin_handle_store_ref().lock().unwrap();
                let slot = store.get_mut(&target).unwrap();
                slot.parsed.header.flags |= 0x80;
                slot.parsed.root_items.push(ParsedItem::Record(parsed_record("STAT", 0x900, vec![edid("Shadow")])));
            }
            let owned = make_run(source, target);
            owned.with(|run| -> Result<(), RunError> {
                let outcome = run.emit_interior_cells(false);
                let (_, bytes) = regen_taps::write::encode_handle(target).unwrap();
                assert_eq!(blake3::hash(&bytes).to_hex().as_str(), expected_plugin);
                if alias {
                    assert!(outcome.unwrap_err().to_string().contains("00010001: parent group"));
                    return Ok(());
                }
                let stats = outcome?;
                assert_eq!((stats.records_translated, stats.records_dropped, stats.records_failed, stats.records_deferred, stats.records_vanilla_remapped),
                           (8740, 1, 0, 0, 0));
                assert_eq!(stats.by_signature["CELL"].translated, 17);
                assert_eq!(stats.by_signature["REFR"].translated, 8722);
                assert_eq!(stats.by_signature["NAVM"].translated, 1);
                assert_eq!(stats.by_signature["ZZZZ"].dropped, 1);
                let warnings: Vec<_> = run.warnings.iter().map(|sym| run.interner.resolve(*sym).unwrap()).collect();
                assert_eq!(warnings, ["unsupported_target_record:ZZZZ not in fo4 generated schema"]);
                let tmp = tempfile::tempdir().unwrap();
                run.mapper_state.as_ref().unwrap().to_table(&run.interner).write(tmp.path()).unwrap();
                run.world_state.write(tmp.path()).unwrap();
                for (sidecar, expected) in [
                    (conv_core::mapper::SIDECAR, "0ac1ece1327c3403309c1c2bfbdcfd49ef25a8c4efbf7ae358b4382d9f1a70ae"),
                    (conv_core::world_state::SIDECAR, "77184c11953f20152a3a479ee327a62e893c434b52c687cd5a5154d858cccb75"),
                ] {
                    assert_eq!(blake3::hash(&std::fs::read(tmp.path().join(sidecar)).unwrap()).to_hex().as_str(), expected);
                }
                let (_, strings) = clone_plugin_handle_state_no_py(target).unwrap();
                let order = [0, 10, 1, 11, 2, 12, 3, 13, 4, 14, 5, 15, 6, 16, 7, 8, 9];
                assert_eq!(strings.by_language["en"].len(), order.len());
                for (i, index) in order.into_iter().enumerate() {
                    assert_eq!(strings.by_language["en"][&(i as u32 + 1)], format!("Interior {index}"));
                }
                Ok(())
            }).unwrap();
        };
        verify(false, "f4adf69905dfdc4cebecf0a0ae8f50dfedc2a57ee77266a9bc53ed471fda802b");
        verify(true, "dbf16671e8b7b68890921498c886ac690d890bdb34f83c24b27a8741e0441540");
    }
    #[test]
    fn batched_exteriors_match_the_corpus_writer() {
        use conv_core::engine::RunContext;
        use conv_core::plugin::Plugin;
        use conv_core::world::World;
        use conv_core::world_state::ProjectedWorld;
        use conv_world::projected::placed_children;
        use esp_authoring_core::plugin_runtime::plugin_handle_store_ref;
        use std::sync::Arc;

        fn group(label: [u8; 4], kind: i32, children: Vec<ParsedItem>) -> ParsedItem {
            ParsedItem::Group(ParsedGroup { label, group_type: kind, tail: Bytes::from_static(&[0; 8]), children })
        }
        fn world_handle(source: bool) -> u64 {
            let mut cells = Vec::new();
            for i in 0..3u32 {
                let id = 0x1000 + i;
                let mut grid = vec![0; 12];
                grid[..4].copy_from_slice(&i.to_le_bytes());
                cells.push(ParsedItem::Record(parsed_record("CELL", id, vec![sub("XCLC", grid)])));
                let mut sections = Vec::new();
                if source {
                    let mut records = Vec::new();
                    if i == 0 {
                        for n in 0..320 {
                            let base = if n < 205 { 0 } else { 0x812 };
                            records.push(ParsedItem::Record(refr_at(0x2000 + n, base, [0.0; 3])));
                        }
                    }
                    records.push(ParsedItem::Record(refr_at(if i < 2 { 0x3500 } else { 0x3501 }, 0x812, [if i < 2 { 0.0 } else { 8192.0 }, 0.0, 0.0])));
                    sections.push(group(id.to_le_bytes(), if i == 0 { 9 } else { 8 }, records));
                }
                if source || i < 2 {
                    cells.push(group(id.to_le_bytes(), 6, sections));
                }
            }
            let block = group([0; 4], 4, vec![group([0; 4], 5, cells)]);
            let mut world_children = Vec::new();
            if source {
                let cell = 0x900u32;
                world_children.push(ParsedItem::Record(parsed_record("CELL", cell, vec![edid("Persistent")])));
                let persistent = (0..267).map(|n| ParsedItem::Record(refr_at(0x4000 + n, if n < 7 { 0 } else { 0x812 }, [0.0; 3]))).collect();
                world_children.push(group(cell.to_le_bytes(), 6, vec![group(cell.to_le_bytes(), 8, persistent)]));
            }
            world_children.push(block);
            let root = group(*b"WRLD", 0, vec![
                ParsedItem::Record(parsed_record("WRLD", 0x800, vec![edid("Appalachia")])),
                group(0x800u32.to_le_bytes(), 1, world_children),
            ]);
            let handle = if source { new_fo76_source() } else { new_fo4_target() };
            plugin_handle_store_ref().lock().unwrap().get_mut(&handle).unwrap().parsed.root_items =
                vec![root, group(*b"STAT", 0, vec![ParsedItem::Record(parsed_record("STAT", 0x812, vec![]))])];
            handle
        }

        let source_handle = world_handle(true);
        let (name, bytes) = regen_taps::write::encode_handle(source_handle).unwrap();
        let source = Arc::new(Plugin::from_bytes(name, bytes).unwrap());
        let target = world_handle(false);
        let (name, bytes) = regen_taps::write::encode_handle(target).unwrap();
        let ids = conv_core::converter_ids::ConverterIds::new(Arc::new(conv_core::converter_ids::Registry::default()));
        let mut world = World::new(Plugin::from_bytes(name, bytes).unwrap(), vec![], Some(source.clone()))
            .with_mapper(&conv_core::mapper::MapperTable { next_object_id: 0xF00000, floor: 0x800, ..Default::default() })
            .with_converter_ids(ids);
        world.state.projected_worlds.push(ProjectedWorld { source: "Appalachia".into(), target: "Appalachia".into(), offset: [0.0; 3] });
        let context = RunContext { source_game: "fo76", target_game: "fo4", ..Default::default() };
        let persistent = (conv_world::projected::persistent_cell::FACTORY.build)(&context).unwrap().unwrap();
        let exterior = (placed_children::FACTORY.build)(&context).unwrap().unwrap();
        let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();
        let report = pool.install(|| {
            let persistent = persistent.run(&mut world);
            let mut report = exterior.run(&mut world);
            report.rules.extend(persistent.rules);
            report
        });
        crate::rules_bridge::write_back(target, &mut world.into_output()).unwrap();
        let bytes = regen_taps::write::encode_handle(target).unwrap().1;
        assert_eq!(blake3::hash(&bytes).to_hex().as_str(), "a00e1c7e8d0cfa8580f73ac500b24fa72c6c392c377aa0f4af127f5b81c6ce84");
        assert_eq!(report.rules[0].added, 116);
        assert_eq!(report.rules[1].added, 261);
        assert_eq!(blake3::hash(format!("{report:?}").as_bytes()).to_hex().as_str(), "25c0f096829188184c71f148d5d7c292996dfe63bdd388bda8220a33896c6a9a");
        let target = world_handle(false);
        let (name, bytes) = regen_taps::write::encode_handle(target).unwrap();
        let mut world = World::new(Plugin::from_bytes(name, bytes.clone()).unwrap(), vec![], Some(source.clone()))
            .with_mapper(&conv_core::mapper::MapperTable { next_object_id: 0x800, floor: 0x9000, ..Default::default() })
            .with_converter_ids(conv_core::converter_ids::ConverterIds::new(Arc::new(conv_core::converter_ids::Registry::default())));
        world.state.projected_worlds.push(ProjectedWorld { source: "Appalachia".into(), target: "Appalachia".into(), offset: [0.0; 3] });
        let context = RunContext { source_game: "fo76", target_game: "fo4", ..Default::default() };
        let rules = (placed_children::FACTORY.build)(&context).unwrap().unwrap();
        assert!(rules.run(&mut world).error().is_some());
        assert!(world.into_output().added.is_empty());
        assert_eq!(regen_taps::write::encode_handle(target).unwrap().1, bytes);
        let (name, bytes) = regen_taps::write::encode_handle(target).unwrap();
        let stale = conv_core::mapper::MapperTable {
            map: vec![(("__projected_relocated__seventysix.esm".into(), 0x3500), (name.clone(), 0x812))],
            ..Default::default()
        };
        let mut world = World::new(Plugin::from_bytes(name, bytes).unwrap(), vec![], Some(source)).with_mapper(&stale);
        world.delete(0x812);
        let expected = world.try_add(conv_core::plugin::Rec {
            sig: *b"REFR", form_id: 0x812, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![],
        }).unwrap_err().to_string();
        world.state.projected_worlds.push(ProjectedWorld { source: "Appalachia".into(), target: "Appalachia".into(), offset: [0.0; 3] });
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rules.run(&mut world))).unwrap_err();
        assert_eq!(panic.downcast_ref::<String>(), Some(&expected));
    }
    #[test]
    fn interior_translation_error_keeps_the_target_bytes() {
        let source = new_fo76_source();
        ensure_interior_cell_and_child_group(source, interior_cell_record(0x923, "Test")).unwrap();
        let target = new_fo4_target();
        let owned = make_run(source, target);
        let before = regen_taps::write::encode_handle(target).unwrap().1;
        let error = owned.with(|run| {
            let target = std::mem::replace(&mut run.target_handle_id, u64::MAX);
            let result = run.emit_interior_cells(false);
            run.target_handle_id = target;
            result
        }).unwrap_err();
        assert!(error.to_string().contains("handle"), "{error}");
        assert_eq!(regen_taps::write::encode_handle(target).unwrap().1, before);
    }

    fn find_record<'a>(
        items: &'a [ParsedItem],
        sig: &str,
        object_id: u32,
    ) -> Option<&'a ParsedRecord> {
        for item in items {
            match item {
                ParsedItem::Record(record)
                    if record.signature.as_str() == sig
                        && record.form_id & 0x00FF_FFFF == object_id =>
                {
                    return Some(record);
                }
                ParsedItem::Group(group) => {
                    if let Some(found) = find_record(&group.children, sig, object_id) {
                        return Some(found);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn record_has_subrecord(record: &ParsedRecord, sig: &str) -> bool {
        record
            .subrecords
            .iter()
            .any(|s| s.signature.as_str() == sig)
    }

    fn cell_section_record<'a>(
        items: &'a [ParsedItem],
        cell_object_id: u32,
        group_type: i32,
        child_object_id: u32,
    ) -> Option<&'a ParsedRecord> {
        fn find_cell_child_group<'a>(
            items: &'a [ParsedItem],
            cell_object_id: u32,
        ) -> Option<&'a ParsedGroup> {
            for item in items {
                let ParsedItem::Group(group) = item else {
                    continue;
                };
                if group.group_type == 6
                    && u32::from_le_bytes(group.label) & 0x00FF_FFFF == cell_object_id
                {
                    return Some(group);
                }
                if let Some(found) = find_cell_child_group(&group.children, cell_object_id) {
                    return Some(found);
                }
            }
            None
        }
        let cell_child = find_cell_child_group(items, cell_object_id)?;
        for item in &cell_child.children {
            let ParsedItem::Group(section) = item else {
                continue;
            };
            if section.group_type != group_type {
                continue;
            }
            for child in &section.children {
                if let ParsedItem::Record(record) = child {
                    if record.form_id & 0x00FF_FFFF == child_object_id {
                        return Some(record);
                    }
                }
            }
        }
        None
    }

    fn nvnm_parent_is_interior(record: &ParsedRecord, cell_local: u32) -> bool {
        let Some(nvnm) = record
            .subrecords
            .iter()
            .find(|s| s.signature.as_str() == "NVNM")
        else {
            return false;
        };
        let Ok(payload) = esp_authoring_core::nvnm::parse_nvnm(nvnm.data.as_ref()) else {
            return false;
        };
        payload.parent == NvnmParent::Interior { cell: cell_local }
    }

    #[test]
    fn target_master_cell_collision_stays_source_owned_with_children() {
        const CELL_ID: u32 = 0x0008_C08C;
        const CHILD_ID: u32 = 0x002F_749F;

        let source = new_fo76_source();
        let target = new_fo4_target();
        let master =
            plugin_handle_new_native("Fallout4.esm", Some("fo4")).expect("Fallout4 master handle");
        ensure_interior_cell_and_child_group(source, interior_cell_record(CELL_ID, "COPY0274"))
            .expect("source interior cell");
        insert_placed_child_into_cell_group(
            source,
            CELL_ID,
            TEMPORARY_GROUP,
            refr_record(CHILD_ID, 0x0001_0000),
        )
        .expect("source child");
        ensure_interior_cell_and_child_group(master, interior_cell_record(CELL_ID, "COPY0274"))
            .expect("master interior cell");
        plugin_handle_add_master_native(target, "Fallout4.esm", None).expect("target master");

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: source,
            target_handle_id: target,
            master_handle_ids: vec![master],
            config: RunConfig {
                output_plugin_name: "SeventySix.esm".into(),
                target_master_names: vec!["Fallout4.esm".into()],
                is_whole_plugin: true,
                use_base_game_assets: true,
                preserve_source_ids: true,
                ..RunConfig::default()
            },
        })
        .expect("conversion run");

        let stats =
            owned.with(|run| run.emit_interior_cells(false)).expect("emit interior cells");
        let (plugin, _) = clone_plugin_handle_state_no_py(target).expect("target snapshot");
        let cell = find_record(&plugin.root_items, "CELL", CELL_ID).expect("converted cell");
        let editor_id = cell
            .subrecords
            .iter()
            .find(|subrecord| subrecord.signature.as_str() == "EDID")
            .expect("converted cell EDID");

        assert_eq!(
            cell.form_id >> 24,
            1,
            "CELL must be owned by SeventySix.esm"
        );
        assert_eq!(editor_id.data.as_ref(), b"COPY0274fo76\0");
        let child = cell_section_record(&plugin.root_items, CELL_ID, TEMPORARY_GROUP, CHILD_ID)
            .expect("converted child");
        assert_eq!(child.form_id >> 24, 1, "child must remain source-owned");
        assert_eq!(stats.records_translated, 2);

        drop(owned);
    }

    #[test]
    fn previs_stripped_by_default_carried_with_flag() {
        let source = new_fo76_source();
        let target = new_fo4_target();
        ensure_interior_cell_and_child_group(source, interior_cell_record(0x00275EDE, "TestVault"))
            .expect("source interior cell");
        let owned = make_run(source, target);
        run_emit(&owned, false);
        let (plugin, _) = clone_plugin_handle_state_no_py(target).expect("snapshot");
        let cell = find_record(&plugin.root_items, "CELL", 0x275EDE).expect("cell");
        assert!(
            !record_has_subrecord(cell, "PCMB"),
            "precombined timestamp stripped by default"
        );
        assert!(
            !record_has_subrecord(cell, "VISI"),
            "previs hash stripped by default"
        );
        assert!(!record_has_subrecord(cell, "XPRI"));
        assert!(!record_has_subrecord(cell, "XCRI"));
        drop(owned);

        let source2 = new_fo76_source();
        let target2 = new_fo4_target();
        ensure_interior_cell_and_child_group(
            source2,
            interior_cell_record(0x00275EDE, "TestVault"),
        )
        .expect("source interior cell");
        let run_id2 = make_run(source2, target2);
        run_emit(&run_id2, true);
        let (plugin2, _) = clone_plugin_handle_state_no_py(target2).expect("snapshot");
        let cell2 = find_record(&plugin2.root_items, "CELL", 0x275EDE).expect("cell");
        assert!(
            record_has_subrecord(cell2, "PCMB"),
            "precombined timestamp carried with flag"
        );
        assert!(
            record_has_subrecord(cell2, "VISI"),
            "previs hash carried with flag"
        );
        drop(run_id2);
    }

    #[test]
    fn interior_navm_is_emitted_into_temporary_group_and_navi() {
        let source = new_fo76_source();
        let target = new_fo4_target();
        ensure_interior_cell_and_child_group(source, interior_cell_record(0x00275EDE, "TestVault"))
            .expect("source interior cell");
        insert_placed_child_into_cell_group(
            source,
            0x00275EDE,
            TEMPORARY_GROUP,
            interior_navm_record(0x002F7500, 0x00275EDE),
        )
        .expect("source navm");

        let owned = make_run(source, target);
        run_emit(&owned, false);
        let (plugin, _) = clone_plugin_handle_state_no_py(target).expect("snapshot");
        let navm = cell_section_record(&plugin.root_items, 0x275EDE, TEMPORARY_GROUP, 0x2F7500)
            .expect("interior NAVM in temporary group");
        assert_eq!(navm.signature.as_str(), "NAVM");
        assert!(
            nvnm_parent_is_interior(navm, 0x275EDE),
            "NVNM parent must be Interior {{ cell }}"
        );
        drop(owned);

        let source = new_fo76_source();
        let target = new_fo4_target();
        ensure_interior_cell_and_child_group(source, interior_cell_record(0x00275EDE, "TestVault"))
            .expect("source interior cell");
        insert_placed_child_into_cell_group(
            source,
            0x00275EDE,
            TEMPORARY_GROUP,
            interior_navm_record(0x002F7500, 0x00275EDE),
        )
        .expect("source navm");

        let owned = make_run(source, target);
        owned.with(|run| -> Result<(), RunError> {
            run.emit_interior_cells(false)?;
            run.rebuild_projected_navi()?;
            Ok(())
        })
        .expect("emit + navi");

        let (plugin, _) = clone_plugin_handle_state_no_py(target).expect("snapshot");
        let navi = find_record_by_sig(&plugin.root_items, "NAVI").expect("NAVI present");
        // Each NVMI entry's first u32 is the NAVM form_id.
        let found = navi
            .subrecords
            .iter()
            .filter(|s| s.signature.as_str() == "NVMI")
            .any(|s| {
                s.data.len() >= 4
                    && u32::from_le_bytes([s.data[0], s.data[1], s.data[2], s.data[3]])
                        & 0x00FF_FFFF
                        == 0x2F7500
            });
        assert!(
            found,
            "NAVI must contain an NVMI entry for the interior NAVM"
        );
        drop(owned);
    }

    fn data_position(record: &ParsedRecord) -> [f32; 3] {
        let data = &record
            .subrecords
            .iter()
            .find(|s| s.signature.as_str() == "DATA")
            .expect("placed DATA")
            .data;
        [0, 4, 8].map(|at| f32::from_le_bytes(data[at..at + 4].try_into().unwrap()))
    }

    /// One interior straddling Y -30,000.
    fn far_interior_source() -> u64 {
        let source = new_fo76_source();
        ensure_interior_cell_and_child_group(source, interior_cell_record(0x00275EDE, "TestSilo"))
            .expect("source interior cell");
        for (section, child) in [
            (
                PERSISTENT_GROUP,
                refr_at(0x002F749F, 0x0001_0000, [100.0, -35_000.0, 50.0]),
            ),
            (
                TEMPORARY_GROUP,
                refr_at(0x002F74A0, 0x0001_0000, [-200.0, -25_000.0, 60.0]),
            ),
            (
                TEMPORARY_GROUP,
                interior_navm_with_vertices(0x002F7500, 0x00275EDE, &[[0.0, -34_000.0, 40.0]]),
            ),
        ] {
            insert_placed_child_into_cell_group(source, 0x00275EDE, section, child)
                .expect("source child");
        }
        source
    }

    #[test]
    fn far_interiors_move_by_one_offset_unless_previs_or_inside_limit() {
        let target = new_fo4_target();
        let owned = make_run(far_interior_source(), target);
        run_emit(&owned, false);

        let (plugin, _) = clone_plugin_handle_state_no_py(target).expect("snapshot");
        let child = |section, object_id| {
            cell_section_record(&plugin.root_items, 0x275EDE, section, object_id)
                .expect("child copied")
        };
        assert_eq!(
            data_position(child(PERSISTENT_GROUP, 0x2F749F)),
            [100.0, -5_000.0, 50.0]
        );
        assert_eq!(
            data_position(child(TEMPORARY_GROUP, 0x2F74A0)),
            [-200.0, 5_000.0, 60.0]
        );
        let nvnm = child(TEMPORARY_GROUP, 0x2F7500)
            .subrecords
            .iter()
            .find(|s| s.signature.as_str() == "NVNM")
            .expect("NVNM");
        let payload =
            esp_authoring_core::nvnm::parse_nvnm(nvnm.data.as_ref()).expect("NVNM parses");
        let vertex = &payload.vertices[0];
        assert_eq!([vertex.x, vertex.y, vertex.z], [0.0, -4_000.0, 40.0]);
        owned.with(|run| -> Result<(), RunError> {
            let offset = Some(&[0.0, 30_000.0, 0.0]);
            assert_eq!(
                run.world_state.recentre_offsets.get(&0x2F74A0),
                offset
            );
            assert_eq!(run.world_state.navmesh_offsets.get(&0x2F7500), offset);
            Ok(())
        })
        .unwrap();
        drop(owned);

        let target = new_fo4_target();
        let owned = make_run(far_interior_source(), target);
        run_emit(&owned, true);

        let (plugin, _) = clone_plugin_handle_state_no_py(target).expect("snapshot");
        let refr = cell_section_record(&plugin.root_items, 0x275EDE, PERSISTENT_GROUP, 0x2F749F)
            .expect("persistent REFR copied");
        assert_eq!(data_position(refr), [100.0, -35_000.0, 50.0]);
        drop(owned);

        let source = new_fo76_source();
        let target = new_fo4_target();
        ensure_interior_cell_and_child_group(source, interior_cell_record(0x00275EDE, "TestVault"))
            .expect("source interior cell");
        insert_placed_child_into_cell_group(
            source,
            0x00275EDE,
            PERSISTENT_GROUP,
            refr_at(0x002F749F, 0x0001_0000, [100.0, -29_000.0, 50.0]),
        )
        .expect("source child");

        let owned = make_run(source, target);
        run_emit(&owned, false);
        let (plugin, _) = clone_plugin_handle_state_no_py(target).expect("snapshot");
        let refr = cell_section_record(&plugin.root_items, 0x275EDE, PERSISTENT_GROUP, 0x2F749F)
            .expect("persistent REFR copied");
        assert_eq!(data_position(refr), [100.0, -29_000.0, 50.0]);
        drop(owned);
    }

    fn find_record_by_sig<'a>(items: &'a [ParsedItem], sig: &str) -> Option<&'a ParsedRecord> {
        for item in items {
            match item {
                ParsedItem::Record(record) if record.signature.as_str() == sig => {
                    return Some(record);
                }
                ParsedItem::Group(group) => {
                    if let Some(found) = find_record_by_sig(&group.children, sig) {
                        return Some(found);
                    }
                }
                _ => {}
            }
        }
        None
    }

    #[test]
    fn interior_cell_children_are_grouped_copied_and_keep_xezn() {
        let source = new_fo76_source();
        ensure_interior_cell_and_child_group(source, interior_cell_record(0x00275EDE, "TestVault"))
            .expect("source interior cell");
        insert_placed_child_into_cell_group(
            source,
            0x00275EDE,
            PERSISTENT_GROUP,
            refr_record(0x002F749F, 0x0001_0000),
        )
        .expect("persistent child");
        insert_placed_child_into_cell_group(
            source,
            0x00275EDE,
            TEMPORARY_GROUP,
            refr_record(0x002F74A0, 0x0001_0000),
        )
        .expect("temporary child");

        let (name, bytes) = regen_taps::write::encode_handle(source).expect("encode source");
        let raw = conv_core::plugin::Plugin::from_bytes(name, bytes).expect("raw source");
        let mut set = rustc_hash::FxHashSet::default();
        set.insert(0x275EDE_u32);
        let map = crate::run::interior_cell_children(&raw, &set);
        let kids = map.get(&0x275EDE).expect("entry for cell");
        assert_eq!(kids.persistent, vec![0x2F749F]);
        assert_eq!(kids.temporary, vec![0x2F74A0]);

        let mut other = rustc_hash::FxHashSet::default();
        other.insert(0x00DEAD00_u32 & 0x00FF_FFFF);
        let map2 = crate::run::interior_cell_children(&raw, &other);
        assert!(
            map2.get(&0x275EDE).is_none(),
            "cell outside the set must not be collected"
        );

        let source = new_fo76_source();
        let target = new_fo4_target();
        ensure_interior_cell_and_child_group(source, interior_cell_record(0x00275EDE, "TestVault"))
            .expect("source interior cell");
        insert_placed_child_into_cell_group(
            source,
            0x00275EDE,
            PERSISTENT_GROUP,
            refr_record(0x002F749F, 0x0001_0000),
        )
        .expect("source persistent child");
        insert_placed_child_into_cell_group(
            source,
            0x00275EDE,
            TEMPORARY_GROUP,
            refr_record(0x002F74A0, 0x0001_0000),
        )
        .expect("source temporary child");

        let owned = make_run(source, target);
        run_emit(&owned, false);
        let (plugin, _) = clone_plugin_handle_state_no_py(target).expect("snapshot");
        assert!(
            cell_section_record(&plugin.root_items, 0x275EDE, PERSISTENT_GROUP, 0x2F749F).is_some(),
            "persistent REFR copied"
        );
        assert!(
            cell_section_record(&plugin.root_items, 0x275EDE, TEMPORARY_GROUP, 0x2F74A0).is_some(),
            "temporary REFR copied"
        );
        drop(owned);

        let source = new_fo76_source();
        let target = new_fo4_target();
        ensure_interior_cell_and_child_group(source, interior_cell_record(0x00275EDE, "TestVault"))
            .expect("source interior cell");
        // XEZN->LCTN must survive this phase: the later encounter-zone synthesis repoints it to the LCTN's ECZN.
        insert_placed_child_into_cell_group(
            source,
            0x00275EDE,
            TEMPORARY_GROUP,
            refr_with_xezn(0x002F74A0, 0x0001_0000, 0x0002_F800),
        )
        .expect("source xezn child");

        let owned = make_run(source, target);
        run_emit(&owned, false);
        let (plugin, _) = clone_plugin_handle_state_no_py(target).expect("snapshot");
        let child = cell_section_record(&plugin.root_items, 0x275EDE, TEMPORARY_GROUP, 0x2F74A0)
            .expect("temporary REFR copied");
        assert!(
            record_has_subrecord(child, "XEZN"),
            "XEZN preserved by normalizer for the encounter-zone synthesis repoint"
        );
        drop(owned);
    }
    #[test]
    fn projected_source_preserves_interior_bytes_and_native_text() {
        use esp_authoring_core::plugin_runtime::{
            insert_interior_cell_with_children, plugin_handle_close_native,
            plugin_handle_load_lazy_records_no_py, plugin_handle_save_preserving_identity_no_py,
            plugin_handle_store_ref,
        };

        let make_source = || {
            let source = new_fo76_source();
            let mut cell = interior_cell_record(0x900, "LocalizedInterior");
            cell.subrecords.push(sub("FULL", 17u32.to_le_bytes().to_vec()));
            insert_interior_cell_with_children(source, cell, vec![refr_record(0x901, 0x812)], vec![]).unwrap();
            plugin_handle_store_ref().lock().unwrap().get_mut(&source).unwrap().parsed.header.flags |= 0x80;
            source
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("SeventySix.esm");
        let original = make_source();
        plugin_handle_save_preserving_identity_no_py(original, path.to_str().unwrap()).unwrap();
        plugin_handle_close_native(original);

        let render = |disk: bool, release: bool| {
            let source = if disk {
                plugin_handle_load_lazy_records_no_py(path.to_str().unwrap(), "fo76", None, &[*b"REFR"]).unwrap()
            } else {
                make_source()
            };
            {
                let mut store = plugin_handle_store_ref().lock().unwrap();
                let strings = store.get_mut(&source).unwrap().strings_mut();
                strings.default_language = "de".into();
                for (lang, title) in [("en", "English Room"), ("de", "Native String Room")] {
                    strings.by_language.entry(lang.into()).or_default().insert(17, title.into());
                }
            }
            let target = new_fo4_target();
            let owned = make_run(source, target);
            crate::api::run::finish_world_translation(&owned, release).unwrap();
            assert_eq!(plugin_handle_store_ref().lock().unwrap()[&source].has_projected_source_tree(), disk && release);
            run_emit(&owned, false);
            let (_, bytes) = regen_taps::write::encode_handle(target).unwrap();
            drop(owned);
            plugin_handle_close_native(target);
            plugin_handle_close_native(source);
            bytes
        };
        let original = render(true, false);
        assert!(original.windows(b"Native String Room".len()).any(|text| text == b"Native String Room"));
        assert_eq!(render(true, true), original);
        assert_eq!(render(false, true), original);
    }

}
