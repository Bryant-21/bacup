//! FO4 quests, topics, lines, scenes and Story Manager nodes in Starfield's layouts.
//!
//! Starfield keeps FO4's quest runtime and adds to it: numbered dialogue choices for FO4's four fixed ones, a reward block
//! after every stage entry, a quest type keyword, a topic's own list of its lines. The reverse pair's `translate::quests`
//! undoes the same differences.

use conv_core::plugin::{Rec, Sig};
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::Kind;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, LStr, SiteKind};
use conv_translate::world::{Outcome, Warning, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::conditions::starfield_story_event;
use super::relayout::{fitted, link_at};
use super::voices::{response_numbers, voice_ids};

/// Topic subtype by its code: Starfield's number and category. FO4's numbers moved with its form versions, the codes did
/// not.
const SUBTYPES: &[(Sig, u16, u8)] = &[
    (*b"ACYI", 77, 3), (*b"AGRE", 19, 4), (*b"ALIL", 100, 5), (*b"ALKL", 38, 3), (*b"ALTC", 106, 5), (*b"ALTN", 105, 5),
    (*b"ASNC", 81, 3), (*b"ASSA", 79, 3), (*b"ATCK", 25, 3), (*b"AVTH", 32, 3), (*b"BASH", 27, 3), (*b"BGST", 46, 3),
    (*b"BLED", 30, 3), (*b"BLHE", 171, 7), (*b"BLOC", 34, 3), (*b"BREA", 150, 7), (*b"COLO", 108, 5), (*b"COTN", 107, 5),
    (*b"CRIL", 47, 3), (*b"CUST", 0, 0), (*b"DETH", 33, 3), (*b"DFDA", 111, 5), (*b"ENBZ", 151, 7), (*b"ENKL", 39, 3),
    (*b"EXBZ", 152, 7), (*b"FEXT", 21, 4), (*b"FLBK", 44, 3), (*b"FLEE", 29, 3), (*b"GBYE", 124, 7), (*b"GREE", 163, 7),
    (*b"HELO", 125, 7), (*b"HIT_", 28, 3), (*b"IDAT", 144, 7), (*b"IDLE", 149, 7), (*b"LOIL", 101, 5), (*b"LOTC", 110, 5),
    (*b"LOTN", 109, 5), (*b"LWBS", 157, 7), (*b"MCO2", 170, 7), (*b"MREF", 22, 4), (*b"MUNC", 82, 3), (*b"MURD", 80, 3),
    (*b"NOTA", 102, 5), (*b"NOTC", 103, 5), (*b"NOTI", 122, 7), (*b"NOTL", 104, 5), (*b"OBCO", 121, 7), (*b"ORAV", 41, 3),
    (*b"ORFB", 40, 3), (*b"ORFL", 42, 3), (*b"ORTC", 43, 3), (*b"OUTB", 155, 7), (*b"PFGT", 1, 0), (*b"PICC", 78, 3),
    (*b"PICN", 83, 3), (*b"POAT", 26, 3), (*b"PRJT", 24, 4), (*b"PURS", 143, 7), (*b"RANG", 50, 3), (*b"REFU", 20, 4),
    (*b"RELA", 51, 3), (*b"RQST", 45, 3), (*b"SCDC", 138, 7), (*b"SCDI", 140, 7), (*b"SCEN", 17, 2), (*b"SCGC", 141, 7),
    (*b"SCJC", 135, 7), (*b"SCLS", 136, 7), (*b"SCRO", 137, 7), (*b"SCTI", 142, 7), (*b"SCUC", 139, 7), (*b"SEED", 62, 3),
    (*b"SEER", 67, 3), (*b"SEGD", 63, 3), (*b"SEGR", 68, 3), (*b"SESD", 64, 3), (*b"SESR", 69, 3), (*b"SETD", 65, 3),
    (*b"SETR", 70, 3), (*b"SEWD", 66, 3), (*b"SEWR", 71, 3), (*b"SHOW", 18, 4), (*b"SHRP", 60, 3), (*b"SRTW", 95, 3),
    (*b"SSEC", 73, 3), (*b"SSED", 52, 3), (*b"SSER", 57, 3), (*b"SSGD", 55, 3), (*b"SSGR", 58, 3), (*b"SSLC", 74, 3),
    (*b"SSSD", 54, 3), (*b"SSSZ", 72, 3), (*b"SSTD", 53, 3), (*b"SSTR", 59, 3), (*b"SSWD", 56, 3), (*b"SSWR", 61, 3),
    (*b"STEA", 75, 3), (*b"STEB", 90, 3), (*b"STFN", 84, 3), (*b"STTB", 91, 3), (*b"TASF", 49, 3), (*b"TAUT", 35, 3),
    (*b"THGR", 36, 3), (*b"THRB", 89, 3), (*b"TRAD", 23, 4), (*b"TRAN", 85, 3), (*b"TRES", 86, 3), (*b"TRNV", 87, 3),
    (*b"USMG", 37, 3), (*b"WFPI", 162, 7), (*b"WTCR", 88, 3), (*b"YIEL", 76, 3),
];
const CUSTOM: (Sig, u16, u8) = (*b"CUST", 0, 0);

/// FO4 quest types (`DNAM` @8) and the vanilla `QTYP` keyword: main, then the factions' and the side quests.
const MAIN_QUEST: u8 = 1;
const FACTION_QUESTS: std::ops::RangeInclusive<u8> = 2..=5;
const MISC_QUEST: u8 = 6;
const SIDE_QUEST: u8 = 7;
const TYPE_KEYWORDS: [&str; 4] = ["QuestTypeMainQuest", "QuestTypeFactions", "QuestTypeActivities", "QuestTypeSideQuest"];

/// The quest type keywords of Starfield.esm, in the order of [`TYPE_KEYWORDS`].
pub fn type_keywords(world: &World) -> [Option<FormKey>; 4] {
    let Some(master) = world.masters.iter().find(|m| m.name.eq_ignore_ascii_case("Starfield.esm")) else { return [None; 4] };
    let Some(plugin) = world.names.get("Starfield.esm") else { return [None; 4] };
    let mut found = [None; 4];
    for raw in master.form_ids(b"KYWD") {
        let Some(rec) = master.read(*raw) else { continue };
        let Some(name) = rec.first(b"EDID") else { continue };
        if let Some(i) = TYPE_KEYWORDS.iter().position(|k| name.strip_suffix(&[0]).unwrap_or(name) == k.as_bytes()) {
            found[i] = Some(FormKey { plugin, local: raw & 0x00FF_FFFF });
        }
    }
    found
}

/// The scenes FO4's voice holotapes play.
pub fn holotape_scenes(world: &World) -> FxHashSet<FormKey> {
    world.source.form_ids(b"NOTE").iter().filter_map(|raw| voice_scene(&world.source.read(*raw)?)).filter_map(|raw| world.source_key(raw)).collect()
}

/// A voice holotape's scene.
pub fn voice_scene(note: &Rec) -> Option<u32> {
    let voice = note.first(b"DNAM").is_some_and(|d| d.first() == Some(&1));
    note.first(b"SNAM").filter(|_| voice).and_then(|d| Some(u32::from_le_bytes(d.get(..4)?.try_into().ok()?)))
}

fn le(e: &Entry) -> u64 {
    e.data.iter().take(8).rev().fold(0, |acc, &b| acc << 8 | u64::from(b))
}

fn uint(sig: &Sig, v: u32) -> Entry {
    fitted(sig, v.to_le_bytes().to_vec())
}

fn empty(sig: &Sig) -> Entry {
    fitted(sig, Vec::new())
}

fn renamed(mut e: Entry, sig: &Sig) -> Entry {
    e.sig = *sig;
    e
}

fn resized(mut e: Entry, len: usize) -> Entry {
    e.data.resize(len, 0);
    e
}

fn text(e: &Entry) -> bool {
    matches!(e.kind, Kind::Str | Kind::LStr)
}

/// `pre`, last: the record in Starfield's layout and order, so the order kernel leaves it.
pub fn quest_records(keywords: [Option<FormKey>; 4], holotapes: FxHashSet<FormKey>) -> impl Fn(&World, &mut Cand) -> Outcome {
    move |world, c| {
        let mut outcome = Outcome::KEEP;
        let sig = c.source_sig;
        if !matches!(&sig, b"QUST" | b"DLBR" | b"DIAL" | b"INFO" | b"SCEN") {
            return outcome;
        }
        let source = c.source;
        edit(c, |entries| {
            let es = std::mem::take(entries);
            *entries = match &sig {
                b"QUST" => quest(world, es, &keywords),
                b"DIAL" => topic(world, source, es),
                b"INFO" => line(world, es),
                b"SCEN" => scene(es, holotapes.contains(&source), &mut outcome.warnings),
                _ => es,
            };
            // A signature's meaning depends on where it stands here, so the bytes are written as they are.
            for e in entries.iter_mut().filter(|e| !text(e)) {
                e.kind = Kind::Fitted;
            }
        });
        c.ordered = true;
        outcome
    }
}

/// The alias block a quest subrecord is in.
#[derive(PartialEq, Clone, Copy)]
enum Alias {
    None,
    Reference,
    Location,
}

const REF_ALIAS_FLAGS: u32 = 0x01FE_FFFF;
const LOCATION_ALIAS_FLAGS: u32 = 0x01FF_FFFF;
const STAGE_FLAGS: u8 = 0x0F;
const COMPLETES_QUEST: u64 = 1;

fn quest(world: &World, es: Vec<Entry>, keywords: &[Option<FormKey>; 4]) -> Vec<Entry> {
    let experience = es.iter().take_while(|e| !e.is(b"INDX")).find(|e| e.is(b"XNAM")).cloned();
    let mut out: Vec<Entry> = Vec::with_capacity(es.len() * 2);
    let mut alias = Alias::None;
    // The flags of the open stage entry.
    let mut entry: Option<u64> = None;
    for mut e in es {
        let sig = e.sig;
        if entry.is_some() && matches!(&sig, b"QSDT" | b"INDX" | b"QOBJ" | b"ANAM") {
            out.extend(rewards(entry.take().unwrap_or(0), experience.as_ref()));
        }
        match alias {
            Alias::Reference | Alias::Location => match &sig {
                b"FNAM" => {
                    let mask = if alias == Alias::Reference { REF_ALIAS_FLAGS } else { LOCATION_ALIAS_FLAGS };
                    out.push(uint(b"FNAM", le(&e) as u32 & mask));
                    out.push(uint(b"ALFG", 0));
                    continue;
                }
                b"CNTO" => link_at(world, &mut e, 0),
                // FO4 writes how to be near an alias even when there is none to be near.
                b"ALNT" if !out.last().is_some_and(|near| near.is(b"ALNA")) => continue,
                b"ALED" => alias = Alias::None,
                _ => {}
            },
            Alias::None => match &sig {
                b"DNAM" if e.data.len() >= 9 => {
                    let ty = e.data[8];
                    let mut data = vec![0; 12];
                    data[..2].copy_from_slice(&e.data[..2]);
                    data[4] = e.data[2];
                    out.push(fitted(b"DNAM", data));
                    let keyword = match ty {
                        MAIN_QUEST => keywords[0],
                        MISC_QUEST => keywords[2],
                        SIDE_QUEST => keywords[3],
                        _ if FACTION_QUESTS.contains(&ty) => keywords[1],
                        _ => None,
                    };
                    out.extend(keyword.map(|k| Entry::fk(b"QTYP", k)));
                    continue;
                }
                // The quest's experience goes to its last stage; its Vault Boy clip has no place here.
                b"XNAM" | b"SNAM" => continue,
                b"INDX" if e.data.len() == 4 => e.data[2] &= STAGE_FLAGS,
                b"QSDT" => entry = Some(le(&e)),
                b"ALST" => alias = Alias::Reference,
                b"ALLS" => alias = Alias::Location,
                _ => {}
            },
        }
        out.push(e);
    }
    out
}

/// What a stage entry gives: FO4's quest experience when it completes the quest.
fn rewards(flags: u64, experience: Option<&Entry>) -> Vec<Entry> {
    let experience = experience.filter(|_| flags & COMPLETES_QUEST != 0).cloned();
    std::iter::once(uint(b"QSRD", 0)).chain(experience.into_iter().flat_map(|e| [renamed(e, b"QRXP"), uint(b"QRCR", 0)])).chain([empty(b"QSRD")]).collect()
}

/// The lines of each topic, in file order.
#[derive(Default)]
pub struct Lines(FxHashMap<u32, Vec<u32>>);
pub const LINES: &str = "fo4_starfield_topic_lines";

pub fn topic_lines(world: &World) -> Lines {
    let mut lines = Lines::default();
    for raw in world.source.form_ids(b"INFO") {
        if let Some(group) = world.source.group_path(*raw).last() {
            lines.0.entry(u32::from_le_bytes(group.label)).or_default().push(*raw);
        }
    }
    lines
}

fn topic(world: &World, source: FormKey, es: Vec<Entry>) -> Vec<Entry> {
    let code = es.iter().find(|e| e.is(b"SNAM")).and_then(|e| Sig::try_from(e.data.get(..4)?).ok()).unwrap_or(CUSTOM.0);
    let (code, number, category) = SUBTYPES.iter().find(|(c, ..)| *c == code).copied().unwrap_or(CUSTOM);
    let mut out = Vec::with_capacity(es.len() + 1);
    for mut e in es {
        match &e.sig {
            b"DATA" if e.data.len() == 4 => {
                e.data[1] = category;
                e.data[2..4].copy_from_slice(&number.to_le_bytes());
            }
            b"SNAM" => e = fitted(b"SNAM", code.to_vec()),
            b"TIFC" => out.push(line_list(world, source)),
            _ => {}
        }
        out.push(e);
    }
    out
}

fn line_list(world: &World, topic: FormKey) -> Entry {
    let own = world.source.own_index() << 24 | topic.local;
    let lines = world.registries.try_get::<Lines>(LINES).and_then(|l| l.first()).and_then(|l| l.0.get(&own));
    let keys: Vec<FormKey> = lines.into_iter().flatten().filter_map(|raw| world.source_key(*raw)).collect();
    let data = keys.iter().flat_map(|k| k.local.to_le_bytes()).collect();
    Entry { sites: keys.iter().enumerate().map(|(i, k)| (i as u32 * 4, SiteKind::FormRef(*k))).collect(), ..fitted(b"TIFL", data) }
}

fn has_text(e: &Entry) -> bool {
    match e.sites.first() {
        Some((_, SiteKind::LStr(LStr::Text(text)))) => !text.trim().is_empty(),
        Some((_, SiteKind::LStr(LStr::Id(id)))) => *id != 0,
        _ => e.data.iter().any(|b| *b != 0),
    }
}

/// Response flags that mean something else in Starfield: force-greet hello, force subtitle, requires post-processing.
const FO4_ONLY_LINE_FLAGS: [u8; 2] = [0x80, 0x02 | 0x10];
const RESPONSE_DATA_LEN: usize = 12;
/// Seconds of speech, as Starfield's own add-ons leave it on lines whose voice they did not measure.
const UNKNOWN_LENGTH: f32 = -1.0;

fn line(world: &World, mut es: Vec<Entry>) -> Vec<Entry> {
    // Starfield's list shows the sentence the player says, and only a line without one by its short prompt.
    if let Some(prompt) = es.iter().position(|e| e.is(b"RNAM")).map(|at| es.remove(at))
        && !es.iter().any(|e| e.is(b"NAM1") && has_text(e))
    {
        let at = es.iter().position(|e| e.is(b"NAM0")).unwrap_or(es.len());
        es.insert(at, prompt);
    }
    es.into_iter()
        // The idles, the interrupt share, the greeting distance, the persuasion level and the camera path are FO4's.
        .filter(|e| !matches!(&e.sig, b"SNAM" | b"LNAM" | b"TNAM" | b"ONAM" | b"GREE" | b"ALFA" | b"INCC" | b"WZMD" | b"SRAF" | b"IOVR"))
        .map(|mut e| {
            match &e.sig {
                b"ENAM" if e.data.len() == 4 => {
                    e.data[0] &= !FO4_ONLY_LINE_FLAGS[0];
                    e.data[1] &= !FO4_ONLY_LINE_FLAGS[1];
                }
                b"TRDA" => {
                    e = resized(e, RESPONSE_DATA_LEN);
                    e.data[4..8].fill(0);
                    e.data[8..].copy_from_slice(&UNKNOWN_LENGTH.to_le_bytes());
                    link_at(world, &mut e, 0);
                }
                _ => {}
            }
            e
        })
        .collect()
}

/// FO4 scene flag bit → Starfield's: starts with the quest, stops with it, interruptible, player dialogue, keeps the
/// player, no dialogue camera, no follower chatter.
const SCENE_FLAGS: &[(u32, u32)] = &[(0, 0), (1, 1), (4, 3), (5, 4), (6, 5), (11, 10), (12, 11)];
/// No player activation, optional, runs only scene packages, no command state.
const ACTOR_FLAGS: &[(u32, u32)] = &[(0, 0), (1, 1), (2, 3), (3, 4)];
const PHASE_FLAGS: u32 = 0x07;

fn move_bits(v: u64, table: &[(u32, u32)]) -> u32 {
    table.iter().filter(|(from, _)| v >> from & 1 != 0).fold(0, |acc, (_, to)| acc | 1 << to)
}

const DIALOGUE: u64 = 0;
const PACKAGE: u64 = 1;
const TIMER: u64 = 2;
const PLAYER_DIALOGUE: u64 = 3;
const START_SCENE: u64 = 4;
const NPC_RESPONSE: u64 = 5;
const FO4_RADIO: u64 = 6;
const SF_RADIO: u16 = 5;
/// Who speaks in the scenes of Starfield's audio slates: nobody, straight to the player.
const SF_RADIO_SPEAKER: [u8; 4] = (-4i32).to_le_bytes();
const SF_AUDIO_SLATE: u32 = 1 << 7;
/// Seconds a silenced broadcast takes, so a looping station does not spin.
const SILENCED_BROADCAST: f32 = 10.0;

const PLAYER_TOPICS: [&Sig; 4] = [b"PTOP", b"NTOP", b"NETO", b"QTOP"];
const NPC_TOPICS: [&Sig; 4] = [b"NPOT", b"NNGT", b"NNUT", b"NQUT"];
/// The seconds vanilla actions loop for, at most and at least.
const LOOP_SECONDS: [f32; 2] = [10.0, 1.0];
/// The last of Starfield's five default behaviours, as nearly every vanilla scene has it.
const SF_VNAM_LEN: usize = 20;
const DEFAULT_BEHAVIOUR: u8 = 3;

#[derive(PartialEq, Clone, Copy)]
enum Section {
    Top,
    Phase,
    Action,
    Tail,
}

fn scene(es: Vec<Entry>, holotape: bool, warnings: &mut Vec<Warning>) -> Vec<Entry> {
    let mut section = Section::Top;
    let mut head: Vec<Entry> = Vec::new();
    let mut tail: Vec<Entry> = Vec::new();
    let mut actions: Vec<Vec<Entry>> = Vec::new();
    for mut e in es {
        let sig = e.sig;
        match (section, &sig) {
            (Section::Action, _) => {
                if sig == *b"ANAM" && e.data.is_empty() {
                    section = Section::Top;
                } else if let Some(action) = actions.last_mut() {
                    action.push(e);
                }
                continue;
            }
            (Section::Top, b"ANAM") => {
                actions.push(vec![e]);
                section = Section::Action;
                continue;
            }
            (Section::Top, b"PNAM") => section = Section::Tail,
            (Section::Top, b"HNAM") => section = Section::Phase,
            (Section::Phase, b"HNAM") => section = Section::Top,
            (Section::Phase, b"FNAM") => e = uint(b"FNAM", le(&e) as u32 & PHASE_FLAGS),
            (Section::Top, b"FNAM") => e = uint(b"FNAM", move_bits(le(&e), SCENE_FLAGS)),
            (Section::Top, b"LNAM") => e = uint(b"LNAM", move_bits(le(&e), ACTOR_FLAGS)),
            (Section::Tail, b"VNAM") => {
                e.data.resize(SF_VNAM_LEN, 0);
                e.data[SF_VNAM_LEN - 4] = DEFAULT_BEHAVIOUR;
            }
            (Section::Tail, b"XNAM") => tail.push(empty(b"BOLV")),
            // FO4's camera distances, its actor pose and its keywords.
            (Section::Tail, b"ACTV" | b"CNAM" | b"CRIS" | b"KSIZ" | b"KWDA" | b"SCQS") => continue,
            _ => {}
        }
        if section == Section::Tail { tail.push(e) } else { head.push(e) }
    }
    if !tail.iter().any(|e| e.is(b"BOLV")) {
        tail.push(empty(b"BOLV"));
    }
    npc_responses(&mut actions, warnings);
    let broadcasts = actions.iter().filter(|a| le(&a[0]) == FO4_RADIO).count();
    if broadcasts > 0 && !holotape {
        warnings.push(Warning::new("fo4_radio_broadcast_silenced", broadcasts.to_string()));
    }
    head.extend(actions.into_iter().flat_map(|a| action(a, holotape)));
    head.extend(tail);
    if holotape {
        for e in head.iter_mut().filter(|e| e.is(b"ALID")) {
            e.data = SF_RADIO_SPEAKER.to_vec();
        }
        if let Some(flags) = head.iter_mut().find(|e| e.is(b"FNAM")) {
            flags.data = SF_AUDIO_SLATE.to_le_bytes().to_vec();
        }
    }
    head
}

fn field<'a>(action: &'a [Entry], sig: &Sig) -> Option<&'a Entry> {
    action.iter().find(|e| e.is(sig))
}

