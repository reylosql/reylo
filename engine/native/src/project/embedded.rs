//! The project the crate is in, as `reylo migrate` resolves it, read by `reylo::migrate!()` and by
//! the query macros' dependencies on its schema and lock: the project file through the engine's
//! own resolver, with none of the databases' engines or clients.

use std::path::{Path, PathBuf};

/// The project of the crate at `dir`, as `reylo migrate` resolves it: its directory, and the
/// directory of its own files (`reylo`, or the one the project file's `dir` names), where its
/// migrations, lock and `schema.sql` are.
pub fn home(dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    let project = super::Project::resolve(dir, std::env::vars().collect())?;
    let home = project.home()?;
    Ok((project.root, home))
}

/// The directory the project of code in `folder`, its links resolved, is read from: the crate's own,
/// `krate`, or a folder below it with configuration of its own that `folder` is in, as a `.sql` file
/// there reads it. `REYLO_CONFIG` names one project for the whole crate.
pub fn code_dir(krate: &Path, folder: &Path, env: &std::collections::HashMap<String, String>) -> PathBuf {
    let own = || {
        let dir = super::configured_dir(folder, env)?;
        let below = dir.strip_prefix(krate.canonicalize().ok()?).ok()?;
        (!below.as_os_str().is_empty()).then(|| krate.join(below))
    };
    let own = if env.get("REYLO_CONFIG").is_none_or(|file| file.is_empty()) { own() } else { None };
    own.unwrap_or_else(|| krate.to_path_buf())
}

impl super::Project {
    /// The project file, for a macro to name to Cargo, which it can do only by including the file's
    /// text: none where a database's URL is written in it, in a comment or a command too, since that can
    /// hold a password. A key that takes a URL reads it whole from a variable or a command. The `.env`
    /// files are never named.
    pub fn nameable(&self) -> Option<PathBuf> {
        let file = self.file.clone()?;
        let text = std::fs::read_to_string(&file).ok()?;
        let read = |url: &String| variables(url) || super::url_parts(url.trim()).is_ok_and(|parts| matches!(parts.as_slice(), [super::Part::Command(_)]));
        let safe = !writes_url(&text) && super::config::written_urls(&text).ok()?.iter().all(read);
        safe.then_some(file)
    }
}

/// Whether `url` is one variable and nothing else, its fallback another or none
/// (`${BUILD_DATABASE_URL:-${DATABASE_URL}}`).
fn variables(url: &str) -> bool {
    let url = url.trim();
    matches!(super::substitute::vars(url).as_slice(), [var] if var.written == url && var.fallback.is_none_or(|fallback| fallback.is_empty() || variables(fallback)))
}

/// Whether `text` holds a database's URL anywhere, or another that carries a login.
fn writes_url(text: &str) -> bool {
    text.match_indices("://").any(|(at, _)| {
        let scheme = text[..at].rsplit(|c: char| !c.is_ascii_alphanumeric() && !"+-.".contains(c)).next().unwrap_or_default().to_ascii_lowercase();
        let rest = text[at + 3..].split(|c: char| c.is_whitespace() || "\"'`".contains(c)).next().unwrap_or_default().to_ascii_lowercase();
        // ClickHouse is reached over HTTP, as a page a comment links is.
        let database = !matches!(scheme.as_str(), "http" | "https") && super::dialect_of(&format!("{scheme}://")).is_some();
        database || rest.contains('@') || ["password=", "token="].iter().any(|key| rest.contains(key))
    })
}

/// What the project file found from `dir` leaves out of the migrations' reads, `migrate.exclude`, as
/// JSON, which `reylo::migrate!()` compiles in, and the project file, where it may name it to Cargo.
pub fn exclude(dir: &Path) -> Result<(String, Option<PathBuf>), String> {
    let project = super::Project::resolve(dir, std::env::vars().collect())?;
    Ok((serde_json::to_string(project.exclude()?).map_err(|e| e.to_string())?, project.nameable()))
}

/// Whether the project file at or above `dir` declares the schema itself, in `migrate.schema`, in
/// place of the `schema.sql` in `home`, which is refused where the key doesn't name it.
pub fn declares_schema(dir: &Path, home: &Path) -> Result<bool, String> {
    let project = super::Project::resolve(dir, std::env::vars().collect())?;
    match project.unread_schema(&home.join("schema.sql"), |p| p.strip_prefix(&project.root).unwrap_or(p).to_string_lossy().replace('\\', "/")) {
        Some(error) => Err(error),
        None => Ok(project.config.migrate.schema.is_some()),
    }
}

/// Why a project whose files are in `home` (`shown` as its messages write it) can't have its
/// migrations read: it holds the lock under its name before 0.8.0, `reylo-lock.yaml`, alone or
/// beside `reylo.lock`, which `reylo migrate` refuses too, in the same words
/// (engine/migrate/tests/lock-refusal-cases.json). Read as no lock, it would run the migrations in
/// name order.
pub fn old_lock(home: &Path, shown: &str) -> Option<String> {
    if !home.join("reylo-lock.yaml").is_file() {
        return None;
    }
    let (was, is) = (format!("{shown}/reylo-lock.yaml"), format!("{shown}/reylo.lock"));
    let (was_word, is_word) = (shell_word(&was), shell_word(&is));
    Some(if home.join("reylo.lock").is_file() {
        format!("Both {was} and {is} exist\n  Reylo reads {is}, and ignores {was}, the lock's name before 0.8.0.\n  Delete {was} in git:\n    git rm {was_word}\n  Delete {was} in jj:\n    rm {was_word}")
    } else {
        format!("The lock still has its old name, {was}\n  Reylo ignores it under that name, and without a lock it would run the migrations in name order.\n  Rename it in git:\n    git mv {was_word} {is_word}\n  Rename it in jj:\n    mv {was_word} {is_word}")
    })
}

/// A path as one word of a shell command, quoted where a shell would split or read it, as `reylo
/// migrate` writes one (`shell_word` in engine/migrate/src/commands.rs).
fn shell_word(path: &str) -> String {
    if path.chars().all(|c| c.is_ascii_alphanumeric() || "_.$-/".contains(c)) {
        return path.to_string();
    }
    if cfg!(windows) {
        return format!("\"{}\"", path.replace('"', "\\\""));
    }
    format!("'{}'", path.replace('\'', "'\\''"))
}
