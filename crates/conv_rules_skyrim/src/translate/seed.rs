//! Seeding the stage calls before the driver runs: [`seed_mappings`] (VOLI → GDRY donors, native EQUP slots,
//! humanoid races → FO4 human races) and [`allocate_runtime_records`] (the skill-modifier and magic-resource AVIF
//! records the magic rules reference by their runtime source keys, and the recipe categories of [`super::recipes`]).

use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use conv_core::plugin::{Sig, Sub};
use conv_translate::default::hand::{is_skyrim_skill_modifier, skyrim_runtime_actor_value_editor_id};
use conv_translate::default::Kind;
use conv_translate::driver::mapper::Mapper;
use conv_translate::race_markers::PlayerRaces;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, LStr, Site, SiteKind};
use conv_translate::world::{World, SKYRIM_MAGIC_RUNTIME, SKYRIM_RECIPE_FILTERS, SKYRIM_SKILL_RUNTIME};

use super::fo4;
use super::recipes::{NEW_CATEGORIES, RECIPE_FILTER};
use super::weather::god_ray_donor;

const NATIVE_SLOTS: &[(&str, u32)] =
    &[("RightHand", 0x013F42), ("LeftHand", 0x013F43), ("EitherHand", 0x013F44), ("BothHands", 0x013F45), ("Shield", 0x0141E8), ("Voice", 0x025BEE), ("Potion", 0x035698)];

/// Forms both engines hardcode at the same id: the Player NPC_, Lockpick (FO4's BobbyPin), Gold001 (Caps001) and
/// PlayerRef, which has no record. The converted Skyrim copies are none of them.
const ENGINE_FORMS: [u32; 4] = [0x07, 0x0A, 0x0F, 0x14];
const HUMAN_RACE: u32 = 0x013746;
const HUMAN_CHILD_RACE: u32 = 0x11D83F;
const HUMANOID_RACES: &[&str] = &[
    "BretonRace", "DarkElfRace", "HighElfRace", "ImperialRace", "NordRace", "OrcRace", "RedguardRace", "WoodElfRace", "ElderRace", "NordRaceAstrid", "DLC1NordRace", "DA13AfflictedRace", "BretonRaceVampire",
    "DarkElfRaceVampire", "ElderRaceVampire", "HighElfRaceVampire", "ImperialRaceVampire", "NordRaceVampire", "OrcRaceVampire", "RedguardRaceVampire", "WoodElfRaceVampire", "ArgonianRace",
    "ArgonianRaceVampire", "KhajiitRace", "KhajiitRaceVampire", "DremoraRace", "DLC2DremoraRace", "BretonRaceChild", "ImperialRaceChild", "NordRaceChild", "RedguardRaceChild",
    "BretonRaceChildVampire", "SnowElfRace", "DLC2MiraakRace", "ManakinRace", "ccBGSSSE025_DarkSeducerRace", "ccBGSSSE025_GoldenSaintRace",
];

/// A humanoid Skyrim race → its FO4 race. Every one runs on FO4's human skeleton and graph: a copied
/// Skyrim RACE keeps Skyrim's skeleton, graph and `DATA` layout, which FO4 cannot run. For the races that
/// do not look human (Argonian, Khajiit, Dremora, Snow Elf, Miraak, Golden Saint, Dark Seducer, mannequin)
/// `convert_face` keeps the baked Skyrim head and, when the race has a skin of its own, puts that skin
/// on the actor, so the look survives without the race.
fn humanoid_race(editor_id: &str) -> Option<u32> {
    if !HUMANOID_RACES.iter().any(|r| r.eq_ignore_ascii_case(editor_id)) {
        return None;
    }
    if editor_id.to_ascii_lowercase().contains("child") {
        Some(HUMAN_CHILD_RACE)
    } else {
        Some(HUMAN_RACE)
    }
}

fn editor_ids<'w>(world: &'w World, sig: &'w Sig) -> impl Iterator<Item = (FormKey, String)> + 'w {
    world.source.form_ids(sig).iter().filter_map(move |&raw| {
        let rec = world.source.read(raw)?;
        let edid = rec.first(b"EDID")?;
        let text = String::from_utf8_lossy(edid.split(|&b| b == 0).next().unwrap_or(&[])).into_owned();
        Some((world.source_key(raw)?, text))
    })
}

pub fn humanoid_races(world: &World) -> Vec<(FormKey, String)> {
    editor_ids(world, b"RACE").filter(|(_, e)| humanoid_race(e).is_some()).collect()
}

