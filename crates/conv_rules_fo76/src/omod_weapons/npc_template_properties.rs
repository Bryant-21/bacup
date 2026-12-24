//! Moves NPC object-template property rows onto property-only OMODs (FO76 -> FO4 only). FO76 applies property
//! rows written straight on an NPC's `OBTS` (the Enclave repair bot's MaterialSwaps row). FO4 ignores them
//! there: vanilla colours robots with a model-less `NPC_` OMOD whose `DATA` holds the rows
//! (`Bot_Mod_Property_RustyBlue`, 1B3170), included by the template like any part. Each distinct set of rows
//! becomes one such OMOD, appended to the template's includes, and the rows leave the `OBTS`.

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};
use rustc_hash::FxHashMap;

use super::omod_data::PROPERTY_ROW_LEN;
use super::templates::property_rows_span;
use super::{Ctx, Tally, editor_id, records_of_sig};

const INCLUDE_TAIL: [u8; 3] = [0, 0, 1];

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    if !ctx.fo76_to_fo4 {
        return Ok(report);
    }
    let npcs = records_of_sig(world, b"NPC_");
    let sources = crate::lowest_sources(world, &npcs.iter().map(|npc| npc.form_id).collect());
    // Each distinct row set is named by the lowest source NPC_ that uses it (then its lowest OBTS index), never by record order.
    let mut namers: FxHashMap<Vec<u8>, (String, u32, usize, String)> = FxHashMap::default();
    for npc in &npcs {
        let Some(source) = sources.get(&npc.form_id) else { continue };
        let npc_eid = editor_id(npc).unwrap_or_default();
        for (index, sub) in npc.subs.iter().filter(|s| s.sig == *b"OBTS").enumerate() {
            let Some(rows) = take_property_rows(&mut sub.data.clone()) else { continue };
            let candidate = (world.name(*source).to_ascii_lowercase(), source.local, index, npc_eid.clone());
            let best = namers.entry(rows).or_insert_with(|| candidate.clone());
            if candidate < *best {
                *best = candidate;
            }
        }
    }
    let mut omod_by_rows: FxHashMap<Vec<u8>, u32> = FxHashMap::default();
    for mut npc in npcs {
        let mut changed = false;
        for sub in npc.subs.iter_mut().filter(|s| s.sig == *b"OBTS") {
            let Some(rows) = take_property_rows(&mut sub.data) else { continue };
            let omod = match omod_by_rows.get(&rows) {
                Some(omod) => *omod,
                None => {
                    let (plugin, local, index, npc_eid) = namers.get(&rows).ok_or_else(|| ConversionError::InvalidData("NPC_ with template property rows has no source record".into()))?;
                    let key = ConverterKey::new("OMOD.template_props", format_args!("{}|{index}", form(plugin, *local)));
                    let synthetic = FormKey { plugin: world.intern(&format!("__template_props__:{key}")), local: 1 };
                    let fk = world.allocate_keyed(synthetic, &key)?;
                    let form_id = world.target_raw(fk).ok_or_else(|| ConversionError::InvalidData(format!("{key} is outside the target")))?;
                    report.upserts.push(property_omod(form_id, &format!("{npc_eid}_TemplateProperties{index}"), &rows));
                    report.added += 1;
                    omod_by_rows.insert(rows, form_id);
                    form_id
                }
            };
            append_include(&mut sub.data, omod);
            changed = true;
        }
        if changed {
            report.upserts.push(npc);
            report.changed += 1;
        }
    }
    Ok(report)
}

fn take_property_rows(obts: &mut Vec<u8>) -> Option<Vec<u8>> {
    let (start, count) = property_rows_span(obts)?;
    let end = start.checked_add(count.checked_mul(PROPERTY_ROW_LEN)?)?;
    if count == 0 || end > obts.len() {
        return None;
    }
    let rows: Vec<u8> = obts.drain(start..end).collect();
    obts[4..8].copy_from_slice(&0u32.to_le_bytes());
    Some(rows)
}

fn append_include(obts: &mut Vec<u8>, omod: u32) {
    let count = u32::from_le_bytes(obts[0..4].try_into().unwrap());
    obts[0..4].copy_from_slice(&(count + 1).to_le_bytes());
    obts.extend_from_slice(&omod.to_le_bytes());
    obts.extend_from_slice(&INCLUDE_TAIL);
}

fn property_omod(form_id: u32, eid: &str, rows: &[u8]) -> Rec {
    let mut data = vec![0u8; 28];
    data[4..8].copy_from_slice(&((rows.len() / PROPERTY_ROW_LEN) as u32).to_le_bytes());
    data[10..14].copy_from_slice(b"NPC_");
    data.extend_from_slice(rows);
    let mut edid = eid.as_bytes().to_vec();
    edid.push(0);
    Rec {
        sig: *b"OMOD",
        form_id,
        flags: 0,
        version_control: 0,
        form_version: 131,
        version2: 0,
        subs: vec![Sub { sig: *b"EDID", data: edid }, Sub { sig: *b"DATA", data }],
    }
}

#[cfg(test)]
mod tests {
    use super::super::omod_data::{form_type, layout, property_rows};
    use super::*;

    fn obts(keywords: u8, includes: &[u32], properties: &[[u8; PROPERTY_ROW_LEN]]) -> Vec<u8> {
        let mut out = vec![0u8; 16];
        out[0..4].copy_from_slice(&(includes.len() as u32).to_le_bytes());
        out[4..8].copy_from_slice(&(properties.len() as u32).to_le_bytes());
        out[15] = keywords;
        out.extend((0..keywords).flat_map(|k| u32::from(k).to_le_bytes()));
        out.extend_from_slice(&[0, 0]);
        for id in includes {
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&INCLUDE_TAIL);
        }
        properties.iter().for_each(|p| out.extend_from_slice(p));
        out
    }

    fn swap_row(mswp: u32) -> [u8; PROPERTY_ROW_LEN] {
        let mut row = [0u8; PROPERTY_ROW_LEN];
        row[0] = 4;
        row[4] = 2;
        row[8..10].copy_from_slice(&5u16.to_le_bytes());
        row[12..16].copy_from_slice(&mswp.to_le_bytes());
        row[16..20].copy_from_slice(&3u32.to_le_bytes());
        row
    }

    #[test]
    fn template_properties_move_to_an_included_npc_omod() {
        let row = swap_row(0x087A_CB40);
        let mut template = obts(1, &[0x000E_02FE, 0x0015_B0C9], &[row]);
        let rows = take_property_rows(&mut template).unwrap();
        append_include(&mut template, 0x08F2_B4F3);
        assert_eq!(template, obts(1, &[0x000E_02FE, 0x0015_B0C9, 0x08F2_B4F3], &[]));
        assert_eq!(property_rows_span(&template), Some((template.len(), 0)));

        let omod = property_omod(0x08F2_B4F3, "Bot_TemplateProperties0", &rows);
        let data = omod.first(b"DATA").unwrap();
        let shape = layout(data).unwrap();
        assert_eq!((shape.include_count, shape.property_count, shape.properties_end), (0, 1, data.len()));
        assert_eq!(form_type(data), Some(u32::from_le_bytes(*b"NPC_")));
        assert_eq!(property_rows(data).len(), 1);
        assert_eq!(&data[shape.properties_start..], &row[..]);
        assert_eq!(omod.first(b"EDID"), Some(&b"Bot_TemplateProperties0\0"[..]));
    }
}
