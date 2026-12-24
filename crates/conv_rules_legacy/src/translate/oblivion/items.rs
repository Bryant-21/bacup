use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, Warning, World};

use super::super::fields::{Entry, edit};
use super::super::skills::{FO4_BOOK_ADVANCE_ACTOR_VALUE, fo4_book};
use super::progression::{self, FIRST_SKILL, SKILL_COUNT};

fn size(entry: &Entry, expected: usize) -> Result<(), String> {
    if entry.data.len() != expected {
        return Err(format!("{} requires {expected} bytes, got {}", String::from_utf8_lossy(&entry.sig), entry.data.len()));
    }
    Ok(())
}

fn unique<'a>(entries: &'a [Entry], sig: &[u8; 4]) -> Result<&'a Entry, String> {
    let mut matching = entries.iter().filter(|entry| entry.is(sig));
    let first = matching.next().ok_or_else(|| format!("missing required {}", String::from_utf8_lossy(sig)))?;
    if matching.next().is_some() { return Err(format!("duplicate {}", String::from_utf8_lossy(sig))); }
    Ok(first)
}

fn readable(entry: &Entry) -> Result<(), String> {
    let text = entry.text().ok_or_else(|| format!("{} has unresolved text", String::from_utf8_lossy(&entry.sig)))?;
    if text.starts_with("LOC_") { return Err(format!("{} contains unresolved remaster localization token {text}", String::from_utf8_lossy(&entry.sig))); }
    Ok(())
}

/// The effects a magic scroll casts on its reader, as the `EFID`/`EFIT` rows of its ENCH.
fn effects_on_reader(world: &World, entries: &[Entry]) -> Vec<Entry> {
    const SELF: [u8; 4] = [0; 4];
    let Some(scroll) = super::enchantment(world, entries) else { return Vec::new() };
    let raw = world.source.form_ids(b"ENCH").iter().find(|&&raw| world.source_key(raw) == Some(scroll));
    let Some(record) = raw.and_then(|&raw| world.source.read(raw)) else { return Vec::new() };
    let mut rows = Vec::new();
    for effect in record.subs.iter().skip_while(|s| s.sig != *b"EFID").collect::<Vec<_>>().chunk_by(|_, next| next.sig != *b"EFID") {
        if effect.iter().any(|s| s.sig == *b"EFIT" && s.data.get(16..20) == Some(&SELF)) {
            rows.extend(effect.iter().map(|s| Entry::bytes(&s.sig, &s.data)));
        }
    }
    rows
}

/// A scroll the reader is the target of, in TES4's ALCH shape: [`super::magic::lower`] turns it into the FO4 consumable,
/// as Skyrim's scrolls are.
fn scroll_as_potion(entries: &mut Vec<Entry>, effects: Vec<Entry>) -> Result<(), String> {
    let data = unique(entries, b"DATA")?;
    size(data, 10)?;
    let (value, weight) = (data.data[2..6].to_vec(), data.data[6..10].to_vec());
    entries.retain(|entry| matches!(&entry.sig, b"EDID" | b"OBND" | b"FULL" | b"MODL" | b"ICON"));
    entries.extend([Entry::bytes(b"DATA", &weight), Entry::bytes(b"ENIT", &[value, vec![1, 0, 0, 0]].concat())]);
    entries.extend(effects);
    Ok(())
}

fn lower_book(world: &World, entries: &mut Vec<Entry>) -> Result<Vec<Warning>, String> {
    // shortcut: a scroll cast on another target keeps its parchment only, FO4 reads no spell off a book; cast it once a runtime does.
    let warnings = super::enchantment(world, entries).map(|_| Warning::new("oblivion_target_scroll", "the scroll keeps no spell: its effects need a target")).into_iter().collect();
    for field in [b"FULL", b"DESC"] { readable(unique(entries, field)?)?; }
    let data = unique(entries, b"DATA")?;
    size(data, 10)?;
    // Without an enchantment, TES4's Scroll bit (0x01) only shows the text as a parchment note.
    let flags = data.data[0] & !1;
    if flags & !2 != 0 { return Err(format!("BOOK flags {flags:#04X} require an Oblivion scroll/runtime adapter")); }
    let teaches = match u32::from(data.data[1]) {
        skill if skill < SKILL_COUNT => progression::actor_value(world, FIRST_SKILL + skill),
        _ => None,
    };
    let weight = f32::from_le_bytes(data.data[6..10].try_into().unwrap());
    if !weight.is_finite() || weight < 0.0 { return Err("BOOK weight must be finite and nonnegative".into()); }
    let value = u32::from_le_bytes(data.data[2..6].try_into().unwrap());
    entries.retain(|entry| !matches!(&entry.sig, b"DATA" | b"SCRI" | b"EITM" | b"EAMT" | b"ENAM" | b"ANAM" | b"MODB" | b"MODT"));
    // Scroll is masked off above: FO4 bit 0 instead advances the actor value a skill book teaches.
    let advance = if teaches.is_some() { FO4_BOOK_ADVANCE_ACTOR_VALUE } else { 0 };
    entries.extend(fo4_book(value, weight, flags | advance, teaches));
    Ok(warnings)
}

