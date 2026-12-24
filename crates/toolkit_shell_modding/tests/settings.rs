use mk_core::settings::ToolkitSettings;
use toolkit_shell_modding::settings::settings_window;

fn settings(dir: &tempfile::TempDir) -> ToolkitSettings {
    ToolkitSettings::from_path(dir.path().join("toolkit_settings.json"), dir.path().join("editor.json"))
}

#[test]
fn save_writes_settings_and_an_existing_env_with_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let env = dir.path().join(".env");
    std::fs::write(&env, "DEFAULT_GAME=fo4\n").unwrap();
    let mut settings = settings(&dir);
    settings.mod_prefix = "B21".into();
    let mut window = settings_window(None, Some(env.clone()));
    window.open("general", &settings);
    window.save(&mut settings);
    assert!(dir.path().join("toolkit_settings.json").is_file());
    assert!(std::fs::read_to_string(&env).unwrap().contains("MOD_PREFIX=\"B21\""));

    let missing = dir.path().join("missing.env");
    let mut no_env = settings_window(None, Some(missing.clone()));
    no_env.save(&mut settings);
    assert!(!missing.exists(), "the .env is only rewritten when it exists");
}
