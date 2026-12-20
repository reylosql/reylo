//! The project file, `.reylo.yaml` (or `.reylo.yml`), and the connection it names, resolved as the
//! type check resolves them (src/project.ts): the file is `REYLO_CONFIG`, else the one beside the
//! nearest manifest ([`MANIFESTS`]: a `package.json`, a `Cargo.toml` or a `go.mod`) at or above the
//! working directory with a project file or migration markers, else the nearest manifest; with no
//! manifest there, the nearest project file at or above it. A `${VAR}` in any of its keys comes
//! from the process environment, then the `.env` files the project file names under `env`
//! (`.env.local`, then `.env`, beside it, by default), and a key that needs one nothing sets is
//! refused where it is read ([`Project::need`]); a `$(command)` in `direct_url` is replaced by what
//! the command prints. The type check's connection is `direct_url`, else `DATABASE_URL`.

use reylo_engine_core::config;
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::substitute;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[doc(hidden)]
pub mod embedded;

const PROJECT_FILES: &[&str] = &[".reylo.yaml", ".reylo.yml"];
/// The files that make a directory a project's root: a JavaScript package's, a Rust crate's or a Go
/// module's. The type check (`MANIFESTS` in src/project.ts) and the Go module's search
/// (`manifests` in go/internal/gen/project.go) keep the same list, and all three are held to
/// project-cases.json.
pub const MANIFESTS: &[&str] = &["package.json", "Cargo.toml", "go.mod"];
const DEFAULT_ENV_FILES: &[&str] = &[".env.local", ".env"];
/// How long a `$(command)` in `direct_url` may run, as the type check allows it: a password
/// manager's prompt is answered in that time.
const COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// The byte offset of a top-level `types:` key, the section removed on 2026-10-20.
fn types_key(text: &str) -> Option<usize> {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("types") {
            if rest.trim_start_matches([' ', '\t']).starts_with(':') {
                return Some(at);
            }
        }
        at += line.len();
    }
    None
}

/// Why a project can't be resolved, and whether its file is refused for a variable nothing sets, which
/// a setting the environment holds would mend.
#[derive(Debug, Clone)]
pub struct Unread {
    pub message: String,
    pub unset: bool,
}

impl From<String> for Unread {
    fn from(message: String) -> Unread {
        Unread { message, unset: false }
    }
}

pub struct Project {
    pub file: Option<PathBuf>,
    /// The directory a relative path in the project resolves against: the project file's, else its
    /// project's package's ([`project_package`]), else the working directory.
    pub root: PathBuf,
    /// The package the project was resolved for, whose `package.json` names the SQLite engines the
    /// app runs ([`sqlite_engines`]): the nearest one at or above its directory, which a workspace
    /// package that takes its repository's project keeps; else `root`.
    pub package: PathBuf,
    /// The working directory, which paths in messages are written from.
    cwd: PathBuf,
    pub config: config::Project,
    env_files: Vec<PathBuf>,
    /// What each of `env_files` set, read once as the project was resolved, so that every value
    /// taken from them, a command's environment included, agrees with the file's.
    env_file_values: Vec<HashMap<String, String>>,
    /// The files that decide which package is the project ([`Project::markers`]).
    markers: Vec<PathBuf>,
    env: HashMap<String, String>,
}

/// The variable `reylo migrate deploy --dry-run -- <command>` names its shadow database in, for the
/// command's analyses alone (`reylo_migrate::commands::ANALYSIS_URL`).
pub const ANALYSIS_URL: &str = "REYLO_ANALYSIS_URL";

/// The variables that ask a Rust build's analyses to read `reylo/.cache/` alone, first to last:
/// Reylo's own, then sqlx's, which a project on sqlx already sets in CI and in its Dockerfile for
/// sqlx's own macros ([`Project::offline`]).
pub const OFFLINE: [&str; 2] = ["REYLO_OFFLINE", "SQLX_OFFLINE"];

/// Whether `dir` is the home directory, `HOME` (`USERPROFILE` on Windows), as written or with its links resolved, since the working directory has them resolved.
pub fn is_home(dir: &Path, env: &HashMap<String, String>) -> bool {
    let home = env.get(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|h| !h.is_empty()).map(PathBuf::from);
    home.is_some_and(|h| dir == h || std::fs::canonicalize(&h).is_ok_and(|c| dir == c))
}

/// The directories a project is looked for in: `from` and those above it, up to the home directory and not including it. A home directory is no project's, though a stray `package.json` can sit there, and taking it would make every directory below it one project.
fn ancestors<'a>(from: &'a Path, env: &'a HashMap<String, String>) -> impl Iterator<Item = &'a Path> {
    from.ancestors().take_while(move |d| !is_home(d, env))
}

/// Whether `dir` holds one of [`MANIFESTS`].
pub fn is_package(dir: &Path) -> bool {
    MANIFESTS.iter().any(|m| dir.join(m).exists())
}

/// The nearest directory at or above `from`, below the home directory, that holds one of
/// [`MANIFESTS`], whichever is nearer, so that a crate or a Go module inside a JavaScript repository
/// is a project of its own.
pub fn package_dir(from: &Path, env: &HashMap<String, String>) -> Option<PathBuf> {
    ancestors(from, env).find(|d| is_package(d)).map(Path::to_path_buf)
}

/// The files that give a package configuration of its own: a project file or what Reylo Migrate
/// keeps in its Reylo directory (`reylo/`, as no project
/// file names another): its schema, its migrations and its lock. Its cache alone is not one, since a
/// type check writes it wherever it ran. The type check (`OWN_CONFIG` in src/project.ts) and the Go module's search
/// (`ownConfig` in go/internal/gen/project.go) keep the same list, all three held to
/// project-cases.json.
pub const OWN_CONFIG: &[&str] = &[".reylo.yaml", ".reylo.yml", "reylo/schema.sql", "reylo/migrations", "reylo/reylo.lock"];

/// Whether the package `dir` holds configuration of its own ([`OWN_CONFIG`]).
fn configured(dir: &Path) -> bool {
    is_package(dir) && OWN_CONFIG.iter().any(|name| dir.join(name).exists())
}

/// The directories a package's project is looked for in: `own` and those above it, below the home
/// directory, up to a `node_modules`, since a dependency is no part of the app's project.
fn project_ancestors<'a>(own: &'a Path, env: &'a HashMap<String, String>) -> impl Iterator<Item = &'a Path> {
    ancestors(own, env).take_while(|d| d.file_name() != Some(std::ffi::OsStr::new("node_modules")))
}

/// The package whose project the package at or above `from` belongs to: the nearest package at or
/// above it that holds configuration of its own ([`OWN_CONFIG`]), so that a workspace package with
/// none takes its repository's; else the nearest package itself; `None` outside any package. The
/// type check (`projectPackage` in src/project.ts) and the Go module's search (`projectDir` in
/// go/internal/gen/project.go) find the same one, all three held to project-cases.json.
pub fn project_package(from: &Path, env: &HashMap<String, String>) -> Option<PathBuf> {
    let own = package_dir(from, env)?;
    let found = project_ancestors(&own, env).find(|d| configured(d)).map(Path::to_path_buf);
    Some(found.unwrap_or(own))
}

/// The SQLite engines an app runs on, beside the SQLite the type check carries, as the dependencies of
/// its nearest `package.json` name them (`dependencies`, `devDependencies` and
/// `optionalDependencies`, the drivers src/sqlite-drivers.ts checks each statement on). They answer
/// some calls differently: Turso's own engine answers `uuid4()` with bytes where sqlean, which Turso
/// Cloud loads, writes the text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SqliteEngines {
    /// Turso's own engine, a rewrite of SQLite: `@tursodatabase/database` or `@tursodatabase/sync`.
    pub turso: bool,
    /// libSQL, SQLite's fork that Turso Cloud runs: `@libsql/client`, `libsql`, or
    /// `@tursodatabase/serverless`, which reaches Turso Cloud.
    pub libsql: bool,
}

