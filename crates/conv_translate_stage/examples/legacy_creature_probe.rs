//! The FNV/FO3 to FO4 creature conversion on a real merged source, without a regen: the creature plan, the
//! whole-plugin translate stage (as `conversion::translate_stage` runs it), then the live creature preparation
//! (`live::prepare`, as `creature_corpus` runs it). For each chosen source CREA it prints the Ready recipe's
//! projection (race runtime, equip slots, attacks) and the record batch each recipe rebuilds, including conv_rigs'
//! closure checks. It writes the translated records (WEAP/AMMO/CSTY/...) to an unlocalized plugin for
//! `modkit esp get-record`.
//!
//! cargo run -p conv_translate_stage --release --example legacy_creature_probe -- <merged FalloutNV.esm>
//!     <extracted root> <FO4 Data> <work dir> <out dir> <creature hex>...

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use conv_core::plugin::Plugin;
use conv_rules_legacy::translate::creatures::{build, legacy, live, candidate_adapter::FnvFo3CandidateDisposition, plan};
use conv_translate::emit::Emitter;
use conv_translate::world::{RunConfig, World};
use conv_translate_stage::{LegacyCreaturePlan, Options};

fn with_form_version(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let mut at = 0;
    while at + 24 <= out.len() {
        let size = u32::from_le_bytes(out[at + 4..at + 8].try_into().unwrap()) as usize;
        if &out[at..at + 4] == b"GRUP" {
            at += 24;
            continue;
        }
        out[at + 20..at + 22].copy_from_slice(&131u16.to_le_bytes());
        at += 24 + size;
    }
    out
}

