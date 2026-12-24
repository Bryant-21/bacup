//! Terminals linked to a door (`LinkTerminalDoor`) whose FO76 base's native terminal (`NTRM`) was lost get
//! the menu items FO4 would have inherited from it. FO4's terminal menu (`TerminalMenu::PopulateList`)
//! inherits the native terminal of each linked ref's base; that is how a vanilla terminal with no items opens
//! a `RequiresTerminal` door. FO76 gives nearly every door base `NTRM` nativeDoorTerminal, but a base sharing
//! an EditorID with a `Fallout4.esm` door collapses onto it, and 221 such FO4 doors have no `NTRM`.
//! Overriding the vanilla doors would change Commonwealth terminals too, so the terminal's own base gets the
//! native terminal's items ("> Door Control" -> nativeDoorTerminalSubMenu), or one such submenu item opening
//! it.

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::family::u32_at;

pub const FACTORY: RuleFactory = RuleFactory { name: "restore_terminal_native_door_controls", build };

const LINK_TERMINAL_DOOR: u32 = 0x0F_E749;
const NATIVE_DOOR_TERMINAL: u32 = 0x10_8BC2;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::family::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

fn first_u32(rec: &Rec, sig: &[u8; 4]) -> Option<u32> {
    rec.first(sig).and_then(|d| u32_at(d, 0)).filter(|v| *v != 0)
}

fn item_blocks(rec: &Rec) -> Vec<Vec<Sub>> {
    let mut blocks: Vec<Vec<Sub>> = Vec::new();
    for sub in rec.subs.iter().skip_while(|s| s.sig != *b"ITXT") {
        if sub.sig == *b"ITXT" {
            blocks.push(Vec::new());
        }
        blocks.last_mut().unwrap().push(sub.clone());
    }
    blocks
}

fn tnam(block: &[Sub]) -> Option<u32> {
    block.iter().find(|s| s.sig == *b"TNAM").and_then(|s| u32_at(&s.data, 0))
}

fn add_items(term: &mut Rec, items: &[Vec<Sub>]) -> bool {
    let mut present: FxHashSet<u32> = term.subs.iter().filter(|s| s.sig == *b"TNAM").filter_map(|s| u32_at(&s.data, 0)).collect();
    let mut next_id = term.subs.iter().filter(|s| s.sig == *b"ITID").filter_map(|s| s.data.get(..2)).map(|d| u16::from_le_bytes([d[0], d[1]])).max().unwrap_or(0);
    let mut added = 0u32;
    for item in items {
        if !tnam(item).is_some_and(|t| present.insert(t)) {
            continue;
        }
        next_id += 1;
        term.subs.extend(item.iter().map(|sub| match &sub.sig {
            b"ITID" => Sub { sig: sub.sig, data: next_id.to_le_bytes().to_vec() },
            _ => sub.clone(),
        }));
        added += 1;
    }
    if added == 0 {
        return false;
    }
    let count = first_u32(term, b"ISIZ").unwrap_or(0) + added;
    match term.subs.iter_mut().find(|s| s.sig == *b"ISIZ") {
        Some(s) => s.data = count.to_le_bytes().to_vec(),
        None => {
            let at = term.subs.iter().position(|s| s.sig == *b"ITXT").unwrap_or(term.subs.len());
            term.subs.insert(at, Sub { sig: *b"ISIZ", data: count.to_le_bytes().to_vec() });
        }
    }
    true
}

