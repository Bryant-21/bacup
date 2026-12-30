//! Item effects FO4's engine cannot run on its own (`ItemEffects/<plugin>.json`), for Tales.
//!
//! FO76 lets an enchantment read its strength from an actor value, usually through a curve (`MAGA`, `CVT0`), and
//! adds item bonuses to `STAT_*` actor values its damage code reads. FO4 has neither, so every such effect of an
//! enchantment, or of a perk an item grants, is listed with what it changes and how strong it is. Item mods that
//! grant a perk card's perk are listed too: Tales owns card ranks.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use conv_rules_fo76::omod_weapons::granted_perks::{card_perks, granted_perks};
use serde_json::{Map, Value, json};

use super::source::*;

pub const FEATURE: &str = "ItemEffects";
const VERSION: u32 = 1;

const EFFECT_FLAG_DETRIMENTAL: u32 = 0x4;
const MGEF_ACTOR_VALUE: usize = 72;
const EFIT_MAGNITUDE: usize = 4;
const LOCAL: u32 = 0xFF_FFFF;
const PLAYER_LEVEL: u32 = 0x32C;
/// FO76 engine actor values without an FO4 counterpart start here; the ones below keep their id.
const FIRST_FO76_ENGINE_VALUE: u32 = 0x38A;
const FIRST_RECORD_VALUE: u32 = 0x800;
const DAMAGE_RECEIVED: u32 = 0x397;
/// Bonuses without the `STAT_` prefix that need Tales as well.
const OTHER_STATS: [&str; 2] = ["EnableKillStreak", "HealthBonus"];

#[derive(Debug, Default, PartialEq)]
struct SourceEffect {
    base: u32,
    magnitude: f32,
    curve: Option<u32>,
    input: Option<u32>,
}

impl SourceEffect {
    fn scales(&self) -> bool {
        self.magnitude == 0.0 && self.input.is_some_and(|input| input != PLAYER_LEVEL)
    }
}

struct Base {
    actor_value: u32,
    detrimental: bool,
}

fn source_effects(subrecords: &[(String, Vec<u8>)]) -> Vec<SourceEffect> {
    let mut effects: Vec<SourceEffect> = Vec::new();
    for (signature, data) in subrecords {
        let raw = try_u32_at(data, 0).filter(|raw| *raw != 0);
        match (signature.as_str(), effects.last_mut()) {
            ("EFID", _) => effects.push(SourceEffect { base: raw.unwrap_or(0), ..SourceEffect::default() }),
            ("EFIT", Some(effect)) => effect.magnitude = try_f32_at(data, EFIT_MAGNITUDE).unwrap_or(0.0),
            ("CVT0", Some(effect)) => effect.curve = raw,
            ("MAGA", Some(effect)) => effect.input = raw,
            _ => {}
        }
    }
    effects
}

/// The converted index of each source effect. The converter only drops effects, and may remap a base to a vanilla
/// record, so equal counts pair by position and unequal ones by base object id, in order.
fn converted_indexes(source: &[SourceEffect], converted: &[u32]) -> Vec<Option<usize>> {
    if source.len() == converted.len() {
        return (0..source.len()).map(Some).collect();
    }
    let mut next = 0;
    source
        .iter()
        .map(|effect| {
            let found = next + converted[next..].iter().position(|base| base & LOCAL == effect.base & LOCAL)?;
            next = found + 1;
            Some(found)
        })
        .collect()
}

struct Builder<'a> {
    source: &'a Plugin,
    converted: &'a Plugin,
    converted_own: u32,
    root: &'a Path,
    actor_values: HashMap<u32, String>,
    curves: HashMap<u32, Value>,
}

