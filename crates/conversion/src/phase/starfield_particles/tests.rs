use serde_json::json;

use super::*;

fn define(path: &str, offset: [f32; 3], vars: Vec<(String, [f32; 4])>) -> Define {
    Define { path: path.into(), offset, variables: vars }
}

#[test]
fn a_beam_projectile_is_told_by_its_fo4_type_decoded_or_raw() {
    use conv_legacy_model::ids::{FormKey, SigCode};
    use conv_legacy_model::record::FieldEntry;
    use smallvec::SmallVec;
    let interner = StringInterner::new();
    let projectile = |dnam: FieldValue| {
        let mut record = Record::new(SigCode::from_str("PROJ").unwrap(), FormKey { local: 0x800, plugin: interner.intern("Starfield.esm") });
        record.fields.push(FieldEntry { sig: SubrecordSig::from_str("DNAM").unwrap(), value: dnam });
        record
    };
    let decoded = |kind: u64| FieldValue::Struct(vec![(interner.intern("flags"), FieldValue::Uint(4)), (interner.intern("type"), FieldValue::Uint(kind))]);
    assert!(is_beam(&projectile(decoded(4)), &interner));
    assert!(!is_beam(&projectile(decoded(1)), &interner), "a missile whose flags are 4");
    assert!(is_beam(&projectile(FieldValue::Bytes(SmallVec::from_slice(&[0x10, 0, 4, 0, 0, 0]))), &interner));
    assert!(!is_beam(&projectile(FieldValue::Bytes(SmallVec::from_slice(&[4, 0, 1, 0, 0, 0]))), &interner));
    assert!(!is_beam(&Record::new(SigCode::from_str("PROJ").unwrap(), FormKey { local: 0x801, plugin: interner.intern("Starfield.esm") }), &interner));
}

#[test]
fn component_defines_read_offsets_variables_and_references() {
    let component = json!({
        "Defines": [
            {"Attachment": {
                "ParticleSystemPath": "particles\\sfbgs004\\buggy\\roverboostertrail.psfx",
                "Variables": {"Entries": [{"Property": {"Path": ["Input_TimeOffset"]}, "Value": {"$type": "float", "Value": 0.75}}]},
                "Config": {"PositionOffsetEnabled": true, "PositionOffset": {"x": 0.09, "y": -2.0, "z": 0.8}}
            }},
            {"Attachment": {
                "ParticleSystemPath": "Data/Particles/Dust.psfx",
                "Variables": {"Entries": [{"Property": {"Path": ["Input_ColorTint"]}, "Value": {"$type": "XMFLOAT4", "x": 0.5, "y": 0.25, "z": 0.125, "w": 1.0}}]},
                "Config": {"PositionOffsetEnabled": false, "PositionOffset": {"x": 9.0, "y": 9.0, "z": 9.0}}
            }},
            {"Attachment": {"ParticleSystemPath": ""}}
        ],
        "ReferenceDefines": [{"pDefineCollection": {"$type": "uint32_t", "Value": 0x00E3B9}}]
    });
    let defines = component_defines(&component);
    assert_eq!(
        defines,
        vec![
            define("particles/sfbgs004/buggy/roverboostertrail.psfx", [0.09, -2.0, 0.8], vec![("Input_TimeOffset".into(), [0.75, 0.0, 0.0, 0.0])]),
            define("particles/dust.psfx", [0.0; 3], vec![("Input_ColorTint".into(), [0.5, 0.25, 0.125, 1.0])]),
        ]
    );
    assert_eq!(component_references(&component), vec![0x00E3B9]);
}

#[test]
fn nif_paths_share_plain_systems_and_split_tuned_ones() {
    let plain = [define("particles/vehicles/wheeldust01_sand.psfx", [0.0; 3], vec![])];
    assert_eq!(nif_path("MSTT", "Dust", "MODL", &plain), "Particles\\vehicles\\wheeldust01_sand.nif");
    let offset = [define("particles/a.psfx", [0.0, -2.0, 0.0], vec![])];
    assert_eq!(nif_path("ARTO", "SFBGS004_BuggyFX_AO", "MODL", &offset), "Particles\\_Records\\ARTO\\SFBGS004_BuggyFX_AO.nif");
    let two = [plain[0].clone(), plain[0].clone()];
    assert_eq!(nif_path("PROJ", "P", "NAM1", &two), "Particles\\_Records\\PROJ\\P_NAM1.nif");
    assert_eq!(slot_for("PROJ", &define("particles/weapons/muzzleflash01.psfx", [0.0; 3], vec![])), "NAM1");
    assert_eq!(slot_for("PROJ", &define("particles/weapons/bullettracer.psfx", [0.0; 3], vec![])), "MODL");
    assert_eq!(slot_for("ARTO", &define("particles/muzzle.psfx", [0.0; 3], vec![])), "MODL");
}

#[test]
fn flipbook_grid_comes_from_the_mat_component() {
    let mat = json!({"Objects": [{"Components": [
        {"Data": {"ID": "res:1"}, "Type": "BSMaterial::TextureSetID"},
        {"Data": {"Columns": "16", "IsAFlipbook": "true", "Rows": "8"}, "Type": "BSMaterial::FlipbookComponent"}
    ]}]});
    assert_eq!(mat_flipbook(&mat), Some((16, 8)));
    let off = json!({"Data": {"Columns": "4", "IsAFlipbook": "false", "Rows": "4"}, "Type": "BSMaterial::FlipbookComponent"});
    assert_eq!(mat_flipbook(&off), None);
}
