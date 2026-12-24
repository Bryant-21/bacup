use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::ControlFlow;

use esp_authoring_core::plugin_runtime::{
    NativePluginSlot, effective_subrecords_for_record, plugin_handle_store_ref,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

const QUEST: &str = "HTO_HostileTakeOver_Master_Quest";
const MASTER_SCRIPT: &str = "HostileTakeovers:HTO_MasterScript";
const FACTION_LIST: &str = "HTO_FactionSelection_FormList";
const MUTATION_LIST: &str = "HTO_BossMutation_Valid_FormList";
const REGIONS: &[(&str, &str, &str)] = &[
    (
        "Forest",
        "RegionForestFloodlandsLocation",
        "HTO_LCP_HostileTakeOver_EventToggle_TheForestRegion",
    ),
    (
        "ToxicValley",
        "RegionToxicValleyLocation",
        "HTO_LCP_HostileTakeOver_EventToggle_ToxicValleyRegion",
    ),
    (
        "CranberryBog",
        "RegionCranberryBogLocation",
        "HTO_LCP_HostileTakeOver_EventToggle_CranberryBogRegion",
    ),
    (
        "Mire",
        "RegionSwampForestLocation",
        "HTO_LCP_HostileTakeOver_EventToggle_TheMireRegion",
    ),
    (
        "SavageDivide",
        "RegionMountainLocation",
        "HTO_LCP_HostileTakeOver_EventToggle_SavageDivideRegion",
    ),
    (
        "AshHeap",
        "RegionMTRLocation",
        "HTO_LCP_HostileTakeOver_EventToggle_AshHeapRegion",
    ),
];
const FORMS: &[(&str, &str, &str)] = &[
    (
        "started_message",
        "MESG",
        "HTO_HostileTakeOver_QuestMessage_Started",
    ),
    (
        "ended_message",
        "MESG",
        "HTO_HostileTakeOver_QuestMessage_Ended",
    ),
    (
        "boss_message",
        "MESG",
        "HTO_HostileTakeOver_QuestMessage_BossSpawn",
    ),
    (
        "announce_toggle",
        "GLOB",
        "HTO_LCP_HostileTakeOver_QuestMessage_Toggle",
    ),
    ("boss_explosion", "EXPL", "HTO_crBossSpawnExplosionVFX"),
    ("boss_roar", "SNDR", "HTO_crBossSpawnRoarSFX"),
];
const REWARD: &[(&str, &str, &str)] = &[
    ("xp_global", "GLOB", "HTO_LCP_QuestReward_XP"),
    ("caps_global", "GLOB", "HTO_LCP_QuestReward_Caps"),
    (
        "scrip_global",
        "GLOB",
        "HTO_LCP_QuestReward_LegendaryTokens",
    ),
    ("toggle", "GLOB", "HTO_LCP_QuestReward_Toggle"),
    ("scrip_item", "CNCY", "LegendaryTokens"),
];
const TUNING: &[(&str, &str)] = &[
    (
        "expire_seconds",
        "HTO_LCP_HostileTakeOver_QuestExpireGlobal_5Hrs",
    ),
    (
        "marker_radius",
        "HTO_LCP_HostileTakeOver_TargetRadius_Marker",
    ),
    (
        "location_radius",
        "HTO_LCP_HostileTakeOver_TargetRadius_Location",
    ),
];
const FRACTIONS: &[(&str, &str)] = &[
    ("boss_kill_fraction", "MobKillPercentToSpawnBoss"),
    (
        "remaining_fraction",
        "MobKillPercentToShowRemainingObjective",
    ),
];
const REF_TYPES: &[&str] = &[
    "LocationCenterMarker",
    "MapMarkerRefType",
    "Boss",
    "LocationClearActor",
];

fn fields<'a>(record: &'a Value, name: &'a str) -> impl Iterator<Item = &'a Value> {
    record["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(move |field| field.get(name))
}

fn first<'a>(record: &'a Value, name: &str) -> &'a Value {
    record["fields"]
        .as_array()
        .and_then(|fields| fields.iter().find_map(|field| field.get(name)))
        .unwrap_or(&Value::Null)
}

fn local(value: &Value) -> Option<u32> {
    u32::from_str_radix(value["reference"]["object_id"].as_str()?, 16).ok()
}

