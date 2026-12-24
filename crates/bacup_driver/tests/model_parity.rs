//! Replays the recorded model goldens (`$MK_PARITY_DIR/b1/*.json`).

use std::collections::BTreeSet;
use std::path::PathBuf;

use bacup_driver::PairId;
use bacup_driver::model::{
    family_map, models, omod_property_codec as omod, source_pairs as sp, tales_config as tc, translations as tr,
    upgrade_manifest as um, yaml_helpers as yh,
};
use serde_json::{Value, json};

mod retired_convert;

fn golden(name: &str) -> Option<Value> {
    let Some(dir) = std::env::var_os("MK_PARITY_DIR") else {
        eprintln!("MK_PARITY_DIR not set; skipping {name}");
        return None;
    };
    let path = PathBuf::from(dir).join("b1").join(name);
    Some(retired_convert::stripped(serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))).unwrap()))
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect()
}

fn set(value: &Value) -> BTreeSet<String> {
    strings(value).into_iter().collect()
}

fn opt(value: &Value) -> Option<&str> {
    value.as_str()
}

#[test]
fn family_map() {
    let Some(cases) = golden("family_map.json") else { return };
    for case in cases.as_array().unwrap() {
        let plan = family_map::resolve_upgrade_plan(&set(&case["families"])).unwrap();
        assert_eq!(serde_json::to_value(&plan.phases).unwrap(), case["phases"], "{}", case["families"]);
        assert_eq!(plan.regen_terrain, case["regen_terrain"], "{}", case["families"]);
        assert_eq!(plan.full_build, case["full_build"]);
        assert_eq!(plan.force_regen, case["force_regen"]);
        let mut labels: Vec<String> = plan.swap_labels.iter().map(|s| s.to_string()).collect();
        labels.sort();
        assert_eq!(labels, strings(&case["swap_labels"]), "{}", case["families"]);
    }
}

#[test]
fn yaml_helpers() {
    let Some(g) = golden("yaml_helpers.json") else { return };
    for case in g["to_ref"].as_array().unwrap() {
        let got = yh::to_ref(case["in"].as_str().unwrap()).unwrap_or(Value::Null);
        assert_eq!(got, case["out"], "{}", case["in"]);
    }
    for case in g["from_ref"].as_array().unwrap() {
        let got = yh::from_ref(&case["in"]).map_or(Value::Null, Value::String);
        assert_eq!(got, case["out"], "{}", case["in"]);
    }
    for case in g["set_field"].as_array().unwrap() {
        let mut record = case["record"].clone();
        yh::set_field(&mut record, case["label"].as_str().unwrap(), case["value"].clone(), opt(&case["before"])).unwrap();
        assert_eq!(record, case["out"]);
    }
    let record = json!({"fields": [{"KWDA": "A"}, {"EDID": "T"}, {"KWDA": "B"}, 5]});
    let all: Vec<Value> = yh::field_all(&record, "KWDA").into_iter().cloned().collect();
    assert_eq!(Value::Array(all), g["field_all"]);
    let record = json!({"fields": [{"A": 1, "B": 2}, 3, {"C": 4}]});
    let pairs: Vec<Value> = yh::iter_fields(&record).map(|(k, v)| json!([k, v])).collect();
    assert_eq!(Value::Array(pairs), g["iter_fields"]);
}

