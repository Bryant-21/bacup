//! "Convert your own": one mod from a source game converted on top of a base project for a target game.

use std::path::{Path, PathBuf};

use bacup_driver::{PairId, RunMode};
use bacup_driver::model::source_pairs::get_pair;
use bacup_driver::model::user_mod::{self, UserModGame, UserModInspection, UserModSource};
use dear_app::imgui::Ui;
use ui_kit::widgets::{action_button, begin_form, combo_field, form_row_label, heading, path_row, scaled, toggle, tooltip};

use super::conversion_settings::{grid, legends_rows};
use super::native_materials;
use super::panel_settings::Key;
use crate::actions::Action;
use crate::app::{Cx, PanelState};
use crate::project::{PROFILES, Profile, project_for_pair};

pub const NAV_ID: &str = "own_mod";
pub const NAV_TITLE: &str = "Convert your own";
pub const NAV_ICON: &str = "\u{f0c5}";

#[derive(Default)]
pub struct OwnModState {
    plugin: String,
    game: UserModGame,
    /// Index into `targets(game)`.
    target: usize,
    output_name: String,
    inspection: Option<Result<UserModInspection, String>>,
    /// `plugin` is the mod's folder: convert its assets, build no plugin.
    assets_only: bool,
    /// Generate LOD for the base worlds the mod changes and ship it with the mod.
    regen_master_lod: bool,
    /// A picked folder with several plugins: each one with what reading it found. `plugin` is the folder.
    batch: Vec<(PathBuf, Result<UserModInspection, String>)>,
    /// Whether Fusion Shaders is available for the base project's pair, looked up when the pair changes.
    shaders: Option<(PairId, bool)>,
}

fn native_shown(cx: &Cx, pair: PairId) -> bool {
    native_materials::applies(pair) && crate::menu::developer_options(cx.settings)
}

fn offers_legends_options(state: &OwnModState) -> bool {
    !state.assets_only && matches!(state.pair(), Some(PairId::FnvFo4 | PairId::Fo3Fo4))
}

/// The base-game worlds the picked mod changes: where "Regenerate master LOD" applies.
fn master_worlds(state: &OwnModState) -> &[String] {
    match &state.inspection {
        Some(Ok(info)) if !state.assets_only => &info.master_worlds,
        _ => &[],
    }
}

pub fn targets(game: UserModGame) -> Vec<(&'static Profile, PairId)> {
    game.pairs().into_iter().filter_map(|pair| project_for_pair(pair).map(|profile| (profile, pair))).collect()
}

fn target_label(pair: PairId) -> &'static str {
    let id = get_pair(pair).target_game;
    mk_core::game_profiles::get_profile(id).map_or(id, |profile| profile.display_name)
}

impl OwnModState {
    fn base(&self) -> Option<(&'static Profile, PairId)> {
        targets(self.game).get(self.target).copied()
    }

    fn pair(&self) -> Option<PairId> {
        self.base().map(|(_, pair)| pair)
    }

    fn pick(&mut self, plugin: PathBuf) {
        self.plugin = plugin.display().to_string();
        self.batch.clear();
        if plugin.is_dir() && user_mod::plugins_in(&plugin).is_empty() {
            self.assets_only = true;
            self.inspection = None;
        }
        if self.assets_only {
            self.output_name = default_output_name(&plugin, self.pair());
            return;
        }
        if let Ok(UserModInspection { guessed_game: Some(game), .. }) = user_mod::inspect(&plugin, None) {
            self.game = game;
            self.target = 0;
        }
        self.output_name = default_output_name(&plugin, self.pair());
        self.reinspect();
    }