/// FO4 answers the player's choice in the player's own action or in a later one. Starfield pairs each choice with its
/// answer, so a later answer of the same actor joins the player's action. Any other actor says the answer to the first
/// choice, whatever the choice was.
fn npc_responses(actions: &mut Vec<Vec<Entry>>, warnings: &mut Vec<Warning>) {
    let mut unconditional = 0;
    let mut i = 0;
    let mut question: Option<usize> = None;
    while i < actions.len() {
        match le(&actions[i][0]) {
            PLAYER_DIALOGUE => question = Some(i),
            NPC_RESPONSE => {
                let same = |q: &usize| field(&actions[*q], b"ALID").map(|e| &e.data) == field(&actions[i], b"ALID").map(|e| &e.data) && field(&actions[*q], b"NPOT").is_none();
                if let Some(q) = question.filter(same) {
                    let answer = actions.remove(i);
                    let topics = PLAYER_TOPICS.iter().zip(NPC_TOPICS).filter_map(|(from, to)| Some(renamed(field(&answer, from)?.clone(), to)));
                    actions[q].extend(topics);
                    continue;
                }
                let answer = &mut actions[i];
                let topic = PLAYER_TOPICS.iter().find_map(|sig| field(answer, sig).filter(|e| le(e) != 0).cloned());
                unconditional += 1;
                answer[0] = fitted(b"ANAM", (DIALOGUE as u16).to_le_bytes().to_vec());
                answer.retain(|e| !PLAYER_TOPICS.contains(&&e.sig));
                answer.extend(topic.map(|t| renamed(t, b"DATA")));
                answer.extend([b"DMAX", b"DMIN"].iter().zip(LOOP_SECONDS).map(|(sig, v)| uint(sig, v.to_bits())));
            }
            _ => {}
        }
        i += 1;
    }
    if unconditional > 0 {
        warnings.push(Warning::new("fo4_scene_answers_ignore_the_choice", unconditional.to_string()));
    }
}

