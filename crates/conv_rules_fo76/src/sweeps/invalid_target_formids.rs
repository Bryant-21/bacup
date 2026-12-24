//! Repairs references to a target master at a FormID that master does not define (the blind `SeventySix.esm`
//! -> `Fallout4.esm` rename leaves many). Each is rewritten to the output record with the same object id when
//! there is one, else nulled. Caps (`00000F`) and the engine-registered actor values are valid without a
//! record. Per record: a repeated `formid` subrecord that is (or becomes) null goes; a `formid_array` drops
//! nulled items; `array_struct` FormID columns are repaired in place; every other FormKey leaf is repaired or
//! nulled in place. Runs to a fixed point. Whole-plugin runs visit only the records that reference an invalid
//! master FormID, plus every COBJ and FLST.
//!
//! shortcut: the worklist is read from the records as they are now, not from the translate-time reference
//! index, so a record whose invalid reference an earlier fixup already removed is no longer visited (only its
//! null repeated `formid` subrecords would have gone).

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Deserialize;

use conv_core::plugin::{Rec, Sig};
use conv_core::world::World;

use crate::decoded::{Decoder, Null, Shape};
use crate::family::{Ctx, Tally, target_sigs, u32_at};
use crate::sweeps::own_plugin_refs::{DEFERRED, PLAYER_REF_OBJECT_ID, listed};
use crate::actor_values::{base_master_index, target_hardcoded_actor_value};

const CAPS_OBJECT_ID: u32 = 0x00000F;
const MAX_PASSES: usize = 65;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Resolution {
    Keep,
    Null,
    Rewrite(u32),
}

struct Resolver {
    masters: Vec<FxHashSet<u32>>,
    base_index: Option<usize>,
    target_game: String,
    fo76_source: bool,
    output: FxHashSet<u32>,
    output_index: u32,
    dropped: FxHashSet<u32>,
}

impl Resolver {
    fn new(world: &World<'_>, sigs: &[Sig], dropped: &[u32], target_game: &str, fo76_source: bool) -> Self {
        let output_index = world.target.own_index();
        Self {
            masters: world.masters.iter().map(|m| m.own_object_ids().collect()).collect(),
            base_index: base_master_index(world.masters.iter().map(|m| m.name.as_str()), target_game),
            target_game: target_game.to_string(),
            fo76_source,
            output: sigs.iter().flat_map(|sig| world.target_form_ids(sig)).filter(|raw| raw >> 24 == output_index).map(|raw| raw & 0x00FF_FFFF).collect(),
            output_index,
            dropped: dropped.iter().copied().collect(),
        }
    }

    fn resolve(&self, raw: u32) -> Resolution {
        let (index, object_id) = ((raw >> 24) as usize, raw & 0x00FF_FFFF);
        if index as u32 == self.output_index && self.dropped.contains(&object_id) && !self.output.contains(&object_id) {
            return Resolution::Null;
        }
        let Some(master) = self.masters.get(index) else { return Resolution::Keep };
        if object_id == 0 || master.contains(&object_id) {
            return Resolution::Keep;
        }
        if Some(index) == self.base_index
            && (object_id == CAPS_OBJECT_ID || object_id == PLAYER_REF_OBJECT_ID || target_hardcoded_actor_value(&self.target_game, object_id, self.fo76_source))
        {
            return Resolution::Keep;
        }
        if self.output.contains(&object_id) { Resolution::Rewrite((self.output_index << 24) | object_id) } else { Resolution::Null }
    }

    fn invalid(&self, raw: u32) -> bool {
        self.resolve(raw) != Resolution::Keep
    }
}

#[derive(Deserialize)]
struct SchemaJson {
    #[serde(default)]
    records: Vec<RecordJson>,
}

#[derive(Deserialize)]
struct RecordJson {
    id: String,
    #[serde(default)]
    subrecords: Vec<SubrecordJson>,
}

#[derive(Deserialize)]
struct SubrecordJson {
    id: String,
    #[serde(default)]
    codec: Option<String>,
    #[serde(default)]
    fields: Vec<FieldJson>,
    #[serde(default, alias = "repeatable")]
    multiple: bool,
}

#[derive(Deserialize)]
struct FieldJson {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    codec: Option<String>,
}

