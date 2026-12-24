use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{Map, Value};

use super::feature_document::{FeatureDocument, FeatureSource};
use super::types::{CatalogSaveError, Layer, MasterInfo, ModelError, Problem, Schemas};
use crate::catalog_io::catalog_path;
use crate::forms::FormSource;
use crate::schema::known_versions;

/// One opened plugin: its masters and, lazily, one `FeatureDocument` per catalog feature.
pub struct CatalogSession {
    pub plugin_path: PathBuf,
    pub plugin: String,
    pub forms: Option<Box<dyn FormSource>>,
    pub masters: Vec<MasterInfo>,
    search_dirs: Vec<PathBuf>,
    schemas: Rc<Schemas>,
    master_names: Vec<String>,
    features: Vec<FeatureDocument>,
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn read_masters(path: &Path) -> Result<Vec<String>, ModelError> {
    let not_a_plugin = || ModelError::NotAPlugin(path.display().to_string());
    let io_error = |e: std::io::Error| ModelError::Io(format!("{}: {e}", path.display()));
    let mut file = std::fs::File::open(path).map_err(io_error)?;
    let mut header = [0u8; 24];
    if file.read_exact(&mut header).is_err() || &header[..4] != b"TES4" {
        return Err(not_a_plugin());
    }
    let size = u32::from_le_bytes(header[4..8].try_into().expect("4 bytes")) as u64;
    let mut payload = Vec::new();
    file.take(size).read_to_end(&mut payload).map_err(io_error)?;
    let mut masters = Vec::new();
    let mut offset = 0;
    while offset + 6 <= payload.len() {
        let length = u16::from_le_bytes([payload[offset + 4], payload[offset + 5]]) as usize;
        if &payload[offset..offset + 4] == b"MAST" {
            let data = &payload[(offset + 6).min(payload.len())..(offset + 6 + length).min(payload.len())];
            let end = data.iter().rposition(|&b| b != 0).map_or(0, |at| at + 1);
            masters.push(String::from_utf8_lossy(&data[..end]).into_owned());
        }
        offset += 6 + length;
    }
    Ok(masters)
}

fn find_in_dir(directory: &Path, wanted: &str) -> Option<PathBuf> {
    let direct = directory.join(wanted);
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(directory).ok()?.flatten().map(|e| e.path()).find(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| same_name(n, wanted)))
}

fn find_plugin(directories: &[PathBuf], name: &str) -> Option<PathBuf> {
    directories.iter().filter(|d| d.is_dir()).find_map(|d| find_in_dir(d, name))
}

fn find_catalog(directory: &Path, feature: &str, plugin: &str) -> Option<PathBuf> {
    let wanted = directory.join(catalog_path(feature, plugin));
    if wanted.is_file() {
        return Some(wanted);
    }
    let parent = wanted.parent()?;
    if !parent.is_dir() {
        return None;
    }
    find_in_dir(parent, wanted.file_name()?.to_str()?)
}

fn python_repr(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Bool(false)) => "False".into(),
        Some(Value::String(text)) => format!("'{text}'"),
        Some(other) => other.to_string(),
    }
}

/// A catalog file as an object; a master's unreadable file is a non-blocking problem, the author's a blocking one.
fn read_json(feature: &str, file: &Path, schema: &Value, plugin: &str, blocking: bool) -> (Option<Map<String, Value>>, Option<Problem>) {
    let problem = |message: String| (None, Some(Problem::new(feature, None, None, message, blocking)));
    let parsed = std::fs::read(file)
        .map_err(|e| e.to_string())
        .and_then(|bytes| String::from_utf8(bytes).map_err(|e| e.to_string()))
        .and_then(|text| serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(|e| e.to_string()));
    let doc = match parsed {
        Ok(Value::Object(doc)) => doc,
        Ok(_) => return problem(format!("{plugin}: {} is not a JSON object", file.display())),
        Err(error) => return problem(format!("{plugin}: cannot read {}: {error}", file.display())),
    };
    let version = doc.get("version");
    if !known_versions(schema).iter().any(|known| Some(known) == version) {
        return problem(format!("{plugin}: unknown version {}, layer skipped", python_repr(version)));
    }
    (Some(doc), None)
}

impl CatalogSession {
    /// Search order for masters: the plugin's folder, the game Data folder, BACUP's output, then extra folders.
    pub fn open(
        plugin_path: &Path,
        data_dir: Option<&Path>,
        bacup_output_dir: Option<&Path>,
        extra_master_dirs: &[PathBuf],
        forms: Option<Box<dyn FormSource>>,
        schemas: Rc<Schemas>,
    ) -> Result<Self, ModelError> {
        let plugin = plugin_path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
        let mut search_dirs: Vec<PathBuf> = plugin_path.parent().map(Path::to_path_buf).into_iter().collect();
        search_dirs.extend(data_dir.into_iter().chain(bacup_output_dir).map(Path::to_path_buf));
        search_dirs.extend(extra_master_dirs.iter().cloned());
        let mut session = Self {
            plugin_path: plugin_path.to_path_buf(),
            plugin,
            forms,
            masters: Vec::new(),
            search_dirs,
            schemas,
            master_names: read_masters(plugin_path)?,
            features: Vec::new(),
        };
        session.resolve_masters();
        Ok(session)
    }

    fn resolve_masters(&mut self) {
        self.masters = self.master_names.iter().map(|name| MasterInfo { name: name.clone(), path: find_plugin(&self.search_dirs, name) }).collect();
    }

    pub fn missing_masters(&self) -> Vec<&str> {
        self.masters.iter().filter(|m| m.path.is_none()).map(|m| m.name.as_str()).collect()
    }

