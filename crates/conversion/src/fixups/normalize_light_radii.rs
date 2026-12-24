//! Fixup: Starfield light radii for `LIGH` bases and placed `REFR` overrides that scale them (the FO76 pass is `conv_world::light_radii`).
//!
//! ```text
//! radius = clamp(min(256 * sqrt(lumens / 1000), source_radius), 1, 2048)
//! XRDS   = clamp(new_base_radius * (source_radius + delta) / source_radius, 1, 2048)
//!          - new_base_radius
//! ```
//!
//! Lumens are then cleared (FO4 reads that slot as an item Value). A non-positive effective radius (base + `XRDS`) corrupts the cell's
//! spatial partition, so it is clamped to [1, 2048]. Every base is read before any is rewritten, so overrides use pre-rewrite values.

use rustc_hash::FxHashMap;

use conv_world::light_model::placed_xrds;
use crate::fixups::{Fixup, FixupConfig, FixupError, FixupReport};
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode};
use crate::session::PluginSession;

/// FO4 `LIGH.DATA` byte offsets: radius is a `u32` at +4; +56 is FO4's item `Value`, which carries the source lumens.
const FO4_LIGH_DATA_RADIUS_OFFSET: usize = 4;
const FO76_LIGH_DATA_LUMENS_OFFSET: usize = 56;

/// Illuminance-threshold anchor: a Starfield light of `REFERENCE_LUMENS` converts to `RADIUS_AT_REFERENCE_LUMENS`, which matches `Fallout4.esm`'s modal light radius.
const REFERENCE_LUMENS: f32 = 1000.0;
const RADIUS_AT_REFERENCE_LUMENS: f32 = 256.0;

/// A non-positive radius is a degenerate bounding volume, so results are floored at 1; 2048 matches the translator hook's synthetic ceiling.
const MIN_RADIUS: f32 = 1.0;
const MAX_RADIUS: f32 = 2048.0;

#[derive(Clone, Copy)]
struct BaseLight {
    /// Radius as the translator hook left it: the source's authored cull distance.
    fo76_radius: u32,
    fo4_radius: u32,
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes
        .get(offset..offset + 4)
        .map(|slice| u32::from_le_bytes(slice.try_into().unwrap()))
}

fn read_f32(bytes: &[u8], offset: usize) -> Option<f32> {
    bytes
        .get(offset..offset + 4)
        .map(|slice| f32::from_le_bytes(slice.try_into().unwrap()))
}

/// Capped by the light's authored cull distance. A light with no lumens keeps the authored radius.
fn fo4_radius_from_lumens(lumens: u32, fo76_radius: u32) -> u32 {
    if lumens == 0 {
        return fo76_radius.clamp(MIN_RADIUS as u32, MAX_RADIUS as u32);
    }
    let scaled = RADIUS_AT_REFERENCE_LUMENS * (lumens as f32 / REFERENCE_LUMENS).sqrt();
    let capped = if fo76_radius > 0 {
        scaled.min(fo76_radius as f32)
    } else {
        scaled
    };
    // `as u32` saturates and maps NaN to 0; the clamp then lifts it to the floor.
    (capped.round() as u32).clamp(MIN_RADIUS as u32, MAX_RADIUS as u32)
}

/// Effective FO4 radius of a placed Starfield light: the rederived base radius scaled by the instance's relative reach. `XRDS` is this less `fo4_radius`.
fn placed_radius_from_delta(base: BaseLight, delta: f32) -> f32 {
    if base.fo76_radius == 0 {
        return (base.fo4_radius as f32).clamp(MIN_RADIUS, MAX_RADIUS);
    }
    let relative = (base.fo76_radius as f32 + delta) / base.fo76_radius as f32;
    (base.fo4_radius as f32 * relative).clamp(MIN_RADIUS, MAX_RADIUS)
}

pub fn normalize_light_radii(
    session: &mut PluginSession,
    mapper: &mut FormKeyMapper,
    _config: &FixupConfig,
) -> Result<FixupReport, FixupError> {
    normalize_light_radii_with_candidates(session, mapper, None)
}

/// Like FO76, Starfield lights are lumen-based with additive `XRDS` deltas, but its whole-plugin pair never reaches `repair_placed_child_refs` (where the FO76 pass runs).
pub struct NormalizeStarfieldLightRadiiFixup;

