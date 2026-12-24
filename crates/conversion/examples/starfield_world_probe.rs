//! What `starfield:fo4` worlds take from their biome, on real data and without a regen: translates the merged source
//! (without its placed content) to `<work>/translated/Starfield.esm`, converts the named worlds' terrain into it as
//! `<work>/terrain/Starfield.esm`, and prints each world's biome, climate, weathers, ground textures and grass. The baked
//! textures stay in `<work>/textures`.
//!
//! cargo run -p conversion_native --release --example starfield_world_probe -- <merged Starfield.esm>
//!     <Starfield Data> <FO4 Data> <work dir> <world EditorID>...

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use conv_core::plugin::{Plugin, Rec};
use conv_rules_starfield::biomes::Biomes;
use conv_translate::emit::Emitter;
use conv_translate::world::{RunConfig, World};
use conversion_native::phase::{DispatchParams, PhaseId};
use esp_authoring_core::plugin_runtime::{plugin_handle_load_no_py, plugin_handle_save_no_py};
use terrain_native::btd::BtdFile;

const PLUGIN: &str = "Starfield.esm";
const LEFT_OUT: [&[u8; 4]; 16] =
    [b"REFR", b"ACHR", b"CELL", b"QUST", b"INFO", b"DIAL", b"SCEN", b"PACK", b"NPC_", b"WEAP", b"ARMO", b"ARMA", b"OMOD", b"COBJ", b"PKIN", b"TERM"];

fn editor_id(rec: &Rec) -> String {
    String::from_utf8_lossy(rec.first(b"EDID").unwrap_or_default()).trim_end_matches('\0').to_owned()
}

fn name(plugin: &Plugin, id: u32) -> String {
    plugin.read(id).map_or_else(|| format!("{id:06X}?"), |r| editor_id(&r))
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn translate(source: &Arc<Plugin>, fo4_data: &Path, out_path: &Path) {
    let masters = vec![Arc::new(Plugin::open(&fo4_data.join("Fallout4.esm")).unwrap())];
    let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: PLUGIN.into(), target_localized: false };
    let mut world = World::new(config, source.clone(), false, Default::default(), Vec::new(), masters).unwrap();
    let preflight = conv_translate_stage::preflight::rows(&mut world);
    let options = conv_translate_stage::Options { preflight, exclude: LEFT_OUT.map(|s| *s).to_vec(), use_base_game_assets: true, ..Default::default() };
    let target = Plugin::from_records(PLUGIN, &["Fallout4.esm"], &[]).unwrap();
    let mut out = conv_core::world::World::new(target, world.masters.clone(), Some(world.source.clone()));
    let mut emitter = Emitter::new("fo4", &["Fallout4.esm".into()], None);
    conv_translate_stage::run(&mut world, &options, &mut out, &mut emitter, &mut |_, _, _| {}).unwrap();
    let mut added = out.into_output().added;
    added.sort_by_key(|r| (r.sig, r.form_id));
    let plugin = Plugin::from_records(PLUGIN, &["Fallout4.esm"], &added).unwrap();
    std::fs::write(out_path, plugin.bytes()).unwrap();
}

fn convert_terrain(source: &Path, starfield_data: &Path, root: &Path, work: &Path, worlds: &[&String]) {
    let load = |path: &Path, game| plugin_handle_load_no_py(path.to_str().unwrap(), Some(game), None, None, true).unwrap();
    let target = load(&work.join("translated").join(PLUGIN), "fo4");
    let owned = conversion_native::run::create_run(conversion_native::run::RunParams {
        source: conversion_native::game::Game::Starfield,
        target: conversion_native::game::Game::Fo4,
        source_handle_id: load(source, "starfield"),
        target_handle_id: target,
        master_handle_ids: vec![],
        config: conversion_native::run::RunConfig { output_plugin_name: PLUGIN.into(), conversion_workers: Some(4), ..Default::default() },
    })
    .unwrap();
    let mapper = conv_legacy_model::formkey_mapper::MapperOptions { output_plugin_name: PLUGIN.into(), ..Default::default() };
    owned.run.lock().unwrap().mapper_state = Some(conv_legacy_model::formkey_mapper::MapperState::new([], mapper));
    let worldspaces: Vec<_> = worlds
        .iter()
        .map(|world| {
            serde_json::json!({
                "source_game": "starfield", "target_game": "fo4", "fo76_data_dir": starfield_data, "source_extracted_dir": root,
                "btd_path": root.join(format!("terrain/{}.btd", world.to_lowercase())), "output_authoring_dir": work.join("yaml"), "plugin_name": PLUGIN,
                "worldspace_editor_id": world, "resample_mode": "lanczos", "emit_textures": true, "write_materials": false, "convert_grass_assets": false,
                "source_textures_dir": work.join("textures"), "debug_output_dir": work.join("debug").join(world),
            })
        })
        .collect();
    let dispatch = DispatchParams {
        mod_path: work.to_path_buf(),
        source_extracted_dir: root.to_path_buf(),
        target_extracted_dir: None,
        target_data_dir: None,
        params: serde_json::json!({ "worldspaces": worldspaces }),
    };
    conversion_native::api::run::run_phase(&owned, PhaseId::ConvertTerrain, dispatch).unwrap();
    plugin_handle_save_no_py(target, work.join("terrain").join(PLUGIN).to_str().unwrap()).unwrap();
}

