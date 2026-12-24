//! Git operations on a mod repo through the git CLI. Shared by `modkit git`, `mod create`/`mod import` and the Mod Builder.

use serde_json::json;
use std::fs;
use std::path::{Component, Path};
use std::process::{Command, Output};

#[derive(Debug)]
pub enum GitError {
    /// A git command or a Gitea call failed; the text is what the user sees.
    Failed(String),
    /// git could not be started, or a template file could not be written.
    Io(std::io::Error),
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::Failed(message) => f.write_str(message),
            GitError::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for GitError {}

pub type Result<T> = std::result::Result<T, GitError>;

fn failed(message: impl Into<String>) -> GitError {
    GitError::Failed(message.into())
}

/// `(user, token)` when both are set; credentials go on one-shot URLs only.
pub type Creds = Option<(String, String)>;

pub fn creds(user: &str, token: &str) -> Creds {
    (!user.is_empty() && !token.is_empty()).then(|| (user.to_string(), token.to_string()))
}

pub fn git(dir: &Path, args: &[&str]) -> Result<Output> {
    Command::new("git").args(args).current_dir(dir).output().map_err(GitError::Io)
}

/// Runs git; a non-zero exit is an error.
pub fn git_checked(dir: &Path, args: &[&str]) -> Result<Output> {
    let out = git(dir, args)?;
    if out.status.success() {
        return Ok(out);
    }
    Err(failed(format!(
        "Command '{}' returned non-zero exit status {}: {}",
        std::iter::once("git").chain(args.iter().copied()).collect::<Vec<_>>().join(" "),
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).trim()
    )))
}

pub fn stdout_trimmed(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn dir_name(dir: &Path) -> String {
    dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn ensure_git_repo(dir: &Path) -> Result<()> {
    if source_vfs::is_dir(&dir.join(".git")) {
        return Ok(());
    }
    Err(failed(format!("{} is not a git repository.", dir_name(dir))))
}

pub fn has_local_changes(dir: &Path) -> Result<bool> {
    Ok(!stdout_trimmed(&git(dir, &["status", "--porcelain"])?).is_empty())
}

pub fn current_branch(dir: &Path) -> Result<String> {
    let symbolic = git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    if symbolic.status.success() && !stdout_trimmed(&symbolic).is_empty() {
        return Ok(stdout_trimmed(&symbolic));
    }
    let branch = stdout_trimmed(&git(dir, &["rev-parse", "--abbrev-ref", "HEAD"])?);
    Ok(if branch.is_empty() { "main".to_string() } else { branch })
}

pub fn has_upstream(dir: &Path) -> Result<bool> {
    Ok(git(dir, &["rev-parse", "--verify", "@{upstream}"])?.status.success())
}

/// `(scheme, lower-case host, ":port" or "", path-and-rest)` of a `scheme://` URL, dropping any userinfo.
fn split_url(url: &str) -> Option<(&str, String, String, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let (host, port) = match host_port.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => (host, Some(port)),
        _ => (host_port, None),
    };
    Some((scheme, host.to_ascii_lowercase(), port.map(|p| format!(":{p}")).unwrap_or_default(), tail))
}

/// Origin URL with `user:token` in the authority. Credentials go on this one-shot URL only, never
/// into git config.
pub fn authed_remote(dir: &Path, user: &str, token: &str) -> Result<String> {
    let url = stdout_trimmed(&git(dir, &["remote", "get-url", "origin"])?);
    Ok(match split_url(&url) {
        Some((scheme, host, port, tail)) => format!("{scheme}://{user}:{token}@{host}{port}{tail}"),
        None => url,
    })
}

pub fn push_to(dir: &Path, branch: &str, creds: &Creds, set_upstream: bool) -> Result<Output> {
    let Some((user, token)) = creds else {
        return if set_upstream { git(dir, &["push", "-u", "origin", branch]) } else { git(dir, &["push"]) };
    };
    let target = authed_remote(dir, user, token)?;
    if !set_upstream {
        return git(dir, &["-c", "http.sslVerify=false", "push", target.as_str(), branch]);
    }
    let out = git(dir, &["-c", "http.sslVerify=false", "push", target.as_str(), branch])?;
    if out.status.success() {
        let upstream = format!("--set-upstream-to=origin/{branch}");
        git(dir, &["branch", upstream.as_str(), branch])?;
    }
    Ok(out)
}

pub fn pull_from(dir: &Path, creds: &Creds) -> Result<Output> {
    let Some((user, token)) = creds else {
        return git(dir, &["pull", "--ff-only"]);
    };
    let target = authed_remote(dir, user, token)?;
    let branch = current_branch(dir)?;
    git(dir, &["-c", "http.sslVerify=false", "pull", target.as_str(), branch.as_str(), "--ff-only"])
}

pub fn disable_ssl_verify(dir: &Path) -> Result<()> {
    git(dir, &["config", "http.sslVerify", "false"])?;
    Ok(())
}

/// A repo-relative path for `--literal-pathspecs` staging. Lexical only, since the path may not exist.
pub fn commit_path(given: &str) -> Result<String> {
    let outside = || failed(format!("Commit path is outside the mod directory: {given}"));
    let candidate = Path::new(given);
    if candidate.is_absolute() {
        return Err(failed(format!("Commit paths must be relative to the mod directory: {given}")));
    }
    let mut parts: Vec<String> = Vec::new();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop().ok_or_else(outside)?;
            }
            _ => return Err(outside()),
        }
    }
    if parts.is_empty() || parts.iter().any(|p| p.to_lowercase() == ".git") {
        return Err(failed(format!("Select files or subdirectories, not the repository root or .git: {given}")));
    }
    Ok(parts.join("/"))
}

