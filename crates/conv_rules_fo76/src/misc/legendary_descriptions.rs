//! The FO76 item-card line on legendary effect OMODs that ship an empty description. FO76 builds that line at
//! runtime from the effect's data; FO4 would show the effect name alone. This rebuilds it, in every FO76
//! language, from the first source that yields text: enchantment magic effects, perks the OMOD adds, actor
//! values it adds, then weapon and armor properties. It reads the FO76 source OMOD, since conversion drops
//! FO76-only properties. Magnitudes FO76 computes live ("Currently +X%") are dropped from the text and the
//! curve's maximum is kept.

use std::cell::RefCell;
use std::path::Path;
use std::sync::LazyLock;

use conv_codecs::obts::{OmodData, OmodTarget, Property};
use conv_codecs::{Codec, Game};
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec, Sig};
use conv_core::strings::{Kind, StringTables};
use conv_core::world::World;
use regex::Regex;
use rustc_hash::{FxHashMap, FxHashSet};

use super::vendors::output_record;
use crate::family::{Ctx, Tally, editor_id, u32_at};
use crate::omod_weapons::curves::Curves;

const LANGUAGES: [(&str, &str); 13] = [
    ("ChineseSimplified", "zhhans"),
    ("ChineseTraditional", "zhhant"),
    ("German", "de"),
    ("English", "en"),
    ("Spanish", "es"),
    ("Spanish_Mexico", "esmx"),
    ("French", "fr"),
    ("Italian", "it"),
    ("Japanese", "ja"),
    ("Korean", "ko"),
    ("Polish", "pl"),
    ("Portuguese_Brazil", "ptbr"),
    ("Russian", "ru"),
];
const ENGLISH: usize = 3;
const LEGENDARY_MOD: u32 = 0x10;
/// FO76 OMOD property ids: Fallout 4's plus FO76-only rows identified from the legendary records.
const WEAPON_PROPERTIES: [(u16, &str); 12] = [
    (51, "NumProjectiles"),
    (106, "DamageBonusMultiplier"),
    (0, "Speed"),
    (12, "AmmoCapacity"),
    (76, "ReloadSpeed"),
    (79, "AttackActionPointCost"),
    (90, "CriticalDamageMult"),
    (8, "CriticalChargeBonus"),
    (77, "DamageTypeValues"),
    (34, "AimModelMaxConeDegrees"),
    (41, "AimModelRecoilMaxDegPerShot"),
    (108, "WeightMult"),
];
const ARMOR_PROPERTIES: [(u16, &str); 1] = [(9, "DamageTypeValue")];
const FUNCTION_SET: u8 = 0;
const FUNCTION_MUL_ADD: u8 = 1;
const VALUE_FLOAT: u8 = 1;
const VALUE_FORM: u8 = 4;
const VALUE_FORM_FLOAT: u8 = 6;
const AVIF_MULTIPLY_BY_100: u32 = 0x80_0000;
const AVIF_PERCENTAGE: u32 = 0x100_0000;

type Localized = Vec<String>;

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Weapon,
    Armor,
}