#[test]
fn translations() {
    let Some(g) = golden("translations.json") else { return };
    let td = tempfile::tempdir().unwrap();
    let data = td.path().join("B21_Output").join("data");
    let lines = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let legacy = data.join(tr::LEGACY_TRANSLATIONS);
    tr::write_table(&legacy, &lines(&["$OtherUI\tKeep", "$Owned\tOld", "$Dup\tA", "$Dup\tB"]), "\r\n").unwrap();
    let target = tr::translation_path(&data, "en");
    tr::write_table(&target, &lines(&["$AlreadyMoved\tKeep", "$Owned\tNewer"]), "\r\n").unwrap();
    let first = tr::merge_ui_translations(
        &data,
        &lines(&["$ITEM STATS\tITEM STATS", "$Owned\tMine", "$Owned\tMine2"]),
    )
    .unwrap();
    let after_first = std::fs::read(&target).unwrap();
    let second = tr::merge_ui_translations(&data, &lines(&["$ITEM STATS\tITEM STATS"])).unwrap();
    let s = &g["scenario"];
    assert_eq!(json!([first.0, first.1]), s["first"]);
    assert_eq!(json!([second.0, second.1]), s["second"]);
    assert_eq!(!legacy.exists(), s["legacy_gone"]);
    assert_eq!(hex(&after_first), s["bytes_hex"].as_str().unwrap());
    assert_eq!(hex(&std::fs::read(&target).unwrap()), s["after_second_hex"].as_str().unwrap());
    assert_eq!(tr::read_table(&target).unwrap(), strings(&s["lines"]));

    let acc = td.path().join("pk/F4SE/Plugins/B21_TalesFromAppalachia_en.txt");
    tr::write_table(&acc, &lines(&["$Keep\tme"]), "\r\n").unwrap();
    let de = acc.with_file_name("B21_TalesFromAppalachia_de.txt");
    tr::write_table(&de, &lines(&["$FromFO76\tBehalten"]), "\r\n").unwrap();
    let result = tr::merge_packaged(&acc).unwrap();
    let p = &g["packaged"];
    assert_eq!(json!([result.0, result.1]), p["result"]);
    let mut names: Vec<_> = std::fs::read_dir(acc.parent().unwrap()).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    for path in names {
        let name = path.file_name().unwrap().to_str().unwrap();
        assert_eq!(sha256_hex(&std::fs::read(&path).unwrap()), p["files"][name].as_str().unwrap(), "{name}");
    }
    assert_eq!(json!(tr::packaged_overlay_languages()), p["overlay_languages"]);
    for (language, count) in p["line_counts"].as_object().unwrap() {
        assert_eq!(tr::packaged_tales_lines(language).unwrap().len() as u64, count.as_u64().unwrap(), "{language}");
    }

    let inputs: [(&str, Vec<u8>); 4] = [
        ("utf8", "$A\tb\r\n$C\td\n".as_bytes().to_vec()),
        ("sig", b"\xef\xbb\xbf$A\tb\n".to_vec()),
        ("u16be", [&[0xfe, 0xff][..], &"$A\tb\n".encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<_>>()].concat()),
        ("u16le", [&[0xff, 0xfe][..], &"$A\tb\r\n\r\n$Z\ty\n".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>()].concat()),
    ];
    for (name, raw) in inputs {
        let path = td.path().join(format!("{name}.txt"));
        std::fs::write(&path, raw).unwrap();
        assert_eq!(tr::read_table(&path).unwrap(), strings(&g["decode"][name]), "{name}");
    }
    let merged = tr::merge_lines(&lines(&["a\t1", "b\t2", "c\t3"]), &lines(&["b\tX", "d\t4", "b\tY"]));
    assert_eq!(merged, strings(&g["merge_lines"]));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Minimal SHA-256 so the test needs no extra dependency.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend(((data.len() as u64) * 8).to_be_bytes());
    for block in message.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for (slot, add) in h.iter_mut().zip(v) {
            *slot = slot.wrapping_add(add);
        }
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

#[test]
fn tales_config() {
    let Some(g) = golden("tales_config.json") else { return };
    // The golden predates the TOML config: only the format-independent parts apply.
    let schema = tc::load_schema();
    let ids: Vec<String> = schema.settings().map(|s| s.id()).collect();
    assert_eq!(ids, strings(&g["schema"]["ids"]));
    for (query, expected) in g["search"].as_object().unwrap() {
        let mut got: Vec<String> = schema
            .pages
            .iter()
            .flat_map(|p| p.groups.iter().map(move |gr| (p, gr)))
            .flat_map(|(p, gr)| gr.settings.iter().map(move |s| (p, gr, s)))
            .filter(|(p, gr, s)| tc::matches_search(p, gr, s, query))
            .map(|(_, _, s)| s.id())
            .collect();
        got.sort();
        assert_eq!(got, strings(expected), "query {query:?}");
    }
    for case in g["numbers"].as_array().unwrap() {
        let got = tc::format_number(case["value"].as_f64().unwrap(), case["step"].as_f64().unwrap());
        assert_eq!(got, case["out"].as_str().unwrap(), "{case}");
    }
    for case in g["keys"].as_array().unwrap() {
        assert_eq!(u64::from(tc::key_code(case["in"].as_str().unwrap())), case["out"].as_u64().unwrap(), "{case}");
    }
    for case in g["colors"].as_array().unwrap() {
        assert_eq!(u64::from(tc::parse_color(case["in"].as_str().unwrap())), case["out"].as_u64().unwrap(), "{case}");
    }
}

fn version_json(v: &um::UpgradeVersion) -> Value {
    json!({
        "id": v.id,
        "families_by_conversion": v.families_by_conversion,
        "force_regen_by_conversion": v.force_regen_by_conversion,
        "notes_by_conversion": v.notes_by_conversion,
    })
}

#[test]
fn upgrade_manifest() {
    let Some(g) = golden("upgrade_manifest.json") else { return };
    let manifest = um::bundled_upgrade_manifest().unwrap();
    assert_eq!(manifest.current, g["current"].as_str().unwrap());
    let versions: Vec<Value> = manifest.versions.iter().map(version_json).collect();
    assert_eq!(Value::Array(versions), g["versions"]);
    assert_eq!(serde_json::to_value(&manifest.known_issues_by_conversion).unwrap(), g["known_issues"]);
    for case in g["resolve"].as_array().unwrap() {
        let (conv, from, to) = (case["conv"].as_str().unwrap(), opt(&case["from"]), case["to"].as_str().unwrap());
        match um::resolve_family_union(&manifest, from, to, conv) {
            Ok(union) => assert_eq!(union, set(&case["union"]), "{case}"),
            Err(_) => assert!(case.get("union_error").is_some(), "{case}"),
        }
        match um::requires_forced_regen(&manifest, from, to, conv) {
            Ok(forced) => assert_eq!(forced, case["forced"].as_bool().unwrap(), "{case}"),
            Err(_) => assert!(case.get("forced_error").is_some(), "{case}"),
        }
    }
}

#[test]
fn omod_property_codec() {
    let Some(g) = golden("omod.json") else { return };
    let form_type = |name: &str| g["form_types"][name].as_u64().unwrap() as u32;
    for (table, form) in [("Weapon", "WEAP"), ("Armor", "ARMO"), ("Armor", "ARMA"), ("NPC", "NPC_"), ("Actor", "NPC_")] {
        for entry in g["tables"][table].as_array().unwrap() {
            let (id, name) = (entry[0].as_u64().unwrap() as u16, entry[1].as_str().unwrap());
            assert_eq!(omod::property_name_to_id(form_type(form), name).unwrap(), id);
            assert_eq!(omod::property_id_to_name(form_type(form), id).unwrap(), name);
        }
    }
    for case in g["encode"].as_array().unwrap() {
        let kw = &case["kw"];
        let to_value = |v: &Value| match v {
            Value::Bool(b) => omod::Value::Bool(*b),
            Value::Number(n) if n.is_i64() => omod::Value::Int(n.as_i64().unwrap()),
            other => omod::Value::Float(other.as_f64().unwrap()),
        };
        let value2 = kw.get("value2").map_or(omod::Value::Int(0), to_value);
        let function_type = kw.get("function_type").map_or(0, |v| v.as_u64().unwrap() as u32);
        let ft = form_type(case["ft"].as_str().unwrap());
        let result = omod::encode_property(
            ft,
            case["name"].as_str().unwrap(),
            case["vt"].as_u64().unwrap() as u32,
            to_value(&case["val"]),
            value2,
            function_type,
        );
        if case.get("error").is_some() {
            assert!(result.is_err(), "{case}");
            continue;
        }
        let encoded = result.unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_eq!(serde_json::to_value(&encoded).unwrap(), case["out"], "{case}");
        let (name, vt, v1, v2) = omod::decode_property(ft, &encoded).unwrap();
        let decoded = &case["decoded"];
        assert_eq!((name, u64::from(vt)), (decoded[0].as_str().unwrap(), decoded[1].as_u64().unwrap()));
        let as_json = |v: omod::Value| match v {
            omod::Value::Bool(b) => json!(b),
            omod::Value::Int(i) => json!(i),
            omod::Value::Float(f) => json!(f),
        };
        assert_eq!(as_json(v1), decoded[2], "{case}");
        assert_eq!(as_json(v2), decoded[3], "{case}");
    }
}

fn strs(value: &[&str]) -> Value {
    json!(value)
}

/// Signatures the goldens fence for starfield:fo4 but the pair converts.
const STARFIELD_UNFENCED: &[&str] = &["DIAL", "DLBR", "INFO", "PACK", "PERK", "QUST", "SCEN", "SMBN", "SMEN", "SMQN"];

/// The goldens' combined FNV+FO3 pair, which is split into `fnv:fo4` and `fo3:fo4`.
const BASELINE_LEGACY_FALLOUT_PAIR: &str = concat!("fnvfo3", ":fo4");

fn golden_pairs(key: &str) -> Vec<PairId> {
    if key == BASELINE_LEGACY_FALLOUT_PAIR { vec![PairId::FnvFo4, PairId::Fo3Fo4] } else { vec![key.parse().unwrap()] }
}

/// The golden's fence for `id`, without the released signatures.
fn fenced(id: PairId, sigs: &Value) -> Value {
    let kept = sigs.as_array().unwrap().iter().filter(|s| id != PairId::StarfieldFo4 || !STARFIELD_UNFENCED.contains(&s.as_str().unwrap_or("")));
    Value::Array(kept.cloned().collect())
}

#[test]
fn source_pairs() {
    let Some(g) = golden("source_pairs.json") else { return };
    for (id, want) in g["pairs"].as_object().unwrap() {
        // Listed delta: the combined pair split into fnv:fo4 and fo3:fo4 (identities, plugins, policies all
        // changed); `source_pairs::legacy_fallout_pairs_are_independent` pins the new shape.
        if id == BASELINE_LEGACY_FALLOUT_PAIR {
            continue;
        }
        let pair = sp::get_pair(id.parse().unwrap());
        assert_eq!(pair.source_game, want["source_game"].as_str().unwrap());
        assert_eq!(pair.target_game, want["target_game"].as_str().unwrap());
        // Listed delta: fo4:starfield merges the six DLC masters after Fallout4.esm; the goldens loaded Fallout4.esm only.
        if id == "fo4:starfield" {
            assert_eq!(pair.source_plugins.first(), want["source_plugins"][0].as_str().as_ref());
        } else {
            assert_eq!(strs(pair.source_plugins), want["source_plugins"]);
        }
        // Listed delta: starfield:fo4 whitelists the optional DLC masters (merged behind `starfield_dlc`), skyrimse:fo4 the
        // four free Creations (merged when present); the goldens had none.
        if id != "starfield:fo4" && id != "skyrimse:fo4" {
            assert_eq!(strs(pair.optional_source_plugins), want["optional_source_plugins"]);
        }
        assert_eq!(pair.output_mod_name, want["output_mod_name"].as_str().unwrap());
        assert_eq!(pair.output_plugin_name(), want["output_plugin_name"].as_str().unwrap());
        assert_eq!(pair.source_extracted_env, want["source_extracted_env"].as_str().unwrap());
        assert_eq!(pair.source_data_env, want["source_data_env"].as_str().unwrap());
        assert_eq!(pair.source_dir_env, want["source_dir_env"].as_str().unwrap());
        assert_eq!(pair.engine, want["engine"].as_str().unwrap());
        match &pair.merge {
            None => assert!(want["merge"].is_null()),
            Some(m) => {
                let w = &want["merge"];
                assert_eq!(m.output_name, w["output_name"].as_str().unwrap());
            }
        }
        let corpus = pair.creature_corpus_policy.as_ref().map(|p| {
            json!({"policy_id": p.policy_id, "pair_id": p.pair_id, "source_games": p.source_games,
                   "source_plugins": p.source_plugins, "execution_mode": p.execution_mode, "debug_dir": p.debug_dir})
        });
        assert_eq!(corpus.unwrap_or(Value::Null), want["mvp_creature_corpus_policy"]);
    }
    for (pair, sigs) in g["fences"].as_object().unwrap() {
        for id in golden_pairs(pair) {
            // FNV and Skyrim convert full plugins, so they have no exclusion fence.
            if id.is_legacy_fallout() || id == PairId::SkyrimSeFo4 {
                assert!(sp::pair_exclude_signatures(id).is_none());
                continue;
            }
            let mut got: Vec<&str> = sp::pair_exclude_signatures(id).unwrap().to_vec();
            got.sort_unstable();
            assert_eq!(strs(&got), fenced(id, sigs), "{pair}");
        }
    }
    for (pair, sigs) in g["required"].as_object().unwrap() {
        for id in golden_pairs(pair) {
            // FNV and FO3 convert their quests, dialogue and scenes; the goldens gated them.
            if id.is_legacy_fallout() {
                assert!(sp::required_exclude_signatures(id).is_empty());
                continue;
            }
            let got: Vec<&str> = sp::required_exclude_signatures(id).into_iter().collect();
            assert_eq!(strs(&got), fenced(id, sigs), "{pair}");
        }
    }

    for case in g["payloads"].as_array().unwrap() {
        // Listed delta: the split pairs' policies name one game each (see the pairs loop).
        if case["pair"] == BASELINE_LEGACY_FALLOUT_PAIR {
            continue;
        }
        let pair: PairId = case["pair"].as_str().unwrap().parse().unwrap();
        // Skyrim always runs its policies (the goldens' "full" fence); every other pair never does (the "empty" fence).
        let fence = if pair == PairId::SkyrimSeFo4 { "full" } else { "empty" };
        let case =
            g["payloads"].as_array().unwrap().iter().find(|c| c["pair"] == case["pair"] && c["fence"] == fence).unwrap();
        let ctx = format!("{case:.80}");
        assert_eq!(
            sp::creature_corpus_policy_payload(pair).unwrap().map(|p| serde_json::to_value(p).unwrap()).unwrap_or(Value::Null),
            case["corpus"],
            "{ctx}"
        );
    }
}

#[test]
fn models() {
    let Some(g) = golden("models.json") else { return };
    assert_eq!(serde_json::to_value(models::PhaseSelection::default()).unwrap(), g["phase_defaults"]);
    let options = serde_json::to_value(models::PluginPortOptions::default()).unwrap();
    for (key, want) in g["options_defaults"].as_object().unwrap() {
        if want.as_str() == Some("frozenset()") {
            continue;
        }
        assert_eq!(options[key], *want, "{key}");
    }

    let summary = models::ConversionSummary {
        nifs_total: 12,
        nifs_converted: 10,
        nifs_failed: 2,
        textures_total: 8,
        textures_converted: 7,
        textures_failed: 1,
        audio_total: 3,
        audio_copied: 2,
        havok_base_game_skipped: 4,
        ..Default::default()
    };
    let cov = |name: &str, arch: &str, total, converted, pct, status: &str| models::CreatureCoverage {
        target_name: name.into(),
        archetype: arch.into(),
        clips_total: total,
        clips_converted: converted,
        role_coverage_pct: pct,
        status: status.into(),
    };
    let coverages = [
        cov("Zed", "b", 3, 2, 66.666, "partial"),
        cov("Alpha", "a", 4, 4, 100.0, "ok"),
        cov("Beta", "a", 5, 1, 12.25, "low"),
        cov("Gamma", "c", 1, 0, 0.0, "none"),
        cov("Delta", "c", 8, 7, 87.5, "ok"),
        cov("Eps", "c", 40, 1, 2.5, "x"),
    ];
    let typed = |kind, record_type: &str, field: &str, source: Value, target: Value| models::ConversionDecision {
        kind,
        record_type: record_type.into(),
        field: field.into(),
        reason: "r".into(),
        source_value: source,
        target_value: target,
    };
    let dict: serde_json::Map<String, Value> =
        serde_json::from_value(json!({"kind": "unmapped_drop", "record_type": "WEAP", "field": "DNAM.Unknown"})).unwrap();
    let skip: serde_json::Map<String, Value> =
        serde_json::from_value(json!({"kind": "skip_records", "message": "x"})).unwrap();
    let decisions = [
        typed(models::ConversionDecisionKind::UnmappedDrop, "MISC", "DATA.Unknown", Value::Null, Value::Null),
        typed(models::ConversionDecisionKind::ExplicitDrop, "ARMO", "X", json!({"a": 1}), json!([1, 2])),
    ];
    let mut coverage_decisions = vec![models::CoverageDecision::from_dict(&skip), models::CoverageDecision::from_dict(&dict)];
    coverage_decisions.extend(decisions.iter().map(models::CoverageDecision::from));
    let translated = [("WEAP".to_owned(), 3), ("ARMO".to_owned(), 1)].into_iter().collect();
    let skipped = [("NAVM".to_owned(), 9)].into_iter().collect();
    let full = models::render_coverage_report(&models::CoverageReport {
        decisions: &coverage_decisions,
        translated_counts: &translated,
        skipped_counts: &skipped,
        failed_nifs: &["a.nif".to_owned()],
        failed_textures: &[],
        failed_bgsms: &["z.bgsm".to_owned()],
        creature_coverages: &coverages,
        asset_summary: Some(&summary),
        condition_findings: &[],
    });
    assert_eq!(full, g["reports"]["full"].as_str().unwrap());
    let empty = Default::default();
    let bare = models::render_coverage_report(&models::CoverageReport {
        decisions: &[],
        translated_counts: &empty,
        skipped_counts: &empty,
        failed_nifs: &[],
        failed_textures: &[],
        failed_bgsms: &[],
        creature_coverages: &[],
        asset_summary: None,
        condition_findings: &[],
    });
    assert_eq!(bare, g["reports"]["bare"].as_str().unwrap());
    assert_eq!(serde_json::to_value(&decisions[1]).unwrap(), g["decision_dict"][1]);
}
