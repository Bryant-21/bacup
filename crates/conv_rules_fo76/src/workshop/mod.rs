//! Workshop and C.A.M.P. family: workshop catalog (COBJ placement, KYWD category type), workshop surfaces and
//! resource objects, camp collectors, recipe gates, plan learning. One [`RuleFactory`] per rule.

use conv_core::error::ConversionError;
mod catalog;
mod cobj_conditions;
mod collectors;
mod free_objects;
mod omod_recipes;
mod packins;
mod plans;
mod resources;
mod surfaces;
mod unteachable;

use conv_core::engine::RuleFactory;
use conv_core::plugin::{Plugin, Rec, Sig};
use conv_core::world::{FormKey, World};

pub const FACTORIES: &[RuleFactory] =
    &[catalog::RULE, surfaces::RULE, resources::RULE, collectors::RULE, cobj_conditions::SWEEP, omod_recipes::RULE, plans::RULE, unteachable::RULE, free_objects::RULE];

pub(crate) const FALLOUT4: &str = "Fallout4.esm";

pub(crate) const FO4_WORKSHOP_WORKBENCH_EXTERIOR: u32 = 0x05A0C8;
pub(crate) const FO4_WORKSHOP_WORKBENCH_FURNITURE: u32 = 0x05B5E3;
pub(crate) const FO4_WORKSHOP_WORKBENCH_DECORATIONS: u32 = 0x08280B;
pub(crate) const FO4_WORKSHOP_WORKBENCH_POWER: u32 = 0x05A0CA;
pub(crate) const FO4_WORKSHOP_WORKBENCH_CRAFTING: u32 = 0x12E2C8;
pub(crate) const FO4_WORKSHOP_WORKBENCH_SETTLEMENT: u32 = 0x246F85;
pub(crate) const FO4_WORKSHOP_WORKBENCHES: [u32; 6] = [
    FO4_WORKSHOP_WORKBENCH_EXTERIOR,
    FO4_WORKSHOP_WORKBENCH_FURNITURE,
    FO4_WORKSHOP_WORKBENCH_DECORATIONS,
    FO4_WORKSHOP_WORKBENCH_POWER,
    FO4_WORKSHOP_WORKBENCH_CRAFTING,
    FO4_WORKSHOP_WORKBENCH_SETTLEMENT,
];

pub(crate) fn eid_of(rec: &Rec) -> Option<&[u8]> {
    rec.first(b"EDID").map(|data| data.split(|b| *b == 0).next().unwrap_or(data))
}

pub(crate) fn fo4_key(world: &World, local: u32) -> Option<FormKey> {
    world.plugin_id(FALLOUT4).map(|plugin| FormKey { plugin, local })
}

pub(crate) fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

pub(crate) fn form_key_at(world: &World, rec: &Rec, sig: &Sig) -> Option<FormKey> {
    rec.first(sig).and_then(|data| u32_at(data, 0)).map(|raw| world.target_key(raw)).filter(|fk| fk.local != 0)
}

pub(crate) fn master_key(world: &World, master: &Plugin, raw: u32) -> Option<FormKey> {
    let name = master.masters.get((raw >> 24) as usize).unwrap_or(&master.name);
    world.plugin_id(name).map(|plugin| FormKey { plugin, local: raw & 0x00FF_FFFF })
}

