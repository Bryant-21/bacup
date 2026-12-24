//! Papyrus compile step of the deploy pipeline (`.psc` under `Scripts/Source/User` to `data/Scripts/*.pex`).

use crate::layout::resolve;
use crate::{BuildError, Emit};
use mk_core::game_profiles::get_profile;
use papyrus_core::{api, corpus};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use mk_core::process::command;
use std::time::{SystemTime, UNIX_EPOCH};
use walkdir::WalkDir;

fn msg<T>(text: impl Into<String>) -> Result<T, BuildError> {
    Err(BuildError::Message(text.into()))
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> BuildError + '_ {
    move |source| BuildError::Io { path: path.to_path_buf(), source }
}

fn read_json_list(path: &Path) -> Result<Value, BuildError> {
    let text = source_vfs::read_to_string(path).map_err(io_err(path))?;
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| BuildError::Message(format!("{}: {e}", path.display())))
}

fn is_psc(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("psc"))
}

/// Everything the caller supplies that would otherwise come from process-global state.
#[derive(Default)]
pub struct PapyrusOptions<'a> {
    pub verify_stock: bool,
    /// Expanded bundled type corpus for the game; archive expansion is the caller's job.
    pub bundled_corpus: Option<&'a Path>,
    /// Cache directory for headers synthesized from the install's loose `.pex`.
    pub header_cache: Option<&'a Path>,
}

pub struct StockRequest {
    pub compiler: PathBuf,
    pub game_root: PathBuf,
    pub imports: Vec<String>,
    pub flags: Option<String>,
}

pub type StockVerifier<'a> =
    &'a mut dyn FnMut(&[PathBuf], &StockRequest, Emit) -> Result<HashMap<PathBuf, Vec<u8>>, BuildError>;

/// Headers for the loose `.pex` in the install's `Data/Scripts`; `None` when there are none.
pub fn install_headers_root(
    game: &str,
    scripts_dir: &Path,
    cache: &Path,
) -> Result<Option<PathBuf>, BuildError> {
    if fs::read_dir(scripts_dir).is_err() {
        return Ok(None);
    }
    corpus::install_headers_root_in(game, scripts_dir, cache).map_err(BuildError::Message)
}

#[expect(clippy::disallowed_methods, reason = "the flags file goes to the external Papyrus compiler: needs a real file")]
pub fn verify_stock_sources(
    sources: &[PathBuf],
    request: &StockRequest,
    emit: Emit,
) -> Result<HashMap<PathBuf, Vec<u8>>, BuildError> {
    if !source_vfs::is_file(&request.compiler) {
        return msg(format!("Stock Papyrus compiler not found: {}", request.compiler.display()));
    }
    let unique = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let temporary = std::env::temp_dir().join(format!("modkit_stock_{}_{unique}", std::process::id()));
    let result = (|| {
        let mut compiled = HashMap::new();
        let imports = request
            .imports
            .iter()
            .map(|p| resolve(Path::new(p)).display().to_string())
            .collect::<Vec<_>>();
        for (index, source) in sources.iter().enumerate() {
            let source = resolve(source);
            let output = temporary.join(index.to_string());
            fs::create_dir_all(&output).map_err(io_err(&output))?;
            let name = source.file_name().unwrap_or_default().to_string_lossy().into_owned();
            emit(&format!("  [verify-stock] {name}"));
            let mut command = command(resolve(&request.compiler));
            command
                .arg(&source)
                .arg(format!("-i={}", imports.join(";")))
                .arg(format!("-o={}", output.display()));
            if let Some(flags) = &request.flags {
                let flag_path = Path::new(flags);
                command.arg(format!(
                    "-f={}",
                    if flag_path.is_file() { resolve(flag_path).display().to_string() } else { flags.clone() }
                ));
            }
            let out = command.current_dir(&request.game_root).output().map_err(io_err(&request.compiler))?;
            let stem = source.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
            let produced = WalkDir::new(&output)
                .into_iter()
                .filter_map(Result::ok)
                .map(|e| e.into_path())
                .find(|p| {
                    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pex"))
                        && p.file_stem().is_some_and(|s| s.to_string_lossy().to_lowercase() == stem)
                });
            let code = out.status.code();
            let Some(produced) = produced.filter(|_| code == Some(0)) else {
                let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                let chars: Vec<char> = text.trim().chars().collect();
                let tail: String = chars[chars.len().saturating_sub(6000)..].iter().collect();
                return msg(format!(
                    "Stock Papyrus verification failed for {name} (exit {}):\n{tail}",
                    code.map_or("None".into(), |c| c.to_string()),
                ));
            };
            let bytes = source_vfs::read(&produced).map_err(io_err(&produced))?;
            compiled.insert(source, without_identity(&bytes).map_err(BuildError::Message)?);
        }
        Ok(compiled)
    })();
    let _ = fs::remove_dir_all(&temporary);
    result
}