/// Stages (all, or `paths`), commits and optionally pushes. Returns the new HEAD, or `""` when there
/// was nothing to commit.
pub fn git_commit(dir: &Path, name: &str, paths: Option<&[String]>, message: Option<&str>, push: bool, creds: &Creds) -> Result<String> {
    ensure_git_repo(dir)?;
    let mut selected: Vec<String> = Vec::new();
    if let Some(paths) = paths {
        if paths.is_empty() {
            return Err(failed("Select at least one path to commit."));
        }
        for path in paths {
            selected.push(commit_path(path)?);
        }
    }
    disable_ssl_verify(dir)?;
    if !has_local_changes(dir)? {
        return Ok(String::new());
    }

    let mut add = vec!["--literal-pathspecs", "add", "-A", "--"];
    add.extend(selected.iter().map(String::as_str));
    git_checked(dir, &add)?;

    let mut diff = vec!["--literal-pathspecs", "diff", "--cached", "--quiet", "--ignore-submodules", "--"];
    diff.extend(selected.iter().map(String::as_str));
    if git(dir, &diff)?.status.success() {
        return Ok(String::new());
    }

    let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let msg = message.map_or_else(|| format!("Update {name} via Mod Builder on {timestamp}"), str::to_string);
    if selected.is_empty() {
        git_checked(dir, &["commit", "-m", msg.as_str()])?;
    } else {
        let mut commit = vec!["--literal-pathspecs", "commit", "--only", "-m", msg.as_str(), "--"];
        commit.extend(selected.iter().map(String::as_str));
        git_checked(dir, &commit)?;
    }

    let sha = stdout_trimmed(&git(dir, &["rev-parse", "HEAD"])?);
    if push {
        let branch = current_branch(dir)?;
        let up = has_upstream(dir)?;
        let result = push_to(dir, &branch, creds, !up)?;
        if !result.status.success() {
            return Err(failed(format!(
                "Committed {sha}, but push failed (exit {}). Retry with modkit git push {name}.",
                result.status.code().unwrap_or(-1)
            )));
        }
    }
    Ok(sha)
}

