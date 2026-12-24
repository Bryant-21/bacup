//! The plugins the Tales and catalog post stages read, each opened once per run: the FO76 source (with its extracted
//! strings) and its sha256, the converted plugin, and Fallout 4's masters by path. Also the one output sink the stages
//! declare into, so a stage rewriting an earlier stage's file sees its receipt.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use regen_core::{ArchiveSink, Sink};

use crate::catalogs::source::{CatalogError, Plugin, Result, sha256_file};
use crate::model::models::{ConversionContext, PluginPortRequest};

type Opened<T> = OnceLock<std::result::Result<T, String>>;

pub struct PostInputs {
    source_path: Option<PathBuf>,
    source_strings: Vec<PathBuf>,
    converted_path: PathBuf,
    source: Opened<Plugin>,
    source_sha256: Opened<String>,
    converted: Opened<Plugin>,
    targets: Mutex<HashMap<PathBuf, Arc<Plugin>>>,
    sink: OnceLock<Sink>,
}

fn settled<T>(slot: &Opened<T>, open: impl FnOnce() -> Result<T>) -> Result<&T> {
    slot.get_or_init(|| open().map_err(|error| error.to_string())).as_ref().map_err(|error| CatalogError::Invalid(error.clone()))
}

impl PostInputs {
    pub fn new(request: &PluginPortRequest, ctx: &ConversionContext) -> Self {
        let source_path = request.source_plugins.first().cloned();
        // The source snapshot has no sibling strings, so a plain open resolves no names; every stage reads this view.
        let source_strings = ctx
            .source_data_dir
            .iter()
            .map(|root| root.join("strings"))
            .chain(source_path.iter().map(|plugin| plugin.parent().unwrap_or(Path::new("")).join("strings")))
            .collect();
        Self {
            source_path,
            source_strings,
            converted_path: ctx.mod_path.join(&ctx.output_plugin_name),
            source: OnceLock::new(),
            source_sha256: OnceLock::new(),
            converted: OnceLock::new(),
            targets: Mutex::new(HashMap::new()),
            sink: OnceLock::new(),
        }
    }

    fn source_path(&self) -> Result<&Path> {
        self.source_path.as_deref().ok_or_else(|| CatalogError::Invalid("the request names no source plugin".into()))
    }

    pub fn source(&self) -> Result<&Plugin> {
        settled(&self.source, || Plugin::load_with_strings(self.source_path()?, "fo76", &self.source_strings))
    }

    pub fn source_sha256(&self) -> Result<&str> {
        settled(&self.source_sha256, || sha256_file(self.source_path()?)).map(String::as_str)
    }

    pub fn converted(&self) -> Result<&Plugin> {
        settled(&self.converted, || Plugin::load(&self.converted_path, "fo4"))
    }

    /// The run's sink over `data_root`; `archive` is read on first use only.
    pub fn sink(&self, data_root: &Path, archive: Option<Arc<dyn ArchiveSink>>) -> &Sink {
        self.sink.get_or_init(|| Sink::new(data_root.to_path_buf(), archive))
    }

    pub fn target(&self, path: &Path) -> Result<Arc<Plugin>> {
        let mut targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(plugin) = targets.get(path) {
            return Ok(plugin.clone());
        }
        let plugin = Arc::new(Plugin::load(path, "fo4")?);
        targets.insert(path.to_path_buf(), plugin.clone());
        Ok(plugin)
    }
}