#[derive(Clone, Default)]
struct SubDef {
    repeated_formid: bool,
    formid_array: bool,
    rows: Option<(usize, Vec<usize>)>,
}

fn sub_defs(game: &str) -> Result<FxHashMap<(Sig, Sig), SubDef>, ConversionError> {
    let json = esp_authoring_core::schema_registry::schema_json_for_game(game).ok_or_else(|| ConversionError::InvalidData(format!("no schema for {game}")))?;
    let schema: SchemaJson = serde_json::from_str(json).map_err(|e| ConversionError::context(format!("{game} schema: {e}"), e))?;
    let mut out = FxHashMap::default();
    for record in &schema.records {
        let Ok(rec) = <Sig>::try_from(record.id.as_bytes()) else { continue };
        for sub in &record.subrecords {
            let Ok(sig) = <Sig>::try_from(sub.id.as_bytes()) else { continue };
            let codec = sub.codec.as_deref().unwrap_or("");
            out.entry((rec, sig)).or_insert_with(|| SubDef {
                repeated_formid: sub.multiple && codec == "formid",
                formid_array: codec == "formid_array",
                rows: array_struct_rows(codec, &sub.fields),
            });
        }
    }
    Ok(out)
}

fn array_struct_rows(codec: &str, fields: &[FieldJson]) -> Option<(usize, Vec<usize>)> {
    let body = codec.strip_prefix("array_struct:")?;
    let sizes: Vec<usize> = body.split(',').map(str::trim).filter(|p| !p.is_empty()).map(token_size).collect::<Option<_>>()?;
    if sizes.is_empty() || sizes.len() != fields.len() {
        return None;
    }
    let (mut row, mut offsets) = (0, Vec::new());
    for (field, size) in fields.iter().zip(sizes) {
        let formid = field.kind.eq_ignore_ascii_case("formid") || field.codec.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("formid"));
        if formid && size == 4 {
            offsets.push(row);
        }
        row += size;
    }
    Some((row, offsets))
}

fn token_size(token: &str) -> Option<usize> {
    match token {
        "B" | "b" | "u8" | "i8" | "uint8" | "int8" => Some(1),
        "H" | "h" | "u16" | "i16" | "uint16" | "int16" => Some(2),
        "I" | "i" | "f" | "u32" | "i32" | "uint32" | "int32" | "float" | "float32" | "formid" | "form_id" => Some(4),
        "Q" | "q" | "d" | "u64" | "i64" | "uint64" | "int64" | "double" => Some(8),
        _ => None,
    }
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let decoder = Decoder::for_game(&ctx.target_game)?;
    let defs = sub_defs(&ctx.target_game)?;
    let sigs = target_sigs(&decoder.defs);
    let resolver = Resolver::new(world, &sigs, &ctx.dropped_output_object_ids, &ctx.target_game, ctx.source_game == "fo76");
    let defer = ctx.whole_plugin && ctx.defer_placed_child_ref_class;
    let mut edits: FxHashMap<u32, Rec> = FxHashMap::default();
    let mut order = Vec::new();
    for _ in 0..MAX_PASSES {
        let mut changed = 0;
        for raw in owners(world, &decoder, &sigs, &resolver, &edits, ctx.whole_plugin) {
            let Some(mut rec) = edits.get(&raw).cloned().or_else(|| world.target_record(raw)) else { continue };
            if apply(&decoder, &defs, &mut rec, &resolver, defer) {
                changed += 1;
                if !edits.contains_key(&raw) {
                    order.push(raw);
                }
                edits.insert(raw, world.encode_target_record(rec)?);
            }
        }
        tally.changed += changed;
        if changed == 0 {
            break;
        }
    }
    tally.upserts = order.into_iter().filter_map(|raw| edits.remove(&raw)).collect();
    Ok(tally)
}

fn owners(world: &World<'_>, decoder: &Decoder, sigs: &[Sig], resolver: &Resolver, edits: &FxHashMap<u32, Rec>, whole_plugin: bool) -> Vec<u32> {
    let all = sigs.iter().flat_map(|sig| world.target_form_ids(sig));
    if !whole_plugin {
        return all.collect();
    }
    all.filter(|raw| {
        let Some(rec) = edits.get(raw).cloned().or_else(|| world.target_record(*raw)) else { return false };
        matches!(&rec.sig, b"COBJ" | b"FLST")
            || decoder.sites(&rec).iter().any(|s| u32_at(&rec.subs[s.sub].data, s.offset).is_some_and(|leaf| leaf != 0 && resolver.invalid(leaf)))
    })
    .collect()
}