    /// Adds a folder to search for masters and re-reads every loaded feature's layers.
    pub fn add_master_folder(&mut self, path: &Path) {
        self.search_dirs.push(path.to_path_buf());
        self.resolve_masters();
        let reread: Vec<_> = self.features.iter().map(|f| self.read_layers(&f.name)).collect();
        for (document, (layers, problems)) in self.features.iter_mut().zip(reread) {
            document.set_layers(layers, problems);
        }
    }

    pub fn schemas(&self) -> &Rc<Schemas> {
        &self.schemas
    }

    pub fn features(&self) -> Vec<&str> {
        self.schemas.by_feature.keys().map(String::as_str).collect()
    }

    pub fn dirty_features(&self) -> Vec<&str> {
        self.features.iter().filter(|f| f.dirty()).map(|f| f.name.as_str()).collect()
    }

    pub fn loaded(&self, feature: &str) -> Option<&FeatureDocument> {
        self.features.iter().find(|f| f.name == feature)
    }

    pub fn feature(&mut self, name: &str) -> Result<&mut FeatureDocument, ModelError> {
        if let Some(at) = self.features.iter().position(|f| f.name == name) {
            return Ok(&mut self.features[at]);
        }
        let schema = self.schemas.by_feature.get(name).ok_or_else(|| ModelError::NoSuchName(name.to_owned()))?;
        let (layers, layer_problems) = self.read_layers(name);
        let plugin_dir = self.plugin_path.parent().unwrap_or(Path::new(""));
        let mut author_path = plugin_dir.join(catalog_path(name, &self.plugin));
        let (mut author_doc, mut author_problems) = (None, Vec::new());
        if let Some(file) = find_catalog(plugin_dir, name, &self.plugin) {
            let (doc, error) = read_json(name, &file, schema, &self.plugin, true);
            (author_path, author_doc, author_problems) = (file, doc, error.into_iter().collect());
        }
        let source = FeatureSource { plugin: self.plugin.clone(), author_path, layers, layer_problems, author_doc, author_problems };
        self.features.push(FeatureDocument::new(name, Rc::clone(&self.schemas), source)?);
        Ok(self.features.last_mut().expect("just pushed"))
    }

    fn read_layers(&self, feature: &str) -> (Vec<Layer>, Vec<Problem>) {
        let schema = &self.schemas.by_feature[feature];
        let (mut layers, mut problems) = (Vec::new(), Vec::new());
        for master in &self.masters {
            let Some(master_dir) = master.path.as_ref().and_then(|p| p.parent()) else { continue };
            let Some(file) = find_catalog(master_dir, feature, &master.name) else { continue };
            let (doc, error) = read_json(feature, &file, schema, &master.name, false);
            problems.extend(error);
            if let Some(doc) = doc {
                layers.push(Layer { plugin: master.name.clone(), path: file, doc });
            }
        }
        (layers, problems)
    }

    pub fn validate(&mut self, feature: &str) -> Result<Vec<Problem>, ModelError> {
        self.feature(feature)?;
        let document = self.loaded(feature).expect("loaded above");
        Ok(document.validate(self.forms.as_deref()))
    }

    /// Saves `feature` unless it has blocking problems, the plugin is its own master, or the target is a master's catalog.
    pub fn save(&mut self, feature: &str) -> Result<PathBuf, CatalogSaveError> {
        self.feature(feature).map_err(|e| CatalogSaveError::new(e.to_string()))?;
        let loaded: Vec<String> = self.features.iter().map(|f| f.name.clone()).collect();
        let (plugin, masters) = (&self.plugin, &self.masters);
        let guard = |target: &Path| guard_save(plugin, masters, &loaded, target);
        let forms = self.forms.as_deref();
        let at = self.features.iter().position(|f| f.name == feature).expect("loaded above");
        self.features[at].save(forms, &guard)
    }
}

fn guard_save(plugin: &str, masters: &[MasterInfo], loaded_features: &[String], target: &Path) -> Result<(), CatalogSaveError> {
    if masters.iter().any(|m| same_name(&m.name, plugin)) {
        return Err(CatalogSaveError::new(format!("{plugin} is one of its own masters; refusing to write a master's catalog")));
    }
    let resolved = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    for feature in loaded_features {
        for master in masters {
            let Some(master_dir) = master.path.as_ref().and_then(|p| p.parent()) else { continue };
            let Some(file) = find_catalog(master_dir, feature, &master.name) else { continue };
            if std::fs::canonicalize(&file).unwrap_or(file) == resolved {
                return Err(CatalogSaveError::new(format!("{} is the catalog of master {}", target.display(), master.name)));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod read_masters_tests {
    use super::read_masters;

    fn plugin_bytes(size_field: u32, payload: &[u8]) -> Vec<u8> {
        let mut bytes = b"TES4".to_vec();
        bytes.extend(size_field.to_le_bytes());
        bytes.extend([0u8; 16]);
        bytes.extend(payload);
        bytes
    }

    fn mast(name: &str) -> Vec<u8> {
        let data = [name.as_bytes(), &[0]].concat();
        [b"MAST".as_slice(), &(data.len() as u16).to_le_bytes(), &data].concat()
    }

    #[test]
    fn reads_only_the_header_and_ignores_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        let payload = mast("Base.esm");
        let mut bytes = plugin_bytes(payload.len() as u32, &payload);
        bytes.extend(vec![0xAB; 1 << 20]);
        let path = dir.path().join("a.esp");
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(read_masters(&path).unwrap(), ["Base.esm"]);
    }

    #[test]
    fn header_size_past_end_of_file_reads_what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.esp");
        std::fs::write(&path, plugin_bytes(10_000, &mast("Base.esm"))).unwrap();
        assert_eq!(read_masters(&path).unwrap(), ["Base.esm"]);
    }
}