impl Form {
    fn of(target: &OmodTarget) -> Option<Self> {
        match target {
            OmodTarget::FormType(t) if *t == u32::from_le_bytes(*b"WEAP") => Some(Self::Weapon),
            OmodTarget::FormType(t) if *t == u32::from_le_bytes(*b"ARMO") => Some(Self::Armor),
            _ => None,
        }
    }
    fn enchantment_property(self) -> u16 {
        if self == Self::Weapon { 65 } else { 0 }
    }
    fn actor_value_property(self) -> u16 {
        if self == Self::Weapon { 94 } else { 10 }
    }
    fn perk_property(self) -> u16 {
        if self == Self::Weapon { 116 } else { 18 }
    }
    fn properties(self) -> &'static [(u16, &'static str)] {
        if self == Self::Weapon { &WEAPON_PROPERTIES } else { &ARMOR_PROPERTIES }
    }
    fn label_prefix(self) -> &'static str {
        if self == Self::Weapon { "Weap" } else { "Armo" }
    }
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let (Some(extracted), Some(source)) = (ctx.source_extracted_dir.as_deref(), world.source.clone()) else { return Ok(tally) };
    if !world.target.is_localized() {
        tally.message = Some("describe_fo76_legendary_effects:skipped=target_not_localized".into());
        return Ok(tally);
    }

    let mut candidates: Vec<(Rec, Rec)> = Vec::new();
    for &raw in source.form_ids(b"OMOD") {
        let Some(omod) = source.read(raw).filter(|r| r.flags & LEGENDARY_MOD != 0) else { continue };
        let Some(target) = output_record(world, raw).filter(|t| t.sig == *b"OMOD") else { continue };
        if !has_text(world, &target) {
            candidates.push((target, omod));
        }
    }
    if candidates.is_empty() {
        tally.message = Some("describe_fo76_legendary_effects:described=0".into());
        return Ok(tally);
    }

    let Some(path) = source.path() else {
        tally.warnings.push("describe_fo76_legendary_effects: the source plugin has no file, so its string tables cannot be read".into());
        return Ok(tally);
    };
    let source_strings_error = |e: std::io::Error| ConversionError::context(format!("{}: source strings: {e}", source.name), e);
    let mut strings = StringTables::for_master(path, None).map_err(source_strings_error)?;
    // The regen converts a bare copy of the plugin in BACUP's temporary folder; like the record conversion, read the extraction's tables then.
    let loose = extracted.join("Strings");
    if strings.is_empty() && source_vfs::is_dir(&loose) {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        strings = StringTables::load_dir(&loose, &stem, None).map_err(source_strings_error)?;
    }
    if strings.is_empty() {
        tally.warnings.push(format!("describe_fo76_legendary_effects: no string tables beside {} or in {}", path.display(), loose.display()));
        return Ok(tally);
    }
    let data = Fo76Data::new(&source, &strings, extracted);

    let present = world.strings().map(StringTables::language_order).unwrap_or_default();
    let mut lines: FxHashMap<Localized, u32> = FxHashMap::default();
    let (mut described, mut undescribed) = (0, 0);
    for (mut target, omod) in candidates {
        let Some((text, _)) = data.describe(&omod) else {
            undescribed += 1;
            continue;
        };
        let Some(table) = world.strings_mut() else { break };
        let id = *lines.entry(text.clone()).or_insert_with(|| {
            let id = table.allocate(&text[ENGLISH], Kind::for_field(b"OMOD", b"DESC"));
            for (language, (_, code)) in LANGUAGES.iter().enumerate() {
                if present.iter().any(|p| p == code) {
                    table.set(code, id, text[language].clone());
                }
            }
            id
        });
        target.set_or_insert_before(*b"DESC", &id.to_le_bytes(), &DESC_BEFORE);
        tally.upserts.push(target);
        described += 1;
    }
    tally.changed = described;
    tally.message = Some(format!("describe_fo76_legendary_effects:described={described};undescribed={undescribed};distinct_lines={}", lines.len()));
    Ok(tally)
}

const DESC_BEFORE: [Sig; 11] = [*b"MODL", *b"MODT", *b"MODC", *b"MODS", *b"MODF", *b"DATA", *b"MNAM", *b"FNAM", *b"LNAM", *b"NAM1", *b"FLTR"];

fn has_text(world: &World<'_>, omod: &Rec) -> bool {
    let id = omod.first(b"DESC").and_then(|d| u32_at(d, 0)).unwrap_or(0);
    id != 0 && world.strings().and_then(|s| s.resolve(id)).is_some_and(|t| !t.trim().is_empty())
}

fn number(value: f64, sign: bool) -> String {
    let mut text = format!("{value:.2}").trim_end_matches('0').trim_end_matches('.').to_string();
    if text == "-0" || text.is_empty() {
        text = "0".into();
    }
    if sign && !text.starts_with('-') && text != "0" { format!("+{text}") } else { text }
}

#[derive(Clone, Default)]
struct Magnitudes {
    magnitude: Option<f64>,
    maximum: Option<f64>,
    dynamic: bool,
    duration: Option<f64>,
    value: Option<f64>,
    effect_actor_value: Option<Localized>,
}

