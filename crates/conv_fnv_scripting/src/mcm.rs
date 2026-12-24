//! FNV "Mod Configuration Menu" scripts (`Begin MenuMode 1013` driving `SetMCMFloat`/`SetMCMString` tiles) become an FO4 MCM
//! menu: `MCM/Config/<Mod>/config.json` plus `settings.ini` defaults, and an `OnMCMSettingChange` event that runs the script's
//! `_NewValue` branch (see `fnv_script_native::lower::MCM_BLOCK`).

use std::collections::HashMap;
use std::path::Path;

use regex::Regex;
use serde_json::{Value, json};

/// A trailing `.psc` comment carrying the menu files to the emitter, which has only the script text.
pub const FILES_MARKER: &str = ";B21_MCM_FILES ";

#[derive(Debug, Clone, PartialEq)]
pub enum McmKind {
    Header,
    Checkbox,
    Slider { min: f64, max: f64, step: f64 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct McmOption {
    pub index: u32,
    pub kind: McmKind,
    pub title: String,
    pub help: Option<String>,
    pub default: f64,
}

impl McmOption {
    fn prefix(&self) -> char {
        if self.kind == McmKind::Checkbox { 'b' } else { 'f' }
    }

    fn setting(&self) -> String {
        format!("{}Opt{}", self.prefix(), self.index)
    }
}

pub struct Mcm {
    pub options: Vec<McmOption>,
    /// The script without its MCM menu block and registration, plus the block that runs on a setting change.
    pub source: String,
    pub warnings: Vec<String>,
}

fn ci(pattern: &str) -> Regex {
    Regex::new(&format!("(?i){pattern}")).expect("static regex")
}

fn code(line: &str) -> &str {
    line.split(';').next().unwrap_or("").trim()
}

/// `defaults` maps a lowercase `_value` expression (`synthblursetting`) to the FNV value it starts at.
pub fn extract(source: &str, mod_name: &str, defaults: &HashMap<String, f64>) -> Option<Mcm> {
    let lines: Vec<&str> = source.lines().collect();
    let mut defaults = defaults.clone();
    let begin = ci(r"^begin\s+menumode\b");
    let start = lines.iter().position(|line| begin.is_match(code(line)))?;
    let end = start + lines[start..].iter().position(|line| code(line).eq_ignore_ascii_case("end"))?;
    let block = &lines[start + 1..end];
    if !block.iter().any(|line| code(line).to_ascii_lowercase().contains("setmcm")) {
        return None;
    }

    let set_option = ci(r#"^set\s+(\w+)\s+to\s+getmcmfloat\s+0\s+0\s+"_activeoption""#);
    let set_value = ci(r#"^set\s+(\w+)\s+to\s+getmcmfloat\s+0\s+0\s+"_value""#);
    let option_var = block.iter().find_map(|line| set_option.captures(code(line)))?[1].to_string();
    let value_var = block.iter().find_map(|line| set_value.captures(code(line)))?[1].to_string();

    let reset = ci(r#"^if\s+getmcmfloat\s+0\s+0\s+"_reset""#);
    let new_value = ci(r#"^elseif\s+getmcmfloat\s+0\s+0\s+"_newvalue""#);
    let (open_if, close_if, branch) = (ci(r"^if\b"), ci(r"^endif\b"), ci(r"^else(?:if)?\b"));
    let reset_at = block.iter().position(|line| reset.is_match(code(line)))?;
    let mut depth = 1;
    let (mut reset_rows, mut change_rows, mut section) = (Vec::new(), Vec::new(), 0);
    for line in &block[reset_at + 1..] {
        let text = code(line);
        if open_if.is_match(text) {
            depth += 1;
        } else if close_if.is_match(text) {
            depth -= 1;
            if depth == 0 {
                break;
            }
        } else if depth == 1 && branch.is_match(text) {
            section = if new_value.is_match(text) { 2 } else { 3 };
            continue;
        }
        match section {
            0 => reset_rows.push(*line),
            2 => change_rows.push(*line),
            _ => {}
        }
    }

    let row = ci(r#"^setmcm(?:float|string)\s+1\s+(\d+)\s+"_(\w+)"\s+(.+)$"#);
    let mut tiles: Vec<(u32, HashMap<String, String>)> = Vec::new();
    for line in &reset_rows {
        let Some(caps) = row.captures(code(line)) else { continue };
        let index: u32 = caps[1].parse().ok()?;
        if tiles.last().is_none_or(|(last, _)| *last != index) {
            tiles.push((index, HashMap::new()));
        }
        tiles.last_mut()?.1.insert(caps[2].to_ascii_lowercase(), caps[3].trim().trim_matches('"').to_string());
    }

    // A variable's first plain assignment outside the menu (GameMode/OnLoad setup) is the value the menu opens on.
    let assignment = ci(r"^set\s+(\w+)\s+to\s+(-?\d+(?:\.\d+)?)$");
    for line in lines.iter().enumerate().filter(|(at, _)| !(start..=end).contains(at)).map(|(_, line)| line) {
        if let Some(caps) = assignment.captures(code(line)) {
            defaults.entry(caps[1].to_ascii_lowercase()).or_insert_with(|| caps[2].parse().unwrap_or(0.0));
        }
    }
    let mut warnings = Vec::new();
    let number = |tile: &HashMap<String, String>, key: &str| tile.get(key).and_then(|value| value.parse::<f64>().ok());
    let mut options = Vec::new();
    for (index, tile) in &tiles {
        let Some(title) = tile.get("title").cloned() else { continue };
        let default = tile.get("value").and_then(|expr| defaults.get(&expr.to_ascii_lowercase()).copied().or(expr.parse().ok())).unwrap_or(0.0);
        let kind = match number(tile, "type").map(|kind| kind as i64) {
            Some(0) => McmKind::Header,
            Some(5) => McmKind::Checkbox,
            _ => match (number(tile, "min"), number(tile, "max")) {
                (Some(min), Some(max)) => McmKind::Slider { min, max, step: number(tile, "step").unwrap_or(1.0) },
                _ => {
                    warnings.push(format!("MCM option {index} '{title}': tile type {:?} has no FO4 control, skipped", tile.get("type")));
                    continue;
                }
            },
        };
        options.push(McmOption { index: *index, kind, title, help: None, default });
    }
    if options.is_empty() {
        return None;
    }

    let hover = ci(r"^(?:else)?if\s+\w+\s*==\s*(\d+)\b");
    let help_text = ci(r#"^setuistring\s+"startmenu/mcm/[^"]*"\s+"(.*)"$"#);
    let mut current = None;
    for line in block {
        let text = code(line);
        if let Some(caps) = hover.captures(text) {
            current = caps[1].parse::<u32>().ok();
        } else if let Some(caps) = help_text.captures(text)
            && let Some(option) = options.iter_mut().find(|option| Some(option.index) == current)
            && !caps[1].eq_ignore_ascii_case("obsolete option")
        {
            option.help = Some(caps[1].to_string());
        }
    }

    // The menu block goes; so does the registration with the FNV MCM mod (FO4 MCM needs none).
    let registration = ci(r#"^if\s+ismodloaded\s+"the mod configuration menu\.esp""#);
    let mut kept = Vec::new();
    let mut registration_depth = 0;
    for (at, line) in lines.iter().enumerate() {
        if (start..=end).contains(&at) {
            continue;
        }
        let text = code(line);
        if registration_depth > 0 || registration.is_match(text) {
            if open_if.is_match(text) {
                registration_depth += 1;
            } else if close_if.is_match(text) {
                registration_depth -= 1;
            }
            continue;
        }
        kept.push(*line);
    }
    let tokens: String = options.iter().filter(|option| option.kind != McmKind::Header).map(|option| format!(" \"{}{}\"", option.prefix(), option.index)).collect();
    let body: Vec<&str> = change_rows
        .into_iter()
        .filter(|line| {
            let text = code(line).to_ascii_lowercase();
            !(text.starts_with("setmcmfloat 0 0") || text.starts_with("setmcmstring 0 0"))
        })
        .collect();
    let source = format!("{}\nBegin {} \"{mod_name}\" {option_var} {value_var}{tokens}\n{}\nend\n", drop_empty_blocks(kept).join("\n"), fnv_script_native::lower::MCM_BLOCK, body.join("\n"));
    Some(Mcm { options, source, warnings })
}

/// Removing the registration can leave `if ... endif` and `Begin GameMode ... end` with nothing in them: drop those pairs.
fn drop_empty_blocks(mut lines: Vec<&str>) -> Vec<&str> {
    let (opens, closes) = (ci(r"^(?:if|begin)\s"), ci(r"^(?:endif|end)\s*$"));
    loop {
        let code_at: Vec<usize> = (0..lines.len()).filter(|&at| !code(lines[at]).is_empty()).collect();
        let Some(pair) = code_at.windows(2).find(|pair| opens.is_match(code(lines[pair[0]])) && closes.is_match(code(lines[pair[1]]))) else { return lines };
        let (first, last) = (pair[0], pair[1]);
        lines.drain(first..=last);
    }
}

pub fn config_json(mod_name: &str, options: &[McmOption]) -> Value {
    let content: Vec<Value> = options
        .iter()
        .map(|option| {
            let mut control = match &option.kind {
                McmKind::Header => return json!({ "text": option.title, "type": "header" }),
                McmKind::Checkbox => json!({ "type": "switcher", "valueOptions": { "sourceType": "ModSettingBool" } }),
                McmKind::Slider { min, max, step } => {
                    json!({ "type": "slider", "valueOptions": { "min": min, "max": max, "step": step, "sourceType": "ModSettingFloat" } })
                }
            };
            control["id"] = format!("{}:Main", option.setting()).into();
            control["text"] = option.title.clone().into();
            if let Some(help) = &option.help {
                control["help"] = help.clone().into();
            }
            control
        })
        .collect();
    json!({ "modName": mod_name, "displayName": mod_name, "minMcmVersion": 2, "content": content })
}

pub fn settings_ini(options: &[McmOption]) -> String {
    let mut text = String::from("[Main]\n");
    for option in options.iter().filter(|option| option.kind != McmKind::Header) {
        let value = if option.kind == McmKind::Checkbox { f64::from(option.default != 0.0) } else { option.default };
        text.push_str(&format!("{}={value}\n", option.setting()));
    }
    text
}

pub fn files_marker(mod_name: &str, options: &[McmOption]) -> String {
    format!("{FILES_MARKER}{}\n", json!({ "mod": mod_name, "config": config_json(mod_name, options), "ini": settings_ini(options) }))
}

/// Writes the menu files a script's trailing marker carries under `mod_root/MCM/Config/<Mod>/`.
pub fn write_files(mod_root: &Path, psc_text: &str) -> std::io::Result<()> {
    let Some(line) = psc_text.lines().find_map(|line| line.strip_prefix(FILES_MARKER)) else { return Ok(()) };
    let files: Value = serde_json::from_str(line).map_err(std::io::Error::other)?;
    let dir = mod_root.join("MCM").join("Config").join(files["mod"].as_str().unwrap_or_default());
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("config.json"), serde_json::to_vec_pretty(&files["config"])?)?;
    std::fs::write(dir.join("settings.ini"), files["ini"].as_str().unwrap_or_default())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const FIXTURE: &str = r#"SCN SynthMcmScript
ref rMCMList
int iAux
int iOption
int fValue
int iMouseOver
Begin Gamemode
	if GetGameLoaded
		if IsModLoaded "The Mod Configuration Menu.esp"
			set iAux to GetModIndex "The Mod Configuration Menu.esp"
			ListAddForm rMCMList SynthMenuItem
		endif
	endif
end
Begin Menumode 1013
	if GetMCMFloat 0 0 "_ActiveMod" == GetSelfModIndex
		set iOption to GetMCMFloat 0 0 "_ActiveOption"
		set fValue to GetMCMFloat 0 0 "_Value"
		if GetMCMFloat 0 0 "_Reset"
			SetMCMFloat 0 0 "_Reset" 0
			SetMCMFloat 1 1 "_enable" 1
			SetMCMString 1 1 "_title" "Gameplay"
			SetMCMFloat 1 1 "_type" 0
			SetMCMFloat 1 2 "_enable" 1
			SetMCMString 1 2 "_title" "Motion Blur"
			SetMCMFloat 1 2 "_value" SynthBlurSetting
			SetMCMFloat 1 2 "_type" 5
			SetMCMString 1 3 "_title" "Range"
			SetMCMFloat 1 3 "_type" 1
			SetMCMFloat 1 3 "_min" 0
			SetMCMFloat 1 3 "_max" 10
		elseif GetMCMFloat 0 0 "_NewValue"
			SetMCMFloat 0 0 "_NewValue" 0
			SetMCMFloat 0 0 "_Reset" 1
			if iOption == 2
				set SynthBlurSetting to fValue
			endif
		endif
		if iMouseover != GetUIFloat "StartMenu/MCM/*:1/_optionID"
			set iMouseover to GetUIFloat "StartMenu/MCM/*:1/_optionID"
			if iMouseover == 2
				SetUIString "StartMenu/MCM/*:9/string" "Enables motion blur"
			endif
		endif
	endif
end
"#;

    #[test]
    fn extracts_options_and_rewrites_the_script() {
        let defaults = HashMap::from([("synthblursetting".to_string(), 1.0)]);
        let mcm = extract(FIXTURE, "B21_Synth", &defaults).unwrap();
        assert_eq!(mcm.options.len(), 3);
        assert_eq!(mcm.options[0].kind, McmKind::Header);
        assert_eq!((mcm.options[1].kind.clone(), mcm.options[1].default, mcm.options[1].help.as_deref()), (McmKind::Checkbox, 1.0, Some("Enables motion blur")));
        assert_eq!(mcm.options[2].kind, McmKind::Slider { min: 0.0, max: 10.0, step: 1.0 });
        assert!(!mcm.source.to_ascii_lowercase().contains("menumode"));
        assert!(!mcm.source.contains("ListAddForm"));
        assert!(mcm.source.contains("Begin McmSettingChange \"B21_Synth\" iOption fValue \"b2\" \"f3\""));
        assert!(mcm.source.contains("set SynthBlurSetting to fValue"));
        assert!(!mcm.source.contains("_NewValue"));

        {
            let mcm = extract(FIXTURE, "B21_Synth", &HashMap::new()).unwrap();
            let config = config_json("B21_Synth", &mcm.options);
            assert_eq!(config["content"][1]["id"], "bOpt2:Main");
            assert_eq!(config["content"][1]["valueOptions"]["sourceType"], "ModSettingBool");
            assert_eq!(config["content"][2]["valueOptions"]["max"], 10.0);
            assert_eq!(settings_ini(&mcm.options), "[Main]\nbOpt2=0\nfOpt3=0\n");
            let dir = std::env::temp_dir().join("b21_mcm_write_test");
            let _ = std::fs::remove_dir_all(&dir);
            write_files(&dir, &files_marker("B21_Synth", &mcm.options)).unwrap();
            assert!(dir.join("MCM/Config/B21_Synth/config.json").is_file());
            assert!(dir.join("MCM/Config/B21_Synth/settings.ini").is_file());
        }
    }
}
