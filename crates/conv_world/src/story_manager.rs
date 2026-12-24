//! `emit_story_manager_subset` (FO76 / Starfield to FO4, after the translate phase). The translate map skips
//! SMEN/SMBN/SMQN; this stage carries a classified subset of the Story Manager graph so radio, dialogue
//! and gameplay quests keep their start routes.
//!
//! Each SMQN whose quests are translated and runtime safe is selected with its parent chain up to an event
//! root. FO4 event roots map onto Fallout4.esm; every other selected root becomes a keyword-gated branch
//! under FO4's Script Event root (a `B21_SMEvent_<event>` keyword per root), and B21_ToTheStars fires the
//! keywords of Starfield-only events. Decisions go out as report diagnostics (`kind\tmessage`), run
//! warnings as report warnings.

use conv_core::error::ConversionError;
use bytes::Bytes;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::mapper::NamedKey;
use conv_core::plugin::{Plugin, Rec, Sig, Sub};
use conv_core::world::{FormKey as WKey, World};
use conv_core::world_state::{StoryManagerRouteSeed, StoryManagerRouteSeedReport};
use conv_rules_fo76::translate::conditions::{
    FO4_GET_QUEST_COMPLETED, FO4_GET_QUEST_RUNNING, RUN_ON_SUBJECT, set_function, set_parameter_1, set_parameter_2,
    set_parameter_3, set_reference, set_run_on, story_manager_active_keyword, story_manager_completion_quest,
    story_manager_start_keyword,
};
use conv_rules_fo76::translate::fields::{self, Entry, V};
use conv_rules_fo76::translate::quest_vmad::qust_has_untranslatable_event_alias_for_source;
use conv_rules_fo76::translate::quests::{
    FO76_ONLY_QUST_EVENT_TYPES, Rq, qust_eid_is_dialogue_conversation, qust_uses_player_connect_autostart_fallback, storm_dialogue_location_event,
};
use conv_translate::driver::{Cand, Disposition, Hooks, Parts};
use conv_translate::emit::Emitter;
use conv_translate::maps::{PairMap, map_step, target::target_step};
use conv_translate::order::Normalized;
use conv_translate::rec::TRec;
use conv_translate::site::FormKey as K;
use conv_translate::world::{RunConfig, World as TWorld};
use esp_authoring_core::plugin_runtime::{ParsedSubrecord, compiled_schema_for_game, iter_referenced_form_ids_from_subrecords};
use rustc_hash::{FxHashMap, FxHashSet};

pub const FACTORY: RuleFactory = RuleFactory { name: NAME, build };
const NAME: &str = "emit_story_manager_subset";

const FO76: &str = "SeventySix.esm";
const SMEN: Sig = *b"SMEN";
const SMBN: Sig = *b"SMBN";
const SMQN: Sig = *b"SMQN";
const QUST: Sig = *b"QUST";
const KYWD: Sig = *b"KYWD";

const SCPT_EVENT_TYPE: u32 = fourcc(b"SCPT");
const FO4_SCRIPT_EVENT_ROOT_LOCAL: u32 = 0x029152;
const QUST_FLAG_START_GAME_ENABLED: u16 = 0x0001;
const QUST_FLAG_HAS_DIALOGUE_DATA: u16 = 0x8000;
const QUST_FLAG_UNIQUE_INSTANCE: u64 = 0x0001_0000;
const QUST_STAGE_FLAG_RUN_ON_START: u16 = 0x0002;
const BETTER_TOMORROW_CONTENT_MANAGER_LOCAL: u32 = 0x0073_99D6;
const BETTER_TOMORROW_CONTENT_MANAGER_EID: &str = "NPE_DQ_ContentManager";
const BETTER_TOMORROW_QUEST_LOCAL: u32 = 0x006F_D072;
const BETTER_TOMORROW_START_KEYWORD_LOCAL: u32 = 0x0072_C956;
const BETTER_TOMORROW_REGION_LOCAL: u32 = 0x0009_5004;
// These quests have exact single-player adapters for required FO76 event fills; any remaining stripped
// event aliases are optional in the converted record.
const SINGLE_PLAYER_EVENT_ALIAS_ADAPTED_QUESTS: [(u32, &str); 15] = [
    (0x007B_D0A8, "fishing_mq01_changelocation"),
    (0x0000_D783, "mtr06_physicalexam"),
    (0x002D_0F69, "en07_mq_fleeblast"),
    (0x002D_0F6A, "en07_mq_codehunt"),
    (0x003E_03AA, "msilopersonal"),
    (0x0056_BF31, "comp_quest_outtro_full_astronaut"),
    (0x0058_2172, "comp_quest_intro_lite_beggar"),
    (0x0058_2153, "comp_quest_intro_lite_hunter"),
    (0x0056_8CB2, "comp_quest_intro_lite_raiderpunk"),
    (0x0058_5BD2, "comp_quest_intro_lite_scavenger"),
    (0x0058_2173, "comp_quest_intro_lite_wanderer"),
    (0x0054_F1A4, "comp_rq_fetch"),
    (0x0056_FB76, "comp_rq_kill"),
    (0x0057_27AD, "comp_rq_rescue"),
    (0x0055_FD53, "comp_visitor"),
];
const BECKETT_SPECIFIC_ALIAS_QUESTS: [(u32, &str); 16] = [
    (0x0058_215B, "comp_rq_fetch_specificaliases_beckett_000_saddiary"),
    (0x0058_2164, "comp_rq_rescue_specificaliases_beckett_001_cultistsage"),
    (0x0058_2163, "comp_rq_fetch_specificaliases_beckett_002_key"),
    (0x0058_2160, "comp_rq_kill_specificaliases_beckett_003_bronx"),
    (0x0058_2167, "comp_rq_fetch_specificaliases_beckett_004_cave"),
    (0x0058_2165, "comp_rq_kill_specificaliases_beckett_005_blood"),
    (0x0058_215A, "comp_rq_rescue_specificaliases_beckett_006_pet"),
    (0x0058_215E, "comp_rq_kill_specificaliases_beckett_007_dj"),
    (0x0058_216A, "comp_rq_rescue_specificaliases_beckett_008_missnanny"),
    (0x0058_2168, "comp_rq_fetch_specificaliases_beckett_009_holotapes"),
    (0x0058_215F, "comp_rq_fetch_specificaliases_beckett_010_poisonedfood"),
    (0x0058_215D, "comp_rq_kill_specificaliases_beckett_011_eye"),
    (0x005A_272F, "comp_rq_kill_specificaliases_beckett_bloodeaglerandomloc"),
    (0x005A_2730, "comp_rq_kill_specificaliases_beckett_bloodeagledungeon"),
    (0x005A_272D, "comp_rq_fetch_specificaliases_legendaryarmor"),
    (0x005A_272E, "comp_rq_fetch_specificaliases_legendaryweapon"),
];
const LITE_ALLY_INTRO_NODE_LOCAL: u32 = 0x0058_56CB;
const LITE_ALLY_INTRO_BRANCH_LOCAL: u32 = 0x003F_53A3;
const LITE_ALLY_INTRO_PREVIOUS_LOCAL: u32 = 0x0056_F719;
const LITE_ALLY_INTRO_SHARED_EVENT_FLAGS: u32 = 0x0002_0000;
const LITE_ALLY_INTRO_ROUTES: [(u32, &str, u32, &str); 5] = [
    (0x0058_2172, "comp_quest_intro_lite_beggar", 0x0058_56CC, "comp_keyword_queststart_beggar"),
    (0x0058_2153, "comp_quest_intro_lite_hunter", 0x0058_5CCA, "comp_keyword_queststart_hunter"),
    (0x0056_8CB2, "comp_quest_intro_lite_raiderpunk", 0x0058_5D27, "comp_keyword_queststart_raiderpunk"),
    (0x0058_5BD2, "comp_quest_intro_lite_scavenger", 0x0058_5CD8, "comp_keyword_queststart_scavenger"),
    (0x0058_2173, "comp_quest_intro_lite_wanderer", 0x0058_5CBF, "comp_keyword_queststart_wanderer"),
];
const ALWAYS_ON_RADIO_STATION_QUESTS: [u32; 3] = [0x0019_48B4, 0x0039_9C29, 0x0063_3375];
const SKYLINE_BREADCRUMB_NODE_LOCAL: u32 = 0x0072_A2BE;
const SKYLINE_BREADCRUMB_START_KEYWORD_LOCAL: u32 = 0x0072_A0A0;
const SKYLINE_BREADCRUMB_ACTIVE_KEYWORD_LOCAL: u32 = 0x0069_3DA9;
const SKYLINE_BREADCRUMB_QUEST_LOCAL: u32 = 0x0072_A2A8;
const BURN_SQ01_RADIO_NODE_LOCAL: u32 = 0x007F_79E0;
const BURN_SQ01_RADIO_START_KEYWORD_LOCAL: u32 = 0x007F_79E1;
const BURN_SQ01_RADIO_QUEST_LOCAL: u32 = 0x007F_79AB;
const MQ_OVERSEER_NODE_LOCAL: u32 = 0x004E_4A13;
const MQ_OVERSEER_START_KEYWORD_LOCAL: u32 = 0x004E_49E5;
const MQ_OVERSEER_QUEST_LOCAL: u32 = 0x004E_49D9;
const OVERSEER_PERSONAL_NODE_LOCAL: u32 = 0x0012_6717;
const OVERSEER_PERSONAL_START_KEYWORD_LOCAL: u32 = 0x0012_F8A2;
const OVERSEER_PERSONAL_QUEST_LOCAL: u32 = 0x0026_AA34;
const TW007_COLD_CASE_NODE_LOCAL: u32 = 0x003D_B98B;
const TW007_COLD_CASE_BRANCH_LOCAL: u32 = 0x003D_B98A;
const TW007_COLD_CASE_START_KEYWORD_LOCAL: u32 = 0x003D_B988;
const TW007_COLD_CASE_QUEST_LOCAL: u32 = 0x002C_460C;
const TW007_COLD_CASE_COMPLETION_CONDITION: [u8; 32] = [
    0x00, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x59, 0x03, 0x65, 0x43, 0x0C, 0x46, 0x2C, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x52, 0x33, 0x00, 0x00,
];
const TW007_COLD_CASE_START_CONDITION: [u8; 32] = [
    0x00, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x80, 0x3F, 0x40, 0x02, 0x65, 0x43, 0x00, 0x00, 0x4B, 0x31, 0x88, 0xB9, 0x3D,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF,
];
const BURN_SQ01_RADIO_LCP_CONDITION: [u8; 32] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x3F, 0x4A, 0x00, 0x00, 0x00, 0x53, 0x21, 0x86, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF,
];
const BURN_OUTRO_P2_NODE_LOCAL: u32 = 0x0084_4F49;
const BURN_OUTRO_P2_START_KEYWORD_LOCAL: u32 = 0x0084_4F44;
const BURN_OUTRO_P2_ACTIVE_KEYWORD_LOCAL: u32 = 0x0084_4F45;
const BURN_OUTRO_P2_QUEST_LOCAL: u32 = 0x0083_8DB1;
const AC_SQ03_NODE_LOCAL: u32 = 0x0072_9CD0;
const AC_SQ04_NODE_LOCAL: u32 = 0x0073_99EC;
const AC_SQ05_NODE_LOCAL: u32 = 0x0074_84FC;
const AC_SQ05_BRANCH_LOCAL: u32 = 0x0072_9CCF;
const AC_SQ05_START_KEYWORD_LOCAL: u32 = 0x006F_CFC0;
const AC_SQ05_ACTIVE_KEYWORD_LOCAL: u32 = 0x006F_CFBF;
const AC_SQ05_QUEST_LOCAL: u32 = 0x006F_CF87;
const HOME_EXPANSION_RECONNECT_NODE_LOCAL: u32 = 0x005C_5E3B;
const HOME_EXPANSION_RECONNECT_PARENT_LOCAL: u32 = 0x0050_AA52;
const HOME_EXPANSION_QUEST_LOCAL: u32 = 0x005C_390B;

/// Story Manager event types (`SMEN.ENAM`) that exist in FO4, with FO4's root of each.
const FO4_SM_EVENT_ROOTS: [(u32, u32); 9] = [
    (fourcc(b"ADIA"), 0x021E65),
    (fourcc(b"CLOC"), 0x0238DB),
    (fourcc(b"HACK"), 0x1244D0),
    (fourcc(b"LCLD"), 0x05FD8C),
    (fourcc(b"LEVL"), 0x16556F),
    (fourcc(b"LOCK"), 0x0A51B5),
    (fourcc(b"REMP"), 0x07956B),
    (SCPT_EVENT_TYPE, FO4_SCRIPT_EVENT_ROOT_LOCAL),
    (fourcc(b"TMEE"), 0x02A68B),
];

const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let pair = if crate::fo76_to_fo4(run) {
        Some(Pair::FO76)
    } else if run.is_pair("starfield", "fo4") {
        Some(Pair::STARFIELD)
    } else {
        None
    };
    Ok(pair.map(|pair| Box::new(Rules(pair)) as Box<dyn RuleSet>))
}

#[derive(Clone, Copy)]
struct Pair {
    source_game: &'static str,
    /// (event type, Fallout4.esm root object id) per event whose root maps onto FO4's.
    roots: &'static [(u32, u32)],
    /// FO76: a KILL root has no proven FO4 route and fails the stage.
    kill_unproven: bool,
}

impl Pair {
    const FO76: Pair = Pair { source_game: "fo76", roots: &FO4_SM_EVENT_ROOTS, kill_unproven: true };
    const STARFIELD: Pair = Pair { source_game: "starfield", roots: STARFIELD_SM_EVENT_ROOTS, kill_unproven: false };

    fn is_fo4_event(&self, event_type: u32) -> bool {
        self.roots.iter().any(|(e, _)| *e == event_type)
    }

    fn fo4_event_root(&self, node: &Node) -> Option<u32> {
        if node.sig() != SMEN {
            return None;
        }
        let event = node.event_type()?;
        self.roots.iter().find_map(|(e, local)| (*e == event).then_some(*local))
    }
}

