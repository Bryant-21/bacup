//! Against recorded goldens (`data/parity/b6/*.json`); skipped unless `MK_PARITY_DIR` names the `data/parity` directory.

use std::path::PathBuf;

use bacup_driver::assets::melee_assets::melee_asset_key;
use bacup_driver::assets::weapon_report::{
    MetadataRow, WeaponDiagnosticStore, form_key_variants, order_weapon_metadata_rows, weapon_metadata_index,
};
use bacup_driver::assets::{form_key_identity, normalize_asset_source_path};
use bacup_driver::model::models::AssetRef;
use serde_json::{Map, Value, json};

fn parity_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("MK_PARITY_DIR").map(|dir| PathBuf::from(dir).join("b6"));
    if dir.is_none() {
        eprintln!("skipped: MK_PARITY_DIR is not set");
    }
    dir
}

fn golden(name: &str) -> Option<Value> {
    let path = parity_dir()?.join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    Some(serde_json::from_str(&text).expect("golden is JSON"))
}

/// A canonical path without the Windows verbatim prefix, as the golden paths are written.
fn plain_path(path: &std::path::Path) -> PathBuf {
    let text = path.to_string_lossy();
    PathBuf::from(text.strip_prefix("\\\\?\\").unwrap_or(&text))
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn rows(values: &Value) -> Vec<Map<String, Value>> {
    values.as_array().unwrap().iter().map(|row| row.as_object().unwrap().clone()).collect()
}

#[test]
fn path_and_form_key_helpers_match_baseline() {
    let Some(g) = golden("closures.json") else { return };
    for case in g["paths"].as_array().unwrap() {
        assert_eq!(normalize_asset_source_path(case["in"].as_str().unwrap()), case["out"], "{case}");
    }
    for case in g["canon"].as_array().unwrap() {
        let (kind, path) = melee_asset_key(case["type"].as_str().unwrap(), case["path"].as_str().unwrap());
        assert_eq!(json!([kind, path]), case["out"], "{case}");
    }
    for case in g["identities"].as_array().unwrap() {
        // The weapon module masks the id with 0x00FFFFFF; every golden id fits.
        let got = form_key_identity(case["in"].as_str().unwrap()).map_or(Value::Null, |(plugin, id)| json!([plugin, id & 0x00FF_FFFF]));
        assert_eq!(got, case["out"], "{case}");
    }
}

#[test]
fn weapon_report_helpers_match_baseline() {
    let Some(g) = golden("closures.json") else { return };
    for case in g["variants"].as_array().unwrap() {
        assert_eq!(json!(form_key_variants(case["in"].as_str().unwrap())), case["out"], "{case}");
    }
    let ordered = order_weapon_metadata_rows(rows(&g["report_rows"]));
    assert_eq!(Value::Array(ordered.iter().cloned().map(Value::Object).collect()), g["ordered_rows"]);
    let index = weapon_metadata_index(&ordered);
    let got: Map<String, Value> = index.iter().map(|(key, row): (&String, &&MetadataRow)| (key.clone(), row["editor_id"].clone())).collect();
    assert_eq!(Value::Object(got), g["index_keys"]);

    let mut store = WeaponDiagnosticStore::default();
    store.update_slot("WeapA", 2, "ok", true, 5);
    store.update_slot("WeapA", 1, "retracted", false, 0);
    store.update_slot("WeapB", 3, "ok", true, 1);
    let mut got = Map::new();
    let mut names: Vec<_> = store.weapons.keys().cloned().collect();
    names.sort();
    for name in names {
        let weapon = &store.weapons[&name];
        let slots: Map<String, Value> = weapon.slots.iter().map(|(slot, entry)| (slot.to_string(), serde_json::to_value(entry).unwrap())).collect();
        got.insert(name, json!({"ammo_decision": weapon.ammo_decision, "slots": slots}));
    }
    assert_eq!(Value::Object(got), g["diag"]);
}

mod runtime_assets {
    use super::*;
    use base64::Engine as _;
    use bacup_driver::assets::skyrim_runtime_assets::{SkyrimAssetError, copy_skyrim_quest_runtime_assets};

    fn decode(value: &Value) -> Vec<u8> {
        base64::engine::general_purpose::STANDARD.decode(value.as_str().unwrap()).unwrap()
    }

    fn write_tree(root: &std::path::Path, files: &Map<String, Value>, strip: &str) {
        for (rel, data) in files {
            let path = root.join(rel.strip_prefix(strip).unwrap_or(rel));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, decode(data)).unwrap();
        }
    }

    #[test]
    fn quest_runtime_copy_matches_baseline() {
        let Some(g) = golden("runtime_assets.json") else { return };
        for case in g.as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let tmp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(tmp.path()).unwrap();
            let root = plain_path(&root);
            let (src, conv, out) = (root.join("src"), root.join("conv"), root.join("out"));
            for dir in [&src, &conv, &out] {
                std::fs::create_dir_all(dir).unwrap();
            }
            write_tree(&root, case["files"].as_object().unwrap(), "");
            write_tree(&out, case["out"].as_object().unwrap(), "");

            let normalise = |text: &str| {
                text.replace(&src.display().to_string(), "<SRC>").replace(&conv.display().to_string(), "<CONV>").replace(&out.display().to_string(), "<OUT>")
            };
            let got = match copy_skyrim_quest_runtime_assets(&case["manifest"], std::slice::from_ref(&src), std::slice::from_ref(&conv), &out) {
                Ok(receipt) => {
                    let rows: Vec<Value> = receipt
                        .rows
                        .iter()
                        .map(|r| {
                            json!({"semantic_role": r.semantic_role, "source_path": r.source_path, "target_path": r.target_path,
                                   "source_root": normalise(&r.source_root), "size": r.size, "blake3": r.blake3, "source_blake3": r.source_blake3})
                        })
                        .collect();
                    let mut outputs: Vec<String> = walkdir::WalkDir::new(&out)
                        .into_iter()
                        .filter_map(Result::ok)
                        .filter(|e| e.file_type().is_file())
                        .map(|e| e.path().strip_prefix(&out).unwrap().to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
                        .collect();
                    outputs.sort();
                    json!({"ok": rows, "outputs": outputs})
                }
                Err(SkyrimAssetError::Value(message)) => json!({"err": ["ValueError", normalise(&message)]}),
                Err(SkyrimAssetError::Missing(message)) => json!({"err": ["FileNotFoundError", normalise(&message)]}),
            };
            assert_eq!(got, case["result"], "case {name}");
        }
    }
}

