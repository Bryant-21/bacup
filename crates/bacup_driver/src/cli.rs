//! `bacup-regen`: argument parsing and dispatch onto the regen entry points. No regen logic lives here.

use std::path::{Path, PathBuf};

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::parser::ValueSource;
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command, value_parser};
use mk_core::paths::{AppPaths, find_project_root};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::api::{
    Fo4Faces, LodMode, LodProfile, LogLevel, PairId, PapyrusCompiler, PhaseProgress, PhaseToggles, ResumePhase, RunMode, RunRequest,
    UpgradeOptions,
};
use crate::system::memory_report::PeakMemorySampler;
use crate::system::phase_numbering::{EventKind, PhaseNumbering};
use crate::model::source_pairs::{SourcePair, get_pair, present_optional_plugins, source_pairs};
use crate::model::split_mods::{STARTS, VANILLA_START};
use crate::real_driver::companions::{NEW_GAME_START_EDIT, deploy_regen_companions};
use crate::model::user_mod::{UserModGame, UserModSource, inspect};
use crate::regen::config::RegenConfig;
use crate::regen::existing_post::refuse_deleted_loose_tree;
use crate::regen::{
    NativeRegenBackend, RegenError, RegenOptions, chain,
    RegenPaths, RegenResult, ResumeArgs, deploy_existing, run_assets_only, run_full_regen, run_resume_from_phase,
    run_scripts_only, undeploy,
};
use crate::system::run_diagnostics::{
    DropTraceConfig, RootFileLog, RunnerSink, full_logging_scope_with_drop_trace, write_regen_log_raw,
};
use crate::unified::Runner;
use crate::unified::post::materials::{rerun_fo4_material_upgrade, repair_face_heads};
use crate::util::lod_settings::{available_profiles, cross_game_default_settings, load_profile_settings};

/// (argparse dest, flag): each is default-on and the flag turns it off.
const PHASE_FLAGS: [(&str, &str); 11] = [
    ("convert_npc_faces", "no-npc-faces"),
    ("convert_nifs", "no-nifs"),
    ("convert_lod", "no-lod"),
    ("convert_textures", "no-textures"),
    ("convert_materials", "no-materials"),
    ("convert_havok", "no-havok"),
    ("synthesize_drivers", "no-drivers"),
    ("convert_animations", "no-animations"),
    ("convert_scripts", "no-scripts"),
    ("copy_sounds", "no-sounds"),
    ("build_esp", "no-build-esp"),
];


fn positive<T>(name: &'static str) -> impl Fn(&str) -> Result<T, String> + Clone + Send + Sync + 'static
where
    T: std::str::FromStr + PartialOrd + Default,
    T::Err: std::fmt::Display,
{
    move |text| {
        let value: T = text.trim().parse().map_err(|e: T::Err| e.to_string())?;
        if value <= T::default() {
            return Err(format!("{name} must be greater than 0"));
        }
        Ok(value)
    }
}

fn flag(dest: &'static str, long: &'static str) -> Arg {
    Arg::new(dest).long(long).action(ArgAction::SetTrue)
}

fn text_arg(dest: &'static str, long: &'static str) -> Arg {
    Arg::new(dest).long(long).action(ArgAction::Set)
}

fn enum_arg<T: DeserializeOwned + Clone + Send + Sync + 'static>(
    dest: &'static str,
    long: &'static str,
    names: impl IntoIterator<Item = &'static str>,
    default: &'static str,
) -> Arg {
    let parser = PossibleValuesParser::new(names)
        .map(|name| serde_json::from_value::<T>(Value::String(name)).expect("every listed name deserializes"));
    text_arg(dest, long).value_parser(parser).default_value(default)
}

/// `argparse.BooleanOptionalAction`: `--x` / `--no-x`, the last one given wins.
fn optional_flag(cmd: Command, dest: &'static str, on: &[&'static str], off: &[&'static str]) -> Command {
    let off_id: &'static str = Box::leak(format!("{dest}__off").into_boxed_str());
    let mut a = Arg::new(dest).long(on[0]).action(ArgAction::SetTrue).overrides_with(off_id);
    for alias in &on[1..] {
        a = a.visible_alias(*alias);
    }
    let mut b = Arg::new(off_id).long(off[0]).action(ArgAction::SetTrue).overrides_with(dest);
    for alias in &off[1..] {
        b = b.visible_alias(*alias);
    }
    cmd.arg(a).arg(b)
}

fn start_ids() -> Vec<&'static str> {
    std::iter::once(VANILLA_START.0).chain(STARTS.map(|(id, ..)| id)).collect()
}

pub fn build_command() -> Command {
    let pair_ids: Vec<&'static str> = {
        let mut ids: Vec<&'static str> = source_pairs().iter().map(|p| p.pair_id.as_str()).collect();
        ids.sort_unstable();
        ids
    };
    let mut cmd = Command::new("bacup-regen")
        .about("Unified source-to-FO4 regen driver")
        .infer_long_args(true)
        .disable_version_flag(true)
        .subcommand(crate::unreal_import::cli_command())
        .subcommand(crate::unreal_import::world_plan_command())
        .subcommand(crate::regen::load_order_lod::cli_command())
        .subcommand(
            Command::new("check-converter-ids")
                .about("Release check: a run's converter ids (<mod>/debug/converter_ids.tsv) against the shipped registry; fails on a moved or reused id")
                .arg(Arg::new("run").required(true).value_name("FILE").value_parser(value_parser!(PathBuf))),
        )
        .subcommand(
            Command::new("check-models")
                .about("Reads converted models back and fails on any that would crash or hang Fallout 4")
                .arg(
                    Arg::new("path")
                        .required(true)
                        .num_args(1..)
                        .value_name("PATH")
                        .help("Folders (with the BA2s in them), BA2s or NIFs")
                        .value_parser(value_parser!(PathBuf)),
                ),
        )
        .arg(
            text_arg("pair", "pair")
                .value_name("PAIR[,PAIR...]")
                .value_parser(|text: &str| chain::parse_pairs(text))
                .default_value(crate::model::source_pairs::DEFAULT_PAIR_ID.as_str())
                .help(format!(
                    "Conversion pair [possible values: {}]. A comma-separated list runs each pair in order as its own full \
                     regen with its default mod name, sharing every other option, and stops at the first failure \
                     (a pair's dependency must come first: fnv:fo4,fo3:fo4). '{}' = {}",
                    pair_ids.join(", "),
                    chain::LEGENDS,
                    chain::LEGENDS_PAIRS.map(PairId::as_str).join(","),
                )),
        );
    for (dest, long) in [
        ("check_native", "check-native"),
        ("skip_ensure_native", "skip-ensure-native"),
        ("scripts_only", "scripts-only"),
        ("deploy", "deploy"),
        ("undeploy", "undeploy"),
        ("deploy_only", "deploy-only"),
        ("pack_only", "pack-only"),
        ("assets_only", "assets-only"),
        ("clear_assets", "clear-assets"),
        ("upgrade_materials_only", "upgrade-materials-only"),
        ("previs_only", "previs-only"),
        ("lod_only", "lod-only"),
        ("expanded_archives", "expanded-archives"),
        ("cpu_textures", "cpu-textures"),
        ("cache", "cache"),
        ("verify_cache", "verify-cache"),
        ("remove_stale_outputs", "remove-stale-outputs"),
        ("pbr_carry", "pbr-carry"),
        ("native_assets", "native-assets"),
        ("upgrade_fo4_materials", "upgrade-fo4-materials"),
        ("bake_lighting", "bake-lighting"),
        ("bake_world", "bake-world"),
        ("write_lodl", "write-lodl"),
        ("anim_text_data_native", "anim-text-data-native"),
        ("validate_output", "validate-output"),
        ("validate_collision", "validate-collision"),
        ("validation_warn_only", "validation-warn-only"),
        ("deep_invariants", "deep-invariants"),
        ("records_only", "records-only"),
        ("records_and_land", "records-and-land"),
        ("re_use_land", "re-use-land"),
        ("write_land_cache", "write-land-cache"),
        ("upgrade", "upgrade"),
        ("dhat_heap", "dhat-heap"),
        ("memory_report", "memory-report"),
        ("convert_precombined_nifs", "convert-precombined-nifs"),
        ("disable_nif_collision_memo", "disable-nif-collision-memo"),
        ("stream_archives", "stream-archives"),
        ("delete_while_packing", "delete-while-packing"),
        ("source_archives", "source-archives"),
        ("continue_on_error", "continue-on-error"),
        ("carry_interior_previs", "carry-interior-previs"),
        ("fail_on_duplicate_form_ids", "fail-on-duplicate-form-ids"),
        ("starfield_dlc", "starfield-dlc"),
        ("fo4_morph_faces", "fo4-morph-faces"),
    ] {
        cmd = cmd.arg(flag(dest, long));
    }
    cmd = cmd
        .arg(flag("fo4_hair", "fo4-hair")
            .requires("fo4_morph_faces")
            .help("With --fo4-morph-faces: human NPCs wear FO4's hair instead of the converted hair where FO4 has the same style"))
        .arg(flag("update_registry", "update-registry")
            .help("After a run whose converter ids pass the release check, write its new keys into this checkout's shipped registry (crates/conv_core/src/converter_ids/<plugin>.tsv)"))
        .arg(flag("frame_power_armor", "frame-power-armor")
            .help("FNV/FO3 power armor becomes FO4 frame power armor: separate torso, arm, leg and helmet pieces on a frame you enter (fnv:fo4 and fo3:fo4 only)"))
        .arg(flag("replace_fo4_materials", "replace-fo4-materials")
            .help("With FO76 native assets, replace matching FO4 materials, textures and meshes whose inline texture bindings use those replacements"))
        .group(ArgGroup::new("deploy_mode").args(["deploy", "undeploy", "deploy_only", "pack_only"]).multiple(false))
        .arg(
            flag("nifs_only", "nifs-only").visible_alias("meshes-only")
                .help("Reconvert FO76 NIFs using the converted plugin's saved mesh inputs; pack and deploy separately")
                .conflicts_with_all([
                    "assets_only", "clear_assets", "scripts_only", "deploy_mode", "deploy_to_mo2", "previs_only",
                    "lod_only", "records_only", "records_and_land", "upgrade", "upgrade_materials_only", "stream_archives",
                    "re_use_land", "write_land_cache", "convert_nifs", "user_mod",
                ]),
        )
        .arg(text_arg("nif_record_inputs", "nif-record-inputs").value_parser(value_parser!(PathBuf)).requires("nifs_only")
            .help("Read mesh record inputs from another full FO76 conversion when writing a separate output folder"))
        .arg(flag("generate_anim_text_data", "generate-anim-text-data").visible_alias("generate-anim-data"))
        // The old name still parses for in-flight scripts.
        .arg(flag("skip_shared_mods", "skip-shared-mods").alias("skip-shared-dlls"))
        .arg(text_arg("mod_name", "mod-name").help("Output mod folder name (default: the pair's); one pair only"))
        .arg(text_arg("user_mod", "user-mod").value_name("PLUGIN|FOLDER").value_parser(value_parser!(PathBuf)).help("Convert this one third-party plugin on top of the pair's already-converted base; a folder with no plugin converts its assets"))
        .arg(
            text_arg("user_mod_game", "user-mod-game")
                .value_parser(UserModGame::ALL.map(UserModGame::game_id))
                .requires("user_mod")
                .help("The game --user-mod comes from (default: guessed from its masters)"),
        )
        .arg(
            flag("user_mod_assets_only", "user-mod-assets-only")
                .requires("user_mod")
                .help("--user-mod is a folder: convert every asset in it and its archives, build no plugin"),
        )
        .arg(
            flag("regen_master_lod", "regen-master-lod")
                .requires("user_mod")
                .help("Also generate LOD for the base-game worldspaces --user-mod changes (converted base + this mod), shipped in its output so it overrides the base LOD. With several mods changing one world, use load-order-lod instead"),
        )
        .arg(text_arg("fo76_menu_video", "fo76-menu-video").value_name("FILE").value_parser(value_parser!(PathBuf))
            .help("fo76:fo4: convert this MainMenuLoop.bk2 (an older season's main-menu video) instead of the installed one"))
        .arg(text_arg("unreal_usmap", "unreal-usmap").value_name("FILE").help("Unreal .usmap for Bethesda remasters, instead of the shipped one"))
        .arg(text_arg("deploy_to_mo2", "deploy-to-mo2").value_name("DIR"))
        .arg(
            text_arg("start", "start")
                .value_name("ID")
                .value_parser(PossibleValuesParser::new(start_ids()))
                .help("New-game start written to the deployed FusionFramework.toml (needs a deploy; default: keep the deployed value)"),
        )
        .arg(text_arg("archive_max_size_gb", "archive-max-size-gb").value_parser(value_parser!(f64)))
        .arg(text_arg("max_seconds", "max-seconds").value_parser(positive::<u64>("--workers")))
        .arg(text_arg("max_asset_failures", "max-asset-failures").value_parser(value_parser!(i64)).allow_negative_numbers(true))
        .arg(text_arg("mod_version", "mod-version").value_name("VERSION"))
        .arg(text_arg("upgrade_from", "upgrade-from").value_name("VERSION"))
        .arg(text_arg("upgrade_manifest_path", "upgrade-manifest").value_name("PATH").value_parser(value_parser!(PathBuf)))
        .arg(text_arg("dhat_output", "dhat-output"))
        .arg(text_arg("drop_trace", "drop-trace").num_args(0..=1).default_missing_value("1").value_name("FILTER"))
        .arg(flag("export_yaml", "export-yaml").overrides_with("no_export_yaml"))
        .arg(flag("no_export_yaml", "no-export-yaml").overrides_with("export_yaml"))
        .arg(flag("serialize_tracks", "serialize-tracks").overrides_with("concurrent_tracks"))
        .arg(flag("concurrent_tracks", "concurrent-tracks").overrides_with("serialize_tracks"))
        .arg(text_arg("asset_workers", "asset-workers").value_parser(positive::<u32>("--workers")))
        .arg(enum_arg::<LodMode>("lod_mode", "lod-mode", LodMode::ALL.map(LodMode::as_str), "hybrid-atlas"))
        .arg(enum_arg::<LodProfile>("lod_profile", "lod-profile", LodProfile::ALL.map(LodProfile::as_str), "auto"))
        .arg(text_arg("workers", "workers").value_parser(positive::<u32>("must be a positive integer")))
        .arg(text_arg("taps", "taps").value_name("DIR").help("Write record-stage taps to DIR (regen_taps; MK_REGEN_TAP_* narrow them); one pair only"))
        .arg(enum_arg::<PapyrusCompiler>("papyrus_compiler", "papyrus-compiler", ["exe", "exe-batch", "native"], "native"));
    cmd = optional_flag(cmd, "emit_btd4", &["emit-btd4"], &["no-emit-btd4"]);
    cmd = optional_flag(cmd, "build_precombines", &["precombines", "build-precombines"], &["no-precombines", "no-build-precombines"]);
    cmd = optional_flag(cmd, "interior_cdx_only", &["interior-cdx-only"], &["no-interior-cdx-only"]);
    cmd = optional_flag(cmd, "previs_gpu", &["previs-gpu"], &["no-previs-gpu"]);
    cmd = optional_flag(cmd, "generate_previs", &["previs", "generate-previs"], &["no-previs", "no-generate-previs"]);
    cmd = optional_flag(cmd, "lod_atlas_mip_flooding", &["lod-atlas-mip-flooding"], &["no-lod-atlas-mip-flooding"]);
    cmd = optional_flag(
        cmd,
        "texture_landscape_mip_flooding",
        &["texture-landscape-mip-flooding"],
        &["no-texture-landscape-mip-flooding"],
    );
    for (dest, long) in PHASE_FLAGS {
        cmd = cmd.arg(Arg::new(dest).long(long).action(ArgAction::SetFalse));
    }
    cmd
}

