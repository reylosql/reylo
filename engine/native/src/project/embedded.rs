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
    /// text: none where the file writes any part of a database's URL itself rather than reading it from
    /// a variable, since that text may be a password. The `.env` files are never named.
    pub fn nameable(&self) -> Option<PathBuf> {
        let file = self.file.clone()?;
        let written = super::config::parse(&std::fs::read_to_string(&file).ok()?).ok()?;
        let variable = |url: &Option<String>| url.as_deref().is_none_or(|url| {
            let name = url.trim().strip_prefix("${").and_then(|rest| rest.strip_suffix('}'));
            name.is_some_and(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        });
        let written_out = written.api.is_some() || ![&written.url, &written.direct_url, &written.shadow_url].into_iter().all(variable);
        (!written_out).then_some(file)
    }
}

/// What the project file found from `dir` leaves out of the migrations' reads, `migrate.exclude`, as
/// JSON, which `reylo::migrate!()` compiles in, and the project file, where it may name it to Cargo.
pub fn exclude(dir: &Path) -> Result<(String, Option<PathBuf>), String> {
    let project = super::Project::resolve(dir, std::env::vars().collect())?;
    Ok((serde_json::to_string(project.exclude()?).map_err(|e| e.to_string())?, project.nameable()))
}

/// Whether the project file at or above `dir` declares the schema itself, in `migrate.schema`, in
/// place of `schema.sql`.
pub fn declares_schema(dir: &Path) -> Result<bool, String> {
    Ok(super::Project::resolve(dir, std::env::vars().collect())?.config.migrate.schema.is_some())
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
