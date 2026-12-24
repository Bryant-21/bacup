//! "Repair Placed-Child Refs" sub-pass `normalize_placed_lod_header_flags` (FO76 → FO4): a copied REFR
//! whose FO76 source carries the LOD-respects-enable-state header bit or an `XALG` distant-LOD bit gets
//! FO4 header flags: `XALG` never/visible-distant clears/sets Visible When Distant, and LOD Respects
//! Enable State is cleared when neither Visible When Distant nor Is Full LOD is set. Refs on FO76's
//! `FX_Weather_*` layers with a STAT base (sky cloud cards FO76 never draws) come out disabled and out of LOD.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Plugin, Rec, Sig};
use conv_core::world::{FormKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

pub const FACTORY: RuleFactory = RuleFactory { name: "normalize_placed_lod_header_flags", build };

const REFR: Sig = *b"REFR";
const LAYR: Sig = *b"LAYR";
const XALG: Sig = *b"XALG";
const XLYR: Sig = *b"XLYR";
const NAME: Sig = *b"NAME";
const STAT: Sig = *b"STAT";
const WEATHER_FX_LAYER_PREFIX: &[u8] = b"FX_Weather_";
const INITIALLY_DISABLED: u32 = 0x0000_0800;
const LOD_RESPECTS_ENABLE_STATE: u32 = 0x0000_0100;
const VISIBLE_WHEN_DISTANT: u32 = 0x0000_8000;
const IS_FULL_LOD: u32 = 0x0001_0000;
const XALG_NEVER_VISIBLE_DISTANT: u64 = 0x0000_0008;
const XALG_VISIBLE_DISTANT: u64 = 0x0000_0200;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let Some(source) = &world.source else { return Report::default() };
        SourceFlags::read(source).run(world)
    }
}

pub struct SourceFlags(Vec<(u32, u64, bool)>);

impl SourceFlags {
    pub fn read(source: &Plugin) -> Self {
        let weather_fx_layers: FxHashSet<u32> = source.form_ids(&LAYR).iter().copied()
            .filter(|raw| source.read(*raw).is_some_and(|layer| layer.first(b"EDID").is_some_and(|edid| edid.starts_with(WEATHER_FX_LAYER_PREFIX))))
            .collect();
        Self(source.form_ids(&REFR).iter().copied().filter(|raw| *raw != 0 && raw >> 24 == 0).filter_map(|raw| {
            let rec = source.read(raw)?;
            let xalg = xalg_flags(&rec);
            // Only the STAT cloud cards: the layers also hold Cranberry Bog trench SCOLs, fog and sound.
            let weather_fx = rec.first(&XLYR).and_then(|d| d.get(..4)).is_some_and(|d| weather_fx_layers.contains(&u32::from_le_bytes(d.try_into().unwrap())))
                && rec.first(&NAME).and_then(|d| d.get(..4)).and_then(|d| source.read(u32::from_le_bytes(d.try_into().unwrap()))).is_some_and(|base| base.sig == STAT);
            (weather_fx || rec.flags & LOD_RESPECTS_ENABLE_STATE != 0 || xalg & (XALG_NEVER_VISIBLE_DISTANT | XALG_VISIBLE_DISTANT) != 0)
                .then_some((raw, xalg, weather_fx))
        }).collect())
    }

    pub fn target_locals(&self, mappings: impl Iterator<Item = (u32, u32)>) -> FxHashSet<u32> {
        let source: FxHashSet<_> = self.0.iter().map(|&(raw, _, _)| raw).collect();
        let mut targets = source.clone();
        targets.extend(mappings.filter(|(from, _)| source.contains(from)).map(|(_, to)| to & 0x00FF_FFFF));
        targets
    }
}

impl RuleSet for SourceFlags {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(source) = world.source.clone() else { return report };
        let own_index = world.target.own_index();
        if own_index > u32::from(u8::MAX) {
            return report;
        }
        let source_plugin = world.intern(&source.name);
        let mut edits: FxHashMap<u32, Rec> = FxHashMap::default();
        let mut order = Vec::new();
        for &(local, xalg, weather_fx) in &self.0 {
            let target_raw = match world.map_source(FormKey { plugin: source_plugin, local }).and_then(|t| world.target_raw(t)) {
                Some(t) if t >> 24 == own_index => t,
                Some(_) => continue,
                None => (own_index << 24) | local,
            };
            let current = match edits.get(&target_raw) {
                Some(rec) => rec.clone(),
                None => match world.target_record(target_raw) {
                    Some(rec) => rec,
                    None => continue,
                },
            };
            if current.sig != REFR {
                continue;
            }
            let flags = if weather_fx { hide_weather_fx(current.flags) } else { normalize(current.flags, xalg) };
            if flags == current.flags {
                continue;
            }
            if !edits.contains_key(&target_raw) {
                order.push(target_raw);
            }
            edits.insert(target_raw, Rec { flags, ..current });
            report.changed(FACTORY.name, 1);
        }
        world.commit(order.into_iter().filter_map(|raw| edits.remove(&raw)).collect());
        report
    }
}

/// Every `XALG` of the record OR-ed together, each read as up to 8 little-endian bytes.
fn xalg_flags(rec: &Rec) -> u64 {
    rec.subs.iter().filter(|s| s.sig == XALG).fold(0, |flags, s| {
        let mut bytes = [0u8; 8];
        let len = s.data.len().min(8);
        bytes[..len].copy_from_slice(&s.data[..len]);
        flags | u64::from_le_bytes(bytes)
    })
}

fn normalize(mut flags: u32, xalg: u64) -> u32 {
    if xalg & XALG_NEVER_VISIBLE_DISTANT != 0 {
        flags &= !VISIBLE_WHEN_DISTANT;
    } else if xalg & XALG_VISIBLE_DISTANT != 0 {
        flags |= VISIBLE_WHEN_DISTANT;
    }
    if flags & (VISIBLE_WHEN_DISTANT | IS_FULL_LOD) == 0 {
        flags &= !LOD_RESPECTS_ENABLE_STATE;
    }
    flags
}

fn hide_weather_fx(flags: u32) -> u32 {
    (flags | INITIALLY_DISABLED) & !(VISIBLE_WHEN_DISTANT | IS_FULL_LOD | LOD_RESPECTS_ENABLE_STATE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xalg_bits_drive_the_header_flags() {
        assert_eq!(normalize(0x0000_0500, 0x0000_2000), 0x0000_0400);
        assert_eq!(normalize(0x0000_0100, 0x0000_2200), 0x0000_8100);
        assert_eq!(normalize(0x0000_8100, 0x0000_0008), 0x0000_0000);
        assert_eq!(normalize(0x0001_0100, 0), 0x0001_0100);
    }
}