/// Every event Fallout4.esm has a root for (Starfield names them alike, `fo4_starfield::STORY_EVENTS`).
const STARFIELD_SM_EVENT_ROOTS: &[(u32, u32)] = &[
    (fourcc(b"ADCR"), 0x245FD3),
    (fourcc(b"ADIA"), 0x021E65),
    (fourcc(b"AHEL"), 0x175B78),
    (fourcc(b"AIPL"), 0x0792FE),
    (fourcc(b"AOBJ"), 0x043F0D),
    (fourcc(b"ASSU"), 0x245FCF),
    (fourcc(b"CLOC"), 0x0238DB),
    (fourcc(b"HACK"), 0x1244D0),
    (fourcc(b"IRON"), 0x1256F0),
    (fourcc(b"KILL"), 0x034A37),
    (fourcc(b"LCLD"), 0x05FD8C),
    (fourcc(b"LEVL"), 0x16556F),
    (fourcc(b"LOCK"), 0x0A51B5),
    (fourcc(b"OAAT"), 0x038602),
    (fourcc(b"REMP"), 0x07956B),
    (SCPT_EVENT_TYPE, FO4_SCRIPT_EVENT_ROOT_LOCAL),
    (fourcc(b"TMEE"), 0x02A68B),
];

struct Rules(Pair);

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut out = Out::default();
        let result = Stage::new(world, self.0).and_then(|mut stage| stage.run(world, &mut out));
        let mut report = Report::default();
        report.changed(NAME, out.quests_changed as usize);
        report.added(NAME, out.added as usize);
        report.deleted(NAME, out.skipped as usize);
        for warning in out.warnings {
            report.warn(NAME, warning);
        }
        for (kind, message) in out.decisions {
            report.diagnostic(NAME, format!("{kind}\t{message}"));
        }
        report.message(
            NAME,
            format!(
                "selected={} skipped={} added={} quests_changed={} vanilla_remapped={} deferred={} failed={}",
                out.selected, out.skipped, out.added, out.quests_changed, out.vanilla_remapped, out.deferred, out.failed
            ),
        );
        if let Err(e) = result {
            report.fail(NAME, e.to_string());
        }
        report
    }
}

#[derive(Default)]
struct Out {
    selected: u32,
    skipped: u32,
    added: u32,
    quests_changed: u32,
    vanilla_remapped: u32,
    deferred: u32,
    failed: u32,
    warnings: Vec<String>,
    decisions: Vec<(String, String)>,
}

impl Out {
    fn decide(&mut self, kind: &str, message: String) {
        self.decisions.push((kind.to_string(), message));
    }
}

#[derive(Clone)]
struct Node {
    head: TRec,
    eid: Option<String>,
    f: Vec<Entry>,
}

impl Node {
    fn of(c: &mut Cand, eid: Option<String>) -> Self {
        let f = fields::take(c);
        Node { head: c.rec.clone(), eid, f }
    }

    fn sig(&self) -> Sig {
        self.head.sig
    }

    fn key(&self) -> K {
        self.head.key
    }

    fn eid_lower(&self) -> Option<String> {
        self.eid.as_deref().map(str::to_ascii_lowercase)
    }

    fn cand(&self) -> Cand {
        let mut c = Cand::new(self.key(), self.head.clone(), Vec::new());
        fields::put(&mut c, self.f.clone());
        c
    }

    fn fk(&self, sig: &Sig) -> Option<K> {
        self.f.iter().find(|e| e.sig == *sig).and_then(|e| first_fk(e, self.key().plugin)).filter(|k| k.local != 0)
    }

    fn parent(&self) -> Option<K> {
        self.fk(b"PNAM")
    }

    fn quests(&self) -> Vec<K> {
        self.f.iter().filter(|e| e.is(b"NNAM")).filter_map(|e| first_fk(e, self.key().plugin)).filter(|k| k.local != 0).collect()
    }

    fn u32_of(&self, sig: &Sig) -> Option<u32> {
        self.f.iter().find(|e| e.sig == *sig).and_then(Entry::u32)
    }

    fn event_type(&self) -> Option<u32> {
        self.u32_of(b"ENAM")
    }

    fn conditions(&self) -> Vec<&Entry> {
        self.f.iter().filter(|e| e.is(b"CTDA") || e.is(b"CTDT")).collect()
    }

    fn is(&self, sig: Sig, plugin: &str, local: u32, names: &conv_translate::site::PluginNames) -> bool {
        self.sig() == sig && names.name(self.key().plugin) == plugin && self.key().local == local
    }
}

/// A FormKey, else a raw FormID (Uint/Int, or the first 4 bytes) in `plugin`.
fn first_fk(e: &Entry, plugin: u16) -> Option<K> {
    let raw = |raw: u32| K { plugin, local: raw & 0x00FF_FFFF };
    match e.v() {
        V::Fk(k) => Some(k),
        V::Uint(v) => u32::try_from(v).ok().map(raw),
        V::Int(v) => u32::try_from(v).ok().map(raw),
        V::Bytes(b) if b.len() >= 4 => Some(raw(u32::from_le_bytes(b[..4].try_into().unwrap()))),
        _ => e.sites.iter().find_map(|(_, s)| match s {
            conv_translate::site::SiteKind::FormRef(k) => Some(*k),
            _ => None,
        }),
    }
}

fn all_fks(e: &Entry, plugin: u16) -> Vec<K> {
    let raw = |raw: u32| K { plugin, local: raw & 0x00FF_FFFF };
    match e.v() {
        V::Fk(k) => vec![k],
        V::Uint(v) => u32::try_from(v).ok().map(raw).into_iter().collect(),
        V::Int(v) => u32::try_from(v).ok().map(raw).into_iter().collect(),
        V::Bytes(b) => {
            b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).filter(|r| *r != 0).map(raw).collect()
        }
        _ => e
            .sites
            .iter()
            .filter_map(|(_, s)| match s {
                conv_translate::site::SiteKind::FormRef(k) => Some(*k),
                _ => None,
            })
            .collect(),
    }
}

fn start_keyword(e: &Entry) -> Option<u32> {
    e.raw().and_then(story_manager_start_keyword)
}

fn active_keyword(e: &Entry) -> Option<u32> {
    e.raw().and_then(story_manager_active_keyword)
}

fn completion_quest(e: &Entry) -> Option<u32> {
    e.raw().and_then(story_manager_completion_quest)
}

fn lite_ally_shared_or_start_keyword(e: &Entry) -> Option<u32> {
    let b = e.raw()?;
    if b.first() != Some(&0x01) {
        return None;
    }
    let mut normalized = b.to_vec();
    normalized[0] = 0;
    story_manager_start_keyword(&normalized)
}

fn normalize_quest_condition(b: &mut [u8]) {
    set_parameter_2(b, 0);
    set_run_on(b, RUN_ON_SUBJECT);
    set_reference(b, 0);
    set_parameter_3(b, u32::MAX);
}

fn lower_active_keyword_condition(e: &mut Entry, quest: u32) -> bool {
    if active_keyword(e).is_none() {
        return false;
    }
    let Some(b) = e.raw_mut() else { return false };
    set_function(b, FO4_GET_QUEST_RUNNING);
    set_parameter_1(b, quest);
    normalize_quest_condition(b);
    true
}

fn lower_completion_condition(e: &mut Entry) -> bool {
    if completion_quest(e).is_none() {
        return false;
    }
    let Some(b) = e.raw_mut() else { return false };
    set_function(b, FO4_GET_QUEST_COMPLETED);
    normalize_quest_condition(b);
    true
}

fn sync_condition_count(f: &mut [Entry]) {
    for i in 0..f.len() {
        if !f[i].is(b"CITC") {
            continue;
        }
        let mut count = 0u32;
        for e in &f[i + 1..] {
            match &e.sig {
                b"CTDA" | b"CTDT" => count += 1,
                b"CIS1" | b"CIS2" => {}
                _ => break,
            }
        }
        f[i].write_u32(count);
    }
}

fn script_event_keyword_condition(keyword_raw: u32) -> [u8; 32] {
    let mut condition = [
        0x00, 0x04, 0xD5, 0xDC, 0x00, 0x00, 0x80, 0x3F, 0x40, 0x02, 0x11, 0xDB, 0x00, 0x00, 0x4B, 0x31, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF,
    ];
    condition[16..20].copy_from_slice(&keyword_raw.to_le_bytes());
    condition
}