fn hex(id: u32) -> String {
    format!("{id:06X}")
}

#[derive(Deserialize)]
struct SourceRecord {
    signature: String,
    editor_id: String,
    value: Value,
}

struct Source {
    records: BTreeMap<u32, SourceRecord>,
    names: HashMap<(String, String), Vec<u32>>,
}

impl Source {
    fn new(
        records: BTreeMap<u32, SourceRecord>,
        names: HashMap<(String, String), Vec<u32>>,
    ) -> Self {
        Self { records, names }
    }

    fn lookup(&self, signature: &str, editor_id: &str) -> Result<(u32, &Value), ConversionError> {
        let ids = self
            .names
            .get(&(signature.into(), editor_id.into()))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if ids.len() != 1 {
            return Err(ConversionError::InvalidData(format!(
                "Expected one source {signature} {editor_id}, found {}",
                ids.len()
            )));
        }
        Ok((ids[0], &self.records[&ids[0]].value))
    }

    fn form_list(&self, name: &str) -> Result<Vec<u32>, ConversionError> {
        Ok(fields(self.lookup("FLST", name)?.1, "FormID")
            .filter_map(local)
            .filter(|id| *id != 0)
            .collect())
    }

    fn load(slot: &NativePluginSlot) -> Result<Self, ConversionError> {
        let mut records = BTreeMap::new();
        let mut names: HashMap<_, Vec<_>> = HashMap::new();
        slot.visit_lazy_records(
            &[
                "QUST", "LCTN", "GLOB", "MESG", "EXPL", "SNDR", "CNCY", "LCRT", "WRLD", "FLST",
                "KYWD", "LVLN",
            ],
            |record| {
                let subrecords = effective_subrecords_for_record(record);
                let editor_id = subrecords
                    .iter()
                    .find(|field| field.signature == "EDID")
                    .map(|field| {
                        encoding_rs::WINDOWS_1252
                            .decode(&field.data)
                            .0
                            .trim_end_matches('\0')
                            .to_owned()
                    })
                    .unwrap_or_default();
                let signature = record.signature.as_str();
                let wanted = match signature {
                    "LCTN" | "KYWD" => true,
                    "QUST" => editor_id == QUEST,
                    "WRLD" => editor_id == "APPALACHIA",
                    "FLST" => matches!(editor_id.as_str(), FACTION_LIST | MUTATION_LIST),
                    "LCRT" => REF_TYPES.contains(&editor_id.as_str()),
                    "LVLN" => {
                        editor_id.starts_with("HTO_LChar_Faction_")
                            || editor_id.starts_with("SDOW_HTO_LChar_Faction_")
                    }
                    "GLOB" => {
                        TUNING.iter().any(|(_, name)| *name == editor_id)
                            || REGIONS.iter().any(|(_, _, name)| *name == editor_id)
                            || FORMS
                                .iter()
                                .chain(REWARD)
                                .any(|(_, sig, name)| *sig == signature && *name == editor_id)
                    }
                    _ => FORMS
                        .iter()
                        .chain(REWARD)
                        .any(|(_, sig, name)| *sig == signature && *name == editor_id),
                };
                if wanted {
                    let mut projected = record.clone();
                    projected.subrecords = subrecords
                        .iter()
                        .filter(|field| match signature {
                            "QUST" => field.signature == "VMAD",
                            "LCTN" => matches!(field.signature.as_str(), "PNAM" | "LCSR"),
                            "GLOB" => field.signature == "FLTV",
                            "FLST" => field.signature == "LNAM",
                            _ => false,
                        })
                        .cloned()
                        .collect();
                    projected.raw_payload = None;
                    let value = if projected.subrecords.is_empty() {
                        Value::Null
                    } else {
                        slot.record_authoring_value(&projected)
                    };
                    let id = record.form_id & 0xFFFFFF;
                    if !editor_id.is_empty() {
                        names
                            .entry((signature.to_owned(), editor_id.clone()))
                            .or_default()
                            .push(id);
                    }
                    records.insert(
                        id,
                        SourceRecord {
                            signature: signature.to_owned(),
                            editor_id,
                            value,
                        },
                    );
                }
                ControlFlow::Continue(())
            },
        )?;
        Ok(Self::new(records, names))
    }
}

