//! Copies FO76 encounter-wave spawn pools onto the quests that run them. FO76's
//! `DefaultQuestEncounterWaveScript` resolves each `EncounterWaves` entry to WAVE records, through its
//! `StoredEncounterWave` or else every WAVE whose keywords carry its `EncounterTypeKeyword`. FO4 has no WAVE
//! record type, so the entries are attached to the quest as `B21:EncounterWaveCatalog` parallel arrays, one
//! row per WAVE entry.

use conv_codecs::{Codec, Game};
use conv_codecs::vmad::{Member, Property, Script, Value, Vmad};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use super::vmad::{self, AttachResult};
use super::{Report, new_report, emitted_target_form, target_quests};
use conv_core::plugin::{Plugin, Rec, Sig};
use conv_core::world::{FormKey, World};

const RULE: &str = "attach_fo76_encounter_wave_catalog";
const SOURCE_SCRIPT_NAME: &str = "DefaultQuestEncounterWaveScript";
const SOURCE_WAVES_PROPERTY: &str = "EncounterWaves";
const STORED_WAVE_MEMBER: &str = "StoredEncounterWave";
const WAVE_KEYWORD_MEMBER: &str = "EncounterTypeKeyword";
const CATALOG_SCRIPT_NAME: &str = "B21:EncounterWaveCatalog";
const WAVD_ROW_LEN: usize = 12;
const BROAD_KEYWORD_MATCHES: usize = 8;
const KEYWORD_POOL_WAVE_INDEX: i32 = -1;
const BOSS_POOL_SCRIPT: &str = "GQ_WanderingBossScript";
const BOSS_POOL_PROPERTY: &str = "LocEncKeywords";
const MAIN_AXIS_POOL_SCRIPTS: [&str; 2] = ["GQ_HordeQuestScript", "GQ_SwarmScript"];
const MAIN_AXIS_KEYWORD_PREFIX: &[u8] = b"LocEncMain";
const CURRENT_MAIN_AXIS_KEYWORD: &[u8] = b"LocEncMain_Current";
const QUEEN_SCRIPT: &str = "SFZ03_Queen_QuestScript";
const QUEEN_POOL_PROPERTIES: [&str; 2] = ["WaveKeyword_SFZ03CryptidsDay", "WaveKeyword_SFZ03CryptidsNight"];
const TRIGGER_POOL_SCRIPT: &str = "DefaultTriggerEncounterWaveQuestScript";
const TRIGGER_WAVE_SCRIPT: &str = "DefaultTriggerEncounterWaveScript";
const TRIGGER_RECORD_SIGS: [Sig; 2] = [*b"ACTI", *b"REFR"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WaveEntry {
    spawn_slot: i32,
    spawn: FormKey,
}

#[derive(Default)]
struct WaveIndex {
    entries: FxHashMap<FormKey, Vec<WaveEntry>>,
    by_keyword: FxHashMap<FormKey, Vec<FormKey>>,
}

impl WaveIndex {
    fn insert(&mut self, wave: FormKey, keywords: &[FormKey], entries: Vec<WaveEntry>) {
        for keyword in keywords {
            let waves = self.by_keyword.entry(*keyword).or_default();
            if !waves.contains(&wave) {
                waves.push(wave);
            }
        }
        self.entries.insert(wave, entries);
    }

    fn sort_keyword_matches(&mut self) {
        for waves in self.by_keyword.values_mut() {
            waves.sort_unstable_by_key(|wave| wave.local);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaveSelector {
    Stored(FormKey),
    Keyword(FormKey),
    Unresolved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SourceRow {
    wave_index: i32,
    keyword: Option<FormKey>,
    source_variant: i32,
    spawn_slot: i32,
    spawn: FormKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CatalogRow {
    wave_index: i32,
    keyword: Option<FormKey>,
    variant: i32,
    spawn_slot: i32,
    form: FormKey,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum KeywordPool {
    #[default]
    None,
    Keywords(Vec<FormKey>),
    MainAxis,
    TriggerVolumes,
}

struct SourceQuest {
    quest: FormKey,
    selectors: Vec<WaveSelector>,
    pool: KeywordPool,
}

struct Source<'a> {
    plugin: &'a Plugin,
    id: u32,
    master_ids: Vec<u32>,
}

impl<'a> Source<'a> {
    fn new(world: &'a World) -> Option<Self> {
        let plugin = world.source.as_ref()?;
        Some(Self {
            plugin,
            id: world.plugin_id(&plugin.name).expect("source interned"),
            master_ids: plugin.masters.iter().map(|m| world.plugin_id(m).expect("source masters interned")).collect(),
        })
    }

    fn own_raw_form_ids(&self, sig: &Sig) -> Vec<u32> {
        let mut ids: Vec<u32> =
            self.plugin.form_ids(sig).iter().copied().filter(|raw| (raw >> 24) as usize >= self.master_ids.len()).collect();
        ids.sort_unstable_by_key(|raw| raw & 0x00FF_FFFF);
        ids
    }

    fn form_key(&self, raw: u32) -> Option<FormKey> {
        if raw == 0 {
            return None;
        }
        let plugin = self.master_ids.get((raw >> 24) as usize).copied().unwrap_or(self.id);
        Some(FormKey { plugin, local: raw & 0x00FF_FFFF })
    }

    fn form_key_at(&self, data: &[u8], offset: usize) -> Option<FormKey> {
        let raw = data.get(offset..offset.checked_add(4)?)?;
        self.form_key(u32::from_le_bytes(raw.try_into().ok()?))
    }

    /// A VMAD object's FormID: index `masters.len()` is the plugin itself; a higher index or a null object id
    /// names nothing.
    fn object_form(&self, value: &Value) -> Option<FormKey> {
        let Value::Object(object) = value else { return None };
        let raw = object.form_id;
        let index = (raw >> 24) as usize;
        let local = raw & 0x00FF_FFFF;
        if raw == 0 || index > self.master_ids.len() || local == 0 {
            return None;
        }
        Some(FormKey { plugin: self.master_ids.get(index).copied().unwrap_or(self.id), local })
    }

    fn read(&self, raw: u32) -> Option<Rec> {
        self.plugin.read(raw)
    }
}

pub fn run(world: &mut World<'_>) -> Report {
    let mut report = new_report(RULE);
    let Some(source) = Source::new(world) else {
        return report;
    };
    let wave_index = build_wave_index(&source);
    let main_axis = main_axis_keywords(&source, &wave_index);
    let mut source_quests = source_wave_quests(&source, current_main_axis_keyword(&source));
    source_quests.extend(expedition_task_waves(&source).into_iter().filter(|task| world.map_source(task.quest).is_some()));
    let trigger_pool = if source_quests.iter().any(|quest| quest.pool == KeywordPool::TriggerVolumes) {
        let mut pool = trigger_volume_keywords(&source);
        pool.extend(main_axis.iter().copied());
        pool
    } else {
        Vec::new()
    };
    let target_quests = target_quests(world);

    let mut attached = 0u32;
    let mut present = 0u32;
    let mut unresolved = 0u32;
    let mut without_rows = 0u32;
    let mut total_rows = 0usize;
    let mut total_dropped = 0u32;
    let mut changed = Vec::new();
    for source_quest in source_quests {
        let quest_local = source_quest.quest.local;
        for (wave_index, keyword, matches) in broad_keyword_matches(&source_quest.selectors, &wave_index) {
            report.diagnostics.push(format!(
                "{RULE}:{quest_local:06X}:wave={wave_index}:keyword={:06X}:wave_records={matches}",
                keyword.local
            ));
        }
        let mut source_rows = resolve_source_rows(&source_quest.selectors, &wave_index);
        let pool = match &source_quest.pool {
            KeywordPool::None => &[][..],
            KeywordPool::Keywords(keywords) => keywords.as_slice(),
            KeywordPool::MainAxis => main_axis.as_slice(),
            KeywordPool::TriggerVolumes => trigger_pool.as_slice(),
        };
        source_rows.extend(resolve_keyword_pool_rows(pool, &wave_index));
        let (rows, dropped) = map_catalog_rows(&source_rows, |spawn| emitted_target_form(world, spawn));
        if dropped > 0 {
            total_dropped += dropped;
            warn(&mut report, quest_local, &format!("dropped_unmapped_spawns={dropped}"));
        }
        if rows.is_empty() {
            without_rows += 1;
            continue;
        }
        let Some(target_quest) = world.map_source(source_quest.quest).filter(|target| target_quests.contains(target)) else {
            unresolved += 1;
            warn(&mut report, quest_local, "target_quest_missing");
            continue;
        };
        let Some(script) = catalog_script(world, &rows) else {
            unresolved += 1;
            warn(&mut report, quest_local, "catalog_vmad_encode_failed");
            continue;
        };
        let raw = world.target_raw(target_quest).expect("target quest is in the target");
        let mut rec = world.target_record(raw).expect("target quest exists");
        match vmad::attach_to_record(&mut rec, &script) {
            Some(AttachResult::Changed) => {
                changed.push(rec);
                report.changed += 1;
                attached += 1;
                total_rows += rows.len();
            }
            Some(AttachResult::AlreadyPresent) => {
                present += 1;
                total_rows += rows.len();
            }
            Some(AttachResult::Conflict(reason)) => {
                changed.push(rec);
                unresolved += 1;
                warn(&mut report, quest_local, reason);
            }
            None => {
                unresolved += 1;
                warn(&mut report, quest_local, "quest_vmad_missing");
            }
        }
    }
    world.commit(changed);

    report.message = Some(format!(
        "fo76_encounter_wave_catalog:attached={attached};present={present};unresolved={unresolved};without_rows={without_rows};rows={total_rows};dropped_rows={total_dropped}"
    ));
    report
}

fn build_wave_index(source: &Source<'_>) -> WaveIndex {
    let mut index = WaveIndex::default();
    for raw in source.own_raw_form_ids(b"WAVE") {
        let Some(wave) = source.form_key(raw) else { continue };
        let Some(rec) = source.read(raw) else { continue };
        let (keywords, entries) = parse_wave(&rec, source);
        index.insert(wave, &keywords, entries);
    }
    index.sort_keyword_matches();
    index
}

fn parse_wave(rec: &Rec, source: &Source<'_>) -> (Vec<FormKey>, Vec<WaveEntry>) {
    let mut keywords = Vec::new();
    let mut entries = Vec::new();
    for sub in &rec.subs {
        match &sub.sig {
            b"KWDA" => keywords.extend((0..sub.data.len() / 4).filter_map(|row| source.form_key_at(&sub.data, row * 4))),
            b"WAVD" => entries.extend(sub.data.chunks_exact(WAVD_ROW_LEN).filter_map(|row| {
                let spawn_slot = i32::try_from(u32::from_le_bytes(row[0..4].try_into().ok()?)).ok()?;
                let spawn = source.form_key_at(row, 4)?;
                Some(WaveEntry { spawn_slot, spawn })
            })),
            _ => {}
        }
    }
    (keywords, entries)
}

fn decode_source_vmad(data: &[u8], host: Sig) -> Option<Vmad> {
    let vmad = Vmad::parse(data, (Game::Fo76, host))?;
    vmad.scripts.iter().flat_map(|s| &s.properties).all(|p| finite(&p.value)).then_some(vmad)
}

fn finite(value: &Value) -> bool {
    match value {
        Value::Float(v) => v.is_finite(),
        Value::FloatArray(values) => values.iter().all(|v| v.is_finite()),
        Value::Struct(members) => members.iter().all(|m| finite(&m.value)),
        Value::StructArray(structs) => structs.iter().flatten().all(|m| finite(&m.value)),
        _ => true,
    }
}

fn named(script: &Script, name: &str) -> bool {
    script.name.eq_ignore_ascii_case(name.as_bytes())
}

fn property<'a>(properties: &'a [Property], name: &str) -> Option<&'a Value> {
    properties.iter().find(|p| p.name.eq_ignore_ascii_case(name.as_bytes())).map(|p| &p.value)
}

fn member<'a>(members: &'a [Member], name: &str) -> Option<&'a Value> {
    members.iter().find(|m| m.name.eq_ignore_ascii_case(name.as_bytes())).map(|m| &m.value)
}

fn contains_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window.eq_ignore_ascii_case(needle))
}

