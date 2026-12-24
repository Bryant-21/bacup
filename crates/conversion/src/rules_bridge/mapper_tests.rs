use super::*;
use conv_core::engine::RuleSet;
use conv_legacy_model::formkey_mapper::MapperOptions;
use esp_authoring_core::plugin_runtime::{insert_parsed_record, plugin_handle_new_native};

const CLEAR: RuleFactory = conv_rules_fo76::placed_world::CLEAR_INTERIOR_HAND_CHANGED;

struct FullMapper(Box<dyn RuleSet>);

impl RuleSet for FullMapper {
    fn run(&self, world: &mut World<'_>) -> Report { self.0.run(world) }
}

const CONTROL: RuleFactory = RuleFactory {
    name: CLEAR.name,
    build: |ctx| Ok((CLEAR.build)(ctx)?.map(|rule| Box::new(FullMapper(rule)) as Box<dyn RuleSet>)),
};

fn handles(target: u64) -> RuleHandles<'static> {
    RuleHandles {
        target, source: None, masters: &[], source_game: "fnv", target_game: "fo4",
        source_extracted_dir: None, target_extracted_dir: None, mod_path: None, whole_plugin: true,
        root_sig: None, defer_placed_child_ref_class: false, nif_assets: false, frame_power_armor: false,
        unresolved_source_refs: &[], dropped_output_object_ids: &[], target_assets: None, converted_masters: Default::default(),
    }
}

fn target() -> u64 {
    let target = plugin_handle_new_native("MapperTest.esp", Some("fo4")).unwrap();
    let cell = Rec {
        sig: *b"CELL", form_id: 0x800, flags: 0, version_control: 0, form_version: 131, version2: 0,
        subs: vec![Sub { sig: *b"DATA", data: vec![0x41, 0] }],
    };
    insert_parsed_record(target, parsed(cell)).unwrap();
    target
}

fn mapper() -> MapperState {
    MapperState::new(std::iter::empty(), MapperOptions { output_plugin_name: "MapperTest.esp".into(), ..Default::default() })
}

struct MapAndAllocate;

impl RuleSet for MapAndAllocate {
    fn run(&self, world: &mut World<'_>) -> Report {
        let source = world.from_named(&("ALIAS.ESM".into(), 1));
        let mapped = world.map_source(source).unwrap();
        assert!(matches!(mapped.local, 0x901 | 0x902));
        let mut data = Vec::new();
        for (from, to) in world.mappings() {
            data.extend(from.local.to_le_bytes());
            data.extend(to.local.to_le_bytes());
        }
        data.extend(mapped.local.to_le_bytes());
        let raw = world.allocate();
        assert_eq!(raw, 0xbfc);
        let source = world.from_named(&("__generated__".into(), 7));
        world.add_mapping(source, world.target_key(raw));
        world.add(Rec { sig: *b"MISC", form_id: raw, flags: 0, version_control: 0, form_version: 131, version2: 0,
            subs: vec![Sub { sig: *b"DATA", data }] });
        Report::default()
    }
}

#[test]
fn target_only_rule_preserves_the_following_mapper() {
    let interner = StringInterner::default();
    let mut initial = mapper();
    initial.next_object_id = 0xbff;
    initial.used_object_ids.insert(0xbff);
    initial.reserved_generated_object_ids.insert(0xbfe);
    initial.leased_object_ids.insert(0xbfd);
    for (name, local, mapped) in [("Alias.esm", 1, 0x901), ("alias.esm", 1, 0x902), ("Alias.esm", 2, 0x903)] {
        initial.source_to_target.insert(FormKey { plugin: interner.intern(name), local }, FormKey { plugin: interner.intern("MapperTest.esp"), local: mapped });
    }
    let run = |first| {
        let target = target();
        let mut mapper = initial.clone();
        let mut inputs = RuleInputs::default();
        let handles = handles(target);
        let report = run_rule_set(first, &mut inputs, &handles, &mut mapper, &interner).unwrap().unwrap();
        assert_eq!(report.total_changed(), 1);
        assert_eq!(mapper.next_object_id, initial.next_object_id);
        assert_eq!(mapper.source_to_target, initial.source_to_target);
        let next = RuleFactory { name: "test_map_and_allocate", build: |_| Ok(Some(Box::new(MapAndAllocate))) };
        run_rule_set(next, &mut inputs, &handles, &mut mapper, &interner).unwrap().unwrap();
        let bytes = regen_taps::write::encode_handle(target).unwrap().1;
        plugin_handle_store_ref().lock().unwrap().remove(&target);
        (bytes, report, mapper.source_to_target, mapper.next_object_id, mapper.used_object_ids)
    };
    assert_eq!(run(CLEAR), run(CONTROL));
}
