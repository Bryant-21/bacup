//! Skeleton/body preset picker for weight_painter, bone_editor and aligner.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use dear_app::imgui::Ui;
use mk_core::settings::ToolkitSettings;
use nif_core_native::skinning::skeleton_profiles::{SKELETON_PROFILES, SkeletonProfile, profiles_for};

const ERROR: [f32; 4] = [0.9, 0.4, 0.3, 1.0];
const OK: [f32; 4] = [0.4, 0.9, 0.4, 1.0];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetLoad {
    /// Empty when the profile has no HKX skeleton.
    pub skeleton_hkx: PathBuf,
    pub skeleton_nif: Option<PathBuf>,
    pub body_nifs: Vec<PathBuf>,
    pub game: String,
}

pub type OnLoad = Box<dyn FnMut(&PresetLoad) -> anyhow::Result<()>>;

pub struct ReferenceBodyPanel {
    on_load: OnLoad,
    game_ids: Vec<&'static str>,
    game_idx: usize,
    category_idx: usize,
    profile_idx: usize,
    variant_idx: usize,
    /// 0 = male, 1 = female.
    gender_idx: usize,
    part_flags: HashMap<&'static str, bool>,
    status: String,
    status_is_error: bool,
}

impl ReferenceBodyPanel {
    /// `games` restricts the game list (e.g. `["fo4"]` for Havok-only tools); `None` = every game with profiles.
    pub fn new(on_load: OnLoad, games: Option<&[&str]>) -> Self {
        let game_ids = SKELETON_PROFILES
            .iter()
            .map(|(game, _)| *game)
            .filter(|game| games.is_none_or(|wanted| wanted.contains(game)))
            .collect();
        let mut panel = Self {
            on_load,
            game_ids,
            game_idx: 0,
            category_idx: 0,
            profile_idx: 0,
            variant_idx: 0,
            gender_idx: 1,
            part_flags: HashMap::new(),
            status: String::new(),
            status_is_error: false,
        };
        panel.refresh_parts();
        panel
    }

    pub fn draw(&mut self, ui: &Ui, settings: &ToolkitSettings) {
        let game_labels: Vec<String> = self.game_ids.iter().map(|g| g.to_uppercase()).collect();
        if game_labels.is_empty() {
            ui.text_colored(ERROR, "No profiles");
            return;
        }
        if ui.combo_simple_string("Game##ref_body", &mut self.game_idx, &game_labels) {
            (self.category_idx, self.profile_idx, self.variant_idx) = (0, 0, 0);
            self.refresh_parts();
        }
        let game = self.game_ids[self.game_idx];
        let Some(profiles) = profiles_for(game).filter(|p| !p.is_empty()) else {
            ui.text_colored(ERROR, "No profiles");
            return;
        };

        let categories = categories(profiles);
        if self.category_idx >= categories.len() {
            self.category_idx = 0;
        }
        if ui.combo_simple_string("Category##ref_body", &mut self.category_idx, &categories) {
            (self.profile_idx, self.variant_idx) = (0, 0);
            self.refresh_parts();
        }
        let in_category = profiles_in(profiles, categories[self.category_idx]);
        if self.profile_idx >= in_category.len() {
            self.profile_idx = 0;
        }
        let profile_labels: Vec<String> = in_category.iter().map(|p| profile_label(p)).collect();
        if ui.combo_simple_string("Type##ref_body", &mut self.profile_idx, &profile_labels) {
            self.variant_idx = 0;
            self.refresh_parts();
        }
        let profile = in_category[self.profile_idx];

        let variant_display: Vec<&str> = profile.variant_labels.iter().map(|(_, label)| *label).collect();
        let current_variant = if variant_display.is_empty() {
            None
        } else {
            if self.variant_idx >= variant_display.len() {
                self.variant_idx = 0;
            }
            if ui.combo_simple_string("Variant##ref_body", &mut self.variant_idx, &variant_display) {
                self.refresh_parts();
            }
            Some(profile.variant_labels[self.variant_idx].0)
        };

        let gendered = has_gendered(profile);
        if gendered && ui.combo_simple_string("Gender##ref_body", &mut self.gender_idx, &["Male", "Female"]) {
            self.refresh_parts();
        }

        let visible = visible_parts(profile, gendered, current_variant, self.gender_idx);
        if !visible.is_empty() {
            ui.text("Parts:");
            ui.same_line();
            let all = ui.small_button("All##ref_body");
            ui.same_line();
            let none = ui.small_button("None##ref_body");
            if all || none {
                visible.iter().for_each(|k| _ = self.part_flags.insert(k, all));
            }
            for &part in &visible {
                let checked = self.part_flags.entry(part).or_insert(true);
                ui.checkbox(format!("{}##ref_{part}", strip_part_display(part, profile.variant_labels)), checked);
            }
        }

        ui.spacing();
        let any_selected = visible.iter().any(|k| self.part_flags.get(k).copied().unwrap_or(true));
        let clicked = {
            let _disabled = ui.begin_disabled_with_cond(!any_selected);
            ui.button_with_size("Load Preset##ref_body", [-1.0, 0.0])
        };
        if clicked {
            let extracted = settings.get_game_paths(game).get("extracted_dir").and_then(|v| v.as_str()).unwrap_or("").to_owned();
            self.load(game, profile, &visible, Path::new(&extracted));
        }

        if !self.status.is_empty() {
            ui.text_colored(if self.status_is_error { ERROR } else { OK }, &self.status);
        }
    }