fn source_wave_quests(source: &Source<'_>, current: Option<FormKey>) -> Vec<SourceQuest> {
    source
        .own_raw_form_ids(b"QUST")
        .into_iter()
        .filter_map(|raw| {
            let quest = source.form_key(raw)?;
            let rec = source.read(raw)?;
            let (selectors, pool) = rec
                .subs
                .iter()
                .filter(|sub| sub.sig == *b"VMAD" && contains_ignore_ascii_case(&sub.data, SOURCE_WAVES_PROPERTY.as_bytes()))
                .find_map(|sub| {
                    let vmad = decode_source_vmad(&sub.data, *b"QUST")?;
                    let mut selectors = encounter_wave_selectors(&vmad, source)?;
                    let pool = if let Some(keywords) = queen_keyword_pool(&vmad, &selectors, source) {
                        selectors.fill(WaveSelector::Unresolved);
                        KeywordPool::Keywords(keywords)
                    } else {
                        with_current_main_axis(keyword_pool(&vmad, source), &selectors, current)
                    };
                    Some((selectors, pool))
                })?;
            Some(SourceQuest { quest, selectors, pool })
        })
        .collect()
}

/// A mission's task record names the waves of its own quest; without any it runs those of the shared quest.
fn expedition_task_waves(source: &Source<'_>) -> Vec<SourceQuest> {
    let waves = |rec: &Rec| {
        let vmad = rec.subs.iter().find(|sub| sub.sig == *b"VMAD").and_then(|sub| decode_source_vmad(&sub.data, *b"QUST"))?;
        encounter_wave_selectors(&vmad, source)
    };
    source
        .own_raw_form_ids(b"QMDL")
        .into_iter()
        .filter_map(|raw| {
            let rec = source.read(raw).filter(|rec| rec.has(b"QMOI"))?;
            let shared = || source.read(u32::from_le_bytes(rec.first(b"QMDQ")?.try_into().ok()?)).and_then(|quest| waves(&quest));
            Some(SourceQuest { quest: source.form_key(raw)?, selectors: waves(&rec).or_else(shared)?, pool: KeywordPool::None })
        })
        .collect()
}

