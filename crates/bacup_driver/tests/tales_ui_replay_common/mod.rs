//! Replay harness for the Tales UI converter tests. Reads the capture under `$MK_PARITY_DIR/b5`:
//! `steps/NN_<name>/{result.json, log.txt, changed.tsv, out/**, reads.tsv, prior.tsv, deleted.tsv}`,
//! `fixture/seed/**` (files an earlier stage left in the mod) and `nondeterministic.tsv`
//! (step, path, kind, size1, size2, fallback_comparator, fallback_result).
//!
//! Paths inside `returned` in `result.json` are tokenised (`<mod>`, `<source_data>`, ...), see `Step::normalise`.
//! Tokens and the initial converted plugin (`regen/g1/full/plugins`) use the capture's fixed locations.
//!
//! ```ignore
//! let Some(step) = Step::load("legendary_perks") else { return };
//! step.check_reads();
//! let mod_dir = tempfile::tempdir().unwrap();
//! step.seed(mod_dir.path());
//! let result = convert(&step.inputs().source_data, mod_dir.path()).unwrap();
//! assert_eq!(step.compare(mod_dir.path(), &result), Vec::<String>::new());
//! ```

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use serde_json::Value;

pub const PARITY_ENV: &str = "MK_PARITY_DIR";

pub fn parity_root() -> Option<PathBuf> {
    let dir = std::env::var_os(PARITY_ENV)?;
    for var in ["FO76_EXTRACTED_DIR", "FO4_EXTRACTED_DIR"] {
        if std::env::var_os(var).is_none() {
            eprintln!("skipped: replay needs {var} (extracted game data)");
            return None;
        }
    }
    Some(PathBuf::from(dir).join("b5"))
}

#[derive(Clone, Debug)]
pub struct Inputs {
    pub source_data: PathBuf,
    pub fo76_install: PathBuf,
    pub source_plugin: PathBuf,
    pub fo4_data: PathBuf,
    pub fo4_extracted: PathBuf,
    pub dist: PathBuf,
}

impl Inputs {
    fn captured() -> Self {
        let fo76_install = PathBuf::from(r"C:\Games\Fallout76");
        Self {
            source_data: PathBuf::from(std::env::var_os("FO76_EXTRACTED_DIR").unwrap_or_default()),
            source_plugin: fo76_install.join("Data").join("SeventySix.esm"),
            fo76_install,
            fo4_data: PathBuf::from(r"C:\Games\Fallout 4\Data"),
            fo4_extracted: PathBuf::from(std::env::var_os("FO4_EXTRACTED_DIR").unwrap_or_default()),
            dist: PathBuf::from(std::env::var_os("MK_REPO_ROOT").unwrap_or_default()).join("dist/BACUP/mods/SeventySix"),
        }
    }

    /// The source plugin as the post stages open it (once per run, with the extracted strings).
    pub fn source(&self) -> bacup_driver::catalogs::source::Plugin {
        let strings = [self.source_data.join("strings"), self.source_plugin.parent().unwrap().join("strings")];
        bacup_driver::catalogs::source::Plugin::load_with_strings(&self.source_plugin, "fo76", &strings).unwrap()
    }

    pub fn source_sha256(&self) -> String {
        bacup_driver::catalogs::source::sha256_file(&self.source_plugin).unwrap()
    }

    fn tokens(&self) -> Vec<(&'static str, PathBuf)> {
        vec![
            ("<source_plugin>", self.source_plugin.clone()),
            ("<source_data>", self.source_data.clone()),
            ("<fo76_install>", self.fo76_install.clone()),
            ("<fo4_data>", self.fo4_data.clone()),
            ("<fo4_extracted>", self.fo4_extracted.clone()),
            ("<dist>", self.dist.clone()),
        ]
    }

    /// `<source_data>/interface/x` -> real path; `None` for unknown tokens.
    pub fn detokenise(&self, text: &str) -> Option<PathBuf> {
        for (token, path) in self.tokens() {
            if let Some(rest) = text.strip_prefix(token) {
                return Some(PathBuf::from(format!("{}{}", path.display(), rest.replace('/', "\\"))));
            }
        }
        if text.starts_with('<') { None } else { Some(PathBuf::from(text)) }
    }
}

fn read_tsv(path: &Path) -> Vec<Vec<String>> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| line.split('\t').map(str::to_string).collect())
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn blake3_file(path: &Path) -> std::io::Result<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(BufReader::with_capacity(1 << 20, fs::File::open(path)?))?;
    Ok(hasher.finalize().to_hex().to_string())
}