/// Field names are the argparse `dest`s.
#[derive(Clone, Debug, Serialize)]
pub struct Args {
    pub pair: PairId,
    /// The pairs `--pair` lists after `pair`, run in order after it (`regen::chain`).
    #[serde(skip)]
    pub chain: Vec<PairId>,
    pub check_native: bool,
    pub skip_ensure_native: bool,
    pub scripts_only: bool,
    pub mod_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_mod: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_mod_game: Option<UserModGame>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub user_mod_assets_only: bool,
    pub regen_master_lod: bool,
    pub unreal_usmap: Option<String>,
    pub deploy: bool,
    pub undeploy: bool,
    pub deploy_only: bool,
    pub pack_only: bool,
    pub assets_only: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub nifs_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nif_record_inputs: Option<PathBuf>,
    pub clear_assets: bool,
    pub upgrade_materials_only: bool,
    pub previs_only: bool,
    pub lod_only: bool,
    pub deploy_to_mo2: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    pub archive_max_size_gb: Option<f64>,
    pub expanded_archives: bool,
    pub max_seconds: Option<u64>,
    pub max_asset_failures: Option<i64>,
    pub cpu_textures: bool,
    pub cache: bool,
    pub verify_cache: bool,
    pub remove_stale_outputs: bool,
    pub pbr_carry: bool,
    pub native_assets: bool,
    pub replace_fo4_materials: bool,
    pub frame_power_armor: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub update_registry: bool,
    pub upgrade_fo4_materials: bool,
    pub bake_lighting: bool,
    pub bake_world: bool,
    /// FO76 -> FO4: write the F4FS `.lodl` landscape file (`FO4CSLOD/<ws>/<ws>.lodl`, loose) after packing.
    pub write_lodl: bool,
    pub emit_btd4: Option<bool>,
    pub build_precombines: bool,
    pub interior_cdx_only: bool,
    pub previs_gpu: bool,
    pub generate_previs: bool,
    pub generate_anim_text_data: bool,
    pub anim_text_data_native: bool,
    pub validate_output: bool,
    pub validate_collision: bool,
    pub validation_warn_only: bool,
    pub deep_invariants: bool,
    pub export_yaml: bool,
    pub records_only: bool,
    pub records_and_land: bool,
    pub re_use_land: bool,
    pub upgrade: bool,
    pub mod_version: Option<String>,
    pub upgrade_from: Option<String>,
    pub upgrade_manifest_path: Option<PathBuf>,
    pub dhat_heap: bool,
    pub dhat_output: Option<String>,
    /// Snapshot LAND/NAVM/NAVI for a later `--re-use-land` run.
    pub write_land_cache: bool,
    pub memory_report: bool,
    pub convert_precombined_nifs: bool,
    pub disable_nif_collision_memo: bool,
    pub drop_trace: Option<String>,
    pub serialize_tracks: bool,
    pub stream_archives: bool,
    pub delete_while_packing: bool,
    pub source_archives: bool,
    pub continue_on_error: bool,
    pub asset_workers: Option<u32>,
    pub carry_interior_previs: bool,
    pub fail_on_duplicate_form_ids: bool,
    /// starfield:fo4: merge the installed optional DLC masters into the source (default off; SFBGS004, SFBGS00D and SFBGS047 always).
    pub starfield_dlc: bool,
    pub fo4_faces: Fo4Faces,
    pub fo76_menu_video: Option<PathBuf>,
    pub skip_shared_mods: bool,
    pub convert_npc_faces: bool,
    pub convert_nifs: bool,
    pub convert_lod: bool,
    pub convert_textures: bool,
    pub convert_materials: bool,
    pub convert_havok: bool,
    pub synthesize_drivers: bool,
    pub convert_animations: bool,
    pub convert_scripts: bool,
    pub copy_sounds: bool,
    pub build_esp: bool,
    pub lod_mode: LodMode,
    pub lod_profile: LodProfile,
    pub lod_atlas_mip_flooding: Option<bool>,
    pub texture_landscape_mip_flooding: bool,
    pub workers: Option<u32>,
    pub papyrus_compiler: PapyrusCompiler,
    #[serde(skip)]
    pub lod_mode_explicit: bool,
    #[serde(skip)]
    pub taps: Option<String>,
}

impl Args {
    /// The entry point the mode flags select, in precedence order.
    pub fn mode(&self) -> RunMode {
        [
            (self.scripts_only, RunMode::ScriptsOnly),
            (self.undeploy, RunMode::Undeploy),
            (self.deploy_only, RunMode::DeployExisting),
            (self.previs_only, RunMode::PrevisOnly),
            (self.lod_only, RunMode::LodOnly),
            (self.assets_only, RunMode::AssetsOnly),
            (self.nifs_only, RunMode::NifsOnly),
            (self.upgrade_materials_only, RunMode::UpgradeMaterialsOnly),
            (self.pack_only, RunMode::PackOnly),
            (self.upgrade, RunMode::Upgrade),
        ]
        .into_iter()
        .find_map(|(on, mode)| on.then_some(mode))
        .unwrap_or(RunMode::Full)
    }