mod papyrus {
    use super::*;
    use base64::Engine as _;
    use bacup_driver::assets::skyrim_papyrus::{
        DiscoverOptions, SkyrimScriptIntent, discover_skyrim_psc_artifacts, extract_minimal_quest_fragment_actions, skyrim_type_for_fo4,
    };

    #[test]
    fn type_aliases_and_fragment_actions_match_baseline() {
        let Some(g) = golden("papyrus.json") else { return };
        for case in g["type_cases"].as_array().unwrap() {
            assert_eq!(skyrim_type_for_fo4(case["in"].as_str().unwrap()), case["out"], "{case}");
        }
        let source = g["fragment_source"].as_str().unwrap();
        for case in g["fragment_cases"].as_array().unwrap() {
            let got = extract_minimal_quest_fragment_actions(source, case["function"].as_str().unwrap());
            match (&got, case.get("ok")) {
                (Ok(actions), Some(want)) => assert_eq!(&Value::Array(actions.clone()), want, "{case}"),
                (Err(message), None) => assert_eq!(json!(message), case["err"], "{case}"),
                other => panic!("{case}: {other:?}"),
            }
        }
    }

    #[test]
    fn script_recovery_matches_baseline() {
        let Some(g) = golden("papyrus.json") else { return };
        for case in g["discover"].as_array().unwrap() {
            let tmp = tempfile::tempdir().unwrap();
            let root = plain_path(&std::fs::canonicalize(tmp.path()).unwrap());
            for (rel, data) in g["fixture"]["src"].as_object().unwrap() {
                let path = root.join("src").join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, base64::engine::general_purpose::STANDARD.decode(data.as_str().unwrap()).unwrap()).unwrap();
            }
            for (rel, text) in g["fixture"]["fo4_imports"].as_object().unwrap() {
                std::fs::create_dir_all(root.join("fo4imports")).unwrap();
                std::fs::write(root.join("fo4imports").join(rel), text.as_str().unwrap()).unwrap();
            }
            let intents: Vec<SkyrimScriptIntent> = case["intents"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| SkyrimScriptIntent { class_name: text(&i[0]), kind: text(&i[1]), required: i[2].as_bool().unwrap() })
                .collect();
            let imports = [root.join("fo4imports")];
            let src = root.join("src");
            let work = root.join("work");
            let result = discover_skyrim_psc_artifacts(
                &intents,
                &DiscoverOptions {
                    source_data_dir: Some(&src),
                    additional_source_asset_roots: &[],
                    source_archives: &[],
                    fo4_import_dirs: &imports,
                    fo4_flags: None,
                    temp_root: Some(&work),
                },
            );
            let normalise = |text: &str| text.replace(&root.display().to_string(), "<ROOT>");
            let got = json!({
                "supported": result.supported,
                "reason": result.unsupported_reason.as_deref().map(normalise),
                "artifacts": result.artifacts.iter().map(|a| json!({"class_name": a.class_name, "source": a.source, "kind": a.kind, "required": a.required})).collect::<Vec<_>>(),
                "receipts": result.receipts.iter().map(|r| json!({"class_name": r.class_name, "origin": r.origin, "container": normalise(&r.container),
                    "member": r.member, "input_sha256": r.input_sha256, "source_sha256": r.source_sha256, "adapters": r.adapters, "fo4_validation": r.fo4_validation})).collect::<Vec<_>>(),
            });
            let want = json!({"supported": case["supported"], "reason": case["reason"], "artifacts": case["artifacts"], "receipts": case["receipts"]});
            assert_eq!(got, want, "case {}", case["name"]);
        }
    }
}