/// The [`SqliteEngines`] of the project at or above `from`; none where it has no `package.json`
/// or one that can't be read.
pub fn sqlite_engines(from: &Path, env: &HashMap<String, String>) -> SqliteEngines {
    let Some(text) = package_dir(from, env).and_then(|dir| std::fs::read_to_string(dir.join("package.json")).ok()) else { return SqliteEngines::default() };
    let Ok(package) = serde_json::from_str::<serde_json::Value>(&text) else { return SqliteEngines::default() };
    let listed = |name: &str| ["dependencies", "devDependencies", "optionalDependencies"].iter().any(|key| package[key].get(name).is_some());
    SqliteEngines {
        turso: ["@tursodatabase/database", "@tursodatabase/sync"].iter().any(|n| listed(n)),
        libsql: ["@libsql/client", "libsql", "@tursodatabase/serverless"].iter().any(|n| listed(n)),
    }
}

/// The project file for the directory `from`: `REYLO_CONFIG`, from the working directory `cwd`,
/// else the one beside the manifest of its project's package ([`project_package`]), else, outside
/// any package, the nearest one at or above it, below the home directory.
pub fn find(from: &Path, cwd: &Path, env: &HashMap<String, String>) -> Option<PathBuf> {
    if let Some(file) = env.get("REYLO_CONFIG").filter(|f| !f.is_empty()) {
        return Some(cwd.join(file));
    }
    let beside = |d: &Path| PROJECT_FILES.iter().map(|name| d.join(name)).find(|p| p.exists());
    match project_package(from, env) {
        Some(dir) => beside(&dir),
        None => ancestors(from, env).find_map(beside),
    }
}

/// The root of the project of the directory `from`: its project file's directory ([`find`]), else
/// its project's package ([`project_package`]), else `from`.
pub fn project_root(from: &Path, cwd: &Path, env: &HashMap<String, String>) -> PathBuf {
    find(from, cwd, env).as_deref().and_then(Path::parent).map(Path::to_path_buf).or_else(|| project_package(from, env)).unwrap_or_else(|| from.to_path_buf())
}

/// A project file nearer `from` than the nearest manifest, which [`find`] never reads, and that
/// manifest: the project's file sits beside its manifest, so one below it would otherwise be
/// passed over without a word.
fn misplaced(from: &Path, env: &HashMap<String, String>) -> Option<(PathBuf, PathBuf)> {
    let dir = package_dir(from, env)?;
    let file = ancestors(from, env).take_while(|d| *d != dir).find_map(|d| PROJECT_FILES.iter().map(|name| d.join(name)).find(|p| p.exists()))?;
    Some((file, MANIFESTS.iter().map(|m| dir.join(m)).find(|m| m.exists())?))
}

/// The database a URL's scheme names, as the type check reads it (`dialectOf` in src/project.ts;
/// both are held to url-dialect-cases.json).
pub fn dialect_of(url: &str) -> Option<Dialect> {
    let scheme = url.split_once(':')?.0;
    if !scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
        return None;
    }
    Dialect::of_scheme(scheme)
}

/// The file a SQLite URL names, what an analysis opens for it, and the name its entries are kept by: [`reylo_engine_core::url`].
pub use reylo_engine_core::url::{sqlite_name, sqlite_path, sqlite_target};

/// The variables an env file sets, none when it is missing or cannot be read: [`parse_env`]. A byte
/// that is not UTF-8 reads as U+FFFD, as Node reads it.
pub fn read_env_file(path: &Path) -> HashMap<String, String> {
    std::fs::read(path).map(|bytes| parse_env(&String::from_utf8_lossy(&bytes))).unwrap_or_default()
}

/// An env file's variables, read as dotenv reads them, so that Reylo reads the value the app does. A
/// line ends at `\n`, `\r\n` or `\r`, and is `NAME=value`, `export ` before it or not; a line whose
/// first character is `#`, or that has no `=`, sets nothing. A value in double, single or back quotes
/// is what lies between them, lines included, when nothing but blanks and a comment follows the
/// closing quote on its line; any other value is its line up to the first `#`, spaces and tabs
/// trimmed, less a quote at each end. In a value that starts with a double quote, `\n` and `\r` are a
/// newline and a carriage return. The type check reads env files the same way (`readEnvFile` in
/// src/project.ts), and both are held to env-file-cases.json.
fn parse_env(text: &str) -> HashMap<String, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text).replace("\r\n", "\n").replace('\r', "\n");
    let blank = |c: char| c == ' ' || c == '\t';
    let line_end = |from: usize| text[from..].find('\n').map_or(text.len(), |n| from + n);
    let mut vars = HashMap::new();
    let mut at = 0;
    while at < text.len() {
        let mut end = line_end(at);
        let line = &text[at..end];
        let Some(eq) = line.find('=').filter(|_| !line.trim_start_matches(blank).starts_with('#')) else {
            at = end + 1;
            continue;
        };
        let name = line[..eq].trim_matches(blank);
        let name = name.strip_prefix("export").filter(|rest| rest.starts_with(blank)).map_or(name, |rest| rest.trim_start_matches(blank));
        let start = at + eq + 1 + line[eq + 1..].find(|c| !blank(c)).unwrap_or(line.len() - eq - 1);
        let mut raw = text[start..end].split('#').next().unwrap_or_default().trim_end_matches(blank);
        if let Some(quote) = text[start..].chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) {
            // The quote closes, as in dotenv, at the first quote of its kind that no backslash
            // escapes, or else at an escaped one before it, the last first: at the first of these
            // that nothing but blanks and a comment follows on its line.
            let next = |from: usize| text[from..].find(quote).map(|n| from + n);
            let mut escaped = Vec::new();
            let mut close = next(start + 1);
            while let Some(p) = close.filter(|&p| text.as_bytes()[p - 1] == b'\\') {
                escaped.push(p);
                close = next(p + 1);
            }
            let clean = |p: usize| text[p + 1..line_end(p)].trim_start_matches(blank).chars().next().is_none_or(|c| c == '#');
            if let Some(closes) = close.into_iter().chain(escaped.into_iter().rev()).find(|&p| clean(p)) {
                raw = &text[start..=closes];
                end = line_end(closes);
            }
        }
        let mut value = match raw.chars().next() {
            Some(q @ ('"' | '\'' | '`')) if raw.len() > 1 && raw.ends_with(q) => raw[1..raw.len() - 1].to_string(),
            _ => raw.to_string(),
        };
        if raw.starts_with('"') {
            value = value.replace("\\n", "\n").replace("\\r", "\r");
        }
        if !name.is_empty() && name.chars().enumerate().all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())) {
            vars.insert(name.to_string(), value);
        }
        at = end + 1;
    }
    vars
}

/// Why a file could not be read, as the type check says it (`unreadable` in src/project.ts).
/// A directory is named as one, though Windows refuses to open one as access denied.
fn unreadable(path: &Path, e: &std::io::Error) -> String {
    if path.is_dir() {
        return "it is a directory".into();
    }
    match e.kind() {
        std::io::ErrorKind::NotFound => "it does not exist".into(),
        std::io::ErrorKind::PermissionDenied => "permission to read it is denied".into(),
        _ => e.to_string(),
    }
}

/// The 1-based line and column of a byte offset, the column in characters.
fn place(text: &str, offset: usize) -> String {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    format!("{line}:{column}")
}

/// Cargo sets CARGO_CRATE_NAME for rustc and rustdoc, and OUT_DIR for build scripts.
/// CARGO_MANIFEST_DIR alone also reaches binaries launched by `cargo run`.
fn cargo_build(env: &HashMap<String, String>) -> bool {
    env.contains_key("CARGO_CRATE_NAME") || env.contains_key("OUT_DIR")
}

impl Project {
    /// The project of the working directory `cwd`.
    pub fn resolve(cwd: &Path, env: HashMap<String, String>) -> Result<Project, String> {
        Project::resolve_from(cwd, cwd, env)
    }

    /// The project of the directory `from`, as the type check finds a `.sql` file's from the
    /// file's own directory, with `REYLO_CONFIG` and every path a message names read from the
    /// working directory `cwd`.
    pub fn resolve_from(from: &Path, cwd: &Path, env: HashMap<String, String>) -> Result<Project, String> {
        Project::read_from(from, cwd, env).map_err(|unread| unread.message)
    }