    pub fn from_matches(m: &ArgMatches) -> Self {
        let on = |id: &str| m.get_flag(id);
        let tri = |id: &str| {
            let off = format!("{id}__off");
            if m.get_flag(&off) {
                Some(false)
            } else if m.get_flag(id) {
                Some(true)
            } else {
                None
            }
        };
        let text = |id: &str| m.get_one::<String>(id).cloned();
        let pairs = m.get_one::<Vec<PairId>>("pair").cloned().unwrap_or_default();
        Self {
            pair: pairs.first().copied().unwrap_or_default(),
            chain: pairs.get(1..).map(<[PairId]>::to_vec).unwrap_or_default(),
            check_native: on("check_native"),
            skip_ensure_native: on("skip_ensure_native"),
            scripts_only: on("scripts_only"),
            mod_name: text("mod_name"),
            user_mod: m.get_one::<PathBuf>("user_mod").cloned(),
            user_mod_game: text("user_mod_game").and_then(|id| UserModGame::ALL.into_iter().find(|game| game.game_id() == id)),
            user_mod_assets_only: on("user_mod_assets_only"),
            regen_master_lod: on("regen_master_lod"),
            unreal_usmap: text("unreal_usmap"),
            deploy: on("deploy"),
            undeploy: on("undeploy"),
            deploy_only: on("deploy_only"),
            pack_only: on("pack_only"),
            assets_only: on("assets_only"),
            nifs_only: on("nifs_only"),
            nif_record_inputs: m.get_one::<PathBuf>("nif_record_inputs").cloned(),
            clear_assets: on("clear_assets"),
            upgrade_materials_only: on("upgrade_materials_only"),
            previs_only: on("previs_only"),
            lod_only: on("lod_only"),
            deploy_to_mo2: text("deploy_to_mo2"),
            start: text("start"),
            archive_max_size_gb: m.get_one::<f64>("archive_max_size_gb").copied(),
            expanded_archives: on("expanded_archives"),
            max_seconds: m.get_one::<u64>("max_seconds").copied(),
            max_asset_failures: m.get_one::<i64>("max_asset_failures").copied(),
            cpu_textures: on("cpu_textures"),
            cache: on("cache"),
            verify_cache: on("verify_cache"),
            remove_stale_outputs: on("remove_stale_outputs"),
            pbr_carry: on("pbr_carry"),
            native_assets: on("native_assets"),
            replace_fo4_materials: on("replace_fo4_materials"),
            frame_power_armor: on("frame_power_armor"),
            update_registry: on("update_registry"),
            upgrade_fo4_materials: on("upgrade_fo4_materials"),
            bake_lighting: on("bake_lighting"),
            bake_world: on("bake_world"),
            write_lodl: on("write_lodl"),
            emit_btd4: tri("emit_btd4"),
            build_precombines: tri("build_precombines").unwrap_or(true),
            interior_cdx_only: tri("interior_cdx_only").unwrap_or(false),
            previs_gpu: tri("previs_gpu").unwrap_or(true),
            generate_previs: tri("generate_previs").unwrap_or(true),
            generate_anim_text_data: on("generate_anim_text_data"),
            anim_text_data_native: on("anim_text_data_native"),
            validate_output: on("validate_output"),
            validate_collision: on("validate_collision"),
            validation_warn_only: on("validation_warn_only"),
            deep_invariants: on("deep_invariants"),
            export_yaml: !on("no_export_yaml"),
            records_only: on("records_only"),
            records_and_land: on("records_and_land"),
            re_use_land: on("re_use_land"),
            upgrade: on("upgrade"),
            mod_version: text("mod_version"),
            upgrade_from: text("upgrade_from"),
            upgrade_manifest_path: m.get_one::<PathBuf>("upgrade_manifest_path").cloned(),
            dhat_heap: on("dhat_heap"),
            dhat_output: text("dhat_output"),
            write_land_cache: on("write_land_cache"),
            memory_report: on("memory_report"),
            convert_precombined_nifs: on("convert_precombined_nifs"),
            disable_nif_collision_memo: on("disable_nif_collision_memo"),
            drop_trace: text("drop_trace"),
            serialize_tracks: !on("concurrent_tracks"),
            stream_archives: on("stream_archives"),
            delete_while_packing: on("delete_while_packing"),
            source_archives: on("source_archives"),
            continue_on_error: on("continue_on_error"),
            asset_workers: m.get_one::<u32>("asset_workers").copied(),
            carry_interior_previs: on("carry_interior_previs"),
            fail_on_duplicate_form_ids: on("fail_on_duplicate_form_ids"),
            starfield_dlc: on("starfield_dlc"),
            fo4_faces: Fo4Faces { morphs: on("fo4_morph_faces"), fo4_hair: on("fo4_hair") },
            fo76_menu_video: m.get_one::<PathBuf>("fo76_menu_video").cloned(),
            skip_shared_mods: on("skip_shared_mods"),
            convert_npc_faces: on("convert_npc_faces"),
            convert_nifs: on("convert_nifs"),
            convert_lod: on("convert_lod"),
            convert_textures: on("convert_textures"),
            convert_materials: on("convert_materials"),
            convert_havok: on("convert_havok"),
            synthesize_drivers: on("synthesize_drivers"),
            convert_animations: on("convert_animations"),
            convert_scripts: on("convert_scripts"),
            copy_sounds: on("copy_sounds"),
            build_esp: on("build_esp"),
            lod_mode: m.get_one::<LodMode>("lod_mode").copied().unwrap_or(LodMode::HybridAtlas),
            lod_profile: m.get_one::<LodProfile>("lod_profile").copied().unwrap_or_default(),
            lod_atlas_mip_flooding: tri("lod_atlas_mip_flooding"),
            texture_landscape_mip_flooding: tri("texture_landscape_mip_flooding").unwrap_or(false),
            workers: m.get_one::<u32>("workers").copied(),
            papyrus_compiler: m.get_one::<PapyrusCompiler>("papyrus_compiler").copied().unwrap_or_default(),
            lod_mode_explicit: m.value_source("lod_mode") == Some(ValueSource::CommandLine),
            taps: text("taps"),
        }
    }
}

/// The shared [`chain::check_request`] plus the options that name one run's files. `Err` is a usage error.
pub fn check_chain_args(args: &Args) -> Result<(), String> {
    if args.chain.is_empty() {
        return Ok(());
    }
    let pairs = run_request(args).pairs().iter().map(|pair| pair.as_str()).collect::<Vec<_>>().join(",");
    let one_pair = [
        (args.mod_name.is_some(), "--mod-name"),
        (args.user_mod.is_some(), "--user-mod"),
        (args.unreal_usmap.is_some(), "--unreal-usmap"),
        (args.upgrade_from.is_some(), "--upgrade-from"),
        (args.dhat_output.is_some(), "--dhat-output"),
        (args.taps.is_some(), "--taps"),
    ];
    if let Some((_, flag)) = one_pair.iter().find(|(given, _)| *given) {
        return Err(format!("{flag} applies to one pair; --pair {pairs} runs each pair with its own default mod and output"));
    }
    chain::check_request(&run_request(args)).map_err(|error| format!("--pair {pairs}: {error}"))
}

pub fn step_args(args: &Args, pair: PairId) -> Args {
    Args { pair, chain: Vec::new(), ..args.clone() }
}

/// The pair-dependent checks and defaults. `Err` is a usage error.
pub fn resolve_pair_args(args: &mut Args) -> Result<&'static SourcePair, String> {
    if let Some(plugin) = &args.user_mod {
        if source_vfs::is_dir(&plugin) && !args.user_mod_assets_only {
            let plugins = crate::model::user_mod::plugins_in(plugin);
            if !plugins.is_empty() {
                return Err(format!(
                    "--user-mod {} holds {}: pass the plugin, or add --user-mod-assets-only to convert only the folder's assets",
                    plugin.display(),
                    plugins.join(", ")
                ));
            }
            args.user_mod_assets_only = true;
        }
        let game = match args.user_mod_game {
            Some(game) => game,
            // No plugin header names the game: the pair does, when one game converts through it. Not Fallout 76:
            // fo76:fo4 is the default --pair, so a folder from any game would silently convert as one.
            None if args.user_mod_assets_only => UserModGame::for_pair(args.pair).filter(|game| game.has_plugins()).ok_or_else(|| {
                format!("--user-mod {} has no plugin to tell its game: pass --user-mod-game (or a --pair one game converts through)", plugin.display())
            })?,
            None => inspect(plugin, None)
                .map_err(|error| format!("--user-mod {}: {error}", plugin.display()))?
                .guessed_game
                .ok_or_else(|| format!("--user-mod {}: no base-game master; pass --user-mod-game", plugin.display()))?,
        };
        args.user_mod_game = Some(game);
        let pairs = game.pairs();
        // --pair defaults to fo76:fo4, which converts no user mod: take the game's first pair instead.
        if args.pair == PairId::Fo76Fo4 && !pairs.is_empty() {
            args.pair = pairs[0];
        }
        if !pairs.contains(&args.pair) {
            return Err(format!("{} mods do not convert through --pair {}", game.label(), args.pair.as_str()));
        }
        args.mod_name = Some(match args.mod_name.take() {
            Some(name) => crate::regen::user_mod::user_mod_name(&name, args.pair),
            None => crate::regen::user_mod::default_mod_name(plugin, args.pair),
        });
    }
    let pair = get_pair(args.pair);
    let id = pair.pair_id;
    if args.mod_name.is_none() {
        args.mod_name = Some(pair.output_mod_name.to_owned());
    }
    if id != PairId::Fo76Fo4 {
        let profile = args.lod_profile.as_str();
        if matches!(args.lod_profile, LodProfile::HighQuality | LodProfile::Performance) && !available_profiles(id.as_str()).into_iter().any(|p| p == profile) {
            return Err(format!("{} does not support the {profile} LOD profile", id.as_str()));
        }
        if !args.lod_mode_explicit {
            args.lod_mode = LodMode::Generate;
        } else if !matches!(args.lod_mode, LodMode::Generate | LodMode::None) {
            return Err(format!("{} supports only --lod-mode generate or none", id.as_str()));
        }
    }
    if id == PairId::Fo4Starfield {
        if args.expanded_archives {
            return Err("--expanded-archives is rejected for --pair fo4:starfield: Starfield never auto-loads per-family archives, so the converted meshes, terrain, and materials would be silently invisible in-game (R1 SD-8)".into());
        }
        if args.deploy_to_mo2.is_none() && (args.deploy || args.deploy_only || args.undeploy) {
            return Err("--deploy/--deploy-only/--undeploy are rejected for --pair fo4:starfield: the deploy path still writes Fallout4Custom.ini entries, which do nothing for Starfield and would corrupt an unrelated FO4 install's INI. Use '--deploy-to-mo2 <STARFIELD_DIR>\\Data' instead (it skips INI edits and just copies files), or copy mods/<mod_name>/ into <STARFIELD_DIR>\\Data by hand.".into());
        }
    }
    Ok(pair)
}