pub fn git_pull(dir: &Path, creds: &Creds) -> Result<()> {
    ensure_git_repo(dir)?;
    disable_ssl_verify(dir)?;
    if has_local_changes(dir)? {
        return Err(failed("Local changes detected. Commit or checkout changes before pulling."));
    }
    if !git(dir, &["remote", "get-url", "origin"])?.status.success() {
        return Err(failed(format!("No 'origin' remote configured for {}", dir_name(dir))));
    }
    let out = pull_from(dir, creds)?;
    if !out.status.success() {
        return Err(failed(format!("Pull failed: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(())
}

pub fn git_push(dir: &Path, creds: &Creds) -> Result<()> {
    ensure_git_repo(dir)?;
    disable_ssl_verify(dir)?;
    let branch = current_branch(dir)?;
    let up = has_upstream(dir)?;
    let out = push_to(dir, &branch, creds, !up)?;
    if !out.status.success() {
        return Err(failed(format!("Push failed: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(())
}

/// Hard reset + clean untracked files.
pub fn git_checkout(dir: &Path) -> Result<()> {
    ensure_git_repo(dir)?;
    git_checked(dir, &["reset", "--hard", "HEAD"])?;
    git_checked(dir, &["clean", "-fd"])?;
    Ok(())
}

/// Deletes local LFS objects that origin verifiably stores. Returns prune's summary.
pub fn git_lfs_prune(dir: &Path, creds: &Creds) -> Result<String> {
    ensure_git_repo(dir)?;
    disable_ssl_verify(dir)?;
    if !git(dir, &["remote", "get-url", "origin"])?.status.success() {
        return Err(failed(format!("No 'origin' remote configured for {}", dir_name(dir))));
    }
    // Credentialed pushes target a URL, which never updates refs/remotes/origin/*; prune counts commits
    // missing from those refs as unpushed and keeps all their objects, so fetch them first.
    let mut prune: Vec<String> = ["lfs", "prune", "--force", "--verify-remote"].map(String::from).to_vec();
    let fetch = match creds {
        Some((user, token)) => {
            let target = authed_remote(dir, user, token)?;
            let out = git(dir, &["-c", "http.sslVerify=false", "fetch", &target, "+refs/heads/*:refs/remotes/origin/*"])?;
            let endpoint = format!("{target}{}", if target.ends_with(".git") { "/info/lfs" } else { ".git/info/lfs" });
            prune.splice(0..0, ["-c".to_string(), format!("lfs.url={endpoint}")]);
            out
        }
        None => git(dir, &["fetch", "origin"])?,
    };
    if !fetch.status.success() {
        return Err(failed(format!("Fetch failed: {}", String::from_utf8_lossy(&fetch.stderr).trim())));
    }
    let out = git(dir, &prune.iter().map(String::as_str).collect::<Vec<_>>())?;
    if !out.status.success() {
        let stdout = stdout_trimmed(&out);
        let text = if stdout.is_empty() { String::from_utf8_lossy(&out.stderr).trim().to_string() } else { stdout };
        return Err(failed(format!("LFS prune failed: {text}")));
    }
    Ok(stdout_trimmed(&out))
}

/// `DELETE url` with `Authorization: token <token>`: `Ok((status, body))`, `Err` when no response came.
pub type HttpDelete<'a> = &'a dyn Fn(&str, &str) -> std::result::Result<(u16, String), String>;

/// The real Gitea call: HTTPS without certificate checks.
pub fn http_delete(url: &str, token: &str) -> std::result::Result<(u16, String), String> {
    let resp = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .and_then(|client| client.delete(url).header("Authorization", format!("token {token}")).send())
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    Ok((status, resp.text().unwrap_or_default()))
}

/// Deletes the remote Gitea repository named by `origin` (`DELETE /api/v1/repos/{owner}/{repo}`).
/// A 404 counts as already deleted. Returns the log line for the outcome.
pub fn gitea_delete_repo(dir: &Path, token: &str, delete: HttpDelete) -> Result<String> {
    if token.is_empty() {
        return Err(failed("No Gitea token configured — cannot delete remote repository."));
    }
    let out = git(dir, &["remote", "get-url", "origin"])?;
    let remote = stdout_trimmed(&out);
    if !out.status.success() || remote.is_empty() {
        return Err(failed("No git remote 'origin' found — cannot delete remote repository."));
    }
    let unparsable = || failed(format!("Cannot parse owner/repo from remote URL: {remote}"));
    let (scheme, host, port, tail) = split_url(&remote).ok_or_else(unparsable)?;
    let path = tail.split(['?', '#']).next().unwrap_or_default();
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    if parts.len() < 2 {
        return Err(unparsable());
    }
    let (owner, repo) = (parts[0], parts[1].strip_suffix(".git").unwrap_or(parts[1]));
    let api_url = format!("{scheme}://{host}{port}/api/v1/repos/{owner}/{repo}");
    match delete(&api_url, token) {
        Ok((204, _)) => Ok("Remote Gitea repository deleted.".into()),
        Ok((404, _)) => Ok("Remote repo not found (already deleted?).".into()),
        Ok((status, body)) if status >= 400 => Err(failed(format!("Gitea API DELETE failed (HTTP {status}): {body}"))),
        Ok((status, _)) => Ok(format!("Unexpected response deleting remote repo (HTTP {status}).")),
        Err(err) => Err(failed(format!("Gitea API DELETE failed: {err}"))),
    }
}

pub struct GiteaSettings {
    pub url: String,
    pub user: String,
    pub org: String,
    pub token: String,
}

/// Progress sink for `gitea_init`; the flag marks messages logged as warnings.
pub type GitEmit<'a> = dyn FnMut(&str, bool) + 'a;

/// Gitea repo creation: POST to the API over HTTPS without certificate checks, then push. A repo that already exists (409) is pushed to as well.
fn create_remote_repo(api_url: &str, token: &str, payload: String, emit: &mut GitEmit) -> u16 {
    let sent = reqwest::blocking::Client::builder().danger_accept_invalid_certs(true).build().and_then(|client| {
        client
            .post(api_url)
            .header("Authorization", format!("token {token}"))
            .header("Content-Type", "application/json")
            .body(payload)
            .send()
    });
    match sent {
        Ok(resp) => {
            let code = resp.status().as_u16();
            if code >= 400 {
                let body = resp.text().unwrap_or_default();
                emit(&format!("API repo creation HTTP {code}: {body}"), true);
            }
            code
        }
        Err(error) => {
            emit(&format!("API repo creation failed: {error}"), true);
            0
        }
    }
}

pub fn gitea_init(dir: &Path, name: &str, game: &str, settings: &GiteaSettings, emit: &mut GitEmit) -> Result<()> {
    if settings.url.is_empty() || settings.user.is_empty() {
        emit("GITEA_URL and GITEA_USER must be set — skipping git init.", true);
        return Ok(());
    }
    if source_vfs::is_dir(&dir.join(".git")) {
        emit(&format!("{} is already a git repo — skipping init.", dir.display()), false);
        return Ok(());
    }
    let game_label = match game {
        "fo4" => "Fallout 4 mod".to_string(),
        "skyrimse" => "Skyrim SE mod".to_string(),
        "starfield" => "Starfield mod".to_string(),
        "" => "Mod".to_string(),
        other => format!("{other} mod"),
    };

    emit("Initializing local git repository...", false);
    git_checked(dir, &["init", "-q"])?;
    fs::write(dir.join(".gitignore"), text_mode(GITIGNORE)).map_err(GitError::Io)?;
    fs::write(dir.join(".gitattributes"), text_mode(GITATTRIBUTES)).map_err(GitError::Io)?;

    let owner = if settings.org.is_empty() { &settings.user } else { &settings.org };
    let remote_url = format!("{}/{owner}/{name}.git", settings.url.trim_end_matches('/'));
    git_checked(dir, &["remote", "add", "origin", remote_url.as_str()])?;
    disable_ssl_verify(dir)?;
    for pair in ["pack.threads=0", "lfs.concurrenttransfers=8", "lfs.batch=true"] {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        git(dir, &["config", key, value])?;
    }

    emit("Creating initial commit...", false);
    git_checked(dir, &["add", "-A"])?;
    let initial = format!("Initial mod structure for {name}");
    git_checked(dir, &["commit", "-q", "-m", initial.as_str()])?;
    let branch = current_branch(dir)?;
    let creds: Creds = Some((settings.user.clone(), settings.token.clone()));

    if !settings.token.is_empty() {
        emit("Creating remote Gitea repository...", false);
        let base = settings.url.trim_end_matches('/');
        let api_url = if settings.org.is_empty() {
            format!("{base}/api/v1/user/repos")
        } else {
            format!("{base}/api/v1/orgs/{}/repos", settings.org)
        };
        let payload = json!({
            "name": name,
            "description": format!("{game_label}: {name}"),
            "private": true,
        })
        .to_string();
        let status = create_remote_repo(&api_url, &settings.token, payload, emit);
        if status == 201 || status == 409 {
            emit("Pushing initial commit to Gitea...", false);
            let result = push_to(dir, &branch, &creds, true)?;
            if result.status.success() {
                emit("Git repo created via API and pushed.", false);
                return Ok(());
            }
            let text = String::from_utf8_lossy(&result.stderr);
            let text =
                if text.trim().is_empty() { String::from_utf8_lossy(&result.stdout).into_owned() } else { text.into_owned() };
            emit(
                &format!("Push failed after API create (rc={}): {}", result.status.code().unwrap_or(-1), text.trim()),
                true,
            );
        } else {
            emit(&format!("API repo creation failed (HTTP {status}) — trying push-to-create..."), true);
        }
    }

    emit("Pushing initial commit to Gitea...", false);
    let result = push_to(dir, &branch, &creds, true)?;
    if result.status.success() {
        emit("Git repo created and pushed (push-to-create).", false);
    } else if settings.token.is_empty() {
        emit(
            &format!(
                "Push failed (rc={}). No GITEA_TOKEN set for API fallback. Repo initialized locally — push manually when ready.",
                result.status.code().unwrap_or(-1)
            ),
            true,
        );
    }
    Ok(())
}

const GITIGNORE: &str = r#"# Build artifacts (rebuilt from source YAML + assets)
*.esp
*.esl
*.esm
# World and cell record folders are named after the plugin, so the patterns above would ignore them
!yaml/**/*.es[plm]/
!patches/*/yaml/**/*.es[plm]/
*.ba2
*.bsa
*.pex
release/

# Temp / intermediate files
*.assbin
*.tmp
*_deploy*
*_import*

# Per-machine Mod Builder tab settings
.builder.json

# Autosave files (Substance Painter, etc.)
*_autosave_*.spp

# xmake / Visual Studio build artifacts (xse plugins)
build/
build_*/
.xmake/
vsxmake*/
.vs/
.vscode/
.idea/
.cache/
compile_commands.json
*.sln
*.vcxproj*
*.pdb
*.exp
*.lib

# xse plugin install-staging output (regenerated by `xmake install` from src/ + web/)
F4SE/
SKSE/
SFSE/
NVSE/
FOSE/
PrismaUI_F4/
"#;

const GITATTRIBUTES: &str = r#"# 3D source files
*.fbx filter=lfs diff=lfs merge=lfs -text
*.3ds filter=lfs diff=lfs merge=lfs -text
*.obj filter=lfs diff=lfs merge=lfs -text
*.max filter=lfs diff=lfs merge=lfs -text
*.blend filter=lfs diff=lfs merge=lfs -text
*.nif filter=lfs diff=lfs merge=lfs -text

# Textures
*.dds filter=lfs diff=lfs merge=lfs -text
*.psd filter=lfs diff=lfs merge=lfs -text
*.spp filter=lfs diff=lfs merge=lfs -text

# Game meshes and behaviors
*.nif filter=lfs diff=lfs merge=lfs -text
*.hkx filter=lfs diff=lfs merge=lfs -text

# Audio
*.wav filter=lfs diff=lfs merge=lfs -text
*.fuz filter=lfs diff=lfs merge=lfs -text
*.xwm filter=lfs diff=lfs merge=lfs -text
*.lip filter=lfs diff=lfs merge=lfs -text

# CAD (Plasticity documents and STEP bodies)
*.step filter=lfs diff=lfs merge=lfs -text
*.stp filter=lfs diff=lfs merge=lfs -text
*.plasticity filter=lfs diff=lfs merge=lfs -text
"#;

/// Python's text-mode write translates "\n" to "\r\n" on Windows.
fn text_mode(text: &str) -> String {
    if cfg!(windows) { text.replace('\n', "\r\n") } else { text.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn run(dir: &Path, args: &[&str]) -> String {
        let out = git_checked(dir, args).unwrap_or_else(|e| panic!("git {args:?}: {e}"));
        stdout_trimmed(&out)
    }

    fn has_lfs() -> bool {
        Command::new("git").args(["lfs", "version"]).output().is_ok_and(|o| o.status.success())
    }

    fn url_of(path: &Path) -> String {
        format!("file:///{}", path.to_string_lossy().replace('\\', "/").trim_start_matches('/'))
    }

    fn lfs_repo(tmp: &Path) -> (PathBuf, String) {
        let remote = tmp.join("remote.git");
        fs::create_dir_all(&remote).unwrap();
        run(&remote, &["init", "--bare", "-q"]);
        let work = tmp.join("B21_Test");
        fs::create_dir_all(&work).unwrap();
        run(&work, &["init", "-q", "-b", "main"]);
        run(&work, &["config", "user.name", "Test"]);
        run(&work, &["config", "user.email", "test@example.invalid"]);
        run(&work, &["lfs", "install", "--local"]);
        run(&work, &["lfs", "track", "*.nif"]);
        fs::write(work.join("mesh.nif"), b"mesh".repeat(1000)).unwrap();
        run(&work, &["add", "."]);
        run(&work, &["commit", "-q", "-m", "Initial"]);
        let url = url_of(&remote);
        run(&work, &["remote", "add", "origin", &url]);
        (work, url)
    }

    fn local_lfs_objects(repo: &Path) -> Vec<String> {
        crate::undeploy::rglob_files(&repo.join(".git/lfs/objects"))
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect()
    }

    #[test]
    fn lfs_prune_drops_objects_pushed_to_a_url_without_tracking_refs() {
        if !has_lfs() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let (work, url) = lfs_repo(tmp.path());
        run(&work, &["push", "-q", &url, "main"]);
        assert_eq!(run(&work, &["for-each-ref", "refs/remotes"]), "");
        git_lfs_prune(&work, &None).unwrap();
        assert!(local_lfs_objects(&work).is_empty());
        assert_eq!(source_vfs::read(work.join("mesh.nif")).unwrap(), b"mesh".repeat(1000));
    }

    #[test]
    fn lfs_prune_keeps_objects_of_unpushed_commits() {
        if !has_lfs() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let (work, url) = lfs_repo(tmp.path());
        run(&work, &["push", "-q", &url, "main"]);
        fs::write(work.join("unpushed.nif"), b"unpushed".repeat(1000)).unwrap();
        run(&work, &["add", "unpushed.nif"]);
        run(&work, &["commit", "-q", "-m", "Local only"]);
        git_lfs_prune(&work, &None).unwrap();
        let pointer = run(&work, &["show", "HEAD:unpushed.nif"]);
        let oid = pointer.lines().find_map(|l| l.strip_prefix("oid sha256:")).unwrap().to_string();
        assert_eq!(local_lfs_objects(&work), vec![oid]);
    }

    #[test]
    fn delete_repo_calls_the_api_for_origin() {
        let tmp = tempfile::tempdir().unwrap();
        run(tmp.path(), &["init", "-q"]);
        assert!(gitea_delete_repo(tmp.path(), "tok", &|_, _| unreachable!()).unwrap_err().to_string().contains("No git remote"));
        run(tmp.path(), &["remote", "add", "origin", "https://me:old@Git.Example:3000/org/B21_X.git"]);
        let seen = std::cell::RefCell::new(Vec::new());
        let fake = |status: u16| {
            let seen = &seen;
            move |url: &str, token: &str| {
                seen.borrow_mut().push((url.to_string(), token.to_string()));
                Ok((status, "body".to_string()))
            }
        };
        assert_eq!(gitea_delete_repo(tmp.path(), "tok", &fake(204)).unwrap(), "Remote Gitea repository deleted.");
        assert_eq!(seen.borrow()[0], ("https://git.example:3000/api/v1/repos/org/B21_X".to_string(), "tok".to_string()));
        assert!(gitea_delete_repo(tmp.path(), "tok", &fake(404)).unwrap().contains("already deleted"));
        assert_eq!(gitea_delete_repo(tmp.path(), "tok", &fake(500)).unwrap_err().to_string(), "Gitea API DELETE failed (HTTP 500): body");
        assert!(gitea_delete_repo(tmp.path(), "", &fake(204)).unwrap_err().to_string().starts_with("No Gitea token"));
        assert!(gitea_delete_repo(tmp.path(), "tok", &|_, _| Err("refused".into())).unwrap_err().to_string().ends_with("refused"));
    }

    #[test]
    fn checkout_resets_and_cleans() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        run(d, &["init", "-q"]);
        run(d, &["config", "user.name", "T"]);
        run(d, &["config", "user.email", "t@example.invalid"]);
        fs::write(d.join("a.txt"), "one").unwrap();
        run(d, &["add", "."]);
        run(d, &["commit", "-q", "-m", "c"]);
        fs::write(d.join("a.txt"), "two").unwrap();
        fs::write(d.join("new.txt"), "x").unwrap();
        git_checkout(d).unwrap();
        assert_eq!(source_vfs::read_to_string(d.join("a.txt")).unwrap(), "one");
        assert!(!d.join("new.txt").exists());
        assert!(!has_local_changes(d).unwrap());
    }
}
