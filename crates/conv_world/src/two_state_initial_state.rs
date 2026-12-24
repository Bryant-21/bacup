//! "Repair Placed-Child Refs" sub-pass `keep_fo76_two_state_initial_state` (FO76 → FO4): a copied REFR
//! whose base resolved to a master record keeps FO76's starting state of `Default2StateActivator`.
//!
//! FO76 bases that share an EditorID with a `Fallout4.esm` record collapse onto it, and with them their
//! script properties. FO76's `Jukebox01` (1C5E6F) leaves `isOpen` at its default `false` (off); FO4's sets
//! it `true` with `startOpenAnim` "Powered", so Summersville's LC139 jukeboxes start playing. When the
//! master base starts open and FO76 (base, then the ref's own override) does not, the REFR gets FO4's
//! per-ref override shape: the inherited script (flags 1) with `isOpen` = false.

use conv_codecs::{Codec, Game};
use conv_codecs::vmad::{Property, Script, Tail, Value, Vmad};
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

pub const FACTORY: RuleFactory = RuleFactory { name: "keep_fo76_two_state_initial_state", build };

const SCRIPT: &[u8] = b"Default2StateActivator";
const IS_OPEN: &[u8] = b"isOpen";
const SCRIPT_INHERITED: u8 = 1;
const PROPERTY_EDITED: u8 = 1;
const VMAD_VERSION: u16 = 6;
const VMAD_OBJECT_FORMAT: u16 = 2;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

fn vmad(rec: &Rec, game: Game) -> Option<Vmad> {
    Vmad::parse(rec.first(b"VMAD")?, (game, rec.sig))
}

fn two_state(vmad: &Vmad) -> Option<&Script> {
    vmad.scripts.iter().find(|s| s.name.eq_ignore_ascii_case(SCRIPT))
}

fn is_open(script: &Script) -> Option<bool> {
    script.properties.iter().find(|p| p.name.eq_ignore_ascii_case(IS_OPEN)).map(|p| matches!(p.value, Value::Bool(b) if b != 0))
}

/// The FO76 starting state: the ref's own `isOpen`, else the base's, else the script default (closed).
/// `None` when the FO76 base has no `Default2StateActivator`.
fn fo76_is_open(source_ref: &Rec, source_base: &Rec) -> Option<bool> {
    let base = vmad(source_base, Game::Fo76)?;
    let base_open = is_open(two_state(&base)?);
    let ref_open = vmad(source_ref, Game::Fo76).and_then(|v| two_state(&v).and_then(is_open));
    Some(ref_open.or(base_open).unwrap_or(false))
}

fn close_on_ref(rec: &mut Rec) -> bool {
    let property = Property { name: IS_OPEN.to_vec(), flags: PROPERTY_EDITED, value: Value::Bool(0) };
    let mut vmad = match rec.first(b"VMAD") {
        Some(data) => match Vmad::parse(data, (Game::Fo4, rec.sig)) {
            Some(v) if v.encode() == data => v,
            _ => return false,
        },
        None => Vmad { game: Game::Fo4, version: VMAD_VERSION, object_format: VMAD_OBJECT_FORMAT, scripts: Vec::new(), tail: Tail::None },
    };
    match vmad.scripts.iter_mut().find(|s| s.name.eq_ignore_ascii_case(SCRIPT)) {
        Some(script) if is_open(script).is_some() => return false,
        Some(script) => script.properties.push(property),
        None => vmad.scripts.push(Script { name: SCRIPT.to_vec(), flags: SCRIPT_INHERITED, properties: vec![property] }),
    }
    let data = vmad.encode();
    match rec.subs.iter_mut().find(|s| s.sig == *b"VMAD") {
        Some(sub) => sub.data = data,
        None => {
            let at = rec.subs.iter().position(|s| s.sig == *b"EDID").map_or(0, |i| i + 1);
            rec.subs.insert(at, Sub { sig: *b"VMAD", data });
        }
    }
    true
}

