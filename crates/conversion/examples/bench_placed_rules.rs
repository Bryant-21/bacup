use std::time::Instant;

use conversion_native::rules_bridge::{RuleHandles, RuleInputs, run_rule_set};
use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
use conv_legacy_model::sym::StringInterner;
use esp_authoring_core::plugin_runtime::{plugin_handle_load_no_py, plugin_handle_save_no_py};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(args.len(), 3, "<input.esm> <new-output.esm> <full|filtered>");
    assert!(!std::path::Path::new(&args[1]).exists(), "output must be new");
    assert!(matches!(args[2].as_str(), "full" | "filtered"));
    let started = Instant::now();
    let target = plugin_handle_load_no_py(&args[0], Some("fo4"), None, None, true).unwrap();
    let handles = RuleHandles {
        target, source: None, masters: &[], source_game: "fo76", target_game: "fo4",
        source_extracted_dir: None, target_extracted_dir: None, mod_path: None, whole_plugin: true,
        root_sig: None, defer_placed_child_ref_class: false, nif_assets: false, frame_power_armor: false, unresolved_source_refs: &[],
        dropped_output_object_ids: &[], target_assets: None, converted_masters: Default::default(),
    };
    let mut mapper = MapperState::new([], MapperOptions {
        output_plugin_name: std::path::Path::new(&args[0]).file_name().unwrap().to_string_lossy().into_owned(),
        ..Default::default()
    });
    let interner = StringInterner::default();
    let mut inputs = RuleInputs::default();
    eprintln!("load_seconds={:.3}", started.elapsed().as_secs_f64());
    let started = Instant::now();
    for mut factory in [conv_world::loc_ref_types::FACTORY, conv_world::material_swaps::FACTORY] {
        if args[2] == "full" { factory.name = "full_reference"; }
        let report = run_rule_set(factory, &mut inputs, &handles, &mut mapper, &interner).unwrap().unwrap();
        assert!(report.error().is_none());
        eprintln!("{report:?}");
        inputs.target_changed();
    }
    eprintln!("rule_seconds={:.3}", started.elapsed().as_secs_f64());
    drop(inputs);
    plugin_handle_save_no_py(target, &args[1]).unwrap();
}
