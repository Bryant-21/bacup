//! The ModBox21 app variants. `toolkit_shell::variants::AppVariant` is the generic type.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::bail;
use mk_core::game_profiles::PROFILES;
use mk_core::path_detector::{detect_game_path, validate_game_path};
use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;
use serde_json::{Value, json};
use toolkit_shell::variants::AppVariant;

const BASE: AppVariant = AppVariant::DEFAULT;

pub const VARIANTS: &[AppVariant] = &[
    AppVariant {
        id: "full",
        exe_name: "ModBox21",
        window_title: "ModBox21 - Bethesda Modding Toolkit",
        default_workspace: "nif",
        icon_path: "resource/icon.ico",
        include_ai_panel: true,
        ..BASE
    },
    AppVariant {
        id: "mod_manager",
        exe_name: "ModBox21-ModManager",
        window_title: "ModBox21 - Modlist Manager",
        workspace_ids: Some(&["mod_manager"]),
        default_workspace: "mod_manager",
        icon_path: "resource/icon.ico",
        include_index_settings: false,
        minimum_window_size: Some((1024, 720)),
        ..BASE
    },
    AppVariant {
        id: "nif",
        exe_name: "ModBox21-NIF",
        window_title: "ModBox21 - NIF Editor",
        workspace_ids: Some(&["nif"]),
        default_workspace: "nif",
        icon_path: "resource/icons/modbox21-nif.ico",
        include_index_settings: false,
        ..BASE
    },
    AppVariant {
        id: "bsa_viewer",
        exe_name: "ModBox21-BSAViewer",
        window_title: "ModBox21 - BSA Viewer",
        workspace_ids: Some(&["bsa_viewer"]),
        default_workspace: "bsa_viewer",
        icon_path: "resource/icons/modbox21-bsa-viewer.ico",
        ..BASE
    },
    AppVariant {
        id: "cloth_maker",
        exe_name: "ModBox21-Cloth",
        window_title: "ModBox21 - Cloth",
        workspace_ids: Some(&["cloth_maker"]),
        default_workspace: "cloth_maker",
        icon_path: "resource/icons/modbox21-cloth.ico",
        ..BASE
    },
    AppVariant {
        id: "weight_painter",
        exe_name: "ModBox21-Weights",
        window_title: "ModBox21 - Weights",
        workspace_ids: Some(&["weight_painter"]),
        default_workspace: "weight_painter",
        icon_path: "resource/icons/modbox21-weights.ico",
        ..BASE
    },
    AppVariant {
        id: "papyrus",
        exe_name: "ModBox21-Papyrus",
        window_title: "ModBox21 - Papyrus",
        workspace_ids: Some(&["papyrus"]),
        default_workspace: "papyrus",
        icon_path: "resource/icons/modbox21-papyrus.ico",
        ..BASE
    },
    AppVariant {
        id: "materials",
        exe_name: "ModBox21-Materials",
        window_title: "ModBox21 - Materials",
        workspace_ids: Some(&["materials"]),
        default_workspace: "materials",
        icon_path: "resource/icons/modbox21-materials.ico",
        ..BASE
    },
    AppVariant {
        id: "esp_editor",
        exe_name: "ModBox21-ESPEditor",
        window_title: "ModBox21 - ESP Editor",
        workspace_ids: Some(&["esp_editor"]),
        default_workspace: "esp_editor",
        icon_path: "resource/icons/modbox21-esp-editor.ico",
        ..BASE
    },
    AppVariant {
        id: "world_viewer",
        exe_name: "ModBox21-WorldViewer",
        window_title: "ModBox21 - World Viewer",
        workspace_ids: Some(&["world_viewer"]),
        default_workspace: "world_viewer",
        icon_path: "resource/icon.ico",
        ..BASE
    },
    AppVariant {
        id: "previs",
        exe_name: "ModBox21-Previs",
        window_title: "ModBox21 - Previs and Precombines",
        workspace_ids: Some(&["previs"]),
        default_workspace: "previs",
        icon_path: "resource/icon.ico",
        include_index_settings: false,
        minimum_window_size: Some((1024, 640)),
        ..BASE
    },
    AppVariant {
        id: "vehicle_maker",
        exe_name: "ModBox21-VehicleMaker",
        window_title: "ModBox21 - Vehicle Maker",
        workspace_ids: Some(&["vehicle_maker"]),
        default_workspace: "vehicle_maker",
        icon_path: "resource/icon.ico",
        include_index_settings: false,
        ..BASE
    },
    AppVariant {
        id: "playstation_converter",
        exe_name: "PlayStation Converter",
        window_title: "PlayStation Converter",
        workspace_ids: Some(&["playstation_converter"]),
        default_workspace: "playstation_converter",
        icon_path: "resource/icon.ico",
        include_index_settings: false,
        minimum_window_size: Some((760, 560)),
        start_centered: true,
        auto_hide_single_window_tabs: true,
        ..BASE
    },
];

