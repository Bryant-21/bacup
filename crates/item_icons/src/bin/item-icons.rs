//! Pre-renders a Fusion item-icon catalog (format v2) straight from a game Data directory.

use std::path::PathBuf;

use item_icons::assets::GameData;
use item_icons::{Request, generate, master_strings};

const USAGE: &str = "usage: item-icons --data <Data dir>[,<dir>...] --plugins <a.esm,b.esm,...> --out <catalog.json> \
[--only <a.esm,...>] [--report <report.json>] [--workers N]
  Every listed plugin is read in order (masters first); --only limits the emitted items to the forms
  those plugins own or override (default: all listed plugins). Each --data dir is searched in order for plugins,
  loose files and BA2s (a converted mod: <mod>/data,<mod>,<FO4 Data>).";

fn main() {
    if let Err(error) = run() {
        eprintln!("item-icons: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let (mut data, mut plugins, mut out, mut only, mut report, mut workers) = (None, None, None, None, None, None);
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        if flag == "-h" || flag == "--help" {
            println!("{USAGE}");
            return Ok(());
        }
        let value = args.next().ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))?;
        match flag.as_str() {
            "--data" => data = Some(value),
            "--plugins" => plugins = Some(value),
            "--out" => out = Some(PathBuf::from(value)),
            "--only" => only = Some(value),
            "--report" => report = Some(PathBuf::from(value)),
            "--workers" => workers = Some(value.parse::<usize>()?),
            _ => return Err(format!("unknown option {flag}\n{USAGE}").into()),
        }
    }
    let (Some(data), Some(plugins), Some(output)) = (data, plugins, out) else {
        return Err(USAGE.into());
    };
    let list = |text: &str| -> Vec<String> {
        text.split(',').map(str::trim).filter(|name| !name.is_empty()).map(String::from).collect()
    };
    let names = list(&plugins);
    let dirs = list(&data);
    let paths = names
        .iter()
        .map(|name| {
            dirs.iter().map(|dir| PathBuf::from(dir).join(name)).find(|path| source_vfs::is_file(&path)).ok_or(format!("plugin not found: {name}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let game = GameData { directories: dirs.clone(), archive_directories: dirs };
    let strings = tempfile::Builder::new().prefix("item-icons-strings-").tempdir()?;
    master_strings(&game, &paths, strings.path())?;
    let strings_dir = strings.path().to_string_lossy().into_owned();
    let summary = generate(Request {
        plugins: paths.iter().map(|path| (path.to_string_lossy().into_owned(), Some(strings_dir.clone()))).collect(),
        data: game,
        output,
        workers,
        report,
        only_plugins: Some(only.as_deref().map_or(names, list)),
    })?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}
