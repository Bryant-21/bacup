//! Player dialogue from games with a topic list (Skyrim, FNV/FO3, Oblivion) on FO4. FO4 has no topic menu: the
//! player picks from a scene's Player Dialogue action (four slots, a player topic and the NPC topic that answers
//! it). After the quest-child tail has written the converted topics and responses, this writes, under one owner
//! quest ([`owner_quest`]) with a `Speaker` alias:
//!
//! - a menu scene per choice list carrying the XDI keyword (`XDI.esm:000800`), so XDI lists every option of its
//!   slots with no paging. XDI's `BuildDialogueMap` makes one option per player INFO that has a response line, slot
//!   by slot, and takes the NPC reply by the same INFO index of the slot's NPC topic: the list sits in one player
//!   topic and its NPC topic holds a line per option at that index. A slot's fourth is an unconditional "Goodbye."
//!   (unless the menu lists its own), and every unused slot names an empty topic of the owner quest (XDI
//!   dereferences slots with no null check);
//! - an option per distinct prompt of a choice (`RNAM`, else the topic's `FULL`), showing when one of its answers
//!   would play: the answers' conditions with subject and target swapped (FO4 runs a player line's conditions on the
//!   player), combined by [`any_of`], excluding the earlier prompts of that topic, plus the topic's quest running and
//!   passing its dialogue conditions; a Say Once option also waits for the owner quest stage its menu line sets;
//! - a silent NPC line per option that starts the option's answer scene, which says the real NPC topic, so the
//!   engine still picks the first passing answer and its voice (copying the answers per menu was 780k records in
//!   FNV/FO3). FO4 loads a quest's topics when the quest starts, after it has linked this quest's scenes: Fusion
//!   Framework (`SceneTopics`) looks the topic up when the scene says it and leaves it with its own quest;
//! - a Greeting topic whose responses open the top-level menu, one per NPC that `GetIsID` conditions tie top-level
//!   branches to, then one per generic option for any converted NPC (`IsInList`). The engine also says Greeting
//!   responses as the player passes (`AIProcess::CheckForGreetingIdleChatter`), so every one needs the player's
//!   activation (ENAM Requires Player Activation);
//! - a hub scene saying a Return topic with those same menu openers minus the activation gate, and one generic
//!   opener.
//!
//! A response starts the next scene when its line ends through the `TSCE` + `ALFA` pair vanilla generic greeters use:
//! a response with links opens their menu, a choice response without links that is not a goodbye returns to the hub.
//! Blocking branches become Greeting topics.
//!
//! shortcut: Exclusive branches and Invisible Continue are menus like any other; walk-away flags drop.

use conv_codecs::vmad::{Script, Tail, Vmad, SCRIPT_LOCAL};
use conv_codecs::{Codec, Game};
use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sig, Sub};
use conv_translate::default::Kind;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, LStr, Site, SiteKind};
use conv_translate::slots::SchemaFlags;
use conv_translate::tail::Placement;
use conv_translate::tail::xdi::info_parents;
use conv_translate::world::World;
use rustc_hash::{FxHashMap, FxHashSet};

pub use conv_rules_fo76::translate::dialogue::{XDI_MASTER_NAME, XDI_SCENE_KEYWORD_FORM_ID};

pub const OWNER_EDITOR_ID: &str = "B21_SkyrimSE_DialogueMenu";
pub(crate) const SPEAKER_ALIAS: i16 = 0;
pub(crate) const SLOTS: [(&Sig, &Sig); 4] = [(b"PTOP", b"NPOT"), (b"NTOP", b"NNGT"), (b"NETO", b"NNUT"), (b"QTOP", b"NQUT")];
pub(crate) const GET_IS_ID: u16 = 72;
const IS_IN_LIST: u16 = 372;
pub(crate) const GET_GLOBAL_VALUE: u16 = 74;
pub(crate) const GET_QUEST_RUNNING: u16 = 56;
pub(crate) const GET_STAGE_DONE: u16 = 59;
/// Skyrim DLBR `DNAM` flags.
const TOP_LEVEL: u32 = 1;
const BLOCKING: u32 = 2;
/// Skyrim INFO `ENAM` Goodbye, Invisible Continue.
const GOODBYE: u16 = 1;
const INVISIBLE_CONTINUE: u16 = 0x40;
/// FO4 INFO `ENAM` Start Scene on End, End Running Scene.
pub const START_SCENE_ON_END: u8 = 0x01;
pub(crate) const SAY_ONCE: u8 = 0x04;
pub(crate) const REQUIRES_PLAYER_ACTIVATION: u8 = 0x08;
pub(crate) const END_RUNNING_SCENE: u8 = 0x40;
const FORCE_GREET_HELLO: u8 = 0x80;
/// FO4 INFO `ENAM` Random and Random End: a run of Random lines is one group until a Random End closes it.
const RANDOM: u8 = 0x02;
const RANDOM_END: u8 = 0x20;
pub(crate) const RESPONSE_SUBS: [&[u8; 4]; 11] = [b"TRDA", b"NAM1", b"NAM2", b"NAM3", b"NAM4", b"SNAM", b"LNAM", b"TNAM", b"NAM9", b"SRAF", b"WZMD"];
pub(crate) const FIRST_SAID_STAGE: u16 = 100;
/// FO4 DIAL `DATA`: Scene / scene topic, Miscellaneous / Greeting.
pub(crate) const SCENE_TOPIC: (u8, u16, &[u8; 4]) = (2, 14, b"SCEN");
pub const GREETING_TOPIC: (u8, u16, &[u8; 4]) = (7, 118, b"GREE");
/// Beyond this an OR of conditions is too long to write exactly; [`covering`] stands in.
const MAX_CLAUSES: usize = 32;

pub struct B {
    trec: TRec,
    kinds: Vec<Kind>,
}

impl B {
    pub fn new(sig: &Sig, key: FormKey) -> Self {
        B { trec: TRec { sig: *sig, key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() }, kinds: Vec::new() }
    }

    pub fn raw(mut self, sig: &Sig, data: impl Into<Vec<u8>>) -> Self {
        self.trec.subs.push(Sub { sig: *sig, data: data.into() });
        self.kinds.push(Kind::Bytes);
        self
    }

    pub(crate) fn u16(self, sig: &Sig, v: u16) -> Self {
        self.raw(sig, v.to_le_bytes())
    }

    pub fn u32(self, sig: &Sig, v: u32) -> Self {
        self.raw(sig, v.to_le_bytes())
    }

    pub(crate) fn zstring(self, sig: &Sig, text: &str) -> Self {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        self.raw(sig, data)
    }

    pub fn signature(&self) -> Sig {
        self.trec.sig
    }

    pub fn key(&self) -> FormKey {
        self.trec.key
    }

    pub fn plain_subs(&self) -> Vec<Sub> {
        let mut subs = self.trec.subs.clone();
        for site in &self.trec.sites {
            if let SiteKind::LStr(LStr::Text(text)) = &site.kind {
                let mut data = text.as_bytes().to_vec();
                data.push(0);
                subs[site.sub as usize].data = data;
            }
        }
        subs
    }

    pub(crate) fn lstring(mut self, sig: &Sig, text: &str) -> Self {
        let sub = self.trec.subs.len() as u32;
        self.trec.sites.push(Site { sub, off: 0, kind: SiteKind::LStr(LStr::Text(text.into())) });
        self.trec.subs.push(Sub { sig: *sig, data: vec![0; 4] });
        self.kinds.push(Kind::LStr);
        self
    }
}

#[derive(Clone)]
pub(crate) struct Condition {
    pub(crate) subs: Vec<Sub>,
}

impl Condition {
    pub(crate) fn ctda(&self) -> &[u8] {
        &self.subs[0].data
    }

    pub(crate) fn or(&self) -> bool {
        self.ctda()[0] & 1 != 0
    }

    pub(crate) fn function(&self) -> u16 {
        u16::from_le_bytes([self.ctda()[8], self.ctda()[9]])
    }

    pub(crate) fn run_on(&self) -> u32 {
        u32::from_le_bytes(self.ctda()[20..24].try_into().unwrap())
    }

    pub(crate) fn param1(&self) -> u32 {
        u32::from_le_bytes(self.ctda()[12..16].try_into().unwrap())
    }

    fn is_true(&self) -> bool {
        let op = self.ctda()[0];
        op >> 5 == 0 && op & 4 == 0 && f32::from_le_bytes(self.ctda()[4..8].try_into().unwrap()) == 1.0
    }

    pub(crate) fn for_player(&self) -> Self {
        let mut subs = self.subs.clone();
        let swapped = match self.run_on() {
            0 => 1u32,
            1 => 0,
            other => other,
        };
        subs[0].data[20..24].copy_from_slice(&swapped.to_le_bytes());
        Condition { subs }
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        self.tested() == other.tested() && self.subs[1..] == other.subs[1..]
    }

    /// The row without what the engine never reads: Skyrim leaves different garbage per INFO in the padding
    /// (bytes 1-3, 10-11) and in a parameter its `CIS1`/`CIS2` string replaces.
    fn tested(&self) -> [u8; 32] {
        let mut row: [u8; 32] = self.ctda().try_into().unwrap();
        row[0] &= !1;
        row[1..4].fill(0);
        row[10..12].fill(0);
        for (sig, at) in [(b"CIS1", 12), (b"CIS2", 16)] {
            if self.subs[1..].iter().any(|s| s.sig == *sig) {
                row[at..at + 4].fill(0);
            }
        }
        row
    }

    pub(crate) fn negated(&self) -> Self {
        let mut subs = self.subs.clone();
        let op = subs[0].data[0] >> 5;
        let opposite = [1u8, 0, 5, 4, 3, 2].get(op as usize).copied().unwrap_or(op);
        subs[0].data[0] = (subs[0].data[0] & 0x1F) | opposite << 5;
        Condition { subs }
    }

    pub(crate) fn new(function: u16, param1: u32) -> Self {
        let mut d = vec![0u8; 4];
        d.extend(1f32.to_le_bytes());
        d.extend(function.to_le_bytes());
        d.extend([0, 0]);
        d.extend(param1.to_le_bytes());
        d.extend([0u8; 12]);
        d.extend((-1i32).to_le_bytes());
        Condition { subs: vec![Sub { sig: *b"CTDA", data: d }] }
    }
}

pub(crate) fn conditions(rec: &Rec) -> Vec<Condition> {
    let mut out: Vec<Condition> = Vec::new();
    for sub in &rec.subs {
        match &sub.sig {
            b"CTDA" if sub.data.len() == 32 => out.push(Condition { subs: vec![sub.clone()] }),
            b"CIS1" | b"CIS2" if !out.is_empty() => out.last_mut().unwrap().subs.push(sub.clone()),
            _ => {}
        }
    }
    out
}

/// A quest's dialogue conditions, which FO4 tests for every response of the quest: in FO4's QUST order, the `CTDA`s
/// after `DNAM` (and any `ENAM`, `LNAM`, `XNAM`, `QTGL`, `FLTR`), before `NEXT` and the stages' own conditions.
pub(crate) fn dialogue_conditions(mut quest: Rec) -> Vec<Condition> {
    quest.subs = quest
        .subs
        .into_iter()
        .skip_while(|s| s.sig != *b"DNAM")
        .skip(1)
        .skip_while(|s| matches!(&s.sig, b"ENAM" | b"LNAM" | b"XNAM" | b"QTGL" | b"FLTR"))
        .take_while(|s| matches!(&s.sig, b"CTDA" | b"CIS1" | b"CIS2"))
        .collect();
    conditions(&quest)
}

pub(crate) type Clause = Vec<Condition>;

pub(crate) fn player_side(clauses: &[Clause]) -> Vec<Clause> {
    clauses.iter().map(|clause| clause.iter().map(Condition::for_player).collect()).collect()
}

fn same_clause(a: &Clause, b: &Clause) -> bool {
    a.len() == b.len() && a.iter().all(|c| b.iter().any(|l| l.same(c)))
}

pub(crate) fn clauses(conds: &[Condition]) -> Vec<Clause> {
    let mut out: Vec<Clause> = Vec::new();
    let mut open = false;
    for c in conds {
        if open {
            out.last_mut().unwrap().push(c.clone());
        } else {
            out.push(vec![c.clone()]);
        }
        open = c.or();
    }
    out
}

fn or_clauses(a: &[Clause], b: &[Clause]) -> Option<Vec<Clause>> {
    if a.is_empty() || b.is_empty() {
        return Some(Vec::new());
    }
    if a.len() * b.len() > MAX_CLAUSES {
        return None;
    }
    let mut out: Vec<Clause> = Vec::new();
    for x in a {
        for y in b {
            let mut clause = x.clone();
            clause.extend(y.iter().filter(|c| !x.iter().any(|l| l.same(c))).cloned());
            if clause.iter().any(|c| clause.iter().any(|l| l.same(&c.negated()))) {
                continue;
            }
            if !out.iter().any(|o| same_clause(o, &clause)) {
                out.push(clause);
            }
        }
    }
    Some(out)
}

/// The conditions under which any answer passes, or [`covering`] past [`MAX_CLAUSES`].
pub(crate) fn any_of(answers: &[Vec<Clause>]) -> Vec<Clause> {
    let exact = answers[1..].iter().try_fold(answers[0].clone(), |acc, a| or_clauses(&acc, a));
    exact.unwrap_or_else(|| covering(answers))
}

/// Each test of the first answer, or for the answers without it the fewest of theirs that not all share: "one of
/// these speakers" where every answer names its own. All of it follows from the exact OR, so no option an answer can
/// play is hidden; one may still show that no answer can then play.
fn covering(answers: &[Vec<Clause>]) -> Vec<Clause> {
    let holds = |answer: &[Clause], c: &Clause| answer.iter().any(|o| same_clause(o, c));
    let shared = |c: &Clause| answers.iter().all(|a| holds(a, c));
    let mut out: Vec<Clause> = Vec::new();
    'tests: for test in &answers[0] {
        let mut clause = test.clone();
        let mut left: Vec<&Vec<Clause>> = answers.iter().filter(|a| !holds(a, test)).collect();
        while let Some(&answer) = left.first() {
            let covered = |c: &&Clause| left.iter().filter(|a| holds(a, c)).count();
            let Some(best) = answer.iter().filter(|c| !shared(c)).rev().max_by_key(covered) else { continue 'tests };
            for c in best {
                if !clause.iter().any(|l| l.same(c)) {
                    clause.push(c.clone());
                }
            }
            left.retain(|a| !holds(a, best));
        }
        let implied = out.iter().any(|o| o.iter().all(|c| clause.iter().any(|l| l.same(c))));
        if !implied && !clause.iter().any(|c| clause.iter().any(|l| l.same(&c.negated()))) {
            out.push(clause);
        }
    }
    out
}

