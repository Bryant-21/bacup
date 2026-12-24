use std::collections::{BTreeMap, BTreeSet};

use conv_core::error::ConversionError;
use conv_core::plugin::Sub;
use conv_translate::driver::{Cand, mapper::{Mapper, MapperState}};
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, Site, SiteKind};
use conv_translate::world::{Outcome, World};

use super::super::fields::{Entry, edit};

type Markers = BTreeMap<FormKey, FormKey>;

struct PlacedMarker(FormKey);

fn markers(world: &World) -> Option<&Markers> {
    world.registries.try_get::<Markers>("oblivion/sound-markers").and_then(|rows| rows.first())
}

pub fn seed(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    let mut sources = BTreeSet::new();
    for &raw in world.source.form_ids(b"REFR") {
        let Some(record) = world.source.read(raw).filter(|record| record.flags & 0x20 == 0) else { continue };
        let Some(base) = record.first(b"NAME").and_then(|bytes| <[u8; 4]>::try_from(bytes).ok()).and_then(|bytes| world.source_key(u32::from_le_bytes(bytes))) else { continue };
        if world.sig_of(base) == Some(*b"SOUN") { sources.insert(base); }
    }
    let mut mapper = Mapper { state, map: &mut world.mapper };
    let mut bindings = Markers::new();
    for source in sources {
        let identity = super::source_form(&world.names, source).to_string();
        let marker = super::keyed(&mut world.names, &mut mapper, "SOUN.marker", identity)?;
        if marker.local > 0x00ff_ffff { return Err(ConversionError::InvalidData("Oblivion sound markers exhausted output FormIDs".into())); }
        bindings.insert(source, marker);
    }
    let count = bindings.len();
    world.registries.insert("oblivion/sound-markers", vec![bindings]);
    Ok(count)
}

pub fn capture(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"REFR" { return Outcome::KEEP; }
    let marker = c.rec.position(b"NAME").and_then(|index| c.rec.sites.iter().find_map(|site| match site.kind {
        SiteKind::FormRef(base) if site.sub as usize == index && site.off == 0 => markers(world)?.get(&base).copied(),
        _ => None,
    }));
    if let Some(marker) = marker { c.notes.push(Box::new(PlacedMarker(marker))); }
    Outcome::KEEP
}

pub fn replace_base(_: &World, c: &mut Cand) -> Outcome {
    let Some(PlacedMarker(marker)) = c.note::<PlacedMarker>() else { return Outcome::KEEP };
    let marker = *marker;
    edit(c, |entries| {
        if let Some(base) = entries.iter_mut().find(|entry| entry.is(b"NAME")) { *base = Entry::fk(b"NAME", marker); }
    });
    Outcome::KEEP
}

pub fn emit(world: &World, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<usize, ConversionError> {
    let Some(markers) = markers(world) else { return Ok(0) };
    for (source, marker) in markers {
        let descriptor = world.mapper.get(source).copied().ok_or_else(|| ConversionError::InvalidData(format!("Placed Oblivion sound {:06X} has no converted descriptor", source.local)))?;
        let plugin = world.names.name(descriptor.plugin);
        // By index, not by name: a legacy output can share its source's plugin name.
        let output_key = if plugin.eq_ignore_ascii_case(&world.config.output_plugin) {
            out.target_key(((out.target.masters.len() as u32) << 24) | descriptor.local)
        } else {
            out.from_named(&(plugin.into(), descriptor.local))
        };
        if out.record(output_key).is_none_or(|record| record.sig != *b"SNDR") {
            return Err(ConversionError::InvalidData(format!("Placed legacy sound {:06X} did not produce a valid SNDR", source.local)));
        }
        let head = TRec { sig: *b"SOUN", key: *marker, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        let record = emitter.bind(&world.names, &head, vec![Sub { sig: *b"OBND", data: vec![0; 12] }, Sub { sig: *b"SDSC", data: vec![0; 4] }],
            &[Site { sub: 1, off: 0, kind: SiteKind::FormRef(descriptor) }]);
        out.try_add(record)?;
    }
    Ok(markers.len())
}
