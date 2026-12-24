//! The dialog's data model: the TOML text being edited and the pending `Section/key` edits, with no imgui in it.

use std::collections::BTreeMap;

use bacup_driver::model::tales_config::{self as tc, Config, Schema, Setting};

pub const CONFIG_FILE_NAME: &str = "B21_TalesFromAppalachia.toml";

#[derive(Clone, Debug)]
pub struct Editor {
    text: String,
    config: Config,
    pub edits: BTreeMap<String, String>,
    pub source: String,
}

impl Editor {
    /// `deployed` is the installed TOML text, if any; `edits` are the pending edits from the last session.
    pub fn open(schema: &Schema, deployed: Option<&str>, edits: &BTreeMap<String, String>) -> Self {
        Self::open_with(schema, None, deployed, edits)
    }

    pub fn open_fusion_hud(deployed: Option<&str>, all_edits: &BTreeMap<String, String>) -> Self {
        let schema = tc::load_fusion_hud_schema();
        Self::open_prefixed(schema, tc::fusion_hud_template_text(), deployed, all_edits, tc::FUSION_HUD_EDIT_PREFIX)
    }

    /// Another mod's settings: the edits whose id carries `prefix`, over that mod's template and installed file.
    pub fn open_prefixed(
        schema: &Schema,
        template: &str,
        deployed: Option<&str>,
        all_edits: &BTreeMap<String, String>,
        prefix: &str,
    ) -> Self {
        let edits =
            all_edits.iter().filter_map(|(id, value)| Some((id.strip_prefix(prefix)?.to_owned(), value.clone()))).collect();
        Self::open_with(schema, Some(template), deployed, &edits)
    }

    fn open_with(schema: &Schema, template: Option<&str>, deployed: Option<&str>, edits: &BTreeMap<String, String>) -> Self {
        let pending: Vec<(String, String)> = edits.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let text = tc::apply_edits(&tc::carry_forward(deployed, template, schema), &pending, schema);
        let source = if deployed.is_some() {
            format!("Starting from the installed {CONFIG_FILE_NAME}.")
        } else {
            "No installed Tales settings found; starting from the defaults.".to_owned()
        };
        Self { config: tc::parse_config(&text), text, edits: edits.clone(), source }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    #[cfg(test)]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// `picked` is the user's own edit, which also writes the row's `selects`; Reset does not.
    pub fn write(&mut self, setting: &Setting, value: &str, picked: bool) {
        self.text = tc::write_setting(&self.text, setting, value);
        self.edits.insert(setting.id(), value.to_owned());
        if picked && let Some((key, selected)) = setting.selects.split_once('=') {
            self.text = tc::set_value(&self.text, &setting.section, key, selected);
            self.edits.insert(format!("{}/{key}", setting.section), selected.to_owned());
        }
        self.config = tc::parse_config(&self.text);
    }

    pub fn reset(&mut self, setting: &Setting) {
        let value = if setting.kind == "toggle" {
            tc::format_bool(setting.default == "1").to_owned()
        } else {
            setting.default.clone()
        };
        self.write(setting, &value, false);
    }

    pub fn discard(&mut self) {
        self.edits.clear();
    }
}

pub struct GroupView<'a> {
    pub title: String,
    pub settings: Vec<&'a Setting>,
}

/// The content pane: the selected page's groups, or every match as "Page › Group" while searching.
pub fn groups<'a>(schema: &'a Schema, page: usize, search: &str) -> Vec<GroupView<'a>> {
    let visible = |s: &&Setting| s.kind != "action";
    let view = |title: String, settings: Vec<&'a Setting>| (!settings.is_empty()).then_some(GroupView { title, settings });
    if search.trim().is_empty() {
        let Some(page) = schema.pages.get(page) else { return Vec::new() };
        return page
            .groups
            .iter()
            .filter_map(|group| view(group.title.clone(), group.settings.iter().filter(visible).collect()))
            .collect();
    }
    schema
        .pages
        .iter()
        .flat_map(|page| page.groups.iter().map(move |group| (page, group)))
        .filter_map(|(page, group)| {
            let found = group.settings.iter().filter(visible).filter(|s| tc::matches_search(page, group, s, search));
            view(format!("{} \u{203a} {}", page.title, group.title), found.collect())
        })
        .collect()
}