pub fn player_races(world: &World) -> PlayerRaces {
    let races: Vec<_> = editor_ids(world, b"RACE").collect();
    let named = |names: &[&str]| names.iter().filter_map(|name| Some(races.iter().find(|(_, e)| e.eq_ignore_ascii_case(name))?.0)).collect();
    let humans: Vec<FormKey> = named(&["NordRace", "ImperialRace", "BretonRace", "RedguardRace"]);
    let others = named(&["HighElfRace", "WoodElfRace", "DarkElfRace", "OrcRace", "ArgonianRace", "KhajiitRace"]);
    PlayerRaces::new(world, humans, others)
}

/// The forced source → FO4 mappings (later pairs win).
pub fn seed_mappings(world: &World) -> Vec<(FormKey, FormKey)> {
    let mut out: Vec<(FormKey, FormKey)> = editor_ids(world, b"VOLI").map(|(k, e)| (k, fo4(world, god_ray_donor(&e)))).collect();
    out.extend(editor_ids(world, b"EQUP").filter_map(|(k, e)| NATIVE_SLOTS.iter().find(|(name, local)| k.local == *local && e.eq_ignore_ascii_case(name)).map(|(_, local)| (k, fo4(world, *local)))));
    out.extend(editor_ids(world, b"RACE").filter_map(|(k, e)| Some((k, fo4(world, humanoid_race(&e)?)))));
    // Every plugin of the load order: a mod names the base game's forms through its master index.
    for index in 0..=world.source.masters.len() as u32 {
        out.extend(ENGINE_FORMS.iter().filter_map(|&local| Some((world.source_key(index << 24 | local)?, fo4(world, local)))));
    }
    out
}

/// Magicka, MagickaRate, MagickaRateMult, MagickaRegenDelay, ActorAttributeLevel, StaminaRegenDelay,
/// ResistDisease, WerewolfPerks, VampirePerks, GrabActorOffset: (default, flags, kind).
const RESOURCES: [(f32, u32, u32); 10] = [
    (0.0, 0x0A00_2000, 9), (0.0, 0x2000, 8), (100.0, 0x2000, 8), (0.0, 0x2000, 8), (0.0, 0x2000, 8), (0.0, 0x2000, 8), (0.0, 0x2000, 4),
    (0.0, 0x2000, 8), (0.0, 0x2000, 8), (0.0, 0x2000, 8),
];

pub struct Generated {
    pub trec: TRec,
    pub kinds: Vec<Kind>,
}

struct Builder {
    trec: TRec,
    kinds: Vec<Kind>,
}

impl Builder {
    /// No `EDID`: `add_record_native` writes fields only.
    fn new(sig: &Sig, key: FormKey) -> Self {
        Builder {
            trec: TRec { sig: *sig, key, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() },
            kinds: Vec::new(),
        }
    }

    fn push(&mut self, sig: &Sig, data: Vec<u8>, kind: Kind, refs: &[(u32, FormKey)]) {
        let sub = self.trec.subs.len() as u32;
        self.trec.sites.extend(refs.iter().map(|&(off, k)| Site { sub, off, kind: SiteKind::FormRef(k) }));
        self.trec.subs.push(Sub { sig: *sig, data });
        self.kinds.push(kind);
    }

    fn done(self) -> Generated {
        Generated { trec: self.trec, kinds: self.kinds }
    }
}

fn avif(key: FormKey, runtime_plugin: &str, runtime_local: u32, default: f32, flags: u32, kind: u32) -> Generated {
    let mut b = Builder::new(b"AVIF", key);
    // Converted scripts find runtime actor values by editor ID (B21_SkyrimCompat.AV).
    let editor_id = skyrim_runtime_actor_value_editor_id(runtime_plugin, runtime_local).expect("every runtime actor value has a Skyrim name");
    b.push(b"EDID", [editor_id.as_bytes(), &[0]].concat(), Kind::Str, &[]);
    b.push(b"NAM0", default.to_le_bytes().to_vec(), Kind::Float, &[]);
    b.push(b"AVFL", flags.to_le_bytes().to_vec(), Kind::Uint(4), &[]);
    b.push(b"NAM1", kind.to_le_bytes().to_vec(), Kind::Uint(4), &[]);
    b.done()
}

fn recipe_filter(key: FormKey, name: &str, label: &str) -> Generated {
    let mut b = Builder::new(b"KYWD", key);
    b.push(b"EDID", format!("B21_SkyrimRecipe{name}\0").into_bytes(), Kind::Str, &[]);
    b.push(b"TNAM", RECIPE_FILTER.to_le_bytes().to_vec(), Kind::Uint(4), &[]);
    b.push(b"FULL", vec![0; 4], Kind::LStr, &[]);
    b.trec.sites.push(Site { sub: 2, off: 0, kind: SiteKind::LStr(LStr::Text(label.into())) });
    b.done()
}

