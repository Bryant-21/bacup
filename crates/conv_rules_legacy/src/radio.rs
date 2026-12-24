//! Wires FNV/FO3 radio stations to broadcast on FO4. A station is a quest whose dialogue conditions name a talking activator
//! (`GetIsID <TACT>`); placed refs of that activator carry `XRDO`. FO4 broadcasts only what
//! `RadioManager::RegisterRadioTransmitter` registers, which `BGSRefAlias::ApplyToRef` does for a quest alias whose ref has
//! `ExtraRadioData` with a frequency above 0. Each station is rebuilt like `Fallout4.esm` `DN067_Radio`: a `RadioTransmitter`
//! alias forced to the ref and a `BeginOnQuestStart` scene of `Radio` actions on it, the last phase restarting the scene.
//!
//! A song is a response whose `TRDT` names a SOUN; each becomes its own `Radio` action gated by `GetRandomPercent`, so a pass
//! plays a random pick. Only the station's own responses (`QSTI`) count: FNV's `RadioHello` holds every station's songs. A
//! topic another topic's response links to (`TCLT`) airs only after that response, so its conditions gate it too.
//!
//! A transmitter whose `XRDO` names a position ref broadcasts from there: the position ref (a marker) carries the `XRDO` and
//! fills the alias. Other refs of the station's activators link to the transmitter with `LinkCustom10`. Each
//! `StationRef.StartRadioConversation Topic` in a source script gets a one-phase Interruptible `Radio` scene
//! (`BGSScene::CanActorsRunSceneFunctor` refuses a ref already in a non-Interruptible scene). `UpdateRangeInfo` gives no
//! signal while the transmitter is disabled, so a live ref is preferred.
//!
//! A `StartRadioConversation` on a talking activator no station quest names (a stage act, a recording) gets a station of its
//! own: a quest holding the transmitter alias and one scene that says the activator's responses along their links.

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec, Sub};
use conv_core::world::{FormKey, GroupKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::Sig;

pub const WIRE_RADIO_STATIONS: RuleFactory = RuleFactory { name: "wire_legacy_radio_stations", build };

/// The `RadioTransmitter` alias id on every converted station quest (lowered quests number theirs from 0).
pub const RADIO_TRANSMITTER_ALIAS_ID: u32 = 900;
/// The Pip-Boy lists only stations within `fPipboyRadioMinFrequency`..`fPipboyRadioMaxFrequency` (80..110). Channels are tenths
/// of a MHz, more than `fRadioStationFuzzyRange` (0.5) from every vanilla, master and converted transmitter:
/// `ReceiverData::RecalcTunedFreq` falls to a neighbour within that range whenever a receiver's own station is briefly out
/// of range. FNV takes channels from the bottom and FO3 from the top.
const PIPBOY_BAND_TENTHS: std::ops::RangeInclusive<u32> = 800..=1100;
/// FNV/FO3 `Non-Pipboy` stations broadcast here, outside the Pip-Boy band: the Pip-Boy never lists them, as in FNV, and
/// world receivers still tune them. Pip-Boy stations overflow here too.
const HIDDEN_BAND_TENTHS: std::ops::RangeInclusive<u32> = 2000..=9990;
const FUZZY_RANGE_TENTHS: u32 = 5;
const TACT_NON_PIPBOY: u32 = 0x1000_0000;
const VANILLA_CHANNELS_TENTHS: &[u32] = &[
    820, 830, 860, 861, 862, 863, 864, 865, 867, 868, 869, 871, 872, 873, 874, 875, 876, 877, 878, 890, 910, 940, 950, 970,
    980, 995, 1000, 1020, 1030, 1035, 1040, 1050, 1065, 1070, 1071, 1072, 1073,
];

struct Channels {
    used: Vec<u32>,
    fo3: bool,
    /// This run's Pip-Boy channels and who airs on each; no area for a station that shares with none.
    pipboy: Vec<(f32, Option<Area>)>,
}

/// The circle a transmitter reaches.
#[derive(Clone, Copy)]
struct Area {
    worldspace: u32,
    at: [f32; 2],
    radius: f32,
}

impl Area {
    fn of(world: &World<'_>, transmitter: &Rec, xrdo: &[u8]) -> Option<Area> {
        const WORLD_CHILDREN: i32 = 1;
        let radius = f32::from_bits(u32_at(xrdo, 8));
        let data = transmitter.first(b"DATA").filter(|d| d.len() >= 8 && radius > 0.0 && u32_at(xrdo, 12) == 0)?;
        let worldspace = world.group_path(transmitter.form_id).iter().find(|g| g.kind == WORLD_CHILDREN)?.label;
        Some(Area { worldspace: u32::from_le_bytes(worldspace), at: [0, 4].map(|i| f32::from_bits(u32_at(data, i))), radius })
    }

    fn apart(&self, other: &Area) -> bool {
        self.worldspace == other.worldspace && (self.at[0] - other.at[0]).hypot(self.at[1] - other.at[1]) > self.radius + other.radius
    }
}

impl Channels {
    fn new(masters: &[std::sync::Arc<Plugin>], fo3: bool) -> Self {
        let mut used = VANILLA_CHANNELS_TENTHS.to_vec();
        for master in masters {
            for &raw in master.form_ids(b"TACT") {
                if let Some(radr) = master.read(raw).and_then(|t| t.first(b"RADR").filter(|d| d.len() >= 8).map(|d| d[4..8].to_vec())) {
                    used.push((f32::from_le_bytes(radr.try_into().unwrap()) * 10.0).round() as u32);
                }
            }
        }
        Channels { used, fo3, pipboy: Vec::new() }
    }

    fn take(&mut self, pipboy: bool) -> Option<f32> {
        let mut band: Box<dyn Iterator<Item = u32>> = match (pipboy, self.fo3) {
            (false, _) => Box::new(HIDDEN_BAND_TENTHS),
            (true, false) => Box::new(PIPBOY_BAND_TENTHS),
            (true, true) => Box::new(PIPBOY_BAND_TENTHS.rev()),
        };
        let tenths = band.find(|t| self.used.iter().all(|u| t.abs_diff(*u) > FUZZY_RANGE_TENTHS))?;
        self.used.push(tenths);
        Some(tenths as f32 / 10.0)
    }

    /// A Pip-Boy channel of its own, else one whose stations can never be heard from the same place as this one.
    fn take_pipboy(&mut self, area: Option<Area>) -> Option<f32> {
        let frequency = self.take(true).or_else(|| {
            let area = area?;
            let fits = |frequency: f32| self.pipboy.iter().filter(|(f, _)| *f == frequency).all(|(_, other)| other.is_some_and(|o| area.apart(&o)));
            self.pipboy.iter().map(|(f, _)| *f).find(|f| fits(*f))
        })?;
        self.pipboy.push((frequency, area));
        Some(frequency)
    }
}
const LINK_CUSTOM10: u32 = 0x03_0972;
const REFR_ORDER: &[Sig] = &[
    *b"EDID", *b"VMAD", *b"NAME", *b"XMBO", *b"XPRM", *b"XPOD", *b"XPTL", *b"XORD", *b"XOCP", *b"XRMR", *b"LNAM", *b"INAM",
    *b"XLRM", *b"XMBP", *b"XRGD", *b"XRGB", *b"XRDS", *b"XEMI", *b"XLIG", *b"XLTW", *b"XPWR", *b"XALP", *b"XTEL", *b"XTNM",
    *b"XMBR", *b"XWCN", *b"XWCU", *b"XASP", *b"XATP", *b"XAMC", *b"XLKT", *b"XLYR", *b"XMSP", *b"XRFG", *b"XRDO", *b"XBSD",
    *b"XPDD", *b"XSPC", *b"XAPD", *b"XAPR", *b"XLIB", *b"XLCM", *b"XLCN", *b"XTRI", *b"XLOC", *b"XEZN", *b"XNDP", *b"XLRL",
    *b"XLRT", *b"XIS2", *b"XOWN", *b"XRNK", *b"XCNT", *b"XHLT", *b"XESP", *b"XLKR", *b"XPRD", *b"XPPA", *b"INAM", *b"PDTO",
    *b"XACT", *b"XHTW", *b"XFVC", *b"ONAM", *b"XMRK", *b"FNAM", *b"FULL", *b"TNAM", *b"XATR", *b"XPLK", *b"XWPG", *b"XWPN",
    *b"XCVL", *b"XCVR", *b"XCZR", *b"XCZC", *b"XCZA", *b"XSCL", *b"XLOD", *b"DATA", *b"MNAM", *b"XGLB",
];

pub(crate) const GET_IS_ID: u16 = 72;
const GET_RANDOM_PERCENT: u16 = 77;
const GET_GLOBAL_VALUE: u16 = 74;
const GET_VM_QUEST_VARIABLE: u16 = 629;
const CONDITION_OR: u8 = 1;
const RADIO_HELLO: u32 = 0x126;
const CONDITION_LESS_THAN: u8 = 4 << 5;
const QUEST_CHILDREN: i32 = 10;
pub(crate) const TOPIC_CHILDREN: i32 = 7;
const INITIALLY_DISABLED: u32 = 0x800;
const ACTI_IS_RADIO: u16 = 0x10;
const ALIAS_USES_STORED_TEXT: u32 = 0x4000;
const SCENE_BEGIN_ON_QUEST_START_SHOW_ALL_TEXT: u32 = 0x105;
const SCENE_SHOW_ALL_TEXT_INTERRUPTIBLE: u32 = 0x14;
const SCRIPTED_RECORDS: &[&Sig] = &[b"SCPT", b"INFO", b"QUST", b"TERM", b"PACK"];
pub(crate) const INFO_AFTER_DNAM: &[Sig] = &[*b"GNAM", *b"IOVR", *b"TRDA", *b"CTDA", *b"CIS1", *b"RNAM", *b"ANAM", *b"TSCE", *b"INTV", *b"ONAM", *b"INAM"];
pub(crate) const INFO_RESPONSE: &[Sig] = &[*b"TRDA", *b"NAM1", *b"NAM2", *b"NAM3", *b"NAM4", *b"SNAM", *b"LNAM", *b"TNAM", *b"NAM9", *b"SRAF", *b"WZMD"];
const ACTION_TIMER: u16 = 2;
const ACTION_START_SCENE: u16 = 4;
const ACTION_RADIO: u16 = 6;
const BEHAVIOR_DONT_SET_ALL: u32 = 3;
const SCENE_TOPIC_CATEGORY: u8 = 2;
const SCENE_TOPIC_SUBTYPE: u16 = 14;
const FIRST_PHASE: &str = "Start";
/// Each song of an n-song topic plays with chance 2/n: two expected per pass, silence ~13% of passes.
const SONGS_PER_PASS: f32 = 2.0;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let legacy = run.source_game.eq_ignore_ascii_case("fnv") || run.source_game.eq_ignore_ascii_case("fo3");
    let fo3 = run.source_game.eq_ignore_ascii_case("fo3");
    Ok((legacy && run.target_game.eq_ignore_ascii_case("fo4")).then(|| Box::new(Rules { fo3 }) as Box<dyn RuleSet>))
}

struct Rules {
    fo3: bool,
}

pub(crate) fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub(crate) fn first_u32(rec: &Rec, sig: &Sig) -> Option<u32> {
    rec.first(sig).filter(|d| d.len() >= 4).map(|d| u32_at(d, 0))
}

pub(crate) fn sub(sig: &Sig, data: impl Into<Vec<u8>>) -> Sub {
    Sub { sig: *sig, data: data.into() }
}

