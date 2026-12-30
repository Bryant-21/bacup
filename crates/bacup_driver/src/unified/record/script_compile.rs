//! The native compiler is `papyrus_core::compiler`; the type universe comes from `conversion_native::script_headers`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use conversion_native::phase::LogLevel as ConversionLogLevel;
use conversion_native::script_conversion::{
    ExeCompile, Resolution, assert_healthy, compile_exe_batch, compile_exe_one, fusion_papyrus_import_root, relative_path,
};
use conversion_native::script_headers;
use conversion_native::target_assets::TargetAssetStore;
use papyrus_core::resolver::Diagnostic;
use papyrus_core::{compiler, corpus, profile::Game};

use crate::api::{LogLevel, PapyrusCompiler};
use crate::catalogs::companions::{companion_pex_root, script_companion_mods};
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::events::Runner;

pub struct ScriptCompileEnv<'a> {
    pub mod_path: &'a Path,
    pub source_game: &'a str,
    pub target_game: &'a str,
    pub target_data_dir: Option<&'a Path>,
    pub target_extracted_dir: Option<&'a Path>,
    pub output_root: &'a Path,
    pub target_store: Option<&'a TargetAssetStore>,
    /// Where `companion_pex_root` starts walking up (the executable's directory).
    pub companion_search_start: &'a Path,
    pub selector: PapyrusCompiler,
    /// The converted masters' script sources (a user mod's scripts read its base quests' script properties).
    pub base_script_roots: Vec<PathBuf>,
}

struct Prepared {
    import_roots: Vec<PathBuf>,
    flags_file: Option<PathBuf>,
}

type UniverseCache = Option<Arc<Prepared>>;

/// One compile session: caches the type universe and companion headers.
pub struct ScriptCompiler<'a> {
    env: ScriptCompileEnv<'a>,
    runner: &'a Runner<'a>,
    universe: Mutex<Option<UniverseCache>>,
    companion_headers: Mutex<Option<Vec<PathBuf>>>,
}

fn resolution(name: &str, status: &str, pex_path: Option<PathBuf>, message: impl Into<String>) -> Resolution {
    Resolution { script_name: name.to_owned(), status: status.to_owned(), pex_path, message: message.into() }
}

fn all(names: &[String], status: &str, message: &str) -> Vec<(String, Resolution)> {
    names.iter().map(|n| (n.clone(), resolution(n, status, None, message))).collect()
}

fn dedupe_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    paths.into_iter().filter(|p| seen.insert(p.to_string_lossy().replace('\\', "/").to_lowercase())).collect()
}

fn level(name: &str) -> LogLevel {
    match name {
        "WARN" | "WARNING" => LogLevel::Warn,
        "ERROR" => LogLevel::Error,
        "DEBUG" => LogLevel::Debug,
        _ => LogLevel::Info,
    }
}

fn read_text(path: &Path) -> Result<String, String> {
    source_vfs::read_to_string(path).map(|s| s.replace("\r\n", "\n").replace('\r', "\n")).map_err(|e| e.to_string())
}

fn game_of(name: &str) -> Option<Game> {
    match name.to_lowercase().as_str() {
        "fo4" => Some(Game::Fo4),
        "skyrimse" => Some(Game::SkyrimSe),
        "starfield" => Some(Game::Starfield),
        _ => None,
    }
}

/// First three diagnostics as `line:col: message`.
pub fn native_diagnostics_message(diagnostics: &[Diagnostic]) -> String {
    if diagnostics.is_empty() {
        return "native compiler returned no output".to_owned();
    }
    diagnostics.iter().take(3).map(|d| format!("{}:{}: {}", d.line, d.col, d.message)).collect::<Vec<_>>().join("; ")
}

/// A dead toolchain aborts instead of stripping every VMAD.
pub fn assert_script_toolchain_healthy(resolutions: &[Resolution]) -> UnifiedResult<()> {
    assert_healthy(resolutions.iter().cloned()).map_err(|error| UnifiedError::Invalid(error.to_string()))
}

