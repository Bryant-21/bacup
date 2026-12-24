//! FO4's script attachments (`VMAD`) on Starfield records: the ported scripts live in [`NAMESPACE`], and every object a
//! property holds becomes the converted one. Taken off the record in `admit` and put back last, because most rebuilds
//! take the record's fields from a vanilla template.

use conv_codecs::vmad::{Fragments, Object, Property, Script, Tail, Value, Vmad, PROPERTY_EDITED, SCRIPT_LOCAL};
use conv_codecs::{Blob, Codec, Game};
use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::Sig;
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::driver::mapper::{vmad_object_offsets, Mapper, MapperState};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};
use rayon::prelude::*;

use super::location::keeps_identity;
use super::scripts::{ACTIVATE_PARENTS, NAMESPACE};
use crate::translate::util::warning;

/// Converter key kind of a sound's Wwise event; `wwise_audio` builds the event of every sound that has one.
pub const SOUND_EVENT: &str = "WWED.event";

/// The scripts of a FO4 record, still naming FO4 objects.
pub struct Scripts(Vmad);

impl Scripts {
    /// A terminal's fragments, which Starfield runs from its menu.
    pub fn menu_fragments(&self) -> Option<Vmad> {
        matches!(self.0.tail, Tail::Fragments(Fragments::PerkTerm(_))).then(|| Vmad { scripts: Vec::new(), ..self.0.clone() })
    }
}

fn decode(data: &[u8], host: Sig) -> Option<Vmad> {
    match Blob::<Vmad>::decode(data, (Game::Fo4, host)) {
        Blob::Typed(vmad) if !matches!(vmad.tail, Tail::Opaque(_)) => Some(vmad),
        _ => None,
    }
}

/// A placed ref's activate parents (`XAPR`: ref, delay; `XAPD` 1: only they activate it), which Starfield's engine lacks.
fn activate_parents(c: &Cand) -> Option<Script> {
    let rows: Vec<([u8; 4], [u8; 4])> = c.rec.subs.iter().filter(|s| s.sig == *b"XAPR").filter_map(|s| Some((*s.data.first_chunk()?, *s.data.get(4..)?.first_chunk()?))).collect();
    let only = c.rec.subs.iter().any(|s| s.sig == *b"XAPD" && s.data.first().is_some_and(|f| f & 1 != 0));
    let property = |name: &str, value| Property { name: name.into(), flags: PROPERTY_EDITED, value };
    let parents = rows.iter().map(|(form, _)| Object { form_id: u32::from_le_bytes(*form), alias: -1, unused: 0 }).collect();
    let delays = rows.iter().map(|(_, delay)| f32::from_le_bytes(*delay)).collect();
    let properties = vec![property("Parents", Value::ObjectArray(parents)), property("Delays", Value::FloatArray(delays)), property("ParentsOnly", Value::Bool(only.into()))];
    (!rows.is_empty()).then(|| Script { name: ACTIVATE_PARENTS.into(), flags: SCRIPT_LOCAL, properties })
}

/// `admit`: takes the record's scripts off it, renamed into [`NAMESPACE`].
pub fn take_scripts(_: &World, c: &mut Cand) -> Outcome {
    let parents = activate_parents(c);
    let Some(at) = c.rec.position(b"VMAD") else {
        if let Some(script) = parents {
            c.notes.push(Box::new(Scripts(Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts: vec![script], tail: Tail::None })));
        }
        return Outcome::KEEP;
    };
    let scripts = decode(&c.rec.subs[at].data, c.source_sig);
    edit(c, |entries| entries.retain(|e| !e.is(b"VMAD")));
    let Some(mut vmad) = scripts else {
        let dropped = warning("fo4_scripts_dropped:unreadable");
        c.rec.warnings.push(dropped.clone());
        return Outcome { warnings: vec![dropped], ..Outcome::KEEP };
    };
    crate::translate::records::namespace_scripts(&mut vmad, NAMESPACE);
    vmad.scripts.extend(parents);
    c.notes.push(Box::new(Scripts(vmad)));
    Outcome::KEEP
}

/// `post`, after every rebuild. A template's own scripts never belong on a FO4 record.
pub fn put_scripts(world: &World, c: &mut Cand) -> Outcome {
    let scripts = c.note::<Scripts>().map(|Scripts(vmad)| {
        let terminal = c.source_sig == *b"TERM";
        let tail = if terminal { Tail::None } else { vmad.tail.clone() };
        Vmad { tail, ..vmad.clone() }
    });
    let entry = scripts.filter(|v| !v.scripts.is_empty() || v.tail != Tail::None).map(|v| scripts_entry(world, v, c.source_sig));
    if entry.is_some() || c.rec.position(b"VMAD").is_some() {
        edit(c, |entries| {
            entries.retain(|e| !e.is(b"VMAD"));
            let at = entries.iter().position(|e| e.is(b"EDID")).map_or(0, |edid| edid + 1);
            entries.splice(at..at, entry);
        });
    }
    Outcome::KEEP
}