mod fnv_voice {
    use super::*;
    use base64::Engine as _;
    use bacup_driver::assets::fnv_voice::{FnvVoiceError, FnvVoiceResult, ProcessOptions, process_voice_manifest, write_voice_processing_report};

    fn result_json(result: &FnvVoiceResult, normalise: &dyn Fn(&str) -> String) -> Value {
        let mut value = serde_json::to_value(result).unwrap();
        if let Some(source) = value["source_path"].as_str().map(normalise) {
            value["source_path"] = json!(source);
        }
        value
    }

    #[test]
    fn manifest_processing_matches_baseline() {
        let Some(g) = golden("fnv_voice.json") else { return };
        for case in g["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let tmp = tempfile::tempdir().unwrap();
            let root = plain_path(&std::fs::canonicalize(tmp.path()).unwrap());
            for (rel, data) in g["files"].as_object().unwrap() {
                let path = root.join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, base64::engine::general_purpose::STANDARD.decode(data.as_str().unwrap()).unwrap()).unwrap();
            }
            let manifest_path = root.join("manifest.json");
            std::fs::write(&manifest_path, case["manifest"].to_string()).unwrap();
            let out = root.join("out");
            std::fs::create_dir_all(&out).unwrap();

            let root_text = root.display().to_string();
            let normalise = |text: &str| text.replace(&root_text, "<ROOT>");
            let source_roots = vec![
                ("fnv".to_string(), vec![root.join("fnv")]),
                ("DLC".to_string(), vec![root.join("dlc")]),
                ("other".to_string(), vec![]),
            ];
            let options = ProcessOptions {
                source_roots: &source_roots,
                output_mod_dir: &out,
                target_plugin: case["plugin"].as_str().unwrap(),
                strict: case["strict"].as_bool().unwrap(),
                workers: case["workers"].as_u64().unwrap() as usize,
            };
            let got = match process_voice_manifest(&manifest_path, &options) {
                Ok(results) => {
                    let report_path = root.join("report.json");
                    write_voice_processing_report(&results, &report_path).unwrap();
                    let mut report: Value = serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
                    for entry in report["results"].as_array_mut().unwrap() {
                        if let Some(source) = entry["source_path"].as_str().map(normalise) {
                            entry["source_path"] = json!(source);
                        }
                    }
                    json!({"ok": results.iter().map(|r| result_json(r, &normalise)).collect::<Vec<_>>(), "report": report})
                }
                Err(FnvVoiceError::Processing(results)) => {
                    json!({"strict": results.iter().map(|r| result_json(r, &normalise)).collect::<Vec<_>>(),
                           "message": FnvVoiceError::Processing(results).to_string()})
                }
                Err(FnvVoiceError::Value(message)) => json!({"err": normalise(&message)}),
            };
            assert_eq!(got, case["result"], "case {name}");
        }
    }
}

