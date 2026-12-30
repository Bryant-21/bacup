use conv_core::error::ConversionError;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use havok_native::hkx::types::HkxValue;
use havok_native::hkx::{HkxFile, HkxMember, HkxObject};
use serde::{Deserialize, Serialize};

pub mod assets;
mod boss;
mod bow;
mod bow_power_armor;
mod charge;
mod draw;
mod furniture;
mod jump;
mod locomotion;
pub mod records;
pub mod recovery;
mod sneak;

pub const PLAN_PATH: &str = "debug/fo76_behaviors/plan.json";
pub const VERSION: &str = "hk_2014.1.0-r1";

pub(crate) fn enabled(
    session: &crate::session::PluginSession,
    config: &crate::fixups::FixupConfig,
) -> bool {
    session
        .source_slot_opt()
        .and_then(|s| s.parsed.game.as_deref())
        == Some("fo76")
        && session.target_slot().parsed.game.as_deref() == Some("fo4")
        && config.mod_path.is_some()
        && config.source_extracted_dir.is_some()
}

#[derive(Default, Serialize, Deserialize)]
pub struct Plan {
    pub routes: Vec<Route>,
    pub projects: BTreeMap<String, Project>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Project {
    pub source: String,
    pub destination: String,
    pub vanilla: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Route {
    pub source: String,
    pub destination: String,
    pub project: String,
    pub dependencies: BTreeMap<String, String>,
    pub animations: BTreeMap<String, String>,
    pub draw_event: Option<String>,
    /// The race block's animation folders: with project and graph they tell routes apart (empty for a root route).
    #[serde(default)]
    pub paths: Vec<String>,
}

pub fn clean(path: &str) -> String {
    let forward = path.replace('\\', "/").to_ascii_lowercase();
    let mut parts = Vec::new();
    for part in forward.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

pub fn combat_graph(path: &str) -> bool {
    let path = clean(path);
    path.starts_with("actors/")
        && path.contains("/behaviors/")
        && ![
            "furniture",
            "facegen",
            "pipboy",
            "workshop",
            "terminal",
            "paired",
            "flavor",
        ]
        .iter()
        .any(|part| path.contains(part))
}

pub fn furniture_graph(path: &str) -> bool {
    let path = clean(path);
    path.starts_with("actors/") && path.contains("/behaviors/") && path.contains("furniture")
}

pub fn preserved_graph(path: &str) -> bool {
    combat_graph(path) || furniture_graph(path)
}

pub fn project_dir(graph: &str) -> String {
    clean(graph)
        .split("/behaviors/")
        .next()
        .unwrap()
        .to_string()
}

pub fn relative_asset(owner_dir: &str, path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = if path.to_ascii_lowercase().starts_with("actors/") {
        path
    } else {
        format!("{owner_dir}/{path}")
    };
    let path = clean(&path);
    if path.ends_with(".hkt") {
        format!("{}.hkx", &path[..path.len() - 4])
    } else if !path.ends_with(".hkx") {
        format!("{path}.hkx")
    } else {
        path
    }
}

pub fn relative_path(owner: &str, target: &str) -> String {
    let owner = clean(owner);
    let target = clean(target);
    let a: Vec<_> = owner.split('/').collect();
    let b: Vec<_> = target.split('/').collect();
    let shared = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    std::iter::repeat_n("..", a.len() - shared)
        .chain(b[shared..].iter().copied())
        .collect::<Vec<_>>()
        .join("\\")
}

pub fn meshes(root: &Path) -> PathBuf {
    if source_vfs::is_dir(&root.join("Meshes")) {
        root.join("Meshes")
    } else if source_vfs::is_dir(&root.join("meshes")) {
        root.join("meshes")
    } else {
        root.to_path_buf()
    }
}

/// Shortest readable HKX: a packfile header is 0x40 bytes on its own.
pub(crate) const MIN_HKX_LEN: usize = 0x40;

pub(crate) fn source_bytes(path: &Path) -> Result<Vec<u8>, ConversionError> {
    let bytes = source_vfs::read(path).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))?;
    if bytes.len() < MIN_HKX_LEN {
        return Err(ConversionError::ShortHavokInput { path: path.to_path_buf() });
    }
    Ok(bytes)
}

pub fn read(path: &Path) -> Result<HkxFile, ConversionError> {
    parse(&source_bytes(path)?, path)
}

pub(crate) fn parse(bytes: &[u8], path: &Path) -> Result<HkxFile, ConversionError> {
    HkxFile::read(bytes).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))
}

