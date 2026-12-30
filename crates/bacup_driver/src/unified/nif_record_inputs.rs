use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::catalogs::source::sha256_file;
use super::{UnifiedError, UnifiedResult};

pub const RELATIVE_PATH: &str = ".regen/fo76-nif-record-inputs.json";
const STATIC_VARIANT: &str = "fo76_misc_static_model_variant";

#[derive(Serialize, Deserialize)]
struct StaticModelVariant {
    source_path: String,
    output_subpath: String,
}

#[derive(Serialize, Deserialize)]
pub struct NifRecordInputs {
    source_sha256: String,
    converted_plugin: PathBuf,
    converted_sha256: String,
    pub addon_index_map: BTreeMap<i64, i64>,
    static_model_variants: Vec<StaticModelVariant>,
}

impl NifRecordInputs {
    pub fn load(path: &Path, source: &Path) -> UnifiedResult<Self> {
        let file = source_vfs::open(path).map_err(|error| UnifiedError::Invalid(format!(
            "cannot open FO76 mesh record inputs {}: {error}", path.display()
        )))?;
        let inputs: Self = serde_json::from_reader(file).map_err(|error| UnifiedError::Invalid(error.to_string()))?;
        let converted = path.parent().unwrap_or(Path::new("")).join(&inputs.converted_plugin);
        for (plugin, expected) in [(source, &inputs.source_sha256), (converted.as_path(), &inputs.converted_sha256)] {
            if !hash(plugin)?.eq_ignore_ascii_case(expected) {
                return Err(UnifiedError::Invalid(format!("mesh record inputs {} do not match {}", path.display(), plugin.display())));
            }
        }
        for variant in &inputs.static_model_variants {
            let source = variant.source_path.replace('\\', "/").to_ascii_lowercase();
            let output = variant.output_subpath.replace('\\', "/").to_ascii_lowercase();
            let Some(relative) = source.strip_prefix("meshes/") else {
                return Err(UnifiedError::Invalid(format!("invalid static NIF path {source}")));
            };
            if !relative.ends_with(".nif") || relative.contains(':')
                || relative.split('/').any(|part| matches!(part, "" | "." | ".."))
                || output != format!("meshes/bacup_static/{relative}")
            {
                return Err(UnifiedError::Invalid(format!("invalid static NIF variant {source} -> {output}")));
            }
        }
        Ok(inputs)
    }

    pub fn append_variants(&self, decisions: &mut Vec<(String, String)>) {
        decisions.extend(self.static_model_variants.iter().map(|v| (STATIC_VARIANT.into(), serde_json::to_string(v).unwrap())));
    }

    pub fn save(root: &Path, source: &Path, converted: &Path, map: &BTreeMap<i64, i64>, decisions: &[(String, String)]) -> UnifiedResult<()> {
        let variants = decisions.iter().filter(|(kind, _)| kind == STATIC_VARIANT)
            .map(|(_, message)| serde_json::from_str(message)).collect::<Result<Vec<_>, _>>()
            .map_err(|error| UnifiedError::Invalid(error.to_string()))?;
        let inputs = Self {
            source_sha256: hash(source)?,
            converted_plugin: Path::new("..").join(converted.file_name().unwrap_or_default()),
            converted_sha256: hash(converted)?,
            addon_index_map: map.clone(),
            static_model_variants: variants,
        };
        let path = root.join(RELATIVE_PATH);
        let parent = path.parent().expect("mesh record inputs live under .regen");
        crate::util::named_fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(temp.as_file_mut(), &inputs).map_err(|error| UnifiedError::Invalid(error.to_string()))?;
        temp.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

fn hash(path: &Path) -> UnifiedResult<String> {
    sha256_file(path).map_err(|error| UnifiedError::Io(std::io::Error::other(format!("hash {}: {error}", path.display()))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nifs_only_record_inputs_bind_both_plugins_and_restore_variants() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source.esm");
        let target = temp.path().join("target.esm");
        std::fs::write(&source, b"source").unwrap();
        std::fs::write(&target, b"target").unwrap();
        let map = BTreeMap::from([(11, 31000)]);
        let mut decisions = vec![(STATIC_VARIANT.into(), r#"{"source_path":"Meshes/Item.nif","output_subpath":"Meshes/BACUP_Static/Item.nif"}"#.into())];
        NifRecordInputs::save(temp.path(), &source, &target, &map, &decisions).unwrap();
        let path = temp.path().join(RELATIVE_PATH);
        let inputs = NifRecordInputs::load(&path, &source).unwrap();
        assert_eq!(inputs.addon_index_map, map);
        inputs.append_variants(&mut decisions);
        assert_eq!(decisions[0], decisions[1]);
        std::fs::write(&source, b"changed").unwrap();
        assert!(NifRecordInputs::load(&path, &source).is_err());
        std::fs::write(&source, b"source").unwrap();
        std::fs::write(&target, b"changed").unwrap();
        assert!(NifRecordInputs::load(&path, &source).is_err());
    }
}