fn is_null(decoder: &Decoder, rec: &Rec, index: usize, shape: Shape) -> bool {
    let data = &rec.subs[index].data;
    match shape {
        Shape::Leaves => false,
        Shape::Bytes => u32_at(data, 0) == Some(0),
        Shape::Scalar => match decoder.codecs(rec)[index] {
            Some("formid") => u32_at(data, 0).is_none_or(|raw| raw & 0x00FF_FFFF == 0),
            Some(codec @ ("uint8" | "int8" | "uint16" | "int16" | "uint32" | "int32" | "uint64" | "int64")) => {
                let width = match codec {
                    "uint8" | "int8" => 1,
                    "uint16" | "int16" => 2,
                    "uint32" | "int32" => 4,
                    _ => 8,
                };
                data.get(..width).is_none_or(|bytes| bytes.iter().all(|b| *b == 0))
            }
            _ => false,
        },
    }
}

fn apply(decoder: &Decoder, defs: &FxHashMap<(Sig, Sig), SubDef>, rec: &mut Rec, resolver: &Resolver, defer: bool) -> bool {
    let record_sig = rec.sig;
    let shapes = decoder.shapes(rec);
    let sites = decoder.sites(rec);
    let nulls: Vec<bool> = (0..rec.subs.len()).map(|i| is_null(decoder, rec, i, shapes[i])).collect();
    let mut changed = false;
    let mut keep = vec![true; rec.subs.len()];
    for (index, sub) in rec.subs.iter_mut().enumerate() {
        if defer && listed(DEFERRED, &record_sig, &sub.sig) {
            continue;
        }
        let def = defs.get(&(record_sig, sub.sig)).cloned().unwrap_or_default();
        let leaves: Vec<(usize, Null)> = sites.iter().filter(|s| s.sub == index).map(|s| (s.offset, s.null)).filter(|(at, _)| u32_at(&sub.data, *at).is_some_and(|raw| raw != 0)).collect();

        if def.repeated_formid {
            if nulls[index] {
                changed = true;
                keep[index] = false;
                continue;
            }
            if shape_is_formkey(shapes[index], &leaves) {
                let (at, _) = leaves[0];
                match resolver.resolve(u32_at(&sub.data, at).unwrap_or(0)) {
                    Resolution::Keep => {}
                    Resolution::Null => {
                        changed = true;
                        keep[index] = false;
                        continue;
                    }
                    Resolution::Rewrite(raw) => {
                        sub.data[at..at + 4].copy_from_slice(&raw.to_le_bytes());
                        changed = true;
                        continue;
                    }
                }
            }
        }
        if def.formid_array && shapes[index] == Shape::Leaves {
            let mut items_changed = false;
            let items: Vec<u8> = sub
                .data
                .chunks(4)
                .filter_map(|item| {
                    let raw = u32_at(item, 0).unwrap_or(0);
                    if item.len() < 4 || raw == 0 {
                        return Some(item.to_vec());
                    }
                    match resolver.resolve(raw) {
                        Resolution::Keep => Some(item.to_vec()),
                        Resolution::Null => {
                            items_changed = true;
                            None
                        }
                        Resolution::Rewrite(raw) => {
                            items_changed = true;
                            Some(raw.to_le_bytes().to_vec())
                        }
                    }
                })
                .flatten()
                .collect();
            if items_changed {
                sub.data = items;
                changed = true;
                continue;
            }
        }
        if let Some((row, columns)) = def.rows.as_ref().filter(|_| shapes[index] == Shape::Bytes)
            && *row > 0
            && !columns.is_empty()
            && sub.data.len() % row == 0
        {
            for base in (0..sub.data.len()).step_by(*row) {
                for column in columns {
                    let at = base + column;
                    let Some(raw) = u32_at(&sub.data, at).filter(|raw| *raw != 0) else { continue };
                    let replacement = match resolver.resolve(raw) {
                        Resolution::Keep => continue,
                        Resolution::Null => 0,
                        Resolution::Rewrite(raw) => raw,
                    };
                    sub.data[at..at + 4].copy_from_slice(&replacement.to_le_bytes());
                    changed = true;
                }
            }
        }
        for (at, null) in leaves {
            let raw = u32_at(&sub.data, at).unwrap_or(0);
            let replacement = match resolver.resolve(raw) {
                Resolution::Keep => continue,
                Resolution::Null => null.nulled(),
                Resolution::Rewrite(raw) => raw,
            };
            sub.data[at..at + 4].copy_from_slice(&replacement.to_le_bytes());
            changed = true;
        }
    }
    let mut keep = keep.into_iter();
    rec.subs.retain(|_| keep.next().unwrap_or(true));
    changed
}