static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<(?P<sign>\+)?(?P<name>[A-Za-z0-9_]+)(?:\.(?P<attr>[A-Za-z0-9_*.]+))?(?:=(?P<arg>[^>]+))?>").unwrap());
static LIVE_MAGNITUDE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<\+?(?:MAG|CURVE\.[^>]*)>").unwrap());
static MAXIMUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<\+?MAG\.MAX>").unwrap());
static VALUE_TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<\+?VALUE>").unwrap());
static CLAUSE_PARENTHESIS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s*\([^()<>]*<\+?MAG>\s*%?\s*\)").unwrap());
static CLAUSE_COMMA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[，,；;][^，,；;<>]*<\+?MAG>\s*%?\s*[。.]?\s*$").unwrap());
static CLAUSE_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s*[^\s<>]*\s*<\+?MAG>\s*%?\s*$").unwrap());

/// A sentence ends at CJK punctuation, or at . ! ? followed by a capital, Hangul, CJK or a token. Lowercase
/// continuations keep abbreviations ("pkt. obrażeń", "ед. урона") inside their sentence, and a period inside
/// a token ("<+MAG.MAX>") is never followed by whitespace.
fn sentences(text: &str) -> Vec<&str> {
    let starts_sentence = |c: char| {
        matches!(c, 'A'..='Z' | 'À'..='Ö' | 'Ø'..='Þ' | 'А'..='Я' | 'Ё' | '가'..='힣' | '\u{3040}'..='\u{30FF}' | '一'..='\u{9FFF}' | '<')
    };
    let (mut parts, mut start) = (Vec::new(), 0);
    for (at, c) in text.char_indices() {
        let end = at + c.len_utf8();
        let rest = &text[end..];
        let after_space = rest.trim_start();
        let ends = matches!(c, '。' | '！' | '？')
            || (matches!(c, '.' | '!' | '?') && after_space.len() < rest.len() && after_space.chars().next().is_some_and(starts_sentence));
        if ends {
            parts.push(&text[start..end]);
            start = end;
        }
    }
    parts.push(&text[start..]);
    parts.retain(|s| !s.trim().is_empty());
    parts
}

fn without_live_sentences(text: &str) -> Option<String> {
    let all = sentences(text);
    let kept: String = all.iter().filter(|s| !LIVE_MAGNITUDE.is_match(s)).copied().collect();
    let kept_count = all.iter().filter(|s| !LIVE_MAGNITUDE.is_match(s)).count();
    (kept_count > 0 && kept_count < all.len()).then(|| kept.trim().trim_end_matches(['.', '。']).to_string())
}

#[derive(Clone, Copy, PartialEq)]
enum Live {
    Keep,
    DropSentence,
    DropClause,
    Maximum,
    Strip,
}

fn live_strategy(english: &str, values: &Magnitudes) -> Live {
    if !(values.dynamic && LIVE_MAGNITUDE.is_match(english)) {
        Live::Keep
    } else if without_live_sentences(english).is_some() {
        Live::DropSentence
    } else if MAXIMUM.is_match(english) {
        Live::DropClause
    } else if values.maximum.is_some() {
        Live::Maximum
    } else {
        Live::Strip
    }
}