pub fn copy_tree(from: &Path, to: &Path) {
    for entry in walkdir::WalkDir::new(from).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        let target = to.join(entry.path().strip_prefix(from).unwrap());
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(entry.path(), target).unwrap();
    }
}

pub struct Step {
    pub name: String,
    root: PathBuf,
    dir: PathBuf,
    inputs: Inputs,
    seeded: RefCell<HashMap<String, ()>>,
    substitutions: RefCell<Vec<String>>,
}

impl Step {
    /// `None` when `MK_PARITY_DIR` is unset. `name` is the full directory name (`27_legendary_perks`)
    /// or the part after the number; panics when the variable is set and no step matches.
    pub fn load(name: &str) -> Option<Step> {
        let root = parity_root()?;
        Some(Self::open(&root, name))
    }

    pub fn open(root: &Path, name: &str) -> Step {
        let steps = root.join("steps");
        let found = fs::read_dir(&steps)
            .unwrap_or_else(|e| panic!("steps directory {} unreadable ({e}); has it been captured?", steps.display()))
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .find(|dir| {
                dir == name
                    || dir.split_once('_').is_some_and(|(number, rest)| {
                        number.chars().all(|c| c.is_ascii_digit()) && rest == name
                    })
            })
            .unwrap_or_else(|| panic!("golden step `{name}` not found under {}", steps.display()));
        Step {
            dir: steps.join(&found),
            name: found,
            root: root.to_path_buf(),
            inputs: Inputs::captured(),
            seeded: RefCell::default(),
            substitutions: RefCell::default(),
        }
    }

    pub fn inputs(&self) -> &Inputs {
        &self.inputs
    }