fn shape_is_formkey(shape: Shape, leaves: &[(usize, Null)]) -> bool {
    shape == Shape::Scalar && leaves.len() == 1 && leaves[0].0 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_formids_resolve_to_output_or_null() {
        let resolver = Resolver {
            masters: vec![FxHashSet::from_iter([0x10])],
            base_index: Some(0),
            target_game: "fo4".into(),
            fo76_source: true,
            output: FxHashSet::from_iter([0x20]),
            output_index: 1,
            dropped: FxHashSet::from_iter([0x40, 0x20]),
        };
        assert_eq!(resolver.resolve(0x0100_0040), Resolution::Null);
        assert_eq!(resolver.resolve(0x0100_0020), Resolution::Keep);
        assert_eq!(resolver.resolve(0x0000_0040), Resolution::Null);
        assert_eq!(resolver.resolve(0x0000_0010), Resolution::Keep);
        assert_eq!(resolver.resolve(0x0000_0020), Resolution::Rewrite(0x0100_0020));
        assert_eq!(resolver.resolve(0x0000_0030), Resolution::Null);
        assert_eq!(resolver.resolve(0x0000_000F), Resolution::Keep);
        assert_eq!(resolver.resolve(0x0000_0014), Resolution::Keep);
        assert_eq!(resolver.resolve(0x0100_0014), Resolution::Keep);
        assert_eq!(resolver.resolve(0x0000_02BC), Resolution::Keep);
        assert_eq!(resolver.resolve(0x0000_032C), Resolution::Null);
        assert_eq!(resolver.resolve(0x0000_038B), Resolution::Null);
        assert_eq!(resolver.resolve(0x0100_0030), Resolution::Keep);
        assert_eq!(resolver.resolve(0x0000_03B7), Resolution::Null);
        let starfield = Resolver { target_game: "starfield".into(), fo76_source: false, ..resolver };
        assert_eq!(starfield.resolve(0x0000_03B7), Resolution::Keep);
        assert_eq!(starfield.resolve(0x0000_02BC), Resolution::Keep);
        assert_eq!(starfield.resolve(0x0000_0344), Resolution::Null);
        assert_eq!(array_struct_rows("array_struct:I,I", &[FieldJson { kind: "formid".into(), codec: None }, FieldJson { kind: "uint32".into(), codec: None }]), Some((8, vec![0])));
    }

    #[test]
    fn player_alias_forced_reference_survives() {
        let decoder = Decoder::for_game("fo4").unwrap();
        let defs = sub_defs("fo4").unwrap();
        let resolver = Resolver {
            masters: vec![FxHashSet::from_iter([0x07])],
            base_index: Some(0),
            target_game: "fo4".into(),
            fo76_source: false,
            output: FxHashSet::default(),
            output_index: 8,
            dropped: FxHashSet::default(),
        };
        let subs = [(b"ALST", 3u32.to_le_bytes().to_vec()), (b"ALID", b"Player\0".to_vec()), (b"FNAM", 0u32.to_le_bytes().to_vec()), (b"ALFR", 0x14u32.to_le_bytes().to_vec()), (b"ALED", Vec::new())];
        let mut rec = Rec { sig: *b"QUST", form_id: 0x0810_D9F4, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| conv_core::plugin::Sub { sig: **s, data: d.clone() }).collect() };
        assert!(!apply(&decoder, &defs, &mut rec, &resolver, false));
        assert!(rec.subs.iter().any(|s| s.sig == *b"ALFR" && s.data == 0x14u32.to_le_bytes()));
    }
}