pub(crate) fn not(clauses: &[Clause]) -> Option<Vec<Clause>> {
    let negated = |clause: &Clause| clause.iter().map(|c| vec![c.negated()]).collect::<Vec<_>>();
    let (first, rest) = clauses.split_first()?;
    rest.iter().try_fold(negated(first), |acc, c| or_clauses(&acc, &negated(c)))
}

pub(crate) fn write_clauses(mut b: B, clauses: &[Clause]) -> B {
    for clause in clauses {
        for (i, c) in clause.iter().enumerate() {
            let mut subs = c.subs.clone();
            let or = i + 1 < clause.len();
            subs[0].data[0] = (subs[0].data[0] & !1) | u8::from(or);
            for sub in subs {
                b = b.raw(&sub.sig, sub.data);
            }
        }
    }
    b
}

fn required_speakers(conds: &[Condition]) -> Vec<u32> {
    (0..conds.len())
        .filter(|&i| !conds[i].or() && (i == 0 || !conds[i - 1].or()))
        .map(|i| &conds[i])
        .filter(|c| c.function() == GET_IS_ID && c.run_on() == 0 && c.is_true())
        .map(Condition::param1)
        .collect()
}

fn set_sub(rec: &mut Rec, sig: &Sig, data: Vec<u8>, after: &[&Sig]) {
    if let Some(sub) = rec.subs.iter_mut().find(|s| s.sig == *sig) {
        sub.data = data;
        return;
    }
    let at = rec.subs.iter().rposition(|s| after.contains(&&s.sig)).map_or(0, |i| i + 1);
    rec.subs.insert(at, Sub { sig: *sig, data });
}

pub(crate) fn topic_data(rec: &mut Rec, (category, subtype, name): (u8, u16, &[u8; 4])) {
    if let Some(data) = rec.subs.iter_mut().find(|s| s.sig == *b"DATA" && s.data.len() == 4) {
        data.data[1] = category;
        data.data[2..4].copy_from_slice(&subtype.to_le_bytes());
    }
    set_sub(rec, b"SNAM", name.to_vec(), &[b"DATA"]);
}

/// FO4 marks only the INFO said (`TESTopicInfo::RunResult`), so a response said through a copy or a menu line is
/// gated on a stage instead. Say Once a Day (reset hours) comes back, and a stage cannot.
pub(crate) fn said_once(rec: &Rec) -> bool {
    rec.first(b"ENAM").is_some_and(|d| d.first().is_some_and(|f| f & SAY_ONCE != 0) && d.get(2..4).is_none_or(|hours| hours == [0, 0]))
}

pub(crate) fn not_said(quest: u32, stage: u16) -> Condition {
    let mut c = Condition::new(GET_STAGE_DONE, quest);
    let d = &mut c.subs[0].data;
    d[4..8].copy_from_slice(&0f32.to_le_bytes());
    d[16..20].copy_from_slice(&u32::from(stage).to_le_bytes());
    c
}

pub(crate) fn tiqs(begin: Option<u16>, end: Option<u16>) -> Vec<u8> {
    [begin, end].iter().flat_map(|stage| stage.unwrap_or(u16::MAX).to_le_bytes()).collect()
}

/// Adds `count` said stages from [`FIRST_SAID_STAGE`] to a quest the menu wrote, after its own stages (before
/// `ANAM`): `SetStage` ignores a stage its quest does not have.
pub(crate) fn add_said_stages(host: &mut impl MenuOutput, quest: FormKey, count: usize) {
    if count == 0 {
        return;
    }
    let Some(mut rec) = host.read(host.raw(quest)) else { return };
    let at = rec.subs.iter().position(|s| s.sig == *b"ANAM").unwrap_or(rec.subs.len());
    let stages = (FIRST_SAID_STAGE..).take(count).flat_map(|stage| [Sub { sig: *b"INDX", data: [stage.to_le_bytes(), [0, 0]].concat() }, Sub { sig: *b"QSDT", data: vec![0] }]);
    rec.subs.splice(at..at, stages);
    host.commit(vec![rec]);
}

pub(crate) fn is_goodbye(text: &str) -> bool {
    text.trim().trim_end_matches('.').eq_ignore_ascii_case("goodbye")
}

pub enum Parent {
    TopLevel,
    Quest,
    QuestOf(FormKey),
    Topic(FormKey),
}

pub trait MenuOutput {
    fn allocate_keyed(&mut self, key: &ConverterKey) -> Result<FormKey, ConversionError>;
    fn raw(&self, key: FormKey) -> u32;
    fn target(&self, local: u32) -> Option<u32>;
    fn read(&self, raw: u32) -> Option<Rec>;
    fn add(&mut self, b: B, parent: Parent) -> Result<(), ConversionError>;
    fn commit(&mut self, recs: Vec<Rec>);
    fn xdi_keyword(&self) -> Option<u32>;
    /// `copy` repeats `original`'s response ([`talk_scenes`](super::talk_scenes) `Carried`); the original's fragment,
    /// attached after the menu is built, must reach the copy too.
    fn carried(&mut self, _copy: u32, _original: u32) {}
    fn text(&self, data: &[u8]) -> Option<String> {
        Some(conv_core::strings::decode(data.split(|b| *b == 0).next().unwrap_or_default()))
    }
}

/// A response that `topic` offers although another topic holds it: New Vegas writes one answer for several questions.
#[derive(Debug, PartialEq)]
pub struct SharedAnswer {
    pub topic: u32,
    pub position: usize,
    pub info: u32,
    pub goodbye: bool,
    pub links: Vec<u32>,
}

#[derive(Default)]
pub struct MenuSource {
    pub infos_by_topic: FxHashMap<u32, Vec<u32>>,
    pub shared: Vec<SharedAnswer>,
    pub links: FxHashMap<u32, (bool, Vec<u32>)>,
    pub top_level: Vec<u32>,
    pub blocking: Vec<u32>,
    /// Hello topics. Skyrim says one of their responses when the player starts talking and FO4 says them only in
    /// passing: activation asks for a Greeting (`TESNPC::Activate`) and falls back to a Hello only when none passes
    /// (`TESObjectREFR::GetTopicInfoForPlayerGreeting`), and the menu's openers are Greetings.
    pub hellos: Vec<u32>,
    pub npcs: Vec<u32>,
    /// Each NPC's factions as output raw FormIDs, when its record cannot say: FNV/FO3 translate leaves the
    /// FormIDs inside struct subrecords (`SNAM`: faction, rank) for a fixup that runs after the scenes are built.
    pub factions: FxHashMap<u32, Vec<u32>>,
    pub script_packages: FxHashMap<u32, Vec<u32>>,
    pub force_greet_topics: FxHashMap<u32, Vec<u32>>,
    /// The packages a scene runs as one of its actions.
    pub scene_packages: FxHashSet<u32>,
    pub script_conversations: FxHashMap<u32, Vec<(String, Vec<u32>)>>,
    pub known: FxHashMap<u32, u32>,
    /// Responses said outside a conversation with the player (radio, combat, NPC-to-NPC chatter). A scene
    /// started from one opens the player's dialogue menu with nobody talking to them.
    pub barks: FxHashSet<u32>,
    pub goodbyes: Vec<u32>,
    pub continues: FxHashSet<u32>,
    pub follow_ups: FxHashMap<u32, Vec<u32>>,
    pub stage_setters: FxHashSet<u32>,
    pub plugin: String,
    pub forms: FxHashMap<u32, String>,
}

pub struct MenuNames<'a> {
    pub prefix: &'a str,
    pub tag: &'a str,
}

const SKYRIM: MenuNames<'static> = MenuNames { prefix: "B21_SkyrimSE", tag: "skyrim" };

impl MenuSource {
    pub fn form(&self, local: u32) -> Result<String, ConversionError> {
        match self.forms.get(&local) {
            Some(form) => Ok(form.clone()),
            None if !self.plugin.is_empty() => Ok(form(&self.plugin, local).to_string()),
            None => Err(ConversionError::Missing(format!("dialogue menu: no source record for {local:06X}"))),
        }
    }

    /// The identity of a list of `topics`: FNV-1a 128 of their source records in order, so a long list keeps its keys
    /// short in the registry (the run's duplicate-FormID check catches a collision).
    pub(crate) fn forms_of(&self, topics: &[u32]) -> Result<String, ConversionError> {
        let forms = topics.iter().map(|&topic| self.form(topic)).collect::<Result<Vec<_>, _>>()?.join(",");
        let hash = forms.bytes().fold(0x6C62_272E_07BB_0142_62B8_2175_6295_C58Du128, |h, b| (h ^ u128::from(b)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013B));
        Ok(format!("{hash:032x}"))
    }

    fn skyrim(source: &conv_core::plugin::Plugin) -> Self {
        let parents = info_parents(source);
        let mut infos_by_topic: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for (&info, &topic) in &parents {
            infos_by_topic.entry(topic).or_default().push(info);
        }
        infos_by_topic.values_mut().for_each(|v| v.sort_unstable());
        let mut links: FxHashMap<u32, (bool, Vec<u32>)> = FxHashMap::default();
        let mut continues = FxHashSet::default();
        for &raw in source.form_ids(b"INFO") {
            let Some(rec) = source.read(raw) else { continue };
            // Older Creation Kits saved the flags in `DATA` (dialogue tab, flags, reset days).
            let flags = rec.subs.iter().find_map(|s| match (&s.sig, s.data.len()) {
                (b"ENAM", 2..) => Some(u16::from_le_bytes([s.data[0], s.data[1]])),
                (b"DATA", 8) => Some(u16::from_le_bytes([s.data[2], s.data[3]])),
                _ => None,
            }).unwrap_or(0);
            let tclt: Vec<u32> = rec.subs.iter().filter(|s| s.sig == *b"TCLT" && s.data.len() == 4).map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap()) & 0x00FF_FFFF).collect();
            // Goodbye on a line that goes straight on only closes the menu: Gerdur's way to MQ102B stage 50 is such a line.
            let goes_on = flags & INVISIBLE_CONTINUE != 0 && !tclt.is_empty();
            links.insert(raw & 0x00FF_FFFF, (flags & GOODBYE != 0 && !goes_on, tclt));
            if goes_on {
                continues.insert(raw & 0x00FF_FFFF);
            }
        }
        let mut top_level = Vec::new();
        let mut blocking = Vec::new();
        let hellos = source.form_ids(b"DIAL").iter().filter(|&&raw| source.read(raw).is_some_and(|rec| rec.subs.iter().any(|s| s.sig == *b"SNAM" && s.data == *b"HELO"))).map(|&raw| raw & 0x00FF_FFFF).collect();
        for &raw in source.form_ids(b"DLBR") {
            let Some(rec) = source.read(raw) else { continue };
            let u32_of = |sig: &Sig| rec.subs.iter().find(|s| s.sig == *sig && s.data.len() >= 4).map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap()));
            let (Some(flags), Some(start)) = (u32_of(b"DNAM"), u32_of(b"SNAM")) else { continue };
            let start = start & 0x00FF_FFFF;
            if u32_of(b"TNAM").unwrap_or(0) != 0 {
                continue;
            }
            if flags & BLOCKING != 0 {
                blocking.push(start);
            } else if flags & TOP_LEVEL != 0 {
                top_level.push(start);
            }
        }
        top_level.sort_unstable();
        top_level.dedup();
        let npcs = source.form_ids(b"NPC_").iter().map(|&raw| raw & 0x00FF_FFFF).collect();
        let mut force_greet_topics: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for &raw in source.form_ids(b"PACK") {
            let Some(rec) = source.read(raw) else { continue };
            // Package topic data: type 0 names a topic, 1 a subtype.
            let topics = rec.subs.iter().filter(|s| s.sig == *b"PDTO" && s.data.len() == 8 && s.data[..4] == [0; 4]).map(|s| u32::from_le_bytes(s.data[4..].try_into().unwrap()) & 0x00FF_FFFF).filter(|&t| t != 0);
            force_greet_topics.entry(raw & 0x00FF_FFFF).or_default().extend(topics);
        }
        let scene_packages = source.form_ids(b"SCEN").iter().filter_map(|&raw| source.read(raw)).flat_map(|rec| rec.subs.into_iter().filter(|s| s.sig == *b"PNAM" && s.data.len() == 4)).map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap()) & 0x00FF_FFFF).filter(|p| force_greet_topics.contains_key(p)).collect();
        MenuSource { infos_by_topic, links, top_level, blocking, hellos, npcs, continues, force_greet_topics, scene_packages, plugin: source.name.clone(), ..MenuSource::default() }
    }
}

struct Ctx<'a> {
    world: &'a World,
    tflags: SchemaFlags,
    emitter: &'a mut Emitter,
    mapper: Mapper<'a>,
    placement: Placement,
}

impl Ctx<'_> {
    fn emit(&mut self, b: B) -> Rec {
        self.emitter.emit(&self.world.target_defs, &self.world.source_defs, &self.tflags, &self.world.names, &b.trec.sig.clone(), &b.trec, &b.kinds)
    }

    pub(crate) fn raw(&self, key: FormKey) -> u32 {
        self.emitter.raw(&self.world.names, key)
    }
}

pub struct WorldOutput<'a, 'o, 'h> {
    cx: Ctx<'a>,
    out: &'o mut conv_core::world::World<'h>,
}