/// `host` is the FO4 record type, which decides the fragment layout.
pub fn scripts_entry(world: &World, mut vmad: Vmad, host: Sig) -> Entry {
    let mut targets = Vec::new();
    for object in objects(&mut vmad) {
        let target = converted_object(world, object.form_id);
        object.form_id = target.map_or(0, |t| t.local);
        targets.push(target);
    }
    let data = vmad.encode();
    let offsets = vmad_object_offsets(&data, &host);
    debug_assert_eq!(offsets.len(), targets.len());
    let sites = offsets.into_iter().zip(targets).filter_map(|(at, target)| Some((at as u32, SiteKind::FormRef(target?)))).collect();
    Entry { sites, ..super::relayout::fitted(b"VMAD", data) }
}

/// In the order they are written.
fn objects(vmad: &mut Vmad) -> Vec<&mut Object> {
    fn of(script: &mut Script) -> impl Iterator<Item = &mut Object> {
        script.properties.iter_mut().flat_map(|p| p.value.objects_mut())
    }
    let mut out: Vec<&mut Object> = vmad.scripts.iter_mut().flat_map(of).collect();
    if let Tail::Fragments(fragments) = &mut vmad.tail {
        match fragments {
            Fragments::InfoPack(block) | Fragments::Scen { base: block, .. } => out.extend(of(&mut block.script)),
            Fragments::PerkTerm(block) => out.extend(of(&mut block.script)),
            Fragments::Quest(block) => {
                out.extend(of(&mut block.script));
                for alias in &mut block.aliases {
                    out.push(&mut alias.object);
                    out.extend(alias.scripts.iter_mut().flat_map(of));
                }
            }
        }
    }
    out
}

fn sound_event(world: &World, sound: FormKey) -> Option<FormKey> {
    let key = ConverterKey::new(SOUND_EVENT, form(world.names.name(sound.plugin), sound.local));
    world.mapper.get(&FormKey { plugin: world.names.get(key.as_str())?, local: 0 }).copied()
}

pub(super) fn converted_object(world: &World, raw: u32) -> Option<FormKey> {
    let key = world.source_key(raw).filter(|_| raw != 0)?;
    if world.source.sig(raw) == Some(*b"SNDR") {
        return sound_event(world, key);
    }
    // Placed refs and interiors are written later, under their own ids.
    let placed = || keeps_identity(world, raw).then(|| Some(FormKey { plugin: world.names.get(&world.config.output_plugin)?, local: key.local })).flatten();
    world.mapper.get(&key).copied().or_else(placed)
}

/// Allocates the Wwise event of every sound a script property holds; the synthetic source key is the one
/// `wwise_audio` looks up. Returns the count.
pub fn seed_sound_events(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    let source = &world.source;
    let raws: Vec<u32> = source.all_form_ids().collect();
    let mut sounds: Vec<u32> = raws
        .par_iter()
        .filter_map(|raw| {
            let rec = source.read(*raw)?;
            let mut vmad = decode(rec.first(b"VMAD")?, rec.sig)?;
            Some(objects(&mut vmad).into_iter().map(|o| o.form_id).filter(|id| source.sig(*id) == Some(*b"SNDR")).collect::<Vec<_>>())
        })
        .flatten()
        .collect();
    sounds.sort_unstable();
    sounds.dedup();
    for sound in &sounds {
        let Some(sound) = world.source_key(*sound) else { continue };
        let key = ConverterKey::new(SOUND_EVENT, form(world.names.name(sound.plugin), sound.local));
        let source = FormKey { plugin: world.names.intern(key.as_str()), local: 0 };
        Mapper { state, map: &mut world.mapper }.allocate_keyed(source, &key)?;
    }
    Ok(sounds.len())
}

#[cfg(test)]
mod tests {
    use conv_codecs::vmad::{PerkFragment, PerkFragments};
    use conv_core::plugin::{Plugin, Rec, Sub};

    use super::super::tests::over;
    use super::*;

    fn script(name: &str, forms: &[u32]) -> Script {
        let object = |form_id: &u32| Object { form_id: *form_id, alias: -1, unused: 0 };
        let property = Property { name: b"Forms".to_vec(), flags: 1, value: Value::ObjectArray(forms.iter().map(object).collect()) };
        Script { name: name.into(), flags: 0, properties: vec![property] }
    }