fn secs(t: std::time::Instant) -> f64 {
    t.elapsed().as_secs_f64()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [source, extracted, fo4_data, work, out_dir, creatures @ ..] = args.as_slice() else {
        panic!("usage: <merged FalloutNV.esm> <extracted root> <FO4 Data> <work dir> <out dir> <creature hex>...")
    };
    let wanted: Vec<u32> = creatures.iter().map(|c| u32::from_str_radix(c, 16).unwrap()).collect();
    let out_dir = PathBuf::from(out_dir);
    std::fs::create_dir_all(&out_dir).unwrap();
    let t = std::time::Instant::now();

    let source = Arc::new(Plugin::open(Path::new(source)).unwrap());
    let masters = ["Fallout4.esm"].iter().map(|m| Arc::new(Plugin::open(&Path::new(fo4_data).join(m)).unwrap())).collect();
    let out_name = source.name.clone();
    let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: out_name.clone(), target_localized: false };
    let mut world = World::new(config, source.clone(), false, Default::default(), Vec::new(), masters).unwrap();

    let records = plan::source_records(&world).unwrap();
    let excluded = BTreeSet::new();
    let source_root = live::legacy_namespaced_source_data_root(Path::new(extracted), conv_rules_legacy::translate::creatures::catalog::LegacyCreatureGame::Fnv);
    let legacy_sources = |world: &World| live::LegacySources {
        interner: Default::default(),
        records: Vec::new(),
        provenance: conv_rules_legacy::translate::creatures::catalog::CreatureProvenance {
            game: conv_rules_legacy::translate::creatures::catalog::LegacyCreatureGame::Fnv,
            source_plugin: world.source.name.clone(),
            precedence: 0,
        },
    };
    let mut legacy = legacy_sources(&world);
    legacy.records = records
        .iter()
        .filter(|r| build::REQUIRED_RUNTIME_DEPENDENCY_SIGNATURES.iter().any(|sig| sig.as_bytes() == r.source_sig))
        .map(|r| legacy::record(&world, r, &legacy.interner))
        .collect();
    let first = plan::plan(&world, &records, &excluded, None).unwrap();
    let evidence = live::evidence(&world, &records, &legacy, &first.registry, &source_root).unwrap();
    let routes = live::idle_routes(&evidence);
    let creature_plan = plan::plan(&world, &records, &excluded, Some(&routes)).unwrap();
    println!("plan {:.0}s: {} candidates, {} admissions, {} routes", secs(t), creature_plan.registry.winning_creatures, creature_plan.admissions.len(), routes.len());
    // PROBE_MOTION=<skeleton fragment,…>: write each matching family's motion roles, weapons and KF accounting.
    for fragment in std::env::var("PROBE_MOTION").unwrap_or_default().split(',').filter(|s| !s.is_empty()) {
        for set in evidence.motion_sets.iter().filter(|set| set.rig.skeleton_path.contains(fragment)) {
            let weapons = evidence.motion_families.iter().filter(|f| f.rig == set.rig).flat_map(|f| &f.weapon_attacks).map(|w| serde_json::json!([w.source.to_string(), w.animation.animation_type, w.embedded_weapon_node, w.equipment_index])).collect::<Vec<_>>();
            let roles = set.roles.iter().map(|r| serde_json::json!([format!("{:?}", r.role), r.candidates.iter().map(|c| c.source_kf.clone()).collect::<Vec<_>>()])).collect::<Vec<_>>();
            let contract = evidence.graph_contracts.iter().find(|c| c.rig == set.rig).map(|c| format!("{:?} {:?}", c.capability, c.required_roles));
            let dump = serde_json::json!({"rig": set.rig.skeleton_path, "contract": contract, "weapons": weapons, "roles": roles, "kf_accounting": serde_json::to_value(&set.kf_accounting).unwrap()});
            let name = set.rig.skeleton_path.replace(['/', '\\'], "_");
            std::fs::write(out_dir.join(format!("motion_{name}.json")), serde_json::to_vec_pretty(&dump).unwrap()).unwrap();
            println!("motion {}: {contract:?}, {} weapons", set.rig.skeleton_path, weapons.len());
        }
    }
    {
        use conv_rules_legacy::translate::creatures::dependencies::CreatureDependencyBlocker as B;
        let mut by_reason = std::collections::BTreeMap::<String, usize>::new();
        for c in &creature_plan.registry.candidates {
            let reasons: BTreeSet<String> = c
                .blockers
                .iter()
                .map(|b| match b {
                    B::LoweringUnavailable { signature, reason_code, source } => format!("{signature}:{reason_code} ({source})"),
                    other => format!("{other:?}").split([' ', '{', '(']).next().unwrap_or_default().to_string(),
                })
                .collect();
            for r in reasons {
                *by_reason.entry(r).or_default() += 1;
            }
        }
        println!("registry: {} ready, {} blocked", creature_plan.registry.ready_candidates, creature_plan.registry.blocked_candidates);
        let mut rows: Vec<_> = by_reason.into_iter().collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1));
        for (reason, count) in rows.iter().take(40) {
            println!("  registry blocker {count:5} {reason}");
        }
        if std::env::var_os("PROBE_PLAN_ONLY").is_some() {
            return;
        }
    }
    for w in &wanted {
        let c = creature_plan.registry.candidates.iter().find(|c| c.source.local == *w);
        println!("candidate {w:06X}: {:?}", c.map(|c| &c.blockers));
    }
    // PROBE_UNBLOCK=<hex,hex>: treat those dependency records as lowered, to reach the recipe stage past them.
    let unblock: Vec<u32> = std::env::var("PROBE_UNBLOCK").unwrap_or_default().split(',').filter(|s| !s.is_empty()).map(|s| u32::from_str_radix(s, 16).unwrap()).collect();
    let mut registry = creature_plan.registry.clone();
    for r in &registry.records {
        for reference in r.references.iter().filter(|x| unblock.contains(&x.target.local)) {
            println!("referrer {} {:06X} -> {:06X} via {:?}", r.signature, r.source.local, reference.target.local, reference.source_locators);
        }
    }
    if !unblock.is_empty() {
        use conv_rules_legacy::translate::creatures::dependencies::CreatureDependencyBlocker as B;
        for c in registry.candidates.iter_mut().filter(|c| wanted.contains(&c.source.local)) {
            c.blockers.retain(|b| !matches!(b, B::LoweringUnavailable { source, .. } if unblock.contains(&source.local)));
        }
        for r in registry.records.iter_mut().filter(|r| unblock.contains(&r.source.local)) {
            r.lowering = conv_rules_legacy::translate::creatures::dependencies::PairRecordLoweringDisposition::Ready { mechanism: "probe_unblock".into() };
        }
        registry.ready_candidates = registry.candidates.iter().filter(|c| c.blockers.is_empty()).count();
        registry.blocked_candidates = registry.candidates.len() - registry.ready_candidates;
        if let Err(conv_rules_legacy::translate::creatures::dependencies::CreatureDependencyError::HashMismatch { actual, .. }) = registry.validate() {
            registry.content_hash_blake3 = actual;
        }
        registry.validate().unwrap();
        println!("unblocked: {} ready candidates", registry.ready_candidates);
        for w in &wanted {
            let c = registry.candidates.iter().find(|c| c.source.local == *w);
            println!("candidate {w:06X} after unblock: {:?}", c.map(|c| &c.blockers));
        }
    }
    let evidence = if unblock.is_empty() { evidence } else { live::evidence(&world, &records, &legacy, &registry, &source_root).unwrap() };

    let preflight = conv_translate_stage::preflight::rows(&mut world);
    let opts = Options {
        preflight,
        whole_plugin: true,
        use_base_game_assets: true,
        legacy_creatures: Some(LegacyCreaturePlan {
            admissions: creature_plan.admissions.clone(),
            primary: creature_plan.primary.clone(),
            ancillary: creature_plan.ancillary.clone(),
            expected_candidates: creature_plan.registry.winning_creatures,
        }),
        ..Options::default()
    };
    let target = Plugin::from_records(&out_name, &["Fallout4.esm"], &[]).unwrap();
    let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(world.source.clone()));
    let mut emitter = Emitter::new("fo4", &["Fallout4.esm".to_string()], None);
    let mut ran = conv_translate_stage::run(&mut world, &opts, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
    println!("translate {:.0}s: {} warnings; {}", secs(t), ran.report.warnings.len(), ran.log.join(" | "));
    let output = out.into_output();
    let plugin = Plugin::from_records(&out_name, &["Fallout4.esm"], &output.added).unwrap();
    std::fs::write(out_dir.join("translated.esp"), with_form_version(plugin.bytes())).unwrap();
    drop(plugin);
    drop(output);
    let source_plugin = world.names.get(&world.source.name).unwrap();
    for w in &wanted {
        let key = conv_translate::site::FormKey { plugin: source_plugin, local: *w };
        println!("mapping CREA {w:06X} -> {:?}", world.mapper.get(&key).map(|k| format!("{:06X}", k.local)));
    }

    let work = PathBuf::from(work);
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    // shortcut: the regen attaches the PEX its FNV scripting + compile phases produce (run::fnv_creature_scripts);
    // the probe attaches a property-less VMAD naming the class those phases generate (FNV_FO3_S_<local>), so the
    // count reflects everything but script property binding.
    let stub_script = |source: conv_legacy_model::ids::FormKey, _target: conv_legacy_model::ids::FormKey| {
        let plugin = legacy.interner.resolve(source.plugin).map(|p| p.to_string()).unwrap_or_default();
        let payload = serde_json::json!({"Version": 6, "Object Format": 2, "Scripts": [{"ScriptName": format!("FNV_FO3_S_{:06X}", source.local), "Flags": 0, "Properties": []}]});
        let target_vmad = esp_authoring_core::plugin_runtime::build_vmad_bytes_from_payload(&payload, &["Fallout4.esm".to_string()], &out_name)
            .ok_or_else(|| conv_core::error::ConversionError::InvalidData("probe: stub VMAD failed".into()))?;
        Ok(conv_rigs::CreatureNpcScriptAttachment {
            source_script: conv_rigs::CreatureSourceRecordReference {
                source_identity: conv_rigs::SourceCreatureIdentity { namespace: "fnv".into(), plugin, local_form_id: source.local },
                signature: "SCPT".into(),
            },
            target_vmad,
            dependencies: Vec::new(),
            target_masters: vec!["Fallout4.esm".to_string()],
        })
    };
    let prepared = live::prepare(&world, &mut ran.state, &records, &legacy, &registry, &evidence, &source_root, Path::new(fo4_data), &work, &stub_script, "B21_").unwrap();
    let registry = &prepared.prepared;
    println!("prepare {:.0}s: {} ready, {} accounted, {} blocked", secs(t), registry.ready_count, registry.accounted_count, registry.blocked_count);
    {
        let mut by_reason = std::collections::BTreeMap::<String, usize>::new();
        for c in &registry.candidates {
            if let FnvFo3CandidateDisposition::Blocked { reasons, .. } = &c.disposition {
                let codes: BTreeSet<String> = reasons
                    .iter()
                    .map(|r| {
                        let v = serde_json::to_value(r).unwrap();
                        let detail = v.get("detail").and_then(|d| d.as_str()).map(str::to_string).unwrap_or_else(|| v.get("reason_code").map(|c| c.to_string()).unwrap_or_default());
                        format!("{}: {}", v["code"].as_str().unwrap_or_default(), detail.chars().take(220).collect::<String>())
                    })
                    .collect();
                for code in codes {
                    *by_reason.entry(code).or_default() += 1;
                }
            }
        }
        let blocked: Vec<_> = registry.candidates.iter().filter(|c| matches!(c.disposition, FnvFo3CandidateDisposition::Blocked { .. }))
            .map(|c| serde_json::json!({"source": c.source.to_string(), "family": c.family_id, "disposition": serde_json::to_value(&c.disposition).unwrap()})).collect();
        std::fs::write(out_dir.join("blocked.json"), serde_json::to_vec_pretty(&blocked).unwrap()).unwrap();
        let mut rows: Vec<_> = by_reason.into_iter().collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1));
        for (reason, count) in rows.iter().take(60) {
            println!("  prepare blocker {count:5} {reason}");
        }
    }

    let interner = &legacy.interner;
    // PROBE_FAMILIES=<fragment,…>: also dump the first Ready candidate whose family id contains each fragment.
    let mut wanted = wanted.clone();
    for fragment in std::env::var("PROBE_FAMILIES").unwrap_or_default().split(',').filter(|s| !s.is_empty()) {
        let ready = registry.candidates.iter().find(|c| c.family_id.contains(fragment) && matches!(c.disposition, FnvFo3CandidateDisposition::Ready { .. }));
        println!("family {fragment}: {}", ready.map_or("no Ready candidate".to_string(), |c| c.source.to_string()));
        wanted.extend(ready.map(|c| c.source.local));
    }
    for w in &wanted {
        let tag = format!("{w:06x}");
        let Some(candidate) = registry.candidates.iter().find(|c| live::candidate_source_key(c).to_ascii_lowercase().contains(&tag)) else {
            println!("== {w:06X}: no candidate");
            continue;
        };
        let FnvFo3CandidateDisposition::Ready { recipe, additional_branches, .. } = &candidate.disposition else {
            println!("== {w:06X}: not ready: {}", serde_json::to_string(&candidate.disposition).unwrap());
            continue;
        };
        if let FnvFo3CandidateDisposition::Ready { closure, converted_artifacts, .. } = &candidate.disposition {
            let size = |value: serde_json::Value| value.to_string().len() / 1024;
            println!("   sizes KiB {w:06X}: branches {} rig {} graph {} projection {} field_receipts {} actor_actions {} runtime_models {} closure {} artifacts {}",
                additional_branches.len(), size(serde_json::to_value(&recipe.rig).unwrap()), size(serde_json::to_value(&recipe.graph).unwrap()),
                size(serde_json::to_value(&recipe.projection).unwrap()), size(serde_json::to_value(&recipe.field_receipts).unwrap()),
                size(serde_json::to_value(&recipe.actor_action_records).unwrap()), size(serde_json::to_value(&recipe.runtime_model_closure).unwrap()),
                size(serde_json::to_value(closure).unwrap()), size(serde_json::to_value(converted_artifacts).unwrap()));
        }
        let mut text = String::new();
        for recipe in std::iter::once(recipe).chain(additional_branches.iter().map(|b| &b.recipe)) {
            let skeleton = &recipe.rig.visual_skeleton_nif;
            text.push_str(&format!("== bridge: family {} RACE skeleton {skeleton}\n", candidate.family_id));
            std::fs::write(out_dir.join(format!("{tag}_projection.json")), serde_json::to_vec_pretty(&recipe.projection).unwrap()).unwrap();
            match recipe.rebuild_record_family_batch(interner) {
                Ok(batch) => {
                    for closure in &batch.closures {
                        text.push_str(&format!("== family {} required {:?}\n", batch.family_id, closure.required_target_records));
                        for record in &closure.closure.records {
                            text.push_str(&legacy::render_record(record, interner));
                        }
                    }
                }
                Err(error) => text.push_str(&format!("REBUILD FAILED: {error}\n")),
            }
        }
        std::fs::write(out_dir.join(format!("{tag}_records.txt")), &text).unwrap();
        println!("== {w:06X}: ready, {} bytes of records -> {tag}_records.txt", text.len());
    }
    println!("done {:.0}s", secs(t));
}
