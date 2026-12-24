//! A placed FNV/FO3 creature whose base is a static-model `CREA` (no skeleton, no template: the creature
//! catalog's terminal `StaticOrMarkerModel`, e.g. FO3 `FEVSubject`) has no FO4 actor to become; its `ACRE`
//! becomes a `REFR` of a generated `STAT` carrying the creature's own model.

use std::collections::BTreeMap;

use conv_core::error::ConversionError;
use conv_core::plugin::Sub;
use conv_translate::driver::Cand;
use conv_core::converter_ids::ConverterKey;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::FormKey;
use conv_translate::world::{Outcome, World};

use super::fields::{Entry, edit};

const REGISTRY: &str = "legacy/static-creatures";

#[derive(Clone)]
struct StaticBody {
    marker: FormKey,
    editor_id: String,
    bounds: Vec<u8>,
    model: Vec<u8>,
}

type Bodies = BTreeMap<FormKey, StaticBody>;

struct PlacedStaticBody(FormKey);

fn bodies(world: &World) -> Option<&Bodies> {
    world.registries.try_get::<Bodies>(REGISTRY).and_then(|rows| rows.first())
}

fn static_model(model: &[u8]) -> bool {
    let path = conv_translate::default::zstring(model).to_ascii_lowercase().replace('\\', "/");
    path.ends_with(".nif") && !super::creatures::catalog::is_skeleton_path(&path)
}

pub fn seed(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    let live = |world: &World, raw: u32| world.source.read(raw).filter(|record| record.flags & 0x20 == 0);
    let mut placed = std::collections::BTreeSet::new();
    for &raw in world.source.form_ids(b"ACRE") {
        let Some(record) = live(world, raw) else { continue };
        if let Some(base) = record.first(b"NAME").and_then(|bytes| <[u8; 4]>::try_from(bytes).ok()).and_then(|bytes| world.source_key(u32::from_le_bytes(bytes))) {
            placed.insert(base);
        }
    }
    let mut found = Vec::new();
    for &raw in world.source.form_ids(b"CREA") {
        let Some(record) = live(world, raw) else { continue };
        let Some(key) = world.source_key(raw).filter(|key| placed.contains(key)) else { continue };
        let templated = record.first(b"TPLT").is_some_and(|bytes| bytes.iter().any(|b| *b != 0));
        let Some(model) = record.first(b"MODL").filter(|model| !templated && static_model(model)) else { continue };
        let editor_id = record.first(b"EDID").map(conv_translate::default::zstring).unwrap_or_else(|| format!("{:06X}", key.local));
        found.push((key, editor_id, record.first(b"OBND").map_or_else(|| vec![0; 12], <[u8]>::to_vec), model.to_vec()));
    }
    let mut mapper = Mapper { state, map: &mut world.mapper };
    let mut out = Bodies::new();
    for (key, editor_id, bounds, model) in found {
        let plugin = world.names.name(key.plugin).to_string();
        let synthetic = FormKey { plugin: world.names.intern(&format!("__b21_static_creature__:{plugin}")), local: key.local };
        let marker = mapper.allocate_keyed(synthetic, &ConverterKey::new("STAT.static_creature", conv_core::converter_ids::form(&plugin, key.local)))?;
        if marker.local > 0x00ff_ffff {
            return Err(ConversionError::InvalidData("static creature bodies exhausted output FormIDs".into()));
        }
        out.insert(key, StaticBody { marker, editor_id: format!("B21_StaticCreature_{editor_id}"), bounds, model });
    }
    let count = out.len();
    world.registries.insert(REGISTRY, vec![out]);
    Ok(count)
}

/// Admit: an `ACRE` of a static-model `CREA` becomes a `REFR` (no actor-only fields); `true` when lowered.
pub fn lower_placed(world: &World, c: &mut Cand) -> bool {
    let Some(bodies) = bodies(world) else { return false };
    let base = c.rec.position(b"NAME").and_then(|index| c.rec.sites.iter().find_map(|site| match site.kind {
        conv_translate::site::SiteKind::FormRef(base) if site.sub as usize == index && site.off == 0 => bodies.get(&base),
        _ => None,
    }));
    let Some(body) = base else { return false };
    c.notes.push(Box::new(PlacedStaticBody(body.marker)));
    c.rec.sig = *b"REFR";
    edit(c, |entries| entries.retain(|e| !(e.is(b"XRGD") || e.is(b"XRGB") || e.is(b"XLCM") || e.is(b"XMRC"))));
    true
}

/// Post: the lowered `REFR` places the generated `STAT` (after the walk, which mapped the source base).
pub fn replace_base(_: &World, c: &mut Cand) -> Outcome {
    let Some(PlacedStaticBody(marker)) = c.note::<PlacedStaticBody>() else { return Outcome::KEEP };
    let marker = *marker;
    edit(c, |entries| {
        if let Some(base) = entries.iter_mut().find(|entry| entry.is(b"NAME")) {
            *base = Entry::fk(b"NAME", marker);
        }
    });
    Outcome::KEEP
}

// shortcut: MODL is copied verbatim (FNV/FO3 → FO4 has no asset namespace); relocate it if one is added.
pub fn emit(world: &World, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<usize, ConversionError> {
    let Some(bodies) = bodies(world) else { return Ok(0) };
    for body in bodies.values() {
        let head = TRec { sig: *b"STAT", key: body.marker, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        let mut editor_id = body.editor_id.clone().into_bytes();
        editor_id.push(0);
        let subs = vec![Sub { sig: *b"EDID", data: editor_id }, Sub { sig: *b"OBND", data: body.bounds.clone() }, Sub { sig: *b"MODL", data: body.model.clone() }];
        out.try_add(emitter.bind(&world.names, &head, subs, &[]))?;
    }
    Ok(bodies.len())
}
