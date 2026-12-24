//! Skyrim skills for B21_NorthernFables: each skill AVIF's use/improve rates and perk tree, and the races' skill boosts
//! and starting attributes. FO4 AVIFs carry neither, so the runtime reads them from `Skills/<plugin>.json`. Skills are
//! FO4's hardcoded skill actor values (Skyrim AV index 6..23 -> Fallout4.esm 0x376..0x387).

use conv_core::error::ConversionError;
use std::path::Path;

use serde::Serialize;

use super::raw::{self, RawRecord, f32_at, u32_at};
use crate::game::Game;
use crate::run::ConversionRun;
use conv_legacy_model::ids::FormKey;
use conv_legacy_model::sym::StringInterner;

/// Skyrim.esm skill AVIFs AVOneHanded..AVEnchanting are 0x44C..0x45D, Skyrim actor values 6..23.
const FIRST_SKILL_AVIF: u32 = 0x44C;
const SKILL_COUNT: u32 = 18;
const FIRST_SKILL_AV: u32 = 6;
const FO4_FIRST_SKILL: u32 = 0x376;
const RACE_SKILL_BOOSTS: usize = 7;

fn fo4_skill(skyrim_av: u32) -> Option<String> {
    (FIRST_SKILL_AV..FIRST_SKILL_AV + SKILL_COUNT)
        .contains(&skyrim_av)
        .then(|| format!("{:06X}:Fallout4.esm", FO4_FIRST_SKILL + skyrim_av - FIRST_SKILL_AV))
}

#[derive(Debug, PartialEq, Serialize)]
struct PerkNode {
    index: u32,
    perk: Option<String>,
    x: u32,
    y: u32,
    horizontal: f32,
    vertical: f32,
    children: Vec<u32>,
}

#[derive(Serialize)]
struct Skill {
    actor_value: String,
    source: String,
    editor_id: String,
    name: String,
    description: String,
    use_mult: f32,
    use_offset: f32,
    improve_mult: f32,
    improve_offset: f32,
    perk_tree: Vec<PerkNode>,
}

#[derive(Debug, PartialEq, Serialize)]
struct SkillBonus {
    actor_value: String,
    bonus: i32,
}

#[derive(Serialize)]
struct Race {
    race: String,
    source: String,
    editor_id: String,
    skills: Vec<SkillBonus>,
    health: f32,
    magicka: f32,
    stamina: f32,
}

#[derive(Serialize)]
pub(crate) struct SkillRuntimeOutput {
    version: u32,
    source_game: &'static str,
    skills: Vec<Skill>,
    races: Vec<Race>,
    #[serde(skip)]
    plugin: String,
}

impl SkillRuntimeOutput {
    pub(crate) fn write(&self, mod_path: &Path) -> Result<u32, ConversionError> {
        let directory = mod_path.join(crate::game::NORTHERN_FABLES_RUNTIME_DIR).join("Skills");
        std::fs::create_dir_all(&directory).map_err(ConversionError::external)?;
        let bytes = serde_json::to_vec_pretty(self).map_err(ConversionError::external)?;
        std::fs::write(directory.join(format!("{}.json", self.plugin)), bytes).map_err(ConversionError::external)?;
        Ok(1)
    }
}

fn runtime_key(key: FormKey, interner: &StringInterner) -> String {
    format!("{:06X}:{}", key.local, interner.resolve(key.plugin).unwrap())
}

/// The skill's Skyrim actor value, for a Skyrim.esm skill AVIF (or a mod's override of one).
fn skill_av(key: FormKey, interner: &StringInterner) -> Option<u32> {
    let skyrim = interner.resolve(key.plugin)?.eq_ignore_ascii_case("Skyrim.esm");
    let offset = key.local.checked_sub(FIRST_SKILL_AVIF).filter(|offset| *offset < SKILL_COUNT)?;
    skyrim.then_some(FIRST_SKILL_AV + offset)
}

