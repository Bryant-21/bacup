//! Translator backend that shells out to the offline NLLB tool in `tools/translate_nllb`.
//! The model runs in its own uv environment, never in a shipped exe.

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::translation::{ENGLISH_NLLB, Translator, nllb_code};

/// `uv run --project <tool_dir> python -m translate_nllb`, piped on stdin/stdout.
pub fn command(tool_dir: &Path) -> Command {
    let mut cmd = Command::new("uv");
    cmd.args(["run", "--project"]).arg(tool_dir).args(["python", "-m", "translate_nllb"]);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    cmd
}

/// The non-English NLLB codes for `languages` (display names), de-duplicated and sorted.
pub fn target_codes(languages: &[&str]) -> Vec<&'static str> {
    let codes: BTreeSet<&str> = languages.iter().filter_map(|l| nllb_code(l)).filter(|c| *c != ENGLISH_NLLB).collect();
    codes.into_iter().collect()
}

pub fn request_json(strings: &[String], codes: &[&str]) -> String {
    json!({"strings": strings, "languages": codes}).to_string()
}

/// Answers from one batch run: `{code: [translation per input string]}`.
pub struct BatchTranslator {
    by_text: HashMap<(String, String), String>,
}

impl BatchTranslator {
    pub fn from_response(strings: &[String], response: &str) -> Result<Self, String> {
        let parsed: HashMap<String, Vec<String>> = serde_json::from_str::<Value>(response)
            .and_then(serde_json::from_value)
            .map_err(|err| format!("bad translate_nllb output: {err}"))?;
        let mut by_text = HashMap::new();
        for (code, texts) in parsed {
            if texts.len() != strings.len() {
                return Err(format!("translate_nllb returned {} strings for {code}, expected {}", texts.len(), strings.len()));
            }
            for (source, translated) in strings.iter().zip(texts) {
                by_text.insert((source.clone(), code.clone()), translated);
            }
        }
        Ok(Self { by_text })
    }

    pub fn run(tool_dir: &Path, strings: &[String], codes: &[&str]) -> Result<Self, String> {
        let mut child = command(tool_dir).spawn().map_err(|err| format!("could not start uv: {err}"))?;
        let request = request_json(strings, codes);
        child.stdin.take().ok_or("no stdin")?.write_all(request.as_bytes()).map_err(|err| err.to_string())?;
        let output = child.wait_with_output().map_err(|err| err.to_string())?;
        if !output.status.success() {
            return Err(format!("translate_nllb exited with {}", output.status));
        }
        Self::from_response(strings, &String::from_utf8_lossy(&output.stdout))
    }
}

impl Translator for BatchTranslator {
    fn translate(&self, text: &str, target: &str) -> Result<String, String> {
        self.by_text
            .get(&(text.to_string(), target.to_string()))
            .cloned()
            .ok_or_else(|| format!("no {target} translation for {text:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_dedups_codes_and_skips_english() {
        let codes = target_codes(&["English", "Spanish", "Spanish_Mexico", "German"]);
        assert_eq!(codes, ["deu_Latn", "spa_Latn"]);
        let request: Value = serde_json::from_str(&request_json(&["a".into()], &codes)).unwrap();
        assert_eq!(request, json!({"strings": ["a"], "languages": ["deu_Latn", "spa_Latn"]}));
    }

    #[test]
    fn response_maps_back_to_source_strings() {
        let strings = vec!["Barrel".to_string()];
        let batch = BatchTranslator::from_response(&strings, r#"{"deu_Latn": ["Lauf"]}"#).unwrap();
        assert_eq!(batch.translate("Barrel", "deu_Latn").unwrap(), "Lauf");
        assert!(batch.translate("Barrel", "fra_Latn").is_err());
        assert!(BatchTranslator::from_response(&strings, r#"{"deu_Latn": []}"#).is_err());
    }
}
