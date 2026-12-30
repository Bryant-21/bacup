//! Release of a mod: bump the patch version, build its native (xmake + CommonLibF4/SF) plugin and its .esp, stage
//! the install files with a public-symbols PDB, zip them and commit the bump.

use crate::deployer::{DeployOptions, deploy_mod, is_patches_only};
use crate::error::BuildError;
use crate::git_ops::{git, stdout_trimmed};
use crate::hooks::BuildHooks;
use crate::local_paths::{build_roots, refuse_local_paths};
use crate::pdb_clean::clean_pdb;
use crate::plugin_source::resolve_plugin_source;
use crate::progress::Emit;
use std::fs;
use std::path::{Path, PathBuf};
use mk_core::process::command;
use walkdir::WalkDir;

fn message(text: impl Into<String>) -> BuildError {
    BuildError::Message(text.into())
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> BuildError + '_ {
    move |source| BuildError::Io { path: path.to_path_buf(), source }
}

#[derive(Debug, Clone, PartialEq)]
enum VersionKind {
    /// `set_version("1.2.3")`
    Literal,
    /// `set_version(name)` with `local name = "1.2.3"`
    Variable(String),
    /// `#define <PREFIX>_VERSION_MAJOR 1` (and MINOR, PATCH)
    Header(String),
    /// `.version` alone: the mod has no native plugin.
    DotVersion,
}

#[derive(Debug, Clone)]
pub struct NativeProject {
    pub mod_dir: PathBuf,
    /// The xmake target that uses a CommonLib plugin rule, also the DLL's name; the mod folder's name without one.
    pub target: String,
    pub version: String,
    version_file: PathBuf,
    kind: VersionKind,
}

fn code_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.starts_with("--"))
}

fn quoted_after<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(prefix)?.strip_prefix('"')?;
    Some(&rest[..rest.find('"')?])
}

const PLUGIN_RULES: [&str; 2] = ["\"commonlibf4.plugin\"", "\"commonlibsf.plugin\""];

/// What those rules install into after every build: the mods folder, else the game's Data.
const XSE_INSTALL_VARS: [&str; 4] = ["XSE_FO4_MODS_PATH", "XSE_FO4_GAME_PATH", "XSE_SF_MODS_PATH", "XSE_SF_GAME_PATH"];

pub fn plugin_target(xmake: &str) -> Option<String> {
    let mut current: Option<String> = None;
    for line in code_lines(xmake) {
        if let Some(name) = quoted_after(line, "target(") {
            current = Some(name.to_string());
        } else if line.starts_with("target_end") {
            current = None;
        } else if PLUGIN_RULES.iter().any(|rule| line.contains(rule)) && current.is_some() {
            return current;
        }
    }
    None
}

pub fn parse_version(text: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = text.split('.').map(str::parse).collect::<Result<_, _>>().ok()?;
    parts.try_into().ok()
}

pub fn next_patch(version: &str) -> Result<String, BuildError> {
    let [major, minor, patch] = parse_version(version).ok_or_else(|| message(format!("not a MAJOR.MINOR.PATCH version: {version}")))?;
    Ok(format!("{major}.{minor}.{}", patch + 1))
}

fn header_version(text: &str) -> Option<(String, String)> {
    let mut found = [None, None, None];
    let mut prefix = None;
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let (Some("#define"), Some(name), Some(value)) = (words.next(), words.next(), words.next()) else { continue };
        for (i, part) in ["MAJOR", "MINOR", "PATCH"].iter().enumerate() {
            if let Some(p) = name.strip_suffix(&format!("_VERSION_{part}")) {
                prefix.get_or_insert_with(|| p.to_string());
                found[i] = value.parse::<u32>().ok();
            }
        }
    }
    let [Some(major), Some(minor), Some(patch)] = found else { return None };
    Some((prefix?, format!("{major}.{minor}.{patch}")))
}

