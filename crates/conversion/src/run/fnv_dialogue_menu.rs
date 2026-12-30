//! FNV/FO3 player dialogue on FO4: per-speaker talk scenes ([`talk_scenes::build`]). Oblivion keeps the converted-dialogue
//! menu ([`dialogue_menu::build`]). A learned topic has a known flag (`B21_<tag>_Known_<topic>`) set when its line is said
//! or the script runs ([`ConversionRun::mark_fnv_known_topics`]); a talk scene offers it at `TOP` once the flag is set.

use super::*;
use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_rules_skyrim::translate::dialogue_menu::{self, B, MenuNames, MenuOutput, MenuSource, Parent, SharedAnswer};
use conv_rules_skyrim::translate::talk_scenes;
use conv_translate::site::FormKey as MenuKey;
use serde_json::Value;
use esp_authoring_core::plugin_runtime as runtime;

/// GECK DIAL `DATA` flag Top-level; INFO `DATA` byte 2 bit Goodbye.
const TOP_LEVEL: u8 = 0x02;
const TOPIC_TAB: u8 = 0;
const GOODBYE: u8 = 0x01;
/// CREA `ACBS` template flags Use Traits (voice), Use Factions and Use AI Packages.
const TEMPLATE_SPEAKER_TRAITS: u16 = 0x25;

const DIALOGUE_PACKAGE: u8 = 15;

fn targets_the_player(ptdt: &[u8]) -> bool {
    ptdt.get(..8).is_some_and(|target| target[..4] == [0; 4] && target[4..7] == [0x14, 0, 0])
}

#[cfg(test)]
thread_local! {
    static SINGLE_MENU_READS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn top_level_topic(data: &[Vec<u8>]) -> bool {
    data.first().is_some_and(|data| data.first() == Some(&TOPIC_TAB) && data.get(1).is_some_and(|flags| flags & TOP_LEVEL != 0))
}

/// The reference (none: the scripted actor) and package of each `AddScriptPackage` call, as written.
fn script_package_calls(source: &str) -> Vec<(Option<&str>, &str)> {
    let mut calls = Vec::new();
    for line in source.lines() {
        let mut words = line.split(';').next().unwrap_or_default().split_whitespace();
        let (Some(call), Some(package)) = (words.next(), words.next()) else { continue };
        let (reference, function) = call.rsplit_once('.').map_or((None, call), |(reference, function)| (Some(reference), function));
        if function.eq_ignore_ascii_case("addscriptpackage") {
            calls.push((reference, package));
        }
    }
    calls
}

/// The reference (none: the scripted actor) and topic of each `StartConversation player` call, as written.
fn script_conversation_calls(source: &str) -> Vec<(Option<&str>, &str)> {
    let mut calls = Vec::new();
    for line in source.lines() {
        let mut words = line.split(';').next().unwrap_or_default().split(|c: char| c.is_whitespace() || c == ',').filter(|word| !word.is_empty());
        let (Some(call), Some(target), Some(topic)) = (words.next(), words.next(), words.next()) else { continue };
        let (reference, function) = call.rsplit_once('.').map_or((None, call), |(reference, function)| (Some(reference), function));
        if function.eq_ignore_ascii_case("startconversation") && (target.eq_ignore_ascii_case("player") || target.eq_ignore_ascii_case("playerref")) {
            calls.push((reference, topic));
        }
    }
    calls
}

/// Defers writes to the target plugin until [`Self::flush`]: adding records one by one drops the plugin's record index, which every read in between rebuilds.
struct FnvMenuOutput<'r> {
    handle: u64,
    plugin_bits: u32,
    mapper: FormKeyMapper<'r>,
    /// A source key no record has: a menu record's id comes from its key alone.
    scratch: FormKey,
    owner_raw: u32,
    xdi_keyword: Option<u32>,
    pending: Vec<crate::target_write::PlacedRawRecord>,
    pending_index: HashMap<u32, usize>,
    edited: HashMap<u32, Vec<(String, Vec<u8>)>>,
    /// [`ConversionRun::fnv_reserved_creature_speakers`]: read-only, never flushed.
    reserved: HashMap<u32, Vec<(String, Vec<u8>)>>,
    factions: HashMap<u32, u32>,
    /// (copy, original) output object ids ([`MenuOutput::carried`]).
    carried: Vec<(u32, u32)>,
}

/// Translate leaves an actor's `SNAM` factions as source FormIDs until `remap_struct_internal_formids` runs after the
/// menu, so `GetInFaction` conditions would fail for the speaker.
fn actor_factions_to_target(subs: &mut [(String, Vec<u8>)], factions: &HashMap<u32, u32>) {
    if !subs.iter().any(|(sig, _)| sig == "ACBS") {
        return;
    }
    for (_, data) in subs.iter_mut().filter(|(sig, _)| sig == "SNAM") {
        if let Some(&target) = data.get(..4).and_then(|raw| factions.get(&u32::from_le_bytes(raw.try_into().unwrap()))) {
            data[..4].copy_from_slice(&target.to_le_bytes());
        }
    }
}

impl FnvMenuOutput<'_> {
    fn flush(&mut self) -> Result<(), ConversionError> {
        self.pending_index.clear();
        crate::target_write::set_records_subrecords_native(self.handle, std::mem::take(&mut self.edited))
            .map_err(|error| ConversionError::Missing(format!("FNV dialogue menu: edit records: {error}")))?;
        crate::target_write::add_placed_raw_records_native(self.handle, std::mem::take(&mut self.pending))
            .map_err(|error| ConversionError::Missing(format!("FNV dialogue menu: place records: {error}")))
    }
}