/// The alias to look at, between two `HNAM`. FO4's `HTID` lists several.
fn head_tracking(e: Option<&Entry>) -> impl Iterator<Item = Entry> {
    let target = e.map(|e| resized(renamed(e.clone(), b"HTID"), 4));
    std::iter::once(empty(b"HNAM")).chain(target).chain([empty(b"HNAM")])
}

fn action(es: Vec<Entry>, holotape: bool) -> Vec<Entry> {
    let ty = es.first().map_or(u64::MAX, le);
    let body = es.iter().position(|e| e.is(b"ENAM")).map_or(es.len(), |i| i + 1);
    let mut out = es[..body].to_vec();
    // FO4 leaves out empty flags; its other ones steer its camera and its four choices.
    let flags = out.iter().position(|e| e.is(b"FNAM")).map_or(0, |at| le(&out.remove(at)) as u32 & ACTION_FLAGS);
    let at = out.iter().position(|e| e.is(b"INAM")).map_or(1.min(out.len()), |at| at + 1);
    out.insert(at, uint(b"FNAM", flags));
    let body = &es[body..];
    let keep = |sigs: &[&Sig]| body.iter().filter(|e| sigs.contains(&&e.sig)).cloned().collect::<Vec<_>>();
    match ty {
        DIALOGUE => {
            out.extend(keep(&[b"DATA", b"DMAX", b"DMIN"]));
            out.extend(head_tracking(field(body, b"HTID")));
        }
        PACKAGE => out.extend(keep(&[b"PNAM"])),
        TIMER => out.extend(keep(&[b"SNAM", b"TNAM"])),
        PLAYER_DIALOGUE => {
            out.extend(head_tracking(field(body, b"DTID").or(field(body, b"HTID"))));
            out.extend(keep(&[b"DTGT"]));
            for (player, npc) in PLAYER_TOPICS.iter().zip(NPC_TOPICS) {
                if let Some(topic) = field(body, player).filter(|e| le(e) != 0) {
                    out.push(renamed(topic.clone(), b"ESCE"));
                    out.push(field(body, npc).map_or_else(|| uint(b"ESCS", 0), |e| renamed(e.clone(), b"ESCS")));
                }
            }
        }
        START_SCENE => out.extend(keep(&[b"LCEP", b"INTT", b"SSPN", b"CITC", b"CTDA", b"CIS1", b"CIS2"])),
        FO4_RADIO if holotape => {
            out[0] = fitted(b"ANAM", SF_RADIO.to_le_bytes().to_vec());
            out.extend(keep(&[b"DATA"]));
        }
        // Starfield has no receivers to tune: it would speak every broadcast to the player, wherever they are.
        FO4_RADIO => {
            out[0] = fitted(b"ANAM", (TIMER as u16).to_le_bytes().to_vec());
            out.push(fitted(b"SNAM", SILENCED_BROADCAST.to_le_bytes().to_vec()));
        }
        _ => {}
    }
    out.push(empty(b"ANAM"));
    out
}