#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> &'static Schema {
        tc::load_schema()
    }

    fn non_default_value(setting: &Setting) -> String {
        match setting.kind.as_str() {
            "toggle" => if setting.default == "1" { "0" } else { "1" }.to_owned(),
            "choice" => setting.choices.iter().map(|c| &c.value).find(|v| **v != setting.default).cloned().unwrap_or_default(),
            "int" | "float" => {
                let other = if setting.default.parse::<f64>().unwrap_or(0.0) == setting.max { setting.min } else { setting.max };
                tc::format_number(other, setting.step)
            }
            "key" => tc::format_key(if tc::key_code(&setting.default) == 0x46 { 0x47 } else { 0x46 }),
            "color" => if tc::parse_color(&setting.default) == 0x12FF15 { "FF0000" } else { "12FF15" }.to_owned(),
            // A text row on a numeric key (iEmoteGamepad) only takes a number: the config keeps the key's type.
            _ if setting.key.starts_with(['i', 'f']) => format!("{}", setting.default.parse::<f64>().unwrap_or(0.0) + 1.0),
            _ => format!("{}x", setting.default),
        }
    }

    #[test]
    fn every_setting_kind_has_a_control_and_edit_reset_agree_with_is_default() {
        let mut editor = Editor::open(schema(), None, &BTreeMap::new());
        for setting in schema().settings().filter(|s| s.kind != "action") {
            assert!(["toggle", "choice", "int", "float", "text", "key", "color"].contains(&setting.kind.as_str()), "{}", setting.id());
            assert!(tc::is_default(editor.config(), setting), "{} starts at its default", setting.id());
            if setting.kind == "choice" && setting.choices.len() < 2 {
                continue;
            }
            editor.write(setting, &non_default_value(setting), false);
            assert!(!tc::is_default(editor.config(), setting), "{} edited", setting.id());
            editor.reset(setting);
            assert!(tc::is_default(editor.config(), setting), "{} reset", setting.id());
        }
    }

    #[test]
    fn picked_color_also_writes_its_selects_but_reset_does_not() {
        let color = tc::load_fusion_hud_schema().settings().find(|s| s.kind == "color" && !s.selects.is_empty()).unwrap();
        let (key, selected) = color.selects.split_once('=').unwrap();
        let mut editor = Editor::open_fusion_hud(None, &BTreeMap::new());
        editor.write(color, "12FF15", true);
        assert_eq!(editor.edits[&format!("{}/{key}", color.section)], selected);
        let mut editor = Editor::open_fusion_hud(None, &BTreeMap::new());
        editor.reset(color);
        assert_eq!(editor.edits.len(), 1);
    }

    #[test]
    fn source_line_and_pending_edits_survive_reopen() {
        let none = Editor::open(schema(), None, &BTreeMap::new());
        assert_eq!(none.source, "No installed Tales settings found; starting from the defaults.");
        let mut editor = Editor::open(schema(), Some(tc::template_text()), &BTreeMap::new());
        assert_eq!(editor.source, "Starting from the installed B21_TalesFromAppalachia.toml.");
        let toggle = schema().settings().find(|s| s.kind == "toggle").unwrap();
        editor.write(toggle, &non_default_value(toggle), true);
        let reopened = Editor::open(schema(), Some(tc::template_text()), &editor.edits);
        assert_eq!(reopened.text(), editor.text());
        editor.discard();
        assert!(editor.edits.is_empty());
    }

    #[test]
    fn fusion_hud_editor_reads_its_prefixed_edits_and_writes_its_own_toml() {
        let key = format!("{}Crosshair/bEnabled", tc::FUSION_HUD_EDIT_PREFIX);
        let editor = Editor::open_fusion_hud(None, &BTreeMap::from([(key, "0".to_owned()), ("Status/bEnabled".into(), "0".into())]));
        assert_eq!(editor.edits.keys().collect::<Vec<_>>(), ["Crosshair/bEnabled"]);
        let crosshair = tc::load_fusion_hud_schema().settings().find(|s| s.section == "Crosshair" && s.key == "bEnabled").unwrap();
        assert!(!tc::read_toggle(editor.config(), crosshair));
    }

    #[test]
    fn search_lists_matches_by_page_and_group_and_skips_actions() {
        let found = groups(schema(), 0, "volume");
        assert!(!found.is_empty() && found.iter().all(|g| g.title.contains('\u{203a}')));
        assert!(found.iter().flat_map(|g| &g.settings).all(|s| s.kind != "action"));
        assert!(groups(schema(), 0, "zzzz no such setting").is_empty());
        assert_eq!(groups(schema(), 0, "  ").len(), groups(schema(), 0, "").len());
    }
}