/// One selector per `EncounterWaves` element. Only a struct element names a wave; any other array element is
/// unresolved, and a value that is not an array (struct included: it is a member list) yields no selectors at
/// all, except that a single struct counts one unresolved entry per member.
fn encounter_wave_selectors(vmad: &Vmad, source: &Source<'_>) -> Option<Vec<WaveSelector>> {
    let candidates: Vec<(bool, &Value)> = vmad
        .scripts
        .iter()
        .filter_map(|script| Some((named(script, SOURCE_SCRIPT_NAME), property(&script.properties, SOURCE_WAVES_PROPERTY)?)))
        .collect();
    let waves = candidates.iter().find(|(is_default, _)| *is_default).or_else(|| candidates.first())?.1;
    let unresolved = |count: usize| Some(vec![WaveSelector::Unresolved; count]);
    match waves {
        Value::StructArray(structs) => Some(
            structs
                .iter()
                .map(|wave| {
                    let member_form = |name| member(wave, name).and_then(|value| source.object_form(value));
                    if let Some(stored) = member_form(STORED_WAVE_MEMBER) {
                        WaveSelector::Stored(stored)
                    } else if let Some(keyword) = member_form(WAVE_KEYWORD_MEMBER) {
                        WaveSelector::Keyword(keyword)
                    } else {
                        WaveSelector::Unresolved
                    }
                })
                .collect(),
        ),
        Value::Struct(members) => unresolved(members.len()),
        Value::ObjectArray(items) => unresolved(items.len()),
        Value::StringArray(items) => unresolved(items.len()),
        Value::IntArray(items) => unresolved(items.len()),
        Value::FloatArray(items) => unresolved(items.len()),
        Value::BoolArray(items) => unresolved(items.len()),
        _ => None,
    }
}