/// `Err` is a usage error.
pub fn validate_output_mode(args: &Args) -> Result<(), String> {
    if let Some(gb) = args.archive_max_size_gb {
        mk_build::archive_plan::gib_to_bytes(gb).map_err(|e| e.to_string())?;
    }
    if args.replace_fo4_materials && !args.native_assets {
        return Err("--replace-fo4-materials requires --native-assets".into());
    }
    if args.upgrade_fo4_materials && !args.native_assets {
        return Err("--upgrade-fo4-materials requires --native-assets".into());
    }
    let fo76 = args.pair == PairId::Fo76Fo4;
    if args.nifs_only && !fo76 {
        return Err("--nifs-only supports fo76:fo4".into());
    }
    if args.native_assets && !fo76 && args.pair != PairId::StarfieldFo4 {
        return Err("--native-assets supports only fo76:fo4 or starfield:fo4".into());
    }
    if !fo76 && (args.replace_fo4_materials || args.upgrade_fo4_materials) {
        return Err("--replace-fo4-materials and --upgrade-fo4-materials support only fo76:fo4".into());
    }
    if args.frame_power_armor && !matches!(args.pair, PairId::FnvFo4 | PairId::Fo3Fo4) {
        return Err("--frame-power-armor supports only fnv:fo4 and fo3:fo4".into());
    }
    if args.records_and_land
        && [
            args.records_only, args.re_use_land, args.write_land_cache, args.deploy, args.undeploy, args.deploy_only,
            args.pack_only, args.deploy_to_mo2.is_some(), args.upgrade, args.stream_archives, args.assets_only,
            args.previs_only, args.lod_only, args.scripts_only, args.upgrade_materials_only,
        ]
        .into_iter()
        .any(|x| x)
    {
        return Err(crate::regen::config::RECORDS_AND_LAND_ALONE.into());
    }
    if args.stream_archives
        && (!fo76
            || args.expanded_archives
            || args.upgrade_fo4_materials
            || [
                args.undeploy, args.deploy_only, args.pack_only, args.upgrade, args.records_only,
                args.assets_only, args.previs_only, args.lod_only, args.scripts_only, args.upgrade_materials_only,
            ]
            .into_iter()
            .any(|x| x))
    {
        return Err("--stream-archives is for full fo76:fo4 builds with packed archives; it cannot be combined with --expanded-archives, --upgrade-fo4-materials, upgrades or partial/resume runs".into());
    }
    if args.pack_only && args.deploy_to_mo2.is_some() {
        return Err("--pack-only cannot be combined with --deploy-to-mo2".into());
    }
    if args.start.is_some() {
        let deploys = args.deploy || args.deploy_only || args.deploy_to_mo2.as_deref().is_some_and(|dir| !dir.trim().is_empty());
        if !deploys || args.undeploy {
            return Err("--start requires a deploy: add --deploy, --deploy-only or --deploy-to-mo2".into());
        }
        if args.pair == PairId::Fo4Starfield {
            return Err("--start is for conversions to Fallout 4; fo4:starfield installs no FusionFramework".into());
        }
        if args.user_mod.is_some() {
            return Err("--start cannot be combined with --user-mod: a user mod deploy leaves the base install's settings alone".into());
        }
    }
    if args.upgrade_materials_only
        && [args.undeploy, args.deploy_only, args.pack_only, args.upgrade, args.previs_only, args.scripts_only, args.records_only]
            .into_iter()
            .any(|x| x)
    {
        return Err("--upgrade-materials-only runs alone (with --deploy at most)".into());
    }
    if args.assets_only
        && [
            args.deploy, args.undeploy, args.deploy_only, args.pack_only, args.upgrade,
            args.deploy_to_mo2.is_some(), args.previs_only, args.upgrade_materials_only, args.scripts_only,
            args.records_only,
        ]
        .into_iter()
        .any(|x| x)
    {
        return Err("--assets-only runs alone; pack or deploy afterwards with --pack-only / --deploy-only".into());
    }
    if args.clear_assets && !args.assets_only {
        return Err("--clear-assets requires --assets-only".into());
    }
    if args.previs_only {
        if !(args.build_precombines || args.generate_previs) {
            return Err("--previs-only needs precombines or previs enabled".into());
        }
        if [args.undeploy, args.deploy_only, args.pack_only, args.upgrade, args.scripts_only, args.records_only]
            .into_iter()
            .any(|x| x)
        {
            return Err("--previs-only cannot be combined with --undeploy, --deploy-only, --pack-only, --upgrade, --scripts-only or --records-only".into());
        }
    }
    if args.lod_only {
        if !args.lod_mode.is_generated() {
            return Err("--lod-only needs --lod-mode generate, hybrid, hybrid-atlas or hybrid-instanced".into());
        }
        if [
            args.undeploy, args.deploy_only, args.pack_only, args.upgrade, args.previs_only,
            args.assets_only, args.upgrade_materials_only, args.scripts_only, args.records_only,
        ]
        .into_iter()
        .any(|x| x)
        {
            return Err("--lod-only runs alone (with --deploy at most)".into());
        }
    }
    if args.scripts_only {
        if !fo76 && !matches!(args.pair, PairId::StarfieldFo4 | PairId::Fo4Starfield) {
            return Err("--scripts-only supports only fo76:fo4, starfield:fo4 or fo4:starfield".into());
        }
        if [args.deploy, args.undeploy, args.deploy_only, args.deploy_to_mo2.is_some(), args.upgrade]
            .into_iter()
            .any(|x| x)
        {
            return Err("--scripts-only cannot be combined with deployment or upgrade modes".into());
        }
    }
    Ok(())
}

/// How a run step failed: `Usage` is argparse's `parser.error` (exit 2), `Crash` an uncaught
/// exception (exit 1).
enum Failure {
    Usage(String),
    Crash(String),
}

/// The process environment, then `<root>/.env`.
pub fn read_env_path(root: &Path, name: &str) -> Option<PathBuf> {
    if let Ok(value) = std::env::var(name)
        && !value.trim().is_empty()
    {
        return Some(PathBuf::from(value.trim()));
    }
    let text = source_vfs::read_to_string(root.join(".env")).ok()?;
    let prefix = format!("{name}=");
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#') && l.starts_with(&prefix)).find_map(|line| {
        let value = line.split_once('=')?.1.trim().trim_matches('"').trim_matches('\'');
        (!value.is_empty()).then(|| PathBuf::from(value))
    })
}

pub fn source_data_dir(root: &Path, pair: &SourcePair) -> Option<PathBuf> {
    read_env_path(root, pair.source_data_env).or_else(|| read_env_path(root, pair.source_dir_env).map(|p| mk_core::game_profiles::data_dir(pair.source_install_game, &p)))
}
fn resolve_regen_paths(
    app: &AppPaths,
    args: &Args,
    pair: &'static SourcePair,
    mod_name: &str,
    diagnostics_root: &Path,
) -> Result<RegenPaths, Failure> {
    let root = app.app_root();
    let source_extracted_dir =
        read_env_path(root, pair.source_extracted_env).unwrap_or_else(|| root.join("extracted").join(pair.source_install_game));
    let source_data = source_data_dir(root, pair);
    let mut merge_primary = Vec::new();
    let usage = |text: String| Failure::Usage(text);
    let required = |data_dir: Option<PathBuf>, names: &[&str], data_env: &str, dir_env: &str| -> Result<Vec<PathBuf>, Failure> {
        let dir = data_dir.ok_or_else(|| usage(format!("Set {data_env} (or {dir_env}) to the game's Data directory")))?;
        let paths: Vec<PathBuf> = names.iter().map(|n| dir.join(n)).collect();
        if let Some(missing) = paths.iter().find(|p| !source_vfs::is_file(&p)) {
            return Err(usage(format!(
                "required plugin not found: {}. Set {data_env} (or {dir_env}) to the correct install",
                missing.display()
            )));
        }
        Ok(paths)
    };
    if pair.merge.is_some() {
        let primary = required(source_data.clone(), pair.source_plugins, pair.source_data_env, pair.source_dir_env)?;
        let optional = source_data
            .as_deref()
            .map(|dir| present_optional_plugins(pair, dir, args.starfield_dlc))
            .unwrap_or_default();
        merge_primary = [primary, optional].concat();
    }
    let targets_starfield = pair.target_game == "starfield";
    let (target_extracted, target_data) = if targets_starfield {
        let data = read_env_path(root, "STARFIELD_DATA_DIR")
            .or_else(|| read_env_path(root, "STARFIELD_DIR").map(|p| p.join("Data")))
            .ok_or_else(|| Failure::Crash("STARFIELD_DATA_DIR (or STARFIELD_DIR) is not set in the environment or .env".into()))?;
        (read_env_path(root, "STARFIELD_EXTRACTED_DIR"), data)
    } else {
        let fo4 = read_env_path(root, "FO4_DIR")
            .ok_or_else(|| Failure::Crash("FO4_DIR is not set in the environment or .env".into()))?;
        (read_env_path(root, "FO4_EXTRACTED_DIR"), fo4.join("Data"))
    };
    let fo4_dir = read_env_path(root, "FO4_DIR")
        .ok_or_else(|| Failure::Crash("FO4_DIR is not set in the environment or .env".into()))?;
    let mut paths = RegenPaths::new(
        source_extracted_dir.clone(),
        source_data.unwrap_or(source_extracted_dir),
        target_data,
        fo4_dir.join("CreationKitCustom.ini"),
        mk_build::ini::default_custom_ini(),
        mk_build::ini::default_game_ini(),
        root.join("mods").join(mod_name),
    );
    paths.target_extracted_dir = target_extracted;
    paths.mod_name = mod_name.to_owned();
    paths.archive_base_name = Path::new(pair.output_plugin_name()).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    paths.resource_dir = Some(app.resource_dir());
    paths.deploy_data_dir = args
        .deploy_to_mo2
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| PathBuf::from(expand_user(s)));
    paths.diagnostics_root = Some(diagnostics_root.to_path_buf());
    paths.merge_primary_plugin_paths = merge_primary;
    if let Some(plugin) = &args.user_mod {
        let source = UserModSource {
            plugin: plugin.clone(),
            game: args.user_mod_game.unwrap_or_default(),
            assets_only: args.user_mod_assets_only,
            regen_master_lod: args.regen_master_lod,
            maps_dir: None,
        };
        let candidates = crate::regen::user_mod::base_plugin_candidates(pair.pair_id, paths.deploy_data_dir.as_deref(), &root.join("mods"));
        let base_data_dirs = vec![paths.source_data_dir.clone()];
        let resolved = crate::regen::user_mod::resolve_paths(&source, pair.pair_id, &candidates, &base_data_dirs).map_err(usage)?;
        crate::real_driver::request_map::apply_user_mod(&mut paths, resolved);
    }
    if let Some(profile) = mk_core::game_profiles::get_profile(pair.source_install_game)
        && profile.unreal_content_subpath.is_some() {
        let install = read_env_path(root, pair.source_dir_env)
            .ok_or_else(|| Failure::Usage(format!("{} is required for Unreal archives", pair.source_dir_env)))?;
        paths.source_game_roots.push(install.clone());
        let usmap_env = format!("{}_USMAP", pair.source_dir_env.strip_suffix("_DIR").unwrap_or(pair.source_dir_env));
        let usmap = args.unreal_usmap.as_deref().map(expand_user).map(PathBuf::from)
            .or_else(|| read_env_path(root, &usmap_env))
            .unwrap_or_default();
        paths.unreal_source = mk_core::unreal_source::UnrealSource::for_game(profile.id, &install, usmap, app);
    }
    Ok(paths)
}

fn expand_user(text: &str) -> String {
    match (text.strip_prefix('~'), std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            format!("{}{rest}", home.to_string_lossy())
        }
        _ => text.to_owned(),
    }
}

/// The run logs dir: `<root>/mods/<mod>/logs/<stamp>-pid<pid>[-n]/logs`.
pub fn create_run_logs_dir(root: &Path, mod_name: &str) -> std::io::Result<PathBuf> {
    let base = root.join("mods").join(mod_name).join("logs");
    let stem = format!("{}-pid{}", chrono::Local::now().format("%Y%m%d-%H%M%S"), std::process::id());
    for index in 0..1000 {
        let suffix = if index == 0 { String::new() } else { format!("-{index}") };
        let dir = base.join(format!("{stem}{suffix}")).join("logs");
        if source_vfs::exists(&dir) {
            continue;
        }
        crate::util::named_fs::create_dir_all(&dir)?;
        return Ok(dir);
    }
    Err(std::io::Error::other(format!("could not allocate a unique run log directory under {}", base.display())))
}