fn event_type_name(event_type: u32) -> String {
    String::from_utf8_lossy(&event_type.to_le_bytes()).into_owned()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeywordRole {
    Start,
    Active,
}

fn keyword_role(keyword: &Node) -> Option<KeywordRole> {
    let editor_id = keyword.eid_lower()?;
    let compact = editor_id.replace(['_', '-', ' '], "");
    let has_role_token = |expected| editor_id.split(['_', '-', ' ']).any(|token| token == expected);
    if compact.contains("startkeyword")
        || has_role_token("queststart")
        || compact.ends_with("startquestkeyword")
        || compact == "workshopvertibirdgrenadekw"
    {
        Some(KeywordRole::Start)
    } else if compact.contains("activekeyword") || has_role_token("questactive") {
        Some(KeywordRole::Active)
    } else {
        None
    }
}

/// The first `DATA` (u64 when 20+ bytes, u32 when 16+) or `DNAM` (u16).
fn quest_flags(quest: &Node) -> Option<u64> {
    let e = quest.f.iter().find(|e| e.is(b"DATA") || e.is(b"DNAM"))?;
    match e.v() {
        V::Bytes(b) if e.is(b"DATA") && b.len() >= 20 => Some(u64::from_le_bytes(b[..8].try_into().unwrap())),
        V::Bytes(b) if e.is(b"DATA") && b.len() >= 16 => Some(u64::from(u32::from_le_bytes(b[..4].try_into().unwrap()))),
        V::Bytes(b) if b.len() >= 2 => Some(u64::from(u16::from_le_bytes([b[0], b[1]]))),
        V::Uint(v) => Some(v),
        V::Int(v) => u64::try_from(v).ok(),
        V::Float(v) if v.is_finite() => {
            let r = v.round();
            (0.0..=u64::MAX as f32).contains(&r).then_some(r as u64)
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuestKind {
    Radio,
    Dialogue,
    Generic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SkipReason {
    MissingQuest,
    QuestNotTranslated,
    MissingQuestRecord,
    UnsupportedQuest,
    MissingParent,
    UnsupportedParent,
    ParentCycle,
    MissingEventRoot,
}

impl SkipReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::MissingQuest => "missing_quest",
            Self::QuestNotTranslated => "quest_not_translated",
            Self::MissingQuestRecord => "missing_quest_record",
            Self::UnsupportedQuest => "unsupported_quest",
            Self::MissingParent => "missing_parent",
            Self::UnsupportedParent => "unsupported_parent",
            Self::ParentCycle => "parent_cycle",
            Self::MissingEventRoot => "missing_event_root",
        }
    }
}

#[derive(Default)]
struct Graph {
    nodes: FxHashMap<K, Node>,
    quests: FxHashMap<K, Node>,
    event_metadata_quests: FxHashMap<K, Node>,
    keywords: FxHashMap<K, Node>,
    condition_diagnostics: Vec<(K, String)>,
}

impl Graph {
    fn smqn_keys_sorted(&self) -> Vec<K> {
        let mut keys: Vec<K> = self.nodes.iter().filter(|(_, n)| n.sig() == SMQN).map(|(k, _)| *k).collect();
        keys.sort_by_key(|k| k.local);
        keys
    }

    /// The SMBN/SMEN ancestors of `child`, ending at its event root.
    fn parent_chain(&self, child: &Node) -> Result<Vec<K>, SkipReason> {
        let mut chain = Vec::new();
        let Some(mut current) = child.parent() else { return Err(SkipReason::MissingParent) };
        let mut seen = FxHashSet::default();
        while current.local != 0 {
            if !seen.insert(current) {
                return Err(SkipReason::ParentCycle);
            }
            let Some(record) = self.nodes.get(&current) else { return Err(SkipReason::MissingParent) };
            if record.sig() == SMEN {
                // Its PNAM may point to an inherited base-game root outside the source graph.
                chain.push(current);
                return Ok(chain);
            }
            if record.sig() != SMBN {
                return Err(SkipReason::UnsupportedParent);
            }
            chain.push(current);
            match record.parent() {
                Some(parent) => current = parent,
                None => break,
            }
        }
        Err(SkipReason::MissingEventRoot)
    }

    fn has_scpt_root(&self, node: &Node) -> bool {
        self.parent_chain(node).ok().and_then(|chain| chain.last().and_then(|root| self.nodes.get(root))).and_then(Node::event_type)
            == Some(SCPT_EVENT_TYPE)
    }
}

#[derive(Default)]
struct Selection {
    ordered_nodes: Vec<K>,
    selected_nodes: FxHashSet<K>,
    selected_quests_by_node: FxHashMap<K, FxHashSet<K>>,
    selected_event_roots_by_quest: FxHashMap<K, FxHashSet<K>>,
    fallback_dialogue_quests: Vec<K>,
    skipped: Vec<(K, SkipReason)>,
}

/// Run-wide inputs: the translate lane's world, passes and hooks, and the encoder.
struct Stage {
    tw: TWorld,
    parts: Parts,
    hooks: Hooks,
    emitter: Emitter,
    fallout4: u16,
    output: u16,
    pair: Pair,
}

impl Stage {
    fn new(world: &World<'_>, pair: Pair) -> Result<Self, ConversionError> {
        let source = world.source.clone().ok_or(ConversionError::InvalidData("emit_story_manager_subset needs the source plugin".into()))?;
        let config = RunConfig {
            source_game: pair.source_game.into(),
            target_game: "fo4".into(),
            output_plugin: world.target.name.clone(),
            target_localized: world.target.is_localized(),
        };
        let localized = source.is_localized();
        let tw = TWorld::new(config, source, localized, FxHashMap::default(), Vec::new(), world.masters.clone())?;
        let parts = Parts::new(&tw)?;
        let mut hooks = if pair.source_game == "starfield" { conv_rules_starfield::translate::hooks(&tw) } else { conv_rules_fo76::translate::hooks(&tw) };
        hooks.map = Some(map_step(PairMap::for_pair(pair.source_game, "fo4")?));
        hooks.target.push(target_step());
        let emitter = Emitter::new("fo4", &world.target.masters, None);
        let fallout4 = tw.names.get("Fallout4.esm").expect("World::new interns Fallout4.esm");
        let output = tw.names.get(&world.target.name).expect("World::new interns the output");
        Ok(Stage { tw, parts, hooks, emitter, fallout4, output, pair })
    }

    /// The run world's key for a translate-lane key (every name it holds is a world plugin).
    fn wkey(&self, world: &World<'_>, k: K) -> Option<WKey> {
        world.plugin_id(self.tw.names.name(k.plugin)).map(|plugin| WKey { plugin, local: k.local })
    }

    fn tkey(&self, world: &World<'_>, k: WKey) -> Option<K> {
        self.tw.names.get(world.name(k)).map(|plugin| K { plugin, local: k.local })
    }

    fn mapped(&self, world: &World<'_>, k: K) -> Option<K> {
        self.wkey(world, k).and_then(|w| world.map_source(w)).and_then(|t| self.tkey(world, t))
    }

    fn named(&self, k: K) -> NamedKey {
        (self.tw.names.name(k.plugin).to_string(), k.local)
    }

    fn render(&self, k: K) -> String {
        self.tw.names.render(k)
    }

    fn decode(&self, rec: &Rec) -> Node {
        let d = self.parts.decoder.decode(&self.tw, rec);
        let key = self.tw.source_key(rec.form_id).unwrap_or(K { plugin: 0, local: 0 });
        let mut c = Cand::new(key, d.trec, d.kinds);
        Node::of(&mut c, d.eid)
    }

    fn read(&self, k: K, sig: Sig) -> Result<Option<Node>, ConversionError> {
        let source = &self.tw.source;
        if !self.tw.names.name(k.plugin).eq_ignore_ascii_case(&source.name) {
            return Err(ConversionError::InvalidData("record outside the source plugin".into()));
        }
        let rec = source.read((source.own_index() << 24) | k.local).ok_or(ConversionError::Missing("record missing".into()))?;
        Ok((rec.sig == sig).then(|| self.decode(&rec)))
    }

    fn run(&mut self, world: &mut World<'_>, out: &mut Out) -> Result<(), ConversionError> {
        let mut graph = self.load_graph(world, out);
        let translated: FxHashSet<K> = graph.quests.keys().filter(|k| self.mapped(world, **k).is_some()).copied().collect();
        let selection = self.classify(&graph, &translated, out);
        out.selected = selection.selected_nodes.len() as u32;
        out.skipped = selection.skipped.len() as u32;

        let mut unproven: Vec<(K, u32)> = selection
            .selected_nodes
            .iter()
            .filter_map(|k| {
                let node = graph.nodes.get(k)?;
                let event = node.event_type()?;
                (self.pair.kill_unproven && node.sig() == SMEN && event == fourcc(b"KILL")).then_some((*k, event))
            })
            .collect();
        unproven.sort_by_key(|(k, _)| k.local);
        if !unproven.is_empty() {
            let roots: Vec<String> = unproven.iter().map(|(k, e)| format!("{:06X}:{}", k.local, event_type_name(*e))).collect();
            return Err(ConversionError::Unsupported(format!("story_manager_event_unsupported_no_fo4_root:{}", roots.join(","))));
        }

        let bridges = self.prepare_event_bridges(world, &selection, &graph, out)?;
        self.map_event_roots(world, &selection, &graph);
        for k in &selection.ordered_nodes {
            if let (Some(node), Some(w)) = (graph.nodes.get(k), self.wkey(world, *k)) {
                world.try_allocate_or_resolve(w, node.eid_lower().as_deref(), node.sig())?;
            }
        }
        self.sync_mapper(world);
        let emitted = self.translate_nodes(world, &selection, &bridges, &graph, out);

        let owned = quests_requiring_autostart_clear(&selection, &emitted, &graph);
        for quest in &owned {
            if self.clear_autostart(world, *quest, out)? {
                out.quests_changed += 1;
            }
        }
        let owned: FxHashSet<K> = owned.into_iter().collect();
        out.quests_changed += self.restore_passive_dialogue_controllers(world, &owned, out)?;
        for quest in selection.fallback_dialogue_quests.clone() {
            if self.rewrite_quest(world, quest, "story_manager_quest_autostart", out, force_autostart)? {
                out.quests_changed += 1;
            }
        }
        let (rewrites, unresolved) = plan_quest_events(&selection, &graph, &bridges, &emitted, &self.tw.names, self.pair);
        for (quest, events) in unresolved {
            let names: Vec<String> = events.iter().map(|e| event_type_name(*e)).collect();
            out.decide("story_manager_quest_event_unresolved", format!("{:06X}:final_events={}", quest.local, names.join(",")));
        }
        for (quest, event) in rewrites {
            if self.rewrite_quest_event(world, quest, event, out)? {
                out.quests_changed += 1;
            }
        }
        let routes = self.route_seed(world, &graph, &selection, &emitted, &bridges);
        world.state.story_manager_routes = Some(routes);
        out.added += bridges.len() as u32;
        // Graph mutations end here; the normalized conditions live on in the route seed only.
        graph.nodes.clear();
        Ok(())
    }

    fn load_graph(&self, world: &World<'_>, out: &mut Out) -> Graph {
        let source = self.tw.source.clone();
        let mut graph = Graph::default();
        for sig in [SMEN, SMBN, SMQN] {
            for &raw in source.form_ids(&sig) {
                if let Some(rec) = source.read(raw) {
                    let node = self.decode(&rec);
                    graph.nodes.insert(node.key(), node);
                }
            }
        }
        if let Some(node) = self.better_tomorrow_node(&source) {
            graph.nodes.insert(node.key(), node);
        }

        let mut referenced: Vec<K> = graph.nodes.values().filter(|n| n.sig() == SMQN).flat_map(Node::quests).collect();
        referenced.sort_by_key(|k| k.local);
        referenced.dedup();
        for k in &referenced {
            match self.read(*k, QUST) {
                Ok(Some(quest)) => {
                    graph.quests.insert(*k, quest);
                }
                Ok(None) => {}
                Err(e) => out.warnings.push(format!("story_manager_quest_read:{:06X}:{e}", k.local)),
            }
        }
        let referenced: FxHashSet<K> = referenced.into_iter().collect();
        for &raw in source.form_ids(&QUST) {
            let Some(k) = self.tw.source_key(raw) else { continue };
            if referenced.contains(&k) || self.mapped(world, k).is_none() {
                continue;
            }
            if let Some(rec) = source.read(raw) {
                let quest = self.decode(&rec);
                if !quest_event_metadata_fields(&quest).is_empty() {
                    graph.event_metadata_quests.insert(k, quest);
                }
            }
        }

        let mut keywords = Vec::new();
        for node in graph.nodes.values().filter(|n| n.sig() == SMQN) {
            let lite = self.has_lite_ally_intro_identity(node);
            for e in &node.f {
                let raw = start_keyword(e).or_else(|| lite.then(|| lite_ally_shared_or_start_keyword(e)).flatten()).or_else(|| active_keyword(e));
                if let Some(raw) = raw {
                    keywords.push(K { plugin: node.key().plugin, local: raw & 0x00FF_FFFF });
                }
            }
        }
        keywords.sort_by_key(|k| k.local);
        keywords.dedup();
        for k in keywords {
            match self.read(k, KYWD) {
                Ok(Some(keyword)) => {
                    graph.keywords.insert(k, keyword);
                }
                Ok(None) => {}
                Err(e) => out.warnings.push(format!("story_manager_keyword_read:{:06X}:{e}", k.local)),
            }
        }

        let diagnostics = self.normalize_start_conditions(&mut graph);
        for (node, message) in &diagnostics {
            out.warnings.push(format!("story_manager_condition:{:06X}:{message}", node.local));
        }
        graph.condition_diagnostics = diagnostics;
        graph
    }

    /// FO76's Better Tomorrow quest starts from its content manager (DCGF), not a node. An SMQN under the
    /// Script Event root, gated on its start keyword, carries it, only for the exact source contract.
    fn better_tomorrow_node(&self, source: &Plugin) -> Option<Node> {
        let raw = source.form_ids(b"DCGF").iter().copied().find(|raw| {
            raw & 0x00FF_FFFF == BETTER_TOMORROW_CONTENT_MANAGER_LOCAL
                && self.tw.source_key(*raw).is_some_and(|k| self.tw.names.name(k.plugin).eq_ignore_ascii_case(FO76))
        })?;
        let manager = self.decode(&source.read(raw)?);
        let field_fk = |sig: &Sig| manager.f.iter().find(|e| e.sig == *sig).and_then(|e| first_fk(e, manager.key().plugin));
        if manager.eid.as_deref().is_none_or(|eid| !eid.eq_ignore_ascii_case(BETTER_TOMORROW_CONTENT_MANAGER_EID))
            || field_fk(b"DCGQ")?.local != BETTER_TOMORROW_QUEST_LOCAL
            || field_fk(b"DCGL")?.local != BETTER_TOMORROW_REGION_LOCAL
        {
            return None;
        }
        let plugin = manager.key().plugin;
        let mut head = manager.head.clone();
        head.sig = SMQN;
        head.flags = 0;
        head.version_control = 0;
        head.form_version = 0;
        head.version2 = 0;
        head.warnings.clear();
        let f = vec![
            Entry::fk(b"PNAM", K { plugin, local: FO4_SCRIPT_EVENT_ROOT_LOCAL }),
            Entry::uint(b"CITC", 1),
            Entry::bytes(b"CTDA", &script_event_keyword_condition(BETTER_TOMORROW_START_KEYWORD_LOCAL)),
            Entry::uint(b"DNAM", 0),
            Entry::uint(b"XNAM", 0),
            Entry::uint(b"QNAM", 1),
            Entry::fk(b"NNAM", K { plugin, local: BETTER_TOMORROW_QUEST_LOCAL }),
        ];
        Some(Node { head, eid: Some("NPE_DQ01_BetterTomorrow_QuestNode".into()), f })
    }

    fn has_lite_ally_intro_identity(&self, node: &Node) -> bool {
        node.is(SMQN, FO76, LITE_ALLY_INTRO_NODE_LOCAL, &self.tw.names) && node.eid_lower().as_deref() == Some("comp_lite_intro_questnodes")
    }

    /// Lowers each qualified SMQN's active-keyword gates (to `GetQuestRunning` of the quest the gate stands
    /// for) and completion gates; the diagnostics name every node left unqualified.
    fn normalize_start_conditions(&self, graph: &mut Graph) -> Vec<(K, String)> {
        let alias_keyword_quests = alias_keyword_quests(graph);
        let mut diagnostics = Vec::new();
        for node_k in graph.smqn_keys_sorted() {
            let node = &graph.nodes[&node_k];
            if !graph.has_scpt_root(node) {
                continue;
            }
            let lite = self.has_lite_ally_intro_identity(node);
            let plugin = node.key().plugin;
            let raw_key = |raw: u32| K { plugin, local: raw & 0x00FF_FFFF };
            let start_keywords: Vec<K> = node
                .f
                .iter()
                .filter_map(|e| start_keyword(e).or_else(|| lite.then(|| lite_ally_shared_or_start_keyword(e)).flatten()).map(raw_key))
                .collect();
            if start_keywords.is_empty() {
                continue;
            }
            let rows = node.conditions();
            let lone_start = |kw: K| rows.len() == 1 && start_keyword(rows[0]).is_some_and(|raw| raw_key(raw) == kw);
            let untyped_start = start_keywords.len() == 1 && lone_start(start_keywords[0]);
            let valid: Vec<K> = start_keywords
                .iter()
                .filter(|k| {
                    graph.keywords.get(k).is_some_and(|kw| match keyword_role(kw) {
                        Some(KeywordRole::Start) => true,
                        Some(KeywordRole::Active) => false,
                        // A lone gate is an unambiguous start selector even when its legacy EditorID
                        // lacks the usual role suffix.
                        None => untyped_start,
                    })
                })
                .copied()
                .collect();
            if start_keywords.len() != 1 || valid.len() != 1 {
                if self.exact_lite_ally_shared_start(graph, node_k, &valid, &rows) {
                    continue;
                }
                diagnostics.push((
                    node_k,
                    format!("quest_start_unqualified:start_keywords={} valid_start_keywords={}", start_keywords.len(), valid.len()),
                ));
                continue;
            }
            let start = valid[0];

            let mut active_gates = Vec::new();
            let mut unresolved_roles = false;
            for (index, e) in node.f.iter().enumerate() {
                let Some(raw) = active_keyword(e) else { continue };
                let keyword = raw_key(raw);
                match graph.keywords.get(&keyword).and_then(keyword_role) {
                    Some(KeywordRole::Active) => active_gates.push((index, keyword)),
                    Some(KeywordRole::Start) => {}
                    None if graph.keywords.contains_key(&keyword) => {}
                    None => {
                        unresolved_roles = true;
                        diagnostics.push((node_k, format!("active_keyword_role_unresolved:{:06X}", keyword.local)));
                    }
                }
            }
            if unresolved_roles {
                continue;
            }
            if active_gates.is_empty() {
                if self.exact_tw007_cold_case_start(graph, node_k, start, &rows) || self.exact_overseer_start(graph, node_k, start, &rows) {
                    let node = graph.nodes.get_mut(&node_k).expect("node listed above");
                    let changed = node.f.iter_mut().fold(false, |changed, e| lower_completion_condition(e) || changed);
                    if changed {
                        sync_condition_count(&mut node.f);
                    }
                    continue;
                }
                if lone_start(start) || self.exact_burn_sq01_radio_start(graph, node_k, start, &rows) {
                    continue;
                }
                diagnostics.push((node_k, "quest_start_unqualified:no_active_keyword_role".into()));
                continue;
            }
            let nnam_quests: FxHashSet<K> = node.quests().into_iter().collect();
            let completion_quests: FxHashSet<K> =
                node.f.iter().filter_map(|e| completion_quest(e).map(raw_key)).filter(|q| nnam_quests.contains(q)).collect();
            let unique_self_quest = (completion_quests.len() == 1).then(|| completion_quests.iter().next().copied()).flatten();
            let unresolved_gates = active_gates.iter().filter(|(_, k)| !alias_keyword_quests.contains_key(k)).count();
            let mut gate_quests = FxHashMap::default();
            let mut unsafe_gate = false;
            for (index, keyword) in active_gates {
                let alias_quests = alias_keyword_quests.get(&keyword);
                let bounded = self
                    .exact_skyline_breadcrumb_relation(graph, node_k, start, keyword, &nnam_quests)
                    .or_else(|| self.exact_burn_outro_p2_relation(graph, node_k, start, keyword, &nnam_quests))
                    .or_else(|| self.exact_ac_sq05_relation(graph, node_k, start, keyword, &nnam_quests));
                let quest = match alias_quests.map(FxHashSet::len) {
                    Some(1) => alias_quests.and_then(|q| q.iter().next().copied()),
                    Some(count) => {
                        unsafe_gate = true;
                        diagnostics.push((node_k, format!("active_keyword_ambiguous:{:06X}:quest_count={count}", keyword.local)));
                        None
                    }
                    None if unresolved_gates == 1 => unique_self_quest.or(bounded),
                    None => bounded,
                };
                if let Some(quest) = quest {
                    gate_quests.insert(index, quest);
                } else if alias_quests.is_none() {
                    unsafe_gate = true;
                    diagnostics.push((node_k, format!("active_keyword_unmapped:{:06X}", keyword.local)));
                }
            }
            if unsafe_gate || gate_quests.is_empty() {
                diagnostics.push((node_k, "quest_start_unqualified:no_unique_quest_relation".into()));
                continue;
            }
            let node = graph.nodes.get_mut(&node_k).expect("node listed above");
            let mut changed = false;
            for (index, e) in node.f.iter_mut().enumerate() {
                if let Some(quest) = gate_quests.get(&index) {
                    changed |= lower_active_keyword_condition(e, quest.local);
                }
                changed |= lower_completion_condition(e);
            }
            if changed {
                sync_condition_count(&mut node.f);
            }
        }
        diagnostics
    }

    fn eid_is(&self, graph_map: &FxHashMap<K, Node>, k: K, eid: &str) -> bool {
        graph_map.get(&k).is_some_and(|n| n.eid_lower().as_deref() == Some(eid))
    }

    fn exact_lite_ally_shared_start(&self, graph: &Graph, node_k: K, start_keywords: &[K], rows: &[&Entry]) -> bool {
        if self.tw.names.name(node_k.plugin) != FO76
            || node_k.local != LITE_ALLY_INTRO_NODE_LOCAL
            || start_keywords.len() != LITE_ALLY_INTRO_ROUTES.len()
            || rows.len() != LITE_ALLY_INTRO_ROUTES.len()
        {
            return false;
        }
        let at = |local| K { plugin: node_k.plugin, local };
        let (branch_k, previous_k, root_k) = (at(LITE_ALLY_INTRO_BRANCH_LOCAL), at(LITE_ALLY_INTRO_PREVIOUS_LOCAL), at(FO4_SCRIPT_EVENT_ROOT_LOCAL));
        let (Some(node), Some(branch), Some(root)) = (graph.nodes.get(&node_k), graph.nodes.get(&branch_k), graph.nodes.get(&root_k)) else {
            return false;
        };
        if node.sig() != SMQN
            || node.eid_lower().as_deref() != Some("comp_lite_intro_questnodes")
            || node.parent() != Some(branch_k)
            || node.fk(b"SNAM") != Some(previous_k)
            || node.u32_of(b"DNAM") != Some(LITE_ALLY_INTRO_SHARED_EVENT_FLAGS)
            || node.u32_of(b"XNAM") != Some(0)
            || node.u32_of(b"QNAM") != Some(LITE_ALLY_INTRO_ROUTES.len() as u32)
            || branch.sig() != SMBN
            || branch.eid_lower().as_deref() != Some("comp_quests_branch")
            || branch.parent() != Some(root_k)
            || !branch.conditions().is_empty()
            || root.sig() != SMEN
            || root.event_type() != Some(SCPT_EVENT_TYPE)
        {
            return false;
        }
        let expected: Vec<K> = LITE_ALLY_INTRO_ROUTES.iter().map(|(q, ..)| at(*q)).collect();
        if node.quests() != expected {
            return false;
        }
        LITE_ALLY_INTRO_ROUTES.iter().enumerate().all(|(index, (quest_local, quest_eid, keyword_local, keyword_eid))| {
            let (quest_k, keyword_k) = (at(*quest_local), at(*keyword_local));
            let (Some(quest), Some(keyword)) = (graph.quests.get(&quest_k), graph.keywords.get(&keyword_k)) else { return false };
            let condition_keyword =
                rows.get(index).and_then(|e| start_keyword(e).or_else(|| lite_ally_shared_or_start_keyword(e))).map(|raw| at(raw & 0x00FF_FFFF));
            start_keywords.get(index) == Some(&keyword_k)
                && condition_keyword == Some(keyword_k)
                && quest.eid_lower().as_deref() == Some(*quest_eid)
                && quest.event_type() == Some(SCPT_EVENT_TYPE)
                && keyword.eid_lower().as_deref() == Some(*keyword_eid)
                && keyword_role(keyword) == Some(KeywordRole::Start)
        })
    }

    fn exact_lite_ally_intro_node(&self, graph: &Graph, node_k: K) -> bool {
        let Some(node) = graph.nodes.get(&node_k) else { return false };
        let start_keywords: Vec<K> = node
            .f
            .iter()
            .filter_map(|e| start_keyword(e).or_else(|| lite_ally_shared_or_start_keyword(e)))
            .map(|raw| K { plugin: node_k.plugin, local: raw & 0x00FF_FFFF })
            .collect();
        self.exact_lite_ally_shared_start(graph, node_k, &start_keywords, &node.conditions())
    }

    fn exact_burn_sq01_radio_start(&self, graph: &Graph, node_k: K, start: K, rows: &[&Entry]) -> bool {
        let at = |local| K { plugin: node_k.plugin, local };
        if self.tw.names.name(node_k.plugin) != FO76
            || node_k.local != BURN_SQ01_RADIO_NODE_LOCAL
            || start != at(BURN_SQ01_RADIO_START_KEYWORD_LOCAL)
            || rows.len() != 2
        {
            return false;
        }
        let quest_k = at(BURN_SQ01_RADIO_QUEST_LOCAL);
        let (Some(node), Some(_), Some(quest)) = (graph.nodes.get(&node_k), graph.keywords.get(&start), graph.quests.get(&quest_k)) else {
            return false;
        };
        rows.iter().any(|e| e.raw() == Some(&BURN_SQ01_RADIO_LCP_CONDITION[..]))
            && node.quests() == vec![quest_k]
            && node.sig() == SMQN
            && node.eid_lower().as_deref() == Some("burn_sq01_radio_questnode")
            && self.eid_is(&graph.keywords, start, "burn_sq01_radio_queststartkeyword")
            && quest.sig() == QUST
            && quest.eid_lower().as_deref() == Some("burn_sq01_radio")
    }

    fn exact_overseer_start(&self, graph: &Graph, node_k: K, start: K, rows: &[&Entry]) -> bool {
        let (quest_local, start_local, node_eid, quest_eid, start_eid) = match node_k.local {
            MQ_OVERSEER_NODE_LOCAL => {
                (MQ_OVERSEER_QUEST_LOCAL, MQ_OVERSEER_START_KEYWORD_LOCAL, "mqoverseernode", "mq_overseer", "mq_overseer_queststartkeyword")
            }
            OVERSEER_PERSONAL_NODE_LOCAL => (
                OVERSEER_PERSONAL_QUEST_LOCAL,
                OVERSEER_PERSONAL_START_KEYWORD_LOCAL,
                "overseerpersonalnode",
                "overseerpersonal",
                "overseerpersonal_queststartkeyword",
            ),
            _ => return false,
        };
        let at = |local| K { plugin: node_k.plugin, local };
        if self.tw.names.name(node_k.plugin) != FO76 || start != at(start_local) || rows.len() != 2 {
            return false;
        }
        let quest_k = at(quest_local);
        let (Some(node), Some(quest), Some(keyword)) = (graph.nodes.get(&node_k), graph.quests.get(&quest_k), graph.keywords.get(&start)) else {
            return false;
        };
        let completions = rows.iter().filter(|e| completion_quest(e) == Some(quest_local)).count();
        let starts = rows.iter().filter(|e| start_keyword(e) == Some(start_local)).count();
        node.sig() == SMQN
            && node.quests() == vec![quest_k]
            && node.eid_lower().as_deref() == Some(node_eid)
            && quest.sig() == QUST
            && quest.eid_lower().as_deref() == Some(quest_eid)
            && keyword.sig() == KYWD
            && keyword.eid_lower().as_deref() == Some(start_eid)
            && completions == 1
            && starts == 1
    }

    fn exact_tw007_cold_case_start(&self, graph: &Graph, node_k: K, start: K, rows: &[&Entry]) -> bool {
        let at = |local| K { plugin: node_k.plugin, local };
        if self.tw.names.name(node_k.plugin) != FO76
            || node_k.local != TW007_COLD_CASE_NODE_LOCAL
            || start != at(TW007_COLD_CASE_START_KEYWORD_LOCAL)
            || rows.len() != 2
        {
            return false;
        }
        let quest_k = at(TW007_COLD_CASE_QUEST_LOCAL);
        let (Some(node), Some(quest), Some(keyword)) = (graph.nodes.get(&node_k), graph.quests.get(&quest_k), graph.keywords.get(&start)) else {
            return false;
        };
        let count = |row: &[u8; 32]| rows.iter().filter(|e| e.raw() == Some(&row[..])).count();
        node.sig() == SMQN
            && node.fk(b"PNAM") == Some(at(TW007_COLD_CASE_BRANCH_LOCAL))
            && node.quests() == vec![quest_k]
            && node.eid_lower().as_deref() == Some("tw007_coldcase_questnode")
            && quest.sig() == QUST
            && quest.eid_lower().as_deref() == Some("tw007_coldcase")
            && keyword.sig() == KYWD
            && keyword.eid_lower().as_deref() == Some("tw007_queststartkeyword")
            && count(&TW007_COLD_CASE_COMPLETION_CONDITION) == 1
            && count(&TW007_COLD_CASE_START_CONDITION) == 1
    }

    #[allow(clippy::too_many_arguments)]
    fn exact_active_relation(
        &self,
        graph: &Graph,
        (node_k, start, active): (K, K, K),
        (node_local, start_local, active_local, quest_local): (u32, u32, u32, u32),
        eids: [&str; 4],
        node_quests: &FxHashSet<K>,
    ) -> Option<K> {
        let at = |local| K { plugin: node_k.plugin, local };
        if self.tw.names.name(node_k.plugin) != FO76 || node_k.local != node_local || start != at(start_local) || active != at(active_local) {
            return None;
        }
        let quest_k = at(quest_local);
        if !node_quests.contains(&quest_k) {
            return None;
        }
        let node = graph.nodes.get(&node_k)?;
        let quest = graph.quests.get(&quest_k)?;
        graph.keywords.get(&start)?;
        graph.keywords.get(&active)?;
        (node.sig() == SMQN
            && node.eid_lower().as_deref() == Some(eids[0])
            && self.eid_is(&graph.keywords, start, eids[1])
            && self.eid_is(&graph.keywords, active, eids[2])
            && quest.sig() == QUST
            && quest.eid_lower().as_deref() == Some(eids[3]))
        .then_some(quest_k)
    }

    fn exact_skyline_breadcrumb_relation(&self, graph: &Graph, node_k: K, start: K, active: K, quests: &FxHashSet<K>) -> Option<K> {
        self.exact_active_relation(
            graph,
            (node_k, start, active),
            (SKYLINE_BREADCRUMB_NODE_LOCAL, SKYLINE_BREADCRUMB_START_KEYWORD_LOCAL, SKYLINE_BREADCRUMB_ACTIVE_KEYWORD_LOCAL, SKYLINE_BREADCRUMB_QUEST_LOCAL),
            ["storm_mq01_breadcrumb_questnode", "storm_mq01_breadcrumb_startkeyword", "storm_mq00_breadcrumb_activekeyword", "storm_mq01_breadcrumb"],
            quests,
        )
    }

    fn exact_burn_outro_p2_relation(&self, graph: &Graph, node_k: K, start: K, active: K, quests: &FxHashSet<K>) -> Option<K> {
        self.exact_active_relation(
            graph,
            (node_k, start, active),
            (BURN_OUTRO_P2_NODE_LOCAL, BURN_OUTRO_P2_START_KEYWORD_LOCAL, BURN_OUTRO_P2_ACTIVE_KEYWORD_LOCAL, BURN_OUTRO_P2_QUEST_LOCAL),
            ["burn_sq02_outrop2_questnode", "burn_sq02_outrop2_queststartkeyword", "burn_sq02_outrop2_questactivekeyword", "burn_sq02_outrop2"],
            quests,
        )
    }

    fn exact_ac_sq05_relation(&self, graph: &Graph, node_k: K, start: K, active: K, quests: &FxHashSet<K>) -> Option<K> {
        let at = |local| K { plugin: node_k.plugin, local };
        if quests.len() != 1 {
            return None;
        }
        let node = graph.nodes.get(&node_k)?;
        if node.parent() != Some(at(AC_SQ05_BRANCH_LOCAL)) || node.fk(b"SNAM") != Some(at(AC_SQ04_NODE_LOCAL)) {
            return None;
        }
        self.exact_active_relation(
            graph,
            (node_k, start, active),
            (AC_SQ05_NODE_LOCAL, AC_SQ05_START_KEYWORD_LOCAL, AC_SQ05_ACTIVE_KEYWORD_LOCAL, AC_SQ05_QUEST_LOCAL),
            ["ac_sq05_regent_questnote", "ac_sq05_regent_startkeyword", "ac_sq05_regent_questactivekeyword", "ac_sq05_regent"],
            quests,
        )
    }

    /// `None` when the quest must not run from a node.
    fn classify_quest(&self, quest: &Node) -> Option<QuestKind> {
        let c = quest.cand();
        // FO4 has no native PCON event producer. This one-stage connector is safe to run at game load
        // because its Papyrus fragment restores the source level gate and forwards the real quest's
        // Story Manager keyword.
        if qust_uses_player_connect_autostart_fallback(&self.tw, &c) {
            return None;
        }
        let eid = quest.eid_lower();
        // Never make a source event path runnable when its alias fill uses an event type FO4 cannot
        // resolve. Compatible event fills survive translation.
        let test_or_dev = eid.as_deref().is_some_and(|e| e.starts_with("test") || e.starts_with("zz"));
        let q = Rq::of(&self.tw, &c);
        if let Some(event) = storm_dialogue_location_event(&q, &quest.f) {
            // Validate every remaining fill. These owners must wait for Location1 and cannot
            // join the dialogue autostart fallback for non-native event roots.
            let mut fields = quest.f.clone();
            fields[event].write_u32(SCPT_EVENT_TYPE);
            return (!qust_has_untranslatable_event_alias_for_source(&q, &fields)).then_some(QuestKind::Generic);
        }
        let adapted = self.tw.names.name(quest.key().plugin) == FO76
            && eid.as_deref().is_some_and(|e| {
                SINGLE_PLAYER_EVENT_ALIAS_ADAPTED_QUESTS.iter().chain(&BECKETT_SPECIFIC_ALIAS_QUESTS).any(|(l, x)| quest.key().local == *l && e == *x)
            });
        let untranslatable = match self.pair.source_game {
            "starfield" => starfield_event_alias_untranslatable(&quest.f, self.pair),
            _ => qust_has_untranslatable_event_alias_for_source(&q, &quest.f) && !adapted,
        };
        if test_or_dev || untranslatable {
            return None;
        }
        if eid.as_deref().is_some_and(|e| e.contains("radio")) {
            return Some(QuestKind::Radio);
        }
        if quest_flags(quest).is_some_and(|f| f & u64::from(QUST_FLAG_HAS_DIALOGUE_DATA) != 0) && qust_eid_is_dialogue_conversation(&c) {
            return Some(QuestKind::Dialogue);
        }
        // Generic gameplay quests stay in the graph for later events but never join the force-autostart list.
        Some(QuestKind::Generic)
    }

    fn classify(&self, graph: &Graph, translated: &FxHashSet<K>, out: &mut Out) -> Selection {
        let mut selection = Selection::default();
        let skip = |selection: &mut Selection, out: &mut Out, k: K, reason: SkipReason, message: String| {
            selection.skipped.push((k, reason));
            out.decide("story_manager_skipped", format!("{:06X}:{}:{message}", k.local, reason.as_str()));
        };
        for smqn_k in graph.smqn_keys_sorted() {
            let smqn = &graph.nodes[&smqn_k];
            let quests = smqn.quests();
            let at = |local| K { plugin: smqn_k.plugin, local };
            // FO76 reconnects restore this server quest; FO4 would expose it before the player uses the
            // poster or reaches the claim-center start trigger.
            if smqn_k.local == HOME_EXPANSION_RECONNECT_NODE_LOCAL
                && self.tw.names.name(smqn_k.plugin) == FO76
                && smqn.eid_lower().as_deref() == Some("shels01_onconnectnode")
                && smqn.parent() == Some(at(HOME_EXPANSION_RECONNECT_PARENT_LOCAL))
                && quests == [at(HOME_EXPANSION_QUEST_LOCAL)]
                && graph.quests.get(&quests[0]).and_then(Node::eid_lower).as_deref() == Some("shels01_openhouse")
            {
                skip(
                    &mut selection,
                    out,
                    smqn_k,
                    SkipReason::UnsupportedQuest,
                    "Home Expansion starts through its poster or claim-center keyword, not reconnect".into(),
                );
                continue;
            }
            if quests.is_empty() {
                skip(&mut selection, out, smqn_k, SkipReason::MissingQuest, "SMQN has no NNAM quest".into());
                continue;
            }
            let exact_lite = self.exact_lite_ally_intro_node(graph, smqn_k);
            if smqn.is(SMQN, FO76, LITE_ALLY_INTRO_NODE_LOCAL, &self.tw.names) && !exact_lite {
                skip(
                    &mut selection,
                    out,
                    smqn_k,
                    SkipReason::UnsupportedQuest,
                    "lite ally shared start relation does not match its exact source contract".into(),
                );
                continue;
            }
            if exact_lite
                && !quests.iter().all(|q| translated.contains(q) && graph.quests.get(q).is_some_and(|quest| self.classify_quest(quest).is_some()))
            {
                skip(
                    &mut selection,
                    out,
                    smqn_k,
                    SkipReason::QuestNotTranslated,
                    "lite ally shared start relation requires all five exact quests".into(),
                );
                continue;
            }
            let mut selected_quests = Vec::new();
            let mut first_rejection = None;
            for quest_k in quests {
                let rejected = if !translated.contains(&quest_k) {
                    Some((SkipReason::QuestNotTranslated, format!("quest {:06X} is not translated", quest_k.local)))
                } else if let Some(quest) = graph.quests.get(&quest_k) {
                    match self.classify_quest(quest) {
                        Some(kind) => {
                            selected_quests.push((quest_k, kind));
                            None
                        }
                        None => Some((SkipReason::UnsupportedQuest, format!("quest {:06X} is not runtime safe", quest_k.local))),
                    }
                } else {
                    Some((SkipReason::MissingQuestRecord, format!("quest {:06X} could not be read", quest_k.local)))
                };
                if first_rejection.is_none() {
                    first_rejection = rejected;
                }
            }
            if selected_quests.is_empty() {
                let (reason, message) = first_rejection.unwrap_or((SkipReason::MissingQuest, "SMQN has no usable NNAM quest".into()));
                skip(&mut selection, out, smqn_k, reason, message);
                continue;
            }
            let chain = match graph.parent_chain(smqn) {
                Ok(chain) => chain,
                Err(reason) => {
                    skip(&mut selection, out, smqn_k, reason, format!("unsafe parent chain: {}", reason.as_str()));
                    continue;
                }
            };
            let event_root = *chain.last().expect("a safe parent chain ends at an event root");
            let root_uses_fo4_event = graph.nodes.get(&event_root).and_then(Node::event_type).is_some_and(|e| self.pair.is_fo4_event(e));
            for k in chain.iter().rev().copied().chain(std::iter::once(smqn_k)) {
                if selection.selected_nodes.insert(k) {
                    selection.ordered_nodes.push(k);
                }
            }
            let mut ids = Vec::with_capacity(selected_quests.len());
            for (quest_k, kind) in selected_quests {
                selection.selected_quests_by_node.entry(smqn_k).or_default().insert(quest_k);
                selection.selected_event_roots_by_quest.entry(quest_k).or_default().insert(event_root);
                ids.push(format!("{:06X}:{kind:?}", quest_k.local));
                let unique = graph.quests.get(&quest_k).and_then(quest_flags).is_some_and(|f| f & QUST_FLAG_UNIQUE_INSTANCE != 0);
                if kind == QuestKind::Dialogue
                    && !root_uses_fo4_event
                    && !unique
                    && !selection.fallback_dialogue_quests.contains(&quest_k)
                {
                    selection.fallback_dialogue_quests.push(quest_k);
                }
            }
            out.decide("story_manager_selected", format!("{:06X}:selected SMQN {:06X} quests={}", smqn_k.local, smqn_k.local, ids.join(",")));
        }
        selection
    }

    /// Selected roots of an event FO4 lacks become keyword-gated branches under FO4's Script Event root:
    /// the keyword takes the root's object id in the output, the branch a keyed id (`SMBN.event_bridge|source root`).
    fn prepare_event_bridges(&self, world: &mut World<'_>, selection: &Selection, graph: &Graph, out: &mut Out) -> Result<FxHashMap<K, u32>, ConversionError> {
        let mut roots: Vec<(K, u32)> = selection
            .selected_nodes
            .iter()
            .filter_map(|k| {
                let node = graph.nodes.get(k)?;
                let event = node.event_type()?;
                (node.sig() == SMEN && !self.pair.is_fo4_event(event)).then_some((*k, event))
            })
            .collect();
        roots.sort_by_key(|(k, _)| k.local);
        let mut bridges = FxHashMap::default();
        if roots.is_empty() {
            return Ok(bridges);
        }
        if let Some((root, target)) = roots.iter().find_map(|(k, _)| Some((*k, self.mapped(world, *k)?))) {
            return Err(ConversionError::InvalidData(format!("story_manager_event_bridge_mapping_exists:{:06X}->{:06X}", root.local, target.local)));
        }
        world.reserve(roots.iter().map(|(k, _)| k.local));
        let mut allocations = Vec::new();
        for (root, event) in &roots {
            let root_w = self.wkey(world, *root).ok_or(ConversionError::InvalidData("event root outside the run's plugins".into()))?;
            let key = conv_core::converter_ids::ConverterKey::new("SMBN.event_bridge", conv_core::converter_ids::form(world.name(root_w), root_w.local));
            let branch = world.allocate_keyed(root_w, &key)?;
            allocations.push((*root, *event, branch));
        }
        let output = world.plugin_id(&world.target.name.clone()).expect("the output is interned");
        for (root, event, branch) in allocations {
            let keyword = WKey { plugin: output, local: root.local };
            let keyword_raw = world.target_raw(keyword).expect("the output has a FormID index");
            let event_name = event_type_name(event);
            let mut edid = format!("B21_SMEvent_{event_name}").into_bytes();
            edid.push(0);
            let rec = Rec { sig: KYWD, form_id: keyword_raw, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"EDID", data: edid }] };
            world.try_add(rec).map_err(|e| ConversionError::context(format!("story_manager_event_keyword_add:{:06X}:{e}", root.local), e))?;
            out.decide("story_manager_event_bridge", format!("{:06X}:{event_name}:keyword={:06X}:branch={:06X}", root.local, keyword.local, branch.local));
            bridges.insert(root, keyword_raw);
        }
        Ok(bridges)
    }

    fn map_event_roots(&self, world: &mut World<'_>, selection: &Selection, graph: &Graph) {
        let Some(fallout4) = world.target.masters.iter().find(|m| m.eq_ignore_ascii_case("Fallout4.esm")).cloned() else { return };
        let fallout4 = world.plugin_id(&fallout4).expect("target masters are interned");
        let root = WKey { plugin: fallout4, local: FO4_SCRIPT_EVENT_ROOT_LOCAL };
        world.add_mapping(root, root);
        let mut roots: Vec<(K, u32)> =
            selection.selected_nodes.iter().filter_map(|k| Some((*k, self.pair.fo4_event_root(graph.nodes.get(k)?)?))).collect();
        roots.sort_by_key(|(k, _)| k.local);
        for (k, local) in roots {
            if let Some(w) = self.wkey(world, k) {
                world.add_mapping(w, WKey { plugin: fallout4, local });
            }
        }
    }

    /// The translate lane's hooks read the run's mappings: hand them the source and master keys.
    fn sync_mapper(&mut self, world: &World<'_>) {
        let mut map = FxHashMap::default();
        for (s, t) in world.mappings() {
            if let (Some(s), Some(t)) = (self.tkey(world, s), self.tkey(world, t)) {
                map.insert(s, t);
            }
        }
        self.tw.mapper = map;
    }

    /// Each selected node with its unselected quests and previous node dropped (and a bridged root
    /// lowered), through the translate lane's passes.
    fn translate_nodes(&mut self, world: &mut World<'_>, selection: &Selection, bridges: &FxHashMap<K, u32>, graph: &Graph, out: &mut Out) -> FxHashSet<K> {
        let mut emitted = FxHashSet::default();
        let masters: FxHashSet<u16> = world.target.masters.iter().filter_map(|m| self.tw.names.get(m)).collect();
        for k in &selection.ordered_nodes {
            let Some(mut node) = graph.nodes.get(k).cloned() else { continue };
            let source_sig = node.sig();
            let plugin = node.key().plugin;
            if let Some(allowed) = selection.selected_quests_by_node.get(k) {
                node.f.retain(|e| !e.is(b"NNAM") || first_fk(e, plugin).is_some_and(|q| allowed.contains(&q)));
            }
            self.sanitize_previous_node(&mut node, &selection.selected_nodes);
            if let Some(keyword_raw) = bridges.get(k) {
                lower_incompatible_event_root(&mut node, K { plugin: self.fallout4, local: FO4_SCRIPT_EVENT_ROOT_LOCAL }, *keyword_raw, self.pair);
            }
            let mut c = node.cand();
            c.source_sig = source_sig;
            c.seen = true;
            match self.translate(world, &mut c, &masters, out) {
                Some(Disposition::Translated) => {
                    emitted.insert(*k);
                    out.added += 1;
                }
                Some(Disposition::VanillaRemapped) => {
                    emitted.insert(*k);
                    out.vanilla_remapped += 1;
                }
                Some(Disposition::Deferred) => out.deferred += 1,
                Some(Disposition::Failed) => out.failed += 1,
                _ => {}
            }
        }
        emitted
    }

    fn translate(&mut self, world: &mut World<'_>, c: &mut Cand, masters: &FxHashSet<u16>, out: &mut Out) -> Option<Disposition> {
        let tw = &self.tw;
        let finish = |c: &mut Cand, out: &mut Out| {
            out.warnings.append(&mut c.warnings);
            for d in c.decisions.drain(..) {
                out.decide(d.kind, d.message);
            }
            Some(c.disposition)
        };
        for hook in &self.hooks.pre {
            let o = hook(tw, c);
            if !c.apply(o) {
                return finish(c, out);
            }
        }
        c.ignore_skip = true;
        let map = self.hooks.map.as_ref().expect("the map slot is set");
        let o = map(tw, c);
        if !c.apply(o) {
            return finish(c, out);
        }
        if tw.target_defs.rec(&c.rec.sig).is_none() {
            c.warnings.push(format!("story_manager_unsupported_target_record:{}", String::from_utf8_lossy(&c.rec.sig)));
            c.disposition = Disposition::Dropped;
            return finish(c, out);
        }
        let source_w = self.wkey(world, c.source)?;
        let editor_id = conv_translate::driver::collision::editor_id(&c.rec).map(|e| e.to_ascii_lowercase());
        let target_w = world.allocate_or_resolve(source_w, editor_id.as_deref(), c.rec.sig);
        let target = self.tkey(world, target_w)?;
        c.rec.key = target;
        let mut unresolved: Vec<K> = Vec::new();
        c.rec.map_form_refs(|key| match tw.mapper.get(&key) {
            Some(t) => *t,
            None => {
                unresolved.push(key);
                key
            }
        });
        if masters.contains(&target.plugin) {
            c.disposition = Disposition::VanillaRemapped;
            return finish(c, out);
        }
        for hook in self.hooks.post.iter().chain(&self.hooks.target) {
            let o = hook(tw, c);
            if !c.apply(o) {
                return finish(c, out);
            }
        }
        if let Some(class_a) = &self.parts.class_a {
            let report = class_a.apply(&c.source_sig, &mut c.rec, &mut c.kinds);
            c.decisions.extend(report.decisions.into_iter().map(|message| conv_translate::world::Decision { kind: "class_a_normalize", message }));
            c.warnings.extend(report.warnings.iter().map(ToString::to_string));
        }
        if let Normalized::Drop(_) = self.parts.kernel.normalize(Some(&c.source_sig), &mut c.rec, &mut c.kinds) {
            c.disposition = Disposition::Dropped;
            return finish(c, out);
        }
        let rec = self.emitter.emit(&tw.target_defs, &tw.source_defs, &self.parts.tflags, &tw.names, &c.source_sig, &c.rec, &c.kinds);
        if let Err(e) = world.try_add(rec) {
            c.warnings.push(format!("story_manager_write_error:{e}"));
            c.disposition = Disposition::Failed;
            return finish(c, out);
        }
        let mut refs: Vec<NamedKey> = unresolved.into_iter().filter(|k| k.local != 0).map(|k| self.named(k)).collect();
        refs.sort_unstable();
        refs.dedup();
        let owner = self.named(target);
        world.state.emitted_unresolved_refs.extend(refs.into_iter().map(|r| (r, owner.clone(), c.rec.sig)));
        finish(c, out)
    }

    /// An unselected previous node is nulled; AC_SQ05's exact chain re-links to AC_SQ03 when SQ04 is gone.
    fn sanitize_previous_node(&self, node: &mut Node, selected: &FxHashSet<K>) {
        let surviving = self.exact_ac_sq05_surviving_previous(node, selected);
        let plugin = node.key().plugin;
        for e in node.f.iter_mut().filter(|e| e.is(b"SNAM")) {
            if let Some(previous) = first_fk(e, plugin)
                && previous.local != 0
                && !selected.contains(&previous)
            {
                *e = match surviving {
                    Some(replacement) => Entry::fk(b"SNAM", replacement),
                    None => Entry::bytes(b"SNAM", &[0; 4]),
                };
            }
        }
    }

    fn exact_ac_sq05_surviving_previous(&self, node: &Node, selected: &FxHashSet<K>) -> Option<K> {
        let at = |local| K { plugin: node.key().plugin, local };
        if !node.is(SMQN, FO76, AC_SQ05_NODE_LOCAL, &self.tw.names)
            || node.eid_lower().as_deref() != Some("ac_sq05_regent_questnote")
            || node.fk(b"PNAM") != Some(at(AC_SQ05_BRANCH_LOCAL))
            || node.fk(b"SNAM") != Some(at(AC_SQ04_NODE_LOCAL))
            || node.quests() != [at(AC_SQ05_QUEST_LOCAL)]
            || !selected.contains(&node.key())
        {
            return None;
        }
        let predecessor = at(AC_SQ03_NODE_LOCAL);
        selected.contains(&predecessor).then_some(predecessor)
    }

    /// The output's own record of a source quest, through the mapper; `None` (after a decision or warning)
    /// when it is not translated or not in the output.
    fn target_quest(&self, world: &World<'_>, quest: K, skipped_kind: &str, out: &mut Out) -> Option<(WKey, Rec)> {
        let Some(target) = self.wkey(world, quest).and_then(|w| world.map_source(w)) else {
            out.decide(skipped_kind, format!("{:06X}:quest_not_translated", quest.local));
            return None;
        };
        match world.target_raw(target).and_then(|raw| world.target_record(raw)) {
            Some(rec) => Some((target, rec)),
            None => {
                out.warnings.push(format!("story_manager_target_quest_read:{:06X}:record missing", target.local));
                None
            }
        }
    }

    fn commit(&self, world: &mut World<'_>, rec: Rec) -> Result<(), ConversionError> {
        let rec = world.encode_target_record(rec)?;
        world.commit(vec![rec]);
        Ok(())
    }

    fn clear_autostart(&self, world: &mut World<'_>, quest: K, out: &mut Out) -> Result<bool, ConversionError> {
        let Some((target, mut rec)) = self.target_quest(world, quest, "story_manager_quest_start_disabled_skipped", out) else { return Ok(false) };
        let cleared = rec.sig == QUST
            && rec.subs.iter_mut().find(|s| s.sig == *b"DNAM").is_some_and(|s| {
                if s.data.len() < 2 {
                    return false;
                }
                let old = u16::from_le_bytes([s.data[0], s.data[1]]);
                let flags = old & !QUST_FLAG_START_GAME_ENABLED;
                s.data[..2].copy_from_slice(&flags.to_le_bytes());
                old != flags
            });
        if !cleared {
            return Ok(false);
        }
        self.commit(world, rec).map_err(|e| ConversionError::context(format!("story_manager_quest_start_disable_replace:{e}"), e))?;
        out.decide("story_manager_quest_start_disabled", format!("{:06X}->{:06X}", quest.local, target.local));
        Ok(true)
    }

    fn rewrite_quest(&self, world: &mut World<'_>, quest: K, kind: &str, out: &mut Out, edit: fn(&mut Rec) -> bool) -> Result<bool, ConversionError> {
        let Some((target, mut rec)) = self.target_quest(world, quest, &format!("{kind}_skipped"), out) else { return Ok(false) };
        if !edit(&mut rec) {
            return Ok(false);
        }
        self.commit(world, rec).map_err(|e| ConversionError::context(format!("story_manager_quest_replace:{e}"), e))?;
        out.decide(kind, format!("{:06X}->{:06X}", quest.local, target.local));
        Ok(true)
    }

    fn rewrite_quest_event(&self, world: &mut World<'_>, quest: K, event: u32, out: &mut Out) -> Result<bool, ConversionError> {
        let Some((target, mut rec)) = self.target_quest(world, quest, "story_manager_quest_event_rewrite_skipped", out) else { return Ok(false) };
        if !set_quest_event_type(&mut rec, event) {
            return Ok(false);
        }
        self.commit(world, rec).map_err(|e| ConversionError::context(format!("story_manager_quest_event_replace:{e}"), e))?;
        out.decide("story_manager_quest_event_rewritten", format!("{:06X}->{:06X}:{}", quest.local, target.local, event_type_name(event)));
        Ok(true)
    }

    /// FO4 starts a passive dialogue controller (a start-game-enabled unique dialogue quest with a
    /// run-on-start stage and a script, referenced by an NPC) at game load: restore its autostart unless
    /// an emitted node owns its start.
    fn restore_passive_dialogue_controllers(&self, world: &mut World<'_>, owned: &FxHashSet<K>, out: &mut Out) -> Result<u32, ConversionError> {
        let source = self.tw.source.clone();
        let candidates: Vec<K> = source
            .form_ids(&QUST)
            .iter()
            .filter_map(|&raw| {
                let quest = self.decode(&source.read(raw)?);
                is_passive_dialogue_controller(&quest).then_some(quest.key())
            })
            .collect();
        if candidates.is_empty() {
            return Ok(0);
        }
        let npc_quests = npc_referenced_quest_local_ids(&source, self.pair.source_game)?;
        let mut changed = 0;
        for quest in candidates.into_iter().filter(|k| npc_quests.contains(&k.local)) {
            if owned.contains(&quest) {
                out.decide("passive_dialogue_controller_story_manager_owned", format!("{:06X}:autostart_not_restored", quest.local));
                continue;
            }
            if self.rewrite_quest(world, quest, "quest_startup_passive_controller", out, force_autostart)? {
                changed += 1;
            }
        }
        Ok(changed)
    }

    /// One route per translated SMQN quest, plus mapped quests with event metadata and no node, each with what
    /// the stage made of it.
    fn route_seed(&self, world: &World<'_>, graph: &Graph, selection: &Selection, emitted: &FxHashSet<K>, bridges: &FxHashMap<K, u32>) -> StoryManagerRouteSeedReport {
        let mut report = StoryManagerRouteSeedReport::empty(self.pair.source_game, "fo4");
        let mut keys: FxHashSet<K> = graph.nodes.keys().chain(graph.quests.keys()).chain(graph.event_metadata_quests.keys()).copied().collect();
        keys.extend(graph.nodes.values().filter(|n| n.sig() == SMQN).flat_map(Node::quests));
        let mut targets = FxHashMap::default();
        let mut mapping = FxHashMap::default();
        for k in keys {
            let Some(t) = self.mapped(world, k) else { continue };
            mapping.insert(k, t);
            if let Some(view) = self.target_view(world, t) {
                targets.insert(t, view);
            }
        }
        let ctx = RouteCtx { stage: self, graph, selection, mapping: &mapping, targets: &targets, emitted, bridges };
        let mut nodes: Vec<&Node> = graph.nodes.values().filter(|n| n.sig() == SMQN).collect();
        nodes.sort_by_key(|n| self.render(n.key()));
        for node in nodes {
            for quest in node.quests() {
                if mapping.contains_key(&quest) {
                    report.routes.push(ctx.route(quest, Some(node.key()), graph.quests.get(&quest)));
                }
            }
        }
        let mut orphans: Vec<(&K, &Node)> = graph.event_metadata_quests.iter().collect();
        orphans.sort_by_key(|(k, _)| self.render(**k));
        for (k, quest) in orphans {
            if mapping.contains_key(k) {
                report.routes.push(ctx.route(*k, None, Some(quest)));
            }
        }
        report.routes.sort_by(|a, b| {
            (&a.source_quest, &a.source_node, &a.source_root_event, &a.route_id).cmp(&(&b.source_quest, &b.source_node, &b.source_root_event, &b.route_id))
        });
        report
    }

    fn target_view(&self, world: &World<'_>, t: K) -> Option<TargetView> {
        let w = self.wkey(world, t)?;
        let (plugin_masters, own) = if world.is_target_plugin(w) {
            (world.target.masters.clone(), world.target.name.clone())
        } else {
            let master = world.masters.iter().find(|m| m.name.eq_ignore_ascii_case(world.name(w)))?;
            (master.masters.clone(), master.name.clone())
        };
        let rec = world.record(w)?;
        let parent = rec.first(b"PNAM").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap())).filter(|raw| raw & 0x00FF_FFFF != 0).and_then(|raw| {
            let name = plugin_masters.get((raw >> 24) as usize).unwrap_or(&own);
            self.tw.names.get(name).map(|plugin| K { plugin, local: raw & 0x00FF_FFFF })
        });
        let event = rec.first(b"ENAM").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
        let eid = rec.first(b"EDID").map(|d| String::from_utf8_lossy(d.split(|b| *b == 0).next().unwrap_or(&[])).to_ascii_lowercase());
        let lite = rec.sig == SMQN && self.tw.names.name(t.plugin) == FO76 && t.local == LITE_ALLY_INTRO_NODE_LOCAL && eid.as_deref() == Some("comp_lite_intro_questnodes");
        let start_keywords = rec
            .subs
            .iter()
            .filter_map(|s| {
                let e = Entry::bytes(&s.sig, &s.data);
                start_keyword(&e).or_else(|| lite.then(|| lite_ally_shared_or_start_keyword(&e)).flatten())
            })
            .map(|raw| K { plugin: t.plugin, local: raw & 0x00FF_FFFF })
            .collect();
        Some(TargetView { parent, event, start_keywords })
    }
}