fn substitute(text: &str, values: &Magnitudes, globals: &FxHashMap<String, f64>, language: usize, seconds: &Localized, mut strategy: Live) -> Option<String> {
    let mut text = text.to_string();
    let mut values = values.clone();
    if matches!(strategy, Live::DropSentence | Live::DropClause) {
        match without_live_sentences(&text) {
            Some(without) => {
                text = without;
                strategy = Live::Keep;
            }
            None => {
                strategy = if MAXIMUM.is_match(&text) {
                    Live::DropClause
                } else if values.maximum.is_some() {
                    Live::Maximum
                } else {
                    Live::Strip
                }
            }
        }
    }
    match strategy {
        // "(obecnie <MAG>)" and "最多<MAG.MAX>%，目前為<MAG>%": a clause of its own goes whole; "up to +40%
        // Currently +X%" loses the word that introduces the live value. None may reach past another token.
        Live::DropClause => {
            let mut clause = CLAUSE_PARENTHESIS.replace_all(&text, "").into_owned();
            if clause == text {
                clause = CLAUSE_COMMA.replace_all(&text, "").into_owned();
            }
            if clause == text {
                clause = CLAUSE_WORD.replace_all(&text, "").into_owned();
            }
            text = clause.trim().trim_end_matches([',', '.', ';']).to_string();
        }
        Live::Maximum => values.magnitude = values.maximum,
        Live::Strip => text = LIVE_MAGNITUDE.replace_all(&text, "").replace(" %", "").trim_start_matches(['%', ' ']).trim().to_string(),
        Live::Keep | Live::DropSentence => {}
    }

    let mut unresolved = false;
    let mut out = String::new();
    let mut last = 0;
    for caps in TOKEN.captures_iter(&text) {
        let whole = caps.get(0).expect("group 0");
        out.push_str(&text[last..whole.start()]);
        last = whole.end();
        let name = caps["name"].to_uppercase();
        let attr = caps.name("attr").map_or_else(String::new, |a| a.as_str().to_uppercase());
        let sign = caps.name("sign").is_some();
        let arg = caps.name("arg").map(|a| a.as_str());
        let maximum = if values.maximum.is_some() || values.dynamic { values.maximum } else { values.magnitude };
        let replacement = match name.as_str() {
            "MAG" if attr == "MAX" && maximum.is_some() => maximum.map(|m| number(m, sign)),
            "MAG" if attr.is_empty() && values.magnitude.is_some() => values.magnitude.map(|m| number(m, sign)),
            "VALUE" => values.value.map(|v| number(v, sign)),
            "DUR" => values.duration.map(|d| {
                let label = &seconds[language];
                let follows = text[whole.end()..].trim_start().to_lowercase();
                let prefix: String = label.trim().to_lowercase().chars().take(3).collect();
                if label.trim().is_empty() || follows.starts_with(&prefix) { number(d, false) } else { number(d, false) + label }
            }),
            "GLOBAL" => arg.and_then(|a| globals.get(a)).map(|g| {
                let scale = attr.strip_prefix('*').map_or(1.0, |s| s.parse().unwrap_or(1.0));
                number(g * scale, sign)
            }),
            "EFFECT_AV" if attr == "NAME" => values.effect_actor_value.as_ref().map(|n| n[language].clone()),
            _ => None,
        };
        match replacement {
            Some(r) => out.push_str(&r),
            None => {
                unresolved = true;
                out.push_str(whole.as_str());
            }
        }
    }
    out.push_str(&text[last..]);
    let result = out.trim();
    (!unresolved && !result.is_empty()).then(|| result.to_string())
}

fn resolve(text: &Localized, values: &Magnitudes, globals: &FxHashMap<String, f64>, seconds: &Localized) -> Option<Localized> {
    let strategy = live_strategy(&text[ENGLISH], values);
    let resolved: Vec<Option<String>> = text.iter().enumerate().map(|(i, t)| substitute(t, values, globals, i, seconds, strategy)).collect();
    let english = resolved[ENGLISH].clone().filter(|t| !t.is_empty())?;
    Some(resolved.into_iter().map(|t| t.unwrap_or_else(|| english.clone())).collect())
}

fn join_lines(lines: Vec<Localized>) -> Localized {
    let mut unique: Vec<Localized> = Vec::new();
    for line in lines {
        if unique.iter().all(|seen| seen[ENGLISH] != line[ENGLISH]) {
            unique.push(line);
        }
    }
    (0..LANGUAGES.len()).map(|l| unique.iter().map(|line| line[l].as_str()).collect::<Vec<_>>().join(", ")).collect()
}

enum Setting {
    Text(Localized),
    Number(f64),
}

struct Fo76Data<'a> {
    source: &'a Plugin,
    strings: &'a StringTables,
    extracted: &'a Path,
    curves: RefCell<Curves>,
    own: u32,
    globals: FxHashMap<String, f64>,
    globals_by_id: FxHashMap<u32, f64>,
    settings: Vec<(String, Setting)>,
    seconds: Localized,
}

struct Effect {
    editor_id: String,
    description: Localized,
    data: Vec<u8>,
}

fn raws<'r>(rec: &'r Rec, sig: &Sig) -> Vec<&'r [u8]> {
    rec.subs.iter().filter(|s| s.sig == *sig).map(|s| s.data.as_slice()).collect()
}

fn per_effect<'r>(rows: &[&'r [u8]], index: usize, count: usize, owners: Option<&[usize]>) -> Option<&'r [u8]> {
    if rows.len() == count {
        return rows.get(index).copied();
    }
    let owners = owners?;
    (rows.len() == owners.len()).then(|| owners.iter().position(|o| *o == index)).flatten().map(|at| rows[at])
}