/// Whether an MGEF's actor values use a Skyrim skill modifier, read from the decoded `DATA`.
fn uses_skill_modifiers(world: &World, decoder: &conv_translate::default::Decoder, raw: u32) -> bool {
    let Some(rec) = world.source.read(raw) else { return false };
    let d = decoder.decode(world, &rec);
    let c = conv_translate::driver::Cand::new(d.trec.key, d.trec, d.kinds);
    conv_rules_fo76::translate::lane_c::view(&c).iter().filter(|e| e.sig == *b"DATA").any(|e| match e.kind {
        Kind::Hand(_) => super::named::view(world, b"MGEF", e).is_some_and(|f| {
            f.iter().any(|(n, v)| matches!(super::named::canonical(n).as_str(), "actorvalue" | "secondactorvalue") && v.u32().is_some_and(is_skyrim_skill_modifier))
        }),
        _ if e.kind.is_bytes() && e.data.len() == 152 => [68, 88].iter().any(|&o| is_skyrim_skill_modifier(u32::from_le_bytes(e.data[o..o + 4].try_into().unwrap()))),
        _ => false,
    })
}

/// Whether a PERK entry point reads a Skyrim skill modifier (`EPFT` 2, `EPFD` the actor value as a float
/// index): PerkSkillBoosts and AlchemySkillBoosts, which Northern Fables gives every actor.
fn perk_reads_skill_modifiers(world: &World, raw: u32) -> bool {
    let Some(rec) = world.source.read(raw) else { return false };
    rec.subs.windows(2).any(|w| {
        w[0].sig == *b"EPFT" && w[0].data.first() == Some(&2) && w[1].sig == *b"EPFD" && w[1].data.len() == 8 && {
            let index = f32::from_le_bytes(w[1].data[..4].try_into().unwrap());
            index.fract() == 0.0 && index >= 0.0 && is_skyrim_skill_modifier(index as u32)
        }
    })
}