pub fn get_variant(variant_id: &str) -> anyhow::Result<&'static AppVariant> {
    match VARIANTS.iter().find(|variant| variant.id == variant_id) {
        Some(variant) => Ok(variant),
        None => {
            let mut known: Vec<&str> = VARIANTS.iter().map(|variant| variant.id).collect();
            known.sort_unstable();
            bail!("Unknown toolkit variant {variant_id:?}; expected one of: {}", known.join(", "))
        }
    }
}

pub fn release_asset_names(version: &str) -> BTreeMap<&'static str, String> {
    VARIANTS.iter().map(|variant| (variant.id, format!("{}-{version}.zip", variant.exe_name))).collect()
}

pub fn variant_id_from_exe_name(exe_name: &str) -> Option<&'static str> {
    VARIANTS.iter().find(|variant| variant.exe_name.eq_ignore_ascii_case(exe_name)).map(|variant| variant.id)
}

/// `unknown` when the `VERSION` file beside the code root cannot be read.
pub fn version() -> String {
    std::fs::read_to_string(AppPaths::discover().code_root().join("VERSION"))
        .map(|text| text.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

/// `(variant id, optional launch path)`. The variant comes from `--variant=<id>` or the exe stem, else `full`.
pub fn parse_main_args(args: &[String], executable_name: &str) -> (String, Option<String>) {
    let stem = Path::new(executable_name).file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    let mut variant_id = variant_id_from_exe_name(stem).unwrap_or("full").to_string();
    let mut rest = args;
    if let Some(explicit) = args.first().and_then(|arg| arg.strip_prefix("--variant=")) {
        variant_id = explicit.to_string();
        rest = &args[1..];
    }
    (variant_id, rest.first().cloned())
}

/// True when the wizard can be skipped. The NIF and Vehicle Maker variants fill in detected game roots first.
pub fn prepare_first_run(settings: &mut ToolkitSettings, variant: &AppVariant) -> anyhow::Result<bool> {
    prepare_first_run_with(settings, variant, detect_game_path, validate_game_path)
}

/// `detect`/`validate` injected so tests never touch the machine's real installs.
pub fn prepare_first_run_with(
    settings: &mut ToolkitSettings,
    variant: &AppVariant,
    detect: impl Fn(&str) -> Option<String>,
    validate: impl Fn(&str, &str) -> bool,
) -> anyhow::Result<bool> {
    if !settings.setup_complete && variant.id == "mod_manager" {
        return Ok(true);
    }
    // These two only need the games' textures, so they skip the wizard.
    if settings.setup_complete || !matches!(variant.id, "nif" | "vehicle_maker") {
        return Ok(false);
    }
    for profile in PROFILES.iter().filter(|profile| profile.is_moddable) {
        let Some(Value::Object(game)) = settings.paths.get_mut(profile.id) else { continue };
        if game.get("root_dir").and_then(Value::as_str).is_some_and(|root| !root.is_empty()) {
            continue;
        }
        if let Some(detected) = detect(profile.id).filter(|path| validate(profile.id, path)) {
            game.insert("root_dir".into(), json!(detected));
        }
    }
    settings.setup_complete = true;
    settings.save()?;
    Ok(true)
}