pub fn remove_generated_script_outputs(mod_path: &Path, script_name: &str) -> Vec<String> {
    let mut errors = Vec::new();
    for (root, ext) in [(mod_path.join("Scripts/Source/User"), "psc"), (mod_path.join("data/Scripts"), "pex")] {
        let path = root.join(relative_path(script_name, ext));
        if source_vfs::is_file(&path)
            && let Err(e) = fs::remove_file(&path)
        {
            errors.push(format!("{}: {e}", path.display()));
        }
    }
    errors
}

fn par_map<T: Send>(names: &[String], workers: usize, f: impl Fn(&str) -> T + Sync) -> Vec<T> {
    if workers <= 1 || names.len() <= 1 {
        return names.iter().map(|n| f(n)).collect();
    }
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<T>>> = names.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..workers.min(names.len()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(name) = names.get(i) else { break };
                    *slots[i].lock().unwrap() = Some(f(name));
                }
            });
        }
    });
    slots.into_iter().map(|s| s.into_inner().unwrap().unwrap()).collect()
}

impl<'a> ScriptCompiler<'a> {
    pub fn new(env: ScriptCompileEnv<'a>, runner: &'a Runner) -> Self {
        Self { env, runner, universe: Mutex::new(None), companion_headers: Mutex::new(None) }
    }

    fn psc_root(&self) -> PathBuf {
        self.env.mod_path.join("Scripts/Source/User")
    }

    fn output_root(&self) -> PathBuf {
        self.env.mod_path.join("data/Scripts")
    }

    fn log(&self, lvl: LogLevel, message: &str) {
        self.runner.emit_log(lvl, message);
    }

    pub fn companion_type_headers(&self) -> UnifiedResult<Vec<PathBuf>> {
        let mut cached = self.companion_headers.lock().unwrap();
        if cached.is_none() {
            let mut roots = Vec::new();
            // FusionPapyrus source, for the optional-argument defaults generated headers (read from PEX) lose.
            let fusion = fusion_papyrus_import_root(self.env.companion_search_start)
                .or_else(|| fusion_papyrus_import_root(self.env.mod_path));
            let companions = script_companion_mods(self.env.source_game, self.env.target_game);
            for companion in companions.iter().copied() {
                if companion == crate::catalogs::companions::FUSION_PAPYRUS_MOD && fusion.is_some() {
                    continue;
                }
                // A dev bacup-regen copied outside the checkout still finds the repo's companion via the output mod.
                let pex_root = companion_pex_root(self.env.companion_search_start, companion)
                    .or_else(|| companion_pex_root(self.env.mod_path, companion));
                let Some(pex_root) = pex_root else {
                    self.log(
                        LogLevel::Warn,
                        &format!(
                            "[Scripts] {companion} scripts are missing from this BACUP build; scripts typed against its classes will not compile"
                        ),
                    );
                    continue;
                };
                let out = self.env.output_root.join("Scripts/CompanionHeaders").join(companion);
                for (lvl, msg) in script_headers::ensure_headers(&pex_root, &out).map_err(|error| UnifiedError::Native(error.to_string()))? {
                    self.log(level(&lvl), &msg);
                }
                roots.push(out);
            }
            // Converted FO76 scripts call Fusion:FO76 (FusionPapyrus): its source is an import root.
            if self.env.source_game == "fo76" && fusion.is_none() {
                self.log(LogLevel::Warn, "[Scripts] FusionPapyrus scripts are missing from this BACUP build; scripts calling Fusion:FO76 will not compile");
            }
            if self.env.source_game == "fo76" || companions.contains(&crate::catalogs::companions::FUSION_PAPYRUS_MOD) {
                roots.extend(fusion);
            }
            roots.extend(self.env.base_script_roots.iter().cloned());
            *cached = Some(roots);
        }
        Ok(cached.clone().unwrap_or_default())
    }