impl Fixup for NormalizeStarfieldLightRadiiFixup {
    fn name(&self) -> &'static str {
        "normalize_starfield_light_radii"
    }

    fn uses_session(&self) -> bool {
        true
    }

    fn applies_to_session(&self, session: &PluginSession, _config: &FixupConfig) -> bool {
        session
            .source_slot_opt()
            .and_then(|slot| slot.parsed.game.as_deref())
            == Some("starfield")
            && session.target_slot().parsed.game.as_deref() == Some("fo4")
    }

    fn run_with_session(
        &self,
        session: &mut PluginSession,
        mapper: &mut FormKeyMapper,
        config: &FixupConfig,
    ) -> Result<FixupReport, FixupError> {
        normalize_light_radii(session, mapper, config)
    }
}

fn normalize_light_radii_with_candidates(
    session: &mut PluginSession,
    mapper: &mut FormKeyMapper,
    refr_candidates: Option<&[FormKey]>,
) -> Result<FixupReport, FixupError> {
    let mut report = FixupReport::empty();
    let interner = mapper.interner;

    let present = session
        .target_signatures()
        .map_err(|e| FixupError::HandleError(e.to_string()))?;
    if !present.iter().any(|s| s.as_str() == "LIGH") {
        return Ok(report);
    }
    let has_refr = present.iter().any(|s| s.as_str() == "REFR");

    let own_name = session.target_slot().parsed.plugin_name.clone();
    let own_sym = interner.intern(&own_name);
    let own_load_index = session.target_masters().len();

    let ligh_sig = SigCode::from_str("LIGH").map_err(|e| FixupError::SchemaError(e.to_string()))?;
    let refr_sig = SigCode::from_str("REFR").map_err(|e| FixupError::SchemaError(e.to_string()))?;

    // Snapshot every own base light before any radius is rewritten, so placed overrides see pre-rescale values in any iteration order.
    let ligh_keys: Vec<_> = session
        .form_keys_of_sig(ligh_sig, interner)
        .map_err(|e| FixupError::HandleError(e.to_string()))?
        .into_iter()
        .filter(|fk| fk.plugin == own_sym)
        .collect();

    let mut bases: FxHashMap<u32, BaseLight> = FxHashMap::default();
    for fk in &ligh_keys {
        let Some(data) = session
            .first_subrecord_bytes(fk, "DATA")
            .map_err(|e| FixupError::HandleError(e.to_string()))?
        else {
            continue;
        };
        let Some(fo76_radius) = read_u32(&data, FO4_LIGH_DATA_RADIUS_OFFSET) else {
            continue;
        };
        let lumens = read_u32(&data, FO76_LIGH_DATA_LUMENS_OFFSET).unwrap_or(0);
        bases.insert(
            fk.local & 0x00FF_FFFF,
            BaseLight {
                fo76_radius,
                fo4_radius: fo4_radius_from_lumens(lumens, fo76_radius),
            },
        );
    }
    if bases.is_empty() {
        return Ok(report);
    }

    if has_refr {
        let discovered_refr_fks;
        let refr_fks = if let Some(refr_candidates) = refr_candidates {
            refr_candidates
        } else {
            discovered_refr_fks = session
                .form_keys_of_sig(refr_sig, interner)
                .map_err(|e| FixupError::HandleError(e.to_string()))?;
            &discovered_refr_fks
        };
        for fk in refr_fks {
            let Some(name) = session
                .first_subrecord_bytes(fk, "NAME")
                .map_err(|e| FixupError::HandleError(e.to_string()))?
            else {
                continue;
            };
            let Some(base_raw) = read_u32(&name, 0) else {
                continue;
            };
            // Only own-plugin LIGH bases carry a source radius we can resolve.
            if (base_raw >> 24) as usize != own_load_index {
                continue;
            }
            let Some(&base) = bases.get(&(base_raw & 0x00FF_FFFF)) else {
                continue;
            };
            let Some(xrds) = session
                .first_subrecord_bytes(fk, "XRDS")
                .map_err(|e| FixupError::HandleError(e.to_string()))?
            else {
                continue;
            };
            if xrds.len() < 4 {
                continue;
            }
            let delta = f32::from_le_bytes(xrds[0..4].try_into().unwrap());
            let xrds = placed_xrds(base.fo4_radius, placed_radius_from_delta(base, delta));
            if patch_f32(session, fk, "XRDS", 0, delta, xrds)? {
                report.records_changed = report.records_changed.saturating_add(1);
            }
        }
    }

    for fk in &ligh_keys {
        let Some(&base) = bases.get(&(fk.local & 0x00FF_FFFF)) else {
            continue;
        };
        let changed = session
            .patch_subrecord_bytes(fk, "DATA", |buf| {
                let mut touched = false;
                if buf.len() >= FO4_LIGH_DATA_RADIUS_OFFSET + 4
                    && read_u32(buf, FO4_LIGH_DATA_RADIUS_OFFSET) == Some(base.fo76_radius)
                    && base.fo4_radius != base.fo76_radius
                {
                    buf[FO4_LIGH_DATA_RADIUS_OFFSET..FO4_LIGH_DATA_RADIUS_OFFSET + 4]
                        .copy_from_slice(&base.fo4_radius.to_le_bytes());
                    touched = true;
                }
                if buf.len() >= FO76_LIGH_DATA_LUMENS_OFFSET + 4
                    && read_u32(buf, FO76_LIGH_DATA_LUMENS_OFFSET) != Some(0)
                {
                    buf[FO76_LIGH_DATA_LUMENS_OFFSET..FO76_LIGH_DATA_LUMENS_OFFSET + 4]
                        .copy_from_slice(&0u32.to_le_bytes());
                    touched = true;
                }
                touched
            })
            .map_err(|e| FixupError::HandleError(e.to_string()))?;
        if changed {
            report.records_changed = report.records_changed.saturating_add(1);
        }
    }

    Ok(report)
}