impl MenuOutput for FnvMenuOutput<'_> {
    fn allocate_keyed(&mut self, key: &ConverterKey) -> Result<MenuKey, ConversionError> {
        // The mapping `allocate_keyed` leaves would hand the next key this one's id.
        let id = self.mapper.allocate_keyed(self.scratch, key);
        self.mapper.state_mut().source_to_target.remove(&self.scratch);
        Ok(MenuKey { plugin: 0, local: id.map_err(ConversionError::InvalidData)?.local })
    }

    fn raw(&self, key: MenuKey) -> u32 {
        self.plugin_bits | key.local
    }

    fn target(&self, local: u32) -> Option<u32> {
        let raw = self.plugin_bits | local;
        if self.pending_index.contains_key(&raw) || self.edited.contains_key(&raw) || self.reserved.contains_key(&raw) {
            return Some(raw);
        }
        runtime::plugin_handle_record_subrecords_no_py(self.handle, raw).ok().flatten().map(|_| raw)
    }

    fn read(&self, raw: u32) -> Option<Rec> {
        let subs: Vec<(String, Vec<u8>)> = match self.pending_index.get(&raw) {
            Some(&at) => self.pending[at].subrecords.clone(),
            None if self.edited.contains_key(&raw) => self.edited[&raw].clone(),
            None if self.reserved.contains_key(&raw) => self.reserved[&raw].clone(),
            None => {
                let mut subs: Vec<_> = runtime::plugin_handle_record_subrecords_no_py(self.handle, raw).ok()??.into_iter().map(|(sig, data, _)| (sig, data)).collect();
                actor_factions_to_target(&mut subs, &self.factions);
                subs
            }
        };
        // The menu reads and replaces subrecords only; `commit` keeps the record header.
        Some(Rec {
            sig: *b"\0\0\0\0", form_id: raw, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: subs.into_iter().filter_map(|(sig, data)| Some(Sub { sig: sig.as_bytes().try_into().ok()?, data })).collect(),
        })
    }

    fn add(&mut self, b: B, parent: Parent) -> Result<(), ConversionError> {
        let raw = self.raw(b.key());
        let placement = match parent {
            Parent::TopLevel => ExistingAuthoringRecordPlacement::TopLevel,
            Parent::Quest => ExistingAuthoringRecordPlacement::QuestChild { parent_quest_form_id: self.owner_raw },
            Parent::QuestOf(quest) => ExistingAuthoringRecordPlacement::QuestChild { parent_quest_form_id: self.raw(quest) },
            Parent::Topic(topic) => ExistingAuthoringRecordPlacement::TopicChild { parent_dialogue_form_id: self.raw(topic) },
        };
        let subrecords = b.plain_subs().into_iter().map(|sub| (String::from_utf8_lossy(&sub.sig).into_owned(), sub.data)).collect();
        self.pending_index.insert(raw, self.pending.len());
        self.pending.push(crate::target_write::PlacedRawRecord { signature: String::from_utf8_lossy(&b.signature()).into_owned(), form_id: raw, subrecords, placement });
        Ok(())
    }

    fn commit(&mut self, recs: Vec<Rec>) {
        for rec in recs {
            if let Some(&at) = self.pending_index.get(&rec.form_id) {
                self.pending[at].subrecords = rec.subs.into_iter().map(|sub| (String::from_utf8_lossy(&sub.sig).into_owned(), sub.data)).collect();
                continue;
            }
            let subs = rec.subs.into_iter().map(|sub| (String::from_utf8_lossy(&sub.sig).into_owned(), sub.data)).collect();
            self.edited.insert(rec.form_id, subs);
        }
    }

    fn xdi_keyword(&self) -> Option<u32> {
        self.xdi_keyword
    }

    fn carried(&mut self, copy: u32, original: u32) {
        self.carried.push((copy & 0x00FF_FFFF, original & 0x00FF_FFFF));
    }
}

impl ConversionRun {
/// Rewrites each `AddTopic` in script payloads into `set <flag> to 1` for the topic's known flag. A non-top-level INFO
/// add-topic (`NAME`) gets its own result script, run first.
    pub(crate) fn mark_fnv_known_topics(&mut self, payloads: &mut [(Value, String)]) {
        for (payload, _) in payloads {
            let add_topics = self.fnv_learned_add_topics(payload);
            let sources: Vec<(usize, String)> = payload.get("fields").and_then(Value::as_array).into_iter().flatten().enumerate()
                .filter_map(|(at, field)| Some((at, field.get("SCTX")?.as_str()?.to_string()))).collect();
            for (at, source) in sources {
                if let Some(text) = self.bind_known_topics(payload, &source, &[]) {
                    payload["fields"][at]["SCTX"] = text.into();
                }
            }
            if let Some(text) = (!add_topics.is_empty()).then(|| self.bind_known_topics(payload, "", &add_topics)).flatten()
                && let Some(fields) = payload.get_mut("fields").and_then(Value::as_array_mut)
            {
                fields.insert(0, serde_json::json!({ "SCTX": text }));
            }
        }
    }

    fn fnv_learned_add_topics(&self, payload: &Value) -> Vec<String> {
        if payload.get("signature").and_then(Value::as_str) != Some("INFO") {
            return Vec::new();
        }
        let fields = payload.get("fields").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let mut topics = Vec::new();
        for key in fields.iter().filter_map(|field| field.get("NAME")?.as_str()) {
            let Ok(key) = parse_legacy_form_key_text(key, &self.interner) else { continue };
            let plugin = self.interner.resolve(key.plugin).unwrap_or_default();
            let read = |sig: &str| runtime::plugin_handle_read_raw_subrecords_no_py(self.source_handle_id, &format!("{plugin}:{:06X}", key.local), sig).unwrap_or_default();
            let Some(eid) = read("EDID").into_iter().next() else { continue };
            let eid = String::from_utf8_lossy(eid.strip_suffix(b"\0").unwrap_or(&eid)).into_owned();
            if !top_level_topic(&read("DATA")) && !topics.contains(&eid) {
                topics.push(eid);
            }
        }
        topics
    }

    pub(crate) fn synthesize_fnv_dialogue_menu(&mut self, written: &[LegacyRecordIdentity], mod_prefix: &str) -> Result<Option<Vec<String>>, FnvScriptingError> {
        self.legacy.fnv_info_fragment_copies.clear();
        let mut source = self.fnv_menu_source(written);
        if source.infos_by_topic.is_empty() {
            return Ok(None);
        }
        let oblivion = self.source == Game::Oblivion;
        let (prefix, tag) = if oblivion { (format!("{mod_prefix}_OB"), "oblivion") } else { (format!("{mod_prefix}_FNV"), "fnv") };
        let names = MenuNames { prefix: &prefix, tag };
        let reserved = if oblivion { HashMap::new() } else { self.fnv_reserved_creature_speakers() };
        let merchants = if oblivion { self.oblivion_merchants() } else { Vec::new() };
        let factions = self.fnv_source_faction_targets();
        let handle = self.target_handle_id;
        let output = self.interner.intern(&self.config.output_plugin_name);
        let scratch = FormKey { plugin: self.interner.intern("__b21_dialogue_menu__"), local: 0 };
        let Some(state) = self.mapper_state.as_mut() else { return Ok(None) };
        let mut mapper = FormKeyMapper::from_state(state, &self.interner);
        let owner_key = dialogue_menu::owner_quest_key();
        let owner = mapper.allocate_keyed(FormKey { plugin: self.interner.intern(&format!("__b21_keyed__:{owner_key}")), local: 1 }, &owner_key)
            .map_err(|error| FnvScriptingError::Setup(format!("FNV dialogue menu owner: {error}")))?;
        let owner_raw = encode_form_key_for_handle(handle, FormKey { plugin: output, local: owner.local }, &self.interner)
            .map_err(|error| FnvScriptingError::Setup(format!("FNV dialogue menu owner: {error}")))?;
        let xdi = self.interner.intern(dialogue_menu::XDI_MASTER_NAME);
        let xdi_keyword = encode_form_key_for_handle(handle, FormKey { plugin: xdi, local: dialogue_menu::XDI_SCENE_KEYWORD_FORM_ID }, &self.interner).ok();
        let mut host = FnvMenuOutput { handle, plugin_bits: owner_raw & 0xFF00_0000, mapper, scratch, owner_raw, xdi_keyword, pending: Vec::new(), pending_index: HashMap::new(), edited: HashMap::new(), reserved, factions, carried: Vec::new() };
        source.known.values_mut().for_each(|global| *global |= host.plugin_bits);
        let owner = MenuKey { plugin: 0, local: owner.local };
        let warnings = (|| {
            let warnings = if oblivion {
                host.add(dialogue_menu::owner_quest_record(owner, &format!("{prefix}_DialogueMenu")), Parent::TopLevel)?;
                // A goodbye: the barter menu opens as the conversation ends.
                if let Some((topic, info)) = dialogue_menu::barter_choice(&mut host, &merchants, &names, owner)? {
                    source.forms.insert(topic.local, "Barter".into());
                    source.forms.insert(info.local, "BarterAnswer".into());
                    source.top_level.push(topic.local);
                    source.infos_by_topic.insert(topic.local, vec![info.local]);
                    source.links.insert(info.local, (true, Vec::new()));
                }
                dialogue_menu::build(&mut host, &source, &names, owner)?
            } else {
                host.add(dialogue_menu::owner_quest_record(owner, &format!("{prefix}_TalkSupport")), Parent::TopLevel)?;
                talk_scenes::build(&mut host, &source, &names, owner)?
            };
            host.flush()?;
            Ok::<_, ConversionError>(warnings)
        })()
        .map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
        self.legacy.fnv_info_fragment_copies = host.carried;
        Ok(Some(warnings))
    }