fn name(rec: &Rec) -> Option<u32> {
    rec.first(b"NAME").filter(|d| d.len() >= 4).map(|d| u32::from_le_bytes(d[..4].try_into().unwrap()))
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(source) = world.source.clone() else { return report };
        let own = world.target.own_index();
        let source_own = source.own_index() << 24;
        let frozen = &*world;
        // (ref, master base) for every own REFR placed from a master's record.
        let placed: Vec<(u32, u32)> = frozen
            .target_form_ids(b"REFR")
            .into_par_iter()
            .filter(|raw| raw >> 24 == own)
            .filter_map(|raw| Some((raw, name(&frozen.target_record(raw)?)?)))
            .filter(|(_, base)| base >> 24 != own)
            .collect();
        let mut opens: FxHashMap<u32, bool> = FxHashMap::default();
        for &(_, base) in &placed {
            opens.entry(base).or_insert_with(|| {
                frozen.record(frozen.target_key(base)).and_then(|r| vmad(&r, Game::Fo4)).and_then(|v| two_state(&v).and_then(is_open)) == Some(true)
            });
        }
        let changed: Vec<Rec> = placed
            .into_par_iter()
            .filter(|(_, base)| opens[base])
            .filter_map(|(raw, _)| {
                let source_ref = source.read(source_own | (raw & 0x00FF_FFFF)).filter(|r| r.sig == *b"REFR")?;
                let source_base = source.read(name(&source_ref)?)?;
                if fo76_is_open(&source_ref, &source_base)? {
                    return None;
                }
                let mut rec = frozen.target_record(raw)?;
                close_on_ref(&mut rec).then_some(rec)
            })
            .collect();
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;
    use std::sync::Arc;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn vmad_sub(game: Game, props: Vec<(&[u8], Value)>) -> Sub {
        let properties = props.into_iter().map(|(n, value)| Property { name: n.to_vec(), flags: 1, value }).collect();
        let vmad = Vmad { game, version: 6, object_format: 2, scripts: vec![Script { name: SCRIPT.to_vec(), flags: 0, properties }], tail: Tail::None };
        Sub { sig: *b"VMAD", data: vmad.encode() }
    }

    fn name_sub(raw: u32) -> Sub {
        Sub { sig: *b"NAME", data: raw.to_le_bytes().to_vec() }
    }

    /// LC139: FO4 Jukebox01 starts open; FO76's leaves `isOpen` unset, so the ref gets `isOpen` = false.
    /// A ref FO76 itself switches on stays as it is.
    #[test]
    fn a_master_base_that_starts_open_is_closed_on_refs_fo76_leaves_closed() {
        let jukebox = 0x1C5E6F;
        let fo4 = Plugin::from_records(
            "Fallout4.esm",
            &[],
            &[rec(b"ACTI", jukebox, vec![vmad_sub(Game::Fo4, vec![(b"isOpen", Value::Bool(1)), (b"startOpenAnim", Value::String(b"Powered".to_vec()))])])],
        )
        .unwrap();
        let source = Plugin::from_records(
            "SeventySix.esm",
            &[],
            &[
                rec(b"ACTI", jukebox, vec![vmad_sub(Game::Fo76, vec![])]),
                rec(b"REFR", 0x4F9001, vec![name_sub(jukebox)]),
                rec(b"REFR", 0x4F9002, vec![vmad_sub(Game::Fo76, vec![(b"isOpen", Value::Bool(1))]), name_sub(jukebox)]),
            ],
        )
        .unwrap();
        let target = Plugin::from_records(
            "SeventySix.esm",
            &["Fallout4.esm"],
            &[rec(b"REFR", 0x014F_9001, vec![name_sub(jukebox)]), rec(b"REFR", 0x014F_9002, vec![name_sub(jukebox)])],
        )
        .unwrap();
        let mut world = World::new(target, vec![Arc::new(fo4)], Some(Arc::new(source)));
        Rules.run(&mut world);

        let closed = world.target_record(0x014F_9001).unwrap();
        assert_eq!(closed.subs[0].sig, *b"VMAD");
        let v = Vmad::parse(&closed.subs[0].data, (Game::Fo4, *b"REFR")).unwrap();
        assert_eq!(v.scripts[0].flags, SCRIPT_INHERITED);
        assert_eq!(is_open(&v.scripts[0]), Some(false));
        assert!(world.target_record(0x014F_9002).unwrap().first(b"VMAD").is_none());
    }
}