impl NativeProject {
    pub fn detect(mod_dir: &Path) -> Result<Self, BuildError> {
        let xmake_path = mod_dir.join("xmake.lua");
        if !xmake_path.is_file() && has_plugin(mod_dir) {
            let version_file = mod_dir.join(".version");
            let version = fs::read_to_string(&version_file).unwrap_or_default().trim().to_string();
            let target = mod_dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
            return Ok(Self { mod_dir: mod_dir.to_path_buf(), target, version, version_file, kind: VersionKind::DotVersion });
        }
        let xmake = fs::read_to_string(&xmake_path).map_err(io(&xmake_path))?;
        let target = plugin_target(&xmake).ok_or_else(|| message(format!("{}: no target uses commonlibf4.plugin or commonlibsf.plugin", xmake_path.display())))?;
        let project = |version: &str, version_file: PathBuf, kind| {
            parse_version(version).ok_or_else(|| message(format!("{}: not a MAJOR.MINOR.PATCH version: {version}", version_file.display())))?;
            Ok(Self { mod_dir: mod_dir.to_path_buf(), target: target.clone(), version: version.to_string(), version_file, kind })
        };
        for line in code_lines(&xmake) {
            if let Some(version) = quoted_after(line, "set_version(") {
                return project(version, xmake_path.clone(), VersionKind::Literal);
            }
            let Some(name) = line.strip_prefix("set_version(").and_then(|r| r.strip_suffix(')')).filter(|n| !n.is_empty()) else { continue };
            let version = code_lines(&xmake)
                .find_map(|l| quoted_after(l.strip_prefix("local ")?.strip_prefix(name)?.trim_start(), "= "))
                .ok_or_else(|| message(format!("{}: set_version({name}) has no `local {name} = \"x.y.z\"`", xmake_path.display())))?;
            return project(version, xmake_path.clone(), VersionKind::Variable(name.to_string()));
        }
        for entry in fs::read_dir(mod_dir.join("include")).into_iter().flatten().flatten() {
            let header = entry.path().join("Version.h");
            if let Some((prefix, version)) = fs::read_to_string(&header).ok().as_deref().and_then(header_version) {
                return project(&version, header, VersionKind::Header(prefix));
            }
        }
        Err(message(format!("{}: no set_version(...) and no include/*/Version.h", xmake_path.display())))
    }

    fn rewritten(&self, text: &str, version: &str) -> Result<String, BuildError> {
        let [major, minor, patch] = parse_version(version).ok_or_else(|| message(format!("not a MAJOR.MINOR.PATCH version: {version}")))?;
        let old = &self.version;
        let out = match &self.kind {
            VersionKind::Literal => text.replacen(&format!("set_version(\"{old}\")"), &format!("set_version(\"{version}\")"), 1),
            VersionKind::Variable(name) => {
                let line = text.lines().find(|l| l.trim_start().starts_with(&format!("local {name}")) && l.contains(&format!("\"{old}\"")));
                let line = line.ok_or_else(|| message(format!("{}: `local {name}` not found", self.version_file.display())))?;
                text.replacen(line, &line.replacen(&format!("\"{old}\""), &format!("\"{version}\""), 1), 1)
            }
            VersionKind::Header(prefix) => {
                let mut out = String::with_capacity(text.len());
                for line in text.split_inclusive('\n') {
                    let value = ["MAJOR", "MINOR", "PATCH"].iter().zip([major, minor, patch]).find_map(|(part, value)| {
                        let name = format!("{prefix}_VERSION_{part}");
                        line.split_whitespace().nth(1).filter(|n| *n == name).map(|_| (name, value))
                    });
                    match value {
                        Some((name, value)) => {
                            let ending = &line[line.trim_end().len()..];
                            out.push_str(&format!("#define {name} {value}{ending}"));
                        }
                        None => out.push_str(line),
                    }
                }
                out
            }
            VersionKind::DotVersion => format!("{version}\n"),
        };
        if out == text && version != old {
            return Err(message(format!("{}: could not rewrite version {old}", self.version_file.display())));
        }
        Ok(out)
    }

    /// The files a version change writes: the version source, plus ModBuilder's `.version` when the mod keeps one
    /// or ships a plugin, so the zip, release history and DLL agree.
    pub fn version_files(&self) -> Vec<PathBuf> {
        let dot_version = self.mod_dir.join(".version");
        let mut files = vec![self.version_file.clone()];
        if self.kind != VersionKind::DotVersion && (dot_version.is_file() || has_plugin(&self.mod_dir)) {
            files.push(dot_version);
        }
        files
    }

    /// Writes `version` to every version file; returns each file's previous contents (`None`: it did not exist).
    pub fn set_version(&self, version: &str) -> Result<Vec<(PathBuf, Option<Vec<u8>>)>, BuildError> {
        let mut previous = Vec::new();
        for file in self.version_files() {
            let before = fs::read(&file).ok();
            let text = if file == self.version_file {
                let text = String::from_utf8(before.clone().unwrap_or_default()).map_err(|_| message(format!("{}: not UTF-8", file.display())))?;
                self.rewritten(&text, version)?
            } else {
                format!("{version}\n")
            };
            previous.push((file.clone(), before));
            fs::write(&file, text).map_err(io(&file))?;
        }
        Ok(previous)
    }