/// The action flags both games share: use the dialogue subtype, keep the target, run on the end of the phase, face the
/// target, loop, headtrack the player, ignore for completion, face it completely.
const ACTION_FLAGS: u32 = 1 << 10 | 1 << 12 | 1 << 14 | 1 << 15 | 1 << 16 | 1 << 17 | 1 << 19 | 1 << 22;

pub const VOICE_IDS: &str = "fo4_starfield_voice_ids";
type VoiceIds = FxHashMap<(u32, u8), u32>;

/// Registers what the lines and topics are written with, and reserves the ids of the records under quests: the main pass
/// leaves them for last, and quests, packages and scripts already name them. Returns the count.
pub fn seed_lines(world: &mut World, state: &mut MapperState) -> usize {
    let (lines, voices) = (topic_lines(world), voice_ids(&world.source));
    world.registries.insert(LINES, vec![lines]);
    world.registries.insert(VOICE_IDS, vec![voices]);
    let mut map = std::mem::take(&mut world.mapper);
    let mut mapper = Mapper { state, map: &mut map };
    let mut count = 0;
    for sig in [b"DIAL", b"INFO", b"SCEN", b"DLBR"] {
        for raw in world.source.form_ids(sig) {
            if let Some(key) = world.source_key(*raw) {
                mapper.allocate_or_resolve(key, None, *sig);
                count += 1;
            }
        }
    }
    world.mapper = map;
    count
}

