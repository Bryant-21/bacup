use nif_core_native::model::{NifFile, NifValue};

pub fn convert(bytes: &[u8], source_path: &str) -> Result<Vec<u8>, String> {
    let mut nif = NifFile::from_bytes(bytes, None).map_err(|error| error.to_string())?;
    if !matches!((nif.header.version, nif.header.user_version, nif.header.bs_version),
        ((20, 0, 0, 4 | 5), 10 | 11, 11) | ((10, 2, 0, 0), 10, 6 | 9 | 11) | ((10, 1, 0, 106), 10, 5)) {
        return Err(format!("Expected Oblivion KF header in {source_path}, got {:?}/{}/{}", nif.header.version, nif.header.user_version, nif.header.bs_version));
    }
    let sequences = crate::catalog_fnv_kf_sequences_from_nif(&nif);
    if sequences.is_empty() { return Err(format!("No controller sequences in {source_path}")); }
    for sequence in &sequences {
        let Some(NifValue::Array(controls)) = nif.blocks[sequence.block_index].fields.get("Controlled Blocks") else {
            return Err(format!("Missing KF controlled blocks in {source_path}"));
        };
        let mut converted = Vec::with_capacity(controls.len());
        for control in controls {
            let NifValue::Struct(mut fields) = control.clone() else { return Err("Invalid KF controlled block".into()) };
            for name in ["Node Name", "Property Type", "Controller Type", "Controller ID", "Interpolator ID"] {
                let value = crate::controlled_string(&nif, &crate::KfEntry(control.clone()), name).map_err(|error| error.to_string())?;
                fields.insert(name.into(), NifValue::String(value));
            }
            converted.push(NifValue::Struct(fields));
        }
        nif.blocks[sequence.block_index].fields.insert("Controlled Blocks".into(), NifValue::Array(converted));
    }
    let roots = nif.header.footer_roots.clone();
    nif.header = NifFile::new("fnv").header;
    nif.header.footer_roots = roots;
    nif.rebuild_header();
    let output = nif.to_bytes().map_err(|error| error.to_string())?;
    let converted = NifFile::from_bytes(&output, None).map_err(|error| error.to_string())?;
    if crate::catalog_fnv_kf_sequences_from_nif(&converted) != sequences {
        return Err(format!("KF sequence metadata changed during upgrade: {source_path}: {sequences:?} -> {:?}", crate::catalog_fnv_kf_sequences_from_nif(&converted)));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_targets_and_scalar_channels_survive_container_upgrade() {
        let mut nif = NifFile::new("oblivion");
        nif.blocks.clear();
        let sequence = nif.add_block("NiControllerSequence", None);
        let palette = nif.add_block("NiStringPalette", None);
        let scalar = nif.add_block("NiFloatInterpolator", None);
        nif.blocks[scalar].set_field("Value", NifValue::Float(0.4));
        nif.blocks[scalar].set_field("Data", NifValue::Ref(-1));
        let strings = ["Eye", "NiMaterialProperty", "NiAlphaController", "", ""];
        let mut bytes = String::new();
        let mut fields = [("Interpolator".into(), NifValue::Ref(scalar as i32)), ("Controller".into(), NifValue::Ref(-1)),
            ("Priority".into(), NifValue::UInt(7)), ("String Palette".into(), NifValue::Ref(palette as i32))].into_iter().collect::<indexmap::IndexMap<_, _>>();
        for (name, value) in ["Node Name", "Property Type", "Controller Type", "Controller ID", "Interpolator ID"].into_iter().zip(strings) {
            fields.insert(format!("{name} Offset"), NifValue::UInt(bytes.len() as u64));
            bytes.push_str(value);
            bytes.push('\0');
        }
        nif.blocks[palette].set_field("Palette", NifValue::Struct([("Palette".into(), NifValue::String(bytes))].into_iter().collect()));
        for (name, value) in [("Name", NifValue::String("Idle".into())), ("Num Controlled Blocks", NifValue::UInt(1)),
            ("Controlled Blocks", NifValue::Array(vec![NifValue::Struct(fields)])), ("Frequency", NifValue::Float(1.0)),
            ("Start Time", NifValue::Float(0.0)), ("Stop Time", NifValue::Float(1.0)), ("Cycle Type", NifValue::UInt(0)),
            ("Accum Root Name", NifValue::String("Bip02".into()))] {
            nif.blocks[sequence].set_field(name, value);
        }
        nif.header.footer_roots = vec![sequence as i32];
        nif.rebuild_header();
        let output = convert(&nif.to_bytes().unwrap(), "eyes.kf").unwrap();
        let parsed = NifFile::from_bytes(&output, None).unwrap();
        assert_eq!((parsed.header.version, parsed.header.bs_version), ((20, 2, 0, 7), 34));
        let Some(NifValue::Array(controls)) = parsed.blocks[sequence].get_field("Controlled Blocks") else { panic!("Missing controls") };
        for (name, expected) in ["Node Name", "Property Type", "Controller Type", "Controller ID", "Interpolator ID"].into_iter().zip(strings) {
            assert_eq!(crate::controlled_string(&parsed, &crate::KfEntry(controls[0].clone()), name).unwrap(), expected);
        }
        assert_eq!(parsed.blocks[scalar].type_name, "NiFloatInterpolator");
        assert!(matches!(parsed.blocks[scalar].get_field("Value"), Some(NifValue::Float(value)) if (value - 0.4).abs() < 1e-6));
    }

    #[test]
    fn non_oblivion_files_are_rejected() {
        assert!(convert(&[], "empty.kf").is_err());
        assert!(convert(&NifFile::new("fo4").to_bytes().unwrap(), "mesh.nif").is_err());
        assert!(convert(&NifFile::new("oblivion").to_bytes().unwrap(), "mesh.nif").is_err());
    }
}