impl<'a> Fo76Data<'a> {
    fn new(source: &'a Plugin, strings: &'a StringTables, extracted: &'a Path) -> Self {
        let mut data = Self {
            source,
            strings,
            extracted,
            curves: RefCell::default(),
            own: source.own_index() << 24,
            globals: FxHashMap::default(),
            globals_by_id: FxHashMap::default(),
            settings: Vec::new(),
            seconds: Vec::new(),
        };
        for &raw in source.form_ids(b"GLOB") {
            let Some(glob) = source.read(raw) else { continue };
            let value = glob.first(b"FLTV").and_then(|d| u32_at(d, 0)).map_or(0.0, |b| f64::from(f32::from_bits(b)));
            data.globals_by_id.insert(raw & 0xFF_FFFF, value);
            if let Some(eid) = editor_id(&glob).filter(|e| !e.is_empty()) {
                data.globals.insert(eid, value);
            }
        }
        for &raw in source.form_ids(b"GMST") {
            let Some(rec) = source.read(raw) else { continue };
            let Some(eid) = editor_id(&rec).filter(|e| ["sPropModName", "fPropModScale", "sMagicEffectItemSeconds"].iter().any(|p| e.starts_with(p))) else { continue };
            let Some(bits) = rec.first(b"DATA").and_then(|d| u32_at(d, 0)) else { continue };
            let setting = if eid.starts_with('s') { Setting::Text(data.text(bits)) } else { Setting::Number(f64::from(f32::from_bits(bits))) };
            data.settings.retain(|(key, _)| *key != eid);
            data.settings.push((eid, setting));
        }
        data.seconds = match data.settings.iter().find(|(k, _)| k == "sMagicEffectItemSecondsPlural") {
            Some((_, Setting::Text(text))) => text.clone(),
            _ => vec![" seconds".to_string(); LANGUAGES.len()],
        };
        data
    }

    fn text(&self, id: u32) -> Localized {
        let english = self.strings.get("en", id).unwrap_or("");
        LANGUAGES.iter().map(|(_, code)| self.strings.get(code, id).filter(|t| !t.is_empty()).unwrap_or(english).to_string()).collect()
    }

    fn record(&self, sig: &Sig, local: u32) -> Option<Rec> {
        self.source.read(self.own | (local & 0xFF_FFFF)).filter(|r| r.sig == *sig)
    }

    fn lstring(&self, rec: &Rec, sig: &Sig) -> Localized {
        self.text(rec.first(sig).and_then(|d| u32_at(d, 0)).unwrap_or(0))
    }

    fn curve_maximum(&self, form_id: u32) -> Option<f64> {
        self.curves.borrow_mut().maximum(self.source, self.extracted, self.own | (form_id & 0xFF_FFFF))
    }

    fn actor_value_name(&self, form_id: u32) -> Option<Localized> {
        let name = self.lstring(&self.record(b"AVIF", form_id)?, b"FULL");
        (!name[ENGLISH].is_empty()).then_some(name)
    }

    fn enchantment_lines(&self, form_id: u32) -> Option<Vec<Localized>> {
        let ench = self.record(b"ENCH", form_id)?;
        let effects: Vec<Option<Effect>> = raws(&ench, b"EFID")
            .iter()
            .map(|d| {
                let rec = self.record(b"MGEF", u32_at(d, 0)?)?;
                Some(Effect { editor_id: editor_id(&rec).unwrap_or_default().to_lowercase(), description: self.lstring(&rec, b"DNAM"), data: rec.first(b"DATA").unwrap_or_default().to_vec() })
            })
            .collect();
        // FO76 pairs human and ghoul-player variants of one line and picks one by condition; Fallout 4 players are human.
        let has_human_variant = effects.iter().flatten().any(|e| e.editor_id.contains("human"));
        let mut lines = Vec::new();
        for (index, effect) in effects.iter().enumerate() {
            let Some(effect) = effect.as_ref().filter(|e| !e.editor_id.contains("ghoul")) else { continue };
            if !effect.description[ENGLISH].trim().is_empty() {
                if (has_human_variant && !effect.editor_id.contains("human")) || effect.description[ENGLISH].to_lowercase().contains("mod only") {
                    continue;
                }
                let values = self.effect_magnitudes(&ench, index, effects.len());
                lines.extend(resolve(&effect.description, &values, &self.globals, &self.seconds));
                continue;
            }
            lines.extend(self.applied_perk(effect).and_then(|perk| self.perk_line(&perk)));
        }
        Some(lines)
    }