/// [`RegenConfig::new`] owns every option policy.
pub fn run_request(args: &Args) -> RunRequest {
    RunRequest {
        mode: args.mode(),
        pair: args.pair,
        chain: args.chain.clone(),
        mod_name: args.mod_name.clone(),
        user_mod: args.user_mod.clone().map(|plugin| UserModSource {
            plugin,
            game: args.user_mod_game.unwrap_or_default(),
            assets_only: args.user_mod_assets_only,
            regen_master_lod: args.regen_master_lod,
            maps_dir: None,
        }),
        records_only: args.records_only,
        records_and_land: args.records_and_land,
        re_use_land: args.re_use_land,
        write_land_cache: args.write_land_cache,
        carry_interior_previs: args.carry_interior_previs,
        fail_on_duplicate_form_ids: args.fail_on_duplicate_form_ids,
        starfield_dlc: args.starfield_dlc,
        fo4_faces: args.fo4_faces,
        fo76_menu_video: args.fo76_menu_video.clone(),
        phases: PhaseToggles {
            convert_npc_faces: args.convert_npc_faces,
            convert_nifs: args.convert_nifs,
            convert_lod: args.convert_lod,
            convert_textures: args.convert_textures,
            convert_materials: args.convert_materials,
            convert_havok: args.convert_havok,
            synthesize_drivers: args.synthesize_drivers,
            convert_animations: args.convert_animations,
            convert_scripts: args.convert_scripts,
            copy_sounds: args.copy_sounds,
            build_esp: args.build_esp,
        },
        deploy: args.deploy,
        deploy_to_mo2: args.deploy_to_mo2.as_deref().filter(|dir| !dir.is_empty()).map(PathBuf::from),
        skip_shared_mods: args.skip_shared_mods,
        expanded_archives: args.expanded_archives,
        archive_max_size_gb: args.archive_max_size_gb,
        stream_archives: args.stream_archives,
        delete_while_packing: args.delete_while_packing,
        source_archives: args.source_archives,
        // A headless regen stops at the first failed stage unless asked to carry on (BACUP keeps its own setting).
        continue_on_error: args.continue_on_error,
        native_assets: args.native_assets,
        replace_fo4_materials: args.replace_fo4_materials,
        frame_power_armor: args.frame_power_armor,
        upgrade_fo4_materials: args.upgrade_fo4_materials,
        bake_lighting: args.bake_lighting,
        bake_world: args.bake_world,
        write_lodl: args.write_lodl,
        pbr_carry: args.pbr_carry,
        cpu_textures: args.cpu_textures,
        cache: args.cache,
        verify_cache: args.verify_cache,
        remove_stale_outputs: args.remove_stale_outputs,
        convert_precombined_nifs: args.convert_precombined_nifs,
        disable_nif_collision_memo: args.disable_nif_collision_memo,
        clear_assets: args.clear_assets,
        emit_btd4: args.emit_btd4,
        lod_mode: Some(args.lod_mode),
        lod_profile: args.lod_profile,
        lod_atlas_mip_flooding: args.lod_atlas_mip_flooding,
        texture_landscape_mip_flooding: args.texture_landscape_mip_flooding,
        build_precombines: args.build_precombines,
        interior_cdx_only: args.interior_cdx_only,
        previs_gpu: args.previs_gpu,
        generate_previs: args.generate_previs,
        generate_anim_text_data: args.generate_anim_text_data,
        anim_text_data_native: args.anim_text_data_native,
        validate_output: args.validate_output,
        validate_collision: args.validate_collision,
        validation_warn_only: args.validation_warn_only,
        deep_invariants: args.deep_invariants,
        export_yaml: args.export_yaml,
        max_asset_failures: args.max_asset_failures,
        max_seconds: args.max_seconds,
        workers: args.workers,
        asset_workers: args.asset_workers,
        serialize_tracks: args.serialize_tracks,
        papyrus_compiler: args.papyrus_compiler,
        upgrade: UpgradeOptions {
            mod_version: args.mod_version.clone(),
            from_version: args.upgrade_from.clone(),
            manifest_path: args.upgrade_manifest_path.clone(),
        },
        drop_trace: args.drop_trace.clone(),
        memory_report: args.memory_report,
        dhat_heap: args.dhat_heap,
        dhat_output: args.dhat_output.as_deref().map(PathBuf::from),
        tales_config_edits: args.start.iter().map(|id| (NEW_GAME_START_EDIT.to_owned(), id.clone())).collect(),
        ..RunRequest::default()
    }
}
fn load_lod_settings(app: &AppPaths, args: &Args, mode: &str, pair_id: PairId) -> Result<Value, RegenError> {
    let fo4_defaults: Value = serde_json::from_str(&lodgen_native::settings::default_settings_json())
        .map_err(|e| RegenError::Invalid(format!("lodgen defaults: {e}")))?;
    let roots = [app.code_root().to_path_buf()];
    let invalid = |e: crate::util::lod_settings::LodSettingsError| RegenError::Invalid(e.to_string());
    let mut settings = if pair_id != PairId::Fo76Fo4 {
        let profile = args.lod_profile.as_str();
        // auto takes the pair's shipped profile, as the BACUP UI does; native stays the engine defaults.
        if args.lod_profile == LodProfile::Auto || available_profiles(pair_id.as_str()).iter().any(|p| *p == profile) {
            load_profile_settings(&roots, Some(profile), mode, pair_id.as_str(), &fo4_defaults).map_err(invalid)?
        } else if matches!(args.lod_profile, LodProfile::HighQuality | LodProfile::Performance) {
            return Err(RegenError::Invalid(format!(
                "The {profile} LOD profile is not available for {}; use auto or native",
                pair_id.as_str()
            )));
        } else {
            cross_game_default_settings(&fo4_defaults)
        }
    } else {
        load_profile_settings(&roots, Some(args.lod_profile.as_str()), mode, pair_id.as_str(), &fo4_defaults).map_err(invalid)?
    };
    if let Some(flooding) = args.lod_atlas_mip_flooding {
        let objects = settings
            .as_object_mut()
            .map(|root| root.entry("objects").or_insert_with(|| json!({})))
            .and_then(Value::as_object_mut)
            .ok_or_else(|| RegenError::Invalid("LOD settings have no objects section".into()))?;
        objects.insert("atlas_mip_flooding".into(), json!(flooding));
    }
    Ok(settings)
}

/// The conversion runner on stdout. With `tee` each line also goes to regen.log verbatim.
struct StdoutRunner {
    tee: bool,
    numbering: PhaseNumbering,
    /// Per (phase, item total): when its items started, the count then, and when progress last printed (None once finished).
    progress: std::sync::Mutex<std::collections::HashMap<(String, u64), (std::time::Instant, u64, Option<std::time::Instant>)>>,
}

/// Long item loops (voice lines, NIFs) print progress this often, so a silent stretch shows it is moving.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

impl StdoutRunner {
    fn new(tee: bool) -> Self {
        Self { tee, numbering: PhaseNumbering::new(), progress: Default::default() }
    }

    fn progress_line(&self, progress: &PhaseProgress, now: std::time::Instant) -> Option<String> {
        let (done, total) = (progress.completed_items, progress.total_items);
        if total == 0 { return None; }
        let mut seen = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        let (started, start_done, last) = seen.entry((progress.phase_name.clone(), total)).or_insert((now, done, Some(now)));
        let finished = done >= total;
        match *last {
            None => return None,
            Some(printed) if !finished && now.duration_since(printed) < PROGRESS_EVERY => return None,
            _ => *last = (!finished).then_some(now),
        }
        let seconds = now.duration_since(*started).as_secs_f64().max(0.001);
        let rate = done.saturating_sub(*start_done) as f64 / seconds;
        let left = if rate > 0.0 && done < total { format!(", ~{:.0} min left", (total - done) as f64 / rate / 60.0) } else { String::new() };
        Some(format!("{}: {done}/{total} ({rate:.1}/s{left}) {}", progress.phase_name, progress.current_item))
    }

    fn stamped(&self, kind: EventKind, progress: &PhaseProgress) -> PhaseProgress {
        let mut stamped = progress.clone();
        self.numbering.stamp(kind, &mut stamped);
        stamped
    }
}

fn stamp() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// `  [<stamp>] [<kind>] <message>`.
pub fn runner_line(stamp: &str, kind: &str, message: impl std::fmt::Display) -> String {
    format!("  [{stamp}] [{kind}] {message}")
}

/// The runner level string (`"WARN"`, not logging's `WARNING`).
pub fn runner_level(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Debug => "DEBUG",
        LogLevel::Info => "INFO",
        LogLevel::Warn => "WARN",
        LogLevel::Error => "ERROR",
    }
}

impl StdoutRunner {
    fn print(&self, kind: &str, message: impl std::fmt::Display) {
        let line = runner_line(&stamp(), kind, message);
        println!("{line}");
        if self.tee {
            write_regen_log_raw(&format!("{line}\n"));
        }
    }
}

impl RunnerSink for StdoutRunner {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn emit_log(&self, level: LogLevel, message: &str) {
        self.print(runner_level(level), message);
    }
    fn emit_status(&self, message: &str) {
        self.print("status", message);
    }
    fn emit_phase_start(&self, progress: &PhaseProgress) {
        self.print("phase_start", self.stamped(EventKind::Start, progress));
    }
    fn emit_item_progress(&self, progress: &PhaseProgress) {
        if let Some(line) = self.progress_line(progress, std::time::Instant::now()) {
            self.print("progress", line);
        }
    }
    fn emit_phase_complete(&self, progress: &PhaseProgress) {
        self.print("phase_complete", self.stamped(EventKind::Complete, progress));
    }
    fn numbering(&self) -> Option<&PhaseNumbering> {
        Some(&self.numbering)
    }
    fn emit_complete(&self, mod_path: &str, summary: &crate::api::FinalReport) {
        self.print("complete", format_args!("{mod_path} {summary}"));
    }
}

struct NativeDropTrace;

impl DropTraceConfig for NativeDropTrace {
    fn configure(&self, filter: Option<&str>, path: Option<&str>) {
        if let Err(error) = conv_legacy_model::drop_trace::configure(filter, path) {
            log::warn!("drop trace not configured: {error}");
        }
    }
}

/// The root logger: console (stderr) plus `regen.log` while a logging scope is open.
struct ConsoleAndFileLog;

impl log::Log for ConsoleAndFileLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            let level = match record.level() {
                log::Level::Error => "ERROR",
                log::Level::Warn => "WARNING",
                _ => "INFO",
            };
            let now = chrono::Local::now();
            eprintln!("{},{:03} {level} {}", now.format("%Y-%m-%d %H:%M:%S"), now.timestamp_subsec_millis(), record.args());
            log::Log::log(&RootFileLog, record);
        }
    }
    fn flush(&self) {}
}

static CONSOLE_LOG: ConsoleAndFileLog = ConsoleAndFileLog;

fn finish(result: &Result<RegenResult, RegenError>, label: &str, show_warnings: bool) -> i32 {
    match result {
        Err(RegenError::Io(e)) if e.kind() != std::io::ErrorKind::NotFound => {
            log::error!("{e}");
            1
        }
        Err(e) => {
            log::error!("{e}");
            2
        }
        Ok(r) => {
            if show_warnings {
                r.warnings.iter().take(25).for_each(|w| log::warn!("{w}"));
            }
            r.failures.iter().for_each(|f| log::error!("{f}"));
            if !label.is_empty() {
                log::info!("{label} elapsed_seconds={:.3} exit_code={}", r.elapsed_seconds, r.exit_code);
            }
            r.exit_code
        }
    }
}