fn lower_flora(entries: &mut Vec<Entry>) -> Result<Vec<Warning>, String> {
    let seasons = unique(entries, b"PFPC")?;
    size(seasons, 4)?;
    if seasons.data.iter().any(|chance| *chance > 100) { return Err("FLOR seasonal harvest chances exceed 100".into()); }
    if entries.iter().any(|entry| entry.is(b"PFIG")) {
        // The ingredient converts with its effects; its discovery order is in the magic catalog.
        size(unique(entries, b"PFIG")?, 4)?;
    }
    for entry in entries.iter_mut().filter(|entry| entry.is(b"PFPC")) { entry.kind = Kind::Fitted; }
    entries.retain(|entry| !matches!(&entry.sig, b"SCRI" | b"MODB" | b"MODT"));
    Ok(Vec::new())
}

pub(super) fn lower(world: &World, c: &mut Cand) -> Outcome {
    let sig = c.rec.sig;
    // FO4 has no record-level quest item; the B21_OB_Runtime quest holds these in a Quest Object alias.
    if matches!(&sig, b"MISC" | b"KEYM" | b"LIGH" | b"BOOK" | b"INGR" | b"ALCH" | b"SLGM") { c.rec.flags &= !0x400; }
    if !matches!(&sig, b"BOOK" | b"FLOR") { return Outcome::KEEP; }
    let mut potion = false;
    let result = edit(c, |entries| -> Result<Vec<Warning>, String> {
        let effects = if sig == *b"BOOK" { effects_on_reader(world, entries) } else { Vec::new() };
        if !effects.is_empty() {
            potion = true;
            return scroll_as_potion(entries, effects).map(|()| Vec::new());
        }
        let warnings = match &sig {
            b"BOOK" => lower_book(world, entries)?,
            _ => lower_flora(entries)?,
        };
        if !entries.iter().any(|entry| entry.is(b"OBND")) { entries.push(Entry::bytes(b"OBND", &[0; 12])); }
        entries.push(Entry::uint(b"KSIZ", 0));
        entries.push(Entry::bytes(b"KWDA", &[]));
        Ok(warnings)
    });
    if potion { c.rec.sig = *b"ALCH"; }
    match result {
        Ok(warnings) => Outcome { warnings, ..Outcome::KEEP },
        Err(error) => Outcome::fail(format!("oblivion {} {:06X}: {error}", String::from_utf8_lossy(&sig), c.source.local)),
    }
}