/// `post`: the voice id of each response, numbered like a record of the output.
pub fn line_voices(world: &World, c: &mut Cand) -> Outcome {
    if c.source_sig != *b"INFO" {
        return Outcome::KEEP;
    }
    let ids = world.registries.try_get::<VoiceIds>(VOICE_IDS).and_then(|v| v.first());
    let Some((ids, plugin)) = ids.zip(world.names.get(&world.config.output_plugin)) else { return Outcome::KEEP };
    let local = c.source.local;
    let Some(source) = world.source.read(world.source.own_index() << 24 | local) else { return Outcome::KEEP };
    let mut numbers = response_numbers(&source).collect::<Vec<_>>().into_iter();
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"TRDA")) {
            let Some(id) = numbers.next().and_then(|n| ids.get(&(local, n))) else { continue };
            e.data[4..8].copy_from_slice(&id.to_le_bytes());
            e.sites.push((4, SiteKind::FormRef(FormKey { plugin, local: *id })));
        }
    });
    Outcome::KEEP
}

/// The Story Manager: FO4's event roots are Starfield's own. Maps each, returns the count.
pub fn seed_story_events(world: &mut World) -> usize {
    let Some(plugin) = world.names.get("Starfield.esm") else { return 0 };
    let roots: Vec<_> = world
        .source
        .form_ids(b"SMEN")
        .iter()
        .filter_map(|raw| {
            let event: Sig = world.source.read(*raw)?.first(b"ENAM")?.get(..4)?.try_into().ok()?;
            Some((world.source_key(*raw)?, FormKey { plugin, local: starfield_story_event(event)?.starfield_smen }))
        })
        .collect();
    let count = roots.len();
    world.mapper.extend(roots);
    count
}