struct TargetView {
    parent: Option<K>,
    event: Option<u32>,
    start_keywords: Vec<K>,
}

struct RouteCtx<'a> {
    stage: &'a Stage,
    graph: &'a Graph,
    selection: &'a Selection,
    mapping: &'a FxHashMap<K, K>,
    targets: &'a FxHashMap<K, TargetView>,
    emitted: &'a FxHashSet<K>,
    bridges: &'a FxHashMap<K, u32>,
}

impl RouteCtx<'_> {
    fn route(&self, source_quest_k: K, source_node_k: Option<K>, source_quest: Option<&Node>) -> StoryManagerRouteSeed {
        let (graph, stage) = (self.graph, self.stage);
        let render = |k: K| stage.render(k);
        let target_quest_k = self.mapping.get(&source_quest_k).copied();
        let target_quest = target_quest_k.and_then(|k| self.targets.get(&k));
        let source_chain = source_node_k.and_then(|k| graph.nodes.get(&k)).and_then(|n| graph.parent_chain(n).ok());
        let source_root_k = source_chain.as_ref().and_then(|c| c.last()).copied();
        let target_node_k = source_node_k.and_then(|k| self.mapping.get(&k).copied());
        let target_root_k = source_root_k.and_then(|k| self.mapping.get(&k).copied());
        let is_bridge = source_root_k.is_some_and(|k| self.bridges.contains_key(&k));
        let target_event_root_k = if is_bridge { target_root_k.and_then(|k| self.targets.get(&k)).and_then(|v| v.parent) } else { target_root_k };
        let source_quest_event = source_quest.and_then(Node::event_type);
        let target_quest_event = target_quest.and_then(|v| v.event);
        let source_root_event = source_root_k.and_then(|k| graph.nodes.get(&k)).and_then(Node::event_type);
        let target_event = target_root_k.and_then(|_| if is_bridge { Some(SCPT_EVENT_TYPE) } else { source_root_event.filter(|e| stage.pair.is_fo4_event(*e)) });

        let chain_keys = || source_node_k.into_iter().chain(source_chain.iter().flatten().copied());
        let mut source_selectors = Vec::new();
        if let Some(quest) = source_quest {
            source_selectors.extend(self.start_keywords(quest));
        }
        for k in chain_keys() {
            if let Some(node) = graph.nodes.get(&k) {
                source_selectors.extend(self.start_keywords(node));
            }
        }
        let mut target_selectors = Vec::new();
        if let Some(view) = target_quest {
            target_selectors.extend(view.start_keywords.iter().copied());
        }
        for k in chain_keys() {
            if let Some(view) = self.mapping.get(&k).and_then(|t| self.targets.get(t)) {
                target_selectors.extend(view.start_keywords.iter().copied());
            }
        }
        let rendered = |keys: Vec<K>| {
            let mut keys: Vec<String> = keys.into_iter().map(render).collect();
            keys.sort();
            keys.dedup();
            keys
        };
        let (source_selectors, target_selectors) = (rendered(source_selectors), rendered(target_selectors));
        let bridge_keyword = is_bridge.then(|| K { plugin: stage.output, local: source_root_k.expect("a bridge route has a root").local });

        let mut issues = Vec::new();
        let mut skip_reason = None;
        let selected =
            source_node_k.is_some_and(|node| self.selection.selected_quests_by_node.get(&node).is_some_and(|q| q.contains(&source_quest_k)));
        let emission_status = if source_node_k.is_none() {
            issues.push("orphan_no_story_manager_node".to_string());
            "orphan"
        } else if !selected {
            let reason = self.skip_reason(source_node_k.expect("checked above"), source_quest);
            issues.push(format!("not_selected:{reason}"));
            skip_reason = Some(reason);
            "skipped"
        } else if !self.emitted.contains(&source_node_k.expect("checked above")) {
            skip_reason = Some("node_not_emitted".to_string());
            issues.push("node_not_emitted".to_string());
            "skipped"
        } else if target_node_k.is_none_or(|k| !self.targets.contains_key(&k)) {
            skip_reason = Some("target_node_missing".to_string());
            issues.push("target_node_missing".to_string());
            "skipped"
        } else if target_quest_k.is_none_or(|k| !self.targets.contains_key(&k)) {
            skip_reason = Some("target_quest_missing".to_string());
            issues.push("target_quest_missing".to_string());
            "skipped"
        } else {
            "emitted"
        };
        if let Some(node_k) = source_node_k {
            for (k, message) in &graph.condition_diagnostics {
                if *k == node_k {
                    issues.push(format!("condition_normalization:{message}"));
                }
            }
            if source_chain.is_none() {
                issues.push("invalid_parent_chain".to_string());
            }
            if source_root_k.is_some() && target_root_k.is_none() {
                issues.push("target_root_missing".to_string());
            }
            if is_bridge && target_event_root_k.is_none() {
                issues.push("target_event_root_missing".to_string());
            }
        }
        let shared_lite = source_node_k.is_some_and(|k| stage.exact_lite_ally_intro_node(graph, k));
        if target_selectors.len() > 1 && !shared_lite {
            issues.push("conflicting_mandatory_k1_selectors".to_string());
        }
        if target_event == Some(SCPT_EVENT_TYPE) && target_selectors.is_empty() {
            issues.push("script_event_missing_mandatory_k1_selector".to_string());
        }
        issues.sort();
        issues.dedup();
        let condition_valid = issues.is_empty();
        let structural_status = match emission_status {
            "orphan" => "orphan",
            "skipped" => "not_emitted",
            _ if condition_valid => "eligible",
            _ => "invalid",
        };
        let producer_status = match target_event {
            Some(SCPT_EVENT_TYPE) => "unproven",
            Some(_) => "not_required",
            None => "not_applicable",
        };
        let source_quest_text = render(source_quest_k);
        let source_node_text = source_node_k.map(render);
        let source_root_event_text = source_root_event.map(event_type_name);
        let route_event = source_root_event_text.clone().or_else(|| source_quest_event.map(event_type_name)).unwrap_or_else(|| "none".to_string());
        let route_id = format!("{source_quest_text}|{}|{route_event}", source_node_text.as_deref().unwrap_or("orphan"));
        StoryManagerRouteSeed {
            route_id,
            source_quest: source_quest_text,
            target_quest: target_quest_k.map(render),
            quest_editor_id: source_quest.and_then(|q| q.eid.clone()),
            source_node: source_node_text,
            target_node: target_node_k.map(render),
            source_root: source_root_k.map(render),
            target_root: target_root_k.map(render),
            target_event_root: target_event_root_k.map(render),
            source_quest_event: source_quest_event.map(event_type_name),
            target_quest_event: target_quest_event.map(event_type_name),
            source_root_event: source_root_event_text,
            target_event: target_event.map(event_type_name),
            source_start_keyword: source_quest.and_then(|q| q.fk(b"QSSK")).map(render),
            source_metadata_fields: source_quest.map_or_else(Vec::new, quest_event_metadata_fields),
            source_selector_keywords: source_selectors,
            target_selector_keywords: target_selectors,
            bridge_keyword: bridge_keyword.map(render),
            emission_status: emission_status.to_string(),
            skip_reason,
            condition_valid,
            structural_status: structural_status.to_string(),
            producer_status: producer_status.to_string(),
            // The source-only event flag: FO76's listed events, or a Starfield event FO4 has no root for.
            fo76_only_event: [source_root_event, source_quest_event].into_iter().flatten().any(|e| match stage.pair.source_game {
                "starfield" => !stage.pair.is_fo4_event(e),
                _ => FO76_ONLY_QUST_EVENT_TYPES.contains(&e),
            }),
            issues,
        }
    }

    fn start_keywords(&self, record: &Node) -> Vec<K> {
        let lite = self.stage.has_lite_ally_intro_identity(record);
        let plugin = record.key().plugin;
        record
            .f
            .iter()
            .filter_map(|e| start_keyword(e).or_else(|| lite.then(|| lite_ally_shared_or_start_keyword(e)).flatten()))
            .map(|raw| K { plugin, local: raw & 0x00FF_FFFF })
            .collect()
    }

    fn skip_reason(&self, node_k: K, source_quest: Option<&Node>) -> String {
        let Some(quest) = source_quest else { return SkipReason::MissingQuestRecord.as_str().to_string() };
        if self.stage.classify_quest(quest).is_none() {
            return SkipReason::UnsupportedQuest.as_str().to_string();
        }
        self.selection
            .skipped
            .iter()
            .find(|(k, _)| *k == node_k)
            .map_or_else(|| "not_selected".to_string(), |(_, reason)| reason.as_str().to_string())
    }
}