    /// [`Project::resolve_from`], saying too whether the file is refused for a variable nothing sets.
    pub fn read_from(from: &Path, cwd: &Path, env: HashMap<String, String>) -> Result<Project, Unread> {
        let file = find(from, cwd, &env);
        if env.get("REYLO_CONFIG").is_none_or(|f| f.is_empty()) {
            if let Some((unread, manifest)) = misplaced(from, &env) {
                return Err(format!("{} is not read: Reylo reads the project file beside {}; move it there, or name it in REYLO_CONFIG.", shown(cwd, &unread), shown(cwd, &manifest)).into());
            }
        }
        let root = project_root(from, cwd, &env);
        // Both names beside one another: whichever were read, edits to the other would do nothing.
        // Said before anything wrong inside one, which keeping the other may leave moot. An empty
        // REYLO_CONFIG names no file, as `find` reads it.
        let both: Vec<PathBuf> = PROJECT_FILES.iter().map(|name| root.join(name)).collect();
        if env.get("REYLO_CONFIG").is_none_or(|f| f.is_empty()) && both.iter().all(|p| p.exists()) {
            return Err(format!("{} are both project files; keep one.", both.iter().map(|p| shown(cwd, p)).collect::<Vec<_>>().join(" and ")).into());
        }
        let mut config = config::Project::default();
        let in_root = |files: Option<Vec<String>>| -> Vec<PathBuf> { files.unwrap_or_else(|| DEFAULT_ENV_FILES.iter().map(|s| s.to_string()).collect()).iter().map(|f| root.join(f)).collect() };
        let mut env_files = in_root(None);
        let mut env_file_values = None;
        if let Some(path) = &file {
            let text = std::fs::read_to_string(path).map_err(|e| format!("Cannot read {}: {}.", shown(cwd, path), unreadable(path, &e)))?;
            if let Some(at) = types_key(&text) {
                return Err(format!("{}:{}: types: the types section was removed on 2026-10-20. Reylo now gives every value one type on every driver, whatever the driver's settings: a 64-bit integer is a BigInt, a decimal its exact text, a timestamptz its ISO 8601 text in UTC, a date and a timestamp their text, JSON parsed and binary data a Uint8Array. Delete the section.", shown(cwd, path), place(&text, at)).into());
            }
            let refused = |e: config::ConfigError, env_files: &[PathBuf]| match e.unset {
                // It names no value, only the variables, so it is said whole even to Cargo.
                Some(unset) => Unread { message: unset_message(&shown(cwd, path), &unset.key, &unset.names, cwd, env_files), unset: true },
                None => {
                    // Cargo caches compiler diagnostics. A YAML error can quote a whole database URL.
                    let why = if cargo_build(&env) { "invalid project file" } else { &e.message };
                    format!("{}:{}: {why}", shown(cwd, path), place(&text, e.start)).into()
                }
            };
            // The files its variables are read from first, which the `env` key names from the environment alone.
            env_files = in_root(config::env_files(&text, &env).map_err(|e| refused(e, &[]))?);
            let values: Vec<HashMap<String, String>> = env_files.iter().map(|p| read_env_file(p)).collect();
            let files = file_variables(&values);
            config = config::read(&text, config::Variables { environment: Some(&env), files: Some(&files) }).map_err(|e| refused(e, &env_files))?;
            env_file_values = Some(values);
        }
        let env_file_values = env_file_values.unwrap_or_else(|| env_files.iter().map(|p| read_env_file(p)).collect());
        // The files that decide which package is the project: configuration of its own in each
        // package from this one up to the project's, which one created moves, and one removed may.
        let mut markers = Vec::new();
        if env.get("REYLO_CONFIG").is_none_or(|f| f.is_empty()) {
            if let Some(own) = package_dir(from, &env) {
                for dir in project_ancestors(&own, &env) {
                    if is_package(dir) {
                        markers.extend(OWN_CONFIG.iter().map(|name| dir.join(name)));
                    }
                    if dir == root && configured(dir) {
                        break;
                    }
                }
            }
        }
        let package = package_dir(from, &env).unwrap_or_else(|| root.clone());
        Ok(Project { file, root, package, cwd: cwd.to_path_buf(), config, env_files, env_file_values, markers, env })
    }

    /// The `.env` files the project reads, in the order a variable is looked up in them.
    pub fn env_files(&self) -> &[PathBuf] {
        &self.env_files
    }

    /// The files that decide which package is the project: configuration of its own ([`OWN_CONFIG`])
    /// in each package from the one it was resolved for up to the project's, or, where no package has
    /// any, up to the last below the home directory (`markers` in src/project.ts).
    pub fn markers(&self) -> &[PathBuf] {
        &self.markers
    }

    /// Whether a parameter the statement does not type is an error: unless the file says `allow_untyped_params: true`.
    pub fn strict_params(&self) -> bool {
        !self.config.allow_untyped_params.unwrap_or(false)
    }

    /// That the file sets `url`, which the type check does not read, and no `direct_url`.
    pub fn notice(&self) -> Option<String> {
        (self.config.url.is_some() && self.config.direct_url.is_none()).then(|| format!("{}: Reylo does not read url; set direct_url to the dev database Reylo reads your types from (it uses DATABASE_URL meanwhile)", self.shown_file()))
    }

    /// What a run with no connection is told: where to set one, naming the env files it read and
    /// where the project file is (or would be), from the working directory.
    pub fn missing_url(&self) -> String {
        let shown_files: Vec<String> = self.env_files.iter().map(|p| shown(&self.cwd, p)).collect();
        let files = match shown_files.split_last() {
            None => String::new(),
            Some((last, [])) => format!(", {last}"),
            Some((last, rest)) => format!(", {} or {last}", rest.join(", ")),
        };
        if self.config.url.is_some() && self.config.direct_url.is_none() {
            format!("No database URL: {} sets url, which Reylo does not read; set direct_url there, or DATABASE_URL in the environment{files}.", self.shown_file())
        } else {
            format!("No database URL: set DATABASE_URL in the environment{files}, or \"direct_url\" in {}.", self.shown_file())
        }
    }

    /// The database an analysis reads: the shadow that `reylo migrate deploy --dry-run -- <command>`
    /// runs its command on, which it names in `REYLO_ANALYSIS_URL` in the command's environment, else
    /// [`Project::type_check_url`]. The migrations' commands read `type_check_url` alone, so a deploy
    /// run inside that command still reaches the project's database.
    pub fn analysis_url(&self) -> Result<Option<(String, String)>, String> {
        match self.env.get(ANALYSIS_URL).filter(|url| !url.is_empty()) {
            Some(url) => Ok(Some((url.clone(), "the shadow database of reylo migrate deploy --dry-run".into()))),
            None => self.type_check_url(),
        }
    }

    /// Whether `direct_url` runs a command, which [`Project::type_check_url`] runs again when the
    /// database refuses the login, as a short-lived token's command must; never where an analysis reads
    /// a dry run's shadow.
    pub fn url_runs_command(&self) -> bool {
        !self.env.get(ANALYSIS_URL).is_some_and(|url| !url.is_empty()) && self.config.direct_url.as_deref().is_some_and(|u| url_parts(u).is_ok_and(|parts| parts.iter().any(|p| matches!(p, Part::Command(_)))))
    }

    /// Where an analysis is asked to read the cache alone and never the database, as a message names
    /// it (`SQLX_OFFLINE in the environment`). The first of [`OFFLINE`] set in the environment decides,
    /// empty being unset, and `true` in any case or `1` turns it on, as sqlx reads `SQLX_OFFLINE`; so
    /// `REYLO_OFFLINE=false` keeps Reylo's analyses online beside `SQLX_OFFLINE=true`. Never from an
    /// env file: Cargo recompiles a crate when a variable of its environment changes, not when an env
    /// file does, and a project may commit `SQLX_OFFLINE=true` in `.env` beside sqlx's own committed
    /// cache, where Reylo's is ignored. A dry run's shadow is read whatever either says: its analyses
    /// check the migrations it is about to deploy.
    pub fn offline(&self) -> Option<String> {
        if self.env.get(ANALYSIS_URL).is_some_and(|url| !url.is_empty()) {
            return None;
        }
        let (name, value) = OFFLINE.iter().find_map(|name| self.env.get(*name).filter(|v| !v.is_empty()).map(|v| (name, v)))?;
        (value.eq_ignore_ascii_case("true") || value == "1").then(|| format!("{name} in the environment"))
    }