impl MenuOutput for WorldOutput<'_, '_, '_> {
    fn allocate_keyed(&mut self, key: &ConverterKey) -> Result<FormKey, ConversionError> {
        self.cx.mapper.allocate_keyed_unmapped(key)
    }

    fn raw(&self, key: FormKey) -> u32 {
        self.cx.raw(key)
    }

    fn target(&self, local: u32) -> Option<u32> {
        let world = self.cx.world;
        let plugin = world.names.get(&world.source.name)?;
        let key = self.cx.mapper.lookup(FormKey { plugin, local })?;
        (key.plugin == self.cx.mapper.state.options.output).then(|| self.cx.raw(key)).filter(|raw| self.out.contains(*raw))
    }

    fn read(&self, raw: u32) -> Option<Rec> {
        self.out.target_record(raw)
    }

    fn add(&mut self, b: B, parent: Parent) -> Result<(), ConversionError> {
        let rec = self.cx.emit(b);
        match parent {
            Parent::TopLevel => self.out.try_add(rec).map(|_| ()),
            Parent::Quest => {
                if !self.cx.placement.quest_child(self.out, rec.clone()) {
                    return Err(ConversionError::Missing(format!("dialogue: owner quest missing for {:08X}", rec.form_id)));
                }
                Ok(())
            }
            Parent::QuestOf(quest) => Err(ConversionError::Missing(format!("dialogue: no placement under quest {:06X}", quest.local))),
            Parent::Topic(topic) => {
                if !self.cx.placement.topic_child(self.out, rec.clone(), topic.local) {
                    return Err(ConversionError::Missing(format!("dialogue: topic {:06X} missing for {:08X}", topic.local, rec.form_id)));
                }
                Ok(())
            }
        }
    }

    fn commit(&mut self, recs: Vec<Rec>) {
        self.out.commit(recs);
    }

    fn xdi_keyword(&self) -> Option<u32> {
        let world = self.cx.world;
        if !world.masters.iter().any(|m| m.name.eq_ignore_ascii_case(XDI_MASTER_NAME)) {
            return None;
        }
        Some(self.cx.raw(FormKey { plugin: world.names.get(XDI_MASTER_NAME)?, local: XDI_SCENE_KEYWORD_FORM_ID }))
    }

    fn text(&self, data: &[u8]) -> Option<String> {
        match (&self.cx.emitter.strings, <[u8; 4]>::try_from(data)) {
            (Some(strings), Ok(id)) => strings.resolve(u32::from_le_bytes(id)).map(str::to_owned),
            _ => Some(conv_core::strings::decode(data.split(|b| *b == 0).next().unwrap_or_default())),
        }
    }
}

/// FO4 trades through a line running the vanilla `VendorInfoScript`, which shows the speaker's barter menu once the
/// line ends. Oblivion's Barter is a dialogue-menu button, not a line, so its merchants get a "Barter" choice under
/// the owner quest whose silent answer, said only by a merchant (`IsInList`), runs the script. `merchants` are
/// [`MenuSource`] ids.
pub fn barter_choice(host: &mut impl MenuOutput, merchants: &[u32], names: &MenuNames, owner: FormKey) -> Result<Option<(FormKey, FormKey)>, ConversionError> {
    let merchants: Vec<u32> = merchants.iter().filter_map(|&npc| host.target(npc)).collect();
    if merchants.is_empty() {
        return Ok(None);
    }
    let list = host.allocate_keyed(&ConverterKey::new("FLST.singleton", "Merchants"))?;
    let flst = merchants.iter().fold(B::new(b"FLST", list).zstring(b"EDID", &format!("{}_Merchants", names.prefix)), |b, npc| b.u32(b"LNAM", *npc));
    host.add(flst, Parent::TopLevel)?;
    let dial = topic(host, &menu_key("Barter"), &format!("{}_Barter", names.prefix), owner, SCENE_TOPIC, 1)?;
    let info = host.allocate_keyed(&ConverterKey::new("INFO.menu", "Barter"))?;
    let script = Script { name: b"VendorInfoScript".to_vec(), flags: SCRIPT_LOCAL, properties: Vec::new() };
    let vmad = Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts: vec![script], tail: Tail::None }.encode();
    let b = response(B::new(b"INFO", info).raw(b"VMAD", vmad).raw(b"ENAM", [END_RUNNING_SCENE, 0, 0, 0]), " ");
    let b = b.raw(b"CTDA", Condition::new(IS_IN_LIST, host.raw(list)).subs[0].data.clone()).lstring(b"RNAM", "Barter");
    host.add(b, Parent::Topic(dial))?;
    Ok(Some((dial, info)))
}

fn menu_key(role: &str) -> ConverterKey {
    ConverterKey::new("DIAL.menu", role)
}

pub fn topic(host: &mut impl MenuOutput, key: &ConverterKey, editor_id: &str, owner: FormKey, (category, subtype, name): (u8, u16, &[u8; 4]), infos: usize) -> Result<FormKey, ConversionError> {
    let key = host.allocate_keyed(key)?;
    let owner_raw = host.raw(owner);
    let b = B::new(b"DIAL", key)
        .zstring(b"EDID", editor_id)
        .raw(b"PNAM", 50f32.to_le_bytes())
        .u32(b"QNAM", owner_raw)
        .raw(b"DATA", [&[0, category][..], &subtype.to_le_bytes()].concat())
        .raw(b"SNAM", name.to_vec())
        .u32(b"TIFC", infos as u32);
    host.add(b, Parent::Quest)?;
    Ok(key)
}

pub fn owner_quest_key() -> ConverterKey {
    ConverterKey::new("QUST.singleton", "dialogue_menu")
}

pub fn owner_quest_record(key: FormKey, editor_id: &str) -> B {
    // Start Game Enabled + Starts Enabled: FO4 loads a quest's topics and scenes with the plugin only under the file's
    // 0x10 (`TESDataHandler::FormGroupLoadsInGame`), so 0x01 alone leaves the shared greeting unloaded.
    let mut dnam = 0x0011u16.to_le_bytes().to_vec();
    dnam.extend([0, 0]);
    dnam.extend(0f32.to_le_bytes());
    dnam.extend([0; 4]);
    B::new(b"QUST", key)
        .zstring(b"EDID", editor_id)
        .raw(b"DNAM", dnam)
        .raw(b"NEXT", [])
        .u32(b"ANAM", 1)
        .u32(b"ALST", SPEAKER_ALIAS as u32)
        .zstring(b"ALID", "Speaker")
        // Optional, Allow Reuse in Quest, Allow Reserved: filled by `ForceRefTo` only.
        .u32(b"FNAM", 0x20A)
        .raw(b"ALED", [])
}

pub fn owner_quest(world: &mut World, state: &mut MapperState, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<FormKey, ConversionError> {
    let source = FormKey { plugin: world.names.intern(MENU_SCRATCH_PLUGIN), local: 1 };
    let mut map = std::mem::take(&mut world.mapper);
    let key = Mapper { state, map: &mut map }.allocate_keyed(source, &owner_quest_key());
    world.mapper = map;
    let key = key?;
    let b = owner_quest_record(key, OWNER_EDITOR_ID);
    let rec = emitter.emit(&world.target_defs, &world.source_defs, &SchemaFlags::of(&world.target_defs), &world.names, b"QUST", &b.trec, &b.kinds);
    out.try_add(rec)?;
    Ok(key)
}

const GET_IS_ALIAS_REF: u16 = 566;
const HAS_KEYWORD: u16 = 560;
const USE_ALIASES_FLAG: u8 = 0x02;
const AFTER_ALIAS_KEYWORDS: [&Sig; 16] = [b"COCT", b"CNTO", b"COED", b"SPOR", b"OCOR", b"GWOR", b"ECOR", b"ALLA", b"ALDN", b"ALFV", b"ALDI", b"ALSP", b"ALFC", b"ALPC", b"VTCK", b"ALED"];

/// FO4 runs a condition's aliases against the quest that owns its INFO, and the menu's INFOs sit on the menu
/// quest, so a choice's alias conditions would read the menu quest's aliases. `GetIsAliasRef(alias)` becomes
/// `HasKeyword` of a keyword the choice quest's alias applies while filled; a clause with any other alias
/// condition drops, so the option shows rather than never.
struct AliasKeywords<'p> {
    prefix: &'p str,
    keywords: FxHashMap<(u32, u32), Option<u32>>,
    quests: FxHashMap<u32, Rec>,
}

impl AliasKeywords<'_> {
    fn rebind(&mut self, host: &mut impl MenuOutput, quest: Option<u32>, clauses: Vec<Clause>) -> Vec<Clause> {
        clauses.into_iter().filter_map(|clause| clause.into_iter().map(|c| self.rebind_condition(host, quest, c)).collect::<Option<Clause>>()).collect()
    }

    /// What the source game tests for every response of `quest`, on the speaker: the quest runs and passes its dialogue
    /// conditions. A line the menu writes sits on the always-running menu quest instead.
    fn quest_tests(&mut self, host: &mut impl MenuOutput, quest: Option<u32>) -> Vec<Clause> {
        let Some(raw) = quest else { return Vec::new() };
        let mut tests = vec![vec![Condition::new(GET_QUEST_RUNNING, raw)]];
        if let Some(rec) = host.read(raw) {
            tests.extend(self.rebind(host, quest, clauses(&dialogue_conditions(rec))));
        }
        tests
    }

    fn rebind_condition(&mut self, host: &mut impl MenuOutput, quest: Option<u32>, mut c: Condition) -> Option<Condition> {
        if !conv_rules_fo76::raw_formids::ctda::condition_reads_owner_alias(c.ctda()) {
            return Some(c);
        }
        if c.function() != GET_IS_ALIAS_REF || c.run_on() == 5 {
            return None;
        }
        let keyword = self.keyword(host, quest?, c.param1())?;
        let data = &mut c.subs[0].data;
        data[0] &= !USE_ALIASES_FLAG;
        data[8..10].copy_from_slice(&HAS_KEYWORD.to_le_bytes());
        data[12..16].copy_from_slice(&keyword.to_le_bytes());
        Some(c)
    }

    fn keyword(&mut self, host: &mut impl MenuOutput, quest: u32, alias: u32) -> Option<u32> {
        if let Some(&keyword) = self.keywords.get(&(quest, alias)) {
            return keyword;
        }
        let keyword = self.add_keyword(host, quest, alias);
        self.keywords.insert((quest, alias), keyword);
        keyword
    }

    fn add_keyword(&mut self, host: &mut impl MenuOutput, quest: u32, alias: u32) -> Option<u32> {
        if !self.quests.contains_key(&quest) {
            self.quests.insert(quest, host.read(quest)?);
        }
        let rec = self.quests.get_mut(&quest)?;
        let start = rec.subs.iter().position(|s| s.sig == *b"ALST" && s.data.get(..4) == Some(&alias.to_le_bytes()[..]))?;
        let end = start + rec.subs[start..].iter().position(|s| s.sig == *b"ALED")?;
        // The quest by its EditorID: its output id may be a converter id.
        let quest_name = rec.first(b"EDID").map(|d| String::from_utf8_lossy(d.split(|b| *b == 0).next().unwrap_or_default()).into_owned()).filter(|name| !name.is_empty())?;
        let key = host.allocate_keyed(&ConverterKey::new("KYWD.menu_alias", format_args!("{quest_name}|{alias}"))).ok()?;
        host.add(B::new(b"KYWD", key).zstring(b"EDID", &format!("{}_Alias_{quest_name}_{alias}", self.prefix)).u32(b"TNAM", 0), Parent::TopLevel).ok()?;
        let raw = host.raw(key);
        match (start..end).find(|&i| rec.subs[i].sig == *b"KWDA") {
            Some(kwda) => {
                rec.subs[kwda].data.extend(raw.to_le_bytes());
                let count = (rec.subs[kwda].data.len() / 4) as u32;
                if let Some(ksiz) = (start..kwda).rev().find(|&i| rec.subs[i].sig == *b"KSIZ") {
                    rec.subs[ksiz].data = count.to_le_bytes().to_vec();
                }
            }
            None => {
                let at = (start..=end).find(|&i| AFTER_ALIAS_KEYWORDS.contains(&&rec.subs[i].sig)).unwrap_or(end);
                rec.subs.insert(at, Sub { sig: *b"KWDA", data: raw.to_le_bytes().to_vec() });
                rec.subs.insert(at, Sub { sig: *b"KSIZ", data: 1u32.to_le_bytes().to_vec() });
            }
        }
        Some(raw)
    }

    fn into_quests(self) -> Vec<Rec> {
        let mut quests: Vec<Rec> = self.quests.into_values().collect();
        quests.sort_unstable_by_key(|q| q.form_id);
        quests
    }
}

struct Menu {
    parts: Vec<Vec<u32>>,
    scene: FormKey,
}

struct ListOption {
    id: String,
    text: String,
    clauses: Vec<Clause>,
    said: Option<u16>,
}

struct HelloCopy {
    info: u32,
    enam: Vec<u8>,
    vmad: Vec<Sub>,
    response: Vec<Sub>,
    clauses: Vec<Clause>,
}

impl HelloCopy {
    fn record(&self, key: FormKey, speakers: u32, scene: u32) -> B {
        let mut b = B::new(b"INFO", key);
        for sub in &self.vmad {
            b = b.raw(&sub.sig, sub.data.clone());
        }
        b = b.raw(b"ENAM", self.enam.clone());
        for sub in &self.response {
            b = b.raw(&sub.sig, sub.data.clone());
        }
        let b = write_clauses(b, &[vec![Condition::new(IS_IN_LIST, speakers)]]);
        write_clauses(b, &self.clauses).u32(b"TSCE", scene).u32(b"ALFA", SPEAKER_ALIAS as u32)
    }
}

fn spoken(host: &impl MenuOutput, raw: u32, rec: &Rec) -> Vec<Sub> {
    let shared = rec.first(b"DNAM").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap())).and_then(|s| Some((s, host.read(s)?)));
    let (voice, lines) = match &shared {
        Some((shared, rec)) => (*shared, rec),
        None => (raw, rec),
    };
    let iovr = Sub { sig: *b"IOVR", data: format!("{:08X}\0", voice & 0x00FF_FFFF).into_bytes() };
    std::iter::once(iovr).chain(lines.subs.iter().filter(|s| RESPONSE_SUBS.contains(&&s.sig)).cloned()).collect()
}

const STARTS_ENABLED: u8 = 0x10;