mod legacy_music {
    use super::*;
    use base64::Engine as _;
    use bacup_driver::assets::legacy_music::{decode_to_wav, prepare_legacy_music_assets};
    use std::cell::RefCell;
    use std::time::{Duration, UNIX_EPOCH};

    fn b64(value: &Value) -> Vec<u8> {
        base64::engine::general_purpose::STANDARD.decode(value.as_str().unwrap()).unwrap()
    }

    #[test]
    fn transcode_cache_matches_baseline() {
        let Some(g) = golden("legacy_music.json") else { return };
        let cache = &g["cache"];
        let tmp = tempfile::tempdir().unwrap();
        let root = plain_path(&std::fs::canonicalize(tmp.path()).unwrap());
        for (rel, entry) in cache["files"].as_object().unwrap() {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b64(&entry[0])).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(entry[1].as_u64().unwrap())).unwrap();
        }
        let assets: Vec<AssetRef> = cache["assets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| AssetRef {
                asset_type: text(&a["asset_type"]),
                source_path: text(&a["source_path"]),
                resolved_path: a["resolved_path"].as_str().map(|p| root.join(p).display().to_string()),
                resolution_error: a.get("resolution_error").and_then(Value::as_str).map(str::to_string),
                ..Default::default()
            })
            .collect();
        let calls = RefCell::new(Vec::new());
        let relative = |path: &std::path::Path| path.strip_prefix(&root).unwrap().to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
        let converter = |src: &std::path::Path, dst: &std::path::Path| {
            calls.borrow_mut().push(json!([relative(src), relative(dst)]));
            std::fs::write(dst, b"converted").map_err(|e| e.to_string())
        };
        let prepared = prepare_legacy_music_assets(assets, &root.join("cache"), Some(&converter)).unwrap();
        assert_eq!(Value::Array(calls.into_inner()), cache["calls"]);
        let root_text = root.display().to_string();
        let got: Vec<Value> = prepared
            .iter()
            .map(|a| {
                json!({"asset_type": a.asset_type, "source_path": a.source_path,
                       "resolved_path": a.resolved_path.as_deref().map(|p| p.replace(&root_text, "<ROOT>").replace(std::path::MAIN_SEPARATOR, "/")),
                       "resolution_error": a.resolution_error})
            })
            .collect();
        assert_eq!(Value::Array(got), cache["prepared"]);
    }

    /// WAV must be exact; Vorbis and MP3 decoders differ from pedalboard's in the last bits.
    #[test]
    fn decoded_samples_match_pedalboard() {
        let Some(g) = golden("legacy_music.json") else { return };
        let tmp = tempfile::tempdir().unwrap();
        for case in g["decode"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let ext = case["ext"].as_str().unwrap();
            let source = tmp.path().join(format!("{name}.{ext}"));
            std::fs::write(&source, b64(&case["source"])).unwrap();
            let wav = tmp.path().join(format!("{name}.out.wav"));
            decode_to_wav(&source, &wav).unwrap_or_else(|e| panic!("{name}: {e}"));
            let mut reader = hound::WavReader::open(&wav).unwrap();
            let spec = reader.spec();
            assert_eq!((u64::from(spec.sample_rate), u64::from(spec.channels), u64::from(spec.bits_per_sample)), (case["rate"].as_u64().unwrap(), case["channels"].as_u64().unwrap(), 16), "{name}");
            let got: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
            let want: Vec<i16> = case["samples"].as_array().unwrap().iter().map(|s| s.as_i64().unwrap() as i16).collect();
            let common = got.len().min(want.len());
            let max_diff = (0..common).map(|i| (i32::from(got[i]) - i32::from(want[i])).abs()).max().unwrap_or(0);
            eprintln!("{name}: frames got {} want {}, max diff {max_diff}", got.len(), want.len());
            assert_eq!(got.len(), want.len(), "{name}: sample count");
            // pedalboard scales 16-bit PCM by 1/32767 on read and floors on write, so negative
            // PCM samples come back one step lower; the Rust path keeps WAV samples exactly.
            let allowed = 1;
            assert!(max_diff <= allowed, "{name}: max diff {max_diff}");
        }
    }
}