    fn pick_folder(&mut self, folder: PathBuf) {
        let plugins = user_mod::plugins_in(&folder);
        match plugins.as_slice() {
            [only] => {
                self.assets_only = false;
                self.pick(folder.join(only));
            }
            [] => self.pick(folder),
            _ => {
                self.assets_only = false;
                self.inspection = None;
                self.plugin = folder.display().to_string();
                self.batch = plugins.iter().map(|name| (folder.join(name), Err(String::new()))).collect();
                if let Some(Ok(UserModInspection { guessed_game: Some(game), .. })) =
                    self.batch.iter().map(|(plugin, _)| user_mod::inspect(plugin, None)).find(|found| found.is_ok())
                {
                    self.game = game;
                    self.target = 0;
                }
                self.reinspect();
            }
        }
    }

    fn batch_runs(&self) -> Vec<(PathBuf, String)> {
        let convertible = self.batch.iter().filter(|(_, found)| found.as_ref().is_ok_and(|info| info.other_masters.is_empty()));
        convertible.map(|(plugin, _)| (plugin.clone(), default_output_name(plugin, self.pair()))).collect()
    }

    fn reinspect(&mut self) {
        let pair = self.pair();
        for (plugin, found) in &mut self.batch {
            *found = user_mod::inspect(plugin, pair).map_err(|e| e.to_string());
        }
        if !self.plugin.is_empty() && !self.assets_only && self.batch.is_empty() {
            self.inspection = Some(user_mod::inspect(Path::new(&self.plugin), self.pair()).map_err(|e| e.to_string()));
        }
    }

    fn set_game(&mut self, game: UserModGame) {
        self.game = game;
        // Its players make no plugins, so a picked plugin goes.
        if !game.has_plugins() && !self.assets_only {
            self.assets_only = true;
            self.plugin.clear();
            self.inspection = None;
            self.batch.clear();
        }
        self.set_target(0);
    }

    fn set_target(&mut self, target: usize) {
        let was_default = self.output_name == default_output_name(Path::new(&self.plugin), self.pair());
        self.target = target;
        if was_default {
            self.output_name = default_output_name(Path::new(&self.plugin), self.pair());
        }
        self.reinspect();
    }
}

fn default_output_name(plugin: &Path, pair: Option<PairId>) -> String {
    let target = pair.map_or("", |pair| get_pair(pair).target_game);
    format!("{}_{}", user_mod::source_stem(plugin), target.to_uppercase())
}

fn blocker(state: &OwnModState) -> Option<String> {
    let Some((base, _)) = state.base() else {
        return Some(format!("No target game converts {} mods yet.", state.game.label()));
    };
    if base.coming_soon() {
        return Some(format!("Converting {} mods is coming soon.", state.game.label()));
    }
    if !state.batch.is_empty() {
        return state.batch_runs().is_empty().then(|| "None of the folder's plugins can be converted: each needs other mods.".into());
    }
    if state.assets_only {
        return if !Path::new(state.plugin.trim()).is_dir() {
            Some("Pick the mod's folder.".into())
        } else if state.output_name.trim().is_empty() {
            Some("Enter an output name.".into())
        } else {
            None
        };
    }
    match &state.inspection {
        None => Some("Pick a mod plugin.".into()),
        Some(Err(error)) => Some(format!("Cannot read the plugin: {error}")),
        Some(Ok(info)) if !info.other_masters.is_empty() => Some(format!(
            "This mod needs other mods ({}). Only mods that need just the base game can be converted.",
            info.other_masters.join(", ")
        )),
        Some(Ok(_)) if state.output_name.trim().is_empty() => Some("Enter an output name.".into()),
        Some(Ok(_)) => None,
    }
}