impl Builder<'_> {
    fn converted_form(&self, object_id: u32) -> String {
        form_key(&self.converted.file_name, object_id & LOCAL)
    }

    fn base(&self, raw: u32) -> Result<Option<Base>> {
        let subrecords = self.source.subrecords(raw)?;
        let Some((_, data)) = subrecords.iter().find(|(signature, _)| signature == "DATA") else { return Ok(None) };
        let (Some(flags), Some(actor_value)) = (try_u32_at(data, 0), try_u32_at(data, MGEF_ACTOR_VALUE)) else {
            return Ok(None);
        };
        Ok(Some(Base { actor_value, detrimental: flags & EFFECT_FLAG_DETRIMENTAL != 0 }))
    }

    fn stat(&self, actor_value: u32) -> Option<&str> {
        if actor_value == DAMAGE_RECEIVED {
            return Some("DamageRecieved");
        }
        let name = self.actor_values.get(&actor_value)?;
        (name.starts_with("STAT_") || OTHER_STATS.contains(&name.as_str())).then_some(name)
    }

    fn input(&self, actor_value: u32) -> Value {
        match actor_value {
            FIRST_FO76_ENGINE_VALUE..FIRST_RECORD_VALUE => json!({"engine": actor_value}),
            ..FIRST_RECORD_VALUE => json!({"form": form_key("Fallout4.esm", actor_value)}),
            _ => json!({"form": self.converted_form(actor_value), "name": self.actor_values.get(&actor_value)}),
        }
    }

    fn curve(&mut self, raw: u32) -> Result<Value> {
        if let Some(known) = self.curves.get(&raw) {
            return Ok(known.clone());
        }
        let subrecords = self.source.subrecords(raw)?;
        let Some((_, name)) = subrecords.iter().find(|(signature, _)| signature == "JASF" || signature == "CRVE") else {
            return invalid(format!("Curve {raw:06X} names no file"));
        };
        let name = String::from_utf8_lossy(name).trim_end_matches('\0').replace('\\', "/").to_ascii_lowercase();
        let text = crate::util::named_fs::source::read_to_string(&self.root.join("misc/curvetables/json").join(&name))?;
        let document: Value = serde_json::from_str(&text).map_err(|error| CatalogError::Invalid(format!("Curve {name}: {error}")))?;
        let mut points: Vec<(f64, f64)> = document["curve"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|point| Some((point["x"].as_f64()?, point["y"].as_f64()?)))
            .collect();
        points.sort_by(|left, right| left.0.total_cmp(&right.0));
        points.dedup_by(|next, kept| next.0 == kept.0);
        if points.is_empty() {
            return invalid(format!("Curve {name} has no points"));
        }
        let points = json!(points);
        self.curves.insert(raw, points.clone());
        Ok(points)
    }

    fn effects(&mut self, raw: u32) -> Result<Vec<Value>> {
        let effects = source_effects(&self.source.subrecords(raw)?);
        let converted: Vec<u32> = self
            .converted
            .subrecords(self.converted_own | (raw & LOCAL))?
            .iter()
            .filter(|(signature, _)| signature == "EFID")
            .filter_map(|(_, data)| try_u32_at(data, 0))
            .collect();
        let mut rows = Vec::new();
        for (effect, index) in effects.iter().zip(converted_indexes(&effects, &converted)) {
            let (Some(index), Some(base)) = (index, self.base(effect.base)?) else { continue };
            let stat = self.stat(base.actor_value).map(str::to_owned);
            if !effect.scales() && (stat.is_none() || effect.magnitude == 0.0) {
                continue;
            }
            let mut row = object(json!({"index": index, "stat": stat, "negative": base.detrimental}));
            if effect.scales() {
                row.insert("input".into(), self.input(effect.input.expect("scales")));
                row.insert("curve".into(), effect.curve.map(|curve| self.curve(curve)).transpose()?.unwrap_or(Value::Null));
            } else {
                row.insert("magnitude".into(), json!(effect.magnitude));
            }
            rows.push(Value::Object(row));
        }
        Ok(rows)
    }

    /// Only records the converter wrote under their own id: one replaced by a vanilla record keeps FO4's behaviour.
    fn converted_ids(&self, signature: &str) -> Result<HashSet<u32>> {
        Ok(self.converted.index_rows(signature)?.into_iter().filter(|row| row.4 >> 24 == self.converted_own >> 24).map(|row| row.4 & LOCAL).collect())
    }
}

fn perk_abilities(subrecords: &[(String, Vec<u8>)]) -> Vec<u32> {
    let mut ability = false;
    let mut spells = Vec::new();
    for (signature, data) in subrecords {
        match signature.as_str() {
            "PRKE" => ability = data.first() == Some(&1),
            "PRKF" => ability = false,
            "DATA" if ability && data.len() == 4 => spells.extend(try_u32_at(data, 0)),
            _ => {}
        }
    }
    spells
}