/// A Starfield alias fill (`ALFE` event, `ALFD` member) FO4 cannot make: an event without an FO4 root
/// whose member the Script Event standing in for it lacks (FO4's `SendStoryEvent` fills R1, R2 and L1).
fn starfield_event_alias_untranslatable(fields: &[Entry], pair: Pair) -> bool {
    const SCRIPT_EVENT_MEMBERS: [u32; 3] = [0x3152, 0x3252, 0x314C]; // R1, R2, L1
    let mut event = None;
    fields.iter().any(|e| match &e.sig {
        b"ALFE" => {
            event = e.raw().and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
            false
        }
        b"ALFD" => {
            let member = e.raw().and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
            event.take().is_some_and(|event| !pair.is_fo4_event(event) && !member.is_some_and(|m| SCRIPT_EVENT_MEMBERS.contains(&m)))
        }
        _ => false,
    })
}

fn quest_event_metadata_fields(quest: &Node) -> Vec<String> {
    const SIGS: [Sig; 6] = [*b"ENAM", *b"QETL", *b"QSSK", *b"QUCF", *b"QSDD", *b"QETE"];
    SIGS.iter().filter(|sig| quest.f.iter().any(|e| e.sig == **sig)).map(|sig| String::from_utf8_lossy(sig).into_owned()).collect()
}