#[derive(Clone, Deserialize)]
struct TargetRecord {
    signature: String,
    position: Option<[f64; 3]>,
    has_entries: bool,
}

fn target_record(slot: &NativePluginSlot, id: u32) -> Option<TargetRecord> {
    let raw_id = ((slot.parsed.header.masters.len() as u32) << 24) | id;
    let record = slot
        .lazy_record(raw_id)
        .filter(|record| record.form_id == raw_id)?;
    let fields = effective_subrecords_for_record(&record);
    let position = if matches!(record.signature.as_str(), "REFR" | "ACHR") {
        fields
            .iter()
            .find(|field| field.signature == "DATA")
            .filter(|field| field.data.len() >= 24)
            .and_then(|field| {
                let point = std::array::from_fn(|axis| {
                    f32::from_le_bytes(field.data[axis * 4..axis * 4 + 4].try_into().unwrap())
                        as f64
                });
                point.iter().all(|value| value.is_finite()).then_some(point)
            })
    } else {
        None
    };
    Some(TargetRecord {
        signature: record.signature.to_string(),
        position,
        has_entries: fields.iter().any(|field| field.signature == "LVLO"),
    })
}

fn required(
    converted: &mut impl FnMut(u32) -> Option<TargetRecord>,
    id: u32,
    signature: &str,
) -> Result<TargetRecord, ConversionError> {
    converted(id)
        .filter(|record| signature.is_empty() || record.signature == signature)
        .ok_or_else(|| {
            ConversionError::Missing(format!(
                "Converted {} {} is missing",
                if signature.is_empty() {
                    "record"
                } else {
                    signature
                },
                hex(id)
            ))
        })
}

fn faction_lists(keyword: &str) -> (String, String) {
    let mob = if let Some(name) = keyword.strip_prefix("SDOW_HTO_FactionSelection_") {
        format!(
            "SDOW_HTO_LChar_Faction_{}",
            name.strip_suffix("Shadow").unwrap_or(name)
        )
    } else {
        format!(
            "HTO_LChar_Faction_{}",
            keyword
                .strip_prefix("HTO_FactionSelection_")
                .unwrap_or(keyword)
        )
    };
    let boss = format!("{mob}_Boss");
    (mob, boss)
}

fn build_factions(
    source: &Source,
    converted: &mut impl FnMut(u32) -> Option<TargetRecord>,
) -> Result<Vec<Value>, ConversionError> {
    let mut factions = Vec::new();
    for keyword_id in source.form_list(FACTION_LIST)? {
        let keyword = &source
            .records
            .get(&keyword_id)
            .ok_or_else(|| ConversionError::InvalidData(format!("Unable to inspect record {keyword_id:08X}")))?
            .editor_id;
        let (mob_name, boss_name) = faction_lists(keyword);
        let mob = source.lookup("LVLN", &mob_name)?.0;
        let boss = source.lookup("LVLN", &boss_name)?.0;
        for id in [mob, boss] {
            if !required(converted, id, "LVLN")?.has_entries {
                return Err(ConversionError::InvalidData(format!("Converted faction list {} is empty", hex(id))));
            }
        }
        factions.push(
            json!({"key": keyword.rsplit("_FactionSelection_").next().unwrap_or(keyword),
            "keyword": hex(keyword_id), "mob": hex(mob), "boss": hex(boss)}),
        );
    }
    if factions.is_empty() {
        return Err(ConversionError::InvalidData("The FO76 Infestation faction list is empty".into()));
    }
    Ok(factions)
}

