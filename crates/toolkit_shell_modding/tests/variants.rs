use std::path::Path;

use mk_core::settings::{SettingsOptions, ToolkitSettings};
use toolkit_shell::launch::resolve_launch_target;
use toolkit_shell::variants::window_icon_path;
use toolkit_shell_modding::variants::{
    VARIANTS, get_variant, parse_main_args, prepare_first_run, prepare_first_run_with, release_asset_names, variant_id_from_exe_name,
};

fn settings_in(dir: &Path, variant_id: &str) -> ToolkitSettings {
    ToolkitSettings::open(SettingsOptions {
        shared_path: Some(dir.join("shared_settings.json")),
        variant_path: Some(dir.join(format!("{variant_id}.json"))),
        editor_settings_path: Some(dir.join("old_editor_settings.json")),
        variant_id: variant_id.into(),
        ..Default::default()
    })
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn absolute(path: &str) -> String {
    std::path::absolute(path).unwrap().to_string_lossy().into_owned()
}

#[test]
fn release_asset_names_use_variant_exe_names() {
    let names = release_asset_names("2.4.6");

    assert_eq!(names["full"], "ModBox21-2.4.6.zip");
    assert_eq!(names["bsa_viewer"], "ModBox21-BSAViewer-2.4.6.zip");
    assert_eq!(names["esp_editor"], "ModBox21-ESPEditor-2.4.6.zip");
    assert_eq!(names["world_viewer"], "ModBox21-WorldViewer-2.4.6.zip");
    assert_eq!(names["playstation_converter"], "PlayStation Converter-2.4.6.zip");
    assert_eq!(names["vehicle_maker"], "ModBox21-VehicleMaker-2.4.6.zip");
    assert_eq!(names.len(), 13);
}

#[test]
fn variant_id_is_inferred_from_exe_name_case_insensitively() {
    assert_eq!(variant_id_from_exe_name("ModBox21"), Some("full"));
    assert_eq!(variant_id_from_exe_name("ModBox21-NIF"), Some("nif"));
    assert_eq!(variant_id_from_exe_name("modbox21-espeditor"), Some("esp_editor"));
    assert_eq!(variant_id_from_exe_name("modbox21-worldviewer"), Some("world_viewer"));
    assert_eq!(variant_id_from_exe_name("UnknownTool"), None);
}

#[test]
fn every_exe_name_in_the_table_resolves_to_its_variant() {
    for variant in VARIANTS {
        assert_eq!(variant_id_from_exe_name(variant.exe_name), Some(variant.id), "{}", variant.exe_name);
    }
}

#[test]
fn main_args_infer_variant_from_executable_name() {
    let (variant_id, launch_path) = parse_main_args(&[], "ModBox21-BSAViewer.exe");

    assert_eq!(variant_id, "bsa_viewer");
    assert_eq!(launch_path, None);
}

#[test]
fn variant_arg_overrides_executable_name() {
    let (variant_id, launch_path) = parse_main_args(&args(&["--variant=materials", "textures/foo.dds"]), "ModBox21-NIF.exe");

    assert_eq!(variant_id, "materials");
    assert_eq!(launch_path.as_deref(), Some("textures/foo.dds"));
}

#[test]
fn nif_first_run_auto_detects_paths_and_skips_setup() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = settings_in(dir.path(), "nif");
    let detect = |game: &str| match game {
        "fo4" => Some("C:/Games/Fallout 4".to_string()),
        "fnv" => Some("C:/Games/Fallout New Vegas".to_string()),
        _ => None,
    };
    let validate = |game: &str, path: &str| game == "fnv" && path == "C:/Games/Fallout New Vegas";

    let skipped = prepare_first_run_with(&mut settings, get_variant("nif").unwrap(), detect, validate).unwrap();

    assert!(skipped);
    let reloaded = settings_in(dir.path(), "nif");
    assert!(reloaded.setup_complete);
    assert_eq!(reloaded.get_game_paths("fnv")["root_dir"], "C:/Games/Fallout New Vegas");
    assert_eq!(reloaded.get_game_paths("fo4")["root_dir"], "");
}