    pub fn status(&self) -> (&str, bool) {
        (&self.status, self.status_is_error)
    }

    fn load(&mut self, game: &str, profile: &SkeletonProfile, visible: &[&'static str], extracted: &Path) {
        if extracted.as_os_str().is_empty() || !extracted.is_dir() {
            return self.fail(format!("No extracted_dir for {} \u{2014} configure in Settings > Paths", game.to_uppercase()));
        }
        let selected: Vec<(&str, &str)> = visible
            .iter()
            .filter(|k| self.part_flags.get(*k).copied().unwrap_or(true))
            .filter_map(|k| profile.body_parts.iter().find(|(part, _)| part == k).copied())
            .collect();
        let (found, missing): (Vec<_>, Vec<_>) = selected.iter().partition(|(_, rel)| extracted.join(rel).exists());
        let missing: Vec<&str> = missing.iter().map(|(key, _)| *key).collect();
        if !missing.is_empty() {
            log::warn!(target: "ui.shared.reference_body_panel", "Missing body part NIFs: {missing:?}");
        }
        if found.is_empty() {
            return self.fail(format!("No body part NIFs found (missing: {})", missing.join(", ")));
        }
        let skeleton_hkx = if profile.skeleton_hkx.is_empty() { PathBuf::new() } else { extracted.join(profile.skeleton_hkx) };
        if !profile.skeleton_hkx.is_empty() && !skeleton_hkx.exists() {
            return self.fail(format!("Skeleton HKX not found: {}", profile.skeleton_hkx));
        }
        log::info!(
            target: "ui.shared.reference_body_panel",
            "Loading preset {game}/{}: {} parts, skeleton={}",
            profile.key,
            found.len(),
            profile.skeleton_hkx
        );
        let request = PresetLoad {
            skeleton_hkx,
            skeleton_nif: (!profile.skeleton_nif.is_empty()).then(|| extracted.join(profile.skeleton_nif)),
            body_nifs: found.iter().map(|(_, rel)| extracted.join(rel)).collect(),
            game: game.to_owned(),
        };
        match (self.on_load)(&request) {
            Ok(()) => {
                let parts: Vec<String> = selected.iter().map(|(k, _)| strip_part_display(k, profile.variant_labels)).collect();
                self.status = format!("Loaded: {}", parts.join(", "));
                if !missing.is_empty() {
                    self.status += &format!(" (missing: {})", missing.join(", "));
                }
                self.status_is_error = !missing.is_empty();
            }
            Err(err) => {
                log::error!(target: "ui.shared.reference_body_panel", "Failed to load preset: {err:#}");
                self.fail(format!("Error: {err}"));
            }
        }
    }

    fn fail(&mut self, status: String) {
        (self.status, self.status_is_error) = (status, true);
    }

    fn refresh_parts(&mut self) {
        self.status.clear();
        self.part_flags.clear();
        let Some(profiles) = self.game_ids.get(self.game_idx).and_then(|g| profiles_for(g)) else { return };
        let categories = categories(profiles);
        if categories.is_empty() {
            return;
        }
        if self.category_idx >= categories.len() {
            self.category_idx = 0;
        }
        let in_category = profiles_in(profiles, categories[self.category_idx]);
        if self.profile_idx >= in_category.len() {
            self.profile_idx = 0;
        }
        let profile = in_category[self.profile_idx];
        if self.variant_idx >= profile.variant_labels.len() {
            self.variant_idx = 0;
        }
        let variant = profile.variant_labels.get(self.variant_idx).map(|(key, _)| *key);
        self.part_flags = visible_parts(profile, has_gendered(profile), variant, self.gender_idx).into_iter().map(|k| (k, true)).collect();
    }
}

fn category(profile: &SkeletonProfile) -> &'static str {
    if profile.category.is_empty() { "Other" } else { profile.category }
}

/// Unique categories in profile order.
pub fn categories(profiles: &[SkeletonProfile]) -> Vec<&'static str> {
    let mut seen = Vec::new();
    for profile in profiles {
        if !seen.contains(&category(profile)) {
            seen.push(category(profile));
        }
    }
    seen
}

fn profiles_in<'a>(profiles: &'a [SkeletonProfile], wanted: &str) -> Vec<&'a SkeletonProfile> {
    profiles.iter().filter(|p| category(p) == wanted).collect()
}

