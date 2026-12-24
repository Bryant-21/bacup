//! Fallout: London's pad (the ATTA-Boy) as a FusionFramework Pip-Boy model for the decoupled London plugin. London ships the pad on
//! vanilla paths; every file it changed moves below `meshes/FOLON/`. The device graph copy keeps the project's name so Fallout 4's
//! `AnimationFileData\pipboyproject.txt` serves it; the arm is an additive race routing Fallout 4's arm graph through London's clips.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use bsarchive_native::archive_api::ArchiveReader;
use ck_native::anim_text_data::emit::SubgraphInput;
use esp_authoring_core::plugin_api::Plugin;

use conv_core::converter_ids::{ConverterIds, ConverterKey};

use crate::window_ids::WindowIds;
use nif_core_native::model::{NifFile, NifValue};
use serde_json::{Value, json};

/// Meshes-relative folder the pad's files move into.
pub const PREFIX: &str = "FOLON";
/// London's files in these folders that differ from Fallout 4's are relocated.
const PAD_DIRS: [&str; 4] = [
    "meshes/pipboy/characterassets/",
    "meshes/pipboy/animations/",
    "meshes/actors/character/_1stperson/animations/pipboy/",
    "meshes/actors/character/_1stperson/animations/furniture/pipboy/",
];
/// Fallout 4's device graph files London reuses as they are; they resolve the skeleton and clips beside them.
const DEVICE_GRAPH: [&str; 3] =
    ["meshes/pipboy/pipboyproject.hkx", "meshes/pipboy/characters/pipboy.hkx", "meshes/pipboy/behaviors/pipboybehavior.hkx"];
const VANILLA_DEVICE_PROJECT: &str = r"Pipboy\PipboyProject.hkx";
const DEVICE_PROJECT: &str = r"FOLON\Pipboy\PipboyProject.hkx";
const ARM_GRAPH: &str = r"Actors\Character\_1stPerson\Behaviors\Pipboy.hkx";
const ARM_PATHS: [&str; 3] = [
    r"FOLON\Actors\Character\_1stPerson\Animations\Pipboy",
    r"Actors\Character\_1stPerson\Animations\Pipboy",
    r"Actors\Character\_1stPerson\Animations\Common",
];
pub const MODEL_NAME: &str = "ATTA-Boy";
/// `'ARMO'` as the little-endian form type the OMOD DATA stores.
const ARMO_FORM_TYPE: u32 = 0x4F4D_5241;
pub const HUMAN_RACE_SUBGRAPH_DATA: u32 = 0x166729;

pub fn relocated(key: &str) -> String {
    format!("meshes/{PREFIX}/{}", key.strip_prefix("meshes/").unwrap_or(key))
}

pub(crate) fn key(name: &str) -> String {
    name.replace('\\', "/").to_ascii_lowercase()
}

pub(crate) fn is_pad_file(key: &str) -> bool {
    PAD_DIRS.iter().any(|dir| key.starts_with(dir))
}

fn rehome_device_graph(nif: &mut NifFile) -> bool {
    let mut changed = false;
    for block in nif.blocks.iter_mut().filter(|block| block.type_name == "BSBehaviorGraphExtraData") {
        if matches!(block.get_field("Behaviour Graph File"),
            Some(NifValue::String(path)) if path.trim_end_matches('\0').eq_ignore_ascii_case(VANILLA_DEVICE_PROJECT))
        {
            block.set_field("Behaviour Graph File", NifValue::String(DEVICE_PROJECT.into()));
            changed = true;
        }
    }
    changed
}

/// The pad and device graph files of `archives`, by key; the first archive holding one wins.
fn index(archives: &[ArchiveReader]) -> BTreeMap<String, (usize, String)> {
    let mut found = BTreeMap::new();
    for (at, archive) in archives.iter().enumerate() {
        for name in archive.list_files() {
            let key = key(&name);
            if is_pad_file(&key) || DEVICE_GRAPH.contains(&key.as_str()) {
                found.entry(key).or_insert((at, name));
            }
        }
    }
    found
}

