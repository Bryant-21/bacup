//! `transport-bake`: F4FS's in-game TransportBake run offline.
//!
//!   transport-bake bake --plugin <esm> --cell <ObjectID>:<Plugin> --out <dir> [--centre x,y,z] [common flags]
//!   transport-bake bake-all --plugin <esm> --out <dir> [--interiors] [--exteriors <WorldspaceID>:<Plugin>]...
//!                           [--bounds x0,y0,x1,y1] [--limit n] [--stride n] [common flags]
//!   transport-bake diff <reference dir> <candidate dir> [out.json]
//!   transport-bake stats <dir>
//!   transport-bake world --plugin <esm> --world <ObjectID>:<Plugin> --out <dir> [--products skyvis,fog,solid,porous,refs] [--block-cells n]
//!                        [--bounds x0,y0,x1,y1] [--cpu] [--threads n] [--fo4-data dir] [--data dir]...
//!
//! Common flags: [--hfov deg] [--coverage c] [--near u] [--fo4-data dir] [--data dir]... [--no-render-fallback]
//! [--no-precombined-physics] [--batch n] [--threads n]

use anyhow::{Context, Result, bail};
use std::path::PathBuf;
use transport_bake::{bake, diff, worldbake};

fn usage() -> anyhow::Error {
    anyhow::anyhow!(
        "usage:\n  transport-bake bake --plugin <esm> --cell <ObjectID>:<Plugin> --out <dir> [--centre x,y,z] [flags]\n  \
         transport-bake bake-all --plugin <esm> --out <dir> [--interiors] [--exteriors <WorldspaceID>:<Plugin>]... \
         [--bounds x0,y0,x1,y1] [--limit n] [--stride n] [flags]\n  transport-bake diff <reference dir> <candidate dir> [out.json]\n  \
         transport-bake stats <dir>\n  transport-bake world --plugin <esm> --world <ObjectID>:<Plugin> --out <dir> [--products skyvis,fog,solid,porous,refs] \
         [--block-cells n] [--bounds x0,y0,x1,y1] [--cpu] [--threads n] [--fo4-data dir] [--data dir]...\nflags: [--hfov deg] [--coverage c] [--near u] [--fo4-data dir] [--data dir]... \
         [--no-render-fallback] [--no-precombined-physics] [--batch n] [--threads n]"
    )
}

fn fo4_data() -> Option<PathBuf> {
    std::env::var_os("FO4_DIR").map(|d| PathBuf::from(d).join("Data"))
}

fn object_id(value: &str) -> Result<(String, u32)> {
    let (id, plugin) = value.split_once(':').ok_or_else(usage)?;
    Ok((plugin.to_string(), u32::from_str_radix(id, 16).context("object id is hex")? & 0x00FF_FFFF))
}

fn numbers<T: std::str::FromStr, const N: usize>(value: &str, flag: &str) -> Result<[T; N]>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    let parts: Vec<T> = value.split(',').map(|p| p.trim().parse()).collect::<Result<_, _>>()?;
    parts.try_into().map_err(|_| anyhow::anyhow!("{flag} takes {N} comma-separated numbers"))
}

struct Parsed {
    settings: bake::Settings,
    threads: usize,
    cell: Option<String>,
    out: Option<PathBuf>,
    centre: Option<[f32; 3]>,
    interiors: bool,
    exteriors: Vec<(String, u32)>,
    bounds: Option<[i32; 4]>,
    limit: Option<usize>,
    stride: usize,
}

fn parse(args: &[String]) -> Result<Parsed> {
    let mut plugin = None;
    let mut parsed = Parsed {
        settings: bake::Settings {
            plugin: PathBuf::new(),
            masters_dirs: Vec::new(),
            loose: Vec::new(),
            archive_dirs: Vec::new(),
            tan_h: 0.0,
            near: bake::DEFAULT_NEAR,
            render_fallback: true,
            precombined_physics: true,
            batch: 8,
        },
        threads: 4,
        cell: None,
        out: None,
        centre: None,
        interiors: false,
        exteriors: Vec::new(),
        bounds: None,
        limit: None,
        stride: 1,
    };
    let mut hfov: Option<f32> = None;
    let mut coverage = bake::IN_GAME_COVERAGE;
    let mut data_dir = fo4_data();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().with_context(|| format!("{flag} needs a value"));
        let s = &mut parsed.settings;
        match flag.as_str() {
            "--plugin" => plugin = Some(PathBuf::from(value()?)),
            "--cell" => parsed.cell = Some(value()?),
            "--out" => parsed.out = Some(PathBuf::from(value()?)),
            "--centre" => parsed.centre = Some(numbers(&value()?, flag)?),
            "--interiors" => parsed.interiors = true,
            "--exteriors" => parsed.exteriors.push(object_id(&value()?)?),
            "--bounds" => parsed.bounds = Some(numbers(&value()?, flag)?),
            "--limit" => parsed.limit = Some(value()?.parse()?),
            "--stride" => parsed.stride = value()?.parse()?,
            "--hfov" => hfov = Some(value()?.parse()?),
            "--coverage" => coverage = value()?.parse()?,
            "--near" => s.near = value()?.parse()?,
            "--fo4-data" => data_dir = Some(PathBuf::from(value()?)),
            "--data" => s.loose.push(PathBuf::from(value()?)),
            "--no-render-fallback" => s.render_fallback = false,
            "--no-precombined-physics" => s.precombined_physics = false,
            "--batch" => s.batch = value()?.parse()?,
            "--threads" => parsed.threads = value()?.parse()?,
            _ => return Err(usage()),
        }
    }
    let plugin = plugin.ok_or_else(usage)?;
    let data_dir = data_dir.context("set FO4_DIR or pass --fo4-data (masters and vanilla BA2s)")?;
    let plugin_dir = plugin.parent().map(PathBuf::from).unwrap_or_default();
    let s = &mut parsed.settings;
    s.loose = bake::default_loose(&plugin, &data_dir, std::mem::take(&mut s.loose));
    s.archive_dirs = vec![data_dir.clone(), plugin_dir];
    s.masters_dirs = vec![data_dir];
    s.plugin = plugin;
    s.tan_h = match hfov {
        Some(deg) => (deg.to_radians() * 0.5).tan(),
        None => bake::tan_h_for_coverage(coverage),
    };
    Ok(parsed)
}