fn profile_label(profile: &SkeletonProfile) -> String {
    if profile.display_name.is_empty() { title_case(&profile.key.replace('_', " ")) } else { profile.display_name.to_owned() }
}

fn has_gendered(profile: &SkeletonProfile) -> bool {
    profile.body_parts.iter().any(|(k, _)| k.starts_with("male_") || k.starts_with("female_"))
}

/// The selected variant's parts, the selected gender's parts, and unprefixed parts.
pub fn visible_parts(profile: &SkeletonProfile, gendered: bool, variant: Option<&str>, gender_idx: usize) -> Vec<&'static str> {
    let gender_prefix = if gender_idx == 0 { "male_" } else { "female_" };
    profile
        .body_parts
        .iter()
        .map(|(k, _)| *k)
        .filter(|k| {
            let part_variant = profile.variant_labels.iter().map(|(vk, _)| *vk).find(|vk| k.strip_prefix(vk).is_some_and(|rest| rest.starts_with('_')));
            match part_variant {
                Some(pv) => Some(pv) == variant,
                None if k.starts_with("male_") || k.starts_with("female_") => gendered && k.starts_with(gender_prefix),
                None => true,
            }
        })
        .collect()
}

pub fn strip_part_display(part: &str, variant_labels: &[(&str, &str)]) -> String {
    let mut display = part;
    if let Some(rest) = variant_labels.iter().find_map(|(vk, _)| display.strip_prefix(vk).and_then(|r| r.strip_prefix('_'))) {
        display = rest;
    }
    if let Some(rest) = ["male_", "female_"].iter().find_map(|p| display.strip_prefix(p)) {
        display = rest;
    }
    title_case(&display.replace('_', " "))
}

/// Matches Python's `str.title`.
fn title_case(text: &str) -> String {
    let mut prev_alpha = false;
    text.chars()
        .flat_map(|c| {
            let out: Vec<char> = if prev_alpha { c.to_lowercase().collect() } else { c.to_uppercase().collect() };
            prev_alpha = c.is_alphabetic();
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fo4(key: &str) -> &'static SkeletonProfile {
        profiles_for("fo4").unwrap().iter().find(|p| p.key == key).unwrap()
    }

    #[test]
    fn visible_parts_follow_variant_and_keep_unprefixed() {
        let profile = SkeletonProfile {
            key: "pa",
            display_name: "",
            category: "",
            skeleton_hkx: "",
            skeleton_nif: "",
            variant_labels: &[("t45", "T-45"), ("t60", "T-60")],
            body_parts: &[("frame", "f.nif"), ("t45_torso", "a.nif"), ("t60_torso", "b.nif"), ("male_body", "m.nif")],
            bone_signatures: &[],
        };
        assert_eq!(visible_parts(&profile, true, Some("t60"), 0), ["frame", "t60_torso", "male_body"]);
        assert_eq!(visible_parts(&profile, false, Some("t45"), 0), ["frame", "t45_torso"]);
        assert_eq!(profile_label(&profile), "Pa");
        assert_eq!(categories(std::slice::from_ref(&profile)), ["Other"]);
    }

    #[test]
    fn strip_part_display_drops_prefixes_and_title_cases() {
        assert_eq!(strip_part_display("female_back_of_Helmet", &[]), "Back Of Helmet");
        assert_eq!(strip_part_display("t60_male_left_arm", &[("t60", "T-60")]), "Left Arm");
        assert_eq!(strip_part_display("frame", &[("t60", "T-60")]), "Frame");
        assert_eq!(title_case("1st person"), "1St Person");
    }

    #[test]
    fn load_reports_missing_dir_and_calls_back_with_found_parts() {
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = calls.clone();
        let mut panel = ReferenceBodyPanel::new(Box::new(move |req| {
            sink.borrow_mut().push(req.clone());
            Ok(())
        }), Some(&["fo4"]));
        let human = fo4("human");
        let visible = visible_parts(human, true, None, 1);

        panel.load("fo4", human, &visible, Path::new(""));
        assert_eq!(panel.status(), ("No extracted_dir for FO4 \u{2014} configure in Settings > Paths", true));

        let root = std::env::temp_dir().join(format!("toolkit_shell_reference_body_{}", std::process::id()));
        for rel in [human.skeleton_hkx, "meshes/actors/character/characterassets/femalebody.nif"] {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        panel.load("fo4", human, &visible, &root);
        let (status, is_error) = panel.status();
        assert!(status.starts_with("Loaded: Body, Hands, Helmet, Back Of Helmet, Eyes (missing: female_hands"), "{status}");
        assert!(is_error);
        let call = &calls.borrow()[0];
        assert_eq!(call.body_nifs, [root.join("meshes/actors/character/characterassets/femalebody.nif")]);
        assert_eq!(call.skeleton_hkx, root.join(human.skeleton_hkx));
        assert_eq!(call.game, "fo4");
        let _ = std::fs::remove_dir_all(&root);
    }
}