    /// A variable from the environment, else the first env file that sets it, and where it was set,
    /// for a message: `DATABASE_URL in .env`.
    fn found(&self, name: &str) -> Option<(String, String)> {
        if let Some(v) = self.env.get(name) {
            return Some((v.clone(), format!("{name} in the environment")));
        }
        self.env_files.iter().zip(&self.env_file_values).find_map(|(p, values)| values.get(name).map(|v| (v.clone(), format!("{name} in {}", shown(&self.cwd, p)))))
    }

    /// The project file, or where one would go: beside the project's root.
    fn shown_file(&self) -> String {
        shown(&self.cwd, &self.file.clone().unwrap_or_else(|| self.root.join(PROJECT_FILES[0])))
    }

    /// Refuses `key` where its value, or a key's above or below it, names a variable nothing sets,
    /// with no fallback ([`config::Project::unset`]): what a host checks before it reads a key.
    pub fn need(&self, key: &str) -> Result<(), String> {
        let within = |inner: &str, outer: &str| inner.strip_prefix(outer).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
        match self.config.unset.iter().find(|(held, _)| within(held, key) || within(key, held)) {
            Some((held, names)) => Err(self.unset(held, names)),
            None => Ok(()),
        }
    }

    /// Refuses the generator `name` where its command names a variable nothing sets: by its own key
    /// alone, since a generator's name may hold a `.` and so look like another's key below it.
    pub fn generator(&self, name: &str) -> Result<(), String> {
        let key = format!("generators.{name}");
        match self.config.unset.get(&key) {
            Some(names) => Err(self.unset(&key, names)),
            None => Ok(()),
        }
    }

    /// The directory of the project's own files, `dir` (`reylo` when absent) beside the project file.
    pub fn home(&self) -> Result<PathBuf, String> {
        self.need("dir")?;
        Ok(self.root.join(self.config.dir.as_deref().unwrap_or("reylo")))
    }

    /// `shadow_url`, where the file sets it.
    pub fn shadow_url(&self) -> Result<Option<&str>, String> {
        self.need("shadow_url")?;
        Ok(self.config.shadow_url.as_deref())
    }

    /// `migrate.exclude`, what the migrations leave out.
    pub fn exclude(&self) -> Result<&config::Exclude, String> {
        self.need("migrate.exclude")?;
        Ok(&self.config.migrate.exclude)
    }

    /// `text`, a part of a command key's value, with each `${VAR}` replaced ([`substitute`]) from
    /// the environment, then the env files: the variables nothing sets added to `missing`, and where
    /// each one read was set to `sources`.
    fn substitute(&self, text: &str, missing: &mut Vec<String>, sources: &mut Vec<String>) -> String {
        let read = substitute::substitute(text, &|name| self.found(name).map(|(value, _)| value));
        missing.extend(read.unset);
        sources.extend(read.read.iter().filter_map(|name| self.found(name).map(|(_, source)| source)));
        read.text
    }

    /// The message for a key that names variables nothing sets.
    fn unset(&self, key: &str, names: &[String]) -> String {
        unset_message(&self.shown_file(), key, names, &self.cwd, &self.env_files)
    }

    /// The type check's connection, `direct_url`, its `$(command)`s run, else `DATABASE_URL`, and
    /// where it came from, for a message: `"direct_url" in .reylo.yaml, DB_PASSWORD in .env`.
    pub fn type_check_url(&self) -> Result<Option<(String, String)>, String> {
        let Some(written) = &self.config.direct_url else { return Ok(self.found("DATABASE_URL")) };
        let parts = url_parts(written).map_err(|open| format!("{}: \"direct_url\" opens $( at column {} and never closes it.", self.shown_file(), written[..open].chars().count() + 1))?;
        let encoded = in_userinfo(&parts);
        // Every `${VAR}` of the text first: a project that cannot be used anyway runs no command,
        // so that it asks for no password.
        let mut missing = Vec::new();
        let mut sources = vec![format!("\"direct_url\" in {}", self.shown_file())];
        let texts: Vec<Option<String>> = parts.iter().map(|part| match part {
            Part::Text(t) => Some(self.substitute(t, &mut missing, &mut sources)),
            Part::Command(_) => None,
        }).collect();
        if !missing.is_empty() {
            return Err(self.unset("direct_url", &missing));
        }
        let mut url = String::new();
        for (k, part) in parts.iter().enumerate() {
            match part {
                Part::Text(_) => url.push_str(texts[k].as_deref().unwrap_or_default()),
                Part::Command(c) => {
                    let value = self.command_output(c).map_err(|why| {
                        // Neither the command nor its stderr belongs in Cargo's diagnostics.
                        if cargo_build(&self.env) {
                            format!("{}: a command in direct_url failed. Run it separately to see the error.", self.shown_file())
                        } else {
                            format!("{}: \"direct_url\" runs `{c}`, {why}.", self.shown_file())
                        }
                    })?;
                    url.push_str(&if encoded.contains(&k) { percent_encode(&value) } else { value });
                }
            }
        }
        Ok(Some((url, sources.join(", "))))
    }

    /// `migrate.schema`, the schema's SQL, each `${VAR}` replaced and each `$(command)` by what it
    /// prints, as in `direct_url`; None where the file sets none. A command's output is taken as it
    /// is, never read for `${…}` or `$(…)` again.
    pub fn migrate_schema(&self) -> Result<Option<String>, String> {
        let Some(written) = &self.config.migrate.schema else { return Ok(None) };
        let parts = url_parts(written).map_err(|open| format!("{}: \"migrate.schema\" opens $( at column {} and never closes it.", self.shown_file(), written[..open].chars().count() + 1))?;
        // Every `${VAR}` first, so that a schema that cannot be read runs no command.
        let mut missing = Vec::new();
        let texts: Vec<Option<String>> = parts.iter().map(|part| match part {
            Part::Text(t) => Some(self.substitute(t, &mut missing, &mut Vec::new())),
            Part::Command(_) => None,
        }).collect();
        if !missing.is_empty() {
            return Err(self.unset("migrate.schema", &missing));
        }
        let mut sql = String::new();
        for (k, part) in parts.iter().enumerate() {
            match part {
                Part::Text(_) => sql.push_str(texts[k].as_deref().unwrap_or_default()),
                Part::Command(c) => sql.push_str(&self.command_output(c).map_err(|why| format!("{}: \"migrate.schema\" runs `{c}`, {why}.", self.shown_file()))?),
            }
        }
        // A schema of no SQL would have every table dropped, as a variable set empty makes one.
        if sql.trim().is_empty() {
            return Err(format!("{}: \"migrate.schema\" declares no SQL.", self.shown_file()));
        }
        Ok(Some(sql))
    }

    /// Whether reading `migrate.schema` runs a command, which a deploy never does.
    pub fn migrate_schema_runs(&self) -> bool {
        self.config.migrate.schema.as_deref().is_some_and(|w| url_parts(w).map_or(true, |parts| parts.iter().any(|p| matches!(p, Part::Command(_)))))
    }

    /// The process environment merged over the project's `.env` files, the first file winning over
    /// later ones and the process environment winning over all of them. On Windows, variable names
    /// are compared case-insensitively so `.env` keys never collide with process keys of another case.
    pub fn resolved_env(&self) -> HashMap<String, String> {
        let mut env: HashMap<String, String> = HashMap::new();
        let insert = |env: &mut HashMap<String, String>, k: String, v: String| {
            if cfg!(windows) {
                if let Some(existing) = env.keys().find(|ek| ek.eq_ignore_ascii_case(&k)).cloned() {
                    env.remove(&existing);
                }
            }
            env.insert(k, v);
        };
        for values in self.env_file_values.iter().rev() {
            for (k, v) in values {
                insert(&mut env, k.clone(), v.clone());
            }
        }
        for (k, v) in &self.env {
            insert(&mut env, k.clone(), v.clone());
        }
        env
    }