/// Active keywords (by role) on the quests' `KWDA` → the quests carrying each.
fn alias_keyword_quests(graph: &Graph) -> FxHashMap<K, FxHashSet<K>> {
    let mut associations: FxHashMap<K, FxHashSet<K>> = FxHashMap::default();
    for (quest_k, quest) in &graph.quests {
        for e in quest.f.iter().filter(|e| e.is(b"KWDA")) {
            for keyword in all_fks(e, quest.key().plugin) {
                if graph.keywords.get(&keyword).is_some_and(|kw| keyword_role(kw) == Some(KeywordRole::Active)) {
                    associations.entry(keyword).or_default().insert(*quest_k);
                }
            }
        }
    }
    associations
}

/// Clearing a quest's start-game-enabled bit hands its start to its node. A node whose start condition
/// failed normalization can never select the quest, so it does not own it; nor do the fallback dialogue
/// quests or FO76's always-on radio stations (their SCPT nodes have no runtime producer).
fn quests_requiring_autostart_clear(selection: &Selection, emitted: &FxHashSet<K>, graph: &Graph) -> Vec<K> {
    let fallback: FxHashSet<K> = selection.fallback_dialogue_quests.iter().copied().collect();
    let invalid: FxHashSet<K> = graph.condition_diagnostics.iter().map(|(k, _)| *k).collect();
    let mut quests: Vec<K> = selection
        .selected_quests_by_node
        .iter()
        .filter(|(node, _)| emitted.contains(node) && !invalid.contains(node))
        .flat_map(|(_, quests)| quests.iter().copied())
        .filter(|q| !fallback.contains(q) && !ALWAYS_ON_RADIO_STATION_QUESTS.contains(&(q.local & 0x00FF_FFFF)))
        .collect::<FxHashSet<_>>()
        .into_iter()
        .collect();
    quests.sort_by_key(|q| q.local);
    quests
}

