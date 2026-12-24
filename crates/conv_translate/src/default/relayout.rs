//! Source→FO4 `struct:` byte relayout. For a subrecord whose FormID-field offsets differ between the source
//! layout (at the record's form version) and the FO4 layout (form version 131), every shared field is copied
//! by field id into a FO4-sized buffer; target-only fields stay zero, source-only fields go. FO76 sources take
//! every divergent struct; FNV/FO3 sources only BPTD `BPND`, with three value maps.

use std::sync::Arc;

use esp_authoring_core::plugin_runtime::{compiled_schema_for_game_str, CompiledSchema, StructFieldInfo};
use rustc_hash::FxHashMap;

pub const FO4_TARGET_FORM_VERSION: u16 = 131;

pub struct Relayout {
    source: Arc<CompiledSchema>,
    target: Arc<CompiledSchema>,
    legacy_bptd_only: bool,
}

impl Relayout {
    pub fn for_pair(source_game: &str, target_game: &str) -> Option<Self> {
        let legacy_bptd_only = matches!(source_game, "fnv" | "fo3");
        if target_game != "fo4" || !(source_game == "fo76" || legacy_bptd_only) {
            return None;
        }
        Some(Relayout {
            source: compiled_schema_for_game_str(source_game).ok()?,
            target: compiled_schema_for_game_str(target_game).ok()?,
            legacy_bptd_only,
        })
    }

    pub fn legacy_bptd(source_game: &str, target_game: &str) -> Option<Self> {
        Some(Relayout {
            source: compiled_schema_for_game_str(source_game).ok()?,
            target: compiled_schema_for_game_str(target_game).ok()?,
            legacy_bptd_only: true,
        })
    }

    pub fn target_field(&self, rec: &str, sub: &str, field: &str) -> Option<(usize, usize)> {
        self.target.struct_field_layout_versioned(rec, sub, Some(FO4_TARGET_FORM_VERSION)).iter().find(|f| f.field_id == field).map(|f| (f.offset, f.width))
    }

    /// The relaid bytes, or `None` when no relayout is needed or possible (same FormID offsets, a
    /// missing layout, or bytes that are not exactly one source row); the caller keeps the bytes.
    pub fn apply(&self, rec: &str, sub: &str, data: &[u8], source_form_version: u16) -> Option<Vec<u8>> {
        self.apply_at(rec, sub, data, Some(source_form_version))
    }

    pub fn apply_at(&self, rec: &str, sub: &str, data: &[u8], source_form_version: Option<u16>) -> Option<Vec<u8>> {
        let legacy_bptd = self.legacy_bptd_only && rec == "BPTD" && sub == "BPND";
        if self.legacy_bptd_only && !legacy_bptd {
            return None;
        }
        let source = self.source.struct_field_layout_versioned(rec, sub, source_form_version);
        let target = self.target.struct_field_layout_versioned(rec, sub, Some(FO4_TARGET_FORM_VERSION));
        if source.is_empty() || target.is_empty() || fk_offsets(&source) == fk_offsets(&target) {
            return None;
        }
        let (source_span, target_span) = (span(&source), span(&target));
        if source_span == 0 || target_span == 0 || data.len() != source_span {
            return None;
        }
        let mut by_id: FxHashMap<&str, (usize, usize)> = FxHashMap::default();
        for f in &source {
            by_id.entry(f.field_id).or_insert((f.offset, f.width));
        }
        let mut out = vec![0u8; target_span];
        for t in &target {
            let id = if legacy_bptd && t.field_id == "explodable_limb_replacement_scale" {
                "limb_replacement_scale"
            } else {
                source_field_for(rec, sub, t.field_id)
            };
            let Some(&(off, width)) = by_id.get(id) else { continue };
            if legacy_bptd {
                let byte = data[off];
                match t.field_id {
                    // Legacy condition values 25..31 are the AVIF run Fallout4.esm:00036C..000372.
                    "actor_value" if width == 1 && t.width == 4 => {
                        let raw = if (25..=31).contains(&byte) { 0x036C + u32::from(byte - 25) } else { 0 };
                        out[t.offset..t.offset + 4].copy_from_slice(&raw.to_le_bytes());
                        continue;
                    }
                    // Other legacy bits are IK/to-hit flags that collide with FO4 meanings. A severable legacy row also gets
                    // FO4 0x10 (segment dismember): the converted body has segments and 100/101 meat caps but no cut
                    // offsets, so without it BGSDismembermentManager::DoCut finds no valid cut and nothing is severed.
                    "flags" if width == 1 && t.width == 1 => {
                        out[t.offset] = byte & 0x49 | if byte & 0x01 != 0 { 0x10 } else { 0 };
                        continue;
                    }
                    // FO4 inserted Eye, LookAt and Fly Grab before legacy Head2.
                    "part_type" if width == 1 && t.width == 1 => {
                        out[t.offset] = match byte {
                            0..=1 => byte,
                            2..=14 => byte + 3,
                            _ => 0,
                        };
                        continue;
                    }
                    _ => {}
                }
            }
            let width = width.min(t.width);
            if off + width > data.len() || t.offset + width > out.len() {
                continue;
            }
            out[t.offset..t.offset + width].copy_from_slice(&data[off..off + width]);
        }
        Some(out)
    }
}

