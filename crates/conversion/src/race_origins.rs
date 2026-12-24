//! Race origins: the catalog of races the player can pick, `F4SE/Plugins/FusionFramework/Origins/<plugin>.json`
//! (format in `mods/fusion-framework-fo4/docs/origins.md`). Written for every pair whose source races share one
//! FO4 race (`conv_translate::race_markers`).

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use conv_core::error::ConversionError;
use conv_legacy_model::formkey_mapper::MapperState;
use conv_legacy_model::ids::FormKey;
use conv_legacy_model::sym::StringInterner;
use conv_translate::world::RACE_MARKERS;
use serde::Serialize;

/// The target marker of a source race, when it has one.
pub(crate) fn marker(mapper: &MapperState, race: FormKey, interner: &StringInterner) -> Option<FormKey> {
    mapper.source_to_target.get(&FormKey { plugin: interner.intern(RACE_MARKERS), local: race.local }).copied()
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Height {
    pub male: f32,
    pub female: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct BySex<T> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub male: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub female: Option<T>,
}

impl<T> BySex<T> {
    fn is_empty(&self) -> bool {
        self.male.is_none() && self.female.is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct Skin {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub face: Option<String>,
    /// The colors of FO4's own skin tone that suit the race.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tones: Vec<String>,
    /// The armor worn as the naked skin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub armor: Option<String>,
}

/// One whole head of a race that has only those.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct HeadPreset {
    pub parts: Vec<String>,
    /// The skin tone that gives the body the head's color.
    pub tone: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Paint {
    /// A face paint mask, under `Textures`.
    pub texture: String,
    pub colors: Vec<String>,
}

#[derive(Default)]
pub(crate) struct SexLook {
    pub skin: Skin,
    pub head_parts: Vec<String>,
    pub replace_parts: BTreeMap<String, String>,
    pub warpaint: Vec<Paint>,
    pub presets: Vec<HeadPreset>,
}

impl SexLook {
    pub(crate) fn drop_parts(&mut self, lost: &HashSet<String>) {
        self.head_parts.retain(|key| !lost.contains(key));
        self.replace_parts.retain(|_, key| !lost.contains(key));
        self.presets.iter_mut().for_each(|preset| preset.parts.retain(|key| !lost.contains(key)));
    }
}

/// A race's look on FO4's human head, worn while its origin is chosen.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Look {
    #[serde(skip_serializing_if = "BySex::is_empty")]
    pub skin: BySex<Skin>,
    /// The race's own eyes and hair, to offer beside FO4's.
    #[serde(skip_serializing_if = "BySex::is_empty")]
    pub head_parts: BySex<Vec<String>>,
    /// FO4's head parts and what the race wears in their place.
    #[serde(skip_serializing_if = "BySex::is_empty")]
    pub replace_parts: BySex<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "BySex::is_empty")]
    pub warpaint: BySex<Vec<Paint>>,
    /// The only heads of a race whose own is not FO4's.
    #[serde(skip_serializing_if = "BySex::is_empty")]
    pub presets: BySex<Vec<HeadPreset>>,
}

impl Look {
    pub(crate) fn set(&mut self, female: bool, look: SexLook) {
        // An absent value means FO4's own; an empty one would mean none at all.
        fn put<T: Default + PartialEq>(both: &mut BySex<T>, female: bool, value: T) {
            *(if female { &mut both.female } else { &mut both.male }) = (value != T::default()).then_some(value);
        }
        put(&mut self.skin, female, look.skin);
        put(&mut self.head_parts, female, look.head_parts);
        put(&mut self.replace_parts, female, look.replace_parts);
        put(&mut self.warpaint, female, look.warpaint);
        put(&mut self.presets, female, look.presets);
    }
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct Origin {
    /// Saved games store it, so never rename one.
    pub id: &'static str,
    pub name: &'static str,
    pub marker: String,
    pub height: Height,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub abilities: Vec<String>,
    #[serde(flatten)]
    pub look: Option<Look>,
}

#[derive(Serialize)]
pub(crate) struct OriginCatalog {
    pub origins: Vec<Origin>,
}

impl OriginCatalog {
    pub(crate) fn write(&self, mod_path: &Path, plugin: &str) -> Result<(), ConversionError> {
        let directory = mod_path.join(crate::game::FUSION_FRAMEWORK_RUNTIME_DIR).join("Origins");
        std::fs::create_dir_all(&directory).map_err(ConversionError::external)?;
        let bytes = serde_json::to_vec_pretty(self).map_err(ConversionError::external)?;
        std::fs::write(directory.join(format!("{plugin}.json")), bytes).map_err(ConversionError::external)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_is_listed_by_kind_then_sex_without_the_parts_that_failed() {
        let mut female = SexLook {
            skin: Skin { tones: vec!["#102030".into()], ..Default::default() },
            head_parts: vec!["000001:Out.esm".into(), "000002:Out.esm".into()],
            replace_parts: [("0CFB3F:Fallout4.esm".to_string(), "000003:Out.esm".to_string())].into(),
            warpaint: Vec::new(),
            presets: vec![HeadPreset { parts: vec!["000004:Out.esm".into(), "000002:Out.esm".into()], tone: "#808080".into() }],
        };
        female.drop_parts(&HashSet::from(["000002:Out.esm".to_string()]));
        let mut look = Look::default();
        look.set(true, female);
        let origin = Origin { id: "orc", name: "Orc", marker: String::new(), height: Height { male: 1.0, female: 1.0 }, abilities: Vec::new(), look: Some(look) };
        let json = serde_json::to_value(&origin).unwrap();
        assert_eq!(json["headParts"]["female"], serde_json::json!(["000001:Out.esm"]));
        assert_eq!(json["replaceParts"]["female"]["0CFB3F:Fallout4.esm"], "000003:Out.esm");
        assert_eq!(json["skin"], serde_json::json!({ "female": { "tones": ["#102030"] } }));
        assert!(json.get("warpaint").is_none());
        assert_eq!(json["presets"]["female"], serde_json::json!([{ "parts": ["000004:Out.esm"], "tone": "#808080" }]));
        let plain = serde_json::to_value(Origin { look: None, ..origin }).unwrap();
        assert!(plain.get("skin").is_none() && plain.get("look").is_none());
    }
}
