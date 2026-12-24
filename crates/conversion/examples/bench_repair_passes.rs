use std::time::Instant;

use conversion_native::fixups::FixupConfig;
use conversion_native::session::open_session;
use conv_legacy_model::sym::StringInterner;
use esp_authoring_core::plugin_runtime::{
    ensure_core_section, ensure_form_id_paths_section, plugin_handle_load_index_no_py,
    plugin_handle_load_no_py, plugin_handle_save_no_py, plugin_handle_store_ref,
};

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(args.len(), 3, "<plugin> <master directory> <output plugin>");
    assert_ne!(std::path::Path::new(&args[0]), std::path::Path::new(&args[2]));
    let mut timings = Vec::new();
    let mut time = |name: &str, started: Instant| {
        let seconds = started.elapsed().as_secs_f64();
        eprintln!("[bench] {name} {seconds:.3}s");
        timings.push((name.to_string(), seconds));
    };
    let started = Instant::now();
    let target = plugin_handle_load_no_py(&args[0], Some("fo4"), None, None, true).unwrap();
    let masters = open_session(target, None).unwrap().target_masters().to_vec();
    let mut config = FixupConfig::default();
    for master in masters {
        let path = std::path::Path::new(&args[1]).join(master);
        config.target_master_handle_ids.push(
            plugin_handle_load_index_no_py(path.to_str().unwrap(), Some("fo4"), None, None)
                .unwrap(),
        );
    }
    time("load", started);

    {
        let mut store = plugin_handle_store_ref().lock().unwrap();
        let slot = store.get_mut(&target).unwrap();
        let started = Instant::now();
        ensure_core_section(slot);
        time("core_section_build", started);
        let started = Instant::now();
        ensure_form_id_paths_section(slot);
        time("form_id_paths_build", started);
        slot.invalidate_sections();
    }

    let interner = StringInterner::new();
    let mut session = open_session(target, None).unwrap();

    // The legendary_perks shape: every add is followed by a target read.
    let started = Instant::now();
    let schema = session.schema().unwrap();
    config.target_schema = Some(std::sync::Arc::clone(&schema));
    let own = interner.intern(
        std::path::Path::new(&args[0]).file_name().unwrap().to_str().unwrap(),
    );
    let adds: u32 = std::env::var("BENCH_ADDS").ok().and_then(|v| v.parse().ok()).unwrap_or(200);
    for index in 0..adds {
        use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
        use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
        let fk = FormKey { plugin: own, local: 0x00F0_0000 + index };
        let mut global = Record::new(SigCode(*b"GLOB"), fk);
        let eid = interner.intern(&format!("B21_BenchGlobal{index}"));
        global.eid = Some(eid);
        global.fields.push(FieldEntry { sig: SubrecordSig(*b"EDID"), value: FieldValue::String(eid) });
        session.add_record(global, &schema, &interner).unwrap();
        session.record_decoded(&fk, &schema, &interner).unwrap();
    }
    time("add_then_read", started);
    drop(session);
    let started = Instant::now();
    plugin_handle_save_no_py(target, &args[2]).unwrap();
    time("save", started);
}