/// FO4 finds a shared response (`DNAM`) once, when the sharing one loads, and only if the shared one's quest has loaded
/// its dialogue (Starts Enabled); otherwise the line is silent and runs no fragment. A response sharing another quest's
/// that is not Starts Enabled carries the lines itself instead, voiced by the shared one's files.
fn inline_dormant_shared_responses(host: &mut impl MenuOutput, source: &MenuSource) {
    let mut quest_of: FxHashMap<u32, u32> = FxHashMap::default();
    for (&topic, infos) in &source.infos_by_topic {
        let Some(dial) = host.target(topic).and_then(|raw| host.read(raw)) else { continue };
        let Some(quest) = dial.first(b"QNAM").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap())) else { continue };
        quest_of.extend(infos.iter().filter_map(|&info| host.target(info)).map(|raw| (raw, quest)));
    }
    let mut infos: Vec<u32> = quest_of.keys().copied().collect();
    infos.sort_unstable();
    let mut edits = Vec::new();
    for raw in infos {
        let Some(mut rec) = host.read(raw) else { continue };
        let Some(at) = rec.subs.iter().position(|s| s.sig == *b"DNAM" && s.data.len() == 4) else { continue };
        let shared = u32::from_le_bytes(rec.subs[at].data[..4].try_into().unwrap());
        let Some(&owner) = quest_of.get(&shared) else { continue };
        let loaded = host.read(owner).and_then(|q| q.first(b"DNAM").and_then(|d| d.first().copied())).is_some_and(|f| f & STARTS_ENABLED != 0);
        if owner == quest_of[&raw] || loaded || rec.subs.iter().any(|s| s.sig == *b"IOVR" || RESPONSE_SUBS.contains(&&s.sig)) {
            continue;
        }
        let lines = spoken(host, raw, &rec);
        rec.subs.splice(at..=at, lines);
        edits.push(rec);
    }
    host.commit(edits);
}

fn hello_copies(host: &mut impl MenuOutput, source: &MenuSource, alias_keywords: &mut AliasKeywords<'_>) -> Vec<HelloCopy> {
    let u32_of = |d: &[u8]| d.get(..4).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
    let mut topics: Vec<(u8, f32, u32, Option<u32>)> = source
        .hellos
        .iter()
        .filter_map(|&topic| {
            let dial = host.read(host.target(topic)?)?;
            let quest = dial.first(b"QNAM").and_then(u32_of);
            let quest_priority = quest.and_then(|q| host.read(q)).and_then(|q| q.first(b"DNAM").and_then(|d| d.get(2).copied())).unwrap_or(0);
            let priority = dial.first(b"PNAM").and_then(u32_of).map_or(50.0, f32::from_bits);
            Some((quest_priority, priority, topic, quest))
        })
        .collect();
    topics.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)).then(a.2.cmp(&b.2)));
    let mut copies: Vec<HelloCopy> = Vec::new();
    for (_, _, topic, quest) in topics {
        let tests = alias_keywords.quest_tests(host, quest);
        let first = copies.len();
        for &info in source.infos_by_topic.get(&topic).map(Vec::as_slice).unwrap_or_default() {
            let Some(raw) = host.target(info) else { continue };
            let Some(rec) = host.read(raw) else { continue };
            let mut enam = rec.first(b"ENAM").map_or_else(Vec::new, <[u8]>::to_vec);
            enam.resize(4, 0);
            enam[0] = enam[0] & !(START_SCENE_ON_END | END_RUNNING_SCENE) | REQUIRES_PLAYER_ACTIVATION | START_SCENE_ON_END;
            let mut clauses = alias_keywords.rebind(host, quest, clauses(&conditions(&rec)));
            let missing: Vec<Clause> = tests.iter().filter(|t| !clauses.iter().any(|c| same_clause(c, t))).cloned().collect();
            clauses.extend(missing);
            let response = spoken(host, raw, &rec);
            copies.push(HelloCopy { info, enam, vmad: rec.subs.iter().filter(|s| s.sig == *b"VMAD").cloned().collect(), response, clauses });
        }
        if let Some(last) = copies[first..].last_mut().filter(|c| c.enam[0] & RANDOM != 0) {
            last.enam[0] |= RANDOM_END;
        }
    }
    copies
}

const MENU_SCRATCH_PLUGIN: &str = "__b21_dialogue_menu__";