/// Per selected quest whose source event FO4 lacks: rewrite it to SCPT when every root it is selected
/// under was emitted and bridged (or is the exact lite ally route); otherwise report the final events.
fn plan_quest_events(
    selection: &Selection,
    graph: &Graph,
    bridges: &FxHashMap<K, u32>,
    emitted: &FxHashSet<K>,
    names: &conv_translate::site::PluginNames,
    pair: Pair,
) -> (Vec<(K, u32)>, Vec<(K, Vec<u32>)>) {
    let (mut rewrites, mut unresolved) = (Vec::new(), Vec::new());
    let mut quests: Vec<(&K, &FxHashSet<K>)> = selection.selected_event_roots_by_quest.iter().collect();
    quests.sort_by_key(|(q, _)| q.local);
    for (quest, roots) in quests {
        let Some(event) = graph.quests.get(quest).and_then(Node::event_type) else { continue };
        let lite_node = K { plugin: quest.plugin, local: LITE_ALLY_INTRO_NODE_LOCAL };
        let lite_route = names.name(lite_node.plugin) == FO76
            && emitted.contains(&lite_node)
            && selection.selected_quests_by_node.get(&lite_node).is_some_and(|q| q.contains(quest))
            && graph.nodes.get(&lite_node).is_some_and(|n| n.eid_lower().as_deref() == Some("comp_lite_intro_questnodes"));
        if event == SCPT_EVENT_TYPE && lite_route && roots.iter().all(|r| emitted.contains(r)) {
            rewrites.push((*quest, event));
            continue;
        }
        if pair.is_fo4_event(event) {
            continue;
        }
        let mut complete = true;
        let mut finals = FxHashSet::default();
        for root in roots {
            if !emitted.contains(root) {
                complete = false;
                continue;
            }
            if bridges.contains_key(root) {
                finals.insert(SCPT_EVENT_TYPE);
                continue;
            }
            match graph.nodes.get(root).and_then(Node::event_type).filter(|e| pair.is_fo4_event(*e)) {
                Some(e) => {
                    finals.insert(e);
                }
                None => complete = false,
            }
        }
        if complete && finals.len() == 1 && finals.contains(&SCPT_EVENT_TYPE) {
            rewrites.push((*quest, SCPT_EVENT_TYPE));
        } else {
            let mut finals: Vec<u32> = finals.into_iter().collect();
            finals.sort_unstable();
            unresolved.push((*quest, finals));
        }
    }
    (rewrites, unresolved)
}

fn lower_incompatible_event_root(node: &mut Node, script_event_root: K, keyword_raw: u32, pair: Pair) {
    if node.sig() != SMEN || node.event_type().is_none_or(|e| pair.is_fo4_event(e)) {
        return;
    }
    node.head.sig = SMBN;
    node.f.retain(|e| !matches!(&e.sig, b"PNAM" | b"SNAM" | b"CITC" | b"ENAM"));
    let count = node.conditions().len() as u32 + 1;
    let body = node.f.iter().position(|e| !e.is(b"EDID")).unwrap_or(node.f.len());
    node.f.splice(
        body..body,
        [Entry::fk(b"PNAM", script_event_root), Entry::uint(b"CITC", count), Entry::bytes(b"CTDA", &script_event_keyword_condition(keyword_raw))],
    );
}

fn force_autostart(rec: &mut Rec) -> bool {
    let Some(dnam) = rec.subs.iter_mut().find(|s| s.sig == *b"DNAM") else { return false };
    if dnam.data.len() < 2 {
        return false;
    }
    let flags = u16::from_le_bytes([dnam.data[0], dnam.data[1]]);
    if flags & QUST_FLAG_HAS_DIALOGUE_DATA == 0 {
        return false;
    }
    let forced = flags | QUST_FLAG_START_GAME_ENABLED;
    dnam.data[..2].copy_from_slice(&forced.to_le_bytes());
    forced != flags
}

fn set_quest_event_type(rec: &mut Rec, event: u32) -> bool {
    if rec.sig != QUST {
        return false;
    }
    if let Some(enam) = rec.subs.iter_mut().find(|s| s.sig == *b"ENAM") {
        if enam.data.get(..4).is_some_and(|d| u32::from_le_bytes(d.try_into().unwrap()) == event) {
            return false;
        }
        if enam.data.len() >= 4 {
            enam.data[..4].copy_from_slice(&event.to_le_bytes());
        } else {
            enam.data = event.to_le_bytes().to_vec();
        }
        return true;
    }
    let at = rec.subs.iter().rposition(|s| s.sig == *b"DNAM").map_or(rec.subs.len(), |i| i + 1);
    rec.subs.insert(at, Sub { sig: *b"ENAM", data: event.to_le_bytes().to_vec() });
    true
}

fn is_passive_dialogue_controller(quest: &Node) -> bool {
    let Some(flags) = quest_flags(quest) else { return false };
    let stage_runs_on_start = |e: &Entry| match e.v() {
        V::Bytes(b) if b.len() >= 4 => u16::from_le_bytes([b[2], b[3]]) & QUST_STAGE_FLAG_RUN_ON_START != 0,
        _ => false,
    };
    quest.sig() == QUST
        && flags & u64::from(QUST_FLAG_START_GAME_ENABLED) != 0
        && flags & u64::from(QUST_FLAG_HAS_DIALOGUE_DATA) != 0
        && flags & QUST_FLAG_UNIQUE_INSTANCE != 0
        && !quest.f.iter().any(|e| e.is(b"ENAM"))
        && quest.f.iter().any(|e| e.is(b"VMAD"))
        && quest.f.iter().filter(|e| e.is(b"INDX")).any(stage_runs_on_start)
}