    pub fn result_json(&self) -> Value {
        let path = self.dir.join("result.json");
        serde_json::from_slice(&fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    pub fn returned(&self) -> Value {
        self.result_json()["returned"].clone()
    }

    /// `"ExceptionType: message"` when the goldens raised.
    pub fn expected_error(&self) -> Option<String> {
        self.result_json()["error"].as_str().map(str::to_string)
    }

    pub fn heavy(&self) -> bool {
        self.result_json()["heavy"].as_bool().unwrap_or(false)
    }

    pub fn log(&self) -> String {
        fs::read_to_string(self.dir.join("log.txt")).unwrap_or_default()
    }

    /// Fails with a "source drifted" message when any file the goldens read outside the mod has
    /// changed since the capture (the golden is then stale, not the port wrong).
    pub fn check_reads(&self) {
        let mut drift = Vec::new();
        for row in read_tsv(&self.dir.join("reads.tsv")) {
            let [shown, size, digest, ..] = row.as_slice() else { continue };
            let Some(path) = self.inputs.detokenise(shown) else { continue };
            match (fs::metadata(&path), size.parse::<u64>()) {
                (Ok(meta), Ok(expected)) if meta.len() == expected => {
                    if blake3_file(&path).ok().as_deref() != Some(digest.as_str()) {
                        drift.push(format!("{shown}: content changed"));
                    }
                }
                (Ok(meta), _) => drift.push(format!("{shown}: size {} != captured {size}", meta.len())),
                (Err(_), _) => drift.push(format!("{shown}: missing")),
            }
        }
        assert!(
            drift.is_empty(),
            "source drifted since the capture (step {}); recapture the golden:\n{}",
            self.name,
            drift.join("\n")
        );
    }

    /// Places `fixture/seed/**`, then every file an earlier step produced that this step read
    /// (`prior.tsv`), into `mod_dir`; each is checked against the captured BLAKE3.
    pub fn seed(&self, mod_dir: &Path) {
        let seed = self.root.join("fixture").join("seed");
        if seed.is_dir() {
            copy_tree(&seed, mod_dir);
        }
        let steps = self.root.join("steps");
        let plugins = self.root.parent().unwrap().join("regen").join("g1").join("full").join("plugins");
        for row in read_tsv(&self.dir.join("prior.tsv")) {
            let [rel, _size, prior_digest, writer, ..] = row.as_slice() else { continue };
            // prior.tsv holds the POST-step hash for files this step also rewrites, so the pre-step
            // state is the latest earlier step's output for that path.
            let (source, digest, origin) = match self.latest_earlier_writer(rel) {
                Some((step, digest)) => (steps.join(&step).join("out").join(rel), digest, step),
                None => {
                    let source = match writer.as_str() {
                        "initial" => plugins.join(rel),
                        "seed" => seed.join(rel),
                        step => steps.join(step).join("out").join(rel),
                    };
                    (source, prior_digest.clone(), writer.clone())
                }
            };
            let target = mod_dir.join(rel);
            if source.is_file() {
                fs::create_dir_all(target.parent().unwrap()).unwrap();
                fs::copy(&source, &target).unwrap();
            }
            assert_eq!(
                blake3_file(&target).ok().as_deref(),
                Some(digest.as_str()),
                "seed {rel} (written by {origin}) does not match the captured hash"
            );
        }
        let mut snapshot = HashMap::new();
        for entry in walkdir::WalkDir::new(mod_dir).into_iter().filter_map(Result::ok) {
            if entry.file_type().is_file() {
                let rel = entry.path().strip_prefix(mod_dir).unwrap().to_string_lossy().replace('\\', "/");
                snapshot.insert(rel.to_lowercase(), ());
            }
        }
        *self.seeded.borrow_mut() = snapshot;
    }

    /// (step dir, BLAKE3) of the latest step before this one (steps.json order) whose changed.tsv lists `rel`.
    fn latest_earlier_writer(&self, rel: &str) -> Option<(String, String)> {
        let order: Vec<Value> = serde_json::from_slice(&fs::read(self.root.join("steps.json")).ok()?).ok()?;
        let names: Vec<&str> = order.iter().filter_map(|entry| entry["step"].as_str()).collect();
        let me = names.iter().position(|name| *name == self.name)?;
        names[..me].iter().rev().find_map(|earlier| {
            read_tsv(&self.root.join("steps").join(earlier).join("changed.tsv"))
                .into_iter()
                .find(|row| row.first().is_some_and(|p| p.eq_ignore_ascii_case(rel)))
                .and_then(|row| Some((earlier.to_string(), row.get(2)?.clone())))
        })
    }

    /// Hash-field substitutions `compare` applied (actual hash -> golden hash, with the SWF path);
    /// each is also printed to stderr when applied.
    pub fn hash_substitutions(&self) -> Vec<String> {
        self.substitutions.borrow().clone()
    }

    /// Differences between the port's run and the golden; empty when equal. `result` is what the
    /// converter returned. Compares the returned dict (paths tokenised, timing keys zeroed) and every
    /// file in `changed.tsv`: SWF after decompression, DDS bytes then decoded pixels, the rest bytes.
    /// Files `seed` did not place that the golden does not list are reported as unexpected.
    pub fn compare(&self, mod_dir: &Path, result: &Value) -> Vec<String> {
        let mut diffs = Vec::new();
        let nondeterministic = self.nondeterministic();
        let hashes = self.swf_hash_map(mod_dir, &nondeterministic);
        let mut applied = Applied::new();
        let mut expected = self.returned();
        zero_timing(&mut expected);

        let mut actual = self.normalise(result, mod_dir);
        substitute_hashes(&mut actual, &hashes, &mut applied);
        diffs.extend(parity::json_diff(&expected, &actual).into_iter().map(|d| format!("result {d}")));

        let mut listed = BTreeMap::new();
        for row in read_tsv(&self.dir.join("changed.tsv")) {
            let Some(rel) = row.first() else { continue };
            listed.insert(rel.to_lowercase(), rel.clone());
            let golden = self.dir.join("out").join(rel);
            let Ok(actual_bytes) = fs::read(mod_dir.join(rel)) else {
                diffs.push(format!("{rel}: not written"));
                continue;
            };
            let golden_bytes = fs::read(&golden).unwrap_or_else(|e| panic!("{}: {e}", golden.display()));
            let comparator = nondeterministic.get(&rel.to_lowercase()).map(String::as_str);
            if let Some(difference) = compare_file(rel, &golden_bytes, &actual_bytes, comparator, &hashes, &mut applied)
            {
                diffs.push(difference);
            }
        }
        for (actual, (golden, swf)) in applied {
            let note = format!("hash field {actual} -> {golden} (decompressed-equal SWF {swf})");
            eprintln!("b5 harness: substituted {note}");
            self.substitutions.borrow_mut().push(note);
        }

        let before = self.seeded.borrow();
        for entry in walkdir::WalkDir::new(mod_dir).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = entry.path().strip_prefix(mod_dir).unwrap().to_string_lossy().replace('\\', "/");
            let key = rel.to_lowercase();
            if !before.contains_key(&key) && !listed.contains_key(&key) {
                diffs.push(format!("{rel}: written but not in the golden"));
            }
        }
        if !diffs.is_empty() && std::env::var_os("MK_BLESS").is_some() {
            self.bless(mod_dir, result);
            return Vec::new();
        }
        diffs
    }

    /// `MK_BLESS=1`: rewrites this step's golden from the port's run. Every file it overwrites is first
    /// copied to `$MK_BLESS_BACKUP/<step>/` and listed on stderr.
    fn bless(&self, mod_dir: &Path, result: &Value) {
        let backup = PathBuf::from(std::env::var_os("MK_BLESS_BACKUP").expect("MK_BLESS_BACKUP")).join(&self.name);
        let save = |path: &Path| {
            let target = backup.join(path.strip_prefix(&self.dir).unwrap());
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(path, &target).unwrap();
            eprintln!("b5 bless: rewrote {}", path.display());
        };
        let changed_path = self.dir.join("changed.tsv");
        let rows = read_tsv(&changed_path);
        let mut out_rows = Vec::new();
        for mut row in rows {
            let rel = row[0].clone();
            let golden = self.dir.join("out").join(&rel);
            if let Ok(actual) = fs::read(mod_dir.join(&rel)) {
                if fs::read(&golden).ok().as_deref() != Some(actual.as_slice()) {
                    save(&golden);
                    fs::write(&golden, &actual).unwrap();
                    row[1] = actual.len().to_string();
                    row[2] = blake3_hex(&actual);
                }
            }
            out_rows.push(row.join("	"));
        }
        let mut expected = self.returned();
        zero_timing(&mut expected);
        let mut actual = self.normalise(result, mod_dir);
        if parity::json_diff(&expected, &actual).is_empty() {
            actual = self.returned();
        }
        let mut full = self.result_json();
        if full["returned"] != actual {
            save(&self.dir.join("result.json"));
            full["returned"] = actual;
            fs::write(self.dir.join("result.json"), serde_json::to_string_pretty(&full).unwrap() + "
").unwrap();
        }
        let old_changed = fs::read_to_string(&changed_path).unwrap();
        let new_changed = out_rows.join("
") + "
";
        if old_changed.replace("
", "
") != new_changed {
            save(&changed_path);
            fs::write(&changed_path, new_changed).unwrap();
        }
    }

    /// sha256/BLAKE3 of each changed SWF's actual file that passed the decompressed comparison but whose
    /// bytes differ from the golden -> (same hash of the golden file, rel path).
    fn swf_hash_map(&self, mod_dir: &Path, nondeterministic: &HashMap<String, String>) -> SwfHashes {
        let mut map = SwfHashes::new();
        for row in read_tsv(&self.dir.join("changed.tsv")) {
            let Some(rel) = row.first().filter(|rel| rel.to_ascii_lowercase().ends_with(".swf")) else { continue };
            if nondeterministic.contains_key(&rel.to_lowercase()) {
                continue;
            }
            let (Ok(golden), Ok(actual)) = (fs::read(self.dir.join("out").join(rel)), fs::read(mod_dir.join(rel))) else {
                continue;
            };
            if golden != actual && swf_equal(&golden, &actual).is_ok() {
                map.insert(sha256_hex(&actual), (sha256_hex(&golden), rel.clone()));
                map.insert(blake3_hex(&actual), (blake3_hex(&golden), rel.clone()));
            }
        }
        map
    }

    /// lowercase relative path -> fallback comparator, for this step's files that differ between
    /// the two golden runs.
    fn nondeterministic(&self) -> HashMap<String, String> {
        read_tsv(&self.root.join("nondeterministic.tsv"))
            .into_iter()
            .filter(|row| row.first() == Some(&self.name))
            .filter_map(|row| {
                let rel = row.get(1)?.strip_prefix("out/")?.to_lowercase();
                Some((rel, row.get(5).cloned().unwrap_or_default()))
            })
            .collect()
    }

    /// Rewrites machine paths in a returned value the way the capture did: backslashes
    /// become `/` in Windows paths, then known roots become tokens.
    pub fn normalise(&self, value: &Value, mod_dir: &Path) -> Value {
        let mut tokens: Vec<(String, String)> = vec![(slashed(&mod_dir.to_string_lossy()), "<mod>".into())];
        tokens.extend(self.inputs.tokens().into_iter().map(|(t, p)| (slashed(&p.to_string_lossy()), t.to_string())));
        tokens.sort_by_key(|(path, _)| std::cmp::Reverse(path.len()));
        let mut out = normalise_value(value, &tokens);
        zero_timing(&mut out);
        out
    }
}

fn slashed(text: &str) -> String {
    text.replace('\\', "/")
}

fn normalise_value(value: &Value, tokens: &[(String, String)]) -> Value {
    match value {
        Value::String(text) => {
            let mut text = if text.get(..3).is_some_and(|head| head.contains(':')) && text.contains('\\') {
                slashed(text)
            } else {
                text.clone()
            };
            for (path, token) in tokens {
                let (lower, needle) = (text.to_ascii_lowercase(), path.to_ascii_lowercase());
                if let Some(at) = lower.find(&needle) {
                    text.replace_range(at..at + needle.len(), token);
                }
            }
            Value::String(text)
        }
        Value::Array(items) => Value::Array(items.iter().map(|item| normalise_value(item, tokens)).collect()),
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), normalise_value(v, tokens))).collect())
        }
        other => other.clone(),
    }
}