#[test]
fn mod_manager_first_run_skips_the_wizard_without_completing_setup_and_full_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = settings_in(dir.path(), "mod_manager");
    assert!(prepare_first_run(&mut settings, get_variant("mod_manager").unwrap()).unwrap());
    assert!(!settings.setup_complete);

    let mut settings = settings_in(dir.path(), "full");
    assert!(!prepare_first_run(&mut settings, get_variant("full").unwrap()).unwrap());
    assert!(!settings.setup_complete);
}

#[test]
fn window_icon_prefers_the_variant_icon() {
    let dir = tempfile::tempdir().unwrap();
    let resource = dir.path().join("resource");
    let variant_icon = resource.join("icons").join("modbox21-nif.ico");
    std::fs::create_dir_all(variant_icon.parent().unwrap()).unwrap();
    std::fs::write(&variant_icon, b"variant").unwrap();
    std::fs::write(resource.join("icon.ico"), b"fallback").unwrap();

    assert_eq!(window_icon_path(&resource, Some(get_variant("nif").unwrap())), Some(variant_icon));
}

#[test]
fn window_icon_falls_back_to_generic_icon_and_is_none_without_any() {
    let dir = tempfile::tempdir().unwrap();
    let resource = dir.path().join("resource");
    let nif = get_variant("nif").unwrap();

    assert_eq!(window_icon_path(&resource, Some(nif)), None);
    std::fs::create_dir_all(&resource).unwrap();
    std::fs::write(resource.join("icon.ico"), b"fallback").unwrap();
    assert_eq!(window_icon_path(&resource, Some(nif)), Some(resource.join("icon.ico")));
    assert_eq!(window_icon_path(&resource, None), Some(resource.join("icon.ico")));
}

#[test]
fn launch_routes_behavior_hkx_by_filename_and_other_hkx_to_viewer() {
    let behavior = resolve_launch_target(r"C:\tmp\Weap\Behavior.HKX").unwrap();
    assert_eq!(behavior.workspace_id, "behavior");
    assert_eq!(behavior.path, absolute(r"C:\tmp\Weap\Behavior.HKX"));

    let idle = resolve_launch_target(r"C:\tmp\Weap\idle.hkx").unwrap();
    assert_eq!(idle.workspace_id, "hkx_viewer");
    assert_eq!(idle.path, absolute(r"C:\tmp\Weap\idle.hkx"));
}

#[test]
fn launch_routes_files_to_workspaces_by_extension() {
    let cases = [
        (r"C:\tmp\Fallout4 - Misc.ba2", "bsa_viewer"),
        (r"C:\tmp\Fallout4.bsa", "bsa_viewer"),
        (r"C:\tmp\MyPatch.esl", "esp_editor"),
        (r"C:\tmp\MyMod.ESM", "esp_editor"),
        (r"C:\tmp\TestScript.psc", "papyrus"),
        (r"C:\tmp\TestScript.pex", "papyrus"),
        (r"C:\tmp\wall.bgsm", "materials"),
        (r"C:\tmp\wall.nif", "nif"),
        (r"C:\tmp\pack.zip", "mod_manager"),
        (r"C:\tmp\pack.7z", "mod_manager"),
        (r"C:\tmp\pack.rar", "mod_manager"),
        (r"C:\tmp\pack.fomod", "mod_manager"),
    ];
    for (path, workspace_id) in cases {
        assert_eq!(resolve_launch_target(path).unwrap().workspace_id, workspace_id, "{path}");
    }
}

#[test]
fn launch_keeps_nxm_links_raw_and_ignores_unknown_paths() {
    let link = "nxm://fallout4/mods/1/files/2?key=abc";
    assert_eq!(
        resolve_launch_target(link),
        Some(toolkit_shell::launch::LaunchTarget { workspace_id: "mod_manager", path: link.to_string() })
    );
    assert_eq!(resolve_launch_target(r"C:\tmp\notes.txt"), None);
    assert_eq!(resolve_launch_target(""), None);
}
