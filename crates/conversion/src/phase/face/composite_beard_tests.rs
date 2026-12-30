use super::*;
use crate::game::Game;
use crate::run::{OwnedPluginHandle, RunConfig, RunError, RunParams, create_run};
use conv_core::plugin::{Plugin, Rec, Sub};
use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
use nif_core_native::model::{NifBlock, NifFile, NifValue};

const PLUGIN: &str = "FaceBeardProbe.esp";
const CASES: &[(u32, &[u32])] = &[
    (0x0568DF, &[0x0B22C0, 0x09F921]),
    (0x056905, &[0x0B22BD, 0x0B22C0, 0x066FCE]),
    (0x0CA98B, &[0x066FD4, 0x0BCBED, 0x09F922]),
    (0x0568DD, &[0x066FD1]),
    (0x030A17, &[0x09F921]),
];

fn topology(shape: &NifBlock) -> (i64, Vec<[i64; 3]>) {
    let Some(NifValue::Array(triangles)) = shape.get_field("Triangles") else { panic!("shape has no triangles") };
    let triangles = triangles.iter().map(|triangle| {
        let NifValue::Struct(indices) = triangle else { panic!("invalid triangle") };
        ["v1", "v2", "v3"].map(|key| indices[key].as_i64())
    }).collect();
    (shape.get_field("Num Vertices").unwrap().as_i64(), triangles)
}

fn shapes(nif: &NifFile) -> impl Iterator<Item = &NifBlock> {
    nif.blocks.iter().filter(|block| matches!(block.type_name.as_str(), "BSTriShape" | "BSSubIndexTriShape"))
}

/// Runs the face phase for the people `ids` of `esm`, whose FO4 records the plugin at `path` holds under the same object ids. Its files land next to it.
#[allow(clippy::too_many_arguments)]
fn convert_faces(game: Game, source: &OwnedPluginHandle, esm: &Path, extracted: &Path, path: &Path, ids: &[u32], mut params: JsonValue, masters: Vec<u64>) -> PhaseReport {
    let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
    let (esm_name, plugin, out) = (name(esm), name(path), path.parent().unwrap());
    let target = OwnedPluginHandle::load(path, "fo4", None).unwrap();
    let run = create_run(RunParams {
        source: game, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(), master_handle_ids: masters,
        config: RunConfig { output_plugin_name: plugin.clone(), conversion_workers: Some(4), ..Default::default() },
    }).unwrap();
    let src = extracted.join(game.as_str());
    let dst = extracted.join("fo4");
    params["npc_form_keys"] = ids.iter().map(|id| format!("{esm_name}:{id:06X}")).collect::<Vec<_>>().into();
    params["output_plugin_name"] = plugin.as_str().into();
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/phase/resources/face");
    for profile in ["male", "female", "ghoul_male", "ghoul_female", "child_male", "child_female"] {
        params[format!("correspondence_path_{profile}")] =
            resources.join(format!("fnv_to_fo4_correspondence_{profile}.npz")).to_string_lossy().as_ref().into();
    }
    let report = run.with(|run| -> Result<_, RunError> {
        let mut mapper = MapperState::new([], MapperOptions {
            output_plugin_name: plugin.clone(), generated_object_id_floor: 0xE00000, ..MapperOptions::default()
        });
        for &id in ids {
            let key = |plugin, local| FormKey { plugin: run.interner.intern(plugin), local };
            mapper.source_to_target.insert(key(&esm_name, id), key(&plugin, id));
            let npc = |handle, file: &str, schema| read_record(handle, &format!("{file}:{id:06X}"), schema, &run.interner).unwrap();
            let race = extract_rnam_form_key(&npc(target.id(), &plugin, &run.schema_target));
            mapper.source_to_target.insert(
                extract_rnam_form_key(&npc(source.id(), &esm_name, &run.schema_source)).unwrap(),
                race.unwrap_or(key("Fallout4.esm", FO4_HUMAN_RACE_LOCAL)),
            );
        }
        run.mapper_state = Some(mapper);
        let mut ctx = PhaseCtx { run, mod_path: out, source_extracted_dir: &src, target_extracted_dir: Some(&dst),
            target_data_dir: None, params: &params, cancel: &std::sync::atomic::AtomicBool::new(false) };
        ConvertFacePhase.run(&mut ctx).map_err(|e| RunError::InvalidConfig(e.to_string()))
    }).unwrap();
    esp_authoring_core::plugin_runtime::plugin_handle_save_no_py(target.id(), &path.to_string_lossy()).unwrap();
    report
}