    fn prepared_universe(&self) -> UnifiedResult<Option<Arc<Prepared>>> {
        let mut cached = self.universe.lock().unwrap();
        if let Some(prepared) = cached.as_ref() {
            return Ok(prepared.clone());
        }
        let extracted = self.env.target_extracted_dir.filter(|p| source_vfs::is_dir(&p));
        let bundled = corpus::bundled_corpus_root(self.env.target_game).ok().flatten();
        let prep = script_headers::prepare_headers(
            extracted,
            self.env.target_data_dir,
            self.env.output_root,
            bundled.as_deref(),
            self.env.target_store,
            self.env.target_game,
        )
        .map_err(|error| UnifiedError::Native(error.to_string()))?;
        for (lvl, msg) in &prep.logs {
            self.log(level(lvl), msg);
        }
        let prepared = (!prep.import_roots.is_empty())
            .then(|| Arc::new(Prepared { import_roots: prep.import_roots, flags_file: prep.flags_file }));
        *cached = Some(prepared.clone());
        Ok(prepared)
    }

    /// The header-only source root, or `None` without any corpus.
    pub fn papyrus_type_universe(&self) -> UnifiedResult<Option<PathBuf>> {
        Ok(self.prepared_universe()?.map(|p| p.import_roots[0].clone()))
    }

    /// Type universe, bundled corpus, then companion headers.
    pub fn papyrus_import_roots(&self) -> UnifiedResult<Vec<PathBuf>> {
        let Some(prepared) = self.prepared_universe()? else { return Ok(Vec::new()) };
        let mut roots = prepared.import_roots.clone();
        roots.extend(self.companion_type_headers()?);
        Ok(dedupe_paths(roots))
    }

    pub fn compile_decompiled_scripts(
        &self,
        script_names: &[String],
        workers: usize,
        psc_paths: Option<&HashMap<String, PathBuf>>,
    ) -> UnifiedResult<Vec<(String, Resolution)>> {
        if script_names.is_empty() {
            return Ok(Vec::new());
        }
        match self.env.selector {
            PapyrusCompiler::ExeBatch => self.compile_scripts_batch(script_names),
            PapyrusCompiler::Native => self.compile_scripts_native(script_names, workers, psc_paths),
            PapyrusCompiler::Exe => Ok(par_map(script_names, workers, |name| {
                (name.to_owned(), self.compile_script_exe(name, false))
            })),
        }
    }

    pub fn compile_scripts_native(
        &self,
        script_names: &[String],
        workers: usize,
        psc_paths: Option<&HashMap<String, PathBuf>>,
    ) -> UnifiedResult<Vec<(String, Resolution)>> {
        let psc_root = self.psc_root();
        let output_root = self.output_root();
        crate::util::named_fs::create_dir_all(&output_root)?;
        let Some(prepared) = self.prepared_universe()? else {
            return Ok(all(
                script_names,
                "compiler_unavailable",
                "no Fallout 4 script corpus found in the game's loose scripts or its archives; the Papyrus type universe is built from those .pex",
            ));
        };
        let imports: Vec<String> =
            dedupe_paths(std::iter::once(psc_root.clone()).chain(self.papyrus_import_roots()?))
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
        let flags = prepared.flags_file.as_ref().map(|p| p.to_string_lossy().into_owned()).or_else(|| {
            mk_core::game_profiles::get_profile(self.env.target_game)
                .and_then(|p| p.papyrus_flags)
                .map(str::to_owned)
        });
        let game = game_of(self.env.target_game);
        self.log(LogLevel::Info, &format!("[Scripts] native-compiling {} script(s)", script_names.len()));

        Ok(par_map(script_names, workers, |name| {
            let psc_path = psc_paths
                .and_then(|m| m.get(name).cloned())
                .unwrap_or_else(|| psc_root.join(relative_path(name, "psc")));
            let fail = |m: String| (name.to_owned(), resolution(name, "compile_failed", None, m));
            let Ok(relative) = psc_path.strip_prefix(&psc_root) else {
                return fail(format!("source is outside {}: {}", psc_root.display(), psc_path.display()));
            };
            let output_pex = output_root.join(relative).with_extension("pex");
            if source_vfs::is_file(&output_pex)
                && let Err(e) = fs::remove_file(&output_pex)
            {
                return fail(format!("could not remove stale output {}: {e}", output_pex.display()));
            }
            if !source_vfs::is_file(&psc_path) {
                return fail(format!("missing source {}", psc_path.display()));
            }
            let source = match read_text(&psc_path) {
                Ok(s) => s,
                Err(e) => return fail(e),
            };
            let Some(game) = game else {
                return fail(format!("unknown game {}", self.env.target_game.to_lowercase()));
            };
            let result = compiler::compile_source_with_path(
                &source,
                &imports,
                game,
                flags.as_deref(),
                Some(&psc_path.to_string_lossy()),
            );
            let Some(bytes) = result.pex_bytes.filter(|_| result.ok) else {
                return fail(native_diagnostics_message(&result.diagnostics));
            };
            let written = output_pex
                .parent()
                .map_or(Ok(()), fs::create_dir_all)
                .and_then(|()| fs::write(&output_pex, bytes));
            match written {
                Ok(()) => (name.to_owned(), resolution(name, "compiled", Some(output_pex), "")),
                Err(e) => fail(e.to_string()),
            }
        }))
    }