    fn rec(sig: &Sig, form_id: u32, vmad: Option<&Vmad>) -> Rec {
        let subs = vmad.map(|v| Sub { sig: *b"VMAD", data: v.encode() }).into_iter().collect();
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn activate_parents_become_a_script_beside_the_refs_own() {
        let w = over(Plugin::from_records("Fallout4.esm", &[], &[rec(b"MISC", 0x800, None)]).unwrap());
        let own = Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts: vec![script("Door", &[0])], tail: Tail::None };
        let row = |form: u32, delay: f32| Entry::bytes(b"XAPR", &[form.to_le_bytes(), delay.to_le_bytes()].concat());
        for (vmad, names) in [(None, vec![&b"FO4:ActivateParents"[..]]), (Some(&own), vec![&b"FO4:Door"[..], b"FO4:ActivateParents"])] {
            let entries = vmad.map(|v| Entry::bytes(b"VMAD", &v.encode())).into_iter().chain([Entry::bytes(b"XAPD", &[1]), row(0x800, 0.0), row(0x801, 1.5)]).collect();
            let mut c = crate::translate::records::tests::cand(b"REFR", entries);
            take_scripts(&w, &mut c);
            let Scripts(vmad) = c.note::<Scripts>().unwrap();
            assert_eq!(vmad.scripts.iter().map(|s| s.name.as_slice()).collect::<Vec<_>>(), names);
            let values: Vec<&Value> = vmad.scripts.last().unwrap().properties.iter().map(|p| &p.value).collect();
            let object = |form_id| Object { form_id, alias: -1, unused: 0 };
            assert_eq!(values, [&Value::ObjectArray(vec![object(0x800), object(0x801)]), &Value::FloatArray(vec![0.0, 1.5]), &Value::Bool(1)]);
        }
    }

    #[test]
    fn scripts_move_into_their_namespace_and_name_converted_objects() {
        let (misc, sound, lost) = (0x800, 0x801, 0x802);
        let fragments = PerkFragments { version: 3, script: script("Fragments:Terminals:T", &[misc]), fragments: vec![PerkFragment { index: 1, unused: 0, unknown: 1, script_name: b"Fragments:Terminals:T".to_vec(), fragment_name: b"Fragment_Terminal_01".to_vec() }], trailing: Vec::new() };
        let vmad = Vmad { game: Game::Fo4, version: 6, object_format: 2, scripts: vec![script("Lamp", &[misc, sound, lost, 0])], tail: Tail::Fragments(Fragments::PerkTerm(fragments)) };
        let mut w = over(Plugin::from_records("Fallout4.esm", &[], &[rec(b"MISC", misc, None), rec(b"SNDR", sound, None), rec(b"WTHR", lost, None), rec(b"TERM", 0x803, Some(&vmad))]).unwrap());
        let key = |w: &World, raw: u32| w.source_key(raw).unwrap();
        let event = ConverterKey::new(SOUND_EVENT, form("Fallout4.esm", sound));
        let (misc_out, event_out) = (FormKey { local: 0x900, ..key(&w, misc) }, FormKey { local: 0x901, ..key(&w, misc) });
        let event = FormKey { plugin: w.names.intern(event.as_str()), local: 0 };
        let misc_key = key(&w, misc);
        w.mapper.extend([(misc_key, misc_out), (event, event_out)]);

        let mut c = crate::translate::records::tests::cand(b"TERM", vec![Entry::bytes(b"VMAD", &vmad.encode())]);
        take_scripts(&w, &mut c);
        assert_eq!(c.rec.position(b"VMAD"), None);
        put_scripts(&w, &mut c);
        let sites = |sites: Vec<&SiteKind>| sites.into_iter().cloned().collect::<Vec<_>>();
        assert_eq!(sites(c.rec.sites.iter().map(|s| &s.kind).collect()), [SiteKind::FormRef(misc_out), SiteKind::FormRef(event_out)]);
        let on_base = decode(&c.rec.subs[0].data, *b"TERM").unwrap();
        assert_eq!((on_base.scripts[0].name.as_slice(), &on_base.tail), (&b"FO4:Lamp"[..], &Tail::None), "the fragments run from the menu");

        let menu = scripts_entry(&w, c.note::<Scripts>().unwrap().menu_fragments().unwrap(), *b"TERM");
        assert_eq!(sites(menu.sites.iter().map(|s| &s.1).collect()), [SiteKind::FormRef(misc_out)]);
        let menu = decode(&menu.data, *b"TERM").unwrap();
        let Tail::Fragments(Fragments::PerkTerm(block)) = menu.tail else { panic!("no fragments") };
        assert_eq!((menu.scripts.len(), block.script.name.as_slice(), block.fragments[0].script_name.as_slice()), (0, &b"FO4:Fragments:Terminals:T"[..], &b"FO4:Fragments:Terminals:T"[..]));
    }
}
