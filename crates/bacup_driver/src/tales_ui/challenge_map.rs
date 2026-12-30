use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};

use super::common::{Newline, write_manifest};
use super::image_ops::{load_png, write_ui_dds};
use super::hud_source::swf;
use super::{Result, TalesUiError};
use crate::catalogs::source::sha256_bytes;

pub const MAP_OUTPUT: &str = "F4SE/Plugins/FusionMap/challenges";
pub const MAP_ICONS: [(&str, &str); 3] =
    [("caps", "IconCR_Caps"), ("experience", "IconCR_Experience"), ("perk-pack", "IconCR_PerkPack")];

pub fn convert(source_root: &Path, output_mod: &Path) -> Result<Value> {
    let source = source_root.join("interface/challengerewardiconlibrary.swf");
    let movie = crate::util::named_fs::source::read(&source)?;
    let symbols: BTreeSet<String> = swf(swf_native::list_symbols(&movie))?.into_iter().map(|(_, name)| name).collect();
    let missing: Vec<String> =
        MAP_ICONS.iter().map(|(_, symbol)| *symbol).filter(|symbol| !symbols.contains(*symbol)).map(String::from).collect();
    if !missing.is_empty() {
        return Err(TalesUiError::Invalid(format!("Missing FO76 challenge reward artwork: {missing:?}")));
    }
    let output = output_mod.join(MAP_OUTPUT);
    crate::util::named_fs::create_dir_all(&output)?;
    let mut files = Vec::new();
    for (name, symbol) in MAP_ICONS {
        let png = swf(swf_native::render_symbol_png(&movie, symbol, 1, 2.0))?;
        let dds = write_ui_dds(&load_png(&png)?, &output.join(name), false)?;
        let file_name = dds.file_name().unwrap().to_string_lossy().into_owned();
        files.push(json!({
            "path": format!("{MAP_OUTPUT}/{file_name}"),
            "symbol": symbol,
            "sha256": sha256_bytes(&crate::util::named_fs::source::read(&dds)?),
        }));
    }
    let manifest = json!({
        "schema_version": 1,
        "presentation": "FusionUI",
        "source": source.file_name().unwrap().to_string_lossy(),
        "source_sha256": sha256_bytes(&movie),
        "files": files,
    });
    write_manifest(&output.join("conversion.json"), &manifest, Newline::Crlf)?;
    Ok(manifest)
}