/// The face step for the people a job file names, for pictures, game tests and sizes: `{"game", "esm", "fo4_esm", "plugin", "npcs": [hex object ids], "params"}`.
#[test]
#[ignore = "runs the job file B21_FACE_JOB on the games' files (B21_EXTRACTED)"]
fn a_face_job_converts_its_people() {
    let job: JsonValue = serde_json::from_slice(&std::fs::read(std::env::var_os("B21_FACE_JOB").expect("set B21_FACE_JOB")).unwrap()).unwrap();
    let extracted = PathBuf::from(std::env::var_os("B21_EXTRACTED").expect("set B21_EXTRACTED"));
    let text = |key: &str| job[key].as_str().unwrap_or_else(|| panic!("no {key} in the job"));
    let ids: Vec<_> = job["npcs"].as_array().unwrap().iter().map(|id| u32::from_str_radix(id.as_str().unwrap(), 16).unwrap()).collect();
    let game = Game::from_str(text("game")).unwrap();
    let source = OwnedPluginHandle::load_index(Path::new(text("esm")), game.as_str()).unwrap();
    let fo4 = OwnedPluginHandle::load_index(Path::new(text("fo4_esm")), "fo4").unwrap();
    let started = Instant::now();
    let report = convert_faces(game, &source, Path::new(text("esm")), &extracted, Path::new(text("plugin")), &ids, job["params"].clone(), vec![fo4.id()]);
    eprintln!("{} people in {:.1} s: {} changed, {} dropped, {} warnings", ids.len(), started.elapsed().as_secs_f64(), report.records_changed, report.records_dropped, report.warnings);
}