/// Skill modifiers (when an MGEF or PERK uses them) then magic resources (when the source has NPC_, RACE or MGEF
/// records). Each target is keyed by its runtime source key's value and mapped from it. The modifiers' effects are
/// the converted PerkSkillBoosts / AlchemySkillBoosts entry points.
pub fn allocate_runtime_records(world: &World, decoder: &conv_translate::default::Decoder, mapper: &mut Mapper) -> Result<Vec<Generated>, ConversionError> {
    let id = |plugin: &str| world.names.get(plugin).expect("fixed plugin names are interned by World::new");
    let mut out = Vec::new();
    if world.source.form_ids(b"MGEF").iter().any(|&raw| uses_skill_modifiers(world, decoder, raw))
        || world.source.form_ids(b"PERK").iter().any(|&raw| perk_reads_skill_modifiers(world, raw))
    {
        for value in (0..=u8::MAX as u32).filter(|&v| is_skyrim_skill_modifier(v)) {
            let target = mapper.allocate_keyed(FormKey { plugin: id(SKYRIM_SKILL_RUNTIME), local: value }, &ConverterKey::new("AVIF.sky_skill", value))?;
            out.push(avif(target, SKYRIM_SKILL_RUNTIME, value, 0.0, 1024, 8));
        }
    }
    if [b"NPC_", b"RACE", b"MGEF"].iter().any(|s| !world.source.form_ids(s).is_empty()) {
        for (index, (default, flags, kind)) in RESOURCES.iter().enumerate() {
            let local = index as u32 + 1;
            let target = mapper.allocate_keyed(FormKey { plugin: id(SKYRIM_MAGIC_RUNTIME), local }, &ConverterKey::new("AVIF.sky_magic", local))?;
            out.push(avif(target, SKYRIM_MAGIC_RUNTIME, local, *default, *flags, *kind));
        }
    }
    if !world.source.form_ids(b"COBJ").is_empty() {
        for (index, (name, label)) in NEW_CATEGORIES.iter().enumerate() {
            let source = FormKey { plugin: id(SKYRIM_RECIPE_FILTERS), local: index as u32 + 1 };
            let target = mapper.allocate_keyed(source, &ConverterKey::new("KYWD.sky_recipe", name))?;
            out.push(recipe_filter(target, name, label));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn humanoid_races_follow_the_face_kind() {
        assert_eq!(humanoid_race("nordrace"), Some(HUMAN_RACE));
        assert_eq!(humanoid_race("NordRaceChild"), Some(HUMAN_CHILD_RACE));
        assert_eq!(humanoid_race("DLC1NordRace"), Some(HUMAN_RACE), "unmapped, it is an FO4 RACE with HumanRace's armor");
        assert_eq!(humanoid_race("KhajiitRace"), Some(HUMAN_RACE));
        assert_eq!(humanoid_race("ArgonianRaceVampire"), Some(HUMAN_RACE));
        for kept_head in ["DremoraRace", "DLC2DremoraRace", "SnowElfRace", "DLC2MiraakRace", "ManakinRace", "ccBGSSSE025_GoldenSaintRace"] {
            assert_eq!(humanoid_race(kept_head), Some(HUMAN_RACE), "{kept_head}");
        }
        assert_eq!(humanoid_race("InvisibleRace"), None);
        assert_eq!(humanoid_race("FalmerRace"), None);
    }

    #[test]
    fn every_skill_modifier_gets_a_runtime_avif() {
        use conv_core::plugin::{Plugin, Rec};
        use conv_translate::driver::mapper::{EidIndex, MapperState};
        let mut data = vec![0u8; 152];
        data[68..72].copy_from_slice(&146u32.to_le_bytes());
        let mgef = Rec { sig: *b"MGEF", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0, subs: vec![Sub { sig: *b"DATA", data }] };
        let source = Plugin::from_records("Skyrim.esm", &[], &[mgef]).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let world = World::new(config, std::sync::Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let mut state = MapperState::new(conv_translate::driver::mapper_options(&world), std::sync::Arc::new(EidIndex::default()));
        let mut map = Default::default();
        let out = allocate_runtime_records(&world, &conv_translate::default::Decoder::new(&world), &mut Mapper { state: &mut state, map: &mut map }).unwrap();
        let runtime = world.names.get(SKYRIM_SKILL_RUNTIME).unwrap();
        for value in [96, 113, 135, 146, 152] {
            assert!(map.contains_key(&FormKey { plugin: runtime, local: value }), "skill modifier {value}");
        }
        assert_eq!(out.iter().filter(|g| g.trec.sig == *b"AVIF").count(), 36 + 10);
        let editor_ids: Vec<&[u8]> = out.iter().filter_map(|g| g.trec.subs.iter().find(|s| s.sig == *b"EDID")).map(|s| s.data.as_slice()).collect();
        assert_eq!(editor_ids.len(), 36 + 10);
        assert!(editor_ids.contains(&&b"B21_SkyrimSpeechcraftPowerMod\0"[..]));
        assert!(editor_ids.contains(&&b"B21_SkyrimMagicka\0"[..]));
        assert!(editor_ids.contains(&&b"B21_SkyrimGrabActorOffset\0"[..]));
        // No shared perk: the converted PerkSkillBoosts / AlchemySkillBoosts carry the modifiers' effects.
        assert!(!out.iter().any(|g| g.trec.sig == *b"PERK"));
        assert!(!map.contains_key(&FormKey { plugin: runtime, local: 5 }));
    }

    #[test]
    fn a_perk_reading_a_skill_modifier_allocates_the_runtime_avifs() {
        use conv_core::plugin::{Plugin, Rec};
        use conv_translate::driver::mapper::{EidIndex, MapperState};
        let epfd = [107.0f32.to_le_bytes(), 0.01f32.to_le_bytes()].concat();
        let subs = vec![Sub { sig: *b"PRKE", data: vec![2, 0, 0] }, Sub { sig: *b"DATA", data: vec![60, 14, 2] }, Sub { sig: *b"EPFT", data: vec![2] }, Sub { sig: *b"EPFD", data: epfd }, Sub { sig: *b"PRKF", data: vec![] }];
        let perk = Rec { sig: *b"PERK", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let source = Plugin::from_records("Skyrim.esm", &[], &[perk]).unwrap();
        let config = conv_translate::world::RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let world = World::new(config, std::sync::Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let mut state = MapperState::new(conv_translate::driver::mapper_options(&world), std::sync::Arc::new(EidIndex::default()));
        let mut map = Default::default();
        let out = allocate_runtime_records(&world, &conv_translate::default::Decoder::new(&world), &mut Mapper { state: &mut state, map: &mut map }).unwrap();
        assert_eq!(out.len(), 36);
        assert!(map.contains_key(&FormKey { plugin: world.names.get(SKYRIM_SKILL_RUNTIME).unwrap(), local: 107 }));
    }
}
