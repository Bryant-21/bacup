//! Time the FO76 texture stage on real textures and hash its outputs, without building the crate's test binary.
//!
//! cargo run -p conversion_native --release --example texture_stage -- <extracted dir> <list.txt> <out dir> <workers> [native]
//! `list.txt` holds paths relative to `<extracted dir>/fo76`, one per line; `native` runs the native-copy stage instead of the converting one.
//! Writes `<out dir>/data` and `<out dir>/tree.tsv` (path, blake3), so two builds' outputs compare byte for byte.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use conversion_native::run::AssetJobCore;
use conversion_native::texture_engine::{TextureEngineParams, TextureEntryIn, run_texture_engine};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [extracted, list, out, workers, rest @ ..] = args.as_slice() else {
        eprintln!("usage: texture_stage <extracted dir> <list.txt> <out dir> <workers> [native]");
        std::process::exit(2);
    };
    let extracted = PathBuf::from(extracted);
    let source = extracted.join("fo76").canonicalize().expect("extracted fo76 tree");
    let out = PathBuf::from(out);
    let data_root = out.join("data");
    let params = TextureEngineParams {
        source_extracted: source.clone(),
        source_inventory: None,
        data_root: data_root.clone(),
        source_game: "fo76".into(),
        target_game: "fo4".into(),
        textures: std::fs::read_to_string(list)
            .expect("texture list")
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| TextureEntryIn { source_path: source.join(line.trim()).to_string_lossy().into_owned(), output_subpath: None })
            .collect(),
        terrain_jobs: Vec::new(),
        convert_all: false,
        pbr_carry: false,
        landscape_mip_flooding: false,
        relocation_members: Default::default(),
        append_relocation_members: true,
        namespace: String::new(),
        target_dirs: vec![extracted.join("fo4")],
        target_assets: None,
        base_overwrite_prefixes: Vec::new(),
        base_overwrite_paths: Default::default(),
        skip_existing: false,
        use_gpu: true,
        gpu_min_pixels: 512 * 512,
        gpu_queue_cap: 8,
        workers: Some(workers.parse().expect("worker count")),
        conv_params: Default::default(),
        format_overrides: Default::default(),
        sink: None,
        native_copy: rest.first().is_some_and(|mode| mode == "native"),
    };
    let core = AssetJobCore::with_sink(regen_core::Sink::loose(data_root.clone()));
    let started = std::time::Instant::now();
    let report = run_texture_engine(&params, &core, &AtomicBool::new(false), None).expect("texture engine");
    let wall_ms = started.elapsed().as_millis();
    println!(
        "groups={} written={} failed={} wall_ms={wall_ms} gpu={:?} timings={:?}",
        report.groups, report.outputs_written, report.failed, report.gpu, report.timings
    );

    let mut rows = Vec::new();
    let mut stack = vec![data_root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("output tree").flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path.strip_prefix(&data_root).unwrap().to_string_lossy().replace('\\', "/").to_ascii_lowercase();
                rows.push(format!("{rel}\t{}", blake3::hash(&std::fs::read(&path).expect("output file")).to_hex()));
            }
        }
    }
    rows.sort();
    std::fs::write(out.join("tree.tsv"), rows.join("\n") + "\n").expect("tree.tsv");
    if report.failed > 0 {
        eprintln!("{:?}", report.errors);
        std::process::exit(1);
    }
}