fn queen_keyword_pool(vmad: &Vmad, selectors: &[WaveSelector], source: &Source<'_>) -> Option<Vec<FormKey>> {
    let [WaveSelector::Keyword(normal), WaveSelector::Keyword(second), WaveSelector::Keyword(third)] = selectors else {
        return None;
    };
    if normal != second || normal != third {
        return None;
    }
    let script = vmad.scripts.iter().find(|script| named(script, QUEEN_SCRIPT))?;
    let mut keywords = vec![*normal];
    for name in QUEEN_POOL_PROPERTIES {
        let keyword = source.object_form(property(&script.properties, name)?)?;
        if !keywords.contains(&keyword) {
            keywords.push(keyword);
        }
    }
    Some(keywords)
}

fn keyword_pool(vmad: &Vmad, source: &Source<'_>) -> KeywordPool {
    let scripts = &vmad.scripts;
    let boss_pool = scripts.iter().filter(|script| named(script, BOSS_POOL_SCRIPT)).find_map(|script| {
        match property(&script.properties, BOSS_POOL_PROPERTY)? {
            Value::ObjectArray(objects) => Some(
                objects.iter().filter_map(|object| source.object_form(&Value::Object(*object))).collect::<Vec<_>>(),
            ),
            Value::StructArray(_)
            | Value::Struct(_)
            | Value::StringArray(_)
            | Value::IntArray(_)
            | Value::FloatArray(_)
            | Value::BoolArray(_) => Some(Vec::new()),
            _ => None,
        }
    });
    if let Some(keywords) = boss_pool {
        return KeywordPool::Keywords(keywords);
    }
    if scripts.iter().any(|script| MAIN_AXIS_POOL_SCRIPTS.iter().any(|name| named(script, name))) {
        return KeywordPool::MainAxis;
    }
    if scripts.iter().any(|script| named(script, TRIGGER_POOL_SCRIPT)) {
        return KeywordPool::TriggerVolumes;
    }
    KeywordPool::None
}