pub(crate) fn zstring(text: &str) -> Vec<u8> {
    [text.as_bytes(), &[0]].concat()
}

/// `INAM` appears twice in `REFR_ORDER`, so the existing subrecords are ranked by walking it forward.
fn insert_in_refr_order(rec: &mut Rec, sig: Sig, data: Vec<u8>) {
    let target = REFR_ORDER.iter().position(|s| *s == sig).expect("REFR subrecord");
    let (mut rank, mut at) = (0, 0);
    for (i, s) in rec.subs.iter().enumerate() {
        rank += REFR_ORDER[rank..].iter().position(|o| *o == s.sig).unwrap_or(0);
        if rank > target {
            break;
        }
        at = i + 1;
    }
    rec.subs.insert(at, Sub { sig, data });
}

fn station_activators(quest: &Rec) -> Vec<u32> {
    quest
        .subs
        .iter()
        .take_while(|s| s.sig != *b"INDX" && s.sig != *b"QOBJ")
        .filter(|s| s.sig == *b"CTDA" && s.data.len() >= 16 && u16::from_le_bytes([s.data[8], s.data[9]]) == GET_IS_ID)
        .map(|s| u32_at(&s.data, 12))
        .collect()
}

fn retarget_get_is_id(rec: &mut Rec, from: u32, to: u32) -> bool {
    let mut changed = false;
    for s in rec.subs.iter_mut().filter(|s| s.sig == *b"CTDA" && s.data.len() >= 16) {
        if u16::from_le_bytes([s.data[8], s.data[9]]) == GET_IS_ID && u32_at(&s.data, 12) == from {
            s.data[12..16].copy_from_slice(&to.to_le_bytes());
            changed = true;
        }
    }
    changed
}

struct Station {
    source_quest: u32,
    quest: u32,
    activators: Vec<u32>,
    pipboy: bool,
    starts_with_game: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Phase {
    Topic(u32),
    Song { sound: u32, percent: f32 },
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = WIRE_RADIO_STATIONS.name;
        let mut report = Report::default();
        let Some(source) = world.source.clone() else {
            report.fail(name, "missing source".into());
            return report;
        };
        let own = source.own_index();
        let in_source = |raw: u32| ((raw >> 24).min(own) << 24) | (raw & 0x00FF_FFFF);
        let target_own = world.target.own_index();
        let to_target = |world: &World<'_>, raw: u32| {
            world.map_source(world.source_key(raw)).filter(|fk| world.is_target_plugin(*fk)).map(|fk| (target_own << 24) | fk.local)
        };

        let mut stations = Vec::new();
        for &raw in source.form_ids(b"QUST") {
            let Some(quest) = source.read(raw) else { continue };
            let tacts: Vec<u32> = station_activators(&quest).into_iter().map(in_source).filter(|a| source.sig(*a) == Some(*b"TACT")).collect();
            let pipboy = tacts.iter().any(|a| source.read(*a).is_some_and(|t| t.flags & TACT_NON_PIPBOY == 0));
            let activators: Vec<u32> = tacts.into_iter().filter_map(|a| to_target(world, a)).collect();
            if let (false, Some(target)) = (activators.is_empty(), to_target(world, raw)) {
                stations.push(Station { source_quest: raw, quest: target, activators, pipboy, starts_with_game: quest.first(b"DATA").and_then(|d| d.first()).is_some_and(|f| f & 1 != 0) });
            }
        }
        // The Pip-Boy band has fewer channels than FO3 has stations: those on air from the start come before FO3's chance ham radio signals.
        stations.sort_by_key(|s| (!s.starts_with_game, s.quest));

        let activators: FxHashSet<u32> = stations.iter().flat_map(|s| s.activators.iter().copied()).collect();
        let mut transmitters: FxHashMap<u32, Vec<Rec>> = FxHashMap::default();
        for raw in world.target_form_ids(b"REFR") {
            let Some(rec) = world.target_record(raw) else { continue };
            if let Some(base) = first_u32(&rec, b"NAME").filter(|b| activators.contains(b))
                && rec.first(b"XRDO").is_some_and(|d| d.len() == 16)
            {
                transmitters.entry(base).or_default().push(rec);
            }
        }
        let quests: FxHashSet<u32> = stations.iter().map(|s| s.quest).collect();
        let mut topics: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for raw in world.target_form_ids(b"DIAL") {
            let Some(rec) = world.target_record(raw) else { continue };
            if let Some(quest) = first_u32(&rec, b"QNAM").filter(|q| quests.contains(q))
                && first_u32(&rec, b"TIFC").is_some_and(|n| n > 0)
            {
                topics.entry(quest).or_default().push(raw);
            }
        }
        let order = SourceTopicOrder::new(&source, in_source);

        // The live ref of each station's first placed activator; an initially disabled ref is a later broadcast.
        let chosen: Vec<Option<(u32, Rec)>> = stations
            .iter()
            .map(|station| {
                let activator = station.activators.iter().copied().find(|a| transmitters.contains_key(a))?;
                let refs = &transmitters[&activator];
                Some((activator, refs.iter().find(|r| r.flags & INITIALLY_DISABLED == 0).unwrap_or(&refs[0]).clone()))
            })
            .collect();
        let chosen_keys: FxHashSet<FormKey> = chosen.iter().flatten().map(|(_, r)| world.target_key(r.form_id)).collect();
        let source_of: FxHashMap<FormKey, FormKey> = world.mappings().filter(|(_, t)| chosen_keys.contains(t)).map(|(s, t)| (t, s)).collect();

        let link_keyword = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")).map(|i| ((i as u32) << 24) | LINK_CUSTOM10);
        let mut changed = Vec::new();
        let mut added = Vec::new();
        let mut retargets: FxHashMap<u32, (u32, u32)> = FxHashMap::default();
        let mut linked = FxHashSet::default();
        let mut wired = Vec::new();
        let mut tuned: FxHashMap<u32, f32> = FxHashMap::default();
        let mut channels = Channels::new(&world.masters, self.fo3);
        for (station, chosen) in stations.iter().zip(chosen) {
            let (Some((activator, tact_ref)), Some(station_topics)) = (chosen, topics.get(&station.quest)) else {
                report.warn(name, format!("radio station quest {:08X} has no placed transmitter or no topics", station.quest));
                continue;
            };
            let Some(mut quest) = world.target_record(station.quest) else { continue };
            if quest.subs.iter().any(|s| s.sig == *b"ALST" && s.data.get(..4) == Some(&RADIO_TRANSMITTER_ALIAS_ID.to_le_bytes()[..])) {
                report.warn(name, format!("radio station quest {:08X} already has alias {RADIO_TRANSMITTER_ALIAS_ID}", station.quest));
                continue;
            }
            let mut xrdo = tact_ref.first(b"XRDO").unwrap().to_vec();
            let marker = source_of
                .get(&world.target_key(tact_ref.form_id))
                .and_then(|s| world.source_record(*s))
                .and_then(|r| r.first(b"XRDO").filter(|d| d.len() >= 16).map(|d| u32_at(d, 12)))
                .filter(|raw| *raw != 0)
                .and_then(|raw| to_target(world, in_source(raw)))
                .and_then(|raw| world.target_record(raw))
                .filter(|r| r.sig == *b"REFR" && r.has(b"NAME"));
            // Two quests can speak through one activator (FO3's MS16 and its Vault 101 broadcast).
            let mut frequency = station.activators.iter().find_map(|a| tuned.get(a)).copied();
            if frequency.is_none() && station.pipboy {
                // A story station keeps its channel to itself: GNR's range grows during the game.
                let area = (!station.starts_with_game).then(|| Area::of(world, marker.as_ref().unwrap_or(&tact_ref), &xrdo)).flatten();
                frequency = channels.take_pipboy(area);
                if frequency.is_none() {
                    report.warn(name, format!("radio station quest {:08X}: Pip-Boy band full, broadcasting off the Pip-Boy", station.quest));
                }
            }
            let Some(frequency) = frequency.or_else(|| channels.take(false)) else {
                report.warn(name, format!("radio station quest {:08X}: no free frequency left", station.quest));
                continue;
            };
            xrdo[..4].copy_from_slice(&frequency.to_le_bytes());
            let mut speakers = station.activators.clone();
            let mut swap = None;
            let mut transmitter = match marker {
                Some(marker) => {
                    let base = first_u32(&marker, b"NAME").unwrap();
                    speakers.push(base);
                    swap = Some((activator, base));
                    retargets.insert(station.quest, (activator, base));
                    retarget_get_is_id(&mut quest, activator, base);
                    marker
                }
                None => tact_ref,
            };
            match transmitter.first_mut(b"XRDO") {
                Some(data) => *data = xrdo,
                None => insert_in_refr_order(&mut transmitter, *b"XRDO", xrdo),
            }
            if let Some(keyword) = link_keyword {
                let link = [keyword.to_le_bytes(), transmitter.form_id.to_le_bytes()].concat();
                for station_ref in station.activators.iter().flat_map(|a| transmitters.get(a).into_iter().flatten()) {
                    if station_ref.form_id != transmitter.form_id && linked.insert(station_ref.form_id) {
                        let mut station_ref = station_ref.clone();
                        insert_in_refr_order(&mut station_ref, *b"XLKR", link.clone());
                        changed.push(station_ref);
                    }
                }
            }

            let voice = world.target_record(activator).and_then(|tact| first_u32(&tact, b"VNAM")).unwrap_or(0);
            add_transmitter_alias(&mut quest, transmitter.form_id, voice);
            let phases = order.phases(world, station.source_quest, station_topics);
            for phase in &phases {
                if let Phase::Topic(topic) = phase
                    && let Some(mut rec) = world.target_record(*topic)
                    && make_scene_topic(&mut rec)
                {
                    changed.push(rec);
                }
            }
            let source_id = crate::source_form(world, station.source_quest);
            let scene = match crate::try_keyed_id(world, "SCEN.radio_loop", &source_id) {
                Ok(id) => id,
                Err(error) => return crate::failed(report, name, error),
            };
            let quest_eid = quest.first(b"EDID").map_or_else(|| "LegacyRadio".into(), editor_id_of);
            let editor_id = format!("{quest_eid}_RadioLoop");
            let loop_scene = radio_scene(scene, &editor_id, station.quest, RADIO_TRANSMITTER_ALIAS_ID, &phases, SCENE_BEGIN_ON_QUEST_START_SHOW_ALL_TEXT, Some(scene), 0, 0);
            added.push((quest_children(station.quest), loop_scene));
            wired.push(Wired { quest: station.quest, source_quest: station.source_quest, source_id, quest_eid, activators: station.activators.clone(), speakers, swap, loop_scene: scene });
            changed.push(quest);
            changed.push(transmitter);
            tuned.extend(station.activators.iter().map(|a| (*a, frequency)));
        }
        let calls = radio_calls(&source, in_source);
        let performed = performances(world, &source, in_source, &calls, &mut channels, &mut tuned, &mut changed, &mut report);
        added.extend(performed.added);
        wired.sort_by_key(|w| w.quest);
        changed.extend(radio_receivers(world, &source, in_source, &tuned, &mut report));
        if !retargets.is_empty() {
            let station_topics: FxHashMap<u32, (u32, u32)> =
                retargets.iter().flat_map(|(quest, swap)| topics[quest].iter().map(move |t| (*t, *swap))).collect();
            for raw in world.target_form_ids(b"INFO") {
                let Some(swap) = world.group_path(raw).last().filter(|g| g.kind == TOPIC_CHILDREN).and_then(|g| station_topics.get(&u32::from_le_bytes(g.label)))
                else {
                    continue;
                };
                if let Some(mut info) = world.target_record(raw)
                    && retarget_get_is_id(&mut info, swap.0, swap.1)
                {
                    changed.push(info);
                }
            }
        }
        report.changed(name, changed.len());
        world.commit(changed);
        let (conversation_records, called_topics) = conversations(world, &source, in_source, &calls, &performed.speakers, &wired, &mut report);
        added.extend(conversation_records);
        let gated = order.gate_linked_topics(world, &wired, &called_topics);
        report.changed(name, gated.len());
        world.commit(gated);
        let count = performed.quests.len() + added.len();
        for quest in performed.quests {
            world.add(quest);
        }
        for (group, rec) in added {
            world.add_in_group(rec, group);
        }
        if let Some(entry) = report.rules.iter_mut().find(|r| r.rule == name) {
            entry.added = count;
        }
        report
    }
}