/// The last vanilla child of each Starfield Story Manager node: children are a chain of previous siblings (`SNAM`).
pub fn last_children(world: &World) -> FxHashMap<u32, u32> {
    let Some(master) = world.masters.iter().find(|m| m.name.eq_ignore_ascii_case("Starfield.esm")) else { return FxHashMap::default() };
    let link = |rec: &Rec, sig: &Sig| rec.first(sig).and_then(|d| Some(u32::from_le_bytes(d.get(..4)?.try_into().ok()?))).filter(|id| *id != 0);
    let nodes: Vec<Rec> = [b"SMBN", b"SMQN"].iter().flat_map(|sig| master.form_ids(sig)).filter_map(|raw| master.read(*raw)).collect();
    let followed: FxHashSet<u32> = nodes.iter().filter_map(|n| link(n, b"SNAM")).collect();
    nodes.iter().filter(|n| !followed.contains(&n.form_id)).filter_map(|n| Some((link(n, b"PNAM")?, n.form_id & 0x00FF_FFFF))).collect()
}

/// `post`: FO4's first node under an event root follows Starfield's last one there.
pub fn story_nodes(last: FxHashMap<u32, u32>) -> impl Fn(&World, &mut Cand) -> Outcome {
    move |world, c| {
        if !matches!(&c.source_sig, b"SMBN" | b"SMQN") {
            return Outcome::KEEP;
        }
        let Some(plugin) = world.names.get("Starfield.esm") else { return Outcome::KEEP };
        edit(c, |entries| {
            let parent = entries.iter().find(|e| e.is(b"PNAM")).and_then(Entry::fk_key).filter(|k| k.plugin == plugin);
            let first = entries.iter().find(|e| e.is(b"SNAM")).is_none_or(|e| e.fk_key().is_none());
            if first {
                let sibling = parent.and_then(|p| last.get(&p.local));
                let link = sibling.map_or_else(|| uint(b"SNAM", 0), |local| Entry::fk(b"SNAM", FormKey { plugin, local: *local }));
                match entries.iter_mut().find(|e| e.is(b"SNAM")) {
                    Some(e) => *e = link,
                    None => {
                        let at = entries.iter().position(|e| e.is(b"PNAM")).map_or(0, |at| at + 1);
                        entries.insert(at, link);
                    }
                }
            }
        });
        Outcome::KEEP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(sig: &Sig, d: &[u8]) -> Entry {
        Entry::bytes(sig, d)
    }

    fn sigs(es: &[Entry]) -> Vec<&str> {
        es.iter().map(|e| std::str::from_utf8(&e.sig).unwrap()).collect()
    }

    #[test]
    fn a_quest_gets_its_type_and_pays_its_experience_on_completion() {
        let key = FormKey { plugin: 0, local: 0x123 };
        let mut dnam = vec![0x11, 0x01, 50, 0, 0, 0, 0, 0, MAIN_QUEST, 0, 0, 0];
        dnam[4] = 9;
        let es = vec![e(b"DNAM", &dnam), e(b"XNAM", &[7, 0, 0, 0]), e(b"INDX", &[10, 0, 0x72, 5]), e(b"QSDT", &[0]), e(b"QSDT", &[1]), e(b"ANAM", &[1, 0, 0, 0]), e(b"ALST", &[0; 4]), e(b"FNAM", &[0, 0, 1, 2]), e(b"ALED", &[])];
        let out = quest(&super::super::tests::world(), es, &[Some(key), None, None, None]);
        assert_eq!(sigs(&out), ["DNAM", "QTYP", "INDX", "QSDT", "QSRD", "QSRD", "QSDT", "QSRD", "QRXP", "QRCR", "QSRD", "ANAM", "ALST", "FNAM", "ALFG", "ALED"]);
        assert_eq!(out[0].data, [0x11, 0x01, 0, 0, 50, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!((out[2].data[2], out[13].data.as_slice()), (2, [0; 4].as_slice()));
    }

    #[test]
    fn choices_pair_with_the_answers_of_the_same_actor() {
        let action = |ty: u8, actor: u8, topics: &[(&Sig, u8)]| {
            let head = [e(b"ANAM", &[ty, 0]), e(b"ALID", &[actor, 0, 0, 0]), e(b"INAM", &[1, 0, 0, 0]), e(b"FNAM", &[0; 4]), e(b"ENAM", &[0; 4])];
            head.into_iter().chain(topics.iter().map(|(sig, id)| e(sig, &[*id, 0, 0, 0]))).chain([e(b"ANAM", &[])]).collect::<Vec<_>>()
        };
        let choices = [(b"PTOP", 1), (b"NTOP", 2), (b"NETO", 0), (b"QTOP", 4)];
        let es = [vec![e(b"FNAM", &0x24u32.to_le_bytes())], action(3, 1, &choices), action(5, 1, &[(b"PTOP", 5), (b"NTOP", 6)]), action(5, 2, &[(b"PTOP", 7)]), vec![e(b"PNAM", &[0; 4]), e(b"VNAM", &[3; 16]), e(b"XNAM", &[0; 4])]].concat();
        let mut warnings = Vec::new();
        let out = scene(es, false, &mut warnings);
        let want = ["FNAM", "ANAM", "ALID", "INAM", "FNAM", "ENAM", "HNAM", "HNAM", "ESCE", "ESCS", "ESCE", "ESCS", "ESCE", "ESCS", "ANAM", "ANAM", "ALID", "INAM", "FNAM", "ENAM", "DATA", "DMAX", "DMIN", "HNAM", "HNAM", "ANAM", "PNAM", "VNAM", "BOLV", "XNAM"];
        assert_eq!(sigs(&out), want);
        assert_eq!(out[0].data, 0x10u32.to_le_bytes(), "player dialogue");
        assert_eq!([8, 9, 10, 11, 12, 13, 20].map(|i: usize| out[i].data[0]), [1, 5, 2, 6, 4, 0, 7]);
        assert_eq!((out[27].data.len(), warnings.len()), (20, 1));
    }

    #[test]
    fn a_holotape_speaks_to_the_player_and_a_station_stays_silent() {
        let es = [e(b"FNAM", &[4, 1, 0, 0]), e(b"ALID", &[0xFE, 0xFF, 0xFF, 0xFF]), e(b"ANAM", &[6, 0]), e(b"ALID", &[0xFE, 0xFF, 0xFF, 0xFF]), e(b"INAM", &[1, 0, 0, 0]), e(b"ENAM", &[0; 4]), e(b"DATA", &[9, 0, 0, 0]), e(b"ANAM", &[]), e(b"PNAM", &[0; 4])];
        let mut warnings = Vec::new();
        let tape = scene(es.to_vec(), true, &mut warnings);
        assert_eq!(sigs(&tape), ["FNAM", "ALID", "ANAM", "ALID", "INAM", "FNAM", "ENAM", "DATA", "ANAM", "PNAM", "BOLV"]);
        assert_eq!([0, 1, 2, 3, 5].map(|i: usize| tape[i].data[0]), [0x80, 0xFC, 5, 0xFC, 0]);
        assert!(warnings.is_empty());
        let station = scene(es.to_vec(), false, &mut warnings);
        assert_eq!((station[2].data[0], station[7].sig, warnings.len()), (2, *b"SNAM", 1));
    }

    #[test]
    fn topic_codes_are_unique() {
        let codes: FxHashSet<_> = SUBTYPES.iter().map(|(code, ..)| code).collect();
        assert_eq!(codes.len(), SUBTYPES.len());
    }
}