fn with_current_main_axis(pool: KeywordPool, selectors: &[WaveSelector], current: Option<FormKey>) -> KeywordPool {
    let names_current = current.is_some_and(|current| selectors.contains(&WaveSelector::Keyword(current)));
    if pool == KeywordPool::None && names_current { KeywordPool::MainAxis } else { pool }
}

fn current_main_axis_keyword(source: &Source<'_>) -> Option<FormKey> {
    source.own_raw_form_ids(b"KYWD").into_iter().find_map(|raw| {
        let rec = source.read(raw)?;
        super::editor_id(&rec)?.eq_ignore_ascii_case(CURRENT_MAIN_AXIS_KEYWORD).then(|| source.form_key(raw))?
    })
}

fn trigger_volume_keywords(source: &Source<'_>) -> Vec<FormKey> {
    let mut keywords = Vec::new();
    for sig in TRIGGER_RECORD_SIGS {
        // Placed refs number in the millions; decode only VMADs naming the script.
        let found: Vec<Option<FormKey>> = source
            .own_raw_form_ids(&sig)
            .par_iter()
            .filter_map(|raw| {
                let rec = source.read(*raw)?;
                rec.subs
                    .iter()
                    .filter(|sub| sub.sig == *b"VMAD" && contains_ignore_ascii_case(&sub.data, TRIGGER_WAVE_SCRIPT.as_bytes()))
                    .find_map(|sub| decode_source_vmad(&sub.data, sig))
                    .map(|vmad| trigger_keyword(&vmad, source))
            })
            .collect();
        keywords.extend(found.into_iter().flatten());
    }
    keywords.sort_unstable_by_key(|keyword| keyword.local);
    keywords.dedup();
    keywords
}

fn trigger_keyword(vmad: &Vmad, source: &Source<'_>) -> Option<FormKey> {
    let script = vmad.scripts.iter().find(|script| named(script, TRIGGER_WAVE_SCRIPT))?;
    source.object_form(property(&script.properties, WAVE_KEYWORD_MEMBER)?)
}

fn main_axis_keywords(source: &Source<'_>, index: &WaveIndex) -> Vec<FormKey> {
    source
        .own_raw_form_ids(b"KYWD")
        .into_iter()
        .filter_map(|raw| {
            let keyword = source.form_key(raw)?;
            if !index.by_keyword.contains_key(&keyword) {
                return None;
            }
            let rec = source.read(raw)?;
            let main_axis = rec.subs.iter().any(|sub| {
                sub.sig == *b"EDID"
                    && sub
                        .data
                        .get(..MAIN_AXIS_KEYWORD_PREFIX.len())
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(MAIN_AXIS_KEYWORD_PREFIX))
            });
            main_axis.then_some(keyword)
        })
        .collect()
}

fn resolve_keyword_pool_rows(pool: &[FormKey], index: &WaveIndex) -> Vec<SourceRow> {
    let mut rows = Vec::new();
    let mut seen = FxHashSet::default();
    for keyword in pool {
        if !seen.insert(*keyword) {
            continue;
        }
        for (source_variant, wave) in wave_records_for(WaveSelector::Keyword(*keyword), index).iter().enumerate() {
            let Ok(source_variant) = i32::try_from(source_variant) else { break };
            rows.extend(index.entries.get(wave).into_iter().flatten().map(|entry| SourceRow {
                wave_index: KEYWORD_POOL_WAVE_INDEX,
                keyword: Some(*keyword),
                source_variant,
                spawn_slot: entry.spawn_slot,
                spawn: entry.spawn,
            }));
        }
    }
    rows
}