    fn perk_line(&self, perk: &Rec) -> Option<Localized> {
        resolve(&self.lstring(perk, b"DESC"), &Magnitudes { dynamic: true, ..Magnitudes::default() }, &self.globals, &self.seconds)
    }

    fn effect_magnitudes(&self, ench: &Rec, index: usize, count: usize) -> Magnitudes {
        let mut values = Magnitudes::default();
        let flags = raws(ench, b"MAGF");
        let curve_owners: Option<Vec<usize>> = (flags.len() == count).then(|| (0..count).filter(|i| u32_at(flags[*i], 0) == Some(1)).collect());
        let uses_curve = curve_owners.as_ref().is_some_and(|o| o.contains(&index));
        let owners = curve_owners.as_deref();
        if let Some(efit) = per_effect(&raws(ench, b"EFIT"), index, count, None).filter(|d| d.len() >= 16) {
            let magnitude = f64::from(f32::from_bits(u32_at(efit, 4).unwrap_or(0)));
            values.magnitude = (!(uses_curve && magnitude == 0.0)).then_some(magnitude);
            values.duration = Some(f64::from(u32_at(efit, 12).unwrap_or(0)));
        }
        if let Some(glob) = per_effect(&raws(ench, b"MAGG"), index, count, None).filter(|d| !d.is_empty()) {
            values.magnitude = u32_at(glob, 0).and_then(|g| self.globals_by_id.get(&(g & 0xFF_FFFF)).copied());
        }
        let curve = per_effect(&raws(ench, b"CVT0"), index, count, owners).filter(|d| !d.is_empty());
        let actor_value = per_effect(&raws(ench, b"MAGA"), index, count, owners).filter(|d| !d.is_empty());
        if let Some(curve) = curve {
            values.maximum = u32_at(curve, 0).and_then(|c| self.curve_maximum(c));
            if actor_value.is_some() {
                values.dynamic = true;
            } else {
                values.magnitude = values.maximum;
            }
        } else if actor_value.is_some() {
            values.dynamic = true;
        }
        values.effect_actor_value = actor_value.and_then(|a| u32_at(a, 0)).and_then(|a| self.actor_value_name(a));
        values
    }

    fn applied_perk(&self, effect: &Effect) -> Option<Rec> {
        let mut found: Vec<Rec> = Vec::new();
        let mut seen = FxHashSet::default();
        for word in effect.data.chunks_exact(4) {
            let candidate = u32::from_le_bytes(word.try_into().expect("4 bytes"));
            if candidate == 0 || candidate >= 0x100_0000 || !seen.insert(candidate) {
                continue;
            }
            found.extend(self.record(b"PERK", candidate));
        }
        (found.len() == 1).then(|| found.remove(0))
    }

    fn property_value(&self, bits: u32, step: u32) -> Option<f64> {
        let value = f64::from(f32::from_bits(bits));
        if value == 0.0 && f32::from_bits(step) != 0.0 { self.curve_maximum(step) } else { Some(value) }
    }

    fn actor_value_line(&self, prop: &Property) -> Option<Localized> {
        let record = if prop.value1 & 0xFF_FFFF != 0 { self.record(b"AVIF", prop.value1)? } else { return None };
        let value = self.property_value(prop.value2, prop.step).filter(|v| *v != 0.0)?;
        let description = self.lstring(&record, b"DESC");
        if VALUE_TOKEN.is_match(&description[ENGLISH]) {
            return resolve(&description, &Magnitudes { value: Some(value), ..Magnitudes::default() }, &self.globals, &self.seconds);
        }
        let name = self.actor_value_name(prop.value1)?;
        let flags = record.first(b"AVFL").and_then(|d| u32_at(d, 0)).unwrap_or(0);
        let percent = flags & (AVIF_PERCENTAGE | AVIF_MULTIPLY_BY_100) != 0;
        let shown = if flags & AVIF_MULTIPLY_BY_100 != 0 { value * 100.0 } else { value };
        Some(name.iter().map(|n| format!("{}{} {n}", number(shown, true), if percent { "%" } else { "" })).collect())
    }