    /// Builds the plugin with `xmake f -m releasedbg` and installs it into the mod folder, refreshing the staged
    /// `F4SE/` or `SFSE/` tree a deploy copies.
    pub fn build(&self, emit: Emit) -> Result<(), BuildError> {
        let mod_dir = self.mod_dir.display().to_string();
        let steps: [&[&str]; 3] = [
            &["f", "-p", "windows", "-a", "x64", "-m", "releasedbg", "-y"],
            &["build", "-y", &self.target],
            &["install", "-y", "-o", &mod_dir, &self.target],
        ];
        for args in steps {
            emit(&format!("xmake {}", args.join(" ")));
            // The install vars come from modkit's .env, and a release must touch neither the mods folder nor Data.
            let mut xmake = command("xmake");
            for var in XSE_INSTALL_VARS {
                xmake.env_remove(var);
            }
            let output = xmake
                .args(args)
                .current_dir(&self.mod_dir)
                .output()
                .map_err(|e| message(format!("xmake: {e}")))?;
            for line in String::from_utf8_lossy(&output.stdout).lines().chain(String::from_utf8_lossy(&output.stderr).lines()) {
                emit(line);
            }
            if !output.status.success() {
                return Err(message(format!("xmake {} failed in {mod_dir}", args.join(" "))));
            }
        }
        Ok(())
    }

    /// The mod's default settings. Builds leave most of them out of the deployed tree, so a deploy keeps the player's.
    fn shipped_toml(&self) -> Option<PathBuf> {
        let name = format!("{}.toml", self.target);
        [self.mod_dir.join(&name), self.mod_dir.join("config").join(&name)].into_iter().find(|path| path.is_file())
    }

    /// `build/<target>.stripped.pdb`, written by the linker's `/PDBSTRIPPED`.
    pub fn stripped_pdb(&self) -> Result<PathBuf, BuildError> {
        let name = format!("{}.stripped.pdb", self.target);
        let pdb = self.mod_dir.join("build").join(&name);
        if pdb.is_file() {
            return Ok(pdb);
        }
        Err(message(format!(
            "{} not found: add add_shflags(\"/PDBSTRIPPED:$(builddir)/{name}\", {{ force = true }}) to target(\"{}\") in xmake.lua",
            pdb.display(),
            self.target
        )))
    }

    /// Commits only the version files, as `release <target> <version>`, and tags it.
    pub fn commit(&self, version: &str, emit: Emit) -> Result<(), BuildError> {
        self.commit_versions("release", version, true, emit)
    }

    /// After a release: moves the project on to `version`, committed but not tagged.
    pub fn start_next(&self, version: &str, emit: Emit) -> Result<(), BuildError> {
        let project = Self::detect(&self.mod_dir)?;
        project.set_version(version)?;
        project.commit_versions("start", version, false, emit)
    }

    fn commit_versions(&self, verb: &str, version: &str, tagged: bool, emit: Emit) -> Result<(), BuildError> {
        let dir = &self.mod_dir;
        // A mod without its own repository still sits inside the workspace's, which must not get its commit or tag.
        let prefix = git(dir, &["rev-parse", "--show-prefix"]).map_err(|e| message(e.to_string()))?;
        if !prefix.status.success() || !stdout_trimmed(&prefix).is_empty() {
            emit(&format!("Not a git repository; version {version} left uncommitted"));
            return Ok(());
        }
        let paths: Vec<String> = self.version_files().iter().map(|p| p.strip_prefix(dir).unwrap_or(p).to_string_lossy().replace('\\', "/")).collect();
        let run = |args: Vec<&str>| -> Result<(), BuildError> {
            let output = git(dir, &args).map_err(|e| message(e.to_string()))?;
            if output.status.success() {
                return Ok(());
            }
            Err(message(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim())))
        };
        let commit_message = format!("{verb} {} {version}", self.target);
        run([vec!["add", "--"], paths.iter().map(String::as_str).collect()].concat())?;
        // A re-release at the same version changes nothing, and git refuses an empty commit.
        let staged = git(dir, &[vec!["diff", "--cached", "--quiet", "--"], paths.iter().map(String::as_str).collect()].concat())
            .map_err(|e| message(e.to_string()))?;
        if staged.status.success() {
            emit(&format!("Version files unchanged; nothing to commit for {version}"));
        } else {
            run([vec!["commit", "-m", &commit_message, "--"], paths.iter().map(String::as_str).collect()].concat())?;
            emit(&format!("Committed: {commit_message}"));
        }
        if !tagged {
            return Ok(());
        }
        let tag = format!("v{version}");
        let tag_ref = format!("refs/tags/{tag}");
        if git(dir, &["rev-parse", "-q", "--verify", &tag_ref]).map_err(|e| message(e.to_string()))?.status.success() {
            emit(&format!("Tag {tag} already exists; left as it is"));
            return Ok(());
        }
        run(vec!["tag", &tag])?;
        emit(&format!("Tagged: {tag}"));
        Ok(())
    }

    /// Version files with uncommitted changes, which a release commit would sweep in.
    pub fn dirty_version_files(&self) -> Vec<String> {
        let paths: Vec<String> = self.version_files().iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let mut args = vec!["status", "--porcelain", "--"];
        args.extend(paths.iter().map(String::as_str));
        git(&self.mod_dir, &args).map(|out| stdout_trimmed(&out).lines().map(str::to_string).collect()).unwrap_or_default()
    }
}

