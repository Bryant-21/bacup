use conv_core::error::ConversionError;
use std::collections::BTreeMap;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use super::script_synthesizer::TranslatedScript;
use super::vmad::CompiledScriptEvidence;

#[derive(Serialize, Deserialize)]
struct Receipt {
    version: u32,
    sources: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
    #[serde(default)]
    deferred_quest_capabilities:
        BTreeMap<String, super::deferred_creature_quests::DeferredCreatureQuest>,
}

fn read_relative(root: &Path, relative: &str) -> Result<Vec<u8>, ConversionError> {
    let path = Path::new(relative);
    if path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(ConversionError::InvalidData(format!(
            "creature script artifact has an invalid relative path: {relative}"
        )));
    }
    source_vfs::read(root.join(path))
        .map_err(|error| ConversionError::context(format!("read creature script artifact {relative}: {error}"), error))
}

pub fn write(
    root: &Path,
    receipt_path: &Path,
    scripts: &[&TranslatedScript],
    compiled: &[CompiledScriptEvidence],
) -> Result<(), ConversionError> {
    let mut receipt = Receipt {
        version: 1,
        sources: BTreeMap::new(),
        files: BTreeMap::new(),
        deferred_quest_capabilities: BTreeMap::new(),
    };
    let mut classes = BTreeMap::new();
    for script in scripts {
        if let Some(audit) = &script.deferred_creature_quest {
            receipt
                .deferred_quest_capabilities
                .insert(script.source_form_key.clone(), audit.clone());
        }
        receipt.sources.insert(
            script.source_form_key.clone(),
            script.script_class_name.clone(),
        );
        // B21_ConversionCreature ships with B21_LegendsOfTheWasteland, not here.
        classes.insert(
            script.script_class_name.as_str(),
            Some(script.psc_text.as_str()),
        );
    }
    for (class, expected_source) in classes {
        let source_path = format!("Scripts/Source/User/{class}.psc");
        let source = read_relative(root, &source_path)?;
        if expected_source.is_some_and(|expected| source != super::psc_emission::listed_items(expected).as_bytes()) {
            return Err(ConversionError::InvalidData(format!(
                "creature script {class} source changed after translation"
            )));
        }
        let evidence = compiled
            .iter()
            .find(|item| item.compiled_success && item.class_name.eq_ignore_ascii_case(class))
            .ok_or_else(|| ConversionError::InvalidData(format!("creature script {class} lacks compiler evidence")))?;
        let pex = read_relative(root, &evidence.relative_pex_path)?;
        let parsed = papyrus_core::pex::parse_pex_bytes(&pex)
            .map_err(|error| ConversionError::context(format!("creature script {class} PEX is invalid: {error}"), error))?;
        if parsed.game_id != 2
            || parsed.objects.len() != 1
            || !parsed.objects[0].name.eq_ignore_ascii_case(class)
        {
            return Err(ConversionError::InvalidData(format!(
                "creature script {class} is not its required Fallout 4 PEX"
            )));
        }
        receipt
            .files
            .insert(source_path, blake3::hash(&source).to_hex().to_string());
        receipt.files.insert(
            evidence.relative_pex_path.clone(),
            blake3::hash(&pex).to_hex().to_string(),
        );
    }
    if let Some(parent) = receipt_path.parent() {
        std::fs::create_dir_all(parent).map_err(ConversionError::external)?;
    }
    std::fs::write(
        receipt_path,
        serde_json::to_vec_pretty(&receipt).map_err(ConversionError::external)?,
    )
    .map_err(|error| ConversionError::external(error))
}

pub fn validate(root: &Path, receipt_path: &Path) -> Result<(), ConversionError> {
    let receipt: Receipt = serde_json::from_slice(
        &source_vfs::read(receipt_path)
            .map_err(|error| ConversionError::context(format!("read creature script receipt: {error}"), error))?,
    ).map_err(ConversionError::external)?;
    if receipt.version != 1 {
        return Err(ConversionError::Unsupported("unsupported creature script receipt version".into()));
    }
    for (path, expected) in receipt.files {
        let bytes = read_relative(root, &path)?;
        if blake3::hash(&bytes).to_hex().as_str() != expected {
            return Err(ConversionError::InvalidData(format!(
                "creature script artifact changed after compilation: {path}"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_rejects_changed_missing_and_escaping_artifacts() {
        let root = tempfile::tempdir().unwrap();
        let receipt = root.path().join("receipt.json");
        std::fs::write(root.path().join("artifact.pex"), b"compiled").unwrap();
        std::fs::write(
            &receipt,
            serde_json::to_vec(&Receipt {
                version: 1,
                sources: BTreeMap::new(),
                deferred_quest_capabilities: BTreeMap::new(),
                files: BTreeMap::from([(
                    "artifact.pex".into(),
                    blake3::hash(b"compiled").to_hex().to_string(),
                )]),
            })
            .unwrap(),
        )
        .unwrap();
        validate(root.path(), &receipt).unwrap();
        std::fs::write(root.path().join("artifact.pex"), b"changed").unwrap();
        assert!(
            validate(root.path(), &receipt)
                .unwrap_err()
                .to_string().contains("changed")
        );
        std::fs::remove_file(root.path().join("artifact.pex")).unwrap();
        assert!(
            validate(root.path(), &receipt)
                .unwrap_err()
                .to_string().contains("read creature script artifact")
        );
        assert!(read_relative(root.path(), "../artifact.pex").is_err());
    }
}