pub fn synthesize(world: &mut World, state: &mut MapperState, owner: FormKey, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<Vec<String>, ConversionError> {
    let source = MenuSource::skyrim(&world.source);
    with_output(world, state, out, emitter, |_, host| build(host, &source, &SKYRIM, owner))
}

/// Runs `add` with the output that takes generated topics, lines and scenes after the quest children are written.
pub fn with_output<R>(
    world: &mut World, state: &mut MapperState, out: &mut conv_core::world::World, emitter: &mut Emitter,
    add: impl FnOnce(&World, &mut WorldOutput) -> Result<R, ConversionError>,
) -> Result<R, ConversionError> {
    let mut map = std::mem::take(&mut world.mapper);
    let world_ref: &World = world;
    let result = {
        let cx = Ctx { world: world_ref, tflags: SchemaFlags::of(&world_ref.target_defs), emitter, mapper: Mapper { state, map: &mut map }, placement: Placement::default() };
        add(world_ref, &mut WorldOutput { cx, out })
    };
    world.mapper = map;
    result
}

pub fn build(host: &mut impl MenuOutput, source: &MenuSource, names: &MenuNames, owner: FormKey) -> Result<Vec<String>, ConversionError> {
    let MenuNames { prefix, tag } = *names;
    let mut warnings = Vec::new();
    let infos_by_topic = &source.infos_by_topic;
    // A goodbye ends the conversation whatever it links to: FNV's Goodsprings greetings are all Goodbye-flagged.
    let links: FxHashMap<u32, (bool, Vec<u32>)> = source.links.iter().filter(|(info, _)| !source.barks.contains(info)).map(|(&info, (goodbye, next))| (info, (*goodbye, if *goodbye { Vec::new() } else { next.clone() }))).collect();
    let links = &links;
    let top_level = &source.top_level;
    let blocking = &source.blocking;

    let mut choice_topics: Vec<u32> = top_level.clone();
    choice_topics.extend(links.iter().filter(|(info, _)| !source.continues.contains(info)).flat_map(|(_, (_, l))| l.iter().copied()));
    choice_topics.sort_unstable();
    choice_topics.dedup();
    let owner_raw = host.raw(owner);
    let mut options: FxHashMap<u32, Vec<ListOption>> = FxHashMap::default();
    let mut answer_scene: FxHashMap<u32, u32> = FxHashMap::default();
    let mut alias_keywords = AliasKeywords { prefix, keywords: FxHashMap::default(), quests: FxHashMap::default() };
    let mut said_stages = 0;
    for &topic_id in &choice_topics {
        let Some(topic_raw) = host.target(topic_id) else { continue };
        let Some(mut dial) = host.read(topic_raw) else { continue };
        let full = dial.subs.iter().find(|s| s.sig == *b"FULL").map(|s| s.data.clone());
        let quest = dial.subs.iter().find(|s| s.sig == *b"QNAM" && s.data.len() == 4).map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap()));
        let mut variants: Vec<(Vec<u8>, Vec<Vec<Clause>>, bool, u32)> = Vec::new();
        for &info in infos_by_topic.get(&topic_id).map(Vec::as_slice).unwrap_or_default() {
            let Some(rec) = host.target(info).and_then(|raw| host.read(raw)) else { continue };
            let Some(prompt) = rec.subs.iter().find(|s| s.sig == *b"RNAM").map(|s| s.data.clone()).or_else(|| full.clone()) else { continue };
            let answer = alias_keywords.rebind(host, quest, clauses(&conditions(&rec).iter().map(Condition::for_player).collect::<Vec<_>>()));
            match variants.iter_mut().find(|(p, _, _, _)| *p == prompt) {
                // shortcut: the menu line cannot tell which of a prompt's answers the topic then says, so only a lone
                // Say Once answer is marked said; one option per answer would mark them all.
                Some((_, answers, once, _)) => {
                    answers.push(answer);
                    *once = false;
                }
                None => variants.push((prompt, vec![answer], said_once(&rec), info)),
            }
        }
        let known = source.known.get(&topic_id).map(|&global| Condition::new(GET_GLOBAL_VALUE, global));
        let quest_tests = player_side(&alias_keywords.quest_tests(host, quest));
        let mut list = Vec::new();
        let mut earlier: Vec<Vec<Clause>> = Vec::new();
        for (prompt, answers, once, first) in variants {
            let Some(text) = host.text(&prompt).filter(|text| !text.trim().is_empty()) else { continue };
            let said = once.then_some(FIRST_SAID_STAGE + said_stages as u16);
            said_stages += usize::from(once);
            let mut visible = any_of(&answers);
            visible.extend(said.map(|stage| vec![not_said(owner_raw, stage)]));
            let mut option_clauses = visible.clone();
            // XDI shows every passing option where the engine would play only the first of the topic's prompts.
            option_clauses.extend(earlier.iter().filter_map(|e| not(e)).flatten());
            for clause in known.iter().map(|c| vec![c.for_player()]).chain(quest_tests.iter().cloned()) {
                if !option_clauses.iter().any(|c| same_clause(c, &clause)) {
                    option_clauses.push(clause);
                }
            }
            let always = visible.is_empty();
            earlier.push(visible);
            list.push(ListOption { id: source.form(first)?, text, clauses: option_clauses, said });
            if always {
                break;
            }
        }
        if list.is_empty() {
            warnings.push(format!("{tag}_dialogue_choice_without_prompt:{topic_id:06X}"));
            continue;
        }
        let form = source.form(topic_id)?;
        let answer = say_scene(host, &ConverterKey::new("SCEN.menu_answer", &form), &format!("{prefix}_Answer_{}", object_id(&form)), owner_raw, topic_raw)?;
        answer_scene.insert(topic_id, host.raw(answer));
        topic_data(&mut dial, SCENE_TOPIC);
        host.commit(vec![dial]);
        options.insert(topic_id, list);
    }
    // Invisible Continue: the speaker goes straight on to the first linked topic, no menu (a long speech, often
    // with the fragment that sets the quest stage). shortcut: Skyrim says the first linked topic with a passing
    // response; 19 of 1,480 Skyrim responses link two, and only the first is said.
    let mut continue_scene: FxHashMap<u32, u32> = FxHashMap::default();
    let mut continued: Vec<u32> = Vec::new();
    let mut continues: Vec<u32> = source.continues.iter().copied().collect();
    continues.sort_unstable();
    for info in continues {
        let Some(&topic_id) = links.get(&info).and_then(|(_, next)| next.iter().find(|t| host.target(**t).is_some())) else { continue };
        let scene = match answer_scene.get(&topic_id) {
            Some(&scene) => scene,
            None => {
                let Some(topic_raw) = host.target(topic_id) else { continue };
                let Some(mut dial) = host.read(topic_raw) else { continue };
                let form = source.form(topic_id)?;
                let scene = say_scene(host, &ConverterKey::new("SCEN.menu_continue", &form), &format!("{prefix}_Continue_{}", object_id(&form)), owner_raw, topic_raw)?;
                let scene = host.raw(scene);
                answer_scene.insert(topic_id, scene);
                topic_data(&mut dial, SCENE_TOPIC);
                host.commit(vec![dial]);
                continued.push(topic_id);
                scene
            }
        };
        continue_scene.insert(info, scene);
    }
    let hellos = hello_copies(host, source, &mut alias_keywords);
    host.commit(alias_keywords.into_quests());
    inline_dormant_shared_responses(host, source);

    let mut menus: Vec<Menu> = Vec::new();
    let mut menu_of: FxHashMap<Vec<Vec<u32>>, usize> = FxHashMap::default();
    let mut menu = |host: &mut dyn MenuOutput, parts: Vec<Vec<u32>>| -> Result<Option<usize>, ConversionError> {
        let mut seen = FxHashSet::default();
        let parts: Vec<Vec<u32>> = parts.into_iter().map(|part| part.into_iter().filter(|t| options.contains_key(t) && seen.insert(*t)).collect::<Vec<u32>>()).filter(|part| !part.is_empty()).collect();
        if parts.is_empty() {
            return Ok(None);
        }
        if let Some(&i) = menu_of.get(&parts) {
            return Ok(Some(i));
        }
        let identity = parts.iter().map(|part| source.forms_of(part)).collect::<Result<Vec<_>, _>>()?.join(";");
        let scene = host.allocate_keyed(&ConverterKey::new("SCEN.menu", identity))?;
        menus.push(Menu { parts: parts.clone(), scene });
        menu_of.insert(parts, menus.len() - 1);
        Ok(Some(menus.len() - 1))
    };
    let mut by_speaker: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    let mut generic = Vec::new();
    for &topic_id in top_level {
        let speakers: Option<FxHashSet<u32>> = infos_by_topic.get(&topic_id).map(|infos| {
            infos.iter().filter_map(|&i| host.target(i).and_then(|raw| host.read(raw))).map(|r| required_speakers(&conditions(&r))).fold(Some(FxHashSet::default()), |acc, s| {
                let mut acc = acc?;
                if s.is_empty() {
                    return None;
                }
                acc.extend(s);
                Some(acc)
            })
        }).flatten();
        match speakers {
            Some(speakers) if !speakers.is_empty() => speakers.into_iter().for_each(|s| by_speaker.entry(s).or_default().push(topic_id)),
            _ => generic.push(topic_id),
        }
    }
    let mut greeting_menus: Vec<(Option<u32>, usize)> = Vec::new();
    let mut speakers: Vec<u32> = by_speaker.keys().copied().collect();
    speakers.sort_unstable();
    for speaker in speakers {
        if let Some(m) = menu(host, vec![by_speaker[&speaker].clone(), generic.clone()])? {
            greeting_menus.push((Some(speaker), m));
        }
    }
    if let Some(m) = menu(host, vec![generic.clone()])? {
        greeting_menus.push((None, m));
    }
    let mut link_menus: Vec<(u32, usize)> = Vec::new();
    let mut linked: Vec<(&u32, &(bool, Vec<u32>))> = links.iter().filter(|(info, (_, l))| !l.is_empty() && !continue_scene.contains_key(info)).collect();
    linked.sort_unstable_by_key(|(local, _)| **local);
    for (&info, (_, l)) in linked {
        if let Some(m) = menu(host, vec![l.clone()])? {
            link_menus.push((info, m));
        }
    }

    let npcs: Vec<u32> = source.npcs.iter().filter_map(|&local| host.target(local)).collect();
    let speaker_forms: FxHashMap<u32, String> = source.npcs.iter().filter_map(|&local| Some((host.target(local)?, source.form(local).ok()?))).collect();
    let speaker_id = |speaker: &Option<u32>| match speaker {
        Some(npc) => speaker_forms.get(npc).cloned().unwrap_or_else(|| format!("{npc:08X}")),
        None => "generic".to_string(),
    };
    let list = host.allocate_keyed(&ConverterKey::new("FLST.singleton", "DialogueSpeakers"))?;
    let mut flst = B::new(b"FLST", list).zstring(b"EDID", &format!("{prefix}_DialogueSpeakers"));
    for npc in &npcs {
        flst = flst.u32(b"LNAM", *npc);
    }
    host.add(flst, Parent::TopLevel)?;
    let list_raw = host.raw(list);
    let entries = greeting_menus.iter().map(|(speaker, m)| if speaker.is_some() { 1 } else { menus[*m].parts.iter().flatten().map(|t| options[t].len()).sum() }).sum();
    let greeting = topic(host, &menu_key("DialogueMenuGreeting"), &format!("{prefix}_DialogueMenuGreeting"), owner, GREETING_TOPIC, entries + hellos.len())?;
    let hub_topic = topic(host, &menu_key("DialogueMenuReturn"), &format!("{prefix}_DialogueMenuReturn"), owner, SCENE_TOPIC, greeting_menus.len())?;
    // The Hello copies come first (an INFO without `PNAM` loads after the topic's earlier ones, `TESTopic::InsertInfo`)
    // and start a scene saying the openers: one whose responses all fail ends its action (`BGSSceneActionDialogue::
    // UpdateAction`), so an NPC with no option says hello only, as in Skyrim. The silent openers follow for NPCs
    // with no Hello.
    let open_topic = if hellos.is_empty() { None } else { Some(topic(host, &menu_key("DialogueMenuOpen"), &format!("{prefix}_DialogueMenuOpen"), owner, SCENE_TOPIC, entries)?) };
    if let Some(open_topic) = open_topic {
        let open_topic_raw = host.raw(open_topic);
        let open_scene = say_scene(host, &ConverterKey::new("SCEN.menu", "DialogueMenuOpenScene"), &format!("{prefix}_DialogueMenuOpenScene"), owner_raw, open_topic_raw)?;
        let open_scene_raw = host.raw(open_scene);
        for hello in &hellos {
            let key = host.allocate_keyed(&ConverterKey::new("INFO.menu_hello", source.form(hello.info)?))?;
            host.add(hello.record(key, list_raw, open_scene_raw), Parent::Topic(greeting))?;
        }
    }
    let openers = [(Some(greeting), REQUIRES_PLAYER_ACTIVATION, "greeting"), (open_topic, 0, "open")];
    for (speaker, m) in &greeting_menus {
        let first = host.raw(menus[*m].scene);
        let condition = match speaker {
            Some(npc) => Condition::new(GET_IS_ID, *npc),
            None => Condition::new(IS_IN_LIST, list_raw),
        };
        let named = speaker.is_some();
        let speaker = speaker_id(speaker);
        menu_opener(host, &format!("return|{speaker}"), hub_topic, 0, &condition, &[], first)?;
        if named {
            for (topic, flags, role) in openers {
                if let Some(topic) = topic {
                    menu_opener(host, &format!("{role}|{speaker}"), topic, flags, &condition, &[], first)?;
                }
            }
            continue;
        }
        for option in menus[*m].parts.iter().flatten().flat_map(|t| &options[t]) {
            let npc_side = player_side(&option.clauses);
            for (topic, flags, role) in openers {
                if let Some(topic) = topic {
                    menu_opener(host, &format!("{role}|{speaker}|{}", option.id), topic, flags, &condition, &npc_side, first)?;
                }
            }
        }
    }
    let hub_topic_raw = host.raw(hub_topic);
    let hub = say_scene(host, &ConverterKey::new("SCEN.menu", "DialogueMenuHub"), &format!("{prefix}_DialogueMenuHub"), owner_raw, hub_topic_raw)?;
    let hub_raw = host.raw(hub);

    // The way out when every choice fails: with no NPC line and no next scene the player's line ends the scene.
    let exit = topic(host, &menu_key("MenuExit"), &format!("{prefix}_MenuExit"), owner, SCENE_TOPIC, 1)?;
    let exit_info = host.allocate_keyed(&ConverterKey::new("INFO.menu", "MenuExit"))?;
    let b = response(B::new(b"INFO", exit_info).raw(b"ENAM", [END_RUNNING_SCENE, 0, 0, 0]), "Goodbye.").lstring(b"RNAM", "Goodbye.");
    host.add(b, Parent::Topic(exit))?;
    let exit_raw = host.raw(exit);

    let mut lists: FxHashMap<&[u32], (u32, u32)> = FxHashMap::default();
    for part in menus.iter().flat_map(|m| &m.parts) {
        if lists.contains_key(part.as_slice()) {
            continue;
        }
        let count = part.iter().map(|t| options[t].len()).sum();
        let index = lists.len();
        let identity = source.forms_of(part)?;
        let player = topic(host, &ConverterKey::new("DIAL.menu_list", format_args!("{identity}|player")), &format!("{prefix}_MenuList_{index}"), owner, SCENE_TOPIC, count)?;
        let npc = topic(host, &ConverterKey::new("DIAL.menu_list", format_args!("{identity}|npc")), &format!("{prefix}_MenuAnswers_{index}"), owner, SCENE_TOPIC, count)?;
        let (mut previous_player, mut previous_npc) = (0, 0);
        for topic_id in part {
            for option in &options[topic_id] {
                let line = |role: &str| ConverterKey::new("INFO.menu_list", format_args!("{identity}|{}|{role}", option.id));
                let (player_key, npc_key) = (host.allocate_keyed(&line("player"))?, host.allocate_keyed(&line("npc"))?);
                let b = write_clauses(response(with_previous(B::new(b"INFO", player_key).raw(b"ENAM", [0u8; 4]), previous_player), &option.text), &option.clauses).lstring(b"RNAM", &option.text);
                host.add(b, Parent::Topic(player))?;
                let mut b = response(with_previous(B::new(b"INFO", npc_key).raw(b"ENAM", [START_SCENE_ON_END, 0, 0, 0]), previous_npc), " ").u32(b"TSCE", answer_scene[topic_id]).u32(b"ALFA", SPEAKER_ALIAS as u32);
                if option.said.is_some() {
                    b = b.raw(b"TIQS", tiqs(option.said, None));
                }
                host.add(b, Parent::Topic(npc))?;
                (previous_player, previous_npc) = (host.raw(player_key), host.raw(npc_key));
            }
        }
        lists.insert(part, (host.raw(player), host.raw(npc)));
    }
    add_said_stages(host, owner, said_stages);

    // Unused slots. Every slot of both families names a real topic: XDI walks all eight with no null check.
    let mut pads = Vec::new();
    for slot in 0..SLOTS.len() {
        let player = topic(host, &menu_key(&format!("MenuPad_{slot}_Player")), &format!("{prefix}_MenuPad_{slot}_Player"), owner, SCENE_TOPIC, 0)?;
        let npc = topic(host, &menu_key(&format!("MenuPad_{slot}_Npc")), &format!("{prefix}_MenuPad_{slot}_Npc"), owner, SCENE_TOPIC, 0)?;
        pads.push((host.raw(player), host.raw(npc)));
    }

    for (index, m) in menus.iter().enumerate() {
        let keyword = host.xdi_keyword().ok_or_else(|| ConversionError::Missing(format!("{tag} dialogue menu needs {XDI_MASTER_NAME} as a master of the output")))?;
        let mut slots = pads.clone();
        if !m.parts.iter().flatten().flat_map(|t| &options[t]).any(|option| is_goodbye(&option.text)) {
            slots[SLOTS.len() - 1].0 = exit_raw;
        }
        for (slot, part) in m.parts.iter().enumerate() {
            slots[slot] = lists[part.as_slice()];
        }
        let mut b = scene(B::new(b"SCEN", m.scene).zstring(b"EDID", &format!("{prefix}_Menu_{index}")), 0x1824)
            .u16(b"ANAM", 3)
            .zstring(b"NAM0", "")
            .u32(b"ALID", SPEAKER_ALIAS as u32)
            .u32(b"INAM", 1)
            // Face Target, Headtrack Player, Camera Speaker Target.
            .u32(b"FNAM", 0x0022_8000)
            .u32(b"SNAM", 0)
            .u32(b"ENAM", 0);
        for (slot, (player, _)) in slots.iter().enumerate() {
            b = b.u32(SLOTS[slot].0, *player);
        }
        for (slot, (_, npc)) in slots.iter().enumerate() {
            b = b.u32(SLOTS[slot].1, *npc);
        }
        let b = b.u32(b"DTGT", SPEAKER_ALIAS as u32).raw(b"ANAM", []);
        host.add(scene_tail(b, owner_raw, Some(keyword)), Parent::Quest)?;
    }

    let mut next_scene: FxHashMap<u32, u32> = continue_scene;
    for (info, m) in link_menus {
        next_scene.insert(info, host.raw(menus[m].scene));
    }
    let returning: FxHashSet<u32> = options.keys().chain(blocking).chain(&continued).copied().collect();
    for topic_id in &returning {
        for &info in infos_by_topic.get(topic_id).map(Vec::as_slice).unwrap_or_default() {
            let goodbye = links.get(&info).is_some_and(|(goodbye, _)| *goodbye);
            if !goodbye && !source.barks.contains(&info) {
                next_scene.entry(info).or_insert(hub_raw);
            }
        }
    }
    let mut edits = Vec::new();
    let mut linked = 0;
    // A line a package has its speaker say comes without the player's activation: with the flag the engine finds no line
    // to say. A speaker whose scene is running says it only as a ForceGreet Hello (`Actor::StartGreetingPlayer`). Gerdur
    // walked up to the player in Riverwood, said nothing, and MQ102 never went on.
    let topics_of = |package: &u32| source.force_greet_topics.get(package).into_iter().flatten().copied();
    let package_topics: FxHashSet<u32> = source.force_greet_topics.keys().flat_map(topics_of).collect();
    let force_greets: FxHashSet<u32> = source.scene_packages.iter().flat_map(topics_of).flat_map(|t| infos_by_topic.get(&t).into_iter().flatten().copied()).collect();
    let greetings: FxHashSet<u32> = blocking.iter().filter(|t| !options.contains_key(t) && !package_topics.contains(t)).flat_map(|t| infos_by_topic.get(t).map(Vec::as_slice).unwrap_or_default()).copied().collect();
    let mut responses: Vec<u32> = next_scene.keys().chain(&greetings).chain(&force_greets).copied().collect();
    responses.sort_unstable();
    responses.dedup();
    for info in responses {
        let Some(raw) = host.target(info) else { continue };
        let Some(mut rec) = host.read(raw) else { continue };
        if let Some(&scene) = next_scene.get(&info) {
            rec.start_scene_on_end(scene, Some(SPEAKER_ALIAS as u32));
            linked += 1;
        }
        if greetings.contains(&info) {
            if let Some(enam) = rec.subs.iter_mut().find(|s| s.sig == *b"ENAM" && !s.data.is_empty()) {
                enam.data[0] |= REQUIRES_PLAYER_ACTIVATION;
            }
        }
        if force_greets.contains(&info) {
            if let Some(enam) = rec.subs.iter_mut().find(|s| s.sig == *b"ENAM" && !s.data.is_empty()) {
                enam.data[0] |= FORCE_GREET_HELLO;
            }
        }
        edits.push(rec);
    }
    for topic_id in blocking {
        if let Some(mut dial) = host.target(*topic_id).and_then(|raw| host.read(raw)) {
            topic_data(&mut dial, GREETING_TOPIC);
            edits.push(dial);
        }
    }
    warnings.push(format!(
        "{tag}_dialogue_menu:choices={} menus={} greeting_speakers={} responses_linked={} blocking_greetings={} hello_greetings={}",
        options.len(),
        menus.len(),
        greeting_menus.len(),
        linked,
        blocking.len(),
        hellos.len()
    ));
    host.commit(edits);
    Ok(warnings)
}

/// A spoken response (FO4 `TRDA`: Neutral emotion, response 1, no camera aliases); `" "` for a silent line.
/// XDI skips a player INFO without one and lists its `NAM1`.
pub fn response(b: B, text: &str) -> B {
    let mut trda = 0x000D_755Du32.to_le_bytes().to_vec();
    trda.extend([1, 0, 0, 0, 0, 1, 0, 0]);
    trda.extend([0xFF; 8]);
    b.raw(b"TRDA", trda).lstring(b"NAM1", text).zstring(b"NAM2", "").zstring(b"NAM3", "").zstring(b"NAM4", "")
}

fn menu_opener(host: &mut impl MenuOutput, identity: &str, topic: FormKey, flags: u8, condition: &Condition, clauses: &[Clause], scene: u32) -> Result<(), ConversionError> {
    let key = host.allocate_keyed(&ConverterKey::new("INFO.menu_opener", identity))?;
    let b = response(B::new(b"INFO", key).raw(b"ENAM", [START_SCENE_ON_END | flags, 0, 0, 0]), " ").raw(b"CTDA", condition.subs[0].data.clone());
    let b = write_clauses(b, clauses).u32(b"TSCE", scene).u32(b"ALFA", SPEAKER_ALIAS as u32);
    host.add(b, Parent::Topic(topic))
}

pub fn with_previous(b: B, previous: u32) -> B {
    if previous == 0 { b } else { b.u32(b"PNAM", previous) }
}

fn object_id(form: &str) -> &str {
    form.rsplit(':').next().unwrap_or(form)
}

fn say_scene(host: &mut impl MenuOutput, key: &ConverterKey, editor_id: &str, owner_raw: u32, topic_raw: u32) -> Result<FormKey, ConversionError> {
    let key = host.allocate_keyed(key)?;
    // Has Player Dialogue (0x20) though only the NPC speaks: a response that starts a scene without it ends the scene
    // its speaker is in, with it that scene pauses until the talk is over (`TESTopicInfo::StartScene`). 0x800 keeps the
    // dialogue in the player's view, as for the menu scenes.
    let b = scene(B::new(b"SCEN", key).zstring(b"EDID", editor_id), 0x1824)
        .u16(b"ANAM", 0)
        .zstring(b"NAM0", "")
        .u32(b"ALID", SPEAKER_ALIAS as u32)
        .u32(b"INAM", 1)
        .u32(b"FNAM", 0)
        .u32(b"SNAM", 0)
        .u32(b"ENAM", 0)
        .u32(b"DATA", topic_raw)
        .raw(b"ANAM", []);
    host.add(scene_tail(b, owner_raw, None), Parent::Quest)?;
    Ok(key)
}

