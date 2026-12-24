//! `Research.json`: Starfield research projects (`RSPJ`): tab, prerequisite, perk requirements, material
//! costs and the recipes they unlock (the COBJs whose conditions test IsResearchComplete on them; the gate
//! stays the condition). A cost names its resource by EditorID: IRES become CMPOs of the same EditorID
//! (another phase), so the plugin resolves `editor_id` when `form` is null.

use std::collections::BTreeMap;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use super::{editor_id, editor_id_of, f32_at, field, form_key, subs, u16_at, u32_at, CatalogSource, CATALOG_VERSION};

pub const FILE: &str = "Research.json";
const IS_RESEARCH_COMPLETE: u16 = 874;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Research {
    pub version: u32,
    /// Menu tabs, in first-use order.
    pub categories: Vec<Category>,
    /// By the project's stand-in keyword.
    pub projects: BTreeMap<String, Project>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Category {
    pub keyword: Option<String>,
    pub editor_id: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Project {
    pub editor_id: String,
    pub source: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    pub workbench: Option<String>,
    pub sort: f32,
    pub tier: u8,
    pub prerequisite: Option<String>,
    /// The object the menu previews.
    pub preview: Option<String>,
    pub perks: Vec<PerkRank>,
    pub materials: Vec<Material>,
    /// Converted recipes gated on this project.
    pub unlocks: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PerkRank {
    pub perk: Option<String>,
    pub editor_id: String,
    pub rank: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Material {
    pub editor_id: String,
    /// Source signature: IRES (a resource, a CMPO in FO4) or the item itself (ALCH).
    pub signature: String,
    pub form: Option<String>,
    pub count: u32,
}

pub fn build(src: &dyn CatalogSource) -> Research {
    let mut unlocks: FxHashMap<u32, Vec<String>> = FxHashMap::default();
    for cobj in src.ids(b"COBJ") {
        let mut projects = Vec::new();
        src.each_sub(cobj, &mut |sig, data| {
            if sig == b"CTDA" && data.len() == 32 && u16_at(data, 8) == Some(IS_RESEARCH_COMPLETE) {
                projects.extend(u32_at(data, 12));
            }
        });
        projects.dedup();
        if let Some(key) = src.key(cobj) {
            projects.into_iter().for_each(|p| unlocks.entry(p).or_default().push(key.clone()));
        }
    }
    let material_sigs: FxHashMap<u32, [u8; 4]> =
        [b"IRES", b"ALCH", b"MISC", b"AMMO", b"INGR"].into_iter().flat_map(|sig| src.ids(sig).into_iter().map(move |raw| (raw, *sig))).collect();
    let rows = |data: Option<&[u8]>| data.unwrap_or_default().chunks_exact(12).filter_map(|r| Some((u32_at(r, 0)?, u32_at(r, 4)?))).collect::<Vec<_>>();
    let mut categories: Vec<Category> = Vec::new();
    let mut projects = BTreeMap::new();
    for raw in src.ids(b"RSPJ") {
        let Some(key) = src.key(raw) else { continue };
        let subs = subs(src, raw);
        let category = form_key(src, field(&subs, b"KNAM"));
        if let Some(knam) = field(&subs, b"KNAM").and_then(|d| u32_at(d, 0))
            && !categories.iter().any(|c| c.keyword == category)
        {
            categories.push(Category { keyword: category.clone(), editor_id: editor_id(src, knam) });
        }
        let mut entry = Project {
            editor_id: editor_id_of(&subs),
            source: src.source_key(raw),
            name: field(&subs, b"FULL").and_then(|d| src.text(d)),
            description: field(&subs, b"DESC").and_then(|d| src.text(d)),
            category,
            workbench: form_key(src, field(&subs, b"BNAM")),
            sort: field(&subs, b"SNAM").and_then(|d| f32_at(d, 0)).unwrap_or(0.0),
            tier: field(&subs, b"TNAM").and_then(|d| d.first().copied()).unwrap_or(0),
            prerequisite: form_key(src, field(&subs, b"RNAM")),
            preview: form_key(src, field(&subs, b"CNAM")),
            perks: rows(field(&subs, b"RQPK")).into_iter().map(|(perk, rank)| PerkRank { perk: src.key(perk), editor_id: editor_id(src, perk), rank }).collect(),
            materials: rows(field(&subs, b"FVPA"))
                .into_iter()
                .map(|(item, count)| Material { editor_id: editor_id(src, item), signature: material_sigs.get(&item).map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default(), form: src.key(item), count })
                .collect(),
            unlocks: unlocks.remove(&raw).unwrap_or_default(),
        };
        entry.unlocks.sort();
        projects.insert(key, entry);
    }
    Research { version: CATALOG_VERSION, categories, projects }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::tests::{id, round_trip, z, Mem, Real};

    fn row(form: u32, count: u32) -> Vec<u8> {
        [id(form), id(count), id(0)].concat()
    }

    #[test]
    fn projects_costs_perks_and_unlocks() {
        let mut m = Mem::default();
        m.add(0x389F15, b"RSPJ", &[(b"EDID", z("Outpost_Research_PowerGeneration_02")), (b"BNAM", id(0x29B044)), (b"FVPA", [row(0x24576E, 20), row(0x5000, 2)].concat()), (b"RQPK", row(0x2C59E0, 2)), (b"SNAM", 13.0f32.to_le_bytes().to_vec()), (b"TNAM", vec![0]), (b"KNAM", id(0x2956BF)), (b"RNAM", id(0x389F14))]);
        m.add(0x389F14, b"RSPJ", &[(b"EDID", z("Outpost_Research_PowerGeneration_01")), (b"KNAM", id(0x2956BF))]);
        m.add(0x24576E, b"IRES", &[(b"EDID", z("ResMfg_Tier01_ZeroWire"))]);
        m.add(0x5000, b"ALCH", &[(b"EDID", z("Food_Tea"))]);
        m.add(0x2C59E0, b"PERK", &[(b"EDID", z("Skill_OutpostEngineering"))]);
        m.add(0x2956BF, b"KYWD", &[(b"EDID", z("Category_ResearchOutpost"))]);
        let mut gate = vec![0u8; 32];
        gate[8..10].copy_from_slice(&IS_RESEARCH_COMPLETE.to_le_bytes());
        gate[12..16].copy_from_slice(&0x389F15u32.to_le_bytes());
        m.add(0x7000, b"COBJ", &[(b"CTDA", gate.clone())]);
        m.add(0x7001, b"COBJ", &[(b"CTDA", gate)]);
        m.unmapped.extend([0x24576E, 0x7001]);
        let r = build(&m);
        assert_eq!(r.categories, [Category { keyword: Some("Starfield.esm|2956BF".into()), editor_id: "Category_ResearchOutpost".into() }]);
        let p = &r.projects["Starfield.esm|389F15"];
        assert_eq!((p.prerequisite.as_deref(), p.sort, p.workbench.as_deref()), (Some("Starfield.esm|389F14"), 13.0, Some("Starfield.esm|29B044")));
        assert_eq!(p.materials[0], Material { editor_id: "ResMfg_Tier01_ZeroWire".into(), signature: "IRES".into(), form: None, count: 20 });
        assert_eq!((p.materials[1].signature.as_str(), p.materials[1].form.as_deref()), ("ALCH", Some("Starfield.esm|005000")));
        assert_eq!(p.perks, [PerkRank { perk: Some("Starfield.esm|2C59E0".into()), editor_id: "Skill_OutpostEngineering".into(), rank: 2 }]);
        assert_eq!(p.unlocks, ["Starfield.esm|007000"], "an unconverted recipe is left out");
        round_trip(&r);
    }

    #[test]
    #[ignore = "reads the installed Starfield.esm (STARFIELD_ESM)"]
    fn real_research() {
        let r = build(&Real::open());
        let json = round_trip(&r);
        assert_eq!(r.projects.len(), 82);
        assert_eq!(r.projects.values().filter(|p| p.prerequisite.is_some()).count(), 56);
        assert_eq!(r.projects.values().filter(|p| !p.perks.is_empty()).count(), 67);
        assert!(r.projects.values().all(|p| !p.unlocks.is_empty()), "every project unlocks a recipe");
        let p = &r.projects["Starfield.esm|389F14"];
        assert_eq!((p.editor_id.as_str(), p.category.as_deref(), p.materials.len()), ("Outpost_Research_PowerGeneration_01", Some("Starfield.esm|2956BF"), 6));
        assert_eq!(p.perks[0].editor_id, "Skill_OutpostEngineering");
        assert_eq!(p.materials.iter().filter(|m| m.signature == "IRES").count(), 6);
        let rows: usize = r.projects.values().map(|p| p.materials.len()).sum();
        let unlocks: usize = r.projects.values().map(|p| p.unlocks.len()).sum();
        println!("categories {:?}, material rows {rows}, unlocks {unlocks}", r.categories.iter().map(|c| &c.editor_id).collect::<Vec<_>>());
        println!("{}", serde_json::to_string(&json["projects"]["Starfield.esm|389F14"]).unwrap());
    }
}
