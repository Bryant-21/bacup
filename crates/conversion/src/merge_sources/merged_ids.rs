//! Output ids of merged DLC records. Conversion keeps source ids, so these ids must never move or collide between runs.
//! A record in the base plugin's namespace keeps its object id below the band start. Every other record lives in a block of
//! [`BLOCK`] ids that the shipped, append-only registry pins by source identity (`plugin:block start`, `dawnguard.esm:001000`);
//! a block the registry lacks takes its DLC slot, else the next free band block, so a missing DLC moves nobody and a base plugin
//! that grows into the band stops the run. Every merge writes [`NEXT_REGISTRY_FILE`]: the shipped registry plus the blocks it lacked.

use std::sync::Arc;

use conv_core::converter_ids::{CEILING, ConverterIds, ConverterKey, Registry};
use rustc_hash::{FxHashMap, FxHashSet};

use super::MergeError;

/// Object ids one registry entry covers. A Starfield small master's whole id space (12 bits) is one block.
pub(crate) const BLOCK: u32 = 0x1000;
/// Width of one DLC id slot (`MergeOptions::dlc_id_slots`).
pub(crate) const SLOT_SPAN: u32 = 0x10_0000;
pub const NEXT_REGISTRY_FILE: &str = "merged_ids.next.tsv";
const DEFAULT_BAND_START: u32 = 0x50_0000;
const REGISTRY_HEADER: &str = "# BACUP merged-source FormID registry (conversion::merge_sources::merged_ids). Append-only: never edit, reorder or remove a line.\n# block output id<TAB>merged plugin<TAB>source plugin:block start, or alias<TAB>old key<TAB>new key when a source plugin is renamed.\n";

/// (merged plugin, band start, shipped registry). Each band starts above the base plugin's highest own id with room to grow,
/// and the band plus the converter window share what is left below 0xFFFFFF.
const SHIPPED: [(&str, u32, &str); 5] = [
    ("FalloutNV.esm", 0x50_0000, include_str!("merged_ids/FalloutNV.esm.tsv")),
    ("Fallout3.esm", 0x50_0000, include_str!("merged_ids/Fallout3.esm.tsv")),
    ("Skyrim.esm", 0x40_0000, include_str!("merged_ids/Skyrim.esm.tsv")),
    ("Fallout4_SF.esm", 0x40_0000, include_str!("merged_ids/Fallout4_SF.esm.tsv")),
    ("Starfield.esm", 0x60_0000, include_str!("merged_ids/Starfield.esm.tsv")),
];

/// The registry text BACUP ships for `merged_plugin` (ASCII case-insensitive); the header alone for any other plugin.
pub fn shipped_registry_text(merged_plugin: &str) -> &'static str {
    shipped(merged_plugin).1
}

fn shipped(merged_plugin: &str) -> (u32, &'static str) {
    SHIPPED
        .iter()
        .find(|(name, ..)| name.eq_ignore_ascii_case(merged_plugin))
        .map_or((DEFAULT_BAND_START, REGISTRY_HEADER), |&(_, band_start, text)| (band_start, text))
}

pub(crate) struct MergedIds {
    plugin: String,
    band_start: u32,
    /// Lowercased plugin name → slot base.
    slots: Vec<(String, u32)>,
    ids: ConverterIds,
    /// Block ids the registry holds, retired ones included.
    registry_blocks: FxHashSet<u32>,
    /// Block ids this run took.
    claimed: FxHashSet<u32>,
    cursor: u32,
    /// Lowercased source plugin → block start → block output id: a record whose block is known builds no key.
    blocks: FxHashMap<String, FxHashMap<u32, u32>>,
}

impl MergedIds {
    pub(crate) fn shipped(merged_plugin: &str, dlc_id_slots: &[(String, u32)]) -> Result<Self, MergeError> {
        let (band_start, text) = shipped(merged_plugin);
        Self::new(merged_plugin, band_start, text, dlc_id_slots)
    }

    pub(crate) fn new(
        merged_plugin: &str,
        band_start: u32,
        registry_text: &str,
        dlc_id_slots: &[(String, u32)],
    ) -> Result<Self, MergeError> {
        let error = |message: String| MergeError::MergedIds(format!("{merged_plugin} registry: {message}"));
        let registry = Registry::parse(registry_text).map_err(error)?;
        if let Some(entry) = registry.entries().iter().find(|entry| entry.object_id % BLOCK != 0 || entry.object_id < band_start) {
            return Err(error(format!("{:06X} of {} is not a block of the band from {band_start:06X}", entry.object_id, entry.key)));
        }
        Ok(MergedIds {
            plugin: merged_plugin.to_owned(),
            band_start,
            slots: dlc_id_slots.iter().map(|(name, slot)| (name.to_ascii_lowercase(), *slot)).collect(),
            registry_blocks: registry.entries().iter().map(|entry| entry.object_id).collect(),
            ids: ConverterIds::new(Arc::new(registry)),
            claimed: FxHashSet::default(),
            cursor: band_start,
            blocks: FxHashMap::default(),
        })
    }

    /// Base-namespace records keep their object ids below this.
    pub(crate) fn band_start(&self) -> u32 {
        self.band_start
    }

    /// The slot base of `plugin` (ASCII case-insensitive).
    pub(crate) fn slot(&self, plugin: &str) -> Option<u32> {
        self.slots.iter().find(|(name, _)| name.eq_ignore_ascii_case(plugin)).map(|&(_, slot)| slot)
    }

