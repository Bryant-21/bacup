//! `F4SE/Plugins/B21_LegendsOfTheWasteland/Recipes/<plugin>.json`: the outputs of a converted FNV recipe after its
//! first. FO4's COBJ creates one object (`translate::recipes`); LotW adds the rest when that recipe is crafted.

use std::path::{Path, PathBuf};

use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_core::world::World as Out;
use serde_json::{json, Value};

use super::{catalog_key, LEGENDS_RUNTIME_DIR};

pub struct RecipeOutput {
    pub catalog: Value,
    plugin: String,
}

impl RecipeOutput {
    pub fn path(mod_path: &Path, plugin: &str) -> PathBuf {
        mod_path.join(LEGENDS_RUNTIME_DIR).join("Recipes").join(format!("{plugin}.json"))
    }

    pub fn write(&self, mod_path: &Path) -> Result<(), ConversionError> {
        let path = Self::path(mod_path, &self.plugin);
        std::fs::create_dir_all(path.parent().unwrap()).map_err(ConversionError::external)?;
        std::fs::write(path, serde_json::to_vec_pretty(&self.catalog).map_err(ConversionError::external)?).map_err(ConversionError::external)
    }
}

/// (raw output FormID, count) of every `RCOD`, its count from the `RCQY` after it (1 without one).
pub fn outputs(rec: &Rec) -> Vec<(u32, u32)> {
    let mut outputs = Vec::new();
    let mut last_was_output = false;
    for sub in &rec.subs {
        match &sub.sig {
            b"RCOD" if sub.data.len() >= 4 => {
                outputs.push((u32::from_le_bytes(sub.data[..4].try_into().unwrap()), 1));
                last_was_output = true;
            }
            b"RCQY" if last_was_output && sub.data.len() >= 4 => {
                outputs.last_mut().unwrap().1 = u32::from_le_bytes(sub.data[..4].try_into().unwrap());
                last_was_output = false;
            }
            _ => last_was_output = false,
        }
    }
    outputs
}

pub fn prepare(out: &Out) -> Option<RecipeOutput> {
    let source = out.source.as_ref()?;
    let emitted = |key, sig: &[u8; 4]| out.target_raw(key).and_then(|r| out.target_record(r)).is_some_and(|r| r.sig == *sig);
    let mut extras = Vec::new();
    for &raw in source.form_ids(b"RCPE") {
        let Some(rec) = source.read(raw) else { continue };
        let outputs = outputs(&rec);
        if outputs.len() < 2 {
            continue;
        }
        let Some(recipe) = out.map_source(out.source_key(raw)).filter(|&k| out.is_target_plugin(k) && emitted(k, b"COBJ")) else { continue };
        let items: Vec<Value> = outputs[1..]
            .iter()
            .filter_map(|&(item, count)| out.map_source(out.source_key(item)).map(|k| json!({"item": catalog_key(out, k), "count": count})))
            .collect();
        if !items.is_empty() {
            extras.push(json!({"recipe": catalog_key(out, recipe), "items": items}));
        }
    }
    (!extras.is_empty()).then(|| RecipeOutput { catalog: json!({"version": 1, "extra_outputs": extras}), plugin: out.target.name.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    #[test]
    fn rcqy_counts_the_output_before_it() {
        let sub = |sig: &[u8; 4], v: u32| Sub { sig: *sig, data: v.to_le_bytes().to_vec() };
        let rec = Rec {
            sig: *b"RCPE",
            form_id: 0x800,
            flags: 0,
            version_control: 0,
            form_version: 15,
            version2: 0,
            subs: vec![sub(b"RCIL", 0x10), sub(b"RCQY", 7), sub(b"RCOD", 0x20), sub(b"RCQY", 3), sub(b"RCOD", 0x21), sub(b"RCOD", 0x22), sub(b"RCQY", 2)],
        };
        assert_eq!(outputs(&rec), [(0x20, 3), (0x21, 1), (0x22, 2)]);
    }
}
