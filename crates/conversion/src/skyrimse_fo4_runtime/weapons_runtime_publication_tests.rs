use super::*;

#[test]
fn empty_weapon_catalog_supersedes_its_own_previous_publication() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory
        .path()
        .join("F4SE/Plugins/FusionFramework/Weapons");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("Converted.esm.json"), b"stale").unwrap();
    std::fs::write(root.join("Other.esm.json"), b"other").unwrap();
    let output = WeaponRuntimeOutput {
        version: 1,
        source_game: "skyrimse",
        weapons: vec![],
        ammunition: vec![],
        bow_stagger: Default::default(),
        plugin: "Converted.esm".into(),
    };
    assert_eq!(output.write(directory.path()).unwrap(), 1);
    let catalog: serde_json::Value =
        serde_json::from_slice(&source_vfs::read(root.join("Converted.esm.json")).unwrap()).unwrap();
    assert_eq!(
        catalog,
        serde_json::json!({"version":1,"source_game":"skyrimse","weapons":[],"ammunition":[]})
    );
    assert_eq!(
        source_vfs::read(root.join("Other.esm.json")).unwrap(),
        b"other"
    );
}