fn has_plugin(mod_dir: &Path) -> bool {
    mod_dir.join("yaml").is_dir() || ["esp", "esm", "esl"].iter().any(|ext| has_file_with_ext(mod_dir, ext))
}

fn has_file_with_ext(dir: &Path, ext: &str) -> bool {
    fs::read_dir(dir).into_iter().flatten().flatten().any(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)))
}

/// Every file under `root` as `(path, name in zip)`, sorted.
pub fn tree_files(root: &Path) -> Vec<(PathBuf, String)> {
    let mut files: Vec<_> = WalkDir::new(root)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            let name = e.path().strip_prefix(root).unwrap_or(e.path()).to_string_lossy().replace('\\', "/");
            (e.path().to_path_buf(), name)
        })
        .collect();
    files.sort_by(|a, b| a.1.cmp(&b.1));
    files
}

pub fn write_zip(zip_path: &Path, files: &[(PathBuf, String)], emit: Emit) -> Result<(), String> {
    use zip::write::SimpleFileOptions;
    let file = fs::File::create(zip_path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (path, name) in files {
        zip.start_file(name.as_str(), options).map_err(|e| e.to_string())?;
        let mut source = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        std::io::copy(&mut source, &mut zip).map_err(|e| e.to_string())?;
        emit(&format!("  + {name}"));
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// The stem of the patch plugin a release file belongs to: its plugin, its archives (`<stem> - Main.ba2`) and loose files
/// named for it (a catalog's `<stem>.json`).
fn patch_of<'a>(name: &str, stems: &'a [String]) -> Option<&'a String> {
    let file = name.rsplit('/').next().unwrap_or(name);
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let stem = stem.split_once(" - ").map_or(stem, |(stem, _)| stem);
    stems.iter().find(|patch| patch.eq_ignore_ascii_case(stem))
}

/// A release split into one zip per patch plugin, `(zip stem, files)`, each with that patch's own files. What belongs to
/// no patch is `main`'s zip when the mod has a main plugin (the patches need it installed); else every patch carries it.
pub fn per_patch_zips(files: Vec<(PathBuf, String)>, patches: &[String], main: Option<&str>) -> Vec<(String, Vec<(PathBuf, String)>)> {
    let mut groups: Vec<(String, Vec<(PathBuf, String)>)> = patches.iter().map(|patch| (patch.clone(), Vec::new())).collect();
    let mut rest = Vec::new();
    for file in files {
        match patch_of(&file.1, patches).and_then(|stem| groups.iter_mut().find(|(s, _)| s == stem)) {
            Some((_, own)) => own.push(file),
            None => rest.push(file),
        }
    }
    groups.retain(|(_, own)| !own.is_empty());
    match main {
        Some(main) => groups.insert(0, (main.to_string(), rest)),
        None => {
            for (_, own) in &mut groups {
                own.extend(rest.iter().cloned());
                own.sort_by(|a, b| a.1.cmp(&b.1));
            }
        }
    }
    groups
}

/// The stems of a mod's patch plugins (`patches/<name>/yaml`).
pub fn patch_stems(mod_dir: &Path, hooks: &dyn BuildHooks) -> Result<Vec<String>, BuildError> {
    Ok(hooks
        .list_patches(mod_dir)?
        .iter()
        .map(|patch| {
            let plugin = hooks.patch_plugin_name(mod_dir, patch);
            Path::new(&plugin).file_stem().unwrap_or_default().to_string_lossy().into_owned()
        })
        .collect())
}

pub struct StageOptions<'a> {
    pub project_root: &'a Path,
    pub mod_name: &'a str,
    pub game: &'a str,
    pub game_data_dir: &'a Path,
}