/// What FO4 would have inherited from `native`: its items when they are all plain submenus (FO76's
/// `nativeDoorTerminal` 108BC3 maps by EditorID to FO4's wrapper 108BC2, whose one item opens
/// nativeDoorTerminalSubMenu), else one `submenu` item opening `native` itself.
fn inherited_items(native: &Rec, submenu: &[Sub]) -> (Vec<Vec<Sub>>, bool) {
    let anam = submenu.iter().find(|s| s.sig == *b"ANAM").map(|s| &s.data);
    let blocks = item_blocks(native);
    if !blocks.is_empty() && blocks.iter().all(|b| tnam(b).is_some() && b.iter().find(|s| s.sig == *b"ANAM").map(|s| &s.data) == anam) {
        return (blocks, true);
    }
    let item = submenu.iter().map(|s| if s.sig == *b"TNAM" { Sub { sig: s.sig, data: native.form_id.to_le_bytes().to_vec() } } else { s.clone() }).collect();
    (vec![item], false)
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        Self::restore(world, |world, raw, terminals, link| {
            world.with_target_subrecords(raw, |subs| {
                let base = subs.clone().find(|(sig, _)| sig == b"NAME").and_then(|(_, data)| u32_at(data, 0)).filter(|b| *b != 0 && terminals.contains(b))?;
                let doors = subs.filter(|(sig, data)| sig == b"XLKR" && u32_at(data, 0) == Some(link)).filter_map(|(_, data)| u32_at(data, 4)).collect();
                Some((base, doors))
            })?
        })
    }
}