    fn oblivion_merchants(&self) -> Vec<u32> {
        let Some(state) = self.mapper_state.as_ref() else { return Vec::new() };
        let placed = {
            let mut store = runtime::plugin_handle_store_ref().lock().unwrap();
            let Some(slot) = store.get_mut(&self.source_handle_id) else { return Vec::new() };
            runtime::ensure_core_section(slot).by_form_key.values().filter(|entry| matches!(entry.signature.as_str(), "ACHR" | "ACRE")).map(|entry| entry.raw_form_id).collect::<Vec<_>>()
        };
        let output = self.interner.intern(&self.config.output_plugin_name);
        let source_key = |raw: u32| state.options.source_form_key_for_raw_formid(raw, &self.interner);
        let mut merchants: Vec<u32> = placed
            .into_iter()
            .filter_map(source_key)
            .filter(|placed| !self.read_source(*placed, "XMRC").is_empty())
            .filter_map(|placed| source_key(u32::from_le_bytes(self.read_source(placed, "NAME").first()?.get(..4)?.try_into().ok()?)))
            .filter_map(|base| state.source_to_target.get(&base).filter(|target| target.plugin == output).map(|target| target.local))
            .collect();
        merchants.sort_unstable();
        merchants.dedup();
        merchants
    }

/// Source FACT raw FormID (source numbering, as translate leaves it in `struct:` bytes) to output raw FormID.
    fn fnv_source_faction_targets(&self) -> HashMap<u32, u32> {
        let Some(state) = self.mapper_state.as_ref() else { return HashMap::new() };
        let raws: Vec<u32> = {
            let mut store = runtime::plugin_handle_store_ref().lock().unwrap();
            let Some(slot) = store.get_mut(&self.source_handle_id) else { return HashMap::new() };
            runtime::ensure_core_section(slot).by_form_key.values().filter(|entry| entry.signature == "FACT").map(|entry| entry.raw_form_id).collect()
        };
        raws.into_iter()
            .filter_map(|raw| {
                let key = state.options.source_form_key_for_raw_formid(raw, &self.interner)?;
                Some((raw, encode_form_key_for_handle(self.target_handle_id, *state.source_to_target.get(&key)?, &self.interner).ok()?))
            })
            .collect()
    }

/// Reserved creature `NPC_`s the output does not hold yet, by output raw FormID, with the subrecords the talk scenes read off a speaker (from the source `CREA`).
    /// shortcut: a trait the creature takes from its template is not resolved per template flag; the `TPLT` is
    /// kept and the talk scenes add the chain's traits, as they do for NPCs. Resolve the owner per flag if a
    /// speaker's talk quest picks up lines it should not.
    fn fnv_reserved_creature_speakers(&self) -> HashMap<u32, Vec<(String, Vec<u8>)>> {
        let Some(state) = self.mapper_state.as_ref() else { return HashMap::new() };
        let handle = self.target_handle_id;
        let target = |raw: &Vec<u8>| {
            let key = state.options.source_form_key_for_raw_formid(u32::from_le_bytes(raw.get(..4)?.try_into().unwrap()), &self.interner)?;
            encode_form_key_for_handle(handle, *state.source_to_target.get(&key)?, &self.interner).ok()
        };
        let mut speakers = HashMap::new();
        for reservation in &self.legacy.creature_primary_npc_reservations {
            let Ok(raw) = encode_form_key_for_handle(handle, reservation.target, &self.interner) else { continue };
            if runtime::plugin_handle_record_subrecords_no_py(handle, raw).ok().flatten().is_some() {
                continue;
            }
            let read = |signature: &str| self.read_source(reservation.source, signature);
            let acbs = read("ACBS").into_iter().next().unwrap_or_default();
            let templated = acbs.get(22..24).is_some_and(|flags| u16::from_le_bytes([flags[0], flags[1]]) & TEMPLATE_SPEAKER_TRAITS != 0);
            let mut subs: Vec<(String, Vec<u8>)> = read("EDID").into_iter().map(|eid| ("EDID".into(), eid)).collect();
            subs.push(("ACBS".into(), acbs));
            for signature in ["VTCK", "SNAM", "PKID"] {
                subs.extend(read(signature).iter().filter_map(target).map(|id| (signature.to_string(), id.to_le_bytes().to_vec())));
            }
            if templated {
                // A template that did not convert leaves the traits open, which the talk scenes read off `TPTA`.
                subs.push(read("TPLT").first().and_then(target).map_or(("TPTA".into(), Vec::new()), |id| ("TPLT".into(), id.to_le_bytes().to_vec())));
            }
            speakers.insert(raw, subs);
        }
        speakers
    }