/// Why [`regen_config`] failed: bad options exit 2 with the bare message, LOD settings as a regen error.
enum ConfigError {
    Options(String),
    Lod(RegenError),
}

/// The run's [`RegenConfig`] from the shared builder; only the LOD settings are loaded here.
fn regen_config(app: &AppPaths, args: &Args, pair: &'static SourcePair, paths: &RegenPaths) -> Result<RegenConfig, ConfigError> {
    let request = run_request(args);
    let lod_settings = RegenConfig::needs_lod_settings(&request)
        .then(|| load_lod_settings(app, args, args.lod_mode.as_str(), pair.pair_id))
        .transpose()
        .map_err(ConfigError::Lod)?;
    let mut cfg = RegenConfig::new(&request, paths.clone(), lod_settings).map_err(|error| ConfigError::Options(error.to_string()))?;
    if let Some(path) = &args.nif_record_inputs {
        cfg.options.nif_record_inputs = Some(path.clone());
    }
    Ok(cfg)
}

fn dispatch(app: &AppPaths, args: &Args, pair: &'static SourcePair, paths: &RegenPaths, runner: &Runner) -> i32 {
    let mut paths = paths.clone();
    match paths.mount_target_archives() {
        Ok(store) => log::info!(
            "target archives: {} {} archive(s), {} files, read in place at {}",
            store.archive_paths().len(),
            pair.target_game,
            store.asset_count(),
            store.data_root().display()
        ),
        Err(error) => {
            log::error!("{error}");
            return 2;
        }
    }
    let paths = &paths;
    log::info!("run diagnostics: {}", paths.diagnostics_root.as_deref().unwrap_or(Path::new("")).display());
    let _peak_memory = paths.diagnostics_root.as_deref().map(|dir| PeakMemorySampler::start(dir.join("peak_memory.json")));
    let on_off = |b: bool| if b { "on" } else { "off" };
    log::info!(
        "native assets: {}, replace FO4 materials: {}, upgrade FO4 materials: {}, frame power armor: {}",
        on_off(args.native_assets),
        on_off(args.replace_fo4_materials),
        on_off(args.upgrade_fo4_materials),
        on_off(args.frame_power_armor)
    );
    if let Some(filter) = &args.drop_trace {
        log::info!(
            "--drop-trace active (filter={filter}) -> {}",
            paths.diagnostics_root.as_deref().unwrap_or(Path::new("")).join("drop_trace.log").display()
        );
    }
    match regen_config(app, args, pair, paths) {
        Ok(cfg) if pair.pair_id == PairId::FolonFo4 => {
            let companions = || deploy_companions_after_output(app, args, paths, runner);
            finish_deployed(&crate::regen::london::run(paths, &cfg.options, runner), "London Immigration", true, &companions)
        }
        Ok(cfg) => run_config(&cfg, runner, &|| deploy_companions_after_output(app, args, paths, runner)),
        Err(ConfigError::Options(message)) => {
            log::error!("{message}");
            2
        }
        Err(ConfigError::Lod(error)) => finish(&Err(error), "", false),
    }
}

/// Installs the companions the app would for this pair; a deploy error fails the run, as in the app.
fn deploy_companions_after_output(app: &AppPaths, args: &Args, paths: &RegenPaths, runner: &Runner) -> i32 {
    match deploy_regen_companions(app.app_root(), paths, &run_request(args), Some(runner)) {
        Ok(_) => 0,
        Err(error) => {
            log::error!("Deploy companion mods: {error}");
            2
        }
    }
}

/// `finish`, then the companion install when the output really went out.
fn finish_deployed(result: &Result<RegenResult, RegenError>, label: &str, show_warnings: bool, companions: &dyn Fn() -> i32) -> i32 {
    let code = finish(result, label, show_warnings);
    if matches!(result, Ok(r) if r.deployed) { code.max(companions()) } else { code }
}

/// Runs the mode `cfg` selects; `companions` is what a deploying mode runs once its output is out.
fn run_config(cfg: &RegenConfig, runner: &Runner, companions: &dyn Fn() -> i32) -> i32 {
    let backend = NativeRegenBackend::default();
    let paths = &cfg.paths;
    let resume = |start_phase: ResumePhase, options: RegenOptions| {
        run_resume_from_phase(
            paths,
            options,
            ResumeArgs {
                pair: Some(cfg.pair),
                start_phase,
                phases: cfg.phases.clone(),
                lod_settings: cfg.lod_settings.clone(),
                lod_worldspaces: None,
                timing: None,
                plugin_names: Some(cfg.plugin_names.clone()),
            },
            runner,
            &backend,
        )
    };
    let options = cfg.options.clone();
    let logged_on_success = |code: i32, message: &str| {
        if code == 0 {
            log::info!("{message}");
        }
        code
    };

    if matches!(
        cfg.mode,
        RunMode::ScriptsOnly
            | RunMode::NifsOnly
            | RunMode::AssetsOnly
            | RunMode::UpgradeMaterialsOnly
    ) && let Err(error) = refuse_deleted_loose_tree(&paths.output_root, "run a partial rebuild")
    {
        return finish(&Err(error), "", false);
    }
    match cfg.mode {
        RunMode::ScriptsOnly => {
            let result = run_scripts_only(paths, options, runner, cfg.pair, cfg.papyrus_compiler, &backend);
            logged_on_success(finish(&result, "scripts-only", false), "done")
        }
        RunMode::Undeploy => finish(&undeploy(paths, Some(cfg.plugin_names.clone()), None), "", false),
        RunMode::DeployExisting => {
            let result =
                deploy_existing(paths, Some(cfg.plugin_names.clone()), options.update_runtime_ini, None, None, None, &backend);
            logged_on_success(finish_deployed(&result, "", false, companions), "deploy-only done")
        }
        RunMode::PrevisOnly => {
            let start = if options.build_precombines { ResumePhase::Precombine } else { ResumePhase::Previs };
            finish_deployed(&resume(start, options), "previs-only", true, companions)
        }
        RunMode::LodOnly => finish_deployed(&resume(ResumePhase::Lodgen, options), "lod-only", true, companions),
        RunMode::NifsOnly => finish(&run_full_regen(paths, options, cfg.full_args(), runner, &backend), "nifs-only", true),
        RunMode::AssetsOnly => {
            let result = run_assets_only(
                paths,
                options,
                cfg.pair,
                runner,
                Some(cfg.plugin_names.clone()),
                cfg.clear_assets,
                &backend,
            );
            finish(&result, "assets-only", false)
        }
        RunMode::UpgradeMaterialsOnly => {
            let upgraded = rerun_fo4_material_upgrade(
                &paths.output_root,
                &paths.target_data_dir,
                Some(&paths.source_data_dir),
                cfg.workers,
                runner,
                paths.target_extracted_dir.as_deref(),
            )
            .and_then(|()| repair_face_heads(&paths.output_root.join("data"), &paths.source_extracted_dir));
            if let Err(e) = upgraded {
                return finish(&Err(e.into()), "", false);
            }
            log::info!("upgrade-materials-only: upgraded FO4 materials");
            if !options.deploy {
                log::info!("upgrade-materials-only done; loose files only (--deploy repacks and deploys)");
                return 0;
            }
            finish_deployed(&resume(ResumePhase::Pack, options), "upgrade-materials-only", false, companions)
        }
        RunMode::PackOnly => logged_on_success(finish(&resume(ResumePhase::Pack, options), "pack-only", true), "pack-only done"),
        _ => full_mode(cfg, runner, &backend, companions),
    }
}

fn full_mode(cfg: &RegenConfig, runner: &Runner, backend: &NativeRegenBackend, companions: &dyn Fn() -> i32) -> i32 {
    let options = cfg.options.clone();
    if options.re_use_land {
        log::info!("--re-use-land: reusing prior LAND/NAVM/NAVI cache; terrain & navmesh regen skipped. Staleness checks are warnings-only (v1).");
    }
    if options.records_only {
        log::info!("--records-only: asset phases and BA2 packing skipped; terrain and precombine/previs stamps come from the previous build in this workspace (or are reported as absent)");
    }
    let code = finish_deployed(&run_full_regen(&cfg.paths, options, cfg.full_args(), runner, backend), "full conversion", true, companions);
    if code == 0 {
        log::info!("done");
    }
    code
}

/// Every pair's resolved and validated arguments, in run order, checked before any pair runs. `Err` is a usage error.
pub fn resolve_steps(args: &Args) -> Result<Vec<(Args, &'static SourcePair)>, String> {
    check_chain_args(args)?;
    run_request(args)
        .pairs()
        .into_iter()
        .map(|pair| {
            let mut step = step_args(args, pair);
            let spec = resolve_pair_args(&mut step)?;
            if step.anim_text_data_native {
                step.generate_anim_text_data = true;
            }
            validate_output_mode(&step)?;
            Ok((step, spec))
        })
        .collect()
}

fn usage_error(message: String) -> i32 {
    eprintln!("bacup-regen: error: {message}");
    2
}

fn check_models(paths: &[PathBuf]) -> i32 {
    let workers = std::thread::available_parallelism().map_or(1, |threads| (threads.get() / 2).max(1));
    match crate::regen::model_check::check_models(paths, workers) {
        Ok(check) => {
            for (model, fault) in &check.faults {
                println!("{model}\t{fault}");
            }
            match check.failure() {
                Some(failure) => {
                    eprintln!("check-models: {failure}");
                    1
                }
                None => {
                    println!("check-models: {} model(s) sound", check.models);
                    0
                }
            }
        }
        Err(error) => {
            eprintln!("check-models: {error}");
            2
        }
    }
}

fn check_converter_ids(path: &Path) -> i32 {
    match release_check(path) {
        Ok(Some((_, check))) if !check.passed() => 1,
        Ok(_) => 0,
        Err(code) => code,
    }
}

/// The release check of a run's converter ids file, printed; `None` when the run took no keyed ids.
fn release_check(path: &Path) -> Result<Option<(String, conv_core::converter_ids::ReleaseCheck)>, i32> {
    use conv_core::converter_ids::{Registry, check_release};
    let run = match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|text| Registry::parse(&text)) {
        Ok(run) => run,
        Err(error) => {
            eprintln!("check-converter-ids: {}: {error}", path.display());
            return Err(2);
        }
    };
    let Some(plugin) = run.entries().first().map(|entry| entry.plugin.clone()) else {
        println!("check-converter-ids: {} holds no keyed ids", path.display());
        return Ok(None);
    };
    let check = check_release(&Registry::shipped(&plugin), &run);
    for problem in check.moved.iter().chain(&check.reused) {
        eprintln!("check-converter-ids: {problem}");
    }
    println!(
        "check-converter-ids: {plugin}: {} moved, {} reused, {} renamed, {} retired, {} new",
        check.moved.len(),
        check.reused.len(),
        check.renamed,
        check.retired,
        check.new
    );
    Ok(Some((plugin, check)))
}