pub(crate) fn formlink_targets(game: &str, rec: &Sig, sub: &Sig) -> Result<Vec<String>, ConversionError> {
    let text = esp_schema::schema_json_for_game(game).ok_or_else(|| ConversionError::InvalidData(format!("no embedded schema for game {game:?}")))?;
    let root: serde_json::Value = serde_json::from_str(text).map_err(|e| ConversionError::context(format!("{game} schema: {e}"), e))?;
    let id = |v: &serde_json::Value, sig: &Sig| v["id"].as_str().is_some_and(|s| s.as_bytes() == sig);
    let record = root["records"].as_array().into_iter().flatten().find(|r| id(r, rec));
    let sub = record
        .and_then(|r| r["subrecords"].as_array())
        .into_iter()
        .flatten()
        .find(|s| id(s, sub))
        .ok_or_else(|| ConversionError::InvalidData(format!("{game} schema has no {}.{}", String::from_utf8_lossy(rec), String::from_utf8_lossy(sub))))?;
    let targets = |v: &serde_json::Value| -> Vec<String> {
        v["formlink_targets"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect()
    };
    let own = targets(sub);
    if !own.is_empty() {
        return Ok(own);
    }
    let fields: Vec<Vec<String>> =
        sub["fields"].as_array().into_iter().flatten().map(targets).filter(|t| !t.is_empty()).collect();
    Ok(if fields.len() == 1 { fields.into_iter().next().unwrap() } else { Vec::new() })
}

pub(crate) struct SchemaOrder {
    order: rustc_hash::FxHashMap<Sig, Vec<Sig>>,
    nullable: rustc_hash::FxHashMap<Sig, Vec<Sig>>,
}

impl SchemaOrder {
    pub(crate) fn new(game: &str) -> Result<Self, ConversionError> {
        let text = esp_schema::schema_json_for_game(game).ok_or_else(|| ConversionError::InvalidData(format!("no embedded schema for game {game:?}")))?;
        let root: serde_json::Value = serde_json::from_str(text).map_err(|e| ConversionError::context(format!("{game} schema: {e}"), e))?;
        let sig = |v: &serde_json::Value| v["id"].as_str().and_then(|s| <Sig>::try_from(s.as_bytes()).ok());
        let records = || root["records"].as_array().into_iter().flatten();
        let order = records().filter_map(|r| Some((sig(r)?, r["subrecords"].as_array()?.iter().filter_map(sig).collect()))).collect();
        let nullable = records()
            .filter_map(|r| {
                let mut seen = Vec::new();
                let mut out = Vec::new();
                for sub in r["subrecords"].as_array()? {
                    let Some(id) = sig(sub) else { continue };
                    if seen.contains(&id) {
                        continue;
                    }
                    seen.push(id);
                    if sub["codec"].as_str() == Some("formid") && !sub["required"].as_bool().unwrap_or(false) {
                        out.push(id);
                    }
                }
                Some((sig(r)?, out))
            })
            .collect();
        Ok(Self { order, nullable })
    }

    pub(crate) fn reencode(&self, rec: &mut Rec) {
        let Some(nullable) = self.nullable.get(&rec.sig) else { return };
        rec.subs.retain(|s| !(s.data == [0, 0, 0, 0] && nullable.contains(&s.sig)));
    }

    pub(crate) fn insert(&self, rec: &mut Rec, sig: Sig, data: Vec<u8>) {
        let order = self.order.get(&rec.sig);
        let rank = |s: &Sig| order.and_then(|o| o.iter().position(|x| x == s));
        let at = match rank(&sig) {
            Some(mine) => rec.subs.iter().position(|s| rank(&s.sig).is_some_and(|r| r > mine)).unwrap_or(rec.subs.len()),
            None => rec.subs.len(),
        };
        rec.subs.insert(at, conv_core::plugin::Sub { sig, data });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Attach {
    Changed,
    AlreadyPresent,
    Conflict,
}

pub(crate) fn fo4_vmad(data: &[u8], host: Sig) -> Option<conv_codecs::vmad::Vmad> {
    use conv_codecs::{Blob, Game, vmad::Vmad};
    match Blob::<Vmad>::decode(data, (Game::Fo4, host)) {
        Blob::Typed(vmad) if vmad.version == 6 && vmad.object_format == 2 => Some(vmad),
        _ => None,
    }
}

pub(crate) fn script_vmad(script: conv_codecs::vmad::Script) -> conv_codecs::vmad::Vmad {
    conv_codecs::vmad::Vmad {
        game: conv_codecs::Game::Fo4,
        version: 6,
        object_format: 2,
        scripts: vec![script],
        tail: conv_codecs::vmad::Tail::None,
    }
}

pub(crate) fn object_property(name: &str, form_id: u32) -> conv_codecs::vmad::Property {
    use conv_codecs::vmad::{Object, Property, Value};
    Property { name: name.as_bytes().to_vec(), flags: 1, value: Value::Object(Object { form_id, alias: -1, unused: 0 }) }
}

pub(crate) fn int_property(name: &str, value: i32) -> conv_codecs::vmad::Property {
    conv_codecs::vmad::Property { name: name.as_bytes().to_vec(), flags: 1, value: conv_codecs::vmad::Value::Int(value) }
}

/// Appends `script` after the record's top-level scripts (creating the VMAD before the first subrecord
/// the schema puts after it). An existing script of the same name (exact bytes) must be identical.
pub(crate) fn attach_script(rec: &mut Rec, script: &conv_codecs::vmad::Script, order: &SchemaOrder) -> Attach {
    use conv_codecs::Codec;
    let Some(sub) = rec.subs.iter_mut().find(|s| s.sig == *b"VMAD") else {
        order.insert(rec, *b"VMAD", script_vmad(script.clone()).encode());
        return Attach::Changed;
    };
    let Some(mut vmad) = fo4_vmad(&sub.data, rec.sig) else { return Attach::Conflict };
    let same: Vec<_> = vmad.scripts.iter().filter(|s| s.name == script.name).collect();
    match same.as_slice() {
        [] => {}
        [existing] if *existing == script => return Attach::AlreadyPresent,
        _ => return Attach::Conflict,
    }
    vmad.scripts.push(script.clone());
    sub.data = vmad.encode();
    Attach::Changed
}

pub(crate) fn append_keywords(rec: &mut Rec, keywords: &[u32], order: &SchemaOrder) -> bool {
    let present: Vec<u32> =
        rec.subs.iter().filter(|s| s.sig == *b"KWDA").flat_map(|s| s.data.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap()))).collect();
    let missing: Vec<u8> = keywords.iter().filter(|k| !present.contains(k)).flat_map(|k| k.to_le_bytes()).collect();
    if missing.is_empty() {
        return false;
    }
    match rec.subs.iter_mut().find(|s| s.sig == *b"KWDA") {
        Some(sub) => sub.data.extend(missing),
        None => order.insert(rec, *b"KWDA", missing),
    }
    let count = (rec.subs.iter().filter(|s| s.sig == *b"KWDA").map(|s| s.data.len() / 4).sum::<usize>() as u32).to_le_bytes().to_vec();
    match rec.subs.iter_mut().find(|s| s.sig == *b"KSIZ") {
        Some(sub) => sub.data = count,
        None => {
            let at = rec.subs.iter().position(|s| s.sig == *b"KWDA").expect("KWDA present");
            rec.subs.insert(at, conv_core::plugin::Sub { sig: *b"KSIZ", data: count });
        }
    }
    true
}
