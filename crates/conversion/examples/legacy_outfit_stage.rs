//! Convert a few armour NIFs + their materials and textures the way a regen does, without a regen. FNV/FO3 run the real
//! `convert_gamebryo_nifs` phase; Skyrim runs `convert_nif_file` with the `convert_nifs_v2` options; textures go through `convert_textures_v2`.
//!
//! cargo run -p conversion_native --example legacy_outfit_stage -- --game fnv --source extracted/fnv \
//!     --fo4 extracted/fo4 --mod <out mod root> --ns B21_AB_Outfits/fnv armor/x/outfitm.nif [1p:clothes/y/1stperson.nif]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use conversion_native::game::Game;
use conversion_native::phase::gamebryo_nifs::ConvertGamebryoNifsPhase;
use conversion_native::phase::textures_v2::ConvertTexturesV2Phase;
use conversion_native::phase::{Phase, PhaseCtx, PhaseEvent};
use conversion_native::run::{RunConfig, RunError, RunParams, create_run};
use conversion_native::sinks::{LooseSink, SinkSet, TerrainSidecarSink};
use nif_core_native::convert_file::{ConvertFileOptions, convert_nif_file};
use nif_core_native::model::{NifFile, NifValue};

fn arg(args: &[String], name: &str) -> String {
    let at = args.iter().position(|a| a == name).unwrap_or_else(|| panic!("missing {name}"));
    args[at + 1].clone()
}