fn source_field_for<'a>(rec: &str, sub: &str, target: &'a str) -> &'a str {
    match (rec, sub, target) {
        ("EXPL", "DATA", "flags") => "flags1",
        ("QUST", "QSTA", "flags") => "target_flags",
        ("RACE", "DATA", "unknown_float1") => "unknown_float4",
        ("RACE", "DATA", "unknown_float2") => "unknown_float5",
        ("RACE", "DATA", "unknown_float3") => "unknown_float6",
        _ => target,
    }
}

fn fk_offsets(layout: &[StructFieldInfo<'_>]) -> Vec<(usize, usize)> {
    layout.iter().filter(|f| f.width == 4 && !f.formlink_targets.is_empty()).map(|f| (f.offset, f.width)).collect()
}

fn span(layout: &[StructFieldInfo<'_>]) -> usize {
    layout.iter().map(|f| f.offset + f.width).max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fo76() -> Relayout {
        Relayout::for_pair("fo76", "fo4").unwrap()
    }

    fn offset(schema: &CompiledSchema, rec: &str, sub: &str, fv: u16, field: &str) -> usize {
        schema.struct_field_layout_versioned(rec, sub, Some(fv)).iter().find(|f| f.field_id == field).unwrap().offset
    }

    #[test]
    fn moves_race_gore_formids_and_aliases() {
        let r = fo76();
        let mut src = vec![0u8; 216];
        src[offset(&r.source, "RACE", "DATA", 208, "severable_explosion")..][..4].copy_from_slice(&0xAABB_CCDDu32.to_le_bytes());
        src[offset(&r.source, "RACE", "DATA", 208, "unknown_float4")..][..4].copy_from_slice(&100f32.to_le_bytes());
        let out = r.apply("RACE", "DATA", &src, 208).unwrap();
        assert_eq!(out.len(), 200);
        assert_eq!(out[offset(&r.target, "RACE", "DATA", 131, "severable_explosion")..][..4], 0xAABB_CCDDu32.to_le_bytes());
        assert_eq!(out[offset(&r.target, "RACE", "DATA", 131, "unknown_float1")..][..4], 100f32.to_le_bytes());
    }

    #[test]
    fn expl_flags1_feeds_fo4_flags_and_equal_layouts_pass() {
        let r = fo76();
        let span = span(&r.source.struct_field_layout_versioned("EXPL", "DATA", Some(208)));
        let mut src = vec![0u8; span];
        src[offset(&r.source, "EXPL", "DATA", 208, "flags1")..][..4].copy_from_slice(&0xA5A5_5A5Au32.to_le_bytes());
        let out = r.apply("EXPL", "DATA", &src, 208).unwrap();
        assert_eq!(out[offset(&r.target, "EXPL", "DATA", 131, "flags")..][..4], 0xA5A5_5A5Au32.to_le_bytes());
        // FO76 ATKD keeps FO4's FormID offsets: no relayout.
        assert!(r.apply("RACE", "ATKD", &[0; 48], 208).is_none());
    }

    #[test]
    fn legacy_severable_rows_take_the_fo4_segment_dismember_flag() {
        let r = Relayout::for_pair("fnv", "fo4").unwrap();
        let flags = |legacy: u8| {
            let mut src = vec![0u8; 84];
            src[offset(&r.source, "BPTD", "BPND", 15, "flags")] = legacy;
            let out = r.apply("BPTD", "BPND", &src, 15).expect("BPND relaid");
            out[offset(&r.target, "BPTD", "BPND", 131, "flags")]
        };
        // Severable | IK | Explodable | IK head -> Severable | Explodable | segment dismember.
        assert_eq!(flags(0x01 | 0x02 | 0x08 | 0x10), 0x01 | 0x08 | 0x10);
        assert_eq!(flags(0x08), 0x08);
    }
}