/// The stock compiler stamps the source's full path and the user's and computer's names into every `.pex`.
fn without_identity(pex: &[u8]) -> Result<Vec<u8>, String> {
    let mut payload = papyrus_core::pex::parse_pex_bytes(pex)?;
    papyrus_core::pex_writer::neutralize_identity_fields(&mut payload);
    papyrus_core::pex_writer::write_pex_bytes(&payload)
}

fn diagnostics_message(diagnostics: &[Value]) -> String {
    if diagnostics.is_empty() {
        return "native compiler returned no output".into();
    }
    diagnostics
        .iter()
        .take(3)
        .map(|d| {
            let message = d["message"].as_str().map_or_else(|| d.to_string(), str::to_owned);
            match (d.get("line").filter(|v| !v.is_null()), d.get("col").filter(|v| !v.is_null())) {
                (Some(line), Some(col)) => format!("{line}:{col}: {message}"),
                _ => message,
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Compile `.psc` in `Scripts/Source/User/` to `data/Scripts/`; returns the number of scripts.
pub fn compile_papyrus(
    mod_dir: &Path,
    game: &str,
    game_data_dir: &Path,
    options: &PapyrusOptions,
    emit: Emit,
) -> Result<usize, BuildError> {
    compile_papyrus_with(mod_dir, game, game_data_dir, options, emit, &mut verify_stock_sources)
}

pub fn compile_papyrus_with(
    mod_dir: &Path,
    game: &str,
    game_data_dir: &Path,
    options: &PapyrusOptions,
    emit: Emit,
    stock_verifier: StockVerifier,
) -> Result<usize, BuildError> {
    let source_dir = mod_dir.join("Scripts").join("Source").join("User");
    let mut psc_files: Vec<PathBuf> = if source_vfs::is_dir(&source_dir) {
        WalkDir::new(&source_dir)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file() && is_psc(e.path()))
            .map(|e| e.into_path())
            .collect()
    } else {
        Vec::new()
    };
    psc_files.sort();
    if psc_files.is_empty() {
        return Ok(0);
    }

    let Some(profile) = get_profile(game) else {
        return msg(format!("Unknown game '{game}'"));
    };
    let output_dir = mod_dir.join("data").join("Scripts");

    // Import search path, first match wins: the mod's own sources, configured imports, converted-mod
    // headers, the game's Source/User, F4SE-extended Source, install headers, vanilla Source/Base.
    let game_user_dir = game_data_dir.join("Scripts").join("Source").join("User");
    let base_candidates = [
        game_data_dir.join("Scripts").join("Source").join("Base"),
        game_data_dir.join("Source").join("Scripts"),
        game_data_dir.join("Scripts").join("Source"),
    ];
    // Quest.psc, not any .psc: F4SE alone puts ~30 overrides in Scripts/Source.
    let scripts_base = base_candidates
        .iter()
        .find(|p| source_vfs::is_file(&p.join("Quest.psc")))
        .unwrap_or(&base_candidates[0])
        .clone();
    let s = |p: &Path| p.display().to_string();
    let mut import_parts = vec![s(&source_dir)];
    let imports_file = mod_dir.join(".papyrus-imports.json");
    if source_vfs::is_file(&imports_file) {
        let invalid = || {
            BuildError::Message(format!(
                "{} must contain an array of source directory paths",
                imports_file.display()
            ))
        };
        let configured = read_json_list(&imports_file)?;
        let parts: Vec<&str> = configured
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .map(|v| v.as_str().filter(|t| !t.trim().is_empty()).ok_or_else(invalid))
            .collect::<Result<_, _>>()?;
        for part in parts {
            let import_dir = resolve(&mod_dir.join(part));
            if !source_vfs::is_dir(&import_dir) {
                return msg(format!("Papyrus import directory does not exist: {}", import_dir.display()));
            }
            if !import_parts.contains(&s(&import_dir)) {
                import_parts.push(s(&import_dir));
            }
        }
    }
    // Conversion compiles against PEX-derived headers, whose event-name types differ from CK sources.
    let converted_headers = if source_vfs::is_file(&mod_dir.join(".source_game")) { options.bundled_corpus } else { None };
    if let Some(root) = converted_headers {
        import_parts.push(s(root));
        emit(&format!("  [compile] using PEX-derived {game} headers for converted mod ({})", root.display()));
    }
    if source_vfs::is_dir(&game_user_dir) {
        import_parts.push(s(&game_user_dir));
    }
    let game_extended_dir = game_data_dir.join("Scripts").join("Source");
    if game == "fo4" && source_vfs::is_dir(&game_extended_dir) && game_extended_dir != scripts_base {
        import_parts.push(s(&game_extended_dir));
    }
    // Ahead of the vanilla sources: F4SE's extended Form/ObjectReference ship as loose .pex only.
    if let Some(cache) = options.header_cache
        && let Some(installed) = install_headers_root(game, &game_data_dir.join("Scripts"), cache)?
    {
        import_parts.push(s(&installed));
        emit(&format!("  [compile] using headers from the install's loose scripts ({})", installed.display()));
    }
    if source_vfs::is_dir(&scripts_base) {
        import_parts.push(s(&scripts_base));
    }

    // An empty Source/Base satisfies is_dir() and resolves nothing, which blames the mod's own lines.
    let mut have_base_sources = converted_headers.is_some()
        || scripts_base.read_dir().is_ok_and(|mut d| d.any(|e| e.is_ok_and(|e| is_psc(&e.path()))));
    if !have_base_sources {
        if let Some(bundled) = options.bundled_corpus {
            import_parts.push(s(bundled));
            have_base_sources = true;
            emit(&format!("  [compile] using the bundled {game} type universe ({})", bundled.display()));
        } else {
            emit(&format!(
                "  [compile] WARNING: no vanilla Papyrus sources under {}, and no bundled {game} corpus - base-game types will not resolve",
                scripts_base.display()
            ));
        }
    }

    let flags_arg = profile.papyrus_flags.map(|flags| {
        std::iter::once(scripts_base.join(flags))
            .chain(import_parts.iter().map(|part| Path::new(part).join(flags)))
            .find(|c| source_vfs::is_file(&c))
            .map_or_else(|| flags.to_owned(), |c| s(&c))
    });

    let stock_file = mod_dir.join(".papyrus-stock.json");
    let mut stock_paths: HashSet<PathBuf> = HashSet::new();
    if source_vfs::is_file(&stock_file) {
        let invalid = || {
            BuildError::Message(format!(
                "{} must contain an array of paths relative to Scripts/Source/User",
                stock_file.display()
            ))
        };
        let configured = read_json_list(&stock_file)?;
        for name in configured.as_array().ok_or_else(invalid)? {
            stock_paths.insert(resolve(&source_dir.join(name.as_str().ok_or_else(invalid)?)));
        }
        let known: HashSet<PathBuf> = psc_files.iter().map(|p| resolve(p)).collect();
        let mut unknown: Vec<String> = stock_paths.difference(&known).map(|p| s(p)).collect();
        if !unknown.is_empty() {
            unknown.sort();
            return msg(format!("Stock compiler selection contains unknown mod sources: {unknown:?}"));
        }
    }
    let mut stock_outputs = HashMap::new();
    if options.verify_stock || !stock_paths.is_empty() {
        let Some(compiler_dir) = profile.papyrus_compiler_dir else {
            return msg(format!("No stock Papyrus compiler is configured for {game}"));
        };
        let selected: Vec<PathBuf> = psc_files
            .iter()
            .filter(|p| options.verify_stock || stock_paths.contains(&resolve(p)))
            .cloned()
            .collect();
        let game_root = game_data_dir.parent().unwrap_or(game_data_dir).to_path_buf();
        let request = StockRequest {
            compiler: game_root.join(compiler_dir).join("PapyrusCompiler.exe"),
            game_root,
            imports: import_parts.clone(),
            flags: flags_arg.clone(),
        };
        stock_outputs = stock_verifier(&selected, &request, &mut *emit)?;
    }
    fs::create_dir_all(&output_dir).map_err(io_err(&output_dir))?;
    emit(&format!("  [compile] native-compiling {} script(s)", psc_files.len() - stock_paths.len()));
    if !stock_paths.is_empty() {
        emit(&format!("  [compile] retaining stock output for {} script(s)", stock_paths.len()));
    }

    let mut failures: Vec<String> = Vec::new();
    for psc_path in &psc_files {
        let rel_path = psc_path.strip_prefix(&source_dir).unwrap_or(psc_path);
        let output_pex = output_dir.join(rel_path).with_extension("pex");
        let resolved = resolve(psc_path);
        if stock_paths.contains(&resolved) {
            fs::create_dir_all(output_pex.parent().unwrap()).map_err(io_err(&output_pex))?;
            let bytes = stock_outputs.get(&resolved).ok_or_else(|| {
                BuildError::Message(format!("stock verifier returned no output for {}", resolved.display()))
            })?;
            fs::write(&output_pex, bytes).map_err(io_err(&output_pex))?;
            continue;
        }
        let compiled = source_vfs::read_to_string(psc_path)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                api::compile_source(&text, &import_parts, &game.to_lowercase(), flags_arg.as_deref(), Some(&s(psc_path)))
            })
            .map(|(meta, bytes)| (serde_json::from_str::<Value>(&meta).unwrap_or(Value::Null), bytes));
        match compiled {
            Err(e) => failures.push(format!("{}: {e}", rel_path.display())),
            Ok((meta, Some(bytes))) if meta["ok"].as_bool() == Some(true) => {
                fs::create_dir_all(output_pex.parent().unwrap()).map_err(io_err(&output_pex))?;
                fs::write(&output_pex, bytes).map_err(io_err(&output_pex))?;
            }
            Ok((meta, _)) => {
                let diagnostics = meta["diagnostics"].as_array().cloned().unwrap_or_default();
                failures.push(format!("{}: {}", rel_path.display(), diagnostics_message(&diagnostics)));
            }
        }
    }

    if !failures.is_empty() {
        for failure in failures.iter().take(20) {
            emit(&format!("  [compile] FAILED {failure}"));
        }
        if failures.len() > 20 {
            emit(&format!("  [compile] ... {} more failure(s)", failures.len() - 20));
        }
        let mut message = "Papyrus compile failed - see output above".to_owned();
        if !have_base_sources {
            message = format!(
                "{message}. No vanilla Papyrus sources under {}; the selected {game} install has no Creation Kit sources, so base-game types cannot resolve.",
                scripts_base.display()
            );
        }
        return msg(message);
    }
    Ok(psc_files.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn install_headers_match_the_golden_listing_and_unreadable_dir_is_none() {
        let pex = tempfile::tempdir().unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../creation-lib-rs/crates/papyrus_core/tests/codegen_golden");
        for name in ["GAnd", "GBool", "GCast", "GArrLen"] {
            source_vfs::copy(fixtures.join(format!("{name}.pex")), pex.path().join(format!("{name}.pex"))).unwrap();
        }
        let cache = tempfile::tempdir().unwrap();
        let root = install_headers_root("fo4", pex.path(), cache.path()).unwrap().unwrap();
        let mut listing: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| format!("{} {:x}", e.file_name().to_string_lossy(), Sha256::digest(source_vfs::read(e.path()).unwrap())))
            .collect();
        listing.sort();
        let golden = include_str!("../../../creation-lib-rs/crates/papyrus_core/tests/header_cache_golden.txt");
        assert_eq!(listing, golden.lines().collect::<Vec<_>>());
        assert!(install_headers_root("fo4", &pex.path().join("missing"), cache.path()).unwrap().is_none());
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn run(mod_dir: &Path, data: &Path, options: &PapyrusOptions) -> Result<usize, BuildError> {
        compile_papyrus(mod_dir, "fo4", data, options, &mut |_| {})
    }

    fn corpus_with_string_event(root: &Path) -> PathBuf {
        let headers = root.join("PexHeaders");
        write(&headers.join("ScriptObject.psc"), "Scriptname ScriptObject\nFunction SendCustomEvent(String name) Native\n");
        headers
    }

    fn event_fixture(root: &Path) -> (PathBuf, PathBuf) {
        let mod_dir = root.join("B21_Test");
        write(
            &mod_dir.join("Scripts/Source/User/Child.psc"),
            "Scriptname Child Extends ScriptObject\nFunction Send()\n SendCustomEvent(\"ConvertedEvent\")\nEndFunction\n",
        );
        let data = root.join("Game/Data");
        write(
            &data.join("Scripts/Source/Base/ScriptObject.psc"),
            "Scriptname ScriptObject\nFunction SendCustomEvent(CustomEventName name) Native\n",
        );
        (mod_dir, data)
    }

    #[test]
    fn converted_mod_uses_pex_event_headers_with_ck_sources_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let (mod_dir, data) = event_fixture(tmp.path());
        let headers = corpus_with_string_event(tmp.path());
        fs::write(mod_dir.join(".source_game"), "fo76").unwrap();
        let options = PapyrusOptions { bundled_corpus: Some(&headers), ..Default::default() };
        assert_eq!(run(&mod_dir, &data, &options).unwrap(), 1);
        assert!(mod_dir.join("data/Scripts/Child.pex").is_file());
    }

    #[test]
    fn unconverted_mod_fails_against_ck_event_types() {
        let tmp = tempfile::tempdir().unwrap();
        let (mod_dir, data) = event_fixture(tmp.path());
        let headers = corpus_with_string_event(tmp.path());
        let options = PapyrusOptions { bundled_corpus: Some(&headers), ..Default::default() };
        let err = run(&mod_dir, &data, &options).unwrap_err();
        assert!(err.to_string().contains("Papyrus compile failed"));
    }

    #[test]
    fn compile_failure_preserves_existing_pex() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("Scripts/Source/User/Child.psc"), "Scriptname Child\nFunction Broken(\n");
        let output = tmp.path().join("data/Scripts/Child.pex");
        write(&output, "previous build");
        let err = run(tmp.path(), &tmp.path().join("Game/Data"), &PapyrusOptions::default()).unwrap_err();
        assert!(err.to_string().contains("Papyrus compile failed"));
        assert_eq!(source_vfs::read(&output).unwrap(), b"previous build");
    }

    #[test]
    fn mod_imports_reach_both_compilers_without_shipping_dependencies() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("mods/B21_Test");
        let sources = mod_dir.join("Scripts").join("Source").join("User");
        let dependency = mod_dir.parent().unwrap().join("Converted/Scripts/Source/User");
        write(&dependency.join("ParentScript.psc"), "Scriptname ParentScript Extends Quest\nInt Property Counter Auto\n");
        write(
            &sources.join("Child.psc"),
            "Scriptname Child Extends ParentScript\nInt Function ReadEntry()\n Return Counter\nEndFunction\n",
        );
        write(&sources.join("Plain.psc"), "Scriptname Plain Extends Quest\n");
        write(&mod_dir.join(".papyrus-imports.json"), r#"["../Converted/Scripts/Source/User"]"#);
        write(&mod_dir.join(".papyrus-stock.json"), r#"["Child.psc"]"#);
        let data = tmp.path().join("Game/Data");
        write(&data.join("Scripts/Source/Base/Quest.psc"), "Scriptname Quest Native Hidden\n");

        let mut seen: Vec<Vec<String>> = Vec::new();
        let child = sources.join("Child.psc");
        let mut stock = |selected: &[PathBuf], request: &StockRequest, _: Emit| {
            assert_eq!(selected, std::slice::from_ref(&child));
            seen.push(request.imports.clone());
            Ok(HashMap::from([(resolve(&selected[0]), b"verified stock output".to_vec())]))
        };
        let count = compile_papyrus_with(&mod_dir, "fo4", &data, &PapyrusOptions::default(), &mut |_| {}, &mut stock).unwrap();
        assert_eq!(count, 2);
        assert!(!mod_dir.join("data/Scripts/ParentScript.pex").exists());
        assert_eq!(source_vfs::read(mod_dir.join("data/Scripts/Child.pex")).unwrap(), b"verified stock output");
        assert!(mod_dir.join("data/Scripts/Plain.pex").is_file());
        assert_eq!(seen[0][..2], [sources.display().to_string(), resolve(&dependency).display().to_string()]);
    }

    #[test]
    fn invalid_import_configuration_fails_before_replacing_outputs() {
        for configuration in ["{}", r#"["missing"]"#, "[4]"] {
            let tmp = tempfile::tempdir().unwrap();
            write(&tmp.path().join("Scripts/Source/User/Child.psc"), "Scriptname Child\n");
            let output = tmp.path().join("data/Scripts/Child.pex");
            write(&output, "previous build");
            write(&tmp.path().join(".papyrus-imports.json"), configuration);
            assert!(run(tmp.path(), &tmp.path().join("Game/Data"), &PapyrusOptions::default()).is_err());
            assert_eq!(source_vfs::read(&output).unwrap(), b"previous build");
        }
    }

    #[test]
    fn f4se_extended_sources_precede_vanilla_base() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("mods/B21_Test");
        let sources = mod_dir.join("Scripts").join("Source").join("User");
        write(&sources.join("Child.psc"), "Scriptname Child Extends Quest\n");
        write(&mod_dir.join(".papyrus-stock.json"), r#"["Child.psc"]"#);
        let data = tmp.path().join("Game/Data");
        let extended = data.join("Scripts").join("Source");
        let base = extended.join("Base");
        write(&base.join("Quest.psc"), "Scriptname Quest Native Hidden\n");
        write(&extended.join("Form.psc"), "Scriptname Form Native Hidden\n");
        let mut imports = Vec::new();
        let mut stock = |selected: &[PathBuf], request: &StockRequest, _: Emit| {
            imports = request.imports.clone();
            Ok(HashMap::from([(resolve(&selected[0]), b"stock output".to_vec())]))
        };
        compile_papyrus_with(&mod_dir, "fo4", &data, &PapyrusOptions::default(), &mut |_| {}, &mut stock).unwrap();
        let position = |dir: &Path| imports.iter().position(|i| *i == dir.display().to_string()).unwrap();
        assert!(position(&extended) < position(&base));
    }
}