/// `--update-registry`: the run's next registry becomes the shipped one in this checkout, once its ids pass the release
/// check. The next registry is the registry compiled into this build plus the run's new keys, so a shipped file that
/// changed since the build (another run's keys) is refused: rebuild and regen again.
fn update_shipped_registry(mod_root: &Path) -> i32 {
    use conversion_native::window_ids::{NEXT_REGISTRY_FILE, RUN_IDS_FILE};
    let (plugin, check) = match release_check(&mod_root.join(RUN_IDS_FILE)) {
        Ok(Some(found)) => found,
        Ok(None) => return 0,
        Err(code) => return code,
    };
    if !check.passed() {
        eprintln!("bacup-regen: --update-registry: the release check failed; the shipped registry is unchanged");
        return 1;
    }
    if check.new == 0 {
        println!("bacup-regen: --update-registry: {plugin}: no new keys");
        return 0;
    }
    let Some(shipped) = conv_core::converter_ids::Registry::shipped_file(&plugin) else {
        println!("bacup-regen: --update-registry: BACUP ships no registry for {plugin}");
        return 0;
    };
    let Some(checkout) = find_project_root(Some(&AppPaths::exe_dir())) else {
        eprintln!("bacup-regen: --update-registry: run it from the checkout whose registry it should update");
        return 1;
    };
    let shipped = checkout.join(shipped);
    match std::fs::read_to_string(mod_root.join(NEXT_REGISTRY_FILE)).map_err(|e| e.to_string()).and_then(|next| write_next_registry(&next, &shipped)) {
        Ok(()) => {
            println!("bacup-regen: --update-registry: {plugin}: {} new keys written to {}", check.new, shipped.display());
            0
        }
        Err(error) => {
            eprintln!("bacup-regen: --update-registry: {}: {error}", shipped.display());
            1
        }
    }
}

/// Writes `next` over `shipped` when it only appends to it.
fn write_next_registry(next: &str, shipped: &Path) -> Result<(), String> {
    let current = crate::util::named_fs::read_to_string(shipped).map_err(|e| e.to_string())?;
    if !next.starts_with(&current) {
        return Err("changed since this bacup-regen was built; rebuild it and regen again".into());
    }
    std::fs::write(shipped, next).map_err(|e| e.to_string())
}

pub fn main_with<I, T>(argv: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let matches = match build_command().try_get_matches_from(argv) {
        Ok(m) => m,
        Err(e) => e.exit(),
    };
    if let Some(import) = matches.subcommand_matches("unreal-import") {
        return crate::unreal_import::cli_run(import);
    }
    if let Some(plan) = matches.subcommand_matches("unreal-world-plan") {
        return crate::unreal_import::world_plan_run(plan);
    }
    if let Some(lod) = matches.subcommand_matches("load-order-lod") {
        return crate::regen::load_order_lod::cli_run(lod);
    }
    if let Some(check) = matches.subcommand_matches("check-converter-ids") {
        return check_converter_ids(check.get_one::<PathBuf>("run").expect("required"));
    }
    if let Some(check) = matches.subcommand_matches("check-models") {
        return check_models(&check.get_many::<PathBuf>("path").expect("required").cloned().collect::<Vec<_>>());
    }
    let args = Args::from_matches(&matches);
    if let Some(dir) = &args.taps {
        regen_taps::init(regen_taps::TapConfig::new(dir).with_env_overrides());
    }
    let steps = match resolve_steps(&args) {
        Ok(steps) => steps,
        Err(message) => return usage_error(message),
    };
    if args.check_native {
        println!("native: built into bacup-regen (nothing to check)");
        return 0;
    }
    let pairs: Vec<PairId> = steps.iter().map(|(_, pair)| pair.pair_id).collect();
    let chained = pairs.len() > 1;
    let outcome = chain::run_chain(&pairs, |index, pair| {
        if chained {
            println!("bacup-regen: --pair {} ({}/{})", pair.as_str(), index + 1, pairs.len());
        }
        let (step, spec) = &steps[index];
        match run_pair(step, spec) {
            0 => Ok(()),
            code => {
                if chained {
                    eprintln!("bacup-regen: --pair {} failed (exit code {code}); the remaining pairs did not run", pair.as_str());
                }
                Err(code)
            }
        }
    });
    outcome.err().unwrap_or(0)
}