fn build_sites(
    source: &Source,
    converted: &mut impl FnMut(u32) -> Option<TargetRecord>,
    regions: &BTreeSet<u32>,
    world: u32,
) -> Result<(Vec<Value>, BTreeMap<&'static str, usize>), ConversionError> {
    let types = REF_TYPES
        .iter()
        .map(|name| source.lookup("LCRT", name).map(|row| row.0))
        .collect::<Result<Vec<_>, _>>()?;
    let mut sites = Vec::new();
    let mut skipped = BTreeMap::new();
    for (&id, record) in &source.records {
        if record.signature != "LCTN" {
            continue;
        }
        let mut region = Some(id);
        let mut found_region = false;
        for _ in 0..24 {
            match region {
                None => break,
                Some(parent) if regions.contains(&parent) => {
                    found_region = true;
                    break;
                }
                Some(parent) => {
                    region = source
                        .records
                        .get(&parent)
                        .filter(|record| record.signature == "LCTN")
                        .and_then(|record| local(first(&record.value, "ParentLocation")))
                }
            }
        }
        if !found_region || region == Some(id) {
            continue;
        }
        let mut by_type: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut worlds = BTreeSet::new();
        for row in first(&record.value, "MasterSpecialReferences")
            .as_array()
            .into_iter()
            .flatten()
        {
            worlds.insert(local(&row["MasterSpecialReferencesWorldCell"]));
            if let (Some(kind), Some(reference)) = (
                local(&row["MasterSpecialReferencesLocRefType"]),
                local(&row["MasterSpecialReferencesRef"]),
            ) {
                if kind != 0 && reference != 0 {
                    by_type.entry(kind).or_default().push(reference);
                }
            }
        }
        let refs: Vec<&[u32]> = types
            .iter()
            .map(|kind| by_type.get(kind).map(Vec::as_slice).unwrap_or(&[]))
            .collect();
        let skip = if worlds != BTreeSet::from([Some(world)]) {
            Some("outside_world")
        } else if refs[0].is_empty() {
            Some("no_center")
        } else if refs[1].is_empty() {
            Some("no_map_marker")
        } else if refs[2].is_empty() {
            Some("no_boss")
        } else if refs[3].len() < 4 {
            Some("few_clear_actors")
        } else {
            None
        };
        if let Some(reason) = skip {
            *skipped.entry(reason).or_default() += 1;
            continue;
        }
        let center = required(converted, id, "LCTN")
            .and_then(|_| required(converted, refs[0][0], ""))
            .ok()
            .and_then(|record| record.position);
        let clear: Vec<_> = refs[3]
            .iter()
            .copied()
            .filter(|id| converted(*id).is_some())
            .collect();
        let boss: Vec<_> = refs[2]
            .iter()
            .copied()
            .filter(|id| converted(*id).is_some())
            .collect();
        if center.is_none() || clear.len() < 4 || boss.is_empty() {
            *skipped.entry("not_converted").or_default() += 1;
            continue;
        }
        let unique = |ids: Vec<u32>| {
            ids.into_iter()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(hex)
                .collect::<Vec<_>>()
        };
        sites.push(json!({"location": hex(id), "editor_id": record.editor_id,
            "region": hex(region.unwrap()), "world": hex(world), "center": center.unwrap(),
            "marker": hex(refs[1][0]), "clear": unique(clear), "boss": unique(boss)}));
    }
    if sites.is_empty() {
        return Err(ConversionError::InvalidData("No FO76 location qualifies as an Infestation site".into()));
    }
    Ok((sites, skipped))
}

fn resolved(
    source: &Source,
    converted: &mut impl FnMut(u32) -> Option<TargetRecord>,
    table: &[(&str, &str, &str)],
) -> Result<Map<String, Value>, ConversionError> {
    let mut output = Map::new();
    for &(key, signature, name) in table {
        let id = source.lookup(signature, name)?.0;
        required(
            converted,
            id,
            if signature == "CNCY" {
                "MISC"
            } else {
                signature
            },
        )?;
        output.insert(key.into(), json!(hex(id)));
    }
    Ok(output)
}