    fn label(&self, form: &str, property: &str) -> Option<(&Localized, f64)> {
        let prefix = format!("sPropModName{form}");
        self.settings.iter().find_map(|(key, setting)| {
            let suffix = key.strip_prefix(&prefix)?;
            let letters = suffix.strip_suffix(property)?;
            let Setting::Text(text) = setting else { return None };
            letters.bytes().all(|b| b.is_ascii_lowercase()).then(|| {
                let scale = self.settings.iter().find(|(k, _)| *k == format!("fPropModScale{form}{suffix}"));
                (text, if let Some((_, Setting::Number(s))) = scale { *s } else { 1.0 })
            })
        })
    }

    fn property_line(&self, form: Form, prop: &Property) -> Option<Localized> {
        let name = form.properties().iter().find(|(id, _)| *id == prop.property).map(|(_, n)| *n)?;
        if prop.function_type == FUNCTION_SET {
            return None;
        }
        if name.starts_with("DamageTypeValue") {
            return self.damage_type_line(form, prop);
        }
        let (text, scale) = self.label(form.label_prefix(), name)?;
        let value = if prop.value_type == VALUE_FLOAT { self.property_value(prop.value1, prop.step) } else { Some(f64::from(prop.value1)) };
        let value = value.filter(|v| *v != 0.0)?;
        let percent = prop.function_type == FUNCTION_MUL_ADD || name.ends_with("Mult") || name.ends_with("Multiplier");
        let shown = value * scale * if percent { 100.0 } else { 1.0 };
        Some(text.iter().map(|label| format!("{}{} {label}", number(shown, true), if percent { "%" } else { "" })).collect())
    }

    fn damage_type_line(&self, form: Form, prop: &Property) -> Option<Localized> {
        let record = self.record(b"DMGT", prop.value1)?;
        let value = self.property_value(prop.value2, prop.step).filter(|v| *v != 0.0)?;
        if form == Form::Armor {
            let name = self.actor_value_name(record.first(b"DNAM").and_then(|d| u32_at(d, 0))?)?;
            return Some(name.iter().map(|n| format!("{} {n}", number(value, true))).collect());
        }
        let name = self.lstring(&record, b"FULL");
        let percent = prop.function_type == FUNCTION_MUL_ADD;
        let shown = if percent { value * 100.0 } else { value };
        (!name[ENGLISH].is_empty()).then(|| name.iter().map(|n| format!("{}{} {n}", number(shown, true), if percent { "%" } else { "" })).collect())
    }

    fn describe(&self, omod: &Rec) -> Option<(Localized, &'static str)> {
        let data = OmodData::parse(omod.first(b"DATA")?, Game::Fo76)?;
        let form = Form::of(&data.target)?;
        let props = &data.properties;
        let enchantments: Vec<Localized> =
            props.iter().filter(|p| p.property == form.enchantment_property() && p.value_type == VALUE_FORM).flat_map(|p| self.enchantment_lines(p.value1).unwrap_or_default()).collect();
        if !enchantments.is_empty() {
            return Some((join_lines(enchantments), "enchantment"));
        }
        let perks: Vec<Localized> = props.iter().filter(|p| p.property == form.perk_property()).filter_map(|p| self.perk_line(&self.record(b"PERK", p.value1)?)).collect();
        if !perks.is_empty() {
            return Some((join_lines(perks), "perk"));
        }
        let actor_values: Vec<Localized> =
            props.iter().filter(|p| p.property == form.actor_value_property() && p.value_type == VALUE_FORM_FLOAT).filter_map(|p| self.actor_value_line(p)).collect();
        if !actor_values.is_empty() {
            return Some((join_lines(actor_values), "actor_value"));
        }
        let mut by_table: Vec<&Property> = props.iter().filter(|p| form.properties().iter().any(|(id, _)| *id == p.property)).collect();
        by_table.sort_by_key(|p| form.properties().iter().position(|(id, _)| *id == p.property));
        let properties: Vec<Localized> = by_table.into_iter().filter_map(|p| self.property_line(form, p)).collect();
        (!properties.is_empty()).then(|| (join_lines(properties), "property"))
    }
}

#[cfg(test)]
mod tests;
