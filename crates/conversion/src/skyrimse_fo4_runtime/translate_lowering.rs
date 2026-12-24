//! The creature-dependency planner's question to the translator: does the Skyrim translate stage lower this source
//! record or refuse it? The answers come from `conv_rules_skyrim` and `conv_translate` on the raw source record, so the
//! planner admits exactly what the stage writes.

use conv_core::error::ConversionError;
use std::sync::Arc;

use conv_core::plugin::Plugin;
use conv_translate::default::Decoder;
use conv_translate::driver::Cand;
use conv_translate::world::{RunConfig, World};

use conv_legacy_model::ids::FormKey;
use conv_legacy_model::sym::StringInterner;

pub(crate) struct TranslateLowering {
    world: World,
    decoder: Decoder,
}

impl TranslateLowering {
    /// Over the run's source plugin (`handle`).
    pub(crate) fn for_handle(handle: u64) -> Result<Self, ConversionError> {
        let (name, bytes) = regen_taps::write::encode_handle(handle).map_err(ConversionError::external)?;
        Self::new(Plugin::from_bytes(name, bytes).map_err(ConversionError::external)?)
    }

    pub(crate) fn new(source: Plugin) -> Result<Self, ConversionError> {
        // Only the source and the schemas matter to these checks (no masters, strings or output).
        let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "TranslateLowering.esp".into(), target_localized: true };
        let world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), Vec::new())?;
        let decoder = Decoder::new(&world);
        Ok(TranslateLowering { world, decoder })
    }

    fn cand(&self, key: FormKey, interner: &StringInterner) -> Option<Cand> {
        let plugin = interner.resolve(key.plugin)?;
        let source = &self.world.source;
        let index = source.masters.iter().position(|m| m.eq_ignore_ascii_case(plugin)).or_else(|| source.name.eq_ignore_ascii_case(plugin).then_some(source.masters.len()))?;
        let raw = ((index as u32) << 24) | key.local;
        let rec = source.read(raw)?;
        let d = self.decoder.decode(&self.world, &rec);
        Some(Cand::new(self.world.source_key(raw)?, d.trec, d.kinds))
    }

    /// `Err`: the stage's magic lowering refuses the SPEL/MGEF/SCRL (or the record is not in the source plugin).
    pub(crate) fn magic(&self, key: FormKey, interner: &StringInterner) -> Result<(), ConversionError> {
        let mut c = self.cand(key, interner).ok_or(ConversionError::InvalidData("not in the source plugin".into()))?;
        conv_rules_skyrim::translate::magic::lower_magic_record_for_fo4(&self.world, &mut c)
    }

    /// `Err`: the stage's FO4 target projection blocks the record (after the pair's IMAD widening).
    pub(crate) fn projection(&self, key: FormKey, interner: &StringInterner) -> Result<(), ConversionError> {
        let mut c = self.cand(key, interner).ok_or(ConversionError::InvalidData("not in the source plugin".into()))?;
        conv_rules_skyrim::translate::widen_imad(&self.world, &mut c);
        (conv_translate::maps::projection::complete(&self.world, "skyrimse", &mut c).map_err(ConversionError::from)).map_err(ConversionError::external)
    }
}

#[cfg(test)]
mod tests {
    use conv_core::plugin::{Rec, Sub};

    use super::*;

    fn rec(sig: &[u8; 4], local: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id: local, flags: 0, version_control: 0, form_version: 44, version2: 0, subs }
    }

    #[test]
    fn answers_what_the_stage_refuses() {
        let edid = || Sub { sig: *b"EDID", data: b"Test\0".to_vec() };
        let recs = [
            // The pair's IMAD widening takes Skyrim's 244-byte DNAM.
            rec(b"IMAD", 0x800, vec![edid(), Sub { sig: *b"DNAM", data: vec![0; 244] }]),
            rec(b"HAZD", 0x801, vec![edid()]),
        ];
        let lowering = TranslateLowering::new(Plugin::from_records("Skyrim.esm", &[], &recs).unwrap()).unwrap();
        let interner = StringInterner::new();
        let key = |local| FormKey { local, plugin: interner.intern("Skyrim.esm") };
        assert_eq!((lowering.projection(key(0x800), &interner)).unwrap(), ());
        assert_eq!((lowering.projection(key(0x801), &interner)).unwrap_err().to_string(), "skyrim_hazd_missing_data".to_string());
        assert!(lowering.projection(key(0x802), &interner).is_err(), "a record outside the source");
        assert_eq!((lowering.magic(key(0x800), &interner)).unwrap(), (), "not a magic record: nothing to lower");
    }
}