pub(crate) fn editor_id_of(edid: &[u8]) -> String {
    String::from_utf8_lossy(edid.split(|b| *b == 0).next().unwrap_or(&[])).into_owned()
}

pub(crate) fn quest_children(quest: u32) -> Vec<GroupKey> {
    vec![GroupKey { label: *b"QUST", kind: 0 }, GroupKey { label: quest.to_le_bytes(), kind: QUEST_CHILDREN }]
}

struct Wired {
    quest: u32,
    source_quest: u32,
    source_id: String,
    quest_eid: String,
    activators: Vec<u32>,
    speakers: Vec<u32>,
    swap: Option<(u32, u32)>,
    loop_scene: u32,
}

/// `(station ref, topic)` editor ids (lowercase) of each `Ref.StartRadioConversation Topic` in a script. Calls without a topic
/// need no record (the native restarts the loop scene).
fn parse_radio_calls(text: &str) -> Vec<(String, String)> {
    const CALL: &str = ".startradioconversation";
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.lines()
        .filter_map(|line| {
            let code = line.split(';').next()?.to_ascii_lowercase();
            let at = code.find(CALL)?;
            let station = code[..at].trim_end().rsplit(|c: char| !ident(c)).next()?;
            let rest = &code[at + CALL.len()..];
            if rest.starts_with(ident) {
                return None;
            }
            let topic = rest.trim_start_matches([' ', '\t', ',']).split(|c: char| !ident(c)).next()?;
            (!station.is_empty() && !topic.is_empty()).then(|| (station.to_string(), topic.to_string()))
        })
        .collect()
}

/// One `Ref.StartRadioConversation Topic`: the names as written, and the source records they resolve to.
struct RadioCall {
    station_name: String,
    topic_name: String,
    station: Option<u32>,
    topic: Option<u32>,
}

fn radio_calls(source: &Plugin, in_source: impl Fn(u32) -> u32) -> Vec<RadioCall> {
    let mut calls = Vec::new();
    for sig in SCRIPTED_RECORDS {
        for &raw in source.form_ids(sig) {
            let Some(rec) = source.read(raw) else { continue };
            let text: String = rec.subs.iter().filter(|s| s.sig == *b"SCTX").map(|s| String::from_utf8_lossy(&s.data) + "\n").collect();
            let found = parse_radio_calls(&text);
            if found.is_empty() {
                continue;
            }
            let names: FxHashMap<String, u32> = rec
                .subs
                .iter()
                .filter(|s| s.sig == *b"SCRO" && s.data.len() >= 4)
                .map(|s| in_source(u32_at(&s.data, 0)))
                .filter_map(|id| source.read(id).and_then(|r| r.first(b"EDID").map(|e| (editor_id_of(e).to_ascii_lowercase(), id))))
                .collect();
            calls.extend(found.into_iter().map(|(station_name, topic_name)| RadioCall {
                station: names.get(&station_name).copied(),
                topic: names.get(&topic_name).copied().filter(|t| source.sig(*t) == Some(*b"DIAL")),
                station_name,
                topic_name,
            }));
        }
    }
    calls
}

#[derive(Default)]
struct Performances {
    /// Written before `added`: a quest's children group is made only once the quest is in the target.
    quests: Vec<Rec>,
    added: Vec<(Vec<GroupKey>, Rec)>,
    /// The refs (source FormIDs) that got a station of their own.
    speakers: FxHashSet<u32>,
}

/// What one activator says from a called topic on, as scene phases in play order: the source responses naming it
/// (`GetIsID`), topic by topic along `TCLT`. A topic that links back to itself is a script read line by line, one phase each.
fn spoken_steps(source: &Plugin, in_source: impl Fn(u32) -> u32, spoken: &FxHashMap<u32, Vec<u32>>, topic: u32) -> Vec<Vec<u32>> {
    let mut steps = Vec::new();
    let mut visited = FxHashSet::default();
    let mut next = Some(topic);
    while let Some(topic) = next.take().filter(|t| visited.insert(*t)) {
        let Some(responses) = spoken.get(&topic) else { continue };
        let links: Vec<u32> = responses.iter().filter_map(|raw| source.read(*raw)).flat_map(|info| info.subs).filter(|s| s.sig == *b"TCLT" && s.data.len() >= 4).map(|s| in_source(u32_at(&s.data, 0))).collect();
        if links.contains(&topic) {
            steps.extend(responses.iter().map(|raw| vec![*raw]));
        } else {
            steps.push(responses.clone());
        }
        next = links.into_iter().find(|to| !visited.contains(to) && spoken.contains_key(to));
    }
    steps
}

#[allow(clippy::too_many_arguments)]
fn performances(
    world: &mut World<'_>, source: &Plugin, in_source: impl Fn(u32) -> u32 + Copy, calls: &[RadioCall], channels: &mut Channels, tuned: &mut FxHashMap<u32, f32>,
    changed: &mut Vec<Rec>, report: &mut Report,
) -> Performances {
    let name = WIRE_RADIO_STATIONS.name;
    let own = world.target.own_index();
    let to_target = |world: &World<'_>, raw: u32| world.map_source(world.source_key(raw)).filter(|fk| world.is_target_plugin(*fk)).map(|fk| (own << 24) | fk.local);
    let mut out = Performances::default();
    let mut performed: Vec<(u32, u32, u32)> = Vec::new();
    for call in calls {
        let (Some(station), Some(topic)) = (call.station, call.topic) else { continue };
        let Some(tact) = source.read(station).and_then(|r| first_u32(&r, b"NAME")).map(in_source).filter(|t| source.sig(*t) == Some(*b"TACT")) else { continue };
        if to_target(world, tact).is_some_and(|t| !tuned.contains_key(&t)) && !performed.iter().any(|p| p.0 == station) {
            performed.push((station, topic, tact));
        }
    }
    if performed.is_empty() {
        return out;
    }
    let mut spoken: FxHashMap<u32, FxHashMap<u32, Vec<u32>>> = performed.iter().map(|p| (p.2, FxHashMap::default())).collect();
    for &raw in source.form_ids(b"INFO") {
        let Some(topic) = source.group_path(raw).last().filter(|g| g.kind == TOPIC_CHILDREN).map(|g| in_source(u32::from_le_bytes(g.label))) else { continue };
        let Some(info) = source.read(raw) else { continue };
        let speakers = info.subs.iter().filter(|s| s.sig == *b"CTDA" && s.data.len() >= 16 && u16::from_le_bytes([s.data[8], s.data[9]]) == GET_IS_ID);
        for tact in speakers.map(|s| in_source(u32_at(&s.data, 12))) {
            if let Some(topics) = spoken.get_mut(&tact) {
                topics.entry(topic).or_default().push(raw);
            }
        }
    }
    for (station, topic, tact) in performed {
        let steps = spoken_steps(source, in_source, &spoken[&tact], topic);
        let transmitter = to_target(world, station).and_then(|r| world.target_record(r)).filter(|r| r.first(b"XRDO").is_some_and(|d| d.len() == 16));
        let (false, Some(mut transmitter), Some(activator)) = (steps.is_empty(), transmitter, to_target(world, tact)) else { continue };
        let Some(frequency) = tuned.get(&activator).copied().or_else(|| channels.take(false)) else {
            report.warn(name, format!("radio activator {tact:08X}: no free frequency left"));
            continue;
        };
        let station_id = crate::source_form(world, station);
        let editor_id = source.read(tact).and_then(|r| r.first(b"EDID").map(editor_id_of)).unwrap_or_else(|| format!("{tact:08X}"));
        let quest = crate::keyed_id(world, "QUST.radio", &station_id);
        let mut phases = Vec::new();
        for responses in steps {
            let songs: Vec<u32> = responses.iter().filter_map(|raw| source.read(*raw)).flat_map(|info| info.subs)
                .filter(|s| s.sig == *b"TRDT" && s.data.len() >= 20).map(|s| u32_at(&s.data, 16)).filter(|s| *s != 0).filter_map(|s| to_target(world, in_source(s))).collect();
            if !songs.is_empty() {
                for sound in songs {
                    let song = Phase::Song { sound, percent: 100.0 };
                    if !phases.contains(&song) {
                        phases.push(song);
                    }
                }
                continue;
            }
            let lines: Vec<(String, Rec)> =
                responses.iter().filter_map(|raw| Some((crate::source_form(world, *raw), world.target_record(to_target(world, *raw)?)?))).collect();
            let Some(&first) = responses.first().filter(|_| !lines.is_empty()) else { continue };
            let line_id = format!("{station_id}|{}", crate::source_form(world, first));
            let copy = crate::keyed_id(world, "DIAL.radio", &line_id);
            let mut dial = Rec { sig: *b"DIAL", form_id: copy, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new() };
            dial.subs = vec![
                sub(b"EDID", zstring(&format!("{editor_id}_Radio_{first:06X}"))),
                sub(b"PNAM", 50f32.to_le_bytes()),
                sub(b"QNAM", quest.to_le_bytes()),
                sub(b"DATA", vec![0; 4]),
                sub(b"SNAM", b"SCEN".to_vec()),
                sub(b"TIFC", (lines.len() as u32).to_le_bytes()),
            ];
            make_scene_topic(&mut dial);
            out.added.push((quest_children(quest), dial));
            let children = [quest_children(quest), vec![GroupKey { label: copy.to_le_bytes(), kind: TOPIC_CHILDREN }]].concat();
            for (line_source, line) in lines {
                out.added.push((children.clone(), shared_response(world, line, &format!("{station_id}|{line_source}"))));
            }
            phases.push(Phase::Topic(copy));
        }
        if phases.is_empty() {
            continue;
        }
        let scene = crate::keyed_id(world, "SCEN.radio", &station_id);
        let scene_record = radio_scene(scene, &format!("{editor_id}_Radio"), quest, RADIO_TRANSMITTER_ALIAS_ID, &phases, SCENE_SHOW_ALL_TEXT_INTERRUPTIBLE, None, 0, 0);
        out.added.push((quest_children(quest), scene_record));
        let voice = world.target_record(activator).and_then(|t| first_u32(&t, b"VNAM")).unwrap_or(0);
        let mut owner = Rec { sig: *b"QUST", form_id: quest, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new() };
        owner.subs = vec![
            sub(b"EDID", zstring(&format!("{editor_id}_RadioQuest"))),
            sub(b"DNAM", crate::holotapes::ALWAYS_RUNNING_QUEST_DNAM),
            sub(b"NEXT", []),
            sub(b"ANAM", 0u32.to_le_bytes()),
        ];
        add_transmitter_alias(&mut owner, transmitter.form_id, voice);
        out.quests.push(owner);
        transmitter.first_mut(b"XRDO").unwrap()[..4].copy_from_slice(&frequency.to_le_bytes());
        changed.push(transmitter);
        tuned.insert(activator, frequency);
        out.speakers.insert(station);
    }
    out
}

