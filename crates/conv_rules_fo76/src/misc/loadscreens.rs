//! Drops loading screens gated on FO76 condition functions with no FO4 equivalent. The translator strips such
//! conditions, which would leave the LSCR unconditional (shown constantly), so the record goes instead. The
//! decision reads the source LSCR, since the output copy is already stripped.

use conv_core::error::ConversionError;
use crate::decoded::{Decoder, Shape};
use crate::family::{Ctx, Tally, editor_id};

const FO76_REMAPPED: &[u16] = &[10016, 10017, 276, 579, 828, 844, 856, 876, 833, 917];

pub fn run(world: &mut conv_core::world::World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let Some(source) = world.source.clone() else { return Ok(tally) };
    let decoder = Decoder::for_game(&ctx.source_game)?;
    for &raw in source.form_ids(b"LSCR") {
        let Some(rec) = source.read(raw) else { continue };
        let shapes = decoder.shapes(&rec);
        let functions: Vec<u16> = rec
            .subs
            .iter()
            .zip(shapes)
            .filter(|(sub, shape)| matches!(&sub.sig, b"CTDA" | b"CTDT") && *shape == Shape::Bytes && sub.data.len() >= 10)
            .map(|(sub, _)| u16::from_le_bytes([sub.data[8], sub.data[9]]))
            .filter(|f| !conv_core::fo4::condition_function_exists(*f) && !FO76_REMAPPED.contains(f))
            .collect();
        if functions.is_empty() {
            continue;
        }
        let fk = world.source_key(raw);
        let Some(target) = world.target_raw(fk).filter(|t| world.target_record(*t).is_some()) else { continue };
        let plugin = world.name(fk).to_string();
        let eid = editor_id(&rec).unwrap_or_else(|| "<no-eid>".into());
        tally.deletes.push(target);
        tally.dropped += 1;
        tally.warnings.push(format!("drop_untranslatable_lscr:{:06X}@{plugin}:{eid}:functions={functions:?}", fk.local));
    }
    Ok(tally)
}