/// Replaces the f32 at `offset` of `sig` with `new` only while it still holds `expected`. Returns whether it changed.
fn patch_f32(
    session: &mut PluginSession,
    fk: &FormKey,
    sig: &str,
    offset: usize,
    expected: f32,
    new: f32,
) -> Result<bool, FixupError> {
    if new.to_le_bytes() == expected.to_le_bytes() {
        return Ok(false);
    }
    session
        .patch_subrecord_bytes(fk, sig, |buf| {
            if read_f32(buf, offset).map(f32::to_le_bytes) != Some(expected.to_le_bytes()) {
                return false;
            }
            buf[offset..offset + 4].copy_from_slice(&new.to_le_bytes());
            true
        })
        .map_err(|e| FixupError::HandleError(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
    use conv_legacy_model::ids::SubrecordSig;
    use conv_legacy_model::record::{FieldEntry, FieldValue, Record, RecordFlags};
    use crate::session::open_session;
    use conv_legacy_model::sym::StringInterner;
    use esp_authoring_core::plugin_runtime::{
        plugin_handle_close_native, plugin_handle_new_native,
    };
    use smallvec::{SmallVec, smallvec};

    fn raw_field(sig: &str, bytes: Vec<u8>) -> FieldEntry {
        FieldEntry {
            sig: SubrecordSig::from_str(sig).unwrap(),
            value: FieldValue::Bytes(SmallVec::from_vec(bytes)),
        }
    }

    fn raw_record(
        sig: &str,
        local: u32,
        fields: Vec<FieldEntry>,
        interner: &StringInterner,
    ) -> Record {
        Record {
            sig: SigCode::from_str(sig).unwrap(),
            form_key: FormKey {
                local,
                plugin: interner.intern("Out.esm"),
            },
            eid: None,
            flags: RecordFlags::empty(),
            fields: fields.into_iter().collect(),
            warnings: smallvec![],
        }
    }

    fn light_fixture(interner: &StringInterner) -> u64 {
        let handle = plugin_handle_new_native("Out.esm", Some("fo4")).unwrap();
        let mut session = open_session(handle, None).unwrap();
        let schema = session.schema().unwrap();
        let mut data = vec![0u8; FO76_LIGH_DATA_LUMENS_OFFSET + 4];
        data[FO4_LIGH_DATA_RADIUS_OFFSET..FO4_LIGH_DATA_RADIUS_OFFSET + 4]
            .copy_from_slice(&1000u32.to_le_bytes());
        data[FO76_LIGH_DATA_LUMENS_OFFSET..FO76_LIGH_DATA_LUMENS_OFFSET + 4]
            .copy_from_slice(&4000u32.to_le_bytes());
        for record in [
            raw_record("LIGH", 0x100, vec![raw_field("DATA", data)], interner),
            raw_record(
                "REFR",
                0x200,
                vec![
                    raw_field("NAME", 0x0000_0100u32.to_le_bytes().to_vec()),
                    raw_field("XRDS", (-500.0f32).to_le_bytes().to_vec()),
                ],
                interner,
            ),
            raw_record(
                "REFR",
                0x201,
                vec![
                    raw_field("NAME", 0x0000_0100u32.to_le_bytes().to_vec()),
                    raw_field("XRDS", vec![1, 2]),
                ],
                interner,
            ),
            raw_record(
                "REFR",
                0x202,
                vec![raw_field("NAME", 0x0000_0100u32.to_le_bytes().to_vec())],
                interner,
            ),
        ] {
            session
                .add_record(record, schema.as_ref(), interner)
                .unwrap();
        }
        drop(session);
        handle
    }

    fn subrecord_f32(
        session: &mut PluginSession,
        local: u32,
        sig: &str,
        offset: usize,
        interner: &StringInterner,
    ) -> Option<f32> {
        let fk = FormKey {
            local,
            plugin: interner.intern("Out.esm"),
        };
        session
            .first_subrecord_bytes(&fk, sig)
            .unwrap()
            .and_then(|bytes| read_f32(&bytes, offset))
    }

    fn subrecord_u32(
        session: &mut PluginSession,
        local: u32,
        sig: &str,
        offset: usize,
        interner: &StringInterner,
    ) -> Option<u32> {
        let fk = FormKey {
            local,
            plugin: interner.intern("Out.esm"),
        };
        session
            .first_subrecord_bytes(&fk, sig)
            .unwrap()
            .and_then(|bytes| read_u32(&bytes, offset))
    }

    #[test]
    fn fo4_radius_from_lumens_calibration_caps_and_floors() {
        for (name, lumens, fo76_radius, expected) in [
            ("1000 lm calibration anchor", 1000, 4000, 256),
            ("4x lumens doubles reach", 4000, 8000, 512),
            ("quarter lumens halves reach", 250, 8000, 128),
            ("authored radius caps", 1000, 100, 100),
            ("no authored radius uses lumens alone", 2000, 0, 362),
            ("missing lumens keep authored radius", 0, 640, 640),
            ("floored", 1, 0, 8),
            ("no data", 0, 0, 1),
            ("capped", 10_000_000, 0, MAX_RADIUS as u32),
        ] {
            assert_eq!(
                fo4_radius_from_lumens(lumens, fo76_radius),
                expected,
                "{name}"
            );
        }

        for fo76_radius in [1u32, 64, 256, 1000, 1024, 2048] {
            for lumens in [0u32, 1, 50, 1000, 20_000, 46_000] {
                assert!(
                    fo4_radius_from_lumens(lumens, fo76_radius) <= fo76_radius.max(1),
                    "lumens={lumens} fo76_radius={fo76_radius}"
                );
            }
        }
    }

    #[test]
    fn placed_override_scales_with_the_rederived_base() {
        let hooded_lamp = BaseLight {
            fo76_radius: 2000,
            fo4_radius: 362,
        };
        let r = placed_radius_from_delta(hooded_lamp, -373.15);
        assert!((r - 294.46).abs() < 0.5, "got {r}");

        let base = BaseLight {
            fo76_radius: 1000,
            fo4_radius: 256,
        };
        assert_eq!(placed_radius_from_delta(base, 0.0), 256.0);
        assert_eq!(placed_radius_from_delta(base, -1262.7), MIN_RADIUS);
        let zero_radius_base = BaseLight {
            fo76_radius: 0,
            fo4_radius: 362,
        };
        assert_eq!(placed_radius_from_delta(zero_radius_base, -500.0), 362.0);
    }

    #[test]
    fn starfield_pass_still_rescales_and_clears_lumens() {
        let interner = StringInterner::new();
        let handle = light_fixture(&interner);
        let mut state = MapperState::new(std::iter::empty(), MapperOptions::default());
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        let mut session = open_session(handle, None).unwrap();
        normalize_light_radii(&mut session, &mut mapper, &FixupConfig::default()).unwrap();
        assert_eq!(
            subrecord_u32(
                &mut session,
                0x100,
                "DATA",
                FO4_LIGH_DATA_RADIUS_OFFSET,
                &interner
            ),
            Some(512)
        );
        assert_eq!(
            subrecord_u32(
                &mut session,
                0x100,
                "DATA",
                FO76_LIGH_DATA_LUMENS_OFFSET,
                &interner
            ),
            Some(0)
        );
        assert_eq!(
            subrecord_f32(&mut session, 0x200, "XRDS", 0, &interner),
            Some(-256.0)
        );
        drop(session);
        assert!(plugin_handle_close_native(handle));
    }
}