/// `world --plugin <esm> --world <ObjectID>:<Plugin> --out <dir> [--products skyvis,fog,solid,porous,refs] [--fo4-data dir] [--data dir]...
/// [--threads n] [--gpu | --cpu] [--block-cells n] [--bounds x0,y0,x1,y1]`.
fn world_options(args: &[String]) -> Result<(worldbake::WorldOptions, usize)> {
    let (mut plugin, mut world, mut out, mut products) = (None, None, None, worldbake::Products::ALL);
    let (mut loose, mut data_dir, mut threads, mut gpu, mut block_cells, mut bounds) = (Vec::new(), fo4_data(), 4, true, 8, None);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--plugin" => plugin = Some(PathBuf::from(value()?)),
            "--world" => world = Some(object_id(&value()?)?),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--products" => products = worldbake::Products::parse(&value()?)?,
            "--fo4-data" => data_dir = Some(PathBuf::from(value()?)),
            "--data" => loose.push(PathBuf::from(value()?)),
            "--threads" => threads = value()?.parse()?,
            "--gpu" => gpu = true,
            "--cpu" => gpu = false,
            "--block-cells" => block_cells = value()?.parse()?,
            "--bounds" => bounds = Some(numbers(&value()?, flag)?),
            _ => return Err(usage()),
        }
    }
    let plugin: PathBuf = plugin.ok_or_else(usage)?;
    let data_dir = data_dir.context("set FO4_DIR or pass --fo4-data (masters and vanilla BA2s)")?;
    let plugin_dir = plugin.parent().map(PathBuf::from).unwrap_or_default();
    let options = worldbake::WorldOptions {
        loose: bake::default_loose(&plugin, &data_dir, loose),
        archive_dirs: vec![data_dir.clone(), plugin_dir],
        masters_dirs: vec![data_dir],
        plugin,
        world: world.ok_or_else(usage)?,
        out: out.ok_or_else(usage)?,
        block_cells,
        bounds,
        gpu,
        products,
    };
    Ok((options, threads))
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("bake") => {
            let p = parse(&args[1..])?;
            rayon::ThreadPoolBuilder::new().num_threads(p.threads).build_global()?;
            let (cell_plugin, cell_local_id) = object_id(p.cell.as_deref().ok_or_else(usage)?)?;
            let plugin_name = p.settings.plugin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !cell_plugin.eq_ignore_ascii_case(&plugin_name) {
                bail!("--cell names {cell_plugin}, but --plugin is {plugin_name}: only cells the plugin defines are supported");
            }
            let options = bake::Options { settings: p.settings, cell_local_id, out: p.out.ok_or_else(usage)?, centre: p.centre };
            println!("{}", serde_json::to_string_pretty(&bake::run(&options)?)?);
        }
        Some("bake-all") => {
            let p = parse(&args[1..])?;
            rayon::ThreadPoolBuilder::new().num_threads(p.threads).build_global()?;
            if !p.interiors && p.exteriors.is_empty() {
                bail!("bake-all needs --interiors and/or --exteriors");
            }
            let out = p.out.ok_or_else(usage)?;
            let options = bake::AllOptions {
                settings: p.settings,
                summary: out.join("bake_all_summary.json"),
                out,
                interiors: p.interiors,
                exteriors: p.exteriors,
                bounds: p.bounds,
                limit: p.limit,
                stride: p.stride,
            };
            let summary = bake::run_all(&options, &mut |done, total, current| {
                eprintln!("[transport-bake] {done}/{total} {current}");
                true
            })?;
            let brief: serde_json::Map<String, serde_json::Value> =
                summary.as_object().into_iter().flatten().filter(|(k, _)| *k != "entries").map(|(k, v)| (k.clone(), v.clone())).collect();
            println!("{}", serde_json::to_string_pretty(&brief)?);
        }
        Some("world") => {
            let (options, threads) = world_options(&args[1..])?;
            rayon::ThreadPoolBuilder::new().num_threads(threads).build_global()?;
            println!("{}", serde_json::to_string_pretty(&worldbake::run(&options)?)?);
        }
        Some("stats") if args.len() == 2 => {
            let field = diff::load_field(&PathBuf::from(&args[1]))?;
            println!("{}", serde_json::to_string_pretty(&diff::field_stats(&field))?);
        }
        Some("diff") if args.len() >= 3 => {
            let a = diff::load_field(&PathBuf::from(&args[1]))?;
            let b = diff::load_field(&PathBuf::from(&args[2]))?;
            let report = serde_json::to_string_pretty(&diff::diff(&a, &b))?;
            match args.get(3) {
                Some(out) => std::fs::write(out, &report)?,
                None => println!("{report}"),
            }
        }
        _ => return Err(usage()),
    }
    Ok(())
}
