use std::path::{Path, PathBuf};

use conversion_native::phase::{DispatchParams, run_phase};
use conversion_native::run::{OwnedPluginHandle, RunConfig, RunParams, create_run};
use conversion_native::game::Game;
use serde_json::{Value, json};

fn record(signature: &str, form: u32, fields: &[(&str, Vec<u8>)], version: u16) -> Vec<u8> {
    let body: Vec<u8> = fields
        .iter()
        .flat_map(|(tag, data)| {
            let mut field = tag.as_bytes().to_vec();
            field.extend((data.len() as u16).to_le_bytes());
            field.extend(data);
            field
        })
        .collect();
    let mut out = signature.as_bytes().to_vec();
    for value in [body.len() as u32, 0, form, 0] {
        out.extend(value.to_le_bytes());
    }
    out.extend(version.to_le_bytes());
    out.extend(0_u16.to_le_bytes());
    out.extend(body);
    out
}

fn plugin(path: &Path, rows: &[(&str, u32, Vec<(&str, Vec<u8>)>)], version: u16) {
    let mut hedr = 1.0_f32.to_le_bytes().to_vec();
    hedr.extend((rows.len() as u32).to_le_bytes());
    hedr.extend(0x1000_u32.to_le_bytes());
    let mut bytes = record("TES4", 0, &[("HEDR", hedr)], version);
    for (sig, form, fields) in rows {
        let encoded = record(sig, *form, fields, version);
        bytes.extend(b"GRUP");
        bytes.extend((24 + encoded.len() as u32).to_le_bytes());
        bytes.extend(sig.as_bytes());
        bytes.extend([0; 12]);
        bytes.extend(encoded);
    }
    std::fs::write(path, bytes).unwrap();
}

fn qsta(source: bool) -> (&'static str, Vec<u8>) {
    let mut data = 0_i32.to_le_bytes().to_vec();
    if source {
        data.extend(0_u16.to_le_bytes());
        data.extend(0_u32.to_le_bytes());
        data.extend(1800_u32.to_le_bytes());
    } else {
        data.extend([0; 8]);
    }
    ("QSTA", data)
}

fn condition(run_on: u32, reference: u32, data_id: u32) -> (&'static str, Vec<u8>) {
    let mut data = vec![0_u8; 4];
    data.extend(1.0_f32.to_le_bytes());
    data.extend(74_u16.to_le_bytes());
    data.extend([0; 2]);
    for value in [0, 0, run_on, reference, data_id] {
        data.extend(value.to_le_bytes());
    }
    ("CTDA", data)
}

fn run_on_data(source_condition: (&'static str, Vec<u8>), output_condition: (&'static str, Vec<u8>)) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let (source, output) = (dir.path().join("Source.esm"), dir.path().join("Output.esm"));
    let quest = |condition: (&'static str, Vec<u8>), is_source| {
        vec![
            ("EDID", b"B21_AreaQuest\0".to_vec()),
            ("QOBJ", 10_u16.to_le_bytes().to_vec()),
            qsta(is_source),
            condition,
        ]
    };
    let glob = || vec![("EDID", b"B21_Radius\0".to_vec()), ("FNAM", b"f".to_vec()), ("FLTV", 0_f32.to_le_bytes().to_vec())];
    plugin(&source, &[("QUST", 0x800, quest(source_condition, true)), ("GLOB", 0x801, glob())], 209);
    plugin(&output, &[("QUST", 0x900, quest(output_condition, false)), ("GLOB", 0x901, glob())], 131);
    let source_handle = OwnedPluginHandle::load(&source, "fo76", None).unwrap();
    let output_handle = OwnedPluginHandle::load(&output, "fo4", None).unwrap();
    let run = create_run(RunParams {
        source: Game::Fo76,
        target: Game::Fo4,
        source_handle_id: source_handle.id(),
        target_handle_id: output_handle.id(),
        master_handle_ids: Vec::new(),
        config: RunConfig { output_plugin_name: "Output.esm".into(), ..RunConfig::default() },
    })
    .unwrap();
    run_phase(
        &run,
        conversion_native::phase::PhaseId::EmitObjectiveAreas,
        DispatchParams {
            mod_path: dir.path().to_path_buf(),
            source_extracted_dir: PathBuf::new(),
            target_extracted_dir: None,
            target_data_dir: None,
            params: json!({"match_existing": true}),
        },
    )
    .unwrap();
    let path = dir.path().join("F4SE/Plugins/B21_TalesFromAppalachia/ObjectiveAreas/Output.esm.json");
    let document: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(document["skipped"], json!([]));
    document["areas"][0]["conditions"][0]["run_on_data"].clone()
}

#[test]
fn condition_run_on_quest_alias_uses_alias_index() {
    let target = condition(5, 0, 1);
    assert_eq!(run_on_data(target.clone(), target), json!({"kind": "number", "value": 1}));
}