/// Whether [`lower`] keeps the record a book; the creature planner names what it follows by its source signature.
pub fn keeps_book(world: &World, c: &Cand) -> bool {
    let mut probe = Cand::new(c.source, c.rec.clone(), c.kinds.clone());
    matches!(lower(world, &mut probe).verdict, conv_translate::world::Verdict::Keep) && probe.rec.sig == *b"BOOK"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_core::strings::StringTables;
    use conv_translate::default::Decoder;
    use conv_translate::emit::Emitter;
    use conv_translate::slots::SchemaFlags;
    use conv_translate::world::{RunConfig, Verdict};
    use rustc_hash::FxHashMap;

    fn rec(sig: &[u8; 4], id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs }
    }

    fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub { Sub { sig: *sig, data } }

    fn world(source: Rec, masters: Vec<Arc<Plugin>>) -> World {
        World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "ImperialCity.esm".into(), target_localized: false }, Arc::new(Plugin::from_records("Oblivion.esm", &[], &[source]).unwrap()), false, FxHashMap::default(), vec![], masters).unwrap()
    }

    fn run(world: &World, source: &Rec) -> (Cand, Outcome) {
        let decoded = Decoder::new(world).decode(world, source);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        let outcome = lower(world, &mut cand);
        (cand, outcome)
    }

    fn book() -> Rec {
        rec(b"BOOK", 0x24550, vec![sub(b"EDID", b"Book1CheapBiographyofBarenziahvI\0".to_vec()), sub(b"FULL", b"Biography of Barenziah, v 1\0".to_vec()), sub(b"DESC", b"<FONT face=1>Book text\0".to_vec()), sub(b"DATA", [vec![0, 255], 1u32.to_le_bytes().to_vec(), 1f32.to_le_bytes().to_vec()].concat())])
    }

    #[test]
    fn quest_items_and_scripted_items_convert_for_the_runtime_quest_and_vmad() {
        for sig in [b"MISC", b"KEYM", b"LIGH", b"BOOK", b"INGR", b"ALCH", b"SLGM"] {
            let mut source = rec(sig, 0x800, vec![]);
            source.flags = 0x400;
            let w = world(source.clone(), vec![]);
            let (cand, _) = run(&w, &source);
            assert_eq!(cand.rec.flags & 0x400, 0, "{sig:?}");
        }
        // MS06ManaclesKey (0366BC): Quest Item, script 0E9CAC (OnAdd player sets MS06 80).
        let mut key = rec(b"KEYM", 0x366bc, vec![sub(b"EDID", b"MS06ManaclesKey\0".to_vec()), sub(b"FULL", b"Small Key\0".to_vec()), sub(b"SCRI", 0xe9cacu32.to_le_bytes().to_vec()), sub(b"DATA", vec![0; 8])]);
        key.flags = 0x400;
        let w = world(key.clone(), vec![]);
        let (cand, outcome) = run(&w, &key);
        assert_eq!(outcome.verdict, Verdict::Keep);
        assert_eq!(cand.rec.flags, 0);
        // TG05GrayFoxNote (00A1B1): a Quest Item Scroll-flag note with script 00A226.
        let mut note = rec(b"BOOK", 0xa1b1, vec![sub(b"EDID", b"TG05GrayFoxNote\0".to_vec()), sub(b"FULL", b"Note from Gray Fox\0".to_vec()), sub(b"SCRI", 0xa226u32.to_le_bytes().to_vec()), sub(b"DESC", b"<font face=5>Note text\0".to_vec()), sub(b"DATA", [vec![1, 255], 0u32.to_le_bytes().to_vec(), 0.1f32.to_le_bytes().to_vec()].concat())]);
        note.flags = 0x400;
        let w = world(note.clone(), vec![]);
        let (cand, outcome) = run(&w, &note);
        assert_eq!(outcome.verdict, Verdict::Keep);
        assert_eq!(cand.rec.flags, 0);
        assert!(!cand.rec.subs.iter().any(|s| s.sig == *b"SCRI"), "FO4 BOOK carries the script as VMAD, not SCRI");
    }

    #[test]
    fn ordinary_book_uses_fo4_data_flags_and_both_text_output_modes() {
        let source = book();
        let w = world(source.clone(), vec![]);
        let (cand, outcome) = run(&w, &source);
        assert_eq!(outcome.verdict, Verdict::Keep);
        assert_eq!(cand.rec.subs.iter().find(|s| s.sig == *b"DATA").unwrap().data, [1u32.to_le_bytes(), 1f32.to_le_bytes()].concat());
        assert_eq!(cand.rec.subs.iter().find(|s| s.sig == *b"DNAM").unwrap().data, [0; 13]);
        for localized in [false, true] {
            let mut emitter = Emitter::new("fo4", &[], localized.then(|| StringTables::new("en", [("en".into(), vec![])], [])));
            let output = emitter.emit(&w.target_defs, &w.source_defs, &SchemaFlags::of(&w.target_defs), &w.names, b"BOOK", &cand.rec, &cand.kinds);
            let desc = output.first(b"DESC").unwrap();
            if localized {
                assert_eq!(desc.len(), 4);
                assert!(emitter.strings.unwrap().touched_state().iter().any(|(_, rows, _)| rows.iter().any(|(_, text)| text == "<FONT face=1>Book text")));
            } else { assert_eq!(desc, source.first(b"DESC").unwrap()); }
        }
        {
            for (sig, bytes) in [(b"DATA", vec![0; 9]), (b"DATA", [vec![5, 255], vec![0; 8]].concat()), (b"DESC", b"LOC_BK_Book1CheapBiographyofBarenziahvI\0".to_vec())] {
                let mut source = book();
                source.remove_all(sig);
                source.subs.push(sub(sig, bytes));
                let w = world(source.clone(), vec![]);
                assert!(matches!(run(&w, &source).1.verdict, Verdict::Fail(_)), "{sig:?}");
            }
            let mut source = book();
            source.subs.iter_mut().find(|s| s.sig == *b"DATA").unwrap().data[0] = 2;
            let w = world(source.clone(), vec![]);
            let (cand, result) = run(&w, &source);
            assert_eq!(result.verdict, Verdict::Keep);
            assert_eq!(cand.rec.subs.iter().find(|s| s.sig == *b"DNAM").unwrap().data[0], 2);
        }
    }

    #[test]
    fn tomato_harvest_keeps_its_typed_ingredient() {
        let source = rec(b"FLOR", 0x9745, vec![sub(b"PFIG", 0x3369eu32.to_le_bytes().to_vec()), sub(b"PFPC", vec![80; 4])]);
        let w = world(source.clone(), vec![]);
        let (cand, result) = run(&w, &source);
        assert_eq!(result.verdict, Verdict::Keep);
        let source_key = w.source_key(0x3369e).unwrap();
        assert!(cand.rec.sites.iter().any(|site| matches!(site.kind, conv_translate::site::SiteKind::FormRef(key) if key == source_key)));
        let mut invalid = source.clone();
        invalid.subs[1].data[0] = 101;
        assert!(matches!(run(&w, &invalid).1.verdict, Verdict::Fail(_)));
        let mut barren = source.clone();
        barren.remove_all(b"PFIG");
        let (cand, outcome) = run(&w, &barren);
        assert_eq!(outcome.verdict, Verdict::Keep);
        assert_eq!(cand.rec.subs.iter().find(|sub| sub.sig == *b"PFPC").unwrap().data, [80; 4]);
    }
}