fn average(path: &str) -> [u64; 3] {
    let image = directxtex_native::read_dds_rgba_image(Path::new(path)).unwrap();
    std::array::from_fn(|c| image.rgba.chunks_exact(4).map(|p| u64::from(p[c])).sum::<u64>() / (image.rgba.len() as u64 / 4))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [source_path, starfield_data, fo4_data, work, worlds @ ..] = args.as_slice() else {
        panic!("usage: <merged Starfield.esm> <Starfield Data> <FO4 Data> <work dir> <world EditorID>...")
    };
    let (source_path, starfield_data, work) = (Path::new(source_path), Path::new(starfield_data), PathBuf::from(work));
    let root = work.join("source");
    for dir in ["source", "translated", "terrain"] {
        std::fs::create_dir_all(work.join(dir)).unwrap();
    }
    let mut archives: Vec<PathBuf> = std::fs::read_dir(starfield_data).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "ba2")).collect();
    archives.sort();
    let _mount = source_vfs::mount(&root, Arc::new(bsarchive_native::source_vfs::ArchiveSource::open(&archives).unwrap()));

    let source = Arc::new(Plugin::open(source_path).unwrap());
    translate(&source, Path::new(fo4_data), &work.join("translated").join(PLUGIN));
    let translated = Plugin::open(&work.join("translated").join(PLUGIN)).unwrap();

    let biomes = Biomes::read(&source);
    let mut layers: BTreeSet<u32> = BTreeSet::new();
    let mut before: BTreeSet<u32> = BTreeSet::new();
    let mut grassy: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut by_biome: BTreeMap<String, u32> = BTreeMap::new();
    let mut found = Vec::new();
    for world in source.form_ids(b"WRLD").iter().filter_map(|&id| source.read(id)) {
        let editor_id = editor_id(&world);
        let Ok(btd) = BtdFile::open(root.join(format!("terrain/{}.btd", editor_id.to_lowercase())).to_str().unwrap()) else { continue };
        *by_biome.entry(biomes.of_world(&world).map_or_else(String::new, |b| name(&source, b))).or_default() += 1;
        let ground = biomes.ground(&world);
        for ltex in (0..btd.header().ltex_count).filter_map(|i| btd.land_texture_form_id(i)) {
            let layer = ground.layers.get(&ltex).copied().unwrap_or(ltex);
            before.insert(ltex);
            layers.insert(layer);
            grassy.extend(ground.covers.get(&layer).map(|cover| (layer, *cover)));
        }
        if let Some(wanted) = worlds.iter().find(|w| w.eq_ignore_ascii_case(&editor_id)) {
            found.push((wanted, world));
        }
    }
    println!("{} worlds with terrain; texture sets: {} before, {} after; {} (layer, ground cover) pairs", by_biome.values().sum::<u32>(), before.len(), layers.len(), grassy.len());
    println!("worlds per biome: {by_biome:?}");

    convert_terrain(source_path, starfield_data, &root, &work, &found.iter().map(|(name, _)| *name).collect::<Vec<_>>());
    for (world, rec) in &found {
        let out = translated.form_ids(b"WRLD").iter().filter_map(|&id| translated.read(id)).find(|r| editor_id(r).eq_ignore_ascii_case(world)).unwrap();
        println!("\n{world}: biome {}", biomes.of_world(rec).map_or_else(String::new, |b| name(&source, b)));
        if let Some(climate) = out.first(b"CNAM").and_then(|d| translated.read(u32_at(d, 0))) {
            let weathers: Vec<String> = climate.first(b"WLST").unwrap_or_default().chunks_exact(12).map(|r| format!("{} {}%", name(&translated, u32_at(r, 0)), u32_at(r, 4))).collect();
            println!("  climate {}: {}", editor_id(&climate), weathers.join(", "));
        }
        let read = |file: &str| -> serde_json::Value { serde_json::from_slice(&std::fs::read(work.join("debug").join(world).join(file)).unwrap()).unwrap() };
        let timing = read("terrain_timing.json");
        println!("  layers with ground cover {}, without {}", timing["ground_cover_layers"], timing["no_ground_cover_layers"]);
        for bundle in read("texture_manifest.json")["textures"].as_array().unwrap() {
            let diffuse = bundle["diffuse_path"].as_str().unwrap();
            println!("  {} average {:?} cover {} grass {} {diffuse}", bundle["source_ltex_editor_id"], average(diffuse), bundle["source_gcvr_editor_id"], bundle["grass"].as_array().unwrap().len());
        }
    }
}