/// `*seconds*` / `*_ms` numeric values are 0 in the golden.
fn zero_timing(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map.iter_mut() {
                if (key.ends_with("_ms") || key.contains("seconds")) && inner.is_number() {
                    *inner = Value::from(0);
                } else {
                    zero_timing(inner);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(zero_timing),
        _ => {}
    }
}

fn first_difference(expected: &[u8], actual: &[u8]) -> String {
    let at = expected.iter().zip(actual).position(|(a, b)| a != b).unwrap_or(expected.len().min(actual.len()));
    format!("golden {} bytes, got {} bytes, first difference at offset {at}", expected.len(), actual.len())
}

fn swf_equal(expected: &[u8], actual: &[u8]) -> Result<(), String> {
    let (a, b) = (swf_native::container::decompress(expected)?, swf_native::container::decompress(actual)?);
    if a.version == b.version && a.body == b.body { Ok(()) } else { Err(first_difference(&a.body, &b.body)) }
}

fn dds_equal(expected: &[u8], actual: &[u8]) -> Result<(), String> {
    let (a, b) = (
        directxtex_native::read_dds_rgba_image_bytes(expected)?,
        directxtex_native::read_dds_rgba_image_bytes(actual)?,
    );
    if (a.width, a.height) != (b.width, b.height) {
        return Err(format!("{}x{} != {}x{}", a.width, a.height, b.width, b.height));
    }
    if a.rgba == b.rgba {
        Ok(())
    } else {
        Err(format!("decoded pixels differ: {}", first_difference(&a.rgba, &b.rgba)))
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

type SwfHashes = HashMap<String, (String, String)>;
type Applied = BTreeMap<String, (String, String)>;

/// Replaces actual string values equal to the hash of a decompressed-equal recompressed SWF with the
/// golden file's hash (keyed on the value, not the field name); a value already equal to the golden
/// one is left alone. Every replacement lands in `applied` (actual hash -> golden hash).
/// Bundled-resource hashes never match a changed SWF, so they stay exact.
fn substitute_hashes(value: &mut Value, hashes: &SwfHashes, applied: &mut Applied) {
    match value {
        Value::String(text) => {
            if let Some((actual, swf)) = hashes.get(text.as_str()) {
                applied.insert(text.clone(), (actual.clone(), swf.clone()));
                *text = actual.clone();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| substitute_hashes(item, hashes, applied)),
        Value::Object(map) => map.values_mut().for_each(|item| substitute_hashes(item, hashes, applied)),
        _ => {}
    }
}

fn json_equal(expected: &[u8], actual: &[u8], zero: bool, hashes: &SwfHashes, applied: &mut Applied) -> Result<(), String> {
    let parse = |bytes: &[u8]| -> Result<Value, String> {
        let mut value: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if zero {
            zero_timing(&mut value);
        }
        Ok(value)
    };
    let mut actual = parse(actual)?;
    substitute_hashes(&mut actual, hashes, applied);
    let diffs = parity::json_diff(&parse(expected)?, &actual);
    if diffs.is_empty() { Ok(()) } else { Err(diffs.join("; ")) }
}

/// `None` when equal. `fallback` is the comparator `nondeterministic.tsv` names for files that
/// differ between two runs ("bytes" means no usable comparator: skipped).
fn compare_file(
    rel: &str,
    expected: &[u8],
    actual: &[u8],
    fallback: Option<&str>,
    hashes: &SwfHashes,
    applied: &mut Applied,
) -> Option<String> {
    let extension = rel.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let outcome = match (fallback, extension.as_str()) {
        (Some("bytes" | ""), _) => return None,
        (Some("json-ignoring-timing-keys"), _) => json_equal(expected, actual, true, hashes, applied),
        (_, "swf") => swf_equal(expected, actual),
        (_, "dds") if expected != actual => dds_equal(expected, actual),
        (_, "json") if expected != actual && !hashes.is_empty() => json_equal(expected, actual, false, hashes, applied),
        _ if expected == actual => Ok(()),
        _ => Err(first_difference(expected, actual)),
    };
    outcome.err().map(|reason| format!("{rel}: {reason}"))
}
