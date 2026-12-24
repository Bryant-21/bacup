//! Starfield terminal menus as FO4 terminals (the inverse of `fo4_starfield::objects::menu_entries`).
//! FO4 keeps a terminal's menu inside its `TERM`; Starfield's `TERM` is furniture whose `DNAM` names a
//! `TMLM` menu.
//!
//! - TMLM: a menu-only FO4 TERM (no model, a submenu target): header (`INAM` → `NAM0`), name, bodies
//!   (`BTXT` + conditions), items (`ITXT`, `ISET` type → `ANAM`: 0 display text → 8, 1 submenu → 4,
//!   `ITID`, `UNAM` / `TNAM`, per-item conditions) and the VMAD, whose fragments FO4 runs by item id
//!   like Starfield (the converted `Fragments:Terminals` sources).
//! - TERM: its root menu inlined (`DNAM` replaced by that TMLM's header, bodies and items); the menu's
//!   fragment block joins the terminal's VMAD.
//!
//! What FO4 terminals cannot hold is listed per record as a [`TERMINAL_DEFERRED`] decision for the
//! catalog: per-item locks (`XLOC`), item types 2/3/4 (kept as display text so their fragment still
//! runs), templated menus (runtime-added items), native-terminal menus (`NTRM` on DOOR/CONT/NPC_/ACTI/
//! PKIN), quest alias menus (`ALTM`) and a fragment block the terminal and its menu both have.

use conv_codecs::vmad::{Tail, Vmad};
use conv_codecs::{Codec, Game};
use conv_rules_fo76::translate::fields::{put, take, Entry};
use conv_translate::default::Decoder;
use conv_translate::driver::{Cand, Step};
use conv_translate::site::{LStr, SiteKind};
use conv_translate::world::{Decision, Outcome, World};

use super::weapons::fitted;

pub const TERMINAL_DEFERRED: &str = "starfield_terminal_deferred";
const SF_ITEM_TEXT: u8 = 0;
const SF_ITEM_SUBMENU: u8 = 1;
const FO4_ITEM_SUBMENU: u8 = 4;
const FO4_ITEM_TEXT: u8 = 8;

/// The pre step (first: every later step sees the FO4 TERM).
pub fn step(world: &World) -> Step {
    let decoder = Decoder::new(world);
    Box::new(move |world, c| {
        match &c.rec.sig {
            b"TMLM" => menu_only(c),
            b"TERM" => inline_root_menu(world, &decoder, c),
            b"DOOR" | b"CONT" | b"NPC_" | b"ACTI" | b"PKIN" if c.rec.subs.iter().any(|s| s.sig == *b"NTRM") => defer(c, "native_terminal"),
            b"QUST" => {
                let n = c.rec.subs.iter().filter(|s| s.sig == *b"ALTM").count();
                (0..n).for_each(|_| defer(c, "alias_menu"));
            }
            _ => {}
        }
        Outcome::KEEP
    })
}

fn defer(c: &mut Cand, what: &str) {
    c.decisions.push(Decision { kind: TERMINAL_DEFERRED, message: what.to_string() });
}

#[derive(Default)]
struct Menu {
    header: Option<Entry>,
    name: Option<Entry>,
    bodies: (u32, Vec<Entry>),
    items: (u32, Vec<Entry>),
    vmad: Option<Entry>,
    deferred: Vec<&'static str>,
}

fn has_text(e: &Entry) -> bool {
    e.sites.iter().any(|(_, s)| match s {
        SiteKind::LStr(LStr::Text(t)) => !t.is_empty(),
        SiteKind::LStr(LStr::Id(id)) => *id != 0,
        _ => false,
    })
}

fn menu(entries: Vec<Entry>) -> Menu {
    let mut m = Menu::default();
    let mut in_item = false;
    for e in entries {
        match &e.sig {
            b"INAM" if has_text(&e) => m.header = Some(Entry { sig: *b"NAM0", ..e }),
            b"FULL" => m.name = Some(e),
            b"VMAD" => m.vmad = Some(e),
            b"TPLT" if e.data.first().is_some_and(|b| *b != 0) => m.deferred.push("templated"),
            b"BTXT" => {
                in_item = false;
                m.bodies.0 += 1;
                m.bodies.1.push(e);
            }
            b"CTDA" | b"CIS1" | b"CIS2" if in_item => m.items.1.push(e),
            b"CTDA" | b"CIS1" | b"CIS2" if m.bodies.0 > 0 => m.bodies.1.push(e),
            b"ITXT" => {
                in_item = true;
                m.items.0 += 1;
                m.items.1.push(e);
            }
            b"ISET" => {
                let anam = match e.data.first().copied() {
                    Some(SF_ITEM_TEXT) => FO4_ITEM_TEXT,
                    Some(SF_ITEM_SUBMENU) => FO4_ITEM_SUBMENU,
                    other => {
                        m.deferred.push(match other {
                            Some(2) => "item_type_2",
                            Some(3) => "item_type_3",
                            Some(4) => "item_type_4",
                            _ => "item_type_other",
                        });
                        FO4_ITEM_TEXT
                    }
                };
                m.items.1.push(fitted(b"ANAM", &[anam]));
            }
            b"ITID" | b"UNAM" | b"TNAM" if in_item => m.items.1.push(e),
            b"XLOC" => m.deferred.push("lock"),
            _ => {}
        }
    }
    m
}