    fn command_output(&self, command: &str) -> Result<String, String> {
        let env = self.resolved_env();
        let (ended, stdout, stderr) = run_command(command, &self.root, &env)?;
        if let Some(how) = ended {
            let said = String::from_utf8_lossy(&stderr).lines().map(str::trim).find(|l| !l.is_empty()).map(|l| format!(": {}", l.chars().take(300).collect::<String>())).unwrap_or_default();
            return Err(format!("which {how}{said}"));
        }
        let value = String::from_utf8_lossy(&stdout).trim_end_matches(['\r', '\n']).to_string();
        if value.is_empty() {
            Err("which printed nothing".into())
        } else {
            Ok(value)
        }
    }
}

/// The variables the env files set, each file's `values`, the first file to set one winning.
fn file_variables(values: &[HashMap<String, String>]) -> HashMap<String, String> {
    let mut variables = HashMap::new();
    for file in values {
        for (name, value) in file {
            variables.entry(name.clone()).or_insert_with(|| value.clone());
        }
    }
    variables
}

/// The message for a key of the project file `file` that names variables nothing sets, which
/// names the env files read: none for `env`, which reads the environment alone.
fn unset_message(file: &str, key: &str, names: &[String], cwd: &Path, env_files: &[PathBuf]) -> String {
    let named = names.iter().map(|n| format!("${{{n}}}")).collect::<Vec<_>>().join(", ");
    if key == "env" {
        return format!("{file}: \"env\" names {named}, which the environment does not set.");
    }
    let files = env_files.iter().map(|p| shown(cwd, p)).collect::<Vec<_>>().join(" nor ");
    format!("{file}: \"{key}\" names {named}, which neither the environment nor {files} sets.")
}

/// Runs a `$(command)` of the project file in `cwd` with `env` alone and its standard input empty:
/// how it failed, if it did (`exited with code 1`), and what it printed to each stream. On Windows
/// it runs in Reylo's own shell ([`crate::shell`]), which reads it as `sh -c` does elsewhere.
#[cfg(windows)]
fn run_command(command: &str, cwd: &Path, env: &HashMap<String, String>) -> Result<(Option<String>, Vec<u8>, Vec<u8>), String> {
    let ended = crate::shell::output(command, cwd, env, COMMAND_TIMEOUT)?;
    let how = match ended.code {
        None => return Err(format!("which did not finish within {} s", COMMAND_TIMEOUT.as_secs())),
        Some(0) => None,
        Some(code) => Some(format!("exited with code {code}")),
    };
    Ok((how, ended.stdout, ended.stderr))
}

#[cfg(not(windows))]
fn run_command(command: &str, cwd: &Path, env: &HashMap<String, String>) -> Result<(Option<String>, Vec<u8>, Vec<u8>), String> {
    let mut child = std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("which could not start: {e}"))?;
    // Both streams are read as the command writes them, so that one that writes more than a
    // pipe holds never blocks before it exits.
    let drain = |stream: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut stream) = stream {
                let _ = std::io::Read::read_to_end(&mut stream, &mut bytes);
            }
            bytes
        })
    };
    let stdout = drain(child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    let stderr = drain(child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    let started = std::time::Instant::now();
    while child.try_wait().map_err(|e| format!("which could not be waited for: {e}"))?.is_none() {
        if started.elapsed() > COMMAND_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("which did not finish within {} s", COMMAND_TIMEOUT.as_secs()));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let status = child.wait().map_err(|e| format!("which could not be waited for: {e}"))?;
    let how = match status.code() {
        _ if status.success() => None,
        Some(code) => Some(format!("exited with code {code}")),
        None => Some(format!("ended on {}", signal_name(&status))),
    };
    Ok((how, stdout.join().unwrap_or_default(), stderr.join().unwrap_or_default()))
}

/// The signal that ended a process, named as Node names it (`SIGTERM`), or by its number where
/// its name differs between systems.
#[cfg(not(windows))]
fn signal_name(status: &std::process::ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        // The numbers POSIX systems share.
        const NAMES: &[(i32, &str)] = &[(1, "SIGHUP"), (2, "SIGINT"), (3, "SIGQUIT"), (4, "SIGILL"), (5, "SIGTRAP"), (6, "SIGABRT"), (8, "SIGFPE"), (9, "SIGKILL"), (11, "SIGSEGV"), (13, "SIGPIPE"), (14, "SIGALRM"), (15, "SIGTERM")];
        if let Some(signal) = status.signal() {
            return NAMES.iter().find(|(n, _)| *n == signal).map_or_else(|| format!("signal {signal}"), |(_, name)| name.to_string());
        }
    }
    let _ = status;
    "a signal".into()
}

/// A path as messages write it, as the type check writes it (Node's `path.relative`): from the
/// working directory, with `/`, `..` where it lies above it (`../.reylo.yaml`), whole where it is
/// the working directory itself, and whole with `/` where it is on another drive. Windows compares
/// the parts whatever their case, as Node does there.
fn shown(cwd: &Path, path: &Path) -> String {
    let (from, to) = (lexical(cwd), lexical(path));
    let same = |a: &std::path::Component, b: &std::path::Component| if cfg!(windows) { a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase() } else { a == b };
    let common = from.components().zip(to.components()).take_while(|(a, b)| same(a, b)).count();
    if common == from.components().count() && common == to.components().count() {
        return path.to_string_lossy().into_owned();
    }
    if common == 0 {
        return to.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    }
    let up = from.components().skip(common).map(|_| "..".to_string());
    up.chain(to.components().skip(common).map(|c| c.as_os_str().to_string_lossy().into_owned())).collect::<Vec<_>>().join("/")
}

/// A path with its `.` and `..` resolved by name alone, as Node's `path.resolve` does.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !matches!(out.components().next_back(), None | Some(std::path::Component::RootDir | std::path::Component::Prefix(_))) {
                    out.pop();
                }
            }
            c => out.push(c),
        }
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Text(String),
    Command(String),
}

/// `direct_url` or `migrate.schema` cut into its text and its `$(command)`s. A command ends at the `)` that balances its
/// `$(`, outside quotes, as in a shell; a `$(` left open is the offset it opens at.
fn url_parts(written: &str) -> Result<Vec<Part>, usize> {
    let b = written.as_bytes();
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut i = 0;
    while i < b.len() {
        if !(b[i] == b'$' && b.get(i + 1) == Some(&b'(')) {
            let width = written[i..].chars().next().map_or(1, char::len_utf8);
            text.push_str(&written[i..i + width]);
            i += width;
            continue;
        }
        let mut depth = 1;
        let mut quote: Option<u8> = None;
        let mut j = i + 2;
        while j < b.len() && depth > 0 {
            let c = b[j];
            match quote {
                Some(q) if c == q => quote = None,
                Some(b'"') if c == b'\\' => j += 1,
                Some(_) => {}
                None if c == b'\'' || c == b'"' => quote = Some(c),
                None if c == b'\\' => j += 1,
                None if c == b'(' => depth += 1,
                None if c == b')' => depth -= 1,
                None => {}
            }
            j += 1;
        }
        if depth > 0 {
            return Err(i);
        }
        if !text.is_empty() {
            parts.push(Part::Text(std::mem::take(&mut text)));
        }
        parts.push(Part::Command(written[i + 2..j - 1].to_string()));
        i = j;
    }
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
    Ok(parts)
}