fn wave_records_for(selector: WaveSelector, index: &WaveIndex) -> &[FormKey] {
    match selector {
        WaveSelector::Stored(wave) => index.entries.get_key_value(&wave).map_or(&[], |(wave, _)| std::slice::from_ref(wave)),
        WaveSelector::Keyword(keyword) => index.by_keyword.get(&keyword).map_or(&[], Vec::as_slice),
        WaveSelector::Unresolved => &[],
    }
}

fn resolve_source_rows(selectors: &[WaveSelector], index: &WaveIndex) -> Vec<SourceRow> {
    let mut rows = Vec::new();
    for (wave_index, selector) in selectors.iter().enumerate() {
        let Ok(wave_index) = i32::try_from(wave_index) else { break };
        for (source_variant, wave) in wave_records_for(*selector, index).iter().enumerate() {
            let Ok(source_variant) = i32::try_from(source_variant) else { break };
            rows.extend(index.entries.get(wave).into_iter().flatten().map(|entry| SourceRow {
                wave_index,
                keyword: None,
                source_variant,
                spawn_slot: entry.spawn_slot,
                spawn: entry.spawn,
            }));
        }
    }
    rows
}

fn broad_keyword_matches(selectors: &[WaveSelector], index: &WaveIndex) -> Vec<(usize, FormKey, usize)> {
    selectors
        .iter()
        .enumerate()
        .filter_map(|(wave_index, selector)| match selector {
            WaveSelector::Keyword(keyword) => {
                let matches = wave_records_for(*selector, index).len();
                (matches > BROAD_KEYWORD_MATCHES).then_some((wave_index, *keyword, matches))
            }
            _ => None,
        })
        .collect()
}

/// Maps spawn forms (and pool keywords) to the output, dropping rows whose form or keyword was not emitted.
/// Variants are renumbered densely per wave (per keyword for pool rows), because the catalog picks a variant
/// below `VariantCount` and a WAVE whose whole pool was dropped must not leave an empty variant behind.
fn map_catalog_rows(source_rows: &[SourceRow], resolve: impl Fn(FormKey) -> Option<FormKey>) -> (Vec<CatalogRow>, u32) {
    let mut rows = Vec::with_capacity(source_rows.len());
    let mut dropped = 0u32;
    let mut variants = FxHashMap::<(i32, Option<FormKey>, i32), i32>::default();
    let mut variant_counts = FxHashMap::<(i32, Option<FormKey>), i32>::default();
    for row in source_rows {
        let keyword = match row.keyword {
            Some(keyword) => match resolve(keyword) {
                Some(target) => Some(target),
                None => {
                    dropped += 1;
                    continue;
                }
            },
            None => None,
        };
        let Some(form) = resolve(row.spawn) else {
            dropped += 1;
            continue;
        };
        let variant = *variants.entry((row.wave_index, keyword, row.source_variant)).or_insert_with(|| {
            let count = variant_counts.entry((row.wave_index, keyword)).or_default();
            *count += 1;
            *count - 1
        });
        rows.push(CatalogRow { wave_index: row.wave_index, keyword, variant, spawn_slot: row.spawn_slot, form });
    }
    (rows, dropped)
}

fn catalog_script(world: &World, rows: &[CatalogRow]) -> Option<Script> {
    if rows.is_empty() {
        return None;
    }
    let ints = |f: fn(&CatalogRow) -> i32| Value::IntArray(rows.iter().map(f).collect());
    let mut properties = vec![
        vmad::property("CandidateWaveIndices", ints(|row| row.wave_index)),
        vmad::property("CandidateVariants", ints(|row| row.variant)),
        vmad::property("CandidateSpawnSlots", ints(|row| row.spawn_slot)),
        vmad::property(
            "CandidateForms",
            Value::ObjectArray(rows.iter().map(|row| vmad::object(world, Some(row.form), -1)).collect::<Option<_>>()?),
        ),
    ];
    if rows.iter().any(|row| row.keyword.is_some()) {
        properties.push(vmad::property(
            "CandidateKeywords",
            Value::ObjectArray(rows.iter().map(|row| vmad::object(world, row.keyword, -1)).collect::<Option<_>>()?),
        ));
    }
    Some(vmad::script(CATALOG_SCRIPT_NAME, properties))
}

fn warn(report: &mut Report, source_quest: u32, reason: &str) {
    report.warnings.push(format!("{RULE}:{source_quest:06X}:{reason}"));
}

#[cfg(test)]
mod tests;
