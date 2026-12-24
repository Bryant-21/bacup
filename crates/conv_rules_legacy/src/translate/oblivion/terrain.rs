use conv_core::error::ConversionError;
use conv_core::plugin::{Sig, Sub};
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, Site, SiteKind};
use conv_translate::world::World;
use rustc_hash::{FxHashMap, FxHashSet};

#[derive(Clone, Debug)]
pub enum LinkTarget {
    Generated(String),
    Master(FormKey),
}

#[derive(Clone, Debug)]
pub struct GeneratedLink {
    pub sub: usize,
    pub target: LinkTarget,
}

#[derive(Clone, Debug)]
pub struct GeneratedRecord {
    pub key: String,
    pub signature: Sig,
    pub subs: Vec<Sub>,
    pub links: Vec<GeneratedLink>,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub records: Vec<GeneratedRecord>,
    pub source_ltex: Vec<(FormKey, String)>,
}

pub type Bindings = FxHashMap<String, FormKey>;

pub fn install(world: &mut World, plan: Plan) {
    world.registries.insert("unreal/terrain-plan", vec![plan]);
}

pub fn plan(world: &World) -> Option<&Plan> {
    world.registries.try_get::<Plan>("unreal/terrain-plan").and_then(|rows| rows.first())
}

pub fn bindings(world: &World) -> Option<&Bindings> {
    world.registries.try_get::<Bindings>("unreal/terrain-bindings").and_then(|rows| rows.first())
}

fn invalid(message: impl Into<String>) -> ConversionError {
    ConversionError::InvalidData(format!("Unreal terrain records: {}", message.into()))
}

fn validate(world: &World, plan: &Plan) -> Result<(), ConversionError> {
    let mut signatures = FxHashMap::default();
    for record in &plan.records {
        if record.key.is_empty() || signatures.insert(record.key.as_str(), record.signature).is_some() {
            return Err(invalid(format!("empty or duplicate key {:?}", record.key)));
        }
        if !matches!(&record.signature, b"LTEX" | b"TXST" | b"GRAS") { return Err(invalid("only LTEX/TXST/GRAS may be generated")); }
    }
    for record in &plan.records {
        let defs = &world.target_defs.recs[&record.signature];
        let mut fields = FxHashSet::default();
        let mut link_fields = FxHashSet::default();
        for link in &record.links {
            let sub = record.subs.get(link.sub).ok_or_else(|| invalid("link subrecord index is out of range"))?;
            let expected = match (&record.signature, &sub.sig) {
                (b"LTEX", b"TNAM") => *b"TXST",
                (b"LTEX", b"GNAM") => *b"GRAS",
                (b"LTEX", b"MNAM") => *b"MATT",
                _ => return Err(invalid("unsupported generated FormID field")),
            };
            if sub.data != [0; 4] || !link_fields.insert(link.sub) { return Err(invalid("links require unique four-byte zero placeholders")); }
            let signature = match &link.target {
                LinkTarget::Generated(key) => signatures.get(key.as_str()).copied(),
                LinkTarget::Master(key) => {
                    if !world.masters.iter().any(|m| world.names.get(&m.name) == Some(key.plugin)) { return Err(invalid("external link must name a loaded target master")); }
                    world.sig_of(*key)
                }
            };
            if signature != Some(expected) { return Err(invalid(format!("missing or wrong-signature link in {}", record.key))); }
        }
        for (index, sub) in record.subs.iter().enumerate() {
            let def = defs.first(&sub.sig).map(|i| defs.def(i)).ok_or_else(|| invalid(format!("unknown field in {}", record.key)))?;
            if !fields.insert(sub.sig) && !def.multiple { return Err(invalid(format!("duplicate field in {}", record.key))); }
            if def.fixed_size().is_some_and(|size| size != sub.data.len()) { return Err(invalid(format!("wrong field size in {}", record.key))); }
            if def.codec() == Some("formid") && !link_fields.contains(&index) { return Err(invalid(format!("untyped FormID in {}", record.key))); }
            if def.codec() == Some("zstring") && (sub.data.len() < 2 || sub.data.last() != Some(&0)) { return Err(invalid(format!("invalid string in {}", record.key))); }
        }
        if defs.defs.iter().any(|d| d.required && !fields.contains(&d.sig)) { return Err(invalid(format!("required field missing in {}", record.key))); }
        if record.signature == *b"LTEX" && !fields.contains(b"TNAM") { return Err(invalid("generated LTEX requires a texture-set link")); }
        if record.signature == *b"GRAS" && (!fields.contains(b"MODL") || !fields.contains(b"DATA")) { return Err(invalid("generated GRAS requires a model and grass data")); }
    }
    let mut sources = FxHashSet::default();
    for (source, key) in &plan.source_ltex {
        if !sources.insert(*source) || world.mapper.contains_key(source) { return Err(invalid("duplicate or conflicting source LTEX binding")); }
        if world.sig_of(*source) != Some(*b"LTEX") || signatures.get(key.as_str()) != Some(b"LTEX") { return Err(invalid("source LTEX binding must name an existing source LTEX and generated LTEX")); }
    }
    Ok(())
}

pub fn seed(world: &mut World, state: &mut MapperState, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<usize, ConversionError> {
    let Some(plan) = plan(world).cloned() else { return Ok(0) };
    if bindings(world).is_some() { return Err(invalid("terrain plan was already allocated")); }
    validate(world, &plan)?;
    let mut records = plan.records;
    records.sort_by(|a, b| a.key.cmp(&b.key));
    // Source ids are reserved before generated allocation so LAND/CELL identity remains stable.
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00ff_ffff));
    let mut mapper = Mapper { state, map: &mut world.mapper };
    let mut allocated = Bindings::default();
    for record in &records {
        let target = super::keyed(&mut world.names, &mut mapper, &format!("{}.ob_terrain", String::from_utf8_lossy(&record.signature)), &record.key)?;
        if target.local > 0x00ff_ffff { return Err(invalid("output FormID space is exhausted")); }
        allocated.insert(record.key.clone(), target);
    }
    for (source, key) in plan.source_ltex { mapper.add_mapping(source, allocated[&key]); }
    for mut record in records.iter().cloned() {
        let defs = &world.target_defs.recs[&record.signature];
        let mut sites = Vec::new();
        for link in &record.links {
            let target = match &link.target { LinkTarget::Generated(key) => allocated[key], LinkTarget::Master(key) => *key };
            sites.push(Site { sub: link.sub as u32, off: 0, kind: SiteKind::FormRef(target) });
        }
        let head = TRec { sig: record.signature, key: allocated[&record.key], flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        let mut emitted = emitter.bind(&world.names, &head, std::mem::take(&mut record.subs), &sites);
        emitted.subs.sort_by_key(|s| defs.first(&s.sig).unwrap());
        out.try_add(emitted)?;
    }
    world.registries.insert("unreal/terrain-bindings", vec![allocated]);
    Ok(records.len())
}