/// Deploys the built mod into `stage` (`no_esp`: extender-only mod), then swaps the full PDB for the cleaned
/// `/PDBSTRIPPED` copy.
pub fn stage(project: &NativeProject, opts: &StageOptions, no_esp: bool, stage: &Path, hooks: &dyn BuildHooks, emit: Emit) -> Result<Vec<(PathBuf, String)>, BuildError> {
    if stage.exists() {
        fs::remove_dir_all(stage).map_err(io(stage))?;
    }
    fs::create_dir_all(stage).map_err(io(stage))?;
    let deploy = DeployOptions {
        game: opts.game.to_string(),
        game_data_dir: opts.game_data_dir.to_path_buf(),
        deploy_data_dir: Some(stage.to_path_buf()),
        no_esp,
        patches: (!no_esp).then(|| vec!["all".to_string()]),
        // OG 1.10.163 reads only v1 BA2s; AE reads both.
        fo4_ba2_target: "og".to_string(),
        project_root: Some(opts.project_root.to_path_buf()),
        resource_dir: Some(opts.project_root.join("resource")),
        ..DeployOptions::default()
    };
    deploy_mod(opts.mod_name, &deploy, hooks, emit)?;
    let files = tree_files(stage);
    if project.kind == VersionKind::DotVersion {
        return Ok(files);
    }
    let dll_name = format!("{}.dll", project.target).to_ascii_lowercase();
    let dll = files.iter().find(|(_, n)| n.rsplit('/').next().is_some_and(|f| f.to_ascii_lowercase() == dll_name));
    let (dll, dll_rel) = dll.cloned().ok_or_else(|| message(format!("{} was not staged", project.target)))?;
    let pdb = dll.with_extension("pdb");
    clean_pdb(&project.stripped_pdb()?, &pdb, Some(&dll)).map_err(message)?;
    emit(&format!("Cleaned PDB: {}", dll_rel.replace(".dll", ".pdb")));
    if let Some(toml) = project.shipped_toml() {
        let dest = dll.with_extension("toml");
        fs::copy(&toml, &dest).map_err(io(&toml))?;
        emit(&format!("Settings: {}", dll_rel.replace(".dll", ".toml")));
    }
    Ok(tree_files(stage))
}

pub fn restore_versions(previous: Vec<(PathBuf, Option<Vec<u8>>)>) {
    for (file, before) in previous {
        let _ = match before {
            Some(bytes) => fs::write(&file, bytes),
            None => fs::remove_file(&file),
        };
    }
}

/// A deploy only warns about validation errors; a release stops on them.
fn check_plugin(mod_dir: &Path, hooks: &dyn BuildHooks, emit: Emit) -> Result<(), BuildError> {
    if is_patches_only(mod_dir, None, hooks)? {
        return Ok(());
    }
    let (source, plugin) = resolve_plugin_source(mod_dir, None, hooks)?;
    let Some(source) = source.filter(|source| source.is_dir()) else { return Ok(()) };
    let deployed = plugin.file_name().unwrap_or_default().to_string_lossy();
    let manifest = fs::read_to_string(source.join("plugin.yaml")).unwrap_or_default();
    let named = manifest.lines().find_map(|line| line.strip_prefix("plugin:")).map(|name| name.trim().trim_matches(['"', '\'']));
    if let Some(named) = named.filter(|named| !named.eq_ignore_ascii_case(&deployed)) {
        return Err(message(format!("plugin.yaml names {named}, but the mod folder's name makes it deploy as {deployed}")));
    }
    let errors = hooks.validate_authoring(&source)?;
    for error in &errors {
        emit(&format!("VALIDATION_ERROR: {error}"));
    }
    if errors.is_empty() { Ok(()) } else { Err(message(format!("{} validation error(s)", errors.len()))) }
}

/// Runs the mod's own `tools/finish_release.ps1 <zip> <game folder>`, if it has one, on the packaged zip. An unfinished
/// zip must not pass for the release, so a failure removes it.
pub fn finish_zip(mod_dir: &Path, zip: &Path, game_dir: &Path, emit: Emit) -> Result<(), String> {
    let script = mod_dir.join("tools/finish_release.ps1");
    if !script.is_file() {
        return Ok(());
    }
    let result = run_script(&script, &[zip.as_os_str(), game_dir.as_os_str()], emit);
    if result.is_err() {
        let _ = fs::remove_file(zip);
    }
    result
}

/// Runs the mod's own `tools/finish_release_all.ps1 <version>`, if it has one, once every zip of the release is
/// written: a mod's download made from all of them (B21_VehiclesPatches' all-in-one FOMOD).
pub fn finish_all(mod_dir: &Path, version: &str, emit: Emit) -> Result<(), String> {
    let script = mod_dir.join("tools/finish_release_all.ps1");
    if !script.is_file() {
        return Ok(());
    }
    run_script(&script, &[std::ffi::OsStr::new(version)], emit)
}

fn run_script(script: &Path, args: &[&std::ffi::OsStr], emit: Emit) -> Result<(), String> {
    emit(&format!("Finishing with {}...", script.display()));
    let output = command("pwsh").args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(script).args(args).env("NO_COLOR", "1").output();
    output.map_err(|e| format!("pwsh: {e}")).and_then(|output| {
        for line in String::from_utf8_lossy(&output.stdout).lines().chain(String::from_utf8_lossy(&output.stderr).lines()) {
            emit(line);
        }
        if output.status.success() { Ok(()) } else { Err(format!("{} failed", script.display())) }
    })
}

