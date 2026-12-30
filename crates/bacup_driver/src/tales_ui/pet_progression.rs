use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use swf_native::replace_as3_classes;
use swf_native::tag_edit::{remap_menu_fonts, verify_script_only};

use crate::catalogs::source::sha256_bytes;
use crate::tales_ui::common::{ClosureRules, ImportClosure, Newline, resource_text, write_manifest};
use crate::tales_ui::{Result, TalesUiError};

pub const MENU: &str = "petprogressiontrackmenu.swf";
const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/Pets";
const BRIDGE: &str = "pets/PetProgressionTrackMenu.as";
const RULES: ClosureRules<'static> = ClosureRules {
    unsupported: "Unsupported pet progression import",
    missing: "Missing pet progression import",
    missing_shows_path: false,
    reject_colon: false,
};

/// The board is optional presentation: any failure after the board is found becomes
/// `available: false` with the reason, so the pet catalog is never aborted.
pub fn convert(source_root: &Path, output_data: &Path) -> Result<Value> {
    convert_with(source_root, output_data, |source, dependencies| {
        let sources = BTreeMap::from([("PetProgressionTrackMenu".to_string(), resource_text(BRIDGE)?)]);
        replace_as3_classes(source, &sources, dependencies).map_err(TalesUiError::Swf)
    })
}

fn convert_with(
    source_root: &Path,
    output_data: &Path,
    replace: impl Fn(&[u8], &[Vec<u8>]) -> Result<Vec<u8>>,
) -> Result<Value> {
    let interface = source_root.join("interface");
    if !board_present(&interface)? {
        return Ok(json!({"available": false, "reason": "Source pet progression board is absent"}));
    }
    Ok(build(&interface, output_data, replace).unwrap_or_else(|error| {
        json!({"available": false, "reason": format!("Pet progression conversion failed: {error}")})
    }))
}

fn board_present(interface: &Path) -> Result<bool> {
    if !source_vfs::is_dir(&interface) {
        return Ok(false);
    }
    for path in source_vfs::read_dir(interface)? {
        if path.file_name().unwrap_or_default().to_string_lossy().to_lowercase() == MENU && source_vfs::is_file(&path) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn build(
    interface: &Path,
    output_data: &Path,
    replace: impl Fn(&[u8], &[Vec<u8>]) -> Result<Vec<u8>>,
) -> Result<Value> {
    let closure = ImportClosure::walk(interface, &[MENU], &RULES)?;
    let source = closure
        .get(MENU)
        .ok_or_else(|| TalesUiError::NotFound(format!("Missing pet progression import: {MENU}")))?;
    let dependencies: Vec<Vec<u8>> = closure.movies.values().cloned().collect();
    let converted = verify_script_only(source, &replace(source, &dependencies)?).map_err(TalesUiError::Swf)?;

    let mut artifacts = Vec::with_capacity(closure.movies.len());
    for (name, data) in &closure.movies {
        let movie = if name == MENU { &converted } else { data };
        artifacts.push((name, remap_menu_fonts(movie).map_err(TalesUiError::Swf)?));
    }

    let output = output_data.join(OUTPUT);
    crate::util::named_fs::create_dir_all(&output)?;
    let mut files = Vec::with_capacity(artifacts.len());
    for (name, artifact) in &artifacts {
        crate::util::named_fs::write(output.join(name), artifact)?;
        files.push(json!({"path": format!("{OUTPUT}/{name}"), "sha256": sha256_bytes(artifact)}));
    }
    let manifest = json!({"available": true, "version": 2, "menu": format!("{OUTPUT}/{MENU}"), "files": files});
    write_manifest(&output.join("conversion.json"), &manifest, Newline::Crlf)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn movie(tags: &[(u16, &[u8])]) -> Vec<u8> {
        let mut body = b"\x08\x00\x00\x1e\x01\x00".to_vec();
        for (code, payload) in tags {
            body.extend(((code << 6) | 63).to_le_bytes());
            body.extend((payload.len() as u32).to_le_bytes());
            body.extend(*payload);
        }
        body.extend([0, 0]);
        let mut out = b"FWS\x11".to_vec();
        out.extend(((body.len() + 8) as u32).to_le_bytes());
        out.extend(body);
        out
    }

    fn import_of(name: &str) -> Vec<u8> {
        let mut payload = name.as_bytes().to_vec();
        payload.extend([0, 0, 0]);
        payload
    }

    #[test]
    fn absent_board_ignores_stale_converted_movie_and_corrupt_board_is_optional() {
        let tmp = tempfile::tempdir().unwrap();
        let stale = tmp.path().join("output").join(OUTPUT).join(MENU);
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        std::fs::write(&stale, b"old converted movie").unwrap();
        let result = convert(&tmp.path().join("source"), &tmp.path().join("output")).unwrap();
        assert_eq!(result["available"], false);
        assert!(result["reason"].as_str().unwrap().contains("absent"));

        let tmp = tempfile::tempdir().unwrap();
        let interface = tmp.path().join("interface");
        std::fs::create_dir_all(&interface).unwrap();
        std::fs::write(interface.join(MENU), b"not a SWF").unwrap();
        let result = convert(tmp.path(), &tmp.path().join("output")).unwrap();
        assert_eq!(result["available"], false);
    }

    #[test]
    fn missing_import_disables_board_without_writing_partial_output() {
        let tmp = tempfile::tempdir().unwrap();
        let interface = tmp.path().join("source").join("interface");
        std::fs::create_dir_all(&interface).unwrap();
        std::fs::write(interface.join(MENU), movie(&[(57, &import_of("missing.swf"))])).unwrap();
        let result = convert(&tmp.path().join("source"), &tmp.path().join("output")).unwrap();
        assert_eq!(result["available"], false);
        assert!(result["reason"].as_str().unwrap().contains("missing.swf"));
        assert!(!tmp.path().join("output").exists());
    }

    #[test]
    fn complete_board_emits_verified_dependency_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let interface = tmp.path().join("interface");
        std::fs::create_dir_all(&interface).unwrap();
        let original = movie(&[(82, b"source")]);
        let converted = movie(&[(82, b"bridge")]);
        std::fs::write(interface.join(MENU), &original).unwrap();

        let result = convert_with(tmp.path(), &tmp.path().join("output"), |data, dependencies| {
            assert_eq!(data, original.as_slice());
            assert_eq!(dependencies, std::slice::from_ref(&original));
            Ok(converted.clone())
        })
        .unwrap();

        assert_eq!(result["available"], true);
        assert_eq!(result["version"], 2);
        let menu = tmp.path().join("output").join(result["menu"].as_str().unwrap());
        assert_eq!(source_vfs::read(menu).unwrap(), converted);
        assert_eq!(result["files"][0]["sha256"], sha256_bytes(&converted));
        assert_eq!(source_vfs::read(interface.join(MENU)).unwrap(), original);
    }
}