/// A copy of `response` that says the original's lines (`DNAM`), voice files and all.
fn shared_response(world: &mut World<'_>, response: Rec, identity: &str) -> Rec {
    let shares = first_u32(&response, b"DNAM").unwrap_or(response.form_id);
    let mut info = response;
    info.form_id = crate::keyed_id(world, "INFO.radio", identity);
    info.subs.retain(|s| !INFO_RESPONSE.contains(&s.sig) && ![*b"EDID", *b"PNAM", *b"DNAM"].contains(&s.sig));
    info.set_or_insert_before(*b"DNAM", &shares.to_le_bytes(), INFO_AFTER_DNAM);
    info
}

fn conversations(world: &mut World<'_>, source: &Plugin, in_source: impl Fn(u32) -> u32, radio_calls: &[RadioCall], performed: &FxHashSet<u32>, wired: &[Wired], report: &mut Report) -> (Vec<(Vec<GroupKey>, Rec)>, FxHashSet<u32>) {
    let name = WIRE_RADIO_STATIONS.name;
    let own = world.target.own_index();
    let to_target = |world: &World<'_>, raw: u32| world.map_source(world.source_key(raw)).filter(|fk| world.is_target_plugin(*fk)).map(|fk| (own << 24) | fk.local);
    let by_activator: FxHashMap<u32, usize> = wired.iter().enumerate().flat_map(|(i, w)| w.activators.iter().map(move |a| (*a, i))).collect();
    let mut calls: Vec<(usize, u32)> = Vec::new();
    let mut topic_sources: FxHashMap<u32, u32> = FxHashMap::default();
    for call in radio_calls.iter().filter(|c| c.station.is_none_or(|s| !performed.contains(&s))) {
        let station = call
            .station
            .and_then(|r| source.read(r))
            .and_then(|r| first_u32(&r, b"NAME"))
            .and_then(|base| to_target(world, in_source(base)))
            .and_then(|base| by_activator.get(&base).copied());
        match (station, call.topic, call.topic.and_then(|t| to_target(world, t))) {
            (Some(station), Some(source_topic), Some(topic)) => {
                if !calls.contains(&(station, topic)) {
                    topic_sources.insert(topic, source_topic);
                    calls.push((station, topic));
                }
            }
            _ => report.warn(name, format!("{}.StartRadioConversation {}: no wired station or converted topic", call.station_name, call.topic_name)),
        }
    }
    let owner = |world: &World<'_>, topic: u32| world.target_record(topic).and_then(|r| first_u32(&r, b"QNAM"));
    let shared: FxHashSet<u32> = calls.iter().filter(|(s, t)| owner(world, *t) != Some(wired[*s].quest)).map(|(_, t)| *t).collect();
    let mut infos: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    if !shared.is_empty() {
        for raw in world.target_form_ids(b"INFO") {
            if let Some(topic) = world.group_path(raw).last().filter(|g| g.kind == TOPIC_CHILDREN).map(|g| u32::from_le_bytes(g.label)).filter(|t| shared.contains(t)) {
                infos.entry(topic).or_default().push(raw);
            }
        }
    }
    let mut out = Vec::new();
    let mut changed = Vec::new();
    for (station, topic) in calls {
        let station = &wired[station];
        let Some(original) = world.target_record(topic) else { continue };
        let source_topic = topic_sources[&topic];
        let call_id = format!("{}|{}", station.source_id, crate::source_form(world, source_topic));
        let topic_eid = original.first(b"EDID").map_or_else(|| format!("{source_topic:08X}"), editor_id_of);
        let play = if !shared.contains(&topic) {
            let mut owned = original;
            if make_scene_topic(&mut owned) {
                changed.push(owned);
            }
            topic
        } else {
            let speaks = |info: &Rec| {
                info.subs.iter().any(|c| {
                    c.sig == *b"CTDA" && c.data.len() >= 16 && u16::from_le_bytes([c.data[8], c.data[9]]) == GET_IS_ID && station.speakers.contains(&u32_at(&c.data, 12))
                })
            };
            let responses: Vec<Rec> = infos.get(&topic).into_iter().flatten().filter_map(|raw| world.target_record(*raw)).filter(|i| speaks(i)).collect();
            if responses.is_empty() {
                report.warn(name, format!("StartRadioConversation {topic_eid}: no response for station quest {:08X}", station.quest));
                continue;
            }
            let copy = crate::keyed_id(world, "DIAL.radio", &call_id);
            let response_keys: FxHashSet<FormKey> = responses.iter().map(|r| world.target_key(r.form_id)).collect();
            let response_sources: FxHashMap<FormKey, FormKey> = world.mappings().filter(|(_, t)| response_keys.contains(t)).map(|(s, t)| (t, s)).collect();
            let mut dial = original;
            dial.form_id = copy;
            dial.remove_all(b"EDID");
            dial.subs.insert(0, sub(b"EDID", zstring(&format!("{topic_eid}_{}", station.quest_eid))));
            for sig in [b"BNAM", b"INOM", b"INOA"] {
                dial.remove_all(sig);
            }
            dial.set_or_insert_before(*b"QNAM", &station.quest.to_le_bytes(), &[*b"KNAM", *b"DATA", *b"SNAM", *b"TIFC"]);
            dial.set_or_insert_before(*b"TIFC", &(responses.len() as u32).to_le_bytes(), &[]);
            make_scene_topic(&mut dial);
            out.push((quest_children(station.quest), dial));
            let children = [quest_children(station.quest), vec![GroupKey { label: copy.to_le_bytes(), kind: TOPIC_CHILDREN }]].concat();
            for (index, response) in responses.into_iter().enumerate() {
                let response_id = match response_sources.get(&world.target_key(response.form_id)) {
                    Some(source) => conv_core::converter_ids::form(world.name(*source), source.local).to_string(),
                    None => format!("#{index}"),
                };
                let mut info = shared_response(world, response, &format!("{call_id}|{response_id}"));
                if let Some((activator, base)) = station.swap {
                    retarget_get_is_id(&mut info, activator, base);
                }
                out.push((children.clone(), info));
            }
            copy
        };
        let scene = crate::keyed_id(world, "SCEN.radio", &call_id);
        let editor_id = format!("{}_Radio_{topic_eid}", station.quest_eid);
        let phases = [Phase::Topic(play)];
        out.push((
            quest_children(station.quest),
            radio_scene(scene, &editor_id, station.quest, RADIO_TRANSMITTER_ALIAS_ID, &phases, SCENE_SHOW_ALL_TEXT_INTERRUPTIBLE, Some(station.loop_scene), 0, 0),
        ));
    }
    report.changed(name, changed.len());
    world.commit(changed);
    (out, topic_sources.into_values().collect())
}

/// No sound model is the engine's world radio output model (`BGSAudio::QWorldRadioOutputModel`).
fn radr(frequency: f32, active: bool) -> Vec<u8> {
    [&0u32.to_le_bytes()[..], &frequency.to_le_bytes(), &1f32.to_le_bytes(), &[u8::from(active), 0]].concat()
}

/// Each wired station's talking activators get a `RADR` holding its frequency (`BGSTalkingActivator::Load` reads it; only an
/// `ACTI` ref becomes a receiver, so a TACT stays a transmitter). Each `ACTI` whose source `RNAM` names a wired station
/// becomes a radio like `RadioDiamondCityReceiver`: `FNAM` IsARadio and a `RADR` tuned to the station, off. FNV/FO3 radios
/// start off and the `...StartON` ones switch themselves on from their own script, so one that started on would be switched
/// off by it.
fn radio_receivers(world: &World<'_>, source: &Plugin, in_source: impl Fn(u32) -> u32, tuned: &FxHashMap<u32, f32>, report: &mut Report) -> Vec<Rec> {
    let own = world.target.own_index();
    let to_target = |raw: u32| world.map_source(world.source_key(raw)).filter(|fk| world.is_target_plugin(*fk)).map(|fk| (own << 24) | fk.local);
    let station_frequency = |raw: u32| {
        let fk = world.map_source(world.source_key(raw))?;
        if world.is_target_plugin(fk) {
            return tuned.get(&((own << 24) | fk.local)).copied();
        }
        world.record(fk).and_then(|tact| tact.first(b"RADR").filter(|d| d.len() >= 8).map(|d| f32::from_le_bytes(d[4..8].try_into().unwrap())))
    };
    let mut out: Vec<Rec> = tuned
        .iter()
        .filter_map(|(tact, frequency)| {
            let mut rec = world.target_record(*tact)?;
            rec.set_or_insert_before(*b"RADR", &radr(*frequency, false), &[]);
            Some(rec)
        })
        .collect();
    for &raw in source.form_ids(b"ACTI") {
        let Some(station) = source.read(raw).and_then(|r| first_u32(&r, b"RNAM")).filter(|s| *s != 0) else { continue };
        let frequency = station_frequency(in_source(station));
        let (Some(frequency), Some(mut rec)) = (frequency, to_target(raw).and_then(|a| world.target_record(a))) else {
            report.warn(WIRE_RADIO_STATIONS.name, format!("radio activator {raw:08X}: station {station:08X} has no wired transmitter"));
            continue;
        };
        let flags = rec.first(b"FNAM").filter(|d| d.len() >= 2).map_or(0, |d| u16::from_le_bytes([d[0], d[1]]));
        rec.set_or_insert_before(*b"FNAM", &(flags | ACTI_IS_RADIO).to_le_bytes(), &[*b"KNAM", *b"RADR", *b"CITC", *b"CTDA", *b"CIS1", *b"CIS2", *b"NVNM"]);
        rec.set_or_insert_before(*b"RADR", &radr(frequency, false), &[*b"CITC", *b"CTDA", *b"CIS1", *b"CIS2", *b"NVNM"]);
        out.push(rec);
    }
    out.sort_by_key(|r| r.form_id);
    out
}

/// Appends the `RadioTransmitter` alias forced to `transmitter` (as `DN067_Radio`'s). It carries the activator's voice type,
/// as `RadioSubway`'s does, so lines resolve their voice files whatever ref speaks them.
fn add_transmitter_alias(quest: &mut Rec, transmitter: u32, voice: u32) {
    let next = first_u32(quest, b"ANAM").unwrap_or(0).max(RADIO_TRANSMITTER_ALIAS_ID + 1);
    quest.set_or_insert_before(*b"ANAM", &next.to_le_bytes(), &[*b"ALST", *b"ALLS", *b"ALCS"]);
    let at = quest.subs.iter().rposition(|s| s.sig == *b"ALED").map_or(quest.subs.len(), |i| i + 1);
    let alias = [
        sub(b"ALST", RADIO_TRANSMITTER_ALIAS_ID.to_le_bytes()),
        sub(b"ALID", zstring("RadioTransmitter")),
        sub(b"FNAM", ALIAS_USES_STORED_TEXT.to_le_bytes()),
        sub(b"ALFR", transmitter.to_le_bytes()),
        sub(b"VTCK", voice.to_le_bytes()),
        sub(b"ALED", []),
    ];
    quest.subs.splice(at..at, alias);
}