pub fn value<'a>(object: &'a HkxObject, name: &str) -> Option<&'a HkxValue> {
    object
        .members
        .iter()
        .find(|m| m.name == name)
        .map(|m| &m.value)
}
pub fn text(value: &HkxValue) -> Option<&str> {
    match value {
        HkxValue::String { value, .. } => Some(value),
        _ => None,
    }
}
pub fn string(object: &HkxObject, name: &str) -> String {
    value(object, name)
        .and_then(text)
        .unwrap_or_default()
        .to_string()
}
pub fn number(value: &HkxValue) -> Option<f32> {
    match value {
        HkxValue::F32(x) => Some(*x),
        HkxValue::I8(x) => Some(*x as f32),
        HkxValue::I16(x) => Some(*x as f32),
        HkxValue::I32(x) => Some(*x as f32),
        HkxValue::U8(x) => Some(*x as f32),
        HkxValue::U16(x) => Some(*x as f32),
        HkxValue::U32(x) => Some(*x as f32),
        _ => None,
    }
}
pub fn pointer(object: &HkxObject, name: &str) -> Option<usize> {
    match value(object, name)? {
        HkxValue::Pointer(p) => *p,
        _ => None,
    }
}
pub fn array(object: &HkxObject, name: &str) -> Vec<HkxValue> {
    match value(object, name) {
        Some(HkxValue::Array(v)) => v.clone(),
        _ => vec![],
    }
}
pub fn pointers(object: &HkxObject, name: &str) -> Vec<usize> {
    array(object, name)
        .iter()
        .filter_map(|v| match v {
            HkxValue::Pointer(p) => *p,
            _ => None,
        })
        .collect()
}
pub fn set(object: &mut HkxObject, name: &str, value: HkxValue) {
    if let Some(member) = object.members.iter_mut().find(|m| m.name == name) {
        member.value = value;
    } else {
        object.members.push(HkxMember {
            name: name.into(),
            value,
        });
    }
}
pub fn set_string(object: &mut HkxObject, name: &str, value: &str) {
    set(
        object,
        name,
        HkxValue::String {
            value: value.into(),
            is_null: false,
        },
    );
}
pub fn add(file: &mut HkxFile, mut object: HkxObject) -> usize {
    let index = file.objects().len();
    object.name = Some(format!("#B21_{index}"));
    file.push_object(object);
    index
}

/// Declares a graph variable typed like the variable at `like` and returns its index.
fn add_variable(file: &mut HkxFile, name: &str, like: usize, word: i32) -> Result<usize, ConversionError> {
    let missing = |what: &str| ConversionError::Missing(format!("cannot declare {name}: missing {what}"));
    let data = file
        .objects()
        .iter()
        .position(|o| o.class_name == "hkbBehaviorGraphData")
        .ok_or_else(|| missing("graph data"))?;
    let strings = pointer(&file.objects()[data], "stringData").ok_or_else(|| missing("graph strings"))?;
    let values = pointer(&file.objects()[data], "variableInitialValues").ok_or_else(|| missing("initial values"))?;
    let mut names = array(&file.objects()[strings], "variableNames");
    let mut infos = array(&file.objects()[data], "variableInfos");
    let mut initial = array(&file.objects()[values], "wordVariableValues");
    if names.len() != infos.len() || names.len() != initial.len() {
        return Err(ConversionError::InvalidData(format!("cannot declare {name}: variable tables differ in length")));
    }
    let index = names.len();
    names.push(HkxValue::String { value: name.into(), is_null: false });
    infos.push(infos.get(like).cloned().ok_or_else(|| missing("variable type"))?);
    initial.push(HkxValue::Object(vec![HkxMember { name: "value".into(), value: HkxValue::I32(word) }]));
    set(&mut file.objects_mut()[strings], "variableNames", HkxValue::Array(names));
    set(&mut file.objects_mut()[data], "variableInfos", HkxValue::Array(infos));
    set(&mut file.objects_mut()[values], "wordVariableValues", HkxValue::Array(initial));
    Ok(index)
}

pub fn dependencies(
    source: &Path,
    graph: &str,
    cache: &mut BTreeMap<String, HkxFile>,
) -> Result<Vec<String>, ConversionError> {
    let mut pending = vec![clean(graph)];
    let mut found = std::collections::BTreeSet::new();
    while let Some(path) = pending.pop() {
        if !found.insert(path.clone()) {
            continue;
        }
        if !cache.contains_key(&path) {
            cache.insert(path.clone(), read(&source.join(&path))?);
        }
        for object in cache[&path].objects() {
            if object.class_name == "hkbBehaviorReferenceGenerator" {
                pending.push(relative_asset(
                    &project_dir(&path),
                    &string(object, "behaviorName"),
                ));
            }
        }
    }
    Ok(found.into_iter().collect())
}