impl Rules {
    fn restore(
        world: &mut World<'_>,
        placed_terminal: impl Fn(&World<'_>, u32, &FxHashSet<u32>, u32) -> Option<(u32, Vec<u32>)> + Sync,
    ) -> Report {
        let mut report = Report::default();
        let Some(source) = world.source.clone() else { return report };
        let Some(fallout4) = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")) else { return report };
        let fallout4 = (fallout4 as u32) << 24;
        let link = fallout4 | LINK_TERMINAL_DOOR;
        let own = world.target.own_index();
        let source_own = source.own_index() << 24;
        let frozen = &*world;
        let terminals: FxHashSet<_> = frozen.target.form_ids(b"TERM").iter().copied().filter(|base| base >> 24 == own).collect();
        let placed: Vec<(u32, Vec<u32>)> = frozen
            .target_form_ids(b"REFR")
            .into_par_iter()
            .filter(|raw| raw >> 24 == own)
            .filter_map(|raw| placed_terminal(frozen, raw, &terminals, link))
            .collect();
        let lost_native = |door: u32| -> Option<u32> {
            let rec = frozen.target_record(door)?;
            let base = frozen.record(frozen.target_key(first_u32(&rec, b"NAME")?))?;
            if base.has(b"NTRM") {
                return None;
            }
            let source_door = source.read(source_own | (door & 0x00FF_FFFF))?;
            let source_base = source.read(first_u32(&source_door, b"NAME")?)?;
            let native = frozen.source_key(first_u32(&source_base, b"NTRM")?);
            frozen.map_source(native).and_then(|t| frozen.target_raw(t))
        };
        let mut natives: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        let mut blocked = FxHashSet::default();
        for (base, doors) in &placed {
            let found: Vec<u32> = doors.iter().filter_map(|d| lost_native(*d)).collect();
            if found.is_empty() {
                blocked.insert(*base);
                continue;
            }
            let list = natives.entry(*base).or_default();
            for n in found {
                if !list.contains(&n) {
                    list.push(n);
                }
            }
        }
        natives.retain(|base, _| !blocked.contains(base));
        if natives.is_empty() {
            return report;
        }
        let Some(template) = frozen.record(frozen.target_key(fallout4 | NATIVE_DOOR_TERMINAL)) else { return report };
        let submenu = item_blocks(&template).into_iter().next().unwrap_or_default();
        let mut native_ids: Vec<u32> = natives.values().flatten().copied().collect();
        native_ids.sort_unstable();
        native_ids.dedup();
        let is_localized_text = |sub: &Sub| sub.data.len() == 4 && matches!(&sub.sig, b"ITXT" | b"RNAM");
        let mut inherited_records = Vec::new();
        for native in native_ids {
            let Some(mut rec) = world.record(world.target_key(native)).filter(|r| r.sig == *b"TERM") else { continue };
            rec.form_id = native;
            let (blocks, own_items) = inherited_items(&rec, &submenu);
            let items = Rec { subs: blocks.concat(), ..rec };
            let localize = world.target.is_localized() && (!own_items || native >> 24 != own) && items.subs.iter().any(is_localized_text);
            inherited_records.push((native, items, localize));
        }
        if inherited_records.iter().any(|(_, _, localize)| *localize) {
            world.prepare_master_text_strings(|world| {
                inherited_records
                    .iter()
                    .filter(|(_, _, localize)| *localize)
                    .flat_map(|(_, rec, _)| rec.subs.iter())
                    .filter(|sub| is_localized_text(sub))
                    .map(|sub| {
                        let id = u32_at(&sub.data, 0).unwrap();
                        let text = if id == 0 { Some(String::new()) } else { world.master_strings(0).and_then(|t| t.resolve(id)).map(str::to_string) };
                        (id, text)
                    })
                    .collect()
            });
        }
        let mut inherited: FxHashMap<u32, Vec<Vec<Sub>>> = FxHashMap::default();
        for (native, mut items, localize) in inherited_records {
            if localize {
                crate::quests::reintern_lstrings(world, &mut items, &[(b"TERM", b"ITXT"), (b"TERM", b"RNAM")]);
            }
            inherited.insert(native, item_blocks(&items));
        }
        let mut bases: Vec<u32> = natives.keys().copied().collect();
        bases.sort_unstable();
        let mut changed = Vec::new();
        for base in bases {
            let Some(mut term) = world.target_record(base) else { continue };
            let items: Vec<Vec<Sub>> = natives[&base].iter().filter_map(|n| inherited.get(n)).flatten().cloned().collect();
            if add_items(&mut term, &items) {
                changed.push(term);
            }
        }
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::mapper::MapperTable;
    use conv_core::plugin::{FLAG_COMPRESSED, Plugin};
    use conv_core::strings::{Kind, MasterStrings, StringTables};
    use std::io::Write;
    use std::sync::Arc;

    fn sub(sig: &[u8; 4], data: &[u8]) -> Sub {
        Sub { sig: *sig, data: data.to_vec() }
    }

    fn form(sig: &[u8; 4], id: u32) -> Sub {
        sub(sig, &id.to_le_bytes())
    }

    fn record(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn encode_record(out: &mut Vec<u8>, rec: &Rec) {
        let mut payload = Vec::new();
        for s in &rec.subs {
            regen_taps::write::encode_subrecord(&mut payload, s.sig, &s.data);
        }
        if rec.flags & FLAG_COMPRESSED != 0 {
            let mut compressor = flate2::write::ZlibEncoder::new((payload.len() as u32).to_le_bytes().to_vec(), flate2::Compression::default());
            compressor.write_all(&payload).unwrap();
            payload = compressor.finish().unwrap();
        }
        out.extend_from_slice(&rec.sig);
        for word in [payload.len() as u32, rec.flags, rec.form_id, rec.version_control] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(&rec.form_version.to_le_bytes());
        out.extend_from_slice(&rec.version2.to_le_bytes());
        out.extend_from_slice(&payload);
    }

    #[test]
    fn borrowed_scan_writes_the_same_terminal_bytes_as_the_owned_scan() {
        let own = 0x0100_0000;
        let terminal = own | 0x800;
        let blocked = own | 0x801;
        let door_base = 0x810;
        let first_door = own | 0x811;
        let second_door = own | 0x812;
        let placed = own | 0x820;
        let appended = own | 0x821;
        let edited = own | 0x822;
        let deleted = own | 0x823;
        let link = |door: u32| sub(b"XLKR", &[LINK_TERMINAL_DOOR.to_le_bytes(), door.to_le_bytes()].concat());

        let master_header = Plugin::from_records("Fallout4.esm", &[], &[]).unwrap();
        let mut master_bytes = master_header.bytes().to_vec();
        master_bytes[8] = 0x80;
        encode_record(&mut master_bytes, &record(b"DOOR", door_base, Vec::new()));
        encode_record(&mut master_bytes, &record(b"TERM", NATIVE_DOOR_TERMINAL, vec![
            form(b"ITXT", 7), form(b"RNAM", 8), sub(b"ANAM", &[4]), sub(b"ITID", &[1, 0]), form(b"TNAM", 0x900),
        ]));
        encode_record(&mut master_bytes, &record(b"TERM", 0x901, Vec::new()));
        let master = Arc::new(Plugin::from_bytes("Fallout4.esm", master_bytes).unwrap());

        let strings_dir = tempfile::tempdir().unwrap();
        let master_path = strings_dir.path().join("Fallout4.esm");
        std::fs::write(&master_path, master.bytes()).unwrap();
        std::fs::create_dir(strings_dir.path().join("Strings")).unwrap();
        let text = b"Door control\0Open the door\0";
        let mut string_bytes: Vec<_> = [2, text.len() as u32, 7, 0, 8, 13].into_iter().flat_map(u32::to_le_bytes).collect();
        string_bytes.extend_from_slice(text);
        std::fs::write(strings_dir.path().join("Strings/Fallout4_en.strings"), string_bytes).unwrap();
        let strings = Arc::new(MasterStrings::new(vec![master_path]));

        let source = Arc::new(Plugin::from_records("SeventySix.esm", &[], &[
            record(b"REFR", first_door & 0xFF_FFFF, vec![form(b"NAME", 0x830)]),
            record(b"REFR", second_door & 0xFF_FFFF, vec![form(b"NAME", 0x831)]),
            record(b"DOOR", 0x830, vec![form(b"NTRM", 0x840)]),
            record(b"DOOR", 0x831, vec![form(b"NTRM", 0x841)]),
        ]).unwrap());
        let mapper = MapperTable { map: vec![
            (("SeventySix.esm".into(), 0x840), ("Fallout4.esm".into(), NATIVE_DOOR_TERMINAL)),
            (("SeventySix.esm".into(), 0x841), ("Fallout4.esm".into(), 0x901)),
        ], ..MapperTable::default() };

        let header = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut target_bytes = header.bytes().to_vec();
        target_bytes[8] = 0x80;
        for id in [terminal, blocked] {
            encode_record(&mut target_bytes, &record(b"TERM", id, vec![form(b"BSIZ", 0)]));
        }
        for id in [first_door, second_door] {
            encode_record(&mut target_bytes, &record(b"REFR", id, vec![form(b"NAME", door_base)]));
        }
        for id in [placed, edited, deleted] {
            encode_record(&mut target_bytes, &record(b"REFR", id, vec![form(b"NAME", terminal)]));
        }
        let mut winner = record(b"REFR", placed, vec![
            link(second_door), sub(b"VMAD", &vec![0; 70_000]), form(b"NAME", terminal), form(b"NAME", blocked),
            link(first_door), link(second_door), form(b"XLKR", LINK_TERMINAL_DOOR),
        ]);
        winner.flags = FLAG_COMPRESSED;
        encode_record(&mut target_bytes, &winner);
        let mut ordinary = record(b"REFR", own | 0x10000, vec![form(b"NAME", door_base), sub(b"VMAD", &[0; 128]), sub(b"DATA", &[0; 24])]);
        for i in 0..100_000 {
            ordinary.form_id = (own | 0x10000) + i;
            encode_record(&mut target_bytes, &ordinary);
        }
        let fixture = || {
            let mut world = World::new(Plugin::from_bytes("Out.esm", target_bytes.clone()).unwrap(), vec![Arc::clone(&master)], Some(Arc::clone(&source)))
                .with_mapper(&mapper)
                .with_master_strings(Arc::clone(&strings))
                .with_strings(|| Some(StringTables::new("en", [("en".into(), vec![(19, "Door control".into())])], [(19, Kind::Strings)])));
            world.commit(vec![record(b"REFR", edited, vec![form(b"NAME", blocked), link(first_door)])]);
            world.add(record(b"REFR", appended, vec![form(b"NAME", blocked)]));
            world.delete(deleted);
            world
        };

        let mut before = fixture();
        let expected = Rules::restore(&mut before, |world, raw, terminals, link| {
            let rec = world.target_record(raw)?;
            let base = first_u32(&rec, b"NAME").filter(|b| terminals.contains(b))?;
            let doors = rec.subs.iter().filter(|s| s.sig == *b"XLKR" && u32_at(&s.data, 0) == Some(link)).filter_map(|s| u32_at(&s.data, 4)).collect();
            Some((base, doors))
        });
        let mut after = fixture().with_master_text_strings(|requests| {
            let pair: [(u32, Option<String>); 2] = [(7, Some("Door control".into())), (8, Some("Open the door".into()))];
            assert_eq!(requests, [pair.clone(), pair].concat());
            Some(StringTables::new("en", [("en".into(), vec![(19, "Door control".into())])], [(19, Kind::Strings)])
                .with_known_free_ids([1, 2, 3, 4].into()))
        });
        assert_eq!(Rules.run(&mut after), expected);
        let (before, after) = (before.into_output(), after.into_output());
        let encoded = |records: &[Rec]| {
            let mut bytes = Vec::new();
            for rec in records {
                encode_record(&mut bytes, rec);
            }
            bytes
        };
        assert_eq!(encoded(&before.changed), encoded(&after.changed));
        assert_eq!(encoded(&before.added), encoded(&after.added));
        assert_eq!(before.deletes, after.deletes);
        assert_eq!(before.strings, after.strings);
        assert_eq!(after.strings, vec![(1, vec![("en".into(), "Open the door".into())], Some(Kind::Strings))]);
        let changed: Vec<_> = after.changed.iter().filter(|rec| rec.sig == *b"TERM").collect();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].form_id, terminal);
        assert_eq!(changed[0].first(b"ITXT"), Some(&19u32.to_le_bytes()[..]));
        assert_eq!(changed[0].subs.iter().filter(|s| s.sig == *b"TNAM").map(|s| u32_at(&s.data, 0).unwrap()).collect::<Vec<_>>(), [0x901, 0x900]);
    }

    #[test]
    fn the_door_control_item_is_appended_once_with_a_fresh_id() {
        let template = vec![sub(b"ITXT", &7u32.to_le_bytes()), sub(b"ANAM", &[4]), sub(b"ITID", &3u16.to_le_bytes()), sub(b"TNAM", &0x10_8BC3u32.to_le_bytes())];
        let mut term = Rec {
            sig: *b"TERM",
            form_id: 0x013B_0304,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![sub(b"BSIZ", &0u32.to_le_bytes()), sub(b"ISIZ", &1u32.to_le_bytes()), sub(b"ITXT", &9u32.to_le_bytes()), sub(b"ANAM", &[5]), sub(b"ITID", &1u16.to_le_bytes())],
        };
        let (items, own) = inherited_items(&Rec { form_id: 0x0010_8BC2, subs: template.clone(), ..term.clone() }, &template);
        assert!(own);
        assert!(add_items(&mut term, &items));
        assert!(!add_items(&mut term, &items));
        assert_eq!(term.first(b"ISIZ"), Some(&2u32.to_le_bytes()[..]));
        let tail: Vec<_> = term.subs[5..].iter().map(|s| (s.sig, s.data.clone())).collect();
        assert_eq!(
            tail,
            vec![(*b"ITXT", 7u32.to_le_bytes().to_vec()), (*b"ANAM", vec![4]), (*b"ITID", 2u16.to_le_bytes().to_vec()), (*b"TNAM", 0x10_8BC3u32.to_le_bytes().to_vec())]
        );
    }
}
