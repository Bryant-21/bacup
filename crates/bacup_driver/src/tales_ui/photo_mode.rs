use std::path::Path;

use serde_json::{Map, Value, json};

use super::common::{Newline, write_manifest};
use super::{Result, TalesUiError};
use crate::catalogs::photo_mode::{CATALOG, convert_catalog};
use crate::catalogs::source::{Plugin, sha256_bytes};
use crate::model::translations::{merge_ui_translations, read_table};

pub const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/PhotoMode";
pub const CONTROLS: [(&str, &[&str]); 5] = [
    ("Lens", &["Field of View", "View Roll", "Camera Speed", "Depth of Field", "Strength", "Distance", "Range"]),
    ("Player", &["Show Player", "Expression", "Pose Category", "Pose", "Vanity Light Style", "Vanity Light Strength"]),
    ("Cinematic", &["Brightness", "Saturation", "Contrast"]),
    ("Filters", &["Filter", "Texture Category", "Texture"]),
    ("Overlays", &["Frame Category", "Frame"]),
];
/// The two PMFT records, 4E84D9 and 4E84DA, of the source ESM.
pub const FRAMES: [&str; 2] = [
    "textures/interface/photomode/frame/photomode_photograph01_d.dds",
    "textures/interface/photomode/frame/photomode_photograph02_d.dds",
];
const FIXED_KEYS: [&str; 7] = ["$TAKE SNAPSHOT", "$TOGGLE MENU", "$RESET", "$EXIT", "$ON", "$OFF", "$NONE"];

pub fn convert(source_root: &Path, output_data: &Path, source_plugin: &Plugin, target_root: &Path) -> Result<Value> {
    let mut outputs = Vec::new();
    for path in FRAMES {
        let data = crate::util::named_fs::source::read(source_root.join(path))?;
        if !data.starts_with(b"DDS ") {
            return Err(TalesUiError::Invalid(format!("Invalid PhotoMode frame: {path}")));
        }
        outputs.push((path.to_string(), data));
    }

    let translation_keys: Vec<String> = CONTROLS
        .iter()
        .flat_map(|(_, names)| names.iter().map(|name| format!("${name}")))
        .chain(FIXED_KEYS.iter().map(|key| key.to_string()))
        .collect();
    let translations: Vec<String> = read_table(&source_root.join("interface/translate_en.txt"))?
        .into_iter()
        .filter(|line| {
            let key = line.split('\t').next().unwrap_or("");
            translation_keys.iter().any(|wanted| wanted == key) || line.starts_with("$Photomode")
        })
        .collect();

    for (path, data) in &outputs {
        let destination = output_data.join(path);
        if let Some(parent) = destination.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        crate::util::named_fs::write(destination, data)?;
    }

    merge_ui_translations(output_data, &translations)?;
    let catalog = convert_catalog(source_root, output_data, source_plugin, target_root)?;
    let mut files: Vec<Value> = outputs
        .iter()
        .map(|(path, data)| json!({"path": path, "sha256": sha256_bytes(data)}))
        .collect();
    files.extend(catalog["files"].as_array().into_iter().flatten().cloned());

    let controls: Map<String, Value> =
        CONTROLS.iter().map(|(group, names)| (group.to_string(), json!(names))).collect();
    let manifest = json!({
        "schema_version": 1,
        "controls": controls,
        "frames": FRAMES,
        "files": files,
        "catalog": CATALOG,
    });
    write_manifest(&output_data.join(OUTPUT).join("conversion.json"), &manifest, Newline::Crlf)?;
    Ok(manifest)
}