/// AVIF perk tree: per node `PNAM` perk, `FNAM`, `XNAM`/`YNAM` grid, `HNAM`/`VNAM` offsets, `SNAM`,
/// `CNAM` children (repeated), `INAM` index. `perk` maps the node's source perk (none for the root).
fn perk_tree(record: &RawRecord, mut perk: impl FnMut(FormKey) -> Option<String>) -> Vec<PerkNode> {
    let mut nodes: Vec<PerkNode> = Vec::new();
    for (sig, data) in &record.subs {
        if sig == b"PNAM" {
            let source = u32_at(data, 0).and_then(|raw| record.form(raw));
            nodes.push(PerkNode { index: 0, perk: source.and_then(&mut perk), x: 0, y: 0, horizontal: 0.0, vertical: 0.0, children: Vec::new() });
            continue;
        }
        let Some(node) = nodes.last_mut() else { continue };
        match sig {
            b"XNAM" => node.x = u32_at(data, 0).unwrap_or(0),
            b"YNAM" => node.y = u32_at(data, 0).unwrap_or(0),
            b"HNAM" => node.horizontal = f32_at(data, 0).unwrap_or(0.0),
            b"VNAM" => node.vertical = f32_at(data, 0).unwrap_or(0.0),
            b"CNAM" => node.children.extend(u32_at(data, 0)),
            b"INAM" => node.index = u32_at(data, 0).unwrap_or(0),
            _ => {}
        }
    }
    nodes
}

/// RACE `DATA`: 7 (actor value, bonus) skill boosts, then at 36/40/44 starting health, magicka and
/// stamina. `None` when the race boosts nothing and starts with nothing.
fn race_data(record: &RawRecord) -> Option<(Vec<SkillBonus>, [f32; 3])> {
    let data = record.first(b"DATA").filter(|data| data.len() >= 48)?;
    let skills: Vec<SkillBonus> = data[..RACE_SKILL_BOOSTS * 2]
        .chunks(2)
        .filter(|pair| pair[1] != 0)
        .filter_map(|pair| Some(SkillBonus { actor_value: fo4_skill(pair[0].into())?, bonus: (pair[1] as i8).into() }))
        .collect();
    let attributes = [36, 40, 44].map(|offset| f32_at(data, offset).unwrap_or(0.0));
    (!skills.is_empty() || attributes.iter().any(|value| *value != 0.0)).then_some((skills, attributes))
}

