//! `QuestRewards.json`: what a Starfield quest pays when a stage's log entry runs. Each `QSDT` entry ends in a reward
//! block: a `QSRD` count, that many rewards (`QRXP` experience global, `QRCR` credits global, `QRRD` item and count
//! rows, conditions), an empty `QSRD`. FO4 quests have no rewards, so B21_ToTheStars pays them.
//!
//! A reward's conditions, after those of its log entry, go to `ConditionForms.json` as one more form, named by index.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::condition_forms::{with_lowering, ConditionForms};
use super::{editor_id_of, global_value, subs, u16_at, u32_at, CatalogSource, GlobalValue, Subs, CATALOG_VERSION};

pub const FILE: &str = "QuestRewards.json";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct QuestRewards {
    pub version: u32,
    /// By the converted quest.
    pub quests: BTreeMap<String, Quest>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Quest {
    pub editor_id: String,
    pub rewards: Vec<Reward>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Reward {
    pub stage: u16,
    /// `ConditionForms.json` index; the reward is unconditional without one.
    pub conditions: Option<u16>,
    pub experience: Option<GlobalValue>,
    pub credits: Option<GlobalValue>,
    pub items: Vec<Item>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Item {
    pub form: String,
    pub count: u32,
}

/// One reward as the source has it.
#[derive(Default)]
struct Raw {
    stage: u16,
    fields: Subs,
    conditions: Subs,
}

fn raw_rewards(subs: Subs) -> Vec<Raw> {
    let mut out: Vec<Raw> = Vec::new();
    let mut stage = None;
    let mut entry_conditions: Subs = Vec::new();
    let mut in_rewards = false;
    for (sig, data) in subs {
        match &sig {
            b"INDX" => (stage, in_rewards) = (u16_at(&data, 0), false),
            b"QSDT" => {
                entry_conditions.clear();
                in_rewards = false;
            }
            // Objectives and aliases follow the stages, with conditions of their own.
            b"QOBJ" | b"ALST" | b"ALLS" | b"ALCS" => (stage, in_rewards) = (None, false),
            b"QSRD" => in_rewards = u32_at(&data, 0).is_some_and(|count| count > 0),
            b"QRXP" if in_rewards => out.extend(stage.map(|stage| Raw { stage, fields: vec![(sig, data)], conditions: entry_conditions.clone() })),
            b"QRCR" | b"QRRD" if in_rewards => {
                if let Some(reward) = out.last_mut() {
                    reward.fields.push((sig, data));
                }
            }
            b"CTDA" | b"CIS1" | b"CIS2" if in_rewards => {
                if let Some(reward) = out.last_mut() {
                    reward.conditions.push((sig, data));
                }
            }
            b"CTDA" | b"CIS1" | b"CIS2" if stage.is_some() => entry_conditions.push((sig, data)),
            _ => {}
        }
    }
    out
}

pub fn build(src: &dyn CatalogSource, forms: &mut ConditionForms) -> QuestRewards {
    with_lowering(src, |_, lower| {
        let mut quests = BTreeMap::new();
        for raw in src.ids(b"QUST") {
            let subs = subs(src, raw);
            let Some(key) = src.key(raw) else { continue };
            let editor_id = editor_id_of(&subs);
            let mut rewards = Vec::new();
            for reward in raw_rewards(subs) {
                let global = |sig: &[u8; 4]| global_value(src, reward.fields.iter().find(|(s, _)| s == sig).map(|(_, d)| d.as_slice()));
                let items: Vec<Item> = reward
                    .fields
                    .iter()
                    .filter(|(sig, _)| sig == b"QRRD")
                    .filter_map(|(_, d)| Some(Item { form: src.key(u32_at(d, 0)?)?, count: u32_at(d, 4)?.max(1) }))
                    .collect();
                let (experience, credits) = (global(b"QRXP"), global(b"QRCR"));
                if experience.is_none() && credits.is_none() && items.is_empty() {
                    continue;
                }
                let conditions = (!reward.conditions.is_empty())
                    .then(|| forms.push(None, src.source_key(raw), format!("{editor_id} stage {} reward", reward.stage), Some(key.clone()), lower(&reward.conditions)));
                rewards.push(Reward { stage: reward.stage, conditions, experience, credits, items });
            }
            if !rewards.is_empty() {
                quests.insert(key, Quest { editor_id, rewards });
            }
        }
        QuestRewards { version: CATALOG_VERSION, quests }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::condition_forms;
    use crate::catalogs::tests::{id, round_trip, z, Mem, Real};

    fn stage_done(quest: u32) -> Vec<u8> {
        let mut b = vec![0u8; 32];
        b[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        b[8..10].copy_from_slice(&59u16.to_le_bytes());
        b[12..16].copy_from_slice(&quest.to_le_bytes());
        b
    }

    fn mem() -> Mem {
        let mut m = Mem::default();
        m.add(0xDF3E0, b"GLOB", &[(b"EDID", z("XPReward")), (b"FLTV", 400f32.to_le_bytes().to_vec())]);
        m.add(0x6BAD6, b"GLOB", &[(b"EDID", z("CreditsReward")), (b"FLTV", 2500f32.to_le_bytes().to_vec())]);
        m
    }

    #[test]
    fn each_alternative_carries_its_entry_and_own_conditions() {
        let mut m = mem();
        m.unmapped.push(0x999);
        m.add(0x1000, b"QUST", &[
            (b"EDID", z("Side")),
            (b"INDX", vec![10, 0, 0, 0]),
            (b"QSDT", vec![0]),
            (b"QSRD", id(0)),
            (b"QSRD", vec![]),
            (b"INDX", vec![200, 0, 0, 0]),
            (b"QSDT", vec![1]),
            (b"CTDA", stage_done(0x1001)),
            (b"QSRD", id(2)),
            (b"QRXP", id(0xDF3E0)),
            (b"QRCR", id(0)),
            (b"QRRD", [id(0x26B09), id(3)].concat()),
            (b"QRRD", [id(0x999), id(1)].concat()),
            (b"QRXP", id(0)),
            (b"QRCR", id(0x6BAD6)),
            (b"CTDA", stage_done(0x1002)),
            (b"QSRD", vec![]),
            (b"QSDT", vec![0]),
            (b"QSRD", id(1)),
            (b"QRXP", id(0)),
            (b"QRCR", id(0x6BAD6)),
            (b"QSRD", vec![]),
            (b"QOBJ", vec![1, 0]),
            (b"CTDA", stage_done(0x1003)),
        ]);
        m.add(0x1004, b"QUST", &[(b"EDID", z("Unpaid")), (b"INDX", vec![10, 0, 0, 0]), (b"QSDT", vec![0]), (b"QSRD", id(0)), (b"QSRD", vec![])]);
        let mut forms = condition_forms::build(&m);
        let c = build(&m, &mut forms);
        assert_eq!(c.quests.len(), 1);
        let rewards = &c.quests["Starfield.esm|001000"].rewards;
        assert_eq!(rewards.iter().map(|r| (r.stage, r.conditions)).collect::<Vec<_>>(), [(200, Some(0)), (200, Some(1)), (200, None)]);
        assert_eq!(rewards[0].items, [Item { form: "Starfield.esm|026B09".into(), count: 3 }], "an item that did not convert is left out");
        assert_eq!(rewards[0].experience.as_ref().and_then(|g| g.value), Some(400.0));
        assert_eq!((rewards[0].credits.is_none(), rewards[1].credits.as_ref().and_then(|g| g.value)), (true, Some(2500.0)));
        assert_eq!(forms.forms.iter().map(|f| f.rows.len()).collect::<Vec<_>>(), [1, 2], "the entry's row leads the second reward's own");
        assert_eq!(forms.forms[1].owner_quest.as_deref(), Some("Starfield.esm|001000"));
        round_trip(&c);
    }

    #[test]
    #[ignore = "reads the installed Starfield.esm (STARFIELD_ESM)"]
    fn real_rewards() {
        let src = Real::open();
        let mut forms = condition_forms::build(&src);
        let before = forms.forms.len();
        let c = build(&src, &mut forms);
        round_trip(&c);
        let added = &forms.forms[before..];
        let lossy: Vec<_> = added.iter().filter(|f| f.lossy).map(|f| (&f.editor_id, &f.reasons)).collect();
        println!("{} quests, {} rewards, {} conditioned, lossy {lossy:?}", c.quests.len(), c.quests.values().map(|q| q.rewards.len()).sum::<usize>(), added.len());
        println!("{}", serde_json::to_string(&c.quests["Starfield.esm|0114CD"]).unwrap());
        assert!(c.quests.len() > 300 && c.quests["Starfield.esm|0114CD"].editor_id == "MQ102");
    }
}