fn scene(b: B, flags: u32) -> B {
    b.u32(b"FNAM", flags)
        .raw(b"HNAM", [])
        .zstring(b"NAM0", "")
        .raw(b"NEXT", [])
        .raw(b"NEXT", [])
        .u32(b"WNAM", 350)
        .raw(b"HNAM", [])
        .u32(b"ALID", SPEAKER_ALIAS as u32)
        .u32(b"LNAM", 0)
        // Death End, Combat End. Dialogue Pause would hold the scene while its speaker talks to the player.
        .u32(b"DNAM", 0x0A)
}

fn scene_tail(b: B, owner_raw: u32, keyword: Option<u32>) -> B {
    let b = b.u32(b"PNAM", owner_raw).u32(b"INAM", 1).raw(b"VNAM", [3u32; 4].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
    let b = match keyword {
        Some(keyword) => b.u32(b"KSIZ", 1).u32(b"KWDA", keyword),
        None => b,
    };
    b.u32(b"XNAM", 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GET_IN_FACTION: u16 = 71;

    #[test]
    fn a_response_starts_its_next_scene_natively_and_forces_the_speaker() {
        let mut response = Rec {
            sig: *b"INFO", form_id: 0, flags: 0, version_control: 0, form_version: 131, version2: 0,
            subs: [(b"ENAM", vec![4, 0, 0, 0]), (b"TRDA", vec![0; 20]), (b"NAM1", vec![]), (b"CTDA", vec![0; 32]), (b"NAM0", vec![0]), (b"INAM", vec![1, 0, 0, 0])].into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        response.start_scene_on_end(0x0100_0900, Some(0));
        let order: Vec<&Sig> = response.subs.iter().map(|s| &s.sig).collect();
        assert_eq!(order, [b"ENAM", b"TRDA", b"NAM1", b"CTDA", b"TSCE", b"ALFA", b"NAM0", b"INAM"]);
        assert_eq!(response.first(b"ENAM").unwrap()[0], 4 | START_SCENE_ON_END, "Say Once survives");
        assert_eq!(response.first(b"TSCE").unwrap(), 0x0100_0900u32.to_le_bytes());
        assert_eq!(response.first(b"ALFA").unwrap(), [0; 4]);
    }

    #[derive(Default)]
    struct FakeOutput {
        records: FxHashMap<u32, Rec>,
        next: u32,
        added: Vec<Vec<Sub>>,
        placed: Vec<(Sig, u32, Option<u32>)>,
        no_xdi: bool,
        ids: conv_core::converter_ids::ConverterIds,
    }

    impl FakeOutput {
        const PLUGIN: u32 = 0x0100_0000;

        fn dial(&mut self, local: u32, quest: u32) {
            self.records.insert(Self::PLUGIN | local, rec(b"DIAL", local, vec![(b"QNAM", quest.to_le_bytes().to_vec())]));
        }

        fn info(&mut self, local: u32) {
            self.records.insert(Self::PLUGIN | local, rec(b"INFO", local, vec![(b"ENAM", vec![0; 4]), (b"RNAM", b"prompt\0".to_vec())]));
        }

        fn starts_a_scene(&self, local: u32) -> bool {
            self.records[&(Self::PLUGIN | local)].has(b"TSCE")
        }
    }

    fn rec(sig: &Sig, local: u32, subs: Vec<(&Sig, Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id: FakeOutput::PLUGIN | local, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() }
    }

    impl MenuOutput for FakeOutput {
        fn allocate_keyed(&mut self, key: &ConverterKey) -> Result<FormKey, ConversionError> {
            let next = &mut self.next;
            let local = self.ids.resolve(key, "T.esp", |_| false, || {
                *next += 1;
                Some(0x8000 + *next)
            });
            Ok(FormKey { plugin: 0, local: local.map_err(ConversionError::InvalidData)? })
        }

        fn raw(&self, key: FormKey) -> u32 {
            Self::PLUGIN | key.local
        }

        fn target(&self, local: u32) -> Option<u32> {
            self.records.contains_key(&(Self::PLUGIN | local)).then_some(Self::PLUGIN | local)
        }

        fn read(&self, raw: u32) -> Option<Rec> {
            self.records.get(&raw).cloned()
        }

        fn add(&mut self, b: B, parent: Parent) -> Result<(), ConversionError> {
            let parent = if let Parent::Topic(topic) = parent { Some(topic.local) } else { None };
            self.placed.push((b.signature(), b.key().local, parent));
            self.added.push(b.plain_subs());
            Ok(())
        }

        fn commit(&mut self, recs: Vec<Rec>) {
            self.records.extend(recs.into_iter().map(|rec| (rec.form_id, rec)));
        }

        fn xdi_keyword(&self) -> Option<u32> {
            (!self.no_xdi).then_some(0x0200_0000 | XDI_SCENE_KEYWORD_FORM_ID)
        }
    }

    const NAMES: MenuNames<'static> = MenuNames { prefix: "T", tag: "test" };
    const OWNER: FormKey = FormKey { plugin: 0, local: 0x7000 };

    fn conversation_and_radio(barks: bool) -> (FakeOutput, MenuSource) {
        let mut host = FakeOutput::default();
        for topic in [0x100, 0x101, 0x200, 0x201] {
            host.dial(topic, 0x0100_0500);
        }
        for info in [0x110, 0x111, 0x112, 0x210, 0x211] {
            host.info(info);
        }
        let mut source = MenuSource { plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.extend([(0x100, vec![0x110]), (0x101, vec![0x111, 0x112]), (0x200, vec![0x210]), (0x201, vec![0x211])]);
        source.links.extend([(0x110, (false, vec![0x101])), (0x111, (false, vec![])), (0x112, (false, vec![])), (0x210, (false, vec![0x201])), (0x211, (false, vec![]))]);
        if barks {
            source.barks.extend([0x112, 0x210, 0x211]);
        }
        (host, source)
    }

    #[test]
    fn a_bark_never_starts_a_menu_scene_and_a_source_without_barks_keeps_every_hand_off() {
        let (mut host, source) = conversation_and_radio(true);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert!(host.starts_a_scene(0x110), "a response with choices opens their menu");
        assert!(host.starts_a_scene(0x111), "a choice response returns to the hub");
        for bark in [0x112, 0x210, 0x211] {
            assert!(!host.starts_a_scene(bark), "bark {bark:03X}");
        }
        let (mut host, source) = conversation_and_radio(false);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert!([0x110, 0x111, 0x112, 0x210, 0x211].into_iter().all(|info| host.starts_a_scene(info)));
    }

    /// MQ101DragonAttack's 0F7B36 (topic 0F7B2A) shares Alduin's MQ305 line 0ED35B (topic 050940); `hello` puts the
    /// same share on a Hello (topic 0x200, response 0x210).
    fn alduin_share(mq305_flags: u8, hello: bool) -> (FakeOutput, MenuSource) {
        let mut host = FakeOutput::default();
        for (quest, flags) in [(0x0500, 0), (0x0600, mq305_flags)] {
            host.records.insert(FakeOutput::PLUGIN | quest, rec(b"QUST", quest, vec![(b"DNAM", vec![flags, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0])]));
        }
        host.dial(0x0F7B2A, FakeOutput::PLUGIN | 0x0500);
        host.dial(0x050940, FakeOutput::PLUGIN | 0x0600);
        host.dial(0x200, FakeOutput::PLUGIN | 0x0500);
        let share = (FakeOutput::PLUGIN | 0x0ED35B).to_le_bytes().to_vec();
        host.records.insert(FakeOutput::PLUGIN | 0x0F7B36, rec(b"INFO", 0x0F7B36, vec![(b"ENAM", vec![0; 4]), (b"DNAM", share.clone())]));
        host.records.insert(FakeOutput::PLUGIN | 0x210, rec(b"INFO", 0x210, vec![(b"ENAM", vec![0; 4]), (b"DNAM", share)]));
        host.records.insert(FakeOutput::PLUGIN | 0x0ED35B, rec(b"INFO", 0x0ED35B, vec![(b"ENAM", vec![0; 4]), (b"TRDA", vec![1; 24]), (b"NAM1", vec![7, 0, 0, 0])]));
        let mut source = MenuSource { plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.extend([(0x0F7B2A, vec![0x0F7B36]), (0x050940, vec![0x0ED35B]), (0x200, vec![0x210])]);
        if hello {
            source.hellos.push(0x200);
        }
        (host, source)
    }

    #[test]
    fn a_line_shared_from_a_quest_whose_dialogue_is_not_loaded_is_carried() {
        let (mut host, source) = alduin_share(0, false);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let line = &host.records[&(FakeOutput::PLUGIN | 0x0F7B36)];
        assert!(!line.has(b"DNAM"));
        assert_eq!(line.first(b"IOVR").unwrap(), b"000ED35B\0", "voiced by the shared line's files");
        assert_eq!(line.first(b"NAM1").unwrap(), [7, 0, 0, 0]);
        let (mut host, source) = alduin_share(STARTS_ENABLED, false);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert!(host.records[&(FakeOutput::PLUGIN | 0x0F7B36)].has(b"DNAM"), "a Starts Enabled quest's line resolves");
    }

    /// MQ201 Delphine's outro line 03BCA4 was saved by an older Creation Kit: its Say Once + Invisible Continue sit
    /// in `DATA`, and it links its own topic 03BC8E.
    #[test]
    fn flags_saved_in_legacy_info_data_count() {
        let info = Rec {
            sig: *b"INFO", form_id: 0x03BCA4, flags: 0, version_control: 0, form_version: 40, version2: 0,
            subs: [(b"DATA", vec![0x00, 0x00, 0x44, 0x00, 0xAB, 0xAA, 0xAA, 0x3C]), (b"TCLT", 0x03BC8Eu32.to_le_bytes().to_vec())].into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let plugin = conv_core::plugin::Plugin::from_records("Skyrim.esm", &[], &[info]).unwrap();
        let source = MenuSource::skyrim(&plugin);
        assert!(source.continues.contains(&0x03BCA4));
        assert_eq!(source.links[&0x03BCA4], (false, vec![0x03BC8E]));
    }

    /// Gerdur's answers 09A03B and 0DF022 after Ralof's story are Goodbye + Invisible Continue into 0DF017, the way to
    /// the line that sends the player to the Jarl. Taken as a goodbye they dropped that link and MQ102 stalled.
    #[test]
    fn a_goodbye_that_continues_keeps_its_link() {
        let info = |form_id, flags: u8, link: Option<u32>| Rec {
            sig: *b"INFO", form_id, flags: 0, version_control: 0, form_version: 44, version2: 0,
            subs: std::iter::once((b"ENAM", vec![flags, 0, 0, 0])).chain(link.map(|l| (b"TCLT", l.to_le_bytes().to_vec()))).map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let plugin = conv_core::plugin::Plugin::from_records("Skyrim.esm", &[], &[info(0x09A03B, 0x41, Some(0x0DF017)), info(0x0100, 0x41, None), info(0x0200, 0x01, Some(0x0DF017))]).unwrap();
        let source = MenuSource::skyrim(&plugin);
        assert_eq!(source.links[&0x09A03B], (false, vec![0x0DF017]));
        assert!(source.continues.contains(&0x09A03B));
        assert!(source.links[&0x0100].0 && source.links[&0x0200].0 && source.continues.len() == 1, "a goodbye with nothing to go on to, and one that only offers choices");
    }

    /// MG01 First Lessons: Tolfdir's ward reply 021A6C (topic 021A66) is Invisible Continue into
    /// MG01TolfdirWardResponseFinal (021A65), which has no prompt and whose line 021A6A runs the stage fragment.
    /// The menu dropped the prompt-less topic, so the speech stopped and MG01 stalled.
    #[test]
    fn an_invisible_continue_says_its_linked_topic_next() {
        let mut host = FakeOutput::default();
        host.dial(0x021A66, 0x0100_0500);
        host.dial(0x021A65, 0x0100_0500);
        host.info(0x021A6C);
        host.records.insert(FakeOutput::PLUGIN | 0x021A6A, rec(b"INFO", 0x021A6A, vec![(b"ENAM", vec![0; 4])]));
        let mut source = MenuSource { top_level: vec![0x021A66], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.extend([(0x021A66, vec![0x021A6C]), (0x021A65, vec![0x021A6A])]);
        source.links.extend([(0x021A6C, (false, vec![0x021A65])), (0x021A6A, (false, vec![]))]);
        source.continues.insert(0x021A6C);
        let warnings = build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert!(!warnings.iter().any(|w| w.contains("without_prompt")), "{warnings:?}");
        let says_final = host.placed.iter().zip(&host.added).find(|((sig, _, _), subs)| sig == b"SCEN" && subs.iter().any(|s| s.sig == *b"DATA" && s.data == (FakeOutput::PLUGIN | 0x021A65).to_le_bytes()));
        let ((_, scene, _), _) = says_final.expect("a scene says the continued topic");
        assert_eq!(host.records[&(FakeOutput::PLUGIN | 0x021A6C)].first(b"TSCE").unwrap(), (FakeOutput::PLUGIN | scene).to_le_bytes());
        assert!(host.starts_a_scene(0x021A6A), "the speech's last line returns to the hub");
        assert_eq!(host.records[&(FakeOutput::PLUGIN | 0x021A65)].first(b"SNAM"), Some(&SCENE_TOPIC.2[..]), "a scene topic");
    }

    #[test]
    fn merchants_get_a_barter_choice_that_runs_vendor_info_script() {
        let mut host = FakeOutput::default();
        assert!(barter_choice(&mut host, &[0x300], &NAMES, OWNER).unwrap().is_none(), "no converted merchant, no choice");
        assert!(host.added.is_empty());
        host.records.insert(FakeOutput::PLUGIN | 0x300, rec(b"NPC_", 0x300, vec![]));
        let (dial, info) = barter_choice(&mut host, &[0x300, 0x301], &NAMES, OWNER).unwrap().unwrap();
        let written = |local: u32| host.placed.iter().position(|p| p.1 == local).map(|i| (host.placed[i].0, host.placed[i].2, host.added[i].clone())).unwrap();
        let sub = |subs: &[Sub], sig: &Sig| subs.iter().find(|s| s.sig == *sig).map(|s| s.data.clone()).unwrap();
        let list = host.placed.iter().find(|p| p.0 == *b"FLST").unwrap().1;
        let (_, _, flst) = written(list);
        assert_eq!(flst.iter().filter(|s| s.sig == *b"LNAM").map(|s| s.data.clone()).collect::<Vec<_>>(), [(FakeOutput::PLUGIN | 0x300).to_le_bytes().to_vec()]);
        let (_, _, topic) = written(dial.local);
        assert_eq!(sub(&topic, b"EDID"), b"T_Barter\0");
        assert_eq!(sub(&topic, b"QNAM"), (FakeOutput::PLUGIN | OWNER.local).to_le_bytes());
        let (sig, parent, answer) = written(info.local);
        assert_eq!((sig, parent), (*b"INFO", Some(dial.local)));
        let vmad = sub(&answer, b"VMAD");
        assert_eq!(vmad.len(), 27, "vanilla trade lines' VMAD: the one script, no fragments");
        assert_eq!(Vmad::parse(&vmad, (Game::Fo4, *b"INFO")).unwrap().scripts[0].name, b"VendorInfoScript");
        assert_eq!(sub(&answer, b"ENAM")[0], END_RUNNING_SCENE);
        assert_eq!(sub(&answer, b"RNAM"), b"Barter\0");
        let list_raw = FakeOutput::PLUGIN | list;
        let ctda = sub(&answer, b"CTDA");
        assert_eq!((u16::from_le_bytes([ctda[8], ctda[9]]), u32::from_le_bytes(ctda[12..16].try_into().unwrap()), ctda[20]), (IS_IN_LIST, list_raw, 0), "on the speaker");

        for (i, &(sig, local, _)) in host.placed.clone().iter().enumerate() {
            host.records.insert(FakeOutput::PLUGIN | local, Rec { sig, form_id: FakeOutput::PLUGIN | local, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: host.added[i].clone() });
        }
        let mut source = MenuSource { npcs: vec![0x300], top_level: vec![dial.local], plugin: "T.esm".into(), ..Default::default() };
        source.infos_by_topic.insert(dial.local, vec![info.local]);
        source.links.insert(info.local, (true, Vec::new()));
        let before = host.added.len();
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let option = host.added[before..].iter().find(|subs| subs.iter().any(|s| s.sig == *b"RNAM" && s.data == b"Barter\0") && subs.iter().any(|s| s.sig == *b"CTDA")).expect("the menu's Barter option");
        let rows: Vec<(u16, u32, u32)> = option.iter().filter(|s| s.sig == *b"CTDA").map(|s| (u16::from_le_bytes([s.data[8], s.data[9]]), u32::from_le_bytes(s.data[12..16].try_into().unwrap()), u32::from_le_bytes(s.data[20..24].try_into().unwrap()))).collect();
        assert!(rows.contains(&(IS_IN_LIST, list_raw, 1)), "shown when the speaker is a merchant: {rows:?}");
        assert!(!host.starts_a_scene(info.local), "the trade ends the conversation, no return to the hub");
    }

    /// Skyrim's `PetFramework_ParentQuest` and `DLC1NPCMentalModel` (Serana) gate their follower topics only by the
    /// quest's dialogue conditions (a faction; `GetIsAliasRef` of the follower alias): an MQ101 soldier listed them.
    #[test]
    fn a_choice_carries_its_quests_dialogue_conditions() {
        let (mut host, source) = five_choices();
        let quest = FakeOutput::PLUGIN | 0x500;
        let faction = Condition::new(GET_IN_FACTION, 0x0100_0777);
        let alias = Condition::new(GET_IS_ALIAS_REF, 0);
        let alias_record = vec![(b"ALST", 0u32.to_le_bytes().to_vec()), (b"ALID", b"Follower\0".to_vec()), (b"FNAM", vec![0; 4]), (b"VTCK", vec![0; 4]), (b"ALED", vec![])];
        let head = vec![(b"EDID", b"Q\0".to_vec()), (b"DNAM", vec![0; 12]), (b"CTDA", faction.ctda().to_vec()), (b"CTDA", alias.ctda().to_vec()), (b"NEXT", vec![]), (b"CTDA", Condition::new(GET_IS_ID, 9).ctda().to_vec())];
        host.records.insert(quest, rec(b"QUST", 0x500, [head, alias_record].concat()));
        build(&mut host, &source, &NAMES, OWNER).unwrap();

        let keyword = host.placed.iter().find(|p| p.0 == *b"KYWD").map(|p| FakeOutput::PLUGIN | p.1).expect("the follower alias's keyword");
        let options: Vec<&Vec<Sub>> = host.added.iter().filter(|subs| subs.iter().any(|s| s.sig == *b"RNAM") && subs.iter().any(|s| s.sig == *b"CTDA")).collect();
        assert_eq!(options.len(), 6, "the top-level option and the five choices");
        for subs in options {
            let rows: Vec<(u16, u32, u32)> = subs.iter().filter(|s| s.sig == *b"CTDA").map(|s| (u16::from_le_bytes([s.data[8], s.data[9]]), u32::from_le_bytes(s.data[12..16].try_into().unwrap()), u32::from_le_bytes(s.data[20..24].try_into().unwrap()))).collect();
            assert!(rows.contains(&(GET_IN_FACTION, 0x0100_0777, 1)), "the speaker's faction, read from the player's line: {rows:?}");
            assert!(rows.contains(&(HAS_KEYWORD, keyword, 1)), "the alias test through its keyword: {rows:?}");
            assert!(!rows.iter().any(|r| r.0 == GET_IS_ID), "a stage condition after NEXT is no dialogue condition");
        }
    }

    #[test]
    fn conditions_match_whatever_the_source_left_in_unused_bytes() {
        // WIKill04RivalDialgoue's 36 answers share GetInFaction with different padding; DLC1NPCMentalModel's share
        // GetVMQuestVariable rows whose string parameter is a stale pointer next to the same CIS2 name.
        let faction = |n: u8| {
            let mut c = Condition::new(GET_IN_FACTION, 0x0100_0444);
            c.subs[0].data[1..4].copy_from_slice(&[n, n ^ 0x55, 3]);
            c.subs[0].data[10..12].copy_from_slice(&[221, n]);
            c
        };
        let variable = |n: u32| {
            let mut c = Condition::new(629, 0x0100_0B56);
            c.subs[0].data[16..20].copy_from_slice(&(0x8C00_0000 + n).to_le_bytes());
            c.subs.push(Sub { sig: *b"CIS2", data: b"::IsFollowing_var\0".to_vec() });
            c
        };
        let many: Vec<Vec<Clause>> = (10..30u8).map(|n| vec![vec![faction(n)], vec![variable(u32::from(n))], vec![Condition::new(GET_IS_ID, u32::from(n))]]).collect();
        assert_eq!(sigs(&any_of(&many)), vec![vec![0x0100_0444], vec![0x0100_0B56], (10..30).collect()], "past the limit the shared tests still remain");
        let mut other_name = variable(1);
        other_name.subs[1].data = b"::IsWaiting_var\0".to_vec();
        assert!(!variable(1).same(&other_name), "a different variable is a different test");
    }

    #[test]
    fn menu_scenes_end_like_vanilla_and_name_their_dialogue_target() {
        let tail = scene_tail(scene(B::new(b"SCEN", FormKey { plugin: 0, local: 0x900 }), 0x1024).u32(b"DTGT", SPEAKER_ALIAS as u32).raw(b"ANAM", []), 0x0100_0800, None);
        let subs = tail.plain_subs();
        let u32_of = |sig: &Sig| subs.iter().find(|s| s.sig == *sig).map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap()));
        assert_eq!(u32_of(b"DNAM"), Some(0x0A), "no Dialogue Pause");
        assert_eq!(u32_of(b"DTGT"), Some(SPEAKER_ALIAS as u32));
        let order: Vec<&Sig> = subs.iter().rev().take(4).rev().map(|s| &s.sig).collect();
        assert_eq!(order, [b"PNAM", b"INAM", b"VNAM", b"XNAM"]);
    }

    fn sub_u32(subs: &[Sub], sig: &Sig) -> Option<u32> {
        subs.iter().find(|s| s.sig == *sig).map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap()))
    }

    fn text_of(subs: &[Sub], sig: &Sig) -> String {
        subs.iter().find(|s| s.sig == *sig).map(|s| String::from_utf8_lossy(&s.data).trim_end_matches('\0').to_string()).unwrap_or_default()
    }

    fn five_choices() -> (FakeOutput, MenuSource) {
        let mut host = FakeOutput::default();
        for topic in [0x100, 0x101, 0x102, 0x103, 0x104, 0x105] {
            host.dial(topic, 0x0100_0500);
            host.info(topic + 0x10);
        }
        let mut source = MenuSource { top_level: vec![0x100], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.extend((0x100..=0x105).map(|topic| (topic, vec![topic + 0x10])));
        source.links.insert(0x110, (false, vec![0x101, 0x102, 0x103, 0x104, 0x105]));
        (0x101..=0x105).for_each(|topic| drop(source.links.insert(topic + 0x10, (false, vec![]))));
        (host, source)
    }

    #[test]
    fn a_long_choice_list_is_one_xdi_menu_with_every_option_goodbye_last_and_no_more_entry() {
        let (mut host, source) = five_choices();
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let of = |local: u32| &host.added[host.placed.iter().position(|p| p.1 == local).unwrap()];
        let children = |parent: u32| -> Vec<u32> { host.placed.iter().filter(|p| p.2 == Some(parent)).map(|p| p.1).collect() };
        let menus: Vec<usize> = (0..host.placed.len()).filter(|&i| host.placed[i].0 == *b"SCEN" && host.added[i].iter().any(|s| s.sig == *b"PTOP")).collect();
        assert_eq!(menus.len(), 2, "one scene per choice list, no pages");
        assert!(host.added.iter().flatten().all(|s| s.data != b"More...\0"));
        for &m in &menus {
            let subs = &host.added[m];
            assert_eq!(sub_u32(subs, b"KSIZ"), Some(1));
            assert_eq!(sub_u32(subs, b"KWDA"), Some(0x0200_0800));
            let slots: Vec<u32> = SLOTS.iter().flat_map(|(p, n)| [sub_u32(subs, p), sub_u32(subs, n)]).map(|slot| slot.expect("every slot is filled")).collect();
            assert!(slots.iter().all(|&slot| slot != 0));
            assert_eq!(slots.iter().collect::<FxHashSet<_>>().len(), 8, "each slot names its own topic");
            let goodbye = children(sub_u32(subs, b"QTOP").unwrap() & 0x00FF_FFFF);
            assert_eq!(goodbye.len(), 1);
            assert_eq!(text_of(of(goodbye[0]), b"RNAM"), "Goodbye.");
            assert_eq!(text_of(of(goodbye[0]), b"NAM1"), "Goodbye.", "XDI lists NAM1 and skips an INFO without it");
        }
        let list = menus.iter().find(|&&m| children(sub_u32(&host.added[m], b"PTOP").unwrap() & 0x00FF_FFFF).len() == 5).expect("the five-choice list");
        let subs = &host.added[*list];
        let (players, answers) = (children(sub_u32(subs, b"PTOP").unwrap() & 0x00FF_FFFF), children(sub_u32(subs, b"NPOT").unwrap() & 0x00FF_FFFF));
        assert_eq!(answers.len(), players.len(), "XDI pairs the slot's NPC INFO at the same index");
        for (i, (&player, &answer)) in players.iter().zip(&answers).enumerate() {
            assert_eq!(text_of(of(player), b"NAM1"), "prompt");
            assert!(of(answer).iter().any(|s| s.sig == *b"TSCE"), "the option's line starts its answer scene");
            assert_eq!(sub_u32(of(player), b"PNAM"), (i > 0).then(|| FakeOutput::PLUGIN | players[i - 1]));
            assert_eq!(sub_u32(of(answer), b"PNAM"), (i > 0).then(|| FakeOutput::PLUGIN | answers[i - 1]));
        }
    }

    fn goodsprings_and_vms22() -> (FakeOutput, MenuSource) {
        let mut host = FakeOutput::default();
        for topic in [0x51DDB1, 0x1136A0, 0x1136A1] {
            host.dial(topic, 0x0100_0500);
        }
        for info in [0x15D8AA, 0x1136A9, 0x1136AC, 0x1136A6] {
            host.info(info);
        }
        let mut source = MenuSource { blocking: vec![0x51DDB1], plugin: "T.esm".into(), ..MenuSource::default() };
        source.infos_by_topic.extend([(0x51DDB1, vec![0x15D8AA, 0x1136A9]), (0x1136A0, vec![0x1136AC]), (0x1136A1, vec![0x1136A6])]);
        source.links.extend([(0x15D8AA, (true, vec![0x1136A0, 0x1136A1])), (0x1136A9, (false, vec![0x1136A0, 0x1136A1])), (0x1136AC, (false, vec![])), (0x1136A6, (true, vec![]))]);
        (host, source)
    }

    #[test]
    fn a_goodbye_flagged_greeting_with_links_plays_and_opens_no_menu_and_every_greeting_needs_activation() {
        let (mut host, source) = goodsprings_and_vms22();
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert!(!host.starts_a_scene(0x15D8AA), "Goodbye-flagged: the line plays, no menu");
        assert!(host.starts_a_scene(0x1136A9), "a greeting that continues still opens its menu");
        for info in [0x15D8AA, 0x1136A9] {
            assert_ne!(host.records[&(FakeOutput::PLUGIN | info)].first(b"ENAM").unwrap()[0] & REQUIRES_PLAYER_ACTIVATION, 0, "{info:06X}");
        }
        assert_eq!(host.records[&(FakeOutput::PLUGIN | 0x1136AC)].first(b"ENAM").unwrap()[0] & REQUIRES_PLAYER_ACTIVATION, 0, "a choice answer is said by a scene");
    }

    #[test]
    fn a_greeting_a_package_says_needs_no_activation() {
        let (mut host, mut source) = goodsprings_and_vms22();
        source.force_greet_topics.insert(0x900, vec![0x51DDB1]);
        source.scene_packages.insert(0x900);
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        assert!(host.starts_a_scene(0x1136A9));
        assert_eq!(host.records[&(FakeOutput::PLUGIN | 0x1136A9)].first(b"ENAM").unwrap()[0] & (REQUIRES_PLAYER_ACTIVATION | FORCE_GREET_HELLO), FORCE_GREET_HELLO, "said in a running scene");
        assert_eq!(host.records[&(FakeOutput::PLUGIN | 0x51DDB1)].first(b"SNAM"), Some(&GREETING_TOPIC.2[..]), "the player can still start it");
    }

    #[test]
    fn a_generic_npc_opens_the_menu_only_through_an_option_it_can_see() {
        let (mut host, mut source) = five_choices();
        source.top_level = vec![0x101];
        let answer = Condition::new(GET_QUEST_RUNNING, 0x0100_0500);
        host.records.get_mut(&(FakeOutput::PLUGIN | 0x111)).unwrap().subs.push(answer.subs[0].clone());
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let dial = |edid: &str| host.placed[host.added.iter().position(|subs| subs.iter().any(|s| s.sig == *b"EDID" && s.data == format!("{edid}\0").into_bytes())).unwrap()].1;
        let lines = |topic: u32| -> Vec<&Vec<Sub>> { host.placed.iter().zip(&host.added).filter(|(p, _)| p.2 == Some(topic)).map(|(_, subs)| subs).collect() };
        let functions = |subs: &[Sub]| -> Vec<(u16, u32)> { subs.iter().filter(|s| s.sig == *b"CTDA").map(|s| (u16::from_le_bytes([s.data[8], s.data[9]]), u32::from_le_bytes(s.data[20..24].try_into().unwrap()))).collect() };
        let greeting = lines(dial("T_DialogueMenuGreeting"));
        assert_eq!(greeting.len(), 1, "one opener per generic option, not one per NPC");
        assert_eq!(greeting[0].iter().find(|s| s.sig == *b"ENAM").unwrap().data[0], START_SCENE_ON_END | REQUIRES_PLAYER_ACTIVATION);
        assert_eq!(functions(greeting[0]), vec![(IS_IN_LIST, 0), (GET_QUEST_RUNNING, 0)], "the option's own condition, on the NPC");
        let back = lines(dial("T_DialogueMenuReturn"));
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].iter().find(|s| s.sig == *b"ENAM").unwrap().data[0], START_SCENE_ON_END, "a scene's line has no activation");
    }

    /// MQ101ImperialSoldier01 (MaleSoldier) said nothing when activated: his Skyrim Hellos stayed FO4 Hellos, said only
    /// in passing, while activation played the menu's silent opener.
    #[test]
    fn an_activated_speaker_says_its_hello_then_a_scene_opens_the_menu_only_if_an_option_passes() {
        const GET_IS_VOICE_TYPE: u16 = 426;
        let (mut host, mut source) = five_choices();
        host.dial(0x300, 0x0100_0500);
        let voice = Condition::new(GET_IS_VOICE_TYPE, 0x0100_0999);
        let hello = |local: u32| rec(b"INFO", local, vec![(b"ENAM", vec![RANDOM, 0, 0, 0]), (b"TRDA", vec![0; 20]), (b"NAM1", local.to_le_bytes().to_vec()), (b"NAM2", b"\0".to_vec()), (b"CTDA", voice.ctda().to_vec())]);
        for local in [0x310, 0x311] {
            host.records.insert(FakeOutput::PLUGIN | local, hello(local));
        }
        source.hellos = vec![0x300];
        source.infos_by_topic.insert(0x300, vec![0x310, 0x311]);
        build(&mut host, &source, &NAMES, OWNER).unwrap();

        let placed = |edid: &str| host.placed[host.added.iter().position(|subs| text_of(subs, b"EDID") == edid).unwrap()].1;
        let lines = |topic: u32| -> Vec<&Vec<Sub>> { host.placed.iter().zip(&host.added).filter(|(p, _)| p.2 == Some(topic)).map(|(_, subs)| subs).collect() };
        let functions = |subs: &[Sub]| -> Vec<u16> { subs.iter().filter(|s| s.sig == *b"CTDA").map(|s| u16::from_le_bytes([s.data[8], s.data[9]])).collect() };
        let enam = |subs: &[Sub]| subs.iter().find(|s| s.sig == *b"ENAM").unwrap().data[0];
        let open_scene = FakeOutput::PLUGIN | placed("T_DialogueMenuOpenScene");
        let greeting = lines(placed("T_DialogueMenuGreeting"));
        assert_eq!(greeting.len(), 3, "the two Hello copies, then the silent opener");
        for (i, copy) in greeting[..2].iter().enumerate() {
            let original = 0x310 + i as u32;
            assert_eq!(text_of(copy, b"IOVR"), format!("{original:08X}"), "the original's voice files");
            assert_eq!(sub_u32(copy, b"NAM1"), Some(original), "its response");
            let random_end = if i == 1 { RANDOM_END } else { 0 };
            assert_eq!(enam(copy), RANDOM | random_end | REQUIRES_PLAYER_ACTIVATION | START_SCENE_ON_END, "never said in passing; the topic's Random run stays one group");
            assert_eq!((sub_u32(copy, b"TSCE"), sub_u32(copy, b"ALFA")), (Some(open_scene), Some(0)));
            assert_eq!(functions(copy), [IS_IN_LIST, GET_IS_VOICE_TYPE, GET_QUEST_RUNNING], "converted NPCs only, the original's test, its quest's");
        }
        assert_eq!(sub_u32(greeting[2], b"TSCE"), sub_u32(lines(placed("T_DialogueMenuOpen"))[0], b"TSCE"), "the opener opens the same menu");
        let open = lines(placed("T_DialogueMenuOpen"));
        assert_eq!(open.len(), 1, "the generic option's opener");
        assert_eq!(enam(open[0]), START_SCENE_ON_END, "a scene's line needs no activation");
        assert_eq!(functions(open[0]), functions(greeting[2]), "it passes when the option does");
        let scene = &host.added[host.placed.iter().position(|p| p.1 == open_scene & 0x00FF_FFFF).unwrap()];
        assert_eq!(sub_u32(scene, b"DATA"), Some(FakeOutput::PLUGIN | placed("T_DialogueMenuOpen")), "the scene says the openers");
    }

    #[test]
    fn choice_alias_conditions_read_their_own_quests_aliases_through_keywords() {
        let (mut host, source) = five_choices();
        let quest = FakeOutput::PLUGIN | 0x500;
        let alias = |index: u32| vec![(b"ALST", index.to_le_bytes().to_vec()), (b"ALID", b"A\0".to_vec()), (b"FNAM", vec![0; 4]), (b"VTCK", vec![0; 4]), (b"ALED", vec![])];
        host.records.insert(quest, rec(b"QUST", 0x500, [vec![(b"EDID", b"Q\0".to_vec())], alias(0), alias(1)].concat()));
        let mut is_alias = Condition::new(GET_IS_ALIAS_REF, 1);
        is_alias.subs[0].data[0] |= 1;
        let in_loc_alias = Condition::new(360, 0);
        let push = |host: &mut FakeOutput, info: u32, c: &Condition| host.records.get_mut(&(FakeOutput::PLUGIN | info)).unwrap().subs.push(c.subs[0].clone());
        push(&mut host, 0x111, &is_alias);
        push(&mut host, 0x111, &Condition::new(GET_IS_ID, 7));
        push(&mut host, 0x112, &in_loc_alias);
        push(&mut host, 0x112, &Condition::new(GET_GLOBAL_VALUE, 9));
        build(&mut host, &source, &NAMES, OWNER).unwrap();

        let keyword = host.placed.iter().zip(&host.added).find(|(p, _)| p.0 == *b"KYWD").map(|(p, subs)| (FakeOutput::PLUGIN | p.1, subs)).unwrap();
        assert!(keyword.1.iter().any(|s| s.sig == *b"TNAM"));
        let order: Vec<Sig> = host.records[&quest].subs.iter().map(|s| s.sig).collect();
        assert_eq!(&order[order.len() - 6..], [*b"ALID", *b"FNAM", *b"KSIZ", *b"KWDA", *b"VTCK", *b"ALED"], "the keyword sits on alias 1 only");
        assert_eq!(sub_u32(&host.records[&quest].subs[order.len() - 3..], b"KWDA"), Some(keyword.0));

        let rows: Vec<(u16, u32, u8)> = host.added.iter().flatten().filter(|s| s.sig == *b"CTDA").map(|s| (u16::from_le_bytes([s.data[8], s.data[9]]), u32::from_le_bytes(s.data[12..16].try_into().unwrap()), s.data[0] & 1)).collect();
        assert!(rows.iter().all(|r| r.0 != GET_IS_ALIAS_REF && r.0 != 360), "no alias read stays on the menu quest");
        assert!(rows.contains(&(HAS_KEYWORD, keyword.0, 1)), "the OR group keeps its flag");
        assert!(rows.iter().any(|r| r.0 == GET_GLOBAL_VALUE), "a dropped clause leaves the rest of the option");
    }

    #[test]
    fn a_menu_without_the_xdi_master_is_an_error() {
        let (mut host, source) = five_choices();
        host.no_xdi = true;
        assert!(build(&mut host, &source, &NAMES, OWNER).is_err());
    }

    fn sigs(clauses: &[Clause]) -> Vec<Vec<u32>> {
        clauses.iter().map(|c| c.iter().map(|l| u32::from_le_bytes(l.ctda()[12..16].try_into().unwrap())).collect()).collect()
    }

    #[test]
    fn an_option_shows_when_any_answer_could_play() {
        let a = vec![vec![Condition::new(GET_IS_ID, 1)]];
        let b = vec![vec![Condition::new(GET_IS_ID, 2)]];
        assert_eq!(sigs(&any_of(&[a.clone(), b.clone()])), vec![vec![1, 2]], "a single OR group");
        assert!(any_of(&[a.clone(), vec![]]).is_empty(), "an unconditional answer makes the option unconditional");
        let excluded = not(&a).unwrap();
        assert_eq!(excluded[0][0].ctda()[0] >> 5, 1, "== becomes !=");
        let shared = vec![Condition::new(GET_QUEST_RUNNING, 9)];
        let one = |function, n| vec![Condition::new(function, n)];
        let named: Vec<Vec<Clause>> = (10..15).map(|n| vec![one(GET_IS_ID, n), shared.clone(), one(GET_GLOBAL_VALUE, 8)]).collect();
        assert_eq!(sigs(&any_of(&named)), vec![vec![10, 11, 12, 13, 14], vec![9], vec![8]], "past the limit: one of the speakers, and what all answers share");
        let mut followers: Vec<Vec<Clause>> = (10..30).map(|n| vec![one(GET_IN_FACTION, 5), one(GET_IS_ID, n), shared.clone()]).collect();
        followers.push(vec![one(GET_IN_FACTION, 6), one(GET_IS_ID, 30), shared.clone()]);
        assert_eq!(sigs(&any_of(&followers)), vec![vec![5, 6], vec![9]], "one of the factions; the speakers add nothing");
        followers.push(vec![shared.clone()]);
        assert_eq!(sigs(&any_of(&followers)), vec![vec![9]], "an answer with nothing but the shared test");
    }

    #[test]
    fn an_option_whose_one_answer_is_say_once_waits_for_the_stage_its_menu_line_sets() {
        let (mut host, mut source) = five_choices();
        let owner_raw = FakeOutput::PLUGIN | OWNER.local;
        host.records.insert(owner_raw, Rec { subs: owner_quest_record(OWNER, "T_DialogueMenu").plain_subs(), ..rec(b"QUST", OWNER.local, vec![]) });
        host.info(0x122);
        source.infos_by_topic.insert(0x102, vec![0x112, 0x122]);
        source.links.insert(0x122, (false, vec![]));
        for info in [0x111, 0x122] {
            host.records.get_mut(&(FakeOutput::PLUGIN | info)).unwrap().subs[0].data[0] = SAY_ONCE;
        }
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let children = |parent: u32| -> Vec<&Vec<Sub>> { host.placed.iter().zip(&host.added).filter(|(p, _)| p.2 == Some(parent & 0x00FF_FFFF)).map(|(_, subs)| subs).collect() };
        let menu = host.added.iter().find(|subs| sub_u32(subs, b"PTOP").is_some_and(|list| children(list).len() == 5)).expect("the five-choice menu");
        let (rows, lines) = (children(sub_u32(menu, b"PTOP").unwrap()), children(sub_u32(menu, b"NPOT").unwrap()));
        let stage_tests = |subs: &[Sub]| -> Vec<(u16, u32, u32)> {
            subs.iter().filter(|s| s.sig == *b"CTDA" && s.data[4..8] == 0f32.to_le_bytes()).map(|s| (u16::from_le_bytes([s.data[8], s.data[9]]), u32::from_le_bytes(s.data[12..16].try_into().unwrap()), u32::from_le_bytes(s.data[16..20].try_into().unwrap()))).collect()
        };
        let tiqs_of = |subs: &[Sub]| subs.iter().find(|s| s.sig == *b"TIQS").map(|s| s.data.clone());
        assert_eq!(stage_tests(rows[0]), [(GET_STAGE_DONE, owner_raw, u32::from(FIRST_SAID_STAGE))], "0x101 waits for its stage");
        assert_eq!(tiqs_of(lines[0]), Some(vec![100, 0, 0xFF, 0xFF]), "which its menu line sets on begin");
        assert!(rows[1..].iter().all(|row| stage_tests(row).is_empty()) && lines[1..].iter().all(|line| tiqs_of(line).is_none()), "0x102's line cannot tell which answer its topic says");
        let quest: Vec<Sig> = host.records[&owner_raw].subs.iter().map(|s| s.sig).collect();
        assert_eq!(&quest[..6], [*b"EDID", *b"DNAM", *b"NEXT", *b"INDX", *b"QSDT", *b"ANAM"], "the stage sits before the aliases");
        assert_eq!(host.records[&owner_raw].first(b"INDX"), Some(&[100, 0, 0, 0][..]));
    }

    #[test]
    fn a_menu_listing_its_own_goodbye_leaves_out_the_exit() {
        let (mut host, source) = five_choices();
        host.records.get_mut(&(FakeOutput::PLUGIN | 0x115)).unwrap().subs[1].data = b"Goodbye.\0".to_vec();
        build(&mut host, &source, &NAMES, OWNER).unwrap();
        let edid = |raw: u32| text_of(&host.added[host.placed.iter().position(|p| p.1 == raw & 0x00FF_FFFF).unwrap()], b"EDID");
        let mut exits: Vec<String> = host.added.iter().filter_map(|subs| sub_u32(subs, b"QTOP")).map(edid).collect();
        exits.sort();
        assert_eq!(exits, ["T_MenuExit", "T_MenuPad_3_Player"], "the top-level menu keeps the exit, the one listing \"Goodbye.\" does not");
    }
}