pub(crate) fn make_scene_topic(topic: &mut Rec) -> bool {
    let mut changed = topic.set_or_insert_before(*b"SNAM", b"SCEN", &[*b"TIFC"]);
    if let Some(data) = topic.first_mut(b"DATA").filter(|d| d.len() >= 4) {
        let scene = [data[0], SCENE_TOPIC_CATEGORY, SCENE_TOPIC_SUBTYPE.to_le_bytes()[0], SCENE_TOPIC_SUBTYPE.to_le_bytes()[1]];
        changed |= data[..4] != scene;
        data[..4].copy_from_slice(&scene);
    }
    changed
}

fn random_percent_below(percent: f32) -> Vec<u8> {
    let mut row = vec![0u8; 32];
    row[0] = CONDITION_LESS_THAN;
    row[4..8].copy_from_slice(&percent.to_le_bytes());
    row[8..10].copy_from_slice(&GET_RANDOM_PERCENT.to_le_bytes());
    row[28..32].copy_from_slice(&(-1i32).to_le_bytes());
    row
}

pub(crate) fn radio_scene(form_id: u32, editor_id: &str, quest: u32, alias: u32, phases: &[Phase], flags: u32, then: Option<u32>, output_model: u32, actor_flags: u32) -> Rec {
    let mut subs = vec![sub(b"EDID", zstring(editor_id)), sub(b"FNAM", flags.to_le_bytes())];
    for phase in 0..phases.len() + 2 * usize::from(then.is_some()) {
        subs.extend([sub(b"HNAM", []), sub(b"NAM0", zstring(if phase == 0 { FIRST_PHASE } else { "" }))]);
        if let Some(Phase::Song { percent, .. }) = phases.get(phase) {
            subs.push(sub(b"CTDA", random_percent_below(*percent)));
        }
        subs.extend([sub(b"NEXT", []), sub(b"NEXT", []), sub(b"WNAM", 350u32.to_le_bytes()), sub(b"HNAM", [])]);
    }
    subs.extend([sub(b"ALID", alias.to_le_bytes()), sub(b"LNAM", 0u32.to_le_bytes()), sub(b"DNAM", actor_flags.to_le_bytes())]);
    let action = |kind: u16, index: u32, phase: u32| {
        vec![
            sub(b"ANAM", kind.to_le_bytes()),
            sub(b"NAM0", zstring("")),
            sub(b"ALID", alias.to_le_bytes()),
            sub(b"INAM", index.to_le_bytes()),
            sub(b"SNAM", phase.to_le_bytes()),
            sub(b"ENAM", phase.to_le_bytes()),
        ]
    };
    let mut index = 1;
    for (at, phase) in phases.iter().enumerate() {
        subs.extend(action(ACTION_RADIO, index, at as u32));
        let (topic, sound) = match *phase {
            Phase::Topic(topic) => (topic, 0),
            Phase::Song { sound, .. } => (0, sound),
        };
        subs.extend([sub(b"DATA", topic.to_le_bytes()), sub(b"HTID", sound.to_le_bytes()), sub(b"DMAX", output_model.to_le_bytes()), sub(b"ANAM", [])]);
        index += 1;
    }
    if let Some(then) = then {
        let timer = phases.len() as u32;
        subs.extend(action(ACTION_TIMER, index, timer));
        subs.extend([sub(b"SNAM", 1f32.to_le_bytes()), sub(b"ANAM", [])]);
        index += 1;
        subs.extend(action(ACTION_START_SCENE, index, timer + 1));
        subs.extend([
            sub(b"LCEP", then.to_le_bytes()),
            sub(b"INTT", 0u16.to_le_bytes()),
            sub(b"SSPN", zstring(FIRST_PHASE)),
            sub(b"CITC", 0u32.to_le_bytes()),
            sub(b"ANAM", []),
        ]);
        index += 1;
    }
    subs.extend([
        sub(b"PNAM", quest.to_le_bytes()),
        sub(b"INAM", index.to_le_bytes()),
        sub(b"VNAM", [BEHAVIOR_DONT_SET_ALL; 4].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()),
        sub(b"XNAM", 0u32.to_le_bytes()),
    ]);
    Rec { sig: *b"SCEN", form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
}

const INFO_FROM_CONDITIONS: &[Sig] = &[*b"CTDA", *b"RNAM", *b"ANAM", *b"TSCE", *b"INTV", *b"ONAM", *b"INAM"];

type ConditionGroup = Vec<Sub>;

/// The converted response's condition groups that still hold once it has played: not the station's own quest
/// variables, which its responses set to pick the next story or song, nor a chance.
fn lasting_conditions(world: &World<'_>, info: &Rec, station: &Wired) -> Vec<ConditionGroup> {
    let mirror = format!("_QV_{}_", station.quest_eid);
    let passing = |row: &Sub| {
        if row.sig != *b"CTDA" || row.data.len() < 16 {
            return false;
        }
        let parameter = u32_at(&row.data, 12);
        match u16::from_le_bytes([row.data[8], row.data[9]]) {
            GET_RANDOM_PERCENT => true,
            GET_VM_QUEST_VARIABLE => parameter == station.quest,
            GET_GLOBAL_VALUE => world.target_record(parameter).and_then(|g| g.first(b"EDID").map(editor_id_of)).is_some_and(|eid| eid.contains(&mirror)),
            _ => false,
        }
    };
    let mut groups: Vec<ConditionGroup> = Vec::new();
    let mut joined = false;
    for row in info.subs.iter().filter(|s| [*b"CTDA", *b"CIS1", *b"CIS2"].contains(&s.sig)) {
        let starts_group = row.sig == *b"CTDA" && !joined;
        if row.sig == *b"CTDA" {
            joined = row.data.first().is_some_and(|flags| flags & CONDITION_OR != 0);
        }
        match groups.last_mut().filter(|_| !starts_group) {
            Some(group) => group.push(row.clone()),
            None => groups.push(vec![row.clone()]),
        }
    }
    groups.retain(|group| !group.iter().any(passing));
    // A record's last row may carry a dead OR flag, which would join the group to the conditions it is put before.
    for last in groups.iter_mut().filter_map(|g| g.iter_mut().rfind(|s| s.sig == *b"CTDA")) {
        if let Some(flags) = last.data.first_mut() {
            *flags &= !CONDITION_OR;
        }
    }
    groups
}

struct SourceTopicOrder {
    by_quest: FxHashMap<u32, Vec<u32>>,
    links: FxHashMap<u32, Vec<u32>>,
    songs: FxHashMap<(u32, u32), Vec<u32>>,
    linked_from: FxHashMap<u32, Vec<(u32, u32)>>,
    responses: FxHashMap<(u32, u32), Vec<u32>>,
}

impl SourceTopicOrder {
    fn new(source: &conv_core::plugin::Plugin, in_source: impl Fn(u32) -> u32) -> Self {
        let mut by_quest: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for &raw in source.form_ids(b"DIAL") {
            let Some(dial) = source.read(raw) else { continue };
            for quest in dial.subs.iter().filter(|s| s.sig == *b"QSTI" && s.data.len() >= 4) {
                by_quest.entry(in_source(u32_at(&quest.data, 0))).or_default().push(raw);
            }
        }
        let mut links: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        let mut songs: FxHashMap<(u32, u32), Vec<u32>> = FxHashMap::default();
        let mut linked_from: FxHashMap<u32, Vec<(u32, u32)>> = FxHashMap::default();
        let mut responses: FxHashMap<(u32, u32), Vec<u32>> = FxHashMap::default();
        for &raw in source.form_ids(b"INFO") {
            let Some(topic) = source.group_path(raw).last().filter(|g| g.kind == TOPIC_CHILDREN).map(|g| in_source(u32::from_le_bytes(g.label))) else {
                continue;
            };
            let Some(info) = source.read(raw) else { continue };
            let next: Vec<u32> = info.subs.iter().filter(|s| s.sig == *b"TCLT" && s.data.len() >= 4).map(|s| in_source(u32_at(&s.data, 0))).collect();
            for &to in next.iter().filter(|to| **to != topic) {
                linked_from.entry(to).or_default().push((topic, raw));
            }
            links.entry(topic).or_default().extend(next);
            let Some(quest) = first_u32(&info, b"QSTI").map(&in_source) else { continue };
            responses.entry((quest, topic)).or_default().push(raw);
            for sound in info.subs.iter().filter(|s| s.sig == *b"TRDT" && s.data.len() >= 20).map(|s| u32_at(&s.data, 16)).filter(|s| *s != 0) {
                let list = songs.entry((quest, topic)).or_default();
                let sound = in_source(sound);
                if !list.contains(&sound) {
                    list.push(sound);
                }
            }
        }
        SourceTopicOrder { by_quest, links, songs, linked_from, responses }
    }

    fn gate_linked_topics(&self, world: &World<'_>, wired: &[Wired], called: &FxHashSet<u32>) -> Vec<Rec> {
        let own = world.target.own_index();
        let converted = |raw: u32| world.map_source(world.source_key(raw)).filter(|fk| world.is_target_plugin(*fk)).and_then(|fk| world.target_record((own << 24) | fk.local));
        let mut gated = Vec::new();
        for station in wired {
            let Some(topics) = self.by_quest.get(&station.source_quest) else { continue };
            let mut gates: FxHashMap<u32, Vec<ConditionGroup>> = FxHashMap::default();
            for topic in walk_topics(topics, &self.links) {
                if topic == RADIO_HELLO || called.contains(&topic) {
                    continue;
                }
                let gate = self.linked_from.get(&topic).into_iter().flatten().map(|(from, response)| {
                    let mut held = gates.get(from).cloned().unwrap_or_default();
                    held.extend(converted(*response).into_iter().flat_map(|info| lasting_conditions(world, &info, station)));
                    held
                });
                let Some(gate) = gate.reduce(|shared, held| shared.into_iter().filter(|group| held.contains(group)).collect()).filter(|g| !g.is_empty()) else {
                    continue;
                };
                for mut info in self.responses.get(&(station.source_quest, topic)).into_iter().flatten().filter_map(|raw| converted(*raw)) {
                    let at = info.subs.iter().position(|s| INFO_FROM_CONDITIONS.contains(&s.sig)).unwrap_or(info.subs.len());
                    info.subs.splice(at..at, gate.iter().flatten().cloned());
                    gated.push(info);
                }
                gates.insert(topic, gate);
            }
        }
        gated
    }

    fn phases(&self, world: &World<'_>, source_quest: u32, targets: &[u32]) -> Vec<Phase> {
        let own = world.target.own_index();
        let to_target = |raw: u32| world.map_source(world.source_key(raw)).filter(|fk| world.is_target_plugin(*fk)).map(|fk| (own << 24) | fk.local);
        let station = self.by_quest.get(&source_quest).map_or(&[][..], |s| s.as_slice());
        let walked = walk_topics(station, &self.links);
        let wanted: FxHashSet<u32> = targets.iter().copied().collect();
        let mut seen = FxHashSet::default();
        let mut phases = Vec::new();
        for topic in walked {
            let sounds: Vec<u32> = self.songs.get(&(source_quest, topic)).into_iter().flatten().filter_map(|s| to_target(*s)).collect();
            let target = to_target(topic);
            if let Some(t) = target {
                seen.insert(t);
            }
            if !sounds.is_empty() {
                let percent = (100.0 * SONGS_PER_PASS / sounds.len() as f32).min(100.0);
                phases.extend(sounds.into_iter().map(|sound| Phase::Song { sound, percent }));
            } else if let Some(t) = target.filter(|t| wanted.contains(t)) {
                phases.push(Phase::Topic(t));
            }
        }
        let mut rest: Vec<u32> = targets.iter().copied().filter(|t| seen.insert(*t)).collect();
        rest.sort_unstable();
        phases.extend(rest.into_iter().map(Phase::Topic));
        phases
    }
}

fn walk_topics(station: &[u32], links: &FxHashMap<u32, Vec<u32>>) -> Vec<u32> {
    let members: FxHashSet<u32> = station.iter().copied().collect();
    let linked: FxHashSet<u32> = station
        .iter()
        .flat_map(|from| links.get(from).into_iter().flatten().filter(move |to| *to != from))
        .copied()
        .filter(|t| members.contains(t))
        .collect();
    let starts = station.iter().filter(|t| !linked.contains(t)).chain(station.iter());
    let mut walked = Vec::new();
    let mut visited = FxHashSet::default();
    for &start in starts {
        let mut stack = vec![start];
        while let Some(topic) = stack.pop() {
            if !visited.insert(topic) {
                continue;
            }
            walked.push(topic);
            if let Some(next) = links.get(&topic) {
                stack.extend(next.iter().rev().copied().filter(|t| members.contains(t) && !visited.contains(t)));
            }
        }
    }
    walked
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::Plugin;
    use std::sync::Arc;

    fn rec(sig: &Sig, form_id: u32, flags: u32, subs: Vec<(&Sig, Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id, flags, version_control: 0, form_version: 0, version2: 0, subs: subs.into_iter().map(|(sig, data)| sub(sig, data)).collect() }
    }

    fn id(raw: u32) -> Vec<u8> {
        raw.to_le_bytes().to_vec()
    }

    fn all<'a>(rec: &'a Rec, sig: &Sig) -> Vec<&'a [u8]> {
        rec.subs.iter().filter(|s| s.sig == *sig).map(|s| s.data.as_slice()).collect()
    }

    fn get_is_id(form: u32, len: usize) -> Vec<u8> {
        let mut ctda = vec![0u8; len];
        ctda[8..10].copy_from_slice(&GET_IS_ID.to_le_bytes());
        ctda[12..16].copy_from_slice(&form.to_le_bytes());
        ctda
    }

    fn run_station(position_ref: bool) -> (Report, conv_core::world::Output) {
        run_station_with(position_ref, 0)
    }

    fn run_station_with(position_ref: bool, tact_flags: u32) -> (Report, conv_core::world::Output) {
        let legacy_xrdo = [6000f32.to_le_bytes(), 0u32.to_le_bytes(), 100f32.to_le_bytes(), (if position_ref { 0x920u32 } else { 0 }).to_le_bytes()].concat();
        let source = Plugin::from_records(
            "FalloutNV.esm",
            &[],
            &[
                rec(b"TACT", 0x900, tact_flags, vec![(b"VNAM", id(0x905))]),
                rec(b"QUST", 0x901, 0, vec![(b"EDID", zstring("RadioTest")), (b"CTDA", get_is_id(0x900, 28)), (b"INDX", vec![0; 4])]),
                rec(b"DIAL", 0x902, 0, vec![(b"EDID", zstring("RadioTopicA")), (b"QSTI", id(0x901))]),
                rec(b"DIAL", 0x940, 0, vec![(b"EDID", zstring("RadioHello"))]),
                rec(b"SCPT", 0x960, 0, vec![(b"SCTX", RADIO_CALLS.as_bytes().to_vec()), (b"SCRO", id(0x911)), (b"SCRO", id(0x940)), (b"SCRO", id(0x902))]),
                rec(b"DIAL", 0x903, 0, vec![(b"QSTI", id(0x901))]),
                rec(b"REFR", 0x911, 0, vec![(b"EDID", zstring("RadioTestREF")), (b"NAME", id(0x900)), (b"XRDO", legacy_xrdo)]),
                rec(b"REFR", 0x920, 0, vec![(b"NAME", id(0x3B))]),
                rec(b"ACTI", 0x970, 0, vec![(b"EDID", zstring("RadioTestReceiver")), (b"RNAM", id(0x900))]),
            ],
        )
        .unwrap();
        let topic = |raw: u32| {
            let edid = zstring(&format!("RadioTopic{}", if raw & 1 == 0 { "A" } else { "B" }));
            rec(b"DIAL", raw, 0, vec![(b"EDID", edid), (b"QNAM", id(0x0100_0901)), (b"DATA", vec![0; 4]), (b"SNAM", b"CUST".to_vec()), (b"TIFC", id(1))])
        };
        let xrdo: Vec<u8> = [0f32, 0.0, 6000.0].iter().flat_map(|f| f.to_le_bytes()).chain(0u32.to_le_bytes()).collect();
        let target = Plugin::from_records(
            "FNV_FO3_Output.esm",
            &["Fallout4.esm"],
            &[
                rec(b"TACT", 0x0100_0900, 0, vec![(b"VNAM", id(0x0100_0905))]),
                rec(b"QUST", 0x0100_0901, 0, vec![(b"EDID", zstring("RadioTest")), (b"CTDA", get_is_id(0x0100_0900, 32)), (b"ANAM", id(2))]),
                topic(0x0100_0902),
                topic(0x0100_0903),
                rec(b"REFR", 0x0100_0910, INITIALLY_DISABLED, vec![(b"NAME", id(0x0100_0900)), (b"XRDO", xrdo.clone())]),
                rec(b"REFR", 0x0100_0911, 0, vec![(b"NAME", id(0x0100_0900)), (b"XRDO", xrdo)]),
                rec(b"REFR", 0x0100_0920, 0, vec![(b"NAME", id(0x0000_003B)), (b"DATA", vec![0; 24])]),
                rec(b"DIAL", 0x0100_0940, 0, vec![(b"EDID", zstring("RadioHello")), (b"QNAM", id(0x0100_0950)), (b"DATA", vec![0; 4]), (b"SNAM", b"CUST".to_vec()), (b"TIFC", id(2))]),
                rec(b"ACTI", 0x0100_0970, 0, vec![(b"EDID", zstring("RadioTestReceiver")), (b"MODL", zstring("radio.nif")), (b"PNAM", id(0)), (b"NVNM", vec![0; 4])]),
            ],
        )
        .unwrap();
        let map = [0x900, 0x901, 0x902, 0x903, 0x911, 0x920, 0x940, 0x970]
            .map(|local| (("FalloutNV.esm".to_string(), local), ("FNV_FO3_Output.esm".to_string(), local)))
            .to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let topic_children = vec![GroupKey { label: *b"DIAL", kind: 0 }, GroupKey { label: 0x0100_0902u32.to_le_bytes(), kind: TOPIC_CHILDREN }];
        world.add_in_group(rec(b"INFO", 0x0100_0930, 0, vec![(b"CTDA", get_is_id(0x0100_0900, 32))]), topic_children);
        let hello_children = vec![GroupKey { label: *b"DIAL", kind: 0 }, GroupKey { label: 0x0100_0940u32.to_le_bytes(), kind: TOPIC_CHILDREN }];
        for (info, speaker) in [(0x0100_0941, 0x0100_0900), (0x0100_0942, 0x0100_0999)] {
            let response = vec![(b"PNAM", id(0)), (b"TRDA", vec![0; 24]), (b"NAM1", zstring("Hello")), (b"CTDA", get_is_id(speaker, 32))];
            world.add_in_group(rec(b"INFO", info, 0, response), hello_children.clone());
        }
        let run = RunContext { source_game: "fnv", target_game: "fo4", ..Default::default() };
        let report = (WIRE_RADIO_STATIONS.build)(&run).unwrap().unwrap().run(&mut world);
        (report, world.into_output())
    }

    fn master_with_stations(frequencies: &[f32]) -> Arc<Plugin> {
        let tacts: Vec<Rec> = frequencies.iter().enumerate().map(|(i, f)| rec(b"TACT", 0x0100_0900 + i as u32, 0, vec![(b"RADR", radr(*f, false))])).collect();
        Arc::new(Plugin::from_records("FNV.esm", &["Fallout4.esm"], &tacts).unwrap())
    }

    fn fuzzy_clear(f: f32, others: &[f32]) -> bool {
        others.iter().all(|g| ((f - g) * 10.0).round().abs() > FUZZY_RANGE_TENTHS as f32)
    }

    #[test]
    fn pipboy_channels_keep_out_of_each_others_fuzzy_range() {
        // RecalcTunedFreq takes any in-range transmitter within 0.5 MHz: the country radio (80.9) fell to Launch Music (80.5).
        let mut fnv = Channels::new(&[], false);
        let fnv: Vec<f32> = (0..12).map(|_| fnv.take(true).unwrap()).collect();
        assert_eq!(fnv[..3], [80.0, 80.6, 81.2]);
        let mut fo3 = Channels::new(&[master_with_stations(&fnv)], true);
        let fo3: Vec<f32> = std::iter::from_fn(|| fo3.take(true)).collect();
        assert_eq!(fo3[0], 110.0, "FO3 takes the top");
        assert!(fo3.len() >= 10, "{fo3:?}");
        let all: Vec<f32> = fnv.iter().chain(&fo3).copied().collect();
        let vanilla: Vec<f32> = VANILLA_CHANNELS_TENTHS.iter().map(|t| *t as f32 / 10.0).collect();
        for (i, f) in all.iter().enumerate() {
            assert!((80.0..=110.0).contains(f), "{f} is outside fPipboyRadioMin/MaxFrequency");
            assert!(fuzzy_clear(*f, &vanilla), "{f} is within the fuzzy range of a vanilla station");
            assert!(fuzzy_clear(*f, &all[..i]), "{f} is within the fuzzy range of another converted station");
        }
    }

    #[test]
    fn a_full_pipboy_band_is_shared_by_stations_never_heard_together() {
        let mut channels = Channels::new(&[], true);
        let area = |x: f32| Some(Area { worldspace: 0x3C, at: [x, 0.0], radius: 6000.0 });
        let first = channels.take_pipboy(area(0.0)).unwrap();
        while channels.take(true).is_some() {}
        assert_eq!(channels.take_pipboy(area(11_000.0)), None, "the circles overlap");
        assert_eq!(channels.take_pipboy(None), None, "heard everywhere");
        assert_eq!(channels.take_pipboy(area(13_000.0)), Some(first));
        assert_eq!(channels.take_pipboy(area(14_000.0)), None, "clear of the first, not of the second");
    }

    const RADIO_CALLS: &str ="scn T\nbegin GameMode\n\tRadioTestREF.StartRadioConversation RadioHello ; greet\n\
        \tradiotestref.startradioconversation RadioTopicA\n\tRadioTestREF.StartRadioConversation\nend\n";

    fn by_editor_id<'a>(records: &'a [Rec], editor_id: &str) -> &'a Rec {
        records.iter().find(|r| r.first(b"EDID") == Some(&zstring(editor_id))).unwrap_or_else(|| panic!("{editor_id}"))
    }

    #[test]
    fn radio_calls_parse_station_and_topic() {
        assert_eq!(
            parse_radio_calls(RADIO_CALLS),
            [("radiotestref".to_string(), "radiohello".to_string()), ("radiotestref".to_string(), "radiotopica".to_string())]
        );
        assert!(parse_radio_calls("set x to 1 ; RadioRef.StartRadioConversation Hello").is_empty(), "comments");
    }

    #[test]
    fn start_radio_conversation_gets_a_scene_and_a_station_copy_of_a_shared_topic() {
        let (report, output) = run_station(false);
        assert!(report.rules.iter().all(|r| r.warnings.is_empty()), "{:?}", report.rules);
        let loop_scene = by_editor_id(&output.added, "RadioTest_RadioLoop").form_id;

        let owned = by_editor_id(&output.added, "RadioTest_Radio_RadioTopicA");
        assert_eq!(all(owned, b"DATA"), [id(0x0100_0902).as_slice()], "an owned topic plays as it is");
        assert_eq!(owned.first(b"LCEP").unwrap(), id(loop_scene), "then the loop starts again");
        assert_eq!(owned.first(b"FNAM").unwrap(), SCENE_SHOW_ALL_TEXT_INTERRUPTIBLE.to_le_bytes());

        let copy = by_editor_id(&output.added, "RadioHello_RadioTest");
        assert_eq!((copy.first(b"QNAM").unwrap(), copy.first(b"TIFC").unwrap()), (id(0x0100_0901).as_slice(), id(1).as_slice()));
        assert_eq!((copy.first(b"DATA").unwrap(), copy.first(b"SNAM").unwrap()), ([0, 2, 14, 0].as_slice(), b"SCEN".as_slice()));
        assert_eq!(output.placement[&copy.form_id], quest_children(0x0100_0901));
        let [response] = output.added.iter().filter(|r| r.sig == *b"INFO" && r.has(b"DNAM")).collect::<Vec<_>>()[..] else { panic!("one station response") };
        assert_eq!(response.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"DNAM", *b"CTDA"], "shares the original's response");
        assert_eq!(response.first(b"DNAM").unwrap(), id(0x0100_0941));
        assert_eq!(output.placement[&response.form_id].last().unwrap().label, copy.form_id.to_le_bytes());
        let hello = by_editor_id(&output.added, "RadioTest_Radio_RadioHello");
        assert_eq!(all(hello, b"DATA"), [id(copy.form_id).as_slice()]);
        assert_eq!(hello.first(b"PNAM").unwrap(), id(0x0100_0901));
    }

    fn find(records: &[Rec], form_id: u32) -> &Rec {
        records.iter().find(|r| r.form_id == form_id).unwrap()
    }

    #[test]
    fn station_quest_gets_a_forced_transmitter_alias_and_a_looping_radio_scene() {
        let (report, output) = run_station(false);
        assert!(report.rules.iter().all(|r| r.warnings.is_empty()), "{:?}", report.rules);
        let changed = |form_id: u32| find(&output.changed, form_id);

        let quest = changed(0x0100_0901);
        assert_eq!(all(quest, b"ANAM"), [(RADIO_TRANSMITTER_ALIAS_ID + 1).to_le_bytes().as_slice()]);
        let alias: Vec<Sig> = quest.subs.iter().skip_while(|s| s.sig != *b"ALST").map(|s| s.sig).collect();
        assert_eq!(alias, [*b"ALST", *b"ALID", *b"FNAM", *b"ALFR", *b"VTCK", *b"ALED"]);
        assert_eq!(quest.first(b"ALST").unwrap(), RADIO_TRANSMITTER_ALIAS_ID.to_le_bytes());
        assert_eq!(quest.first(b"ALFR").unwrap(), id(0x0100_0911), "the live transmitter, not the disabled one");
        assert_eq!(quest.first(b"VTCK").unwrap(), id(0x0100_0905));
        assert_eq!(&quest.first(b"CTDA").unwrap()[12..16], id(0x0100_0900), "no position ref: conditions stay");

        let transmitter = changed(0x0100_0911).first(b"XRDO").unwrap();
        assert_eq!(f32::from_le_bytes(transmitter[..4].try_into().unwrap()), 80.0, "the first FNV station: the bottom of the Pip-Boy band");
        assert_eq!(changed(0x0100_0910).first(b"XLKR").unwrap(), [id(LINK_CUSTOM10), id(0x0100_0911)].concat(), "the disabled ref links to it");
        assert!(!changed(0x0100_0911).has(b"XLKR"));
        for topic in [0x0100_0902, 0x0100_0903] {
            assert_eq!((changed(topic).first(b"DATA").unwrap(), changed(topic).first(b"SNAM").unwrap()), ([0, 2, 14, 0].as_slice(), b"SCEN".as_slice()));
        }

        let scene = output.added.iter().find(|r| r.first(b"EDID") == Some(&zstring("RadioTest_RadioLoop"))).expect("the loop scene");
        assert_eq!(output.placement[&scene.form_id].last().unwrap().kind, QUEST_CHILDREN);
        assert_eq!(scene.first(b"EDID").unwrap(), zstring("RadioTest_RadioLoop"));
        assert_eq!(scene.first(b"PNAM").unwrap(), id(0x0100_0901));
        assert_eq!(scene.first(b"LCEP").unwrap(), id(scene.form_id), "the last phase restarts the scene");
        assert_eq!(all(scene, b"DATA"), [id(0x0100_0902).as_slice(), &id(0x0100_0903)]);
        let kinds: Vec<u16> = all(scene, b"ANAM").into_iter().filter(|d| d.len() == 2).map(|d| u16::from_le_bytes([d[0], d[1]])).collect();
        assert_eq!(kinds, [ACTION_RADIO, ACTION_RADIO, ACTION_TIMER, ACTION_START_SCENE]);
        assert_eq!(all(scene, b"HNAM").len(), 8, "four phases");
    }

    #[test]
    fn position_ref_marker_broadcasts_and_takes_the_get_is_id_conditions() {
        let (report, output) = run_station(true);
        assert!(report.rules.iter().all(|r| r.warnings.is_empty()), "{:?}", report.rules);
        let changed = |form_id: u32| find(&output.changed, form_id);
        let quest = changed(0x0100_0901);
        assert_eq!(quest.first(b"ALFR").unwrap(), id(0x0100_0920));
        assert_eq!(quest.first(b"VTCK").unwrap(), id(0x0100_0905), "the marker speaks with the activator's voice");
        assert_eq!(&quest.first(b"CTDA").unwrap()[12..16], id(0x3B));
        assert_eq!(&find(&output.added, 0x0100_0930).first(b"CTDA").unwrap()[12..16], id(0x3B), "the station's responses too");
        let copied = output.added.iter().find(|r| r.first(b"DNAM") == Some(&id(0x0100_0941))).expect("the RadioHello copy");
        assert_eq!(&copied.first(b"CTDA").unwrap()[12..16], id(0x3B), "and its conversation copies");
        let marker = changed(0x0100_0920);
        assert_eq!(marker.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"NAME", *b"XRDO", *b"DATA"]);
        assert_eq!(f32::from_le_bytes(marker.first(b"XRDO").unwrap()[..4].try_into().unwrap()), 80.0);
        for station_ref in [0x0100_0910, 0x0100_0911] {
            let station_ref = changed(station_ref);
            assert_eq!(f32::from_le_bytes(station_ref.first(b"XRDO").unwrap()[..4].try_into().unwrap()), 0.0, "activator refs keep frequency 0");
            assert_eq!(station_ref.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"NAME", *b"XRDO", *b"XLKR"]);
            assert_eq!(station_ref.first(b"XLKR").unwrap(), [id(LINK_CUSTOM10), id(0x0100_0920)].concat());
        }
    }

    fn radr_of(rec: &Rec) -> (u32, f32, f32, u8, u8) {
        let d = rec.first(b"RADR").expect("RADR");
        assert_eq!(d.len(), 14);
        (u32_at(d, 0), f32::from_le_bytes(d[4..8].try_into().unwrap()), f32::from_le_bytes(d[8..12].try_into().unwrap()), d[12], d[13])
    }

    #[test]
    fn a_mods_radio_tunes_to_its_masters_station() {
        let source = Plugin::from_records("Mod.esp", &["FalloutNV.esm"], &[rec(b"ACTI", 0x0100_0800, 0, vec![(b"RNAM", id(0x900))])]).unwrap();
        let master = Plugin::from_records("FNV_FO3_Output.esm", &["Fallout4.esm"], &[rec(b"TACT", 0x0100_0900, 0, vec![(b"RADR", radr(81.5, false))])]).unwrap();
        let target = Plugin::from_records("ModOut.esp", &["Fallout4.esm", "FNV_FO3_Output.esm"], &[rec(b"ACTI", 0x0200_0800, 0, vec![(b"FNAM", 1u16.to_le_bytes().to_vec())])]).unwrap();
        let map = vec![(("FalloutNV.esm".to_string(), 0x900), ("FNV_FO3_Output.esm".to_string(), 0x900)), (("Mod.esp".to_string(), 0x800), ("ModOut.esp".to_string(), 0x800))];
        let mut world = World::new(target, vec![Arc::new(master)], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "fnv", target_game: "fo4", ..Default::default() };
        let report = (WIRE_RADIO_STATIONS.build)(&run).unwrap().unwrap().run(&mut world);
        assert!(report.rules.iter().all(|r| r.warnings.is_empty()), "{:?}", report.rules);
        let output = world.into_output();
        let receiver = find(&output.changed, 0x0200_0800);
        assert_eq!(receiver.first(b"FNAM").unwrap(), (1 | ACTI_IS_RADIO).to_le_bytes(), "keeps its other flags");
        assert_eq!(radr_of(receiver).1, 81.5);
        {
            let (report, output) = run_station(false);
            assert!(report.rules.iter().all(|r| r.warnings.is_empty()), "{:?}", report.rules);
            let receiver = find(&output.changed, 0x0100_0970);
            assert_eq!(receiver.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"MODL", *b"PNAM", *b"FNAM", *b"RADR", *b"NVNM"]);
            assert_eq!(receiver.first(b"FNAM").unwrap(), ACTI_IS_RADIO.to_le_bytes(), "IsARadio");
            assert_eq!(radr_of(receiver), (0, 80.0, 1.0, 0, 0), "the station's channel, off until its script or the player switches it on");
            assert_eq!(radr_of(find(&output.changed, 0x0100_0900)), (0, 80.0, 1.0, 0, 0), "the station TACT carries its channel for SetActivatorRadioStation");
        }
    }

    #[test]
    fn the_topic_walk_enters_self_linked_topics_and_unreached_cycles() {
        // Radio New Vegas's links (merged FalloutNV.esm): 126 and the song topic 16ACEA link to themselves; 158137
        // is the only topic nothing links to.
        let links: FxHashMap<u32, Vec<u32>> = [
            (0x126, vec![0x126, 0x14DFB6]),
            (0x14DFB2, vec![0x16ACEA]),
            (0x14DFB3, vec![0x14DFB2, 0x14F114]),
            (0x14DFB5, vec![0x14DFB3]),
            (0x14DFB6, vec![0x14DFB5]),
            (0x14F114, vec![0x16ACEA]),
            (0x16ACEA, vec![0x16ACEA]),
        ]
        .into_iter()
        .collect();
        let station = [0x126, 0x14DFB2, 0x14DFB3, 0x14DFB5, 0x14DFB6, 0x14F114, 0x158137, 0x16ACEA];
        assert_eq!(walk_topics(&station, &links), [0x126, 0x14DFB6, 0x14DFB5, 0x14DFB3, 0x14DFB2, 0x16ACEA, 0x14F114, 0x158137]);
        let cycle: FxHashMap<u32, Vec<u32>> = [(1, vec![2]), (2, vec![1])].into_iter().collect();
        assert_eq!(walk_topics(&[1, 2, 3], &cycle), [3, 1, 2], "a cycle no start reaches is walked after the starts");
    }

    /// FNV's `RadioHello` (126) is a topic of every station quest and holds all their songs; each response's `QSTI` names the
    /// station that plays it.
    #[test]
    fn station_songs_are_its_own_responses_in_a_shared_topic() {
        let trdt = |sound: u32| [vec![0u8; 16], id(sound), vec![0; 4]].concat();
        let info = |raw: u32, quest: u32, sound: u32| rec(b"INFO", raw, 0, vec![(b"QSTI", id(quest)), (b"TRDT", trdt(sound))]);
        let hello = rec(b"DIAL", 0x126, 0, vec![(b"QSTI", id(0x901)), (b"QSTI", id(0x911))]);
        let source = crate::holotapes::tests::source_plugin(&[], &[(hello, vec![info(0x930, 0x901, 0xA00), info(0x931, 0x911, 0xA01), info(0x932, 0x901, 0xA02)])]);
        let order = SourceTopicOrder::new(&source, |raw| raw);
        let target = Plugin::from_records("FNV.esm", &["Fallout4.esm"], &[]).unwrap();
        let map = [0x126, 0xA00, 0xA01, 0xA02].map(|local| (("FalloutNV.esm".to_string(), local), ("FNV.esm".to_string(), local))).to_vec();
        let world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let songs = |quest: u32| -> Vec<u32> {
            order.phases(&world, quest, &[]).into_iter().map(|p| if let Phase::Song { sound, .. } = p { sound } else { panic!("{p:?} is not a song") }).collect()
        };
        assert_eq!(songs(0x901), [0x0100_0A00, 0x0100_0A02]);
        assert_eq!(songs(0x911), [0x0100_0A01]);
    }

    /// Radio New Vegas: the endgame story 0xB01 (beside an everyday one, 0xB02) links to the unconditioned Dam outcomes,
    /// which link to the outro; a song pick and the station's own playlist variable gate nothing.
    #[test]
    fn a_linked_topic_takes_the_conditions_of_the_responses_linking_to_it() {
        const QUEST: u32 = 0x0100_0901;
        let row = |function: u16, parameter: u32, flags: u8| {
            let mut ctda = vec![0u8; 32];
            ctda[0] = flags;
            ctda[8..10].copy_from_slice(&function.to_le_bytes());
            ctda[12..16].copy_from_slice(&parameter.to_le_bytes());
            ctda
        };
        let dial = |raw: u32| rec(b"DIAL", raw, 0, vec![(b"QSTI", id(0x901))]);
        let says = |raw: u32, next: &[u32]| rec(b"INFO", raw, 0, [vec![(b"QSTI", id(0x901))], next.iter().map(|t| (b"TCLT", id(*t))).collect()].concat());
        let (story, dam, outro, transition, called) = (0xA01, 0xA02, 0xA03, 0xA04, 0xA05);
        let source = crate::holotapes::tests::source_plugin(
            &[],
            &[
                (dial(RADIO_HELLO), vec![says(0xB00, &[story])]),
                (dial(story), vec![says(0xB01, &[dam, called]), says(0xB02, &[transition])]),
                (dial(dam), vec![says(0xB03, &[outro])]),
                (dial(outro), vec![says(0xB04, &[transition, RADIO_HELLO])]),
                (dial(transition), vec![says(0xB05, &[])]),
                (dial(called), vec![says(0xB06, &[])]),
            ],
        );
        let order = SourceTopicOrder::new(&source, |raw| raw);
        let story_state = row(GET_GLOBAL_VALUE, 0x0100_0C00, 0x60 | CONDITION_OR);
        let playlist = row(GET_VM_QUEST_VARIABLE, QUEST, 0);
        let target = Plugin::from_records(
            "FNV.esm",
            &["Fallout4.esm"],
            &[
                rec(b"INFO", 0x0100_0B00, 0, vec![]),
                rec(b"INFO", 0x0100_0B01, 0, vec![(b"CTDA", playlist.clone()), (b"CIS2", zstring("::n_var")), (b"CTDA", story_state)]),
                rec(b"INFO", 0x0100_0B02, 0, vec![(b"CTDA", row(GET_RANDOM_PERCENT, 0, 0))]),
                rec(b"INFO", 0x0100_0B03, 0, vec![(b"NAM1", zstring("Securitrons"))]),
                rec(b"INFO", 0x0100_0B04, 0, vec![(b"NAM1", zstring("Outro")), (b"CTDA", playlist.clone()), (b"INAM", id(0))]),
                rec(b"INFO", 0x0100_0B05, 0, vec![]),
                rec(b"INFO", 0x0100_0B06, 0, vec![]),
            ],
        )
        .unwrap();
        let map = (0xB00..=0xB06).map(|local| (("FalloutNV.esm".to_string(), local), ("FNV.esm".to_string(), local))).collect();
        let world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let station = Wired {
            quest: QUEST,
            source_quest: 0x901,
            source_id: String::new(),
            quest_eid: "RadioNewVegas".into(),
            activators: vec![],
            speakers: vec![],
            swap: None,
            loop_scene: 0,
        };

        let gated = order.gate_linked_topics(&world, &[station], &[called].into_iter().collect());
        assert_eq!(gated.iter().map(|r| r.form_id).collect::<Vec<_>>(), [0x0100_0B03, 0x0100_0B04], "not RadioHello, a topic an everyday story links to or one a script starts");
        let story_state = row(GET_GLOBAL_VALUE, 0x0100_0C00, 0x60);
        assert_eq!(all(&gated[0], b"CTDA"), [story_state.as_slice()]);
        assert_eq!(all(&gated[1], b"CTDA"), [story_state.as_slice(), &playlist], "the outro inherits the Dam story's gate and keeps its own rows");
        assert_eq!(gated[1].subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"NAM1", *b"CTDA", *b"CTDA", *b"INAM"]);
    }

    /// A stage act: no station quest names its activator. Two lines read in turn (the topic links to itself), then a song.
    #[test]
    fn a_speaker_no_station_quest_names_gets_a_station_of_its_own() {
        let speaks = |raw: u32, speaker: u32, next: u32, sound: u32| {
            rec(b"INFO", raw, 0, vec![(b"QSTI", id(0x901)), (b"TRDT", [vec![0u8; 16], id(sound), vec![0; 4]].concat()), (b"TCLT", id(next)), (b"CTDA", get_is_id(speaker, 28))])
        };
        let source = crate::holotapes::tests::source_plugin(
            &[
                rec(b"TACT", 0x900, TACT_NON_PIPBOY, vec![(b"EDID", zstring("StageAct"))]),
                rec(b"SOUN", 0xA00, 0, vec![]),
                rec(b"REFR", 0x911, 0, vec![(b"EDID", zstring("StageActREF")), (b"NAME", id(0x900))]),
                rec(b"ACTI", 0x970, 0, vec![(b"RNAM", id(0x900))]),
                rec(b"SCPT", 0x960, 0, vec![(b"SCTX", b"StageActREF.StartRadioConversation RadioHello".to_vec()), (b"SCRO", id(0x911)), (b"SCRO", id(RADIO_HELLO))]),
            ],
            &[
                (rec(b"DIAL", RADIO_HELLO, 0, vec![(b"EDID", zstring("RadioHello"))]), vec![speaks(0xB00, 0x900, RADIO_HELLO, 0), speaks(0xB01, 0x999, 0xB20, 0), speaks(0xB02, 0x900, 0xB10, 0)]),
                (rec(b"DIAL", 0xB10, 0, vec![]), vec![speaks(0xB03, 0x900, 0xB10, 0xA00)]),
            ],
        );
        let line = |raw: u32| rec(b"INFO", raw, 0, vec![(b"TRDA", vec![0; 24]), (b"NAM1", zstring("Hello")), (b"CTDA", get_is_id(0x0100_0900, 32))]);
        let target = Plugin::from_records(
            "FNV.esm",
            &["Fallout4.esm"],
            &[
                rec(b"TACT", 0x0100_0900, 0, vec![]),
                rec(b"REFR", 0x0100_0911, 0, vec![(b"NAME", id(0x0100_0900)), (b"XRDO", vec![0; 16])]),
                rec(b"ACTI", 0x0100_0970, 0, vec![]),
                line(0x0100_0B00),
                line(0x0100_0B01),
                line(0x0100_0B02),
                line(0x0100_0B03),
            ],
        )
        .unwrap();
        let map = [0x900, 0x911, 0x970, 0xA00, 0xB00, 0xB01, 0xB02, 0xB03].map(|local| (("FalloutNV.esm".to_string(), local), ("FNV.esm".to_string(), local))).to_vec();
        let mut world = World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() });
        let run = RunContext { source_game: "fnv", target_game: "fo4", ..Default::default() };
        let report = (WIRE_RADIO_STATIONS.build)(&run).unwrap().unwrap().run(&mut world);
        assert!(report.rules.iter().all(|r| r.warnings.is_empty()), "{:?}", report.rules);
        let output = world.into_output();

        let quest = by_editor_id(&output.added, "StageAct_RadioQuest");
        assert!(!output.placement.contains_key(&quest.form_id), "it goes to the QUST top group");
        let at = |form_id: u32| output.added.iter().position(|r| r.form_id == form_id).unwrap();
        assert!(output.placement.iter().filter(|(_, path)| **path == quest_children(quest.form_id)).all(|(child, _)| at(quest.form_id) < at(*child)));
        assert_eq!((quest.first(b"ALST").unwrap(), quest.first(b"ALFR").unwrap()), (RADIO_TRANSMITTER_ALIAS_ID.to_le_bytes().as_slice(), id(0x0100_0911).as_slice()));
        let frequency = f32::from_le_bytes(find(&output.changed, 0x0100_0911).first(b"XRDO").unwrap()[..4].try_into().unwrap());
        assert_eq!(frequency, 200.0, "off the Pip-Boy");
        assert_eq!(radr_of(find(&output.changed, 0x0100_0970)).1, frequency);

        let scene = by_editor_id(&output.added, "StageAct_Radio");
        assert_eq!((scene.first(b"PNAM").unwrap(), scene.has(b"LCEP")), (id(quest.form_id).as_slice(), false), "it ends with its last line");
        let shared: Vec<&[u8]> = all(scene, b"DATA").into_iter().filter(|topic| **topic != id(0)).map(|topic| {
            let said = output.added.iter().find(|r| r.sig == *b"INFO" && output.placement[&r.form_id].last().unwrap().label == topic).unwrap();
            said.first(b"DNAM").unwrap()
        }).collect();
        assert_eq!(shared, [id(0x0100_0B00), id(0x0100_0B02)], "its own lines in order, one phase each");
        assert_eq!(all(scene, b"HTID").last().unwrap(), &id(0x0100_0A00).as_slice(), "then the song");
    }

    #[test]
    fn refr_subrecords_insert_in_fo4_order() {
        let mut marker = rec(b"REFR", 1, 0, vec![(b"NAME", id(0)), (b"XESP", id(0)), (b"XLKR", id(1)), (b"INAM", id(0)), (b"DATA", id(0))]);
        insert_in_refr_order(&mut marker, *b"XRDO", id(2));
        insert_in_refr_order(&mut marker, *b"XLKR", id(3));
        let order: Vec<(Sig, Vec<u8>)> = marker.subs.iter().map(|s| (s.sig, s.data.clone())).collect();
        let expected: Vec<(Sig, Vec<u8>)> =
            [(*b"NAME", 0), (*b"XRDO", 2), (*b"XESP", 0), (*b"XLKR", 1), (*b"XLKR", 3), (*b"INAM", 0), (*b"DATA", 0)].map(|(s, v)| (s, id(v))).to_vec();
        assert_eq!(order, expected);
    }
}