/// Writes London's changed pad files below `data` at their relocated paths, with the meshes pointed at the relocated
/// device graph, plus that graph's copy of Fallout 4's files. Returns the vanilla keys (`meshes/...`) relocated.
pub fn relocate_assets(london: &[ArchiveReader], vanilla: &[ArchiveReader], data: &Path) -> Result<Vec<String>, String> {
    let read = |archives: &[ArchiveReader], (at, name): &(usize, String)| archives[*at].read_file(name);
    let write = |key: &str, bytes: &[u8]| {
        let path = data.join(relocated(key));
        std::fs::create_dir_all(path.parent().unwrap_or(data)).and_then(|()| std::fs::write(&path, bytes)).map_err(|e| format!("{}: {e}", path.display()))
    };
    let vanilla_files = index(vanilla);
    let mut moved = Vec::new();
    for (key, entry) in index(london).into_iter().filter(|(key, _)| is_pad_file(key)) {
        // London's own files in these folders keep their paths; London's records name them there.
        let Some(original) = vanilla_files.get(&key) else { continue };
        let mut bytes = read(london, &entry)?;
        if bytes == read(vanilla, original)? {
            continue;
        }
        if key.ends_with(".nif") {
            let mut nif = NifFile::from_bytes(&bytes, None).map_err(|e| format!("{key}: {e}"))?;
            if rehome_device_graph(&mut nif) {
                bytes = nif.to_bytes().map_err(|e| format!("{key}: {e}"))?;
            }
        }
        write(&key, &bytes)?;
        moved.push(key);
    }
    for key in DEVICE_GRAPH {
        let entry = vanilla_files.get(key).ok_or_else(|| format!("Fallout 4's archives have no {key}"))?;
        write(key, &read(vanilla, entry)?)?;
    }
    Ok(moved)
}

/// London's arm route: Fallout 4's 1st-person Pip-Boy graph over London's clips, then the vanilla ones.
pub fn arm_subgraph() -> SubgraphInput {
    SubgraphInput { core_behavior: ARM_GRAPH.into(), sapt_chain: ARM_PATHS.map(String::from).to_vec(), race_dir: None }
}

/// Object ids of the records [`add_records`] wrote, and the London `PipboyAA` clone it repointed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PadForms {
    pub attach_point: u32,
    pub actor_keyword: u32,
    pub addon: u32,
    pub default_mod: u32,
    pub model_mod: u32,
    pub race: u32,
}

/// London's stand-in armor the player wears while the pad is put away.
const PIPBOY_FAKE: u32 = 0x1E0A36;

/// Already on the vanilla Pip-Boy, so the workbench offers the mods on existing saves too.
const CC_MA_PIPBOY: u32 = 0x24A0B8;

fn reference(plugin: &str, object_id: u32) -> Value {
    json!({"reference": {"plugin": plugin, "object_id": format!("{object_id:06X}")}})
}

fn upsert(plugin: &Plugin, signature: &str, object_id: u32, eid: &str, fields: Value) -> Result<(), String> {
    let record = json!({"signature": signature, "form_id": format!("{object_id:06X}"), "form_version": 131, "eid": eid, "fields": fields});
    plugin.upsert_authoring_record(&record).map(drop).map_err(|error| format!("{eid}: {error}"))
}