/// The commands whose output lands in the URL's user or password, between `://` and the `@` that
/// ends them: their output is percent-encoded there, as a password with `/`, `@` or `?` in it would
/// otherwise end the user part early.
fn in_userinfo(parts: &[Part]) -> Vec<usize> {
    let mut skeleton = String::new();
    let mut placed = Vec::new();
    for (k, part) in parts.iter().enumerate() {
        match part {
            Part::Text(t) => skeleton.push_str(t),
            Part::Command(_) => {
                placed.push((skeleton.len(), k));
                skeleton.push('\0');
            }
        }
    }
    let Some(scheme) = skeleton.find("://") else { return vec![] };
    let start = scheme + 3;
    let authority_end = skeleton[start..].find(['/', '?', '#']).map_or(skeleton.len(), |e| start + e);
    let Some(userinfo_end) = skeleton[..authority_end].rfind('@') else { return vec![] };
    placed.into_iter().filter(|(at, _)| *at >= start && *at < userinfo_end).map(|(_, k)| k).collect()
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')') { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_commands_out_of_a_url() {
        assert_eq!(url_parts("postgres://u:$(pass show db)@h/db").unwrap(), vec![Part::Text("postgres://u:".into()), Part::Command("pass show db".into()), Part::Text("@h/db".into())]);
        assert_eq!(url_parts("x$(echo ')')y").unwrap(), vec![Part::Text("x".into()), Part::Command("echo ')'".into()), Part::Text("y".into())]);
        assert_eq!(url_parts("x$(echo").unwrap_err(), 1);
        assert_eq!(in_userinfo(&url_parts("postgres://u:$(p)@h/$(d)").unwrap()), vec![1]);
        assert_eq!(percent_encode("a/b@c"), "a%2Fb%40c");
    }

    #[test]
    fn finds_the_project_file_as_the_type_check_does() {
        let root = std::env::temp_dir().join(format!("reylo-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sub = root.join("app/src/queries");
        std::fs::create_dir_all(&sub).unwrap();
        // Outside any package, the nearest project file at or above.
        std::fs::write(root.join(".reylo.yaml"), "").unwrap();
        assert_eq!(find(&sub, &sub, &HashMap::new()), Some(root.join(".reylo.yaml")));
        // Inside one, the file beside its package.json alone, as src/project.ts finds it.
        std::fs::write(root.join("app/package.json"), "{}").unwrap();
        assert_eq!(find(&sub, &sub, &HashMap::new()), None);
        std::fs::write(root.join("app/.reylo.yml"), "").unwrap();
        assert_eq!(find(&sub, &sub, &HashMap::new()), Some(root.join("app/.reylo.yml")));
        assert_eq!(Project::resolve(&sub, HashMap::new()).unwrap().root, root.join("app"));
        // REYLO_CONFIG names it outright, from the working directory.
        assert_eq!(find(&sub, &sub, &HashMap::from([("REYLO_CONFIG".to_string(), "x.yaml".to_string())])), Some(sub.join("x.yaml")));
        assert_eq!(find(&sub, &root, &HashMap::from([("REYLO_CONFIG".to_string(), "x.yaml".to_string())])), Some(root.join("x.yaml")));
        // A directory's project is found from that directory, and its paths are said from the working one.
        let from_root = Project::resolve_from(&sub, &root, HashMap::new()).unwrap();
        assert_eq!((from_root.root.clone(), from_root.shown_file()), (root.join("app"), "app/.reylo.yml".to_string()));
        // Both names beside one package.json are one too many.
        std::fs::write(root.join("app/.reylo.yaml"), "").unwrap();
        assert!(Project::resolve(&sub, HashMap::new()).err().unwrap().ends_with("are both project files; keep one."));
        // An empty REYLO_CONFIG names no file, so the two still are; and that is said before what is wrong inside one.
        let empty = || HashMap::from([("REYLO_CONFIG".to_string(), String::new())]);
        assert_eq!(Project::resolve(&sub, empty()).err().unwrap(), "../../.reylo.yaml and ../../.reylo.yml are both project files; keep one.");
        std::fs::write(root.join("app/.reylo.yaml"), "types:\n  int8: number\n").unwrap();
        assert!(Project::resolve(&sub, HashMap::new()).err().unwrap().ends_with("are both project files; keep one."));
        std::fs::remove_file(root.join("app/.reylo.yaml")).unwrap();
        std::fs::write(root.join("app/.reylo.yml"), "allow_untyped_params: true\ntypes:\n  int8: number\n").unwrap();
        assert!(Project::resolve(&sub, HashMap::new()).err().unwrap().contains(":2:1: types: the types section was removed on 2026-10-20."));
        // A file REYLO_CONFIG names that cannot be read is said so, in the type check's words.
        let config = |file: &str| HashMap::from([("REYLO_CONFIG".to_string(), file.to_string())]);
        assert_eq!(Project::resolve(&sub, config("missing.yaml")).err().unwrap(), "Cannot read missing.yaml: it does not exist.");
        std::fs::create_dir_all(sub.join("conf")).unwrap();
        assert_eq!(Project::resolve(&sub, config("conf")).err().unwrap(), "Cannot read conf: it is a directory.");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn cargo_builds_omit_yaml_values_but_cargo_run_keeps_the_parser_error() {
        let dir = std::env::temp_dir().join(format!("reylo-build-diagnostics-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".reylo.yaml"), "direct_url postgres://u:private-marker@h/db\n").unwrap();
        let runtime = HashMap::from([("CARGO_MANIFEST_DIR".to_string(), dir.display().to_string())]);
        for name in ["CARGO_CRATE_NAME", "OUT_DIR"] {
            let mut build = runtime.clone();
            build.insert(name.to_string(), "demo".to_string());
            assert_eq!(Project::resolve(&dir, build).err().unwrap(), ".reylo.yaml:1:1: invalid project file");
        }
        assert!(Project::resolve(&dir, runtime).err().unwrap().contains("invalid type"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn says_where_each_value_came_from_as_the_type_check_does() {
        if cfg!(unix) {
            // A path from the working directory, as Node's path.relative writes it.
            assert_eq!(shown(Path::new("/app/src"), Path::new("/app/.reylo.yaml")), "../.reylo.yaml");
            assert_eq!(shown(Path::new("/app"), Path::new("/app/config/.env")), "config/.env");
            assert_eq!(shown(Path::new("/app"), Path::new("/app/./x/../shared.env")), "shared.env");
            assert_eq!(shown(Path::new("/app"), Path::new("/app/../shared.env")), "../shared.env");
            assert_eq!(shown(Path::new("/app"), Path::new("/app/.")), "/app/.");
        }
        let root = std::env::temp_dir().join(format!("reylo-where-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sub = root.join("src");
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join("package.json"), "{}").unwrap();
        std::fs::write(root.join("config/.env"), "DB_PASSWORD=pw\n").unwrap();
        let resolve = |yaml: &str, env: &[(&str, &str)]| {
            std::fs::write(root.join(".reylo.yaml"), yaml).unwrap();
            Project::resolve(&sub, env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()).unwrap().type_check_url()
        };
        let found = |url: &str, source: &str| Ok(Some((url.to_string(), source.to_string())));
        // Each variable read, where it was set; a name starts with a letter or `_`, so `${1X}` is text.
        let yaml = "direct_url: postgres://u:${DB_PASSWORD}@${DB_HOST:-h}/${1X}\nenv: [config/.env, ../shared.env]\n";
        assert_eq!(resolve(yaml, &[("1X", "one")]), found("postgres://u:pw@h/${1X}", "\"direct_url\" in ../.reylo.yaml, DB_PASSWORD in ../config/.env"));
        assert_eq!(resolve(yaml, &[("DB_HOST", "db")]), found("postgres://u:pw@db/${1X}", "\"direct_url\" in ../.reylo.yaml, DB_PASSWORD in ../config/.env, DB_HOST in the environment"));
        assert_eq!(resolve("env: [config/.env]\n", &[("DATABASE_URL", "postgres://x/db")]), found("postgres://x/db", "DATABASE_URL in the environment"));
        std::fs::write(root.join("config/.env"), "DATABASE_URL=postgres://y/db\n").unwrap();
        assert_eq!(resolve("env: [config/.env]\n", &[]), found("postgres://y/db", "DATABASE_URL in ../config/.env"));
        // A variable nothing sets names each env file as the working directory reaches it.
        assert_eq!(resolve("direct_url: postgres://${NOPE}/db\nenv: [config/.env, ../shared.env]\n", &[]), Err("../.reylo.yaml: \"direct_url\" names ${NOPE}, which neither the environment nor ../config/.env nor ../../shared.env sets.".to_string()));
        // A column counts characters.
        assert_eq!(resolve("direct_url: \"postgres://ü😀:$(x\"\n", &[]), Err("../.reylo.yaml: \"direct_url\" opens $( at column 15 and never closes it.".to_string()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_the_sqlite_engines_an_app_runs_from_its_dependencies() {
        let root = std::env::temp_dir().join(format!("reylo-engines-{}", std::process::id()));
        let app = root.join("app");
        std::fs::create_dir_all(app.join("src")).unwrap();
        let engines = |package: &str| {
            std::fs::write(app.join("package.json"), package).unwrap();
            sqlite_engines(&app.join("src"), &HashMap::new())
        };
        assert_eq!(engines(r#"{"dependencies": {"@tursodatabase/database": "^0.8.4"}}"#), SqliteEngines { turso: true, libsql: false });
        assert_eq!(engines(r#"{"devDependencies": {"@tursodatabase/sync": "*"}, "optionalDependencies": {"@tursodatabase/serverless": "*"}}"#), SqliteEngines { turso: true, libsql: true });
        assert_eq!(engines(r#"{"dependencies": {"@libsql/client": "*"}}"#), SqliteEngines { turso: false, libsql: true });
        // A peer dependency is the host's to install, and a package.json that can't be read names none.
        assert_eq!(engines(r#"{"peerDependencies": {"@tursodatabase/database": "*"}}"#), SqliteEngines::default());
        assert_eq!(engines("{"), SqliteEngines::default());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn looks_for_the_project_below_the_home_directory() {
        let home = std::env::temp_dir().join(format!("reylo-home-{}", std::process::id()));
        let app = home.join("scratch/app");
        std::fs::create_dir_all(&app).unwrap();
        // A stray package.json and project file in the home directory make no project of it.
        std::fs::write(home.join("package.json"), "{}").unwrap();
        std::fs::write(home.join(".reylo.yaml"), "").unwrap();
        let env = HashMap::from([(if cfg!(windows) { "USERPROFILE" } else { "HOME" }.to_string(), home.display().to_string())]);
        assert_eq!(find(&app, &app, &env), None);
        assert_eq!(Project::resolve(&app, env.clone()).unwrap().root, app);
        // A package below it is found from any depth, as without a home directory.
        std::fs::write(home.join("scratch/package.json"), "{}").unwrap();
        assert_eq!(Project::resolve(&app, env).unwrap().root, home.join("scratch"));
        // Without one, a package with no configuration of its own takes the project above it.
        assert_eq!(Project::resolve(&home.join("scratch"), HashMap::new()).unwrap().root, home);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn reads_the_database_from_a_url() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("url-dialect-cases.json")).unwrap();
        for case in &cases {
            let url = case["url"].as_str().unwrap();
            assert_eq!(dialect_of(url).map(Dialect::name), case["dialect"].as_str(), "{url}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_direct_url_runs_no_command_until_every_variable_is_set_and_reads_long_output() {
        let dir = std::env::temp_dir().join(format!("reylo-direct-url-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A variable nothing sets after the command: the command never runs.
        std::fs::write(dir.join(".reylo.yaml"), "direct_url: postgres://u:$(touch ran && echo pw)@${UNSET_HOST_X}/app\n").unwrap();
        let p = Project::resolve(&dir, HashMap::new()).unwrap();
        assert!(p.type_check_url().unwrap_err().contains("${UNSET_HOST_X}"));
        assert!(!dir.join("ran").exists());
        // A command that writes more than a pipe holds to each stream before its answer finishes.
        std::fs::write(dir.join(".reylo.yaml"), "direct_url: postgres://u:$(head -c 200000 /dev/zero | tr '\\0' x >&2; head -c 200000 /dev/zero >/dev/null; echo pw)@h/app\n").unwrap();
        let p = Project::resolve(&dir, HashMap::new()).unwrap();
        assert_eq!(p.type_check_url().unwrap().map(|(url, _)| url).as_deref(), Some("postgres://u:pw@h/app"));
        // A command a signal ends is said so, the signal named.
        std::fs::write(dir.join(".reylo.yaml"), "direct_url: postgres://u:$(kill -TERM $$)@h/app\n").unwrap();
        let p = Project::resolve(&dir, HashMap::from([("CARGO_MANIFEST_DIR".into(), dir.display().to_string())])).unwrap();
        assert_eq!(p.type_check_url().unwrap_err(), ".reylo.yaml: \"direct_url\" runs `kill -TERM $$`, which ended on SIGTERM.");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn reads_the_schema_with_each_command_replaced_by_its_output() {
        let dir = std::env::temp_dir().join(format!("reylo-migrate-schema-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("schema")).unwrap();
        std::fs::write(dir.join("schema/a.sql"), "create table a (id int);\n").unwrap();
        std::fs::write(dir.join("schema/b.sql"), "create function f() returns int as $$ select 1 $$ language sql;\n").unwrap();
        let read = |yaml: &str| {
            std::fs::write(dir.join(".reylo.yaml"), yaml).unwrap();
            Project::resolve(&dir, HashMap::from([("SCHEMA_X".to_string(), "x".to_string())])).unwrap()
        };
        // Commands run from the project's directory, their output spliced in as it is.
        let p = read("migrate:\n  schema: $(cat schema/a.sql schema/b.sql)\n");
        assert!(p.migrate_schema_runs());
        assert_eq!(p.migrate_schema().unwrap().as_deref(), Some("create table a (id int);\ncreate function f() returns int as $$ select 1 $$ language sql;"));
        // Inline SQL, with a variable and a command in it; a dollar quote and a parameter stay as written.
        let p = read("migrate:\n  schema: |\n    create schema ${SCHEMA_X};\n    create function g(int) returns int as $$ select $1 $$ language sql;\n    $(cat schema/a.sql)\n");
        assert_eq!(p.migrate_schema().unwrap().as_deref(), Some("create schema x;\ncreate function g(int) returns int as $$ select $1 $$ language sql;\ncreate table a (id int);\n"));
        let p = read("migrate:\n  schema: create table t (id int);\n");
        assert!(!p.migrate_schema_runs());
        assert_eq!(p.migrate_schema().unwrap().as_deref(), Some("create table t (id int);"));
        // A command that fails, or prints nothing, is refused, and one after an unset variable never runs.
        assert_eq!(read("migrate:\n  schema: $(exit 3)\n").migrate_schema().unwrap_err(), ".reylo.yaml: \"migrate.schema\" runs `exit 3`, which exited with code 3.");
        assert_eq!(read("migrate:\n  schema: $(true)\n").migrate_schema().unwrap_err(), ".reylo.yaml: \"migrate.schema\" runs `true`, which printed nothing.");
        let p = read("migrate:\n  schema: $(touch ran) ${UNSET_SCHEMA_X}\n");
        assert!(p.migrate_schema().unwrap_err().contains("${UNSET_SCHEMA_X}"));
        assert!(!dir.join("ran").exists());
        assert_eq!(read("migrate:\n  schema: ${EMPTY_SCHEMA_X:-}\n").migrate_schema().unwrap_err(), ".reylo.yaml: \"migrate.schema\" declares no SQL.");
        assert_eq!(read("dir: reylo\n").migrate_schema().unwrap(), None);
        // A fallback in the schema's SQL may span its lines.
        let p = read("migrate:\n  schema: |\n    ${UNSET_SCHEMA_X:-\n    create table t (id int);\n    create table u (id int);\n    }\n");
        assert_eq!(p.migrate_schema().unwrap().as_deref(), Some("\ncreate table t (id int);\ncreate table u (id int);\n\n"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_analysis_inside_a_dry_runs_command_reads_its_shadow() {
        let dir = std::env::temp_dir().join(format!("reylo-analysis-url-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".reylo.yaml"), "direct_url: postgres://u:$(exit 3)@prod/app\n").unwrap();
        let shadow = "postgres://u@prod/reylo_shadow_0123456789";
        // The command in direct_url never runs: it would fail the analysis.
        let p = Project::resolve(&dir, HashMap::from([(ANALYSIS_URL.to_string(), shadow.to_string())])).unwrap();
        assert_eq!(p.analysis_url().unwrap().map(|(url, _)| url).as_deref(), Some(shadow));
        assert!(!p.url_runs_command());
        // The migrations' commands read the project's own database.
        assert!(p.type_check_url().is_err());
        // Empty is unset.
        let p = Project::resolve(&dir, HashMap::from([(ANALYSIS_URL.to_string(), String::new())])).unwrap();
        assert!(p.analysis_url().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reylo_offline_then_sqlx_offline_ask_for_the_cache_alone() {
        let dir = std::env::temp_dir().join(format!("reylo-offline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // An env file sets neither: a project may commit sqlx's beside sqlx's own cache.
        std::fs::write(dir.join(".env"), "DATABASE_URL=postgres://u@ci/app\nSQLX_OFFLINE=true\nREYLO_OFFLINE=1\n").unwrap();
        let offline = |pairs: &[(&str, &str)]| Project::resolve(&dir, pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()).unwrap().offline();
        assert_eq!(offline(&[]), None);
        assert_eq!(offline(&[("SQLX_OFFLINE", "true")]).as_deref(), Some("SQLX_OFFLINE in the environment"));
        // Reylo's own decides wherever it is set, so Reylo can stay online beside sqlx's offline build.
        assert_eq!(offline(&[("REYLO_OFFLINE", "false"), ("SQLX_OFFLINE", "true")]), None);
        assert_eq!(offline(&[("REYLO_OFFLINE", "1"), ("SQLX_OFFLINE", "false")]).as_deref(), Some("REYLO_OFFLINE in the environment"));
        // Empty is unset, as an unset CI variable often arrives.
        assert_eq!(offline(&[("REYLO_OFFLINE", ""), ("SQLX_OFFLINE", "true")]).as_deref(), Some("SQLX_OFFLINE in the environment"));
        // `true` in any case, or `1`: anything else is off, as sqlx reads SQLX_OFFLINE.
        for (value, on) in [("TRUE", true), ("True", true), ("1", true), ("yes", false), ("0", false)] {
            assert_eq!(offline(&[("REYLO_OFFLINE", value)]).is_some(), on, "REYLO_OFFLINE={value}");
        }
        // A dry run's analyses read its shadow, which checks the migrations it is about to deploy.
        assert_eq!(offline(&[("REYLO_OFFLINE", "true"), (ANALYSIS_URL, "postgres://u@ci/reylo_shadow_1")]), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finds_the_project_as_project_cases_says() {
        // The type check (tests/project.test.ts) and the Go module's search (go/internal/gen/gen_test.go) are held to the same cases.
        let table: serde_json::Value = serde_json::from_str(include_str!("project-cases.json")).unwrap();
        let manifests: Vec<&str> = table["manifests"].as_array().unwrap().iter().map(|m| m.as_str().unwrap()).collect();
        assert_eq!(MANIFESTS, manifests.as_slice());
        let own_config: Vec<&str> = table["own_config"].as_array().unwrap().iter().map(|m| m.as_str().unwrap()).collect();
        assert_eq!(OWN_CONFIG, own_config.as_slice());
        let base = std::env::temp_dir().join(format!("reylo-project-cases-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        // Each manifest makes the directory holding it a project's root.
        for (i, manifest) in MANIFESTS.iter().enumerate() {
            let dir = base.join(format!("manifest-{i}"));
            std::fs::create_dir_all(dir.join("db")).unwrap();
            std::fs::write(dir.join(manifest), "").unwrap();
            assert_eq!(package_dir(&dir.join("db"), &HashMap::new()), Some(dir.clone()), "{manifest}");
        }
        for (i, case) in table["cases"].as_array().unwrap().iter().enumerate() {
            let name = case["case"].as_str().unwrap();
            let root = base.join(format!("case-{i}"));
            for (path, text) in case["tree"].as_object().unwrap() {
                std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
                std::fs::write(root.join(path), text.as_str().unwrap()).unwrap();
            }
            let from = root.join(case["from"].as_str().unwrap());
            // The search stops at the tree, as at a home directory, so nothing above it is read.
            let env = HashMap::from([(if cfg!(windows) { "USERPROFILE" } else { "HOME" }.to_string(), base.display().to_string())]);
            assert_eq!(package_dir(&from, &env), case["package"].as_str().map(|p| root.join(p)), "{name}");
            assert_eq!(find(&from, &from, &env), case["file"].as_str().map(|f| root.join(f)), "{name}");
            let resolved = Project::resolve(&from, env);
            if let Some(expected) = case["error"].as_str() {
                assert_eq!(resolved.err().as_deref(), Some(expected), "{name}");
                continue;
            }
            let project = resolved.unwrap();
            assert_eq!(project.root, root.join(case["root"].as_str().unwrap()), "{name}");
            assert_eq!(project.package, case["package"].as_str().map_or_else(|| project.root.clone(), |p| root.join(p)), "{name}");
            let markers: Vec<PathBuf> = case["markers"].as_array().unwrap().iter().map(|p| root.join(p.as_str().unwrap())).collect();
            assert_eq!(project.markers(), markers.as_slice(), "{name}");
            let found = project.type_check_url().unwrap();
            assert_eq!(found.map(|(_, source)| source).as_deref(), case["source"].as_str(), "{name}");
            if let Some(missing) = case["missing"].as_str() {
                assert_eq!(project.missing_url(), missing, "{name}");
            }
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn reads_env_files_as_the_type_check_does() {
        // The type check's reader is held to the same cases (tests/project.test.ts).
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("env-file-cases.json")).unwrap();
        for case in cases {
            let vars: HashMap<String, String> = serde_json::from_value(case["vars"].clone()).unwrap();
            assert_eq!(parse_env(case["env"].as_str().unwrap()), vars, "{}", case["case"]);
        }
    }

    #[test]
    fn reads_env_files() {
        let dir = std::env::temp_dir().join(format!("reylo-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A file that cannot be read sets nothing, as a missing one does; a byte that is not UTF-8 loses only itself.
        std::fs::create_dir_all(dir.join("dir.env")).unwrap();
        assert!(read_env_file(&dir.join("dir.env")).is_empty());
        std::fs::write(dir.join("bytes.env"), b"A=caf\xe9\nB=2\n").unwrap();
        assert_eq!(read_env_file(&dir.join("bytes.env")), HashMap::from([("A".to_string(), "caf\u{fffd}".to_string()), ("B".to_string(), "2".to_string())]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_every_keys_variables_from_the_environment_and_the_env_files() {
        let dir = std::env::temp_dir().join(format!("reylo-every-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".env.test"), "export LOOSE=true\n").unwrap();
        std::fs::write(dir.join(".env"), "STRICT=false\nTOKEN=t0k\nLOOSE=false\n").unwrap();
        let yaml = "env: [.env.${STAGE}, .env]\nallow_untyped_params: ${LOOSE:-false}\nmigrate:\n  strict_checks: ${STRICT}\n  exclude:\n    tables: [${EXTRA_TABLE}]\ngenerators:\n  py: [uvx, gen, --token, ${TOKEN}]\nshadow_url: ${SHADOW_URL}\ndir: ${REYLO_DIR:-db}\n";
        std::fs::write(dir.join(".reylo.yaml"), yaml).unwrap();
        let env = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
        let p = Project::resolve(&dir, env(&[("STAGE", "test")])).unwrap();
        // A boolean takes its value from the files the environment names, the first winning.
        assert!(!p.strict_params());
        assert_eq!(p.config.migrate.strict_checks, Some(false));
        assert_eq!(p.config.generators["py"], ["uvx", "gen", "--token", "t0k"]);
        assert_eq!(p.home().unwrap(), dir.join("db"));
        // A key the command does not read may name a variable nothing sets; one it reads is refused, naming it.
        assert_eq!(p.shadow_url().unwrap_err(), ".reylo.yaml: \"shadow_url\" names ${SHADOW_URL}, which neither the environment nor .env.test nor .env sets.");
        assert_eq!(p.exclude().unwrap_err(), ".reylo.yaml: \"migrate.exclude.tables\" names ${EXTRA_TABLE}, which neither the environment nor .env.test nor .env sets.");
        assert!(p.need("migrate.strict_checks").is_ok() && p.need("migrate").is_err());
        // The files are named from the environment alone.
        assert_eq!(Project::resolve(&dir, HashMap::new()).err().unwrap(), ".reylo.yaml: \"env\" names ${STAGE}, which the environment does not set.");
        // A boolean that needs a variable nothing sets refuses the file, naming it, even to Cargo.
        std::fs::write(dir.join(".reylo.yaml"), "migrate:\n  strict_checks: ${NO_SUCH_STRICT}\n").unwrap();
        assert_eq!(Project::resolve(&dir, env(&[("CARGO_CRATE_NAME", "demo")])).err().unwrap(), ".reylo.yaml: \"migrate.strict_checks\" names ${NO_SUCH_STRICT}, which neither the environment nor .env.local nor .env sets.");
        std::fs::remove_dir_all(&dir).unwrap();
    }

}