/// The bodies and items as FO4 `BSIZ`/`BTXT`.. and `ISIZ`/`ITXT`.. runs.
fn menu_block(m: &Menu) -> Vec<Entry> {
    let mut out = Vec::new();
    for (count, sig, rows) in [(m.bodies.0, b"BSIZ", &m.bodies.1), (m.items.0, b"ISIZ", &m.items.1)] {
        if count > 0 {
            out.push(fitted(sig, &count.to_le_bytes()));
            out.extend(rows.iter().cloned());
        }
    }
    out
}

fn menu_only(c: &mut Cand) {
    let mut old = take(c);
    let edid: Vec<Entry> = old.iter().filter(|e| e.is(b"EDID")).cloned().collect();
    old.retain(|e| !e.is(b"EDID"));
    let m = menu(old);
    let mut out = edid;
    out.extend(m.vmad.clone());
    out.push(fitted(b"OBND", &[0; 12]));
    out.extend(m.header.clone());
    out.extend(m.name.clone());
    out.extend(menu_block(&m));
    c.rec.sig = *b"TERM";
    put(c, out);
    for what in m.deferred {
        defer(c, what);
    }
}

fn inline_root_menu(world: &World, decoder: &Decoder, c: &mut Cand) {
    let mut out = take(c);
    let Some(at) = out.iter().position(|e| e.is(b"DNAM")) else { return put(c, out) };
    let dnam = out.remove(at);
    let source = &world.source;
    let rec = dnam
        .fk_key()
        .filter(|k| world.names.get(&source.name) == Some(k.plugin))
        .and_then(|k| source.read(source.own_index() << 24 | k.local))
        .filter(|r| r.sig == *b"TMLM");
    let Some(rec) = rec else {
        put(c, out);
        return defer(c, "root_menu_missing");
    };
    let d = decoder.decode(world, &rec);
    let mut mc = Cand::new(d.trec.key, d.trec, d.kinds);
    let m = menu(take(&mut mc));
    if let Some(header) = m.header.clone() {
        let at = out.iter().position(|e| e.is(b"FULL")).unwrap_or(out.len());
        out.insert(at, header);
    }
    out.extend(menu_block(&m));
    let conflict = m.vmad.as_ref().is_some_and(|menu_vmad| !join_fragments(&mut out, menu_vmad));
    put(c, out);
    if conflict {
        defer(c, "fragment_conflict");
    }
}

