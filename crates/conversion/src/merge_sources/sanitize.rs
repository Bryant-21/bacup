use std::collections::{BTreeMap, HashSet};

use bytes::Bytes;
use esp_authoring_core::plugin_runtime::ParsedItem;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SanitizationStats {
    pub occurrences: u64,
    pub by_context: BTreeMap<String, u64>,
    pub by_action: BTreeMap<String, u64>,
}

/// Removes CELL `XCLR` entries naming a record that is not a REGN, which the engine skips and FO4 tooling reports.
pub(crate) fn drop_non_region_cell_regions(items: &mut [ParsedItem], regions: &HashSet<u32>, stats: &mut SanitizationStats) {
    fn walk(items: &mut [ParsedItem], regions: &HashSet<u32>) -> u64 {
        let mut removed = 0;
        for item in items {
            match item {
                ParsedItem::Group(group) => removed += walk(&mut group.children, regions),
                ParsedItem::Record(record) if record.signature.as_str() == "CELL" => {
                    let before = removed;
                    record.subrecords.retain_mut(|subrecord| {
                        if subrecord.signature.as_str() != "XCLR" || subrecord.data.len() % 4 != 0 {
                            return true;
                        }
                        let kept: Vec<u8> = subrecord
                            .data
                            .chunks_exact(4)
                            .filter(|chunk| regions.contains(&u32::from_le_bytes((*chunk).try_into().unwrap())))
                            .flatten()
                            .copied()
                            .collect();
                        removed += ((subrecord.data.len() - kept.len()) / 4) as u64;
                        subrecord.data = Bytes::from(kept);
                        !subrecord.data.is_empty()
                    });
                    if removed != before {
                        record.raw_payload = None;
                    }
                }
                ParsedItem::Record(_) => {}
            }
        }
        removed
    }
    let removed = walk(items, regions);
    stats.note("CELL.XCLR", "remove_non_region", removed);
}

impl SanitizationStats {
    fn note(&mut self, context: &str, action: &str, occurrences: u64) {
        if occurrences == 0 {
            return;
        }
        self.occurrences += occurrences;
        *self.by_context.entry(context.to_string()).or_default() += occurrences;
        *self.by_action.entry(action.to_string()).or_default() += occurrences;
    }
}

#[cfg(test)]
mod tests {
    use esp_authoring_core::plugin_runtime::{ParsedRecord, ParsedSubrecord};

    use super::*;
    use crate::merge_sources::test_util::rec;

    fn subrecord(signature: &str, data: Vec<u8>) -> ParsedSubrecord {
        ParsedSubrecord {
            signature: signature.into(),
            data: Bytes::from(data),
            semantic_type: None,
        }
    }

    fn first_record(items: &[ParsedItem], form_id: u32) -> Option<&ParsedRecord> {
        items.iter().find_map(|item| match item {
            ParsedItem::Record(record) if record.form_id == form_id => Some(record),
            ParsedItem::Group(group) => first_record(&group.children, form_id),
            ParsedItem::Record(_) => None,
        })
    }

    #[test]
    fn cell_regions_keep_only_regn_entries() {
        let mut mixed = rec("CELL", 0x9000, "Mixed");
        mixed.subrecords.push(subrecord("XCLR", [0xA000_u32, 0x6D4AB].iter().flat_map(|v| v.to_le_bytes()).collect()));
        let mut only_refr = rec("CELL", 0x9001, "OnlyRefr");
        only_refr.subrecords.push(subrecord("XCLR", 0x6D4AB_u32.to_le_bytes().to_vec()));
        let mut items = vec![ParsedItem::Record(mixed), ParsedItem::Record(only_refr)];
        let mut stats = SanitizationStats::default();

        drop_non_region_cell_regions(&mut items, &HashSet::from([0xA000]), &mut stats);

        let xclr = |id| first_record(&items, id).unwrap().subrecords.iter().find(|s| s.signature.as_str() == "XCLR").map(|s| s.data.to_vec());
        assert_eq!(xclr(0x9000), Some(0xA000_u32.to_le_bytes().to_vec()));
        assert_eq!(xclr(0x9001), None);
        assert_eq!(stats.by_action["remove_non_region"], 2);
    }
}