#[test]
#[ignore = "uses official FalloutNV.esm and extracted FNV/FO4 assets (B21_FNV_ESM, B21_EXTRACTED)"]
fn fnv_composite_beards_survive_face_phase_and_plugin_reload() {
    let esm = PathBuf::from(std::env::var_os("B21_FNV_ESM").expect("set B21_FNV_ESM"));
    let extracted = PathBuf::from(std::env::var_os("B21_EXTRACTED").expect("set B21_EXTRACTED"));
    let temp = tempfile::Builder::new().prefix("fnv-composite-beards-").tempdir().unwrap();
    let out = if std::env::var_os("B21_KEEP_FACE_PROBE").is_some() { temp.keep() } else { temp.path().to_owned() };
    eprintln!("FNV face probe: {}", out.display());
    let mut ids: Vec<_> = CASES.iter().map(|(id, _)| *id).collect();
    if let Ok(extra) = std::env::var("B21_FNV_FACE_EXTRA_NPCS") {
        ids.extend(extra.split(',').filter(|s| !s.is_empty()).map(|s| u32::from_str_radix(s.trim(), 16).unwrap()));
    }
    ids.sort_unstable();
    ids.dedup();
    let seed: Vec<_> = ids.iter().map(|id| Rec {
        sig: *b"NPC_", form_id: 0x01000000 | *id, flags: 0, version_control: 0, form_version: 131, version2: 0,
        subs: vec![Sub { sig: *b"EDID", data: format!("FaceProbe{id:06X}\0").into_bytes() }],
    }).collect();
    let path = out.join(PLUGIN);
    std::fs::write(&path, Plugin::from_records(PLUGIN, &["Fallout4.esm"], &seed).unwrap().bytes()).unwrap();
    let source = OwnedPluginHandle::load_index(&esm, "fnv").unwrap();
    let report = convert_faces(Game::Fnv, &source, &esm, &extracted, &path, &ids, serde_json::json!({}), vec![]);
    let saved = OwnedPluginHandle::load(&path, "fo4", None).unwrap();
    assert_eq!((report.records_changed, report.records_dropped, report.warnings), (ids.len() as u32, 0, 0));
    let interner = StringInterner::new();
    let fo4 = conv_legacy_model::schema::AuthoringSchema::for_game("fo4").unwrap();
    let fnv = conv_legacy_model::schema::AuthoringSchema::for_game("fnv").unwrap();
    for &(npc_id, leaves) in CASES {
        let composite = match npc_id {
            0x0568DF => Some((0x0BCBFC, leaves)),
            0x056905 => Some((0x0BCC01, leaves)),
            0x0CA98B => Some((0x0BCBFD, &leaves[1..])),
            _ => None,
        };
        if let Some((parent, nested)) = composite {
            let authored = read_record(source.id(), &format!("FalloutNV.esm:{parent:06X}"), &fnv, &interner).unwrap();
            let children = authored.fields.iter().filter_map(|entry| match entry.value {
                FieldValue::FormKey(key) if entry.sig.0 == *b"HNAM" => Some(key.local),
                _ => None,
            }).collect::<Vec<_>>();
            assert_eq!(children, nested);
        }
        let fk = |local| format!("{PLUGIN}:{local:06X}");
        let npc = read_record(saved.id(), &fk(npc_id), &fo4, &interner).unwrap();
        let face = NifFile::load(out.join("data").join(facegeom_relpath(PLUGIN, &format!("{npc_id:08X}")))).unwrap();
        let mut actual = Vec::new();
        let mut slots = Vec::new();
        for part in extract_pnam_refs(&npc, &interner).into_iter().filter(|part| part.plugin.eq_ignore_ascii_case(PLUGIN)) {
            let record = read_record(saved.id(), &format!("{PLUGIN}:{}", part.object_id), &fo4, &interner).unwrap();
            let model = field_strings(&record, "MODL", &interner).next().unwrap().replace('\\', "/");
            if !model.to_ascii_lowercase().contains("/headparts/") { continue; }
            let kind = skyrim_head_part_type(&record).unwrap();
            slots.push(kind);
            if !matches!(kind, 0 | 4) { continue; }
            let eid = interner.resolve(record.eid.unwrap()).unwrap();
            let nif = NifFile::load(out.join("data/Meshes").join(&model)).unwrap();
            let shape = shapes(&nif).find(|shape| shape.get_field("Name") == Some(&NifValue::String(eid.to_owned()))).unwrap();
            let diffuse = match npc_id {
                0x0568DF => Some("beardthin.dds"),
                0x030A17 => Some("beardlincoln.dds"),
                _ => None,
            };
            if let Some(expected) = diffuse {
                let Some(NifValue::Array(slots)) = nif.blocks.iter().find(|b| b.type_name == "BSShaderTextureSet")
                    .and_then(|b| b.get_field("Textures")) else { panic!("missing texture set in {model}") };
                let Some(NifValue::String(path)) = slots.first() else { panic!("missing diffuse in {model}") };
                assert_eq!(path.rsplit(['/', '\\']).next().unwrap().to_ascii_lowercase(), expected, "{npc_id:06X} {model}");
            }
            let mut baked = shapes(&face).filter(|s| s.get_field("Name") == shape.get_field("Name"));
            assert_eq!(topology(baked.next().unwrap()), topology(shape), "{npc_id:06X} {model}");
            assert!(baked.next().is_none(), "duplicated FaceGeom shape {eid}");
            actual.push(topology(shape));
        }
        assert!(slots.contains(&3) && slots.contains(&6), "{npc_id:06X} lost hair or brows: {slots:?}");
        assert_eq!(slots.iter().filter(|&&k| k == 4).count(), 1, "{npc_id:06X}");
        assert_eq!(actual.len(), leaves.len(), "{npc_id:06X}: {slots:?}");
        for (component, &leaf) in actual.iter().zip(leaves) {
            let record = read_record(source.id(), &format!("FalloutNV.esm:{leaf:06X}"), &fnv, &interner).unwrap();
            let model = field_strings(&record, "MODL", &interner).next().unwrap().replace('\\', "/");
            let mut authored = NifFile::load(extracted.join("fnv/Meshes").join(&model)).unwrap();
            assert!(nif_core_native::convert_file::prepare_legacy_face_part_for_fo4(&mut authored) > 0);
            assert_eq!(component, &topology(shapes(&authored).next().unwrap()), "{npc_id:06X} leaf {leaf:06X}, {model}");
        }
    }
}