pub struct ReleaseOptions<'a> {
    pub stage: StageOptions<'a>,
    /// `None`: the next patch version.
    pub version: Option<String>,
    pub commit: bool,
    /// One zip per patch plugin ([`per_patch_zips`]), `<patch>-<version>.zip`, instead of one for the mod.
    pub per_patch: bool,
}

/// The whole release of a mod: `mods/<mod>/release/<target>-<version>.zip`, or with `per_patch` one zip per patch.
pub fn release(opts: &ReleaseOptions, hooks: &dyn BuildHooks, emit: Emit) -> Result<Vec<PathBuf>, BuildError> {
    let mod_dir = opts.stage.project_root.join("mods").join(opts.stage.mod_name);
    let project = NativeProject::detect(&mod_dir)?;
    let no_esp = !has_plugin(&mod_dir);
    let patches = if opts.per_patch { patch_stems(&mod_dir, hooks)? } else { Vec::new() };
    if opts.per_patch {
        if patches.is_empty() {
            return Err(message(format!("{} has no patch plugins to zip one by one", opts.stage.mod_name)));
        }
        if mod_dir.join("fomod/ModuleConfig.xml").is_file() {
            return Err(message("A FOMOD installer is one zip: release it without per-patch zips"));
        }
    }
    if !no_esp {
        check_plugin(&mod_dir, hooks, emit)?;
    }
    let version = match &opts.version {
        Some(v) => v.trim().to_string(),
        None if project.version.is_empty() => {
            return Err(message(format!("{} has no .version yet: pass --version for its first release", opts.stage.mod_name)));
        }
        None => next_patch(&project.version)?,
    };
    if opts.commit {
        let dirty = project.dirty_version_files();
        if !dirty.is_empty() {
            return Err(message(format!("Commit or revert the uncommitted version file(s) first: {}", dirty.join(", "))));
        }
    }
    emit(&format!("=== Release {} {} -> {version} ===", project.target, project.version));
    let previous = project.set_version(&version)?;
    let result = (|| {
        if project.kind != VersionKind::DotVersion {
            project.build(emit)?;
        }
        let release_dir = mod_dir.join("release");
        let files = stage(&project, &opts.stage, no_esp, &release_dir.join("stage"), hooks, emit)?;
        let files = crate::fomod::arrange(&mod_dir, &release_dir, &project.target, &version, files).map_err(message)?;
        let mut shipped: Vec<PathBuf> = files.iter().map(|(path, _)| path.clone()).collect();
        // Packed compressed into the archive, where a path does not show.
        shipped.extend(Some(mod_dir.join("data/Scripts")).filter(|dir| dir.is_dir()));
        refuse_local_paths(&shipped, &build_roots(opts.stage.project_root)).map_err(message)?;
        let groups = if opts.per_patch {
            let main = (!is_patches_only(&mod_dir, None, hooks)?).then_some(project.target.as_str());
            per_patch_zips(files, &patches, main)
        } else {
            vec![(project.target.clone(), files)]
        };
        let game_data = opts.stage.game_data_dir;
        let mut zips = Vec::new();
        for (stem, files) in groups {
            let zip = release_dir.join(format!("{stem}-{version}.zip"));
            emit(&format!("Packaging {}...", zip.display()));
            write_zip(&zip, &files, emit).map_err(message)?;
            finish_zip(&mod_dir, &zip, game_data.parent().unwrap_or(game_data), emit).map_err(message)?;
            zips.push(zip);
        }
        finish_all(&mod_dir, &version, emit).map_err(message)?;
        Ok::<_, BuildError>(zips)
    })();
    let zips = match result {
        Ok(zips) => zips,
        Err(e) => {
            restore_versions(previous);
            emit(&format!("Release failed; version restored to {}", project.version));
            return Err(e);
        }
    };
    if opts.commit {
        project.commit(&version, emit)?;
    }
    for zip in &zips {
        emit(&format!("Created: {}", zip.display()));
    }
    Ok(zips)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, NativeProject) {
        let temp = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = temp.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let project = NativeProject::detect(temp.path()).unwrap();
        (temp, project)
    }

    const PLUGIN: &str = "target(\"Tests\")\n    add_rules(\"other\")\ntarget(\"MyPlugin\")\n    add_rules(\"commonlibf4.plugin\", {\n";

    #[test]
    fn finish_script_gets_the_zip_and_a_failure_removes_it() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let zip = dir.join("My Mod-1.0.0.zip");
        fs::write(&zip, "x").unwrap();
        finish_zip(dir, &zip, dir, &mut |_| {}).unwrap();

        fs::create_dir_all(dir.join("tools")).unwrap();
        let script = dir.join("tools/finish_release.ps1");
        fs::write(&script, "param($Zip, $GameDir) Set-Content -Path $Zip -Value $GameDir -NoNewline").unwrap();
        finish_zip(dir, &zip, Path::new("C:/Fallout 4"), &mut |_| {}).unwrap();
        assert_eq!(fs::read_to_string(&zip).unwrap(), "C:/Fallout 4");

        fs::write(&script, "throw 'previs build failed'").unwrap();
        assert!(finish_zip(dir, &zip, dir, &mut |_| {}).is_err());
        assert!(!zip.exists());
    }

    #[test]
    fn finds_the_commonlib_plugin_target() {
        assert_eq!(plugin_target(PLUGIN).as_deref(), Some("MyPlugin"));
        assert_eq!(plugin_target("target(\"A\")\ntarget_end()\n-- add_rules(\"commonlibf4.plugin\")\n"), None);
        assert_eq!(plugin_target("target(\"SfPlugin\")\n    add_rules(\"commonlibsf.plugin\", {\n").as_deref(), Some("SfPlugin"));
    }

    #[test]
    fn literal_set_version_is_rewritten() {
        let (temp, p) = project(&[("xmake.lua", &format!("-- set_version()\nset_version(\"1.2.3\")\n{PLUGIN}"))]);
        assert_eq!((p.target.as_str(), p.version.as_str(), p.kind.clone()), ("MyPlugin", "1.2.3", VersionKind::Literal));
        p.set_version("1.2.4").unwrap();
        assert!(fs::read_to_string(temp.path().join("xmake.lua")).unwrap().contains("set_version(\"1.2.4\")\n"));
        assert!(!temp.path().join(".version").exists());
    }

    #[test]
    fn variable_set_version_is_rewritten() {
        let (temp, p) = project(&[("xmake.lua", &format!("local tool_version = \"2.0.1\"\nset_version(tool_version)\n{PLUGIN}"))]);
        assert_eq!(p.version, "2.0.1");
        p.set_version("2.0.2").unwrap();
        let text = fs::read_to_string(temp.path().join("xmake.lua")).unwrap();
        assert!(text.starts_with("local tool_version = \"2.0.2\"\nset_version(tool_version)\n"), "{text}");
    }

    #[test]
    fn version_header_is_rewritten_and_dot_version_follows() {
        let header = "#pragma once\r\n#define FOO_VERSION_MAJOR 1\r\n#define FOO_VERSION_MINOR 0\r\n#define FOO_VERSION_PATCH 0\r\n";
        let (temp, p) = project(&[("xmake.lua", PLUGIN), ("include/foo/Version.h", header), (".version", "1.0.0\n")]);
        assert_eq!(p.version, "1.0.0");
        let previous = p.set_version("1.0.1").unwrap();
        assert_eq!(previous.len(), 2);
        let text = fs::read_to_string(temp.path().join("include/foo/Version.h")).unwrap();
        assert_eq!(text, header.replace("PATCH 0", "PATCH 1"));
        assert_eq!(fs::read_to_string(temp.path().join(".version")).unwrap(), "1.0.1\n");
    }

    #[test]
    fn commit_takes_only_the_version_files() {
        let (temp, p) = project(&[("xmake.lua", &format!("set_version(\"1.0.0\")\n{PLUGIN}")), ("notes.txt", "a")]);
        let dir = temp.path();
        let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(dir).output().unwrap().status.success(), "git {args:?}");
        git(&["init", "-q"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "root"]);
        git(&["add", "."]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "base"]);
        fs::write(dir.join("notes.txt"), "unrelated edit").unwrap();
        assert!(p.dirty_version_files().is_empty());
        p.set_version("1.0.1").unwrap();
        assert_eq!(p.dirty_version_files().len(), 1);
        git(&["config", "user.name", "t"]);
        git(&["config", "user.email", "t@t"]);
        p.commit("1.0.1", &mut |_| {}).unwrap();
        let log = Command::new("git").args(["log", "-1", "--format=%s", "--name-only"]).current_dir(dir).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "release MyPlugin 1.0.1\n\nxmake.lua");
        let status = Command::new("git").args(["status", "--porcelain"]).current_dir(dir).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&status.stdout).trim(), "M notes.txt");
        p.commit("1.0.1", &mut |_| {}).unwrap();
        let count = Command::new("git").args(["rev-list", "--count", "HEAD"]).current_dir(dir).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&count.stdout).trim(), "3", "a same-version re-release adds no commit");
        let tagged = Command::new("git").args(["rev-parse", "v1.0.1^{commit}", "HEAD"]).current_dir(dir).output().unwrap();
        let lines: Vec<String> = String::from_utf8_lossy(&tagged.stdout).lines().map(str::to_string).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], lines[1], "the release commit carries tag v1.0.1");
        p.start_next("1.1.0", &mut |_| {}).unwrap();
        assert_eq!(NativeProject::detect(dir).unwrap().version, "1.1.0");
        let log = Command::new("git").args(["log", "-1", "--format=%s%d"]).current_dir(dir).output().unwrap();
        let log = String::from_utf8_lossy(&log.stdout).into_owned();
        assert!(log.starts_with("start MyPlugin 1.1.0") && !log.contains("tag:"), "{log}");
    }

    #[test]
    fn a_plugin_only_mod_releases_its_plugin() {
        let root = tempfile::tempdir().unwrap();
        // The workspace repository around the mod must get neither the commit nor the tag.
        assert!(Command::new("git").args(["init", "-q"]).current_dir(root.path()).output().unwrap().status.success());
        fs::write(root.path().join(".gitignore"), "mods/").unwrap();
        let mod_dir = root.path().join("mods/MyMod");
        fs::create_dir_all(mod_dir.join("F4SE/Plugins")).unwrap();
        fs::write(mod_dir.join("MyMod.esp"), "esp").unwrap();
        fs::write(mod_dir.join("MyMod - Main.ba2"), "ba2").unwrap();
        fs::write(mod_dir.join("F4SE/Plugins/MyMod.ini"), "").unwrap();
        let run = |version: Option<&str>| {
            let stage = StageOptions { project_root: root.path(), mod_name: "MyMod", game: "fo4", game_data_dir: root.path() };
            release(&ReleaseOptions { stage, version: version.map(str::to_string), commit: true, per_patch: false }, &crate::hooks::FakeHooks, &mut |_: &str| {})
        };
        assert!(run(None).unwrap_err().to_string().contains("--version"));
        run(Some("1.0.0")).unwrap();
        let path = run(None).unwrap().remove(0);
        assert_eq!(path.file_name().unwrap(), "MyMod-1.0.1.zip");
        let zip = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
        let mut names: Vec<_> = zip.file_names().collect();
        names.sort();
        assert_eq!(names, ["F4SE/Plugins/MyMod.ini", "MyMod - Main.ba2", "MyMod.esp"]);
        assert_eq!(fs::read_to_string(mod_dir.join(".version")).unwrap(), "1.0.1\n");

        let source = root.path().join("src/Main.cpp").to_string_lossy().into_owned();
        fs::write(mod_dir.join("F4SE/Plugins/MyMod.dll"), source).unwrap();
        let error = run(None).unwrap_err().to_string();
        assert!(error.contains("MyMod.dll -> "), "{error}");
        assert!(!mod_dir.join("release/MyMod-1.0.2.zip").exists());
        assert_eq!(fs::read_to_string(mod_dir.join(".version")).unwrap(), "1.0.1\n");
    }

    #[test]
    fn per_patch_zips_split_each_patch_with_its_archives_and_catalog() {
        let file = |name: &str| (PathBuf::from(name), name.to_string());
        let files = vec![
            file("F4SE/Plugins/B21_Vehicles/Mods/Pack_A.json"),
            file("F4SE/Plugins/B21_Vehicles/Pack_A.json"),
            file("F4SE/Plugins/B21_Vehicles/Pack_B.json"),
            file("Pack_A - Main.ba2"),
            file("Pack_A.esp"),
            file("Pack_B - Textures.ba2"),
            file("Pack_B.esp"),
            file("README.txt"),
        ];
        let patches = ["Pack_A".to_string(), "Pack_B".to_string(), "Pack_C".to_string()];
        let names = |groups: Vec<(String, Vec<(PathBuf, String)>)>| {
            groups.into_iter().map(|(stem, files)| (stem, files.into_iter().map(|(_, name)| name).collect::<Vec<_>>())).collect::<Vec<_>>()
        };
        let alone = names(per_patch_zips(files.clone(), &patches, None));
        assert_eq!(alone.len(), 2, "a patch with no files gets no zip");
        assert_eq!(alone[0].0, "Pack_A");
        assert_eq!(alone[0].1, ["F4SE/Plugins/B21_Vehicles/Mods/Pack_A.json", "F4SE/Plugins/B21_Vehicles/Pack_A.json", "Pack_A - Main.ba2", "Pack_A.esp", "README.txt"]);
        assert_eq!(alone[1].1, ["F4SE/Plugins/B21_Vehicles/Pack_B.json", "Pack_B - Textures.ba2", "Pack_B.esp", "README.txt"]);
        let with_main = names(per_patch_zips(files, &patches, Some("Main")));
        assert_eq!(with_main[0], ("Main".to_string(), vec!["README.txt".to_string()]));
        assert!(!with_main[1].1.contains(&"README.txt".to_string()));
    }
}
