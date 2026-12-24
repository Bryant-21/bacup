//! FO76 picks a combat track by music keywords on the enemy's race. Races FO76 shares with FO4 (Human, Super
//! Mutant, Feral Ghoul, Deathclaw...) convert to the FO4 master race, which lacks those keywords, so FO76
//! combat tracks never qualify against those enemies. The keywords go on the converted NPCs rather than an
//! override of the FO4 race.

use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;

use conv_core::engine::{Report, RuleFactory, RuleSet, per_record};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use super::{OBJECT_ID, fo76_to_fo4, form_ids, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "bridge_fo76_enemy_music_keywords", build };

const FO76_ENEMY_MUSIC_KEYWORDS: &[u32] = &[0x1D_4D53, 0x1D_49BB, 0x1D_4D54, 0x6A_C47B, 0x63_50BC, 0x63_5A6C, 0x65_107B, 0x8A_ADC9];

/// FO4 `NPC_` subrecords that follow `KWDA` in schema order: a new `KSIZ`/`KWDA` pair goes before the first
/// of them.
const AFTER_KWDA: &[[u8; 4]] = &[
    *b"APPR", *b"OBTE", *b"OBTF", *b"FULL", *b"OBTS", *b"STOP", *b"CNAM", *b"SHRT", *b"DATA", *b"DNAM", *b"PNAM",
    *b"HCLF", *b"BCLF", *b"ZNAM", *b"GNAM", *b"NAM5", *b"NAM6", *b"NAM7", *b"NAM4", *b"MWGT", *b"NAM8", *b"CS2H",
    *b"CS2K", *b"CS2D", *b"CS2E", *b"CS2F", *b"CSCR", *b"PFRN", *b"DOFT", *b"SOFT", *b"DPLT", *b"CRIF", *b"FTST",
    *b"QNAM", *b"MSDK", *b"MSDV", *b"TETI", *b"TEND", *b"MRSV", *b"FMRI", *b"FMRS", *b"FMIN", *b"ATTX",
];

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let (source_game, target_game) = (run.source_game, run.target_game);
    Ok(fo76_to_fo4(source_game, target_game).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let race_keywords = master_race_music_keywords(world);
        if race_keywords.is_empty() {
            return report;
        }
        let own = world.target.own_index();
        let changed = per_record(world, &[*b"NPC_"], |world, rec| {
            if rec.form_id >> 24 < own {
                return None;
            }
            let race = world.target_key(u32_at(rec.first(b"RNAM")?, 0)?);
            append_keywords(world, rec, race_keywords.get(&race)?)
        });
        report.changed(FACTORY.name, changed);
        report
    }
}

fn master_race_music_keywords(world: &World) -> FxHashMap<FormKey, Vec<FormKey>> {
    let mut races = FxHashMap::default();
    let Some(source) = &world.source else { return races };
    let source_own = source.own_index();
    for &raw in source.form_ids(b"RACE") {
        let Some(race) = source.read(raw) else { continue };
        let music: Vec<FormKey> = race
            .subs
            .iter()
            .filter(|s| s.sig == *b"KWDA")
            .flat_map(|s| form_ids(&s.data))
            .filter(|keyword| keyword >> 24 >= source_own && FO76_ENEMY_MUSIC_KEYWORDS.contains(&(keyword & OBJECT_ID)))
            .filter_map(|keyword| world.map_source(world.source_key(keyword)))
            .collect();
        if music.is_empty() {
            continue;
        }
        if let Some(target) = world.map_source(world.source_key(raw)).filter(|t| !world.is_target_plugin(*t)) {
            races.insert(target, music);
        }
    }
    races
}

fn append_keywords(world: &World, mut rec: Rec, keywords: &[FormKey]) -> Option<Rec> {
    let present: Vec<FormKey> =
        rec.subs.iter().filter(|s| s.sig == *b"KWDA").flat_map(|s| form_ids(&s.data)).map(|raw| world.target_key(raw)).collect();
    let missing: Vec<u8> = keywords
        .iter()
        .filter(|keyword| !present.contains(keyword))
        .filter_map(|keyword| world.target_raw(*keyword))
        .flat_map(u32::to_le_bytes)
        .collect();
    if missing.is_empty() {
        return None;
    }
    match rec.subs.iter_mut().find(|s| s.sig == *b"KWDA") {
        Some(kwda) => kwda.data.extend(missing),
        None => {
            let at = rec.subs.iter().position(|s| AFTER_KWDA.contains(&s.sig)).unwrap_or(rec.subs.len());
            rec.subs.insert(at, Sub { sig: *b"KWDA", data: missing });
        }
    }
    let count = rec.subs.iter().filter(|s| s.sig == *b"KWDA").map(|s| s.data.len() / 4).sum::<usize>() as u32;
    rec.set_or_insert_before(*b"KSIZ", &count.to_le_bytes(), &[*b"KWDA"]);
    Some(rec)
}