fn build(source: &Plugin, converted: &Plugin, root: &Path, source_sha256: &str) -> Result<(Map<String, Value>, usize)> {
    let mut builder = Builder {
        source,
        converted,
        converted_own: (converted.masters()?.len() as u32) << 24,
        root,
        actor_values: source.index_rows("AVIF")?.into_iter().map(|row| (row.4, row.1)).collect(),
        curves: HashMap::new(),
    };
    let perks = source.index_rows("PERK")?.into_iter().map(|row| row.4).collect();
    let mut card_subrecords = Vec::new();
    for row in source.index_rows("PCRD")? {
        card_subrecords.extend(source.subrecords(row.4)?.into_iter().map(|(_, data)| data));
    }
    let cards = card_perks(&perks, card_subrecords.into_iter());

    let converted_omods = builder.converted_ids("OMOD")?;
    let mut card_grants = BTreeMap::new();
    let mut spell_perks: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    let mut seen_perks = HashSet::new();
    for row in source.index_rows("OMOD")? {
        if !converted_omods.contains(&row.4) {
            continue;
        }
        let subrecords = source.subrecords(row.4)?;
        let Some((_, data)) = subrecords.iter().find(|(signature, _)| signature == "DATA") else { continue };
        let (granted_cards, granted): (Vec<u32>, Vec<u32>) = granted_perks(data).into_iter().partition(|perk| cards.contains(perk));
        if !granted_cards.is_empty() {
            card_grants.insert(builder.converted_form(row.4), json!(granted_cards.iter().map(|perk| form_key(&source.file_name, *perk)).collect::<Vec<_>>()));
        }
        for perk in granted.into_iter().filter(|perk| seen_perks.insert(*perk)) {
            for spell in perk_abilities(&source.subrecords(perk)?) {
                spell_perks.entry(spell).or_default().push(builder.converted_form(perk));
            }
        }
    }

    let mut effects = BTreeMap::new();
    let mut count = 0;
    let names: HashMap<u32, String> = source.index_rows_of(Some(&["ENCH", "SPEL"]))?.into_iter().map(|row| (row.4, row.1)).collect();
    let mut enchantments: Vec<u32> = builder.converted_ids("ENCH")?.into_iter().filter(|id| names.contains_key(id)).collect();
    enchantments.sort_unstable();
    let converted_spells = builder.converted_ids("SPEL")?;
    let spells = spell_perks.keys().copied().filter(|id| converted_spells.contains(id));
    for id in enchantments.into_iter().chain(spells) {
        let rows = builder.effects(id)?;
        if rows.is_empty() {
            continue;
        }
        count += rows.len();
        effects.insert(builder.converted_form(id), json!({"editor_id": names.get(&id), "perks": spell_perks.get(&id), "effects": rows}));
    }
    let document = object(json!({
        "version": VERSION,
        "settings": {"source": {"plugin": source.file_name, "sha256": source_sha256}, "output_plugin": converted.file_name},
        "effects": effects,
        "card_grants": card_grants,
    }));
    Ok((document, count))
}

/// Returns the number of effects written.
pub fn emit_item_effects_catalog(source: &Plugin, converted: &Plugin, output_mod: &Path, source_root: &Path, source_sha256: &str) -> Result<usize> {
    let (document, count) = build(source, converted, source_root, source_sha256)?;
    write_document(FEATURE, &converted.file_name, &document, output_mod)?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(signature: &str, words: &[u32]) -> (String, Vec<u8>) {
        (signature.to_owned(), words.iter().flat_map(|word| word.to_le_bytes()).collect())
    }

    #[test]
    fn reads_scaled_fixed_and_level_effects() {
        let effects = source_effects(&[
            row("EFID", &[0x919FD8]),
            row("EFIT", &[1, 0, 0, 0]),
            row("CVT0", &[0x919FD4]),
            row("MAGA", &[0x2C4]),
            row("EFID", &[0x80B570]),
            row("EFIT", &[2, 1f32.to_bits(), 0, 0]),
            row("EFID", &[0x0856FA]),
            row("EFIT", &[3, 0, 0, 35]),
            row("CVT0", &[0x80F209]),
            row("MAGA", &[PLAYER_LEVEL]),
        ]);
        assert_eq!(effects.iter().map(SourceEffect::scales).collect::<Vec<_>>(), [true, false, false]);
        assert_eq!(effects[1].magnitude, 1.0);
        assert_eq!(converted_indexes(&effects, &[1, 2, 3]), [Some(0), Some(1), Some(2)]);
        assert_eq!(converted_indexes(&effects, &[0x0891_9FD8, 0x0000_0856FA]), [Some(0), None, Some(1)]);
    }

    #[test]
    fn perk_abilities_skip_entry_points() {
        let perk = [
            row("DATA", &[0]),
            ("PRKE".to_owned(), vec![1, 0, 0]),
            row("DATA", &[0x91547A]),
            ("PRKF".to_owned(), vec![]),
            ("PRKE".to_owned(), vec![2, 0, 0]),
            row("DATA", &[0x0102_0304]),
        ];
        assert_eq!(perk_abilities(&perk), [0x91547A]);
    }

    /// The installed game and the last conversion; run with `--ignored`.
    #[test]
    #[ignore]
    fn writes_the_installed_game() {
        let env = |name| std::path::PathBuf::from(std::env::var(name).unwrap());
        let (source, converted) = (Plugin::load(&env("ITEM_FX_SOURCE"), "fo76").unwrap(), Plugin::load(&env("ITEM_FX_CONVERTED"), "fo4").unwrap());
        let count = emit_item_effects_catalog(&source, &converted, &env("ITEM_FX_OUT"), &env("ITEM_FX_ROOT"), "").unwrap();
        assert!(count > 100, "{count}");
    }
}