pub fn project_roots(source: &Path, project: &str) -> Result<Vec<String>, ConversionError> {
    let file = read(&source.join(project))?;
    let dir = project
        .rsplit_once('/')
        .ok_or(ConversionError::InvalidData("project has no parent directory".into()))?
        .0;
    let mut roots = Vec::new();
    for strings in file
        .objects()
        .iter()
        .filter(|o| o.class_name == "hkbProjectStringData")
    {
        for name in array(strings, "characterFilenames").iter().filter_map(text) {
            let character = read(&source.join(relative_asset(dir, name)))?;
            for strings in character
                .objects()
                .iter()
                .filter(|o| o.class_name == "hkbCharacterStringData")
            {
                roots.push(relative_asset(dir, &string(strings, "behaviorFilename")));
            }
        }
    }
    roots.sort();
    roots.dedup();
    Ok(roots)
}

pub fn resolve_animation(
    source: &Path,
    graph: &str,
    name: &str,
    paths: &[String],
) -> Option<String> {
    // Resolve against the project before `clean`: on its own, a leading `..` to another actor's folder is dropped.
    let fallback = relative_asset(&project_dir(graph), name);
    let leaf = fallback.rsplit('/').next()?;
    paths
        .iter()
        .map(|path| clean(&format!("{path}/{leaf}")))
        .chain(std::iter::once(fallback.clone()))
        .find(|candidate| source_vfs::is_file(&source.join(candidate)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clips_borrowed_from_another_actor_resolve_to_that_actor() {
        let source = tempfile::tempdir().unwrap();
        for clip in ["feralghoul/animations/attack5.hkx", "radroach/animations/attack1.hkx", "alien/animations/attack1.hkx"] {
            let path = source.path().join("actors").join(clip);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"clip").unwrap();
        }
        let resolve = |name: &str| {
            resolve_animation(source.path(), "actors/shared/behaviors/sharedcorebehavior.hkx", name, &["actors/radroach/animations".into()])
        };
        assert_eq!(resolve(r"..\FeralGhoul\Animations\Attack5.hkt").as_deref(), Some("actors/feralghoul/animations/attack5.hkx"));
        assert_eq!(resolve(r"..\Alien\Animations\Attack1.hkt").as_deref(), Some("actors/radroach/animations/attack1.hkx"));
        assert_eq!(resolve(r"..\Alien\Animations\DodgeLeft.hkt"), None);
    }

    #[test]
    fn behavior_scopes_and_nested_project_paths_keep_namespaces() {
        {
            for path in [
                "Actors/Character/Behaviors/MeleeBehavior.hkx",
                "Actors/MoleMiner/Behaviors/MoleMinerRootBehavior.hkx",
                "Actors/Character/_1stPerson/Behaviors/GunBehavior.hkx",
            ] {
                assert!(combat_graph(path));
            }
            for path in [
                "Actors/Character/Behaviors/FurnitureBed.hkx",
                "Actors/Character/Behaviors/FaceGen.hkx",
            ] {
                assert!(!combat_graph(path));
            }
        }
        {
            for path in [
                "Actors/Character/Behaviors/WorkbenchFurnitureBehavior.hkx",
                "Actors/Character/Behaviors/FurnitureBed.hkx",
                r"Actors\Character\Behaviors\B21_FO76_workbenchfurniturebehavior_123.hkx",
            ] {
                assert!(furniture_graph(path));
                assert!(preserved_graph(path));
                assert!(!combat_graph(path));
            }
            assert!(!preserved_graph(
                "Furniture/Workstations/WorkbenchTinkers/WorkbenchTinkers.hkx"
            ));
            assert!(!preserved_graph("Actors/Character/Behaviors/FaceGen.hkx"));
        }
        {
            assert_eq!(
                project_dir("actors/B21_FO76/moleminer/behaviors/gun_abc.hkx"),
                "actors/b21_fo76/moleminer"
            );
            assert_eq!(
                relative_path(
                    "actors/B21_FO76/moleminer",
                    "actors/B21_FO76/source/actors/moleminer/animations/run.hkx"
                ),
                "..\\source\\actors\\moleminer\\animations\\run.hkx"
            );
        }
    }
}