fn build_catalog(
    source: &Source,
    converted: &mut impl FnMut(u32) -> Option<TargetRecord>,
    data_version: &str,
) -> Result<Value, ConversionError> {
    let (quest_id, quest) = source.lookup("QUST", QUEST)?;
    required(converted, quest_id, "QUST")?;
    let script = first(quest, "VirtualMachineAdapter")["Scripts"]
        .as_array()
        .and_then(|scripts| {
            scripts
                .iter()
                .find(|script| script["ScriptName"] == MASTER_SCRIPT)
        })
        .ok_or_else(|| ConversionError::InvalidData(format!("{MASTER_SCRIPT} is not attached to {QUEST}")))?;
    let properties: HashMap<_, _> = script["Properties"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| Some((row["propertyName"].as_str()?, &row["Value"])))
        .collect();
    let mut tuning = Map::new();
    for &(key, name) in TUNING {
        let value = first(source.lookup("GLOB", name)?.1, "Value")
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or_else(|| ConversionError::InvalidData(format!("Global {name} has no value")))?;
        tuning.insert(key.into(), json!(value));
    }
    for &(key, name) in FRACTIONS {
        let value = properties
            .get(name)
            .and_then(|value| value.as_f64())
            .filter(|value| *value > 0.0 && *value <= 1.0)
            .ok_or_else(|| ConversionError::InvalidData(format!("{MASTER_SCRIPT}.{name} is not a kill fraction")))?;
        let rounded: f64 = format!("{value:.6}").parse().unwrap();
        tuning.insert(key.into(), json!(rounded));
    }
    let mut regions = Vec::new();
    let mut region_ids = BTreeSet::new();
    for &(key, location, toggle) in REGIONS {
        let location_id = source.lookup("LCTN", location)?.0;
        let toggle_id = source.lookup("GLOB", toggle)?.0;
        required(converted, location_id, "LCTN")?;
        required(converted, toggle_id, "GLOB")?;
        regions.push(json!({"key": key, "location": hex(location_id), "toggle": hex(toggle_id)}));
        region_ids.insert(location_id);
    }
    let world = source.lookup("WRLD", "APPALACHIA")?.0;
    required(converted, world, "WRLD")?;
    let mutations: Vec<_> = source
        .form_list(MUTATION_LIST)?
        .into_iter()
        .filter(|id| converted(*id).is_some())
        .map(hex)
        .collect();
    let (sites, skipped) = build_sites(source, converted, &region_ids, world)?;
    let mut forms = Map::from_iter([("quest".into(), json!(hex(quest_id)))]);
    forms.extend(resolved(source, converted, FORMS)?);
    let mut reward = resolved(source, converted, REWARD)?;
    reward.insert("boss_rank".into(), json!(4));
    Ok(json!({"version": 1, "plugin": "SeventySix.esm",
        "source": {"quest": hex(quest_id), "data_version": data_version}, "tuning": tuning,
        "forms": forms, "reward": reward, "mutations": mutations,
        "factions": build_factions(source, converted)?, "regions": regions, "sites": sites, "skipped": skipped}))
}