pub(crate) fn prepare_skill_runtime_output(run: &ConversionRun) -> Result<Option<SkillRuntimeOutput>, ConversionError> {
    if run.source != Game::SkyrimSe || run.target != Game::Fo4 {
        return Ok(None);
    }
    let mapper = run.mapper_state.as_ref().ok_or(ConversionError::InvalidData("Source skill mapper is unavailable".into()))?;
    let interner = &run.interner;
    let output_plugin = interner.intern(&run.config.output_plugin_name);
    let output_key = |key: FormKey| {
        mapper.source_to_target.get(&key).copied().filter(|target| target.plugin == output_plugin).map(|target| runtime_key(target, interner))
    };
    raw::read(run, |reader| {
        let mut skills = Vec::new();
        for key in reader.source_keys(*b"AVIF") {
            let Some(av) = skill_av(key, interner) else { continue };
            let record = reader.source(key)?;
            if record.deleted() {
                continue;
            }
            let rates = record.first(b"AVSK").unwrap_or_default();
            let rate = |offset| f32_at(rates, offset).unwrap_or(0.0);
            skills.push(Skill {
                actor_value: fo4_skill(av).unwrap(),
                source: key.format(interner),
                editor_id: record.eid().unwrap_or_default(),
                name: record.full.clone().unwrap_or_default(),
                description: record.desc.clone().unwrap_or_default(),
                use_mult: rate(0),
                use_offset: rate(4),
                improve_mult: rate(8),
                improve_offset: rate(12),
                perk_tree: perk_tree(&record, output_key),
            });
        }
        let mut races = Vec::new();
        for key in reader.source_keys(*b"RACE") {
            let record = reader.source(key)?;
            let (Some(target), Some((skills, [health, magicka, stamina]))) = (mapper.source_to_target.get(&key), race_data(&record)) else {
                continue;
            };
            if record.deleted() {
                continue;
            }
            races.push(Race {
                race: runtime_key(*target, interner),
                source: key.format(interner),
                editor_id: record.eid().unwrap_or_default(),
                skills,
                health,
                magicka,
                stamina,
            });
        }
        if skills.is_empty() && races.is_empty() {
            return Ok(None);
        }
        Ok(Some(SkillRuntimeOutput { version: 1, source_game: "skyrimse", skills, races, plugin: run.config.output_plugin_name.clone() }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_tree_and_race_boosts_read_from_raw_records() {
        let interner = StringInterner::new();
        let files = [interner.intern("Skyrim.esm")];
        let key = |local| FormKey { local, plugin: files[0] };
        let u32s = |v: u32| v.to_le_bytes().to_vec();
        let f32s = |v: f32| v.to_le_bytes().to_vec();
        let node = |perk: u32, x: u32, y: u32, children: &[u32], index: u32| {
            let mut subs = vec![(b"PNAM", u32s(perk)), (b"FNAM", u32s(0x3F80_0000)), (b"XNAM", u32s(x)), (b"YNAM", u32s(y)), (b"HNAM", f32s(0.5)), (b"VNAM", f32s(-0.25)), (b"SNAM", u32s(0x44C))];
            subs.extend(children.iter().map(|child| (b"CNAM", u32s(*child))));
            subs.push((b"INAM", u32s(index)));
            subs
        };
        let mut subs = vec![(b"EDID", b"AVOneHanded\0".to_vec()), (b"AVSK", [6.3f32, 0.0, 2.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect())];
        subs.extend(node(0, 1, 1, &[1, 2], 0));
        subs.extend(node(0x0BABE4, 2, 0, &[], 1));
        subs.extend(node(0x052D50, 3, 0, &[], 2));
        let avif = RawRecord::new(b"AVIF", key(0x44C), subs, &files);

        assert_eq!(skill_av(key(0x44C), &interner), Some(6));
        assert_eq!(skill_av(key(0x45D), &interner), Some(23));
        assert_eq!(skill_av(key(0x45E), &interner), None);
        assert_eq!(fo4_skill(6).as_deref(), Some("000376:Fallout4.esm"));
        assert_eq!(fo4_skill(23).as_deref(), Some("000387:Fallout4.esm"));

        // A node whose perk has no output form keeps its place with no perk.
        let tree = perk_tree(&avif, |perk| (perk.local == 0x0BABE4).then(|| "0BABE4:Skyrim.esm".to_owned()));
        assert_eq!(tree.len(), 3);
        assert_eq!(tree[0], PerkNode { index: 0, perk: None, x: 1, y: 1, horizontal: 0.5, vertical: -0.25, children: vec![1, 2] });
        assert_eq!((tree[1].index, tree[1].perk.as_deref(), tree[1].x, tree[1].children.len()), (1, Some("0BABE4:Skyrim.esm"), 2, 0));
        assert_eq!((tree[2].index, tree[2].perk.as_deref()), (2, None));
        assert_eq!(
            serde_json::to_value(&tree[0]).unwrap(),
            serde_json::json!({"index": 0, "perk": null, "x": 1, "y": 1, "horizontal": 0.5, "vertical": -0.25, "children": [1, 2]})
        );

        let mut data = vec![7, 10, 6, 5, 9, 5, 10, 5, 17, 5, 12, 5, 0xFF, 0, 0, 0];
        data.resize(48, 0);
        for offset in [36, 40, 44] {
            data[offset..offset + 4].copy_from_slice(&50.0f32.to_le_bytes());
        }
        let nord = RawRecord::new(b"RACE", key(0x013746), vec![(b"DATA", data)], &files);
        let (bonuses, attributes) = race_data(&nord).unwrap();
        assert_eq!(bonuses.len(), 6);
        assert_eq!(bonuses[0], SkillBonus { actor_value: "000377:Fallout4.esm".into(), bonus: 10 });
        assert_eq!(attributes, [50.0; 3]);
        assert!(race_data(&RawRecord::new(b"RACE", key(0x800), vec![(b"DATA", vec![0xFF, 0, 0xFF, 0].into_iter().chain([0; 44]).collect())], &files)).is_none());
    }
}