    /// A New Vegas topic's shared answers as (quest, response, place in the topic's answers for that quest).
    fn fnv_shared_infos(&self, topic: FormKey) -> Vec<(u32, u32, usize)> {
        let subrecords = encode_form_key_for_handle(self.source_handle_id, topic, &self.interner).ok()
            .and_then(|raw| runtime::plugin_handle_record_subrecords_no_py(self.source_handle_id, raw).ok().flatten()).unwrap_or_default();
        let (mut quest, mut info, mut shared) = (0, 0, Vec::new());
        for (signature, data, _) in subrecords {
            let Some(value) = data.get(..4).map(|raw| u32::from_le_bytes(raw.try_into().unwrap())) else { continue };
            match signature.as_str() {
                "QSTI" => quest = value,
                "INFC" => info = value,
                "INFX" => shared.push((quest, info, value as usize)),
                _ => {}
            }
        }
        shared
    }

    fn fnv_menu_source(&self, written: &[LegacyRecordIdentity]) -> MenuSource {
        let Some(state) = self.mapper_state.as_ref() else { return MenuSource::default() };
        let read = |key: FormKey, sig: &str| {
            let plugin = self.interner.resolve(key.plugin).unwrap_or_default();
            runtime::plugin_handle_read_raw_subrecords_no_py(self.source_handle_id, &format!("{plugin}:{:06X}", key.local), sig).unwrap_or_default()
        };
        let mut topics_of = HashMap::<FormKey, Vec<u32>>::new();
        let mut quest_of = HashMap::<u32, FormKey>::new();
        let mut source = MenuSource::default();
        for identity in written.iter().filter(|identity| matches!(identity.signature.as_str(), "DIAL" | "INFO")) {
            source.forms.insert(identity.target_form_key.local, self.source_form(identity.source_form_key));
        }
        for identity in written.iter().filter(|identity| identity.signature == "DIAL") {
            topics_of.entry(identity.source_form_key).or_default().push(identity.target_form_key.local);
            if let LegacyRecordTopology::QuestChild { source_parent, .. } = identity.topology {
                quest_of.insert(identity.target_form_key.local, source_parent);
            }
        }
        let topics = |raw: &[u8]| -> Vec<u32> {
            let Some(raw) = raw.get(..4).map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap())) else { return Vec::new() };
            state.options.source_form_key_for_raw_formid(raw, &self.interner).and_then(|key| topics_of.get(&key)).cloned().unwrap_or_default()
        };
        // `SpeechChallengeFailure` lines link from each challenge topic (`TCLF`); `wire_legacy_speech_challenges` routes them, so they are not choices.
        let challenge_failures: FxHashSet<u32> = topics_of
            .iter()
            .filter(|(dial, _)| read(**dial, "EDID").first().is_some_and(|eid| eid.strip_suffix(b" ").unwrap_or(eid).eq_ignore_ascii_case(b"SpeechChallengeFailure")))
            .flat_map(|(_, targets)| targets.iter().copied())
            .collect();
        let infos: HashMap<FormKey, u32> = written.iter().filter(|identity| identity.signature == "INFO").map(|identity| (identity.source_form_key, identity.target_form_key.local)).collect();
        let info_of = |raw: &[u8]| -> Option<u32> {
            let raw = u32::from_le_bytes(raw.get(..4)?.try_into().unwrap());
            infos.get(&state.options.source_form_key_for_raw_formid(raw, &self.interner)?).copied()
        };
        let mut linked_from = Vec::new();
        let mut own_choices = rustc_hash::FxHashMap::<u32, (bool, Vec<u32>)>::default();
        for identity in written.iter().filter(|identity| identity.signature == "INFO") {
            let LegacyRecordTopology::TopicChild { target_parent, .. } = identity.topology else { continue };
            let info = identity.target_form_key.local;
            source.infos_by_topic.entry(target_parent.local).or_default().push(info);
            let plugin = self.interner.resolve(identity.source_form_key.plugin).unwrap_or_default();
            let read_fields = || runtime::plugin_handle_read_raw_subrecords_batch_no_py(
                self.source_handle_id, &format!("{plugin}:{:06X}", identity.source_form_key.local), ["DATA", "TCLT", "TCLF", "QSTI", "TCFU", "SCTX"],
            ).unwrap_or_default();
            #[cfg(not(test))]
            let fields = read_fields();
            #[cfg(test)]
            let fields = if SINGLE_MENU_READS.get() { ["DATA", "TCLT", "TCLF", "QSTI", "TCFU", "SCTX"].map(|sig| read(identity.source_form_key, sig)) } else { read_fields() };
            let [data, tclt, tclf, qsti, tcfu, sctx] = fields;
            if sctx.iter().any(|text| text.windows(8).any(|word| word.eq_ignore_ascii_case(b"setstage"))) {
                source.stage_setters.insert(info);
            }
            let goodbye = data.first().and_then(|data| data.get(2)).is_some_and(|flags| flags & GOODBYE != 0);
            let choices = tclt.iter().flat_map(|raw| topics(raw)).collect();
            own_choices.insert(info, (goodbye, choices));
            let follow_ups: Vec<u32> = tcfu.iter().filter_map(|raw| info_of(raw)).collect();
            if !follow_ups.is_empty() {
                source.follow_ups.insert(info, follow_ups);
            }
            // shortcut: a from-topic shared across quests links only its split in this response's quest, else GREETING
            // in any quest would open this one's menu. A cross-quest link needs its quest's GREETING to be seen.
            let from: Vec<u32> = if challenge_failures.contains(&target_parent.local) { Vec::new() } else { tclf.iter().flat_map(|raw| topics(raw)).collect() };
            if from.is_empty() {
                continue;
            }
            let quest = qsti.first().and_then(|raw| raw.get(..4)).and_then(|raw| state.options.source_form_key_for_raw_formid(u32::from_le_bytes(raw.try_into().unwrap()), &self.interner));
            let scoped: Vec<u32> = from.iter().copied().filter(|topic| quest.is_some() && quest_of.get(topic) == quest.as_ref()).collect();
            linked_from.extend(if scoped.is_empty() { from } else { scoped }.into_iter().map(|from| (from, target_parent.local)));
        }
        for identity in written.iter().filter(|identity| identity.signature == "DIAL") {
            let topic = identity.target_form_key.local;
            for (quest, info, position) in self.fnv_shared_infos(identity.source_form_key) {
                let owner = state.options.source_form_key_for_raw_formid(quest, &self.interner);
                let splits = &topics_of[&identity.source_form_key];
                if splits.len() > 1 && quest_of.get(&topic) != owner.as_ref() {
                    continue;
                }
                let Some(info) = info_of(&info.to_le_bytes()) else { continue };
                let (goodbye, mut links) = own_choices.get(&info).cloned().unwrap_or_default();
                for &(_, choice) in linked_from.iter().filter(|(from, _)| *from == topic) {
                    if !links.contains(&choice) {
                        links.push(choice);
                    }
                }
                source.shared.push(SharedAnswer { topic, position, info, goodbye, links });
            }
        }
        source.links = own_choices;
        // Written order is the source topic's response order, which the talk scenes keep (first passing wins).
        for (from, choice) in linked_from {
            for info in source.infos_by_topic.get(&from).into_iter().flatten() {
                let choices = &mut source.links.entry(*info).or_default().1;
                if !choices.contains(&choice) {
                    choices.push(choice);
                }
            }
        }
        let known_tag = self.known_topic_tag();
        for (dial, targets) in &topics_of {
            let eid = read(*dial, "EDID").first().map(|eid| String::from_utf8_lossy(eid.strip_suffix(b"\0").unwrap_or(eid)).into_owned()).unwrap_or_default();
            let data = read(*dial, "DATA");
            // Only the Topic tab is player conversation (other tabs chain NPC or radio lines through TCLT); GOODBYE holds closing lines the talk scenes say.
            if data.first().and_then(|data| data.first()).is_some_and(|dialogue_type| *dialogue_type != TOPIC_TAB) && !eid.eq_ignore_ascii_case("GOODBYE") {
                source.barks.extend(targets.iter().filter_map(|topic| source.infos_by_topic.get(topic)).flatten());
            }
            let flag = self.oblivion_known_topics.get(&super::oblivion_scripting::known_topic_global(&known_tag, &eid).to_ascii_lowercase());
            if self.source != Game::Oblivion && top_level_topic(&data) {
                source.top_level.extend(targets);
            } else if let Some(local) = flag.and_then(|key| u32::from_str_radix(key.split(':').next()?, 16).ok()) {
                source.top_level.extend(targets);
                source.known.extend(targets.iter().map(|&target| (target, local & 0x00FF_FFFF)));
            }
            if eid.eq_ignore_ascii_case("GREETING") {
                source.blocking.extend(targets);
            }
            if eid.eq_ignore_ascii_case("GOODBYE") {
                source.goodbyes.extend(targets);
            }
        }
        source.top_level.sort_unstable();
        source.top_level.dedup();
        source.blocking.sort_unstable();
        source.goodbyes.sort_unstable();
        let output = self.interner.intern(&self.config.output_plugin_name);
        let (npcs, packages) = {
            let mut store = runtime::plugin_handle_store_ref().lock().unwrap();
            let Some(slot) = store.get_mut(&self.source_handle_id) else { return source };
            let core = runtime::ensure_core_section(slot);
            // Creatures convert to NPC_ and talking activators stay TACT.
            let raws = |signatures: &[&str]| core.by_form_key.values().filter(|entry| signatures.contains(&entry.signature.as_str())).map(|entry| entry.raw_form_id).collect::<Vec<_>>();
            (raws(&["NPC_", "CREA", "TACT"]), raws(&["PACK"]))
        };
        let source_key = |raw: u32| state.options.source_form_key_for_raw_formid(raw, &self.interner);
        for key in npcs.into_iter().filter_map(source_key) {
            let Some(target) = state.source_to_target.get(&key).filter(|target| target.plugin == output) else { continue };
            source.npcs.push(target.local);
            source.forms.insert(target.local, self.source_form(key));
            let factions = read(key, "SNAM").iter().filter_map(|faction| {
                let faction = source_key(u32::from_le_bytes(faction.get(..4)?.try_into().ok()?))?;
                encode_form_key_for_handle(self.target_handle_id, *state.source_to_target.get(&faction)?, &self.interner).ok()
            }).collect();
            source.factions.insert(target.local, factions);
        }
        source.npcs.sort_unstable();
        source.npcs.dedup();
        if self.source != Game::Oblivion {
            let local = |key: FormKey| state.source_to_target.get(&key).filter(|target| target.plugin == output).map(|target| target.local);
            let [script_packages, conversations] = self.fnv_script_calls();
            for (npc, package) in script_packages {
                let (Some(npc), Some(package)) = (local(npc), local(package)) else { continue };
                let packages = source.script_packages.entry(npc).or_default();
                if !packages.contains(&package) {
                    packages.push(package);
                }
            }
            for key in packages.into_iter().filter_map(source_key) {
                let Some(package) = local(key) else { continue };
                if !read(key, "PKDT").first().is_some_and(|pkdt| pkdt.get(4) == Some(&DIALOGUE_PACKAGE)) || !read(key, "PTDT").first().is_some_and(|ptdt| targets_the_player(ptdt)) {
                    continue;
                }
                let named = read(key, "PKDD").first().and_then(|pkdd| pkdd.get(4..8)).map(|raw| topics(raw)).unwrap_or_default();
                if !named.is_empty() && !named.iter().any(|topic| source.blocking.contains(topic)) {
                    source.forms.insert(package, self.source_form(key));
                    source.force_greet_topics.insert(package, named);
                }
            }
            for (npc, topic) in conversations {
                let eid = read(topic, "EDID").first().map(|eid| String::from_utf8_lossy(eid.strip_suffix(b"\0").unwrap_or(eid)).into_owned()).unwrap_or_default();
                let (Some(npc), Some(targets)) = (local(npc), topics_of.get(&topic)) else { continue };
                // GREETING is what talking says anyway.
                if eid.is_empty() || eid.eq_ignore_ascii_case("GREETING") {
                    continue;
                }
                let topics = source.script_conversations.entry(npc).or_default();
                if !topics.iter().any(|(name, _)| *name == eid) {
                    topics.push((eid, targets.clone()));
                }
            }
        }
        source
    }

    /// (NPC, package) and (NPC, topic) source keys for `[ref.]AddScriptPackage` and `[ref.]StartConversation player` calls.
    /// A named reference stands for its base (`NAME`), a bare call in an object script for the NPCs that run it (`SCRI`).
    /// shortcut: a bare call in a result script (INFO, quest stage, package, terminal) is skipped, none in FNV passes a
    /// dialogue package; read its actor off the record if one starts to.
    fn fnv_script_calls(&self) -> [Vec<(FormKey, FormKey)>; 2] {
        let Some(state) = self.mapper_state.as_ref() else { return Default::default() };
        let core = {
            let mut store = runtime::plugin_handle_store_ref().lock().unwrap();
            let Some(slot) = store.get_mut(&self.source_handle_id) else { return Default::default() };
            runtime::ensure_core_section(slot)
        };
        let key_of = |key| core.by_form_key.get(key).map(|entry| crate::source_read::form_key_from_index_entry(entry, &self.interner));
        let records = |signature: &str| core.by_signature_form_keys.get(signature).into_iter().flatten().filter_map(key_of);
        let named = |eid: &str, signatures: &[&str]| {
            let keys = core.by_eid_lower.get(&eid.to_ascii_lowercase())?;
            keys.iter().find(|key| core.by_form_key.get(key).is_some_and(|entry| signatures.contains(&entry.signature.as_str()))).and_then(key_of)
        };
        let link = |key: FormKey, signature: &str| {
            let raw = self.read_source(key, signature).first()?.get(..4)?.try_into().ok().map(u32::from_le_bytes)?;
            state.options.source_form_key_for_raw_formid(raw, &self.interner)
        };
        let mut scripted: HashMap<FormKey, Vec<FormKey>> = HashMap::new();
        for npc in records("NPC_").chain(records("CREA")) {
            if let Some(script) = link(npc, "SCRI") {
                scripted.entry(script).or_default().push(npc);
            }
        }
        let mut out: [Vec<(FormKey, FormKey)>; 2] = Default::default();
        let kinds: [(fn(&str) -> Vec<(Option<&str>, &str)>, &str); 2] = [(script_package_calls, "PACK"), (script_conversation_calls, "DIAL")];
        for script_signature in ["SCPT", "QUST", "INFO", "TERM", "PACK"] {
            for record in records(script_signature) {
                for text in self.read_source(record, "SCTX") {
                    let text = String::from_utf8_lossy(&text);
                    for (out, (calls, signature)) in out.iter_mut().zip(kinds) {
                        for (reference, form) in calls(&text) {
                            let Some(form) = named(form, &[signature]) else { continue };
                            let npcs = match reference {
                                Some(reference) => named(reference, &["ACHR", "ACRE"]).and_then(|placed| link(placed, "NAME")).into_iter().collect(),
                                None if script_signature == "SCPT" => scripted.get(&record).cloned().unwrap_or_default(),
                                None => Vec::new(),
                            };
                            out.extend(npcs.into_iter().map(|npc| (npc, form)));
                        }
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_actors_factions_are_read_as_output_formids() {
        let factions = HashMap::from([(0x000C_6E8F, 0x090C_6E8F)]);
        let sub = |sig: &str, data: &[u8]| (sig.to_string(), data.to_vec());
        let mut micky = vec![sub("ACBS", &[0x10, 0, 0, 0]), sub("SNAM", &[0x8F, 0x6E, 0x0C, 0x00, 0x00]), sub("PKID", &[0x8E, 0x6E, 0x0C, 0x09])];
        actor_factions_to_target(&mut micky, &factions);
        assert_eq!(micky[1].1, [0x8F, 0x6E, 0x0C, 0x09, 0x00]);
        assert_eq!(micky[2].1, [0x8E, 0x6E, 0x0C, 0x09], "only SNAM");
        let mut dial = vec![sub("SNAM", &0x000C_6E8Fu32.to_le_bytes())];
        actor_factions_to_target(&mut dial, &factions);
        assert_eq!(dial[0].1, 0x000C_6E8Fu32.to_le_bytes());
    }

    #[test]
    fn script_packages_reach_a_named_references_npc_and_the_npcs_running_an_object_script() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            record(*b"NPC_", 0x104E84, vec![(*b"EDID", z("GSSunnySmiles"))]),
            record(*b"NPC_", 0x1300AA, vec![(*b"EDID", z("VHDLegionLegateLanius")), (*b"SCRI", id(0x143E27))]),
            record(*b"ACHR", 0x104E85, vec![(*b"EDID", z("SunnyRef")), (*b"NAME", id(0x104E84))]),
            record(*b"PACK", 0x164253, vec![(*b"EDID", z("SunnyTriggerGunfightDialoguePackage"))]),
            record(*b"PACK", 0x176369, vec![(*b"EDID", z("VLegateShowdownGreet"))]),
            record(*b"DIAL", 0x14C5EB, vec![(*b"EDID", z("VHDLegateCongratulatesYou"))]),
            record(*b"INFO", 0x105CC2, vec![(*b"SCTX", b"SetStage VMS16 65\r\nSunnyRef.ResetHealth\r\nSunnyRef.MoveTo SunnySpawnMarker\r\nSunnyRef.AddScriptPackage SunnyTriggerGunfightDialoguePackage".to_vec())]),
            record(*b"SCPT", 0x143E27, vec![(*b"EDID", z("VLegateScript")), (*b"SCTX", b"Scn\tVLegateScript\r\n\r\nBegin GameMode\r\n\t\t\tAddScriptPackage VLegateShowdownGreet\r\n\t\t\tStartConversation player, VHDLegateCongratulatesYou\r\n\t\t\tStartConversation CaesarRef VHDLegateCongratulatesYou\r\nEnd".to_vec())]),
        ]).unwrap();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, plugin.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(),
            master_handle_ids: vec![], config: RunConfig { output_plugin_name: "FalloutNV.esm".into(), ..Default::default() } }).unwrap();
        owned.with(|run| {
            run.mapper_state = Some(MapperState::new([], MapperOptions { source_plugin_name: "FalloutNV.esm".into(), ..Default::default() }));
            let key = |local| FormKey { local, plugin: run.interner.intern("FalloutNV.esm") };
            let [packages, conversations] = run.fnv_script_calls();
            assert_eq!(packages, [(key(0x1300AA), key(0x176369)), (key(0x104E84), key(0x164253))]);
            assert_eq!(conversations, [(key(0x1300AA), key(0x14C5EB))], "only a conversation with the player");
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn a_reserved_creature_speaker_gets_its_own_talk_quest() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let rec = |sig: [u8; 4], id: u32, fields: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let trdt = || { let mut data = vec![0u8; 24]; data[12] = 1; data };
        let info = |form_id: u32, quest: u32, extra: Vec<(&'static [u8; 4], Vec<u8>)>| {
            let mut fields = vec![(b"DATA", vec![0; 4]), (b"QSTI", id(quest)),(b"TRDT", trdt()), (b"NAM1", z("Line.")), (b"NAM2", z("")), (b"NAM3", z(""))];
            fields.extend(extra);
            rec(*b"INFO", form_id, fields)
        };
        // `function(param) == 1`, run on the subject: GetIsID is 72, GetInFaction 71.
        let is = |function: u32, param: u32| [&[0u8; 4][..], &1f32.to_le_bytes(), &function.to_le_bytes(), &param.to_le_bytes(), &[0; 12]].concat();
        let topics = [
            (rec(*b"DIAL", 0x920, vec![(b"EDID", z("GREETING")), (b"QSTI", id(0x901)), (b"DATA", vec![0, 0])]), info(0x921, 0x901, vec![(b"CTDA", is(72, 0x103DFD)), (b"TCLT", id(0x930))])),
            (rec(*b"DIAL", 0x960, vec![(b"EDID", z("TestOffer")), (b"QSTI", id(0x901)), (b"DATA", vec![0, 0])]), info(0x961, 0x901, vec![(b"TCLT", id(0x930))])),
            (rec(*b"DIAL", 0x930, vec![(b"EDID", z("TestChoice")), (b"QSTI", id(0x901)), (b"FULL", z("Ask about it")), (b"DATA", vec![0, 0])]), info(0x931, 0x901, vec![])),
            (rec(*b"DIAL", 0x940, vec![(b"EDID", z("TestPlace")), (b"QSTI", id(0x902)), (b"FULL", z("What is this place?")), (b"DATA", vec![0, TOP_LEVEL])]), info(0x941, 0x902, vec![(b"CTDA", is(72, 0x951))])),
        ];
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            rec(*b"QUST", 0x901, vec![(b"EDID", z("TestQuest")), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
            rec(*b"CREA", 0x103DFD, vec![(b"EDID", z("Victor")), (b"MODL", z("creatures\\NVSecuritron\\Skeleton.nif")), (b"ACBS", vec![0; 24]), (b"PKID", id(0x952))]),
            rec(*b"PACK", 0x952, vec![
                (b"EDID", z("TestForceGreet")), (b"PKDT", hex::decode("041000000f89000000007630").unwrap()), (b"PSDT", hex::decode("ffff00ff00000000").unwrap()),
                (b"PTDT", [id(0), id(0x14), id(150), id(0)].concat()), (b"PKDD", [id(0), id(0x960), vec![0; 16]].concat()),
            ]),
            rec(*b"QUST", 0x902, vec![(b"EDID", z("TestBeggars")), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0]), (b"CTDA", is(71, 0x950))]),
            rec(*b"FACT", 0x950, vec![(b"EDID", z("TestBeggarFaction")), (b"DATA", vec![0; 4])]),
            rec(*b"NPC_", 0x951, vec![(b"EDID", z("TestBeggar")), (b"ACBS", vec![0; 24]), (b"SNAM", [id(0x950), vec![0; 4]].concat())]),
        ]).unwrap();
        // DIAL with its topic-children group, which `Plugin::from_records` does not build.
        let record_bytes = |rec: &Rec| {
            let payload = rec.subs.iter().flat_map(|sub| [&sub.sig[..], &(sub.data.len() as u16).to_le_bytes(), &sub.data].concat()).collect::<Vec<_>>();
            [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat();
        let dials = topics.iter().flat_map(|(dial, info)| [record_bytes(dial), group(dial.form_id.to_le_bytes(), 7, record_bytes(info))].concat()).collect::<Vec<_>>();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, [plugin.bytes().to_vec(), group(*b"DIAL", 0, dials)].concat()).unwrap();
        let mut snapshots = Vec::new();
        for single_reads in [true, false] {
        SINGLE_MENU_READS.set(single_reads);
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FalloutNV.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "XDI.esm", None).unwrap();
        let xdi = OwnedPluginHandle::new("XDI.esm", "fo4");
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id(), xdi.id()], config: RunConfig {
                output_plugin_name: "FalloutNV.esm".into(), target_master_names: vec!["Fallout4.esm".into(), "XDI.esm".into()],
                preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        let diagnostics = owned.with(|run| {
            let victor = FormKey { local: 0x103DFD, plugin: run.interner.intern("FalloutNV.esm") };
            run.store_creature_dependency_plan(Vec::new(), CreaturePlanInput { primary: vec![victor], expected_candidates: 1, ..Default::default() })?;
            run.translate().unwrap();
            let npc = run.legacy.creature_primary_npc_reservations[0].target.local;
            assert!(runtime::plugin_handle_record_subrecords_no_py(target.id(), 0x0200_0000 | npc).unwrap().is_none(), "the corpus has not written Victor's NPC_");
            let result = run.run_fnv_legacy_scripting_from_deferred("B21", "FalloutNV.esm", temp.path().to_str().unwrap()).unwrap();
            let quest = runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(target.id(), "QUST", "B21_FNV_Dlg_Victor").unwrap();
            let warnings = run.warnings.iter().filter_map(|warning| run.interner.resolve(*warning)).collect::<Vec<_>>();
            assert!(quest.is_some(), "{warnings:?} {:?}", result.skipped_records);
            assert!(warnings.iter().any(|warning| warning.contains("force_greet_twins=1 own_line_greetings=1") && warning.contains("latched_greets=1 resumable_lists=1")), "{warnings:?}");
            let package = runtime::plugin_handle_record_subrecords_no_py(target.id(), 0x0200_0952).unwrap().expect("the force greet");
            assert_eq!(package.iter().find(|(sig, ..)| sig == "PDTO").unwrap().1, [&[1, 0, 0, 0][..], b"GREE"].concat(), "its topic has choices, so it asks for Victor's greeting");
            let beggar = runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(target.id(), "QUST", "B21_FNV_Dlg_TestBeggar").unwrap();
            assert!(beggar.is_some(), "a faction member named by a top-level answer: {warnings:?} {:?}", result.skipped_records);
            Ok::<_, RunError>((warnings.into_iter().map(str::to_owned).collect::<Vec<_>>(), format!("{:?}", result.skipped_records)))
        }).unwrap();
        let snapshot = temp.path().join(format!("menu-{single_reads}.esm"));
        runtime::plugin_handle_save_preserving_identity_no_py(target.id(), snapshot.to_str().unwrap()).unwrap();
        snapshots.push((std::fs::read(snapshot).unwrap(), diagnostics));
        }
        SINGLE_MENU_READS.set(false);
        assert_eq!(snapshots[0], snapshots[1], "complete generated records and diagnostics match single-field reads");
        println!("menu fixture: bytes={} blake3={} diagnostics={:?}", snapshots[0].0.len(), blake3::hash(&snapshots[0].0), snapshots[0].1);
    }

    #[test]
    fn goodbye_responses_are_closing_lines_not_barks() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let conversation = |eid: &str| vec![(*b"EDID", format!("{eid}\0").into_bytes()), (*b"DATA", vec![1, 0])];
        let plugin = Plugin::from_records("FalloutNV.esm", &[], &[
            record(*b"DIAL", 0x0000D4, conversation("GOODBYE")),
            record(*b"DIAL", 0x0E0000, conversation("NPCChatter")),
            record(*b"INFO", 0x15F531, vec![(*b"DATA", vec![0; 4])]),
            record(*b"INFO", 0x0E0001, vec![(*b"DATA", vec![0; 4])]),
        ]).unwrap();
        let path = temp.path().join("FalloutNV.esm");
        std::fs::write(&path, plugin.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("FNV.esm", "fo4");
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(),
            master_handle_ids: vec![], config: RunConfig { output_plugin_name: "FNV.esm".into(), ..Default::default() } }).unwrap();
        owned.with(|run| {
            run.mapper_state = Some(MapperState::new([], MapperOptions { source_plugin_name: "FalloutNV.esm".into(), ..Default::default() }));
            let (fnv, output) = (run.interner.intern("FalloutNV.esm"), run.interner.intern("FNV.esm"));
            let written = |signature: &str, local, target, topic: Option<(u32, u32)>| LegacyRecordIdentity {
                signature: signature.into(),
                source_form_key: FormKey { local, plugin: fnv },
                target_form_key: FormKey { local: target, plugin: output },
                source_form_key_text: String::new(),
                target_form_key_text: String::new(),
                topology: topic.map_or(LegacyRecordTopology::TopLevel, |(source, target)| LegacyRecordTopology::TopicChild {
                    source_parent: FormKey { local: source, plugin: fnv },
                    target_parent: FormKey { local: target, plugin: output },
                }),
            };
            let source = run.fnv_menu_source(&[
                written("DIAL", 0x0000D4, 0x800, None),
                written("DIAL", 0x0E0000, 0x801, None),
                written("INFO", 0x15F531, 0x802, Some((0x0000D4, 0x800))),
                written("INFO", 0x0E0001, 0x803, Some((0x0E0000, 0x801))),
            ]);
            assert_eq!(source.goodbyes, [0x800]);
            assert_eq!((source.barks.contains(&0x802), source.barks.contains(&0x803)), (false, true));
            Ok::<_, RunError>(())
        }).unwrap();
    }

    #[test]
    fn speech_challenge_failure_lines_are_no_choice() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let topic = |eid: &str| vec![(*b"EDID", format!("{eid} ").into_bytes()), (*b"DATA", vec![0, 0])];
        let from_father = vec![(*b"DATA", vec![0; 4]), (*b"TCLF", 0x003B7Cu32.to_le_bytes().to_vec())];
        let plugin = Plugin::from_records("Fallout3.esm", &[], &[
            record(*b"DIAL", 0x003B7C, topic("MS11LucasDad")),
            record(*b"DIAL", 0x0000FD, topic("SpeechChallengeFailure")),
            record(*b"DIAL", 0x003B70, topic("MS11LucasMore")),
            record(*b"DIAL", 0x003B71, topic("AnotherChoice")),
            record(*b"DIAL", 0x003B72, topic("NoUsableLink")),
            record(*b"DIAL", 0x003B73, [topic("AnswersOfOthers"), vec![
                (*b"QSTI", 0x900u32.to_le_bytes().to_vec()),
                (*b"INFC", 0x003B7Du32.to_le_bytes().to_vec()), (*b"INFX", 0u32.to_le_bytes().to_vec()),
                (*b"INFC", 0x03DA01u32.to_le_bytes().to_vec()), (*b"INFX", 1u32.to_le_bytes().to_vec()),
            ]].concat()),
            record(*b"INFO", 0x003B7D, vec![
                (*b"DATA", vec![0, 0, GOODBYE, 0]),
                (*b"TCLT", 0x003B71u32.to_le_bytes().to_vec()),
                (*b"TCLT", 0x003B70u32.to_le_bytes().to_vec()),
                (*b"TCLT", 0x003B71u32.to_le_bytes().to_vec()),
            ]),
            record(*b"INFO", 0x003B7E, vec![(*b"DATA", vec![0; 4])]),
            record(*b"INFO", 0x03DA02, from_father.clone()),
            record(*b"INFO", 0x03DA01, [from_father.clone(), vec![(*b"QSTI", 0x900u32.to_le_bytes().to_vec())]].concat()),
            record(*b"INFO", 0x03DA03, from_father),
            record(*b"INFO", 0x03DA04, vec![(*b"DATA", vec![0; 4]), (*b"TCLF", vec![1, 2]), (*b"QSTI", vec![1, 2])]),
        ]).unwrap();
        let path = temp.path().join("Fallout3.esm");
        std::fs::write(&path, plugin.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fo3", None).unwrap();
        let target = OwnedPluginHandle::new("FO3.esm", "fo4");
        let owned = create_run(RunParams { source: Game::Fo3, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(),
            master_handle_ids: vec![], config: RunConfig { output_plugin_name: "FO3.esm".into(), ..Default::default() } }).unwrap();
        owned.with(|run| {
            run.mapper_state = Some(MapperState::new([], MapperOptions { source_plugin_name: "Fallout3.esm".into(), ..Default::default() }));
            let (fo3, output) = (run.interner.intern("Fallout3.esm"), run.interner.intern("FO3.esm"));
            let written = |signature: &str, local, target, topic: Option<(u32, u32)>| LegacyRecordIdentity {
                signature: signature.into(),
                source_form_key: FormKey { local, plugin: fo3 },
                target_form_key: FormKey { local: target, plugin: output },
                source_form_key_text: String::new(),
                target_form_key_text: String::new(),
                topology: topic.map_or(LegacyRecordTopology::TopLevel, |(source, target)| LegacyRecordTopology::TopicChild {
                    source_parent: FormKey { local: source, plugin: fo3 },
                    target_parent: FormKey { local: target, plugin: output },
                }),
            };
            let mut written = vec![
                written("DIAL", 0x003B7C, 0x800, None),
                written("DIAL", 0x003B7C, 0x810, None),
                written("DIAL", 0x0000FD, 0x801, None),
                written("DIAL", 0x003B70, 0x802, None),
                written("DIAL", 0x003B71, 0x806, None),
                written("DIAL", 0x003B72, 0x807, None),
                written("DIAL", 0x003B73, 0x80A, None),
                written("INFO", 0x003B7E, 0x812, Some((0x003B7C, 0x800))),
                written("INFO", 0x003B7D, 0x803, Some((0x003B7C, 0x800))),
                written("INFO", 0x003B7E, 0x813, Some((0x003B7C, 0x810))),
                written("INFO", 0x03DA02, 0x804, Some((0x0000FD, 0x801))),
                written("INFO", 0x03DA01, 0x805, Some((0x003B70, 0x802))),
                written("INFO", 0x03DA03, 0x808, Some((0x003B71, 0x806))),
                written("INFO", 0x03DA04, 0x809, Some((0x003B72, 0x807))),
            ];
            for (index, quest) in [(0, 0x900), (1, 0x901)] {
                written[index].topology = LegacyRecordTopology::QuestChild {
                    source_parent: FormKey { local: quest, plugin: fo3 }, target_parent: FormKey { local: quest, plugin: output },
                };
            }
            let source = run.fnv_menu_source(&written);
            assert_eq!(source.links[&0x803], (true, vec![0x806, 0x802, 0x806]), "explicit choices retain occurrence order, with goodbye and no failure choice");
            assert_eq!(source.links[&0x813].1, [0x806], "a missing owner retains all link-from topic splits");
            assert_eq!(source.links[&0x809], (false, Vec::new()), "an unusable TCLF still retains the INFO");
            assert_eq!(source.shared, [
                SharedAnswer { topic: 0x80A, position: 0, info: 0x803, goodbye: true, links: vec![0x806, 0x802, 0x806] },
                SharedAnswer { topic: 0x80A, position: 1, info: 0x805, goodbye: false, links: vec![] },
            ], "a topic offers the answers other topics hold, without what follows only those topics");
            assert_eq!(source.infos_by_topic[&0x800], [0x812, 0x803], "written response order is retained rather than sorting by FormID");
            Ok::<_, RunError>(())
        }).unwrap();
    }
}