/// Object ids of the source's own quests an NPC_ references (by the authoring schema's FormID sites).
fn npc_referenced_quest_local_ids(source: &Plugin, game: &str) -> Result<FxHashSet<u32>, ConversionError> {
    let schema = compiled_schema_for_game(game).map_err(ConversionError::external)?;
    let quests: FxHashSet<u32> = source.form_ids(&QUST).iter().map(|raw| raw & 0x00FF_FFFF).collect();
    let own = source.masters.len() as u32;
    let mut referenced = FxHashSet::default();
    for &raw in source.form_ids(b"NPC_") {
        let Some(rec) = source.read(raw) else { continue };
        let subs: Vec<ParsedSubrecord> = rec
            .subs
            .into_iter()
            .map(|s| ParsedSubrecord { signature: String::from_utf8_lossy(&s.sig).as_ref().into(), data: Bytes::from(s.data), semantic_type: None })
            .collect();
        for (_, target) in iter_referenced_form_ids_from_subrecords("NPC_", &subs, Some(&schema)) {
            if target >> 24 >= own && quests.contains(&(target & 0x00FF_FFFF)) {
                referenced.insert(target & 0x00FF_FFFF);
            }
        }
    }
    Ok(referenced)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(sig: Sig, local: u32, eid: &str, f: Vec<Entry>) -> Node {
        let key = K { plugin: 0, local };
        let head = TRec { sig, key, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        Node { head, eid: Some(eid.into()), f }
    }

    #[test]
    fn a_bridged_root_becomes_a_keyword_gated_script_event_branch() {
        let mut root = node(
            SMEN,
            0x900,
            "Root",
            vec![
                Entry::str(b"EDID", "Root"),
                Entry::fk(b"PNAM", K { plugin: 0, local: 0x12 }),
                Entry::uint(b"CITC", 1),
                Entry::bytes(b"CTDA", &[0; 32]),
                Entry::uint(b"ENAM", fourcc(b"PCON")),
            ],
        );
        let script_root = K { plugin: 1, local: FO4_SCRIPT_EVENT_ROOT_LOCAL };
        lower_incompatible_event_root(&mut root, script_root, 0x0700_0900, Pair::FO76);
        assert_eq!(root.sig(), SMBN);
        let sigs: Vec<Sig> = root.f.iter().map(|e| e.sig).collect();
        assert_eq!(sigs, [*b"EDID", *b"PNAM", *b"CITC", *b"CTDA", *b"CTDA"]);
        assert_eq!(root.parent(), Some(script_root));
        assert_eq!(root.u32_of(b"CITC"), Some(2));
        assert_eq!(&root.f[3].data[16..20], &0x0700_0900u32.to_le_bytes());

        let mut fo4_root = node(SMEN, 0x901, "Fo4Root", vec![Entry::uint(b"ENAM", SCPT_EVENT_TYPE)]);
        lower_incompatible_event_root(&mut fo4_root, script_root, 1, Pair::FO76);
        assert_eq!(fo4_root.sig(), SMEN, "FO4 events keep their root");
    }

    #[test]
    fn the_parent_chain_ends_at_an_event_root_or_says_why_not() {
        let k = |local| K { plugin: 0, local };
        let mut graph = Graph::default();
        graph.nodes.insert(k(1), node(SMEN, 1, "Root", vec![Entry::uint(b"ENAM", SCPT_EVENT_TYPE)]));
        graph.nodes.insert(k(2), node(SMBN, 2, "Branch", vec![Entry::fk(b"PNAM", k(1))]));
        graph.nodes.insert(k(3), node(SMQN, 3, "Quest", vec![Entry::fk(b"PNAM", k(2))]));
        graph.nodes.insert(k(4), node(SMQN, 4, "Orphan", vec![Entry::fk(b"PNAM", k(9))]));
        graph.nodes.insert(k(5), node(SMBN, 5, "Loop", vec![Entry::fk(b"PNAM", k(5))]));
        graph.nodes.insert(k(6), node(SMQN, 6, "Looped", vec![Entry::fk(b"PNAM", k(5))]));
        assert_eq!(graph.parent_chain(&graph.nodes[&k(3)]), Ok(vec![k(2), k(1)]));
        assert!(graph.has_scpt_root(&graph.nodes[&k(3)]));
        assert_eq!(graph.parent_chain(&graph.nodes[&k(4)]), Err(SkipReason::MissingParent));
        assert_eq!(graph.parent_chain(&graph.nodes[&k(6)]), Err(SkipReason::ParentCycle));
    }

    #[test]
    fn quest_events_rewrite_to_scpt_only_through_emitted_bridges() {
        let k = |local| K { plugin: 0, local };
        let mut graph = Graph::default();
        graph.quests.insert(k(10), node(QUST, 10, "Bridged", vec![Entry::uint(b"ENAM", fourcc(b"PCON"))]));
        graph.quests.insert(k(11), node(QUST, 11, "Stranded", vec![Entry::uint(b"ENAM", fourcc(b"PCON"))]));
        let mut selection = Selection::default();
        selection.selected_event_roots_by_quest.insert(k(10), [k(1)].into_iter().collect());
        selection.selected_event_roots_by_quest.insert(k(11), [k(2)].into_iter().collect());
        let bridges: FxHashMap<K, u32> = [(k(1), 0x0700_0001)].into_iter().collect();
        let emitted: FxHashSet<K> = [k(1)].into_iter().collect();
        let mut names = conv_translate::site::PluginNames::default();
        names.intern(FO76);
        let (rewrites, unresolved) = plan_quest_events(&selection, &graph, &bridges, &emitted, &names, Pair::FO76);
        assert_eq!(rewrites, [(k(10), SCPT_EVENT_TYPE)]);
        assert_eq!(unresolved, [(k(11), Vec::new())]);
    }
}

/// Against the real FO76 master (`SM_FO76_ESM`); not in the default run.
#[cfg(test)]
mod fo76_master {
    use super::*;
    use std::sync::Arc;

    #[test]
    #[ignore]
    fn storm_dialogue_waits_for_its_location_event_and_excludes_gumley() {
        use conv_rules_fo76::translate::PRE_ORDER;
        use conv_rules_fo76::translate::quest_vmad::FO4_QUEST_EVENT_LOCATION1;
        use conv_rules_fo76::translate::quests::QUST_DNAM_FLAG_RUN_ONCE;
        let index = |name: &str| PRE_ORDER.iter().position(|(hook, _)| *hook == name).unwrap();
        assert!(index("convert_qust_data_to_fo4_dnam") < index("strip_qust_runtime_scopes"));
        let path = std::env::var("SM_FO76_ESM").unwrap_or("C:/Games/Fallout76/Data/SeventySix.esm".into());
        let source = Arc::new(Plugin::open(std::path::Path::new(&path)).unwrap());
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let tw = TWorld::new(config, source.clone(), source.is_localized(), FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let (parts, hooks) = (Parts::new(&tw).unwrap(), conv_rules_fo76::translate::hooks(&tw));
        let (fallout4, output) = (tw.names.get("Fallout4.esm").unwrap(), tw.names.get("Out.esm").unwrap());
        let stage = Stage { tw, parts, hooks, emitter: Emitter::new("fo4", &[], None), fallout4, output, pair: Pair::FO76 };
        let read = |local: u32| stage.decode(&source.read((source.own_index() << 24) | local).unwrap());
        let mut graph = Graph::default();
        for local in [0x56019B, 0x74F5ED, 0x78572F, 0x7803FA, 0x7803F9, 0x772469, 0x74F5EE, 0x771538] {
            let node = read(local);
            graph.nodes.insert(node.key(), node);
        }
        for local in [0x727CD1, 0x7632F5, 0x7565B9, 0x766427, 0x762FEA, 0x74F5BB, 0x75CBC0] {
            let quest = read(local);
            let mut candidate = quest.cand();
            let q = Rq::of(&stage.tw, &candidate);
            assert!(qust_has_untranslatable_event_alias_for_source(&q, &quest.f));
            for hook in &stage.hooks.pre {
                let outcome = hook(&stage.tw, &mut candidate);
                assert!(candidate.apply(outcome));
            }
            let fields = fields::take(&mut candidate);
            let dnam = fields.iter().find(|e| e.is(b"DNAM")).unwrap().raw().unwrap();
            let flags = u16::from_le_bytes([dnam[0], dnam[1]]);
            assert_eq!(flags & QUST_FLAG_START_GAME_ENABLED, 0);
            assert_eq!(flags & QUST_DNAM_FLAG_RUN_ONCE != 0, local == 0x75CBC0);
            assert!(!fields.iter().any(|e| e.is(b"ENAM")));
            assert!(fields.iter().any(|e| e.is(b"ALFR") && e.fk_key() == Some(K { plugin: fallout4, local: 0x14 })));
            let location_event = fields.windows(2).any(|p| p[0].is(b"ALFE") && p[0].u32() == Some(SCPT_EVENT_TYPE)
                && p[1].is(b"ALFD") && p[1].u32() == Some(FO4_QUEST_EVENT_LOCATION1));
            assert_eq!(location_event, local != 0x75CBC0, "{local:06X}");
            graph.quests.insert(quest.key(), quest);
        }
        let selected = stage.classify(&graph, &graph.quests.keys().copied().collect(), &mut Out::default());
        assert!(selected.fallback_dialogue_quests.is_empty());
        assert!(!selected.selected_nodes.contains(&read(0x771538).key()));
        for local in [0x78572F, 0x7803FA, 0x7803F9, 0x772469, 0x74F5EE] {
            let node = read(local);
            assert_eq!(selected.selected_quests_by_node[&node.key()], node.quests().into_iter().collect::<FxHashSet<_>>());
        }
        let bridges = FxHashMap::from_iter([(read(0x56019B).key(), 0x56019B)]);
        let (events, unresolved) = plan_quest_events(&selected, &graph, &bridges, &selected.selected_nodes, &stage.tw.names, Pair::FO76);
        assert!(unresolved.is_empty());
        assert_eq!(events.len(), 6);
        assert!(events.iter().all(|(_, event)| *event == SCPT_EVENT_TYPE));
    }

    #[test]
    #[ignore]
    fn ally_radiant_and_workshop_nodes_select_all_their_quests() {
        let path = std::env::var("SM_FO76_ESM").unwrap_or("C:/Games/Fallout76/Data/SeventySix.esm".into());
        let source = Arc::new(Plugin::open(std::path::Path::new(&path)).unwrap());
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let tw = TWorld::new(config, source.clone(), source.is_localized(), FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let (parts, hooks) = (Parts::new(&tw).unwrap(), conv_rules_fo76::translate::hooks(&tw));
        let (fallout4, output) = (tw.names.get("Fallout4.esm").unwrap(), tw.names.get("Out.esm").unwrap());
        let stage = Stage { tw, parts, hooks, emitter: Emitter::new("fo4", &[], None), fallout4, output, pair: Pair::FO76 };
        let mut graph = Graph::default();
        for sig in [SMEN, SMBN, SMQN] {
            for &raw in source.form_ids(&sig) {
                let node = stage.decode(&source.read(raw).unwrap());
                graph.nodes.insert(node.key(), node);
            }
        }
        // COMP_RQ_Specific_Node_Astronaut, COMP_RQ_Specific_Node_Lite_RaiderPunk, COMP_CampQuests_Node,
        // GQ_WorkshopReclaimNode, GQ_SwarmMTRNode, E05_Caravan_Misc_QuestNode.
        for local in [0x55_934A, 0x57_25C9, 0x54_EB69, 0x00_11F1, 0x1A_059F, 0x59_13EA] {
            let node = graph.nodes.values().find(|n| n.sig() == SMQN && n.key().local == local).unwrap();
            assert!(graph.parent_chain(node).is_ok(), "{local:06X} parent chain");
            for quest in node.quests() {
                let quest = stage.read(quest, QUST).unwrap().unwrap();
                assert!(stage.classify_quest(&quest).is_some(), "{local:06X}: {:?} rejected", quest.eid);
            }
        }
    }
}

/// Against the real `Starfield.esm` (`SM_STARFIELD_ESM`) with every quest taken as translated: the selection,
/// the bridged events and the quests whose start the emitted nodes own. Not in the default run.
#[cfg(test)]
mod starfield_master {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    #[test]
    #[ignore]
    fn starfield_selection_counts() {
        let path = std::env::var("SM_STARFIELD_ESM").unwrap_or("C:/Games/Starfield/Data/Starfield.esm".into());
        let source = Arc::new(Plugin::open(std::path::Path::new(&path)).unwrap());
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let tw = TWorld::new(config, source.clone(), source.is_localized(), FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let (parts, hooks) = (Parts::new(&tw).unwrap(), conv_rules_starfield::translate::hooks(&tw));
        let (fallout4, output) = (tw.names.get("Fallout4.esm").unwrap(), tw.names.get("Out.esm").unwrap());
        let stage = Stage { tw, parts, hooks, emitter: Emitter::new("fo4", &[], None), fallout4, output, pair: Pair::STARFIELD };
        let mut graph = Graph::default();
        for sig in [SMEN, SMBN, SMQN] {
            for &raw in source.form_ids(&sig) {
                let node = stage.decode(&source.read(raw).unwrap());
                graph.nodes.insert(node.key(), node);
            }
        }
        let quests: FxHashSet<K> = graph.nodes.values().filter(|n| n.sig() == SMQN).flat_map(Node::quests).collect();
        for k in &quests {
            if let Ok(Some(quest)) = stage.read(*k, QUST) {
                graph.quests.insert(*k, quest);
            }
        }
        for node in graph.nodes.values().filter(|n| n.sig() == SMQN) {
            for raw in node.f.iter().filter_map(|e| start_keyword(e).or_else(|| active_keyword(e))) {
                let k = K { plugin: node.key().plugin, local: raw & 0x00FF_FFFF };
                if let Ok(Some(keyword)) = stage.read(k, KYWD) {
                    graph.keywords.insert(k, keyword);
                }
            }
        }
        graph.condition_diagnostics = stage.normalize_start_conditions(&mut graph);
        let translated: FxHashSet<K> = graph.quests.keys().copied().collect();
        let mut out = Out::default();
        let selection = stage.classify(&graph, &translated, &mut out);
        let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
        for (_, r) in &selection.skipped {
            *reasons.entry(r.as_str()).or_default() += 1;
        }
        let mut roots: BTreeMap<String, (bool, usize)> = BTreeMap::new();
        for (node_k, _) in &selection.selected_quests_by_node {
            let root = graph.parent_chain(&graph.nodes[node_k]).unwrap().last().copied().unwrap();
            let event = graph.nodes[&root].event_type().unwrap_or(0);
            roots.entry(event_type_name(event)).or_insert((stage.pair.is_fo4_event(event), 0)).1 += 1;
        }
        let emitted = selection.selected_nodes.clone();
        let owned = quests_requiring_autostart_clear(&selection, &emitted, &graph);
        let started_enabled = owned.iter().filter(|q| graph.quests.get(q).and_then(quest_flags).is_some_and(|f| f & u64::from(QUST_FLAG_START_GAME_ENABLED) != 0)).count();
        let selected_quests: FxHashSet<K> = selection.selected_quests_by_node.values().flatten().copied().collect();
        println!("SMQN {} SMBN {} SMEN {}", graph.nodes.values().filter(|n| n.sig() == SMQN).count(), graph.nodes.values().filter(|n| n.sig() == SMBN).count(), graph.nodes.values().filter(|n| n.sig() == SMEN).count());
        println!("quests named by SMQN nodes: {}", quests.len());
        println!("selected nodes {} (SMQN {}), skipped SMQN {}: {reasons:?}", selection.selected_nodes.len(), selection.selected_quests_by_node.len(), selection.skipped.len());
        println!("selected quests {}, node-owned starts {owned_n} ({started_enabled} start-game-enabled cleared), fallback dialogue {}", selected_quests.len(), selection.fallback_dialogue_quests.len(), owned_n = owned.len());
        println!("start conditions left unqualified: {}", graph.condition_diagnostics.len());
        println!("SMQN per root event (fo4 root?, nodes): {roots:?}");
        let mut all_roots: BTreeMap<String, usize> = BTreeMap::new();
        for n in graph.nodes.values().filter(|n| n.sig() == SMQN) {
            let event = graph.parent_chain(n).ok().and_then(|c| c.last().copied()).and_then(|r| graph.nodes[&r].event_type()).map_or("?".into(), event_type_name);
            *all_roots.entry(event).or_default() += 1;
        }
        println!("every SMQN per root event: {all_roots:?}");
        let unsupported: Vec<String> = graph.quests.values().filter(|q| stage.classify_quest(q).is_none()).filter_map(|q| q.eid.clone()).collect();
        println!("unsupported quests {}: {:?}", unsupported.len(), &unsupported[..unsupported.len().min(40)]);
    }
}