    /// The output id of `object_id` in the source plugin `namespace` (lowercased).
    pub(crate) fn output_id(&mut self, namespace: &str, object_id: u32) -> Result<u32, MergeError> {
        let block = object_id & !(BLOCK - 1);
        let offset = object_id & (BLOCK - 1);
        if let Some(start) = self.blocks.get(namespace).and_then(|blocks| blocks.get(&block)) {
            return Ok(start | offset);
        }
        let slot = self.slot(namespace).filter(|_| block < SLOT_SPAN);
        let Self { plugin, slots, ids, registry_blocks, claimed, cursor, blocks, .. } = self;
        let free = |id: u32| !registry_blocks.contains(&id) && !claimed.contains(&id);
        let fresh = || {
            if let Some(id) = slot.map(|slot| slot | block).filter(|&id| free(id)) {
                return Some(id);
            }
            while *cursor <= CEILING - (BLOCK - 1) {
                let id = *cursor;
                *cursor += BLOCK;
                if free(id) && !slots.iter().any(|&(_, slot)| (slot..slot + SLOT_SPAN).contains(&id)) {
                    return Some(id);
                }
            }
            None
        };
        let start = ids
            .resolve(&ConverterKey::of_form(namespace, block), plugin, |id| claimed.contains(&id), fresh)
            .map_err(|error| MergeError::MergedIds(format!("{plugin}: {error}")))?;
        claimed.insert(start);
        blocks.entry(namespace.to_owned()).or_default().insert(block, start);
        Ok(start | offset)
    }

    /// What the next release ships: the shipped registry unchanged, then the blocks it lacked, in allocation order.
    pub(crate) fn next_registry_text(&self) -> String {
        self.ids.next_registry_text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots() -> Vec<(String, u32)> {
        vec![("DLCA.esm".to_string(), 0x50_0000), ("DLCB.esm".to_string(), 0x60_0000)]
    }

    #[test]
    fn shipped_registries_parse_and_name_their_band() {
        for (plugin, band_start, _) in SHIPPED {
            let ids = MergedIds::shipped(plugin, &[]).unwrap_or_else(|error| panic!("{plugin}: {error}"));
            assert_eq!(ids.band_start(), band_start);
        }
        assert_eq!(MergedIds::shipped("Mod.esm", &[]).unwrap().band_start(), DEFAULT_BAND_START);
    }

    #[test]
    fn slotted_blocks_take_their_slot_and_the_rest_skip_every_slot() {
        let mut ids = MergedIds::new("Merged.esm", 0x50_0000, REGISTRY_HEADER, &slots()).unwrap();
        assert_eq!(ids.output_id("dlca.esm", 0x0802).unwrap(), 0x50_0802);
        assert_eq!(ids.output_id("dlca.esm", 0x10_0005).unwrap(), 0x70_0005, "past the slot span: the band, above both slots");
        assert_eq!(ids.output_id("other.esm", 0x0001).unwrap(), 0x70_1001);
        assert_eq!(ids.output_id("dlcb.esm", 0x1234).unwrap(), 0x60_1234, "an absent-so-far slot is never taken");
        assert_eq!(ids.output_id("dlca.esm", 0x0FFF).unwrap(), 0x50_0FFF, "one block, one lookup");
    }

    #[test]
    fn registry_round_trip_pins_shipped_blocks_and_appends_new_ones() {
        let mut first = MergedIds::new("Merged.esm", 0x40_0000, REGISTRY_HEADER, &[]).unwrap();
        first.output_id("dlca.esm", 0x0800).unwrap();
        first.output_id("dlcb.esm", 0x2001).unwrap();
        let shipped = first.next_registry_text();
        assert!(shipped.starts_with(REGISTRY_HEADER));
        assert!(shipped.ends_with("400000\tMerged.esm\tdlca.esm:000000\n401000\tMerged.esm\tdlcb.esm:002000\n"), "{shipped}");

        // DLCA is missing this time and DLCB grew a block: DLCB keeps its id, DLCA's block stays reserved.
        let mut second = MergedIds::new("Merged.esm", 0x40_0000, &shipped, &[]).unwrap();
        assert_eq!(second.output_id("dlcb.esm", 0x2001).unwrap(), 0x40_1001);
        assert_eq!(second.output_id("dlcb.esm", 0x5000).unwrap(), 0x40_2000);
        let next = second.next_registry_text();
        assert_eq!(next, format!("{shipped}402000\tMerged.esm\tdlcb.esm:005000\n"), "the shipped text stays a prefix");
    }

    #[test]
    fn a_renamed_plugin_keeps_its_blocks_through_an_alias() {
        let text = format!("{REGISTRY_HEADER}400000\tMerged.esm\told.esm:000000\nalias\told.esm:000000\tnew.esm:000000\n");
        let mut ids = MergedIds::new("Merged.esm", 0x40_0000, &text, &[]).unwrap();
        assert_eq!(ids.output_id("new.esm", 0x0812).unwrap(), 0x40_0812);
        assert_eq!(ids.output_id("other.esm", 0x0001).unwrap(), 0x40_1001, "the old key's block stays taken");
    }

    #[test]
    fn a_registry_block_outside_the_band_is_refused() {
        let below = format!("{REGISTRY_HEADER}300000\tMerged.esm\tdlca.esm:000000\n");
        assert!(MergedIds::new("Merged.esm", 0x40_0000, &below, &[]).is_err());
        let unaligned = format!("{REGISTRY_HEADER}400800\tMerged.esm\tdlca.esm:000000\n");
        assert!(MergedIds::new("Merged.esm", 0x40_0000, &unaligned, &[]).is_err());
    }
}
