//! FNV/FO3 `EYES` / `HAIR` shape classifiers and source evidence, on a decoded record's entries.

use std::collections::BTreeSet;

use conv_core::plugin::Sig;

use crate::translate::fields::{Entry, V};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyEyeSourceEvidence {
    pub editor_id: String,
    pub display_name: String,
    pub diffuse_texture: String,
    pub raw_flags: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyHairSourceEvidence {
    pub editor_id: String,
    pub display_name: String,
    pub preview_texture: String,
    pub model: String,
    pub model_information: Vec<u8>,
    pub raw_flags: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyAppearanceSupport {
    pub reason_codes: Vec<String>,
}

fn is_string(e: &Entry) -> bool {
    e.text().is_some()
}

fn is_byte_uint(e: &Entry) -> bool {
    matches!(e.v(), V::Uint(v) if v <= u8::MAX.into())
}

pub fn classify_legacy_eye(sig: &Sig, es: &[Entry]) -> LegacyAppearanceSupport {
    let mut reasons = BTreeSet::new();
    if sig != b"EYES" {
        reasons.insert("legacy_eye_wrong_signature".to_string());
    }
    let mut counts = [0usize; 4];
    for e in es {
        match &e.sig {
            b"EDID" if is_string(e) => counts[0] += 1,
            b"FULL" if is_string(e) => counts[1] += 1,
            b"ICON" if is_string(e) => counts[2] += 1,
            b"DATA" if is_byte_uint(e) => counts[3] += 1,
            _ => {
                reasons.insert("legacy_eye_subrecord_shape_unverified".to_string());
            }
        }
    }
    if counts != [1, 1, 1, 1] {
        reasons.insert("legacy_eye_field_multiplicity_unverified".to_string());
    }
    if reasons.is_empty() {
        reasons.insert("legacy_eye_requires_owner_sex_race_hdpt_txst_projection".to_string());
    }
    LegacyAppearanceSupport { reason_codes: reasons.into_iter().collect() }
}

pub fn classify_legacy_hair(sig: &Sig, es: &[Entry]) -> LegacyAppearanceSupport {
    let mut reasons = BTreeSet::new();
    if sig != b"HAIR" {
        reasons.insert("legacy_hair_wrong_signature".to_string());
    }
    let mut counts = [0usize; 6];
    for e in es {
        match &e.sig {
            b"EDID" if is_string(e) => counts[0] += 1,
            b"FULL" if is_string(e) => counts[1] += 1,
            b"ICON" if is_string(e) => counts[2] += 1,
            b"MODL" if is_string(e) => counts[3] += 1,
            b"MODT" if e.raw().is_some() => counts[4] += 1,
            b"DATA" if is_byte_uint(e) => counts[5] += 1,
            _ => {
                reasons.insert("legacy_hair_subrecord_shape_unverified".to_string());
            }
        }
    }
    if counts != [1, 1, 1, 1, 1, 1] {
        reasons.insert("legacy_hair_field_multiplicity_unverified".to_string());
    }
    if reasons.is_empty() {
        reasons.insert("legacy_hair_requires_owner_sex_race_hdpt_asset_projection".to_string());
    }
    LegacyAppearanceSupport { reason_codes: reasons.into_iter().collect() }
}

fn single_string(es: &[Entry], sig: &Sig) -> String {
    es.iter().find(|e| e.sig == *sig).and_then(Entry::text).expect("the shape classifier requires one string field")
}

fn single_uint(es: &[Entry], sig: &Sig) -> u32 {
    match es.iter().find(|e| e.sig == *sig).map(Entry::v) {
        Some(V::Uint(v)) => u32::try_from(v).expect("the shape classifier restricts DATA to a one-byte unsigned value"),
        _ => unreachable!("the shape classifier requires one uint field"),
    }
}

pub fn decode_legacy_eye(sig: &Sig, es: &[Entry]) -> Result<LegacyEyeSourceEvidence, LegacyAppearanceSupport> {
    let support = classify_legacy_eye(sig, es);
    if support.reason_codes != ["legacy_eye_requires_owner_sex_race_hdpt_txst_projection"] {
        return Err(support);
    }
    Ok(LegacyEyeSourceEvidence {
        editor_id: single_string(es, b"EDID"),
        display_name: single_string(es, b"FULL"),
        diffuse_texture: single_string(es, b"ICON"),
        raw_flags: single_uint(es, b"DATA"),
    })
}

pub fn decode_legacy_hair(sig: &Sig, es: &[Entry]) -> Result<LegacyHairSourceEvidence, LegacyAppearanceSupport> {
    let support = classify_legacy_hair(sig, es);
    if support.reason_codes != ["legacy_hair_requires_owner_sex_race_hdpt_asset_projection"] {
        return Err(support);
    }
    Ok(LegacyHairSourceEvidence {
        editor_id: single_string(es, b"EDID"),
        display_name: single_string(es, b"FULL"),
        preview_texture: single_string(es, b"ICON"),
        model: single_string(es, b"MODL"),
        model_information: es.iter().find(|e| e.sig == *b"MODT").and_then(Entry::raw).expect("the shape classifier requires one MODT").to_vec(),
        raw_flags: single_uint(es, b"DATA"),
    })
}

#[cfg(test)]
mod tests {
    use conv_translate::default::Kind;

    use super::*;

    fn byte(sig: &Sig, v: u8) -> Entry {
        Entry { sig: *sig, data: vec![v], kind: Kind::Uint(1), sites: Vec::new() }
    }

    #[test]
    fn exact_legacy_eye_and_hair_shapes_require_owner_aware_fo4_projection() {
        let eye = [Entry::str(b"EDID", "EyeBlue"), Entry::str(b"FULL", "Blue"), Entry::str(b"ICON", "Characters\\Eyes\\EyeBlue.dds"), byte(b"DATA", 1)];
        assert_eq!(classify_legacy_eye(b"EYES", &eye).reason_codes, ["legacy_eye_requires_owner_sex_race_hdpt_txst_projection"]);
        assert_eq!(
            decode_legacy_eye(b"EYES", &eye).unwrap(),
            LegacyEyeSourceEvidence { editor_id: "EyeBlue".into(), display_name: "Blue".into(), diffuse_texture: "Characters\\Eyes\\EyeBlue.dds".into(), raw_flags: 1 }
        );

        let hair = [
            Entry::str(b"EDID", "HairWavy"),
            Entry::str(b"FULL", "Smooth Wave"),
            Entry::str(b"ICON", "Characters\\Hair\\HairWavy.dds"),
            Entry::str(b"MODL", "Characters\\Hair\\HairWavy.nif"),
            Entry::bytes(b"MODT", &[0; 96]),
            byte(b"DATA", 5),
        ];
        assert_eq!(classify_legacy_hair(b"HAIR", &hair).reason_codes, ["legacy_hair_requires_owner_sex_race_hdpt_asset_projection"]);
        assert_eq!(
            decode_legacy_hair(b"HAIR", &hair).unwrap(),
            LegacyHairSourceEvidence {
                editor_id: "HairWavy".into(),
                display_name: "Smooth Wave".into(),
                preview_texture: "Characters\\Hair\\HairWavy.dds".into(),
                model: "Characters\\Hair\\HairWavy.nif".into(),
                model_information: vec![0; 96],
                raw_flags: 5,
            }
        );

        let eye = [Entry::str(b"ICON", "Characters\\Eyes\\EyeBlue.dds")];
        assert_eq!(classify_legacy_eye(b"EYES", &eye).reason_codes, ["legacy_eye_field_multiplicity_unverified"]);
        let hair = [Entry::uint(b"MODT", 1)];
        assert_eq!(classify_legacy_hair(b"HAIR", &hair).reason_codes, ["legacy_hair_field_multiplicity_unverified", "legacy_hair_subrecord_shape_unverified"]);
        assert!(classify_legacy_eye(b"HAIR", &[]).reason_codes.contains(&"legacy_eye_wrong_signature".to_string()));
    }
}