/// Moves the menu's fragment block into the terminal's VMAD (a new VMAD after `EDID` if it has none);
/// `false` when both have one.
fn join_fragments(out: &mut Vec<Entry>, menu_vmad: &Entry) -> bool {
    let parse = |e: &Entry, host: [u8; 4]| e.raw().and_then(|raw| Vmad::parse(raw, (Game::Starfield, host)));
    let Some(menu) = parse(menu_vmad, *b"TMLM") else { return true };
    if matches!(menu.tail, Tail::None) {
        return true;
    }
    match out.iter().position(|e| e.is(b"VMAD")) {
        Some(at) => {
            let Some(mut term) = parse(&out[at], *b"TERM") else { return true };
            if !matches!(term.tail, Tail::None) {
                return false;
            }
            term.tail = menu.tail;
            out[at].data = term.encode();
        }
        None => {
            let at = out.iter().position(|e| e.is(b"EDID")).map_or(0, |i| i + 1);
            out.insert(at, Entry { data: Vmad { scripts: Vec::new(), ..menu }.encode(), ..menu_vmad.clone() });
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;
    use conv_translate::default::Kind;
    use conv_translate::site::FormKey;

    fn text(sig: &[u8; 4], t: &str) -> Entry {
        Entry { sig: *sig, data: vec![0; 4], kind: Kind::LStr, sites: vec![(0, SiteKind::LStr(LStr::Text(t.into())))] }
    }

    /// `LC044_Camden_Desktop` (1FB783): a gated submenu item and a locked one, plus a type-3 item.
    fn camden() -> Vec<Entry> {
        let ctda = Entry::bytes(b"CTDA", &[0; 32]);
        let submenu = Entry::fk(b"TNAM", FormKey { plugin: 0, local: 0x0788A8 });
        vec![
            Entry::str(b"EDID", "LC044_Camden_Desktop"),
            Entry::uint(b"TMVT", 1),
            text(b"INAM", ""),
            Entry::uint(b"BSIZ", 1),
            Entry::uint(b"ISIZ", 3),
            text(b"BTXT", "Welcome"),
            ctda.clone(),
            text(b"ITXT", "Rover"),
            text(b"ISTX", ""),
            Entry::bytes(b"ISET", &[1, 0, 0xAB, 0xAB, 8, 0, 0, 0]),
            Entry { sig: *b"ITID", data: vec![1, 0], kind: Kind::Uint(2), sites: vec![] },
            submenu.clone(),
            ctda.clone(),
            ctda.clone(),
            text(b"ITXT", "Workspace"),
            Entry::bytes(b"ISET", &[1, 0, 0xAB, 0xAB, 12, 0, 0, 0]),
            Entry { sig: *b"ITID", data: vec![2, 0], kind: Kind::Uint(2), sites: vec![] },
            Entry::bytes(b"XLOC", &[0; 16]),
            submenu,
            text(b"ITXT", "Run"),
            Entry::bytes(b"ISET", &[3, 0, 0, 0, 8, 0, 0, 0]),
            Entry { sig: *b"ITID", data: vec![3, 0], kind: Kind::Uint(2), sites: vec![] },
        ]
    }

    #[test]
    fn a_menu_becomes_a_menu_only_terminal() {
        let mut c = cand(b"TMLM", camden());
        menu_only(&mut c);
        assert_eq!(c.rec.sig, *b"TERM");
        let sigs: Vec<String> = c.rec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect();
        assert_eq!(
            sigs.join(" "),
            "EDID OBND BSIZ BTXT CTDA ISIZ ITXT ANAM ITID TNAM CTDA CTDA ITXT ANAM ITID TNAM ITXT ANAM ITID",
            "no header for an empty INAM, no ISTX/XLOC"
        );
        let anams: Vec<u8> = c.rec.subs.iter().filter(|s| s.sig == *b"ANAM").map(|s| s.data[0]).collect();
        assert_eq!(anams, [FO4_ITEM_SUBMENU, FO4_ITEM_SUBMENU, FO4_ITEM_TEXT]);
        assert_eq!(c.rec.subs[5].data, 3u32.to_le_bytes());
        assert_eq!(c.decisions.iter().map(|d| d.message.as_str()).collect::<Vec<_>>(), ["lock", "item_type_3"]);
    }

    #[test]
    fn the_menu_fragment_block_joins_the_terminal_vmad() {
        use conv_codecs::vmad::{Fragments, PerkFragment, PerkFragments, Script};
        let script = |name: &str| Script { name: name.as_bytes().to_vec(), flags: 0, properties: Vec::new() };
        let block = Fragments::PerkTerm(PerkFragments {
            version: 3,
            script: script("Fragments:Terminals:TERM_X"),
            fragments: vec![PerkFragment { index: 1, unused: 0, unknown: 1, script_name: b"Fragments:Terminals:TERM_X".to_vec(), fragment_name: b"Fragment_TerminalMenu_01".to_vec() }],
            trailing: Vec::new(),
        });
        let vmad = |scripts: Vec<Script>, tail: Tail| Entry::bytes(b"VMAD", &Vmad { game: Game::Starfield, version: 6, object_format: 2, scripts, tail }.encode());
        let menu_vmad = vmad(vec![script("MenuOnly")], Tail::Fragments(block.clone()));
        let mut out = vec![Entry::str(b"EDID", "T"), vmad(vec![script("TerminalScript")], Tail::None)];
        assert!(join_fragments(&mut out, &menu_vmad));
        let joined = Vmad::parse(&out[1].data, (Game::Starfield, *b"TERM")).unwrap();
        assert_eq!((joined.scripts, joined.tail), (vec![script("TerminalScript")], Tail::Fragments(block.clone())));
        assert!(!join_fragments(&mut out, &menu_vmad), "both have a fragment block");
        let mut out = vec![Entry::str(b"EDID", "T"), Entry::bytes(b"FULL", &[0; 4])];
        assert!(join_fragments(&mut out, &menu_vmad));
        let added = Vmad::parse(&out[1].data, (Game::Starfield, *b"TERM")).unwrap();
        assert_eq!((added.scripts.len(), added.tail), (0, Tail::Fragments(block)), "the menu's own scripts stay off the terminal");
    }
}
