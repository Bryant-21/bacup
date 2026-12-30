//! Pads every `SCEN` player-dialogue action out to all four player-topic slots (and all four NPC-response
//! slots when it answers any), minting an empty scene `DIAL` for each gap. XDI (a required master) walks the
//! four player-topic slots in lockstep with the four NPC-response slots and dereferences the player topic
//! without a null check (`XDI.dll+0004E2F`). FO76 stores choices as a variable-length list, so a two-choice
//! action ships `PTOP`+`NTOP` only and crashes when its menu opens. The NPC side is null-checked, so actions
//! with no NPC responses (601 in `Fallout4.esm`) keep it empty. `CWPointLookoutFO4.esm` carries scene DIALs
//! of exactly `PNAM QNAM DATA SNAM TIFC`, so each pad copies a sibling slot's DIAL with `TIFC` = 0.
//! An action without any topic (MTN_MQ_Rose_MadiganScene) crashes the same way and offers nothing: it goes.

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::world::{FormKey, World};

use super::{OBJECT_ID, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "pad_scene_player_dialogue_topics", build };

const PLAYER_SLOTS: [Sig; 4] = [*b"PTOP", *b"NTOP", *b"NETO", *b"QTOP"];
const NPC_SLOTS: [Sig; 4] = [*b"NPOT", *b"NNGT", *b"NNUT", *b"NQUT"];
/// What a player-dialogue action holds besides topics and subtype keywords.
const TOPICLESS_FIELDS: [Sig; 8] = [*b"ANAM", *b"NAM0", *b"ALID", *b"INAM", *b"FNAM", *b"SNAM", *b"ENAM", *b"DTGT"];
const DONOR_FIELDS: [Sig; 4] = [*b"PNAM", *b"QNAM", *b"DATA", *b"SNAM"];
const QUEST_CHILD_GROUP: i32 = 10;

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let target_game = run.target_game;
    Ok((target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

/// One player-dialogue action row missing at least one slot; `row_start` is its `ANAM` index and `action`
/// names the action for its pads' keys: its own `INAM` action index (`inam:N`), else its position among the
/// scene's rows (`row:N`), which moves when rows are added or reordered.
struct ActionPlan {
    row_start: usize,
    action: String,
    missing: Vec<Sig>,
    player_donor: u32,
    npc_donor: u32,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let own = world.target.own_index();
        let own_quests: FxHashSet<u32> =
            world.target_form_ids(b"QUST").into_iter().filter(|raw| raw >> 24 >= own).map(|raw| raw & OBJECT_ID).collect();

        let mut scen_ids = world.target_form_ids(b"SCEN");
        scen_ids.sort_by_key(|raw| raw & OBJECT_ID);
        let scenes: Vec<(Rec, bool, Vec<ActionPlan>)> = scen_ids
            .into_iter()
            .filter_map(|raw| world.target_record(raw))
            .map(|mut rec| {
                let dropped = drop_topicless_choices(&mut rec);
                let plans = plan_scene(&rec);
                (rec, dropped, plans)
            })
            .filter(|(_, dropped, plans)| *dropped || !plans.is_empty())
            .collect();

        let scene_sources = crate::lowest_sources(world, &scenes.iter().map(|(rec, ..)| rec.form_id).collect());
        let mut donors: FxHashMap<u32, Vec<Sub>> = FxHashMap::default();
        for donor in scenes.iter().flat_map(|(.., plans)| plans.iter().flat_map(|p| [p.player_donor, p.npc_donor])) {
            if donor >> 24 >= own
                && !donors.contains_key(&donor)
                && let Some(subs) = world.target_record(own_raw(donor, own)).and_then(|rec| donor_subs(&rec, &own_quests, own))
            {
                donors.insert(donor, subs);
            }
        }

        let mut changed = Vec::new();
        let mut pads = Vec::new();
        let mut unparentable = 0;
        for (mut rec, dropped, plans) in scenes {
            let scene = match scene_sources.get(&rec.form_id) {
                Some(source) => form(world.name(*source), source.local).to_string(),
                None => match rec.first(b"EDID").map(|d| String::from_utf8_lossy(d).trim_end_matches(char::from(0)).to_string()).filter(|eid| !eid.is_empty()) {
                    Some(eid) => format!("edid:{eid}"),
                    None => {
                        report.fail(FACTORY.name, format!("pad_scene_player_dialogue_topics: scene {:08X} has no source record and no EditorID to key its pads by", rec.form_id));
                        return report;
                    }
                },
            };
            let mut filled: FxHashMap<usize, Vec<Sub>> = FxHashMap::default();
            for plan in plans {
                let (Some(player_donor), Some(npc_donor)) = (donors.get(&plan.player_donor), donors.get(&plan.npc_donor)) else {
                    unparentable += 1;
                    continue;
                };
                let minted: Result<Vec<Sub>, ConversionError> = plan
                    .missing
                    .iter()
                    .map(|slot| {
                        let donor = if PLAYER_SLOTS.contains(slot) { player_donor } else { npc_donor };
                        let key = ConverterKey::new("DIAL.scene_pad", format!("{scene}|{}|{}", plan.action, String::from_utf8_lossy(slot)));
                        let synthetic = FormKey { plugin: world.intern(&format!("__scene_pad__:{key}")), local: 1 };
                        let pad = world.allocate_keyed(synthetic, &key)?;
                        let form_id = world.target_raw(pad).ok_or_else(|| ConversionError::InvalidData(format!("{key} is outside the target")))?;
                        pads.push(Rec {
                            sig: *b"DIAL",
                            form_id,
                            flags: 0,
                            version_control: 0,
                            form_version: 131,
                            version2: 0,
                            subs: donor.clone(),
                        });
                        Ok(Sub { sig: *slot, data: form_id.to_le_bytes().to_vec() })
                    })
                    .collect();
                let minted = match minted {
                    Ok(minted) => minted,
                    Err(error) => {
                        report.fail(FACTORY.name, error.to_string());
                        return report;
                    }
                };
                filled.insert(plan.row_start, minted);
            }
            if !filled.is_empty() {
                rec.subs = row_spans(&rec.subs).into_iter().flat_map(|(s, e)| emit_row(&rec.subs[s..e], filled.get(&s))).collect();
            }
            if dropped || !filled.is_empty() {
                changed.push(rec);
            }
        }
        if unparentable > 0 {
            report.warn(
                FACTORY.name,
                format!("pad_scene_player_dialogue_topics left {unparentable} actions partial: no donor topic on a local quest"),
            );
        }
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        let added = pads.len();
        for pad in pads {
            let quest = u32_at(&pad.subs[1].data, 0);
            let group = vec![
                regen_taps::read::GroupKey { label: *b"QUST", kind: 0 },
                regen_taps::read::GroupKey { label: quest.to_le_bytes(), kind: QUEST_CHILD_GROUP },
            ];
            world.add_in_group(pad, group);
        }
        if let Some(entry) = report.rules.iter_mut().find(|r| r.rule == FACTORY.name) {
            entry.added = added;
        }
        report
    }
}

fn own_raw(raw: u32, own: u32) -> u32 {
    (own << 24) | (raw & OBJECT_ID)
}

fn donor_subs(rec: &Rec, own_quests: &FxHashSet<u32>, own: u32) -> Option<Vec<Sub>> {
    let quest_is_local = rec.subs.iter().any(|s| {
        s.sig == *b"QNAM" && s.data.len() >= 4 && u32_at(&s.data, 0) >> 24 >= own && own_quests.contains(&(u32_at(&s.data, 0) & OBJECT_ID))
    });
    if !quest_is_local {
        return None;
    }
    let mut subs: Vec<Sub> = DONOR_FIELDS.iter().map(|sig| rec.subs.iter().find(|s| s.sig == *sig).cloned()).collect::<Option<_>>()?;
    subs.push(Sub { sig: *b"TIFC", data: vec![0; 4] });
    Some(subs)
}

fn row_spans(subs: &[Sub]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0;
    for (index, sub) in subs.iter().enumerate() {
        if index > 0 && sub.sig == *b"ANAM" {
            spans.push((start, index));
            start = index;
        }
    }
    spans.push((start, subs.len()));
    spans
}

fn drop_topicless_choices(rec: &mut Rec) -> bool {
    let choices: Vec<_> = row_spans(&rec.subs)
        .into_iter()
        .filter(|&(start, end)| rec.subs[start].data == [3, 0] && rec.subs[start..end].iter().all(|s| TOPICLESS_FIELDS.contains(&s.sig)))
        .collect();
    for &(start, end) in choices.iter().rev() {
        // An empty `ANAM` closes the action.
        rec.subs.drain(start..=end.min(rec.subs.len() - 1));
    }
    !choices.is_empty()
}

fn plan_scene(rec: &Rec) -> Vec<ActionPlan> {
    row_spans(&rec.subs).into_iter().enumerate().filter_map(|(ordinal, (start, end))| plan_action(start, ordinal, &rec.subs[start..end])).collect()
}

fn family_slot(sub: &Sub, family: &[Sig; 4]) -> Option<(usize, u32)> {
    let raw = (sub.data.len() == 4).then(|| u32_at(&sub.data, 0))?;
    if raw & OBJECT_ID == 0 {
        return None;
    }
    family.iter().position(|sig| *sig == sub.sig).map(|slot| (slot, raw))
}

fn plan_action(row_start: usize, ordinal: usize, row: &[Sub]) -> Option<ActionPlan> {
    let player: Vec<(usize, u32)> = row.iter().filter_map(|s| family_slot(s, &PLAYER_SLOTS)).collect();
    let npc: Vec<(usize, u32)> = row.iter().filter_map(|s| family_slot(s, &NPC_SLOTS)).collect();
    let player_donor = player.first().or_else(|| npc.first())?.1;
    let npc_donor = npc.first().map_or(player_donor, |(_, raw)| *raw);
    let absent = |family: &[(usize, u32)], sigs: &[Sig; 4]| {
        (0..4).filter(|slot| !family.iter().any(|(present, _)| present == slot)).map(|slot| sigs[slot]).collect::<Vec<_>>()
    };
    let mut missing = absent(&player, &PLAYER_SLOTS);
    if !npc.is_empty() {
        missing.extend(absent(&npc, &NPC_SLOTS));
    }
    let action = row
        .iter()
        .find(|s| s.sig == *b"INAM" && s.data.len() == 4)
        .map_or_else(|| format!("row:{ordinal}"), |s| format!("inam:{}", u32_at(&s.data, 0)));
    (!missing.is_empty()).then_some(ActionPlan { row_start, action, missing, player_donor, npc_donor })
}

/// Splices the minted slots in: each family is one contiguous block in canonical order where that family
/// first appeared, so interleaved `ONAM`/`DALC`/`DTID` keep their place.
fn emit_row(row: &[Sub], pads: Option<&Vec<Sub>>) -> Vec<Sub> {
    let Some(pads) = pads else { return row.to_vec() };
    let player = complete_family(row, &PLAYER_SLOTS, pads);
    let npc = complete_family(row, &NPC_SLOTS, pads);
    let (mut player_done, mut npc_done) = (false, false);
    let mut out = Vec::with_capacity(row.len() + pads.len());
    for sub in row {
        if PLAYER_SLOTS.contains(&sub.sig) {
            if !player_done {
                player_done = true;
                out.extend(player.iter().flatten().cloned());
            }
        } else if NPC_SLOTS.contains(&sub.sig) {
            if !npc_done {
                if !player_done {
                    player_done = true;
                    out.extend(player.iter().flatten().cloned());
                }
                npc_done = true;
                out.extend(npc.iter().flatten().cloned());
            }
        } else {
            out.push(sub.clone());
        }
    }
    if !player_done {
        out.extend(player.iter().flatten().cloned());
    }
    if !npc_done {
        out.extend(npc.iter().flatten().cloned());
    }
    out
}

fn complete_family(row: &[Sub], family: &[Sig; 4], pads: &[Sub]) -> [Option<Sub>; 4] {
    std::array::from_fn(|slot| {
        row.iter()
            .find(|s| family_slot(s, family).is_some_and(|(found, _)| found == slot))
            .or_else(|| pads.iter().find(|p| p.sig == family[slot]))
            .cloned()
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::npc_creature::test_plugin::{plugin, rec, sub};
    use conv_core::converter_ids::{ConverterIds, Registry, RegistryEntry};
    use conv_core::mapper::MapperTable;

    fn raw(sig: &[u8; 4], id: u32) -> Sub {
        sub(sig, id.to_le_bytes().to_vec())
    }

    fn action(index: u32) -> Vec<Sub> {
        vec![sub(b"ANAM", b"PlayerDialogue\0".to_vec()), raw(b"INAM", index), raw(b"PTOP", 0x810)]
    }

    fn pad_ids(rows: &[Vec<Sub>], registry: Registry) -> Vec<RegistryEntry> {
        let mut scene = vec![sub(b"EDID", b"PadScene\0".to_vec())];
        scene.extend(rows.iter().flatten().cloned());
        let target = plugin("Out.esm", &[], &[
            rec(b"QUST", 0x800, vec![]),
            rec(b"DIAL", 0x810, vec![raw(b"PNAM", 0), raw(b"QNAM", 0x800), sub(b"DATA", vec![0; 4]), raw(b"SNAM", 0)]),
            rec(b"SCEN", 0x820, scene),
        ]);
        let registry = Arc::new(registry);
        let table = MapperTable { next_object_id: registry.cursor_start("Out.esm"), floor: 0x900, ..Default::default() };
        let mut world = World::new(target, vec![], None).with_mapper(&table).with_converter_ids(ConverterIds::new(registry));
        Rules.run(&mut world);
        world.into_output().converter_ids
    }

    #[test]
    fn pads_keep_their_ids_when_another_action_comes_first() {
        let first = pad_ids(&[action(7), action(9)], Registry::default());
        assert_eq!(first.len(), 6, "three pads per action: {first:?}");
        let second = pad_ids(&[action(2), action(9), action(7)], Registry::from_entries(first.clone()).unwrap());
        assert_eq!(second.len(), 9);
        assert!(first.iter().all(|entry| second.contains(entry)), "{first:?} vs {second:?}");
    }

    #[test]
    fn a_choice_without_topics_goes_and_its_neighbours_stay() {
        let row = |kind: u8, index: u32, topic: Option<&[u8; 4]>| {
            let mut row = vec![sub(b"ANAM", vec![kind, 0]), raw(b"INAM", index), raw(b"SNAM", 0), raw(b"DTGT", 2)];
            row.extend(topic.map(|sig| raw(sig, 0x810)));
            row.push(sub(b"ANAM", vec![]));
            row
        };
        let (line, empty, choice) = (row(0, 1, Some(b"DATA")), row(3, 2, None), row(3, 3, Some(b"PTOP")));
        let scene = |rows: &[&Vec<Sub>]| {
            let mut subs = vec![sub(b"EDID", b"S\0".to_vec())];
            subs.extend(rows.iter().flat_map(|r| r.iter().cloned()));
            subs.push(raw(b"PNAM", 0x800));
            rec(b"SCEN", 0x820, subs)
        };
        let mut found = scene(&[&line, &empty, &choice, &empty]);
        assert!(drop_topicless_choices(&mut found));
        assert_eq!(found.subs, scene(&[&line, &choice]).subs);
        assert!(!drop_topicless_choices(&mut found));
    }
}
