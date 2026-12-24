//! Uploads the player download of devtools/ship/ship_bacup_nexus.bat as the new main file of BACUP's Nexus page:
//! `cargo run -p mk_build --example publish_bacup -- <zip> <version> <notes.md> [--yes]`. Without --yes it only prints the plan.

use std::path::Path;

use mk_build::nexus::{BACUP, Client, changelog_from_markdown};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [zip, version, notes, rest @ ..] = args.as_slice() else { return Err("usage: publish_bacup <zip> <version> <notes.md> [--yes]".into()) };
    let zip = Path::new(zip);
    if !zip.is_file() {
        return Err(format!("no file {}", zip.display()));
    }
    let changelog = changelog_from_markdown(&std::fs::read_to_string(notes).map_err(|e| format!("{notes}: {e}"))?);
    let client = Client::from_env(Path::new("."))?;
    let plan = client.plan(&BACUP, version)?;
    println!("{}", plan.describe(zip, &changelog));
    if rest.iter().any(|arg| arg == "--yes") {
        client.publish(&plan, zip, &changelog, &mut |message| println!("{message}"))?;
    }
    Ok(())
}