/// True once a run started: the caller leaves this screen for the base project's view.
pub fn draw(ui: &Ui, cx: &mut Cx, state: &mut OwnModState, panels: &mut [PanelState], run_active: bool) -> bool {
    heading(ui, NAV_TITLE, 17.0);
    ui.text_wrapped(
        "Convert a single mod to run in another game. Pick the game the mod was made for, then the game to \
         convert it to. The converted mod is a separate plugin that loads after the base game you converted \
         with BACUP.",
    );
    ui.spacing();

    let games: Vec<&str> = UserModGame::ALL.iter().map(|game| game.label()).collect();
    let target_labels: Vec<&str> = targets(state.game).into_iter().map(|(_, pair)| target_label(pair)).collect();
    {
        let _forced = ui.begin_disabled_with_cond(!state.game.has_plugins());
        if toggle(ui, "Assets only (meshes, textures, materials, sounds; no plugin)##own_mod_assets_only", &mut state.assets_only) {
            state.plugin.clear();
            state.inspection = None;
        }
    }
    begin_form(ui, "##own_mod_form", scaled(ui, 140.0), || {
        let label = if state.assets_only { "Mod folder" } else { "Mod plugin" };
        if path_row(ui, label, &mut state.plugin) {
            let picked = if state.assets_only {
                ui_kit::dialogs::pick_folder("Select the mod's folder", &state.plugin)
            } else {
                ui_kit::dialogs::pick_file("Select the mod's plugin", &[("Plugins", "*.esp;*.esm;*.esl")], &state.plugin)
            };
            if let Some(picked) = picked {
                state.pick(picked);
            }
        } else if ui.is_item_deactivated_after_edit() {
            let typed = PathBuf::from(state.plugin.trim());
            state.pick(typed);
        }
        // Texture and mesh mods often ship no plugin, so the file picker above has nothing to pick.
        if !state.assets_only {
            form_row_label(ui, "");
            if ui.small_button("Pick the mod's folder instead…##own_mod_folder")
                && let Some(folder) = ui_kit::dialogs::pick_folder("Select the mod's folder", &state.plugin)
            {
                state.pick_folder(folder);
            }
        }
        let mut game = UserModGame::ALL.iter().position(|game| *game == state.game).unwrap_or(0);
        if combo_field(ui, "Source game", &games, &mut game) {
            state.set_game(UserModGame::ALL[game]);
        }
        let mut target = state.target;
        if combo_field(ui, "Target game", &target_labels, &mut target) {
            state.set_target(target);
        }
        if state.batch.is_empty() {
            form_row_label(ui, "Output name");
            ui.set_next_item_width(-1.0);
            ui.input_text("##own_mod_output", &mut state.output_name).build();
        }
    });
    if !state.batch.is_empty() {
        ui.text_wrapped("Each plugin converts on its own, one after another, into its own mod:");
        let runs = state.batch_runs();
        for (plugin, found) in &state.batch {
            let name = plugin.file_name().unwrap_or_default().to_string_lossy();
            match (found, runs.iter().find(|(run, _)| run == plugin)) {
                (_, Some((_, output))) => ui.text(format!("{name} -> {output}")),
                (Ok(info), None) => ui.text_disabled(format!("{name}: skipped, needs {}", info.other_masters.join(", "))),
                (Err(error), None) => ui.text_disabled(format!("{name}: skipped, cannot read it ({error})")),
            }
        }
    }

    ui.spacing();
    if let Some(Ok(info)) = &state.inspection {
        let masters = if info.masters.is_empty() { "none".to_owned() } else { info.masters.join(", ") };
        ui.text_wrapped(format!("Masters: {masters}"));
    }
    let worlds = master_worlds(state).join(", ");
    if !worlds.is_empty() {
        toggle(ui, "Regenerate master LOD##own_mod_master_lod", &mut state.regen_master_lod);
        tooltip(
            ui,
            "Builds distant LOD for these base-game worldspaces with the converted base and this mod, and ships it with \
             the mod so its folder overrides the base LOD. When several mods change the same world, the Load Order LOD \
             tool (Tools menu) is the better choice: it combines every mod's changes.",
        );
        ui.same_line();
        ui.text_disabled(format!("Changes: {worlds}"));
    }
    if let Some((base, pair)) = state.base()
        && (offers_legends_options(state) || native_shown(cx, pair))
    {
        // The run takes these from the base project's own settings, so the mod converts like the base game.
        let index = PROFILES.iter().position(|profile| profile.id == base.id).expect("every base project has a panel");
        let settings = panels[index].settings(cx.store, cx.settings, base.id);
        ui.text_disabled(format!("{} settings, shared with its conversion:", base.title));
        if native_shown(cx, pair) {
            if state.shaders.is_none_or(|(known, _)| known != pair) {
                let deploy = cx.services.deploy_state(&settings.build_request(RunMode::Full));
                state.shaders = Some((pair, deploy.is_ok_and(|deploy| deploy.fusion_shaders_available)));
            }
            let available = settings.pbr_without_shaders || state.shaders.is_some_and(|(_, available)| available);
            native_materials::shaders_flag(ui, cx, settings, available, Key::NativeAssets, "Native PBR Materials##own_mod_native",
                "On = the mod keeps its PBR materials and textures for Fusion Shaders; Off = they become standard Fallout 4 \
                 materials. Match how you converted the base game, or the mod's textures will not fit its materials.",
                |s| &mut s.native_assets);
        }
        if offers_legends_options(state) {
            grid(ui, "##own_mod_legends", || legends_rows(ui, cx, settings));
        }
    }
    if state.assets_only {
        ui.text_wrapped(
            "Converts every mesh, texture, material and sound in the folder and its archives. No plugin is built, \
             so the converted files are installed loose.",
        );
        if state.game == UserModGame::Starfield {
            ui.text_wrapped("Sounds and voice lines that replace Starfield's own need a Starfield you converted with BACUP, which tells their new names.");
        }
    } else if let Some((base, _)) = state.base() {
        ui.text_wrapped(format!(
            "Uses \"{}\" if you converted it: the mod's references to {} records point at that conversion. \
             Without it, those references are removed (the log says how many).",
            base.title, base.source_label
        ));
    }
    if !state.game.has_plugins() {
        ui.text_disabled(format!("{} has no player plugins: pick the mod's folder (loose files or .ba2 archives).", state.game.label()));
    }
    if state.game == UserModGame::Oblivion {
        ui.text_disabled("Classic Oblivion mods master on the converted Oblivion Remastered game.");
    }

    let problem = blocker(state);
    if let Some(problem) = &problem {
        ui.text_disabled(problem);
    }
    ui.spacing();
    let enabled = problem.is_none() && !run_active;
    if action_button(ui, "Convert mod##own_mod", true, 0.0, 0.0, "", enabled)
        && let Some((base, pair)) = state.base()
    {
        let regen_master_lod = state.regen_master_lod && !master_worlds(state).is_empty();
        let source = |plugin| UserModSource { plugin, game: state.game, assets_only: state.assets_only, regen_master_lod, maps_dir: None };
        let mods = if state.batch.is_empty() {
            vec![(source(PathBuf::from(state.plugin.trim())), state.output_name.trim().to_owned())]
        } else {
            state.batch_runs().into_iter().map(|(plugin, output)| (source(plugin), output)).collect()
        };
        cx.actions.push(Action::StartUserMods(base.id, pair, mods));
        cx.actions.push(Action::SwitchProject(base.id));
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_source_game_has_a_target_and_fallout4_mods_go_to_starfield() {
        for game in UserModGame::ALL {
            let labels: Vec<&str> = targets(game).into_iter().map(|(_, pair)| target_label(pair)).collect();
            let expected = if game == UserModGame::Fallout4 { "Starfield" } else { "Fallout 4" };
            assert!(labels.contains(&expected), "{game:?}: {labels:?}");
        }
    }

    #[test]
    fn convert_is_blocked_until_a_plugin_with_only_base_masters_is_picked() {
        let mut state = OwnModState::default();
        assert!(blocker(&state).is_some());
        state.inspection = Some(Ok(UserModInspection { other_masters: vec!["Other.esp".into()], ..Default::default() }));
        state.output_name = "Mod_FO4".into();
        assert!(blocker(&state).unwrap().contains("Other.esp"));
        state.inspection = Some(Ok(UserModInspection::default()));
        assert_eq!(blocker(&state), None);
        for soon in [UserModGame::Oblivion, UserModGame::OblivionRemastered, UserModGame::Fallout4] {
            state.game = soon;
            assert!(blocker(&state).unwrap().contains("coming soon"));
        }
        state.game = UserModGame::default();
        state.assets_only = true;
        state.plugin = "Z:/no such folder".into();
        assert_eq!(blocker(&state).as_deref(), Some("Pick the mod's folder."));
        state.plugin = std::env::temp_dir().display().to_string();
        assert_eq!(blocker(&state), None);
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("WAP Recharger - Main file-82044-1-1688898406");
        std::fs::create_dir_all(&folder).unwrap();
        let mut picked = OwnModState::default();
        picked.pick(folder.clone());
        assert!(picked.assets_only, "a folder with no plugin is picked as assets only");
        let mut by_folder = OwnModState::default();
        by_folder.pick_folder(folder.clone());
        assert!(by_folder.assets_only && by_folder.batch.is_empty());
        std::fs::write(folder.join("WAP.esp"), b"").unwrap();
        by_folder.pick_folder(folder.clone());
        assert!(!by_folder.assets_only, "a folder with one plugin picks that plugin");
        assert_eq!(Path::new(&by_folder.plugin), folder.join("WAP.esp"));
        std::fs::write(folder.join("WAP - Patch.esp"), b"").unwrap();
        by_folder.pick_folder(folder.clone());
        assert_eq!(by_folder.batch.len(), 2, "a folder with several plugins converts each");
        // Only plugins that master on the base game alone run; the rest are listed as skipped.
        by_folder.batch[0].1 = Ok(UserModInspection::default());
        by_folder.batch[1].1 = Ok(UserModInspection { other_masters: vec!["WAP.esp".into()], ..Default::default() });
        let runs = by_folder.batch_runs();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].0, by_folder.batch[0].0);
        assert_eq!(blocker(&by_folder), None);
        by_folder.batch[0].1 = Err("bad".into());
        assert!(blocker(&by_folder).unwrap().contains("None of the folder's plugins"));
        assert_eq!(picked.output_name, "WAP Recharger - Main file_FO4");
        assert_eq!(default_output_name(Path::new("C:/mods/My Mod.esp"), state.pair()), "My Mod_FO4");
        let fo3 = targets(UserModGame::ALL.into_iter().find(|game| game.pairs() == [PairId::Fo3Fo4]).unwrap());
        assert_eq!(fo3.iter().map(|(base, pair)| (base.id, *pair)).collect::<Vec<_>>(), [("wasteland", PairId::Fo3Fo4)]);
    }

    #[test]
    fn fallout76_mods_convert_as_assets_only() {
        let mut state = OwnModState { plugin: "C:/mods/Some.esp".into(), ..Default::default() };
        state.set_game(UserModGame::Fallout76);
        assert!(state.assets_only && state.plugin.is_empty(), "a picked plugin goes");
        assert_eq!(state.pair(), Some(PairId::Fo76Fo4));
        assert!(native_materials::applies(PairId::Fo76Fo4), "the Native PBR Materials toggle shows");
    }

    #[test]
    fn legends_options_are_offered_for_fallout_new_vegas_and_3_plugins_only() {
        let offered = |game, assets_only| offers_legends_options(&OwnModState { game, assets_only, ..Default::default() });
        assert!(offered(UserModGame::FalloutNv, false) && offered(UserModGame::Fallout3, false));
        assert!(!offered(UserModGame::FalloutNv, true), "an assets-only conversion has no NPC or power armor records");
        assert!(!offered(UserModGame::SkyrimSe, false) && !offered(UserModGame::Fallout4, false));
    }
}