    fn exe_env<'b>(
        &'b self,
        roots: &'b [PathBuf],
        cancel: &'b AtomicBool,
        log: &'b (dyn Fn(ConversionLogLevel, String) + Sync),
    ) -> ExeCompile<'b> {
        ExeCompile {
            mod_path: self.env.mod_path,
            target_data_dir: self.env.target_data_dir,
            target_game: self.env.target_game,
            extra_import_roots: roots,
            cancel,
            log,
        }
    }

    fn exe_roots(&self) -> UnifiedResult<Vec<PathBuf>> {
        if self.env.source_game == "fo76" && self.env.target_game == "fo4" {
            self.companion_type_headers()
        } else {
            Ok(Vec::new())
        }
    }

    fn forward_log(&self, level: ConversionLogLevel, message: String) {
        let level = match level {
            ConversionLogLevel::Warn => LogLevel::Warn,
            ConversionLogLevel::Error => LogLevel::Error,
            ConversionLogLevel::Debug => LogLevel::Debug,
            _ => LogLevel::Info,
        };
        self.log(level, &message);
    }

    pub fn compile_script_exe(&self, name: &str, cleanup_on_failure: bool) -> Resolution {
        let roots = match self.exe_roots() {
            Ok(roots) => roots,
            Err(e) => return resolution(name, "compile_failed", None, e.message()),
        };
        let cancel = AtomicBool::new(false);
        let log = |l, m| self.forward_log(l, m);
        let result = compile_exe_one(&self.exe_env(&roots, &cancel, &log), name);
        if cleanup_on_failure && result.status != "compiled" {
            for error in remove_generated_script_outputs(self.env.mod_path, name) {
                self.log(LogLevel::Warn, &format!("[Scripts] failed to remove stale script output {error}"));
            }
        }
        result
    }

    /// Sources must already be under `Scripts/Source/User`: the shared batch does not stage `psc_paths`.
    pub fn compile_scripts_batch(&self, script_names: &[String]) -> UnifiedResult<Vec<(String, Resolution)>> {
        crate::util::named_fs::create_dir_all(self.output_root())?;
        let roots = self.exe_roots()?;
        let cancel = AtomicBool::new(false);
        let log = |l, m| self.forward_log(l, m);
        self.log(LogLevel::Info, &format!("[Scripts] batch-compiling {} script(s) in one process", script_names.len()));
        let results = compile_exe_batch(&self.exe_env(&roots, &cancel, &log), script_names);
        Ok(script_names.iter().cloned().zip(results).collect())
    }
}