/// `source` and `converted` are open plugin handle ids.
pub fn build(
    source: u64,
    converted: u64,
    data_version: &str,
) -> Result<Value, ConversionError> {
    let store = plugin_handle_store_ref()
        .lock().map_err(|error| ConversionError::Poisoned(error.to_string()))?;
    let source_data = Source::load(store.get(&source).ok_or(ConversionError::InvalidData("source plugin closed".into()))?)?;
    let target = store
        .get(&converted)
        .ok_or(ConversionError::InvalidData("converted plugin closed".into()))?;
    let mut cache = HashMap::new();
    build_catalog(
        &source_data,
        &mut |id| {
            cache
                .entry(id)
                .or_insert_with(|| target_record(target, id))
                .clone()
        },
        data_version,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE_PLUGIN: &str = "SynthSource.esm";

    struct Fixture {
        records: BTreeMap<u32, SourceRecord>,
        converted: BTreeMap<u32, TargetRecord>,
        ids: HashMap<String, u32>,
        next_id: u32,
    }

    fn reference(id: u32) -> Value {
        json!({"reference": {"plugin": SOURCE_PLUGIN, "object_id": hex(id)}})
    }

    fn converted_as(signature: &str) -> TargetRecord {
        TargetRecord { signature: signature.into(), position: None, has_entries: false }
    }

    impl Fixture {
        fn add(&mut self, signature: &str, editor_id: &str, fields: Vec<Value>, converted: Option<TargetRecord>) -> u32 {
            let id = self.next_id;
            self.next_id += 1;
            self.records.insert(
                id,
                SourceRecord { signature: signature.into(), editor_id: editor_id.into(), value: json!({ "fields": fields }) },
            );
            self.ids.insert(editor_id.into(), id);
            if let Some(record) = converted {
                self.converted.insert(id, record);
            }
            id
        }

        fn id(&self, editor_id: &str) -> u32 {
            self.ids[editor_id]
        }

        fn hex(&self, editor_id: &str) -> String {
            hex(self.id(editor_id))
        }

        fn placed(&mut self, signature: &str, position: Option<[f64; 3]>) -> u32 {
            let id = self.next_id;
            self.next_id += 1;
            self.converted.insert(id, TargetRecord { signature: signature.into(), position, has_entries: false });
            id
        }

        fn site(&mut self, name: &str, parent: Option<u32>, rows: &[(u32, u32, u32)], converted: bool) -> u32 {
            let mut fields = Vec::new();
            if let Some(parent) = parent {
                fields.push(json!({ "ParentLocation": reference(parent) }));
            }
            let rows: Vec<Value> = rows
                .iter()
                .map(|&(kind, target, world)| {
                    json!({
                        "MasterSpecialReferencesLocRefType": reference(kind),
                        "MasterSpecialReferencesRef": reference(target),
                        "MasterSpecialReferencesWorldCell": reference(world),
                    })
                })
                .collect();
            fields.push(json!({ "MasterSpecialReferences": rows }));
            self.add("LCTN", name, fields, converted.then(|| converted_as("LCTN")))
        }

        /// The sites' special-reference rows: centre, marker, boss, then the clear actors.
        fn rows(&mut self, world: u32, bosses: usize, clear_actors: usize) -> Vec<(u32, u32, u32)> {
            let kinds: Vec<u32> = REF_TYPES.iter().map(|name| self.id(name)).collect();
            let center = self.placed("REFR", Some([100.0, -200.0, 5.0]));
            let marker = self.placed("REFR", None);
            let mut rows = vec![(kinds[0], center, world), (kinds[1], marker, world)];
            rows.extend((0..bosses).map(|_| (kinds[2], self.placed("ACHR", None), world)));
            rows.extend((0..clear_actors).map(|_| (kinds[3], self.placed("ACHR", None), world)));
            rows
        }

        fn new() -> Self {
            let mut fixture = Self {
                records: BTreeMap::new(),
                converted: BTreeMap::new(),
                ids: HashMap::new(),
                next_id: 0x500000,
            };
            let quest = fixture.add(
                "QUST",
                QUEST,
                vec![json!({"VirtualMachineAdapter": {"Scripts": [{"ScriptName": MASTER_SCRIPT, "Properties": [
                    {"propertyName": "MobKillPercentToSpawnBoss", "Value": 0.8},
                    {"propertyName": "MobKillPercentToShowRemainingObjective", "Value": 0.5},
                ]}]}})],
                Some(converted_as("QUST")),
            );
            assert_eq!(quest, 0x500000);
            for (name, value) in [(TUNING[0].1, 18000.0), (TUNING[1].1, 35000.0), (TUNING[2].1, 40000.0)] {
                fixture.add("GLOB", name, vec![json!({ "Value": value })], Some(converted_as("GLOB")));
            }
            for &(_, signature, name) in FORMS.iter().chain(REWARD) {
                let target = if signature == "CNCY" { "MISC" } else { signature };
                fixture.add(signature, name, vec![], Some(converted_as(target)));
            }
            for &(_, location, toggle) in REGIONS {
                fixture.add("LCTN", location, vec![], Some(converted_as("LCTN")));
                fixture.add("GLOB", toggle, vec![], Some(converted_as("GLOB")));
            }
            fixture.add("WRLD", "APPALACHIA", vec![], Some(converted_as("WRLD")));
            for name in REF_TYPES {
                fixture.add("LCRT", name, vec![], Some(converted_as("LCRT")));
            }

            let mut factions = Vec::new();
            for keyword in ["HTO_FactionSelection_Alpha", "SDOW_HTO_FactionSelection_BetaShadow"] {
                let id = fixture.add("KYWD", keyword, vec![], Some(converted_as("KYWD")));
                factions.push(json!({ "FormID": reference(id) }));
                let (mob, boss) = faction_lists(keyword);
                for list in [mob, boss] {
                    fixture.add("LVLN", &list, vec![], Some(TargetRecord { has_entries: true, ..converted_as("LVLN") }));
                }
            }
            fixture.add("FLST", FACTION_LIST, factions, Some(converted_as("FLST")));
            let mutation = fixture.placed("SPEL", None);
            let unconverted_mutation = fixture.next_id;
            fixture.next_id += 1;
            fixture.add(
                "FLST",
                MUTATION_LIST,
                vec![json!({ "FormID": reference(mutation) }), json!({ "FormID": reference(unconverted_mutation) })],
                Some(converted_as("FLST")),
            );

            let world = fixture.id("APPALACHIA");
            let region = fixture.id(REGIONS[0].1);
            let other_world = fixture.next_id;
            fixture.next_id += 1;
            let sub_region = fixture.site("SubRegion", Some(region), &[], true);
            let good = fixture.rows(world, 1, 5);
            fixture.site("GoodSite", Some(sub_region), &good, true);
            let few = fixture.rows(world, 1, 3);
            fixture.site("FewActors", Some(region), &few, true);
            let elsewhere = fixture.rows(other_world, 1, 5);
            fixture.site("OtherWorld", Some(region), &elsewhere, true);
            let no_boss = fixture.rows(world, 0, 5);
            fixture.site("NoBoss", Some(region), &no_boss, true);
            // Every reference is there, but none of the placed references was converted.
            let kinds: Vec<u32> = REF_TYPES.iter().map(|name| fixture.id(name)).collect();
            let unconverted_rows: Vec<_> = [kinds[0], kinds[1], kinds[2], kinds[3], kinds[3], kinds[3], kinds[3]]
                .into_iter()
                .map(|kind| {
                    let missing = fixture.next_id;
                    fixture.next_id += 1;
                    (kind, missing, world)
                })
                .collect();
            fixture.site("Unconverted", Some(region), &unconverted_rows, true);
            let orphan = fixture.rows(world, 1, 5);
            fixture.site("NoRegion", None, &orphan, true);
            fixture
        }

        fn source(&self) -> Source {
            let mut names: HashMap<_, Vec<_>> = HashMap::new();
            for (id, record) in &self.records {
                names.entry((record.signature.clone(), record.editor_id.clone())).or_default().push(*id);
            }
            Source::new(self.records.clone(), names)
        }

        fn build(&self, data_version: &str) -> Result<Value, ConversionError> {
            build_catalog(&self.source(), &mut |id| self.converted.get(&id).cloned(), data_version)
        }

        fn good_site(&self) -> (u32, Vec<u32>) {
            let id = self.id("GoodSite");
            let rows = self.records[&id].value["fields"][1]["MasterSpecialReferences"].as_array().unwrap();
            (id, rows.iter().map(|row| local(&row["MasterSpecialReferencesRef"]).unwrap()).collect())
        }
    }

    impl Clone for SourceRecord {
        fn clone(&self) -> Self {
            Self { signature: self.signature.clone(), editor_id: self.editor_id.clone(), value: self.value.clone() }
        }
    }

    fn expected_catalog(fixture: &Fixture) -> Value {
        let (_, good) = fixture.good_site();
        let center = fixture.converted[&good[0]].position.unwrap();
        let mut clear: Vec<String> = good[3..].iter().map(|id| hex(*id)).collect();
        clear.sort();
        json!({
            "version": 1,
            "plugin": "SeventySix.esm",
            "source": {"quest": fixture.hex(QUEST), "data_version": "9.9.9.9"},
            "tuning": {
                "expire_seconds": 18000.0, "marker_radius": 35000.0, "location_radius": 40000.0,
                "boss_kill_fraction": 0.8, "remaining_fraction": 0.5,
            },
            "forms": {
                "quest": fixture.hex(QUEST),
                "started_message": fixture.hex(FORMS[0].2), "ended_message": fixture.hex(FORMS[1].2),
                "boss_message": fixture.hex(FORMS[2].2), "announce_toggle": fixture.hex(FORMS[3].2),
                "boss_explosion": fixture.hex(FORMS[4].2), "boss_roar": fixture.hex(FORMS[5].2),
            },
            "reward": {
                "xp_global": fixture.hex(REWARD[0].2), "caps_global": fixture.hex(REWARD[1].2),
                "scrip_global": fixture.hex(REWARD[2].2), "toggle": fixture.hex(REWARD[3].2),
                "scrip_item": fixture.hex(REWARD[4].2), "boss_rank": 4,
            },
            "mutations": [hex(*fixture.converted.iter().find(|(_, record)| record.signature == "SPEL").unwrap().0)],
            "factions": [
                {"key": "Alpha", "keyword": fixture.hex("HTO_FactionSelection_Alpha"),
                 "mob": fixture.hex("HTO_LChar_Faction_Alpha"), "boss": fixture.hex("HTO_LChar_Faction_Alpha_Boss")},
                {"key": "BetaShadow", "keyword": fixture.hex("SDOW_HTO_FactionSelection_BetaShadow"),
                 "mob": fixture.hex("SDOW_HTO_LChar_Faction_Beta"), "boss": fixture.hex("SDOW_HTO_LChar_Faction_Beta_Boss")},
            ],
            "regions": REGIONS.iter().map(|&(key, location, toggle)| {
                json!({"key": key, "location": fixture.hex(location), "toggle": fixture.hex(toggle)})
            }).collect::<Vec<_>>(),
            "sites": [{
                "location": fixture.hex("GoodSite"), "editor_id": "GoodSite", "region": fixture.hex(REGIONS[0].1),
                "world": fixture.hex("APPALACHIA"), "center": center, "marker": hex(good[1]),
                "clear": clear, "boss": [hex(good[2])],
            }],
            "skipped": {"few_clear_actors": 1, "no_boss": 1, "not_converted": 1, "outside_world": 2},
        })
    }

    #[test]
    fn catalog_matches_the_hand_computed_expectation() {
        let fixture = Fixture::new();
        let expected = expected_catalog(&fixture);
        let actual = fixture.build("9.9.9.9").unwrap();
        assert_eq!(actual, expected);
        assert_eq!(serde_json::to_string(&actual).unwrap(), serde_json::to_string(&expected).unwrap());
    }

    #[test]
    fn location_parent_cycles_and_missing_centers_are_ineligible() {
        let mut fixture = Fixture::new();
        let (site, rows) = fixture.good_site();
        let region_ids = BTreeSet::from([fixture.id(REGIONS[0].1)]);
        let world = fixture.id("APPALACHIA");
        let eligible = |fixture: &Fixture| {
            build_sites(&fixture.source(), &mut |id| fixture.converted.get(&id).cloned(), &region_ids, world)
        };
        // Only the good site qualifies, so removing its eligibility leaves none.
        assert_eq!(eligible(&fixture).unwrap().0.len(), 1);

        let mut cyclic = Fixture::new();
        cyclic.records.get_mut(&site).unwrap().value["fields"][0]["ParentLocation"] = reference(site);
        assert!(eligible(&cyclic).unwrap_err().to_string().contains("No FO76 location"));

        fixture.converted.get_mut(&rows[0]).unwrap().position = None;
        assert!(eligible(&fixture).unwrap_err().to_string().contains("No FO76 location"));
    }

    #[test]
    fn actor_threshold_precedes_deduplication_and_marker_need_not_be_converted() {
        let mut fixture = Fixture::new();
        let (site, rows) = fixture.good_site();
        let shared_actor = rows[3];
        let references = fixture.records.get_mut(&site).unwrap().value["fields"][1]["MasterSpecialReferences"]
            .as_array_mut()
            .unwrap();
        for row in references.iter_mut().skip(3) {
            row["MasterSpecialReferencesRef"] = reference(shared_actor);
        }
        fixture.converted.remove(&rows[1]);
        let result = fixture.build("").unwrap();
        assert_eq!(result["sites"][0]["clear"], json!([hex(shared_actor)]));
        assert_eq!(result["sites"][0]["marker"], hex(rows[1]));
    }

    #[test]
    fn missing_quest_wrong_currency_type_and_empty_factions_fail() {
        for (name, signature, entries, message) in [
            (QUEST, "", false, hex(0x500000)),
            (REWARD[4].2, "CNCY", false, "MISC".to_string()),
            ("HTO_LChar_Faction_Alpha", "LVLN", false, "empty".to_string()),
        ] {
            let mut fixture = Fixture::new();
            let id = fixture.id(name);
            if signature.is_empty() {
                fixture.converted.remove(&id);
            } else {
                let record = fixture.converted.get_mut(&id).unwrap();
                record.signature = signature.into();
                record.has_entries = entries;
            }
            assert!(fixture.build("").unwrap_err().to_string().contains(&message), "{name}");
        }
    }
}