fn run_pair(args: &Args, pair: &'static SourcePair) -> i32 {
    let app = AppPaths::discover();
    let mod_name = args.mod_name.clone().unwrap_or_else(|| pair.output_mod_name.to_owned());
    let diagnostics_root = match create_run_logs_dir(app.app_root(), &mod_name) {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("bacup-regen: error: {e}");
            return 1;
        }
    };
    let paths = match resolve_regen_paths(&app, args, pair, &mod_name, &diagnostics_root) {
        Ok(paths) => paths,
        Err(Failure::Usage(message)) => return usage_error(message),
        Err(Failure::Crash(message)) => {
            eprintln!("bacup-regen: error: {message}");
            return 1;
        }
    };
    if let Err(e) = std::fs::create_dir_all(&paths.output_root) {
        eprintln!("bacup-regen: error: {e}");
        return 1;
    }
    let _ = log::set_logger(&CONSOLE_LOG);
    let outcome = full_logging_scope_with_drop_trace(
        &diagnostics_root,
        &StdoutRunner::new(false),
        &NativeDropTrace,
        args.drop_trace.as_deref(),
        |_| dispatch(&app, args, pair, &paths, &StdoutRunner::new(true)),
    );
    match outcome {
        Ok(0) if args.update_registry => update_shipped_registry(&paths.output_root),
        Ok(code) => code,
        Err(e) => {
            eprintln!("bacup-regen: error: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;
    use crate::api::RunRequest;
    use crate::real_driver::request_map;

    fn paths() -> RegenPaths {
        let p = PathBuf::from;
        RegenPaths::new(p("x/src"), p("x/src/Data"), p("x/dst/Data"), p("x/ck.ini"), p("x/custom.ini"), p("x/game.ini"), p("x/out"))
    }

    fn cli_config(argv: &[&str]) -> RegenConfig {
        let argv = std::iter::once("bacup-regen").chain(argv.iter().copied());
        let mut args = Args::from_matches(&build_command().try_get_matches_from(argv).unwrap());
        let pair = resolve_pair_args(&mut args).unwrap();
        let Ok(config) = regen_config(&AppPaths::discover(), &args, pair, &paths()) else { panic!("CLI config failed") };
        config
    }

    #[test]
    fn item_progress_prints_every_30_seconds_and_once_when_finished() {
        let runner = StdoutRunner::new(false);
        let at = |done: u64| PhaseProgress { phase_name: "Translate Records".into(), total_items: 100, completed_items: done,
            current_item: "voice.fuz".into(), ..Default::default() };
        let start = std::time::Instant::now();
        let after = |seconds: u64| start + std::time::Duration::from_secs(seconds);
        assert_eq!(runner.progress_line(&at(10), start), None);
        assert_eq!(runner.progress_line(&at(20), after(10)), None);
        assert_eq!(runner.progress_line(&at(40), after(30)).unwrap(), "Translate Records: 40/100 (1.0/s, ~1 min left) voice.fuz");
        assert_eq!(runner.progress_line(&at(50), after(40)), None);
        assert!(runner.progress_line(&at(100), after(45)).unwrap().starts_with("Translate Records: 100/100 (2.0/s)"));
        assert_eq!(runner.progress_line(&at(100), after(90)), None);
    }

    #[test]
    fn nifs_only_selects_meshes_and_keeps_pbr_settings() {
        let cfg = cli_config(&["--nifs-only", "--native-assets", "--pbr-carry", "--replace-fo4-materials"]);
        assert_eq!(cfg.mode, RunMode::NifsOnly);
        let enabled: Vec<_> = serde_json::to_value(&cfg.phases).unwrap().as_object().unwrap().iter()
            .filter(|(_, value)| value.as_bool() == Some(true)).map(|(name, _)| name.clone()).collect();
        assert_eq!(enabled, ["convert_nifs"]);
        assert_eq!(cfg.options.lod_mode, LodMode::None);
        assert_eq!(cfg.options.post_phases_only, Some(vec![]));
        assert!(cfg.options.pbr_carry && cfg.options.native_assets && cfg.options.replace_fo4_materials);
        assert!(!cfg.options.deploy && !cfg.options.export_yaml && !cfg.options.generate_anim_text_data);
        for conflicting in ["--no-nifs", "--assets-only", "--clear-assets", "--records-only", "--pack-only", "--deploy"] {
            assert!(build_command().try_get_matches_from(["bacup-regen", "--nifs-only", conflicting]).is_err());
        }
    }

    #[test]
    fn user_mod_flags_pick_the_game_pair_and_map_onto_the_request() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("Curios.esp");
        std::fs::write(&plugin, conv_core::plugin::Plugin::from_records("Curios.esp", &["Skyrim.esm"], &[]).unwrap().bytes()).unwrap();
        let plugin_text = plugin.to_string_lossy().into_owned();
        let parse = |argv: &[&str]| {
            let argv = std::iter::once("bacup-regen").chain(argv.iter().copied());
            let mut args = Args::from_matches(&build_command().try_get_matches_from(argv).unwrap());
            resolve_pair_args(&mut args).map(|_| args)
        };
        let args = parse(&["--user-mod", &plugin_text]).unwrap();
        assert_eq!((args.pair, args.user_mod_game), (PairId::SkyrimSeFo4, Some(UserModGame::SkyrimSe)));
        assert_eq!(args.mod_name.as_deref(), Some("Curios_FO4"));
        let request = run_request(&args);
        assert_eq!(request.user_mod, Some(UserModSource { plugin: plugin.clone(), game: UserModGame::SkyrimSe, assets_only: false, regen_master_lod: false, maps_dir: None }));
        let config = request_map::regen_config(&request, paths(), None).unwrap();
        assert_eq!(config.plugin_names, ["Curios.esp"]);

        assert!(parse(&["--user-mod", &plugin_text, "--pair", "fnv:fo4"]).is_err());
        assert!(parse(&["--user-mod", &plugin_text, "--pair", "fo3:fo4"]).is_err());
    }

    #[test]
    fn a_user_mod_folder_without_a_plugin_converts_its_assets_for_the_requested_game() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("WAP F4NV Recharger Weaponry - Main file-82044-1-1688898406");
        std::fs::create_dir_all(folder.join("meshes")).unwrap();
        let folder_text = folder.to_string_lossy().into_owned();
        let parse = |argv: &[&str]| {
            let argv = std::iter::once("bacup-regen").chain(argv.iter().copied());
            let mut args = Args::from_matches(&build_command().try_get_matches_from(argv).unwrap());
            resolve_pair_args(&mut args).map(|_| args)
        };
        let error = parse(&["--user-mod", &folder_text]).unwrap_err();
        assert!(error.contains("--user-mod-game"), "no plugin and no pair name the game: {error}");
        let args = parse(&["--user-mod", &folder_text, "--user-mod-game", "fo76"]).unwrap();
        assert_eq!((args.pair, args.user_mod_game, args.user_mod_assets_only), (PairId::Fo76Fo4, Some(UserModGame::Fallout76), true));

        let args = parse(&["--user-mod", &folder_text, "--pair", "fnv:fo4"]).unwrap();
        assert!(args.user_mod_assets_only);
        assert_eq!((args.pair, args.user_mod_game), (PairId::FnvFo4, Some(UserModGame::FalloutNv)));
        assert_eq!(args.mod_name.as_deref(), Some("WAP_F4NV_Recharger_Weaponry_Main_file_FO4"));
        assert_eq!(run_request(&args).user_mod, Some(UserModSource { plugin: folder.clone(), game: UserModGame::FalloutNv, assets_only: true, regen_master_lod: false, maps_dir: None }));

        let args = parse(&["--user-mod", &folder_text, "--user-mod-game", "skyrimse"]).unwrap();
        assert_eq!((args.pair, args.user_mod_assets_only), (PairId::SkyrimSeFo4, true));
        assert!(parse(&["--user-mod", &folder_text, "--pair", "oblivionremastered:fo4"]).is_err(), "classic or Remastered: ask");

        std::fs::write(folder.join("Recharger.esp"), b"").unwrap();
        assert!(parse(&["--user-mod", &folder_text, "--pair", "fnv:fo4"]).unwrap_err().contains("Recharger.esp"));
        assert!(parse(&["--user-mod", &folder_text, "--pair", "fnv:fo4", "--user-mod-assets-only"]).unwrap().user_mod_assets_only);
    }

    #[test]
    fn check_converter_ids_passes_new_keys_and_refuses_a_broken_file() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("converter_ids.tsv");
        std::fs::write(&run, "FFFFFF\tTest.esm\tECZN|test.esm:000800\n").unwrap();
        assert_eq!(main_with(["bacup-regen", "check-converter-ids", run.to_str().unwrap()]), 0);
        std::fs::write(&run, "FFFFFF\tTest.esm\n").unwrap();
        assert_eq!(main_with(["bacup-regen", "check-converter-ids", run.to_str().unwrap()]), 2);
    }

    #[test]
    fn the_next_registry_replaces_the_shipped_one_only_when_it_appends_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let shipped = dir.path().join("FNV.esm.tsv");
        std::fs::write(&shipped, "# header\nFFFFFF\tFNV.esm\tA\n").unwrap();
        write_next_registry("# header\nFFFFFF\tFNV.esm\tA\nFFFFFE\tFNV.esm\tB\n", &shipped).unwrap();
        assert_eq!(std::fs::read_to_string(&shipped).unwrap(), "# header\nFFFFFF\tFNV.esm\tA\nFFFFFE\tFNV.esm\tB\n");
        assert!(write_next_registry("# header\nFFFFFF\tFNV.esm\tA\nFFFFFD\tFNV.esm\tC\n", &shipped).is_err(), "a registry that grew since the build");
        assert!(conv_core::converter_ids::Registry::shipped_file("fnv.ESM").unwrap().ends_with("src/converter_ids/FNV.esm.tsv"));
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert!(checkout.join(conv_core::converter_ids::Registry::shipped_file("fnv.ESM").unwrap()).is_file());
        assert!(conv_core::converter_ids::Registry::shipped_file("MyMod.esp").is_none());
    }

    #[test]
    fn fo4_faces_reach_the_run_request() {
        let matches = |flags: &[&str]| {
            let argv = ["bacup-regen", "--pair", "fnv:fo4"].into_iter().chain(flags.iter().copied());
            build_command().try_get_matches_from(argv)
        };
        let parse = |flags: &[&str]| run_request(&Args::from_matches(&matches(flags).unwrap())).fo4_faces;
        assert_eq!(parse(&[]), Fo4Faces::default());
        assert_eq!(parse(&["--fo4-morph-faces"]), Fo4Faces { morphs: true, fo4_hair: false });
        assert_eq!(parse(&["--fo4-morph-faces", "--fo4-hair"]), Fo4Faces { morphs: true, fo4_hair: true });
        assert!(matches(&["--fo4-hair"]).is_err(), "FO4 hair only applies to FO4 heads");
    }

    #[test]
    fn pair_lists_run_each_pair_with_its_defaults_and_reject_one_pair_options() {
        let parse = |argv: &[&str]| {
            let argv = std::iter::once("bacup-regen").chain(argv.iter().copied());
            build_command().try_get_matches_from(argv).map(|m| Args::from_matches(&m))
        };
        for list in ["fnv:fo4,fo3:fo4", "legends"] {
            let args = parse(&["--pair", list, "--workers", "4", "--deploy"]).unwrap();
            assert_eq!((args.pair, args.chain.as_slice()), (PairId::FnvFo4, &[PairId::Fo3Fo4][..]));
            let steps: Vec<_> = resolve_steps(&args)
                .unwrap()
                .into_iter()
                .map(|(step, pair)| (pair.pair_id, step.mod_name.unwrap(), step.workers, step.deploy, step.chain.len()))
                .collect();
            assert_eq!(
                steps,
                [(PairId::FnvFo4, "FNV".to_owned(), Some(4), true, 0), (PairId::Fo3Fo4, "FO3".to_owned(), Some(4), true, 0)]
            );
        }
        let error = parse(&["--pair", "fo3:fo4,fnv:fo4"]).unwrap_err().to_string();
        assert!(error.contains("fnv:fo4 must come first"), "{error}");
        for extra in [
            &["--mod-name", "X"][..],
            &["--user-mod", "Z:/Mod.esp"],
            &["--taps", "taps"],
            &["--dhat-output", "dhat.json"],
            &["--upgrade-from", "1.0.0"],
            &["--unreal-usmap", "x.usmap"],
        ] {
            let args = parse(&[&["--pair", "legends"][..], extra].concat()).unwrap();
            let error = resolve_steps(&args).unwrap_err();
            assert!(error.contains(extra[0]) && error.contains("applies to one pair"), "{error}");
        }
        let single = resolve_steps(&parse(&["--pair", "fo3:fo4", "--mod-name", "X"]).unwrap()).unwrap();
        assert_eq!((single.len(), single[0].0.mod_name.as_deref()), (1, Some("X")));
    }

    #[test]
    fn start_needs_a_deploy_mode_on_a_fo4_target() {
        let check = |argv: &[&str]| {
            let argv = ["bacup-regen", "--pair", "fnv:fo4"].into_iter().chain(argv.iter().copied());
            let mut args = Args::from_matches(&build_command().try_get_matches_from(argv).unwrap());
            resolve_pair_args(&mut args).unwrap();
            validate_output_mode(&args).map(|()| run_request(&args).tales_config_edits)
        };
        let edit = |id: &str| BTreeMap::from([(NEW_GAME_START_EDIT.to_owned(), id.to_owned())]);
        assert_eq!(check(&["--start", "legends.fnv", "--deploy"]).unwrap(), edit("legends.fnv"));
        assert_eq!(check(&["--start", "vanilla", "--deploy-only"]).unwrap(), edit("vanilla"));
        assert_eq!(check(&["--start", "legends.fo3", "--deploy-to-mo2", "x"]).unwrap(), edit("legends.fo3"));
        assert!(check(&["--deploy"]).unwrap().is_empty());
        for argv in [&["--start", "vanilla"][..], &["--start", "vanilla", "--pack-only"], &["--start", "vanilla", "--deploy-to-mo2", " "]] {
            assert!(check(argv).unwrap_err().contains("--start requires a deploy"), "{argv:?}");
        }
        assert!(check(&["--start", "vanilla", "--undeploy"]).is_err());
        assert!(build_command().try_get_matches_from(["bacup-regen", "--start", "nope", "--deploy"]).is_err());
    }

    #[test]
    fn apply_user_mod_drops_the_merge_and_searches_the_mod_folder_first() {
        let mut paths = paths();
        paths.merge_primary_plugin_paths = vec![PathBuf::from("x/src/Data/FalloutNV.esm")];
        paths.additional_source_asset_roots = vec![PathBuf::from("x/extra")];
        paths.archive_base_name = "FNV".into();
        let user_mod = crate::regen::user_mod::UserModPaths {
            plugin: PathBuf::from("x/mod/Mod.esp"),
            base_plugin: Some(PathBuf::from("x/mods/FNV/FNV.esm")),
            base_masters: vec![("FalloutNV.esm".into(), PathBuf::from("x/src/Data/FalloutNV.esm"))],
            assets_only: false,
            regen_master_lod: false,
            maps_dir: None,
        };
        request_map::apply_user_mod(&mut paths, user_mod.clone());
        assert!(paths.merge_primary_plugin_paths.is_empty());
        assert_eq!(paths.additional_source_asset_roots, [PathBuf::from("x/mod"), PathBuf::from("x/extra")]);
        assert_eq!(paths.archive_name(), "Mod");
        assert_eq!(paths.user_mod, Some(user_mod));
    }

    #[test]
    fn worker_advice_is_the_cli_default() {
        let auto = cli_config(&["--lod-mode", "none"]);
        let explicit = cli_config(&["--lod-mode", "none", "--workers", "99"]);
        let recommendation = crate::util::worker_advice::system_worker_recommendation();
        assert_eq!(auto.workers, recommendation.recommended);
        assert_eq!(crate::regen::options::effective_conversion_workers(auto.options.workers), recommendation.recommended);
        assert_eq!(explicit.workers, 99);
        assert_eq!(crate::regen::options::effective_conversion_workers(explicit.options.workers), 99);
    }

    #[test]
    fn ui_and_cli_build_the_same_regen_config() {
        let cli = cli_config(&["--pair", "fo76:fo4", "--workers", "4", "--lod-mode", "none", "--continue-on-error"]);
        let request = RunRequest { workers: Some(4), lod_mode: Some(LodMode::None), ..RunRequest::default() };
        assert_eq!(request_map::regen_config(&request, paths(), None).unwrap(), cli);

        let cli = cli_config(&[
            "--pair", "fnv:fo4", "--lod-mode", "none", "--write-land-cache", "--no-havok", "--continue-on-error",
        ]);
        let request = RunRequest {
            pair: PairId::FnvFo4,
            lod_mode: Some(LodMode::None),
            write_land_cache: true,
            phases: PhaseToggles { convert_havok: false, ..PhaseToggles::default() },
            ..RunRequest::default()
        };
        assert_eq!(request_map::regen_config(&request, paths(), None).unwrap(), cli);

        let cli = cli_config(&["--pair", "fo3:fo4", "--lod-mode", "none", "--continue-on-error"]);
        let request = RunRequest { pair: PairId::Fo3Fo4, lod_mode: Some(LodMode::None), ..RunRequest::default() };
        assert_eq!(request_map::regen_config(&request, paths(), None).unwrap(), cli);
    }

    #[test]
    fn records_and_land_maps_from_cli_and_request_and_runs_alone() {
        let cli = cli_config(&["--pair", "fnv:fo4", "--lod-mode", "none", "--records-and-land", "--continue-on-error"]);
        assert!(cli.options.records_and_land && !cli.options.records_only);
        let request = RunRequest {
            pair: PairId::FnvFo4,
            lod_mode: Some(LodMode::None),
            records_and_land: true,
            ..RunRequest::default()
        };
        assert_eq!(request_map::regen_config(&request, paths(), None).unwrap(), cli);

        for conflicting in [
            RunRequest { records_only: true, ..request.clone() },
            RunRequest { re_use_land: true, ..request.clone() },
            RunRequest { deploy: true, ..request.clone() },
            RunRequest { mode: RunMode::Upgrade, ..request.clone() },
        ] {
            assert!(request_map::regen_config(&conflicting, paths(), None).is_err(), "{conflicting:?}");
        }
    }
}