fn texture_paths(nif: &Path, data: &Path, out: &mut Vec<String>) {
    let nif = NifFile::load(nif.to_path_buf()).unwrap();
    for block in &nif.blocks {
        if let Some(NifValue::Array(values)) = block.get_field("Textures") {
            out.extend(values.iter().filter_map(|v| match v {
                NifValue::String(s) if !s.is_empty() => Some(s.clone()),
                _ => None,
            }));
        }
        if block.type_name == "BSLightingShaderProperty"
            && let Some(NifValue::String(name)) = block.get_field("Name")
            && name.to_ascii_lowercase().ends_with(".bgsm")
        {
            let bytes = std::fs::read(data.join(name.replace('\\', "/"))).unwrap_or_default();
            if let Ok(material) = materials_native::bgsm::parse(&bytes) {
                println!(
                    "  bgsm {name}: skin_tint={} facegen={} diffuse={} alpha_test={} two_sided={}",
                    material.SkinTint, material.Facegen, material.DiffuseTexture, material.header.alpha_test, material.header.two_sided
                );
                for t in [
                    Some(&material.DiffuseTexture),
                    Some(&material.NormalTexture),
                    Some(&material.SmoothSpecTexture),
                    Some(&material.GreyscaleTexture),
                    material.GlowTexture.as_ref(),
                    material.EnvmapTexture.as_ref(),
                ]
                .into_iter()
                .flatten()
                {
                    let t = t.trim_end_matches('\0');
                    if !t.is_empty() {
                        out.push(t.to_string());
                    }
                }
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let game = arg(&args, "--game");
    let source = PathBuf::from(arg(&args, "--source"));
    let fo4 = PathBuf::from(arg(&args, "--fo4"));
    let mod_path = PathBuf::from(arg(&args, "--mod"));
    let ns = arg(&args, "--ns");
    let maps = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/embedded/translation_maps");
    let skeleton = fo4.join("meshes/actors/character/characterassets/skeleton.nif");
    let first_skeleton = fo4.join("meshes/actors/character/_1stperson/characterassets/skeleton.nif");
    let skip = ["--game", "--source", "--fo4", "--mod", "--ns"];
    let nifs: Vec<String> = args
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(i, a)| !skip.contains(&a.as_str()) && !skip.contains(&args[i - 1].as_str()))
        .map(|(_, a)| a.clone())
        .collect();
    let data = mod_path.join("data");
    let mut outputs = Vec::new();
    let source_game = match game.as_str() {
        "fnv" => Game::Fnv,
        "fo3" => Game::Fo3,
        "skyrimse" => Game::SkyrimSe,
        other => panic!("game {other}"),
    };

    let owned = create_run(RunParams {
        source: source_game,
        target: Game::Fo4,
        source_handle_id: 9999,
        target_handle_id: 9998,
        master_handle_ids: vec![],
        config: RunConfig { output_plugin_name: "B21_AB_Outfits.esp".into(), ..Default::default() },
    })
    .unwrap();
    let sink = Arc::new(SinkSet {
        ba2: None,
        loose: LooseSink { enabled: true, mod_root: mod_path.clone() },
        terrain: TerrainSidecarSink::default(),
    });
    owned
        .with(|run| -> Result<(), RunError> {
            run.output_sink = Some(Arc::clone(&sink));
            Ok(())
        })
        .unwrap();
    let cancel = AtomicBool::new(false);

    let out_rel = |rel: &str, first: bool| {
        let rel = rel.trim_start_matches("1p:");
        format!("Meshes/{ns}/{}{rel}", if first { "FirstPerson/" } else { "" })
    };
    if game == "skyrimse" {
        for nif in &nifs {
            let first = nif.starts_with("1p:");
            let rel = nif.trim_start_matches("1p:");
            let dst = data.join(out_rel(nif, first));
            let options = ConvertFileOptions {
                translation_maps_dir: Some(maps.clone()),
                target_skeleton: Some(if first { first_skeleton.clone() } else { skeleton.clone() }),
                source_material_dir: Some(source.clone()),
                ..Default::default()
            };
            let report = convert_nif_file(&source.join("meshes").join(rel), &dst, "skyrimse", "fo4", Some(&data.join("Materials")), &options).unwrap();
            println!("{rel}: supported={} skinned={} errors={:?} warnings={:?}", report.supported, report.shapes_skinned, report.errors, report.warnings);
            for change in &report.changes {
                println!("  {change}");
            }
            outputs.push(dst);
        }
    } else {
        // One skeleton per phase run: pass only 1p: entries for a first-person run.
        let first = nifs.iter().all(|n| n.starts_with("1p:"));
        let entries: Vec<_> = nifs
            .iter()
            .map(|rel| rel.trim_start_matches("1p:"))
            .map(|rel| {
                serde_json::json!({
                    "source_path": format!("Meshes/{rel}"),
                    "resolved_path": source.join("meshes").join(rel).to_string_lossy(),
                    "output_subpath": out_rel(rel, first),
                })
            })
            .collect();
        let params = serde_json::json!({
            "nif_paths": entries,
            "material_out_rel": format!("materials/{ns}"),
            "translation_maps_dir": maps.to_string_lossy(),
            "target_skeleton": if first { &first_skeleton } else { &skeleton }.to_string_lossy(),
            // FNV/FO3 first-person models are cut from the 3rd-person outfit (`<stem>_1stPerson.nif`).
            "emit_first_person": !first,
            "morph_weight_cap": 0.5,
        });
        let report = owned
            .with(|run| {
                let mut ctx = PhaseCtx {
                    run,
                    mod_path: &mod_path,
                    source_extracted_dir: &source,
                    target_extracted_dir: Some(&fo4),
                    target_data_dir: None,
                    params: &params,
                    cancel: &cancel,
                };
                ConvertGamebryoNifsPhase.run(&mut ctx).map_err(|e| RunError::InvalidConfig(e.to_string()))
            })
            .unwrap();
        println!("gamebryo nifs: written={} failed={}", report.assets_written, report.items_failed);
        outputs.extend(nifs.iter().map(|rel| data.join(out_rel(rel, first))));
    }

    let mut textures = Vec::new();
    for nif in &outputs {
        texture_paths(nif, &data, &mut textures);
    }
    // The MSWP alternate textures (<mod>/debug/legacy_material_swaps.json, applied by the NIF phase).
    let swaps: Vec<nif_core_native::material_swaps::MaterialSwap> =
        std::fs::read(mod_path.join(conversion_native::phase::gamebryo_nifs::LEGACY_MATERIAL_SWAPS_FILE))
            .map(|bytes| serde_json::from_slice(&bytes).unwrap())
            .unwrap_or_default();
    for swap in swaps {
        println!("mswp {} [{}]: {} -> {}", swap.model, swap.shape, swap.original, swap.replacement);
        textures.extend([swap.diffuse, swap.normal]);
    }
    let mut textures: Vec<String> = textures
        .into_iter()
        .map(|t| {
            let t = t.replace('/', "\\");
            if t.to_ascii_lowercase().starts_with("textures\\") { t } else { format!("textures\\{t}") }
        })
        .collect();
    textures.sort_by_key(|t| t.to_ascii_lowercase());
    textures.dedup_by_key(|t| t.to_ascii_lowercase());
    println!("textures: {textures:#?}");
    let params = serde_json::json!({
        "textures": textures,
        "source_extracted": source.to_string_lossy(),
        "use_gpu": false,
    });
    let report = owned
        .with(|run| {
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_path,
                source_extracted_dir: &source,
                target_extracted_dir: Some(&fo4),
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ConvertTexturesV2Phase.run(&mut ctx).map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();
    println!("textures: written={} failed={} warnings={}", report.assets_written, report.items_failed, report.warnings);
    while let Ok(event) = owned.events.try_recv() {
        if let PhaseEvent::Log { level, message, .. } = event {
            println!("[{level:?}] {message}");
        }
    }
}