/// Model paths (`MOD2`..`MOD5`) naming a relocated mesh get the prefix.
fn relocate_models(value: &mut Value, moved: &HashSet<String>) {
    match value {
        Value::Object(map) => {
            for (name, value) in map.iter_mut() {
                match value {
                    Value::String(path) if name.starts_with("MOD") && moved.contains(&key(&format!("meshes/{path}"))) => {
                        *path = format!("{PREFIX}\\{path}");
                    }
                    _ => relocate_models(value, moved),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| relocate_models(item, moved)),
        _ => {}
    }
}

/// A localized string read from Fallout4.esm as the plain string London's unlocalized plugin stores.
fn unlocalized(value: &Value) -> Option<Value> {
    let target = value.get("TargetLanguage")?;
    let values = value.get("Values").and_then(Value::as_array);
    let text = values.and_then(|values| values.iter().find(|entry| entry.get("Language") == Some(target)));
    Some(json!(text.and_then(|entry| entry["String"].as_str()).unwrap_or_default()))
}

/// `template` (Fallout 4's `HumanRaceSubGraphData`) without its subgraphs, additive on it, with one gated Pip-Boy arm entry over
/// the clip folders `paths`. Strings come out unlocalized.
pub fn additive_race_fields(template: &Value, actor_keyword: Value, paths: &[&str]) -> Vec<Value> {
    const SUBGRAPH: [&str; 6] = ["SubgraphAdditiveRace", "SAKD", "STKD", "BehaviourGraph", "Path", "SRAF"];
    let mut entry = vec![
        json!({"SubgraphAdditiveRace": reference("Fallout4.esm", HUMAN_RACE_SUBGRAPH_DATA)}),
        json!({"SAKD": actor_keyword}),
        json!({"BehaviourGraph": ARM_GRAPH}),
    ];
    entry.extend(paths.iter().map(|path| json!({"Path": path})));
    entry.push(json!({"SRAF": {"Role": "Pipboy", "Perspective": "1st"}}));
    let mut fields = Vec::new();
    for field in template["fields"].as_array().into_iter().flatten() {
        let Some((name, value)) = field.as_object().and_then(|map| map.iter().next()) else { continue };
        if SUBGRAPH.contains(&name.as_str()) {
            fields.append(&mut entry);
        } else {
            fields.push(unlocalized(value).map_or_else(|| field.clone(), |text| json!({name: text})));
        }
    }
    fields.append(&mut entry);
    fields
}

/// Adds the model slot, actor keyword, both model mods with their free recipes and the additive race to `plugin`, and points London's
/// `PipboyAA` clone (`addon`) at the relocated meshes in `moved`. Records take `<SIG>.singleton|EditorID` keys from `converter_ids`.
pub fn add_records(plugin: &Plugin, addon: u32, moved: &HashSet<String>, race_template: &Value, converter_ids: &mut ConverterIds) -> Result<PadForms, String> {
    let error = |error: esp_authoring_core::error::EspError| error.to_string();
    let name = plugin.name().to_owned();
    let local = plugin.masters().map_err(error)?.len() as u32;
    let own_raw = |object_id: u32| (local << 24) | object_id;
    let mut ids = WindowIds::after_run(plugin.handle(), converter_ids, &name)?;
    let mut allocate = |sig: &str, editor_id: &str| ids.take_keyed(converter_ids, &ConverterKey::new(&format!("{sig}.singleton"), editor_id));
    let forms = PadForms {
        attach_point: allocate("KYWD", "FOLON_ap_PipboyModel")?,
        actor_keyword: allocate("KYWD", "FOLON_kw_PipboyModelAnims")?,
        addon,
        default_mod: allocate("OMOD", "FOLON_mod_PipboyModel_MarkIV")?,
        model_mod: allocate("OMOD", "FOLON_mod_PipboyModel_AttaBoy")?,
        race: allocate("RACE", "FOLON_PipboyHumanRaceAdditive")?,
    };
    let (default_recipe, model_recipe) = (allocate("COBJ", "FOLON_co_PipboyModel_MarkIV")?, allocate("COBJ", "FOLON_co_PipboyModel_AttaBoy")?);
    let own = |object_id: u32| reference(&name, object_id);

    let mut arma = plugin.read_authoring_record(own_raw(addon), false).map_err(error)?
        .ok_or_else(|| format!("{name} has no ARMA {addon:06X} (London's PipboyAA clone)"))?;
    relocate_models(&mut arma["fields"], moved);
    arma["signature"] = json!("ARMA");
    plugin.upsert_authoring_record(&arma).map_err(error)?;

    // The framework mirrors the worn Pip-Boy's keyword onto the player; without it the arm graph falls back on every close.
    let mut fake = plugin.read_authoring_record(own_raw(PIPBOY_FAKE), false).map_err(error)?
        .ok_or_else(|| format!("{name} has no ARMO {PIPBOY_FAKE:06X} (Folon_Armo_PipboyFake)"))?;
    let fields = fake["fields"].as_array_mut().ok_or("Folon_Armo_PipboyFake has no fields")?;
    let keywords = fields.iter_mut().find_map(|field| field.get_mut("Keywords")?.as_array_mut())
        .ok_or("Folon_Armo_PipboyFake has no keywords")?;
    keywords.push(own(forms.actor_keyword));
    let count = keywords.len();
    if let Some(field) = fields.iter_mut().find_map(|field| field.get_mut("KeywordCount")) {
        *field = json!(count);
    }
    fake["signature"] = json!("ARMO");
    plugin.upsert_authoring_record(&fake).map_err(error)?;

    let white = json!({"ColorRed": 255, "ColorGreen": 255, "ColorBlue": 255});
    upsert(plugin, "KYWD", forms.attach_point, "FOLON_ap_PipboyModel", json!([{"CNAM": white}, {"Type": "AttachPoint"}, {"Name": "Model"}]))?;
    upsert(plugin, "KYWD", forms.actor_keyword, "FOLON_kw_PipboyModelAnims", json!([]))?;
    let model_mod = |label: &str, description: &str, properties: Option<Value>| {
        let mut data = json!({"FormType": ARMO_FORM_TYPE, "AttachPoint": own(forms.attach_point), "Items": [{}]});
        if let Some(properties) = properties {
            data["Properties"] = properties;
        }
        json!([{"Name": label}, {"Description": description}, {"Data": data}, {"TargetOMODKeywords": [reference("Fallout4.esm", CC_MA_PIPBOY)]}])
    };
    upsert(plugin, "OMOD", forms.default_mod, "FOLON_mod_PipboyModel_MarkIV",
        model_mod("Pip-Boy 3000 Mark IV", "The RobCo Pip-Boy 3000 Mark IV issued to Vault 111.", None))?;
    // 7 AddonIndex SET (the framework writes the index); 3 Keywords ADD K, a raw FormID as vanilla stores it.
    let properties = json!([
        {"Property": 7, "Value1": 1},
        {"ValueType": 4, "FunctionType": 2, "Property": 3, "Value1": own_raw(forms.actor_keyword), "Value2": 440},
    ]);
    upsert(plugin, "OMOD", forms.model_mod, "FOLON_mod_PipboyModel_AttaBoy",
        model_mod(MODEL_NAME, "The ATTA-Boy carried by London's survivors.", Some(properties)))?;
    for (recipe, created, eid) in [(default_recipe, forms.default_mod, "MarkIV"), (model_recipe, forms.model_mod, "AttaBoy")] {
        upsert(plugin, "COBJ", recipe, &format!("FOLON_co_PipboyModel_{eid}"),
            json!([{"Description": ""}, {"CreatedObject": own(created)}, {"Data": {"CreatedObjectCount": 1}}]))?;
    }
    upsert(plugin, "RACE", forms.race, "FOLON_PipboyHumanRaceAdditive", Value::Array(additive_race_fields(race_template, own(forms.actor_keyword), &ARM_PATHS)))?;
    Ok(forms)
}

/// `F4SE/Plugins/FusionFramework/PipboyModels/<plugin>.json`.
pub fn catalog(plugin: &str, forms: &PadForms) -> Value {
    let key = |object_id: u32| format!("{object_id:06X}:{plugin}");
    json!({
        "slot": key(forms.attach_point),
        "models": [{
            "id": "folon.attaboy",
            "name": MODEL_NAME,
            "addon": key(forms.addon),
            "omod": key(forms.model_mod),
            "actorKeyword": key(forms.actor_keyword),
            "style": "london",
        }],
    })
}

/// The object id of a `decouple` clone key `XXXXXX:Plugin`.
pub fn object_id(form_key: &str) -> Option<u32> {
    u32::from_str_radix(form_key.split(':').next()?, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_authoring_core::plugin_api::LoadOptions;

    const HUMAN_RACE: u32 = 0x013746;

    #[test]
    fn arm_route_hashes_apart_from_the_vanilla_entry() {
        let vanilla = SubgraphInput {
            core_behavior: ARM_GRAPH.into(),
            sapt_chain: vec![r"actors\Character\_1stPerson\Animations\Pipboy".into(), ARM_PATHS[2].into()],
            race_dir: None,
        };
        assert_eq!(vanilla.id(), 2057139767824252784);
        assert_ne!(arm_subgraph().id(), vanilla.id());
    }

    #[test]
    fn device_graph_moves_only_from_the_vanilla_project() {
        let mut nif = NifFile::default();
        let bged = nif.add_block("BSBehaviorGraphExtraData", None);
        nif.blocks[bged].set_field("Behaviour Graph File", NifValue::String("PipBoy\\PipboyProject.hkx".into()));
        let other = nif.add_block("BSBehaviorGraphExtraData", None);
        nif.blocks[other].set_field("Behaviour Graph File", NifValue::String("Effects\\Glow.hkx".into()));
        assert!(rehome_device_graph(&mut nif));
        assert_eq!(nif.blocks[bged].get_field("Behaviour Graph File"), Some(&NifValue::String(DEVICE_PROJECT.into())));
        assert_eq!(nif.blocks[other].get_field("Behaviour Graph File"), Some(&NifValue::String("Effects\\Glow.hkx".into())));
    }

    fn race_template() -> Value {
        json!({"fields": [
            {"FULL": {"TargetLanguage": "English", "Values": [{"Language": "German", "String": "Mensch"}, {"Language": "English", "String": "Human"}]}},
            {"DESC": {"TargetLanguage": "English"}},
            {"BipedBodyTemplate": ["60Pipboy"]},
            {"STKD": reference("Fallout4.esm", 0x0C2022)},
            {"BehaviourGraph": r"Actors\Character\Behaviors\Furniture.hkx"},
            {"Path": r"Actors\Character\Animations"},
            {"SRAF": {"Role": "Furniture", "Perspective": "3rd"}},
            {"IdleChatterTimeMin": 1.0},
        ]})
    }

    #[test]
    fn additive_race_keeps_the_template_around_one_gated_pipboy_entry() {
        let fields = additive_race_fields(&race_template(), json!("K"), &ARM_PATHS);
        let names: Vec<&str> = fields.iter().map(|f| f.as_object().unwrap().keys().next().unwrap().as_str()).collect();
        assert_eq!(names, ["FULL", "DESC", "BipedBodyTemplate", "SubgraphAdditiveRace", "SAKD", "BehaviourGraph", "Path", "Path", "Path", "SRAF", "IdleChatterTimeMin"]);
        assert_eq!(fields[0], json!({"FULL": "Human"}));
        assert_eq!(fields[1], json!({"DESC": ""}));
        assert_eq!(fields[4], json!({"SAKD": "K"}));
        assert_eq!(fields[6], json!({"Path": ARM_PATHS[0]}));
    }

    /// With `PIPBOY_STAGE_DIR` set the plugin and catalog are left there for `modkit esp check-errors`.
    #[test]
    fn stages_the_london_pad_records() {
        let keep = std::env::var_os("PIPBOY_STAGE_DIR").map(std::path::PathBuf::from);
        let temp = tempfile::tempdir().unwrap();
        let root = keep.unwrap_or_else(|| temp.path().to_path_buf());
        std::fs::create_dir_all(&root).unwrap();
        let mut plugin = Plugin::new("LondonWorldSpace.esm", "fo4").unwrap();
        plugin.add_master("Fallout4.esm", 0).unwrap();
        let addon = 0x350A00;
        upsert(&plugin, "ARMA", addon, "FOLON_PipboyAA", json!([
            {"BipedBodyTemplate": ["60Pipboy"]},
            {"RNAM": reference("Fallout4.esm", HUMAN_RACE)},
            {"BipedModels": [{"MOD2": r"Pipboy\Characterassets\PipboyLowPlayerInvisible.nif"}]},
            {"1stPersons": [{"MOD4": r"Pipboy\CharacterAssets\Pipboy.nif"}]},
        ])).unwrap();
        upsert(&plugin, "ARMO", PIPBOY_FAKE, "Folon_Armo_PipboyFake", json!([
            {"KeywordCount": 1}, {"Keywords": [reference("Fallout4.esm", CC_MA_PIPBOY)]},
        ])).unwrap();
        let moved: HashSet<String> = ["meshes/pipboy/characterassets/pipboy.nif".to_string()].into();
        let mut converter_ids = ConverterIds::default();
        let forms = add_records(&plugin, addon, &moved, &race_template(), &mut converter_ids).unwrap();
        let keys: Vec<_> = converter_ids.resolved().iter().map(|e| e.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "KYWD.singleton|FOLON_ap_PipboyModel",
                "KYWD.singleton|FOLON_kw_PipboyModelAnims",
                "OMOD.singleton|FOLON_mod_PipboyModel_MarkIV",
                "OMOD.singleton|FOLON_mod_PipboyModel_AttaBoy",
                "RACE.singleton|FOLON_PipboyHumanRaceAdditive",
                "COBJ.singleton|FOLON_co_PipboyModel_MarkIV",
                "COBJ.singleton|FOLON_co_PipboyModel_AttaBoy",
            ]
        );
        let path = plugin.save(Some(&root.join("LondonWorldSpace.esm"))).unwrap();

        let reloaded = Plugin::load(&path, &LoadOptions { game: Some("fo4".into()), ..Default::default() }).unwrap();
        let raw = |object_id: u32| (1 << 24) | object_id;
        let text = |object_id: u32| reloaded.read_authoring_record(raw(object_id), false).unwrap().expect("record").to_string();
        let arma = text(addon);
        assert!(arma.contains(r#""MOD4":"FOLON\\Pipboy\\CharacterAssets\\Pipboy.nif""#), "{arma}");
        assert!(arma.contains(r#""MOD2":"Pipboy\\Characterassets\\PipboyLowPlayerInvisible.nif""#), "London's own mesh stays: {arma}");
        let fake = text(PIPBOY_FAKE);
        assert!(fake.contains(r#""KeywordCount":2"#) && fake.contains(&format!("{:06X}", forms.actor_keyword)), "{fake}");
        let omod = text(forms.model_mod);
        assert!(omod.contains(r#""Property":7"#), "{omod}");
        assert!(omod.contains(&format!(r#""Value1":{}"#, raw(forms.actor_keyword))), "{omod}");
        assert!(!text(forms.default_mod).contains("Properties"));
        let race = text(forms.race);
        assert!(race.contains("166729") && race.contains(ARM_PATHS[0].replace('\\', "\\\\").as_str()), "{race}");
        assert!(race.contains(&format!("{:06X}", forms.actor_keyword)), "{race}");

        let value = catalog("LondonWorldSpace.esm", &forms);
        assert_eq!(value["slot"], format!("{:06X}:LondonWorldSpace.esm", forms.attach_point));
        assert_eq!(value["models"][0]["addon"], "350A00:LondonWorldSpace.esm");
        assert_eq!(value["models"][0]["actorKeyword"], format!("{:06X}:LondonWorldSpace.esm", forms.actor_keyword));
        assert_eq!(value["models"][0]["style"], "london");
        std::fs::write(root.join("LondonWorldSpace.esm.json"), serde_json::to_string_pretty(&value).unwrap()).unwrap();
        assert_eq!(object_id("350A00:LondonWorldSpace.esm"), Some(0x350A00));
    }
}