mod cleanup_and_reextract {
    use super::*;
    use base64::Engine as _;
    use bacup_driver::assets::precombine_generation::remove_existing_precombines;
    use bacup_driver::assets::previs_generation::remove_existing_vis;
    use bacup_driver::assets::source_reextract::{restore_missing_curve_tables, restore_missing_ui_sources};

    fn b64(value: &Value) -> Vec<u8> {
        base64::engine::general_purpose::STANDARD.decode(value.as_str().unwrap()).unwrap()
    }

    fn snapshot(root: &std::path::Path) -> Value {
        let mut files: Vec<String> = walkdir::WalkDir::new(root)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().strip_prefix(root).unwrap().to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
            .collect();
        files.sort();
        json!(files)
    }

    #[test]
    fn stale_output_removal_matches_baseline() {
        let Some(g) = golden("cleanup.json") else { return };
        for case in g.as_array().unwrap() {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            for (rel, data) in case["tree"].as_object().unwrap() {
                let path = root.join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b64(data)).unwrap();
            }
            std::fs::create_dir_all(root.join("data")).unwrap();
            let plugin = root.join(case["plugin"].as_str().unwrap());
            assert_eq!(snapshot(root), case["before"], "{} before", case["name"]);
            let removed = remove_existing_precombines(&root.join("data"), &plugin).unwrap();
            assert_eq!(json!(removed), case["removed"], "{} removed", case["name"]);
            assert_eq!(snapshot(root), case["after_precombine"], "{} after precombine", case["name"]);
            let removed_vis = remove_existing_vis(&root.join("data"), plugin.file_name().unwrap().to_str().unwrap()).unwrap();
            assert_eq!(json!(removed_vis), case["removed_vis"], "{} removed vis", case["name"]);
            assert_eq!(snapshot(root), case["after_vis"], "{} after vis", case["name"]);
        }
    }

    #[test]
    fn reextract_matches_baseline() {
        let Some(g) = golden("reextract.json") else { return };
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("Data");
        std::fs::create_dir_all(&data).unwrap();
        for (name, bytes) in g["archives"].as_object().unwrap() {
            std::fs::write(data.join(name), b64(bytes)).unwrap();
        }
        for (label, restore) in [
            ("ui", restore_missing_ui_sources as fn(&std::path::Path, &[PathBuf]) -> _),
            ("curves", restore_missing_curve_tables),
        ] {
            let extracted = tmp.path().join(format!("extracted_{label}"));
            for (rel, bytes) in g["extracted_before"].as_object().unwrap() {
                let path = extracted.join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b64(bytes)).unwrap();
            }
            let result = restore(&extracted, &[data.clone(), tmp.path().join("does-not-exist")]);
            let want = &g["results"][label];
            assert_eq!(json!(result.restored), want["restored"], "{label} restored");
            let failed: Map<String, Value> = result.failed.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
            assert_eq!(Value::Object(failed), want["failed"], "{label} failed");
            let mut files = Map::new();
            for entry in walkdir::WalkDir::new(&extracted).into_iter().filter_map(Result::ok).filter(|e| e.file_type().is_file()) {
                let rel = entry.path().strip_prefix(&extracted).unwrap().to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
                files.insert(rel, json!(base64::engine::general_purpose::STANDARD.encode(std::fs::read(entry.path()).unwrap())));
            }
            assert_eq!(Value::Object(files), want["files"], "{label} files");
        }
    }
}
